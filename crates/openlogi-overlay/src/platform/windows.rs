//! Windows placement stays in physical virtual-desktop coordinates. GPUI's
//! per-monitor logical rectangles can overlap at mixed DPI, so neither cursor
//! monitor selection nor HWND positioning can use logical containment.

use gpui::{
    Bounds, DevicePixels, DisplayId, Pixels, Point, Size, WindowBackgroundAppearance, WindowBounds,
    WindowKind, WindowOptions, point, size,
};
use openlogi_core::config::HudPosition;
use openlogi_ipc::{FlowEdgeFlash, FlowEdgeSide};

#[cfg(test)]
use crate::notice::BOTTOM_MARGIN;
use crate::notice::notice_window_options;
use crate::ring::{Placement, ring_window_options};

#[cfg(target_os = "windows")]
mod native;
#[cfg(all(target_os = "windows", not(test)))]
pub(crate) use native::RingClickAwayDetector;
#[cfg(target_os = "windows")]
pub(crate) use native::{query_high_contrast, system_accent_color};

/// Windows High-Contrast system palette queried via `SPI_GETHIGHCONTRAST` +
/// `GetSysColor`. All colors are fully opaque (`a == 1.0`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct OverlayHighContrast {
    pub(crate) window: gpui::Hsla,
    pub(crate) window_text: gpui::Hsla,
    pub(crate) gray_text: gpui::Hsla,
    pub(crate) highlight: gpui::Hsla,
    pub(crate) highlight_text: gpui::Hsla,
    pub(crate) btn_text: gpui::Hsla,
}

/// One native cursor/monitor snapshot, kept through bootstrap-window creation.
pub(crate) struct RingPlacement {
    display_id: DisplayId,
    cursor: Point<DevicePixels>,
    display: Bounds<DevicePixels>,
    /// The selected monitor's effective DPI, used only to express the
    /// bootstrap bounds in that monitor's logical pixels.
    dpi: u32,
    /// The ring window's side, in logical pixels.
    edge: Pixels,
}

impl RingPlacement {
    /// The one set of windows to try: the window at the cursor, paired with
    /// how its view places the panel.
    pub(crate) fn openings(&self) -> Vec<Vec<(WindowOptions, Placement)>> {
        vec![vec![(self.window_options(), Placement::Window)]]
    }

    pub(crate) fn window_options(&self) -> WindowOptions {
        WindowOptions {
            display_id: Some(self.display_id),
            // GPUI's Windows backend only sets up DWM transparency for a window
            // created visible, so the ring opens shown - as a 1px bootstrap at
            // the selected monitor's centre until `native.rs` places it.
            window_bounds: Some(WindowBounds::Windowed(self.bootstrap_bounds())),
            show: true,
            ..ring_window_options()
        }
    }

    /// The 1px bootstrap at the monitor's centre, in its logical pixels.
    fn bootstrap_bounds(&self) -> Bounds<Pixels> {
        bootstrap_bounds(self.display, self.dpi)
    }

    /// GPUI's per-monitor scale factor, `dpi / 96`.
    #[cfg(test)]
    fn scale_factor(&self) -> f32 {
        scale_factor(self.dpi)
    }

    #[expect(
        clippy::cast_possible_truncation,
        reason = "a ring window of a few hundred DIP scaled by a native display DPI fits in screen-sized i32 pixels"
    )]
    fn bounds(&self, dpi: u32) -> Bounds<DevicePixels> {
        let edge =
            DevicePixels((f64::from(self.edge.as_f32()) * f64::from(dpi) / 96.0).round() as i32);
        let half = DevicePixels(edge.0 / 2);
        let desired = self.cursor - point(half, half);
        // If the display is smaller than the ring, anchor to its top-left
        // rather than inverting the clamp range or changing the ring's scale.
        let max = point(
            (self.display.right() - edge).max(self.display.left()),
            (self.display.bottom() - edge).max(self.display.top()),
        );
        Bounds::new(desired.clamp(&self.display.origin, &max), size(edge, edge))
    }
}

/// One native monitor snapshot for a floating status popup window (notices,
/// lock-key indicators, or keyboard-backlight indicators), kept through
/// bootstrap-window creation.
pub(crate) struct NoticePlacement {
    display_id: DisplayId,
    display: Bounds<DevicePixels>,
    /// The monitor without the taskbar (`rcWork`), where the popup sits.
    work: Bounds<DevicePixels>,
    /// The selected monitor's effective DPI, as for the ring.
    dpi: u32,
    /// The popup window's size in logical pixels.
    size: Size<Pixels>,
    /// Screen anchor within `work`.
    position: HudPosition,
    /// Logical edge margin from the monitor work area.
    margin_logical: f32,
    /// Optional app_id override (defaults to [`crate::notice::NOTICE_APP_ID`]).
    app_id: Option<String>,
    /// Whether the popup should be click-through (`WS_EX_TRANSPARENT`) so
    /// non-interactive HUDs never swallow clicks over underlying windows.
    click_through: bool,
}

