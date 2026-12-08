//! Windows 11 Fluent 2 native integration: DWM Mica backdrop, rounded window
//! corners, immersive dark mode chrome, DWM system accent color, and Windows
//! High Contrast theme queries.

#[cfg(target_os = "windows")]
use std::collections::HashSet;
#[cfg(target_os = "windows")]
use std::sync::{Mutex, OnceLock};

use gpui::{Hsla, Rgba, Window, rgb};
#[cfg(target_os = "windows")]
use gpui::WindowBackgroundAppearance;

/// Default Fluent 2 Light accent (`#005FB8`).
pub const FLUENT_LIGHT_ACCENT_HEX: u32 = 0x0000_5fb8;
/// Default Fluent 2 Dark accent (`#60CDFF`).
pub const FLUENT_DARK_ACCENT_HEX: u32 = 0x0060_cdff;

/// Fluent 2 Light base surfaces for contrast verification.
const FLUENT_LIGHT_BG: u32 = 0x00f3_f3f3;
const FLUENT_LIGHT_CARD: u32 = 0x00ff_ffff;
/// Fluent 2 Dark base surfaces for contrast verification.
const FLUENT_DARK_BG: u32 = 0x0020_2020;
const FLUENT_DARK_CARD: u32 = 0x002c_2c2c;
const FLUENT_DARK_CONTROL: u32 = 0x0032_3232;
const FLUENT_DARK_ON_ACCENT: u32 = 0x0014_1414;

const MIN_TEXT_CONTRAST: f32 = 4.5;

/// Crisp 100% opaque system colors reported by Windows when a High Contrast
/// theme is active (`SPI_GETHIGHCONTRAST` with `HCF_HIGHCONTRASTON`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WindowsContrastColors {
    /// `COLOR_WINDOW` - page and card background.
    pub window: Hsla,
    /// `COLOR_WINDOWTEXT` - primary foreground text.
    pub window_text: Hsla,
    /// `COLOR_HIGHLIGHT` - selected item, active accent, and focus ring fill.
    pub highlight: Hsla,
    /// `COLOR_HIGHLIGHTTEXT` - foreground text drawn over `highlight`.
    pub highlight_text: Hsla,
    /// `COLOR_3DFACE` - resting button and control fill.
    pub button_face: Hsla,
    /// `COLOR_BTNTEXT` - button foreground and crisp control border.
    pub button_text: Hsla,
    /// `COLOR_GRAYTEXT` - secondary and disabled foreground text.
    pub gray_text: Hsla,
}

/// Snapshot of Windows visual preferences affecting Fluent 2 rendering.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WindowsSystemStyle {
    /// Present when a Windows Contrast Theme is enabled.
    pub high_contrast: Option<WindowsContrastColors>,
    /// `HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize\EnableTransparency`.
    pub transparency_enabled: bool,
    /// `HKCU\Software\Microsoft\Windows\DWM\AccentColor` decoded from `0xAABBGGRR`.
    pub accent_color: Option<Rgba>,
}

impl Default for WindowsSystemStyle {
    fn default() -> Self {
        Self {
            high_contrast: None,
            transparency_enabled: true,
            accent_color: None,
        }
    }
}

impl WindowsSystemStyle {
    /// True when Windows permits translucent Mica backdrop materials.
    #[must_use]
    pub const fn mica_permitted(&self) -> bool {
        self.high_contrast.is_none() && self.transparency_enabled
    }
}

/// Accessible primary CTA / selection accent palette derived for Light or Dark mode.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FluentAccentTokens {
    pub primary: Hsla,
    pub primary_hover: Hsla,
    pub primary_active: Hsla,
    pub primary_foreground: Hsla,
}

/// Decode a Win32 `COLORREF` (`0x00BBGGRR`) or DWM `AccentColor` (`0xAABBGGRR`)
/// DWORD into an opaque [`Rgba`].
#[must_use]
pub fn decode_abgr_rgb(abgr: u32) -> Rgba {
    let [r, g, b, _a] = abgr.to_le_bytes();
    Rgba {
        r: f32::from(r) / 255.,
        g: f32::from(g) / 255.,
        b: f32::from(b) / 255.,
        a: 1.,
    }
}

fn relative_luminance(color: Rgba) -> f32 {
    let linear = |c: f32| {
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(color.r) + 0.7152 * linear(color.g) + 0.0722 * linear(color.b)
}

fn wcag_contrast(a: Hsla, b: Hsla) -> f32 {
    let la = relative_luminance(a.to_rgb());
    let lb = relative_luminance(b.to_rgb());
    let (lighter, darker) = if la > lb { (la, lb) } else { (lb, la) };
    (lighter + 0.05) / (darker + 0.05)
}

/// Derive accessible Fluent 2 primary accent tokens for Light or Dark mode from
/// an optional DWM `AccentColor` base color.
///
/// - When `base` is `None`, returns Microsoft Learn's default Fluent 2 Light
///   (`#005FB8`, hover `#0054A3`, active `#004A8F`, text `#FFFFFF`) or Dark
///   (`#60CDFF`, hover `#78D6FF`, active `#4CC2FF`, text `#141414`) ramp.
/// - When `base` is `Some(color)`, preserves its hue while lifting lightness in
///   Dark mode (or deepening in Light mode when too pale) so contrast clears
///   `>= 4.5:1` against `#202020` / `#2C2C2C` / `#323232` (Dark) or `#F3F3F3` /
///   `#FFFFFF` (Light) and against `primary_foreground`.
#[must_use]
pub fn derive_fluent_accent(base: Option<Rgba>, is_dark: bool) -> FluentAccentTokens {
    let Some(base_rgb) = base else {
        return if is_dark {
            FluentAccentTokens {
                primary: rgb(FLUENT_DARK_ACCENT_HEX).into(),
                primary_hover: rgb(0x0078_d6ff).into(),
                primary_active: rgb(0x004c_c2ff).into(),
                primary_foreground: rgb(FLUENT_DARK_ON_ACCENT).into(),
            }
        } else {
            FluentAccentTokens {
                primary: rgb(FLUENT_LIGHT_ACCENT_HEX).into(),
                primary_hover: rgb(0x0000_54a3).into(),
                primary_active: rgb(0x0000_4a8f).into(),
                primary_foreground: Hsla::white(),
            }
        };
    };

    let mut primary: Hsla = base_rgb.into();
    primary.a = 1.;

    if is_dark {
        let canvas_dark: Hsla = rgb(FLUENT_DARK_BG).into();
        let dark_card: Hsla = rgb(FLUENT_DARK_CARD).into();
        let dark_control: Hsla = rgb(FLUENT_DARK_CONTROL).into();
        let on_accent_dark: Hsla = rgb(FLUENT_DARK_ON_ACCENT).into();

        // Keep chromatic accents vibrant when lifted onto charcoal dark surfaces.
        if primary.s > 0.12 && primary.s < 0.65 {
            primary.s = 0.65;
        }
        if primary.l < 0.62 {
            primary.l = 0.62;
        }
        while (wcag_contrast(primary, canvas_dark) < MIN_TEXT_CONTRAST
            || wcag_contrast(primary, dark_card) < MIN_TEXT_CONTRAST
            || wcag_contrast(primary, dark_control) < MIN_TEXT_CONTRAST
            || wcag_contrast(on_accent_dark, primary) < MIN_TEXT_CONTRAST)
            && primary.l + 0.01 <= 0.92
        {
            primary.l += 0.01;
        }

        let primary_foreground = if wcag_contrast(on_accent_dark, primary) >= MIN_TEXT_CONTRAST {
            on_accent_dark
        } else {
            Hsla::black()
        };
        let primary_hover = Hsla {
            l: (primary.l + 0.05).min(0.95),
            ..primary
        };
        let primary_active = Hsla {
            l: (primary.l - 0.04).max(0.45),
            ..primary
        };
        FluentAccentTokens {
            primary,
            primary_hover,
            primary_active,
            primary_foreground,
        }
    } else {
        let light_bg: Hsla = rgb(FLUENT_LIGHT_BG).into();
        let light_card: Hsla = rgb(FLUENT_LIGHT_CARD).into();
        let white = Hsla::white();

        while (wcag_contrast(white, primary) < MIN_TEXT_CONTRAST
            || wcag_contrast(primary, light_bg) < MIN_TEXT_CONTRAST
            || wcag_contrast(primary, light_card) < MIN_TEXT_CONTRAST)
            && primary.l - 0.01 >= 0.12
        {
            primary.l -= 0.01;
        }

        let primary_foreground = if wcag_contrast(white, primary) >= MIN_TEXT_CONTRAST {
            white
        } else {
            Hsla::black()
        };
        let primary_hover = Hsla {
            l: (primary.l - 0.04).max(0.08),
            ..primary
        };
        let primary_active = Hsla {
            l: (primary.l - 0.08).max(0.05),
            ..primary
        };
        FluentAccentTokens {
            primary,
            primary_hover,
            primary_active,
            primary_foreground,
        }
    }
}

/// Query Windows High Contrast, `EnableTransparency`, and DWM `AccentColor`.
#[cfg(target_os = "windows")]
#[must_use]
pub fn query_windows_system_style() -> WindowsSystemStyle {
    let high_contrast = query_high_contrast_colors();
    let transparency_enabled = query_transparency_enabled();
    let accent_color = query_dwm_accent_color();
    WindowsSystemStyle {
        high_contrast,
        transparency_enabled,
        accent_color,
    }
}

/// Non-Windows stub returning default non-contrast preferences.
#[cfg(not(target_os = "windows"))]
#[must_use]
pub fn query_windows_system_style() -> WindowsSystemStyle {
    WindowsSystemStyle {
        high_contrast: None,
        transparency_enabled: false,
        accent_color: None,
    }
}

#[cfg(target_os = "windows")]
#[expect(
    unsafe_code,
    reason = "read-only Win32 SystemParametersInfoW and GetSysColor queries with sized structs"
)]
fn query_high_contrast_colors() -> Option<WindowsContrastColors> {
    use windows_sys::Win32::Graphics::Gdi::{
        COLOR_3DFACE, COLOR_BTNTEXT, COLOR_GRAYTEXT, COLOR_HIGHLIGHT, COLOR_HIGHLIGHTTEXT,
        COLOR_WINDOW, COLOR_WINDOWTEXT, GetSysColor,
    };
    use windows_sys::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SPI_GETHIGHCONTRAST, SystemParametersInfoW,
    };

    let Ok(cb_size) = u32::try_from(std::mem::size_of::<HIGHCONTRASTW>()) else {
        return None;
    };
    let mut hc = HIGHCONTRASTW {
        cbSize: cb_size,
        dwFlags: 0,
        lpszDefaultScheme: std::ptr::null_mut(),
    };
    // SAFETY: `hc` is a writable `HIGHCONTRASTW` with `cbSize` initialized to
    // its exact byte size, valid for the synchronous `SPI_GETHIGHCONTRAST` read.
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            cb_size,
            std::ptr::from_mut(&mut hc).cast(),
            0,
        )
    };
    if ok == 0 || (hc.dwFlags & HCF_HIGHCONTRASTON) == 0 {
        return None;
    }

    let sys_hsla = |index: windows_sys::Win32::Graphics::Gdi::SYS_COLOR_INDEX| -> Hsla {
        // SAFETY: `GetSysColor` is a pure read-only Win32 color table lookup for
        // standard `COLOR_*` indices and returns `0` if an index is unsupported.
        let raw = unsafe { GetSysColor(index) };
        decode_abgr_rgb(raw).into()
    };

    Some(WindowsContrastColors {
        window: sys_hsla(COLOR_WINDOW),
        window_text: sys_hsla(COLOR_WINDOWTEXT),
        highlight: sys_hsla(COLOR_HIGHLIGHT),
        highlight_text: sys_hsla(COLOR_HIGHLIGHTTEXT),
        button_face: sys_hsla(COLOR_3DFACE),
        button_text: sys_hsla(COLOR_BTNTEXT),
        gray_text: sys_hsla(COLOR_GRAYTEXT),
    })
}

