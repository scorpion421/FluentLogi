//! Shared action-catalog rows and menu surfaces used by binding editors.

use std::rc::Rc;

use gpui::{
    App, Entity, InteractiveElement, IntoElement, ParentElement, Role,
    StatefulInteractiveElement as _, Styled, Window, div, prelude::FluentBuilder as _, px, rgb,
    svg,
};
use gpui_kit::component::{
    Icon, IconName, Selectable as _, button::Button, h_flex, input::InputState,
    scroll::ScrollableElement, v_flex,
};
use openlogi_core::binding::{Action, ApplicationTarget, Category, GestureDirection};
use openlogi_ui::action_icons::{
    ACTIONS_RING_ICON, AIR_MOUSE_ICON, CROWN_ICON, MOVE_2D_ICON, SMART_ACTIONS_ICON,
};

pub(crate) use self::shortcut_recorder::{Recording, RecordsShortcut, ShortcutRecorder};
use crate::ui::action::localized_action_label;
use crate::ui::components::{MenuRow, control_input};
use crate::ui::section::section_label;
use crate::ui::theme::{ACCENT_BLUE, Palette, Typography as _};

mod shortcut_recorder;

/// Height cap shared by compact editor scroll harnesses.
#[cfg(test)]
pub(crate) const EDITOR_LIST_MAX_H: f32 = 360.;

/// Commit callback invoked when an action row is clicked.
pub(crate) type PickFn = Rc<dyn Fn(Action, &mut Window, &mut App)>;

/// UI picker category for `action`, grouping continuous 2D pan and rotation
/// actions under Scroll / Navigation while keeping all other categories intact.
pub(crate) fn ui_action_category(action: &Action) -> Category {
    match action {
        Action::Pan2D
        | Action::PanTouch
        | Action::PanSpaceDrag
        | Action::RotateLeft
        | Action::RotateRight
        | Action::ZoomRotate2D => Category::Scroll,
        _ => action.category(),
    }
}

/// Whether the currently selected device reports `0x1a01` 3D gyro/air-mouse
/// support (`Capabilities::sensor_3d`).
pub(crate) fn current_device_has_sensor_3d(cx: &App) -> bool {
    crate::state::AppState::try_read(cx)
        .and_then(crate::state::AppState::current_record)
        .and_then(|record| record.capabilities)
        .is_some_and(|caps| caps.sensor_3d)
}

/// The action catalog grouped by [`Category`], preserving catalog order within
/// each group and first-seen order across groups.
pub(crate) fn grouped_catalog() -> Vec<(Category, Vec<Action>)> {
    let mut sections: Vec<(Category, Vec<Action>)> = Vec::new();
    for action in Action::catalog() {
        let category = ui_action_category(&action);
        if let Some(section) = sections
            .iter_mut()
            .find(|(existing, _)| *existing == category)
        {
            section.1.push(action);
        } else {
            sections.push((category, vec![action]));
        }
    }
    sections
}

/// Icon for a gesture-mode button's five-direction summary.
pub(crate) const GESTURE_BUTTON_ICON: &str = "action-icons/move.svg";

/// Icon for one gesture direction: an arrow away from the centre, or the
/// centre itself for the click. Four come from gpui-component's bundled set
/// and the dot is vendored, but all five are lucide at the same stroke weight
/// as the action icons they sit above.
pub(crate) fn gesture_direction_icon(direction: GestureDirection) -> Icon {
    match direction {
        GestureDirection::Up => Icon::new(IconName::ArrowUp),
        GestureDirection::Down => Icon::new(IconName::ArrowDown),
        GestureDirection::Left => Icon::new(IconName::ArrowLeft),
        GestureDirection::Right => Icon::new(IconName::ArrowRight),
        GestureDirection::Click => Icon::empty().path("action-icons/circle-dot.svg"),
    }
}

