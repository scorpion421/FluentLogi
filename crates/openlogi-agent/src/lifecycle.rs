//! The agent's lifecycle as an explicit state machine.
//!
//! Every process start walks the same ladder, and each state is a type:
//!
//! ```text
//! startup::bootstrap --> Booted --gate--> Wanted --arm--> Armed --> Running --> exit
//!         |                 |                                         |
//!         +- init failed    +- dormant start nobody wanted            +- signal / process request
//! ```
//!
//! The moves are the type protection for these lifecycle contracts: the
//! shutdown-request receiver travels inside the states (gate consumes it first,
//! then the run loop - no third consumer can exist), the demand channel dies at
//! [`Wanted::arm`], and arming without settling the dormancy question is
//! unrepresentable - `arm` exists only on [`Wanted`], whose sole producer is the
//! gate. Moving `Armed` into `Running` also hands the single-consumer resume
//! stream to inventory exactly once. The gate *waits* only on macOS, where the
//! sunk launch-at-login switch makes an unwanted login start possible; Windows
//! and Linux only ever start wanted, so their gate passes unconditionally.

#[cfg(target_os = "macos")]
pub(crate) mod armed_session;
mod transition;

use std::sync::Arc;
#[cfg(target_os = "macos")]
use std::time::Duration;

use futures::StreamExt as _;
use openlogi_agent_core::action_ring::ActionRingRelease;
use openlogi_agent_core::backlight_overlay::BacklightOverlayManager;
use openlogi_agent_core::event_monitor::EventMonitor;
use openlogi_agent_core::observable::ObservableState;
use openlogi_agent_core::orchestrator::{Orchestrator, SharedHandles};
use openlogi_agent_core::runtime::{ActionRequest, hook};
use openlogi_agent_core::watchers::foreground_app::ForegroundUpdate;
use openlogi_agent_core::watchers::input_monitoring::InputMonitoring;
use openlogi_agent_core::watchers::inventory::{InventoryEvent, InventoryRefresh};
use openlogi_agent_core::watchers::light::LightEvent;
use openlogi_core::config::{
    Config, ConfigEdit, FlowPeerName, PopupSignalContext, PopupTriggerKind, SmoothWheelMode,
};
use openlogi_hook::Hook;
use openlogi_ipc::StatusToastIcon;
use tokio::sync::Mutex;
use tracing::{debug, info, warn};

#[cfg(target_os = "macos")]
use openlogi_ipc::ClientKind;

use self::transition::{Replacement, WatcherFleet};
use crate::shutdown::{self, ShutdownRequest, ShutdownRequests, ShutdownSignals};
use crate::startup::{self, Core, InputServices};
use crate::virtual_keyboard::VirtualKeyboard;
use crate::{autostart, overlay, server};

/// How long a dormant agent waits before leaving - generous next to the
/// seconds a kickstarting GUI needs, and the window costs only an idle
/// process that has opened no device and prompted for nothing.
#[cfg(target_os = "macos")]
const DORMANT_TIMEOUT: Duration = Duration::from_secs(60);

/// Walk the whole lifecycle: bootstrap, gate, arm, run. This is the async
/// core's entry point; `main` only decides which thread it runs on.
pub(crate) async fn run(
    config: Config,
    shutdown_requests: ShutdownRequests,
    #[cfg(target_os = "macos")] armed_tx: std::sync::mpsc::Sender<crate::tray::Backend>,
) {
    // Reconcile the agent's launch-at-login autostart and clear the legacy GUI
    // LaunchAgent, before `config` moves into the orchestrator.
    autostart::reconcile(config.app_settings.launch_at_login);

    let Some(booted) = Booted::bootstrap(
        config,
        shutdown_requests,
        #[cfg(target_os = "macos")]
        armed_tx,
    )
    .await
    else {
        return;
    };
    #[cfg(target_os = "macos")]
    let Some(wanted) = booted.gate().await else {
        return;
    };
    #[cfg(not(target_os = "macos"))]
    let wanted = booted.gate();
    wanted.arm().run().await;
}

/// A bootstrapped, not-yet-armed agent: the IPC socket is serving, nothing
/// user-visible has happened. The only ways out are [`Self::gate`] and being
/// dropped (exit).
struct Booted {
    core: Core,
    signals: ShutdownSignals,
    /// The sole receiver for tray, uninstall, and replacement requests. It
    /// moves through the typestates with process-resource ownership.
    shutdown_requests: ShutdownRequests,
    /// The hook kill-switch, startup-only on purpose: flipping it requires
    /// an agent restart, which the config docs state.
    capture_mouse_events: bool,
    #[cfg(target_os = "macos")]
    launch_at_login: bool,
    /// Releases the main thread's tray loop once the agent arms, handing it
    /// the state its menu is built from and the core its device reads and
    /// writes run on.
    #[cfg(target_os = "macos")]
    armed_tx: std::sync::mpsc::Sender<crate::tray::Backend>,
}

impl Booted {
    async fn bootstrap(
        config: Config,
        shutdown_requests: ShutdownRequests,
        #[cfg(target_os = "macos")] armed_tx: std::sync::mpsc::Sender<crate::tray::Backend>,
    ) -> Option<Self> {
        // Read before `config` moves into the orchestrator.
        let capture_mouse_events = config.app_settings.capture_mouse_events;
        #[cfg(target_os = "macos")]
        let launch_at_login = config.app_settings.launch_at_login;
        let core = startup::bootstrap(config).await?;
        Some(Self {
            core,
            signals: ShutdownSignals::install(),
            shutdown_requests,
            capture_mouse_events,
            #[cfg(target_os = "macos")]
            launch_at_login,
            #[cfg(target_os = "macos")]
            armed_tx,
        })
    }

    /// The dormancy gate. The service plist always carries the login trigger
    /// (`SuccessfulExit` implies `RunAtLoad`), so preference-off plus no
    /// client in sight means "launchd ran us at login the user opted out
    /// of" - wait briefly, then leave with the `exit(0)` launchd will not
    /// respawn. Demand is a [`ClientKind::Gui`] declaration, not a mere
    /// connection: other clients are served without waking anything, and the
    /// takeover probe never declares at all.
    ///
    /// The same trigger also fires after a crash, and that start was wanted:
    /// an agent armed earlier in this login session that did not leave
    /// through a final exit re-arms at once (see [`armed_session`]).
    #[cfg(target_os = "macos")]
    async fn gate(mut self) -> Option<Wanted> {
        if self.launch_at_login {
            return Some(Wanted(self));
        }
        if armed_session::rearm() {
            info!(
                "launch_at_login is off, but this login armed an agent that did not quit - re-arming"
            );
            return Some(Wanted(self));
        }
        info!("launch_at_login is off - dormant until a client demands arming");
        // The deadline is absolute: a served-but-not-arming client does not
        // buy the dormant agent more time.
        let deadline = tokio::time::sleep(DORMANT_TIMEOUT);
        tokio::pin!(deadline);
        loop {
            tokio::select! {
                Some(kind) = self.core.demand.recv() => match kind {
                    ClientKind::Gui => {
                        info!("GUI connected - arming");
                        return Some(Wanted(self));
                    }
                    kind => info!(client = ?kind, "served while dormant - not arming"),
                },
                () = &mut deadline => {
                    info!("no arming demand - exiting until wanted");
                    return None;
                }
                () = self.signals.recv() => {
                    info!("shutdown signal while dormant - exiting");
                    return None;
                }
                Some(request) = self.shutdown_requests.recv() => match request {
                    ShutdownRequest::TrayQuit { core_guard } => {
                        let _core_guard = core_guard;
                        info!("tray quit while dormant - exiting");
                        return None;
                    }
                    ShutdownRequest::Uninstalled => {
                        info!("uninstalled while dormant - exiting");
                        return None;
                    }
                    ShutdownRequest::Restart { path, retry } => {
                        info!(path = %path.display(), "executable changed while dormant - scheduling relaunch");
                        if let Err(error) = crate::binary_watch::schedule(&path) {
                            warn!(%error, "could not schedule updated agent relaunch - keeping the current image and retrying");
                            let _ = retry.send(());
                        } else {
                            return None;
                        }
                    }
                }
            }
        }
    }

    /// Windows and Linux have no login trigger to second-guess: every start
    /// was asked for, so the gate passes unconditionally.
    #[cfg(not(target_os = "macos"))]
    fn gate(self) -> Wanted {
        Wanted(self)
    }
}

/// A booted agent whose dormancy question is settled: somebody wants it
/// running. [`Booted::gate`] is the only producer, so an agent that never
/// consulted the gate cannot arm.
struct Wanted(Booted);

