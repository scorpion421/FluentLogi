//! The agent's Windows notification-area (system tray) icon and personalized
//! Fluent 2 tray flyout.
//!
//! Mirrors the macOS menu-bar item: the always-on agent hosts the tray icon on
//! a dedicated Win32 message-pump thread, while the GPUI settings shell runs on
//! demand. Right-clicking builds a live [`TrayFlyoutNode`] tree from the armed
//! [`Backend`]'s in-memory [`AgentSnapshot`], [`Config`], and cached HID++
//! [`DeviceMemory`], and hands it to the overlay helper over IPC (falling back
//! to a classic Win32 `HMENU` if the overlay helper is briefly unavailable).

#![expect(
    unsafe_code,
    reason = "raw win32: Shell_NotifyIconW + HMENU fallback + hidden window message pump"
)]

use std::cell::RefCell;
use std::collections::HashMap;
use std::future::Future;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use openlogi_agent_core::observable::ObservableState;
use openlogi_agent_core::orchestrator::{ConfigReload, SettingError, SharedHandles};
use openlogi_agent_core::runtime::{ActionDispatcher, ActionRequest};
use openlogi_core::binding::Action;
use openlogi_core::brand::{self, DeeplinkCommand};
use openlogi_core::config::{
    Appearance, Config, ConfigEdit, FlowPeerName, SMARTSHIFT_AUTO_DISENGAGE_DEFAULT, SmartShift,
    SmoothWheelMode, TrayLeftClickAction, TrayMenuItemKind, TrayTooltipConfig, TrayTooltipItemKind,
};
use openlogi_core::device::DeviceKind;
use openlogi_core::diagnostics::ConnectionKind;
use openlogi_core::hid::{
    DeviceRoute, Dpi, SmartShiftAutoDisengage, SmartShiftMode, SmartShiftStatus, WriteError,
};
use openlogi_ipc::{
    AgentSnapshot, FlowLinkState, TrayFlyoutIcon, TrayFlyoutInvocation, TrayFlyoutNode,
};
use tracing::{debug, info, warn};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS,
    DeleteObject, GetDC, GetDIBits, GetObjectW, HBRUSH, ReleaseDC,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
    Shell_NotifyIconW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, AppendMenuW, CW_USEDEFAULT, CreateIconFromResourceEx,
    CreateIconIndirect, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyMenu,
    DispatchMessageW, EnumWindows, GetCursorPos, GetIconInfo, GetMessageW,
    GetWindowThreadProcessId, HICON, HMENU, ICONINFO, IDI_APPLICATION, IsIconic, IsWindowVisible,
    LR_DEFAULTCOLOR, LoadIconW, MF_CHECKED, MF_GRAYED, MF_POPUP, MF_SEPARATOR, MF_STRING, MSG,
    PostMessageW, RegisterClassW, RegisterWindowMessageW, SW_RESTORE, SetForegroundWindow,
    ShowWindow, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu, TranslateMessage,
    WM_APP, WM_CLOSE, WM_CONTEXTMENU, WM_LBUTTONUP, WM_NULL, WM_RBUTTONUP, WM_SETTINGCHANGE,
    WNDCLASSW, WS_OVERLAPPED,
};

use crate::server::AgentServer;
use crate::shutdown::{self, ShutdownRequestSender};
use crate::tray_model::{
    Change, DeviceMemory, DeviceRow, DeviceState, Failure, Link, Read, Reading, Reads,
    RoutedDevice, TrayMenu, battery_text, is_charging,
};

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

/// Tray callback message the icon posts to the hidden window.
const WM_TRAY: u32 = WM_APP + 1;
/// Live tray icon visibility toggle posted from `set_visible`.
const WM_SET_VISIBLE: u32 = WM_APP + 2;
/// Full suite quit posted from an overlay flyout activation back to the tray thread.
const WM_QUIT_SUITE: u32 = WM_APP + 3;
/// Live mouseover tooltip refresh posted when device, battery, or tray config changes.
const WM_UPDATE_TOOLTIP: u32 = WM_APP + 4;
/// Live tray icon refresh posted when the optional green update-available badge flips.
const WM_UPDATE_ICON: u32 = WM_APP + 5;
/// Base menu command id assigned to clickable leaf entries in `TrackPopupMenu`.
const ID_FIRST_ACTION: usize = 100;
/// Fallback DPI preset stops offered when the user has not saved custom stops.
const DEFAULT_DPI_PRESETS: [u16; 5] = [800, 1200, 1600, 2400, 3200];
/// Cross-process file where warm tray deeplinks are staged before focusing GUI.
const PENDING_DEEPLINK_FILE: &str = "pending-deeplink.url";
/// Win32 `ASFW_ANY` constant permitting any helper process to take foreground.
const ASFW_ANY: u32 = 0xFFFF_FFFF;
/// Debounce window so a tray click whose mouse-down just dismissed the open
/// flyout toggles it closed on mouse-up instead of bouncing back open.
const FLYOUT_TOGGLE_DEBOUNCE: Duration = Duration::from_millis(250);

/// The `TaskbarCreated` broadcast id, resolved once the window exists.
static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);
/// Handle of the hidden tray message window (`0` before creation or after exit).
static TRAY_HWND: AtomicIsize = AtomicIsize::new(0);
/// Whether the notification-area icon should currently be shown.
static TRAY_VISIBLE: AtomicBool = AtomicBool::new(false);
/// Last rendered green update-badge state on the live Win32 tray icon.
static TRAY_BADGE_RENDERED: AtomicBool = AtomicBool::new(false);
/// Monotonic session counter for Fluent 2 tray flyout invocations.
static NEXT_FLYOUT_SESSION: AtomicU64 = AtomicU64::new(1);
/// Cached system microphone mute state (`0` = unknown/none, `1` = active, `2` = muted)
/// so the Win32 tray UI thread never blocks on CoreAudio COM enumeration.
static CACHED_MIC_MUTE: AtomicU8 = AtomicU8::new(0);

/// Update the tray's cached microphone mute state after a confirmed CoreAudio read or write.
pub(crate) fn set_cached_mic_mute(muted: Option<bool>) {
    let encoded = match muted {
        None => 0,
        Some(false) => 1,
        Some(true) => 2,
    };
    CACHED_MIC_MUTE.store(encoded, Ordering::Release);
    request_tooltip_refresh();
}

fn cached_mic_mute() -> Option<bool> {
    match CACHED_MIC_MUTE.load(Ordering::Acquire) {
        1 => Some(false),
        2 => Some(true),
        _ => None,
    }
}

fn refresh_mic_mute_async(backend: &Backend) {
    backend.runtime.spawn_blocking(|| {
        if let Ok(state) = crate::mic_windows::read_mic_mute() {
            set_cached_mic_mute(state);
        }
    });
}

/// Armed runtime handles shared from `lifecycle::Wanted::arm`.
#[derive(Clone)]
pub(crate) struct Backend {
    pub(crate) observable: Arc<ObservableState>,
    pub(crate) runtime: tokio::runtime::Handle,
    pub(crate) server: AgentServer,
    pub(crate) trigger_tx: tokio::sync::mpsc::UnboundedSender<ActionRequest>,
    pub(crate) dispatcher: ActionDispatcher,
}

type FlyoutSession = (u64, Vec<TrayAction>);

static BACKEND: OnceLock<Backend> = OnceLock::new();
static CONFIG: OnceLock<Mutex<Arc<Config>>> = OnceLock::new();
static MEMORY: OnceLock<Mutex<HashMap<RoutedDevice, DeviceMemory>>> = OnceLock::new();
static FLYOUT_SESSION: OnceLock<Mutex<Option<FlyoutSession>>> = OnceLock::new();
static LAST_FLYOUT_DISMISS: OnceLock<Mutex<Option<Instant>>> = OnceLock::new();
static LAST_TOOLTIP: OnceLock<Mutex<String>> = OnceLock::new();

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

fn flyout_session_store() -> &'static Mutex<Option<(u64, Vec<TrayAction>)>> {
    FLYOUT_SESSION.get_or_init(|| Mutex::new(None))
}

fn last_flyout_dismiss_store() -> &'static Mutex<Option<Instant>> {
    LAST_FLYOUT_DISMISS.get_or_init(|| Mutex::new(None))
}

fn last_tooltip_store() -> &'static Mutex<String> {
    LAST_TOOLTIP.get_or_init(|| Mutex::new(String::new()))
}

fn take_recent_dismiss(slot: &mut Option<Instant>, now: Instant) -> bool {
    let recent = slot.is_some_and(|at| now.saturating_duration_since(at) <= FLYOUT_TOGGLE_DEBOUNCE);
    if recent {
        *slot = None;
    }
    recent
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
    request_icon_and_tooltip_refresh();
}

/// Connect the armed [`Backend`] so tray clicks build live device and quick
/// action menus against the running agent.
pub(crate) fn set_backend(backend: Backend) {
    let first_arm = BACKEND.set(backend).is_ok();
    if let Some(backend) = BACKEND.get() {
        refresh_mic_mute_async(backend);
        let snapshot = backend.observable.snapshot();
        let config = current_config();
        let tray = TrayMenu::new(&snapshot, &config);
        refresh_devices(backend, &tray.devices);
        request_icon_and_tooltip_refresh();
        if first_arm {
            spawn_tooltip_watcher(backend.clone());
        }
    }
}

/// Whether the live tray icon should draw the subtle top-right green update badge.
#[must_use]
pub(crate) fn should_show_update_badge(snapshot: Option<&AgentSnapshot>, config: &Config) -> bool {
    config.app_settings.show_tray_update_badge
        && snapshot.is_some_and(|snap| snap.status.available_update.is_some())
}

fn desired_update_badge() -> bool {
    let snapshot = BACKEND.get().map(|backend| backend.observable.snapshot());
    let config = current_config();
    should_show_update_badge(snapshot.as_ref(), &config)
}

/// Refresh both the notification-area icon badge (if its visibility flipped)
/// and the hover tooltip text without blocking the caller.
pub(crate) fn request_icon_and_tooltip_refresh() {
    request_icon_refresh_if_needed();
    request_tooltip_refresh();
}

fn request_icon_refresh_if_needed() {
    if !TRAY_VISIBLE.load(Ordering::Acquire) {
        return;
    }
    let raw = TRAY_HWND.load(Ordering::Acquire);
    if raw == 0 {
        return;
    }
    if TRAY_BADGE_RENDERED.load(Ordering::Acquire) == desired_update_badge() {
        return;
    }
    // SAFETY: `raw` is the live hidden tray HWND created on the tray thread.
    unsafe {
        PostMessageW(raw as HWND, WM_UPDATE_ICON, 0, 0);
    }
}

/// Post a non-blocking mouseover tooltip refresh to the hidden tray HWND
/// whenever the formatted hover text changed.
pub(crate) fn request_tooltip_refresh() {
    if !TRAY_VISIBLE.load(Ordering::Acquire) {
        return;
    }
    let raw = TRAY_HWND.load(Ordering::Acquire);
    if raw == 0 {
        return;
    }
    let next = current_tooltip_text();
    let unchanged = {
        let last = last_tooltip_store()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *last == next
    };
    if unchanged {
        return;
    }
    // SAFETY: `raw` is the live hidden tray HWND created on the tray thread.
    unsafe {
        PostMessageW(raw as HWND, WM_UPDATE_TOOLTIP, 0, 0);
    }
}

fn current_tooltip_text() -> String {
    let snapshot = BACKEND.get().map(|backend| backend.observable.snapshot());
    let config = current_config();
    let memory = memory_snapshot();
    build_tooltip_text(snapshot.as_ref(), &config, &memory, cached_mic_mute())
}

fn online_device_revisions(snapshot: &AgentSnapshot) -> HashMap<RoutedDevice, u64> {
    let mut map = HashMap::new();
    for inventory in &snapshot.inventory {
        for device in inventory.paired.iter().filter(|d| d.online) {
            if let Some(route) = DeviceRoute::for_slot(inventory, device.slot) {
                let unit = device.model_info.as_ref().map_or([0; 4], |m| m.unit_id);
                map.insert(RoutedDevice { route, unit }, device.settings_revision);
            }
        }
    }
    for device in snapshot.standalone.iter().filter(|d| d.online) {
        map.insert(
            RoutedDevice {
                route: device.route(),
                unit: device.unit_id,
            },
            0,
        );
    }
    map
}

fn spawn_tooltip_watcher(backend: Backend) {
    let runtime = backend.runtime.clone();
    let mut rx = backend.observable.subscribe();
    let mut seen_revisions = online_device_revisions(&backend.observable.snapshot());
    runtime.spawn(async move {
        while rx.changed().await.is_ok() {
            let snapshot = rx.borrow_and_update().snapshot.clone();
            let current_revisions = online_device_revisions(&snapshot);
            let needs_device_read = current_revisions
                .iter()
                .any(|(routed, rev)| seen_revisions.get(routed) != Some(rev));
            if needs_device_read {
                let config = current_config();
                let tray = TrayMenu::new(&snapshot, &config);
                let changed_rows: Vec<DeviceRow> = tray
                    .devices
                    .into_iter()
                    .filter(|row| {
                        row.routed().is_some_and(|routed| {
                            current_revisions.get(&routed) != seen_revisions.get(&routed)
                        })
                    })
                    .collect();
                refresh_devices(&backend, &changed_rows);
            }
            seen_revisions = current_revisions;
            request_icon_and_tooltip_refresh();
        }
    });
}

