//! Startup construction: everything built *before* arming.
//!
//! [`bootstrap`] assembles the [`Core`] - pure construction plus the IPC
//! socket bind; the watcher fleets spawn later, at arming. The ladder itself
//! is `crate::lifecycle`.

use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt as _;
use futures::stream::{self, Stream};

use openlogi_agent_core::action_ring::ActionRingManager;
use openlogi_agent_core::backlight_overlay::BacklightOverlayManager;
use openlogi_agent_core::event_monitor::EventMonitor;
use openlogi_agent_core::observable::ObservableState;
use openlogi_agent_core::orchestrator::{Orchestrator, SharedHandles};
use openlogi_agent_core::runtime::scroll::{ScrollInputHandle, ScrollRuntime};
use openlogi_agent_core::runtime::{ActionDispatcher, ActionRequest, ActionRuntime};
use openlogi_agent_core::telemetry::{HardwareTelemetryStore, TELEMETRY_FILE_NAME};
use openlogi_agent_core::watchers::shutdown::{StopOutcome, WatcherHandle};
use openlogi_agent_core::watchers::{self, gesture::GestureOutputs};
use openlogi_core::config::Config;
#[cfg(target_os = "macos")]
use openlogi_hook::Hook;
use tokio::sync::Mutex;
use tracing::warn;

use crate::server::AgentServer;
use crate::{pairing, server};

/// Everything the lifecycle keeps alive after [`bootstrap`]: the shared state
/// plus the running IPC server's handles.
pub(crate) struct Core {
    pub(crate) orchestrator: Arc<Mutex<Orchestrator>>,
    pub(crate) shared: SharedHandles,
    pub(crate) observable: Arc<ObservableState>,
    pub(crate) event_monitor: Arc<EventMonitor>,
    pub(crate) inputs: InputServices,
    pub(crate) backlight_overlay: BacklightOverlayManager,
    pub(crate) ring_haptics: server::RingHapticPlayer,
    /// The IPC server, whose device settings and config reloads the tray and
    /// global hotkey actions drive too.
    pub(crate) server: AgentServer,
    /// Client declarations forwarded by the IPC server - the dormancy gate's
    /// demand channel. It buffers, so a declaration that lands before the
    /// gate listens is not lost.
    pub(crate) demand: tokio::sync::mpsc::UnboundedReceiver<openlogi_ipc::ClientKind>,
}

/// Build the shared state and start the IPC server - everything safe before
/// arming: no permission prompt, no device open, no helper spawn. Binding
/// ahead of the watchers and prompts lets a dormant agent hear demand, and
/// keeps a first-run consent dialog from blackholing the GUI's connect.
pub(crate) async fn bootstrap(config: Config) -> Option<Core> {
    // The orchestrator is shared with the IPC server and mutated by the
    // select loop, so it lives behind an async mutex; locks are brief. The
    // hook facts are published by the select loop, which owns the hook.
    let observable = Arc::new(ObservableState::new(env!("CARGO_PKG_VERSION").to_string()));
    #[cfg(target_os = "macos")]
    seed_permission_facts(&observable);
    let initial_hotkey = config.app_settings.smooth_scroll_hotkey.clone();
    let initial_ring_hotkey = config.action_ring.shortcut.clone();
    let mut orch = Orchestrator::new(config, Arc::clone(&observable));
    let initial_smart_hotkeys = orch.active_smart_action_hotkeys();
    let telemetry_store = match openlogi_core::paths::data_dir() {
        Ok(dir) => HardwareTelemetryStore::open(dir.join(TELEMETRY_FILE_NAME)),
        Err(error) => {
            tracing::warn!(
                %error,
                "could not resolve data directory for hardware telemetry - keeping session counters in memory"
            );
            HardwareTelemetryStore::in_memory()
        }
    };
    orch.set_telemetry_store(telemetry_store);
    orch.enable_cold_start_sanitizer();
    let orchestrator = Arc::new(Mutex::new(orch));
    let shared = orchestrator.lock().await.shared();
    let inputs = InputServices::start(&shared)?;
    #[cfg(target_os = "windows")]
    {
        crate::hotkey_windows::spawn(
            inputs.trigger_tx.clone(),
            initial_hotkey,
            initial_ring_hotkey,
        );
        crate::hotkey_windows::set_smart_action_hotkeys(initial_smart_hotkeys);
        crate::resume_windows::set_trigger_sender(inputs.trigger_tx.clone());
    }
    #[cfg(not(target_os = "windows"))]
    let _ = (initial_hotkey, initial_ring_hotkey, initial_smart_hotkeys);
    {
        let lock_key_tx = inputs.trigger_tx.clone();
        openlogi_hook::set_lock_key_observer_sink(Some(Arc::new(move |key, engaged| {
            let _ = lock_key_tx.send(ActionRequest::OsLockKeyObserved { key, engaged });
        })));
    }
    let backlight_overlay = observable.backlight_overlay().clone();

    // Shared between the hook callback (which mirrors events into it) and
    // the IPC server (which the GUI polls); the GUI's first poll starts the
    // janitor that turns it back off.
    let event_monitor = Arc::new(EventMonitor::default());

    // Pairing runs in the agent (it owns device I/O); the GUI drives it over IPC.
    let pairing = Arc::new(pairing::PairingManager::new(
        shared.clone(),
        Arc::clone(&observable),
    ));

    let (server, demand) = spawn_ipc_server(
        Arc::clone(&orchestrator),
        &shared,
        Arc::clone(&observable),
        Arc::clone(&pairing),
        Arc::clone(&event_monitor),
        &inputs,
        backlight_overlay.clone(),
    );
    Some(Core {
        orchestrator,
        shared,
        observable,
        event_monitor,
        inputs,
        backlight_overlay,
        ring_haptics: server.ring_haptics.clone(),
        server,
        demand,
    })
}

