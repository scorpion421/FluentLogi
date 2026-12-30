//! Fixed binding inspector for the Buttons workspace.

use crate::ui::theme::FocusRingStyle as _;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use gpui::{
    Context, Entity, FocusHandle, FontWeight, InteractiveElement, IntoElement, ParentElement, Role,
    StatefulInteractiveElement as _, Styled, Window, div, prelude::FluentBuilder as _, px, rgb,
    svg,
};
use gpui_kit::base::Button as BaseButton;
use gpui_kit::component::{
    Disableable as _, Icon, IconName, Selectable as _,
    button::Button,
    h_flex,
    input::InputState,
    scroll::ScrollableElement as _,
    v_flex,
};
use openlogi_core::binding::{
    Action, BareModifiers, Binding, ButtonId, ClickCount, GamingLayout, GestureDirection,
    LONG_PRESS_PRESET_THRESHOLDS_MS, LongPressBinding, ModifiedClick, MouseButton, WarningTier,
    WorkflowStep, default_binding, default_binding_on, warning_tier_for_button,
};

use super::editor_mode::{Selection, ThumbwheelTapTarget};
use super::force_sensing::{PressForce, force_sensing_row};
use super::hotspots::MouseControlId;
use super::thumbwheel::{ThumbwheelDirection, ThumbwheelPreset, custom_pair_label};
use super::view::MouseModelView;
use crate::features::binding_editor::{
    ActionOffer, GESTURE_BUTTON_ICON, PickFn, action_icon_path, action_rows_with,
    application_editor, command_editor, compact_panel, editor_section, gesture_direction_icon,
};
use crate::features::workflow_editor::{
    MOUSE_BUTTONS, WorkflowDraft, WorkflowEditorCallbacks, mouse_button_short_label,
    render_workflow_editor,
};
use crate::state::AppState;
use crate::ui::action::{button_icon_path, button_translation_key, localized_action_label};
use crate::ui::components::{MenuRow, Pill, Toggle, control_button, control_input, toggle_row};
use crate::ui::theme::{
    self, ACCENT_BLUE, Palette, PressableStyle as _, SelectableStyle as _, Typography as _,
};

pub(super) const INSPECTOR_W: f32 = 328.;

#[expect(
    clippy::struct_excessive_bools,
    reason = "independent HID++ capability flags plus current-scope customization flag"
)]
#[derive(Clone, Copy)]
pub(super) struct BindingInspectorData<'a> {
    pub selected: Option<&'a Selection>,
    pub bindings: &'a BTreeMap<ButtonId, Action>,
    /// The device's G-series layout, which names the stock functions of its
    /// G buttons. `None` for a device without one.
    pub layout: Option<&'a GamingLayout>,
    pub gesture_maps: &'a BTreeMap<ButtonId, BTreeMap<GestureDirection, Action>>,
    pub dpi_gestures: bool,
    /// The device's `0x2150` thumb wheel reports a capacitive single-tap
    /// sensor (`Capabilities::thumbwheel_tap`).
    pub thumbwheel_tap: bool,
    /// The device reports raw wheel on Back/Forward, so holding one can
    /// scroll sideways (`Capabilities::virtual_thumbwheel`).
    pub virtual_thumbwheel: bool,
    /// Whether this mouse supports HID++ `0x1b04` primary click customization.
    pub supports_primary_clicks: bool,
    /// Whether primary Left/Right Click hotspots are currently shown.
    pub show_primary_clicks: bool,
    /// Buttons that hold the wheel to scroll sideways, from the global profile.
    pub wheel_hold: &'a BTreeSet<ButtonId>,
    pub editing_app: Option<&'a str>,
    pub editing_gshift: bool,
    pub overridden: Option<&'a BTreeMap<ButtonId, Action>>,
    /// Whether the currently open scope has any customized bindings that can be
    /// reset in bulk.
    pub has_custom_bindings: bool,
    /// Whether the active device has at least one configured per-app profile.
    pub has_app_profiles: bool,
    /// Measured `0x1b04` divertable control IDs on the selected device.
    pub divertable_cids: &'a [u16],
    /// The haptic panel's press-force row, present only while
    /// [`ForceSensingFacts::current`](super::force_sensing::ForceSensingFacts::current)
    /// says it shows.
    pub press_force: Option<PressForce<'a>>,
    pub extra_actions: &'a [Action],
    /// Catalog actions the picker leaves out.
    pub hidden_actions: &'a [Action],
}

#[derive(Clone, Copy)]
pub(super) struct ActionPickerContext<'a> {
    pub open: bool,
    pub search: &'a Entity<InputState>,
    pub freehand_search: &'a Entity<InputState>,
    pub shortcut_input: &'a Entity<InputState>,
    pub application_target: &'a Entity<crate::features::binding_editor::OpenTargetState>,
    pub command_input: &'a Entity<InputState>,
    pub type_text_input: &'a Entity<InputState>,
    pub workflow_step_input: &'a Entity<InputState>,
    pub workflow_open_target: &'a Entity<crate::features::binding_editor::OpenTargetState>,
    pub long_press_ms_input: &'a Entity<InputState>,
    pub workflow_steps: &'a [WorkflowStep],
    pub workflow_draft: &'a WorkflowDraft,
    pub shortcut_mode: ShortcutMode,
    /// The thumb-wheel direction the custom thumb-wheel editor binds.
    pub wheel_direction: ThumbwheelDirection,
    /// Which collapsible power-user editor pill is currently expanded.
    pub expanded_tool: Option<ExpandedPowerTool>,
    /// Draft modifier + mouse button state for the Modified Click editor.
    pub modified_click: ModifiedClickDraft,
    /// Draft modifier state for the Hold Modifier editor.
    pub hold_modifier: HoldModifierDraft,
    /// Whether Record is waiting for the next key press.
    pub shortcut_recording: bool,
    /// The Record button's area, which holds focus while recording.
    pub shortcut_record_focus: &'a FocusHandle,
    pub invalid: InvalidDrafts,
    pub freehand_direction: Option<GestureDirection>,
    pub view: &'a Entity<MouseModelView>,
    /// Flips this card's own disclosure. The thumb wheel's rotation preset
    /// and its tap each pass their own, so opening one leaves the other alone.
    pub toggle: fn(&mut MouseModelView, &mut Window, &mut Context<MouseModelView>, bool),
}

/// Which half of a `Tap & long press` mouse binding is being edited.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum MouseLongPressArm {
    #[default]
    Short,
    Long,
}

/// Collapsible power-user action editor toggled by the compact pill bar inside
/// `action_library`. Kept collapsed by default so catalog rows stay visible in
/// the initial viewport without scrolling.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ExpandedPowerTool {
    HoldModifier,
    TypeText,
    ModifiedClick,
    Workflow,
}

/// Draft modifier mask for `Action::HoldModifier`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "four independent keyboard modifier toggle pills"
)]
pub(super) struct HoldModifierDraft {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub win: bool,
}

impl Default for HoldModifierDraft {
    fn default() -> Self {
        Self {
            ctrl: true,
            shift: false,
            alt: false,
            win: false,
        }
    }
}

impl HoldModifierDraft {
    #[must_use]
    pub(super) fn from_action(action: Option<&Action>) -> Self {
        let Some(Action::HoldModifier(mods)) = action else {
            return Self::default();
        };
        let label = mods.rendered_label();
        let has = |needle: &str| {
            label
                .split('+')
                .any(|part| part.eq_ignore_ascii_case(needle))
        };
        Self {
            ctrl: has("Ctrl") || has("Control"),
            shift: has("Shift"),
            alt: has("Alt") || has("Option"),
            win: has("Win") || has("Cmd") || has("Command") || has("Super"),
        }
    }

    fn build(self) -> Option<Action> {
        let mut tokens = Vec::new();
        if self.ctrl {
            tokens.push("Ctrl");
        }
        if self.shift {
            tokens.push("Shift");
        }
        if self.alt {
            tokens.push("Alt");
        }
        if self.win {
            tokens.push("Win");
        }
        let modifiers = tokens.join("+").parse::<BareModifiers>().ok()?;
        Some(Action::HoldModifier(modifiers))
    }
}

/// Draft modifier + mouse button state for `Action::ModifiedClick`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "four independent keyboard modifier toggle pills"
)]
pub(super) struct ModifiedClickDraft {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub win: bool,
    pub button: MouseButton,
    pub count: ClickCount,
}

impl Default for ModifiedClickDraft {
    fn default() -> Self {
        Self {
            ctrl: true,
            shift: false,
            alt: false,
            win: false,
            button: MouseButton::Left,
            count: ClickCount::Single,
        }
    }
}

impl ModifiedClickDraft {
    #[must_use]
    pub(super) fn from_action(action: Option<&Action>) -> Self {
        let Some(Action::ModifiedClick(spec)) = action else {
            return Self::default();
        };
        let mods = spec.modifiers.rendered_label();
        let has = |needle: &str| {
            mods.split('+')
                .any(|part| part.eq_ignore_ascii_case(needle))
        };
        Self {
            ctrl: has("Ctrl") || has("Control"),
            shift: has("Shift"),
            alt: has("Alt") || has("Option"),
            win: has("Win") || has("Cmd") || has("Command") || has("Super"),
            button: spec.button,
            count: spec.count,
        }
    }

    fn build(self) -> Option<Action> {
        let mut tokens = Vec::new();
        if self.ctrl {
            tokens.push("Ctrl");
        }
        if self.shift {
            tokens.push("Shift");
        }
        if self.alt {
            tokens.push("Alt");
        }
        if self.win {
            tokens.push("Win");
        }
        let modifiers = tokens.join("+").parse::<BareModifiers>().ok()?;
        Some(Action::ModifiedClick(ModifiedClick::with_count(
            modifiers,
            self.button,
            self.count,
        )))
    }
}

/// Which custom-action editors rejected their last Add, so each shows an
/// inline error until its text changes or the picker reopens.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent per-field validation flags for inline custom editors"
)]
pub(super) struct InvalidDrafts {
    pub shortcut: Option<ShortcutError>,
    pub application: bool,
    pub command: bool,
    pub type_text: bool,
    pub modified_click: bool,
    pub hold_modifier: bool,
}

/// Why the custom shortcut editor shows an error.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ShortcutError {
    /// The typed text, or the recorded key, is not a chord a shortcut can
    /// send.
    Unrecognized,
    /// Record saw Shift with a digit or symbol key, which it cannot record
    /// (see [`Recording::ShiftedSymbol`]). Typing the chord still works.
    ///
    /// [`Recording::ShiftedSymbol`]: crate::features::binding_editor::Recording::ShiftedSymbol
    ShiftedSymbol,
}

/// Whether the custom shortcut editor records a tapped chord, a held chord,
/// or held modifiers paired with a tapped key.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum ShortcutMode {
    #[default]
    Tap,
    Hold,
    HoldModifiersTapKey,
}

impl ShortcutMode {
    fn action(self, combo: openlogi_core::binding::KeyCombo) -> Action {
        match self {
            Self::Tap => Action::CustomShortcut(combo),
            Self::Hold => Action::HoldShortcut(combo),
            Self::HoldModifiersTapKey => Action::TapKeyHoldingModifiers(combo),
        }
    }
}

