//! Windows helpers for synthesising OS-level input events via `SendInput`.
#![expect(
    unsafe_code,
    reason = "SendInput and the low-level keyboard hook are the Win32 APIs for synthetic input and for watching it"
)]

use std::ffi::c_void;
use std::mem::size_of;
use std::os::windows::process::CommandExt;
use std::sync::{LazyLock, Mutex, OnceLock};

use windows_sys::Win32::Foundation::{CloseHandle, FreeLibrary, HANDLE, HWND, LUID, POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY, MONITORINFO,
    MonitorFromPoint,
};
use windows_sys::Win32::Security::{
    AdjustTokenPrivileges, LUID_AND_ATTRIBUTES, LookupPrivilegeValueW, SE_PRIVILEGE_ENABLED,
    TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES, TOKEN_QUERY,
};
use windows_sys::Win32::System::Com::{CoInitializeEx, CoUninitialize};
use windows_sys::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows_sys::Win32::System::Shutdown::{
    EWX_LOGOFF, EWX_POWEROFF, EWX_SHUTDOWN, ExitWindowsEx, LockWorkStation,
};
use windows_sys::Win32::System::StationsAndDesktops::{CloseDesktop, OpenInputDesktop};
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, GetCurrentProcess, OpenProcess, OpenProcessToken,
    PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE, KEYEVENTF_UNICODE,
    MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN,
    MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP,
    MOUSEEVENTF_WHEEL, MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, MOUSEINPUT, SendInput,
};
use windows_sys::Win32::UI::Input::Pointer::{
    InitializeTouchInjection, InjectTouchInput, POINTER_FLAG_DOWN, POINTER_FLAG_INCONTACT,
    POINTER_FLAG_INRANGE, POINTER_FLAG_UP, POINTER_FLAG_UPDATE, POINTER_TOUCH_INFO,
    TOUCH_FEEDBACK_NONE,
};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GA_ROOT, GetAncestor, GetClassNameW, GetCursorPos, GetForegroundWindow,
    GetShellWindow, GetWindowThreadProcessId, HWND_BROADCAST, IsIconic, IsWindowVisible, PT_TOUCH,
    PostMessageW, SC_MAXIMIZE, SC_MINIMIZE, SW_RESTORE, SW_SHOWNORMAL, SetForegroundWindow,
    ShowWindow, WM_APPCOMMAND, WM_CLOSE, WM_SYSCOMMAND, XBUTTON1, XBUTTON2,
};

use openlogi_core::binding::{
    Action, BareModifiers, Effect, KeyCombo, KeyboardUsage, MediaKey, ModifiedClick, Modifiers,
    MouseButton, NativeAction, Shortcut,
};
use openlogi_core::config::{SequenceModifier, WindowManagementOp};
use openlogi_core::scroll::ScrollDelta;

use super::{HeldKey, HeldOutput, KeyPhase, ScrollQuantizer};

mod keyboard_layout;

use keyboard_layout::ForegroundLayout;

const WHEEL_DELTA: i32 = 120;
const WHEEL_DELTA_F64: f64 = 120.0;

static SCROLL_QUANTIZER: LazyLock<Mutex<ScrollQuantizer>> =
    LazyLock::new(|| Mutex::new(ScrollQuantizer::default()));

const VK_D: u16 = 0x44;
const VK_E: u16 = 0x45;
const VK_H: u16 = 0x48;
const VK_I: u16 = 0x49;
const VK_L: u16 = 0x4C;
const VK_M: u16 = 0x4D;
const VK_N: u16 = 0x4E;
const VK_S: u16 = 0x53;
const VK_TAB: u16 = 0x09;
const VK_RETURN: u16 = 0x0D;
const VK_SPACE: u16 = 0x20;
const VK_LEFT: u16 = 0x25;
const VK_UP: u16 = 0x26;
const VK_RIGHT: u16 = 0x27;
const VK_DOWN: u16 = 0x28;
const VK_SHIFT: u16 = 0x10;
const VK_CONTROL: u16 = 0x11;
const VK_MENU: u16 = 0x12;
const VK_LWIN: u16 = 0x5B;
const VK_RWIN: u16 = 0x5C;
const VK_APPS: u16 = 0x5D;
const VK_SNAPSHOT: u16 = 0x2C;
const VK_F4: u16 = 0x73;
const VK_BROWSER_BACK: u16 = 0xA6;
const VK_BROWSER_FORWARD: u16 = 0xA7;
const VK_VOLUME_MUTE: u16 = 0xAD;
const VK_VOLUME_DOWN: u16 = 0xAE;
const VK_VOLUME_UP: u16 = 0xAF;
const VK_MEDIA_NEXT_TRACK: u16 = 0xB0;
const VK_MEDIA_PREV_TRACK: u16 = 0xB1;
const VK_MEDIA_STOP: u16 = 0xB2;
const VK_MEDIA_PLAY_PAUSE: u16 = 0xB3;
const VK_LAUNCH_MAIL: u16 = 0xB4;
const VK_LAUNCH_MEDIA_SELECT: u16 = 0xB5;
const VK_LAUNCH_APP2: u16 = 0xB7;
const VK_OEM_PERIOD: u16 = 0xBE;
const VK_OEM_NEC_EQUAL: u16 = 0x92;

/// The rest of the extended keys this backend can produce, from
/// WinUser.h. The file codes virtual keys as plain numbers, like the
/// `VK_*` constants above.
const VK_PRIOR: u16 = 0x21;
const VK_NEXT: u16 = 0x22;
const VK_END: u16 = 0x23;
const VK_HOME: u16 = 0x24;
const VK_INSERT: u16 = 0x2D;
const VK_DELETE: u16 = 0x2E;
const VK_DIVIDE: u16 = 0x6F;

/// One key as [`key_input`] posts it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Key {
    vk: u16,
    /// The hardware scan code a physical press of the key carries, or 0 to
    /// post the virtual key alone.
    scan: u16,
    /// The E0 prefix belongs to the physical key, not just its virtual key:
    /// both Enter keys use VK_RETURN and scan code 1C.
    extended: bool,
}

impl Key {
    /// A virtual key posted alone, with scan code 0.
    ///
    /// Only for a key [`posts_virtual_key_alone`] names, which
    /// [`Self::for_vk`] builds this way. It is never right for an extended
    /// key, which needs both a scan code and its E0 prefix.
    fn plain(vk: u16) -> Self {
        debug_assert!(
            !is_extended_key(vk),
            "an extended key needs its scan code: build it with Key::for_vk or Key::for_usage"
        );
        Self {
            vk,
            scan: 0,
            extended: false,
        }
    }

    /// The key for `usage` under `layout`, plus any extra modifiers (`Shift`,
    /// `Ctrl`, `Alt`) required by the active foreground layout to produce a
    /// symbol character (for example `AltGr+8` / `AltGr+9` for `[` / `]` on
    /// German QWERTZ), or `None` when the usage has no Windows virtual key.
    ///
    /// Preserve keypad Enter's E0 prefix before the usage is lost: its
    /// virtual key and scan code alone identify the main Return key.
    fn for_usage_with_modifiers(
        usage: KeyboardUsage,
        layout: ForegroundLayout,
    ) -> Option<(Self, Vec<u16>)> {
        if let Some(symbol) = usage.layout_symbol()
            && let Some((vk, shift_state)) = layout.resolve_symbol(symbol)
        {
            let mut extra = Vec::with_capacity(3);
            if (shift_state & 2) != 0 {
                extra.push(VK_CONTROL);
            }
            if (shift_state & 1) != 0 {
                extra.push(VK_SHIFT);
            }
            if (shift_state & 4) != 0 {
                extra.push(VK_MENU);
            }
            return Some((Self::for_vk(vk, layout), extra));
        }
        let vk = super::hid_usage_to_windows(usage.code())?;
        let mut key = Self::for_vk(vk, layout);
        key.extended |= usage.code() == 0x58;
        Some((key, Vec::new()))
    }

    /// The key for `usage` under `layout`, or `None` when the usage has no
    /// Windows virtual key.
    fn for_usage(usage: KeyboardUsage, layout: ForegroundLayout) -> Option<Self> {
        Self::for_usage_with_modifiers(usage, layout).map(|(key, _)| key)
    }

    /// The key for the virtual key `vk` under `layout`.
    ///
    /// The key carries the scan code of the key `layout` produces `vk` with,
    /// as a physical press does (with fixed Set-1 hardware overrides for
    /// `VK_SNAPSHOT` and extended consumer/media keys), unless
    /// [`posts_virtual_key_alone`] names it.
    fn for_vk(vk: u16, layout: ForegroundLayout) -> Self {
        if posts_virtual_key_alone(vk) {
            return Self::plain(vk);
        }
        Self {
            vk,
            scan: hardware_scan_code(vk, layout),
            extended: is_extended_key(vk),
        }
    }
}

fn non_zero_or(value: u16, fallback: u16) -> u16 {
    if value != 0 { value } else { fallback }
}

/// Hardware Set-1 scan code for `vk` under `layout`.
///
/// `MapVirtualKeyExW` returns legacy SysRq `0x54` for `VK_SNAPSHOT`, whereas a
/// physical USB/PS2 Print Screen key always transmits `E0 37` (`0x37` with
/// `KEYEVENTF_EXTENDEDKEY`). Extended browser, media, and calculator keys use
/// the layout's answer with a Set-1 fallback in case a custom layout omits one.
fn hardware_scan_code(vk: u16, layout: ForegroundLayout) -> u16 {
    match vk {
        VK_SNAPSHOT => 0x37,
        VK_RWIN => non_zero_or(layout.scan_code(vk), 0x5C),
        VK_APPS => non_zero_or(layout.scan_code(vk), 0x5D),
        VK_BROWSER_BACK => non_zero_or(layout.scan_code(vk), 0x6A),
        VK_BROWSER_FORWARD => non_zero_or(layout.scan_code(vk), 0x69),
        VK_VOLUME_MUTE => non_zero_or(layout.scan_code(vk), 0x20),
        VK_VOLUME_DOWN => non_zero_or(layout.scan_code(vk), 0x2E),
        VK_VOLUME_UP => non_zero_or(layout.scan_code(vk), 0x30),
        VK_MEDIA_NEXT_TRACK => non_zero_or(layout.scan_code(vk), 0x19),
        VK_MEDIA_PREV_TRACK => non_zero_or(layout.scan_code(vk), 0x10),
        VK_MEDIA_PLAY_PAUSE => non_zero_or(layout.scan_code(vk), 0x22),
        VK_LAUNCH_APP2 => non_zero_or(layout.scan_code(vk), 0x21),
        _ => layout.scan_code(vk),
    }
}

/// Whether `vk` needs the extended-key flag and a scan code.
///
/// Covers the dedicated arrow and editing clusters, keypad Divide, left
/// Windows, Print Screen (`E0 37`), and the `E0`-prefixed browser, media, and
/// calculator keys so low-level hooks, Windows 11 shell handlers, and
/// DirectInput/RawInput fullscreen games see authentic hardware scan codes.
fn is_extended_key(vk: u16) -> bool {
    matches!(
        vk,
        VK_LEFT
            | VK_UP
            | VK_RIGHT
            | VK_DOWN
            | VK_HOME
            | VK_END
            | VK_PRIOR
            | VK_NEXT
            | VK_INSERT
            | VK_DELETE
            | VK_LWIN
            | VK_RWIN
            | VK_APPS
            | VK_DIVIDE
            | VK_SNAPSHOT
            | VK_BROWSER_BACK
            | VK_BROWSER_FORWARD
            | VK_VOLUME_MUTE
            | VK_VOLUME_DOWN
            | VK_VOLUME_UP
            | VK_MEDIA_NEXT_TRACK
            | VK_MEDIA_PREV_TRACK
            | VK_MEDIA_PLAY_PAUSE
            | VK_LAUNCH_APP2
    )
}

/// Whether `vk` is posted as its virtual key alone, with scan code 0.
///
/// Only `VK_OEM_NEC_EQUAL` (`0x92`, keypad `=`) has no standard PC Set-1 scan
/// code on Windows (`MapVirtualKeyExW` returns 0).
fn posts_virtual_key_alone(vk: u16) -> bool {
    matches!(vk, VK_OEM_NEC_EQUAL)
}

/// Windows implementation: classify `action` into an [`Effect`] and
/// synthesise events via `SendInput`. macOS window-manager actions map to
/// their Windows equivalents; `CustomShortcut` maps macOS `kVK_*` codes to
/// Windows virtual-key codes (Cmd -> Ctrl).
pub(super) fn execute(action: &Action) {
    match action.effect() {
        Effect::None => {}
        Effect::Click(button) => post_click(button),
        Effect::MultiClick { button, count } => post_multi_click(button, count),
        Effect::ModifiedClick(spec) => post_modified_click(spec),
        Effect::Shortcut(shortcut) => press_shortcut(shortcut),
        Effect::Key(combo) | Effect::HeldKey(combo) => press_combo(combo),
        Effect::Scroll { dx, dy } => dispatch_scroll(dx, dy),
        Effect::Media(key) => dispatch_media(key),
        Effect::Native(native) => dispatch_native(native),
        Effect::Script(script) => super::dispatch_script(script),
        Effect::Text(text) => type_text(text),
        Effect::AgentSide => {
            tracing::debug!(
                action = action.label(),
                "device action handled by hook/HID layer"
            );
        }
    }
}

/// The Windows chord for a named [`Shortcut`], or the raw virtual key to
/// post with no modifier when Windows has no chord-shaped representation
/// for it at all.
///
/// `BrowserBack`/`BrowserForward` are Windows' one exception: they fire a
/// dedicated virtual key (`VK_BROWSER_BACK`/`_FORWARD`) with no modifier,
/// which isn't a USB HID keyboard usage and so has no [`KeyCombo`]
/// representation - unlike on macOS/Linux, where the same shortcuts are
/// ordinary modifier+key chords. [`press_shortcut`] posts the `Err` case
/// directly instead of routing it through [`press_combo`].
fn combo(shortcut: Shortcut) -> Result<KeyCombo, u16> {
    let text = match shortcut {
        Shortcut::BrowserBack => return Err(VK_BROWSER_BACK),
        Shortcut::BrowserForward => return Err(VK_BROWSER_FORWARD),
        Shortcut::Copy => "Ctrl+C",
        Shortcut::Paste => "Ctrl+V",
        Shortcut::Cut => "Ctrl+X",
        Shortcut::Undo => "Ctrl+Z",
        // Ctrl+Y, not Ctrl+Shift+Z: matches the dominant Windows convention
        // (Office, most Win32/UWP apps) rather than the macOS Cmd+Shift+Z one.
        Shortcut::Redo => "Ctrl+Y",
        Shortcut::SelectAll => "Ctrl+A",
        Shortcut::Find => "Ctrl+F",
        Shortcut::Save => "Ctrl+S",
        Shortcut::NewTab => "Ctrl+T",
        Shortcut::CloseTab => "Ctrl+W",
        Shortcut::ReopenTab => "Ctrl+Shift+T",
        Shortcut::NextTab => "Ctrl+Tab",
        Shortcut::PrevTab => "Ctrl+Shift+Tab",
        Shortcut::ReloadPage => "Ctrl+R",
        Shortcut::ZoomIn => "Ctrl+=",
        Shortcut::ZoomOut => "Ctrl+-",
        Shortcut::ZoomReset => "Ctrl+0",
        Shortcut::BrushSizeUp => "]",
        Shortcut::BrushSizeDown => "[",
    };
    Ok(super::parse_shortcut(text))
}

/// Build `SendInput` events for `Ctrl + MouseWheel(wheel_delta)` (`+120` for
/// zoom-in, `-120` for zoom-out), matching Logi Options+ `system_playstate::play_win`
/// so zooming works universally across browsers, IDEs, Notepad, Microsoft Office,
/// PDF viewers, Photos, and File Explorer without layout-specific key conflicts.
fn ctrl_wheel_inputs(
    wheel_delta: i32,
    layout: ForegroundLayout,
    down: &ModifiersDown,
) -> Vec<INPUT> {
    if down.contains(VK_CONTROL) {
        return vec![mouse_input(MOUSEEVENTF_WHEEL, wheel_delta)];
    }
    let ctrl = Key::for_vk(VK_CONTROL, layout);
    vec![
        key_input(ctrl, false),
        mouse_input(MOUSEEVENTF_WHEEL, wheel_delta),
        key_input(ctrl, true),
    ]
}

fn post_ctrl_wheel(wheel_delta: i32) {
    let layout = ForegroundLayout::current();
    super::with_held_output(|held| {
        let down = ModifiersDown::current(held);
        send_inputs(&ctrl_wheel_inputs(wheel_delta, layout, &down));
    });
}

