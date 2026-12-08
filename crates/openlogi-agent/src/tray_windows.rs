//! The agent's Windows notification-area (system tray) icon and live Win32 menu.
//!
//! Mirrors the macOS menu-bar item: the always-on agent hosts the tray icon on
//! a dedicated Win32 message-pump thread, while the GPUI settings shell runs on
//! demand. Right-clicking builds a live Win32 `HMENU` from the armed
//! [`Backend`]'s in-memory [`AgentSnapshot`], [`Config`], and cached HID++
//! [`DeviceMemory`]:
//! - Connected device submenus showing device name, battery %, and connection
//!   kind, with live submenus to switch DPI presets (`set_dpi`) and Wheel mode
//!   (`Ratchet`, `Free-spin`, `SmartShift` via `set_smartshift`).
//! - Foreground-app smooth-scroll quick action (`Exclude <app> from smooth
//!   scroll` / `Allow <app> for smooth scroll`) updating `config.toml` via
//!   [`ConfigEdit`] and reloading the agent asynchronously.
//! - `Show FluentLogi`, `Settings`, and `Quit FluentLogi`.

#![expect(
    unsafe_code,
    reason = "raw win32: Shell_NotifyIconW + HMENU popup menu + hidden window message pump"
)]

use std::cell::RefCell;
use std::collections::HashMap;
use std::future::Future;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use openlogi_agent_core::observable::ObservableState;
use openlogi_agent_core::orchestrator::{ConfigReload, SettingError, SharedHandles};
use openlogi_core::app::{SmoothVerdict, normalize_app_pattern};
use openlogi_core::brand::{self, DeeplinkCommand};
use openlogi_core::config::{
    Config, ConfigEdit, SMARTSHIFT_AUTO_DISENGAGE_DEFAULT, SmartShift, SmoothWheelMode,
    SmoothWheelPolicy, canonical_device_key,
};
use openlogi_core::device::DeviceKind;
use openlogi_core::device_order::{DeviceIdentity, DeviceStableId};
use openlogi_core::diagnostics::ConnectionKind;
use openlogi_core::hid::{
    DIRECT_DEVICE_INDEX, DeviceRoute, Dpi, SmartShiftAutoDisengage, SmartShiftMode,
    SmartShiftStatus, WriteError,
};
use openlogi_ipc::AgentSnapshot;
use tracing::{debug, info, warn};

/// Localize a tray string, honoring user-editable external `locales/*.toml`
/// overrides before falling back to the compiled-in `rust_i18n` catalog.
macro_rules! t {
    ($key:expr) => {{
        if let Some(text) = ::openlogi_core::locale::lookup($key, &[]) {
            ::std::borrow::Cow::Owned(text)
        } else {
            ::rust_i18n::t!($key)
        }
    }};
    ($key:expr, $($name:ident => $value:expr),+ $(,)?) => {{
        let pairs: &[(&str, String)] = &[
            $((stringify!($name), ($value).to_string())),+
        ];
        let refs: Vec<(&str, &str)> = pairs
            .iter()
            .map(|(k, v)| (*k, v.as_str()))
            .collect();
        if let Some(text) = ::openlogi_core::locale::lookup($key, &refs) {
            ::std::borrow::Cow::Owned(text)
        } else {
            ::rust_i18n::t!($key, $($name => $value),+)
        }
    }};
}
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::HBRUSH;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
    Shell_NotifyIconW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CW_USEDEFAULT, CreateIconFromResourceEx, CreatePopupMenu, CreateWindowExW,
    DefWindowProcW, DestroyMenu, DispatchMessageW, EnumWindows, GetCursorPos, GetMessageW,
    GetWindowThreadProcessId, HICON, HMENU, IDI_APPLICATION, IsIconic, IsWindowVisible,
    LR_DEFAULTCOLOR, LoadIconW, MF_CHECKED, MF_GRAYED, MF_POPUP, MF_SEPARATOR, MF_STRING, MSG,
    PostMessageW, RegisterClassW, RegisterWindowMessageW, SW_RESTORE, SetForegroundWindow,
    ShowWindow, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu, TranslateMessage,
    WM_APP, WM_CLOSE, WM_CONTEXTMENU, WM_LBUTTONUP, WM_NULL, WM_RBUTTONUP, WNDCLASSW,
    WS_OVERLAPPED,
};

use crate::server::AgentServer;
use crate::shutdown::{self, ShutdownRequestSender};
use crate::tray_model::{
    Change, DeviceMemory, DeviceRow, DeviceState, Failure, Link, Read, Reading, Reads,
    RoutedDevice, TrayMenu, battery_text,
};

/// Tray callback message the icon posts to the hidden window.
const WM_TRAY: u32 = WM_APP + 1;
/// Base menu command id assigned to clickable leaf entries in `TrackPopupMenu`.
const ID_FIRST_ACTION: usize = 100;
/// Fallback DPI preset stops offered when the user has not saved custom stops.
const DEFAULT_DPI_PRESETS: [u16; 5] = [800, 1200, 1600, 2400, 3200];
/// Cross-process file where warm tray deeplinks are staged before focusing GUI.
const PENDING_DEEPLINK_FILE: &str = "pending-deeplink.url";

/// The `TaskbarCreated` broadcast id, resolved once the window exists.
static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);

/// Armed runtime handles shared from `lifecycle::Wanted::arm`.
#[derive(Clone)]
pub(crate) struct Backend {
    pub(crate) observable: Arc<ObservableState>,
    pub(crate) runtime: tokio::runtime::Handle,
    pub(crate) server: AgentServer,
}

static BACKEND: OnceLock<Backend> = OnceLock::new();
static CONFIG: OnceLock<Mutex<Arc<Config>>> = OnceLock::new();
static MEMORY: OnceLock<Mutex<HashMap<RoutedDevice, DeviceMemory>>> = OnceLock::new();

thread_local! {
    /// Where the win32 tray callback hands process termination to the async
    /// lifecycle. The callback and message pump share this one tray thread.
    static SHUTDOWN_TX: RefCell<Option<ShutdownRequestSender>> = const { RefCell::new(None) };
}

fn config_store() -> &'static Mutex<Arc<Config>> {
    CONFIG.get_or_init(|| Mutex::new(Arc::new(Config::default())))
}

fn memory_store() -> &'static Mutex<HashMap<RoutedDevice, DeviceMemory>> {
    MEMORY.get_or_init(|| Mutex::new(HashMap::new()))
}