pub(super) fn binding_inspector(
    data: BindingInspectorData<'_>,
    picker: ActionPickerContext<'_>,
    cx: &Context<MouseModelView>,
) -> gpui::Div {
    let pal = theme::palette(cx);
    let body = match data.selected {
        None => empty_inspector(&data, picker, pal, cx),
        Some(selection) => {
            let panel = if let Some((button, direction)) = selection.button() {
                button_inspector(
                    button,
                    direction,
                    selection.long_press_arm(),
                    &data,
                    picker,
                    pal,
                    cx,
                )
            } else {
                thumbwheel_body(&data, picker, pal, cx)
            };
            if data.editing_gshift {
                v_flex()
                    .gap_4()
                    .child(panel)
                    .child(mx_shift_main_wheel_card(&data, picker, pal))
                    .child(freehand_fn_motion_card(&data, picker, pal, cx))
            } else {
                panel
            }
        }
    };

    v_flex()
        .w(px(INSPECTOR_W))
        .h_full()
        .min_h_0()
        .flex_shrink_0()
        .debug_selector(|| "binding-inspector".into())
        .border_l_1()
        .border_color(pal.border)
        .bg(pal.panel)
        .child(
            div()
                .id("button-inspector-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scrollbar()
                .p_4()
                .child(body),
        )
}

fn empty_inspector(
    data: &BindingInspectorData<'_>,
    picker: ActionPickerContext<'_>,
    pal: Palette,
    cx: &Context<MouseModelView>,
) -> gpui::Div {
    let app = data.editing_app;
    let real_app_override_count =
        AppState::try_read(cx).and_then(AppState::editing_app_total_override_count);
    let override_count = if let Some(count) = real_app_override_count {
        count
    } else if data.editing_gshift {
        let mut keys: BTreeSet<ButtonId> = data.gesture_maps.keys().copied().collect();
        if let Some(ov) = data.overridden {
            keys.extend(ov.keys().copied());
        }
        keys.len()
    } else {
        data.overridden.map_or(0, BTreeMap::len)
    };
    let has_custom_bindings = data.has_custom_bindings;
    let summary = match (app, override_count) {
        (Some(app), 0) => tr!(
            "profiles.app_profile_no_overrides",
            app => app.to_string()
        ),
        (Some(app), 1) => tr!(
            "profiles.app_profile_single_override",
            app => app.to_string()
        ),
        (Some(app), count) => tr!(
            "profiles.app_profile_override_count",
            app => app.to_string(),
            count => count.to_string()
        ),
        (None, _) => tr!("profiles.select_device_button_description"),
    };
    v_flex()
        .gap_3()
        .children(crate::ui::safety::last_left_click_blocked_banner(pal, cx))
        .children(crate::ui::safety::pending_safety_revert_banner(pal, cx))
        .child(inspector_heading(
            tr!("actions.button_inspector"),
            None,
            pal,
        ))
        .child(div().text_body().text_color(pal.text_muted).child(summary))
        .when(data.editing_gshift, |panel| {
            panel
                .child(mx_shift_main_wheel_card(data, picker, pal))
                .child(freehand_fn_motion_card(data, picker, pal, cx))
        })
        .when(data.supports_primary_clicks, |panel| {
            panel
                .child(toggle_row(
                    "inspector-primary-clicks-row",
                    pal,
                    tr!("pointer.customize_primary_clicks"),
                    tr!("pointer.customize_primary_clicks_description"),
                    Toggle::new("inspector-primary-clicks-toggle")
                        .selected(data.show_primary_clicks)
                        .on_change(|checked, _window, cx| {
                            let show = *checked;
                            AppState::apply(cx, move |state| {
                                state.commit_show_primary_clicks(show)
                            });
                        }),
                ))
                .child(
                    control_button("inspector-swap-primary-clicks")
                        .debug_selector(|| "inspector-swap-primary-clicks".into())
                        .w_full()
                        .label(tr!("pointer.swap_primary_clicks"))
                        .on_click(|_, _, cx| {
                            AppState::apply(cx, AppState::swap_primary_clicks);
                        }),
                )
        })
        .when(has_custom_bindings, |panel| {
            panel.child(
                control_button("inspector-reset-all-bindings")
                    .debug_selector(|| "inspector-reset-all-bindings".into())
                    .w_full()
                    .icon(IconName::Undo)
                    .label(if app.is_some() {
                        tr!("profiles.reset_profile_dialog")
                    } else {
                        tr!("profiles.reset_all_bindings_dialog")
                    })
                    .on_click(|_, window, cx| {
                        crate::features::profiles::confirm_reset_scope_bindings(false, window, cx);
                    }),
            )
        })
}

#[expect(
    clippy::too_many_lines,
    reason = "the button inspector lays out its rows inline"
)]
fn button_inspector(
    button: ButtonId,
    direction: GestureDirection,
    long_press_arm: MouseLongPressArm,
    data: &BindingInspectorData<'_>,
    picker: ActionPickerContext<'_>,
    pal: Palette,
    cx: &Context<MouseModelView>,
) -> gpui::Div {
    let gesture_map = data.gesture_maps.get(&button);
    let overridden = data
        .overridden
        .is_some_and(|overrides| overrides.contains_key(&button))
        || (data.editing_gshift && gesture_map.is_some());
    if let Some(gesture_map) = gesture_map {
        return gesture_inspector(button, gesture_map, direction, data, picker, pal, cx);
    }

    let action = data
        .bindings
        .get(&button)
        .cloned()
        .unwrap_or_else(|| default_binding_on(data.layout, button));
    let can_long_press = !data.editing_gshift
        && !button.is_os_hook_button()
        && !matches!(button, ButtonId::Thumbwheel | ButtonId::ThumbwheelDoubleTap);
    let active_long_press: Option<LongPressBinding> = if can_long_press {
        AppState::try_read(cx)
            .and_then(|state| state.current_full_binding(button))
            .and_then(|binding| match binding {
                Binding::LongPress(lp) => Some(lp),
                _ => None,
            })
    } else {
        None
    };
    let displayed_action = active_long_press.as_ref().map_or_else(
        || action.clone(),
        |lp| match long_press_arm {
            MouseLongPressArm::Short => lp.short().clone(),
            MouseLongPressArm::Long => lp.long().clone(),
        },
    );
    let in_long_press = active_long_press.is_some();
    let observer = picker.view.clone();
    let lp_for_pick = active_long_press.clone();
    let on_pick: PickFn = Rc::new(move |picked, _window, cx| {
        if let Some(lp) = &lp_for_pick {
            let (short, long) = match long_press_arm {
                MouseLongPressArm::Short => (picked, lp.long().clone()),
                MouseLongPressArm::Long => (lp.short().clone(), picked),
            };
            let threshold = lp.threshold_ms();
            AppState::apply(cx, move |state| {
                state.commit_long_press_binding(button, short, long, threshold)
            });
        } else {
            AppState::apply(cx, |state| state.commit_binding(button, picked));
        }
        observer.update(cx, |view, cx| {
            view.close_action_picker();
            cx.notify();
        });
    });
    let tier = warning_tier_for_button(button);
    let is_primary_click = matches!(button, ButtonId::LeftClick | ButtonId::RightClick);

    v_flex()
        .gap_3()
        .children(crate::ui::safety::last_left_click_blocked_banner(pal, cx))
        .children(crate::ui::safety::pending_safety_revert_banner(pal, cx))
        .child(inspector_heading(
            tr!(button_translation_key(button)),
            Some(button_status(button, &action, data, overridden)),
            pal,
        ))
        .children(crate::ui::safety::control_warning_infobar(tier, pal))
        .when(tier != WarningTier::None, |panel| {
            panel.child(crate::ui::safety::panic_chord_hint(pal))
        })
        .when(is_primary_click, |panel| {
            panel.child(
                control_button("inspector-button-swap-primary-clicks")
                    .w_full()
                    .label(tr!("pointer.swap_primary_clicks"))
                    .on_click(|_, _, cx| {
                        AppState::apply(cx, AppState::swap_primary_clicks);
                    }),
            )
        })
        .when(can_long_press, |panel| {
            panel.child(mouse_long_press_mode_section(
                button,
                active_long_press.as_ref(),
                &action,
                long_press_arm,
                picker.long_press_ms_input,
                picker.view,
                pal,
            ))
        })
        .child(current_action_card(&displayed_action, picker, pal))
        .children(wheel_hold_section(
            button,
            data,
            picker.view,
            pal,
        ))
        .children(apply_to_all_apps_section(
            "inspector-button",
            button,
            data.has_app_profiles,
            data.editing_gshift,
            pal,
            cx,
        ))
        .when(overridden, |panel| {
            let observer = picker.view.clone();
            panel.child(
                control_button("inspector-use-default")
                    .w_full()
                    .icon(IconName::Undo)
                    .label(tr!("profiles.use_the_default_profile"))
                    .on_click(move |_, _, cx| {
                        AppState::apply(cx, |state| state.clear_app_binding(button));
                        observer.update(cx, |view, cx| {
                            view.close_action_picker();
                            cx.notify();
                        });
                    }),
            )
        })
        .when(
            data.editing_app.is_none()
                && (in_long_press || !is_button_factory_default(button, &action, data)),
            |panel| {
                let observer = picker.view.clone();
                panel.child(
                    control_button("inspector-reset-default")
                        .debug_selector(|| "inspector-reset-default".into())
                        .w_full()
                        .icon(IconName::Undo)
                        .label(tr!("profiles.reset_to_factory_default"))
                        .on_click(move |_, _, cx| {
                            AppState::apply(cx, |state| state.clear_binding(button));
                            observer.update(cx, |view, cx| {
                                view.close_action_picker();
                                view.select_gesture_direction(GestureDirection::Click);
                                cx.notify();
                            });
                        }),
                )
            },
        )
        .when(
            can_enable_gestures(
                button,
                data.divertable_cids,
                data.gesture_maps.contains_key(&button),
                data.editing_app,
                data.editing_gshift,
            ),
            |panel| {
                let observer = picker.view.clone();
                let unavailable = button == ButtonId::DpiToggle && !data.dpi_gestures;
                panel
                    .child(
                        control_button("inspector-use-gestures")
                        .debug_selector(|| "inspector-use-gestures".into())
                        .w_full()
                        .icon(Icon::empty().path(GESTURE_BUTTON_ICON))
                        .label(tr!("actions.use_gestures"))
                        .disabled(unavailable)
                        .on_click(move |_, _, cx| {
                            AppState::apply(cx, |state| state.commit_gesture_mode(button, true));
                            observer.update(cx, |view, cx| {
                                view.select_gesture_direction(GestureDirection::Click);
                                cx.notify();
                            });
                        }),
                )
                .when(unavailable, |panel| {
                    panel.child(
                        div()
                            .text_body()
                            .text_color(pal.text_muted)
                            .child(tr!("actions.dpi_gestures_unavailable")),
                    )
                })
        })
        .children(
            data.press_force
                .map(|press_force| force_sensing_row(press_force, pal)),
        )
        .when(picker.open, |panel| {
            let mut hidden_for_button: Vec<Action> = data.hidden_actions.to_vec();
            if matches!(button, ButtonId::LeftClick | ButtonId::RightClick) {
                for action in [Action::SignOut, Action::Hibernate, Action::ShutDown]
                    .into_iter()
                    .filter(Action::requires_power_confirmation)
                {
                    if !hidden_for_button.contains(&action) {
                        hidden_for_button.push(action);
                    }
                }
            }
            panel.child(action_library(
                "inspector-action",
                Some(&displayed_action),
                picker,
                ActionOffer {
                    extra: if in_long_press {
                        &[]
                    } else {
                        data.extra_actions
                    },
                    hidden: &hidden_for_button,
                },
                if in_long_press {
                    Release::None
                } else {
                    Release::Delivered
                },
                &on_pick,
                pal,
                cx,
            ))
        })
}

/// Whether `button` currently matches its factory default binding and mode in
/// the Default profile.
fn is_button_factory_default(
    button: ButtonId,
    action: &Action,
    data: &BindingInspectorData<'_>,
) -> bool {
    if data.wheel_hold.contains(&button) {
        return false;
    }
    match (button, data.gesture_maps.get(&button)) {
        (ButtonId::GestureButton, Some(map)) => GestureDirection::ALL.into_iter().all(|dir| {
            gesture_action(map, button, dir) == openlogi_core::binding::default_gesture_binding(dir)
        }),
        (ButtonId::GestureButton, None) | (_, Some(_)) => false,
        (_, None) => *action == default_binding_on(data.layout, button),
    }
}

/// The heading's status line. A button that holds the wheel is customized
/// even while its press keeps the default action.
fn button_status(
    button: ButtonId,
    action: &Action,
    data: &BindingInspectorData<'_>,
    overridden: bool,
) -> gpui::SharedString {
    let default = is_button_factory_default(button, action, data);
    match (data.editing_app, overridden, default) {
        (Some(app), true, _) => tr!("actions.overridden_in_app", app => app.to_string()),
        (Some(_), false, _) => tr!("profiles.inherited_from_default"),
        (None, _, true) => tr!("pointer.device_default"),
        (None, _, false) => tr!("profiles.customized"),
    }
}

/// Back/Forward's wheel-hold switch in the Default or open per-app profile.
fn wheel_hold_section(
    button: ButtonId,
    data: &BindingInspectorData<'_>,
    view: &Entity<MouseModelView>,
    pal: Palette,
) -> Option<gpui::AnyElement> {
    if data.editing_gshift {
        return None;
    }
    let enabled = data.wheel_hold.contains(&button);
    (button.supports_wheel_hold() && (data.virtual_thumbwheel || enabled))
        .then(|| wheel_hold_row(button, enabled, view, pal).into_any_element())
}

/// Back/Forward's wheel-hold switch. Shown only in the global profile: a
/// per-app entry holds one action, so the mode is device-wide. Turning it
/// off stays possible on a device that does not report raw wheel, so a
/// binding carried over from another mouse can be removed.
///
/// The gesture inspector offers it too. Turning it on there leaves gesture
/// mode, stashing the direction map, so the selected direction goes back
/// to Click as "Use a single action" does.
fn wheel_hold_row(
    button: ButtonId,
    enabled: bool,
    view: &Entity<MouseModelView>,
    pal: Palette,
) -> impl IntoElement {
    let observer = view.clone();
    toggle_row(
        "inspector-wheel-hold-row",
        pal,
        tr!("actions.hold_to_scroll_sideways"),
        tr!("actions.hold_to_scroll_sideways_description"),
        Toggle::new("inspector-wheel-hold-toggle")
            .selected(enabled)
            .on_change(move |enabled, _window, cx| {
                AppState::apply(cx, |state| state.commit_wheel_hold(button, *enabled));
                if *enabled {
                    observer.update(cx, |view, cx| {
                        view.select_gesture_direction(GestureDirection::Click);
                        cx.notify();
                    });
                }
            }),
    )
}

