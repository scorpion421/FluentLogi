//! Headless runtime state owned by the background agent.
//!
//! This is the agent-side counterpart to the GUI's `AppState` runtime half,
//! stripped of every UI-only concern (asset resolution, display names, the
//! DPI/SmartShift read caches, the carousel). It owns the shared `Arc`s the
//! CGEventTap hook and the HID++ gesture watcher read, and rebuilds them from a
//! [`Config`] plus the latest device inventory.
//!
//! Unlike the GUI, the agent never runs lazy DPI-capability discovery, so
//! [`DpiCycleState::capabilities`] stays `None` and presets cycle at their raw
//! (still valid) values - exactly the GUI's "window never opened" behaviour.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};

use openlogi_core::app::{ForegroundApp, SmoothVerdict};
use openlogi_core::binding::{
    Action, ActionRingIcon, Binding, ButtonId, GamingButtons, GamingLayout, GridKey, KeypadPage,
    ModeKey,
};
use openlogi_core::bindings::{bindings_on_page, button_bindings_for, oshook_gestures_for};
use openlogi_core::config::{
    AppSettings, Config, ConfigRevision, GKeyOwner, GamingKeyMode, LightSettings,
    MouseProfileTarget, PopupSignalContext, PopupTriggerKind, VerticalScrollSensitivity,
    canonical_device_key,
};
use openlogi_core::device::{
    BatteryInfo, BatteryStatus, Capabilities, ChangedOnLight, DeviceInventory, DeviceKind,
    LightCapabilities, LightState, ModelTransport, StandaloneDevice, prettify_codename,
};
use openlogi_core::device_order::{DeviceIdentity, DeviceStableId, PhysicalDeviceKey};
use openlogi_core::firmware::FirmwareTransportKind;
use openlogi_core::hid::{BacklightEffect, BacklightEffects};
use openlogi_hid::{
    BacklightChange, BacklightState, CaptureChannelSlot, ChannelPool, ChannelRegistry,
    DIRECT_DEVICE_INDEX, DeviceIoGate, DeviceRoute, DisableKeysMask, Dpi, DpiInfo,
    EasySwitchHosts, FnLockState, ForceSensingInfo, GamingWanted, HidppOperation, HostOs,
    PointerSpeed, ReportRate, ReportRateInfo, SidetoneLevel, SmartShiftStatus, WriteError,
    commands_for_light_settings, is_reserved_keyboard_control, key_display_for,
};
#[cfg(test)]
use openlogi_ipc::ChosenLight;
use openlogi_ipc::{InventoryHealth, LockKeyChange, NoticeKind, SavedConfig, StatusToastIcon};
use tokio::sync::watch;
use tracing::{debug, info, warn};

use crate::action_ring::{ActionRingSessionSpec, LiveRingStatusSnapshot};
use crate::capture_plan::{
    CapturePublication, PlanDevice, SharedCapturePlans, buttons_unlike_focus, hardware_remaps_for,
    hidpp_side_gesture_maps_for, plan_for_device, shift_bindings_for,
};
use crate::dfu_guard::{DfuQuiescentBusy, DfuQuiescentGuard, FirmwareDeviceTarget};
use crate::flow::{FlowController, InventoryDevice};
use crate::hardware::{
    DeviceAccess, DeviceOp, HardwareContext, KeptOsLayouts, VolatileMouseSettings, WriteOrder,
    show_precision_led, write_pointer_speed_with_wpid_in_background,
};
use crate::notices::LowBatteryWatch;
use crate::observable::ObservableState;
use crate::pointer_speed::{AppWrite, ReloadChange, SavedSpeed, SpeedMouse, SpeedWrite};
use crate::receiver_access::ReceiverAccess;
use crate::runtime::hook::{HookMaps, SharedHookMaps};
use crate::runtime::scroll::ScrollPreferences;
use crate::runtime::{PageTurn, PointerSelection};
use crate::watchers::host_switch::{HostSwitchLink, HostSwitchLinks, LinkedHostSwitch};
use crate::watchers::inventory::InventoryRefresh;
use crate::watchers::key_display::{KeyDisplaySpec, KeyFace, SharedKeyDisplaySpecs};
use crate::watchers::keyboard::{KeyboardSpec, SharedKeyboardSpecs};
use crate::watchers::light::{WatchedLight, WatchedLights};
use crate::{DpiCycleState, DpiCycles, PointerSpeeds};

mod devices;
mod lights;
mod settings;

pub use lights::{
    ConfigSource, LightWriteClaim, TakenLightChange, write_light, write_manual_light_power,
};
pub use settings::{ConfigReload, DeviceSettings, RoutedDevice, SettingError};

use devices::reapply_targets;
#[cfg(test)]
use devices::saved_speed;
use devices::{
    FollowerCookieState, FollowerCookieWrite, RECONNECT_REAPPLY_CONFIRM_RETRIES,
    VOLATILE_REAPPLY_CONFIRM_RETRIES, assignments_changed, build_devices, bump_settings_epoch,
    carry_lifecycle_budgets, changed_follower_cookies, changed_force_sensing,
    config_keeps_os_layout, configured_dpi, configured_dpi_for_app, configured_force_sensing,
    configured_report_rate, configured_smartshift_for_app, configured_wheel_mode,
    host_switch_links, is_hidpp_device, is_input_target_device, keeps_os_layout, main_wheel_divert,
    newly_kept_os_layouts, os_layout_appeared, pick_current, plan_disabled_keys_recovery,
    plan_reapply, published_inventories, reconnect_follower_cookies, same_device_lifecycle,
    settings_moved, stable_id, wheel_inverted,
};

/// Divertable `0x1b04` keyboard `Fn` control IDs eligible to trigger
/// cross-device `DuoLink` / `MX-Shift` (`0x0154` and `0x00c1`).
///
/// `0x00d1` is intentionally excluded because it is Easy-Switch Host 1
/// (`is_reserved_keyboard_control`).
pub const DUOLINK_FN_CIDS: [u16; 2] = [0x0154, 0x00c1];

/// Persisted SmartShift update staged when a button, shortcut, tray item, or
/// Actions Ring action toggles the wheel between free-spin and ratchet.
#[derive(Debug, Clone)]
pub struct PersistedSmartShiftTarget {
    /// Stable runtime identifier of the toggled mouse.
    pub stable: DeviceStableId,
    /// Probed hardware identity when online, used to resolve and adopt its key.
    pub identity: Option<DeviceIdentity>,
    /// Foreground application active when the toggle occurred, so an active
    /// `per_app_smartshift` override updates consistently.
    pub active_app: Option<String>,
    /// Normalized SmartShift entry ready for `config.toml`.
    pub smartshift: openlogi_core::config::SmartShift,
}

impl PersistedSmartShiftTarget {
    /// Apply this toggled SmartShift state into `config`, adopting the online
    /// route so subsequent sleeping/offline lookups resolve the same device.
    pub fn apply_to(&self, config: &mut Config) -> bool {
        let Some(key) = config.resolve_device_key(&self.stable, self.identity.as_ref()) else {
            return false;
        };
        let route_key = self.stable.route_key();
        if self.identity.is_some() && key.as_str() != route_key {
            config.adopt_route(&key, &route_key, None);
        }
        config.persist_toggled_smartshift(
            key.as_str(),
            &route_key,
            self.active_app.as_deref(),
            self.smartshift,
        );
        true
    }
}

/// The minimal per-device facts the agent needs: the config key (binding /
/// preset lookup), the HID++ route (DPI/SmartShift writes + capture target), and
/// the identity fields the canonical ordering keys on (so the no-selection
/// fallback agrees with the GUI carousel - see [`openlogi_core::device_order`]).
struct AgentDevice {
    config_key: String,
    model_key: String,
    route: Option<DeviceRoute>,
    slot: u8,
    serial: Option<String>,
    unit_id: [u8; 4],
    capabilities: Option<Capabilities>,
    /// HID++-reported device kind - identity only (capability decisions come
    /// from the feature table). Used to find the keyboard the key-capture
    /// watcher should target.
    kind: DeviceKind,
    light_capabilities: Option<LightCapabilities>,
    /// Live link state from the inventory snapshot. An offline->online
    /// transition is a reconnect - the device may have power-cycled, so its
    /// volatile settings need re-applying (#189).
    online: bool,
    /// [`PairedDevice::settings_revision`](openlogi_core::device::PairedDevice::settings_revision):
    /// it moves when the device reports a setting changed on it. Comparable
    /// only between snapshots of the same route.
    settings_revision: u64,
    /// The name the device reports over HID++, for its low-battery notice.
    codename: Option<String>,
    /// The device's latest battery reading, `None` when it has none.
    battery: Option<BatteryInfo>,
    /// Whether this paired slot speaks legacy register-based HID++ 1.0.
    hidpp10: bool,
    /// Wireless product ID (`WPID`), used for HID++ 1.0 register `0x63` DPI lookup tables.
    wpid: Option<u16>,
    /// Non-reserved divertable `0x1b04` CIDs discovered during the capability walk.
    divertable_cids: Vec<u16>,
    /// Whether this standalone entry is a pure USB-HID input classic (`RomMice` / `legacy-usb-hid`).
    is_legacy_usb_hid: bool,
}

impl AgentDevice {
    /// A reload may adopt the remembered route into a physical key without
    /// another inventory pass. Resolve against the supplied config, not the
    /// key cached when this inventory record was built.
    fn resolve_config_key(&self, config: &Config) -> Option<PhysicalDeviceKey> {
        let identity = DeviceIdentity::from_parts(self.serial.as_deref(), self.unit_id);
        config.resolve_device_key(&stable_id(self), self.online.then_some(&identity))
    }
}

/// Cheaply cloneable handles handed to hooks and background managers.
/// The orchestrator remains the sole producer for its watch-backed projections;
/// consumers receive only read capabilities through this type.
#[derive(Clone)]
pub struct SharedHandles {
    /// Backend identity, I/O gate, channel pool, and inventory source shared by
    /// every hardware-dependent agent service.
    hardware: HardwareContext,
    /// The OS-hook callback's single-action + gesture maps, behind one lock so a
    /// rebuild publishes both atomically (see [`HookMaps`]). Also read by the
    /// gesture watcher for thumb-wheel input and DPI-button actions/gestures.
    pub hook_maps: SharedHookMaps,
    /// Function-key remapper bindings (keycode+modifiers -> action). Not
    /// per-app-profile in M1 (spec non-goal), so a single shared map.
    pub keyboard_bindings: crate::runtime::hook::SharedKeyboardBindings,
    /// Live smooth-scroll and vertical sensitivity settings read without
    /// taking the orchestrator/config lock.
    pub scroll_preferences: Arc<ScrollPreferences>,
    pub dpi_cycle: Arc<RwLock<DpiCycles>>,
    /// Capture plans for online enabled devices, plus the latest route of
    /// every online physical device. A disabled device stays out of the plans
    /// so capture leaves it native, but its route remains for restoration.
    pub capture_plans: SharedCapturePlans,
    pub capture_channel: CaptureChannelSlot,
    /// Exact-route channels owned and published by the inventory enumerator.
    pub channel_registry: ChannelRegistry,
    /// Host-lifecycle gate shared by every producer of proactive device I/O.
    pub device_io: DeviceIoGate,
    /// Shared transport pool used by long-running host-switch sessions.
    pub channel_pool: ChannelPool,
    /// The keyboard key-capture watcher's targets + bindings: one per enabled
    /// keyboard-family device with bound keys, empty while none has any.
    pub keyboard_specs: SharedKeyboardSpecs,
    /// The keyboard capture sessions' open channel, reused by Fn-lock writes
    /// (the mouse-oriented [`Self::capture_channel`] points elsewhere). Last
    /// writer wins; a write uses it only when it matches the write's route.
    pub keyboard_channel: CaptureChannelSlot,
    /// What every online keypad's LCD keys should show; empty while no
    /// keypad with display keys is present.
    pub key_display_specs: SharedKeyDisplaySpecs,
    /// Incremented when a device reconnects or the system wakes, so capture
    /// sessions re-arm volatile HID++ control diversion even when route and
    /// online flags look unchanged.
    pub capture_rearm_generation: Arc<AtomicU64>,
    /// Receiver access shared by HID++ sessions and pairing. Pairing/host
    /// transitions are exclusive; capture sessions share under read leases.
    pub receiver_access: ReceiverAccess,
    /// Flow peers, edge detection, and device handoff. Dormant until the
    /// agent arms it.
    pub flow: FlowController,
    /// Per-transport turns for agent-owned HID requests. Shared by every
    /// device access built from these handles, so two slots of one receiver
    /// queue behind each other before either starts its response timeout.
    transport_turns: crate::hardware::TransportTurns,
    /// Keyboard -> pointing-device routes resolved from `config.toml`.
    pub host_switch_links: HostSwitchLinks,
    /// Moves a linked keyboard and its pointing devices together, for an
    /// Easy-Switch action fired on either.
    pub linked_host_switch: LinkedHostSwitch,
    /// The online lights to watch for changes made on the light itself.
    pub watched_lights: WatchedLights,
    /// Orders every path's Fn-lock writes per keyboard.
    fn_lock_order: WriteOrder,
    /// Orders the GUI's report-rate writes and the reconnect reapply's per
    /// mouse.
    report_rate_order: WriteOrder,
    /// Precision mode of the mice whose speed `0x2205` scales, and the order
    /// of every path's pointer-speed writes.
    pointer_speeds: Arc<PointerSpeeds>,
    /// Orders every path's press-force writes per force-sensing device.
    force_sensing_order: WriteOrder,
    /// Orders every path's hardware primary button swap writes per mouse.
    button_swap_order: WriteOrder,
    /// Orders every path's SmartShift writes per mouse.
    smartshift_order: WriteOrder,
    /// Known wireless product IDs (`WPID`) for active HID++ 1.0 routes so
    /// register `0x63` DPI reads/writes resolve their model table.
    hidpp10_wpids: Arc<RwLock<HashMap<DeviceRoute, u16>>>,
    /// Last known non-overridden hardware DPI per route, used to revert
    /// temporary `per_app_dpi` overrides when no global DPI is saved in config.
    baseline_dpi: Arc<RwLock<HashMap<DeviceRoute, Dpi>>>,
    /// Last known non-overridden hardware SmartShift per route, used to revert
    /// temporary `per_app_smartshift` overrides when no global mode is saved.
    baseline_smartshift: Arc<RwLock<HashMap<DeviceRoute, SmartShiftStatus>>>,
    /// Orders the GUI's sidetone writes per headset.
    sidetone_order: WriteOrder,
    /// Orders the GUI's backlight writes per keyboard.
    backlight_order: WriteOrder,
    /// Orders host renames per device.
    host_name_order: WriteOrder,
    /// Orders the Easy-Switch actions' channel switches per device, so a
    /// later request never lands before an earlier one.
    host_switch_order: WriteOrder,
    /// Orders the `ChangeHost` cookie writes per linked device.
    follower_cookie_order: WriteOrder,
    /// Saved policy and manual writes share intent identity, not retry order.
    disabled_keys_order: WriteOrder<Option<DisableKeysMask>>,
    /// The running inventory watcher's refresh handle, published at arming;
    /// `None` while no watcher runs.
    inventory_refresh: Arc<RwLock<Option<InventoryRefresh>>>,
    /// The `0x0003` unit ID of the one device these handles' device
    /// operations reach (see [`Self::reaching`]); `None` for the agent's own
    /// handles, which reach whichever device is on a route.
    reaching: Option<[u8; 4]>,
    /// Local hardware odometer and microswitch telemetry store.
    pub telemetry: crate::telemetry::HardwareTelemetryStore,
    /// Active Crown (`0x4600`) and Touchpad (`0x6501` / `0x6100`) runtime specs.
    pub crown_touchpad_specs: crate::watchers::crown_touchpad::SharedCrownTouchpadSpecs,
    /// Active legacy HID++ 1.0 notification capture specs (`0x00` / `0x01`).
    pub hidpp10_specs: crate::watchers::hidpp10::SharedHidpp10Specs,
    /// Live `app_settings.media_hold_to_seek` flag shared with the button runtime.
    pub media_hold_to_seek: Arc<AtomicBool>,
    /// Lock-free flag set while a hardware-signed firmware DFU session owns the
    /// HID++ bus, pausing background polling, Flow switches, and Smart Action
    /// hardware operations until [`DfuQuiescentGuard`] drops.
    pub dfu_quiescent: Arc<AtomicBool>,
}

impl SharedHandles {
    /// Whether a hardware-signed firmware DFU session currently holds exclusive
    /// quiescence over background HID++ I/O.
    #[must_use]
    pub fn is_dfu_quiescent(&self) -> bool {
        DfuQuiescentGuard::is_active(&self.dfu_quiescent)
    }

    /// Atomically acquire [`DfuQuiescentGuard`], rejecting concurrent DFU
    /// sessions while pausing background HID++ I/O until dropped.
    pub fn acquire_dfu_quiescent_guard(&self) -> Result<DfuQuiescentGuard, DfuQuiescentBusy> {
        DfuQuiescentGuard::try_acquire(Arc::clone(&self.dfu_quiescent))
    }

    /// The hardware context these handles were built on.
    #[must_use]
    pub fn hardware(&self) -> HardwareContext {
        self.hardware.clone()
    }

    /// Device access through the mouse/pointer capture channel - the
    /// registry-confirmed capture channel or the exact current inventory
    /// channel that every device write already resolves through.
    #[must_use]
    pub fn device_access(&self) -> DeviceAccess {
        self.access_through(&self.capture_channel)
    }

    /// Same, but through the keyboard capture channel - Fn-lock writes run on
    /// the keyboard's own capture session, not the mouse-oriented
    /// [`Self::capture_channel`].
    #[must_use]
    pub fn keyboard_access(&self) -> DeviceAccess {
        self.access_through(&self.keyboard_channel)
    }

    fn access_through(&self, channel: &CaptureChannelSlot) -> DeviceAccess {
        DeviceAccess {
            channel: channel.clone(),
            registry: self.channel_registry.clone(),
            receiver_access: self.receiver_access.clone(),
            device_io: self.device_io.clone(),
            transport_turns: self.transport_turns.clone(),
        }
    }

    /// These handles, with every device operation built through
    /// [`Self::device`] and [`Self::keyboard_device`] bound to the device
    /// that reports `unit` through HID++ `0x0003`, for a change asked for
    /// one device: a write confirms that device is still the one on the
    /// route before it writes, and refuses another one with
    /// [`WriteError::DeviceNotFound`] (see `DeviceOp::confirming`). An
    /// all-zero `unit`, which a device never probed has, names no device:
    /// the operations then reach whichever device is on the route.
    #[must_use]
    pub fn reaching(&self, unit: [u8; 4]) -> Self {
        Self {
            reaching: crate::hardware::known_unit(unit),
            ..self.clone()
        }
    }

    /// Bind a device operation to `route` through [`Self::device_access`].
    #[must_use]
    pub fn device(&self, route: &DeviceRoute) -> DeviceOp {
        self.device_access().op(route).confirming(self.reaching)
    }

    /// Bind a device operation to `route` through [`Self::keyboard_access`].
    #[must_use]
    pub fn keyboard_device(&self, route: &DeviceRoute) -> DeviceOp {
        self.keyboard_access().op(route).confirming(self.reaching)
    }

    /// Return the `0x8071` software control this session's lighting writes
    /// took to the firmware. The agent calls this once on a terminal exit,
    /// while inventory still publishes its channels. A handover or replacement
    /// skips it: the successor repaints on arrival, and its own exit hands
    /// control back.
    pub async fn release_rgb_control(&self) {
        crate::hardware::release_session_rgb_control(&self.device_access()).await;
    }

    /// Read the Fn-lock state of the keyboard at `route`, through the
    /// keyboard's own capture channel, as its writes go.
    pub async fn read_fn_lock(&self, route: &DeviceRoute) -> Result<FnLockState, WriteError> {
        self.keyboard_device(route)
            .run(HidppOperation::ReadFnLock, |c| async move {
                openlogi_hid::get_fn_lock_on(&c).await
            })
            .await
    }

    /// Read the backlight of the keyboard at `route`.
    pub async fn read_backlight(&self, route: &DeviceRoute) -> Result<BacklightState, WriteError> {
        self.device(route)
            .run(HidppOperation::ReadBacklight, |c| async move {
                openlogi_hid::get_backlight_on(&c).await
            })
            .await
    }

    /// Read the sidetone level of the headset at `route`.
    pub async fn read_sidetone(&self, route: &DeviceRoute) -> Result<SidetoneLevel, WriteError> {
        self.device(route)
            .run(HidppOperation::ReadSidetone, |c| async move {
                openlogi_hid::get_sidetone_on(&c).await
            })
            .await
    }

    /// Read the DPI and the DPI values of the mouse at `route`.
    pub async fn read_dpi(&self, route: &DeviceRoute) -> Result<DpiInfo, WriteError> {
        let hidpp10_wpid = self.hidpp10_wpid(route);
        let info = self
            .device(route)
            .run(HidppOperation::ReadDpiCapabilities, move |c| async move {
                if let Some(wpid) = hidpp10_wpid {
                    openlogi_hid::get_hidpp10_dpi_info_on(&c, wpid).await
                } else {
                    openlogi_hid::get_dpi_info_on(&c).await
                }
            })
            .await?;
        if let Ok(mut guard) = self.baseline_dpi.write() {
            guard.entry(route.clone()).or_insert(info.current);
        }
        Ok(info)
    }

    /// Read the solar charge buffer and ambient illumination (`0x4301`) on `route`.
    pub async fn read_solar_status(
        &self,
        route: &DeviceRoute,
    ) -> Result<openlogi_hid::SolarDashboardStatus, WriteError> {
        self.keyboard_device(route)
            .run(HidppOperation::ReadSolarDashboard, |c| async move {
                openlogi_hid::get_solar_status_on(&c).await
            })
            .await
    }

    /// Trigger an on-demand ambient illumination measurement (`0x4301`) on `route`.
    pub async fn trigger_solar_light_check(
        &self,
        route: &DeviceRoute,
    ) -> Result<openlogi_hid::SolarDashboardStatus, WriteError> {
        self.keyboard_device(route)
            .run(HidppOperation::TriggerSolarLightCheck, |c| async move {
                openlogi_hid::trigger_solar_light_check_on(&c).await
            })
            .await
    }

    /// Read hardware left/right primary button swap (`0x2005`, `0x2001`, or HID++ 1.0 `0x01`) on `route`.
    pub async fn read_button_swap(&self, route: &DeviceRoute) -> Result<bool, WriteError> {
        self.device(route)
            .run(HidppOperation::ReadButtonSwap, |c| async move {
                openlogi_hid::get_button_swap_on(&c).await
            })
            .await
    }

    /// Read the live `0x4531 MultiPlatform` OS-layout state of the keyboard at `route`.
    pub async fn read_os_layout(
        &self,
        route: &DeviceRoute,
    ) -> Result<openlogi_core::hid::OsLayoutState, WriteError> {
        let host = openlogi_hid::HostOs::current()
            .ok_or(WriteError::FeatureUnsupported { feature_hex: 0x4531 })?;
        self.keyboard_device(route)
            .run(HidppOperation::ReadOsLayout, move |c| async move {
                openlogi_hid::read_os_layout_on(&c, host).await
            })
            .await
    }

    /// Switch the keyboard at `route` (`0x4531 MultiPlatform`) to match the host OS
    /// and return the read-back [`openlogi_core::hid::OsLayoutState`].
    pub async fn sync_os_layout_to_host(
        &self,
        route: &DeviceRoute,
    ) -> Result<openlogi_core::hid::OsLayoutState, WriteError> {
        let host = openlogi_hid::HostOs::current()
            .ok_or(WriteError::FeatureUnsupported { feature_hex: 0x4531 })?;
        self.keyboard_device(route)
            .run(HidppOperation::WriteOsLayout, move |c| async move {
                openlogi_hid::sync_os_layout_on(&c, host).await
            })
            .await
    }

    /// Write hardware left/right primary button swap (`0x2005`, `0x2001`, or HID++ 1.0 `0x01`) on `route`.
    pub async fn set_button_swap(
        &self,
        route: &DeviceRoute,
        swapped: bool,
    ) -> Result<bool, WriteError> {
        let ticket = self.button_swap_order.request(route);
        self.device(route)
            .run_in_turn(
                HidppOperation::WriteButtonSwap,
                &ticket,
                |c| async move { openlogi_hid::set_button_swap_on(&c, swapped).await },
                |_| async {
                    Err(WriteError::WriteSuperseded {
                        operation: HidppOperation::WriteButtonSwap,
                    })
                },
            )
            .await
    }

    fn hidpp10_wpid(&self, route: &DeviceRoute) -> Option<u16> {
        self.hidpp10_wpids
            .read()
            .ok()
            .and_then(|map| map.get(route).copied())
    }

    fn set_hidpp10_wpids(&self, wpids: HashMap<DeviceRoute, u16>) {
        write_value(&self.hidpp10_wpids, wpids, "hidpp10_wpids");
    }

    /// Read the SmartShift wheel of the mouse at `route`.
    pub async fn read_smartshift(
        &self,
        route: &DeviceRoute,
    ) -> Result<SmartShiftStatus, WriteError> {
        let status = self
            .device(route)
            .run(HidppOperation::ReadSmartShift, |c| async move {
                openlogi_hid::get_smartshift_status_on(&c).await
            })
            .await?;
        if let Ok(mut guard) = self.baseline_smartshift.write() {
            guard.entry(route.clone()).or_insert(status);
        }
        Ok(status)
    }

    /// Write `fn_lock` to the keyboard at `route` and return its echo. When a
    /// newer Fn-lock write for the keyboard is requested before this one gets
    /// its turn, this one writes nothing and answers
    /// [`WriteError::WriteSuperseded`], so its caller saves nothing: the
    /// newer write decides the state. Waiting for the turn does not count
    /// against the write's deadline.
    pub async fn set_fn_lock(
        &self,
        route: &DeviceRoute,
        fn_lock: bool,
    ) -> Result<FnLockState, WriteError> {
        let ticket = self.fn_lock_order.request(route);
        self.keyboard_device(route)
            .run_in_turn(
                HidppOperation::WriteFnLock,
                &ticket,
                |c| async move { openlogi_hid::set_fn_lock_on(&c, fn_lock).await },
                |_| async {
                    Err(WriteError::WriteSuperseded {
                        operation: HidppOperation::WriteFnLock,
                    })
                },
            )
            .await
    }

    /// Write `rate` to the mouse at `route` and return what it reads back.
    /// When a newer report-rate write for the mouse is requested before this
    /// one gets its turn, this one reads the mouse instead of writing a rate
    /// that is about to be replaced. A reconnect reapply numbers its write
    /// when it is scheduled, so it never lands over a pick made after that,
    /// and a pick queued behind a reapply still gets the whole deadline once
    /// its turn comes.
    pub async fn set_report_rate(
        &self,
        route: &DeviceRoute,
        rate: ReportRate,
    ) -> Result<ReportRateInfo, WriteError> {
        let ticket = self.report_rate_order.request(route);
        self.device(route)
            .run_in_turn(
                HidppOperation::WriteReportRate,
                &ticket,
                |c| async move { openlogi_hid::set_report_rate_on(&c, rate).await },
                |c| async move { openlogi_hid::get_report_rate_info_on(&c).await },
            )
            .await
    }

    /// The precision-mode state the action runtime toggles.
    #[must_use]
    pub fn pointer_speeds(&self) -> Arc<PointerSpeeds> {
        Arc::clone(&self.pointer_speeds)
    }

    /// Read the current `0x2205` pointer speed of the scaled mouse at `route`.
    pub async fn read_pointer_speed(&self, route: &DeviceRoute) -> Result<PointerSpeed, WriteError> {
        self.device(route)
            .run(HidppOperation::ReadPointerScaling, |c| async move {
                openlogi_hid::get_pointer_speed_on(&c).await
            })
            .await
    }

    /// Write `speed` to the mouse at `route` and return what it reads back.
    /// The write ends the mouse's precision mode, so the pointer moves at the
    /// speed the settings app shows, and darkens the DPI LED when the
    /// precision speed ends with it. It is ordered with the precision button
    /// and the reconnect reapply as [`Self::set_report_rate`] is ordered:
    /// a write superseded before its turn reads the mouse instead.
    pub async fn set_pointer_speed(
        &self,
        route: &DeviceRoute,
        speed: PointerSpeed,
    ) -> Result<PointerSpeed, WriteError> {
        let AppWrite { ticket, restore } = self
            .pointer_speeds
            .app_write(route, SavedSpeed::Scaled(Some(speed)));
        let speeds = Arc::clone(&self.pointer_speeds);
        self.device(route)
            .run_in_turn(
                HidppOperation::WritePointerScaling,
                &ticket,
                |c| async move {
                    let started = tokio::time::Instant::now();
                    let applied = openlogi_hid::set_pointer_speed_on(&c, speed).await?;
                    if let Some(restore) = restore {
                        show_precision_led(&c, false, started).await;
                        speeds.restored(&restore);
                    }
                    Ok(applied)
                },
                |c| async move { openlogi_hid::get_pointer_speed_on(&c).await },
            )
            .await
    }

    /// Write `force` to the force-sensing button of the device at `route`
    /// and return what it reads back. When a newer press-force write for the
    /// device is requested before this one gets its turn, this one reads the
    /// device instead of writing a force that is about to be replaced; its
    /// `Ok` then carries the device's force, which need not be `force`.
    /// Waiting for the turn does not count against the write's deadline.
    pub async fn set_force_sensing(
        &self,
        route: &DeviceRoute,
        force: u16,
    ) -> Result<ForceSensingInfo, WriteError> {
        let ticket = self.force_sensing_order.request(route);
        self.device(route)
            .run_in_turn(
                HidppOperation::WriteForceSensing,
                &ticket,
                |c| async move { openlogi_hid::set_force_sensing_on(&c, force).await },
                |c| async move { openlogi_hid::get_force_sensing_on(&c).await },
            )
            .await
    }

    /// Write `level` to the headset at `route` and return the level it
    /// confirms. When a newer sidetone write for the headset is requested
    /// before this one gets its turn, this one reads the headset instead of
    /// writing a level that is about to be replaced.
    pub async fn set_sidetone(
        &self,
        route: &DeviceRoute,
        level: SidetoneLevel,
    ) -> Result<SidetoneLevel, WriteError> {
        let ticket = self.sidetone_order.request(route);
        self.device(route)
            .run_in_turn(
                HidppOperation::WriteSidetone,
                &ticket,
                |c| async move { openlogi_hid::set_sidetone_on(&c, level).await },
                |c| async move { openlogi_hid::get_sidetone_on(&c).await },
            )
            .await
    }