/// Asset path of the vendored glyph for an action. Exhaustive so a new action
/// must deliberately choose an icon.
pub(crate) fn action_icon_path(action: &Action) -> &'static str {
    match action {
        Action::None => "action-icons/ban.svg",
        Action::LeftClick => "action-icons/mouse-left.svg",
        Action::RightClick => "action-icons/mouse-right.svg",
        Action::DoubleClick | Action::TripleClick | Action::ModifiedClick(_) => {
            "action-icons/mouse-pointer-click.svg"
        }
        Action::MiddleClick => "action-icons/mouse.svg",
        Action::MouseBack => "action-icons/circle-arrow-left.svg",
        Action::MouseForward => "action-icons/circle-arrow-right.svg",
        Action::Copy => "action-icons/copy.svg",
        Action::Paste => "action-icons/clipboard-paste.svg",
        Action::Cut => "action-icons/scissors.svg",
        Action::Undo => "action-icons/undo-2.svg",
        Action::Redo => "action-icons/redo-2.svg",
        Action::SelectAll | Action::ContextMenu | Action::Workflow(_) => {
            "action-icons/list-checks.svg"
        }
        Action::RunSmartAction(_) => SMART_ACTIONS_ICON,
        Action::CycleCrownTool => CROWN_ICON,
        Action::Pan2D | Action::PanTouch | Action::PanSpaceDrag => MOVE_2D_ICON,
        Action::PresenterAirMouse => AIR_MOUSE_ICON,
        Action::Find
        | Action::ZoomIn
        | Action::ZoomOut
        | Action::ZoomReset
        | Action::WindowsSearch => "action-icons/search.svg",
        Action::BrushSizeUp | Action::BrushSizeDown => "action-icons/palette.svg",
        Action::Save => "action-icons/save.svg",
        Action::BrowserBack => "action-icons/arrow-left.svg",
        Action::BrowserForward => "action-icons/arrow-right.svg",
        Action::NewTab => "action-icons/square-plus.svg",
        Action::CloseTab | Action::CloseWindow | Action::MediaStop => "action-icons/square-x.svg",
        Action::ReopenTab | Action::RotateLeft => "action-icons/rotate-ccw.svg",
        Action::NextTab | Action::NextKeypadPage => "action-icons/chevron-right.svg",
        Action::PrevTab | Action::PreviousKeypadPage => "action-icons/chevron-left.svg",
        Action::ReloadPage | Action::RotateRight => "action-icons/rotate-cw.svg",
        Action::MissionControl => "action-icons/layout-grid.svg",
        Action::ShowActionsRing | Action::OpenMainRing => ACTIONS_RING_ICON,
        Action::OpenSubRing(_) | Action::OpenFileExplorer => "action-icons/folder.svg",
        Action::AppExpose | Action::GShift => "action-icons/layers.svg",
        Action::PreviousDesktop | Action::SnapWindowLeft => "action-icons/square-arrow-left.svg",
        Action::NextDesktop | Action::SnapWindowRight => "action-icons/square-arrow-right.svg",
        Action::ShowDesktop
        | Action::MinimizeAllWindows
        | Action::BrightnessUp
        | Action::BrightnessDown
        | Action::MaximizeWindow
        | Action::MinimizeWindow
        | Action::MoveWindowNextMonitor
        | Action::FlowToggle
        | Action::FlowNextPeer
        | Action::FlowSwitchPeer(_) => "action-icons/monitor.svg",
        Action::LaunchpadShow
        | Action::SwitchApplications
        | Action::OpenCalculator
        | Action::OpenDefaultMail
        | Action::OpenMediaPlayer
        | Action::OpenApplication(_) => "action-icons/grid-3x3.svg",
        Action::LockScreen | Action::SignOut => "action-icons/lock.svg",
        Action::Screenshot | Action::CaptureRegion => "action-icons/camera.svg",
        Action::Sleep | Action::Hibernate | Action::ShutDown => "action-icons/moon.svg",
        Action::CycleBacklightEffect | Action::BacklightLevelUp | Action::BacklightLevelDown => {
            "action-icons/star.svg"
        }
        Action::EmojiPicker => "action-icons/heart.svg",
        Action::NotificationCenter => "action-icons/bell.svg",
        Action::SwitchInputLanguage => "action-icons/globe.svg",
        Action::OpenWindowsSettings | Action::OpenFluentLogi => "action-icons/settings.svg",
        Action::PlayPause => "action-icons/play.svg",
        Action::NextTrack | Action::MediaFastForward => "action-icons/skip-forward.svg",
        Action::PrevTrack | Action::MediaRewind => "action-icons/skip-back.svg",
        Action::VolumeUp | Action::UnmuteMic | Action::VoiceTyping => "action-icons/volume-2.svg",
        Action::VolumeDown => "action-icons/volume-1.svg",
        Action::MuteVolume | Action::ToggleMicMute | Action::MuteMic => "action-icons/volume-x.svg",
        Action::CycleDpiPresets
        | Action::SetDpiPreset(_)
        | Action::TogglePrecisionMode
        | Action::DpiShift
        | Action::InteractiveDpiControl => "action-icons/gauge.svg",
        Action::ToggleSmartShift | Action::ToggleSmoothScroll | Action::ZoomRotate2D => {
            "action-icons/refresh-cw.svg"
        }
        Action::EasySwitchChannel1 => "action-icons/square-1.svg",
        Action::EasySwitchChannel2 => "action-icons/square-2.svg",
        Action::EasySwitchChannel3 => "action-icons/square-3.svg",
        Action::ScrollUp | Action::NextDpiPreset => "action-icons/chevrons-up.svg",
        Action::ScrollDown | Action::PreviousDpiPreset => "action-icons/chevrons-down.svg",
        Action::HorizontalScrollLeft => "action-icons/chevrons-left.svg",
        Action::HorizontalScrollRight => "action-icons/chevrons-right.svg",
        Action::CustomShortcut(_)
        | Action::HoldShortcut(_)
        | Action::TapKeyHoldingModifiers(_)
        | Action::HoldModifier(_)
        | Action::TypeText(_)
        | Action::ToggleFnLock => "action-icons/keyboard.svg",
        Action::RunAppleScript(_) | Action::RunShellCommand(_) => "action-icons/terminal.svg",
    }
}

