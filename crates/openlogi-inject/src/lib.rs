//! OS input-event synthesis split out of openlogi-core so the core stays platform- and IO-free.

mod inject;
#[cfg(target_os = "linux")]
pub mod uinput;

pub use inject::{
    ActiveSequenceGuard, DesktopSwitch, HeldChord, HeldMouseButton, SPACE_DRAG_DEADZONE_PX,
    SYNTHETIC_EVENT_USER_DATA, SequenceHeldEdge, SmoothScrollPhase, SpaceDragEvent,
    SpaceDragSession, TouchPanSession, ax_navigate_browser, cancel_local_drag, execute,
    execute_workflow_step_cancellable, flush_media, inject_raw_scancode,
    is_input_desktop_accessible, is_shift_pressed, move_cursor_relative, natural_scrolling,
    post_pan_2d, post_phased_scroll, post_rotate_step, post_scroll, post_smooth_scroll,
    post_wheel_delta, press_hold, press_hold_modifier, press_mouse_hold,
    replay_input_sequence_with, reset_scroll_quantizer, set_desktop_switch,
};

#[cfg(target_os = "linux")]
pub use inject::action_device_path;
#[doc(hidden)]
pub use inject::{MouseEdge, record_mouse_edges};
#[cfg(target_os = "macos")]
pub use inject::{
    VirtualKeyboard, is_virtual_keyboard_product, prepare_menu_shortcuts, zoom_gesture_engaged,
};
