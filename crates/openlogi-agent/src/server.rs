//! tarpc IPC server: backs the [`Agent`] service with the orchestrator and the
//! agent-core device-I/O helpers, listening on the agent's local IPC socket
//! (a Unix-domain socket on Unix, a named pipe on Windows).
//!
//! The agent owns all device I/O, so the GUI never opens a device - it routes
//! "apply now" / "read" commands here, and polls snapshots.

pub(crate) mod backlight;
mod haptic_restore;
mod settings;

use std::sync::{Arc, PoisonError};
use std::time::{Duration, Instant};

use futures::StreamExt as _;
use openlogi_agent_core::action_ring::{
    ActionRingActivation, ActionRingAdjustOutcome, ActionRingManager,
};
use openlogi_agent_core::backlight_overlay::BacklightOverlayManager;
use openlogi_agent_core::event_monitor::SharedEventMonitor;
use openlogi_agent_core::macro_runner::{MacroHostCallbacks, MacroRunner};
use openlogi_agent_core::observable::ObservableState;
use openlogi_agent_core::orchestrator::{self, Orchestrator, SharedHandles};
use openlogi_agent_core::runtime::{ActionDispatcher, ActionRequest};
use openlogi_core::binding::{Action, ActionRingSlot, RingAdjustSpec, WorkflowStep};
use openlogi_core::config::{
    ConfigFile, ConfigRevision, DeviceWorkflowOp, FlowPeerName, Lighting, SmartAction,
};
use openlogi_core::device::{
    BatteryInfo, BatteryLevel, BatteryStatus, DeviceInventory, DeviceKind,
};
use openlogi_core::hid::{CrownState, CrownTactileMode, TouchpadConfig, TouchpadState};
use openlogi_hid::{
    BacklightChange, BacklightState, DeviceRoute, Dpi, DpiInfo, EasySwitchHosts, FnLockState,
    ForceSensingInfo, HapticRestore, HapticRestoreOutcome, HapticWaveform, HardwareResetReport,
    HidppOperation, LightCommand, OnboardState, PersistentRemapSummary, PointerSpeed,
    ReceiverSelector, ReportRate, ReportRateInfo, ScrollWheelMode, SidetoneLevel, SmartShiftStatus,
    WriteError,
};
use openlogi_ipc::transport;
use openlogi_ipc::{
    ActionRingCommandError, ActionRingInvocation, Agent, AgentSnapshot, AgentStatus,
    BacklightObservation, BootloaderRecoveryAction, ClientKind, ConfigReloadError,
    DfuSessionStatus, FirmwareInventoryReport, FirmwareVerificationResult, FlowIdentity,
    FlowPairTarget, FlowPairingCommandError, Generation, Identity, LockKeyObservation,
    LvfsUpdateCandidate, MonitorEvent, NoticeKind, NoticeObservation, Observation,
    PROTOCOL_VERSION, PairingCommandError, PairingFailure, PairingUpdate, RingObservation,
    SavedConfig, SavedConfigVerdict, SmartActionRuntimeStatus, SmoothScrollObservation,
};
use succession::Compat;

use self::haptic_restore::RestoreLedger;
use crate::pairing::PairingManager;
// Brings `Listener::accept` into scope for the concrete listener `transport::bind`
// returns; `as _` keeps it anonymous (method resolution only).
use interprocess::local_socket::traits::tokio::Listener as _;
use openlogi_hook::Hook;
use tarpc::context::Context;
use tarpc::server::{BaseChannel, Channel as _};
use tokio::sync::Mutex;
use tracing::{debug, info, warn};

/// Shared handle to the agent's state, cloned per connection (and per request).
#[derive(Clone)]
pub struct AgentServer {
    pub orchestrator: Arc<Mutex<Orchestrator>>,
    pub shared: SharedHandles,
    /// Everything the GUI observes, answered from here rather than recomposed
    /// per request: reads take no orchestrator lock and no permission syscall.
    pub observable: Arc<ObservableState>,
    pub pairing: Arc<PairingManager>,
    pub event_monitor: SharedEventMonitor,
    pub action_ring: Arc<ActionRingManager>,
    pub dispatcher: ActionDispatcher,
    pub trigger_tx: tokio::sync::mpsc::UnboundedSender<ActionRequest>,
    pub macro_runner: MacroRunner,
    pub ring_haptics: RingHapticPlayer,
    pub backlight_overlay: BacklightOverlayManager,
    /// Opt-in `127.0.0.1:10134` Logi Craft SDK WebSocket bridge for native Crown plugins.
    pub(crate) crown_ws: Arc<crate::crown_ws::CrownPluginBridge>,
    /// Opt-in background update-feed poller for headless tray & snapshot awareness.
    pub(crate) update_monitor: Arc<crate::update_monitor::UpdateFeedMonitor>,
    /// Firmware inspection, manual LVFS lookup, and hardware-signed DFU session manager.
    pub(crate) firmware: Arc<crate::firmware::FirmwareManager>,
    /// Rate-limits rapid 2-way analog scrubbing haptics to at most ~28 Hz (`35 ms`).
    pub last_adjust_haptic: Arc<std::sync::Mutex<Option<Instant>>>,
    /// Forwards each connection's [`ClientKind`] declaration to the
    /// dormancy gate.
    pub demand: tokio::sync::mpsc::UnboundedSender<ClientKind>,
}