/// Platform-appropriate example shortcut placeholder (`Ctrl+Shift+P` on Windows
/// and Linux, `Cmd+Shift+P` on macOS) across all 24 localized catalogs.
pub(crate) fn shortcut_placeholder() -> gpui::SharedString {
    let raw = tr!("action_ring.shortcut_e_g_cmd_plus_shift_plus_p");
    if cfg!(target_os = "macos") {
        raw
    } else {
        raw.replace("Cmd+Shift+P", "Ctrl+Shift+P").into()
    }
}

/// Optional keyboard shortcut hint strings for built-in catalog actions so users
/// can search by chord (such as `"Ctrl+C"`, `"Win+E"`, `"Alt+F4"`, or `"F5"`).
pub(crate) fn action_shortcut_search_hint(action: &Action) -> &'static str {
    match action {
        Action::Copy => "ctrl+c cmd+c strg+c",
        Action::Paste => "ctrl+v cmd+v strg+v",
        Action::Cut => "ctrl+x cmd+x strg+x",
        Action::Undo => "ctrl+z cmd+z strg+z",
        Action::Redo => "ctrl+y ctrl+shift+z cmd+shift+z strg+y",
        Action::SelectAll => "ctrl+a cmd+a strg+a",
        Action::Find => "ctrl+f cmd+f strg+f",
        Action::Save => "ctrl+s cmd+s strg+s",
        Action::ZoomIn => "ctrl++ ctrl+=",
        Action::ZoomOut => "ctrl+-",
        Action::ZoomReset => "ctrl+0",
        Action::NewTab => "ctrl+t cmd+t strg+t",
        Action::CloseTab => "ctrl+w cmd+w strg+w",
        Action::ReopenTab => "ctrl+shift+t cmd+shift+t",
        Action::NextTab => "ctrl+tab",
        Action::PrevTab => "ctrl+shift+tab",
        Action::ReloadPage => "ctrl+r f5",
        Action::BrowserBack => "alt+left",
        Action::BrowserForward => "alt+right",
        Action::MissionControl => "win+tab",
        Action::PreviousDesktop => "ctrl+win+left",
        Action::NextDesktop => "ctrl+win+right",
        Action::ShowDesktop => "win+d",
        Action::CloseWindow => "alt+f4 cmd+q",
        Action::MaximizeWindow => "win+up",
        Action::MinimizeWindow => "win+down",
        Action::SnapWindowLeft => "win+left",
        Action::SnapWindowRight => "win+right",
        Action::MoveWindowNextMonitor => "win+shift+right",
        Action::SwitchApplications => "alt+tab ctrl+alt+tab",
        Action::LockScreen => "win+l",
        Action::Screenshot => "printscreen prtsc",
        Action::CaptureRegion => "win+shift+s",
        Action::EmojiPicker => "win+. win+;",
        Action::VoiceTyping => "win+h",
        Action::NotificationCenter => "win+n",
        Action::WindowsSearch => "win+s",
        Action::SwitchInputLanguage => "win+space alt+shift",
        Action::OpenFileExplorer => "win+e",
        Action::OpenWindowsSettings => "win+i",
        Action::MinimizeAllWindows => "win+m",
        Action::ContextMenu => "shift+f10",
        Action::Pan2D => "pan 2d drag scroll move middle drag",
        Action::PanTouch => "pan touch two finger trackpad surface drag",
        Action::PanSpaceDrag => "space+drag hand tool canvas pan photoshop figma",
        Action::RotateLeft => "rotate left counter-clockwise ccw",
        Action::RotateRight => "rotate right clockwise cw",
        Action::ZoomRotate2D => "zoom rotate 2d pinch spin gesture",
        Action::MediaFastForward => "fast forward ffwd scrub seek media",
        Action::MediaRewind => "rewind rwd scrub seek media",
        Action::PresenterAirMouse => "air mouse presenter spotlight gyro 3d pointer",
        _ => "",
    }
}

