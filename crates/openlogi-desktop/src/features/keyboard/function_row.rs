//! The keyboard key remapper view - the Keys tab workspace.
//!
//! Full-bleed Windows 11 Fluent 2 master-detail workspace matching
//! [`crate::features::mouse::view::MouseModelView`]: a responsive keyboard
//! stage with semantic key badges, keycap hotspots, and a live key readout bar
//! on the left, paired with a full-height docked right-hand Fluent 2 inspector
//! rail on the right. With no key selected, the docked rail lists every
//! programmable key with its icon, full localized name, and current binding;
//! selecting a key transitions the docked rail in place to that key's
//! searchable, strictly clipped action catalog or Power User inline editor so
//! the keyboard stage never shifts under the pointer.
//!
//! Which keys appear is the asset's call (see [`key_points::key_surface`]): a
//! depot with control markers shows the keyboard's own HID++ controls on the
//! photo, each bound per device through [`AppState::commit_binding`] and
//! diverted by the agent while bound; a keypad whose depot marks its keys,
//! or whose render is the stock one OpenLogi measured, has its keys drawn on
//! the device render itself, the way Options+ shows it; any other keypad
//! shows its own keycaps drawn from the device model beside the render, bound
//! the same per-device way; any other markerless device shows the OS-hook F-row,
//! bound globally through [`AppState::commit_keyboard_binding`]. The panel
//! lists the same action catalog the mouse picker uses, plus a Power User
//! section.

#![expect(
    clippy::needless_pass_by_value,
    reason = "GPUI builders take owned Copy palette values"
)]

use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    AnyElement, App, AppContext as _, Bounds, Context, Entity, FocusHandle, FontWeight, Hsla,
    InteractiveElement, IntoElement, KeyDownEvent, MouseButton as GpuiMouseButton, ParentElement,
    PathBuilder, Pixels, Point, Refineable as _, Render, RenderOnce, Role, ScrollHandle,
    SharedString, Size, StatefulInteractiveElement as _, Styled, Subscription, TextStyle, Window,
    canvas, div, linear_color_stop, linear_gradient, point, prelude::FluentBuilder as _, px, rems,
    size, svg,
};
use gpui_kit::base::ElementExt as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{
    Disableable as _, Icon, IconName, Selectable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{InputEvent, InputState},
    scroll::ScrollableElement as _,
    v_flex,
};
use openlogi_core::binding::{
    Action, ActionRingIcon, Binding, ButtonId, Cid, ClickCount, GKeyProfile, KeypadPage,
    LONG_PRESS_PRESET_THRESHOLDS_MS, MAX_LONG_PRESS_THRESHOLD_MS, MIN_LONG_PRESS_THRESHOLD_MS,
    MouseButton, WarningTier, WorkflowStep, warning_tier_for_button,
};
use openlogi_core::config::{DisableKey, GamingKeyMode};

use super::editors::{
    HoldModifierDraft, HoldModifierFlag, KeyboardModifiedClickDraft, KeyboardShortcutMode,
    PowerUserKind, text_editor_placeholder, text_editor_seed, workflow_editor_seed,
};
use crate::app::{glow_canvas, keyboard_glow, keys_tab_edits_app_profiles};
use crate::features::binding_editor::{
    ActionOffer, OpenTargetModeSet, OpenTargetState, PickFn, Recording, RecordsShortcut,
    ShortcutRecorder, action_icon_path, action_rows_with, editor_fill_scroll_list, editor_section,
};
use crate::features::mouse::geometry::asset_dimensions_for_png;
use crate::features::profiles::{profile_canvas_status, profile_name};
use crate::features::workflow_editor::{
    WorkflowDraft, WorkflowStepKind, move_step_down, move_step_up, remove_step, upsert_step,
};
use crate::services::assets::{GlowGeometry, ResolvedAsset, read_image_dimensions_pub};
use crate::services::custom_hardware::{
    self, CustomHardwareLayout, CustomImageSlot, CustomKeyBand, HardwareScope, encode_key_target,
};
use crate::state::{
    AppState, BindingLayer, DeviceKey, DeviceRecord, GamingKeys, Load, StateEvent, StateEvents,
};
use crate::ui::action::localized_action_label;
use crate::ui::components::{MenuRow, Pill, Toggle, control_button, control_input};
use crate::ui::layout_studio::{StudioOverlayState, paint_studio_overlays, snap_anchor_point};
use crate::ui::theme::{
    self, DETAIL_RAIL_W, NAV_RAIL_W, Palette, PressableStyle as _, Typography as _,
};
use gpui::{Animation, AnimationExt, ease_out_quint};
use openlogi_core::hid::{KeypadDescriptor, PhysicalKeyboardLayout};

mod callout_layout;
mod gaming;
mod key_points;
mod keypad;
mod studio;

use callout_layout::{
    CalloutLayout, CardRect, bottom_band_height_with_overrides, callout_layout_with_overrides,
    side_bands_width_with_overrides,
};
use gaming::gaming_bar;
pub(crate) use key_points::KeyTarget;
#[cfg(test)]
use key_points::{EVEN_SPACING_END, EVEN_SPACING_START, key_x_fractions};
use key_points::{
    KeyPlacement, KeySlotLayout, KeySurface, StoredAs, apply_custom_keyboard_layout, key_surface,
    key_surface_with_extended, keypad_canvas, shows_g_keys,
};
use keypad::{KeypadPane, KeypadPhotoPane, LastPage, keypad_page_bar, keypad_photo_render_size};
use studio::{
    KeyStudioDrag, KeyStudioGeometry, KeyStudioState, callout_overrides_for_slots,
    infer_band_from_card, keyboard_elbow_handles_layer, keys_studio_inspector, keys_studio_toolbar,
    spawn_image_picker, trigger_custom_hardware_reload,
};

/// Narrowest width of the docked Fluent 2 inspector rail beside the device:
/// matches the mouse Buttons inspector (`328 px`) with room for key icons and
/// localized binding labels.
const PANEL_W: f32 = 336.;
/// Widest the inspector column grows for verbose translations; past this a
/// long key name wraps onto a second or third line instead.
const PANEL_MAX_W: f32 = 456.;
/// Minimum workspace width that keeps the docked inspector beside the keyboard
/// stage; below this (for example in the 720 px minimum window) the workspace
/// splits cleanly top-over-bottom with a `1 px` horizontal divider.
const STACKED_WORKSPACE_MAX_W: f32 = 640.;
/// Minimum width reserved for the left keyboard stage before the inspector rail
/// yields its optional extra translation width back toward [`PANEL_W`].
const STAGE_COMFORT_MIN_W: f32 = 360.;
/// Baseline height for standalone overview tests.
#[cfg(test)]
const INSPECTOR_H: f32 = 540.;
/// Height of the fade over the overview's cut-off bottom edge, matching the
/// Actions Ring library treatment.
const OVERVIEW_FADE_H: f32 = 24.;
/// An overview row's leading key icon and trailing binding icon, plus gaps, in rems.
const OVERVIEW_ICON: f32 = 0.875;
const OVERVIEW_ICON_GAP: f32 = 0.375;
/// Horizontal chrome around an overview row's key name and binding, in rems:
/// scroll list `px_1p5` (`2 * 0.375`), `MenuRow` `px_2` (`2 * 0.5`), `MenuRow`
/// `gap_2` (`0.5`), plus both the leading key icon and trailing binding icon.
const OVERVIEW_ROW_CHROME: f32 =
    2. * 0.375 + 2. * 0.5 + 0.5 + 2. * (OVERVIEW_ICON + OVERVIEW_ICON_GAP);
/// Extra pixel allowance for rail border and whole-pixel text snapping.
const OVERVIEW_ROW_PX: f32 = 6.;
/// How long the selected key's panel takes to fade in inside the docked rail.
const PANEL_ENTER: std::time::Duration = std::time::Duration::from_millis(140);
/// Subtle slide distance inside the docked rail on selection entry.
const PANEL_ENTER_SHIFT: f32 = 8.;
/// Baseline keyboard render width used by unit tests and fallback placeholder.
const KEYBOARD_W: f32 = 700.;
/// Responsive upper bound for the keyboard render on large / 4K / ultrawide
/// displays: scales up cleanly to fill fullscreen stages without upscaling past
/// typical 1872 px depot assets.
const KEYBOARD_STAGE_MAX_W: f32 = 1320.;
/// Minimum keyboard render width inside a compact stage.
const KEYBOARD_MIN_IMG_W: f32 = 240.;
/// Horizontal & vertical stage padding around the keyboard hero (`20 px` each side).
const STAGE_INNER_PAD: f32 = 40.;
/// Height reserved below the keyboard render for the live Fluent 2 key readout bar.
const KEY_READOUT_RESERVE: f32 = 48.;
/// Render size when no asset resolved: the placeholder box.
const FALLBACK_KEYBOARD_SIZE: (f32, f32) = (KEYBOARD_W, 220.);
/// Space above the keyboard reserved for function-key callout badges.
const CALLOUT_BAND_H: f32 = 84.;
/// Vertical chrome estimate before the first frame measures `canvas_room`.
const KEYS_VERTICAL_RESERVE: f32 = 224.;
/// Horizontal chrome estimate before the first frame measures `workspace_room`:
/// both navigation rails (`NAV_RAIL_W + DETAIL_RAIL_W`).
const KEYS_HORIZONTAL_RESERVE: f32 = NAV_RAIL_W + DETAIL_RAIL_W;
/// Floor on the render height so a tiny window still shows a usable model.
const KEYBOARD_MIN_IMG_H: f32 = 160.;
/// Height and icon size of each Fluent 2 callout badge above/beside the board.
const KEY_CALLOUT_H: f32 = 28.;
const KEY_CALLOUT_ICON: f32 = 14.;
const KEY_CALLOUT_TOP_UPPER: f32 = 2.;
const KEY_CALLOUT_TOP_LOWER: f32 = KEY_CALLOUT_TOP_UPPER + KEY_CALLOUT_H + 8.;
const KEY_TARGET_W: f32 = 30.;
const KEY_TARGET_H: f32 = 30.;
const KEY_HOTSPOT_DOT: f32 = 12.;
const KEY_BOUND_DOT: f32 = 6.;
/// The glyph for a key on its own function, as the panel's Native function
/// row shows it.
const NATIVE_FUNCTION_ICON: &str = "action-icons/keyboard.svg";

/// Plain-string Power User editors that commit directly without input rejection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TextEditorKind {
    TypeText,
    RunAppleScript,
    RunShellCommand,
}

impl TextEditorKind {
    #[must_use]
    pub const fn power_user_kind(self) -> PowerUserKind {
        match self {
            Self::TypeText => PowerUserKind::TypeText,
            Self::RunAppleScript => PowerUserKind::RunAppleScript,
            Self::RunShellCommand => PowerUserKind::RunShellCommand,
        }
    }
}

/// Which key and edit context an open Power User draft belongs to, so saving
/// after the key, page, G-profile, device, or app profile moves is refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EditorTarget {
    pub key_idx: usize,
    pub key_target: Option<KeyTarget>,
    scope: EditScope,
    page: KeypadPage,
    g_profile: GKeyProfile,
}

/// Which half of a `Tap & long press` binding is currently selected in the
/// inspector's action catalog.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum LongPressArm {
    #[default]
    Short,
    Long,
}

/// Single explicit lifecycle enum for the inspector's Power User editor so
/// drafts, text inputs, workflow steps, and validation errors never span
/// independent fields.
#[derive(Default)]
pub(crate) enum EditorState {
    #[default]
    Closed,
    CustomShortcut {
        target: EditorTarget,
        input: Option<Entity<InputState>>,
        mode: KeyboardShortcutMode,
        mode_seeded: bool,
        invalid: bool,
    },
    HoldModifier {
        target: EditorTarget,
        draft: HoldModifierDraft,
        seeded: bool,
        invalid: bool,
    },
    ModifiedClick {
        target: EditorTarget,
        draft: KeyboardModifiedClickDraft,
        seeded: bool,
        invalid: bool,
    },
    Text {
        target: EditorTarget,
        kind: TextEditorKind,
        input: Option<Entity<InputState>>,
    },
    Application {
        target: EditorTarget,
        input: Option<Entity<InputState>>,
        open_target: Option<Entity<OpenTargetState>>,
        invalid: bool,
    },
    Workflow {
        target: EditorTarget,
        steps: Vec<WorkflowStep>,
        seeded: bool,
        draft: WorkflowDraft,
        input: Option<Entity<InputState>>,
        open_target: Option<Entity<OpenTargetState>>,
    },
}

pub(crate) enum EditorTransition<'a> {
    Close,
    Open {
        kind: PowerUserKind,
        key_target: Option<KeyTarget>,
    },
    SyncSlot {
        key_idx: usize,
        key_target: KeyTarget,
        current_action: Option<&'a Action>,
    },
    AttachInput(Entity<InputState>),
    AttachOpenTarget(Entity<OpenTargetState>),
    MarkInvalid,
    ClearInvalid,
    #[cfg(test)]
    PushWorkflowStep(WorkflowStep),
    RemoveWorkflowStep(usize),
    CommitText {
        expected_target: &'a KeyTarget,
        raw_text: String,
    },
    CommitHoldModifier {
        expected_target: &'a KeyTarget,
    },
    CommitModifiedClick {
        expected_target: &'a KeyTarget,
    },
    CommitApplication {
        expected_target: &'a KeyTarget,
        picked: Action,
    },
    CommitWorkflow {
        expected_target: &'a KeyTarget,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum EditorOutcome {
    Applied,
    InvalidInput,
    Refused,
    Commit { target: KeyTarget, action: Action },
}

/// The function-row remapper view.
pub struct FunctionRowView {
    /// The single selected key index (0 = Esc), or `None` when nothing is
    /// selected (no panel shown).
    selected_key: Option<usize>,
    /// The hovered function-row key index, shared by callout bubbles, key hit
    /// zones, and leader lines.
    hovered_key: Option<usize>,
    /// Unified Power User editor state mutated solely through [`Self::transition_editor`].
    editor: EditorState,
    /// Which arm (`Short` or `Long`) of a `Tap & long press` binding is being
    /// edited in the selected key's inspector.
    long_press_arm: LongPressArm,
    /// The keypad binding page the grid keys are being edited on - this
    /// editor's own choice, independent of the page the keypad is showing.
    keypad_page: KeypadPage,
    /// The M profile whose G-key bindings are being edited - this editor's
    /// own choice, independent of the profile the keyboard is on.
    g_profile: GKeyProfile,
    /// Whether the selected key is an M1-M3 card in profile mode, as of the
    /// last render: such a card makes its profile the edited one.
    selected_profile_card: bool,
    /// The gaming-key mode of the last render. A mode change reorders the
    /// G-series keys (nine-button mode adds MR before G1-G5), so the selected
    /// index and any open draft would land on another key.
    gaming_mode: GamingKeyMode,
    /// The device and app profile being edited: another device starts back
    /// on page 1 and profile M1, and either change drops the open editor.
    edit_scope: EditScope,
    /// Search filter inside the selected key's docked action catalog, created
    /// lazily on first render when a `Window` is available.
    action_search: Option<Entity<InputState>>,
    /// Reset flag set when selection changes so the next render clears any
    /// previous key's search query.
    clear_search_pending: bool,
    /// Custom millisecond threshold input for `Tap & long press`, created
    /// lazily on first render when a `Window` is available.
    long_press_ms_input: Option<Entity<InputState>>,
    clear_lp_ms_pending: bool,
    active_lp_button: std::cell::Cell<Option<ButtonId>>,
    /// Active one-shot shortcut recorder for the Custom Shortcut editor.
    shortcut_recorder: Option<ShortcutRecorder>,
    shortcut_record_focus: FocusHandle,
    /// Measured outer bounds of the Keys workspace and inner bounds of the
    /// left device canvas stage from the previous frame.
    workspace_room: Option<Size<Pixels>>,
    canvas_room: Option<Size<Pixels>>,
    overview_scroll: ScrollHandle,
    /// Focus handle for keyboard shortcuts (Arrow nudge, Ctrl+Z/Y) in Studio mode.
    focus_handle: FocusHandle,
    /// Active Visual Hardware Layout Studio session when editing this keyboard.
    studio: Option<KeyStudioState>,
    _state_obs: Subscription,
}

/// Which device's bindings, in which app profile, the view edits - beside
/// the key and the page, what a draft was started for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct EditScope {
    device: Option<DeviceKey>,
    /// The open app profile, `None` for the device's global one.
    profile: Option<String>,
}

impl FunctionRowView {
    /// Create the view.
    pub fn new(cx: &mut Context<Self>) -> Self {
        let state_obs = AppState::repaint_on(cx, |event| {
            matches!(
                event,
                StateEvent::ForegroundChanged
                    | StateEvent::BindingsChanged(_)
                    | StateEvent::LightingChanged(_)
                    | StateEvent::DisableKeysChanged(_)
                    | StateEvent::DeviceConfigChanged(_)
                    | StateEvent::SettingsChanged
            )
        });
        Self {
            selected_key: None,
            hovered_key: None,
            editor: EditorState::Closed,
            long_press_arm: LongPressArm::Short,
            keypad_page: KeypadPage::FIRST,
            g_profile: GKeyProfile::M1,
            selected_profile_card: false,
            gaming_mode: GamingKeyMode::default(),
            edit_scope: EditScope::default(),
            action_search: None,
            clear_search_pending: false,
            long_press_ms_input: None,
            clear_lp_ms_pending: false,
            active_lp_button: std::cell::Cell::new(None),
            shortcut_recorder: None,
            shortcut_record_focus: cx.focus_handle(),
            workspace_room: None,
            canvas_room: None,
            overview_scroll: ScrollHandle::new(),
            focus_handle: cx.focus_handle(),
            studio: None,
            _state_obs: state_obs,
        }
    }

    /// Select a key (or deselect with `None`), opening/closing the panel.
    pub(crate) fn select_key(&mut self, idx: Option<usize>, cx: &mut Context<Self>) {
        // Changing selection also drops any open editor + its drafts and resets
        // the action catalog search filter for the newly selected key.
        if self.selected_key != idx {
            self.drop_editor();
            self.long_press_arm = LongPressArm::Short;
            self.clear_search_pending = true;
            self.clear_lp_ms_pending = true;
            self.active_lp_button.set(None);
        }
        self.selected_key = idx;
        cx.notify();
    }

    pub(crate) fn set_long_press_arm(&mut self, arm: LongPressArm, cx: &mut Context<Self>) {
        if self.long_press_arm != arm {
            self.long_press_arm = arm;
            self.drop_editor();
            cx.notify();
        }
    }

    pub(crate) fn set_shortcut_mode(&mut self, mode: KeyboardShortcutMode, cx: &mut Context<Self>) {
        if let EditorState::CustomShortcut {
            mode: current,
            mode_seeded,
            ..
        } = &mut self.editor
        {
            *current = mode;
            *mode_seeded = true;
            cx.notify();
        }
    }