impl AgentServer {
    /// Build a server and start the coalescing Actions Ring haptic worker.
    /// The second return is the demand channel the dormancy gate drains.
    #[expect(
        clippy::too_many_arguments,
        reason = "the IPC server owns the agent's independent runtime services"
    )]
    pub fn new(
        orchestrator: Arc<Mutex<Orchestrator>>,
        shared: SharedHandles,
        observable: Arc<ObservableState>,
        pairing: Arc<PairingManager>,
        event_monitor: SharedEventMonitor,
        action_ring: Arc<ActionRingManager>,
        dispatcher: ActionDispatcher,
        trigger_tx: tokio::sync::mpsc::UnboundedSender<ActionRequest>,
        backlight_overlay: BacklightOverlayManager,
    ) -> (Self, tokio::sync::mpsc::UnboundedReceiver<ClientKind>) {
        action_ring.attach_scroll_preferences(Arc::clone(&shared.scroll_preferences));
        let ring_haptics = RingHapticPlayer::spawn(shared.clone());
        let crown_ws = crate::crown_ws::CrownPluginBridge::new(Arc::clone(&observable));
        let update_monitor =
            crate::update_monitor::UpdateFeedMonitor::new(Arc::clone(&observable));
        let firmware = crate::firmware::FirmwareManager::new(
            Arc::clone(&orchestrator),
            shared.clone(),
        );
        let (demand, declarations) = tokio::sync::mpsc::unbounded_channel();
        (
            Self {
                orchestrator,
                shared,
                observable,
                pairing,
                event_monitor,
                action_ring,
                dispatcher,
                trigger_tx,
                macro_runner: MacroRunner::default(),
                ring_haptics,
                backlight_overlay,
                crown_ws,
                update_monitor,
                firmware,
                last_adjust_haptic: Arc::new(std::sync::Mutex::new(None)),
                demand,
            },
            declarations,
        )
    }

    /// Re-read `config.toml` for [`Agent::reload_config`], or for
    /// [`Agent::reload_saved_config`] when the GUI's save is given. The
    /// revision is that of the text the config is parsed from, so an edit
    /// that lands after the read cannot pass for the save.
    async fn reload(
        &self,
        saved: Option<&SavedConfig>,
    ) -> Result<ConfigRevision, ConfigReloadError> {
        match ConfigFile::load_or_default() {
            Ok((config, file)) => {
                let revision = file.revision();
                let launch_at_login = config.app_settings.launch_at_login;
                #[cfg(target_os = "macos")]
                let app_icon = config.app_settings.app_icon;
                #[cfg(any(target_os = "macos", target_os = "windows"))]
                let show_in_menu_bar = config.app_settings.show_in_menu_bar;
                let language = config.app_settings.language.clone();
                crate::logging::apply_level(config.app_settings.log_level);
                // The menu reads the config on the main thread, from its own
                // copy.
                #[cfg(target_os = "macos")]
                crate::tray::set_config(Arc::new(config.clone()));
                #[cfg(target_os = "windows")]
                crate::tray_windows::set_config(Arc::new(config.clone()));
                self.update_monitor.reconcile(&config.app_settings);
                #[cfg(target_os = "windows")]
                {
                    crate::hotkey_windows::set_hotkey(
                        config.app_settings.smooth_scroll_hotkey.clone(),
                    );
                    crate::hotkey_windows::set_actions_ring_hotkey(
                        config.action_ring.shortcut.clone(),
                    );
                }
                match saved {
                    None => self.orchestrator.lock().await.reload_config(config),
                    Some(saved) => self
                        .orchestrator
                        .lock()
                        .await
                        .reload_saved_config(config, revision, saved),
                }
                let crown_ws_enabled = self
                    .orchestrator
                    .lock()
                    .await
                    .any_crown_plugin_websocket_enabled();
                self.crown_ws.reconcile(crown_ws_enabled).await;
                #[cfg(target_os = "windows")]
                {
                    let smart_hotkeys =
                        self.orchestrator.lock().await.active_smart_action_hotkeys();
                    crate::hotkey_windows::set_smart_action_hotkeys(smart_hotkeys);
                }
                self.observable.set_config_revision(revision);
                self.dispatcher.cancel_all_buttons();
                // The GUI's launch-at-login toggle reaches us through this
                // reload, so re-reconcile the autostart from the new config.
                crate::autostart::reconcile(launch_at_login);
                // So does the app icon, and the menu-bar item is ours to
                // restyle - the GUI can only reach the Dock and the bundle.
                #[cfg(target_os = "macos")]
                crate::tray::set_icon(app_icon);
                // The "Show in menu bar" toggle too: install or remove the
                // item now rather than at the next agent launch.
                #[cfg(target_os = "macos")]
                crate::tray::set_visible(show_in_menu_bar, app_icon);
                #[cfg(target_os = "windows")]
                crate::tray_windows::set_visible(show_in_menu_bar);
                // And the interface language: re-resolve the process locale.
                // Both tray menus rebuild each time they open and pick it up
                // alone.
                openlogi_core::locale::activate(language.as_deref());
                Ok(revision)
            }
            Err(error) => {
                warn!(error = %error, "reload_config: parse failed; keeping current config");
                Err(ConfigReloadError {
                    message: error.to_string(),
                })
            }
        }
    }
    /// Reload `config.toml` from disk for internal agent actions (such as
    /// toggling smooth scrolling via global hotkey).
    pub(crate) async fn reload_from_disk(&self) -> Result<(), ConfigReloadError> {
        self.reload(None).await.map(|_| ())
    }

    /// Execute the emergency panic reset flow: release every held synthetic
    /// input, clear global MX-Shift, enter panic safe mode (publishing empty
    /// hook and capture plans), and sanitize every online HID++ route back to
    /// native firmware reporting.
    pub(crate) async fn trigger_panic_reset_all(&self) -> Vec<DeviceRoute> {
        self.dispatcher.cancel_all_buttons();
        self.action_ring.cancel_any();
        self.crown_ws.reconcile(false).await;
        let routes = {
            let mut orch = self.orchestrator.lock().await;
            orch.set_panic_safe_mode(true);
            orch.announce_panic_safe_mode(true);
            orch.online_hidpp_routes()
        };
        let mut reset_routes = Vec::new();
        for route in routes {
            let result = self
                .shared
                .device(&route)
                .run(HidppOperation::FactoryResetHardware, |channel| async move {
                    openlogi_hid::sanitize_orphaned_diversions_on(&channel, true).await
                })
                .await;
            match result {
                Ok(_) => reset_routes.push(route),
                Err(error) => {
                    warn!(%route, %error, "panic reset sanitizer failed on route");
                }
            }
        }
        info!(
            count = reset_routes.len(),
            "emergency panic reset completed"
        );
        reset_routes
    }

    /// Exit emergency panic safe mode and re-publish active remaps and capture
    /// plans.
    pub(crate) async fn exit_panic_safe_mode(&self) {
        let crown_ws_enabled = {
            let mut orch = self.orchestrator.lock().await;
            if orch.is_panic_safe_mode() {
                orch.set_panic_safe_mode(false);
                orch.announce_panic_safe_mode(false);
                info!("exited emergency panic safe mode");
            }
            orch.any_crown_plugin_websocket_enabled()
        };
        self.crown_ws.reconcile(crown_ws_enabled).await;
    }

    /// Open the Actions Ring directly without a held physical trigger (used by
    /// Desktop `"Test ring now"`, System Tray, and `fluentlogi ring open`).
    pub(crate) async fn open_action_ring_direct(&self, device_key: Option<String>) -> bool {
        let (speaker_volume, mic_muted) = sample_audio_status().await;
        let Some(session) = self
            .orchestrator
            .lock()
            .await
            .action_ring_session_with_audio(
                device_key.as_deref(),
                false,
                speaker_volume,
                mic_muted,
            )
        else {
            return false;
        };
        let haptic_route = session.haptic_route.clone();
        let invocation = self.action_ring.begin(session);
        self.ring_haptics
            .begin_session(invocation.session_id, haptic_route);
        true
    }

    /// Refresh live system and hardware readouts on an open Actions Ring session.
    pub(crate) async fn refresh_open_ring_status(&self, session_id: u64) {
        let Some(device_key) = self.action_ring.session_device_key(session_id) else {
            return;
        };
        let (speaker_volume, mic_muted) = sample_audio_status().await;
        let live = self.orchestrator.lock().await.live_ring_status(
            device_key.as_deref(),
            speaker_volume,
            mic_muted,
        );
        self.action_ring.refresh_live_status(session_id, live);
    }

    async fn step_ring_mouse_dpi(&self, device_key: Option<&str>, steps: i32) {
        let Some((_key, route)) = self
            .orchestrator
            .lock()
            .await
            .resolve_mouse_dpi_target(device_key)
        else {
            return;
        };
        let Ok(info) = self.shared.read_dpi(&route).await else {
            return;
        };
        let delta = steps.saturating_mul(50);
        let raw_target = i32::from(info.current.into_inner())
            .saturating_add(delta)
            .clamp(100, i32::from(u16::MAX));
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "clamped to 100..=u16::MAX"
        )]
        let desired = Dpi::new(raw_target as u16);
        let next_dpi = info.capabilities.nearest(desired);
        if next_dpi != info.current && self.shared.set_dpi(&route, next_dpi).await.is_ok() {
            self.orchestrator
                .lock()
                .await
                .announce_dpi_changed(&route, next_dpi.into_inner());
        }
    }

    pub(crate) fn macro_host_callbacks(&self) -> Arc<dyn MacroHostCallbacks> {
        struct AgentMacroHost {
            trigger_tx: tokio::sync::mpsc::UnboundedSender<ActionRequest>,
            dispatcher: ActionDispatcher,
        }
        impl MacroHostCallbacks for AgentMacroHost {
            fn execute_device_op(&self, device_key: Option<&str>, op: &DeviceWorkflowOp) {
                let _ = self.trigger_tx.send(ActionRequest::DeviceWorkflowControl {
                    device_key: device_key.map(str::to_owned),
                    operation: op.clone(),
                });
            }

            fn execute_system_action(&self, device_key: Option<&str>, action: &Action) {
                self.dispatcher.dispatch(action, device_key);
            }
        }
        Arc::new(AgentMacroHost {
            trigger_tx: self.trigger_tx.clone(),
            dispatcher: self.dispatcher.clone(),
        })
    }

    pub(crate) fn spawn_smart_action(
        &self,
        action: SmartAction,
        device_key: Option<String>,
    ) -> bool {
        self.macro_runner
            .trigger_press(action, device_key, self.macro_host_callbacks())
    }

    pub(crate) async fn trigger_smart_action(&self, id: &str, device_key: Option<String>) {
        let maybe_action = {
            let orch = self.orchestrator.lock().await;
            if orch.is_panic_safe_mode() {
                None
            } else {
                orch.smart_action(id)
            }
        };
        if let Some(action) = maybe_action {
            let _ = self.spawn_smart_action(action, device_key);
        } else {
            debug!(id, "requested Smart Action not found or safe mode active");
        }
    }

    pub(crate) fn run_inline_workflow(&self, steps: Vec<WorkflowStep>, device_key: Option<String>) {
        self.macro_runner
            .run_inline_workflow(steps, device_key, self.macro_host_callbacks());
    }

    pub(crate) async fn apply_standalone_two_way_spec(
        &self,
        spec: &RingAdjustSpec,
        device_key: Option<&str>,
        steps: i32,
    ) {
        if steps == 0 {
            return;
        }
        match spec {
            RingAdjustSpec::MouseDpi => {
                self.step_ring_mouse_dpi(device_key, steps).await;
            }
            other => {
                if let Some(step_action) = other.step_action(steps > 0) {
                    let count = steps.unsigned_abs().min(12);
                    for _ in 0..count {
                        self.dispatcher.dispatch(&step_action, device_key);
                    }
                }
            }
        }
    }

    pub(crate) async fn apply_ring_adjust_outcome(
        &self,
        session_id: u64,
        outcome: ActionRingAdjustOutcome,
    ) {
        let allow_haptic = {
            let mut guard = self
                .last_adjust_haptic
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let now = Instant::now();
            if guard
                .is_none_or(|prev| now.saturating_duration_since(prev) >= Duration::from_millis(35))
            {
                *guard = Some(now);
                true
            } else {
                false
            }
        };
        if allow_haptic {
            self.ring_haptics.play(
                outcome.haptic_route,
                HapticWaveform::SubtleCollision,
                "adjust",
            );
        }
        self.apply_standalone_two_way_spec(
            &outcome.spec,
            outcome.device_key.as_deref(),
            outcome.steps,
        )
        .await;
        let server = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(25)).await;
            server.refresh_open_ring_status(session_id).await;
        });
    }
}

/// Sample master speaker volume and global microphone mute state off the async executor.
pub(crate) async fn sample_audio_status() -> (Option<(u8, bool)>, Option<bool>) {
    #[cfg(target_os = "windows")]
    {
        tokio::task::spawn_blocking(|| {
            let speaker = crate::mic_windows::read_master_speaker_volume()
                .ok()
                .flatten();
            let mic = crate::mic_windows::read_mic_mute().ok().flatten();
            if let Some(muted) = mic {
                crate::tray_windows::set_cached_mic_mute(Some(muted));
            }
            (speaker, mic)
        })
        .await
        .unwrap_or((None, None))
    }
    #[cfg(not(target_os = "windows"))]
    {
        (None, None)
    }
}

/// Decide whether the agent reloaded the exact revision the GUI saved.
fn saved_config_verdict(saved: &SavedConfig, revision: ConfigRevision) -> SavedConfigVerdict {
    if saved.revision == revision {
        SavedConfigVerdict::Accepted
    } else {
        SavedConfigVerdict::FileChangedAfterSave
    }
}

#[expect(
    clippy::unused_async_trait_impl,
    reason = "the handlers that only read cached state need no await, but the RPC \
              surface reads as one thing when every method in the impl keeps the \
              `async fn` the tarpc trait declares - worth more than shaving a \
              future off a dozen of them with `std::future::ready`"
)]
impl Agent for AgentServer {
    async fn protocol_version(self, _: Context) -> u32 {
        PROTOCOL_VERSION
    }

    async fn observe_backlight(self, _: Context, since: Generation) -> BacklightObservation {
        self.backlight_overlay.observe(since).await
    }

