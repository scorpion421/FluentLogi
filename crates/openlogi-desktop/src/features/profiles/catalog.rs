//! Installed-application discovery and icon state for profile UI.

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use appcatalog::{Application, ApplicationIdentity, IdentityKind};
use gpui::{
    AppContext as _, Context, Entity, RenderImage, Subscription, Task, UniformListScrollHandle,
    Window,
};
use gpui_kit::component::input::{InputEvent, InputState};
use openlogi_core::app_discovery::{DetectedInstalledApp, scan_installed_starter_apps};
use openlogi_core::binding::strip_windows_verbatim_prefix;

use super::{CatalogPresentation, ProfileChoice, StarterScanScope};

pub(super) fn starter_scope_status(scope: StarterScanScope, cx: &gpui::App) -> (bool, String) {
    match scope {
        StarterScanScope::None => (false, String::new()),
        StarterScanScope::TargetDevice => crate::state::AppState::try_read(cx)
            .and_then(crate::state::AppState::target_profile_device)
            .map_or_else(|| (false, String::new()), |(key, _)| (true, format!("dev:{key}"))),
        StarterScanScope::ActionRing => crate::state::AppState::try_read(cx)
            .and_then(crate::state::AppState::action_ring_profile_target_key)
            .map_or_else(
                || (false, String::new()),
                |key| (true, format!("ring:{}", key.as_str())),
            ),
    }
}

pub(super) fn is_starter_configured_in_scope(
    scope: StarterScanScope,
    app_key: &str,
    cx: &gpui::App,
) -> bool {
    match scope {
        StarterScanScope::None => false,
        StarterScanScope::TargetDevice => crate::state::AppState::try_read(cx)
            .is_some_and(|state| state.is_starter_app_configured(app_key)),
        StarterScanScope::ActionRing => crate::state::AppState::try_read(cx)
            .is_some_and(|state| state.is_action_ring_starter_app_configured(app_key)),
    }
}

/// Installed application icons are immutable for a GUI session. The store
/// only ever holds finished lookups - [`AppCatalogPicker::ensure_icon`] fills
/// it from the background executor, so a miss renders the monogram fallback
/// and the row repaints when the icon lands. AppKit never runs on the render
/// path.
#[derive(Clone, Default)]
pub(crate) struct ProfileIconCache {
    icons: Rc<RefCell<HashMap<String, Option<Arc<RenderImage>>>>>,
}

impl ProfileIconCache {
    pub(super) fn state(&self, app: &str) -> ApplicationIconState {
        match self.icons.borrow().get(app) {
            Some(Some(icon)) => ApplicationIconState::Ready(icon.clone()),
            Some(None) => ApplicationIconState::Missing,
            None => ApplicationIconState::Loading,
        }
    }
}

/// One application icon as the UI sees it right now. The two icon-less states
/// render differently so an in-flight resolve does not look like a permanent
/// missing icon.
pub(super) enum ApplicationIconState {
    Ready(Arc<RenderImage>),
    Loading,
    Missing,
}

enum CatalogLoad {
    Loading,
    Ready(Vec<Application>),
    Failed,
}

/// Search, expansion, and discovery state for the Add App picker.
///
/// The entity owns the one-shot discovery task so closing the app window
/// cancels work whose result no view can consume. Host enumeration stays on
/// GPUI's background executor and never delays the first paint.
pub(crate) struct AppCatalogPicker {
    search: Entity<InputState>,
    expanded: bool,
    load: CatalogLoad,
    preferred_identity: IdentityKind,
    icons: ProfileIconCache,
    /// One in-flight icon resolve per application; dropping the picker
    /// cancels whatever has not landed yet.
    icon_tasks: HashMap<String, Task<()>>,
    /// Keeps the catalog list's scroll position across repaints and feeds its
    /// scrollbar.
    list_scroll: UniformListScrollHandle,
    /// Installed starter-template applications detected by the latest scan.
    scanned_starter_apps: Option<Vec<DetectedInstalledApp>>,
    /// Profile keys (`app_key`) currently checked for 1-click onboarding.
    selected_starter_keys: BTreeSet<String>,
    /// Target device or ring scope token against which `selected_starter_keys` was seeded.
    starter_scan_scope_token: Option<String>,
    _search_subscription: Subscription,
    _discovery_task: Task<()>,
}

