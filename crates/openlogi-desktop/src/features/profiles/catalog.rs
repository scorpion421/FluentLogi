//! Installed-application discovery and icon state for profile UI.

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use appcatalog::{Application, ApplicationIdentity, IdentityKind};
use gpui::{
    AppContext as _, Context, Entity, RenderImage, Subscription, Task, UniformListScrollHandle,
    Window,
};
use gpui_kit::component::input::{InputEvent, InputState};
use openlogi_core::app_discovery::{DetectedInstalledApp, scan_installed_starter_apps};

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
                Some(ProfileChoice::application(app, application.name.clone()))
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
                Some(ProfileChoice::application(path, application.name.clone()))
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
            return Some(exe.display().to_string());
        }
        if let Some(win_exe) = application
            .identities
            .iter()
            .find(|id| id.kind() == IdentityKind::WindowsExecutablePath)
            .map(|id| id.value().trim())
            .filter(|value| !value.is_empty())
        {
            return Some(win_exe.to_owned());
        }
        (!application.registration.as_os_str().is_empty() && application.registration.exists())
            .then(|| application.registration.display().to_string())
    }
}

fn identity_for_application(
    application: &Application,
    observed: &HashSet<String>,
    preferred: IdentityKind,
) -> Option<String> {
    application
        .identities
        .iter()
        .find(|identity| observed.contains(identity.value()))
        .or_else(|| {
            application
                .identities
                .iter()
                .find(|identity| identity.kind() == preferred)
        })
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
        })
        .map(|identity| identity.value().to_string())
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

    use super::identity_for_application;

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