    /// Write `dpi` to the mouse at `route`. On a DPI mouse the write ends
    /// precision mode, so the pointer moves at the DPI the settings app
    /// shows, and darkens the DPI LED when the precision speed ends with it.
    /// It is ordered with the precision button, the DPI preset actions and
    /// the reconnect reapply. A write superseded before its turn writes
    /// nothing and answers [`WriteError::WriteSuperseded`], so its caller
    /// saves nothing: the newer write decides the DPI.
    pub async fn set_dpi(&self, route: &DeviceRoute, dpi: Dpi) -> Result<(), WriteError> {
        let AppWrite { ticket, restore } = self
            .pointer_speeds
            .app_write(route, SavedSpeed::Dpi(Some(dpi)));
        // A DPI shift returns here, not to the last preset picked. Recorded
        // when the write is requested, as a preset pick is, so a pick made
        // while this write runs is not overwritten when it finishes.
        if let Ok(mut cycles) = self.dpi_cycle.write() {
            cycles.reapplied_at(route, dpi);
        }
        let speeds = Arc::clone(&self.pointer_speeds);
        let hidpp10_wpid = self.hidpp10_wpid(route);
        let result = self
            .device(route)
            .run_in_turn(
                HidppOperation::WriteDpi,
                &ticket,
                move |c| async move {
                    let started = tokio::time::Instant::now();
                    if let Some(wpid) = hidpp10_wpid {
                        openlogi_hid::set_hidpp10_dpi_on(&c, wpid, dpi).await?;
                    } else {
                        openlogi_hid::set_dpi_on(&c, dpi).await?;
                    }
                    if let Some(restore) = restore {
                        if hidpp10_wpid.is_none() {
                            show_precision_led(&c, false, started).await;
                        }
                        speeds.restored(&restore);
                    }
                    Ok(())
                },
                |_| async {
                    Err(WriteError::WriteSuperseded {
                        operation: HidppOperation::WriteDpi,
                    })
                },
            )
            .await;
        // A rejected write leaves the mouse where it was, and a superseded
        // one where the newer write puts it, which only a reading of it can
        // tell.
        if result.is_ok()
            && let Ok(mut guard) = self.baseline_dpi.write()
        {
            guard.insert(route.clone(), dpi);
        }
        if result.is_err()
            && let Ok(mut cycles) = self.dpi_cycle.write()
        {
            cycles.rejected_at(route, dpi);
        }
        result
    }

    /// Write `status` to the SmartShift wheel of the mouse at `route`.
    pub async fn set_smartshift(
        &self,
        route: &DeviceRoute,
        status: SmartShiftStatus,
    ) -> Result<(), WriteError> {
        let ticket = self.smartshift_order.request(route);
        let result = self
            .device(route)
            .run_in_turn(
                HidppOperation::WriteSmartShift,
                &ticket,
                |c| async move { openlogi_hid::set_smartshift_on(&c, status).await },
                |_| async {
                    Err(WriteError::WriteSuperseded {
                        operation: HidppOperation::WriteSmartShift,
                    })
                },
            )
            .await;
        if result.is_ok()
            && let Ok(mut guard) = self.baseline_smartshift.write()
        {
            guard.insert(route.clone(), status);
        }
        result
    }

    /// Toggle SmartShift on the mouse at `route` in strict request order,
    /// reserving the request sequence number synchronously and resolving to
    /// `(seq, Result<SmartShiftStatus, WriteError>)`.
    pub fn toggle_smartshift(
        &self,
        route: &DeviceRoute,
    ) -> impl std::future::Future<Output = (u64, Result<SmartShiftStatus, WriteError>)>
    + Send
    + 'static
    + use<> {
        let ticket = self.smartshift_order.request(route);
        let seq = self.smartshift_order.requested(route);
        let device = self.device(route);
        let baseline = Arc::clone(&self.baseline_smartshift);
        let route_key = route.clone();
        async move {
            let result = device
                .run_in_order(
                    HidppOperation::WriteSmartShift,
                    ticket,
                    move |c| async move { openlogi_hid::toggle_smartshift_status_on(&c).await },
                )
                .await;
            if let Ok(status) = result
                && let Ok(mut guard) = baseline.write()
            {
                guard.insert(route_key, status);
            }
            (seq, result)
        }
    }

    /// Whether `seq` is still the latest SmartShift intent requested on `route`.
    #[must_use]
    pub fn is_latest_smartshift_request(&self, route: &DeviceRoute, seq: u64) -> bool {
        self.smartshift_order.requested(route) == seq
    }

    /// Apply `change` to the backlight of the keyboard at `route` and return
    /// what it reads back. Every change is applied, one at a time in request
    /// order: each rewrites the whole configuration it read, so two that
    /// overlapped would undo one another, and a newer change to another
    /// control does not make an older one moot. Waiting for the earlier
    /// changes does not count against the write's deadline. Reserves its
    /// place before returning, so an owned task cannot reorder admission by
    /// polling a later request first.
    pub fn set_backlight(
        &self,
        route: &DeviceRoute,
        change: BacklightChange,
    ) -> impl Future<Output = Result<BacklightState, WriteError>> + Send + 'static + use<> {
        let ticket = self.backlight_order.request(route);
        let device = self.device(route);
        async move {
            device
                .run_in_order(
                    HidppOperation::WriteBacklight,
                    ticket,
                    move |c| async move { openlogi_hid::update_backlight_on(&c, change).await },
                )
                .await
        }
    }

    /// Name the computer on Easy-Switch `slot` of the device at `route` and
    /// return the slots it reads back. Renames run one at a time in request
    /// order, so the name asked for last is the one the device keeps.
    /// Waiting for the earlier renames does not count against the write's
    /// deadline.
    pub async fn rename_easy_switch_host(
        &self,
        route: &DeviceRoute,
        slot: u8,
        name: String,
    ) -> Result<EasySwitchHosts, WriteError> {
        let ticket = self.host_name_order.request(route);
        self.device(route)
            .run_in_order(HidppOperation::RenameHost, ticket, move |c| async move {
                openlogi_hid::rename_easy_switch_host_on(&c, slot, &name).await
            })
            .await
    }

    /// Replace disabled keys, retaining priority over old reconnect attempts
    /// until config acknowledges the confirmed choice. Failed/cancelled RPCs
    /// release only their own pending intent.
    pub async fn set_disable_keys(
        &self,
        route: &DeviceRoute,
        desired: DisableKeysMask,
    ) -> Result<openlogi_hid::DisableKeysState, WriteError> {
        let refresh = Arc::clone(&self.inventory_refresh);
        let pending = self
            .disabled_keys_order
            .begin(route, Some(desired))
            .on_abandoned(move || {
                let refresh = refresh.read().unwrap_or_else(PoisonError::into_inner);
                if let Some(refresh) = refresh.as_ref() {
                    refresh.request_settings_confirmation();
                }
            });
        crate::hardware::write_manual_disable_keys(self.keyboard_device(route), pending, desired)?
            .wait()
            .await
    }

    /// Read after previously admitted Disable Keys workers finish, including
    /// background policy writes queued by config reload. This does not create
    /// a new user intent or block independent routes/settings.
    pub async fn read_disable_keys(
        &self,
        route: &DeviceRoute,
    ) -> Result<openlogi_hid::DisableKeysState, WriteError> {
        let reservation = self.disabled_keys_order.reserve(route);
        reservation.wait().await;
        self.keyboard_device(route)
            .run(HidppOperation::ReadDisableKeys, |channel| async move {
                openlogi_hid::get_disable_keys_on(&channel).await
            })
            .await
    }

    fn reapply_disabled_keys(&self, route: &DeviceRoute) -> Option<std::thread::JoinHandle<()>> {
        let (desired, ticket) = self.disabled_keys_order.policy(route)?;
        crate::hardware::write_disabled_keys_in_background(
            self.keyboard_device(route),
            ticket,
            desired?,
        )
    }

    /// Hand requests to the inventory watcher started at arming.
    pub fn publish_inventory_refresh(&self, refresh: InventoryRefresh) {
        write_value(&self.inventory_refresh, Some(refresh), "inventory refresh");
    }

    /// Have the inventory watcher rescan receivers after a pairing-table
    /// change. Nothing is scanning while the agent is unarmed, and arming
    /// starts with a full scan, so there is then nothing to ask.
    pub fn request_receiver_rescan(&self) {
        let Ok(refresh) = self.inventory_refresh.read() else {
            warn!("inventory refresh handle poisoned - receiver rescan skipped");
            return;
        };
        if let Some(refresh) = refresh.as_ref() {
            refresh.request_receiver_rescan();
        }
    }

    /// Drop open HID++ handles for a direct `(vendor_id, product_id)` device
    /// across capture slots and the inventory watcher before OS Bluetooth unpair.
    pub async fn close_direct_device(&self, vendor_id: u16, product_id: u16) {
        let target = DeviceRoute::Direct {
            vendor_id,
            product_id,
        };
        for slot in [&self.capture_channel, &self.keyboard_channel] {
            if let Ok(mut guard) = slot.write()
                && guard
                    .as_ref()
                    .is_some_and(|channel| channel.matches(&target))
            {
                *guard = None;
            }
        }
        let refresh = self
            .inventory_refresh
            .read()
            .ok()
            .and_then(|guard| guard.clone());
        if let Some(refresh) = refresh {
            refresh.close_direct_device(vendor_id, product_id).await;
        }
    }

    /// [`Self::set_fn_lock`] without waiting, for the config-reload and
    /// reconnect paths; the outcome is logged.
    fn write_fn_lock_in_background(&self, route: &DeviceRoute, fn_lock: bool) {
        crate::hardware::write_fn_lock_in_background(
            self.keyboard_device(route),
            self.fn_lock_order.request(route),
            fn_lock,
        );
    }

    /// [`Self::set_force_sensing`] without waiting, for the config-reload and
    /// reconnect paths; the outcome is logged.
    fn write_force_sensing_in_background(&self, route: &DeviceRoute, force: u16) {
        crate::hardware::write_force_sensing_in_background(
            self.device(route),
            self.force_sensing_order.request(route),
            force,
        );
    }

    /// [`Self::set_button_swap`] without waiting, for the config-reload and
    /// reconnect paths; the outcome is logged.
    fn write_button_swap_in_background(&self, route: &DeviceRoute, swapped: bool) {
        crate::hardware::write_button_swap_in_background(
            self.device(route),
            self.button_swap_order.request(route),
            swapped,
        );
    }

    fn baseline_dpi_for(&self, route: &DeviceRoute) -> Option<Dpi> {
        self.baseline_dpi
            .read()
            .ok()
            .and_then(|map| map.get(route).copied())
    }

    fn has_baseline_dpi(&self, route: &DeviceRoute) -> bool {
        self.baseline_dpi
            .read()
            .is_ok_and(|map| map.contains_key(route))
    }

    /// Queue a serialized background SmartShift write (or baseline revert when
    /// `target` is `None`), optionally snapshotting the pre-override hardware
    /// SmartShift state first when no global config value exists.
    fn write_app_smartshift_in_background(
        &self,
        route: &DeviceRoute,
        target: Option<SmartShiftStatus>,
        capture_baseline: bool,
    ) {
        let ticket = self.smartshift_order.request(route);
        let baseline = Arc::clone(&self.baseline_smartshift);
        let route_key = route.clone();
        let op = self.device(route);
        std::thread::spawn(move || {
            let Ok(rt) = openlogi_core::worker::runtime() else {
                return;
            };
            rt.block_on(async move {
                let _ = op
                    .run_in_turn(
                        HidppOperation::WriteSmartShift,
                        &ticket,
                        move |channel| async move {
                            if capture_baseline {
                                let missing = baseline
                                    .read()
                                    .is_ok_and(|map| !map.contains_key(&route_key));
                                if missing
                                    && let Ok(current) =
                                        openlogi_hid::get_smartshift_status_on(&channel).await
                                    && let Ok(mut map) = baseline.write()
                                {
                                    map.entry(route_key.clone()).or_insert(current);
                                }
                            }
                            let resolved = target.or_else(|| {
                                baseline
                                    .read()
                                    .ok()
                                    .and_then(|map| map.get(&route_key).copied())
                            });
                            if let Some(status) = resolved {
                                openlogi_hid::set_smartshift_on(&channel, status).await?;
                            }
                            Ok(())
                        },
                        |_| async {
                            Err(WriteError::WriteSuperseded {
                                operation: HidppOperation::WriteSmartShift,
                            })
                        },
                    )
                    .await;
            });
        });
    }
}

/// Hardware speed domain targeted by [`InteractiveDpiContext`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InteractiveSpeedKind {
    /// Optical sensor DPI (`0x2201` / `0x2202` / HID++ 1.0 `0x63`).
    Dpi {
        /// Configured DPI presets (`[0]` = Speed 1, `[1]` = Speed 2 when present).
        presets: Vec<Dpi>,
    },
    /// `0x2205` pointer-motion scaling (`0..=100%` slider percentage).
    PointerSpeed {
        /// Optional two-slot pointer speed presets (`Speed 1`, `Speed 2`).
        presets: Option<[PointerSpeed; 2]>,
        /// Effective configured `PointerSpeed` for the active app or device, if any.
        configured: Option<PointerSpeed>,
    },
}

/// Resolved target mouse snapshot for [`Action::InteractiveDpiControl`].
#[derive(Clone, Debug)]
pub struct InteractiveDpiContext {
    /// Target device config key.
    pub device_key: String,
    /// Active HID++ route for the mouse.
    pub route: DeviceRoute,
    /// Stable route key used by per-link overrides in `config.toml`.
    pub route_key: String,
    /// Effective mouse application profile ID (`self.mouse_context().0`), when any.
    pub active_app: Option<String>,
    /// Human-readable device display name for the scrub HUD.
    pub device_name: String,
    /// Configured DPI presets (`[0]` = Speed 1, `[1]` = Speed 2 when present).
    pub presets: Vec<Dpi>,
    /// Hardware speed domain (`Dpi` vs `0x2205` `PointerSpeed`).
    pub kind: InteractiveSpeedKind,
    /// Last active slot (`0` or `1`) selected during this session, when any.
    pub remembered_slot: Option<u8>,
    /// Configured UI language override.
    pub language: Option<String>,
}

/// Owns the config + device selection and keeps [`SharedHandles`] in sync.
pub struct Orchestrator {
    config: Config,
    devices: Vec<AgentDevice>,
    current: usize,
    current_app: Option<String>,
    pointer_context: openlogi_hook::PointerContext,
    /// The latest inventory snapshot, kept so the IPC server can answer the
    /// GUI's `inventory()` polls without re-enumerating (the agent owns all
    /// device I/O). The enum keeps "nothing checked yet" and "enumeration
    /// broken" distinct from "checked and empty" - the IPC `status` reports
    /// the distinction (as [`InventoryHealth`]) so the GUI can tell them
    /// apart.
    inventory: InventoryState,
    /// What the next inventory refresh forces after a reset no snapshot can
    /// show; every refresh drains it, and nothing else does.
    forced_reapply: ForcedReapply,
    /// Rearm epochs belong to exact routes. Discovery or wake on one link
    /// must not retire a still-running capture on another link.
    capture_route_generations: HashMap<DeviceRoute, u64>,
    /// Each keypad route's LCD panel epoch, advanced with every re-apply of
    /// its volatile settings: the images live in device RAM like them, and a
    /// reconnect the snapshot cannot show (a `0x1d4b` broadcast, a replaced
    /// channel) re-applies settings without moving any capture epoch.
    panel_generations: HashMap<DeviceRoute, u64>,
    /// The last panel epoch handed out.
    panel_epoch: u64,
    /// Physical identities of devices first sighted (or targeted after wake)
    /// recently, with remaining confirming re-apply budget: the first write can
    /// race the device's own boot or reconnect and be lost.
    reapply_followup: BTreeMap<DeviceStableId, u8>,
    /// Physical identities of keyboards whose failed or cancelled manual
    /// Disable Keys request needs bounded recovery. This plan excludes volatile
    /// settings that are unrelated to the manual request.
    disabled_keys_recovery: BTreeMap<DeviceStableId, u8>,
    /// Agent-owned settings changes on each route, added to the published
    /// [`PairedDevice::settings_revision`](openlogi_core::device::PairedDevice::settings_revision).
    /// Disable Keys recovery and backlight writes can change the keyboard,
    /// and a DPI action the mouse, without a firmware broadcast, so clients
    /// need this move to read again.
    settings_epochs: Vec<(DeviceRoute, u64)>,
    /// Last successful aggregate camera-use sample. `None` means the macOS
    /// watcher has not produced its first usable observation yet.
    camera_active: Option<bool>,
    /// Transient manual power choices for camera-linked lights. A camera-use
    /// transition clears them; they are never written to the config.
    manual_light_overrides: BTreeMap<String, bool>,
    /// What each light reached over HID++ last read back, by config key,
    /// with the route it was read on.
    light_states: BTreeMap<String, (DeviceRoute, LightState)>,
    /// Settings changed on each light itself that the config does not hold
    /// yet, by config key. They stand in for the saved values until a save
    /// or a GUI write of that control replaces them.
    lights_changed_on_light: BTreeMap<String, ChangedOnLight>,
    /// The changes made on lights that GUI writes in flight took, by claim
    /// ([`LightWriteClaim`]). A reload replaces them as it replaces the
    /// changes above, and a failed write puts back what is left. A write
    /// whose RPC is cancelled before it settles leaves its claim here; it is
    /// never put back.
    light_writes: BTreeMap<u64, TakenLightChange>,
    /// The number of the next [`LightWriteClaim`].
    next_light_write: u64,
    /// The keyboards whose "keep OS layout" is in effect, shared with the
    /// layout writes queued for them so a write withdraws itself once a
    /// reload turns the setting off or disables the device.
    kept_os_layouts: Arc<KeptOsLayouts>,
    /// The cookie clears that wait for their linked device to be online, and
    /// the last cookie byte seen for each keyboard. Shared with the cookie
    /// writes, which return a clear that does not finish.
    follower_cookies: Arc<Mutex<FollowerCookieState>>,
    /// Each keypad's current binding page, by config key - runtime state the
    /// page actions move and nothing persists: a fresh agent starts every
    /// keypad on page 1. Read through [`Self::keypad_page`], which clamps a
    /// page the config has since removed.
    keypad_pages: BTreeMap<String, KeypadPage>,
    /// Whether the OS mouse hook is currently installed. Back/Forward gesture
    /// motion comes from HID++, but diversion is published only while the
    /// broader mouse-remapping path is available so losing the hook leaves the
    /// side buttons native.
    os_mouse_hook_available: bool,
    /// Emergency panic safe mode: suppresses all OS-hook, mouse-capture, and
    /// keyboard-capture diversion until the user explicitly resumes remaps.
    panic_safe_mode: bool,
    /// Whether first-seen online HID++ routes must complete an orphaned-diversion
    /// sweep strictly before capture plans and volatile settings are published.
    /// Enabled by the production agent lifecycle; left off in synchronous tests.
    cold_start_sanitizer_enabled: bool,
    /// Online routes that have already completed the cold-start orphaned
    /// diversion sanitizer pass during this session.
    sanitized_routes: HashSet<DeviceRoute>,
    /// Online routes whose cold-start sanitizer pass is currently in flight;
    /// capture plans, keyboard specs, host-switch links, and volatile wheel
    /// writes stand down on these routes until [`Self::complete_cold_start_sanitize`]
    /// marks them ready.
    sanitizing_routes: HashSet<DeviceRoute>,
    /// Newly discovered routes awaiting cold-start sanitizer task dispatch by
    /// the lifecycle loop.
    pending_sanitize_routes: Vec<DeviceRoute>,
    #[cfg(test)]
    published_scroll_inversion: std::sync::atomic::AtomicBool,
    #[cfg(test)]
    published_scroll_hook_passthrough: std::sync::atomic::AtomicBool,
    /// Private producer halves for the read-only runtime projections in
    /// `shared`, keeping the orchestrator's single-writer contract structural.
    capture_plans_tx: watch::Sender<Arc<CapturePublication>>,
    keyboard_specs_tx: watch::Sender<Arc<Vec<KeyboardSpec>>>,
    key_display_specs_tx: watch::Sender<Arc<Vec<KeyDisplaySpec>>>,
    host_switch_links_tx: watch::Sender<Arc<Vec<HostSwitchLink>>>,
    watched_lights_tx: watch::Sender<Arc<Vec<WatchedLight>>>,
    crown_touchpad_specs_tx:
        watch::Sender<Arc<Vec<crate::watchers::crown_touchpad::CrownTouchpadSpec>>>,
    hidpp10_specs_tx: watch::Sender<Arc<Vec<crate::watchers::hidpp10::Hidpp10Spec>>>,
    shared: SharedHandles,
    /// The state the GUI observes. Every mutator below that changes one of its
    /// facts republishes here, so the cell cannot go stale behind a new code
    /// path - see [`ObservableState`].
    observable: Arc<ObservableState>,
    /// Which devices' low batteries have been announced.
    low_battery: LowBatteryWatch,
    /// Buttonless foreground-application lifecycle trigger tracker.
    app_triggers: crate::app_triggers::AppTriggerTracker,
    /// Last foreground app ID evaluated by `app_triggers`.
    last_trigger_app: Option<String>,
    /// Per-device, per-app active `0x4600 Crown` rotary tool index (`(device_key, matched_app_profile)`).
    crown_tool_indices: HashMap<(String, Option<String>), usize>,
    /// Per-device `0x4600 Crown` capacitive touch contact state.
    crown_touching: HashMap<String, bool>,
    /// Double-press confirmation guard for destructive session/power actions (`SignOut`, `ShutDown`).
    armed_power_action: Option<(Action, std::time::Instant)>,
    /// Legacy (`HID++ 1.0` / standalone `UsbHidOnly`) keyboard lock-key fallback state.
    legacy_lock_keys: crate::lock_keys::LegacyLockKeyFallback,
    /// Remembered active `InteractiveDpiControl` slot (`0` = Speed 1, `1` = Speed 2) per device key.
    interactive_dpi_slots: HashMap<String, u8>,
    /// Last observed `(BacklightStatus, current_level)` per `0x1982` device slot to
    /// suppress repeated unsolicited proximity-wake inhibit OSDs.
    last_backlight_broadcast: HashMap<u8, (openlogi_core::hid::BacklightStatus, u8)>,
}

/// See [`Orchestrator::inventory`] (the field) - the agent-side superset of
/// the wire-level [`InventoryHealth`], carrying the snapshot itself.
enum InventoryState {
    /// No enumeration has completed yet; the device set is unknown.
    Pending,
    /// The latest completed snapshot - empty means "checked, no devices".
    Ready {
        inventories: Vec<DeviceInventory>,
        standalone: Vec<StandaloneDevice>,
        /// Whether this pass failed to open HID++ nodes. It travels with the
        /// device set so no observation pairs a fresh set with a stale flag.
        hid_open_failures: bool,
    },
    /// Enumeration has never succeeded (broken HID backend / dead watcher).
    Unavailable,
}

/// The forced re-apply latched for the next inventory refresh. After a system
/// wake or an unobserved device reconnect, devices may have power-cycled while
/// their set/route/online state looks identical across the gap, so the
/// refresh re-applies volatile settings to every online device instead of
/// only the ones whose snapshot shows a reconnect. Requests coalesce until one
/// refresh drains the latch back to [`Self::Quiet`] (its `Default`).
///
/// Only the transitions below write a pending variant, and the refresh reads
/// both of its decisions ([`Self::budget`] and [`Self::rearms_every_capture`])
/// off the one drained value. The `agent-forced-reapply-owner` ast-grep rule
/// keeps every other path from naming a variant.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum ForcedReapply {
    /// Nothing forced.
    #[default]
    Quiet,
    /// Re-apply settings to every online device, queueing `budget` confirming
    /// passes. Captures follow their own route and listener transitions: an
    /// armed listener owns its device's wake.
    ReapplyPending { budget: u8 },
    /// The system resumed: re-apply as [`Self::ReapplyPending`] and also rearm
    /// every online capture, which may have lost its volatile diversion.
    ResumePending { budget: u8 },
}

impl ForcedReapply {
    /// Volatile settings may have reset (a node change or recovery): re-apply
    /// with the boot-race ladder.
    #[must_use]
    fn settings_reset(self) -> Self {
        self.reapply(VOLATILE_REAPPLY_CONFIRM_RETRIES)
    }

    /// A device reconnected unobserved. It was already booted, so its forced
    /// re-apply needs only the link-race confirm.
    #[must_use]
    fn device_reconnected(self) -> Self {
        self.reapply(RECONNECT_REAPPLY_CONFIRM_RETRIES)
    }

    /// The system resumed: re-apply with the boot-race ladder and rearm every
    /// online capture.
    #[must_use]
    fn system_resumed(self) -> Self {
        Self::ResumePending {
            budget: self.coalesce(VOLATILE_REAPPLY_CONFIRM_RETRIES),
        }
    }

    /// A settings request keeps a pending resume's rearm, and the larger
    /// budget: a device reconnect arriving between a system wake and its
    /// snapshot must not shrink the wake's boot-race ladder.
    fn reapply(self, budget: u8) -> Self {
        let budget = self.coalesce(budget);
        match self {
            Self::Quiet | Self::ReapplyPending { .. } => Self::ReapplyPending { budget },
            Self::ResumePending { .. } => Self::ResumePending { budget },
        }
    }

    fn coalesce(self, budget: u8) -> u8 {
        self.budget().map_or(budget, |pending| pending.max(budget))
    }

    /// The confirming re-apply budget every online device is forced with, or
    /// `None` when nothing is forced.
    fn budget(self) -> Option<u8> {
        match self {
            Self::Quiet => None,
            Self::ReapplyPending { budget } | Self::ResumePending { budget } => Some(budget),
        }
    }

    /// Whether every online capture rearms, not only those whose own online
    /// transition requires it.
    fn rearms_every_capture(self) -> bool {
        matches!(self, Self::ResumePending { .. })
    }
}

impl Orchestrator {
    /// Build from a loaded config. Creates the shared handles and seeds
    /// them from the config with no devices yet; the first inventory tick fills
    /// in the routes and presets.
    ///
    /// `observable` is the cell the IPC server answers from; the config facts
    /// it carries are seeded here.
    #[must_use]
    pub fn new(config: Config, observable: Arc<ObservableState>) -> Self {
        Self::with_hardware(config, observable, HardwareContext::production())
    }

