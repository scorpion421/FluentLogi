//! Per-application profiles shared by device feature editors.

mod catalog;
mod picker;
mod shell;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::rc::Rc;

use gpui::{App, Entity, ParentElement, Styled, Window, div, px};
use gpui_kit::component::{
    WindowExt as _, button::ButtonVariant, dialog::DialogButtonProps, h_flex,
};
use openlogi_core::app::{AppAliases, profile_key_for};
use openlogi_core::binding::strip_windows_verbatim_prefix;

pub(crate) use self::catalog::{AppCatalogPicker, ProfileIconCache};
use self::shell::ProfileScopeShell;
use crate::state::{AppState, DeviceKey};
use crate::ui::theme::{self, Typography as _};

/// Process-wide handle to the main window's warmed [`AppCatalogPicker`] and
/// [`ProfileIconCache`] so binding and workflow editors can open the
/// `Installed apps` picker without spawning duplicate OS catalog scans.
#[derive(Clone)]
pub(crate) struct SharedAppCatalog {
    pub catalog: Entity<AppCatalogPicker>,
    pub icons: ProfileIconCache,
}

impl gpui::Global for SharedAppCatalog {}

/// Target scope for 1-click `Scan installed apps...` starter onboarding inside
/// the `+ Add app` popover.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum StarterScanScope {
    #[default]
    None,
    TargetDevice,
    ActionRing,
}

#[derive(Clone)]
pub(super) struct ProfileChoice {
    /// The profile key: an application identifier, or `app:<alias>`.
    pub(super) app: String,
    pub(super) name: String,
    /// The application identifier whose icon stands for the profile: the key
    /// itself, or the first identifier its alias lists on this platform.
    pub(super) icon: String,
    pub(super) persisted: bool,
}

impl ProfileChoice {
    /// A not-yet-saved profile for an application keyed by its identifier.
    pub(super) fn application(app: String, name: String) -> Self {
        Self {
            icon: app.clone(),
            app,
            name,
            persisted: false,
        }
    }
}

/// Which applications already run under one of an editor's saved profiles,
/// matched the way the agent matches them - so the picker never offers an
/// application whose profile tab is already the one that applies to it.
pub(super) struct ProfileCoverage {
    /// The saved profiles, by key.
    profiles: BTreeMap<String, ProfileChoice>,
    aliases: AppAliases,
}

impl ProfileCoverage {
    fn new(profiles: &[ProfileChoice], aliases: &AppAliases) -> Self {
        Self {
            profiles: profiles
                .iter()
                .map(|profile| (profile.app.clone(), profile.clone()))
                .collect(),
            aliases: aliases.clone(),
        }
    }

    fn covers(&self, app: &str) -> bool {
        profile_key_for(&self.profiles, &self.aliases, app).is_some()
    }
}

pub(super) enum CatalogPresentation {
    Loading,
    Ready(Vec<ProfileChoice>),
    Failed,
}

pub(super) struct AddAppChoices {
    pub(super) recent: Vec<ProfileChoice>,
    pub(super) catalog: CatalogPresentation,
}

pub(super) struct ProfileScopeModel {
    pub(super) editing_app: Option<String>,
    pub(super) profiles: Vec<ProfileChoice>,
    pub(super) choices: AddAppChoices,
}

type SelectProfile = dyn Fn(Option<String>, &mut App);
type ChangeProfile = dyn Fn(ProfileChoice, &mut Window, &mut App);

/// Feature-owned behavior invoked by the profile selector shell.
#[derive(Clone)]
pub(super) struct ProfileScopeActions {
    select: Rc<SelectProfile>,
    reset: Rc<ChangeProfile>,
    remove: Rc<ChangeProfile>,
    remove_all: Rc<ChangeProfile>,
}

impl ProfileScopeActions {
    fn new(
        select: impl Fn(Option<String>, &mut App) + 'static,
        reset: impl Fn(ProfileChoice, &mut Window, &mut App) + 'static,
        remove: impl Fn(ProfileChoice, &mut Window, &mut App) + 'static,
        remove_all: impl Fn(ProfileChoice, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            select: Rc::new(select),
            reset: Rc::new(reset),
            remove: Rc::new(remove),
            remove_all: Rc::new(remove_all),
        }
    }

    pub(super) fn select(&self, app: Option<String>, cx: &mut App) {
        (self.select)(app, cx);
    }

    pub(super) fn reset(&self, profile: ProfileChoice, window: &mut Window, cx: &mut App) {
        (self.reset)(profile, window, cx);
    }

    pub(super) fn remove(&self, profile: ProfileChoice, window: &mut Window, cx: &mut App) {
        (self.remove)(profile, window, cx);
    }

