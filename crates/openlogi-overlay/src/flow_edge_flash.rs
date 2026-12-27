//! Transient, click-through `3 px` Windows 11 Fluent 2 screen-edge indicator
//! shown when Flow hands pointer focus off across or onto a monitor border.
//!
//! Painted as a solid single Windows system accent line (`AccentFillColorDefault`)
//! with zero gradients, rounded blobs, or drop shadows. Automatically dismisses
//! after `320 ms` and releases the overlay's display connection when idle.

use std::time::Duration;

use gpui::{
    AnyWindowHandle, App, AppContext as _, Bounds, Context, Global, Hsla, IntoElement, Render,
    Size, Styled, Task, Window, WindowBackgroundAppearance, WindowBounds, WindowHandle, WindowKind,
    WindowOptions, div, point, px,
};
use openlogi_ipc::{FlowEdgeFlash, FlowEdgeSide};
use tracing::warn;

use crate::platform::{FlowEdgePlacement, system_accent_color};

/// Thickness in pixels of the borderless Flow screen-edge accent indicator.
pub(crate) const EDGE_THICKNESS_PX: i32 = 3;

/// Duration before an active Flow screen-edge flash dismisses automatically.
pub(crate) const AUTO_DISMISS_DURATION: Duration = Duration::from_millis(320);

/// Window identity for the transient Flow screen-edge indicator.
pub(crate) const FLOW_EDGE_APP_ID: &str = "openlogi-flow-edge-flash";

#[derive(Default)]
struct FlowEdgeFlashState {
    last_sequence: Option<u64>,
    dismiss_task: Option<Task<()>>,
}

impl Global for FlowEdgeFlashState {}

fn ensure_state(cx: &mut App) {
    if !cx.has_global::<FlowEdgeFlashState>() {
        cx.set_global(FlowEdgeFlashState::default());
    }
}

/// Clamp `[start_px, end_px]` into `[0, axis_len]` with a minimum length of `1 px`.
#[must_use]
pub(crate) fn clamp_segment_px(start_px: i32, end_px: i32, axis_len: i32) -> (i32, i32) {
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

/// Compute the `(x, y, width, height)` screen rectangle in pixels for `flash`,
/// positioned flush along the crossed monitor edge (`Left`, `Right`, `Top`, or
/// `Bottom`) and clamped strictly within `(monitor_x, monitor_y, monitor_width, monitor_height)`.
#[must_use]
pub(crate) fn edge_window_rect_px(flash: &FlowEdgeFlash) -> (i32, i32, i32, i32) {
    let mon_w = i32::try_from(flash.monitor_width)
        .unwrap_or(i32::MAX)
        .max(1);
    let mon_h = i32::try_from(flash.monitor_height)
        .unwrap_or(i32::MAX)
        .max(1);
    match flash.side {
        FlowEdgeSide::Left => {
            let thickness = EDGE_THICKNESS_PX.min(mon_w);
            let (seg_start, seg_end) =
                clamp_segment_px(flash.segment_start_px, flash.segment_end_px, mon_h);
            (
                flash.monitor_x,
                flash.monitor_y.saturating_add(seg_start),
                thickness,
                seg_end - seg_start,
            )
        }
        FlowEdgeSide::Right => {
            let thickness = EDGE_THICKNESS_PX.min(mon_w);
            let (seg_start, seg_end) =
                clamp_segment_px(flash.segment_start_px, flash.segment_end_px, mon_h);
            let x = flash
                .monitor_x
                .saturating_add(mon_w)
                .saturating_sub(thickness);
            (
                x,
                flash.monitor_y.saturating_add(seg_start),
                thickness,
                seg_end - seg_start,
            )
        }
        FlowEdgeSide::Top => {
            let thickness = EDGE_THICKNESS_PX.min(mon_h);
            let (seg_start, seg_end) =
                clamp_segment_px(flash.segment_start_px, flash.segment_end_px, mon_w);
            (
                flash.monitor_x.saturating_add(seg_start),
                flash.monitor_y,
                seg_end - seg_start,
                thickness,
            )
        }
        FlowEdgeSide::Bottom => {
            let thickness = EDGE_THICKNESS_PX.min(mon_h);
            let (seg_start, seg_end) =
                clamp_segment_px(flash.segment_start_px, flash.segment_end_px, mon_w);
            let y = flash
                .monitor_y
                .saturating_add(mon_h)
                .saturating_sub(thickness);
            (
                flash.monitor_x.saturating_add(seg_start),
                y,
                seg_end - seg_start,
                thickness,
            )
        }
    }
}

/// Solid single-accent borderless indicator view for a Flow screen-edge crossing.
pub(crate) struct FlowEdgeFlashView {
    flash: FlowEdgeFlash,
    accent: Hsla,
}

impl Render for FlowEdgeFlashView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div().size_full().bg(self.accent)
    }
}

