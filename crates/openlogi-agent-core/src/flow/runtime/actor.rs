//! The Flow actor: the one owner of a generation's mutable state.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use openlogi_core::config::{
    AppSettings, FlowConfig, FlowEdge, FlowHostSlot, FlowPeer, FlowPeerName, FlowPublicKey,
    FlowTransferMode, PopupSignalContext, PopupTriggerKind,
};
use openlogi_flow::clipboard::{
    BulkFetchError, ClipboardError, ClipboardProvider, ClipboardSnapshot, MAX_CLIPBOARD_BYTES,
    MAX_CLIPBOARD_FILES, MIME_FILE_LIST, MIME_IMAGE_BMP, MIME_IMAGE_PNG, MIME_OCTET_STREAM,
    MIME_TEXT_HTML, MIME_TEXT_UTF8, RemoteClipboardFile, RemoteClipboardPayload, decode_file_list,
    default_staging_root, encode_bulk_frames, fetch_bulk_bytes, fetch_bulk_to_file,
    save_remote_files_to_receive_dir, stream_local_file_bulk,
};
use openlogi_flow::frame::{Envelope, FrameKind, InboundRole};
use openlogi_flow::generated as proto;
use openlogi_flow::identity::same_device;
use openlogi_flow::negotiation::Capability;
use openlogi_flow::sas::PublicKey;
use openlogi_flow::session::{LinkState, PeerSessionHandle, SessionManager, TrustedInitialState};
use openlogi_flow::transport::{
    FlowConnection, IncomingRpc, TransportError, error_envelope, message_envelope,
};
use openlogi_hook::FlowKeyTunnelEvent;
use openlogi_ipc::{
    FlowDisplayRect, FlowLinkState, FlowPeerStatus, FlowPlatform, FlowTransferProgress,
    StatusToastIcon,
};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tokio::time::{Instant, MissedTickBehavior};
use tracing::{debug, info, warn};

use super::link::NOTIFY_TIMEOUT;
use super::sender::{self, FlowHardware, Negotiation, SendReport};
use super::{Event, FlowControlCommand, machine_name, platform, unix_millis};
use crate::flow::auto_channels::{
    PeerAnnouncedSnapshot, build_outgoing_layout_sync, persist_incoming_layout_sync,
    persist_learned_peer_mac,
};
use crate::flow::devices::{InventoryDevice, LocalDevices, OutgoingDevice, identity_for_record};
use crate::flow::edge::{ArmedSides, EdgeCrossing, EdgeSide, Velocity};
use crate::flow::handoff::{
    ArmDecision, CancelOutcome, CompletedTransfer, IncomingLedger, entry_point,
};
use crate::flow::key_tunnel::{ReceiverKeyState, SenderKeyTunnel, TUNNEL_HEARTBEAT_INTERVAL};
use crate::flow::pointer::{PointerSettings, PointerThread};
use crate::observable::ObservableState;

/// How long a stopping actor waits for its outgoing transfer.
const SENDER_GRACE: Duration = Duration::from_secs(3);
/// How often the actor polls the zero-lock OS clipboard sequence counter when
/// clipboard sync is enabled and at least one clipboard-capable peer is live.
const CLIPBOARD_POLL_INTERVAL: Duration = Duration::from_millis(200);
/// Maximum wall time for serving or downloading one bulk clipboard transfer
/// (`10 minutes` accommodates multi-hundred-megabyte / `1 GiB+` LAN streams).
const CLIPBOARD_BULK_TIMEOUT: Duration = Duration::from_mins(10);
/// Maximum concurrent incoming bulk clipboard/file serve tasks.
const MAX_CONCURRENT_CLIPBOARD_SERVES: usize = 8;
/// In `OnHandoff` mode, small clipboard selections (`<= 2 MiB`) still commit
/// eagerly so `Ctrl+C` -> `Ctrl+V` across Bluetooth/KVM works immediately,
/// while large file batches wait until an actual handoff or drag-and-drop offer.
const ON_HANDOFF_EAGER_THRESHOLD_BYTES: u64 = 2 * 1024 * 1024;
/// Files above `4 MiB` stream straight to disk (`fetch_bulk_to_file`) so RAM
/// consumption stays constant regardless of file size (`1 GiB+`).
const DISK_STREAM_FILE_THRESHOLD_BYTES: u64 = 4 * 1024 * 1024;

/// One configured peer as the actor sees it.
pub(super) struct ActorPeer {
    key: PublicKey,
    name: FlowPeerName,
    public_key: FlowPublicKey,
    configured_mac: Option<String>,
    learned_mac: Option<String>,
    link: LinkState,
    machine_name: Option<String>,
    platform: FlowPlatform,
    displays: Vec<FlowDisplayRect>,
    flow_enabled_on_peer: Option<bool>,
    announced_devices: Vec<proto::DeviceView>,
    announce_revision: u64,
    peer_state_revision: u64,
    frames: mpsc::Sender<Envelope>,
    /// Set by [`Actor::attach`] once the sessions run.
    handle: Option<PeerSessionHandle>,
    /// Highest `ClipboardAnnounce.sequence` accepted from this peer on its
    /// current connection.
    last_clipboard_seq: u64,
    /// Most recent `ClipboardAnnounce` accepted from this peer so a racing
    /// `DragDropOffer` on another QUIC unidirectional stream can still promote
    /// an already-started small-file download to save into `receive_directory`.
    last_clipboard_announce: Option<proto::ClipboardAnnounce>,
    /// Deferred large-file `ClipboardAnnounce` waiting for an incoming handoff
    /// when `[flow].clipboard_transfer_mode == OnHandoff`.
    pending_on_handoff_clipboard: Option<proto::ClipboardAnnounce>,
    /// Pending `DragDropOffer` received from this peer.
    pending_drag_drop_offer: Option<proto::DragDropOffer>,
}

impl ActorPeer {
    pub(super) fn new(key: PublicKey, peer: &FlowPeer, frames: mpsc::Sender<Envelope>) -> Self {
        Self {
            key,
            name: peer.name.clone(),
            public_key: peer.public_key,
            configured_mac: peer.mac_address.clone(),
            learned_mac: None,
            link: LinkState::Lost,
            machine_name: None,
            platform: FlowPlatform::Unknown,
            displays: Vec::new(),
            flow_enabled_on_peer: None,
            announced_devices: Vec::new(),
            announce_revision: 0,
            peer_state_revision: 0,
            frames,
            handle: None,
            last_clipboard_seq: 0,
            last_clipboard_announce: None,
            pending_on_handoff_clipboard: None,
            pending_drag_drop_offer: None,
        }
    }

    fn effective_mac(&self) -> Option<String> {
        self.configured_mac
            .clone()
            .or_else(|| self.learned_mac.clone())
    }
}

/// Construction dependencies passed to [`Actor::new`].
pub(super) struct ActorContext {
    pub(super) local_public_key: FlowPublicKey,
    pub(super) config: Arc<FlowConfig>,
    pub(super) app_settings: watch::Receiver<Arc<AppSettings>>,
    pub(super) peers: Vec<ActorPeer>,
    pub(super) inventory: watch::Receiver<Arc<[InventoryDevice]>>,
    pub(super) state: watch::Sender<TrustedInitialState>,
    pub(super) pointer: PointerThread,
    pub(super) observable: Arc<ObservableState>,
    pub(super) hardware: FlowHardware,
    pub(super) clipboard: Arc<dyn ClipboardProvider>,
    pub(super) saved: watch::Sender<u64>,
    pub(super) persist_to_disk: bool,
}

/// The channels the actor reads, and the sender its transfer tasks report on.
pub(super) struct ActorInputs {
    pub(super) events: mpsc::Receiver<Event>,
    pub(super) events_tx: mpsc::Sender<Event>,
    pub(super) crossings: mpsc::Receiver<EdgeCrossing>,
    pub(super) commands: mpsc::Receiver<FlowControlCommand>,
    pub(super) stop: watch::Receiver<bool>,
}

/// The one transfer this host is sending.
struct Outgoing {
    peer: PublicKey,
    peer_name: FlowPeerName,
    transfer_id: u64,
    /// Taken when the peer's result arrives.
    result: Option<oneshot::Sender<proto::HandoffResult>>,
    task: JoinHandle<()>,
}

pub(super) struct Actor {
    local_public_key: FlowPublicKey,
    config: Arc<FlowConfig>,
    app_settings: watch::Receiver<Arc<AppSettings>>,
    peers: Vec<ActorPeer>,
    inventory: watch::Receiver<Arc<[InventoryDevice]>>,
    devices: LocalDevices,
    ledger: IncomingLedger,
    state: watch::Sender<TrustedInitialState>,
    revision: u64,
    pointer: PointerThread,
    observable: Arc<ObservableState>,
    hardware: FlowHardware,
    clipboard: Arc<dyn ClipboardProvider>,
    saved: watch::Sender<u64>,
    persist_to_disk: bool,
    sessions: Option<Arc<SessionManager>>,
    sender_tunnel: SenderKeyTunnel,
    receiver_keys: ReceiverKeyState,
    local_clipboard_seq: u64,
    local_clipboard: Option<Arc<ClipboardSnapshot>>,
    clipboard_poll_inflight: bool,
    remote_generation: u64,
    remote_clipboard_task: Option<JoinHandle<()>>,
    bulk_serve_permits: Arc<tokio::sync::Semaphore>,
    outgoing: Option<Outgoing>,
    events: mpsc::Receiver<Event>,
    events_tx: mpsc::Sender<Event>,
    crossings: mpsc::Receiver<EdgeCrossing>,
    commands: mpsc::Receiver<FlowControlCommand>,
    /// False once the pointer thread has gone, which it does at once when
    /// this session has no pointer probe (Wayland, or no display). Incoming
    /// handoffs still work; only outgoing ones need a crossing.
    crossings_open: bool,
    stop: watch::Receiver<bool>,
}