impl Wanted {
    /// The arming point: the tray may show, the overlay may start,
    /// permissions may prompt, devices may open.
    fn arm(self) -> Armed {
        let Booted {
            core,
            signals,
            shutdown_requests,
            capture_mouse_events,
            #[cfg(target_os = "macos")]
            armed_tx,
            ..
        } = self.0;
        #[cfg(target_os = "macos")]
        {
            let _ = armed_tx.send(crate::tray::Backend {
                observable: Arc::clone(&core.observable),
                runtime: tokio::runtime::Handle::current(),
                server: core.server.clone(),
            });
            tokio::spawn(crate::tray::watch_attention(core.observable.subscribe()));
        }
        #[cfg(target_os = "windows")]
        crate::tray_windows::set_backend(crate::tray_windows::Backend {
            observable: Arc::clone(&core.observable),
            runtime: tokio::runtime::Handle::current(),
            server: core.server.clone(),
            trigger_tx: core.inputs.trigger_tx.clone(),
            dispatcher: core.inputs.dispatcher.clone(),
        });
        #[cfg(target_os = "macos")]
        armed_session::record();
        overlay::spawn();
        prompt_missing_accessibility(capture_mouse_events);
        let virtual_keyboard = VirtualKeyboard::install();

        let Core {
            orchestrator,
            shared,
            observable,
            event_monitor,
            inputs,
            backlight_overlay,
            ring_haptics,
            server,
            demand,
        } = core;
        observable.set_virtual_keyboard(virtual_keyboard.status());
        server
            .update_monitor
            .spawn_worker(Arc::clone(&orchestrator));
        // Closing the channel turns post-arming declarations into no-ops in
        // the server's `declare_client` handler.
        drop(demand);
        Armed {
            running: Running {
                orchestrator,
                shared,
                observable,
                event_monitor,
                inputs,
                backlight_overlay,
                ring_haptics,
                server,
                signals,
                shutdown_requests,
                hidpp_watchers: WatcherFleet::Inactive,
                hook: None,
                capture_mouse_events,
                held_pointer: None,
                active_dpi_scrub: None,
                virtual_keyboard,
            },
        }
    }
}

/// An armed agent ready to start its watcher fleets.
struct Armed {
    running: Running,
}

/// The live agent state into which the select loop folds events.
/// Separate from [`Armed`] so watcher startup and the steady-state event loop
/// remain distinct lifecycle phases.
struct Running {
    orchestrator: Arc<Mutex<Orchestrator>>,
    shared: SharedHandles,
    observable: Arc<ObservableState>,
    event_monitor: Arc<EventMonitor>,
    inputs: InputServices,
    backlight_overlay: BacklightOverlayManager,
    ring_haptics: server::RingHapticPlayer,
    server: server::AgentServer,
    signals: ShutdownSignals,
    shutdown_requests: ShutdownRequests,
    hidpp_watchers: WatcherFleet,
    /// The OS hook, installed once Accessibility is granted and dropped on
    /// revoke (dropping the handle stops its thread).
    hook: Option<Hook>,
    capture_mouse_events: bool,
    /// The pointer context held back while the ring was showing, applied when
    /// it closes. The watcher publishes only transitions, so a pointer that
    /// left the ring for another unidentifiable surface sends nothing more.
    held_pointer: Option<openlogi_hook::PointerContext>,
    /// Active held [`openlogi_core::binding::Action::InteractiveDpiControl`] session,
    /// when a button bound to interactive DPI control is currently down.
    active_dpi_scrub: Option<ActiveDpiScrub>,
    /// The virtual HID keyboard synthesized keys type through, when this
    /// platform and build have one; without it macOS posts them as
    /// `CGEvent`s. The exit path releases it only after the action workers
    /// that press keys stopped.
    virtual_keyboard: VirtualKeyboard,
}

impl Armed {
    /// Start the watcher fleets, then drain every control-plane source until
    /// told to leave (low-frequency by contract - [`startup::WatcherEvent`]).
    #[expect(
        clippy::too_many_lines,
        reason = "top-level select! dispatch loop coordinating all agent control-plane sources"
    )]
    async fn run(self) {
        let Self { mut running } = self;
        #[cfg(target_os = "macos")]
        if request_input_monitoring_and_schedule_relaunch().await {
            running
                .hand_over("Input Monitoring permission relaunch")
                .await;
        }

        // HID++ watchers need no Accessibility - start them up front.
        running.restart_hidpp_watchers();
        running.shared.flow.arm();
        let crown_ws_enabled = running
            .orchestrator
            .lock()
            .await
            .any_crown_plugin_websocket_enabled();
        running.server.crown_ws.reconcile(crown_ws_enabled).await;
        let (mut watchers, inventory_refresh) = startup::spawn_state_watchers(&running.shared);
        let mut ring = running.inputs.ring.subscribe();

        info!("openlogi-agent started");
        loop {
            tokio::select! {
                biased;

                // Logout, a developer, or the stale-agent takeover - each
                // means "stop". The takeover's successor would rather find
                // the armed session, but it is GUI-started and armed by that
                // GUI's declaration, so nothing is lost by treating it alike.
                () = running.signals.recv() => {
                    running.shut_down("shutdown signal", None).await;
                }
                Some(request) = running.shutdown_requests.recv() => {
                    running.handle_shutdown_request(request).await;
                }
                (request, stopped) = running.hidpp_watchers.replacement_ready() => {
                    running.complete_replacement(request, stopped);
                }
                Some(event) = watchers.next() => {
                    running.apply_watcher(event, &inventory_refresh).await;
                }
                Some(request) = running.inputs.triggers.recv() => match request {
                    ActionRequest::ShowActionsRing { device_key } => {
                        running.begin_action_ring(device_key.as_deref()).await;
                    }
                    ActionRequest::ActionsRingTriggerReleased => running.release_action_ring(),
                    ActionRequest::TurnKeypadPage { device_key, turn } => {
                        running
                            .orchestrator
                            .lock()
                            .await
                            .turn_keypad_page(device_key.as_deref(), turn);
                    }
                    ActionRequest::SwitchHost { device_key, slot } => {
                        running
                            .orchestrator
                            .lock()
                            .await
                            .switch_host_for_action(device_key.as_deref(), slot);
                    }
                    ActionRequest::SettingsWritten { route } => {
                        running
                            .orchestrator
                            .lock()
                            .await
                            .announce_settings_changed(&route);
                    }
                    ActionRequest::ToggleSmoothScroll => {
                        running.toggle_smooth_scroll().await;
                    }
                    ActionRequest::DpiChanged { route, dpi } => {
                        running
                            .orchestrator
                            .lock()
                            .await
                            .announce_dpi_changed(&route, dpi);
                    }
                    ActionRequest::PrecisionModeChanged { route, enabled } => {
                        running
                            .orchestrator
                            .lock()
                            .await
                            .announce_precision_changed(&route, enabled);
                    }
                    ActionRequest::ToggleSmartShift { device_key } => {
                        running
                            .toggle_smartshift_for_action(device_key.as_deref())
                            .await;
                    }
                    ActionRequest::SmartShiftToggled { route, ratchet } => {
                        running
                            .orchestrator
                            .lock()
                            .await
                            .announce_wheel_mode(&route, ratchet);
                    }
                    ActionRequest::CycleBacklightEffect { device_key } => {
                        running
                            .orchestrator
                            .lock()
                            .await
                            .cycle_backlight_effect_for_action(device_key.as_deref());
                    }
                    ActionRequest::BacklightLevelStep { device_key, up } => {
                        running
                            .orchestrator
                            .lock()
                            .await
                            .step_backlight_level_for_action(device_key.as_deref(), up);
                    }
                    ActionRequest::ToggleFnLock { device_key } => {
                        running
                            .orchestrator
                            .lock()
                            .await
                            .toggle_fn_lock_for_action(device_key.as_deref());
                    }
                    ActionRequest::ToggleMicMute => {
                        running.toggle_mic_mute().await;
                    }
                    ActionRequest::SetMicMute(muted) => {
                        running.set_mic_mute(muted).await;
                    }
                    ActionRequest::PanicResetAll => {
                        openlogi_agent_core::runtime::interactive_dpi_bridge().cancel();
                        running.cancel_interactive_dpi();
                        let _ = running.server.macro_runner.stop_all();
                        let _ = running.server.trigger_panic_reset_all().await;
                    }
                    ActionRequest::ReleaseAllHeldInputs => {
                        openlogi_agent_core::runtime::interactive_dpi_bridge().cancel();
                        running.cancel_interactive_dpi();
                        let _ = running.server.macro_runner.stop_all();
                        running.inputs.dispatcher.cancel_all_buttons();
                    }
                    ActionRequest::FlowToggle => {
                        running.toggle_flow().await;
                    }
                    ActionRequest::FlowNextPeer => {
                        running.flow_next_peer().await;
                    }
                    ActionRequest::FlowSwitchPeer(peer) => {
                        running.flow_switch_peer(peer).await;
                    }
                    ActionRequest::RunSmartAction { id, device_key } => {
                        running.server.trigger_smart_action(&id, device_key).await;
                    }
                    ActionRequest::SmartActionReleased { id } => {
                        let _ = running.server.macro_runner.trigger_release(&id);
                    }
                    ActionRequest::RunInlineWorkflow { steps, device_key } => {
                        running.server.run_inline_workflow(steps, device_key);
                    }
                    ActionRequest::DeviceWorkflowControl {
                        device_key,
                        operation,
                    } => {
                        running
                            .execute_device_workflow_op(device_key.as_deref(), operation)
                            .await;
                    }
                    ActionRequest::CrownInput { device_key, event } => {
                        running.handle_crown_input(&device_key, event).await;
                    }
                    ActionRequest::TouchpadGesture {
                        device_key,
                        direction,
                    } => {
                        running
                            .handle_touchpad_gesture(&device_key, direction)
                            .await;
                    }
                    ActionRequest::InteractiveDpiBegin {
                        device_key,
                        started_at,
                    } => {
                        running
                            .begin_interactive_dpi(device_key.as_deref(), started_at)
                            .await;
                    }
                    ActionRequest::InteractiveDpiHoldTimeout => {
                        running.handle_interactive_dpi_hold_timeout();
                    }
                    ActionRequest::InteractiveDpiMotion { delta_x } => {
                        running.handle_interactive_dpi_motion(delta_x);
                    }
                    ActionRequest::InteractiveDpiEnd { ended_at } => {
                        running.finish_interactive_dpi(ended_at).await;
                    }
                    ActionRequest::InteractiveDpiCancel => {
                        running.cancel_interactive_dpi();
                    }
                    ActionRequest::InteractiveDpiQuickToggle { device_key } => {
                        running
                            .quick_toggle_interactive_dpi(device_key.as_deref())
                            .await;
                    }
                    ActionRequest::CycleCrownTool { device_key } => {
                        running
                            .orchestrator
                            .lock()
                            .await
                            .cycle_crown_tool(device_key.as_deref());
                    }
                    ActionRequest::OpenFluentLogi => {
                        open_fluentlogi_window();
                    }
                    ActionRequest::ConfirmPowerAction(action) => {
                        running.confirm_or_execute_power_action(action).await;
                    }
                    ActionRequest::OsLockKeyObserved { key, engaged } => {
                        running
                            .orchestrator
                            .lock()
                            .await
                            .observe_os_lock_key_fallback(key, engaged, std::time::Instant::now());
                    }
                    ActionRequest::PresenterAirMouseBegin {
                        device_key,
                        hold_id,
                    } => {
                        running
                            .begin_presenter_air_mouse(device_key.as_deref(), hold_id)
                            .await;
                    }
                },
                Ok(()) = ring.changed() => {
                    running.apply_held_pointer().await;
                }
                () = running.virtual_keyboard.lost() => {
                    info!("virtual HID keyboard is gone - reporting it unavailable");
                    // Already removed: dropping the handle removes nothing.
                    running.virtual_keyboard = VirtualKeyboard::default();
                    running
                        .observable
                        .set_virtual_keyboard(running.virtual_keyboard.status());
                }
                else => break,
            }
        }
    }
}