/// Dynamic direct-switch actions (`Action::FlowSwitchPeer`) for every paired
/// Flow computer in `[flow.peers]`, plus every configured library Smart Action
/// (`Action::RunSmartAction`) in `[smart_actions]`.
pub(crate) fn paired_flow_peer_actions(cx: &App) -> Vec<Action> {
    crate::state::AppState::try_read(cx)
        .map(|state| {
            let mut out: Vec<Action> = state
                .flow_config()
                .peers()
                .iter()
                .map(|peer| Action::FlowSwitchPeer(peer.name.to_string()))
                .collect();
            for id in state.smart_actions().keys() {
                out.push(Action::RunSmartAction(id.clone()));
            }
            out
        })
        .unwrap_or_default()
}

/// What a picker offers beyond the catalog, and what of it it leaves out.
#[derive(Clone, Copy, Default)]
pub(crate) struct ActionOffer<'a> {
    pub extra: &'a [Action],
    pub hidden: &'a [Action],
}

pub(crate) fn action_rows_with(
    id_prefix: &'static str,
    current: Option<&Action>,
    query: &str,
    offer: ActionOffer<'_>,
    on_pick: &PickFn,
    pal: Palette,
) -> Vec<gpui::Div> {
    let query = query.trim().to_lowercase();
    let mut catalog_index = 0usize;
    let mut sections = Vec::new();
    for (category, mut actions) in grouped_catalog() {
        actions.extend(
            offer
                .extra
                .iter()
                .filter(|a| ui_action_category(a) == category)
                .cloned(),
        );
        actions.retain(|action| {
            !offer.hidden.contains(action)
                || (action.is_presenter_air_mouse() && current == Some(action))
        });
        let category_label = rust_i18n::t!(category.translation_key());
        let category_matches = category_label.to_lowercase().contains(&query);
        // Number the full catalog before filtering so typing in the search box
        // never changes an action row's element identity.
        let actions: Vec<(usize, Action)> = actions
            .into_iter()
            .map(|action| {
                let key = catalog_index;
                catalog_index += 1;
                (key, action)
            })
            .filter(|(_, action)| {
                query.is_empty()
                    || category_matches
                    || localized_action_label(action)
                        .to_lowercase()
                        .contains(&query)
                    || action.label().to_lowercase().contains(&query)
                    || action_shortcut_search_hint(action).contains(query.as_str())
            })
            .collect();
        if actions.is_empty() {
            continue;
        }
        sections.push(
            v_flex()
                .child(editor_section(category_label.into_owned(), pal))
                .children(actions.into_iter().map(|(action_key, action)| {
                    let selected = current == Some(&action);
                    let label = localized_action_label(&action);
                    let accessible_label = label.clone();
                    let icon_path = action_icon_path(&action);
                    let on_pick = on_pick.clone();
                    MenuRow::new((id_prefix, action_key))
                        .debug_selector(|| format!("{id_prefix}-{action:?}"))
                        .selected(selected)
                        .role(Role::MenuItem)
                        .aria_label(accessible_label)
                        .child(
                            h_flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    svg()
                                        .path(icon_path)
                                        .size_4()
                                        .flex_none()
                                        .text_color(pal.text_muted),
                                )
                                .child(div().child(label)),
                        )
                        .when(selected, |row| {
                            row.child(
                                div()
                                    .debug_selector(|| format!("{id_prefix}-{action:?}-check"))
                                    .flex_none()
                                    .size_3()
                                    .child(
                                        Icon::new(IconName::Check)
                                            .size_3()
                                            .text_color(rgb(ACCENT_BLUE)),
                                    ),
                            )
                        })
                        .on_click(move |_event, window, cx| (on_pick)(action.clone(), window, cx))
                })),
        );
    }
    sections
}