/// Toggle notification-area icon visibility live without restarting the agent.
pub(crate) fn set_visible(visible: bool) {
    TRAY_VISIBLE.store(visible, Ordering::Release);
    let raw = TRAY_HWND.load(Ordering::Acquire);
    if raw != 0 {
        // SAFETY: `raw` is the live hidden tray HWND created on the tray thread.
        unsafe {
            PostMessageW(raw as HWND, WM_SET_VISIBLE, usize::from(visible), 0);
        }
    }
}

/// Host the hidden tray message window on its own thread. Always spawns so
/// live visibility changes take effect immediately without an agent restart.
pub fn spawn(show_in_tray: bool, shutdown_tx: ShutdownRequestSender) {
    TRAY_VISIBLE.store(show_in_tray, Ordering::Release);
    if let Err(e) = std::thread::Builder::new()
        .name("fluentlogi-tray".into())
        .spawn(move || run_tray_loop(shutdown_tx))
    {
        warn!(error = %e, "could not spawn the tray thread");
    }
}

/// One action triggered by clicking a Windows system tray menu leaf item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TrayAction {
    OpenGui(DeeplinkCommand),
    DeviceChange(RoutedDevice, Change),
    ToggleSmoothScroll,
    ToggleMomentumScroll,
    ShowActionsRing,
    DispatchAction(Action),
    WakeFlowPeer(FlowPeerName),
    OpenFlowReceiveFolder,
    ReloadConfig,
    RunCustomCommand(String),
    ResumeFromPanic,
    Quit,
}

/// Wheel mode choices surfaced in a connected mouse's wheel section.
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

fn push_action(actions: &mut Vec<TrayAction>, action: TrayAction) -> u32 {
    let id = u32::try_from(actions.len()).unwrap_or(u32::MAX);
    actions.push(action);
    id
}

fn leaf_item(
    title: String,
    icon: Option<TrayFlyoutIcon>,
    action: TrayAction,
    actions: &mut Vec<TrayAction>,
) -> TrayFlyoutNode {
    TrayFlyoutNode::Item {
        title,
        subtitle: None,
        badge: None,
        icon,
        checked: false,
        enabled: true,
        destructive: false,
        action_id: Some(push_action(actions, action)),
    }
}

fn info_item(title: String) -> TrayFlyoutNode {
    TrayFlyoutNode::Item {
        title,
        subtitle: None,
        badge: None,
        icon: None,
        checked: false,
        enabled: false,
        destructive: false,
        action_id: None,
    }
}

/// Build the multi-line Windows 11 notification-area mouseover tooltip text
/// from the user's [`TrayTooltipConfig`], live [`AgentSnapshot`], and cached
/// device readings.
#[must_use]
pub(crate) fn build_tooltip_text(
    snapshot: Option<&AgentSnapshot>,
    config: &Config,
    memory: &HashMap<RoutedDevice, DeviceMemory>,
    mic_muted: Option<bool>,
) -> String {
    let tooltip = &config.app_settings.tray_menu.tooltip;
    let model = snapshot.map(|snap| TrayMenu::new(snap, config));
    let mut lines = Vec::new();

    for entry in tooltip.items.iter().filter(|entry| entry.enabled) {
        append_tooltip_item(
            &entry.item,
            tooltip,
            snapshot,
            model.as_ref(),
            config,
            memory,
            mic_muted,
            &mut lines,
        );
    }

    if should_show_update_badge(snapshot, config)
        && let Some(version) = snapshot.and_then(|snap| snap.status.available_update.as_deref())
    {
        lines.push(t!("tray.tooltip_update_available", version => version).into_owned());
    }

    if lines.is_empty() {
        "FluentLogi".to_owned()
    } else {
        lines.join("\n")
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal formatter threads read-only snapshot, model, config, and cached readings without an intermediate wrapper struct"
)]
fn append_tooltip_item(
    item: &TrayTooltipItemKind,
    tooltip: &TrayTooltipConfig,
    snapshot: Option<&AgentSnapshot>,
    model: Option<&TrayMenu>,
    config: &Config,
    memory: &HashMap<RoutedDevice, DeviceMemory>,
    mic_muted: Option<bool>,
    lines: &mut Vec<String>,
) {
    match item {
        TrayTooltipItemKind::AppHeader => lines.push("FluentLogi".to_owned()),
        TrayTooltipItemKind::ConnectedDevices => {
            append_tooltip_connected_devices(tooltip, model, memory, lines);
        }
        TrayTooltipItemKind::BatterySummary => {
            if let Some(line) = format_tooltip_battery_summary(model) {
                lines.push(line);
            }
        }
        TrayTooltipItemKind::OfflineDevices => {
            append_tooltip_offline_devices(tooltip, model, lines);
        }
        TrayTooltipItemKind::SmoothScrollStatus => {
            let on = config.app_settings.effective_smooth_scroll_policy().mode
                == SmoothWheelMode::Selective;
            let state = if on {
                t!("tray.state_on")
            } else {
                t!("tray.state_off")
            };
            lines.push(format!("{}: {state}", t!("tray.item_toggle_smooth_scroll")));
        }
        TrayTooltipItemKind::MomentumStatus => {
            let on = config.app_settings.momentum_scrolling.enabled;
            let state = if on {
                t!("tray.state_on")
            } else {
                t!("tray.state_off")
            };
            lines.push(format!("{}: {state}", t!("tray.item_toggle_momentum")));
        }
        TrayTooltipItemKind::ActiveAppProfile => {
            let app_name = resolve_active_profile_name(snapshot, model)
                .unwrap_or_else(|| t!("common.default").into_owned());
            lines.push(format!("{}: {app_name}", t!("tray.item_active_profile")));
        }
        TrayTooltipItemKind::MicMuteStatus => {
            if let Some(muted) = mic_muted {
                let state = if muted {
                    t!("presets.mic_muted")
                } else {
                    t!("presets.mic_active")
                };
                lines.push(format!("{}: {state}", t!("tray.mic_mute")));
            }
        }
        TrayTooltipItemKind::FlowStatus => {
            let detail = model.and_then(|m| m.flow.as_ref()).map_or_else(
                || t!("tray.state_off").into_owned(),
                crate::tray_model::FlowRow::detail,
            );
            lines.push(format!("{}: {detail}", t!("tray.item_flow_status")));
        }
        TrayTooltipItemKind::CustomText { text } => {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                lines.push(trimmed.to_owned());
            }
        }
    }
}

fn append_tooltip_connected_devices(
    tooltip: &TrayTooltipConfig,
    model: Option<&TrayMenu>,
    memory: &HashMap<RoutedDevice, DeviceMemory>,
    lines: &mut Vec<String>,
) {
    let mut any = false;
    if let Some(model) = model {
        for row in model
            .devices
            .iter()
            .filter(|row| !matches!(row.state, DeviceState::Offline(_)))
        {
            any = true;
            lines.push(format_tooltip_device_row(row, tooltip, memory));
        }
    }
    if !any {
        lines.push(t!("tray.tooltip_no_devices").into_owned());
    }
}

fn format_tooltip_battery_summary(model: Option<&TrayMenu>) -> Option<String> {
    let model = model?;
    let parts: Vec<String> = model
        .devices
        .iter()
        .filter_map(|row| match &row.state {
            DeviceState::Battery(battery) => {
                Some(format!("{} {}", row.name, format_tooltip_battery(battery)))
            }
            DeviceState::Light(_) | DeviceState::Online | DeviceState::Offline(_) => None,
        })
        .collect();
    (!parts.is_empty()).then(|| format!("{}: {}", t!("device.battery"), parts.join(", ")))
}

fn append_tooltip_offline_devices(
    tooltip: &TrayTooltipConfig,
    model: Option<&TrayMenu>,
    lines: &mut Vec<String>,
) {
    let Some(model) = model else { return };
    for row in &model.devices {
        if let DeviceState::Offline(last_battery) = &row.state {
            if tooltip.show_battery
                && let Some(battery) = last_battery
            {
                lines.push(format!(
                    "{}: {} ({})",
                    row.name,
                    t!("device.offline"),
                    format_tooltip_battery(battery)
                ));
            } else {
                lines.push(format!("{}: {}", row.name, t!("device.offline")));
            }
        }
    }
}

fn format_tooltip_device_row(
    row: &DeviceRow,
    tooltip: &TrayTooltipConfig,
    memory: &HashMap<RoutedDevice, DeviceMemory>,
) -> String {
    let mut details = Vec::new();
    if tooltip.show_battery {
        match &row.state {
            DeviceState::Battery(battery) => details.push(format_tooltip_battery(battery)),
            DeviceState::Light(light) => {
                let text = match (light.on, light.brightness_percent) {
                    (true, Some(pct)) => format!("{pct}%"),
                    (true, None) => t!("common.on").into_owned(),
                    (false, _) => t!("common.off").into_owned(),
                };
                details.push(text);
            }
            DeviceState::Online | DeviceState::Offline(_) => {}
        }
    }
    if tooltip.show_connection {
        details.push(format_tooltip_connection(row.link.kind, tooltip.compact));
    }
    let mem = row
        .routed()
        .and_then(|routed| memory.get(&routed))
        .copied()
        .unwrap_or_default();
    if tooltip.show_dpi
        && let Some(dpi_ctrl) = &row.controls.dpi
    {
        let current = match mem.reading.dpi {
            Read::Value(dpi) => Some(dpi),
            Read::Unread | Read::Unsupported | Read::Failed => dpi_ctrl.saved,
        };
        if let Some(dpi) = current {
            details.push(t!("tray.dpi_value", dpi => dpi).into_owned());
        }
    }
    if tooltip.show_wheel_mode && row.controls.wheel && mem.reading.wheel != Read::Unsupported {
        let known_wheel = match mem.reading.wheel {
            Read::Value(status) => Some(status),
            Read::Unread | Read::Unsupported | Read::Failed => row.controls.saved_wheel,
        };
        if let Some(status) = known_wheel {
            details.push(TrayWheelChoice::of(status).title());
        }
    }
    if details.is_empty() {
        row.name.clone()
    } else {
        format!("{}: {}", row.name, details.join(", "))
    }
}

fn format_tooltip_battery(battery: &openlogi_core::device::BatteryInfo) -> String {
    let level = battery_text(battery);
    if is_charging(battery) && battery.percentage.is_some() {
        format!("{level} ({})", t!("device.charging"))
    } else {
        level
    }
}

fn format_tooltip_connection(kind: ConnectionKind, compact: bool) -> String {
    if !compact {
        return format_connection_kind(kind);
    }
    match kind {
        ConnectionKind::BoltReceiver => "Bolt".to_owned(),
        ConnectionKind::UnifyingReceiver => "Unifying".to_owned(),
        ConnectionKind::NanoReceiver => "Nano".to_owned(),
        ConnectionKind::LightspeedReceiver => "Lightspeed".to_owned(),
        ConnectionKind::BluetoothDirect => "BT".to_owned(),
        ConnectionKind::Wired => "USB".to_owned(),
        ConnectionKind::Unknown => t!("device.direct_connection").into_owned(),
    }
}

fn resolve_active_profile_name(
    snapshot: Option<&AgentSnapshot>,
    model: Option<&TrayMenu>,
) -> Option<String> {
    model
        .and_then(|m| m.app.as_ref())
        .map(|app| app.current.name.clone())
        .or_else(|| {
            let fg = snapshot?.foreground.current.as_ref()?;
            if brand::is_openlogi_foreground_id(&fg.id) {
                return None;
            }
            Some(if fg.display_name.trim().is_empty() {
                fg.id.clone()
            } else {
                fg.display_name.clone()
            })
        })
}

/// Encode `text` into NUL-terminated UTF-16 bounded to Win32's 128-`WCHAR`
/// `NOTIFYICONDATAW.szTip` buffer (`<= 127` code units plus trailing `0`),
/// truncating cleanly on scalar boundaries with `"..."` when exceeded.
#[must_use]
pub(crate) fn fit_notify_tip_utf16(text: &str) -> Vec<u16> {
    let max_units = TrayTooltipConfig::MAX_UTF16_UNITS;
    if text.encode_utf16().count() <= max_units {
        return wide(text);
    }
    let ellipsis = "...";
    let budget = max_units.saturating_sub(ellipsis.len());
    let mut prefix = String::new();
    let mut used = 0usize;
    for ch in text.chars() {
        let len = ch.len_utf16();
        if used + len > budget {
            break;
        }
        prefix.push(ch);
        used += len;
    }
    let trimmed = prefix.trim_end_matches([' ', '\t', '\n', '\r', ',']);
    let mut fitted = String::with_capacity(trimmed.len() + ellipsis.len());
    fitted.push_str(trimmed);
    fitted.push_str(ellipsis);
    wide(&fitted)
}