/// Close any open Flow screen-edge flash window.
pub(crate) fn close_open(cx: &mut App) {
    let open: Vec<WindowHandle<FlowEdgeFlashView>> = cx
        .windows()
        .iter()
        .filter_map(AnyWindowHandle::downcast::<FlowEdgeFlashView>)
        .collect();
    for view in open {
        let _ = view.update(cx, |_, window, _| window.remove_window());
    }
}

/// Present or update the transient `3 px` Flow screen-edge highlight when a new
/// `FlowEdgeFlash` (`sequence` changed) arrives, or dismiss it when `None`.
pub(crate) fn present(cx: &mut App, shown: Option<FlowEdgeFlash>) {
    ensure_state(cx);
    let Some(flash) = shown else {
        cx.global_mut::<FlowEdgeFlashState>().dismiss_task = None;
        close_open(cx);
        crate::windowing::release_if_idle(cx);
        return;
    };
    if cx.global::<FlowEdgeFlashState>().last_sequence == Some(flash.sequence) {
        crate::windowing::release_if_idle(cx);
        return;
    }
    cx.global_mut::<FlowEdgeFlashState>().last_sequence = Some(flash.sequence);

    let dark_mode = crate::hud_config::is_dark_mode();
    let accent = system_accent_color(dark_mode);
    let sequence = flash.sequence;

    let open: Vec<WindowHandle<FlowEdgeFlashView>> = cx
        .windows()
        .iter()
        .filter_map(AnyWindowHandle::downcast::<FlowEdgeFlashView>)
        .collect();

    if open.is_empty() {
        if !open_edge_window(cx, flash, accent) {
            crate::windowing::release_if_idle(cx);
            return;
        }
    } else {
        update_open_edge_windows(cx, &open, &flash, accent);
    }

    arm_auto_dismiss(cx, sequence);
}

fn arm_auto_dismiss(cx: &mut App, sequence: u64) {
    let task = cx.spawn(async move |cx| {
        cx.background_executor().timer(AUTO_DISMISS_DURATION).await;
        cx.update(|cx| {
            let should_close = cx
                .try_global::<FlowEdgeFlashState>()
                .is_some_and(|state| state.last_sequence == Some(sequence));
            if should_close {
                cx.global_mut::<FlowEdgeFlashState>().dismiss_task = None;
                close_open(cx);
                crate::windowing::release_if_idle(cx);
            }
        });
    });
    cx.global_mut::<FlowEdgeFlashState>().dismiss_task = Some(task);
}

