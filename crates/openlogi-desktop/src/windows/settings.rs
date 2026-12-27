//! The Settings window - a standalone OS window (Cmd+, / menu bar / the right
//! panel's Configuration card) exposing the app-wide preferences in
//! [`openlogi_core::config::AppSettings`].
//!
//! Uses gpui-component's Settings widget so page navigation, search, and the
//! left sidebar share the same behaviour as the rest of that component set.

// Shared imports for the whole Settings module, re-exported so each page
// submodule can pull them in with `use super::{...}`. Traits are imported by name
// (not `as _`) so the re-export carries their methods to the submodules; the
// `.on_click` / track-focus methods need them on every platform.
pub(super) use std::rc::Rc;

pub(super) use gpui::{
    App, AppContext, Axis, ClipboardItem, Context, Entity, FocusHandle, Hsla, InteractiveElement,
    IntoElement, ParentElement, Render, SharedString, Size, StatefulInteractiveElement, Styled,
    Subscription, Window, div, img, prelude::FluentBuilder, px, rgb,
};
pub(super) use gpui_kit::component::{
    ActiveTheme, Disableable, Icon, IconName, IndexPath, Selectable, Sizable, TITLE_BAR_HEIGHT,
    Theme, ThemeColor, ThemeMode, ThemeRegistry,
    button::{Button, ButtonGroup, ButtonVariants},
    group_box::GroupBoxVariant,
    h_flex,
    input::{InputEvent, InputState},
    select::{SelectEvent, SelectItem, SelectState},
    slider::{Slider, SliderState},
    tag::Tag,
    theme::ThemeConfig,
    v_flex,
};
pub(super) use gpui_updater::{UpdateStatus, Updater};
pub(super) use openlogi_core::brand::{HELP_URL, RELEASES_URL, REPO_URL};
pub(super) use openlogi_core::config::{
    Appearance, AssetSourcePreference, BatteryAlertSettings, HudOverlaySettings, LogLevel,
    ThumbwheelSensitivity, UiScale, VerticalScrollSensitivity,
};

use crate::features::pointer::momentum::{MomentumPanel, MomentumScope};
use crate::features::pointer::smooth_policy::{SmoothPolicyEditor, SmoothPolicyScope};
use crate::features::profiles::ProfileIconCache;
pub(super) use crate::services::assets::sync::{AssetCommand, AssetControl};
pub(super) use crate::state::{AppState, RemovalOrigin, StateEvent};
use crate::ui::commit_slider::{CommitSlider, SliderRange};
pub(super) use crate::ui::theme::{self, Palette};
#[cfg(target_os = "macos")]
pub(super) use openlogi_permissions::Permission;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(super) use openlogi_permissions::PermissionStatus;

use crate::windows::{self, AuxWindow};

mod about;
mod appearance;
mod assets;
mod backup_migration;
mod developer;
// Event-tap enumeration is a macOS (`CGEventTap`) concept; the Diagnostics page
// that surfaces it is macOS-only.
#[cfg(target_os = "macos")]
mod diagnostics;
mod general;
mod hud_popups;
mod kit;
mod language;
// Windows needs no privacy grants - the WH_MOUSE_LL hook and raw HID access
// work without one - so there the page would render empty; register it only
// where it has content. `SettingsPage::index` tracks the shift.
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod permissions;
mod receivers;
#[cfg(any(target_os = "macos", target_os = "windows"))]
mod tray_menu;
#[cfg(any(target_os = "macos", target_os = "windows"))]
mod tray_tooltip;
mod updates;

pub(super) use kit::{SelectIndex, SettingField, SettingGroup, SettingItem, SettingPage, Settings};

/// Which sidebar page Settings opens to. Maps to the page order in
/// [`SettingsView::render`]; menu items and the `NavigationView` rail link here.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SettingsPage {
    #[default]
    General,
    Popups,
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    TrayMenu,
    /// Where Linux shows input-device access, which the agent needs to run.
    #[cfg(target_os = "linux")]
    Permissions,
    Receivers,
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "deep-link target for the Developer settings page")
    )]
    Developer,
    About,
}

impl SettingsPage {
    /// Sidebar index - must track the `.page(...)` order in `build_settings_shell`.
    fn index(self) -> usize {
        let tray_offset = usize::from(cfg!(any(target_os = "macos", target_os = "windows")));
        let permissions_offset = usize::from(cfg!(any(target_os = "macos", target_os = "linux")));
        let diagnostics_offset = usize::from(cfg!(target_os = "macos"));
        match self {
            Self::General => 0,
            Self::Popups => 1,
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            Self::TrayMenu => 2,
            #[cfg(target_os = "linux")]
            Self::Permissions => 2 + tray_offset,
            // Appearance and Assets sit between TrayMenu/Permissions and Receivers.
            Self::Receivers => 4 + tray_offset + permissions_offset,
            Self::Developer => 5 + tray_offset + permissions_offset + diagnostics_offset,
            Self::About => 6 + tray_offset + permissions_offset + diagnostics_offset,
        }
    }
}

/// Registered by [`crate::app::AppView`] so Settings navigation routes inline
/// into the primary `NavigationView` shell whenever the main window is alive,
/// while standalone `SettingsView` unit tests keep working without `AppView`.
#[derive(Clone)]
pub(crate) struct InlineSettingsHost {
    pub view: gpui::WeakEntity<crate::app::AppView>,
    pub window: gpui::AnyWindowHandle,
}

impl gpui::Global for InlineSettingsHost {}

/// Appearance-page theme-grid filter. View-local (not persisted) UI state.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum ThemeFilter {
    #[default]
    All,
    Light,
    Dark,
}

/// State of the optional Windows Task Scheduler elevated login task.
#[cfg(target_os = "windows")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ElevatedAutostartState {
    Disabled,
    Enabled,
    Updating { target: bool },
}

#[cfg(target_os = "windows")]
impl ElevatedAutostartState {
    pub(super) const fn is_enabled(self) -> bool {
        match self {
            Self::Enabled => true,
            Self::Disabled => false,
            Self::Updating { target } => target,
        }
    }

    pub(super) const fn is_busy(self) -> bool {
        matches!(self, Self::Updating { .. })
    }

    fn from_bool(enabled: bool) -> Self {
        if enabled {
            Self::Enabled
        } else {
            Self::Disabled
        }
    }
}

/// Which General-page section displays the latest inline profile `InfoBar`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ProfileBannerTarget {
    Templates,
    Io,
}

/// Non-blocking Fluent 2 inline confirmation or error shown after applying a
/// starter template or exporting/importing a profile bundle.
#[derive(Clone)]
pub(super) struct ProfileBanner {
    pub(super) target: ProfileBannerTarget,
    pub(super) title: SharedString,
    pub(super) message: SharedString,
}

