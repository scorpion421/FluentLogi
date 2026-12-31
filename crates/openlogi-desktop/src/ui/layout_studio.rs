//! Shared snapping engine, magnetic smart guides, reference grid painter, and
//! undo/redo history for the Mouse (`Buttons`) and Keyboard (`Keys`) Visual
//! Hardware Layout Studio.

use gpui::{Bounds, PathBuilder, Pixels, Point, Window, point, px};

use crate::ui::theme::Palette;

/// Magnetic alignment threshold in logical pixels.
pub(crate) const SMART_GUIDE_THRESHOLD_PX: f32 = 4.0;
/// Fine anchor grid increment in normalized image fractions (`0.5%`).
pub(crate) const ANCHOR_GRID_STEP: f32 = 0.005;
/// Rail card grid increment in logical pixels (`4 px`).
pub(crate) const RAIL_GRID_STEP_PX: f32 = 4.0;
/// Maximum number of Undo/Redo snapshots held during a Studio edit session.
const MAX_HISTORY_LEN: usize = 64;

/// Active snapping and visual guide toggles in the Layout Studio toolbar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct StudioSnapConfig {
    /// Snap anchors to sibling X/Y axes and cards to equal-spacing midpoints.
    pub(crate) smart_guides: bool,
    /// Show subtle reference grid over the device render and snap to `0.5%` steps.
    pub(crate) show_grid: bool,
}

impl Default for StudioSnapConfig {
    fn default() -> Self {
        Self {
            smart_guides: true,
            show_grid: false,
        }
    }
}

/// Output of snapping one dragged hardware anchor point.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct SnappedPoint {
    pub(crate) x_frac: f32,
    pub(crate) y_frac: f32,
    /// Active vertical smart guide (`x_frac` in `0.0..=1.0`) when snapped.
    pub(crate) guide_x: Option<f32>,
    /// Active horizontal smart guide (`y_frac` in `0.0..=1.0`) when snapped.
    pub(crate) guide_y: Option<f32>,
}

/// Snap a normalized anchor point `(raw_x, raw_y)` against sibling `peers` and
/// the optional `0.5%` grid. Holding `Shift` (`shift_bypass = true`) disables
/// all snapping for free sub-pixel placement.
#[must_use]
pub(crate) fn snap_anchor_point(
    raw_x: f32,
    raw_y: f32,
    peers: &[(f32, f32)],
    img_w: f32,
    img_h: f32,
    cfg: StudioSnapConfig,
    shift_bypass: bool,
) -> SnappedPoint {
    let mut x = raw_x.clamp(0.01, 0.99);
    let mut y = raw_y.clamp(0.01, 0.99);
    let mut guide_x = None;
    let mut guide_y = None;

    if shift_bypass {
        return SnappedPoint {
            x_frac: x,
            y_frac: y,
            guide_x,
            guide_y,
        };
    }

    if cfg.smart_guides {
        let thresh_x = SMART_GUIDE_THRESHOLD_PX / img_w.max(1.0);
        let thresh_y = SMART_GUIDE_THRESHOLD_PX / img_h.max(1.0);
        let mut closest_horiz = thresh_x;
        let mut closest_vert = thresh_y;
        for &(px_frac, py_frac) in peers {
            let dx = (x - px_frac).abs();
            if dx <= closest_horiz {
                closest_horiz = dx;
                guide_x = Some(px_frac);
            }
            let dy = (y - py_frac).abs();
            if dy <= closest_vert {
                closest_vert = dy;
                guide_y = Some(py_frac);
            }
        }
        if let Some(gx) = guide_x {
            x = gx.clamp(0.01, 0.99);
        }
        if let Some(gy) = guide_y {
            y = gy.clamp(0.01, 0.99);
        }
    }

    if cfg.show_grid {
        if guide_x.is_none() {
            x = ((x / ANCHOR_GRID_STEP).round() * ANCHOR_GRID_STEP).clamp(0.01, 0.99);
        }
        if guide_y.is_none() {
            y = ((y / ANCHOR_GRID_STEP).round() * ANCHOR_GRID_STEP).clamp(0.01, 0.99);
        }
    }

    SnappedPoint {
        x_frac: x,
        y_frac: y,
        guide_x,
        guide_y,
    }
}