impl AppCatalogPicker {
    pub(crate) fn new(
        icons: ProfileIconCache,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx
            .new(|cx| InputState::new(window, cx).placeholder(tr!("profiles.search_applications")));
        let search_subscription = cx.subscribe(&search, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        let discovery_task = cx.spawn(async move |picker, cx| {
            let discovered = cx
                .background_executor()
                .spawn(async {
                    let runtime_identity = appcatalog::foreground_application()
                        .ok()
                        .flatten()
                        .and_then(|app| app.identities.first().map(ApplicationIdentity::kind));
                    appcatalog::applications().map(|applications| (applications, runtime_identity))
                })
                .await;
            picker
                .update(cx, |picker, cx| {
                    match discovered {
                        Ok((applications, runtime_identity)) => {
                            picker.preferred_identity = preferred_identity_kind(runtime_identity);
                            picker.load = CatalogLoad::Ready(applications);
                        }
                        Err(error) => {
                            tracing::warn!(%error, "failed to load application catalog");
                            picker.load = CatalogLoad::Failed;
                        }
                    }
                    cx.notify();
                })
                .ok();
        });

        Self {
            search,
            expanded: false,
            load: CatalogLoad::Loading,
            preferred_identity: preferred_identity_kind(None),
            icons,
            icon_tasks: HashMap::new(),
            list_scroll: UniformListScrollHandle::new(),
            scanned_starter_apps: None,
            selected_starter_keys: BTreeSet::new(),
            starter_scan_scope_token: None,
            _search_subscription: search_subscription,
            _discovery_task: discovery_task,
        }
    }

    pub(super) fn search(&self) -> Entity<InputState> {
        self.search.clone()
    }

    pub(super) const fn expanded(&self) -> bool {
        self.expanded
    }

    pub(super) fn toggle_expanded(&mut self, cx: &mut Context<Self>) {
        self.expanded = !self.expanded;
        cx.notify();
    }

    pub(super) fn list_scroll(&self) -> UniformListScrollHandle {
        self.list_scroll.clone()
    }

    pub(super) fn clear_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.scanned_starter_apps = None;
        self.selected_starter_keys.clear();
        self.starter_scan_scope_token = None;
        self.search
            .update(cx, |search, cx| search.set_value("", window, cx));
    }

    pub(super) fn scanned_starter_apps(&self) -> Option<&[DetectedInstalledApp]> {
        self.scanned_starter_apps.as_deref()
    }

    pub(super) fn is_starter_selected(&self, app_key: &str) -> bool {
        self.selected_starter_keys.contains(app_key)
    }

    pub(super) fn selected_starter_count(&self) -> usize {
        self.selected_starter_keys.len()
    }

    pub(super) fn sync_starter_scan_scope(
        &mut self,
        scope: StarterScanScope,
        cx: &mut Context<Self>,
    ) {
        let Some(detected) = self.scanned_starter_apps.as_ref() else {
            return;
        };
        let (_, token) = starter_scope_status(scope, cx);
        if self.starter_scan_scope_token.as_deref() == Some(token.as_str()) {
            return;
        }
        self.selected_starter_keys.clear();
        for app in detected {
            if !is_starter_configured_in_scope(scope, &app.app_key, cx) {
                self.selected_starter_keys.insert(app.app_key.clone());
            }
        }
        self.starter_scan_scope_token = Some(token);
        cx.notify();
    }

    pub(super) fn scan_starter_apps(&mut self, scope: StarterScanScope, cx: &mut Context<Self>) {
        let detected = scan_installed_starter_apps();
        let (_, token) = starter_scope_status(scope, cx);
        self.selected_starter_keys.clear();
        for app in &detected {
            if !is_starter_configured_in_scope(scope, &app.app_key, cx) {
                self.selected_starter_keys.insert(app.app_key.clone());
            }
        }
        self.starter_scan_scope_token = Some(token);
        self.scanned_starter_apps = Some(detected);
        cx.notify();
    }

    pub(super) fn toggle_starter_app(&mut self, app_key: &str, cx: &mut Context<Self>) {
        if !self.selected_starter_keys.remove(app_key) {
            self.selected_starter_keys.insert(app_key.to_owned());
        }
        cx.notify();
    }

