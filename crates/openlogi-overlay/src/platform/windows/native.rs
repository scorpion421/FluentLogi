//! The Win32 boundary: sample once, establish the HWND's target DPI while it
//! is still a 1px bootstrap, then place the window without activating it, so
//! that no later click activates it either. The ring and the notice share
//! both halves; only their final geometry differs.

use anyhow::{Context as _, Result, ensure};
use gpui::{App, Bounds, DevicePixels, DisplayId, Pixels, Point, Size, Window, point, size};
use raw_window_handle::{HasWindowHandle as _, RawWindowHandle};
use tracing::{debug, warn};
use windows_sys::Win32::Foundation::{HWND, POINT, RECT};
use windows_sys::Win32::Graphics::Dwm::{
    DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND,
    DwmSetWindowAttribute,
};
use windows_sys::Win32::Graphics::Gdi::{
    COLOR_BTNTEXT, COLOR_GRAYTEXT, COLOR_HIGHLIGHT, COLOR_HIGHLIGHTTEXT, COLOR_WINDOW,
    COLOR_WINDOWTEXT, GetMonitorInfoW, GetSysColor, MONITOR_DEFAULTTONEAREST,
    MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint, MonitorFromWindow,
};
use windows_sys::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_LBUTTON, VK_MBUTTON, VK_RBUTTON,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GWL_EXSTYLE, GWL_STYLE, GetClassNameW, GetCursorPos, GetForegroundWindow, GetWindowLongW,
    GetWindowRect, HWND_TOPMOST, IsWindow, SPI_GETHIGHCONTRAST, SWP_FRAMECHANGED, SWP_NOACTIVATE,
    SWP_NOZORDER, SWP_SHOWWINDOW, SetForegroundWindow, SetWindowLongW, SetWindowPos,
    SystemParametersInfoW, WS_CAPTION, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT,
    WS_POPUP, WS_THICKFRAME,
};

use openlogi_core::config::{HudDisplayTarget, HudOverlaySettings};
use openlogi_ipc::FlowEdgeFlash;

#[cfg(not(test))]
use super::point_outside_ring_hit_area;
use super::{
    FlowEdgePlacement, NoticePlacement, OverlayHighContrast, RingPlacement, TrayPlacement,
    flow_edge_flash_bounds,
};

/// Rising-edge outside-click detector for an open Actions Ring window on Windows.
///
/// Snapshots any mouse buttons already physically held when the ring opens so
/// holding or releasing the trigger button never false-fires a click-away, while
/// a fresh mouse-down outside the circular ring footprint dismisses the ring
/// without consuming the user's click.
#[cfg(not(test))]
pub(crate) struct RingClickAwayDetector {
    was_down: [bool; 3],
}

#[cfg(not(test))]
impl RingClickAwayDetector {
    #[expect(
        unsafe_code,
        reason = "read-only GetAsyncKeyState queries initialize the button state and clear stale transition latches"
    )]
    pub(crate) fn new() -> Self {
        let vks = [VK_LBUTTON, VK_RBUTTON, VK_MBUTTON];
        let mut was_down = [false; 3];
        for (slot, vk) in was_down.iter_mut().zip(vks) {
            // SAFETY: querying GetAsyncKeyState for standard mouse virtual keys is side-effect-free.
            let raw = unsafe { GetAsyncKeyState(i32::from(vk)) }.cast_unsigned();
            *slot = (raw & 0x8000) != 0;
        }
        Self { was_down }
    }

    #[expect(
        unsafe_code,
        reason = "read-only Win32 key-state, cursor, DPI, and window-rect queries"
    )]
    pub(crate) fn is_outside_click(
        &mut self,
        window: &Window,
        footprint_logical: f32,
        sub_ring_chrome_half_extents: Option<(f32, f32)>,
    ) -> bool {
        let vks = [VK_LBUTTON, VK_RBUTTON, VK_MBUTTON];
        let mut fresh_press = false;
        for (slot, vk) in self.was_down.iter_mut().zip(vks) {
            // SAFETY: read-only mouse button state query.
            let raw = unsafe { GetAsyncKeyState(i32::from(vk)) }.cast_unsigned();
            let down_now = (raw & 0x8000) != 0;
            let latched = (raw & 0x0001) != 0;
            if !*slot && (down_now || latched) {
                fresh_press = true;
            }
            *slot = down_now;
        }
        if !fresh_press {
            return false;
        }
        let Ok(hwnd) = win32_hwnd(window) else {
            return false;
        };
        let mut cursor = POINT::default();
        let mut rect = RECT::default();
        // SAFETY: `cursor` is writable for the duration of the call.
        let got_cursor = unsafe { GetCursorPos(&raw mut cursor) } != 0;
        // SAFETY: `hwnd` belongs to the borrowed GPUI window and `rect` is writable.
        let got_rect = unsafe { GetWindowRect(hwnd, &raw mut rect) } != 0;
        if !got_cursor || !got_rect {
            return false;
        }
        // SAFETY: `hwnd` belongs to the borrowed GPUI window.
        let raw_dpi = unsafe { GetDpiForWindow(hwnd) };
        let dpi = if raw_dpi != 0 { raw_dpi } else { 96 };
        point_outside_ring_hit_area(
            (cursor.x, cursor.y),
            (rect.left, rect.top, rect.right, rect.bottom),
            footprint_logical,
            sub_ring_chrome_half_extents,
            dpi,
        )
    }
}

