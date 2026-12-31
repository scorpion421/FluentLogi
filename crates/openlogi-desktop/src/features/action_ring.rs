//! Windows Fluent 2 Actions Ring Studio: full-bleed master-detail workspace
//! unifying the radial 8-slot stage with the docked right-hand binding
//! inspector used on Mouse Buttons and Keyboard Keys.

mod action_icons;
mod editor;

use crate::ui::theme::FocusRingStyle as _;
use gpui::{
    App, AppContext as _, BoxShadow, Context, Entity, FocusHandle, Focusable, Hsla,
    InteractiveElement, IntoElement, ParentElement, PathPromptOptions, Render, SharedString,
    StatefulInteractiveElement as _, Styled, StyledImage as _, Subscription, Window, div, img,
    point, prelude::FluentBuilder as _, px, svg,
};
use gpui_kit::base::Button as BaseButton;
use gpui_kit::component::{
    Disableable as _, Icon, IconName, Selectable as _,
    button::{Button, ButtonGroup, ButtonVariants as _},
    h_flex,
    input::{InputEvent, InputState},
    menu::{ContextMenuExt as _, PopupMenuItem},
    scroll::ScrollableElement as _,
    tooltip::Tooltip,
    v_flex,
};
use openlogi_core::binding::{
    Action, ActionRingActivationMode, ActionRingConfig, ActionRingEntry, ActionRingIcon,
    ActionRingLayout, ActionRingSize, ActionRingSlot, BareModifiers, KeyCombo, ModifiedClick,
    MouseButton, RingAction, RingSlotAccent, WorkflowStep,
};
use openlogi_ui::action_icons::{ACTIONS_RING_ICON, RING_CANCEL_ICON};
use std::rc::Rc;

use self::action_icons::action_icon_path;
use self::editor::{
    RingInvalidDrafts, RingModifiedClickDraft, RingPowerTool, SlotInspectorContext,
    SlotShortcutError, WorkflowSlotProps, docked_slot_inspector,
};
use crate::features::binding_editor::{
    OpenTargetModeSet, OpenTargetState, Recording, RecordsShortcut, ShortcutRecorder,
    shortcut_placeholder,
};
use crate::features::keyboard::editors::{PowerUserKind, text_editor_placeholder};
use crate::features::workflow_editor::{
    WorkflowDraft, WorkflowEditorCallbacks, WorkflowStepKind, move_step_down, move_step_up,
    remove_step, upsert_step,
};
use crate::state::{AppState, StateEvent, import_custom_icon_to_data_dir};
use crate::ui::action::localized_action_label;
use crate::ui::components::{Pill, Toggle, control_input, stacked_row, toggle_row};
use crate::ui::theme::{self, Palette, PressableStyle as _, SelectableStyle as _, Typography as _};

pub(crate) const PREVIEW_SIZE: f32 = 340.0;
const PREVIEW_RADIUS: f32 = 110.0;
const PREVIEW_SLOT_SIZE: f32 = 52.0;
const STACKED_BREAKPOINT_SHARED_W: f32 = 940.0;
const STACKED_BREAKPOINT_DEVICE_W: f32 = 1100.0;

#[derive(Clone, Debug, PartialEq, Eq)]
struct RingEditScope {
    shared: bool,
    device: Option<String>,
    app: Option<String>,
    sub_ring: Option<String>,
    slot: ActionRingSlot,
    entry: Option<ActionRingEntry>,
}

#[derive(Clone)]
struct DraggedRingSlot {
    slot: ActionRingSlot,
    label: SharedString,
}

