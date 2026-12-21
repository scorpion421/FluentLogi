//! Windows Fluent 2 Actions Ring Studio 2.0: shared cross-device ring &
//! per-device overrides, global keyboard shortcut recorder, 3-level sub-ring
//! folders, drag-and-drop & right-click slot operations, 2-way analog slot
//! adjusters, portable custom icons, and 1-click live overlay preview.

mod action_icons;
mod editor;

use crate::ui::theme::FocusRingStyle as _;
use gpui::{
    App, AppContext as _, Context, Entity, FocusHandle, Focusable, Hsla, InteractiveElement,
    IntoElement, ParentElement, PathPromptOptions, Render, ScrollHandle, SharedString,
    StatefulInteractiveElement as _, Styled, StyledImage as _, Subscription, Window, div, img,
    prelude::FluentBuilder as _, px, svg,
};
use gpui_kit::base::Button as BaseButton;
use gpui_kit::component::{
    Icon, IconName, Selectable as _,
    button::{Button, ButtonGroup, ButtonVariants as _},
    h_flex,
    input::InputState,
    menu::{ContextMenuExt as _, PopupMenuItem},
    tooltip::Tooltip,
    v_flex,
};
use openlogi_core::binding::{
    Action, ActionRingActivationMode, ActionRingConfig, ActionRingEntry, ActionRingIcon,
    ActionRingLayout, ActionRingSize, ActionRingSlot, KeyCombo, MouseButton, RingAction,
    RingSlotAccent, WorkflowStep,
};
use openlogi_ui::action_icons::RING_CANCEL_ICON;
use std::rc::Rc;

use self::action_icons::action_icon_path;
use self::editor::{PowerUserInputs, WorkflowSlotProps, action_library};
use crate::features::binding_editor::{Recording, RecordsShortcut, ShortcutRecorder};
use crate::features::keyboard::editors::{PowerUserKind, text_editor_placeholder};
use crate::features::workflow_editor::{
    WorkflowDraft, WorkflowEditorCallbacks, WorkflowStepKind, move_step_down, move_step_up,
    remove_step, upsert_step,
};
use crate::state::{AppState, StateEvent, import_custom_icon_to_data_dir};
use crate::ui::action::localized_action_label;
use crate::ui::components::{Pill, Toggle, control_input, stacked_row, toggle_row};
use crate::ui::theme::{self, Palette, PressableStyle as _, SelectableStyle as _, Typography as _};

#[derive(Clone, Debug, PartialEq, Eq)]
struct RingEditScope {
    shared: bool,
    device: Option<String>,
    app: Option<String>,
    sub_ring: Option<String>,
    slot: ActionRingSlot,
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

/// Stateful Actions Ring Studio editor. Ring configuration lives in [`AppState`];
/// this entity owns selection, transient search/input state, and shortcut recording.
pub struct ActionRingPanel {
    focus_handle: FocusHandle,
    hotkey_focus: FocusHandle,
    hotkey_recorder: Option<ShortcutRecorder>,
    hotkey_error: Option<HotkeyRecordError>,
    icon_import_error: Option<String>,
    confirm_reset_all: bool,
    selected_slot: ActionRingSlot,
    edit_scope: Option<RingEditScope>,
    search_input: Option<Entity<InputState>>,
    custom_label_input: Option<Entity<InputState>>,
    hold_ms_input: Option<Entity<InputState>>,
    application_input: Option<Entity<InputState>>,
    shortcut_input: Option<Entity<InputState>>,
    type_text_input: Option<Entity<InputState>>,
    applescript_input: Option<Entity<InputState>>,
    shell_command_input: Option<Entity<InputState>>,
    custom_icon_path_input: Option<Entity<InputState>>,
    sub_ring_name_input: Option<Entity<InputState>>,
    workflow_step_input: Option<Entity<InputState>>,
    workflow_steps: Vec<WorkflowStep>,
    workflow_draft: WorkflowDraft,
    workflow_open: bool,
    library_scroll: ScrollHandle,
    #[expect(dead_code, reason = "held to keep the AppState subscription alive")]
    state_obs: Subscription,
}

impl ActionRingPanel {
    /// Create the editor and repaint it after any config/device/language change.
    pub fn new(cx: &mut Context<Self>) -> Self {
        let state_obs = AppState::repaint_on(cx, |event| {
            matches!(
                event,
                StateEvent::BindingsChanged(_)
                    | StateEvent::SettingsChanged
                    | StateEvent::DeviceSelected(_)
                    | StateEvent::LanguageChanged
            )
        });
        Self {
            focus_handle: cx.focus_handle(),
            hotkey_focus: cx.focus_handle(),
            hotkey_recorder: None,
            hotkey_error: None,
            icon_import_error: None,
            confirm_reset_all: false,
            selected_slot: ActionRingSlot::Top,
            edit_scope: None,
            search_input: None,
            custom_label_input: None,
            hold_ms_input: None,
            application_input: None,
            shortcut_input: None,
            type_text_input: None,
            applescript_input: None,
            shell_command_input: None,
            custom_icon_path_input: None,
            sub_ring_name_input: None,
            workflow_step_input: None,
            workflow_steps: Vec::new(),
            workflow_draft: WorkflowDraft::default(),
            workflow_open: false,
            library_scroll: ScrollHandle::new(),
            state_obs,
        }
    }