    /// `Run::mint` is process-global, so the overlay supervisor hands its
    /// child the very same run this answers with.
    async fn identity(self, _: Context) -> Identity {
        Identity::mine(Compat::from(PROTOCOL_VERSION))
    }

    async fn status(self, _: Context) -> AgentStatus {
        self.observable.read(|state| state.status.clone())
    }

    async fn inventory(self, _: Context) -> Vec<DeviceInventory> {
        self.observable.read(|state| state.inventory.clone())
    }

    async fn reload_config(self, _: Context) -> Result<(), ConfigReloadError> {
        self.reload(None).await.map(|_| ())
    }

    async fn set_dpi(self, _: Context, route: DeviceRoute, dpi: Dpi) -> Result<(), WriteError> {
        // Harvest any unread 0x2250 sensor counts at the previous DPI before
        // changing the sensor's resolution so physical meters stay exact.
        let device_key = self.orchestrator.lock().await.telemetry_device_key(&route);
        if let Ok(sample) = self
            .shared
            .device(&route)
            .run(HidppOperation::ResolveFeature, |channel| async move {
                openlogi_hid::harvest_hardware_telemetry_on(&channel, false).await
            })
            .await
        {
            self.shared
                .telemetry
                .apply_harvest(&device_key, &sample, false);
        }
        self.shared.set_dpi(&route, dpi).await
    }

    async fn set_lighting(
        self,
        _: Context,
        route: DeviceRoute,
        lighting: Lighting,
    ) -> Result<(), WriteError> {
        self.shared.device(&route).lighting(&lighting)?.wait().await
    }

    async fn set_smartshift(
        self,
        _: Context,
        route: DeviceRoute,
        status: SmartShiftStatus,
    ) -> Result<(), WriteError> {
        self.shared.set_smartshift(&route, status).await
    }

    async fn read_dpi(self, _: Context, route: DeviceRoute) -> Result<DpiInfo, WriteError> {
        self.shared.read_dpi(&route).await
    }

    async fn read_smartshift(
        self,
        _: Context,
        route: DeviceRoute,
    ) -> Result<SmartShiftStatus, WriteError> {
        self.shared.read_smartshift(&route).await
    }

    async fn read_wheel(
        self,
        _: Context,
        route: DeviceRoute,
    ) -> Result<ScrollWheelMode, WriteError> {
        self.shared
            .device(&route)
            .run(HidppOperation::ReadWheelMode, |c| async move {
                openlogi_hid::get_scroll_wheel_mode_on(&c).await
            })
            .await
    }

    async fn read_backlight(
        self,
        _: Context,
        route: DeviceRoute,
    ) -> Result<BacklightState, WriteError> {
        self.shared.read_backlight(&route).await
    }

    async fn read_fn_lock(self, _: Context, route: DeviceRoute) -> Result<FnLockState, WriteError> {
        self.shared.read_fn_lock(&route).await
    }

    async fn read_disable_keys(
        self,
        _: Context,
        route: DeviceRoute,
    ) -> Result<openlogi_hid::DisableKeysState, WriteError> {
        self.shared.read_disable_keys(&route).await
    }

    async fn set_fn_lock(
        self,
        _: Context,
        route: DeviceRoute,
        fn_lock: bool,
    ) -> Result<FnLockState, WriteError> {
        self.shared.set_fn_lock(&route, fn_lock).await
    }

    async fn set_disable_keys(
        self,
        _: Context,
        route: DeviceRoute,
        desired: openlogi_hid::DisableKeysMask,
    ) -> Result<openlogi_hid::DisableKeysState, WriteError> {
        self.shared.set_disable_keys(&route, desired).await
    }

    async fn read_onboard(
        self,
        _: Context,
        route: DeviceRoute,
    ) -> Result<OnboardState, WriteError> {
        self.shared
            .device(&route)
            .run(HidppOperation::ReadOnboard, |c| async move {
                openlogi_hid::get_onboard_on(&c).await
            })
            .await
    }

    async fn request_accessibility_prompt(self, _: Context) {
        Hook::prompt_accessibility();
    }

    async fn start_pairing(
        self,
        _: Context,
        selector: ReceiverSelector,
    ) -> Result<(), PairingCommandError> {
        self.pairing.start(selector).await
    }

    async fn pair_device(self, _: Context, address: [u8; 6]) -> Result<(), PairingCommandError> {
        self.pairing.pair(address)
    }

    async fn cancel_pairing(self, _: Context) -> Result<(), PairingCommandError> {
        self.pairing.cancel().await
    }

    async fn unpair_device(self, _: Context, route: DeviceRoute) -> Result<(), PairingFailure> {
        self.pairing.unpair(&route).await
    }
    async fn read_report_rate(
        self,
        _: Context,
        route: DeviceRoute,
    ) -> Result<ReportRateInfo, WriteError> {
        self.shared
            .device(&route)
            .run(HidppOperation::ReadReportRate, |c| async move {
                openlogi_hid::get_report_rate_info_on(&c).await
            })
            .await
    }
    async fn set_report_rate(
        self,
        _: Context,
        route: DeviceRoute,
        rate: ReportRate,
    ) -> Result<ReportRateInfo, WriteError> {
        self.shared.set_report_rate(&route, rate).await
    }
    async fn read_pointer_speed(
        self,
        _: Context,
        route: DeviceRoute,
    ) -> Result<PointerSpeed, WriteError> {
        self.shared
            .device(&route)
            .run(HidppOperation::ReadPointerScaling, |c| async move {
                openlogi_hid::get_pointer_speed_on(&c).await
            })
            .await
    }
    async fn set_pointer_speed(
        self,
        _: Context,
        route: DeviceRoute,
        speed: PointerSpeed,
    ) -> Result<PointerSpeed, WriteError> {
        self.shared.set_pointer_speed(&route, speed).await
    }
    async fn read_force_sensing(
        self,
        _: Context,
        route: DeviceRoute,
    ) -> Result<ForceSensingInfo, WriteError> {
        self.shared
            .device(&route)
            .run(HidppOperation::ReadForceSensing, |c| async move {
                openlogi_hid::get_force_sensing_on(&c).await
            })
            .await
    }
    async fn set_force_sensing(
        self,
        _: Context,
        route: DeviceRoute,
        force: u16,
    ) -> Result<ForceSensingInfo, WriteError> {
        self.shared.set_force_sensing(&route, force).await
    }
    async fn set_backlight(
        self,
        _: Context,
        route: DeviceRoute,
        change: BacklightChange,
    ) -> Result<BacklightState, WriteError> {
        backlight::write(self.orchestrator, &self.shared, route, change).await
    }

    async fn read_easy_switch_hosts(
        self,
        _: Context,
        route: DeviceRoute,
    ) -> Result<EasySwitchHosts, WriteError> {
        self.shared
            .device(&route)
            .run(HidppOperation::ReadHosts, |c| async move {
                openlogi_hid::get_easy_switch_hosts_on(&c).await
            })
            .await
    }

    async fn rename_easy_switch_host(
        self,
        _: Context,
        route: DeviceRoute,
        slot: u8,
        name: String,
    ) -> Result<EasySwitchHosts, WriteError> {
        self.shared
            .rename_easy_switch_host(&route, slot, name)
            .await
    }

    async fn switch_host(self, _: Context, route: DeviceRoute, host: u8) -> Result<(), WriteError> {
        self.orchestrator
            .lock()
            .await
            .validate_host_switch_slot(&route, host)?;
        self.shared
            .device(&route)
            .run(HidppOperation::ChangeHost, |c| async move {
                let changed = openlogi_hid::switch_host_on(&c, host).await?;
                info!(%route, host, changed, "switch_host");
                Ok(())
            })
            .await
    }
    async fn reload_saved_config(
        self,
        _: Context,
        saved: SavedConfig,
    ) -> Result<(), ConfigReloadError> {
        self.reload(Some(&saved)).await.map(|_| ())
    }

    async fn reload_saved_config_with_verdict(
        self,
        _: Context,
        saved: SavedConfig,
    ) -> Result<SavedConfigVerdict, ConfigReloadError> {
        let revision = self.reload(Some(&saved)).await?;
        Ok(saved_config_verdict(&saved, revision))
    }

    async fn read_sidetone(
        self,
        _: Context,
        route: DeviceRoute,
    ) -> Result<SidetoneLevel, WriteError> {
        self.shared.read_sidetone(&route).await
    }

    async fn set_sidetone(
        self,
        _: Context,
        route: DeviceRoute,
        level: SidetoneLevel,
    ) -> Result<SidetoneLevel, WriteError> {
        self.shared.set_sidetone(&route, level).await
    }

    async fn observe_notices(self, _: Context, since: Generation) -> NoticeObservation {
        self.observable.notices().observe(since).await
    }

    async fn observe_lock_keys(self, _: Context, since: Generation) -> LockKeyObservation {
        self.observable.lock_keys().observe(since).await
    }

    async fn next_pairing(self, _: Context) -> Option<PairingUpdate> {
        self.pairing.next_update().await
    }

    async fn snapshot(self, _: Context) -> AgentSnapshot {
        self.observable.snapshot()
    }

    async fn observe(self, _: Context, since: Generation) -> Observation {
        self.observable.observe(since).await
    }

    async fn poll_event_monitor(self, _: Context) -> Vec<MonitorEvent> {
        self.event_monitor.poll()
    }

    async fn set_light(
        self,
        _: Context,
        route: DeviceRoute,
        command: LightCommand,
    ) -> Result<(), WriteError> {
        let hardware = self.shared.hardware();
        orchestrator::write_light(
            &self.orchestrator,
            &route,
            command,
            hardware.apply_light(&route, command),
        )
        .await
    }

    async fn set_light_manual_power(
        self,
        _: Context,
        route: DeviceRoute,
        enabled: bool,
    ) -> Result<(), WriteError> {
        orchestrator::write_manual_light_power(
            &self.orchestrator,
            &self.shared.hardware(),
            &route,
            enabled,
        )
        .await
    }

