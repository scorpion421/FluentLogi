//! Shared Fluent 2 inline Smart Actions (`Action::Workflow`) step editor.
//!
//! Used across the Keyboard key inspector, Mouse button inspector, and Actions
//! Ring slot editor so every binding surface edits multi-step workflows with
//! the same step types, validation, reordering, and inline editing UX.

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{
    App, Entity, InteractiveElement as _, IntoElement, ParentElement, SharedString, Styled, Window,
    div, prelude::FluentBuilder as _, px, svg,
};
use gpui_kit::base::Button as BaseButton;
use gpui_kit::component::{
    Disableable as _, Icon, IconName, Selectable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::InputState,
    v_flex,
};
use openlogi_core::binding::{Action, ApplicationTarget, KeyCombo, MouseButton, WorkflowStep};
use openlogi_core::config::{
    DeviceWorkflowOp, SequenceEvent, SequenceTiming, WheelMode, WindowManagementOp,
};

use crate::features::binding_editor::{OpenTargetState, open_target_fields};
use crate::ui::action::localized_action_label;
use crate::ui::components::{Pill, control_button, control_input};
use crate::ui::theme::{self, FocusRingStyle as _, Palette, PressableStyle as _, Typography as _};

/// Quick-pick delay intervals in milliseconds.
pub(crate) const DELAY_PRESETS_MS: [u64; 8] = [25, 50, 100, 250, 500, 1000, 2000, 5000];

/// Curated atomic system actions available inside `WorkflowStep::SystemAction`.
pub(crate) const SYSTEM_STEP_ACTIONS: [Action; 12] = [
    Action::ToggleMicMute,
    Action::MuteMic,
    Action::UnmuteMic,
    Action::PlayPause,
    Action::NextTrack,
    Action::PrevTrack,
    Action::VolumeUp,
    Action::VolumeDown,
    Action::MuteVolume,
    Action::CaptureRegion,
    Action::Screenshot,
    Action::LockScreen,
];

/// Localized label for a [`WindowManagementOp`] pill.
pub(crate) fn window_op_label(op: WindowManagementOp) -> SharedString {
    match op {
        WindowManagementOp::BringToForegroundOrLaunch => {
            tr!("smart_actions.win_op_focus_or_launch")
        }
        WindowManagementOp::Minimize => tr!("smart_actions.win_op_minimize"),
        WindowManagementOp::Maximize => tr!("smart_actions.win_op_maximize"),
        WindowManagementOp::Close => tr!("smart_actions.win_op_close"),
        WindowManagementOp::SnapLeft => tr!("smart_actions.win_op_snap_left"),
        WindowManagementOp::SnapRight => tr!("smart_actions.win_op_snap_right"),
        WindowManagementOp::MoveNextMonitor => tr!("smart_actions.win_op_next_monitor"),
    }
}

/// Curated native Logitech hardware operations available inside `WorkflowStep::DeviceControl`.
pub(crate) fn device_workflow_choices() -> Vec<(&'static str, SharedString, DeviceWorkflowOp)> {
    vec![
        (
            "set-dpi",
            tr!("smart_actions.dev_op_set_dpi"),
            DeviceWorkflowOp::SetDpi { dpi: 1600 },
        ),
        (
            "cycle-dpi",
            tr!("smart_actions.dev_op_cycle_dpi"),
            DeviceWorkflowOp::CycleDpiPresets,
        ),
        (
            "ss-ratchet",
            tr!("smart_actions.dev_op_smartshift_ratchet"),
            DeviceWorkflowOp::SetSmartShiftMode {
                mode: WheelMode::Ratchet,
            },
        ),
        (
            "ss-free",
            tr!("smart_actions.dev_op_smartshift_free"),
            DeviceWorkflowOp::SetSmartShiftMode {
                mode: WheelMode::Free,
            },
        ),
        (
            "ss-toggle",
            tr!("smart_actions.dev_op_toggle_smartshift"),
            DeviceWorkflowOp::ToggleSmartShift,
        ),
        (
            "sm-on",
            tr!("smart_actions.dev_op_smooth_on"),
            DeviceWorkflowOp::SetSmoothScrolling { enabled: true },
        ),
        (
            "sm-off",
            tr!("smart_actions.dev_op_smooth_off"),
            DeviceWorkflowOp::SetSmoothScrolling { enabled: false },
        ),
        (
            "sm-toggle",
            tr!("smart_actions.dev_op_toggle_smooth"),
            DeviceWorkflowOp::ToggleSmoothScrolling,
        ),
        (
            "bl-level",
            tr!("smart_actions.dev_op_backlight_level"),
            DeviceWorkflowOp::SetBacklightLevel { level: 3 },
        ),
        (
            "bl-cycle",
            tr!("smart_actions.dev_op_cycle_backlight"),
            DeviceWorkflowOp::CycleBacklightEffect,
        ),
        (
            "haptic",
            tr!("smart_actions.dev_op_haptic"),
            DeviceWorkflowOp::PlayHapticWaveform { waveform: 1 },
        ),
        (
            "easy-switch",
            tr!("smart_actions.dev_op_easy_switch"),
            DeviceWorkflowOp::SwitchEasySwitchChannel { channel: 1 },
        ),
        (
            "flow-peer",
            tr!("smart_actions.dev_op_flow_peer"),
            DeviceWorkflowOp::FlowSwitchPeer {
                peer: String::new(),
            },
        ),
    ]
}

