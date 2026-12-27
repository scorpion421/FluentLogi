//! Action icon selection for the Actions Ring editor.

use openlogi_core::binding::{Action, ActionRingIcon};

/// Embedded Lucide asset for an action.
pub(crate) fn action_icon_path(action: &Action) -> &'static str {
    match action {
        Action::Pan2D | Action::PanTouch | Action::PanSpaceDrag => {
            openlogi_ui::action_icons::MOVE_2D_ICON
        }
        Action::PresenterAirMouse => openlogi_ui::action_icons::AIR_MOUSE_ICON,
        _ => ActionRingIcon::for_action(action).asset_path(),
    }
}
