//! Inline editors for the parameterised power-user actions, shown inside the
//! config panel (the side inspector) once one is selected from the list.
//!
//! Each editor reuses the shared [`compact_panel`] surface. Draft state lives on
//! the [`FunctionRowView`] so it survives re-rendering. Closing the editor
//! returns to the action list; the panel itself closes when the key is
//! deselected.
//!
//! [`compact_panel`]: crate::features::binding_editor::compact_panel

#![expect(
    clippy::needless_pass_by_value,
    clippy::redundant_closure_for_method_calls,
    reason = "GPUI builders take owned Copy palette values; entity.update wants closures"
)]

use std::rc::Rc;

use super::function_row::{
    EditorOutcome, EditorState, EditorTransition, FunctionRowView, KeyTarget, bound_action,
    commit_key_action,
};
use crate::features::binding_editor::{PickFn, application_editor, compact_panel, divider, title};
use crate::features::workflow_editor::{
    WorkflowDraft, WorkflowEditorCallbacks, render_workflow_editor,
};
use crate::state::AppState;
use crate::ui::components::control_input;
use crate::ui::theme::{Palette, Typography as _};
use gpui::{
    App, Entity, InteractiveElement as _, IntoElement, ParentElement, Styled, div,
    prelude::FluentBuilder as _, px,
};
use gpui_kit::component::{
    button::{Button, ButtonVariants},
    h_flex,
    input::InputState,
    scroll::ScrollableElement as _,
    v_flex,
};
use openlogi_core::binding::{Action, WorkflowStep};

/// Which power-user editor is showing for the selected key.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum PowerUserKind {
    CustomShortcut,
    OpenApplication,
    TypeText,
    RunAppleScript,
    RunShellCommand,
    Workflow,
}

impl PowerUserKind {
    pub(crate) fn heading_key(self) -> &'static str {
        match self {
            Self::CustomShortcut => "action_ring.custom_shortcut",
            Self::OpenApplication => "action_ring.open_application_or_folder",
            Self::TypeText => "actions.type_text_heading",
            Self::RunAppleScript => "actions.run_applescript_heading",
            Self::RunShellCommand => "actions.run_shell_command_heading",
            Self::Workflow => "actions.workflow_heading",
        }
    }
}

pub(crate) fn text_editor_placeholder(kind: PowerUserKind) -> gpui::SharedString {
    match kind {
        PowerUserKind::CustomShortcut => tr!("action_ring.shortcut_e_g_cmd_plus_shift_plus_p"),
        PowerUserKind::OpenApplication => tr!("action_ring.application_folder_path_or_url"),
        PowerUserKind::TypeText => tr!("actions.type_text_placeholder"),
        PowerUserKind::RunAppleScript => "display dialog \"Hello\"".into(),
        PowerUserKind::RunShellCommand => "echo hello".into(),
        PowerUserKind::Workflow => "".into(),
    }
}

pub(crate) fn text_editor_seed(action: Option<&Action>, kind: PowerUserKind) -> String {
    match (action, kind) {
        (Some(Action::CustomShortcut(combo)), PowerUserKind::CustomShortcut) => {
            combo.rendered_label()
        }
        (Some(Action::TypeText(text)), PowerUserKind::TypeText)
        | (Some(Action::RunAppleScript(text)), PowerUserKind::RunAppleScript)
        | (Some(Action::RunShellCommand(text)), PowerUserKind::RunShellCommand) => text.clone(),
        (Some(Action::OpenApplication(target)), PowerUserKind::OpenApplication) => {
            target.path().to_owned()
        }
        _ => String::new(),
    }
}

pub(crate) fn workflow_editor_seed(action: Option<&Action>) -> Vec<WorkflowStep> {
    match action {
        Some(Action::Workflow(steps)) => steps.clone(),
        _ => Vec::new(),
    }
}

