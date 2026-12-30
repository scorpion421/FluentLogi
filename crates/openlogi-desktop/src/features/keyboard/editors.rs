//! Inline editors for the parameterised power-user actions, shown inside the
//! docked Fluent 2 right-hand inspector rail once one is selected from the
//! action list.
//!
//! Draft state lives on [`FunctionRowView`] so it survives re-rendering.
//! Closing the editor returns to the selected key's action list; deselecting
//! the key returns to the full key overview.

#![expect(
    clippy::needless_pass_by_value,
    clippy::redundant_closure_for_method_calls,
    reason = "GPUI builders take owned Copy palette values; entity.update wants closures"
)]

use std::rc::Rc;

use super::function_row::{
    EditorOutcome, EditorState, EditorTransition, FunctionRowView, KeyTarget, LongPressArm,
    bound_action, commit_key_action_with_arm,
};
use crate::features::binding_editor::{OpenTargetState, PickFn, open_target_fields};
use crate::features::workflow_editor::{
    MOUSE_BUTTONS, WorkflowDraft, WorkflowEditorCallbacks, mouse_button_short_label,
    render_workflow_editor,
};
use crate::state::AppState;
use crate::ui::components::{Pill, control_input};
use crate::ui::theme::{Palette, Typography as _};
use gpui::{
    Entity, InteractiveElement as _, IntoElement, ParentElement, SharedString, Styled, div,
    prelude::FluentBuilder as _,
};
use gpui_kit::component::{
    IconName, Selectable as _,
    button::{Button, ButtonVariants},
    h_flex,
    input::InputState,
    scroll::ScrollableElement as _,
    v_flex,
};
use openlogi_core::binding::{
    Action, BareModifiers, ClickCount, KeyCombo, ModifiedClick, MouseButton, WorkflowStep,
};

/// Whether a keyboard Custom Shortcut editor binds a tap, a held chord, or
/// held modifiers paired with a tapped key.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum KeyboardShortcutMode {
    #[default]
    Tap,
    Hold,
    HoldModifiersTapKey,
}

impl KeyboardShortcutMode {
    pub(crate) fn from_action(action: Option<&Action>) -> Self {
        match action {
            Some(Action::HoldShortcut(_)) => Self::Hold,
            Some(Action::TapKeyHoldingModifiers(_)) => Self::HoldModifiersTapKey,
            _ => Self::Tap,
        }
    }

    pub(crate) fn action(self, combo: KeyCombo) -> Action {
        match self {
            Self::Tap => Action::CustomShortcut(combo),
            Self::Hold => Action::HoldShortcut(combo),
            Self::HoldModifiersTapKey => Action::TapKeyHoldingModifiers(combo),
        }
    }
}

/// Which modifier pill in [`HoldModifierDraft`] to flip.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum HoldModifierFlag {
    Ctrl,
    Shift,
    Alt,
    Win,
}

/// Draft modifier mask for `Action::HoldModifier` in the keyboard inspector.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "four independent keyboard modifier toggle pills"
)]
pub(crate) struct HoldModifierDraft {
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
    pub(crate) fn from_action(action: Option<&Action>) -> Self {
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

    pub(crate) fn toggle(&mut self, flag: HoldModifierFlag) {
        match flag {
            HoldModifierFlag::Ctrl => self.ctrl = !self.ctrl,
            HoldModifierFlag::Shift => self.shift = !self.shift,
            HoldModifierFlag::Alt => self.alt = !self.alt,
            HoldModifierFlag::Win => self.win = !self.win,
        }
    }

    pub(crate) fn build(self) -> Option<Action> {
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

/// Draft modifier + mouse button + click count state for `Action::ModifiedClick`
/// in the keyboard inspector.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "four independent keyboard modifier toggle pills"
)]
pub(crate) struct KeyboardModifiedClickDraft {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub win: bool,
    pub button: MouseButton,
    pub count: ClickCount,
}

impl Default for KeyboardModifiedClickDraft {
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

impl KeyboardModifiedClickDraft {
    #[must_use]
    pub(crate) fn from_action(action: Option<&Action>) -> Self {
        let Some(Action::ModifiedClick(spec)) = action else {
            return Self::default();
        };
        let label = spec.modifiers.rendered_label();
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
            button: spec.button,
            count: spec.count,
        }
    }