    /// Build with an explicit hardware context. This is the injection boundary
    /// for replay and alternate backends; every backend-dependent shared handle
    /// is derived from `hardware`.
    #[must_use]
    #[expect(
        clippy::too_many_lines,
        reason = "orchestrator constructor wires all shared channels and subsystems in one place"
    )]
    pub fn with_hardware(
        config: Config,
        observable: Arc<ObservableState>,
        hardware: HardwareContext,
    ) -> Self {
        let (capture_plans_tx, capture_plans) =
            watch::channel(Arc::new(CapturePublication::default()));
        let (keyboard_specs_tx, keyboard_specs) = watch::channel(Arc::new(Vec::new()));
        let (key_display_specs_tx, key_display_specs) = watch::channel(Arc::new(Vec::new()));
        let (host_switch_links_tx, host_switch_links) = watch::channel(Arc::new(Vec::new()));
        let (watched_lights_tx, watched_lights) = watch::channel(Arc::new(Vec::new()));
        let (crown_touchpad_specs_tx, crown_touchpad_specs) = watch::channel(Arc::new(Vec::new()));
        let (hidpp10_specs_tx, hidpp10_specs) = watch::channel(Arc::new(Vec::new()));
        openlogi_inject::set_desktop_switch(desktop_switch(&config.app_settings));
        let receiver_access = ReceiverAccess::default();
        let dfu_quiescent = Arc::new(AtomicBool::new(false));
        let flow = FlowController::new(
            &config.flow,
            Arc::clone(&observable),
            hardware.channel_pool(),
            receiver_access.clone(),
            hardware.device_io(),
            Arc::clone(&dfu_quiescent),
        );
        let shared = SharedHandles {
            device_io: hardware.device_io(),
            channel_pool: hardware.channel_pool(),
            hardware,
            hook_maps: Arc::new(RwLock::new(HookMaps::default())),
            keyboard_bindings: Arc::new(RwLock::new(config.keyboard.bindings.clone())),
            scroll_preferences: initial_scroll_preferences(&config.app_settings),
            dpi_cycle: Arc::new(RwLock::new(DpiCycles::default())),
            capture_plans,
            capture_channel: Arc::new(RwLock::new(None)),
            channel_registry: ChannelRegistry::default(),
            keyboard_specs,
            keyboard_channel: Arc::new(RwLock::new(None)),
            key_display_specs,
            capture_rearm_generation: Arc::new(AtomicU64::new(0)),
            receiver_access,
            flow,
            transport_turns: crate::hardware::TransportTurns::default(),
            linked_host_switch: LinkedHostSwitch::new(&host_switch_links),
            host_switch_links,
            watched_lights,
            fn_lock_order: WriteOrder::default(),
            report_rate_order: WriteOrder::default(),
            pointer_speeds: Arc::default(),
            force_sensing_order: WriteOrder::default(),
            button_swap_order: WriteOrder::default(),
            smartshift_order: WriteOrder::default(),
            hidpp10_wpids: Arc::new(RwLock::new(HashMap::new())),
            baseline_dpi: Arc::new(RwLock::new(HashMap::new())),
            baseline_smartshift: Arc::new(RwLock::new(HashMap::new())),
            sidetone_order: WriteOrder::default(),
            backlight_order: WriteOrder::default(),
            host_name_order: WriteOrder::default(),
            host_switch_order: WriteOrder::default(),
            follower_cookie_order: WriteOrder::default(),
            disabled_keys_order: WriteOrder::default(),
            inventory_refresh: Arc::new(RwLock::new(None)),
            reaching: None,
            telemetry: crate::telemetry::HardwareTelemetryStore::in_memory(),
            crown_touchpad_specs,
            hidpp10_specs,
            media_hold_to_seek: Arc::new(AtomicBool::new(config.app_settings.media_hold_to_seek)),
            dfu_quiescent,
        };
        let orch = Self {
            config,
            devices: Vec::new(),
            current: 0,
            current_app: None,
            pointer_context: openlogi_hook::PointerContext {
                app: None,
                target: openlogi_hook::PointerTarget::Unavailable,
                elevated_above_self: false,
            },
            inventory: InventoryState::Pending,
            forced_reapply: ForcedReapply::default(),
            capture_route_generations: HashMap::new(),
            panel_generations: HashMap::new(),
            panel_epoch: 0,
            reapply_followup: BTreeMap::new(),
            disabled_keys_recovery: BTreeMap::new(),
            settings_epochs: Vec::new(),
            camera_active: None,
            manual_light_overrides: BTreeMap::new(),
            light_states: BTreeMap::new(),
            lights_changed_on_light: BTreeMap::new(),
            light_writes: BTreeMap::new(),
            next_light_write: 0,
            kept_os_layouts: Arc::default(),
            follower_cookies: Arc::default(),
            keypad_pages: BTreeMap::new(),
            os_mouse_hook_available: false,
            panic_safe_mode: false,
            cold_start_sanitizer_enabled: false,
            sanitized_routes: HashSet::new(),
            sanitizing_routes: HashSet::new(),
            pending_sanitize_routes: Vec::new(),
            #[cfg(test)]
            published_scroll_inversion: std::sync::atomic::AtomicBool::new(false),
            #[cfg(test)]
            published_scroll_hook_passthrough: std::sync::atomic::AtomicBool::new(false),
            capture_plans_tx,
            keyboard_specs_tx,
            key_display_specs_tx,
            host_switch_links_tx,
            watched_lights_tx,
            crown_touchpad_specs_tx,
            hidpp10_specs_tx,
            shared,
            observable,
            low_battery: LowBatteryWatch::default(),
            app_triggers: crate::app_triggers::AppTriggerTracker::default(),
            last_trigger_app: None,
            crown_tool_indices: HashMap::new(),
            crown_touching: HashMap::new(),
            armed_power_action: None,
            legacy_lock_keys: crate::lock_keys::LegacyLockKeyFallback::default(),
            interactive_dpi_slots: HashMap::new(),
            last_backlight_broadcast: HashMap::new(),
        };
        orch.rebuild();
        orch.observable
            .set_launch_at_login(orch.config.app_settings.launch_at_login);
        crate::watchers::pointer::set_profile_target(orch.config.app_settings.mouse_profile_target);
        orch
    }

    /// A cheap clone of the shared `Arc`s to hand to the watchers and hook.
    #[must_use]
    pub fn shared(&self) -> SharedHandles {
        self.shared.clone()
    }

    /// Whether a hardware-signed firmware DFU session currently holds exclusive
    /// quiescence over background HID++ I/O.
    #[must_use]
    pub fn is_dfu_quiescent(&self) -> bool {
        self.shared.is_dfu_quiescent()
    }

    /// Atomically acquire [`DfuQuiescentGuard`] via the orchestrator's shared
    /// atomic flag.
    pub fn acquire_dfu_quiescent_guard(&self) -> Result<DfuQuiescentGuard, DfuQuiescentBusy> {
        self.shared.acquire_dfu_quiescent_guard()
    }

    /// Snapshot connected HID++ receivers and peripherals with their resolved
    /// config keys, routes, transport types, and battery readings for read-only
    /// firmware inspection and DFU targeting.
    #[must_use]
    pub fn firmware_device_targets(&self) -> Vec<FirmwareDeviceTarget> {
        let mut targets = Vec::new();
        let inventories = self.inventory();

        for inv in &inventories {
            let Some(uid) = inv.receiver.unique_id.as_deref() else {
                continue;
            };
            let is_unifying = openlogi_hid::speaks_unifying_protocol(inv.receiver.product_id);
            let route = if is_unifying {
                DeviceRoute::Unifying {
                    receiver_uid: uid.to_owned(),
                    slot: DIRECT_DEVICE_INDEX,
                }
            } else {
                DeviceRoute::Bolt {
                    receiver_uid: uid.to_owned(),
                    slot: DIRECT_DEVICE_INDEX,
                }
            };
            let transport = if is_unifying {
                FirmwareTransportKind::UnifyingReceiver
            } else {
                FirmwareTransportKind::BoltReceiver
            };
            let device_name = if inv.receiver.name.trim().is_empty() {
                openlogi_hid::receiver_display_name(inv.receiver.product_id).to_owned()
            } else {
                inv.receiver.name.clone()
            };
            targets.push(FirmwareDeviceTarget {
                device_key: format!("receiver:{:04x}:{uid}", inv.receiver.product_id),
                device_name,
                route,
                device_index: DIRECT_DEVICE_INDEX,
                transport,
                is_receiver: true,
                online: true,
                hidpp10: is_unifying,
                is_unifying_receiver: is_unifying,
                battery_percent: None,
                charging: false,
                vendor_id: inv.receiver.vendor_id,
                product_id: inv.receiver.product_id,
                wpid: None,
            });
        }

        for dev in &self.devices {
            if !is_hidpp_device(dev) {
                continue;
            }
            let Some(route) = dev.route.clone() else {
                continue;
            };
            let (transport, vendor_id, product_id) =
                resolve_device_firmware_transport(&route, &inventories, dev.wpid);
            let battery_percent = dev.battery.as_ref().and_then(|b| b.percentage);
            let charging = dev.battery.as_ref().is_some_and(|b| {
                matches!(
                    b.status,
                    BatteryStatus::Charging | BatteryStatus::ChargingSlow | BatteryStatus::Full
                )
            });
            targets.push(FirmwareDeviceTarget {
                device_key: dev.config_key.clone(),
                device_name: self.display_name_for_agent_device(dev),
                device_index: route.device_index(),
                route,
                transport,
                is_receiver: false,
                online: dev.online,
                hidpp10: dev.hidpp10,
                is_unifying_receiver: false,
                battery_percent,
                charging,
                vendor_id,
                product_id,
                wpid: dev.wpid,
            });
        }

        targets
    }

    /// Config keys of currently online HID++ devices that report `0x2121
    /// HiResWheel` support (deduplicated in inventory order).
    #[must_use]
    pub fn online_hires_wheel_config_keys(&self) -> Vec<String> {
        let mut keys = Vec::new();
        for device in &self.devices {
            if device.online
                && device.capabilities.is_some_and(|caps| caps.hires_wheel)
                && !keys.iter().any(|existing| existing == &device.config_key)
            {
                keys.push(device.config_key.clone());
            }
        }
        keys
    }

    /// Deduplicated routes of all currently online HID++ devices.
    #[must_use]
    pub fn online_hidpp_routes(&self) -> Vec<DeviceRoute> {
        let mut routes = Vec::new();
        for device in &self.devices {
            if device.online
                && is_hidpp_device(device)
                && let Some(route) = &device.route
                && !routes.iter().any(|existing| existing == route)
            {
                routes.push(route.clone());
            }
        }
        routes
    }

    /// Read-only view of the loaded application-wide settings.
    #[must_use]
    pub const fn app_settings(&self) -> &AppSettings {
        &self.config.app_settings
    }

    /// Whether emergency panic safe mode is currently active.
    #[must_use]
    pub const fn is_panic_safe_mode(&self) -> bool {
        self.panic_safe_mode
    }

    /// Enter or exit emergency panic safe mode. While active, every OS-hook
    /// map, HID++ mouse capture plan, and HID++ keyboard capture spec is
    /// published empty so hardware stays native until explicitly resumed.
    pub fn set_panic_safe_mode(&mut self, active: bool) {
        if self.panic_safe_mode == active {
            return;
        }
        self.panic_safe_mode = active;
        self.observable.set_panic_safe_mode(active);
        if active {
            crate::runtime::global_shift().clear_all();
            crate::runtime::clear_diverted_shift_bits();
        }
        self.rebuild();
    }

    /// Guard Easy-Switch host switches on `0x1814`-only devices (devices that
    /// support `ChangeHost` without `0x1815 HostsInfo`). Only host slots the
    /// user explicitly confirmed as paired are allowed so an accidental switch
    /// cannot strand the device on an empty channel.
    pub fn validate_host_switch_slot(
        &self,
        route: &DeviceRoute,
        slot: u8,
    ) -> Result<(), WriteError> {
        let Some(dev) = self
            .devices
            .iter()
            .find(|dev| dev.route.as_ref() == Some(route))
        else {
            return Ok(());
        };
        if dev
            .capabilities
            .is_some_and(|caps| caps.change_host && !caps.easy_switch)
        {
            let confirmed = self
                .config
                .devices
                .get(&dev.config_key)
                .is_some_and(|cfg| cfg.confirmed_host_slots.contains(&slot));
            if !confirmed {
                return Err(WriteError::UnconfirmedHostSlot { slot });
            }
        }
        Ok(())
    }

    /// Announce entering or leaving panic safe mode via the status toast HUD.
    pub fn announce_panic_safe_mode(&self, active: bool) {
        let (state_label, default_title, subtitle) = if active {
            (
                "Safe mode",
                "Emergency safe mode active",
                Some("All custom remaps paused. Resume from FluentLogi or tray.".to_string()),
            )
        } else {
            (
                "Active",
                "Custom remaps resumed",
                Some("Exited emergency safe mode.".to_string()),
            )
        };
        let signal = PopupSignalContext {
            trigger: PopupTriggerKind::DeviceConnectionChanged,
            active: Some(!active),
            state_label: state_label.into(),
            device: None,
            app: None,
            value: Some(state_label.into()),
            default_title: default_title.into(),
            subtitle,
        };
        let _ = self.observable.status_toast().announce_signal(
            &self.config.app_settings,
            &signal,
            StatusToastIcon::Device,
            true,
        );
    }

    /// The selected inventory entry. A device seen on two links has an entry
    /// per link under one key; this is the one [`pick_current`] chose.
    fn current_device(&self) -> Option<&AgentDevice> {
        self.devices
            .get(self.current)
            .filter(|device| is_input_target_device(device))
    }

    fn current_key(&self) -> Option<&str> {
        self.current_device().map(|d| d.config_key.as_str())
    }

    /// The app whose mouse profile applies, and the pointer target dispatch
    /// revalidates (`None`: dispatch follows focus, unrevalidated).
    ///
    /// An unidentified target (an overlay, a failed lookup) can last a whole
    /// session. It selects the focused profile, never the desktop's, yet stays
    /// pointer-scoped: its presses still end when the pointer reaches an
    /// identified target, whose profile they were not resolved against. With
    /// no focused application there is no such profile and the global bindings
    /// apply, as focused mode applies them in the same state.
    fn mouse_context(&self) -> (Option<&str>, Option<openlogi_hook::PointerTarget>) {
        let target = self.pointer_context.target;
        if self.config.app_settings.mouse_profile_target == MouseProfileTarget::Focused
            || target == openlogi_hook::PointerTarget::Unsupported
        {
            return (self.current_app.as_deref(), None);
        }
        let app = if target == openlogi_hook::PointerTarget::Unavailable {
            self.current_app.as_deref()
        } else {
            self.pointer_context.app.as_ref().map(|app| app.id.as_str())
        };
        (app, Some(target))
    }

    /// The pointer context for `key`'s bindings resolved for `app`. It names
    /// the buttons that the focused application binds otherwise, so a press of
    /// any other button may send its keystrokes as focused mode does.
    fn pointer_selection(
        &self,
        key: Option<&str>,
        app: Option<&str>,
        target: Option<openlogi_hook::PointerTarget>,
    ) -> Option<PointerSelection> {
        target.map(|target| {
            let unlike_focus =
                buttons_unlike_focus(&self.config, key, app, self.current_app.as_deref());
            PointerSelection::new(target, unlike_focus)
        })
    }

    /// Build the OS-hook callback's maps for the `selected` device and its mouse
    /// context. Both hook sub-maps are app-scoped (a per-app override can demote
    /// the gesture owner), so they're built together here and published under
    /// one lock - keeping `rebuild` and `set_current_app` from drifting into a
    /// half-populated write.
    fn hook_maps_for(&self, selected: Option<&AgentDevice>) -> HookMaps {
        if self.panic_safe_mode {
            return HookMaps::default();
        }
        let key = selected.map(|device| device.config_key.as_str());
        // A disabled selected device gets empty maps: the OS hook then passes
        // its events through untouched instead of applying remaps to a device
        // the user asked OpenLogi to leave alone.
        if key.is_some_and(|k| !self.config.device_enabled(k)) {
            return HookMaps::default();
        }
        let (app, pointer_target) = self.mouse_context();
        let pointer = self.pointer_selection(key, app, pointer_target);
        // The OS hook only sees standard HID buttons, whose defaults no
        // G-series layout changes, so this map needs no layout.
        let mut bindings = button_bindings_for(&self.config, key, app, None);
        if let Some(key) = key {
            for button in hardware_remaps_for(&self.config, key).keys() {
                // Firmware already remaps this CID directly in `0x1b04`;
                // leaving it in HookMaps would double-remap it in software.
                bindings.remove(button);
            }
        }
        let mut gestures = oshook_gestures_for(&self.config, key, app);
        if cfg!(target_os = "macos")
            && let Some(key) = key
            && !self.is_spy_only(key)
        {
            for button in hidpp_side_gesture_maps_for(&self.config, key, app)
                .keys()
                .filter(|&&button| button != ButtonId::MiddleClick)
            {
                // macOS gives HID++ exclusive ownership of both edges of
                // Back/Forward. Windows, and macOS for the wheel button whose
                // raw-XY support varies by device, keep this global map as a
                // passive fallback when the physical control cannot arm raw XY.
                bindings.remove(button);
                gestures.remove(button);
            }
        }
        let shift_bindings = key.map_or_else(Default::default, |key| {
            shift_bindings_for(&self.config, key)
        });
        let shift_gestures = key.map_or_else(Default::default, |key| {
            self.config.gshift_gesture_bindings(key).clone()
        });
        let fn_freehand_gestures = key.map_or_else(Default::default, |key| {
            self.config
                .devices
                .get(key)
                .map(|device| {
                    device
                        .effective_fn_freehand_gestures_for_app(&self.config.apps, app)
                        .iter()
                        .filter(|(_, action)| **action != Action::None)
                        .map(|(&dir, act)| (dir, act.clone()))
                        .collect()
                })
                .unwrap_or_default()
        });
        let swap_left_right = self.config.app_settings.capture_mouse_events
            && key.is_some_and(|k| self.config.swap_left_right(k))
            && !selected.is_some_and(device_supports_hardware_button_swap);
        HookMaps {
            bindings,
            gestures,
            pointer,
            selected_device: key.map(str::to_owned),
            // The selected entry's own link: another entry under the same key
            // names a link its capture session is not on.
            selected_route: selected.and_then(|device| device.route.clone()),
            shift_bindings,
            shift_gestures,
            fn_freehand_gestures,
            swap_left_right,
            ..HookMaps::default()
        }
    }

    /// Whether `key` is a G-series mouse: one with a layout, or any other
    /// without ReprogControls. It has no `0x1b04` raw XY, so its gesture
    /// buttons stay with the OS hook.
    fn is_spy_only(&self, key: &str) -> bool {
        self.devices
            .iter()
            .find(|dev| dev.config_key == key)
            .is_some_and(|dev| {
                GamingButtons::for_device(&dev.model_key, dev.capabilities.as_ref()).is_some()
            })
    }

    /// Publish hook maps while preserving what hardware capture sessions
    /// reported: diverted buttons and held G-Shift buttons. Selection,
    /// capture state, and bindings share the one lock the callback reads, so
    /// a device switch cannot combine facts from two devices.
    fn publish_hook_maps(&self, mut maps: HookMaps) {
        match self.shared.hook_maps.write() {
            Ok(mut current) => {
                maps.shift_held = std::mem::take(&mut current.shift_held);
                maps.diverted_buttons = std::mem::take(&mut current.diverted_buttons);
                *current = maps;
            }
            Err(error) => {
                warn!(%error, lock = "hook_maps", "lock poisoned - keeping stale value");
            }
        }
    }

    /// The key-capture spec of every enabled keyboard-family device that
    /// binds a key in some profile (an unbound key must never be diverted),
    /// at most one per route: each gets its own capture session, so an MX
    /// Keys and an MX Creative Keypad - or two keyboards on one receiver -
    /// capture at once.
    ///
    /// A keyboard that binds keys only for some apps still holds its session
    /// while another app is in front, with an empty capture set. The session
    /// then diverts and hands back keys in place as the app in front changes,
    /// instead of being armed from scratch on every focus change (#2140).
    ///
    /// The bound keys plus any host-executed default controls
    /// ([`openlogi_core::binding::Cid::host_defaults`], seeded on keyboards
    /// advertising `0x1b04` `Capabilities::buttons`) *are* the capture set:
    /// every [`ButtonId::Control`] in a keyboard's effective bindings names the
    /// `0x1b04` control to divert, and its capture session arms whichever of
    /// those the device's own control table reports as divertable. Firmware
    /// backlight, media/volume, and standard typing/navigation keys stay out of
    /// `Cid::host_defaults` so they remain native unless explicitly bound.
    /// [`ButtonId::Grid`] bindings join the same session as the observed keypad
    /// grid keys - same binding gate, no firmware writes.
    ///
    /// A stale receiver slot for the same model (#1581) carries no bindings,
    /// so it publishes no spec and never shadows the keyboard that is
    /// actually typing. Beyond that a spec deliberately does NOT require the
    /// keyboard to be online: an idle keyboard sleeps within minutes and
    /// probe timeouts can flap it offline, and tearing its capture session
    /// down on every nap would hand the diverted keys back to the firmware
    /// (dead bindings) until the re-arm races through. The session instead
    /// stays up across sleeps (its channel is to the always-present receiver)
    /// and re-arms diversion on the device's `0x1d4b` reconnection
    /// broadcast.
    ///
    /// Two inventory entries can share a route - a direct route names a
    /// VID/PID, so two identical wired devices are indistinguishable there.
    /// One that captures keys for the app in front wins that route over one
    /// that captures keys only for other apps, then the online one, then
    /// inventory order.
    fn keyboard_specs_for(&self) -> Vec<KeyboardSpec> {
        if self.panic_safe_mode {
            return Vec::new();
        }
        let candidates = self
            .devices
            .iter()
            .filter(|d| is_hidpp_device(d) && !d.hidpp10 && d.kind.is_keyboard_family())
            .filter(|d| self.config.device_enabled(&d.config_key))
            .filter(|d| {
                !d.route
                    .as_ref()
                    .is_some_and(|r| self.sanitizing_routes.contains(r))
            })
            .filter_map(|dev| {
                let gaming = gaming_wanted(&self.config, dev);
                let host_defaults = keyboard_uses_host_defaults(dev);
                if !gaming.take_g_row
                    && !host_defaults
                    && !binds_keys_in_some_profile(
                        &self.config,
                        &dev.config_key,
                        &dev.divertable_cids,
                    )
                {
                    return None;
                }
                let route = dev.route.clone()?;
                let mut stored = self.foreground_key_bindings(&dev.config_key);
                seed_duolink_fn_controls(
                    &self.config,
                    &dev.config_key,
                    &dev.divertable_cids,
                    &mut stored,
                );
                if host_defaults {
                    seed_host_default_controls(&mut stored);
                }
                let shift_bindings = shift_bindings_for(&self.config, &dev.config_key);
                // Capture from every page plus any key bound only on the
                // cross-device MX-Shift layer; dispatch the current page's.
                let divert = keyboard_divert_set_with_shift(&stored, &shift_bindings);
                let bindings = self.current_page_of(&dev.config_key, &stored);
                Some((
                    KeyboardCandidate {
                        dev,
                        bindings,
                        shift_bindings,
                        divert,
                        gaming,
                    },
                    route,
                ))
            });
        let rank = |candidate: &KeyboardCandidate<'_>| {
            (
                candidate.divert.captures_nothing() && !candidate.gaming.take_g_row,
                !candidate.dev.online,
            )
        };
        let mut chosen: Vec<(KeyboardCandidate<'_>, DeviceRoute)> = Vec::new();
        for (candidate, route) in candidates {
            match chosen.iter_mut().find(|(_, taken)| *taken == route) {
                Some(entry) if rank(&candidate) < rank(&entry.0) => {
                    *entry = (candidate, route);
                }
                Some(_) => {}
                None => chosen.push((candidate, route)),
            }
        }
        let mut specs = Vec::with_capacity(chosen.len());
        for (chosen, route) in chosen {
            for &cid in &chosen.divert.reserved {
                warn!(
                    cid = format_args!("{cid:#06x}"),
                    key = %chosen.dev.config_key,
                    "binding names a control OpenLogi never diverts as a key - left native"
                );
            }
            specs.push(KeyboardSpec {
                config_key: chosen.dev.config_key.clone(),
                route,
                wanted: chosen.divert.wanted,
                grid: chosen.divert.grid,
                gaming: chosen.gaming,
                gaming_mode: self.config.gaming_key_mode(&chosen.dev.config_key),
                bindings: chosen.bindings,
                shift_bindings: chosen.shift_bindings,
            });
        }
        specs
    }

    /// `config_key`'s stored bindings for the foreground app, across every
    /// keypad page.
    fn foreground_key_bindings(&self, config_key: &str) -> BTreeMap<ButtonId, Binding> {
        button_bindings_for(
            &self.config,
            Some(config_key),
            self.current_app.as_deref(),
            None,
        )
    }

    /// The part of `stored` that `config_key`'s keys act on now: its current
    /// keypad page.
    fn current_page_of(
        &self,
        config_key: &str,
        stored: &BTreeMap<ButtonId, Binding>,
    ) -> BTreeMap<ButtonId, Binding> {
        bindings_on_page(stored, self.keypad_page(config_key))
    }

    /// The binding page `config_key`'s keypad is on: the last page turned to,
    /// or page 1 - also when the config has since removed that page.
    fn keypad_page(&self, config_key: &str) -> KeypadPage {
        self.keypad_pages
            .get(config_key)
            .copied()
            .filter(|page| *page <= self.config.keypad_pages(config_key))
            .unwrap_or(KeypadPage::FIRST)
    }

    /// Move `device_key`'s keypad one page in `turn`'s direction, wrapping
    /// within its configured pages, and republish what its keys dispatch and
    /// show. A device with a single page (or no key) has nothing to turn.
    pub fn turn_keypad_page(&mut self, device_key: Option<&str>, turn: PageTurn) {
        let Some(key) = device_key else {
            debug!("keypad page turn without a device - ignored");
            return;
        };
        let last = self.config.keypad_pages(key);
        if last == KeypadPage::FIRST {
            debug!(key, "keypad page turn on a single-page device - ignored");
            return;
        }
        let current = self.keypad_page(key);
        let next = match turn {
            PageTurn::Previous => current.previous_within(last),
            PageTurn::Next => current.next_within(last),
        };
        info!(key, page = %next, of = %last, "keypad page turned");
        self.keypad_pages.insert(key.to_owned(), next);
        self.publish_device_runtime();
        let dev_name = self.display_name_for_key(key);
        let signal = PopupSignalContext {
            trigger: PopupTriggerKind::KeypadPageChanged,
            active: Some(true),
            state_label: format!("Page {next}/{last}"),
            device: Some(dev_name.clone()),
            app: None,
            value: Some(format!("{next}/{last}")),
            default_title: format!("{dev_name}: Page {next} of {last}"),
            subtitle: None,
        };
        let _ = self.observable.status_toast().announce_signal(
            &self.config.app_settings,
            &signal,
            StatusToastIcon::Device,
            false,
        );
    }

    /// Move the device that fired an Easy-Switch action to `slot`, as its own
    /// channel key would. A keyboard with linked pointing devices, or a
    /// device linked to a keyboard, moves with the rest of its link, as when
    /// the keyboard's host key is pressed: `slot` is then the keyboard's.
    ///
    /// A press the OS input hook delivers names no device: the hook's maps
    /// are the selected device's, so the selected device is the one that
    /// fired. A global function key reaches the hook too, but its binding
    /// never carries these actions (`Action::needs_firing_device`).
    pub fn switch_host_for_action(&self, device_key: Option<&str>, slot: u8) {
        if self.shared.is_dfu_quiescent() {
            debug!(slot, "Easy-Switch action skipped while firmware DFU is active");
            return;
        }
        let Some(key) = device_key.or_else(|| self.current_key()) else {
            debug!(slot, "Easy-Switch action without a device - ignored");
            return;
        };
        let Some((route, unit_id)) = self
            .devices
            .iter()
            .find(|device| device.config_key == key && device.online)
            .and_then(|device| Some((device.route.clone()?, device.unit_id)))
        else {
            debug!(
                key,
                slot, "Easy-Switch action for an offline device - ignored"
            );
            return;
        };
        if let Err(error) = self.validate_host_switch_slot(&route, slot) {
            warn!(
                key,
                slot,
                %error,
                "Easy-Switch host slot blocked because slot is not confirmed on 0x1814-only device"
            );
            return;
        }
        let dev_name = self.display_name_for_key(key);
        let slot_num = u16::from(slot) + 1;
        let signal = PopupSignalContext {
            trigger: PopupTriggerKind::HostOrFlowChanged,
            active: Some(true),
            state_label: format!("Host {slot_num}"),
            device: Some(dev_name.clone()),
            app: None,
            value: Some(slot_num.to_string()),
            default_title: format!("{dev_name}: Host {slot_num}"),
            subtitle: None,
        };
        let _ = self.observable.status_toast().announce_signal(
            &self.config.app_settings,
            &signal,
            StatusToastIcon::HostSwitch,
            self.config.app_settings.popup_events.host_switch,
        );
        if self.shared.linked_host_switch.request(&route, slot) {
            info!(key, slot, "Easy-Switch action -> switching linked devices");
            return;
        }
        debug!(key, slot, "Easy-Switch action -> switching host");
        let ticket = self.shared.host_switch_order.request(&route);
        crate::hardware::switch_host_in_background(
            self.shared.device(&route),
            ticket,
            slot,
            unit_id,
        );
    }

    /// Rewrite every shared map from the current config + selected device.
    fn rebuild(&self) {
        let key = self.current_key();
        self.publish_hook_maps(self.hook_maps_for(self.current_device()));
        self.publish_scroll_inversion(key);
        self.publish_scroll_policy();
        self.publish_device_runtime();
    }

    /// Evaluate the app-wide smooth-scroll policy against the active mouse
    /// context and publish both the scroll worker preferences and the OS hook's
    /// lock-free wheel pass-through flag.
    fn publish_scroll_policy(&self) {
        let elevated = self.pointer_context.elevated_above_self;
        let smooth_active = !elevated
            && self
                .config
                .app_settings
                .effective_smooth_scroll_policy()
                .allows_smooth(self.mouse_context().0)
                == SmoothVerdict::SmoothHiDpi;
        let sensitivity = self.config.app_settings.vertical_scroll_sensitivity;
        self.shared
            .scroll_preferences
            .publish(smooth_active, sensitivity);
        self.shared.scroll_preferences.notify_preferences_changed();
        #[cfg(not(test))]
        {
            let passthrough = elevated
                || (!smooth_active
                    && !openlogi_hook::scroll_inversion()
                    && sensitivity == VerticalScrollSensitivity::DEFAULT);
            openlogi_hook::set_scroll_hook_passthrough(passthrough);
        }
        #[cfg(test)]
        {
            let passthrough = elevated
                || (!smooth_active
                    && !self.published_scroll_inversion.load(Ordering::Relaxed)
                    && sensitivity == VerticalScrollSensitivity::DEFAULT);
            self.published_scroll_hook_passthrough
                .store(passthrough, Ordering::Relaxed);
        }
    }

    /// Tell the capture layer whether to reverse the wheel for the selected
    /// device.
    ///
    /// The wheel's own `0x2121` invert bit is left clear
    /// ([`configured_wheel_mode`]), because it would reverse the zoom macOS
    /// derives from the same signal. Reversing here instead keeps the wheel
    /// settings working and lets the hook leave a zooming wheel alone. A device
    /// that is disabled, unselected or not asking for inversion turns the flag
    /// off, so the hook stops transforming as soon as the setting is withdrawn.
    fn publish_scroll_inversion(&self, key: Option<&str>) {
        let (app, _) = self.mouse_context();
        let wanted = self.os_mouse_hook_available
            && openlogi_hook::SOFTWARE_SCROLL_INVERSION
            && key.is_some_and(|key| {
                if !self.config.device_enabled(key) {
                    return false;
                }
                self.devices
                    .iter()
                    .find(|device| device.config_key == key)
                    .is_some_and(|dev| {
                        self.config.devices.get(key).is_some_and(|device| {
                            device.effective_invert_scroll_for_app(
                                &self.config.apps,
                                &stable_id(dev).route_key(),
                                app,
                            )
                        })
                    })
            });
        #[cfg(not(test))]
        openlogi_hook::set_scroll_inversion(wanted);
        // Parallel unit tests each observe their own hook publication.
        #[cfg(test)]
        self.published_scroll_inversion
            .store(wanted, Ordering::Relaxed);
    }

    /// Republish the runtime views derived from the device set + config: the
    /// capture plans and the per-device DPI-cycle map. One method so the
    /// inventory fast path (same set, fresh online flags) can't update one and
    /// forget the other - a waking device needs both its capture session and
    /// its DPI-cycle slot.
    fn publish_device_runtime(&self) {
        self.publish_capture_plans();
        self.rebuild_dpi_cycles(self.current_key());
        self.publish_pointer_speeds(self.current_key());
        // Keyboard F-key bindings are global (not per-device), so they key off
        // the top-level config map rather than the selected device. Published
        // here so `reload_config` (GUI commit) takes effect live, not only on
        // agent restart.
        write_value(
            &self.shared.keyboard_bindings,
            self.config.keyboard.bindings.clone(),
            "keyboard_bindings",
        );
        let links: Vec<HostSwitchLink> = host_switch_links(&self.config, &self.devices)
            .into_iter()
            .filter(|link| !self.sanitizing_routes.contains(&link.keyboard))
            .collect();
        publish_arc_if_changed(&self.host_switch_links_tx, links);
        publish_arc_if_changed(&self.keyboard_specs_tx, self.keyboard_specs_for());
        publish_arc_if_changed(&self.watched_lights_tx, self.watched_lights());
        self.publish_lights();
        publish_arc_if_changed(&self.key_display_specs_tx, self.key_display_specs_for());
        publish_arc_if_changed(
            &self.crown_touchpad_specs_tx,
            self.crown_touchpad_specs_for(),
        );
        publish_arc_if_changed(&self.hidpp10_specs_tx, self.hidpp10_specs_for());
        self.publish_flow();
    }

    fn hidpp10_specs_for(&self) -> Vec<crate::watchers::hidpp10::Hidpp10Spec> {
        if self.panic_safe_mode {
            return Vec::new();
        }
        self.devices
            .iter()
            .filter(|dev| {
                dev.online
                    && dev.hidpp10
                    && is_hidpp_device(dev)
                    && self.config.device_enabled(&dev.config_key)
            })
            .filter_map(|dev| {
                let route = dev.route.clone()?;
                if self.sanitizing_routes.contains(&route) {
                    return None;
                }
                let app = if dev.kind.is_keyboard_family() {
                    self.current_app.as_deref()
                } else {
                    self.mouse_context().0
                };
                let bindings =
                    button_bindings_for(&self.config, Some(&dev.config_key), app, None);
                let shift_bindings = shift_bindings_for(&self.config, &dev.config_key);
                let extra_mouse_buttons = !dev.kind.is_keyboard_family()
                    && crate::watchers::hidpp10::wants_hidpp10_extra_mouse_buttons(
                        &bindings,
                        &shift_bindings,
                        self.config.app_settings.capture_mouse_events,
                    );
                let f_keys =
                    crate::watchers::hidpp10::wants_hidpp10_f_keys(&bindings, &shift_bindings);
                let wanted = openlogi_hid::Hidpp10CaptureWanted {
                    extra_mouse_buttons,
                    f_keys,
                };
                (!wanted.is_empty()).then_some(crate::watchers::hidpp10::Hidpp10Spec {
                    config_key: dev.config_key.clone(),
                    route,
                    wanted,
                    bindings,
                    shift_bindings,
                })
            })
            .collect()
    }

    fn crown_touchpad_specs_for(&self) -> Vec<crate::watchers::crown_touchpad::CrownTouchpadSpec> {
        if self.panic_safe_mode {
            return Vec::new();
        }
        self.devices
            .iter()
            .filter(|dev| {
                dev.online
                    && is_hidpp_device(dev)
                    && !dev.hidpp10
                    && self.config.device_enabled(&dev.config_key)
            })
            .filter_map(|dev| {
                let route = dev.route.clone()?;
                if self.sanitizing_routes.contains(&route) {
                    return None;
                }
                let caps = dev.capabilities?;
                if !caps.crown && !caps.touchpad {
                    return None;
                }
                Some(crate::watchers::crown_touchpad::CrownTouchpadSpec {
                    config_key: dev.config_key.clone(),
                    route,
                    crown: caps
                        .crown
                        .then(|| self.effective_crown_for(&dev.config_key)),
                    touchpad: caps
                        .touchpad
                        .then(|| self.effective_touchpad_for(&dev.config_key)),
                })
            })
            .collect()
    }

    /// Resolve the active [`openlogi_core::hid::CrownConfig`] for `device_key`,
    /// overlaying any matching `per_app` rotary overrides and the active tool's
    /// per-tool electromagnet tactile mode (`effective_tactile_mode_for_tool`).
    #[must_use]
    pub fn effective_crown_for(&self, device_key: &str) -> openlogi_core::hid::CrownConfig {
        let raw = self
            .config
            .devices
            .get(device_key)
            .and_then(|d| d.crown.clone())
            .unwrap_or_default();
        let active_app = self.current_app.as_deref();
        let tools = raw.effective_tools_for_app(&self.config.apps, active_app);
        let matched_profile = active_app
            .and_then(|app| {
                openlogi_core::app::profile_key_for(&raw.per_app, &self.config.apps, app)
            })
            .map(str::to_owned);
        let scope_key = (device_key.to_owned(), matched_profile);
        let tool_idx = if tools.is_empty() {
            0
        } else {
            self.crown_tool_indices
                .get(&scope_key)
                .copied()
                .unwrap_or(0)
                % tools.len()
        };
        let mut base = raw.clone();
        if let Some(app_id) = active_app
            && let Some(ovr) =
                openlogi_core::app::overlay_for(&base.per_app, &self.config.apps, app_id).cloned()
        {
            if let Some(mode) = ovr.tactile_mode {
                base.tactile_mode = mode;
            }
            if !ovr.tool_tactile_modes.is_empty() {
                base.tool_tactile_modes = ovr.tool_tactile_modes;
            }
            if !ovr.tool_cycle.is_empty() {
                base.tool_cycle = ovr.tool_cycle;
            } else if ovr.turn_adjust.is_some() {
                base.tool_cycle.clear();
                base.turn_adjust = ovr.turn_adjust;
            }
            if ovr.press_turn_adjust.is_some() {
                base.press_turn_adjust = ovr.press_turn_adjust;
            }
            if let Some(short) = ovr.short_press {
                base.short_press = short;
            }
        }
        base.tactile_mode =
            raw.effective_tactile_mode_for_tool(&self.config.apps, active_app, tool_idx);
        base
    }

    fn resolve_crown_scope(
        &self,
        device_key: &str,
    ) -> (
        openlogi_core::hid::CrownConfig,
        Vec<openlogi_core::binding::RingAdjustSpec>,
        (String, Option<String>),
        Option<String>,
    ) {
        let raw = self
            .config
            .devices
            .get(device_key)
            .and_then(|d| d.crown.clone())
            .unwrap_or_default();
        let active_app = self.current_app.as_deref();
        let tools = raw.effective_tools_for_app(&self.config.apps, active_app);
        let matched_profile = active_app
            .and_then(|app| {
                openlogi_core::app::profile_key_for(&raw.per_app, &self.config.apps, app)
            })
            .map(str::to_owned);
        let app_name = matched_profile.as_ref().and_then(|_| {
            self.observable.read(|snap| {
                snap.foreground
                    .current
                    .as_ref()
                    .map(|app| app.display_name.clone())
            })
        });
        let effective = self.effective_crown_for(device_key);
        (
            effective,
            tools,
            (device_key.to_owned(), matched_profile),
            app_name,
        )
    }

    fn resolve_default_crown_device_key(&self, device_key: Option<&str>) -> Option<String> {
        if let Some(key) = device_key
            && self
                .devices
                .iter()
                .any(|d| d.config_key == key && d.capabilities.is_some_and(|c| c.crown))
        {
            return Some(key.to_owned());
        }
        self.devices
            .iter()
            .find(|d| {
                d.online
                    && self.config.device_enabled(&d.config_key)
                    && d.capabilities.is_some_and(|c| c.crown)
            })
            .or_else(|| {
                self.devices
                    .iter()
                    .find(|d| d.capabilities.is_some_and(|c| c.crown))
            })
            .map(|d| d.config_key.clone())
    }

    /// Resolve the active `0x4600 Crown` rotary tool for `device_key` at the
    /// current `crown_tool_index` (honoring `effective_tools_for_app`).
    #[must_use]
    pub fn active_crown_tool_for(
        &self,
        device_key: &str,
        pressed: bool,
    ) -> Option<openlogi_core::binding::RingAdjustSpec> {
        let (crown, tools, scope_key, _) = self.resolve_crown_scope(device_key);
        if pressed && let Some(press_turn) = crown.press_turn_adjust {
            return Some(press_turn);
        }
        if tools.is_empty() {
            return None;
        }
        let idx = self
            .crown_tool_indices
            .get(&scope_key)
            .copied()
            .unwrap_or(0)
            % tools.len();
        Some(tools[idx].clone())
    }

    /// Handle `0x4600 Crown` capacitive touch contact start (`touching = true`)
    /// or lift (`touching = false`), updating [`crate::crown_hud_overlay::CrownHudIndicator`].
    pub fn handle_crown_touch(&mut self, device_key: &str, touching: bool) {
        self.crown_touching.insert(device_key.to_owned(), touching);
        if !touching {
            self.observable.crown_hud().schedule_hide(
                crate::crown_hud_overlay::CROWN_TOUCH_RELEASE_HIDE_DELAY,
            );
            return;
        }
        let (crown, tools, scope_key, app_name) = self.resolve_crown_scope(device_key);
        if !crown.show_touch_hud || tools.is_empty() {
            return;
        }
        let idx = self
            .crown_tool_indices
            .get(&scope_key)
            .copied()
            .unwrap_or(0)
            % tools.len();
        if let Some(payload) = crate::crown_hud_overlay::build_crown_hud_payload(
            &tools,
            idx,
            crown.tactile_mode,
            app_name,
        ) {
            self.observable
                .crown_hud()
                .show_live(payload, self.config.app_settings.language.clone());
        }
    }

    /// Cycle `crown_tool_index` for `device_key` (stepping `-1` when `Shift` is
    /// held, `+1` otherwise), republishing any per-tool electromagnet tactile
    /// mode change and refreshing [`crate::crown_hud_overlay::CrownHudIndicator`].
    pub fn cycle_crown_tool(&mut self, device_key: Option<&str>) -> Option<usize> {
        self.cycle_crown_tool_step(device_key, openlogi_inject::is_shift_pressed())
    }

    /// Cycle `crown_tool_index` forward (`reverse = false`) or backward
    /// (`reverse = true`, `Shift + Tap` / `Shift + CycleCrownTool`), immediately
    /// updating the `0x4600` electromagnet spec when the newly selected tool
    /// uses a different [`openlogi_core::hid::CrownTactileMode`].
    pub fn cycle_crown_tool_step(
        &mut self,
        device_key: Option<&str>,
        reverse: bool,
    ) -> Option<usize> {
        let target_key = self
            .resolve_default_crown_device_key(device_key)
            .or_else(|| device_key.map(str::to_owned))?;
        let (_, tools, scope_key, app_name) = self.resolve_crown_scope(&target_key);
        if tools.is_empty() {
            return None;
        }
        let current = self
            .crown_tool_indices
            .get(&scope_key)
            .copied()
            .unwrap_or(0)
            % tools.len();
        let next = if reverse {
            (current + tools.len() - 1) % tools.len()
        } else {
            (current + 1) % tools.len()
        };
        self.crown_tool_indices.insert(scope_key, next);
        let updated_crown = self.effective_crown_for(&target_key);
        publish_arc_if_changed(
            &self.crown_touchpad_specs_tx,
            self.crown_touchpad_specs_for(),
        );
        if updated_crown.show_touch_hud
            && let Some(payload) = crate::crown_hud_overlay::build_crown_hud_payload(
                &tools,
                next,
                updated_crown.tactile_mode,
                app_name,
            )
        {
            let is_touching = self.crown_touching.get(&target_key).copied().unwrap_or(false);
            if is_touching {
                self.observable
                    .crown_hud()
                    .show_live(payload, self.config.app_settings.language.clone());
            } else {
                self.observable.crown_hud().show_for(
                    payload,
                    self.config.app_settings.language.clone(),
                    crate::crown_hud_overlay::CROWN_CYCLE_TOAST_DURATION,
                );
            }
        }
        Some(next)
    }

    /// Whether at least one enabled device in `config.toml` opts into the
    /// localhost `127.0.0.1:10134` Logi Craft SDK WebSocket bridge.
    #[must_use]
    pub fn any_crown_plugin_websocket_enabled(&self) -> bool {
        !self.panic_safe_mode
            && self.config.devices.iter().any(|(key, dev)| {
                self.config.device_enabled(key)
                    && dev
                        .crown
                        .as_ref()
                        .is_some_and(|crown| crown.enable_plugin_websocket)
            })
    }

    /// Current foreground application identifier, if any.
    #[must_use]
    pub fn foreground_app_id(&self) -> Option<String> {
        self.current_app.clone()
    }

    /// Resolve an online `0x1a01 Sensor3D`-capable presenter device `(config_key, route)`.
    #[must_use]
    pub fn resolve_sensor_3d_target(
        &self,
        device_key: Option<&str>,
    ) -> Option<(String, DeviceRoute)> {
        let dev = device_key
            .and_then(|key| {
                self.devices.iter().find(|d| {
                    d.config_key == key
                        && d.online
                        && d.route.is_some()
                        && d.capabilities.is_some_and(|c| c.sensor_3d)
                })
            })
            .or_else(|| {
                self.current_device().filter(|d| {
                    d.online && d.route.is_some() && d.capabilities.is_some_and(|c| c.sensor_3d)
                })
            })
            .or_else(|| {
                self.devices.iter().find(|d| {
                    d.online
                        && self.config.device_enabled(&d.config_key)
                        && d.route.is_some()
                        && d.capabilities.is_some_and(|c| c.sensor_3d)
                })
            })?;
        Some((dev.config_key.clone(), dev.route.clone()?))
    }

    /// Whether a capacitive single `Tap` on `device_key`'s Crown should cycle
    /// tools directly (`tap == Action::CycleCrownTool`, or `tap == Action::None`
    /// when `tools.len() >= 2`).
    pub fn try_cycle_crown_tool_on_tap(&mut self, device_key: &str) -> bool {
        let (crown, tools, _, _) = self.resolve_crown_scope(device_key);
        if crown.tap == Action::CycleCrownTool
            || (crown.tap == Action::None && tools.len() >= 2)
        {
            let _ = self.cycle_crown_tool(Some(device_key));
            return true;
        }
        false
    }

    /// Resolve the clamped [`openlogi_core::hid::TouchpadConfig`] for `device_key`.
    #[must_use]
    pub fn effective_touchpad_for(&self, device_key: &str) -> openlogi_core::hid::TouchpadConfig {
        self.config
            .devices
            .get(device_key)
            .and_then(|d| d.touchpad.clone())
            .unwrap_or_default()
            .clamped()
    }

    /// Look up a configured library Smart Action by `id`.
    #[must_use]
    pub fn smart_action(&self, id: &str) -> Option<openlogi_core::config::SmartAction> {
        self.config.smart_actions.get(id).cloned()
    }

    /// Whether global smooth scrolling is currently active (`Selective`).
    #[must_use]
    pub fn is_smooth_scroll_enabled(&self) -> bool {
        self.config
            .app_settings
            .effective_smooth_scroll_policy()
            .mode
            == openlogi_core::config::SmoothWheelMode::Selective
    }

    /// Current UI language override and clamped [`openlogi_core::config::BatteryAlertSettings`]
    /// for live battery-alert previews.
    #[must_use]
    pub fn battery_preview_context(
        &self,
    ) -> (Option<String>, openlogi_core::config::BatteryAlertSettings) {
        (
            self.config.app_settings.language.clone(),
            self.config.app_settings.battery_alerts.resolved(),
        )
    }

    /// Collect all enabled buttonless Smart Action global hotkeys `(id, combo)`.
    #[must_use]
    pub fn active_smart_action_hotkeys(&self) -> Vec<(String, openlogi_core::binding::KeyCombo)> {
        let mut out = Vec::new();
        for (id, action) in &self.config.smart_actions {
            if !action.enabled || action.steps.is_empty() {
                continue;
            }
            for trig in &action.triggers {
                if let openlogi_core::config::SmartActionTrigger::GlobalHotkey { shortcut } = trig {
                    out.push((id.clone(), shortcut.clone()));
                }
            }
        }
        out
    }

    /// Evaluate foreground-app Smart Action triggers (`Launched`, `Focused`,
    /// `Closed`) after [`Self::set_current_app`].
    pub fn take_due_app_smart_actions<F>(
        &mut self,
        is_app_running: F,
    ) -> Vec<openlogi_core::config::SmartAction>
    where
        F: Fn(&str) -> bool,
    {
        if self.panic_safe_mode {
            self.last_trigger_app.clone_from(&self.current_app);
            return Vec::new();
        }
        let prev = self.last_trigger_app.clone();
        let curr = self.current_app.clone();
        self.last_trigger_app.clone_from(&curr);
        let ids = self.app_triggers.on_foreground_transition(
            prev.as_deref(),
            curr.as_deref(),
            &self.config,
            is_app_running,
            std::time::Instant::now(),
        );
        ids.into_iter()
            .filter_map(|id| self.config.smart_actions.get(&id).cloned())
            .collect()
    }

    /// What each online, enabled keypad's LCD keys should show: the glyph of
    /// the action each grid key is bound to, or nothing for an unbound key -
    /// the same effective bindings (per-app overlay included) the keyboard
    /// capture session dispatches, under the same "bound" rule.
    ///
    /// Only a device whose panel the registry describes qualifies; no kind
    /// gate stands in for that identity fact.
    fn key_display_specs_for(&self) -> Vec<KeyDisplaySpec> {
        self.devices
            .iter()
            .filter(|dev| dev.online && self.config.device_enabled(&dev.config_key))
            .filter_map(|dev| {
                let route = dev.route.clone()?;
                let display = key_display_for(&route)?;
                let bindings = self.current_page_of(
                    &dev.config_key,
                    &self.foreground_key_bindings(&dev.config_key),
                );
                let faces = GridKey::ALL
                    .into_iter()
                    .map(|key| (key, key_face(bindings.get(&ButtonId::grid(key)))))
                    .collect();
                let generation = self.panel_generations.get(&route).copied().unwrap_or(0);
                Some(KeyDisplaySpec {
                    route,
                    display,
                    generation,
                    faces,
                })
            })
            .collect()
    }

    /// Hand Flow its configuration and the devices it may move. Both
    /// updates are no-ops when nothing changed.
    fn publish_flow(&self) {
        self.shared
            .flow
            .update_app_settings(&self.config.app_settings);
        self.shared.flow.update_config(&self.config.flow);
        self.shared.flow.update_devices(
            self.devices
                .iter()
                .filter_map(Self::flow_inventory_device)
                .collect(),
        );
    }

    /// One device as Flow sees it, keyed like [`Self::capture_identity`].
    fn flow_inventory_device(dev: &AgentDevice) -> Option<InventoryDevice> {
        let identity = DeviceIdentity::from_parts(dev.serial.as_deref(), dev.unit_id);
        let key = canonical_device_key(&stable_id(dev), Some(&identity))
            .or_else(|| PhysicalDeviceKey::parse(&dev.config_key))?;
        Some(InventoryDevice {
            key,
            route: dev.route.clone(),
            serial: dev.serial.clone(),
            unit_id: dev.unit_id,
            kind: dev.kind,
            online: dev.online,
            supports_change_host: dev
                .capabilities
                .is_some_and(|caps| caps.change_host || caps.easy_switch),
            supports_hosts_info: dev.capabilities.is_some_and(|caps| caps.easy_switch),
        })
    }

    fn publish_capture_plans(&self) {
        publish_arc_if_changed(&self.capture_plans_tx, self.capture_publication());
    }

    /// Rewrite the per-device DPI-cycle map for every online device,
    /// preserving a device's live cycle index (and lazily discovered
    /// capabilities) across rebuilds whose presets did not change - a config
    /// reload must not snap DPI back to `preset[0]`.
    fn rebuild_dpi_cycles(&self, selected: Option<&str>) {
        let Ok(mut guard) = self.shared.dpi_cycle.write() else {
            warn!("dpi_cycle lock poisoned - rebuild skipped");
            return;
        };
        let mut by_key = std::collections::HashMap::new();
        for dev in self
            .devices
            .iter()
            .filter(|dev| dev.online && self.config.device_enabled(&dev.config_key))
        {
            let Some(route) = dev.route.clone() else {
                continue;
            };
            let mut presets = self.config.dpi_presets(&dev.config_key);
            if presets.is_empty()
                && let Some(layout) = GamingLayout::for_model_key(&dev.model_key)
            {
                presets = layout
                    .stock_dpi_presets
                    .iter()
                    .copied()
                    .map(Dpi::new)
                    .collect();
            }
            let committed = configured_dpi_for_app(&self.config, dev, self.mouse_context().0);
            let previous = guard
                .by_key
                .get(&dev.config_key)
                .filter(|state| state.committed == committed);
            let current = previous.map_or(committed, |state| state.current);
            let before_shift = guard
                .by_key
                .get(&dev.config_key)
                .map_or_else(Default::default, |state| state.before_shift.clone());
            let nearest = current.and_then(|dpi| crate::dpi::nearest_preset(&presets, dpi));
            let same_presets = previous.filter(|state| state.presets == presets);
            by_key.insert(
                dev.config_key.clone(),
                DpiCycleState {
                    index: same_presets.map_or_else(|| nearest.unwrap_or(0), |state| state.index),
                    capabilities: same_presets.and_then(|state| state.capabilities.clone()),
                    presets,
                    target: Some(route),
                    current,
                    committed,
                    before_shift,
                },
            );
        }
        guard.selected = selected.map(str::to_owned);
        guard.by_key = by_key;
    }

    /// Publish every online, enabled mouse whose speed OpenLogi sets, for
    /// the precision button. The precision mode of each mouse is kept.
    fn publish_pointer_speeds(&self, selected: Option<&str>) {
        self.shared
            .pointer_speeds
            .publish(selected, self.speed_mice());
    }

    /// Every online, enabled mouse whose speed OpenLogi sets, with how it
    /// sets it and the value saved for it.
    fn speed_mice(&self) -> impl Iterator<Item = SpeedMouse> + '_ {
        let (app, _) = self.mouse_context();
        self.devices
            .iter()
            .filter(|dev| dev.online && self.config.device_enabled(&dev.config_key))
            .filter_map(move |dev| {
                Some(SpeedMouse {
                    key: dev.config_key.clone(),
                    route: dev.route.clone()?,
                    saved: devices::saved_speed_for_app(&self.config, dev, app)?,
                })
            })
    }

    /// Capture plans for enabled devices, and a route for every online device.
    ///
    /// A `0x1b04` control has one owner per device. The keyboard session owns
    /// every control the keyboard spec names, so those are released from the
    /// keyboard's own plan here: a hand-edited `Back = ...` on a K380 would
    /// otherwise have both sessions divert the multiplatform Back key
    /// (`0x00bd`, a [`BACK_CIDS`](openlogi_hid::reprog_controls::BACK_CIDS)
    /// member), each reading the other's diverted state back as "original".
    ///
    /// Disabled devices are omitted from the plans so capture leaves them
    /// native. Their route is still published: a restore owed from an earlier
    /// handoff has to follow the mouse after capture stops.
    fn capture_publication(&self) -> CapturePublication {
        if self.panic_safe_mode {
            let mut routes = BTreeMap::new();
            for dev in &self.devices {
                if let Some((physical_key, route)) = Self::capture_identity(dev) {
                    routes.entry(physical_key).or_insert(route);
                }
            }
            return CapturePublication::new(Vec::new(), routes);
        }
        let keyboards = self.keyboard_specs_for();
        let mut plans = Vec::new();
        let mut routes = BTreeMap::new();
        for dev in &self.devices {
            let Some((physical_key, route)) = Self::capture_identity(dev) else {
                continue;
            };
            routes
                .entry(physical_key.clone())
                .or_insert_with(|| route.clone());
            if self.sanitizing_routes.contains(&route)
                || !self.config.device_enabled(&dev.config_key)
            {
                continue;
            }
            let rearm_generation = self
                .capture_route_generations
                .get(&route)
                .copied()
                .unwrap_or(0);
            let (app, pointer_target) = if dev.kind.is_keyboard_family() {
                (self.current_app.as_deref(), None)
            } else {
                self.mouse_context()
            };
            let layout = GamingLayout::for_model_key(&dev.model_key);
            let mut plan = plan_for_device(
                &self.config,
                PlanDevice {
                    physical_key,
                    config_key: &dev.config_key,
                    route,
                    layout,
                },
                app,
                rearm_generation,
                self.os_mouse_hook_available,
            );
            plan.dispatch.pointer =
                self.pointer_selection(Some(&dev.config_key), app, pointer_target);
            plan.dispatch.invert_wheel = wheel_inverted(&self.config, dev, app);
            plan.target.spec.divert_main_wheel = if self.pointer_context.elevated_above_self {
                None
            } else {
                main_wheel_divert(&self.config, dev, self.os_mouse_hook_available, app)
            };
            plan.target.spec.enable_hardware_telemetry = dev
                .capabilities
                .is_some_and(|caps| caps.has_hardware_telemetry());
            let mut plan = plan.with_onboard(&self.config, layout);
            if let Some(keyboard) = keyboards
                .iter()
                .find(|keyboard| keyboard.route == plan.target.route)
            {
                plan.release_controls(&keyboard.wanted);
            }
            plans.push(plan);
        }
        CapturePublication::new(plans, routes)
    }

    /// Enable serialized cold-start orphaned-diversion sanitization so capture
    /// sessions never arm until a newly discovered route's sanitizer completes.
    pub fn enable_cold_start_sanitizer(&mut self) {
        self.cold_start_sanitizer_enabled = true;
    }

    /// Drain newly discovered routes that need cold-start hardware sanitization
    /// before their capture sessions and volatile wheel settings may arm.
    pub fn take_pending_cold_start_sanitizes(&mut self) -> Vec<DeviceRoute> {
        std::mem::take(&mut self.pending_sanitize_routes)
    }

    /// Mark `route`'s cold-start sanitizer pass complete, immediately applying
    /// deferred volatile settings and publishing capture plans for any device
    /// currently online on `route`.
    pub fn complete_cold_start_sanitize(&mut self, route: &DeviceRoute) {
        if !self.sanitizing_routes.remove(route) {
            return;
        }
        let matching_indices: Vec<usize> = self
            .devices
            .iter()
            .enumerate()
            .filter(|(_, dev)| dev.route.as_ref() == Some(route))
            .map(|(idx, _)| idx)
            .collect();
        if matching_indices.is_empty() {
            return;
        }
        self.sanitized_routes.insert(route.clone());
        for idx in matching_indices {
            if self.devices[idx].online {
                self.reapply_volatile_settings(&self.devices[idx], &self.devices);
            }
        }
        self.rebuild();
        self.apply_native_wheel_modes();
    }

    /// Replace the shared local hardware telemetry store before watchers arm
    /// (production opens `<data_dir>/hardware_telemetry.json`; tests stay
    /// hermetic in memory).
    pub fn set_telemetry_store(&mut self, store: crate::telemetry::HardwareTelemetryStore) {
        self.shared.telemetry = store;
    }

    /// Resolve `route` to the stable `config_key` used by
    /// [`HardwareTelemetryStore`](crate::telemetry::HardwareTelemetryStore).
    #[must_use]
    pub fn telemetry_device_key(&self, route: &DeviceRoute) -> String {
        self.devices
            .iter()
            .find(|dev| dev.online && dev.route.as_ref() == Some(route))
            .or_else(|| {
                self.devices
                    .iter()
                    .find(|dev| dev.route.as_ref() == Some(route))
            })
            .map_or_else(|| route.to_string(), |dev| dev.config_key.clone())
    }

    /// Physical key and route of one online HID++ 2.0 device inventory can still address.
    fn capture_identity(dev: &AgentDevice) -> Option<(PhysicalDeviceKey, DeviceRoute)> {
        if !dev.online || !is_hidpp_device(dev) || dev.hidpp10 {
            return None;
        }
        let route = dev.route.clone()?;
        let identity = DeviceIdentity::from_parts(dev.serial.as_deref(), dev.unit_id);
        let physical_key = canonical_device_key(&stable_id(dev), Some(&identity))
            .or_else(|| PhysicalDeviceKey::parse(&dev.config_key))?;
        Some((physical_key, route))
    }

    /// Publish whether the OS movement hook is currently usable.
    ///
    /// HID++ Back/Forward diversion follows this state as a fail-open policy:
    /// if the mouse-remapping hook is unavailable, side buttons remain native.
    /// Other HID++-only controls remain captured independently.
    pub fn set_os_mouse_hook_available(&mut self, available: bool) {
        if self.os_mouse_hook_available == available {
            return;
        }
        self.os_mouse_hook_available = available;
        self.publish_capture_plans();
        let key = self.current_key();
        if available {
            self.apply_native_wheel_modes();
            self.publish_scroll_inversion(key);
        } else {
            self.publish_scroll_inversion(key);
            self.apply_native_wheel_modes();
        }
        self.publish_scroll_policy();
    }

    /// Apply a fresh inventory snapshot. Always refreshes the snapshot the IPC
    /// `inventory()` poll serves (battery / online state changes without
    /// altering the device *set*), but only re-picks the selection and rebuilds
    /// the shared maps when the device set or runtime selection changed -
    /// `rebuild()` is driven by `config_key` + route and resets the live
    /// DPI-cycle index, so running it on every steady reconciliation
    /// would snap DPI back to `preset[0]` (and burn three `RwLock` writes)
    /// for nothing.
    pub fn refresh_inventory(
        &mut self,
        inventories: &[DeviceInventory],
        standalone: &[StandaloneDevice],
        hid_open_failures: bool,
    ) {
        self.refresh_inventory_inner(inventories, standalone, hid_open_failures, false);
    }

    /// Apply the inventory pass whose delayed purpose is confirming volatile
    /// settings. Only this path consumes one bounded confirmation attempt;
    /// ordinary HID and hotplug snapshots may arrive much sooner and must not
    /// exhaust the retry run while a device's feature path is still booting.
    pub fn refresh_inventory_for_settings_confirmation(
        &mut self,
        inventories: &[DeviceInventory],
        standalone: &[StandaloneDevice],
        hid_open_failures: bool,
    ) {
        self.refresh_inventory_inner(inventories, standalone, hid_open_failures, true);
    }

    #[expect(
        clippy::too_many_lines,
        reason = "inventory refresh coordinates cold-start sanitization, capture plans, and reapply in one pass"
    )]
    fn refresh_inventory_inner(
        &mut self,
        inventories: &[DeviceInventory],
        standalone: &[StandaloneDevice],
        hid_open_failures: bool,
        confirm_reapply: bool,
    ) {
        let was_ready = matches!(self.inventory, InventoryState::Ready { .. });
        // Even an empty snapshot is a *completed* enumeration - the watcher
        // skips failed ticks - so the device set is now known either way (and
        // a recovered backend upgrades `Unavailable` back to live data).
        self.inventory = InventoryState::Ready {
            inventories: inventories.to_vec(),
            standalone: standalone.to_vec(),
            hid_open_failures,
        };
        self.publish_inventory();
        let devices = build_devices(&self.config, inventories, standalone);
        let hidpp10_wpids: HashMap<DeviceRoute, u16> = devices
            .iter()
            .filter(|dev| dev.hidpp10)
            .filter_map(|dev| Some((dev.route.clone()?, dev.wpid?)))
            .collect();
        self.shared.set_hidpp10_wpids(hidpp10_wpids);
        // Retire departing routes before forgetting them. Offline routes that
        // remain in inventory still observe config changes without doing I/O.
        for old in &self.devices {
            if let Some(route) = &old.route
                && !devices.iter().any(|dev| same_device_lifecycle(old, dev))
            {
                self.shared.disabled_keys_order.retire(route);
            }
        }
        self.disabled_keys_recovery =
            carry_lifecycle_budgets(&self.devices, &devices, &self.disabled_keys_recovery);
        for dev in &devices {
            self.sync_disabled_keys_policy(dev);
        }
        self.announce_low_batteries(&devices);
        // Before any cookie plan below: a keyboard that goes to sleep or
        // leaves later keeps its byte for the clears and links that name it.
        self.follower_cookies().remember_leads(&devices);
        // Volatile settings (lighting colour, sensor DPI, SmartShift, native
        // wheel mode) live in device RAM and reset on a power cycle. Every
        // reconnect shape re-applies the persisted values (#189): a first
        // sighting, a replug (new route), a wake from device sleep
        // (offline->online), or - via the forced budget - a system wake, a
        // device's own `0x1d4b` reconnect broadcast, or a channel the
        // enumerator replaced after retiring it, where none of those
        // transitions are observable.
        let forced = std::mem::take(&mut self.forced_reapply);
        let next_current = pick_current(&devices, self.config.selected_device());
        self.rearm_capture_routes(&devices, forced);
        self.repaint_panels(&devices, forced.budget().is_some());
        // Manual cancellation can happen long after the boot/reconnect ladder
        // drained. Its owner requests only a Disable Keys recovery, and does
        // not consume a request while a successor still owns the setting.
        for dev in &devices {
            if dev.online
                && let Some(route) = &dev.route
                && self.shared.disabled_keys_order.schedule_recovery(route)
            {
                self.disabled_keys_recovery
                    .entry(stable_id(dev))
                    .and_modify(|remaining| {
                        *remaining = (*remaining).max(VOLATILE_REAPPLY_CONFIRM_RETRIES);
                    })
                    .or_insert(VOLATILE_REAPPLY_CONFIRM_RETRIES);
            }
        }
        let disabled_keys_recovery = std::mem::take(&mut self.disabled_keys_recovery);
        let (disabled_keys_targets, next_disabled_keys_recovery) =
            plan_disabled_keys_recovery(&devices, &disabled_keys_recovery, confirm_reapply);
        self.disabled_keys_recovery = next_disabled_keys_recovery;
        let followup = std::mem::take(&mut self.reapply_followup);
        let (targets, next_followup) = plan_reapply(
            &self.devices,
            &devices,
            &followup,
            forced.budget(),
            confirm_reapply,
        );
        self.reapply_followup = next_followup;
        // A keyboard switched to another platform on the device (a platform
        // key combination) is put back, as Logi Options+ does on its
        // platform-change report. So is one whose `0x4531` support shows up
        // only after it came online. A reapply below already covers both.
        let mut layout_checks = settings_moved(&self.devices, &devices);
        layout_checks.extend(os_layout_appeared(&self.devices, &devices));
        layout_checks.sort_unstable();
        layout_checks.dedup();
        for idx in layout_checks {
            if !targets.contains(&idx) {
                self.keep_os_layout(&devices[idx]);
            }
        }
        // Cold-start sanitizer: on the first sighting of each online HID++
        // route with `0x1b04` or wheel diversion features, queue a sanitizer
        // pass and hold back capture plans + volatile wheel writes on that
        // route until [`Self::complete_cold_start_sanitize`] finishes. Never
        // spawn an uncoordinated sanitizer concurrently with capture sessions.
        self.sanitized_routes
            .retain(|route| devices.iter().any(|dev| dev.route.as_ref() == Some(route)));
        self.sanitizing_routes
            .retain(|route| devices.iter().any(|dev| dev.route.as_ref() == Some(route)));
        self.pending_sanitize_routes
            .retain(|route| devices.iter().any(|dev| dev.route.as_ref() == Some(route)));
        if self.cold_start_sanitizer_enabled {
            for dev in &devices {
                if dev.online
                    && is_hidpp_device(dev)
                    && !dev.hidpp10
                    && let Some(route) = &dev.route
                    && dev
                        .capabilities
                        .is_some_and(|caps| caps.buttons || caps.hires_wheel || caps.thumbwheel)
                    && !self.sanitized_routes.contains(route)
                    && self.sanitizing_routes.insert(route.clone())
                {
                    self.pending_sanitize_routes.push(route.clone());
                }
            }
        }
        for &idx in &targets {
            if devices[idx]
                .route
                .as_ref()
                .is_some_and(|route| self.sanitizing_routes.contains(route))
            {
                continue;
            }
            self.reapply_volatile_settings(&devices[idx], &devices);
        }
        self.drive_disabled_keys_recovery(&devices, &targets, &disabled_keys_targets);
        if was_ready || !self.devices.is_empty() {
            self.announce_device_connections(&devices);
        }
        let changed = next_current != self.current
            || devices.len() != self.devices.len()
            || devices.iter().zip(&self.devices).any(|(a, b)| {
                a.config_key != b.config_key
                    || a.route != b.route
                    || a.capabilities != b.capabilities
                    || a.light_capabilities != b.light_capabilities
                    || a.hidpp10 != b.hidpp10
                    || a.wpid != b.wpid
                    || a.divertable_cids != b.divertable_cids
                    || a.is_legacy_usb_hid != b.is_legacy_usb_hid
            });
        if !changed {
            // Same set, routes, and runtime selection - but keep the fresh
            // `online` flags, or a device that woke this tick would read as a
            // transition forever. The runtime views key on `online`, so
            // republish them even here or a woken device would get neither its
            // capture session nor its DPI-cycle slot. A rearm generation bump
            // also lands through this republish.
            self.devices = devices;
            self.publish_device_runtime();
            return;
        }
        self.devices = devices;
        self.current = next_current;
        self.rebuild();
    }

    /// Start each planned Disable Keys recovery and announce it to clients,
    /// then close the recovery of every online keyboard that no longer needs
    /// one. A keyboard in `volatile_targets` already queued its write.
    fn drive_disabled_keys_recovery(
        &mut self,
        devices: &[AgentDevice],
        volatile_targets: &[usize],
        recovery_targets: &[usize],
    ) {
        let mut recovery_started = false;
        for &idx in recovery_targets {
            let Some(route) = &devices[idx].route else {
                continue;
            };
            if !volatile_targets.contains(&idx) {
                let _ = self.shared.reapply_disabled_keys(route);
            }
            bump_settings_epoch(&mut self.settings_epochs, route);
            recovery_started = true;
        }
        // Each recovery write above already holds its place in the keyboard's
        // queue, so a client's next read waits for it and sees the result.
        if recovery_started {
            self.publish_inventory();
        }
        for dev in devices {
            if dev.online
                && !self.disabled_keys_recovery.contains_key(&stable_id(dev))
                && let Some(route) = &dev.route
            {
                self.shared.disabled_keys_order.finish_recovery(route);
            }
        }
    }

    /// Whether device settings still need a delayed inventory confirmation.
    #[must_use]
    pub fn needs_reapply_confirmation(&self) -> bool {
        !self.reapply_followup.is_empty() || !self.disabled_keys_recovery.is_empty()
    }

    /// Show a lock key a keyboard turned on or off, unless the user turned the
    /// indicator off or this platform gives the key no meaning.
    pub fn announce_lock_key(&mut self, change: LockKeyChange) {
        if self
            .legacy_lock_keys
            .record_hidpp_4220(change, std::time::Instant::now())
        {
            self.announce_lock_key_inner(change);
        }
    }

    fn announce_lock_key_inner(&self, change: LockKeyChange) {
        let key_name = match change.key {
            openlogi_core::device::LockKey::CapsLock => "Caps Lock",
            openlogi_core::device::LockKey::NumLock => "Num Lock",
            openlogi_core::device::LockKey::ScrollLock => "Scroll Lock",
        };
        let state_word = if change.engaged { "On" } else { "Off" };
        let signal = PopupSignalContext {
            trigger: PopupTriggerKind::LockKeyChanged,
            active: Some(change.engaged),
            state_label: state_word.into(),
            device: None,
            app: None,
            value: Some(key_name.into()),
            default_title: format!("{key_name}: {state_word}"),
            subtitle: None,
        };
        if self.config.app_settings.hud_advanced_mode
            && self.observable.status_toast().announce_signal(
                &self.config.app_settings,
                &signal,
                StatusToastIcon::LockKey,
                false,
            )
        {
            return;
        }
        if self
            .observable
            .lock_keys()
            .announce(change, &self.config.app_settings)
        {
            debug!(?change, "showing a lock key");
        }
    }

    /// Whether at least one paired non-`0x4220` Logitech keyboard (`HID++ 1.0`
    /// or standalone `UsbHidOnly` keyboard) is currently online and enabled.
    #[must_use]
    pub fn has_online_legacy_lock_key_keyboard(&self) -> bool {
        self.devices.iter().any(|dev| {
            dev.online
                && dev.kind == DeviceKind::Keyboard
                && (dev.hidpp10 || dev.is_legacy_usb_hid)
                && self.config.device_enabled(&dev.config_key)
        })
    }

    /// Handle an OS keyboard-hook lock-key observation (`VK_CAPITAL`,
    /// `VK_NUMLOCK`, `VK_SCROLL`) for legacy keyboards when no `0x4220`
    /// broadcast arrived within `250 ms`.
    pub fn observe_os_lock_key_fallback(
        &mut self,
        key: openlogi_core::device::LockKey,
        engaged: bool,
        now: std::time::Instant,
    ) -> bool {
        let has_legacy = self.has_online_legacy_lock_key_keyboard();
        if let Some(change) = self.legacy_lock_keys.observe_os_toggle(
            key,
            engaged,
            now,
            self.config.app_settings.lock_key_notifications,
            has_legacy,
        ) {
            self.announce_lock_key_inner(change);
            true
        } else {
            false
        }
    }

    /// Announce a hardware Fn-lock toggle (`Fn+Esc` or action).
    pub fn announce_fn_lock_changed(&self, fn_lock: bool) {
        let state_word = if fn_lock { "On" } else { "Off" };
        let signal = PopupSignalContext {
            trigger: PopupTriggerKind::FnLockChanged,
            active: Some(fn_lock),
            state_label: state_word.into(),
            device: None,
            app: None,
            value: Some(state_word.into()),
            default_title: format!("Fn Lock: {state_word}"),
            subtitle: None,
        };
        let _ = self.observable.status_toast().announce_signal(
            &self.config.app_settings,
            &signal,
            StatusToastIcon::LockKey,
            self.config.app_settings.popup_events.fn_lock,
        );
    }

    /// Announce a global microphone mute state change.
    pub fn announce_mic_mute_changed(&self, muted: bool) {
        let state_word = if muted { "Muted" } else { "Unmuted" };
        let icon = if muted {
            StatusToastIcon::MicrophoneOff
        } else {
            StatusToastIcon::Microphone
        };
        let signal = PopupSignalContext {
            trigger: PopupTriggerKind::MicMuteChanged,
            active: Some(muted),
            state_label: state_word.into(),
            device: None,
            app: None,
            value: Some(state_word.into()),
            default_title: format!("Microphone: {state_word}"),
            subtitle: None,
        };
        let _ = self.observable.status_toast().announce_signal(
            &self.config.app_settings,
            &signal,
            icon,
            self.config.app_settings.popup_events.mic_mute,
        );
    }

    fn resolve_keyboard_target(
        &self,
        device_key: Option<&str>,
        predicate: impl Fn(&Capabilities) -> bool,
    ) -> Option<(String, DeviceRoute)> {
        if let Some(key) = device_key
            && let Some(dev) = self
                .devices
                .iter()
                .find(|d| d.config_key == key && d.online && d.route.is_some())
            && let Some(route) = dev.route.clone()
        {
            return Some((dev.config_key.clone(), route));
        }
        if let Some(dev) = self.current_device().filter(|d| {
            d.online
                && d.route.is_some()
                && d.kind.is_keyboard_family()
                && d.capabilities.as_ref().is_some_and(&predicate)
        }) && let Some(route) = dev.route.clone()
        {
            return Some((dev.config_key.clone(), route));
        }
        self.devices
            .iter()
            .find(|d| {
                d.online
                    && self.config.device_enabled(&d.config_key)
                    && d.route.is_some()
                    && d.capabilities.as_ref().is_some_and(&predicate)
            })
            .or_else(|| {
                self.devices.iter().find(|d| {
                    d.online
                        && self.config.device_enabled(&d.config_key)
                        && d.route.is_some()
                        && d.kind.is_keyboard_family()
                })
            })
            .and_then(|d| Some((d.config_key.clone(), d.route.clone()?)))
    }

    /// Cycle the firing or active keyboard's `0x1982` backlight effect in the
    /// background and flash a status toast when applied.
    pub fn cycle_backlight_effect_for_action(&self, device_key: Option<&str>) {
        if self.shared.is_dfu_quiescent() {
            return;
        }
        let Some((key, route)) = self.resolve_keyboard_target(device_key, |caps| caps.backlight)
        else {
            debug!("cycle backlight effect ignored - no online keyboard found");
            return;
        };
        let dev_name = self.display_name_for_key(&key);
        let observable = Arc::clone(&self.observable);
        let app_settings = self.config.app_settings.clone();
        self.shared
            .device(&route)
            .detach("cycle backlight effect", move |channel| async move {
                let state = openlogi_hid::get_backlight_on(&channel).await?;
                let next = next_backlight_effect(state.effect, state.supported_effects);
                let updated =
                    openlogi_hid::update_backlight_on(&channel, BacklightChange::Effect(next))
                        .await?;
                let effect_label = backlight_effect_label(updated.effect);
                let signal = PopupSignalContext {
                    trigger: PopupTriggerKind::BacklightChanged,
                    active: Some(updated.effect != BacklightEffect::None),
                    state_label: effect_label.to_string(),
                    device: Some(dev_name.clone()),
                    app: None,
                    value: Some(effect_label.to_string()),
                    default_title: format!("Backlight effect: {effect_label}"),
                    subtitle: Some(dev_name),
                };
                let _ = observable.status_toast().announce_signal(
                    &app_settings,
                    &signal,
                    StatusToastIcon::Backlight,
                    app_settings.popup_events.backlight,
                );
                Ok(())
            });
    }

    /// Set the firing or active keyboard's `0x1982` backlight brightness level
    /// directly from a Smart Action [`openlogi_core::config::DeviceWorkflowOp`].
    pub fn set_backlight_level_for_action(&self, device_key: Option<&str>, level: u8) {
        if self.shared.is_dfu_quiescent() {
            return;
        }
        let Some((key, route)) = self.resolve_keyboard_target(device_key, |caps| caps.backlight)
        else {
            return;
        };
        let dev_name = self.display_name_for_key(&key);
        let observable = Arc::clone(&self.observable);
        let app_settings = self.config.app_settings.clone();
        self.shared
            .device(&route)
            .detach("set backlight level", move |channel| async move {
                let state = openlogi_hid::get_backlight_on(&channel).await?;
                let max_level = state.nb_levels.saturating_sub(1);
                let clamped = level.min(max_level);
                let updated =
                    openlogi_hid::update_backlight_on(&channel, BacklightChange::Level(clamped))
                        .await?;
                let out_max = updated.nb_levels.saturating_sub(1);
                let state_word = if updated.enabled && updated.current_level > 0 {
                    "On"
                } else {
                    "Off"
                };
                let signal = PopupSignalContext {
                    trigger: PopupTriggerKind::BacklightChanged,
                    active: Some(updated.enabled && updated.current_level > 0),
                    state_label: state_word.into(),
                    device: Some(dev_name.clone()),
                    app: None,
                    value: Some(format!("{}/{}", updated.current_level, out_max)),
                    default_title: format!("Backlight: {}/{}", updated.current_level, out_max),
                    subtitle: Some(dev_name),
                };
                let _ = observable.status_toast().announce_signal(
                    &app_settings,
                    &signal,
                    StatusToastIcon::Backlight,
                    app_settings.popup_events.backlight,
                );
                Ok(())
            });
    }

    /// Set the firing or active keyboard's `0x1982` backlight effect preset
    /// directly from a Smart Action [`openlogi_core::config::DeviceWorkflowOp`].
    pub fn set_backlight_effect_for_action(
        &self,
        device_key: Option<&str>,
        preset: openlogi_core::config::BacklightEffectPreset,
    ) {
        if self.shared.is_dfu_quiescent() {
            return;
        }
        let Some((_key, route)) = self.resolve_keyboard_target(device_key, |caps| caps.backlight)
        else {
            return;
        };
        let target = match preset {
            openlogi_core::config::BacklightEffectPreset::Static => BacklightEffect::Static,
            openlogi_core::config::BacklightEffectPreset::Breathing => BacklightEffect::Breathing,
            openlogi_core::config::BacklightEffectPreset::Contrast => BacklightEffect::Contrast,
            openlogi_core::config::BacklightEffectPreset::Reaction => BacklightEffect::Reaction,
            openlogi_core::config::BacklightEffectPreset::Random => BacklightEffect::Random,
            openlogi_core::config::BacklightEffectPreset::Waves => BacklightEffect::Waves,
        };
        self.shared
            .device(&route)
            .detach("set backlight effect", move |channel| async move {
                let _ =
                    openlogi_hid::update_backlight_on(&channel, BacklightChange::Effect(target))
                        .await?;
                Ok(())
            });
    }

    /// Play a `0x19b0` haptic waveform on the firing or active haptic-capable
    /// device from a Smart Action [`openlogi_core::config::DeviceWorkflowOp`].
    pub fn play_haptic_for_action(&self, device_key: Option<&str>, waveform_id: u8) {
        if self.shared.is_dfu_quiescent() {
            return;
        }
        let target_route = device_key
            .and_then(|k| {
                self.devices.iter().find(|d| {
                    d.online
                        && d.config_key == k
                        && d.capabilities.is_some_and(|c| c.haptic_feedback)
                })
            })
            .or_else(|| {
                self.devices.iter().find(|d| {
                    d.online
                        && self.config.device_enabled(&d.config_key)
                        && d.capabilities.is_some_and(|c| c.haptic_feedback)
                })
            })
            .and_then(|d| d.route.clone());
        let Some(route) = target_route else {
            return;
        };
        let waveform = openlogi_hid::HapticWaveform::try_from(waveform_id)
            .unwrap_or(openlogi_hid::HapticWaveform::DampStateChange);
        self.shared
            .device(&route)
            .detach("play smart action haptic", move |channel| async move {
                openlogi_hid::play_haptic_on(&channel, waveform).await?;
                Ok(())
            });
    }

    /// Step the firing or active keyboard's `0x1982` backlight brightness level
    /// up or down in the background and flash a status toast (or inhibited
    /// backlight indicator when ambient light saturation or low-battery power
    /// save suppresses illumination).
    pub fn step_backlight_level_for_action(&self, device_key: Option<&str>, up: bool) {
        if self.shared.is_dfu_quiescent() {
            return;
        }
        let Some((key, route)) = self.resolve_keyboard_target(device_key, |caps| caps.backlight)
        else {
            debug!(
                up,
                "step backlight level ignored - no online keyboard found"
            );
            return;
        };
        let battery_pct = self
            .devices
            .iter()
            .find(|d| d.config_key == key && d.online)
            .and_then(|d| d.battery.as_ref())
            .and_then(|b| b.percentage);
        let dev_name = self.display_name_for_key(&key);
        let observable = Arc::clone(&self.observable);
        let app_settings = self.config.app_settings.clone();
        let indicator_duration = self.hud_indicator_duration();
        self.shared
            .device(&route)
            .detach("step backlight level", move |channel| async move {
                let state = openlogi_hid::get_backlight_on(&channel).await?;
                if let Some(reason) =
                    backlight_inhibit_reason(state.status, state.power_save, battery_pct)
                {
                    if app_settings.popup_events.backlight {
                        observable.backlight_overlay().show_inhibited_for(
                            state.nb_levels,
                            reason,
                            app_settings.language.clone(),
                            indicator_duration,
                        );
                    }
                    return Ok(());
                }
                let max_level = state.nb_levels.saturating_sub(1);
                let next_level = if up {
                    state.current_level.saturating_add(1).min(max_level)
                } else {
                    state.current_level.saturating_sub(1)
                };
                let updated =
                    openlogi_hid::update_backlight_on(&channel, BacklightChange::Level(next_level))
                        .await?;
                if let Some(reason) =
                    backlight_inhibit_reason(updated.status, updated.power_save, battery_pct)
                {
                    if app_settings.popup_events.backlight {
                        observable.backlight_overlay().show_inhibited_for(
                            updated.nb_levels,
                            reason,
                            app_settings.language.clone(),
                            indicator_duration,
                        );
                    }
                    return Ok(());
                }
                let out_max = updated.nb_levels.saturating_sub(1);
                let state_word = if updated.enabled && updated.current_level > 0 {
                    "On"
                } else {
                    "Off"
                };
                let signal = PopupSignalContext {
                    trigger: PopupTriggerKind::BacklightChanged,
                    active: Some(updated.enabled && updated.current_level > 0),
                    state_label: state_word.into(),
                    device: Some(dev_name.clone()),
                    app: None,
                    value: Some(format!("{}/{}", updated.current_level, out_max)),
                    default_title: format!("Backlight: {}/{}", updated.current_level, out_max),
                    subtitle: Some(dev_name),
                };
                let _ = observable.status_toast().announce_signal(
                    &app_settings,
                    &signal,
                    StatusToastIcon::Backlight,
                    app_settings.popup_events.backlight,
                );
                Ok(())
            });
    }

    /// Toggle Fn-lock on the firing or active keyboard in the background and
    /// flash a status toast when applied.
    pub fn toggle_fn_lock_for_action(&self, device_key: Option<&str>) {
        if self.shared.is_dfu_quiescent() {
            return;
        }
        let Some((key, route)) = self.resolve_keyboard_target(device_key, |caps| caps.fn_lock)
        else {
            debug!("toggle Fn-lock ignored - no online keyboard found");
            return;
        };
        let dev_name = self.display_name_for_key(&key);
        let observable = Arc::clone(&self.observable);
        let app_settings = self.config.app_settings.clone();
        self.shared
            .keyboard_device(&route)
            .detach("toggle Fn-lock", move |channel| async move {
                let current = openlogi_hid::get_fn_lock_on(&channel).await?;
                let next = !current.fn_lock;
                let updated = openlogi_hid::set_fn_lock_on(&channel, next).await?;
                let state_word = if updated.fn_lock { "On" } else { "Off" };
                let signal = PopupSignalContext {
                    trigger: PopupTriggerKind::FnLockChanged,
                    active: Some(updated.fn_lock),
                    state_label: state_word.into(),
                    device: Some(dev_name.clone()),
                    app: None,
                    value: Some(state_word.into()),
                    default_title: format!("Fn Lock: {state_word}"),
                    subtitle: Some(dev_name),
                };
                let _ = observable.status_toast().announce_signal(
                    &app_settings,
                    &signal,
                    StatusToastIcon::LockKey,
                    app_settings.popup_events.fn_lock,
                );
                Ok(())
            });
    }

    /// Announce a smooth-scrolling toggle (On/Off), honoring both Advanced Mode
    /// rules and the built-in `popup_events.smooth_scroll` toggle.
    pub fn announce_smooth_scroll(&self, enabled: bool) {
        let state_word = if enabled { "On" } else { "Off" };
        let signal = PopupSignalContext {
            trigger: PopupTriggerKind::SmoothScrollChanged,
            active: Some(enabled),
            state_label: state_word.into(),
            device: None,
            app: None,
            value: Some(state_word.into()),
            default_title: format!("Smooth scrolling: {state_word}"),
            subtitle: None,
        };
        if self.config.app_settings.hud_advanced_mode
            && self.observable.status_toast().announce_signal(
                &self.config.app_settings,
                &signal,
                StatusToastIcon::SmoothScroll,
                false,
            )
        {
            return;
        }
        if self.config.app_settings.popup_events.smooth_scroll {
            self.observable
                .smooth_scroll()
                .announce(enabled, &self.config.app_settings);
        }
    }

    /// Decide whether a keyboard-backlight change should display the standard
    /// backlight indicator, or handle it via a matching Advanced Mode rule.
    #[must_use]
    pub fn backlight_indicator_duration(
        &self,
        current_level: u8,
        levels: u8,
        visible: bool,
    ) -> Option<std::time::Duration> {
        let max_level = levels.saturating_sub(1);
        let state_word = if visible && current_level > 0 {
            "On"
        } else {
            "Off"
        };
        let signal = PopupSignalContext {
            trigger: PopupTriggerKind::BacklightChanged,
            active: Some(visible && current_level > 0),
            state_label: state_word.into(),
            device: None,
            app: None,
            value: Some(format!("{current_level}/{max_level}")),
            default_title: format!("Backlight: {current_level}/{max_level}"),
            subtitle: None,
        };
        if self.config.app_settings.hud_advanced_mode
            && self.observable.status_toast().announce_signal(
                &self.config.app_settings,
                &signal,
                StatusToastIcon::Backlight,
                false,
            )
        {
            return None;
        }
        self.config
            .app_settings
            .popup_events
            .backlight
            .then(|| self.hud_indicator_duration())
    }

    /// Resolve any hardware [`openlogi_ipc::BacklightInhibitReason`] for a
    /// keyboard `backlightInfoEvent` broadcast on `device_index`.
    #[must_use]
    pub fn backlight_broadcast_inhibit_reason(
        &self,
        device_index: u8,
        current_level: u8,
        status: openlogi_core::hid::BacklightStatus,
    ) -> Option<openlogi_ipc::BacklightInhibitReason> {
        let battery_low = self.devices.iter().any(|dev| {
            dev.online
                && dev.kind == DeviceKind::Keyboard
                && dev.slot == device_index
                && dev
                    .battery
                    .as_ref()
                    .and_then(|b| b.percentage)
                    .is_some_and(|pct| pct < 10)
        });
        match status {
            openlogi_core::hid::BacklightStatus::AlsSaturated => {
                Some(openlogi_ipc::BacklightInhibitReason::AmbientLightSaturated)
            }
            openlogi_core::hid::BacklightStatus::DisabledByCriticalBattery => {
                Some(openlogi_ipc::BacklightInhibitReason::LowBatteryPowerSave)
            }
            _ if current_level == 0 && battery_low => {
                Some(openlogi_ipc::BacklightInhibitReason::LowBatteryPowerSave)
            }
            _ => None,
        }
    }

    /// Evaluate an unsolicited `0x1982` `backlightInfoEvent` broadcast,
    /// suppressing repeated identical proximity-wake (`Hands-In`) inhibit OSDs
    /// when `(status, current_level)` has not changed on `device_index`.
    pub fn evaluate_backlight_broadcast(
        &mut self,
        device_index: u8,
        current_level: u8,
        levels: u8,
        visible: bool,
        status: openlogi_core::hid::BacklightStatus,
    ) -> Option<(
        Option<openlogi_ipc::BacklightInhibitReason>,
        std::time::Duration,
        Option<String>,
    )> {
        let inhibit = self.backlight_broadcast_inhibit_reason(device_index, current_level, status);
        let prev = self
            .last_backlight_broadcast
            .insert(device_index, (status, current_level));
        let language = self.config.app_settings.language.clone();
        if let Some(reason) = inhibit {
            if prev == Some((status, current_level)) {
                return None;
            }
            let duration = self.backlight_indicator_duration(current_level, levels, true)?;
            return Some((Some(reason), duration, language));
        }
        let duration = self.backlight_indicator_duration(current_level, levels, visible)?;
        Some((None, duration, language))
    }

    /// Enforce the `2.5 s` double-press confirmation guard on [`Action::SignOut`]
    /// and [`Action::ShutDown`].
    ///
    /// First press (or an expired `> 2.5 s` / mismatched press) arms `(action, now)`,
    /// announces a [`openlogi_ipc::StatusToastAccent::Caution`] toast, and returns
    /// `false`. A second press of the same action within `180 ms..=2500 ms` clears
    /// the guard and returns `true`; sub-`180 ms` repeats (key bounce or macro
    /// bursts) are ignored without confirming.
    pub fn check_power_confirmation(
        &mut self,
        action: &Action,
        now: std::time::Instant,
        localized_prompt: Option<String>,
    ) -> bool {
        const MIN_CONFIRM_DELAY: std::time::Duration = std::time::Duration::from_millis(180);
        const CONFIRM_WINDOW: std::time::Duration = std::time::Duration::from_millis(2500);
        if let Some((armed, armed_at)) = &self.armed_power_action
            && armed == action
        {
            let elapsed = now.saturating_duration_since(*armed_at);
            if elapsed < MIN_CONFIRM_DELAY {
                return false;
            }
            if elapsed <= CONFIRM_WINDOW {
                self.armed_power_action = None;
                return true;
            }
        }
        self.armed_power_action = Some((action.clone(), now));
        let title = localized_prompt.unwrap_or_else(|| match action {
            Action::SignOut => "Press again within 2.5 s to sign out".to_owned(),
            Action::ShutDown => "Press again within 2.5 s to shut down".to_owned(),
            other => format!("Press again within 2.5 s to {}", other.label()),
        });
        self.observable.status_toast().preview(
            openlogi_ipc::StatusToastPayload {
                icon: StatusToastIcon::Bell,
                active: true,
                title,
                subtitle: None,
                accent: openlogi_ipc::StatusToastAccent::Caution,
            },
            self.config.app_settings.language.clone(),
            CONFIRM_WINDOW,
        );
        false
    }

    /// Snapshot device context for starting an [`Action::InteractiveDpiControl`] press
    /// (supporting both optical-sensor DPI mice and `0x2205` pointer-scaling mice).
    #[must_use]
    pub fn resolve_interactive_dpi_context(
        &self,
        device_key: Option<&str>,
    ) -> Option<InteractiveDpiContext> {
        let supports_interactive_speed =
            |d: &AgentDevice| d.capabilities.is_some_and(|c| c.pointer || c.pointer_scaling);
        let dev = device_key
            .and_then(|key| {
                self.devices.iter().find(|d| {
                    d.config_key == key
                        && d.online
                        && d.route.is_some()
                        && supports_interactive_speed(d)
                })
            })
            .or_else(|| {
                self.current_device()
                    .filter(|d| d.online && d.route.is_some() && supports_interactive_speed(d))
            })
            .or_else(|| {
                self.devices.iter().find(|d| {
                    d.online
                        && self.config.device_enabled(&d.config_key)
                        && d.route.is_some()
                        && supports_interactive_speed(d)
                })
            })?;
        let key = dev.config_key.clone();
        let route = dev.route.clone()?;
        let route_key = stable_id(dev).route_key();
        let active_app = self.mouse_context().0.map(str::to_owned);
        let name = self.display_name_for_key(&key);
        let caps = dev.capabilities?;
        let presets = self
            .config
            .devices
            .get(&key)
            .map(|d| d.dpi_presets.clone())
            .unwrap_or_default();
        let kind = if caps.pointer {
            InteractiveSpeedKind::Dpi {
                presets: presets.clone(),
            }
        } else {
            InteractiveSpeedKind::PointerSpeed {
                presets: self
                    .config
                    .devices
                    .get(&key)
                    .and_then(|d| d.pointer_speed_presets),
                configured: self
                    .config
                    .effective_pointer_speed(&key, active_app.as_deref()),
            }
        };
        let remembered_slot = self.interactive_dpi_slots.get(&key).copied();
        let language = self.config.app_settings.language.clone();
        Some(InteractiveDpiContext {
            device_key: key,
            route,
            route_key,
            active_app,
            device_name: name,
            presets,
            kind,
            remembered_slot,
            language,
        })
    }

    /// Remember the last selected [`Action::InteractiveDpiControl`] slot (`0` or `1`)
    /// for `device_key`.
    pub fn remember_interactive_dpi_slot(&mut self, device_key: &str, active_slot: u8) {
        self.interactive_dpi_slots
            .insert(device_key.to_owned(), active_slot.min(1));
    }

    /// Announce a DPI preset change on `route`.
    pub fn announce_dpi_changed(&self, route: &DeviceRoute, dpi: u16) {
        let device = self.display_name_for_route(route);
        let signal = PopupSignalContext {
            trigger: PopupTriggerKind::DpiChanged,
            active: Some(true),
            state_label: format!("{dpi} DPI"),
            device: Some(device.clone()),
            app: None,
            value: Some(format!("{dpi} DPI")),
            default_title: format!("{device}: {dpi} DPI"),
            subtitle: None,
        };
        let _ = self.observable.status_toast().announce_signal(
            &self.config.app_settings,
            &signal,
            StatusToastIcon::Dpi,
            self.config.app_settings.popup_events.dpi,
        );
    }

    /// Announce a precision-mode toggle on `route`.
    pub fn announce_precision_changed(&self, route: &DeviceRoute, enabled: bool) {
        let device = self.display_name_for_route(route);
        let state_word = if enabled { "On" } else { "Off" };
        let signal = PopupSignalContext {
            trigger: PopupTriggerKind::DpiChanged,
            active: Some(enabled),
            state_label: state_word.into(),
            device: Some(device.clone()),
            app: None,
            value: Some(format!("Precision {state_word}")),
            default_title: format!("Precision mode: {state_word}"),
            subtitle: Some(device),
        };
        let _ = self.observable.status_toast().announce_signal(
            &self.config.app_settings,
            &signal,
            StatusToastIcon::Dpi,
            self.config.app_settings.popup_events.dpi,
        );
    }

    /// Resolve the target mouse route for [`openlogi_core::binding::Action::ToggleSmartShift`]:
    /// prefers `device_key` when it names an online enabled mouse or trackball,
    /// otherwise falls back to the DPI-cycle target or the first online enabled
    /// mouse or trackball.
    #[must_use]
    pub fn resolve_smartshift_target(&self, device_key: Option<&str>) -> Option<DeviceRoute> {
        if let Some(key) = device_key
            && let Some(route) = self
                .devices
                .iter()
                .find(|d| {
                    d.config_key == key
                        && d.online
                        && self.config.device_enabled(&d.config_key)
                        && matches!(d.kind, DeviceKind::Mouse | DeviceKind::Trackball)
                })
                .and_then(|d| d.route.clone())
        {
            return Some(route);
        }
        if let Some(route) = self
            .shared
            .dpi_cycle
            .read()
            .ok()
            .and_then(|cycles| cycles.target_for(device_key))
        {
            return Some(route);
        }
        self.devices
            .iter()
            .find(|d| {
                d.online
                    && self.config.device_enabled(&d.config_key)
                    && matches!(d.kind, DeviceKind::Mouse | DeviceKind::Trackball)
            })
            .and_then(|d| d.route.clone())
    }

    /// Record a hardware-applied SmartShift toggle on `route` into live
    /// orchestrator state, cancel any remaining boot/wake confirmation retries
    /// for that mouse, bump its published `settings_revision` so open GUI and
    /// tray surfaces re-read immediately, and return the target descriptor to
    /// persist to `config.toml`.
    pub fn record_toggled_smartshift(
        &mut self,
        route: &DeviceRoute,
        status: SmartShiftStatus,
    ) -> Option<PersistedSmartShiftTarget> {
        let smartshift = openlogi_core::config::SmartShift::from_persistable_status(status);
        let normalized_status = SmartShiftStatus::from(smartshift);
        if let Ok(mut guard) = self.shared.baseline_smartshift.write() {
            guard.insert(route.clone(), normalized_status);
        }
        let dev = self
            .devices
            .iter()
            .find(|d| d.online && d.route.as_ref() == Some(route))
            .or_else(|| {
                self.devices
                    .iter()
                    .find(|d| d.route.as_ref() == Some(route))
            })?;
        let stable = stable_id(dev);
        self.reapply_followup.remove(&stable);
        let identity = dev
            .online
            .then(|| DeviceIdentity::from_parts(dev.serial.as_deref(), dev.unit_id));
        let target = PersistedSmartShiftTarget {
            stable,
            identity,
            active_app: self.current_app.clone(),
            smartshift,
        };
        target.apply_to(&mut self.config);
        self.announce_settings_changed(route);
        Some(target)
    }

    /// Announce a SmartShift wheel mode toggle (`ratchet = Some(true)` -> Ratchet,
    /// `Some(false)` -> Free spin, `None` -> toggled).
    pub fn announce_wheel_mode(&self, route: &DeviceRoute, ratchet: Option<bool>) {
        let device = self.display_name_for_route(route);
        let (active, state_label, default_title) = match ratchet {
            Some(true) => (
                Some(true),
                "Ratchet".to_string(),
                "Wheel mode: Ratchet".to_string(),
            ),
            Some(false) => (
                Some(false),
                "Free spin".to_string(),
                "Wheel mode: Free spin".to_string(),
            ),
            None => (
                Some(true),
                "Toggled".to_string(),
                format!("{device}: Wheel mode switched"),
            ),
        };
        let signal = PopupSignalContext {
            trigger: PopupTriggerKind::WheelModeChanged,
            active,
            state_label: state_label.clone(),
            device: Some(device.clone()),
            app: None,
            value: Some(state_label),
            default_title,
            subtitle: Some(device),
        };
        let _ = self.observable.status_toast().announce_signal(
            &self.config.app_settings,
            &signal,
            StatusToastIcon::WheelMode,
            self.config.app_settings.popup_events.smartshift,
        );
    }

    fn announce_device_connections(&self, next: &[AgentDevice]) {
        let mut seen = HashSet::new();
        for dev in next.iter().chain(&self.devices) {
            if !seen.insert(dev.config_key.as_str()) {
                continue;
            }
            let was_online = self
                .devices
                .iter()
                .any(|prev| prev.config_key == dev.config_key && prev.online);
            let now_online = next
                .iter()
                .any(|curr| curr.config_key == dev.config_key && curr.online);
            if was_online == now_online {
                continue;
            }
            let representative = next
                .iter()
                .find(|curr| curr.config_key == dev.config_key && curr.online)
                .or_else(|| next.iter().find(|curr| curr.config_key == dev.config_key))
                .unwrap_or(dev);
            let name = self.display_name_for_agent_device(representative);
            let state_word = if now_online {
                "Connected"
            } else {
                "Disconnected"
            };
            let signal = PopupSignalContext {
                trigger: PopupTriggerKind::DeviceConnectionChanged,
                active: Some(now_online),
                state_label: state_word.into(),
                device: Some(name.clone()),
                app: None,
                value: Some(state_word.into()),
                default_title: format!("{name}: {state_word}"),
                subtitle: None,
            };
            let _ = self.observable.status_toast().announce_signal(
                &self.config.app_settings,
                &signal,
                StatusToastIcon::Device,
                self.config.app_settings.popup_events.device_connection,
            );
        }
    }

    fn display_name_for_agent_device(&self, dev: &AgentDevice) -> String {
        if let Some(custom) = self.config.device_custom_name(&dev.config_key) {
            return custom.to_string();
        }
        if let Some(identity) = self.config.device_identity(&dev.config_key) {
            let trimmed = identity.display_name.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
        if let Some(codename) = dev.codename.as_deref() {
            return prettify_codename(codename);
        }
        if let Some(prev) = self
            .devices
            .iter()
            .find(|prev| prev.config_key == dev.config_key)
            && let Some(codename) = prev.codename.as_deref()
        {
            return prettify_codename(codename);
        }
        dev.model_key.clone()
    }

    fn display_name_for_key(&self, key: &str) -> String {
        if let Some(dev) = self.devices.iter().find(|dev| dev.config_key == key) {
            return self.display_name_for_agent_device(dev);
        }
        if let Some(custom) = self.config.device_custom_name(key) {
            return custom.to_string();
        }
        if let Some(identity) = self.config.device_identity(key) {
            let trimmed = identity.display_name.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
        key.to_string()
    }

    fn display_name_for_route(&self, route: &DeviceRoute) -> String {
        self.devices
            .iter()
            .find(|dev| dev.route.as_ref() == Some(route))
            .map_or_else(
                || "Device".to_string(),
                |dev| self.display_name_for_key(&dev.config_key),
            )
    }

    /// Configured display lifetime for transient floating status indicators.
    #[must_use]
    pub const fn hud_indicator_duration(&self) -> std::time::Duration {
        self.config.app_settings.hud_overlay.indicator_duration()
    }

    /// Post a low-battery notice for each online device whose battery has just
    /// come to need attention, as [`LowBatteryWatch::take_reading`] decides
    /// under the user's settings. An offline device's reading is only its last
    /// known one, and says nothing new.
    #[expect(
        clippy::too_many_lines,
        reason = "evaluates low, critical, and full-charge battery transitions and custom popup rules per online device"
    )]
    fn announce_low_batteries(&mut self, devices: &[AgentDevice]) {
        for device in devices.iter().filter(|device| device.online) {
            let Some(battery) = device.battery.as_ref() else {
                continue;
            };
            // The same precedence the tray and the GUI use: a user-assigned
            // name, then the product name the settings app persisted, then the
            // firmware codename.
            let name = self
                .config
                .device_custom_name(&device.config_key)
                .map(str::to_owned)
                .or_else(|| {
                    self.config
                        .device_identity(&device.config_key)
                        .map(|identity| identity.display_name.trim().to_owned())
                        .filter(|name| !name.is_empty())
                })
                .or_else(|| device.codename.as_deref().map(prettify_codename));
            let device_name = name
                .clone()
                .unwrap_or_else(|| self.display_name_for_agent_device(device));
            let alerts = self.config.app_settings.battery_alerts.resolved();
            let is_critical = battery.attention_with_settings(&alerts)
                == Some(openlogi_core::device::BatteryAttention::Critical);
            let battery_value = battery.percentage.map_or_else(
                || {
                    if is_critical {
                        "Critical".to_string()
                    } else {
                        "Low".to_string()
                    }
                },
                |pct| format!("{pct}%"),
            );
            let probe_signal = PopupSignalContext {
                trigger: PopupTriggerKind::BatteryStateChanged,
                active: Some(true),
                state_label: battery_value.clone(),
                device: Some(device_name.clone()),
                app: None,
                value: Some(battery_value.clone()),
                default_title: format!("{device_name}: Low battery ({battery_value})"),
                subtitle: None,
            };
            let matches_custom_rule = self.config.app_settings.hud_advanced_mode
                && self
                    .config
                    .app_settings
                    .hud_custom_rules
                    .iter()
                    .any(|rule| {
                        rule.evaluate(
                            &probe_signal,
                            self.config.app_settings.hud_overlay.duration_ms,
                        )
                        .is_some()
                    });
            let event =
                if !self.config.app_settings.low_battery_notifications && matches_custom_rule {
                    let mut rule_settings = self.config.app_settings.clone();
                    rule_settings.low_battery_notifications = true;
                    self.low_battery.evaluate_reading(
                        &rule_settings,
                        &device.config_key,
                        battery,
                        tokio::time::Instant::now(),
                    )
                } else {
                    self.low_battery.evaluate_reading(
                        &self.config.app_settings,
                        &device.config_key,
                        battery,
                        tokio::time::Instant::now(),
                    )
                };
            let Some(event) = event else {
                continue;
            };
            let (headline, notice_kind) = match event {
                crate::notices::BatteryNoticeEvent::Low => (
                    format!("{device_name}: Low battery ({battery_value})"),
                    NoticeKind::LowBattery {
                        name,
                        kind: device.kind,
                        battery: battery.clone(),
                    },
                ),
                crate::notices::BatteryNoticeEvent::Critical => (
                    format!("{device_name}: Critical battery ({battery_value})"),
                    NoticeKind::LowBattery {
                        name,
                        kind: device.kind,
                        battery: battery.clone(),
                    },
                ),
                crate::notices::BatteryNoticeEvent::Charged => (
                    format!("{device_name}: Battery fully charged ({battery_value})"),
                    NoticeKind::BatteryCharged {
                        name,
                        kind: device.kind,
                        battery: battery.clone(),
                    },
                ),
            };
            let signal = PopupSignalContext {
                default_title: headline,
                ..probe_signal
            };
            info!(device = %device.config_key, ?battery, ?event, "announcing battery alert");
            if self.observable.status_toast().announce_signal(
                &self.config.app_settings,
                &signal,
                StatusToastIcon::Battery,
                false,
            ) {
                continue;
            }
            self.observable
                .notices()
                .post(notice_kind, self.config.app_settings.language.clone());
        }
    }

    /// Advance only the captures whose own online transition requires it, or
    /// every online capture when `forced` carries a system resume.
    fn rearm_capture_routes(&mut self, devices: &[AgentDevice], forced: ForcedReapply) {
        self.capture_route_generations
            .retain(|route, _| devices.iter().any(|dev| dev.route.as_ref() == Some(route)));
        let targets = reapply_targets(&self.devices, devices, forced.rearms_every_capture());
        if targets.is_empty() {
            return;
        }
        let generation = self
            .shared
            .capture_rearm_generation
            .fetch_add(1, Ordering::Relaxed)
            .wrapping_add(1);
        for idx in targets {
            if let Some(route) = &devices[idx].route {
                self.capture_route_generations
                    .insert(route.clone(), generation);
            }
        }
        debug!(generation, "device route(s) require capture re-arm");
    }

    /// Move the panel epoch of every device whose volatile settings re-apply
    /// on this snapshot - a new identity, an offline->online transition, or,
    /// when `forced`, every online device - so the key-display watcher
    /// repaints a panel that may have reset. Confirming re-applies repaint
    /// nothing: the first write already did.
    fn repaint_panels(&mut self, devices: &[AgentDevice], forced: bool) {
        self.panel_generations
            .retain(|route, _| devices.iter().any(|dev| dev.route.as_ref() == Some(route)));
        let targets = reapply_targets(&self.devices, devices, forced);
        if targets.is_empty() {
            return;
        }
        self.panel_epoch = self.panel_epoch.wrapping_add(1);
        for idx in targets {
            if let Some(route) = &devices[idx].route {
                self.panel_generations
                    .insert(route.clone(), self.panel_epoch);
            }
        }
    }

    /// Reapply settings with the full confirmation budget after a node change
    /// or recovery. Capture follows its own route and listener transitions;
    /// a general settings request must not cycle unrelated capture epochs.
    pub fn reapply_volatile_on_next_refresh(&mut self) {
        self.forced_reapply = self.forced_reapply.settings_reset();
    }

    /// After system resume, reapply settings and rearm every online capture.
    /// Devices may have lost volatile diversion even when the snapshot looks
    /// identical; retain this intent until an authoritative refresh arrives.
    pub fn reapply_after_system_resume(&mut self) {
        self.forced_reapply = self.forced_reapply.system_resumed();
    }

    /// Bump the capture rearm generation for `route` and republish capture
    /// plans so its active capture session re-arms `0x1b04` controls.
    pub fn rearm_route(&mut self, route: &DeviceRoute) {
        let generation = self
            .shared
            .capture_rearm_generation
            .fetch_add(1, Ordering::Relaxed)
            .wrapping_add(1);
        self.capture_route_generations
            .insert(route.clone(), generation);
        self.publish_capture_plans();
    }

    /// Fast `< 50 ms` wake path for `0x1d4b` WirelessDeviceStatus broadcasts:
    /// arm `forced_reapply` for the settled inventory snapshot AND immediately
    /// reapply volatile DPI, SmartShift, HiResWheel, and Fn-lock on known
    /// online enabled devices without waiting for `HID_EVENT_SETTLE`.
    pub fn fast_reapply_online_wireless(&mut self) {
        self.reapply_reconnected_on_next_refresh();
        if self.shared.is_dfu_quiescent() {
            debug!("fast wireless reapply deferred while firmware DFU is active");
            return;
        }
        for dev in self
            .devices
            .iter()
            .filter(|dev| {
                dev.online && is_hidpp_device(dev) && self.config.device_enabled(&dev.config_key)
            })
        {
            let Some(route) = dev.route.clone() else {
                continue;
            };
            let key = &dev.config_key;
            let app = self.current_app.as_deref();
            let saved = devices::saved_speed_for_app(&self.config, dev, app);
            let speed_write =
                saved.and_then(|saved| self.shared.pointer_speeds.reapply(key, &route, saved));
            let dpi_overridden = matches!(saved, Some(SavedSpeed::Dpi(_))) && speed_write.is_some();
            let dpi = configured_dpi_for_app(&self.config, dev, app).filter(|_| !dpi_overridden);
            let settings = VolatileMouseSettings {
                wheel: self.wheel_mode_change(dev),
                dpi,
                hidpp10_wpid: if dpi.is_some() && dev.hidpp10 {
                    dev.wpid
                } else {
                    None
                },
                report_rate: None,
                smartshift: configured_smartshift_for_app(&self.config, dev, app)
                    .map(openlogi_hid::SmartShiftStatus::from),
            };
            if !settings.is_empty() {
                crate::hardware::reapply_mouse_volatile_in_background(
                    &self.shared.device(&route),
                    settings,
                    &self.shared.report_rate_order,
                    &self.shared.smartshift_order,
                    &self.shared.capture_plans,
                );
            }
            if let Some(write) = speed_write {
                self.write_pointer_speed(write);
            }
            if let Some(fn_lock) = self.config.fn_lock(key) {
                self.shared.write_fn_lock_in_background(&route, fn_lock);
            }
            if device_supports_hardware_button_swap(dev) {
                self.shared
                    .write_button_swap_in_background(&route, self.config.swap_left_right(key));
            }
        }
    }

    /// Force a volatile-settings re-apply on the next inventory refresh
    /// because a device reconnected unobserved: it broadcast its own
    /// reconnection (`0x1d4b`), the firmware explicitly asking to be
    /// reconfigured, or the enumerator replaced its dead channel while still
    /// replaying it as online. As after a system wake, the snapshot that
    /// follows can look identical to the last one (a nap or a link drop short
    /// enough that no reconciliation ever observed the device offline), so
    /// the offline->online trigger cannot be relied on.
    /// The event channel is identity-free by design, so every online device
    /// re-applies; the writes are idempotent and the confirm budget is the
    /// short link-race one, not the boot ladder.
    pub fn reapply_reconnected_on_next_refresh(&mut self) {
        self.forced_reapply = self.forced_reapply.device_reconnected();
    }

    /// Push the persisted volatile settings (lighting, sensor DPI, SmartShift,
    /// native wheel mode) to one device. Mouse settings run on one background
    /// thread and one HID++ channel so concurrent multi-open of the same
    /// receiver cannot cross-talk (#485); lighting stays a separate path
    /// (keyboards / different feature).
    ///
    /// `devices` is the inventory that `dev` comes from. The cookie plan reads
    /// it, not `self.devices`, which still holds the previous inventory while
    /// [`Self::refresh_inventory`] runs: there `dev` and the keyboards that
    /// came online with it would still look offline.
    fn reapply_volatile_settings(&self, dev: &AgentDevice, devices: &[AgentDevice]) {
        if self.shared.is_dfu_quiescent() {
            return;
        }
        // A disabled device is left fully native - no writes of any kind.
        if !self.config.device_enabled(&dev.config_key) {
            return;
        }
        let Some(route) = dev.route.clone() else {
            return;
        };
        let key = &dev.config_key;
        if !is_hidpp_device(dev) {
            if let Some(capabilities) = dev.light_capabilities
                && let Some(light) = self.effective_light_settings(key)
            {
                self.shared
                    .hardware
                    .set_light_in_background(Some(route), &light, capabilities);
            }
            return;
        }
        let route_key = stable_id(dev).route_key();
        let device = self.config.devices.get(key.as_str());
        let app = self.current_app.as_deref();
        let saved = devices::saved_speed_for_app(&self.config, dev, app);
        let speed_write =
            saved.and_then(|saved| self.shared.pointer_speeds.reapply(key, &route, saved));
        // A DPI mouse gets its DPI from `speed_write`, numbered with the
        // precision presses and the settings-app writes, so a newer one
        // supersedes it. The volatile reapply leaves the DPI out then.
        let dpi_overridden = matches!(saved, Some(SavedSpeed::Dpi(_))) && speed_write.is_some();
        let dpi = configured_dpi_for_app(&self.config, dev, app).filter(|_| !dpi_overridden);
        let settings = VolatileMouseSettings {
            wheel: self.wheel_mode_change(dev),
            dpi,
            hidpp10_wpid: if dpi.is_some() && dev.hidpp10 {
                dev.wpid
            } else {
                None
            },
            report_rate: configured_report_rate(&self.config, dev),
            smartshift: configured_smartshift_for_app(&self.config, dev, app)
                .map(openlogi_hid::SmartShiftStatus::from),
        };
        // The saved DPI goes out with the speed write on a DPI mouse.
        let written_dpi = settings
            .dpi
            .or_else(|| speed_write.as_ref().and_then(SpeedWrite::dpi));
        if let Ok(mut cycles) = self.shared.dpi_cycle.write() {
            cycles.reconnected(key);
            if let Some(dpi) = written_dpi {
                cycles.reapplied(key, dpi);
            }
        }
        if !settings.is_empty() {
            crate::hardware::reapply_mouse_volatile_in_background(
                &self.shared.device(&route),
                settings,
                &self.shared.report_rate_order,
                &self.shared.smartshift_order,
                &self.shared.capture_plans,
            );
        }
        // A disabled entry is re-applied too: it writes black, and a device
        // whose firmware powers its lighting back on would otherwise ignore the
        // user's "off" after every reconnect.
        if let Some(lighting) = device.and_then(|d| d.effective_lighting(&route_key)) {
            crate::hardware::set_lighting_in_background(self.shared.device(&route), lighting);
        }
        if let Some(fn_lock) = self.config.fn_lock(key) {
            self.shared.write_fn_lock_in_background(&route, fn_lock);
        }
        if let Some(force) = configured_force_sensing(&self.config, dev) {
            self.shared.write_force_sensing_in_background(&route, force);
        }
        if device_supports_hardware_button_swap(dev) {
            self.shared
                .write_button_swap_in_background(&route, self.config.swap_left_right(key));
        }
        if let Some(write) = speed_write {
            self.write_pointer_speed(write);
        }
        self.keep_os_layout(dev);
        let _ = self.shared.reapply_disabled_keys(&route);
        if let Some(capabilities) = dev.light_capabilities
            && let Some(light) = self.effective_light_settings(key)
        {
            self.shared
                .hardware
                .set_light_in_background(Some(route), &light, capabilities);
        }
        let writes =
            reconnect_follower_cookies(&self.config, devices, dev, &mut self.follower_cookies());
        self.write_follower_cookies(writes);
    }

    /// Write the `ChangeHost` cookies of linked pointing devices, so that Logi
    /// Options+ on a keyboard's other hosts moves the same devices.
    fn write_follower_cookies(&self, writes: Vec<FollowerCookieWrite>) {
        for write in writes {
            let state = Arc::clone(&self.follower_cookies);
            let key = write.key;
            crate::hardware::write_follower_cookies_in_background(
                self.shared.device(&write.follower),
                self.shared.follower_cookie_order.request(&write.follower),
                write.release,
                write.link,
                move |leads| {
                    state
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .requeue(&key, leads);
                },
            );
        }
    }

    /// The held cookie clears and the known keyboard bytes. A panic while the
    /// state was held leaves at worst a clear too many or too few.
    fn follower_cookies(&self) -> MutexGuard<'_, FollowerCookieState> {
        self.follower_cookies
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Put `dev`'s keyboard on the host OS's key layout when the config keeps
    /// it there. Writes only when the current slot holds another platform.
    fn keep_os_layout(&self, dev: &AgentDevice) {
        if !dev.online || !keeps_os_layout(&self.config, dev) {
            return;
        }
        self.kept_os_layouts.keep(&dev.config_key);
        let (Some(route), Some(host)) = (dev.route.as_ref(), HostOs::current()) else {
            return;
        };
        crate::hardware::keep_os_layout_in_background(
            self.shared.device(route),
            host,
            Arc::clone(&self.kept_os_layouts),
            dev.config_key.clone(),
        );
    }

    /// Apply an aggregate camera-use transition to every opted-in online
    /// light. Only effective power is transient; persisted manual power and
    /// the remaining light settings are unchanged.
    pub fn set_camera_active(&mut self, active: bool) {
        if self.camera_active == Some(active) {
            return;
        }
        let previous = self.camera_active;
        self.camera_active = Some(active);
        self.observable.set_camera_active(active);
        self.manual_light_overrides.clear();
        let mut applied = 0;
        for dev in self
            .devices
            .iter()
            .filter(|dev| dev.online && dev.route.is_some())
        {
            let (Some(capabilities), Some(mut light)) = (
                dev.light_capabilities,
                self.config
                    .light(&dev.config_key)
                    .filter(|light| light.auto_camera),
            ) else {
                continue;
            };
            light.enabled = active;
            self.shared
                .hardware
                .set_light_in_background(dev.route.clone(), &light, capabilities);
            applied += 1;
        }
        info!(previous = ?previous, active, lights = applied, "applied camera-linked light state");
    }

    /// Resolve settings for reconnect/config re-application. A value changed
    /// on the light itself stands in for the saved one; camera policy and a
    /// transient manual override then replace only the effective power field.
    fn effective_light_settings(&self, key: &str) -> Option<LightSettings> {
        let mut light = self.config.light(key)?;
        if let Some(changed) = self.lights_changed_on_light.get(key) {
            light.apply_changes_on_light(*changed);
        }
        if light.auto_camera {
            if let Some(override_enabled) = self.manual_light_overrides.get(key) {
                light.enabled = *override_enabled;
            } else if let Some(active) = self.camera_active {
                light.enabled = active;
            }
        }
        Some(light)
    }

    /// Store a transient manual power choice for a known light route. The IPC
    /// write can race the config reload that first enabled camera automation,
    /// so route/capability identity-not the possibly-stale config bit-is the
    /// acceptance condition. A reload retains it only while the new config is
    /// camera-linked.
    pub fn set_manual_light_power(&mut self, route: &DeviceRoute, enabled: bool) -> bool {
        let Some(device) = self.devices.iter().find(|device| {
            device.route.as_ref() == Some(route) && device.light_capabilities.is_some()
        }) else {
            return false;
        };
        self.manual_light_overrides
            .insert(device.config_key.clone(), enabled);
        true
    }

    /// Push the saved native wheel resolution/inversion to every currently online
    /// device. Separated from [`Self::rebuild`] (which also runs on
    /// foreground-app changes) because the HID++ write is only needed when
    /// config or device presence changes. The write short-circuits at the
    /// `0x2121` layer when the wheel already holds the desired state, so calling
    /// it on every reload costs at most one wheel-mode read per device - and
    /// still recovers a device whose earlier write timed out while it was waking.
    fn apply_native_wheel_modes(&self) {
        if self.shared.is_dfu_quiescent() {
            return;
        }
        for dev in self
            .devices
            .iter()
            .filter(|dev| dev.online && is_hidpp_device(dev) && !dev.hidpp10)
        {
            let Some(route) = dev.route.clone() else {
                continue;
            };
            if self.sanitizing_routes.contains(&route) {
                continue;
            }
            let Some(change) = self.wheel_mode_change(dev) else {
                debug!("no configured wheel mode fields - write skipped");
                continue;
            };
            crate::hardware::write_scroll_wheel_mode_in_background(
                self.shared.device(&route),
                change,
                self.shared.capture_plans.clone(),
            );
        }
    }

    /// The native wheel mode the agent's own writes (the reconnect re-apply
    /// and the reload push) give `dev`, or `None` for no write. That includes
    /// a wheel its capture session diverts: the session writes the same
    /// fields with its divert, and a write here would select native
    /// reporting under it.
    fn wheel_mode_change(&self, dev: &AgentDevice) -> Option<crate::hardware::WheelModeChange> {
        let (app, _) = self.mouse_context();
        configured_wheel_mode(
            &self.config,
            dev,
            self.os_mouse_hook_available,
            self.current_key(),
            app,
        )
    }

    /// The latest inventory snapshot (for the IPC `inventory()` poll). Empty
    /// until the first enumeration completes - pair it with
    /// [`Self::inventory_health`] to tell "unknown" from "none".
    #[must_use]
    pub fn inventory(&self) -> Vec<DeviceInventory> {
        match &self.inventory {
            InventoryState::Ready { inventories, .. } => inventories.clone(),
            InventoryState::Pending | InventoryState::Unavailable => Vec::new(),
        }
    }

    /// The latest standalone raw-HID inventory snapshot.
    #[must_use]
    pub fn standalone(&self) -> Vec<StandaloneDevice> {
        match &self.inventory {
            InventoryState::Ready { standalone, .. } => standalone.clone(),
            InventoryState::Pending | InventoryState::Unavailable => Vec::new(),
        }
    }

    /// Snapshot live system and hardware readouts for status-aware Actions Ring bubbles.
    #[must_use]
    pub fn live_ring_status(
        &self,
        device_key: Option<&str>,
        speaker_volume: Option<(u8, bool)>,
        mic_muted: Option<bool>,
    ) -> LiveRingStatusSnapshot {
        let mouse_dev = device_key
            .and_then(|key| {
                self.devices.iter().find(|dev| {
                    dev.config_key == key
                        && dev.online
                        && dev.capabilities.is_some_and(|c| c.pointer)
                })
            })
            .or_else(|| {
                self.current_device()
                    .filter(|dev| dev.online && dev.capabilities.is_some_and(|c| c.pointer))
            })
            .or_else(|| {
                self.devices
                    .iter()
                    .find(|dev| dev.online && dev.capabilities.is_some_and(|c| c.pointer))
            });

        let active_dpi = mouse_dev.and_then(|dev| {
            self.shared
                .dpi_cycle
                .read()
                .ok()
                .and_then(|cycles| cycles.current(&dev.config_key))
                .or_else(|| configured_dpi_for_app(&self.config, dev, self.current_app.as_deref()))
                .map(Dpi::into_inner)
        });

        let smartshift_free_spin = mouse_dev.and_then(|dev| {
            let route_cached = dev.route.as_ref().and_then(|route| {
                self.shared
                    .baseline_smartshift
                    .read()
                    .ok()
                    .and_then(|map| map.get(route).copied())
                    .map(|status| status.mode == openlogi_hid::SmartShiftMode::Free)
            });
            route_cached.or_else(|| {
                configured_smartshift_for_app(&self.config, dev, self.current_app.as_deref())
                    .map(|smartshift| smartshift.mode == openlogi_core::config::WheelMode::Free)
            })
        });

        let flow_connected_peers = self.observable.read(|snap| {
            snap.flow
                .peers
                .iter()
                .filter(|peer| peer.state == openlogi_ipc::FlowLinkState::Connected)
                .count()
        });

        LiveRingStatusSnapshot {
            speaker_volume,
            mic_muted,
            smooth_scroll_on: self
                .config
                .app_settings
                .effective_smooth_scroll_policy()
                .mode
                != openlogi_core::config::SmoothWheelMode::Off,
            active_dpi,
            smartshift_free_spin,
            backlight_level: None,
            flow_enabled: self.config.flow.enabled,
            flow_connected_peers,
        }
    }

    /// Resolve the online DPI-capable mouse `(config_key, route)` for 2-way
    /// [`openlogi_core::binding::RingAdjustSpec::MouseDpi`] scrubbing.
    #[must_use]
    pub fn resolve_mouse_dpi_target(
        &self,
        device_key: Option<&str>,
    ) -> Option<(String, DeviceRoute)> {
        let dev = device_key
            .and_then(|key| {
                self.devices.iter().find(|d| {
                    d.config_key == key
                        && d.online
                        && d.route.is_some()
                        && d.capabilities.is_some_and(|c| c.pointer)
                })
            })
            .or_else(|| {
                self.current_device().filter(|d| {
                    d.online && d.route.is_some() && d.capabilities.is_some_and(|c| c.pointer)
                })
            })
            .or_else(|| {
                self.devices.iter().find(|d| {
                    d.online
                        && self.config.device_enabled(&d.config_key)
                        && d.route.is_some()
                        && d.capabilities.is_some_and(|c| c.pointer)
                })
            })?;
        Some((dev.config_key.clone(), dev.route.clone()?))
    }

    /// Snapshot the effective ring layout for a new invocation using cached
    /// device state and default audio readouts.
    #[must_use]
    pub fn action_ring_session(
        &self,
        triggering_device: Option<&str>,
    ) -> Option<ActionRingSessionSpec> {
        self.action_ring_session_with_audio(triggering_device, true, None, None)
    }

    /// Snapshot the effective ring layout and live status readouts for a new
    /// invocation. Works both when triggered by a specific device and when
    /// opened device-lessly via global keyboard shortcut, System Tray, Desktop
    /// preview, or CLI (even with zero paired hardware devices).
    #[must_use]
    pub fn action_ring_session_with_audio(
        &self,
        triggering_device: Option<&str>,
        trigger_held: bool,
        speaker_volume: Option<(u8, bool)>,
        mic_muted: Option<bool>,
    ) -> Option<ActionRingSessionSpec> {
        let ring = self.config.effective_action_ring(triggering_device);
        if !ring.enabled {
            return None;
        }
        let layout = ring.effective_layout(&self.config.apps, self.current_app.as_deref());
        if layout.slots.is_empty() {
            return None;
        }
        let effective_device_key = triggering_device
            .map(str::to_owned)
            .or_else(|| self.current_key().map(str::to_owned));
        let haptic_route = if ring.haptics {
            let preferred = triggering_device
                .and_then(|key| self.devices.iter().find(|d| d.config_key == key))
                .or_else(|| self.current_device());
            preferred
                .filter(|d| {
                    d.online
                        && d.capabilities
                            .is_some_and(|capabilities| capabilities.haptic_feedback)
                })
                .and_then(|d| d.route.clone())
                .or_else(|| {
                    self.devices
                        .iter()
                        .find(|d| {
                            d.online
                                && self.config.device_enabled(&d.config_key)
                                && d.capabilities
                                    .is_some_and(|capabilities| capabilities.haptic_feedback)
                        })
                        .and_then(|d| d.route.clone())
                })
        } else {
            None
        };
        let live_status =
            self.live_ring_status(effective_device_key.as_deref(), speaker_volume, mic_muted);
        Some(ActionRingSessionSpec {
            device_key: effective_device_key,
            haptic_route,
            layout,
            sub_rings: ring.sub_rings.clone(),
            language: self.config.app_settings.language.clone(),
            size: ring.size,
            activation_mode: ring.activation_mode,
            hold_threshold: std::time::Duration::from_millis(u64::from(ring.hold_threshold_ms)),
            folder_dwell_ms: ring.folder_dwell_ms,
            opacity_percent: ring.opacity_percent,
            timeout_seconds: ring.timeout_seconds,
            show_number_badges: ring.show_number_badges,
            trigger_held,
            live_status,
        })
    }

    /// Where enumeration stands, for the IPC `status` poll.
    #[must_use]
    pub fn inventory_health(&self) -> InventoryHealth {
        match self.inventory {
            InventoryState::Pending => InventoryHealth::Scanning,
            InventoryState::Ready { .. } => InventoryHealth::Ready,
            InventoryState::Unavailable => InventoryHealth::Unavailable,
        }
    }

    /// Ask clients to re-read settings after an agent-owned hardware attempt.
    ///
    /// An error can follow a successful device write, so this announces
    /// invalidation, not success or a returned value. A disappeared route
    /// stays absent; a replacement route can only publish its own fresh read.
    /// This does not rescan inventory or re-apply persisted settings.
    pub fn announce_settings_changed(&mut self, route: &DeviceRoute) {
        let InventoryState::Ready { inventories, .. } = &self.inventory else {
            return;
        };
        if inventories.iter().any(|inventory| {
            inventory.paired.iter().any(|device| {
                device.online
                    && DeviceRoute::for_slot(inventory, device.slot).as_ref() == Some(route)
            })
        }) {
            bump_settings_epoch(&mut self.settings_epochs, route);
            self.publish_inventory();
        }
    }

    /// Republish the device facts the GUI observes, reading the one field that
    /// holds them so this can never disagree with the `inventory` /
    /// `standalone` / `inventory_health` accessors. Called by every mutator
    /// that touches the `inventory` field, and after an agent-owned settings
    /// change. It clones to add settings epochs, and otherwise only when
    /// something actually changed.
    fn publish_inventory(&self) {
        let health = self.inventory_health();
        match &self.inventory {
            InventoryState::Ready {
                inventories,
                standalone,
                hid_open_failures,
            } => {
                let inventories = published_inventories(inventories, &self.settings_epochs);
                self.observable
                    .set_inventory(health, &inventories, standalone, *hid_open_failures);
            }
            InventoryState::Pending | InventoryState::Unavailable => {
                self.observable.set_inventory(health, &[], &[], false);
            }
        }
    }

    /// Record that enumeration has never worked and has stopped being treated
    /// as "still starting" (persistent initial failure, or the watcher died).
    /// Downgrades only the pending state: once a snapshot exists the
    /// last good device set stays authoritative - the same policy as the
    /// watcher skipping failed mid-session ticks.
    pub fn mark_inventory_unavailable(&mut self) {
        if matches!(self.inventory, InventoryState::Pending) {
            self.inventory = InventoryState::Unavailable;
            self.publish_inventory();
        }
    }

    /// Foreground-app change -> re-overlay per-app bindings on the hook maps and
    /// republish the capture plans, whose binding maps and divert sets are
    /// per-app effective too (HID++ dispatch reads them at event time). Both
    /// hook maps are recomputed: a per-app override of the gesture owner turns
    /// it into a single action for that app, dropping it from the OS-hook
    /// gesture set - so the gesture map is app-scoped too. The dedicated HID++
    /// gesture map is not app-scoped and stays untouched.
    ///
    /// Only the identifier decides whether any of that runs: an application
    /// that merely changed its localized name resolves to the same bindings,
    /// and republishing for it could restart a capture session (a plan's
    /// divert set is part of its identity) over nothing. The observable cell
    /// still gets the whole value - it dedupes on its own, and its recent list
    /// is the only source a client has for these identifiers. Returns whether
    /// the app changed in a way that alters bindings (the old or new app has a
    /// per-app override), so active button lifecycles must be canceled.
    pub fn set_current_app(&mut self, app: Option<ForegroundApp>) -> bool {
        let id = app.as_ref().map(|app| app.id.clone());
        let display_name = app.as_ref().map(|app| app.display_name.clone());
        self.observable.set_foreground(app);
        if id == self.current_app {
            return false;
        }
        let prev_mouse_app = self.mouse_context().0.map(str::to_owned);
        let previous = std::mem::replace(&mut self.current_app, id);
        self.publish_hook_maps(self.hook_maps_for(self.current_device()));
        self.publish_scroll_policy();
        self.publish_scroll_inversion(self.current_key());
        // Capture plans, DPI cycles, and pointer speeds are app-scoped;
        // republish them with the foreground app's effective settings.
        self.publish_device_runtime();
        if prev_mouse_app.as_deref() != self.mouse_context().0 {
            self.apply_app_mouse_settings(prev_mouse_app.as_deref());
        }
        // Only a per-app override on either side changes what a held button
        // resolves to. Without one, keep the hold: a gesture that switches
        // desktops changes the front app and must not end its own hold (#1634).
        let overridden = |app: Option<&str>| {
            app.is_some_and(|app| {
                self.config
                    .devices
                    .keys()
                    .any(|key| self.config.has_app_override(key, app))
            })
        };
        let next_has_override = overridden(self.current_app.as_deref());
        if let Some(app_id) = self.current_app.as_deref()
            && !openlogi_core::brand::is_openlogi_foreground_id(app_id)
        {
            let label = display_name.unwrap_or_else(|| app_id.to_string());
            let signal = PopupSignalContext {
                trigger: PopupTriggerKind::ActiveAppChanged,
                active: Some(next_has_override),
                state_label: if next_has_override {
                    "Custom".into()
                } else {
                    "Default".into()
                },
                device: None,
                app: Some(app_id.to_string()),
                value: Some(label.clone()),
                default_title: format!("Profile: {label}"),
                subtitle: None,
            };
            let _ = self.observable.status_toast().announce_signal(
                &self.config.app_settings,
                &signal,
                StatusToastIcon::Profile,
                self.config.app_settings.popup_events.profile_switch && next_has_override,
            );
        }
        overridden(previous.as_deref()) || next_has_override
    }

    /// Publish a pointer-window change separately from keyboard focus. The
    /// target travels in the same snapshot as its effective mouse bindings.
    /// Returns whether pointer-scoped presses must be canceled.
    pub fn set_pointer_context(&mut self, context: openlogi_hook::PointerContext) -> bool {
        if self.pointer_context == context {
            return false;
        }
        let (prev_app, previous) = self.mouse_context();
        let prev_mouse_app = prev_app.map(str::to_owned);
        let elevated_changed =
            self.pointer_context.elevated_above_self != context.elevated_above_self;
        self.pointer_context = context;
        if self.config.app_settings.mouse_profile_target == MouseProfileTarget::Focused {
            if elevated_changed {
                self.publish_scroll_policy();
                self.publish_capture_plans();
            }
            return false;
        }
        self.publish_hook_maps(self.hook_maps_for(self.current_device()));
        self.publish_scroll_policy();
        self.publish_scroll_inversion(self.current_key());
        self.publish_capture_plans();
        let (next_app, next_target) = self.mouse_context();
        if prev_mouse_app.as_deref() != next_app {
            self.rebuild_dpi_cycles(self.current_key());
            self.publish_pointer_speeds(self.current_key());
            publish_arc_if_changed(&self.hidpp10_specs_tx, self.hidpp10_specs_for());
            self.apply_app_mouse_settings(prev_mouse_app.as_deref());
        }
        previous != next_target
    }

    /// Replace the config (after `config.toml` changed) and rebuild everything.
    /// The file is one the agent did not see saved, as at startup or after a
    /// hand edit (see [`ConfigSource::Loaded`]).
    pub fn reload_config(&mut self, config: Config) {
        self.reload_from(config, ConfigSource::Loaded);
    }

    /// [`Self::reload_config`] after the GUI saved `saved`, with `config`
    /// read from a file at revision `read`. A file still at the revision the
    /// GUI wrote is its save; another was edited since, and loads as
    /// [`Self::reload_config`] loads it (see [`ConfigSource::of_saved`]).
    pub fn reload_saved_config(
        &mut self,
        config: Config,
        read: ConfigRevision,
        saved: &SavedConfig,
    ) {
        self.reload_from(config, ConfigSource::of_saved(read, saved));
    }

    /// Replace the config from `source` and write each light it changed.
    fn reload_from(&mut self, config: Config, source: ConfigSource<'_>) {
        let writes = self.replace_config_from(config, source);
        self.write_lights(writes);
    }

    fn write_lights(&self, writes: Vec<LightWrite>) {
        for write in writes {
            self.shared.hardware.set_light_in_background(
                Some(write.route),
                &write.light,
                write.capabilities,
            );
        }
    }

    /// Everything [`Self::reload_config`] does except the light writes, which
    /// it returns instead: one per online light whose settings changed.
    #[cfg(test)]
    fn replace_config(&mut self, config: Config) -> Vec<LightWrite> {
        self.replace_config_from(config, ConfigSource::Loaded)
    }

    /// [`Self::replace_config`] for [`Self::reload_saved_config`].
    #[cfg(test)]
    fn replace_saved_config(&mut self, config: Config, chosen: &[ChosenLight]) -> Vec<LightWrite> {
        self.replace_config_from(config, ConfigSource::Saved { chosen })
    }

    fn replace_config_from(&mut self, config: Config, source: ConfigSource<'_>) -> Vec<LightWrite> {
        let previous_lights = self.effective_online_lights();
        let previous = std::mem::replace(&mut self.config, config);
        self.shared
            .media_hold_to_seek
            .store(self.config.app_settings.media_hold_to_seek, Ordering::Release);
        self.forget_saved_light_changes(&previous, source);
        // Parameter-only edits must not erase a transient manual choice while
        // the light remains camera-linked. Changing the policy invalidates it.
        self.publish_scroll_policy();
        openlogi_inject::set_desktop_switch(desktop_switch(&self.config.app_settings));
        self.observable
            .set_launch_at_login(self.config.app_settings.launch_at_login);
        let retained_overrides: HashSet<String> = self
            .manual_light_overrides
            .keys()
            .filter(|key| {
                self.config
                    .light(key)
                    .is_some_and(|light| light.auto_camera)
            })
            .cloned()
            .collect();
        self.manual_light_overrides
            .retain(|key, _| retained_overrides.contains(key));
        self.current = pick_current(&self.devices, self.config.selected_device());
        self.rebuild();
        self.apply_native_wheel_modes();
        self.apply_changed_fn_locks(&previous);
        self.apply_changed_force_sensing(&previous);
        self.apply_changed_button_swaps(&previous);
        for dev in &self.devices {
            let was_enabled = dev
                .resolve_config_key(&previous)
                .is_some_and(|key| previous.device_enabled(key.as_str()));
            let enabled = dev
                .resolve_config_key(&self.config)
                .is_some_and(|key| self.config.device_enabled(key.as_str()));
            if was_enabled
                && !enabled
                && let Some(route) = &dev.route
            {
                self.shared.disabled_keys_order.retire(route);
            }
            if self.sync_disabled_keys_policy(dev)
                && dev.online
                && let Some(route) = &dev.route
            {
                let _ = self.shared.reapply_disabled_keys(route);
            }
        }

        self.apply_changed_pointer_speeds(&previous);
        self.apply_changed_smartshift(&previous);
        self.apply_enabled_os_layouts(&previous);
        let writes = changed_follower_cookies(
            &previous,
            &self.config,
            &self.devices,
            &mut self.follower_cookies(),
        );
        self.write_follower_cookies(writes);
        // Focused mode ignores pointer contexts, so the watcher parks; a
        // switch back to pointer mode resumes it with an immediate query.
        crate::watchers::pointer::set_profile_target(self.config.app_settings.mouse_profile_target);
        self.changed_lights(&previous_lights)
    }

    /// Put each keyboard whose "keep OS layout" just took effect - turned on,
    /// or its device re-enabled - on the host OS's layout. Turning it off
    /// leaves the keyboard's layout where it is, as in Logi Options+, and
    /// withdraws a layout write still queued for it.
    fn apply_enabled_os_layouts(&self, previous: &Config) {
        self.kept_os_layouts
            .retain(|key| config_keeps_os_layout(&self.config, key));
        for dev in newly_kept_os_layouts(previous, &self.config, &self.devices) {
            self.keep_os_layout(dev);
        }
    }

    fn sync_disabled_keys_policy(&self, dev: &AgentDevice) -> bool {
        let Some(route) = &dev.route else {
            return false;
        };
        self.shared.disabled_keys_order.sync_policy(
            route,
            dev.resolve_config_key(&self.config)
                .and_then(|key| configured_disabled_keys(&self.config, key.as_str())),
        )
    }

    /// Push a changed Fn-lock setting to the online keyboard it belongs to.
    /// Only the values that differ from `previous` are written, so an
    /// unrelated save never undoes an Fn+Esc the user pressed on the keyboard.
    /// The GUI toggle also writes directly through
    /// [`SharedHandles::set_fn_lock`]; both writes are ordered per keyboard,
    /// so the newest request is the one that stays. The reconnect path is
    /// [`Self::reapply_volatile_settings`].
    fn apply_changed_fn_locks(&self, previous: &Config) {
        for dev in self.devices.iter().filter(|dev| dev.online) {
            let Some(route) = dev.route.clone() else {
                continue;
            };
            let fn_lock = self.config.fn_lock(&dev.config_key);
            if fn_lock == previous.fn_lock(&dev.config_key) {
                continue;
            }
            if let Some(fn_lock) = fn_lock {
                self.shared.write_fn_lock_in_background(&route, fn_lock);
            }
        }
    }

    /// Push a changed press force to the online, enabled force-sensing
    /// device it belongs to - [`changed_force_sensing`] picks the writes. The
    /// GUI also writes directly through [`SharedHandles::set_force_sensing`];
    /// both writes are ordered per device, so the newest request is the one
    /// that stays.
    fn apply_changed_force_sensing(&self, previous: &Config) {
        for (route, force) in changed_force_sensing(previous, &self.config, &self.devices) {
            self.shared.write_force_sensing_in_background(&route, force);
        }
    }

    /// Push a changed `swap_left_right` setting to each online, enabled mouse
    /// that performs left/right primary button swap in hardware.
    fn apply_changed_button_swaps(&self, previous: &Config) {
        for dev in self
            .devices
            .iter()
            .filter(|dev| {
                dev.online
                    && self.config.device_enabled(&dev.config_key)
                    && device_supports_hardware_button_swap(dev)
            })
        {
            let Some(route) = dev.route.clone() else {
                continue;
            };
            let swapped = self.config.swap_left_right(&dev.config_key);
            let was_enabled = previous.device_enabled(&dev.config_key);
            if !was_enabled || swapped != previous.swap_left_right(&dev.config_key) {
                self.shared.write_button_swap_in_background(&route, swapped);
            }
        }
    }

    /// End precision mode on every mouse whose speed, DPI or button
    /// assignments the reload changed, online or not, and push the resulting
    /// speed to the online ones (see [`crate::pointer_speed`]). An unrelated
    /// save writes nothing, as for [`Self::apply_changed_fn_locks`].
    fn apply_changed_pointer_speeds(&self, previous: &Config) {
        // A DPI is saved per link (with optional per-app override), so compare
        // for the link and active mouse app each known mouse is on.
        let (app, _) = self.mouse_context();
        let dpi_changed: HashSet<&str> = self
            .devices
            .iter()
            .filter(|dev| {
                configured_dpi_for_app(previous, dev, app)
                    != configured_dpi_for_app(&self.config, dev, app)
            })
            .map(|dev| dev.config_key.as_str())
            .collect();
        let scaled_changed: HashSet<&str> = self
            .devices
            .iter()
            .filter(|dev| {
                devices::configured_pointer_speed_for_app(previous, dev, app)
                    != devices::configured_pointer_speed_for_app(&self.config, dev, app)
            })
            .map(|dev| dev.config_key.as_str())
            .collect();
        let change = |key: &str| ReloadChange {
            speed: self.config.pointer_speed(key) != previous.pointer_speed(key)
                || scaled_changed.contains(key)
                || dpi_changed.contains(key),
            assignments: assignments_changed(previous, &self.config, key),
        };
        for write in self.shared.pointer_speeds.reload(change, self.speed_mice()) {
            self.write_pointer_speed(write);
        }
        for dev in self
            .devices
            .iter()
            .filter(|dev| dev.online && self.config.device_enabled(&dev.config_key))
        {
            if devices::configured_pointer_speed_for_app(previous, dev, app).is_some()
                && devices::configured_pointer_speed_for_app(&self.config, dev, app).is_none()
                && let Some(route) = dev.route.clone()
            {
                let app_write = self
                    .shared
                    .pointer_speeds
                    .app_write(&route, SavedSpeed::Scaled(None));
                self.write_pointer_speed(SpeedWrite {
                    route,
                    target: crate::pointer_speed::SpeedTarget::Scaled(PointerSpeed::default()),
                    ticket: app_write.ticket,
                    restore: app_write.restore,
                    led: None,
                });
            }
            if configured_dpi_for_app(previous, dev, app).is_some()
                && configured_dpi_for_app(&self.config, dev, app).is_none()
                && let Some(route) = dev.route.clone()
                && let Some(dpi) = self.shared.baseline_dpi_for(&route)
            {
                if let Ok(mut cycles) = self.shared.dpi_cycle.write() {
                    cycles.reapplied(&dev.config_key, dpi);
                }
                let write = self.shared.pointer_speeds.preset_write(&route, dpi);
                self.write_pointer_speed(write);
            }
        }
    }

    /// Dispatch non-blocking per-app DPI and SmartShift updates when a
    /// foreground-app change alters the resolved target on any online mouse.
    fn apply_app_mouse_settings(&self, previous_app: Option<&str>) {
        if self.shared.is_dfu_quiescent() {
            return;
        }
        let (next_app, _) = self.mouse_context();
        for dev in self
            .devices
            .iter()
            .filter(|dev| dev.online && self.config.device_enabled(&dev.config_key))
        {
            let Some(route) = dev.route.clone() else {
                continue;
            };
            let prev_dpi = configured_dpi_for_app(&self.config, dev, previous_app);
            let next_dpi = configured_dpi_for_app(&self.config, dev, next_app);
            if prev_dpi != next_dpi {
                let capture_baseline = prev_dpi.is_none()
                    && configured_dpi(&self.config, dev).is_none()
                    && !self.shared.has_baseline_dpi(&route);
                if let Some(dpi) = next_dpi.or_else(|| self.shared.baseline_dpi_for(&route)) {
                    if let Ok(mut cycles) = self.shared.dpi_cycle.write() {
                        cycles.reapplied(&dev.config_key, dpi);
                    }
                    let write = self.shared.pointer_speeds.preset_write(&route, dpi);
                    if capture_baseline {
                        self.write_pointer_speed_capturing_baseline(write);
                    } else {
                        self.write_pointer_speed(write);
                    }
                } else if prev_dpi.is_some() {
                    let write = self.shared.pointer_speeds.preset_place(&route).aimed(
                        crate::pointer_speed::SpeedTarget::Dpi(openlogi_hid::DpiTarget::Default),
                    );
                    self.write_pointer_speed(write);
                }
            }
            let prev_scaled =
                devices::configured_pointer_speed_for_app(&self.config, dev, previous_app);
            let next_scaled =
                devices::configured_pointer_speed_for_app(&self.config, dev, next_app);
            if prev_scaled != next_scaled {
                let target_speed = next_scaled.unwrap_or_default();
                let app_write = self
                    .shared
                    .pointer_speeds
                    .app_write(&route, SavedSpeed::Scaled(next_scaled));
                self.write_pointer_speed(SpeedWrite {
                    route: route.clone(),
                    target: crate::pointer_speed::SpeedTarget::Scaled(target_speed),
                    ticket: app_write.ticket,
                    restore: app_write.restore,
                    led: None,
                });
            }
            let prev_ss = configured_smartshift_for_app(&self.config, dev, previous_app);
            let next_ss = configured_smartshift_for_app(&self.config, dev, next_app);
            if prev_ss != next_ss {
                let has_global_ss = self
                    .config
                    .devices
                    .get(dev.config_key.as_str())
                    .and_then(|d| d.effective_smartshift(&stable_id(dev).route_key()))
                    .is_some();
                let capture_baseline = prev_ss.is_none() && !has_global_ss;
                self.shared.write_app_smartshift_in_background(
                    &route,
                    next_ss.map(openlogi_hid::SmartShiftStatus::from),
                    capture_baseline,
                );
            }
            let prev_wheel = configured_wheel_mode(
                &self.config,
                dev,
                self.os_mouse_hook_available,
                self.current_key(),
                previous_app,
            );
            let next_wheel = configured_wheel_mode(
                &self.config,
                dev,
                self.os_mouse_hook_available,
                self.current_key(),
                next_app,
            );
            if prev_wheel != next_wheel
                && !self.sanitizing_routes.contains(&route)
                && let Some(change) = next_wheel
            {
                crate::hardware::write_scroll_wheel_mode_in_background(
                    self.shared.device(&route),
                    change,
                    self.shared.capture_plans.clone(),
                );
            }
        }
    }

    /// Push a changed effective SmartShift setting (global or active per-app
    /// override) to each online mouse after a config reload.
    fn apply_changed_smartshift(&self, previous: &Config) {
        let (app, _) = self.mouse_context();
        for dev in self
            .devices
            .iter()
            .filter(|dev| dev.online && self.config.device_enabled(&dev.config_key))
        {
            let Some(route) = dev.route.clone() else {
                continue;
            };
            let prev_ss = configured_smartshift_for_app(previous, dev, app);
            let next_ss = configured_smartshift_for_app(&self.config, dev, app);
            if prev_ss != next_ss {
                let has_global_ss = self
                    .config
                    .devices
                    .get(dev.config_key.as_str())
                    .and_then(|d| d.effective_smartshift(&stable_id(dev).route_key()))
                    .is_some();
                let capture_baseline = prev_ss.is_none() && !has_global_ss && next_ss.is_some();
                self.shared.write_app_smartshift_in_background(
                    &route,
                    next_ss.map(openlogi_hid::SmartShiftStatus::from),
                    capture_baseline,
                );
            }
            let prev_wheel = configured_wheel_mode(
                previous,
                dev,
                self.os_mouse_hook_available,
                self.current_key(),
                app,
            );
            let next_wheel = configured_wheel_mode(
                &self.config,
                dev,
                self.os_mouse_hook_available,
                self.current_key(),
                app,
            );
            if prev_wheel != next_wheel
                && !self.sanitizing_routes.contains(&route)
                && let Some(change) = next_wheel
            {
                crate::hardware::write_scroll_wheel_mode_in_background(
                    self.shared.device(&route),
                    change,
                    self.shared.capture_plans.clone(),
                );
            }
        }
    }

    fn write_pointer_speed(&self, write: SpeedWrite) {
        self.write_pointer_speed_inner(write, false);
    }

    fn write_pointer_speed_capturing_baseline(&self, write: SpeedWrite) {
        self.write_pointer_speed_inner(write, true);
    }

    fn write_pointer_speed_inner(&self, write: SpeedWrite, capture_baseline: bool) {
        let SpeedWrite {
            route,
            target,
            ticket,
            restore,
            led,
        } = write;
        let speeds = Arc::clone(&self.shared.pointer_speeds);
        let before = capture_baseline.then(crate::dpi::DpiBeforeShift::default);
        let before_read = before.clone();
        let baseline = Arc::clone(&self.shared.baseline_dpi);
        let route_key = route.clone();
        let hidpp10_wpid = self.shared.hidpp10_wpid(&route);
        write_pointer_speed_with_wpid_in_background(
            self.shared.device(&route),
            ticket,
            target,
            hidpp10_wpid,
            led,
            before,
            move || {
                if let Some(before_read) = before_read
                    && let Some(captured) = before_read.get()
                    && let Ok(mut map) = baseline.write()
                {
                    map.entry(route_key).or_insert(captured);
                }
                if let Some(restore) = restore {
                    speeds.restored(&restore);
                }
            },
            || {},
        );
    }

    /// The effective settings of every online standalone light, keyed by its
    /// config key: what [`Self::changed_lights`] compares a reload against.
    fn effective_online_lights(&self) -> HashMap<String, LightSettings> {
        self.online_lights()
            .filter_map(|(dev, _, _)| {
                let light = self.effective_light_settings(&dev.config_key)?;
                Some((dev.config_key.clone(), light))
            })
            .collect()
    }

    /// The online lights a config reload has to write: those whose effective
    /// settings now send other commands than they did in `previous`. Only a
    /// changed light is written, so an unrelated save never undoes a change
    /// made on the light itself - the same rule as
    /// [`Self::apply_changed_fn_locks`]. A flipped camera policy or a dropped
    /// manual override changes the effective power, so it is written too.
    fn changed_lights(&self, previous: &HashMap<String, LightSettings>) -> Vec<LightWrite> {
        self.online_lights()
            .filter_map(|(dev, route, capabilities)| {
                let light = self.effective_light_settings(&dev.config_key)?;
                let unchanged = previous.get(&dev.config_key).is_some_and(|before| {
                    commands_for_light_settings(*before, capabilities)
                        == commands_for_light_settings(light, capabilities)
                });
                (!unchanged).then(|| LightWrite {
                    route: route.clone(),
                    light,
                    capabilities,
                })
            })
            .collect()
    }

    /// Every online device with a route and standalone-light controls.
    fn online_lights(
        &self,
    ) -> impl Iterator<Item = (&AgentDevice, &DeviceRoute, LightCapabilities)> {
        self.devices
            .iter()
            .filter(|dev| dev.online)
            .filter_map(|dev| Some((dev, dev.route.as_ref()?, dev.light_capabilities?)))
    }
}