impl RingPlacement {
    pub(crate) fn capture(_cx: &mut App, edge: Pixels) -> Result<Self> {
        let sample = sample_monitor_for(HudDisplayTarget::ActiveCursor)?;
        Ok(Self {
            display_id: sample.display_id,
            cursor: sample.cursor,
            display: sample.display,
            dpi: sample.dpi,
            edge,
        })
    }

    pub(crate) fn show(self, window: &mut Window) -> Result<()> {
        place(window, self.display_id, self.display, false, |dpi| {
            self.bounds(dpi)
        })
    }
}

impl NoticePlacement {
    pub(crate) fn capture_hud(
        _cx: &mut App,
        size: Size<Pixels>,
        app_id: Option<&str>,
        hud: HudOverlaySettings,
        inset_logical: f32,
        click_through: bool,
    ) -> Result<Self> {
        let hud = hud.resolved();
        let sample = sample_monitor_for(hud.display)?;
        let margin_logical = (f32::from(hud.margin_px) - inset_logical).max(0.0);
        Ok(Self {
            display_id: sample.display_id,
            display: sample.display,
            work: sample.work,
            dpi: sample.dpi,
            size,
            position: hud.position,
            margin_logical,
            app_id: app_id.map(str::to_owned),
            click_through,
        })
    }

    pub(crate) fn show(self, window: &mut Window) -> Result<()> {
        place(
            window,
            self.display_id,
            self.display,
            self.click_through,
            |dpi| self.bounds(dpi),
        )
    }

    /// Resize or move an already-shown popup in place without bouncing through
    /// a 1px bootstrap anchor when it stays on the same monitor.
    #[expect(
        unsafe_code,
        reason = "read-only monitor/DPI check and in-place SetWindowPos on borrowed HWND"
    )]
    pub(crate) fn reposition(self, window: &mut Window) -> Result<()> {
        let hwnd = win32_hwnd(window)?;
        // SAFETY: read-only monitor query on the borrowed live window.
        let current_monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
        if current_monitor as usize as u64 != u64::from(self.display_id) {
            return self.show(window);
        }
        // SAFETY: `hwnd` belongs to the borrowed GPUI window.
        let raw_dpi = unsafe { GetDpiForWindow(hwnd) };
        let dpi = if raw_dpi != 0 { raw_dpi } else { self.dpi };
        set_bounds(
            hwnd,
            self.bounds(dpi),
            SWP_NOACTIVATE | SWP_NOZORDER | SWP_SHOWWINDOW,
        )
    }
}

impl FlowEdgePlacement {
    #[expect(
        unsafe_code,
        reason = "read-only Win32 monitor and DPI queries for the target Flow edge monitor"
    )]
    pub(crate) fn capture(_cx: &mut App, flash: &FlowEdgeFlash) -> Result<Self> {
        let bounds = flow_edge_flash_bounds(flash);
        let center = bounds.center();
        let probe = POINT {
            x: center.x.0,
            y: center.y.0,
        };
        // SAFETY: POINT is passed by value to MonitorFromPoint.
        let monitor = unsafe { MonitorFromPoint(probe, MONITOR_DEFAULTTONEAREST) };
        let mut info = MONITORINFO {
            cbSize: u32::try_from(std::mem::size_of::<MONITORINFO>())?,
            ..MONITORINFO::default()
        };
        // SAFETY: `monitor` comes from MonitorFromPoint and `info` has valid cbSize.
        if unsafe { GetMonitorInfoW(monitor, &raw mut info) } == 0 {
            return Err(std::io::Error::last_os_error()).context("query Flow edge monitor bounds");
        }
        let (mut dpi, mut dpi_y) = (0, 0);
        // SAFETY: `monitor` is valid and both DPI outputs are writable.
        let hr =
            unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &raw mut dpi, &raw mut dpi_y) };
        let resolved_dpi = if hr >= 0 && dpi != 0 { dpi } else { 96 };
        Ok(Self {
            display_id: DisplayId::from(monitor as usize as u64),
            display: device_bounds(info.rcMonitor),
            dpi: resolved_dpi,
            bounds,
        })
    }

    #[expect(
        unsafe_code,
        reason = "configure borderless click-through Win32 style and topmost edge bounds on borrowed HWND"
    )]
    pub(crate) fn show(&self, window: &mut Window) -> Result<()> {
        let hwnd = win32_hwnd(window)?;
        if let Err(error) = make_frameless(hwnd) {
            warn!(%error, "could not remove Flow edge highlight window frame");
        }
        if let Err(error) = make_click_through(hwnd) {
            warn!(%error, "could not make Flow edge highlight window click-through");
        }
        let anchor = Bounds::new(
            self.display.center(),
            size(DevicePixels(1), DevicePixels(1)),
        );
        set_bounds(
            hwnd,
            anchor,
            SWP_NOACTIVATE | SWP_NOZORDER | SWP_FRAMECHANGED,
        )?;
        // SAFETY: `hwnd` belongs to the borrowed GPUI window on its owning UI thread.
        if unsafe {
            SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                self.bounds.origin.x.0,
                self.bounds.origin.y.0,
                self.bounds.size.width.0,
                self.bounds.size.height.0,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            )
        } == 0
        {
            return Err(std::io::Error::last_os_error())
                .context("position Flow edge highlight window");
        }
        Ok(())
    }

    #[expect(
        unsafe_code,
        reason = "reposition existing click-through Flow edge HWND on its owning UI thread"
    )]
    pub(crate) fn reposition(&self, window: &mut Window) -> Result<()> {
        let hwnd = win32_hwnd(window)?;
        // SAFETY: `hwnd` belongs to the borrowed GPUI window on its owning UI thread.
        if unsafe {
            SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                self.bounds.origin.x.0,
                self.bounds.origin.y.0,
                self.bounds.size.width.0,
                self.bounds.size.height.0,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            )
        } == 0
        {
            return Err(std::io::Error::last_os_error())
                .context("reposition Flow edge highlight window");
        }
        Ok(())
    }
}