    pub(crate) fn toggle_modifier(&mut self, flag: HoldModifierFlag) {
        match flag {
            HoldModifierFlag::Ctrl => self.ctrl = !self.ctrl,
            HoldModifierFlag::Shift => self.shift = !self.shift,
            HoldModifierFlag::Alt => self.alt = !self.alt,
            HoldModifierFlag::Win => self.win = !self.win,
        }
    }

    #[must_use]
    pub(crate) fn build(self) -> Option<Action> {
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

/// Which power-user editor is showing for the selected key.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum PowerUserKind {
    CustomShortcut,
    HoldModifier,
    ModifiedClick,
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
            Self::HoldModifier => "actions.hold_modifier",
            Self::ModifiedClick => "actions.modified_click",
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
        PowerUserKind::CustomShortcut => crate::features::binding_editor::shortcut_placeholder(),
        PowerUserKind::OpenApplication => tr!("action_ring.open_target_file_placeholder"),
        PowerUserKind::TypeText => tr!("actions.type_text_placeholder"),
        PowerUserKind::RunAppleScript => "display dialog \"Hello\"".into(),
        PowerUserKind::RunShellCommand => "echo hello".into(),
        PowerUserKind::Workflow | PowerUserKind::HoldModifier | PowerUserKind::ModifiedClick => {
            "".into()
        }
    }
}

pub(crate) fn text_editor_seed(action: Option<&Action>, kind: PowerUserKind) -> String {
    match (action, kind) {
        (
            Some(
                Action::CustomShortcut(combo)
                | Action::HoldShortcut(combo)
                | Action::TapKeyHoldingModifiers(combo),
            ),
            PowerUserKind::CustomShortcut,
        ) => combo.rendered_label(),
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

/// Shared docked Fluent 2 inspector shell for a Power User inline editor.
fn docked_editor_shell(
    heading: gpui::SharedString,
    key_name: gpui::SharedString,
    view: &Entity<FunctionRowView>,
    pal: Palette,
) -> gpui::Div {
    let view_back = view.clone();
    let back_label = key_name.clone();
    v_flex()
        .w_full()
        .h_full()
        .min_h_0()
        .overflow_hidden()
        .bg(pal.panel)
        .child(
            v_flex()
                .flex_shrink_0()
                .w_full()
                .px_4()
                .pt_3()
                .pb_3()
                .gap_1p5()
                .border_b_1()
                .border_color(pal.border)
                .child(
                    h_flex().items_center().child(
                        Button::new("editor-back")
                            .debug_selector(|| "key-editor-back".into())
                            .ghost()
                            .compact()
                            .icon(IconName::ChevronLeft)
                            .label(back_label)
                            .on_click(move |_e, _window, cx| {
                                view_back.update(cx, |v, vcx| v.close_editor(vcx));
                            }),
                    ),
                )
                .child(div().text_heading().child(heading))
                .child(
                    div()
                        .text_caption()
                        .text_color(pal.text_muted)
                        .child(key_name),
                ),
        )
}

fn unavailable_editor_shell(
    key_name: gpui::SharedString,
    view: &Entity<FunctionRowView>,
    pal: Palette,
) -> gpui::Div {
    docked_editor_shell(tr!("keyboard.editor_unavailable"), key_name, view, pal)
}

/// Render the editor view for `editor`, replacing the inspector's action list.
pub(super) fn editor_card(
    target: KeyTarget,
    key_name: gpui::SharedString,
    editor: &EditorState,
    recording_shortcut: (bool, gpui::FocusHandle),
    long_press_arm: Option<LongPressArm>,
    view: &Entity<FunctionRowView>,
    pal: Palette,
) -> gpui::Div {
    match editor {
        EditorState::Closed => unavailable_editor_shell(key_name, view, pal),
        EditorState::Workflow {
            steps,
            draft,
            input,
            open_target,
            ..
        } => match input.clone() {
            Some(input_state) => workflow_editor_card(
                target,
                key_name,
                steps,
                draft,
                &input_state,
                open_target.as_ref(),
                long_press_arm,
                view,
                pal,
            ),
            None => unavailable_editor_shell(key_name, view, pal),
        },
        EditorState::Application {
            open_target,
            invalid,
            ..
        } => match open_target.clone() {
            Some(state) => application_editor_card(
                target,
                key_name,
                state,
                *invalid,
                long_press_arm,
                view,
                pal,
            ),
            None => unavailable_editor_shell(key_name, view, pal),
        },
        EditorState::CustomShortcut {
            input,
            invalid,
            mode,
            ..
        } => match input.clone() {
            Some(state) => {
                let allows_hold =
                    !matches!(target, KeyTarget::FunctionKey(_)) && long_press_arm.is_none();
                text_editor_card(
                    target,
                    key_name,
                    PowerUserKind::CustomShortcut,
                    state,
                    *invalid,
                    Some(recording_shortcut),
                    allows_hold.then_some(*mode),
                    long_press_arm,
                    view,
                    pal,
                )
            }
            None => unavailable_editor_shell(key_name, view, pal),
        },
        EditorState::HoldModifier { draft, invalid, .. } => {
            hold_modifier_editor_card(target, key_name, *draft, *invalid, view, pal)
        }
        EditorState::ModifiedClick { draft, invalid, .. } => modified_click_editor_card(
            target,
            key_name,
            *draft,
            *invalid,
            long_press_arm,
            view,
            pal,
        ),
        EditorState::Text { kind, input, .. } => match input.clone() {
            Some(state) => text_editor_card(
                target,
                key_name,
                kind.power_user_kind(),
                state,
                false,
                None,
                None,
                long_press_arm,
                view,
                pal,
            ),
            None => unavailable_editor_shell(key_name, view, pal),
        },
    }
}

/// The Custom Shortcut / TypeText / RunAppleScript / RunShellCommand editors
/// share a single text field; only the commit wrapping differs. Save rejects a
/// shortcut that does not parse, and `invalid` then shows the field's error.
#[expect(
    clippy::too_many_arguments,
    reason = "shared inline text editor supports optional shortcut recording and 3-way hold mode"
)]
fn text_editor_card(
    target: KeyTarget,
    key_name: gpui::SharedString,
    kind: PowerUserKind,
    text_state: Entity<InputState>,
    invalid: bool,
    shortcut_record: Option<(bool, gpui::FocusHandle)>,
    shortcut_mode: Option<KeyboardShortcutMode>,
    long_press_arm: Option<LongPressArm>,
    view: &Entity<FunctionRowView>,
    pal: Palette,
) -> gpui::Div {
    let heading = tr!(kind.heading_key());
    let recording = shortcut_record.as_ref().is_some_and(|(active, _)| *active);
    let record_view = view.clone();

    docked_editor_shell(heading, key_name, view, pal).child(
        v_flex()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .p_4()
            .gap_3()
            .when_some(shortcut_mode, |editor, active_mode| {
                let modes = [
                    (
                        "key-shortcut-mode-tap",
                        KeyboardShortcutMode::Tap,
                        tr!("actions.shortcut_tap"),
                    ),
                    (
                        "key-shortcut-mode-hold",
                        KeyboardShortcutMode::Hold,
                        tr!("actions.shortcut_hold"),
                    ),
                    (
                        "key-shortcut-mode-hold-mods",
                        KeyboardShortcutMode::HoldModifiersTapKey,
                        tr!("actions.shortcut_hold_modifiers"),
                    ),
                ];
                editor.child(h_flex().w_full().flex_wrap().gap_1p5().children(
                    modes.into_iter().map(|(id, mode, label)| {
                        let view_mode = view.clone();
                        Pill::new(id, label).selected(active_mode == mode).on_click(
                            move |_, _, cx| {
                                view_mode.update(cx, |v, vcx| v.set_shortcut_mode(mode, vcx));
                            },
                        )
                    }),
                ))
            })
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .debug_selector(|| "key-editor-text-input".into())
                            .child(control_input(&text_state).cleanable(true)),
                    )
                    .when_some(shortcut_record, |row, (_, record_focus)| {
                        row.child(
                            div().track_focus(&record_focus).child(
                                Button::new("key-editor-record")
                                    .debug_selector(|| "key-editor-record".into())
                                    .compact()
                                    .selected(recording)
                                    .label(if recording {
                                        tr!("common.cancel")
                                    } else {
                                        tr!("actions.record_shortcut")
                                    })
                                    .on_click(move |_, window, cx| {
                                        record_view.update(cx, |v, vcx| {
                                            v.toggle_shortcut_recording(window, vcx);
                                        });
                                    }),
                            ),
                        )
                    }),
            )
            .when(recording, |editor| {
                editor.child(
                    div()
                        .debug_selector(|| "key-editor-recording-hint".into())
                        .text_caption()
                        .text_color(pal.text_muted)
                        .child(tr!("actions.press_the_shortcut_to_record")),
                )
            })
            .when(invalid, |editor| {
                editor.child(
                    div()
                        .debug_selector(|| "key-editor-text-error".into())
                        .text_caption()
                        .text_color(pal.text_danger)
                        .child(tr!("action_ring.custom_action_invalid_input")),
                )
            })
            .child(editor_action_row(target, long_press_arm, view)),
    )
}