    async fn next_action_ring(self, _: Context) -> Option<ActionRingInvocation> {
        // Superseded by `observe_action_ring`; nothing calls this, and a
        // matching-version overlay never will (see the trait's note).
        None
    }

    async fn observe_action_ring(self, _: Context, since: Generation) -> RingObservation {
        self.action_ring.observe(since).await
    }

    async fn declare_client(self, _: Context, kind: ClientKind) {
        // A failed send is the designed steady state: the gate drops its
        // receiver at arming, and an armed agent no longer cares.
        let _ = self.demand.send(kind);
    }

    async fn action_ring_hover(
        self,
        _: Context,
        session_id: u64,
        slot: ActionRingSlot,
    ) -> Result<(), ActionRingCommandError> {
        if let Some(hover) = self.action_ring.hover(session_id, slot)? {
            self.ring_haptics
                .play(hover.haptic_route, HapticWaveform::SubtleCollision, "hover");
        }
        Ok(())
    }

    async fn action_ring_activate(
        self,
        _: Context,
        session_id: u64,
        slot: ActionRingSlot,
    ) -> Result<(), ActionRingCommandError> {
        if let Some(activation) = self.action_ring.activate(session_id, slot)? {
            run_ring_activation(
                &self,
                &self.dispatcher,
                &self.ring_haptics,
                session_id,
                activation,
            );
        }
        Ok(())
    }

    async fn action_ring_cancel(self, _: Context, session_id: u64) {
        if self.action_ring.cancel(session_id) {
            self.ring_haptics.end_session(session_id);
        }
    }

    async fn read_flow_identity(self, _: Context) -> Result<FlowIdentity, FlowPairingCommandError> {
        self.shared.flow.pairing().identity().await
    }

    async fn start_flow_pairing(self, _: Context) -> Result<(), FlowPairingCommandError> {
        self.shared.flow.pairing().start().await
    }

    async fn pair_flow_peer(
        self,
        _: Context,
        target: FlowPairTarget,
    ) -> Result<(), FlowPairingCommandError> {
        self.shared.flow.pairing().pair(target).await
    }

    async fn confirm_flow_pairing(self, _: Context) -> Result<(), FlowPairingCommandError> {
        self.shared.flow.pairing().confirm().await
    }

    async fn cancel_flow_pairing(self, _: Context) -> Result<(), FlowPairingCommandError> {
        self.shared.flow.pairing().cancel().await
    }

    async fn stop_flow_pairing(self, _: Context) {
        self.shared.flow.pairing().stop().await;
    }

    async fn flow_switch_to_peer(self, _: Context, peer: FlowPeerName) -> Result<(), String> {
        self.shared.flow.switch_to_peer(peer).await
    }

    async fn flow_wake_peer(self, _: Context, peer: FlowPeerName) -> Result<u32, String> {
        self.shared.flow.wake_peer(peer).await
    }

    async fn flow_auto_detect_channels(self, _: Context) -> Result<u32, String> {
        let count = self.shared.flow.auto_detect_channels().await?;
        if count > 0 {
            let _ = self.reload(None).await;
        }
        Ok(count)
    }

    async fn flow_cancel_transfer(self, _: Context) {
        self.shared.flow.cancel_transfer();
    }

    async fn action_ring_unhover(
        self,
        _: Context,
        session_id: u64,
    ) -> Result<(), ActionRingCommandError> {
        self.action_ring.unhover(session_id)
    }

    async fn preview_hud_overlay(self, _: Context, language: Option<String>, duration_ms: u16) {
        let clamped = duration_ms.clamp(
            openlogi_core::config::HudOverlaySettings::MIN_DURATION_MS,
            openlogi_core::config::HudOverlaySettings::MAX_DURATION_MS,
        );
        self.observable.lock_keys().preview(
            language,
            std::time::Duration::from_millis(u64::from(clamped)),
        );
    }

    async fn observe_smooth_scroll(self, _: Context, since: Generation) -> SmoothScrollObservation {
        self.observable.smooth_scroll().observe(since).await
    }

    async fn observe_status_toast(
        self,
        _: Context,
        since: Generation,
    ) -> openlogi_ipc::StatusToastObservation {
        self.observable.status_toast().observe(since).await
    }

    async fn preview_custom_toast(
        self,
        _: Context,
        toast: openlogi_ipc::StatusToastPayload,
        language: Option<String>,
        duration_ms: u16,
    ) {
        let clamped = duration_ms.clamp(
            openlogi_core::config::HudOverlaySettings::MIN_DURATION_MS,
            openlogi_core::config::HudOverlaySettings::MAX_DURATION_MS,
        );
        self.observable.status_toast().preview(
            toast,
            language,
            std::time::Duration::from_millis(u64::from(clamped)),
        );
    }

    async fn observe_tray_flyout(
        self,
        _: Context,
        since: Generation,
    ) -> openlogi_ipc::TrayFlyoutObservation {
        self.observable.tray_flyout().observe(since).await
    }

    async fn tray_flyout_activate(self, _: Context, session_id: u64, action_id: u32) {
        #[cfg(target_os = "windows")]
        crate::tray_windows::activate_flyout_action(session_id, action_id);
        #[cfg(not(target_os = "windows"))]
        let _ = (session_id, action_id);
    }

    async fn tray_flyout_dismiss(self, _: Context, session_id: u64) {
        #[cfg(target_os = "windows")]
        crate::tray_windows::dismiss_flyout(session_id);
        #[cfg(not(target_os = "windows"))]
        self.observable.tray_flyout().dismiss(Some(session_id));
    }

    async fn preview_tray_flyout(self, _: Context) {
        #[cfg(target_os = "windows")]
        crate::tray_windows::preview_flyout();
    }

    async fn set_hotkey_recording(self, _: Context, recording: bool) {
        #[cfg(target_os = "windows")]
        crate::hotkey_windows::set_recording_suspended(recording);
        #[cfg(not(target_os = "windows"))]
        let _ = recording;
    }

    async fn read_mic_mute(self, _: Context) -> Result<Option<bool>, String> {
        #[cfg(target_os = "windows")]
        {
            let state = tokio::task::spawn_blocking(crate::mic_windows::read_mic_mute)
                .await
                .map_err(|error| error.to_string())??;
            crate::tray_windows::set_cached_mic_mute(state);
            Ok(state)
        }
        #[cfg(not(target_os = "windows"))]
        {
            Ok(None)
        }
    }

    async fn toggle_mic_mute(self, _: Context) -> Result<bool, String> {
        #[cfg(target_os = "windows")]
        {
            let muted = tokio::task::spawn_blocking(crate::mic_windows::toggle_mic_mute)
                .await
                .map_err(|error| error.to_string())??;
            crate::tray_windows::set_cached_mic_mute(Some(muted));
            self.orchestrator
                .lock()
                .await
                .announce_mic_mute_changed(muted);
            Ok(muted)
        }
        #[cfg(not(target_os = "windows"))]
        {
            Err("microphone mute is only supported on Windows".to_string())
        }
    }

    async fn reset_hardware_remaps(self, _: Context, route: DeviceRoute) -> Result<(), WriteError> {
        self.shared
            .device(&route)
            .run(HidppOperation::ResolveFeature, |channel| async move {
                openlogi_hid::reset_hardware_remaps_on(&channel).await
            })
            .await?;
        self.orchestrator.lock().await.rearm_route(&route);
        Ok(())
    }

    async fn read_hardware_telemetry(
        self,
        _: Context,
        route: DeviceRoute,
    ) -> Result<openlogi_core::hid::HardwareTelemetry, WriteError> {
        let device_key = self.orchestrator.lock().await.telemetry_device_key(&route);
        let include_static = !self
            .shared
            .telemetry
            .has_probed_static_metadata(&device_key);
        let sample = self
            .shared
            .device(&route)
            .run(HidppOperation::ResolveFeature, move |channel| async move {
                openlogi_hid::harvest_hardware_telemetry_on(&channel, include_static).await
            })
            .await?;
        Ok(self
            .shared
            .telemetry
            .apply_harvest(&device_key, &sample, include_static))
    }

    async fn reset_hardware_telemetry(
        self,
        _: Context,
        route: DeviceRoute,
    ) -> Result<openlogi_core::hid::HardwareTelemetry, WriteError> {
        let device_key = self.orchestrator.lock().await.telemetry_device_key(&route);
        let drained = self
            .shared
            .device(&route)
            .run(HidppOperation::ResolveFeature, |channel| async move {
                openlogi_hid::harvest_hardware_telemetry_on(&channel, true).await
            })
            .await
            .ok();
        Ok(self
            .shared
            .telemetry
            .reset_device(&device_key, drained.as_ref()))
    }

    async fn factory_reset_hardware(
        self,
        _: Context,
        route: DeviceRoute,
    ) -> Result<HardwareResetReport, WriteError> {
        self.dispatcher.cancel_all_buttons();
        let report = self
            .shared
            .device(&route)
            .run(HidppOperation::FactoryResetHardware, |channel| async move {
                openlogi_hid::factory_reset_hardware_on(&channel).await
            })
            .await?;
        self.orchestrator.lock().await.rearm_route(&route);
        Ok(report)
    }

    async fn panic_reset_all(self, _: Context) -> Result<u32, String> {
        let routes = self.trigger_panic_reset_all().await;
        Ok(u32::try_from(routes.len()).unwrap_or(u32::MAX))
    }

    async fn resume_from_panic(self, _: Context) -> Result<(), String> {
        self.exit_panic_safe_mode().await;
        Ok(())
    }

    async fn read_persistent_remaps(
        self,
        _: Context,
        route: DeviceRoute,
    ) -> Result<PersistentRemapSummary, WriteError> {
        self.shared
            .device(&route)
            .run(HidppOperation::ReadPersistentRemaps, |channel| async move {
                openlogi_hid::read_persistent_remaps_on(&channel).await
            })
            .await
    }