    pub(super) fn remove_all(&self, profile: ProfileChoice, window: &mut Window, cx: &mut App) {
        (self.remove_all)(profile, window, cx);
    }
}

/// Build the Buttons workspace's profile selector.
pub(crate) fn button_profile_scope_bar(
    icons: &ProfileIconCache,
    catalog: &Entity<AppCatalogPicker>,
    cx: &mut App,
) -> Option<ProfileScopeShell> {
    let state = AppState::try_read(cx)?;
    if !state.current_device_is_persistent() {
        return None;
    }
    let key = state.current_record()?.device_key();
    let reset_key = key.clone();
    let remove_all_key = key.clone();
    let editing_app = state.editing_app().map(str::to_string);
    let can_reset_default =
        editing_app.is_none() && state.has_custom_bindings_in_current_scope(false);
    let saved: Vec<&str> = state.app_profiles().map(|(app, _)| app).collect();
    let (profiles, coverage) = scope_profiles(state, &saved, editing_app.as_deref());
    let recent_apps: Vec<(String, String)> = state
        .recent_apps()
        .map(|(app, name)| (app.to_string(), name.to_string()))
        .collect();
    let model = profile_scope_model(editing_app, profiles, &coverage, &recent_apps, catalog, cx);
    let actions = ProfileScopeActions::new(
        |app, cx| {
            AppState::apply(cx, |state| state.set_editing_app(app));
        },
        move |profile, window, cx| {
            ProfileCommand::ResetButtons.confirm(&reset_key, &profile, window, cx);
        },
        move |profile, window, cx| {
            ProfileCommand::RemoveButtons.confirm(&key, &profile, window, cx);
        },
        move |profile, window, cx| {
            ProfileCommand::RemoveAll.confirm(&remove_all_key, &profile, window, cx);
        },
    );

    Some(
        ProfileScopeShell::new(
            "button-profile",
            model,
            catalog.clone(),
            icons.clone(),
            actions,
        )
        .with_starter_scan_scope(StarterScanScope::TargetDevice)
        .when_reset_default(can_reset_default, |window, cx| {
            confirm_reset_scope_bindings(false, window, cx);
        }),
    )
}

/// Build the Actions Ring workspace's independent profile selector.
pub(crate) fn action_ring_profile_scope_bar(
    icons: &ProfileIconCache,
    catalog: &Entity<AppCatalogPicker>,
    cx: &mut App,
) -> Option<ProfileScopeShell> {
    let state = AppState::try_read(cx)?;
    if !state.editing_shared_action_ring_scope() && !state.current_device_is_persistent() {
        return None;
    }
    let key = state.action_ring_profile_target_key()?;
    let reset_key = key.clone();
    let remove_all_key = key.clone();
    let editing_app = state.editing_action_ring_app().map(str::to_string);
    let ring = state.current_action_ring();
    let saved: Vec<&str> = ring.per_app.keys().map(String::as_str).collect();
    let (profiles, coverage) = scope_profiles(state, &saved, editing_app.as_deref());
    let recent_apps: Vec<(String, String)> = state
        .recent_apps()
        .map(|(app, name)| (app.to_string(), name.to_string()))
        .collect();
    let model = profile_scope_model(editing_app, profiles, &coverage, &recent_apps, catalog, cx);
    let actions = ProfileScopeActions::new(
        |app, cx| {
            AppState::apply(cx, |state| state.set_editing_action_ring_app(app));
        },
        move |profile, window, cx| {
            ProfileCommand::ResetRing.confirm(&reset_key, &profile, window, cx);
        },
        move |profile, window, cx| {
            ProfileCommand::RemoveRing.confirm(&key, &profile, window, cx);
        },
        move |profile, window, cx| {
            ProfileCommand::RemoveAll.confirm(&remove_all_key, &profile, window, cx);
        },
    );

    Some(
        ProfileScopeShell::new(
            "action-ring-profile",
            model,
            catalog.clone(),
            icons.clone(),
            actions,
        )
        .with_starter_scan_scope(StarterScanScope::ActionRing),
    )
}

