//! Where the Keys tab puts each key's callout card and how its leader runs.
//!
//! Every card sits where its key is: a top-row key's card directly above it,
//! a key down the board's right or left edge gets its card beside it. Band
//! cards alternate between two lanes so each can be about two key pitches
//! wide; a leader from the upper lane drops through the gap between two lower
//! cards. Where keys of two rows sit almost on top of each other - a G-series
//! keyboard's M keys over F1-F4 - the lanes follow the rows instead, so each
//! row's cards read as a group. Cards that would overlap are pushed apart as
//! little as possible without changing their order (see
//! [`spread_at_offsets`]), so no two leaders cross.

use super::{CALLOUT_BAND_H, KEY_CALLOUT_H, KEY_CALLOUT_TOP_LOWER, KEY_CALLOUT_TOP_UPPER};
use crate::services::custom_hardware::CustomKeyBand;
use crate::ui::callouts::{spread_at_offsets, spread_in_order};

/// Narrowest a band card gets on a standard or wide row.
const KEY_CALLOUT_MIN_W: f32 = 44.;
/// Absolute compact floor when a narrow window squeezes many top-row badges
/// onto a compact keyboard render so badges shrink instead of overflowing.
const KEY_CALLOUT_COMPACT_MIN_W: f32 = 24.;
/// Widest a band card gets on a roomy row: a card holds one icon or short key legend.
const KEY_CALLOUT_MAX_W: f32 = 48.;
/// Free space on each side of a leader that drops between two lower cards.
const LEADER_CLEARANCE: f32 = 7.;
/// How far below the lower lane a leader may start its 45° run toward a key
/// it does not sit straight above.
const RUN_GAP: f32 = 6.;
/// Width of a card beside the board, the same as a band card on a roomy row.
const SIDE_CARD_W: f32 = KEY_CALLOUT_MAX_W;
/// Space between the board render and a card beside it.
const SIDE_GAP: f32 = 24.;
/// Width a band of cards beside the board adds to the pane.
const SIDE_BAND_W: f32 = SIDE_GAP + SIDE_CARD_W;
/// Space between two cards stacked beside the board.
const SIDE_CARD_GAP: f32 = 8.;
/// Straight end a leader keeps before it meets a card beside the board.
const SIDE_STUB: f32 = 8.;
/// Markers within this fraction of the image height of the highest marker
/// form the top row.
const ROW_BAND: f32 = 0.06;
/// Below the top row, a key this close to an image edge (as a fraction of the
/// width) gets its card beside the board instead of above it.
const SIDE_COLUMN: f32 = 0.25;
/// Maximum horizontal distance between adjacent markers in the same row band
/// to treat them as part of one contiguous horizontal key cluster.
const ROW_CHAIN_GAP: f32 = 0.20;
/// Keys in the lower portion of the keyboard route to the bottom callout band
/// unless they belong to a dedicated vertical side column.
const BOTTOM_SPLIT_Y: f32 = 0.60;
/// Keys on the far-right navigation column of compact 75% boards stay pinned to
/// the right side column regardless of nearby lower-row keys.
const FAR_RIGHT_EDGE: f32 = 0.92;

/// One card's box in pane coordinates. Its height is [`KEY_CALLOUT_H`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct CardRect {
    pub(super) left: f32,
    pub(super) top: f32,
    pub(super) width: f32,
}

/// The cards and leaders for one render size, by key index.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct CalloutLayout {
    pub(super) cards: Vec<CardRect>,
    /// Each leader's corners from the card to the key, in pane coordinates.
    pub(super) leaders: Vec<Vec<(f32, f32)>>,
    /// Where the board render starts inside the pane.
    pub(super) image_left: f32,
    /// The pane's width: the render plus any band of cards beside it.
    pub(super) pane_w: f32,
    /// The pane's height: the top callout band, the render, plus the bottom
    /// callout band when any lower-row keys route below the board.
    pub(super) pane_h: f32,
}