/// Whether two [`DeviceWorkflowOp`] values correspond to the same pill choice.
#[must_use]
pub(crate) fn device_op_matches(a: &DeviceWorkflowOp, b: &DeviceWorkflowOp) -> bool {
    std::mem::discriminant(a) == std::mem::discriminant(b)
        && match (a, b) {
            (
                DeviceWorkflowOp::SetSmartShiftMode { mode: left },
                DeviceWorkflowOp::SetSmartShiftMode { mode: right },
            ) => left == right,
            (
                DeviceWorkflowOp::SetSmoothScrolling { enabled: left },
                DeviceWorkflowOp::SetSmoothScrolling { enabled: right },
            ) => left == right,
            _ => true,
        }
}

/// Whether `op` expects a text parameter in the payload input box.
#[must_use]
pub(crate) const fn device_op_needs_param(op: &DeviceWorkflowOp) -> bool {
    matches!(
        op,
        DeviceWorkflowOp::SetDpi { .. }
            | DeviceWorkflowOp::SetBacklightLevel { .. }
            | DeviceWorkflowOp::SwitchEasySwitchChannel { .. }
            | DeviceWorkflowOp::FlowSwitchPeer { .. }
    )
}

/// Default text seed placed into the payload input when selecting `op`.
#[must_use]
pub(crate) fn device_op_seed(op: &DeviceWorkflowOp) -> String {
    match op {
        DeviceWorkflowOp::SetDpi { dpi } => dpi.to_string(),
        DeviceWorkflowOp::SetBacklightLevel { level } => level.to_string(),
        DeviceWorkflowOp::SwitchEasySwitchChannel { channel } => channel.to_string(),
        _ => String::new(),
    }
}

/// Upper bound for a single workflow pause step (60 seconds).
const MAX_DELAY_MS: u64 = 60_000;

/// Selectable step kinds exposed by the inline Smart Actions editor.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum WorkflowStepKind {
    #[default]
    PressKey,
    TypeText,
    ClickMouse,
    Delay,
    OpenApplication,
    OpenUrl,
    WindowManagement,
    SystemAction,
    DeviceControl,
    RunShellCommand,
    InputSequence,
}

impl WorkflowStepKind {
    pub(crate) const ALL: [Self; 10] = [
        Self::PressKey,
        Self::TypeText,
        Self::ClickMouse,
        Self::Delay,
        Self::OpenApplication,
        Self::OpenUrl,
        Self::WindowManagement,
        Self::SystemAction,
        Self::DeviceControl,
        Self::RunShellCommand,
    ];

    pub(crate) fn label(self) -> SharedString {
        match self {
            Self::PressKey => tr!("actions.workflow_step_press_key"),
            Self::TypeText => tr!("actions.workflow_step_type_text"),
            Self::ClickMouse => tr!("actions.click_mouse"),
            Self::Delay => tr!("actions.workflow_step_delay"),
            Self::OpenApplication => tr!("actions.workflow_step_open_app"),
            Self::OpenUrl => tr!("actions.workflow_step_open_url"),
            Self::WindowManagement => tr!("actions.workflow_step_window"),
            Self::SystemAction => tr!("actions.workflow_step_system"),
            Self::DeviceControl => tr!("actions.workflow_step_device"),
            Self::RunShellCommand => tr!("actions.workflow_step_shell"),
            Self::InputSequence => tr!("actions.workflow_step_input_sequence"),
        }
    }

    pub(crate) fn placeholder(self) -> SharedString {
        match self {
            Self::PressKey => crate::features::binding_editor::shortcut_placeholder(),
            Self::TypeText => tr!("actions.type_text_placeholder"),
            Self::ClickMouse | Self::SystemAction | Self::InputSequence => {
                SharedString::new_static("")
            }
            Self::Delay => SharedString::new_static("100"),
            Self::OpenApplication => tr!("action_ring.open_target_file_placeholder"),
            Self::OpenUrl => SharedString::new_static("https://example.com"),
            Self::WindowManagement => tr!("smart_actions.app_placeholder"),
            Self::DeviceControl => SharedString::new_static("1600"),
            Self::RunShellCommand => SharedString::new_static("echo hello"),
        }
    }

    pub(crate) const fn from_step(step: &WorkflowStep) -> Self {
        match step {
            WorkflowStep::PressKey(_) => Self::PressKey,
            WorkflowStep::TypeText(_) => Self::TypeText,
            WorkflowStep::ClickMouse(_) => Self::ClickMouse,
            WorkflowStep::Delay { .. } => Self::Delay,
            WorkflowStep::OpenApplication(_) => Self::OpenApplication,
            WorkflowStep::OpenUrl(_) => Self::OpenUrl,
            WorkflowStep::WindowManagement { .. } => Self::WindowManagement,
            WorkflowStep::SystemAction(_) => Self::SystemAction,
            WorkflowStep::DeviceControl { .. } => Self::DeviceControl,
            WorkflowStep::InputSequence { .. } => Self::InputSequence,
            WorkflowStep::RunShellCommand(_) | WorkflowStep::RunAppleScript(_) => {
                Self::RunShellCommand
            }
        }
    }
}

/// Mouse button choices for `WorkflowStep::ClickMouse` and `ModifiedClick`.
pub(crate) const MOUSE_BUTTONS: [MouseButton; 5] = [
    MouseButton::Left,
    MouseButton::Right,
    MouseButton::Middle,
    MouseButton::Back,
    MouseButton::Forward,
];