/// Build the personalized Fluent 2 tray flyout node tree and its indexed
/// executable action table from the current snapshot, config, and cached
/// device readings.
#[must_use]
pub(crate) fn build_flyout_menu(
    snapshot: Option<&AgentSnapshot>,
    config: &Config,
    memory: &HashMap<RoutedDevice, DeviceMemory>,
) -> (Vec<TrayFlyoutNode>, Vec<TrayAction>) {
    let mut nodes = Vec::new();
    let mut actions = Vec::new();
    let model = snapshot.map(|snap| TrayMenu::new(snap, config));

    if snapshot.is_some_and(|snap| snap.status.panic_safe_mode) {
        nodes.push(TrayFlyoutNode::Item {
            title: t!("safety.resume_remaps").into_owned(),
            subtitle: Some(t!("safety.safe_mode_active_short").into_owned()),
            badge: Some(t!("safety.safe_mode_badge").into_owned()),
            icon: Some(TrayFlyoutIcon::Refresh),
            checked: false,
            enabled: true,
            destructive: false,
            action_id: Some(push_action(&mut actions, TrayAction::ResumeFromPanic)),
        });
        nodes.push(TrayFlyoutNode::Separator);
    }

    let has_custom_install_slot = config
        .app_settings
        .tray_menu
        .items
        .iter()
        .any(|entry| matches!(entry.item, TrayMenuItemKind::InstallUpdate));
    if !has_custom_install_slot
        && config.app_settings.show_tray_update_menu_item
        && let Some(version) = snapshot.and_then(|snap| snap.status.available_update.as_deref())
    {
        nodes.push(build_install_update_item(version, &mut actions));
        nodes.push(TrayFlyoutNode::Separator);
    }

    for entry in &config.app_settings.tray_menu.items {
        if !entry.enabled {
            continue;
        }
        append_configured_item(
            &entry.item,
            snapshot,
            model.as_ref(),
            config,
            memory,
            &mut nodes,
            &mut actions,
        );
    }

    normalize_separators(&mut nodes);
    if nodes.is_empty() {
        nodes.push(leaf_item(
            t!("tray.item_show_app").into_owned(),
            Some(TrayFlyoutIcon::AppWindow),
            TrayAction::OpenGui(DeeplinkCommand::Show),
            &mut actions,
        ));
    }
    (nodes, actions)
}

fn append_configured_item(
    item: &TrayMenuItemKind,
    snapshot: Option<&AgentSnapshot>,
    model: Option<&TrayMenu>,
    config: &Config,
    memory: &HashMap<RoutedDevice, DeviceMemory>,
    nodes: &mut Vec<TrayFlyoutNode>,
    actions: &mut Vec<TrayAction>,
) {
    match item {
        TrayMenuItemKind::ConnectedDevices => {
            if let Some(model) = model {
                for row in model
                    .devices
                    .iter()
                    .filter(|row| !matches!(row.state, DeviceState::Offline(_)))
                {
                    nodes.push(build_device_submenu(row, memory, actions));
                }
            }
        }
        TrayMenuItemKind::AllDevices => {
            if let Some(model) = model {
                for row in &model.devices {
                    nodes.push(build_device_submenu(row, memory, actions));
                }
            }
        }
        TrayMenuItemKind::ToggleSmoothScrolling => {
            let is_on = config.app_settings.effective_smooth_scroll_policy().mode
                == SmoothWheelMode::Selective;
            nodes.push(toggle_item(
                t!("tray.item_toggle_smooth_scroll").into_owned(),
                TrayFlyoutIcon::SmoothScroll,
                is_on,
                TrayAction::ToggleSmoothScroll,
                actions,
            ));
        }
        TrayMenuItemKind::ToggleMomentumScrolling => {
            let is_on = config.app_settings.momentum_scrolling.enabled;
            nodes.push(toggle_item(
                t!("tray.item_toggle_momentum").into_owned(),
                TrayFlyoutIcon::Momentum,
                is_on,
                TrayAction::ToggleMomentumScroll,
                actions,
            ));
        }
        TrayMenuItemKind::ActiveProfile => {
            nodes.push(build_active_profile_item(snapshot, model, actions));
        }
        TrayMenuItemKind::FlowStatus => {
            nodes.push(build_flow_submenu(snapshot, model, config, actions));
        }
        TrayMenuItemKind::MicMuteToggle => {
            nodes.push(build_mic_mute_item(actions));
        }
        TrayMenuItemKind::InstallUpdate => {
            if config.app_settings.show_tray_update_menu_item
                && let Some(version) =
                    snapshot.and_then(|snap| snap.status.available_update.as_deref())
            {
                nodes.push(build_install_update_item(version, actions));
            }
        }
        other => append_navigation_or_custom_item(other, nodes, actions),
    }
}

fn append_navigation_or_custom_item(
    item: &TrayMenuItemKind,
    nodes: &mut Vec<TrayFlyoutNode>,
    actions: &mut Vec<TrayAction>,
) {
    let entry = match item {
        TrayMenuItemKind::CycleDpi => Some((
            t!("tray.item_cycle_dpi").into_owned(),
            TrayFlyoutIcon::Dpi,
            TrayAction::DispatchAction(Action::CycleDpiPresets),
        )),
        TrayMenuItemKind::ShowActionsRing => Some((
            t!("tray.item_show_actions_ring").into_owned(),
            TrayFlyoutIcon::TrayMenu,
            TrayAction::ShowActionsRing,
        )),
        TrayMenuItemKind::ToggleSmartShift => Some((
            t!("tray.item_toggle_smartshift").into_owned(),
            TrayFlyoutIcon::WheelMode,
            TrayAction::DispatchAction(Action::ToggleSmartShift),
        )),
        TrayMenuItemKind::AddDevice => Some((
            t!("tray.item_add_device").into_owned(),
            TrayFlyoutIcon::AddDevice,
            TrayAction::OpenGui(DeeplinkCommand::AddDevice),
        )),
        TrayMenuItemKind::ShowApp => Some((
            t!("tray.item_show_app").into_owned(),
            TrayFlyoutIcon::AppWindow,
            TrayAction::OpenGui(DeeplinkCommand::Show),
        )),
        TrayMenuItemKind::OpenSettings => Some((
            t!("tray.item_open_settings").into_owned(),
            TrayFlyoutIcon::Settings,
            TrayAction::OpenGui(DeeplinkCommand::OpenSettings),
        )),
        TrayMenuItemKind::OpenPopupsSettings => Some((
            t!("tray.item_open_popups").into_owned(),
            TrayFlyoutIcon::Popups,
            TrayAction::OpenGui(DeeplinkCommand::OpenPopupsSettings),
        )),
        TrayMenuItemKind::CustomizeTrayMenu => Some((
            t!("tray.item_customize_menu").into_owned(),
            TrayFlyoutIcon::TrayMenu,
            TrayAction::OpenGui(DeeplinkCommand::OpenTraySettings),
        )),
        TrayMenuItemKind::CheckForUpdates => Some((
            t!("tray.item_check_updates").into_owned(),
            TrayFlyoutIcon::Refresh,
            TrayAction::OpenGui(DeeplinkCommand::CheckForUpdates),
        )),
        TrayMenuItemKind::ReloadConfig => Some((
            t!("tray.item_reload_config").into_owned(),
            TrayFlyoutIcon::Refresh,
            TrayAction::ReloadConfig,
        )),
        _ => None,
    };
    if let Some((title, icon, action)) = entry {
        nodes.push(leaf_item(title, Some(icon), action, actions));
    } else {
        append_custom_or_structural_item(item, nodes, actions);
    }
}

fn append_custom_or_structural_item(
    item: &TrayMenuItemKind,
    nodes: &mut Vec<TrayFlyoutNode>,
    actions: &mut Vec<TrayAction>,
) {
    match item {
        TrayMenuItemKind::CustomCommand { label, target } => {
            if !target.trim().is_empty() {
                let title = if label.trim().is_empty() {
                    target.clone()
                } else {
                    label.clone()
                };
                nodes.push(leaf_item(
                    title,
                    Some(TrayFlyoutIcon::Terminal),
                    TrayAction::RunCustomCommand(target.clone()),
                    actions,
                ));
            }
        }
        TrayMenuItemKind::CustomShortcut { label, chord } => {
            let chord_text = chord.rendered_label();
            let title = if label.trim().is_empty() {
                chord_text.clone()
            } else {
                label.clone()
            };
            nodes.push(TrayFlyoutNode::Item {
                title,
                subtitle: None,
                badge: Some(chord_text),
                icon: Some(TrayFlyoutIcon::Shortcut),
                checked: false,
                enabled: true,
                destructive: false,
                action_id: Some(push_action(
                    actions,
                    TrayAction::DispatchAction(Action::CustomShortcut(chord.clone())),
                )),
            });
        }
        TrayMenuItemKind::SectionLabel { text } => {
            if !text.trim().is_empty() {
                nodes.push(TrayFlyoutNode::SectionHeader {
                    title: text.clone(),
                });
            }
        }
        TrayMenuItemKind::Separator => nodes.push(TrayFlyoutNode::Separator),
        TrayMenuItemKind::Quit => nodes.push(TrayFlyoutNode::Item {
            title: t!("tray.item_quit").into_owned(),
            subtitle: None,
            badge: None,
            icon: Some(TrayFlyoutIcon::Quit),
            checked: false,
            enabled: true,
            destructive: true,
            action_id: Some(push_action(actions, TrayAction::Quit)),
        }),
        TrayMenuItemKind::ConnectedDevices
        | TrayMenuItemKind::AllDevices
        | TrayMenuItemKind::ToggleSmoothScrolling
        | TrayMenuItemKind::ToggleMomentumScrolling
        | TrayMenuItemKind::CycleDpi
        | TrayMenuItemKind::ToggleSmartShift
        | TrayMenuItemKind::ActiveProfile
        | TrayMenuItemKind::FlowStatus
        | TrayMenuItemKind::AddDevice
        | TrayMenuItemKind::ShowApp
        | TrayMenuItemKind::OpenSettings
        | TrayMenuItemKind::OpenPopupsSettings
        | TrayMenuItemKind::CustomizeTrayMenu
        | TrayMenuItemKind::CheckForUpdates
        | TrayMenuItemKind::ReloadConfig
        | TrayMenuItemKind::MicMuteToggle
        | TrayMenuItemKind::ShowActionsRing
        | TrayMenuItemKind::InstallUpdate => {}
    }
}

fn build_install_update_item(version: &str, actions: &mut Vec<TrayAction>) -> TrayFlyoutNode {
    TrayFlyoutNode::Item {
        title: t!("tray.item_install_update_version", version => version).into_owned(),
        subtitle: Some(t!("tray.item_install_update_subtitle").into_owned()),
        badge: Some(t!("tray.item_install_update_badge").into_owned()),
        icon: Some(TrayFlyoutIcon::UpdateAvailable),
        checked: false,
        enabled: true,
        destructive: false,
        action_id: Some(push_action(
            actions,
            TrayAction::OpenGui(DeeplinkCommand::InstallUpdate),
        )),
    }
}

fn build_mic_mute_item(actions: &mut Vec<TrayAction>) -> TrayFlyoutNode {
    #[cfg(not(test))]
    let muted = cached_mic_mute();
    #[cfg(test)]
    let muted: Option<bool> = None;
    let (icon, badge, checked) = match muted {
        Some(true) => (
            TrayFlyoutIcon::MicrophoneOff,
            Some(t!("presets.mic_muted").into_owned()),
            true,
        ),
        Some(false) => (
            TrayFlyoutIcon::Microphone,
            Some(t!("presets.mic_active").into_owned()),
            false,
        ),
        None => (TrayFlyoutIcon::Microphone, None, false),
    };
    TrayFlyoutNode::Item {
        title: t!("tray.mic_mute").into_owned(),
        subtitle: None,
        badge,
        icon: Some(icon),
        checked,
        enabled: true,
        destructive: false,
        action_id: Some(push_action(
            actions,
            TrayAction::DispatchAction(Action::ToggleMicMute),
        )),
    }
}

fn toggle_item(
    title: String,
    icon: TrayFlyoutIcon,
    active: bool,
    action: TrayAction,
    actions: &mut Vec<TrayAction>,
) -> TrayFlyoutNode {
    let badge = if active {
        t!("tray.state_on")
    } else {
        t!("tray.state_off")
    };
    TrayFlyoutNode::Item {
        title,
        subtitle: None,
        badge: Some(badge.into_owned()),
        icon: Some(icon),
        checked: active,
        enabled: true,
        destructive: false,
        action_id: Some(push_action(actions, action)),
    }
}

fn build_active_profile_item(
    snapshot: Option<&AgentSnapshot>,
    model: Option<&TrayMenu>,
    actions: &mut Vec<TrayAction>,
) -> TrayFlyoutNode {
    let resolved = model
        .and_then(|m| m.app.as_ref())
        .map(|app| (app.current.name.clone(), app.current.profile.clone()))
        .or_else(|| {
            let fg = snapshot?.foreground.current.as_ref()?;
            if brand::is_openlogi_foreground_id(&fg.id) {
                return None;
            }
            let name = if fg.display_name.trim().is_empty() {
                fg.id.clone()
            } else {
                fg.display_name.clone()
            };
            Some((name, DeeplinkCommand::OpenAppProfile(fg.id.clone())))
        });

    let (subtitle, deeplink) = resolved.map_or((None, DeeplinkCommand::Show), |(name, cmd)| {
        (Some(name), cmd)
    });

    TrayFlyoutNode::Item {
        title: t!("tray.item_active_profile").into_owned(),
        subtitle,
        badge: None,
        icon: Some(TrayFlyoutIcon::Profile),
        checked: false,
        enabled: true,
        destructive: false,
        action_id: Some(push_action(actions, TrayAction::OpenGui(deeplink))),
    }
}