fn current_config() -> Arc<Config> {
    config_store()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

fn memory_snapshot() -> HashMap<RoutedDevice, DeviceMemory> {
    memory_store()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

/// Publish the latest loaded [`Config`] to the Windows system tray menu.
pub(crate) fn set_config(config: Arc<Config>) {
    *config_store()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = config;
}

/// Connect the armed [`Backend`] so right-clicks build live device and
/// smooth-scrolling controls against the running agent.
pub(crate) fn set_backend(backend: Backend) {
    let _ = BACKEND.set(backend);
    if let Some(backend) = BACKEND.get() {
        let snapshot = backend.observable.snapshot();
        let config = current_config();
        let tray = TrayMenu::new(&snapshot, &config);
        refresh_devices(backend, &tray.devices);
    }
}

/// Host the tray icon on its own thread. No-op when disabled by preference.
pub fn spawn(show_in_tray: bool, shutdown_tx: ShutdownRequestSender) {
    if !show_in_tray {
        info!("tray icon disabled by preference - agent stays invisible");
        return;
    }
    if let Err(e) = std::thread::Builder::new()
        .name("fluentlogi-tray".into())
        .spawn(move || run_tray_loop(shutdown_tx))
    {
        warn!(error = %e, "could not spawn the tray thread");
    }
}

/// Direction of a 1-click foreground-app smooth-scrolling toggle from the tray.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SmoothToggleKind {
    Allow,
    Exclude,
}

/// Parameters captured when building the foreground-app smooth-scroll quick item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ForegroundSmoothToggle {
    pub(crate) app_id: String,
    pub(crate) app_label: String,
    pub(crate) mouse_keys: Vec<String>,
    pub(crate) kind: SmoothToggleKind,
}

/// One action triggered by clicking a Windows system tray menu leaf item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TrayAction {
    OpenGui(DeeplinkCommand),
    DeviceChange(RoutedDevice, Change),
    ToggleForegroundSmooth(ForegroundSmoothToggle),
    Quit,
}

/// Platform-free node of the Windows system tray popup menu tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum WinMenuNode {
    Item {
        title: String,
        checked: bool,
        enabled: bool,
        action: Option<TrayAction>,
    },
    Submenu {
        title: String,
        items: Vec<Self>,
    },
    Separator,
}

/// Wheel mode choices surfaced in a connected mouse's `Wheel mode` submenu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TrayWheelChoice {
    Ratchet,
    FreeSpin,
    SmartShift,
}

impl TrayWheelChoice {
    const ALL: [Self; 3] = [Self::Ratchet, Self::FreeSpin, Self::SmartShift];

    const fn of(status: SmartShiftStatus) -> Self {
        match (status.mode, status.auto_disengage) {
            (SmartShiftMode::Free, _) => Self::FreeSpin,
            (SmartShiftMode::Ratchet, SmartShiftAutoDisengage::Permanent) => Self::Ratchet,
            (SmartShiftMode::Ratchet, SmartShiftAutoDisengage::Threshold(_)) => Self::SmartShift,
        }
    }

    fn apply_to(self, base: SmartShiftStatus) -> SmartShiftStatus {
        let valid_threshold = match base.auto_disengage {
            speed @ SmartShiftAutoDisengage::Threshold(_)
                if SmartShift::accepts_auto_disengage(speed) =>
            {
                speed
            }
            SmartShiftAutoDisengage::Threshold(_) | SmartShiftAutoDisengage::Permanent => {
                SmartShiftAutoDisengage::Threshold(SMARTSHIFT_AUTO_DISENGAGE_DEFAULT)
            }
        };
        match self {
            Self::Ratchet => SmartShiftStatus {
                mode: SmartShiftMode::Ratchet,
                auto_disengage: SmartShiftAutoDisengage::Permanent,
                tunable_torque: base.tunable_torque,
            },
            Self::FreeSpin => SmartShiftStatus {
                mode: SmartShiftMode::Free,
                auto_disengage: valid_threshold,
                tunable_torque: base.tunable_torque,
            },
            Self::SmartShift => SmartShiftStatus {
                mode: SmartShiftMode::Ratchet,
                auto_disengage: valid_threshold,
                tunable_torque: base.tunable_torque,
            },
        }
    }

    fn title(self) -> String {
        match self {
            Self::Ratchet => t!("pointer.ratchet").into_owned(),
            Self::FreeSpin => t!("pointer.free_spin").into_owned(),
            Self::SmartShift => t!("pointer.smartshift").into_owned(),
        }
    }
}

/// Build the pure Windows tray menu tree from the current snapshot, config, and
/// cached device readings.
#[must_use]
pub(crate) fn build_win_tray_menu(
    snapshot: Option<&AgentSnapshot>,
    config: &Config,
    memory: &HashMap<RoutedDevice, DeviceMemory>,
) -> Vec<WinMenuNode> {
    let mut nodes = Vec::new();

    if let Some(snapshot) = snapshot {
        let model = TrayMenu::new(snapshot, config);
        let connected: Vec<&DeviceRow> = model
            .devices
            .iter()
            .filter(|row| !matches!(row.state, DeviceState::Offline(_)))
            .collect();

        if !connected.is_empty() {
            for row in connected {
                let mem = row
                    .routed()
                    .and_then(|routed| memory.get(&routed))
                    .copied()
                    .unwrap_or_default();
                nodes.push(build_connected_device_submenu(row, &mem));
            }
            nodes.push(WinMenuNode::Separator);
        }

        if let Some(toggle) = plan_foreground_smooth_toggle(snapshot, config) {
            let title = match toggle.kind {
                SmoothToggleKind::Exclude => {
                    t!("tray.exclude_app_smooth_scroll", app => toggle.app_label.as_str())
                        .into_owned()
                }
                SmoothToggleKind::Allow => {
                    t!("tray.allow_app_smooth_scroll", app => toggle.app_label.as_str())
                        .into_owned()
                }
            };
            nodes.push(WinMenuNode::Item {
                title,
                checked: false,
                enabled: true,
                action: Some(TrayAction::ToggleForegroundSmooth(toggle)),
            });
            nodes.push(WinMenuNode::Separator);
        }
    }

    nodes.push(WinMenuNode::Item {
        title: t!("tray.show_fluentlogi").into_owned(),
        checked: false,
        enabled: true,
        action: Some(TrayAction::OpenGui(DeeplinkCommand::Show)),
    });
    nodes.push(WinMenuNode::Item {
        title: t!("app.settings").into_owned(),
        checked: false,
        enabled: true,
        action: Some(TrayAction::OpenGui(DeeplinkCommand::OpenSettings)),
    });
    nodes.push(WinMenuNode::Separator);
    nodes.push(WinMenuNode::Item {
        title: t!("app.quit_openlogi").into_owned(),
        checked: false,
        enabled: true,
        action: Some(TrayAction::Quit),
    });

    nodes
}