impl Render for DraggedRingSlot {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pal = theme::palette(cx);
        h_flex()
            .px_2p5()
            .py_1()
            .rounded(pal.control_radius)
            .border_1()
            .border_color(pal.accent)
            .bg(pal.panel)
            .text_caption()
            .text_color(pal.text_primary)
            .child(self.label.clone())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HotkeyRecordError {
    Unsupported,
    ShiftedSymbol,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RecorderTarget {
    GlobalHotkey,
    SlotShortcut,
}

/// Stateful Actions Ring Studio editor. Ring configuration lives in [`AppState`];
/// this entity owns slot selection, live search/input state, and shortcut recording.
pub struct ActionRingPanel {
    focus_handle: FocusHandle,
    hotkey_focus: FocusHandle,
    slot_shortcut_focus: FocusHandle,
    active_recorder: Option<(RecorderTarget, ShortcutRecorder)>,
    hotkey_error: Option<HotkeyRecordError>,
    icon_import_error: Option<String>,
    confirm_reset_all: bool,
    picker_open: bool,
    icon_gallery_open: bool,
    expanded_tool: Option<RingPowerTool>,
    modified_click_draft: RingModifiedClickDraft,
    invalid: RingInvalidDrafts,
    selected_slot: ActionRingSlot,
    edit_scope: Option<RingEditScope>,
    search_input: Option<Entity<InputState>>,
    custom_label_input: Option<Entity<InputState>>,
    hold_ms_input: Option<Entity<InputState>>,
    application_input: Option<Entity<InputState>>,
    application_target: Option<Entity<OpenTargetState>>,
    shortcut_input: Option<Entity<InputState>>,
    type_text_input: Option<Entity<InputState>>,
    shell_command_input: Option<Entity<InputState>>,
    custom_icon_path_input: Option<Entity<InputState>>,
    sub_ring_name_input: Option<Entity<InputState>>,
    workflow_step_input: Option<Entity<InputState>>,
    workflow_open_target: Option<Entity<OpenTargetState>>,
    workflow_steps: Vec<WorkflowStep>,
    workflow_draft: WorkflowDraft,
    #[expect(dead_code, reason = "held to keep the AppState subscription alive")]
    state_obs: Subscription,
}

impl ActionRingPanel {
    /// Create the editor and repaint it after any config, device, or language change.
    pub fn new(cx: &mut Context<Self>) -> Self {
        let state_obs = AppState::repaint_on(cx, |event| {
            matches!(
                event,
                StateEvent::BindingsChanged(_)
                    | StateEvent::SettingsChanged
                    | StateEvent::DeviceSelected(_)
                    | StateEvent::LanguageChanged
                    | StateEvent::SmartActionsChanged
                    | StateEvent::FlowChanged
            )
        });
        Self {
            focus_handle: cx.focus_handle(),
            hotkey_focus: cx.focus_handle(),
            slot_shortcut_focus: cx.focus_handle(),
            active_recorder: None,
            hotkey_error: None,
            icon_import_error: None,
            confirm_reset_all: false,
            picker_open: true,
            icon_gallery_open: false,
            expanded_tool: None,
            modified_click_draft: RingModifiedClickDraft::default(),
            invalid: RingInvalidDrafts::default(),
            selected_slot: ActionRingSlot::Top,
            edit_scope: None,
            search_input: None,
            custom_label_input: None,
            hold_ms_input: None,
            application_input: None,
            application_target: None,
            shortcut_input: None,
            type_text_input: None,
            shell_command_input: None,
            custom_icon_path_input: None,
            sub_ring_name_input: None,
            workflow_step_input: None,
            workflow_open_target: None,
            workflow_steps: Vec::new(),
            workflow_draft: WorkflowDraft::default(),
            state_obs,
        }
    }

    fn is_recording_global_hotkey(&self) -> bool {
        matches!(
            self.active_recorder,
            Some((RecorderTarget::GlobalHotkey, _))
        )
    }

    fn is_recording_slot_shortcut(&self) -> bool {
        matches!(
            self.active_recorder,
            Some((RecorderTarget::SlotShortcut, _))
        )
    }

    fn stop_recording(cx: &mut Context<Self>) {
        if let Some(state) = AppState::try_read(cx) {
            state.set_smooth_scroll_hotkey_recording(false);
        }
    }

    fn toggle_hotkey_recording(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(
            self.active_recorder,
            Some((RecorderTarget::GlobalHotkey, _))
        ) {
            self.active_recorder = None;
            Self::stop_recording(cx);
            cx.notify();
            return;
        }
        self.hotkey_error = None;
        if let Some(state) = AppState::try_read(cx) {
            state.set_smooth_scroll_hotkey_recording(true);
        }
        let recorder = ShortcutRecorder::start(&self.hotkey_focus, window, cx);
        self.active_recorder = Some((RecorderTarget::GlobalHotkey, recorder));
        cx.notify();
    }

    fn toggle_slot_shortcut_recording(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(
            self.active_recorder,
            Some((RecorderTarget::SlotShortcut, _))
        ) {
            self.active_recorder = None;
            Self::stop_recording(cx);
            cx.notify();
            return;
        }
        self.invalid.shortcut = None;
        if let Some(state) = AppState::try_read(cx) {
            state.set_smooth_scroll_hotkey_recording(true);
        }
        let recorder = ShortcutRecorder::start(&self.slot_shortcut_focus, window, cx);
        self.active_recorder = Some((RecorderTarget::SlotShortcut, recorder));
        cx.notify();
    }

    fn toggle_picker(&mut self, cx: &mut Context<Self>) {
        self.picker_open = !self.picker_open;
        if !self.picker_open && self.is_recording_slot_shortcut() {
            self.active_recorder = None;
            Self::stop_recording(cx);
        }
        cx.notify();
    }

    fn toggle_icon_gallery(&mut self, cx: &mut Context<Self>) {
        self.icon_gallery_open = !self.icon_gallery_open;
        cx.notify();
    }

    fn set_invalid(&mut self, edit: impl FnOnce(&mut RingInvalidDrafts), cx: &mut Context<Self>) {
        edit(&mut self.invalid);
        cx.notify();
    }

    fn update_modified_click(
        &mut self,
        edit: impl FnOnce(&mut RingModifiedClickDraft),
        cx: &mut Context<Self>,
    ) {
        edit(&mut self.modified_click_draft);
        self.invalid.modified_click = false;
        cx.notify();
    }

    fn toggle_power_tool(
        &mut self,
        tool: RingPowerTool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.expanded_tool == Some(tool) {
            self.expanded_tool = None;
            cx.notify();
            return;
        }
        self.expanded_tool = Some(tool);
        if tool == RingPowerTool::ModifiedClick {
            let current_action = AppState::try_read(cx).and_then(|state| {
                state
                    .current_action_ring_layout()
                    .slots
                    .get(&self.selected_slot)
                    .map(|entry| entry.action().clone())
            });
            self.modified_click_draft =
                RingModifiedClickDraft::from_action(current_action.as_ref());
            self.invalid.modified_click = false;
        } else if tool == RingPowerTool::Workflow {
            self.workflow_draft = WorkflowDraft::default();
            self.workflow_steps = AppState::try_read(cx)
                .and_then(|state| {
                    state
                        .current_action_ring_layout()
                        .slots
                        .get(&self.selected_slot)
                        .and_then(|entry| match entry.action() {
                            Action::Workflow(steps) => Some(steps.clone()),
                            _ => None,
                        })
                })
                .unwrap_or_default();
            if let Some(input) = &self.workflow_step_input {
                input.update(cx, |input, cx| input.set_value("", window, cx));
            }
        }
        cx.notify();
    }

    fn commit_slot_shortcut_from_input(&mut self, cx: &mut Context<Self>) {
        let Some(input) = &self.shortcut_input else {
            return;
        };
        let raw = input.read(cx).value().trim().to_string();
        let Ok(combo) = raw.parse::<KeyCombo>() else {
            self.invalid.shortcut = Some(SlotShortcutError::Unrecognized);
            cx.notify();
            return;
        };
        let Ok(action) = RingAction::new(Action::CustomShortcut(combo)) else {
            return;
        };
        self.invalid.shortcut = None;
        let slot = self.selected_slot;
        AppState::apply(cx, |state| {
            state.commit_action_ring_slot(slot, Some(action))
        });
        cx.notify();
    }

    fn commit_modified_click(&mut self, cx: &mut Context<Self>) {
        let mut tokens = Vec::new();
        if self.modified_click_draft.ctrl {
            tokens.push("Ctrl");
        }
        if self.modified_click_draft.shift {
            tokens.push("Shift");
        }
        if self.modified_click_draft.alt {
            tokens.push("Alt");
        }
        if self.modified_click_draft.win {
            tokens.push("Win");
        }
        let Ok(modifiers) = tokens.join("+").parse::<BareModifiers>() else {
            self.invalid.modified_click = true;
            cx.notify();
            return;
        };
        let spec = ModifiedClick::with_count(
            modifiers,
            self.modified_click_draft.button,
            self.modified_click_draft.count,
        );
        let Ok(action) = RingAction::new(Action::ModifiedClick(spec)) else {
            return;
        };
        self.invalid.modified_click = false;
        let slot = self.selected_slot;
        AppState::apply(cx, |state| {
            state.commit_action_ring_slot(slot, Some(action))
        });
        cx.notify();
    }

    fn browse_custom_icon(&mut self, slot: ActionRingSlot, cx: &mut Context<Self>) {
        self.icon_import_error = None;
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(tr!("action_ring.browse_icon")),
        });
        let view = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            let Ok(Ok(Some(paths))) = receiver.await else {
                return;
            };
            let Some(src) = paths.into_iter().next() else {
                return;
            };
            let outcome = import_custom_icon_to_data_dir(&src);
            let _ = view.update(cx, |this, cx| match outcome {
                Ok(filename) => {
                    this.icon_import_error = None;
                    AppState::apply(cx, |state| {
                        state.commit_action_ring_custom_icon_path(slot, Some(filename))
                    });
                    cx.notify();
                }
                Err(err) => {
                    this.icon_import_error = Some(err);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn sync_edit_scope(
        &mut self,
        ring: &ActionRingConfig,
        layout: &ActionRingLayout,
        active_sub_ring: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (shared, device, app) = AppState::try_read(cx).map_or((true, None, None), |state| {
            (
                state.editing_shared_action_ring_scope(),
                state
                    .current_record()
                    .map(crate::state::DeviceRecord::record_key),
                state.editing_action_ring_app().map(str::to_owned),
            )
        });
        let current_entry = layout.slots.get(&self.selected_slot).cloned();
        let next_scope = RingEditScope {
            shared,
            device,
            app,
            sub_ring: active_sub_ring.map(str::to_owned),
            slot: self.selected_slot,
            entry: current_entry,
        };
        let scope_changed = self.edit_scope.as_ref().is_none_or(|prev| {
            prev.shared != next_scope.shared
                || prev.device != next_scope.device
                || prev.app != next_scope.app
                || prev.sub_ring != next_scope.sub_ring
                || prev.slot != next_scope.slot
        });
        if !scope_changed && self.edit_scope.as_ref() == Some(&next_scope) {
            return;
        }
        self.edit_scope = Some(next_scope);
        if scope_changed {
            self.confirm_reset_all = false;
            self.icon_import_error = None;
            self.invalid = RingInvalidDrafts::default();
            if self.expanded_tool == Some(RingPowerTool::Workflow) {
                self.expanded_tool = None;
            }
            if self.is_recording_slot_shortcut() {
                self.active_recorder = None;
                Self::stop_recording(cx);
            }
        }
        self.sync_slot_fields(layout.slots.get(&self.selected_slot), window, cx);
        if scope_changed && let Some(input) = &self.hold_ms_input {
            input.update(cx, |input, cx| {
                input.set_value(ring.hold_threshold_ms.to_string(), window, cx);
            });
        }
    }

    fn sync_slot_fields(
        &mut self,
        entry: Option<&ActionRingEntry>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.workflow_draft = WorkflowDraft::default();
        self.workflow_steps = entry
            .and_then(|e| match e.action() {
                Action::Workflow(steps) => Some(steps.clone()),
                _ => None,
            })
            .unwrap_or_default();
        self.modified_click_draft =
            RingModifiedClickDraft::from_action(entry.map(ActionRingEntry::action));
        let current_icon_path = entry
            .and_then(ActionRingEntry::custom_icon_path)
            .unwrap_or_default()
            .to_owned();
        if let Some(input) = &self.custom_icon_path_input {
            input.update(cx, |input, cx| {
                input.set_value(current_icon_path, window, cx);
            });
        }
        let current_label = entry
            .and_then(ActionRingEntry::custom_label)
            .unwrap_or_default()
            .to_owned();
        if let Some(input) = &self.custom_label_input {
            input.update(cx, |input, cx| input.set_value(current_label, window, cx));
        }
        let current_shortcut = entry
            .and_then(|e| match e.action() {
                Action::CustomShortcut(combo) => Some(combo.rendered_label()),
                _ => None,
            })
            .unwrap_or_default();
        if let Some(input) = &self.shortcut_input {
            input.update(cx, |input, cx| {
                input.set_value(current_shortcut, window, cx);
            });
        }
        let current_app_path = entry
            .and_then(|e| match e.action() {
                Action::OpenApplication(target) => Some(target.path().to_owned()),
                _ => None,
            })
            .unwrap_or_default();
        if let Some(input) = &self.application_input {
            let value = current_app_path.clone();
            input.update(cx, |input, cx| input.set_value(value, window, cx));
        }
        if let Some(target_state) = &self.application_target {
            target_state.update(cx, |state, cx| state.reset(&current_app_path, window, cx));
        }
        let current_type_text = entry
            .and_then(|e| match e.action() {
                Action::TypeText(text) => Some(text.clone()),
                _ => None,
            })
            .unwrap_or_default();
        if let Some(input) = &self.type_text_input {
            input.update(cx, |input, cx| {
                input.set_value(current_type_text, window, cx);
            });
        }
        let current_shell_cmd = entry
            .and_then(|e| match e.action() {
                Action::RunShellCommand(cmd) | Action::RunAppleScript(cmd) => Some(cmd.clone()),
                _ => None,
            })
            .unwrap_or_default();
        if let Some(input) = &self.shell_command_input {
            input.update(cx, |input, cx| {
                input.set_value(current_shell_cmd, window, cx);
            });
        }
        if let Some(input) = &self.workflow_step_input {
            input.update(cx, |input, cx| input.set_value("", window, cx));
        }
        if let Some(wf_target) = &self.workflow_open_target {
            wf_target.update(cx, |state, cx| state.reset("", window, cx));
        }
    }

    fn select_slot(&mut self, slot: ActionRingSlot, window: &mut Window, cx: &mut Context<Self>) {
        self.selected_slot = slot;
        self.icon_import_error = None;
        self.invalid = RingInvalidDrafts::default();
        if self.expanded_tool == Some(RingPowerTool::Workflow) {
            self.expanded_tool = None;
        }
        if self.is_recording_slot_shortcut() {
            self.active_recorder = None;
            Self::stop_recording(cx);
        }
        let entry = AppState::try_read(cx)
            .and_then(|state| state.current_action_ring_layout().slots.get(&slot).cloned());
        self.sync_slot_fields(entry.as_ref(), window, cx);
        cx.notify();
    }

    fn select_workflow_kind(
        &mut self,
        kind: WorkflowStepKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.workflow_draft.kind = kind;
        self.workflow_draft.invalid = false;
        if let Some(input) = &self.workflow_step_input {
            let value = if kind == WorkflowStepKind::Delay {
                self.workflow_draft.delay_ms.to_string()
            } else {
                String::new()
            };
            input.update(cx, |input, cx| input.set_value(value, window, cx));
        }
        cx.notify();
    }

    fn select_workflow_mouse_button(&mut self, button: MouseButton, cx: &mut Context<Self>) {
        self.workflow_draft.mouse_button = button;
        self.workflow_draft.invalid = false;
        cx.notify();
    }

    fn set_workflow_delay_ms(&mut self, ms: u64, window: &mut Window, cx: &mut Context<Self>) {
        self.workflow_draft.delay_ms = ms;
        self.workflow_draft.invalid = false;
        if let Some(input) = &self.workflow_step_input {
            input.update(cx, |input, cx| input.set_value(ms.to_string(), window, cx));
        }
        cx.notify();
    }

    fn submit_workflow_step(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw = self
            .workflow_step_input
            .as_ref()
            .map(|input| input.read(cx).value().to_string())
            .unwrap_or_default();
        let step_opt = if self.workflow_draft.kind == WorkflowStepKind::OpenApplication
            && let Some(ot) = &self.workflow_open_target
        {
            ot.read(cx)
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
        upsert_step(
            &mut self.workflow_steps,
            &mut self.workflow_draft.editing_index,
            step,
        );
        self.workflow_draft.invalid = false;
        if let Some(input) = &self.workflow_step_input {
            let reset = if self.workflow_draft.kind == WorkflowStepKind::Delay {
                self.workflow_draft.delay_ms.to_string()
            } else {
                String::new()
            };
            input.update(cx, |input, cx| input.set_value(reset, window, cx));
        }
        if self.workflow_draft.kind == WorkflowStepKind::OpenApplication
            && let Some(ot) = &self.workflow_open_target
        {
            ot.update(cx, |s, cx| s.reset("", window, cx));
        }
        cx.notify();
    }

    fn edit_workflow_step(&mut self, idx: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(step) = self.workflow_steps.get(idx).cloned() else {
            return;
        };
        let seed = self.workflow_draft.load_step(idx, &step);
        let seed_for_ot = seed.clone();
        if let Some(input) = &self.workflow_step_input {
            input.update(cx, |input, cx| input.set_value(seed, window, cx));
        }
        if self.workflow_draft.kind == WorkflowStepKind::OpenApplication
            && let Some(ot) = &self.workflow_open_target
        {
            ot.update(cx, |s, cx| s.reset(&seed_for_ot, window, cx));
        }
        cx.notify();
    }

    fn cancel_workflow_step_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.workflow_draft.editing_index = None;
        self.workflow_draft.invalid = false;
        if let Some(input) = &self.workflow_step_input {
            input.update(cx, |input, cx| input.set_value("", window, cx));
        }
        if let Some(wf_target) = &self.workflow_open_target {
            wf_target.update(cx, |state, cx| state.reset("", window, cx));
        }
        cx.notify();
    }

    fn move_workflow_step(&mut self, idx: usize, up: bool, cx: &mut Context<Self>) {
        let moved = if up {
            move_step_up(
                &mut self.workflow_steps,
                idx,
                &mut self.workflow_draft.editing_index,
            )
        } else {
            move_step_down(
                &mut self.workflow_steps,
                idx,
                &mut self.workflow_draft.editing_index,
            )
        };
        if moved {
            cx.notify();
        }
    }

    fn remove_workflow_step(&mut self, idx: usize, cx: &mut Context<Self>) {
        if remove_step(
            &mut self.workflow_steps,
            idx,
            &mut self.workflow_draft.editing_index,
        ) {
            cx.notify();
        }
    }

    fn save_workflow(&mut self, cx: &mut Context<Self>) {
        if self.workflow_steps.is_empty() {
            return;
        }
        let slot = self.selected_slot;
        let Ok(action) = RingAction::new(Action::Workflow(self.workflow_steps.clone())) else {
            return;
        };
        AppState::apply(cx, |state| {
            state.commit_action_ring_slot(slot, Some(action))
        });
        self.expanded_tool = None;
        self.workflow_draft.editing_index = None;
        cx.notify();
    }

    fn workflow_callbacks(view: &Entity<Self>) -> WorkflowEditorCallbacks {
        let v_kind = view.clone();
        let v_mouse = view.clone();
        let v_delay = view.clone();
        let v_edit = view.clone();
        let v_up = view.clone();
        let v_down = view.clone();
        let v_remove = view.clone();
        let v_submit = view.clone();
        let v_cancel_edit = view.clone();
        let v_save = view.clone();
        let v_close = view.clone();
        WorkflowEditorCallbacks {
            on_select_kind: Rc::new(move |kind, window, cx| {
                v_kind.update(cx, |this, cx| this.select_workflow_kind(kind, window, cx));
            }),
            on_select_mouse: Rc::new(move |button, _, cx| {
                v_mouse.update(cx, |this, cx| this.select_workflow_mouse_button(button, cx));
            }),
            on_select_delay: Rc::new(move |ms, window, cx| {
                v_delay.update(cx, |this, cx| this.set_workflow_delay_ms(ms, window, cx));
            }),
            on_edit_step: Rc::new(move |idx, window, cx| {
                v_edit.update(cx, |this, cx| this.edit_workflow_step(idx, window, cx));
            }),
            on_move_up: Rc::new(move |idx, _, cx| {
                v_up.update(cx, |this, cx| this.move_workflow_step(idx, true, cx));
            }),
            on_move_down: Rc::new(move |idx, _, cx| {
                v_down.update(cx, |this, cx| this.move_workflow_step(idx, false, cx));
            }),
            on_remove_step: Rc::new(move |idx, _, cx| {
                v_remove.update(cx, |this, cx| this.remove_workflow_step(idx, cx));
            }),
            on_submit_step: Rc::new(move |window, cx| {
                v_submit.update(cx, |this, cx| this.submit_workflow_step(window, cx));
            }),
            on_cancel_edit: Rc::new(move |window, cx| {
                v_cancel_edit.update(cx, |this, cx| this.cancel_workflow_step_edit(window, cx));
            }),
            on_save: Rc::new(move |_, cx| {
                v_save.update(cx, Self::save_workflow);
            }),
            on_cancel: Some(Rc::new(move |window, cx| {
                v_close.update(cx, |this, cx| {
                    this.toggle_power_tool(RingPowerTool::Workflow, window, cx);
                });
            })),
        }
    }
}

impl RecordsShortcut for ActionRingPanel {
    fn shortcut_recorded(
        &mut self,
        recording: Recording,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((target, _)) = self.active_recorder.take() else {
            return;
        };
        Self::stop_recording(cx);
        match target {
            RecorderTarget::GlobalHotkey => match recording {
                Recording::Chord(combo) => {
                    self.hotkey_error = None;
                    AppState::apply(cx, move |state| {
                        state.commit_action_ring_shortcut(Some(combo))
                    });
                }
                Recording::Cancelled => {}
                Recording::Unsupported => {
                    self.hotkey_error = Some(HotkeyRecordError::Unsupported);
                }
                Recording::ShiftedSymbol => {
                    self.hotkey_error = Some(HotkeyRecordError::ShiftedSymbol);
                }
            },
            RecorderTarget::SlotShortcut => match recording {
                Recording::Chord(combo) => {
                    if let Some(input) = &self.shortcut_input {
                        input.update(cx, |input, cx| {
                            input.set_value(combo.rendered_label(), window, cx);
                        });
                    }
                    self.invalid.shortcut = None;
                }
                Recording::Cancelled => {}
                Recording::Unsupported => {
                    self.invalid.shortcut = Some(SlotShortcutError::Unrecognized);
                }
                Recording::ShiftedSymbol => {
                    self.invalid.shortcut = Some(SlotShortcutError::ShiftedSymbol);
                }
            },
        }
        cx.notify();
    }
}

impl Focusable for ActionRingPanel {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for ActionRingPanel {
    #[expect(
        clippy::too_many_lines,
        reason = "master-detail render pairs scrollable radial Studio stage with docked Fluent 2 slot inspector"
    )]
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pal = theme::palette(cx);
        let (ring, layout, active_sub_ring) = action_ring_editor_state(cx);
        let haptics_supported = current_device_supports_haptics(cx);
        let search_input = ensure_search_input(&mut self.search_input, window, cx);
        let shortcut_input = ensure_shortcut_input(&mut self.shortcut_input, window, cx);
        let application_input = ensure_field_input(
            &mut self.application_input,
            tr!("action_ring.open_target_file_placeholder"),
            |this| this.invalid.application = false,
            window,
            cx,
        );
        let application_target = if let Some(existing) = &self.application_target {
            existing.clone()
        } else {
            let seed = layout
                .slots
                .get(&self.selected_slot)
                .and_then(|e| match e.action() {
                    Action::OpenApplication(t) => Some(t.path().to_owned()),
                    _ => None,
                })
                .unwrap_or_default();
            let view_weak = cx.weak_entity();
            let on_edit: Rc<dyn Fn(&mut App)> = Rc::new(move |cx| {
                let _ = view_weak.update(cx, |panel, cx| {
                    panel.invalid.application = false;
                    cx.notify();
                });
            });
            let created = cx.new(|cx| {
                OpenTargetState::new_with_input(
                    application_input.clone(),
                    OpenTargetModeSet::All,
                    &seed,
                    Some(on_edit),
                    window,
                    cx,
                )
            });
            self.application_target = Some(created.clone());
            created
        };
        let app_placeholder = application_target.read(cx).kind().placeholder();
        crate::ui::components::localize_placeholder(
            &application_input,
            app_placeholder,
            window,
            cx,
        );
        let shell_command_input = ensure_field_input(
            &mut self.shell_command_input,
            text_editor_placeholder(PowerUserKind::RunShellCommand),
            |this| this.invalid.command = false,
            window,
            cx,
        );
        let type_text_input = ensure_field_input(
            &mut self.type_text_input,
            text_editor_placeholder(PowerUserKind::TypeText),
            |this| this.invalid.type_text = false,
            window,
            cx,
        );
        let custom_label_input =
            ensure_custom_label_input(&mut self.custom_label_input, window, cx);
        let custom_icon_path_input = editor_input(
            &mut self.custom_icon_path_input,
            tr!("action_ring.custom_icon_file"),
            window,
            cx,
        );
        let sub_ring_name_input =
            ensure_sub_ring_name_input(&mut self.sub_ring_name_input, window, cx);
        let hold_ms_input = editor_input(&mut self.hold_ms_input, "250", window, cx);
        let workflow_step_input = if let Some(existing) = &self.workflow_step_input {
            existing.clone()
        } else {
            let created = cx.new(|cx| {
                InputState::new(window, cx).placeholder(self.workflow_draft.kind.placeholder())
            });
            cx.subscribe_in(
                &created,
                window,
                |this, _, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::PressEnter { .. }) {
                        this.submit_workflow_step(window, cx);
                    }
                },
            )
            .detach();
            self.workflow_step_input = Some(created.clone());
            created
        };
        let workflow_open_target = if let Some(existing) = &self.workflow_open_target {
            existing.clone()
        } else {
            let view_weak = cx.weak_entity();
            let on_edit: Rc<dyn Fn(&mut App)> = Rc::new(move |cx| {
                let _ = view_weak.update(cx, |panel, cx| {
                    panel.workflow_draft.invalid = false;
                    cx.notify();
                });
            });
            let created = cx.new(|cx| {
                OpenTargetState::new_with_input(
                    workflow_step_input.clone(),
                    OpenTargetModeSet::FilesystemOnly,
                    "",
                    Some(on_edit),
                    window,
                    cx,
                )
            });
            self.workflow_open_target = Some(created.clone());
            created
        };
        let wf_placeholder = if self.workflow_draft.kind == WorkflowStepKind::OpenApplication {
            workflow_open_target.read(cx).kind().placeholder()
        } else {
            self.workflow_draft.kind.placeholder()
        };
        crate::ui::components::localize_placeholder(
            &workflow_step_input,
            wf_placeholder,
            window,
            cx,
        );
        self.sync_edit_scope(&ring, &layout, active_sub_ring.as_deref(), window, cx);

        let view = cx.entity();
        let sub_ring_ids: Vec<String> = ring.sub_rings.keys().cloned().collect();
        let assignable_sub_rings: Vec<String> = sub_ring_ids
            .iter()
            .filter(|candidate| ring.can_link_sub_ring(active_sub_ring.as_deref(), candidate))
            .cloned()
            .collect();
        let workflow_props = WorkflowSlotProps {
            steps: &self.workflow_steps,
            draft: &self.workflow_draft,
            input: &workflow_step_input,
            open_target: Some(&workflow_open_target),
            callbacks: Self::workflow_callbacks(&view),
        };
        let is_top_level_shared =
            AppState::try_read(cx).is_some_and(AppState::force_shared_action_ring_editor);
        let stacked_breakpoint = if is_top_level_shared {
            STACKED_BREAKPOINT_SHARED_W
        } else {
            STACKED_BREAKPOINT_DEVICE_W
        };
        let stacked = window.viewport_size().width < px(stacked_breakpoint);
        let inspector = docked_slot_inspector(
            &SlotInspectorContext {
                slot: self.selected_slot,
                current: layout.slots.get(&self.selected_slot),
                active_sub_ring: active_sub_ring.as_deref(),
                assignable_sub_rings: &assignable_sub_rings,
                picker_open: self.picker_open,
                icon_gallery_open: self.icon_gallery_open,
                expanded_tool: self.expanded_tool,
                modified_click: self.modified_click_draft,
                invalid: self.invalid,
                slot_shortcut_recording: self.is_recording_slot_shortcut(),
                slot_shortcut_focus: &self.slot_shortcut_focus,
                search_input: &search_input,
                custom_label_input: &custom_label_input,
                application_target: &application_target,
                shortcut_input: &shortcut_input,
                shell_command_input: &shell_command_input,
                type_text_input: &type_text_input,
                custom_icon_path_input: &custom_icon_path_input,
                icon_import_error: self.icon_import_error.as_deref(),
                workflow: workflow_props,
                stacked,
                view: &view,
            },
            pal,
            cx,
        );

        let stage_content = v_flex()
            .w_full()
            .gap_4()
            .child(self.render_header(pal, cx))
            .children(render_scope_card(pal, cx))
            .child(sub_ring_selector_bar(
                &sub_ring_ids,
                active_sub_ring.as_deref(),
                &sub_ring_name_input,
                pal,
                cx,
            ))
            .child(
                h_flex()
                    .w_full()
                    .justify_center()
                    .py_2()
                    .child(ring_preview(
                        &ring,
                        &layout,
                        self.selected_slot,
                        &view,
                        pal,
                        cx,
                    )),
            )
            .child(
                h_flex()
                    .w_full()
                    .flex_wrap()
                    .items_start()
                    .gap_4()
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(280.0))
                            .child(self.render_hotkey_and_triggers_card(pal, cx)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(280.0))
                            .p_3()
                            .rounded(pal.card_radius)
                            .border_1()
                            .border_color(pal.border)
                            .bg(pal.panel)
                            .child(ring_switches(
                                &ring,
                                &hold_ms_input,
                                haptics_supported,
                                pal,
                                cx,
                            )),
                    ),
            );

        if stacked {
            return v_flex()
                .flex_1()
                .w_full()
                .min_w_0()
                .min_h_0()
                .h_full()
                .tab_group()
                .track_focus(&self.focus_handle)
                .child(
                    div()
                        .id("ring-studio-stacked-scroll")
                        .flex_1()
                        .min_w_0()
                        .min_h_0()
                        .h_full()
                        .overflow_y_scrollbar()
                        .p_5()
                        .child(
                            v_flex()
                                .w_full()
                                .min_w_0()
                                .gap_4()
                                .child(stage_content)
                                .child(inspector),
                        ),
                )
                .into_any_element();
        }

        h_flex()
            .flex_1()
            .w_full()
            .min_w_0()
            .min_h_0()
            .h_full()
            .items_stretch()
            .tab_group()
            .track_focus(&self.focus_handle)
            .child(
                div()
                    .id("ring-studio-stage-scroll")
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .h_full()
                    .overflow_y_scrollbar()
                    .p_5()
                    .child(stage_content),
            )
            .child(inspector)
            .into_any_element()
    }
}

