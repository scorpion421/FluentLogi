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

/// Non-Windows stub: Logi Options+ Windows conflict detection runs on Windows only.
#[cfg(not(target_os = "windows"))]
#[must_use]
pub fn is_logi_options_plus_running() -> bool {
    false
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