    pub(super) fn take_selected_starter_apps(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Vec<DetectedInstalledApp> {
        let chosen = self
            .scanned_starter_apps
            .as_ref()
            .map(|detected| {
                detected
                    .iter()
                    .filter(|app| self.selected_starter_keys.contains(&app.app_key))
                    .cloned()
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        self.scanned_starter_apps = None;
        self.selected_starter_keys.clear();
        self.starter_scan_scope_token = None;
        cx.notify();
        chosen
    }

    /// Start a background resolve for `app`'s icon unless one already
    /// finished or is in flight. Each application resolves independently and
    /// repaints on arrival, so a slow icon never holds up the rest.
    pub(super) fn ensure_icon(&mut self, app: &str, cx: &mut Context<Self>) {
        if self.icons.icons.borrow().contains_key(app) || self.icon_tasks.contains_key(app) {
            return;
        }
        let app = app.to_string();
        let task = cx.spawn({
            let app = app.clone();
            async move |picker, cx| {
                let icon = cx
                    .background_executor()
                    .spawn({
                        let app = app.clone();
                        async move { application_icon(&app) }
                    })
                    .await;
                picker
                    .update(cx, |picker, cx| {
                        picker.icons.icons.borrow_mut().insert(app.clone(), icon);
                        picker.icon_tasks.remove(&app);
                        cx.notify();
                    })
                    .ok();
            }
        });
        self.icon_tasks.insert(app, task);
    }

    pub(super) fn icon_state(&self, app: &str) -> ApplicationIconState {
        self.icons.state(app)
    }

    pub(super) fn available_profiles(
        &self,
        observed: &HashSet<String>,
        unavailable: impl Fn(&str) -> bool,
    ) -> CatalogPresentation {
        let applications = match &self.load {
            CatalogLoad::Loading => return CatalogPresentation::Loading,
            CatalogLoad::Ready(applications) => applications,
            CatalogLoad::Failed => return CatalogPresentation::Failed,
        };
        let mut seen = HashSet::new();
        let mut profiles = applications
            .iter()
            .filter_map(|application| {
                let app = identity_for_application(application, observed, self.preferred_identity)?;
                if unavailable(&app) || !seen.insert(app.clone()) {
                    return None;
                }
                Some(ProfileChoice::application(
                    app,
                    display_name_for_application(application),
                ))
            })
            .collect::<Vec<_>>();
        profiles.sort_by(|left, right| {
            left.name
                .to_lowercase()
                .cmp(&right.name.to_lowercase())
                .then_with(|| left.app.cmp(&right.app))
        });
        CatalogPresentation::Ready(profiles)
    }

    pub(super) fn available_launch_targets(
        &self,
        excluded_lowercase_paths: &HashSet<String>,
    ) -> CatalogPresentation {
        let applications = match &self.load {
            CatalogLoad::Loading => return CatalogPresentation::Loading,
            CatalogLoad::Ready(applications) => applications,
            CatalogLoad::Failed => return CatalogPresentation::Failed,
        };
        let mut seen = excluded_lowercase_paths.clone();
        let mut entries = applications
            .iter()
            .filter_map(|application| {
                let path = launch_path_for_application(application)?;
                if !seen.insert(path.to_lowercase()) {
                    return None;
                }
                Some(ProfileChoice::application(
                    path,
                    display_name_for_application(application),
                ))
            })
            .collect::<Vec<_>>();
        entries.sort_by(|left, right| {
            left.name
                .to_lowercase()
                .cmp(&right.name.to_lowercase())
                .then_with(|| left.app.cmp(&right.app))
        });
        CatalogPresentation::Ready(entries)
    }
}

/// Human-readable display name for a catalog entry.
///
/// On Windows Start Menu `.lnk` shortcuts, `appcatalog` reads the `[MS-SHLLINK]`
/// `NAME_STRING` field (which holds the shortcut tooltip description, such as
/// `"Simple collaboration from your desktop"` for GitHub Desktop) ahead of the
/// shortcut filename. Prefer the `.lnk` file stem so the picker shows the same
/// title Windows Start Menu shows.
fn display_name_for_application(application: &Application) -> String {
    let is_shortcut = application
        .registration
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("lnk"));
    if is_shortcut
        && let Some(stem) = application
            .registration
            .file_stem()
            .and_then(|s| s.to_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        return stem.to_owned();
    }
    application.name.clone()
}

fn clean_path_string(path: &Path) -> String {
    strip_windows_verbatim_prefix(&path.display().to_string()).into_owned()
}

fn is_squirrel_updater(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.eq_ignore_ascii_case("Update.exe"))
}

fn push_unique_exe_candidate(candidates: &mut Vec<String>, raw_stem: &str) {
    let trimmed = raw_stem.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("update") {
        return;
    }
    let exe_name = if trimmed.len() >= 4 && trimmed[trimmed.len() - 4..].eq_ignore_ascii_case(".exe")
    {
        trimmed.to_owned()
    } else {
        format!("{trimmed}.exe")
    };
    if !candidates
        .iter()
        .any(|existing| existing.eq_ignore_ascii_case(&exe_name))
    {
        candidates.push(exe_name);
    }
}

fn squirrel_candidate_names(parent: &Path, registration: &Path) -> Vec<String> {
    let mut candidates = Vec::new();
    if let Some(dir_name) = parent.file_name().and_then(|name| name.to_str()) {
        push_unique_exe_candidate(&mut candidates, dir_name);
    }
    if let Some(stem) = registration.file_stem().and_then(|name| name.to_str()) {
        let compact: String = stem.chars().filter(|c| !c.is_ascii_whitespace()).collect();
        push_unique_exe_candidate(&mut candidates, &compact);
        push_unique_exe_candidate(&mut candidates, stem);
    }
    candidates
}

fn find_matching_exe_in_dir(dir: &Path, candidates: &[String]) -> Option<PathBuf> {
    for candidate in candidates {
        let direct = dir.join(candidate);
        if direct.is_file() {
            return Some(direct);
        }
    }
    let entries = std::fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if candidates.iter().any(|c| c.eq_ignore_ascii_case(name)) {
            return Some(path);
        }
    }
    None
}