impl ActionRingPanel {
    fn render_header(&self, pal: Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let confirm_all = self.confirm_reset_all;
        h_flex()
            .w_full()
            .flex_wrap()
            .items_start()
            .justify_between()
            .gap_3()
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(
                        div()
                            .text_subheading()
                            .child(tr!("action_ring.actions_ring")),
                    )
                    .child(
                        div()
                            .text_caption()
                            .text_color(pal.text_muted)
                            .child(tr!("action_ring.action_ring_description")),
                    ),
            )
            .child(
                h_flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(
                        Button::new("ring-test-now")
                            .primary()
                            .compact()
                            .icon(IconName::Eye)
                            .label(tr!("action_ring.test_ring_now"))
                            .on_click(|_, _, cx| {
                                if let Some(state) = AppState::try_read(cx) {
                                    state.open_action_ring_preview();
                                }
                            }),
                    )
                    .child(
                        Button::new("ring-reset-current")
                            .outline()
                            .compact()
                            .icon(IconName::RotateCw)
                            .label(tr!("action_ring.reset_current_ring"))
                            .on_click(|_, _, cx| {
                                AppState::apply(cx, AppState::commit_reset_current_action_ring);
                            }),
                    )
                    .when(!confirm_all, |bar| {
                        bar.child(
                            Button::new("ring-reset-all")
                                .outline()
                                .compact()
                                .label(tr!("action_ring.reset_all_rings"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.confirm_reset_all = true;
                                    cx.notify();
                                })),
                        )
                    })
                    .when(confirm_all, |bar| {
                        bar.child(
                            Button::new("ring-reset-all-confirm")
                                .danger()
                                .compact()
                                .label(tr!("action_ring.confirm_reset_all"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.confirm_reset_all = false;
                                    AppState::apply(cx, AppState::commit_reset_all_action_rings);
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("ring-reset-all-cancel")
                                .outline()
                                .compact()
                                .label(tr!("common.cancel"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.confirm_reset_all = false;
                                    cx.notify();
                                })),
                        )
                    }),
            )
    }

    fn render_hotkey_and_triggers_card(
        &self,
        pal: Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let recording = self.is_recording_global_hotkey();
        let (shortcut_label, has_shortcut, conflict, triggers) = AppState::try_read(cx)
            .map_or_else(
                || (None, false, None, Vec::new()),
                |state| {
                    let shortcut = state
                        .shared_action_ring_shortcut()
                        .map(KeyCombo::rendered_label);
                    (
                        shortcut.clone(),
                        shortcut.is_some(),
                        state.action_ring_hotkey_conflict().map(str::to_owned),
                        state.physical_action_ring_triggers(),
                    )
                },
            );
        let button_label = if recording {
            tr!("action_ring.press_shortcut_prompt")
        } else if let Some(chord) = &shortcut_label {
            SharedString::from(chord.clone())
        } else {
            tr!("action_ring.record_global_shortcut")
        };
        let record_err = self.hotkey_error.map(|err| match err {
            HotkeyRecordError::Unsupported => tr!("action_ring.shortcut_unsupported"),
            HotkeyRecordError::ShiftedSymbol => tr!("action_ring.shortcut_shifted_symbol"),
        });

        v_flex()
            .w_full()
            .p_3()
            .gap_2p5()
            .rounded(pal.card_radius)
            .border_1()
            .border_color(pal.border)
            .bg(pal.panel)
            .track_focus(&self.hotkey_focus)
            .child(
                v_flex()
                    .gap_0p5()
                    .child(
                        div()
                            .text_subheading()
                            .child(tr!("action_ring.global_shortcut")),
                    )
                    .child(
                        div()
                            .text_caption()
                            .text_color(pal.text_muted)
                            .child(tr!("action_ring.global_shortcut_description")),
                    ),
            )
            .child(
                h_flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(
                        Button::new("ring-global-hotkey-record")
                            .outline()
                            .compact()
                            .selected(recording)
                            .label(button_label)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.toggle_hotkey_recording(window, cx);
                            })),
                    )
                    .when(has_shortcut, |row| {
                        row.child(
                            Button::new("ring-global-hotkey-clear")
                                .outline()
                                .compact()
                                .label(tr!("common.clear"))
                                .on_click(|_, _, cx| {
                                    AppState::apply(cx, |state| {
                                        state.commit_action_ring_shortcut(None)
                                    });
                                }),
                        )
                    }),
            )
            .when_some(record_err, |card, msg| {
                card.child(div().text_caption().text_color(pal.text_danger).child(msg))
            })
            .when_some(conflict, |card, msg| {
                card.child(hotkey_conflict_banner(msg, pal))
            })
            .child(div().h(px(1.0)).w_full().bg(pal.border))
            .child(bound_controls_footer(triggers, pal))
    }
}