    async fn reset_persistent_remaps(
        self,
        _: Context,
        route: DeviceRoute,
        host_mask: Option<u8>,
    ) -> Result<PersistentRemapSummary, WriteError> {
        let summary = self
            .shared
            .device(&route)
            .run(
                HidppOperation::ResetPersistentRemaps,
                |channel| async move {
                    openlogi_hid::reset_persistent_remaps_on(&channel, host_mask).await
                },
            )
            .await?;
        self.orchestrator.lock().await.rearm_route(&route);
        Ok(summary)
    }

    async fn action_ring_activate_with_options(
        self,
        _: Context,
        session_id: u64,
        slot: ActionRingSlot,
        force_keep_open: bool,
    ) -> Result<(), ActionRingCommandError> {
        if let Some(activation) =
            self.action_ring
                .activate_with_options(session_id, slot, force_keep_open)?
        {
            run_ring_activation(
                &self,
                &self.dispatcher,
                &self.ring_haptics,
                session_id,
                activation,
            );
        }
        Ok(())
    }

    async fn action_ring_adjust(
        self,
        _: Context,
        session_id: u64,
        slot: ActionRingSlot,
        steps: i32,
    ) -> Result<(), ActionRingCommandError> {
        let Some(outcome) = self.action_ring.adjust(session_id, slot, steps)? else {
            return Ok(());
        };
        self.apply_ring_adjust_outcome(session_id, outcome).await;
        Ok(())
    }

    async fn action_ring_dwell_sub_ring(
        self,
        _: Context,
        session_id: u64,
        slot: ActionRingSlot,
    ) -> Result<bool, ActionRingCommandError> {
        if let Some(hover) = self.action_ring.dwell_sub_ring(session_id, slot)? {
            self.ring_haptics.play(
                hover.haptic_route,
                HapticWaveform::SubtleCollision,
                "dwell_sub_ring",
            );
            Ok(true)
        } else {
            Ok(false)
        }
    }

    async fn action_ring_open(
        self,
        _: Context,
        device_key: Option<String>,
    ) -> Result<bool, String> {
        Ok(self.open_action_ring_direct(device_key).await)
    }

    async fn action_ring_dismiss(self, _: Context) -> bool {
        if let Some(dismissed) = self.action_ring.dismiss_active() {
            self.ring_haptics.end_session(dismissed);
            true
        } else {
            false
        }
    }

    async fn action_ring_hotkey_conflict(self, _: Context) -> Option<String> {
        #[cfg(target_os = "windows")]
        {
            crate::hotkey_windows::actions_ring_hotkey_conflict()
        }
        #[cfg(not(target_os = "windows"))]
        {
            None
        }
    }

    async fn read_crown(self, _: Context, route: DeviceRoute) -> Result<CrownState, WriteError> {
        self.shared
            .device(&route)
            .run(HidppOperation::ReadCrown, |channel| async move {
                openlogi_hid::get_crown_state_on(&channel).await
            })
            .await
    }

    async fn set_crown_mode(
        self,
        _: Context,
        route: DeviceRoute,
        mode: CrownTactileMode,
    ) -> Result<CrownState, WriteError> {
        self.shared
            .device(&route)
            .run(HidppOperation::WriteCrown, move |channel| async move {
                openlogi_hid::set_crown_tactile_mode_on(&channel, mode).await
            })
            .await
    }

    async fn read_touchpad(
        self,
        _: Context,
        route: DeviceRoute,
    ) -> Result<TouchpadState, WriteError> {
        self.shared
            .device(&route)
            .run(HidppOperation::ReadTouchpad, |channel| async move {
                openlogi_hid::get_touchpad_state_on(&channel).await
            })
            .await
    }

    async fn set_touchpad(
        self,
        _: Context,
        route: DeviceRoute,
        config: TouchpadConfig,
    ) -> Result<TouchpadState, WriteError> {
        self.shared
            .device(&route)
            .run(HidppOperation::WriteTouchpad, move |channel| async move {
                openlogi_hid::set_touchpad_config_on(&channel, &config).await
            })
            .await
    }

    async fn run_smart_action(self, _: Context, id: String) -> Result<(), String> {
        let maybe = {
            let orch = self.orchestrator.lock().await;
            if orch.is_panic_safe_mode() {
                return Err("Emergency safe mode is active".into());
            }
            orch.smart_action(&id)
        };
        let mut action = maybe.ok_or_else(|| format!("Smart Action '{id}' not found"))?;
        // Manual test runs from the Studio or CLI execute even if the user toggled
        // automatic triggers off.
        action.enabled = true;
        let _ = self.spawn_smart_action(action, None);
        Ok(())
    }

    async fn stop_smart_actions(self, _: Context) -> u32 {
        self.macro_runner.stop_all()
    }

    async fn smart_action_status(self, _: Context) -> SmartActionRuntimeStatus {
        #[cfg(target_os = "windows")]
        let hotkey_conflicts = crate::hotkey_windows::smart_action_hotkey_conflicts();
        #[cfg(not(target_os = "windows"))]
        let hotkey_conflicts = std::collections::BTreeMap::new();

        SmartActionRuntimeStatus {
            running_ids: self.macro_runner.running_ids(),
            hotkey_conflicts,
        }
    }

    async fn preview_battery_notice(self, _: Context, critical: bool, charged: bool) {
        let (language, alerts) = {
            let orch = self.orchestrator.lock().await;
            orch.battery_preview_context()
        };
        let kind = if charged {
            NoticeKind::BatteryCharged {
                name: Some("MX Master 3S".into()),
                kind: DeviceKind::Mouse,
                battery: BatteryInfo {
                    percentage: Some(100),
                    level: BatteryLevel::Full,
                    status: BatteryStatus::Full,
                },
            }
        } else if critical {
            NoticeKind::LowBattery {
                name: Some("MX Master 3S".into()),
                kind: DeviceKind::Mouse,
                battery: BatteryInfo {
                    percentage: Some(alerts.critical_threshold_percent),
                    level: BatteryLevel::Critical,
                    status: BatteryStatus::Discharging,
                },
            }
        } else {
            NoticeKind::LowBattery {
                name: Some("MX Master 3S".into()),
                kind: DeviceKind::Mouse,
                battery: BatteryInfo {
                    percentage: Some(alerts.low_threshold_percent),
                    level: BatteryLevel::Low,
                    status: BatteryStatus::Discharging,
                },
            }
        };
        self.observable.notices().post(kind, language);
    }

    async fn read_solar_status(
        self,
        _: Context,
        route: DeviceRoute,
    ) -> Result<openlogi_core::hid::SolarDashboardStatus, WriteError> {
        self.shared.read_solar_status(&route).await
    }

    async fn trigger_solar_light_check(
        self,
        _: Context,
        route: DeviceRoute,
    ) -> Result<openlogi_core::hid::SolarDashboardStatus, WriteError> {
        self.shared.trigger_solar_light_check(&route).await
    }

    async fn read_button_swap(self, _: Context, route: DeviceRoute) -> Result<bool, WriteError> {
        self.shared.read_button_swap(&route).await
    }

    async fn set_button_swap(
        self,
        _: Context,
        route: DeviceRoute,
        swapped: bool,
    ) -> Result<bool, WriteError> {
        self.shared.set_button_swap(&route, swapped).await
    }

    async fn observe_dpi_scrub(
        self,
        _: Context,
        since: Generation,
    ) -> openlogi_ipc::DpiScrubObservation {
        self.observable.dpi_scrub().observe(since).await
    }

    async fn observe_crown_hud(
        self,
        _: Context,
        since: Generation,
    ) -> openlogi_ipc::CrownHudObservation {
        self.observable.crown_hud().observe(since).await
    }

    async fn read_os_layout(
        self,
        _: Context,
        route: DeviceRoute,
    ) -> Result<openlogi_core::hid::OsLayoutState, WriteError> {
        self.shared.read_os_layout(&route).await
    }

    async fn sync_os_layout_to_host(
        self,
        _: Context,
        route: DeviceRoute,
    ) -> Result<openlogi_core::hid::OsLayoutState, WriteError> {
        self.shared.sync_os_layout_to_host(&route).await
    }

    async fn observe_flow_edge_flash(
        self,
        _: Context,
        last_revision: Option<u64>,
    ) -> openlogi_ipc::Observed<openlogi_ipc::FlowEdgeFlashObservation> {
        self.observable
            .flow_edge_flash()
            .observe(last_revision)
            .await
    }

    async fn crown_plugin_server_status(
        self,
        _: Context,
    ) -> openlogi_ipc::CrownPluginServerStatus {
        let fg = self.orchestrator.lock().await.foreground_app_id();
        self.crown_ws.status(fg.as_deref())
    }

    async fn inspect_firmware(
        self,
        _: Context,
        device_key: Option<String>,
    ) -> Result<Vec<FirmwareInventoryReport>, String> {
        self.firmware.inspect_firmware(device_key).await
    }

    async fn check_lvfs_updates(
        self,
        _: Context,
        device_key: String,
    ) -> Result<Vec<LvfsUpdateCandidate>, String> {
        self.firmware.check_lvfs_updates(device_key).await
    }

    async fn verify_firmware_bundle(
        self,
        _: Context,
        device_key: String,
        bundle_path: String,
        confirm_receiver_disconnect: bool,
    ) -> Result<FirmwareVerificationResult, String> {
        self.firmware
            .verify_firmware_bundle(device_key, bundle_path, confirm_receiver_disconnect)
            .await
    }

    async fn start_firmware_update(
        self,
        _: Context,
        device_key: String,
        bundle_path: String,
        confirm_receiver_disconnect: bool,
    ) -> Result<DfuSessionStatus, String> {
        self.firmware
            .start_firmware_update(device_key, bundle_path, confirm_receiver_disconnect)
            .await
    }