#[cfg(target_os = "windows")]
fn query_transparency_enabled() -> bool {
    use winreg::RegKey;
    use winreg::enums::{HKEY_CURRENT_USER, KEY_READ};

    RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey_with_flags(
            r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize",
            KEY_READ,
        )
        .ok()
        .and_then(|key| key.get_value::<u32, _>("EnableTransparency").ok())
        .is_none_or(|value| value != 0)
}

#[cfg(target_os = "windows")]
fn query_dwm_accent_color() -> Option<Rgba> {
    use winreg::RegKey;
    use winreg::enums::{HKEY_CURRENT_USER, KEY_READ};

    RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey_with_flags(r"Software\Microsoft\Windows\DWM", KEY_READ)
        .ok()
        .and_then(|key| key.get_value::<u32, _>("AccentColor").ok())
        .map(decode_abgr_rgb)
}

#[cfg(target_os = "windows")]
fn mica_hwnds() -> &'static Mutex<HashSet<isize>> {
    static HWNDS: OnceLock<Mutex<HashSet<isize>>> = OnceLock::new();
    HWNDS.get_or_init(|| Mutex::new(HashSet::new()))
}

#[cfg(target_os = "windows")]
fn extract_hwnd(window: &Window) -> Option<windows_sys::Win32::Foundation::HWND> {
    use raw_window_handle::RawWindowHandle;

    let handle = raw_window_handle::HasWindowHandle::window_handle(window).ok()?;
    match handle.as_raw() {
        RawWindowHandle::Win32(win32) => {
            Some(win32.hwnd.get() as windows_sys::Win32::Foundation::HWND)
        }
        _ => None,
    }
}

/// Synchronize a window's Win32 DWM attributes (immersive dark mode, rounded
/// corners, and Windows 11 Mica backdrop) with the resolved in-app theme.
///
/// Returns `true` when native DWM Mica is active on `window`, or `false` when
/// the window uses an opaque surface (High Contrast, transparency disabled,
/// custom non-Mica theme, Windows 10, or headless GPUI test windows).
#[cfg(target_os = "windows")]
#[expect(
    unsafe_code,
    reason = "DwmSetWindowAttribute writes typed DWORD attributes to a live borrowed GPUI HWND"
)]
pub fn sync_window_chrome(window: &mut Window, is_dark: bool, mica_eligible: bool) -> bool {
    use windows_sys::Win32::Graphics::Dwm::{
        DWMSBT_MAINWINDOW, DWMSBT_NONE, DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_USE_IMMERSIVE_DARK_MODE,
        DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute,
    };

    let Some(hwnd) = extract_hwnd(window) else {
        return false;
    };

    let style = query_windows_system_style();
    let dword_size = u32::try_from(std::mem::size_of::<i32>()).unwrap_or(4);

    let dark_mode: i32 = i32::from(is_dark);
    // SAFETY: `hwnd` belongs to the live GPUI `Window` borrowed on the UI
    // thread; `dark_mode` is a stack `i32` (BOOL) valid for the synchronous call.
    let _ = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE.cast_unsigned(),
            std::ptr::from_ref(&dark_mode).cast(),
            dword_size,
        )
    };

    let corner_pref: i32 = DWMWCP_ROUND;
    // SAFETY: `hwnd` is live and `corner_pref` is a stack `i32` (`DWMWCP_ROUND`).
    let _ = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE.cast_unsigned(),
            std::ptr::from_ref(&corner_pref).cast(),
            dword_size,
        )
    };

    let want_mica = mica_eligible && style.mica_permitted();
    let backdrop: i32 = if want_mica {
        DWMSBT_MAINWINDOW
    } else {
        DWMSBT_NONE
    };
    // SAFETY: `hwnd` is live and `backdrop` is a stack `i32` (`DWM_SYSTEMBACKDROP_TYPE`).
    // On Windows 10 or Windows 11 21H2 (< build 22621), DWM returns an error
    // HRESULT and we fall back to `WindowBackgroundAppearance::Opaque` so the
    // DirectX swapchain never clears transparent without a DWM Mica backdrop.
    let backdrop_hr = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE.cast_unsigned(),
            std::ptr::from_ref(&backdrop).cast(),
            dword_size,
        )
    };
    let mica_active = want_mica && backdrop_hr >= 0;

    window.set_background_appearance(if mica_active {
        WindowBackgroundAppearance::MicaBackdrop
    } else {
        WindowBackgroundAppearance::Opaque
    });

    let key = hwnd as isize;
    if let Ok(mut set) = mica_hwnds().lock() {
        if mica_active {
            set.insert(key);
        } else {
            set.remove(&key);
        }
    }

    mica_active
}