fn build_connected_device_submenu(row: &DeviceRow, mem: &DeviceMemory) -> WinMenuNode {
    let connection = format_connection(row.link);
    let title = match &row.state {
        DeviceState::Battery(battery) => {
            format!(
                "{} ({}, {})",
                row.name,
                ascii_battery_text(battery),
                connection
            )
        }
        DeviceState::Light(_) | DeviceState::Online | DeviceState::Offline(_) => {
            format!("{} ({})", row.name, connection)
        }
    };

    let mut items = Vec::new();
    if let Some(failure) = mem.failure {
        items.push(WinMenuNode::Item {
            title: failure.text(),
            checked: false,
            enabled: false,
            action: None,
        });
    }
    if let DeviceState::Battery(battery) = &row.state {
        items.push(WinMenuNode::Item {
            title: t!("tray.battery", level => ascii_battery_text(battery)).into_owned(),
            checked: false,
            enabled: false,
            action: None,
        });
    }
    items.push(WinMenuNode::Item {
        title: connection,
        checked: false,
        enabled: false,
        action: None,
    });

    if let Some(routed) = row.routed() {
        let mut control_menus = Vec::new();
        if let Some(dpi_ctrl) = &row.controls.dpi {
            control_menus.push(build_dpi_submenu(dpi_ctrl, &routed, mem));
        }
        if row.controls.wheel && mem.reading.wheel != Read::Unsupported {
            control_menus.push(build_wheel_submenu(row.controls.saved_wheel, &routed, mem));
        }
        if !control_menus.is_empty() {
            items.push(WinMenuNode::Separator);
            items.extend(control_menus);
        }
    }

    items.push(WinMenuNode::Separator);
    items.push(WinMenuNode::Item {
        title: t!("tray.open_device_settings").into_owned(),
        checked: false,
        enabled: true,
        action: Some(TrayAction::OpenGui(row.settings.clone())),
    });

    WinMenuNode::Submenu { title, items }
}

fn build_dpi_submenu(
    dpi_ctrl: &crate::tray_model::DpiControl,
    routed: &RoutedDevice,
    mem: &DeviceMemory,
) -> WinMenuNode {
    let current = match mem.reading.dpi {
        Read::Value(dpi) => Some(dpi),
        Read::Unread | Read::Unsupported | Read::Failed => dpi_ctrl.saved,
    };
    let mut presets = if dpi_ctrl.presets.is_empty() {
        DEFAULT_DPI_PRESETS.map(Dpi::new).to_vec()
    } else {
        dpi_ctrl.presets.clone()
    };
    if let Some(active) = current
        && !presets.contains(&active)
    {
        let pos = presets.partition_point(|&step| step < active);
        presets.insert(pos, active);
    }
    let dpi_items = presets
        .into_iter()
        .map(|preset| WinMenuNode::Item {
            title: t!("tray.dpi_value", dpi => preset).into_owned(),
            checked: current == Some(preset),
            enabled: true,
            action: Some(TrayAction::DeviceChange(
                routed.clone(),
                Change::Dpi(preset),
            )),
        })
        .collect();
    WinMenuNode::Submenu {
        title: t!("tray.dpi_submenu").into_owned(),
        items: dpi_items,
    }
}

fn build_wheel_submenu(
    saved_wheel: Option<SmartShiftStatus>,
    routed: &RoutedDevice,
    mem: &DeviceMemory,
) -> WinMenuNode {
    let known_wheel = match mem.reading.wheel {
        Read::Value(status) => Some(status),
        Read::Unread | Read::Unsupported | Read::Failed => saved_wheel,
    };
    let base = known_wheel.unwrap_or(SmartShiftStatus {
        mode: SmartShiftMode::Ratchet,
        auto_disengage: SmartShiftAutoDisengage::Threshold(SMARTSHIFT_AUTO_DISENGAGE_DEFAULT),
        tunable_torque: None,
    });
    let active_choice = known_wheel.map(TrayWheelChoice::of);
    let wheel_items = TrayWheelChoice::ALL
        .into_iter()
        .map(|choice| WinMenuNode::Item {
            title: choice.title(),
            checked: active_choice == Some(choice),
            enabled: true,
            action: Some(TrayAction::DeviceChange(
                routed.clone(),
                Change::Wheel(choice.apply_to(base)),
            )),
        })
        .collect();
    WinMenuNode::Submenu {
        title: t!("tray.wheel_mode_submenu").into_owned(),
        items: wheel_items,
    }
}

fn ascii_battery_text(battery: &openlogi_core::device::BatteryInfo) -> String {
    let text = battery_text(battery);
    if text.is_ascii() {
        text
    } else {
        "-".to_owned()
    }
}

fn format_connection(link: Link) -> String {
    let kind = match link.kind {
        ConnectionKind::BoltReceiver => t!("device.bolt_receiver"),
        ConnectionKind::UnifyingReceiver => t!("device.unifying_receiver"),
        ConnectionKind::NanoReceiver => t!("device.nano_receiver"),
        ConnectionKind::LightspeedReceiver => t!("device.lightspeed_receiver"),
        ConnectionKind::BluetoothDirect => t!("device.bluetooth"),
        ConnectionKind::Wired => t!("device.usb"),
        ConnectionKind::Unknown => t!("device.direct_connection"),
    };
    match link.slot {
        Some(slot) => {
            let slot_text = t!("device.receiver_slot_number", number => slot);
            format!("{kind} - {slot_text}")
        }
        None => kind.into_owned(),
    }
}

/// Resolve connected persistent mouse config keys in `snapshot` / `config`.
fn connected_mouse_keys(snapshot: &AgentSnapshot, config: &Config) -> Vec<String> {
    let mut keys = Vec::new();
    for inventory in &snapshot.inventory {
        for device in &inventory.paired {
            if !device.online || !matches!(device.kind, DeviceKind::Mouse | DeviceKind::Trackball) {
                continue;
            }
            let route = DeviceRoute::for_slot(inventory, device.slot);
            let model = device.model_info.as_ref();
            let serial = model.and_then(|m| m.serial_number.as_deref());
            let unit_id = model.map_or([0; 4], |m| m.unit_id);
            let stable = DeviceStableId::from_parts(route.as_ref(), device.slot, serial, unit_id);
            let identity = DeviceIdentity::from_parts(serial, unit_id);
            if let Some(key) = config
                .resolve_device_key(&stable, Some(&identity))
                .or_else(|| canonical_device_key(&stable, Some(&identity)))
            {
                let key_str = key.into_string();
                if !keys.contains(&key_str) {
                    keys.push(key_str);
                }
            }
        }
    }
    for device in &snapshot.standalone {
        if !device.online || !matches!(device.kind, DeviceKind::Mouse | DeviceKind::Trackball) {
            continue;
        }
        let route = device.route();
        let serial = device.serial_number.as_deref();
        let stable =
            DeviceStableId::from_parts(Some(&route), DIRECT_DEVICE_INDEX, serial, device.unit_id);
        let identity = DeviceIdentity::from_parts(serial, device.unit_id);
        if let Some(key) = config
            .resolve_device_key(&stable, Some(&identity))
            .or_else(|| canonical_device_key(&stable, Some(&identity)))
        {
            let key_str = key.into_string();
            if !keys.contains(&key_str) {
                keys.push(key_str);
            }
        }
    }
    if keys.is_empty()
        && let Some(selected) = config.selected_device.as_ref()
        && config.devices.contains_key(selected)
    {
        keys.push(selected.clone());
    }
    keys
}

