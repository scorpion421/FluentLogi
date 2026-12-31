//! Separated Fluent 2 "Open application, folder, or URL" target editor.
//!
//! Splits target selection into explicit `File`, `Folder`, and `URL` modes via
//! a native Fluent 2 dropdown (`control_select`), offering an editable path
//! input with a native OS `[...]` picker for files/folders and an `Installed
//! apps` popover in `File` mode.

use std::rc::Rc;

use gpui::{
    App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, PathPromptOptions, RenderOnce, SharedString, Styled as _, Subscription,
    Window, div, prelude::FluentBuilder as _, px,
};
use gpui_kit::component::{
    IndexPath, h_flex,
    input::{InputEvent, InputState},
    select::{SelectEvent, SelectItem, SelectState},
    v_flex,
};
use openlogi_core::binding::{Action, ApplicationTarget, strip_windows_verbatim_prefix};

use super::{PickFn, editor_section};
use crate::features::profiles::{
    AppCatalogPicker, ProfileIconCache, SharedAppCatalog, launch_app_picker_popover,
};
use crate::ui::components::{control_button, control_input, control_select, localize_placeholder};
use crate::ui::theme::{Palette, Typography as _};

/// Kind of launch target selected in the dropdown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum OpenTargetKind {
    #[default]
    File,
    Folder,
    Url,
}

impl OpenTargetKind {
    /// Localized dropdown option title.
    pub(crate) fn title(self) -> SharedString {
        match self {
            Self::File => tr!("action_ring.open_kind_file"),
            Self::Folder => tr!("action_ring.open_kind_folder"),
            Self::Url => tr!("action_ring.open_kind_url"),
        }
    }

    /// Localized placeholder for the editable path / URL input.
    pub(crate) fn placeholder(self) -> SharedString {
        match self {
            Self::File => tr!("action_ring.open_target_file_placeholder"),
            Self::Folder => tr!("action_ring.open_target_folder_placeholder"),
            Self::Url => tr!("action_ring.open_target_url_placeholder"),
        }
    }

    /// Infer the most appropriate target kind when reopening an existing target.
    #[must_use]
    pub(crate) fn infer_from_path(raw: &str, modes: OpenTargetModeSet) -> Self {
        let trimmed = strip_windows_verbatim_prefix(strip_surrounding_quotes(raw.trim()));
        if trimmed.is_empty() {
            return Self::File;
        }
        if modes == OpenTargetModeSet::All && is_url_like(&trimmed) {
            return Self::Url;
        }
        let is_macos_bundle = trimmed.to_ascii_lowercase().ends_with(".app");
        let looks_like_dir = !is_macos_bundle
            && (trimmed.ends_with('\\')
                || (trimmed.len() > 1 && trimmed.ends_with('/'))
                || std::path::Path::new(trimmed.as_ref()).is_dir());
        if looks_like_dir {
            Self::Folder
        } else {
            Self::File
        }
    }
}

/// Which target modes a host editor offers in the dropdown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum OpenTargetModeSet {
    /// `File`, `Folder`, and `URL` (Keyboard, Mouse, Actions Ring).
    #[default]
    All,
    /// `File` and `Folder` only (Workflows / Smart Actions, where `Open URL`
    /// is already its own step kind).
    FilesystemOnly,
}