/// Non-Windows no-op: DWM chrome and Mica exist only on Windows.
#[cfg(not(target_os = "windows"))]
pub fn sync_window_chrome(_window: &mut Window, _is_dark: bool, _mica_eligible: bool) -> bool {
    false
}

/// Whether native Windows 11 DWM Mica is currently active behind `window`.
#[cfg(target_os = "windows")]
#[must_use]
pub fn window_has_mica(window: &Window) -> bool {
    let Some(hwnd) = extract_hwnd(window) else {
        return false;
    };
    let key = hwnd as isize;
    mica_hwnds()
        .lock()
        .is_ok_and(|set| set.contains(&key))
}

/// Non-Windows stub: always `false`.
#[cfg(not(target_os = "windows"))]
#[must_use]
pub fn window_has_mica(_window: &Window) -> bool {
    false
}

/// Whether `exe_name` belongs to Logitech Options+'s background agent, which
/// contends with FluentLogi over HID++ `0x2121` wheel diversions and receiver
/// sessions when both run simultaneously.
#[must_use]
pub fn is_conflicting_logi_process(exe_name: &str) -> bool {
    exe_name.eq_ignore_ascii_case("logioptionsplus_agent.exe")
}

/// Inspect running Windows processes via `CreateToolhelp32Snapshot` and report
/// whether `logioptionsplus_agent.exe` is currently active.
#[cfg(target_os = "windows")]
#[expect(
    unsafe_code,
    reason = "CreateToolhelp32Snapshot / Process32FirstW / Process32NextW read-only process enumeration"
)]
#[must_use]
pub fn is_logi_options_plus_running() -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };

    // SAFETY: `TH32CS_SNAPPROCESS` with PID 0 takes a read-only snapshot of all
    // running processes; the handle is always closed before returning.
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot.is_null() || snapshot == INVALID_HANDLE_VALUE {
        return false;
    }

    let Ok(entry_size) = u32::try_from(std::mem::size_of::<PROCESSENTRY32W>()) else {
        // SAFETY: `snapshot` is a valid snapshot handle from `CreateToolhelp32Snapshot`.
        unsafe { CloseHandle(snapshot) };
        return false;
    };
    let mut entry = PROCESSENTRY32W {
        dwSize: entry_size,
        cntUsage: 0,
        th32ProcessID: 0,
        th32DefaultHeapID: 0,
        th32ModuleID: 0,
        cntThreads: 0,
        th32ParentProcessID: 0,
        pcPriClassBase: 0,
        dwFlags: 0,
        szExeFile: [0; 260],
    };

    let mut found = false;
    // SAFETY: `snapshot` is valid and `entry.dwSize` is initialized to `sizeof(PROCESSENTRY32W)`.
    if unsafe { Process32FirstW(snapshot, &raw mut entry) } != 0 {
        loop {
            let len = entry
                .szExeFile
                .iter()
                .position(|&ch| ch == 0)
                .unwrap_or(entry.szExeFile.len());
            let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
            if is_conflicting_logi_process(&name) {
                found = true;
                break;
            }
            // SAFETY: `snapshot` and `entry` remain valid throughout enumeration.
            if unsafe { Process32NextW(snapshot, &raw mut entry) } == 0 {
                break;
            }
        }
    }

    // SAFETY: `snapshot` is a valid handle returned by `CreateToolhelp32Snapshot`.
    unsafe { CloseHandle(snapshot) };
    found
}

/// CLI flag passed to the elevated child process during an in-app
/// "Restart as Administrator" handoff so it waits for the previous GUI's
/// single-instance lock and replaces any unprivileged background agent.
pub const ELEVATED_RESTART_ARG: &str = "--elevated-restart";

/// CLI flag opting out of automatic startup UAC elevation even when
/// `always_run_as_admin = true` is saved in `config.toml`.
pub const NO_AUTO_ELEVATE_ARG: &str = "--no-auto-elevate";

/// Windows Task Scheduler task name used when the user opts into starting
/// `fluentlogi-agent.exe` with highest privileges at login.
pub const ELEVATED_TASK_NAME: &str = "FluentLogiElevatedAgent";

/// Non-Windows stub: Logi Options+ Windows conflict detection runs on Windows only.
#[cfg(not(target_os = "windows"))]
#[must_use]
pub fn is_logi_options_plus_running() -> bool {
    false
}

/// Whether the current desktop process is running with an elevated Windows
/// Administrator token (`TokenElevation`). Always `false` off Windows.
#[cfg(target_os = "windows")]
#[expect(
    unsafe_code,
    reason = "OpenProcessToken and GetTokenInformation(TokenElevation) on the current process"
)]
#[must_use]
pub fn is_process_elevated() -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::Security::{
        GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: GetCurrentProcess returns a valid pseudo-handle; token is a writable out-pointer.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &raw mut token) } == 0 {
        return false;
    }
    let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
    let mut returned: u32 = 0;
    let Ok(size) = u32::try_from(std::mem::size_of::<TOKEN_ELEVATION>()) else {
        // SAFETY: token was opened by OpenProcessToken.
        unsafe { CloseHandle(token) };
        return false;
    };
    // SAFETY: token is a valid handle and elevation is a properly sized out-buffer.
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenElevation,
            std::ptr::from_mut(&mut elevation).cast(),
            size,
            &raw mut returned,
        )
    };
    // SAFETY: token was opened by OpenProcessToken.
    unsafe { CloseHandle(token) };
    ok != 0 && elevation.TokenIsElevated != 0
}

/// Non-Windows stub: Windows elevation applies only on Windows.
#[cfg(not(target_os = "windows"))]
#[must_use]
pub fn is_process_elevated() -> bool {
    false
}

/// Build the command-line parameters passed to an elevated FluentLogi instance
/// during an in-app "Restart as Administrator" handoff so it waits for the
/// single-instance lock, replaces any unprivileged agent, and opens directly on
/// Settings -> General.
#[must_use]
pub fn elevated_restart_parameters() -> String {
    format!(
        "{ELEVATED_RESTART_ARG} {}",
        openlogi_core::brand::DeeplinkCommand::OpenSettings.to_url()
    )
}

/// Whether `name` identifies a FluentLogi desktop GUI executable.
///
/// Matches exact-case `FluentLogi.exe` (so the lowercase CLI `bin\fluentlogi.exe`
/// is never mistaken for a GUI window process) and case-insensitive
/// `fluentlogi-desktop.exe` for development builds.
#[must_use]
pub fn is_gui_executable_name(name: &str) -> bool {
    name == "FluentLogi.exe" || name.eq_ignore_ascii_case("fluentlogi-desktop.exe")
}

/// Extract the raw Win32 `HWND` integer for `window`, or `0` when unavailable
/// (such as headless test windows).
#[cfg(target_os = "windows")]
#[must_use]
pub fn window_hwnd_raw(window: &Window) -> isize {
    extract_hwnd(window).map_or(0, |hwnd| hwnd as isize)
}

/// Non-Windows stub returning `0`.
#[cfg(not(target_os = "windows"))]
#[must_use]
pub fn window_hwnd_raw(_window: &Window) -> isize {
    0
}

#[cfg(target_os = "windows")]
static ELEVATED_RESTART_IN_FLIGHT: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Launch an elevated copy of the current FluentLogi executable off the UI
/// thread via Win32 `ShellExecuteExW("runas")`, attaching the UAC prompt to
/// `parent_hwnd` and passing [`elevated_restart_parameters`].
///
/// Once Windows approves UAC and starts the elevated child, this process exits
/// immediately via `std::process::exit(0)` so the kernel releases
/// `fluentlogi.lock` in under a millisecond without stalling in GPUI teardown.
/// If the user cancels UAC, the current session stays alive and responsive.
#[cfg(target_os = "windows")]
pub fn request_relaunch_as_administrator(parent_hwnd: isize) {
    use std::sync::atomic::Ordering;

    if ELEVATED_RESTART_IN_FLIGHT
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }

    if let Err(error) = std::thread::Builder::new()
        .name("fluentlogi-uac-relaunch".to_owned())
        .spawn(move || {
            match run_elevated_shell_execute(parent_hwnd) {
                Ok(()) => {
                    crate::services::ipc::mark_suite_quitting();
                    #[expect(
                        clippy::exit,
                        reason = "immediately release fluentlogi.lock after UAC launches the elevated child"
                    )]
                    std::process::exit(0);
                }
                Err(error) => {
                    ELEVATED_RESTART_IN_FLIGHT.store(false, Ordering::Release);
                    tracing::info!(%error, "elevated restart was cancelled or did not launch");
                }
            }
        })
    {
        ELEVATED_RESTART_IN_FLIGHT.store(false, Ordering::Release);
        tracing::warn!(%error, "could not spawn UAC relaunch worker thread");
    }
}