/// Compact button label for pill selectors.
pub(crate) fn mouse_button_short_label(button: MouseButton) -> SharedString {
    match button {
        MouseButton::Left => tr!("actions.left_click"),
        MouseButton::Right => tr!("actions.right_click"),
        MouseButton::Middle => tr!("actions.middle_click"),
        MouseButton::Back => tr!("actions.back_button_4"),
        MouseButton::Forward => tr!("actions.forward_button_5"),
    }
}

/// Interior-mutable pill selections updated directly by `render_workflow_editor`
/// so every host view (Actions Ring, Mouse, Keyboard) supports configuring
/// `WindowManagement`, `SystemAction`, and `DeviceControl` steps without extra
/// host callbacks.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct InlineStepSelection {
    window_op: Option<WindowManagementOp>,
    system_action: Option<Action>,
    device_op: Option<DeviceWorkflowOp>,
}

/// Transient draft state for composing or editing one workflow step.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WorkflowDraft {
    pub kind: WorkflowStepKind,
    pub mouse_button: MouseButton,
    pub delay_ms: u64,
    pub window_op: WindowManagementOp,
    pub system_action: Action,
    pub device_op: DeviceWorkflowOp,
    pub preserved_sequence: Option<(Vec<SequenceEvent>, SequenceTiming)>,
    pub editing_index: Option<usize>,
    pub invalid: bool,
    pub is_applescript: bool,
    inline: Rc<RefCell<InlineStepSelection>>,
}

impl Default for WorkflowDraft {
    fn default() -> Self {
        Self {
            kind: WorkflowStepKind::PressKey,
            mouse_button: MouseButton::Left,
            delay_ms: 100,
            window_op: WindowManagementOp::BringToForegroundOrLaunch,
            system_action: Action::ToggleMicMute,
            device_op: DeviceWorkflowOp::ToggleSmartShift,
            preserved_sequence: None,
            editing_index: None,
            invalid: false,
            is_applescript: false,
            inline: Rc::new(RefCell::new(InlineStepSelection::default())),
        }
    }
}

impl WorkflowDraft {
    #[must_use]
    pub(crate) fn effective_window_op(&self) -> WindowManagementOp {
        self.inline.borrow().window_op.unwrap_or(self.window_op)
    }

    #[must_use]
    pub(crate) fn effective_system_action(&self) -> Action {
        self.inline
            .borrow()
            .system_action
            .clone()
            .unwrap_or_else(|| self.system_action.clone())
    }

    #[must_use]
    pub(crate) fn effective_device_op(&self) -> DeviceWorkflowOp {
        self.inline
            .borrow()
            .device_op
            .clone()
            .unwrap_or_else(|| self.device_op.clone())
    }

    /// Load `step` at `idx` for inline editing and return the string that
    /// should seed the shared payload `InputState`.
    pub(crate) fn load_step(&mut self, idx: usize, step: &WorkflowStep) -> String {
        self.editing_index = Some(idx);
        self.invalid = false;
        self.is_applescript = matches!(step, WorkflowStep::RunAppleScript(_));
        self.kind = WorkflowStepKind::from_step(step);
        self.preserved_sequence = None;
        *self.inline.borrow_mut() = InlineStepSelection::default();
        match step {
            WorkflowStep::PressKey(combo) => combo.rendered_label(),
            WorkflowStep::TypeText(text)
            | WorkflowStep::RunShellCommand(text)
            | WorkflowStep::RunAppleScript(text)
            | WorkflowStep::OpenUrl(text) => text.clone(),
            WorkflowStep::ClickMouse(button) => {
                self.mouse_button = *button;
                String::new()
            }
            WorkflowStep::Delay { millis } => {
                self.delay_ms = *millis;
                millis.to_string()
            }
            WorkflowStep::OpenApplication(target) => target.path().to_owned(),
            WorkflowStep::WindowManagement {
                target_app,
                operation,
            } => {
                self.window_op = *operation;
                target_app.clone().unwrap_or_default()
            }
            WorkflowStep::SystemAction(action) => {
                self.system_action = (**action).clone();
                String::new()
            }
            WorkflowStep::DeviceControl { operation, .. } => {
                self.device_op = operation.clone();
                match operation {
                    DeviceWorkflowOp::SetDpi { dpi } => dpi.to_string(),
                    DeviceWorkflowOp::SetBacklightLevel { level } => level.to_string(),
                    DeviceWorkflowOp::SwitchEasySwitchChannel { channel } => channel.to_string(),
                    DeviceWorkflowOp::FlowSwitchPeer { peer } => peer.clone(),
                    _ => String::new(),
                }
            }
            WorkflowStep::InputSequence { events, timing } => {
                self.preserved_sequence = Some((events.clone(), *timing));
                String::new()
            }
        }
    }

    /// Return to appending a new step.
    pub(crate) fn clear_edit(&mut self) {
        self.editing_index = None;
        self.invalid = false;
        self.is_applescript = false;
        self.preserved_sequence = None;
    }