fn spawn_ipc_server(
    orchestrator: Arc<Mutex<Orchestrator>>,
    shared: &SharedHandles,
    observable: Arc<ObservableState>,
    pairing: Arc<pairing::PairingManager>,
    event_monitor: Arc<EventMonitor>,
    inputs: &InputServices,
    backlight_overlay: BacklightOverlayManager,
) -> (
    AgentServer,
    tokio::sync::mpsc::UnboundedReceiver<openlogi_ipc::ClientKind>,
) {
    let (server, demand) = AgentServer::new(
        orchestrator,
        shared.clone(),
        observable,
        pairing,
        event_monitor,
        Arc::clone(&inputs.ring),
        inputs.dispatcher.clone(),
        inputs.trigger_tx.clone(),
        backlight_overlay,
    );
    tokio::spawn(server::run(server.clone()));
    (server, demand)
}

/// The input-action runtimes - pure in-process workers that touch no device
/// until an action is dispatched, so [`bootstrap`] may start them.
pub(crate) struct InputServices {
    pub(crate) ring: Arc<ActionRingManager>,
    pub(crate) trigger_tx: tokio::sync::mpsc::UnboundedSender<ActionRequest>,
    pub(crate) triggers: tokio::sync::mpsc::UnboundedReceiver<ActionRequest>,
    pub(crate) dispatcher: ActionDispatcher,
    action_runtime: ActionRuntime,
    pub(crate) scroll_input: ScrollInputHandle,
    scroll_runtime: ScrollRuntime,
}

impl InputServices {
    fn start(shared: &SharedHandles) -> Option<Self> {
        let ring = Arc::new(ActionRingManager::default());
        let (sender, triggers) = tokio::sync::mpsc::unbounded_channel();
        let trigger_tx = sender.clone();
        let action_runtime = match ActionRuntime::with_media_hold_to_seek(
            shared.dpi_cycle.clone(),
            shared.pointer_speeds(),
            shared.device_access(),
            sender,
            Arc::clone(&shared.media_hold_to_seek),
        ) {
            Ok(runtime) => runtime,
            Err(e) => {
                warn!(error = %e, "could not start button lifecycle worker - agent exiting");
                return None;
            }
        };
        let scroll_runtime = match ScrollRuntime::spawn(Arc::clone(&shared.scroll_preferences)) {
            Ok(runtime) => runtime,
            Err(e) => {
                warn!(error = %e, "could not start smooth-scroll worker - agent exiting");
                return None;
            }
        };
        let dispatcher = action_runtime.dispatcher();
        let scroll_input = scroll_runtime.input();
        Some(Self {
            ring,
            trigger_tx,
            triggers,
            dispatcher,
            action_runtime,
            scroll_input,
            scroll_runtime,
        })
    }

