//! One running Flow generation.
//!
//! [`FlowRuntime::start`] binds the endpoint, starts mDNS + UDP subnet
//! discovery + IPv4 adapter change watching, the peer sessions and the pointer
//! thread, and hands every piece of mutable Flow state to one actor task.
//! Nothing else holds Flow state, so there is no lock to wait on: peer tasks
//! and the pointer thread send the actor events, and the actor only queues
//! frames for the peer writers. A configuration change ends the generation and
//! starts a new one.

use std::io;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use openlogi_core::config::{AppSettings, FlowConfig, FlowPeer, FlowPeerName, FlowPublicKey};
use openlogi_flow::clipboard::{
    ClipboardProvider, ClipboardSnapshot, SystemClipboard, default_staging_root,
};
use openlogi_flow::discovery::{
    CandidateSource, DEFAULT_PORT, DiscoveryError, ManualCandidateSource, MdnsAdvertiser,
    MdnsCandidateSource, MdnsRecord,
};
use openlogi_flow::frame::Envelope;
use openlogi_flow::generated as proto;
use openlogi_flow::sas::PublicKey;
use openlogi_flow::session::{
    LinkState, PeerConfig, SessionManager, SessionManagerError, SessionPolicy, TrustedInitialState,
    TrustedStateProvider,
};
use openlogi_flow::transport::{
    FlowEndpoint, IncomingRpc, MachineIdentity, PeerTrust, TransportError,
};
use openlogi_flow::udp_discovery::{AdapterWatcher, UdpSubnetDiscovery};
use openlogi_hook::FlowKeyTunnelEvent;
use thiserror::Error;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};

use super::auto_channels::PeerAnnouncedSnapshot;
use super::devices::InventoryDevice;
use super::identity::{self, IdentityLoadError};
use super::pointer::{PointerThread, PointerWaker};
use crate::observable::ObservableState;

mod actor;
mod link;
mod sender;
#[cfg(test)]
mod tests;

use actor::{Actor, ActorContext, ActorInputs, ActorPeer};
pub(crate) use sender::FlowHardware;
use sender::SendReport;

pub(super) const PROTOCOL_MIN: u32 = 1;
pub(super) const PROTOCOL_MAX: u32 = 1;
/// Events from the peer tasks and key-tunnel hook waiting for the actor.
const EVENT_QUEUE: usize = 256;
/// Transfer frames waiting for one peer's writer.
const FRAME_QUEUE: usize = 64;
/// Edge crossings waiting for the actor. A crossing that does not fit is
/// stale by the time the actor could act on it.
const CROSSING_QUEUE: usize = 1;

/// Commands sent to the running generation's actor from [`super::FlowController`].
pub(crate) enum FlowControlCommand {
    /// Switch devices and focus immediately to `peer`.
    SwitchToPeer {
        peer: FlowPeerName,
        reply: oneshot::Sender<Result<(), String>>,
    },
    /// Return each connected peer's latest `AnnounceDevices` snapshot.
    SnapshotPeerAnnounces {
        reply: oneshot::Sender<Vec<PeerAnnouncedSnapshot>>,
    },
    /// Abort any in-flight incoming bulk clipboard or drag-and-drop transfer.
    CancelTransfer,
    /// Immediately wake reconnecting peer sessions out of backoff.
    NudgeReconnect,
}

/// What the actor hears from the peer tasks, key tunnel, and background probes.
enum Event {
    /// A peer's link state, sent once at start and on every change.
    Link { peer: PublicKey, state: LinkState },
    /// A request the peer opened; the actor owns the response.
    Request { peer: PublicKey, rpc: IncomingRpc },
    /// A notification the peer sent.
    Notification { peer: PublicKey, envelope: Envelope },
    /// An outgoing transfer ended.
    Sent {
        transfer_id: u64,
        report: SendReport,
    },
    /// A background local clipboard poll finished.
    ClipboardPollDone(Option<ClipboardSnapshot>),
    /// The peer's `GetPeerInfo` RPC returned display geometry and host metadata.
    PeerInfoFetched {
        peer: PublicKey,
        info: proto::PeerInfo,
    },
    /// Passive ARP lookup resolved a peer's LAN MAC address.
    PeerMacLearned { peer: PublicKey, mac: String },
    /// Intercepted physical keystroke or emergency return chord from `openlogi-hook`.
    KeyTunnel(FlowKeyTunnelEvent),
}