/// Resolve the physical transport class and `(vendor_id, product_id)` for one
/// HID++ device route using the latest inventory snapshot.
fn resolve_device_firmware_transport(
    route: &DeviceRoute,
    inventories: &[DeviceInventory],
    wpid: Option<u16>,
) -> (FirmwareTransportKind, u16, u16) {
    match route {
        DeviceRoute::Bolt { receiver_uid, .. } => {
            let receiver_pid = inventories
                .iter()
                .find(|inv| {
                    inv.receiver
                        .unique_id
                        .as_deref()
                        .is_some_and(|uid| uid.eq_ignore_ascii_case(receiver_uid))
                })
                .map_or(0, |inv| inv.receiver.product_id);
            (
                FirmwareTransportKind::BoltReceiver,
                openlogi_hid::LOGITECH_VENDOR_ID,
                wpid.unwrap_or(receiver_pid),
            )
        }
        DeviceRoute::Unifying { receiver_uid, .. } => {
            let receiver_pid = inventories
                .iter()
                .find(|inv| {
                    inv.receiver
                        .unique_id
                        .as_deref()
                        .is_some_and(|uid| uid.eq_ignore_ascii_case(receiver_uid))
                })
                .map_or(0, |inv| inv.receiver.product_id);
            (
                FirmwareTransportKind::UnifyingReceiver,
                openlogi_hid::LOGITECH_VENDOR_ID,
                wpid.unwrap_or(receiver_pid),
            )
        }
        DeviceRoute::Direct {
            vendor_id,
            product_id,
        } => {
            let model_info = inventories.iter().find_map(|inv| {
                inv.paired.iter().find_map(|paired| {
                    (DeviceRoute::for_slot(inv, paired.slot).as_ref() == Some(route))
                        .then_some(paired.model_info.as_ref())
                        .flatten()
                })
            });
            let transport = match model_info.and_then(|info| info.transport_for_product_id(*product_id))
            {
                Some(ModelTransport::Usb) => FirmwareTransportKind::Usb,
                Some(ModelTransport::Bluetooth | ModelTransport::Btle) => {
                    FirmwareTransportKind::BluetoothDirect
                }
                Some(ModelTransport::Equad) => FirmwareTransportKind::BoltReceiver,
                None => model_info.map_or(FirmwareTransportKind::Unknown, |info| {
                    if info.transports.usb && !info.transports.btle && !info.transports.bluetooth {
                        FirmwareTransportKind::Usb
                    } else if (info.transports.btle || info.transports.bluetooth)
                        && !info.transports.usb
                    {
                        FirmwareTransportKind::BluetoothDirect
                    } else {
                        FirmwareTransportKind::Unknown
                    }
                }),
            };
            (transport, *vendor_id, *product_id)
        }
        DeviceRoute::RawHid {
            vendor_id,
            product_id,
            ..
        } => (FirmwareTransportKind::Unknown, *vendor_id, *product_id),
    }
}