/// Plan the foreground-app smooth-scroll quick action when a non-FluentLogi
/// foreground app is known.
pub(crate) fn plan_foreground_smooth_toggle(
    snapshot: &AgentSnapshot,
    config: &Config,
) -> Option<ForegroundSmoothToggle> {
    let app = snapshot.foreground.current.as_ref()?;
    if brand::is_openlogi_foreground_id(&app.id) {
        return None;
    }
    let pattern = normalize_app_pattern(&app.id);
    if pattern.is_empty() {
        return None;
    }
    let app_label = if app.display_name.trim().is_empty() {
        pattern
    } else {
        app.display_name.clone()
    };
    let mouse_keys = connected_mouse_keys(snapshot, config);

    // Evaluate against the unified global policy when configured; fall back to
    // a legacy per-device policy only if no global policy exists yet.
    let policy = if config.app_settings.smooth_scroll_policy.is_some()
        || config.app_settings.smooth_scroll
    {
        config.app_settings.effective_smooth_scroll_policy()
    } else if let Some(mouse_policy) = mouse_keys
        .iter()
        .find(|key| config.smooth_wheel(key))
        .map(|key| config.smooth_wheel_policy(key))
    {
        mouse_policy
    } else {
        config.app_settings.effective_smooth_scroll_policy()
    };

    let verdict = policy.evaluate(Some(&app.id)).verdict;

    let kind = match verdict {
        SmoothVerdict::SmoothHiDpi => SmoothToggleKind::Exclude,
        SmoothVerdict::Standard120 => SmoothToggleKind::Allow,
    };

    Some(ForegroundSmoothToggle {
        app_id: app.id.clone(),
        app_label,
        mouse_keys,
        kind,
    })
}

/// Apply a planned [`ForegroundSmoothToggle`] onto `config` in place, returning
/// `true` when any setting changed.
pub(crate) fn apply_foreground_smooth_toggle_to_config(
    config: &mut Config,
    toggle: &ForegroundSmoothToggle,
) -> bool {
    let pattern = normalize_app_pattern(&toggle.app_id);
    if pattern.is_empty() {
        return false;
    }

    let mut changed = false;

    let app_current = if config.app_settings.smooth_scroll_policy.is_some()
        || config.app_settings.smooth_scroll
    {
        config
            .app_settings
            .effective_smooth_scroll_policy()
            .normalized()
    } else {
        toggle
            .mouse_keys
            .iter()
            .find(|key| config.smooth_wheel(key))
            .map_or_else(
                || {
                    config
                        .app_settings
                        .effective_smooth_scroll_policy()
                        .normalized()
                },
                |key| config.smooth_wheel_policy(key).normalized(),
            )
    };

    let mut updated = app_current.clone();
    mutate_policy_for_toggle(&mut updated, &pattern, toggle.kind);
    let normalized = updated.normalized();
    if normalized != app_current
        || config.app_settings.smooth_scroll_policy.as_ref() != Some(&normalized)
    {
        config.app_settings.smooth_scroll = normalized.mode != SmoothWheelMode::Off;
        config.app_settings.smooth_scroll_policy = (!normalized.is_default()).then_some(normalized);
        changed = true;
    }

    // Keep enabled mice on `smooth_wheel = true` without stale diverging
    // per-device whitelists.
    for key in &toggle.mouse_keys {
        if config.smooth_wheel(key)
            && let Some(device) = config.devices.get_mut(key)
            && device.smooth_wheel_policy.is_some()
        {
            device.smooth_wheel = true;
            device.smooth_wheel_policy = None;
            changed = true;
        }
    }

    changed
}

fn mutate_policy_for_toggle(policy: &mut SmoothWheelPolicy, pattern: &str, kind: SmoothToggleKind) {
    match kind {
        SmoothToggleKind::Exclude => {
            policy
                .enabled_apps
                .retain(|existing| normalize_app_pattern(existing) != pattern);
            if !policy
                .disabled_apps
                .iter()
                .any(|existing| normalize_app_pattern(existing) == pattern)
            {
                policy.disabled_apps.push(pattern.to_owned());
            }
        }
        SmoothToggleKind::Allow => {
            if policy.mode == SmoothWheelMode::Off {
                policy.mode = SmoothWheelMode::Selective;
            }
            policy
                .disabled_apps
                .retain(|existing| normalize_app_pattern(existing) != pattern);
            if !policy
                .enabled_apps
                .iter()
                .any(|existing| normalize_app_pattern(existing) == pattern)
            {
                policy.enabled_apps.push(pattern.to_owned());
            }
        }
    }
}

/// Create the hidden window, install the icon, and pump messages for the
/// agent's lifetime.
fn run_tray_loop(shutdown_tx: ShutdownRequestSender) {
    SHUTDOWN_TX.with_borrow_mut(|slot| *slot = Some(shutdown_tx));
    let class_name = wide("FluentLogiAgentTray");
    // SAFETY: plain win32 registration/creation calls with pointers that
    // outlive the calls; the class name buffer lives until thread exit.
    unsafe {
        let hinstance = GetModuleHandleW(std::ptr::null());
        let wc = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance,
            hIcon: std::ptr::null_mut(),
            hCursor: std::ptr::null_mut(),
            hbrBackground: std::ptr::null_mut::<core::ffi::c_void>() as HBRUSH,
            lpszMenuName: std::ptr::null(),
            lpszClassName: class_name.as_ptr(),
        };
        if RegisterClassW(&raw const wc) == 0 {
            warn!("tray window class registration failed - no tray icon");
            return;
        }
        let hwnd = CreateWindowExW(
            0,
            class_name.as_ptr(),
            wide(openlogi_core::brand::Helper::Agent.display_name()).as_ptr(),
            WS_OVERLAPPED,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            0,
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            hinstance,
            std::ptr::null(),
        );
        if hwnd.is_null() {
            warn!("tray window creation failed - no tray icon");
            return;
        }
        TASKBAR_CREATED.store(
            RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()),
            Ordering::Relaxed,
        );
        if add_tray_icon(hwnd) {
            info!("tray icon installed");
        } else {
            warn!("Shell_NotifyIconW(NIM_ADD) failed - no tray icon");
        }

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&raw mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&raw const msg);
            DispatchMessageW(&raw const msg);
        }
    }
}

#[expect(
    clippy::cast_sign_loss,
    clippy::cast_possible_truncation,
    reason = "WM_TRAY packs the mouse message id into the low bits of LPARAM"
)]
unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_TRAY => {
            match lparam as u32 {
                WM_LBUTTONUP => open_gui_command(&DeeplinkCommand::Show),
                // SAFETY: win32 dispatches this callback on the tray thread.
                WM_RBUTTONUP | WM_CONTEXTMENU => unsafe { show_menu(hwnd) },
                _ => {}
            }
            0
        }
        WM_CLOSE => {
            quit_agent_only(hwnd);
            0
        }
        m if m != 0 && m == TASKBAR_CREATED.load(Ordering::Relaxed) => {
            let mut shell = Shell { hwnd };
            match shell.readd() {
                Readd::StillPresent => debug!("TaskbarCreated, tray icon still present"),
                Readd::Restored => info!("tray icon re-added after TaskbarCreated"),
                Readd::Lost => {
                    warn!("Shell_NotifyIconW(NIM_ADD) failed after TaskbarCreated - no tray icon");
                }
            }
            0
        }
        // SAFETY: forwarding unhandled message unchanged to default window procedure.
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