/// Shared card surface for compact binding panels and menus.
///
/// Always clips children to its rounded border (`overflow_hidden`) so capped or
/// scrollable lists inside a constrained container never paint rows outside the
/// panel frame.
pub(crate) fn compact_panel(pal: Palette) -> gpui::Div {
    v_flex()
        .overflow_hidden()
        .bg(pal.panel)
        .border_1()
        .border_color(pal.border)
        .rounded(pal.card_radius)
        .shadow_md()
        .p_1p5()
}

/// A group heading inset to line up with the rows under it.
pub(crate) fn editor_section(label: impl Into<gpui::SharedString>, pal: Palette) -> gpui::Div {
    section_label(label, pal).w_full().px_2().pt_2().pb_0p5()
}

/// Compact editor title.
pub(crate) fn title(text: impl Into<gpui::SharedString>, pal: Palette) -> impl IntoElement {
    div()
        .px_2()
        .pb_1()
        .text_subheading()
        .text_color(pal.text_muted)
        .child(text.into())
}

/// Hairline separating compact editor regions.
pub(crate) fn divider(pal: Palette) -> impl IntoElement {
    div().mb_1().h(px(1.)).w_full().bg(pal.border)
}

/// Height-capped scroll region for compact editor rows, with the app's
/// scrollbar so a list taller than the cap shows that it scrolls.
///
/// The cap sits on a `min_h_0().overflow_hidden()` wrapper, not on the scrolled
/// element: [`ScrollableElement::overflow_y_scrollbar`] keeps that element as
/// the scrolled content, while `min_h_0()` + `overflow_hidden()` allow a shorter
/// parent container to shrink and clip the viewport cleanly instead of painting
/// rows past the bottom card border.
#[cfg(test)]
pub(crate) fn editor_scroll_list(
    id: &'static str,
    rows: impl IntoIterator<Item = impl IntoElement>,
) -> impl IntoElement {
    v_flex()
        .min_h_0()
        .max_h(px(EDITOR_LIST_MAX_H))
        .overflow_hidden()
        .child(div()
                .min_h_0()
                .overflow_y_scrollbar()
                // Every list shares this call site, which is the default
                // scroll-state key; the caller's id keeps each list's position.
                .id(id)
                .children(rows))
}

