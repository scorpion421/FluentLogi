//! Native Windows suspend/resume, Modern Standby, and session-unlock
//! notifications for the agent core.
//!
//! Mirrors the macOS workspace-wake observer in [`crate::tray`]: volatile
//! HID++ settings (DPI, SmartShift, wheel mode, lighting) live in device RAM
//! and clear when devices power-cycle across a system sleep or Windows 11
//! Modern Standby (S0ix) transition, while the first post-wake inventory
//! snapshot can look identical to the last pre-sleep one.
//!
//! Subscribes to:
//! 1. `RegisterSuspendResumeNotification` (`DEVICE_NOTIFY_CALLBACK`) for S3
//!    suspend/resume transitions,
//! 2. `RegisterPowerSettingNotification(GUID_CONSOLE_DISPLAY_STATE)` on a
//!    hidden `HWND_MESSAGE` window for Modern Standby display-on wakes, and
//! 3. dynamic `wtsapi32.dll` `WTSRegisterSessionNotification` on the same
//!    hidden window for `WM_WTSSESSION_CHANGE` (`WTS_SESSION_UNLOCK`).

#![expect(
    unsafe_code,
    reason = "raw win32: suspend/resume, Modern Standby display power setting, and WTS session notifications"
)]

use std::ffi::c_void;
use std::ptr;
use std::sync::OnceLock;

