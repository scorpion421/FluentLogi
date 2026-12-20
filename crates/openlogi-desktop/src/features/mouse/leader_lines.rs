//! Canvas-painted leader lines from each hotspot to its side-label anchor.
//!
//! Each polyline is hotspot-centre → 45° run to the card's height → straight
//! into the card, like a routed trace. A card level with its control gets a
//! single straight line. The control being interacted with gets a blue,
//! thicker line; the other controls keep muted lines so their mapping remains
//! visible.

use gpui::{Bounds, PathBuilder, Pixels, Point, Window, hsla, point, px, rgb};

use super::hotspots::{Hotspot, MouseControlId};
use crate::ui::theme::ACCENT_BLUE;

/// How far past the silhouette a leader's 45° run may reach. Kept small
/// enough to fit inside the gap between mouse and card so the run never ends
/// inside the card; a run that would reach further steepens instead.
pub(crate) const STUB: f32 = 10.;

/// Which side of the mouse a label sits on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
}

#[derive(Clone, Copy, Debug)]
pub struct Label {
    pub(crate) id: MouseControlId,
    pub side: Side,
    /// Y of the label anchor, in mouse-canvas coords (i.e. relative to the
    /// canvas's top-left, not the mouse silhouette's top-left).
    pub y: f32,
    /// Optional user-defined elbow turn position as a fraction of `mouse_w`
    /// from the Layout Studio (`None` = automatic 45-degree routing).
    pub elbow_x_frac: Option<f32>,
}

/// Geometry the view supplies once per render. `mouse_origin` is the
/// silhouette's top-left in *canvas-local* coords; `card_edge_inset` is
/// how far the card's inner edge sits from the mouse silhouette's
/// matching side (symmetric across left / right since the gutter is the
/// same width on either side). Bundled into a struct so [`paint`] and
/// [`paint_one`] don't trip clippy's argument-count limit.
#[derive(Debug, Clone, Copy)]
pub struct Geometry {
    pub mouse_origin: Point<Pixels>,
    pub mouse_w: f32,
    pub card_edge_inset: f32,
}

/// Paint every leader line. Hotspot coords are mouse-local; label `y`
/// is canvas-local. Everything is converted to window-absolute before
/// being handed to `PathBuilder` - `paint_path` expects absolute coords
/// and there is no implicit canvas-to-window transform.
pub fn paint(
    canvas_bounds: Bounds<Pixels>,
    geometry: Geometry,
    hotspots: &[Hotspot],
    labels: &[Label],
    highlighted: Option<MouseControlId>,
    window: &mut Window,
) {
    for label in labels {
        let Some(hotspot) = hotspots.iter().find(|h| h.id == label.id) else {
            continue;
        };
        paint_one(
            canvas_bounds.origin,
            geometry,
            *hotspot,
            *label,
            highlighted == Some(label.id),
            window,
        );
    }
}

fn paint_one(
    canvas_screen_origin: Point<Pixels>,
    geometry: Geometry,
    hotspot: Hotspot,
    label: Label,
    highlight: bool,
    window: &mut Window,
) {
    let Geometry {
        mouse_origin: mouse_origin_local,
        mouse_w,
        card_edge_inset,
    } = geometry;
    // Mouse silhouette's top-left in window-absolute coords. Every other
    // coordinate is derived from this so we don't accidentally mix
    // coordinate systems again.
    let mouse_screen = canvas_screen_origin + mouse_origin_local;

    let points = route_with_elbow(
        hotspot.center(),
        label.side,
        label.y,
        mouse_w,
        card_edge_inset,
        label.elbow_x_frac,
    );
    let width = if highlight { px(2.) } else { px(1.) };
    let mut path = PathBuilder::stroke(width);
    for (i, &(x, y)) in points.iter().enumerate() {
        let corner = mouse_screen + point(px(x), px(y));
        if i == 0 {
            path.move_to(corner);
        } else {
            path.line_to(corner);
        }
    }

    if let Ok(built) = path.build() {
        if highlight {
            window.paint_path(built, rgb(ACCENT_BLUE));
        } else {
            // Muted gray - readable against the dark background without
            // competing with the highlighted line.
            window.paint_path(built, hsla(0., 0., 0.55, 0.35));
        }
    }
}

