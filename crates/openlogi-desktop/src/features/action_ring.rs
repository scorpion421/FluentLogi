//! Eight-slot Actions Ring editor for the active device.

mod action_icons;
mod editor;

use crate::ui::theme::FocusRingStyle as _;
use gpui::{
    App, AppContext as _, Context, Entity, FocusHandle, Focusable, InteractiveElement, IntoElement,
    ParentElement, Render, ScrollHandle, SharedString, StatefulInteractiveElement as _, Styled,
    StyledImage as _, Subscription, Window, div, img, prelude::FluentBuilder as _, px, svg,
};
use gpui_kit::base::Button as BaseButton;
use gpui_kit::component::{
    Icon, IconName, Selectable as _,
    button::{Button, ButtonGroup},
    h_flex,
    input::InputState,
    tooltip::Tooltip,
    v_flex,
};
use openlogi_core::binding::{
    Action, ActionRingConfig, ActionRingEntry, ActionRingIcon, ActionRingLayout, ActionRingSize,
    ActionRingSlot, MouseButton, RingAction, WorkflowStep,
};
use openlogi_ui::action_icons::RING_CANCEL_ICON;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use self::action_icons::action_icon_path;
use self::editor::{PowerUserInputs, WorkflowSlotProps, action_library};
use crate::features::keyboard::editors::{PowerUserKind, text_editor_placeholder};
use crate::features::workflow_editor::{
    WorkflowDraft, WorkflowEditorCallbacks, WorkflowStepKind, move_step_down, move_step_up,
    remove_step, upsert_step,
};
use crate::state::{AppState, StateEvent};
use crate::ui::action::localized_action_label;
use crate::ui::components::{Pill, Toggle, control_input, stacked_row, toggle_row};
use crate::ui::theme::{self, Palette, PressableStyle as _, SelectableStyle as _, Typography as _};

#[derive(Clone, Debug, PartialEq, Eq)]
struct RingEditScope {
    device: Option<String>,
    app: Option<String>,
    sub_ring: Option<String>,
    slot: ActionRingSlot,
}