/// Format forwarded command-line arguments for an automatic startup elevation
/// relaunch, prefixing [`ELEVATED_RESTART_ARG`] and quoting arguments that
/// contain spaces or quotes.
#[must_use]
pub fn format_forwarded_elevated_args<I, S>(args: I) -> String
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut parts = vec![ELEVATED_RESTART_ARG.to_owned()];
    for arg in args {
        let value = arg.as_ref();
        if value.is_empty() || value == ELEVATED_RESTART_ARG || value == NO_AUTO_ELEVATE_ARG {
            continue;
        }
        if value.chars().any(char::is_whitespace) || value.contains('"') {
            let escaped = value.replace('"', "\\\"");
            parts.push(format!("\"{escaped}\""));
        } else {
            parts.push(value.to_owned());
        }
    }
    parts.join(" ")
}

/// Request Administrator privileges right at startup when
/// `app_settings.always_run_as_admin` is enabled.
///
/// Returns `true` only after Windows accepts the UAC prompt and launches the
/// elevated child process (so the caller should exit immediately). Returns
/// `false` if already elevated, suppressed via [`NO_AUTO_ELEVATE_ARG`], or if
/// the user declined UAC (letting the current process fall back cleanly to
/// standard-user mode).
#[cfg(target_os = "windows")]
#[must_use]
pub fn try_auto_elevate_on_startup() -> bool {
    if is_process_elevated() {
        return false;
    }
    let forwarded: Vec<String> = std::env::args().skip(1).collect();
    if forwarded
        .iter()
        .any(|arg| arg == ELEVATED_RESTART_ARG || arg == NO_AUTO_ELEVATE_ARG)
    {
        return false;
    }
    let params = format_forwarded_elevated_args(&forwarded);
    match run_elevated_shell_execute_with_params(0, &params) {
        Ok(()) => true,
        Err(error) => {
            tracing::info!(%error, "startup auto-elevation was declined; continuing as standard user");
            false
        }
    }
}

/// Non-Windows stub: Windows UAC elevation applies only on Windows.
#[cfg(not(target_os = "windows"))]
#[must_use]
pub fn try_auto_elevate_on_startup() -> bool {
    false
}

#[cfg(target_os = "windows")]
fn run_elevated_shell_execute(parent_hwnd: isize) -> Result<(), String> {
    let params_text = elevated_restart_parameters();
    run_elevated_shell_execute_with_params(parent_hwnd, &params_text)
}

#[cfg(target_os = "windows")]
#[expect(
    unsafe_code,
    reason = "ShellExecuteExW with the documented 'runas' verb and parent HWND for UAC elevation"
)]
fn run_elevated_shell_execute_with_params(
    parent_hwnd: isize,
    params_text: &str,
) -> Result<(), String> {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::Shell::{SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, ShellExecuteExW};
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let exe = std::env::current_exe().map_err(|error| error.to_string())?;
    let dir_wide = exe
        .parent()
        .map(|parent| wide_null(&parent.to_string_lossy()));
    let verb = wide_null("runas");
    let file = wide_null(&exe.to_string_lossy());
    let params = wide_null(params_text);
    let Ok(cb_size) = u32::try_from(std::mem::size_of::<SHELLEXECUTEINFOW>()) else {
        return Err("invalid SHELLEXECUTEINFOW size".to_owned());
    };

    // SAFETY: zero-initialized SHELLEXECUTEINFOW with cbSize set and live UTF-16 pointers.
    let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    info.cbSize = cb_size;
    info.fMask = SEE_MASK_NOASYNC;
    info.hwnd = parent_hwnd as HWND;
    info.lpVerb = verb.as_ptr();
    info.lpFile = file.as_ptr();
    info.lpParameters = params.as_ptr();
    if let Some(dir) = dir_wide.as_ref() {
        info.lpDirectory = dir.as_ptr();
    }
    info.nShow = SW_SHOWNORMAL;

    // SAFETY: all wide buffers remain alive for the duration of the synchronous ShellExecuteExW call.
    if unsafe { ShellExecuteExW(&raw mut info) } != 0 {
        Ok(())
    } else {
        Err("UAC elevation was cancelled or declined".to_owned())
    }
}

/// Non-Windows stub: elevated relaunch is Windows-only.
#[cfg(not(target_os = "windows"))]
pub fn request_relaunch_as_administrator(_parent_hwnd: isize) {}

/// Terminate any other running FluentLogi desktop GUI processes (excluding the
/// current PID) so an `--elevated-restart` launch cannot stay blocked behind a
/// lingering unprivileged parent window holding `fluentlogi.lock`.
#[cfg(target_os = "windows")]
#[expect(
    unsafe_code,
    reason = "OpenProcess/TerminateProcess/WaitForSingleObject on sibling FluentLogi GUI processes"
)]
pub fn stop_other_gui_processes() {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, TerminateProcess, WaitForSingleObject,
    };

    let current_pid = std::process::id();
    for pid in running_matching_pids(is_gui_executable_name) {
        if pid == current_pid {
            continue;
        }
        // SAFETY: opening a sibling FluentLogi GUI process with terminate + wait rights.
        let handle = unsafe { OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, 0, pid) };
        if !handle.is_null() {
            // SAFETY: handle is a valid process handle owned locally.
            unsafe {
                let _ = TerminateProcess(handle, 0);
                let _ = WaitForSingleObject(handle, 1_000);
                CloseHandle(handle);
            }
        }
    }
}

/// Non-Windows no-op.
#[cfg(not(target_os = "windows"))]
pub fn stop_other_gui_processes() {}