    pub(crate) fn toggle_hold_modifier(&mut self, flag: HoldModifierFlag, cx: &mut Context<Self>) {
        if let EditorState::HoldModifier {
            draft,
            seeded,
            invalid,
            ..
        } = &mut self.editor
        {
            draft.toggle(flag);
            *seeded = true;
            *invalid = false;
            cx.notify();
        }
    }

    pub(crate) fn toggle_modified_click_flag(
        &mut self,
        flag: HoldModifierFlag,
        cx: &mut Context<Self>,
    ) {
        if let EditorState::ModifiedClick {
            draft,
            seeded,
            invalid,
            ..
        } = &mut self.editor
        {
            draft.toggle_modifier(flag);
            *seeded = true;
            *invalid = false;
            cx.notify();
        }
    }

    pub(crate) fn set_modified_click_button(
        &mut self,
        button: MouseButton,
        cx: &mut Context<Self>,
    ) {
        if let EditorState::ModifiedClick {
            draft,
            seeded,
            invalid,
            ..
        } = &mut self.editor
        {
            draft.button = button;
            *seeded = true;
            *invalid = false;
            cx.notify();
        }
    }

    pub(crate) fn set_modified_click_count(&mut self, count: ClickCount, cx: &mut Context<Self>) {
        if let EditorState::ModifiedClick {
            draft,
            seeded,
            invalid,
            ..
        } = &mut self.editor
        {
            draft.count = count;
            *seeded = true;
            *invalid = false;
            cx.notify();
        }
    }

    /// Close the open editor and discard its drafts. Every change of the key
    /// being edited - another key, page, device, or app profile - calls
    /// this, or a draft started for one would save onto the next.
    fn drop_editor(&mut self) {
        self.shortcut_recorder = None;
        let _ = self.transition_editor(EditorTransition::Close);
    }

    pub(crate) fn is_recording_shortcut(&self) -> bool {
        self.shortcut_recorder.is_some()
    }

    pub(crate) fn shortcut_record_focus(&self) -> FocusHandle {
        self.shortcut_record_focus.clone()
    }

    pub(crate) fn toggle_shortcut_recording(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.shortcut_recorder.is_some() {
            self.shortcut_recorder = None;
        } else {
            self.shortcut_recorder = Some(ShortcutRecorder::start(
                &self.shortcut_record_focus,
                window,
                cx,
            ));
        }
        cx.notify();
    }

