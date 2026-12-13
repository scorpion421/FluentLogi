//! The Flow actor: the one owner of a generation's mutable state.

use std::sync::Arc;
use std::time::Duration;

use openlogi_core::config::{FlowConfig, FlowEdge, FlowPeer, FlowPeerName, FlowPublicKey};
use openlogi_flow::clipboard::{
    ClipboardError, ClipboardProvider, ClipboardSnapshot, MAX_CLIPBOARD_BYTES, MAX_CLIPBOARD_FILES,
    MIME_FILE_LIST, MIME_IMAGE_BMP, MIME_IMAGE_PNG, MIME_OCTET_STREAM, MIME_TEXT_UTF8,
    RemoteClipboardFile, RemoteClipboardPayload, decode_file_list, encode_bulk_frames,
    fetch_bulk_bytes,
};
use openlogi_flow::frame::{Envelope, FrameKind, InboundRole};
use openlogi_flow::generated as proto;
use openlogi_flow::negotiation::Capability;
use openlogi_flow::sas::PublicKey;
use openlogi_flow::session::{LinkState, PeerSessionHandle, SessionManager, TrustedInitialState};
use openlogi_flow::transport::{
    FlowConnection, IncomingRpc, TransportError, error_envelope, message_envelope,
};
use openlogi_ipc::{FlowLinkState, FlowPeerStatus};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tokio::time::{Instant, MissedTickBehavior};
use tracing::{debug, info, warn};

use super::link::NOTIFY_TIMEOUT;
use super::sender::{self, FlowHardware, Negotiation, SendReport};
use super::{Event, unix_millis};
use crate::flow::devices::{InventoryDevice, LocalDevices};
use crate::flow::edge::{ArmedSides, EdgeCrossing, EdgeSide};
use crate::flow::handoff::{
    ArmDecision, CancelOutcome, CompletedTransfer, IncomingLedger, entry_point,
};
use crate::flow::pointer::{PointerSettings, PointerThread};
use crate::observable::ObservableState;

/// One configured peer as the actor sees it.
pub(super) struct ActorPeer {
    key: PublicKey,
    name: FlowPeerName,
    public_key: FlowPublicKey,
    link: LinkState,
    frames: mpsc::Sender<Envelope>,
    /// Set by [`Actor::attach`] once the sessions run.
    handle: Option<PeerSessionHandle>,
    /// Highest `ClipboardAnnounce.sequence` accepted from this peer on its
    /// current connection.
    last_clipboard_seq: u64,
}

impl ActorPeer {
    pub(super) fn new(key: PublicKey, peer: &FlowPeer, frames: mpsc::Sender<Envelope>) -> Self {
        Self {
            key,
            name: peer.name.clone(),
            public_key: peer.public_key,
            link: LinkState::Lost,
            frames,
            handle: None,
            last_clipboard_seq: 0,
        }
    }
}

/// How long a stopping actor waits for its outgoing transfer.
const SENDER_GRACE: Duration = Duration::from_secs(3);
/// How often the actor polls the zero-lock OS clipboard sequence counter when
/// clipboard sync is enabled and at least one clipboard-capable peer is live.
const CLIPBOARD_POLL_INTERVAL: Duration = Duration::from_millis(200);
/// Maximum wall time for serving or downloading one bulk clipboard transfer.
const CLIPBOARD_BULK_TIMEOUT: Duration = Duration::from_secs(30);
/// Maximum concurrent incoming bulk clipboard/file serve tasks.
const MAX_CONCURRENT_CLIPBOARD_SERVES: usize = 8;

/// The channels the actor reads, and the sender its transfer tasks report on.
pub(super) struct ActorInputs {
    pub(super) events: mpsc::Receiver<Event>,
    pub(super) events_tx: mpsc::Sender<Event>,
    pub(super) crossings: mpsc::Receiver<EdgeCrossing>,
    pub(super) stop: watch::Receiver<bool>,
}

/// The one transfer this host is sending.
struct Outgoing {
    peer: PublicKey,
    transfer_id: u64,
    /// Taken when the peer's result arrives.
    result: Option<oneshot::Sender<proto::HandoffResult>>,
    task: JoinHandle<()>,
}

pub(super) struct Actor {
    config: Arc<FlowConfig>,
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
    /// False once the pointer thread has gone, which it does at once when
    /// this session has no pointer probe (Wayland, or no display). Incoming
    /// handoffs still work; only outgoing ones need a crossing.
    crossings_open: bool,
    stop: watch::Receiver<bool>,
}

