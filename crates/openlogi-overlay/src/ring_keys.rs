//! Non-activating keyboard navigation for an open Actions Ring session.
//!
//! Keeps `WS_EX_NOACTIVATE` on the overlay HWND so the foreground application
//! never loses keyboard focus or text selection, while installing a
//! session-scoped low-level keyboard guard on Windows exclusively while
//! [`crate::ring::RingView`] is visible (`0` hooks at idle).

#[cfg(all(target_os = "windows", not(test)))]
use std::sync::{Mutex, PoisonError};
#[cfg(all(target_os = "windows", not(test)))]
use tokio::sync::mpsc;

/// Cardinal arrow direction pressed while navigating the Actions Ring.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RingDirection {
    Up,
    Right,
    Down,
    Left,
}

/// High-level keyboard interaction routed to an open [`crate::ring::RingView`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RingKeyCommand {
    /// Exit active keyboard-adjust mode, pop one sub-ring level, or dismiss at root.
    Escape,
    /// Pop one sub-ring level (no-op at root).
    Back,
    /// Cycle clockwise to the next populated slot (`Tab`).
    CycleNext,
    /// Cycle counter-clockwise to the previous populated slot (`Shift+Tab`).
    CyclePrev,
    /// Activate the highlighted slot, or toggle keyboard-adjust mode on a 2-way slot (`Enter` / `Space`).
    Confirm,
    /// Aim at a cardinal slot or step `-1` / `+1` while in keyboard-adjust mode.
    Direction(RingDirection),
    /// Quick-pick clockwise slot `1..=8`.
    Digit(u8),
    /// Explicit `-1` or `+1` adjustment step (`-` / `+`).
    Step(i32),
}

/// Pure Win32 virtual-key translator for non-activating Actions Ring navigation.
///
/// Chords with `Ctrl`, `Alt`, or `Win` held (`ctrl_alt_win_down == true`) always
/// return `None` so shortcuts injected or typed by the user pass straight
/// through to the underlying application.
#[cfg_attr(
    not(any(target_os = "windows", test)),
    expect(
        dead_code,
        reason = "exercised by Win32 hook on Windows and unit tests on all hosts"
    )
)]
#[must_use]
pub(crate) const fn translate_win32_vk(
    vk_code: u32,
    shift_down: bool,
    ctrl_alt_win_down: bool,
) -> Option<RingKeyCommand> {
    if ctrl_alt_win_down {
        return None;
    }
    match vk_code {
        0x1B => Some(RingKeyCommand::Escape), // VK_ESCAPE
        0x08 => Some(RingKeyCommand::Back),   // VK_BACK
        0x09 => Some(if shift_down {
            RingKeyCommand::CyclePrev
        } else {
            RingKeyCommand::CycleNext
        }), // VK_TAB
        0x0D | 0x20 => Some(RingKeyCommand::Confirm), // VK_RETURN | VK_SPACE
        0x26 => Some(RingKeyCommand::Direction(RingDirection::Up)), // VK_UP
        0x27 => Some(RingKeyCommand::Direction(RingDirection::Right)), // VK_RIGHT
        0x28 => Some(RingKeyCommand::Direction(RingDirection::Down)), // VK_DOWN
        0x25 => Some(RingKeyCommand::Direction(RingDirection::Left)), // VK_LEFT
        0x31..=0x38 if !shift_down =>
        {
            #[expect(clippy::cast_possible_truncation, reason = "0x31..=0x38 maps to 1..=8")]
            Some(RingKeyCommand::Digit((vk_code - 0x30) as u8))
        }
        0x61..=0x68 if !shift_down =>
        {
            #[expect(
                clippy::cast_possible_truncation,
                reason = "VK_NUMPAD1..=VK_NUMPAD8 maps to 1..=8"
            )]
            Some(RingKeyCommand::Digit((vk_code - 0x60) as u8))
        }
        0xBB | 0x6B => Some(RingKeyCommand::Step(1)), // VK_OEM_PLUS | VK_ADD
        0xBD | 0x6D => Some(RingKeyCommand::Step(-1)), // VK_OEM_MINUS | VK_SUBTRACT
        _ => None,
    }
}

