//! Starts and stops Flow generations as the agent arms and as the Flow
//! configuration changes.
//!
//! The orchestrator pushes the configuration and the device inventory; both
//! are `watch` values, so a burst of updates coalesces. A supervisor task,
//! spawned when the agent arms, runs at most one [`FlowRuntime`]: it starts
//! one when Flow is enabled and has a peer, and replaces it whenever the
//! configuration changes. The OS hook reaches the current generation's
//! pointer thread through [`FlowInput`].

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::Duration;

use openlogi_core::config::{AppSettings, FlowConfig, FlowPeerName};
use openlogi_flow::wol::{MacAddress, send_wake_on_lan};
use openlogi_hid::{ChannelPool, DeviceIoGate};
use openlogi_ipc::FlowPeerStatus;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};

use super::auto_channels::{
    LocalProbedDevice, PeerAnnouncedSnapshot, persist_auto_detected_channels,
};
use super::devices::{InventoryDevice, identity_for_record};
use super::pairing::FlowPairing;
use super::pointer::PointerWaker;
use super::runtime::{FlowControlCommand, FlowHardware, FlowRuntime, FlowStart};
use crate::observable::ObservableState;
use crate::receiver_access::ReceiverAccess;

#[cfg(test)]
mod tests;

/// How long a generation that failed to start waits before trying again,
/// unless the configuration changes first.
const RETRY_DELAY: Duration = Duration::from_secs(30);
const CONTROL_COMMAND_QUEUE: usize = 16;

/// The OS hook's entry into Flow: wakes the current generation's pointer
/// thread after cursor motion.
#[derive(Clone, Debug, Default)]
pub struct FlowInput {
    waker: Arc<RwLock<Option<PointerWaker>>>,
}

impl FlowInput {
    /// Record that the cursor moved. Never blocks, so the hook callback may
    /// call it: while a generation is being swapped the motion is dropped,
    /// and the next motion wakes the new pointer thread.
    pub fn moved(&self) {
        if let Ok(waker) = self.waker.try_read()
            && let Some(waker) = waker.as_ref()
        {
            waker.moved();
        }
    }

    fn set(&self, waker: Option<PointerWaker>) {
        *self.waker.write().unwrap_or_else(PoisonError::into_inner) = waker;
    }
}

/// Owns Flow for the agent's lifetime. Cloning shares the same controller.
#[derive(Clone)]
pub struct FlowController {
    inner: Arc<Inner>,
}

struct Inner {
    config: watch::Sender<Arc<FlowConfig>>,
    app_settings: watch::Sender<Arc<AppSettings>>,
    inventory: watch::Sender<Arc<[InventoryDevice]>>,
    saved: watch::Sender<u64>,
    stop: watch::Sender<bool>,
    input: FlowInput,
    runtime_commands: RwLock<Option<mpsc::Sender<FlowControlCommand>>>,
    observable: Arc<ObservableState>,
    hardware: FlowHardware,
    supervisor: Mutex<Option<JoinHandle<()>>>,
    pairing: FlowPairing,
}

impl FlowController {
    /// A dormant controller for `config`. Nothing runs until [`Self::arm`].
    /// `receiver_access` must be the agent's shared instance, so a Flow
    /// transfer excludes the other receiver users.
    pub(crate) fn new(
        config: &FlowConfig,
        observable: Arc<ObservableState>,
        channel_pool: ChannelPool,
        receiver_access: ReceiverAccess,
        device_io: DeviceIoGate,
        dfu_quiescent: Arc<AtomicBool>,
    ) -> Self {
        let (config, _) = watch::channel(Arc::new(config.clone()));
        let (app_settings, _) = watch::channel(Arc::new(AppSettings::default()));
        let (inventory, _) = watch::channel(Arc::from(Vec::new()));
        let (saved, _) = watch::channel(0_u64);
        let (stop, _) = watch::channel(false);
        let pairing = FlowPairing::new_with_saved(Arc::clone(&observable), saved.clone());
        Self {
            inner: Arc::new(Inner {
                config,
                app_settings,
                inventory,
                saved,
                stop,
                input: FlowInput::default(),
                runtime_commands: RwLock::new(None),
                pairing,
                observable,
                hardware: FlowHardware {
                    channel_pool,
                    receiver_access,
                    device_io,
                    dfu_quiescent,
                },
                supervisor: Mutex::new(None),
            }),
        }
    }

    /// The handle the OS hook calls on cursor motion.
    #[must_use]
    pub fn input(&self) -> FlowInput {
        self.inner.input.clone()
    }