    fn ensure_action_search(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        let search = if let Some(existing) = &self.action_search {
            crate::ui::components::localize_placeholder(
                existing,
                tr!("actions.search_actions"),
                window,
                cx,
            );
            existing.clone()
        } else {
            let input =
                cx.new(|cx| InputState::new(window, cx).placeholder(tr!("actions.search_actions")));
            cx.subscribe(&input, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            })
            .detach();
            self.action_search = Some(input.clone());
            input
        };
        if self.clear_search_pending {
            self.clear_search_pending = false;
            if !search.read(cx).value().is_empty() {
                search.update(cx, |state, cx| state.set_value("", window, cx));
            }
        }
        search
    }

    fn ensure_long_press_ms_input(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        let input = if let Some(existing) = &self.long_press_ms_input {
            crate::ui::components::localize_placeholder(
                existing,
                tr!("actions.hold_duration_custom_placeholder"),
                window,
                cx,
            );
            existing.clone()
        } else {
            let created = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(tr!("actions.hold_duration_custom_placeholder"))
            });
            cx.subscribe_in(
                &created,
                window,
                |this, input, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::PressEnter { .. }) {
                        this.apply_custom_long_press_ms(input, window, cx);
                    }
                },
            )
            .detach();
            self.long_press_ms_input = Some(created.clone());
            created
        };
        if self.clear_lp_ms_pending {
            self.clear_lp_ms_pending = false;
            if !input.read(cx).value().is_empty() {
                input.update(cx, |state, cx| state.set_value("", window, cx));
            }
        }
        input
    }

    fn apply_custom_long_press_ms(
        &self,
        input: &Entity<InputState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ms) = parse_hold_duration_ms(&input.read(cx).value()) else {
            return;
        };
        let Some(button) = self.active_lp_button.get() else {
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

    /// Edit the grid keys on `page`, dropping any open editor when it moves.
    fn move_keypad_page(&mut self, page: KeypadPage) {
        if self.keypad_page != page {
            self.keypad_page = page;
            self.drop_editor();
        }
    }

    /// Toggle a key selection from a click on either its callout or key hit
    /// target.
    pub(crate) fn click_key(&mut self, idx: usize, cx: &mut Context<Self>) {
        self.select_key(next_selection_after_click(self.selected_key, idx), cx);
    }

    pub(crate) fn set_hovered_key(&mut self, idx: Option<usize>, cx: &mut Context<Self>) {
        if self.hovered_key != idx {
            self.hovered_key = idx;
            cx.notify();
        }
    }

    /// Update hovered key ownership safely when adjacent rows or hit targets
    /// transition in the same mouse-move dispatch (leaving an older row must
    /// never clear a newer row's hover).
    pub(crate) fn update_key_hover(&mut self, idx: usize, hovered: bool, cx: &mut Context<Self>) {
        if hovered {
            self.set_hovered_key(Some(idx), cx);
        } else if self.hovered_key == Some(idx) {
            self.set_hovered_key(None, cx);
        }
    }

    fn set_workspace_room(&mut self, room: Size<Pixels>, cx: &mut Context<Self>) {
        if self.workspace_room.is_none_or(|old| {
            (f32::from(old.width) - f32::from(room.width)).abs() > 0.5
                || (f32::from(old.height) - f32::from(room.height)).abs() > 0.5
        }) {
            self.workspace_room = Some(room);
            cx.notify();
        }
    }

    fn set_canvas_room(&mut self, room: Size<Pixels>, cx: &mut Context<Self>) {
        if self.canvas_room.is_none_or(|old| {
            (f32::from(old.width) - f32::from(room.width)).abs() > 0.5
                || (f32::from(old.height) - f32::from(room.height)).abs() > 0.5
        }) {
            self.canvas_room = Some(room);
            cx.notify();
        }
    }

    /// Build the docked Fluent 2 inspector content: either the full key
    /// overview list or the selected key's searchable config / Power User panel.
    #[expect(
        clippy::too_many_arguments,
        reason = "inspector threads selection, slots, extended toggle, palette, and GPUI context"
    )]
    fn inspector(
        &self,
        selected: Option<usize>,
        slots: &[KeySlot],
        global_f_row: bool,
        extended_toggle: Option<bool>,
        view: &Entity<Self>,
        pal: &Palette,
        cx: &mut Context<Self>,
    ) -> Inspector {
        if let Some(selected) = selected {
            Inspector::Panel(self.config_panel(selected, slots, view, cx))
        } else {
            let reset_all = AppState::try_read(cx)
                .filter(|state| state.has_custom_bindings_in_current_scope(global_f_row))
                .map(|state| (global_f_row, !global_f_row && state.editing_app().is_some()));
            Inspector::Overview(key_overview(
                slots,
                self.hovered_key,
                &self.overview_scroll,
                None,
                reset_all,
                extended_toggle,
                view,
                pal,
                cx,
            ))
        }
    }

    /// Follow the selected device and the open app profile - dropping a
    /// draft started for another, and starting a new device on page 1 - keep
    /// the edited page on the device's pages (clamped when pages were
    /// removed), and answer the device's last page and whether removing it
    /// would drop bindings (so removal asks).
    fn sync_edit_scope(&mut self, state: Option<&AppState>) -> LastPage {
        let scope = EditScope {
            device: state
                .and_then(AppState::current_record)
                .map(DeviceRecord::device_key),
            profile: state.and_then(AppState::editing_app).map(str::to_owned),
        };
        if self.edit_scope != scope {
            if self.edit_scope.device != scope.device {
                self.move_keypad_page(KeypadPage::FIRST);
                self.g_profile = GKeyProfile::M1;
                self.studio = None;
            }
            self.hovered_key = None;
            self.drop_editor();
            self.edit_scope = scope;
        }
        let last = state.map_or(KeypadPage::FIRST, AppState::current_keypad_pages);
        self.move_keypad_page(self.keypad_page.min(last));
        // Every profile's keys, not just the open one's: removal drops them all.
        let binds_keys = state.is_some_and(|state| state.current_keypad_page_binds(last));
        LastPage {
            page: last,
            binds_keys,
        }
    }

    /// Edit the grid keys on `page`.
    pub(crate) fn set_keypad_page(&mut self, page: KeypadPage, cx: &mut Context<Self>) {
        if self.keypad_page != page {
            self.move_keypad_page(page);
            cx.notify();
        }
    }

    /// The keys `layouts` places, as this view edits them: on its keypad page
    /// and G-key profile. A selected profile key in profile mode makes its
    /// profile the edited one first.
    fn edited_slots(
        &mut self,
        layouts: Vec<KeySlotLayout>,
        state: Option<&AppState>,
        gaming: Option<GamingKeys>,
    ) -> Vec<KeySlot> {
        let gaming_mode = gaming.map_or_else(GamingKeyMode::default, |gaming| gaming.mode);
        if gaming_mode != self.gaming_mode {
            self.gaming_mode = gaming_mode;
            self.selected_key = None;
            self.drop_editor();
        }
        let card = self
            .selected_key
            .and_then(|idx| layouts.get(idx))
            .and_then(|layout| profile_key(&layout.target, gaming_mode));
        self.selected_profile_card = card.is_some();
        if let Some(profile) = card
            && profile != self.g_profile
        {
            self.g_profile = profile;
            self.drop_editor();
        }
        key_slots_from_layouts(
            layouts,
            state,
            KeyEditScope {
                page: self.keypad_page,
                g_profile: self.g_profile,
                gaming_mode,
            },
        )
    }

    /// The bar over the device: a keypad's binding pages, or a G-series
    /// keyboard's gaming cluster.
    fn device_bar(
        &self,
        keypad: bool,
        last_page: LastPage,
        gaming: Option<GamingKeys>,
        view: &Entity<Self>,
        pal: &Palette,
        cx: &App,
    ) -> Option<AnyElement> {
        if keypad {
            return Some(
                keypad_page_bar(self.keypad_page, last_page, view, pal, cx).into_any_element(),
            );
        }
        gaming.map(|gaming| gaming_bar(gaming, self.g_profile, view, pal, cx).into_any_element())
    }

    /// Edit the G-keys of `profile`, dropping any open editor when it moves.
    /// A selected M1-M3 card is deselected: it names the profile it selects,
    /// and would switch the editor straight back on the next render.
    pub(crate) fn set_g_profile(&mut self, profile: GKeyProfile, cx: &mut Context<Self>) {
        if self.g_profile != profile {
            if self.selected_profile_card {
                self.selected_key = None;
                self.selected_profile_card = false;
            }
            self.g_profile = profile;
            self.drop_editor();
            cx.notify();
        }
    }

    fn target_matches_live_context(&self, target: &EditorTarget) -> bool {
        self.selected_key == Some(target.key_idx)
            && self.edit_scope == target.scope
            && self.keypad_page == target.page
            && self.g_profile == target.g_profile
    }

    /// Single transition owner for all [`EditorState`] writes.
    #[expect(
        clippy::too_many_lines,
        reason = "single exhaustive state-machine dispatcher for keyboard editor transitions"
    )]
    pub(crate) fn transition_editor(&mut self, op: EditorTransition<'_>) -> EditorOutcome {
        match op {
            EditorTransition::Close => {
                self.editor = EditorState::Closed;
                EditorOutcome::Applied
            }
            EditorTransition::Open { kind, key_target } => {
                self.open_editor_transition(kind, key_target)
            }
            EditorTransition::SyncSlot {
                key_idx,
                key_target,
                current_action,
            } => self.sync_editor_slot(key_idx, key_target, current_action),
            EditorTransition::AttachInput(state) => match &mut self.editor {
                EditorState::CustomShortcut { input, .. }
                | EditorState::Text { input, .. }
                | EditorState::Application { input, .. }
                | EditorState::Workflow { input, .. } => {
                    *input = Some(state);
                    EditorOutcome::Applied
                }
                EditorState::Closed
                | EditorState::HoldModifier { .. }
                | EditorState::ModifiedClick { .. } => EditorOutcome::Refused,
            },
            EditorTransition::AttachOpenTarget(state) => match &mut self.editor {
                EditorState::Application { open_target, .. }
                | EditorState::Workflow { open_target, .. } => {
                    *open_target = Some(state);
                    EditorOutcome::Applied
                }
                _ => EditorOutcome::Refused,
            },
            EditorTransition::MarkInvalid => match &mut self.editor {
                EditorState::CustomShortcut { invalid, .. }
                | EditorState::HoldModifier { invalid, .. }
                | EditorState::ModifiedClick { invalid, .. }
                | EditorState::Application { invalid, .. } => {
                    *invalid = true;
                    EditorOutcome::Applied
                }
                EditorState::Closed | EditorState::Text { .. } | EditorState::Workflow { .. } => {
                    EditorOutcome::Refused
                }
            },
            EditorTransition::ClearInvalid => match &mut self.editor {
                EditorState::CustomShortcut { invalid, .. }
                | EditorState::HoldModifier { invalid, .. }
                | EditorState::ModifiedClick { invalid, .. }
                | EditorState::Application { invalid, .. } => {
                    *invalid = false;
                    EditorOutcome::Applied
                }
                EditorState::Workflow { draft, .. } => {
                    draft.invalid = false;
                    EditorOutcome::Applied
                }
                EditorState::Closed | EditorState::Text { .. } => EditorOutcome::Refused,
            },
            #[cfg(test)]
            EditorTransition::PushWorkflowStep(step) => match &mut self.editor {
                EditorState::Workflow { steps, seeded, .. } => {
                    *seeded = true;
                    steps.push(step);
                    EditorOutcome::Applied
                }
                EditorState::Closed
                | EditorState::CustomShortcut { .. }
                | EditorState::HoldModifier { .. }
                | EditorState::ModifiedClick { .. }
                | EditorState::Text { .. }
                | EditorState::Application { .. } => EditorOutcome::Refused,
            },
            EditorTransition::RemoveWorkflowStep(idx) => match &mut self.editor {
                EditorState::Workflow { steps, draft, .. } => {
                    if remove_step(steps, idx, &mut draft.editing_index) {
                        EditorOutcome::Applied
                    } else {
                        EditorOutcome::Refused
                    }
                }
                _ => EditorOutcome::Refused,
            },
            EditorTransition::CommitText {
                expected_target,
                raw_text,
            } => self.commit_editor_text(expected_target, raw_text),
            EditorTransition::CommitHoldModifier { expected_target } => {
                let EditorState::HoldModifier { target, draft, .. } = &self.editor else {
                    return EditorOutcome::Refused;
                };
                let (target, draft) = (target.clone(), *draft);
                if !self.target_matches_live_context(&target)
                    || target.key_target.as_ref() != Some(expected_target)
                {
                    self.editor = EditorState::Closed;
                    return EditorOutcome::Refused;
                }
                if let Some(action) = draft.build() {
                    self.editor = EditorState::Closed;
                    EditorOutcome::Commit {
                        target: expected_target.clone(),
                        action,
                    }
                } else {
                    if let EditorState::HoldModifier { invalid, .. } = &mut self.editor {
                        *invalid = true;
                    }
                    EditorOutcome::InvalidInput
                }
            }
            EditorTransition::CommitModifiedClick { expected_target } => {
                let EditorState::ModifiedClick { target, draft, .. } = &self.editor else {
                    return EditorOutcome::Refused;
                };
                let (target, draft) = (target.clone(), *draft);
                if !self.target_matches_live_context(&target)
                    || target.key_target.as_ref() != Some(expected_target)
                {
                    self.editor = EditorState::Closed;
                    return EditorOutcome::Refused;
                }
                if let Some(action) = draft.build() {
                    self.editor = EditorState::Closed;
                    EditorOutcome::Commit {
                        target: expected_target.clone(),
                        action,
                    }
                } else {
                    if let EditorState::ModifiedClick { invalid, .. } = &mut self.editor {
                        *invalid = true;
                    }
                    EditorOutcome::InvalidInput
                }
            }
            EditorTransition::CommitApplication {
                expected_target,
                picked,
            } => {
                let EditorState::Application { target, .. } = &self.editor else {
                    return EditorOutcome::Refused;
                };
                let target = target.clone();
                self.finish_target_commit(&target, expected_target, picked)
            }
            EditorTransition::CommitWorkflow { expected_target } => {
                let EditorState::Workflow { target, steps, .. } = &self.editor else {
                    return EditorOutcome::Refused;
                };
                let (target, steps) = (target.clone(), steps.clone());
                self.finish_target_commit(&target, expected_target, Action::Workflow(steps))
            }
        }
    }

    fn open_editor_transition(
        &mut self,
        kind: PowerUserKind,
        key_target: Option<KeyTarget>,
    ) -> EditorOutcome {
        let Some(key_idx) = self.selected_key else {
            return EditorOutcome::Refused;
        };
        let target = EditorTarget {
            key_idx,
            key_target,
            scope: self.edit_scope.clone(),
            page: self.keypad_page,
            g_profile: self.g_profile,
        };
        self.editor = match kind {
            PowerUserKind::CustomShortcut => EditorState::CustomShortcut {
                target,
                input: None,
                mode: KeyboardShortcutMode::Tap,
                mode_seeded: false,
                invalid: false,
            },
            PowerUserKind::HoldModifier => EditorState::HoldModifier {
                target,
                draft: HoldModifierDraft::default(),
                seeded: false,
                invalid: false,
            },
            PowerUserKind::ModifiedClick => EditorState::ModifiedClick {
                target,
                draft: KeyboardModifiedClickDraft::default(),
                seeded: false,
                invalid: false,
            },
            PowerUserKind::TypeText => EditorState::Text {
                target,
                kind: TextEditorKind::TypeText,
                input: None,
            },
            PowerUserKind::RunAppleScript => EditorState::Text {
                target,
                kind: TextEditorKind::RunAppleScript,
                input: None,
            },
            PowerUserKind::RunShellCommand => EditorState::Text {
                target,
                kind: TextEditorKind::RunShellCommand,
                input: None,
            },
            PowerUserKind::OpenApplication => EditorState::Application {
                target,
                input: None,
                open_target: None,
                invalid: false,
            },
            PowerUserKind::Workflow => EditorState::Workflow {
                target,
                steps: Vec::new(),
                seeded: false,
                draft: WorkflowDraft::default(),
                input: None,
                open_target: None,
            },
        };
        EditorOutcome::Applied
    }

    fn sync_editor_slot(
        &mut self,
        key_idx: usize,
        key_target: KeyTarget,
        current_action: Option<&Action>,
    ) -> EditorOutcome {
        let valid = match &self.editor {
            EditorState::Closed => return EditorOutcome::Refused,
            EditorState::CustomShortcut { target, .. }
            | EditorState::HoldModifier { target, .. }
            | EditorState::ModifiedClick { target, .. }
            | EditorState::Text { target, .. }
            | EditorState::Application { target, .. }
            | EditorState::Workflow { target, .. } => {
                self.target_matches_live_context(target)
                    && target.key_idx == key_idx
                    && target
                        .key_target
                        .as_ref()
                        .is_none_or(|existing| existing == &key_target)
            }
        };
        if !valid {
            self.editor = EditorState::Closed;
            return EditorOutcome::Refused;
        }
        match &mut self.editor {
            EditorState::CustomShortcut {
                target,
                mode,
                mode_seeded,
                ..
            } => {
                if !*mode_seeded {
                    *mode = if matches!(key_target, KeyTarget::FunctionKey(_)) {
                        KeyboardShortcutMode::Tap
                    } else {
                        KeyboardShortcutMode::from_action(current_action)
                    };
                    *mode_seeded = true;
                }
                target.key_target = Some(key_target);
            }
            EditorState::HoldModifier {
                target,
                draft,
                seeded,
                ..
            } => {
                if !*seeded {
                    *draft = HoldModifierDraft::from_action(current_action);
                    *seeded = true;
                }
                target.key_target = Some(key_target);
            }
            EditorState::ModifiedClick {
                target,
                draft,
                seeded,
                ..
            } => {
                if !*seeded {
                    *draft = KeyboardModifiedClickDraft::from_action(current_action);
                    *seeded = true;
                }
                target.key_target = Some(key_target);
            }
            EditorState::Text { target, .. } | EditorState::Application { target, .. } => {
                target.key_target = Some(key_target);
            }
            EditorState::Workflow {
                target,
                steps,
                seeded,
                ..
            } => {
                target.key_target = Some(key_target);
                if !*seeded {
                    *steps = workflow_editor_seed(current_action);
                    *seeded = true;
                }
            }
            EditorState::Closed => {}
        }
        EditorOutcome::Applied
    }

    fn commit_editor_text(
        &mut self,
        expected_target: &KeyTarget,
        raw_text: String,
    ) -> EditorOutcome {
        match &self.editor {
            EditorState::CustomShortcut { target, mode, .. } => {
                let (target, mode) = (target.clone(), *mode);
                if !self.target_matches_live_context(&target)
                    || target.key_target.as_ref() != Some(expected_target)
                {
                    self.editor = EditorState::Closed;
                    return EditorOutcome::Refused;
                }
                if let Ok(combo) = raw_text.parse::<openlogi_core::binding::KeyCombo>() {
                    let effective_mode = if matches!(expected_target, KeyTarget::FunctionKey(_)) {
                        KeyboardShortcutMode::Tap
                    } else {
                        mode
                    };
                    self.editor = EditorState::Closed;
                    EditorOutcome::Commit {
                        target: expected_target.clone(),
                        action: effective_mode.action(combo),
                    }
                } else {
                    if let EditorState::CustomShortcut { invalid, .. } = &mut self.editor {
                        *invalid = true;
                    }
                    EditorOutcome::InvalidInput
                }
            }
            EditorState::Text { target, kind, .. } => {
                let (target, kind) = (target.clone(), *kind);
                let action = match kind {
                    TextEditorKind::TypeText => Action::TypeText(raw_text),
                    TextEditorKind::RunAppleScript => Action::RunAppleScript(raw_text),
                    TextEditorKind::RunShellCommand => Action::RunShellCommand(raw_text),
                };
                self.finish_target_commit(&target, expected_target, action)
            }
            EditorState::Closed
            | EditorState::HoldModifier { .. }
            | EditorState::ModifiedClick { .. }
            | EditorState::Application { .. }
            | EditorState::Workflow { .. } => EditorOutcome::Refused,
        }
    }

    fn finish_target_commit(
        &mut self,
        target: &EditorTarget,
        expected_target: &KeyTarget,
        action: Action,
    ) -> EditorOutcome {
        if !self.target_matches_live_context(target)
            || target.key_target.as_ref() != Some(expected_target)
        {
            self.editor = EditorState::Closed;
            return EditorOutcome::Refused;
        }
        self.editor = EditorState::Closed;
        EditorOutcome::Commit {
            target: expected_target.clone(),
            action,
        }
    }

    #[cfg(test)]
    pub(crate) fn open_editor(&mut self, kind: PowerUserKind, cx: &mut Context<Self>) {
        if self.transition_editor(EditorTransition::Open {
            kind,
            key_target: None,
        }) == EditorOutcome::Applied
        {
            cx.notify();
        }
    }

    pub(crate) fn open_editor_for_target(
        &mut self,
        kind: PowerUserKind,
        key_target: KeyTarget,
        cx: &mut Context<Self>,
    ) {
        if self.transition_editor(EditorTransition::Open {
            kind,
            key_target: Some(key_target),
        }) == EditorOutcome::Applied
        {
            cx.notify();
        }
    }

    pub(crate) fn close_editor(&mut self, cx: &mut Context<Self>) {
        self.drop_editor();
        cx.notify();
    }

    pub(crate) fn mark_editor_invalid(&mut self, cx: &mut Context<Self>) {
        if self.transition_editor(EditorTransition::MarkInvalid) == EditorOutcome::Applied {
            cx.notify();
        }
    }

    pub(crate) fn clear_editor_invalid(&mut self, cx: &mut Context<Self>) {
        if self.transition_editor(EditorTransition::ClearInvalid) == EditorOutcome::Applied {
            cx.notify();
        }
    }

    #[cfg(test)]
    pub(crate) fn open_target_state(&self) -> Option<Entity<OpenTargetState>> {
        match &self.editor {
            EditorState::Application { open_target, .. }
            | EditorState::Workflow { open_target, .. } => open_target.clone(),
            _ => None,
        }
    }

    #[must_use]
    pub(crate) fn active_editor_kind(&self) -> Option<PowerUserKind> {
        match &self.editor {
            EditorState::Closed => None,
            EditorState::CustomShortcut { .. } => Some(PowerUserKind::CustomShortcut),
            EditorState::HoldModifier { .. } => Some(PowerUserKind::HoldModifier),
            EditorState::ModifiedClick { .. } => Some(PowerUserKind::ModifiedClick),
            EditorState::Text { kind, .. } => Some(kind.power_user_kind()),
            EditorState::Application { .. } => Some(PowerUserKind::OpenApplication),
            EditorState::Workflow { .. } => Some(PowerUserKind::Workflow),
        }
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn is_editor_invalid(&self) -> bool {
        match &self.editor {
            EditorState::CustomShortcut { invalid, .. }
            | EditorState::HoldModifier { invalid, .. }
            | EditorState::ModifiedClick { invalid, .. }
            | EditorState::Application { invalid, .. } => *invalid,
            EditorState::Closed | EditorState::Text { .. } | EditorState::Workflow { .. } => false,
        }
    }

    pub(crate) fn text_state(&self) -> Option<Entity<InputState>> {
        match &self.editor {
            EditorState::CustomShortcut { input, .. }
            | EditorState::Text { input, .. }
            | EditorState::Application { input, .. } => input.clone(),
            EditorState::Closed
            | EditorState::HoldModifier { .. }
            | EditorState::ModifiedClick { .. }
            | EditorState::Workflow { .. } => None,
        }
    }

    pub(crate) fn new_text_state(
        &mut self,
        seed: String,
        placeholder: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        let state = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder(placeholder);
            if !seed.is_empty() {
                s.set_value(seed, window, cx);
            }
            s
        });
        let _ = self.transition_editor(EditorTransition::AttachInput(state.clone()));
        state
    }

    #[cfg(test)]
    pub(crate) fn workflow_draft(&self) -> &[WorkflowStep] {
        match &self.editor {
            EditorState::Workflow { steps, .. } => steps,
            EditorState::Closed
            | EditorState::CustomShortcut { .. }
            | EditorState::HoldModifier { .. }
            | EditorState::ModifiedClick { .. }
            | EditorState::Text { .. }
            | EditorState::Application { .. } => &[],
        }
    }

    #[cfg(test)]
    pub(crate) fn push_workflow_step(&mut self, step: WorkflowStep, cx: &mut Context<Self>) {
        if self.transition_editor(EditorTransition::PushWorkflowStep(step))
            == EditorOutcome::Applied
        {
            cx.notify();
        }
    }

    pub(crate) fn remove_workflow_step(&mut self, idx: usize, cx: &mut Context<Self>) {
        if self.transition_editor(EditorTransition::RemoveWorkflowStep(idx))
            == EditorOutcome::Applied
        {
            cx.notify();
        }
    }

    pub(crate) fn set_workflow_kind(
        &mut self,
        kind: WorkflowStepKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let EditorState::Workflow { draft, input, .. } = &mut self.editor else {
            return;
        };
        draft.kind = kind;
        draft.invalid = false;
        let next_value = if kind == WorkflowStepKind::Delay {
            draft.delay_ms.to_string()
        } else {
            String::new()
        };
        if let Some(input) = input.clone() {
            input.update(cx, |state, cx| {
                state.set_value(next_value, window, cx);
                state.set_placeholder(kind.placeholder(), window, cx);
            });
        }
        cx.notify();
    }

    pub(crate) fn set_workflow_mouse_button(
        &mut self,
        button: MouseButton,
        cx: &mut Context<Self>,
    ) {
        if let EditorState::Workflow { draft, .. } = &mut self.editor {
            draft.mouse_button = button;
            draft.invalid = false;
            cx.notify();
        }
    }

    pub(crate) fn set_workflow_delay(
        &mut self,
        millis: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let EditorState::Workflow { draft, input, .. } = &mut self.editor else {
            return;
        };
        draft.delay_ms = millis;
        draft.invalid = false;
        if let Some(input) = input.clone() {
            input.update(cx, |state, cx| {
                state.set_value(millis.to_string(), window, cx);
            });
        }
        cx.notify();
    }

    pub(crate) fn edit_workflow_step(
        &mut self,
        idx: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let EditorState::Workflow {
            steps,
            draft,
            input,
            open_target,
            ..
        } = &mut self.editor
        else {
            return;
        };
        let Some(step) = steps.get(idx).cloned() else {
            return;
        };
        let seeded = draft.load_step(idx, &step);
        let placeholder = draft.kind.placeholder();
        let is_open_app = draft.kind == WorkflowStepKind::OpenApplication;
        let open_target = open_target.clone();
        if let Some(input) = input.clone() {
            let seed_for_ot = seeded.clone();
            input.update(cx, |state, cx| {
                state.set_value(seeded, window, cx);
                state.set_placeholder(placeholder, window, cx);
            });
            if is_open_app && let Some(ot) = open_target {
                ot.update(cx, |s, cx| s.reset(&seed_for_ot, window, cx));
            }
        }
        cx.notify();
    }

    pub(crate) fn move_workflow_step_up(&mut self, idx: usize, cx: &mut Context<Self>) {
        if let EditorState::Workflow { steps, draft, .. } = &mut self.editor
            && move_step_up(steps, idx, &mut draft.editing_index)
        {
            cx.notify();
        }
    }

    pub(crate) fn move_workflow_step_down(&mut self, idx: usize, cx: &mut Context<Self>) {
        if let EditorState::Workflow { steps, draft, .. } = &mut self.editor
            && move_step_down(steps, idx, &mut draft.editing_index)
        {
            cx.notify();
        }
    }

    pub(crate) fn cancel_workflow_step_edit(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let EditorState::Workflow { draft, input, .. } = &mut self.editor else {
            return;
        };
        draft.clear_edit();
        if let Some(input) = input.clone() {
            input.update(cx, |state, cx| state.set_value("", window, cx));
        }
        cx.notify();
    }

    pub(crate) fn submit_workflow_step(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (raw, open_target_entity, is_open_app) = match &self.editor {
            EditorState::Workflow {
                input,
                open_target,
                draft,
                ..
            } => (
                input
                    .as_ref()
                    .map_or_else(String::new, |s| s.read(cx).value().to_string()),
                open_target.clone(),
                draft.kind == WorkflowStepKind::OpenApplication,
            ),
            _ => return,
        };
        let built_open_target = if is_open_app {
            open_target_entity
                .as_ref()
                .map(|ot| ot.read(cx).build_target(cx).ok().map(WorkflowStep::OpenApplication))
        } else {
            None
        };
        let EditorState::Workflow {
            steps,
            seeded,
            draft,
            input,
            ..
        } = &mut self.editor
        else {
            return;
        };
        let step_opt = match built_open_target {
            Some(result) => result,
            None => draft.build_step(&raw),
        };
        let Some(step) = step_opt else {
            draft.invalid = true;
            cx.notify();
            return;
        };
        *seeded = true;
        draft.invalid = false;
        upsert_step(steps, &mut draft.editing_index, step);
        let reset_text = if draft.kind == WorkflowStepKind::Delay {
            draft.delay_ms.to_string()
        } else {
            String::new()
        };
        if let Some(input) = input.clone() {
            input.update(cx, |state, cx| state.set_value(reset_text, window, cx));
        }
        if is_open_app && let Some(ot) = open_target_entity {
            ot.update(cx, |s, cx| s.reset("", window, cx));
        }
        cx.notify();
    }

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
                    "fallback_keyboard".to_owned(),
                    None,
                    "Keyboard".to_owned(),
                    None,
                    None,
                )
            };
        self.hovered_key = None;
        self.studio = Some(KeyStudioState::open(
            &depot_or_model,
            config_key.as_deref(),
            display_name,
            active_scope.as_deref(),
            active_layout.as_ref(),
        ));
        cx.notify();
    }

    pub(super) fn exit_studio(&mut self, cx: &mut Context<Self>) {
        self.hovered_key = None;
        self.studio = None;
        cx.notify();
    }

    pub(super) fn is_studio_place_armed(&self) -> bool {
        self.studio
            .as_ref()
            .is_some_and(|s| s.place_armed_key_id.is_some())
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
            HardwareScope::Unit(unit_slug.trim_start_matches("unit_").to_owned())
        } else {
            HardwareScope::Model(studio.model_slug.trim_start_matches("depot_").to_owned())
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

    pub(super) fn select_studio_key(&mut self, key_id: String, cx: &mut Context<Self>) {
        if let Some(studio) = &mut self.studio {
            studio.selected_key_id = Some(key_id);
            cx.notify();
        }
    }

    pub(super) fn arm_studio_place(&mut self, key_id: String, cx: &mut Context<Self>) {
        if let Some(studio) = &mut self.studio {
            studio.selected_key_id = Some(key_id.clone());
            studio.place_armed_key_id = if studio.place_armed_key_id.as_deref() == Some(&key_id) {
                None
            } else {
                Some(key_id)
            };
            cx.notify();
        }
    }

    pub(super) fn set_studio_key_placed(
        &mut self,
        key_id: String,
        placed: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(studio) = &mut self.studio {
            studio.push_undo();
            let entry = studio.draft.keyboard_controls.entry(key_id).or_default();
            entry.placed = Some(placed);
            cx.notify();
        }
    }

    pub(super) fn set_studio_key_band(
        &mut self,
        key_id: String,
        band: Option<CustomKeyBand>,
        cx: &mut Context<Self>,
    ) {
        if let Some(studio) = &mut self.studio {
            studio.push_undo();
            let entry = studio.draft.keyboard_controls.entry(key_id).or_default();
            entry.band = band;
            entry.card_offset_frac = None;
            studio.draft.prune_empty();
            cx.notify();
        }
    }

    pub(super) fn set_studio_keep_glow(&mut self, keep: bool, cx: &mut Context<Self>) {
        if let Some(studio) = &mut self.studio {
            studio.push_undo();
            studio.draft.keep_keyboard_glow = keep;
            cx.notify();
        }
    }

    pub(super) fn reset_studio_key(&mut self, key_id: String, cx: &mut Context<Self>) {
        if let Some(studio) = &mut self.studio {
            studio.push_undo();
            studio.draft.keyboard_controls.remove(&key_id);
            cx.notify();
        }
    }

    pub(super) fn reset_studio_elbow(&mut self, key_id: String, cx: &mut Context<Self>) {
        if let Some(studio) = &mut self.studio {
            studio.push_undo();
            if let Some(ov) = studio.draft.keyboard_controls.get_mut(&key_id) {
                ov.elbow_frac = None;
            }
            studio.draft.prune_empty();
            cx.notify();
        }
    }

    pub(super) fn start_studio_anchor_drag(&mut self, key_id: String, cx: &mut Context<Self>) {
        if let Some(studio) = &mut self.studio {
            studio.push_undo();
            studio.selected_key_id = Some(key_id.clone());
            studio.place_armed_key_id = None;
            studio.drag = Some(KeyStudioDrag::Anchor { key_id });
            cx.notify();
        }
    }

    pub(super) fn start_studio_draw_line(
        &mut self,
        key_id: String,
        card_anchor_pane: (f32, f32),
        pos: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        if let Some(studio) = &mut self.studio {
            studio.selected_key_id = Some(key_id.clone());
            studio.place_armed_key_id = None;
            let cursor_pane = studio
                .geometry
                .map_or(card_anchor_pane, |g| g.window_to_pane_px(pos));
            studio.drag = Some(KeyStudioDrag::DrawLine {
                key_id,
                card_anchor_pane,
                cursor_pane,
            });
            cx.notify();
        }
    }

    pub(super) fn start_studio_card_drag(&mut self, key_id: String, cx: &mut Context<Self>) {
        if let Some(studio) = &mut self.studio {
            studio.push_undo();
            studio.selected_key_id = Some(key_id.clone());
            studio.place_armed_key_id = None;
            studio.drag = Some(KeyStudioDrag::Card { key_id });
            cx.notify();
        }
    }

    pub(super) fn start_studio_elbow_drag(
        &mut self,
        key_id: String,
        band: CustomKeyBand,
        start_pane: (f32, f32),
        end_pane: (f32, f32),
        cx: &mut Context<Self>,
    ) {
        if let Some(studio) = &mut self.studio {
            studio.push_undo();
            studio.selected_key_id = Some(key_id.clone());
            studio.drag = Some(KeyStudioDrag::Elbow {
                key_id,
                band,
                start_pane,
                end_pane,
            });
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
        let Some(key_id) = studio.place_armed_key_id.take() else {
            return;
        };
        let Some(geom) = studio.geometry else {
            return;
        };
        let (raw_x, raw_y) = geom.window_to_image_frac(pos);
        let peers = studio.peer_fractions(&key_id);
        let snapped = snap_anchor_point(
            raw_x,
            raw_y,
            &peers,
            geom.img_w,
            geom.img_h,
            studio.snap,
            modifiers.shift,
        );
        studio.push_undo();
        let entry = studio
            .draft
            .keyboard_controls
            .entry(key_id.clone())
            .or_default();
        entry.x_frac = Some(snapped.x_frac);
        entry.y_frac = Some(snapped.y_frac);
        entry.placed = Some(true);
        studio.selected_key_id = Some(key_id);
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
        spawn_image_picker(view, slug, slot, root, cx);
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
            studio.draft.keyboard_controls.clear();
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

    fn record_studio_geometry(
        &mut self,
        pane_bounds: Bounds<Pixels>,
        image_left: f32,
        img_w: f32,
        img_h: f32,
        callout_slots: &[KeySlot],
        layout: &CalloutLayout,
    ) {
        if let Some(studio) = &mut self.studio {
            studio.geometry = Some(KeyStudioGeometry {
                pane_bounds,
                image_left,
                img_w,
                img_h,
            });
            studio.last_points = callout_slots
                .iter()
                .map(|slot| (encode_key_target(&slot.target), slot.x_frac, slot.y_frac))
                .collect();
            studio.last_cards = callout_slots
                .iter()
                .zip(&layout.cards)
                .map(|(slot, card)| {
                    let cx = card.left + card.width * 0.5;
                    let cy = card.top + KEY_CALLOUT_H * 0.5;
                    let band = infer_band_from_card(*card, image_left, img_w, img_h);
                    (encode_key_target(&slot.target), cx, cy, band)
                })
                .collect();
        }
    }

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
        let mut preview = if let Some(existing) = base {
            existing.clone()
        } else {
            let (path, (png_width, png_height)) = stage.clone()?;
            ResolvedAsset {
                depot: studio.model_slug.trim_start_matches("depot_").to_owned(),
                display_name: studio.display_name.clone(),
                kind: Some(openlogi_core::device::DeviceKind::Keyboard),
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
            if !studio.draft.keep_keyboard_glow {
                preview.glow = None;
            }
        }
        preview.custom_layout = Some(Arc::new(studio.draft.clone()));
        Some(preview)
    }
}

impl RecordsShortcut for FunctionRowView {
    fn shortcut_recorded(
        &mut self,
        recording: Recording,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.shortcut_recorder = None;
        match recording {
            Recording::Chord(combo) => {
                if let Some(input) = self.text_state() {
                    input.update(cx, |state, cx| {
                        state.set_value(combo.rendered_label(), window, cx);
                    });
                }
                if let EditorState::CustomShortcut { invalid, .. } = &mut self.editor {
                    *invalid = false;
                }
            }
            Recording::Cancelled => {}
            Recording::Unsupported | Recording::ShiftedSymbol => {
                let _ = self.transition_editor(EditorTransition::MarkInvalid);
            }
        }
        cx.notify();
    }
}

impl Render for FunctionRowView {
    #[expect(
        clippy::too_many_lines,
        reason = "keyboard workspace composes profile status, responsive stage, and docked Fluent 2 inspector"
    )]
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _search = self.ensure_action_search(window, cx);
        let _lp_ms = self.ensure_long_press_ms_input(window, cx);
        let state = AppState::try_read(cx);
        let asset = state.and_then(|state| state.current_record()?.asset.as_ref());
        let studio_allowed =
            state.is_some_and(|s| s.app_settings().is_device_layout_studio_allowed());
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
        // Without a record there is no device surface to trust, and the F-row
        // fallback is as honest as anything that shows.
        let known_keypad = state.and_then(AppState::current_keypad);
        let glow = if studio_mode
            && self
                .studio
                .as_ref()
                .is_some_and(|s| s.draft.stage_image.is_some() && !s.draft.keep_keyboard_glow)
        {
            None
        } else {
            state.and_then(|state| {
                state
                    .current_record()
                    .and_then(|record| keyboard_glow(state, record))
            })
        };
        let edits_profiles = state.is_some_and(keys_tab_edits_app_profiles);

        let viewport = window.viewport_size();
        let workspace_size = self.workspace_room.unwrap_or_else(|| {
            size(
                (viewport.width - px(KEYS_HORIZONTAL_RESERVE)).max(px(PANEL_W)),
                (viewport.height - px(108.)).max(px(280.)),
            )
        });
        let workspace_w = f32::from(workspace_size.width);
        let workspace_h = f32::from(workspace_size.height);
        let stacked = workspace_w < STACKED_WORKSPACE_MAX_W;

        let image_path = effective_asset.map(|asset| asset.image_path.clone());
        let (surface, gaming, has_extended_cids) =
            device_keys(state, effective_asset, known_keypad, studio_mode);
        let extended_toggle =
            has_extended_cids.then(|| state.is_some_and(AppState::current_show_extended_keys));
        let keypad = matches!(surface, KeySurface::Keypad(_));
        // A keypad on its photo draws its keys on the render itself: the
        // keyboard's callout band cannot lay eleven bubbles across a
        // portrait render, and the keys sit under the user's eyes already.
        let keypad_photo = matches!(surface, KeySurface::Photo(_)) && known_keypad.is_some();
        // The schematic keeps photo and keycaps on one alignment line.
        let photo = effective_asset
            .filter(|asset| asset.png_height > 0)
            .map_or((0., 0.), |asset| {
                asset_dimensions_for_png(asset, keypad_canvas().1, 360.)
            });
        let last_page = self.sync_edit_scope(state);
        let pal = theme::palette(cx);
        let surface_slots =
            apply_custom_keyboard_layout(surface.slots(), effective_custom.as_ref());
        let slots = self.edited_slots(surface_slots, state, gaming);
        let ideal_panel_w = inspector_width(&slots, window);
        let panel_w = if stacked {
            workspace_w
        } else {
            ideal_panel_w
                .min((workspace_w - STAGE_COMFORT_MIN_W).max(PANEL_W))
                .clamp(PANEL_W, PANEL_MAX_W)
        };

        let fallback_stage_size = if stacked {
            size(px(workspace_w), px((workspace_h * 0.46).clamp(180., 340.)))
        } else {
            size(
                px((workspace_w - panel_w).max(KEYBOARD_MIN_IMG_W)),
                px((workspace_h - 48.).max(220.)),
            )
        };
        let stage_room = self.canvas_room.unwrap_or(fallback_stage_size);
        let stage_w = f32::from(stage_room.width);
        let stage_h = f32::from(stage_room.height);

        let callout_slots_preview: Vec<KeySlot> = slots
            .iter()
            .filter(|slot| slot.placement.uses_callout())
            .cloned()
            .collect();
        let callout_overrides =
            callout_overrides_for_slots(&callout_slots_preview, effective_custom.as_ref());
        let render_size = if keypad_photo {
            keypad_photo_render_size(effective_asset, stage_h + KEYS_VERTICAL_RESERVE)
        } else {
            let markers: Vec<(f32, f32)> = callout_slots_preview
                .iter()
                .map(|slot| (slot.x_frac, slot.y_frac))
                .collect();
            stage_keyboard_render_size(
                effective_asset,
                stage_h,
                stage_keyboard_max_width(
                    stage_w,
                    side_bands_width_with_overrides(&markers, &callout_overrides),
                ),
                bottom_band_height_with_overrides(&markers, &callout_overrides),
            )
        };

        // A stale selection can outlive a device switch to a shorter F-row;
        // drop it instead of indexing past the new slot list.
        if self.selected_key.is_some_and(|idx| idx >= slots.len()) {
            self.selected_key = None;
            self.drop_editor();
        }
        let selected = self.selected_key;
        let hovered = self.hovered_key;
        if let (Some(selected_idx), Some(kind)) = (selected, self.active_editor_kind())
            && let Some(slot) = slots.get(selected_idx)
        {
            let current_action = state
                .and_then(|state| active_editor_action(state, &slot.target, self.long_press_arm));
            if self.transition_editor(EditorTransition::SyncSlot {
                key_idx: selected_idx,
                key_target: slot.target.clone(),
                current_action: current_action.as_ref(),
            }) == EditorOutcome::Applied
            {
                if matches!(kind, PowerUserKind::HoldModifier | PowerUserKind::ModifiedClick) {
                    // Pure pill editor without a text InputState.
                } else if kind == PowerUserKind::Workflow {
                    let (existing_input, existing_ot, placeholder, is_open_app) =
                        match &self.editor {
                            EditorState::Workflow {
                                input,
                                open_target,
                                draft,
                                ..
                            } => (
                                input.clone(),
                                open_target.clone(),
                                draft.kind.placeholder(),
                                draft.kind == WorkflowStepKind::OpenApplication,
                            ),
                            _ => (None, None, SharedString::new_static(""), false),
                        };
                    let input_state = if let Some(input_state) = existing_input {
                        if !is_open_app {
                            crate::ui::components::localize_placeholder(
                                &input_state,
                                placeholder,
                                window,
                                cx,
                            );
                        }
                        input_state
                    } else {
                        self.new_text_state(String::new(), placeholder, window, cx)
                    };
                    if existing_ot.is_none() {
                        let view_weak = cx.weak_entity();
                        let on_edit: Rc<dyn Fn(&mut App)> = Rc::new(move |cx| {
                            let _ = view_weak.update(cx, FunctionRowView::clear_editor_invalid);
                        });
                        let ot = cx.new(|cx| {
                            OpenTargetState::new_with_input(
                                input_state,
                                OpenTargetModeSet::FilesystemOnly,
                                "",
                                Some(on_edit),
                                window,
                                cx,
                            )
                        });
                        let _ = self.transition_editor(EditorTransition::AttachOpenTarget(ot));
                    }
                } else if kind == PowerUserKind::OpenApplication {
                    let existing_ot = match &self.editor {
                        EditorState::Application { open_target, .. } => open_target.clone(),
                        _ => None,
                    };
                    if existing_ot.is_none() {
                        let seed = text_editor_seed(current_action.as_ref(), kind);
                        let input_state = if let Some(input_state) = self.text_state() {
                            input_state
                        } else {
                            self.new_text_state(
                                seed.clone(),
                                text_editor_placeholder(kind),
                                window,
                                cx,
                            )
                        };
                        let view_weak = cx.weak_entity();
                        let on_edit: Rc<dyn Fn(&mut App)> = Rc::new(move |cx| {
                            let _ = view_weak.update(cx, FunctionRowView::clear_editor_invalid);
                        });
                        let ot = cx.new(|cx| {
                            OpenTargetState::new_with_input(
                                input_state,
                                OpenTargetModeSet::All,
                                &seed,
                                Some(on_edit),
                                window,
                                cx,
                            )
                        });
                        let _ = self.transition_editor(EditorTransition::AttachOpenTarget(ot));
                    }
                } else if let Some(input_state) = self.text_state() {
                    crate::ui::components::localize_placeholder(
                        &input_state,
                        text_editor_placeholder(kind),
                        window,
                        cx,
                    );
                } else {
                    self.new_text_state(
                        text_editor_seed(current_action.as_ref(), kind),
                        text_editor_placeholder(kind),
                        window,
                        cx,
                    );
                }
            }
        }
        let view = cx.entity();
        let active_readout_idx = hovered.or(selected);
        let readout = key_readout_bar(&slots, active_readout_idx, &pal);
        let studio_overlay = self.studio.as_ref().map(KeyStudioState::overlay_state);
        let studio_selected_idx = self.studio.as_ref().and_then(|studio| {
            let wanted = studio.selected_key_id.as_deref()?;
            slots
                .iter()
                .find(|s| encode_key_target(&s.target) == wanted)
                .map(|s| s.idx)
        });
        let device = if keypad {
            KeypadPane::new(slots.clone(), image_path, photo, view.clone())
                .selected(selected)
                .hovered(hovered)
                .into_any_element()
        } else if keypad_photo {
            KeypadPhotoPane::new(slots.clone(), image_path, render_size, view.clone())
                .selected(selected)
                .hovered(hovered)
                .into_any_element()
        } else {
            KeyboardPane::new(slots.clone(), image_path, glow, render_size, view.clone())
                .selected(studio_selected_idx.or(selected))
                .hovered(hovered)
                .custom_layout(effective_custom)
                .studio_mode(studio_mode)
                .studio_overlay(studio_overlay)
                .into_any_element()
        };
        let global_f_row = !slots.is_empty()
            && slots
                .iter()
                .all(|slot| matches!(slot.target, KeyTarget::FunctionKey(_)));
        let inspector = if let Some(studio) = &self.studio {
            Inspector::Overview(keys_studio_inspector(studio, &slots, &view, &pal))
        } else {
            self.inspector(
                selected,
                &slots,
                global_f_row,
                extended_toggle,
                &view,
                &pal,
                cx,
            )
        };
        let page_bar = self.device_bar(keypad || keypad_photo, last_page, gaming, &view, &pal, cx);
        let status_bar = if edits_profiles {
            profile_canvas_status(cx)
        } else {
            None
        };
        let studio_toolbar = if keypad || keypad_photo {
            None
        } else {
            keys_studio_toolbar(studio_allowed, self.studio.as_ref(), &view, pal)
        };

        keys_workspace_layout(
            device,
            readout,
            status_bar,
            studio_toolbar,
            page_bar,
            inspector,
            panel_w,
            stacked,
            workspace_h,
            studio_mode,
            &self.focus_handle,
            pal,
            &view,
        )
    }
}