/// Stateful Actions Ring editor. Ring configuration itself lives in
/// [`AppState`]; this entity owns selection and editor input state.
pub struct ActionRingPanel {
    focus_handle: FocusHandle,
    selected_slot: ActionRingSlot,
    edit_scope: Option<RingEditScope>,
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
    /// Create the editor and repaint it after any config/device change.
    pub fn new(cx: &mut Context<Self>) -> Self {
        let state_obs =
            AppState::repaint_on(cx, |event| matches!(event, StateEvent::BindingsChanged(_)));
        Self {
            focus_handle: cx.focus_handle(),
            selected_slot: ActionRingSlot::Top,
            edit_scope: None,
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

    fn sync_edit_scope(
        &mut self,
        layout: &ActionRingLayout,
        active_sub_ring: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (device, app) = AppState::try_read(cx).map_or((None, None), |state| {
            (
                state
                    .current_record()
                    .map(crate::state::DeviceRecord::record_key),
                state.editing_action_ring_app().map(str::to_owned),
            )
        });
        let next_scope = RingEditScope {
            device,
            app,
            sub_ring: active_sub_ring.map(str::to_owned),
            slot: self.selected_slot,
        };
        if self.edit_scope.as_ref() == Some(&next_scope) {
            return;
        }
        self.edit_scope = Some(next_scope);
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
        if let Some(input) = &self.workflow_step_input {
            input.update(cx, |input, cx| input.set_value("", window, cx));
        }
    }

    fn select_slot(&mut self, slot: ActionRingSlot, window: &mut Window, cx: &mut Context<Self>) {
        self.selected_slot = slot;
        self.workflow_open = false;
        self.workflow_draft = WorkflowDraft::default();
        self.workflow_steps = AppState::try_read(cx)
            .and_then(|state| {
                state
                    .current_action_ring_layout()
                    .slots
                    .get(&slot)
                    .and_then(|entry| match entry.action() {
                        Action::Workflow(steps) => Some(steps.clone()),
                        _ => None,
                    })
            })
            .unwrap_or_default();
        let current_icon_path = AppState::try_read(cx)
            .and_then(|state| {
                state
                    .current_action_ring_layout()
                    .slots
                    .get(&slot)
                    .and_then(ActionRingEntry::custom_icon_path)
                    .map(str::to_owned)
            })
            .unwrap_or_default();
        if let Some(input) = &self.custom_icon_path_input {
            input.update(cx, |input, cx| {
                input.set_value(current_icon_path, window, cx);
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

    /// Get-or-create the Power User text inputs, split out of `render`
    /// to keep it under clippy's line budget.
    fn power_user_inputs(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> PowerUserInputs {
        PowerUserInputs {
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
        }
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
        reason = "renders profile bar, sub-ring selector, ring preview, switches, and slot library in one responsive layout"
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
        let workflow_step_input = editor_input(
            &mut self.workflow_step_input,
            self.workflow_draft.kind.placeholder(),
            window,
            cx,
        );
        let power_user = self.power_user_inputs(window, cx);
        self.sync_edit_scope(&layout, active_sub_ring.as_deref(), window, cx);
        let view = cx.entity();
        let sub_ring_ids: Vec<String> = ring.sub_rings.keys().cloned().collect();
        let assignable_sub_rings: &[String] = if active_sub_ring.is_none() {
            &sub_ring_ids
        } else {
            &[]
        };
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
            .child(sub_ring_selector_bar(
                &sub_ring_ids,
                active_sub_ring.as_deref(),
                &sub_ring_name_input,
                pal,
            ))
            .child(
                // The editor wraps below the ring when the window is too narrow
                // for both, rather than clipping them. The ring's own switches
                // sit under it, beside the taller editor, so the page fits one
                // screen at the larger interface scales.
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
                            .child(ring_preview(&layout, self.selected_slot, &view, pal))
                            .child(ring_switches(&ring, haptics_supported, pal, cx)),
                    )
                    .child(action_library(
                        self.selected_slot,
                        layout.slots.get(&self.selected_slot),
                        &application_input,
                        &shortcut_input,
                        &power_user,
                        assignable_sub_rings,
                        Some(workflow_props),
                        &self.library_scroll,
                        pal,
                        cx,
                    )),
            )
    }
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

/// The settings that apply to the whole ring: whether a button press opens
/// it, its size, and its haptics on a device that has them.
fn ring_switches(
    ring: &ActionRingConfig,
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
        // Three segments beside the caption leave it a few words per line in
        // this column, so the segment goes under the text instead.
        .child(stacked_row(
            "ring-size-row",
            pal,
            tr!("action_ring.ring_size"),
            tr!("action_ring.ring_size_description"),
            size_segment(ring.size, cx),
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
    // Callers pass a per-render `tr!` string, so a cached input follows a live
    // language switch instead of keeping the placeholder it was built with.
    crate::ui::components::localize_placeholder(&state, placeholder, window, cx);
    state
}

/// Small / Medium / Large. Each button commits its own size: the group's own
/// `on_click` hears only pointer clicks, so Enter and Space on a focused
/// segment would not reach it.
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
        state
            .current_record()
            .is_some_and(|record| record.capabilities_or_presumed().haptic_feedback)
    })
}

const PREVIEW_SIZE: f32 = 320.0;
const PREVIEW_RADIUS: f32 = 106.0;
const PREVIEW_SLOT_SIZE: f32 = 50.0;

fn ring_preview(
    layout: &ActionRingLayout,
    selected_slot: ActionRingSlot,
    view: &Entity<ActionRingPanel>,
    pal: Palette,
) -> impl IntoElement {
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
                // An `svg` paints only with its own text colour.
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
                selected_slot == slot,
                view,
                pal,
            )
        }))
}

fn slot_button(
    slot: ActionRingSlot,
    entry: Option<&ActionRingEntry>,
    selected: bool,
    view: &Entity<ActionRingPanel>,
    pal: Palette,
) -> impl IntoElement {
    let index = slot.index();
    let (left, top) = slot.placement(PREVIEW_SIZE, PREVIEW_RADIUS, PREVIEW_SLOT_SIZE);
    let label = entry.map_or_else(
        || tr!("action_ring.empty_slot").to_string(),
        |entry| entry_caption(entry).to_string(),
    );
    let custom_file = entry
        .and_then(ActionRingEntry::custom_icon_path)
        .filter(|path| {
            let p = Path::new(path);
            p.is_file() && std::fs::metadata(p).is_ok_and(|m| m.len() > 0)
        })
        .map(PathBuf::from);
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
    let accessible_label = label.clone();
    let selected_view = view.clone();
    let glyph_color = if selected {
        pal.text_primary
    } else {
        pal.text_muted
    };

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
        .border_color(if selected { pal.accent } else { pal.border })
        .bg(if selected {
            theme::accent_tint_for(pal.accent)
        } else {
            pal.control
        })
        .text_color(glyph_color)
        .cursor_pointer()
        .accessibility_label(accessible_label)
        .tooltip(move |window, cx| Tooltip::new(label.clone()).build(window, cx))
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
        .pressable_fill(selected, pal)
        .focus_visible(move |style| style.focus_ring(pal))
        .on_click(move |_, window, cx| {
            selected_view.update(cx, |panel, cx| {
                panel.select_slot(slot, window, cx);
            });
        })
}

/// The name a populated slot shows in the preview: the label the user gave it,
/// verbatim, or its action's localized name. The agent makes the same choice
/// for the ring itself, so the preview and the ring name a slot alike.
fn entry_caption(entry: &ActionRingEntry) -> SharedString {
    entry.custom_label().map_or_else(
        || localized_action_label(entry.action()),
        |label| SharedString::from(label.to_owned()),
    )
}

#[cfg(test)]
mod tests;