/// One standalone-light write a config reload queues.
#[derive(Debug, PartialEq)]
struct LightWrite {
    route: DeviceRoute,
    light: LightSettings,
    capabilities: LightCapabilities,
}

/// Return the next supported `0x1982` backlight effect after `current`.
fn backlight_inhibit_reason(
    status: openlogi_core::hid::BacklightStatus,
    power_save: bool,
    battery_pct: Option<u8>,
) -> Option<openlogi_ipc::BacklightInhibitReason> {
    match status {
        openlogi_core::hid::BacklightStatus::AlsSaturated => {
            Some(openlogi_ipc::BacklightInhibitReason::AmbientLightSaturated)
        }
        openlogi_core::hid::BacklightStatus::DisabledByCriticalBattery => {
            Some(openlogi_ipc::BacklightInhibitReason::LowBatteryPowerSave)
        }
        _ if power_save && battery_pct.is_some_and(|pct| pct < 10) => {
            Some(openlogi_ipc::BacklightInhibitReason::LowBatteryPowerSave)
        }
        _ => None,
    }
}

fn next_backlight_effect(current: BacklightEffect, supported: BacklightEffects) -> BacklightEffect {
    const ORDER: [(BacklightEffect, BacklightEffects); 7] = [
        (BacklightEffect::Static, BacklightEffects::STATIC),
        (BacklightEffect::Breathing, BacklightEffects::BREATHING),
        (BacklightEffect::Contrast, BacklightEffects::CONTRAST),
        (BacklightEffect::Reaction, BacklightEffects::REACTION),
        (BacklightEffect::Random, BacklightEffects::RANDOM),
        (BacklightEffect::Waves, BacklightEffects::WAVES),
        (BacklightEffect::None, BacklightEffects::NONE),
    ];
    let available: Vec<BacklightEffect> = ORDER
        .iter()
        .filter(|&(_, flag)| supported.contains(*flag))
        .map(|&(effect, _)| effect)
        .collect();
    if available.is_empty() {
        return BacklightEffect::Static;
    }
    match available.iter().position(|&e| e == current) {
        Some(idx) => available[(idx + 1) % available.len()],
        None => available[0],
    }
}