/// Full-bleed Windows 11 Fluent 2 master-detail workspace for the Keys tab:
/// responsive device stage on the left, full-height docked inspector rail on
/// the right (or stacked cleanly top-over-bottom in ultra-narrow windows).
#[expect(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "composes measured stage, optional status/device/studio bars, and docked inspector rail"
)]
fn keys_workspace_layout(
    device: AnyElement,
    readout: gpui::Div,
    status_bar: Option<gpui::Div>,
    studio_toolbar: Option<gpui::Div>,
    page_bar: Option<AnyElement>,
    inspector: Inspector,
    panel_w: f32,
    stacked: bool,
    workspace_h: f32,
    studio_mode: bool,
    focus_handle: &FocusHandle,
    pal: Palette,
    view: &Entity<FunctionRowView>,
) -> gpui::Div {
    let view_for_workspace = view.clone();
    let view_for_stage = view.clone();
    let view_key = view.clone();
    let view_down = view.clone();
    let view_move = view.clone();
    let view_up = view.clone();
    let view_up_out = view.clone();
    let stage = v_flex()
        .when(!stacked, |col| col.flex_1().min_w_0().h_full())
        .when(stacked, |col| {
            col.w_full()
                .h(px((workspace_h * 0.46).clamp(180., 340.)))
                .flex_shrink_0()
        })
        .overflow_hidden()
        .children(status_bar)
        .children(studio_toolbar)
        .when_some(page_bar, |col, bar| {
            col.child(div().flex_shrink_0().w_full().px_4().pt_3().child(bar))
        })
        .child(
            div()
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_hidden()
                .debug_selector(|| "key-canvas-room".into())
                .when(studio_mode, |stage_div| {
                    stage_div
                        .on_mouse_down(GpuiMouseButton::Left, move |event, _, cx| {
                            view_down.update(cx, |this, cx| {
                                this.handle_studio_canvas_down(event.position, event.modifiers, cx);
                            });
                        })
                        .on_mouse_move(move |event, _, cx| {
                            view_move.update(cx, |this, cx| {
                                this.update_studio_pointer(event.position, event.modifiers, cx);
                            });
                        })
                        .on_mouse_up(GpuiMouseButton::Left, move |_, _, cx| {
                            view_up.update(cx, FunctionRowView::finish_studio_pointer);
                        })
                        .on_mouse_up_out(GpuiMouseButton::Left, move |_, _, cx| {
                            view_up_out.update(cx, FunctionRowView::finish_studio_pointer);
                        })
                })
                .on_prepaint(move |bounds, _window, cx| {
                    view_for_stage.update(cx, |view, cx| {
                        view.set_canvas_room(bounds.size, cx);
                    });
                })
                .child(
                    v_flex()
                        .size_full()
                        .p(px(STAGE_INNER_PAD / 2.))
                        .items_center()
                        .justify_center()
                        .gap_4()
                        .child(device)
                        .child(readout),
                ),
        );

    let inspector_content = render_inspector_content(inspector);
    let rail = v_flex()
        .debug_selector(|| "key-inspector-rail".into())
        .overflow_hidden()
        .bg(pal.panel)
        .border_color(pal.border)
        .when(!stacked, |col| {
            col.w(px(panel_w))
                .h_full()
                .min_h_0()
                .flex_shrink_0()
                .border_l_1()
        })
        .when(stacked, |col| col.flex_1().min_h_0().w_full().border_t_1())
        .child(inspector_content);

    let container = if stacked {
        v_flex()
            .flex_1()
            .size_full()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .child(stage)
            .child(rail)
    } else {
        h_flex()
            .flex_1()
            .size_full()
            .min_w_0()
            .min_h_0()
            .items_stretch()
            .overflow_hidden()
            .child(stage)
            .child(rail)
    };

    container
        .track_focus(focus_handle)
        .when(studio_mode, |root| {
            root.on_key_down(move |event, _, cx| {
                view_key.update(cx, |this, cx| this.handle_studio_key_down(event, cx));
            })
        })
        .on_prepaint(move |bounds, _window, cx| {
            view_for_workspace.update(cx, |view, cx| {
                view.set_workspace_room(bounds.size, cx);
            });
        })
}

fn render_inspector_content(inspector: Inspector) -> AnyElement {
    match inspector {
        Inspector::Overview(overview) => overview.into_any_element(),
        Inspector::Panel(panel) => div()
            .relative()
            .size_full()
            .min_h_0()
            .overflow_hidden()
            .child(panel)
            .with_animation(
                "key-panel-enter",
                Animation::new(PANEL_ENTER).with_easing(ease_out_quint()),
                |panel, delta| {
                    panel
                        .opacity(delta)
                        .left(px(PANEL_ENTER_SHIFT * (1. - delta)))
                },
            )
            .into_any_element(),
    }
}

/// Compact Fluent 2 status pill centered beneath the keyboard hero: displays
/// the hovered or selected key's icon, full localized name, and active action,
/// or a quiet summary of programmable and customized keys at rest.
#[expect(
    clippy::too_many_lines,
    reason = "builds the single-row Fluent 2 key readout pill with icon, key name, and bound action summary"
)]
fn key_readout_bar(slots: &[KeySlot], active_idx: Option<usize>, pal: &Palette) -> gpui::Div {
    if let Some(slot) = active_idx.and_then(|idx| slots.get(idx)) {
        let key_icon = native_key_icon(&slot.target);
        let binding_icon_color = if slot.bound {
            pal.accent
        } else {
            pal.text_muted
        };
        let binding_text_color = if slot.bound {
            pal.text_accent
        } else {
            pal.text_muted
        };
        return h_flex()
            .debug_selector(|| "key-stage-readout".into())
            .flex_shrink_0()
            .h(px(32.))
            .max_w_full()
            .px_3()
            .gap_2()
            .items_center()
            .rounded(pal.control_radius)
            .border_1()
            .border_color(pal.border)
            .bg(pal.panel)
            .child(
                svg()
                    .path(key_icon)
                    .size(px(14.))
                    .flex_none()
                    .text_color(pal.accent),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_body()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(pal.text_primary)
                    .child(slot.label.clone()),
            )
            .child(div().h(px(12.)).w(px(1.)).bg(pal.border))
            .child(
                h_flex()
                    .min_w_0()
                    .items_center()
                    .gap_1p5()
                    .child(
                        svg()
                            .path(slot.binding_icon)
                            .size(px(13.))
                            .flex_none()
                            .text_color(binding_icon_color),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_caption()
                            .text_color(binding_text_color)
                            .when(slot.bound, |el| el.font_weight(FontWeight::SEMIBOLD))
                            .child(slot.binding.clone()),
                    ),
            );
    }

    let customized = slots
        .iter()
        .filter(|slot| slot.bound && !matches!(slot.target, KeyTarget::ModeKey(_)))
        .count();
    h_flex()
        .debug_selector(|| "key-stage-readout".into())
        .flex_shrink_0()
        .h(px(32.))
        .max_w_full()
        .px_3()
        .gap_2()
        .items_center()
        .rounded(pal.control_radius)
        .border_1()
        .border_color(pal.border)
        .bg(pal.panel)
        .child(
            svg()
                .path(NATIVE_FUNCTION_ICON)
                .size(px(14.))
                .flex_none()
                .text_color(pal.text_muted),
        )
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_caption()
                .text_color(pal.text_muted)
                .child(format!("{} {}", slots.len(), tr!("device.keys"))),
        )
        .when(customized > 0, |bar| {
            bar.child(div().h(px(12.)).w(px(1.)).bg(pal.border)).child(
                div()
                    .flex_none()
                    .text_caption()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(pal.text_accent)
                    .child(format!("{customized} {}", tr!("profiles.customized"))),
            )
        })
}

