use crate::ui::theme::FocusRingStyle as _;
use std::collections::{BTreeMap, BTreeSet};
use std::mem;
use std::sync::Arc;

use gpui::{
    AnyElement, App, AppContext as _, Bounds, Context, ElementId, Entity, FocusHandle, Focusable,
    Hsla, InteractiveElement, IntoElement, KeyDownEvent, MouseButton as GpuiMouseButton,
    ParentElement, Pixels, Point, Render, RenderOnce, SharedString, Size,
    StatefulInteractiveElement as _, Styled, Subscription, Window, canvas, div,
    prelude::FluentBuilder as _, px, size,
};
use gpui_kit::base::{Button as BaseButton, ElementExt as _};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{
    h_flex,
    input::{InputEvent, InputState},
    v_flex,
};
use openlogi_core::binding::{
    Action, Binding, ButtonId, GamingLayout, GestureDirection, MouseButton, WorkflowStep,
};

use super::editor_mode::{EditorMode, PickerDrafts};
use super::force_sensing::{ForceSensingFacts, ForceSensingSlider, PressForce};
use super::geometry::{
    LABEL_H, LabelDistribution, apply_custom_mouse_hotspots, asset_dimensions_for_png,
    asset_has_button_labels, asset_hotspots_for_png_with_primary, busier_side_count,
    fallback_hotspots_with_primary, labels_fit_side_count, labels_from_hotspots_with_overrides,
    side_view_width,
};
use super::hotspots::{Hotspot, MOUSE_MODEL_SIZE, MouseControlId};
use super::inspector::{
    ActionPickerContext, BindingInspectorData, ExpandedPowerTool, MouseLongPressArm, ShortcutError,
    binding_inspector,
};
use super::leader_lines::{Geometry as LeaderGeometry, Label, Side, paint as paint_leader_lines};
use super::studio::{
    MouseStudioDrag, MouseStudioGeometry, MouseStudioState, elbow_handles_layer,
    mouse_studio_inspector, mouse_studio_toolbar, spawn_image_picker,
    trigger_custom_hardware_reload,
};
use super::thumbwheel::ThumbwheelDirection;
use crate::app::{glow_canvas, keyboard_glow};
use crate::features::binding_editor::{Recording, RecordsShortcut, ShortcutRecorder};
use crate::features::keyboard::editors::{PowerUserKind, text_editor_placeholder};
use crate::features::profiles::{profile_canvas_status, profile_name};
use crate::features::workflow_editor::{
    WorkflowDraft, WorkflowStepKind, move_step_down, move_step_up, remove_step, upsert_step,
};
use crate::services::assets::{GlowGeometry, ResolvedAsset, read_image_dimensions_pub};
use crate::services::custom_hardware::{
    self, CustomHardwareLayout, CustomImageSlot, CustomMouseSide, HardwareScope,
    encode_mouse_control,
};
use crate::state::{AppState, BindingLayer, DeviceKey, DeviceRecord, StateEvent};
use crate::ui::layout_studio::{StudioOverlayState, paint_studio_overlays, snap_anchor_point};
use crate::ui::theme;

const SIDE_GAP: f32 = 24.;
/// The narrowest a label card gets at standard two-sided or one-sided widths.
const LABEL_MIN_W: f32 = 156.;
/// Compact label card minimum used in medium windows (`524..700 px`) so the
/// layout keeps balanced left/right columns while the 320 px inspector is docked.
const LABEL_COMPACT_MIN_W: f32 = 148.;
/// Above this content width the render keeps its full [`MODEL_MIN_IMAGE_W`]
/// floor alongside two full-width card columns.
const TWO_SIDED_LABEL_MIN_W: f32 = 700.;
/// The narrowest the render gets at standard content widths (`>= 700 px`).
const MODEL_MIN_IMAGE_W: f32 = 240.;
/// Compact render width floor used in medium two-sided windows (`524..700 px`)
/// before wrapping all cards onto the left column.
const MODEL_COMPACT_IMAGE_W: f32 = 180.;
/// Below this content width two card columns would squeeze the mouse render too
/// tightly, so labels wrap cleanly into [`LabelDistribution::LeftOnly`].
const TWO_SIDED_COMPACT_MIN_W: f32 = 2. * (LABEL_COMPACT_MIN_W + SIDE_GAP) + MODEL_COMPACT_IMAGE_W;
/// The widest a label card gets: two columns of them in the widest content
/// still leave the render [`MODEL_MIN_IMAGE_W`]. A value longer than its card
/// wraps instead.
const LABEL_MAX_W: f32 = (MODEL_CONTENT_MAX_W - MODEL_MIN_IMAGE_W) / 2. - SIDE_GAP;
const _: () = assert!(
    TWO_SIDED_LABEL_MIN_W >= 2. * (LABEL_MIN_W + SIDE_GAP) + MODEL_MIN_IMAGE_W,
    "two columns of standard cards must leave the render its full minimum width"
);
const _: () = assert!(
    TWO_SIDED_COMPACT_MIN_W < TWO_SIDED_LABEL_MIN_W,
    "compact two-sided threshold must sit below standard two-sided threshold"
);

const CARD_EDGE_INSET: f32 = SIDE_GAP;

const HOTSPOT_DOT: f32 = 12.;
/// Left out for a device without an Actions Ring tab.
const NO_ACTIONS_RING: &[Action] = &[Action::ShowActionsRing];
/// Left out for a device without a `0x1a01` 3D motion sensor.
const NO_AIR_MOUSE: &[Action] = &[Action::PresenterAirMouse];
/// Left out for a device with neither Actions Ring nor `0x1a01` 3D motion sensor.
const NO_RING_OR_AIR_MOUSE: &[Action] = &[Action::ShowActionsRing, Action::PresenterAirMouse];

/// The held actions, which only a button press can run.
fn held_actions(offer_gshift: bool) -> &'static [Action] {
    const ACTIONS: [Action; 2] = [Action::DpiShift, Action::GShift];
    if offer_gshift {
        &ACTIONS
    } else {
        &ACTIONS[..1]
    }
}

/// Vertical space occupied by the device bar, profile context, and canvas
/// padding: the estimate of the canvas area until it is first measured.
const MODEL_VERTICAL_RESERVE: f32 = 154.;

mod labels;
use labels::{CardSize, MAX_VALUE_LINES, ValueMetrics, binding_label_for_control, label_control};
/// Floor for the scaled model height. Below this the evenly-slotted side labels
/// (~[`LABEL_H`](super::geometry::LABEL_H) each) start to overlap; the window's minimum height is sized to
/// keep the viewport above [`MODEL_VERTICAL_RESERVE`] + this.
const MODEL_MIN_H: f32 = 360.;

/// Max width the model (side gutter + image) may occupy, matching the
/// `buttons_tab` content cap so a wide keyboard image never overflows the panel.
const MODEL_CONTENT_MAX_W: f32 = 760.;
/// Horizontal chrome the model can't draw into (the buttons-tab padding): the
/// estimate of the canvas area until it is first measured.
const MODEL_HORIZONTAL_RESERVE: f32 =
    crate::ui::theme::DETAIL_RAIL_W + super::inspector::INSPECTOR_W + 48.;
/// Floor for the model's available width on a narrow window.
const MODEL_MIN_CONTENT_W: f32 = 200.;

#[expect(
    clippy::struct_excessive_bools,
    reason = "four independent HID++ hardware capability flags mirrored from Capabilities"
)]
struct MouseWorkspaceData<'a> {
    asset: Option<&'a ResolvedAsset>,
    layout: Option<&'static GamingLayout>,
    active: Option<MouseControlId>,
    bindings: &'a BTreeMap<ButtonId, Action>,
    gesture_maps: &'a BTreeMap<ButtonId, BTreeMap<GestureDirection, Action>>,
    glow: Option<(Arc<GlowGeometry>, Hsla)>,
    thumbwheel: bool,
    thumbwheel_tap: bool,
    dpi_gestures: bool,
    virtual_thumbwheel: bool,
    supports_primary_clicks: bool,
    show_primary_clicks: bool,
    studio_allowed: bool,
    wheel_hold: &'a BTreeSet<ButtonId>,
    editing_app: Option<String>,
    editing_gshift: bool,
    overridden: Option<&'a BTreeMap<ButtonId, Action>>,
    has_custom_bindings: bool,
    has_app_profiles: bool,
    divertable_cids: &'a [u16],
    /// Actions the picker offers beyond the catalog.
    extra_actions: &'static [Action],
    /// Catalog actions the picker leaves out.
    hidden_actions: &'static [Action],
}

impl<'a> MouseWorkspaceData<'a> {
    fn read(cx: &'a App) -> Option<Self> {
        AppState::try_read(cx).map(|state| {
            let record = state.current_record();
            let supports_primary_clicks = record.is_some_and(|r| {
                r.is_persistent() && r.capabilities.is_some_and(|caps| caps.buttons)
            });
            let primary_customized =
                [ButtonId::LeftClick, ButtonId::RightClick]
                    .into_iter()
                    .any(|button| {
                        state.button_bindings().get(&button).is_some_and(|action| {
                            *action
                                != openlogi_core::binding::default_binding_on(
                                    state.current_button_layout(),
                                    button,
                                )
                        }) || state.current_full_binding(button).is_some()
                    });
            let show_primary_clicks = supports_primary_clicks
                && (state.current_show_primary_clicks() || primary_customized);
            Self {
                asset: record.and_then(|record| record.asset.as_ref()),
                layout: state.current_button_layout(),
                active: state
                    .active_button()
                    .map(MouseControlId::from_active_button),
                bindings: state.button_bindings(),
                gesture_maps: state.gesture_bindings(),
                glow: record.and_then(|record| keyboard_glow(state, record)),
                thumbwheel: record
                    .and_then(|record| record.capabilities)
                    .is_some_and(|capabilities| capabilities.thumbwheel),
                thumbwheel_tap: record.is_none_or(|record| {
                    record
                        .capabilities
                        .is_some_and(|capabilities| capabilities.thumbwheel_tap)
                }),
                dpi_gestures: record
                    .and_then(|record| record.capabilities)
                    .is_some_and(|capabilities| capabilities.dpi_gestures),
                virtual_thumbwheel: record
                    .and_then(|record| record.capabilities)
                    .is_some_and(|capabilities| capabilities.virtual_thumbwheel),
                supports_primary_clicks,
                show_primary_clicks,
                studio_allowed: state.app_settings().is_device_layout_studio_allowed(),
                wheel_hold: state.wheel_hold_buttons(),
                editing_app: if let Some(app) = state.editing_app() {
                    Some(profile_name(state, app))
                } else if state.binding_layer() == BindingLayer::GShift {
                    let key = if state.current_gaming_layout().is_some() {
                        "actions.g_shift"
                    } else {
                        "actions.mx_shift"
                    };
                    Some(tr!(key).to_string())
                } else {
                    None
                },
                editing_gshift: state.binding_layer() == BindingLayer::GShift,
                overridden: state.editing_app_overrides(),
                has_custom_bindings: state.has_custom_bindings_in_current_scope(false),
                has_app_profiles: state.app_profiles().next().is_some(),
                divertable_cids: record.map_or(&[][..], |r| r.divertable_cids.as_slice()),
                extra_actions: held_actions(state.binding_layer() == BindingLayer::Normal),
                hidden_actions: {
                    let has_ring = record.is_none_or(crate::app::offers_actions_ring);
                    let has_sensor_3d = record
                        .and_then(|r| r.capabilities)
                        .is_some_and(|caps| caps.sensor_3d);
                    match (has_ring, has_sensor_3d) {
                        (true, true) => &[],
                        (true, false) => NO_AIR_MOUSE,
                        (false, true) => NO_ACTIONS_RING,
                        (false, false) => NO_RING_OR_AIR_MOUSE,
                    }
                },
            }
        })
    }