/// Inline builder for `Action::HoldModifier`: holds the selected modifier keys
/// for as long as the physical hardware key stays pressed.
fn hold_modifier_editor_card(
    target: KeyTarget,
    key_name: gpui::SharedString,
    draft: HoldModifierDraft,
    invalid: bool,
    view: &Entity<FunctionRowView>,
    pal: Palette,
) -> gpui::Div {
    let heading = tr!(PowerUserKind::HoldModifier.heading_key());
    let view_cancel = view.clone();
    let view_save = view.clone();
    let flags = [
        (
            "key-hold-mod-ctrl",
            HoldModifierFlag::Ctrl,
            "Ctrl",
            draft.ctrl,
        ),
        (
            "key-hold-mod-shift",
            HoldModifierFlag::Shift,
            "Shift",
            draft.shift,
        ),
        ("key-hold-mod-alt", HoldModifierFlag::Alt, "Alt", draft.alt),
        ("key-hold-mod-win", HoldModifierFlag::Win, "Win", draft.win),
    ];

    docked_editor_shell(heading, key_name, view, pal).child(
        v_flex()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .p_4()
            .gap_3()
            .child(
                div()
                    .text_caption()
                    .text_color(pal.text_muted)
                    .child(tr!("actions.hold_modifier_description")),
            )
            .child(
                h_flex()
                    .w_full()
                    .flex_wrap()
                    .gap_2()
                    .children(flags.into_iter().map(|(id, flag, label, active)| {
                        let view_flag = view.clone();
                        Pill::new(id, label)
                            .selected(active)
                            .on_click(move |_, _, cx| {
                                view_flag.update(cx, |v, vcx| v.toggle_hold_modifier(flag, vcx));
                            })
                    })),
            )
            .when(invalid, |editor| {
                editor.child(
                    div()
                        .text_caption()
                        .text_color(pal.text_danger)
                        .child(tr!("action_ring.custom_action_invalid_input")),
                )
            })
            .child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(
                        Button::new("hold-mod-cancel")
                            .ghost()
                            .label(tr!("common.cancel"))
                            .on_click(move |_e, _window, cx| {
                                view_cancel.update(cx, |v, vcx| v.close_editor(vcx));
                            }),
                    )
                    .child(
                        Button::new("hold-mod-save")
                            .primary()
                            .label(tr!("common.save"))
                            .on_click(move |_e, _window, cx| {
                                let outcome = view_save.update(cx, |v, vcx| {
                                    let out =
                                        v.transition_editor(EditorTransition::CommitHoldModifier {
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
                                        commit_key_action_with_arm(
                                            state,
                                            &committed,
                                            Some(action),
                                            None,
                                        )
                                    });
                                }
                            }),
                    ),
            ),
    )
}