    /// Pairing other computers, which the GUI opens while the user pairs.
    #[must_use]
    pub fn pairing(&self) -> &FlowPairing {
        &self.inner.pairing
    }

    /// Changes whenever pairing or Flow runtime background persistence saves
    /// an update into `config.toml` (new peer, learned WoL MAC, auto-detected
    /// Easy-Switch channels, or incoming `LayoutSync`).
    #[must_use]
    pub fn saved(&self) -> watch::Receiver<u64> {
        self.inner.saved.subscribe()
    }

    /// Update `app_settings` used for HUD popup evaluation during Flow events.
    pub(crate) fn update_app_settings(&self, settings: &AppSettings) {
        self.inner.app_settings.send_if_modified(|current| {
            if **current == *settings {
                return false;
            }
            *current = Arc::new(settings.clone());
            true
        });
    }

    /// Use `config` from now on. A change restarts the running generation;
    /// an equal configuration changes nothing.
    pub(crate) fn update_config(&self, config: &FlowConfig) {
        self.inner.config.send_if_modified(|current| {
            if **current == *config {
                return false;
            }
            *current = Arc::new(config.clone());
            true
        });
    }

    /// Replace the device inventory the running generation sees.
    pub(crate) fn update_devices(&self, devices: Vec<InventoryDevice>) {
        self.inner.inventory.send_if_modified(|current| {
            if **current == *devices {
                return false;
            }
            *current = Arc::from(devices);
            true
        });
    }

    /// Trigger an immediate software Flow handoff to `peer`. If `peer` is
    /// offline and Wake-on-LAN is enabled with a known MAC address, broadcasts
    /// a magic packet first.
    pub async fn switch_to_peer(&self, peer: FlowPeerName) -> Result<(), String> {
        if self.inner.hardware.dfu_quiescent.load(Ordering::Acquire) {
            return Err(
                "Firmware DFU session is active; Flow device switching is paused".to_owned(),
            );
        }
        let current_cfg = Arc::clone(&self.inner.config.borrow());
        if !current_cfg.enabled {
            return Err("Flow is currently disabled".to_owned());
        }
        if current_cfg.peer(peer.as_str()).is_none() {
            return Err(format!("unknown Flow peer {:?}", peer.as_str()));
        }
        let sender = self
            .inner
            .runtime_commands
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if let Some(tx) = sender {
            let (reply_tx, reply_rx) = oneshot::channel();
            if tx
                .send(FlowControlCommand::SwitchToPeer {
                    peer: peer.clone(),
                    reply: reply_tx,
                })
                .await
                .is_ok()
                && let Ok(outcome) = reply_rx.await
            {
                if outcome.is_ok() {
                    return Ok(());
                }
                // If the peer is offline and WoL is enabled, send magic packets automatically.
                if current_cfg.wake_on_lan_enabled && self.wake_peer(peer.clone()).await.is_ok() {
                    return Err(format!(
                        "{} is offline; sent Wake-on-LAN magic packet",
                        peer.as_str()
                    ));
                }
                return outcome;
            }
        }
        if current_cfg.wake_on_lan_enabled && self.wake_peer(peer.clone()).await.is_ok() {
            return Err(format!(
                "{} is offline; sent Wake-on-LAN magic packet",
                peer.as_str()
            ));
        }
        Err(format!(
            "Flow runtime is not connected to {}",
            peer.as_str()
        ))
    }

    /// Switch to the next connected Flow peer (or wake the first configured
    /// WoL-capable peer when none are connected).
    pub async fn switch_to_next_peer(&self) -> Result<FlowPeerName, String> {
        let snapshot = self.inner.observable.snapshot().flow;
        if !snapshot.enabled {
            return Err("Flow is currently disabled".to_owned());
        }
        if snapshot.peers.is_empty() {
            return Err("no Flow peers are configured".to_owned());
        }
        // If KVM is currently active on peer `i`, pick the next connected peer after `i`.
        let active_idx = snapshot.peers.iter().position(|p| p.kvm_active);
        let start = active_idx.map_or(0, |i| (i + 1) % snapshot.peers.len());
        for offset in 0..snapshot.peers.len() {
            let idx = (start + offset) % snapshot.peers.len();
            let candidate = &snapshot.peers[idx];
            if candidate.state == openlogi_ipc::FlowLinkState::Connected {
                self.switch_to_peer(candidate.name.clone()).await?;
                return Ok(candidate.name.clone());
            }
        }
        let first = snapshot.peers[0].name.clone();
        self.switch_to_peer(first.clone()).await?;
        Ok(first)
    }