fn build_flow_submenu(
    snapshot: Option<&AgentSnapshot>,
    model: Option<&TrayMenu>,
    config: &Config,
    actions: &mut Vec<TrayAction>,
) -> TrayFlyoutNode {
    let flow_on = snapshot.map_or(config.flow.enabled, |snap| snap.flow.enabled);
    let badge = if flow_on {
        model.and_then(|m| m.flow.as_ref()).map_or_else(
            || t!("tray.state_on").into_owned(),
            crate::tray_model::FlowRow::detail,
        )
    } else {
        t!("tray.state_off").into_owned()
    };

    let mut items = Vec::new();
    items.push(toggle_item(
        t!("flow.enable").into_owned(),
        TrayFlyoutIcon::Flow,
        flow_on,
        TrayAction::DispatchAction(Action::FlowToggle),
        actions,
    ));

    if let Some(snap) = snapshot
        && !snap.flow.peers.is_empty()
    {
        items.push(TrayFlyoutNode::Separator);
        for peer in &snap.flow.peers {
            let peer_name = peer.name.as_str();
            match peer.state {
                FlowLinkState::Connected => {
                    items.push(TrayFlyoutNode::Item {
                        title: t!("flow.switch_to_named", name => peer_name).into_owned(),
                        subtitle: peer.machine_name.clone(),
                        badge: Some(if peer.kvm_active {
                            "KVM".to_owned()
                        } else {
                            t!("flow.link_connected").into_owned()
                        }),
                        icon: Some(TrayFlyoutIcon::Flow),
                        checked: peer.kvm_active,
                        enabled: flow_on,
                        destructive: false,
                        action_id: Some(push_action(
                            actions,
                            TrayAction::DispatchAction(Action::FlowSwitchPeer(
                                peer_name.to_owned(),
                            )),
                        )),
                    });
                }
                FlowLinkState::Degraded | FlowLinkState::Lost => {
                    let can_wake = config.flow.wake_on_lan_enabled && peer.mac_address.is_some();
                    if can_wake {
                        items.push(TrayFlyoutNode::Item {
                            title: t!("flow.wake_named", name => peer_name).into_owned(),
                            subtitle: peer.mac_address.clone(),
                            badge: Some(t!("flow.link_offline").into_owned()),
                            icon: Some(TrayFlyoutIcon::Refresh),
                            checked: false,
                            enabled: true,
                            destructive: false,
                            action_id: Some(push_action(
                                actions,
                                TrayAction::WakeFlowPeer(peer.name.clone()),
                            )),
                        });
                    } else {
                        items.push(info_item(format!(
                            "{peer_name} \u{00b7} {}",
                            t!("flow.link_offline")
                        )));
                    }
                }
            }
        }
    }

    items.push(TrayFlyoutNode::Separator);
    items.push(leaf_item(
        t!("flow.open_receive_folder").into_owned(),
        Some(TrayFlyoutIcon::AppWindow),
        TrayAction::OpenFlowReceiveFolder,
        actions,
    ));
    items.push(leaf_item(
        t!("tray.flow_settings").into_owned(),
        Some(TrayFlyoutIcon::Settings),
        TrayAction::OpenGui(DeeplinkCommand::OpenFlow),
        actions,
    ));

    TrayFlyoutNode::Submenu {
        title: t!("tray.item_flow_status").into_owned(),
        subtitle: None,
        badge: Some(badge),
        icon: Some(TrayFlyoutIcon::Flow),
        items,
    }
}

const fn device_flyout_icon(kind: DeviceKind) -> TrayFlyoutIcon {
    match kind {
        DeviceKind::Mouse | DeviceKind::Trackball => TrayFlyoutIcon::DeviceMouse,
        _ if kind.is_keyboard_family() => TrayFlyoutIcon::DeviceKeyboard,
        _ => TrayFlyoutIcon::DeviceGeneric,
    }
}

fn build_device_submenu(
    row: &DeviceRow,
    memory: &HashMap<RoutedDevice, DeviceMemory>,
    actions: &mut Vec<TrayAction>,
) -> TrayFlyoutNode {
    let mem = row
        .routed()
        .and_then(|routed| memory.get(&routed))
        .copied()
        .unwrap_or_default();
    let link_short = format_connection_kind(row.link.kind);
    let badge = match &row.state {
        DeviceState::Battery(battery) => Some(format!(
            "{} \u{00b7} {link_short}",
            ascii_battery_text(battery)
        )),
        DeviceState::Offline(_) => Some(t!("device.offline").into_owned()),
        DeviceState::Light(_) | DeviceState::Online => Some(link_short),
    };

    let mut items = Vec::new();
    if let Some(failure) = mem.failure {
        items.push(info_item(failure.text()));
    }
    match &row.state {
        DeviceState::Battery(battery) => {
            items.push(info_item(
                t!("tray.battery", level => ascii_battery_text(battery)).into_owned(),
            ));
        }
        DeviceState::Offline(battery) => {
            items.push(info_item(t!("device.offline").into_owned()));
            if let Some(battery) = battery {
                items.push(info_item(
                    t!("tray.last_known_battery", level => ascii_battery_text(battery))
                        .into_owned(),
                ));
            }
        }
        DeviceState::Light(_) | DeviceState::Online => {}
    }
    items.push(info_item(format_connection(row.link)));

    let is_online = !matches!(row.state, DeviceState::Offline(_));
    if is_online && let Some(routed) = row.routed() {
        if let Some(dpi_ctrl) = &row.controls.dpi {
            items.push(TrayFlyoutNode::Separator);
            items.push(TrayFlyoutNode::SectionHeader {
                title: t!("tray.dpi_submenu").into_owned(),
            });
            append_dpi_items(dpi_ctrl, &routed, &mem, &mut items, actions);
        }
        if row.controls.wheel && mem.reading.wheel != Read::Unsupported {
            items.push(TrayFlyoutNode::Separator);
            items.push(TrayFlyoutNode::SectionHeader {
                title: t!("tray.wheel_mode_submenu").into_owned(),
            });
            append_wheel_items(row.controls.saved_wheel, &routed, &mem, &mut items, actions);
        }
    }

    items.push(TrayFlyoutNode::Separator);
    items.push(leaf_item(
        t!("tray.open_device_settings").into_owned(),
        Some(TrayFlyoutIcon::Settings),
        TrayAction::OpenGui(row.settings.clone()),
        actions,
    ));
    normalize_separators(&mut items);

    TrayFlyoutNode::Submenu {
        title: row.name.clone(),
        subtitle: None,
        badge,
        icon: Some(device_flyout_icon(row.kind)),
        items,
    }
}

fn append_dpi_items(
    dpi_ctrl: &crate::tray_model::DpiControl,
    routed: &RoutedDevice,
    mem: &DeviceMemory,
    items: &mut Vec<TrayFlyoutNode>,
    actions: &mut Vec<TrayAction>,
) {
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
    for preset in presets {
        items.push(TrayFlyoutNode::Item {
            title: t!("tray.dpi_value", dpi => preset).into_owned(),
            subtitle: None,
            badge: None,
            icon: None,
            checked: current == Some(preset),
            enabled: true,
            destructive: false,
            action_id: Some(push_action(
                actions,
                TrayAction::DeviceChange(routed.clone(), Change::Dpi(preset)),
            )),
        });
    }
}

fn append_wheel_items(
    saved_wheel: Option<SmartShiftStatus>,
    routed: &RoutedDevice,
    mem: &DeviceMemory,
    items: &mut Vec<TrayFlyoutNode>,
    actions: &mut Vec<TrayAction>,
) {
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
    for choice in TrayWheelChoice::ALL {
        items.push(TrayFlyoutNode::Item {
            title: choice.title(),
            subtitle: None,
            badge: None,
            icon: None,
            checked: active_choice == Some(choice),
            enabled: true,
            destructive: false,
            action_id: Some(push_action(
                actions,
                TrayAction::DeviceChange(routed.clone(), Change::Wheel(choice.apply_to(base))),
            )),
        });
    }
}

/// Remove leading, trailing, and consecutive duplicate separators, as well as
/// orphaned `SectionHeader` rows that have no items before the next separator,
/// section header, or menu end.
fn normalize_separators(nodes: &mut Vec<TrayFlyoutNode>) {
    let mut cleaned = Vec::with_capacity(nodes.len());
    for node in nodes.drain(..) {
        match node {
            TrayFlyoutNode::Separator => {
                while matches!(cleaned.last(), Some(TrayFlyoutNode::SectionHeader { .. })) {
                    cleaned.pop();
                }
                if cleaned.is_empty() || matches!(cleaned.last(), Some(TrayFlyoutNode::Separator)) {
                    continue;
                }
                cleaned.push(TrayFlyoutNode::Separator);
            }
            TrayFlyoutNode::SectionHeader { .. } => {
                while matches!(cleaned.last(), Some(TrayFlyoutNode::SectionHeader { .. })) {
                    cleaned.pop();
                }
                cleaned.push(node);
            }
            TrayFlyoutNode::Item { .. } | TrayFlyoutNode::Submenu { .. } => {
                cleaned.push(node);
            }
        }
    }
    while matches!(
        cleaned.last(),
        Some(TrayFlyoutNode::Separator | TrayFlyoutNode::SectionHeader { .. })
    ) {
        cleaned.pop();
    }
    *nodes = cleaned;
}

fn ascii_battery_text(battery: &openlogi_core::device::BatteryInfo) -> String {
    let text = battery_text(battery);
    if text.is_ascii() {
        text
    } else {
        "-".to_owned()
    }
}

fn format_connection_kind(kind: ConnectionKind) -> String {
    match kind {
        ConnectionKind::BoltReceiver => t!("device.bolt_receiver"),
        ConnectionKind::UnifyingReceiver => t!("device.unifying_receiver"),
        ConnectionKind::NanoReceiver => t!("device.nano_receiver"),
        ConnectionKind::LightspeedReceiver => t!("device.lightspeed_receiver"),
        ConnectionKind::BluetoothDirect => t!("device.bluetooth"),
        ConnectionKind::Wired => t!("device.usb"),
        ConnectionKind::Unknown => t!("device.direct_connection"),
    }
    .into_owned()
}

fn format_connection(link: Link) -> String {
    let kind = format_connection_kind(link.kind);
    match link.slot {
        Some(slot) => {
            let slot_text = t!("device.receiver_slot_number", number => slot);
            format!("{kind} - {slot_text}")
        }
        None => kind,
    }
}

fn resolve_dark_mode(appearance: Appearance) -> bool {
    match appearance {
        Appearance::Dark => true,
        Appearance::Light => false,
        Appearance::System => !apps_use_light_theme(),
    }
}

fn apps_use_light_theme() -> bool {
    use winreg::RegKey;
    use winreg::enums::HKEY_CURRENT_USER;
    RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize")
        .and_then(|k| k.get_value::<u32, _>("AppsUseLightTheme"))
        .is_ok_and(|v| v == 1)
}

/// Create the hidden window, optionally install the icon, and pump messages for
/// the agent's lifetime.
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
        TRAY_HWND.store(hwnd as isize, Ordering::Release);
        TASKBAR_CREATED.store(
            RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()),
            Ordering::Relaxed,
        );
        if TRAY_VISIBLE.load(Ordering::Acquire) {
            if add_tray_icon(hwnd) {
                info!("tray icon installed");
            } else {
                warn!("Shell_NotifyIconW(NIM_ADD) failed - no tray icon");
            }
        } else {
            info!("tray icon hidden by preference - message window ready for live toggle");
        }

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&raw mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&raw const msg);
            DispatchMessageW(&raw const msg);
        }
        TRAY_HWND.store(0, Ordering::Release);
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
                // SAFETY: win32 dispatches this callback on the tray thread.
                WM_LBUTTONUP => unsafe { handle_left_click(hwnd) },
                // SAFETY: win32 dispatches this callback on the tray thread.
                WM_RBUTTONUP | WM_CONTEXTMENU => unsafe { show_menu(hwnd) },
                _ => {}
            }
            0
        }
        WM_SET_VISIBLE => {
            if TRAY_VISIBLE.load(Ordering::Acquire) {
                let mut shell = Shell { hwnd };
                match shell.readd() {
                    Readd::StillPresent => debug!("tray icon already visible"),
                    Readd::Restored => info!("tray icon shown live"),
                    Readd::Lost => warn!("Shell_NotifyIconW(NIM_ADD) failed on live show"),
                }
            } else {
                // SAFETY: `hwnd` is live on the owning tray thread.
                unsafe { remove_tray_icon(hwnd) };
                info!("tray icon hidden live");
            }
            0
        }
        WM_QUIT_SUITE => {
            quit(hwnd);
            0
        }
        WM_UPDATE_TOOLTIP => {
            if TRAY_VISIBLE.load(Ordering::Acquire) {
                // SAFETY: `hwnd` is live on the owning tray thread.
                unsafe {
                    update_tray_tooltip_only(hwnd);
                }
            }
            0
        }
        WM_CLOSE => {
            quit_agent_only(hwnd);
            0
        }
        WM_UPDATE_ICON | WM_SETTINGCHANGE => {
            if TRAY_VISIBLE.load(Ordering::Acquire) {
                // SAFETY: `hwnd` is live on the owning tray thread.
                unsafe {
                    update_tray_icon(hwnd);
                }
            }
            0
        }
        m if m != 0 && m == TASKBAR_CREATED.load(Ordering::Relaxed) => {
            if TRAY_VISIBLE.load(Ordering::Acquire) {
                let mut shell = Shell { hwnd };
                match shell.readd() {
                    Readd::StillPresent => debug!("TaskbarCreated, tray icon still present"),
                    Readd::Restored => info!("tray icon re-added after TaskbarCreated"),
                    Readd::Lost => {
                        warn!(
                            "Shell_NotifyIconW(NIM_ADD) failed after TaskbarCreated - no tray icon"
                        );
                    }
                }
            }
            0
        }
        // SAFETY: forwarding unhandled message unchanged to default window procedure.
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