#[cfg(all(target_os = "windows", not(test)))]
mod imp {
    use super::{Mutex, PoisonError, RingKeyCommand, mpsc, translate_win32_vk};
    use windows_sys::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, HHOOK, KBDLLHOOKSTRUCT, LLKHF_INJECTED, SetWindowsHookExW,
        UnhookWindowsHookEx, WH_KEYBOARD_LL, WM_KEYDOWN, WM_KEYUP, WM_SYSKEYDOWN, WM_SYSKEYUP,
    };

    struct HookState {
        sender: Option<mpsc::UnboundedSender<RingKeyCommand>>,
        swallowed: [u64; 4],
    }

    impl HookState {
        const fn new() -> Self {
            Self {
                sender: None,
                swallowed: [0; 4],
            }
        }

        fn mark_swallowed(&mut self, vk: u32) {
            if vk < 256 {
                let idx = (vk / 64) as usize;
                let bit = vk % 64;
                self.swallowed[idx] |= 1u64 << bit;
            }
        }

        fn take_swallowed(&mut self, vk: u32) -> bool {
            if vk >= 256 {
                return false;
            }
            let idx = (vk / 64) as usize;
            let bit = vk % 64;
            let mask = 1u64 << bit;
            let was = (self.swallowed[idx] & mask) != 0;
            self.swallowed[idx] &= !mask;
            was
        }
    }

    static HOOK_STATE: Mutex<HookState> = Mutex::new(HookState::new());

    /// RAII guard owning a session-scoped `WH_KEYBOARD_LL` hook on the Win32 UI
    /// thread while `RingView` is displayed. Removed immediately on `Drop`.
    pub(crate) struct RingKeyHook {
        hook: HHOOK,
    }

    impl RingKeyHook {
        #[expect(
            unsafe_code,
            reason = "SetWindowsHookExW installs a session-scoped low-level keyboard hook on the GPUI Win32 message thread"
        )]
        pub(crate) fn install() -> Option<(Self, mpsc::UnboundedReceiver<RingKeyCommand>)> {
            let (tx, rx) = mpsc::unbounded_channel();
            {
                let mut guard = HOOK_STATE.lock().unwrap_or_else(PoisonError::into_inner);
                guard.sender = Some(tx);
                guard.swallowed = [0; 4];
            }
            // SAFETY: `ring_keyboard_proc` has the exact Win32 `HOOKPROC` ABI and
            // this thread runs GPUI's Win32 message pump.
            let hook = unsafe {
                SetWindowsHookExW(
                    WH_KEYBOARD_LL,
                    Some(ring_keyboard_proc),
                    std::ptr::null_mut(),
                    0,
                )
            };
            if hook.is_null() {
                let mut guard = HOOK_STATE.lock().unwrap_or_else(PoisonError::into_inner);
                guard.sender = None;
                guard.swallowed = [0; 4];
                return None;
            }
            Some((Self { hook }, rx))
        }
    }

    impl Drop for RingKeyHook {
        #[expect(
            unsafe_code,
            reason = "UnhookWindowsHookEx removes the session-scoped hook installed in RingKeyHook::install"
        )]
        fn drop(&mut self) {
            {
                let mut guard = HOOK_STATE.lock().unwrap_or_else(PoisonError::into_inner);
                guard.sender = None;
                guard.swallowed = [0; 4];
            }
            if !self.hook.is_null() {
                // SAFETY: `self.hook` was returned by `SetWindowsHookExW` and is unhooked once here.
                unsafe {
                    let _ = UnhookWindowsHookEx(self.hook);
                }
            }
        }
    }

    #[expect(
        unsafe_code,
        reason = "Win32 WH_KEYBOARD_LL callback inspects KBDLLHOOKSTRUCT and chains via CallNextHookEx"
    )]
    unsafe extern "system" fn ring_keyboard_proc(
        code: i32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if code >= 0 && lparam != 0 {
            // SAFETY: when `code >= 0`, Windows passes a valid `KBDLLHOOKSTRUCT` pointer in `lparam`.
            let kb = unsafe { &*(lparam as *const KBDLLHOOKSTRUCT) };
            // Never intercept synthetic injected keystrokes from our own action runner.
            if (kb.flags & LLKHF_INJECTED) == 0 {
                #[expect(
                    clippy::cast_possible_truncation,
                    reason = "Win32 message IDs fit in u32"
                )]
                let msg = wparam as u32;
                if msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN {
                    // SAFETY: read-only modifier key-state queries.
                    let (shift, ctrl_alt_win) = unsafe {
                        let down = |vk: u16| {
                            (GetAsyncKeyState(i32::from(vk)).cast_unsigned() & 0x8000) != 0
                        };
                        let shift = down(VK_SHIFT);
                        let other =
                            down(VK_CONTROL) || down(VK_MENU) || down(VK_LWIN) || down(VK_RWIN);
                        (shift, other)
                    };
                    if let Some(cmd) = translate_win32_vk(kb.vkCode, shift, ctrl_alt_win) {
                        let mut guard = HOOK_STATE.lock().unwrap_or_else(PoisonError::into_inner);
                        if let Some(tx) = &guard.sender
                            && tx.send(cmd).is_ok()
                        {
                            guard.mark_swallowed(kb.vkCode);
                            return 1;
                        }
                    }
                } else if msg == WM_KEYUP || msg == WM_SYSKEYUP {
                    let mut guard = HOOK_STATE.lock().unwrap_or_else(PoisonError::into_inner);
                    if guard.take_swallowed(kb.vkCode) {
                        return 1;
                    }
                }
            }
        }
        // SAFETY: chaining to the next hook in the OS chain with unmodified parameters.
        unsafe { CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam) }
    }
}