fn press_shortcut(shortcut: Shortcut) {
    match shortcut {
        Shortcut::ZoomIn => {
            post_ctrl_wheel(WHEEL_DELTA);
            return;
        }
        Shortcut::ZoomOut => {
            post_ctrl_wheel(-WHEEL_DELTA);
            return;
        }
        _ => {}
    }
    match combo(shortcut) {
        Ok(combo) => press_combo(&combo),
        Err(vk) => post_vk(vk, &[]),
    }
}

/// Dispatch a window-manager or power [`NativeAction`].
fn dispatch_native(native: NativeAction) {
    match native {
        NativeAction::MissionControl | NativeAction::AppExpose => post_vk(VK_TAB, &[VK_LWIN]),
        NativeAction::PreviousDesktop => post_vk(VK_LEFT, &[VK_LWIN, VK_CONTROL]),
        NativeAction::NextDesktop => post_vk(VK_RIGHT, &[VK_LWIN, VK_CONTROL]),
        NativeAction::ShowDesktop => post_vk(VK_D, &[VK_LWIN]),
        NativeAction::LaunchpadShow => post_vk(VK_LWIN, &[]),
        NativeAction::LockScreen => lock_screen(),
        // Windows 11 (`twinui.pcshell.dll` `LowLatencyAction`) ignores user-mode
        // `LLKHF_INJECTED` `VK_SNAPSHOT` for `PrintScreenKeyForSnippingEnabled`.
        // Follow Logi Options+ (`card_global_presets_win_screen_snip`): trigger
        // `Win+Shift+S` whenever Windows Print Screen snipping is active, and
        // emit `E0 37` `VK_SNAPSHOT` only when the user disabled OS snipping in
        // favor of a third-party Print Screen hook.
        NativeAction::Screenshot => dispatch_screenshot(),
        // Win+Shift+S opens the snip overlay directly for region selection.
        NativeAction::CaptureRegion => post_vk(VK_S, &[VK_LWIN, VK_SHIFT]),
        NativeAction::Sleep => sleep_system(),
        NativeAction::BrightnessUp => adjust_display_brightness(10),
        NativeAction::BrightnessDown => adjust_display_brightness(-10),
        NativeAction::CloseWindow => post_vk(VK_F4, &[VK_MENU]),
        NativeAction::MaximizeWindow => maximize_foreground_window(),
        NativeAction::MinimizeWindow => minimize_foreground_window(),
        NativeAction::SnapWindowLeft => post_vk(VK_LEFT, &[VK_LWIN]),
        NativeAction::SnapWindowRight => post_vk(VK_RIGHT, &[VK_LWIN]),
        NativeAction::MoveWindowNextMonitor => post_vk(VK_RIGHT, &[VK_LWIN, VK_SHIFT]),
        NativeAction::SwitchApplications => open_window_switcher(),
        NativeAction::EmojiPicker => post_vk(VK_OEM_PERIOD, &[VK_LWIN]),
        NativeAction::VoiceTyping => post_vk(VK_H, &[VK_LWIN]),
        NativeAction::NotificationCenter => post_vk(VK_N, &[VK_LWIN]),
        NativeAction::WindowsSearch => post_vk(VK_S, &[VK_LWIN]),
        NativeAction::SwitchInputLanguage => post_vk(VK_SPACE, &[VK_LWIN]),
        NativeAction::OpenCalculator => post_vk(VK_LAUNCH_APP2, &[]),
        NativeAction::OpenFileExplorer => post_vk(VK_E, &[VK_LWIN]),
        NativeAction::OpenWindowsSettings => post_vk(VK_I, &[VK_LWIN]),
        NativeAction::OpenDefaultMail => post_vk(VK_LAUNCH_MAIL, &[]),
        NativeAction::OpenMediaPlayer => post_vk(VK_LAUNCH_MEDIA_SELECT, &[]),
        NativeAction::MinimizeAllWindows => post_vk(VK_M, &[VK_LWIN]),
        NativeAction::SignOut => sign_out_system(),
        NativeAction::Hibernate => hibernate_system(),
        NativeAction::ShutDown => shut_down_system(),
    }
}

fn dispatch_screenshot() {
    if print_screen_opens_snipping_tool() {
        post_vk(VK_S, &[VK_LWIN, VK_SHIFT]);
    } else {
        post_vk(VK_SNAPSHOT, &[]);
    }
}

/// Whether `HKCU\Control Panel\Keyboard\PrintScreenKeyForSnippingEnabled` is
/// active (non-zero, or absent on Windows 11 where Snipping Tool is the OS default).
fn print_screen_opens_snipping_tool() -> bool {
    const SUBKEY: &[u16] = &[
        b'C' as u16,
        b'o' as u16,
        b'n' as u16,
        b't' as u16,
        b'r' as u16,
        b'o' as u16,
        b'l' as u16,
        b' ' as u16,
        b'P' as u16,
        b'a' as u16,
        b'n' as u16,
        b'e' as u16,
        b'l' as u16,
        b'\\' as u16,
        b'K' as u16,
        b'e' as u16,
        b'y' as u16,
        b'b' as u16,
        b'o' as u16,
        b'a' as u16,
        b'r' as u16,
        b'd' as u16,
        0,
    ];
    const VALUE: &[u16] = &[
        b'P' as u16,
        b'r' as u16,
        b'i' as u16,
        b'n' as u16,
        b't' as u16,
        b'S' as u16,
        b'c' as u16,
        b'r' as u16,
        b'e' as u16,
        b'e' as u16,
        b'n' as u16,
        b'K' as u16,
        b'e' as u16,
        b'y' as u16,
        b'F' as u16,
        b'o' as u16,
        b'r' as u16,
        b'S' as u16,
        b'n' as u16,
        b'i' as u16,
        b'p' as u16,
        b'p' as u16,
        b'i' as u16,
        b'n' as u16,
        b'g' as u16,
        b'E' as u16,
        b'n' as u16,
        b'a' as u16,
        b'b' as u16,
        b'l' as u16,
        b'e' as u16,
        b'd' as u16,
        0,
    ];
    let mut data: u32 = 1;
    let mut size = u32::try_from(size_of::<u32>()).unwrap_or(4);
    // SAFETY: `SUBKEY` and `VALUE` are null-terminated UTF-16 constants and
    // `data`/`size` point to writable stack storage for a `REG_DWORD`.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            SUBKEY.as_ptr(),
            VALUE.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            (&raw mut data).cast(),
            &raw mut size,
        )
    };
    status != 0 || data != 0
}

fn is_shell_desktop_or_tray_class(class_name: &str) -> bool {
    matches!(
        class_name,
        "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
    )
}

/// Post `WM_SYSCOMMAND` (`SC_MINIMIZE` / `SC_MAXIMIZE`) directly to the root
/// top-level foreground window as Logi Options+ `system_playstate::play_win`
/// does, so minimizing a maximized window completes in one press instead of
/// `Win+Down` only restoring it first.
fn post_foreground_syscommand(command: u32) -> bool {
    // SAFETY: `GetForegroundWindow` takes no arguments and returns null when no window has focus.
    let foreground = unsafe { GetForegroundWindow() };
    if foreground.is_null() {
        return false;
    }
    // SAFETY: `GetAncestor` accepts any HWND and returns its root top-level window or null.
    let root = unsafe { GetAncestor(foreground, GA_ROOT) };
    let target: HWND = if root.is_null() { foreground } else { root };
    let mut buf = [0_u16; 64];
    // SAFETY: `buf` provides 64 writable UTF-16 units for the window class name.
    let len = unsafe { GetClassNameW(target, buf.as_mut_ptr(), 64) };
    if len > 0
        && let Ok(count) = usize::try_from(len)
        && count <= buf.len()
    {
        let class_name = String::from_utf16_lossy(&buf[..count]);
        if is_shell_desktop_or_tray_class(&class_name) {
            return false;
        }
    }
    let wparam = usize::try_from(command).unwrap_or(0);
    // SAFETY: `PostMessageW` queues `WM_SYSCOMMAND` asynchronously without stalling the hook.
    (unsafe { PostMessageW(target, WM_SYSCOMMAND, wparam, 0) }) != 0
}

fn maximize_foreground_window() {
    if !post_foreground_syscommand(SC_MAXIMIZE) {
        post_vk(VK_UP, &[VK_LWIN]);
    }
}

fn minimize_foreground_window() {
    if !post_foreground_syscommand(SC_MINIMIZE) {
        post_vk(VK_DOWN, &[VK_LWIN]);
    }
}

/// Lock the active interactive session directly via `user32!LockWorkStation`
/// because the Windows kernel blocks synthetic `Win+L` events from `SendInput`.
fn lock_screen() {
    // SAFETY: `LockWorkStation` takes no arguments and requests an immediate
    // workstation lock for the calling interactive session.
    if unsafe { LockWorkStation() } == 0 {
        tracing::warn!("LockWorkStation returned 0 - falling back to Win+L");
        post_vk(VK_L, &[VK_LWIN]);
    }
}

/// Open the persistent Windows 11 application switcher via the native
/// `Window Switcher` shell object (`shell:::{3080F90E-D7AD-11D9-BD98-0000947B0257}`),
/// bypassing `win32k`'s `uiAccess` restriction on synthetic `Ctrl+Alt+Tab`.
fn open_window_switcher() {
    std::thread::spawn(|| {
        const COINIT_APARTMENTTHREADED_FLAG: u32 = 0x2;
        const TARGET: &[u16] = &[
            b's' as u16,
            b'h' as u16,
            b'e' as u16,
            b'l' as u16,
            b'l' as u16,
            b':' as u16,
            b':' as u16,
            b':' as u16,
            b'{' as u16,
            b'3' as u16,
            b'0' as u16,
            b'8' as u16,
            b'0' as u16,
            b'F' as u16,
            b'9' as u16,
            b'0' as u16,
            b'E' as u16,
            b'-' as u16,
            b'D' as u16,
            b'7' as u16,
            b'A' as u16,
            b'D' as u16,
            b'-' as u16,
            b'1' as u16,
            b'1' as u16,
            b'D' as u16,
            b'9' as u16,
            b'-' as u16,
            b'B' as u16,
            b'D' as u16,
            b'9' as u16,
            b'8' as u16,
            b'-' as u16,
            b'0' as u16,
            b'0' as u16,
            b'0' as u16,
            b'0' as u16,
            b'9' as u16,
            b'4' as u16,
            b'7' as u16,
            b'B' as u16,
            b'0' as u16,
            b'2' as u16,
            b'5' as u16,
            b'7' as u16,
            b'}' as u16,
            0,
        ];
        // SAFETY: initializes STA COM on this dedicated worker thread for
        // `shell32.dll`'s `ThreadingModel = Apartment` WindowSwitcher verb.
        let hr = unsafe { CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED_FLAG) };
        // SAFETY: `TARGET` is a valid null-terminated UTF-16 shell CLSID string.
        let result = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                std::ptr::null(),
                TARGET.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            )
        };
        if hr >= 0 {
            // SAFETY: balances the successful `CoInitializeEx` on this thread.
            unsafe {
                CoUninitialize();
            }
        }
        if result.addr() <= 32 {
            let explorer = std::env::var_os("SystemRoot").map_or_else(
                || std::ffi::OsString::from("explorer.exe"),
                |root| {
                    std::path::PathBuf::from(root)
                        .join("explorer.exe")
                        .into_os_string()
                },
            );
            let mut cmd = std::process::Command::new(explorer);
            cmd.arg("shell:::{3080F90E-D7AD-11D9-BD98-0000947B0257}")
                .creation_flags(CREATE_NO_WINDOW);
            let _ = super::finish(&mut cmd);
        }
    });
}