fn apply_to_all_apps_section(
    id_prefix: &'static str,
    button: ButtonId,
    has_app_profiles: bool,
    editing_gshift: bool,
    pal: Palette,
    cx: &Context<MouseModelView>,
) -> Option<gpui::Div> {
    if !has_app_profiles || editing_gshift {
        return None;
    }
    let applied_count =
        AppState::try_read(cx).and_then(|state| state.last_applied_to_all_apps_count(button));
    Some(
        v_flex()
            .w_full()
            .gap_1()
            .child(
                control_button(format!("{id_prefix}-apply-all-apps"))
                    .debug_selector(move || format!("{id_prefix}-apply-all-apps"))
                    .w_full()
                    .outline()
                    .label(tr!("classic_gems.apply_to_all_apps"))
                    .on_click(move |_, _, cx| {
                        AppState::apply(cx, |state| state.apply_binding_to_all_apps(button).1);
                    }),
            )
            .when_some(applied_count, |col, count| {
                col.child(
                    div()
                        .debug_selector(move || format!("{id_prefix}-applied-all-apps"))
                        .text_caption()
                        .text_color(pal.text_muted)
                        .child(tr!(
                            "classic_gems.applied_to_all_apps",
                            count => count.to_string()
                        )),
                )
            }),
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FreehandFnPreset {
    Off,
    Desktops,
    Media,
    Zoom,
    Custom,
}

impl FreehandFnPreset {
    const ALL: [Self; 5] = [
        Self::Off,
        Self::Desktops,
        Self::Media,
        Self::Zoom,
        Self::Custom,
    ];

    fn label(self) -> gpui::SharedString {
        match self {
            Self::Off => tr!("classic_gems.freehand_preset_off"),
            Self::Desktops => tr!("classic_gems.freehand_preset_desktops"),
            Self::Media => tr!("classic_gems.freehand_preset_media"),
            Self::Zoom => tr!("classic_gems.freehand_preset_zoom"),
            Self::Custom => tr!("classic_gems.freehand_preset_custom"),
        }
    }

    fn map(self) -> Option<BTreeMap<GestureDirection, Action>> {
        match self {
            Self::Off => Some(BTreeMap::new()),
            Self::Desktops => Some(BTreeMap::from([
                (GestureDirection::Left, Action::PreviousDesktop),
                (GestureDirection::Right, Action::NextDesktop),
                (GestureDirection::Up, Action::MissionControl),
                (GestureDirection::Down, Action::ShowDesktop),
            ])),
            Self::Media => Some(BTreeMap::from([
                (GestureDirection::Up, Action::VolumeUp),
                (GestureDirection::Down, Action::VolumeDown),
                (GestureDirection::Left, Action::PrevTrack),
                (GestureDirection::Right, Action::NextTrack),
            ])),
            Self::Zoom => Some(BTreeMap::from([
                (GestureDirection::Up, Action::ZoomIn),
                (GestureDirection::Down, Action::ZoomOut),
                (GestureDirection::Left, Action::HorizontalScrollLeft),
                (GestureDirection::Right, Action::HorizontalScrollRight),
            ])),
            Self::Custom => None,
        }
    }

    fn recognize(current: &BTreeMap<GestureDirection, Action>) -> Self {
        if current.is_empty() {
            return Self::Off;
        }
        for candidate in [Self::Desktops, Self::Media, Self::Zoom] {
            if candidate.map().as_ref() == Some(current) {
                return candidate;
            }
        }
        Self::Custom
    }
}

const FREEHAND_DIRECTIONS: [GestureDirection; 4] = [
    GestureDirection::Up,
    GestureDirection::Down,
    GestureDirection::Left,
    GestureDirection::Right,
];

fn mx_shift_main_wheel_row(
    row_id: &'static str,
    btn: ButtonId,
    is_selected: bool,
    current_action: &Action,
    view: Entity<MouseModelView>,
    pal: Palette,
) -> MenuRow {
    let action_label = localized_action_label(current_action);
    let action_icon = action_icon_path(current_action);
    MenuRow::new(row_id)
        .debug_selector(move || row_id.into())
        .selected(is_selected)
        .role(Role::Button)
        .child(
            h_flex()
                .min_w_0()
                .gap_2()
                .child(
                    svg()
                        .path(button_icon_path(btn))
                        .size_4()
                        .flex_none()
                        .text_color(pal.text_muted),
                )
                .child(
                    v_flex()
                        .min_w_0()
                        .child(div().text_body().child(tr!(button_translation_key(btn))))
                        .child(
                            h_flex()
                                .min_w_0()
                                .items_center()
                                .gap_1p5()
                                .child(
                                    svg()
                                        .path(action_icon)
                                        .size_3p5()
                                        .flex_none()
                                        .text_color(pal.text_muted),
                                )
                                .child(
                                    div()
                                        .truncate()
                                        .text_caption()
                                        .text_color(pal.text_muted)
                                        .child(action_label),
                                ),
                        ),
                ),
        )
        .when(is_selected, |row| {
            row.child(
                Icon::new(IconName::Check)
                    .size_3()
                    .text_color(rgb(ACCENT_BLUE)),
            )
        })
        .on_click(move |_, window, cx| {
            view.update(cx, |this, cx| {
                this.select(MouseControlId::Button(btn));
                if is_selected {
                    this.open_action_picker(window, cx);
                }
                cx.notify();
            });
        })
}

fn mx_shift_main_wheel_card(
    data: &BindingInspectorData<'_>,
    picker: ActionPickerContext<'_>,
    pal: Palette,
) -> gpui::Div {
    let selected_button = data.selected.and_then(Selection::button).map(|(b, _)| b);
    let wheel_controls = [
        ("mx-shift-main-wheel-up", ButtonId::MainWheelUp),
        ("mx-shift-main-wheel-down", ButtonId::MainWheelDown),
    ];

    v_flex()
        .debug_selector(|| "mx-shift-main-wheel-card".into())
        .w_full()
        .gap_2p5()
        .p_3()
        .rounded(pal.card_radius)
        .border_1()
        .border_color(pal.border)
        .bg(pal.control)
        .child(
            v_flex()
                .gap_1()
                .child(
                    div()
                        .text_body()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.text_primary)
                        .child(tr!("classic_secrets.mx_shift_main_wheel_title")),
                )
                .child(
                    div()
                        .text_caption()
                        .text_color(pal.text_muted)
                        .child(tr!("classic_secrets.mx_shift_main_wheel_description")),
                ),
        )
        .child(
            v_flex()
                .w_full()
                .gap_1()
                .children(wheel_controls.into_iter().map(|(row_id, btn)| {
                    let current_action = data
                        .bindings
                        .get(&btn)
                        .cloned()
                        .unwrap_or_else(|| default_binding_on(data.layout, btn));
                    mx_shift_main_wheel_row(
                        row_id,
                        btn,
                        selected_button == Some(btn),
                        &current_action,
                        picker.view.clone(),
                        pal,
                    )
                })),
        )
}

#[expect(
    clippy::too_many_lines,
    reason = "lays out Fluent 2 free-hand Fn motion preset pills, 4 direction rows, and inline action picker"
)]
fn freehand_fn_motion_card(
    data: &BindingInspectorData<'_>,
    picker: ActionPickerContext<'_>,
    pal: Palette,
    cx: &Context<MouseModelView>,
) -> gpui::Div {
    let (gestures, app_overridden, scoped_app_name, duolink_ready) =
        AppState::try_read(cx).map_or_else(
            || (BTreeMap::new(), false, None, true),
            |state| {
                (
                    state.current_fn_freehand_gestures(),
                    state.editing_app_has_fn_freehand_override(),
                    state
                        .editing_app()
                        .map(|app| crate::features::profiles::profile_name(state, app)),
                    state.any_keyboard_has_fn_duolink_enabled(),
                )
            },
        );
    let active_preset = FreehandFnPreset::recognize(&gestures);
    let active_dir = picker.freehand_direction;
    let query = picker
        .freehand_search
        .read(cx)
        .value()
        .trim()
        .to_lowercase();

    v_flex()
        .debug_selector(|| "freehand-fn-motion-card".into())
        .w_full()
        .gap_2p5()
        .p_3()
        .rounded(pal.card_radius)
        .border_1()
        .border_color(pal.border)
        .bg(pal.control)
        .child(
            v_flex()
                .gap_1()
                .child(
                    div()
                        .text_body()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.text_primary)
                        .child(tr!("classic_gems.freehand_fn_title")),
                )
                .when_some(scoped_app_name, |col, app_name| {
                    col.child(
                        div()
                            .text_caption()
                            .text_color(pal.text_muted)
                            .child(if app_overridden {
                                tr!("actions.overridden_in_app", app => app_name)
                            } else {
                                tr!("profiles.inherited_from_default")
                            }),
                    )
                })
                .child(
                    div()
                        .text_caption()
                        .text_color(pal.text_muted)
                        .child(tr!("classic_gems.freehand_fn_description")),
                )
                .when(!duolink_ready, |col| {
                    col.child(
                        v_flex()
                            .debug_selector(|| "freehand-fn-duolink-hint".into())
                            .w_full()
                            .gap_0p5()
                            .mt_1()
                            .p_2()
                            .rounded(pal.control_radius)
                            .border_1()
                            .border_color(pal.border)
                            .bg(pal.panel)
                            .child(
                                div()
                                    .text_caption()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.text_primary)
                                    .child(tr!("device.fn_duolink_title")),
                            )
                            .child(
                                div()
                                    .text_caption()
                                    .text_color(pal.text_muted)
                                    .child(tr!("device.fn_duolink_description")),
                            ),
                    )
                }),
        )
        .child(
            h_flex()
                .w_full()
                .flex_wrap()
                .gap_1()
                .children(FreehandFnPreset::ALL.into_iter().enumerate().map(
                    |(idx, preset)| {
                        let view_preset = picker.view.clone();
                        Pill::new(("freehand-fn-preset", idx), preset.label())
                            .selected(active_preset == preset)
                            .on_click(move |_, window, cx| {
                                if let Some(next_map) = preset.map() {
                                    AppState::apply(cx, move |state| {
                                        state.commit_fn_freehand_gestures(next_map)
                                    });
                                    view_preset.update(cx, |v, cx| {
                                        v.close_freehand_direction();
                                        cx.notify();
                                    });
                                } else {
                                    view_preset.update(cx, |v, cx| {
                                        if v.freehand_direction.is_none() {
                                            v.toggle_freehand_direction(
                                                GestureDirection::Up,
                                                window,
                                                cx,
                                            );
                                        }
                                    });
                                }
                            })
                    },
                )),
        )
        .child(
            v_flex()
                .w_full()
                .gap_1()
                .children(FREEHAND_DIRECTIONS.into_iter().enumerate().map(
                    |(idx, direction)| {
                        let current_action = gestures
                            .get(&direction)
                            .cloned()
                            .unwrap_or(Action::None);
                        let selected = active_dir == Some(direction);
                        let view_row = picker.view.clone();
                        MenuRow::new(("freehand-fn-dir", idx))
                            .selected(selected)
                            .role(Role::Button)
                            .child(
                                h_flex()
                                    .min_w_0()
                                    .gap_2()
                                    .child(gesture_direction_icon(direction).size_4())
                                    .child(
                                        v_flex()
                                            .min_w_0()
                                            .child(
                                                div()
                                                    .text_body()
                                                    .child(tr!(direction.translation_key())),
                                            )
                                            .child(
                                                div()
                                                    .truncate()
                                                    .text_caption()
                                                    .text_color(pal.text_muted)
                                                    .child(localized_action_label(&current_action)),
                                            ),
                                    ),
                            )
                            .on_click(move |_, window, cx| {
                                view_row.update(cx, |v, cx| {
                                    v.toggle_freehand_direction(direction, window, cx);
                                });
                            })
                    },
                )),
        )
        .when(app_overridden, |card| {
            let view_reset = picker.view.clone();
            card.child(
                control_button("freehand-fn-use-default")
                    .w_full()
                    .outline()
                    .icon(IconName::Undo)
                    .label(tr!("profiles.use_the_default_profile"))
                    .on_click(move |_, _, cx| {
                        AppState::apply(cx, AppState::clear_app_fn_freehand_gestures);
                        view_reset.update(cx, |v, cx| {
                            v.close_freehand_direction();
                            cx.notify();
                        });
                    }),
            )
        })
        .when_some(active_dir, |card, direction| {
            let current_dir_action = gestures
                .get(&direction)
                .cloned()
                .unwrap_or(Action::None);
            let view_pick = picker.view.clone();
            let view_clear = picker.view.clone();
            let on_pick: PickFn = Rc::new(move |picked, _window, cx| {
                AppState::apply(cx, move |state| {
                    state.commit_fn_freehand_gesture_direction(direction, Some(picked))
                });
                view_pick.update(cx, |v, cx| {
                    v.close_freehand_direction();
                    cx.notify();
                });
            });
            let flow_extra = crate::features::binding_editor::paired_flow_peer_actions(cx);
            let rows = action_rows_with(
                "freehand-fn-pick",
                Some(&current_dir_action),
                &query,
                ActionOffer {
                    extra: &flow_extra,
                    hidden: data.hidden_actions,
                },
                &on_pick,
                pal,
            );
            card.child(
                v_flex()
                    .w_full()
                    .gap_2()
                    .pt_1()
                    .child(
                        control_input(picker.freehand_search)
                            .cleanable(true)
                            .prefix(IconName::Search),
                    )
                    .child(
                        MenuRow::new("freehand-fn-pick-none")
                            .selected(matches!(current_dir_action, Action::None))
                            .role(Role::Button)
                            .child(
                                h_flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        svg()
                                            .path(action_icon_path(&Action::None))
                                            .size_4()
                                            .flex_none()
                                            .text_color(pal.text_muted),
                                    )
                                    .child(div().child(localized_action_label(&Action::None))),
                            )
                            .on_click(move |_, _, cx| {
                                AppState::apply(cx, move |state| {
                                    state.commit_fn_freehand_gesture_direction(direction, None)
                                });
                                view_clear.update(cx, |v, cx| {
                                    v.close_freehand_direction();
                                    cx.notify();
                                });
                            }),
                    )
                    .child(
                        compact_panel(pal).child(
                            div()
                                .id("freehand-fn-picker-scroll")
                                .max_h(px(220.0))
                                .overflow_y_scrollbar()
                                .children(rows),
                        ),
                    ),
            )
        })
}

fn gesture_reset_button(
    button: ButtonId,
    overridden: bool,
    editing_app_or_gshift: bool,
    is_default: bool,
    view: &Entity<MouseModelView>,
) -> Option<gpui::AnyElement> {
    if overridden {
        let observer = view.clone();
        return Some(
            control_button("inspector-use-default")
                .w_full()
                .icon(IconName::Undo)
                .label(tr!("profiles.use_the_default_profile"))
                .on_click(move |_, _, cx| {
                    AppState::apply(cx, |state| state.clear_app_binding(button));
                    observer.update(cx, |view, cx| {
                        view.close_action_picker();
                        view.select_gesture_direction(GestureDirection::Click);
                        cx.notify();
                    });
                })
                .into_any_element(),
        );
    }
    if !editing_app_or_gshift && !is_default {
        let observer = view.clone();
        return Some(
            control_button("inspector-reset-default")
                .debug_selector(|| "inspector-reset-default".into())
                .w_full()
                .icon(IconName::Undo)
                .label(tr!("profiles.reset_to_factory_default"))
                .on_click(move |_, _, cx| {
                    AppState::apply(cx, |state| state.clear_binding(button));
                    observer.update(cx, |view, cx| {
                        view.close_action_picker();
                        view.select_gesture_direction(GestureDirection::Click);
                        cx.notify();
                    });
                })
                .into_any_element(),
        );
    }
    None
}
fn gesture_inspector(
    button: ButtonId,
    gesture_map: &BTreeMap<GestureDirection, Action>,
    direction: GestureDirection,
    data: &BindingInspectorData<'_>,
    picker: ActionPickerContext<'_>,
    pal: Palette,
    cx: &Context<MouseModelView>,
) -> gpui::Div {
    // Gesture mode never holds the wheel, so the switch here is off and only
    // turning it on is useful, which needs measured raw wheel.
    let offer_wheel_hold =
        !data.editing_gshift && button.supports_wheel_hold() && data.virtual_thumbwheel;
    let current = gesture_action(gesture_map, button, direction);
    let observer = picker.view.clone();
    let on_pick: PickFn = Rc::new(move |action, _window, cx| {
        AppState::apply(cx, |state| {
            state.commit_gesture_binding(button, direction, action)
        });
        observer.update(cx, |view, cx| {
            view.close_action_picker();
            cx.notify();
        });
    });
    let turn_off = picker.view.clone();
    let is_default = is_button_factory_default(button, &current, data);
    let overridden = data
        .overridden
        .is_some_and(|overrides| overrides.contains_key(&button))
        || data.editing_gshift;
    let status = if data.editing_app.is_some() && !data.editing_gshift {
        button_status(button, &current, data, overridden)
    } else {
        tr!("actions.five_directions")
    };

    v_flex()
        .gap_3()
        .child(inspector_heading(
            tr!(button_translation_key(button)),
            Some(status),
            pal,
        ))
        .child(gesture_presets_row(button, gesture_map, pal))
        .child(gesture_directions(
            direction,
            gesture_map,
            button,
            picker.view,
            pal,
        ))
        .child(current_action_card(&current, picker, pal))
        .when(offer_wheel_hold, |panel| {
            panel.child(wheel_hold_row(button, false, picker.view, pal))
        })
        .child(
            control_button("inspector-single-action")
                .debug_selector(|| "inspector-single-action".into())
                .w_full()
                .label(tr!("actions.use_a_single_action"))
                .on_click(move |_, _, cx| {
                    AppState::apply(cx, |state| state.commit_gesture_mode(button, false));
                    turn_off.update(cx, |view, cx| {
                        view.select_gesture_direction(GestureDirection::Click);
                        cx.notify();
                    });
                }),
        )
        .children(apply_to_all_apps_section(
            "inspector-gesture",
            button,
            data.has_app_profiles,
            data.editing_gshift,
            pal,
            cx,
        ))
        .children(gesture_reset_button(
            button,
            overridden,
            data.editing_app.is_some() || data.editing_gshift,
            is_default,
            picker.view,
        ))
        .children(
            data.press_force
                .map(|press_force| force_sensing_row(press_force, pal)),
        )
        .when(picker.open, |panel| {
            panel.child(action_library(
                "inspector-gesture-action",
                Some(&current),
                picker,
                ActionOffer {
                    extra: &[],
                    hidden: data.hidden_actions,
                },
                Release::Delivered,
                &on_pick,
                pal,
                cx,
            ))
        })
}