/// Build an installed-application picker popover that passes the chosen
/// application identifier to `on_pick`, excluding already-configured patterns.
pub(crate) fn app_pattern_picker_popover(
    id_base: &'static str,
    existing_patterns: &[String],
    catalog: &Entity<AppCatalogPicker>,
    icons: &ProfileIconCache,
    on_pick: impl Fn(String, &mut App) + 'static,
    pal: theme::Palette,
    cx: &mut App,
) -> impl gpui::IntoElement {
    let existing_normalized: HashSet<String> = existing_patterns
        .iter()
        .map(|pattern| openlogi_core::app::normalize_app_pattern(pattern))
        .filter(|pattern| !pattern.is_empty())
        .collect();
    let recent_apps: Vec<(String, String)> =
        AppState::try_read(cx).map_or_else(Vec::new, |state| {
            state
                .recent_apps()
                .map(|(app, name)| (app.to_string(), name.to_string()))
                .collect()
        });
    let observed_ids: HashSet<String> = recent_apps.iter().map(|(app, _)| app.clone()).collect();
    let recent: Vec<ProfileChoice> = recent_apps
        .into_iter()
        .filter(|(app, _)| {
            !existing_normalized.contains(&openlogi_core::app::normalize_app_pattern(app))
        })
        .map(|(app, name)| ProfileChoice::application(app, name))
        .collect();
    let catalog_presentation = catalog.read(cx).available_profiles(&observed_ids, |app| {
        observed_ids.contains(app)
            || existing_normalized.contains(&openlogi_core::app::normalize_app_pattern(app))
    });
    let choices = AddAppChoices {
        recent,
        catalog: catalog_presentation,
    };
    let actions = ProfileScopeActions::new(
        move |selected, cx| {
            if let Some(app) = selected {
                on_pick(app, cx);
            }
        },
        |_, _, _| {},
        |_, _, _| {},
        |_, _, _| {},
    );
    picker::pattern_picker_popover(
        id_base,
        choices,
        catalog.clone(),
        icons.clone(),
        actions,
        pal,
    )
}

/// Build an `Installed apps` picker popover for launching applications,
/// passing `(launch_path, display_name, window, cx)` when an entry is clicked.
pub(crate) fn launch_app_picker_popover<F>(
    id_base: &'static str,
    catalog: &Entity<AppCatalogPicker>,
    icons: &ProfileIconCache,
    on_pick: F,
    pal: theme::Palette,
    cx: &mut App,
) -> impl gpui::IntoElement + use<F>
where
    F: Fn(String, String, &mut Window, &mut App) + 'static,
{
    let full_catalog = catalog.read(cx).available_launch_targets(&HashSet::new());
    let catalog_by_lower: HashMap<String, (String, String)> = match &full_catalog {
        CatalogPresentation::Ready(entries) => entries
            .iter()
            .map(|entry| {
                (
                    entry.app.to_lowercase(),
                    (entry.app.clone(), entry.name.clone()),
                )
            })
            .collect(),
        CatalogPresentation::Loading | CatalogPresentation::Failed => HashMap::new(),
    };
    let raw_recent: Vec<(String, String)> =
        AppState::try_read(cx).map_or_else(Vec::new, |state| {
            state
                .recent_apps()
                .filter(|(app, _)| app.contains('\\') || app.contains('/'))
                .map(|(app, name)| (app.to_string(), name.to_string()))
                .collect()
        });
    let mut seen_recent = HashSet::new();
    let mut recent = Vec::new();
    for (raw_app, raw_name) in raw_recent {
        let (path, name) = normalize_recent_launch_choice(&raw_app, &raw_name, &catalog_by_lower);
        if seen_recent.insert(path.to_lowercase()) {
            recent.push(ProfileChoice::application(path, name));
        }
    }
    let catalog_presentation = match full_catalog {
        CatalogPresentation::Ready(entries) => CatalogPresentation::Ready(
            entries
                .into_iter()
                .filter(|entry| !seen_recent.contains(&entry.app.to_lowercase()))
                .collect(),
        ),
        other @ (CatalogPresentation::Loading | CatalogPresentation::Failed) => other,
    };
    let choices = AddAppChoices {
        recent,
        catalog: catalog_presentation,
    };
    picker::launch_app_picker_popover(
        id_base,
        choices,
        catalog.clone(),
        icons.clone(),
        Rc::new(on_pick),
        pal,
    )
}