/// Enable `SeShutdownPrivilege` on the calling process token before invoking
/// `SetSuspendState`, matching Logi Options+ (`system_playstate` `0x13B7E20`)
/// because Windows leaves `SE_SHUTDOWN_NAME` disabled by default.
fn enable_shutdown_privilege() {
    const SE_SHUTDOWN: &[u16] = &[
        b'S' as u16,
        b'e' as u16,
        b'S' as u16,
        b'h' as u16,
        b'u' as u16,
        b't' as u16,
        b'd' as u16,
        b'o' as u16,
        b'w' as u16,
        b'n' as u16,
        b'P' as u16,
        b'r' as u16,
        b'i' as u16,
        b'v' as u16,
        b'i' as u16,
        b'l' as u16,
        b'e' as u16,
        b'g' as u16,
        b'e' as u16,
        0,
    ];
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: `GetCurrentProcess` returns a pseudo-handle and `token` is writable stack memory.
    let opened = unsafe {
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
            &raw mut token,
        )
    };
    if opened == 0 || token.is_null() {
        return;
    }
    let mut luid = LUID {
        LowPart: 0,
        HighPart: 0,
    };
    // SAFETY: `SE_SHUTDOWN` is a null-terminated UTF-16 privilege name and `luid` is writable.
    if unsafe { LookupPrivilegeValueW(std::ptr::null(), SE_SHUTDOWN.as_ptr(), &raw mut luid) } != 0
    {
        let privileges = TOKEN_PRIVILEGES {
            PrivilegeCount: 1,
            Privileges: [LUID_AND_ATTRIBUTES {
                Luid: luid,
                Attributes: SE_PRIVILEGE_ENABLED,
            }],
        };
        // SAFETY: `token` is a live handle with `TOKEN_ADJUST_PRIVILEGES` and `privileges` is initialized.
        let _ = unsafe {
            AdjustTokenPrivileges(
                token,
                0,
                &raw const privileges,
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
    }
    // SAFETY: `token` was opened by `OpenProcessToken` above and is closed once here.
    let _ = unsafe { CloseHandle(token) };
}

/// Suspend (`hibernate = false`) or hibernate (`hibernate = true`) the system
/// via `powrprof.dll`'s `SetSuspendState(hibernate, 0, 0)` resolved dynamically
/// from `System32`.
fn suspend_system(hibernate: bool) {
    std::thread::spawn(move || {
        const POWRPROF: &[u16] = &[
            b'p' as u16,
            b'o' as u16,
            b'w' as u16,
            b'r' as u16,
            b'p' as u16,
            b'r' as u16,
            b'o' as u16,
            b'f' as u16,
            b'.' as u16,
            b'd' as u16,
            b'l' as u16,
            b'l' as u16,
            0,
        ];
        enable_shutdown_privilege();
        // SAFETY: POWRPROF is a valid null-terminated UTF-16 DLL basename loaded strictly from System32.
        let module = unsafe {
            LoadLibraryExW(
                POWRPROF.as_ptr(),
                std::ptr::null_mut(),
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
        };
        if module.is_null() {
            tracing::warn!(hibernate, "could not load powrprof.dll for SetSuspendState");
            return;
        }
        // SAFETY: module is a live HMODULE and c"SetSuspendState" is null-terminated ASCII.
        let proc = unsafe { GetProcAddress(module, c"SetSuspendState".as_ptr().cast()) };
        if let Some(proc) = proc {
            // SAFETY: SetSuspendState has signature BOOLEAN (BOOLEAN, BOOLEAN, BOOLEAN) under stdcall/"system".
            let set_suspend_state: unsafe extern "system" fn(u8, u8, u8) -> u8 =
                unsafe { std::mem::transmute(proc) };
            // SAFETY: (hibernate, 0, 0) requests standard standby sleep or hibernation without forcing or disabling wake events.
            let _ = unsafe { set_suspend_state(u8::from(hibernate), 0, 0) };
        } else {
            tracing::warn!("SetSuspendState not found in powrprof.dll");
        }
        // SAFETY: module was returned by LoadLibraryExW above and is freed once here.
        unsafe {
            FreeLibrary(module);
        }
    });
}

fn sleep_system() {
    suspend_system(false);
}

fn hibernate_system() {
    suspend_system(true);
}

fn sign_out_system() {
    std::thread::spawn(|| {
        // SAFETY: ExitWindowsEx(EWX_LOGOFF, 0) requests a normal interactive session sign-out.
        if unsafe { ExitWindowsEx(EWX_LOGOFF, 0) } == 0 {
            tracing::warn!("ExitWindowsEx(EWX_LOGOFF) failed");
        }
    });
}

fn shut_down_system() {
    std::thread::spawn(|| {
        enable_shutdown_privilege();
        // SAFETY: ExitWindowsEx(EWX_SHUTDOWN | EWX_POWEROFF, 0) initiates a clean OS shutdown after enabling SE_SHUTDOWN_NAME.
        if unsafe { ExitWindowsEx(EWX_SHUTDOWN | EWX_POWEROFF, 0) } == 0 {
            tracing::warn!("ExitWindowsEx(EWX_SHUTDOWN | EWX_POWEROFF) failed");
        }
    });
}

#[repr(C)]
#[derive(Clone, Copy)]
struct PhysicalMonitor {
    handle: *mut c_void,
    description: [u16; 128],
}

type Dxva2GetCountFn = unsafe extern "system" fn(*mut c_void, *mut u32) -> i32;
type Dxva2GetMonitorsFn = unsafe extern "system" fn(*mut c_void, u32, *mut PhysicalMonitor) -> i32;
type Dxva2GetBrightFn = unsafe extern "system" fn(*mut c_void, *mut u32, *mut u32, *mut u32) -> i32;
type Dxva2SetBrightFn = unsafe extern "system" fn(*mut c_void, u32) -> i32;
type Dxva2DestroyFn = unsafe extern "system" fn(u32, *const PhysicalMonitor) -> i32;

#[derive(Clone, Copy)]
struct Dxva2Procs {
    get_count: Dxva2GetCountFn,
    get_monitors: Dxva2GetMonitorsFn,
    get_bright: Dxva2GetBrightFn,
    set_bright: Dxva2SetBrightFn,
    destroy: Dxva2DestroyFn,
}

static PENDING_BRIGHTNESS_DELTA: std::sync::atomic::AtomicI32 =
    std::sync::atomic::AtomicI32::new(0);
static BRIGHTNESS_WORKER: std::sync::OnceLock<std::sync::mpsc::SyncSender<()>> =
    std::sync::OnceLock::new();
static DXVA2_PROCS: std::sync::OnceLock<Option<Dxva2Procs>> = std::sync::OnceLock::new();

fn load_dxva2_procs() -> Option<Dxva2Procs> {
    type RawProc = unsafe extern "system" fn() -> isize;
    const DXVA2: &[u16] = &[
        b'd' as u16,
        b'x' as u16,
        b'v' as u16,
        b'a' as u16,
        b'2' as u16,
        b'.' as u16,
        b'd' as u16,
        b'l' as u16,
        b'l' as u16,
        0,
    ];
    // SAFETY: DXVA2 is a valid null-terminated UTF-16 DLL name loaded strictly from System32
    // and intentionally kept resident for the process lifetime so concurrent FreeLibrary calls
    // can never race in-flight DDC/CI monitor operations.
    let module = unsafe {
        LoadLibraryExW(
            DXVA2.as_ptr(),
            std::ptr::null_mut(),
            LOAD_LIBRARY_SEARCH_SYSTEM32,
        )
    };
    if module.is_null() {
        return None;
    }

    // SAFETY: module is a live HMODULE and each symbol name is a null-terminated C string.
    let procs = unsafe {
        (
            GetProcAddress(
                module,
                c"GetNumberOfPhysicalMonitorsFromHMONITOR".as_ptr().cast(),
            ),
            GetProcAddress(module, c"GetPhysicalMonitorsFromHMONITOR".as_ptr().cast()),
            GetProcAddress(module, c"GetMonitorBrightness".as_ptr().cast()),
            GetProcAddress(module, c"SetMonitorBrightness".as_ptr().cast()),
            GetProcAddress(module, c"DestroyPhysicalMonitors".as_ptr().cast()),
        )
    };
    let (Some(get_count), Some(get_monitors), Some(get_bright), Some(set_bright), Some(destroy)) =
        procs
    else {
        return None;
    };
    // SAFETY: function signatures match Win32 PhysicalMonitorEnumerationAPI.h and HighLevelMonitorConfigurationAPI.h.
    Some(unsafe {
        Dxva2Procs {
            get_count: std::mem::transmute::<RawProc, Dxva2GetCountFn>(get_count),
            get_monitors: std::mem::transmute::<RawProc, Dxva2GetMonitorsFn>(get_monitors),
            get_bright: std::mem::transmute::<RawProc, Dxva2GetBrightFn>(get_bright),
            set_bright: std::mem::transmute::<RawProc, Dxva2SetBrightFn>(set_bright),
            destroy: std::mem::transmute::<RawProc, Dxva2DestroyFn>(destroy),
        }
    })
}

/// Coalesce `delta` into `pending`, clamping the accumulated percentage step to `-100..=100`.
const fn coalesce_brightness_delta(pending: i32, delta: i32) -> i32 {
    let sum = pending.saturating_add(delta);
    if sum < -100 {
        -100
    } else if sum > 100 {
        100
    } else {
        sum
    }
}

/// Adjust display brightness by `delta_percent` (for example `+10` or `-10`)
/// via a single coalescing background worker so high-frequency wheel scrubbing
/// never spawns concurrent `dxva2.dll` DDC/CI or WMI child-process storms.
fn adjust_display_brightness(delta_percent: i32) {
    use std::sync::atomic::Ordering;

    if delta_percent == 0 {
        return;
    }
    let _ = PENDING_BRIGHTNESS_DELTA.try_update(Ordering::AcqRel, Ordering::Acquire, |cur| {
        Some(coalesce_brightness_delta(cur, delta_percent))
    });
    let wake = BRIGHTNESS_WORKER.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::sync_channel::<()>(1);
        let _ = std::thread::Builder::new()
            .name("openlogi-brightness".into())
            .spawn(move || {
                while rx.recv().is_ok() {
                    loop {
                        let delta = PENDING_BRIGHTNESS_DELTA.swap(0, Ordering::AcqRel);
                        if delta == 0 {
                            break;
                        }
                        if !try_adjust_dxva2_brightness(delta) {
                            adjust_wmi_brightness_fallback(delta);
                        }
                    }
                }
            });
        tx
    });
    let _ = wake.try_send(());
}

fn try_adjust_dxva2_brightness(delta_percent: i32) -> bool {
    let Some(api) = DXVA2_PROCS.get_or_init(load_dxva2_procs).as_ref() else {
        return false;
    };
    let mut cursor = POINT { x: 0, y: 0 };
    // SAFETY: cursor points to valid writable stack memory.
    let _ = unsafe { GetCursorPos(&raw mut cursor) };
    // SAFETY: MonitorFromPoint accepts any screen POINT and falls back to primary monitor.
    let hmonitor = unsafe { MonitorFromPoint(cursor, MONITOR_DEFAULTTOPRIMARY) };
    if hmonitor.is_null() {
        return false;
    }

    let mut adjusted = false;
    let mut count: u32 = 0;
    // SAFETY: hmonitor is valid and count is writable.
    if unsafe { (api.get_count)(hmonitor, &raw mut count) } != 0 && count > 0 && count <= 16 {
        let mut monitors = vec![
            PhysicalMonitor {
                handle: std::ptr::null_mut(),
                description: [0; 128],
            };
            count as usize
        ];
        // SAFETY: monitors has capacity `count` matching get_count.
        if unsafe { (api.get_monitors)(hmonitor, count, monitors.as_mut_ptr()) } != 0 {
            for monitor in &monitors {
                if monitor.handle.is_null() {
                    continue;
                }
                let (mut min, mut cur, mut max) = (0_u32, 0_u32, 0_u32);
                // SAFETY: monitor.handle was populated by GetPhysicalMonitorsFromHMONITOR.
                if unsafe {
                    (api.get_bright)(monitor.handle, &raw mut min, &raw mut cur, &raw mut max)
                } != 0
                    && max > min
                {
                    let span = i64::from(max - min);
                    let delta = (span * i64::from(delta_percent)) / 100;
                    let step = if delta == 0 {
                        i64::from(delta_percent.signum())
                    } else {
                        delta
                    };
                    let target = (i64::from(cur) + step).clamp(i64::from(min), i64::from(max));
                    if let Ok(target_u32) = u32::try_from(target) {
                        // SAFETY: target_u32 is clamped to [min, max] reported by GetMonitorBrightness.
                        if unsafe { (api.set_bright)(monitor.handle, target_u32) } != 0 {
                            adjusted = true;
                        }
                    }
                }
            }
            // SAFETY: releases all physical monitor handles returned by get_monitors on this serialized worker.
            let _ = unsafe { (api.destroy)(count, monitors.as_ptr()) };
        }
    }
    adjusted
}

fn adjust_wmi_brightness_fallback(delta_percent: i32) {
    static WMI_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = WMI_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let script = format!(
        "$b = Get-CimInstance -Namespace root/WMI -ClassName WmiMonitorBrightness -ErrorAction SilentlyContinue | Select-Object -First 1; \
         if ($null -ne $b) {{ \
             $t = [Math]::Max(0, [Math]::Min(100, [int]$b.CurrentBrightness + ({delta_percent}))); \
             $m = Get-CimInstance -Namespace root/WMI -ClassName WmiMonitorBrightnessMethods -ErrorAction SilentlyContinue | Select-Object -First 1; \
             if ($null -ne $m) {{ Invoke-CimMethod -InputObject $m -MethodName WmiSetBrightness -Arguments @{{ Timeout = [uint32]1; Brightness = [byte]$t }} | Out-Null }} \
         }}"
    );
    let ps_exe = std::env::var_os("SystemRoot").map_or_else(
        || std::ffi::OsString::from("powershell.exe"),
        |root| {
            std::path::PathBuf::from(root)
                .join(r"System32\WindowsPowerShell\v1.0\powershell.exe")
                .into_os_string()
        },
    );
    let mut command = std::process::Command::new(ps_exe);
    command
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .creation_flags(CREATE_NO_WINDOW);
    let _ = super::finish(&mut command);
}

const APPCOMMAND_MEDIA_FAST_FORWARD: u16 = 49;
const APPCOMMAND_MEDIA_REWIND: u16 = 50;
const PAN_2D_WHEEL_SCALE: i32 = 4;

fn appcommand_lparam(cmd: u16) -> isize {
    isize::try_from(u32::from(cmd) << 16).unwrap_or(0)
}

fn post_media_appcommand(cmd: u16) {
    let lparam = appcommand_lparam(cmd);
    // SAFETY: `GetForegroundWindow` and `GetShellWindow` take no parameters and return HWNDs or null.
    let target = unsafe {
        let fg = GetForegroundWindow();
        if fg.is_null() {
            let shell = GetShellWindow();
            if shell.is_null() {
                HWND_BROADCAST
            } else {
                shell
            }
        } else {
            fg
        }
    };
    let wparam = if target == HWND_BROADCAST {
        0
    } else {
        target.addr()
    };
    // SAFETY: `PostMessageW` queues `WM_APPCOMMAND` asynchronously to `target` or `HWND_BROADCAST`.
    let posted = unsafe { PostMessageW(target, WM_APPCOMMAND, wparam, lparam) };
    if posted == 0 && target != HWND_BROADCAST {
        // SAFETY: fallback broadcast when a transient or elevated foreground HWND rejects `PostMessageW`.
        let _ = unsafe { PostMessageW(HWND_BROADCAST, WM_APPCOMMAND, 0, lparam) };
    }
}

fn dispatch_media(key: MediaKey) {
    match key {
        MediaKey::PlayPause => post_vk(VK_MEDIA_PLAY_PAUSE, &[]),
        MediaKey::Stop => post_vk(VK_MEDIA_STOP, &[]),
        MediaKey::NextTrack => post_vk(VK_MEDIA_NEXT_TRACK, &[]),
        MediaKey::PrevTrack => post_vk(VK_MEDIA_PREV_TRACK, &[]),
        MediaKey::FastForward => post_media_appcommand(APPCOMMAND_MEDIA_FAST_FORWARD),
        MediaKey::Rewind => post_media_appcommand(APPCOMMAND_MEDIA_REWIND),
        MediaKey::VolumeUp => post_vk(VK_VOLUME_UP, &[]),
        MediaKey::VolumeDown => post_vk(VK_VOLUME_DOWN, &[]),
        MediaKey::Mute => post_vk(VK_VOLUME_MUTE, &[]),
    }
}

/// Type arbitrary Unicode text via `SendInput` (`KEYEVENTF_UNICODE`), mapping
/// `\r\n` and `\n` to `VK_RETURN` and `\t` to `VK_TAB`.
pub(super) fn type_text(text: &str) {
    if text.is_empty() {
        return;
    }
    let layout = ForegroundLayout::current();
    let inputs = unicode_text_inputs(text, layout);
    send_input_chunks(&inputs);
}

const UNICODE_SENDINPUT_CHUNK: usize = 64;

fn send_input_chunks(inputs: &[INPUT]) {
    let mut start = 0;
    while start < inputs.len() {
        let mut end = (start + UNICODE_SENDINPUT_CHUNK).min(inputs.len());
        // Keep UTF-16 surrogate pairs (4 INPUTs: high down/up + low down/up)
        // in the same SendInput batch when a high surrogate falls at end - 2.
        if end < inputs.len() && end >= start + 4 {
            // SAFETY: unicode_text_inputs initializes every element as INPUT_KEYBOARD.
            let prev_down = unsafe { inputs[end - 2].Anonymous.ki };
            if (prev_down.dwFlags & KEYEVENTF_UNICODE) != 0
                && (0xD800..=0xDBFF).contains(&prev_down.wScan)
            {
                end -= 2;
            }
        }
        send_inputs(&inputs[start..end]);
        start = end;
    }
}

fn unicode_unit_input(unit: u16, key_up: bool) -> INPUT {
    let mut flags = KEYEVENTF_UNICODE;
    if key_up {
        flags |= KEYEVENTF_KEYUP;
    }
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: 0,
                wScan: unit,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn unicode_text_inputs(text: &str, layout: ForegroundLayout) -> Vec<INPUT> {
    let mut units = text.encode_utf16().peekable();
    let mut inputs = Vec::with_capacity(text.len() * 2);
    let enter = Key::for_vk(VK_RETURN, layout);
    let tab = Key::for_vk(VK_TAB, layout);

    while let Some(unit) = units.next() {
        if unit == u16::from(b'\r') {
            if units.peek() == Some(&u16::from(b'\n')) {
                let _ = units.next();
            }
            inputs.push(key_input(enter, false));
            inputs.push(key_input(enter, true));
        } else if unit == u16::from(b'\n') {
            inputs.push(key_input(enter, false));
            inputs.push(key_input(enter, true));
        } else if unit == u16::from(b'\t') {
            inputs.push(key_input(tab, false));
            inputs.push(key_input(tab, true));
        } else {
            inputs.push(unicode_unit_input(unit, false));
            inputs.push(unicode_unit_input(unit, true));
        }
    }
    inputs
}

pub(super) fn run_apple_script(_src: &str) {
    tracing::warn!("RunAppleScript is only supported on macOS");
}

pub(super) fn run_shell_command(cmd: &str) {
    super::run_to_end(shell_command(cmd), "shell command");
}

fn shell_command(cmd: &str) -> std::process::Command {
    let mut command = std::process::Command::new("cmd");
    // `args` would escape each `"` as `\"`, which `cmd.exe` does not understand:
    // a quoted command silently does nothing and still exits 0. `cmd.exe` strips
    // only the outer quotes added here and runs the rest as written, unless the
    // whole command is one executable name, like an unquoted path with spaces:
    // it keeps them then, which is why this can't use `/S`.
    command.raw_arg(format!("/C \"{cmd}\""));
    // Without this flag `cmd.exe` allocates and briefly flashes a visible
    // console window, since the agent itself is a console-less GUI/background
    // process and the child would otherwise get one of its own.
    command.creation_flags(CREATE_NO_WINDOW);
    command
}

/// The `SendInput` down flag, up flag, and `mouseData` for `button`.
fn mouse_button_flags(button: MouseButton) -> (u32, u32, i32) {
    match button {
        MouseButton::Left => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, 0),
        MouseButton::Right => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, 0),
        MouseButton::Middle => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, 0),
        // Extra buttons share the X flag pair; mouseData carries which one.
        MouseButton::Back => (MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, i32::from(XBUTTON1)),
        MouseButton::Forward => (MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, i32::from(XBUTTON2)),
    }
}

pub(super) fn click_button(button: MouseButton) {
    post_click(button);
}

fn post_click(button: MouseButton) {
    super::click_mouse(button);
}

fn multi_click_inputs(button: MouseButton, count: u8) -> Vec<INPUT> {
    let (down, up, data) = mouse_button_flags(button);
    let mut inputs = Vec::with_capacity(usize::from(count) * 2);
    for _ in 0..count {
        inputs.push(mouse_input(down, data));
        inputs.push(mouse_input(up, data));
    }
    inputs
}

fn post_multi_click(button: MouseButton, count: u8) {
    if count == 0 {
        return;
    }
    let inputs = multi_click_inputs(button, count);
    let _ = super::with_mouse_owners(|owners| {
        if owners.click(button).is_some() {
            send_inputs(&inputs);
        }
        ((), Vec::new())
    });
}