fn gesture_directions(
    active: GestureDirection,
    gesture_map: &BTreeMap<GestureDirection, Action>,
    button: ButtonId,
    view: &Entity<MouseModelView>,
    pal: Palette,
) -> impl IntoElement {
    v_flex()
        .gap_1()
        .child(editor_section(tr!("actions.direction"), pal))
        .children(
            GestureDirection::ALL
                .into_iter()
                .enumerate()
                .map(|(index, direction)| {
                    let selected = direction == active;
                    let action = gesture_action(gesture_map, button, direction);
                    let view = view.clone();
                    let aria_label = format!(
                        "{}: {}",
                        tr!(direction.translation_key()),
                        localized_action_label(&action)
                    );
                    MenuRow::new(("inspector-direction", index))
                        .selected(selected)
                        .role(Role::Button)
                        .aria_label(aria_label)
                        .child(
                            h_flex()
                                .min_w_0()
                                .gap_2()
                                // `.size_4()` is not decoration: a bare `Icon`
                                // falls through to the current font size, which
                                // would leave these a step under the 16px leading
                                // column the action rows below use.
                                .child(gesture_direction_icon(direction).size_4())
                                .child(
                                    v_flex()
                                        .min_w_0()
                                        .child(
                                            div()
                                                .text_body()
                                                .child(tr!(direction.translation_key())),
                                        )
                                        .child(
                                            div()
                                                .truncate()
                                                .text_caption()
                                                .text_color(pal.text_muted)
                                                .child(localized_action_label(&action)),
                                        ),
                                ),
                        )
                        .when(selected, |row| {
                            row.child(
                                Icon::new(IconName::Check)
                                    .size_3()
                                    .text_color(rgb(ACCENT_BLUE)),
                            )
                        })
                        .on_click(move |_, _, cx| {
                            view.update(cx, |view, cx| {
                                view.select_gesture_direction(direction);
                                cx.notify();
                            });
                        })
                }),
        )
}

/// Whether the inspector may promote `button` into 5-direction gesture mode in
/// the Default, per-application, or `MX-Shift` (`G-Shift`) scope.
fn can_enable_gestures(
    button: ButtonId,
    divertable_cids: &[u16],
    has_stored_gesture: bool,
    _editing_app: Option<&str>,
    _editing_gshift: bool,
) -> bool {
    button.supports_gesture_mode_with_cids(divertable_cids) || has_stored_gesture
}

fn thumbwheel_body(
    data: &BindingInspectorData<'_>,
    picker: ActionPickerContext<'_>,
    pal: Palette,
    cx: &Context<MouseModelView>,
) -> gpui::Div {
    let wheel_direction = data
        .selected
        .and_then(Selection::thumbwheel_custom_direction)
        .unwrap_or(picker.wheel_direction);
    let tap_target = data
        .selected
        .map_or(ThumbwheelTapTarget::Single, Selection::thumbwheel_tap_target);
    let preset_picker = ActionPickerContext {
        open: data
            .selected
            .is_some_and(Selection::thumbwheel_presets_open),
        toggle: MouseModelView::toggle_thumbwheel_preset_picker,
        wheel_direction,
        ..picker
    };
    let single_tap_picker = ActionPickerContext {
        open: picker.open && tap_target == ThumbwheelTapTarget::Single,
        toggle: MouseModelView::toggle_action_picker,
        ..picker
    };
    let double_tap_picker = ActionPickerContext {
        open: picker.open && tap_target == ThumbwheelTapTarget::Double,
        toggle: MouseModelView::toggle_thumbwheel_double_tap_picker,
        ..picker
    };
    v_flex()
        .gap_3()
        .child(thumbwheel_inspector(data, preset_picker, pal, cx))
        .when(offers_thumbwheel_tap(data), |panel| {
            panel.child(thumbwheel_tap_section(data, single_tap_picker, pal, cx))
        })
        .when(offers_thumbwheel_double_tap(data), |panel| {
            panel.child(thumbwheel_double_tap_section(
                data,
                double_tap_picker,
                pal,
                cx,
            ))
        })
}

fn offers_thumbwheel_double_tap(data: &BindingInspectorData<'_>) -> bool {
    if offers_thumbwheel_tap(data) {
        return true;
    }
    let dt_action = data
        .bindings
        .get(&ButtonId::ThumbwheelDoubleTap)
        .cloned()
        .unwrap_or_else(|| default_binding(ButtonId::ThumbwheelDoubleTap));
    let dt_overridden = data
        .overridden
        .is_some_and(|overrides| overrides.contains_key(&ButtonId::ThumbwheelDoubleTap));
    dt_action != default_binding(ButtonId::ThumbwheelDoubleTap) || dt_overridden
}

/// Whether the thumb-wheel inspector shows the capacitive tap section.
///
/// Shown when the device's `0x2150` `getThumbwheelInfo` reports
/// `supports_single_tap`, or when `config.toml` already carries a non-default
/// or per-app tap binding (for example migrated from an MX Master 3S onto an
/// MX Master 4) so the user can still inspect and reset it.
fn offers_thumbwheel_tap(data: &BindingInspectorData<'_>) -> bool {
    if data.thumbwheel_tap {
        return true;
    }
    let tap_action = data
        .bindings
        .get(&ButtonId::Thumbwheel)
        .cloned()
        .unwrap_or_else(|| default_binding(ButtonId::Thumbwheel));
    let tap_overridden = data
        .overridden
        .is_some_and(|overrides| overrides.contains_key(&ButtonId::Thumbwheel));
    tap_action != default_binding(ButtonId::Thumbwheel) || tap_overridden
}

#[expect(
    clippy::too_many_lines,
    reason = "the thumb-wheel inspector lays out its rows inline"
)]
fn thumbwheel_inspector(
    data: &BindingInspectorData<'_>,
    picker: ActionPickerContext<'_>,
    pal: Palette,
    cx: &Context<MouseModelView>,
) -> gpui::Div {
    let bindings = data.bindings;
    let editing_app = data.editing_app;
    let overridden = data.overridden;
    let backward = bindings
        .get(&ButtonId::ThumbwheelScrollDown)
        .cloned()
        .unwrap_or_else(|| default_binding(ButtonId::ThumbwheelScrollDown));
    let forward = bindings
        .get(&ButtonId::ThumbwheelScrollUp)
        .cloned()
        .unwrap_or_else(|| default_binding(ButtonId::ThumbwheelScrollUp));
    let current = ThumbwheelPreset::recognize(&backward, &forward);
    let is_overridden = overridden.is_some_and(|overrides| {
        overrides.contains_key(&ButtonId::ThumbwheelScrollDown)
            || overrides.contains_key(&ButtonId::ThumbwheelScrollUp)
    });
    let is_default = backward == default_binding(ButtonId::ThumbwheelScrollDown)
        && forward == default_binding(ButtonId::ThumbwheelScrollUp);
    let status = match (editing_app, is_overridden, is_default) {
        (Some(app), true, _) => tr!("actions.overridden_in_app", app => app.to_string()),
        (Some(_), false, _) => tr!("profiles.inherited_from_default"),
        (None, _, true) => tr!("pointer.device_default"),
        (None, _, false) => tr!("profiles.customized"),
    };
    let current_label = current.map_or_else(
        || custom_pair_label(&backward, &forward),
        ThumbwheelPreset::localized_label,
    );
    let current_icon = current.map_or("action-icons/chevrons-right.svg", ThumbwheelPreset::icon);
    let observer = picker.view.clone();

    v_flex()
        .gap_3()
        .child(inspector_heading(
            tr!("pointer.thumb_wheel"),
            Some(status),
            pal,
        ))
        .child(selection_card(
            "inspector-current-thumbwheel-preset",
            tr!("common.preset"),
            current_icon,
            current_label,
            picker,
            pal,
        ))
        .when(picker.open, |panel| {
            panel.child(
                v_flex()
                    .gap_1()
                    .debug_selector(|| "inspector-thumbwheel-presets".into())
                    .child(editor_section(tr!("common.preset"), pal))
                    .children(ThumbwheelPreset::ALL.into_iter().enumerate().map(
                        |(index, preset)| {
                            let selected = current == Some(preset);
                            let observer = observer.clone();
                            let preset_label = preset.localized_label();
                            MenuRow::new(("inspector-thumbwheel", index))
                                .selected(selected)
                                .role(Role::Button)
                                .aria_label(preset_label.clone())
                                .child(
                                    h_flex()
                                        .items_center()
                                        .gap_2()
                                        .child(
                                            svg()
                                                .path(preset.icon())
                                                .size_4()
                                                .text_color(pal.text_muted),
                                        )
                                        .child(div().child(preset_label)),
                                )
                                .when(selected, |row| {
                                    row.child(
                                        Icon::new(IconName::Check)
                                            .size_3()
                                            .text_color(rgb(ACCENT_BLUE)),
                                    )
                                })
                                .on_click(move |_, _, cx| {
                                    AppState::apply(cx, |state| {
                                        state.commit_thumbwheel_preset(preset)
                                    });
                                    observer.update(cx, |view, cx| {
                                        view.close_thumbwheel_preset_picker();
                                        cx.notify();
                                    });
                                })
                        },
                    ))
                    .child(thumbwheel_custom_editor(
                        [
                            (ThumbwheelDirection::Up, &forward),
                            (ThumbwheelDirection::Down, &backward),
                        ],
                        data,
                        picker,
                        pal,
                        cx,
                    )),
            )
        })
        .when(is_overridden, |panel| {
            let observer = picker.view.clone();
            panel.child(
                Button::new("inspector-thumbwheel-use-default")
                    .w_full()
                    .icon(IconName::Undo)
                    .label(tr!("profiles.use_the_default_profile"))
                    .on_click(move |_, _, cx| {
                        AppState::apply(cx, AppState::clear_app_thumbwheel);
                        observer.update(cx, |view, cx| {
                            view.close_thumbwheel_preset_picker();
                            cx.notify();
                        });
                    }),
            )
        })
        .when(editing_app.is_none() && !is_default, |panel| {
            let observer = picker.view.clone();
            panel.child(
                control_button("inspector-thumbwheel-reset-default")
                    .debug_selector(|| "inspector-thumbwheel-reset-default".into())
                    .w_full()
                    .icon(IconName::Undo)
                    .label(tr!("profiles.reset_to_factory_default"))
                    .on_click(move |_, _, cx| {
                        AppState::apply(cx, AppState::reset_thumbwheel_rotation);
                        observer.update(cx, |view, cx| {
                            view.close_thumbwheel_preset_picker();
                            cx.notify();
                        });
                    }),
            )
        })
}

/// The thumb wheel's capacitive tap, bound like a button below the rotation
/// preset in the wheel's inspector.
fn thumbwheel_tap_section(
    data: &BindingInspectorData<'_>,
    picker: ActionPickerContext<'_>,
    pal: Palette,
    cx: &Context<MouseModelView>,
) -> gpui::Div {
    let tap_action = data
        .bindings
        .get(&ButtonId::Thumbwheel)
        .cloned()
        .unwrap_or_else(|| default_binding(ButtonId::Thumbwheel));
    let tap_overridden = data
        .overridden
        .is_some_and(|overrides| overrides.contains_key(&ButtonId::Thumbwheel));
    let is_tap_default = tap_action == default_binding(ButtonId::Thumbwheel);
    let tap_status = match (data.editing_app, tap_overridden, is_tap_default) {
        (Some(app), true, _) => tr!("actions.overridden_in_app", app => app.to_string()),
        (Some(_), false, _) => tr!("profiles.inherited_from_default"),
        (None, _, true) => tr!("pointer.device_default"),
        (None, _, false) => tr!("profiles.customized"),
    };
    let tap_observer = picker.view.clone();
    let on_pick_tap: PickFn = Rc::new(move |action, _window, cx| {
        AppState::apply(cx, |state| {
            state.commit_binding(ButtonId::Thumbwheel, action)
        });
        tap_observer.update(cx, |view, cx| {
            view.close_action_picker();
            cx.notify();
        });
    });

    v_flex()
        .gap_3()
        .child(inspector_heading(
            tr!("pointer.thumb_wheel_tap"),
            Some(tap_status),
            pal,
        ))
        .child(
            div()
                .text_caption()
                .text_color(pal.text_muted)
                .child(tr!("actions.thumbwheel_tap_pulse_only")),
        )
        .child(current_action_card(&tap_action, picker, pal))
        .when(picker.open, |panel| {
            panel.child(action_library(
                "inspector-thumbwheel-tap",
                Some(&tap_action),
                picker,
                ActionOffer {
                    // Held actions last for a press. A tap releases immediately,
                    // so the button-only extras (DPI Shift, G Shift) stay off
                    // this list. The catalog already leaves them out.
                    extra: &[],
                    hidden: data.hidden_actions,
                },
                Release::None,
                &on_pick_tap,
                pal,
                cx,
            ))
        })
        .when(tap_overridden, |panel| {
            let observer = picker.view.clone();
            panel.child(
                control_button("inspector-thumbwheel-tap-use-default")
                    .w_full()
                    .icon(IconName::Undo)
                    .label(tr!("profiles.use_the_default_profile"))
                    .on_click(move |_, _, cx| {
                        AppState::apply(cx, |state| state.clear_app_binding(ButtonId::Thumbwheel));
                        observer.update(cx, |view, cx| {
                            view.close_action_picker();
                            cx.notify();
                        });
                    }),
            )
        })
        .when(data.editing_app.is_none() && !is_tap_default, |panel| {
            let observer = picker.view.clone();
            panel.child(
                control_button("inspector-thumbwheel-tap-reset-default")
                    .debug_selector(|| "inspector-thumbwheel-tap-reset-default".into())
                    .w_full()
                    .icon(IconName::Undo)
                    .label(tr!("profiles.reset_to_factory_default"))
                    .on_click(move |_, _, cx| {
                        AppState::apply(cx, |state| state.clear_binding(ButtonId::Thumbwheel));
                        observer.update(cx, |view, cx| {
                            view.close_action_picker();
                            cx.notify();
                        });
                    }),
            )
        })
        .children(apply_to_all_apps_section(
            "inspector-thumbwheel-tap",
            ButtonId::Thumbwheel,
            data.has_app_profiles,
            data.editing_gshift,
            pal,
            cx,
        ))
}