impl Running {
    /// Toggle the global microphone mute state and flash a status toast.
    async fn toggle_mic_mute(&self) {
        #[cfg(target_os = "windows")]
        {
            match tokio::task::spawn_blocking(crate::mic_windows::toggle_mic_mute).await {
                Ok(Ok(muted)) => {
                    crate::tray_windows::set_cached_mic_mute(Some(muted));
                    info!(muted, "toggled global microphone mute");
                    self.orchestrator
                        .lock()
                        .await
                        .announce_mic_mute_changed(muted);
                }
                Ok(Err(error)) => warn!(%error, "microphone mute toggle failed"),
                Err(error) => warn!(%error, "microphone mute toggle task panicked"),
            }
        }
        #[cfg(not(target_os = "windows"))]
        {
            debug!("microphone mute toggle is only supported on Windows");
        }
    }

    /// Explicitly mute or unmute the global microphone and flash a status toast.
    async fn set_mic_mute(&self, muted: bool) {
        #[cfg(target_os = "windows")]
        {
            match tokio::task::spawn_blocking(move || crate::mic_windows::set_mic_mute(muted)).await
            {
                Ok(Ok(applied)) => {
                    crate::tray_windows::set_cached_mic_mute(Some(applied));
                    info!(muted = applied, "updated global microphone mute");
                    self.orchestrator
                        .lock()
                        .await
                        .announce_mic_mute_changed(applied);
                }
                Ok(Err(error)) => warn!(%error, muted, "microphone mute update failed"),
                Err(error) => warn!(%error, muted, "microphone mute update task panicked"),
            }
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = muted;
            debug!("microphone mute control is only supported on Windows");
        }
    }

    /// Toggle SmartShift wheel mode on the firing or active mouse, announce the
    /// status popup, update live orchestrator/GUI state, and persist the new
    /// wheel mode to `config.toml` so restarts and reconnects keep it.
    async fn toggle_smartshift_for_action(&self, device_key: Option<&str>) {
        if self.shared.is_dfu_quiescent() {
            debug!("SmartShift toggle skipped while firmware DFU is active");
            return;
        }
        let Some(route) = self
            .orchestrator
            .lock()
            .await
            .resolve_smartshift_target(device_key)
        else {
            debug!("no target device - SmartShift toggle skipped");
            return;
        };
        info!(%route, "SmartShift toggle -> flipping and persisting wheel mode");
        let toggle_fut = self.shared.toggle_smartshift(&route);
        let shared = self.shared.clone();
        let orchestrator = Arc::clone(&self.orchestrator);
        let server = self.server.clone();
        tokio::spawn(async move {
            let (seq, outcome) = toggle_fut.await;
            let status = match outcome {
                Ok(status) => status,
                Err(error) => {
                    warn!(%route, %error, "SmartShift toggle failed");
                    return;
                }
            };
            let ratchet = status.mode == openlogi_hid::SmartShiftMode::Ratchet;
            let persist_target = {
                let mut orch = orchestrator.lock().await;
                orch.announce_wheel_mode(&route, Some(ratchet));
                if !shared.is_latest_smartshift_request(&route, seq) {
                    debug!(%route, seq, "newer SmartShift request queued; skipping intermediate save");
                    return;
                }
                orch.record_toggled_smartshift(&route, status)
            };
            let Some(target) = persist_target else {
                return;
            };
            let save_result = tokio::task::spawn_blocking(move || -> Result<bool, String> {
                let path = openlogi_core::paths::config_path().map_err(|e| e.to_string())?;
                for attempt in 0..3 {
                    let mut edit = ConfigEdit::load(&path).map_err(|e| e.to_string())?;
                    if !target.apply_to(edit.config_mut()) {
                        return Ok(false);
                    }
                    match edit.commit() {
                        Ok(_) => return Ok(true),
                        Err(openlogi_core::config::ConfigError::Conflict { .. }) if attempt < 2 => {
                        }
                        Err(error) => return Err(error.to_string()),
                    }
                }
                Ok(false)
            })
            .await;

            match save_result {
                Ok(Ok(true)) => {
                    if shared.is_latest_smartshift_request(&route, seq)
                        && let Err(error) = server.reload_from_disk().await
                    {
                        warn!(
                            %route,
                            error = %error.message,
                            "SmartShift toggle saved, but agent reload failed"
                        );
                    }
                }
                Ok(Ok(false)) => {
                    debug!(%route, "SmartShift toggle skipped config save (no persistent device key)");
                }
                Ok(Err(error)) => warn!(%route, %error, "SmartShift toggle failed to save"),
                Err(error) => warn!(%route, %error, "SmartShift toggle save task panicked"),
            }
        });
    }

    /// Toggle global smooth scrolling between `Selective` and `Off`, persist
    /// `config.toml`, reload live state, and flash the floating status popup.
    async fn toggle_smooth_scroll(&self) {
        let online_hires = self
            .orchestrator
            .lock()
            .await
            .online_hires_wheel_config_keys();
        let edit_result =
            tokio::task::spawn_blocking(move || -> Result<SmoothWheelMode, String> {
                let path = openlogi_core::paths::config_path().map_err(|e| e.to_string())?;
                let mut edit = ConfigEdit::load(&path).map_err(|e| e.to_string())?;
                let mode = edit.config_mut().toggle_smooth_scroll();
                if mode == SmoothWheelMode::Selective {
                    let any_device_smooth = edit
                        .config()
                        .devices
                        .keys()
                        .any(|key| edit.config().smooth_wheel(key));
                    if !any_device_smooth {
                        for key in online_hires {
                            edit.config_mut().set_smooth_wheel(&key, true);
                        }
                    }
                }
                edit.commit().map_err(|e| e.to_string())?;
                Ok(mode)
            })
            .await;

        match edit_result {
            Ok(Ok(mode)) => {
                if let Err(error) = self.server.reload_from_disk().await {
                    warn!(
                        error = %error.message,
                        "smooth-scrolling toggle saved, but agent reload failed"
                    );
                } else {
                    let enabled = mode == SmoothWheelMode::Selective;
                    info!(enabled, "toggled smooth scrolling via hotkey or action");
                    self.orchestrator
                        .lock()
                        .await
                        .announce_smooth_scroll(enabled);
                }
            }
            Ok(Err(error)) => warn!(%error, "smooth-scrolling toggle failed to save"),
            Err(error) => warn!(%error, "smooth-scrolling toggle task panicked"),
        }
    }

    /// Toggle `[flow].enabled` in `config.toml`, reload live state, and flash
    /// a floating status popup.
    async fn toggle_flow(&self) {
        let edit_result = tokio::task::spawn_blocking(
            move || -> Result<(bool, openlogi_core::config::AppSettings), String> {
                let path = openlogi_core::paths::config_path().map_err(|e| e.to_string())?;
                let mut edit = ConfigEdit::load(&path).map_err(|e| e.to_string())?;
                let next = !edit.config().flow.enabled;
                edit.config_mut().flow.enabled = next;
                let settings = edit.config().app_settings.clone();
                edit.commit().map_err(|e| e.to_string())?;
                Ok((next, settings))
            },
        )
        .await;

        match edit_result {
            Ok(Ok((enabled, settings))) => {
                if let Err(error) = self.server.reload_from_disk().await {
                    warn!(
                        error = %error.message,
                        "Flow toggle saved, but agent reload failed"
                    );
                } else {
                    info!(enabled, "toggled Flow via action or tray");
                    let signal = PopupSignalContext {
                        trigger: PopupTriggerKind::HostOrFlowChanged,
                        active: Some(enabled),
                        state_label: if enabled {
                            "On".to_owned()
                        } else {
                            "Off".to_owned()
                        },
                        device: None,
                        app: None,
                        value: None,
                        default_title: if enabled {
                            "Flow: Enabled".to_owned()
                        } else {
                            "Flow: Paused".to_owned()
                        },
                        subtitle: None,
                    };
                    let _ = self.observable.status_toast().announce_signal(
                        &settings,
                        &signal,
                        StatusToastIcon::HostSwitch,
                        settings.popup_events.host_switch,
                    );
                }
            }
            Ok(Err(error)) => warn!(%error, "Flow toggle failed to save"),
            Err(error) => warn!(%error, "Flow toggle task panicked"),
        }
    }