/// Snap a manually dragged callout card coordinate along its rail (`raw_px`) to
/// equal-spacing midpoints/extensions relative to `neighbor_centres_px`, or to
/// the `4 px` rail grid.
#[must_use]
pub(crate) fn snap_rail_offset(
    raw_px: f32,
    neighbor_centres_px: &[f32],
    cfg: StudioSnapConfig,
    shift_bypass: bool,
) -> (f32, Option<f32>) {
    if shift_bypass {
        return (raw_px, None);
    }

    if cfg.smart_guides && neighbor_centres_px.len() >= 2 {
        let mut sorted = neighbor_centres_px.to_vec();
        sorted.sort_by(f32::total_cmp);
        let mut best_dist = SMART_GUIDE_THRESHOLD_PX;
        let mut best_target = None;
        for pair in sorted.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            let candidates = [f32::midpoint(a, b), 2.0 * a - b, 2.0 * b - a];
            for target in candidates {
                let dist = (raw_px - target).abs();
                if dist <= best_dist {
                    best_dist = dist;
                    best_target = Some(target);
                }
            }
        }
        if let Some(snapped) = best_target {
            return (snapped, Some(snapped));
        }
    }

    let snapped = (raw_px / RAIL_GRID_STEP_PX).round() * RAIL_GRID_STEP_PX;
    (snapped, None)
}

/// Bounded undo/redo snapshot history for Layout Studio edits.
#[derive(Debug, Clone)]
pub(crate) struct StudioHistory<T: Clone> {
    undo_stack: Vec<T>,
    redo_stack: Vec<T>,
}

impl<T: Clone> Default for StudioHistory<T> {
    fn default() -> Self {
        Self {
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
        }
    }
}

impl<T: Clone> StudioHistory<T> {
    /// Record `snapshot` before applying a new user edit.
    pub(crate) fn push(&mut self, snapshot: T) {
        if self.undo_stack.len() >= MAX_HISTORY_LEN {
            self.undo_stack.remove(0);
        }
        self.undo_stack.push(snapshot);
        self.redo_stack.clear();
    }

    /// Pop the most recent undo snapshot, saving `current` onto the redo stack.
    pub(crate) fn undo(&mut self, current: T) -> Option<T> {
        let previous = self.undo_stack.pop()?;
        self.redo_stack.push(current);
        Some(previous)
    }

    /// Pop the most recent redo snapshot, saving `current` onto the undo stack.
    pub(crate) fn redo(&mut self, current: T) -> Option<T> {
        let next = self.redo_stack.pop()?;
        self.undo_stack.push(current);
        Some(next)
    }

    #[must_use]
    pub(crate) fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    #[must_use]
    pub(crate) fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    pub(crate) fn clear(&mut self) {
        self.undo_stack.clear();
        self.redo_stack.clear();
    }
}

/// Live visual overlay primitives painted on top of the device stage while
/// Layout Studio is active.
#[derive(Debug, Clone, Default)]
pub(crate) struct StudioOverlayState {
    pub(crate) show_grid: bool,
    pub(crate) guide_x: Option<f32>,
    pub(crate) guide_y: Option<f32>,
    /// Live rubber-band leader polyline in canvas-local coordinates (for DrawLine drag).
    pub(crate) rubber_band: Option<Vec<(f32, f32)>>,
}