impl Actor {
    pub(super) fn new(ctx: ActorContext, inputs: ActorInputs) -> Self {
        let ActorContext {
            local_public_key,
            config,
            app_settings,
            peers,
            mut inventory,
            state,
            pointer,
            observable,
            hardware,
            clipboard,
            saved,
            persist_to_disk,
        } = ctx;
        let ActorInputs {
            events,
            events_tx,
            crossings,
            commands,
            stop,
        } = inputs;
        let devices = LocalDevices::join(&config, &inventory.borrow_and_update());
        let mut actor = Self {
            local_public_key,
            config,
            app_settings,
            peers,
            inventory,
            devices,
            ledger: IncomingLedger::default(),
            state,
            revision: initial_revision(),
            pointer,
            observable,
            hardware,
            clipboard,
            saved,
            persist_to_disk,
            sessions: None,
            sender_tunnel: SenderKeyTunnel::default(),
            receiver_keys: ReceiverKeyState::default(),
            local_clipboard_seq: 0,
            local_clipboard: None,
            clipboard_poll_inflight: false,
            remote_generation: 0,
            remote_clipboard_task: None,
            bulk_serve_permits: Arc::new(tokio::sync::Semaphore::new(
                MAX_CONCURRENT_CLIPBOARD_SERVES,
            )),
            outgoing: None,
            events,
            events_tx,
            crossings,
            commands,
            crossings_open: true,
            stop,
        };
        actor.publish_state();
        actor.publish_status();
        actor
    }

    /// Give each peer its session handle, install the key-tunnel hook sink,
    /// then arm the edges of the connected peers.
    pub(super) fn attach(&mut self, sessions: Arc<SessionManager>) {
        for peer in &mut self.peers {
            peer.handle = sessions.peer(peer.key).cloned();
        }
        self.sessions = Some(sessions);
        let tunnel_tx = self.events_tx.clone();
        openlogi_hook::set_flow_key_tunnel_sink(Some(Arc::new(move |ev| {
            tunnel_tx.try_send(Event::KeyTunnel(ev)).is_ok()
        })));
        self.arm_pointer();
    }

    pub(super) async fn run(mut self) {
        let mut clipboard_tick = tokio::time::interval(CLIPBOARD_POLL_INTERVAL);
        clipboard_tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut tunnel_tick = tokio::time::interval(TUNNEL_HEARTBEAT_INTERVAL);
        tunnel_tick.set_missed_tick_behavior(MissedTickBehavior::Delay);

        loop {
            let deadline = self.ledger.deadline();
            let poll_clipboard = self.config.clipboard_sync
                && !self.clipboard_poll_inflight
                && self.has_clipboard_peer();
            let tunnel_armed = self.sender_tunnel.active_peer().is_some();
            tokio::select! {
                biased;
                _ = self.stop.changed() => break,
                _ = tunnel_tick.tick(), if tunnel_armed => self.tick_key_tunnel(),
                cmd = self.commands.recv() => {
                    if let Some(cmd) = cmd {
                        self.handle_command(cmd);
                    }
                }
                event = self.events.recv() => match event {
                    Some(event) => self.handle(event),
                    None => break,
                },
                changed = self.inventory.changed() => {
                    if changed.is_err() {
                        break;
                    }
                    self.inventory_changed();
                }
                () = sleep_until(deadline) => self.expire(),
                _ = clipboard_tick.tick(), if poll_clipboard => self.spawn_clipboard_poll(),
                crossing = self.crossings.recv(), if self.crossings_open => {
                    if let Some(crossing) = crossing {
                        self.crossed(&crossing);
                    } else {
                        info!("Flow has no pointer in this session; outgoing handoffs are off");
                        self.crossings_open = false;
                    }
                }
            }
        }

        openlogi_hook::set_flow_key_tunnel_sink(None);
        self.sender_tunnel.disarm_silent();
        let _ = self
            .receiver_keys
            .flush_all(openlogi_inject::inject_raw_scancode);
        if let Some(task) = self.remote_clipboard_task.take() {
            task.abort();
        }
        self.observable.set_flow_transfer_progress(None);

        if let Some(outgoing) = self.outgoing.take() {
            let mut task = outgoing.task;
            if tokio::time::timeout(SENDER_GRACE, &mut task).await.is_err() {
                warn!("the Flow sender did not stop in time");
                task.abort();
            }
        }
        let pointer = self.pointer;
        if tokio::task::spawn_blocking(move || pointer.stop())
            .await
            .is_err()
        {
            warn!("the Flow pointer thread could not be stopped");
        }
    }

    fn handle_command(&mut self, cmd: FlowControlCommand) {
        match cmd {
            FlowControlCommand::SwitchToPeer { peer, reply } => {
                let outcome = self.switch_to_peer_direct(&peer);
                let _ = reply.send(outcome);
            }
            FlowControlCommand::SnapshotPeerAnnounces { reply } => {
                let snapshots = self
                    .peers
                    .iter()
                    .map(|p| PeerAnnouncedSnapshot {
                        peer_name: p.name.clone(),
                        machine_name: p.machine_name.clone(),
                        devices: p.announced_devices.clone(),
                    })
                    .collect();
                let _ = reply.send(snapshots);
            }
            FlowControlCommand::CancelTransfer => {
                if let Some(task) = self.remote_clipboard_task.take() {
                    task.abort();
                }
                self.observable.set_flow_transfer_progress(None);
            }
            FlowControlCommand::NudgeReconnect => {
                if let Some(ref sessions) = self.sessions {
                    sessions.nudge_reconnect();
                }
            }
        }
    }

    fn handle(&mut self, event: Event) {
        match event {
            Event::Link { peer, state } => self.link_changed(peer, state),
            Event::Request { peer, rpc } => self.request(peer, rpc),
            Event::Notification { peer, envelope } => self.notification(peer, &envelope),
            Event::Sent {
                transfer_id,
                report,
            } => self.sent(transfer_id, &report),
            Event::ClipboardPollDone(snapshot) => self.clipboard_poll_done(snapshot),
            Event::PeerInfoFetched { peer, info } => self.peer_info_fetched(peer, info),
            Event::PeerMacLearned { peer, mac } => self.peer_mac_learned(peer, mac),
            Event::KeyTunnel(ev) => self.handle_key_tunnel_event(ev),
        }
    }

    fn tick_key_tunnel(&mut self) {
        let peers_snapshot: Vec<(PublicKey, LinkState)> =
            self.peers.iter().map(|p| (p.key, p.link)).collect();
        let desktop_ok = openlogi_inject::is_input_desktop_accessible();
        if let Some((peer_key, flush)) = self.sender_tunnel.tick(
            Instant::now(),
            |k| {
                peers_snapshot
                    .iter()
                    .any(|(pk, state)| *pk == k && *state == LinkState::Connected)
            },
            desktop_ok,
        ) {
            self.send(peer_key, message_envelope(FrameKind::KeyFlush, &flush));
            self.publish_status();
        }
    }

    fn handle_key_tunnel_event(&mut self, event: FlowKeyTunnelEvent) {
        match event {
            FlowKeyTunnelEvent::Key(raw) => {
                if let Some((peer_key, frame)) = self.sender_tunnel.encode_key(raw) {
                    self.send(peer_key, message_envelope(FrameKind::KeyEvent, &frame));
                }
            }
            FlowKeyTunnelEvent::EmergencyReturn => {
                if let Some((peer_key, flush)) = self
                    .sender_tunnel
                    .disarm(proto::KeyFlushReason::EmergencyChord)
                {
                    self.send(peer_key, message_envelope(FrameKind::KeyFlush, &flush));
                    self.pointer.center_local();
                    self.publish_status();
                    self.announce_flow_toast(
                        "Flow: Local keyboard & pointer restored".to_owned(),
                        Some("Ctrl+Alt+Home emergency recall".to_owned()),
                        true,
                    );
                }
            }
        }
    }

    fn link_changed(&mut self, key: PublicKey, state: LinkState) {
        let Some(idx) = self.peers.iter().position(|peer| peer.key == key) else {
            return;
        };
        if self.peers[idx].link == state {
            return;
        }
        info!(peer = %self.peers[idx].name, ?state, "Flow peer link changed");
        self.peers[idx].link = state;

        if state != LinkState::Connected {
            let _ = self
                .receiver_keys
                .flush_peer(key, openlogi_inject::inject_raw_scancode);
            if self.sender_tunnel.is_active_for(key) {
                self.sender_tunnel.disarm_silent();
            }
        }

        if state == LinkState::Lost {
            self.peers[idx].last_clipboard_seq = 0;
            self.peers[idx].last_clipboard_announce = None;
            self.peers[idx].pending_on_handoff_clipboard = None;
            self.peers[idx].pending_drag_drop_offer = None;
            self.peers[idx].flow_enabled_on_peer = None;
        } else if state == LinkState::Connected {
            self.on_peer_connected(idx);
        }

        self.publish_status();
        self.arm_pointer();
    }