/// Resolve the active Windows Fluent 2 single system accent (`AccentFillColorDefault`),
/// respecting Windows High Contrast `COLOR_HIGHLIGHT`, DWM `AccentColor`, and
/// Light/Dark fallback tokens without gradients.
#[must_use]
pub(crate) fn system_accent_color(dark_mode: bool) -> gpui::Hsla {
    if let Some(hc) = query_high_contrast() {
        return hc.highlight;
    }
    if let Some(dwm_accent) = query_dwm_accent_hsla(dark_mode) {
        return dwm_accent;
    }
    if dark_mode {
        gpui::rgb(0x0060_cdff).into()
    } else {
        openlogi_ui::color::accent()
    }
}

/// Query the active Windows High-Contrast palette via `SPI_GETHIGHCONTRAST` +
/// `GetSysColor`, returning `None` when High Contrast is disabled.
#[expect(
    unsafe_code,
    reason = "read-only SystemParametersInfoW(SPI_GETHIGHCONTRAST) and GetSysColor queries"
)]
#[must_use]
pub(crate) fn query_high_contrast() -> Option<OverlayHighContrast> {
    let Ok(cb_size) = u32::try_from(std::mem::size_of::<HIGHCONTRASTW>()) else {
        return None;
    };
    let mut hc = HIGHCONTRASTW {
        cbSize: cb_size,
        dwFlags: 0,
        lpszDefaultScheme: std::ptr::null_mut(),
    };
    // SAFETY: `hc` has initialized `cbSize` matching `HIGHCONTRASTW`.
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            hc.cbSize,
            (&raw mut hc).cast(),
            0,
        )
    };
    if ok == 0 || (hc.dwFlags & HCF_HIGHCONTRASTON) == 0 {
        return None;
    }
    // SAFETY: read-only system color queries (`0x00BBGGRR`).
    let (window, window_text, gray_text, highlight, highlight_text, btn_text) = unsafe {
        (
            GetSysColor(COLOR_WINDOW),
            GetSysColor(COLOR_WINDOWTEXT),
            GetSysColor(COLOR_GRAYTEXT),
            GetSysColor(COLOR_HIGHLIGHT),
            GetSysColor(COLOR_HIGHLIGHTTEXT),
            GetSysColor(COLOR_BTNTEXT),
        )
    };
    Some(OverlayHighContrast {
        window: abgr_to_hsla(window),
        window_text: abgr_to_hsla(window_text),
        gray_text: abgr_to_hsla(gray_text),
        highlight: abgr_to_hsla(highlight),
        highlight_text: abgr_to_hsla(highlight_text),
        btn_text: abgr_to_hsla(btn_text),
    })
}

fn query_dwm_accent_hsla(dark_mode: bool) -> Option<gpui::Hsla> {
    use winreg::RegKey;
    use winreg::enums::HKEY_CURRENT_USER;

    let raw: u32 = RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey("Software\\Microsoft\\Windows\\DWM")
        .ok()
        .and_then(|key| key.get_value("AccentColor").ok())?;
    let mut hsla = abgr_to_hsla(raw);
    if dark_mode && hsla.l < 0.58 {
        hsla.l = 0.62;
    }
    Some(hsla)
}

fn abgr_to_hsla(abgr: u32) -> gpui::Hsla {
    let [r, g, b, _] = abgr.to_le_bytes();
    let packed_rgb = (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b);
    gpui::rgb(packed_rgb).into()
}