    fn empty() -> Self {
        static NO_BINDINGS: BTreeMap<ButtonId, Action> = BTreeMap::new();
        static NO_GESTURE_MAPS: BTreeMap<ButtonId, BTreeMap<GestureDirection, Action>> =
            BTreeMap::new();
        static NO_WHEEL_HOLD: BTreeSet<ButtonId> = BTreeSet::new();
        Self {
            asset: None,
            layout: None,
            active: None,
            bindings: &NO_BINDINGS,
            gesture_maps: &NO_GESTURE_MAPS,
            glow: None,
            thumbwheel: false,
            thumbwheel_tap: false,
            dpi_gestures: false,
            virtual_thumbwheel: false,
            supports_primary_clicks: false,
            show_primary_clicks: false,
            studio_allowed: false,
            wheel_hold: &NO_WHEEL_HOLD,
            editing_app: None,
            editing_gshift: false,
            overridden: None,
            has_custom_bindings: false,
            has_app_profiles: false,
            divertable_cids: &[],
            extra_actions: &[],
            hidden_actions: NO_AIR_MOUSE,
        }
    }
}

/// Interactive mouse model with button hotspots.
pub struct MouseModelView {
    focus_handle: FocusHandle,
    current_device_key: Option<DeviceKey>,
    current_binding_scope: Option<(Option<String>, crate::state::BindingLayer)>,
    hovered: Option<MouseControlId>,
    mode: EditorMode,
    pub(super) freehand_direction: Option<GestureDirection>,
    action_search: Entity<InputState>,
    pub(super) freehand_search: Entity<InputState>,
    pub(super) custom_shortcut_input: Entity<InputState>,
    pub(super) custom_application_input: Entity<InputState>,
    pub(super) custom_application_target: Entity<crate::features::binding_editor::OpenTargetState>,
    pub(super) custom_command_input: Entity<InputState>,
    pub(super) custom_type_text_input: Entity<InputState>,
    pub(super) workflow_step_input: Entity<InputState>,
    pub(super) workflow_open_target: Entity<crate::features::binding_editor::OpenTargetState>,
    pub(super) long_press_ms_input: Entity<InputState>,
    pub(super) workflow_steps: Vec<WorkflowStep>,
    pub(super) workflow_draft: WorkflowDraft,
    /// The Record button's area; a recording lasts while focus stays in it.
    shortcut_record_focus: FocusHandle,
    /// The canvas area as last laid out, which the model and its cards fit
    /// inside. `None` until the first frame measures it.
    canvas_room: Option<Size<Pixels>>,
    /// Active Visual Hardware Layout Studio session when editing this mouse.
    studio: Option<MouseStudioState>,
    _state_obs: Subscription,
}