/// The keys the selected device shows, its gaming cluster when the render
/// places its G-keys, and whether the device exposes dynamically discovered
/// `0x1b04` extended keys beyond the depot markers.
fn device_keys(
    state: Option<&AppState>,
    asset: Option<&ResolvedAsset>,
    keypad: Option<&KeypadDescriptor>,
    studio_mode: bool,
) -> (KeySurface, Option<GamingKeys>, bool) {
    let gaming = state
        .and_then(AppState::current_gaming_keys)
        .filter(|_| asset.is_some_and(shows_g_keys));
    let divertable_cids = state
        .and_then(AppState::current_record)
        .map_or(&[][..], |record| record.divertable_cids.as_slice());
    let physical_layout = state
        .and_then(AppState::current_record)
        .and_then(|record| record.physical_layout);
    let show_extended = studio_mode || state.is_some_and(AppState::current_show_extended_keys);
    let bound_cids = state
        .map(AppState::current_bound_control_cids)
        .unwrap_or_default();

    let base_surface = key_surface(asset, keypad, gaming);
    let has_extended = if keypad.is_none() && !divertable_cids.is_empty() {
        let base_cids: std::collections::HashSet<u16> = match &base_surface {
            KeySurface::Photo(slots) => slots
                .iter()
                .filter_map(|slot| match slot.target {
                    KeyTarget::Control(button) => button.cid().map(Cid::raw),
                    _ => None,
                })
                .collect(),
            KeySurface::Keypad(_) => std::collections::HashSet::new(),
        };
        divertable_cids.iter().any(|cid| !base_cids.contains(cid))
    } else {
        false
    };

    let surface = key_surface_with_extended(
        asset,
        keypad,
        gaming,
        divertable_cids,
        show_extended,
        &bound_cids,
        physical_layout,
    );
    (surface, gaming, has_extended)
}

fn binding_line(
    binding: SharedString,
    icon: Option<&'static str>,
    max_w: f32,
    highlighted: bool,
    pal: &Palette,
) -> gpui::Div {
    h_flex()
        .items_center()
        .justify_center()
        .gap(px(2.))
        .max_w(px(max_w))
        .when_some(icon, |row, icon| {
            row.child(
                svg()
                    .path(icon)
                    .size(px(9.))
                    .flex_none()
                    .text_color(if highlighted {
                        pal.accent
                    } else {
                        pal.text_muted
                    }),
            )
        })
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .text_caption()
                .text_color(if highlighted {
                    pal.text_accent
                } else {
                    pal.text_muted
                })
                .child(binding),
        )
}

/// Maximum width the keyboard render may occupy inside the measured left stage
/// `stage_w`, subtracting stage padding and any side callout columns, scaling
/// responsively up to [`KEYBOARD_STAGE_MAX_W`] on large displays.
fn stage_keyboard_max_width(stage_w: f32, side_bands_w: f32) -> f32 {
    (stage_w - STAGE_INNER_PAD - side_bands_w).clamp(KEYBOARD_MIN_IMG_W, KEYBOARD_STAGE_MAX_W)
}

/// Responsive keyboard render size fitted directly to the measured stage room
/// (`stage_h` and `max_w`). When no PNG asset is resolved (for example in
/// headless tests or offline silhouette mode), the placeholder scales with
/// `max_w` at the standard keyboard aspect ratio so callout badges fit cleanly.
fn stage_keyboard_render_size(
    asset: Option<&ResolvedAsset>,
    stage_h: f32,
    max_w: f32,
    bottom_band_h: f32,
) -> (f32, f32) {
    let target_h =
        (stage_h - STAGE_INNER_PAD - CALLOUT_BAND_H - bottom_band_h - KEY_READOUT_RESERVE)
            .max(KEYBOARD_MIN_IMG_H);
    let Some(asset) = asset.filter(|a| a.png_height > 0) else {
        let aspect = FALLBACK_KEYBOARD_SIZE.0 / FALLBACK_KEYBOARD_SIZE.1;
        let w = max_w
            .min(target_h * aspect)
            .clamp(KEYBOARD_MIN_IMG_W, KEYBOARD_STAGE_MAX_W);
        return (w, (w / aspect).max(KEYBOARD_MIN_IMG_H));
    };
    asset_dimensions_for_png(asset, target_h, max_w)
}

/// The inspector column's width: what the widest overview row - leading key
/// icon, key name, binding icon and binding - takes on one line, from
/// [`PANEL_W`] up to [`PANEL_MAX_W`]. Measured in the rows' own text style, so
/// a language's long key names widen the column instead of being cut off.
fn inspector_width(slots: &[KeySlot], window: &Window) -> f32 {
    let mut style = window.text_style();
    style.refine(div().text_caption().text_style());
    let rem = window.rem_size();
    let font_size = style.font_size.to_pixels(rem);
    let text_w = |text: &SharedString, font_weight: FontWeight| {
        let run = TextStyle {
            font_weight,
            ..style.clone()
        }
        .to_run(text.len());
        let line = window
            .text_system()
            .shape_line(text.clone(), font_size, &[run], None);
        f32::from(line.width)
    };
    let widest = slots
        .iter()
        .map(|slot| {
            let binding_weight = if slot.bound {
                FontWeight::SEMIBOLD
            } else {
                style.font_weight
            };
            text_w(&slot.label, style.font_weight) + text_w(&slot.binding, binding_weight)
        })
        .fold(0., f32::max);
    let chrome = f32::from(rems(OVERVIEW_ROW_CHROME).to_pixels(rem)) + OVERVIEW_ROW_PX;
    (widest + chrome).clamp(PANEL_W, PANEL_MAX_W)
}

/// The keyboard render size for a given viewport height and width cap,
/// preserving the PNG's true aspect ratio so markers stay registered.
#[cfg(test)]
fn keyboard_render_size(asset: Option<&ResolvedAsset>, viewport_h: f32, max_w: f32) -> (f32, f32) {
    let Some(asset) = asset.filter(|a| a.png_height > 0) else {
        return FALLBACK_KEYBOARD_SIZE;
    };
    let target_h = (viewport_h - KEYS_VERTICAL_RESERVE - CALLOUT_BAND_H).max(KEYBOARD_MIN_IMG_H);
    asset_dimensions_for_png(asset, target_h, max_w)
}

/// One key with its resolved layout + binding.
#[derive(Clone)]
struct KeySlot {
    idx: usize,
    label: SharedString,
    target: KeyTarget,
    x_frac: f32,
    y_frac: f32,
    placement: KeyPlacement,
    /// What the key does now: the bound action's name, or what it does
    /// unbound (see [`unbound_binding`]).
    binding: SharedString,
    /// The icon for [`Self::binding`].
    binding_icon: &'static str,
    /// Whether an action is bound, rather than the key doing what it does
    /// unbound.
    bound: bool,
    /// The glyph the keypad's LCD shows for this key's binding - the agent
    /// paints exactly this icon on the device, so the render mirrors it.
    lcd_icon: Option<&'static str>,
}

impl KeySlot {
    /// The key's name with what it does, for a tooltip or an accessible
    /// label: "Brightness Down Key · Native function".
    fn summary(&self) -> SharedString {
        format!("{} · {}", self.label, self.binding).into()
    }
}

/// Which binding of a key with several the view edits: a keypad grid key's
/// page, and a G-key's M profile.
#[derive(Clone, Copy, Debug)]
struct KeyEditScope {
    page: KeypadPage,
    g_profile: GKeyProfile,
    /// What M1-M3 do on a G-series keyboard.
    gaming_mode: GamingKeyMode,
}

/// One [`KeySlot`] per displayed key, each carrying the action it is bound
/// to right now - the panes and the config panel render the same truth
/// from the same source. Grid keys are read on the scope's page, G-keys in
/// its profile.
fn key_slots_from_layouts(
    layouts: Vec<KeySlotLayout>,
    state: Option<&AppState>,
    scope: KeyEditScope,
) -> Vec<KeySlot> {
    let key_actions = state.map_or_else(Default::default, AppState::keypad_key_actions);
    // Nine-button presses run the M1 slots whatever profile was last edited.
    let g_profile = match scope.gaming_mode {
        GamingKeyMode::Profiles => scope.g_profile,
        GamingKeyMode::NineButtons => GKeyProfile::M1,
    };
    layouts
        .into_iter()
        .enumerate()
        .map(|(idx, mut layout)| {
            layout.target = layout.target.on_page(scope.page).on_profile(g_profile);
            if matches!(layout.target, KeyTarget::GKey(_)) {
                layout.legend = layout.target.label();
            }
            // In profile mode M1-M3 switch profiles and bind nothing; the
            // one being edited reads as the active one.
            if let Some(profile) = profile_key(&layout.target, scope.gaming_mode) {
                return KeySlot {
                    idx,
                    label: layout.legend.into(),
                    x_frac: layout.point.x_frac,
                    y_frac: layout.point.y_frac,
                    placement: layout.placement,
                    binding: state
                        .and_then(|state| state.current_g_key_profile_name(profile))
                        .map_or_else(
                            || tr!("keyboard.g_key_profile", profile => profile.label()),
                            |name| SharedString::from(name.to_owned()),
                        ),
                    binding_icon: NATIVE_FUNCTION_ICON,
                    bound: profile == scope.g_profile,
                    lcd_icon: None,
                    target: layout.target,
                };
            }
            let bound = match &layout.target {
                // The face the keypad shows, which a long press can set
                // without a press action.
                KeyTarget::Grid(slot) => key_actions.get(&ButtonId::Grid(*slot)).cloned(),
                target => state.and_then(|state| bound_action(state, target)),
            };
            let (binding, binding_icon) = match &bound {
                Some(action) => (localized_action_label(action), action_icon_path(action)),
                None => unbound_binding(&layout.target),
            };
            KeySlot {
                idx,
                label: layout.legend.into(),
                x_frac: layout.point.x_frac,
                y_frac: layout.point.y_frac,
                placement: layout.placement,
                binding,
                binding_icon,
                bound: bound.is_some(),
                lcd_icon: bound
                    .as_ref()
                    .map(|action| ActionRingIcon::for_action(action).asset_path()),
                target: layout.target,
            }
        })
        .collect()
}

/// The action `target` is bound to in the selected device's open profile:
/// a per-device binding (a control or keypad key) or the global F-row map
/// (a function key). `None` when the key is on its native function. A
/// control bound to [`Action::None`] is suppressed, so that is its action; a
/// keypad key is only ever observed, so [`Action::None`] there does nothing.
pub(super) fn bound_action(state: &AppState, target: &KeyTarget) -> Option<Action> {
    match target {
        KeyTarget::Grid(slot) => state
            .button_bindings()
            .get(&ButtonId::Grid(*slot))
            .filter(|action| **action != Action::None)
            .cloned(),
        _ => match target.stored_as() {
            StoredAs::Device(button) => state.button_bindings().get(&button).cloned(),
            StoredAs::Global(trigger) => state.keyboard_bindings().get(trigger).cloned(),
        },
    }
}

/// The profile `target` switches to when it is M1-M3 in profile mode, where
/// it binds nothing.
fn profile_key(target: &KeyTarget, mode: GamingKeyMode) -> Option<GKeyProfile> {
    match target {
        KeyTarget::ModeKey(key) if mode == GamingKeyMode::Profiles => key.profile(),
        _ => None,
    }
}

/// Persist `action` for `target`: controls and keypad keys bind per device
/// (and per open app profile) like any mouse button; a function key binds
/// globally. `None` removes the assignment in this scope (inheriting the
/// device default in an app profile); for a function key it clears the global
/// trigger.
pub(super) fn commit_key_action(
    state: &mut AppState,
    target: &KeyTarget,
    action: Option<Action>,
) -> StateEvents {
    match (target.stored_as(), action) {
        (StoredAs::Device(button), Some(action)) => state.commit_binding(button, action),
        (StoredAs::Device(button), None) => state.clear_binding(button),
        (StoredAs::Global(trigger), action) => {
            state.commit_keyboard_binding(trigger.clone(), action)
        }
    }
}

/// Persist `action` for `target`, updating the active arm of a
/// `Binding::LongPress` when `long_press_arm` is `Some` and the control is in
/// `Tap & long press` mode.
pub(super) fn commit_key_action_with_arm(
    state: &mut AppState,
    target: &KeyTarget,
    action: Option<Action>,
    long_press_arm: Option<LongPressArm>,
) -> StateEvents {
    if let (Some(arm), StoredAs::Device(button)) = (long_press_arm, target.stored_as())
        && let Some(Binding::LongPress(lp)) = state.current_full_binding(button)
    {
        let next = action.unwrap_or(Action::None);
        let (short, long) = match arm {
            LongPressArm::Short => (next, lp.long().clone()),
            LongPressArm::Long => (lp.short().clone(), next),
        };
        return state.commit_long_press_binding(button, short, long, lp.threshold_ms());
    }
    commit_key_action(state, target, action)
}

/// Active action edited by the inspector or an open Power User inline editor,
/// respecting `Binding::LongPress` arm selection on the Default/Normal layer.
fn active_editor_action(state: &AppState, target: &KeyTarget, arm: LongPressArm) -> Option<Action> {
    if let StoredAs::Device(button) = target.stored_as()
        && state.binding_layer() == BindingLayer::Normal
        && let Some(Binding::LongPress(lp)) = state.current_full_binding(button)
    {
        let chosen = match arm {
            LongPressArm::Short => lp.short(),
            LongPressArm::Long => lp.long(),
        };
        return (*chosen != Action::None).then(|| chosen.clone());
    }
    bound_action(state, target)
}

/// The explicit action in the scope edited by the inspector. In an app profile,
/// an inherited action is not selected; `None` selects the default-profile row.
fn selected_key_action(state: &AppState, target: &KeyTarget) -> Option<Action> {
    let StoredAs::Device(button) = target.stored_as() else {
        return bound_action(state, target);
    };
    if state.editing_app().is_some() {
        state
            .editing_app_overrides()
            .and_then(|overrides| overrides.get(&button))
            .cloned()
    } else {
        bound_action(state, target)
    }
}

/// What the inspector column beside the device shows.
enum Inspector {
    /// Every key and what it does, while no key is selected.
    Overview(gpui::Div),
    /// The selected key's config panel.
    Panel(gpui::Div),
}

/// Two-pane test harness row used by standalone overview measurement tests.
#[cfg(test)]
#[derive(IntoElement)]
struct InspectorRow {
    device: AnyElement,
    inspector: Inspector,
    column: (f32, f32),
}

#[cfg(test)]
impl InspectorRow {
    fn new(device: impl Into<AnyElement>, inspector: Inspector, column: (f32, f32)) -> Self {
        Self {
            device: device.into(),
            inspector,
            column,
        }
    }
}

#[cfg(test)]
impl RenderOnce for InspectorRow {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let content = render_inspector_content(self.inspector);
        let (column_w, column_h) = self.column;
        h_flex()
            .w_full()
            .items_center()
            .justify_center()
            .child(self.device)
            .child(
                v_flex()
                    .flex_none()
                    .w(px(column_w))
                    .h(px(column_h))
                    .overflow_hidden()
                    .child(content),
            )
    }
}