/// What a `TaskbarCreated` broadcast found when it came to re-add the icon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Readd {
    StillPresent,
    Restored,
    Lost,
}

trait NotifyArea {
    fn modify(&mut self) -> bool;
    fn add(&mut self) -> bool;

    fn readd(&mut self) -> Readd {
        if self.modify() {
            Readd::StillPresent
        } else if self.add() {
            Readd::Restored
        } else {
            Readd::Lost
        }
    }
}

struct Shell {
    hwnd: HWND,
}

impl NotifyArea for Shell {
    fn modify(&mut self) -> bool {
        // SAFETY: `self.hwnd` is live on the owning tray thread.
        unsafe { modify_tray_icon(self.hwnd) }
    }

    fn add(&mut self) -> bool {
        // SAFETY: `self.hwnd` is live on the owning tray thread.
        unsafe { add_tray_icon(self.hwnd) }
    }
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "NOTIFYICONDATAW is a few hundred bytes"
)]
fn notify_data(hwnd: HWND) -> NOTIFYICONDATAW {
    // SAFETY: NOTIFYICONDATAW is a plain C struct; zero-initialized is valid.
    let mut nid: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = 1;
    nid.uFlags = NIF_TIP;
    let tip = wide("FluentLogi");
    nid.szTip[..tip.len()].copy_from_slice(&tip);
    nid
}

unsafe fn add_tray_icon(hwnd: HWND) -> bool {
    let mut nid = notify_data(hwnd);
    nid.uFlags |= NIF_MESSAGE | NIF_ICON;
    nid.uCallbackMessage = WM_TRAY;
    // SAFETY: `tray_icon` reads embedded PNG; `nid` is initialized.
    unsafe {
        nid.hIcon = tray_icon();
        Shell_NotifyIconW(NIM_ADD, &raw const nid) != 0
    }
}

unsafe fn modify_tray_icon(hwnd: HWND) -> bool {
    let nid = notify_data(hwnd);
    // SAFETY: `nid` is initialized and outlives the call.
    unsafe { Shell_NotifyIconW(NIM_MODIFY, &raw const nid) != 0 }
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "the PNG is embedded at build time and is a few kilobytes"
)]
unsafe fn tray_icon() -> HICON {
    const BLACK: &[u8] = include_bytes!("../assets/tray-icon@2x.png");
    const WHITE: &[u8] = include_bytes!("../assets/tray-icon-white@2x.png");
    let png: &[u8] = if taskbar_is_light() { BLACK } else { WHITE };
    // SAFETY: buffer is a valid embedded PNG; Win32 copies it.
    let icon = unsafe {
        CreateIconFromResourceEx(
            png.as_ptr(),
            png.len() as u32,
            1,
            0x0003_0000,
            0,
            0,
            LR_DEFAULTCOLOR,
        )
    };
    if icon.is_null() {
        warn!("tray icon PNG rejected - falling back to the stock icon");
        // SAFETY: loading a stock system icon.
        unsafe { LoadIconW(std::ptr::null_mut(), IDI_APPLICATION) }
    } else {
        icon
    }
}

fn taskbar_is_light() -> bool {
    use winreg::RegKey;
    use winreg::enums::HKEY_CURRENT_USER;
    RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize")
        .and_then(|k| k.get_value::<u32, _>("SystemUsesLightTheme"))
        .is_ok_and(|v| v == 1)
}

/// Show the live Win32 popup menu at the cursor and execute the chosen command.
#[expect(
    clippy::cast_sign_loss,
    reason = "TrackPopupMenu returns 0 or the positive command id assigned"
)]
unsafe fn show_menu(hwnd: HWND) {
    let snapshot = BACKEND.get().map(|backend| backend.observable.snapshot());
    let config = current_config();
    if let (Some(backend), Some(snap)) = (BACKEND.get(), snapshot.as_ref()) {
        let model = TrayMenu::new(snap, &config);
        refresh_devices(backend, &model.devices);
    }
    let memory = memory_snapshot();
    let tree = build_win_tray_menu(snapshot.as_ref(), &config, &memory);

    // SAFETY: `CreatePopupMenu` and `DestroyMenu` bracket the menu lifetime;
    // attached submenus are recursively destroyed by `DestroyMenu(menu)`.
    unsafe {
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return;
        }
        let mut actions = Vec::new();
        append_nodes_to_hmenu(menu, &tree, &mut actions);

        let mut pt = POINT { x: 0, y: 0 };
        GetCursorPos(&raw mut pt);
        SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
            pt.x,
            pt.y,
            0,
            hwnd,
            std::ptr::null(),
        );
        PostMessageW(hwnd, WM_NULL, 0, 0);
        DestroyMenu(menu);

        let cmd_id = cmd as usize;
        if cmd_id >= ID_FIRST_ACTION
            && let Some(action) = actions.get(cmd_id - ID_FIRST_ACTION)
        {
            execute_tray_action(hwnd, action.clone());
        }
    }
}

unsafe fn append_nodes_to_hmenu(menu: HMENU, nodes: &[WinMenuNode], actions: &mut Vec<TrayAction>) {
    for node in nodes {
        match node {
            WinMenuNode::Separator => {
                // SAFETY: `menu` is a live `HMENU`.
                unsafe {
                    AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
                }
            }
            WinMenuNode::Item {
                title,
                checked,
                enabled,
                action,
            } => {
                let mut flags = MF_STRING;
                if *checked {
                    flags |= MF_CHECKED;
                }
                let id = if *enabled && let Some(act) = action {
                    let id = ID_FIRST_ACTION + actions.len();
                    actions.push(act.clone());
                    id
                } else {
                    flags |= MF_GRAYED;
                    0
                };
                let label = wide(title);
                // SAFETY: `menu` is live and `label` is NUL-terminated UTF-16.
                unsafe {
                    AppendMenuW(menu, flags, id, label.as_ptr());
                }
            }
            WinMenuNode::Submenu { title, items } => {
                // SAFETY: `CreatePopupMenu` creates a fresh submenu transferred to `menu`
                // on `AppendMenuW(MF_POPUP)`, or destroyed immediately if `AppendMenuW` fails.
                unsafe {
                    let submenu = CreatePopupMenu();
                    if submenu.is_null() {
                        continue;
                    }
                    append_nodes_to_hmenu(submenu, items, actions);
                    let label = wide(title);
                    if AppendMenuW(menu, MF_POPUP | MF_STRING, submenu as usize, label.as_ptr())
                        == 0
                    {
                        DestroyMenu(submenu);
                    }
                }
            }
        }
    }
}