/// Where a key's card goes: in the band above or below the board, or in a
/// column beside its left or right edge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Band {
    Top,
    Bottom,
    Beside(Column),
}

/// Which edge of the board a column of cards sits beside.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Column {
    Left,
    Right,
}

/// Optional per-marker overrides applied by the Keyboard Layout Studio.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct CalloutMarkerOverride {
    pub(super) band: Option<CustomKeyBand>,
    pub(super) card_offset_frac: Option<f32>,
    pub(super) elbow_frac: Option<f32>,
}

/// Lay out a card and a leader for each key marker (fractions of the
/// `img_w` x `img_h` render) in the perimeter bands around the board.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "convenience wrapper used by unit tests; render uses callout_layout_with_overrides"
    )
)]
pub(super) fn callout_layout(markers: &[(f32, f32)], img_w: f32, img_h: f32) -> CalloutLayout {
    callout_layout_with_overrides(markers, &[], img_w, img_h)
}

/// Like [`callout_layout`], honoring optional Layout Studio band assignments,
/// manual rail card offsets, and leader-line elbow bends while keeping every
/// unpinned card spaced automatically with zero crossings.
pub(super) fn callout_layout_with_overrides(
    markers: &[(f32, f32)],
    overrides: &[CalloutMarkerOverride],
    img_w: f32,
    img_h: f32,
) -> CalloutLayout {
    let bands = bands_with_overrides(markers, overrides);
    let image_left = if bands.contains(&Band::Beside(Column::Left)) {
        SIDE_BAND_W
    } else {
        0.
    };
    let pane_w = img_w + side_bands_width_with_overrides(markers, overrides);
    let pane_h = CALLOUT_BAND_H
        + img_h
        + if bands.contains(&Band::Bottom) {
            CALLOUT_BAND_H
        } else {
            0.
        };
    // Each key's marker in pane coordinates.
    let keys: Vec<(f32, f32)> = markers
        .iter()
        .map(|&(x, y)| (image_left + x * img_w, CALLOUT_BAND_H + y * img_h))
        .collect();
    let mut layout = CalloutLayout {
        cards: vec![
            CardRect {
                left: 0.,
                top: 0.,
                width: 0.,
            };
            markers.len()
        ],
        leaders: vec![Vec::new(); markers.len()],
        image_left,
        pane_w,
        pane_h,
    };
    let in_band =
        |band: Band| -> Vec<usize> { (0..markers.len()).filter(|&i| bands[i] == band).collect() };
    place_band_cards(
        &mut layout,
        in_band(Band::Top),
        &keys,
        overrides,
        img_w,
        img_h,
        false,
    );
    place_band_cards(
        &mut layout,
        in_band(Band::Bottom),
        &keys,
        overrides,
        img_w,
        img_h,
        true,
    );
    for column in [Column::Right, Column::Left] {
        let beside = in_band(Band::Beside(column));
        place_side_cards(&mut layout, beside, &keys, overrides, column, img_w, img_h);
    }
    layout
}

/// How much wider than the render the pane gets for the cards beside the
/// board: one band per side that has a key down its edge.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "convenience wrapper used by unit tests; render uses side_bands_width_with_overrides"
    )
)]
pub(super) fn side_bands_width(markers: &[(f32, f32)]) -> f32 {
    side_bands_width_with_overrides(markers, &[])
}

pub(super) fn side_bands_width_with_overrides(
    markers: &[(f32, f32)],
    overrides: &[CalloutMarkerOverride],
) -> f32 {
    let bands = bands_with_overrides(markers, overrides);
    [Column::Left, Column::Right]
        .into_iter()
        .filter(|&column| bands.contains(&Band::Beside(column)))
        .map(|_| SIDE_BAND_W)
        .sum()
}

/// Extra vertical height reserved below the keyboard render when any keys route
/// into the bottom callout band.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "convenience wrapper used by unit tests; render uses bottom_band_height_with_overrides"
    )
)]
pub(super) fn bottom_band_height(markers: &[(f32, f32)]) -> f32 {
    bottom_band_height_with_overrides(markers, &[])
}