/// Settings root view, rendered inline inside `AppView` (or standalone in tests).
#[expect(
    clippy::struct_excessive_bools,
    reason = "SettingsView holds independent UI toggle states across separate Settings pages"
)]
pub struct SettingsView {
    focus_handle: FocusHandle,
    inline: bool,
    nav_generation: usize,
    appearance_obs: Option<Subscription>,
    /// Refreshes host-owned snapshots when Settings becomes active again.
    _activation_obs: Subscription,
    _state_obs: Subscription,
    /// Refreshes installation metadata when the startup probe completes.
    _installation_obs: Subscription,
    /// Which themes the Appearance grid shows (All / Light / Dark).
    theme_filter: ThemeFilter,
    /// Free-text filter for the Appearance theme grid (search 50+ themes by name).
    theme_search: Entity<InputState>,
    /// Page selected when the window first opens. Consumed once by the Settings
    /// widget's keyed state, so it only steers a fresh open (an already-open
    /// window is just focused).
    initial_page: SettingsPage,
    language_select: Entity<SelectState<Vec<language::LanguageOption>>>,
    asset_source_select: Entity<SelectState<Vec<assets::AssetSourceOption>>>,
    log_level_select: Entity<SelectState<Vec<developer::LogLevelOption>>>,
    thumbwheel_sensitivity: CommitSlider<ThumbwheelSensitivity>,
    vertical_scroll_sensitivity: CommitSlider<VerticalScrollSensitivity>,
    /// Floating status popup opacity (`30..=100%`), edge distance (`16..=120 px`),
    /// indicator duration in tenths of a second (`5..=100` -> `0.5..=10.0 s`),
    /// and continuous `1 ms` custom duration input (`500..=10000 ms`).
    hud_opacity: CommitSlider<u8>,
    hud_margin: CommitSlider<u16>,
    hud_duration_tenths: CommitSlider<u8>,
    hud_duration_input: Entity<InputState>,
    battery_low_slider: CommitSlider<u8>,
    battery_critical_slider: CommitSlider<u8>,
    /// The General page's momentum-scrolling card: the app-wide default.
    momentum_panel: Entity<MomentumPanel>,
    /// The General page's selective per-application smooth-scrolling editor.
    smooth_policy_panel: Entity<SmoothPolicyEditor>,
    /// The General page's offline full-system backup and Logi Options+ importer.
    backup_migration_panel: Entity<backup_migration::SystemBackupMigrationEditor>,
    /// The Popups page's Advanced Mode custom popup rules editor.
    custom_popup_editor: Entity<hud_popups::CustomPopupRulesEditor>,
    /// The Tray menu page's interactive mouseover tooltip customizer.
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    tray_tooltip_editor: Entity<tray_tooltip::TrayTooltipEditor>,
    /// The Tray menu page's interactive structure editor and live preview.
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    tray_menu_editor: Entity<tray_menu::TrayMenuEditor>,
    /// File path for profile bundle export and import on the General page.
    profile_io_path: Entity<InputState>,
    /// Export bundle format on the General page (`false` = TOML, `true` = JSON).
    profile_io_json: bool,
    /// Whether profile bundle import overwrites colliding per-app profiles.
    profile_io_overwrite: bool,
    /// Latest inline confirmation or error for templates or profile export/import.
    profile_banner: Option<ProfileBanner>,
    /// Installed applications matched to starter templates by the latest scan.
    scanned_starter_apps: Option<Vec<openlogi_core::app_discovery::DetectedInstalledApp>>,
    /// Profile keys (`app_key`) checked in the Starter templates scanner panel.
    selected_starter_apps: std::collections::BTreeSet<String>,
    /// Target persistent device key against which `selected_starter_apps` was seeded.
    starter_target_device_key: Option<String>,
    /// Cached summary list of customized hardware packs under `data/custom_hardware`.
    developer_entries: Vec<crate::services::custom_hardware::CustomHardwareSummary>,
    /// Latest inline confirmation or error on the Developer settings page.
    developer_banner: Option<developer::DeveloperBanner>,
    /// Shared app-wide updater, surfaced on the Updates page. A launch-time
    /// check result is already visible when the window opens.
    updater: Entity<Updater>,
    #[expect(
        dead_code,
        reason = "held to re-render the Updates page on status change"
    )]
    updater_obs: Subscription,
    /// `true` for ~2s after a diagnostics copy, so the About button can flip its
    /// label to a confirmation.
    copied: bool,
    /// Bumped on each copy so a stale reset timer can't clear a newer confirmation.
    copied_gen: u64,
    /// Asset-cache size blurb, computed once when the window opens rather than
    /// re-walking the cache on every render. A snapshot - reopen to refresh
    /// after a Clear.
    asset_cache_desc: SharedString,
    /// Snapshot of the agent service's registration status, taken when the
    /// window opens, regains focus, and after every settings change (the status
    /// read is an XPC round-trip, so it must not run per frame). Drives the
    /// General page's "switched off in System Settings" notice while keeping
    /// the render path on this intentional cache.
    registration_status: crate::platform::registration::ServiceStatus,
    /// Snapshot of whether the Windows elevated `ONLOGON` scheduled task is
    /// registered; updated on open, window activation, and toggle completion so
    /// per-frame renders never shell out to `schtasks.exe`.
    #[cfg(target_os = "windows")]
    elevated_autostart: ElevatedAutostartState,
    /// The Permissions page's "Grant access…" run, which installs the udev
    /// rules through pkexec.
    #[cfg(target_os = "linux")]
    input_access_grant: permissions::InputAccessGrant,
    /// Drives the debug live event monitor: polls the agent on a timer while the
    /// Settings window is open. Dropping it with the view stops polling, which
    /// lets the agent's idle janitor turn monitoring back off.
    #[cfg(all(target_os = "macos", debug_assertions))]
    _monitor_task: gpui::Task<()>,
}

impl SettingsView {
    fn new(initial_page: SettingsPage, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::build(initial_page, false, ProfileIconCache::default(), window, cx)
    }

    /// Construct an inline `SettingsView` hosted inside [`crate::app::AppView`].
    pub(crate) fn new_inline(
        initial_page: SettingsPage,
        icons: ProfileIconCache,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::build(initial_page, true, icons, window, cx)
    }

    /// Switch the active Settings sidebar page dynamically when outer routing
    /// enters `Route::Settings { page }`.
    pub(crate) fn select_page(&mut self, page: SettingsPage, cx: &mut Context<Self>) {
        self.initial_page = page;
        self.nav_generation = self.nav_generation.wrapping_add(1);
        self.developer_entries = developer::load_entries();
        self.refresh_registration_status(cx);
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) const fn selected_page(&self) -> SettingsPage {
        self.initial_page
    }