impl NoticePlacement {
    /// The popup window, opened as the same 1px bootstrap as the ring.
    pub(crate) fn openings(&self) -> Vec<WindowOptions> {
        let mut options = notice_window_options();
        if let Some(app_id) = &self.app_id {
            options.app_id = Some(app_id.clone());
        }
        vec![WindowOptions {
            display_id: Some(self.display_id),
            window_bounds: Some(WindowBounds::Windowed(bootstrap_bounds(
                self.display,
                self.dpi,
            ))),
            show: true,
            ..options
        }]
    }

    /// Physical screen bounds anchored inside `work` according to
    /// [`Self::position`] and [`Self::margin_logical`].
    #[expect(
        clippy::cast_possible_truncation,
        reason = "popup dimensions scaled by a native display DPI fit in screen-sized i32 pixels"
    )]
    fn bounds(&self, dpi: u32) -> Bounds<DevicePixels> {
        let scaled = |logical: f32| {
            DevicePixels((f64::from(logical) * f64::from(dpi) / 96.0).round() as i32)
        };
        let width = scaled(self.size.width.as_f32());
        let height = scaled(self.size.height.as_f32());
        let margin = scaled(self.margin_logical);
        anchored_work_bounds(self.work, size(width, height), self.position, margin)
    }
}

/// Anchor a window of `window_size` inside `work` at `position` with `margin`
/// physical pixels of clearance from the work-area edge, clamping so an
/// undersized work area anchors cleanly without inverting the clamp range.
pub(crate) fn anchored_work_bounds(
    work: Bounds<DevicePixels>,
    window_size: Size<DevicePixels>,
    position: HudPosition,
    margin: DevicePixels,
) -> Bounds<DevicePixels> {
    let x = match position {
        HudPosition::TopLeft | HudPosition::BottomLeft => work.left() + margin,
        HudPosition::TopCenter | HudPosition::Center | HudPosition::BottomCenter => {
            work.left() + DevicePixels((work.size.width.0 - window_size.width.0) / 2)
        }
        HudPosition::TopRight | HudPosition::BottomRight => {
            work.right() - window_size.width - margin
        }
    };
    let y = match position {
        HudPosition::TopLeft | HudPosition::TopCenter | HudPosition::TopRight => {
            work.top() + margin
        }
        HudPosition::Center => {
            work.top() + DevicePixels((work.size.height.0 - window_size.height.0) / 2)
        }
        HudPosition::BottomLeft | HudPosition::BottomCenter | HudPosition::BottomRight => {
            work.bottom() - window_size.height - margin
        }
    };
    let max = point(
        (work.right() - window_size.width).max(work.left()),
        (work.bottom() - window_size.height).max(work.top()),
    );
    Bounds::new(point(x, y).clamp(&work.origin, &max), window_size)
}

/// Thickness in physical pixels of the transient Flow screen-edge accent line.
pub(crate) const FLOW_EDGE_THICKNESS_PX: i32 = 3;

/// Clamp `[start_px, end_px]` within `[0, axis_len]`, preserving a non-empty
/// (`>= 1 px`) segment flush inside the target monitor's border.
#[must_use]
pub(crate) fn clamp_edge_segment(start_px: i32, end_px: i32, axis_len: i32) -> (i32, i32) {
    let axis_len = axis_len.max(1);
    let (lo, hi) = if start_px <= end_px {
        (start_px, end_px)
    } else {
        (end_px, start_px)
    };
    let clamped_start = lo.clamp(0, axis_len - 1);
    let clamped_end = hi.clamp(clamped_start + 1, axis_len);
    (clamped_start, clamped_end)
}