fn is_taskbar_window_class(class_name: &str) -> bool {
    matches!(class_name, "Shell_TrayWnd" | "NotifyIconOverflowWindow")
}

#[expect(
    unsafe_code,
    reason = "read-only Win32 GetClassNameW query on a live HWND"
)]
fn is_taskbar_hwnd(hwnd: HWND) -> bool {
    if hwnd.is_null() {
        return false;
    }
    let mut buf = [0u16; 64];
    // SAFETY: `buf` is writable for up to `buf.len()` UTF-16 code units.
    let len = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), 64) };
    if len <= 0 {
        return false;
    }
    let Ok(len) = usize::try_from(len) else {
        return false;
    };
    let class = String::from_utf16_lossy(&buf[..len.min(buf.len())]);
    is_taskbar_window_class(&class)
}

impl TrayPlacement {
    #[expect(
        unsafe_code,
        reason = "read-only Win32 monitor, DPI, and foreground-window queries for the tray anchor point"
    )]
    pub(crate) fn capture(
        _cx: &mut App,
        anchor_x: i32,
        anchor_y: i32,
        size: Size<Pixels>,
        inset_logical: f32,
    ) -> Result<Self> {
        let anchor_pt = POINT {
            x: anchor_x,
            y: anchor_y,
        };
        // SAFETY: POINT is passed by value to MonitorFromPoint.
        let monitor = unsafe { MonitorFromPoint(anchor_pt, MONITOR_DEFAULTTONEAREST) };
        let mut info = MONITORINFO {
            cbSize: u32::try_from(std::mem::size_of::<MONITORINFO>())?,
            ..MONITORINFO::default()
        };
        // SAFETY: `monitor` comes from MonitorFromPoint and `info` has valid cbSize.
        if unsafe { GetMonitorInfoW(monitor, &raw mut info) } == 0 {
            return Err(std::io::Error::last_os_error()).context("query tray monitor bounds");
        }
        let (mut dpi, mut dpi_y) = (0, 0);
        // SAFETY: `monitor` is valid and both DPI outputs are writable.
        let hr =
            unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &raw mut dpi, &raw mut dpi_y) };
        ensure!(
            hr >= 0 && dpi != 0,
            "could not read tray monitor DPI (HRESULT {hr:#x})"
        );
        // SAFETY: read-only query of the foreground HWND before the flyout opens.
        let fg_hwnd = unsafe { GetForegroundWindow() };
        let prior_foreground = if fg_hwnd.is_null() || is_taskbar_hwnd(fg_hwnd) {
            None
        } else {
            Some(fg_hwnd as isize)
        };
        Ok(Self {
            display_id: DisplayId::from(monitor as usize as u64),
            anchor: point(DevicePixels(anchor_x), DevicePixels(anchor_y)),
            display: device_bounds(info.rcMonitor),
            work: device_bounds(info.rcWork),
            dpi,
            size,
            inset_logical,
            opens_above: None,
            prior_foreground,
        })
    }

    /// Strip the OS frame (keeping normal activation so keyboard focus and
    /// blur-dismissal work), place the flyout topmost near its anchor, and
    /// foreground it.
    #[expect(
        unsafe_code,
        reason = "position and foreground the borrowed GPUI HWND on its owning UI thread"
    )]
    pub(crate) fn show(&mut self, window: &mut Window) -> Result<()> {
        let hwnd = win32_hwnd(window)?;
        if let Err(error) = make_frameless(hwnd) {
            warn!(%error, "could not remove tray flyout window frame");
        }
        let anchor = Bounds::new(
            self.display.center(),
            size(DevicePixels(1), DevicePixels(1)),
        );
        set_bounds(
            hwnd,
            anchor,
            SWP_NOACTIVATE | SWP_NOZORDER | SWP_FRAMECHANGED,
        )?;
        // SAFETY: `hwnd` belongs to the still-borrowed GPUI window.
        let dpi = unsafe { GetDpiForWindow(hwnd) };
        let resolved_dpi = if dpi != 0 { dpi } else { self.dpi };
        let bounds = self.resolve_bounds(resolved_dpi);
        // SAFETY: `hwnd` is live on the owning UI thread; HWND_TOPMOST keeps
        // the flyout above the Windows taskbar.
        if unsafe {
            SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                bounds.origin.x.0,
                bounds.origin.y.0,
                bounds.size.width.0,
                bounds.size.height.0,
                SWP_SHOWWINDOW,
            )
        } == 0
        {
            return Err(std::io::Error::last_os_error()).context("position tray flyout window");
        }
        // SAFETY: `hwnd` is live; Agent called AllowSetForegroundWindow(ASFW_ANY).
        unsafe {
            SetForegroundWindow(hwnd);
        }
        Ok(())
    }

    /// Resize and re-clamp the live flyout window after drilling into or out
    /// of a submenu whose content height differs.
    #[expect(
        unsafe_code,
        reason = "reposition borrowed GPUI HWND on its owning UI thread"
    )]
    pub(crate) fn reposition_height(
        &mut self,
        window: &mut Window,
        new_height_logical: f32,
    ) -> Result<()> {
        self.size.height = gpui::px(new_height_logical);
        let hwnd = win32_hwnd(window)?;
        // SAFETY: `hwnd` belongs to the still-borrowed GPUI window.
        let dpi = unsafe { GetDpiForWindow(hwnd) };
        let resolved_dpi = if dpi != 0 { dpi } else { self.dpi };
        let bounds = self.resolve_bounds(resolved_dpi);
        set_bounds(hwnd, bounds, SWP_NOACTIVATE | SWP_NOZORDER)
    }

    /// Restore keyboard focus to the application window that held the
    /// foreground before the tray flyout opened, if that window still exists.
    #[expect(
        unsafe_code,
        reason = "validate and foreground the previously captured Win32 HWND"
    )]
    pub(crate) fn restore_prior_foreground(&self) {
        let Some(raw) = self.prior_foreground else {
            return;
        };
        let hwnd = raw as HWND;
        // SAFETY: `IsWindow` validates the captured handle before
        // `SetForegroundWindow` touches it.
        unsafe {
            if IsWindow(hwnd) != 0 && !is_taskbar_hwnd(hwnd) {
                SetForegroundWindow(hwnd);
            }
        }
    }

    /// Clear any latched `GetAsyncKeyState` transition bits left over from
    /// the click that opened the tray flyout.
    #[expect(
        unsafe_code,
        reason = "poll GetAsyncKeyState once per mouse button to clear the 0x0001 transition latch"
    )]
    pub(crate) fn clear_mouse_press_latches() {
        // SAFETY: querying GetAsyncKeyState for standard mouse virtual-key codes is side-effect-free beyond clearing the per-key latch bit.
        unsafe {
            let _ = GetAsyncKeyState(i32::from(VK_LBUTTON));
            let _ = GetAsyncKeyState(i32::from(VK_RBUTTON));
            let _ = GetAsyncKeyState(i32::from(VK_MBUTTON));
        }
    }

    /// Return `true` when primary, secondary, or middle mouse button is held
    /// or was clicked since the last poll while the cursor sits outside
    /// `window`'s screen rectangle.
    #[expect(
        unsafe_code,
        reason = "read-only Win32 key-state, cursor, and window-rect checks"
    )]
    pub(crate) fn is_outside_click_pressed(window: &Window) -> bool {
        // Poll all three buttons eagerly so no button retains an unconsumed
        // 0x0001 latch bit across polls.
        // SAFETY: side-effect-free key-state queries for left, right, and middle mouse buttons.
        let (left, right, middle) = unsafe {
            (
                GetAsyncKeyState(i32::from(VK_LBUTTON)),
                GetAsyncKeyState(i32::from(VK_RBUTTON)),
                GetAsyncKeyState(i32::from(VK_MBUTTON)),
            )
        };
        if (left | right | middle) == 0 {
            return false;
        }
        let Ok(hwnd) = win32_hwnd(window) else {
            return false;
        };
        let mut cursor = POINT::default();
        let mut rect = RECT::default();
        // SAFETY: `cursor` is writable for the duration of the call.
        let got_cursor = unsafe { GetCursorPos(&raw mut cursor) } != 0;
        // SAFETY: `hwnd` is a live window handle and `rect` is writable for the call.
        let got_rect = unsafe { GetWindowRect(hwnd, &raw mut rect) } != 0;
        if !got_cursor || !got_rect {
            return false;
        }
        // Shrink by the transparent shadow inset so clicks right outside the
        // visible card dismiss the flyout immediately.
        // SAFETY: `hwnd` belongs to the borrowed GPUI window.
        let raw_dpi = unsafe { GetDpiForWindow(hwnd) };
        let dpi = if raw_dpi != 0 { raw_dpi } else { 96 };
        #[expect(
            clippy::cast_possible_truncation,
            reason = "scaled 12 DIP shadow inset is a few dozen physical pixels"
        )]
        let inset_px =
            (f64::from(crate::fluent::STACK_INSET) * f64::from(dpi) / 96.0).round() as i32;
        cursor.x < rect.left + inset_px
            || cursor.x >= rect.right - inset_px
            || cursor.y < rect.top + inset_px
            || cursor.y >= rect.bottom - inset_px
    }
}