/// What a generation needs from the agent.
pub(crate) struct FlowStart {
    /// The configuration this generation runs.
    pub(crate) config: Arc<FlowConfig>,
    /// Live application HUD/locale settings for Flow status toasts.
    pub(crate) app_settings: watch::Receiver<Arc<AppSettings>>,
    /// This host's devices, republished on every change.
    pub(crate) inventory: watch::Receiver<Arc<[InventoryDevice]>>,
    /// Where the generation publishes its peer status.
    pub(crate) observable: Arc<ObservableState>,
    /// The device access outgoing transfers use.
    pub(crate) hardware: FlowHardware,
    /// Bumped whenever background persistence updates `config.toml`.
    pub(crate) saved: watch::Sender<u64>,
    /// Control commands from IPC / actions / CLI.
    pub(crate) commands: mpsc::Receiver<FlowControlCommand>,
}

/// Why a generation could not start.
#[derive(Debug, Error)]
pub(crate) enum FlowRuntimeError {
    /// The machine identity is unavailable.
    #[error("the Flow identity is unavailable")]
    Identity(#[from] IdentityLoadError),
    /// The identity task panicked.
    #[error("the Flow identity task failed")]
    IdentityTask,
    /// The endpoint could not bind.
    #[error("the Flow endpoint could not start")]
    Transport(#[from] TransportError),
    /// The mDNS record could not be built.
    #[error("the Flow mDNS record is invalid")]
    Discovery(#[from] DiscoveryError),
    /// The peer sessions could not start.
    #[error("the Flow peer sessions could not start")]
    Session(#[from] SessionManagerError),
    /// The pointer thread could not start.
    #[error("the Flow pointer thread could not start")]
    Pointer(#[source] std::io::Error),
}

/// The state the session layer sends a peer the moment it becomes trusted.
struct WholeState(watch::Receiver<TrustedInitialState>);

impl TrustedStateProvider for WholeState {
    fn initial_state(&self, _peer_key: PublicKey) -> TrustedInitialState {
        self.0.borrow().clone()
    }
}

/// A running generation. Call [`Self::stop`] to end it; dropping it aborts
/// the tasks without closing the endpoint cleanly.
pub(crate) struct FlowRuntime {
    stop: watch::Sender<bool>,
    actor: JoinHandle<()>,
    tasks: Vec<JoinHandle<()>>,
    sessions: Arc<SessionManager>,
    endpoint: Arc<FlowEndpoint>,
    waker: PointerWaker,
    advertiser: Option<MdnsAdvertiser>,
    udp_discovery: Option<Arc<UdpSubnetDiscovery>>,
    adapter_watcher: Option<AdapterWatcher>,
}

/// Start the three tasks of each configured peer: link-state forwarding,
/// stream reading, and frame writing.
fn spawn_links(
    sessions: &SessionManager,
    writers: Vec<(PublicKey, mpsc::Receiver<Envelope>)>,
    events: &mpsc::Sender<Event>,
    state: &watch::Receiver<TrustedInitialState>,
    stop: &watch::Receiver<bool>,
) -> Vec<JoinHandle<()>> {
    let mut tasks = Vec::with_capacity(writers.len() * 3);
    for (key, frames) in writers {
        let Some(handle) = sessions.peer(key).cloned() else {
            continue;
        };
        tasks.push(tokio::spawn(link::watch_link(
            handle.clone(),
            events.clone(),
            stop.clone(),
        )));
        tasks.push(tokio::spawn(link::read_peer(
            handle.clone(),
            events.clone(),
            stop.clone(),
        )));
        tasks.push(tokio::spawn(link::write_peer(
            handle,
            frames,
            state.clone(),
            stop.clone(),
        )));
    }
    tasks
}

/// Where and as whom a generation listens.
struct Binding {
    identity: MachineIdentity,
    address: SocketAddr,
    /// Advertise and browse with mDNS and UDP subnet discovery. Tests use
    /// manual addresses only.
    mdns: bool,
    /// Open the session's pointer probe. Without it, as on Wayland or with
    /// no display, the generation still receives handoffs.
    probe: bool,
    /// Allow background `config.toml` persistence for learned MACs and
    /// `LayoutSync` updates (`true` in production, `false` in loopback tests).
    persist_to_disk: bool,
    /// Platform clipboard provider for cross-host clipboard and file sync.
    clipboard: Arc<dyn ClipboardProvider>,
}

impl FlowRuntime {
    /// Start a generation for `start.config`.
    pub(crate) async fn start(start: FlowStart) -> Result<Self, FlowRuntimeError> {
        let identity = tokio::task::spawn_blocking(identity::load)
            .await
            .map_err(|_| FlowRuntimeError::IdentityTask)??;
        let max_file_bytes = if start.config.max_file_size_mib == 0 {
            0
        } else {
            u64::from(start.config.max_file_size_mib).saturating_mul(1024 * 1024)
        };
        #[cfg(target_os = "windows")]
        let clipboard: Arc<dyn ClipboardProvider> = Arc::new(
            SystemClipboard::with_staging_root_and_limit(default_staging_root(), max_file_bytes),
        );
        #[cfg(not(target_os = "windows"))]
        let clipboard: Arc<dyn ClipboardProvider> = {
            let _ = (max_file_bytes, default_staging_root);
            Arc::new(SystemClipboard::new())
        };
        Self::start_on(
            start,
            Binding {
                identity,
                address: SocketAddr::from((Ipv6Addr::UNSPECIFIED, DEFAULT_PORT)),
                mdns: true,
                probe: true,
                persist_to_disk: true,
                clipboard,
            },
        )
    }

    #[expect(
        clippy::too_many_lines,
        reason = "wires QUIC endpoint, mDNS/UDP subnet discovery, AdapterWatcher, pointer loop, clipboard watcher, and Actor supervisor together"
    )]
    fn start_on(start: FlowStart, binding: Binding) -> Result<Self, FlowRuntimeError> {
        let FlowStart {
            config,
            app_settings,
            inventory,
            observable,
            hardware,
            saved,
            commands,
        } = start;
        let Binding {
            identity,
            address,
            mdns,
            probe,
            persist_to_disk,
            clipboard,
        } = binding;
        let local_key = identity.public_key();
        let local_public_key = FlowPublicKey::from_bytes(*local_key.as_bytes());
        let peer_keys: Vec<PublicKey> = config
            .peers()
            .iter()
            .map(|peer| PublicKey::new(*peer.public_key.as_bytes()))
            .collect();
        let endpoint = Arc::new(bind(
            address,
            identity,
            PeerTrust::pinned(peer_keys.iter().copied()),
            hello_for_config(local_key, &config),
        )?);
        let endpoint_port = endpoint.local_addr()?.port();
        let (advertiser, browser, udp_discovery, adapter_watcher) = if mdns {
            let udp = UdpSubnetDiscovery::start(
                local_key,
                endpoint_port,
                PROTOCOL_MIN,
                PROTOCOL_MAX,
            )
            .map(Arc::new)
            .inspect_err(|error| {
                warn!(%error, "Flow UDP subnet discovery is unavailable; mDNS and manual addresses still work");
            })
            .ok();
            (
                advertise(&endpoint)?,
                browse(),
                udp,
                Some(AdapterWatcher::start()),
            )
        } else {
            (None, None, None, None)
        };
        let udp_source: Option<Arc<dyn CandidateSource>> = udp_discovery
            .as_ref()
            .map(|u| Arc::clone(u) as Arc<dyn CandidateSource>);

        let (stop, stop_rx) = watch::channel(false);
        let (events_tx, events_rx) = mpsc::channel(EVENT_QUEUE);
        let (crossings_tx, crossings_rx) = mpsc::channel(CROSSING_QUEUE);
        let (state_tx, state_rx) = watch::channel(TrustedInitialState::default());
        let pointer =
            PointerThread::start(probe, crossings_tx).map_err(FlowRuntimeError::Pointer)?;
        let waker = pointer.waker();

        let mut writers = Vec::with_capacity(peer_keys.len());
        let mut peers = Vec::with_capacity(peer_keys.len());
        for (peer, key) in config.peers().iter().zip(&peer_keys) {
            let (frames_tx, frames_rx) = mpsc::channel(FRAME_QUEUE);
            writers.push((*key, frames_rx));
            peers.push(ActorPeer::new(*key, peer, frames_tx));
        }
        // The actor publishes the initial state before any session can
        // become trusted and read it.
        let mut actor = Actor::new(
            ActorContext {
                local_public_key,
                config: Arc::clone(&config),
                app_settings,
                peers,
                inventory,
                state: state_tx,
                pointer,
                observable,
                hardware,
                clipboard,
                saved,
                persist_to_disk,
            },
            ActorInputs {
                events: events_rx,
                events_tx: events_tx.clone(),
                crossings: crossings_rx,
                commands,
                stop: stop_rx.clone(),
            },
        );

        let sessions =
            Arc::new(SessionManager::start(
                Arc::clone(&endpoint),
                config.peers().iter().zip(&peer_keys).map(|(peer, key)| {
                    peer_config(peer, *key, browser.as_ref(), udp_source.as_ref())
                }),
                Arc::new(WholeState(state_rx.clone())),
                SessionPolicy::default(),
            )?);

        actor.attach(Arc::clone(&sessions));
        let mut tasks = spawn_links(&sessions, writers, &events_tx, &state_rx, &stop_rx);
        if let Some(ref watcher) = adapter_watcher {
            let mut rx = watcher.subscribe();
            let sessions_nudge = Arc::clone(&sessions);
            let udp_nudge = udp_discovery.clone();
            let mut stop_watch = stop_rx;
            tasks.push(tokio::spawn(async move {
                loop {
                    tokio::select! {
                        _ = stop_watch.changed() => break,
                        res = rx.changed() => {
                            if res.is_err() {
                                break;
                            }
                            debug!("IPv4 network interfaces changed; nudging Flow sessions and UDP beacons");
                            if let Some(ref udp) = udp_nudge {
                                udp.reannounce();
                            }
                            sessions_nudge.nudge_reconnect();
                        }
                    }
                }
            }));
        }

        info!(peers = peer_keys.len(), "Flow runtime started");
        Ok(Self {
            stop,
            actor: tokio::spawn(actor.run()),
            tasks,
            sessions,
            endpoint,
            waker,
            advertiser,
            udp_discovery,
            adapter_watcher,
        })
    }

    /// The address the endpoint listens on.
    #[cfg(test)]
    fn local_addr(&self) -> SocketAddr {
        self.endpoint
            .local_addr()
            .expect("a bound endpoint has an address")
    }

    /// The waker the OS hook callback calls on pointer motion.
    pub(crate) fn pointer_waker(&self) -> PointerWaker {
        self.waker.clone()
    }

    /// End the generation: stop the actor and the pointer thread, close the
    /// sessions, then the endpoint.
    pub(crate) async fn stop(self) {
        let _ = self.stop.send(true);
        for task in &self.tasks {
            task.abort();
        }
        drop(self.adapter_watcher);
        drop(self.udp_discovery);
        if self.actor.await.is_err() {
            warn!("the Flow actor panicked");
        }
        if let Some(sessions) = Arc::into_inner(self.sessions) {
            sessions.shutdown().await;
        }
        drop(self.advertiser);
        // Every connection is closed, so this is the last reference unless a
        // response task still holds a stream; then the socket closes when it
        // ends.
        if let Some(endpoint) = Arc::into_inner(self.endpoint) {
            endpoint.close().await;
        }
        info!("Flow runtime stopped");
    }
}

/// Milliseconds since the Unix epoch, or zero before it.
fn unix_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| u64::try_from(elapsed.as_millis()).ok())
        .unwrap_or(0)
}

/// Where the session looks for `peer`: mDNS and UDP subnet beacons when
/// available, then its manual addresses. Addresses are hints; the pinned key
/// decides trust.
fn peer_config(
    peer: &FlowPeer,
    key: PublicKey,
    browser: Option<&Arc<dyn CandidateSource>>,
    udp: Option<&Arc<dyn CandidateSource>>,
) -> PeerConfig {
    let mut sources = Vec::<Arc<dyn CandidateSource>>::new();
    if let Some(browser) = browser {
        sources.push(Arc::clone(browser));
    }
    if let Some(udp) = udp {
        sources.push(Arc::clone(udp));
    }
    if !peer.addresses.is_empty() {
        sources.push(Arc::new(ManualCandidateSource::new(
            peer.addresses.iter().cloned(),
        )));
    }
    PeerConfig {
        public_key: key,
        sources,
    }
}

/// Bind `address`. The IPv6 wildcard binds dual-stack, so a peer reachable
/// only over IPv6 connects too; on a host without IPv6 it falls back to the
/// IPv4 wildcard on the same port.
pub(super) fn bind(
    address: SocketAddr,
    identity: MachineIdentity,
    trust: PeerTrust,
    hello: proto::Hello,
) -> Result<FlowEndpoint, TransportError> {
    match FlowEndpoint::bind(address, identity.clone(), trust.clone(), hello.clone()) {
        Err(TransportError::Io(error))
            if address.ip() == Ipv6Addr::UNSPECIFIED
                && error.kind() != io::ErrorKind::AddrInUse =>
        {
            debug!(%error, "Flow cannot listen on IPv6 here; listening on IPv4 only");
            FlowEndpoint::bind(
                SocketAddr::from((Ipv4Addr::UNSPECIFIED, address.port())),
                identity,
                trust,
                hello,
            )
        }
        result => result,
    }
}

pub(super) fn hello(local_key: PublicKey) -> proto::Hello {
    proto::Hello {
        proto_min: PROTOCOL_MIN,
        proto_max: PROTOCOL_MAX,
        public_key: local_key.as_bytes().to_vec(),
        machine_name: machine_name(),
        platform: platform().into(),
        app_version: env!("CARGO_PKG_VERSION").to_owned(),
        ..Default::default()
    }
}

pub(super) fn hello_for_config(local_key: PublicKey, config: &FlowConfig) -> proto::Hello {
    let mut message = hello(local_key);
    let mut caps = vec![proto::Capability::TopologySync.into()];
    if config.transition_key_buffer || config.virtual_keyboard_kvm {
        caps.push(proto::Capability::KeyboardTunnel.into());
    }
    if config.clipboard_sync {
        caps.push(proto::Capability::ClipboardText.into());
        if config.clipboard_html {
            caps.push(proto::Capability::ClipboardHtml.into());
        }
        if config.clipboard_files {
            caps.push(proto::Capability::ClipboardFiles.into());
            if config.drag_drop_enabled {
                caps.push(proto::Capability::CrossDragDrop.into());
            }
        }
    }
    message.capabilities = caps;
    message
}

#[cfg(test)]
pub(super) fn hello_with_clipboard(local_key: PublicKey, clipboard_sync: bool) -> proto::Hello {
    let mut message = hello(local_key);
    if clipboard_sync {
        message.capabilities = vec![
            proto::Capability::ClipboardText.into(),
            proto::Capability::ClipboardFiles.into(),
        ];
    }
    message
}

fn advertise(endpoint: &FlowEndpoint) -> Result<Option<MdnsAdvertiser>, FlowRuntimeError> {
    let record = MdnsRecord::new(endpoint.public_key(), PROTOCOL_MIN, PROTOCOL_MAX)?;
    let port = endpoint.local_addr()?.port();
    match MdnsAdvertiser::start(record, port) {
        Ok(advertiser) => Ok(Some(advertiser)),
        Err(error) => {
            warn!(%error, "Flow mDNS advertisement is unavailable; manual addresses still work");
            Ok(None)
        }
    }
}

fn browse() -> Option<Arc<dyn CandidateSource>> {
    match MdnsCandidateSource::browse(PROTOCOL_MIN, PROTOCOL_MAX) {
        Ok(browser) => Some(Arc::new(browser)),
        Err(error) => {
            warn!(%error, "Flow mDNS browsing is unavailable; only manual addresses work");
            None
        }
    }
}

/// The name peers show for this machine: its host name, without the
/// `.local` suffix macOS gives it. Presentation only.
pub(super) fn machine_name() -> String {
    let host = gethostname::gethostname().to_string_lossy().into_owned();
    let name = host.strip_suffix(".local").unwrap_or(&host).trim();
    if name.is_empty() {
        "FluentLogi".to_owned()
    } else {
        name.to_owned()
    }
}

pub(super) fn platform() -> proto::Platform {
    if cfg!(target_os = "macos") {
        proto::Platform::Macos
    } else if cfg!(target_os = "windows") {
        proto::Platform::Windows
    } else if cfg!(target_os = "linux") {
        if std::env::var_os("WAYLAND_DISPLAY").is_some() {
            proto::Platform::LinuxWayland
        } else {
            proto::Platform::LinuxX11
        }
    } else {
        proto::Platform::Other
    }
}