fn ensure_search_input(
    slot: &mut Option<Entity<InputState>>,
    window: &mut Window,
    cx: &mut Context<ActionRingPanel>,
) -> Entity<InputState> {
    let placeholder = tr!("action_ring.search_actions_placeholder");
    if let Some(existing) = slot {
        crate::ui::components::localize_placeholder(existing, placeholder, window, cx);
        return existing.clone();
    }
    let created = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
    cx.subscribe(&created, |_, _, event: &InputEvent, cx| {
        if matches!(event, InputEvent::Change) {
            cx.notify();
        }
    })
    .detach();
    *slot = Some(created.clone());
    created
}

fn ensure_shortcut_input(
    slot: &mut Option<Entity<InputState>>,
    window: &mut Window,
    cx: &mut Context<ActionRingPanel>,
) -> Entity<InputState> {
    let placeholder = shortcut_placeholder();
    if let Some(existing) = slot {
        crate::ui::components::localize_placeholder(existing, placeholder, window, cx);
        return existing.clone();
    }
    let created = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
    cx.subscribe_in(
        &created,
        window,
        |this, _, event: &InputEvent, _window, cx| match event {
            InputEvent::Change => {
                if this.invalid.shortcut.is_some() {
                    this.invalid.shortcut = None;
                }
                cx.notify();
            }
            InputEvent::PressEnter { .. } => {
                this.commit_slot_shortcut_from_input(cx);
            }
            _ => {}
        },
    )
    .detach();
    *slot = Some(created.clone());
    created
}