impl MouseModelView {
    fn build_search_input(window: &mut Window, cx: &mut Context<Self>) -> Entity<InputState> {
        let input =
            cx.new(|cx| InputState::new(window, cx).placeholder(tr!("actions.search_actions")));
        cx.subscribe(&input, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })
        .detach();
        input
    }

    /// Create the mouse model view.
    #[expect(
        clippy::too_many_lines,
        reason = "constructs picker inputs, separated OpenTargetState controllers, and AppState observer"
    )]
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let action_search = Self::build_search_input(window, cx);
        let freehand_search = Self::build_search_input(window, cx);
        let custom_shortcut_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(crate::features::binding_editor::shortcut_placeholder())
        });
        cx.subscribe(&custom_shortcut_input, |view, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                view.edit_picker_drafts(|drafts| drafts.invalid.shortcut = None);
                cx.notify();
            }
        })
        .detach();
        let custom_application_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(tr!("action_ring.open_target_file_placeholder"))
        });
        cx.subscribe(
            &custom_application_input,
            |view, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    view.edit_picker_drafts(|drafts| drafts.invalid.application = false);
                    cx.notify();
                }
            },
        )
        .detach();
        let view_weak_app = cx.weak_entity();
        let on_app_edit: std::rc::Rc<dyn Fn(&mut App)> = std::rc::Rc::new(move |cx| {
            let _ = view_weak_app.update(cx, |view, cx| {
                view.edit_picker_drafts(|drafts| drafts.invalid.application = false);
                cx.notify();
            });
        });
        let custom_application_target = cx.new(|cx| {
            crate::features::binding_editor::OpenTargetState::new_with_input(
                custom_application_input.clone(),
                crate::features::binding_editor::OpenTargetModeSet::All,
                "",
                Some(on_app_edit),
                window,
                cx,
            )
        });
        let custom_command_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(text_editor_placeholder(PowerUserKind::RunShellCommand))
        });
        cx.subscribe(&custom_command_input, |view, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                view.edit_picker_drafts(|drafts| drafts.invalid.command = false);
                cx.notify();
            }
        })
        .detach();
        let custom_type_text_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(text_editor_placeholder(PowerUserKind::TypeText))
        });
        cx.subscribe(
            &custom_type_text_input,
            |view, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    view.edit_picker_drafts(|drafts| drafts.invalid.type_text = false);
                    cx.notify();
                }
            },
        )
        .detach();
        let workflow_step_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(WorkflowStepKind::default().placeholder())
        });
        cx.subscribe(&workflow_step_input, |view, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                view.workflow_draft.invalid = false;
                cx.notify();
            }
        })
        .detach();
        let view_weak_wf = cx.weak_entity();
        let on_wf_edit: std::rc::Rc<dyn Fn(&mut App)> = std::rc::Rc::new(move |cx| {
            let _ = view_weak_wf.update(cx, |view, cx| {
                view.workflow_draft.invalid = false;
                cx.notify();
            });
        });
        let workflow_open_target = cx.new(|cx| {
            crate::features::binding_editor::OpenTargetState::new_with_input(
                workflow_step_input.clone(),
                crate::features::binding_editor::OpenTargetModeSet::FilesystemOnly,
                "",
                Some(on_wf_edit),
                window,
                cx,
            )
        });
        let long_press_ms_input = Self::build_long_press_ms_input(window, cx);
        let state_obs = AppState::repaint_on(cx, |event| {
            matches!(
                event,
                StateEvent::ForegroundChanged
                    | StateEvent::BindingsChanged(_)
                    | StateEvent::LightingChanged(_)
                    | StateEvent::ForceSensingChanged(_)
                    | StateEvent::SettingsChanged
            )
        });
        Self {
            focus_handle: cx.focus_handle(),
            current_device_key: None,
            current_binding_scope: None,
            hovered: None,
            mode: EditorMode::Idle,
            freehand_direction: None,
            action_search,
            freehand_search,
            custom_shortcut_input,
            custom_application_input,
            custom_application_target,
            custom_command_input,
            custom_type_text_input,
            workflow_step_input,
            workflow_open_target,
            long_press_ms_input,
            workflow_steps: Vec::new(),
            workflow_draft: WorkflowDraft::default(),
            shortcut_record_focus: cx.focus_handle(),
            canvas_room: None,
            studio: None,
            _state_obs: state_obs,
        }
    }

    /// Edit `control` in the inspector, closing the picker; selecting the
    /// control already edited changes nothing. Callers must `cx.notify()`.
    pub(super) fn select(&mut self, control: MouseControlId) {
        self.mode = mem::take(&mut self.mode).select(control);
    }

    /// Show `direction` in the selected button's gesture inspector, closing
    /// the picker. Callers must `cx.notify()`.
    pub(super) fn select_gesture_direction(&mut self, direction: GestureDirection) {
        self.mode = mem::take(&mut self.mode).select_gesture_direction(direction);
    }

    /// Switch which arm (`Short` or `Long`) of a `Tap & long press` binding
    /// is edited in the button inspector. Callers must `cx.notify()`.
    pub(super) fn select_long_press_arm(&mut self, arm: MouseLongPressArm) {
        self.mode = mem::take(&mut self.mode).select_long_press_arm(arm);
    }

    fn build_long_press_ms_input(
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        let input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(tr!("actions.hold_duration_custom_placeholder"))
        });
        cx.subscribe_in(
            &input,
            window,
            |view, input, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    view.apply_custom_long_press_ms(input, window, cx);
                }
            },
        )
        .detach();
        input
    }

    fn apply_custom_long_press_ms(
        &self,
        input: &Entity<InputState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ms) = crate::features::keyboard::function_row::parse_hold_duration_ms(
            &input.read(cx).value(),
        ) else {
            return;
        };
        let Some((button, _)) = self
            .mode
            .selection()
            .and_then(super::editor_mode::Selection::button)
        else {
            return;
        };
        let Some((short, long)) = AppState::try_read(cx)
            .and_then(|state| state.current_full_binding(button))
            .and_then(|binding| match binding {
                Binding::LongPress(lp) => Some((lp.short().clone(), lp.long().clone())),
                _ => None,
            })
        else {
            return;
        };
        AppState::apply(cx, move |state| {
            state.commit_long_press_binding(button, short, long, Some(ms))
        });
        input.update(cx, |state, cx| {
            state.set_value(ms.to_string(), window, cx);
        });
        cx.notify();
    }

    fn current_selection_action(&self, cx: &App) -> Option<Action> {
        let selection = self.mode.selection()?;
        let state = AppState::try_read(cx)?;
        if let Some((button, direction)) = selection.button() {
            if let Some(map) = state.gesture_bindings().get(&button) {
                return map.get(&direction).cloned();
            }
            if state.binding_layer() != BindingLayer::GShift
                && let Some(Binding::LongPress(lp)) = state.current_full_binding(button)
            {
                let arm_action = match selection.long_press_arm() {
                    MouseLongPressArm::Short => lp.short(),
                    MouseLongPressArm::Long => lp.long(),
                };
                return Some(arm_action.clone());
            }
            return state.button_bindings().get(&button).cloned();
        }
        let tap_button = match selection.thumbwheel_tap_target() {
            super::editor_mode::ThumbwheelTapTarget::Single => ButtonId::Thumbwheel,
            super::editor_mode::ThumbwheelTapTarget::Double => ButtonId::ThumbwheelDoubleTap,
        };
        state.button_bindings().get(&tap_button).cloned()
    }

    /// Open the action picker on the selection with every custom-action
    /// draft cleared, so a shortcut, application or command typed for one
    /// button doesn't reappear for another. Callers must `cx.notify()`.
    pub(super) fn open_action_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for input in [
            &self.action_search,
            &self.custom_shortcut_input,
            &self.custom_application_input,
            &self.custom_command_input,
            &self.custom_type_text_input,
            &self.workflow_step_input,
        ] {
            input.update(cx, |input, cx| input.set_value("", window, cx));
        }
        self.custom_application_target
            .update(cx, |state, cx| state.reset("", window, cx));
        self.workflow_open_target
            .update(cx, |state, cx| state.reset("", window, cx));
        self.workflow_steps.clear();
        self.workflow_draft = WorkflowDraft::default();
        let current = self.current_selection_action(cx);
        let seeded_mod_click = super::inspector::ModifiedClickDraft::from_action(current.as_ref());
        let seeded_hold_mod = super::inspector::HoldModifierDraft::from_action(current.as_ref());
        self.mode = mem::take(&mut self.mode).open_picker();
        self.edit_picker_drafts(|drafts| {
            drafts.modified_click = seeded_mod_click;
            drafts.hold_modifier = seeded_hold_mod;
        });
    }

    /// Close the action picker, ending any recording. Callers must
    /// `cx.notify()`.
    pub(super) fn close_action_picker(&mut self) {
        self.mode = mem::take(&mut self.mode).close_picker();
    }

    /// Open or close the selection's action picker. On the thumb wheel that
    /// picker is the capacitive single tap, not the rotation preset.
    pub(super) fn toggle_action_picker(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        opening: bool,
    ) {
        self.mode = mem::take(&mut self.mode)
            .set_thumbwheel_tap_target(super::editor_mode::ThumbwheelTapTarget::Single);
        if opening {
            self.open_action_picker(window, cx);
        } else {
            self.close_action_picker();
        }
    }

    /// Open or close the thumb wheel's capacitive double-tap action picker.
    pub(super) fn toggle_thumbwheel_double_tap_picker(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        opening: bool,
    ) {
        self.mode = mem::take(&mut self.mode)
            .set_thumbwheel_tap_target(super::editor_mode::ThumbwheelTapTarget::Double);
        if opening {
            self.open_action_picker(window, cx);
        } else {
            self.close_action_picker();
        }
    }

    /// Expand or collapse the inline action picker for one `Free-hand Fn motion`
    /// direction inside the `MX-Shift` inspector card.
    pub(super) fn toggle_freehand_direction(
        &mut self,
        direction: GestureDirection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.freehand_direction == Some(direction) {
            self.freehand_direction = None;
        } else {
            self.freehand_search
                .update(cx, |input, cx| input.set_value("", window, cx));
            self.freehand_direction = Some(direction);
        }
        cx.notify();
    }

    pub(super) fn close_freehand_direction(&mut self) {
        self.freehand_direction = None;
    }

    /// Open or close the thumb wheel's rotation-preset list without touching
    /// the tap's action picker or its drafts. Idle and a selected button
    /// ignore it.
    pub(super) fn toggle_thumbwheel_preset_picker(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
        opening: bool,
    ) {
        self.mode = mem::take(&mut self.mode).set_thumbwheel_presets(opening);
    }

    pub(super) fn set_thumbwheel_custom_direction(&mut self, direction: ThumbwheelDirection) {
        self.mode = mem::take(&mut self.mode).set_thumbwheel_custom_direction(direction);
    }

    /// Close the thumb wheel's rotation-preset list. Callers must `cx.notify()`.
    pub(super) fn close_thumbwheel_preset_picker(&mut self) {
        self.mode = mem::take(&mut self.mode).set_thumbwheel_presets(false);
    }

    /// Start recording the custom shortcut, or stop the recording in
    /// progress.
    pub(super) fn toggle_shortcut_recording(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let area = &self.shortcut_record_focus;
        self.mode = mem::take(&mut self.mode)
            .toggle_recording(|| ShortcutRecorder::start(area, window, cx));
        cx.notify();
    }

    /// Change the open picker's drafts; nothing while it is closed. Callers
    /// must `cx.notify()`.
    pub(super) fn edit_picker_drafts(&mut self, edit: impl FnOnce(&mut PickerDrafts)) {
        if let Some(drafts) = self.mode.drafts_mut() {
            edit(drafts);
        }
    }

    pub(super) fn toggle_power_tool(
        &mut self,
        tool: ExpandedPowerTool,
        current: Option<&Action>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut opening = false;
        if let Some(drafts) = self.mode.drafts_mut() {
            if drafts.expanded_tool == Some(tool) {
                drafts.expanded_tool = None;
            } else {
                drafts.expanded_tool = Some(tool);
                opening = true;
            }
            drafts.invalid.type_text = false;
            drafts.invalid.modified_click = false;
            drafts.invalid.hold_modifier = false;
            if opening && tool == ExpandedPowerTool::ModifiedClick {
                drafts.modified_click = super::inspector::ModifiedClickDraft::from_action(current);
            } else if opening && tool == ExpandedPowerTool::HoldModifier {
                drafts.hold_modifier = super::inspector::HoldModifierDraft::from_action(current);
            }
        }
        if opening && tool == ExpandedPowerTool::Workflow {
            if let Some(Action::Workflow(steps)) = current
                && self.workflow_steps.is_empty()
            {
                self.workflow_steps.clone_from(steps);
            }
            self.workflow_draft.clear_edit();
            let placeholder = self.workflow_draft.kind.placeholder();
            self.workflow_step_input.update(cx, |input, cx| {
                input.set_placeholder(placeholder, window, cx);
            });
        }
        if opening
            && tool == ExpandedPowerTool::TypeText
            && let Some(Action::TypeText(text)) = current
            && self.custom_type_text_input.read(cx).value().is_empty()
        {
            self.custom_type_text_input.update(cx, |input, cx| {
                input.set_value(text.clone(), window, cx);
            });
        }
        cx.notify();
    }

    pub(super) fn set_workflow_kind(
        &mut self,
        kind: WorkflowStepKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.workflow_draft.kind = kind;
        self.workflow_draft.invalid = false;
        let next_value = if kind == WorkflowStepKind::Delay {
            self.workflow_draft.delay_ms.to_string()
        } else {
            String::new()
        };
        self.workflow_step_input.update(cx, |input, cx| {
            input.set_value(next_value, window, cx);
            if kind != WorkflowStepKind::OpenApplication {
                input.set_placeholder(kind.placeholder(), window, cx);
            }
        });
        if kind == WorkflowStepKind::OpenApplication {
            self.workflow_open_target
                .update(cx, |s, cx| s.reset("", window, cx));
        }
        cx.notify();
    }

    pub(super) fn set_workflow_mouse_button(
        &mut self,
        button: MouseButton,
        cx: &mut Context<Self>,
    ) {
        self.workflow_draft.mouse_button = button;
        self.workflow_draft.invalid = false;
        cx.notify();
    }

    pub(super) fn set_workflow_delay(
        &mut self,
        millis: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.workflow_draft.delay_ms = millis;
        self.workflow_draft.invalid = false;
        self.workflow_step_input.update(cx, |input, cx| {
            input.set_value(millis.to_string(), window, cx);
        });
        cx.notify();
    }

    pub(super) fn edit_workflow_step(
        &mut self,
        idx: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(step) = self.workflow_steps.get(idx).cloned() else {
            return;
        };
        let seeded = self.workflow_draft.load_step(idx, &step);
        let placeholder = self.workflow_draft.kind.placeholder();
        self.workflow_step_input.update(cx, |input, cx| {
            input.set_value(seeded, window, cx);
            input.set_placeholder(placeholder, window, cx);
        });
        cx.notify();
    }

    pub(super) fn move_workflow_step_up(&mut self, idx: usize, cx: &mut Context<Self>) {
        if move_step_up(
            &mut self.workflow_steps,
            idx,
            &mut self.workflow_draft.editing_index,
        ) {
            cx.notify();
        }
    }

    pub(super) fn move_workflow_step_down(&mut self, idx: usize, cx: &mut Context<Self>) {
        if move_step_down(
            &mut self.workflow_steps,
            idx,
            &mut self.workflow_draft.editing_index,
        ) {
            cx.notify();
        }
    }

    pub(super) fn remove_workflow_step(&mut self, idx: usize, cx: &mut Context<Self>) {
        if remove_step(
            &mut self.workflow_steps,
            idx,
            &mut self.workflow_draft.editing_index,
        ) {
            cx.notify();
        }
    }

    pub(super) fn cancel_workflow_step_edit(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.workflow_draft.clear_edit();
        self.workflow_step_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        cx.notify();
    }

    pub(super) fn submit_workflow_step(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw = self.workflow_step_input.read(cx).value().to_string();
        let step_opt = if self.workflow_draft.kind == WorkflowStepKind::OpenApplication {
            self.workflow_open_target
                .read(cx)
                .build_target(cx)
                .ok()
                .map(WorkflowStep::OpenApplication)
        } else {
            self.workflow_draft.build_step(&raw)
        };
        let Some(step) = step_opt else {
            self.workflow_draft.invalid = true;
            cx.notify();
            return;
        };
        self.workflow_draft.invalid = false;
        upsert_step(
            &mut self.workflow_steps,
            &mut self.workflow_draft.editing_index,
            step,
        );
        let reset = if self.workflow_draft.kind == WorkflowStepKind::Delay {
            self.workflow_draft.delay_ms.to_string()
        } else {
            String::new()
        };
        self.workflow_step_input
            .update(cx, |input, cx| input.set_value(reset, window, cx));
        if self.workflow_draft.kind == WorkflowStepKind::OpenApplication {
            self.workflow_open_target
                .update(cx, |s, cx| s.reset("", window, cx));
        }
        cx.notify();
    }

    /// The press-force slider, while the haptic panel's inspector shows it.
    pub(super) fn press_force(&self) -> Option<&ForceSensingSlider> {
        self.mode.press_force()
    }

    /// The action picker's state, as the inspector reads it.
    fn action_picker_context<'a>(&'a self, view: &'a Entity<Self>) -> ActionPickerContext<'a> {
        let drafts = self.mode.drafts().copied();
        let PickerDrafts {
            shortcut_mode,
            wheel_direction,
            expanded_tool,
            modified_click,
            hold_modifier,
            invalid,
        } = drafts.unwrap_or_default();
        ActionPickerContext {
            open: self.mode.tap_disclosed(),
            search: &self.action_search,
            freehand_search: &self.freehand_search,
            shortcut_input: &self.custom_shortcut_input,
            application_target: &self.custom_application_target,
            command_input: &self.custom_command_input,
            type_text_input: &self.custom_type_text_input,
            workflow_step_input: &self.workflow_step_input,
            workflow_open_target: &self.workflow_open_target,
            long_press_ms_input: &self.long_press_ms_input,
            workflow_steps: &self.workflow_steps,
            workflow_draft: &self.workflow_draft,
            shortcut_mode,
            wheel_direction,
            expanded_tool,
            modified_click,
            hold_modifier,
            shortcut_recording: self.mode.is_recording(),
            shortcut_record_focus: &self.shortcut_record_focus,
            invalid,
            freehand_direction: self.freehand_direction,
            view,
            toggle: Self::toggle_action_picker,
        }
    }

    fn reset_for_device(
        &mut self,
        device_key: Option<DeviceKey>,
        binding_scope: (Option<String>, crate::state::BindingLayer),
    ) {
        if self.current_device_key != device_key {
            self.current_device_key = device_key;
            self.current_binding_scope = Some(binding_scope);
            self.hovered = None;
            self.mode = EditorMode::Idle;
            self.freehand_direction = None;
            self.studio = None;
            self.workflow_steps.clear();
            self.workflow_draft = WorkflowDraft::default();
            return;
        }
        if self.current_binding_scope.as_ref() != Some(&binding_scope) {
            if binding_scope.1 != BindingLayer::GShift
                && self
                    .mode
                    .selection()
                    .and_then(super::editor_mode::Selection::button)
                    .is_some_and(|(btn, _)| btn.is_shift_only_main_wheel())
            {
                self.mode = EditorMode::Idle;
            }
            self.current_binding_scope = Some(binding_scope);
            self.hovered = None;
            self.freehand_direction = None;
            self.workflow_steps.clear();
            self.workflow_draft = WorkflowDraft::default();
        }
    }

    /// Keep the canvas area measured in the last frame, and lay the model out
    /// again when it changed.
    fn set_canvas_room(&mut self, room: Size<Pixels>, cx: &mut Context<Self>) {
        if self.canvas_room != Some(room) {
            self.canvas_room = Some(room);
            cx.notify();
        }
    }

    /// Open the interactive Visual Hardware Layout Studio for the active mouse.
    pub(super) fn enter_studio(&mut self, cx: &mut Context<Self>) {
        let (depot_or_model, config_key, display_name, active_scope, active_layout) =
            if let Some(record) = AppState::try_read(cx).and_then(AppState::current_record) {
                let depot_or_model = record
                    .asset
                    .as_ref()
                    .map(|a| a.depot.as_str())
                    .filter(|d| !d.trim().is_empty())
                    .unwrap_or(record.model_key.as_str())
                    .to_owned();
                let config_key = record.is_persistent().then(|| record.config_key.clone());
                let display_name = record.model_name.clone();
                let active_scope = record
                    .asset
                    .as_ref()
                    .and_then(|a| a.custom_scope_slug.clone());
                let active_layout = record
                    .asset
                    .as_ref()
                    .and_then(|a| a.custom_layout.as_deref().cloned());
                (
                    depot_or_model,
                    config_key,
                    display_name,
                    active_scope,
                    active_layout,
                )
            } else {
                (
                    "fallback_mouse".to_owned(),
                    None,
                    "Mouse".to_owned(),
                    None,
                    None,
                )
            };
        self.hovered = None;
        self.studio = Some(MouseStudioState::open(
            &depot_or_model,
            config_key.as_deref(),
            display_name,
            active_scope.as_deref(),
            active_layout.as_ref(),
        ));
        cx.notify();
    }

    pub(super) fn exit_studio(&mut self, cx: &mut Context<Self>) {
        self.hovered = None;
        self.studio = None;
        cx.notify();
    }

    pub(super) fn is_studio_place_armed(&self) -> bool {
        self.studio.as_ref().is_some_and(|s| s.place_armed.is_some())
    }

    pub(super) fn set_studio_active(&mut self, active: bool, cx: &mut Context<Self>) {
        if active {
            if self.studio.is_none() {
                self.enter_studio(cx);
            }
        } else if self.studio.is_some() {
            self.exit_studio(cx);
        }
    }

    pub(super) fn toggle_studio_guides(&mut self, cx: &mut Context<Self>) {
        if let Some(studio) = &mut self.studio {
            studio.snap.smart_guides = !studio.snap.smart_guides;
            cx.notify();
        }
    }

    pub(super) fn toggle_studio_grid(&mut self, cx: &mut Context<Self>) {
        if let Some(studio) = &mut self.studio {
            studio.snap.show_grid = !studio.snap.show_grid;
            cx.notify();
        }
    }

    pub(super) fn set_studio_unit_scope(&mut self, unit: bool, cx: &mut Context<Self>) {
        let Some(studio) = &mut self.studio else {
            return;
        };
        let next = if unit {
            let Some(unit_slug) = studio.unit_slug.as_deref() else {
                return;
            };
            let raw = unit_slug.trim_start_matches("unit_");
            HardwareScope::Unit(raw.to_owned())
        } else {
            let raw = studio.model_slug.trim_start_matches("depot_");
            HardwareScope::Model(raw.to_owned())
        };
        if studio.scope == next {
            return;
        }
        studio.scope = next;
        let slug = studio.active_slug();
        if let Ok(root) = studio.resolved_root()
            && let Some(existing) = custom_hardware::load_layout(&root, &slug)
        {
            studio.draft = existing;
            studio.history.clear();
            studio.dirty = false;
        }
        cx.notify();
    }

    pub(super) fn auto_align_studio_cards(&mut self, cx: &mut Context<Self>) {
        if let Some(studio) = &mut self.studio {
            studio.push_undo();
            studio.draft.clear_manual_card_spacing();
            studio.status_notice = Some(tr!("developer.spacing_aligned_notice"));
            cx.notify();
        }
    }

    pub(super) fn studio_undo(&mut self, cx: &mut Context<Self>) {
        if let Some(studio) = &mut self.studio
            && let Some(prev) = studio.history.undo(studio.draft.clone())
        {
            studio.draft = prev;
            studio.dirty = true;
            cx.notify();
        }
    }

    pub(super) fn studio_redo(&mut self, cx: &mut Context<Self>) {
        if let Some(studio) = &mut self.studio
            && let Some(next) = studio.history.redo(studio.draft.clone())
        {
            studio.draft = next;
            studio.dirty = true;
            cx.notify();
        }
    }

    pub(super) fn select_studio_control(
        &mut self,
        control: MouseControlId,
        cx: &mut Context<Self>,
    ) {
        if let Some(studio) = &mut self.studio {
            studio.selected = Some(control);
            cx.notify();
        }
    }

    pub(super) fn arm_studio_place(&mut self, control: MouseControlId, cx: &mut Context<Self>) {
        if let Some(studio) = &mut self.studio {
            studio.selected = Some(control);
            studio.place_armed = if studio.place_armed == Some(control) {
                None
            } else {
                Some(control)
            };
            cx.notify();
        }
    }

    pub(super) fn set_studio_control_side(
        &mut self,
        control: MouseControlId,
        side: Option<CustomMouseSide>,
        cx: &mut Context<Self>,
    ) {
        if let Some(studio) = &mut self.studio {
            studio.push_undo();
            let entry = studio
                .draft
                .mouse_controls
                .entry(encode_mouse_control(control))
                .or_default();
            entry.side = side;
            entry.card_y_frac = None;
            studio.draft.prune_empty();
            cx.notify();
        }
    }

    pub(super) fn reset_studio_control(&mut self, control: MouseControlId, cx: &mut Context<Self>) {
        if let Some(studio) = &mut self.studio {
            studio.push_undo();
            studio
                .draft
                .mouse_controls
                .remove(&encode_mouse_control(control));
            cx.notify();
        }
    }

    pub(super) fn reset_studio_elbow(&mut self, control: MouseControlId, cx: &mut Context<Self>) {
        if let Some(studio) = &mut self.studio {
            studio.push_undo();
            if let Some(ov) = studio
                .draft
                .mouse_controls
                .get_mut(&encode_mouse_control(control))
            {
                ov.elbow_x_frac = None;
            }
            studio.draft.prune_empty();
            cx.notify();
        }
    }

    pub(super) fn start_studio_anchor_drag(
        &mut self,
        control: MouseControlId,
        cx: &mut Context<Self>,
    ) {
        if let Some(studio) = &mut self.studio {
            studio.push_undo();
            studio.selected = Some(control);
            studio.place_armed = None;
            studio.drag = Some(MouseStudioDrag::Anchor { control });
            cx.notify();
        }
    }

    pub(super) fn start_studio_draw_line(
        &mut self,
        control: MouseControlId,
        side: Side,
        label_y: f32,
        pos: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        if let Some(studio) = &mut self.studio {
            studio.selected = Some(control);
            studio.place_armed = None;
            let cursor_mouse_px = studio.geometry.map_or((0.0, label_y), |g| {
                let (xf, yf) = g.window_to_image_frac(pos);
                (xf * g.mouse_w, yf * g.mouse_h)
            });
            studio.drag = Some(MouseStudioDrag::DrawLine {
                control,
                side,
                label_y,
                cursor_mouse_px,
            });
            cx.notify();
        }
    }

    pub(super) fn start_studio_card_drag(
        &mut self,
        control: MouseControlId,
        _side: Side,
        cx: &mut Context<Self>,
    ) {
        if let Some(studio) = &mut self.studio {
            studio.push_undo();
            studio.selected = Some(control);
            studio.place_armed = None;
            studio.drag = Some(MouseStudioDrag::Card { control });
            cx.notify();
        }
    }

    pub(super) fn start_studio_elbow_drag(
        &mut self,
        control: MouseControlId,
        cx: &mut Context<Self>,
    ) {
        if let Some(studio) = &mut self.studio {
            studio.push_undo();
            studio.selected = Some(control);
            studio.drag = Some(MouseStudioDrag::Elbow { control });
            cx.notify();
        }
    }

    pub(super) fn handle_studio_canvas_down(
        &mut self,
        pos: Point<Pixels>,
        modifiers: gpui::Modifiers,
        cx: &mut Context<Self>,
    ) {
        let Some(studio) = &mut self.studio else {
            return;
        };
        let Some(control) = studio.place_armed.take() else {
            return;
        };
        let Some(geom) = studio.geometry else {
            return;
        };
        let (raw_x, raw_y) = geom.window_to_image_frac(pos);
        let peers = studio.peer_fractions(control);
        let snapped = snap_anchor_point(
            raw_x,
            raw_y,
            &peers,
            geom.mouse_w,
            geom.mouse_h,
            studio.snap,
            modifiers.shift,
        );
        studio.push_undo();
        let entry = studio
            .draft
            .mouse_controls
            .entry(encode_mouse_control(control))
            .or_default();
        entry.x_frac = Some(snapped.x_frac);
        entry.y_frac = Some(snapped.y_frac);
        entry.elbow_x_frac = None;
        entry.hidden = false;
        studio.selected = Some(control);
        cx.notify();
    }

    pub(super) fn update_studio_pointer(
        &mut self,
        pos: Point<Pixels>,
        modifiers: gpui::Modifiers,
        cx: &mut Context<Self>,
    ) {
        if let Some(studio) = &mut self.studio
            && studio.update_drag(pos, modifiers)
        {
            cx.notify();
        }
    }

    pub(super) fn finish_studio_pointer(&mut self, cx: &mut Context<Self>) {
        if let Some(studio) = &mut self.studio
            && studio.finish_drag()
        {
            cx.notify();
        }
    }

    pub(super) fn handle_studio_key_down(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        if let Some(studio) = &mut self.studio
            && studio.handle_key_down(event)
        {
            cx.notify();
        }
    }

    pub(super) fn prompt_import_studio_image(
        &mut self,
        slot: CustomImageSlot,
        cx: &mut Context<Self>,
    ) {
        let Some(studio) = &self.studio else {
            return;
        };
        let Ok(root) = studio.resolved_root() else {
            return;
        };
        let slug = studio.active_slug();
        let view = cx.entity();
        spawn_image_picker(&view, slug, slot, root, cx);
    }

    pub(super) fn finish_import_studio_image(
        &mut self,
        slot: CustomImageSlot,
        result: anyhow::Result<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(studio) = &mut self.studio else {
            return;
        };
        match result {
            Ok(filename) => {
                studio.push_undo();
                studio.draft.set_image_filename(slot, Some(filename));
                studio.status_notice = Some(tr!("developer.image_imported_notice"));
                crate::services::assets::clear_scaled_image_cache();
            }
            Err(error) => {
                studio.status_notice =
                    Some(tr!("developer.operation_failed", error => error.to_string()));
            }
        }
        cx.notify();
    }

    pub(super) fn clear_studio_image(&mut self, slot: CustomImageSlot, cx: &mut Context<Self>) {
        let Some(studio) = &mut self.studio else {
            return;
        };
        studio.push_undo();
        studio.draft.set_image_filename(slot, None);
        if let Ok(root) = studio.resolved_root() {
            let slug = studio.active_slug();
            let _ = custom_hardware::remove_image_files(&root, &slug, slot);
        }
        crate::services::assets::clear_scaled_image_cache();
        cx.notify();
    }

    pub(super) fn reset_studio_markers_only(&mut self, cx: &mut Context<Self>) {
        if let Some(studio) = &mut self.studio {
            studio.push_undo();
            studio.draft.mouse_controls.clear();
            studio.status_notice = Some(tr!("developer.markers_reset_notice"));
            cx.notify();
        }
    }

    pub(super) fn reset_studio_device_factory(&mut self, cx: &mut Context<Self>) {
        let Some(studio) = &mut self.studio else {
            return;
        };
        let slug = studio.active_slug();
        let res = studio
            .resolved_root()
            .and_then(|root| custom_hardware::reset_target(&root, &slug));
        match res {
            Ok(()) => {
                let display_name = studio.display_name.clone();
                studio.draft = CustomHardwareLayout {
                    display_name: Some(display_name),
                    ..CustomHardwareLayout::default()
                };
                studio.history.clear();
                studio.dirty = false;
                studio.status_notice = Some(tr!("developer.factory_restored_notice"));
                trigger_custom_hardware_reload(cx);
            }
            Err(error) => {
                studio.status_notice =
                    Some(tr!("developer.operation_failed", error => error.to_string()));
            }
        }
        cx.notify();
    }

    pub(super) fn save_studio_layout(&mut self, cx: &mut Context<Self>) {
        let Some(studio) = &mut self.studio else {
            return;
        };
        let slug = studio.active_slug();
        let res = studio
            .resolved_root()
            .and_then(|root| custom_hardware::save_layout(&root, &slug, &studio.draft));
        match res {
            Ok(()) => {
                studio.dirty = false;
                studio.status_notice = Some(tr!("developer.layout_saved_notice"));
                trigger_custom_hardware_reload(cx);
            }
            Err(error) => {
                studio.status_notice =
                    Some(tr!("developer.operation_failed", error => error.to_string()));
            }
        }
        cx.notify();
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "captures the current stage bounds, rendered dimensions, and label positions"
    )]
    fn record_studio_geometry(
        &mut self,
        canvas_bounds: Bounds<Pixels>,
        mouse_top: f32,
        mouse_left: f32,
        mouse_w: f32,
        mouse_h: f32,
        hotspots: &[Hotspot],
        labels: &[Label],
    ) {
        if let Some(studio) = &mut self.studio {
            studio.geometry = Some(MouseStudioGeometry {
                canvas_bounds,
                mouse_top,
                mouse_left,
                mouse_w,
                mouse_h,
                card_edge_inset: CARD_EDGE_INSET,
            });
            studio.last_hotspots = hotspots.to_vec();
            studio.last_labels = labels.to_vec();
        }
    }

    /// Build a live preview `ResolvedAsset` when Studio imported a new stage or
    /// side image that has not yet been committed to `AppState`.
    fn studio_preview_asset(&self, base: Option<&ResolvedAsset>) -> Option<ResolvedAsset> {
        let studio = self.studio.as_ref()?;
        let root = studio.resolved_root().ok()?;
        let slug = studio.active_slug();
        let stage = studio
            .draft
            .stage_image
            .as_deref()
            .and_then(|name| custom_hardware::resolve_image_path(&root, &slug, name))
            .and_then(|path| {
                read_image_dimensions_pub(&path)
                    .ok()
                    .map(|dims| (path, dims))
            });
        let side = studio
            .draft
            .side_image
            .as_deref()
            .and_then(|name| custom_hardware::resolve_image_path(&root, &slug, name))
            .and_then(|path| {
                read_image_dimensions_pub(&path)
                    .ok()
                    .map(
                        |(png_width, png_height)| crate::services::assets::SideView {
                            image_path: path,
                            png_width,
                            png_height,
                        },
                    )
            });
        let mut preview = if let Some(existing) = base {
            existing.clone()
        } else {
            let (path, (png_width, png_height)) = stage.clone()?;
            ResolvedAsset {
                depot: studio.model_slug.trim_start_matches("depot_").to_owned(),
                display_name: studio.display_name.clone(),
                kind: Some(openlogi_core::device::DeviceKind::Mouse),
                image_path: path.clone(),
                hero_image_path: Some(path),
                glow: None,
                metadata: openlogi_assets::Metadata::default(),
                png_width,
                png_height,
                side_view: None,
                custom_layout: None,
                custom_scope_slug: None,
            }
        };
        if let Some((path, (png_width, png_height))) = stage {
            preview.image_path = path;
            preview.png_width = png_width;
            preview.png_height = png_height;
        }
        if let Some(side_view) = side {
            preview.side_view = Some(side_view);
        }
        preview.custom_layout = Some(Arc::new(studio.draft.clone()));
        Some(preview)
    }

    /// Lay the model and its cards out in the canvas area as last measured,
    /// or before the first measurement, the viewport less the chrome around
    /// the tab. The cards are sized for what `value` says each control does.
    #[expect(
        clippy::too_many_arguments,
        reason = "fits mouse hotspots and labels using active asset, gaming layout, custom overrides, and measured viewport"
    )]
    fn fitted_layout(
        &self,
        asset: Option<&ResolvedAsset>,
        custom: Option<&CustomHardwareLayout>,
        studio_mode: bool,
        layout: Option<&GamingLayout>,
        thumbwheel: bool,
        show_primary_clicks: bool,
        value: impl Fn(MouseControlId) -> SharedString,
        window: &Window,
    ) -> ModelLayout {
        let viewport = window.viewport_size();
        let room = self.canvas_room.unwrap_or_else(|| {
            size(
                viewport.width - px(MODEL_HORIZONTAL_RESERVE),
                viewport.height - px(MODEL_VERTICAL_RESERVE),
            )
        });
        let values = ValueMetrics::measure(
            model_hotspots(
                asset,
                custom,
                studio_mode,
                layout,
                thumbwheel,
                show_primary_clicks,
                MOUSE_MODEL_SIZE,
            )
            .into_iter()
            .map(|hotspot| value(hotspot.id)),
            window,
        );
        model_layout(
            asset,
            custom,
            studio_mode,
            layout,
            size(f32::from(room.width), f32::from(room.height)),
            f32::from(viewport.width),
            thumbwheel,
            show_primary_clicks,
            values,
        )
    }
}