pub(super) fn bottom_band_height_with_overrides(
    markers: &[(f32, f32)],
    overrides: &[CalloutMarkerOverride],
) -> f32 {
    if bands_with_overrides(markers, overrides).contains(&Band::Bottom) {
        CALLOUT_BAND_H
    } else {
        0.
    }
}

fn bands_with_overrides(markers: &[(f32, f32)], overrides: &[CalloutMarkerOverride]) -> Vec<Band> {
    let mut resolved = bands(markers);
    for (idx, band) in resolved.iter_mut().enumerate() {
        if let Some(ov_band) = overrides.get(idx).and_then(|ov| ov.band) {
            *band = match ov_band {
                CustomKeyBand::Top => Band::Top,
                CustomKeyBand::Bottom => Band::Bottom,
                CustomKeyBand::Left => Band::Beside(Column::Left),
                CustomKeyBand::Right => Band::Beside(Column::Right),
            };
        }
    }
    resolved
}

/// Classify each marker into one of the four perimeter bands around the board:
/// top row and upper middle rows above the board, lower horizontal rows and
/// lower-middle keys below the board, and isolated left/right edge columns
/// beside the board.
fn bands(markers: &[(f32, f32)]) -> Vec<Band> {
    if markers.is_empty() {
        return Vec::new();
    }
    let top_row = markers
        .iter()
        .map(|&(_, y)| y)
        .fold(f32::INFINITY, f32::min);
    let has_far_right_col = markers
        .iter()
        .any(|&(x, y)| y - top_row >= ROW_BAND && x >= FAR_RIGHT_EDGE);
    let cluster_for = |idx: usize| -> Vec<usize> {
        let y0 = markers[idx].1;
        let mut row_idxs: Vec<usize> = markers
            .iter()
            .enumerate()
            .filter(|&(_, &(ox, oy))| {
                (oy - y0).abs() < ROW_BAND && !(oy - top_row >= ROW_BAND && ox >= FAR_RIGHT_EDGE)
            })
            .map(|(i, _)| i)
            .collect();
        row_idxs.sort_by(|&a, &b| markers[a].0.total_cmp(&markers[b].0));
        let Some(pos) = row_idxs.iter().position(|&i| i == idx) else {
            return vec![idx];
        };
        let mut lo = pos;
        while lo > 0 && markers[row_idxs[lo]].0 - markers[row_idxs[lo - 1]].0 <= ROW_CHAIN_GAP {
            lo -= 1;
        }
        let mut hi = pos;
        while hi + 1 < row_idxs.len()
            && markers[row_idxs[hi + 1]].0 - markers[row_idxs[hi]].0 <= ROW_CHAIN_GAP
        {
            hi += 1;
        }
        row_idxs[lo..=hi].to_vec()
    };

    markers
        .iter()
        .enumerate()
        .map(|(idx, &(x, y))| {
            if y - top_row < ROW_BAND {
                return Band::Top;
            }
            if x >= FAR_RIGHT_EDGE {
                return Band::Beside(Column::Right);
            }
            let cluster = cluster_for(idx);
            let reaches_mid = cluster
                .iter()
                .any(|&j| markers[j].0 > SIDE_COLUMN && markers[j].0 < 1. - SIDE_COLUMN);
            let has_row_peer = cluster.len() >= 2;
            if y >= BOTTOM_SPLIT_Y {
                if !has_row_peer && x <= 0.12 {
                    Band::Beside(Column::Left)
                } else if !has_row_peer && !has_far_right_col && x >= 1. - SIDE_COLUMN {
                    Band::Beside(Column::Right)
                } else {
                    Band::Bottom
                }
            } else if reaches_mid {
                Band::Top
            } else if !has_far_right_col && x >= 1. - SIDE_COLUMN {
                Band::Beside(Column::Right)
            } else if x <= SIDE_COLUMN {
                Band::Beside(Column::Left)
            } else {
                Band::Top
            }
        })
        .collect()
}