impl OpenTargetModeSet {
    pub(crate) const fn kinds(self) -> &'static [OpenTargetKind] {
        match self {
            Self::All => &[
                OpenTargetKind::File,
                OpenTargetKind::Folder,
                OpenTargetKind::Url,
            ],
            Self::FilesystemOnly => &[OpenTargetKind::File, OpenTargetKind::Folder],
        }
    }

    fn clamp(self, kind: OpenTargetKind) -> OpenTargetKind {
        if self.kinds().contains(&kind) {
            kind
        } else {
            OpenTargetKind::File
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct OpenTargetKindOption {
    kind: OpenTargetKind,
}

impl SelectItem for OpenTargetKindOption {
    type Value = OpenTargetKind;

    fn title(&self) -> SharedString {
        self.kind.title()
    }

    fn value(&self) -> &Self::Value {
        &self.kind
    }
}

fn options_for(modes: OpenTargetModeSet) -> Vec<OpenTargetKindOption> {
    modes
        .kinds()
        .iter()
        .copied()
        .map(|kind| OpenTargetKindOption { kind })
        .collect()
}

fn index_for(kind: OpenTargetKind, modes: OpenTargetModeSet) -> IndexPath {
    let row = modes.kinds().iter().position(|k| *k == kind).unwrap_or(0);
    IndexPath::default().row(row)
}

/// Strip balanced surrounding double quotes produced by Windows Explorer's
/// "Copy as path" command (`"C:\Program Files\App\app.exe"`).
fn strip_surrounding_quotes(raw: &str) -> &str {
    if raw.len() >= 2 && raw.starts_with('"') && raw.ends_with('"') {
        raw[1..raw.len() - 1].trim()
    } else {
        raw
    }
}

/// Whether `raw` starts with an explicit URI scheme (`https://`, `http://`,
/// `mailto:`, or `<scheme>://` with a 2+ character ASCII scheme). Single-letter
/// Windows drive prefixes (`C:\`, `D:/`) are never classified as URLs.
#[must_use]
pub(crate) fn is_url_like(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.len() >= 7 && trimmed[..7].eq_ignore_ascii_case("mailto:") {
        return true;
    }
    let Some((scheme, _rest)) = trimmed.split_once("://") else {
        return false;
    };
    if scheme.len() < 2 {
        return false;
    }
    let mut chars = scheme.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_ascii_alphabetic()
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

fn is_filesystem_path_prefix(trimmed: &str) -> bool {
    let bytes = trimmed.as_bytes();
    let is_win_drive = bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
    is_win_drive
        || trimmed.starts_with("\\\\")
        || trimmed.starts_with('/')
        || trimmed.starts_with("~/")
        || trimmed.starts_with("~\\")
        || trimmed.starts_with("./")
        || trimmed.starts_with(".\\")
}

/// Validate and normalize `raw` according to the active [`OpenTargetKind`],
/// preserving `picked_display_name` when the user kept an app chosen via
/// `Installed apps`.
pub(crate) fn normalize_and_validate_open_target(
    kind: OpenTargetKind,
    raw: &str,
    picked_display_name: Option<&(String, String)>,
) -> Result<ApplicationTarget, ()> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(());
    }
    match kind {
        OpenTargetKind::File | OpenTargetKind::Folder => {
            let unquoted = strip_windows_verbatim_prefix(strip_surrounding_quotes(trimmed));
            if unquoted.is_empty() || is_url_like(&unquoted) {
                return Err(());
            }
            let display_name = picked_display_name
                .and_then(|(picked_path, name)| {
                    (picked_path == unquoted.as_ref()).then_some(name.as_str())
                })
                .unwrap_or("");
            ApplicationTarget::new(unquoted.into_owned(), display_name).map_err(|_| ())
        }
        OpenTargetKind::Url => {
            if trimmed
                .chars()
                .any(|c| c.is_whitespace() || c.is_control())
                || is_filesystem_path_prefix(trimmed)
            {
                return Err(());
            }
            if is_url_like(trimmed) {
                let body = if let Some((_, rest)) = trimmed.split_once("://") {
                    rest
                } else {
                    trimmed.split_once(':').map_or("", |(_, rest)| rest)
                };
                if body.trim().is_empty() {
                    return Err(());
                }
                return ApplicationTarget::new(trimmed, "").map_err(|_| ());
            }
            // Bare domain entry (e.g. `example.com/docs`) auto-prefixes `https://`.
            if trimmed.contains('\\') {
                return Err(());
            }
            let host_part = trimmed.split('/').next().unwrap_or("");
            let valid_domain = host_part.contains('.')
                && host_part
                    .split('.')
                    .all(|label| !label.is_empty() && !label.starts_with('-') && !label.ends_with('-'));
            if !valid_domain {
                return Err(());
            }
            ApplicationTarget::new(format!("https://{trimmed}"), "").map_err(|_| ())
        }
    }
}

/// Callback notified when the user edits the path, changes target mode, or
/// picks an installed application so the host can clear stale validation errors.
type EditCallback = Rc<dyn Fn(&mut App)>;

/// Callback invoked when the user presses Enter inside the target path/URL input.
type SubmitCallback = Rc<dyn Fn(Result<ApplicationTarget, ()>, &mut Window, &mut App)>;

/// Stateful controller backing the separated `File` / `Folder` / `URL` editor.
///
/// Wraps the caller's existing [`InputState`] so host views and existing tests
/// inspecting the underlying input see live edits from typing, `[...]`, and
/// `Installed apps` uniformly.
pub(crate) struct OpenTargetState {
    modes: OpenTargetModeSet,
    kind: OpenTargetKind,
    input: Entity<InputState>,
    kind_select: Entity<SelectState<Vec<OpenTargetKindOption>>>,
    picked_display_name: Option<(String, String)>,
    browsing: bool,
    last_locale: String,
    fallback_catalog: Option<SharedAppCatalog>,
    on_edit: Option<EditCallback>,
    on_submit: Option<SubmitCallback>,
    _select_sub: Subscription,
    _input_sub: Subscription,
}

impl OpenTargetState {
    pub(crate) fn new_with_input(
        input: Entity<InputState>,
        modes: OpenTargetModeSet,
        seed_path: &str,
        on_edit: Option<EditCallback>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let initial_kind = modes.clamp(OpenTargetKind::infer_from_path(seed_path, modes));
        let options = options_for(modes);
        let initial_idx = index_for(initial_kind, modes);
        localize_placeholder(&input, initial_kind.placeholder(), window, cx);
        let kind_select = cx.new(|cx| SelectState::new(options, Some(initial_idx), window, cx));
        let select_sub = cx.subscribe_in(
            &kind_select,
            window,
            |this: &mut Self, select, event: &SelectEvent<Vec<OpenTargetKindOption>>, window, cx| {
                let SelectEvent::Confirm(_) = event;
                if let Some(next_kind) = select.read(cx).selected_value().copied()
                    && next_kind != this.kind
                {
                    this.apply_kind(next_kind, true, window, cx);
                }
            },
        );
        let input_sub = cx.subscribe_in(
            &input,
            window,
            |this: &mut Self, input, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    let current = input.read(cx).value();
                    if let Some((picked_path, _)) = &this.picked_display_name
                        && current.trim() != picked_path.as_str()
                    {
                        this.picked_display_name = None;
                    }
                }
                InputEvent::PressEnter { .. } => {
                    if let Some(cb) = this.on_submit.clone() {
                        let result = this.build_target(cx);
                        window.defer(cx, move |window, cx| cb(result, window, cx));
                    }
                }
                _ => {}
            },
        );
        Self {
            modes,
            kind: initial_kind,
            input,
            kind_select,
            picked_display_name: None,
            browsing: false,
            last_locale: rust_i18n::locale().to_string(),
            fallback_catalog: None,
            on_edit,
            on_submit: None,
            _select_sub: select_sub,
            _input_sub: input_sub,
        }
    }

    #[must_use]
    pub(crate) const fn kind(&self) -> OpenTargetKind {
        self.kind
    }

    #[must_use]
    pub(crate) fn input(&self) -> Entity<InputState> {
        self.input.clone()
    }

    #[must_use]
    pub(crate) fn kind_select(&self) -> Entity<SelectState<Vec<OpenTargetKindOption>>> {
        self.kind_select.clone()
    }

    /// Switch the active target kind (updating dropdown selection and input placeholder).
    #[cfg(test)]
    pub(crate) fn set_kind(
        &mut self,
        kind: OpenTargetKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.apply_kind(kind, true, window, cx);
    }

    fn apply_kind(
        &mut self,
        kind: OpenTargetKind,
        notify_edit: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let clamped = self.modes.clamp(kind);
        self.kind = clamped;
        let idx = index_for(clamped, self.modes);
        if self.kind_select.read(cx).selected_value().copied() != Some(clamped) {
            self.kind_select.update(cx, |sel, cx| {
                sel.set_selected_index(Some(idx), window, cx);
            });
        }
        localize_placeholder(&self.input, clamped.placeholder(), window, cx);
        if clamped != OpenTargetKind::File {
            self.picked_display_name = None;
        }
        if notify_edit && let Some(cb) = &self.on_edit {
            cb(cx);
        }
        cx.notify();
    }

    /// Reset mode inference and picked display name from `seed_path` without
    /// re-entering the host view's `on_edit` callback.
    pub(crate) fn reset(&mut self, seed_path: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.picked_display_name = None;
        let inferred = self.modes.clamp(OpenTargetKind::infer_from_path(seed_path, self.modes));
        self.apply_kind(inferred, false, window, cx);
    }

    /// Keep dropdown labels and input placeholder synchronized with live locale switches.
    pub(crate) fn sync_locale(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let current_locale = rust_i18n::locale();
        if self.last_locale.as_str() != &*current_locale {
            self.last_locale = current_locale.to_string();
            let options = options_for(self.modes);
            let idx = index_for(self.kind, self.modes);
            self.kind_select.update(cx, |sel, cx| {
                sel.set_items(options, window, cx);
                sel.set_selected_index(Some(idx), window, cx);
            });
        }
        localize_placeholder(&self.input, self.kind.placeholder(), window, cx);
    }

    /// Open the native OS file or folder selection dialog for the current mode.
    pub(crate) fn browse(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.browsing || self.kind == OpenTargetKind::Url {
            return;
        }
        let kind = self.kind;
        self.browsing = true;
        let prompt = match kind {
            OpenTargetKind::File => tr!("action_ring.browse_file"),
            OpenTargetKind::Folder => tr!("action_ring.browse_folder"),
            OpenTargetKind::Url => return,
        };
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: kind == OpenTargetKind::File,
            directories: kind == OpenTargetKind::Folder,
            multiple: false,
            prompt: Some(prompt),
        });
        let win_handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let chosen = rx
                .await
                .ok()
                .and_then(Result::ok)
                .flatten()
                .and_then(|paths| paths.into_iter().next());
            let _ = win_handle.update(cx, |_, win, cx| {
                let _ = this.update(cx, |state, cx| {
                    state.browsing = false;
                    if let Some(path) = chosen {
                        let value =
                            strip_windows_verbatim_prefix(&path.display().to_string()).into_owned();
                        state.picked_display_name = None;
                        state.input.update(cx, |inp, cx| {
                            inp.set_value(value, win, cx);
                        });
                        if let Some(cb) = &state.on_edit {
                            cb(cx);
                        }
                    }
                    cx.notify();
                });
            });
        })
        .detach();
    }

    /// Populate the editable path box from an `Installed apps` catalog selection.
    pub(crate) fn pick_installed_app(
        &mut self,
        path: &str,
        display_name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let clean_path = strip_windows_verbatim_prefix(path.trim()).into_owned();
        self.apply_kind(OpenTargetKind::File, false, window, cx);
        self.picked_display_name = Some((clean_path.clone(), display_name));
        self.input.update(cx, |inp, cx| {
            inp.set_value(clean_path, window, cx);
        });
        if let Some(cb) = &self.on_edit {
            cb(cx);
        }
        cx.notify();
    }

    /// Validate and construct an [`ApplicationTarget`] from the current input and mode.
    pub(crate) fn build_target(&self, cx: &App) -> Result<ApplicationTarget, ()> {
        let raw = self.input.read(cx).value();
        normalize_and_validate_open_target(self.kind, &raw, self.picked_display_name.as_ref())
    }

    pub(crate) fn set_on_submit(&mut self, on_submit: Option<SubmitCallback>) {
        self.on_submit = on_submit;
    }

    fn catalog(&mut self, window: &mut Window, cx: &mut Context<Self>) -> SharedAppCatalog {
        if let Some(shared) = cx.try_global::<SharedAppCatalog>() {
            return shared.clone();
        }
        if let Some(local) = &self.fallback_catalog {
            return local.clone();
        }
        let icons = ProfileIconCache::default();
        let catalog = cx.new(|cx| AppCatalogPicker::new(icons.clone(), window, cx));
        let created = SharedAppCatalog { catalog, icons };
        self.fallback_catalog = Some(created.clone());
        created
    }
}