impl Focusable for MouseModelView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

fn set_control_hovered(
    view: &Entity<MouseModelView>,
    control: MouseControlId,
    hovered: bool,
    cx: &mut App,
) {
    view.update(cx, |this, cx| {
        if hovered {
            this.hovered = Some(control);
        } else if this.hovered == Some(control) {
            this.hovered = None;
        }
        cx.notify();
    });
}

impl MouseModelView {
    /// Re-stamp every action-picker input's placeholder after a language
    /// switch, split out of `render` to keep it under clippy's line budget.
    fn localize_action_picker_inputs(&self, window: &mut Window, cx: &mut Context<Self>) {
        crate::ui::components::localize_placeholder(
            &self.action_search,
            tr!("actions.search_actions"),
            window,
            cx,
        );
        crate::ui::components::localize_placeholder(
            &self.freehand_search,
            tr!("actions.search_actions"),
            window,
            cx,
        );
        crate::ui::components::localize_placeholder(
            &self.custom_shortcut_input,
            crate::features::binding_editor::shortcut_placeholder(),
            window,
            cx,
        );
        self.custom_application_target
            .update(cx, |state, cx| state.sync_locale(window, cx));
        crate::ui::components::localize_placeholder(
            &self.custom_command_input,
            text_editor_placeholder(PowerUserKind::RunShellCommand),
            window,
            cx,
        );
        crate::ui::components::localize_placeholder(
            &self.custom_type_text_input,
            tr!("actions.type_text_placeholder"),
            window,
            cx,
        );
        if self.workflow_draft.kind == WorkflowStepKind::OpenApplication {
            self.workflow_open_target
                .update(cx, |state, cx| state.sync_locale(window, cx));
        } else {
            crate::ui::components::localize_placeholder(
                &self.workflow_step_input,
                self.workflow_draft.kind.placeholder(),
                window,
                cx,
            );
        }
        crate::ui::components::localize_placeholder(
            &self.long_press_ms_input,
            tr!("actions.hold_duration_custom_placeholder"),
            window,
            cx,
        );
    }

