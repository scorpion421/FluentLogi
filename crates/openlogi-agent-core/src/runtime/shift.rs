//! Process-wide cross-device `MX-Shift` / `G-Shift` state and diverted Shift
//! tracking for the zero-hook emergency panic chord.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use openlogi_core::binding::ButtonId;

use super::HidppSessionId;

/// Bit 0: `0x010e` (Left Shift) is currently physically held while diverted.
pub const DIVERTED_LEFT_SHIFT_BIT: u8 = 1 << 0;
/// Bit 1: `0x0115` (Right Shift) is currently physically held while diverted.
pub const DIVERTED_RIGHT_SHIFT_BIT: u8 = 1 << 1;

static GLOBAL_SHIFT: OnceLock<GlobalShiftState> = OnceLock::new();
static DIVERTED_SHIFT_MASK: AtomicU8 = AtomicU8::new(0);

/// Return the shared cross-device `MX-Shift` / `G-Shift` hold state.
///
/// Holding [`Action::GShift`](openlogi_core::binding::Action::GShift) on any
/// connected mouse, trackball, keypad, or keyboard activates secondary layer
/// bindings across every managed device simultaneously.
#[must_use]
pub fn global_shift() -> &'static GlobalShiftState {
    GLOBAL_SHIFT.get_or_init(GlobalShiftState::default)
}

/// Update the diverted-Shift bitmask when `0x010e` (Left Shift) or `0x0115`
/// (Right Shift) changes state on a `0x1b04` keyboard capture session.
///
/// Lets the emergency panic chord (`Left Shift + Right Shift + Esc` for 2 s)
/// fire even if the user remapped or silenced both Shift keys via `0x1b04`.
pub fn set_diverted_shift_bit(bit: u8, down: bool) {
    if down {
        DIVERTED_SHIFT_MASK.fetch_or(bit, Ordering::Release);
    } else {
        DIVERTED_SHIFT_MASK.fetch_and(!bit, Ordering::Release);
    }
}

/// Clear all tracked diverted-Shift bits (on session teardown or panic reset).
pub fn clear_diverted_shift_bits() {
    DIVERTED_SHIFT_MASK.store(0, Ordering::Release);
}

/// Current bitmask of `0x1b04`-diverted Left/Right Shift keys held down.
#[must_use]
pub fn diverted_shift_mask() -> u8 {
    DIVERTED_SHIFT_MASK.load(Ordering::Acquire)
}

/// Thread-safe, session-scoped `MX-Shift` / `G-Shift` hold ledger.
#[derive(Default)]
pub struct GlobalShiftState {
    held: Mutex<HashMap<HidppSessionId, HashSet<ButtonId>>>,
    active: AtomicBool,
    epoch: AtomicU64,
    freehand_disarmed_epoch: AtomicU64,
}

impl GlobalShiftState {
    /// Record `button` on `session` as holding the `MX-Shift` / `G-Shift` layer.
    pub(crate) fn press(&self, session: &HidppSessionId, button: ButtonId) {
        if let Ok(mut guard) = self.held.lock() {
            let was_empty = guard.is_empty();
            guard.entry(session.clone()).or_default().insert(button);
            if was_empty {
                let next = self.epoch.load(Ordering::Relaxed).wrapping_add(1).max(1);
                self.epoch.store(next, Ordering::Release);
            }
            self.active.store(true, Ordering::Release);
        }
    }

    /// Release `button` on `session`; returns `true` if that button was holding
    /// the shift layer.
    pub(crate) fn release(&self, session: &HidppSessionId, button: ButtonId) -> bool {
        let (removed, now_empty) = {
            let Ok(mut guard) = self.held.lock() else {
                return false;
            };
            let removed = guard
                .get_mut(session)
                .is_some_and(|buttons| buttons.remove(&button));
            let mut empty = false;
            if removed {
                guard.retain(|_, buttons| !buttons.is_empty());
                empty = guard.is_empty();
                self.active.store(!empty, Ordering::Release);
            }
            (removed, empty)
        };
        if removed && now_empty {
            release_freehand_hook_lock_if_idle();
        }
        removed
    }