    /// Parse the current draft + `raw_input` into a validated [`WorkflowStep`].
    #[expect(
        clippy::too_many_lines,
        reason = "parses and validates user input across all nine WorkflowStepKind variants"
    )]
    #[must_use]
    pub(crate) fn build_step(&self, raw_input: &str) -> Option<WorkflowStep> {
        match self.kind {
            WorkflowStepKind::PressKey => raw_input
                .trim()
                .parse::<KeyCombo>()
                .ok()
                .map(WorkflowStep::PressKey),
            WorkflowStepKind::TypeText => {
                (!raw_input.is_empty()).then(|| WorkflowStep::TypeText(raw_input.to_owned()))
            }
            WorkflowStepKind::ClickMouse => Some(WorkflowStep::ClickMouse(self.mouse_button)),
            WorkflowStepKind::Delay => {
                let trimmed = raw_input.trim();
                let millis = if trimmed.is_empty() {
                    self.delay_ms
                } else {
                    trimmed.parse::<u64>().ok()?
                };
                (1..=MAX_DELAY_MS)
                    .contains(&millis)
                    .then_some(WorkflowStep::Delay { millis })
            }
            WorkflowStepKind::OpenApplication => ApplicationTarget::new(raw_input.to_owned(), "")
                .ok()
                .map(WorkflowStep::OpenApplication),
            WorkflowStepKind::OpenUrl => {
                let url = raw_input.trim();
                let valid = url.starts_with("https://")
                    || url.starts_with("http://")
                    || url.starts_with("mailto:");
                (valid && url.len() > 7).then(|| WorkflowStep::OpenUrl(url.to_owned()))
            }
            WorkflowStepKind::WindowManagement => {
                let app = raw_input.trim();
                Some(WorkflowStep::WindowManagement {
                    target_app: (!app.is_empty()).then(|| app.to_owned()),
                    operation: self.effective_window_op(),
                })
            }
            WorkflowStepKind::SystemAction => Some(WorkflowStep::SystemAction(Box::new(
                self.effective_system_action(),
            ))),
            WorkflowStepKind::DeviceControl => {
                let trimmed = raw_input.trim();
                let active_op = self.effective_device_op();
                let operation = match &active_op {
                    DeviceWorkflowOp::SetDpi { dpi } => {
                        let parsed = if trimmed.is_empty() {
                            *dpi
                        } else {
                            trimmed.parse::<u16>().ok()?
                        };
                        (200..=32_000).contains(&parsed).then_some(())?;
                        DeviceWorkflowOp::SetDpi { dpi: parsed }
                    }
                    DeviceWorkflowOp::SetBacklightLevel { level } => {
                        let parsed = if trimmed.is_empty() {
                            *level
                        } else {
                            trimmed.parse::<u8>().ok()?
                        };
                        DeviceWorkflowOp::SetBacklightLevel {
                            level: parsed.min(16),
                        }
                    }
                    DeviceWorkflowOp::SwitchEasySwitchChannel { channel } => {
                        let parsed = if trimmed.is_empty() {
                            *channel
                        } else {
                            trimmed.parse::<u8>().ok()?
                        };
                        (1..=3).contains(&parsed).then_some(())?;
                        DeviceWorkflowOp::SwitchEasySwitchChannel { channel: parsed }
                    }
                    DeviceWorkflowOp::FlowSwitchPeer { peer } => {
                        let next_peer = if trimmed.is_empty() {
                            peer.trim()
                        } else {
                            trimmed
                        };
                        (!next_peer.is_empty()).then_some(())?;
                        DeviceWorkflowOp::FlowSwitchPeer {
                            peer: next_peer.to_owned(),
                        }
                    }
                    other => other.clone(),
                };
                Some(WorkflowStep::DeviceControl {
                    device_key: None,
                    operation,
                })
            }
            WorkflowStepKind::InputSequence => {
                let (events, timing) = self.preserved_sequence.clone()?;
                (!events.is_empty()).then_some(WorkflowStep::InputSequence { events, timing })
            }
            WorkflowStepKind::RunShellCommand => (!raw_input.trim().is_empty()).then(|| {
                if self.is_applescript {
                    WorkflowStep::RunAppleScript(raw_input.to_owned())
                } else {
                    WorkflowStep::RunShellCommand(raw_input.to_owned())
                }
            }),
        }
    }
}

/// Insert a new step or replace the step currently being edited.
pub(crate) fn upsert_step(
    steps: &mut Vec<WorkflowStep>,
    editing_index: &mut Option<usize>,
    step: WorkflowStep,
) {
    if let Some(idx) = *editing_index
        && let Some(slot) = steps.get_mut(idx)
    {
        *slot = step;
        *editing_index = None;
        return;
    }
    *editing_index = None;
    steps.push(step);
}

/// Move the step at `idx` one position earlier, keeping `editing_index` aligned.
pub(crate) fn move_step_up(
    steps: &mut [WorkflowStep],
    idx: usize,
    editing_index: &mut Option<usize>,
) -> bool {
    if idx == 0 || idx >= steps.len() {
        return false;
    }
    steps.swap(idx - 1, idx);
    *editing_index = match *editing_index {
        Some(editing) if editing == idx => Some(idx - 1),
        Some(editing) if editing == idx - 1 => Some(idx),
        other => other,
    };
    true
}

/// Move the step at `idx` one position later, keeping `editing_index` aligned.
pub(crate) fn move_step_down(
    steps: &mut [WorkflowStep],
    idx: usize,
    editing_index: &mut Option<usize>,
) -> bool {
    if idx + 1 >= steps.len() {
        return false;
    }
    steps.swap(idx, idx + 1);
    *editing_index = match *editing_index {
        Some(editing) if editing == idx => Some(idx + 1),
        Some(editing) if editing == idx + 1 => Some(idx),
        other => other,
    };
    true
}