use openlogi_agent_core::runtime::ActionRequest;
use openlogi_hid::DeviceIoSignal;
use tokio::sync::mpsc;
use tracing::{debug, info, warn};
use windows_sys::Win32::Foundation::{FreeLibrary, HMODULE, HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::{
    GetModuleHandleW, GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows_sys::Win32::System::Power::{
    DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS, POWERBROADCAST_SETTING, RegisterPowerSettingNotification,
    RegisterSuspendResumeNotification, UnregisterPowerSettingNotification,
};
use windows_sys::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DEVICE_NOTIFY_CALLBACK, DefWindowProcW, DestroyWindow, DispatchMessageW,
    EVENT_SYSTEM_DESKTOPSWITCH, GWLP_USERDATA, GetMessageW, GetWindowLongPtrW, HWND_MESSAGE, MSG,
    PBT_APMRESUMEAUTOMATIC, PBT_APMRESUMESUSPEND, PBT_APMSUSPEND, PBT_POWERSETTINGCHANGE,
    RegisterClassW, SetWindowLongPtrW, TranslateMessage, UnregisterClassW, WINEVENT_OUTOFCONTEXT,
    WM_POWERBROADCAST, WNDCLASSW,
};
use windows_sys::core::GUID;

static TRIGGER_TX: OnceLock<mpsc::UnboundedSender<ActionRequest>> = OnceLock::new();

/// Connect the agent's action-trigger channel so session-lock and UAC Secure
/// Desktop transitions immediately flush any held synthetic modifiers/buttons.
pub fn set_trigger_sender(tx: mpsc::UnboundedSender<ActionRequest>) {
    let _ = TRIGGER_TX.set(tx);
}

fn flush_held_inputs(reason: &'static str) {
    if let Some(tx) = TRIGGER_TX.get() {
        debug!(
            reason,
            "flushing held synthetic inputs on security boundary"
        );
        let _ = tx.send(ActionRequest::ReleaseAllHeldInputs);
    }
}

/// `DEVICE_NOTIFY_WINDOW_HANDLE` flag for `RegisterPowerSettingNotification`.
const DEVICE_NOTIFY_WINDOW_HANDLE: u32 = 0;
/// `GUID_CONSOLE_DISPLAY_STATE` (`6fe69556-704a-47a0-8f24-c28d936f4704`).
static GUID_CONSOLE_DISPLAY_STATE: GUID = GUID {
    data1: 0x6fe6_9556,
    data2: 0x704a,
    data3: 0x47a0,
    data4: [0x8f, 0x24, 0xc2, 0x8d, 0x93, 0x6f, 0x47, 0x04],
};
/// `WM_WTSSESSION_CHANGE` message identifier.
const WM_WTSSESSION_CHANGE: u32 = 0x02B1;
/// `WTS_CONSOLE_DISCONNECT` notification code.
const WTS_CONSOLE_DISCONNECT: usize = 0x2;
/// `WTS_SESSION_LOCK` notification code.
const WTS_SESSION_LOCK: usize = 0x7;
/// `WTS_SESSION_UNLOCK` notification code.
const WTS_SESSION_UNLOCK: usize = 0x8;
/// `NOTIFY_FOR_THIS_SESSION` flag for `WTSRegisterSessionNotification`.
const NOTIFY_FOR_THIS_SESSION: u32 = 0;
/// Display state `1` = monitor/console display turned on.
const CONSOLE_DISPLAY_ON: u32 = 1;

type WtsRegisterFn = unsafe extern "system" fn(HWND, u32) -> i32;
type WtsUnregisterFn = unsafe extern "system" fn(HWND) -> i32;

/// Register for suspend/resume, Modern Standby display wake, and session-unlock
/// notifications for the process lifetime; updates the process-wide device-I/O
/// gate. Failure is logged, never fatal - the clock-gap heuristic still covers
/// long sleeps.
pub fn register(signal: DeviceIoSignal) {
    register_suspend_resume(signal.clone());
    spawn_power_and_session_listener(signal);
}

fn register_suspend_resume(signal: DeviceIoSignal) {
    // Retained for the process lifetime on successful registration: the
    // callback may notify the signal until process exit.
    let context = Box::into_raw(Box::new(signal));
    // Likewise, with `DEVICE_NOTIFY_CALLBACK` the recipient *is* this
    // parameter block, so a successful subscription may hold its pointer for
    // the whole lifetime - a stack-local here would dangle once this returns.
    let params = Box::into_raw(Box::new(DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS {
        Callback: Some(on_power_event),
        Context: context.cast::<c_void>(),
    }));
    // SAFETY: `params` and the `DeviceIoSignal` behind its context remain valid
    // for the call, and the callback matches
    // `PDEVICE_NOTIFY_CALLBACK_ROUTINE`. A successful subscription keeps both
    // allocations for the process lifetime below.
    let handle = unsafe {
        RegisterSuspendResumeNotification(params.cast::<c_void>(), DEVICE_NOTIFY_CALLBACK)
    };
    if handle == 0 {
        // SAFETY: registration failed, so Windows retained neither pointer and
        // cannot invoke the callback with `context` after this call.
        unsafe {
            drop(Box::from_raw(params));
            drop(Box::from_raw(context));
        }
        warn!("suspend/resume registration failed - only the clock-gap heuristic detects wakes");
    } else {
        info!("suspend/resume notifications registered");
    }
}

fn spawn_power_and_session_listener(signal: DeviceIoSignal) {
    if let Err(error) = std::thread::Builder::new()
        .name("fluentlogi-power-session".into())
        .spawn(move || run_power_and_session_loop(signal))
    {
        warn!(%error, "could not spawn Modern Standby / session-unlock listener thread");
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn run_power_and_session_loop(signal: DeviceIoSignal) {
    let class_name = wide("FluentLogiPowerSessionWatcher");
    // SAFETY: Win32 hidden `HWND_MESSAGE` window creation, power/session
    // registration, message pump, and teardown all live on this dedicated
    // listener thread.
    unsafe {
        let hinstance = GetModuleHandleW(ptr::null());
        let wc = WNDCLASSW {
            lpfnWndProc: Some(power_session_wnd_proc),
            hInstance: hinstance,
            lpszClassName: class_name.as_ptr(),
            ..std::mem::zeroed()
        };
        let atom = RegisterClassW(&raw const wc);
        let hwnd = CreateWindowExW(
            0,
            class_name.as_ptr(),
            class_name.as_ptr(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            ptr::null_mut(),
            hinstance,
            ptr::null(),
        );
        if hwnd.is_null() {
            if atom != 0 {
                let _ = UnregisterClassW(class_name.as_ptr(), hinstance);
            }
            warn!("could not create hidden power/session message window");
            return;
        }
        let signal_ptr = Box::into_raw(Box::new(signal));
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, signal_ptr as isize);

        let power_handle = RegisterPowerSettingNotification(
            hwnd.cast::<c_void>(),
            &raw const GUID_CONSOLE_DISPLAY_STATE,
            DEVICE_NOTIFY_WINDOW_HANDLE,
        );
        if power_handle == 0 {
            warn!("RegisterPowerSettingNotification(GUID_CONSOLE_DISPLAY_STATE) failed");
        } else {
            info!("Modern Standby console display-state notifications registered");
        }

        let wts_session = register_wts_session_notification(hwnd);
        let desktop_hook = SetWinEventHook(
            EVENT_SYSTEM_DESKTOPSWITCH,
            EVENT_SYSTEM_DESKTOPSWITCH,
            ptr::null_mut(),
            Some(on_desktop_switch),
            0,
            0,
            WINEVENT_OUTOFCONTEXT,
        );
        if desktop_hook.is_null() {
            warn!("SetWinEventHook(EVENT_SYSTEM_DESKTOPSWITCH) failed");
        } else {
            info!("desktop-switch / UAC held-input flush hook registered");
        }

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&raw mut msg, ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&raw const msg);
            DispatchMessageW(&raw const msg);
        }

        if !desktop_hook.is_null() {
            let _ = UnhookWinEvent(desktop_hook);
        }
        if let Some((wts_module, maybe_unregister)) = wts_session {
            if let Some(unregister) = maybe_unregister {
                let _ = unregister(hwnd);
            }
            let _ = FreeLibrary(wts_module);
        }
        if power_handle != 0 {
            let _ = UnregisterPowerSettingNotification(power_handle);
        }
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        DestroyWindow(hwnd);
        if atom != 0 {
            let _ = UnregisterClassW(class_name.as_ptr(), hinstance);
        }
        drop(Box::from_raw(signal_ptr));
    }
}

unsafe fn register_wts_session_notification(
    hwnd: HWND,
) -> Option<(HMODULE, Option<WtsUnregisterFn>)> {
    let dll_name = wide("wtsapi32.dll");
    // SAFETY: `wtsapi32.dll` is loaded strictly from System32; symbol names are
    // NUL-terminated ASCII strings matching the Win32 ABI.
    unsafe {
        let module = LoadLibraryExW(
            dll_name.as_ptr(),
            ptr::null_mut(),
            LOAD_LIBRARY_SEARCH_SYSTEM32,
        );
        if module.is_null() {
            debug!("wtsapi32.dll unavailable - session unlock listener skipped");
            return None;
        }
        let reg_proc = GetProcAddress(module, c"WTSRegisterSessionNotification".as_ptr().cast());
        let unreg_proc =
            GetProcAddress(module, c"WTSUnRegisterSessionNotification".as_ptr().cast());
        let Some(reg_fn) = reg_proc else {
            let _ = FreeLibrary(module);
            return None;
        };
        let register_fn: WtsRegisterFn = std::mem::transmute(reg_fn);
        if register_fn(hwnd, NOTIFY_FOR_THIS_SESSION) == 0 {
            warn!("WTSRegisterSessionNotification failed");
            let _ = FreeLibrary(module);
            return None;
        }
        info!("WTS session-unlock notifications registered");
        let unregister = unreg_proc.map(|proc| std::mem::transmute::<_, WtsUnregisterFn>(proc));
        Some((module, unregister))
    }
}

fn is_display_on_setting(guid: &GUID, data: &[u8]) -> bool {
    if guid.data1 != GUID_CONSOLE_DISPLAY_STATE.data1
        || guid.data2 != GUID_CONSOLE_DISPLAY_STATE.data2
        || guid.data3 != GUID_CONSOLE_DISPLAY_STATE.data3
        || guid.data4 != GUID_CONSOLE_DISPLAY_STATE.data4
    {
        return false;
    }
    let Some(bytes) = data.get(..4) else {
        return false;
    };
    let state = u32::from_ne_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    state == CONSOLE_DISPLAY_ON
}

const fn is_session_unlock_event(wparam: WPARAM) -> bool {
    wparam == WTS_SESSION_UNLOCK
}

const fn is_session_lock_or_disconnect(wparam: WPARAM) -> bool {
    matches!(wparam, WTS_SESSION_LOCK | WTS_CONSOLE_DISCONNECT)
}

unsafe extern "system" fn on_desktop_switch(
    _hook: HWINEVENTHOOK,
    _event: u32,
    _hwnd: HWND,
    _id_object: i32,
    _id_child: i32,
    _event_thread: u32,
    _event_time: u32,
) {
    flush_held_inputs("desktop switch or UAC Secure Desktop");
}

unsafe extern "system" fn power_session_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: `GWLP_USERDATA` holds the leaked `DeviceIoSignal` pointer set by
    // `run_power_and_session_loop` before any notification arrives, and cleared
    // before the window is destroyed.
    let signal_ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const DeviceIoSignal };
    if !signal_ptr.is_null() {
        // SAFETY: checked non-null above; `signal_ptr` stays valid for the
        // lifetime of the hidden window.
        let signal = unsafe { &*signal_ptr };
        if msg == WM_POWERBROADCAST
            && wparam == usize::try_from(PBT_POWERSETTINGCHANGE).unwrap_or(usize::MAX)
            && lparam != 0
        {
            // SAFETY: for `PBT_POWERSETTINGCHANGE`, `lparam` points to a valid
            // `POWERBROADCAST_SETTING` with `DataLength` bytes following `Data`.
            let setting = unsafe { &*(lparam as *const POWERBROADCAST_SETTING) };
            let data_len = usize::try_from(setting.DataLength).unwrap_or(0);
            // SAFETY: Win32 guarantees `DataLength` bytes follow
            // `POWERBROADCAST_SETTING::Data`.
            let data = unsafe { std::slice::from_raw_parts(setting.Data.as_ptr(), data_len) };
            if is_display_on_setting(&setting.PowerSetting, data) {
                debug!("Modern Standby console display turned on - signalling resume");
                let _ = signal.resume();
            }
        } else if msg == WM_WTSSESSION_CHANGE && is_session_unlock_event(wparam) {
            debug!("Windows session unlocked - signalling resume");
            let _ = signal.resume();
        } else if msg == WM_WTSSESSION_CHANGE && is_session_lock_or_disconnect(wparam) {
            flush_held_inputs("Windows session lock or console disconnect");
        }
    }
    // SAFETY: standard Win32 default message processing.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// Whether a `PBT_*` power event means the system just resumed.
