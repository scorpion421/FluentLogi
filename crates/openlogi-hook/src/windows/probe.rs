//! Flow's pointer and display queries on Windows.
//!
//! Every query and cursor warp promotes the calling thread to
//! `DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2` for the duration of the Win32
//! call so `GetCursorPos`, `GetMonitorInfoW`, and `SetCursorPos` operate in one
//! unvirtualized physical-pixel virtual-screen space across mixed-DPI monitors.
#![expect(
    unsafe_code,
    reason = "Win32 cursor, DPI awareness, and monitor queries"
)]

use std::io;
use std::ptr;
use std::sync::OnceLock;

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, HANDLE, HWND, LPARAM, POINT, RECT, TRUE,
};
use windows_sys::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO,
    MonitorFromWindow,
};
use windows_sys::Win32::Security::{
    GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
    QueryFullProcessImageNameW,
};
use windows_sys::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    VK_CONTROL, VK_LBUTTON, VK_LWIN, VK_MBUTTON, VK_MENU, VK_RBUTTON, VK_RWIN, VK_SHIFT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GWL_STYLE, GetClassNameW, GetCursorPos, GetDesktopWindow, GetForegroundWindow, GetShellWindow,
    GetWindowLongW, GetWindowRect, GetWindowThreadProcessId, SetCursorPos, WS_CAPTION,
    WS_THICKFRAME,
};
use windows_sys::core::BOOL;

use super::hook::key_held;
use crate::{DesktopPoint, DisplayBounds, KeyModifiers, PointerState, WarpError};

/// Temporarily switches the calling thread to `PerMonitorV2` DPI awareness and
/// restores the prior thread context on drop.
///
/// Without `PerMonitorV2`, an unaware or system-DPI worker thread receives
/// virtualized coordinates from `GetCursorPos` and `GetMonitorInfoW`, which can
/// introduce gaps or seam jumps between monitors running at different scale
/// factors (for example `3840x2160 @ 150%` beside `2560x1440 @ 100%`).
struct ThreadDpiGuard {
    previous: DPI_AWARENESS_CONTEXT,
}

impl ThreadDpiGuard {
    fn per_monitor_v2() -> Self {
        // SAFETY: `DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2` is a constant
        // pseudo-handle accepted on any thread; returns the previous context or
        // null on failure.
        let previous =
            unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        Self { previous }
    }
}

impl Drop for ThreadDpiGuard {
    fn drop(&mut self) {
        if !self.previous.is_null() {
            // SAFETY: `self.previous` is the non-null context handle just
            // returned by `SetThreadDpiAwarenessContext` on this thread.
            unsafe {
                SetThreadDpiAwarenessContext(self.previous);
            }
        }
    }
}

struct CachedForegroundWindow {
    hwnd: isize,
    elevated: bool,
    exe_name: Option<String>,
}

/// The Windows probe. Caches foreground-window process facts by `HWND` so
/// pointer sampling allocates nothing during continuous mouse motion.
#[derive(Default)]
pub(crate) struct Probe {
    cached_fg: Option<CachedForegroundWindow>,
}