    #[expect(
        clippy::too_many_lines,
        reason = "constructs all child settings editors, sliders, and global observers for SettingsView"
    )]
    fn build(
        initial_page: SettingsPage,
        inline: bool,
        icons: ProfileIconCache,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        if !inline {
            focus_handle.focus(window, cx);
        }
        // Reuse the app-wide shared updater installed at launch, so a launch-time
        // check result is already visible. Fall back to a fresh one if it somehow
        // wasn't installed.
        let updater = crate::platform::updater::shared(cx)
            .unwrap_or_else(|| crate::platform::updater::new_entity(cx));
        let updater_obs = cx.observe(&updater, |_, _, cx| cx.notify());
        let installation_obs =
            cx.observe_global::<crate::platform::installation::Installation>(|_, cx| cx.notify());
        let state_obs = Self::observe_state(window, cx);
        let activation_obs = Self::observe_registration_status(window, cx);

        let theme_search = Self::build_theme_search(window, cx);
        let language_select = Self::build_language_select(window, cx);
        let asset_source_select = Self::build_asset_source_select(window, cx);
        let log_level_select = Self::build_log_level_select(window, cx);

        let thumbwheel_sensitivity = Self::thumbwheel_sensitivity_slider(cx);
        let vertical_scroll_sensitivity = Self::vertical_scroll_sensitivity_slider(cx);
        let hud_opacity = Self::hud_opacity_slider(cx);
        let hud_margin = Self::hud_margin_slider(cx);
        let hud_duration_tenths = Self::hud_duration_slider(cx);
        let hud_duration_input = Self::build_hud_duration_input(window, cx);
        let battery_low_slider = Self::battery_low_slider(cx);
        let battery_critical_slider = Self::battery_critical_slider(cx);
        let momentum_panel = cx.new(|cx| MomentumPanel::new(MomentumScope::General, cx));
        let smooth_policy_panel =
            cx.new(|cx| SmoothPolicyEditor::new(SmoothPolicyScope::General, icons, window, cx));
        let backup_migration_panel =
            cx.new(|cx| backup_migration::SystemBackupMigrationEditor::new(window, cx));
        let custom_popup_editor = cx.new(|cx| hud_popups::CustomPopupRulesEditor::new(window, cx));
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        let tray_tooltip_editor = cx.new(|cx| tray_tooltip::TrayTooltipEditor::new(window, cx));
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        let tray_menu_editor = cx.new(|cx| tray_menu::TrayMenuEditor::new(window, cx));
        let default_profile_path = openlogi_core::paths::config_path()
            .ok()
            .and_then(|path| {
                path.parent()
                    .map(|dir| dir.join("fluentlogi-profiles.toml"))
            })
            .map_or_else(
                || "fluentlogi-profiles.toml".to_owned(),
                |path| path.display().to_string(),
            );
        let profile_io_path = cx.new(|cx| {
            let mut input = InputState::new(window, cx).placeholder("fluentlogi-profiles.toml");
            input.set_value(default_profile_path, window, cx);
            input
        });

        #[cfg(all(target_os = "macos", debug_assertions))]
        let monitor_task = Self::spawn_event_monitor(cx);

        Self {
            focus_handle,
            inline,
            nav_generation: 0,
            appearance_obs: None,
            _activation_obs: activation_obs,
            _state_obs: state_obs,
            _installation_obs: installation_obs,
            theme_filter: ThemeFilter::All,
            theme_search,
            initial_page,
            language_select,
            asset_source_select,
            log_level_select,
            thumbwheel_sensitivity,
            vertical_scroll_sensitivity,
            hud_opacity,
            hud_margin,
            hud_duration_tenths,
            hud_duration_input,
            battery_low_slider,
            battery_critical_slider,
            momentum_panel,
            smooth_policy_panel,
            backup_migration_panel,
            custom_popup_editor,
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            tray_tooltip_editor,
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            tray_menu_editor,
            profile_io_path,
            profile_io_json: false,
            profile_io_overwrite: false,
            profile_banner: None,
            scanned_starter_apps: None,
            selected_starter_apps: std::collections::BTreeSet::new(),
            starter_target_device_key: None,
            developer_entries: developer::load_entries(),
            developer_banner: None,
            updater,
            updater_obs,
            copied: false,
            copied_gen: 0,
            asset_cache_desc: assets::cache_size_description(),
            registration_status: crate::platform::registration::status(),
            #[cfg(target_os = "windows")]
            elevated_autostart: ElevatedAutostartState::from_bool(
                crate::platform::windows_fluent::is_elevated_autostart_enabled(),
            ),
            #[cfg(target_os = "linux")]
            input_access_grant: permissions::InputAccessGrant::default(),
            #[cfg(all(target_os = "macos", debug_assertions))]
            _monitor_task: monitor_task,
        }
    }

    fn build_theme_search(window: &mut Window, cx: &mut Context<Self>) -> Entity<InputState> {
        let theme_search =
            cx.new(|cx| InputState::new(window, cx).placeholder(tr!("appearance.filter_themes")));
        cx.subscribe(&theme_search, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })
        .detach();
        theme_search
    }

    fn build_language_select(
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<SelectState<Vec<language::LanguageOption>>> {
        let current = AppState::try_read(cx).and_then(|s| s.app_settings().language.clone());
        let options = language::language_options();
        let selected = language::selected_language_index(current.as_deref(), &options);
        let language_select = cx.new(|cx| SelectState::new(options, Some(selected), window, cx));
        cx.subscribe_in(&language_select, window, Self::on_language_select)
            .detach();
        language_select
    }

    fn build_asset_source_select(
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<SelectState<Vec<assets::AssetSourceOption>>> {
        let current_source = AppState::try_read(cx).map_or(AssetSourcePreference::Automatic, |s| {
            s.app_settings().asset_source
        });
        let source_options = assets::asset_source_options();
        let selected_source = assets::selected_source_index(current_source, &source_options);
        let asset_source_select =
            cx.new(|cx| SelectState::new(source_options, Some(selected_source), window, cx));
        cx.subscribe_in(&asset_source_select, window, Self::on_asset_source_select)
            .detach();
        asset_source_select
    }

    fn build_log_level_select(
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<SelectState<Vec<developer::LogLevelOption>>> {
        let current_level =
            AppState::try_read(cx).map_or_else(LogLevel::default, |s| s.app_settings().log_level);
        let options = developer::log_level_options();
        let selected = developer::selected_log_level_index(current_level, &options);
        let log_level_select = cx.new(|cx| SelectState::new(options, Some(selected), window, cx));
        cx.subscribe_in(&log_level_select, window, Self::on_log_level_select)
            .detach();
        log_level_select
    }

    #[cfg(all(target_os = "macos", debug_assertions))]
    fn spawn_event_monitor(cx: &mut Context<Self>) -> gpui::Task<()> {
        cx.spawn(async move |_view, cx| {
            loop {
                let taps = openlogi_hook::Hook::list_event_taps();
                let sender = cx.update(|cx| AppState::global(cx).read(cx).ipc_sender());
                let (tx, rx) = tokio::sync::oneshot::channel();
                let events = if sender
                    .send(crate::services::ipc::PollEventMonitor { reply: tx }.into())
                    .is_ok()
                {
                    rx.await.unwrap_or_default()
                } else {
                    Vec::new()
                };
                cx.update(|cx| {
                    AppState::apply(cx, |state| state.record_monitor_poll(taps, events));
                });
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(300))
                    .await;
            }
        })
    }

    fn refresh_registration_status(&mut self, cx: &mut Context<Self>) {
        let mut changed = false;
        let status = crate::platform::registration::status();
        if self.registration_status != status {
            self.registration_status = status;
            changed = true;
        }
        #[cfg(target_os = "windows")]
        if !self.elevated_autostart.is_busy() {
            let task_state = ElevatedAutostartState::from_bool(
                crate::platform::windows_fluent::is_elevated_autostart_enabled(),
            );
            if self.elevated_autostart != task_state {
                self.elevated_autostart = task_state;
                changed = true;
            }
        }
        if changed {
            cx.notify();
        }
    }

    #[cfg(target_os = "windows")]
    pub(super) fn toggle_elevated_autostart(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.elevated_autostart.is_busy() {
            return;
        }
        self.elevated_autostart = ElevatedAutostartState::Updating { target: enabled };
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let outcome = crate::platform::windows_fluent::set_elevated_autostart(enabled);
                    let actual = crate::platform::windows_fluent::is_elevated_autostart_enabled();
                    (outcome, actual)
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.elevated_autostart = ElevatedAutostartState::from_bool(result.1);
                if let Err(error) = result.0 {
                    tracing::warn!(%error, enabled, "elevated autostart task update failed");
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn observe_state(window: &mut Window, cx: &mut Context<Self>) -> Subscription {
        cx.subscribe_in(
            &AppState::global(cx),
            window,
            |this, _, event: &StateEvent, window, cx| {
                if let StateEvent::StalePairingRemovalFailed {
                    name,
                    failure,
                    origin: RemovalOrigin::Settings,
                } = event
                {
                    // This window sent the request, so this window explains
                    // the failure even when the main window is closed.
                    crate::windows::unpair_failed::open_stale_pairing_removal_failed(
                        window, cx, name, failure,
                    );
                }
                if matches!(event, StateEvent::LanguageChanged) {
                    // The cache-size line is localized text cached in view
                    // state (it interpolates an IO-derived size); rebuild it
                    // in the new locale.
                    this.asset_cache_desc = assets::cache_size_description();
                    this.refresh_log_level_select(window, cx);
                }
                if matches!(
                    event,
                    StateEvent::InventoryChanged
                        | StateEvent::DeviceSelected(_)
                        | StateEvent::SettingsChanged
                        | StateEvent::BindingsChanged(_)
                ) {
                    this.sync_starter_target_device(cx);
                }
                if matches!(
                    event,
                    StateEvent::AgentChanged
                        | StateEvent::DiagnosticsChanged
                        | StateEvent::InventoryChanged
                        | StateEvent::DeviceSelected(_)
                        | StateEvent::BindingsChanged(_)
                        | StateEvent::CameraPermissionChanged
                        | StateEvent::SettingsChanged
                        | StateEvent::LanguageChanged
                ) {
                    // A settings change may have run the opportunistic
                    // registration ensure, so re-read the status snapshot.
                    if matches!(event, StateEvent::SettingsChanged) {
                        this.refresh_registration_status(cx);
                        this.sync_log_level_selection(window, cx);
                    }
                    cx.notify();
                }
            },
        )
    }

    fn observe_registration_status(window: &mut Window, cx: &mut Context<Self>) -> Subscription {
        cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                this.refresh_registration_status(cx);
            }
        })
    }

    /// The thumb-wheel sensitivity slider. The label tracks the live slider
    /// value while it is dragged; persistence happens once on release.
    fn thumbwheel_sensitivity_slider(
        cx: &mut Context<Self>,
    ) -> CommitSlider<ThumbwheelSensitivity> {
        let current = AppState::try_read(cx).map_or(ThumbwheelSensitivity::DEFAULT, |state| {
            state.app_settings().thumbwheel_sensitivity
        });
        CommitSlider::new(
            SliderRange::new(ThumbwheelSensitivity::MIN, ThumbwheelSensitivity::MAX),
            current,
            cx,
            |_, sensitivity, cx| {
                AppState::apply(cx, |state| state.commit_thumbwheel_sensitivity(sensitivity));
            },
        )
    }

    /// The vertical scroll sensitivity slider, committed once it is released.
    fn vertical_scroll_sensitivity_slider(
        cx: &mut Context<Self>,
    ) -> CommitSlider<VerticalScrollSensitivity> {
        let current = AppState::try_read(cx).map_or(VerticalScrollSensitivity::DEFAULT, |state| {
            state.app_settings().vertical_scroll_sensitivity
        });
        CommitSlider::new(
            SliderRange::new(
                VerticalScrollSensitivity::MIN,
                VerticalScrollSensitivity::MAX,
            ),
            current,
            cx,
            |_, sensitivity, cx| {
                AppState::apply(cx, |state| {
                    state.commit_vertical_scroll_sensitivity(sensitivity)
                });
            },
        )
    }

    fn on_language_select(
        &mut self,
        _: &Entity<SelectState<Vec<language::LanguageOption>>>,
        event: &SelectEvent<Vec<language::LanguageOption>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let SelectEvent::Confirm(_) = event;
        let language = self
            .language_select
            .read(cx)
            .selected_value()
            .map(String::as_str)
            .filter(|code| !code.is_empty())
            .map(ToOwned::to_owned);

        AppState::apply(cx, |state| state.commit_language(language));
    }

    /// Reload external `locales/*.toml` files from disk, refresh the language
    /// dropdown so newly dropped custom locale files appear immediately, and
    /// repaint all open desktop windows.
    pub(super) fn reload_language_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        openlogi_core::locale::reload_external_catalogs();
        let current = AppState::try_read(cx).and_then(|s| s.app_settings().language.clone());
        let options = language::language_options();
        let selected = language::selected_language_index(current.as_deref(), &options);
        self.language_select.update(cx, |select, cx| {
            select.set_items(options, window, cx);
            select.set_selected_index(Some(selected), window, cx);
        });
        self.refresh_log_level_select(window, cx);
        self.asset_cache_desc = assets::cache_size_description();
        cx.notify();
        cx.defer(|cx| {
            crate::app::menu::rebuild(cx);
            crate::windows::retitle_open(cx);
            cx.refresh_windows();
        });
    }

    fn hud_opacity_slider(cx: &mut Context<Self>) -> CommitSlider<u8> {
        let current = AppState::try_read(cx)
            .map_or(HudOverlaySettings::DEFAULT_OPACITY_PERCENT, |state| {
                state.app_settings().hud_overlay.resolved().opacity_percent
            });
        CommitSlider::new(
            SliderRange::new(
                HudOverlaySettings::MIN_OPACITY_PERCENT,
                HudOverlaySettings::MAX_OPACITY_PERCENT,
            ),
            current,
            cx,
            |_, opacity_percent, cx| {
                let mut hud = AppState::try_read(cx)
                    .map_or_else(HudOverlaySettings::default, |s| {
                        s.app_settings().hud_overlay.resolved()
                    });
                hud.opacity_percent = opacity_percent;
                AppState::apply(cx, |state| state.commit_hud_overlay(hud));
            },
        )
    }

    fn hud_margin_slider(cx: &mut Context<Self>) -> CommitSlider<u16> {
        let current = AppState::try_read(cx)
            .map_or(HudOverlaySettings::DEFAULT_MARGIN_PX, |state| {
                state.app_settings().hud_overlay.resolved().margin_px
            });
        CommitSlider::new(
            SliderRange::new(
                HudOverlaySettings::MIN_MARGIN_PX,
                HudOverlaySettings::MAX_MARGIN_PX,
            ),
            current,
            cx,
            |_, margin_px, cx| {
                let mut hud = AppState::try_read(cx)
                    .map_or_else(HudOverlaySettings::default, |s| {
                        s.app_settings().hud_overlay.resolved()
                    });
                hud.margin_px = margin_px;
                AppState::apply(cx, |state| state.commit_hud_overlay(hud));
            },
        )
    }

    fn hud_duration_slider(cx: &mut Context<Self>) -> CommitSlider<u8> {
        let current_ms = AppState::try_read(cx)
            .map_or(HudOverlaySettings::DEFAULT_DURATION_MS, |state| {
                state.app_settings().hud_overlay.resolved().duration_ms
            });
        let current_tenths = hud_popups::duration_ms_to_tenths(current_ms);
        CommitSlider::new(
            SliderRange::new(
                hud_popups::MIN_DURATION_TENTHS,
                hud_popups::MAX_DURATION_TENTHS,
            ),
            current_tenths,
            cx,
            |_, tenths, cx| {
                let mut hud = AppState::try_read(cx)
                    .map_or_else(HudOverlaySettings::default, |s| {
                        s.app_settings().hud_overlay.resolved()
                    });
                hud.duration_ms = u16::from(tenths) * 100;
                AppState::apply(cx, |state| state.commit_hud_overlay(hud));
            },
        )
    }

    fn build_hud_duration_input(window: &mut Window, cx: &mut Context<Self>) -> Entity<InputState> {
        let input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(tr!("app.hud_duration_custom_placeholder"))
        });
        cx.subscribe_in(
            &input,
            window,
            |this, input, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. })
                    && let Some(ms) = hud_popups::parse_hud_duration_ms(&input.read(cx).value())
                {
                    let mut hud = AppState::try_read(cx)
                        .map_or_else(HudOverlaySettings::default, |s| {
                            s.app_settings().hud_overlay.resolved()
                        });
                    hud.duration_ms = ms;
                    AppState::apply(cx, |state| state.commit_hud_overlay(hud));
                    this.hud_duration_tenths.seat(
                        hud_popups::duration_ms_to_tenths(ms),
                        window,
                        cx,
                    );
                    input.update(cx, |state, cx| {
                        state.set_value(ms.to_string(), window, cx);
                    });
                    cx.notify();
                }
            },
        )
        .detach();
        input
    }

    fn on_asset_source_select(
        &mut self,
        _: &Entity<SelectState<Vec<assets::AssetSourceOption>>>,
        event: &SelectEvent<Vec<assets::AssetSourceOption>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let SelectEvent::Confirm(_) = event;
        let source = self
            .asset_source_select
            .read(cx)
            .selected_value()
            .copied()
            .unwrap_or_default();
        let refresh = AppState::try_read(cx).is_some_and(|state| {
            state.app_settings().asset_source != source && state.app_settings().auto_download_assets
        });

        AppState::apply(cx, |state| state.commit_asset_source(source));
        if refresh {
            assets::send_asset_command(cx, AssetCommand::Refresh);
        }
    }

    fn on_log_level_select(
        &mut self,
        _: &Entity<SelectState<Vec<developer::LogLevelOption>>>,
        event: &SelectEvent<Vec<developer::LogLevelOption>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let SelectEvent::Confirm(_) = event;
        let level = self
            .log_level_select
            .read(cx)
            .selected_value()
            .copied()
            .unwrap_or_default();
        AppState::apply(cx, |state| state.commit_log_level(level));
    }

    fn refresh_log_level_select(&self, window: &mut Window, cx: &mut Context<Self>) {
        let current_level =
            AppState::try_read(cx).map_or_else(LogLevel::default, |s| s.app_settings().log_level);
        let options = developer::log_level_options();
        let selected = developer::selected_log_level_index(current_level, &options);
        self.log_level_select.update(cx, |select, cx| {
            select.set_items(options, window, cx);
            select.set_selected_index(Some(selected), window, cx);
        });
    }

    fn sync_log_level_selection(&self, window: &mut Window, cx: &mut Context<Self>) {
        let current_level =
            AppState::try_read(cx).map_or_else(LogLevel::default, |s| s.app_settings().log_level);
        if self.log_level_select.read(cx).selected_value().copied() != Some(current_level) {
            let options = developer::log_level_options();
            let selected = developer::selected_log_level_index(current_level, &options);
            self.log_level_select.update(cx, |select, cx| {
                select.set_selected_index(Some(selected), window, cx);
            });
        }
    }

    pub(super) fn apply_starter_template(
        &mut self,
        template_id: &'static str,
        template_name: &str,
        cx: &mut Context<Self>,
    ) {
        let mut outcome: Option<Result<String, String>> = None;
        AppState::apply(cx, |state| {
            match state.commit_apply_starter_template(template_id) {
                Ok((device_name, events)) => {
                    outcome = Some(Ok(device_name));
                    events
                }
                Err(error) => {
                    outcome = Some(Err(error));
                    crate::state::StateEvents::none()
                }
            }
        });
        let (title, message) = match outcome {
            Some(Ok(device_name)) => (
                tr!("profiles.starter_templates"),
                tr!(
                    "presets.template_applied",
                    template => template_name,
                    device => device_name
                ),
            ),
            Some(Err(error)) => (tr!("profiles.starter_templates"), SharedString::from(error)),
            None => (
                tr!("profiles.starter_templates"),
                tr!("presets.state_not_ready"),
            ),
        };
        self.profile_banner = Some(ProfileBanner {
            target: ProfileBannerTarget::Templates,
            title,
            message,
        });
        cx.notify();
    }

    fn sync_starter_target_device(&mut self, cx: &mut Context<Self>) {
        let Some(detected) = self.scanned_starter_apps.as_ref() else {
            return;
        };
        let current_target = AppState::try_read(cx)
            .and_then(|state| state.target_profile_device().map(|(key, _)| key));
        if self.starter_target_device_key == current_target {
            return;
        }
        self.selected_starter_apps.clear();
        for app in detected {
            let already_configured = AppState::try_read(cx)
                .is_some_and(|state| state.is_starter_app_configured(&app.app_key));
            if !already_configured {
                self.selected_starter_apps.insert(app.app_key.clone());
            }
        }
        self.starter_target_device_key = current_target;
    }

    pub(super) fn scan_installed_starter_apps(&mut self, cx: &mut Context<Self>) {
        let detected = openlogi_core::app_discovery::scan_installed_starter_apps();
        self.starter_target_device_key = AppState::try_read(cx)
            .and_then(|state| state.target_profile_device().map(|(key, _)| key));
        self.selected_starter_apps.clear();
        for app in &detected {
            let already_configured = AppState::try_read(cx)
                .is_some_and(|state| state.is_starter_app_configured(&app.app_key));
            if !already_configured {
                self.selected_starter_apps.insert(app.app_key.clone());
            }
        }
        self.scanned_starter_apps = Some(detected);
        cx.notify();
    }

    pub(super) fn toggle_detected_starter_app(&mut self, app_key: &str, cx: &mut Context<Self>) {
        if !self.selected_starter_apps.remove(app_key) {
            self.selected_starter_apps.insert(app_key.to_owned());
        }
        cx.notify();
    }

    pub(super) fn apply_selected_starter_apps(&mut self, cx: &mut Context<Self>) {
        let chosen: Vec<openlogi_core::app_discovery::DetectedInstalledApp> = self
            .scanned_starter_apps
            .as_ref()
            .map(|detected| {
                detected
                    .iter()
                    .filter(|app| self.selected_starter_apps.contains(&app.app_key))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        if chosen.is_empty() {
            return;
        }
        let applied_names = chosen
            .iter()
            .map(|app| app.display_name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let mut outcome: Option<Result<String, String>> = None;
        AppState::apply(cx, |state| {
            match state.commit_apply_detected_starter_apps(&chosen) {
                Ok((device_name, _, events)) => {
                    outcome = Some(Ok(device_name));
                    events
                }
                Err(error) => {
                    outcome = Some(Err(error));
                    crate::state::StateEvents::none()
                }
            }
        });
        let (title, message) = match outcome {
            Some(Ok(device_name)) => {
                self.selected_starter_apps.clear();
                (
                    tr!("profiles.starter_templates"),
                    tr!(
                        "presets.template_applied",
                        template => applied_names,
                        device => device_name
                    ),
                )
            }
            Some(Err(error)) => (tr!("profiles.starter_templates"), SharedString::from(error)),
            None => (
                tr!("profiles.starter_templates"),
                tr!("presets.state_not_ready"),
            ),
        };
        self.profile_banner = Some(ProfileBanner {
            target: ProfileBannerTarget::Templates,
            title,
            message,
        });
        cx.notify();
    }

    pub(super) fn set_profile_io_json(
        &mut self,
        json: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.profile_io_json = json;
        let current = self.profile_io_path.read(cx).value().to_string();
        let trimmed = current.trim();
        let path = std::path::Path::new(trimmed);
        let next = if json
            && path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("toml"))
        {
            Some(format!("{}.json", &trimmed[..trimmed.len() - 5]))
        } else if !json
            && path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
        {
            Some(format!("{}.toml", &trimmed[..trimmed.len() - 5]))
        } else {
            None
        };
        if let Some(next_path) = next {
            self.profile_io_path
                .update(cx, |input, cx| input.set_value(next_path, window, cx));
        }
        cx.notify();
    }

    pub(super) fn set_profile_io_overwrite(&mut self, overwrite: bool, cx: &mut Context<Self>) {
        self.profile_io_overwrite = overwrite;
        cx.notify();
    }

    pub(super) fn export_profiles(&mut self, cx: &mut Context<Self>) {
        let raw_path = self.profile_io_path.read(cx).value().trim().to_string();
        if raw_path.is_empty() {
            self.profile_banner = Some(ProfileBanner {
                target: ProfileBannerTarget::Io,
                title: tr!("profiles.export_profiles"),
                message: tr!("presets.enter_export_path"),
            });
            cx.notify();
            return;
        }
        let Some(bundle) = AppState::try_read(cx).map(|state| state.export_profile_bundle(None))
        else {
            return;
        };
        let device_count = bundle.devices.len();
        let serialized = if self.profile_io_json {
            bundle.to_json()
        } else {
            bundle.to_toml()
        };
        let message = match serialized {
            Ok(content) => {
                let path = std::path::PathBuf::from(&raw_path);
                let parent_ok = path
                    .parent()
                    .filter(|parent| !parent.as_os_str().is_empty())
                    .map_or(Ok(()), std::fs::create_dir_all);
                match parent_ok.and_then(|()| std::fs::write(&path, content)) {
                    Ok(()) => tr!(
                        "presets.exported_profiles",
                        count => device_count,
                        path => raw_path
                    ),
                    Err(error) => tr!(
                        "presets.write_failed",
                        path => raw_path,
                        error => error.to_string()
                    ),
                }
            }
            Err(error) => tr!(
                "presets.serialize_failed",
                error => error.to_string()
            ),
        };
        self.profile_banner = Some(ProfileBanner {
            target: ProfileBannerTarget::Io,
            title: tr!("profiles.export_profiles"),
            message,
        });
        cx.notify();
    }

    pub(super) fn import_profiles(&mut self, cx: &mut Context<Self>) {
        let raw_path = self.profile_io_path.read(cx).value().trim().to_string();
        if raw_path.is_empty() {
            self.profile_banner = Some(ProfileBanner {
                target: ProfileBannerTarget::Io,
                title: tr!("profiles.import_profiles"),
                message: tr!("presets.enter_import_path"),
            });
            cx.notify();
            return;
        }
        let raw = match std::fs::read_to_string(&raw_path) {
            Ok(raw) => raw,
            Err(error) => {
                self.profile_banner = Some(ProfileBanner {
                    target: ProfileBannerTarget::Io,
                    title: tr!("profiles.import_profiles"),
                    message: tr!(
                        "presets.read_failed",
                        path => raw_path,
                        error => error.to_string()
                    ),
                });
                cx.notify();
                return;
            }
        };
        let bundle = match openlogi_core::config::ProfileBundle::parse_auto(&raw) {
            Ok(bundle) => bundle,
            Err(error) => {
                self.profile_banner = Some(ProfileBanner {
                    target: ProfileBannerTarget::Io,
                    title: tr!("profiles.import_profiles"),
                    message: tr!(
                        "presets.invalid_bundle",
                        error => error.to_string()
                    ),
                });
                cx.notify();
                return;
            }
        };
        let overwrite = self.profile_io_overwrite;
        let mut outcome: Option<Result<usize, String>> = None;
        AppState::apply(cx, |state| {
            match state.commit_import_profile_bundle(&bundle, overwrite) {
                Ok((count, events)) => {
                    outcome = Some(Ok(count));
                    events
                }
                Err(error) => {
                    outcome = Some(Err(error));
                    crate::state::StateEvents::none()
                }
            }
        });
        let message = match outcome {
            Some(Ok(count)) => tr!(
                "presets.imported_profiles",
                count => count,
                path => raw_path
            ),
            Some(Err(error)) => SharedString::from(error),
            None => tr!("presets.state_not_ready"),
        };
        self.profile_banner = Some(ProfileBanner {
            target: ProfileBannerTarget::Io,
            title: tr!("profiles.import_profiles"),
            message,
        });
        cx.notify();
    }

    pub(super) fn dismiss_profile_banner(&mut self, cx: &mut Context<Self>) {
        self.profile_banner = None;
        cx.notify();
    }

    pub(super) fn refresh_developer_entries(&mut self, cx: &mut Context<Self>) {
        self.developer_entries = developer::load_entries();
        cx.notify();
    }

    pub(super) fn set_developer_banner(
        &mut self,
        title: SharedString,
        message: SharedString,
        cx: &mut Context<Self>,
    ) {
        self.developer_banner = Some(developer::DeveloperBanner { title, message });
        cx.notify();
    }

    pub(super) fn dismiss_developer_banner(&mut self, cx: &mut Context<Self>) {
        self.developer_banner = None;
        cx.notify();
    }
}

impl AuxWindow for SettingsView {
    fn set_appearance_obs(&mut self, sub: Subscription) {
        self.appearance_obs = Some(sub);
    }
}

/// Open the Settings window on its default (General) page, or focus it if it's
/// already open.
pub fn open(cx: &mut App) {
    open_at(SettingsPage::General, cx);
}

/// Open the Settings window on a specific page, or focus it if it's already
/// open. The page only steers a *fresh* open - an already-open window is just
/// focused on whatever page it last showed (the Settings widget owns selection).
/// The window's native title - one definition for open and the live-language
/// retitle ([`windows::retitle_open`]), so the two cannot drift.
pub(crate) fn window_title() -> SharedString {
    tr!("app.settings")
}

pub fn open_at(page: SettingsPage, cx: &mut App) {
    if let Some(host) = cx.try_global::<InlineSettingsHost>().cloned()
        && cx.windows().contains(&host.window)
        && host.view.upgrade().is_some()
    {
        if host
            .view
            .update(cx, |view, cx| view.open_settings(page, cx))
            .is_err()
        {
            let deferred_view = host.view.clone();
            cx.defer(move |cx| {
                let _ = deferred_view.update(cx, |view, cx| view.open_settings(page, cx));
            });
        }
        if host
            .window
            .update(cx, |_, window, _| window.activate_window())
            .is_err()
        {
            let deferred_win = host.window;
            cx.defer(move |cx| {
                let _ = deferred_win.update(cx, |_, window, _| window.activate_window());
            });
        }
        return;
    }

    windows::open_or_focus(
        |reg| &mut reg.settings,
        window_title(),
        // Wide enough that the pages' custom rows keep slack under fonts wider
        // than the macOS system font (Segoe UI tipped the old 840 into
        // clipping the hero rows' trailing buttons on Windows).
        Size::new(px(920.), px(640.)),
        move |window, cx| SettingsView::new(page, window, cx),
        cx,
    );
}

impl SettingsView {
    fn sync_sliders(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A failed write restores AppState's persisted configuration. Re-seat
        // these independently owned sliders so neither can keep presenting the
        // rejected value after that rollback.
        if let Some(settings) = AppState::try_read(cx).map(AppState::app_settings) {
            let (vertical_scroll, thumbwheel, hud, bat) = (
                settings.vertical_scroll_sensitivity,
                settings.thumbwheel_sensitivity,
                settings.hud_overlay.resolved(),
                settings.battery_alerts.resolved(),
            );
            let duration_tenths = hud_popups::duration_ms_to_tenths(hud.duration_ms);
            self.vertical_scroll_sensitivity
                .sync(vertical_scroll, window, cx);
            self.thumbwheel_sensitivity.sync(thumbwheel, window, cx);
            self.hud_opacity.sync(hud.opacity_percent, window, cx);
            self.hud_margin.sync(hud.margin_px, window, cx);
            self.hud_duration_tenths.sync(duration_tenths, window, cx);
            self.battery_low_slider
                .sync(bat.low_threshold_percent, window, cx);
            self.battery_critical_slider
                .sync(bat.critical_threshold_percent, window, cx);
        }
    }

    fn battery_low_slider(cx: &mut Context<Self>) -> CommitSlider<u8> {
        let current =
            AppState::try_read(cx).map_or(BatteryAlertSettings::DEFAULT_LOW_PERCENT, |state| {
                state
                    .app_settings()
                    .battery_alerts
                    .resolved()
                    .low_threshold_percent
            });
        CommitSlider::new(
            SliderRange::new(
                BatteryAlertSettings::MIN_LOW_PERCENT,
                BatteryAlertSettings::MAX_LOW_PERCENT,
            ),
            current,
            cx,
            |_, low_pct, cx| {
                let mut alerts = AppState::try_read(cx)
                    .map_or_else(BatteryAlertSettings::default, |s| {
                        s.app_settings().battery_alerts.resolved()
                    });
                alerts.low_threshold_percent = low_pct;
                AppState::apply(cx, |state| state.commit_battery_alerts(alerts));
            },
        )
    }

    fn battery_critical_slider(cx: &mut Context<Self>) -> CommitSlider<u8> {
        let current = AppState::try_read(cx).map_or(
            BatteryAlertSettings::DEFAULT_CRITICAL_PERCENT,
            |state| {
                state
                    .app_settings()
                    .battery_alerts
                    .resolved()
                    .critical_threshold_percent
            },
        );
        CommitSlider::new(
            SliderRange::new(
                BatteryAlertSettings::MIN_CRITICAL_PERCENT,
                BatteryAlertSettings::MAX_CRITICAL_PERCENT,
            ),
            current,
            cx,
            |_, crit_pct, cx| {
                let mut alerts = AppState::try_read(cx)
                    .map_or_else(BatteryAlertSettings::default, |s| {
                        s.app_settings().battery_alerts.resolved()
                    });
                alerts.critical_threshold_percent = crit_pct;
                AppState::apply(cx, |state| state.commit_battery_alerts(alerts));
            },
        )
    }

    fn build_settings_shell(&self, window: &Window, cx: &Context<Self>) -> Settings {
        let view = cx.entity();
        let receivers =
            AppState::try_read(cx).map_or_else(Vec::new, |state| state.receivers().to_vec());
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        let has_camera = AppState::try_read(cx).is_some_and(AppState::has_camera);

        let settings = Settings::new(("settings", self.nav_generation))
            .with_group_variant(GroupBoxVariant::Fill)
            .sidebar_width((window.rem_size() * 14.25).clamp(px(228.), px(250.)))
            .default_selected_index(SelectIndex {
                page_ix: self.initial_page.index(),
                group_ix: None,
            })
            .page(general::general_page(
                &view,
                general::SensitivitySliders {
                    vertical_scroll: self.vertical_scroll_sensitivity.slider().clone(),
                    thumbwheel: self.thumbwheel_sensitivity.slider().clone(),
                },
                self.smooth_policy_panel.clone(),
                self.momentum_panel.clone(),
                general::ProfileManagementProps {
                    path_input: self.profile_io_path.clone(),
                    json_format: self.profile_io_json,
                    overwrite: self.profile_io_overwrite,
                    banner: self.profile_banner.clone(),
                    scanned_starter_apps: self.scanned_starter_apps.clone(),
                    selected_starter_apps: self.selected_starter_apps.clone(),
                    backup_migration: self.backup_migration_panel.clone(),
                },
                self.registration_status,
                #[cfg(target_os = "windows")]
                self.elevated_autostart,
            ))
            .page(hud_popups::popups_page(
                self.custom_popup_editor.clone(),
                hud_popups::HudPopupSliders {
                    opacity: self.hud_opacity.slider().clone(),
                    margin: self.hud_margin.slider().clone(),
                    duration_tenths: self.hud_duration_tenths.slider().clone(),
                    duration_input: self.hud_duration_input.clone(),
                    battery_low: self.battery_low_slider.slider().clone(),
                    battery_critical: self.battery_critical_slider.slider().clone(),
                },
            ));
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        let settings = settings.page(tray_menu::tray_menu_page(
            self.tray_tooltip_editor.clone(),
            self.tray_menu_editor.clone(),
        ));
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        let settings = settings.page(permissions::permissions_page(view.clone(), has_camera));
        let settings = settings
            .page(appearance::appearance_page(
                view.clone(),
                self.theme_filter,
                self.theme_search.clone(),
                self.language_select.clone(),
            ))
            .page(assets::assets_page(
                view.clone(),
                self.asset_source_select.clone(),
                self.asset_cache_desc.clone(),
            ))
            .page(receivers::receivers_page(&receivers));
        #[cfg(target_os = "macos")]
        let settings = settings.page(diagnostics::diagnostics_page());
        settings
            .page(developer::developer_page(
                &view,
                self.log_level_select.clone(),
                &self.developer_entries,
                self.developer_banner.clone(),
                cx,
            ))
            .page(about::about_page(view, self.updater.clone(), self.copied))
    }
}

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        theme::apply_ui_scale(window, cx);
        crate::ui::components::localize_placeholder(
            &self.theme_search,
            tr!("appearance.filter_themes"),
            window,
            cx,
        );
        crate::ui::components::localize_placeholder(
            &self.hud_duration_input,
            tr!("app.hud_duration_custom_placeholder"),
            window,
            cx,
        );
        self.sync_sliders(window, cx);

        let pal = theme::palette(cx);
        let settings = self.build_settings_shell(window, cx);
        let canvas_bg = if self.inline {
            gpui::transparent_black()
        } else {
            theme::window_canvas_bg(window, pal)
        };
        let ui_font = cx.theme().font_family.clone();

        div()
            .size_full()
            .relative()
            .font_family(ui_font)
            .bg(canvas_bg)
            .text_color(pal.text_primary)
            .track_focus(&self.focus_handle)
            // Only where the compositor left the chrome to us, and as an
            // absolute overlay (with matching top padding) rather than a
            // flex-column row - the `Settings` sidebar uses `h_resizable`
            // percentage sizing, which a flex column would break.
            .when(!self.inline && windows::needs_client_titlebar(window), |this| {
                this.pt(TITLE_BAR_HEIGHT).child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .child(windows::aux_title_bar(tr!("app.settings"), cx)),
                )
            })
            .child(settings)
    }
}