/// Resolve a Clowd.Squirrel / Squirrel.Windows root stub launcher (`<App>.exe`)
/// sitting alongside `Update.exe` (for example `GitHubDesktop\GitHubDesktop.exe`).
fn resolve_squirrel_root_stub(update_exe: &Path, registration: &Path) -> Option<PathBuf> {
    let parent = update_exe.parent()?;
    let candidates = squirrel_candidate_names(parent, registration);
    find_matching_exe_in_dir(parent, &candidates)
}

/// Resolve the real executable filename for a Squirrel `Update.exe` install,
/// checking root stubs first and then the newest `app-*` version directory.
fn resolve_squirrel_versioned_exe_name(update_exe: &Path, registration: &Path) -> Option<String> {
    if let Some(stub) = resolve_squirrel_root_stub(update_exe, registration) {
        return stub
            .file_name()
            .and_then(|name| name.to_str())
            .map(str::to_ascii_lowercase);
    }
    let parent = update_exe.parent()?;
    let candidates = squirrel_candidate_names(parent, registration);
    let mut app_dirs: Vec<PathBuf> = std::fs::read_dir(parent)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_dir()
                && path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.to_ascii_lowercase().starts_with("app-"))
        })
        .collect();
    app_dirs.sort();
    for app_dir in app_dirs.into_iter().rev() {
        if let Some(found) = find_matching_exe_in_dir(&app_dir, &candidates) {
            return found
                .file_name()
                .and_then(|name| name.to_str())
                .map(str::to_ascii_lowercase);
        }
    }
    None
}

fn launch_path_for_application(application: &Application) -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        if !application.registration.as_os_str().is_empty() && application.registration.exists() {
            return Some(application.registration.display().to_string());
        }
        application
            .executable
            .as_ref()
            .filter(|p| !p.as_os_str().is_empty())
            .map(|p| p.display().to_string())
    }
    #[cfg(not(target_os = "macos"))]
    {
        if let Some(exe) = application
            .executable
            .as_ref()
            .filter(|p| !p.as_os_str().is_empty())
        {
            if is_squirrel_updater(exe) {
                if let Some(stub) = resolve_squirrel_root_stub(exe, &application.registration) {
                    return Some(clean_path_string(&stub));
                }
                if application
                    .registration
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("lnk"))
                    && application.registration.exists()
                {
                    return Some(clean_path_string(&application.registration));
                }
            }
            return Some(clean_path_string(exe));
        }
        if let Some(win_exe) = application
            .identities
            .iter()
            .find(|id| id.kind() == IdentityKind::WindowsExecutablePath)
            .map(|id| id.value().trim())
            .filter(|value| !value.is_empty())
        {
            return Some(strip_windows_verbatim_prefix(win_exe).into_owned());
        }
        (!application.registration.as_os_str().is_empty() && application.registration.exists())
            .then(|| clean_path_string(&application.registration))
    }
}