/// Render the editor card for `editor`, replacing the panel's action list.
pub(super) fn editor_card(
    target: KeyTarget,
    editor: &EditorState,
    view: &Entity<FunctionRowView>,
    pal: Palette,
) -> gpui::Div {
    match editor {
        EditorState::Closed => compact_panel(pal)
            .w(px(300.))
            .child(title(tr!("keyboard.editor_unavailable"), pal)),
        EditorState::Workflow {
            steps,
            draft,
            input,
            ..
        } => match input.clone() {
            Some(input_state) => {
                workflow_editor_card(target, steps, draft, &input_state, view, pal)
            }
            None => compact_panel(pal)
                .w(px(320.))
                .child(title(tr!("keyboard.editor_unavailable"), pal)),
        },
        EditorState::Application { input, invalid, .. } => match input.clone() {
            Some(state) => application_editor_card(target, state, *invalid, view, pal),
            None => compact_panel(pal)
                .w(px(300.))
                .child(title(tr!("keyboard.editor_unavailable"), pal)),
        },
        EditorState::CustomShortcut { input, invalid, .. } => match input.clone() {
            Some(state) => text_editor_card(
                target,
                PowerUserKind::CustomShortcut,
                state,
                *invalid,
                view,
                pal,
            ),
            None => compact_panel(pal)
                .w(px(300.))
                .child(title(tr!("keyboard.editor_unavailable"), pal)),
        },
        EditorState::Text { kind, input, .. } => match input.clone() {
            Some(state) => {
                text_editor_card(target, kind.power_user_kind(), state, false, view, pal)
            }
            None => compact_panel(pal)
                .w(px(300.))
                .child(title(tr!("keyboard.editor_unavailable"), pal)),
        },
    }
}

/// The Custom Shortcut / TypeText / RunAppleScript / RunShellCommand editors
/// share a single text field; only the commit wrapping differs. Save rejects a
/// shortcut that does not parse, and `invalid` then shows the field's error.
fn text_editor_card(
    target: KeyTarget,
    kind: PowerUserKind,
    text_state: Entity<InputState>,
    invalid: bool,
    view: &Entity<FunctionRowView>,
    pal: Palette,
) -> gpui::Div {
    let heading = tr!(kind.heading_key());
    let key_name = target.label();

    compact_panel(pal)
        .w(px(300.))
        .child(title(
            tr!("actions.action_key_summary", action => heading, key => key_name),
            pal,
        ))
        .child(divider(pal))
        .child(
            v_flex()
                .p_2()
                .gap_2()
                .child(
                    div()
                        .debug_selector(|| "key-editor-text-input".into())
                        .child(control_input(&text_state).cleanable(true)),
                )
                .when(invalid, |editor| {
                    editor.child(
                        div()
                            .debug_selector(|| "key-editor-text-error".into())
                            .text_caption()
                            .text_color(pal.text_danger)
                            .child(tr!("action_ring.custom_action_invalid_input")),
                    )
                })
                .child(editor_action_row(target, view)),
        )
}

/// The mouse inspector's "Open Application or Folder" editor, committing to
/// the key on Add, with a Cancel back to the list.
fn application_editor_card(
    target: KeyTarget,
    text_state: Entity<InputState>,
    invalid: bool,
    view: &Entity<FunctionRowView>,
    pal: Palette,
) -> gpui::Div {
    let heading = tr!(PowerUserKind::OpenApplication.heading_key());
    let key_name = target.label();
    let view_pick = view.clone();
    let commit_target = target.clone();
    let on_pick: PickFn = Rc::new(move |action, _window, cx| {
        let outcome = view_pick.update(cx, |v, vcx| {
            let out = v.transition_editor(EditorTransition::CommitApplication {
                expected_target: &commit_target,
                picked: action,
            });
            vcx.notify();
            out
        });
        if let EditorOutcome::Commit {
            target: committed,
            action,
        } = outcome
        {
            AppState::apply(cx, |state| {
                let action = keep_application_name(bound_action(state, &committed), action);
                commit_key_action(state, &committed, Some(action))
            });
        }
    });
    let view_invalid = view.clone();
    let on_invalid = Rc::new(move |cx: &mut App| {
        view_invalid.update(cx, |v, vcx| v.mark_editor_invalid(vcx));
    });
    let view_cancel = view.clone();

    compact_panel(pal)
        .w(px(300.))
        .child(title(
            tr!("actions.action_key_summary", action => heading, key => key_name),
            pal,
        ))
        .child(divider(pal))
        .child(
            v_flex()
                .p_2()
                .gap_2()
                .child(application_editor(
                    "key-editor",
                    &text_state,
                    invalid,
                    on_invalid,
                    &on_pick,
                    pal,
                ))
                .child(
                    h_flex().justify_end().child(
                        Button::new("editor-cancel")
                            .ghost()
                            .label(tr!("common.cancel"))
                            .on_click(move |_e, _window, cx| {
                                view_cancel.update(cx, |v, vcx| v.close_editor(vcx));
                            }),
                    ),
                ),
        )
}