#[cfg(test)]
mod tests {
    use gpui::{TestAppContext, VisualTestContext};
    use openlogi_core::config::Config;
    use openlogi_core::hid::DeviceRoute;
    use openlogi_ipc::PairingFailure;

    use super::*;
    use crate::services::assets::AssetResolver;
    use crate::services::i18n::LOCALE_LOCK;
    use crate::services::ipc::{UnpairFailure, UnpairIntent};
    use crate::state::Sources;

    /// A refused unpair is explained by the window that sent it: Settings
    /// shows its own failure even though the main window owns the card
    /// dialog, and stays silent about the main window's.
    #[gpui::test]
    fn a_refused_unpair_is_explained_in_the_settings_window_that_sent_it(cx: &mut TestAppContext) {
        let _locale = LOCALE_LOCK.lock().unwrap();
        rust_i18n::set_locale("en");
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::ui::theme::register_builtin_themes(cx);
            let (commands, _) = tokio::sync::mpsc::unbounded_channel();
            let state = cx.new(|_| {
                AppState::new(Sources::in_memory(
                    Config::ephemeral(),
                    &AssetResolver::new(),
                    commands,
                ))
            });
            AppState::set_global(state, cx);
        });

        let handle = cx.open_window(gpui::size(px(920.), px(640.)), |window, cx| {
            let settings = cx.new(|cx| SettingsView::new(SettingsPage::General, window, cx));
            gpui_kit::component::Root::new(settings, window, cx)
        });
        let mut visual = VisualTestContext::from_window(handle.into(), cx);
        visual.update(|window, cx| window.draw(cx).clear(cx));

        let route = DeviceRoute::Bolt {
            receiver_uid: "TEST-UID".to_string(),
            slot: 2,
        };
        let failure = UnpairFailure::Refused(PairingFailure::ReceiverBusy);
        let intent = |origin| UnpairIntent::StalePairing {
            name: "MX Mechanical".to_string(),
            origin,
        };

        visual.update(|_window, cx| {
            AppState::apply(cx, |state| {
                state.apply_unpaired(
                    &route,
                    intent(RemovalOrigin::MainWindow),
                    Err(failure.clone()),
                )
            });
        });
        assert!(
            !visual.update(gpui_kit::component::WindowExt::has_active_dialog),
            "a failure sent from the main window belongs there, not in Settings"
        );

        visual.update(|_window, cx| {
            AppState::apply(cx, |state| {
                state.apply_unpaired(
                    &route,
                    intent(RemovalOrigin::Settings),
                    Err(failure.clone()),
                )
            });
        });
        assert!(
            visual.update(gpui_kit::component::WindowExt::has_active_dialog),
            "Settings must explain an unpair it sent"
        );
    }

    fn bolt_keyboard_leftovers_inventory() -> openlogi_core::device::DeviceInventory {
        use openlogi_core::device::{
            Capabilities, DeviceInventory, DeviceKind, DeviceModelInfo, DeviceTransports,
            PairedDevice, ReceiverInfo,
        };
        DeviceInventory {
            receiver: ReceiverInfo {
                name: "Bolt Receiver".to_string(),
                vendor_id: 0x046d,
                product_id: 0xc548,
                unique_id: Some("OL-BOLT-UID-0002".to_string()),
            },
            paired: [2u8, 3, 4]
                .into_iter()
                .map(|slot| PairedDevice {
                    slot,
                    codename: Some("MX MCHNCL".to_string()),
                    wpid: Some(0xb366),
                    kind: DeviceKind::Keyboard,
                    online: slot == 4,
                    battery: None,
                    model_info: Some(DeviceModelInfo {
                        entity_count: 1,
                        serial_number: Some("OLKB00000001".to_string()),
                        unit_id: [0x4f, 0x4c, 0x4b, 0x01],
                        transports: DeviceTransports::default(),
                        model_ids: [0xb366, 0, 0],
                        extended_model_id: 0,
                    }),
                    capabilities: Some(Capabilities::presumed_from_kind(DeviceKind::Keyboard)),
                    settings_revision: 0,
                    hidpp10: false,
                    divertable_cids: Vec::new(),
                    physical_layout: None,
                })
                .collect(),
        }
    }

    #[gpui::test]
    fn receivers_page_unpair_controls_fit_at_125_percent(cx: &mut TestAppContext) {
        use gpui::{AppContext as _, Bounds, Modifiers, point, px, size};
        use openlogi_core::config::UiScale;

        struct ReceiversHarness;

        impl gpui::Render for ReceiversHarness {
            fn render(
                &mut self,
                _: &mut gpui::Window,
                cx: &mut gpui::Context<Self>,
            ) -> impl gpui::IntoElement {
                let receivers =
                    AppState::try_read(cx).map_or_default(|state| state.receivers().to_vec());
                Settings::new("settings-receivers-test")
                    .with_group_variant(GroupBoxVariant::Fill)
                    .page(receivers::receivers_page(&receivers))
            }
        }

        let inventory = bolt_keyboard_leftovers_inventory();
        let _locale = LOCALE_LOCK.lock().unwrap();
        rust_i18n::set_locale("en");
        let (commands, mut ipc) = tokio::sync::mpsc::unbounded_channel();
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::ui::theme::register_builtin_themes(cx);
            let mut config = Config::ephemeral();
            config.app_settings.ui_scale = UiScale::ExtraLarge;
            AppState::set_global(
                cx.new(|_| {
                    AppState::new(Sources {
                        inventories: std::slice::from_ref(&inventory),
                        ..Sources::in_memory(config, &AssetResolver::new(), commands)
                    })
                }),
                cx,
            );
        });
        let handle = cx.open_window(size(px(920.), px(640.)), |window, cx| {
            let harness = cx.new(|_| ReceiversHarness);
            gpui_kit::component::Root::new(harness, window, cx)
        });
        let mut visual = VisualTestContext::from_window(handle.into(), cx);
        cx.run_until_parked();
        visual.update(|window, cx| {
            crate::ui::theme::apply_scale(window, UiScale::ExtraLarge);
            window.draw(cx).clear(cx);
        });
        for _ in 0..2 {
            visual.simulate_event(gpui::ScrollEvent {
                position: point(px(700.), px(500.)),
                delta: gpui::ScrollDelta::Pixels(point(px(0.), px(-1000.))),
                ..Default::default()
            });
            visual.update(|window, cx| window.draw(cx).clear(cx));
        }
        let viewport = Bounds::new(point(px(0.), px(0.)), size(px(920.), px(640.)));
        let button = visual
            .debug_bounds("receiver-0-unpair-3")
            .expect("slot 3's Unpair button renders in Settings");
        assert!(
            viewport.contains(&button.origin) && viewport.contains(&button.bottom_right()),
            "the last leftover Unpair control fits the Settings window at 125%"
        );
        visual.simulate_click(button.center(), Modifiers::default());
        assert!(
            ipc.try_recv().is_ok(),
            "the page wires the button to the agent"
        );
    }

    #[gpui::test]
    fn language_switch_keeps_settings_visible_and_localizes_search_box(cx: &mut TestAppContext) {
        use gpui::{AppContext as _, px, size};

        let _locale = LOCALE_LOCK.lock().unwrap();
        rust_i18n::set_locale("en");
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::ui::theme::register_builtin_themes(cx);
            let (commands, _) = tokio::sync::mpsc::unbounded_channel();
            let state = cx.new(|_| {
                AppState::new(Sources::in_memory(
                    Config::ephemeral(),
                    &AssetResolver::new(),
                    commands,
                ))
            });
            AppState::set_global(state, cx);
        });

        let handle = cx.open_window(size(px(920.), px(640.)), |window, cx| {
            let settings = cx.new(|cx| SettingsView::new(SettingsPage::General, window, cx));
            gpui_kit::component::Root::new(settings, window, cx)
        });
        let mut visual = VisualTestContext::from_window(handle.into(), cx);
        visual.update(|window, cx| window.draw(cx).clear(cx));

        assert!(
            visual.debug_bounds("settings-search-box").is_some(),
            "Settings search box must render"
        );
        assert!(
            visual.debug_bounds("settings-page-0").is_some(),
            "General settings page must render before language switch"
        );

        cx.update(|cx| {
            AppState::apply(cx, |state| state.commit_language(Some("de".into())));
        });
        cx.run_until_parked();
        visual.update(|window, cx| window.draw(cx).clear(cx));

        assert_eq!(tr!("common.search_placeholder"), "Suchen…");
        assert!(
            visual.debug_bounds("settings-search-box").is_some(),
            "Settings search box must stay visible after switching to German"
        );
        assert!(
            visual.debug_bounds("settings-page-0").is_some(),
            "Settings content must not go blank after switching languages"
        );
        rust_i18n::set_locale("en");
    }

    #[gpui::test]
    fn sidebar_group_anchors_scroll_target_section_into_view(cx: &mut TestAppContext) {
        use gpui::{AppContext as _, Modifiers, px, size};

        let _locale = LOCALE_LOCK.lock().unwrap();
        rust_i18n::set_locale("en");
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::ui::theme::register_builtin_themes(cx);
            let (commands, _) = tokio::sync::mpsc::unbounded_channel();
            let state = cx.new(|_| {
                AppState::new(Sources::in_memory(
                    Config::ephemeral(),
                    &AssetResolver::new(),
                    commands,
                ))
            });
            AppState::set_global(state, cx);
        });

        let handle = cx.open_window(size(px(920.), px(640.)), |window, cx| {
            let settings = cx.new(|cx| SettingsView::new(SettingsPage::General, window, cx));
            gpui_kit::component::Root::new(settings, window, cx)
        });
        let mut visual = VisualTestContext::from_window(handle.into(), cx);
        visual.update(|window, cx| window.draw(cx).clear(cx));

        // Expand General's sidebar submenu so its group jump anchors are visible.
        let general_nav = visual
            .debug_bounds("settings-nav-page-0")
            .expect("General sidebar page item must render");
        visual.simulate_click(general_nav.center(), Modifiers::default());
        visual.update(|window, cx| window.draw(cx).clear(cx));

        let initial_top = visual
            .debug_bounds("settings-group-0-1")
            .expect("General second group must render")
            .top();
        let nav_anchor = visual
            .debug_bounds("settings-nav-group-0-1")
            .expect("General sidebar group anchor must render");

        visual.simulate_click(nav_anchor.center(), Modifiers::default());
        visual.update(|window, cx| window.draw(cx).clear(cx));

        let scrolled_top = visual
            .debug_bounds("settings-group-0-1")
            .expect("General second group must stay rendered after jump")
            .top();
        assert!(
            scrolled_top < initial_top,
            "clicking sidebar jump anchor must scroll group upward (initial={initial_top:?}, scrolled={scrolled_top:?})"
        );

        // Cross-page jump: expand Appearance, return to General, then jump
        // directly to Appearance -> Theme.
        let (appearance_nav_sel, theme_nav_sel, lang_sel, theme_sel) = if cfg!(target_os = "macos")
        {
            (
                "settings-nav-page-4",
                "settings-nav-group-4-1",
                "settings-group-4-0",
                "settings-group-4-1",
            )
        } else {
            (
                "settings-nav-page-3",
                "settings-nav-group-3-1",
                "settings-group-3-0",
                "settings-group-3-1",
            )
        };
        let appearance_nav = visual
            .debug_bounds(appearance_nav_sel)
            .expect("Appearance sidebar page item must render");
        visual.simulate_click(appearance_nav.center(), Modifiers::default());
        visual.update(|window, cx| window.draw(cx).clear(cx));
        let general_nav = visual
            .debug_bounds("settings-nav-page-0")
            .expect("General sidebar page item must render");
        visual.simulate_click(general_nav.center(), Modifiers::default());
        visual.update(|window, cx| window.draw(cx).clear(cx));

        let theme_anchor = visual
            .debug_bounds(theme_nav_sel)
            .expect("Appearance -> Theme sidebar anchor must render");
        visual.simulate_click(theme_anchor.center(), Modifiers::default());
        visual.update(|window, cx| window.draw(cx).clear(cx));
        cx.run_until_parked();
        visual.update(|window, cx| window.draw(cx).clear(cx));

        let lang_top = visual
            .debug_bounds(lang_sel)
            .expect("Appearance -> Language group must render")
            .top();
        let theme_top = visual
            .debug_bounds(theme_sel)
            .expect("Appearance -> Theme group must render")
            .top();
        assert!(
            lang_top < px(0.) && theme_top < px(200.),
            "cross-page jump to Appearance -> Theme must scroll Theme to the top (lang_top={lang_top:?}, theme_top={theme_top:?})"
        );
        rust_i18n::set_locale("en");
    }

    #[gpui::test]
    fn popups_page_renders_events_advanced_rules_and_layout(cx: &mut TestAppContext) {
        use gpui::{AppContext as _, px, size};

        let _locale = LOCALE_LOCK.lock().unwrap();
        rust_i18n::set_locale("en");
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::ui::theme::register_builtin_themes(cx);
            let mut config = Config::ephemeral();
            config.app_settings.hud_advanced_mode = true;
            let (commands, _) = tokio::sync::mpsc::unbounded_channel();
            let state = cx.new(|_| {
                AppState::new(Sources::in_memory(config, &AssetResolver::new(), commands))
            });
            AppState::set_global(state, cx);
        });

        let handle = cx.open_window(size(px(920.), px(640.)), |window, cx| {
            let settings = cx.new(|cx| SettingsView::new(SettingsPage::Popups, window, cx));
            gpui_kit::component::Root::new(settings, window, cx)
        });
        let mut visual = VisualTestContext::from_window(handle.into(), cx);
        visual.update(|window, cx| window.draw(cx).clear(cx));

        assert!(
            visual.debug_bounds("settings-page-1").is_some(),
            "Popups settings page must render at index 1"
        );
        assert!(
            visual.debug_bounds("settings-group-1-0").is_some(),
            "Popup events group must render"
        );
        assert!(
            visual.debug_bounds("hud-advanced-rules-editor").is_some(),
            "Advanced custom popup rules editor must expand when enabled"
        );
        assert!(
            visual.debug_bounds("settings-group-1-2").is_some(),
            "Popup layout group must render"
        );
        rust_i18n::set_locale("en");
    }

    #[cfg(any(target_os = "macos", target_os = "windows"))]
    #[gpui::test]
    fn tray_menu_page_renders_structure_and_live_preview(cx: &mut TestAppContext) {
        use gpui::{AppContext as _, px, size};

        let _locale = LOCALE_LOCK.lock().unwrap();
        rust_i18n::set_locale("en");
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::ui::theme::register_builtin_themes(cx);
            let (commands, _) = tokio::sync::mpsc::unbounded_channel();
            let state = cx.new(|_| {
                AppState::new(Sources::in_memory(
                    Config::ephemeral(),
                    &AssetResolver::new(),
                    commands,
                ))
            });
            AppState::set_global(state, cx);
        });

        let handle = cx.open_window(size(px(920.), px(640.)), |window, cx| {
            let settings = cx.new(|cx| SettingsView::new(SettingsPage::TrayMenu, window, cx));
            gpui_kit::component::Root::new(settings, window, cx)
        });
        let mut visual = VisualTestContext::from_window(handle.into(), cx);
        visual.update(|window, cx| window.draw(cx).clear(cx));

        assert!(
            visual.debug_bounds("settings-page-2").is_some(),
            "Tray menu settings page must render at index 2"
        );
        assert!(
            visual.debug_bounds("tray-tooltip-editor").is_some(),
            "Tray mouseover tooltip editor must render"
        );
        assert!(
            visual.debug_bounds("tray-tooltip-structure-list").is_some(),
            "Active tray tooltip structure list must render"
        );
        assert!(
            visual.debug_bounds("tray-tooltip-live-preview").is_some(),
            "Live Windows 11 mouseover tooltip preview card must render"
        );
        assert!(
            visual.debug_bounds("tray-menu-editor").is_some(),
            "Tray menu editor must render"
        );
        assert!(
            visual.debug_bounds("tray-menu-structure-list").is_some(),
            "Active tray menu structure list must render"
        );
        assert!(
            visual.debug_bounds("tray-live-preview").is_some(),
            "Live Fluent 2 tray menu mini-preview must render"
        );
        rust_i18n::set_locale("en");
    }

    #[gpui::test]
    fn developer_page_renders_controls_and_persists_toggle(cx: &mut TestAppContext) {
        use gpui::{AppContext as _, px, size};

        let _locale = LOCALE_LOCK.lock().unwrap();
        rust_i18n::set_locale("en");
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::ui::theme::register_builtin_themes(cx);
            let (commands, _) = tokio::sync::mpsc::unbounded_channel();
            let state = cx.new(|_| {
                AppState::new(Sources::in_memory(
                    Config::ephemeral(),
                    &AssetResolver::new(),
                    commands,
                ))
            });
            AppState::set_global(state, cx);
        });

        let handle = cx.open_window(size(px(920.), px(640.)), |window, cx| {
            let settings = cx.new(|cx| SettingsView::new(SettingsPage::Developer, window, cx));
            gpui_kit::component::Root::new(settings, window, cx)
        });
        let mut visual = VisualTestContext::from_window(handle.into(), cx);
        visual.update(|window, cx| window.draw(cx).clear(cx));

        assert!(
            visual.debug_bounds("developer-open-custom-dir").is_some(),
            "Developer page must render Open folder button for custom_hardware"
        );
        assert!(
            visual.debug_bounds("developer-import-pack").is_some(),
            "Developer page must render Import hardware pack (.zip) button"
        );

        visual.update(|_, cx| {
            assert!(
                !AppState::try_read(cx)
                    .unwrap()
                    .app_settings()
                    .developer_mode
            );
            AppState::apply(cx, |state| state.commit_developer_mode(true));
            assert!(
                AppState::try_read(cx)
                    .unwrap()
                    .app_settings()
                    .developer_mode
            );
        });
        rust_i18n::set_locale("en");
    }

    #[gpui::test]
    fn settings_sidebar_places_developer_and_about_at_end_with_separators_and_unified_updates(
        cx: &mut TestAppContext,
    ) {
        use gpui::{AppContext as _, px, size};

        let _locale = LOCALE_LOCK.lock().unwrap();
        rust_i18n::set_locale("en");
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::ui::theme::register_builtin_themes(cx);
            let (commands, _) = tokio::sync::mpsc::unbounded_channel();
            let state = cx.new(|_| {
                AppState::new(Sources::in_memory(
                    Config::ephemeral(),
                    &AssetResolver::new(),
                    commands,
                ))
            });
            AppState::set_global(state, cx);
        });

        let handle = cx.open_window(size(px(960.), px(720.)), |window, cx| {
            let settings = cx.new(|cx| SettingsView::new(SettingsPage::About, window, cx));
            gpui_kit::component::Root::new(settings, window, cx)
        });
        let mut visual = VisualTestContext::from_window(handle.into(), cx);
        visual.update(|window, cx| window.draw(cx).clear(cx));

        let dev_ix = SettingsPage::Developer.index();
        let about_ix = SettingsPage::About.index();
        assert_eq!(about_ix, dev_ix + 1);

        let (last_regular_sel, dev_sel, about_sel, about_sub_sel, past_end_sel) =
            if cfg!(target_os = "macos") {
                (
                    "settings-nav-page-7",
                    "settings-nav-page-8",
                    "settings-nav-page-9",
                    "settings-nav-group-9-0",
                    "settings-nav-page-10",
                )
            } else {
                (
                    "settings-nav-page-5",
                    "settings-nav-page-6",
                    "settings-nav-page-7",
                    "settings-nav-group-7-0",
                    "settings-nav-page-8",
                )
            };

        let last_regular_bounds = visual
            .debug_bounds(last_regular_sel)
            .expect("last standard sidebar item before Developer must render");
        let sep_before_dev = visual
            .debug_bounds("settings-nav-separator-0")
            .expect("separator before Developer must render");
        let dev_bounds = visual
            .debug_bounds(dev_sel)
            .expect("Developer sidebar item must render");
        let sep_before_about = visual
            .debug_bounds("settings-nav-separator-1")
            .expect("separator before About must render");
        let about_bounds = visual
            .debug_bounds(about_sel)
            .expect("About sidebar item must render");

        assert!(
            last_regular_bounds.bottom() <= sep_before_dev.top()
                && sep_before_dev.bottom() <= dev_bounds.top()
                && dev_bounds.bottom() <= sep_before_about.top()
                && sep_before_about.bottom() <= about_bounds.top(),
            "sidebar order must end with [other entries] -> separator -> Developer -> separator -> About"
        );
        assert!(
            visual.debug_bounds("settings-nav-separator-2").is_none(),
            "no extra third separator may render"
        );
        assert!(
            visual.debug_bounds(about_sub_sel).is_none(),
            "About must not render any sidebar sub-entries"
        );
        assert!(
            visual.debug_bounds(past_end_sel).is_none(),
            "About must always be the final sidebar entry"
        );

        // Unified About page must expose both About actions and Updates controls.
        assert!(visual.debug_bounds("update-hero-action").is_some());
        assert!(visual.debug_bounds("update-hero-message").is_some());
        assert!(visual.debug_bounds("update-channel-stable").is_some());
        assert!(visual.debug_bounds("update-channel-beta").is_some());
        assert!(visual.debug_bounds("about-copy-diagnostics").is_some());
        rust_i18n::set_locale("en");
    }
}