/// Renderable Fluent 2 target-type dropdown (`File` / `Folder` / `URL`),
/// optional `+ Installed apps` popover button (`File` mode), editable path / URL
/// input, and native `[...]` browse button (`File` and `Folder` modes).
#[derive(IntoElement)]
pub(crate) struct OpenTargetFields {
    id_prefix: &'static str,
    target_state: Entity<OpenTargetState>,
    pal: Palette,
    on_submit: Option<SubmitCallback>,
}

impl OpenTargetFields {
    #[must_use]
    pub(crate) fn on_submit(mut self, handler: SubmitCallback) -> Self {
        self.on_submit = Some(handler);
        self
    }
}

impl RenderOnce for OpenTargetFields {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let id_prefix = self.id_prefix;
        let pal = self.pal;
        let target_state = self.target_state;
        let on_submit = self.on_submit;
        let (kind, input, kind_select, shared_catalog) = target_state.update(cx, |state, cx| {
            state.set_on_submit(on_submit);
            state.sync_locale(window, cx);
            let catalog =
                (state.kind() == OpenTargetKind::File).then(|| state.catalog(window, cx));
            (state.kind(), state.input(), state.kind_select(), catalog)
        });

        let state_for_browse = target_state.clone();
        let installed_apps_picker = shared_catalog.map(|shared| {
            let state_for_pick = target_state.clone();
            launch_app_picker_popover(
                id_prefix,
                &shared.catalog,
                &shared.icons,
                move |path, name, win, cx| {
                    state_for_pick.update(cx, |state, cx| {
                        state.pick_installed_app(&path, name, win, cx);
                    });
                },
                pal,
                cx,
            )
        });