fn win32_hwnd(window: &Window) -> Result<HWND> {
    let RawWindowHandle::Win32(handle) = raw_window_handle::HasWindowHandle::window_handle(window)
        .map_err(|error| anyhow::anyhow!("get overlay HWND: {error}"))?
        .as_raw()
    else {
        anyhow::bail!("overlay window has no Win32 handle");
    };
    Ok(handle.hwnd.get() as HWND)
}

/// One reading of the cursor and the selected monitor.
struct MonitorSample {
    display_id: DisplayId,
    /// The cursor, or the monitor's centre when it could not be read.
    cursor: Point<DevicePixels>,
    /// The whole monitor (`rcMonitor`).
    display: Bounds<DevicePixels>,
    /// The monitor without the taskbar (`rcWork`).
    work: Bounds<DevicePixels>,
    dpi: u32,
}

#[expect(
    unsafe_code,
    reason = "read-only Win32 cursor and monitor queries with checked outputs"
)]
fn sample_monitor_for(target: HudDisplayTarget) -> Result<MonitorSample> {
    let mut cursor = POINT::default();
    // SAFETY: cursor is writable for the duration of the call. This GPUI
    // process is PerMonitorV2-aware, so GetCursorPos returns physical pixels.
    let has_cursor = unsafe { GetCursorPos(&raw mut cursor) } != 0;
    let monitor = match target {
        HudDisplayTarget::Primary => {
            // SAFETY: a null HWND plus DEFAULTTOPRIMARY selects the primary monitor.
            unsafe { MonitorFromWindow(std::ptr::null_mut(), MONITOR_DEFAULTTOPRIMARY) }
        }
        HudDisplayTarget::ActiveCursor => {
            if has_cursor {
                // SAFETY: POINT is passed by value. Use this same sample for both
                // selection and positioning, never a second cursor read.
                unsafe { MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST) }
            } else {
                // SAFETY: a null HWND plus DEFAULTTOPRIMARY selects the primary.
                unsafe { MonitorFromWindow(std::ptr::null_mut(), MONITOR_DEFAULTTOPRIMARY) }
            }
        }
    };
    let mut info = MONITORINFO {
        cbSize: u32::try_from(std::mem::size_of::<MONITORINFO>())?,
        ..MONITORINFO::default()
    };
    // SAFETY: monitor is from a native query and info has the required size;
    // a removed monitor is reported as failure, not used as geometry.
    if unsafe { GetMonitorInfoW(monitor, &raw mut info) } == 0 {
        return Err(std::io::Error::last_os_error()).context("query overlay monitor bounds");
    }
    let display = device_bounds(info.rcMonitor);
    let (mut dpi, mut dpi_y) = (0, 0);
    // SAFETY: monitor is from a native query and both outputs are writable
    // for the duration of the call; a failed HRESULT is not used as a DPI.
    let hr = unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &raw mut dpi, &raw mut dpi_y) };
    ensure!(
        hr >= 0 && dpi != 0,
        "could not read overlay monitor DPI (HRESULT {hr:#x})"
    );
    Ok(MonitorSample {
        // The pinned GPUI Windows backend uses HMONITOR as DisplayId.
        display_id: DisplayId::from(monitor as usize as u64),
        cursor: if has_cursor {
            point(DevicePixels(cursor.x), DevicePixels(cursor.y))
        } else {
            display.center()
        },
        display,
        work: device_bounds(info.rcWork),
        dpi,
    })
}