impl Probe {
    #[expect(
        clippy::unnecessary_wraps,
        reason = "the probe API is the same on every platform; X11 can fail to connect"
    )]
    pub(crate) fn connect() -> Option<Self> {
        Some(Self::default())
    }

    pub(crate) fn state(&mut self) -> Option<PointerState> {
        let _dpi = ThreadDpiGuard::per_monitor_v2();
        let mut point = POINT { x: 0, y: 0 };
        // SAFETY: `point` is a live, writable `POINT` for the whole call.
        if unsafe { GetCursorPos(&raw mut point) } == 0 {
            return None;
        }
        let mouse_button_down =
            key_held(VK_LBUTTON) || key_held(VK_RBUTTON) || key_held(VK_MBUTTON);
        let (foreground_elevated, foreground_fullscreen, foreground_exe) =
            self.inspect_foreground_window();
        Some(PointerState {
            position: DesktopPoint {
                x: f64::from(point.x),
                y: f64::from(point.y),
            },
            modifiers: KeyModifiers {
                shift: key_held(VK_SHIFT),
                control: key_held(VK_CONTROL),
                option: key_held(VK_MENU),
                command: key_held(VK_LWIN) || key_held(VK_RWIN),
            },
            mouse_button_down,
            foreground_elevated,
            foreground_fullscreen,
            foreground_exe,
        })
    }

    fn inspect_foreground_window(&mut self) -> (bool, bool, Option<String>) {
        // SAFETY: Read-only Win32 window handle query.
        let hwnd: HWND = unsafe { GetForegroundWindow() };
        if hwnd.is_null() {
            return (false, false, None);
        }
        // SAFETY: Read-only comparison against standard desktop/shell HWNDs.
        if hwnd == unsafe { GetDesktopWindow() } || hwnd == unsafe { GetShellWindow() } {
            return (false, false, None);
        }
        if is_desktop_shell_class(hwnd) {
            return (false, false, None);
        }

        let hwnd_key = hwnd as isize;
        let (elevated, exe_name) = match &self.cached_fg {
            Some(cached) if cached.hwnd == hwnd_key => (cached.elevated, cached.exe_name.clone()),
            _ => {
                let (target_elevated, exe_name) = query_window_process_facts(hwnd);
                let uipi_isolated = target_elevated && !current_process_is_elevated();
                self.cached_fg = Some(CachedForegroundWindow {
                    hwnd: hwnd_key,
                    elevated: uipi_isolated,
                    exe_name: exe_name.clone(),
                });
                (uipi_isolated, exe_name)
            }
        };

        let fullscreen = is_borderless_fullscreen(hwnd);
        (elevated, fullscreen, exe_name)
    }

    #[expect(
        clippy::unused_self,
        reason = "the probe API is the same on every platform; X11 needs its connection here"
    )]
    pub(crate) fn displays(&mut self) -> Vec<DisplayBounds> {
        let _dpi = ThreadDpiGuard::per_monitor_v2();
        enumerate_monitor_rects().into_iter().map(bounds).collect()
    }

    #[expect(
        clippy::unused_self,
        reason = "the probe API is the same on every platform; X11 needs its connection here"
    )]
    pub(crate) fn warp(&mut self, to: DesktopPoint) -> Result<(), WarpError> {
        let _dpi = ThreadDpiGuard::per_monitor_v2();
        let monitors = enumerate_monitor_rects();
        let target = clamp_warp_target(to, &monitors).ok_or(WarpError::OutsideDisplays)?;
        // SAFETY: `SetCursorPos` takes physical screen coordinates by value.
        if unsafe { SetCursorPos(target.x, target.y) } == 0 {
            return Err(WarpError::Rejected(io::Error::last_os_error()));
        }
        Ok(())
    }
}

fn enumerate_monitor_rects() -> Vec<RECT> {
    let mut monitors: Vec<RECT> = Vec::new();
    // SAFETY: `collect_monitor` runs synchronously inside this call, and
    // `monitors` outlives it; the callback is the only user of the pointer.
    let listed = unsafe {
        EnumDisplayMonitors(
            ptr::null_mut(),
            ptr::null(),
            Some(collect_monitor),
            (&raw mut monitors) as LPARAM,
        )
    };
    if listed == 0 {
        return Vec::new();
    }
    monitors
}

/// `EnumDisplayMonitors` callback: append one monitor's physical `rcMonitor`
/// to the `Vec<RECT>` that `data` points to. A monitor that disappears during
/// enumeration or reports degenerate bounds is skipped.
unsafe extern "system" fn collect_monitor(
    monitor: HMONITOR,
    _dc: HDC,
    _clip: *mut RECT,
    data: LPARAM,
) -> BOOL {
    // SAFETY: `data` is the `&raw mut Vec<RECT>` passed by
    // `enumerate_monitor_rects`; that vector is alive and uniquely borrowed.
    let monitors = unsafe { &mut *(data as *mut Vec<RECT>) };
    let Ok(size) = u32::try_from(size_of::<MONITORINFO>()) else {
        return TRUE;
    };
    let mut info = MONITORINFO {
        cbSize: size,
        ..MONITORINFO::default()
    };
    // SAFETY: `monitor` comes from the enumeration and `info` has `cbSize` set.
    if unsafe { GetMonitorInfoW(monitor, &raw mut info) } != 0
        && is_valid_monitor_rect(info.rcMonitor)
    {
        monitors.push(info.rcMonitor);
    }
    TRUE
}