    fn on_peer_connected(&mut self, idx: usize) {
        let Some(connection) = self.peers[idx]
            .handle
            .as_ref()
            .and_then(PeerSessionHandle::connection)
        else {
            return;
        };
        let hello = connection.peer_hello();
        let trimmed_name = hello.machine_name.trim();
        if !trimmed_name.is_empty() {
            self.peers[idx].machine_name = Some(trimmed_name.to_owned());
        }
        self.peers[idx].platform = ipc_platform(hello.platform.as_known());

        let peer_key = self.peers[idx].key;

        // 1. Passive ARP MAC address learning for zero-config Wake-on-LAN.
        if self.peers[idx].configured_mac.is_none() && self.peers[idx].learned_mac.is_none() {
            let remote_ip = connection.remote_address().ip();
            let events = self.events_tx.clone();
            tokio::spawn(async move {
                if let Ok(Some(mac)) = tokio::task::spawn_blocking(move || {
                    openlogi_flow::wol::lookup_neighbor_mac(remote_ip)
                })
                .await
                {
                    let _ = events
                        .send(Event::PeerMacLearned {
                            peer: peer_key,
                            mac: mac.to_string(),
                        })
                        .await;
                }
            });
        }

        // 2. Fetch full PeerInfo (multi-monitor geometry) over an RPC stream.
        let conn_for_info = Arc::clone(&connection);
        let events_for_info = self.events_tx.clone();
        tokio::spawn(async move {
            let Ok(req) = message_envelope(FrameKind::GetPeerInfo, &proto::GetPeerInfo::default())
            else {
                return;
            };
            if let Ok(Ok(resp)) =
                tokio::time::timeout(NOTIFY_TIMEOUT, conn_for_info.call(req)).await
                && resp.kind == FrameKind::PeerInfo
                && let Ok(info) = resp.decode::<proto::PeerInfo>(InboundRole::Request)
            {
                let _ = events_for_info
                    .send(Event::PeerInfoFetched {
                        peer: peer_key,
                        info,
                    })
                    .await;
            }
        });

        // 3. Push current 2D LayoutSync topology when negotiated.
        if connection
            .negotiated()
            .capabilities
            .contains(&Capability::TopologySync)
            && let Some(sync) = build_outgoing_layout_sync(&self.config, self.local_public_key)
        {
            self.send(peer_key, message_envelope(FrameKind::LayoutSync, &sync));
        }
    }

    fn peer_info_fetched(&mut self, key: PublicKey, info: proto::PeerInfo) {
        let Some(peer) = self.peers.iter_mut().find(|p| p.key == key) else {
            return;
        };
        let trimmed = info.machine_name.trim();
        if !trimmed.is_empty() {
            peer.machine_name = Some(trimmed.to_owned());
        }
        let reported_platform = ipc_platform(info.platform.as_known());
        if reported_platform != FlowPlatform::Unknown {
            peer.platform = reported_platform;
        }
        peer.displays = info
            .displays
            .into_iter()
            .filter_map(|d| {
                let rect = d.bounds_px.as_option()?;
                if rect.width == 0 || rect.height == 0 {
                    return None;
                }
                Some(FlowDisplayRect {
                    x: rect.x,
                    y: rect.y,
                    width: rect.width,
                    height: rect.height,
                    primary: d.primary,
                })
            })
            .collect();
        self.publish_status();
    }

    fn peer_mac_learned(&mut self, key: PublicKey, mac: String) {
        let Some(peer) = self.peers.iter_mut().find(|p| p.key == key) else {
            return;
        };
        if peer.learned_mac.as_deref() == Some(mac.as_str()) {
            return;
        }
        let peer_pk = peer.public_key;
        peer.learned_mac = Some(mac.clone());
        self.publish_status();

        if self.persist_to_disk {
            let saved_tx = self.saved.clone();
            tokio::spawn(async move {
                let Ok(path) = openlogi_core::paths::config_path() else {
                    return;
                };
                if let Ok(Ok(true)) = tokio::task::spawn_blocking(move || {
                    persist_learned_peer_mac(&path, peer_pk, &mac)
                })
                .await
                {
                    saved_tx.send_modify(|n| *n = n.saturating_add(1));
                }
            });
        }
    }

    fn has_clipboard_peer(&self) -> bool {
        self.peers.iter().any(|peer| {
            peer.link == LinkState::Connected
                && peer
                    .handle
                    .as_ref()
                    .and_then(PeerSessionHandle::connection)
                    .is_some_and(|conn| {
                        conn.negotiated()
                            .capabilities
                            .contains(&Capability::ClipboardText)
                    })
        })
    }

    fn spawn_clipboard_poll(&mut self) {
        self.clipboard_poll_inflight = true;
        let clipboard = Arc::clone(&self.clipboard);
        let events = self.events_tx.clone();
        tokio::spawn(async move {
            let polled =
                match tokio::task::spawn_blocking(move || clipboard.poll_local_change()).await {
                    Ok(Ok(snapshot)) => snapshot,
                    Ok(Err(error)) => {
                        debug!(%error, "Flow local clipboard poll failed");
                        None
                    }
                    Err(error) => {
                        debug!(%error, "Flow local clipboard poll task failed");
                        None
                    }
                };
            let _ = events.send(Event::ClipboardPollDone(polled)).await;
        });
    }

    fn clipboard_poll_done(&mut self, snapshot: Option<ClipboardSnapshot>) {
        self.clipboard_poll_inflight = false;
        let Some(snapshot) = snapshot else {
            return;
        };
        if !self.config.clipboard_sync {
            return;
        }
        self.broadcast_local_clipboard(snapshot, None);
    }

    fn broadcast_local_clipboard(
        &mut self,
        snapshot: ClipboardSnapshot,
        drag_drop_target: Option<(PublicKey, f64)>,
    ) {
        self.local_clipboard_seq = self.local_clipboard_seq.saturating_add(1);
        let sequence = self.local_clipboard_seq;
        let snapshot = Arc::new(snapshot);
        self.local_clipboard = Some(Arc::clone(&snapshot));

        for peer in &self.peers {
            if peer.link != LinkState::Connected {
                continue;
            }
            let Some(connection) = peer.handle.as_ref().and_then(PeerSessionHandle::connection)
            else {
                continue;
            };
            let caps = &connection.negotiated().capabilities;
            if !caps.contains(&Capability::ClipboardText) {
                continue;
            }
            let allow_files =
                self.config.clipboard_files && caps.contains(&Capability::ClipboardFiles);
            let allow_html =
                self.config.clipboard_html && caps.contains(&Capability::ClipboardHtml);
            if let Some(announce) =
                snapshot.announce_with_capabilities(sequence, allow_files, allow_html)
            {
                if let Some((target_key, entry_t)) = drag_drop_target
                    && target_key == peer.key
                    && caps.contains(&Capability::CrossDragDrop)
                    && !snapshot.files.is_empty()
                {
                    let offer = proto::DragDropOffer {
                        sequence,
                        entry_t,
                        save_to_receive_dir: true,
                        ..Default::default()
                    };
                    self.send(peer.key, message_envelope(FrameKind::DragDropOffer, &offer));
                }
                self.send(
                    peer.key,
                    message_envelope(FrameKind::ClipboardAnnounce, &announce),
                );
            }
        }
    }

    /// Arm the edges whose peer is connected.
    fn arm_pointer(&self) {
        let effective = self.config.effective_layout();
        let sides = effective
            .iter()
            .filter(|layout| {
                self.peers
                    .iter()
                    .any(|peer| peer.name == layout.peer && peer.link == LinkState::Connected)
            })
            .map(|layout| edge_side(layout.edge));
        self.pointer.configure(PointerSettings {
            sides: ArmedSides::from_sides(sides),
            require_modifier: self.config.require_modifier,
            corner_deadzone_px: if self.config.block_corners {
                self.config.corner_deadzone_px
            } else {
                0
            },
            block_while_dragging: self.config.block_while_dragging,
            drag_drop_enabled: self.config.drag_drop_enabled
                && self.config.clipboard_sync
                && self.config.clipboard_files,
            fullscreen_suppression: self.config.fullscreen_suppression,
            excluded_apps: self.config.excluded_apps.clone(),
        });
    }

    /// Resolve which peer sits beyond `(side, t)`, checking 2D fractional
    /// topology overlap segments first before falling back to 1D `effective_layout`.
    fn resolve_target_peer(&self, side: EdgeSide, t: f64) -> Option<(usize, f64)> {
        let segments = self.config.derive_adjacent_segments();
        if let Some(seg) = segments.iter().find(|seg| {
            edge_side(seg.edge) == side && t >= seg.start_frac - 0.02 && t <= seg.end_frac + 0.02
        }) && let Some(idx) = self.peers.iter().position(|p| p.name == seg.peer)
        {
            let span = (seg.end_frac - seg.start_frac).max(0.05);
            let mapped_t = ((t - seg.start_frac) / span).clamp(0.0, 1.0);
            return Some((idx, mapped_t));
        }
        let peer_idx = self
            .config
            .effective_layout()
            .into_iter()
            .find(|layout| edge_side(layout.edge) == side)
            .and_then(|layout| self.peers.iter().position(|peer| peer.name == layout.peer))?;
        Some((peer_idx, t))
    }