fn keyboard_click_count_label(count: ClickCount) -> SharedString {
    match count {
        ClickCount::Single => tr!("classic_gems.click_count_single"),
        ClickCount::Double => tr!("classic_gems.click_count_double"),
        ClickCount::Triple => tr!("classic_gems.click_count_triple"),
    }
}

/// Inline builder for `Action::ModifiedClick` (`Ctrl`/`Shift`/`Alt`/`Win` +
/// `Left`/`Right`/`Middle` + `Single`/`Double`/`Triple` click count).
#[expect(
    clippy::too_many_lines,
    reason = "declarative GPUI layout for modifier, mouse button, and click-count pill groups"
)]
fn modified_click_editor_card(
    target: KeyTarget,
    key_name: gpui::SharedString,
    draft: KeyboardModifiedClickDraft,
    invalid: bool,
    long_press_arm: Option<LongPressArm>,
    view: &Entity<FunctionRowView>,
    pal: Palette,
) -> gpui::Div {
    let heading = tr!(PowerUserKind::ModifiedClick.heading_key());
    let view_cancel = view.clone();
    let view_save = view.clone();
    let flags = [
        (
            "key-modclick-ctrl",
            HoldModifierFlag::Ctrl,
            "Ctrl",
            draft.ctrl,
        ),
        (
            "key-modclick-shift",
            HoldModifierFlag::Shift,
            "Shift",
            draft.shift,
        ),
        ("key-modclick-alt", HoldModifierFlag::Alt, "Alt", draft.alt),
        ("key-modclick-win", HoldModifierFlag::Win, "Win", draft.win),
    ];

    docked_editor_shell(heading, key_name, view, pal).child(
        v_flex()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .p_4()
            .gap_3()
            .child(
                h_flex()
                    .w_full()
                    .flex_wrap()
                    .gap_2()
                    .children(flags.into_iter().map(|(id, flag, label, active)| {
                        let view_flag = view.clone();
                        Pill::new(id, label)
                            .selected(active)
                            .on_click(move |_, _, cx| {
                                view_flag
                                    .update(cx, |v, vcx| v.toggle_modified_click_flag(flag, vcx));
                            })
                    })),
            )
            .child(
                h_flex().w_full().flex_wrap().gap_2().children(
                    MOUSE_BUTTONS.into_iter().enumerate().map(|(idx, button)| {
                        let view_btn = view.clone();
                        Pill::new(("key-modclick-btn", idx), mouse_button_short_label(button))
                            .selected(draft.button == button)
                            .on_click(move |_, _, cx| {
                                view_btn.update(cx, |v, vcx| {
                                    v.set_modified_click_button(button, vcx);
                                });
                            })
                    }),
                ),
            )
            .child(
                h_flex()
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
                    .children(ClickCount::ALL.into_iter().enumerate().map(|(idx, count)| {
                        let view_cnt = view.clone();
                        Pill::new(("key-modclick-count", idx), keyboard_click_count_label(count))
                            .selected(draft.count == count)
                            .on_click(move |_, _, cx| {
                                view_cnt
                                    .update(cx, |v, vcx| v.set_modified_click_count(count, vcx));
                            })
                    })),
            )
            .when(invalid, |editor| {
                editor.child(
                    div()
                        .text_caption()
                        .text_color(pal.text_danger)
                        .child(tr!("action_ring.custom_action_invalid_input")),
                )
            })
            .child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(
                        Button::new("key-modclick-cancel")
                            .ghost()
                            .label(tr!("common.cancel"))
                            .on_click(move |_e, _window, cx| {
                                view_cancel.update(cx, |v, vcx| v.close_editor(vcx));
                            }),
                    )
                    .child(
                        Button::new("key-modclick-save")
                            .debug_selector(|| "key-modclick-save".into())
                            .primary()
                            .label(tr!("common.save"))
                            .on_click(move |_e, _window, cx| {
                                let outcome = view_save.update(cx, |v, vcx| {
                                    let out = v.transition_editor(
                                        EditorTransition::CommitModifiedClick {
                                            expected_target: &target,
                                        },
                                    );
                                    vcx.notify();
                                    out
                                });
                                if let EditorOutcome::Commit {
                                    target: committed,
                                    action,
                                } = outcome
                                {
                                    AppState::apply(cx, |state| {
                                        commit_key_action_with_arm(
                                            state,
                                            &committed,
                                            Some(action),
                                            long_press_arm,
                                        )
                                    });
                                }
                            }),
                    ),
            ),
    )
}