    /// Follow a device change, then keep a selected haptic panel's
    /// press-force slider in step with the device. Runs before `render` reads
    /// the state for the frame, since the slider sync needs the context
    /// mutably.
    fn sync_selection(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<ForceSensingFacts> {
        let (device_key, scope) = AppState::try_read(cx).map_or(
            (None, (None, crate::state::BindingLayer::Normal)),
            |state| {
                (
                    state.current_record().map(DeviceRecord::device_key),
                    (
                        state.editing_app().map(str::to_owned),
                        state.binding_layer(),
                    ),
                )
            },
        );
        self.reset_for_device(device_key, scope);
        let press_force = self.mode.press_force_mut()?;
        let facts = ForceSensingFacts::current(cx);
        ForceSensingSlider::sync(press_force, facts.as_ref(), window, cx);
        facts
    }
}

impl RecordsShortcut for MouseModelView {
    /// A recorded chord fills the shortcut field, and Add commits it in the
    /// chosen mode. A key the recorder cannot turn into a chord shows the
    /// field's error and leaves the field as it was.
    fn shortcut_recorded(
        &mut self,
        recording: Recording,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.mode = mem::take(&mut self.mode).stop_recording();
        if let Some(drafts) = self.mode.drafts_mut() {
            match recording {
                Recording::Chord(combo) => {
                    self.custom_shortcut_input.update(cx, |input, cx| {
                        input.set_value(combo.rendered_label(), window, cx);
                    });
                    drafts.invalid.shortcut = None;
                }
                Recording::Cancelled => {}
                Recording::Unsupported => {
                    drafts.invalid.shortcut = Some(ShortcutError::Unrecognized);
                }
                Recording::ShiftedSymbol => {
                    drafts.invalid.shortcut = Some(ShortcutError::ShiftedSymbol);
                }
            }
        }
        cx.notify();
    }
}

impl Render for MouseModelView {
    #[expect(
        clippy::too_many_lines,
        reason = "declarative GPUI render tree for mouse hero canvas, primary-click toggle, and docked inspector"
    )]
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.localize_action_picker_inputs(window, cx);
        let force_sensing = self.sync_selection(window, cx);
        let MouseWorkspaceData {
            asset,
            layout,
            active,
            bindings,
            gesture_maps,
            glow,
            thumbwheel,
            thumbwheel_tap,
            dpi_gestures,
            virtual_thumbwheel,
            supports_primary_clicks,
            show_primary_clicks,
            studio_allowed,
            wheel_hold,
            editing_app,
            editing_gshift,
            overridden,
            has_custom_bindings,
            has_app_profiles,
            divertable_cids,
            extra_actions,
            hidden_actions,
        } = MouseWorkspaceData::read(cx).unwrap_or_else(MouseWorkspaceData::empty);

        if !studio_allowed && self.studio.is_some() {
            self.studio = None;
        }
        let studio_mode = self.studio.is_some();
        let preview_asset = self.studio_preview_asset(asset);
        let effective_asset = preview_asset.as_ref().or(asset);
        let effective_custom: Option<CustomHardwareLayout> = self
            .studio
            .as_ref()
            .map(|s| s.draft.clone())
            .or_else(|| asset.and_then(|a| a.custom_layout.as_deref().cloned()));
        let effective_show_primary =
            show_primary_clicks || (studio_mode && supports_primary_clicks);

        let gesture_buttons: Vec<ButtonId> = gesture_maps
            .keys()
            .copied()
            .filter(|button| {
                editing_app.is_none()
                    || editing_gshift
                    || !overridden.is_some_and(|overrides| overrides.contains_key(button))
            })
            .collect();

        let value = |control| binding_label_for_control(control, bindings, &gesture_buttons).text;
        let ModelLayout {
            canvas_w,
            canvas_h,
            mouse_top,
            mouse_left,
            mouse_w,
            mouse_h,
            card,
            hotspots,
            labels,
        } = self.fitted_layout(
            effective_asset,
            effective_custom.as_ref(),
            studio_mode,
            layout,
            thumbwheel,
            effective_show_primary,
            value,
            window,
        );

        let selected = if let Some(studio) = &self.studio {
            studio.selected
        } else {
            self.mode.control()
        };
        let highlight = self.hovered.or(active).or(selected);
        let view = cx.entity();
        let hovered = self.hovered;
        let pal = theme::palette(cx);
        let profile_status = profile_canvas_status(cx);
        let studio_toolbar = mouse_studio_toolbar(studio_allowed, self.studio.as_ref(), &view, pal);
        let studio_overlay = self.studio.as_ref().map(MouseStudioState::overlay_state);

        let hotspots_outer = hotspots.clone();
        let labels_outer = labels.clone();
        let leader_canvas = leader_canvas(
            hotspots,
            labels,
            highlight,
            mouse_left,
            mouse_w,
            mouse_h,
            studio_overlay,
        );
        let breathing_art = breathing_art(effective_asset, mouse_left, mouse_w, mouse_h, glow);
        let model = ModelRect {
            left: mouse_left,
            width: mouse_w,
            height: mouse_h,
            card,
        };
        let hotspots_with_tooltips: Vec<(Hotspot, SharedString)> = hotspots_outer
            .iter()
            .copied()
            .map(|hs| {
                let binding = binding_label_for_control(hs.id, bindings, &gesture_buttons);
                let tip: SharedString =
                    format!("{}: {}", tr!(hs.id.translation_key()), binding.text).into();
                (hs, tip)
            })
            .collect();
        let hotspots_layer = hotspots_layer(
            &hotspots_with_tooltips,
            model,
            hovered,
            active,
            selected,
            studio_mode,
            &view,
        );
        let mut model_band = div()
            .child(breathing_art)
            .child(leader_canvas)
            .children(labels_outer.iter().enumerate().map(|(idx, label)| {
                let binding = binding_label_for_control(label.id, bindings, &gesture_buttons);
                label_control(
                    idx,
                    *label,
                    binding,
                    hovered == Some(label.id) || active == Some(label.id),
                    model,
                    selected == Some(label.id),
                    studio_mode,
                    pal,
                    &view,
                )
            }))
            .child(hotspots_layer);
        if studio_mode {
            model_band = model_band.child(elbow_handles_layer(
                &hotspots_outer,
                &labels_outer,
                mouse_left,
                mouse_w,
                CARD_EDGE_INSET,
                pal,
                &view,
            ));
        }
        let geom_view = view.clone();
        let hotspots_for_geom = hotspots_outer.clone();
        let labels_for_geom = labels_outer.clone();
        let canvas = model_canvas(model_band, canvas_w, canvas_h, mouse_top, mouse_h).when(
            studio_mode,
            |el| {
                el.on_prepaint(move |bounds, _window, cx| {
                    geom_view.update(cx, |this, _| {
                        this.record_studio_geometry(
                            bounds,
                            mouse_top,
                            mouse_left,
                            mouse_w,
                            mouse_h,
                            &hotspots_for_geom,
                            &labels_for_geom,
                        );
                    });
                })
            },
        );

        let inspector: AnyElement = if let Some(studio) = &self.studio {
            mouse_studio_inspector(studio, &hotspots_outer, &view, pal).into_any_element()
        } else {
            binding_inspector(
                BindingInspectorData {
                    selected: self.mode.selection(),
                    bindings,
                    layout,
                    gesture_maps,
                    dpi_gestures,
                    thumbwheel_tap,
                    virtual_thumbwheel,
                    supports_primary_clicks,
                    show_primary_clicks,
                    wheel_hold,
                    editing_app: editing_app.as_deref(),
                    editing_gshift,
                    overridden,
                    has_custom_bindings,
                    has_app_profiles,
                    divertable_cids,
                    press_force: PressForce::of(force_sensing.as_ref(), self.press_force()),
                    extra_actions,
                    hidden_actions,
                },
                self.action_picker_context(&view),
                cx,
            )
            .into_any_element()
        };
        workspace_layout(
            canvas,
            profile_status,
            studio_toolbar,
            inspector,
            studio_mode,
            &self.focus_handle,
            view,
        )
    }
}

