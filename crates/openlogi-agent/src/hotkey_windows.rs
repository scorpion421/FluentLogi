//! Windows global keyboard hotkey listener for toggling smooth scrolling.
//!
//! Uses a dedicated lightweight Win32 `HWND_MESSAGE` thread and kernel-managed
//! `RegisterHotKey(..., MOD_NOREPEAT, vk)` so there is zero idle CPU cost,
//! zero `WH_KEYBOARD_LL` anti-cheat/typing overhead, and live hotkey updates
//! whenever `config.toml` reloads.

#![expect(unsafe_code, reason = "Win32 RegisterHotKey and message-only HWND FFI")]

use std::collections::BTreeMap;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Mutex, OnceLock};

use openlogi_agent_core::runtime::{
    ActionRequest, DIVERTED_LEFT_SHIFT_BIT, DIVERTED_RIGHT_SHIFT_BIT, diverted_shift_mask,
};
use openlogi_core::binding::KeyCombo;
use tokio::sync::mpsc;
use tracing::{debug, info, warn};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, RegisterHotKey,
    UnregisterHotKey, VK_ESCAPE, VK_LSHIFT, VK_RSHIFT, VkKeyScanW,
};
use windows_sys::Win32::UI::Input::{RAWINPUTDEVICE, RIDEV_INPUTSINK, RegisterRawInputDevices};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, HWND_MESSAGE, KillTimer, MSG,
    PostMessageW, RegisterClassW, SetTimer, TranslateMessage, WM_APP, WM_HOTKEY, WM_INPUT,
    WM_TIMER, WNDCLASSW,
};

const HOTKEY_ID: i32 = 1;
const ACTIONS_RING_HOTKEY_ID: i32 = 2;
const SMART_ACTION_HOTKEY_BASE_ID: i32 = 1000;
const WM_SYNC_HOTKEY: u32 = WM_APP + 1;
const RESUME_TIMER_ID: usize = 1;
const PANIC_TIMER_ID: usize = 2;
const RECORDING_RESUME_TIMEOUT_MS: u32 = 30_000;
const PANIC_CHORD_HOLD_MS: u32 = 2_000;
const HID_USAGE_PAGE_GENERIC: u16 = 0x01;
const HID_USAGE_GENERIC_KEYBOARD: u16 = 0x06;

static HOTKEY_HWND: AtomicIsize = AtomicIsize::new(0);
static RECORDING_SUSPENDED: AtomicBool = AtomicBool::new(false);
static PANIC_CHORD_ARMED: AtomicBool = AtomicBool::new(false);
static DESIRED_HOTKEY: OnceLock<Mutex<Option<KeyCombo>>> = OnceLock::new();
static DESIRED_RING_HOTKEY: OnceLock<Mutex<Option<KeyCombo>>> = OnceLock::new();
static RING_HOTKEY_CONFLICT: OnceLock<Mutex<Option<String>>> = OnceLock::new();
static DESIRED_SMART_HOTKEYS: OnceLock<Mutex<Vec<(String, KeyCombo)>>> = OnceLock::new();
static REGISTERED_SMART_HOTKEYS: OnceLock<Mutex<Vec<(i32, String)>>> = OnceLock::new();
static SMART_HOTKEY_CONFLICTS: OnceLock<Mutex<BTreeMap<String, String>>> = OnceLock::new();
static TRIGGER_TX: OnceLock<mpsc::UnboundedSender<ActionRequest>> = OnceLock::new();

/// Start the global smooth-scrolling and Actions Ring hotkey watcher thread.
pub(crate) fn spawn(
    triggers: mpsc::UnboundedSender<ActionRequest>,
    initial: Option<KeyCombo>,
    initial_ring: Option<KeyCombo>,
) {
    let _ = TRIGGER_TX.set(triggers);
    let desired = DESIRED_HOTKEY.get_or_init(|| Mutex::new(None));
    if let Ok(mut guard) = desired.lock() {
        *guard = initial;
    }
    let desired_ring = DESIRED_RING_HOTKEY.get_or_init(|| Mutex::new(None));
    if let Ok(mut guard) = desired_ring.lock() {
        *guard = initial_ring;
    }
    let result = std::thread::Builder::new()
        .name("openlogi-global-hotkey".into())
        .spawn(run_hotkey_loop);
    if let Err(error) = result {
        warn!(%error, "could not start Windows global hotkey thread");
    }
}