/// Every key the tab shows with what it does now, by full name, docked inside
/// the Fluent 2 right-hand inspector rail. Hovering a row highlights its key
/// callout and physical keycap on the keyboard stage, and clicking selects it.
#[expect(
    clippy::too_many_lines,
    clippy::too_many_arguments,
    reason = "renders docked overview header, optional extended toggle, safety banner, reset action, scroll list, and fade"
)]
fn key_overview(
    slots: &[KeySlot],
    hovered: Option<usize>,
    scroll: &ScrollHandle,
    max_h: Option<f32>,
    reset_all: Option<(bool, bool)>,
    extended_toggle: Option<bool>,
    view: &Entity<FunctionRowView>,
    pal: &Palette,
    cx: &App,
) -> gpui::Div {
    let primary_rows: Vec<_> = slots
        .iter()
        .filter(|slot| slot.placement == KeyPlacement::Callout)
        .map(|slot| overview_row(slot, hovered == Some(slot.idx), view, pal))
        .collect();
    let extended_rows: Vec<_> = slots
        .iter()
        .filter(|slot| slot.placement != KeyPlacement::Callout)
        .map(|slot| overview_row(slot, hovered == Some(slot.idx), view, pal))
        .collect();
    let has_extended_rows = !extended_rows.is_empty();
    let revert_banner = crate::ui::safety::pending_safety_revert_banner(*pal, cx);
    let customized = slots
        .iter()
        .filter(|slot| slot.bound && !matches!(slot.target, KeyTarget::ModeKey(_)))
        .count();
    let overflows = scroll.max_offset().y > px(0.);
    let scroll_for_measure = scroll.clone();
    let view_measure = view.clone();
    v_flex()
        .debug_selector(|| "key-overview".into())
        .w_full()
        .h_full()
        .min_h_0()
        .overflow_hidden()
        .bg(pal.panel)
        .when_some(max_h, |panel, room| panel.max_h(px(room)))
        .child(
            h_flex()
                .flex_shrink_0()
                .w_full()
                .px_4()
                .pt_3()
                .pb_2p5()
                .items_center()
                .justify_between()
                .gap_2()
                .border_b_1()
                .border_color(pal.border)
                .child(div().text_heading().child(tr!("device.keys")))
                .child(
                    h_flex()
                        .items_center()
                        .gap_2()
                        .when_some(reset_all, |bar, (global_f_row, is_app_profile)| {
                            let tip = if is_app_profile {
                                tr!("profiles.reset_profile")
                            } else {
                                tr!("profiles.reset_all_bindings")
                            };
                            bar.child(
                                Button::new("key-overview-reset-all")
                                    .debug_selector(|| "key-overview-reset-all".into())
                                    .ghost()
                                    .compact()
                                    .icon(IconName::Undo)
                                    .tooltip(tip)
                                    .on_click(move |_, window, cx| {
                                        crate::features::profiles::confirm_reset_scope_bindings(
                                            global_f_row,
                                            window,
                                            cx,
                                        );
                                    }),
                            )
                        })
                        .child(
                            div()
                                .text_caption()
                                .text_color(if customized > 0 {
                                    pal.text_accent
                                } else {
                                    pal.text_muted
                                })
                                .child(if customized > 0 {
                                    format!("{customized} / {}", slots.len())
                                } else {
                                    slots.len().to_string()
                                }),
                        ),
                ),
        )
        .when_some(revert_banner, |panel, banner| {
            panel.child(div().flex_shrink_0().px_3().pt_2p5().pb_1().child(banner))
        })
        .when_some(extended_toggle, |panel, show_extended| {
            panel.child(
                h_flex()
                    .flex_shrink_0()
                    .w_full()
                    .px_4()
                    .py_2p5()
                    .gap_2()
                    .items_center()
                    .justify_between()
                    .border_b_1()
                    .border_color(pal.border)
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_0p5()
                            .child(
                                div()
                                    .text_body()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.text_primary)
                                    .child(tr!("keyboard.extended_keys")),
                            )
                            .child(
                                div()
                                    .text_caption()
                                    .text_color(pal.text_muted)
                                    .child(tr!("keyboard.extended_keys_description")),
                            ),
                    )
                    .child(
                        Toggle::new("keys-extended-toggle")
                            .selected(show_extended)
                            .on_change(move |checked, _, cx| {
                                let checked = *checked;
                                AppState::apply(cx, move |state| {
                                    state.commit_show_extended_keys(checked)
                                });
                            }),
                    ),
            )
        })
        .child(
            v_flex()
                .relative()
                .flex_1()
                .min_h_0()
                .overflow_hidden()
                .child(
                    v_flex()
                        .id("key-overview-scroll")
                        .size_full()
                        .min_h_0()
                        .track_scroll(scroll)
                        .overflow_y_scroll()
                        .px_1p5()
                        .child(
                            v_flex()
                                .pt_1()
                                .children(primary_rows)
                                .when(has_extended_rows, |list| {
                                    list.child(editor_section(
                                        tr!("keyboard.extended_keys_section"),
                                        *pal,
                                    ))
                                    .children(extended_rows)
                                })
                                .pb(if overflows {
                                    px(OVERVIEW_FADE_H + 4.)
                                } else {
                                    px(4.)
                                }),
                        ),
                )
                .when(overflows, |list| {
                    list.child(
                        div()
                            .debug_selector(|| "key-overview-fade".into())
                            .absolute()
                            .bottom_0()
                            .left_0()
                            .right_0()
                            .h(px(OVERVIEW_FADE_H))
                            .bg(linear_gradient(
                                180.,
                                linear_color_stop(pal.panel.opacity(0.), 0.),
                                linear_color_stop(pal.panel, 1.),
                            )),
                    )
                })
                .vertical_scrollbar(scroll),
        )
        .on_prepaint(move |_bounds, _window, cx| {
            let scrolls = scroll_for_measure.max_offset().y > px(0.);
            if scrolls != overflows {
                view_measure.update(cx, |_, cx| cx.notify());
            }
        })
}

/// One key's overview row: semantic key icon, full localized key name, and its
/// active binding icon and label.
fn overview_row(
    slot: &KeySlot,
    hovered: bool,
    view: &Entity<FunctionRowView>,
    pal: &Palette,
) -> MenuRow {
    let idx = slot.idx;
    let view_hover = view.clone();
    let view_click = view.clone();
    let key_icon = native_key_icon(&slot.target);
    let key_icon_color = if hovered {
        pal.accent
    } else if slot.bound {
        pal.text_primary
    } else {
        pal.text_muted
    };
    let binding_color = if slot.bound {
        pal.text_primary
    } else {
        pal.text_muted
    };
    MenuRow::new(("key-overview-row", idx))
        .debug_selector(move || format!("key-overview-row-{idx}"))
        .selected(hovered)
        .aria_label(slot.summary())
        .child(
            h_flex()
                .flex_auto()
                .min_w_0()
                .items_center()
                .gap(rems(OVERVIEW_ICON_GAP))
                .child(
                    svg()
                        .path(key_icon)
                        .size(rems(OVERVIEW_ICON))
                        .flex_none()
                        .text_color(key_icon_color),
                )
                .child(
                    div()
                        .flex_auto()
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .line_clamp(3)
                        .text_caption()
                        .debug_selector(move || format!("key-overview-name-{idx}"))
                        .child(slot.label.clone()),
                ),
        )
        .child(
            h_flex()
                .min_w_0()
                .max_w(px(176.))
                .items_center()
                .gap(rems(OVERVIEW_ICON_GAP))
                .child(
                    svg()
                        .path(slot.binding_icon)
                        .size(rems(OVERVIEW_ICON))
                        .flex_none()
                        .text_color(if slot.bound {
                            pal.accent
                        } else {
                            binding_color
                        }),
                )
                .child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .line_clamp(3)
                        .text_caption()
                        .text_color(binding_color)
                        .when(slot.bound, |text| text.font_weight(FontWeight::SEMIBOLD))
                        .debug_selector(move || format!("key-overview-binding-{idx}"))
                        .child(slot.binding.clone()),
                ),
        )
        .on_hover(move |hovered, _window, cx| {
            view_hover.update(cx, |v, vcx| v.update_key_hover(idx, *hovered, vcx));
        })
        .on_click(move |_ev, _window, cx| {
            view_click.update(cx, |v, vcx| {
                v.set_hovered_key(None, vcx);
                v.click_key(idx, vcx);
            });
        })
}

/// The keyboard photo with callout bubbles above each function key, leader
/// lines, and invisible click-targets over the real keys.
#[derive(IntoElement)]
struct KeyboardPane {
    slots: Vec<KeySlot>,
    image_path: Option<std::path::PathBuf>,
    glow: Option<(Arc<GlowGeometry>, Hsla)>,
    render_size: (f32, f32),
    selected: Option<usize>,
    hovered: Option<usize>,
    custom_layout: Option<CustomHardwareLayout>,
    studio_mode: bool,
    studio_overlay: Option<StudioOverlayState>,
    view: Entity<FunctionRowView>,
}

impl KeyboardPane {
    fn new(
        slots: Vec<KeySlot>,
        image_path: Option<std::path::PathBuf>,
        glow: Option<(Arc<GlowGeometry>, Hsla)>,
        render_size: (f32, f32),
        view: Entity<FunctionRowView>,
    ) -> Self {
        Self {
            slots,
            image_path,
            glow,
            render_size,
            selected: None,
            hovered: None,
            custom_layout: None,
            studio_mode: false,
            studio_overlay: None,
            view,
        }
    }

    #[must_use]
    fn selected(mut self, selected: impl Into<Option<usize>>) -> Self {
        self.selected = selected.into();
        self
    }

    #[must_use]
    fn hovered(mut self, hovered: impl Into<Option<usize>>) -> Self {
        self.hovered = hovered.into();
        self
    }

    #[must_use]
    fn custom_layout(mut self, custom: Option<CustomHardwareLayout>) -> Self {
        self.custom_layout = custom;
        self
    }

    #[must_use]
    fn studio_mode(mut self, enabled: bool) -> Self {
        self.studio_mode = enabled;
        self
    }

    #[must_use]
    fn studio_overlay(mut self, overlay: Option<StudioOverlayState>) -> Self {
        self.studio_overlay = overlay;
        self
    }
}

impl RenderOnce for KeyboardPane {
    #[expect(
        clippy::too_many_lines,
        reason = "composes the keyboard image, glow mask, leader canvas, studio overlays, and key targets"
    )]
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let (img_w, img_h) = self.render_size;
        let img_path = self.image_path;
        let view_clone = self.view;
        let selected = self.selected;
        let hovered = self.hovered;
        let studio_mode = self.studio_mode;
        let studio_overlay = self.studio_overlay;
        let pal = theme::palette(cx);
        let callout_slots: Vec<KeySlot> = self
            .slots
            .iter()
            .filter(|slot| slot.placement.uses_callout())
            .cloned()
            .collect();
        let markers: Vec<(f32, f32)> = callout_slots
            .iter()
            .map(|slot| (slot.x_frac, slot.y_frac))
            .collect();
        let overrides = callout_overrides_for_slots(&callout_slots, self.custom_layout.as_ref());
        let layout = callout_layout_with_overrides(&markers, &overrides, img_w, img_h);
        let image_left = layout.image_left;
        let callout_selected =
            selected.and_then(|idx| callout_slots.iter().position(|slot| slot.idx == idx));
        let callout_hovered =
            hovered.and_then(|idx| callout_slots.iter().position(|slot| slot.idx == idx));

        let geom_view = view_clone.clone();
        let geom_slots = callout_slots.clone();
        let geom_layout = layout.clone();
        let elbow_layer = studio_mode.then(|| {
            keyboard_elbow_handles_layer(&callout_slots, &layout, img_w, img_h, pal, &view_clone)
        });

        div()
            .relative()
            .w(px(layout.pane_w))
            .h(px(layout.pane_h))
            .when(studio_mode, |pane| {
                pane.on_prepaint(move |bounds, _window, cx| {
                    geom_view.update(cx, |v, _| {
                        v.record_studio_geometry(
                            bounds,
                            image_left,
                            img_w,
                            img_h,
                            &geom_slots,
                            &geom_layout,
                        );
                    });
                })
            })
            .child(
                div()
                    .absolute()
                    .top(px(CALLOUT_BAND_H))
                    .left(px(image_left))
                    .w(px(img_w))
                    .h(px(img_h))
                    .when_some(self.glow, |this, (geom, color)| {
                        this.child(glow_canvas(geom, color))
                    })
                    .child(image_or_fallback(img_path, img_w, img_h, &pal)),
            )
            .child(keyboard_leader_canvas(
                &layout,
                callout_selected,
                callout_hovered,
                image_left,
                img_w,
                img_h,
                studio_overlay,
            ))
            .children({
                let view_for_callouts = view_clone.clone();
                let cards = layout.cards.clone();
                callout_slots
                    .into_iter()
                    .enumerate()
                    .map(move |(callout_pos, slot)| {
                        let highlighted = key_is_highlighted(slot.idx, selected, hovered);
                        KeyCallout {
                            card: cards[callout_pos],
                            slot,
                            highlighted,
                            studio_mode,
                            view: view_for_callouts.clone(),
                        }
                    })
            })
            .children(elbow_layer)
            // Click-targets overlay: clean keycap dots/rings on the photo for
            // every perimeter callout key.
            .child(
                div()
                    .absolute()
                    .top(px(CALLOUT_BAND_H))
                    .left(px(image_left))
                    .w(px(img_w))
                    .h(px(img_h))
                    .children(self.slots.into_iter().filter_map(|slot| {
                        let highlighted = key_is_highlighted(slot.idx, selected, hovered);
                        if slot.placement.uses_callout() {
                            Some(
                                key_click_target(
                                    slot,
                                    highlighted,
                                    studio_mode,
                                    (img_w, img_h),
                                    pal,
                                    &view_clone,
                                )
                                .into_any_element(),
                            )
                        } else {
                            None
                        }
                    })),
            )
    }
}

/// Visual mark rendered inside an unbound [`KeyCallout`] badge so every badge
/// identifies its physical key rather than showing an anonymous dot.
enum KeyBadge {
    Icon(&'static str),
    Legend(SharedString),
}

fn native_key_icon(target: &KeyTarget) -> &'static str {
    match target {
        KeyTarget::Control(button) => match button.cid().map(Cid::raw) {
            Some(0x00c7 | 0x00c8 | 0x006e) => "action-icons/monitor.svg",
            Some(0x00e2 | 0x00e3 | 0x00f7 | 0x01a6) => "action-icons/star.svg",
            Some(0x00e0 | 0x0100 | 0x0109 | 0x00ba) => "action-icons/layout-grid.svg",
            Some(0x00e1 | 0x000a | 0x00bc) => "action-icons/grid-3x3.svg",
            Some(0x00d4 | 0x00ea) => "action-icons/search.svg",
            Some(0x0103 | 0x00e9) => "action-icons/volume-2.svg",
            Some(0x0104..=0x0108) => "action-icons/heart.svg",
            Some(0x010a | 0x00bf) => "action-icons/camera.svg",
            Some(0x011c | 0x00e7) => "action-icons/volume-x.svg",
            Some(0x00e4) => "action-icons/skip-back.svg",
            Some(0x00e5 | 0x0141) => "action-icons/play.svg",
            Some(0x00e6) => "action-icons/skip-forward.svg",
            Some(0x00e8) => "action-icons/volume-1.svg",
            Some(0x006f | 0x00de) => "action-icons/lock.svg",
            Some(0x011d) => "action-icons/bell.svg",
            Some(0x00dd | 0x0121) => "action-icons/globe.svg",
            Some(0x0118 | 0x00bb | 0x011a) => "action-icons/chevrons-up.svg",
            Some(0x0119 | 0x011b) => "action-icons/chevrons-down.svg",
            Some(0x00be | 0x0116) => "action-icons/square-plus.svg",
            Some(0x0117 | 0x0120) => "action-icons/square-x.svg",
            Some(0x011f) => "action-icons/rotate-cw.svg",
            Some(0x01a1) => "action-icons/chevron-left.svg",
            Some(0x01a2) => "action-icons/chevron-right.svg",
            Some(0x01a3..=0x01a5) => "action-icons/circle-dot.svg",
            _ => NATIVE_FUNCTION_ICON,
        },
        KeyTarget::Grid(_) => "action-icons/layout-grid.svg",
        KeyTarget::ModeKey(_) => "action-icons/layers.svg",
        KeyTarget::FunctionKey(_) | KeyTarget::GKey(_) => NATIVE_FUNCTION_ICON,
    }
}

fn native_key_badge(
    target: &KeyTarget,
    label: &SharedString,
    physical_layout: Option<PhysicalKeyboardLayout>,
) -> KeyBadge {
    match target {
        KeyTarget::FunctionKey(_) => KeyBadge::Legend(label.clone()),
        KeyTarget::GKey(slot) => KeyBadge::Legend(slot.key.label().into()),
        KeyTarget::ModeKey(key) => KeyBadge::Legend(key.label().into()),
        KeyTarget::Control(button) => {
            if let Some(tkey) = button
                .cid()
                .and_then(|cid| physical_layout?.regional_cid_translation_key(cid.raw()))
            {
                let short = match tkey {
                    "keyboard.regional_circumflex_key" => "^",
                    "keyboard.regional_hash_key" => "#",
                    "keyboard.regional_alt_gr_key" => "Alt Gr",
                    "keyboard.regional_superscript_two_key" => "\u{00b2}",
                    "keyboard.regional_asterisk_key" => "*",
                    _ => "",
                };
                if !short.is_empty() {
                    return KeyBadge::Legend(short.into());
                }
            }
            match button.cid().map(Cid::raw) {
                Some(0x00de) => KeyBadge::Legend("Fn".into()),
                Some(0x010b) => KeyBadge::Legend("` ~".into()),
                Some(0x010c) => KeyBadge::Legend("Tab".into()),
                Some(0x010d) => KeyBadge::Legend("Caps".into()),
                Some(0x010e | 0x0115) => KeyBadge::Legend("Shift".into()),
                Some(0x010f | 0x0114) => KeyBadge::Legend("Ctrl".into()),
                Some(0x0110 | 0x0113) => KeyBadge::Legend("Win".into()),
                Some(0x0111 | 0x0112) => KeyBadge::Legend("Alt".into()),
                Some(0x0116) => KeyBadge::Legend("Ins".into()),
                Some(0x0117) => KeyBadge::Legend("Del".into()),
                Some(0x011e) => KeyBadge::Legend("\\ |".into()),
                _ => KeyBadge::Icon(native_key_icon(target)),
            }
        }
        KeyTarget::Grid(_) => KeyBadge::Icon(native_key_icon(target)),
    }
}

/// One callout badge above or beside its key (see [`callout_layout`]): shows
/// the assigned action's glyph with an accent-tinted border when customized, or
/// the key's own semantic glyph / short legend when resting on its native
/// function.
#[derive(IntoElement)]
struct KeyCallout {
    slot: KeySlot,
    card: CardRect,
    highlighted: bool,
    studio_mode: bool,
    view: Entity<FunctionRowView>,
}

impl RenderOnce for KeyCallout {
    #[expect(
        clippy::too_many_lines,
        reason = "renders one positioned keyboard callout pill with Studio drag and draw-line handlers"
    )]
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let pal = theme::palette(cx);
        let idx = self.slot.idx;
        let studio_mode = self.studio_mode;
        let key_id = encode_key_target(&self.slot.target);
        let CardRect { left, top, width } = self.card;
        let view_hover = self.view.clone();
        let view_click = self.view.clone();
        let view_drag = self.view.clone();
        let view_line = self.view.clone();
        let view_reset = self.view;
        let k_drag = key_id.clone();
        let k_line = key_id.clone();
        let k_reset = key_id;
        let card_anchor = (left + width * 0.5, top + KEY_CALLOUT_H * 0.5);
        let highlighted = self.highlighted;
        let is_mode_key = matches!(self.slot.target, KeyTarget::ModeKey(_));
        let customized = self.slot.bound && !is_mode_key;
        let summary = self.slot.summary();
        let tooltip = summary.clone();
        let icon_color = if highlighted || (is_mode_key && self.slot.bound) {
            pal.accent
        } else if customized {
            pal.text_primary
        } else {
            pal.text_muted
        };
        let text_color = if highlighted || (is_mode_key && self.slot.bound) {
            pal.text_accent
        } else if customized {
            pal.text_primary
        } else {
            pal.text_muted
        };
        let border_color = if highlighted || (is_mode_key && self.slot.bound) {
            pal.accent
        } else if customized {
            pal.accent.opacity(0.5)
        } else {
            pal.border
        };
        let fill = if highlighted || (is_mode_key && self.slot.bound) {
            theme::accent_tint_for(pal.accent)
        } else if customized {
            pal.control
        } else {
            pal.panel
        };

        let badge = if customized {
            svg()
                .path(self.slot.binding_icon)
                .size(px(KEY_CALLOUT_ICON.min(width - 8.)))
                .flex_none()
                .text_color(icon_color)
                .into_any_element()
        } else {
            let physical_layout = AppState::try_read(cx)
                .and_then(AppState::current_record)
                .and_then(|record| record.physical_layout);
            match native_key_badge(&self.slot.target, &self.slot.label, physical_layout) {
                KeyBadge::Icon(icon) => svg()
                    .path(icon)
                    .size(px(KEY_CALLOUT_ICON.min(width - 8.)))
                    .flex_none()
                    .text_color(icon_color)
                    .into_any_element(),
                KeyBadge::Legend(legend) => div()
                    .max_w(px((width - 4.).max(16.)))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_caption()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(text_color)
                    .child(legend)
                    .into_any_element(),
            }
        };

        div()
            .id(("key-callout", idx))
            .debug_selector(move || format!("key-callout-{idx}"))
            .role(Role::Button)
            .aria_label(summary)
            .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
            .absolute()
            .top(px(top))
            .left(px(left))
            .w(px(width))
            .h(px(KEY_CALLOUT_H))
            .flex()
            .justify_center()
            .items_center()
            .overflow_hidden()
            .rounded(pal.control_radius)
            .border_1()
            .border_color(border_color)
            .bg(fill)
            .cursor_pointer()
            .when(!studio_mode, |el| el.pressable_fill(highlighted, pal))
            .child(badge)
            .when(studio_mode, |el| {
                el.on_mouse_down(GpuiMouseButton::Left, move |event, _, cx| {
                    if view_drag.read(cx).is_studio_place_armed() {
                        return;
                    }
                    cx.stop_propagation();
                    if event.modifiers.alt {
                        view_line.update(cx, |v, vcx| {
                            v.start_studio_draw_line(
                                k_line.clone(),
                                card_anchor,
                                event.position,
                                vcx,
                            );
                        });
                    } else {
                        view_drag.update(cx, |v, vcx| {
                            v.start_studio_card_drag(k_drag.clone(), vcx);
                        });
                    }
                })
                .on_mouse_down(GpuiMouseButton::Right, move |_, _, cx| {
                    if view_reset.read(cx).is_studio_place_armed() {
                        return;
                    }
                    cx.stop_propagation();
                    view_reset.update(cx, |v, vcx| v.reset_studio_key(k_reset.clone(), vcx));
                })
            })
            .on_hover(move |hovered, _window, cx| {
                view_hover.update(cx, |v, vcx| v.update_key_hover(idx, *hovered, vcx));
            })
            .on_click(move |_ev, _window, cx| {
                if !studio_mode {
                    view_click.update(cx, |v, vcx| v.click_key(idx, vcx));
                }
            })
    }
}