fn backlight_effect_label(effect: BacklightEffect) -> &'static str {
    match effect {
        BacklightEffect::Static => "Static",
        BacklightEffect::Breathing => "Breathing",
        BacklightEffect::Contrast => "Contrast",
        BacklightEffect::Reaction => "Reaction",
        BacklightEffect::Random => "Random",
        BacklightEffect::Waves => "Waves",
        BacklightEffect::None => "Off",
    }
}

/// How Previous and Next Desktop switch under `settings`.
fn desktop_switch(settings: &AppSettings) -> openlogi_inject::DesktopSwitch {
    if settings.animate_desktop_switch {
        openlogi_inject::DesktopSwitch::Animated
    } else {
        openlogi_inject::DesktopSwitch::Instant
    }
}

fn initial_scroll_preferences(settings: &AppSettings) -> Arc<ScrollPreferences> {
    let smooth_active = settings
        .effective_smooth_scroll_policy()
        .allows_smooth(None)
        == SmoothVerdict::SmoothHiDpi;
    Arc::new(ScrollPreferences::new(
        smooth_active,
        settings.vertical_scroll_sensitivity,
    ))
}

fn configured_disabled_keys(config: &Config, device_key: &str) -> Option<DisableKeysMask> {
    if !config.device_enabled(device_key) {
        return None;
    }
    config.disabled_keys(device_key).map(|keys| {
        keys.iter()
            .fold(DisableKeysMask::EMPTY, |mask, key| mask | key.mask())
    })
}
/// Replace the value behind an `RwLock`, logging (not panicking) on poison so a
/// background thread that panicked while holding the lock can't take the agent
/// down - it just keeps the stale value until the next successful rebuild.
fn write_value<T>(lock: &RwLock<T>, value: T, name: &str) {
    match lock.write() {
        Ok(mut guard) => *guard = value,
        Err(e) => warn!(error = %e, lock = name, "lock poisoned - keeping stale value"),
    }
}