const fn is_valid_monitor_rect(rect: RECT) -> bool {
    rect.right > rect.left && rect.bottom > rect.top
}

fn bounds(rect: RECT) -> DisplayBounds {
    DisplayBounds {
        x: f64::from(rect.left),
        y: f64::from(rect.top),
        width: f64::from(rect.right) - f64::from(rect.left),
        height: f64::from(rect.bottom) - f64::from(rect.top),
    }
}

/// Resolves `to` against `monitors` and clamps the rounded physical pixel
/// coordinate inside `[left, right - 1] x [top, bottom - 1]` of the containing
/// display so fractional points near a shared seam never round across onto the
/// adjacent display or off-screen.
fn clamp_warp_target(to: DesktopPoint, monitors: &[RECT]) -> Option<POINT> {
    let rect = monitors
        .iter()
        .copied()
        .filter(|rect| is_valid_monitor_rect(*rect))
        .find(|rect| bounds(*rect).contains(to))?;
    Some(POINT {
        x: screen_pixel(to.x).clamp(rect.left, rect.right - 1),
        y: screen_pixel(to.y).clamp(rect.top, rect.bottom - 1),
    })
}

/// The nearest virtual-screen pixel, which Win32 carries as an `i32`.
#[expect(
    clippy::cast_possible_truncation,
    reason = "the rounded value is clamped to the i32 range before conversion"
)]
fn screen_pixel(coordinate: f64) -> i32 {
    coordinate
        .round()
        .clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32
}

fn is_desktop_shell_class(hwnd: HWND) -> bool {
    let mut class_buf = [0_u16; 64];
    // SAFETY: `class_buf` is stack-allocated with capacity 64 u16 units.
    let len = unsafe { GetClassNameW(hwnd, class_buf.as_mut_ptr(), 64) };
    if len <= 0 {
        return false;
    }
    let Ok(len) = usize::try_from(len) else {
        return false;
    };
    let class_name = String::from_utf16_lossy(&class_buf[..len.min(class_buf.len())]);
    matches!(
        class_name.as_str(),
        "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
    )
}

fn is_borderless_fullscreen(hwnd: HWND) -> bool {
    // SAFETY: `GetWindowLongW` reads window style bits without side effects.
    let style = unsafe { GetWindowLongW(hwnd, GWL_STYLE) };
    #[expect(
        clippy::cast_sign_loss,
        reason = "Win32 window styles are 32-bit bitmasks returned as signed i32"
    )]
    let style_bits = style as u32;
    if (style_bits & (WS_CAPTION | WS_THICKFRAME)) != 0 {
        return false;
    }
    let mut win_rect = RECT::default();
    // SAFETY: `win_rect` is a valid writable `RECT`.
    if unsafe { GetWindowRect(hwnd, &raw mut win_rect) } == 0 || !is_valid_monitor_rect(win_rect) {
        return false;
    }
    // SAFETY: `MonitorFromWindow` returns the nearest monitor handle for `hwnd`.
    let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    if monitor.is_null() {
        return false;
    }
    let Ok(cb_size) = u32::try_from(size_of::<MONITORINFO>()) else {
        return false;
    };
    let mut info = MONITORINFO {
        cbSize: cb_size,
        ..MONITORINFO::default()
    };
    // SAFETY: `monitor` is non-null and `info.cbSize` is initialized.
    if unsafe { GetMonitorInfoW(monitor, &raw mut info) } == 0 {
        return false;
    }
    let mon = info.rcMonitor;
    win_rect.left <= mon.left
        && win_rect.top <= mon.top
        && win_rect.right >= mon.right
        && win_rect.bottom >= mon.bottom
}