/// Compute the physical virtual-desktop window rectangle for `flash`,
/// positioned flush along the crossed monitor edge segment (`Left`, `Right`,
/// `Top`, or `Bottom`) at `3 px` thickness.
#[must_use]
pub(crate) fn flow_edge_flash_bounds(flash: &FlowEdgeFlash) -> Bounds<DevicePixels> {
    let mon_w = i32::try_from(flash.monitor_width)
        .unwrap_or(i32::MAX)
        .max(1);
    let mon_h = i32::try_from(flash.monitor_height)
        .unwrap_or(i32::MAX)
        .max(1);
    match flash.side {
        FlowEdgeSide::Left => {
            let thickness = FLOW_EDGE_THICKNESS_PX.min(mon_w);
            let (seg_start, seg_end) =
                clamp_edge_segment(flash.segment_start_px, flash.segment_end_px, mon_h);
            Bounds::new(
                point(
                    DevicePixels(flash.monitor_x),
                    DevicePixels(flash.monitor_y.saturating_add(seg_start)),
                ),
                size(DevicePixels(thickness), DevicePixels(seg_end - seg_start)),
            )
        }
        FlowEdgeSide::Right => {
            let thickness = FLOW_EDGE_THICKNESS_PX.min(mon_w);
            let (seg_start, seg_end) =
                clamp_edge_segment(flash.segment_start_px, flash.segment_end_px, mon_h);
            let right_x = flash
                .monitor_x
                .saturating_add(mon_w)
                .saturating_sub(thickness);
            Bounds::new(
                point(
                    DevicePixels(right_x),
                    DevicePixels(flash.monitor_y.saturating_add(seg_start)),
                ),
                size(DevicePixels(thickness), DevicePixels(seg_end - seg_start)),
            )
        }
        FlowEdgeSide::Top => {
            let thickness = FLOW_EDGE_THICKNESS_PX.min(mon_h);
            let (seg_start, seg_end) =
                clamp_edge_segment(flash.segment_start_px, flash.segment_end_px, mon_w);
            Bounds::new(
                point(
                    DevicePixels(flash.monitor_x.saturating_add(seg_start)),
                    DevicePixels(flash.monitor_y),
                ),
                size(DevicePixels(seg_end - seg_start), DevicePixels(thickness)),
            )
        }
        FlowEdgeSide::Bottom => {
            let thickness = FLOW_EDGE_THICKNESS_PX.min(mon_h);
            let (seg_start, seg_end) =
                clamp_edge_segment(flash.segment_start_px, flash.segment_end_px, mon_w);
            let bottom_y = flash
                .monitor_y
                .saturating_add(mon_h)
                .saturating_sub(thickness);
            Bounds::new(
                point(
                    DevicePixels(flash.monitor_x.saturating_add(seg_start)),
                    DevicePixels(bottom_y),
                ),
                size(DevicePixels(seg_end - seg_start), DevicePixels(thickness)),
            )
        }
    }
}

/// Native monitor snapshot for the transient `3 px` Flow screen-edge accent window.
#[derive(Clone, Copy)]
pub(crate) struct FlowEdgePlacement {
    display_id: DisplayId,
    display: Bounds<DevicePixels>,
    dpi: u32,
    bounds: Bounds<DevicePixels>,
}

impl FlowEdgePlacement {
    /// Non-activating 1px bootstrap window options on the target monitor.
    pub(crate) fn window_options(&self) -> WindowOptions {
        WindowOptions {
            display_id: Some(self.display_id),
            window_bounds: Some(WindowBounds::Windowed(bootstrap_bounds(
                self.display,
                self.dpi,
            ))),
            titlebar: None,
            focus: false,
            show: true,
            kind: WindowKind::PopUp,
            is_movable: false,
            is_resizable: false,
            is_minimizable: false,
            window_background: WindowBackgroundAppearance::Transparent,
            app_id: Some(crate::flow_edge_flash::FLOW_EDGE_APP_ID.to_owned()),
            ..WindowOptions::default()
        }
    }
}

/// Logical clearance kept between a tray flyout window and the monitor's
/// work-area edge.
pub(crate) const TRAY_EDGE_CLEARANCE_LOGICAL: f32 = 8.0;

/// One native monitor snapshot for the Windows 11 Fluent 2 tray flyout,
/// kept through bootstrap-window creation and submenu height updates.
#[derive(Clone, Copy)]
pub(crate) struct TrayPlacement {
    display_id: DisplayId,
    anchor: Point<DevicePixels>,
    display: Bounds<DevicePixels>,
    work: Bounds<DevicePixels>,
    dpi: u32,
    size: Size<Pixels>,
    inset_logical: f32,
    opens_above: Option<bool>,
    #[cfg(target_os = "windows")]
    prior_foreground: Option<isize>,
}

impl TrayPlacement {
    /// Bootstrap window options for the tray flyout: transparent `PopUp` that
    /// accepts focus for keyboard navigation and deactivation dismissal.
    pub(crate) fn window_options(&self) -> WindowOptions {
        WindowOptions {
            display_id: Some(self.display_id),
            window_bounds: Some(WindowBounds::Windowed(bootstrap_bounds(
                self.display,
                self.dpi,
            ))),
            titlebar: None,
            focus: true,
            show: true,
            kind: WindowKind::PopUp,
            is_movable: false,
            is_resizable: false,
            is_minimizable: false,
            window_background: WindowBackgroundAppearance::Transparent,
            app_id: Some(crate::tray_flyout::TRAY_APP_ID.to_owned()),
            ..WindowOptions::default()
        }
    }