/// The thumb wheel's capacitive double tap (`ButtonId::ThumbwheelDoubleTap`),
/// rendered beneath [`thumbwheel_tap_section`].
#[expect(
    clippy::too_many_lines,
    reason = "thumb wheel double-tap section lays out localized status header, current action card, inline picker, reset controls, and apply-to-all-apps action"
)]
fn thumbwheel_double_tap_section(
    data: &BindingInspectorData<'_>,
    picker: ActionPickerContext<'_>,
    pal: Palette,
    cx: &Context<MouseModelView>,
) -> gpui::Div {
    let tap_action = data
        .bindings
        .get(&ButtonId::ThumbwheelDoubleTap)
        .cloned()
        .unwrap_or_else(|| default_binding(ButtonId::ThumbwheelDoubleTap));
    let tap_overridden = data
        .overridden
        .is_some_and(|overrides| overrides.contains_key(&ButtonId::ThumbwheelDoubleTap));
    let is_tap_default = tap_action == default_binding(ButtonId::ThumbwheelDoubleTap);
    let tap_status = match (data.editing_app, tap_overridden, is_tap_default) {
        (Some(app), true, _) => tr!("actions.overridden_in_app", app => app.to_string()),
        (Some(_), false, _) => tr!("profiles.inherited_from_default"),
        (None, _, true) => tr!("pointer.device_default"),
        (None, _, false) => tr!("profiles.customized"),
    };
    let tap_observer = picker.view.clone();
    let on_pick_tap: PickFn = Rc::new(move |action, _window, cx| {
        AppState::apply(cx, |state| {
            state.commit_binding(ButtonId::ThumbwheelDoubleTap, action)
        });
        tap_observer.update(cx, |view, cx| {
            view.close_action_picker();
            cx.notify();
        });
    });

    v_flex()
        .debug_selector(|| "inspector-thumbwheel-double-tap-section".into())
        .gap_3()
        .child(inspector_heading(
            tr!("pointer.thumb_wheel_double_tap"),
            Some(tap_status),
            pal,
        ))
        .child(
            div()
                .text_caption()
                .text_color(pal.text_muted)
                .child(tr!("actions.thumbwheel_tap_pulse_only")),
        )
        .child(
            selection_card(
                "inspector-current-thumbwheel-double-tap",
                tr!("actions.current_action"),
                action_icon_path(&tap_action),
                localized_action_label(&tap_action),
                picker,
                pal,
            ),
        )
        .when(picker.open, |panel| {
            panel.child(action_library(
                "inspector-thumbwheel-double-tap",
                Some(&tap_action),
                picker,
                ActionOffer {
                    extra: &[],
                    hidden: data.hidden_actions,
                },
                Release::None,
                &on_pick_tap,
                pal,
                cx,
            ))
        })
        .when(tap_overridden, |panel| {
            let observer = picker.view.clone();
            panel.child(
                control_button("inspector-thumbwheel-double-tap-use-default")
                    .debug_selector(|| "inspector-thumbwheel-double-tap-use-default".into())
                    .w_full()
                    .icon(IconName::Undo)
                    .label(tr!("profiles.use_the_default_profile"))
                    .on_click(move |_, _, cx| {
                        AppState::apply(cx, |state| {
                            state.clear_app_binding(ButtonId::ThumbwheelDoubleTap)
                        });
                        observer.update(cx, |view, cx| {
                            view.close_action_picker();
                            cx.notify();
                        });
                    }),
            )
        })
        .when(data.editing_app.is_none() && !is_tap_default, |panel| {
            let observer = picker.view.clone();
            panel.child(
                control_button("inspector-thumbwheel-double-tap-reset-default")
                    .debug_selector(|| "inspector-thumbwheel-double-tap-reset-default".into())
                    .w_full()
                    .icon(IconName::Undo)
                    .label(tr!("profiles.reset_to_factory_default"))
                    .on_click(move |_, _, cx| {
                        AppState::apply(cx, |state| {
                            state.clear_binding(ButtonId::ThumbwheelDoubleTap)
                        });
                        observer.update(cx, |view, cx| {
                            view.close_action_picker();
                            cx.notify();
                        });
                    }),
            )
        })
        .children(apply_to_all_apps_section(
            "inspector-thumbwheel-double-tap",
            ButtonId::ThumbwheelDoubleTap,
            data.has_app_profiles,
            data.editing_gshift,
            pal,
            cx,
        ))
}

/// Custom actions for the thumb wheel, one direction at a time: the
/// Up / Down choice, then the same action library a button's picker offers.
/// A pick binds only the chosen direction, so the pair can mix any actions.
fn thumbwheel_custom_editor(
    current: [(ThumbwheelDirection, &Action); 2],
    data: &BindingInspectorData<'_>,
    picker: ActionPickerContext<'_>,
    pal: Palette,
    cx: &Context<MouseModelView>,
) -> impl IntoElement {
    let direction = picker.wheel_direction;
    // A wheel turn fires its action once, so an action that lasts as long as
    // its press (DPI Shift, G-Shift, a held chord) would do nothing or tap.
    let extra: Vec<Action> = data
        .extra_actions
        .iter()
        .filter(|action| !action.is_held())
        .cloned()
        .collect();
    let current_action = current
        .into_iter()
        .find_map(|(side, action)| (side == direction).then_some(action));
    let observer = picker.view.clone();
    let on_pick: PickFn = Rc::new(move |action, _window, cx| {
        AppState::apply(cx, |state| state.commit_binding(direction.button(), action));
        observer.update(cx, |view, cx| {
            view.close_thumbwheel_preset_picker();
            cx.notify();
        });
    });
    v_flex()
        .gap_2()
        .pt_2()
        .child(editor_section(tr!("common.custom"), pal))
        .child(
            h_flex()
                .gap_2()
                .children(ThumbwheelDirection::ALL.into_iter().map(|option| {
                    let (id, label) = match option {
                        ThumbwheelDirection::Up => ("up", tr!("pointer.thumb_wheel_up")),
                        ThumbwheelDirection::Down => ("down", tr!("pointer.thumb_wheel_down")),
                    };
                    let selected = option == direction;
                    let view = picker.view.clone();
                    control_button(format!("inspector-thumbwheel-direction-{id}"))
                        .debug_selector(move || format!("inspector-thumbwheel-direction-{id}"))
                        .selected(selected)
                        .when(selected, |button| {
                            button.selected_border(true, pal).selected_fill(true)
                        })
                        .label(label)
                        .on_click(move |_, _, cx| {
                            view.update(cx, |view, cx| {
                                view.set_thumbwheel_custom_direction(option);
                                cx.notify();
                            });
                        })
                })),
        )
        .child(action_library(
            "inspector-thumbwheel-action",
            current_action,
            picker,
            ActionOffer {
                extra: &extra,
                hidden: data.hidden_actions,
            },
            Release::None,
            &on_pick,
            pal,
            cx,
        ))
}

fn inspector_heading(
    title: gpui::SharedString,
    status: Option<gpui::SharedString>,
    pal: Palette,
) -> impl IntoElement {
    v_flex()
        .gap_1()
        .child(div().text_heading().child(title))
        .children(status.map(|status| {
            div()
                .text_caption()
                .text_color(pal.text_muted)
                .child(status)
        }))
}

fn current_action_card(
    action: &Action,
    picker: ActionPickerContext<'_>,
    pal: Palette,
) -> impl IntoElement {
    selection_card(
        "inspector-current-action",
        tr!("actions.current_action"),
        action_icon_path(action),
        localized_action_label(action),
        picker,
        pal,
    )
}

fn selection_card(
    id: &'static str,
    caption: gpui::SharedString,
    icon: &'static str,
    value: gpui::SharedString,
    picker: ActionPickerContext<'_>,
    pal: Palette,
) -> impl IntoElement {
    let view = picker.view.clone();
    let toggle = picker.toggle;
    let opening = !picker.open;
    let accessible_label = value.clone();
    BaseButton::new(id)
        .debug_selector(move || id.to_string())
        .accessibility_label(accessible_label)
        .aria_expanded(picker.open)
        .flex()
        .flex_col()
        .items_stretch()
        .gap_2()
        .rounded(pal.control_radius)
        .border_1()
        .border_color(pal.border)
        .bg(pal.control)
        .p_3()
        .cursor_pointer()
        .pressable_fill(false, pal)
        .focus_visible(move |card| card.focus_ring(pal))
        .child(
            div()
                .text_caption()
                .text_color(pal.text_muted)
                .child(caption),
        )
        .child(
            h_flex()
                .items_center()
                .justify_between()
                .gap_3()
                .child(
                    h_flex()
                        .min_w_0()
                        .items_center()
                        .gap_2()
                        .child(
                            svg()
                                .path(icon)
                                .size_4()
                                .flex_none()
                                .text_color(pal.text_muted),
                        )
                        .child(div().min_w_0().truncate().text_body().child(value)),
                )
                .child(
                    svg()
                        .path(if picker.open {
                            "action-icons/chevrons-up.svg"
                        } else {
                            "action-icons/chevrons-down.svg"
                        })
                        .size_3()
                        .flex_none()
                        .text_color(pal.text_muted),
                ),
        )
        .on_click(move |_, window, cx| {
            view.update(cx, |model, cx| {
                toggle(model, window, cx, opening);
                cx.notify();
            });
        })
}

/// Whether the control the picker binds delivers a release, so a held action
/// can last as long as its press. Thumb-wheel turns fire once and have none.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Release {
    Delivered,
    None,
}

#[expect(
    clippy::too_many_arguments,
    reason = "the library takes the picker's whole context plus what the control offers"
)]
fn action_library(
    id_prefix: &'static str,
    current: Option<&Action>,
    picker: ActionPickerContext<'_>,
    offer: ActionOffer<'_>,
    release: Release,
    on_pick: &PickFn,
    pal: Palette,
    cx: &Context<MouseModelView>,
) -> impl IntoElement {
    let query = picker.search.read(cx).value();
    let mut combined_extra: Vec<Action> = offer.extra.to_vec();
    for peer_action in crate::features::binding_editor::paired_flow_peer_actions(cx) {
        if !combined_extra.contains(&peer_action) {
            combined_extra.push(peer_action);
        }
    }
    let merged_offer = ActionOffer {
        extra: &combined_extra,
        hidden: offer.hidden,
    };
    let rows = action_rows_with(id_prefix, current, &query, merged_offer, on_pick, pal);
    v_flex()
        .gap_2()
        .pt_1()
        .child(custom_shortcut_editor(
            id_prefix, &picker, release, on_pick, pal,
        ))
        .child(application_editor(
            id_prefix,
            picker.application_target,
            picker.invalid.application,
            Rc::new({
                let view = picker.view.clone();
                move |cx| {
                    view.update(cx, |view, cx| {
                        view.edit_picker_drafts(|drafts| drafts.invalid.application = true);
                        cx.notify();
                    });
                }
            }),
            on_pick,
            pal,
        ))
        .child(command_editor(
            id_prefix,
            picker.command_input,
            picker.invalid.command,
            Rc::new({
                let view = picker.view.clone();
                move |cx| {
                    view.update(cx, |view, cx| {
                        view.edit_picker_drafts(|drafts| drafts.invalid.command = true);
                        cx.notify();
                    });
                }
            }),
            on_pick,
            pal,
        ))
        .child(power_tools_launcher(
            id_prefix, current, &picker, release, on_pick, pal,
        ))
        .child(editor_section(tr!("actions.actions"), pal))
        .child(control_input(picker.search).cleanable(true))
        .child(
            v_flex()
                .gap_0p5()
                .when(rows.is_empty(), |list| {
                    list.child(
                        div()
                            .py_3()
                            .text_body()
                            .text_color(pal.text_muted)
                            .child(tr!("actions.no_actions_found")),
                    )
                })
                .children(rows),
        )
}