/// Publish a fresh immutable snapshot only when its projected value changed.
/// A keyboard that could hold the key-capture session: it is enabled, has a
/// route, and at least one of its keys is bound in some profile. `divert` is
/// what the app in front binds, and may be empty.
struct KeyboardCandidate<'a> {
    dev: &'a AgentDevice,
    bindings: BTreeMap<ButtonId, Binding>,
    shift_bindings: BTreeMap<ButtonId, Binding>,
    divert: KeyboardDivertSet,
    gaming: GamingWanted,
}

/// What the bindings ask a keyboard capture session to do: the `0x1b04`
/// controls split into the ones the session will arm and the reserved ones it
/// refuses, plus the keypad grid keys it will only ever observe.
#[derive(Debug, Default, PartialEq, Eq)]
struct KeyboardDivertSet {
    wanted: BTreeMap<u16, ButtonId>,
    reserved: Vec<u16>,
    grid: BTreeMap<u8, ButtonId>,
}

impl KeyboardDivertSet {
    /// Whether the session would capture no key at all.
    fn captures_nothing(&self) -> bool {
        self.wanted.is_empty() && self.grid.is_empty()
    }
}

/// Whether a keyboard control or keypad grid key carries a real action
/// ([`Binding::key_action`]). The capture set and a keypad key's face both
/// decide "does this key do anything" there.
fn is_bound_key(binding: &Binding) -> bool {
    binding.key_action().is_some()
}