fn bare_modifiers_vks(modifiers: BareModifiers) -> Vec<u16> {
    let bits = modifiers.modifiers();
    let mut out = Vec::with_capacity(4);
    if bits.contains(Modifiers::COMMAND) || bits.contains(Modifiers::CONTROL) {
        out.push(VK_CONTROL);
    }
    if bits.contains(Modifiers::SHIFT) {
        out.push(VK_SHIFT);
    }
    if bits.contains(Modifiers::OPTION) {
        out.push(VK_MENU);
    }
    if bits.contains(Modifiers::SUPER) {
        out.push(VK_LWIN);
    }
    out
}

const MODIFIED_MULTI_CLICK_GAP: std::time::Duration = std::time::Duration::from_millis(12);

fn modified_click_inputs(
    spec: ModifiedClick,
    layout: ForegroundLayout,
    down: &ModifiersDown,
) -> Vec<INPUT> {
    let mod_keys: Vec<Key> = bare_modifiers_vks(spec.modifiers)
        .into_iter()
        .filter(|&vk| !down.contains(vk))
        .map(|vk| Key::for_vk(vk, layout))
        .collect();
    let taps = usize::from(spec.count.taps().max(1));
    let (btn_down, btn_up, data) = mouse_button_flags(spec.button);
    let mut inputs = Vec::with_capacity(mod_keys.len() * 2 + taps * 2);
    inputs.extend(mod_keys.iter().map(|&m| key_input(m, false)));
    for _ in 0..taps {
        inputs.push(mouse_input(btn_down, data));
        inputs.push(mouse_input(btn_up, data));
    }
    inputs.extend(mod_keys.iter().rev().map(|&m| key_input(m, true)));
    inputs
}

fn post_modified_click(spec: ModifiedClick) {
    let layout = ForegroundLayout::current();
    let taps = spec.count.taps().max(1);
    super::with_held_output(|held| {
        let down = ModifiersDown::current(held);
        if taps == 1 {
            let inputs = modified_click_inputs(spec, layout, &down);
            let _ = super::with_mouse_owners(|owners| {
                if owners.click(spec.button).is_some() {
                    send_inputs(&inputs);
                }
                ((), Vec::new())
            });
            return;
        }
        let mod_keys: Vec<Key> = bare_modifiers_vks(spec.modifiers)
            .into_iter()
            .filter(|&vk| !down.contains(vk))
            .map(|vk| Key::for_vk(vk, layout))
            .collect();
        let (btn_down, btn_up, data) = mouse_button_flags(spec.button);
        let allowed =
            super::with_mouse_owners(|owners| (owners.click(spec.button).is_some(), Vec::new()));
        if allowed != Some(true) {
            return;
        }
        let mod_downs: Vec<INPUT> = mod_keys.iter().map(|&m| key_input(m, false)).collect();
        if !mod_downs.is_empty() {
            send_inputs(&mod_downs);
        }
        let click_pair = [mouse_input(btn_down, data), mouse_input(btn_up, data)];
        for idx in 0..taps {
            if idx > 0 {
                std::thread::sleep(MODIFIED_MULTI_CLICK_GAP);
            }
            send_inputs(&click_pair);
        }
        let mod_ups: Vec<INPUT> = mod_keys.iter().rev().map(|&m| key_input(m, true)).collect();
        if !mod_ups.is_empty() {
            send_inputs(&mod_ups);
        }
    });
}

/// Post one isolated edge of `button`, for a held mouse button.
pub(super) fn post_mouse_edge(button: MouseButton, phase: KeyPhase) {
    let (down, up, data) = mouse_button_flags(button);
    let flags = match phase {
        KeyPhase::Down => down,
        KeyPhase::Up => up,
    };
    send_inputs(&[mouse_input(flags, data)]);
}

/// Post the bare virtual key `vk` with `modifiers` held around it.
fn post_vk(vk: u16, modifiers: &[u16]) {
    let layout = ForegroundLayout::current();
    let key = Key::for_vk(vk, layout);
    super::with_held_output(|held| {
        let down = ModifiersDown::current(held);
        send_inputs(&chord_inputs(key, modifiers, layout, &down));
    });
}

/// The key events that tap `key` with `modifiers` held around it, leaving out
/// the ones already `down`.
///
/// The modifiers go through [`Key::for_vk`] like the key does, so each one
/// carries its scan code too (see [`posts_virtual_key_alone`]).
fn chord_inputs(
    key: Key,
    modifiers: &[u16],
    layout: ForegroundLayout,
    down: &ModifiersDown,
) -> Vec<INPUT> {
    let modifiers: Vec<Key> = modifiers
        .iter()
        .filter(|&&vk| !down.contains(vk))
        .map(|&vk| Key::for_vk(vk, layout))
        .collect();
    let mut inputs = Vec::with_capacity(modifiers.len() * 2 + 2);
    inputs.extend(modifiers.iter().map(|&modifier| key_input(modifier, false)));
    inputs.push(key_input(key, false));
    inputs.push(key_input(key, true));
    inputs.extend(
        modifiers
            .iter()
            .rev()
            .map(|&modifier| key_input(modifier, true)),
    );
    inputs
}

/// The chord modifiers already down when a chord is tapped or a hold starts.
///
/// A tapped chord leaves these out of both of its edges. Its up edge would
/// otherwise release a modifier the user still holds on the keyboard, or one
/// a held chord keeps down, and later input would arrive without it (#2413).
/// The key between the edges still arrives with the modifier down.
/// A held chord does the same through [`held_modifiers_down`] (#2417).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct ModifiersDown(Vec<u16>);

impl ModifiersDown {
    /// The chord modifiers down right now, from the system's async key state.
    ///
    /// That state follows every keyboard and every injected edge, wherever
    /// the focus is. The high-order bit of `GetKeyState` would not do: it
    /// follows the calling thread's input queue, and the thread that taps a
    /// chord owns no window.
    ///
    /// It takes the held-chord owners, so only a caller under the lock that
    /// orders held-chord edges can read it. Send the chord under that same
    /// lock: a held chord that ended between the read and the send would
    /// leave its modifier out of the chord and up on the system.
    fn current(_held: &HeldOutput) -> Self {
        Self(
            [VK_CONTROL, VK_SHIFT, VK_MENU, VK_LWIN]
                .into_iter()
                .filter(|&vk| modifier_down(vk))
                .collect(),
        )
    }

    fn contains(&self, vk: u16) -> bool {
        self.0.contains(&vk)
    }

    /// These modifiers as the keys a held chord owns.
    fn held_keys(&self) -> Vec<HeldKey> {
        [
            HeldKey::Control,
            HeldKey::Shift,
            HeldKey::Alt,
            HeldKey::Super,
        ]
        .into_iter()
        .filter(|&key| modifier_vk(key).is_some_and(|vk| self.contains(vk)))
        .collect()
    }
}

/// The held-chord modifiers down right now, as [`ModifiersDown::current`]
/// reads them. A hold that takes one of them posts neither of its edges.
pub(super) fn held_modifiers_down(held: &HeldOutput) -> Vec<HeldKey> {
    ModifiersDown::current(held).held_keys()
}

/// Whether the chord modifier `vk` is down. `VK_CONTROL`, `VK_SHIFT` and
/// `VK_MENU` answer for either key of the pair. The Windows key has no such
/// code, and a chord posts the left one, but either key makes the chord a
/// Windows-key shortcut.
fn modifier_down(vk: u16) -> bool {
    if vk == VK_LWIN {
        return async_key_down(VK_LWIN) || async_key_down(VK_RWIN);
    }
    async_key_down(vk)
}

fn async_key_down(vk: u16) -> bool {
    // SAFETY: `GetAsyncKeyState` takes a virtual-key code by value and has no
    // other precondition.
    (unsafe { GetAsyncKeyState(i32::from(vk)) }) < 0
}

/// Synthesise one scroll tick in direction `(dx, dy)`. Unit direction
/// (-1/0/1) scaled by `WHEEL_DELTA`, the fixed magnitude the four
/// `Scroll*`/`HorizontalScroll*` actions have always used.
fn dispatch_scroll(dx: i8, dy: i8) {
    let mut inputs = Vec::with_capacity(2);
    if dy != 0 {
        inputs.push(mouse_input(MOUSEEVENTF_WHEEL, i32::from(dy) * WHEEL_DELTA));
    }
    if dx != 0 {
        inputs.push(mouse_input(MOUSEEVENTF_HWHEEL, i32::from(dx) * WHEEL_DELTA));
    }
    if !inputs.is_empty() {
        send_inputs(&inputs);
    }
}

pub(super) fn reset_scroll_quantizer() {
    let Ok(mut quantizer) = SCROLL_QUANTIZER.lock() else {
        tracing::warn!("Windows scroll quantizer mutex poisoned");
        return;
    };
    *quantizer = ScrollQuantizer::default();
}

pub(super) fn post_wheel_delta(dx: i32, dy: i32) {
    let mut inputs = Vec::with_capacity(2);
    if dy != 0 {
        inputs.push(mouse_input(MOUSEEVENTF_WHEEL, dy));
    }
    if dx != 0 {
        inputs.push(mouse_input(MOUSEEVENTF_HWHEEL, dx));
    }
    if !inputs.is_empty() {
        send_inputs(&inputs);
    }
}

pub(super) fn post_scroll(delta: ScrollDelta) {
    let ScrollDelta::WheelTicks { .. } = delta else {
        tracing::debug!("pixel scroll output is unsupported on Windows");
        return;
    };
    let Ok(mut quantizer) = SCROLL_QUANTIZER.lock() else {
        tracing::warn!("Windows scroll quantizer mutex poisoned");
        return;
    };
    let delta = quantizer.quantize(delta, WHEEL_DELTA_F64);
    drop(quantizer);

    let mut inputs = Vec::with_capacity(2);
    if delta.y != 0 {
        inputs.push(mouse_input(MOUSEEVENTF_WHEEL, delta.y));
    }
    if delta.x != 0 {
        inputs.push(mouse_input(MOUSEEVENTF_HWHEEL, delta.x));
    }
    if !inputs.is_empty() {
        send_inputs(&inputs);
    }
}

pub(super) fn press_combo(combo: &KeyCombo) {
    let layout = ForegroundLayout::current();
    let sent = super::with_held_output(|held| {
        let inputs = combo_inputs(combo, layout, &ModifiersDown::current(held))?;
        send_inputs(&inputs);
        Some(())
    });
    if sent.is_none() {
        tracing::warn!(
            usage = combo.key().code(),
            chord = %combo.rendered_label(),
            "CustomShortcut key has no Windows mapping yet; press ignored"
        );
    }
}

/// The key events that tap `combo` under `layout`, leaving out the modifiers
/// already `down`, or `None` when its key has no Windows virtual key.
fn combo_inputs(
    combo: &KeyCombo,
    layout: ForegroundLayout,
    down: &ModifiersDown,
) -> Option<Vec<INPUT>> {
    let (key, extra_modifiers) = Key::for_usage_with_modifiers(combo.key(), layout)?;
    let mut modifiers = combo_modifiers(combo);
    for vk in extra_modifiers {
        if !modifiers.contains(&vk) {
            modifiers.push(vk);
        }
    }
    Some(chord_inputs(key, &modifiers, layout, down))
}

fn combo_modifiers(combo: &KeyCombo) -> Vec<u16> {
    let mut modifiers = Vec::new();
    if combo.has_command() {
        modifiers.push(VK_CONTROL);
    }
    if combo.has_shift() {
        modifiers.push(VK_SHIFT);
    }
    if combo.has_control() && !modifiers.contains(&VK_CONTROL) {
        modifiers.push(VK_CONTROL);
    }
    if combo.has_option() {
        modifiers.push(VK_MENU);
    }
    if combo.has_super() {
        modifiers.push(VK_LWIN);
    }
    modifiers
}

/// Emit one edge for the physical keys whose ownership changed.
pub(super) fn hold_keys(keys: &[HeldKey], phase: KeyPhase) {
    let layout = ForegroundLayout::current();
    let keys: Vec<_> = keys
        .iter()
        .filter_map(|key| held_key(*key, layout))
        .collect();
    let key_up = phase == KeyPhase::Up;
    let mut inputs: Vec<_> = keys.iter().map(|key| key_input(*key, key_up)).collect();
    if key_up {
        inputs.reverse();
    }
    if inputs.is_empty() {
        return;
    }
    send_inputs(&inputs);
}

/// The key a held chord posts for `key` under `layout`.
///
/// The release looks the scan code up again instead of reusing the press's.
/// The two differ only if the layout changes during the hold, and the
/// virtual key, which the system's key state is indexed by, stays the same.
fn held_key(key: HeldKey, layout: ForegroundLayout) -> Option<Key> {
    let HeldKey::Key(usage) = key else {
        return modifier_vk(key).map(|vk| Key::for_vk(vk, layout));
    };
    let key = Key::for_usage(usage, layout);
    if key.is_none() {
        tracing::warn!(
            usage = usage.code(),
            "held shortcut usage has no Windows mapping - edge ignored"
        );
    }
    key
}

/// The virtual key a held chord posts for the modifier `key`, or `None` for
/// an ordinary key.
fn modifier_vk(key: HeldKey) -> Option<u16> {
    match key {
        HeldKey::Control => Some(VK_CONTROL),
        HeldKey::Shift => Some(VK_SHIFT),
        HeldKey::Alt => Some(VK_MENU),
        HeldKey::Super => Some(VK_LWIN),
        HeldKey::Key(_) => None,
    }
}

fn send_inputs(inputs: &[INPUT]) {
    let Ok(input_count) = u32::try_from(inputs.len()) else {
        tracing::warn!(
            requested = inputs.len(),
            "too many SendInput events requested"
        );
        return;
    };
    let Ok(input_size) = i32::try_from(size_of::<INPUT>()) else {
        tracing::warn!("INPUT size does not fit the Win32 SendInput contract");
        return;
    };
    // SAFETY: inputs.as_ptr()/input_count describe a valid initialized INPUT slice; SendInput copies it and returns the count injected.
    let sent = unsafe { SendInput(input_count, inputs.as_ptr(), input_size) };
    if sent != input_count {
        tracing::warn!(
            requested = inputs.len(),
            sent,
            "SendInput accepted fewer events than requested"
        );
    }
}

fn key_input(key: Key, key_up: bool) -> INPUT {
    let mut flags = 0;
    if key_up {
        flags |= KEYEVENTF_KEYUP;
    }
    if key.extended {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    // Without `KEYEVENTF_SCANCODE`, Windows posts `wVk` and hands `wScan` to
    // the receiving window in the message's `lParam`, so the scan code
    // changes only what an app that reads it sees.
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: key.vk,
                wScan: key.scan,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn mouse_input(flags: u32, data: i32) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: u32::from_ne_bytes(data.to_ne_bytes()),
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

/// Injects one raw hardware scan-code (or virtual-key fallback) edge received
/// over the Flow keyboard tunnel. `SendInput` stamps `LLKHF_INJECTED` so the
/// local `WH_KEYBOARD_LL` hook ignores it automatically.
pub(super) fn inject_raw_scancode(scan_code: u16, extended: bool, pressed: bool, vk_code: u16) {
    let mut flags = if pressed { 0 } else { KEYEVENTF_KEYUP };
    if extended {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    let (w_vk, w_scan) = if scan_code != 0 {
        flags |= KEYEVENTF_SCANCODE;
        (0, scan_code)
    } else if vk_code != 0 {
        (vk_code, 0)
    } else {
        return;
    };
    let input = INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: w_vk,
                wScan: w_scan,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: usize::try_from(super::SYNTHETIC_EVENT_USER_DATA).unwrap_or(0),
            },
        },
    };
    send_inputs(&[input]);
}

/// Cancels an active local left-button drag (`Escape` + `LeftUp`) before Flow
/// hands the pointer across a screen edge, and optionally synthesizes `Ctrl+C`
/// when `copy_explorer_selection` is `true` so Windows Explorer copies the
/// selected dragged items onto `CF_HDROP` without dropping them locally.
pub(super) fn cancel_local_drag(copy_explorer_selection: bool) {
    const VK_ESCAPE_CODE: u16 = 0x1B;
    const VK_C_CODE: u16 = 0x43;
    let layout = ForegroundLayout::current();
    let esc = Key::for_vk(VK_ESCAPE_CODE, layout);
    let cancel_inputs = [
        key_input(esc, false),
        key_input(esc, true),
        mouse_input(MOUSEEVENTF_LEFTUP, 0),
    ];
    send_inputs(&cancel_inputs);
    if copy_explorer_selection {
        std::thread::sleep(std::time::Duration::from_millis(25));
        let ctrl = Key::for_vk(VK_CONTROL, layout);
        let c_key = Key::for_vk(VK_C_CODE, layout);
        let copy_inputs = [
            key_input(ctrl, false),
            key_input(c_key, false),
            key_input(c_key, true),
            key_input(ctrl, true),
        ];
        send_inputs(&copy_inputs);
        std::thread::sleep(std::time::Duration::from_millis(35));
    }
}