    /// Outgoing devices for `peer_idx`: uses configured `[flow.devices]` slots
    /// first, falling back to live `AnnounceDevices` channels reported by the peer.
    fn resolve_outgoing_devices(&self, peer_idx: usize) -> Vec<OutgoingDevice> {
        let peer = &self.peers[peer_idx];
        let configured = self.devices.outgoing(&peer.name);
        if !configured.is_empty() {
            return configured;
        }
        if peer.announced_devices.is_empty() {
            return Vec::new();
        }
        let inv = self.inventory.borrow();
        let mut fallback = Vec::new();
        for record in inv.iter().filter(|r| r.online && r.supports_change_host) {
            let Some(route) = record.route.clone() else {
                continue;
            };
            let Some(local_id) = identity_for_record(record) else {
                continue;
            };
            if let Some(view) = peer.announced_devices.iter().find(|v| {
                v.identity
                    .as_option()
                    .is_some_and(|vid| same_device(vid, &local_id).unwrap_or(false))
            }) && let Ok(raw_slot) = u8::try_from(view.channel_to_me)
                && let Ok(slot) = FlowHostSlot::new(raw_slot)
            {
                fallback.push(OutgoingDevice {
                    route,
                    slot,
                    identity: local_id,
                });
            }
        }
        fallback
    }

    /// Start handing the devices to the peer beyond the crossed edge. One
    /// transfer runs at a time, in either direction.
    fn crossed(&mut self, crossing: &EdgeCrossing) {
        if self
            .hardware
            .dfu_quiescent
            .load(std::sync::atomic::Ordering::Acquire)
        {
            debug!(?crossing.side, "firmware DFU active; Flow crossing ignored");
            return;
        }
        if self.outgoing.is_some() || self.ledger.deadline().is_some() {
            debug!(?crossing.side, "Flow transfer in progress; crossing ignored");
            return;
        }
        let Some((peer_idx, mapped_t)) = self.resolve_target_peer(crossing.side, crossing.t) else {
            return;
        };
        let adjusted = EdgeCrossing {
            side: crossing.side,
            t: mapped_t,
            velocity: crossing.velocity,
            drag_active: crossing.drag_active,
        };
        self.begin_handoff_to_peer(peer_idx, adjusted);
    }

    fn switch_to_peer_direct(&mut self, target: &FlowPeerName) -> Result<(), String> {
        if self
            .hardware
            .dfu_quiescent
            .load(std::sync::atomic::Ordering::Acquire)
        {
            return Err(
                "Firmware DFU session is active; Flow device switching is paused".to_owned(),
            );
        }
        if self.outgoing.is_some() || self.ledger.deadline().is_some() {
            return Err("a Flow handoff is already in progress".to_owned());
        }
        let Some(peer_idx) = self.peers.iter().position(|p| p.name == *target) else {
            return Err(format!("unknown Flow peer {:?}", target.as_str()));
        };
        if self.peers[peer_idx].link != LinkState::Connected {
            return Err(format!("{} is not connected", target.as_str()));
        }
        let side = self
            .config
            .effective_layout()
            .into_iter()
            .find(|l| l.peer == *target)
            .map_or(EdgeSide::Right, |l| edge_side(l.edge));
        let synthetic_crossing = EdgeCrossing {
            side,
            t: 0.5,
            velocity: Velocity::default(),
            drag_active: false,
        };
        self.begin_handoff_to_peer(peer_idx, synthetic_crossing);
        Ok(())
    }

