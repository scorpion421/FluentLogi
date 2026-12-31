//! Display helpers for the shared action vocabulary.

use gpui::SharedString;
use openlogi_core::binding::{Action, ButtonId};

/// Localized catalog key for `button`, mapping shift-only main-wheel controls
/// (`MainWheelUp` / `MainWheelDown`) to their `classic_secrets.*` keys.
#[must_use]
pub(crate) fn button_translation_key(button: ButtonId) -> &'static str {
    match button {
        ButtonId::MainWheelUp => "classic_secrets.main_wheel_up",
        ButtonId::MainWheelDown => "classic_secrets.main_wheel_down",
        other => other.translation_key(),
    }
}

/// Vendored SVG icon path representing a physical `ButtonId` control.
#[must_use]
pub(crate) const fn button_icon_path(button: ButtonId) -> &'static str {
    match button {
        ButtonId::LeftClick => "action-icons/mouse-left.svg",
        ButtonId::RightClick => "action-icons/mouse-right.svg",
        ButtonId::MiddleClick => "action-icons/mouse.svg",
        ButtonId::Back => "action-icons/circle-arrow-left.svg",
        ButtonId::Forward => "action-icons/circle-arrow-right.svg",
        ButtonId::DpiToggle => "action-icons/gauge.svg",
        ButtonId::GestureButton | ButtonId::HapticPanel => "action-icons/move.svg",
        ButtonId::WheelTiltLeft => "action-icons/chevrons-left.svg",
        ButtonId::WheelTiltRight => "action-icons/chevrons-right.svg",
        ButtonId::MainWheelUp | ButtonId::ThumbwheelScrollUp => "action-icons/chevrons-up.svg",
        ButtonId::MainWheelDown | ButtonId::ThumbwheelScrollDown => {
            "action-icons/chevrons-down.svg"
        }
        ButtonId::Thumbwheel | ButtonId::ThumbwheelDoubleTap => "action-icons/circle-dot.svg",
        ButtonId::G6 | ButtonId::G7 | ButtonId::G8 | ButtonId::G9 => {
            "action-icons/mouse-pointer-click.svg"
        }
        ButtonId::Grid(_) => "action-icons/layout-grid.svg",
        ButtonId::Control(_) | ButtonId::GKey(_) => "action-icons/keyboard.svg",
        ButtonId::ModeKey(_) => "action-icons/layers.svg",
    }
}

/// Localized label for an action, including its dynamic payload.
#[expect(
    clippy::expect_used,
    reason = "the preceding match arms handle every action without a static key"
)]
pub(crate) fn localized_action_label(action: &Action) -> SharedString {
    match action {
        Action::SetDpiPreset(index) => {
            tr!("pointer.dpi_preset", index => (index + 1).to_string())
        }
        Action::CustomShortcut(combo) => combo.rendered_label().into(),
        Action::HoldShortcut(combo) => {
            tr!("actions.hold_shortcut", chord => combo.rendered_label())
        }
        Action::TapKeyHoldingModifiers(combo) => match combo.rendered_modifiers() {
            Some(modifiers) => tr!(
                "actions.hold_modifiers_tap_key",
                modifiers => modifiers,
                key => combo.rendered_key()
            ),
            None => tr!("actions.tap_key", key => combo.rendered_key()),
        },
        Action::HoldModifier(mods) => tr!("actions.hold_shortcut", chord => mods.rendered_label()),
        Action::TypeText(text) => tr!("actions.type_text_action", text => text.clone()),
        Action::RunAppleScript(_) => tr!("actions.run_applescript_heading"),
        Action::RunShellCommand(_) => tr!("actions.run_shell_command_heading"),
        Action::Workflow(steps) if steps.len() == 1 => {
            tr!("actions.workflow_step_count_singular")
        }
        Action::Workflow(steps) => {
            tr!("actions.workflow_step_count_plural", count => steps.len().to_string())
        }
        Action::OpenApplication(target) => {
            tr!("actions.open_named_target", name => target.display_name())
        }
        Action::ModifiedClick(spec) => spec.rendered_label().into(),
        Action::OpenSubRing(id) => tr!("action_ring.open_sub_ring", name => id.clone()),
        Action::FlowSwitchPeer(peer) => tr!("actions.flow_switch_peer", name => peer.clone()),
        Action::RunSmartAction(id) => tr!("actions.run_smart_action", name => id.clone()),
        _ => tr!(action
            .translation_key()
            .expect("every payload-free action has a translation key")),
    }
}

/// Localized label for `action`, resolving [`Action::RunSmartAction`] IDs to
/// their user-configured Smart Action display name when [`crate::state::AppState`]
/// is available.
pub(crate) fn localized_action_label_with_state(action: &Action, cx: &gpui::App) -> SharedString {
    if let Action::RunSmartAction(id) = action
        && let Some(name) = crate::state::AppState::try_read(cx)
            .and_then(|state| state.smart_actions().get(id))
            .map(|sa| sa.name.trim())
            .filter(|n| !n.is_empty())
    {
        return tr!("actions.run_smart_action", name => name);
    }
    localized_action_label(action)
}
