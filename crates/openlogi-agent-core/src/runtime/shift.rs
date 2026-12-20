//! Process-wide cross-device `MX-Shift` / `G-Shift` state and diverted Shift
//! tracking for the zero-hook emergency panic chord.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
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
}

impl GlobalShiftState {
    /// Record `button` on `session` as holding the `MX-Shift` / `G-Shift` layer.
    pub(crate) fn press(&self, session: &HidppSessionId, button: ButtonId) {
        if let Ok(mut guard) = self.held.lock() {
            guard.entry(session.clone()).or_default().insert(button);
            self.active.store(true, Ordering::Release);
        }
    }

    /// Release `button` on `session`; returns `true` if that button was holding
    /// the shift layer.
    pub(crate) fn release(&self, session: &HidppSessionId, button: ButtonId) -> bool {
        let Ok(mut guard) = self.held.lock() else {
            return false;
        };
        let removed = guard
            .get_mut(session)
            .is_some_and(|buttons| buttons.remove(&button));
        if removed {
            guard.retain(|_, buttons| !buttons.is_empty());
            self.active.store(!guard.is_empty(), Ordering::Release);
        }
        removed
    }

    /// Release every shift hold owned by `session` (on interrupt or teardown).
    pub(crate) fn cancel_session(&self, session: &HidppSessionId) {
        if let Ok(mut guard) = self.held.lock() {
            guard.remove(session);
            self.active.store(!guard.is_empty(), Ordering::Release);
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

    /// Release all held shift layers across every device (panic reset, UAC /
    /// Secure Desktop switch, or global button cancellation).
    pub fn clear_all(&self) {
        if let Ok(mut guard) = self.held.lock() {
            guard.clear();
        }
        self.active.store(false, Ordering::Release);
        clear_diverted_shift_bits();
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
}