/// Separated "Open application or folder" editor (File / Folder / URL
/// dropdown, native `[...]` picker, and `+ Installed apps`), committing on Add
/// with side-by-side Cancel / Add footer buttons.
fn application_editor_card(
    target: KeyTarget,
    key_name: gpui::SharedString,
    open_target: Entity<OpenTargetState>,
    invalid: bool,
    long_press_arm: Option<LongPressArm>,
    view: &Entity<FunctionRowView>,
    pal: Palette,
) -> gpui::Div {
    let heading = tr!(PowerUserKind::OpenApplication.heading_key());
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
                commit_key_action_with_arm(state, &committed, Some(action), long_press_arm)
            });
        }
    });
    let view_invalid = view.clone();
    let view_cancel = view.clone();
    let commit_state = open_target.clone();

    docked_editor_shell(heading, key_name, view, pal).child(
        v_flex()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .p_4()
            .gap_3()
            .child(open_target_fields("key-editor", &open_target, pal))
            .when(invalid, |editor| {
                editor.child(
                    div()
                        .debug_selector(|| "key-editor-custom-application-error".into())
                        .text_caption()
                        .text_color(pal.text_danger)
                        .child(tr!("action_ring.custom_action_invalid_input")),
                )
            })
            .child(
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
                        Button::new("key-editor-custom-application-add")
                            .debug_selector(|| "key-editor-custom-application-add".into())
                            .primary()
                            .label(tr!("common.add"))
                            .on_click(move |_e, window, cx| {
                                match commit_state.read(cx).build_target(cx) {
                                    Ok(target) => {
                                        (on_pick)(Action::OpenApplication(target), window, cx);
                                    }
                                    Err(()) => {
                                        view_invalid.update(cx, |v, vcx| v.mark_editor_invalid(vcx));
                                    }
                                }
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
fn editor_action_row(
    target: KeyTarget,
    long_press_arm: Option<LongPressArm>,
    view: &Entity<FunctionRowView>,
) -> impl IntoElement {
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
                            commit_key_action_with_arm(
                                state,
                                &committed,
                                Some(action),
                                long_press_arm,
                            )
                        });
                    }
                }),
        )
}