/// Update (or clear) the registered global smooth-scrolling hotkey live.
pub(crate) fn set_hotkey(hotkey: Option<KeyCombo>) {
    let desired = DESIRED_HOTKEY.get_or_init(|| Mutex::new(None));
    if let Ok(mut guard) = desired.lock() {
        *guard = hotkey;
    }
    RECORDING_SUSPENDED.store(false, Ordering::Release);
    post_sync_hotkey();
}

/// Update (or clear) the registered global Actions Ring hotkey live.
pub(crate) fn set_actions_ring_hotkey(hotkey: Option<KeyCombo>) {
    let desired = DESIRED_RING_HOTKEY.get_or_init(|| Mutex::new(None));
    if let Ok(mut guard) = desired.lock() {
        *guard = hotkey;
    }
    RECORDING_SUSPENDED.store(false, Ordering::Release);
    post_sync_hotkey();
}

/// Update (or clear) the registered buttonless Smart Action global hotkeys live.
pub(crate) fn set_smart_action_hotkeys(bindings: Vec<(String, KeyCombo)>) {
    let desired = DESIRED_SMART_HOTKEYS.get_or_init(|| Mutex::new(Vec::new()));
    if let Ok(mut guard) = desired.lock() {
        *guard = bindings;
    }
    RECORDING_SUSPENDED.store(false, Ordering::Release);
    post_sync_hotkey();
}

/// Latest `RegisterHotKey` conflicts keyed by Smart Action ID.
pub(crate) fn smart_action_hotkey_conflicts() -> BTreeMap<String, String> {
    SMART_HOTKEY_CONFLICTS
        .get()
        .and_then(|mutex| mutex.lock().ok().map(|guard| guard.clone()))
        .unwrap_or_default()
}

/// Latest `RegisterHotKey` conflict reported for the global Actions Ring shortcut,
/// or `None` when no shortcut is configured or registration succeeded.
pub(crate) fn actions_ring_hotkey_conflict() -> Option<String> {
    RING_HOTKEY_CONFLICT
        .get()
        .and_then(|mutex| mutex.lock().ok().and_then(|guard| guard.clone()))
}

fn set_ring_hotkey_conflict(conflict: Option<String>) {
    let cell = RING_HOTKEY_CONFLICT.get_or_init(|| Mutex::new(None));
    if let Ok(mut guard) = cell.lock() {
        *guard = conflict;
    }
}

/// Temporarily suspend or resume global smooth-scrolling hotkey interception
/// while Settings records a new shortcut chord.
pub(crate) fn set_recording_suspended(suspended: bool) {
    RECORDING_SUSPENDED.store(suspended, Ordering::Release);
    post_sync_hotkey();
}

fn post_sync_hotkey() {
    let raw = HOTKEY_HWND.load(Ordering::Acquire);
    if raw != 0 {
        // SAFETY: `raw` is a valid HWND created on the global-hotkey thread
        // and remains alive for the lifetime of the agent process.
        unsafe {
            let _ = PostMessageW(raw as HWND, WM_SYNC_HOTKEY, 0, 0);
        }
    }
}