fn identity_for_application(
    application: &Application,
    observed: &HashSet<String>,
    preferred: IdentityKind,
) -> Option<String> {
    if let Some(observed_match) = application
        .identities
        .iter()
        .find(|identity| observed.contains(identity.value()))
    {
        return Some(observed_match.value().to_string());
    }
    let identity = application
        .identities
        .iter()
        .find(|identity| identity.kind() == preferred)
        // `StartupWMClass` is optional in desktop files. Keep the installed
        // catalog complete on X11/GNOME by falling back to its stable desktop
        // ID. Recently observed candidates always take the exact runtime ID
        // above instead of this registration-time best effort.
        .or_else(|| {
            if preferred != IdentityKind::LinuxStartupWmClass {
                return None;
            }
            application
                .identities
                .iter()
                .find(|identity| identity.kind() == IdentityKind::LinuxDesktopId)
        })?;
    let value = identity.value();
    if identity.kind() == IdentityKind::WindowsExecutablePath
        && (value.ends_with(r"\update.exe") || value.ends_with("/update.exe"))
        && let Some(exe) = application.executable.as_deref()
        && let Some(real_exe_name) =
            resolve_squirrel_versioned_exe_name(exe, &application.registration)
    {
        return Some(format!("exe:{real_exe_name}"));
    }
    Some(value.to_string())
}

fn preferred_identity_kind(runtime: Option<IdentityKind>) -> IdentityKind {
    #[cfg(target_os = "macos")]
    {
        let _ = runtime;
        IdentityKind::MacBundleIdentifier
    }
    #[cfg(target_os = "windows")]
    {
        let _ = runtime;
        IdentityKind::WindowsExecutablePath
    }
    #[cfg(target_os = "linux")]
    {
        if let Some(kind @ (IdentityKind::LinuxStartupWmClass | IdentityKind::LinuxWaylandAppId)) =
            runtime
        {
            return kind;
        }
        let desktop = std::env::var("XDG_CURRENT_DESKTOP")
            .unwrap_or_default()
            .to_lowercase();
        let x11 = std::env::var("XDG_SESSION_TYPE").is_ok_and(|session| session == "x11")
            || std::env::var_os("WAYLAND_DISPLAY").is_none();
        if x11 || desktop.contains("gnome") {
            IdentityKind::LinuxStartupWmClass
        } else {
            IdentityKind::LinuxWaylandAppId
        }
    }
}

/// The installed application's Finder icon for a profile identifier.
///
/// Only macOS has an icon backend. Launch Services resolves bundle identifiers
/// to a small RGBA rendition. Executable paths that do not resolve use the
/// existing monogram fallback. Run this blocking lookup on the background executor.
fn application_icon(identifier: &str) -> Option<Arc<RenderImage>> {
    #[cfg(target_os = "macos")]
    {
        /// Above the 18 pt display size at 2x, far below the 1024 px source.
        const ICON_EDGE: u32 = 64;

        let identity = ApplicationIdentity::new(IdentityKind::MacBundleIdentifier, identifier);
        let icon = match appcatalog::application_icon(&identity, ICON_EDGE) {
            Ok(icon) => icon?,
            Err(error) => {
                tracing::warn!(%identifier, %error, "could not render the application icon");
                return None;
            }
        };
        image_from_rgba(icon.width(), icon.height(), icon.into_rgba())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = identifier;
        None
    }
}