/// A single-field "Custom Shortcut" editor, matching the Action Ring editor's
/// `shortcut_editor` (`features/action_ring/editor.rs`) so the same custom
/// action is reachable from the plain per-button picker, not just the ring.
/// Record fills the field from the next key press; Add commits the field.
#[expect(
    clippy::too_many_lines,
    reason = "the editor lays out its mode, field and error rows inline"
)]
fn custom_shortcut_editor(
    id_prefix: &'static str,
    picker: &ActionPickerContext<'_>,
    release: Release,
    on_pick: &PickFn,
    pal: Palette,
) -> impl IntoElement {
    let input = picker.shortcut_input;
    // Without a release a held chord could only be tapped, so only Tap is offered.
    let mode = match release {
        Release::Delivered => picker.shortcut_mode,
        Release::None => ShortcutMode::Tap,
    };
    let recording = picker.shortcut_recording;
    let view = picker.view;
    let submit_input = input.clone();
    let on_pick = on_pick.clone();
    let record_view = view.clone();
    let view = view.clone();
    v_flex()
        .gap_1()
        .child(editor_section(tr!("action_ring.custom_shortcut"), pal))
        .when(release == Release::Delivered, |editor| {
            editor.child(
                h_flex()
                    .flex_wrap()
                    .gap_1p5()
                    .child(shortcut_mode_button(
                        id_prefix,
                        picker,
                        ShortcutMode::Tap,
                        pal,
                    ))
                    .child(shortcut_mode_button(
                        id_prefix,
                        picker,
                        ShortcutMode::Hold,
                        pal,
                    ))
                    .child(shortcut_mode_button(
                        id_prefix,
                        picker,
                        ShortcutMode::HoldModifiersTapKey,
                        pal,
                    )),
            )
        })
        .child(
            h_flex()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .debug_selector(move || format!("{id_prefix}-custom-shortcut-input"))
                        .child(control_input(input).cleanable(true)),
                )
                .child(
                    div().track_focus(picker.shortcut_record_focus).child(
                        Button::new(format!("{id_prefix}-custom-shortcut-record"))
                            .debug_selector(move || format!("{id_prefix}-custom-shortcut-record"))
                            .compact()
                            .selected(recording)
                            .label(if recording {
                                tr!("common.cancel")
                            } else {
                                tr!("actions.record_shortcut")
                            })
                            .on_click(move |_, window, cx| {
                                record_view.update(cx, |view, cx| {
                                    view.toggle_shortcut_recording(window, cx);
                                });
                            }),
                    ),
                )
                .child(
                    Button::new(format!("{id_prefix}-custom-shortcut-add"))
                        .debug_selector(move || format!("{id_prefix}-custom-shortcut-add"))
                        .compact()
                        .label(tr!("common.add"))
                        .on_click(move |_, window, cx| {
                            let shortcut = submit_input.read(cx).value().to_string();
                            match shortcut.parse::<openlogi_core::binding::KeyCombo>() {
                                Ok(combo) => (on_pick)(mode.action(combo), window, cx),
                                Err(_) => view.update(cx, |view, cx| {
                                    view.edit_picker_drafts(|drafts| {
                                        drafts.invalid.shortcut = Some(ShortcutError::Unrecognized);
                                    });
                                    cx.notify();
                                }),
                            }
                        }),
                ),
        )
        .when(recording, |editor| {
            editor.child(
                div()
                    .debug_selector(move || format!("{id_prefix}-custom-shortcut-recording"))
                    .text_caption()
                    .text_color(pal.text_muted)
                    .child(tr!("actions.press_the_shortcut_to_record")),
            )
        })
        .when_some(picker.invalid.shortcut, |editor, error| {
            editor.child(
                div()
                    .debug_selector(move || format!("{id_prefix}-custom-shortcut-error"))
                    .text_caption()
                    .text_color(pal.text_danger)
                    .child(match error {
                        ShortcutError::Unrecognized => {
                            tr!("action_ring.custom_action_invalid_input")
                        }
                        ShortcutError::ShiftedSymbol => tr!("actions.shifted_symbol_unrecordable"),
                    }),
            )
        })
}

/// One Tap / Hold segment of the custom shortcut editor; the current mode
/// takes the selected border and fill.
fn shortcut_mode_button(
    id_prefix: &'static str,
    picker: &ActionPickerContext<'_>,
    option: ShortcutMode,
    pal: Palette,
) -> impl IntoElement {
    let (id, label) = match option {
        ShortcutMode::Tap => ("tap", tr!("actions.shortcut_tap")),
        ShortcutMode::Hold => ("hold", tr!("actions.shortcut_hold")),
        ShortcutMode::HoldModifiersTapKey => ("hold-mods", tr!("actions.shortcut_hold_modifiers")),
    };
    let selected = picker.shortcut_mode == option;
    let view = picker.view.clone();
    control_button(format!("{id_prefix}-shortcut-{id}"))
        .debug_selector(move || format!("{id_prefix}-shortcut-{id}"))
        .selected(selected)
        .when(selected, |button| {
            button.selected_border(true, pal).selected_fill(true)
        })
        .label(label)
        .on_click(move |_, _, cx| {
            view.update(cx, |view, cx| {
                view.edit_picker_drafts(|drafts| drafts.shortcut_mode = option);
                cx.notify();
            });
        })
}

fn gesture_action(
    gesture_map: &BTreeMap<GestureDirection, Action>,
    button: ButtonId,
    direction: GestureDirection,
) -> Action {
    gesture_map.get(&direction).cloned().unwrap_or_else(|| {
        if direction == GestureDirection::Click {
            default_binding(button)
        } else {
            Action::None
        }
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GesturePreset {
    Desktops,
    MediaVolume,
    ZoomScroll,
    BrightnessTabs,
}

impl GesturePreset {
    const ALL: [Self; 4] = [
        Self::Desktops,
        Self::MediaVolume,
        Self::ZoomScroll,
        Self::BrightnessTabs,
    ];

    fn label(self) -> gpui::SharedString {
        match self {
            Self::Desktops => tr!("presets.gesture_preset_desktops"),
            Self::MediaVolume => tr!("presets.gesture_preset_media_volume"),
            Self::ZoomScroll => tr!("presets.gesture_preset_zoom_scroll"),
            Self::BrightnessTabs => tr!("presets.gesture_preset_brightness_tabs"),
        }
    }

    fn directions(self) -> [(GestureDirection, Action); 4] {
        match self {
            Self::Desktops => [
                (GestureDirection::Up, Action::MissionControl),
                (GestureDirection::Down, Action::ShowDesktop),
                (GestureDirection::Left, Action::PreviousDesktop),
                (GestureDirection::Right, Action::NextDesktop),
            ],
            Self::MediaVolume => [
                (GestureDirection::Up, Action::VolumeUp),
                (GestureDirection::Down, Action::VolumeDown),
                (GestureDirection::Left, Action::PrevTrack),
                (GestureDirection::Right, Action::NextTrack),
            ],
            Self::ZoomScroll => [
                (GestureDirection::Up, Action::ZoomIn),
                (GestureDirection::Down, Action::ZoomOut),
                (GestureDirection::Left, Action::HorizontalScrollLeft),
                (GestureDirection::Right, Action::HorizontalScrollRight),
            ],
            Self::BrightnessTabs => [
                (GestureDirection::Up, Action::BrightnessUp),
                (GestureDirection::Down, Action::BrightnessDown),
                (GestureDirection::Left, Action::PrevTab),
                (GestureDirection::Right, Action::NextTab),
            ],
        }
    }

    fn matches(self, gesture_map: &BTreeMap<GestureDirection, Action>) -> bool {
        self.directions()
            .into_iter()
            .all(|(dir, expected)| gesture_map.get(&dir) == Some(&expected))
    }
}

fn gesture_presets_row(
    button: ButtonId,
    gesture_map: &BTreeMap<GestureDirection, Action>,
    pal: Palette,
) -> impl IntoElement {
    v_flex()
        .gap_1()
        .child(editor_section(tr!("common.presets"), pal))
        .child(
            h_flex()
                .w_full()
                .flex_wrap()
                .gap_1()
                .children(GesturePreset::ALL.into_iter().map(|preset| {
                    let selected = preset.matches(gesture_map);
                    Pill::new(
                        gpui::SharedString::from(format!("gesture-preset-{preset:?}")),
                        preset.label(),
                    )
                    .selected(selected)
                    .on_click(move |_, _, cx| {
                        AppState::apply(cx, |state| {
                            state.commit_gesture_preset(button, preset.directions())
                        });
                    })
                })),
        )
}

/// Compact 24px pill launcher row for Hold Modifier, Type Text, Modified Click,
/// and Smart Actions, plus the expanded inline editor when one pill is toggled
/// open.
fn power_tools_launcher(
    id_prefix: &'static str,
    current: Option<&Action>,
    picker: &ActionPickerContext<'_>,
    release: Release,
    on_pick: &PickFn,
    pal: Palette,
) -> impl IntoElement {
    let current_cloned = current.cloned();
    let expanded = picker
        .expanded_tool
        .filter(|tool| release == Release::Delivered || *tool != ExpandedPowerTool::HoldModifier);
    let mut tools = Vec::with_capacity(4);
    if release == Release::Delivered {
        tools.push((
            ExpandedPowerTool::HoldModifier,
            "hold-modifier",
            tr!("actions.hold_modifier"),
        ));
    }
    tools.extend([
        (
            ExpandedPowerTool::TypeText,
            "type-text",
            tr!("actions.workflow_step_type_text"),
        ),
        (
            ExpandedPowerTool::ModifiedClick,
            "modified-click",
            tr!("actions.modified_click"),
        ),
        (
            ExpandedPowerTool::Workflow,
            "smart-actions",
            tr!("actions.smart_actions"),
        ),
    ]);

    let launcher_row = h_flex()
        .w_full()
        .flex_wrap()
        .gap_1()
        .children(tools.into_iter().map(|(tool, slug, label)| {
            let view = picker.view.clone();
            let current = current_cloned.clone();
            Pill::new(
                gpui::SharedString::from(format!("{id_prefix}-tool-{slug}")),
                label,
            )
            .selected(expanded == Some(tool))
            .on_click(move |_, window, cx| {
                view.update(cx, |view, cx| {
                    view.toggle_power_tool(tool, current.as_ref(), window, cx);
                });
            })
        }));

    let body = expanded.map(|tool| match tool {
        ExpandedPowerTool::HoldModifier => {
            hold_modifier_inline_editor(id_prefix, picker, on_pick, pal).into_any_element()
        }
        ExpandedPowerTool::TypeText => {
            type_text_inline_editor(id_prefix, picker, on_pick, pal).into_any_element()
        }
        ExpandedPowerTool::ModifiedClick => {
            modified_click_inline_editor(id_prefix, picker, on_pick, pal).into_any_element()
        }
        ExpandedPowerTool::Workflow => {
            mouse_workflow_inline_editor(id_prefix, picker, on_pick, pal).into_any_element()
        }
    });

    v_flex()
        .w_full()
        .gap_1p5()
        .child(launcher_row)
        .children(body)
}

fn hold_modifier_inline_editor(
    id_prefix: &'static str,
    picker: &ActionPickerContext<'_>,
    on_pick: &PickFn,
    pal: Palette,
) -> impl IntoElement {
    let draft = picker.hold_modifier;
    let modifiers = [
        ("ctrl", "Ctrl", draft.ctrl),
        ("shift", "Shift", draft.shift),
        ("alt", "Alt", draft.alt),
        ("win", "Win", draft.win),
    ];

    let mod_row = h_flex()
        .w_full()
        .flex_wrap()
        .gap_1()
        .children(modifiers.into_iter().map(|(slug, label, active)| {
            let view = picker.view.clone();
            Pill::new(
                gpui::SharedString::from(format!("{id_prefix}-holdmod-{slug}")),
                label,
            )
            .selected(active)
            .on_click(move |_, _, cx| {
                view.update(cx, |view, cx| {
                    view.edit_picker_drafts(|drafts| {
                        drafts.invalid.hold_modifier = false;
                        match slug {
                            "ctrl" => drafts.hold_modifier.ctrl = !drafts.hold_modifier.ctrl,
                            "shift" => drafts.hold_modifier.shift = !drafts.hold_modifier.shift,
                            "alt" => drafts.hold_modifier.alt = !drafts.hold_modifier.alt,
                            "win" => drafts.hold_modifier.win = !drafts.hold_modifier.win,
                            _ => {}
                        }
                    });
                    cx.notify();
                });
            })
        }));

    let view_add = picker.view.clone();
    let on_pick = on_pick.clone();
    v_flex()
        .w_full()
        .gap_2()
        .p_2()
        .rounded(pal.control_radius)
        .border_1()
        .border_color(pal.border)
        .bg(pal.page)
        .child(
            div()
                .text_caption()
                .text_color(pal.text_muted)
                .child(tr!("actions.hold_modifier_description")),
        )
        .child(mod_row)
        .when(picker.invalid.hold_modifier, |col| {
            col.child(
                div()
                    .text_caption()
                    .text_color(pal.text_danger)
                    .child(tr!("action_ring.custom_action_invalid_input")),
            )
        })
        .child(
            h_flex().w_full().justify_end().child(
                Button::new(format!("{id_prefix}-hold-modifier-add"))
                    .compact()
                    .label(tr!("common.add"))
                    .on_click(move |_, window, cx| {
                        if let Some(action) = draft.build() {
                            (on_pick)(action, window, cx);
                        } else {
                            view_add.update(cx, |view, cx| {
                                view.edit_picker_drafts(|drafts| {
                                    drafts.invalid.hold_modifier = true;
                                });
                                cx.notify();
                            });
                        }
                    }),
            ),
        )
}

/// Stage 4 `Single action` | `Tap & long press` segmented mode selector for
/// press+release HID++ mouse buttons.
#[expect(
    clippy::too_many_lines,
    reason = "declarative GPUI layout for Single vs Tap & long press mode selector and hold duration pills"
)]
fn mouse_long_press_mode_section(
    button: ButtonId,
    long_press: Option<&LongPressBinding>,
    current_single: &Action,
    active_arm: MouseLongPressArm,
    custom_ms_input: &Entity<InputState>,
    view: &Entity<MouseModelView>,
    pal: Palette,
) -> gpui::Div {
    let is_long_press = long_press.is_some();
    let seed_short = current_single.clone();
    let view_single = view.clone();
    let view_lp = view.clone();
    v_flex()
        .w_full()
        .gap_2()
        .rounded(pal.control_radius)
        .border_1()
        .border_color(pal.border)
        .bg(pal.control)
        .p_2p5()
        .child(
            h_flex()
                .w_full()
                .gap_1p5()
                .child(
                    Pill::new("mouse-mode-single", tr!("actions.single_action"))
                        .selected(!is_long_press)
                        .on_click(move |_, _, cx| {
                            AppState::apply(cx, |state| state.convert_binding_to_single(button));
                            view_single.update(cx, |v, cx| {
                                v.select_long_press_arm(MouseLongPressArm::Short);
                                cx.notify();
                            });
                        }),
                )
                .child(
                    Pill::new("mouse-mode-long-press", tr!("actions.tap_and_long_press"))
                        .selected(is_long_press)
                        .on_click(move |_, _, cx| {
                            if !is_long_press {
                                let short = seed_short.clone();
                                AppState::apply(cx, move |state| {
                                    state.commit_long_press_binding(
                                        button,
                                        short,
                                        Action::None,
                                        Some(500),
                                    )
                                });
                            }
                            view_lp.update(cx, |_, cx| cx.notify());
                        }),
                ),
        )
        .when_some(long_press, |section, lp| {
            let short_label = localized_action_label(lp.short());
            let long_label = localized_action_label(lp.long());
            let current_ms = lp.effective_threshold_ms();
            let short_action = lp.short().clone();
            let long_action = lp.long().clone();
            let view_short = view.clone();
            let view_long = view.clone();

            section
                .child(
                    h_flex()
                        .w_full()
                        .gap_1p5()
                        .child(
                            v_flex()
                                .id("mouse-lp-arm-short")
                                .flex_1()
                                .min_w_0()
                                .p_2()
                                .gap_0p5()
                                .rounded(pal.control_radius)
                                .border_1()
                                .border_color(if active_arm == MouseLongPressArm::Short {
                                    pal.accent
                                } else {
                                    pal.border
                                })
                                .bg(if active_arm == MouseLongPressArm::Short {
                                    theme::accent_tint_for(pal.accent)
                                } else {
                                    pal.panel
                                })
                                .cursor_pointer()
                                .child(
                                    div()
                                        .text_caption()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(if active_arm == MouseLongPressArm::Short {
                                            pal.accent
                                        } else {
                                            pal.text_muted
                                        })
                                        .child(tr!("actions.short_tap")),
                                )
                                .child(
                                    div()
                                        .truncate()
                                        .text_caption()
                                        .text_color(pal.text_primary)
                                        .child(short_label),
                                )
                                .on_click(move |_, _, cx| {
                                    view_short.update(cx, |v, cx| {
                                        v.select_long_press_arm(MouseLongPressArm::Short);
                                        cx.notify();
                                    });
                                }),
                        )
                        .child(
                            v_flex()
                                .id("mouse-lp-arm-long")
                                .flex_1()
                                .min_w_0()
                                .p_2()
                                .gap_0p5()
                                .rounded(pal.control_radius)
                                .border_1()
                                .border_color(if active_arm == MouseLongPressArm::Long {
                                    pal.accent
                                } else {
                                    pal.border
                                })
                                .bg(if active_arm == MouseLongPressArm::Long {
                                    theme::accent_tint_for(pal.accent)
                                } else {
                                    pal.panel
                                })
                                .cursor_pointer()
                                .child(
                                    div()
                                        .text_caption()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(if active_arm == MouseLongPressArm::Long {
                                            pal.accent
                                        } else {
                                            pal.text_muted
                                        })
                                        .child(tr!("actions.long_press")),
                                )
                                .child(
                                    div()
                                        .truncate()
                                        .text_caption()
                                        .text_color(pal.text_primary)
                                        .child(long_label),
                                )
                                .on_click(move |_, _, cx| {
                                    view_long.update(cx, |v, cx| {
                                        v.select_long_press_arm(MouseLongPressArm::Long);
                                        cx.notify();
                                    });
                                }),
                        ),
                )
                .child({
                    let is_custom_ms = !LONG_PRESS_PRESET_THRESHOLDS_MS.contains(&current_ms);
                    let input_for_apply = custom_ms_input.clone();
                    let short_for_apply = short_action.clone();
                    let long_for_apply = long_action.clone();
                    let view_for_apply = view.clone();
                    v_flex()
                        .w_full()
                        .min_w_0()
                        .gap_1p5()
                        .child(
                            h_flex()
                                .w_full()
                                .min_w_0()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .child(
                                    div()
                                        .text_caption()
                                        .text_color(pal.text_muted)
                                        .child(tr!("actions.hold_duration")),
                                )
                                .child(
                                    div()
                                        .debug_selector(|| "mouse-lp-active-ms".into())
                                        .px_1p5()
                                        .py_0p5()
                                        .rounded(pal.control_radius)
                                        .border_1()
                                        .border_color(if is_custom_ms {
                                            pal.accent
                                        } else {
                                            pal.border
                                        })
                                        .bg(if is_custom_ms {
                                            theme::accent_tint_for(pal.accent)
                                        } else {
                                            pal.panel
                                        })
                                        .text_caption()
                                        .font_weight(if is_custom_ms {
                                            FontWeight::SEMIBOLD
                                        } else {
                                            FontWeight::NORMAL
                                        })
                                        .text_color(if is_custom_ms {
                                            pal.accent
                                        } else {
                                            pal.text_primary
                                        })
                                        .child(format!("{current_ms} ms")),
                                ),
                        )
                        .child(
                            h_flex()
                                .w_full()
                                .min_w_0()
                                .flex_wrap()
                                .gap_1()
                                .children(LONG_PRESS_PRESET_THRESHOLDS_MS.into_iter().map(|ms| {
                                    let short_c = short_action.clone();
                                    let long_c = long_action.clone();
                                    Pill::new(("mouse-lp-ms", usize::from(ms)), format!("{ms} ms"))
                                        .selected(current_ms == ms)
                                        .on_click(move |_, _, cx| {
                                            let s = short_c.clone();
                                            let l = long_c.clone();
                                            AppState::apply(cx, move |state| {
                                                state.commit_long_press_binding(
                                                    button,
                                                    s,
                                                    l,
                                                    Some(ms),
                                                )
                                            });
                                        })
                                })),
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
                                        .debug_selector(|| "mouse-lp-custom-input".into())
                                        .child(control_input(custom_ms_input)),
                                )
                                .child(
                                    Button::new("mouse-lp-custom-apply")
                                        .debug_selector(|| "mouse-lp-custom-apply".into())
                                        .compact()
                                        .outline()
                                        .label(tr!("actions.hold_duration_apply"))
                                        .on_click(move |_, window, cx| {
                                            if let Some(ms) = crate::features::keyboard::function_row::parse_hold_duration_ms(
                                                &input_for_apply.read(cx).value(),
                                            ) {
                                                let s = short_for_apply.clone();
                                                let l = long_for_apply.clone();
                                                AppState::apply(cx, move |state| {
                                                    state.commit_long_press_binding(
                                                        button,
                                                        s,
                                                        l,
                                                        Some(ms),
                                                    )
                                                });
                                                input_for_apply.update(cx, |state, cx| {
                                                    state.set_value(ms.to_string(), window, cx);
                                                });
                                                view_for_apply
                                                    .update(cx, |_, vcx| vcx.notify());
                                            }
                                        }),
                                ),
                        )
                })
        })
}