fn execute_tray_action(hwnd: HWND, action: TrayAction) {
    match action {
        TrayAction::OpenGui(command) => open_gui_command(&command),
        TrayAction::DeviceChange(device, change) => dispatch_device_change(device, change),
        TrayAction::ToggleForegroundSmooth(toggle) => dispatch_foreground_smooth_toggle(toggle),
        TrayAction::Quit => quit(hwnd),
    }
}

fn refresh_devices(backend: &Backend, rows: &[DeviceRow]) {
    for row in rows {
        let mut reads = row.reads();
        // Only read DPI and SmartShift wheel state needed by the Windows tray.
        reads = Reads {
            dpi: reads.dpi,
            wheel: reads.wheel,
            ..Reads::default()
        };
        let Some(device) = row.routed().filter(|_| reads.any()) else {
            continue;
        };
        let started = {
            let mut guard = memory_store()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.entry(device.clone()).or_default().start_reading()
        };
        if !started {
            continue;
        }
        let shared = backend.server.shared.clone();
        backend.runtime.spawn(async move {
            let fresh = Box::pin(read_device_dpi_and_wheel(&shared, &device.route, reads)).await;
            let mut guard = memory_store()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard
                .entry(device)
                .or_default()
                .finish_reading(reads, fresh);
        });
    }
}

async fn read_device_dpi_and_wheel(
    shared: &SharedHandles,
    route: &DeviceRoute,
    reads: Reads,
) -> Reading {
    async fn when<T>(wanted: bool, read: impl Future<Output = Result<T, WriteError>>) -> Read<T> {
        if wanted {
            Read::of(read.await)
        } else {
            Read::Unread
        }
    }
    let (dpi, wheel) = tokio::join!(
        when(reads.dpi, async {
            shared.read_dpi(route).await.map(|info| info.current)
        }),
        when(reads.wheel, shared.read_smartshift(route)),
    );
    Reading {
        dpi,
        wheel,
        ..Reading::default()
    }
}

fn dispatch_device_change(device: RoutedDevice, change: Change) {
    let Some(backend) = BACKEND.get() else {
        warn!("tray device change ignored - backend not armed yet");
        return;
    };
    let server = backend.server.clone();
    backend.runtime.spawn(async move {
        let outcome = apply_device_change(&server, &device, change).await;
        let mut guard = memory_store()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.entry(device).or_default().changed(outcome);
    });
}

async fn apply_device_change(
    server: &AgentServer,
    device: &RoutedDevice,
    change: Change,
) -> Result<Option<Change>, Failure> {
    let route = &device.route;
    let settings = server.device_settings();
    let saved = match change {
        Change::Dpi(dpi) => settings.set_dpi(device, dpi).await,
        Change::Wheel(status) => settings.set_smartshift(device, status).await,
        Change::Managed(managed) => settings.set_enabled(device, managed).await,
        Change::FnLock(fn_lock) => settings.set_fn_lock(device, fn_lock).await,
        Change::DisabledKeys(disabled) => settings.set_disabled_keys(device, disabled).await,
        Change::Light(command) => settings.set_light(device, command).await,
        Change::Backlight(_) | Change::Sidetone(_) => return Ok(None),
    };
    match saved {
        Ok(()) => Ok(Some(change)),
        Err(SettingError::Write(WriteError::WriteSuperseded { .. })) => {
            debug!(%route, ?change, "Windows tray setting change superseded by a newer write");
            Ok(None)
        }
        Err(error) => {
            warn!(%route, %error, ?change, "Windows tray setting change failed");
            Err(Failure::of(&error))
        }
    }
}

fn dispatch_foreground_smooth_toggle(toggle: ForegroundSmoothToggle) {
    let Some(backend) = BACKEND.get() else {
        warn!("tray smooth-scroll toggle ignored - backend not armed yet");
        return;
    };
    let server = backend.server.clone();
    backend.runtime.spawn(async move {
        let edit_result = tokio::task::spawn_blocking(move || -> Result<bool, String> {
            let path = openlogi_core::paths::config_path().map_err(|e| e.to_string())?;
            let mut edit = ConfigEdit::load(&path).map_err(|e| e.to_string())?;
            if !apply_foreground_smooth_toggle_to_config(edit.config_mut(), &toggle) {
                return Ok(false);
            }
            edit.commit().map_err(|e| e.to_string())?;
            Ok(true)
        })
        .await;

        match edit_result {
            Ok(Ok(true)) => {
                if let Err(error) = ConfigReload::reload_config_file(&server).await {
                    warn!(
                        error = %error.message,
                        "Windows tray smooth-scroll toggle saved, but reload failed"
                    );
                } else {
                    info!("Windows tray updated foreground smooth-scroll policy");
                }
            }
            Ok(Ok(false)) => debug!("Windows tray smooth-scroll toggle was a no-op"),
            Ok(Err(error)) => warn!(%error, "Windows tray smooth-scroll toggle failed to save"),
            Err(error) => warn!(%error, "Windows tray smooth-scroll blocking task panicked"),
        }
    });
}

/// Focus the running GUI (delivering any non-`Show` deeplink route), or launch
/// the sibling GUI binary with the deeplink URL argument when no GUI is running.
fn open_gui_command(command: &DeeplinkCommand) {
    let url_arg = (*command != DeeplinkCommand::Show).then(|| command.to_url());
    let pids = gui_pids();
    if pids.is_empty() {
        spawn_gui(url_arg.as_deref());
        return;
    }
    if let Some(url) = url_arg.as_deref()
        && let Ok(dir) = openlogi_core::paths::state_dir()
    {
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::write(dir.join(PENDING_DEEPLINK_FILE), url);
    }
    if !focus_window_of(&pids) {
        warn!("GUI process is running but no window was found to focus");
    }
}

fn gui_pids() -> Vec<u32> {
    use sysinfo::{Pid, Process, ProcessesToUpdate, System};
    let mut system = System::new();
    system.refresh_processes(ProcessesToUpdate::All, true);
    let own_user = system
        .process(Pid::from_u32(std::process::id()))
        .and_then(Process::user_id);
    system
        .processes()
        .values()
        .filter(|p| {
            is_gui_process_name(&p.name().to_string_lossy())
                && (own_user.is_none() || p.user_id() == own_user)
        })
        .map(|p| p.pid().as_u32())
        .collect()
}

fn is_gui_process_name(name: &str) -> bool {
    name == "FluentLogi.exe" || name.eq_ignore_ascii_case("fluentlogi-desktop.exe")
}

fn focus_window_of(pids: &[u32]) -> bool {
    struct Search<'a> {
        pids: &'a [u32],
        focused: bool,
    }
    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> i32 {
        // SAFETY: `lparam` points to `Search` for the duration of `EnumWindows`.
        unsafe {
            let search = &mut *(lparam as *mut Search<'_>);
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, &raw mut pid);
            if search.pids.contains(&pid) && IsWindowVisible(hwnd) != 0 {
                if IsIconic(hwnd) != 0 {
                    ShowWindow(hwnd, SW_RESTORE);
                }
                SetForegroundWindow(hwnd);
                search.focused = true;
                return 0;
            }
            1
        }
    }
    let mut search = Search {
        pids,
        focused: false,
    };
    // SAFETY: `search` outlives `EnumWindows`.
    unsafe {
        EnumWindows(Some(enum_proc), std::ptr::addr_of_mut!(search) as LPARAM);
    }
    search.focused
}