    /// Physical screen bounds positioned above or below [`Self::anchor`],
    /// locking the initial vertical direction into [`Self::opens_above`] so
    /// subsequent submenu height changes keep the same anchored edge.
    #[expect(
        clippy::cast_possible_truncation,
        reason = "flyout dimensions scaled by a native display DPI fit in screen-sized i32 pixels"
    )]
    pub(crate) fn resolve_bounds(&mut self, dpi: u32) -> Bounds<DevicePixels> {
        let scaled = |logical: f32| {
            DevicePixels((f64::from(logical) * f64::from(dpi) / 96.0).round() as i32)
        };
        let width = scaled(self.size.width.as_f32());
        let height = scaled(self.size.height.as_f32());
        let clearance = scaled((TRAY_EDGE_CLEARANCE_LOGICAL - self.inset_logical).max(0.0));
        let (bounds, opens_above) = resolve_flyout_work_bounds(
            self.work,
            self.anchor,
            size(width, height),
            clearance,
            self.opens_above,
        );
        self.opens_above = Some(opens_above);
        bounds
    }
}

/// Position a flyout of `window_size` near `anchor`, choosing above or below
/// the anchor and clamping strictly inside `work` with `clearance` physical
/// pixels of edge clearance whenever `work` is large enough.
#[cfg(test)]
pub(crate) fn flyout_work_bounds(
    work: Bounds<DevicePixels>,
    anchor: Point<DevicePixels>,
    window_size: Size<DevicePixels>,
    clearance: DevicePixels,
) -> Bounds<DevicePixels> {
    resolve_flyout_work_bounds(work, anchor, window_size, clearance, None).0
}

/// Position a flyout of `window_size` near `anchor`, clamping height to fit
/// `work` before positioning and honoring `locked_opens_above` when `Some` so
/// submenu resizes keep their initial vertical expansion direction.
pub(crate) fn resolve_flyout_work_bounds(
    work: Bounds<DevicePixels>,
    anchor: Point<DevicePixels>,
    window_size: Size<DevicePixels>,
    clearance: DevicePixels,
    locked_opens_above: Option<bool>,
) -> (Bounds<DevicePixels>, bool) {
    let double_clearance = clearance.0.saturating_mul(2);
    let max_height = if work.size.height.0 > double_clearance {
        DevicePixels((work.size.height.0 - double_clearance).max(1))
    } else {
        DevicePixels(work.size.height.0.max(1))
    };
    let clamped_height = DevicePixels(window_size.height.0.min(max_height.0).max(1));
    let clamped_size = size(window_size.width, clamped_height);

    let opens_above = locked_opens_above.unwrap_or_else(|| {
        if anchor.y >= work.bottom() {
            true
        } else if anchor.y <= work.top() {
            false
        } else {
            let room_above = anchor.y.0 - clearance.0 - work.top().0;
            let room_below = work.bottom().0 - (anchor.y.0 + clearance.0);
            room_above >= clamped_height.0 || room_above >= room_below
        }
    });

    let desired_x = anchor.x - DevicePixels(clamped_size.width.0 / 2);
    let desired_y = if opens_above {
        anchor.y.min(work.bottom()) - clamped_height - clearance
    } else {
        anchor.y.max(work.top()) + clearance
    };
    let x = clamp_axis(
        desired_x,
        work.left(),
        work.right(),
        clamped_size.width,
        clearance,
    );
    let y = clamp_axis(
        desired_y,
        work.top(),
        work.bottom(),
        clamped_size.height,
        clearance,
    );
    (Bounds::new(point(x, y), clamped_size), opens_above)
}

fn clamp_axis(
    desired: DevicePixels,
    start: DevicePixels,
    end: DevicePixels,
    length: DevicePixels,
    clearance: DevicePixels,
) -> DevicePixels {
    let padded_min = start + clearance;
    let padded_max = end - length - clearance;
    if padded_min <= padded_max {
        DevicePixels(desired.0.clamp(padded_min.0, padded_max.0))
    } else {
        let fallback_max = (end - length).max(start);
        DevicePixels(desired.0.clamp(start.0, fallback_max.0))
    }
}

/// The 1px bootstrap at the monitor's centre, in its logical pixels.
///
/// GPUI validates requested bounds by scaling their centre with the requested
/// monitor's own factor. Bounds that land elsewhere are replaced by its
/// default (large, and here visible) window, so they must be expressed for
/// this monitor rather than as a global logical point.
fn bootstrap_bounds(display: Bounds<DevicePixels>, dpi: u32) -> Bounds<Pixels> {
    Bounds::new(display.center(), size(DevicePixels(1), DevicePixels(1)))
        .to_pixels(scale_factor(dpi))
}