    async fn flow_next_peer(&self) {
        match self.shared.flow.switch_to_next_peer().await {
            Ok(peer) => info!(%peer, "Flow action switched to next peer"),
            Err(error) => warn!(%error, "Flow switch-to-next-peer action refused"),
        }
    }

    async fn flow_switch_peer(&self, peer: String) {
        let Ok(peer_name) = FlowPeerName::new(peer.trim()) else {
            warn!(peer, "Flow switch action carried an invalid peer name");
            return;
        };
        match self.shared.flow.switch_to_peer(peer_name.clone()).await {
            Ok(()) => info!(peer = %peer_name, "Flow action switched to peer"),
            Err(error) => warn!(peer = %peer_name, %error, "Flow switch-to-peer action refused"),
        }
    }

    async fn execute_device_workflow_op(
        &self,
        device_key: Option<&str>,
        operation: openlogi_core::config::DeviceWorkflowOp,
    ) {
        use openlogi_core::config::DeviceWorkflowOp;

        if self.shared.is_dfu_quiescent() {
            debug!(
                ?operation,
                "Smart Action hardware operation skipped while firmware DFU is active"
            );
            return;
        }

        match operation {
            DeviceWorkflowOp::SetDpi { dpi } => {
                self.apply_workflow_dpi(device_key, dpi).await;
            }
            DeviceWorkflowOp::CycleDpiPresets => {
                self.inputs
                    .dispatcher
                    .dispatch(&openlogi_core::binding::Action::CycleDpiPresets, device_key);
            }
            DeviceWorkflowOp::SetSmartShiftMode { mode } => {
                self.apply_workflow_smartshift_mode(device_key, mode).await;
            }
            DeviceWorkflowOp::ToggleSmartShift => {
                self.toggle_smartshift_for_action(device_key).await;
            }
            DeviceWorkflowOp::SetSmoothScrolling { enabled } => {
                let current_on = {
                    let orch = self.orchestrator.lock().await;
                    orch.is_smooth_scroll_enabled()
                };
                if current_on != enabled {
                    self.toggle_smooth_scroll().await;
                }
            }
            DeviceWorkflowOp::ToggleSmoothScrolling => {
                self.toggle_smooth_scroll().await;
            }
            DeviceWorkflowOp::SetBacklightLevel { level } => {
                self.orchestrator
                    .lock()
                    .await
                    .set_backlight_level_for_action(device_key, level);
            }
            DeviceWorkflowOp::SetBacklightEffect { effect } => {
                self.orchestrator
                    .lock()
                    .await
                    .set_backlight_effect_for_action(device_key, effect);
            }
            DeviceWorkflowOp::CycleBacklightEffect => {
                self.orchestrator
                    .lock()
                    .await
                    .cycle_backlight_effect_for_action(device_key);
            }
            DeviceWorkflowOp::PlayHapticWaveform { waveform } => {
                self.orchestrator
                    .lock()
                    .await
                    .play_haptic_for_action(device_key, waveform);
            }
            DeviceWorkflowOp::SwitchEasySwitchChannel { channel } => {
                let slot = channel.clamp(1, 3) - 1;
                self.orchestrator
                    .lock()
                    .await
                    .switch_host_for_action(device_key, slot);
            }
            DeviceWorkflowOp::FlowSwitchPeer { peer } => {
                self.flow_switch_peer(peer).await;
            }
        }
    }

    async fn apply_workflow_dpi(&self, device_key: Option<&str>, dpi: u16) {
        let target = self
            .orchestrator
            .lock()
            .await
            .resolve_mouse_dpi_target(device_key);
        if let Some((_key, route)) = target {
            let desired = openlogi_hid::Dpi::new(dpi.clamp(200, 32_000));
            let next = match self.shared.read_dpi(&route).await {
                Ok(info) => info.capabilities.nearest(desired),
                Err(_) => desired,
            };
            if self.shared.set_dpi(&route, next).await.is_ok() {
                self.orchestrator
                    .lock()
                    .await
                    .announce_dpi_changed(&route, next.into_inner());
            }
        }
    }

    async fn apply_workflow_smartshift_mode(
        &self,
        device_key: Option<&str>,
        mode: openlogi_core::config::WheelMode,
    ) {
        let route = self
            .orchestrator
            .lock()
            .await
            .resolve_smartshift_target(device_key);
        if let Some(route) = route
            && let Ok(mut current) = self.shared.read_smartshift(&route).await
        {
            let want = openlogi_hid::SmartShiftMode::from(mode);
            if current.mode != want {
                current.mode = want;
                if self.shared.set_smartshift(&route, current).await.is_ok() {
                    self.orchestrator.lock().await.announce_wheel_mode(
                        &route,
                        Some(want == openlogi_hid::SmartShiftMode::Ratchet),
                    );
                }
            }
        }
    }

    async fn begin_presenter_air_mouse(&self, device_key: Option<&str>, hold_id: u64) {
        if self.shared.is_dfu_quiescent() {
            return;
        }
        let Some(stop_rx) = openlogi_agent_core::runtime::air_mouse_holds().subscribe(hold_id)
        else {
            return;
        };
        if !self.shared.device_io.allows_io() {
            return;
        }
        let Some((_key, route)) = self
            .orchestrator
            .lock()
            .await
            .resolve_sensor_3d_target(device_key)
        else {
            debug!("PresenterAirMouse ignored - no online 0x1a01 device found");
            return;
        };
        let Some(channel) = self.shared.channel_registry.lookup(&route) else {
            debug!(%route, "PresenterAirMouse ignored - no active HID++ channel");
            return;
        };
        tokio::spawn(async move {
            openlogi_hid::run_sensor_3d_air_mouse_session(
                channel,
                stop_rx,
                openlogi_inject::move_cursor_relative,
            )
            .await;
        });
    }

    async fn try_forward_crown_to_plugin(
        &self,
        device_key: &str,
        event: openlogi_hid::CrownCapturedEvent,
    ) -> bool {
        use openlogi_hid::CrownCapturedEvent;
        if !matches!(
            event,
            CrownCapturedEvent::Touch { .. } | CrownCapturedEvent::Rotate { .. }
        ) {
            return false;
        }
        let (fg, ratchet, language) = {
            let orch = self.orchestrator.lock().await;
            let crown = orch.effective_crown_for(device_key);
            let (lang, _) = orch.battery_preview_context();
            (
                orch.foreground_app_id(),
                crown.tactile_mode == openlogi_core::hid::CrownTactileMode::Ratchet,
                lang,
            )
        };
        self.server
            .crown_ws
            .forward_crown_event(fg.as_deref(), event, ratchet, language)
    }

    async fn handle_crown_input(&self, device_key: &str, event: openlogi_hid::CrownCapturedEvent) {
        use openlogi_hid::CrownCapturedEvent;

        if self.try_forward_crown_to_plugin(device_key, event).await {
            return;
        }

        if let CrownCapturedEvent::Touch { touching } = event {
            self.orchestrator
                .lock()
                .await
                .handle_crown_touch(device_key, touching);
            return;
        }

        let crown = self
            .orchestrator
            .lock()
            .await
            .effective_crown_for(device_key);
        match event {
            CrownCapturedEvent::Touch { .. } => {}
            CrownCapturedEvent::Rotate { steps, pressed } => {
                if !pressed
                    && crown.adjust_open_actions_ring
                    && let Some((session_id, outcome)) =
                        self.inputs.ring.adjust_hovered(i32::from(steps))
                {
                    self.server
                        .apply_ring_adjust_outcome(session_id, outcome)
                        .await;
                    return;
                }
                let chosen = self
                    .orchestrator
                    .lock()
                    .await
                    .active_crown_tool_for(device_key, pressed);
                if let Some(spec) = chosen {
                    self.server
                        .apply_standalone_two_way_spec(&spec, Some(device_key), i32::from(steps))
                        .await;
                }
            }
            CrownCapturedEvent::ShortPress => {
                if crown.short_press != openlogi_core::binding::Action::None {
                    self.inputs
                        .dispatcher
                        .dispatch(&crown.short_press, Some(device_key));
                }
            }
            CrownCapturedEvent::LongPress => {
                if crown.long_press != openlogi_core::binding::Action::None {
                    self.inputs
                        .dispatcher
                        .dispatch(&crown.long_press, Some(device_key));
                }
            }
            CrownCapturedEvent::Tap => {
                if self
                    .orchestrator
                    .lock()
                    .await
                    .try_cycle_crown_tool_on_tap(device_key)
                {
                    return;
                }
                if crown.tap != openlogi_core::binding::Action::None {
                    self.inputs
                        .dispatcher
                        .dispatch(&crown.tap, Some(device_key));
                }
            }
            CrownCapturedEvent::DoubleTap => {
                if crown.double_tap != openlogi_core::binding::Action::None {
                    self.inputs
                        .dispatcher
                        .dispatch(&crown.double_tap, Some(device_key));
                }
            }
        }
    }

    async fn confirm_or_execute_power_action(&self, action: openlogi_core::binding::Action) {
        let prompt = match &action {
            openlogi_core::binding::Action::SignOut => {
                Some(rust_i18n::t!("classic_gems.power_confirm_sign_out").into_owned())
            }
            openlogi_core::binding::Action::ShutDown => {
                Some(rust_i18n::t!("classic_gems.power_confirm_shut_down").into_owned())
            }
            _ => None,
        };
        let confirmed = self.orchestrator.lock().await.check_power_confirmation(
            &action,
            std::time::Instant::now(),
            prompt,
        );
        if confirmed {
            tokio::task::spawn_blocking(move || {
                openlogi_agent_core::runtime::execute_confirmed_power_action(&action);
            });
        }
    }