fn type_text_inline_editor(
    id_prefix: &'static str,
    picker: &ActionPickerContext<'_>,
    on_pick: &PickFn,
    pal: Palette,
) -> impl IntoElement {
    let input = picker.type_text_input.clone();
    let view = picker.view.clone();
    let on_pick = on_pick.clone();
    v_flex()
        .w_full()
        .gap_1p5()
        .p_2()
        .rounded(pal.control_radius)
        .border_1()
        .border_color(pal.border)
        .bg(pal.page)
        .child(
            h_flex()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .debug_selector(move || format!("{id_prefix}-type-text-input"))
                        .child(control_input(picker.type_text_input).cleanable(true)),
                )
                .child(
                    Button::new(format!("{id_prefix}-type-text-add"))
                        .debug_selector(move || format!("{id_prefix}-type-text-add"))
                        .compact()
                        .label(tr!("common.add"))
                        .on_click(move |_, window, cx| {
                            let text = input.read(cx).value().to_string();
                            if text.is_empty() {
                                view.update(cx, |view, cx| {
                                    view.edit_picker_drafts(|drafts| {
                                        drafts.invalid.type_text = true;
                                    });
                                    cx.notify();
                                });
                            } else {
                                (on_pick)(Action::TypeText(text), window, cx);
                            }
                        }),
                ),
        )
        .when(picker.invalid.type_text, |col| {
            col.child(
                div()
                    .debug_selector(move || format!("{id_prefix}-type-text-error"))
                    .text_caption()
                    .text_color(pal.text_danger)
                    .child(tr!("action_ring.custom_action_invalid_input")),
            )
        })
}

#[expect(
    clippy::too_many_lines,
    reason = "modified click editor lays out modifier pills, mouse button pills, click-count pills, and apply button"
)]
fn modified_click_inline_editor(
    id_prefix: &'static str,
    picker: &ActionPickerContext<'_>,
    on_pick: &PickFn,
    pal: Palette,
) -> impl IntoElement {
    let draft = picker.modified_click;
    let modifiers = [
        ("ctrl", "Ctrl", draft.ctrl),
        ("shift", "Shift", draft.shift),
        ("alt", "Alt", draft.alt),
        ("win", "Win", draft.win),
    ];

    let mod_row = h_flex()
        .w_full()
        .flex_wrap()
        .gap_1()
        .children(modifiers.into_iter().map(|(slug, label, active)| {
            let view = picker.view.clone();
            Pill::new(
                gpui::SharedString::from(format!("{id_prefix}-mod-{slug}")),
                label,
            )
            .selected(active)
            .on_click(move |_, _, cx| {
                view.update(cx, |view, cx| {
                    view.edit_picker_drafts(|drafts| {
                        drafts.invalid.modified_click = false;
                        match slug {
                            "ctrl" => drafts.modified_click.ctrl = !drafts.modified_click.ctrl,
                            "shift" => drafts.modified_click.shift = !drafts.modified_click.shift,
                            "alt" => drafts.modified_click.alt = !drafts.modified_click.alt,
                            "win" => drafts.modified_click.win = !drafts.modified_click.win,
                            _ => {}
                        }
                    });
                    cx.notify();
                });
            })
        }));

    let button_row = h_flex()
        .w_full()
        .flex_wrap()
        .gap_1()
        .children(MOUSE_BUTTONS.into_iter().map(|button| {
            let view = picker.view.clone();
            Pill::new(
                gpui::SharedString::from(format!("{id_prefix}-modbtn-{button:?}")),
                mouse_button_short_label(button),
            )
            .selected(draft.button == button)
            .on_click(move |_, _, cx| {
                view.update(cx, |view, cx| {
                    view.edit_picker_drafts(|drafts| {
                        drafts.modified_click.button = button;
                        drafts.invalid.modified_click = false;
                    });
                    cx.notify();
                });
            })
        }));

    let count_row = h_flex()
        .w_full()
        .flex_wrap()
        .items_center()
        .gap_1p5()
        .child(
            div()
                .text_caption()
                .text_color(pal.text_muted)
                .child(tr!("classic_gems.click_count_label")),
        )
        .children(ClickCount::ALL.into_iter().map(|count| {
            let view = picker.view.clone();
            let label = match count {
                ClickCount::Single => tr!("classic_gems.click_count_single"),
                ClickCount::Double => tr!("classic_gems.click_count_double"),
                ClickCount::Triple => tr!("classic_gems.click_count_triple"),
            };
            Pill::new(
                gpui::SharedString::from(format!("{id_prefix}-modcount-{count:?}")),
                label,
            )
            .selected(draft.count == count)
            .on_click(move |_, _, cx| {
                view.update(cx, |view, cx| {
                    view.edit_picker_drafts(|drafts| {
                        drafts.modified_click.count = count;
                        drafts.invalid.modified_click = false;
                    });
                    cx.notify();
                });
            })
        }));

    let view_add = picker.view.clone();
    let on_pick = on_pick.clone();
    v_flex()
        .w_full()
        .gap_2()
        .p_2()
        .rounded(pal.control_radius)
        .border_1()
        .border_color(pal.border)
        .bg(pal.page)
        .child(mod_row)
        .child(count_row)
        .child(button_row)
        .when(picker.invalid.modified_click, |col| {
            col.child(
                div()
                    .text_caption()
                    .text_color(pal.text_danger)
                    .child(tr!("action_ring.custom_action_invalid_input")),
            )
        })
        .child(
            h_flex().w_full().justify_end().child(
                Button::new(format!("{id_prefix}-modified-click-add"))
                    .debug_selector(move || format!("{id_prefix}-modified-click-add"))
                    .compact()
                    .label(tr!("common.add"))
                    .on_click(move |_, window, cx| {
                        if let Some(action) = draft.build() {
                            (on_pick)(action, window, cx);
                        } else {
                            view_add.update(cx, |view, cx| {
                                view.edit_picker_drafts(|drafts| {
                                    drafts.invalid.modified_click = true;
                                });
                                cx.notify();
                            });
                        }
                    }),
            ),
        )
}