    /// Release every shift hold owned by `session` (on interrupt or teardown).
    pub(crate) fn cancel_session(&self, session: &HidppSessionId) {
        let now_empty = if let Ok(mut guard) = self.held.lock() {
            guard.remove(session);
            let empty = guard.is_empty();
            self.active.store(!empty, Ordering::Release);
            empty
        } else {
            false
        };
        if now_empty {
            release_freehand_hook_lock_if_idle();
        }
    }

    /// Whether `session` itself currently holds a shift button.
    #[cfg(test)]
    pub(crate) fn session_active(&self, session: &HidppSessionId) -> bool {
        self.held
            .lock()
            .is_ok_and(|guard| guard.get(session).is_some_and(|set| !set.is_empty()))
    }

    /// Fast lock-free check: whether ANY connected device currently holds
    /// `MX-Shift` / `G-Shift`.
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }

    /// Monotonic non-zero hold epoch for the current `MX-Shift` / `DuoLink` `Fn`
    /// hold, or `None` when no shift key/button is held.
    #[must_use]
    pub fn active_epoch(&self) -> Option<u64> {
        self.is_active()
            .then(|| self.epoch.load(Ordering::Acquire).max(1))
    }

    /// Immediately disarm buttonless `DuoLink` `Fn` free-hand motion tracking
    /// for the remainder of the current `MX-Shift` / `Fn` hold epoch (called as
    /// soon as any physical mouse button or scroll wheel acts).
    pub fn disarm_freehand(&self) {
        if let Some(ep) = self.active_epoch() {
            self.freehand_disarmed_epoch.store(ep, Ordering::Release);
            release_freehand_hook_lock_if_idle();
        }
    }

    /// Whether buttonless free-hand `Fn` tracking has been cancelled for the
    /// currently active `MX-Shift` / `Fn` hold epoch.
    #[must_use]
    pub fn is_freehand_disarmed(&self) -> bool {
        self.active_epoch()
            .is_some_and(|ep| self.freehand_disarmed_epoch.load(Ordering::Acquire) == ep)
    }

    /// Release all held shift layers across every device (panic reset, UAC /
    /// Secure Desktop switch, or global button cancellation).
    pub fn clear_all(&self) {
        if let Ok(mut guard) = self.held.lock() {
            guard.clear();
        }
        self.active.store(false, Ordering::Release);
        clear_diverted_shift_bits();
        release_freehand_hook_lock_if_idle();
    }
}

fn release_freehand_hook_lock_if_idle() {
    if !openlogi_hook::os_button_gesture_hold() && !super::interactive_dpi_bridge().is_active() {
        openlogi_hook::set_gesture_cursor_locked(false);
        openlogi_hook::set_gesture_hold_active(false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openlogi_core::binding::Cid;

    #[test]
    fn cross_device_shift_activates_from_keyboard_and_clears_on_release_or_cancel() {
        let state = GlobalShiftState::default();
        let kb = HidppSessionId::with_epoch("keyboard", 10);
        let mouse = HidppSessionId::with_epoch("mouse", 20);
        let rctrl = ButtonId::Control(Cid::new(0x0114));

        assert!(!state.is_active());
        state.press(&kb, rctrl);
        assert!(state.is_active());
        assert!(state.session_active(&kb));
        assert!(!state.session_active(&mouse));

        // Simultaneous hold on mouse keeps shift active after keyboard releases.
        state.press(&mouse, ButtonId::GestureButton);
        assert!(state.release(&kb, rctrl));
        assert!(state.is_active());

        // Session cancel releases the remaining hold.
        state.cancel_session(&mouse);
        assert!(!state.is_active());
    }

    #[test]
    fn disarm_freehand_applies_only_to_current_fn_hold_epoch_and_resets_on_next_hold() {
        let state = GlobalShiftState::default();
        let kb = HidppSessionId::with_epoch("keyboard", 1);
        let fn_key = ButtonId::Control(Cid::new(0x0154));

        state.press(&kb, fn_key);
        let first_epoch = state.active_epoch();
        assert!(first_epoch.is_some());
        assert!(!state.is_freehand_disarmed());

        state.disarm_freehand();
        assert!(state.is_freehand_disarmed());

        // Release Fn and press Fn again -> fresh epoch re-enables freehand tracking.
        assert!(state.release(&kb, fn_key));
        assert_eq!(state.active_epoch(), None);
        state.press(&kb, fn_key);
        assert_ne!(state.active_epoch(), first_epoch);
        assert!(!state.is_freehand_disarmed());
    }
}