/// Remove the step at `idx`, adjusting or clearing `editing_index`.
pub(crate) fn remove_step(
    steps: &mut Vec<WorkflowStep>,
    idx: usize,
    editing_index: &mut Option<usize>,
) -> bool {
    if idx >= steps.len() {
        return false;
    }
    steps.remove(idx);
    *editing_index = match *editing_index {
        Some(editing) if editing == idx => None,
        Some(editing) if editing > idx => Some(editing - 1),
        other => other,
    };
    true
}

/// Localized step kind label, icon asset path, and concise payload summary.
pub(crate) fn step_presentation(step: &WorkflowStep) -> (SharedString, &'static str, String) {
    match step {
        WorkflowStep::PressKey(combo) => (
            tr!("actions.workflow_step_press_key"),
            "action-icons/keyboard.svg",
            combo.rendered_label(),
        ),
        WorkflowStep::TypeText(text) => (
            tr!("actions.workflow_step_type_text"),
            "action-icons/keyboard.svg",
            if text.is_empty() {
                "...".to_string()
            } else {
                format!("\"{text}\"")
            },
        ),
        WorkflowStep::ClickMouse(button) => (
            tr!("actions.click_mouse"),
            "action-icons/mouse-pointer-click.svg",
            button.click_label().to_string(),
        ),
        WorkflowStep::Delay { millis } => (
            tr!("actions.workflow_step_delay"),
            "action-icons/chevrons-right.svg",
            format!("{millis} ms"),
        ),
        WorkflowStep::OpenApplication(target) => (
            tr!("actions.workflow_step_open_app"),
            "action-icons/grid-3x3.svg",
            target.display_name().to_string(),
        ),
        WorkflowStep::RunShellCommand(command) => (
            tr!("actions.workflow_step_shell"),
            "action-icons/terminal.svg",
            if command.is_empty() {
                "...".to_string()
            } else {
                command.clone()
            },
        ),
        WorkflowStep::RunAppleScript(script) => (
            tr!("actions.workflow_step_applescript"),
            "action-icons/terminal.svg",
            if script.is_empty() {
                "...".to_string()
            } else {
                script.clone()
            },
        ),
        WorkflowStep::InputSequence { events, timing } => {
            let mode = match timing {
                SequenceTiming::Recorded => "recorded",
                SequenceTiming::FixedDelay { .. } => "fixed",
                SequenceTiming::Instant => "instant",
            };
            (
                tr!("actions.workflow_step_input_sequence"),
                "action-icons/keyboard.svg",
                format!("{} events ({mode})", events.len()),
            )
        }
        WorkflowStep::OpenUrl(url) => (
            tr!("actions.workflow_step_open_url"),
            "action-icons/globe.svg",
            url.clone(),
        ),
        WorkflowStep::WindowManagement {
            target_app,
            operation,
        } => {
            let op_label = operation.label();
            let summary = match target_app {
                Some(app) if !app.trim().is_empty() => format!("{op_label} ({app})"),
                _ => op_label.to_owned(),
            };
            (
                tr!("actions.workflow_step_window"),
                "action-icons/monitor.svg",
                summary,
            )
        }
        WorkflowStep::SystemAction(action) => (
            tr!("actions.workflow_step_system"),
            crate::features::binding_editor::action_icon_path(action),
            crate::ui::action::localized_action_label(action).to_string(),
        ),
        WorkflowStep::DeviceControl { operation, .. } => (
            tr!("actions.workflow_step_device"),
            "action-icons/gauge.svg",
            operation.summary(),
        ),
    }
}

pub(crate) type WorkflowAction = Rc<dyn Fn(&mut Window, &mut App)>;
pub(crate) type WorkflowIndexAction = Rc<dyn Fn(usize, &mut Window, &mut App)>;
pub(crate) type WorkflowKindAction = Rc<dyn Fn(WorkflowStepKind, &mut Window, &mut App)>;
pub(crate) type WorkflowMouseAction = Rc<dyn Fn(MouseButton, &mut Window, &mut App)>;
pub(crate) type WorkflowDelayAction = Rc<dyn Fn(u64, &mut Window, &mut App)>;

/// Event callbacks wired by each host view (Keyboard, Mouse, Actions Ring).
#[derive(Clone)]
#[expect(
    clippy::struct_field_names,
    reason = "callback struct uses conventional on_* event handler names"
)]
pub(crate) struct WorkflowEditorCallbacks {
    pub on_select_kind: WorkflowKindAction,
    pub on_select_mouse: WorkflowMouseAction,
    pub on_select_delay: WorkflowDelayAction,
    pub on_edit_step: WorkflowIndexAction,
    pub on_move_up: WorkflowIndexAction,
    pub on_move_down: WorkflowIndexAction,
    pub on_remove_step: WorkflowIndexAction,
    pub on_submit_step: WorkflowAction,
    pub on_cancel_edit: WorkflowAction,
    pub on_save: WorkflowAction,
    pub on_cancel: Option<WorkflowAction>,
}