/// Returns `true` when the active interactive input desktop is accessible to
/// this user-mode process (`false` while UAC Secure Desktop or `Winlogon` lock
/// screen owns input).
pub(super) fn is_input_desktop_accessible() -> bool {
    const DESKTOP_READOBJECTS: u32 = 0x0001;
    // SAFETY: OpenInputDesktop probes whether the current desktop can be opened
    // by this process token; a non-null handle is closed immediately.
    let desktop = unsafe { OpenInputDesktop(0, 0, DESKTOP_READOBJECTS) };
    if desktop.is_null() {
        return false;
    }
    // SAFETY: `desktop` was just returned by OpenInputDesktop and is non-null.
    let _ = unsafe { CloseDesktop(desktop) };
    true
}

pub(super) fn is_shift_pressed() -> bool {
    async_key_down(VK_SHIFT)
}

fn relative_move_input(dx: i32, dy: i32) -> Option<INPUT> {
    if dx == 0 && dy == 0 {
        return None;
    }
    Some(INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: 0,
                dwFlags: MOUSEEVENTF_MOVE,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    })
}

pub(super) fn move_cursor_relative(dx: i32, dy: i32) {
    if let Some(input) = relative_move_input(dx, dy) {
        send_inputs(&[input]);
    }
}

fn pan_2d_inputs(dx: i32, dy: i32) -> Vec<INPUT> {
    let mut inputs = Vec::with_capacity(2);
    if dy != 0 {
        inputs.push(mouse_input(
            MOUSEEVENTF_WHEEL,
            dy.saturating_neg().saturating_mul(PAN_2D_WHEEL_SCALE),
        ));
    }
    if dx != 0 {
        inputs.push(mouse_input(
            MOUSEEVENTF_HWHEEL,
            dx.saturating_mul(PAN_2D_WHEEL_SCALE),
        ));
    }
    inputs
}

pub(super) fn post_pan_2d(dx: i32, dy: i32) {
    let inputs = pan_2d_inputs(dx, dy);
    if !inputs.is_empty() {
        send_inputs(&inputs);
    }
}

fn rotate_step_inputs(
    clockwise: bool,
    layout: ForegroundLayout,
    down: &ModifiersDown,
) -> Vec<INPUT> {
    let wheel_delta = if clockwise { -WHEEL_DELTA } else { WHEEL_DELTA };
    let mut mods = Vec::with_capacity(2);
    if !down.contains(VK_CONTROL) {
        mods.push(Key::for_vk(VK_CONTROL, layout));
    }
    if !down.contains(VK_SHIFT) {
        mods.push(Key::for_vk(VK_SHIFT, layout));
    }
    let mut inputs = Vec::with_capacity(mods.len() * 2 + 1);
    inputs.extend(mods.iter().map(|&k| key_input(k, false)));
    inputs.push(mouse_input(MOUSEEVENTF_WHEEL, wheel_delta));
    inputs.extend(mods.iter().rev().map(|&k| key_input(k, true)));
    inputs
}

pub(super) fn post_rotate_step(clockwise: bool) {
    let layout = ForegroundLayout::current();
    super::with_held_output(|held| {
        let down = ModifiersDown::current(held);
        send_inputs(&rotate_step_inputs(clockwise, layout, &down));
    });
}

pub(super) fn emit_space_drag_event(event: super::pan::SpaceDragEvent) {
    let layout = ForegroundLayout::current();
    let space = Key::for_vk(VK_SPACE, layout);
    match event {
        super::pan::SpaceDragEvent::SpaceDown => send_inputs(&[key_input(space, false)]),
        super::pan::SpaceDragEvent::SettleBeforeLeftDown => {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        super::pan::SpaceDragEvent::LeftDown => send_inputs(&[mouse_input(MOUSEEVENTF_LEFTDOWN, 0)]),
        super::pan::SpaceDragEvent::LeftUp => send_inputs(&[mouse_input(MOUSEEVENTF_LEFTUP, 0)]),
        super::pan::SpaceDragEvent::SpaceUp => send_inputs(&[key_input(space, true)]),
    }
}

static TOUCH_INJECTION_READY: OnceLock<bool> = OnceLock::new();

fn ensure_touch_injection_initialized() -> bool {
    *TOUCH_INJECTION_READY.get_or_init(|| {
        // SAFETY: `InitializeTouchInjection` initializes per-process Win32 touch synthesis
        // with 1 contact slot and suppressed visual touch-feedback rings.
        (unsafe { InitializeTouchInjection(1, TOUCH_FEEDBACK_NONE) }) != 0
    })
}

fn query_cursor_and_monitor_bounds() -> ((i32, i32), (i32, i32, i32, i32)) {
    let mut cursor = POINT { x: 400, y: 300 };
    // SAFETY: `cursor` points to valid stack storage.
    let _ = unsafe { GetCursorPos(&raw mut cursor) };
    // SAFETY: `MonitorFromPoint` accepts any screen coordinate and returns the nearest monitor handle.
    let hmon = unsafe { MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST) };
    if !hmon.is_null() {
        let mut info = MONITORINFO {
            cbSize: u32::try_from(size_of::<MONITORINFO>()).unwrap_or(40),
            rcMonitor: RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            },
            rcWork: RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            },
            dwFlags: 0,
        };
        // SAFETY: `info.cbSize` is initialized to `sizeof(MONITORINFO)` and `hmon` is non-null.
        if unsafe { GetMonitorInfoW(hmon, &raw mut info) } != 0 {
            let r = info.rcMonitor;
            if r.right > r.left && r.bottom > r.top {
                return ((cursor.x, cursor.y), (r.left, r.top, r.right, r.bottom));
            }
        }
    }
    (
        (cursor.x, cursor.y),
        (
            cursor.x.saturating_sub(500),
            cursor.y.saturating_sub(400),
            cursor.x.saturating_add(500),
            cursor.y.saturating_add(400),
        ),
    )
}

fn inject_touch_frame(x: i32, y: i32, pointer_flags: u32) -> bool {
    const TOUCH_MASK_CONTACTAREA_FLAG: u32 = 0x0000_0001;
    const TOUCH_MASK_PRESSURE_FLAG: u32 = 0x0000_0004;
    // SAFETY: `POINTER_TOUCH_INFO` is a plain C POD struct whose unused fields must be zeroed.
    let mut contact: POINTER_TOUCH_INFO = unsafe { std::mem::zeroed() };
    contact.pointerInfo.pointerType = PT_TOUCH;
    contact.pointerInfo.pointerId = 0;
    contact.pointerInfo.ptPixelLocation = POINT { x, y };
    contact.pointerInfo.pointerFlags = pointer_flags;
    contact.touchMask = TOUCH_MASK_CONTACTAREA_FLAG | TOUCH_MASK_PRESSURE_FLAG;
    contact.rcContact = RECT {
        left: x.saturating_sub(2),
        top: y.saturating_sub(2),
        right: x.saturating_add(2),
        bottom: y.saturating_add(2),
    };
    contact.pressure = 512;
    // SAFETY: `contact` points to 1 valid initialized `POINTER_TOUCH_INFO` element.
    (unsafe { InjectTouchInput(1, &raw const contact) }) != 0
}

#[derive(Debug, Default)]
pub(super) struct WindowsTouchPanState {
    x: i32,
    y: i32,
    bounds: (i32, i32, i32, i32),
    contact_down: bool,
    fallback_to_wheel: bool,
    finished: bool,
}

impl WindowsTouchPanState {
    pub(super) fn update(&mut self, dx: i32, dy: i32) {
        if self.finished {
            return;
        }
        if self.fallback_to_wheel || !ensure_touch_injection_initialized() {
            self.fallback_to_wheel = true;
            post_pan_2d(dx, dy);
            return;
        }
        if !self.contact_down {
            let ((cx, cy), bounds) = query_cursor_and_monitor_bounds();
            let (left, top, right, bottom) = bounds;
            let mx = ((right.saturating_sub(left)) / 8).clamp(24, 96);
            let my = ((bottom.saturating_sub(top)) / 8).clamp(24, 96);
            self.x = cx.clamp(left.saturating_add(mx), right.saturating_sub(mx).max(left.saturating_add(mx)));
            self.y = cy.clamp(top.saturating_add(my), bottom.saturating_sub(my).max(top.saturating_add(my)));
            self.bounds = bounds;
            if !inject_touch_frame(
                self.x,
                self.y,
                POINTER_FLAG_DOWN | POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT,
            ) {
                self.fallback_to_wheel = true;
                post_pan_2d(dx, dy);
                return;
            }
            self.contact_down = true;
        }
        let (recenter, anchor_x, anchor_y) =
            super::pan::recenter_if_near_edge(self.x, self.y, dx, dy, self.bounds);
        if recenter {
            let _ = inject_touch_frame(self.x, self.y, POINTER_FLAG_UP);
            self.x = anchor_x;
            self.y = anchor_y;
            if !inject_touch_frame(
                self.x,
                self.y,
                POINTER_FLAG_DOWN | POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT,
            ) {
                self.contact_down = false;
                self.fallback_to_wheel = true;
                post_pan_2d(dx, dy);
                return;
            }
        }
        self.x = self.x.saturating_add(dx);
        self.y = self.y.saturating_add(dy);
        if !inject_touch_frame(
            self.x,
            self.y,
            POINTER_FLAG_UPDATE | POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT,
        ) {
            self.contact_down = false;
            self.fallback_to_wheel = true;
            post_pan_2d(dx, dy);
        }
    }

    pub(super) fn finish(&mut self) {
        if self.finished {
            return;
        }
        self.finished = true;
        if self.contact_down {
            self.contact_down = false;
            let _ = inject_touch_frame(self.x, self.y, POINTER_FLAG_UP);
        }
    }
}

pub(super) fn post_sequence_key_edge(usage: KeyboardUsage, down: bool) {
    let layout = ForegroundLayout::current();
    if let Some(key) = Key::for_usage(usage, layout) {
        send_inputs(&[key_input(key, !down)]);
    }
}

pub(super) fn post_sequence_modifier_edge(modifier: SequenceModifier, down: bool) {
    const VK_LSHIFT_CODE: u16 = 0xA0;
    const VK_RSHIFT_CODE: u16 = 0xA1;
    const VK_LCONTROL_CODE: u16 = 0xA2;
    const VK_RCONTROL_CODE: u16 = 0xA3;
    const VK_LMENU_CODE: u16 = 0xA4;
    const VK_RMENU_CODE: u16 = 0xA5;

    let vk = match modifier {
        SequenceModifier::LeftCtrl => VK_LCONTROL_CODE,
        SequenceModifier::LeftShift => VK_LSHIFT_CODE,
        SequenceModifier::LeftAlt => VK_LMENU_CODE,
        SequenceModifier::LeftSuper => VK_LWIN,
        SequenceModifier::RightCtrl => VK_RCONTROL_CODE,
        SequenceModifier::RightShift => VK_RSHIFT_CODE,
        SequenceModifier::RightAlt => VK_RMENU_CODE,
        SequenceModifier::RightSuper => VK_RWIN,
    };
    let layout = ForegroundLayout::current();
    let key = Key::for_vk(vk, layout);
    send_inputs(&[key_input(key, !down)]);
}

pub(super) fn post_sequence_mouse_edge(button: MouseButton, down: bool) {
    post_mouse_edge(button, if down { KeyPhase::Down } else { KeyPhase::Up });
}

struct WindowSearchCtx {
    needle_lower: String,
    found: HWND,
}

fn hwnd_is_shell_root(hwnd: HWND) -> bool {
    if hwnd.is_null() {
        return true;
    }
    let mut class_buf = [0u16; 64];
    // SAFETY: `class_buf` is stack-allocated with capacity 64.
    let len = unsafe {
        GetClassNameW(
            hwnd,
            class_buf.as_mut_ptr(),
            i32::try_from(class_buf.len()).unwrap_or(64),
        )
    };
    if len <= 0 {
        return false;
    }
    let end = usize::try_from(len).unwrap_or(0).min(class_buf.len());
    let name = String::from_utf16_lossy(&class_buf[..end]);
    is_shell_desktop_or_tray_class(&name)
}

fn process_image_matches(pid: u32, needle_lower: &str) -> bool {
    if pid == 0 {
        return false;
    }
    // SAFETY: `PROCESS_QUERY_LIMITED_INFORMATION` is read-only and closed immediately.
    let handle: HANDLE = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return false;
    }
    let mut buf = [0u16; 512];
    let mut size = u32::try_from(buf.len()).unwrap_or(512);
    // SAFETY: `buf` has capacity `size` UTF-16 code units.
    let ok = unsafe { QueryFullProcessImageNameW(handle, 0, buf.as_mut_ptr(), &raw mut size) };
    // SAFETY: `handle` is non-null from `OpenProcess`.
    let _ = unsafe { CloseHandle(handle) };
    if ok == 0 || size == 0 {
        return false;
    }
    let len = usize::try_from(size).unwrap_or(0).min(buf.len());
    let full_lower = String::from_utf16_lossy(&buf[..len])
        .replace('/', "\\")
        .to_ascii_lowercase();
    if full_lower == needle_lower || full_lower.ends_with(&format!("\\{needle_lower}")) {
        return true;
    }
    let file_name = full_lower.rsplit('\\').next().unwrap_or(&full_lower);
    let stem = file_name.strip_suffix(".exe").unwrap_or(file_name);
    file_name == needle_lower || stem == needle_lower
}

unsafe extern "system" fn find_window_by_process_proc(
    hwnd: HWND,
    lparam: windows_sys::Win32::Foundation::LPARAM,
) -> i32 {
    // SAFETY: `lparam` points to `WindowSearchCtx` on the stack of `find_app_window`.
    let ctx = unsafe { &mut *(lparam as *mut WindowSearchCtx) };
    // SAFETY: `IsWindowVisible` is a read-only HWND query.
    if unsafe { IsWindowVisible(hwnd) } == 0 || hwnd_is_shell_root(hwnd) {
        return 1;
    }
    let mut pid = 0u32;
    // SAFETY: `GetWindowThreadProcessId` writes the owning PID of `hwnd`.
    let _ = unsafe { GetWindowThreadProcessId(hwnd, &raw mut pid) };
    if process_image_matches(pid, &ctx.needle_lower) {
        ctx.found = hwnd;
        return 0;
    }
    1
}

fn find_app_window(raw_target: &str) -> Option<HWND> {
    let stripped = raw_target.trim();
    let stripped = stripped
        .strip_prefix("exe:")
        .or_else(|| stripped.strip_prefix("EXE:"))
        .unwrap_or(stripped)
        .trim();
    if stripped.is_empty() {
        return None;
    }
    let mut ctx = WindowSearchCtx {
        needle_lower: stripped.replace('/', "\\").to_ascii_lowercase(),
        found: std::ptr::null_mut(),
    };
    // SAFETY: `EnumWindows` invokes `find_window_by_process_proc` synchronously on this thread.
    unsafe {
        let _ = EnumWindows(
            Some(find_window_by_process_proc),
            (&raw mut ctx) as windows_sys::Win32::Foundation::LPARAM,
        );
    }
    (!ctx.found.is_null()).then_some(ctx.found)
}

fn active_non_shell_root_window() -> Option<HWND> {
    // SAFETY: Standard Win32 foreground root window lookup.
    let fg = unsafe { GetForegroundWindow() };
    if fg.is_null() {
        return None;
    }
    // SAFETY: `GA_ROOT` returns the root top-level window for `fg`.
    let root = unsafe { GetAncestor(fg, GA_ROOT) };
    let target = if root.is_null() { fg } else { root };
    (!hwnd_is_shell_root(target)).then_some(target)
}