    fn toggle_hotkey_recording(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.hotkey_recorder.take().is_some() {
            if let Some(state) = AppState::try_read(cx) {
                state.set_smooth_scroll_hotkey_recording(false);
            }
            cx.notify();
            return;
        }
        self.hotkey_error = None;
        if let Some(state) = AppState::try_read(cx) {
            state.set_smooth_scroll_hotkey_recording(true);
        }
        self.hotkey_recorder = Some(ShortcutRecorder::start(&self.hotkey_focus, window, cx));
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
        let next_scope = RingEditScope {
            shared,
            device,
            app,
            sub_ring: active_sub_ring.map(str::to_owned),
            slot: self.selected_slot,
        };
        if self.edit_scope.as_ref() == Some(&next_scope) {
            return;
        }
        self.edit_scope = Some(next_scope);
        self.confirm_reset_all = false;
        self.icon_import_error = None;
        self.workflow_open = false;
        self.workflow_draft = WorkflowDraft::default();
        self.workflow_steps = layout
            .slots
            .get(&self.selected_slot)
            .and_then(|entry| match entry.action() {
                Action::Workflow(steps) => Some(steps.clone()),
                _ => None,
            })
            .unwrap_or_default();
        let current_icon_path = layout
            .slots
            .get(&self.selected_slot)
            .and_then(ActionRingEntry::custom_icon_path)
            .unwrap_or_default()
            .to_owned();
        if let Some(input) = &self.custom_icon_path_input {
            input.update(cx, |input, cx| {
                input.set_value(current_icon_path, window, cx);
            });
        }
        let current_label = layout
            .slots
            .get(&self.selected_slot)
            .and_then(ActionRingEntry::custom_label)
            .unwrap_or_default()
            .to_owned();
        if let Some(input) = &self.custom_label_input {
            input.update(cx, |input, cx| {
                input.set_value(current_label, window, cx);
            });
        }
        if let Some(input) = &self.hold_ms_input {
            input.update(cx, |input, cx| {
                input.set_value(ring.hold_threshold_ms.to_string(), window, cx);
            });
        }
        if let Some(input) = &self.workflow_step_input {
            input.update(cx, |input, cx| input.set_value("", window, cx));
        }
    }

    fn select_slot(&mut self, slot: ActionRingSlot, window: &mut Window, cx: &mut Context<Self>) {
        self.selected_slot = slot;
        self.icon_import_error = None;
        self.workflow_open = false;
        self.workflow_draft = WorkflowDraft::default();
        let entry = AppState::try_read(cx)
            .and_then(|state| state.current_action_ring_layout().slots.get(&slot).cloned());
        self.workflow_steps = entry
            .as_ref()
            .and_then(|e| match e.action() {
                Action::Workflow(steps) => Some(steps.clone()),
                _ => None,
            })
            .unwrap_or_default();
        let current_icon_path = entry
            .as_ref()
            .and_then(ActionRingEntry::custom_icon_path)
            .unwrap_or_default()
            .to_owned();
        if let Some(input) = &self.custom_icon_path_input {
            input.update(cx, |input, cx| {
                input.set_value(current_icon_path, window, cx);
            });
        }
        let current_label = entry
            .as_ref()
            .and_then(ActionRingEntry::custom_label)
            .unwrap_or_default()
            .to_owned();
        if let Some(input) = &self.custom_label_input {
            input.update(cx, |input, cx| {
                input.set_value(current_label, window, cx);
            });
        }
        cx.notify();
    }