/// What a keypad grid key shows for `binding`: blank exactly when the key does
/// nothing, else the glyph of [`Binding::key_action`].
fn key_face(binding: Option<&Binding>) -> KeyFace {
    binding
        .and_then(Binding::key_action)
        .map_or(KeyFace::Blank, |action| {
            KeyFace::Icon(ActionRingIcon::for_action(&action))
        })
}

/// Whether `dev` is a `0x1b04`-capable keyboard whose host-executed default
/// controls ([`openlogi_core::binding::Cid::host_defaults`]) should be armed
/// out of the box, mirroring Logi Options+'s `defaults_control_win.json`.
///
/// Keypads (`DeviceKind::Numpad`), `0x8010`-only gaming keyboards (`buttons ==
/// false`), and unprobed slots (`capabilities == None`) return `false`.
fn keyboard_uses_host_defaults(dev: &AgentDevice) -> bool {
    dev.kind == DeviceKind::Keyboard && dev.capabilities.is_some_and(|caps| caps.buttons)
}

fn device_supports_hardware_button_swap(dev: &AgentDevice) -> bool {
    is_hidpp_device(dev) && dev.capabilities.is_some_and(|caps| caps.button_swap)
}

/// When `config.fn_triggers_mx_shift(config_key)` is `true`, bind each matching
/// `Fn` control ID in [`DUOLINK_FN_CIDS`] (`0x0154`, `0x00c1`) to
/// [`openlogi_core::binding::Action::GShift`] unless the user explicitly bound
/// that CID to another action.
fn seed_duolink_fn_controls(
    config: &Config,
    config_key: &str,
    divertable_cids: &[u16],
    bindings: &mut BTreeMap<ButtonId, Binding>,
) {
    if !config.fn_triggers_mx_shift(config_key) {
        return;
    }
    if divertable_cids.is_empty() {
        for cid in DUOLINK_FN_CIDS {
            bindings
                .entry(ButtonId::Control(openlogi_core::binding::Cid::new(cid)))
                .or_insert(Binding::Single(openlogi_core::binding::Action::GShift));
        }
        return;
    }
    for cid in DUOLINK_FN_CIDS {
        if divertable_cids.contains(&cid) {
            bindings
                .entry(ButtonId::Control(openlogi_core::binding::Cid::new(cid)))
                .or_insert(Binding::Single(openlogi_core::binding::Action::GShift));
        }
    }
}

/// Seed `bindings` with Logi Options+-equivalent default actions for host-driven
/// `0x1b04` special keys without overwriting any user global or per-app binding
/// (including an explicit `Action::None` key suppression).
fn seed_host_default_controls(bindings: &mut BTreeMap<ButtonId, Binding>) {
    for (cid, action) in openlogi_core::binding::Cid::host_defaults() {
        bindings
            .entry(ButtonId::Control(cid))
            .or_insert_with(|| Binding::Single(action));
    }
}

/// Which of `bindings` the keyboard capture session takes over.
///
/// A control is diverted whenever it is stored at all, even as
/// [`Action::None`](openlogi_core::binding::Action::None) (which means
/// "suppress this key," not "leave native"):
/// `button_bindings_for` seeds no default for a [`ButtonId::Control`], so
/// presence here is always an explicit user choice (#1747). A keypad grid key
/// is only observed - the session never diverts it, so it cannot suppress the
/// key - and joins the set only when it carries a real action
/// ([`is_bound_key`]).
fn keyboard_divert_set_with_shift(
    bindings: &BTreeMap<ButtonId, Binding>,
    shift_bindings: &BTreeMap<ButtonId, Binding>,
) -> KeyboardDivertSet {
    let mut set = keyboard_divert_set(bindings);
    for button in shift_bindings.keys() {
        let Some(cid) = button.cid().map(openlogi_core::binding::Cid::raw) else {
            continue;
        };
        if is_reserved_keyboard_control(cid) {
            if !set.reserved.contains(&cid) {
                set.reserved.push(cid);
            }
        } else {
            set.wanted.entry(cid).or_insert(*button);
        }
    }
    set
}

fn keyboard_divert_set(bindings: &BTreeMap<ButtonId, Binding>) -> KeyboardDivertSet {
    let mut set = KeyboardDivertSet::default();
    for (button, binding) in bindings {
        // A grid key's identity is its position, and the session observes it
        // without writing anything. Bound on any page, the physical key joins
        // the observed set, so a page turn - which only changes what a press
        // dispatches - never changes the capture identity and never restarts
        // the session.
        if let Some(slot) = button.grid_slot() {
            if is_bound_key(binding) {
                set.grid.insert(slot.key.index(), ButtonId::grid(slot.key));
            }
            continue;
        }
        let Some(cid) = button.cid().map(openlogi_core::binding::Cid::raw) else {
            continue;
        };
        if is_reserved_keyboard_control(cid) {
            set.reserved.push(cid);
        } else {
            set.wanted.insert(cid, *button);
        }
    }
    set
}

/// What `dev`'s capture session does with a G-series gaming cluster: nothing
/// until the user hands G1-G5 to OpenLogi on this device, then the whole
/// `0x8010` row, plus M1-M3 when the device has them, plus MR in
/// [`GamingKeyMode::NineButtons`]. Bound or not, every G-key is then
/// OpenLogi's, so the takeover is an explicit per-device choice.
fn gaming_wanted(config: &Config, dev: &AgentDevice) -> GamingWanted {
    let Some(capabilities) = dev.capabilities.as_ref().filter(|c| c.g_keys) else {
        return GamingWanted::default();
    };
    if config.g_key_owner(&dev.config_key) != GKeyOwner::OpenLogi {
        return GamingWanted::default();
    }
    let nine_buttons = config.gaming_key_mode(&dev.config_key) == GamingKeyMode::NineButtons;
    let mode_keys = ModeKey::ALL
        .into_iter()
        .filter(|key| match key.profile() {
            Some(_) => capabilities.m_keys,
            None => capabilities.macro_record && nine_buttons,
        })
        .collect();
    GamingWanted {
        take_g_row: true,
        mode_keys,
    }
}

/// Whether `config_key` binds a key the capture session would take over in
/// its device-wide profile or in any of its per-app profiles. The
/// device-wide profile is read with the defaults the session dispatches, so
/// a keypad with more than one page captures its paging keys even with
/// nothing else bound. A per-app override replaces the whole button with a
/// single action, so its presence captures the key exactly as the same
/// device-wide binding does.
fn binds_keys_in_some_profile(
    config: &Config,
    config_key: &str,
    divertable_cids: &[u16],
) -> bool {
    let mut device_wide = button_bindings_for(config, Some(config_key), None, None);
    seed_duolink_fn_controls(config, config_key, divertable_cids, &mut device_wide);
    let shift = shift_bindings_for(config, config_key);
    !keyboard_divert_set_with_shift(&device_wide, &shift).captures_nothing()
        || config
            .app_profiles(config_key)
            .filter_map(|app| config.per_app_overrides(config_key, app))
            .any(|overrides| !keyboard_divert_set(overrides).captures_nothing())
}

fn publish_arc_if_changed<T: PartialEq>(publication: &watch::Sender<Arc<T>>, value: T) {
    publication.send_if_modified(|current| {
        if current.as_ref() == &value {
            return false;
        }
        *current = Arc::new(value);
        true
    });
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod popup_trigger_tests {
    use std::sync::Arc;

    use openlogi_core::config::{
        Config, CustomPopupRule, PopupAccent, PopupStateFilter, PopupTriggerKind,
    };
    use openlogi_core::device::{
        BatteryInfo, BatteryLevel, BatteryStatus, Capabilities, DeviceInventory, DeviceKind,
        DeviceModelInfo, DeviceTransports, PairedDevice, ReceiverInfo,
    };
    use openlogi_hid::{DIRECT_DEVICE_INDEX, DeviceRoute};
    use openlogi_ipc::{StatusToastAccent, StatusToastIcon};

    use super::Orchestrator;
    use crate::observable::ObservableState;

    fn test_mouse_inventory(
        serial: &str,
        codename: &str,
        battery: Option<BatteryInfo>,
    ) -> DeviceInventory {
        DeviceInventory {
            receiver: ReceiverInfo {
                name: codename.to_string(),
                vendor_id: 0x046d,
                product_id: 0xb034,
                unique_id: None,
            },
            paired: vec![PairedDevice {
                slot: DIRECT_DEVICE_INDEX,
                codename: Some(codename.to_string()),
                wpid: None,
                kind: DeviceKind::Mouse,
                online: true,
                battery,
                model_info: Some(DeviceModelInfo {
                    entity_count: 1,
                    serial_number: Some(serial.to_string()),
                    unit_id: [0x12, 0x34, 0x56, 0x78],
                    transports: DeviceTransports::default(),
                    model_ids: [0xb034, 0, 0],
                    extended_model_id: 2,
                }),
                capabilities: Some(Capabilities::presumed_from_kind(DeviceKind::Mouse)),
                divertable_cids: Vec::new(),
                settings_revision: 0,
                hidpp10: false,
                physical_layout: None,
            }],
        }
    }

    #[tokio::test]
    async fn battery_state_changed_fires_custom_rule_without_duplicate_notice() {
        let mut config = Config::default();
        config.app_settings.hud_advanced_mode = true;
        config.app_settings.hud_custom_rules = vec![CustomPopupRule {
            id: "bat-rule".to_string(),
            enabled: true,
            trigger: PopupTriggerKind::BatteryStateChanged,
            state_filter: PopupStateFilter::Any,
            target_filter: Some("MX Master 3S".to_string()),
            message_template: "Charge {device} now ({value})".to_string(),
            accent: PopupAccent::Critical,
            duration_ms: Some(2000),
        }];
        let observable = Arc::new(ObservableState::new("test".to_string()));
        let mut orch = Orchestrator::new(config, Arc::clone(&observable));

        let low_battery = BatteryInfo {
            percentage: Some(12),
            level: BatteryLevel::Low,
            status: BatteryStatus::Discharging,
        };
        let inv = test_mouse_inventory("SER999", "MX Master 3S", Some(low_battery));
        orch.refresh_inventory(&[inv], &[], false);

        let toast = observable
            .status_toast()
            .observe(0)
            .await
            .shown
            .expect("custom battery toast must fire");
        assert_eq!(toast.icon, StatusToastIcon::Battery);
        assert_eq!(toast.title, "Charge MX Master 3S now (12%)");
        assert_eq!(toast.accent, StatusToastAccent::Critical);
        assert!(toast.active);

        let notices = observable.notices().observe(0).await.notices;
        assert!(
            notices.is_empty(),
            "custom battery rule must suppress duplicate built-in low-battery notice"
        );
    }

    #[tokio::test]
    async fn device_connection_announces_pretty_first_connect_and_usb_disconnect() {
        let mut config = Config::default();
        config.app_settings.popup_events.device_connection = true;
        let observable = Arc::new(ObservableState::new("test".to_string()));
        let mut orch = Orchestrator::new(config, Arc::clone(&observable));

        // Initial empty enumeration completes cold boot.
        orch.refresh_inventory(&[], &[], false);
        assert!(observable.status_toast().observe(0).await.shown.is_none());

        // First-time USB/Bluetooth connection resolves pretty codename from `next`.
        let inv = test_mouse_inventory("SER111", "MX MASTER 3S", None);
        orch.refresh_inventory(&[inv], &[], false);
        let connected = observable
            .status_toast()
            .observe(0)
            .await
            .shown
            .expect("first connect toast");
        assert_eq!(connected.icon, StatusToastIcon::Device);
        assert!(connected.active);
        assert_eq!(connected.title, "MX Master 3S: Connected");

        // Unplugging the USB/Bluetooth device removes it completely from `next`.
        orch.refresh_inventory(&[], &[], false);
        let disconnected = observable
            .status_toast()
            .observe(0)
            .await
            .shown
            .expect("disconnect toast when device disappears from inventory");
        assert_eq!(disconnected.icon, StatusToastIcon::Device);
        assert!(!disconnected.active);
        assert_eq!(disconnected.title, "MX Master 3S: Disconnected");
    }

    #[tokio::test]
    async fn announce_wheel_mode_distinguishes_ratchet_and_free_spin() {
        let config = Config::default();
        let observable = Arc::new(ObservableState::new("test".to_string()));
        let mut orch = Orchestrator::new(config, Arc::clone(&observable));

        let inv = test_mouse_inventory("SER222", "MX Master 3S", None);
        let route = DeviceRoute::for_slot(&inv, DIRECT_DEVICE_INDEX).expect("direct route");
        orch.refresh_inventory(&[inv], &[], false);

        orch.announce_wheel_mode(&route, Some(true));
        let ratchet = observable
            .status_toast()
            .observe(0)
            .await
            .shown
            .expect("ratchet toast");
        assert_eq!(ratchet.icon, StatusToastIcon::WheelMode);
        assert!(ratchet.active);
        assert_eq!(ratchet.title, "Wheel mode: Ratchet");
        assert_eq!(ratchet.subtitle.as_deref(), Some("MX Master 3S"));

        orch.announce_wheel_mode(&route, Some(false));
        let free_spin = observable
            .status_toast()
            .observe(0)
            .await
            .shown
            .expect("free-spin toast");
        assert_eq!(free_spin.icon, StatusToastIcon::WheelMode);
        assert!(!free_spin.active);
        assert_eq!(free_spin.title, "Wheel mode: Free spin");
        assert_eq!(free_spin.subtitle.as_deref(), Some("MX Master 3S"));
    }

    #[test]
    fn record_toggled_smartshift_persists_free_spin_cancels_confirm_retries_and_bumps_revision() {
        use openlogi_core::config::{SMARTSHIFT_AUTO_DISENGAGE_DEFAULT, SmartShift, WheelMode};
        use openlogi_core::hid::{
            SmartShiftAutoDisengage, SmartShiftMode, SmartShiftStatus, SmartShiftThreshold,
        };

        let mut config = Config::default();
        config.set_smartshift(
            "serial:ser222",
            SmartShift {
                mode: WheelMode::Ratchet,
                auto_disengage: SmartShiftAutoDisengage::Threshold(
                    SMARTSHIFT_AUTO_DISENGAGE_DEFAULT,
                ),
                tunable_torque: None,
            },
        );
        let observable = Arc::new(ObservableState::new("test".to_string()));
        let mut orch = Orchestrator::new(config, Arc::clone(&observable));

        let inv = test_mouse_inventory("SER222", "MX Master 3S", None);
        let route = DeviceRoute::for_slot(&inv, DIRECT_DEVICE_INDEX).expect("direct route");
        orch.refresh_inventory(std::slice::from_ref(&inv), &[], false);

        // First sighting queues the 4 volatile confirmation retries (`1 + 4 = 5`).
        assert!(
            !orch.reapply_followup.is_empty(),
            "cold-start sighting should arm volatile confirmation retries"
        );
        let rev_before = observable.snapshot().inventory[0].paired[0].settings_revision;

        // Toggling to Free spin (even with a sub-floor firmware threshold `4`)
        // must normalize the threshold, persist `WheelMode::Free` into live
        // config, clear `reapply_followup` so confirmation passes 2..5 never
        // revert the wheel to Ratchet, and bump `settings_revision` for the GUI.
        let sub_floor = SmartShiftThreshold::try_new(4).expect("valid firmware threshold");
        let toggled = SmartShiftStatus {
            mode: SmartShiftMode::Free,
            auto_disengage: SmartShiftAutoDisengage::Threshold(sub_floor),
            tunable_torque: None,
        };
        let target = orch
            .record_toggled_smartshift(&route, toggled)
            .expect("online mouse produces persistence target");

        assert_eq!(target.smartshift.mode, WheelMode::Free);
        assert_eq!(
            target.smartshift.auto_disengage,
            SmartShiftAutoDisengage::Threshold(SMARTSHIFT_AUTO_DISENGAGE_DEFAULT)
        );
        assert!(
            orch.reapply_followup.is_empty(),
            "user SmartShift toggle must cancel remaining boot confirmation replays"
        );
        assert_eq!(
            orch.config.devices["serial:ser222"].smartshift,
            Some(target.smartshift)
        );
        let rev_after = observable.snapshot().inventory[0].paired[0].settings_revision;
        assert_eq!(rev_after, rev_before + 1);

        // Simulated disk round-trip + subsequent confirmation refreshes keep Free spin.
        let mut disk_cfg = Config::default();
        assert!(target.apply_to(&mut disk_cfg));
        assert_eq!(
            disk_cfg.devices["serial:ser222"]
                .smartshift
                .map(|ss| ss.mode),
            Some(WheelMode::Free)
        );
        for _ in 0..5 {
            orch.refresh_inventory_for_settings_confirmation(
                std::slice::from_ref(&inv),
                &[],
                false,
            );
            assert_eq!(
                orch.config.devices["serial:ser222"]
                    .smartshift
                    .map(|ss| ss.mode),
                Some(WheelMode::Free)
            );
        }
    }

    #[tokio::test]
    async fn crown_shift_tap_reverses_tool_cycle_and_updates_per_tool_tactile_mode() {
        use openlogi_core::binding::RingAdjustSpec;
        use openlogi_core::hid::{CrownConfig, CrownTactileMode};

        let mut crown_caps = Capabilities::presumed_from_kind(DeviceKind::Keyboard);
        crown_caps.crown = true;
        let inv = DeviceInventory {
            receiver: ReceiverInfo {
                name: "CRAFT".into(),
                vendor_id: 0x046d,
                product_id: 0xb350,
                unique_id: None,
            },
            paired: vec![PairedDevice {
                slot: DIRECT_DEVICE_INDEX,
                codename: Some("CRAFT".into()),
                wpid: None,
                kind: DeviceKind::Keyboard,
                online: true,
                battery: None,
                model_info: Some(DeviceModelInfo {
                    entity_count: 1,
                    serial_number: Some("CRAFT01".into()),
                    unit_id: [0xaa, 0xbb, 0xcc, 0xdd],
                    transports: DeviceTransports::default(),
                    model_ids: [0xb350, 0, 0],
                    extended_model_id: 0,
                }),
                capabilities: Some(crown_caps),
                divertable_cids: Vec::new(),
                settings_revision: 0,
                hidpp10: false,
                physical_layout: None,
            }],
        };

        let mut crown_cfg = CrownConfig {
            tactile_mode: CrownTactileMode::Ratchet,
            tool_cycle: vec![
                RingAdjustSpec::SystemVolume,
                RingAdjustSpec::Zoom,
                RingAdjustSpec::DisplayBrightness,
            ],
            ..CrownConfig::default()
        };
        crown_cfg
            .tool_tactile_modes
            .insert(1, CrownTactileMode::FreeSpin);

        let mut config = Config::default();
        config
            .devices
            .entry("serial:craft01".into())
            .or_default()
            .crown = Some(crown_cfg);

        let observable = Arc::new(ObservableState::new("test".into()));
        let mut orch = Orchestrator::new(config, observable);
        orch.refresh_inventory(&[inv], &[], false);

        // Tool 0 inherits base Ratchet mode.
        assert_eq!(
            orch.effective_crown_for("serial:craft01").tactile_mode,
            CrownTactileMode::Ratchet
        );

        // Forward step (0 -> 1) switches electromagnet spec to FreeSpin.
        assert_eq!(
            orch.cycle_crown_tool_step(Some("serial:craft01"), false),
            Some(1)
        );
        assert_eq!(
            orch.effective_crown_for("serial:craft01").tactile_mode,
            CrownTactileMode::FreeSpin
        );
        let published = orch.shared().crown_touchpad_specs.borrow().clone();
        assert_eq!(
            published[0].crown.as_ref().expect("crown spec").tactile_mode,
            CrownTactileMode::FreeSpin
        );

        // Shift + Tap reverse step (1 -> 0 -> 2) wraps backward cleanly.
        assert_eq!(
            orch.cycle_crown_tool_step(Some("serial:craft01"), true),
            Some(0)
        );
        assert_eq!(
            orch.effective_crown_for("serial:craft01").tactile_mode,
            CrownTactileMode::Ratchet
        );
        assert_eq!(
            orch.cycle_crown_tool_step(Some("serial:craft01"), true),
            Some(2)
        );
    }

    #[test]
    fn pointer_scaling_0x2205_mouse_resolves_pointer_speed_interactive_context_and_per_app_speed() {
        use openlogi_core::app::ForegroundApp;
        use openlogi_core::hid::PointerSpeed;

        use super::InteractiveSpeedKind;

        let mut ergo_caps = Capabilities::presumed_from_kind(DeviceKind::Trackball);
        ergo_caps.pointer = false;
        ergo_caps.pointer_scaling = true;
        let inv = DeviceInventory {
            receiver: ReceiverInfo {
                name: "MX ERGO".into(),
                vendor_id: 0x046d,
                product_id: 0xb01d,
                unique_id: None,
            },
            paired: vec![PairedDevice {
                slot: DIRECT_DEVICE_INDEX,
                codename: Some("MX ERGO".into()),
                wpid: None,
                kind: DeviceKind::Trackball,
                online: true,
                battery: None,
                model_info: Some(DeviceModelInfo {
                    entity_count: 1,
                    serial_number: Some("ERGO01".into()),
                    unit_id: [0x22, 0x05, 0x00, 0x01],
                    transports: DeviceTransports::default(),
                    model_ids: [0xb01d, 0, 0],
                    extended_model_id: 0,
                }),
                capabilities: Some(ergo_caps),
                divertable_cids: Vec::new(),
                settings_revision: 0,
                hidpp10: false,
                physical_layout: None,
            }],
        };

        let base_speed = PointerSpeed::from_slider(0.40);
        let cad_speed = PointerSpeed::from_slider(0.20);
        let mut config = Config::default();
        config.set_pointer_speed("serial:ergo01", base_speed);
        config.set_per_app_pointer_speed("serial:ergo01", "exe:blender.exe", Some(cad_speed));

        let observable = Arc::new(ObservableState::new("test".into()));
        let mut orch = Orchestrator::new(config, observable);
        orch.refresh_inventory(&[inv], &[], false);

        let ctx_default = orch
            .resolve_interactive_dpi_context(Some("serial:ergo01"))
            .expect("0x2205 interactive context");
        assert!(matches!(
            ctx_default.kind,
            InteractiveSpeedKind::PointerSpeed {
                presets: None,
                configured: Some(s),
            } if s == base_speed
        ));

        let _ = orch.set_current_app(Some(ForegroundApp {
            id: "exe:blender.exe".into(),
            display_name: "Blender".into(),
        }));
        let ctx_app = orch
            .resolve_interactive_dpi_context(Some("serial:ergo01"))
            .expect("0x2205 per-app interactive context");
        assert!(matches!(
            ctx_app.kind,
            InteractiveSpeedKind::PointerSpeed {
                configured: Some(s),
                ..
            } if s == cad_speed
        ));
    }
}