impl Actor {
    #[expect(
        clippy::too_many_arguments,
        reason = "built once, from the generation's parts"
    )]
    pub(super) fn new(
        config: Arc<FlowConfig>,
        peers: Vec<ActorPeer>,
        mut inventory: watch::Receiver<Arc<[InventoryDevice]>>,
        state: watch::Sender<TrustedInitialState>,
        pointer: PointerThread,
        observable: Arc<ObservableState>,
        hardware: FlowHardware,
        clipboard: Arc<dyn ClipboardProvider>,
        inputs: ActorInputs,
    ) -> Self {
        let ActorInputs {
            events,
            events_tx,
            crossings,
            stop,
        } = inputs;
        let devices = LocalDevices::join(&config, &inventory.borrow_and_update());
        let mut actor = Self {
            config,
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
            crossings_open: true,
            stop,
        };
        actor.publish_state();
        actor.publish_status();
        actor
    }

    /// Give each peer its session handle, then arm the edges of the
    /// connected peers.
    pub(super) fn attach(&mut self, sessions: &SessionManager) {
        for peer in &mut self.peers {
            peer.handle = sessions.peer(peer.key).cloned();
        }
        self.arm_pointer();
    }

    pub(super) async fn run(mut self) {
        let mut clipboard_tick = tokio::time::interval(CLIPBOARD_POLL_INTERVAL);
        clipboard_tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            let deadline = self.ledger.deadline();
            let poll_clipboard = self.config.clipboard_sync
                && !self.clipboard_poll_inflight
                && self.has_clipboard_peer();
            tokio::select! {
                biased;
                _ = self.stop.changed() => break,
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
        if let Some(outgoing) = self.outgoing.take() {
            // The sender sees the stop signal and returns without waiting for
            // a result.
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
        }
    }

    fn link_changed(&mut self, key: PublicKey, state: LinkState) {
        let Some(peer) = self.peers.iter_mut().find(|peer| peer.key == key) else {
            return;
        };
        if peer.link != state {
            info!(peer = %peer.name, ?state, "Flow peer link changed");
            peer.link = state;
            if state == LinkState::Lost {
                peer.last_clipboard_seq = 0;
            }
            self.publish_status();
            self.arm_pointer();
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
            let allow_files = caps.contains(&Capability::ClipboardFiles);
            if let Some(announce) = snapshot.announce(sequence, allow_files) {
                self.send(
                    peer.key,
                    message_envelope(FrameKind::ClipboardAnnounce, &announce),
                );
            }
        }
    }

    /// Arm the edges whose peer is connected.
    fn arm_pointer(&self) {
        let sides = self
            .config
            .layout()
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
        });
    }

    /// Start handing the devices to the peer beyond the crossed edge. One
    /// transfer runs at a time, in either direction.
    fn crossed(&mut self, crossing: &EdgeCrossing) {
        if self.outgoing.is_some() || self.ledger.deadline().is_some() {
            debug!(?crossing.side, "Flow transfer in progress; crossing ignored");
            return;
        }
        let Some(peer) = self
            .config
            .layout()
            .iter()
            .find(|layout| edge_side(layout.edge) == crossing.side)
            .and_then(|layout| self.peers.iter().find(|peer| peer.name == layout.peer))
        else {
            return;
        };
        let connection = (peer.link == LinkState::Connected)
            .then(|| peer.handle.as_ref().and_then(PeerSessionHandle::connection))
            .flatten();
        let Some(connection) = connection else {
            debug!(peer = %peer.name, "Flow peer not connected; crossing ignored");
            return;
        };
        let devices = self.devices.outgoing(&peer.name);
        if devices.is_empty() {
            debug!(peer = %peer.name, "no device to hand to the Flow peer");
            return;
        }
        let transfer_id = sender::new_transfer_id();
        info!(
            peer = %peer.name,
            transfer = transfer_id,
            devices = devices.len(),
            "Flow handoff starting"
        );
        let (result_tx, result_rx) = oneshot::channel();
        let hardware = self.hardware.clone();
        let entry = entry_point(crossing);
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
            // The actor may have stopped; nothing is left to tell then.
            let _ = events
                .send(Event::Sent {
                    transfer_id,
                    report,
                })
                .await;
        });
        self.outgoing = Some(Outgoing {
            peer: peer.key,
            transfer_id,
            result: Some(result_tx),
            task,
        });
    }

    fn sent(&mut self, transfer_id: u64, report: &SendReport) {
        if self
            .outgoing
            .as_ref()
            .is_some_and(|outgoing| outgoing.transfer_id == transfer_id)
        {
            self.outgoing = None;
        }
        info!(transfer = transfer_id, ?report, "Flow handoff sent");
    }

    fn request(&mut self, peer: PublicKey, rpc: IncomingRpc) {
        let request = rpc.request();
        match request.kind {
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
        if !self.config.clipboard_sync {
            respond_once(
                rpc,
                error_envelope(proto::ErrorCode::Disabled, "clipboard sync disabled"),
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
        let permits = Arc::clone(&self.bulk_serve_permits);
        tokio::spawn(async move {
            let Ok(_permit) = permits.acquire_owned().await else {
                return;
            };
            let outcome = match tokio::task::spawn_blocking(move || {
                snapshot.file_slice(file_index, fetch.offset)
            })
            .await
            {
                Ok(result) => result,
                Err(_) => Err(ClipboardError::Access(
                    "clipboard file reader task failed".to_owned(),
                )),
            };
            respond_bulk_outcome(rpc, fetch.sequence, MIME_OCTET_STREAM, outcome).await;
        });
    }

    fn peer_allows_files(&self, key: PublicKey) -> bool {
        self.peers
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
                    // The sender may have given up already.
                    let _ = waiting.send(result);
                }
            }
            FrameKind::ClipboardAnnounce => {
                self.handle_clipboard_announce(peer, envelope);
            }
            kind => debug!(?kind, "Flow notification ignored"),
        }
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
        let Some(peer) = self.peers.iter_mut().find(|peer| peer.key == peer_key) else {
            return;
        };
        if announce.sequence <= peer.last_clipboard_seq {
            return;
        }
        let Some(connection) = peer.handle.as_ref().and_then(PeerSessionHandle::connection) else {
            return;
        };
        peer.last_clipboard_seq = announce.sequence;
        self.remote_generation = self.remote_generation.saturating_add(1);
        let generation = self.remote_generation;
        if let Some(previous_task) = self.remote_clipboard_task.take() {
            previous_task.abort();
        }
        let clipboard = Arc::clone(&self.clipboard);
        self.remote_clipboard_task = Some(tokio::spawn(async move {
            fetch_and_apply_remote_clipboard(connection, announce, generation, clipboard).await;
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
        self.observable.set_flow_peers(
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
                })
                .collect(),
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

async fn fetch_and_apply_remote_clipboard(
    connection: Arc<FlowConnection>,
    announce: proto::ClipboardAnnounce,
    generation: u64,
    clipboard: Arc<dyn ClipboardProvider>,
) {
    let Ok(payload) = tokio::time::timeout(
        CLIPBOARD_BULK_TIMEOUT,
        download_remote_payload(&connection, &announce),
    )
    .await
    else {
        debug!(
            sequence = announce.sequence,
            "Flow remote clipboard fetch timed out"
        );
        return;
    };

    let Some(payload) = payload else {
        return;
    };
    if payload.is_empty() {
        return;
    }

    match tokio::task::spawn_blocking(move || clipboard.write_remote(generation, &payload)).await {
        Ok(Ok(())) => {
            debug!(
                sequence = announce.sequence,
                generation, "Flow remote clipboard committed"
            );
        }
        Ok(Err(error)) => debug!(%error, "Flow remote clipboard write failed"),
        Err(error) => debug!(%error, "Flow remote clipboard writer task failed"),
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "fetches announced text, image, and file-list representations under one cumulative byte budget"
)]
async fn download_remote_payload(
    connection: &FlowConnection,
    announce: &proto::ClipboardAnnounce,
) -> Option<RemoteClipboardPayload> {
    let allow_files = connection
        .negotiated()
        .capabilities
        .contains(&Capability::ClipboardFiles);
    let mut remaining = MAX_CLIPBOARD_BYTES;
    let mut payload = RemoteClipboardPayload::default();

    let find_format = |mime: &str| announce.formats.iter().find(|fmt| fmt.mime == mime);

    if let Some(fmt) = find_format(MIME_TEXT_UTF8)
        && fmt.size_bytes <= remaining
        && let Some(bytes) =
            fetch_announced_format(connection, announce.sequence, fmt, remaining).await
        && let Ok(text) = String::from_utf8(bytes)
    {
        let len = u64::try_from(text.len()).unwrap_or(u64::MAX);
        remaining = remaining.saturating_sub(len);
        payload.text = Some(text);
    }

    if let Some(fmt) = find_format(MIME_IMAGE_PNG)
        && fmt.size_bytes <= remaining
        && let Some(bytes) =
            fetch_announced_format(connection, announce.sequence, fmt, remaining).await
    {
        let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        remaining = remaining.saturating_sub(len);
        payload.image_png = Some(bytes);
    }

    if payload.image_png.is_none()
        && let Some(fmt) = find_format(MIME_IMAGE_BMP)
        && fmt.size_bytes <= remaining
        && let Some(bytes) =
            fetch_announced_format(connection, announce.sequence, fmt, remaining).await
    {
        let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        remaining = remaining.saturating_sub(len);
        payload.image_bmp = Some(bytes);
    }

    if allow_files
        && let Some(fmt) = find_format(MIME_FILE_LIST)
        && fmt.size_bytes <= remaining
        && let Some(list_bytes) =
            fetch_announced_format(connection, announce.sequence, fmt, remaining).await
        && let Ok(file_list) = decode_file_list(&list_bytes)
        && !file_list.files.is_empty()
        && file_list.files.len() <= MAX_CLIPBOARD_FILES
    {
        let list_len = u64::try_from(list_bytes.len()).unwrap_or(u64::MAX);
        remaining = remaining.saturating_sub(list_len);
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
            if entry.size_bytes > remaining {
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
            match fetch_bulk_bytes(
                connection,
                request,
                announce.sequence,
                MIME_OCTET_STREAM,
                remaining,
                None,
            )
            .await
            {
                Ok(data) if u64::try_from(data.len()).unwrap_or(u64::MAX) == entry.size_bytes => {
                    remaining = remaining.saturating_sub(entry.size_bytes);
                    files.push(RemoteClipboardFile {
                        relative_path: entry.relative_path.clone(),
                        modified_at_ms: entry.modified_at_ms,
                        data,
                    });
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
        if failed {
            return None;
        }
        payload.files = files;
    }

    (!payload.is_empty()).then_some(payload)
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