fn build_workflow_callbacks(
    target: KeyTarget,
    long_press_arm: Option<LongPressArm>,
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
                        commit_key_action_with_arm(state, &committed, Some(action), long_press_arm)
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
#[expect(
    clippy::too_many_arguments,
    reason = "threads target, localized key name, workflow steps/draft/input, long-press arm, and view"
)]
fn workflow_editor_card(
    target: KeyTarget,
    key_name: gpui::SharedString,
    steps: &[WorkflowStep],
    draft: &WorkflowDraft,
    input: &Entity<InputState>,
    open_target: Option<&Entity<OpenTargetState>>,
    long_press_arm: Option<LongPressArm>,
    view: &Entity<FunctionRowView>,
    pal: Palette,
) -> gpui::Div {
    let heading = tr!(PowerUserKind::Workflow.heading_key());
    let callbacks = build_workflow_callbacks(target, long_press_arm, view);

    docked_editor_shell(heading, key_name, view, pal).child(
        v_flex().flex_1().min_h_0().overflow_hidden().child(
            div()
                .id("key-wf-scroll")
                .min_h_0()
                .overflow_y_scrollbar()
                .p_4()
                .child(render_workflow_editor(
                    "key-wf",
                    steps,
                    draft,
                    input,
                    open_target,
                    callbacks,
                    pal,
                )),
        ),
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

    #[test]
    fn keyboard_modified_click_draft_seeds_and_round_trips_click_counts() {
        let mods: BareModifiers = "Alt+Win".parse().expect("valid modifiers");
        let action = Action::ModifiedClick(ModifiedClick::with_count(
            mods,
            MouseButton::Right,
            ClickCount::Double,
        ));
        let mut draft = KeyboardModifiedClickDraft::from_action(Some(&action));
        assert!(!draft.ctrl);
        assert!(!draft.shift);
        assert!(draft.alt);
        assert!(draft.win);
        assert_eq!(draft.button, MouseButton::Right);
        assert_eq!(draft.count, ClickCount::Double);
        assert_eq!(draft.build(), Some(action));

        draft.toggle_modifier(HoldModifierFlag::Shift);
        draft.count = ClickCount::Triple;
        let Some(Action::ModifiedClick(rebuilt)) = draft.build() else {
            panic!("expected rebuilt ModifiedClick");
        };
        assert_eq!(rebuilt.button, MouseButton::Right);
        assert_eq!(rebuilt.count, ClickCount::Triple);
        assert_eq!(
            PowerUserKind::ModifiedClick.heading_key(),
            "actions.modified_click"
        );
    }
}