    #[expect(
        clippy::too_many_lines,
        reason = "coordinates drag cancellation, drag-drop offer broadcast, keyboard tunnel/KVM arming, toast notification, and HID++ handoff negotiation"
    )]
    fn begin_handoff_to_peer(&mut self, peer_idx: usize, crossing: EdgeCrossing) {
        let peer_key = self.peers[peer_idx].key;
        let peer_name = self.peers[peer_idx].name.clone();
        let connection = (self.peers[peer_idx].link == LinkState::Connected)
            .then(|| {
                self.peers[peer_idx]
                    .handle
                    .as_ref()
                    .and_then(PeerSessionHandle::connection)
            })
            .flatten();
        let Some(connection) = connection else {
            debug!(peer = %peer_name, "Flow peer not connected; crossing ignored");
            return;
        };

        if crossing.drag_active && self.config.clipboard_sync && self.config.drag_drop_enabled {
            let from_explorer = self.pointer.take_last_drag_from_explorer();
            openlogi_inject::cancel_local_drag(from_explorer);
            if let Ok(Some(snap)) = self.clipboard.capture_current() {
                self.broadcast_local_clipboard(snap, Some((peer_key, crossing.t)));
            }
        }

        let peer_supports_key_tunnel = connection
            .negotiated()
            .capabilities
            .contains(&Capability::KeyboardTunnel);
        let devices = self.resolve_outgoing_devices(peer_idx);
        if devices.is_empty() {
            if self.config.virtual_keyboard_kvm && peer_supports_key_tunnel {
                self.sender_tunnel.arm_for_handoff(
                    peer_key,
                    peer_name.clone(),
                    self.config.transition_key_buffer,
                    self.config.transition_buffer_ms,
                    true,
                    Instant::now(),
                );
                self.publish_status();
                self.emit_edge_flash_if_enabled(crossing.side, crossing.t);
                self.announce_flow_toast(
                    format!("Flow KVM -> {peer_name}"),
                    Some("Press Ctrl+Alt+Home to return keyboard".to_owned()),
                    true,
                );
            } else {
                debug!(peer = %peer_name, "no device to hand to the Flow peer");
            }
            return;
        }

        if peer_supports_key_tunnel
            && (self.config.transition_key_buffer || self.config.virtual_keyboard_kvm)
        {
            self.sender_tunnel.arm_for_handoff(
                peer_key,
                peer_name.clone(),
                self.config.transition_key_buffer,
                self.config.transition_buffer_ms,
                self.config.virtual_keyboard_kvm,
                Instant::now(),
            );
            self.publish_status();
        }

        let transfer_id = sender::new_transfer_id();
        info!(
            peer = %peer_name,
            transfer = transfer_id,
            devices = devices.len(),
            drag = crossing.drag_active,
            "Flow handoff starting"
        );
        self.emit_edge_flash_if_enabled(crossing.side, crossing.t);
        self.announce_flow_toast(
            format!("Flow -> {peer_name}"),
            if self.config.virtual_keyboard_kvm && peer_supports_key_tunnel {
                Some("KVM active (Ctrl+Alt+Home to return)".to_owned())
            } else {
                None
            },
            true,
        );

        let (result_tx, result_rx) = oneshot::channel();
        let hardware = self.hardware.clone();
        let entry = entry_point(&crossing);
        let stop = self.stop.clone();
        let events = self.events_tx.clone();
        let task = tokio::spawn(async move {
            let report = match sender::acquire_and_prepare(&hardware, &devices).await {
                Ok((lease, switches)) => {
                    let negotiation = Negotiation {
                        connection,
                        transfer_id,
                        entry,
                        switches,
                        result: result_rx,
                        stop,
                        device_io: hardware.device_io.clone(),
                    };
                    sender::negotiate(negotiation, lease).await
                }
                Err(report) => report,
            };
            let _ = events
                .send(Event::Sent {
                    transfer_id,
                    report,
                })
                .await;
        });
        self.outgoing = Some(Outgoing {
            peer: peer_key,
            peer_name,
            transfer_id,
            result: Some(result_tx),
            task,
        });
    }

    fn sent(&mut self, transfer_id: u64, report: &SendReport) {
        let mut failed_peer: Option<PublicKey> = None;
        if self
            .outgoing
            .as_ref()
            .is_some_and(|outgoing| outgoing.transfer_id == transfer_id)
            && let Some(outgoing) = self.outgoing.take()
            && !matches!(report, SendReport::Finished(_))
            && !self.config.virtual_keyboard_kvm
        {
            failed_peer = Some(outgoing.peer);
            let _ = outgoing.peer_name;
        }
        if let Some(peer_key) = failed_peer
            && self.sender_tunnel.is_active_for(peer_key)
            && let Some((pk, flush)) = self
                .sender_tunnel
                .disarm(proto::KeyFlushReason::FocusReturned)
        {
            self.send(pk, message_envelope(FrameKind::KeyFlush, &flush));
            self.publish_status();
        }
        info!(transfer = transfer_id, ?report, "Flow handoff sent");
    }

    fn request(&mut self, peer: PublicKey, rpc: IncomingRpc) {
        let request = rpc.request();
        match request.kind {
            FrameKind::GetPeerInfo => {
                let info = proto::PeerInfo {
                    machine_name: machine_name(),
                    platform: platform().into(),
                    displays: self.local_proto_displays(),
                    ..Default::default()
                };
                respond_once(rpc, message_envelope(FrameKind::PeerInfo, &info));
            }
            FrameKind::HandoffRequest => {
                let encoded = match request.decode::<proto::HandoffRequest>(InboundRole::Request) {
                    Ok(request) => self.handoff_request(peer, &request),
                    Err(_) => {
                        error_envelope(proto::ErrorCode::Invalid, "malformed handoff request")
                    }
                };
                respond_once(rpc, encoded);
            }
            FrameKind::ClipboardFetch => self.handle_clipboard_fetch(peer, rpc),
            FrameKind::FileFetch => self.handle_file_fetch(peer, rpc),
            _ => {
                respond_once(
                    rpc,
                    error_envelope(proto::ErrorCode::UnsupportedKind, "unsupported request"),
                );
            }
        }
    }

    fn handle_clipboard_fetch(&self, peer: PublicKey, rpc: IncomingRpc) {
        if !self.config.clipboard_sync {
            respond_once(
                rpc,
                error_envelope(proto::ErrorCode::Disabled, "clipboard sync disabled"),
            );
            return;
        }
        let Ok(fetch) = rpc
            .request()
            .decode::<proto::ClipboardFetch>(InboundRole::Request)
        else {
            respond_once(
                rpc,
                error_envelope(proto::ErrorCode::Invalid, "malformed clipboard fetch"),
            );
            return;
        };
        let Some(snapshot) = self
            .local_clipboard
            .as_ref()
            .filter(|_| fetch.sequence == self.local_clipboard_seq)
            .cloned()
        else {
            respond_once(
                rpc,
                error_envelope(proto::ErrorCode::Invalid, "clipboard generation expired"),
            );
            return;
        };
        let allow_files = self.peer_allows_files(peer);
        let permits = Arc::clone(&self.bulk_serve_permits);
        tokio::spawn(async move {
            let Ok(_permit) = permits.acquire_owned().await else {
                return;
            };
            let outcome = snapshot.representation_slice(&fetch.mime, fetch.offset, allow_files);
            respond_bulk_outcome(rpc, fetch.sequence, &fetch.mime, outcome).await;
        });
    }

    fn handle_file_fetch(&self, peer: PublicKey, rpc: IncomingRpc) {
        if !self.config.clipboard_sync || !self.config.clipboard_files {
            respond_once(
                rpc,
                error_envelope(proto::ErrorCode::Disabled, "clipboard files disabled"),
            );
            return;
        }
        if !self.peer_allows_files(peer) {
            respond_once(
                rpc,
                error_envelope(
                    proto::ErrorCode::UnsupportedKind,
                    "clipboard files capability not negotiated",
                ),
            );
            return;
        }
        let Ok(fetch) = rpc
            .request()
            .decode::<proto::FileFetch>(InboundRole::Request)
        else {
            respond_once(
                rpc,
                error_envelope(proto::ErrorCode::Invalid, "malformed file fetch"),
            );
            return;
        };
        let Some(snapshot) = self
            .local_clipboard
            .as_ref()
            .filter(|_| fetch.sequence == self.local_clipboard_seq)
            .cloned()
        else {
            respond_once(
                rpc,
                error_envelope(proto::ErrorCode::Invalid, "clipboard generation expired"),
            );
            return;
        };
        let Ok(file_index) = usize::try_from(fetch.file_index) else {
            respond_once(
                rpc,
                error_envelope(proto::ErrorCode::Invalid, "file index out of range"),
            );
            return;
        };
        let Some(entry) = snapshot.files.get(file_index) else {
            respond_once(
                rpc,
                error_envelope(proto::ErrorCode::Invalid, "file index out of bounds"),
            );
            return;
        };
        let source = entry.source.clone();
        let max_bytes = self.configured_max_file_bytes();
        let permits = Arc::clone(&self.bulk_serve_permits);
        tokio::spawn(async move {
            let Ok(_permit) = permits.acquire_owned().await else {
                return;
            };
            let result = tokio::time::timeout(
                CLIPBOARD_BULK_TIMEOUT,
                stream_local_file_bulk(rpc, fetch.sequence, source, fetch.offset, max_bytes),
            )
            .await;
            if let Ok(Err(BulkFetchError::Clipboard(error))) = result {
                debug!(%error, "Flow streaming file response failed");
            }
        });
    }

    fn configured_max_file_bytes(&self) -> u64 {
        if self.config.max_file_size_mib == 0 {
            0
        } else {
            u64::from(self.config.max_file_size_mib).saturating_mul(1024 * 1024)
        }
    }

    fn peer_allows_files(&self, key: PublicKey) -> bool {
        self.config.clipboard_files
            && self
                .peers
                .iter()
                .find(|peer| peer.key == key)
                .and_then(|peer| peer.handle.as_ref())
                .and_then(PeerSessionHandle::connection)
                .is_some_and(|conn| {
                    conn.negotiated()
                        .capabilities
                        .contains(&Capability::ClipboardFiles)
                })
    }

    fn handoff_request(
        &mut self,
        peer: PublicKey,
        request: &proto::HandoffRequest,
    ) -> Result<Envelope, TransportError> {
        let decision = self.ledger.arm(
            peer,
            request,
            &self.devices,
            self.config.enabled,
            Instant::now(),
        );
        match &decision {
            ArmDecision::Armed(accept) => {
                info!(transfer = accept.transfer_id, "Flow handoff armed");
                // Focus is returning to this computer: disarm any outgoing
                // keyboard tunnel immediately.
                if let Some((pk, flush)) = self
                    .sender_tunnel
                    .disarm(proto::KeyFlushReason::FocusReturned)
                {
                    self.send(pk, message_envelope(FrameKind::KeyFlush, &flush));
                    self.publish_status();
                }
                if let Some(peer_name) = self
                    .peers
                    .iter()
                    .find(|p| p.key == peer)
                    .map(|p| p.name.clone())
                {
                    self.announce_flow_toast(format!("Flow <- {peer_name}"), None, true);
                }
                if let Some(entry) = request.entry.as_option()
                    && let Some(side) = proto_side_to_edge_side(entry.side.as_known())
                {
                    self.emit_edge_flash_if_enabled(side, entry.t);
                }
                self.trigger_deferred_clipboard_for_peer(peer);
                message_envelope(FrameKind::HandoffAccept, accept)
            }
            ArmDecision::Duplicate(accept) => message_envelope(FrameKind::HandoffAccept, accept),
            ArmDecision::Replay { accept, result } => {
                self.send(peer, message_envelope(FrameKind::HandoffResult, result));
                message_envelope(FrameKind::HandoffAccept, accept)
            }
            ArmDecision::Rejected(reject) => {
                debug!(transfer = reject.transfer_id, reason = ?reject.reason, "Flow handoff rejected");
                message_envelope(FrameKind::HandoffReject, reject)
            }
        }
    }

    fn notification(&mut self, peer: PublicKey, envelope: &Envelope) {
        match envelope.kind {
            FrameKind::HandoffCancel => {
                let Ok(cancel) = envelope.decode::<proto::HandoffCancel>(InboundRole::Notification)
                else {
                    debug!("malformed Flow handoff cancel");
                    return;
                };
                match self.ledger.cancel(peer, cancel.transfer_id) {
                    CancelOutcome::Disarmed => {
                        info!(transfer = cancel.transfer_id, "Flow handoff cancelled");
                    }
                    CancelOutcome::Ignored => {
                        info!(
                            transfer = cancel.transfer_id,
                            "Flow handoff cancel ignored: a device already arrived"
                        );
                    }
                    CancelOutcome::Unknown => {}
                }
            }
            FrameKind::HandoffResult => {
                let Ok(result) = envelope.decode::<proto::HandoffResult>(InboundRole::Notification)
                else {
                    debug!("malformed Flow handoff result");
                    return;
                };
                let waiting = self
                    .outgoing
                    .as_mut()
                    .filter(|outgoing| {
                        outgoing.peer == peer && outgoing.transfer_id == result.transfer_id
                    })
                    .and_then(|outgoing| outgoing.result.take());
                if let Some(waiting) = waiting {
                    let _ = waiting.send(result);
                }
            }
            FrameKind::AnnounceDevices => self.handle_announce_devices(peer, envelope),
            FrameKind::PeerState => self.handle_peer_state(peer, envelope),
            FrameKind::LayoutSync => self.handle_layout_sync(peer, envelope),
            FrameKind::KeyEvent => self.handle_key_event(peer, envelope),
            FrameKind::KeyFlush => self.handle_key_flush(peer, envelope),
            FrameKind::DragDropOffer => self.handle_drag_drop_offer(peer, envelope),
            FrameKind::ClipboardAnnounce => {
                self.handle_clipboard_announce(peer, envelope);
            }
            kind => debug!(?kind, "Flow notification ignored"),
        }
    }

    fn handle_announce_devices(&mut self, peer_key: PublicKey, envelope: &Envelope) {
        let Ok(announce) = envelope.decode::<proto::AnnounceDevices>(InboundRole::Notification)
        else {
            return;
        };
        let Some(peer) = self.peers.iter_mut().find(|p| p.key == peer_key) else {
            return;
        };
        if announce.revision <= peer.announce_revision {
            return;
        }
        peer.announce_revision = announce.revision;
        let keyboard_connected_on_peer = announce.devices.iter().any(|d| {
            d.connected
                && d.identity.as_option().is_some_and(|id| {
                    id.category.as_known() == Some(proto::DeviceCategory::Keyboard)
                })
        });
        peer.announced_devices = announce.devices;

        // Early completion of the 1,500 ms BLE keyboard transition buffer as
        // soon as the peer confirms our physical keyboard connected there!
        if keyboard_connected_on_peer
            && matches!(
                self.sender_tunnel.mode(),
                crate::flow::key_tunnel::SenderTunnelMode::TransitionBuffer { peer, .. }
                    if *peer == peer_key
            )
            && let Some((pk, flush)) = self
                .sender_tunnel
                .disarm(proto::KeyFlushReason::TransitionComplete)
        {
            self.send(pk, message_envelope(FrameKind::KeyFlush, &flush));
            self.publish_status();
        }
    }

    fn handle_peer_state(&mut self, peer_key: PublicKey, envelope: &Envelope) {
        let Ok(state) = envelope.decode::<proto::PeerState>(InboundRole::Notification) else {
            return;
        };
        let Some(peer) = self.peers.iter_mut().find(|p| p.key == peer_key) else {
            return;
        };
        if state.revision <= peer.peer_state_revision {
            return;
        }
        peer.peer_state_revision = state.revision;
        if peer.flow_enabled_on_peer != Some(state.flow_enabled) {
            peer.flow_enabled_on_peer = Some(state.flow_enabled);
            self.publish_status();
        }
    }

    fn handle_layout_sync(&self, peer_key: PublicKey, envelope: &Envelope) {
        let Ok(sync) = envelope.decode::<proto::LayoutSync>(InboundRole::Notification) else {
            return;
        };
        if sync.revision <= self.config.topology_revision || !self.persist_to_disk {
            return;
        }
        let Some(sender_pk) = self
            .peers
            .iter()
            .find(|p| p.key == peer_key)
            .map(|p| p.public_key)
        else {
            return;
        };
        let local_pk = self.local_public_key;
        let saved_tx = self.saved.clone();
        tokio::spawn(async move {
            let Ok(path) = openlogi_core::paths::config_path() else {
                return;
            };
            if let Ok(Ok(true)) = tokio::task::spawn_blocking(move || {
                persist_incoming_layout_sync(&path, sender_pk, &sync, local_pk)
            })
            .await
            {
                saved_tx.send_modify(|n| *n = n.saturating_add(1));
            }
        });
    }

    fn handle_key_event(&mut self, peer_key: PublicKey, envelope: &Envelope) {
        let Ok(event) = envelope.decode::<proto::KeyEvent>(InboundRole::Notification) else {
            return;
        };
        let desktop_ok = openlogi_inject::is_input_desktop_accessible();
        self.receiver_keys.apply_event(
            peer_key,
            &event,
            desktop_ok,
            openlogi_inject::inject_raw_scancode,
        );
    }

    fn handle_key_flush(&mut self, peer_key: PublicKey, envelope: &Envelope) {
        let Ok(_flush) = envelope.decode::<proto::KeyFlush>(InboundRole::Notification) else {
            return;
        };
        let _ = self
            .receiver_keys
            .flush_peer(peer_key, openlogi_inject::inject_raw_scancode);
    }

    fn handle_drag_drop_offer(&mut self, peer_key: PublicKey, envelope: &Envelope) {
        if !self.config.clipboard_sync || !self.config.drag_drop_enabled {
            return;
        }
        let Ok(offer) = envelope.decode::<proto::DragDropOffer>(InboundRole::Notification) else {
            return;
        };
        let Some(idx) = self.peers.iter().position(|p| p.key == peer_key) else {
            return;
        };
        if self.peers[idx].pending_on_handoff_clipboard.is_some() {
            self.peers[idx].pending_drag_drop_offer = Some(offer);
            self.trigger_deferred_clipboard_for_peer(peer_key);
        } else if let Some(announce) = self.peers[idx]
            .last_clipboard_announce
            .clone()
            .filter(|a| a.sequence == offer.sequence)
        {
            // `ClipboardAnnounce` arrived just ahead of `DragDropOffer` on its
            // unidirectional stream; supersede the eager fetch so `receive_directory`
            // receives the dropped files too.
            self.start_remote_clipboard_download(idx, announce, Some(offer), None);
        } else {
            self.peers[idx].pending_drag_drop_offer = Some(offer);
        }
    }

    fn trigger_deferred_clipboard_for_peer(&mut self, peer_key: PublicKey) {
        let Some(idx) = self.peers.iter().position(|p| p.key == peer_key) else {
            return;
        };
        let Some(announce) = self.peers[idx].pending_on_handoff_clipboard.take() else {
            return;
        };
        let drag_offer = self.peers[idx]
            .pending_drag_drop_offer
            .take()
            .filter(|o| o.sequence == announce.sequence);
        self.start_remote_clipboard_download(idx, announce, drag_offer, None);
    }

    fn handle_clipboard_announce(&mut self, peer_key: PublicKey, envelope: &Envelope) {
        if !self.config.clipboard_sync {
            return;
        }
        let Ok(announce) = envelope.decode::<proto::ClipboardAnnounce>(InboundRole::Notification)
        else {
            debug!("malformed Flow clipboard announce");
            return;
        };
        if announce.sequence == 0 {
            return;
        }
        let Some(idx) = self.peers.iter().position(|peer| peer.key == peer_key) else {
            return;
        };
        if announce.sequence <= self.peers[idx].last_clipboard_seq {
            return;
        }
        self.peers[idx].last_clipboard_seq = announce.sequence;
        self.peers[idx].last_clipboard_announce = Some(announce.clone());

        let matching_drag_offer = self.peers[idx]
            .pending_drag_drop_offer
            .take()
            .filter(|o| o.sequence == announce.sequence);

        let announced_total: u64 = announce
            .formats
            .iter()
            .fold(0_u64, |acc, f| acc.saturating_add(f.size_bytes));
        let has_file_list = announce.formats.iter().any(|f| f.mime == MIME_FILE_LIST);
        let on_handoff_idle = self.config.clipboard_transfer_mode == FlowTransferMode::OnHandoff
            && matching_drag_offer.is_none()
            && self.ledger.deadline().is_none();

        if on_handoff_idle && (has_file_list || announced_total > ON_HANDOFF_EAGER_THRESHOLD_BYTES)
        {
            self.peers[idx].pending_on_handoff_clipboard = Some(announce.clone());
            if announced_total > ON_HANDOFF_EAGER_THRESHOLD_BYTES {
                return;
            }
        }

        let defer_files_above =
            (on_handoff_idle && has_file_list).then_some(ON_HANDOFF_EAGER_THRESHOLD_BYTES);
        self.start_remote_clipboard_download(idx, announce, matching_drag_offer, defer_files_above);
    }

    fn start_remote_clipboard_download(
        &mut self,
        peer_idx: usize,
        announce: proto::ClipboardAnnounce,
        drag_offer: Option<proto::DragDropOffer>,
        defer_files_above_bytes: Option<u64>,
    ) {
        let Some(connection) = self.peers[peer_idx]
            .handle
            .as_ref()
            .and_then(PeerSessionHandle::connection)
        else {
            return;
        };
        let peer_name = self.peers[peer_idx].name.clone();
        self.remote_generation = self.remote_generation.saturating_add(1);
        let generation = self.remote_generation;
        if let Some(previous_task) = self.remote_clipboard_task.take() {
            previous_task.abort();
        }
        let clipboard = Arc::clone(&self.clipboard);
        let observable = Arc::clone(&self.observable);
        let app_settings = Arc::clone(&self.app_settings.borrow());
        let opts = RemoteDownloadOptions {
            peer_name,
            generation,
            allow_html: self.config.clipboard_html,
            allow_files: self.config.clipboard_files,
            max_file_bytes: self.configured_max_file_bytes(),
            defer_files_above_bytes,
            save_to_receive_dir: drag_offer.is_some_and(|o| o.save_to_receive_dir),
            receive_directory: self.config.receive_directory.clone(),
        };
        self.remote_clipboard_task = Some(tokio::spawn(async move {
            fetch_and_apply_remote_clipboard(
                connection,
                announce,
                opts,
                clipboard,
                observable,
                app_settings,
            )
            .await;
        }));
    }

    fn inventory_changed(&mut self) {
        let inventory = Arc::clone(&self.inventory.borrow_and_update());
        self.devices = LocalDevices::join(&self.config, &inventory);
        let observation = self.ledger.observe(&self.devices, Instant::now());
        if let Some(entry) = observation.entry {
            self.pointer.place(entry);
        }
        if let Some(done) = observation.completed {
            self.finish(&done);
        }
        self.publish_state();
    }

    fn expire(&mut self) {
        if let Some(done) = self.ledger.expire(Instant::now()) {
            self.finish(&done);
        }
    }

    fn finish(&self, done: &CompletedTransfer) {
        info!(
            transfer = done.result.transfer_id,
            outcome = ?done.result.outcome,
            "Flow handoff finished"
        );
        self.send(
            done.peer,
            message_envelope(FrameKind::HandoffResult, &done.result),
        );
    }

    /// Queue an encoded frame for one peer's writer. A full queue drops the
    /// frame.
    fn send(&self, key: PublicKey, encoded: Result<Envelope, TransportError>) {
        let Some(peer) = self.peers.iter().find(|peer| peer.key == key) else {
            return;
        };
        let envelope = match encoded {
            Ok(envelope) => envelope,
            Err(error) => {
                warn!(%error, "could not encode a Flow frame");
                return;
            }
        };
        let kind = envelope.kind;
        if peer.frames.try_send(envelope).is_err() {
            warn!(peer = %peer.name, ?kind, "Flow peer queue is full; dropped a frame");
        }
    }

    fn emit_edge_flash_if_enabled(&self, side: EdgeSide, t: f64) {
        if !self.config.edge_highlight {
            return;
        }
        let displays = self.pointer.displays();
        if let Some(flash) = crate::flow_edge_flash::resolve_flow_edge_flash(&displays, side, t) {
            self.observable.flow_edge_flash().emit(flash);
        }
    }

    fn announce_flow_toast(&self, title: String, subtitle: Option<String>, active: bool) {
        let settings = Arc::clone(&self.app_settings.borrow());
        let signal = PopupSignalContext {
            trigger: PopupTriggerKind::HostOrFlowChanged,
            active: Some(active),
            state_label: if active {
                "On".to_owned()
            } else {
                "Off".to_owned()
            },
            device: None,
            app: None,
            value: None,
            default_title: title,
            subtitle,
        };
        let _ = self.observable.status_toast().announce_signal(
            &settings,
            &signal,
            StatusToastIcon::HostSwitch,
            settings.popup_events.host_switch,
        );
    }

    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "desktop coordinates and positive monitor dimensions fit in 32-bit integers"
    )]
    fn local_proto_displays(&self) -> Vec<proto::Display> {
        let bounds = self.pointer.displays();
        bounds
            .into_iter()
            .enumerate()
            .filter(|(_, b)| b.width > 0.0 && b.height > 0.0)
            .map(|(idx, b)| {
                let mut disp = proto::Display {
                    id: u64::try_from(idx).unwrap_or(0),
                    scale: 1.0,
                    primary: idx == 0,
                    ..Default::default()
                };
                *disp.bounds_px.get_or_insert_default() = proto::Rect {
                    x: b.x.round() as i32,
                    y: b.y.round() as i32,
                    width: b.width.round().max(1.0) as u32,
                    height: b.height.round().max(1.0) as u32,
                    ..Default::default()
                };
                disp
            })
            .collect()
    }

    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "desktop coordinates and positive monitor dimensions fit in 32-bit integers"
    )]
    fn local_ipc_displays(&self) -> Vec<FlowDisplayRect> {
        self.pointer
            .displays()
            .into_iter()
            .enumerate()
            .filter(|(_, b)| b.width > 0.0 && b.height > 0.0)
            .map(|(idx, b)| FlowDisplayRect {
                x: b.x.round() as i32,
                y: b.y.round() as i32,
                width: b.width.round().max(1.0) as u32,
                height: b.height.round().max(1.0) as u32,
                primary: idx == 0,
            })
            .collect()
    }

    /// Publish the whole device state under a new revision.
    fn publish_state(&mut self) {
        self.revision += 1;
        let state = TrustedInitialState {
            announce_devices: self.devices.announce(self.revision),
            peer_state: proto::PeerState {
                flow_enabled: self.config.enabled,
                held: self.devices.held(),
                revision: self.revision,
                ..Default::default()
            },
        };
        self.state.send_replace(state);
    }

    fn publish_status(&self) {
        let active_transfer = self.observable.read(|s| s.flow.active_transfer.clone());
        let local_displays = self.local_ipc_displays();
        self.observable.set_flow_runtime_state(
            self.config.enabled,
            self.peers
                .iter()
                .map(|peer| FlowPeerStatus {
                    name: peer.name.clone(),
                    public_key: peer.public_key,
                    state: match peer.link {
                        LinkState::Connected => FlowLinkState::Connected,
                        LinkState::Degraded => FlowLinkState::Degraded,
                        LinkState::Lost => FlowLinkState::Lost,
                    },
                    machine_name: peer.machine_name.clone(),
                    platform: peer.platform,
                    displays: peer.displays.clone(),
                    mac_address: peer.effective_mac(),
                    flow_enabled_on_peer: peer.flow_enabled_on_peer,
                    kvm_active: self.sender_tunnel.is_active_for(peer.key),
                })
                .collect(),
            active_transfer,
            local_displays,
        );
    }
}