unsafe fn handle_left_click(hwnd: HWND) {
    match current_config().app_settings.tray_menu.left_click {
        TrayLeftClickAction::ShowApp => open_gui_command(&DeeplinkCommand::Show),
        // SAFETY: called on the owning tray thread with live `hwnd`.
        TrayLeftClickAction::OpenTrayMenu => unsafe { show_menu(hwnd) },
        TrayLeftClickAction::ToggleSmoothScrolling => {
            execute_tray_action_headless(TrayAction::ToggleSmoothScroll);
        }
        TrayLeftClickAction::ShowActionsRing => {
            execute_tray_action_headless(TrayAction::ShowActionsRing);
        }
        TrayLeftClickAction::OpenSettings => open_gui_command(&DeeplinkCommand::OpenSettings),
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
        unsafe { update_tray_icon(self.hwnd) }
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
    let tip_text = current_tooltip_text();
    let tip = fit_notify_tip_utf16(&tip_text);
    nid.szTip[..tip.len()].copy_from_slice(&tip);
    *last_tooltip_store()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = tip_text;
    nid
}

unsafe fn update_tray_tooltip_only(hwnd: HWND) -> bool {
    let nid = notify_data(hwnd);
    // SAFETY: `nid` carries `NIF_TIP` only and outlives `Shell_NotifyIconW`.
    unsafe { Shell_NotifyIconW(NIM_MODIFY, &raw const nid) != 0 }
}

unsafe fn add_tray_icon(hwnd: HWND) -> bool {
    let mut nid = notify_data(hwnd);
    nid.uFlags |= NIF_MESSAGE | NIF_ICON;
    nid.uCallbackMessage = WM_TRAY;
    // SAFETY: `tray_icon` creates or loads a valid HICON; `Shell_NotifyIconW`
    // copies the icon synchronously, after which any owned HICON is destroyed.
    unsafe {
        let (icon, owned_icon) = tray_icon();
        nid.hIcon = icon;
        let added = Shell_NotifyIconW(NIM_ADD, &raw const nid) != 0;
        if owned_icon {
            DestroyIcon(icon);
        }
        added
    }
}

unsafe fn update_tray_icon(hwnd: HWND) -> bool {
    let mut nid = notify_data(hwnd);
    nid.uFlags |= NIF_ICON;
    // SAFETY: `tray_icon` creates or loads a valid HICON; `Shell_NotifyIconW`
    // copies the icon synchronously, after which any owned HICON is destroyed.
    unsafe {
        let (icon, owned_icon) = tray_icon();
        nid.hIcon = icon;
        let updated = Shell_NotifyIconW(NIM_MODIFY, &raw const nid) != 0;
        if owned_icon {
            DestroyIcon(icon);
        }
        updated
    }
}

unsafe fn remove_tray_icon(hwnd: HWND) {
    let nid = notify_data(hwnd);
    // SAFETY: `nid` is initialized and outlives the call.
    unsafe {
        Shell_NotifyIconW(NIM_DELETE, &raw const nid);
    }
}

unsafe fn tray_icon() -> (HICON, bool) {
    let show_badge = desired_update_badge();
    TRAY_BADGE_RENDERED.store(show_badge, Ordering::Release);
    // SAFETY: delegates to `tray_icon_for_state` which produces a valid HICON.
    unsafe { tray_icon_for_state(taskbar_is_light(), show_badge) }
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "the PNG is embedded at build time and is a few kilobytes"
)]
unsafe fn tray_icon_for_state(light_taskbar: bool, show_badge: bool) -> (HICON, bool) {
    const BLACK: &[u8] = include_bytes!("../assets/tray-icon@2x.png");
    const WHITE: &[u8] = include_bytes!("../assets/tray-icon-white@2x.png");
    let png: &[u8] = if light_taskbar { BLACK } else { WHITE };
    // SAFETY: buffer is a valid embedded PNG; Win32 copies it into a fresh HICON.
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
        // SAFETY: loading a shared stock system icon (must not be destroyed).
        return (
            unsafe { LoadIconW(std::ptr::null_mut(), IDI_APPLICATION) },
            false,
        );
    }
    if !show_badge {
        return (icon, true);
    }
    // SAFETY: `icon` is a valid owned HICON returned by `CreateIconFromResourceEx`.
    if let Some(badged) = unsafe { overlay_update_badge_on_icon(icon, light_taskbar) } {
        // SAFETY: `badged` is an independent HICON; release the base HICON now.
        unsafe {
            DestroyIcon(icon);
        }
        (badged, true)
    } else {
        (icon, true)
    }
}

unsafe fn overlay_update_badge_on_icon(base_icon: HICON, light_taskbar: bool) -> Option<HICON> {
    // SAFETY: `base_icon` is a valid HICON owned by the caller.
    let (mut pixels, width, height) = unsafe { read_icon_top_down_bgra(base_icon)? };
    #[expect(
        clippy::cast_sign_loss,
        reason = "read_icon_top_down_bgra validates strictly positive 1..=256 dimensions"
    )]
    paint_update_badge_bgra(&mut pixels, width as u32, height as u32, light_taskbar);
    // SAFETY: `pixels` holds `width * height * 4` top-down BGRA bytes.
    unsafe { create_icon_from_top_down_bgra(&pixels, width, height) }
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    reason = "embedded tray icon dimensions and Win32 BITMAP struct size fit within i32/u32"
)]
unsafe fn read_icon_top_down_bgra(base_icon: HICON) -> Option<(Vec<u8>, i32, i32)> {
    let mut icon_info = ICONINFO {
        fIcon: 0,
        xHotspot: 0,
        yHotspot: 0,
        hbmMask: std::ptr::null_mut(),
        hbmColor: std::ptr::null_mut(),
    };
    // SAFETY: `base_icon` is valid; `GetIconInfo` allocates fresh `hbmMask` and `hbmColor` copies.
    if unsafe { GetIconInfo(base_icon, &raw mut icon_info) } == 0 {
        return None;
    }
    let cleanup_info_bitmaps = |info: &ICONINFO| {
        // SAFETY: `GetIconInfo` transfers ownership of any non-null bitmap handles to the caller.
        unsafe {
            if !info.hbmColor.is_null() {
                DeleteObject(info.hbmColor);
            }
            if !info.hbmMask.is_null() {
                DeleteObject(info.hbmMask);
            }
        }
    };
    if icon_info.hbmColor.is_null() {
        cleanup_info_bitmaps(&icon_info);
        return None;
    }

    let mut bm = BITMAP {
        bmType: 0,
        bmWidth: 0,
        bmHeight: 0,
        bmWidthBytes: 0,
        bmPlanes: 0,
        bmBitsPixel: 0,
        bmBits: std::ptr::null_mut(),
    };
    // SAFETY: `icon_info.hbmColor` is a valid GDI bitmap handle.
    let got_obj = unsafe {
        GetObjectW(
            icon_info.hbmColor,
            std::mem::size_of::<BITMAP>() as i32,
            (&raw mut bm).cast(),
        )
    };
    if got_obj == 0 || bm.bmWidth <= 0 || bm.bmHeight <= 0 || bm.bmWidth > 256 || bm.bmHeight > 256
    {
        cleanup_info_bitmaps(&icon_info);
        return None;
    }

    let width = bm.bmWidth as u32;
    let height = bm.bmHeight as u32;
    let mut bmi = top_down_bgra_bmi(bm.bmWidth, bm.bmHeight);
    let mut pixels = vec![0_u8; (width * height * 4) as usize];
    // SAFETY: `GetDC(null)` borrows the screen DC and is paired with `ReleaseDC` below.
    let hdc = unsafe { GetDC(std::ptr::null_mut()) };
    if hdc.is_null() {
        cleanup_info_bitmaps(&icon_info);
        return None;
    }
    // SAFETY: `pixels` holds `width * height * 4` bytes matching `bmi`'s 32-bpp top-down layout.
    let lines = unsafe {
        GetDIBits(
            hdc,
            icon_info.hbmColor,
            0,
            height,
            pixels.as_mut_ptr().cast(),
            &raw mut bmi,
            DIB_RGB_COLORS,
        )
    };
    cleanup_info_bitmaps(&icon_info);
    // SAFETY: `hdc` was obtained from `GetDC(null)`.
    unsafe {
        ReleaseDC(std::ptr::null_mut(), hdc);
    }
    (lines != 0).then_some((pixels, bm.bmWidth, bm.bmHeight))
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "validated 1..=256 px dimensions"
)]
fn top_down_bgra_bmi(width: i32, height: i32) -> BITMAPINFO {
    BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            // Negative height selects top-down row order (`y = 0` is the top edge).
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            biSizeImage: (width as u32) * (height as u32) * 4,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        },
        bmiColors: [windows_sys::Win32::Graphics::Gdi::RGBQUAD {
            rgbBlue: 0,
            rgbGreen: 0,
            rgbRed: 0,
            rgbReserved: 0,
        }],
    }
}

#[expect(
    clippy::cast_sign_loss,
    reason = "validated 1..=256 px positive dimensions"
)]
unsafe fn create_icon_from_top_down_bgra(
    pixels: &[u8],
    width: i32,
    height: i32,
) -> Option<HICON> {
    let bmi = top_down_bgra_bmi(width, height);
    // SAFETY: `GetDC(null)` borrows the screen DC and is paired with `ReleaseDC` below.
    let hdc = unsafe { GetDC(std::ptr::null_mut()) };
    if hdc.is_null() {
        return None;
    }
    let mut dib_bits: *mut core::ffi::c_void = std::ptr::null_mut();
    // SAFETY: `CreateDIBSection` allocates a 32-bpp top-down bitmap whose pixel buffer is `dib_bits`.
    let hbm_color = unsafe {
        CreateDIBSection(
            hdc,
            &raw const bmi,
            DIB_RGB_COLORS,
            &raw mut dib_bits,
            std::ptr::null_mut(),
            0,
        )
    };
    // SAFETY: `hdc` is no longer needed once `CreateDIBSection` returns.
    unsafe {
        ReleaseDC(std::ptr::null_mut(), hdc);
    }
    if hbm_color.is_null() || dib_bits.is_null() {
        if !hbm_color.is_null() {
            // SAFETY: freeing owned `HBITMAP`.
            unsafe {
                DeleteObject(hbm_color);
            }
        }
        return None;
    }

    // SAFETY: `dib_bits` points to `width * height * 4` writable bytes allocated by `CreateDIBSection`.
    unsafe {
        std::ptr::copy_nonoverlapping(pixels.as_ptr(), dib_bits.cast::<u8>(), pixels.len());
    }

    // 1-bpp AND mask aligned to 16-bit WORD rows, filled with 0 so Win32 composites
    // strictly from the 32-bit alpha channel.
    let mask_stride_bytes = (width as u32).div_ceil(16) * 2;
    let mask_zeros = vec![0_u8; (mask_stride_bytes * (height as u32)) as usize];
    // SAFETY: `mask_zeros` satisfies Win32 `CreateBitmap` WORD-aligned stride for `width x height`.
    let hbm_mask = unsafe { CreateBitmap(width, height, 1, 1, mask_zeros.as_ptr().cast()) };
    if hbm_mask.is_null() {
        // SAFETY: freeing owned `hbm_color`.
        unsafe {
            DeleteObject(hbm_color);
        }
        return None;
    }

    let new_info = ICONINFO {
        fIcon: 1,
        xHotspot: 0,
        yHotspot: 0,
        hbmMask: hbm_mask,
        hbmColor: hbm_color,
    };
    // SAFETY: `new_info` references two valid owned bitmaps; `CreateIconIndirect` copies them.
    let badged_icon = unsafe { CreateIconIndirect(&raw const new_info) };
    // SAFETY: `CreateIconIndirect` copied both bitmaps, so our temporary GDI handles must be deleted.
    unsafe {
        DeleteObject(hbm_color);
        DeleteObject(hbm_mask);
    }
    (!badged_icon.is_null()).then_some(badged_icon)
}