/// Paint the optional reference grid, active magnetic smart-guide hairlines,
/// and live rubber-band leader preview inside `canvas_bounds`.
pub(crate) fn paint_studio_overlays(
    canvas_bounds: Bounds<Pixels>,
    image_origin_local: Point<Pixels>,
    img_w: f32,
    img_h: f32,
    overlay: &StudioOverlayState,
    pal: Palette,
    window: &mut Window,
) {
    let img_screen = canvas_bounds.origin + image_origin_local;

    if overlay.show_grid && img_w > 8.0 && img_h > 8.0 {
        let grid_color = if pal.is_high_contrast {
            pal.text_muted
        } else {
            pal.text_muted.opacity(0.28)
        };
        for step in 1_u8..20_u8 {
            let frac = f32::from(step) * 0.05;
            let x = img_screen.x + px(frac * img_w);
            let mut v_line = PathBuilder::stroke(px(1.0));
            v_line.move_to(point(x, img_screen.y));
            v_line.line_to(point(x, img_screen.y + px(img_h)));
            if let Ok(path) = v_line.build() {
                window.paint_path(path, grid_color);
            }

            let y = img_screen.y + px(frac * img_h);
            let mut h_line = PathBuilder::stroke(px(1.0));
            h_line.move_to(point(img_screen.x, y));
            h_line.line_to(point(img_screen.x + px(img_w), y));
            if let Ok(path) = h_line.build() {
                window.paint_path(path, grid_color);
            }
        }
    }

    let guide_color = if pal.is_high_contrast {
        pal.accent
    } else {
        pal.accent.opacity(0.88)
    };
    if let Some(gx) = overlay.guide_x {
        let x = img_screen.x + px(gx * img_w);
        let mut line = PathBuilder::stroke(px(1.0));
        line.move_to(point(x, img_screen.y));
        line.line_to(point(x, img_screen.y + px(img_h)));
        if let Ok(path) = line.build() {
            window.paint_path(path, guide_color);
        }
    }
    if let Some(gy) = overlay.guide_y {
        let y = img_screen.y + px(gy * img_h);
        let mut line = PathBuilder::stroke(px(1.0));
        line.move_to(point(img_screen.x, y));
        line.line_to(point(img_screen.x + px(img_w), y));
        if let Ok(path) = line.build() {
            window.paint_path(path, guide_color);
        }
    }

    if let Some(points) = overlay.rubber_band.as_deref()
        && points.len() >= 2
    {
        let mut path = PathBuilder::stroke(px(2.0));
        for (i, &(x, y)) in points.iter().enumerate() {
            let pt = canvas_bounds.origin + point(px(x), px(y));
            if i == 0 {
                path.move_to(pt);
            } else {
                path.line_to(pt);
            }
        }
        if let Ok(built) = path.build() {
            window.paint_path(built, pal.accent);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smart_guides_snap_anchors_within_4px_and_shift_bypasses() {
        let peers = [(0.50, 0.25), (0.72, 0.40)];
        let cfg = StudioSnapConfig {
            smart_guides: true,
            show_grid: false,
        };
        // 3 px away horizontally on a 400 px render -> snaps to 0.50.
        let snapped = snap_anchor_point(0.507, 0.256, &peers, 400.0, 400.0, cfg, false);
        assert!((snapped.x_frac - 0.50).abs() < 1e-5);
        assert!((snapped.y_frac - 0.25).abs() < 1e-5);
        assert_eq!(snapped.guide_x, Some(0.50));
        assert_eq!(snapped.guide_y, Some(0.25));

        // Holding Shift bypasses snapping cleanly.
        let free = snap_anchor_point(0.507, 0.256, &peers, 400.0, 400.0, cfg, true);
        assert!((free.x_frac - 0.507).abs() < 1e-5);
        assert!(free.guide_x.is_none());
        assert!(free.guide_y.is_none());
    }

    #[test]
    fn grid_snap_rounds_to_half_percent_increments() {
        let cfg = StudioSnapConfig {
            smart_guides: false,
            show_grid: true,
        };
        let snapped = snap_anchor_point(0.513, 0.207, &[], 400.0, 400.0, cfg, false);
        assert!((snapped.x_frac - 0.515).abs() < 1e-5);
        assert!((snapped.y_frac - 0.205).abs() < 1e-5);
    }

    #[test]
    fn equal_spacing_rail_snap_hits_midpoint_and_step_extension() {
        let cfg = StudioSnapConfig {
            smart_guides: true,
            show_grid: false,
        };
        let (mid, guide) = snap_rail_offset(148.5, &[100.0, 200.0], cfg, false);
        assert!((mid - 150.0).abs() < 1e-4);
        assert_eq!(guide, Some(150.0));

        let (ext, ext_guide) = snap_rail_offset(302.0, &[100.0, 200.0], cfg, false);
        assert!((ext - 300.0).abs() < 1e-4);
        assert_eq!(ext_guide, Some(300.0));
    }

    #[test]
    fn undo_redo_history_tracks_snapshots_and_clears_redo_on_new_edit() {
        let mut hist = StudioHistory::default();
        assert!(!hist.can_undo());
        hist.push(1);
        hist.push(2);
        assert_eq!(hist.undo(3), Some(2));
        assert_eq!(hist.redo(2), Some(3));
        assert_eq!(hist.undo(3), Some(2));
        hist.push(2);
        assert!(!hist.can_redo());
    }
}