/// A revision above any this machine sent before a restart: peers drop state
/// older than what they hold, so counting from zero again would be ignored.
fn initial_revision() -> u64 {
    unix_millis()
}

const fn edge_side(edge: FlowEdge) -> EdgeSide {
    match edge {
        FlowEdge::Left => EdgeSide::Left,
        FlowEdge::Right => EdgeSide::Right,
        FlowEdge::Top => EdgeSide::Top,
        FlowEdge::Bottom => EdgeSide::Bottom,
    }
}

const fn ipc_platform(platform: Option<proto::Platform>) -> FlowPlatform {
    match platform {
        Some(proto::Platform::Macos) => FlowPlatform::Macos,
        Some(proto::Platform::Windows) => FlowPlatform::Windows,
        Some(proto::Platform::LinuxX11 | proto::Platform::LinuxWayland) => FlowPlatform::Linux,
        _ => FlowPlatform::Unknown,
    }
}

async fn sleep_until(deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline).await,
        None => std::future::pending().await,
    }
}

fn respond_once(rpc: IncomingRpc, encoded: Result<Envelope, TransportError>) {
    let response = match encoded {
        Ok(response) => response,
        Err(error) => {
            warn!(%error, "could not encode a Flow response");
            return;
        }
    };
    tokio::spawn(async move {
        match tokio::time::timeout(NOTIFY_TIMEOUT, rpc.respond(response)).await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => debug!(%error, "Flow response not delivered"),
            Err(_) => debug!("Flow response timed out"),
        }
    });
}