/// Lay out a horizontal band above (`is_bottom = false`) or below
/// (`is_bottom = true`) the keyboard render. Cards stay clamped over the
/// keyboard width so they never overhang left/right side columns, and all
/// angled leader segments in the band share one minimum slope so adjacent
/// leaders never cross even at narrow window widths.
#[expect(
    clippy::too_many_lines,
    reason = "computes collision-free band lanes, pinned studio offsets, and leader elbows"
)]
fn place_band_cards(
    layout: &mut CalloutLayout,
    mut band: Vec<usize>,
    keys: &[(f32, f32)],
    overrides: &[CalloutMarkerOverride],
    img_w: f32,
    img_h: f32,
    is_bottom: bool,
) {
    if band.is_empty() {
        return;
    }
    band.sort_by(|&a, &b| keys[a].0.total_cmp(&keys[b].0));
    let xs: Vec<f32> = band.iter().map(|&i| keys[i].0).collect();
    let (width, clearance) = band_card_geometry(&xs, img_w);
    let apart = width / 2. + clearance;
    let ordered: Vec<(f32, f32)> = band.iter().map(|&i| keys[i]).collect();
    let lanes = band_lanes(&ordered, apart, ROW_BAND * img_h, is_bottom);
    let (lo, hi) = (
        layout.image_left + width / 2.,
        layout.image_left + img_w - width / 2.,
    );
    // Strictly alternating lanes - every single row - spread exactly as
    // they always have.
    let mut centres = if lanes.windows(2).all(|pair| pair[0] != pair[1]) {
        spread_in_order(&xs, apart, lo, hi)
    } else {
        let offsets: Vec<f32> = std::iter::once(0.)
            .chain(lanes.windows(2).scan(0., |offset, pair| {
                *offset += if pair[0] == pair[1] {
                    2. * apart
                } else {
                    apart
                };
                Some(*offset)
            }))
            .collect();
        spread_at_offsets(&xs, &offsets, lo, hi)
    };
    for (&i, cx) in band.iter().zip(centres.iter_mut()) {
        if let Some(frac) = overrides.get(i).and_then(|ov| ov.card_offset_frac) {
            *cx = (layout.image_left + frac.clamp(0.0, 1.0) * img_w).clamp(lo, hi);
        }
    }
    if is_bottom {
        let board_bottom = CALLOUT_BAND_H + img_h;
        let near_top = board_bottom + (CALLOUT_BAND_H - KEY_CALLOUT_TOP_LOWER - KEY_CALLOUT_H);
        let far_top = board_bottom + (CALLOUT_BAND_H - KEY_CALLOUT_TOP_UPPER - KEY_CALLOUT_H);
        let run_y = near_top - RUN_GAP;
        let tan_angle = band.iter().zip(&centres).fold(1.0_f32, |acc, (&i, &cx)| {
            let (kx, ky) = keys[i];
            acc.max((kx - cx).abs() / (run_y - ky).max(1.0))
        });
        for ((&i, cx), lane) in band.iter().zip(centres).zip(lanes) {
            let card_top = match lane {
                Lane::Lower => near_top,
                Lane::Upper => far_top,
            };
            layout.cards[i] = CardRect {
                left: cx - width / 2.,
                top: card_top,
                width,
            };
            let (kx, ky) = keys[i];
            let start = (cx, card_top);
            let offset = (kx - cx).abs();
            let elbow_override = overrides.get(i).and_then(|ov| ov.elbow_frac);
            layout.leaders[i] = if let Some(ef) = elbow_override {
                let bend_y = ky + ef.clamp(0.05, 0.95) * (card_top - ky);
                vec![start, (cx, bend_y), (kx, bend_y), (kx, ky)]
            } else if offset < 0.5 {
                vec![start, (kx, ky)]
            } else {
                let run_end = (run_y - offset / tan_angle).max(ky);
                let mut leader = vec![start, (cx, run_y), (kx, run_end)];
                if run_end - ky > 0.01 {
                    leader.push((kx, ky));
                }
                leader
            };
        }
    } else {
        let run_y = KEY_CALLOUT_TOP_LOWER + KEY_CALLOUT_H + RUN_GAP;
        let tan_angle = band.iter().zip(&centres).fold(1.0_f32, |acc, (&i, &cx)| {
            let (kx, ky) = keys[i];
            acc.max((kx - cx).abs() / (ky - run_y).max(1.0))
        });
        for ((&i, cx), lane) in band.iter().zip(centres).zip(lanes) {
            let card_top = match lane {
                Lane::Lower => KEY_CALLOUT_TOP_LOWER,
                Lane::Upper => KEY_CALLOUT_TOP_UPPER,
            };
            layout.cards[i] = CardRect {
                left: cx - width / 2.,
                top: card_top,
                width,
            };
            let (kx, ky) = keys[i];
            let start = (cx, card_top + KEY_CALLOUT_H);
            let offset = (kx - cx).abs();
            let elbow_override = overrides.get(i).and_then(|ov| ov.elbow_frac);
            layout.leaders[i] = if let Some(ef) = elbow_override {
                let bend_y = start.1 + ef.clamp(0.05, 0.95) * (ky - start.1);
                vec![start, (cx, bend_y), (kx, bend_y), (kx, ky)]
            } else if offset < 0.5 {
                vec![start, (kx, ky)]
            } else {
                let run_end = (run_y + offset / tan_angle).min(ky);
                let mut leader = vec![start, (cx, run_y), (kx, run_end)];
                if ky - run_end > 0.01 {
                    leader.push((kx, ky));
                }
                leader
            };
        }
    }
}