    async fn confirm_firmware_bank_switch(
        self,
        _: Context,
        session_id: String,
    ) -> Result<DfuSessionStatus, String> {
        self.firmware.confirm_firmware_bank_switch(&session_id)
    }

    async fn cancel_firmware_update(
        self,
        _: Context,
        session_id: String,
    ) -> Result<bool, String> {
        self.firmware.cancel_firmware_update(&session_id)
    }

    async fn recover_bootloader_device(
        self,
        _: Context,
        device_key: String,
        action: BootloaderRecoveryAction,
    ) -> Result<DfuSessionStatus, String> {
        self.firmware
            .recover_bootloader_device(device_key, action)
            .await
    }

    async fn firmware_status(self, _: Context) -> Option<DfuSessionStatus> {
        self.firmware.firmware_status()
    }
}

/// Run the action a ring slot selected (closing the haptic session unless the
/// slot was pinned open via `keep_open` or `Shift+Click`, in which case live
/// status readouts refresh in-place).
pub(crate) fn run_ring_activation(
    server: &AgentServer,
    dispatcher: &ActionDispatcher,
    haptics: &RingHapticPlayer,
    session_id: u64,
    activation: ActionRingActivation,
) {
    dispatcher.dispatch(&activation.action, activation.device_key.as_deref());
    haptics.play(
        activation.haptic_route,
        HapticWaveform::DampStateChange,
        "activation",
    );
    if activation.kept_open {
        let server = server.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(30)).await;
            server.refresh_open_ring_status(session_id).await;
        });
    } else {
        // After the confirmation buzz, so it plays before the engine is handed
        // back.
        haptics.end_session(session_id);
    }
}

/// Coalescing Actions Ring haptic player: at most one waveform is in flight,
/// and while it plays only the newest queued request survives (latest wins).
///
/// Spawning one task per hover let a fast pointer queue HID++ plays faster
/// than the receiver drains them; the backlog then times out every
/// transaction on the channel for seconds at a time - dead haptics, and
/// collateral timeouts for unrelated writes (DPI, SmartShift) on the same
/// receiver. A stale hover buzz has no value, so dropping superseded requests
/// is strictly better than queueing them.
///
/// The worker also owns the device-wide enable flag that arming may turn on
/// for a session: [`haptic_restore::RestoreLedger`] records each enable
/// arming made, and the worker hands it back once that session is over.
#[derive(Clone)]
pub struct RingHapticPlayer {
    tx: tokio::sync::watch::Sender<Option<(DeviceRoute, HapticWaveform, &'static str)>>,
    sessions: Arc<std::sync::Mutex<Sessions>>,
    /// Wakes the worker for a closed session without touching the play slot:
    /// an activation buzz queued just before must still play first, and a
    /// buzz that already played must not play again.
    closed: tokio::sync::watch::Sender<()>,
}

/// What the worker shares with the trigger, the IPC handlers, and the
/// lifecycle.
#[derive(Debug, Default)]
struct Sessions {
    /// What the worker has not looked at yet.
    news: SessionNews,
    /// While set, no session arms the engine: the agent is leaving, or
    /// handing over to a replacement, and an enable made now could not be
    /// handed back.
    paused: bool,
}

/// What the trigger and the IPC handlers have reported about ring sessions
/// since the worker last looked. Only the newest of each matters: session ids
/// only grow, and one session is open at a time.
#[derive(Debug, Default)]
struct SessionNews {
    /// The newest session that opened with haptic feedback, and its device.
    opened: Option<(u64, DeviceRoute)>,
    /// The newest session that closed.
    closed: Option<u64>,
    /// Hand every engine back now, then answer here.
    hand_back: Option<tokio::sync::oneshot::Sender<()>>,
}

/// How long every attempt at one buzz may take together.
///
/// The write path bounds a single call at its own 5 s, which is sized for a
/// user-visible setting write, not for feedback: three attempts of it outlast
/// the ring's own 15 s lifetime, so one hover on a lossy channel could consume
/// a whole session while every later interaction - the activation buzz
/// included - was dropped by this worker's latest-wins channel. Past a couple
/// of seconds a buzz is not feedback any more anyway.
const PLAY_BUDGET: Duration = Duration::from_secs(2);

/// How long the firmware arming check may take before the first buzz.
///
/// Arming is a repair: a play works without it on any device that never lost
/// the state, so it must not be the thing that makes a session feel dead. Two
/// attempts at the write path's budget put 10 s in front of the first buzz.
const ARM_BUDGET: Duration = Duration::from_secs(1);

/// How long one attempt to hand a device's engine back may take.
///
/// A restore runs after its session, but the worker is single-flight: the
/// next session's arming and buzzes wait behind it. An attempt that does not
/// finish in time is owed again, see [`haptic_restore::RESTORE_RETRY`].
const RESTORE_BUDGET: Duration = Duration::from_secs(1);

/// How long the agent's exit or replacement waits for engines to be handed
/// back.
///
/// Enough for a buzz already in flight plus one restore. Nothing owed - the
/// usual case - answers at once; a device that does not answer in time keeps
/// the engine on, as it would if the agent crashed.
const FINISH_BUDGET: Duration = PLAY_BUDGET.saturating_add(RESTORE_BUDGET);

/// Re-assert the firmware haptic engine before the session's first buzz,
/// within [`ARM_BUDGET`]. Returns the restore owed when this turned the
/// engine on.
///
/// Best-effort by design: a device that never lost the state plays fine
/// without this, so a silent channel must cost the session a bounded delay
/// rather than its whole haptic budget. An arming whose reply is lost cannot
/// prove it turned the engine on, so it owes nothing: a restore without that
/// proof could turn off an engine the user turned on.
async fn arm_firmware_haptics(
    shared: &SharedHandles,
    route: &DeviceRoute,
) -> Option<HapticRestore> {
    let budget = Budget::starting_at(Instant::now(), ARM_BUDGET);
    for attempt in 1..=2u8 {
        let Some(remaining) = budget.remaining(Instant::now()) else {
            warn!("firmware haptic check ran out of time - leaving it to the buzz");
            return None;
        };
        match tokio::time::timeout(
            remaining,
            shared
                .device(route)
                .run(HidppOperation::PlayHaptic, |c| async move {
                    openlogi_hid::ensure_haptics_armed_on(&c).await
                }),
        )
        .await
        {
            Ok(Ok(Some(restore))) => {
                info!("firmware haptics were disarmed - re-enabled for the Actions Ring session");
                return Some(restore);
            }
            Ok(Ok(None)) => return None,
            Ok(Err(error)) => {
                if attempt == 2 {
                    warn!(%error, "could not verify firmware haptic state");
                }
            }
            // Out of budget mid-attempt; the loop head reports it and returns.
            Err(_elapsed) => {}
        }
    }
    None
}

/// Whether a restore attempt settled the debt or left it owed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RestoreAttempt {
    /// Restored, left alone because another writer changed it or another
    /// device answers on the route, or refused by the device: nothing
    /// further to try.
    Settled,
    /// The device was not reached; a later attempt can still restore it.
    Unreached,
}

/// Hand the engine that `restore` proves OpenLogi turned on back to off,
/// within [`RESTORE_BUDGET`].
async fn restore_firmware_haptics(
    shared: &SharedHandles,
    route: &DeviceRoute,
    restore: HapticRestore,
) -> RestoreAttempt {
    match tokio::time::timeout(
        RESTORE_BUDGET,
        shared
            .device(route)
            .run(HidppOperation::PlayHaptic, |c| async move {
                openlogi_hid::restore_haptics_on(&c, restore).await
            }),
    )
    .await
    {
        Ok(Ok(HapticRestoreOutcome::Restored)) => {
            info!("firmware haptics turned back off after the Actions Ring session");
            RestoreAttempt::Settled
        }
        Ok(Ok(HapticRestoreOutcome::Superseded)) => {
            debug!("firmware haptic configuration changed since arming - left as found");
            RestoreAttempt::Settled
        }
        Ok(Ok(HapticRestoreOutcome::OtherDevice)) => {
            debug!("another device answers where haptics were armed - left as found");
            RestoreAttempt::Settled
        }
        Ok(Err(error)) if haptic_restore::is_unreached(&error) => {
            debug!(%error, "firmware haptic restore did not reach the device - owed");
            RestoreAttempt::Unreached
        }
        Ok(Err(error)) => {
            warn!(%error, "could not turn firmware haptics back off");
            RestoreAttempt::Settled
        }
        Err(_elapsed) => {
            debug!("firmware haptic restore ran out of time - owed");
            RestoreAttempt::Unreached
        }
    }
}

/// Play one waveform, retrying within [`PLAY_BUDGET`].
///
/// A busy receiver drops HID++ replies under concurrent pointer traffic, so a
/// single attempt fails exactly when the user is actively hovering. Retrying
/// is worth it - but only until either the budget is gone or a newer request
/// supersedes this one, since a stale buzz has no value and this worker is
/// single-flight.
async fn play_within_budget(
    shared: &SharedHandles,
    rx: &tokio::sync::watch::Receiver<Option<(DeviceRoute, HapticWaveform, &'static str)>>,
    route: &DeviceRoute,
    waveform: HapticWaveform,
    interaction: &'static str,
) -> PlayOutcome {
    let budget = Budget::starting_at(Instant::now(), PLAY_BUDGET);
    for attempt in 1..=3u8 {
        let Some(remaining) = budget.remaining(Instant::now()) else {
            warn!(
                interaction,
                "ring haptic gave up - out of time to be feedback"
            );
            return PlayOutcome::Failed;
        };
        match tokio::time::timeout(
            remaining,
            shared
                .device(route)
                .run(HidppOperation::PlayHaptic, |c| async move {
                    openlogi_hid::play_haptic_on(&c, waveform).await
                }),
        )
        .await
        {
            Ok(Ok(())) => return PlayOutcome::Played,
            Ok(Err(error)) if !is_worth_retrying(&error) => {
                // Nothing was sent, and every hover asks again: no warning.
                debug!(%error, interaction, "Actions Ring haptic skipped");
                return PlayOutcome::Skipped;
            }
            Ok(Err(error)) => {
                let superseded = rx.has_changed().unwrap_or(true);
                if attempt == 3 || superseded {
                    warn!(%error, interaction, attempt, superseded, "Actions Ring haptic failed");
                    return PlayOutcome::Failed;
                }
            }
            // Out of budget mid-attempt; the loop head reports it and stops,
            // so a lost reply and a slow one stay distinguishable in the log.
            Err(_elapsed) => {}
        }
    }
    PlayOutcome::Failed
}

/// What one interaction's play came to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PlayOutcome {
    Played,
    /// Refused before anything was sent: the device does not advertise the
    /// waveform. Says nothing about the link.
    Skipped,
    /// Lost, refused by the device, or out of budget.
    Failed,
}