fn ensure_custom_label_input(
    slot: &mut Option<Entity<InputState>>,
    window: &mut Window,
    cx: &mut Context<ActionRingPanel>,
) -> Entity<InputState> {
    let placeholder = tr!("action_ring.custom_label_placeholder");
    if let Some(existing) = slot {
        crate::ui::components::localize_placeholder(existing, placeholder, window, cx);
        return existing.clone();
    }
    let created = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
    cx.subscribe_in(
        &created,
        window,
        |this, input, event: &InputEvent, _window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                let target_slot = this.selected_slot;
                let val = input.read(cx).value().trim().to_string();
                AppState::apply(cx, |state| {
                    state.commit_action_ring_label(target_slot, (!val.is_empty()).then_some(val))
                });
            }
        },
    )
    .detach();
    *slot = Some(created.clone());
    created
}

fn ensure_sub_ring_name_input(
    slot: &mut Option<Entity<InputState>>,
    window: &mut Window,
    cx: &mut Context<ActionRingPanel>,
) -> Entity<InputState> {
    let placeholder = tr!("presets.sub_ring_name_placeholder");
    if let Some(existing) = slot {
        crate::ui::components::localize_placeholder(existing, placeholder, window, cx);
        return existing.clone();
    }
    let created = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
    cx.subscribe_in(
        &created,
        window,
        |_this, input, event: &InputEvent, window, cx| match event {
            InputEvent::Change => {
                cx.notify();
            }
            InputEvent::PressEnter { .. } => {
                let name = input.read(cx).value().trim().to_string();
                if !name.is_empty() {
                    AppState::apply(cx, |state| state.commit_create_action_ring_sub_ring(&name));
                    input.update(cx, |input, cx| input.set_value("", window, cx));
                }
            }
            _ => {}
        },
    )
    .detach();
    *slot = Some(created.clone());
    created
}

fn ensure_field_input(
    slot: &mut Option<Entity<InputState>>,
    placeholder: impl Into<SharedString>,
    clear_invalid: fn(&mut ActionRingPanel),
    window: &mut Window,
    cx: &mut Context<ActionRingPanel>,
) -> Entity<InputState> {
    let placeholder = placeholder.into();
    if let Some(existing) = slot {
        crate::ui::components::localize_placeholder(existing, placeholder, window, cx);
        return existing.clone();
    }
    let created = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
    cx.subscribe(&created, move |this, _, event: &InputEvent, cx| {
        if matches!(event, InputEvent::Change) {
            clear_invalid(this);
            cx.notify();
        }
    })
    .detach();
    *slot = Some(created.clone());
    created
}

fn hotkey_conflict_banner(msg: String, pal: Palette) -> gpui::Div {
    div()
        .p_2()
        .rounded(pal.control_radius)
        .border_1()
        .border_color(pal.text_danger)
        .bg(pal.control)
        .text_caption()
        .text_color(pal.text_danger)
        .child(msg)
}

fn bound_controls_footer(triggers: Vec<(String, String)>, pal: Palette) -> impl IntoElement {
    v_flex()
        .gap_1()
        .child(
            div()
                .text_caption()
                .text_color(pal.text_muted)
                .child(tr!("action_ring.bound_controls_heading")),
        )
        .child(if triggers.is_empty() {
            div()
                .text_caption()
                .text_color(pal.text_muted)
                .child(tr!("action_ring.no_bound_controls_hint"))
        } else {
            let summary = triggers
                .into_iter()
                .map(|(dev, ctrl)| format!("{dev}: {ctrl}"))
                .collect::<Vec<_>>()
                .join("  |  ");
            div()
                .text_caption()
                .text_color(pal.text_primary)
                .child(summary)
        })
}

fn render_forced_shared_scope_card(overrides: &[String], pal: Palette) -> gpui::Div {
    let detail = if overrides.is_empty() {
        tr!("action_ring.shared_scope_all_devices_note").to_string()
    } else {
        format!(
            "{} ({})",
            tr!("action_ring.shared_scope_overrides_note"),
            overrides.join(", ")
        )
    };
    h_flex()
        .w_full()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap_3()
        .p_2p5()
        .rounded(pal.card_radius)
        .border_1()
        .border_color(pal.border)
        .bg(pal.panel)
        .child(
            h_flex()
                .items_center()
                .gap_2()
                .child(
                    Icon::new(IconName::Globe)
                        .size_4()
                        .text_color(pal.text_muted),
                )
                .child(
                    div()
                        .text_subheading()
                        .child(tr!("action_ring.scope_shared")),
                ),
        )
        .child(
            div()
                .text_caption()
                .text_color(pal.text_muted)
                .child(detail),
        )
}

fn render_scope_card(pal: Palette, cx: &App) -> Option<gpui::Div> {
    let state = AppState::try_read(cx)?;
    if state.force_shared_action_ring_editor() {
        let overrides = state.devices_with_custom_action_ring();
        return Some(render_forced_shared_scope_card(&overrides, pal));
    }

    let record = state.current_record().filter(|r| r.persistent)?;
    let device_name = record.display_name.clone();
    let uses_custom = state.current_device_uses_custom_action_ring();
    let custom_label = tr!("action_ring.scope_custom_for_device", name => device_name);

    Some(
        h_flex()
            .w_full()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_2()
            .p_2p5()
            .rounded(pal.card_radius)
            .border_1()
            .border_color(pal.border)
            .bg(pal.panel)
            .child(
                h_flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .text_caption()
                            .text_color(pal.text_muted)
                            .child(tr!("action_ring.scope_label")),
                    )
                    .child(
                        ButtonGroup::new("ring-scope-group")
                            .outline()
                            .child(
                                Button::new("ring-scope-shared")
                                    .compact()
                                    .label(tr!("action_ring.scope_shared"))
                                    .selected(!uses_custom)
                                    .selected_segment(!uses_custom, cx)
                                    .on_click(|_, _, cx| {
                                        AppState::apply(cx, |state| {
                                            state.commit_use_custom_action_ring(false)
                                        });
                                    }),
                            )
                            .child(
                                Button::new("ring-scope-custom")
                                    .compact()
                                    .label(custom_label)
                                    .selected(uses_custom)
                                    .selected_segment(uses_custom, cx)
                                    .on_click(|_, _, cx| {
                                        AppState::apply(cx, |state| {
                                            state.commit_use_custom_action_ring(true)
                                        });
                                    }),
                            ),
                    ),
            )
            .when(uses_custom, |bar| {
                bar.child(
                    h_flex()
                        .flex_wrap()
                        .items_center()
                        .gap_1p5()
                        .child(
                            Button::new("ring-copy-shared-to-device")
                                .outline()
                                .compact()
                                .label(tr!("action_ring.copy_shared_to_device"))
                                .on_click(|_, _, cx| {
                                    AppState::apply(
                                        cx,
                                        AppState::commit_copy_shared_ring_to_device,
                                    );
                                }),
                        )
                        .child(
                            Button::new("ring-promote-device-to-shared")
                                .outline()
                                .compact()
                                .label(tr!("action_ring.apply_to_all_devices"))
                                .on_click(|_, _, cx| {
                                    AppState::apply(
                                        cx,
                                        AppState::commit_promote_device_ring_to_shared,
                                    );
                                }),
                        ),
                )
            }),
    )
}