    async fn read_dpi_or_fallback(
        &self,
        route: &openlogi_hid::DeviceRoute,
        presets: &[openlogi_hid::Dpi],
    ) -> Option<(u16, openlogi_core::hid::DpiCapabilities)> {
        match self.shared.read_dpi(route).await {
            Ok(info) => Some((info.current.into_inner(), info.capabilities)),
            Err(error) => {
                debug!(%route, %error, "interactive DPI read failed; using fallback range");
                let fallback = presets.first().map_or(1000, |d| d.into_inner());
                let fallback_caps =
                    openlogi_core::hid::DpiCapabilities::new((100..=8000).step_by(50).collect())
                        .ok()?;
                Some((fallback, fallback_caps))
            }
        }
    }

    async fn build_interactive_dpi_session(
        &self,
        route: &openlogi_hid::DeviceRoute,
        device_name: String,
        kind: openlogi_agent_core::orchestrator::InteractiveSpeedKind,
        remembered_slot: Option<u8>,
        started_at: std::time::Instant,
    ) -> Option<(
        openlogi_agent_core::dpi_scrub_overlay::InteractiveDpiSession,
        bool,
    )> {
        use openlogi_agent_core::dpi_scrub_overlay::InteractiveDpiSession;
        use openlogi_agent_core::orchestrator::InteractiveSpeedKind;

        match kind {
            InteractiveSpeedKind::Dpi { presets } => {
                let (current_dpi, capabilities) =
                    self.read_dpi_or_fallback(route, &presets).await?;
                let had_fewer = presets.len() < 2;
                let session = InteractiveDpiSession::new(
                    device_name,
                    &presets,
                    current_dpi,
                    capabilities,
                    remembered_slot,
                    started_at,
                );
                Some((session, had_fewer))
            }
            InteractiveSpeedKind::PointerSpeed {
                presets,
                configured,
            } => {
                let current_speed = match self.shared.read_pointer_speed(route).await {
                    Ok(speed) => speed,
                    Err(error) => {
                        debug!(%route, %error, "interactive 0x2205 read failed; using configured speed");
                        configured.unwrap_or_default()
                    }
                };
                let had_fewer = presets.is_none();
                let session = InteractiveDpiSession::new_pointer_speed(
                    device_name,
                    presets,
                    current_speed,
                    remembered_slot,
                    started_at,
                );
                Some((session, had_fewer))
            }
        }
    }

    async fn quick_toggle_interactive_dpi(&self, device_key: Option<&str>) {
        use openlogi_agent_core::dpi_scrub_overlay::{
            InteractiveDpiRelease, QUICK_TOGGLE_DISPLAY_DURATION,
        };
        use openlogi_ipc::DpiScrubUnit;

        let Some(openlogi_agent_core::orchestrator::InteractiveDpiContext {
            device_key: key,
            route,
            route_key,
            active_app,
            device_name,
            presets: _,
            kind,
            remembered_slot,
            language,
        }) = self
            .orchestrator
            .lock()
            .await
            .resolve_interactive_dpi_context(device_key)
        else {
            return;
        };
        let now = std::time::Instant::now();
        let Some((session, had_fewer_than_two_presets)) = self
            .build_interactive_dpi_session(&route, device_name, kind, remembered_slot, now)
            .await
        else {
            return;
        };
        let unit = session.unit();
        if let InteractiveDpiRelease::Toggled {
            active_slot,
            dpi,
            slots,
            payload,
        } = session.finish(now)
        {
            self.observable.dpi_scrub().show_for_with_unit(
                payload,
                unit,
                language,
                QUICK_TOGGLE_DISPLAY_DURATION,
            );
            self.orchestrator
                .lock()
                .await
                .remember_interactive_dpi_slot(&key, active_slot);
            match unit {
                DpiScrubUnit::Dpi => {
                    self.persist_interactive_dpi_in_background(
                        key,
                        route,
                        route_key,
                        active_app,
                        dpi,
                        slots,
                        true,
                        had_fewer_than_two_presets,
                    );
                }
                DpiScrubUnit::PointerSpeedPercent => {
                    self.persist_interactive_pointer_speed_in_background(
                        key,
                        route,
                        active_app,
                        dpi,
                        slots,
                        true,
                        had_fewer_than_two_presets,
                    );
                }
            }
        }
    }

    async fn begin_interactive_dpi(
        &mut self,
        device_key: Option<&str>,
        started_at: std::time::Instant,
    ) {
        if let Some(prev) = self.active_dpi_scrub.take()
            && let Some(timer) = prev.hold_timer
        {
            timer.abort();
        }
        let Some(openlogi_agent_core::orchestrator::InteractiveDpiContext {
            device_key: key,
            route,
            route_key,
            active_app,
            device_name,
            presets: _,
            kind,
            remembered_slot,
            language,
        }) = self
            .orchestrator
            .lock()
            .await
            .resolve_interactive_dpi_context(device_key)
        else {
            openlogi_agent_core::runtime::interactive_dpi_bridge().cancel();
            return;
        };
        let Some((mut session, had_fewer_than_two_presets)) = self
            .build_interactive_dpi_session(&route, device_name, kind, remembered_slot, started_at)
            .await
        else {
            openlogi_agent_core::runtime::interactive_dpi_bridge().cancel();
            return;
        };
        let unit = session.unit();
        let hold_timer = if openlogi_agent_core::runtime::interactive_dpi_bridge().is_active() {
            let now = std::time::Instant::now();
            if let Some(payload) = session.poll_hold_timeout(now) {
                openlogi_agent_core::runtime::interactive_dpi_bridge().freeze_cursor();
                self.observable.dpi_scrub().show_live_with_unit(
                    payload,
                    unit,
                    language.clone(),
                );
            }
            let remaining = openlogi_agent_core::dpi_scrub_overlay::SCRUB_HOLD_THRESHOLD
                .saturating_sub(now.saturating_duration_since(started_at));
            let tx = self.inputs.trigger_tx.clone();
            Some(tokio::spawn(async move {
                tokio::time::sleep(remaining).await;
                let _ = tx.send(ActionRequest::InteractiveDpiHoldTimeout);
            }))
        } else {
            None
        };
        self.active_dpi_scrub = Some(ActiveDpiScrub {
            device_key: key,
            route,
            route_key,
            active_app,
            language,
            had_fewer_than_two_presets,
            session,
            hold_timer,
        });
    }

    fn handle_interactive_dpi_hold_timeout(&mut self) {
        if !openlogi_agent_core::runtime::interactive_dpi_bridge().is_active() {
            return;
        }
        let Some(active) = self.active_dpi_scrub.as_mut() else {
            return;
        };
        let unit = active.session.unit();
        if let Some(payload) = active.session.poll_hold_timeout(std::time::Instant::now()) {
            openlogi_agent_core::runtime::interactive_dpi_bridge().freeze_cursor();
            self.observable.dpi_scrub().show_live_with_unit(
                payload,
                unit,
                active.language.clone(),
            );
        }
    }

    fn handle_interactive_dpi_motion(&mut self, delta_x: i32) {
        use openlogi_agent_core::dpi_scrub_overlay::pointer_speed_from_percent;
        use openlogi_ipc::DpiScrubUnit;

        let Some(active) = self.active_dpi_scrub.as_mut() else {
            return;
        };
        let unit = active.session.unit();
        let (payload, due_write) = active.session.on_motion(delta_x, std::time::Instant::now());
        if active.session.is_scrubbing() {
            openlogi_agent_core::runtime::interactive_dpi_bridge().freeze_cursor();
        }
        if let Some(payload) = payload {
            self.observable.dpi_scrub().show_live_with_unit(
                payload,
                unit,
                active.language.clone(),
            );
        }
        if let Some(val) = due_write {
            let shared = self.shared.clone();
            let route = active.route.clone();
            tokio::spawn(async move {
                match unit {
                    DpiScrubUnit::Dpi => {
                        let _ = shared.set_dpi(&route, openlogi_hid::Dpi::new(val)).await;
                    }
                    DpiScrubUnit::PointerSpeedPercent => {
                        let _ = shared
                            .set_pointer_speed(&route, pointer_speed_from_percent(val))
                            .await;
                    }
                }
            });
        }
    }