/// Composite an anti-aliased top-right green status dot with a transparent
/// cutout halo onto a top-down 32-bpp `BGRA` icon buffer.
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    reason = "subpixel circle rasterization over bounded 16..256 px icon coordinates"
)]
pub(crate) fn paint_update_badge_bgra(
    pixels: &mut [u8],
    width: u32,
    height: u32,
    light_taskbar: bool,
) {
    if width == 0 || height == 0 || pixels.len() < (width * height * 4) as usize {
        return;
    }
    let min_dim = width.min(height) as f32;
    let cx = (width as f32 * 0.75)
        .round()
        .clamp(0.0, (width - 1) as f32)
        + 0.5;
    let cy = (height as f32 * 0.22)
        .round()
        .clamp(0.0, (height - 1) as f32)
        + 0.5;
    let r_dot = (min_dim * 0.155).max(2.5);
    let r_halo = r_dot + (min_dim * 0.075).max(1.25);

    // Accessible Fluent 2 emerald green (`#107C41` > 4.3:1 on light taskbars,
    // `#2ECC71` on dark taskbars).
    let (dot_r, dot_g, dot_b): (f32, f32, f32) = if light_taskbar {
        (16.0, 124.0, 65.0)
    } else {
        (46.0, 204.0, 113.0)
    };

    let x_min = ((cx - r_halo - 1.5).floor().max(0.0)) as u32;
    let x_max = ((cx + r_halo + 1.5).ceil().min(width as f32)) as u32;
    let y_min = ((cy - r_halo - 1.5).floor().max(0.0)) as u32;
    let y_max = ((cy + r_halo + 1.5).ceil().min(height as f32)) as u32;

    for y in y_min..y_max {
        for x in x_min..x_max {
            let dx = (x as f32 + 0.5) - cx;
            let dy = (y as f32 + 0.5) - cy;
            let dist = dx.hypot(dy);
            if dist >= r_halo + 0.5 {
                continue;
            }

            let idx = ((y * width + x) * 4) as usize;
            let keep_base = (dist - (r_halo - 0.5)).clamp(0.0, 1.0);
            let base_b = f32::from(pixels[idx]);
            let base_g = f32::from(pixels[idx + 1]);
            let base_r = f32::from(pixels[idx + 2]);
            let base_a = (f32::from(pixels[idx + 3]) / 255.0) * keep_base;

            let dot_cov = (r_dot + 0.5 - dist).clamp(0.0, 1.0);
            let out_a = dot_cov + base_a * (1.0 - dot_cov);
            if out_a <= 1e-4 {
                pixels[idx] = 0;
                pixels[idx + 1] = 0;
                pixels[idx + 2] = 0;
                pixels[idx + 3] = 0;
            } else {
                let inv_a = 1.0 / out_a;
                let out_r = (dot_r * dot_cov + base_r * base_a * (1.0 - dot_cov)) * inv_a;
                let out_g = (dot_g * dot_cov + base_g * base_a * (1.0 - dot_cov)) * inv_a;
                let out_b = (dot_b * dot_cov + base_b * base_a * (1.0 - dot_cov)) * inv_a;
                pixels[idx] = out_b.round().clamp(0.0, 255.0) as u8;
                pixels[idx + 1] = out_g.round().clamp(0.0, 255.0) as u8;
                pixels[idx + 2] = out_r.round().clamp(0.0, 255.0) as u8;
                pixels[idx + 3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        }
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

/// Show the Fluent 2 tray flyout at the cursor (toggling closed if already
/// open), falling back to a classic Win32 `HMENU` if the overlay helper is
/// temporarily unavailable.
unsafe fn show_menu(hwnd: HWND) {
    // SAFETY: called on the tray thread with live `hwnd`.
    unsafe {
        open_flyout_or_fallback(Some(hwnd), true);
    }
}

/// Open a live preview of the configured Fluent 2 tray flyout at the cursor,
/// triggered from Settings -> Tray menu.
pub(crate) fn preview_flyout() {
    // SAFETY: `hwnd` is `None`, so only read-only `GetCursorPos` and
    // `AllowSetForegroundWindow` run before dispatching over IPC.
    unsafe {
        open_flyout_or_fallback(None, false);
    }
}

/// Execute an action chosen from an open Fluent 2 tray flyout session.
pub(crate) fn activate_flyout_action(session_id: u64, action_id: u32) {
    *last_flyout_dismiss_store()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    let action = {
        let mut guard = flyout_session_store()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match guard.as_ref() {
            Some((active_id, actions)) if *active_id == session_id => {
                let chosen = usize::try_from(action_id)
                    .ok()
                    .and_then(|idx| actions.get(idx))
                    .cloned();
                *guard = None;
                chosen
            }
            _ => None,
        }
    };
    if let Some(backend) = BACKEND.get() {
        backend.observable.tray_flyout().dismiss(Some(session_id));
    }
    if let Some(action) = action {
        execute_tray_action_headless(action);
    }
}

/// Dismiss an open Fluent 2 tray flyout session without executing any action.
pub(crate) fn dismiss_flyout(session_id: u64) {
    {
        let mut guard = flyout_session_store()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard
            .as_ref()
            .is_some_and(|(active_id, _)| *active_id == session_id)
        {
            *guard = None;
        }
    }
    *last_flyout_dismiss_store()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Instant::now());
    if let Some(backend) = BACKEND.get() {
        backend.observable.tray_flyout().dismiss(Some(session_id));
    }
}

unsafe fn open_flyout_or_fallback(hwnd: Option<HWND>, toggle_if_open: bool) {
    if toggle_if_open
        && let Some(backend) = BACKEND.get()
        && backend.observable.tray_flyout().has_observer()
    {
        let recently_dismissed = {
            let mut last = last_flyout_dismiss_store()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            take_recent_dismiss(&mut last, Instant::now())
        };
        if backend.observable.tray_flyout().is_open() || recently_dismissed {
            *last_flyout_dismiss_store()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
            backend.observable.tray_flyout().dismiss(None);
            *flyout_session_store()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
            return;
        }
    }

    let snapshot = BACKEND.get().map(|backend| backend.observable.snapshot());
    let config = current_config();
    if let (Some(backend), Some(snap)) = (BACKEND.get(), snapshot.as_ref()) {
        refresh_mic_mute_async(backend);
        let model = TrayMenu::new(snap, &config);
        refresh_devices(backend, &model.devices);
    }
    let memory = memory_snapshot();
    let (nodes, actions) = build_flyout_menu(snapshot.as_ref(), &config, &memory);

    let mut pt = POINT { x: 0, y: 0 };
    // SAFETY: `pt` is writable for the duration of `GetCursorPos`.
    unsafe {
        GetCursorPos(&raw mut pt);
        AllowSetForegroundWindow(ASFW_ANY);
    }

    if let Some(backend) = BACKEND.get()
        && backend.observable.tray_flyout().has_observer()
    {
        *last_flyout_dismiss_store()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        let session_id = NEXT_FLYOUT_SESSION.fetch_add(1, Ordering::Relaxed);
        *flyout_session_store()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some((session_id, actions));
        backend.observable.tray_flyout().show(TrayFlyoutInvocation {
            session_id,
            anchor_x: pt.x,
            anchor_y: pt.y,
            dark_mode: resolve_dark_mode(config.app_settings.appearance),
            nodes,
            language: config.app_settings.language.clone(),
        });
        return;
    }

    if let Some(hwnd) = hwnd {
        // SAFETY: fallback classic popup menu on the owning tray thread.
        unsafe {
            show_fallback_hmenu(hwnd, pt, &nodes, &actions);
        }
    }
}

#[expect(
    clippy::cast_sign_loss,
    reason = "TrackPopupMenu returns 0 or the positive command id assigned"
)]
unsafe fn show_fallback_hmenu(
    hwnd: HWND,
    pt: POINT,
    nodes: &[TrayFlyoutNode],
    actions: &[TrayAction],
) {
    // SAFETY: `CreatePopupMenu` and `DestroyMenu` bracket the menu lifetime;
    // attached submenus are recursively destroyed by `DestroyMenu(menu)`.
    unsafe {
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return;
        }
        append_flyout_nodes_to_hmenu(menu, nodes);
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
            execute_tray_action_on_thread(hwnd, action.clone());
        }
    }
}