fn sub_ring_selector_bar(
    sub_ring_ids: &[String],
    active_sub_ring: Option<&str>,
    name_input: &Entity<InputState>,
    pal: Palette,
    cx: &App,
) -> impl IntoElement {
    let create_input = name_input.clone();
    let active_delete = active_sub_ring.map(str::to_owned);
    let name_blank = name_input.read(cx).value().trim().is_empty();

    h_flex()
        .w_full()
        .flex_wrap()
        .items_center()
        .gap_2()
        .p_2()
        .rounded(pal.card_radius)
        .border_1()
        .border_color(pal.border)
        .bg(pal.panel)
        .child(
            div()
                .text_caption()
                .text_color(pal.text_muted)
                .child(tr!("action_ring.sub_rings")),
        )
        .child(
            Pill::new("ring-sub-default", tr!("presets.default_ring"))
                .selected(active_sub_ring.is_none())
                .on_click(|_, _, cx| {
                    AppState::apply(cx, |state| state.set_editing_action_ring_sub_ring(None));
                }),
        )
        .children(sub_ring_ids.iter().enumerate().map(|(index, sub_id)| {
            let selected = active_sub_ring == Some(sub_id.as_str());
            let target = sub_id.clone();
            Pill::new(
                ("ring-sub-select", index),
                SharedString::from(sub_id.clone()),
            )
            .selected(selected)
            .on_click(move |_, _, cx| {
                let target = target.clone();
                AppState::apply(cx, |state| {
                    state.set_editing_action_ring_sub_ring(Some(target))
                });
            })
        }))
        .child(
            div()
                .debug_selector(|| "ring-sub-name-input".into())
                .w(px(220.0))
                .max_w_full()
                .child(control_input(name_input).cleanable(true)),
        )
        .child(
            Button::new("ring-sub-create")
                .outline()
                .compact()
                .disabled(name_blank)
                .label(tr!("common.new"))
                .on_click(move |_, window, cx| {
                    let name = create_input.read(cx).value().trim().to_string();
                    if !name.is_empty() {
                        AppState::apply(cx, |state| {
                            state.commit_create_action_ring_sub_ring(&name)
                        });
                        create_input.update(cx, |input, cx| input.set_value("", window, cx));
                    }
                }),
        )
        .when_some(active_delete, |bar, sub_id| {
            let rename_input = name_input.clone();
            let rename_target = sub_id.clone();
            bar.child(
                Button::new("ring-sub-rename")
                    .outline()
                    .compact()
                    .disabled(name_blank)
                    .label(tr!("presets.rename_sub_ring"))
                    .on_click(move |_, window, cx| {
                        let next_name = rename_input.read(cx).value().trim().to_string();
                        if !next_name.is_empty() {
                            let old = rename_target.clone();
                            AppState::apply(cx, |state| {
                                state.commit_rename_action_ring_sub_ring(&old, &next_name)
                            });
                            rename_input.update(cx, |input, cx| input.set_value("", window, cx));
                        }
                    }),
            )
            .child(
                Button::new("ring-sub-delete")
                    .danger()
                    .compact()
                    .label(tr!("tray.remove_item"))
                    .on_click(move |_, _, cx| {
                        AppState::apply(cx, |state| {
                            state.commit_delete_action_ring_sub_ring(&sub_id)
                        });
                    }),
            )
        })
}

fn hold_threshold_row(
    current_ms: u16,
    hold_ms_input: &Entity<InputState>,
    pal: Palette,
    cx: &App,
) -> impl IntoElement {
    let apply_hold_input = hold_ms_input.clone();
    stacked_row(
        "ring-hold-threshold-row",
        pal,
        tr!("action_ring.hold_threshold"),
        tr!("action_ring.hold_threshold_description"),
        v_flex()
            .gap_1p5()
            .child(hold_threshold_segment(current_ms, cx))
            .child(
                h_flex()
                    .items_center()
                    .gap_1p5()
                    .child(div().w(px(88.0)).child(control_input(hold_ms_input)))
                    .child(div().text_caption().text_color(pal.text_muted).child("ms"))
                    .child(
                        Button::new("ring-hold-ms-apply")
                            .outline()
                            .compact()
                            .label(tr!("common.save"))
                            .on_click(move |_, window, cx| {
                                if let Ok(parsed) =
                                    apply_hold_input.read(cx).value().trim().parse::<u16>()
                                {
                                    AppState::apply(cx, |state| {
                                        state.commit_action_ring_hold_threshold_ms(parsed)
                                    });
                                    let clamped = parsed.clamp(150, 1500);
                                    apply_hold_input.update(cx, |input, cx| {
                                        input.set_value(clamped.to_string(), window, cx);
                                    });
                                }
                            }),
                    ),
            ),
    )
}

fn ring_switches(
    ring: &ActionRingConfig,
    hold_ms_input: &Entity<InputState>,
    haptics_supported: bool,
    pal: Palette,
    cx: &App,
) -> impl IntoElement {
    v_flex()
        .gap_3()
        .child(toggle_row(
            "ring-enabled-row",
            pal,
            tr!("action_ring.enable_ring"),
            tr!("action_ring.open_at_the_current_cursor_position"),
            Toggle::new("ring-enabled-toggle")
                .selected(ring.enabled)
                .on_change(|enabled, _, cx| {
                    AppState::apply(cx, |state| state.commit_action_ring_enabled(*enabled));
                }),
        ))
        .child(stacked_row(
            "ring-activation-mode-row",
            pal,
            tr!("action_ring.activation_mode"),
            tr!("action_ring.activation_mode_description"),
            activation_mode_segment(ring.activation_mode, cx),
        ))
        .when(
            ring.activation_mode == ActionRingActivationMode::ClickAndHold,
            |switches| {
                switches.child(hold_threshold_row(
                    ring.hold_threshold_ms,
                    hold_ms_input,
                    pal,
                    cx,
                ))
            },
        )
        .child(stacked_row(
            "ring-folder-dwell-row",
            pal,
            tr!("action_ring.folder_dwell"),
            tr!("action_ring.folder_dwell_description"),
            folder_dwell_segment(ring.folder_dwell_ms, cx),
        ))
        .child(stacked_row(
            "ring-size-row",
            pal,
            tr!("action_ring.ring_size"),
            tr!("action_ring.ring_size_description"),
            size_segment(ring.size, cx),
        ))
        .child(stacked_row(
            "ring-opacity-row",
            pal,
            tr!("action_ring.ring_opacity"),
            tr!("action_ring.ring_opacity_description"),
            opacity_segment(ring.opacity_percent, cx),
        ))
        .child(stacked_row(
            "ring-timeout-row",
            pal,
            tr!("action_ring.auto_close_timeout"),
            tr!("action_ring.auto_close_timeout_description"),
            timeout_segment(ring.timeout_seconds, cx),
        ))
        .child(toggle_row(
            "ring-badges-row",
            pal,
            tr!("action_ring.number_badges"),
            tr!("action_ring.number_badges_description"),
            Toggle::new("ring-badges-toggle")
                .selected(ring.show_number_badges)
                .on_change(|show, _, cx| {
                    AppState::apply(cx, |state| {
                        state.commit_action_ring_show_number_badges(*show)
                    });
                }),
        ))
        .when(haptics_supported, |switches| {
            switches.child(toggle_row(
                "ring-haptics-row",
                pal,
                tr!("action_ring.haptic_feedback"),
                tr!("action_ring.action_ring_haptic_description"),
                Toggle::new("ring-haptics-toggle")
                    .selected(ring.haptics)
                    .on_change(|haptics, _, cx| {
                        AppState::apply(cx, |state| state.commit_action_ring_haptics(*haptics));
                    }),
            ))
        })
}

fn activation_mode_segment(current: ActionRingActivationMode, cx: &App) -> ButtonGroup {
    ButtonGroup::new("ring-activation-mode")
        .outline()
        .children(ActionRingActivationMode::ALL.map(|mode| {
            let (id, label) = match mode {
                ActionRingActivationMode::ClickAndHold => (
                    "ring-mode-click-hold",
                    tr!("action_ring.mode_click_and_hold"),
                ),
                ActionRingActivationMode::ClickOnly => {
                    ("ring-mode-click-only", tr!("action_ring.mode_click_only"))
                }
                ActionRingActivationMode::HoldOnly => {
                    ("ring-mode-hold-only", tr!("action_ring.mode_hold_only"))
                }
            };
            Button::new(id)
                .compact()
                .label(label)
                .selected(current == mode)
                .selected_segment(current == mode, cx)
                .on_click(move |_, _, cx| {
                    AppState::apply(cx, |state| state.commit_action_ring_activation_mode(mode));
                })
        }))
}