fn open_edge_window(cx: &mut App, flash: FlowEdgeFlash, accent: Hsla) -> bool {
    if cfg!(test) {
        let options = test_window_options(&flash);
        return match cx.open_window(options, |_, cx| {
            cx.new(|_| FlowEdgeFlashView { flash, accent })
        }) {
            Ok(_) => true,
            Err(error) => {
                warn!(%error, "could not open Flow edge highlight test window");
                false
            }
        };
    }

    let placement = match FlowEdgePlacement::capture(cx, &flash) {
        Ok(placement) => placement,
        Err(error) => {
            warn!(%error, "could not locate target display for Flow edge highlight");
            return false;
        }
    };
    let options = placement.window_options();
    let handle = match cx.open_window(options, |_, cx| {
        cx.new(|_| FlowEdgeFlashView { flash, accent })
    }) {
        Ok(handle) => handle,
        Err(error) => {
            warn!(%error, "could not open Flow edge highlight window");
            return false;
        }
    };
    let placed = handle
        .update(cx, |_, window, cx| {
            placement.show(window).map(|()| window.bounds_changed(cx))
        })
        .and_then(std::convert::identity);
    if let Err(error) = placed {
        warn!(%error, "could not position Flow edge highlight window");
        let _ = handle.update(cx, |_, window, _| window.remove_window());
        return false;
    }
    true
}

fn update_open_edge_windows(
    cx: &mut App,
    open: &[WindowHandle<FlowEdgeFlashView>],
    flash: &FlowEdgeFlash,
    accent: Hsla,
) {
    let placement = if cfg!(test) {
        None
    } else {
        FlowEdgePlacement::capture(cx, flash).ok()
    };
    for view in open {
        let _ = view.update(cx, |view, window, cx| {
            view.flash = flash.clone();
            view.accent = accent;
            if let Some(placement) = &placement {
                let _ = placement
                    .reposition(window)
                    .map(|()| window.bounds_changed(cx));
            }
            cx.notify();
        });
    }
}