fn spawn_gui(deeplink_url: Option<&str>) {
    let Ok(exe) = std::env::current_exe() else {
        warn!("could not resolve the agent's own path - cannot launch the GUI");
        return;
    };
    let Some(dir) = exe.parent() else { return };
    let gui = ["fluentlogi-desktop.exe", "FluentLogi.exe"]
        .iter()
        .map(|name| dir.join(name))
        .find(|p| p.exists());
    let Some(gui) = gui else {
        warn!(dir = %dir.display(), "no GUI binary found next to the agent");
        return;
    };
    let mut cmd = std::process::Command::new(&gui);
    if let Some(url) = deeplink_url {
        cmd.arg(url);
    }
    match cmd.spawn() {
        Ok(_) => info!(path = %gui.display(), "tray - launched the GUI"),
        Err(e) => warn!(error = %e, path = %gui.display(), "tray - could not launch the GUI"),
    }
}

fn quit(hwnd: HWND) {
    use sysinfo::{Pid, ProcessesToUpdate, System};
    let mut system = System::new();
    system.refresh_processes(ProcessesToUpdate::All, true);
    for pid in gui_pids() {
        if let Some(process) = system.process(Pid::from_u32(pid)) {
            if process.kill() {
                info!(pid, "tray Quit - terminated the GUI");
            } else {
                warn!(pid, "tray Quit - could not terminate the GUI");
            }
        }
    }
    quit_agent_only(hwnd);
}

/// Remove the tray icon, evict the overlay, and request a graceful agent
/// shutdown without terminating any running GUI instance.
fn quit_agent_only(hwnd: HWND) {
    let nid = notify_data(hwnd);
    // SAFETY: removing the icon this thread added; `nid` outlives the call.
    unsafe {
        Shell_NotifyIconW(NIM_DELETE, &raw const nid);
    }
    crate::overlay::evict_on_quit();
    info!("requesting graceful agent shutdown");
    let requests = SHUTDOWN_TX.with_borrow(Clone::clone);
    shutdown::request_tray_quit(requests.as_ref(), 0);
}