    pub(crate) fn shutdown(&mut self) {
        self.scroll_runtime.shutdown();
        self.action_runtime.shutdown();
    }
}

/// Graceful-shutdown handles for the firmware-owning HID++ managers.
pub(crate) struct HidppWatcherHandles {
    gesture: WatcherHandle,
    host_switch: WatcherHandle,
    keyboard: WatcherHandle,
    key_display: WatcherHandle,
    crown_touchpad: WatcherHandle,
    hidpp10: WatcherHandle,
}

impl HidppWatcherHandles {
    /// Stop all managers concurrently and confirm firmware teardown. The
    /// lifecycle retains this future and owns the terminal-exit deadline.
    pub(crate) async fn stop_and_wait(self) -> bool {
        let (gesture, host_switch, keyboard, key_display, crown_touchpad, hidpp10) = tokio::join!(
            self.gesture.stop_and_wait("gesture"),
            self.host_switch.stop_and_wait("host-switch"),
            self.keyboard.stop_and_wait("keyboard"),
            self.key_display.stop_and_wait("key-display"),
            self.crown_touchpad.stop_and_wait("crown-touchpad"),
            self.hidpp10.stop_and_wait("hidpp10"),
        );
        [
            gesture,
            host_switch,
            keyboard,
            key_display,
            crown_touchpad,
            hidpp10,
        ]
        .into_iter()
        .all(StopOutcome::is_stopped)
    }
}

/// Start the HID++ background sessions that do not need Accessibility.
pub(crate) fn spawn_hidpp_watchers(
    shared: &SharedHandles,
    inputs: &InputServices,
) -> HidppWatcherHandles {
    let gesture = watchers::gesture::spawn(
        &shared.capture_plans,
        shared.device_access(),
        GestureOutputs::new(
            inputs.dispatcher.clone(),
            inputs.scroll_input.clone(),
            shared.hook_maps.clone(),
        )
        .with_telemetry(shared.telemetry.clone()),
    );
    let host_switch = watchers::host_switch::spawn(
        &shared.host_switch_links,
        &shared.linked_host_switch,
        shared.channel_pool.clone(),
        shared.receiver_access.clone(),
        shared.channel_registry.clone(),
        shared.device_io.clone(),
    );
    let keyboard = watchers::keyboard::spawn(
        &shared.keyboard_specs,
        shared.keyboard_access(),
        inputs.dispatcher.clone(),
    );
    // Keypad LCD tiles go through the keyboard session's channel, like
    // Fn-lock: the keypad is the keyboard plane's device.
    let key_display =
        watchers::key_display::spawn(&shared.key_display_specs, shared.keyboard_access());
    let crown_touchpad = watchers::crown_touchpad::spawn(
        &shared.crown_touchpad_specs,
        shared.device_access(),
        inputs.trigger_tx.clone(),
    );
    let hidpp10 = watchers::hidpp10::spawn(
        &shared.hidpp10_specs,
        shared.device_access(),
        inputs.dispatcher.clone(),
        shared.hook_maps.clone(),
    );
    HidppWatcherHandles {
        gesture,
        host_switch,
        keyboard,
        key_display,
        crown_touchpad,
        hidpp10,
    }
}

/// One tagged event from the per-source state watchers.
///
/// Everything the lifecycle's select loop listens to is low-frequency by
/// contract - that is what makes the unbounded channels safe. The input hot
/// path (hook -> dispatcher -> inject) never passes through it; do not route a
/// high-rate source here.
pub(crate) enum WatcherEvent {
    Inventory(watchers::inventory::InventoryEvent),
    /// Camera activity flipped.
    Camera(bool),
    App(watchers::foreground_app::ForegroundUpdate),
    Pointer(openlogi_hook::PointerContext),
    /// The Accessibility grant flipped.
    Accessibility(bool),
    /// Where the agent stands with Input Monitoring changed.
    InputMonitoring(watchers::input_monitoring::InputMonitoring),
    /// macOS Secure Event Input turned on or off, or moved to another app.
    SecureInput(openlogi_ipc::SecureInput),
    /// A standalone light was read, or announced a change.
    Light(watchers::light::LightEvent),
    /// A watcher's channel closed (its thread died). Emitted once; the
    /// source then leaves the merge, so a dead watcher cannot busy-wake the
    /// loop.
    Lost(Watcher),
}

