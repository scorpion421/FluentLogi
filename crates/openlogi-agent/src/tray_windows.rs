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
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use openlogi_agent_core::observable::ObservableState;
use openlogi_agent_core::orchestrator::{ConfigReload, SettingError, SharedHandles};
use openlogi_agent_core::runtime::{ActionDispatcher, ActionRequest};
use openlogi_core::binding::Action;
use openlogi_core::brand::{self, DeeplinkCommand};
use openlogi_core::config::{
    Appearance, Config, ConfigEdit, SMARTSHIFT_AUTO_DISENGAGE_DEFAULT, SmartShift, SmoothWheelMode,
    TrayLeftClickAction, TrayMenuItemKind,
};
use openlogi_core::device::DeviceKind;
use openlogi_core::diagnostics::ConnectionKind;
use openlogi_core::hid::{
    DeviceRoute, Dpi, SmartShiftAutoDisengage, SmartShiftMode, SmartShiftStatus, WriteError,
};
use openlogi_ipc::{AgentSnapshot, TrayFlyoutIcon, TrayFlyoutInvocation, TrayFlyoutNode};
use tracing::{debug, info, warn};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::HBRUSH;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
    Shell_NotifyIconW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, AppendMenuW, CW_USEDEFAULT, CreateIconFromResourceEx,
    CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyMenu, DispatchMessageW,
    EnumWindows, GetCursorPos, GetMessageW, GetWindowThreadProcessId, HICON, HMENU,
    IDI_APPLICATION, IsIconic, IsWindowVisible, LR_DEFAULTCOLOR, LoadIconW, MF_CHECKED, MF_GRAYED,
    MF_POPUP, MF_SEPARATOR, MF_STRING, MSG, PostMessageW, RegisterClassW, RegisterWindowMessageW,
    SW_RESTORE, SetForegroundWindow, ShowWindow, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON,
    TrackPopupMenu, TranslateMessage, WM_APP, WM_CLOSE, WM_CONTEXTMENU, WM_LBUTTONUP, WM_NULL,
    WM_RBUTTONUP, WM_SETTINGCHANGE, WNDCLASSW, WS_OVERLAPPED,
};

use crate::server::AgentServer;
use crate::shutdown::{self, ShutdownRequestSender};
use crate::tray_model::{
    Change, DeviceMemory, DeviceRow, DeviceState, Failure, Link, Read, Reading, Reads,
    RoutedDevice, TrayMenu, battery_text,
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
/// Monotonic session counter for Fluent 2 tray flyout invocations.
static NEXT_FLYOUT_SESSION: AtomicU64 = AtomicU64::new(1);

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
}

/// Connect the armed [`Backend`] so tray clicks build live device and quick
/// action menus against the running agent.
pub(crate) fn set_backend(backend: Backend) {
    let _ = BACKEND.set(backend);
    if let Some(backend) = BACKEND.get() {
        let snapshot = backend.observable.snapshot();
        let config = current_config();
        let tray = TrayMenu::new(&snapshot, &config);
        refresh_devices(backend, &tray.devices);
    }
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
    DispatchAction(Action),
    ReloadConfig,
    RunCustomCommand(String),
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
            let flow_on = snapshot.is_some_and(|snap| snap.flow.enabled);
            nodes.push(toggle_item(
                t!("tray.item_flow_status").into_owned(),
                TrayFlyoutIcon::Flow,
                flow_on,
                TrayAction::OpenGui(DeeplinkCommand::OpenFlow),
                actions,
            ));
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
        | TrayMenuItemKind::ReloadConfig => {}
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
        WM_CLOSE => {
            quit_agent_only(hwnd);
            0
        }
        WM_SETTINGCHANGE => {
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
    let tip = wide("FluentLogi");
    nid.szTip[..tip.len()].copy_from_slice(&tip);
    nid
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

#[expect(
    clippy::cast_possible_truncation,
    reason = "the PNG is embedded at build time and is a few kilobytes"
)]
unsafe fn tray_icon() -> (HICON, bool) {
    const BLACK: &[u8] = include_bytes!("../assets/tray-icon@2x.png");
    const WHITE: &[u8] = include_bytes!("../assets/tray-icon-white@2x.png");
    let png: &[u8] = if taskbar_is_light() { BLACK } else { WHITE };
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
        (
            unsafe { LoadIconW(std::ptr::null_mut(), IDI_APPLICATION) },
            false,
        )
    } else {
        (icon, true)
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
        TrayAction::DispatchAction(act) => {
            if let Some(backend) = BACKEND.get() {
                backend.dispatcher.dispatch(&act, None);
            } else {
                warn!("tray action dispatch ignored - backend not armed yet");
            }
        }
        TrayAction::ReloadConfig => dispatch_reload_config(),
        TrayAction::RunCustomCommand(target) => dispatch_custom_command(target),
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
        TrayMenuEntry, TrayMenuItemKind,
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
        is_gui_process_name, normalize_separators, split_command_line, take_recent_dismiss,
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
}