/// Render the shared Fluent 2 inline Smart Actions editor.
#[expect(
    clippy::too_many_lines,
    reason = "inline workflow editor assembles its step list, builder, and footer cleanly in one surface"
)]
pub(crate) fn render_workflow_editor(
    id_prefix: &'static str,
    steps: &[WorkflowStep],
    draft: &WorkflowDraft,
    input: &Entity<InputState>,
    open_target: Option<&Entity<OpenTargetState>>,
    callbacks: WorkflowEditorCallbacks,
    pal: Palette,
) -> gpui::Div {
    let step_count = steps.len();
    let editing = draft.editing_index;

    let step_rows: Vec<_> = steps
        .iter()
        .enumerate()
        .map(|(idx, step)| {
            let (kind_label, icon_path, preview) = step_presentation(step);
            let is_editing = editing == Some(idx);
            let on_edit = callbacks.on_edit_step.clone();
            let on_up = callbacks.on_move_up.clone();
            let on_down = callbacks.on_move_down.clone();
            let on_remove = callbacks.on_remove_step.clone();
            let aria_label = format!("{}. {kind_label}: {preview}", idx + 1);

            h_flex()
                .w_full()
                .min_w_0()
                .items_center()
                .gap_1()
                .px_2()
                .py_1()
                .rounded(pal.control_radius)
                .border_1()
                .border_color(if is_editing { pal.accent } else { pal.border })
                .bg(if is_editing {
                    theme::accent_tint_for(pal.accent)
                } else {
                    pal.control
                })
                .child(
                    BaseButton::new(SharedString::from(format!("{id_prefix}-step-edit-{idx}")))
                        .debug_selector(move || format!("{id_prefix}-step-{idx}"))
                        .accessibility_label(aria_label)
                        .flex()
                        .flex_1()
                        .min_w_0()
                        .items_center()
                        .gap_1p5()
                        .cursor_pointer()
                        .rounded(pal.control_radius)
                        .focus_visible(move |style| style.focus_ring(pal))
                        .child(
                            div()
                                .text_caption()
                                .text_color(pal.text_muted)
                                .flex_none()
                                .child(format!("{}.", idx + 1)),
                        )
                        .child(
                            svg()
                                .path(icon_path)
                                .size_3p5()
                                .flex_none()
                                .text_color(pal.text_muted),
                        )
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .text_caption()
                                        .text_color(pal.text_muted)
                                        .truncate()
                                        .child(kind_label),
                                )
                                .child(
                                    div()
                                        .text_caption()
                                        .text_color(pal.text_primary)
                                        .truncate()
                                        .child(preview),
                                ),
                        )
                        .on_click(move |_, window, cx| (on_edit)(idx, window, cx)),
                )
                .child(step_icon_button(
                    format!("{id_prefix}-step-up-{idx}"),
                    IconName::ArrowUp,
                    tr!("tray.move_up"),
                    idx == 0,
                    pal,
                    move |window, cx| (on_up)(idx, window, cx),
                ))
                .child(step_icon_button(
                    format!("{id_prefix}-step-down-{idx}"),
                    IconName::ArrowDown,
                    tr!("tray.move_down"),
                    idx + 1 >= step_count,
                    pal,
                    move |window, cx| (on_down)(idx, window, cx),
                ))
                .child(step_icon_button(
                    format!("{id_prefix}-step-remove-{idx}"),
                    IconName::Close,
                    tr!("tray.remove_item"),
                    false,
                    pal,
                    move |window, cx| (on_remove)(idx, window, cx),
                ))
        })
        .collect();

    let kind_pills =
        h_flex()
            .w_full()
            .flex_wrap()
            .gap_1()
            .children(WorkflowStepKind::ALL.into_iter().map(|kind| {
                let on_select = callbacks.on_select_kind.clone();
                Pill::new(
                    SharedString::from(format!("{id_prefix}-kind-{kind:?}")),
                    kind.label(),
                )
                .selected(draft.kind == kind)
                .on_click(move |_, window, cx| (on_select)(kind, window, cx))
            }));

    let payload_controls = match draft.kind {
        WorkflowStepKind::ClickMouse => h_flex()
            .w_full()
            .flex_wrap()
            .gap_1()
            .children(MOUSE_BUTTONS.into_iter().map(|button| {
                let on_select = callbacks.on_select_mouse.clone();
                Pill::new(
                    SharedString::from(format!("{id_prefix}-mouse-{button:?}")),
                    mouse_button_short_label(button),
                )
                .selected(draft.mouse_button == button)
                .on_click(move |_, window, cx| (on_select)(button, window, cx))
            }))
            .into_any_element(),
        WorkflowStepKind::Delay => v_flex()
            .w_full()
            .gap_1p5()
            .child(h_flex().w_full().flex_wrap().gap_1().children(
                DELAY_PRESETS_MS.into_iter().map(|ms| {
                    let on_select = callbacks.on_select_delay.clone();
                    Pill::new(
                        SharedString::from(format!("{id_prefix}-delay-{ms}")),
                        SharedString::from(format!("{ms} ms")),
                    )
                    .selected(draft.delay_ms == ms)
                    .on_click(move |_, window, cx| (on_select)(ms, window, cx))
                }),
            ))
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .debug_selector(move || format!("{id_prefix}-step-input"))
                    .child(control_input(input).cleanable(true)),
            )
            .into_any_element(),
        WorkflowStepKind::OpenApplication => open_target.map_or_else(
            || {
                div()
                    .w_full()
                    .min_w_0()
                    .debug_selector(move || format!("{id_prefix}-step-input"))
                    .child(control_input(input).cleanable(true))
                    .into_any_element()
            },
            |target| open_target_fields(id_prefix, target, pal).into_any_element(),
        ),
        WorkflowStepKind::WindowManagement => {
            let active_op = draft.effective_window_op();
            v_flex()
                .w_full()
                .gap_1p5()
                .child(h_flex().w_full().flex_wrap().gap_1().children(
                    WindowManagementOp::ALL.into_iter().map(|op| {
                        let inline = draft.inline.clone();
                        Pill::new(
                            SharedString::from(format!("{id_prefix}-winop-{op:?}")),
                            window_op_label(op),
                        )
                        .selected(active_op == op)
                        .on_click(move |_, window, _| {
                            inline.borrow_mut().window_op = Some(op);
                            window.refresh();
                        })
                    }),
                ))
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .debug_selector(move || format!("{id_prefix}-step-input"))
                        .child(control_input(input).cleanable(true)),
                )
                .into_any_element()
        }
        WorkflowStepKind::SystemAction => {
            let active_action = draft.effective_system_action();
            h_flex()
                .w_full()
                .flex_wrap()
                .gap_1()
                .children(SYSTEM_STEP_ACTIONS.iter().enumerate().map(|(ix, act)| {
                    let inline = draft.inline.clone();
                    let chosen = act.clone();
                    Pill::new(
                        SharedString::from(format!("{id_prefix}-sysact-{ix}")),
                        localized_action_label(act),
                    )
                    .selected(active_action == *act)
                    .on_click(move |_, window, _| {
                        inline.borrow_mut().system_action = Some(chosen.clone());
                        window.refresh();
                    })
                }))
                .into_any_element()
        }
        WorkflowStepKind::DeviceControl => {
            let active_op = draft.effective_device_op();
            let needs_param = device_op_needs_param(&active_op);
            v_flex()
                .w_full()
                .gap_1p5()
                .child(h_flex().w_full().flex_wrap().gap_1().children(
                    device_workflow_choices().into_iter().map(|(slug, label, op)| {
                        let inline = draft.inline.clone();
                        let input_for_seed = input.clone();
                        let seed = device_op_seed(&op);
                        let selected = device_op_matches(&active_op, &op);
                        Pill::new(SharedString::from(format!("{id_prefix}-devop-{slug}")), label)
                            .selected(selected)
                            .on_click(move |_, window, cx| {
                                inline.borrow_mut().device_op = Some(op.clone());
                                let seed_val = seed.clone();
                                input_for_seed.update(cx, |inp, cx| {
                                    inp.set_value(seed_val, window, cx);
                                });
                                window.refresh();
                            })
                    }),
                ))
                .when(needs_param, |col| {
                    col.child(
                        div()
                            .w_full()
                            .min_w_0()
                            .debug_selector(move || format!("{id_prefix}-step-input"))
                            .child(control_input(input).cleanable(true)),
                    )
                })
                .into_any_element()
        }
        WorkflowStepKind::PressKey
        | WorkflowStepKind::TypeText
        | WorkflowStepKind::OpenUrl
        | WorkflowStepKind::RunShellCommand => div()
            .w_full()
            .min_w_0()
            .debug_selector(move || format!("{id_prefix}-step-input"))
            .child(control_input(input).cleanable(true))
            .into_any_element(),
        WorkflowStepKind::InputSequence => div()
            .w_full()
            .text_caption()
            .text_color(pal.text_muted)
            .child(tr!("actions.workflow_step_input_sequence"))
            .into_any_element(),
    };

    let on_submit = callbacks.on_submit_step;
    let on_cancel_edit = callbacks.on_cancel_edit;
    let on_save = callbacks.on_save;
    let on_cancel = callbacks.on_cancel;
    let is_editing = editing.is_some();

    v_flex()
        .w_full()
        .min_w_0()
        .gap_2()
        .debug_selector(move || format!("{id_prefix}-workflow-editor"))
        .when(!step_rows.is_empty(), |col| {
            col.child(v_flex().w_full().min_w_0().gap_1().children(step_rows))
        })
        .child(
            v_flex()
                .w_full()
                .min_w_0()
                .gap_2()
                .p_2()
                .rounded(pal.control_radius)
                .border_1()
                .border_color(pal.border)
                .bg(pal.page)
                .child(kind_pills)
                .child(payload_controls)
                .when(draft.invalid, |col| {
                    col.child(
                        div()
                            .debug_selector(move || format!("{id_prefix}-step-error"))
                            .text_caption()
                            .text_color(pal.text_danger)
                            .child(tr!("action_ring.custom_action_invalid_input")),
                    )
                })
                .child(
                    h_flex()
                        .w_full()
                        .justify_end()
                        .gap_1p5()
                        .flex_wrap()
                        .when(is_editing, |row| {
                            row.child(
                                Button::new(SharedString::from(format!(
                                    "{id_prefix}-step-edit-cancel"
                                )))
                                .compact()
                                .ghost()
                                .label(tr!("common.cancel"))
                                .on_click(move |_, window, cx| (on_cancel_edit)(window, cx)),
                            )
                        })
                        .child(
                            Button::new(SharedString::from(format!("{id_prefix}-step-submit")))
                                .debug_selector(move || format!("{id_prefix}-step-submit"))
                                .compact()
                                .outline()
                                .label(if is_editing {
                                    tr!("common.save")
                                } else {
                                    tr!("actions.add_workflow_step")
                                })
                                .on_click(move |_, window, cx| (on_submit)(window, cx)),
                        ),
                ),
        )
        .child(
            div()
                .w_full()
                .text_caption()
                .text_color(pal.text_muted)
                .child(tr!("safety.workflow_anti_tamper_note")),
        )
        .child(
            h_flex()
                .w_full()
                .justify_end()
                .gap_2()
                .flex_wrap()
                .when_some(on_cancel, |row, cancel| {
                    row.child(
                        control_button(SharedString::from(format!("{id_prefix}-wf-cancel")))
                            .ghost()
                            .label(tr!("common.cancel"))
                            .on_click(move |_, window, cx| (cancel)(window, cx)),
                    )
                })
                .when(step_count > 0, |row| {
                    let promote_steps = steps.to_vec();
                    row.child(
                        control_button(SharedString::from(format!(
                            "{id_prefix}-wf-save-to-library"
                        )))
                        .debug_selector(move || format!("{id_prefix}-wf-save-to-library"))
                        .outline()
                        .label(tr!("actions.save_to_smart_actions"))
                        .on_click(move |_, _, cx| {
                            let steps_copy = promote_steps.clone();
                            crate::state::AppState::apply(cx, |state| {
                                state
                                    .commit_save_workflow_as_smart_action(
                                        "Saved workflow",
                                        steps_copy,
                                    )
                                    .1
                            });
                        }),
                    )
                })
                .child(
                    control_button(SharedString::from(format!("{id_prefix}-wf-save")))
                        .debug_selector(move || format!("{id_prefix}-wf-save"))
                        .primary()
                        .disabled(step_count == 0)
                        .label(tr!("actions.save_workflow"))
                        .on_click(move |_, window, cx| (on_save)(window, cx)),
                ),
        )
}