/// Full-height scroll region for docked Fluent 2 inspector panels, expanding to
/// fill the available rail height while strictly clipping scrolled rows inside
/// the panel bounds.
pub(crate) fn editor_fill_scroll_list(
    id: &'static str,
    rows: impl IntoIterator<Item = impl IntoElement>,
) -> impl IntoElement {
    v_flex().flex_1().min_h_0().overflow_hidden().child(
        div()
            .min_h_0()
            .overflow_y_scrollbar()
            .id(id)
            .px_2()
            .py_1p5()
            .children(rows),
    )
}

/// A single-field "Open Application or Folder" editor, matching the Action
/// Ring editor's `path_editor`. Shared by the mouse inspector and the keyboard
/// key panel: `on_pick` receives the validated target, `on_invalid` runs when
/// Add is pressed on a blank path so the owner can set `invalid`.
pub(crate) fn application_editor(
    id_prefix: &'static str,
    input: &Entity<InputState>,
    invalid: bool,
    on_invalid: Rc<dyn Fn(&mut App)>,
    on_pick: &PickFn,
    pal: Palette,
) -> impl IntoElement {
    let on_pick = on_pick.clone();
    add_field_editor(
        id_prefix,
        "application",
        tr!("action_ring.open_application_or_folder"),
        input,
        invalid,
        move |path, window, cx| match ApplicationTarget::new(path, "") {
            Ok(target) => (on_pick)(Action::OpenApplication(target), window, cx),
            Err(_) => (on_invalid)(cx),
        },
        pal,
    )
}

/// A single-field "Run Shell Command" editor, matching the Action Ring
/// editor's Power User text field. Shared the same way as
/// [`application_editor`]: `on_pick` receives the command, `on_invalid` runs
/// when Add is pressed on a blank command so the owner can set `invalid`.
pub(crate) fn command_editor(
    id_prefix: &'static str,
    input: &Entity<InputState>,
    invalid: bool,
    on_invalid: Rc<dyn Fn(&mut App)>,
    on_pick: &PickFn,
    pal: Palette,
) -> impl IntoElement {
    let on_pick = on_pick.clone();
    add_field_editor(
        id_prefix,
        "command",
        tr!("actions.run_shell_command_heading"),
        input,
        invalid,
        move |command, window, cx| match run_command_action(command) {
            Some(action) => (on_pick)(action, window, cx),
            None => (on_invalid)(cx),
        },
        pal,
    )
}

/// The action a Run Command field commits, or `None` for a blank command,
/// which would run nothing.
fn run_command_action(command: String) -> Option<Action> {
    if command.trim().is_empty() {
        None
    } else {
        Some(Action::RunShellCommand(command))
    }
}