fn normalize_recent_launch_choice(
    raw_app: &str,
    raw_name: &str,
    catalog_by_lower: &HashMap<String, (String, String)>,
) -> (String, String) {
    let clean = strip_windows_verbatim_prefix(raw_app.trim());
    let lower = clean.to_lowercase();
    if let Some((catalog_path, catalog_name)) = catalog_by_lower.get(&lower) {
        return (catalog_path.clone(), catalog_name.clone());
    }
    if lower.contains(r"\windowsapps\")
        && let Some(alias) = resolve_windowsapps_launch_alias(clean.as_ref())
    {
        return (alias, raw_name.to_owned());
    }
    (prettify_windows_path_casing(clean.as_ref()), raw_name.to_owned())
}

fn resolve_windowsapps_launch_alias(path: &str) -> Option<String> {
    let file_name = path
        .rsplit(['\\', '/'])
        .find(|part| !part.is_empty())?;
    let local_app_data = std::env::var_os("LOCALAPPDATA").map(std::path::PathBuf::from);
    let system_root = std::env::var_os("SystemRoot").map(std::path::PathBuf::from);
    resolve_windowsapps_launch_alias_in(
        file_name,
        local_app_data.as_deref(),
        system_root.as_deref(),
    )
}

fn resolve_windowsapps_launch_alias_in(
    file_name: &str,
    local_app_data: Option<&Path>,
    system_root: Option<&Path>,
) -> Option<String> {
    if let Some(local) = local_app_data {
        let alias = local.join("Microsoft").join("WindowsApps").join(file_name);
        if std::fs::symlink_metadata(&alias).is_ok_and(|meta| !meta.is_dir()) {
            return Some(strip_windows_verbatim_prefix(&alias.display().to_string()).into_owned());
        }
    }
    if file_name.eq_ignore_ascii_case("calculatorapp.exe")
        && let Some(root) = system_root
    {
        let calc = root.join("System32").join("calc.exe");
        if std::fs::symlink_metadata(&calc).is_ok_and(|meta| !meta.is_dir()) {
            return Some(strip_windows_verbatim_prefix(&calc.display().to_string()).into_owned());
        }
    }
    None
}

fn prettify_windows_path_casing(path: &str) -> String {
    let bytes = path.as_bytes();
    if bytes.len() < 3 || !bytes[0].is_ascii_alphabetic() || bytes[1] != b':' || bytes[2] != b'\\' {
        return path.to_owned();
    }
    let drive = bytes[0].to_ascii_uppercase() as char;
    let rest = &path[2..];
    for (needle, pretty) in [
        (r"\program files (x86)\", r"\Program Files (x86)\"),
        (r"\program files\", r"\Program Files\"),
        (r"\windows\system32\", r"\Windows\System32\"),
        (r"\windows\", r"\Windows\"),
        (r"\users\", r"\Users\"),
    ] {
        if rest.len() >= needle.len() && rest[..needle.len()].eq_ignore_ascii_case(needle) {
            return format!("{drive}:{pretty}{}", &rest[needle.len()..]);
        }
    }
    format!("{drive}:{rest}")
}

/// An editor's profile tabs - its `saved` profile keys, plus the unsaved
/// draft for `editing_app` when it has none - and what the saved ones cover.
fn scope_profiles(
    state: &AppState,
    saved: &[&str],
    editing_app: Option<&str>,
) -> (Vec<ProfileChoice>, ProfileCoverage) {
    let mut profiles: Vec<ProfileChoice> = saved
        .iter()
        .map(|app| profile_choice(state, app, true))
        .collect();
    let coverage = ProfileCoverage::new(&profiles, state.app_aliases());
    if let Some(app) = editing_app
        && !saved.contains(&app)
    {
        profiles.push(profile_choice(state, app, false));
    }
    (profiles, coverage)
}

/// The tab for the profile keyed `key`, named and illustrated the way the user
/// knows the application.
fn profile_choice(state: &AppState, key: &str, persisted: bool) -> ProfileChoice {
    let icon = state
        .app_aliases()
        .for_profile_key(key)
        .and_then(|(_, alias)| alias.identifiers_here().first())
        .map_or(key, String::as_str);
    ProfileChoice {
        app: key.to_string(),
        name: profile_name(state, key),
        icon: icon.to_string(),
        persisted,
    }
}

/// What the UI calls the profile keyed `key`: an alias's `name`, else the name
/// the agent reported for an application the profile applies to, else the
/// alias name, or for any other key a name derived from the identifier.
pub(crate) fn profile_name(state: &AppState, key: &str) -> String {
    let alias = state.app_aliases().for_profile_key(key);
    alias
        .and_then(|(_, alias)| alias.display_name())
        .or_else(|| state.recent_app_name(key))
        .map_or_else(
            || alias.map_or_else(|| friendly_app_name(key), |(name, _)| name.to_string()),
            str::to_string,
        )
}

fn profile_scope_model(
    editing_app: Option<String>,
    mut profiles: Vec<ProfileChoice>,
    coverage: &ProfileCoverage,
    recent_apps: &[(String, String)],
    catalog: &Entity<AppCatalogPicker>,
    cx: &mut App,
) -> ProfileScopeModel {
    profiles.sort_by_key(|profile| profile.name.to_lowercase());

    let persisted_ids: HashSet<String> = profiles
        .iter()
        .filter(|profile| profile.persisted)
        .map(|profile| profile.app.clone())
        .collect();
    let observed_ids: HashSet<String> = recent_apps.iter().map(|(app, _)| app.clone()).collect();
    let available_recent: Vec<ProfileChoice> = recent_apps
        .iter()
        .filter(|(app, _)| !coverage.covers(app) && editing_app.as_deref() != Some(app.as_str()))
        .map(|(app, name)| ProfileChoice::application(app.clone(), name.clone()))
        .collect();
    let mut unavailable = persisted_ids;
    unavailable.extend(observed_ids.iter().cloned());
    unavailable.extend(editing_app.iter().cloned());
    catalog.update(cx, |picker, cx| {
        for profile in &profiles {
            picker.ensure_icon(&profile.icon, cx);
        }
    });
    let catalog_presentation = catalog.read(cx).available_profiles(&observed_ids, |app| {
        unavailable.contains(app) || coverage.covers(app)
    });
    let choices = AddAppChoices {
        recent: available_recent,
        catalog: catalog_presentation,
    };
    ProfileScopeModel {
        editing_app,
        profiles,
        choices,
    }
}

/// Open a confirmation dialog to reset every customized binding in the
/// currently open editing scope (Default profile factory reset, G-Shift layer
/// reset, open App profile reset, or global F-row fallback reset).
pub(crate) fn confirm_reset_scope_bindings(global_f_row: bool, window: &mut Window, cx: &mut App) {
    let app_name = if global_f_row {
        None
    } else {
        AppState::try_read(cx).and_then(|state| {
            if let Some(app) = state.editing_app() {
                Some(profile_name(state, app))
            } else if state.binding_layer() == crate::state::BindingLayer::GShift {
                let key = if state.current_gaming_layout().is_some() {
                    "actions.g_shift"
                } else {
                    "actions.mx_shift"
                };
                Some(tr!(key).to_string())
            } else {
                None
            }
        })
    };
    window.open_alert_dialog(cx, move |alert, _, _| {
        let (title, description, ok_text) = if let Some(name) = &app_name {
            (
                tr!("profiles.reset_profile_question", app => name.clone()),
                tr!("profiles.reset_buttons_description"),
                tr!("profiles.reset_profile"),
            )
        } else {
            (
                tr!("profiles.reset_all_bindings_question"),
                tr!("profiles.reset_all_bindings_description"),
                tr!("profiles.reset_all_bindings"),
            )
        };
        alert
            .title(title)
            .description(description)
            .button_props(
                DialogButtonProps::default()
                    .ok_text(ok_text)
                    .ok_variant(ButtonVariant::Danger)
                    .cancel_text(tr!("common.cancel"))
                    .show_cancel(true),
            )
            .on_ok(move |_event, _window, cx| {
                AppState::apply(cx, |state| state.reset_current_scope_bindings(global_f_row));
                true
            })
    });
}

/// Profile inheritance and active-app context shown above the device canvas.
pub(crate) fn profile_canvas_status(cx: &App) -> Option<gpui::Div> {
    let pal = theme::palette(cx);
    let state = AppState::try_read(cx)?;
    if !state.current_device_is_persistent() {
        return None;
    }
    let editing_app = state.editing_app().map(|app| profile_name(state, app));
    let override_count = state.editing_app_overrides().map_or(0, BTreeMap::len);
    let summary = profile_summary(editing_app.as_deref(), override_count);
    let active = state
        .active_profile_name()
        .map_or_else(|| tr!("common.default"), gpui::SharedString::from);

    Some(
        h_flex()
            .flex_none()
            .w_full()
            .items_start()
            .gap_3()
            .px_4()
            .pt_4()
            .text_caption()
            .text_color(pal.text_muted)
            .child(div().flex_1().min_w_0().child(summary))
            .child(
                div()
                    .flex_none()
                    .max_w(px(240.))
                    .truncate()
                    .child(tr!("profiles.active_profile_value", profile => active)),
            ),
    )
}

fn profile_summary(editing_app: Option<&str>, override_count: usize) -> gpui::SharedString {
    let Some(app) = editing_app else {
        return tr!("profiles.default_bindings_description");
    };
    match override_count {
        0 => tr!(
            "profiles.app_profile_no_overrides",
            app => app
        ),
        1 => tr!(
            "profiles.app_profile_single_override",
            app => app
        ),
        count => tr!(
            "profiles.app_profile_override_count",
            app => app,
            count => count
        ),
    }
}

#[derive(Clone, Copy)]
enum ProfileCommand {
    ResetButtons,
    RemoveButtons,
    ResetRing,
    RemoveRing,
    RemoveAll,
}

impl ProfileCommand {
    fn apply(self, key: &DeviceKey, app: &str, cx: &mut App) {
        AppState::apply(cx, |state| match self {
            Self::ResetButtons => state.reset_app_profile(key, app),
            Self::RemoveButtons => state.remove_app_profile(key, app),
            Self::ResetRing => state.reset_action_ring_profile(key, app),
            Self::RemoveRing => state.remove_action_ring_profile(key, app),
            Self::RemoveAll => state.remove_all_app_profiles(key, app),
        });
    }

    fn confirm(self, key: &DeviceKey, profile: &ProfileChoice, window: &mut Window, cx: &mut App) {
        // A draft in this editor may still have saved settings in the other.
        if !profile.persisted && !matches!(self, Self::RemoveAll) {
            self.apply(key, &profile.app, cx);
            return;
        }
        let key = key.clone();
        let app = profile.app.clone();
        let name = profile.name.clone();
        let reset = matches!(self, Self::ResetButtons | Self::ResetRing);
        window.open_alert_dialog(cx, move |alert, _, _| {
            let key = key.clone();
            let app = app.clone();
            let question = if matches!(self, Self::RemoveAll) {
                tr!("profiles.remove_all_profiles_question", app => name.clone())
            } else if reset {
                tr!("profiles.reset_profile_question", app => name.clone())
            } else {
                tr!("profiles.remove_profile_question", app => name.clone())
            };
            let description = match self {
                Self::ResetButtons => tr!("profiles.reset_buttons_description"),
                Self::RemoveButtons => tr!("profiles.remove_buttons_description"),
                Self::ResetRing => tr!("profiles.reset_ring_description"),
                Self::RemoveRing => tr!("profiles.remove_ring_description"),
                Self::RemoveAll => tr!("profiles.remove_all_profiles_description"),
            };
            alert
                .title(question)
                .description(description)
                .button_props(
                    DialogButtonProps::default()
                        .ok_text(if matches!(self, Self::RemoveAll) {
                            tr!("profiles.remove_all_profiles")
                        } else if reset {
                            tr!("profiles.reset_profile")
                        } else {
                            tr!("profiles.remove_profile")
                        })
                        .ok_variant(ButtonVariant::Danger)
                        .cancel_text(tr!("common.cancel"))
                        .show_cancel(true),
                )
                .on_ok(move |_event, _window, cx| {
                    self.apply(&key, &app, cx);
                    true
                })
        });
    }
}

/// Derive a readable fallback from a profile identifier when the agent has not
/// reported that application in this session. The identifier remains the
/// matching key; only its last human-shaped component is presented.
fn friendly_app_name(identifier: &str) -> String {
    let path = identifier.strip_prefix("exe:").unwrap_or(identifier);
    // The Windows identifier is the full executable path with no `exe:`
    // prefix (see `openlogi-hook`'s `ForegroundApp::id`), so a path
    // separator or a `.exe` suffix marks a path even without that prefix -
    // otherwise the dot rule below returns "exe" for every Windows app.
    if path.contains(['/', '\\']) || path.to_ascii_lowercase().ends_with(".exe") {
        let name = path
            .rsplit(['/', '\\'])
            .find(|part| !part.is_empty())
            .unwrap_or(path);
        let windows_path = path.contains('\\')
            || matches!(path.as_bytes(), [b'a'..=b'z' | b'A'..=b'Z', b':', b'/', ..]);
        if windows_path {
            // Match the Windows foreground producer when its cached display name is absent.
            return std::path::Path::new(name).file_stem().map_or_else(
                || name.to_string(),
                |stem| stem.to_string_lossy().into_owned(),
            );
        }
        let stem = name
            .rsplit_once('.')
            .filter(|(_, extension)| extension.eq_ignore_ascii_case("exe"))
            .map_or(name, |(stem, _)| stem);
        return stem.to_string();
    }
    identifier
        .rsplit('.')
        .find(|part| !part.is_empty())
        .unwrap_or(identifier)
        .to_string()
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::{
        friendly_app_name, normalize_recent_launch_choice, resolve_windowsapps_launch_alias_in,
    };

    #[test]
    fn recent_launch_choices_upgrade_from_catalog_strip_verbatim_and_prettify_roots() {
        let catalog = HashMap::from([(
            r"c:\program files\mozilla firefox\firefox.exe".to_owned(),
            (
                r"C:\Program Files\Mozilla Firefox\firefox.exe".to_owned(),
                "Firefox".to_owned(),
            ),
        )]);
        assert_eq!(
            normalize_recent_launch_choice(
                r"c:\program files\mozilla firefox\firefox.exe",
                "firefox",
                &catalog,
            ),
            (
                r"C:\Program Files\Mozilla Firefox\firefox.exe".to_owned(),
                "Firefox".to_owned(),
            )
        );
        assert_eq!(
            normalize_recent_launch_choice(
                r"\\?\c:\windows\explorer.exe",
                "explorer",
                &catalog,
            ),
            (r"C:\Windows\explorer.exe".to_owned(), "explorer".to_owned())
        );

        let dir = tempfile::tempdir().expect("tempdir");
        let alias = dir
            .path()
            .join("Microsoft")
            .join("WindowsApps")
            .join("SnippingTool.exe");
        std::fs::create_dir_all(alias.parent().unwrap()).unwrap();
        std::fs::write(&alias, b"").unwrap();
        assert_eq!(
            resolve_windowsapps_launch_alias_in("SnippingTool.exe", Some(dir.path()), None),
            Some(alias.display().to_string())
        );

        let sys_root = dir.path().join("Windows");
        let calc = sys_root.join("System32").join("calc.exe");
        std::fs::create_dir_all(calc.parent().unwrap()).unwrap();
        std::fs::write(&calc, b"").unwrap();
        assert_eq!(
            resolve_windowsapps_launch_alias_in(
                "CalculatorApp.exe",
                Some(dir.path()),
                Some(&sys_root),
            ),
            Some(calc.display().to_string())
        );
    }

    #[test]
    fn profile_identifiers_have_a_readable_fallback() {
        assert_eq!(friendly_app_name("com.google.Chrome"), "Chrome");
        assert_eq!(friendly_app_name("exe:C:\\Tools\\Zed.exe"), "Zed");
    }

    #[test]
    fn a_raw_windows_path_with_no_exe_prefix_still_resolves_to_the_stem() {
        // `ForegroundApp::id` on Windows is the lower-cased full path with no
        // `exe:` prefix - see `openlogi-hook`'s `windows/hook.rs`.
        assert_eq!(
            friendly_app_name(r"c:\program files\sharex\sharex.exe"),
            "sharex"
        );
        assert_eq!(friendly_app_name(r"c:\windows\notepad.exe"), "notepad");
    }

    #[test]
    fn windows_paths_use_the_stem_for_other_executable_extensions() {
        for (identifier, expected) in [
            (r"c:\tools\app.com", "app"),
            (r"c:\tools\鼠标.com", "鼠标"),
            (r"c:\tools\editor.工具", "editor"),
            ("C:/tools/应用.COM", "应用"),
        ] {
            assert_eq!(friendly_app_name(identifier), expected);
        }
    }

    #[test]
    fn unicode_path_components_without_exe_suffix_are_preserved() {
        for (identifier, expected) in [
            ("/opt/apps/鼠标", "鼠标"),
            (r"c:\tools\鼠标", "鼠标"),
            ("/opt/apps/editor.工具", "editor.工具"),
        ] {
            assert_eq!(friendly_app_name(identifier), expected);
        }
    }

    #[test]
    fn unicode_executable_names_keep_the_stem_with_case_insensitive_suffixes() {
        for identifier in [r"c:\tools\鼠标.exe", r"exe:C:\Tools\鼠标.ExE", "鼠标.EXE"] {
            assert_eq!(friendly_app_name(identifier), "鼠标");
        }
    }

    mod alias_profiles {
        use openlogi_core::app::ForegroundApp;
        use openlogi_core::config::Config;
        use openlogi_ipc::ForegroundApps;

        use super::super::{profile_name, scope_profiles};
        use crate::services::assets::AssetResolver;
        use crate::state::tests::{KNOWN_MOUSE_KEY, direct_inventory};
        use crate::state::{AppState, Sources};

        /// The known mouse with a Back override under each of `profiles`,
        /// `apps` as its `[apps]` table, and `recent` as the applications the
        /// agent saw in front. Loaded from a file, so a profile naming an
        /// alias `apps` lacks fails here exactly as it does at startup.
        ///
        /// Every alias below lists its identifier under all three platform
        /// fields, in lower case, so the fixture means the same on each host.
        fn state_with(apps: &str, profiles: &[&str], recent: &[(&str, &str)]) -> AppState {
            let mut source = String::from("schema_version = 9\n");
            source.extend(profiles.iter().map(|key| {
                format!(
                    "[devices.\"{KNOWN_MOUSE_KEY}\".per_app_bindings.\"{key}\"]\nBack = \"Undo\"\n"
                )
            }));
            source.push_str(apps);
            let dir = tempfile::tempdir().expect("tempdir");
            let path = dir.path().join(openlogi_core::paths::CONFIG_FILE);
            std::fs::write(&path, source).expect("write config");
            let config = Config::load_from_path(&path).expect("fixture config loads");
            let resolver = AssetResolver::new();
            let (commands, _receiver) = tokio::sync::mpsc::unbounded_channel();
            let mut state = AppState::new(Sources {
                inventories: &[direct_inventory([0xa3, 0x93, 0xca, 0xe0])],
                ..Sources::in_memory(config, &resolver, commands)
            });
            let recent: Vec<ForegroundApp> = recent
                .iter()
                .map(|(id, name)| ForegroundApp {
                    id: (*id).to_string(),
                    display_name: (*name).to_string(),
                })
                .collect();
            let _ = state.set_foreground(ForegroundApps {
                current: recent.first().cloned(),
                recent,
            });
            state
        }

        const EDITOR: &str = "[apps.editor]\nmacos = \"editor-id\"\nlinux = \"editor-id\"\nwindows = \"editor-id\"\n";
        const NAMED_EDITOR: &str = "[apps.editor]\nname = \"Editor\"\nmacos = \"editor-id\"\nlinux = \"editor-id\"\nwindows = \"editor-id\"\n";

        #[test]
        fn an_alias_profile_is_named_and_illustrated_as_its_application() {
            let named = state_with(
                NAMED_EDITOR,
                &["app:editor"],
                &[("editor-id", "Editor Pro")],
            );
            assert_eq!(
                profile_name(&named, "app:editor"),
                "Editor",
                "the alias's own name wins"
            );
            let (profiles, _) = scope_profiles(&named, &["app:editor"], None);
            assert_eq!(profiles.len(), 1);
            assert_eq!(profiles[0].app, "app:editor");
            assert_eq!(
                profiles[0].icon, "editor-id",
                "the icon is the application's, not the alias key's"
            );

            let seen = state_with(EDITOR, &["app:editor"], &[("editor-id", "Editor Pro")]);
            assert_eq!(
                profile_name(&seen, "app:editor"),
                "Editor Pro",
                "an unnamed alias takes the name the agent reported for it here"
            );

            let unseen = state_with(EDITOR, &["app:editor"], &[]);
            assert_eq!(profile_name(&unseen, "app:editor"), "editor");
        }

        #[test]
        fn a_profile_takes_the_name_of_an_application_it_matches_by_executable() {
            // Windows reports the full path; the profile names only the
            // executable, directly or through an alias.
            const TOOL: &str = "[apps.tool]\nmacos = \"exe:tool.exe\"\nlinux = \"exe:tool.exe\"\nwindows = \"exe:tool.exe\"\n";
            let state = state_with(
                TOOL,
                &["app:tool", "exe:tool.exe"],
                &[(r"c:\tools\tool.exe", "Tool")],
            );
            assert_eq!(profile_name(&state, "app:tool"), "Tool");
            assert_eq!(profile_name(&state, "exe:tool.exe"), "Tool");
        }

        #[test]
        fn a_platform_profile_keeps_its_reported_or_derived_name() {
            let state = state_with(
                "",
                &["com.example.Native"],
                &[("com.example.Native", "Native")],
            );
            assert_eq!(profile_name(&state, "com.example.Native"), "Native");
            assert_eq!(profile_name(&state, "com.example.Unseen"), "Unseen");
            let (profiles, _) = scope_profiles(&state, &["com.example.Native"], None);
            assert_eq!(profiles[0].icon, "com.example.Native");
        }

        #[test]
        fn an_application_already_under_a_profile_is_not_offered_again() {
            let state = state_with(
                EDITOR,
                &["app:editor", "exe:tool.exe"],
                &[("editor-id", "Editor"), ("other-id", "Other")],
            );
            let (profiles, coverage) =
                scope_profiles(&state, &["app:editor", "exe:tool.exe"], Some("other-id"));
            assert!(
                coverage.covers("editor-id"),
                "the alias profile is the one Editor runs under"
            );
            assert!(
                coverage.covers(r"c:\tools\tool.exe"),
                "so is the executable profile for a path"
            );
            assert!(
                !coverage.covers("other-id"),
                "an unsaved draft covers nothing yet"
            );
            let draft = profiles
                .iter()
                .find(|profile| profile.app == "other-id")
                .expect("the edited application gets a draft tab");
            assert!(!draft.persisted);
            assert_eq!(draft.name, "Other");
        }
    }
}