fn step_icon_button(
    id: String,
    icon: IconName,
    label: SharedString,
    disabled: bool,
    pal: Palette,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> impl IntoElement {
    BaseButton::new(SharedString::from(id))
        .accessibility_label(label)
        .disabled(disabled)
        .size(px(theme::COMPACT_CONTROL_H))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .rounded(pal.control_radius)
        .text_color(if disabled {
            pal.text_muted.opacity(0.4)
        } else {
            pal.text_muted
        })
        .when(!disabled, |button| {
            button
                .cursor_pointer()
                .pressable_fill(false, pal)
                .focus_visible(move |style| style.focus_ring(pal))
                .on_click(move |_, window, cx| on_click(window, cx))
        })
        .child(Icon::new(icon).size_3())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workflow_draft_builds_every_step_kind_and_rejects_invalid_payloads() {
        let mut draft = WorkflowDraft {
            kind: WorkflowStepKind::PressKey,
            ..WorkflowDraft::default()
        };
        assert!(matches!(
            draft.build_step("Ctrl+Shift+P"),
            Some(WorkflowStep::PressKey(_))
        ));
        assert_eq!(draft.build_step("not-a-key-chord"), None);

        draft.kind = WorkflowStepKind::TypeText;
        assert_eq!(
            draft.build_step("Hello"),
            Some(WorkflowStep::TypeText("Hello".to_string()))
        );
        assert_eq!(draft.build_step(""), None);

        draft.kind = WorkflowStepKind::ClickMouse;
        draft.mouse_button = MouseButton::Middle;
        assert_eq!(
            draft.build_step(""),
            Some(WorkflowStep::ClickMouse(MouseButton::Middle))
        );

        draft.kind = WorkflowStepKind::Delay;
        draft.delay_ms = 250;
        assert_eq!(
            draft.build_step(""),
            Some(WorkflowStep::Delay { millis: 250 })
        );
        assert_eq!(
            draft.build_step("500"),
            Some(WorkflowStep::Delay { millis: 500 })
        );
        assert_eq!(draft.build_step("0"), None);
        assert_eq!(draft.build_step("abc"), None);

        draft.kind = WorkflowStepKind::OpenApplication;
        assert!(matches!(
            draft.build_step("https://example.com"),
            Some(WorkflowStep::OpenApplication(_))
        ));
        assert_eq!(draft.build_step("   "), None);

        draft.kind = WorkflowStepKind::RunShellCommand;
        assert_eq!(
            draft.build_step("echo ok"),
            Some(WorkflowStep::RunShellCommand("echo ok".to_string()))
        );
        assert_eq!(draft.build_step("   "), None);
    }

    #[test]
    fn workflow_step_upsert_reorder_and_remove_keep_editing_index_consistent() {
        let mut steps = vec![
            WorkflowStep::TypeText("one".into()),
            WorkflowStep::Delay { millis: 100 },
            WorkflowStep::ClickMouse(MouseButton::Left),
        ];
        let mut editing = Some(1);

        assert!(move_step_up(&mut steps, 1, &mut editing));
        assert_eq!(editing, Some(0));
        assert_eq!(steps[0], WorkflowStep::Delay { millis: 100 });

        assert!(move_step_down(&mut steps, 0, &mut editing));
        assert_eq!(editing, Some(1));
        assert_eq!(steps[1], WorkflowStep::Delay { millis: 100 });

        upsert_step(
            &mut steps,
            &mut editing,
            WorkflowStep::Delay { millis: 500 },
        );
        assert_eq!(editing, None);
        assert_eq!(steps[1], WorkflowStep::Delay { millis: 500 });

        editing = Some(2);
        assert!(remove_step(&mut steps, 1, &mut editing));
        assert_eq!(editing, Some(1));
        assert_eq!(steps.len(), 2);

        assert!(remove_step(&mut steps, 1, &mut editing));
        assert_eq!(editing, None);
        assert_eq!(steps.len(), 1);
    }
}