fn device_bounds(rect: RECT) -> Bounds<DevicePixels> {
    Bounds::new(
        point(DevicePixels(rect.left), DevicePixels(rect.top)),
        size(
            DevicePixels(rect.right - rect.left),
            DevicePixels(rect.bottom - rect.top),
        ),
    )
}

/// Move a bootstrap window onto its monitor, then to `bounds` at the DPI it
/// ends up with.
#[expect(
    unsafe_code,
    reason = "borrow the live GPUI HWND on its owning UI thread"
)]
fn place(
    window: &mut Window,
    display_id: DisplayId,
    display: Bounds<DevicePixels>,
    click_through: bool,
    bounds: impl FnOnce(u32) -> Bounds<DevicePixels>,
) -> Result<()> {
    let RawWindowHandle::Win32(handle) = window
        .window_handle()
        .map_err(|error| anyhow::anyhow!("get overlay HWND: {error}"))?
        .as_raw()
    else {
        anyhow::bail!("overlay window has no Win32 handle");
    };
    let hwnd = handle.hwnd.get() as HWND;
    // The frame is cosmetic: a framed overlay is better than none, so a
    // failure here must not abort placement.
    if let Err(error) = make_frameless(hwnd) {
        warn!(%error, "could not remove the overlay window frame");
    }
    if click_through {
        if let Err(error) = make_click_through(hwnd) {
            warn!(%error, "could not make the overlay window click-through");
        }
    } else if let Err(error) = make_nonactivating(hwnd) {
        // Without this, the click that picks a ring slot takes the foreground
        // from the application the slot's shortcut is meant for. The ring still
        // opens if it fails: actions that press no keys keep working.
        warn!(%error, "could not keep the overlay window from taking the foreground");
    }
    // Pin the 1px bootstrap well inside the selected monitor (GPUI should
    // already have opened it there). If that crosses a DPI boundary,
    // SetWindowPos synchronously delivers WM_DPICHANGED; GPUI applies its
    // suggested rectangle and updates rendering scale before this returns.
    // Final geometry is applied only AFTER that transition, so the suggested
    // rectangle cannot move the window away from where it was placed.
    // FRAMECHANGED applies the styles set above in the same move.
    let anchor = Bounds::new(display.center(), size(DevicePixels(1), DevicePixels(1)));
    set_bounds(
        hwnd,
        anchor,
        SWP_NOACTIVATE | SWP_NOZORDER | SWP_FRAMECHANGED,
    )?;
    // SAFETY: hwnd belongs to the still-borrowed window.
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    ensure!(dpi != 0, "could not read overlay window DPI");
    // SAFETY: read-only query on the still-borrowed window.
    let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    ensure!(
        monitor as usize as u64 == u64::from(display_id),
        "overlay monitor changed during window creation"
    );
    set_bounds(
        hwnd,
        bounds(dpi),
        SWP_NOACTIVATE | SWP_NOZORDER | SWP_SHOWWINDOW,
    )
}