#[cfg(not(all(target_os = "windows", not(test))))]
mod imp {
    use super::RingKeyCommand;
    use tokio::sync::mpsc;

    pub(crate) struct RingKeyHook;

    impl RingKeyHook {
        pub(crate) fn install() -> Option<(Self, mpsc::UnboundedReceiver<RingKeyCommand>)> {
            None
        }
    }
}

pub(crate) use imp::RingKeyHook;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn win32_vk_translation_maps_navigation_digits_and_passes_modifier_chords_through() {
        assert_eq!(
            translate_win32_vk(0x1B, false, false),
            Some(RingKeyCommand::Escape)
        );
        assert_eq!(
            translate_win32_vk(0x08, false, false),
            Some(RingKeyCommand::Back)
        );
        assert_eq!(
            translate_win32_vk(0x09, false, false),
            Some(RingKeyCommand::CycleNext)
        );
        assert_eq!(
            translate_win32_vk(0x09, true, false),
            Some(RingKeyCommand::CyclePrev)
        );
        assert_eq!(
            translate_win32_vk(0x0D, false, false),
            Some(RingKeyCommand::Confirm)
        );
        assert_eq!(
            translate_win32_vk(0x20, false, false),
            Some(RingKeyCommand::Confirm)
        );
        assert_eq!(
            translate_win32_vk(0x31, false, false),
            Some(RingKeyCommand::Digit(1))
        );
        assert_eq!(
            translate_win32_vk(0x38, false, false),
            Some(RingKeyCommand::Digit(8))
        );
        assert_eq!(
            translate_win32_vk(0x64, false, false),
            Some(RingKeyCommand::Digit(4))
        );
        // Shift+1 (`!`) or Ctrl+1 must NOT fire quick-pick digits.
        assert_eq!(translate_win32_vk(0x31, true, false), None);
        assert_eq!(translate_win32_vk(0x31, false, true), None);
        assert_eq!(translate_win32_vk(0x43, false, true), None); // Ctrl+C passes through
    }
}