/// Interactive click target over a programmable keycap on the photo: draws a
/// subtle accent dot when customized at rest, and a full Fluent accent ring
/// when hovered or selected.
fn key_click_target(
    slot: KeySlot,
    highlighted: bool,
    studio_mode: bool,
    (img_w, img_h): (f32, f32),
    pal: Palette,
    view: &Entity<FunctionRowView>,
) -> impl IntoElement {
    let idx = slot.idx;
    let key_id = encode_key_target(&slot.target);
    let k_drag = key_id.clone();
    let k_reset = key_id;
    let x_frac = slot.x_frac;
    let y_frac = slot.y_frac;
    let customized = slot.bound && !matches!(slot.target, KeyTarget::ModeKey(_));
    let view_hover = view.clone();
    let view_click = view.clone();
    let view_drag = view.clone();
    let view_reset = view.clone();
    let left = key_target_left_px(x_frac, img_w, KEY_TARGET_W);
    let top = key_target_top_px(y_frac, img_h, KEY_TARGET_H);

    div()
        .id(("key-target", idx))
        .debug_selector(move || format!("key-target-{idx}"))
        .absolute()
        .top(px(top))
        .left(px(left))
        .w(px(KEY_TARGET_W))
        .h(px(KEY_TARGET_H))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .when(highlighted, |el| {
            el.child(
                div()
                    .w_full()
                    .h_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .w(px(KEY_HOTSPOT_DOT))
                            .h(px(KEY_HOTSPOT_DOT))
                            .rounded_full()
                            .border_1()
                            .border_color(pal.accent)
                            .bg(pal.accent),
                    )
                    .rounded_full()
                    .border_1()
                    .border_color(theme::accent_tint_hover_for(pal.accent))
                    .bg(theme::accent_tint_for(pal.accent)),
            )
        })
        .when(!highlighted && (customized || studio_mode), |el| {
            el.child(
                div()
                    .w(px(if studio_mode { 10. } else { KEY_BOUND_DOT }))
                    .h(px(if studio_mode { 10. } else { KEY_BOUND_DOT }))
                    .rounded_full()
                    .border_1()
                    .border_color(pal.accent)
                    .bg(if studio_mode { pal.panel } else { pal.accent }),
            )
        })
        .when(studio_mode, |el| {
            el.on_mouse_down(GpuiMouseButton::Left, move |_, _, cx| {
                if view_drag.read(cx).is_studio_place_armed() {
                    return;
                }
                cx.stop_propagation();
                view_drag.update(cx, |v, vcx| v.start_studio_anchor_drag(k_drag.clone(), vcx));
            })
            .on_mouse_down(GpuiMouseButton::Right, move |_, _, cx| {
                if view_reset.read(cx).is_studio_place_armed() {
                    return;
                }
                cx.stop_propagation();
                view_reset.update(cx, |v, vcx| v.reset_studio_key(k_reset.clone(), vcx));
            })
        })
        .on_hover(move |hovered, _window, cx| {
            view_hover.update(cx, |v, vcx| v.update_key_hover(idx, *hovered, vcx));
        })
        .on_click(move |_ev, _window, cx| {
            if !studio_mode {
                view_click.update(cx, |v, vcx| v.click_key(idx, vcx));
            }
        })
}

/// What an unbound key does, as its binding line reads: a keyboard key keeps
/// its own function, the way the panel's Native function row puts it - not
/// "Off", which reads as if every key were switched off; a keypad grid key
/// has no function of its own and does nothing until something is bound.
fn unbound_binding(target: &KeyTarget) -> (SharedString, &'static str) {
    match target {
        // A G-key or M key OpenLogi runs has no onboard action left.
        KeyTarget::Grid(_) | KeyTarget::GKey(_) | KeyTarget::ModeKey(_) => {
            (tr!("common.off"), action_icon_path(&Action::None))
        }
        KeyTarget::Control(button) => {
            if let Some(action) = button.cid().and_then(Cid::stock_action) {
                (localized_action_label(&action), action_icon_path(&action))
            } else {
                (tr!("keyboard.native_function"), NATIVE_FUNCTION_ICON)
            }
        }
        KeyTarget::FunctionKey(_) => (tr!("keyboard.native_function"), NATIVE_FUNCTION_ICON),
    }
}

/// The panel row that removes a key's assignment: back to its stock or native
/// function, or - for a G-key or M key OpenLogi runs, which has none left -
/// off.
fn resting_row(target: &KeyTarget) -> (SharedString, &'static str) {
    match target {
        KeyTarget::GKey(_) | KeyTarget::ModeKey(_) => unbound_binding(target),
        KeyTarget::Control(button) => {
            if let Some(action) = button.cid().and_then(Cid::stock_action) {
                (
                    format!(
                        "{} ({})",
                        localized_action_label(&action),
                        tr!("pointer.device_default")
                    )
                    .into(),
                    action_icon_path(&action),
                )
            } else {
                (tr!("keyboard.native_function"), NATIVE_FUNCTION_ICON)
            }
        }
        KeyTarget::Grid(_) | KeyTarget::FunctionKey(_) => {
            (tr!("keyboard.native_function"), NATIVE_FUNCTION_ICON)
        }
    }
}

fn keyboard_leader_canvas(
    layout: &CalloutLayout,
    selected: Option<usize>,
    hovered: Option<usize>,
    image_left: f32,
    img_w: f32,
    img_h: f32,
    studio_overlay: Option<StudioOverlayState>,
) -> impl IntoElement {
    let leaders = layout.leaders.clone();
    canvas(
        move |_bounds, _, _| (leaders, selected, hovered, studio_overlay),
        move |bounds, payload, window, app| {
            let (leaders, selected, hovered, studio_overlay) = payload;
            let pal = theme::palette(app);
            paint_keyboard_leaders(bounds, &leaders, selected, hovered, pal, window);
            if let Some(overlay) = studio_overlay {
                paint_studio_overlays(
                    bounds,
                    point(px(image_left), px(CALLOUT_BAND_H)),
                    img_w,
                    img_h,
                    &overlay,
                    pal,
                    window,
                );
            }
        },
    )
    .absolute()
    .inset_0()
    .w(px(layout.pane_w))
    .h(px(layout.pane_h))
}

fn paint_keyboard_leaders(
    bounds: Bounds<gpui::Pixels>,
    leaders: &[Vec<(f32, f32)>],
    selected: Option<usize>,
    hovered: Option<usize>,
    pal: Palette,
    window: &mut Window,
) {
    for (idx, corners) in leaders.iter().enumerate() {
        let highlighted = key_is_highlighted(idx, selected, hovered);
        let mut path = PathBuilder::stroke(if highlighted { px(2.) } else { px(1.) });
        for (i, &(x, y)) in corners.iter().enumerate() {
            let corner = bounds.origin + point(px(x), px(y));
            if i == 0 {
                path.move_to(corner);
            } else {
                path.line_to(corner);
            }
        }
        if let Ok(path) = path.build() {
            let color = if highlighted {
                pal.accent
            } else if pal.is_high_contrast {
                pal.text_muted
            } else {
                pal.text_muted.opacity(0.45)
            };
            window.paint_path(path, color);
        }
    }
}

fn next_selection_after_click(current: Option<usize>, clicked: usize) -> Option<usize> {
    (current != Some(clicked)).then_some(clicked)
}

fn key_is_highlighted(idx: usize, selected: Option<usize>, hovered: Option<usize>) -> bool {
    selected == Some(idx) || hovered == Some(idx)
}

fn key_target_left_px(x_frac: f32, img_w: f32, target_w: f32) -> f32 {
    (x_frac * img_w - target_w / 2.0).clamp(0.0, img_w - target_w)
}

fn key_target_top_px(y_frac: f32, img_h: f32, target_h: f32) -> f32 {
    (y_frac * img_h - target_h / 2.0).clamp(0.0, img_h - target_h)
}

fn binding_after_pick(current: Option<&Action>, picked: Action) -> Option<Action> {
    (current != Some(&picked)).then_some(picked)
}

/// Docked Fluent 2 inspector panel for the selected key: renders the key's
/// header, profile status, live search filter, reset/native row, and strictly
/// clipped full-height scrollable action catalog.
impl FunctionRowView {
    #[expect(
        clippy::too_many_lines,
        reason = "composes docked Fluent 2 header, search box, native reset row, and filtered catalog"
    )]
    fn config_panel(
        &self,
        selected_idx: usize,
        slots: &[KeySlot],
        view: &Entity<Self>,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let pal = theme::palette(cx);
        let slot = &slots[selected_idx];
        let target = slot.target.clone();
        let key_name = slot.label.clone();

        let state = AppState::try_read(cx);
        let can_long_press = matches!(target.stored_as(), StoredAs::Device(_))
            && state.is_some_and(|s| s.binding_layer() == BindingLayer::Normal);
        let full_binding = match target.stored_as() {
            StoredAs::Device(button) if can_long_press => {
                state.and_then(|s| s.current_full_binding(button))
            }
            _ => None,
        };
        let active_long_press = match full_binding {
            Some(Binding::LongPress(lp)) => Some(lp),
            _ => None,
        };
        let editor_long_press_arm = active_long_press.is_some().then_some(self.long_press_arm);

        self.active_lp_button
            .set(match (target.stored_as(), active_long_press.is_some()) {
                (StoredAs::Device(button), true) => Some(button),
                _ => None,
            });

        // If an editor is active, render it instead of the list.
        if !matches!(self.editor, EditorState::Closed) {
            return super::editors::editor_card(
                target,
                key_name,
                &self.editor,
                (self.is_recording_shortcut(), self.shortcut_record_focus()),
                editor_long_press_arm,
                view,
                pal,
            );
        }

        if let Some(panel) =
            state.and_then(|state| profile_key_panel(state, &target, &key_name, view, &pal))
        {
            return panel;
        }
        let current = if let Some(lp) = &active_long_press {
            let arm_action = match self.long_press_arm {
                LongPressArm::Short => lp.short(),
                LongPressArm::Long => lp.long(),
            };
            (*arm_action != Action::None).then(|| arm_action.clone())
        } else {
            state.and_then(|state| selected_key_action(state, &target))
        };
        let effective = state.and_then(|state| bound_action(state, &target));
        let has_app_override = match target.stored_as() {
            StoredAs::Device(button) if state.is_some_and(|s| s.editing_app().is_some()) => state
                .and_then(AppState::editing_app_overrides)
                .is_some_and(|ov| ov.contains_key(&button)),
            _ => false,
        };
        let uses_default = if state.is_some_and(|s| s.editing_app().is_some())
            && matches!(target.stored_as(), StoredAs::Device(_))
        {
            !has_app_override
        } else {
            active_long_press.is_none() && current.is_none()
        };
        let app = state.and_then(|state| binding_app(state, &target));
        let status = key_inspector_status(app.as_deref(), !uses_default, effective.is_some());
        let query = self
            .action_search
            .as_ref()
            .map_or_else(String::new, |s| s.read(cx).value().trim().to_lowercase());
        let normal_layer = state.is_none_or(|s| s.binding_layer() == BindingLayer::Normal);

        let view_for_pick = view.clone();
        let target_for_pick = target.clone();
        let current_for_pick = current.clone();
        let on_pick: PickFn = Rc::new(move |action, _window, cx| {
            let next = if editor_long_press_arm.is_some() {
                Some(action)
            } else {
                binding_after_pick(current_for_pick.as_ref(), action)
            };
            AppState::apply(cx, |state| {
                commit_key_action_with_arm(state, &target_for_pick, next, editor_long_press_arm)
            });
            view_for_pick.update(cx, |_, vcx| vcx.notify());
        });

        let mut rows = Vec::new();
        if let Some(banner) = crate::ui::safety::pending_safety_revert_banner(pal, cx) {
            rows.push(v_flex().px_2().pb_2().child(banner));
        }
        if let KeyTarget::Control(button) = target {
            let tier = warning_tier_for_button(button);
            if let Some(infobar) = crate::ui::safety::control_warning_infobar(tier, pal) {
                rows.push(
                    v_flex()
                        .px_2()
                        .pb_2()
                        .gap_1()
                        .child(infobar)
                        .when(tier != WarningTier::None, |box_| {
                            box_.child(crate::ui::safety::panic_chord_hint(pal))
                        }),
                );
            }
            if let Some(conflict) = disable_keys_conflict_infobar(state, button, pal) {
                rows.push(v_flex().px_2().pb_2().child(conflict));
            }
        }
        if let StoredAs::Device(button) = target.stored_as()
            && can_long_press
        {
            rows.push(v_flex().px_2().pb_2().child(long_press_mode_section(
                button,
                active_long_press.as_ref(),
                effective.as_ref(),
                self.long_press_arm,
                self.long_press_ms_input.as_ref(),
                view,
                pal,
            )));
        }
        // Unbound is not a catalog action. A control rests on its firmware
        // function (#1172); a function key rests on the key itself. The row
        // clears the assignment, inheriting the device default in an app profile.
        let (resting, resting_icon) = resting_row(&target);
        let resting_label = if app.is_some() {
            tr!("profiles.use_the_default_profile")
        } else {
            resting
        };
        if active_long_press.is_none()
            && (query.is_empty() || resting_label.to_lowercase().contains(&query))
        {
            let view_for_native = view.clone();
            let target_for_native = target.clone();
            rows.push(
                v_flex().child(
                    MenuRow::new("panel-native")
                        .debug_selector(|| "key-panel-native".into())
                        .selected(uses_default)
                        .role(Role::MenuItem)
                        .child(
                            h_flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    svg()
                                        .path(resting_icon)
                                        .size_4()
                                        .flex_none()
                                        .text_color(pal.text_muted),
                                )
                                .child(div().child(resting_label)),
                        )
                        .when(uses_default, |row| {
                            row.child(
                                div()
                                    .debug_selector(|| "key-panel-native-check".into())
                                    .flex_none()
                                    .size_3()
                                    .child(Icon::new(IconName::Check).size_3().text_color(pal.accent)),
                            )
                        })
                        .on_click(move |_ev, _window, cx| {
                            AppState::apply(cx, |state| {
                                commit_key_action(state, &target_for_native, None)
                            });
                            view_for_native.update(cx, |_, vcx| vcx.notify());
                        }),
                ),
            );
        }

        let flow_peer_actions = crate::features::binding_editor::paired_flow_peer_actions(cx);
        let has_sensor_3d = crate::features::binding_editor::current_device_has_sensor_3d(cx);
        let catalog_rows = panel_action_rows(
            &target,
            current.as_ref(),
            &query,
            normal_layer,
            active_long_press.is_some(),
            has_sensor_3d,
            &flow_peer_actions,
            &on_pick,
            view,
            &pal,
        );
        let no_matches = rows.is_empty() && catalog_rows.is_empty();
        rows.extend(catalog_rows);
        if no_matches {
            rows.push(
                v_flex().px_2().py_3().child(
                    div()
                        .text_body()
                        .text_color(pal.text_muted)
                        .child(tr!("actions.no_actions_found")),
                ),
            );
        }

        let reset_label = (!uses_default).then(|| {
            if app.is_some() {
                tr!("profiles.use_the_default_profile")
            } else {
                tr!("profiles.reset_to_factory_default")
            }
        });
        let apply_all_target = match target.stored_as() {
            StoredAs::Device(button)
                if normal_layer && state.is_some_and(|s| s.app_profiles().next().is_some()) =>
            {
                let applied_count = state.and_then(|s| s.last_applied_to_all_apps_count(button));
                Some((button, applied_count))
            }
            _ => None,
        };

        v_flex()
            .debug_selector(|| "key-config-panel".into())
            .w_full()
            .h_full()
            .min_h_0()
            .overflow_hidden()
            .bg(pal.panel)
            .child(docked_key_header(
                &key_name,
                &status,
                &target,
                reset_label,
                apply_all_target,
                self.action_search.as_ref(),
                view,
                &pal,
            ))
            .child(editor_fill_scroll_list("key-panel-scroll", rows))
    }
}