fn current_process_is_elevated() -> bool {
    static SELF_ELEVATED: OnceLock<bool> = OnceLock::new();
    *SELF_ELEVATED.get_or_init(|| {
        // SAFETY: `GetCurrentProcess` returns a pseudo-handle requiring no close.
        let current = unsafe { GetCurrentProcess() };
        process_handle_is_elevated(current)
    })
}

fn process_handle_is_elevated(process: HANDLE) -> bool {
    let mut token: HANDLE = ptr::null_mut();
    // SAFETY: `token` is a valid writable handle slot.
    if unsafe { OpenProcessToken(process, TOKEN_QUERY, &raw mut token) } == 0 || token.is_null() {
        return false;
    }
    let mut elevation = TOKEN_ELEVATION::default();
    let mut ret_len: u32 = 0;
    let Ok(buf_size) = u32::try_from(size_of::<TOKEN_ELEVATION>()) else {
        // SAFETY: `token` was opened by `OpenProcessToken` above.
        unsafe {
            CloseHandle(token);
        }
        return false;
    };
    // SAFETY: `elevation` is a writable `TOKEN_ELEVATION` of size `buf_size`.
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenElevation,
            (&raw mut elevation).cast(),
            buf_size,
            &raw mut ret_len,
        )
    };
    // SAFETY: `token` was opened by `OpenProcessToken` above.
    unsafe {
        CloseHandle(token);
    }
    ok != 0 && elevation.TokenIsElevated != 0
}

fn query_window_process_facts(hwnd: HWND) -> (bool, Option<String>) {
    let mut pid: u32 = 0;
    // SAFETY: `pid` is a valid writable `u32`.
    let _ = unsafe { GetWindowThreadProcessId(hwnd, &raw mut pid) };
    if pid == 0 {
        return (false, None);
    }
    // SAFETY: Opening with `PROCESS_QUERY_LIMITED_INFORMATION` is read-only.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if process.is_null() {
        let denied =
            io::Error::last_os_error().raw_os_error() == i32::try_from(ERROR_ACCESS_DENIED).ok();
        return (denied, None);
    }
    let elevated = process_handle_is_elevated(process);
    let mut path_buf = [0_u16; 512];
    let mut len: u32 = 512;
    // SAFETY: `path_buf` holds `len` writable u16 code units.
    let named =
        unsafe { QueryFullProcessImageNameW(process, 0, path_buf.as_mut_ptr(), &raw mut len) };
    // SAFETY: `process` is a valid handle returned by `OpenProcess`.
    unsafe {
        CloseHandle(process);
    }
    let exe_name = if named != 0 && (len as usize) <= path_buf.len() {
        let full = String::from_utf16_lossy(&path_buf[..len as usize]);
        full.rsplit(['\\', '/'])
            .next()
            .filter(|base| !base.is_empty())
            .map(str::to_owned)
    } else {
        None
    };
    (elevated, exe_name)
}

#[cfg(test)]
mod tests {
    use std::thread;

    use windows_sys::Win32::Foundation::{POINT, RECT};
    use windows_sys::Win32::UI::HiDpi::{
        AreDpiAwarenessContextsEqual, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        DPI_AWARENESS_CONTEXT_UNAWARE, GetThreadDpiAwarenessContext, SetThreadDpiAwarenessContext,
    };

    use super::{ThreadDpiGuard, bounds, clamp_warp_target, screen_pixel};
    use crate::{DesktopPoint, DisplayBounds};

    #[test]
    fn a_monitor_left_of_the_primary_keeps_its_negative_origin() {
        let rect = RECT {
            left: -2560,
            top: -200,
            right: 0,
            bottom: 1240,
        };

        assert_eq!(
            bounds(rect),
            DisplayBounds {
                x: -2560.0,
                y: -200.0,
                width: 2560.0,
                height: 1440.0,
            }
        );
    }

    #[test]
    fn screen_pixels_round_and_saturate() {
        assert_eq!(screen_pixel(-1279.5), -1280);
        assert_eq!(screen_pixel(1e12), i32::MAX);
        assert_eq!(screen_pixel(f64::NAN), 0);
    }