        v_flex()
            .w_full()
            .min_w_0()
            .gap_2()
            .child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(120.))
                            .debug_selector(move || format!("{id_prefix}-open-kind-select"))
                            .child(control_select(&kind_select).w_full()),
                    )
                    .when_some(installed_apps_picker, |row, picker| {
                        row.child(div().flex_none().child(picker))
                    }),
            )
            .child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .items_center()
                    .gap_1p5()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .debug_selector(move || format!("{id_prefix}-custom-application-input"))
                            .child(control_input(&input).cleanable(true)),
                    )
                    .when(kind != OpenTargetKind::Url, |row| {
                        row.child(
                            control_button(SharedString::from(format!(
                                "{id_prefix}-custom-application-browse"
                            )))
                            .debug_selector(move || {
                                format!("{id_prefix}-custom-application-browse")
                            })
                            .outline()
                            .px_2p5()
                            .label("...")
                            .on_click(move |_, win, cx| {
                                state_for_browse.update(cx, |state, cx| state.browse(win, cx));
                            }),
                        )
                    }),
            )
    }
}

/// Construct the separated target-type dropdown, `+ Installed apps` popover,
/// editable path / URL input, and native `[...]` browse element.
pub(crate) fn open_target_fields(
    id_prefix: &'static str,
    target_state: &Entity<OpenTargetState>,
    pal: Palette,
) -> OpenTargetFields {
    OpenTargetFields {
        id_prefix,
        target_state: target_state.clone(),
        pal,
        on_submit: None,
    }
}