/// Strip the frame GPUI leaves on a pop-up window, so only the overlay's own
/// transparent pixels are drawn.
///
/// GPUI creates `WindowKind::PopUp` with a zero window style, which is
/// `WS_OVERLAPPED`, and `CreateWindowExW` gives every overlapped window a
/// caption. Windows 11 then draws that frame - an opaque backdrop, a border
/// and rounded corners - around the transparent client area. The window
/// becomes a borderless `WS_POPUP` instead; the caller's next `SetWindowPos`
/// must pass `SWP_FRAMECHANGED` to apply it. The DWM attributes keep Windows 11
/// from rounding or outlining it.
#[expect(
    unsafe_code,
    reason = "window-style and DWM attribute writes on a borrowed HWND, with typed values"
)]
fn make_frameless(hwnd: HWND) -> Result<()> {
    // GWL_STYLE is a 32-bit bit set, so the non-Ptr pair is right on every
    // target, and the casts reinterpret it without changing bits.
    // SAFETY: hwnd belongs to the still-borrowed window.
    let style = unsafe { GetWindowLongW(hwnd, GWL_STYLE) }.cast_unsigned();
    let frameless = (style & !(WS_CAPTION | WS_THICKFRAME)) | WS_POPUP;
    // SAFETY: as above; a zero return is only an error with a last error set,
    // and the previous style is never zero for this captioned window.
    if unsafe { SetWindowLongW(hwnd, GWL_STYLE, frameless.cast_signed()) } == 0 {
        return Err(std::io::Error::last_os_error()).context("make overlay window frameless");
    }
    let size = u32::try_from(std::mem::size_of::<u32>())?;
    for (attribute, value) in [
        (
            DWMWA_WINDOW_CORNER_PREFERENCE,
            DWMWCP_DONOTROUND.cast_unsigned(),
        ),
        (DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE),
    ] {
        // SAFETY: value outlives this synchronous call, and `size` is the
        // DWORD both attributes take.
        let hr = unsafe {
            DwmSetWindowAttribute(
                hwnd,
                attribute.cast_unsigned(),
                std::ptr::from_ref(&value).cast(),
                size,
            )
        };
        // Windows 10 has neither attribute, and draws neither effect.
        if hr < 0 {
            debug!(attribute, "DWM attribute unsupported (HRESULT {hr:#x})");
        }
    }
    Ok(())
}

/// Keep a click on the overlay from taking the foreground away from the
/// application it opened over.
///
/// A ring action presses its shortcut into the window with keyboard focus,
/// so the application under the ring has to keep that focus through the
/// click that picks a slot, as it does under the macOS non-activating panel
/// and the Wayland layer surface without keyboard interactivity. GPUI shows
/// the window without activating it, but answers every `WM_MOUSEACTIVATE`
/// with `MA_ACTIVATE`, so that click made the overlay the foreground window
/// and the shortcut reached the closing overlay instead. Windows does not
/// activate a `WS_EX_NOACTIVATE` window when it is clicked. Active window
/// tracking ("activate a window by hovering over it") still asks
/// `WM_MOUSEACTIVATE`, so with that setting on, hovering can still activate it.
#[expect(
    unsafe_code,
    reason = "extended-style read and write on a borrowed HWND, with typed values"
)]
fn make_nonactivating(hwnd: HWND) -> Result<()> {
    // GWL_EXSTYLE is a 32-bit bit set like GWL_STYLE in `make_frameless`.
    // SAFETY: hwnd belongs to the still-borrowed window.
    let ex_style = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) }.cast_unsigned();
    let nonactivating = ex_style | WS_EX_NOACTIVATE;
    // SAFETY: as above; a zero return is only an error with a last error set,
    // and GPUI never creates a pop-up with a zero extended style.
    if unsafe { SetWindowLongW(hwnd, GWL_EXSTYLE, nonactivating.cast_signed()) } == 0 {
        return Err(std::io::Error::last_os_error())
            .context("keep the overlay window from taking the foreground");
    }
    Ok(())
}