/// Which of the band's two lanes a card sits in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Lane {
    /// Nearer the board; leaders from the outer lane pass between its cards.
    Lower,
    /// Farther from the board (upper lane on Top, lower lane on Bottom).
    Upper,
}

/// The lane of each band card, for `keys` in x order. A key of one row that
/// another row's key nearly touches - closer than two cards in different
/// lanes may sit - takes the lane of its row (mirrored for the bottom band),
/// so neither row's cards interleave with the other's. Every other card takes
/// the lane its left neighbour does not.
fn band_lanes(keys: &[(f32, f32)], apart: f32, row_gap: f32, is_bottom: bool) -> Vec<Lane> {
    let row_lane = |&(x, y): &(f32, f32)| {
        let (mut above, mut below) = (false, false);
        for &(other_x, other_y) in keys {
            if (other_x - x).abs() < apart && (other_y - y).abs() >= row_gap {
                above |= other_y < y;
                below |= other_y > y;
            }
        }
        if is_bottom {
            match (below, above) {
                (false, true) => Some(Lane::Upper),
                (true, _) => Some(Lane::Lower),
                (false, false) => None,
            }
        } else {
            match (above, below) {
                (false, true) => Some(Lane::Upper),
                (true, _) => Some(Lane::Lower),
                (false, false) => None,
            }
        }
    };
    let fixed: Vec<Option<Lane>> = keys.iter().map(row_lane).collect();
    let mut lanes: Vec<Lane> = Vec::with_capacity(keys.len());
    for (i, lane) in fixed.iter().enumerate() {
        let neighbour = match i.checked_sub(1) {
            Some(left) => Some(lanes[left]),
            None => fixed.get(1).copied().flatten(),
        };
        lanes.push(lane.unwrap_or(match neighbour {
            Some(Lane::Lower) => Lane::Upper,
            Some(Lane::Upper) | None => Lane::Lower,
        }));
    }
    lanes
}