/// Wrap straight-alpha RGBA pixels as a gpui texture. [`RenderImage`] frames
/// hold BGRA, so red and blue swap in place first.
#[cfg(target_os = "macos")]
fn image_from_rgba(width: u32, height: u32, mut rgba: Vec<u8>) -> Option<Arc<RenderImage>> {
    let (pixels, _) = rgba.as_chunks_mut::<4>();
    for pixel in pixels {
        pixel.swap(0, 2);
    }
    let buffer = image::RgbaImage::from_raw(width, height, rgba)?;
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(buffer)])))
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use appcatalog::{Application, ApplicationIdentity, IdentityKind};

    use super::{
        display_name_for_application, identity_for_application, launch_path_for_application,
    };

    #[test]
    fn lnk_shortcut_stem_overrides_tooltip_description_name() {
        let app = Application {
            name: "Simple collaboration from your desktop".into(),
            identities: vec![ApplicationIdentity::new(
                IdentityKind::WindowsExecutablePath,
                r"c:\users\alice\appdata\local\githubdesktop\update.exe",
            )],
            executable: Some(r"\\?\C:\Program Files\Shotcut\shotcut.exe".into()),
            registration: r"C:\Users\Alice\Start Menu\Programs\GitHub Desktop.lnk".into(),
            icon: None,
        };
        assert_eq!(display_name_for_application(&app), "GitHub Desktop");
        #[cfg(not(target_os = "macos"))]
        assert_eq!(
            launch_path_for_application(&app).as_deref(),
            Some(r"C:\Program Files\Shotcut\shotcut.exe")
        );
    }

    #[test]
    fn squirrel_update_exe_resolves_root_stub_or_lnk_and_real_profile_selector() {
        let dir = tempfile::tempdir().expect("tempdir");

        // Clowd.Squirrel layout: root `GitHubDesktop.exe` sits alongside `Update.exe`.
        let gh_dir = dir.path().join("GitHubDesktop");
        std::fs::create_dir_all(&gh_dir).unwrap();
        let gh_update = gh_dir.join("Update.exe");
        let gh_stub = gh_dir.join("GitHubDesktop.exe");
        std::fs::write(&gh_update, b"update").unwrap();
        std::fs::write(&gh_stub, b"stub").unwrap();
        let gh_lnk = dir.path().join("GitHub Desktop.lnk");
        std::fs::write(&gh_lnk, b"lnk").unwrap();

        let gh_app = Application {
            name: "Simple collaboration from your desktop".into(),
            identities: vec![ApplicationIdentity::new(
                IdentityKind::WindowsExecutablePath,
                gh_update.display().to_string().to_lowercase(),
            )],
            executable: Some(gh_update),
            registration: gh_lnk,
            icon: None,
        };
        #[cfg(not(target_os = "macos"))]
        assert_eq!(
            launch_path_for_application(&gh_app).as_deref(),
            Some(gh_stub.display().to_string().as_str())
        );
        assert_eq!(
            identity_for_application(
                &gh_app,
                &HashSet::new(),
                IdentityKind::WindowsExecutablePath,
            )
            .as_deref(),
            Some("exe:githubdesktop.exe")
        );

        // Classic Squirrel layout: only `app-1.0.9175/Discord.exe` exists; launch falls back to `.lnk`.
        let discord_dir = dir.path().join("Discord");
        let discord_ver = discord_dir.join("app-1.0.9175");
        std::fs::create_dir_all(&discord_ver).unwrap();
        let discord_update = discord_dir.join("Update.exe");
        std::fs::write(&discord_update, b"update").unwrap();
        std::fs::write(discord_ver.join("Discord.exe"), b"app").unwrap();
        let discord_lnk = dir.path().join("Discord.lnk");
        std::fs::write(&discord_lnk, b"lnk").unwrap();

        let discord_app = Application {
            name: "Discord".into(),
            identities: vec![ApplicationIdentity::new(
                IdentityKind::WindowsExecutablePath,
                discord_update.display().to_string().to_lowercase(),
            )],
            executable: Some(discord_update),
            registration: discord_lnk.clone(),
            icon: None,
        };
        #[cfg(not(target_os = "macos"))]
        assert_eq!(
            launch_path_for_application(&discord_app).as_deref(),
            Some(discord_lnk.display().to_string().as_str())
        );
        assert_eq!(
            identity_for_application(
                &discord_app,
                &HashSet::new(),
                IdentityKind::WindowsExecutablePath,
            )
            .as_deref(),
            Some("exe:discord.exe")
        );
    }

    #[test]
    fn observed_identity_wins_over_the_platform_default() {
        let application = application_with_identities(vec![
            ApplicationIdentity::new(IdentityKind::LinuxWaylandAppId, "org.example.Editor"),
            ApplicationIdentity::new(IdentityKind::LinuxStartupWmClass, "Editor"),
        ]);
        let observed = HashSet::from(["Editor".to_string()]);

        assert_eq!(
            identity_for_application(&application, &observed, IdentityKind::LinuxWaylandAppId,)
                .as_deref(),
            Some("Editor")
        );
    }

    #[test]
    fn unobserved_application_uses_the_active_identity_namespace() {
        let application = application_with_identities(vec![
            ApplicationIdentity::new(IdentityKind::LinuxWaylandAppId, "org.example.Editor"),
            ApplicationIdentity::new(IdentityKind::LinuxStartupWmClass, "Editor"),
        ]);

        assert_eq!(
            identity_for_application(
                &application,
                &HashSet::new(),
                IdentityKind::LinuxWaylandAppId,
            )
            .as_deref(),
            Some("org.example.Editor")
        );
    }

    #[test]
    fn linux_desktop_id_keeps_apps_without_startup_class_available() {
        let application = application_with_identities(vec![ApplicationIdentity::new(
            IdentityKind::LinuxDesktopId,
            "org.example.Editor",
        )]);

        assert_eq!(
            identity_for_application(
                &application,
                &HashSet::new(),
                IdentityKind::LinuxStartupWmClass,
            )
            .as_deref(),
            Some("org.example.Editor")
        );
    }

    fn application_with_identities(identities: Vec<ApplicationIdentity>) -> Application {
        Application {
            name: "Editor".into(),
            identities,
            executable: None,
            registration: "editor.desktop".into(),
            icon: None,
        }
    }

    #[gpui::test]
    fn starter_scan_resyncs_selected_apps_when_target_scope_changes(
        cx: &mut gpui::TestAppContext,
    ) {
        use super::{AppCatalogPicker, ProfileIconCache, StarterScanScope};
        use crate::services::assets::AssetResolver;
        use crate::state::tests::{KNOWN_MOUSE_KEY, direct_inventory};
        use crate::state::{AppState, Sources};
        use gpui::{AppContext as _, Context, Entity, IntoElement, Render, Window, div};
        use openlogi_core::app_discovery::DetectedInstalledApp;
        use openlogi_core::binding::{Action, ButtonId};
        use openlogi_core::config::Config;

        struct PickerHost {
            picker: Entity<AppCatalogPicker>,
        }
        impl Render for PickerHost {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
            }
        }

        cx.update(gpui_kit::init);
        cx.update(|cx| {
            let resolver = AssetResolver::new();
            let (commands, _rx) = tokio::sync::mpsc::unbounded_channel();
            let state = cx.new(|_| {
                let mut state = AppState::new(Sources {
                    inventories: &[direct_inventory([0xa3, 0x93, 0xca, 0xe0])],
                    ..Sources::in_memory(Config::ephemeral(), &resolver, commands)
                });
                // Configure `exe:code.exe` ONLY on the mouse device, NOT on the shared Actions Ring.
                let _ = state.set_editing_app(Some("exe:code.exe".into()));
                let _ = state.commit_binding(ButtonId::Back, Action::Copy);
                let _ = state.set_editing_app(None);
                assert!(state.is_starter_app_configured("exe:code.exe"));
                assert!(!state.is_action_ring_starter_app_configured("exe:code.exe"));
                let _ = KNOWN_MOUSE_KEY;
                state
            });
            AppState::set_global(state, cx);
        });

        let (host, vcx) = cx.add_window_view(|window, cx| PickerHost {
            picker: cx.new(|cx| AppCatalogPicker::new(ProfileIconCache::default(), window, cx)),
        });
        vcx.run_until_parked();
        let picker = host.read_with(vcx, |h, _| h.picker.clone());

        picker.update(vcx, |picker, cx| {
            picker.scanned_starter_apps = Some(vec![
                DetectedInstalledApp {
                    exe_name: "code.exe".into(),
                    app_key: "exe:code.exe".into(),
                    display_name: "VS Code".into(),
                    template_id: "code-editors",
                    install_hint: "Code.exe".into(),
                },
                DetectedInstalledApp {
                    exe_name: "firefox.exe".into(),
                    app_key: "exe:firefox.exe".into(),
                    display_name: "Firefox".into(),
                    template_id: "web-browsers",
                    install_hint: "firefox.exe".into(),
                },
            ]);
            // Sync against TargetDevice: `exe:code.exe` is already configured on mouse -> unchecked.
            picker.sync_starter_scan_scope(StarterScanScope::TargetDevice, cx);
            assert!(!picker.is_starter_selected("exe:code.exe"));
            assert!(picker.is_starter_selected("exe:firefox.exe"));

            // Switch scope to ActionRing: `exe:code.exe` is NOT configured on the ring -> checked!
            picker.sync_starter_scan_scope(StarterScanScope::ActionRing, cx);
            assert!(picker.is_starter_selected("exe:code.exe"));
            assert!(picker.is_starter_selected("exe:firefox.exe"));
        });

        drop(picker);
        drop(host);
        vcx.update(|window, _| window.remove_window());
        vcx.run_until_parked();
    }
}