async fn respond_bulk_outcome(
    rpc: IncomingRpc,
    sequence: u64,
    mime: &str,
    outcome: Result<(u64, Vec<u8>), ClipboardError>,
) {
    match outcome {
        Ok((total_size, tail)) => match encode_bulk_frames(sequence, mime, total_size, &tail) {
            Ok((head, chunks, end)) => {
                match tokio::time::timeout(
                    CLIPBOARD_BULK_TIMEOUT,
                    rpc.respond_bulk(head, chunks, end),
                )
                .await
                {
                    Ok(Ok(())) => {}
                    Ok(Err(error)) => debug!(%error, "Flow clipboard bulk response failed"),
                    Err(_) => debug!("Flow clipboard bulk response timed out"),
                }
            }
            Err(error) => {
                warn!(%error, "could not encode Flow clipboard bulk frames");
            }
        },
        Err(error) => {
            let code = match error {
                ClipboardError::TooLarge { .. } | ClipboardError::TooManyFiles { .. } => {
                    proto::ErrorCode::TooLarge
                }
                ClipboardError::InvalidFormat(_)
                | ClipboardError::InvalidRelativePath(_)
                | ClipboardError::IntegrityMismatch => proto::ErrorCode::Invalid,
                ClipboardError::Access(_) | ClipboardError::Io(_) => proto::ErrorCode::Internal,
            };
            if let Ok(err_frame) = error_envelope(code, error.to_string()) {
                let _ = tokio::time::timeout(NOTIFY_TIMEOUT, rpc.respond(err_frame)).await;
            }
        }
    }
}

struct RemoteDownloadOptions {
    peer_name: FlowPeerName,
    generation: u64,
    allow_html: bool,
    allow_files: bool,
    max_file_bytes: u64,
    defer_files_above_bytes: Option<u64>,
    save_to_receive_dir: bool,
    receive_directory: Option<String>,
}