/// The shared editor only knows the path, so re-adding the bound path would
/// drop the target's saved display name. Keep the bound target in that case.
fn keep_application_name(bound: Option<Action>, picked: Action) -> Action {
    match (bound, &picked) {
        (Some(Action::OpenApplication(bound)), Action::OpenApplication(target))
            if bound.path() == target.path() =>
        {
            Action::OpenApplication(bound)
        }
        _ => picked,
    }
}

/// Cancel (back to list) + Save (commit the drafted text).
fn editor_action_row(target: KeyTarget, view: &Entity<FunctionRowView>) -> impl IntoElement {
    let view_save = view.clone();
    let view_cancel = view.clone();

    h_flex()
        .gap_2()
        .justify_end()
        .child(
            Button::new("editor-cancel")
                .ghost()
                .label(tr!("common.cancel"))
                .on_click(move |_e, _window, cx| {
                    view_cancel.update(cx, |v, vcx| v.close_editor(vcx));
                }),
        )
        .child(
            Button::new("editor-save")
                .debug_selector(|| "key-editor-save".into())
                .primary()
                .label(tr!("common.save"))
                .on_click(move |_e, _window, cx| {
                    let text = view_save
                        .read(cx)
                        .text_state()
                        .map_or_else(Default::default, |s| s.read(cx).value().to_string());
                    let outcome = view_save.update(cx, |v, vcx| {
                        let out = v.transition_editor(EditorTransition::CommitText {
                            expected_target: &target,
                            raw_text: text,
                        });
                        vcx.notify();
                        out
                    });
                    if let EditorOutcome::Commit {
                        target: committed,
                        action,
                    } = outcome
                    {
                        AppState::apply(cx, |state| {
                            commit_key_action(state, &committed, Some(action))
                        });
                    }
                }),
        )
}