/// GPUI's per-monitor scale factor, `dpi / 96`.
#[expect(
    clippy::cast_precision_loss,
    reason = "effective DPIs are a few hundred, exactly representable in f32"
)]
fn scale_factor(dpi: u32) -> f32 {
    dpi as f32 / 96.0
}

/// Return `true` when physical screen `cursor` `(x, y)` lies outside the
/// circular ring footprint of `footprint_logical` DIP (and, when inside a
/// sub-ring, outside the centered header/back chrome rectangle) centered on
/// `rect` `(left, top, right, bottom)` at `dpi`.
#[cfg_attr(
    not(any(target_os = "windows", test)),
    expect(
        dead_code,
        reason = "used by Windows click-away detection and cross-platform tests"
    )
)]
#[must_use]
pub(crate) fn point_outside_ring_hit_area(
    cursor: (i32, i32),
    rect: (i32, i32, i32, i32),
    footprint_logical: f32,
    sub_ring_chrome_half_extents: Option<(f32, f32)>,
    dpi: u32,
) -> bool {
    let center_x = f64::midpoint(f64::from(rect.0), f64::from(rect.2));
    let center_y = f64::midpoint(f64::from(rect.1), f64::from(rect.3));
    let effective_dpi = if dpi == 0 { 96 } else { dpi };
    let scale = f64::from(effective_dpi) / 96.0;
    let dx = f64::from(cursor.0) - center_x;
    let dy = f64::from(cursor.1) - center_y;
    let radius_px = f64::from(footprint_logical) * 0.5 * scale;
    if dx.hypot(dy) <= radius_px {
        return false;
    }
    if let Some((half_w, half_h)) = sub_ring_chrome_half_extents
        && dx.abs() <= f64::from(half_w) * scale
        && dy.abs() <= f64::from(half_h) * scale
    {
        return false;
    }
    true
}