/// Shared inline "Open application or folder" editor used by the Mouse button
/// inspector and Actions Ring slot inspector.
pub(crate) fn application_editor(
    id_prefix: &'static str,
    target_state: &Entity<OpenTargetState>,
    invalid: bool,
    on_invalid: Rc<dyn Fn(&mut App)>,
    on_pick: &PickFn,
    pal: Palette,
) -> impl IntoElement {
    let on_pick_click = on_pick.clone();
    let on_pick_enter = on_pick.clone();
    let on_invalid_enter = on_invalid.clone();
    let commit_state = target_state.clone();
    v_flex()
        .w_full()
        .min_w_0()
        .gap_1p5()
        .child(editor_section(
            tr!("action_ring.open_application_or_folder"),
            pal,
        ))
        .child(
            open_target_fields(id_prefix, target_state, pal).on_submit(Rc::new(
                move |result, window, cx| match result {
                    Ok(target) => (on_pick_enter)(Action::OpenApplication(target), window, cx),
                    Err(()) => (on_invalid_enter)(cx),
                },
            )),
        )
        .when(invalid, |editor| {
            editor.child(
                div()
                    .debug_selector(move || format!("{id_prefix}-custom-application-error"))
                    .text_caption()
                    .text_color(pal.text_danger)
                    .child(tr!("action_ring.custom_action_invalid_input")),
            )
        })
        .child(
            h_flex().w_full().justify_end().child(
                control_button(format!("{id_prefix}-custom-application-add"))
                    .debug_selector(move || format!("{id_prefix}-custom-application-add"))
                    .label(tr!("common.add"))
                    .on_click(move |_, window, cx| {
                        match commit_state.read(cx).build_target(cx) {
                            Ok(target) => {
                                (on_pick_click)(Action::OpenApplication(target), window, cx);
                            }
                            Err(()) => (on_invalid)(cx),
                        }
                    }),
            ),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn infers_file_folder_and_url_modes_without_confusing_windows_drives() {
        assert_eq!(
            OpenTargetKind::infer_from_path("", OpenTargetModeSet::All),
            OpenTargetKind::File
        );
        assert_eq!(
            OpenTargetKind::infer_from_path("https://example.com/docs", OpenTargetModeSet::All),
            OpenTargetKind::Url
        );
        assert_eq!(
            OpenTargetKind::infer_from_path("mailto:user@example.com", OpenTargetModeSet::All),
            OpenTargetKind::Url
        );
        assert_eq!(
            OpenTargetKind::infer_from_path(r"C:\Windows\notepad.exe", OpenTargetModeSet::All),
            OpenTargetKind::File
        );
        assert_eq!(
            OpenTargetKind::infer_from_path(
                "/Applications/Calculator.app",
                OpenTargetModeSet::All
            ),
            OpenTargetKind::File
        );
        assert_eq!(
            OpenTargetKind::infer_from_path(r"C:\Users\Public\", OpenTargetModeSet::All),
            OpenTargetKind::Folder
        );
        let temp = tempfile::tempdir().expect("tempdir");
        assert_eq!(
            OpenTargetKind::infer_from_path(&temp.path().display().to_string(), OpenTargetModeSet::All),
            OpenTargetKind::Folder
        );
        // FilesystemOnly clamps URLs back to File.
        assert_eq!(
            OpenTargetKind::infer_from_path(
                "https://example.com",
                OpenTargetModeSet::FilesystemOnly
            ),
            OpenTargetKind::File
        );
    }

    #[test]
    fn validates_and_normalizes_each_separated_target_kind() {
        // File mode strips Windows "Copy as path" quotes and `\\?\` verbatim prefixes,
        // and preserves the picked display name.
        let picked = (
            r"C:\Program Files\Mozilla Firefox\firefox.exe".to_owned(),
            "Mozilla Firefox".to_owned(),
        );
        let target = normalize_and_validate_open_target(
            OpenTargetKind::File,
            r#" "C:\Program Files\Mozilla Firefox\firefox.exe" "#,
            Some(&picked),
        )
        .expect("quoted Windows exe path must validate");
        assert_eq!(target.path(), r"C:\Program Files\Mozilla Firefox\firefox.exe");
        assert_eq!(target.display_name(), "Mozilla Firefox");

        let shotcut_picked = (
            r"C:\Program Files\Shotcut\shotcut.exe".to_owned(),
            "Shotcut".to_owned(),
        );
        let verbatim = normalize_and_validate_open_target(
            OpenTargetKind::File,
            r#" "\\?\C:\Program Files\Shotcut\shotcut.exe" "#,
            Some(&shotcut_picked),
        )
        .expect("quoted verbatim Windows exe path must normalize");
        assert_eq!(verbatim.path(), r"C:\Program Files\Shotcut\shotcut.exe");
        assert_eq!(verbatim.display_name(), "Shotcut");

        // Editing the path drops the stale picked display name.
        let edited = normalize_and_validate_open_target(
            OpenTargetKind::File,
            r"C:\Windows\notepad.exe",
            Some(&picked),
        )
        .expect("edited path must validate");
        assert_eq!(edited.display_name(), "notepad");

        // File and Folder modes reject URLs so target types stay separated.
        normalize_and_validate_open_target(OpenTargetKind::File, "https://example.com", None)
            .unwrap_err();
        normalize_and_validate_open_target(OpenTargetKind::Folder, "https://example.com", None)
            .unwrap_err();

        // URL mode accepts full URLs, auto-prefixes bare domains, and rejects local paths.
        let https = normalize_and_validate_open_target(
            OpenTargetKind::Url,
            "https://antigravity.google",
            None,
        )
        .expect("https url");
        assert_eq!(https.path(), "https://antigravity.google");

        let bare = normalize_and_validate_open_target(
            OpenTargetKind::Url,
            "github.com/scorpion421/FluentLogi",
            None,
        )
        .expect("bare domain auto-prefixes https");
        assert_eq!(bare.path(), "https://github.com/scorpion421/FluentLogi");

        normalize_and_validate_open_target(OpenTargetKind::Url, r"C:\Windows\notepad.exe", None)
            .unwrap_err();
        normalize_and_validate_open_target(OpenTargetKind::Url, "not a url", None).unwrap_err();
        normalize_and_validate_open_target(OpenTargetKind::Url, "localhost", None).unwrap_err();
    }
}