    /// Broadcast IEEE 802.3 Wake-on-LAN magic packets for `peer` using its
    /// configured or passively learned LAN MAC address.
    pub async fn wake_peer(&self, peer: FlowPeerName) -> Result<u32, String> {
        let cfg = Arc::clone(&self.inner.config.borrow());
        if !cfg.wake_on_lan_enabled {
            return Err("Wake-on-LAN is disabled in Flow settings".to_owned());
        }
        let configured_mac = cfg.peer(peer.as_str()).and_then(|p| p.mac_address.clone());
        let observed_mac = self
            .inner
            .observable
            .snapshot()
            .flow
            .peers
            .into_iter()
            .find(|p| p.name == peer)
            .and_then(|p| p.mac_address);
        let Some(mac_text) = configured_mac.or(observed_mac) else {
            return Err(format!(
                "no MAC address known for {} yet; connect once on LAN or set mac_address in Flow Studio",
                peer.as_str()
            ));
        };
        let target_hint = cfg.peer(peer.as_str()).and_then(|p| {
            p.addresses.iter().find_map(|addr| {
                addr.parse::<std::net::SocketAddr>()
                    .map(|sa| sa.ip())
                    .or_else(|_| addr.parse::<std::net::IpAddr>())
                    .ok()
            })
        });
        let mac: MacAddress = mac_text
            .parse()
            .map_err(|e: openlogi_flow::wol::MacAddressError| e.to_string())?;
        let sent = tokio::task::spawn_blocking(move || send_wake_on_lan(mac, target_hint))
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| e.to_string())?;
        let cmd_tx = self
            .inner
            .runtime_commands
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if let Some(tx) = cmd_tx {
            let _ = tx.try_send(FlowControlCommand::NudgeReconnect);
        }
        u32::try_from(sent).map_err(|e| e.to_string())
    }

    /// Probe connected HID++ `0x1814`/`0x1815` devices and combine them with
    /// live peer `AnnounceDevices` records to populate `[flow.devices]`
    /// Easy-Switch slots automatically.
    pub async fn auto_detect_channels(&self) -> Result<u32, String> {
        if self.inner.hardware.dfu_quiescent.load(Ordering::Acquire) {
            return Err(
                "Firmware DFU session is active; Flow channel probing is paused".to_owned(),
            );
        }
        let inventory = Arc::clone(&self.inner.inventory.borrow());
        let mut local_probed = Vec::new();
        for record in inventory
            .iter()
            .filter(|r| r.online && r.supports_change_host)
        {
            let Some(route) = record.route.clone() else {
                continue;
            };
            let Some(identity) = identity_for_record(record) else {
                continue;
            };
            let Ok(Ok(Some(raw_channel))) = tokio::time::timeout(
                Duration::from_secs(2),
                self.inner.hardware.channel_pool.open(&route),
            )
            .await
            else {
                continue;
            };
            let device_index = route.device_index();
            let mut current_host: Option<u8> = None;
            let mut host_count: u8 = 3;
            let mut slots = Vec::new();

            if record.supports_hosts_info
                && let Ok(Ok(hosts)) = tokio::time::timeout(
                    Duration::from_secs(2),
                    openlogi_hid::get_easy_switch_hosts_on_channel(&raw_channel, device_index),
                )
                .await
            {
                current_host = hosts.current;
                if let Ok(cnt) = u8::try_from(hosts.slots.len())
                    && cnt > 0
                {
                    host_count = cnt;
                }
                slots = hosts.slots;
            }
            if current_host.is_none()
                && let Ok(Ok((curr, cnt))) = tokio::time::timeout(
                    Duration::from_secs(2),
                    openlogi_hid::get_change_host_info_on_channel(&raw_channel, device_index),
                )
                .await
            {
                current_host = Some(curr);
                if cnt > 0 {
                    host_count = cnt;
                }
            }

            if let Some(current_host) = current_host {
                local_probed.push(LocalProbedDevice {
                    key: record.key.clone(),
                    identity,
                    current_host,
                    host_count,
                    slots,
                });
            }
        }

        let peer_announces = self.snapshot_peer_announces().await;

        let path = openlogi_core::paths::config_path().map_err(|e| e.to_string())?;
        let count = tokio::task::spawn_blocking(move || {
            persist_auto_detected_channels(&path, &local_probed, &peer_announces)
        })
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;

        if count > 0 {
            self.inner.saved.send_modify(|n| *n = n.saturating_add(1));
            debug!(count, "Flow auto-detected Easy-Switch device channels");
        }
        Ok(count)
    }

    async fn snapshot_peer_announces(&self) -> Vec<PeerAnnouncedSnapshot> {
        let sender = self
            .inner
            .runtime_commands
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let Some(tx) = sender else {
            return Vec::new();
        };
        let (reply_tx, reply_rx) = oneshot::channel();
        if tx
            .send(FlowControlCommand::SnapshotPeerAnnounces { reply: reply_tx })
            .await
            .is_ok()
        {
            reply_rx.await.unwrap_or_default()
        } else {
            Vec::new()
        }
    }

    /// Cancel any active incoming bulk clipboard or drag-and-drop file transfer.
    pub fn cancel_transfer(&self) {
        let sender = self
            .inner
            .runtime_commands
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if let Some(tx) = sender {
            let _ = tx.try_send(FlowControlCommand::CancelTransfer);
        }
    }

    /// Start supervising Flow. The agent calls this once it arms; later calls
    /// and calls after [`Self::shutdown`] do nothing.
    pub fn arm(&self) {
        let mut supervisor = self
            .inner
            .supervisor
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if supervisor.is_some() || *self.inner.stop.borrow() {
            return;
        }
        *supervisor = Some(tokio::spawn(supervise(Arc::clone(&self.inner))));
    }

    /// Stop the running generation, the supervisor, and pairing, and wait
    /// for all of them.
    pub async fn shutdown(&self) {
        self.inner.stop.send_replace(true);
        self.inner.pairing.stop().await;
        let supervisor = self
            .inner
            .supervisor
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(supervisor) = supervisor
            && supervisor.await.is_err()
        {
            warn!("the Flow supervisor panicked");
        }
    }
}