/// The circuit breaker over lost plays. When replies keep getting lost,
/// further attempts only keep the channel saturated (and starve unrelated
/// writes), so haptics pause for a short cool-down while the pipe drains;
/// feedback resumes on the next buzz after.
#[derive(Debug, Default)]
struct HapticBreaker {
    consecutive_failures: u32,
    cooldown_until: Option<Instant>,
}

impl HapticBreaker {
    const TRIP_AFTER: u32 = 3;
    const COOL_DOWN: Duration = Duration::from_secs(4);

    /// Whether a play may be attempted at `now`. An expired cool-down ends.
    fn allows(&mut self, now: Instant) -> bool {
        match self.cooldown_until {
            Some(until) if now < until => false,
            Some(_) => {
                self.cooldown_until = None;
                true
            }
            None => true,
        }
    }

    /// Count `outcome`; returns whether it opened a cool-down. A skipped play
    /// neither counts nor resets the streak: no request went out, so it says
    /// nothing about whether replies are getting through.
    fn record(&mut self, outcome: PlayOutcome, now: Instant) -> bool {
        match outcome {
            PlayOutcome::Played => {
                self.consecutive_failures = 0;
                false
            }
            PlayOutcome::Skipped => false,
            PlayOutcome::Failed => {
                self.consecutive_failures += 1;
                if self.consecutive_failures < Self::TRIP_AFTER {
                    return false;
                }
                self.consecutive_failures = 0;
                self.cooldown_until = Some(now + Self::COOL_DOWN);
                true
            }
        }
    }
}

/// Whether a failed play can succeed on a retry. A waveform the device does
/// not advertise, and a play while the device reports a non-zero haptic
/// status, are refused before anything is sent, so retrying either would
/// only spend the budget the next interaction is waiting on.
fn is_worth_retrying(error: &WriteError) -> bool {
    !matches!(
        error,
        WriteError::HapticWaveformUnsupported { .. } | WriteError::HapticsUnavailable { .. }
    )
}

/// A wall-clock allowance shared by every attempt at one interaction.
///
/// The worker is single-flight, so time one buzz spends retrying is time the
/// next interaction spends waiting. Attempts therefore share a budget rather
/// than each getting the write path's full one.
#[derive(Clone, Copy)]
struct Budget {
    deadline: Instant,
}

impl Budget {
    fn starting_at(now: Instant, total: Duration) -> Self {
        Self {
            deadline: now + total,
        }
    }

    /// How long the next attempt may take, or `None` when nothing is left.
    ///
    /// A spent budget is deliberately `None` rather than `Some(ZERO)`:
    /// `timeout(ZERO, ...)` elapses before the call it wraps can run, which
    /// would log a device failure that never happened.
    fn remaining(self, now: Instant) -> Option<Duration> {
        let left = self.deadline.saturating_duration_since(now);
        (!left.is_zero()).then_some(left)
    }
}

impl RingHapticPlayer {
    /// Spawn the single-flight worker. Must be called from a tokio runtime.
    pub fn spawn(shared: SharedHandles) -> Self {
        let (tx, mut rx) = tokio::sync::watch::channel::<
            Option<(DeviceRoute, HapticWaveform, &'static str)>,
        >(None);
        let (closed, mut closed_rx) = tokio::sync::watch::channel(());
        let sessions = Arc::new(std::sync::Mutex::new(Sessions::default()));
        let worker_sessions = Arc::clone(&sessions);
        tokio::spawn(async move {
            let mut breaker = HapticBreaker::default();
            let mut ledger = RestoreLedger::default();
            loop {
                let due = ledger.next_due();
                let woke_for_play = tokio::select! {
                    biased;
                    changed = rx.changed() => match changed {
                        Ok(()) => true,
                        Err(_) => break,
                    },
                    changed = closed_rx.changed() => match changed {
                        Ok(()) => false,
                        Err(_) => break,
                    },
                    () = tokio::time::sleep_until(
                        due.map_or_else(tokio::time::Instant::now, tokio::time::Instant::from_std),
                    ), if due.is_some() => false,
                };
                let (news, paused) = {
                    let mut sessions = worker_sessions
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner);
                    (std::mem::take(&mut sessions.news), sessions.paused)
                };
                // Firmware arming is sequenced through this worker so it is
                // guaranteed to complete before the session's first buzz -
                // spawning it separately let the first hover race (and lose
                // to) a disarmed haptic engine. A session that already closed
                // is not armed at all, nor is one while the agent is leaving.
                if let Some((session, route)) = news.opened
                    && !paused
                    && news.closed.is_none_or(|closed| closed < session)
                {
                    // A new session starts the breaker over. It is
                    // worker-lifetime state, so without this a session that
                    // ended two failures deep makes the next session's first
                    // failure trip the cool-down, and a cool-down opened at the
                    // tail of one ring silences the opening of the next.
                    breaker = HapticBreaker::default();
                    let restore = arm_firmware_haptics(&shared, &route).await;
                    ledger.opened(session, route, restore, Instant::now());
                }
                // Plays before closes: a session's last buzz is queued before
                // its close, so it plays before the engine is handed back.
                if woke_for_play || rx.has_changed().unwrap_or(false) {
                    let request = rx.borrow_and_update().clone();
                    if let Some((route, waveform, interaction)) = request
                        && breaker.allows(Instant::now())
                    {
                        let outcome =
                            play_within_budget(&shared, &rx, &route, waveform, interaction).await;
                        if breaker.record(outcome, Instant::now()) {
                            info!(
                                interaction,
                                "ring haptics cooling down after repeated HID++ loss"
                            );
                        }
                    }
                }
                if let Some(session) = news.closed {
                    ledger.closed(session, Instant::now());
                }
                if news.hand_back.is_some() {
                    ledger.leaving(Instant::now());
                }
                while let Some(owed) = ledger.take_due(Instant::now()) {
                    if restore_firmware_haptics(&shared, &owed.route, owed.restore).await
                        == RestoreAttempt::Unreached
                    {
                        ledger.retry(owed, Instant::now());
                    }
                }
                if let Some(done) = news.hand_back {
                    let _ = done.send(());
                }
            }
        });
        Self {
            tx,
            sessions,
            closed,
        }
    }

    /// Report that ring session `session` opened. With a haptic route, the
    /// worker arms the device's engine before the session's first buzz and
    /// owes back any enable that arming made. The wake-up send also clears
    /// any stale not-yet-played waveform from a previous session so it
    /// cannot replay.
    pub fn begin_session(&self, session: u64, route: Option<DeviceRoute>) {
        let Some(route) = route else {
            return;
        };
        self.sessions().news.opened = Some((session, route));
        let _ = self.tx.send(None);
    }

    /// Report that ring session `session` closed, after queueing any buzz it
    /// still plays. An enable its arming made is handed back once that buzz
    /// has played. A close older than a device's newest session leaves that
    /// device's engine alone.
    pub fn end_session(&self, session: u64) {
        {
            let mut sessions = self.sessions();
            sessions.news.closed = sessions.news.closed.max(Some(session));
        }
        let _ = self.closed.send(());
    }

    /// End every session as the agent leaves or hands over to a replacement:
    /// hand back each enable still owed, within [`FINISH_BUDGET`], and arm no
    /// session until [`Self::resume`]. Call it while inventory still
    /// publishes the channels the restores need.
    pub async fn finish(&self) {
        let (done, handed_back) = tokio::sync::oneshot::channel();
        {
            let mut sessions = self.sessions();
            sessions.paused = true;
            sessions.news.hand_back = Some(done);
        }
        let _ = self.closed.send(());
        if tokio::time::timeout(FINISH_BUDGET, handed_back)
            .await
            .is_err()
        {
            warn!("Actions Ring haptics did not finish handing engines back in time");
        }
    }

    /// Arm sessions again after [`Self::finish`]: a replacement did not
    /// happen, and the agent stays.
    pub fn resume(&self) {
        self.sessions().paused = false;
    }

    fn sessions(&self) -> std::sync::MutexGuard<'_, Sessions> {
        self.sessions.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Queue `waveform`, replacing any not-yet-played request.
    fn play(
        &self,
        route: Option<DeviceRoute>,
        waveform: HapticWaveform,
        interaction: &'static str,
    ) {
        let Some(route) = route else {
            return;
        };
        let _ = self.tx.send(Some((route, waveform, interaction)));
    }
}

/// Bind the agent's IPC socket and serve [`Agent`] requests until the process
/// exits. A stale socket left by a prior crash is reclaimed by the listener -
/// `main` holds the single-instance lock (`agent.lock`), so no other live agent
/// owns this socket and any leftover is from a dead instance.
pub async fn run(server: AgentServer) {
    tokio::spawn(reload_after_flow_pairing(server.clone()));
    let listener = match transport::bind() {
        Ok(listener) => listener,
        Err(e) => {
            warn!(error = %e, "could not bind IPC socket; IPC disabled");
            return;
        }
    };
    info!("IPC server listening");

    loop {
        let stream = match listener.accept().await {
            Ok(stream) => stream,
            Err(e) => {
                warn!(error = %e, "IPC accept failed");
                continue;
            }
        };
        let server = server.clone();
        let channel = BaseChannel::with_defaults(transport::wrap(stream));
        tokio::spawn(
            channel
                .execute(server.serve())
                .for_each(|response| async move {
                    tokio::spawn(response);
                }),
        );
    }
}