fn run_hotkey_loop() {
    let class_name: Vec<u16> = "FluentLogiGlobalHotkeyWindow\0".encode_utf16().collect();
    // SAFETY: Retrieving the current module handle and registering a private
    // window class with our `wnd_proc` is standard Win32 boilerplate.
    let hwnd = unsafe {
        let hinstance = GetModuleHandleW(null());
        let wc = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance,
            hIcon: null_mut(),
            hCursor: null_mut(),
            hbrBackground: null_mut(),
            lpszMenuName: null(),
            lpszClassName: class_name.as_ptr(),
        };
        let _ = RegisterClassW(&raw const wc);
        CreateWindowExW(
            0,
            class_name.as_ptr(),
            class_name.as_ptr(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            null_mut(),
            hinstance,
            null(),
        )
    };
    if hwnd.is_null() {
        warn!("could not create Win32 message-only window for global hotkey");
        return;
    }
    HOTKEY_HWND.store(hwnd as isize, Ordering::Release);
    register_panic_raw_input(hwnd);
    sync_registered_hotkey(hwnd);

    let mut msg = MSG {
        hwnd: null_mut(),
        message: 0,
        wParam: 0,
        lParam: 0,
        time: 0,
        pt: windows_sys::Win32::Foundation::POINT { x: 0, y: 0 },
    };
    loop {
        // SAFETY: `GetMessageW` blocks until a Win32 message arrives for this
        // thread's message-only window; returns <= 0 on WM_QUIT or error.
        let status = unsafe { GetMessageW(&raw mut msg, null_mut(), 0, 0) };
        if status <= 0 {
            break;
        }
        // SAFETY: Standard Win32 message pump for our own message-only window.
        unsafe {
            TranslateMessage(&raw const msg);
            DispatchMessageW(&raw const msg);
        }
    }
    // SAFETY: Unregister hotkey and disarm timers on thread exit;
    // harmless if neither is active.
    unsafe {
        let _ = KillTimer(hwnd, RESUME_TIMER_ID);
        let _ = KillTimer(hwnd, PANIC_TIMER_ID);
        let _ = UnregisterHotKey(hwnd, HOTKEY_ID);
        let _ = UnregisterHotKey(hwnd, ACTIONS_RING_HOTKEY_ID);
    }
    unregister_all_smart_hotkeys(hwnd);
    PANIC_CHORD_ARMED.store(false, Ordering::Release);
    HOTKEY_HWND.store(0, Ordering::Release);
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_SYNC_HOTKEY => {
            sync_registered_hotkey(hwnd);
            0
        }
        WM_TIMER if wparam == RESUME_TIMER_ID => {
            debug!("global hotkey recording suspension timed out - resuming hotkey");
            RECORDING_SUSPENDED.store(false, Ordering::Release);
            sync_registered_hotkey(hwnd);
            0
        }
        WM_TIMER if wparam == PANIC_TIMER_ID => {
            // SAFETY: `hwnd` belongs to this thread.
            unsafe {
                let _ = KillTimer(hwnd, PANIC_TIMER_ID);
            }
            PANIC_CHORD_ARMED.store(false, Ordering::Release);
            if panic_chord_currently_held()
                && let Some(tx) = TRIGGER_TX.get()
            {
                warn!(
                    "global panic chord (Left Shift + Right Shift + Esc) held for 2s - entering emergency safe mode"
                );
                let _ = tx.send(ActionRequest::PanicResetAll);
            }
            0
        }
        WM_INPUT => {
            update_panic_chord_timer(hwnd);
            // SAFETY: DefWindowProcW performs required WM_INPUT cleanup.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_HOTKEY if wparam == HOTKEY_ID as usize => {
            if let Some(tx) = TRIGGER_TX.get() {
                debug!("global smooth-scrolling hotkey pressed");
                let _ = tx.send(ActionRequest::ToggleSmoothScroll);
            }
            0
        }
        WM_HOTKEY if wparam == ACTIONS_RING_HOTKEY_ID as usize => {
            if let Some(tx) = TRIGGER_TX.get() {
                debug!("global Actions Ring hotkey pressed");
                let _ = tx.send(ActionRequest::ShowActionsRing { device_key: None });
            }
            0
        }
        WM_HOTKEY if wparam >= SMART_ACTION_HOTKEY_BASE_ID as usize => {
            if let Ok(hotkey_id) = i32::try_from(wparam)
                && let Some(action_id) = REGISTERED_SMART_HOTKEYS.get().and_then(|m| {
                    m.lock().ok().and_then(|list| {
                        list.iter()
                            .find(|(id, _)| *id == hotkey_id)
                            .map(|(_, action_id)| action_id.clone())
                    })
                })
                && let Some(tx) = TRIGGER_TX.get()
            {
                debug!(smart_action = %action_id, "global Smart Action hotkey pressed");
                let _ = tx.send(ActionRequest::RunSmartAction {
                    id: action_id,
                    device_key: None,
                });
            }
            0
        }
        // SAFETY: Forward all unhandled messages to `DefWindowProcW`.
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn register_panic_raw_input(hwnd: HWND) {
    let device = RAWINPUTDEVICE {
        usUsagePage: HID_USAGE_PAGE_GENERIC,
        usUsage: HID_USAGE_GENERIC_KEYBOARD,
        dwFlags: RIDEV_INPUTSINK,
        hwndTarget: hwnd,
    };
    // SAFETY: `device` is a valid stack-allocated `RAWINPUTDEVICE` targeting
    // our thread-owned message window. `RIDEV_INPUTSINK` is read-only and
    // asynchronous (zero `WH_KEYBOARD_LL` hook overhead).
    let ok = unsafe {
        RegisterRawInputDevices(
            &raw const device,
            1,
            u32::try_from(std::mem::size_of::<RAWINPUTDEVICE>()).unwrap_or(0),
        )
    };
    if ok != 0 {
        info!("registered zero-hook Raw Input listener for global panic chord");
    } else {
        warn!("could not register Raw Input listener for global panic chord");
    }
}

pub(crate) const fn panic_chord_matches(
    lshift_os: bool,
    rshift_os: bool,
    esc_os: bool,
    diverted_mask: u8,
) -> bool {
    let lshift = lshift_os || (diverted_mask & DIVERTED_LEFT_SHIFT_BIT) != 0;
    let rshift = rshift_os || (diverted_mask & DIVERTED_RIGHT_SHIFT_BIT) != 0;
    lshift && rshift && esc_os
}

fn panic_chord_currently_held() -> bool {
    // SAFETY: `GetAsyncKeyState` is a read-only OS keyboard state query.
    let (lshift_os, rshift_os, esc_os) = unsafe {
        (
            GetAsyncKeyState(i32::from(VK_LSHIFT)) < 0,
            GetAsyncKeyState(i32::from(VK_RSHIFT)) < 0,
            GetAsyncKeyState(i32::from(VK_ESCAPE)) < 0,
        )
    };
    panic_chord_matches(lshift_os, rshift_os, esc_os, diverted_shift_mask())
}

fn update_panic_chord_timer(hwnd: HWND) {
    let held = panic_chord_currently_held();
    let armed = PANIC_CHORD_ARMED.load(Ordering::Acquire);
    if held && !armed {
        // SAFETY: `hwnd` belongs to the calling thread.
        let timer = unsafe { SetTimer(hwnd, PANIC_TIMER_ID, PANIC_CHORD_HOLD_MS, None) };
        if timer != 0 {
            PANIC_CHORD_ARMED.store(true, Ordering::Release);
            debug!("panic chord armed (hold 2s to reset all remaps)");
        }
    } else if !held && armed {
        // SAFETY: `hwnd` belongs to the calling thread.
        unsafe {
            let _ = KillTimer(hwnd, PANIC_TIMER_ID);
        }
        PANIC_CHORD_ARMED.store(false, Ordering::Release);
    }
}

fn unregister_all_smart_hotkeys(hwnd: HWND) {
    if let Some(cell) = REGISTERED_SMART_HOTKEYS.get()
        && let Ok(mut list) = cell.lock()
    {
        for (hk_id, _) in list.drain(..) {
            // SAFETY: `hwnd` belongs to the calling hotkey thread.
            unsafe {
                let _ = UnregisterHotKey(hwnd, hk_id);
            }
        }
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "single Win32 HWND_MESSAGE registration reconciler for smooth scroll, Actions Ring, and dynamic Smart Action hotkeys"
)]
fn sync_registered_hotkey(hwnd: HWND) {
    // SAFETY: Always clear any prior registrations and failsafe resume timer
    // on `hwnd`, which belongs to this thread.
    unsafe {
        let _ = UnregisterHotKey(hwnd, HOTKEY_ID);
        let _ = UnregisterHotKey(hwnd, ACTIONS_RING_HOTKEY_ID);
        let _ = KillTimer(hwnd, RESUME_TIMER_ID);
    }
    unregister_all_smart_hotkeys(hwnd);
    if RECORDING_SUSPENDED.load(Ordering::Acquire) {
        // SAFETY: `hwnd` belongs to the calling thread; the 30s timer restores
        // global hotkey registration if the GUI exits mid-recording.
        let timer = unsafe { SetTimer(hwnd, RESUME_TIMER_ID, RECORDING_RESUME_TIMEOUT_MS, None) };
        if timer == 0 {
            warn!("could not arm failsafe resume timer for suspended global hotkey");
        } else {
            debug!("suspended global hotkeys while recording shortcut");
        }
        return;
    }

    let combo = DESIRED_HOTKEY
        .get()
        .and_then(|mutex| mutex.lock().ok().and_then(|guard| guard.clone()));
    if let Some(combo) = combo {
        if let Some((modifiers, vk)) = combo_to_win32_hotkey(&combo) {
            // SAFETY: `hwnd` belongs to the calling thread and `(modifiers, vk)` are
            // validated Win32 hotkey constants.
            let ok = unsafe { RegisterHotKey(hwnd, HOTKEY_ID, modifiers, vk) };
            if ok != 0 {
                info!(hotkey = %combo.rendered_label(), vk, "registered global smooth-scrolling hotkey");
            } else {
                warn!(
                    hotkey = %combo.rendered_label(),
                    vk,
                    "Windows refused RegisterHotKey for smooth scrolling (shortcut may already be claimed)"
                );
            }
        } else {
            warn!(hotkey = %combo.rendered_label(), "global smooth-scrolling hotkey cannot map to a Win32 virtual key");
        }
    } else {
        debug!("global smooth-scrolling hotkey cleared");
    }

    let ring_combo = DESIRED_RING_HOTKEY
        .get()
        .and_then(|mutex| mutex.lock().ok().and_then(|guard| guard.clone()));
    if let Some(ring_combo) = ring_combo {
        if let Some((modifiers, vk)) = combo_to_win32_hotkey(&ring_combo) {
            // SAFETY: `hwnd` belongs to the calling thread and `(modifiers, vk)` are
            // validated Win32 hotkey constants.
            let ok = unsafe { RegisterHotKey(hwnd, ACTIONS_RING_HOTKEY_ID, modifiers, vk) };
            if ok != 0 {
                set_ring_hotkey_conflict(None);
                info!(hotkey = %ring_combo.rendered_label(), vk, "registered global Actions Ring hotkey");
            } else {
                let label = ring_combo.rendered_label();
                warn!(
                    hotkey = %label,
                    vk,
                    "Windows refused RegisterHotKey for Actions Ring (shortcut may already be claimed)"
                );
                set_ring_hotkey_conflict(Some(format!(
                    "{label} is already claimed by Windows or another application."
                )));
            }
        } else {
            let label = ring_combo.rendered_label();
            warn!(hotkey = %label, "global Actions Ring hotkey cannot map to a Win32 virtual key");
            set_ring_hotkey_conflict(Some(format!(
                "{label} cannot be registered as a global Windows shortcut."
            )));
        }
    } else {
        set_ring_hotkey_conflict(None);
        debug!("global Actions Ring hotkey cleared");
    }

    let desired_smart = DESIRED_SMART_HOTKEYS
        .get()
        .and_then(|m| m.lock().ok().map(|g| g.clone()))
        .unwrap_or_default();
    let mut registered_list = Vec::new();
    let mut conflicts = BTreeMap::new();
    for (idx, (action_id, smart_combo)) in desired_smart.into_iter().enumerate() {
        let Ok(offset) = i32::try_from(idx) else {
            break;
        };
        let hk_id = SMART_ACTION_HOTKEY_BASE_ID.saturating_add(offset);
        let Some((modifiers, vk)) = combo_to_win32_hotkey(&smart_combo) else {
            let label = smart_combo.rendered_label();
            conflicts.insert(
                action_id,
                format!("{label} cannot be registered as a global Windows shortcut."),
            );
            continue;
        };
        // SAFETY: `hwnd` belongs to the calling thread and `(modifiers, vk)` are validated.
        let ok = unsafe { RegisterHotKey(hwnd, hk_id, modifiers, vk) };
        if ok != 0 {
            info!(
                smart_action = %action_id,
                hotkey = %smart_combo.rendered_label(),
                vk,
                "registered global Smart Action hotkey"
            );
            registered_list.push((hk_id, action_id));
        } else {
            let label = smart_combo.rendered_label();
            warn!(
                smart_action = %action_id,
                hotkey = %label,
                vk,
                "Windows refused RegisterHotKey for Smart Action"
            );
            conflicts.insert(
                action_id,
                format!("{label} is already claimed by Windows or another application."),
            );
        }
    }
    if let Ok(mut reg_guard) = REGISTERED_SMART_HOTKEYS
        .get_or_init(|| Mutex::new(Vec::new()))
        .lock()
    {
        *reg_guard = registered_list;
    }
    if let Ok(mut conf_guard) = SMART_HOTKEY_CONFLICTS
        .get_or_init(|| Mutex::new(BTreeMap::new()))
        .lock()
    {
        *conf_guard = conflicts;
    }
}

/// Translate a platform-neutral [`KeyCombo`] into Win32 `RegisterHotKey`
/// `(fsModifiers, vk)` arguments.
pub(crate) fn combo_to_win32_hotkey(combo: &KeyCombo) -> Option<(u32, u32)> {
    let mut mods = MOD_NOREPEAT;
    if combo.has_control() || combo.has_command() {
        mods |= MOD_CONTROL;
    }
    if combo.has_option() {
        mods |= MOD_ALT;
    }
    if combo.has_shift() {
        mods |= MOD_SHIFT;
    }
    if combo.has_super() {
        mods |= MOD_WIN;
    }
    let vk = combo_key_to_vk(combo)?;
    Some((mods, u32::from(vk)))
}

fn combo_key_to_vk(combo: &KeyCombo) -> Option<u16> {
    if let Some(ch) = combo
        .key()
        .layout_symbol()
        .or_else(|| combo.key().ascii_char())
        && let Some(vk) = layout_vk_for_bmp_char(ch)
    {
        return Some(vk);
    }
    hid_usage_to_win32_vk(combo.key().code())
}

fn layout_vk_for_bmp_char(ch: char) -> Option<u16> {
    let unit = u16::try_from(u32::from(ch)).ok()?;
    // SAFETY: `VkKeyScanW` is a pure read-only lookup against the active
    // thread's keyboard layout for any BMP UTF-16 code unit.
    let packed = unsafe { VkKeyScanW(unit) };
    if packed == -1 {
        return None;
    }
    let bits = packed.cast_unsigned();
    let vk = bits & 0x00ff;
    let shift_state = (bits >> 8) & 0x00ff;
    // Accept unmodified layout keys (or Shift-only when the character lives on
    // a shifted layer without requiring AltGr).
    if (shift_state == 0 || shift_state == 1) && vk != 0 {
        Some(vk)
    } else {
        None
    }
}

const fn hid_usage_to_win32_vk(usage: u8) -> Option<u16> {
    match usage {
        0x04..=0x1d => Some((b'A' + usage - 0x04) as u16),
        0x1e..=0x26 => Some((b'1' + usage - 0x1e) as u16),
        0x27 => Some(b'0' as u16),
        0x3a..=0x45 => Some(0x70 + (usage - 0x3a) as u16),
        0x68..=0x73 => Some(0x7c + (usage - 0x68) as u16),
        0x28 | 0x58 => Some(0x0d),
        0x29 => Some(0x1b),
        0x2a => Some(0x08),
        0x2b => Some(0x09),
        0x2c => Some(0x20),
        0x2d => Some(0xbd),
        0x2e | 0xe8 => Some(0xbb),
        0x2f | 0xec => Some(0xdb),
        0x30 => Some(0xdd),
        0x31 => Some(0xdc),
        0x32 | 0x38 => Some(0xbf),
        0x33 | 0xeb => Some(0xba),
        0x34 | 0xea => Some(0xde),
        0x35 | 0xe9 => Some(0xc0),
        0x36 => Some(0xbc),
        0x37 => Some(0xbe),
        0x46 => Some(0x2c),
        0x47 => Some(0x91),
        0x48 => Some(0x13),
        0x49 => Some(0x2d),
        0x4a => Some(0x24),
        0x4b => Some(0x21),
        0x4c => Some(0x2e),
        0x4d => Some(0x23),
        0x4e => Some(0x22),
        0x4f => Some(0x27),
        0x50 => Some(0x25),
        0x51 => Some(0x28),
        0x52 => Some(0x26),
        0x54 => Some(0x6f),
        0x55 => Some(0x6a),
        0x56 => Some(0x6d),
        0x57 => Some(0x6b),
        0x59..=0x61 => Some(0x61 + (usage - 0x59) as u16),
        0x62 => Some(0x60),
        0x63 => Some(0x6e),
        0x64 => Some(0xe2),
        0x65 => Some(0x5d),
        0x67 => Some(0x92),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_ctrl_alt_s_and_function_keys() {
        let chord: KeyCombo = "Ctrl+Alt+S".parse().expect("valid chord");
        let (mods, vk) = combo_to_win32_hotkey(&chord).expect("maps to Win32 hotkey");
        assert_eq!(mods, MOD_CONTROL | MOD_ALT | MOD_NOREPEAT);
        assert_eq!(vk, u32::from(b'S'));

        let f9: KeyCombo = "Ctrl+Shift+F9".parse().expect("valid chord");
        let (mods, vk) = combo_to_win32_hotkey(&f9).expect("maps to Win32 hotkey");
        assert_eq!(mods, MOD_CONTROL | MOD_SHIFT | MOD_NOREPEAT);
        assert_eq!(vk, 0x78);

        let f23: KeyCombo = "Super+Shift+F23".parse().expect("valid Copilot chord");
        let (mods, vk) = combo_to_win32_hotkey(&f23).expect("maps F23 to Win32 hotkey");
        assert_eq!(mods, MOD_WIN | MOD_SHIFT | MOD_NOREPEAT);
        assert_eq!(vk, 0x86);

        for iso_chord in ["Ctrl+Plus", "Ctrl+#", "Ctrl+<", "Ctrl+ContextMenu"] {
            let parsed: KeyCombo = iso_chord.parse().expect("valid ISO chord");
            assert!(
                combo_to_win32_hotkey(&parsed).is_some(),
                "{iso_chord} must map to a Win32 hotkey"
            );
        }
    }

    #[test]
    fn saving_a_new_hotkey_clears_recording_suspension() {
        set_recording_suspended(true);
        assert!(RECORDING_SUSPENDED.load(Ordering::Acquire));

        let chord: KeyCombo = "Ctrl+Alt+S".parse().expect("valid chord");
        set_hotkey(Some(chord));
        assert!(!RECORDING_SUSPENDED.load(Ordering::Acquire));

        set_recording_suspended(true);
        let ring_chord: KeyCombo = "Ctrl+Alt+Space".parse().expect("valid ring chord");
        set_actions_ring_hotkey(Some(ring_chord));
        assert!(!RECORDING_SUSPENDED.load(Ordering::Acquire));
    }

    #[test]
    fn panic_chord_accepts_native_or_diverted_shift_keys_with_escape() {
        assert!(panic_chord_matches(true, true, true, 0));
        assert!(!panic_chord_matches(true, false, true, 0));
        assert!(!panic_chord_matches(true, true, false, 0));
        assert!(panic_chord_matches(
            false,
            false,
            true,
            DIVERTED_LEFT_SHIFT_BIT | DIVERTED_RIGHT_SHIFT_BIT
        ));
        assert!(panic_chord_matches(
            true,
            false,
            true,
            DIVERTED_RIGHT_SHIFT_BIT
        ));
    }
}