/// Which watcher a [`WatcherEvent::Lost`] names.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Watcher {
    Inventory,
    Camera,
    App,
    Pointer,
    Accessibility,
    InputMonitoring,
    SecureInput,
    Light,
}

/// Spawn the per-source state watchers at arming, merged into one tagged
/// stream.
pub(crate) fn spawn_state_watchers(
    shared: &SharedHandles,
) -> (
    impl Stream<Item = WatcherEvent> + Unpin + use<>,
    watchers::inventory::InventoryRefresh,
) {
    fn tagged<T: Send + 'static>(
        rx: tokio::sync::mpsc::UnboundedReceiver<T>,
        source: Watcher,
        tag: impl Fn(T) -> WatcherEvent + Send + 'static,
    ) -> stream::BoxStream<'static, WatcherEvent> {
        stream::unfold(rx, |mut rx| async move {
            rx.recv().await.map(|item| (item, rx))
        })
        .map(tag)
        .chain(stream::iter([WatcherEvent::Lost(source)]))
        .boxed()
    }
    /// The longest a privacy grant goes unread when macOS posts no
    /// notification for it. Every edit measured so far posts one, so this
    /// bounds a lost notification, not the status latency clients see.
    const GRANT_HEARTBEAT: Duration = Duration::from_secs(5);
    let inventory = watchers::inventory::spawn_with_hardware_and_quiescent(
        shared.hardware(),
        shared.channel_registry.clone(),
        Arc::clone(&shared.dfu_quiescent),
    );
    shared.publish_inventory_refresh(inventory.refresh.clone());
    let (light_events, lights) = tokio::sync::mpsc::unbounded_channel();
    // The stream owns the light watcher's handle: dropping the stream drops
    // the handle, which stops the watcher. It only listens, so nothing on a
    // light needs restoring when it stops.
    let light_watcher =
        watchers::light::spawn(shared.hardware(), &shared.watched_lights, light_events);
    let mut pointer = watchers::pointer::spawn();
    // Publish capability even when an unsupported source has no worker and
    // closes immediately. The orchestrator starts unknown, never guessing.
    pointer.mark_changed();
    let streams = stream::select_all([
        tagged(
            inventory.events,
            Watcher::Inventory,
            WatcherEvent::Inventory,
        ),
        tagged(
            watchers::camera::spawn(Duration::from_secs(1)),
            Watcher::Camera,
            WatcherEvent::Camera,
        ),
        tagged(
            watchers::foreground_app::spawn(),
            Watcher::App,
            WatcherEvent::App,
        ),
        stream::unfold(pointer, |mut rx| async move {
            rx.changed().await.ok()?;
            let context = rx.borrow_and_update().clone();
            Some((WatcherEvent::Pointer(context), rx))
        })
        .chain(stream::iter([WatcherEvent::Lost(Watcher::Pointer)]))
        .boxed(),
        tagged(
            watchers::accessibility::spawn(GRANT_HEARTBEAT),
            Watcher::Accessibility,
            WatcherEvent::Accessibility,
        ),
        tagged(
            watchers::input_monitoring::spawn(
                GRANT_HEARTBEAT,
                std::cfg_select! {
                    target_os = "macos" => { crate::input_monitoring::fresh_grant }
                    _ => { || None }
                },
            ),
            Watcher::InputMonitoring,
            WatcherEvent::InputMonitoring,
        ),
        tagged(
            watchers::secure_input::spawn(watchers::secure_input::PERIOD),
            Watcher::SecureInput,
            WatcherEvent::SecureInput,
        ),
        stream::unfold((lights, light_watcher), |(mut rx, watcher)| async move {
            let event = rx.recv().await?;
            Some((WatcherEvent::Light(event), (rx, watcher)))
        })
        .chain(stream::iter([WatcherEvent::Lost(Watcher::Light)]))
        .boxed(),
    ]);
    (streams, inventory.refresh)
}

/// Seed the permission facts with non-prompting reads, so a client that
/// connects before the watchers' first tick doesn't see a default. No hook is
/// installed this early - arming is what may install one.
#[cfg(target_os = "macos")]
fn seed_permission_facts(observable: &ObservableState) {
    observable.set_accessibility_and_hook(Hook::has_accessibility(), false);
    observable.set_input_monitoring_granted(openlogi_hid::permissions::has_access());
}