fn hold_threshold_segment(current: u16, cx: &App) -> ButtonGroup {
    ButtonGroup::new("ring-hold-presets")
        .outline()
        .children([180u16, 250, 400, 600].map(|ms| {
            Button::new(("ring-hold-preset", usize::from(ms)))
                .compact()
                .label(format!("{ms} ms"))
                .selected(current == ms)
                .selected_segment(current == ms, cx)
                .on_click(move |_, _, cx| {
                    AppState::apply(cx, |state| state.commit_action_ring_hold_threshold_ms(ms));
                })
        }))
}

fn folder_dwell_segment(current: u16, cx: &App) -> ButtonGroup {
    ButtonGroup::new("ring-dwell-presets")
        .outline()
        .children([0u16, 180, 240, 400].map(|ms| {
            let label: SharedString = if ms == 0 {
                tr!("tray.state_off")
            } else {
                SharedString::from(format!("{ms} ms"))
            };
            Button::new(("ring-dwell-preset", usize::from(ms)))
                .compact()
                .label(label)
                .selected(current == ms)
                .selected_segment(current == ms, cx)
                .on_click(move |_, _, cx| {
                    AppState::apply(cx, |state| state.commit_action_ring_folder_dwell_ms(ms));
                })
        }))
}

fn opacity_segment(current: u8, cx: &App) -> ButtonGroup {
    ButtonGroup::new("ring-opacity-presets")
        .outline()
        .children([60u8, 75, 92, 100].map(|pct| {
            Button::new(("ring-opacity-preset", usize::from(pct)))
                .compact()
                .label(format!("{pct}%"))
                .selected(current == pct)
                .selected_segment(current == pct, cx)
                .on_click(move |_, _, cx| {
                    AppState::apply(cx, |state| state.commit_action_ring_opacity_percent(pct));
                })
        }))
}

fn timeout_segment(current: u8, cx: &App) -> ButtonGroup {
    ButtonGroup::new("ring-timeout-presets")
        .outline()
        .children([5u8, 15, 30, 0].map(|secs| {
            let label: SharedString = if secs == 0 {
                tr!("action_ring.timeout_never")
            } else {
                SharedString::from(format!("{secs} s"))
            };
            Button::new(("ring-timeout-preset", usize::from(secs)))
                .compact()
                .label(label)
                .selected(current == secs)
                .selected_segment(current == secs, cx)
                .on_click(move |_, _, cx| {
                    AppState::apply(cx, |state| state.commit_action_ring_timeout_seconds(secs));
                })
        }))
}

fn action_ring_editor_state(
    cx: &Context<ActionRingPanel>,
) -> (ActionRingConfig, ActionRingLayout, Option<String>) {
    AppState::try_read(cx).map_or_else(
        || {
            let ring = ActionRingConfig::default();
            let layout = ring.default.clone();
            (ring, layout, None)
        },
        |state| {
            let ring = state.current_action_ring();
            let layout = state.current_action_ring_layout();
            let sub_ring = state.editing_action_ring_sub_ring().map(str::to_owned);
            (ring, layout, sub_ring)
        },
    )
}

fn editor_input(
    state: &mut Option<Entity<InputState>>,
    placeholder: impl Into<SharedString>,
    window: &mut Window,
    cx: &mut Context<ActionRingPanel>,
) -> Entity<InputState> {
    let placeholder = placeholder.into();
    let state = state
        .get_or_insert_with(|| {
            cx.new(|cx| InputState::new(window, cx).placeholder(placeholder.clone()))
        })
        .clone();
    crate::ui::components::localize_placeholder(&state, placeholder, window, cx);
    state
}

fn size_segment(current: ActionRingSize, cx: &App) -> ButtonGroup {
    ButtonGroup::new("ring-size")
        .outline()
        .children(ActionRingSize::ALL.map(|size| {
            let (id, label) = match size {
                ActionRingSize::Small => ("ring-size-small", tr!("action_ring.size_small")),
                ActionRingSize::Medium => ("ring-size-medium", tr!("action_ring.size_medium")),
                ActionRingSize::Large => ("ring-size-large", tr!("action_ring.size_large")),
            };
            Button::new(id)
                .label(label)
                .selected(current == size)
                .selected_segment(current == size, cx)
                .on_click(move |_, _, cx| {
                    AppState::apply(cx, |state| state.commit_action_ring_size(size));
                })
        }))
}

fn current_device_supports_haptics(cx: &Context<ActionRingPanel>) -> bool {
    AppState::try_read(cx).is_some_and(|state| {
        state.editing_shared_action_ring_scope()
            || state
                .current_record()
                .is_some_and(|record| record.capabilities_or_presumed().haptic_feedback)
    })
}

pub(crate) fn accent_preview_color(accent: RingSlotAccent, is_dark: bool) -> Hsla {
    match (accent, is_dark) {
        (RingSlotAccent::Blue, true) => Hsla {
            h: 207.0 / 360.0,
            s: 0.90,
            l: 0.58,
            a: 1.0,
        },
        (RingSlotAccent::Blue, false) => Hsla {
            h: 207.0 / 360.0,
            s: 0.90,
            l: 0.40,
            a: 1.0,
        },
        (RingSlotAccent::Teal, true) => Hsla {
            h: 182.0 / 360.0,
            s: 0.72,
            l: 0.50,
            a: 1.0,
        },
        (RingSlotAccent::Teal, false) => Hsla {
            h: 182.0 / 360.0,
            s: 0.78,
            l: 0.33,
            a: 1.0,
        },
        (RingSlotAccent::Green, true) => Hsla {
            h: 145.0 / 360.0,
            s: 0.64,
            l: 0.50,
            a: 1.0,
        },
        (RingSlotAccent::Green, false) => Hsla {
            h: 145.0 / 360.0,
            s: 0.68,
            l: 0.32,
            a: 1.0,
        },
        (RingSlotAccent::Amber, true) => Hsla {
            h: 38.0 / 360.0,
            s: 0.85,
            l: 0.56,
            a: 1.0,
        },
        (RingSlotAccent::Amber, false) => Hsla {
            h: 34.0 / 360.0,
            s: 0.88,
            l: 0.36,
            a: 1.0,
        },
        (RingSlotAccent::Coral, true) => Hsla {
            h: 10.0 / 360.0,
            s: 0.78,
            l: 0.60,
            a: 1.0,
        },
        (RingSlotAccent::Coral, false) => Hsla {
            h: 10.0 / 360.0,
            s: 0.78,
            l: 0.40,
            a: 1.0,
        },
        (RingSlotAccent::Slate, true) => Hsla {
            h: 215.0 / 360.0,
            s: 0.20,
            l: 0.62,
            a: 1.0,
        },
        (RingSlotAccent::Slate, false) => Hsla {
            h: 215.0 / 360.0,
            s: 0.20,
            l: 0.40,
            a: 1.0,
        },
    }
}