    async fn finish_interactive_dpi(&mut self, ended_at: std::time::Instant) {
        use openlogi_agent_core::dpi_scrub_overlay::{
            InteractiveDpiRelease, QUICK_TOGGLE_DISPLAY_DURATION, SCRUB_RELEASE_HIDE_DURATION,
        };
        use openlogi_ipc::DpiScrubUnit;

        let Some(active) = self.active_dpi_scrub.take() else {
            return;
        };
        if let Some(timer) = active.hold_timer {
            timer.abort();
        }
        let unit = active.session.unit();
        let outcome = active.session.finish(ended_at);
        let (active_slot, dpi, slots, write_hardware, persist_slots) = match outcome {
            InteractiveDpiRelease::Toggled {
                active_slot,
                dpi,
                slots,
                payload,
            } => {
                self.observable.dpi_scrub().show_for_with_unit(
                    payload,
                    unit,
                    active.language,
                    QUICK_TOGGLE_DISPLAY_DURATION,
                );
                (
                    active_slot,
                    dpi,
                    slots,
                    true,
                    active.had_fewer_than_two_presets,
                )
            }
            InteractiveDpiRelease::Scrubbed {
                active_slot,
                dpi,
                slots,
                needs_final_write,
                payload,
            } => {
                self.observable.dpi_scrub().show_live_with_unit(
                    payload,
                    unit,
                    active.language,
                );
                self.observable
                    .dpi_scrub()
                    .hide_after(SCRUB_RELEASE_HIDE_DURATION);
                (active_slot, dpi, slots, needs_final_write, true)
            }
        };
        self.orchestrator
            .lock()
            .await
            .remember_interactive_dpi_slot(&active.device_key, active_slot);

        let active_app = self
            .orchestrator
            .lock()
            .await
            .resolve_interactive_dpi_context(Some(&active.device_key))
            .and_then(|ctx| ctx.active_app)
            .or(active.active_app);
        match unit {
            DpiScrubUnit::Dpi => {
                self.persist_interactive_dpi_in_background(
                    active.device_key,
                    active.route,
                    active.route_key,
                    active_app,
                    dpi,
                    slots,
                    write_hardware,
                    persist_slots,
                );
            }
            DpiScrubUnit::PointerSpeedPercent => {
                self.persist_interactive_pointer_speed_in_background(
                    active.device_key,
                    active.route,
                    active_app,
                    dpi,
                    slots,
                    write_hardware,
                    persist_slots,
                );
            }
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "background DPI commit forwards device key, route, per-link/per-app scope, target DPI, and slot presets"
    )]
    fn persist_interactive_dpi_in_background(
        &self,
        device_key: String,
        route: openlogi_hid::DeviceRoute,
        route_key: String,
        active_app: Option<String>,
        dpi: u16,
        slots: (u16, u16),
        write_hardware: bool,
        persist_slots: bool,
    ) {
        let shared = self.shared.clone();
        let server = self.server.clone();
        let orchestrator = Arc::clone(&self.orchestrator);
        tokio::spawn(async move {
            if write_hardware
                && let Err(error) = shared.set_dpi(&route, openlogi_hid::Dpi::new(dpi)).await
            {
                warn!(%route, %error, "interactive DPI hardware write failed");
            }
            orchestrator.lock().await.announce_settings_changed(&route);
            let save_result = tokio::task::spawn_blocking(move || -> Result<(), String> {
                let path = openlogi_core::paths::config_path().map_err(|e| e.to_string())?;
                for attempt in 0..3 {
                    let mut edit = ConfigEdit::load(&path).map_err(|e| e.to_string())?;
                    let updated_presets = persist_slots.then(|| {
                        let mut list = edit
                            .config()
                            .devices
                            .get(&device_key)
                            .map(|d| d.dpi_presets.clone())
                            .unwrap_or_default();
                        if list.len() < 2 {
                            vec![
                                openlogi_hid::Dpi::new(slots.0),
                                openlogi_hid::Dpi::new(slots.1),
                            ]
                        } else {
                            list[0] = openlogi_hid::Dpi::new(slots.0);
                            list[1] = openlogi_hid::Dpi::new(slots.1);
                            list
                        }
                    });
                    edit.config_mut().persist_interactive_dpi(
                        &device_key,
                        &route_key,
                        active_app.as_deref(),
                        openlogi_hid::Dpi::new(dpi),
                        updated_presets,
                    );
                    match edit.commit() {
                        Ok(_) => return Ok(()),
                        Err(openlogi_core::config::ConfigError::Conflict { .. }) if attempt < 2 => {
                        }
                        Err(error) => return Err(error.to_string()),
                    }
                }
                Ok(())
            })
            .await;
            match save_result {
                Ok(Ok(())) => {
                    if let Err(error) = server.reload_from_disk().await {
                        warn!(
                            %route,
                            error = %error.message,
                            "interactive DPI saved, but agent reload failed"
                        );
                    }
                }
                Ok(Err(error)) => warn!(%route, %error, "interactive DPI failed to save"),
                Err(error) => warn!(%route, %error, "interactive DPI save task panicked"),
            }
        });
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "background pointer-speed commit forwards device key, route, per-app scope, slider %, and slot presets"
    )]
    fn persist_interactive_pointer_speed_in_background(
        &self,
        device_key: String,
        route: openlogi_hid::DeviceRoute,
        active_app: Option<String>,
        percent: u16,
        slots: (u16, u16),
        write_hardware: bool,
        persist_slots: bool,
    ) {
        use openlogi_agent_core::dpi_scrub_overlay::pointer_speed_from_percent;

        let shared = self.shared.clone();
        let server = self.server.clone();
        let orchestrator = Arc::clone(&self.orchestrator);
        let speed = pointer_speed_from_percent(percent);
        let updated_presets = persist_slots.then(|| {
            [
                pointer_speed_from_percent(slots.0),
                pointer_speed_from_percent(slots.1),
            ]
        });
        tokio::spawn(async move {
            if write_hardware && let Err(error) = shared.set_pointer_speed(&route, speed).await {
                warn!(%route, %error, "interactive 0x2205 pointer-speed write failed");
            }
            orchestrator.lock().await.announce_settings_changed(&route);
            let save_result = tokio::task::spawn_blocking(move || -> Result<(), String> {
                let path = openlogi_core::paths::config_path().map_err(|e| e.to_string())?;
                for attempt in 0..3 {
                    let mut edit = ConfigEdit::load(&path).map_err(|e| e.to_string())?;
                    edit.config_mut().persist_interactive_pointer_speed(
                        &device_key,
                        active_app.as_deref(),
                        speed,
                        updated_presets,
                    );
                    match edit.commit() {
                        Ok(_) => return Ok(()),
                        Err(openlogi_core::config::ConfigError::Conflict { .. }) if attempt < 2 => {
                        }
                        Err(error) => return Err(error.to_string()),
                    }
                }
                Ok(())
            })
            .await;
            match save_result {
                Ok(Ok(())) => {
                    if let Err(error) = server.reload_from_disk().await {
                        warn!(
                            %route,
                            error = %error.message,
                            "interactive pointer speed saved, but agent reload failed"
                        );
                    }
                }
                Ok(Err(error)) => warn!(%route, %error, "interactive pointer speed failed to save"),
                Err(error) => warn!(%route, %error, "interactive pointer speed save task panicked"),
            }
        });
    }

    fn cancel_interactive_dpi(&mut self) {
        if let Some(active) = self.active_dpi_scrub.take() {
            if let Some(timer) = active.hold_timer {
                timer.abort();
            }
            self.observable
                .dpi_scrub()
                .hide_after(std::time::Duration::ZERO);
        }
    }

    async fn handle_touchpad_gesture(
        &self,
        device_key: &str,
        direction: openlogi_core::binding::GestureDirection,
    ) {
        let tp = self
            .orchestrator
            .lock()
            .await
            .effective_touchpad_for(device_key);
        if let Some(action) = tp.three_finger_gestures.get(&direction)
            && *action != openlogi_core::binding::Action::None
        {
            self.inputs.dispatcher.dispatch(action, Some(device_key));
        }
    }

    /// Retire a terminal hook worker and publish that input capture is no
    /// longer installed. The native callbacks have already been cleared, so
    /// the interval before this check remains pass-through rather than
    /// suppressing input without a consumer.
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    async fn apply_hook_health(&mut self) {
        let Some(hook) = self.hook.as_ref() else {
            return;
        };
        if hook.is_running() {
            return;
        }
        warn!("input hook stopped - marking input capture unavailable");
        self.stop_hook();
        self.publish_hook().await;
    }

    /// The Linux hook only grabs mice present at start, so retry on inventory changes.
    #[cfg(target_os = "linux")]
    async fn reinstall_hook(&mut self) {
        if self.hook.is_some() || !self.capture_mouse_events {
            return;
        }
        self.hook = self.start_hook();
        if self.hook.is_some() {
            self.publish_hook().await;
        }
    }

    #[cfg(any(target_os = "windows", target_os = "linux"))]
    async fn publish_hook(&self) {
        let installed = self.hook.is_some();
        self.orchestrator
            .lock()
            .await
            .set_os_mouse_hook_available(installed);
        self.observable
            .set_accessibility_and_hook(Hook::has_accessibility(), installed);
    }

    /// Fold one watcher event into the agent's state.
    async fn apply_watcher(
        &mut self,
        event: startup::WatcherEvent,
        inventory_refresh: &InventoryRefresh,
    ) {
        use startup::{Watcher, WatcherEvent};

        // Inventory and foreground-app samples make this a health
        // reconciliation without another timer in the control-plane loop.
        #[cfg(any(target_os = "windows", target_os = "linux"))]
        self.apply_hook_health().await;

        match event {
            WatcherEvent::Inventory(event) => {
                #[cfg(target_os = "linux")]
                let has_devices = matches!(
                    &event,
                    InventoryEvent::Snapshot { inventories, .. } if !inventories.is_empty()
                );
                self.apply_inventory(event, inventory_refresh).await;
                #[cfg(target_os = "linux")]
                if has_devices {
                    self.reinstall_hook().await;
                }
            }
            WatcherEvent::Camera(active) => {
                self.orchestrator.lock().await.set_camera_active(active);
            }
            WatcherEvent::App(app) => self.apply_foreground(app).await,
            WatcherEvent::Pointer(context) if self.pointer_is_over_the_ring(context.target) => {
                debug!("pointer is over the Actions Ring - keeping the profile that opened it");
                self.held_pointer = Some(context);
            }
            WatcherEvent::Pointer(context) => self.apply_pointer_context(context).await,
            WatcherEvent::Accessibility(granted) => self.apply_accessibility(granted).await,
            WatcherEvent::InputMonitoring(state) => self.apply_input_monitoring(state).await,
            WatcherEvent::SecureInput(state) => self.observable.set_secure_input(state),
            WatcherEvent::Light(LightEvent::Read { route, state }) => {
                self.orchestrator.lock().await.light_read(&route, state);
            }
            WatcherEvent::Light(LightEvent::Changed { route, change }) => {
                self.orchestrator.lock().await.light_changed(&route, change);
            }
            // Watcher thread death - without a snapshot the GUI would scan
            // forever.
            WatcherEvent::Lost(Watcher::Inventory) => {
                warn!("inventory watcher channel closed - marking enumeration unavailable");
                self.orchestrator.lock().await.mark_inventory_unavailable();
            }
            WatcherEvent::Lost(Watcher::Camera) => {
                #[cfg(target_os = "macos")]
                warn!("camera watcher channel closed - disabling camera automation updates");
            }
            // Off macOS the channel closes at once and this changes nothing. On
            // macOS a dead watcher must not leave a stale notice up.
            WatcherEvent::Lost(Watcher::SecureInput) => {
                #[cfg(target_os = "macos")]
                warn!("secure-input watcher channel closed - reporting Secure Event Input as off");
                self.observable
                    .set_secure_input(openlogi_ipc::SecureInput::Off);
            }
            WatcherEvent::Lost(Watcher::Pointer) if openlogi_hook::pointer_context_supported() => {
                warn!("pointer watcher channel closed - using an unidentified pointer context");
                self.apply_pointer_context(openlogi_hook::PointerContext {
                    app: None,
                    target: openlogi_hook::PointerTarget::Unavailable,
                    elevated_above_self: false,
                })
                .await;
            }
            WatcherEvent::Lost(source) => debug!(?source, "state watcher channel closed"),
        }
    }

    /// Fold one inventory-watcher event into the orchestrator.
    async fn apply_inventory(&self, event: InventoryEvent, refresh: &InventoryRefresh) {
        if self.shared.is_dfu_quiescent() {
            debug!("inventory watcher event deferred while firmware DFU is active");
            return;
        }
        match event {
            InventoryEvent::Snapshot {
                inventories,
                standalone,
                hid_open_failures,
                confirms_volatile_settings,
            } => {
                let mut orchestrator = self.orchestrator.lock().await;
                if confirms_volatile_settings {
                    orchestrator.refresh_inventory_for_settings_confirmation(
                        &inventories,
                        &standalone,
                        hid_open_failures,
                    );
                } else {
                    orchestrator.refresh_inventory(&inventories, &standalone, hid_open_failures);
                }
                let pending_sanitizes = orchestrator.take_pending_cold_start_sanitizes();
                let confirm_settings = orchestrator.needs_reapply_confirmation();
                drop(orchestrator);
                for route in pending_sanitizes {
                    let op = self.shared.device(&route);
                    let orch = Arc::clone(&self.orchestrator);
                    tokio::spawn(async move {
                        if let Err(error) = op
                            .run(
                                openlogi_core::hid::HidppOperation::FactoryResetHardware,
                                |channel| async move {
                                    openlogi_hid::sanitize_orphaned_diversions_on(&channel, false)
                                        .await
                                },
                            )
                            .await
                        {
                            debug!(
                                route = %route,
                                %error,
                                "cold-start orphaned diversion sanitizer skipped"
                            );
                        }
                        orch.lock().await.complete_cold_start_sanitize(&route);
                    });
                }
                if confirm_settings {
                    refresh.request_settings_confirmation();
                }
            }
            InventoryEvent::Unavailable => {
                self.orchestrator.lock().await.mark_inventory_unavailable();
            }
            // Devices likely power-cycled during the sleep; the next snapshot
            // re-applies their volatile settings (#189).
            InventoryEvent::SystemWake => {
                self.orchestrator.lock().await.reapply_after_system_resume();
            }
            InventoryEvent::BacklightChanged {
                device_index,
                current_level,
                levels,
                visible,
                status,
            } => {
                self.apply_backlight_changed(device_index, current_level, levels, visible, status)
                    .await;
            }
            InventoryEvent::LockKeyChanged(change) => {
                self.orchestrator.lock().await.announce_lock_key(change);
            }
            InventoryEvent::FnLockChanged {
                device_index: _,
                fn_lock,
            } => {
                self.orchestrator
                    .lock()
                    .await
                    .announce_fn_lock_changed(fn_lock);
            }
            // A device broadcast its own reconnection (`0x1d4b`): immediately
            // reapply volatile settings (< 50 ms fast wake) while keeping the
            // settled snapshot's forced reapply armed.
            InventoryEvent::DeviceWake => {
                self.orchestrator
                    .lock()
                    .await
                    .fast_reapply_online_wireless();
            }
        }
    }

    async fn apply_backlight_changed(
        &self,
        device_index: u8,
        current_level: u8,
        levels: u8,
        visible: bool,
        status: openlogi_core::hid::BacklightStatus,
    ) {
        let decision = self
            .orchestrator
            .lock()
            .await
            .evaluate_backlight_broadcast(device_index, current_level, levels, visible, status);
        if let Some((inhibit, duration, language)) = decision {
            if let Some(reason) = inhibit {
                self.backlight_overlay
                    .show_inhibited_for(levels, reason, language, duration);
            } else {
                self.backlight_overlay
                    .show_for(current_level, levels, visible, language, duration);
            }
        }
    }

    /// Publish one foreground-app change and cancel button lifecycles whose
    /// bindings were resolved against the previous app profile.
    async fn apply_foreground(&self, app: ForegroundUpdate) {
        let (cancel, due_macros) = {
            let mut orch = self.orchestrator.lock().await;
            let cancel = orch.set_current_app(app);
            let due = orch.take_due_app_smart_actions(is_process_running_hint);
            (cancel, due)
        };
        if cancel {
            self.inputs.dispatcher.cancel_all_buttons();
        }
        for action in due_macros {
            self.server.spawn_smart_action(action, None);
        }
    }

    /// While the ring is showing, the pointer is over the ring's own floating
    /// window, which classifies as `PointerTarget::Unavailable`. Publishing
    /// that context would rebuild the bindings without the per-app profile, so
    /// a ring bound only in that app's profile would hear its second trigger
    /// press as the button's global action and never close. The ring belongs
    /// to the app it was opened over; its window is not a profile change.
    fn pointer_is_over_the_ring(&self, target: openlogi_hook::PointerTarget) -> bool {
        target == openlogi_hook::PointerTarget::Unavailable && self.inputs.ring.is_showing()
    }

    /// Once the ring has closed, apply the pointer context held back while it
    /// showed. An `Unavailable` surface is not always the ring: the pointer may
    /// have moved onto another floating window and stayed there, and without
    /// this the opening app's bindings would outlive the ring.
    async fn apply_held_pointer(&mut self) {
        if self.held_pointer.is_none() || self.inputs.ring.is_showing() {
            return;
        }
        if let Some(context) = self.held_pointer.take() {
            debug!("Actions Ring closed - applying the pointer context held while it showed");
            self.apply_pointer_context(context).await;
        }
    }

    async fn apply_pointer_context(&mut self, context: openlogi_hook::PointerContext) {
        // Anything newer supersedes what the ring held back.
        self.held_pointer = None;
        let current = context.target;
        if self.orchestrator.lock().await.set_pointer_context(context) {
            self.inputs
                .dispatcher
                .cancel_pointer_buttons_except(current);
        }
    }

    async fn begin_action_ring(&self, device_key: Option<&str>) {
        // A second trigger press while the ring is showing closes it.
        if let Some(dismissed) = self.inputs.ring.dismiss_active() {
            self.ring_haptics.end_session(dismissed);
            return;
        }
        let (speaker_volume, mic_muted) = server::sample_audio_status().await;
        if let Some(session) = self
            .orchestrator
            .lock()
            .await
            .action_ring_session_with_audio(device_key, true, speaker_volume, mic_muted)
        {
            let haptic_route = session.haptic_route.clone();
            let invocation = self.inputs.ring.begin(session);
            self.ring_haptics
                .begin_session(invocation.session_id, haptic_route);
        }
    }

    /// The trigger that opened the ring was let go: a held release chooses
    /// the highlighted slot, or closes the ring over none.
    fn release_action_ring(&self) {
        match self.inputs.ring.release() {
            ActionRingRelease::Kept => {}
            ActionRingRelease::Cancelled { session_id } => {
                self.ring_haptics.end_session(session_id);
            }
            ActionRingRelease::Activated {
                session_id,
                activation,
            } => server::run_ring_activation(
                &self.server,
                &self.inputs.dispatcher,
                &self.ring_haptics,
                session_id,
                activation,
            ),
        }
    }

    /// Fold one Accessibility-grant change into the hook, then publish the
    /// permission and the hook state it produced as one generation - no
    /// observation can claim the hook is installed without the permission it
    /// requires.
    async fn apply_accessibility(&mut self, granted: bool) {
        if !granted {
            self.stop_hook();
        }
        if granted && self.hook.is_none() {
            self.hook = self.start_hook();
        }
        self.orchestrator
            .lock()
            .await
            .set_os_mouse_hook_available(self.hook.is_some());
        self.observable
            .set_accessibility_and_hook(granted, self.hook.is_some());
    }

    /// Publish whether this process holds Input Monitoring, and relaunch when
    /// the grant arrived after this process asked for it: macOS applies it
    /// only to a process started after it.
    #[cfg_attr(
        not(target_os = "macos"),
        expect(
            clippy::unused_async,
            reason = "only the macOS relaunch awaits the handover"
        )
    )]
    async fn apply_input_monitoring(&mut self, state: InputMonitoring) {
        self.observable.set_input_monitoring_granted(state.held());
        #[cfg(target_os = "macos")]
        if state == InputMonitoring::NeedsRelaunch
            && crate::input_monitoring::schedule_relaunch_for_late_grant()
        {
            self.hand_over("Input Monitoring granted after launch")
                .await;
        }
    }

    /// Install the OS mouse hook, or say why it stays off.
    fn start_hook(&self) -> Option<Hook> {
        if !self.capture_mouse_events {
            info!(
                "OS mouse hook disabled by app_settings.capture_mouse_events - \
                 button remapping is off"
            );
            return None;
        }
        info!("accessibility granted - installing OS mouse hook");
        hook::start(
            self.shared.hook_maps.clone(),
            self.shared.keyboard_bindings.clone(),
            self.inputs.dispatcher.clone(),
            self.inputs.scroll_input.clone(),
            Arc::clone(&self.event_monitor),
            self.shared.flow.input(),
        )
    }

    /// Stop the hook so no new edge can race the lifecycle cancellation.
    fn stop_hook(&mut self) {
        self.hook = None;
        self.inputs.dispatcher.cancel_hook_buttons();
        self.inputs.scroll_input.cancel_hooks();
    }

    async fn handle_shutdown_request(&mut self, request: ShutdownRequest) {
        match request {
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            ShutdownRequest::TrayQuit { core_guard } => {
                self.shut_down("tray quit", Some(core_guard)).await;
            }
            // Uninstalled while running - leave through the same door so the
            // event tap and firmware diversions go with us (#807, #1097).
            ShutdownRequest::Uninstalled => {
                self.shut_down("the app was uninstalled", None).await;
            }
            ShutdownRequest::Restart { path, retry } => {
                // A replacement ends the ring session as an exit does, and
                // the successor knows nothing of an enable this agent owes:
                // hand it back while inventory still publishes the channels.
                // No session arms until the agent stays, see
                // `restart_hidpp_watchers`.
                self.ring_haptics.finish().await;
                self.hidpp_watchers
                    .begin_replacement(Replacement { path, retry });
            }
        }
    }

    /// Called only after the old fleet has acknowledged teardown. Failed
    /// teardown resumes the current image instead of replacing it.
    fn complete_replacement(&mut self, request: Replacement, stopped: bool) {
        if !stopped {
            warn!("HID++ teardown was unclean - refusing replacement and retrying");
            self.restart_hidpp_watchers();
            let _ = request.retry.send(());
            return;
        }
        self.restart(request);
    }

    fn restart_hidpp_watchers(&mut self) {
        // The agent stays - at startup, or after a replacement that did not
        // happen - so ring sessions arm the haptic engine again.
        self.ring_haptics.resume();
        self.hidpp_watchers =
            WatcherFleet::Running(startup::spawn_hidpp_watchers(&self.shared, &self.inputs));
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    fn restart(&mut self, Replacement { path, retry }: Replacement) {
        let error = crate::binary_watch::replace_process(&path);
        warn!(%error, path = %path.display(), "exec of the updated agent failed - restoring the current image and retrying");
        self.restart_hidpp_watchers();
        let _ = retry.send(());
    }

    #[cfg(target_os = "macos")]
    fn restart(&mut self, Replacement { path, retry }: Replacement) {
        if let Err(error) = crate::binary_watch::schedule(&path) {
            warn!(%error, "could not schedule updated agent relaunch - keeping the current image and retrying");
            self.restart_hidpp_watchers();
            let _ = retry.send(());
            return;
        }
        self.exit_after_replacement_teardown("binary update");
    }

    #[cfg(not(unix))]
    fn restart(&mut self, _request: Replacement) {
        self.exit_after_replacement_teardown("binary update");
    }

    /// Leave for good: nobody wants the agent until asked again, so the next
    /// start in this login is a GUI demand, never a respawn to re-arm.
    ///
    /// Hands `0x8071` RGB control back first, as G HUB and Solaar do on exit,
    /// while inventory still publishes the channels it needs. A handover or
    /// replacement keeps it: the successor repaints on arrival.
    async fn shut_down(
        &mut self,
        reason: &str,
        tray_guard: Option<tokio::sync::oneshot::Sender<()>>,
    ) -> ! {
        #[cfg(target_os = "macos")]
        armed_session::clear();
        self.shared.release_rgb_control().await;
        self.leave(reason, tray_guard).await
    }

    /// Leave for a successor that is already scheduled and must start armed:
    /// the armed-session record stays for it to find.
    #[cfg(target_os = "macos")]
    async fn hand_over(&mut self, reason: &str) -> ! {
        self.leave(reason, None).await
    }

    /// Hand back the haptic enable an open Actions Ring session may owe,
    /// drain the HID++ fleet, release the hook, and end the process.
    ///
    /// Leaving ends the ring session whether or not a successor follows, and
    /// a successor knows nothing of the enable. The restore runs first, while
    /// inventory still publishes the channels it needs.
    async fn leave(
        &mut self,
        reason: &str,
        tray_guard: Option<tokio::sync::oneshot::Sender<()>>,
    ) -> ! {
        self.server.crown_ws.reconcile(false).await;
        let _ = self.server.macro_runner.stop_all();
        // Flow holds receiver leases and device I/O, so it stops first.
        self.shared.flow.shutdown().await;
        self.ring_haptics.finish().await;
        std::mem::replace(&mut self.hidpp_watchers, WatcherFleet::Inactive)
            .stop_for_exit()
            .await;
        self.release_and_exit(reason, tray_guard)
    }

    /// End after [`Self::complete_replacement`] resolved firmware
    /// ownership, so a successor starts from native device state. A handover
    /// like [`Self::hand_over`]: the successor finds the armed session.
    #[cfg(any(target_os = "macos", not(unix)))]
    fn exit_after_replacement_teardown(&mut self, reason: &str) -> ! {
        self.release_and_exit(reason, None)
    }

    /// Release the hook, the input workers and the virtual keyboard, then
    /// end the process.
    fn release_and_exit(
        &mut self,
        reason: &str,
        tray_guard: Option<tokio::sync::oneshot::Sender<()>>,
    ) -> ! {
        shutdown::release_hook_and_exit(
            self.hook.take(),
            &mut self.inputs,
            std::mem::take(&mut self.virtual_keyboard),
            reason,
            tray_guard,
        )
    }
}