fn build_workflow_callbacks(
    target: KeyTarget,
    view: &Entity<FunctionRowView>,
) -> WorkflowEditorCallbacks {
    WorkflowEditorCallbacks {
        on_select_kind: Rc::new({
            let v = view.clone();
            move |kind, window, cx| {
                v.update(cx, |v, vcx| v.set_workflow_kind(kind, window, vcx));
            }
        }),
        on_select_mouse: Rc::new({
            let v = view.clone();
            move |button, _, cx| {
                v.update(cx, |v, vcx| v.set_workflow_mouse_button(button, vcx));
            }
        }),
        on_select_delay: Rc::new({
            let v = view.clone();
            move |ms, window, cx| {
                v.update(cx, |v, vcx| v.set_workflow_delay(ms, window, vcx));
            }
        }),
        on_edit_step: Rc::new({
            let v = view.clone();
            move |idx, window, cx| {
                v.update(cx, |v, vcx| v.edit_workflow_step(idx, window, vcx));
            }
        }),
        on_move_up: Rc::new({
            let v = view.clone();
            move |idx, _, cx| {
                v.update(cx, |v, vcx| v.move_workflow_step_up(idx, vcx));
            }
        }),
        on_move_down: Rc::new({
            let v = view.clone();
            move |idx, _, cx| {
                v.update(cx, |v, vcx| v.move_workflow_step_down(idx, vcx));
            }
        }),
        on_remove_step: Rc::new({
            let v = view.clone();
            move |idx, _, cx| {
                v.update(cx, |v, vcx| v.remove_workflow_step(idx, vcx));
            }
        }),
        on_submit_step: Rc::new({
            let v = view.clone();
            move |window, cx| {
                v.update(cx, |v, vcx| v.submit_workflow_step(window, vcx));
            }
        }),
        on_cancel_edit: Rc::new({
            let v = view.clone();
            move |window, cx| {
                v.update(cx, |v, vcx| v.cancel_workflow_step_edit(window, vcx));
            }
        }),
        on_save: Rc::new({
            let v = view.clone();
            move |_, cx| {
                let outcome = v.update(cx, |v, vcx| {
                    let out = v.transition_editor(EditorTransition::CommitWorkflow {
                        expected_target: &target,
                    });
                    vcx.notify();
                    out
                });
                if let EditorOutcome::Commit {
                    target: committed,
                    action,
                } = outcome
                {
                    AppState::apply(cx, |state| {
                        commit_key_action(state, &committed, Some(action))
                    });
                }
            }
        }),
        on_cancel: Some(Rc::new({
            let v = view.clone();
            move |_, cx| {
                v.update(cx, |v, vcx| v.close_editor(vcx));
            }
        })),
    }
}

/// The Smart Actions (Workflow) editor backed by the shared Fluent 2 inline editor.
fn workflow_editor_card(
    target: KeyTarget,
    steps: &[WorkflowStep],
    draft: &WorkflowDraft,
    input: &Entity<InputState>,
    view: &Entity<FunctionRowView>,
    pal: Palette,
) -> gpui::Div {
    let key_name = target.label();
    let callbacks = build_workflow_callbacks(target, view);

    compact_panel(pal)
        .w(px(320.))
        .max_h_full()
        .child(title(
            tr!("actions.workflow_key_summary", key => key_name),
            pal,
        ))
        .child(divider(pal))
        .child(
            div()
                .id("key-wf-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scrollbar()
                .p_2()
                .child(render_workflow_editor(
                    "key-wf", steps, draft, input, callbacks, pal,
                )),
        )
}

#[cfg(test)]
mod tests {
    use openlogi_core::binding::KeyCombo;

    use super::*;

    #[test]
    fn text_editor_seed_only_uses_matching_power_user_action() {
        assert_eq!(
            text_editor_seed(
                Some(&Action::RunAppleScript(
                    "tell app \"Finder\" to activate".into()
                )),
                PowerUserKind::RunAppleScript,
            ),
            "tell app \"Finder\" to activate"
        );
        assert_eq!(
            text_editor_seed(
                Some(&Action::RunShellCommand("echo nope".into())),
                PowerUserKind::RunAppleScript,
            ),
            ""
        );
    }

    /// The Custom Shortcut editor reopens on the bound chord, written so Save
    /// parses it back to the same chord.
    #[test]
    fn custom_shortcut_seed_parses_back_to_the_bound_chord() {
        let combo: KeyCombo = "Win+Shift+S".parse().expect("a valid chord");
        let seed = text_editor_seed(
            Some(&Action::CustomShortcut(combo.clone())),
            PowerUserKind::CustomShortcut,
        );
        assert_eq!(seed.parse::<KeyCombo>(), Ok(combo));
        assert_eq!(
            text_editor_seed(Some(&Action::Copy), PowerUserKind::CustomShortcut),
            ""
        );
    }

    #[test]
    fn workflow_editor_seed_only_uses_workflow_action() {
        let steps = vec![WorkflowStep::TypeText("hello".into())];
        assert_eq!(
            workflow_editor_seed(Some(&Action::Workflow(steps.clone()))),
            steps
        );
        assert!(
            workflow_editor_seed(Some(&Action::RunAppleScript(
                "display dialog \"Hello\"".into()
            )))
            .is_empty()
        );
    }
}