unsafe fn append_flyout_nodes_to_hmenu(menu: HMENU, nodes: &[TrayFlyoutNode]) {
    for node in nodes {
        match node {
            TrayFlyoutNode::Separator => {
                // SAFETY: `menu` is a live `HMENU`.
                unsafe {
                    AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
                }
            }
            TrayFlyoutNode::SectionHeader { title } => {
                let label = wide(title);
                // SAFETY: `menu` is live and `label` is NUL-terminated UTF-16.
                unsafe {
                    AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, label.as_ptr());
                }
            }
            TrayFlyoutNode::Item {
                title,
                badge,
                checked,
                enabled,
                action_id,
                ..
            } => {
                let mut flags = MF_STRING;
                if *checked {
                    flags |= MF_CHECKED;
                }
                let id = if *enabled
                    && let Some(act_id) = action_id
                    && let Ok(offset) = usize::try_from(*act_id)
                {
                    ID_FIRST_ACTION + offset
                } else {
                    flags |= MF_GRAYED;
                    0
                };
                let text = match badge {
                    Some(badge) => format!("{title} ({badge})"),
                    None => title.clone(),
                };
                let label = wide(&text);
                // SAFETY: `menu` is live and `label` is NUL-terminated UTF-16.
                unsafe {
                    AppendMenuW(menu, flags, id, label.as_ptr());
                }
            }
            TrayFlyoutNode::Submenu {
                title,
                badge,
                items,
                ..
            } => {
                // SAFETY: `CreatePopupMenu` creates a fresh submenu transferred to `menu`
                // on `AppendMenuW(MF_POPUP)`, or destroyed immediately if `AppendMenuW` fails.
                unsafe {
                    let submenu = CreatePopupMenu();
                    if submenu.is_null() {
                        continue;
                    }
                    append_flyout_nodes_to_hmenu(submenu, items);
                    let text = match badge {
                        Some(badge) => format!("{title} ({badge})"),
                        None => title.clone(),
                    };
                    let label = wide(&text);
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

fn execute_tray_action_on_thread(hwnd: HWND, action: TrayAction) {
    if matches!(action, TrayAction::Quit) {
        quit(hwnd);
    } else {
        execute_tray_action_headless(action);
    }
}

fn execute_tray_action_headless(action: TrayAction) {
    match action {
        TrayAction::OpenGui(command) => open_gui_command(&command),
        TrayAction::DeviceChange(device, change) => dispatch_device_change(device, change),
        TrayAction::ToggleSmoothScroll => {
            if let Some(backend) = BACKEND.get() {
                if backend
                    .trigger_tx
                    .send(ActionRequest::ToggleSmoothScroll)
                    .is_err()
                {
                    warn!("tray smooth-scroll toggle ignored - lifecycle channel closed");
                }
            } else {
                warn!("tray smooth-scroll toggle ignored - backend not armed yet");
            }
        }
        TrayAction::ToggleMomentumScroll => dispatch_momentum_toggle(),
        TrayAction::ShowActionsRing => {
            if let Some(backend) = BACKEND.get() {
                let server = backend.server.clone();
                backend.runtime.spawn(async move {
                    let _ = server.open_action_ring_direct(None).await;
                });
            } else {
                warn!("tray Show Actions Ring ignored - backend not armed yet");
            }
        }
        TrayAction::DispatchAction(act) => {
            if let Some(backend) = BACKEND.get() {
                backend.dispatcher.dispatch(&act, None);
            } else {
                warn!("tray action dispatch ignored - backend not armed yet");
            }
        }
        TrayAction::WakeFlowPeer(peer) => {
            if let Some(backend) = BACKEND.get() {
                let server = backend.server.clone();
                backend.runtime.spawn(async move {
                    match server.shared.flow.wake_peer(peer.clone()).await {
                        Ok(sent) => info!(%peer, sent, "tray sent Wake-on-LAN magic packets"),
                        Err(error) => warn!(%peer, %error, "tray Wake-on-LAN request failed"),
                    }
                });
            }
        }
        TrayAction::OpenFlowReceiveFolder => {
            let custom = current_config().flow.receive_directory.clone();
            let open_dir = move || {
                if let Ok(dir) = openlogi_core::paths::resolve_flow_receive_dir(custom.as_deref()) {
                    let _ = std::fs::create_dir_all(&dir);
                    if let Err(error) = opener::open(&dir) {
                        warn!(path = %dir.display(), %error, "tray could not open Flow receive folder");
                    }
                }
            };
            if let Some(backend) = BACKEND.get() {
                backend.runtime.spawn_blocking(open_dir);
            } else {
                open_dir();
            }
        }
        TrayAction::ReloadConfig => dispatch_reload_config(),
        TrayAction::RunCustomCommand(target) => dispatch_custom_command(target),
        TrayAction::ResumeFromPanic => {
            if let Some(backend) = BACKEND.get() {
                let server = backend.server.clone();
                backend.runtime.spawn(async move {
                    server.exit_panic_safe_mode().await;
                });
            }
        }
        TrayAction::Quit => {
            let raw = TRAY_HWND.load(Ordering::Acquire);
            if raw != 0 {
                // SAFETY: `raw` is the live hidden tray HWND owned by the tray thread.
                unsafe {
                    PostMessageW(raw as HWND, WM_QUIT_SUITE, 0, 0);
                }
            } else {
                terminate_gui_processes();
                crate::overlay::evict_on_quit();
                shutdown::request_tray_quit(None, 0);
            }
        }
    }
}

fn dispatch_momentum_toggle() {
    let Some(backend) = BACKEND.get() else {
        warn!("tray momentum toggle ignored - backend not armed yet");
        return;
    };
    let server = backend.server.clone();
    backend.runtime.spawn(async move {
        let edit_result = tokio::task::spawn_blocking(move || -> Result<bool, String> {
            let path = openlogi_core::paths::config_path().map_err(|e| e.to_string())?;
            let mut edit = ConfigEdit::load(&path).map_err(|e| e.to_string())?;
            let enabled = !edit.config().app_settings.momentum_scrolling.enabled;
            edit.config_mut().app_settings.momentum_scrolling.enabled = enabled;
            edit.commit().map_err(|e| e.to_string())?;
            Ok(enabled)
        })
        .await;
        match edit_result {
            Ok(Ok(enabled)) => {
                if let Err(error) = ConfigReload::reload_config_file(&server).await {
                    warn!(
                        error = %error.message,
                        "tray momentum toggle saved, but reload failed"
                    );
                } else {
                    info!(enabled, "tray toggled momentum scrolling");
                }
            }
            Ok(Err(error)) => warn!(%error, "tray momentum toggle failed to save"),
            Err(error) => warn!(%error, "tray momentum toggle task panicked"),
        }
    });
}

fn dispatch_reload_config() {
    let Some(backend) = BACKEND.get() else {
        warn!("tray reload config ignored - backend not armed yet");
        return;
    };
    let server = backend.server.clone();
    backend.runtime.spawn(async move {
        if let Err(error) = ConfigReload::reload_config_file(&server).await {
            warn!(error = %error.message, "tray config reload failed");
        } else {
            info!("tray reloaded config.toml");
        }
    });
}

fn dispatch_custom_command(target: String) {
    let run = move || {
        let trimmed = target.trim();
        if trimmed.is_empty() {
            return;
        }
        if opener::open(trimmed).is_ok() {
            info!(target = trimmed, "tray opened custom target");
            return;
        }
        let launched = if Path::new(trimmed).exists() {
            std::process::Command::new(trimmed).spawn()
        } else if let Some((prog, args)) = split_command_line(trimmed) {
            std::process::Command::new(prog).args(args).spawn()
        } else {
            return;
        };
        match launched {
            Ok(_) => info!(target = trimmed, "tray launched custom command"),
            Err(error) => warn!(target = trimmed, %error, "tray could not launch custom command"),
        }
    };
    if let Some(backend) = BACKEND.get() {
        backend.runtime.spawn_blocking(run);
    } else {
        run();
    }
}

fn split_command_line(trimmed: &str) -> Option<(&str, Vec<String>)> {
    let trimmed = trimmed.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(after_open) = trimmed.strip_prefix('"') {
        if let Some(end_quote) = after_open.find('"') {
            let prog = after_open[..end_quote].trim();
            if prog.is_empty() {
                return None;
            }
            let rest = after_open[end_quote + 1..].trim_start();
            return Some((prog, parse_command_args(rest)));
        }
        let prog = after_open.trim();
        return (!prog.is_empty()).then_some((prog, Vec::new()));
    }
    match trimmed.find(char::is_whitespace) {
        Some(ws_idx) => {
            let prog = &trimmed[..ws_idx];
            let rest = trimmed[ws_idx..].trim_start();
            Some((prog, parse_command_args(rest)))
        }
        None => Some((trimmed, Vec::new())),
    }
}

fn parse_command_args(rest: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut has_token = false;
    for ch in rest.chars() {
        if ch == '"' {
            in_quotes = !in_quotes;
            has_token = true;
        } else if ch.is_whitespace() && !in_quotes {
            if has_token {
                args.push(std::mem::take(&mut current));
                has_token = false;
            }
        } else {
            current.push(ch);
            has_token = true;
        }
    }
    if has_token {
        args.push(current);
    }
    args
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
            {
                let mut guard = memory_store()
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                guard
                    .entry(device)
                    .or_default()
                    .finish_reading(reads, fresh);
            }
            request_tooltip_refresh();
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
    let trigger_tx = backend.trigger_tx.clone();
    backend.runtime.spawn(async move {
        let outcome = apply_device_change(&server, &device, change).await;
        match &outcome {
            Ok(Some(Change::Dpi(dpi))) => {
                let _ = trigger_tx.send(ActionRequest::DpiChanged {
                    route: device.route.clone(),
                    dpi: dpi.into_inner(),
                });
            }
            Ok(Some(Change::Wheel(status))) => {
                let _ = trigger_tx.send(ActionRequest::SmartShiftToggled {
                    route: device.route.clone(),
                    ratchet: Some(status.mode == SmartShiftMode::Ratchet),
                });
            }
            _ => {}
        }
        {
            let mut guard = memory_store()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.entry(device).or_default().changed(outcome);
        }
        request_tooltip_refresh();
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

/// Open or focus the `FluentLogi` settings window (`Action::OpenFluentLogi`).
pub(crate) fn open_fluentlogi() {
    open_gui_command(&DeeplinkCommand::Show);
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
        // When the user clicks the tray icon again right after launching
        // `FluentLogi.exe` (~20-150 ms startup window), the process already
        // exists in `sysinfo` before GPUI finishes `CreateWindowExW`. Retry
        // briefly off the tray message-pump thread so the window focuses as
        // soon as it becomes visible without stalling tray responsiveness.
        std::thread::spawn(move || {
            for _ in 0..10 {
                std::thread::sleep(Duration::from_millis(45));
                if focus_window_of(&pids) {
                    return;
                }
            }
            debug!("GUI process is running without a visible top-level window yet");
        });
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
        EnumWindows(Some(enum_proc), (&raw mut search) as LPARAM);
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

fn terminate_gui_processes() {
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
}

fn quit(hwnd: HWND) {
    terminate_gui_processes();
    quit_agent_only(hwnd);
}

/// Remove the tray icon, evict the overlay, and request a graceful agent
/// shutdown without terminating any running GUI instance.
fn quit_agent_only(hwnd: HWND) {
    // SAFETY: removing the icon this thread added.
    unsafe {
        remove_tray_icon(hwnd);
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

    use openlogi_core::app::ForegroundApp;
    use openlogi_core::binding::Action;
    use openlogi_core::brand::DeeplinkCommand;
    use openlogi_core::config::{
        Config, ConfigRevision, SMARTSHIFT_AUTO_DISENGAGE_DEFAULT, SmoothWheelPolicy,
        TrayMenuEntry, TrayMenuItemKind, TrayTooltipEntry, TrayTooltipItemKind,
    };
    use openlogi_core::device::{
        BatteryInfo, BatteryLevel, BatteryStatus, Capabilities, DeviceInventory, DeviceKind,
        DeviceModelInfo, DeviceTransports, PairedDevice, ReceiverInfo,
    };
    use openlogi_core::hid::{Dpi, SmartShiftAutoDisengage, SmartShiftMode, SmartShiftStatus};
    use openlogi_ipc::{
        AgentSnapshot, AgentStatus, FlowStatus, ForegroundApps, InventoryHealth, SecureInput,
        TrayFlyoutIcon, TrayFlyoutNode, VirtualKeyboardStatus,
    };

    use super::{
        FLYOUT_TOGGLE_DEBOUNCE, NotifyArea, Readd, TrayAction, build_flyout_menu,
        build_tooltip_text, fit_notify_tip_utf16, is_gui_process_name, normalize_separators,
        split_command_line, take_recent_dismiss,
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
                protocol_version: 49,
                agent_version: "0.5.0".to_owned(),
                input_monitoring_granted: true,
                hid_open_failures: false,
                secure_input: SecureInput::Off,
                virtual_keyboard: VirtualKeyboardStatus::Active,
                panic_safe_mode: false,
                available_update: None,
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
                divertable_cids: Vec::new(),
                settings_revision: 0,
                hidpp10: false,
                physical_layout: None,
            }],
        });
        snapshot
    }

    #[test]
    fn default_flyout_builds_connected_device_submenu_with_dpi_and_wheel_choices() {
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

        let (nodes, actions) = build_flyout_menu(Some(&snapshot), &config, &memory);
        let TrayFlyoutNode::Submenu {
            title,
            badge,
            icon,
            items,
            ..
        } = &nodes[0]
        else {
            panic!("expected connected mouse submenu first, got {nodes:?}");
        };
        assert_eq!(title, "MX Master 3S");
        assert_eq!(*icon, Some(TrayFlyoutIcon::DeviceMouse));
        let badge_text = badge.as_deref().expect("device badge");
        assert!(badge_text.contains("85%"), "badge={badge_text}");
        assert!(badge_text.contains("Bolt receiver"), "badge={badge_text}");

        assert!(items.iter().any(|item| matches!(
            item,
            TrayFlyoutNode::Item {
                checked: true,
                action_id: Some(id),
                ..
            } if actions.get(*id as usize)
                == Some(&TrayAction::DeviceChange(routed.clone(), Change::Dpi(Dpi::new(1600))))
        )));

        assert!(items.iter().any(|item| matches!(
            item,
            TrayFlyoutNode::Item {
                title,
                checked: true,
                action_id: Some(id),
                ..
            } if title == "Free spin"
                && matches!(
                    actions.get(*id as usize),
                    Some(TrayAction::DeviceChange(_, Change::Wheel(status)))
                        if status.mode == SmartShiftMode::Free
                )
        )));
    }

    #[test]
    fn default_flyout_reflects_smooth_scroll_state_and_quit_action() {
        rust_i18n::set_locale("en");
        let snapshot = bolt_mouse_snapshot(true, None);
        let mut config = Config::default();

        let (nodes, actions) = build_flyout_menu(Some(&snapshot), &config, &HashMap::new());
        assert!(nodes.iter().any(|node| matches!(
            node,
            TrayFlyoutNode::Item {
                title,
                badge: Some(badge),
                checked: false,
                action_id: Some(id),
                ..
            } if title == "Smooth scrolling"
                && badge == "Off"
                && actions.get(*id as usize) == Some(&TrayAction::ToggleSmoothScroll)
        )));
        assert!(nodes.iter().any(|node| matches!(
            node,
            TrayFlyoutNode::Item {
                destructive: true,
                action_id: Some(id),
                ..
            } if actions.get(*id as usize) == Some(&TrayAction::Quit)
        )));

        config
            .app_settings
            .store_smooth_scroll_policy(SmoothWheelPolicy::selective_with_defaults());
        let (nodes_on, actions_on) = build_flyout_menu(Some(&snapshot), &config, &HashMap::new());
        assert!(nodes_on.iter().any(|node| matches!(
            node,
            TrayFlyoutNode::Item {
                title,
                badge: Some(badge),
                checked: true,
                action_id: Some(id),
                ..
            } if title == "Smooth scrolling"
                && badge == "On"
                && actions_on.get(*id as usize) == Some(&TrayAction::ToggleSmoothScroll)
        )));
    }

    #[test]
    fn custom_ordering_and_disabled_entries_are_respected() {
        rust_i18n::set_locale("en");
        let mut config = Config::default();
        config.app_settings.tray_menu.items = vec![
            TrayMenuEntry::new(TrayMenuItemKind::Separator),
            TrayMenuEntry::new(TrayMenuItemKind::SectionLabel {
                text: "Quick actions".to_owned(),
            }),
            TrayMenuEntry {
                enabled: false,
                item: TrayMenuItemKind::OpenSettings,
            },
            TrayMenuEntry::new(TrayMenuItemKind::CycleDpi),
            TrayMenuEntry::new(TrayMenuItemKind::Separator),
            TrayMenuEntry::new(TrayMenuItemKind::Separator),
            TrayMenuEntry::new(TrayMenuItemKind::OpenPopupsSettings),
            TrayMenuEntry::new(TrayMenuItemKind::Separator),
        ];

        let (nodes, actions) = build_flyout_menu(None, &config, &HashMap::new());
        assert_eq!(nodes.len(), 4);
        assert!(matches!(
            &nodes[0],
            TrayFlyoutNode::SectionHeader { title } if title == "Quick actions"
        ));
        assert!(matches!(
            &nodes[1],
            TrayFlyoutNode::Item { action_id: Some(id), .. }
                if actions.get(*id as usize)
                    == Some(&TrayAction::DispatchAction(Action::CycleDpiPresets))
        ));
        assert!(matches!(&nodes[2], TrayFlyoutNode::Separator));
        assert!(matches!(
            &nodes[3],
            TrayFlyoutNode::Item { action_id: Some(id), .. }
                if actions.get(*id as usize)
                    == Some(&TrayAction::OpenGui(DeeplinkCommand::OpenPopupsSettings))
        ));
    }

    #[test]
    fn separator_normalization_strips_leading_trailing_adjacent_and_orphaned_headers() {
        let item = |name: &str| TrayFlyoutNode::Item {
            title: name.to_owned(),
            subtitle: None,
            badge: None,
            icon: None,
            checked: false,
            enabled: true,
            destructive: false,
            action_id: Some(0),
        };
        let mut nodes = vec![
            TrayFlyoutNode::Separator,
            TrayFlyoutNode::Separator,
            TrayFlyoutNode::SectionHeader {
                title: "OrphanDevices".to_owned(),
            },
            TrayFlyoutNode::Separator,
            TrayFlyoutNode::SectionHeader {
                title: "OrphanBeforeHeader".to_owned(),
            },
            TrayFlyoutNode::SectionHeader {
                title: "QuickActions".to_owned(),
            },
            item("Smooth scrolling"),
            TrayFlyoutNode::Separator,
            TrayFlyoutNode::SectionHeader {
                title: "OrphanMiddle".to_owned(),
            },
            TrayFlyoutNode::Separator,
            item("Settings"),
            TrayFlyoutNode::Separator,
            TrayFlyoutNode::SectionHeader {
                title: "OrphanTrailing".to_owned(),
            },
        ];
        normalize_separators(&mut nodes);
        assert_eq!(nodes.len(), 4);
        assert!(matches!(
            &nodes[0],
            TrayFlyoutNode::SectionHeader { title } if title == "QuickActions"
        ));
        assert!(matches!(
            &nodes[1],
            TrayFlyoutNode::Item { title, .. } if title == "Smooth scrolling"
        ));
        assert!(matches!(&nodes[2], TrayFlyoutNode::Separator));
        assert!(matches!(
            &nodes[3],
            TrayFlyoutNode::Item { title, .. } if title == "Settings"
        ));
    }

    #[test]
    fn empty_or_all_orphaned_flyout_falls_back_to_show_app_item() {
        rust_i18n::set_locale("en");
        let snapshot = bolt_mouse_snapshot(false, None);
        let mut config = Config::default();
        config.app_settings.tray_menu.items = vec![
            TrayMenuEntry::new(TrayMenuItemKind::SectionLabel {
                text: "Devices".to_owned(),
            }),
            TrayMenuEntry::new(TrayMenuItemKind::ConnectedDevices),
            TrayMenuEntry::new(TrayMenuItemKind::Separator),
        ];

        let (nodes, actions) = build_flyout_menu(Some(&snapshot), &config, &HashMap::new());
        assert_eq!(nodes.len(), 1);
        assert!(matches!(
            &nodes[0],
            TrayFlyoutNode::Item {
                icon: Some(TrayFlyoutIcon::AppWindow),
                action_id: Some(id),
                ..
            } if actions.get(*id as usize) == Some(&TrayAction::OpenGui(DeeplinkCommand::Show))
        ));
    }

    #[test]
    fn split_command_line_handles_quoted_programs_and_arguments() {
        assert_eq!(split_command_line("   "), None);
        assert_eq!(split_command_line("\"\""), None);
        assert_eq!(
            split_command_line("notepad.exe"),
            Some(("notepad.exe", Vec::new()))
        );
        assert_eq!(
            split_command_line(
                r#""C:\Program Files\PowerShell\7\pwsh.exe" -NoLogo -Command "Get-Date""#
            ),
            Some((
                r"C:\Program Files\PowerShell\7\pwsh.exe",
                vec![
                    "-NoLogo".to_owned(),
                    "-Command".to_owned(),
                    "Get-Date".to_owned(),
                ],
            ))
        );
        assert_eq!(
            split_command_line(r#"wt.exe -p "Windows PowerShell" -d C:\Temp"#),
            Some((
                "wt.exe",
                vec![
                    "-p".to_owned(),
                    "Windows PowerShell".to_owned(),
                    "-d".to_owned(),
                    r"C:\Temp".to_owned(),
                ],
            ))
        );
    }

    #[test]
    fn recent_dismiss_debounce_consumes_once_within_window() {
        let t0 = std::time::Instant::now();
        let mut slot = Some(t0);
        assert!(take_recent_dismiss(
            &mut slot,
            t0 + std::time::Duration::from_millis(120)
        ));
        assert!(slot.is_none(), "debounce latch clears once consumed");
        assert!(!take_recent_dismiss(
            &mut slot,
            t0 + std::time::Duration::from_millis(150)
        ));

        let mut stale = Some(t0);
        assert!(!take_recent_dismiss(
            &mut stale,
            t0 + FLYOUT_TOGGLE_DEBOUNCE + std::time::Duration::from_millis(10)
        ));
    }

    #[test]
    fn default_and_custom_mouseover_tooltip_formats_connected_devices_battery_and_statuses() {
        rust_i18n::set_locale("en");
        let fg = ForegroundApp {
            id: "exe:code.exe".to_owned(),
            display_name: "VS Code".to_owned(),
        };
        let snapshot = bolt_mouse_snapshot(true, Some(fg));
        let mut config = Config::default();
        config
            .app_settings
            .store_smooth_scroll_policy(SmoothWheelPolicy::selective_with_defaults());

        let model = crate::tray_model::TrayMenu::new(&snapshot, &config);
        let routed = model.devices[0].routed().expect("routed mouse");
        let mut memory = HashMap::new();
        let mut dev_mem = DeviceMemory::default();
        dev_mem.reading = Reading {
            dpi: Read::Value(Dpi::new(8000)),
            wheel: Read::Value(SmartShiftStatus {
                mode: SmartShiftMode::Ratchet,
                auto_disengage: SmartShiftAutoDisengage::Threshold(
                    SMARTSHIFT_AUTO_DISENGAGE_DEFAULT,
                ),
                tunable_torque: None,
            }),
            ..Reading::default()
        };
        memory.insert(routed, dev_mem);

        let default_tip = build_tooltip_text(Some(&snapshot), &config, &memory, Some(true));
        assert_eq!(
            default_tip,
            "FluentLogi\nMX Master 3S: 85%, Bolt, 8000 DPI\nSmooth scrolling: On"
        );

        config.app_settings.tray_menu.tooltip.show_wheel_mode = true;
        config.app_settings.tray_menu.tooltip.items = vec![
            TrayTooltipEntry::new(TrayTooltipItemKind::ConnectedDevices),
            TrayTooltipEntry::new(TrayTooltipItemKind::BatterySummary),
            TrayTooltipEntry::new(TrayTooltipItemKind::ActiveAppProfile),
            TrayTooltipEntry::new(TrayTooltipItemKind::MicMuteStatus),
            TrayTooltipEntry::new(TrayTooltipItemKind::CustomText {
                text: "Desk Setup".to_owned(),
            }),
        ];
        let custom_tip = build_tooltip_text(Some(&snapshot), &config, &memory, Some(true));
        assert_eq!(
            custom_tip,
            "MX Master 3S: 85%, Bolt, 8000 DPI, SmartShift\nBattery: MX Master 3S 85%\nActive app profile: VS Code\nMicrophone mute: Muted\nDesk Setup"
        );
    }

    #[test]
    fn fit_notify_tip_utf16_bounds_length_to_128_wchars_with_nul_and_preserves_surrogates() {
        let short = fit_notify_tip_utf16("FluentLogi\nMX Master 3S: 85%");
        assert!(short.len() <= 128);
        assert_eq!(short.last(), Some(&0));

        // 150 ASCII characters exceed 127 UTF-16 units and must truncate cleanly with "...".
        let long_ascii = "A".repeat(150);
        let fitted = fit_notify_tip_utf16(&long_ascii);
        assert_eq!(fitted.len(), 128);
        assert_eq!(fitted[127], 0);
        let decoded = String::from_utf16(&fitted[..127]).expect("valid UTF-16");
        assert!(decoded.ends_with("..."));
        assert_eq!(decoded.len(), 127);

        // Multi-unit UTF-16 scalars (2 UTF-16 units each) must never split a surrogate pair.
        let non_bmp = "\u{1D538}".repeat(70);
        let fitted_non_bmp = fit_notify_tip_utf16(&non_bmp);
        assert!(fitted_non_bmp.len() <= 128);
        assert_eq!(fitted_non_bmp.last(), Some(&0));
        let decoded_non_bmp =
            String::from_utf16(&fitted_non_bmp[..fitted_non_bmp.len() - 1]).expect("valid UTF-16");
        assert!(decoded_non_bmp.ends_with("..."));
    }

    #[test]
    fn flow_status_tray_item_builds_submenu_with_toggle_switch_wol_and_folder() {
        use openlogi_core::config::{
            FlowConfig, FlowConfigParts, FlowPeer, FlowPeerName, FlowPublicKey,
        };
        use openlogi_ipc::{FlowLinkState, FlowPeerStatus, FlowStatus};

        rust_i18n::set_locale("en");
        let mut snapshot = bolt_mouse_snapshot(true, None);
        let work_name = FlowPeerName::new("Work PC").expect("valid peer name");
        let lab_name = FlowPeerName::new("Lab PC").expect("valid peer name");

        let mut work_status =
            FlowPeerStatus::dormant(work_name.clone(), FlowPublicKey::from_bytes([1; 32]), None);
        work_status.state = FlowLinkState::Connected;
        work_status.kvm_active = true;

        let mut lab_status = FlowPeerStatus::dormant(
            lab_name.clone(),
            FlowPublicKey::from_bytes([2; 32]),
            Some("AA:BB:CC:DD:EE:FF".to_owned()),
        );
        lab_status.state = FlowLinkState::Lost;

        snapshot.flow = FlowStatus {
            enabled: true,
            peers: vec![work_status, lab_status],
            pairing: None,
            active_transfer: None,
            local_displays: Vec::new(),
        };

        let mut config = Config::default();
        config.flow = FlowConfig::try_from(FlowConfigParts {
            enabled: true,
            wake_on_lan_enabled: true,
            peers: vec![
                FlowPeer {
                    name: work_name.clone(),
                    public_key: FlowPublicKey::from_bytes([1; 32]),
                    addresses: Vec::new(),
                    mac_address: None,
                },
                FlowPeer {
                    name: lab_name.clone(),
                    public_key: FlowPublicKey::from_bytes([2; 32]),
                    addresses: Vec::new(),
                    mac_address: Some("AA:BB:CC:DD:EE:FF".to_owned()),
                },
            ],
            ..FlowConfigParts::default()
        })
        .expect("valid flow config");
        config.app_settings.tray_menu.items =
            vec![TrayMenuEntry::new(TrayMenuItemKind::FlowStatus)];

        let (nodes, actions) = build_flyout_menu(Some(&snapshot), &config, &HashMap::new());
        assert_eq!(nodes.len(), 1);
        let TrayFlyoutNode::Submenu { items, badge, .. } = &nodes[0] else {
            panic!("expected FlowStatus to render as a Submenu");
        };
        assert_eq!(badge.as_deref(), Some("KVM -> Work PC"));
        assert!(actions.contains(&TrayAction::DispatchAction(Action::FlowToggle)));
        assert!(
            actions.contains(&TrayAction::DispatchAction(Action::FlowSwitchPeer(
                "Work PC".to_owned()
            )))
        );
        assert!(actions.contains(&TrayAction::WakeFlowPeer(lab_name)));
        assert!(actions.contains(&TrayAction::OpenFlowReceiveFolder));
        assert!(actions.contains(&TrayAction::OpenGui(DeeplinkCommand::OpenFlow)));
        assert!(items.len() >= 6);
    }

    #[test]
    fn update_badge_rasterizer_carves_transparent_halo_and_draws_green_dot() {
        // Fill a 32x32 opaque white icon buffer so any missing halo cutout is caught.
        let mut pixels = vec![255_u8; 32 * 32 * 4];
        super::paint_update_badge_bgra(&mut pixels, 32, 32, false);

        // Center of badge `(24, 7)` must be opaque `#2ECC71` (`B=113, G=204, R=46, A=255`).
        let center = (7 * 32 + 24) * 4;
        assert_eq!(
            &pixels[center..center + 4],
            &[113, 204, 46, 255],
            "top-right dot center must be crisp emerald green"
        );

        // Halo moat pixel `(18, 7)` (`dist = 6.0`, inside the `2.4 px` moat
        // between `r_dot = 4.96` and `r_halo = 7.36`) must be fully cleared.
        let halo = (7 * 32 + 18) * 4;
        assert!(
            pixels[halo + 3] < 64,
            "cutout halo ring must separate the green dot from white icon pixels (got alpha {})",
            pixels[halo + 3]
        );
        // Adjacent halo pixel `(17, 7)` (`dist = 7.0`) must also be mostly cleared
        // so >= 1.1 px of transparent moat survives 2x downsampling at 100% DPI.
        let outer_halo = (7 * 32 + 17) * 4;
        assert!(
            pixels[outer_halo + 3] < 96,
            "widened halo moat must clear at dist=7.0 (got alpha {})",
            pixels[outer_halo + 3]
        );

        // Bottom-left icon body `(6, 24)` must remain completely untouched.
        let body = (24 * 32 + 6) * 4;
        assert_eq!(&pixels[body..body + 4], &[255, 255, 255, 255]);

        // Light taskbar uses Fluent 2 `#107C41` (`B=65, G=124, R=16, A=255`).
        let mut light_pixels = vec![255_u8; 32 * 32 * 4];
        super::paint_update_badge_bgra(&mut light_pixels, 32, 32, true);
        assert_eq!(
            &light_pixels[center..center + 4],
            &[65, 124, 16, 255],
            "light taskbar dot must use high-contrast Fluent 2 #107C41"
        );
    }

    #[test]
    fn win32_tray_icon_for_state_builds_valid_badged_hicon() {
        // SAFETY: `tray_icon_for_state` creates an owned Win32 HICON from the embedded PNG.
        unsafe {
            let (icon, owned) = super::tray_icon_for_state(false, true);
            assert!(!icon.is_null(), "badged tray HICON must succeed");
            assert!(owned, "badged tray HICON must be owned");
            let mut info = super::ICONINFO {
                fIcon: 0,
                xHotspot: 0,
                yHotspot: 0,
                hbmMask: std::ptr::null_mut(),
                hbmColor: std::ptr::null_mut(),
            };
            assert_ne!(super::GetIconInfo(icon, &raw mut info), 0);
            assert!(!info.hbmColor.is_null());
            super::DeleteObject(info.hbmColor);
            if !info.hbmMask.is_null() {
                super::DeleteObject(info.hbmMask);
            }
            super::DestroyIcon(icon);
        }
    }

    #[test]
    fn tray_flyout_and_tooltip_surface_available_update_respecting_opt_in_toggles() {
        let mut snapshot = bolt_mouse_snapshot(true, None);
        let mut config = Config::default();

        // When no update is available, zero install-update items appear.
        let (_, actions_clean) = build_flyout_menu(Some(&snapshot), &config, &HashMap::new());
        assert!(!actions_clean.contains(&TrayAction::OpenGui(DeeplinkCommand::InstallUpdate)));

        // When an update is discovered, the contextual entry and tooltip line appear.
        snapshot.status.available_update = Some("0.16.0-beta.2".to_owned());
        let (nodes, actions) = build_flyout_menu(Some(&snapshot), &config, &HashMap::new());
        assert!(actions.contains(&TrayAction::OpenGui(DeeplinkCommand::InstallUpdate)));
        assert!(matches!(
            &nodes[0],
            TrayFlyoutNode::Item {
                badge: Some(_),
                icon: Some(TrayFlyoutIcon::UpdateAvailable),
                ..
            }
        ));

        let tip = build_tooltip_text(Some(&snapshot), &config, &HashMap::new(), None);
        assert!(tip.contains("0.16.0-beta.2"), "tooltip was: {tip}");

        // Turning off `show_tray_update_menu_item` hides the flyout action while keeping the badge.
        config.app_settings.show_tray_update_menu_item = false;
        let (_, actions_hidden) = build_flyout_menu(Some(&snapshot), &config, &HashMap::new());
        assert!(!actions_hidden.contains(&TrayAction::OpenGui(DeeplinkCommand::InstallUpdate)));
        assert!(super::should_show_update_badge(Some(&snapshot), &config));

        // Turning off `show_tray_update_badge` disables both the green dot and the tooltip line.
        config.app_settings.show_tray_update_badge = false;
        assert!(!super::should_show_update_badge(Some(&snapshot), &config));
        let tip_no_badge = build_tooltip_text(Some(&snapshot), &config, &HashMap::new(), None);
        assert!(!tip_no_badge.contains("0.16.0-beta.2"));
    }
}