/// Reload `config.toml` whenever Flow pairing or Flow runtime background
/// persistence saved a peer, learned MAC, auto-detected channel, or `LayoutSync`.
async fn reload_after_flow_pairing(server: AgentServer) {
    let mut saved = server.shared.flow.saved();
    while saved.changed().await.is_ok() {
        // A failed reload logged why and kept the config it had.
        let _ = server.reload(None).await;
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ARM_BUDGET, Budget, HapticBreaker, PLAY_BUDGET, PlayOutcome, RESTORE_BUDGET, WriteError,
        haptic_restore, is_worth_retrying,
    };
    use super::{DeviceRoute, ObservableState, Orchestrator, saved_config_verdict};
    use openlogi_core::config::{Config, ConfigFile};
    use openlogi_device::test_support::publish_scripted_channel;
    use openlogi_ipc::{SavedConfig, SavedConfigVerdict};
    use std::sync::{Arc, PoisonError};
    use std::time::{Duration, Instant};

    fn disable_keys_response(request: &[u8]) -> Option<Vec<u8>> {
        if request.len() < 7 || !matches!(request[0], 0x10 | 0x11) {
            return None;
        }
        let mut payload = [0u8; 16];
        match (request[2], request[3] >> 4) {
            (0x00, 0x01) => payload[0] = 4,
            (0x00, 0x00) => {
                if u16::from_be_bytes([request[4], request[5]]) == 0x4521 {
                    payload[0] = 0x05;
                }
            }
            (0x05, 0x00) => payload[0] = 0xa1,
            (0x05, 0x01) => payload[0] = 0x80,
            _ => return None,
        }

        let mut response = vec![0u8; 7];
        response[0] = 0x10;
        response[1..4].copy_from_slice(&request[1..4]);
        response[4..].copy_from_slice(&payload[..3]);
        Some(response)
    }

    #[test]
    fn a_file_edit_after_save_is_reported_by_its_verdict() {
        let directory = tempfile::tempdir().expect("temporary config directory");
        let path = directory.path().join(openlogi_core::paths::CONFIG_FILE);
        Config::default()
            .save_to_path(&path)
            .expect("seed config file");
        let (_, file) = ConfigFile::load_from_path(&path).expect("saved revision");
        let saved = SavedConfig {
            revision: file.revision(),
            chosen: Vec::new(),
        };
        assert_eq!(
            saved_config_verdict(&saved, file.revision()),
            SavedConfigVerdict::Accepted
        );

        let mut external = Config::load_from_path(&path).expect("external config");
        external.app_settings.smooth_scroll = true;
        external.save_to_path(&path).expect("external edit");
        let (_, edited) = ConfigFile::load_from_path(&path).expect("edited revision");

        assert_eq!(
            saved_config_verdict(&saved, edited.revision()),
            SavedConfigVerdict::FileChangedAfterSave,
            "the server must not acknowledge the earlier saved revision"
        );
    }

    #[tokio::test]
    async fn disable_keys_real_server_route_uses_only_keyboard_channel() {
        let route = DeviceRoute::Direct {
            vendor_id: 0x046d,
            product_id: 0xb35b,
        };
        let observable = Arc::new(ObservableState::new("test".to_string()));
        let shared = Orchestrator::new(Config::default(), observable).shared();
        let generic_route = DeviceRoute::Direct {
            vendor_id: 0x046d,
            product_id: 0xb023,
        };
        let (generic, generic_reports) = publish_scripted_channel(
            &shared.channel_registry,
            "generic",
            generic_route,
            disable_keys_response,
        )
        .await;
        let (keyboard, keyboard_reports) = publish_scripted_channel(
            &shared.channel_registry,
            "keyboard",
            route.clone(),
            disable_keys_response,
        )
        .await;
        *shared
            .capture_channel
            .write()
            .unwrap_or_else(PoisonError::into_inner) = Some(generic);
        *shared
            .keyboard_channel
            .write()
            .unwrap_or_else(PoisonError::into_inner) = Some(keyboard);

        let state = shared
            .read_disable_keys(&route)
            .await
            .expect("real-server Disable Keys read");

        assert_eq!(state.supported.bits(), 0xa1);
        assert_eq!(state.disabled.bits(), 0x80);
        assert!(generic_reports.written_reports().is_empty());
        assert!(!keyboard_reports.written_reports().is_empty());
    }

    /// Attempts share one allowance, so the second gets what the first left -
    /// not another full one, which is how three retries came to outlast the
    /// ring they were giving feedback for.
    #[test]
    fn a_partly_spent_budget_offers_only_the_remainder() {
        let start = Instant::now();
        let budget = Budget::starting_at(start, Duration::from_secs(2));

        let left = budget
            .remaining(start + Duration::from_millis(1500))
            .unwrap();

        assert_eq!(left, Duration::from_millis(500));
    }

    /// `timeout(ZERO, ...)` elapses before the call it wraps can run, so a spent
    /// budget has to read as "stop", not as "you have no time".
    #[test]
    fn a_spent_budget_offers_nothing_rather_than_zero() {
        let start = Instant::now();
        let budget = Budget::starting_at(start, Duration::from_secs(2));

        assert_eq!(budget.remaining(start + Duration::from_secs(2)), None);
        assert_eq!(budget.remaining(start + Duration::from_secs(5)), None);
    }

    /// Both budgets exist to keep one interaction from eating the 15 s session
    /// the ring is open for, and arming must not outlast the buzz it precedes.
    #[test]
    fn the_budgets_stay_within_a_ring_session() {
        assert!(ARM_BUDGET < PLAY_BUDGET);
        assert!(ARM_BUDGET + PLAY_BUDGET < Duration::from_secs(15));
    }

    /// The worker is single-flight, so a device that stays away must leave it
    /// idle most of the time between attempts, free for the next session.
    #[test]
    fn an_owed_restore_leaves_the_worker_mostly_idle() {
        assert!(RESTORE_BUDGET * 5 <= haptic_restore::RESTORE_RETRY);
    }

    /// A session that closed before the worker looked is never armed, so it
    /// owes nothing, and the exit hears back at once instead of waiting out
    /// [`super::FINISH_BUDGET`].
    #[tokio::test]
    async fn an_exit_with_nothing_owed_answers_at_once() {
        let shared = openlogi_agent_core::orchestrator::Orchestrator::new(
            openlogi_core::config::Config::default(),
            std::sync::Arc::new(openlogi_agent_core::observable::ObservableState::new(
                "test".to_owned(),
            )),
        )
        .shared();
        let player = super::RingHapticPlayer::spawn(shared);
        player.begin_session(
            1,
            Some(openlogi_hid::DeviceRoute::Direct {
                vendor_id: 0x046d,
                product_id: 0xb042,
            }),
        );
        player.end_session(1);
        tokio::time::timeout(Duration::from_secs(1), player.finish())
            .await
            .expect("the worker answers the exit itself");
    }

    #[test]
    fn a_play_refused_before_sending_is_not_retried_but_a_lost_reply_is() {
        assert!(!is_worth_retrying(&WriteError::HapticWaveformUnsupported {
            waveform: 1
        }));
        assert!(!is_worth_retrying(&WriteError::HapticsUnavailable {
            status: 2
        }));
        assert!(is_worth_retrying(&WriteError::DeviceUnreachable {
            index: 1
        }));
    }

    #[test]
    fn unadvertised_hovers_never_cool_down_a_supported_activation() {
        let now = Instant::now();
        let mut breaker = HapticBreaker::default();
        // Three hovers the device does not advertise, then an activation
        // whose waveform it does.
        for _ in 0..3 {
            assert!(breaker.allows(now));
            assert!(!breaker.record(PlayOutcome::Skipped, now));
        }
        assert!(
            breaker.allows(now),
            "skipped hovers must not open the cool-down"
        );
        assert!(!breaker.record(PlayOutcome::Played, now));
    }

    #[test]
    fn three_lost_plays_cool_down_until_the_window_ends() {
        let now = Instant::now();
        let mut breaker = HapticBreaker::default();
        assert!(!breaker.record(PlayOutcome::Failed, now));
        assert!(!breaker.record(PlayOutcome::Failed, now));
        assert!(breaker.record(PlayOutcome::Failed, now), "the third trips");
        assert!(!breaker.allows(now + Duration::from_millis(3999)));
        assert!(breaker.allows(now + HapticBreaker::COOL_DOWN));
        // The window ended and the streak restarted from zero.
        assert!(breaker.allows(now + HapticBreaker::COOL_DOWN));
        assert!(!breaker.record(PlayOutcome::Failed, now + HapticBreaker::COOL_DOWN));
    }

    #[test]
    fn a_skip_neither_counts_nor_resets_a_failure_streak_but_a_play_does() {
        let now = Instant::now();
        let mut skipped = HapticBreaker::default();
        assert!(!skipped.record(PlayOutcome::Failed, now));
        assert!(!skipped.record(PlayOutcome::Failed, now));
        assert!(!skipped.record(PlayOutcome::Skipped, now));
        assert!(
            skipped.record(PlayOutcome::Failed, now),
            "the skip left the two failures standing"
        );

        let mut played = HapticBreaker::default();
        assert!(!played.record(PlayOutcome::Failed, now));
        assert!(!played.record(PlayOutcome::Failed, now));
        assert!(!played.record(PlayOutcome::Played, now));
        assert!(
            !played.record(PlayOutcome::Failed, now),
            "a play reset the streak"
        );
    }
}