fn key_inspector_status(app: Option<&str>, overridden: bool, bound: bool) -> SharedString {
    match (app, overridden, bound) {
        (Some(app), true, _) => tr!("actions.overridden_in_app", app => app.to_owned()),
        (Some(_), false, _) => tr!("profiles.inherited_from_default"),
        (None, _, true) => tr!("profiles.customized"),
        (None, _, false) => tr!("pointer.device_default"),
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "docked key header renders title, status, reset, apply-to-all-apps, and live search filter"
)]
fn docked_key_header(
    key_name: &SharedString,
    status: &SharedString,
    target: &KeyTarget,
    reset_label: Option<SharedString>,
    apply_all_target: Option<(ButtonId, Option<usize>)>,
    search: Option<&Entity<InputState>>,
    view: &Entity<FunctionRowView>,
    pal: &Palette,
) -> gpui::Div {
    let view_back = view.clone();
    let key_icon = native_key_icon(target);
    let target_for_reset = target.clone();
    let view_for_reset = view.clone();
    let view_for_apply_all = view.clone();
    v_flex()
        .flex_shrink_0()
        .w_full()
        .px_4()
        .pt_3()
        .pb_3()
        .gap_2()
        .border_b_1()
        .border_color(pal.border)
        .child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .child(
                    Button::new("key-inspector-back")
                        .debug_selector(|| "key-inspector-back".into())
                        .ghost()
                        .compact()
                        .icon(IconName::ChevronLeft)
                        .label(tr!("device.keys"))
                        .on_click(move |_, _, cx| {
                            view_back.update(cx, |v, vcx| v.select_key(None, vcx));
                        }),
                )
                .child(
                    svg()
                        .path(key_icon)
                        .size_4()
                        .flex_none()
                        .text_color(pal.text_muted),
                ),
        )
        .child(
            v_flex()
                .gap_0p5()
                .child(div().text_heading().child(key_name.clone()))
                .child(
                    div()
                        .text_caption()
                        .text_color(pal.text_muted)
                        .child(status.clone()),
                ),
        )
        .when_some(reset_label, |header, label| {
            header.child(
                control_button("key-inspector-reset")
                    .debug_selector(|| "key-inspector-reset".into())
                    .w_full()
                    .icon(IconName::Undo)
                    .label(label)
                    .on_click(move |_, _, cx| {
                        AppState::apply(cx, |state| {
                            commit_key_action(state, &target_for_reset, None)
                        });
                        view_for_reset.update(cx, |_, vcx| vcx.notify());
                    }),
            )
        })
        .when_some(apply_all_target, |header, (button, applied_count)| {
            header
                .child(
                    control_button("key-inspector-apply-all-apps")
                        .debug_selector(|| "key-inspector-apply-all-apps".into())
                        .w_full()
                        .outline()
                        .label(tr!("classic_gems.apply_to_all_apps"))
                        .on_click(move |_, _, cx| {
                            AppState::apply(cx, |state| state.apply_binding_to_all_apps(button).1);
                            view_for_apply_all.update(cx, |_, vcx| vcx.notify());
                        }),
                )
                .when_some(applied_count, |col, count| {
                    col.child(
                        div()
                            .debug_selector(|| "key-inspector-applied-all-apps".into())
                            .text_caption()
                            .text_color(pal.text_muted)
                            .child(tr!(
                                "classic_gems.applied_to_all_apps",
                                count => count.to_string()
                            )),
                    )
                })
        })
        .when_some(search, |header, search_input| {
            header.child(
                div().debug_selector(|| "key-panel-search".into()).child(
                    control_input(search_input)
                        .cleanable(true)
                        .prefix(IconName::Search),
                ),
            )
        })
}

/// The app profile `target` binds in: the open one for a per-device key,
/// which binds inside it like a mouse button; none for an F-row trigger,
/// which binds across apps.
fn binding_app(state: &AppState, target: &KeyTarget) -> Option<String> {
    match target.stored_as() {
        StoredAs::Device(_) => state.editing_app().map(|app| profile_name(state, app)),
        StoredAs::Global(_) => None,
    }
}

/// The panel of M1-M3 in profile mode, or `None` for any other key: they
/// bind nothing, they switch which profile G1-G5 run, selecting one edits
/// that profile's G-keys, and the panel names the profile.
fn profile_key_panel(
    state: &AppState,
    target: &KeyTarget,
    key_name: &SharedString,
    view: &Entity<FunctionRowView>,
    pal: &Palette,
) -> Option<gpui::Div> {
    let profile = profile_key(target, state.current_gaming_keys()?.mode)?;
    let name = state.current_g_key_profile_name(profile).map(str::to_owned);
    // A named profile reads as its key and its name: "M2 · Work".
    let title: SharedString = name.as_ref().map_or_else(
        || key_name.clone(),
        |name| format!("{key_name} · {name}").into(),
    );
    let status = tr!("keyboard.g_key_profiles");
    let rename = control_button("g-key-profile-rename")
        .outline()
        .label(tr!("keyboard.set_profile_name", profile => profile.label()))
        .on_click(move |_, window, cx| {
            gaming::open_profile_name_dialog(window, cx, profile, name.clone().unwrap_or_default());
        });
    let panel =
        v_flex()
            .w_full()
            .h_full()
            .min_h_0()
            .overflow_hidden()
            .bg(pal.panel)
            .child(docked_key_header(
                &title, &status, target, None, None, None, view, pal,
            ))
            .child(
                v_flex()
                    .p_4()
                    .gap_3()
                    .child(div().text_caption().text_color(pal.text_muted).child(
                        tr!("keyboard.g_key_profile_description", profile => profile.label()),
                    ))
                    .child(rename),
            );
    Some(panel)
}

fn disable_key_for_cid(cid: Cid) -> Option<DisableKey> {
    match cid.raw() {
        0x010d => Some(DisableKey::CapsLock),
        0x0110 | 0x0113 => Some(DisableKey::WindowsCommand),
        0x0116 => Some(DisableKey::Insert),
        _ => None,
    }
}

/// Fluent 2 `Caution` `InfoBar` shown when the selected hardware key is
/// currently locked out in firmware via HID++ `0x4521 DisableKeys`, offering a
/// one-click re-enable action.
fn disable_keys_conflict_infobar(
    state: Option<&AppState>,
    button: ButtonId,
    pal: Palette,
) -> Option<gpui::Div> {
    let state = state?;
    let dk = disable_key_for_cid(button.cid()?)?;
    let device_key = state.current_record()?.device_key();
    let Load::Ready(dk_state) = state.disable_keys_load_for(&device_key) else {
        return None;
    };
    let active_disabled = dk_state.disabled & dk_state.supported;
    if !active_disabled.contains(dk.mask()) {
        return None;
    }
    let controls_enabled = state.disable_keys_controls_enabled(&device_key);
    let next_mask = dk_state.disabled & !dk.mask();
    let caution = pal.status_warning;
    Some(
        v_flex()
            .w_full()
            .gap_2()
            .rounded(pal.control_radius)
            .border_1()
            .border_color(caution)
            .bg(pal.control)
            .p_2p5()
            .child(
                h_flex()
                    .items_start()
                    .gap_2()
                    .child(
                        Icon::new(IconName::TriangleAlert)
                            .size_3p5()
                            .flex_none()
                            .text_color(caution),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_caption()
                            .text_color(pal.text_primary)
                            .child(tr!("keyboard.disable_keys_conflict")),
                    ),
            )
            .child(
                h_flex().w_full().justify_end().child(
                    control_button("key-disable-keys-reenable")
                        .outline()
                        .disabled(!controls_enabled)
                        .label(tr!("keyboard.reenable_key"))
                        .on_click(move |_, _, cx| {
                            AppState::update_disable_keys(cx, next_mask);
                        }),
                ),
            ),
    )
}

/// Parse a user-entered millisecond hold duration (e.g. `"420"` or `"420 ms"`),
/// clamping into `MIN_LONG_PRESS_THRESHOLD_MS..=MAX_LONG_PRESS_THRESHOLD_MS`.
pub(crate) fn parse_hold_duration_ms(raw: &str) -> Option<u16> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let digits = trimmed
        .strip_suffix("ms")
        .or_else(|| trimmed.strip_suffix("MS"))
        .unwrap_or(trimmed)
        .trim();
    let parsed: u32 = digits.parse().ok()?;
    let clamped = parsed.clamp(
        u32::from(MIN_LONG_PRESS_THRESHOLD_MS),
        u32::from(MAX_LONG_PRESS_THRESHOLD_MS),
    );
    u16::try_from(clamped).ok()
}

/// Stage 4 `Single action` | `Tap & long press` segmented mode selector plus
/// `Short tap` / `Long press` arm cards, 7 preset hold-duration pills
/// (`150..=1500 ms`), and custom `1 ms` hold input (`150..=3000 ms`).
#[expect(
    clippy::too_many_lines,
    reason = "declarative GPUI layout for Single vs Tap & long press mode selector and hold duration controls"
)]
fn long_press_mode_section(
    button: ButtonId,
    long_press: Option<&openlogi_core::binding::LongPressBinding>,
    current_single: Option<&Action>,
    active_arm: LongPressArm,
    custom_ms_input: Option<&Entity<InputState>>,
    view: &Entity<FunctionRowView>,
    pal: Palette,
) -> gpui::Div {
    let is_long_press = long_press.is_some();
    let seed_short = current_single.cloned().unwrap_or(Action::None);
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
                    Pill::new("key-mode-single", tr!("actions.single_action"))
                        .selected(!is_long_press)
                        .on_click(move |_, _, cx| {
                            AppState::apply(cx, |state| state.convert_binding_to_single(button));
                            view_single.update(cx, |v, vcx| {
                                v.set_long_press_arm(LongPressArm::Short, vcx);
                            });
                        }),
                )
                .child(
                    Pill::new("key-mode-long-press", tr!("actions.tap_and_long_press"))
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
                            view_lp.update(cx, |_, vcx| vcx.notify());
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
                                .id("key-lp-arm-short")
                                .flex_1()
                                .min_w_0()
                                .p_2()
                                .gap_0p5()
                                .rounded(pal.control_radius)
                                .border_1()
                                .border_color(if active_arm == LongPressArm::Short {
                                    pal.accent
                                } else {
                                    pal.border
                                })
                                .bg(if active_arm == LongPressArm::Short {
                                    theme::accent_tint_for(pal.accent)
                                } else {
                                    pal.panel
                                })
                                .cursor_pointer()
                                .child(
                                    div()
                                        .text_caption()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(if active_arm == LongPressArm::Short {
                                            pal.text_accent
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
                                    view_short.update(cx, |v, vcx| {
                                        v.set_long_press_arm(LongPressArm::Short, vcx);
                                    });
                                }),
                        )
                        .child(
                            v_flex()
                                .id("key-lp-arm-long")
                                .flex_1()
                                .min_w_0()
                                .p_2()
                                .gap_0p5()
                                .rounded(pal.control_radius)
                                .border_1()
                                .border_color(if active_arm == LongPressArm::Long {
                                    pal.accent
                                } else {
                                    pal.border
                                })
                                .bg(if active_arm == LongPressArm::Long {
                                    theme::accent_tint_for(pal.accent)
                                } else {
                                    pal.panel
                                })
                                .cursor_pointer()
                                .child(
                                    div()
                                        .text_caption()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(if active_arm == LongPressArm::Long {
                                            pal.text_accent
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
                                    view_long.update(cx, |v, vcx| {
                                        v.set_long_press_arm(LongPressArm::Long, vcx);
                                    });
                                }),
                        ),
                )
                .child({
                    let is_custom_ms = !LONG_PRESS_PRESET_THRESHOLDS_MS.contains(&current_ms);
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
                                        .debug_selector(|| "key-lp-active-ms".into())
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
                                            pal.text_accent
                                        } else {
                                            pal.text_primary
                                        })
                                        .child(format!("{current_ms} ms")),
                                ),
                        )
                        .child(h_flex().w_full().min_w_0().flex_wrap().gap_1().children(
                            LONG_PRESS_PRESET_THRESHOLDS_MS.into_iter().map(|ms| {
                                let short_c = short_action.clone();
                                let long_c = long_action.clone();
                                Pill::new(("key-lp-ms", usize::from(ms)), format!("{ms} ms"))
                                    .selected(current_ms == ms)
                                    .on_click(move |_, _, cx| {
                                        let s = short_c.clone();
                                        let l = long_c.clone();
                                        AppState::apply(cx, move |state| {
                                            state.commit_long_press_binding(button, s, l, Some(ms))
                                        });
                                    })
                            }),
                        ))
                        .when_some(custom_ms_input, |col, input| {
                            let input_for_apply = input.clone();
                            let short_for_apply = short_action.clone();
                            let long_for_apply = long_action.clone();
                            let view_for_apply = view.clone();
                            col.child(
                                h_flex()
                                    .w_full()
                                    .min_w_0()
                                    .items_center()
                                    .gap_1p5()
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .debug_selector(|| "key-lp-custom-input".into())
                                            .child(control_input(input)),
                                    )
                                    .child(
                                        control_button("key-lp-custom-apply")
                                            .debug_selector(|| "key-lp-custom-apply".into())
                                            .outline()
                                            .label(tr!("actions.hold_duration_apply"))
                                            .on_click(move |_, window, cx| {
                                                if let Some(ms) = parse_hold_duration_ms(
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
        })
}

fn keyboard_held_actions(
    is_device_target: bool,
    normal_layer: bool,
    in_long_press: bool,
) -> &'static [Action] {
    const BOTH: [Action; 2] = [Action::GShift, Action::DpiShift];
    const DPI_ONLY: [Action; 1] = [Action::DpiShift];
    if !is_device_target || in_long_press {
        return &[];
    }
    if normal_layer { &BOTH } else { &DPI_ONLY }
}

fn power_user_catalog(
    offer_hold_modifier: bool,
) -> Vec<(PowerUserKind, SharedString, &'static str)> {
    let mut actions: Vec<(PowerUserKind, SharedString, &'static str)> = vec![(
        PowerUserKind::CustomShortcut,
        tr!("action_ring.custom_shortcut"),
        "action-icons/keyboard.svg",
    )];
    if offer_hold_modifier {
        actions.push((
            PowerUserKind::HoldModifier,
            tr!("actions.hold_modifier"),
            "action-icons/keyboard.svg",
        ));
    }
    actions.extend([
        (
            PowerUserKind::ModifiedClick,
            tr!("actions.modified_click"),
            "action-icons/mouse-pointer-click.svg",
        ),
        (
            PowerUserKind::OpenApplication,
            tr!("action_ring.open_application_or_folder"),
            "action-icons/grid-3x3.svg",
        ),
        (
            PowerUserKind::TypeText,
            tr!("actions.type_text"),
            "action-icons/keyboard.svg",
        ),
    ]);
    if cfg!(target_os = "macos") {
        actions.push((
            PowerUserKind::RunAppleScript,
            tr!("actions.run_applescript"),
            "action-icons/terminal.svg",
        ));
    }
    actions.extend([
        (
            PowerUserKind::RunShellCommand,
            tr!("actions.run_shell_command"),
            "action-icons/terminal.svg",
        ),
        (
            PowerUserKind::Workflow,
            tr!("actions.workflow"),
            "action-icons/list-checks.svg",
        ),
    ]);
    actions
}

/// The action rows + a Power User section, filtered live by `query`.
#[expect(
    clippy::too_many_arguments,
    reason = "catalog rows need target, active layer, long-press context, sensor_3d capability, search query, and callbacks"
)]
fn panel_action_rows(
    target: &KeyTarget,
    current: Option<&Action>,
    query: &str,
    normal_layer: bool,
    in_long_press: bool,
    has_sensor_3d: bool,
    flow_peer_actions: &[Action],
    on_pick: &PickFn,
    view: &Entity<FunctionRowView>,
    pal: &Palette,
) -> Vec<gpui::Div> {
    // A function key binds globally, so the agent cannot tell which keyboard
    // pressed it; every other target belongs to its device.
    let is_device_target = matches!(target.stored_as(), StoredAs::Device(_));
    let mut hidden: Vec<Action> = match target {
        KeyTarget::FunctionKey(_) => Action::NEEDS_FIRING_DEVICE.to_vec(),
        _ => Vec::new(),
    };
    if !has_sensor_3d && !hidden.contains(&Action::PresenterAirMouse) {
        hidden.push(Action::PresenterAirMouse);
    }
    let mut combined_extra =
        keyboard_held_actions(is_device_target, normal_layer, in_long_press).to_vec();
    for peer_action in flow_peer_actions {
        if !combined_extra.contains(peer_action) {
            combined_extra.push(peer_action.clone());
        }
    }
    let mut children = action_rows_with(
        "panel-action",
        current,
        query,
        ActionOffer {
            extra: &combined_extra,
            hidden: &hidden,
        },
        on_pick,
        *pal,
    );

    let power_heading = tr!("actions.power_user").to_string();
    let heading_matches = power_heading.to_lowercase().contains(query);
    let filtered_power: Vec<(usize, PowerUserKind, SharedString, &'static str)> =
        power_user_catalog(is_device_target && !in_long_press)
            .into_iter()
            .enumerate()
            .filter(|(_, (_, label, _))| {
                query.is_empty() || heading_matches || label.to_lowercase().contains(query)
            })
            .map(|(idx, (kind, label, icon))| (idx, kind, label, icon))
            .collect();

    if !filtered_power.is_empty() {
        children.push(
            v_flex()
                .child(editor_section(power_heading, *pal))
                .children(
                    filtered_power
                        .into_iter()
                        .map(|(idx, kind, label, icon_path)| {
                            let view = view.clone();
                            let row_target = target.clone();
                            let selected = power_user_selected(current, kind);
                            MenuRow::new(format!("panel-power-{idx}"))
                                .debug_selector(move || format!("panel-power-{idx}"))
                                .selected(selected)
                                .role(Role::MenuItem)
                                .aria_label(label.clone())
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
                                .when(selected, |s| {
                                    s.child(
                                        Icon::new(IconName::Check).size_3().text_color(pal.accent),
                                    )
                                })
                                .on_click(move |_ev, _window, cx| {
                                    let row_target = row_target.clone();
                                    view.update(cx, |v, vcx| {
                                        v.open_editor_for_target(kind, row_target, vcx);
                                    });
                                })
                        }),
                ),
        );
    }
    children
}

/// Whether `current` is the action the `kind` editor makes, so its row reads
/// as the key's binding.
fn power_user_selected(current: Option<&Action>, kind: PowerUserKind) -> bool {
    matches!(
        (current, kind),
        (
            Some(
                Action::CustomShortcut(_)
                    | Action::HoldShortcut(_)
                    | Action::TapKeyHoldingModifiers(_)
            ),
            PowerUserKind::CustomShortcut
        ) | (Some(Action::HoldModifier(_)), PowerUserKind::HoldModifier)
            | (Some(Action::ModifiedClick(_)), PowerUserKind::ModifiedClick)
            | (
                Some(Action::OpenApplication(_)),
                PowerUserKind::OpenApplication
            )
            | (Some(Action::TypeText(_)), PowerUserKind::TypeText)
            | (
                Some(Action::RunAppleScript(_)),
                PowerUserKind::RunAppleScript
            )
            | (
                Some(Action::RunShellCommand(_)),
                PowerUserKind::RunShellCommand
            )
            | (Some(Action::Workflow(_)), PowerUserKind::Workflow)
    )
}

/// The keyboard image, or a labeled placeholder when no asset resolved. The
/// element is sized to the PNG's own aspect (see [`keyboard_render_size`]), so
/// the contain-fit paints edge to edge and the marker overlays stay registered.
fn image_or_fallback(
    img_path: Option<std::path::PathBuf>,
    img_w: f32,
    img_h: f32,
    pal: &Palette,
) -> AnyElement {
    match img_path {
        Some(path) if path.exists() => {
            crate::services::assets::ScaledImage::exact(path, img_w, img_h).into_any_element()
        }
        Some(_) | None => div()
            .w(px(img_w))
            .h(px(img_h))
            .rounded(pal.card_radius)
            .border_1()
            .border_color(pal.border)
            .bg(pal.panel)
            .flex()
            .items_center()
            .justify_center()
            .text_color(pal.text_muted)
            .child(tr!("keyboard.no_keyboard_image_available"))
            .into_any_element(),
    }
}

#[cfg(test)]
mod tests;