    fn toggle_workflow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.workflow_open = !self.workflow_open;
        if self.workflow_open {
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
        let Some(step) = self.workflow_draft.build_step(&raw) else {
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
        cx.notify();
    }

    fn edit_workflow_step(&mut self, idx: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(step) = self.workflow_steps.get(idx).cloned() else {
            return;
        };
        let seed = self.workflow_draft.load_step(idx, &step);
        if let Some(input) = &self.workflow_step_input {
            input.update(cx, |input, cx| input.set_value(seed, window, cx));
        }
        cx.notify();
    }

    fn cancel_workflow_step_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.workflow_draft.editing_index = None;
        self.workflow_draft.invalid = false;
        if let Some(input) = &self.workflow_step_input {
            input.update(cx, |input, cx| input.set_value("", window, cx));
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
        self.workflow_open = false;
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
                v_close.update(cx, |this, cx| this.toggle_workflow(window, cx));
            })),
        }
    }

    fn power_user_inputs(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> PowerUserInputs {
        let browse_view = cx.entity();
        let slot = self.selected_slot;
        PowerUserInputs {
            search: editor_input(
                &mut self.search_input,
                tr!("action_ring.search_actions_placeholder"),
                window,
                cx,
            ),
            custom_label: editor_input(
                &mut self.custom_label_input,
                tr!("action_ring.custom_label_placeholder"),
                window,
                cx,
            ),
            type_text: editor_input(
                &mut self.type_text_input,
                text_editor_placeholder(PowerUserKind::TypeText),
                window,
                cx,
            ),
            applescript: editor_input(
                &mut self.applescript_input,
                text_editor_placeholder(PowerUserKind::RunAppleScript),
                window,
                cx,
            ),
            shell_command: editor_input(
                &mut self.shell_command_input,
                text_editor_placeholder(PowerUserKind::RunShellCommand),
                window,
                cx,
            ),
            custom_icon_path: editor_input(
                &mut self.custom_icon_path_input,
                tr!("action_ring.custom_icon_file"),
                window,
                cx,
            ),
            icon_import_error: self.icon_import_error.clone(),
            on_browse_icon: Some(Rc::new(move |_, cx| {
                browse_view.update(cx, |this, cx| this.browse_custom_icon(slot, cx));
            })),
        }
    }
}

impl RecordsShortcut for ActionRingPanel {
    fn shortcut_recorded(
        &mut self,
        recording: Recording,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.hotkey_recorder = None;
        if let Some(state) = AppState::try_read(cx) {
            state.set_smooth_scroll_hotkey_recording(false);
        }
        match recording {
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
        reason = "renders Studio header, scope bar, 3-level sub-ring bar, interactive 8-slot preview, behavior switches, and slot inspector"
    )]
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pal = theme::palette(cx);
        let (ring, layout, active_sub_ring) = action_ring_editor_state(cx);
        let haptics_supported = current_device_supports_haptics(cx);
        let application_input = editor_input(
            &mut self.application_input,
            tr!("action_ring.application_folder_path_or_url"),
            window,
            cx,
        );
        let shortcut_input = editor_input(
            &mut self.shortcut_input,
            tr!("action_ring.shortcut_e_g_cmd_plus_shift_plus_p"),
            window,
            cx,
        );
        let sub_ring_name_input = editor_input(
            &mut self.sub_ring_name_input,
            tr!("presets.sub_ring_name_placeholder"),
            window,
            cx,
        );
        let hold_ms_input = editor_input(
            &mut self.hold_ms_input,
            "250",
            window,
            cx,
        );
        let workflow_step_input = editor_input(
            &mut self.workflow_step_input,
            self.workflow_draft.kind.placeholder(),
            window,
            cx,
        );
        self.sync_edit_scope(&ring, &layout, active_sub_ring.as_deref(), window, cx);
        let power_user = self.power_user_inputs(window, cx);
        let view = cx.entity();
        let sub_ring_ids: Vec<String> = ring.sub_rings.keys().cloned().collect();
        let assignable_sub_rings: Vec<String> = sub_ring_ids
            .iter()
            .filter(|candidate| ring.can_link_sub_ring(active_sub_ring.as_deref(), candidate))
            .cloned()
            .collect();
        let toggle_view = view.clone();
        let workflow_props = WorkflowSlotProps {
            open: self.workflow_open,
            steps: &self.workflow_steps,
            draft: &self.workflow_draft,
            input: &workflow_step_input,
            on_toggle: Rc::new(move |window, cx| {
                toggle_view.update(cx, |this, cx| this.toggle_workflow(window, cx));
            }),
            callbacks: Self::workflow_callbacks(&view),
        };