/// Gracefully stop any running `fluentlogi-agent.exe` processes so an elevated
/// GUI launch spawns a fresh elevated agent instead of attaching to an older
/// standard-user instance.
#[cfg(target_os = "windows")]
#[expect(
    unsafe_code,
    reason = "FindWindowW/PostMessageW(WM_CLOSE) and CreateToolhelp32Snapshot process teardown"
)]
pub fn stop_running_agent_processes() {
    use std::time::Duration;
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, TerminateProcess, WaitForSingleObject,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowW, PostMessageW, WM_CLOSE};

    if running_agent_pids().is_empty() {
        return;
    }

    // When the tray icon is enabled, ask the hidden tray window to perform a
    // clean shutdown (removes tray icon and restores HID++ wheel diversions).
    let class_name = wide_null("FluentLogiAgentTray");
    // SAFETY: class_name is NUL-terminated UTF-16.
    let tray_hwnd = unsafe { FindWindowW(class_name.as_ptr(), std::ptr::null()) };
    if !tray_hwnd.is_null() {
        // SAFETY: PostMessageW safely queues WM_CLOSE to the existing tray window.
        unsafe {
            let _ = PostMessageW(tray_hwnd, WM_CLOSE, 0, 0);
        }
        for _ in 0..50 {
            if running_agent_pids().is_empty() {
                std::thread::sleep(Duration::from_millis(150));
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    // Headless agents (`show_in_menu_bar = false`, where no tray window exists)
    // or processes that did not finish `WM_CLOSE` in time are terminated
    // directly, followed by a brief settle pause for named-pipe/lock cleanup.
    for pid in running_agent_pids() {
        // SAFETY: opening a sibling agent process with terminate + wait rights.
        let handle = unsafe { OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, 0, pid) };
        if !handle.is_null() {
            // SAFETY: handle is a valid process handle owned locally.
            unsafe {
                let _ = TerminateProcess(handle, 0);
                let _ = WaitForSingleObject(handle, 2_000);
                CloseHandle(handle);
            }
        }
    }
    std::thread::sleep(Duration::from_millis(150));
}

/// Non-Windows no-op.
#[cfg(not(target_os = "windows"))]
pub fn stop_running_agent_processes() {}

#[cfg(target_os = "windows")]
fn running_agent_pids() -> Vec<u32> {
    let target_exe = format!("{}.exe", openlogi_core::brand::Helper::Agent.executable());
    running_matching_pids(|name| name.eq_ignore_ascii_case(&target_exe))
}

#[cfg(target_os = "windows")]
#[expect(
    unsafe_code,
    reason = "CreateToolhelp32Snapshot / Process32FirstW / Process32NextW read-only enumeration"
)]
fn running_matching_pids(mut predicate: impl FnMut(&str) -> bool) -> Vec<u32> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };

    // SAFETY: read-only process snapshot closed before return.
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot.is_null() || snapshot == INVALID_HANDLE_VALUE {
        return Vec::new();
    }
    let Ok(entry_size) = u32::try_from(std::mem::size_of::<PROCESSENTRY32W>()) else {
        // SAFETY: snapshot is valid.
        unsafe { CloseHandle(snapshot) };
        return Vec::new();
    };
    let mut entry = PROCESSENTRY32W {
        dwSize: entry_size,
        cntUsage: 0,
        th32ProcessID: 0,
        th32DefaultHeapID: 0,
        th32ModuleID: 0,
        cntThreads: 0,
        th32ParentProcessID: 0,
        pcPriClassBase: 0,
        dwFlags: 0,
        szExeFile: [0; 260],
    };

    let mut pids = Vec::new();
    // SAFETY: snapshot and sized entry are valid.
    if unsafe { Process32FirstW(snapshot, &raw mut entry) } != 0 {
        loop {
            let len = entry
                .szExeFile
                .iter()
                .position(|&ch| ch == 0)
                .unwrap_or(entry.szExeFile.len());
            let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
            if predicate(&name) {
                pids.push(entry.th32ProcessID);
            }
            // SAFETY: snapshot and entry remain valid.
            if unsafe { Process32NextW(snapshot, &raw mut entry) } == 0 {
                break;
            }
        }
    }
    // SAFETY: snapshot is valid.
    unsafe { CloseHandle(snapshot) };
    pids
}

/// Build the `schtasks.exe` argument vector for creating or deleting the
/// elevated login task for `fluentlogi-agent.exe`.
pub fn schtasks_args_for_elevated_autostart(
    enabled: bool,
    agent_exe: Option<&std::path::Path>,
) -> Result<Vec<String>, String> {
    if enabled {
        let exe = agent_exe.ok_or_else(|| "could not locate fluentlogi-agent.exe".to_owned())?;
        let task_run = format!("\"{}\"", exe.to_string_lossy());
        Ok(vec![
            "/Create".to_owned(),
            "/F".to_owned(),
            "/TN".to_owned(),
            ELEVATED_TASK_NAME.to_owned(),
            "/SC".to_owned(),
            "ONLOGON".to_owned(),
            "/RL".to_owned(),
            "HIGHEST".to_owned(),
            "/TR".to_owned(),
            task_run,
        ])
    } else {
        Ok(vec![
            "/Delete".to_owned(),
            "/F".to_owned(),
            "/TN".to_owned(),
            ELEVATED_TASK_NAME.to_owned(),
        ])
    }
}

/// Format the `schtasks.exe` parameter string for `ShellExecuteExW("runas")`.
pub fn format_schtasks_parameters(
    enabled: bool,
    agent_exe: Option<&std::path::Path>,
) -> Result<String, String> {
    if enabled {
        let exe = agent_exe.ok_or_else(|| "could not locate fluentlogi-agent.exe".to_owned())?;
        let escaped = exe.to_string_lossy().replace('"', "\\\"");
        Ok(format!(
            "/Create /F /TN {ELEVATED_TASK_NAME} /SC ONLOGON /RL HIGHEST /TR \"\\\"{escaped}\\\"\""
        ))
    } else {
        Ok(format!("/Delete /F /TN {ELEVATED_TASK_NAME}"))
    }
}

/// Whether the Windows Task Scheduler `ONLOGON` `/RL HIGHEST` task for
/// `fluentlogi-agent.exe` is currently registered. Always `false` off Windows.
#[cfg(target_os = "windows")]
#[must_use]
pub fn is_elevated_autostart_enabled() -> bool {
    use std::os::windows::process::CommandExt as _;
    use std::process::{Command, Stdio};

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    Command::new("schtasks.exe")
        .args(["/Query", "/TN", ELEVATED_TASK_NAME])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .is_ok_and(|status| status.success())
}

/// Non-Windows stub: elevated login task is Windows-only.
#[cfg(not(target_os = "windows"))]
#[must_use]
pub fn is_elevated_autostart_enabled() -> bool {
    false
}

/// Create or remove the Windows Task Scheduler `ONLOGON` `/RL HIGHEST` task
/// for `fluentlogi-agent.exe`.
///
/// Runs `schtasks.exe` directly when already elevated, or prompts once via
/// `ShellExecuteExW("runas")` when running as a standard user. On enabling,
/// removes any standard `HKCU\...\Run\FluentLogiAgent` value so the standard
/// Run key cannot race the elevated scheduled task at login.
#[cfg(target_os = "windows")]
#[expect(
    unsafe_code,
    reason = "ShellExecuteExW('runas') and WaitForSingleObject/GetExitCodeProcess for schtasks.exe"
)]
pub fn set_elevated_autostart(enabled: bool) -> Result<(), String> {
    use std::os::windows::process::CommandExt as _;
    use std::process::{Command, Stdio};
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};
    use windows_sys::Win32::UI::Shell::{
        SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let agent_exe = if enabled {
        crate::services::ipc::agent_binary_path()
    } else {
        None
    };

    if is_process_elevated() {
        let args = schtasks_args_for_elevated_autostart(enabled, agent_exe.as_deref())?;
        let output = Command::new("schtasks.exe")
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|error| error.to_string())?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
            return Err(if stderr.is_empty() {
                format!("schtasks.exe exited with {}", output.status)
            } else {
                stderr
            });
        }
    } else {
        let params_text = format_schtasks_parameters(enabled, agent_exe.as_deref())?;
        let verb = wide_null("runas");
        let file = wide_null("schtasks.exe");
        let params = wide_null(&params_text);
        let Ok(cb_size) = u32::try_from(std::mem::size_of::<SHELLEXECUTEINFOW>()) else {
            return Err("invalid SHELLEXECUTEINFOW size".to_owned());
        };
        // SAFETY: zero-initialized SHELLEXECUTEINFOW with cbSize set and live UTF-16 pointers.
        let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
        info.cbSize = cb_size;
        info.fMask = SEE_MASK_NOCLOSEPROCESS;
        info.lpVerb = verb.as_ptr();
        info.lpFile = file.as_ptr();
        info.lpParameters = params.as_ptr();
        info.nShow = SW_HIDE;

        // SAFETY: all referenced wide buffers outlive the ShellExecuteExW call.
        if unsafe { ShellExecuteExW(&raw mut info) } == 0 {
            return Err("UAC elevation was cancelled or failed".to_owned());
        }
        if !info.hProcess.is_null() {
            let mut exit_code: u32 = 1;
            // SAFETY: info.hProcess is a valid handle owned because of SEE_MASK_NOCLOSEPROCESS.
            unsafe {
                let _ = WaitForSingleObject(info.hProcess, 15_000);
                let _ = GetExitCodeProcess(info.hProcess, &raw mut exit_code);
                CloseHandle(info.hProcess);
            }
            if exit_code != 0 {
                return Err(format!("schtasks.exe exited with code {exit_code}"));
            }
        }
    }

    if enabled {
        remove_standard_run_key();
    }
    Ok(())
}

/// Non-Windows stub.
#[cfg(not(target_os = "windows"))]
pub fn set_elevated_autostart(_enabled: bool) -> Result<(), String> {
    Err("elevated login task is only supported on Windows".to_owned())
}