/// The canvas around `band`, which holds the model and its cards laid out
/// against the model's own `mouse_h`. The cards a crowded side pushes past
/// the model's top or bottom still land inside the canvas, which grows to
/// `canvas_h` to hold them, with the model `mouse_top` down from its top.
fn model_canvas(
    band: gpui::Div,
    canvas_w: f32,
    canvas_h: f32,
    mouse_top: f32,
    mouse_h: f32,
) -> gpui::Div {
    div()
        .relative()
        .w(px(canvas_w))
        .h(px(canvas_h))
        .debug_selector(|| "mouse-canvas".into())
        .child(
            band.absolute()
                .top(px(mouse_top))
                .left(px(0.))
                .w(px(canvas_w))
                .h(px(mouse_h)),
        )
}

/// The canvas area beside the inspector. Its content box is the room the
/// model fits: measured here and handed back to `view` for the next layout.
fn workspace_layout(
    canvas: impl IntoElement,
    profile_status: Option<gpui::Div>,
    studio_toolbar: Option<gpui::Div>,
    inspector: impl IntoElement,
    studio_mode: bool,
    focus_handle: &FocusHandle,
    view: Entity<MouseModelView>,
) -> impl IntoElement {
    let view_key = view.clone();
    let view_down = view.clone();
    let view_move = view.clone();
    let view_up = view.clone();
    let view_up_out = view.clone();
    h_flex()
        .flex_1()
        .min_h_0()
        .w_full()
        .items_stretch()
        .tab_group()
        .track_focus(focus_handle)
        .when(studio_mode, |root| {
            root.on_key_down(move |event, _, cx| {
                view_key.update(cx, |this, cx| this.handle_studio_key_down(event, cx));
            })
        })
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .h_full()
                .overflow_hidden()
                .children(profile_status)
                .children(studio_toolbar)
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .overflow_hidden()
                        .p_4()
                        .when(studio_mode, |stage| {
                            stage
                                .on_mouse_down(GpuiMouseButton::Left, move |event, _, cx| {
                                    view_down.update(cx, |this, cx| {
                                        this.handle_studio_canvas_down(
                                            event.position,
                                            event.modifiers,
                                            cx,
                                        );
                                    });
                                })
                                .on_mouse_move(move |event, _, cx| {
                                    view_move.update(cx, |this, cx| {
                                        this.update_studio_pointer(
                                            event.position,
                                            event.modifiers,
                                            cx,
                                        );
                                    });
                                })
                                .on_mouse_up(GpuiMouseButton::Left, move |_, _, cx| {
                                    view_up.update(cx, MouseModelView::finish_studio_pointer);
                                })
                                .on_mouse_up_out(GpuiMouseButton::Left, move |_, _, cx| {
                                    view_up_out.update(cx, MouseModelView::finish_studio_pointer);
                                })
                        })
                        .child(
                            div()
                                .size_full()
                                .flex()
                                .items_center()
                                .justify_center()
                                .debug_selector(|| "mouse-canvas-room".into())
                                .child(canvas)
                                .on_prepaint(move |bounds, _window, cx| {
                                    view.update(cx, |view, cx| {
                                        view.set_canvas_room(bounds.size, cx);
                                    });
                                }),
                        ),
                ),
        )
        .child(inspector)
}