/// A leader's corners in mouse-local coordinates: from the hotspot centre a
/// 45° run to the card's height `label_y`, then straight to the card's
/// mouse-facing edge, `card_edge_inset` outside the silhouette. The run ends
/// at most [`STUB`] past the silhouette; further out it steepens instead.
pub fn route(
    (hx, hy): (f32, f32),
    side: Side,
    label_y: f32,
    mouse_w: f32,
    card_edge_inset: f32,
) -> Vec<(f32, f32)> {
    route_with_elbow((hx, hy), side, label_y, mouse_w, card_edge_inset, None)
}

/// Like [`route`], optionally overriding the leader elbow's horizontal turn
/// position (`elbow_x_frac * mouse_w`) when customized in the Layout Studio.
/// Custom elbows preserve a minimum angled chamfer from the hotspot and a
/// horizontal entry stub into the card so leaders never collapse into 90-degree
/// vertical walls or double back across the card side.
pub fn route_with_elbow(
    (hx, hy): (f32, f32),
    side: Side,
    label_y: f32,
    mouse_w: f32,
    card_edge_inset: f32,
    elbow_x_frac: Option<f32>,
) -> Vec<(f32, f32)> {
    let anchor_x = match side {
        Side::Left => -card_edge_inset,
        Side::Right => mouse_w + card_edge_inset,
    };
    let rise = (label_y - hy).abs();
    if rise < 0.5 {
        return vec![(hx, hy), (anchor_x, label_y)];
    }
    let turn_x = if let Some(frac) = elbow_x_frac {
        let min_stub = 6.0_f32.min(card_edge_inset * 0.5);
        let min_dx = (rise * 0.25).clamp(6.0, 28.0);
        let raw = frac * mouse_w;
        match side {
            Side::Left => {
                let lo = -card_edge_inset + min_stub;
                let hi = (hx - min_dx).max(lo);
                raw.clamp(lo, hi)
            }
            Side::Right => {
                let hi = mouse_w + card_edge_inset - min_stub;
                let lo = (hx + min_dx).min(hi);
                raw.clamp(lo, hi)
            }
        }
    } else {
        match side {
            Side::Left => (hx - rise).max((-STUB).min(hx)),
            Side::Right => (hx + rise).min((mouse_w + STUB).max(hx)),
        }
    };
    vec![(hx, hy), (turn_x, label_y), (anchor_x, label_y)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_level_card_gets_one_straight_leader() {
        assert_eq!(
            route((120., 80.), Side::Left, 80., 300., 24.),
            [(120., 80.), (-24., 80.)]
        );
    }

    #[test]
    fn a_raised_card_gets_a_45_degree_run_then_a_straight_leader() {
        assert_eq!(
            route((120., 80.), Side::Right, 40., 300., 24.),
            [(120., 80.), (160., 40.), (324., 40.)]
        );
    }

    #[test]
    fn a_run_that_would_leave_the_gutter_steepens() {
        assert_eq!(
            route((20., 200.), Side::Left, 100., 300., 24.),
            [(20., 200.), (-STUB, 100.), (-24., 100.)]
        );
    }

    #[test]
    fn custom_elbow_never_collapses_into_vertical_wall_or_backwards_hook() {
        // Reproduces Gesture Button at (8.0%, 61.1%) on a 220 px mouse with an
        // elbow saved at 8.0% (`turn_x == hx`), which previously drew a 90-degree
        // vertical wall straight down and sliced across Back's leader.
        let left_pts = route_with_elbow((17.6, 250.5), Side::Left, 380.0, 220.0, 24.0, Some(0.08));
        assert_eq!(left_pts.len(), 3);
        assert!(
            left_pts[1].0 <= 17.6 - 20.0 && left_pts[1].0 >= -18.0,
            "left custom elbow must maintain an angled chamfer and card stub: {left_pts:?}"
        );

        let right_pts =
            route_with_elbow((190.0, 80.0), Side::Right, 180.0, 220.0, 24.0, Some(0.50));
        assert_eq!(right_pts.len(), 3);
        assert!(
            right_pts[1].0 >= 190.0 + 20.0 && right_pts[1].0 <= 238.0,
            "right custom elbow must never fold backwards left of the hotspot: {right_pts:?}"
        );
    }
}