#[cfg(target_os = "windows")]
fn remove_standard_run_key() {
    use winreg::RegKey;
    use winreg::enums::{HKEY_CURRENT_USER, KEY_SET_VALUE};

    if let Ok(run) = RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(
        r"Software\Microsoft\Windows\CurrentVersion\Run",
        KEY_SET_VALUE,
    ) {
        let _ = run.delete_value("FluentLogiAgent");
    }
}

#[cfg(target_os = "windows")]
fn wide_null(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Application window identified by dragging the crosshair target picker onto
/// any desktop window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PickedWindowTarget {
    /// Full executable path (or normalized name when unavailable).
    pub executable_path: String,
    /// Lowercase executable filename (e.g. `antigravity.exe`).
    pub executable_name: String,
    /// Top-level window title, falling back to [`Self::executable_name`].
    pub window_title: String,
    /// True when the target process runs at a higher Windows integrity level
    /// than this FluentLogi process.
    pub elevated_above_self: bool,
}

/// Live events streamed from [`start_window_crosshair_pick`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CrosshairEvent {
    /// Cursor is currently hovering over `Option<PickedWindowTarget>`.
    Hover(Option<PickedWindowTarget>),
    /// Left mouse button was released over the final target.
    Picked(Option<PickedWindowTarget>),
    /// User cancelled picking with Escape.
    Cancelled,
}

/// Whether the native drag-and-drop crosshair window picker is supported on
/// this platform.
#[must_use]
pub const fn crosshair_picker_supported() -> bool {
    cfg!(target_os = "windows")
}

/// Extract a canonical lowercase executable basename from a full Windows path.
#[must_use]
pub fn extract_executable_name(path: &str) -> String {
    let trimmed = path.trim().trim_matches('"');
    let base = trimmed
        .rsplit_once(['\\', '/'])
        .map_or(trimmed, |(_, name)| name);
    base.to_ascii_lowercase()
}

/// Begin an interactive Windows drag-and-drop crosshair pick session on a
/// background thread while the user holds the left mouse button.
///
/// Displays a tiny topmost click-through (`WS_EX_TRANSPARENT`) crosshair
/// indicator centered on the cursor and streams live hovered process info
/// until the left button is released or `Escape` is pressed.
#[cfg(target_os = "windows")]
#[must_use]
pub fn start_window_crosshair_pick() -> std::sync::mpsc::Receiver<CrosshairEvent> {
    let (tx, rx) = std::sync::mpsc::channel();
    let _ = std::thread::Builder::new()
        .name("fluentlogi-crosshair".to_owned())
        .spawn(move || run_windows_crosshair_loop(&tx));
    rx
}

/// Non-Windows stub: immediately reports cancellation.
#[cfg(not(target_os = "windows"))]
#[must_use]
pub fn start_window_crosshair_pick() -> std::sync::mpsc::Receiver<CrosshairEvent> {
    let (tx, rx) = std::sync::mpsc::channel();
    let _ = tx.send(CrosshairEvent::Cancelled);
    rx
}

#[cfg(target_os = "windows")]
#[expect(
    unsafe_code,
    reason = "Win32 layered click-through crosshair overlay and read-only WindowFromPoint/process queries"
)]
fn run_windows_crosshair_loop(tx: &std::sync::mpsc::Sender<CrosshairEvent>) {
    use std::time::Duration;
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, VK_ESCAPE, VK_LBUTTON,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        DestroyWindow, DispatchMessageW, GetCursorPos, HWND_TOPMOST, MSG, PM_REMOVE, PeekMessageW,
        SWP_NOACTIVATE, SWP_SHOWWINDOW, SetWindowPos, TranslateMessage,
    };

    const OVERLAY_SIZE: i32 = 40;
    const HALF_SIZE: i32 = OVERLAY_SIZE / 2;

    let overlay = create_crosshair_overlay_window(OVERLAY_SIZE);
    let mut last_target: Option<PickedWindowTarget> = None;

    loop {
        if !overlay.is_null() {
            // SAFETY: zero-initialized MSG struct for draining overlay paint messages.
            let mut msg: MSG = unsafe { std::mem::zeroed() };
            // SAFETY: overlay is a valid HWND owned by this thread.
            while unsafe { PeekMessageW(&raw mut msg, overlay, 0, 0, PM_REMOVE) } != 0 {
                // SAFETY: standard Win32 message dispatch for the overlay window.
                unsafe {
                    TranslateMessage(&raw const msg);
                    DispatchMessageW(&raw const msg);
                }
            }
        }

        // SAFETY: GetAsyncKeyState is a pure Win32 key-state query.
        let esc_down = (unsafe { GetAsyncKeyState(i32::from(VK_ESCAPE)) }.cast_unsigned() & 0x8000)
            != 0;
        if esc_down {
            if !overlay.is_null() {
                // SAFETY: overlay belongs to this thread.
                unsafe { DestroyWindow(overlay) };
            }
            let _ = tx.send(CrosshairEvent::Cancelled);
            return;
        }

        let mut pt = POINT { x: 0, y: 0 };
        // SAFETY: pt is a live writable out-pointer.
        if unsafe { GetCursorPos(&raw mut pt) } != 0 {
            if !overlay.is_null() {
                // SAFETY: repositions our click-through topmost overlay centered on the cursor.
                unsafe {
                    SetWindowPos(
                        overlay,
                        HWND_TOPMOST,
                        pt.x - HALF_SIZE,
                        pt.y - HALF_SIZE,
                        OVERLAY_SIZE,
                        OVERLAY_SIZE,
                        SWP_NOACTIVATE | SWP_SHOWWINDOW,
                    );
                }
            }
            let current = inspect_window_at_point(pt);
            if current != last_target {
                last_target.clone_from(&current);
                if tx.send(CrosshairEvent::Hover(current)).is_err() {
                    if !overlay.is_null() {
                        // SAFETY: overlay belongs to this thread.
                        unsafe { DestroyWindow(overlay) };
                    }
                    return;
                }
            }
        }

        // SAFETY: GetAsyncKeyState queries the physical left mouse button state.
        let lmb_down = (unsafe { GetAsyncKeyState(i32::from(VK_LBUTTON)) }.cast_unsigned() & 0x8000)
            != 0;
        if !lmb_down {
            if !overlay.is_null() {
                // SAFETY: overlay belongs to this thread.
                unsafe { DestroyWindow(overlay) };
            }
            let _ = tx.send(CrosshairEvent::Picked(last_target));
            return;
        }

        std::thread::sleep(Duration::from_millis(16));
    }
}

#[cfg(target_os = "windows")]
const CROSSHAIR_CHROMAKEY: u32 = 0x00FF_00FF;

#[cfg(target_os = "windows")]
#[expect(
    unsafe_code,
    reason = "registers and creates a 40x40 click-through topmost layered Win32 crosshair window"
)]
fn create_crosshair_overlay_window(size: i32) -> windows_sys::Win32::Foundation::HWND {
    use windows_sys::Win32::Graphics::Gdi::{CreateSolidBrush, HBRUSH};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, LWA_COLORKEY, RegisterClassW, SetLayeredWindowAttributes, WNDCLASSW,
        WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT,
        WS_POPUP,
    };

    static CLASS_REGISTERED: OnceLock<()> = OnceLock::new();
    let class_name = wide_null("FluentLogiCrosshairOverlay");

    // SAFETY: GetModuleHandleW(null) returns this executable's HINSTANCE.
    let hinstance = unsafe { GetModuleHandleW(std::ptr::null()) };
    CLASS_REGISTERED.get_or_init(|| {
        // SAFETY: solid brush for magenta chromakey background.
        let bg_brush: HBRUSH = unsafe { CreateSolidBrush(CROSSHAIR_CHROMAKEY) };
        let wc = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(crosshair_wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance,
            hIcon: std::ptr::null_mut(),
            hCursor: std::ptr::null_mut(),
            hbrBackground: bg_brush,
            lpszMenuName: std::ptr::null(),
            lpszClassName: class_name.as_ptr(),
        };
        // SAFETY: wc is fully initialized and class_name is NUL-terminated.
        unsafe {
            let _ = RegisterClassW(&raw const wc);
        }
    });

    // SAFETY: creates a tiny popup overlay with WS_EX_TRANSPARENT so
    // WindowFromPoint passes straight through to the real target window.
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_LAYERED
                | WS_EX_TRANSPARENT
                | WS_EX_TOPMOST
                | WS_EX_TOOLWINDOW
                | WS_EX_NOACTIVATE,
            class_name.as_ptr(),
            std::ptr::null(),
            WS_POPUP,
            -200,
            -200,
            size,
            size,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            hinstance,
            std::ptr::null(),
        )
    };
    if !hwnd.is_null() {
        // SAFETY: configures magenta chromakey transparency on our newly created layered HWND.
        unsafe {
            let _ = SetLayeredWindowAttributes(hwnd, CROSSHAIR_CHROMAKEY, 255, LWA_COLORKEY);
        }
    }
    hwnd
}