#[cfg(test)]
impl FlowController {
    /// The configuration the supervisor sees.
    pub(crate) fn current_config(&self) -> Arc<FlowConfig> {
        Arc::clone(&self.inner.config.borrow())
    }

    /// The inventory the running generation sees.
    pub(crate) fn current_devices(&self) -> Arc<[InventoryDevice]> {
        Arc::clone(&self.inner.inventory.borrow())
    }
}

/// Run one generation per configuration until told to stop.
async fn supervise(inner: Arc<Inner>) {
    let mut config = inner.config.subscribe();
    let mut stop = inner.stop.subscribe();
    loop {
        if *stop.borrow_and_update() {
            break;
        }
        let current = Arc::clone(&config.borrow_and_update());
        let wanted = current.enabled && !current.peers().is_empty();
        let runtime = if wanted {
            start(&inner, &current).await
        } else {
            None
        };
        if runtime.is_none() {
            publish_dormant(&inner.observable, &current);
        }
        let retry = wanted && runtime.is_none();
        let stopping = tokio::select! {
            changed = config.changed() => changed.is_err(),
            _ = stop.changed() => true,
            () = tokio::time::sleep(RETRY_DELAY), if retry => false,
        };
        *inner
            .runtime_commands
            .write()
            .unwrap_or_else(PoisonError::into_inner) = None;
        if let Some(runtime) = runtime {
            inner.input.set(None);
            runtime.stop().await;
        }
        if stopping {
            break;
        }
    }
    let current = Arc::clone(&inner.config.borrow());
    publish_dormant(&inner.observable, &current);
}

async fn start(inner: &Inner, config: &Arc<FlowConfig>) -> Option<FlowRuntime> {
    let (cmd_tx, cmd_rx) = mpsc::channel(CONTROL_COMMAND_QUEUE);
    let started = FlowRuntime::start(FlowStart {
        config: Arc::clone(config),
        app_settings: inner.app_settings.subscribe(),
        inventory: inner.inventory.subscribe(),
        observable: Arc::clone(&inner.observable),
        hardware: inner.hardware.clone(),
        saved: inner.saved.clone(),
        commands: cmd_rx,
    })
    .await;
    match started {
        Ok(runtime) => {
            inner.input.set(Some(runtime.pointer_waker()));
            *inner
                .runtime_commands
                .write()
                .unwrap_or_else(PoisonError::into_inner) = Some(cmd_tx);
            info!(peers = config.peers().len(), "Flow started");
            Some(runtime)
        }
        Err(error) => {
            warn!(%error, "cannot start Flow; retrying later");
            None
        }
    }
}

/// Report the configured peers as unreachable while no generation runs.
fn publish_dormant(observable: &ObservableState, config: &FlowConfig) {
    observable.set_flow_peers(
        config.enabled,
        config
            .peers()
            .iter()
            .map(|peer| {
                FlowPeerStatus::dormant(
                    peer.name.clone(),
                    peer.public_key,
                    peer.mac_address.clone(),
                )
            })
            .collect(),
    );
}