struct ModelLayout {
    canvas_w: f32,
    /// The model's height plus whatever the cards reach past it.
    canvas_h: f32,
    /// How far the model sits below the canvas top: how far the cards reach
    /// above it.
    mouse_top: f32,
    mouse_left: f32,
    mouse_w: f32,
    mouse_h: f32,
    card: CardSize,
    hotspots: Vec<Hotspot>,
    labels: Vec<Label>,
}

/// Lay the model and its label cards out inside `room`, the canvas area. The
/// cards are as wide as their widest value needs (see [`label_columns`]); the
/// model takes the rest and is scaled to fit it in both axes. A tall mouse is
/// bound by the room's height; a wide keyboard is bound by its width and drops
/// the label gutter so it remains centred.
#[expect(
    clippy::too_many_arguments,
    reason = "computes mouse model dimensions, overridden hotspots, and label cards in one pure geometry pass"
)]
fn model_layout(
    asset: Option<&ResolvedAsset>,
    custom: Option<&CustomHardwareLayout>,
    studio_mode: bool,
    layout: Option<&GamingLayout>,
    room: Size<f32>,
    viewport_w: f32,
    thumbwheel: bool,
    show_primary_clicks: bool,
    values: ValueMetrics,
) -> ModelLayout {
    let target_h = room.height.clamp(MODEL_MIN_H, MOUSE_MODEL_SIZE.1);
    // The cards may use the room's whole height, not just the model's: a
    // narrow window shrinks the model by its width and leaves room beside it.
    let room_h = room.height.max(MODEL_MIN_H);
    let has_labels =
        asset.is_none_or(|asset| asset_has_button_labels(asset, layout)) && viewport_w >= 960.;
    let content_w = room.width.clamp(MODEL_MIN_CONTENT_W, MODEL_CONTENT_MAX_W);
    let (label_distribution, card_w) = label_columns(content_w, values.fit_w[0] + values.chrome_w);
    let gutter = card_w + SIDE_GAP;
    let left_gutter = if has_labels { gutter } else { 0. };
    let right_gutter = if has_labels && label_distribution == LabelDistribution::BothSides {
        gutter
    } else {
        0.
    };
    let max_image_w = (content_w - left_gutter - right_gutter).max(MODEL_MIN_CONTENT_W / 2.);
    let (mouse_w, mouse_h) = model_size(asset, target_h, max_image_w);
    let hotspots = model_hotspots(
        asset,
        custom,
        studio_mode,
        layout,
        thumbwheel,
        show_primary_clicks,
        (mouse_w, mouse_h),
    );
    let busier_side = busier_side_count(&hotspots, custom, label_distribution);
    let card = card_size(card_w, values, busier_side, room_h);
    let labels = if has_labels {
        labels_from_hotspots_with_overrides(
            &hotspots,
            custom,
            mouse_w,
            mouse_h,
            room_h,
            label_distribution,
            card.h,
        )
    } else {
        Vec::new()
    };
    let cards_top = labels
        .iter()
        .map(|label| label.y - card.h / 2.)
        .fold(0., f32::min);
    let cards_bottom = labels
        .iter()
        .map(|label| label.y + card.h / 2.)
        .fold(mouse_h, f32::max);

    ModelLayout {
        canvas_w: left_gutter + mouse_w + right_gutter,
        canvas_h: cards_bottom - cards_top,
        mouse_top: -cards_top,
        mouse_left: left_gutter,
        mouse_w,
        mouse_h,
        card,
        hotspots,
        labels,
    }
}

/// Which sides the label cards take in `content_w`, and how wide they are:
/// `needed_w`, what the widest value needs on one line, kept within card bounds
/// and narrow enough to leave the render its width floor. Medium windows
/// (`524..700 px`) smoothly interpolate from [`MODEL_COMPACT_IMAGE_W`] up to
/// [`MODEL_MIN_IMAGE_W`] so two-sided callouts stay balanced instead of
/// snapping prematurely into one column.
fn label_columns(content_w: f32, needed_w: f32) -> (LabelDistribution, f32) {
    if content_w >= TWO_SIDED_LABEL_MIN_W {
        let room_w = (content_w - MODEL_MIN_IMAGE_W) / 2. - SIDE_GAP;
        (
            LabelDistribution::BothSides,
            needed_w.min(room_w).clamp(LABEL_MIN_W, LABEL_MAX_W),
        )
    } else if content_w >= TWO_SIDED_COMPACT_MIN_W {
        let t = (content_w - TWO_SIDED_COMPACT_MIN_W)
            / (TWO_SIDED_LABEL_MIN_W - TWO_SIDED_COMPACT_MIN_W);
        let min_image_w = MODEL_COMPACT_IMAGE_W + t * (MODEL_MIN_IMAGE_W - MODEL_COMPACT_IMAGE_W);
        let room_w = (content_w - min_image_w) / 2. - SIDE_GAP;
        (
            LabelDistribution::BothSides,
            needed_w.min(room_w).clamp(LABEL_COMPACT_MIN_W, LABEL_MAX_W),
        )
    } else {
        let room_w = content_w - MODEL_MIN_IMAGE_W - SIDE_GAP;
        (
            LabelDistribution::LeftOnly,
            needed_w.min(room_w).clamp(LABEL_MIN_W, LABEL_MAX_W),
        )
    }
}

/// The cards `card_w` wide, with as many value lines as the longest value
/// needs at that width - up to [`MAX_VALUE_LINES`] - as long as `busier_side`
/// cards that tall still fit `room_h` with their gaps. Past that a value
/// keeps the lines that fit and ends in an ellipsis.
fn card_size(card_w: f32, values: ValueMetrics, busier_side: usize, room_h: f32) -> CardSize {
    let needed = values
        .lines_at(card_w - values.chrome_w)
        .unwrap_or(MAX_VALUE_LINES);
    let one_line = CardSize {
        w: card_w,
        h: LABEL_H,
        value_lines: 1,
    };
    // Each line makes every card taller: the most that still fit.
    std::iter::successors(Some(one_line), |card| {
        Some(CardSize {
            h: card.h + values.line_h,
            value_lines: card.value_lines + 1,
            ..*card
        })
    })
    .take(needed)
    .take_while(|card| card.value_lines == 1 || labels_fit_side_count(busier_side, card.h, room_h))
    .last()
    .unwrap_or(one_line)
}