/// NUL-terminated UTF-16 for win32 W-APIs.
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use openlogi_core::app::{ForegroundApp, SmoothVerdict};
    use openlogi_core::brand::DeeplinkCommand;
    use openlogi_core::config::{
        Config, ConfigEdit, ConfigRevision, SMARTSHIFT_AUTO_DISENGAGE_DEFAULT, SmoothWheelMode,
        SmoothWheelPolicy,
    };
    use openlogi_core::device::{
        BatteryInfo, BatteryLevel, BatteryStatus, Capabilities, DeviceInventory, DeviceKind,
        DeviceModelInfo, DeviceTransports, PairedDevice, ReceiverInfo,
    };
    use openlogi_core::hid::{Dpi, SmartShiftAutoDisengage, SmartShiftMode, SmartShiftStatus};
    use openlogi_ipc::{
        AgentSnapshot, AgentStatus, FlowStatus, ForegroundApps, InventoryHealth, SecureInput,
        VirtualKeyboardStatus,
    };

    use super::{
        NotifyArea, Readd, SmoothToggleKind, TrayAction, WinMenuNode,
        apply_foreground_smooth_toggle_to_config, build_win_tray_menu, is_gui_process_name,
        plan_foreground_smooth_toggle,
    };
    use crate::tray_model::{Change, DeviceMemory, Read, Reading};

    #[test]
    fn the_cli_binary_is_not_the_gui() {
        assert!(is_gui_process_name("FluentLogi.exe"));
        assert!(is_gui_process_name("fluentlogi-desktop.exe"));
        assert!(!is_gui_process_name("fluentlogi.exe"));
    }

    struct FakeShell {
        has_icon: bool,
        refuses_add: bool,
        adds: usize,
    }

    impl NotifyArea for FakeShell {
        fn modify(&mut self) -> bool {
            self.has_icon
        }

        fn add(&mut self) -> bool {
            self.adds += 1;
            let added = !self.has_icon && !self.refuses_add;
            self.has_icon |= added;
            added
        }
    }

    #[test]
    fn taskbar_created_adds_only_a_missing_icon() {
        let table = [
            (true, false, Readd::StillPresent, 0),
            (true, true, Readd::StillPresent, 0),
            (false, false, Readd::Restored, 1),
            (false, true, Readd::Lost, 1),
        ];
        for (has_icon, refuses_add, outcome, adds) in table {
            let mut shell = FakeShell {
                has_icon,
                refuses_add,
                adds: 0,
            };
            assert_eq!(shell.readd(), outcome);
            assert_eq!(shell.adds, adds);
        }
    }

    fn bolt_mouse_snapshot(online: bool, foreground: Option<ForegroundApp>) -> AgentSnapshot {
        let mut snapshot = AgentSnapshot {
            status: AgentStatus {
                accessibility_granted: true,
                hook_installed: true,
                launch_at_login: true,
                inventory: InventoryHealth::Ready,
                protocol_version: 46,
                agent_version: "0.9.0".to_owned(),
                input_monitoring_granted: true,
                hid_open_failures: false,
                secure_input: SecureInput::Off,
                virtual_keyboard: VirtualKeyboardStatus::Active,
            },
            inventory: Vec::new(),
            standalone: Vec::new(),
            camera_active: false,
            pairing: None,
            foreground: ForegroundApps {
                current: foreground.clone(),
                recent: foreground.into_iter().collect(),
            },
            lights: Vec::new(),
            flow: FlowStatus::default(),
            config_revision: ConfigRevision::default(),
        };
        snapshot.inventory.push(DeviceInventory {
            receiver: ReceiverInfo {
                name: "Bolt Receiver".to_owned(),
                vendor_id: 0x046d,
                product_id: 0xc548,
                unique_id: Some("BOLT-0001".to_owned()),
            },
            paired: vec![PairedDevice {
                slot: 1,
                codename: Some("MX Master 3S".to_owned()),
                wpid: Some(0xb034),
                kind: DeviceKind::Mouse,
                online,
                battery: Some(BatteryInfo {
                    percentage: Some(85),
                    level: BatteryLevel::Full,
                    status: BatteryStatus::Discharging,
                }),
                model_info: Some(DeviceModelInfo {
                    entity_count: 1,
                    serial_number: None,
                    unit_id: [0x4f, 0x4c, 0x44, 0x01],
                    transports: DeviceTransports::default(),
                    model_ids: [0xb034, 0, 0],
                    extended_model_id: 0,
                }),
                capabilities: Some(Capabilities {
                    pointer: true,
                    buttons: true,
                    hires_wheel: true,
                    ..Capabilities::default()
                }),
                settings_revision: 0,
                hidpp10: false,
            }],
        });
        snapshot
    }

    #[test]
    fn connected_device_menu_builds_battery_connection_dpi_and_wheel_submenus() {
        rust_i18n::set_locale("en");
        let snapshot = bolt_mouse_snapshot(true, None);
        let mut config = Config::default();
        config.set_dpi_presets(
            "unit:4f4c4401",
            vec![Dpi::new(800), Dpi::new(1600), Dpi::new(3200)],
        );

        let model = crate::tray_model::TrayMenu::new(&snapshot, &config);
        let routed = model.devices[0].routed().expect("routed mouse");
        let mut memory = HashMap::new();
        let mut dev_mem = DeviceMemory::default();
        dev_mem.reading = Reading {
            dpi: Read::Value(Dpi::new(1600)),
            wheel: Read::Value(SmartShiftStatus {
                mode: SmartShiftMode::Free,
                auto_disengage: SmartShiftAutoDisengage::Threshold(
                    SMARTSHIFT_AUTO_DISENGAGE_DEFAULT,
                ),
                tunable_torque: None,
            }),
            ..Reading::default()
        };
        memory.insert(routed.clone(), dev_mem);

        let nodes = build_win_tray_menu(Some(&snapshot), &config, &memory);
        let WinMenuNode::Submenu { title, items } = &nodes[0] else {
            panic!("expected connected mouse submenu first, got {nodes:?}");
        };
        assert!(title.contains("MX Master 3S"), "title={title}");
        assert!(title.contains("85%"), "title={title}");
        assert!(title.contains("Bolt receiver"), "title={title}");

        let dpi_menu = items.iter().find_map(|node| match node {
            WinMenuNode::Submenu { title, items } if title == "DPI presets" => Some(items),
            _ => None,
        });
        let dpi_items = dpi_menu.expect("DPI submenu present");
        assert_eq!(dpi_items.len(), 3);
        assert!(dpi_items.iter().any(|item| matches!(
            item,
            WinMenuNode::Item {
                checked: true,
                action: Some(TrayAction::DeviceChange(dev, Change::Dpi(dpi))),
                ..
            } if *dev == routed && *dpi == Dpi::new(1600)
        )));

        let wheel_menu = items.iter().find_map(|node| match node {
            WinMenuNode::Submenu { title, items } if title == "Wheel mode" => Some(items),
            _ => None,
        });
        let wheel_items = wheel_menu.expect("Wheel mode submenu present");
        assert!(wheel_items.iter().any(|item| matches!(
            item,
            WinMenuNode::Item {
                title,
                checked: false,
                action: Some(TrayAction::DeviceChange(_, Change::Wheel(status))),
                ..
            } if title == "Ratchet"
                && status.mode == SmartShiftMode::Ratchet
                && status.auto_disengage == SmartShiftAutoDisengage::Permanent
        )));
        assert!(wheel_items.iter().any(|item| matches!(
            item,
            WinMenuNode::Item {
                title,
                checked: true,
                action: Some(TrayAction::DeviceChange(_, Change::Wheel(status))),
                ..
            } if title == "Free spin" && status.mode == SmartShiftMode::Free
        )));

        assert!(nodes.iter().any(|node| matches!(
            node,
            WinMenuNode::Item {
                action: Some(TrayAction::OpenGui(DeeplinkCommand::Show)),
                ..
            }
        )));
        assert!(nodes.iter().any(|node| matches!(
            node,
            WinMenuNode::Item {
                action: Some(TrayAction::OpenGui(DeeplinkCommand::OpenSettings)),
                ..
            }
        )));
        assert!(nodes.iter().any(|node| matches!(
            node,
            WinMenuNode::Item {
                action: Some(TrayAction::Quit),
                ..
            }
        )));
    }

    #[test]
    fn foreground_smooth_scroll_quick_toggle_skips_fluentlogi_and_roundtrips_config_edit() {
        rust_i18n::set_locale("en");
        let self_snapshot = bolt_mouse_snapshot(
            true,
            Some(ForegroundApp {
                id: r"C:\Program Files\FluentLogi\FluentLogi.exe".to_owned(),
                display_name: "FluentLogi".to_owned(),
            }),
        );
        assert!(
            plan_foreground_smooth_toggle(&self_snapshot, &Config::default()).is_none(),
            "FluentLogi itself must never be offered as a smooth-scroll target"
        );

        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("config.toml");

        let mut initial = ConfigEdit::load(&path).expect("load empty");
        initial.config_mut().set_smooth_wheel_policy(
            "unit:4f4c4401",
            Some(SmoothWheelPolicy::selective_with_defaults()),
        );
        initial.commit().expect("commit initial");

        let vscode = ForegroundApp {
            id: r"C:\Users\Claymore\AppData\Local\Programs\Microsoft VS Code\Code.exe".to_owned(),
            display_name: "Visual Studio Code".to_owned(),
        };
        let snapshot = bolt_mouse_snapshot(true, Some(vscode.clone()));

        // Code.exe is smoothed by default in selective_with_defaults -> tray offers Exclude.
        let loaded = ConfigEdit::load(&path).expect("reload");
        let exclude_toggle =
            plan_foreground_smooth_toggle(&snapshot, loaded.config()).expect("exclude toggle");
        assert_eq!(exclude_toggle.kind, SmoothToggleKind::Exclude);

        let menu = build_win_tray_menu(Some(&snapshot), loaded.config(), &HashMap::new());
        assert!(menu.iter().any(|node| matches!(
            node,
            WinMenuNode::Item { title, .. }
                if title == "Exclude Visual Studio Code from smooth scroll"
        )));

        let mut edit = ConfigEdit::load(&path).expect("load for exclude");
        assert!(apply_foreground_smooth_toggle_to_config(
            edit.config_mut(),
            &exclude_toggle
        ));
        edit.commit().expect("commit exclude");

        let after_exclude = ConfigEdit::load(&path).expect("reload after exclude");
        assert_eq!(
            after_exclude
                .config()
                .effective_device_smooth_policy("unit:4f4c4401")
                .evaluate(Some(&vscode.id))
                .verdict,
            SmoothVerdict::Standard120
        );

        // Now Code.exe evaluates to Standard120 -> tray offers Allow.
        let allow_toggle =
            plan_foreground_smooth_toggle(&snapshot, after_exclude.config()).expect("allow toggle");
        assert_eq!(allow_toggle.kind, SmoothToggleKind::Allow);

        let mut edit2 = ConfigEdit::load(&path).expect("load for allow");
        assert!(apply_foreground_smooth_toggle_to_config(
            edit2.config_mut(),
            &allow_toggle
        ));
        edit2.commit().expect("commit allow");

        let after_allow = ConfigEdit::load(&path).expect("reload after allow");
        let policy = after_allow
            .config()
            .effective_device_smooth_policy("unit:4f4c4401");
        assert_eq!(policy.mode, SmoothWheelMode::Selective);
        assert_eq!(
            policy.evaluate(Some(&vscode.id)).verdict,
            SmoothVerdict::SmoothHiDpi
        );
    }
}