    fn pt(point: Option<POINT>) -> Option<(i32, i32)> {
        point.map(|point| (point.x, point.y))
    }

    #[test]
    fn mixed_dpi_physical_bounds_clamp_inside_each_display_inclusive_max_pixel() {
        // Primary: 3840x2160 @ 150%; secondary on the right: 2560x1440 @ 100%;
        // tertiary on the left: 1920x1080 @ 125% vertically offset.
        let primary = RECT {
            left: 0,
            top: 0,
            right: 3840,
            bottom: 2160,
        };
        let secondary = RECT {
            left: 3840,
            top: 0,
            right: 6400,
            bottom: 1440,
        };
        let left_tertiary = RECT {
            left: -1920,
            top: 240,
            right: 0,
            bottom: 1320,
        };
        let layout = [primary, secondary, left_tertiary];

        // Primary and secondary share an exact physical seam at x = 3840.
        assert_eq!(
            bounds(primary).x + bounds(primary).width,
            bounds(secondary).x
        );

        // Fractional coordinates near `width` / `height` clamp to `width - 1`
        // and `height - 1` rather than rounding onto `x = 3840` or `y = 2160`.
        assert_eq!(
            pt(clamp_warp_target(
                DesktopPoint {
                    x: 3839.8,
                    y: 2159.9
                },
                &layout
            )),
            Some((3839, 2159))
        );

        // Entry on the secondary display's left edge stays at x = 3840 and
        // clamps its bottom edge to `1440 - 1 = 1439`.
        assert_eq!(
            pt(clamp_warp_target(
                DesktopPoint {
                    x: 3840.0,
                    y: 1439.7
                },
                &layout
            )),
            Some((3840, 1439))
        );

        // Negative-origin monitor to the left clamps `-0.1` to `-1` instead of
        // rounding across `x = 0` onto the primary display.
        assert_eq!(
            pt(clamp_warp_target(
                DesktopPoint { x: -0.1, y: 1319.6 },
                &layout
            )),
            Some((-1, 1319))
        );

        // Dead zone below the shorter secondary monitor is rejected cleanly.
        assert_eq!(
            pt(clamp_warp_target(
                DesktopPoint {
                    x: 4200.0,
                    y: 1800.0
                },
                &layout
            )),
            None
        );
    }

    #[test]
    fn degenerate_monitor_rects_are_skipped_without_underflow() {
        let empty = RECT {
            left: 100,
            top: 100,
            right: 100,
            bottom: 500,
        };
        let inverted = RECT {
            left: 200,
            top: 500,
            right: 100,
            bottom: 100,
        };
        assert_eq!(
            pt(clamp_warp_target(
                DesktopPoint { x: 100.0, y: 200.0 },
                &[empty, inverted]
            )),
            None
        );
    }

    #[test]
    fn thread_dpi_guard_activates_per_monitor_v2_and_restores_prior_context() {
        thread::spawn(|| {
            // SAFETY: setting the fresh test thread to UNAWARE uses a built-in
            // constant context handle and affects only this throwaway thread.
            let prev = unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_UNAWARE) };
            assert!(!prev.is_null());

            {
                let _guard = ThreadDpiGuard::per_monitor_v2();
                // SAFETY: querying and comparing thread DPI awareness contexts
                // reads thread-local metadata with no pointer aliasing.
                let active_is_pmv2 = unsafe {
                    AreDpiAwarenessContextsEqual(
                        GetThreadDpiAwarenessContext(),
                        DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
                    )
                };
                assert_ne!(active_is_pmv2, 0);
            }

            // SAFETY: as above, read-only comparison on this test thread.
            let restored_is_unaware = unsafe {
                AreDpiAwarenessContextsEqual(
                    GetThreadDpiAwarenessContext(),
                    DPI_AWARENESS_CONTEXT_UNAWARE,
                )
            };
            assert_ne!(restored_is_unaware, 0);
        })
        .join()
        .expect("DPI test thread succeeds");
    }
}