/// Mark a transient indicator window click-through, non-activating, and hidden
/// from the taskbar / Alt+Tab switcher (`WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE`).
#[expect(
    unsafe_code,
    reason = "extended-style read and write on a borrowed HWND for click-through edge indicator"
)]
fn make_click_through(hwnd: HWND) -> Result<()> {
    // SAFETY: `hwnd` belongs to the still-borrowed GPUI window.
    let ex_style = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) }.cast_unsigned();
    let click_through = ex_style | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
    // SAFETY: `hwnd` is live on its owning UI thread.
    if unsafe { SetWindowLongW(hwnd, GWL_EXSTYLE, click_through.cast_signed()) } == 0 {
        return Err(std::io::Error::last_os_error())
            .context("make Flow edge highlight window click-through");
    }
    Ok(())
}

#[expect(
    unsafe_code,
    reason = "SetWindowPos on a borrowed HWND, with physical screen bounds"
)]
fn set_bounds(hwnd: HWND, bounds: Bounds<DevicePixels>, flags: u32) -> Result<()> {
    // SAFETY: the caller holds the live GPUI window on its owning thread;
    // NOZORDER makes the null insert-after handle irrelevant.
    if unsafe {
        SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            bounds.origin.x.0,
            bounds.origin.y.0,
            bounds.size.width.0,
            bounds.size.height.0,
            flags,
        )
    } == 0
    {
        return Err(std::io::Error::last_os_error()).context("position overlay window");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    };

    use super::*;

    /// A bare Win32 pop-up with the extended style GPUI gives a
    /// `WindowKind::PopUp`, destroyed on drop.
    struct PopUp(HWND);

    impl PopUp {
        const GPUI_EX_STYLE: u32 = WS_EX_TOOLWINDOW | WS_EX_TOPMOST;

        #[expect(
            unsafe_code,
            reason = "create a plain system-class window for the test"
        )]
        fn open() -> Self {
            let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
            // SAFETY: `class` is a NUL-terminated system class name that
            // outlives the call; every handle argument may be null.
            let hwnd = unsafe {
                CreateWindowExW(
                    Self::GPUI_EX_STYLE,
                    class.as_ptr(),
                    std::ptr::null(),
                    WS_POPUP,
                    0,
                    0,
                    1,
                    1,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null(),
                )
            };
            assert!(
                !hwnd.is_null(),
                "create a test pop-up: {}",
                std::io::Error::last_os_error()
            );
            Self(hwnd)
        }

        #[expect(
            unsafe_code,
            reason = "read the extended style of the test's own window"
        )]
        fn ex_style(&self) -> u32 {
            // SAFETY: `self.0` is a live window this thread created.
            unsafe { GetWindowLongW(self.0, GWL_EXSTYLE) }.cast_unsigned()
        }
    }

    impl Drop for PopUp {
        #[expect(unsafe_code, reason = "destroy the test's own window")]
        fn drop(&mut self) {
            // SAFETY: `self.0` is a live window this thread created, and it is
            // destroyed only here.
            unsafe { DestroyWindow(self.0) };
        }
    }

    #[test]
    fn a_click_cannot_activate_an_overlay_window() {
        let window = PopUp::open();
        assert_eq!(
            window.ex_style() & WS_EX_NOACTIVATE,
            0,
            "a bare pop-up is activated by a click, as GPUI's was"
        );
        make_nonactivating(window.0).expect("set the overlay's extended style");
        let ex_style = window.ex_style();
        assert_ne!(
            ex_style & WS_EX_NOACTIVATE,
            0,
            "a click must leave the foreground with the application under the overlay"
        );
        assert_eq!(
            ex_style & PopUp::GPUI_EX_STYLE,
            PopUp::GPUI_EX_STYLE,
            "the overlay stays a topmost tool window"
        );
    }

    #[test]
    fn flow_edge_flash_window_is_click_through_toolwindow_and_nonactivating() {
        let window = PopUp::open();
        make_click_through(window.0).expect("apply click-through extended style");
        let ex_style = window.ex_style();
        let required = WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        assert_eq!(ex_style & required, required);
        assert_eq!(ex_style & WS_EX_TOPMOST, WS_EX_TOPMOST);
    }

    #[test]
    fn abgr_decoder_extracts_opaque_rgb_channels() {
        let decoded = abgr_to_hsla(0xFF_B8_5F_00);
        let expected: gpui::Hsla = gpui::rgb(0x0000_5fb8).into();
        assert!((decoded.h - expected.h).abs() < 1e-5);
        assert!((decoded.s - expected.s).abs() < 1e-5);
        assert!((decoded.l - expected.l).abs() < 1e-5);
        assert!((decoded.a - 1.0).abs() < 1e-5);
    }

    #[test]
    fn taskbar_window_classes_are_excluded_from_prior_foreground_restoration() {
        assert!(is_taskbar_window_class("Shell_TrayWnd"));
        assert!(is_taskbar_window_class("NotifyIconOverflowWindow"));
        assert!(!is_taskbar_window_class("Chrome_WidgetWin_1"));
        assert!(!is_taskbar_window_class("Notepad"));
    }
}