#[cfg(target_os = "windows")]
#[expect(
    unsafe_code,
    reason = "Win32 WndProc painting a crisp GDI crosshair on the chromakey overlay"
)]
unsafe extern "system" fn crosshair_wnd_proc(
    hwnd: windows_sys::Win32::Foundation::HWND,
    msg: u32,
    wparam: windows_sys::Win32::Foundation::WPARAM,
    lparam: windows_sys::Win32::Foundation::LPARAM,
) -> windows_sys::Win32::Foundation::LRESULT {
    use windows_sys::Win32::Graphics::Gdi::{
        BeginPaint, CreatePen, DeleteObject, Ellipse, EndPaint, GetStockObject, LineTo, MoveToEx,
        NULL_BRUSH, PAINTSTRUCT, PS_SOLID, SelectObject,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{DefWindowProcW, WM_PAINT};

    if msg == WM_PAINT {
        // SAFETY: zero-initialized PAINTSTRUCT populated by BeginPaint.
        let mut ps: PAINTSTRUCT = unsafe { std::mem::zeroed() };
        // SAFETY: standard BeginPaint/EndPaint pair for WM_PAINT.
        let hdc = unsafe { BeginPaint(hwnd, &raw mut ps) };
        if !hdc.is_null() {
            // Draw outer dark contrast ring + bright Fluent cyan crosshair so
            // it remains crisp on both light and dark windows.
            // SAFETY: GDI objects created and deleted within this paint cycle.
            unsafe {
                let null_brush = GetStockObject(NULL_BRUSH);
                let old_brush = SelectObject(hdc, null_brush);

                let dark_pen = CreatePen(PS_SOLID, 4, 0x0018_1818);
                let accent_pen = CreatePen(PS_SOLID, 2, 0x00FF_B000); // RGB(0, 176, 255)

                let draw_reticle = |pen| {
                    let old_pen = SelectObject(hdc, pen);
                    let _ = Ellipse(hdc, 8, 8, 32, 32);
                    // Four crosshair arms leaving the center pixel open.
                    let _ = MoveToEx(hdc, 20, 2, std::ptr::null_mut());
                    let _ = LineTo(hdc, 20, 14);
                    let _ = MoveToEx(hdc, 20, 26, std::ptr::null_mut());
                    let _ = LineTo(hdc, 20, 38);
                    let _ = MoveToEx(hdc, 2, 20, std::ptr::null_mut());
                    let _ = LineTo(hdc, 14, 20);
                    let _ = MoveToEx(hdc, 26, 20, std::ptr::null_mut());
                    let _ = LineTo(hdc, 38, 20);
                    let _ = SelectObject(hdc, old_pen);
                };

                draw_reticle(dark_pen);
                draw_reticle(accent_pen);

                let _ = SelectObject(hdc, old_brush);
                let _ = DeleteObject(dark_pen);
                let _ = DeleteObject(accent_pen);
                let _ = EndPaint(hwnd, &raw const ps);
            }
        }
        return 0;
    }

    // SAFETY: forwarding unhandled messages to DefWindowProcW.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

#[cfg(target_os = "windows")]
#[expect(
    unsafe_code,
    reason = "OpenProcessToken and GetTokenInformation(TokenIntegrityLevel) read-only query"
)]
fn query_process_integrity_rid(
    proc_handle: windows_sys::Win32::Foundation::HANDLE,
) -> Result<u32, u32> {
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, HANDLE};
    use windows_sys::Win32::Security::{
        GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TOKEN_MANDATORY_LABEL,
        TOKEN_QUERY, TokenIntegrityLevel,
    };
    use windows_sys::Win32::System::Threading::OpenProcessToken;

    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: proc_handle is valid; token is a writable out-pointer.
    if unsafe { OpenProcessToken(proc_handle, TOKEN_QUERY, &raw mut token) } == 0 {
        // SAFETY: GetLastError has no preconditions.
        return Err(unsafe { GetLastError() });
    }
    let mut needed: u32 = 0;
    // SAFETY: probing required buffer size.
    unsafe {
        let _ = GetTokenInformation(
            token,
            TokenIntegrityLevel,
            std::ptr::null_mut(),
            0,
            &raw mut needed,
        );
    }
    if needed == 0 {
        // SAFETY: token is valid.
        unsafe { CloseHandle(token) };
        return Err(0);
    }
    let mut buf = vec![0u64; usize::try_from(needed).unwrap_or(0).div_ceil(8)];
    let buf_bytes = u32::try_from(buf.len().saturating_mul(8)).unwrap_or(u32::MAX);
    // SAFETY: 8-byte aligned buffer sized for TOKEN_MANDATORY_LABEL.
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenIntegrityLevel,
            buf.as_mut_ptr().cast(),
            buf_bytes,
            &raw mut needed,
        )
    };
    // SAFETY: token is valid.
    unsafe { CloseHandle(token) };
    if ok == 0 {
        // SAFETY: GetLastError has no preconditions.
        return Err(unsafe { GetLastError() });
    }
    // SAFETY: GetTokenInformation succeeded for TokenIntegrityLevel.
    unsafe {
        let label = &*buf.as_ptr().cast::<TOKEN_MANDATORY_LABEL>();
        let sid = label.Label.Sid;
        if sid.is_null() {
            return Err(0);
        }
        let count = *GetSidSubAuthorityCount(sid);
        if count == 0 {
            return Err(0);
        }
        Ok(*GetSidSubAuthority(sid, u32::from(count - 1)))
    }
}