/// Prompt for Accessibility when the enabled mouse hook needs it.
/// Active held [`openlogi_core::binding::Action::InteractiveDpiControl`] state.
struct ActiveDpiScrub {
    device_key: String,
    route: openlogi_hid::DeviceRoute,
    route_key: String,
    active_app: Option<String>,
    language: Option<String>,
    had_fewer_than_two_presets: bool,
    session: openlogi_agent_core::dpi_scrub_overlay::InteractiveDpiSession,
    hold_timer: Option<tokio::task::JoinHandle<()>>,
}

fn open_fluentlogi_window() {
    #[cfg(target_os = "windows")]
    crate::tray_windows::open_fluentlogi();
    #[cfg(target_os = "macos")]
    crate::tray::open_fluentlogi();
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        if let Err(error) = opener::open(openlogi_core::brand::DeeplinkCommand::Show.to_url()) {
            warn!(%error, "could not open FluentLogi window");
        }
    }
}

fn prompt_missing_accessibility(capture_mouse_events: bool) {
    // With the hook disabled the agent needs no Accessibility at all, so the
    // opt-out also silences that prompt.
    if capture_mouse_events && !Hook::has_accessibility() {
        Hook::prompt_accessibility();
    }
}

fn is_process_running_hint(prev_id: &str) -> bool {
    use sysinfo::{ProcessesToUpdate, System};
    let needle = prev_id.strip_prefix("exe:").unwrap_or(prev_id);
    let base = needle.rsplit('\\').next().unwrap_or(needle);
    if base.is_empty() {
        return false;
    }
    let stem = base.strip_suffix(".exe").unwrap_or(base);
    let mut system = System::new();
    system.refresh_processes(ProcessesToUpdate::All, true);
    system.processes().values().any(|p| {
        let name = p.name().to_string_lossy().to_ascii_lowercase();
        let p_stem = name.strip_suffix(".exe").unwrap_or(&name);
        name == base || p_stem == stem
    })
}

/// Request Input Monitoring before starting the HID inventory on macOS.
///
/// The agent (not the GUI) owns every HID++ device open, so it must be the
/// binary the user authorizes. A newly granted permission requires a process
/// relaunch before macOS lets the agent open HID devices.
#[cfg(target_os = "macos")]
async fn request_input_monitoring_and_schedule_relaunch() -> bool {
    // Without this, macOS never registers a decision at all:
    // `IOHIDDeviceOpen` is silently denied, the permission never appears in
    // System Settings for the user to grant, and no HID++ device is ever
    // discovered. Wait for the blocking consent dialog before starting the
    // inventory so it cannot cache the pre-grant access state.
    if !openlogi_hid::permissions::has_access() {
        let access_after_prompt = tokio::task::spawn_blocking(|| {
            openlogi_hid::permissions::request_access();
            openlogi_hid::permissions::has_access()
        })
        .await;
        match access_after_prompt {
            Ok(true) => return crate::binary_watch::schedule_after_input_monitoring_grant(),
            Ok(false) => {}
            Err(e) => {
                warn!(error = %e, "Input Monitoring permission request task failed");
            }
        }
    }
    false
}