/// A column of cards beside the board's `column` edge, each level with its
/// key where there is room.
fn place_side_cards(
    layout: &mut CalloutLayout,
    mut beside: Vec<usize>,
    keys: &[(f32, f32)],
    overrides: &[CalloutMarkerOverride],
    column: Column,
    img_w: f32,
    img_h: f32,
) {
    // The cards' board-facing edge, and the direction from the board out to
    // them.
    let (edge, outward) = match column {
        Column::Right => (layout.image_left + img_w + SIDE_GAP, 1.),
        Column::Left => (layout.image_left - SIDE_GAP, -1.),
    };
    beside.sort_by(|&a, &b| keys[a].1.total_cmp(&keys[b].1));
    let ys: Vec<f32> = beside.iter().map(|&i| keys[i].1).collect();
    let lo_y = CALLOUT_BAND_H + KEY_CALLOUT_H / 2.;
    let hi_y = CALLOUT_BAND_H + img_h - KEY_CALLOUT_H / 2.;
    let mut centres = spread_in_order(&ys, KEY_CALLOUT_H + SIDE_CARD_GAP, lo_y, hi_y);
    for (&i, cy) in beside.iter().zip(centres.iter_mut()) {
        if let Some(frac) = overrides.get(i).and_then(|ov| ov.card_offset_frac) {
            *cy = (CALLOUT_BAND_H + frac.clamp(0.0, 1.0) * img_h).clamp(lo_y, hi_y);
        }
    }
    for (&i, cy) in beside.iter().zip(centres) {
        let (kx, ky) = keys[i];
        layout.cards[i] = CardRect {
            left: match column {
                Column::Right => edge,
                Column::Left => edge - SIDE_CARD_W,
            },
            top: cy - KEY_CALLOUT_H / 2.,
            width: SIDE_CARD_W,
        };
        let rise = (cy - ky).abs();
        let elbow_override = overrides.get(i).and_then(|ov| ov.elbow_frac);
        layout.leaders[i] = if let Some(ef) = elbow_override {
            let bend_x = edge + ef.clamp(0.05, 0.95) * (kx - edge);
            vec![(edge, cy), (bend_x, cy), (bend_x, ky), (kx, ky)]
        } else if rise < 0.5 {
            vec![(edge, cy), (kx, ky)]
        } else {
            let run_end = edge - outward * SIDE_STUB;
            let run_start = run_end - outward * rise;
            // A key too close to the card steepens the run rather than
            // starting it behind the key.
            let run_start = match column {
                Column::Right => run_start.max(kx),
                Column::Left => run_start.min(kx),
            };
            vec![(edge, cy), (run_end, cy), (run_start, ky), (kx, ky)]
        };
    }
}

/// Band cards span two key pitches less the room a leader needs between two
/// of them, keeping [`KEY_CALLOUT_MIN_W`]..=[`KEY_CALLOUT_MAX_W`] whenever the
/// render is wide enough and scaling down smoothly to [`KEY_CALLOUT_COMPACT_MIN_W`]
/// on compact window widths so badges never overflow `pane_w`.
#[expect(
    clippy::cast_precision_loss,
    reason = "a row holds at most a few dozen keys - well under f32 mantissa"
)]
fn band_card_geometry(xs: &[f32], pane_w: f32) -> (f32, f32) {
    let pitch = xs
        .windows(2)
        .map(|pair| pair[1] - pair[0])
        .fold(f32::INFINITY, f32::min);
    let gaps = xs.len().saturating_sub(1) as f32;
    // `gaps` neighbours `width / 2 + clearance` apart plus one full card.
    let fits = (pane_w - gaps * LEADER_CLEARANCE) / (gaps / 2. + 1.);
    let ideal = (2. * pitch - 2. * LEADER_CLEARANCE).clamp(KEY_CALLOUT_MIN_W, KEY_CALLOUT_MAX_W);
    if fits >= KEY_CALLOUT_MIN_W {
        (ideal.min(fits), LEADER_CLEARANCE)
    } else {
        (
            fits.clamp(KEY_CALLOUT_COMPACT_MIN_W, KEY_CALLOUT_MIN_W),
            LEADER_CLEARANCE,
        )
    }
}