/// `PBT_APMRESUMEAUTOMATIC` fires on every wake, `PBT_APMRESUMESUSPEND`
/// additionally once user input confirms it - both can arrive for one wake,
/// and the latest-state device-I/O channel coalesces them.
fn is_resume_event(event: u32) -> bool {
    matches!(event, PBT_APMRESUMEAUTOMATIC | PBT_APMRESUMESUSPEND)
}

/// Invoked by the system on an arbitrary thread; only updates the non-blocking
/// latest-state device-I/O channel.
unsafe extern "system" fn on_power_event(
    context: *const c_void,
    event: u32,
    _setting: *const c_void,
) -> u32 {
    if context.is_null() {
        return 0;
    }
    if is_resume_event(event) {
        // SAFETY: `context` is the `DeviceIoSignal` this module leaked at
        // registration, alive for the process lifetime.
        let signal = unsafe { &*context.cast::<DeviceIoSignal>() };
        let _ = signal.resume();
    } else if event == PBT_APMSUSPEND {
        // SAFETY: `context` is the `DeviceIoSignal` this module leaked at
        // registration, alive for the process lifetime.
        let signal = unsafe { &*context.cast::<DeviceIoSignal>() };
        let _ = signal.suspend();
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use openlogi_hid::device_io_channel;

    #[test]
    fn suspend_and_resume_events_update_the_device_io_gate() {
        let (signal, gate) = device_io_channel();
        let context = (&raw const signal).cast::<c_void>();
        // SAFETY: `context` points at the signal above, live for this test;
        // the callback executes synchronously.
        unsafe { on_power_event(context, PBT_APMSUSPEND, ptr::null()) };
        assert!(!gate.allows_io());

        // SAFETY: `context` points at the signal above, live for this test;
        // the callback executes synchronously.
        unsafe { on_power_event(context, PBT_APMRESUMEAUTOMATIC, ptr::null()) };
        assert!(gate.allows_io());
        assert!(is_resume_event(PBT_APMRESUMESUSPEND));
    }

    #[test]
    fn modern_standby_display_on_and_session_unlock_classifiers() {
        assert!(is_display_on_setting(
            &GUID_CONSOLE_DISPLAY_STATE,
            &1_u32.to_ne_bytes()
        ));
        assert!(!is_display_on_setting(
            &GUID_CONSOLE_DISPLAY_STATE,
            &0_u32.to_ne_bytes()
        ));
        assert!(!is_display_on_setting(
            &GUID_CONSOLE_DISPLAY_STATE,
            &2_u32.to_ne_bytes()
        ));
        assert!(is_session_unlock_event(WTS_SESSION_UNLOCK));
        assert!(!is_session_unlock_event(0x7));
    }
}