pub(super) fn manage_window(target_app: Option<&str>, operation: WindowManagementOp) {
    let explicit = target_app.map(str::trim).filter(|s| !s.is_empty());
    let resolved_hwnd = match explicit {
        Some(app) => find_app_window(app),
        None => active_non_shell_root_window(),
    };

    let Some(hwnd) = resolved_hwnd else {
        if operation == WindowManagementOp::BringToForegroundOrLaunch
            && let Some(app) = explicit
        {
            let launch_arg = app
                .strip_prefix("exe:")
                .or_else(|| app.strip_prefix("EXE:"))
                .unwrap_or(app);
            if let Err(error) = opener::open(launch_arg) {
                tracing::warn!(%error, app = launch_arg, "could not launch target application");
            }
        }
        return;
    };

    let focus_hwnd = |win: HWND| {
        // SAFETY: Restores minimized window and brings it to the foreground.
        unsafe {
            if IsIconic(win) != 0 {
                let _ = ShowWindow(win, SW_RESTORE);
            }
            let _ = SetForegroundWindow(win);
        }
    };

    match operation {
        WindowManagementOp::BringToForegroundOrLaunch => {
            focus_hwnd(hwnd);
        }
        WindowManagementOp::Minimize => {
            // SAFETY: Asynchronous `WM_SYSCOMMAND` `SC_MINIMIZE` post.
            unsafe {
                let _ = PostMessageW(hwnd, WM_SYSCOMMAND, SC_MINIMIZE as usize, 0);
            }
        }
        WindowManagementOp::Maximize => {
            // SAFETY: Asynchronous `WM_SYSCOMMAND` `SC_MAXIMIZE` post.
            unsafe {
                let _ = PostMessageW(hwnd, WM_SYSCOMMAND, SC_MAXIMIZE as usize, 0);
            }
        }
        WindowManagementOp::Close => {
            // SAFETY: Polite `WM_CLOSE` post allowing unsaved-document prompts.
            unsafe {
                let _ = PostMessageW(hwnd, WM_CLOSE, 0, 0);
            }
        }
        WindowManagementOp::SnapLeft => {
            if explicit.is_some() {
                focus_hwnd(hwnd);
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            post_vk(VK_LEFT, &[VK_LWIN]);
        }
        WindowManagementOp::SnapRight => {
            if explicit.is_some() {
                focus_hwnd(hwnd);
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            post_vk(VK_RIGHT, &[VK_LWIN]);
        }
        WindowManagementOp::MoveNextMonitor => {
            if explicit.is_some() {
                focus_hwnd(hwnd);
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            post_vk(VK_RIGHT, &[VK_LWIN, VK_SHIFT]);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use openlogi_core::binding::{KeyCombo, KeyboardUsage, Shortcut};
    use windows_sys::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetKeyState;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, DispatchMessageW, HC_ACTION, KBDLLHOOKSTRUCT, LLKHF_EXTENDED,
        LLKHF_INJECTED, MSG, PM_REMOVE, PeekMessageW, SetWindowsHookExW, TranslateMessage,
        UnhookWindowsHookEx, WH_KEYBOARD_LL, WM_KEYDOWN, WM_KEYUP,
    };

    use super::{
        ForegroundLayout, HeldKey, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT,
        KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, Key, MOUSEEVENTF_WHEEL, ModifiersDown, VK_APPS,
        VK_BROWSER_BACK, VK_BROWSER_FORWARD, VK_CONTROL, VK_DELETE, VK_DOWN, VK_END, VK_HOME,
        VK_INSERT, VK_LAUNCH_APP2, VK_LEFT, VK_LWIN, VK_MEDIA_NEXT_TRACK, VK_MEDIA_PLAY_PAUSE,
        VK_MEDIA_PREV_TRACK, VK_MENU, VK_NEXT, VK_OEM_NEC_EQUAL, VK_PRIOR, VK_RIGHT, VK_RWIN,
        VK_SHIFT, VK_SNAPSHOT, VK_UP, VK_VOLUME_DOWN, VK_VOLUME_MUTE, VK_VOLUME_UP, WHEEL_DELTA,
        chord_inputs, combo, combo_inputs, ctrl_wheel_inputs, hardware_scan_code, held_key,
        is_extended_key, is_shell_desktop_or_tray_class, key_input, send_inputs, shell_command,
    };

    fn usage(label: &str) -> KeyboardUsage {
        label
            .parse::<KeyCombo>()
            .expect("test key must be valid")
            .key()
    }

    #[test]
    fn keypad_inputs_keep_their_identity_on_both_edges() {
        let layout = ForegroundLayout::current();
        // Set-1 scan codes: Enter shares 1C, slash shares 35, and keypad 1
        // shares 4F with End. Only the E0 bit distinguishes those pairs.
        for (label, vk, scan, extended) in [
            ("Enter", 0x0d, 0x1c, 0),
            ("NumpadEnter", 0x0d, 0x1c, KEYEVENTF_EXTENDEDKEY),
            ("NumpadDivide", 0x6f, 0x35, KEYEVENTF_EXTENDEDKEY),
            ("NumpadMultiply", 0x6a, 0x37, 0),
            ("NumpadMinus", 0x6d, 0x4a, 0),
            ("NumpadPlus", 0x6b, 0x4e, 0),
            ("Numpad1", 0x61, 0x4f, 0),
            ("End", 0x23, 0x4f, KEYEVENTF_EXTENDEDKEY),
            ("Numpad0", 0x60, 0x52, 0),
            ("NumpadDecimal", 0x6e, 0x53, 0),
        ] {
            let combo = label.parse::<KeyCombo>().expect("valid shortcut");
            let inputs =
                combo_inputs(&combo, layout, &ModifiersDown::default()).expect("shortcut inputs");
            assert_eq!(inputs.len(), 2, "{label}");
            for (input, key_up) in inputs.iter().zip([0, KEYEVENTF_KEYUP]) {
                // SAFETY: combo_inputs initialises the keyboard arm of each INPUT.
                let ki = unsafe { input.Anonymous.ki };
                assert_eq!(
                    (ki.wVk, ki.wScan, ki.dwFlags),
                    (vk, scan, extended | key_up),
                    "{label}"
                );
            }
            let held = held_key(HeldKey::Key(combo.key()), layout).expect("held key");
            for key_up in [false, true] {
                // SAFETY: key_input constructs a keyboard INPUT.
                let ki = unsafe { key_input(held, key_up).Anonymous.ki };
                assert_eq!((ki.wVk, ki.wScan), (vk, scan), "held {label}");
                assert_eq!(
                    ki.dwFlags,
                    extended | if key_up { KEYEVENTF_KEYUP } else { 0 },
                    "held {label}"
                );
            }
        }
    }

    /// Quotes must reach `cmd.exe` as written. `Command::args` escapes them and
    /// the command silently does nothing; `/C` without the outer quotes strips
    /// the wrong ones when a command has more than one quoted part, as this one
    /// does.
    #[test]
    fn shell_command_keeps_quotes_as_written() {
        let dir = std::env::temp_dir().join(format!("openlogi run {}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir must be writable");
        let marker = dir.join("marker.txt");
        let comspec = std::env::var("ComSpec").expect("Windows sets ComSpec");
        let cmd = format!("\"{comspec}\" /c echo done> \"{}\"", marker.display());

        let status = shell_command(&cmd).status().expect("cmd.exe must start");
        let written = std::fs::read_to_string(&marker).unwrap_or_default();
        std::fs::remove_dir_all(&dir).expect("temp dir must be removable");

        assert!(status.success());
        assert_eq!(written.trim(), "done");
    }

    /// An unquoted path with spaces must keep working: existing configs use it.
    /// `cmd.exe` keeps the outer quotes around one executable name, and `/S`
    /// would strip them and stop the command at the first space.
    #[test]
    fn shell_command_runs_unquoted_path_with_spaces() {
        let dir = std::env::temp_dir().join(format!("openlogi path {}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir must be writable");
        let root = std::env::var("SystemRoot").expect("Windows sets SystemRoot");
        let exe = dir.join("hostname.exe");
        std::fs::copy(format!(r"{root}\System32\hostname.exe"), &exe)
            .expect("hostname.exe must be copyable");

        let output = shell_command(&exe.display().to_string())
            .output()
            .expect("cmd.exe must start");
        std::fs::remove_dir_all(&dir).expect("temp dir must be removable");

        assert!(output.status.success());
    }

    /// A key a layout can move must carry the scan code of the key that
    /// produces its virtual key under the active layout. Without it, an app
    /// that matches shortcuts by scan code under a non-Latin layout ignores
    /// the key, although a physical press of it works (#2026).
    ///
    /// The check is the inverse lookup, so it holds on any host layout.
    /// Letters and digits have a virtual key on every layout Windows ships;
    /// some punctuation keys do not, so they are left out.
    #[test]
    fn letter_and_digit_keys_carry_the_layouts_scan_code() {
        let layout = ForegroundLayout::current();
        for label in ('A'..='Z').chain('0'..='9') {
            let key = Key::for_usage(usage(&label.to_string()), layout)
                .expect("letters and digits have a Windows virtual key");
            assert_ne!(key.scan, 0, "{label} must carry a scan code");
            assert_eq!(
                layout.virtual_key(key.scan),
                key.vk,
                "{label} must carry the scan code of the key that produces it"
            );
        }
    }

    /// Keys a layout never moves carry their fixed hardware scan code
    /// (scancode set 1), as a physical press does. An app that reads keys by
    /// scan code ignores one without it, as games did with PageUp (#2170).
    #[test]
    fn fixed_keys_carry_their_hardware_scan_code() {
        let layout = ForegroundLayout::current();
        for (label, expected_scan) in [
            ("Enter", 0x1C),
            ("Escape", 0x01),
            ("Tab", 0x0F),
            ("Space", 0x39),
            ("Backspace", 0x0E),
            ("F5", 0x3F),
        ] {
            let key = Key::for_usage(usage(label), layout)
                .expect("fixed keys have a Windows virtual key");
            assert_eq!(
                key.scan, expected_scan,
                "{label} must carry its hardware scan code"
            );
        }
    }

    /// The modifiers a chord holds, as [`super::combo_modifiers`] and
    /// [`held_key`] name them, with the hardware scan code of the left key.
    const MODIFIERS_AND_THEIR_SCAN_CODES: &[(u16, HeldKey, u16)] = &[
        (VK_CONTROL, HeldKey::Control, 0x1D),
        (VK_SHIFT, HeldKey::Shift, 0x2A),
        (VK_MENU, HeldKey::Alt, 0x38),
    ];

    /// A modifier posted with scan code 0 is lost on an app that reads
    /// modifiers by scan code, while the letter beside it, which carries its
    /// scan code, gets through: an injected `Ctrl+A` typed a bare `A` (#2347).
    /// Both the tapped chord and the held one take the modifier through these
    /// paths. None of these keys is extended.
    #[test]
    fn modifiers_carry_their_hardware_scan_code() {
        let layout = ForegroundLayout::current();
        for &(vk, held, scan) in MODIFIERS_AND_THEIR_SCAN_CODES {
            let expected = Key {
                vk,
                scan,
                extended: false,
            };
            assert_eq!(
                Key::for_vk(vk, layout),
                expected,
                "modifier {vk:#x} must carry its hardware scan code"
            );
            assert_eq!(
                held_key(held, layout),
                Some(expected),
                "held modifier {vk:#x} must carry its hardware scan code"
            );
            // SAFETY: `key_input` fully initialises the `INPUT` it returns, so
            // reading the `ki` arm of the union is well-defined.
            let ki = unsafe { key_input(expected, false).Anonymous.ki };
            assert_eq!(ki.dwFlags & KEYEVENTF_EXTENDEDKEY, 0);
        }
    }

    /// Every edge of a tapped chord carries the scan code of its key: the
    /// modifiers' presses, the key's press and release, and the modifiers'
    /// releases. The chords are the ones from #2347, and `Copy`, which the
    /// action list sends as `Ctrl+C`.
    #[test]
    fn every_edge_of_a_chord_carries_a_scan_code() {
        let layout = ForegroundLayout::current();
        let copy = combo(Shortcut::Copy).expect("Copy is a chord on Windows");
        let chords = ["Ctrl+Shift+R", "Alt+2", "Ctrl+A"]
            .map(|label| label.parse::<KeyCombo>().expect("test chord must be valid"));
        for chord in chords.iter().chain([&copy]) {
            let label = chord.rendered_label();
            let inputs = combo_inputs(chord, layout, &ModifiersDown::default())
                .expect("test chords have a Windows key");
            assert!(inputs.len() >= 4, "{label} must hold at least one modifier");
            for input in &inputs {
                // SAFETY: `combo_inputs` builds every `INPUT` with
                // `key_input`, which initialises the `ki` arm of the union.
                let ki = unsafe { input.Anonymous.ki };
                assert_ne!(
                    ki.wScan, 0,
                    "{label}: virtual key {:#x} must carry a scan code",
                    ki.wVk
                );
                assert_eq!(
                    ki.wScan,
                    layout.scan_code(ki.wVk),
                    "{label}: virtual key {:#x} must carry the layout's scan code",
                    ki.wVk
                );
            }
        }
    }

    /// Each edge of `inputs` as its virtual key and whether it is a release.
    fn edges(inputs: &[INPUT]) -> Vec<(u16, bool)> {
        inputs
            .iter()
            .map(|input| {
                // SAFETY: the chord builders make every `INPUT` with
                // `key_input`, which initialises the `ki` arm of the union.
                let ki = unsafe { input.Anonymous.ki };
                (ki.wVk, ki.dwFlags & KEYEVENTF_KEYUP != 0)
            })
            .collect()
    }

    /// A modifier already down stays out of both edges of a tapped chord,
    /// while the chord still presses the ones nobody holds. Its up edge would
    /// release the modifier while the user still holds it on the keyboard,
    /// and the next click would arrive without it (#2413).
    #[test]
    fn chord_leaves_modifiers_already_down_alone() {
        let layout = ForegroundLayout::current();
        let key = Key::for_vk(VK_RIGHT, layout);
        let modifiers = [VK_LWIN, VK_CONTROL];
        let tap = |down: &[u16]| {
            edges(&chord_inputs(
                key,
                &modifiers,
                layout,
                &ModifiersDown(down.to_vec()),
            ))
        };

        assert_eq!(
            tap(&[]),
            [
                (VK_LWIN, false),
                (VK_CONTROL, false),
                (VK_RIGHT, false),
                (VK_RIGHT, true),
                (VK_CONTROL, true),
                (VK_LWIN, true),
            ]
        );
        assert_eq!(
            tap(&[VK_CONTROL]),
            [
                (VK_LWIN, false),
                (VK_RIGHT, false),
                (VK_RIGHT, true),
                (VK_LWIN, true),
            ],
            "a held Ctrl must get neither edge"
        );
        assert_eq!(
            tap(&[VK_LWIN, VK_CONTROL, VK_SHIFT]),
            [(VK_RIGHT, false), (VK_RIGHT, true)],
            "a chord whose modifiers are all held taps only its key"
        );
    }

    /// A user-recorded shortcut takes the same path: `Copy` with Ctrl held on
    /// the keyboard taps C alone, which the system reads as Ctrl+C.
    #[test]
    fn shortcut_with_its_modifier_held_taps_the_key_alone() {
        let layout = ForegroundLayout::current();
        let copy = combo(Shortcut::Copy).expect("Copy is a chord on Windows");
        let c = Key::for_usage(copy.key(), layout)
            .expect("C has a Windows virtual key")
            .vk;
        let inputs = combo_inputs(&copy, layout, &ModifiersDown(vec![VK_CONTROL]))
            .expect("Copy has a Windows key");
        assert_eq!(edges(&inputs), [(c, false), (c, true)]);
    }

    /// The modifiers the system reports down reach a hold as the keys it
    /// owns, so a hold leaves out the one the user holds and no other
    /// (#2417).
    #[test]
    fn modifiers_down_name_the_keys_a_hold_owns() {
        assert_eq!(
            ModifiersDown(vec![VK_CONTROL, VK_LWIN]).held_keys(),
            [HeldKey::Control, HeldKey::Super]
        );
        assert_eq!(
            ModifiersDown(vec![VK_SHIFT, VK_MENU]).held_keys(),
            [HeldKey::Shift, HeldKey::Alt]
        );
        assert!(ModifiersDown::default().held_keys().is_empty());
    }

    /// Keys with no Set-1 hardware scan code (such as `VK_OEM_NEC_EQUAL`) post
    /// the virtual key alone, while `VK_SNAPSHOT` and extended media/browser/app
    /// keys carry their `E0` Set-1 scan code and `KEYEVENTF_EXTENDEDKEY`.
    #[test]
    fn keys_without_a_faithful_scan_code_post_the_virtual_key_alone() {
        let layout = ForegroundLayout::current();
        assert_eq!(
            Key::for_vk(VK_OEM_NEC_EQUAL, layout),
            Key {
                vk: VK_OEM_NEC_EQUAL,
                scan: 0,
                extended: false,
            },
            "VK_OEM_NEC_EQUAL has no Set-1 scan code and must be posted alone"
        );
        assert_eq!(
            Key::for_usage(usage("NumpadEquals"), layout),
            Some(Key {
                vk: VK_OEM_NEC_EQUAL,
                scan: 0,
                extended: false,
            }),
            "NumpadEquals in a shortcut must be posted alone"
        );
        assert_eq!(
            Key::for_usage(usage("PrintScreen"), layout),
            Some(Key {
                vk: VK_SNAPSHOT,
                scan: 0x37,
                extended: true,
            }),
            "Print Screen in a shortcut must carry hardware scan code E0 37"
        );
    }

    #[test]
    fn layout_symbols_ctrl_wheel_zoom_and_shell_class_guards_resolve_cleanly() {
        let layout = ForegroundLayout::current();
        let zoom_in = ctrl_wheel_inputs(WHEEL_DELTA, layout, &ModifiersDown::default());
        assert_eq!(zoom_in.len(), 3);
        assert_eq!(zoom_in[0].r#type, INPUT_KEYBOARD);
        assert_eq!(zoom_in[1].r#type, INPUT_MOUSE);
        assert_eq!(zoom_in[2].r#type, INPUT_KEYBOARD);
        // SAFETY: middle event is initialized as INPUT_MOUSE with MOUSEEVENTF_WHEEL.
        let wheel_mi = unsafe { zoom_in[1].Anonymous.mi };
        assert_eq!(wheel_mi.dwFlags, MOUSEEVENTF_WHEEL);
        assert_eq!(wheel_mi.mouseData.cast_signed(), WHEEL_DELTA);

        let zoom_out_ctrl_held =
            ctrl_wheel_inputs(-WHEEL_DELTA, layout, &ModifiersDown(vec![VK_CONTROL]));
        assert_eq!(zoom_out_ctrl_held.len(), 1);
        assert_eq!(zoom_out_ctrl_held[0].r#type, INPUT_MOUSE);

        assert!(is_shell_desktop_or_tray_class("Progman"));
        assert!(is_shell_desktop_or_tray_class("Shell_TrayWnd"));
        assert!(!is_shell_desktop_or_tray_class("Notepad"));

        for chord_text in [
            "[",
            "]",
            "Ctrl+Plus",
            "Ctrl+#",
            "Ctrl+<",
            "Ctrl+-",
            "Ctrl+.",
            "Super+Shift+F23",
            "ContextMenu",
        ] {
            let parsed = chord_text.parse::<KeyCombo>().expect("valid symbol chord");
            let inputs = combo_inputs(&parsed, layout, &ModifiersDown::default())
                .expect("symbol chord resolves on Windows");
            assert!(
                inputs.len() >= 2,
                "{chord_text} must produce balanced key inputs"
            );
        }
    }

    /// `key_input` posts the scan code beside the virtual key on both edges.
    /// Dropping it is the bug in #2026.
    #[test]
    fn key_input_posts_the_scan_code_beside_the_virtual_key() {
        let key = Key {
            vk: u16::from(b'V'),
            scan: 0x2F,
            extended: false,
        };
        // SAFETY: `key_input` initialises the `ki` arm of the union it
        // returns, so reading that arm is well-defined.
        let (down, up) = unsafe {
            (
                key_input(key, false).Anonymous.ki,
                key_input(key, true).Anonymous.ki,
            )
        };
        assert_eq!((down.wVk, down.wScan, down.dwFlags), (key.vk, key.scan, 0));
        assert_eq!(
            (up.wVk, up.wScan, up.dwFlags),
            (key.vk, key.scan, KEYEVENTF_KEYUP)
        );
    }

    /// Pin a handful of representative `Shortcut -> KeyCombo` rows so an
    /// edit to the table can't silently change what Ctrl+C sends.
    /// `Redo` differs from macOS/Linux by design (see the module doc on
    /// `combo`), and `BrowserBack`/`BrowserForward` have no `KeyCombo`
    /// representation on Windows at all - see `combo`'s doc.
    #[test]
    fn combo_table_pins_representative_shortcuts() {
        assert_eq!(
            combo(Shortcut::Copy)
                .unwrap_or_else(|vk| panic!("Copy should be a chord, not raw vk {vk:#x}"))
                .rendered_label(),
            "Ctrl+C"
        );
        assert_eq!(
            combo(Shortcut::Redo)
                .unwrap_or_else(|vk| panic!("Redo should be a chord, not raw vk {vk:#x}"))
                .rendered_label(),
            "Ctrl+Y"
        );
        assert_eq!(
            combo(Shortcut::NextTab)
                .unwrap_or_else(|vk| panic!("NextTab should be a chord, not raw vk {vk:#x}"))
                .rendered_label(),
            "Ctrl+Tab"
        );
        assert_eq!(combo(Shortcut::BrowserBack), Err(VK_BROWSER_BACK));
        assert_eq!(combo(Shortcut::BrowserForward), Err(VK_BROWSER_FORWARD));
        // Every chord-shaped row must actually resolve through
        // hid_usage_to_windows, or a `Shortcut` silently no-ops instead of
        // pressing anything (see `press_combo`'s warn-and-drop
        // path). Iterates `Shortcut::ALL` rather than a hand-copied list,
        // so a newly added `Shortcut` variant is checked here
        // automatically instead of depending on someone remembering to
        // extend a second, independent list. The two raw-vk exceptions
        // (pinned individually above) are skipped here, not silently
        // missed: `combo`'s own match already forces every `Shortcut`
        // variant to be classified as one or the other.
        for &shortcut in Shortcut::ALL {
            let Ok(chord) = combo(shortcut) else {
                continue;
            };
            let key = chord.key().code();
            assert!(
                super::super::hid_usage_to_windows(key).is_some(),
                "{shortcut:?} table entry has no Windows virtual-key mapping"
            );
        }
    }

    /// The extended keys this backend injects, with the scan code each one
    /// has to carry.
    ///
    /// The flag only means something next to a scan code, and the scan code is
    /// what tells the dedicated cluster apart from the keypad keys that share
    /// its codes. The expected codes are the hardware ones (scancode set 1),
    /// and they are what `MapVirtualKeyW` answers on every layout this backend
    /// can run on: measured identical on `00000804` (zh-CN) and `00000409`
    /// (en-US).
    const EXTENDED_KEYS_AND_THEIR_SCAN_CODES: &[(u16, u16)] = &[
        (VK_LEFT, 0x4B),
        (VK_UP, 0x48),
        (VK_RIGHT, 0x4D),
        (VK_DOWN, 0x50),
        (VK_HOME, 0x47),
        (VK_END, 0x4F),
        (VK_PRIOR, 0x49),
        (VK_NEXT, 0x51),
        (VK_INSERT, 0x52),
        (VK_DELETE, 0x53),
        (VK_LWIN, 0x5B),
        (VK_RWIN, 0x5C),
        (VK_APPS, 0x5D),
        (VK_SNAPSHOT, 0x37),
        (VK_BROWSER_BACK, 0x6A),
        (VK_BROWSER_FORWARD, 0x69),
        (VK_VOLUME_MUTE, 0x20),
        (VK_VOLUME_DOWN, 0x2E),
        (VK_VOLUME_UP, 0x30),
        (VK_MEDIA_NEXT_TRACK, 0x19),
        (VK_MEDIA_PREV_TRACK, 0x10),
        (VK_MEDIA_PLAY_PAUSE, 0x22),
        (VK_LAUNCH_APP2, 0x21),
    ];

    /// Every extended key has to be flagged and to carry the scan code of the
    /// hardware key it stands for. A key missing from [`is_extended_key`] loses
    /// its Shift whenever Num Lock is on (#1895); a key carrying the wrong scan
    /// code is read as a different key entirely.
    #[test]
    fn extended_keys_carry_their_hardware_scan_code() {
        let layout = ForegroundLayout::current();
        for &(vk, expected_scan) in EXTENDED_KEYS_AND_THEIR_SCAN_CODES {
            assert!(
                is_extended_key(vk),
                "virtual key {vk:#x} has to be treated as an extended key"
            );
            assert_eq!(
                hardware_scan_code(vk, layout),
                expected_scan,
                "virtual key {vk:#x} has to resolve to its hardware scan code"
            );
            // SAFETY: `key_input` fully initialises the `INPUT` it returns, so
            // reading the `ki` arm of the union is well-defined.
            let ki = unsafe { key_input(Key::for_vk(vk, layout), false).Anonymous.ki };
            assert_ne!(
                ki.dwFlags & KEYEVENTF_EXTENDEDKEY,
                0,
                "virtual key {vk:#x} must set KEYEVENTF_EXTENDEDKEY"
            );
            assert_eq!(
                ki.wScan, expected_scan,
                "virtual key {vk:#x} must carry its scan code"
            );
        }
    }

    /// The extended flag has to be set on both edges of the key press, and the
    /// key-up edge has to carry the key-up flag as well.
    #[test]
    fn key_input_sets_extended_flag_and_scan_code() {
        let key = Key::for_vk(VK_RIGHT, ForegroundLayout::current());
        // SAFETY: `key_input` fully initialises the `INPUT` it returns, so
        // reading the `ki` arm of the union is well-defined.
        let (down_ki, up_ki) = unsafe {
            let down = key_input(key, false);
            let up = key_input(key, true);
            (down.Anonymous.ki, up.Anonymous.ki)
        };
        assert_eq!(down_ki.wVk, VK_RIGHT);
        assert_ne!(
            down_ki.dwFlags & KEYEVENTF_EXTENDEDKEY,
            0,
            "extended key press must set KEYEVENTF_EXTENDEDKEY"
        );
        assert_eq!(down_ki.dwFlags & KEYEVENTF_KEYUP, 0);
        assert_eq!(down_ki.wScan, 0x4D);

        assert_ne!(
            up_ki.dwFlags & KEYEVENTF_EXTENDEDKEY,
            0,
            "extended key release must set KEYEVENTF_EXTENDEDKEY"
        );
        assert_ne!(up_ki.dwFlags & KEYEVENTF_KEYUP, 0);
        assert_eq!(up_ki.wScan, down_ki.wScan);
    }

    /// The navigation keys a shortcut can name, with the virtual key each one
    /// resolves to.
    const SHORTCUT_NAVIGATION_KEYS: &[(&str, u16)] = &[
        ("PageUp", VK_PRIOR),
        ("PageDown", VK_NEXT),
        ("Home", VK_HOME),
        ("End", VK_END),
        ("Insert", VK_INSERT),
        ("Delete", VK_DELETE),
        ("Left", VK_LEFT),
        ("Up", VK_UP),
        ("Right", VK_RIGHT),
        ("Down", VK_DOWN),
    ];

    /// A `CustomShortcut` key resolves through [`Key::for_usage`] and a
    /// `HoldShortcut` key through [`held_key`], not through [`Key::for_vk`],
    /// so the navigation keys need their flag and scan code on those paths
    /// too. A game that reads keys by scan code ignored a PageUp bound to a
    /// mouse button while it went out with scan code 0, although letter keys
    /// worked (#2170).
    #[test]
    fn shortcut_navigation_keys_carry_their_hardware_scan_code() {
        let layout = ForegroundLayout::current();
        for &(label, vk) in SHORTCUT_NAVIGATION_KEYS {
            let (_, scan) = EXTENDED_KEYS_AND_THEIR_SCAN_CODES
                .iter()
                .copied()
                .find(|&(extended, _)| extended == vk)
                .expect("every navigation key is an extended key");
            let expected = Key {
                vk,
                scan,
                extended: true,
            };
            let key = Key::for_usage(usage(label), layout)
                .expect("navigation keys have a Windows virtual key");
            assert_eq!(
                key, expected,
                "{label} in a custom shortcut must carry its hardware scan code"
            );
            assert_eq!(
                held_key(HeldKey::Key(usage(label)), layout),
                Some(expected),
                "{label} in a held shortcut must carry its hardware scan code"
            );
            // SAFETY: `key_input` fully initialises the `INPUT` it returns, so
            // reading the `ki` arm of the union is well-defined.
            let ki = unsafe { key_input(key, false).Anonymous.ki };
            assert_ne!(
                ki.dwFlags & KEYEVENTF_EXTENDEDKEY,
                0,
                "{label} must set KEYEVENTF_EXTENDEDKEY"
            );
        }
    }

    /// A key outside [`is_extended_key`] must not be flagged, even now that it
    /// carries its scan code: marking `B` extended would make Windows read it
    /// as a different key.
    #[test]
    fn key_input_does_not_flag_keys_that_are_not_extended() {
        let layout = ForegroundLayout::current();
        let vk = u16::from(b'B');
        // SAFETY: `key_input` fully initialises the `INPUT` it returns.
        let ki = unsafe { key_input(Key::for_vk(vk, layout), false).Anonymous.ki };
        assert_eq!(ki.wVk, vk);
        assert_eq!(ki.wScan, layout.scan_code(vk));
        assert_eq!(ki.dwFlags & KEYEVENTF_EXTENDEDKEY, 0);
    }

    /// Every production path that posts an extended key has to build it with
    /// [`Key::for_vk`] or [`Key::for_usage`], which retain both its scan code
    /// and its extended prefix.
    ///
    /// `Key::plain` refuses that shape in a debug build, so a call site that
    /// skips `for_vk` trips this assertion before it can ship. It is a
    /// `debug_assert!`, so the test is gated on `debug_assertions` too: under
    /// `cargo test --release` the assertion is compiled out and there is
    /// nothing to panic.
    #[test]
    #[cfg(debug_assertions)]
    #[should_panic(expected = "needs its scan code")]
    fn plain_key_refuses_an_extended_virtual_key() {
        let _ = Key::plain(VK_RIGHT);
    }

    /// The control of the #1895 regression test has to be the pre-fix form: the
    /// virtual key with no scan code and no extended flag. `key_input` cannot
    /// produce it, so the control builds its own `INPUT`; if that ever starts
    /// carrying the flag, the control stops proving anything and the guard
    /// below goes quiet.
    #[test]
    fn pre_fix_control_carries_no_flag_and_no_scan_code() {
        // SAFETY: `pre_fix_input` fully initialises the `INPUT` it returns.
        let down = unsafe { pre_fix_input(VK_RIGHT, false).Anonymous.ki };
        assert_eq!(down.wVk, VK_RIGHT);
        assert_eq!(down.wScan, 0);
        assert_eq!(down.dwFlags, 0, "the control must not be flagged");
        // SAFETY: as above.
        let up = unsafe { pre_fix_input(VK_RIGHT, true).Anonymous.ki };
        assert_eq!(up.dwFlags, KEYEVENTF_KEYUP);
    }

    /// One key event as the system-wide keyboard hook saw it.
    #[derive(Clone, Copy, Debug)]
    struct Observed {
        vk: u32,
        scan: u32,
        flags: u32,
        up: bool,
    }

    /// The key events the hook saw, in arrival order.
    static OBSERVED: Mutex<Vec<Observed>> = Mutex::new(Vec::new());

    /// The Shift keys as the keyboard hook reports them: Windows splits the
    /// generic `VK_SHIFT` into the left and the right one, and an injected
    /// generic Shift arrives as the left one.
    const VK_LSHIFT: u16 = 0xA0;
    const VK_RSHIFT: u16 = 0xA1;

    /// Num Lock, from WinUser.h. The backend never injects it in production;
    /// the regression test needs it to put the machine in the state the bug
    /// needs.
    const VK_NUMLOCK: u16 = 0x90;

    /// Windows' low-level keyboard hook: the only way to watch an injected key
    /// without an application window in the way.
    unsafe extern "system" fn keyboard_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if code == HC_ACTION.cast_signed()
            && (wparam == WM_KEYDOWN as WPARAM || wparam == WM_KEYUP as WPARAM)
        {
            // SAFETY: for a keyboard hook with `HC_ACTION`, `lparam` points at a
            // `KBDLLHOOKSTRUCT` that stays valid for the duration of the call.
            let data = unsafe { &*(lparam as *const KBDLLHOOKSTRUCT) };
            let observed = Observed {
                vk: data.vkCode,
                // The hook encodes the `0xe0` prefix in bit `0x200` of the scan
                // code; only the scan code itself is compared here.
                scan: data.scanCode & 0xFF,
                flags: data.flags,
                up: wparam == WM_KEYUP as WPARAM,
            };
            if let Ok(mut events) = OBSERVED.lock() {
                events.push(observed);
            }
        }
        // SAFETY: a null hook handle is what the API expects for a low-level
        // hook.
        unsafe { CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam) }
    }

    /// Drain the message queue so the hook callback runs.
    fn pump_messages() {
        let mut msg = MSG::default();
        // SAFETY: `PeekMessageW` fills `msg` when it returns true.
        while unsafe { PeekMessageW(&raw mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) } != 0 {
            // SAFETY: both calls take the message `PeekMessageW` just filled in.
            unsafe {
                TranslateMessage(&raw const msg);
                DispatchMessageW(&raw const msg);
            }
        }
    }

    /// Whether the event is one of the Shift keys.
    ///
    /// Windows splits the generic `VK_SHIFT` into the left and the right one,
    /// and an injected generic Shift arrives as the left one, so the check has
    /// to cover all three. The hook reports `vkCode` as a `u32`, which is why
    /// the codes are spelled here and not taken from the `u16` constants.
    fn is_shift(vk: u32) -> bool {
        vk == u32::from(VK_SHIFT) || vk == u32::from(VK_LSHIFT) || vk == u32::from(VK_RSHIFT)
    }

    /// Whether the Shift modifier was down when `events[index]` arrived.
    ///
    /// The state comes from the observed key events, not from `GetKeyState`:
    /// the high-order bit of that call reports the calling thread's input
    /// queue, and the test thread owns no focused window, so it does not follow
    /// an injected Shift.
    fn shift_down_at(events: &[Observed], index: usize) -> bool {
        let mut downs = 0usize;
        let mut ups = 0usize;
        for event in &events[..index] {
            if is_shift(event.vk) {
                if event.up {
                    ups += 1;
                } else {
                    downs += 1;
                }
            }
        }
        downs > ups
    }

    /// Whether Num Lock is on - the state the "Shift cancels Num Lock"
    /// behaviour depends on.
    ///
    /// The low-order bit of `GetKeyState` is the toggle state, which the system
    /// keeps globally; the high-order bit is the calling thread's input queue,
    /// which is why it cannot be used to read the Shift modifier.
    fn num_lock_on() -> bool {
        // SAFETY: `GetKeyState` takes a virtual-key code and has no other
        // precondition.
        (unsafe { GetKeyState(i32::from(VK_NUMLOCK)) }.cast_unsigned() & 1) != 0
    }

    /// Put Num Lock where the test needs it and hand the original state back,
    /// so the test leaves the machine the way it found it.
    fn set_num_lock(on: bool) -> bool {
        let original = num_lock_on();
        if original == on {
            return original;
        }
        send_inputs(&[
            key_input(Key::plain(VK_NUMLOCK), false),
            key_input(Key::plain(VK_NUMLOCK), true),
        ]);
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert_eq!(num_lock_on(), on, "could not switch Num Lock");
        original
    }

    /// The pre-fix form: the keyboard `INPUT` this backend built before #1895 -
    /// the virtual key, scan code 0, and no extended flag.
    ///
    /// The production key constructors cannot produce it. The regression
    /// test injects this form as the control, so the assertion below is not
    /// vacuous.
    fn pre_fix_input(vk: u16, key_up: bool) -> INPUT {
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: 0,
                    dwFlags: if key_up { KEYEVENTF_KEYUP } else { 0 },
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        }
    }

    /// Inject `Shift+Right` with the given input builder and return the key
    /// events the hook saw.
    fn inject_shift_right(build: impl Fn(u16, bool) -> INPUT) -> Vec<Observed> {
        OBSERVED.lock().expect("event log poisoned").clear();
        send_inputs(&[build(VK_SHIFT, false), build(VK_RIGHT, false)]);
        for _ in 0..200 {
            pump_messages();
            let seen = OBSERVED.lock().expect("event log poisoned");
            if seen
                .iter()
                .any(|event| event.vk == u32::from(VK_RIGHT) && !event.up)
            {
                break;
            }
            drop(seen);
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        // Let the modifiers go again.
        send_inputs(&[build(VK_RIGHT, true), build(VK_SHIFT, true)]);
        OBSERVED.lock().expect("event log poisoned").clone()
    }

    /// The index of the injected arrow's key-down in `events`.
    fn arrow_index(events: &[Observed]) -> usize {
        events
            .iter()
            .position(|event| event.vk == u32::from(VK_RIGHT) && !event.up)
            .expect("the injected arrow is not in the key event log")
    }

    /// The end-to-end guard for #1895: an injected `Shift+Right` has to reach
    /// the application with the Shift modifier still down.
    ///
    /// Windows releases the Shift around a key it cannot identify by scan code -
    /// the "Shift temporarily cancels Num Lock" behaviour - so the arrow has to
    /// carry the extended prefix the dedicated arrow cluster sends. The test
    /// drives the crate's own injection path and watches the system-wide
    /// keyboard hook, which sees injected keys whether or not an application
    /// window has focus.
    ///
    /// The pre-fix injection runs first, as the control: that form has to lose
    /// the Shift, which is what gives the assertion below its meaning. If
    /// Windows ever stops cancelling the Shift around an unidentified key, the
    /// control fails and the guard needs a rethink.
    ///
    /// The test switches Num Lock on (the behaviour only shows with Num Lock on)
    /// and puts it back afterwards; the injected keys reach whichever window has
    /// focus.
    #[test]
    #[ignore = "sends real keystrokes to the focused window and toggles Num Lock; requires explicit interactive execution"]
    fn extended_key_keeps_the_shift_modifier() {
        let original_num_lock = set_num_lock(true);

        // SAFETY: `SetWindowsHookExW` with a null module handle installs a
        // low-level hook whose callback lives in this process.
        let hook = unsafe {
            SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_hook), std::ptr::null_mut(), 0)
        };
        assert!(!hook.is_null(), "could not install the keyboard hook");

        let layout = ForegroundLayout::current();
        let control = inject_shift_right(pre_fix_input);
        let fixed = inject_shift_right(|vk, up| key_input(Key::for_vk(vk, layout), up));

        // Drop the hook.
        // SAFETY: `hook` came from `SetWindowsHookExW` and is removed once.
        unsafe { UnhookWindowsHookEx(hook) };
        set_num_lock(original_num_lock);

        // The control: the pre-fix injection loses the Shift around the arrow.
        let control_arrow = arrow_index(&control);
        assert!(
            !shift_down_at(&control, control_arrow),
            "the pre-fix injection is expected to lose the shift modifier; if \
             Windows no longer cancels the shift around a key it cannot \
             identify, this control has to go: {control:?}"
        );

        // The guard: the shipped injection keeps it. This is the assertion that
        // fails when the extended flag goes away.
        let fixed_arrow = arrow_index(&fixed);
        assert!(
            shift_down_at(&fixed, fixed_arrow),
            "the shift modifier has to still be down when the arrow arrives: {fixed:?}"
        );
        let arrow = fixed[fixed_arrow];
        assert_ne!(
            arrow.flags & LLKHF_INJECTED,
            0,
            "the arrow has to be the injected one"
        );
        assert_ne!(
            arrow.flags & LLKHF_EXTENDED,
            0,
            "the arrow has to carry the extended bit, or Windows reads it as a keypad key"
        );
        assert_eq!(
            arrow.scan,
            u32::from(layout.scan_code(VK_RIGHT)),
            "the arrow has to carry its scan code"
        );
    }

    #[test]
    fn reset_scroll_quantizer_clears_retained_fractional_residual() {
        use openlogi_core::scroll::ScrollDelta;

        {
            let mut quantizer = super::SCROLL_QUANTIZER.lock().expect("quantizer mutex");
            *quantizer = super::ScrollQuantizer::default();
            // 0.254 * 120.0 = 30.48 -> emits 30 and retains +0.48 residual.
            let step = quantizer.quantize(ScrollDelta::wheel_ticks(0.0, 0.254), 120.0);
            assert_eq!(step.y, 30);
        }

        crate::reset_scroll_quantizer();

        let mut quantizer = super::SCROLL_QUANTIZER.lock().expect("quantizer mutex");
        // 0.004 * 120.0 = 0.48 -> would round to 1 if +0.48 residual remained,
        // and rounds to 0 after reset.
        let after_reset = quantizer.quantize(ScrollDelta::wheel_ticks(0.0, 0.004), 120.0);
        assert_eq!(after_reset.y, 0);
        *quantizer = super::ScrollQuantizer::default();
    }

    #[test]
    fn unicode_type_text_emits_keyeventf_unicode_surrogate_pairs_and_control_keys() {
        use super::{
            INPUT_MOUSE, KEYEVENTF_UNICODE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, VK_RETURN,
            VK_TAB, modified_click_inputs, multi_click_inputs, unicode_text_inputs,
        };
        use openlogi_core::binding::{ModifiedClick, MouseButton};

        let layout = ForegroundLayout::current();
        // U+1D11E MUSICAL SYMBOL G CLEF (surrogate pair 0xD834, 0xDD1E) + CRLF + Tab + 'A'
        let text = "A\r\n\t\u{1D11E}\n";
        let inputs = unicode_text_inputs(text, layout);
        // 'A' (2) + CRLF->Enter (2) + Tab (2) + high surrogate (2) + low surrogate (2) + LF->Enter (2) = 12
        assert_eq!(inputs.len(), 12);

        // 'A' down/up with KEYEVENTF_UNICODE and wVk = 0
        // SAFETY: unicode_text_inputs initializes keyboard INPUTs.
        let a_down = unsafe { inputs[0].Anonymous.ki };
        // SAFETY: unicode_text_inputs initializes keyboard INPUTs.
        let a_up = unsafe { inputs[1].Anonymous.ki };
        assert_eq!(
            (a_down.wVk, a_down.wScan, a_down.dwFlags),
            (0, u16::from(b'A'), KEYEVENTF_UNICODE)
        );
        assert_eq!(
            (a_up.wVk, a_up.wScan, a_up.dwFlags),
            (0, u16::from(b'A'), KEYEVENTF_UNICODE | KEYEVENTF_KEYUP)
        );

        // CRLF -> single VK_RETURN tap, Tab -> VK_TAB tap, plus surrogate pair
        // SAFETY: unicode_text_inputs initializes keyboard INPUTs for all elements.
        let (enter_down, tab_down, hi_down, lo_down) = unsafe {
            (
                inputs[2].Anonymous.ki,
                inputs[4].Anonymous.ki,
                inputs[6].Anonymous.ki,
                inputs[8].Anonymous.ki,
            )
        };
        assert_eq!(enter_down.wVk, VK_RETURN);
        assert_eq!(tab_down.wVk, VK_TAB);
        assert_eq!(
            (hi_down.wVk, hi_down.wScan, hi_down.dwFlags),
            (0, 0xD834, KEYEVENTF_UNICODE)
        );
        assert_eq!(
            (lo_down.wVk, lo_down.wScan, lo_down.dwFlags),
            (0, 0xDD1E, KEYEVENTF_UNICODE)
        );

        // Double-click and modified-click INPUT shapes
        let dbl = multi_click_inputs(MouseButton::Left, 2);
        assert_eq!(dbl.len(), 4);
        assert_eq!(dbl[0].r#type, INPUT_MOUSE);

        let spec = ModifiedClick::new("Ctrl+Shift".parse().expect("valid"), MouseButton::Left);
        let mod_inputs = modified_click_inputs(spec, layout, &ModifiersDown(vec![VK_CONTROL]));
        // Ctrl is already down, so only Shift down + Left down + Left up + Shift up = 4 INPUTs!
        assert_eq!(mod_inputs.len(), 4);
        // SAFETY: first and last are keyboard Shift, middle two are mouse click.
        unsafe {
            assert_eq!(mod_inputs[0].Anonymous.ki.wVk, VK_SHIFT);
            assert_eq!(mod_inputs[1].Anonymous.mi.dwFlags, MOUSEEVENTF_LEFTDOWN);
            assert_eq!(mod_inputs[2].Anonymous.mi.dwFlags, MOUSEEVENTF_LEFTUP);
            assert_eq!(mod_inputs[3].Anonymous.ki.wVk, VK_SHIFT);
            assert_ne!(mod_inputs[3].Anonymous.ki.dwFlags & KEYEVENTF_KEYUP, 0);
        }
    }

    #[test]
    fn modified_click_inputs_holds_modifiers_once_across_single_double_and_triple_clicks() {
        use super::{
            KEYEVENTF_KEYUP, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, VK_CONTROL, VK_SHIFT,
            modified_click_inputs,
        };
        use openlogi_core::binding::{ClickCount, ModifiedClick, MouseButton};

        let layout = ForegroundLayout::current();
        let mods = "Ctrl+Shift".parse().expect("valid modifiers");
        let no_down = ModifiersDown(Vec::new());

        for (count, expected_taps) in [
            (ClickCount::Single, 1_usize),
            (ClickCount::Double, 2_usize),
            (ClickCount::Triple, 3_usize),
        ] {
            let spec = ModifiedClick::with_count(mods, MouseButton::Left, count);
            let inputs = modified_click_inputs(spec, layout, &no_down);
            // 2 modifier downs + (2 * taps) mouse events + 2 reversed modifier ups
            assert_eq!(inputs.len(), 4 + expected_taps * 2);
            // SAFETY: layout of modified_click_inputs is [Ctrl down, Shift down, clicks..., Shift up, Ctrl up].
            unsafe {
                assert_eq!(inputs[0].Anonymous.ki.wVk, VK_CONTROL);
                assert_eq!(inputs[0].Anonymous.ki.dwFlags & KEYEVENTF_KEYUP, 0);
                assert_eq!(inputs[1].Anonymous.ki.wVk, VK_SHIFT);
                assert_eq!(inputs[1].Anonymous.ki.dwFlags & KEYEVENTF_KEYUP, 0);
                for tap in 0..expected_taps {
                    assert_eq!(inputs[2 + tap * 2].Anonymous.mi.dwFlags, MOUSEEVENTF_LEFTDOWN);
                    assert_eq!(inputs[3 + tap * 2].Anonymous.mi.dwFlags, MOUSEEVENTF_LEFTUP);
                }
                let tail = 2 + expected_taps * 2;
                assert_eq!(inputs[tail].Anonymous.ki.wVk, VK_SHIFT);
                assert_ne!(inputs[tail].Anonymous.ki.dwFlags & KEYEVENTF_KEYUP, 0);
                assert_eq!(inputs[tail + 1].Anonymous.ki.wVk, VK_CONTROL);
                assert_ne!(inputs[tail + 1].Anonymous.ki.dwFlags & KEYEVENTF_KEYUP, 0);
            }
        }
    }

    #[test]
    fn brightness_delta_coalescing_clamps_high_frequency_wheel_bursts() {
        assert_eq!(super::coalesce_brightness_delta(0, 10), 10);
        assert_eq!(super::coalesce_brightness_delta(30, 20), 50);
        assert_eq!(super::coalesce_brightness_delta(90, 40), 100);
        assert_eq!(super::coalesce_brightness_delta(-85, -40), -100);
        assert_eq!(super::coalesce_brightness_delta(20, -20), 0);
    }

    #[test]
    fn pan_2d_relative_move_rotate_and_media_seek_appcommands_encode_cleanly() {
        use super::{
            APPCOMMAND_MEDIA_FAST_FORWARD, APPCOMMAND_MEDIA_REWIND, INPUT_MOUSE,
            MOUSEEVENTF_HWHEEL, MOUSEEVENTF_MOVE, MOUSEEVENTF_WHEEL, PAN_2D_WHEEL_SCALE,
            appcommand_lparam, pan_2d_inputs, relative_move_input, rotate_step_inputs,
        };

        assert_eq!(appcommand_lparam(APPCOMMAND_MEDIA_FAST_FORWARD), 49 << 16);
        assert_eq!(appcommand_lparam(APPCOMMAND_MEDIA_REWIND), 50 << 16);

        assert!(relative_move_input(0, 0).is_none());
        let mv = relative_move_input(14, -9).expect("non-zero relative move");
        assert_eq!(mv.r#type, INPUT_MOUSE);
        // SAFETY: `relative_move_input` initializes the `mi` union arm.
        let mi = unsafe { mv.Anonymous.mi };
        assert_eq!((mi.dx, mi.dy, mi.dwFlags), (14, -9, MOUSEEVENTF_MOVE));

        let pan = pan_2d_inputs(10, 5);
        assert_eq!(pan.len(), 2);
        // SAFETY: `pan_2d_inputs` builds two mouse wheel INPUTs.
        let (vert, horiz) = unsafe { (pan[0].Anonymous.mi, pan[1].Anonymous.mi) };
        assert_eq!(vert.dwFlags, MOUSEEVENTF_WHEEL);
        assert_eq!(vert.mouseData.cast_signed(), -5 * PAN_2D_WHEEL_SCALE);
        assert_eq!(horiz.dwFlags, MOUSEEVENTF_HWHEEL);
        assert_eq!(horiz.mouseData.cast_signed(), 10 * PAN_2D_WHEEL_SCALE);

        let layout = ForegroundLayout::current();
        let rot = rotate_step_inputs(true, layout, &ModifiersDown::default());
        assert_eq!(rot.len(), 5);
    }
}