/// Return `true` when physical screen `cursor` `(x, y)` lies outside the
/// circular ring footprint of `footprint_logical` DIP centered on `rect`
/// `(left, top, right, bottom)` at `dpi`.
#[cfg(test)]
#[must_use]
pub(crate) fn point_outside_ring_footprint(
    cursor: (i32, i32),
    rect: (i32, i32, i32, i32),
    footprint_logical: f32,
    dpi: u32,
) -> bool {
    point_outside_ring_hit_area(cursor, rect, footprint_logical, None, dpi)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::notice::stack_size;

    fn placement(cursor: (i32, i32), rect: (i32, i32, i32, i32)) -> RingPlacement {
        RingPlacement {
            display_id: DisplayId::from(42),
            cursor: point(DevicePixels(cursor.0), DevicePixels(cursor.1)),
            display: Bounds::new(
                point(DevicePixels(rect.0), DevicePixels(rect.1)),
                size(DevicePixels(rect.2 - rect.0), DevicePixels(rect.3 - rect.1)),
            ),
            dpi: 96,
            edge: gpui::px(360.0),
        }
    }

    /// The single positioned window this placement opens.
    #[track_caller]
    fn opened(placement: &RingPlacement) -> WindowOptions {
        let mut windows = placement.openings().into_iter().flatten();
        let (options, panel) = windows.next().expect("a Windows ring opens a window");
        assert!(windows.next().is_none(), "a Windows ring opens one window");
        assert_eq!(panel, Placement::Window);
        options
    }

    /// Mirror GPUI's validation: the requested bounds, scaled by the requested
    /// monitor's own factor, must land back on that monitor as a 1px window.
    #[track_caller]
    fn assert_bootstrap_on_display(placement: &RingPlacement) {
        let Some(WindowBounds::Windowed(bounds)) = opened(placement).window_bounds else {
            panic!("the ring must request windowed bootstrap bounds");
        };
        let device = bounds.to_device_pixels(placement.scale_factor());
        assert!(
            placement.display.contains(&device.center()),
            "bootstrap {device:?} is off its monitor {:?}",
            placement.display
        );
        assert_eq!(device.size, size(DevicePixels(1), DevicePixels(1)));
    }

    #[test]
    fn native_monitor_identity_survives_logical_overlap() {
        // 100% primary [0,1920), 200% right-hand monitor [1920,4480). The
        // bootstrap's logical centre (1600,360) also lies inside the primary's
        // logical rectangle, yet must resolve to the 200% monitor.
        let placement = RingPlacement {
            dpi: 192,
            ..placement((2000, 800), (1920, 0, 4480, 1440))
        };
        let options = opened(&placement);
        assert_eq!(options.display_id, Some(DisplayId::from(42)));
        assert!(
            options.show,
            "GPUI only applies DWM transparency to a window created visible"
        );
        assert_bootstrap_on_display(&placement);
        let bounds = placement.bounds(192);
        assert_eq!(bounds.origin, point(DevicePixels(1920), DevicePixels(440)));
        assert_eq!(bounds.size, size(DevicePixels(720), DevicePixels(720)));
    }

    #[test]
    fn bootstrap_opens_on_each_mixed_dpi_monitor() {
        // A 150% primary at the origin and a 125% monitor to its left: a
        // global (0,0) bootstrap matched only the primary, so on the left
        // monitor GPUI fell back to its large default window instead.
        for (cursor, rect, dpi) in [
            ((700, 1200), (0, 0, 1440, 2560), 144),
            ((-1200, 800), (-2560, 105, 0, 1545), 120),
        ] {
            assert_bootstrap_on_display(&RingPlacement {
                dpi,
                ..placement(cursor, rect)
            });
        }
    }

    #[test]
    fn physical_center_is_independent_of_monitor_scale_and_global_origin() {
        for (cursor, rect, dpi, origin, edge) in [
            ((3000, 850), (1920, 0, 4480, 1440), 192, (2640, 490), 720),
            ((900, 600), (0, 0, 1920, 1080), 96, (720, 420), 360),
            // 150% left, 125% above, and 175% below-left with nonzero X/Y.
            ((-1400, 450), (-2560, -200, 0, 1240), 144, (-1670, 180), 540),
            ((-300, -700), (-640, -1440, 1920, 0), 120, (-525, -925), 450),
            (
                (-1200, 1600),
                (-1920, 1080, 0, 2520),
                168,
                (-1515, 1285),
                630,
            ),
        ] {
            let bounds = placement(cursor, rect).bounds(dpi);
            assert_eq!(
                bounds.origin,
                point(DevicePixels(origin.0), DevicePixels(origin.1))
            );
            assert_eq!(bounds.size, size(DevicePixels(edge), DevicePixels(edge)));
        }
    }

    #[test]
    fn monitor_seams_and_outer_edges_clamp_on_the_selected_side() {
        for (cursor, rect, dpi, origin) in [
            ((1919, 600), (0, 0, 1920, 1080), 96, (1560, 420)),
            ((1920, 600), (1920, 0, 4480, 1440), 192, (1920, 240)),
            ((4479, 1439), (1920, 0, 4480, 1440), 192, (3760, 720)),
            ((-1, 600), (-2560, -200, 0, 1240), 144, (-540, 330)),
            ((0, 600), (0, 0, 1920, 1080), 96, (0, 420)),
            ((600, -1), (-640, -1440, 1920, 0), 120, (375, -450)),
            ((600, 0), (0, 0, 1920, 1080), 96, (420, 0)),
            ((-640, -1440), (-640, -1440, 1920, 0), 120, (-640, -1440)),
        ] {
            let bounds = placement(cursor, rect).bounds(dpi);
            assert_eq!(
                bounds.origin,
                point(DevicePixels(origin.0), DevicePixels(origin.1))
            );
        }
    }

    #[test]
    fn undersized_display_keeps_a_valid_clamp_range() {
        let bounds = placement((-100, -50), (-200, -100, 0, 0)).bounds(192);
        assert_eq!(bounds.origin, point(DevicePixels(-200), DevicePixels(-100)));
        assert_eq!(bounds.size, size(DevicePixels(720), DevicePixels(720)));
    }

    fn rect_bounds(rect: (i32, i32, i32, i32)) -> Bounds<DevicePixels> {
        Bounds::new(
            point(DevicePixels(rect.0), DevicePixels(rect.1)),
            size(DevicePixels(rect.2 - rect.0), DevicePixels(rect.3 - rect.1)),
        )
    }

    fn notice(
        display: (i32, i32, i32, i32),
        work: (i32, i32, i32, i32),
        dpi: u32,
    ) -> NoticePlacement {
        NoticePlacement {
            display_id: DisplayId::from(7),
            display: rect_bounds(display),
            work: rect_bounds(work),
            dpi,
            // One card: 344x88 logical pixels.
            size: stack_size(1),
            position: HudPosition::BottomCenter,
            margin_logical: BOTTOM_MARGIN,
            app_id: None,
            click_through: false,
        }
    }

    #[test]
    fn a_notice_sits_centred_above_the_taskbar() {
        // 1920×1080 at 100%, with a 48px taskbar along the bottom.
        let bounds = notice((0, 0, 1920, 1080), (0, 0, 1920, 1032), 96).bounds(96);
        assert_eq!(bounds.size, size(DevicePixels(344), DevicePixels(88)));
        // Centred: (1920 - 344) / 2 = 788. Above the taskbar by the margin:
        // 1032 - 88 - 48 = 896.
        assert_eq!(bounds.origin, point(DevicePixels(788), DevicePixels(896)));
    }

    #[test]
    fn a_notice_scales_with_its_monitor_and_follows_its_work_area() {
        // A 200% monitor right of the primary, taskbar on its left edge.
        let bounds = notice((1920, 0, 4480, 1440), (2016, 0, 4480, 1440), 192).bounds(192);
        assert_eq!(bounds.size, size(DevicePixels(688), DevicePixels(176)));
        // (2464 - 688) / 2 = 888 into the work area; 1440 - 176 - 96 = 1168.
        assert_eq!(bounds.origin, point(DevicePixels(2904), DevicePixels(1168)));
    }

    #[test]
    fn a_notice_opens_as_a_bootstrap_on_its_monitor() {
        let placement = notice((-2560, 105, 0, 1545), (-2560, 105, 0, 1497), 120);
        let options = placement
            .openings()
            .into_iter()
            .next()
            .expect("a Windows notice opens one window");
        assert_eq!(options.display_id, Some(DisplayId::from(7)));
        assert!(
            options.show,
            "GPUI only applies DWM transparency to a window created visible"
        );
        let Some(WindowBounds::Windowed(bounds)) = options.window_bounds else {
            panic!("the notice must request windowed bootstrap bounds");
        };
        let device = bounds.to_device_pixels(scale_factor(120));
        assert!(placement.display.contains(&device.center()));
        assert_eq!(device.size, size(DevicePixels(1), DevicePixels(1)));
    }

    #[test]
    fn a_work_area_smaller_than_the_notice_anchors_it_top_left() {
        let bounds = notice((0, 0, 200, 60), (0, 0, 200, 60), 96).bounds(96);
        assert_eq!(bounds.origin, point(DevicePixels(0), DevicePixels(0)));
    }

    #[test]
    fn all_seven_hud_positions_anchor_inside_work_area_with_margin() {
        let work = rect_bounds((0, 0, 1920, 1032));
        let win = size(DevicePixels(360), DevicePixels(72));
        let margin = DevicePixels(32);

        let expected = [
            (HudPosition::TopLeft, (32, 32)),
            (HudPosition::TopCenter, (780, 32)),
            (HudPosition::TopRight, (1528, 32)),
            (HudPosition::Center, (780, 480)),
            (HudPosition::BottomLeft, (32, 928)),
            (HudPosition::BottomCenter, (780, 928)),
            (HudPosition::BottomRight, (1528, 928)),
        ];
        for (pos, (x, y)) in expected {
            let bounds = anchored_work_bounds(work, win, pos, margin);
            assert_eq!(
                bounds.origin,
                point(DevicePixels(x), DevicePixels(y)),
                "position {pos:?}"
            );
            assert_eq!(bounds.size, win);
        }
    }

    fn tray_placement(
        anchor: (i32, i32),
        display: (i32, i32, i32, i32),
        work: (i32, i32, i32, i32),
        dpi: u32,
        logical_height: f32,
    ) -> TrayPlacement {
        TrayPlacement {
            display_id: DisplayId::from(11),
            anchor: point(DevicePixels(anchor.0), DevicePixels(anchor.1)),
            display: rect_bounds(display),
            work: rect_bounds(work),
            dpi,
            size: Size::new(
                gpui::px(crate::tray_flyout::WIDTH),
                gpui::px(logical_height),
            ),
            inset_logical: 0.0,
            opens_above: None,
            #[cfg(target_os = "windows")]
            prior_foreground: None,
        }
    }

    #[test]
    fn tray_flyout_sits_above_bottom_taskbar_and_clamps_to_work_area() {
        let work = rect_bounds((0, 0, 1920, 1032));
        let win = size(DevicePixels(288), DevicePixels(320));
        let clearance = DevicePixels(8);

        // Cursor in the bottom-right notification area below `work.bottom()`.
        let tray = flyout_work_bounds(
            work,
            point(DevicePixels(1820), DevicePixels(1056)),
            win,
            clearance,
        );
        assert_eq!(tray.origin, point(DevicePixels(1624), DevicePixels(704)));
        assert_eq!(tray.size, win);

        // Cursor near the top edge flips the flyout below the cursor.
        let top = flyout_work_bounds(
            work,
            point(DevicePixels(960), DevicePixels(80)),
            win,
            clearance,
        );
        assert_eq!(top.origin, point(DevicePixels(816), DevicePixels(88)));
    }

    #[test]
    fn tray_flyout_clamps_height_inside_work_area_on_200_percent_1080p() {
        // 1920x1080 physical at 200% DPI (192) with a 48 DIP (96 px) bottom
        // taskbar leaves 984 physical px (492 DIP) of work height - shorter
        // than a 20-item 520 DIP (1040 px) flyout.
        let mut placement = tray_placement(
            (1820, 1056),
            (0, 0, 1920, 1080),
            (0, 0, 1920, 984),
            192,
            520.0,
        );
        let options = placement.window_options();
        assert_eq!(options.display_id, Some(DisplayId::from(11)));

        let bounds = placement.resolve_bounds(192);
        // Clearance is 8 DIP * 2 = 16 px on both top and bottom edges:
        // max height = 984 - 32 = 952 px (476 DIP), sitting at y = 16..968.
        // Width is 336 DIP * 2 = 672 px.
        assert_eq!(bounds.size, size(DevicePixels(672), DevicePixels(952)));
        assert_eq!(bounds.origin.y, DevicePixels(16));
        assert_eq!(bounds.bottom(), DevicePixels(968));
    }

    #[test]
    fn tray_flyout_locks_vertical_direction_across_submenu_resizes() {
        // Mid-screen anchor at y = 440 on a 1032 px work area (100% DPI):
        // room above = 432 px, room below = 584 px. A tall 500 px root menu
        // opens BELOW the anchor (y = 448..948). Drilling into a short 160 px
        // submenu would fit above (160 <= 432), yet must stay locked below the
        // anchor so the menu never jumps across the cursor.
        let mut below = tray_placement(
            (960, 440),
            (0, 0, 1920, 1080),
            (0, 0, 1920, 1032),
            96,
            500.0,
        );
        let root_below = below.resolve_bounds(96);
        assert_eq!(below.opens_above, Some(false));
        assert_eq!(root_below.origin.y, DevicePixels(448));
        assert_eq!(root_below.size.height, DevicePixels(500));

        below.size.height = gpui::px(160.0);
        let submenu_below = below.resolve_bounds(96);
        assert_eq!(below.opens_above, Some(false));
        assert_eq!(submenu_below.origin.y, DevicePixels(448));
        assert_eq!(submenu_below.size.height, DevicePixels(160));

        // Symmetric case: anchor at y = 620 (room above = 612, room below = 404).
        // A 480 px root menu opens ABOVE the anchor with bottom edge at 612;
        // resizing to a 160 px submenu keeps the bottom edge locked at 612.
        let mut above = tray_placement(
            (960, 620),
            (0, 0, 1920, 1080),
            (0, 0, 1920, 1032),
            96,
            480.0,
        );
        let root_above = above.resolve_bounds(96);
        assert_eq!(above.opens_above, Some(true));
        assert_eq!(root_above.bottom(), DevicePixels(612));

        above.size.height = gpui::px(160.0);
        let submenu_above = above.resolve_bounds(96);
        assert_eq!(above.opens_above, Some(true));
        assert_eq!(submenu_above.bottom(), DevicePixels(612));
        assert_eq!(submenu_above.origin.y, DevicePixels(452));
    }

    #[test]
    fn ring_outside_footprint_detection_scales_accurately_across_mixed_dpi() {
        // Medium ring footprint = 2 * (76 + 25 + 6) = 214 DIP (radius 107 DIP).
        // On a 200% DPI monitor (192 DPI), physical window is 720x720 at (2000, 300..2720, 1020),
        // center = (2360, 660), physical footprint radius = 214 px.
        let rect = (2000, 300, 2720, 1020);
        assert!(!point_outside_ring_footprint((2360, 660), rect, 214.0, 192));
        assert!(!point_outside_ring_footprint((2560, 660), rect, 214.0, 192));
        // Transparent corner inside 720x720 HWND (`(2020, 320)`, distance ~480 px > 214 px) IS outside the ring!
        assert!(point_outside_ring_footprint((2020, 320), rect, 214.0, 192));
        // Off-window desktop click IS outside the ring.
        assert!(point_outside_ring_footprint((1200, 500), rect, 214.0, 192));
    }

    #[test]
    fn sub_ring_chrome_bounds_protect_back_and_title_pills_from_click_away() {
        // Medium ring (360x360 at 100% DPI -> 0..360, center 180, 180), footprint 214 (radius 107).
        // Sub-ring chrome spans half-width 76, half-height 180 (covering y = 0..360 centered).
        let rect = (0, 0, 360, 360);
        let chrome = Some((76.0, 180.0));
        // Clicking the bottom "Back to main ring" pill (x=180, y=348, dy=+168 > 107) stays INSIDE.
        assert!(!point_outside_ring_hit_area(
            (180, 348),
            rect,
            214.0,
            chrome,
            96
        ));
        // Clicking the top sub-ring title pill (x=180, y=12, dy=-168) stays INSIDE.
        assert!(!point_outside_ring_hit_area(
            (180, 12),
            rect,
            214.0,
            chrome,
            96
        ));
        // Clicking a transparent corner outside both the circle and the chrome column IS outside.
        assert!(point_outside_ring_hit_area(
            (20, 20),
            rect,
            214.0,
            chrome,
            96
        ));
    }
}
