//! Logical mouse button identifiers and the action vocabulary each one can
//! bind to. Lives in `openlogi-core` because the [`config`](crate::config)
//! schema serializes these directly - the GUI re-exports them.
//!
//! When [`Action`] gains new variants, keep the existing variant names stable:
//! the TOML config keys/values use the enum variant identifiers verbatim, so
//! renames are migration events.
//!
//! Modules are split by domain so concurrent feature work (new buttons, new
//! actions, defaults, gesture maps) rarely edits the same file.

mod action;
mod action_ring;
mod application_target;
mod button;
mod category;
mod control;
mod defaults;
mod effect;
mod g_keys;
mod gaming;
mod gesture;
mod key_combo;
mod modifiers;
mod safety;
mod swipe;
mod value;

#[cfg(test)]
mod tests;

pub use action::{Action, ClickCount, HeldKeys, ModifiedClick, WorkflowStep};
pub use action_ring::{
    ActionRingActivationMode, ActionRingConfig, ActionRingEntry, ActionRingIcon, ActionRingLayout,
    ActionRingSize, ActionRingSlot, DEFAULT_FOLDER_DWELL_MS, DEFAULT_HOLD_THRESHOLD_MS,
    DEFAULT_RING_OPACITY_PERCENT, DEFAULT_RING_TIMEOUT_SECONDS, MAX_FOLDER_DWELL_MS,
    MAX_HOLD_THRESHOLD_MS, MAX_RING_OPACITY_PERCENT, MAX_RING_TIMEOUT_SECONDS, MAX_SUB_RING_DEPTH,
    MIN_FOLDER_DWELL_MS, MIN_HOLD_THRESHOLD_MS, MIN_RING_OPACITY_PERCENT, MIN_RING_TIMEOUT_SECONDS,
    RingAction, RingActionError, RingAdjustSpec, RingSlotAccent,
};
pub use application_target::{
    ApplicationTarget, ApplicationTargetError, strip_windows_verbatim_prefix,
};
pub use button::{ButtonId, GridKey, GridSlot, KeypadPage, ParseButtonIdError};
pub use category::Category;
pub use control::{Cid, KNOWN_CONTROLS, KnownControl, UNKNOWN_CONTROL_TRANSLATION_KEY};
pub use defaults::{
    default_binding, default_binding_for, default_binding_on, default_gesture_binding,
};
pub use effect::{Effect, MediaKey, MouseButton, NativeAction, Script, Shortcut};
pub use g_keys::{GKey, GKeyProfile, GKeySlot, ModeKey};
pub use gaming::{
    G502_LIGHTSPEED, G903_LIGHTSPEED, GamingButtons, GamingLayout, STANDARD_BUTTONS, Slot,
};
pub use gesture::GestureDirection;
pub use key_combo::{KeyCombo, KeyComboParseError, KeyboardUsage, KeyboardUsageError};
pub use modifiers::{BareModifiers, BareModifiersParseError, Modifiers};
pub use safety::{
    PRIMARY_CLICK_CANDIDATES, SAFETY_REVERT_SECONDS, WarningTier,
    atomic_swap_primary_click_actions, atomic_swap_primary_clicks, binding_provides_left_click,
    ensures_reachable_left_click, is_extended_keyboard_cid, warning_tier_for_button,
    warning_tier_for_cid,
};
pub use swipe::{
    GESTURE_HOLD_FOR_SWIPE, GESTURE_REARM_PAUSE, GESTURE_REPEAT_DISTANCE, GESTURE_SWIPE_DEADZONE,
    GESTURE_SWIPE_THRESHOLD, SwipeAccumulator, detect_swipe,
};
pub use value::{
    Binding, DEFAULT_LONG_PRESS_THRESHOLD_MS, HeldWheel, LONG_PRESS_PRESET_THRESHOLDS_MS,
    LONG_PRESS_THRESHOLD, LongPressBinding, MAX_LONG_PRESS_THRESHOLD_MS,
    MIN_LONG_PRESS_THRESHOLD_MS, WheelHoldBinding,
};