#[cfg(target_os = "windows")]
#[expect(
    unsafe_code,
    reason = "read-only Win32 WindowFromPoint, GetAncestor, GetWindowTextW, and QueryFullProcessImageNameW"
)]
fn inspect_window_at_point(
    pt: windows_sys::Win32::Foundation::POINT,
) -> Option<PickedWindowTarget> {
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ACCESS_DENIED};
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        QueryFullProcessImageNameW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GA_ROOT, GetAncestor, GetWindowTextW, GetWindowThreadProcessId, WindowFromPoint,
    };

    // SAFETY: point is passed by value in screen coordinates.
    let child = unsafe { WindowFromPoint(pt) };
    if child.is_null() {
        return None;
    }
    // SAFETY: child is a valid HWND returned by WindowFromPoint.
    let root = unsafe { GetAncestor(child, GA_ROOT) };
    let hwnd = if root.is_null() { child } else { root };

    let mut pid: u32 = 0;
    // SAFETY: hwnd is a valid HWND; pid is a live writable out-pointer.
    let _ = unsafe { GetWindowThreadProcessId(hwnd, &raw mut pid) };
    if pid == 0 || pid == std::process::id() {
        return None;
    }

    // SAFETY: PROCESS_QUERY_LIMITED_INFORMATION works across Medium -> High
    // integrity boundaries so elevated apps like IDEs can still be picked.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if process.is_null() {
        return None;
    }

    let mut path_buf = [0u16; 1024];
    let mut path_len = u32::try_from(path_buf.len()).unwrap_or(1024);
    // SAFETY: process is valid; path_buf has capacity `path_len`.
    let got_path = unsafe {
        QueryFullProcessImageNameW(process, 0, path_buf.as_mut_ptr(), &raw mut path_len)
    } != 0;

    // SAFETY: GetCurrentProcess returns a pseudo-handle.
    let self_rid = query_process_integrity_rid(unsafe { GetCurrentProcess() }).unwrap_or(0x2000);
    let elevated_above_self = match query_process_integrity_rid(process) {
        Ok(target_rid) => target_rid > self_rid,
        Err(err) => err == ERROR_ACCESS_DENIED,
    };

    // SAFETY: process was opened by OpenProcess above.
    unsafe { CloseHandle(process) };

    if !got_path || path_len == 0 {
        return None;
    }
    let len = usize::try_from(path_len).unwrap_or(0).min(path_buf.len());
    let executable_path = String::from_utf16_lossy(&path_buf[..len]);
    let executable_name = extract_executable_name(&executable_path);
    if executable_name.is_empty() {
        return None;
    }

    let mut title_buf = [0u16; 256];
    // SAFETY: title_buf is writable and hwnd is a live top-level window handle.
    let title_len = unsafe { GetWindowTextW(hwnd, title_buf.as_mut_ptr(), 256) };
    let title = usize::try_from(title_len)
        .ok()
        .filter(|&n| n > 0)
        .map(|n| String::from_utf16_lossy(&title_buf[..n.min(title_buf.len())]))
        .map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| executable_name.clone());

    Some(PickedWindowTarget {
        executable_path,
        executable_name,
        window_title: title,
        elevated_above_self,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conflicting_logi_process_matches_case_insensitively() {
        assert!(is_conflicting_logi_process("logioptionsplus_agent.exe"));
        assert!(is_conflicting_logi_process("LogiOptionsPlus_Agent.EXE"));
        assert!(!is_conflicting_logi_process("fluentlogi-agent.exe"));
        assert!(!is_conflicting_logi_process("explorer.exe"));
    }

    #[test]
    fn elevated_autostart_schtasks_arguments_quote_paths_and_delete_cleanly() {
        let path = std::path::Path::new(r"C:\Program Files\FluentLogi\fluentlogi-agent.exe");
        let create = schtasks_args_for_elevated_autostart(true, Some(path)).expect("create args");
        assert_eq!(
            create,
            vec![
                "/Create",
                "/F",
                "/TN",
                ELEVATED_TASK_NAME,
                "/SC",
                "ONLOGON",
                "/RL",
                "HIGHEST",
                "/TR",
                r#""C:\Program Files\FluentLogi\fluentlogi-agent.exe""#,
            ]
        );
        let create_params =
            format_schtasks_parameters(true, Some(path)).expect("create parameter string");
        assert!(create_params.contains("/RL HIGHEST"), "{create_params}");
        assert!(
            create_params.contains(r#"\"C:\Program Files\FluentLogi\fluentlogi-agent.exe\""#),
            "{create_params}"
        );

        let delete = schtasks_args_for_elevated_autostart(false, None).expect("delete args");
        assert_eq!(delete, vec!["/Delete", "/F", "/TN", ELEVATED_TASK_NAME]);
        let delete_params =
            format_schtasks_parameters(false, None).expect("delete parameter string");
        assert_eq!(delete_params, format!("/Delete /F /TN {ELEVATED_TASK_NAME}"));

        let _ = schtasks_args_for_elevated_autostart(true, None).unwrap_err();
        let _ = is_process_elevated();
    }

    #[test]
    fn elevated_restart_parameters_include_flag_and_settings_deeplink() {
        assert_eq!(
            elevated_restart_parameters(),
            "--elevated-restart fluentlogi://open-settings"
        );
        assert_eq!(
            format_forwarded_elevated_args(["fluentlogi://open-settings", "with space"]),
            "--elevated-restart fluentlogi://open-settings \"with space\""
        );
    }

    #[test]
    fn gui_executable_matcher_distinguishes_gui_from_cli_and_agent() {
        assert!(is_gui_executable_name("FluentLogi.exe"));
        assert!(is_gui_executable_name("fluentlogi-desktop.exe"));
        assert!(is_gui_executable_name("FLUENTLOGI-DESKTOP.EXE"));
        assert!(!is_gui_executable_name("fluentlogi.exe"));
        assert!(!is_gui_executable_name("fluentlogi-agent.exe"));
        assert!(!is_gui_executable_name("fluentlogi-overlay.exe"));
    }

    #[test]
    fn extract_executable_name_normalizes_windows_paths() {
        assert_eq!(
            extract_executable_name(r"C:\Program Files\Antigravity\Antigravity.exe"),
            "antigravity.exe"
        );
        assert_eq!(extract_executable_name("  \"Code.EXE\"  "), "code.exe");
    }

    #[test]
    fn dwm_abgr_accent_color_decodes_to_expected_rgb() {
        // Windows DWM stores `#0078D4` as `0xFFD47800` (`0xAABBGGRR`).
        let decoded = decode_abgr_rgb(0xFFD4_7800);
        let expected: Rgba = rgb(0x0000_78d4);
        assert!((decoded.r - expected.r).abs() < 1e-6);
        assert!((decoded.g - expected.g).abs() < 1e-6);
        assert!((decoded.b - expected.b).abs() < 1e-6);
        assert!((decoded.a - 1.0).abs() < f32::EPSILON);
    }

    #[test]
    fn derived_accents_clear_fluent_light_and_dark_contrast_floors() {
        let light_bg: Hsla = rgb(FLUENT_LIGHT_BG).into();
        let light_card: Hsla = rgb(FLUENT_LIGHT_CARD).into();
        let dark_bg: Hsla = rgb(FLUENT_DARK_BG).into();
        let dark_card: Hsla = rgb(FLUENT_DARK_CARD).into();
        let dark_control: Hsla = rgb(FLUENT_DARK_CONTROL).into();

        // Check fallback defaults (`None`) as well as custom DWM accents:
        // Windows blue (`#0078D4`), deep navy (`#002050`), bright gold (`#FFB900`),
        // and plum (`#881798`).
        let samples = [
            None,
            Some(decode_abgr_rgb(0xFFD4_7800)),
            Some(rgb(0x0000_2050)),
            Some(rgb(0x00ff_b900)),
            Some(rgb(0x0088_1798)),
        ];

        for sample in samples {
            let light = derive_fluent_accent(sample, false);
            assert!(
                wcag_contrast(light.primary_foreground, light.primary) >= MIN_TEXT_CONTRAST,
                "light primary foreground contrast failed for {sample:?}"
            );
            assert!(
                wcag_contrast(light.primary, light_bg) >= 3.0
                    && wcag_contrast(light.primary, light_card) >= 3.0,
                "light primary surface contrast failed for {sample:?}"
            );

            let dark = derive_fluent_accent(sample, true);
            assert!(
                wcag_contrast(dark.primary_foreground, dark.primary) >= MIN_TEXT_CONTRAST,
                "dark primary foreground contrast failed for {sample:?}"
            );
            assert!(
                wcag_contrast(dark.primary, dark_bg) >= MIN_TEXT_CONTRAST
                    && wcag_contrast(dark.primary, dark_card) >= MIN_TEXT_CONTRAST
                    && wcag_contrast(dark.primary, dark_control) >= MIN_TEXT_CONTRAST,
                "dark lifted accent failed >= 4.5:1 on charcoal surfaces for {sample:?}"
            );
        }
    }

    #[test]
    fn mica_is_disabled_under_high_contrast_or_when_transparency_is_off() {
        let normal = WindowsSystemStyle {
            high_contrast: None,
            transparency_enabled: true,
            accent_color: None,
        };
        assert!(normal.mica_permitted());

        let opaque_pref = WindowsSystemStyle {
            transparency_enabled: false,
            ..normal
        };
        assert!(!opaque_pref.mica_permitted());

        let black = Hsla::black();
        let white = Hsla::white();
        let contrast_on = WindowsSystemStyle {
            high_contrast: Some(WindowsContrastColors {
                window: black,
                window_text: white,
                highlight: rgb(0x001a_ebff).into(),
                highlight_text: black,
                button_face: black,
                button_text: white,
                gray_text: rgb(0x003f_f23f).into(),
            }),
            transparency_enabled: true,
            accent_color: None,
        };
        assert!(!contrast_on.mica_permitted());
    }

    #[test]
    fn host_system_style_query_returns_opaque_colors_when_present() {
        let style = query_windows_system_style();
        if let Some(accent) = style.accent_color {
            assert!((accent.a - 1.0).abs() < f32::EPSILON);
        }
        if let Some(hc) = style.high_contrast {
            assert!((hc.window.a - 1.0).abs() < f32::EPSILON);
            assert!((hc.window_text.a - 1.0).abs() < f32::EPSILON);
            assert!((hc.highlight.a - 1.0).abs() < f32::EPSILON);
        }
    }
}