        v_flex()
            .w_full()
            .gap_4()
            .tab_group()
            .track_focus(&self.focus_handle)
            .child(self.render_header(pal, cx))
            .children(render_scope_card(pal, cx))
            .child(sub_ring_selector_bar(
                &sub_ring_ids,
                active_sub_ring.as_deref(),
                &sub_ring_name_input,
                pal,
            ))
            .child(
                h_flex()
                    .w_full()
                    .flex_wrap()
                    .items_start()
                    .justify_center()
                    .gap_4()
                    .child(
                        v_flex()
                            .flex_none()
                            .w(px(PREVIEW_SIZE))
                            .gap_4()
                            .child(ring_preview(
                                &ring,
                                &layout,
                                self.selected_slot,
                                &view,
                                pal,
                                cx,
                            ))
                            .child(self.render_hotkey_and_triggers_card(pal, cx))
                            .child(ring_switches(
                                &ring,
                                &hold_ms_input,
                                haptics_supported,
                                pal,
                                cx,
                            )),
                    )
                    .child(action_library(
                        self.selected_slot,
                        layout.slots.get(&self.selected_slot),
                        &application_input,
                        &shortcut_input,
                        &power_user,
                        &assignable_sub_rings,
                        Some(workflow_props),
                        &self.library_scroll,
                        pal,
                        cx,
                    )),
            )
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
        let recording = self.hotkey_recorder.is_some();
        let (shortcut_label, has_shortcut, conflict, triggers) =
            AppState::try_read(cx).map_or_else(
                || (None, false, None, Vec::new()),
                |state| {
                    let shortcut = state.shared_action_ring_shortcut().map(KeyCombo::rendered_label);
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
) -> impl IntoElement {
    let create_input = name_input.clone();
    let active_delete = active_sub_ring.map(str::to_owned);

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
                .w(px(140.0))
                .child(control_input(name_input).cleanable(true)),
        )
        .child(
            Button::new("ring-sub-create")
                .compact()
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
                    .compact()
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
                    .child(
                        div()
                            .text_caption()
                            .text_color(pal.text_muted)
                            .child("ms"),
                    )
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

pub(crate) fn accent_preview_color(accent: RingSlotAccent) -> Hsla {
    match accent {
        RingSlotAccent::Blue => Hsla {
            h: 207.0 / 360.0,
            s: 0.90,
            l: 0.54,
            a: 0.95,
        },
        RingSlotAccent::Teal => Hsla {
            h: 182.0 / 360.0,
            s: 0.72,
            l: 0.46,
            a: 0.95,
        },
        RingSlotAccent::Green => Hsla {
            h: 145.0 / 360.0,
            s: 0.64,
            l: 0.46,
            a: 0.95,
        },
        RingSlotAccent::Amber => Hsla {
            h: 38.0 / 360.0,
            s: 0.85,
            l: 0.52,
            a: 0.95,
        },
        RingSlotAccent::Coral => Hsla {
            h: 10.0 / 360.0,
            s: 0.78,
            l: 0.56,
            a: 0.95,
        },
        RingSlotAccent::Slate => Hsla {
            h: 215.0 / 360.0,
            s: 0.18,
            l: 0.56,
            a: 0.90,
        },
    }
}

const PREVIEW_SIZE: f32 = 320.0;
const PREVIEW_RADIUS: f32 = 106.0;
const PREVIEW_SLOT_SIZE: f32 = 50.0;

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
                .bg(pal.panel),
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
                .bg(pal.muted)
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
    reason = "slot preview bubble integrates custom icon resolution, badges, drag-and-drop swap, and right-click context menu"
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
        |entry| entry_caption(entry).to_string(),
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
    let has_adjust = entry.and_then(ActionRingEntry::adjust).is_some();
    let keep_open = entry.is_some_and(ActionRingEntry::keep_open);
    let border_color = if selected {
        pal.accent
    } else if let Some(accent) = entry.and_then(ActionRingEntry::accent) {
        accent_preview_color(accent)
    } else {
        pal.border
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
    let folder_target = entry.and_then(|e| match e.action() {
        Action::OpenSubRing(sub_id) => Some(sub_id.clone()),
        _ => None,
    });

    BaseButton::new(("action-ring-slot", index))
        .selected(selected)
        .absolute()
        .left(px(left))
        .top(px(top))
        .size(px(PREVIEW_SLOT_SIZE))
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .border_2()
        .border_color(border_color)
        .bg(if selected {
            theme::accent_tint_for(pal.accent)
        } else {
            pal.control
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
                AppState::apply(cx, |state| state.commit_swap_action_ring_slots(from, slot));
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
                        .external_path(SharedString::from(file.to_string_lossy().into_owned()))
                        .size(px(20.0))
                        .text_color(glyph_color),
                )
            } else {
                let fallback_path = builtin_icon_path.unwrap_or("action-icons/sparkles.svg");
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
        .when(show_number_badges, |button| {
            button.child(
                div()
                    .absolute()
                    .top(px(-3.0))
                    .left(px(-3.0))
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
        .when(has_adjust, |button| {
            button.child(
                div()
                    .absolute()
                    .bottom(px(-4.0))
                    .px_1()
                    .rounded(px(3.0))
                    .border_1()
                    .border_color(pal.border)
                    .bg(pal.panel)
                    .text_size(px(9.0))
                    .text_color(pal.text_primary)
                    .child("-/+"),
            )
        })
        .when(keep_open, |button| {
            button.child(
                div()
                    .absolute()
                    .top(px(-2.0))
                    .right(px(-2.0))
                    .size(px(8.0))
                    .rounded_full()
                    .bg(pal.accent),
            )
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
            let folder_id = folder_target.clone();
            let menu = if let Some(sub_id) = folder_id {
                menu.item(
                    PopupMenuItem::new(tr!("action_ring.edit_sub_ring_folder"))
                        .icon(IconName::Folder)
                        .on_click(move |_, _, cx| {
                            let target = sub_id.clone();
                            AppState::apply(cx, |state| {
                                state.set_editing_action_ring_sub_ring(Some(target))
                            });
                        }),
                )
                .item(PopupMenuItem::separator())
            } else {
                menu
            };
            let menu = if let Some(to_copy) = entry_for_copy {
                menu.item(
                    PopupMenuItem::new(tr!("action_ring.copy_slot")).on_click(move |_, _, cx| {
                        let copied = to_copy.clone();
                        AppState::apply(cx, |state| state.copy_action_ring_slot(copied));
                    }),
                )
            } else {
                menu
            };
            let menu = if has_clipboard {
                menu.item(
                    PopupMenuItem::new(tr!("action_ring.paste_slot")).on_click(move |_, _, cx| {
                        AppState::apply(cx, |state| state.commit_paste_action_ring_slot(slot));
                    }),
                )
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
                    PopupMenuItem::new(tr!("action_ring.reset_slot_presentation")).on_click(
                        move |_, _, cx| {
                            AppState::apply(cx, |state| {
                                state.commit_reset_action_ring_slot_presentation(slot)
                            });
                        },
                    ),
                )
                .item(
                    PopupMenuItem::new(tr!("action_ring.clear_slot"))
                        .icon(IconName::Delete)
                        .on_click(move |_, _, cx| {
                            AppState::apply(cx, |state| state.commit_action_ring_slot(slot, None));
                        }),
                )
        })
}

fn entry_caption(entry: &ActionRingEntry) -> SharedString {
    entry.custom_label().map_or_else(
        || localized_action_label(entry.action()),
        |label| SharedString::from(label.to_owned()),
    )
}

#[cfg(test)]
mod tests;