/// The heading, text field, Add button and inline error every single-field
/// custom-action editor shares. `on_add` receives the field's text when Add
/// is pressed. `field` names the debug selectors
/// `{id_prefix}-custom-{field}-input`, `-add` and `-error`.
fn add_field_editor(
    id_prefix: &'static str,
    field: &'static str,
    heading: gpui::SharedString,
    input: &Entity<InputState>,
    invalid: bool,
    on_add: impl Fn(String, &mut Window, &mut App) + 'static,
    pal: Palette,
) -> impl IntoElement {
    let submit_input = input.clone();
    v_flex()
        .gap_1()
        .child(editor_section(heading, pal))
        .child(
            h_flex()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .debug_selector(move || format!("{id_prefix}-custom-{field}-input"))
                        .child(control_input(input).cleanable(true)),
                )
                .child(
                    Button::new(format!("{id_prefix}-custom-{field}-add"))
                        .debug_selector(move || format!("{id_prefix}-custom-{field}-add"))
                        .compact()
                        .label(tr!("common.add"))
                        .on_click(move |_, window, cx| {
                            let text = submit_input.read(cx).value().to_string();
                            on_add(text, window, cx);
                        }),
                ),
        )
        .when(invalid, |editor| {
            editor.child(
                div()
                    .debug_selector(move || format!("{id_prefix}-custom-{field}-error"))
                    .text_caption()
                    .text_color(pal.text_danger)
                    .child(tr!("action_ring.custom_action_invalid_input")),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gesture_action_catalog_includes_actions_ring() {
        let actions = grouped_catalog()
            .into_iter()
            .flat_map(|(_, actions)| actions)
            .collect::<Vec<_>>();
        assert!(actions.contains(&Action::ShowActionsRing));
    }

    #[test]
    fn classic_secrets_actions_have_icons_categories_search_hints_and_sensor_3d_filter() {
        assert_eq!(
            action_icon_path(&Action::Pan2D),
            openlogi_ui::action_icons::MOVE_2D_ICON
        );
        assert_eq!(
            action_icon_path(&Action::PanTouch),
            openlogi_ui::action_icons::MOVE_2D_ICON
        );
        assert_eq!(
            action_icon_path(&Action::PanSpaceDrag),
            openlogi_ui::action_icons::MOVE_2D_ICON
        );
        assert_eq!(
            action_icon_path(&Action::PresenterAirMouse),
            openlogi_ui::action_icons::AIR_MOUSE_ICON
        );
        for scroll_act in [
            Action::Pan2D,
            Action::PanTouch,
            Action::PanSpaceDrag,
            Action::RotateLeft,
            Action::RotateRight,
            Action::ZoomRotate2D,
        ] {
            assert_eq!(ui_action_category(&scroll_act), Category::Scroll);
            assert!(!action_shortcut_search_hint(&scroll_act).is_empty());
        }
        for media_act in [Action::MediaFastForward, Action::MediaRewind] {
            assert_eq!(ui_action_category(&media_act), Category::Media);
            assert!(!action_shortcut_search_hint(&media_act).is_empty());
        }
        assert_eq!(
            ui_action_category(&Action::PresenterAirMouse),
            Category::Mouse
        );
        assert!(action_shortcut_search_hint(&Action::PresenterAirMouse).contains("air mouse"));
    }

    #[gpui::test]
    fn presenter_air_mouse_hides_without_sensor_3d_unless_currently_bound(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(gpui_kit::init);
        let pal = cx.update(|cx| crate::ui::theme::palette(cx));
        let noop_pick: PickFn = Rc::new(|_, _, _| {});
        let hidden_rows = action_rows_with(
            "test-air",
            Some(&Action::Copy),
            "air mouse",
            ActionOffer {
                extra: &[],
                hidden: &[Action::PresenterAirMouse],
            },
            &noop_pick,
            pal,
        );
        assert!(
            hidden_rows.is_empty(),
            "PresenterAirMouse must be hidden when device lacks sensor_3d and is not currently bound"
        );

        let preserved_rows = action_rows_with(
            "test-air",
            Some(&Action::PresenterAirMouse),
            "air mouse",
            ActionOffer {
                extra: &[],
                hidden: &[Action::PresenterAirMouse],
            },
            &noop_pick,
            pal,
        );
        assert_eq!(
            preserved_rows.len(),
            1,
            "existing PresenterAirMouse binding must remain visible while editing"
        );
    }

    #[test]
    fn run_command_field_commits_its_text_and_rejects_a_blank_command() {
        assert_eq!(
            run_command_action("snipaste snip".to_string()),
            Some(Action::RunShellCommand("snipaste snip".to_string()))
        );
        assert_eq!(run_command_action(String::new()), None);
        assert_eq!(run_command_action("  \t".to_string()), None);
    }

    /// [`action_icon_path`] is exhaustive over [`Action`], so the compiler
    /// catches a missing arm - but nothing checks that the path an arm names is
    /// actually embedded, and an unembedded path renders as a blank slot with
    /// no error anywhere. [`Action::catalog`] misses the parameterised arms,
    /// which hold the only references to the keyboard and terminal glyphs.
    #[test]
    fn every_reachable_action_icon_is_embedded() {
        use gpui::AssetSource as _;
        use openlogi_core::binding::ApplicationTarget;
        use openlogi_ui::action_icons::ActionIcons;

        let combo = || "Ctrl+A".parse().expect("Ctrl+A is a valid combo");
        let uncataloged = [
            Action::SetDpiPreset(0),
            Action::CustomShortcut(combo()),
            Action::HoldShortcut(combo()),
            Action::TapKeyHoldingModifiers(combo()),
            Action::HoldModifier("Ctrl".parse().expect("Ctrl is a valid modifier")),
            Action::TypeText(String::new()),
            Action::RunShellCommand(String::new()),
            Action::RunAppleScript(String::new()),
            Action::Workflow(Vec::new()),
            Action::OpenApplication(
                ApplicationTarget::new("/usr/bin/true", "true").expect("non-empty path"),
            ),
            Action::ModifiedClick(openlogi_core::binding::ModifiedClick::new(
                "Ctrl".parse().expect("Ctrl is a valid modifier"),
                openlogi_core::binding::MouseButton::Left,
            )),
            Action::OpenSubRing("editing".to_string()),
            Action::OpenMainRing,
            Action::FlowSwitchPeer("Work PC".to_string()),
        ];
        for action in Action::catalog().into_iter().chain(uncataloged) {
            let path = action_icon_path(&action);
            assert!(
                matches!(ActionIcons.load(path), Ok(Some(_))),
                "{path}, bound to {action:?}, is not embedded"
            );
        }
    }

    #[gpui::test]
    fn editor_scroll_list_shrinks_and_clips_inside_constrained_compact_panel(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::{Context, Render, Window};

        struct ConstrainedCard;

        impl Render for ConstrainedCard {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let pal = crate::ui::theme::palette(cx);
                let rows = (0..24usize).map(|idx| {
                    div()
                        .h(px(32.))
                        .debug_selector(move || format!("capped-row-{idx}"))
                        .child(format!("Row {idx}"))
                });
                div().w(px(320.)).h(px(210.)).child(
                    compact_panel(pal)
                        .debug_selector(|| "constrained-compact-panel".into())
                        .max_h_full()
                        .child(title("Bind key", pal))
                        .child(divider(pal))
                        .child(editor_scroll_list("constrained-scroll", rows)),
                )
            }
        }

        cx.update(gpui_kit::init);
        let (_, cx) = cx.add_window_view(|_, _| ConstrainedCard);
        cx.simulate_resize(gpui::size(px(400.), px(300.)));
        cx.update(|window, cx| window.draw(cx).clear(cx));

        let card = cx
            .debug_bounds("constrained-compact-panel")
            .expect("compact panel renders");
        let viewport = cx
            .debug_bounds("scrollbar-overlay")
            .expect("scroll viewport renders");
        assert!(
            card.bottom() <= px(210.5),
            "compact panel {card:?} stayed within 210px height cap"
        );
        assert!(
            viewport.bottom() <= card.bottom() + px(0.5),
            "scroll viewport {viewport:?} must never overflow compact panel {card:?}"
        );
    }
}