#[expect(
    clippy::cast_precision_loss,
    reason = "screen coordinates in test fixtures fit well within f32"
)]
fn test_window_options(flash: &FlowEdgeFlash) -> WindowOptions {
    let (x, y, w, h) = edge_window_rect_px(flash);
    let bounds = Bounds::new(
        point(px(x as f32), px(y as f32)),
        Size::new(px(w as f32), px(h as f32)),
    );
    WindowOptions {
        titlebar: None,
        focus: false,
        show: true,
        kind: WindowKind::PopUp,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        window_background: WindowBackgroundAppearance::Transparent,
        app_id: Some(FLOW_EDGE_APP_ID.to_owned()),
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        ..WindowOptions::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_flash(
        side: FlowEdgeSide,
        start_px: i32,
        end_px: i32,
        sequence: u64,
    ) -> FlowEdgeFlash {
        FlowEdgeFlash {
            side,
            monitor_x: 1920,
            monitor_y: -200,
            monitor_width: 2560,
            monitor_height: 1440,
            segment_start_px: start_px,
            segment_end_px: end_px,
            sequence,
        }
    }

    #[test]
    fn four_sides_position_flush_3px_indicator_along_crossed_segment() {
        let left = edge_window_rect_px(&sample_flash(FlowEdgeSide::Left, 120, 920, 1));
        assert_eq!(left, (1920, -80, 3, 800));

        let right = edge_window_rect_px(&sample_flash(FlowEdgeSide::Right, 120, 920, 2));
        // Monitor spans X = 1920..4480, so right 3px border sits at X = 4477..4480.
        assert_eq!(right, (4477, -80, 3, 800));

        let top = edge_window_rect_px(&sample_flash(FlowEdgeSide::Top, 300, 1500, 3));
        assert_eq!(top, (2220, -200, 1200, 3));

        let bottom = edge_window_rect_px(&sample_flash(FlowEdgeSide::Bottom, 300, 1500, 4));
        // Monitor spans Y = -200..1240, so bottom 3px border sits at Y = 1237..1240.
        assert_eq!(bottom, (2220, 1237, 1200, 3));
    }

    #[test]
    fn edge_window_rect_clamps_out_of_bounds_reversed_and_collapsed_segments() {
        // Negative start and overflowing end clamp to the full monitor edge.
        let overflow_left = edge_window_rect_px(&sample_flash(FlowEdgeSide::Left, -400, 5000, 5));
        assert_eq!(overflow_left, (1920, -200, 3, 1440));

        // Reversed segment endpoints normalize cleanly.
        let reversed_top = edge_window_rect_px(&sample_flash(FlowEdgeSide::Top, 1800, 400, 6));
        assert_eq!(reversed_top, (2320, -200, 1400, 3));

        // Collapsed segment beyond monitor bounds stays flush inside the corner with >= 1px length.
        let past_end = edge_window_rect_px(&sample_flash(FlowEdgeSide::Bottom, 4000, 4000, 7));
        assert_eq!(past_end, (4479, 1237, 1, 3));

        // Windows platform helper matches identical physical bounds on all four sides.
        for side in [
            FlowEdgeSide::Left,
            FlowEdgeSide::Right,
            FlowEdgeSide::Top,
            FlowEdgeSide::Bottom,
        ] {
            let flash = sample_flash(side, -50, 3000, 8);
            let (x, y, w, h) = edge_window_rect_px(&flash);
            let win_bounds = crate::platform::flow_edge_flash_bounds(&flash);
            assert_eq!(win_bounds.origin.x.0, x);
            assert_eq!(win_bounds.origin.y.0, y);
            assert_eq!(win_bounds.size.width.0, w);
            assert_eq!(win_bounds.size.height.0, h);
        }
    }

    fn shown_sequences(cx: &mut gpui::TestAppContext) -> Vec<(u64, FlowEdgeSide)> {
        cx.update(|cx| {
            cx.windows()
                .iter()
                .filter_map(AnyWindowHandle::downcast::<FlowEdgeFlashView>)
                .filter_map(|window| {
                    window
                        .read(cx)
                        .ok()
                        .map(|view| (view.flash.sequence, view.flash.side))
                })
                .collect()
        })
    }

    #[gpui::test]
    fn flow_edge_flash_auto_dismisses_after_320ms_and_rearms_on_new_sequence(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| present(cx, None));
        assert!(shown_sequences(cx).is_empty());

        // First sequence opens the edge indicator window.
        let first = sample_flash(FlowEdgeSide::Right, 0, 1440, 10);
        cx.update(|cx| present(cx, Some(first.clone())));
        assert_eq!(shown_sequences(cx), [(10, FlowEdgeSide::Right)]);

        // Still visible at 319 ms.
        cx.executor().advance_clock(Duration::from_millis(319));
        cx.run_until_parked();
        assert_eq!(shown_sequences(cx), [(10, FlowEdgeSide::Right)]);

        // Auto-dismisses at 320 ms.
        cx.executor().advance_clock(Duration::from_millis(1));
        cx.run_until_parked();
        assert!(shown_sequences(cx).is_empty());

        // Repeating the exact same sequence does not re-open an expired flash.
        cx.update(|cx| present(cx, Some(first)));
        cx.run_until_parked();
        assert!(shown_sequences(cx).is_empty());

        // A new sequence opens and a back-to-back crossing resets the 320 ms timer.
        cx.update(|cx| present(cx, Some(sample_flash(FlowEdgeSide::Left, 100, 900, 11))));
        assert_eq!(shown_sequences(cx), [(11, FlowEdgeSide::Left)]);

        cx.executor().advance_clock(Duration::from_millis(200));
        cx.update(|cx| present(cx, Some(sample_flash(FlowEdgeSide::Top, 0, 2560, 12))));
        cx.run_until_parked();
        assert_eq!(shown_sequences(cx), [(12, FlowEdgeSide::Top)]);

        // 200 ms into sequence 12 (400 ms after sequence 11), sequence 12 must still be showing.
        cx.executor().advance_clock(Duration::from_millis(200));
        cx.run_until_parked();
        assert_eq!(shown_sequences(cx), [(12, FlowEdgeSide::Top)]);

        // Remaining 120 ms elapses -> sequence 12 auto-dismisses cleanly.
        cx.executor().advance_clock(Duration::from_millis(120));
        cx.run_until_parked();
        assert!(shown_sequences(cx).is_empty());
    }
}