/// The model's size fit inside a `max_w` × `target_h` box at the render's
/// aspect, or the synthetic silhouette's when there is no render.
fn model_size(asset: Option<&ResolvedAsset>, target_h: f32, max_w: f32) -> (f32, f32) {
    if let Some(a) = asset {
        asset_dimensions_for_png(a, target_h, max_w)
    } else {
        let scale = (target_h / MOUSE_MODEL_SIZE.1).min(max_w / MOUSE_MODEL_SIZE.0);
        (MOUSE_MODEL_SIZE.0 * scale, MOUSE_MODEL_SIZE.1 * scale)
    }
}

/// The model's hotspots at its `(w, h)` size (see [`model_size`]). A render
/// recomputes them from its markers; the synthetic silhouette's authored
/// coordinates are scaled to that size.
fn model_hotspots(
    asset: Option<&ResolvedAsset>,
    custom: Option<&CustomHardwareLayout>,
    include_hidden: bool,
    layout: Option<&GamingLayout>,
    thumbwheel: bool,
    show_primary_clicks: bool,
    (w, h): (f32, f32),
) -> Vec<Hotspot> {
    let base = if let Some(a) = asset {
        asset_hotspots_for_png_with_primary(a, layout, w, h, show_primary_clicks)
    } else {
        let scale = w / MOUSE_MODEL_SIZE.0;
        fallback_hotspots_with_primary(layout, thumbwheel, show_primary_clicks)
            .into_iter()
            .map(|hs| Hotspot {
                x: hs.x * scale,
                y: hs.y * scale,
                w: hs.w * scale,
                h: hs.h * scale,
                ..hs
            })
            .collect()
    };
    apply_custom_mouse_hotspots(base, custom, w, h, include_hidden)
}

fn leader_canvas(
    hotspots: Vec<Hotspot>,
    labels: Vec<Label>,
    highlight: Option<MouseControlId>,
    mouse_left: f32,
    mouse_w: f32,
    mouse_h: f32,
    studio_overlay: Option<StudioOverlayState>,
) -> impl IntoElement {
    canvas(
        move |_bounds, _, _| (hotspots, labels, highlight, studio_overlay),
        move |bounds, payload, window, app| {
            let (hotspots, labels, highlight, studio_overlay) = payload;
            let pal = theme::palette(app);
            paint_leader_lines(
                bounds,
                LeaderGeometry {
                    mouse_origin: gpui::point(px(mouse_left), px(0.)),
                    mouse_w,
                    card_edge_inset: CARD_EDGE_INSET,
                },
                &hotspots,
                &labels,
                highlight,
                pal,
                window,
            );
            if let Some(overlay) = studio_overlay {
                paint_studio_overlays(
                    bounds,
                    gpui::point(px(mouse_left), px(0.)),
                    mouse_w,
                    mouse_h,
                    &overlay,
                    pal,
                    window,
                );
            }
        },
    )
    .size_full()
}

fn breathing_art(
    asset: Option<&ResolvedAsset>,
    mouse_left: f32,
    mouse_w: f32,
    mouse_h: f32,
    glow: Option<(Arc<GlowGeometry>, Hsla)>,
) -> impl IntoElement {
    let device_art: AnyElement = match asset {
        Some(a) => {
            let side_w = side_view_width(a, mouse_h);
            let main_w = (mouse_w - side_w).max(1.);
            h_flex()
                .when_some(a.side_view.as_ref(), |this, side| {
                    this.child(crate::services::assets::ScaledImage::exact(
                        side.image_path.clone(),
                        side_w,
                        mouse_h,
                    ))
                })
                .child(crate::services::assets::ScaledImage::exact(
                    a.image_path.clone(),
                    main_w,
                    mouse_h,
                ))
                .into_any_element()
        }
        None => Silhouette {
            w: mouse_w,
            h: mouse_h,
        }
        .into_any_element(),
    };
    div()
        .absolute()
        .left(px(mouse_left))
        .top(px(0.))
        .w(px(mouse_w))
        .h(px(mouse_h))
        // Paint the keyboard's RGB *behind* the render so the opaque keys occlude
        // it and the colour only reads through the inter-key gaps - light from
        // behind, not specks on top. Same effect as the home gallery, scaled to
        // this render with no pre-baked PNG (#272).
        .when_some(glow, |this, (geom, color)| {
            this.child(glow_canvas(geom, color))
        })
        .child(device_art)
}

/// The model's place in the canvas, and the size of the cards beside it.
#[derive(Clone, Copy)]
struct ModelRect {
    left: f32,
    width: f32,
    height: f32,
    card: CardSize,
}

fn hotspots_layer(
    hotspots: &[(Hotspot, SharedString)],
    model: ModelRect,
    hovered: Option<MouseControlId>,
    active: Option<MouseControlId>,
    selected: Option<MouseControlId>,
    studio_mode: bool,
    view: &Entity<MouseModelView>,
) -> impl IntoElement {
    div()
        .absolute()
        .left(px(model.left))
        .top(px(0.))
        .w(px(model.width))
        .h(px(model.height))
        .children(
            hotspots
                .iter()
                .enumerate()
                .map(|(idx, (hotspot, tooltip))| {
                    hotspot_control(
                        idx,
                        *hotspot,
                        tooltip.clone(),
                        hovered,
                        active,
                        selected == Some(hotspot.id),
                        studio_mode,
                        view,
                    )
                }),
        )
}

/// Shape-based silhouette used when no asset is cached for the device.
///
/// Its `rounded_*` values are illustration proportions - the body shell and the
/// two drawn side buttons - not UI chrome, so they stay fixed rather than
/// tracking the `Palette` radius tokens the way real cards and controls do.
#[derive(IntoElement)]
struct Silhouette {
    w: f32,
    h: f32,
}

impl RenderOnce for Silhouette {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self { w, h } = self;
        let pal = theme::palette(cx);
        let detail_fill = if pal.is_high_contrast {
            pal.border
        } else {
            pal.text_muted.opacity(0.45)
        };
        div()
            .absolute()
            .inset_0()
            .w(px(w))
            .h(px(h))
            .rounded_3xl()
            .border_1()
            .border_color(pal.text_muted)
            .bg(pal.muted)
            .child(
                div()
                    .absolute()
                    .left(px(w / 2. - 14.))
                    .top(px(90.))
                    .w(px(28.))
                    .h(px(110.))
                    .rounded_md()
                    .bg(detail_fill),
            )
            .child(
                div()
                    .absolute()
                    .left(px(w / 2.))
                    .top(px(20.))
                    .w(px(1.))
                    .h(px(240.))
                    .bg(pal.border),
            )
            .child(
                div()
                    .absolute()
                    .left(px(8.))
                    .top(px(210.))
                    .w(px(34.))
                    .h(px(150.))
                    .rounded_md()
                    .bg(detail_fill),
            )
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "positions one mouse hotspot dot with its tooltip and interaction state"
)]
fn hotspot_control(
    idx: usize,
    hotspot: Hotspot,
    tooltip: SharedString,
    hovered: Option<MouseControlId>,
    active: Option<MouseControlId>,
    selected: bool,
    studio_mode: bool,
    view: &Entity<MouseModelView>,
) -> gpui::Div {
    let view = view.clone();
    let trigger = HotspotTrigger {
        id: ("hotspot-trigger", idx).into(),
        hotspot,
        tooltip,
        hovered: hovered == Some(hotspot.id) || active == Some(hotspot.id),
        view,
        selected,
        studio_mode,
    };
    div()
        .absolute()
        .left(px(hotspot.x))
        .top(px(hotspot.y))
        .w(px(hotspot.w))
        .h(px(hotspot.h))
        .child(trigger)
}

#[derive(IntoElement)]
struct HotspotTrigger {
    id: ElementId,
    hotspot: Hotspot,
    tooltip: SharedString,
    hovered: bool,
    view: Entity<MouseModelView>,
    selected: bool,
    studio_mode: bool,
}

impl RenderOnce for HotspotTrigger {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let pal = theme::palette(cx);
        let highlighted = self.hovered || self.selected;
        let selected = self.selected;
        let studio_mode = self.studio_mode;
        let tooltip = self.tooltip;
        let view = self.view;
        let click_view = view.clone();
        let drag_view = view.clone();
        let reset_view = view.clone();
        let hotspot = self.hotspot;
        let btn = hotspot.id;

        BaseButton::new(self.id)
            .selected(selected)
            .accessibility_label(tr!(
                "actions.bind_control",
                name => tr!(btn.translation_key())
            ))
            .aria_selected(selected)
            .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
            .cursor_pointer()
            .flex()
            .items_center()
            .justify_center()
            .w(px(hotspot.w))
            .h(px(hotspot.h))
            .child(
                div()
                    .w(px(if studio_mode {
                        HOTSPOT_DOT + 2.
                    } else {
                        HOTSPOT_DOT
                    }))
                    .h(px(if studio_mode {
                        HOTSPOT_DOT + 2.
                    } else {
                        HOTSPOT_DOT
                    }))
                    .rounded_full()
                    .border_1()
                    .border_color(if highlighted || studio_mode {
                        pal.accent
                    } else {
                        pal.text_primary
                    })
                    .bg(if highlighted { pal.accent } else { pal.panel }),
            )
            .focus_visible(move |style| style.rounded_full().focus_ring(pal))
            .when(studio_mode, |el| {
                el.on_mouse_down(GpuiMouseButton::Left, move |_, _, cx| {
                    if drag_view.read(cx).is_studio_place_armed() {
                        return;
                    }
                    cx.stop_propagation();
                    drag_view.update(cx, |this, cx| {
                        this.start_studio_anchor_drag(btn, cx);
                    });
                })
                .on_mouse_down(GpuiMouseButton::Right, move |_, _, cx| {
                    if reset_view.read(cx).is_studio_place_armed() {
                        return;
                    }
                    cx.stop_propagation();
                    reset_view.update(cx, |this, cx| {
                        this.reset_studio_control(btn, cx);
                    });
                })
            })
            .on_click(move |_event, _window, cx| {
                if !studio_mode {
                    click_view.update(cx, |this, cx| {
                        this.select(btn);
                        cx.notify();
                    });
                }
            })
            .on_hover(move |hovered, _window, cx| {
                set_control_hovered(&view, btn, *hovered, cx);
            })
    }
}

#[cfg(test)]
mod tests;