fn ring_preview(
    ring: &ActionRingConfig,
    layout: &ActionRingLayout,
    selected_slot: ActionRingSlot,
    view: &Entity<ActionRingPanel>,
    pal: Palette,
    cx: &App,
) -> impl IntoElement {
    let has_clipboard = AppState::try_read(cx)
        .and_then(AppState::copied_action_ring_slot)
        .is_some();

    div()
        .debug_selector(|| "ring-radial-preview".into())
        .relative()
        .flex_none()
        .size(px(PREVIEW_SIZE))
        .child(
            div()
                .absolute()
                .left(px(24.0))
                .top(px(24.0))
                .size(px(PREVIEW_SIZE - 48.0))
                .rounded_full()
                .border_1()
                .border_color(pal.border)
                .bg(if pal.is_high_contrast {
                    pal.page
                } else {
                    pal.muted
                }),
        )
        .child(
            div()
                .absolute()
                .left(px(PREVIEW_SIZE / 2.0 - 24.0))
                .top(px(PREVIEW_SIZE / 2.0 - 24.0))
                .size(px(48.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .border_1()
                .border_color(pal.border)
                .bg(pal.panel)
                .child(
                    svg()
                        .path(RING_CANCEL_ICON)
                        .size(px(20.0))
                        .flex_none()
                        .text_color(pal.text_muted),
                ),
        )
        .children(ActionRingSlot::ALL.into_iter().map(|slot| {
            slot_button(
                slot,
                layout.slots.get(&slot),
                selected_slot,
                ring.show_number_badges,
                has_clipboard,
                view,
                pal,
            )
        }))
}

#[expect(
    clippy::too_many_lines,
    reason = "radial slot preview composes unclipped outer wrapper, custom icon button, dual-binding wheel pill, badges, drag-swap, and context menu"
)]
fn slot_button(
    slot: ActionRingSlot,
    entry: Option<&ActionRingEntry>,
    selected_slot: ActionRingSlot,
    show_number_badges: bool,
    has_clipboard: bool,
    view: &Entity<ActionRingPanel>,
    pal: Palette,
) -> impl IntoElement {
    let selected = selected_slot == slot;
    let index = slot.index();
    let (left, top) = slot.placement(PREVIEW_SIZE, PREVIEW_RADIUS, PREVIEW_SLOT_SIZE);
    let label = entry.map_or_else(
        || tr!("action_ring.empty_slot").to_string(),
        entry_tooltip_caption,
    );
    let custom_file = entry
        .and_then(ActionRingEntry::custom_icon_path)
        .and_then(openlogi_core::paths::resolve_custom_icon_path)
        .filter(|p| p.is_file() && std::fs::metadata(p).is_ok_and(|m| m.len() > 0));
    let builtin_icon_path = entry.map(|entry| {
        entry.custom_icon().map_or_else(
            || action_icon_path(entry.action()),
            ActionRingIcon::asset_path,
        )
    });
    let icon_path = if custom_file.is_some() {
        None
    } else {
        builtin_icon_path
    };
    let has_icon = custom_file.is_some() || icon_path.is_some();
    let adjust_icon_path = entry
        .and_then(ActionRingEntry::adjust)
        .map(|spec| spec.default_icon().asset_path());
    let has_adjust = adjust_icon_path.is_some();
    let keep_open = entry.is_some_and(ActionRingEntry::keep_open);
    let custom_accent = entry
        .and_then(ActionRingEntry::accent)
        .map(|accent| accent_preview_color(accent, pal.page.l < 0.5));
    let border_color = match (custom_accent, selected) {
        (Some(custom), _) => custom,
        (None, true) => pal.accent,
        (None, false) => pal.border,
    };
    let accessible_label = label.clone();
    let drag_label = SharedString::from(label.clone());
    let selected_view = view.clone();
    let drop_view = view.clone();
    let glyph_color = if selected {
        pal.text_primary
    } else {
        pal.text_muted
    };
    let entry_clone = entry.cloned();
    let nav_jump = entry.and_then(|e| match e.action() {
        Action::OpenSubRing(sub_id) => Some(Some(sub_id.clone())),
        Action::OpenMainRing => Some(None),
        _ => None,
    });

    // Outer container is intentionally unclipped so top-left `#1..8`, top-right
    // `keep_open`, and the bottom `[icon -/+]` 2-way wheel pill never clip to
    // `BaseButton`'s rounded 52x52 circle when dual mouse + wheel actions are bound.
    div()
        .debug_selector(move || format!("ring-preview-slot-{index}"))
        .absolute()
        .left(px(left))
        .top(px(top))
        .size(px(PREVIEW_SLOT_SIZE))
        .child(
            BaseButton::new(("action-ring-slot", index))
                .selected(selected)
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .when(has_adjust, |btn| btn.pb(px(4.0)))
                .rounded_full()
                .border_2()
                .border_color(border_color)
                .bg(pal.control)
                .selected_palette_fill(selected, pal)
                .when(selected && custom_accent.is_some(), |btn| {
                    btn.shadow(vec![
                        BoxShadow {
                            color: pal.accent,
                            offset: point(px(0.0), px(0.0)),
                            blur_radius: px(0.0),
                            spread_radius: px(3.0),
                            inset: false,
                        },
                        BoxShadow {
                            color: pal.panel,
                            offset: point(px(0.0), px(0.0)),
                            blur_radius: px(0.0),
                            spread_radius: px(1.0),
                            inset: false,
                        },
                    ])
                })
                .text_color(glyph_color)
                .cursor_pointer()
                .accessibility_label(accessible_label)
                .tooltip(move |window, cx| Tooltip::new(label.clone()).build(window, cx))
                .on_drag(
                    DraggedRingSlot {
                        slot,
                        label: drag_label,
                    },
                    |dragged, _, _, cx| cx.new(|_| dragged.clone()),
                )
                .drag_over::<DraggedRingSlot>(move |style, _, _, _| style.border_color(pal.accent))
                .on_drop(move |dragged: &DraggedRingSlot, window, cx| {
                    let from = dragged.slot;
                    if from != slot {
                        AppState::apply(cx, |state| {
                            state.commit_swap_action_ring_slots(from, slot)
                        });
                        drop_view.update(cx, |panel, cx| panel.select_slot(slot, window, cx));
                    }
                })
                .when_some(custom_file, |button, file| {
                    let is_svg = file
                        .extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("svg"));
                    if is_svg {
                        button.child(
                            svg()
                                .external_path(SharedString::from(
                                    file.to_string_lossy().into_owned(),
                                ))
                                .size(px(20.0))
                                .text_color(glyph_color),
                        )
                    } else {
                        let fallback_path = builtin_icon_path.unwrap_or(ACTIONS_RING_ICON);
                        button.child(img(file).size(px(20.0)).with_fallback(move || {
                            svg()
                                .path(fallback_path)
                                .size(px(20.0))
                                .text_color(glyph_color)
                                .into_any_element()
                        }))
                    }
                })
                .when_some(icon_path, |button, path| {
                    button.child(svg().path(path).size(px(20.0)).text_color(glyph_color))
                })
                .when(!has_icon, |button| {
                    button.child(Icon::new(IconName::Plus).size_4())
                })
                .pressable_fill(selected, pal)
                .focus_visible(move |style| style.focus_ring(pal))
                .on_click(move |_, window, cx| {
                    selected_view.update(cx, |panel, cx| {
                        panel.select_slot(slot, window, cx);
                    });
                })
                .context_menu(move |menu, _window, _cx| {
                    let entry_for_copy = entry_clone.clone();
                    let has_entry = entry_for_copy.is_some();
                    let jump_target = nav_jump.clone();
                    let menu = if let Some(target_ring) = jump_target {
                        let item_label = if target_ring.is_some() {
                            tr!("action_ring.edit_sub_ring_folder")
                        } else {
                            tr!("action_ring.back_to_main_ring")
                        };
                        menu.item(
                            PopupMenuItem::new(item_label)
                                .icon(IconName::FolderOpen)
                                .on_click(move |_, _, cx| {
                                    let next_ring = target_ring.clone();
                                    AppState::apply(cx, |state| {
                                        state.set_editing_action_ring_sub_ring(next_ring)
                                    });
                                }),
                        )
                        .item(PopupMenuItem::separator())
                    } else {
                        menu
                    };
                    let menu = if let Some(to_copy) = entry_for_copy {
                        menu.item(PopupMenuItem::new(tr!("action_ring.copy_slot")).on_click(
                            move |_, _, cx| {
                                let copied = to_copy.clone();
                                AppState::apply(cx, |state| state.copy_action_ring_slot(copied));
                            },
                        ))
                    } else {
                        menu
                    };
                    let menu = if has_clipboard {
                        menu.item(PopupMenuItem::new(tr!("action_ring.paste_slot")).on_click(
                            move |_, _, cx| {
                                AppState::apply(cx, |state| {
                                    state.commit_paste_action_ring_slot(slot)
                                });
                            },
                        ))
                    } else {
                        menu
                    };
                    let menu = if slot == selected_slot {
                        menu
                    } else {
                        menu.item(
                            PopupMenuItem::new(tr!("action_ring.swap_with_selected")).on_click(
                                move |_, _, cx| {
                                    AppState::apply(cx, |state| {
                                        state.commit_swap_action_ring_slots(slot, selected_slot)
                                    });
                                },
                            ),
                        )
                    };
                    if !has_entry {
                        return menu;
                    }
                    menu.item(PopupMenuItem::separator())
                        .item(
                            PopupMenuItem::new(tr!("action_ring.reset_slot_presentation"))
                                .on_click(move |_, _, cx| {
                                    AppState::apply(cx, |state| {
                                        state.commit_reset_action_ring_slot_presentation(slot)
                                    });
                                }),
                        )
                        .item(
                            PopupMenuItem::new(tr!("action_ring.clear_slot"))
                                .icon(IconName::Delete)
                                .on_click(move |_, _, cx| {
                                    AppState::apply(cx, |state| {
                                        state.commit_action_ring_slot(slot, None)
                                    });
                                }),
                        )
                }),
        )
        .when(show_number_badges, |wrap| {
            wrap.child(
                div()
                    .debug_selector(move || format!("ring-slot-number-badge-{index}"))
                    .absolute()
                    .top(px(-4.0))
                    .left(px(-4.0))
                    .size(px(16.0))
                    .rounded_full()
                    .border_1()
                    .border_color(pal.border)
                    .bg(pal.panel)
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(10.0))
                    .text_color(pal.text_muted)
                    .child(format!("{}", slot.number_badge())),
            )
        })
        .when(keep_open, |wrap| {
            wrap.child(
                div()
                    .debug_selector(move || format!("ring-slot-keep-open-badge-{index}"))
                    .absolute()
                    .top(px(-2.0))
                    .right(px(-2.0))
                    .size(px(9.0))
                    .rounded_full()
                    .border_1()
                    .border_color(pal.panel)
                    .bg(pal.accent),
            )
        })
        .when_some(adjust_icon_path, |wrap, adj_icon| {
            wrap.child(
                h_flex()
                    .debug_selector(move || format!("ring-slot-adjust-badge-{index}"))
                    .absolute()
                    .bottom(px(-7.0))
                    .left(px(-4.0))
                    .right(px(-4.0))
                    .justify_center()
                    .child(
                        h_flex()
                            .items_center()
                            .gap_0p5()
                            .px_1()
                            .py(px(1.0))
                            .rounded(px(4.0))
                            .border_1()
                            .border_color(if selected { pal.accent } else { pal.border })
                            .bg(pal.panel)
                            .child(
                                svg()
                                    .path(adj_icon)
                                    .size(px(10.0))
                                    .flex_none()
                                    .text_color(pal.text_primary),
                            )
                            .child(
                                div()
                                    .text_size(px(9.0))
                                    .line_height(px(10.0))
                                    .text_color(pal.text_primary)
                                    .child("-/+"),
                            ),
                    ),
            )
        })
}

fn entry_caption(entry: &ActionRingEntry) -> SharedString {
    entry.custom_label().map_or_else(
        || localized_action_label(entry.action()),
        |label| SharedString::from(label.to_owned()),
    )
}

fn entry_tooltip_caption(entry: &ActionRingEntry) -> String {
    let click = entry_caption(entry);
    match entry.adjust() {
        Some(spec) => {
            let wheel_label = rust_i18n::t!(spec.translation_key());
            format!("{click}  |  {wheel_label} (-/+)")
        }
        None => click.to_string(),
    }
}

#[cfg(test)]
mod tests;