async fn fetch_and_apply_remote_clipboard(
    connection: Arc<FlowConnection>,
    announce: proto::ClipboardAnnounce,
    opts: RemoteDownloadOptions,
    clipboard: Arc<dyn ClipboardProvider>,
    observable: Arc<ObservableState>,
    app_settings: Arc<AppSettings>,
) {
    let generation = opts.generation;
    let peer_name = opts.peer_name.clone();
    let save_to_receive_dir = opts.save_to_receive_dir;
    let receive_dir_cfg = opts.receive_directory.clone();
    let max_file_bytes = opts.max_file_bytes;

    let download = tokio::time::timeout(
        CLIPBOARD_BULK_TIMEOUT,
        download_remote_payload(&connection, &announce, &opts, &observable),
    )
    .await;
    observable.set_flow_transfer_progress(None);

    let Ok(Some(mut payload)) = download else {
        debug!(
            sequence = announce.sequence,
            "Flow remote clipboard fetch timed out or produced no payload"
        );
        return;
    };
    if payload.is_empty() {
        return;
    }

    let file_count = payload.files.len();
    let commit_outcome =
        tokio::task::spawn_blocking(move || -> Result<Option<PathBuf>, ClipboardError> {
            let mut saved_inbox: Option<PathBuf> = None;
            if save_to_receive_dir
                && !payload.files.is_empty()
                && let Ok(inbox) =
                    openlogi_core::paths::resolve_flow_receive_dir(receive_dir_cfg.as_deref())
            {
                let saved_paths =
                    save_remote_files_to_receive_dir(&inbox, &payload.files, max_file_bytes)?;
                payload.pre_staged_drop_paths = saved_paths;
                saved_inbox = Some(inbox);
            }
            clipboard.write_remote(generation, &payload)?;
            Ok(saved_inbox)
        })
        .await;

    match commit_outcome {
        Ok(Ok(saved_inbox)) => {
            debug!(
                sequence = announce.sequence,
                generation, "Flow remote clipboard committed"
            );
            if let Some(inbox) = saved_inbox {
                let signal = PopupSignalContext {
                    trigger: PopupTriggerKind::HostOrFlowChanged,
                    active: Some(true),
                    state_label: "Received".to_owned(),
                    device: None,
                    app: None,
                    value: Some(file_count.to_string()),
                    default_title: format!("Flow received {file_count} file(s) from {peer_name}"),
                    subtitle: Some(inbox.display().to_string()),
                };
                let _ = observable.status_toast().announce_signal(
                    &app_settings,
                    &signal,
                    StatusToastIcon::HostSwitch,
                    app_settings.popup_events.host_switch,
                );
            }
        }
        Ok(Err(error)) => debug!(%error, "Flow remote clipboard write failed"),
        Err(error) => debug!(%error, "Flow remote clipboard writer task failed"),
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "fetches announced text, HTML, image, and streaming file-list representations under configured transfer limits"
)]
async fn download_remote_payload(
    connection: &FlowConnection,
    announce: &proto::ClipboardAnnounce,
    opts: &RemoteDownloadOptions,
    observable: &ObservableState,
) -> Option<RemoteClipboardPayload> {
    let caps = &connection.negotiated().capabilities;
    let allow_html = opts.allow_html && caps.contains(&Capability::ClipboardHtml);
    let allow_files = opts.allow_files && caps.contains(&Capability::ClipboardFiles);
    let mut mem_remaining = MAX_CLIPBOARD_BYTES;
    let mut file_remaining = if opts.max_file_bytes == 0 {
        u64::MAX
    } else {
        opts.max_file_bytes
    };
    let mut payload = RemoteClipboardPayload::default();

    let find_format = |mime: &str| announce.formats.iter().find(|fmt| fmt.mime == mime);

    if let Some(fmt) = find_format(MIME_TEXT_UTF8)
        && fmt.size_bytes <= mem_remaining
        && let Some(bytes) =
            fetch_announced_format(connection, announce.sequence, fmt, mem_remaining).await
        && let Ok(text) = String::from_utf8(bytes)
    {
        let len = u64::try_from(text.len()).unwrap_or(u64::MAX);
        mem_remaining = mem_remaining.saturating_sub(len);
        payload.text = Some(text);
    }

    if allow_html
        && let Some(fmt) = find_format(MIME_TEXT_HTML)
        && fmt.size_bytes <= mem_remaining
        && let Some(bytes) =
            fetch_announced_format(connection, announce.sequence, fmt, mem_remaining).await
        && let Ok(html) = String::from_utf8(bytes)
    {
        let len = u64::try_from(html.len()).unwrap_or(u64::MAX);
        mem_remaining = mem_remaining.saturating_sub(len);
        payload.html = Some(html);
    }

    if let Some(fmt) = find_format(MIME_IMAGE_PNG)
        && fmt.size_bytes <= mem_remaining
        && let Some(bytes) =
            fetch_announced_format(connection, announce.sequence, fmt, mem_remaining).await
    {
        let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        mem_remaining = mem_remaining.saturating_sub(len);
        payload.image_png = Some(bytes);
    }

    if payload.image_png.is_none()
        && let Some(fmt) = find_format(MIME_IMAGE_BMP)
        && fmt.size_bytes <= mem_remaining
        && let Some(bytes) =
            fetch_announced_format(connection, announce.sequence, fmt, mem_remaining).await
    {
        let _ = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        payload.image_bmp = Some(bytes);
    }

    if allow_files
        && let Some(fmt) = find_format(MIME_FILE_LIST)
        && fmt.size_bytes <= MAX_CLIPBOARD_BYTES
        && let Some(list_bytes) =
            fetch_announced_format(connection, announce.sequence, fmt, MAX_CLIPBOARD_BYTES).await
        && let Ok(file_list) = decode_file_list(&list_bytes)
        && !file_list.files.is_empty()
        && file_list.files.len() <= MAX_CLIPBOARD_FILES
    {
        let batch_total: u64 = file_list
            .files
            .iter()
            .fold(0_u64, |acc, f| acc.saturating_add(f.size_bytes));
        if batch_total > file_remaining {
            return None;
        }
        if opts
            .defer_files_above_bytes
            .is_some_and(|threshold| batch_total > threshold)
        {
            debug!(
                sequence = announce.sequence,
                batch_total, "Flow OnHandoff mode deferred large file batch until handoff"
            );
            return (!payload.is_empty()).then_some(payload);
        }
        let parts_dir = default_staging_root().join("incoming_parts");
        let mut completed_bytes: u64 = 0;
        let mut seen_paths = std::collections::HashSet::with_capacity(file_list.files.len());
        let mut files = Vec::with_capacity(file_list.files.len());
        let mut failed = false;

        for (idx, entry) in file_list.files.iter().enumerate() {
            let trimmed = entry.relative_path.trim();
            if trimmed.is_empty()
                || trimmed.starts_with('/')
                || trimmed.starts_with('\\')
                || trimmed.contains(':')
                || trimmed
                    .split(['/', '\\'])
                    .any(|seg| seg.is_empty() || seg == "." || seg == "..")
                || !seen_paths.insert(trimmed.to_ascii_lowercase())
            {
                debug!(
                    file = %entry.relative_path,
                    "Flow rejected unsafe or duplicate clipboard relative path"
                );
                failed = true;
                break;
            }
            if entry.size_bytes > file_remaining {
                failed = true;
                break;
            }
            let Ok(file_index) = u32::try_from(idx) else {
                failed = true;
                break;
            };
            let Ok(request) = message_envelope(
                FrameKind::FileFetch,
                &proto::FileFetch {
                    sequence: announce.sequence,
                    file_index,
                    offset: 0,
                    ..Default::default()
                },
            ) else {
                failed = true;
                break;
            };

            if entry.size_bytes > DISK_STREAM_FILE_THRESHOLD_BYTES {
                let dest = parts_dir.join(format!("{}_{}.bin", opts.generation, idx));
                let mut last_report = std::time::Instant::now();
                let peer_label = opts.peer_name.clone();
                let file_label = entry.relative_path.clone();
                let base_done = completed_bytes;
                match fetch_bulk_to_file(
                    connection,
                    request,
                    announce.sequence,
                    MIME_OCTET_STREAM,
                    &dest,
                    file_remaining,
                    None,
                    |file_done, _| {
                        if file_done == entry.size_bytes
                            || last_report.elapsed() >= Duration::from_millis(80)
                        {
                            last_report = std::time::Instant::now();
                            observable.set_flow_transfer_progress(Some(FlowTransferProgress {
                                peer: peer_label.clone(),
                                file_name: file_label.clone(),
                                transferred_bytes: base_done.saturating_add(file_done),
                                total_bytes: batch_total,
                            }));
                        }
                    },
                )
                .await
                {
                    Ok(written) if written == entry.size_bytes => {
                        file_remaining = file_remaining.saturating_sub(entry.size_bytes);
                        completed_bytes = completed_bytes.saturating_add(entry.size_bytes);
                        files.push(RemoteClipboardFile::from_disk(
                            entry.relative_path.clone(),
                            entry.modified_at_ms,
                            dest,
                            entry.size_bytes,
                        ));
                    }
                    _ => {
                        let _ = std::fs::remove_file(&dest);
                        failed = true;
                        break;
                    }
                }
            } else {
                match fetch_bulk_bytes(
                    connection,
                    request,
                    announce.sequence,
                    MIME_OCTET_STREAM,
                    file_remaining,
                    None,
                )
                .await
                {
                    Ok(data)
                        if u64::try_from(data.len()).unwrap_or(u64::MAX) == entry.size_bytes =>
                    {
                        file_remaining = file_remaining.saturating_sub(entry.size_bytes);
                        completed_bytes = completed_bytes.saturating_add(entry.size_bytes);
                        files.push(RemoteClipboardFile::from_bytes(
                            entry.relative_path.clone(),
                            entry.modified_at_ms,
                            data,
                        ));
                    }
                    Ok(_) => {
                        debug!(
                            file = %entry.relative_path,
                            "Flow fetched file size did not match announced FileEntry"
                        );
                        failed = true;
                        break;
                    }
                    Err(error) => {
                        debug!(%error, file = %entry.relative_path, "Flow remote file fetch failed");
                        failed = true;
                        break;
                    }
                }
            }
        }
        if failed {
            for file in &files {
                if let Some((ref path, _)) = file.disk_backing {
                    let _ = std::fs::remove_file(path);
                }
            }
            return None;
        }
        payload.files = files;
    }

    (!payload.is_empty()).then_some(payload)
}

const fn proto_side_to_edge_side(side: Option<proto::Side>) -> Option<EdgeSide> {
    match side {
        Some(proto::Side::Left) => Some(EdgeSide::Left),
        Some(proto::Side::Right) => Some(EdgeSide::Right),
        Some(proto::Side::Top) => Some(EdgeSide::Top),
        Some(proto::Side::Bottom) => Some(EdgeSide::Bottom),
        Some(proto::Side::Unspecified) | None => None,
    }
}

async fn fetch_announced_format(
    connection: &FlowConnection,
    sequence: u64,
    format: &proto::ClipboardFormat,
    max_bytes: u64,
) -> Option<Vec<u8>> {
    let request = message_envelope(
        FrameKind::ClipboardFetch,
        &proto::ClipboardFetch {
            sequence,
            mime: format.mime.clone(),
            offset: 0,
            ..Default::default()
        },
    )
    .ok()?;
    match fetch_bulk_bytes(
        connection,
        request,
        sequence,
        &format.mime,
        max_bytes,
        format.sha256.as_deref(),
    )
    .await
    {
        Ok(bytes) => Some(bytes),
        Err(error) => {
            debug!(%error, mime = %format.mime, "Flow clipboard format fetch failed");
            None
        }
    }
}