fn mouse_workflow_inline_editor(
    id_prefix: &'static str,
    picker: &ActionPickerContext<'_>,
    on_pick: &PickFn,
    pal: Palette,
) -> impl IntoElement {
    let view = picker.view;
    let on_pick = on_pick.clone();
    let callbacks = WorkflowEditorCallbacks {
        on_select_kind: Rc::new({
            let view = view.clone();
            move |kind, window, cx| {
                view.update(cx, |view, cx| view.set_workflow_kind(kind, window, cx));
            }
        }),
        on_select_mouse: Rc::new({
            let view = view.clone();
            move |button, _, cx| {
                view.update(cx, |view, cx| view.set_workflow_mouse_button(button, cx));
            }
        }),
        on_select_delay: Rc::new({
            let view = view.clone();
            move |ms, window, cx| {
                view.update(cx, |view, cx| view.set_workflow_delay(ms, window, cx));
            }
        }),
        on_edit_step: Rc::new({
            let view = view.clone();
            move |idx, window, cx| {
                view.update(cx, |view, cx| view.edit_workflow_step(idx, window, cx));
            }
        }),
        on_move_up: Rc::new({
            let view = view.clone();
            move |idx, _, cx| {
                view.update(cx, |view, cx| view.move_workflow_step_up(idx, cx));
            }
        }),
        on_move_down: Rc::new({
            let view = view.clone();
            move |idx, _, cx| {
                view.update(cx, |view, cx| view.move_workflow_step_down(idx, cx));
            }
        }),
        on_remove_step: Rc::new({
            let view = view.clone();
            move |idx, _, cx| {
                view.update(cx, |view, cx| view.remove_workflow_step(idx, cx));
            }
        }),
        on_submit_step: Rc::new({
            let view = view.clone();
            move |window, cx| {
                view.update(cx, |view, cx| view.submit_workflow_step(window, cx));
            }
        }),
        on_cancel_edit: Rc::new({
            let view = view.clone();
            move |window, cx| {
                view.update(cx, |view, cx| view.cancel_workflow_step_edit(window, cx));
            }
        }),
        on_save: Rc::new({
            let view = view.clone();
            move |window, cx| {
                let steps = view.read(cx).workflow_steps.clone();
                if !steps.is_empty() {
                    (on_pick)(Action::Workflow(steps), window, cx);
                }
            }
        }),
        on_cancel: None,
    };

    render_workflow_editor(
        id_prefix,
        picker.workflow_steps,
        picker.workflow_draft,
        picker.workflow_step_input,
        Some(picker.workflow_open_target),
        callbacks,
        pal,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_profile_offers_gestures_for_every_supported_button() {
        let supported: Vec<_> = ButtonId::ALL
            .into_iter()
            .filter(|button| can_enable_gestures(*button, &[], false, None, false))
            .collect();

        assert_eq!(
            supported,
            vec![
                ButtonId::MiddleClick,
                ButtonId::Back,
                ButtonId::Forward,
                ButtonId::DpiToggle,
                ButtonId::GestureButton,
                ButtonId::HapticPanel,
            ]
        );

        let with_tilt_cids: Vec<_> = ButtonId::ALL
            .into_iter()
            .filter(|button| {
                can_enable_gestures(*button, &[0x005b, 0x005d], false, None, false)
            })
            .collect();
        assert!(with_tilt_cids.contains(&ButtonId::WheelTiltLeft));
        assert!(with_tilt_cids.contains(&ButtonId::WheelTiltRight));
        assert!(can_enable_gestures(
            ButtonId::WheelTiltLeft,
            &[],
            true,
            None,
            false
        ));
        assert!(can_enable_gestures(
            ButtonId::WheelTiltRight,
            &[0x005d],
            false,
            Some("MX-Shift"),
            true
        ));
    }

    #[test]
    fn per_app_profile_and_gshift_both_offer_forward_gesture_mode() {
        assert!(can_enable_gestures(
            ButtonId::Forward,
            &[],
            false,
            Some("com.apple.Safari"),
            false
        ));
        assert!(can_enable_gestures(
            ButtonId::Forward,
            &[],
            false,
            Some("MX-Shift"),
            true
        ));
    }

    fn global_profile<'a>(
        bindings: &'a BTreeMap<ButtonId, Action>,
        gesture_maps: &'a BTreeMap<ButtonId, BTreeMap<GestureDirection, Action>>,
        wheel_hold: &'a BTreeSet<ButtonId>,
    ) -> BindingInspectorData<'a> {
        BindingInspectorData {
            selected: None,
            bindings,
            layout: None,
            gesture_maps,
            dpi_gestures: false,
            thumbwheel_tap: false,
            extra_actions: &[],
            hidden_actions: &[],
            virtual_thumbwheel: true,
            supports_primary_clicks: false,
            show_primary_clicks: false,
            wheel_hold,
            editing_app: None,
            editing_gshift: false,
            overridden: None,
            has_custom_bindings: false,
            has_app_profiles: false,
            divertable_cids: &[],
            press_force: None,
        }
    }

    #[test]
    fn a_g_button_on_its_stock_function_reads_as_the_device_default() {
        let _locale = crate::services::i18n::LOCALE_LOCK.lock().unwrap();
        let (bindings, gesture_maps, held) = (BTreeMap::new(), BTreeMap::new(), BTreeSet::new());
        let mut data = global_profile(&bindings, &gesture_maps, &held);
        data.layout = Some(&openlogi_core::binding::G502_LIGHTSPEED);
        assert_eq!(
            button_status(ButtonId::G6, &Action::DpiShift, &data, false),
            tr!("pointer.device_default")
        );
        data.layout = None;
        assert_eq!(
            button_status(ButtonId::G6, &Action::DpiShift, &data, false),
            tr!("profiles.customized")
        );
    }

    #[test]
    fn a_button_holding_the_wheel_reads_customized_even_with_its_default_click() {
        let _locale = crate::services::i18n::LOCALE_LOCK.lock().unwrap();
        let (bindings, gesture_maps) = (BTreeMap::new(), BTreeMap::new());
        let action = default_binding(ButtonId::Back);
        let plain = BTreeSet::new();
        let data = global_profile(&bindings, &gesture_maps, &plain);
        assert_eq!(
            button_status(ButtonId::Back, &action, &data, false),
            tr!("pointer.device_default")
        );
        let held = BTreeSet::from([ButtonId::Back]);
        let data = global_profile(&bindings, &gesture_maps, &held);
        assert_eq!(
            button_status(ButtonId::Back, &action, &data, false),
            tr!("profiles.customized")
        );
    }

    #[test]
    fn gesture_button_reads_customized_when_demoted_to_single_action_or_edited() {
        let _locale = crate::services::i18n::LOCALE_LOCK.lock().unwrap();
        let bindings = BTreeMap::new();
        let held = BTreeSet::new();
        let empty_gestures = BTreeMap::new();

        // Demoted to single action (absent from gesture_maps) is customized,
        // even if its single action happens to be MissionControl.
        let demoted = global_profile(&bindings, &empty_gestures, &held);
        assert_eq!(
            button_status(
                ButtonId::GestureButton,
                &Action::MissionControl,
                &demoted,
                false
            ),
            tr!("profiles.customized")
        );

        // Full factory 5-direction gesture map reads as Device default.
        let stock_map: BTreeMap<GestureDirection, Action> = GestureDirection::ALL
            .into_iter()
            .map(|dir| (dir, openlogi_core::binding::default_gesture_binding(dir)))
            .collect();
        let stock_gestures = BTreeMap::from([(ButtonId::GestureButton, stock_map.clone())]);
        let stock = global_profile(&bindings, &stock_gestures, &held);
        assert_eq!(
            button_status(ButtonId::GestureButton, &Action::AppExpose, &stock, false),
            tr!("pointer.device_default")
        );

        // Editing any single direction marks GestureButton customized.
        let mut edited_map = stock_map;
        edited_map.insert(GestureDirection::Click, Action::ToggleSmoothScroll);
        let edited_gestures = BTreeMap::from([(ButtonId::GestureButton, edited_map)]);
        let edited = global_profile(&bindings, &edited_gestures, &held);
        assert_eq!(
            button_status(
                ButtonId::GestureButton,
                &Action::ToggleSmoothScroll,
                &edited,
                false
            ),
            tr!("profiles.customized")
        );
    }

    #[test]
    fn mouse_factory_resets_restore_gestures_thumbwheel_and_all_bindings() {
        use crate::services::assets::AssetResolver;
        use crate::state::tests::direct_inventory;
        use crate::state::{ConfigPersistence, Sources};
        use openlogi_core::config::Config;

        let resolver = AssetResolver::new();
        let (commands, _receiver) = tokio::sync::mpsc::unbounded_channel();
        let mut state = AppState::new(Sources {
            inventories: &[direct_inventory([0xa3, 0x93, 0xca, 0xe0])],
            persistence: ConfigPersistence::MemoryOnly,
            ..Sources::in_memory(Config::ephemeral(), &resolver, commands)
        });

        assert!(!state.has_custom_bindings_in_current_scope(false));

        // 1. Demote GestureButton to single action + customize Back and Thumbwheel.
        let _ = state.commit_gesture_mode(ButtonId::GestureButton, false);
        let _ = state.commit_binding(ButtonId::GestureButton, Action::ToggleSmoothScroll);
        let _ = state.commit_binding(ButtonId::Back, Action::MiddleClick);
        let _ = state.commit_thumbwheel_preset(ThumbwheelPreset::BackForward);
        assert!(state.has_custom_bindings_in_current_scope(false));
        assert!(
            !state
                .gesture_bindings()
                .contains_key(&ButtonId::GestureButton)
        );

        // 2. Per-button reset on GestureButton restores its 5-direction factory
        //    gesture map and clears its stashed disabled_gestures entry.
        let _ = state.clear_binding(ButtonId::GestureButton);
        let restored_map = state
            .gesture_bindings()
            .get(&ButtonId::GestureButton)
            .expect("GestureButton returns to factory gesture mode");
        for dir in GestureDirection::ALL {
            assert_eq!(
                restored_map.get(&dir),
                Some(&openlogi_core::binding::default_gesture_binding(dir))
            );
        }

        // 3. Per-control thumbwheel rotation reset restores Horizontal Scroll.
        let _ = state.reset_thumbwheel_rotation();
        assert_eq!(
            state.button_bindings().get(&ButtonId::ThumbwheelScrollUp),
            Some(&default_binding(ButtonId::ThumbwheelScrollUp))
        );
        assert_eq!(
            state.button_bindings().get(&ButtonId::ThumbwheelScrollDown),
            Some(&default_binding(ButtonId::ThumbwheelScrollDown))
        );

        // Back is still customized, so full-scope reset remains available.
        assert!(state.has_custom_bindings_in_current_scope(false));

        // 4. All-bindings reset restores remaining custom bindings to factory defaults.
        let _ = state.reset_current_scope_bindings(false);
        assert!(!state.has_custom_bindings_in_current_scope(false));
        assert_eq!(
            state.button_bindings().get(&ButtonId::Back),
            Some(&default_binding(ButtonId::Back))
        );
    }

    #[test]
    fn modified_click_draft_builds_single_double_and_triple_click_counts() {
        use super::{ClickCount, ModifiedClickDraft, MouseButton};

        for count in ClickCount::ALL {
            let draft = ModifiedClickDraft {
                ctrl: true,
                shift: true,
                alt: false,
                win: false,
                button: MouseButton::Right,
                count,
            };
            let built_action = draft
                .build()
                .unwrap_or_else(|| panic!("expected ModifiedClick for {count:?}"));
            let Action::ModifiedClick(ref built) = built_action else {
                panic!("expected ModifiedClick for {count:?}");
            };
            assert_eq!(built.button, MouseButton::Right);
            assert_eq!(built.count, count);
            assert_eq!(ModifiedClickDraft::from_action(Some(&built_action)), draft);
        }
    }

    #[test]
    fn freehand_fn_preset_recognizes_all_builtin_maps_and_custom() {
        use super::FreehandFnPreset;

        for preset in [
            FreehandFnPreset::Off,
            FreehandFnPreset::Desktops,
            FreehandFnPreset::Media,
            FreehandFnPreset::Zoom,
        ] {
            let map = preset.map().expect("builtin preset has a map");
            assert_eq!(FreehandFnPreset::recognize(&map), preset);
        }
        assert!(FreehandFnPreset::Custom.map().is_none());
        let custom = std::collections::BTreeMap::from([(GestureDirection::Up, Action::Screenshot)]);
        assert_eq!(FreehandFnPreset::recognize(&custom), FreehandFnPreset::Custom);
    }

    #[test]
    fn tilt_gestures_shift_main_wheel_per_app_pointer_speed_and_settings_roundtrip() {
        use crate::services::assets::AssetResolver;
        use crate::state::tests::direct_inventory;
        use crate::state::{BindingLayer, ConfigPersistence, Sources};
        use openlogi_core::config::Config;
        use openlogi_core::hid::PointerSpeed;

        let resolver = AssetResolver::new();
        let (commands, _receiver) = tokio::sync::mpsc::unbounded_channel();
        let mut inv = direct_inventory([0xb1, 0x60, 0x01, 0x60]);
        inv.paired[0].divertable_cids = vec![0x005b, 0x005d];
        if let Some(caps) = inv.paired[0].capabilities.as_mut() {
            caps.pointer = false;
            caps.pointer_scaling = true;
        }
        let mut state = AppState::new(Sources {
            inventories: &[inv],
            persistence: ConfigPersistence::MemoryOnly,
            ..Sources::in_memory(Config::ephemeral(), &resolver, commands)
        });

        // 1. Diverted WheelTiltLeft / WheelTiltRight enter 4-way+click gesture mode
        //    on both Normal and MX-Shift layers.
        let _ = state.commit_gesture_mode(ButtonId::WheelTiltLeft, true);
        assert!(state.gesture_bindings().contains_key(&ButtonId::WheelTiltLeft));
        let _ = state.commit_gesture_binding(
            ButtonId::WheelTiltLeft,
            GestureDirection::Up,
            Action::MissionControl,
        );
        assert_eq!(
            state
                .gesture_bindings()
                .get(&ButtonId::WheelTiltLeft)
                .and_then(|m| m.get(&GestureDirection::Up)),
            Some(&Action::MissionControl)
        );

        let _ = state.set_binding_layer(BindingLayer::GShift);
        let _ = state.commit_gesture_mode(ButtonId::WheelTiltRight, true);
        assert!(
            state
                .gesture_bindings()
                .contains_key(&ButtonId::WheelTiltRight)
        );

        // 2. Shift-only MainWheelUp / MainWheelDown update gshift_bindings and reset cleanly
        //    from both Default and MX-Shift scopes.
        let _ = state.commit_binding(ButtonId::MainWheelUp, Action::VolumeUp);
        let _ = state.commit_binding(ButtonId::MainWheelDown, Action::VolumeDown);
        assert_eq!(
            state.button_bindings().get(&ButtonId::MainWheelUp),
            Some(&Action::VolumeUp)
        );
        assert!(state.has_custom_bindings_in_current_scope(false));

        // Resetting Default scope clears MainWheelUp/MainWheelDown too.
        let _ = state.set_binding_layer(BindingLayer::Normal);
        assert!(state.has_custom_bindings_in_current_scope(false));
        let _ = state.reset_current_scope_bindings(false);
        assert!(!state.has_custom_bindings_in_current_scope(false));
        let _ = state.set_binding_layer(BindingLayer::GShift);
        assert_eq!(state.button_bindings().get(&ButtonId::MainWheelUp), None);
        assert_eq!(default_binding(ButtonId::MainWheelUp), Action::ScrollUp);

        // Re-bind on MX-Shift and reset MX-Shift scope directly.
        let _ = state.commit_binding(ButtonId::MainWheelDown, Action::BrightnessDown);
        assert!(state.has_custom_bindings_in_current_scope(false));
        let _ = state.reset_current_scope_bindings(false);
        assert!(!state.has_custom_bindings_in_current_scope(false));
        let _ = state.set_binding_layer(BindingLayer::Normal);

        // 3. Per-application 0x2205 pointer_speed on trackball (!pointer && pointer_scaling).
        let default_speed = PointerSpeed::from_slider(0.5);
        let app_speed = PointerSpeed::from_slider(0.25);
        let _ = state.commit_pointer_speed(default_speed);
        assert_eq!(state.current_pointer_speed(), Some(default_speed));
        let _ = state.set_editing_app(Some("exe:Photoshop.exe".into()));
        assert_eq!(state.editing_app_pointer_speed_override(), None);
        assert_eq!(state.current_pointer_speed(), Some(default_speed));
        let _ = state.commit_pointer_speed(app_speed);
        assert_eq!(state.editing_app_pointer_speed_override(), Some(app_speed));
        assert_eq!(state.current_pointer_speed(), Some(app_speed));
        let _ = state.clear_app_pointer_speed();
        assert_eq!(state.editing_app_pointer_speed_override(), None);
        assert_eq!(state.current_pointer_speed(), Some(default_speed));
        let _ = state.set_editing_app(None);

        // 4. Flow edge highlight & Media hold-to-seek toggles persist cleanly.
        assert!(state.flow_config().edge_highlight);
        let _ = state.commit_flow_edge_highlight(false);
        assert!(!state.flow_config().edge_highlight);

        assert!(state.app_settings().media_hold_to_seek);
        let _ = state.commit_media_hold_to_seek(false);
        assert!(!state.app_settings().media_hold_to_seek);
    }
}
