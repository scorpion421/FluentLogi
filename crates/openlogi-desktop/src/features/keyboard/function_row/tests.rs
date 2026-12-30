use super::callout_layout::{CalloutLayout, CardRect, callout_layout};
use super::key_points::{KeyPoint, key_slots, photo_key_shape};
use super::*;
use crate::ui::callouts::routes_cross;
use openlogi_assets::{Assignment, ImageEntry, Metadata, Origin, Point};
use openlogi_core::binding::{ButtonId, Cid, GridKey};
use openlogi_core::config::FunctionKey;
use openlogi_core::device::DeviceKind;
use openlogi_core::hid::{DeviceRoute, KeypadDescriptor};
use std::path::PathBuf;

mod gaming;
mod native_function;
/// The MX Creative Keypad, as its wired route names it.
fn mx_keypad() -> Option<&'static KeypadDescriptor> {
    DeviceRoute::Direct {
        vendor_id: 0x046d,
        product_id: 0xc354,
    }
    .keypad()
}

/// The F-row the fallback shows: Esc then F1-F19.
const FUNCTION_KEYS: [FunctionKey; 20] = FunctionKey::ALL;

fn key_points(asset: Option<&ResolvedAsset>) -> Vec<KeyPoint> {
    key_slots(asset, None)
        .into_iter()
        .map(|slot| slot.point)
        .collect()
}

#[test]
fn clicking_the_selected_key_closes_the_panel() {
    assert_eq!(next_selection_after_click(None, 3), Some(3));
    assert_eq!(next_selection_after_click(Some(3), 3), None);
    assert_eq!(next_selection_after_click(Some(3), 4), Some(4));
}

#[test]
fn picking_the_current_action_clears_the_binding() {
    assert_eq!(binding_after_pick(Some(&Action::Copy), Action::Copy), None);
}

#[test]
fn picking_an_action_sets_or_replaces_the_binding() {
    assert_eq!(binding_after_pick(None, Action::Copy), Some(Action::Copy));
    assert_eq!(
        binding_after_pick(Some(&Action::Paste), Action::Copy),
        Some(Action::Copy)
    );
}

#[test]
fn hover_or_selection_highlights_a_key() {
    assert!(key_is_highlighted(2, Some(2), None));
    assert!(key_is_highlighted(2, None, Some(2)));
    assert!(key_is_highlighted(2, Some(2), Some(7)));
    assert!(!key_is_highlighted(2, Some(1), Some(7)));
}

#[test]
fn function_row_covers_esc_through_f19() {
    let labels: Vec<&str> = FUNCTION_KEYS.iter().map(|key| key.label()).collect();

    assert_eq!(FUNCTION_KEYS.len(), 20);
    assert_eq!(labels.first(), Some(&"Esc"));
    assert_eq!(labels.last(), Some(&"F19"));
    assert!(labels.contains(&"F13"));
    assert!(labels.contains(&"F19"));
}

#[test]
fn fallback_key_positions_cover_the_full_top_row() {
    let positions = key_x_fractions(None);

    assert_eq!(positions.len(), 20);
    assert_eq!(positions.first().copied(), Some(EVEN_SPACING_START));
    assert_eq!(positions.last().copied(), Some(EVEN_SPACING_END));
    // Without markers the tab falls back to the OS-hook F-row.
    let slots = key_slots(None, None);
    assert!(matches!(slots[0].target, KeyTarget::FunctionKey(ref t) if t.to_string() == "esc"));
    assert_eq!(slots[1].legend, "F1");
}

/// A keypad has no F-row to bind - that row belongs to keyboards, and a
/// chip of it would write a global binding for a key that exists on neither
/// the device nor the plane. What a markerless keypad shows is what it has:
/// its nine grid keys, then the paging controls OpenLogi catalogued.
#[test]
fn a_keypad_without_markers_gets_keycaps_not_the_global_f_row() {
    let _locale = crate::services::i18n::LOCALE_LOCK.lock().unwrap();
    rust_i18n::set_locale("en");
    let slots = key_slots(None, mx_keypad());

    assert_eq!(slots.len(), 11, "nine grid keys and two paging keys");
    assert!(
        !slots
            .iter()
            .any(|slot| matches!(slot.target, KeyTarget::FunctionKey(_))),
        "no keypad key binds to the global keyboard plane"
    );
    assert_eq!(slots[0].target, KeyTarget::grid(GridKey::TopLeft));
    assert_eq!(slots[0].legend, "Grid Key (Top Left)");
    assert_eq!(slots[4].target, KeyTarget::grid(GridKey::Middle));
    assert_eq!(slots[4].legend, "Grid Key (Middle)");
    assert_eq!(
        slots[9].target,
        KeyTarget::Control(ButtonId::control(0x01a1)),
        "the paging row follows the grid, in left-to-right order"
    );
    assert_eq!(slots[9].legend, "Left Paging Button");
    assert_eq!(
        slots[10].target,
        KeyTarget::Control(ButtonId::control(0x01a2))
    );
}

/// Where the keycaps sit comes from the device model: the grid fills three
/// rows in the same row-major order the firmware reports, and the paging row
/// lies under the first two columns as it does on the chassis.
#[test]
fn keypad_keycaps_follow_the_device_layout() {
    let slots = key_slots(None, mx_keypad());

    for row in 0..3 {
        let y = slots[row * 3].point.y_frac;
        for col in 0..3 {
            let slot = &slots[row * 3 + col];
            assert_approx_eq(slot.point.y_frac, y);
            if col > 0 {
                let left = &slots[row * 3 + col - 1];
                assert!(left.point.x_frac < slot.point.x_frac, "left to right");
            }
        }
        if row > 0 {
            assert!(slots[row * 3].point.y_frac > slots[row * 3 - 3].point.y_frac);
        }
    }
    // Paging: below the grid, lined up under columns one and two.
    assert!(slots[9].point.y_frac > slots[6].point.y_frac);
    assert_approx_eq(slots[9].point.x_frac, slots[6].point.x_frac);
    assert_approx_eq(slots[10].point.x_frac, slots[7].point.x_frac);
}

/// A keypad depot that marks only its paging keys has not answered what the
/// tab asks: the photo path would show two bubbles and hide the nine grid
/// keys it exists to bind. The device-model keycap map - every key, always -
/// stays until the grid is marked too.
#[test]
fn paging_markers_alone_leave_the_keypad_on_the_keycap_map() {
    let _locale = crate::services::i18n::LOCALE_LOCK.lock().unwrap();
    rust_i18n::set_locale("en");
    let asset = asset_with_controls(&[(0x01a1, 25.20, 82.04), (0x01a2, 49.91, 82.04)]);

    let marked = key_slots(Some(&asset), mx_keypad());

    assert_eq!(marked, key_slots(None, mx_keypad()));
}

/// Logi's own keypad depot marks no key, so the stock render carries the
/// centres OpenLogi measured off it: every key the schematic shows, in the
/// same order and binding the same targets, but on the photo - and on the
/// keys the OpenLogi-authored markers name, two independent measurements of
/// one render.
#[test]
fn the_stock_keypad_render_puts_every_key_on_the_photo() {
    let _locale = crate::services::i18n::LOCALE_LOCK.lock().unwrap();
    rust_i18n::set_locale("en");

    let KeySurface::Photo(stock) =
        key_surface(Some(&stock_keypad_asset((935, 1105))), mx_keypad(), None)
    else {
        panic!("the stock render maps the keys onto the photo");
    };

    let schematic = key_slots(None, mx_keypad());
    assert_eq!(
        stock.iter().map(|slot| &slot.target).collect::<Vec<_>>(),
        schematic
            .iter()
            .map(|slot| &slot.target)
            .collect::<Vec<_>>(),
    );
    let marked = key_slots(Some(&keypad_marker_asset()), mx_keypad());
    // The draft's right paging marker sits ~6 px left of that key's centre,
    // so the cross-check stops at the left paging key.
    for (stock, marked) in stock.iter().zip(&marked).take(10) {
        assert!(
            (stock.point.x_frac - marked.point.x_frac).abs() < 0.005
                && (stock.point.y_frac - marked.point.y_frac).abs() < 0.005,
            "{} sits off its authored marker",
            stock.legend
        );
    }
}

/// A re-staged render is not the one the keys were measured on: rather than
/// land the keys off the physical ones, the keypad keeps its schematic.
#[test]
fn a_restaged_keypad_render_falls_back_to_the_keycap_map() {
    let _locale = crate::services::i18n::LOCALE_LOCK.lock().unwrap();
    rust_i18n::set_locale("en");

    let surface = key_surface(Some(&stock_keypad_asset((1057, 1227))), mx_keypad(), None);

    assert!(matches!(surface, KeySurface::Keypad(_)));
}

/// The OpenLogi-authored c354 depot marks every key on the front render:
/// the nine grid keys by `_g<index>` (wire order, row-major) and the two
/// paging controls by their CIDs. Those caps go onto the render - positions
/// as authored, since keypad markers need no Logitech canvas correction -
/// in physical reading order.
#[test]
fn grid_markers_put_the_keypad_caps_on_the_photo() {
    let _locale = crate::services::i18n::LOCALE_LOCK.lock().unwrap();
    rust_i18n::set_locale("en");

    let slots = key_slots(Some(&keypad_marker_asset()), mx_keypad());

    assert_eq!(
        slots.len(),
        11,
        "the whole device is marked, so no key falls back to the schematic"
    );
    assert!(
        !slots
            .iter()
            .any(|slot| matches!(slot.target, KeyTarget::FunctionKey(_))),
        "a keypad binds its own keys, never the global F-row"
    );
    assert_eq!(slots[0].target, KeyTarget::grid(GridKey::TopLeft));
    assert_eq!(slots[0].legend, "Grid Key (Top Left)");
    assert_approx_eq(slots[0].point.x_frac, 24.92 / 100.);
    assert_approx_eq(slots[0].point.y_frac, 20.77 / 100.);
    assert_eq!(slots[4].target, KeyTarget::grid(GridKey::Middle));
    assert_eq!(slots[8].target, KeyTarget::grid(GridKey::BottomRight));
    assert_eq!(
        slots[9].target,
        KeyTarget::Control(ButtonId::control(0x01a1)),
        "the paging keys join as the controls they are, under the grid"
    );
    assert_eq!(slots[9].legend, "Left Paging Button");
    assert_eq!(
        slots[10].target,
        KeyTarget::Control(ButtonId::control(0x01a2))
    );
    assert!(
        slots[9].point.y_frac > slots[6].point.y_frac,
        "the paging row sits below the grid rows, in left-to-right order"
    );
}

/// The photo keys must keep the render's gaps: at the authored positions
/// and the render they were measured on, no two keys may overlap.
#[test]
fn photo_keys_keep_the_render_gaps_between_them() {
    let _locale = crate::services::i18n::LOCALE_LOCK.lock().unwrap();
    rust_i18n::set_locale("en");
    let render = (935., 1105.);
    let slots = key_slots(Some(&keypad_marker_asset()), mx_keypad());

    for (a, b) in slots.iter().zip(&slots[1..]) {
        let (one, two) = (
            photo_key_shape(&a.target, render.0),
            photo_key_shape(&b.target, render.0),
        );
        let (w1, h1, w2, h2) = (one.w, one.h, two.w, two.h);
        let dx = (b.point.x_frac - a.point.x_frac).abs() * render.0;
        let dy = (b.point.y_frac - a.point.y_frac).abs() * render.1;
        assert!(
            2. * dx >= w1 + w2 || 2. * dy >= h1 + h2,
            "caps for {} and {} overlap",
            a.legend,
            b.legend
        );
    }
}

/// A Logi depot with control markers shows the keyboard's own controls -
/// one per marked control, named by the catalog, in physical reading order -
/// and never the OS-hook F-row. This is the MX Keys Mini: Easy-Switch takes
/// F1-F3, so the first marked key is F4's backlight control (#711).
#[test]
fn control_markers_become_control_slots_in_reading_order() {
    let _locale = crate::services::i18n::LOCALE_LOCK.lock().unwrap();
    rust_i18n::set_locale("en");
    let asset = asset_with_controls(&[
        (0x00e2, 27.9, 13.8),
        (0x00e3, 34.3, 13.8),
        (0x0103, 40.75, 13.8),
        (0x0108, 47.1, 13.8),
        (0x010a, 53.5, 13.8),
        (0x011c, 59.9, 13.8),
        (0x00e5, 66.3, 13.8),
        (0x00e7, 72.7, 13.8),
        (0x00e8, 79.1, 13.8),
        (0x00e9, 85.5, 13.8),
    ]);

    let slots = key_slots(Some(&asset), None);

    assert_eq!(slots.len(), 10, "every marked control, no phantom F-keys");
    let targets: Vec<_> = slots.iter().map(|slot| slot.target.clone()).collect();
    assert_eq!(
        targets[0],
        KeyTarget::Control(ButtonId::control(0x00e2)),
        "the first marked key is the backlight control, not F1"
    );
    assert_eq!(targets[4], KeyTarget::Control(ButtonId::control(0x010a)));
    assert_eq!(slots[4].legend, "Screen Capture Key");
    assert_approx_eq(slots[4].point.x_frac, 0.535 + 0.02);
    assert_approx_eq(slots[4].point.y_frac, 0.138 + 0.023);
    assert!(
        slots
            .windows(2)
            .all(|pair| pair[0].point.x_frac < pair[1].point.x_frac),
        "one row stays in physical left-to-right order"
    );
}

/// Keys down the right edge (Home/End/PgUp/PgDn on an MX Mechanical Mini)
/// follow the top row, and a control OpenLogi has no catalog row for is
/// still a key, named by its number.
#[test]
fn control_slots_read_row_by_row_and_name_unknown_controls_by_number() {
    let _locale = crate::services::i18n::LOCALE_LOCK.lock().unwrap();
    rust_i18n::set_locale("en");
    let asset = asset_with_controls(&[
        (0x0118, 93.6, 25.3),
        (0x0119, 93.6, 39.7),
        (0x01f3, 93.6, 54.0),
        (0x011c, 56.7, 11.0),
        (0x00d4, 63.0, 11.0),
    ]);

    let slots = key_slots(Some(&asset), None);

    let legends: Vec<&str> = slots.iter().map(|slot| slot.legend.as_str()).collect();
    assert_eq!(
        legends,
        [
            "Mic Mute Key",
            "Search Key",
            "Home Key",
            "End Key",
            "Control 0x01f3",
        ]
    );
}

/// The same control marked twice at the same spot is one slot; Easy-Switch
/// host keys are not keys.
#[test]
fn control_slots_dedupe_repeats_and_skip_easy_switch() {
    let mut asset = asset_with_controls(&[(0x010a, 53.5, 13.8), (0x010a, 53.5, 13.8)]);
    asset.metadata.images.push(ImageEntry {
        key: "device_easyswitch_image".to_string(),
        origin: Origin {
            width: 1872,
            height: 728,
        },
        assignments: vec![control_assignment(0x00d1, 8.65, 13.8)],
    });

    let slots = key_slots(Some(&asset), None);

    assert_eq!(slots.len(), 1);
    assert_eq!(
        slots[0].target,
        KeyTarget::Control(ButtonId::control(0x010a))
    );
}

/// A control marked in both image groups is one slot wherever the copies
/// land after sorting, and the `device_keys_image` position wins even when
/// the `device_buttons_image` copy would sort first.
#[test]
fn control_slots_dedupe_across_image_groups_keeping_the_keys_image_position() {
    let mut asset = asset_with_controls(&[(0x010a, 53.5, 13.8), (0x0141, 30.0, 13.8)]);
    asset.metadata.images.push(ImageEntry {
        key: "device_buttons_image".to_string(),
        origin: Origin {
            width: 1872,
            height: 728,
        },
        // Earlier in reading order (further left) and on another row.
        assignments: vec![
            control_assignment(0x010a, 5.0, 13.8),
            control_assignment(0x010a, 53.5, 40.0),
        ],
    });

    let slots = key_slots(Some(&asset), None);

    let screen_capture: Vec<_> = slots
        .iter()
        .filter(|slot| slot.target == KeyTarget::Control(ButtonId::control(0x010a)))
        .collect();
    assert_eq!(slots.len(), 2);
    assert_eq!(screen_capture.len(), 1);
    assert_approx_eq(screen_capture[0].point.x_frac, 0.535 + 0.02);
    assert_approx_eq(screen_capture[0].point.y_frac, 0.138 + 0.023);
}

/// The G513 family's `metadata_full.json`: `device_image` markers in
/// absolute pixels of the authored canvas, which matches the cached
/// render. F1-F12 come from the markers; Esc is synthesized one chassis
/// offset left of F1.
#[test]
fn g513_pixel_markers_resolve_esc_plus_f1_to_f12() {
    let marker_xs = [
        285., 405., 525., 645., 840., 960., 1080., 1200., 1395., 1515., 1635., 1755.,
    ];
    let asset = legacy_asset(&marker_xs, 290., (2760, 1600), (2760, 1600));

    let points = key_points(Some(&asset));

    assert_eq!(points.len(), 13, "Esc + F1-F12, no phantom F13-F19");
    assert_approx_eq(points[1].x_frac, 285. / 2760.);
    assert_approx_eq(points[12].x_frac, 1755. / 2760.);
    // Esc: 1.55 key pitches (median gap 120px) left of F1.
    assert_approx_eq(points[0].x_frac, (285. - 1.55 * 120.) / 2760.);
    for point in &points {
        assert_approx_eq(point.y_frac, 290. / 1600.);
    }
    assert!(
        points
            .windows(2)
            .all(|pair| pair[0].x_frac < pair[1].x_frac),
        "points stay in physical left-to-right order"
    );
}

/// The same depot's `metadata.json` is authored against a *different*
/// render (the G512 banner). Its origin doesn't match the cached PNG, so
/// the markers must be rejected in favour of the even-spacing fallback
/// rather than misplacing every callout.
#[test]
fn pixel_markers_for_a_different_render_fall_back_to_even_spacing() {
    let marker_xs = [370., 525., 680., 835., 1090., 1250., 1400., 1555.];
    let asset = legacy_asset(&marker_xs, 300., (3598, 1315), (2760, 1600));

    let points = key_points(Some(&asset));

    assert_eq!(points.len(), FUNCTION_KEYS.len());
    assert_approx_eq(points[0].x_frac, EVEN_SPACING_START);
    assert_approx_eq(points[19].x_frac, EVEN_SPACING_END);
}

#[test]
fn render_size_follows_the_png_aspect_up_to_the_width_cap() {
    // MX Keys-class render (1872x728): width-bound at a roomy viewport.
    let mx = legacy_asset(&[], 0., (1872, 728), (1872, 728));
    let (w, h) = keyboard_render_size(Some(&mx), 900., KEYBOARD_W);
    assert_approx_eq(w, 700.);
    assert!((h - 700. * 728. / 1872.).abs() < 0.01);

    // G513 render (2760x1600) is far taller at the same width.
    let g513 = legacy_asset(&[], 0., (2760, 1600), (2760, 1600));
    let (w, h) = keyboard_render_size(Some(&g513), 900., KEYBOARD_W);
    assert_approx_eq(w, 700.);
    assert!((h - 700. * 1600. / 2760.).abs() < 0.01);

    // A short viewport shrinks the render instead of overflowing it.
    let (w, h) = keyboard_render_size(Some(&g513), 450., KEYBOARD_W);
    assert_approx_eq(h, KEYBOARD_MIN_IMG_H);
    assert!((w - KEYBOARD_MIN_IMG_H * 2760. / 1600.).abs() < 0.01);

    assert_eq!(
        keyboard_render_size(None, 900., KEYBOARD_W),
        FALLBACK_KEYBOARD_SIZE
    );
}

/// A card's box as `(left, top, right, bottom)`, grown by `margin`.
fn card_box(card: &CardRect, margin: f32) -> (f32, f32, f32, f32) {
    (
        card.left - margin,
        card.top - margin,
        card.left + card.width + margin,
        card.top + KEY_CALLOUT_H + margin,
    )
}

#[test]
fn the_board_scales_responsively_from_compact_stages_to_fullscreen() {
    let side = 72.;
    // Ultrawide / fullscreen stages scale the keyboard up to KEYBOARD_STAGE_MAX_W.
    assert_approx_eq(stage_keyboard_max_width(1800., 0.), KEYBOARD_STAGE_MAX_W);
    assert_approx_eq(stage_keyboard_max_width(1800., side), KEYBOARD_STAGE_MAX_W);
    // Standard desktop stage fits cleanly minus stage padding and any side callouts.
    assert_approx_eq(
        stage_keyboard_max_width(640., side),
        640. - STAGE_INNER_PAD - side,
    );
    // Ultra-narrow stages respect KEYBOARD_MIN_IMG_W.
    assert_approx_eq(stage_keyboard_max_width(220., side), KEYBOARD_MIN_IMG_W);

    let mx = legacy_asset(&[], 0., (1872, 728), (1872, 728));
    let (full_w, full_h) = stage_keyboard_render_size(Some(&mx), 1100., KEYBOARD_STAGE_MAX_W, 0.);
    assert_approx_eq(full_w, KEYBOARD_STAGE_MAX_W);
    assert!((full_h - KEYBOARD_STAGE_MAX_W * 728. / 1872.).abs() < 0.01);

    // With a bottom callout band active, fullscreen keeps full max width while
    // a compact-height stage shrinks cleanly to leave room for top + bottom bands.
    let (full_bot_w, _) =
        stage_keyboard_render_size(Some(&mx), 1100., KEYBOARD_STAGE_MAX_W, CALLOUT_BAND_H);
    assert_approx_eq(full_bot_w, KEYBOARD_STAGE_MAX_W);
    let (_, short_no_bot_h) = stage_keyboard_render_size(Some(&mx), 480., 1000., 0.);
    let (_, short_with_bot_h) = stage_keyboard_render_size(Some(&mx), 480., 1000., CALLOUT_BAND_H);
    assert!(short_with_bot_h < short_no_bot_h);
}

#[test]
fn compact_callout_layout_fits_nineteen_keys_on_narrow_board_without_overflow_or_crossing() {
    let markers: Vec<(f32, f32)> = (0..19u8)
        .map(|i| (0.04 + f32::from(i) * (0.92 / 18.), 0.14))
        .collect();
    let compact_w = 380.;
    let layout = callout_layout(&markers, compact_w, 148.);

    assert_eq!(layout.pane_w, compact_w);
    assert_clean_callouts(&layout);
    for card in &layout.cards {
        assert!(
            card.left >= -0.01 && card.left + card.width <= compact_w + 0.01,
            "compact card {card:?} overflowed {compact_w}"
        );
    }
}

#[test]
fn every_known_control_key_badge_uses_an_embedded_icon() {
    use gpui::AssetSource as _;
    use openlogi_core::binding::KNOWN_CONTROLS;
    use openlogi_ui::action_icons::ActionIcons;

    for control in KNOWN_CONTROLS {
        let target = KeyTarget::Control(ButtonId::Control(control.id));
        let icon = native_key_icon(&target);
        assert!(
            matches!(ActionIcons.load(icon), Ok(Some(_))),
            "{icon}, mapped for {}, is not embedded",
            control.label
        );
    }
}

/// Points sampled along each leader segment when checking it against cards.
const SAMPLES: u16 = 400;

/// Cards never overlap, a leader keeps clear of every other card, and no two
/// leaders cross.
fn assert_clean_callouts(layout: &CalloutLayout) {
    for (a, card) in layout.cards.iter().enumerate() {
        for other in &layout.cards[a + 1..] {
            let (l1, t1, r1, b1) = card_box(card, -0.01);
            let (l2, t2, r2, b2) = card_box(other, -0.01);
            assert!(
                !(l1 < r2 && l2 < r1 && t1 < b2 && t2 < b1),
                "cards overlap: {card:?} / {other:?}"
            );
        }
    }
    for (i, leader) in layout.leaders.iter().enumerate() {
        for (j, card) in layout.cards.iter().enumerate() {
            if i == j {
                continue;
            }
            let (left, top, right, bottom) = card_box(card, 6.);
            for segment in leader.windows(2) {
                let ((x0, y0), (x1, y1)) = (segment[0], segment[1]);
                for step in 0..=SAMPLES {
                    let t = f32::from(step) / f32::from(SAMPLES);
                    let (x, y) = (x0 + (x1 - x0) * t, y0 + (y1 - y0) * t);
                    assert!(
                        !(x > left && x < right && y > top && y < bottom),
                        "leader {i} runs through card {j} at ({x}, {y})"
                    );
                }
            }
        }
        for other in &layout.leaders[i + 1..] {
            assert!(
                !routes_cross(leader, other),
                "leaders cross: {leader:?} / {other:?}"
            );
        }
    }
}

#[test]
fn the_fallback_f_row_fits_its_callouts_without_overlap_or_crossing() {
    let markers: Vec<(f32, f32)> = key_points(None)
        .into_iter()
        .map(|point| (point.x_frac, point.y_frac))
        .collect();
    let layout = callout_layout(&markers, KEYBOARD_W, 272.);

    assert_eq!(layout.pane_w, KEYBOARD_W);
    assert_clean_callouts(&layout);
    for card in &layout.cards {
        assert!(card.left >= -0.01 && card.left + card.width <= KEYBOARD_W + 0.01);
    }
}

/// The MX Mechanical Mini's depot marks twelve top-row keys and the four
/// navigation keys down the right edge.
#[test]
fn cards_sit_straight_above_or_beside_their_keys_when_there_is_room() {
    let top_xs = [
        25.9, 32., 38.15, 44.4, 50.5, 56.7, 63., 69., 75.2, 81.3, 87.35, 93.6,
    ];
    let mut markers: Vec<(f32, f32)> = top_xs.iter().map(|x| (x / 100. + 0.02, 0.133)).collect();
    markers.extend([25.3, 39.7, 54., 68.7].map(|y| (0.956, y / 100. + 0.023)));
    let (img_w, img_h) = (700., 270.);
    let layout = callout_layout(&markers, img_w, img_h);

    assert_clean_callouts(&layout);
    for (i, &(x, _)) in markers.iter().enumerate().take(top_xs.len()) {
        let card = layout.cards[i];
        assert!(
            (card.left + card.width / 2. - x * img_w).abs() < 0.5,
            "card {i} is not above its key"
        );
        assert_eq!(layout.leaders[i].len(), 2, "leader {i} is not straight");
    }
    assert_eq!(layout.cards.len(), markers.len(), "every key needs a card");
    for (i, card) in layout
        .cards
        .iter()
        .enumerate()
        .take(markers.len())
        .skip(top_xs.len())
    {
        assert!(card.left >= img_w, "card {i} is not beside the board");
    }
    assert!(layout.pane_w > img_w);
    assert_eq!(layout.image_left, 0.);
}

#[test]
fn a_crowded_row_pushes_cards_apart_without_crossing() {
    // A G513-class render packs Esc-F12 into the left half of the image.
    let markers: Vec<(f32, f32)> = (0..13u8)
        .map(|i| (0.05 + f32::from(i) * 0.035, 0.12))
        .collect();
    let layout = callout_layout(&markers, KEYBOARD_W, 400.);

    assert_clean_callouts(&layout);
}

#[test]
fn a_key_down_the_left_edge_moves_the_board_right_for_its_card() {
    let markers = [(0.3, 0.1), (0.5, 0.1), (0.04, 0.5)];
    let layout = callout_layout(&markers, 600., 240.);

    assert!(layout.image_left > 0.);
    assert_eq!(layout.cards[2].left, 0.);
    assert!(layout.pane_w > 600. + layout.image_left - 0.01);
    assert_clean_callouts(&layout);
}

/// A legacy pixel-marker asset: `device_image` assignments in absolute
/// pixels of an `origin` canvas, over a render of `png` dimensions.
fn legacy_asset(
    marker_xs: &[f32],
    marker_y: f32,
    origin: (u32, u32),
    png: (u32, u32),
) -> ResolvedAsset {
    let assignments = marker_xs
        .iter()
        .map(|x| Assignment {
            slot_id: String::new(),
            slot_name: String::new(),
            marker: Point { x: *x, y: marker_y },
        })
        .collect();
    ResolvedAsset {
        depot: "g513".to_string(),
        display_name: "G513".to_string(),
        kind: Some(DeviceKind::Keyboard),
        image_path: PathBuf::from("/tmp/g513.png"),
        hero_image_path: None,
        glow: None,
        metadata: Metadata {
            images: vec![ImageEntry {
                key: "device_image".to_string(),
                origin: Origin {
                    width: origin.0,
                    height: origin.1,
                },
                assignments,
            }],
        },
        png_width: png.0,
        png_height: png.1,
        side_view: None,
        custom_layout: None,
        custom_scope_slug: None,
    }
}

fn control_assignment(cid: u16, x: f32, y: f32) -> Assignment {
    Assignment {
        slot_id: format!("test-2b369_c{cid}"),
        slot_name: String::new(),
        marker: Point { x, y },
    }
}

/// An MX Keys-class asset whose `device_keys_image` marks `controls` as
/// `(cid, marker x %, marker y %)`.
fn asset_with_controls(controls: &[(u16, f32, f32)]) -> ResolvedAsset {
    ResolvedAsset {
        depot: "mx_keys_mini".to_string(),
        display_name: "MX Keys Mini".to_string(),
        kind: Some(DeviceKind::Keyboard),
        image_path: PathBuf::from("/tmp/mx-keys-mini.png"),
        hero_image_path: None,
        glow: None,
        metadata: Metadata {
            images: vec![ImageEntry {
                key: "device_keys_image".to_string(),
                origin: Origin {
                    width: 1872,
                    height: 728,
                },
                assignments: controls
                    .iter()
                    .map(|&(cid, x, y)| control_assignment(cid, x, y))
                    .collect(),
            }],
        },
        png_width: 1872,
        png_height: 728,
        side_view: None,
        custom_layout: None,
        custom_scope_slug: None,
    }
}

/// The c354 depot as authored: `device_keys_image` marks the nine grid keys
/// row-major (`_g1`…`_g9`, at centres measured off the render) and the two
/// paging controls by CID.
fn keypad_marker_asset() -> ResolvedAsset {
    let mut assignments: Vec<Assignment> = [
        (1, 24.92, 20.77),
        (2, 50.33, 20.77),
        (3, 75.73, 20.77),
        (4, 24.92, 42.27),
        (5, 50.33, 42.27),
        (6, 75.73, 42.27),
        (7, 24.92, 63.84),
        (8, 50.33, 63.84),
        (9, 75.73, 63.84),
    ]
    .into_iter()
    .map(|(index, x, y)| Assignment {
        slot_id: format!("mx-creative-keypad-c354_g{index}"),
        slot_name: String::new(),
        marker: Point { x, y },
    })
    .collect();
    assignments.push(control_assignment(0x01a1, 25.20, 82.05));
    assignments.push(control_assignment(0x01a2, 49.91, 82.04));
    ResolvedAsset {
        depot: "mx_creative_keypad".to_string(),
        display_name: "MX Creative Keypad".to_string(),
        kind: Some(DeviceKind::Numpad),
        image_path: PathBuf::from("/tmp/mx-creative-keypad.png"),
        hero_image_path: None,
        glow: None,
        metadata: Metadata {
            images: vec![ImageEntry {
                key: "device_keys_image".to_string(),
                origin: Origin {
                    width: 935,
                    height: 1105,
                },
                assignments,
            }],
        },
        png_width: 935,
        png_height: 1105,
        side_view: None,
        custom_layout: None,
        custom_scope_slug: None,
    }
}

/// The keypad depot as Logi ships it: the front render, no key markers.
fn stock_keypad_asset(png: (u32, u32)) -> ResolvedAsset {
    ResolvedAsset {
        metadata: Metadata { images: Vec::new() },
        png_width: png.0,
        png_height: png.1,
        ..keypad_marker_asset()
    }
}

fn assert_approx_eq(actual: f32, expected: f32) {
    assert!(
        (actual - expected).abs() < 0.0001,
        "expected {expected}, got {actual}"
    );
}

#[test]
fn an_open_application_binding_selects_its_power_user_row() {
    let open = Action::OpenApplication(
        openlogi_core::binding::ApplicationTarget::new("/Applications/Calculator.app", "")
            .expect("non-empty path"),
    );
    assert!(power_user_selected(
        Some(&open),
        PowerUserKind::OpenApplication
    ));
    assert!(!power_user_selected(Some(&open), PowerUserKind::TypeText));
    assert!(!power_user_selected(
        Some(&Action::Copy),
        PowerUserKind::OpenApplication
    ));
}

#[test]
fn a_custom_shortcut_binding_selects_its_power_user_row() {
    let shortcut = Action::CustomShortcut("Ctrl+Alt+T".parse().expect("a valid chord"));
    assert!(power_user_selected(
        Some(&shortcut),
        PowerUserKind::CustomShortcut
    ));
    assert!(!power_user_selected(
        Some(&shortcut),
        PowerUserKind::TypeText
    ));
    assert!(!power_user_selected(
        Some(&Action::Copy),
        PowerUserKind::CustomShortcut
    ));
}

/// The Keys tab body in a main-window-sized window, with no device: the
/// fallback F-row, motion reduced so a frame shows the settled layout.
fn keys_tab(
    cx: &mut gpui::TestAppContext,
) -> (Entity<FunctionRowView>, &mut gpui::VisualTestContext) {
    install_state(cx);
    let (view, cx) = cx.add_window_view(|_, cx| FunctionRowView::new(cx));
    cx.simulate_resize(gpui::size(px(1280.), px(820.)));
    settle(cx);
    (view, cx)
}

/// An app with no devices and motion reduced, so a frame shows the settled
/// layout.
fn install_state(cx: &mut gpui::TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
        let resolver = crate::services::assets::AssetResolver::new();
        let (commands, _receiver) = tokio::sync::mpsc::unbounded_channel();
        let state = cx.new(|_| {
            AppState::new(crate::state::Sources::in_memory(
                openlogi_core::config::Config::ephemeral(),
                &resolver,
                commands,
            ))
        });
        AppState::set_global(state, cx);
    });
}

fn redraw(cx: &mut gpui::VisualTestContext) {
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

/// Draw the frame that measures the room the window leaves the inspector
/// column and what the key overview needs, then the frame laid out in it.
fn settle(cx: &mut gpui::VisualTestContext) {
    redraw(cx);
    redraw(cx);
}

/// Selecting a key swaps the inspector's overview for that key's panel in
/// place: the board under the pointer stays where it was (it used to slide
/// half a panel to the left, out from under the click).
#[gpui::test]
fn selecting_a_key_leaves_the_board_where_it_was(cx: &mut gpui::TestAppContext) {
    let _locale = crate::services::i18n::LOCALE_LOCK.lock().unwrap();
    let (view, cx) = keys_tab(cx);
    let f1 = cx.debug_bounds("key-target-1").expect("F1 is on the board");
    assert!(cx.debug_bounds("key-overview").is_some());

    cx.simulate_click(f1.center(), gpui::Modifiers::default());
    redraw(cx);

    view.read_with(cx, |view, _| assert_eq!(view.selected_key, Some(1)));
    assert!(
        cx.debug_bounds("key-panel-native").is_some(),
        "panel is open"
    );
    assert!(cx.debug_bounds("key-overview").is_none());
    assert_eq!(cx.debug_bounds("key-target-1"), Some(f1));
}

/// With no key selected the inspector lists every key by name; a row
/// highlights its key on the board and opens it like a click on the key.
#[gpui::test]
fn an_overview_row_points_at_its_key_and_opens_it(cx: &mut gpui::TestAppContext) {
    let _locale = crate::services::i18n::LOCALE_LOCK.lock().unwrap();
    let (view, cx) = keys_tab(cx);
    let row = cx.debug_bounds("key-overview-row-3").expect("F3 is listed");

    cx.simulate_mouse_move(row.center(), None, gpui::Modifiers::default());
    redraw(cx);
    view.read_with(cx, |view, _| assert_eq!(view.hovered_key, Some(3)));

    cx.simulate_click(row.center(), gpui::Modifiers::default());
    redraw(cx);
    view.read_with(cx, |view, _| {
        assert_eq!(view.selected_key, Some(3));
        // The row left with the overview; nothing stays hovered behind it.
        assert_eq!(view.hovered_key, None);
    });
}

/// Moving directly between flush adjacent rows in the Keys overview list must
/// track every hovered key in both downward and upward sweeps without a leaving
/// row's `on_hover(false)` clobbering the newly entered row.
#[gpui::test]
fn sweeping_mouse_across_adjacent_overview_rows_tracks_every_key(cx: &mut gpui::TestAppContext) {
    let _locale = crate::services::i18n::LOCALE_LOCK.lock().unwrap();
    let (view, cx) = keys_tab(cx);

    let sweep: [(usize, &str); 9] = [
        (0, "key-overview-row-0"),
        (1, "key-overview-row-1"),
        (2, "key-overview-row-2"),
        (3, "key-overview-row-3"),
        (4, "key-overview-row-4"),
        (3, "key-overview-row-3"),
        (2, "key-overview-row-2"),
        (1, "key-overview-row-1"),
        (0, "key-overview-row-0"),
    ];

    for (idx, selector) in sweep {
        let row = cx.debug_bounds(selector).expect("overview row must render");
        cx.simulate_mouse_move(row.center(), None, gpui::Modifiers::default());
        redraw(cx);
        view.read_with(cx, |view, _| {
            assert_eq!(
                view.hovered_key,
                Some(idx),
                "expected hovered_key Some({idx}) during adjacent-row sweep"
            );
        });
    }

    cx.simulate_mouse_move(point(px(2.), px(2.)), None, gpui::Modifiers::default());
    redraw(cx);
    view.read_with(cx, |view, _| assert_eq!(view.hovered_key, None));
}

/// A key's action list is taller than the docked inspector rail. It must fill
/// the remaining rail height, show the app's scrollbar, scroll under the wheel,
/// and strictly clip its scroll viewport inside the docked panel at standard,
/// short, and stacked window sizes without overflowing past the bottom border.
#[gpui::test]
fn the_key_panel_list_scrolls_under_a_scrollbar(cx: &mut gpui::TestAppContext) {
    use crate::features::binding_editor::EDITOR_LIST_MAX_H;

    let _locale = crate::services::i18n::LOCALE_LOCK.lock().unwrap();
    let (view, cx) = keys_tab(cx);
    view.update(cx, |view, cx| view.select_key(Some(1), cx));
    settle(cx);

    let panel = cx
        .debug_bounds("key-config-panel")
        .expect("the docked key panel renders");
    let viewport = cx
        .debug_bounds("scrollbar-overlay")
        .expect("the key panel list has a scrollbar");
    assert!(
        viewport.size.height > px(EDITOR_LIST_MAX_H),
        "docked rail uses full workspace height instead of stopping at 360px: {viewport:?}"
    );
    assert!(
        viewport.bottom() <= panel.bottom() + px(0.5),
        "scroll viewport {viewport:?} must stay strictly inside panel {panel:?}"
    );
    let copy = cx
        .debug_bounds("panel-action-Copy")
        .expect("the panel lists Copy");
    assert!(viewport.contains(&copy.center()), "Copy starts in view");

    cx.simulate_event(gpui::ScrollEvent {
        position: viewport.center(),
        delta: gpui::ScrollDelta::Pixels(point(px(0.), px(-60.))),
        ..Default::default()
    });
    redraw(cx);

    let scrolled = cx
        .debug_bounds("panel-action-Copy")
        .expect("the panel still lists Copy");
    assert!(
        scrolled.origin.y < copy.origin.y,
        "the wheel scrolls the list: {copy:?} -> {scrolled:?}"
    );

    // Resize to a short compact window and a narrow stacked window: the scroll
    // viewport and panel must shrink cleanly and never overflow the window.
    for (w, h) in [(1080., 500.), (600., 480.)] {
        cx.simulate_resize(gpui::size(px(w), px(h)));
        settle(cx);
        let rail = cx
            .debug_bounds("key-inspector-rail")
            .expect("inspector rail renders");
        let panel = cx
            .debug_bounds("key-config-panel")
            .expect("config panel renders");
        let viewport = cx
            .debug_bounds("scrollbar-overlay")
            .expect("scrollbar renders");
        assert!(
            rail.bottom() <= px(h + 0.5) && panel.bottom() <= rail.bottom() + px(0.5),
            "panel {panel:?} / rail {rail:?} overflowed window height {h}"
        );
        assert!(
            viewport.bottom() <= panel.bottom() + px(0.5)
                && viewport.top() >= panel.top() - px(0.5),
            "scroll viewport {viewport:?} escaped panel bounds {panel:?} at {w}x{h}"
        );
    }
}

#[gpui::test]
fn key_panel_search_filters_actions_and_clears_on_key_switch(cx: &mut gpui::TestAppContext) {
    let _locale = crate::services::i18n::LOCALE_LOCK.lock().unwrap();
    rust_i18n::set_locale("en");
    let (view, cx) = keys_tab(cx);
    view.update(cx, |view, cx| view.select_key(Some(1), cx));
    settle(cx);

    let search = cx
        .debug_bounds("key-panel-search")
        .expect("search box renders in docked key header");
    cx.simulate_click(search.center(), gpui::Modifiers::default());
    redraw(cx);
    cx.simulate_input("Workflow");
    redraw(cx);

    assert!(
        cx.debug_bounds("panel-action-Copy").is_none(),
        "non-matching catalog actions are filtered out"
    );
    assert!(
        cx.debug_bounds("panel-power-4").is_some() || cx.debug_bounds("panel-power-5").is_some(),
        "matching Workflow power-user row remains visible"
    );

    // Selecting another key resets the search query automatically.
    view.update(cx, |view, cx| view.select_key(Some(2), cx));
    settle(cx);
    assert!(
        cx.debug_bounds("panel-action-Copy").is_some(),
        "switching keys resets search and restores full catalog"
    );
}

/// The key overview lists every key in the same column. In a window too
/// short for the column to grow to all of them, the list needs the same
/// scrollbar. The scroll viewport must keep the rows' height: collapsed, it
/// clips every row and no pointer reaches them. Scrolled to the end, the
/// last key is in view and opens like any other row.
#[gpui::test]
fn the_key_overview_list_has_a_scrollbar(cx: &mut gpui::TestAppContext) {
    let _locale = crate::services::i18n::LOCALE_LOCK.lock().unwrap();
    let (view, cx) = keys_tab(cx);
    cx.simulate_resize(gpui::size(px(1280.), px(520.)));
    settle(cx);

    let overview = cx.debug_bounds("key-overview").expect("overview is shown");
    let viewport = cx
        .debug_bounds("scrollbar-overlay")
        .expect("the key overview list has a scrollbar");
    assert!(overview.contains(&viewport.center()));
    let row = cx.debug_bounds("key-overview-row-3").expect("F3 is listed");
    assert!(
        viewport.contains(&row.center()),
        "F3 sits inside the scroll viewport: {viewport:?}"
    );

    cx.simulate_event(gpui::ScrollEvent {
        position: viewport.center(),
        delta: gpui::ScrollDelta::Pixels(point(px(0.), px(-2000.))),
        ..Default::default()
    });
    cx.run_until_parked();
    redraw(cx);
    let last = cx
        .debug_bounds("key-overview-row-19")
        .expect("F19 is listed");
    assert!(
        viewport.contains(&last.center()),
        "the wheel brings F19 into view: {last:?} in {viewport:?}"
    );
    cx.simulate_click(last.center(), gpui::Modifiers::default());
    redraw(cx);
    view.read_with(cx, |view, _| assert_eq!(view.selected_key, Some(19)));
}

/// The fallback F-row lists twenty keys, Esc and F1 to F19: more than the
/// fixed 540 px column held, which cut F19 off. With room the column grows to
/// show every row; in a window too short for that it stays inside the
/// window, scrolls, and fades its cut-off edge, and the last row scrolls
/// clear of the fade.
#[gpui::test]
fn the_key_overview_grows_to_its_rows_or_scrolls_within_the_window(cx: &mut gpui::TestAppContext) {
    let _locale = crate::services::i18n::LOCALE_LOCK.lock().unwrap();
    let (_view, cx) = keys_tab(cx);
    let card = cx.debug_bounds("key-overview").expect("the overview shows");
    let last = cx
        .debug_bounds("key-overview-row-19")
        .expect("F19 is listed");
    assert!(
        last.bottom() <= card.bottom(),
        "F19 {last:?} runs past the card {card:?}"
    );
    assert!(cx.debug_bounds("key-overview-fade").is_none());

    cx.simulate_resize(gpui::size(px(1280.), px(520.)));
    settle(cx);
    let card = cx.debug_bounds("key-overview").expect("the overview shows");
    assert!(
        card.bottom() <= px(520.),
        "the card {card:?} runs past the window"
    );
    let fade = cx
        .debug_bounds("key-overview-fade")
        .expect("the cut-off edge fades");
    cx.simulate_event(gpui::ScrollEvent {
        position: card.center(),
        delta: gpui::ScrollDelta::Pixels(point(px(0.), px(-2000.))),
        ..Default::default()
    });
    cx.run_until_parked();
    redraw(cx);
    let last = cx
        .debug_bounds("key-overview-row-19")
        .expect("F19 is listed");
    assert!(
        last.bottom() <= fade.top() + px(0.5),
        "F19 {last:?} stays under the fade {fade:?}"
    );
}

/// The overview of `slots` in a column as wide as [`inspector_width`] makes
/// it, as the Keys tab lays it out.
struct OverviewOf {
    slots: Vec<KeySlot>,
    keys: Entity<FunctionRowView>,
}

impl Render for OverviewOf {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pal = theme::palette(cx);
        let overview = key_overview(
            &self.slots,
            None,
            &ScrollHandle::new(),
            Some(INSPECTOR_H),
            None,
            None,
            &self.keys,
            &pal,
            cx,
        );
        InspectorRow::new(
            div().into_any_element(),
            Inspector::Overview(overview),
            (inspector_width(&self.slots, window), INSPECTOR_H),
        )
    }
}

/// MX Keys' seventeen controls in Russian, the language with the longest
/// key names, plus the longest name any shipped catalog has - the K380's
/// "Клавиша переключения приложений (мультиплатформенная)". Every row shows
/// its whole key name and binding: the column widens for them, and a name
/// too long for its widest wraps onto a second line instead of losing its
/// end (the column used to cut every one of these names off).
#[gpui::test]
fn every_key_name_shows_whole_in_the_longest_translation(cx: &mut gpui::TestAppContext) {
    const CONTROLS: [u16; 18] = [
        0x00c7, 0x00c8, 0x00e0, 0x00e1, 0x006e, 0x00e2, 0x00e3, 0x00e4, 0x00e5, 0x00e6, 0x00e7,
        0x00e8, 0x00e9, 0x000a, 0x00bf, 0x00ea, 0x006f, 0x00ba,
    ];
    let _locale = crate::services::i18n::LOCALE_LOCK.lock().unwrap();
    rust_i18n::set_locale("ru");
    let markers: Vec<(u16, f32, f32)> = CONTROLS
        .iter()
        .zip((0_u8..).map(f32::from))
        .map(|(&cid, column)| (cid, 4. + 5. * column, 10.))
        .collect();
    let slots = key_slots_from_layouts(
        key_surface(Some(&asset_with_controls(&markers)), None, None).slots(),
        None,
        KeyEditScope {
            page: KeypadPage::FIRST,
            g_profile: GKeyProfile::M1,
            gaming_mode: GamingKeyMode::default(),
        },
    );
    assert_eq!(slots.len(), CONTROLS.len());
    install_state(cx);
    let (_view, cx) = cx.add_window_view(|_, cx| OverviewOf {
        slots: slots.clone(),
        keys: cx.new(FunctionRowView::new),
    });
    cx.simulate_resize(gpui::size(px(1280.), px(820.)));
    redraw(cx);

    for slot in &slots {
        let idx = slot.idx;
        for (part, text) in [("name", &slot.label), ("binding", &slot.binding)] {
            let shown = cx
                .debug_bounds(format!("key-overview-{part}-{idx}").leak())
                .expect("the row shows its texts");
            // The lines the text wraps to at the width it was given.
            let lines: u16 = cx.update(|window, _| {
                window
                    .text_system()
                    .shape_text(
                        text.clone(),
                        px(12.),
                        &[window.text_style().to_run(text.len())],
                        Some(shown.size.width),
                        None,
                    )
                    .expect("the text shapes")
                    .iter()
                    .map(|line| u16::try_from(line.wrap_boundaries().len()).unwrap() + 1)
                    .sum()
            });
            // Fluent 2 `text_caption` is 12/16 epx (`px(16.)` per line at 100%).
            assert!(
                px(16.) * f32::from(lines) <= shown.size.height + px(0.5),
                "{text}: {lines} lines cut to {shown:?}"
            );
        }
    }
    rust_i18n::set_locale("en");
}

/// An unbound keyboard key displays its real stock default action when known
/// (whether host-executed like Calculator or firmware-native like Backlight
/// Down), or "Native function" for standard typing/navigation/F-row keys.
/// Only a keypad grid key, which has no function of its own, reads "Off".
#[test]
fn an_unbound_key_reads_as_its_native_function() {
    let _locale = crate::services::i18n::LOCALE_LOCK.lock().unwrap();
    rust_i18n::set_locale("en");
    let f1 = key_slots(None, None)[1].target.clone();

    assert_eq!(unbound_binding(&f1).0, "Native function");
    assert_eq!(
        unbound_binding(&KeyTarget::Control(ButtonId::control(0x0118))).0,
        "Native function"
    );
    assert_eq!(
        unbound_binding(&KeyTarget::Control(ButtonId::control(0x000a))).0,
        "Open Calculator"
    );
    assert_eq!(
        unbound_binding(&KeyTarget::Control(ButtonId::control(0x00e2))).0,
        "Backlight Brightness Down"
    );
    assert_eq!(
        resting_row(&KeyTarget::Control(ButtonId::control(0x000a))).0,
        "Open Calculator (Device default)"
    );
    assert_eq!(unbound_binding(&KeyTarget::grid(GridKey::TopLeft)).0, "Off");
}

#[gpui::test]
fn open_application_editor_binds_the_selected_key(cx: &mut gpui::TestAppContext) {
    use gpui::{Modifiers, VisualTestContext};
    use openlogi_core::binding::ApplicationTarget;

    fn click(cx: &mut VisualTestContext, selector: &'static str) {
        let bounds = cx.debug_bounds(selector).expect(selector);
        cx.simulate_click(bounds.center(), Modifiers::default());
        redraw(cx);
    }
    fn f1_binding(cx: &mut VisualTestContext, trigger: &KeyTarget) -> Option<Action> {
        cx.update(|_, cx| bound_action(AppState::try_read(cx).unwrap(), trigger))
    }

    let _locale = crate::i18n::LOCALE_LOCK.lock().unwrap();
    rust_i18n::set_locale("en");
    let (view, cx) = keys_tab(cx);
    // Slot 1 of the fallback F-row is F1.
    let f1 = key_slots(None, None)[1].target.clone();
    view.update(cx, |view, cx| {
        view.select_key(Some(1), cx);
        view.open_editor(PowerUserKind::OpenApplication, cx);
    });
    redraw(cx);

    // A blank path is rejected in place and binds nothing.
    click(cx, "key-editor-custom-application-add");
    view.read_with(cx, |view, _| {
        assert!(view.is_editor_invalid());
        assert_eq!(
            view.active_editor_kind(),
            Some(PowerUserKind::OpenApplication)
        );
    });
    assert!(
        cx.debug_bounds("key-editor-custom-application-error")
            .is_some()
    );
    assert_eq!(f1_binding(cx, &f1), None);

    click(cx, "key-editor-custom-application-input");
    cx.simulate_input("/Applications/Calculator.app");
    click(cx, "key-editor-custom-application-add");
    let expected = Action::OpenApplication(
        ApplicationTarget::new("/Applications/Calculator.app", "").expect("non-empty path"),
    );
    assert_eq!(f1_binding(cx, &f1), Some(expected));
    view.read_with(cx, |view, _| {
        assert_eq!(view.active_editor_kind(), None);
        assert!(!view.is_editor_invalid());
    });

    // Reopening the editor seeds the bound path.
    view.update(cx, |view, cx| {
        view.open_editor(PowerUserKind::OpenApplication, cx);
    });
    redraw(cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(
            view.text_state().expect("editor input").read(cx).value(),
            "/Applications/Calculator.app"
        );
    });

    // Re-adding the unchanged path keeps a saved display name.
    let named = Action::OpenApplication(
        ApplicationTarget::new("/Applications/Calculator.app", "My calculator").expect("valid"),
    );
    cx.update(|_, cx| {
        AppState::apply(cx, |state| {
            commit_key_action(state, &f1, Some(named.clone()))
        });
    });
    click(cx, "key-editor-custom-application-add");
    assert_eq!(f1_binding(cx, &f1), Some(named));

    drop(view);
    cx.update(|window, _| window.remove_window());
    cx.run_until_parked();
}

#[gpui::test]
fn open_application_editor_separates_file_folder_url_and_installed_apps(
    cx: &mut gpui::TestAppContext,
) {
    use crate::features::binding_editor::OpenTargetKind;
    use gpui::{Modifiers, VisualTestContext};
    use openlogi_core::binding::ApplicationTarget;

    fn click(cx: &mut VisualTestContext, selector: &'static str) {
        let bounds = cx.debug_bounds(selector).expect(selector);
        cx.simulate_click(bounds.center(), Modifiers::default());
        redraw(cx);
    }
    fn f1_binding(cx: &mut VisualTestContext, trigger: &KeyTarget) -> Option<Action> {
        cx.update(|_, cx| bound_action(AppState::try_read(cx).unwrap(), trigger))
    }

    let _locale = crate::i18n::LOCALE_LOCK.lock().unwrap();
    rust_i18n::set_locale("en");
    let (view, cx) = keys_tab(cx);
    let f1 = key_slots(None, None)[1].target.clone();
    view.update(cx, |view, cx| {
        view.select_key(Some(1), cx);
        view.open_editor(PowerUserKind::OpenApplication, cx);
    });
    redraw(cx);

    // Default File mode exposes dropdown, Installed apps trigger, editable path, and [...] browse button.
    assert!(cx.debug_bounds("key-editor-open-kind-select").is_some());
    assert!(cx.debug_bounds("key-editor:pick-installed-app").is_some());
    assert!(cx.debug_bounds("key-editor-custom-application-browse").is_some());

    // URL input is rejected while File mode is selected.
    click(cx, "key-editor-custom-application-input");
    cx.simulate_input("https://example.com/docs");
    click(cx, "key-editor-custom-application-add");
    view.read_with(cx, |view, _| assert!(view.is_editor_invalid()));
    assert_eq!(f1_binding(cx, &f1), None);

    // Switch dropdown to Folder: Installed apps hides while [...] browse remains visible.
    let ot = view.read_with(cx, |view, _| {
        view.open_target_state().expect("open_target_state")
    });
    cx.update(|window, cx| {
        ot.update(cx, |state, cx| {
            state.set_kind(OpenTargetKind::Folder, window, cx);
        });
    });
    redraw(cx);
    assert!(cx.debug_bounds("key-editor:pick-installed-app").is_none());
    assert!(cx.debug_bounds("key-editor-custom-application-browse").is_some());

    // Switch dropdown to URL: both Installed apps and [...] browse hide, and the existing URL commits cleanly.
    cx.update(|window, cx| {
        ot.update(cx, |state, cx| {
            state.set_kind(OpenTargetKind::Url, window, cx);
        });
    });
    redraw(cx);
    assert!(cx.debug_bounds("key-editor:pick-installed-app").is_none());
    assert!(cx.debug_bounds("key-editor-custom-application-browse").is_none());
    click(cx, "key-editor-custom-application-add");
    assert_eq!(
        f1_binding(cx, &f1),
        Some(Action::OpenApplication(
            ApplicationTarget::new("https://example.com/docs", "").expect("valid url")
        ))
    );

    // Reopening on a URL binding infers URL mode; picking an installed app switches back to File
    // and preserves the friendly application name.
    view.update(cx, |view, cx| {
        view.open_editor(PowerUserKind::OpenApplication, cx);
    });
    redraw(cx);
    let ot2 = view.read_with(cx, |view, _| {
        view.open_target_state().expect("reopened open_target_state")
    });
    ot2.read_with(cx, |state, _| assert_eq!(state.kind(), OpenTargetKind::Url));
    cx.update(|window, cx| {
        ot2.update(cx, |state, cx| {
            state.pick_installed_app(
                r"C:\Program Files\Mozilla Firefox\firefox.exe".to_owned(),
                "Mozilla Firefox".to_owned(),
                window,
                cx,
            );
        });
    });
    redraw(cx);
    ot2.read_with(cx, |state, _| assert_eq!(state.kind(), OpenTargetKind::File));
    assert!(cx.debug_bounds("key-editor:pick-installed-app").is_some());
    assert!(cx.debug_bounds("key-editor-custom-application-browse").is_some());
    click(cx, "key-editor-custom-application-add");
    assert_eq!(
        f1_binding(cx, &f1),
        Some(Action::OpenApplication(
            ApplicationTarget::new(
                r"C:\Program Files\Mozilla Firefox\firefox.exe",
                "Mozilla Firefox"
            )
            .expect("valid app target")
        ))
    );

    drop(view);
    cx.update(|window, _| window.remove_window());
    cx.run_until_parked();
}

#[gpui::test]
fn custom_shortcut_editor_binds_the_selected_key(cx: &mut gpui::TestAppContext) {
    use gpui::{Modifiers, VisualTestContext};

    fn click(cx: &mut VisualTestContext, selector: &'static str) {
        let bounds = cx.debug_bounds(selector).expect(selector);
        cx.simulate_click(bounds.center(), Modifiers::default());
        redraw(cx);
    }
    fn f1_binding(cx: &mut VisualTestContext, trigger: &KeyTarget) -> Option<Action> {
        cx.update(|_, cx| bound_action(AppState::try_read(cx).unwrap(), trigger))
    }

    let _locale = crate::i18n::LOCALE_LOCK.lock().unwrap();
    rust_i18n::set_locale("en");
    let (view, cx) = keys_tab(cx);
    // Slot 1 of the fallback F-row is F1.
    let f1 = key_slots(None, None)[1].target.clone();
    view.update(cx, |view, cx| {
        view.select_key(Some(1), cx);
        view.open_editor(PowerUserKind::CustomShortcut, cx);
    });
    redraw(cx);

    // A blank chord is rejected in place and binds nothing.
    click(cx, "key-editor-save");
    view.read_with(cx, |view, _| {
        assert!(view.is_editor_invalid());
        assert_eq!(
            view.active_editor_kind(),
            Some(PowerUserKind::CustomShortcut)
        );
    });
    assert!(cx.debug_bounds("key-editor-text-error").is_some());
    assert_eq!(f1_binding(cx, &f1), None);

    click(cx, "key-editor-text-input");
    cx.simulate_input("Ctrl+Alt+T");
    click(cx, "key-editor-save");
    let expected = Action::CustomShortcut("Ctrl+Alt+T".parse().expect("a valid chord"));
    assert_eq!(f1_binding(cx, &f1), Some(expected));
    view.read_with(cx, |view, _| {
        assert_eq!(view.active_editor_kind(), None);
        assert!(!view.is_editor_invalid());
    });

    // Reopening the editor seeds the bound chord.
    view.update(cx, |view, cx| {
        view.open_editor(PowerUserKind::CustomShortcut, cx);
    });
    redraw(cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(
            view.text_state().expect("editor input").read(cx).value(),
            "Ctrl+Alt+T"
        );
    });

    drop(view);
    cx.update(|window, _| window.remove_window());
    cx.run_until_parked();
}

#[gpui::test]
fn custom_shortcut_save_reports_missing_key(cx: &mut gpui::TestAppContext) {
    use gpui::{Modifiers, VisualTestContext};

    fn click(cx: &mut VisualTestContext, selector: &'static str) {
        let bounds = cx.debug_bounds(selector).expect(selector);
        cx.simulate_click(bounds.center(), Modifiers::default());
        redraw(cx);
    }

    let _locale = crate::i18n::LOCALE_LOCK.lock().unwrap();
    rust_i18n::set_locale("en");
    let (view, cx) = keys_tab(cx);
    let f1 = key_slots(None, None)[1].target.clone();
    view.update(cx, |view, cx| {
        view.select_key(Some(1), cx);
        view.open_editor(PowerUserKind::CustomShortcut, cx);
    });
    redraw(cx);

    click(cx, "key-editor-text-input");
    cx.simulate_input("Ctrl+Shift");
    click(cx, "key-editor-save");

    assert!(cx.debug_bounds("key-editor-text-error").is_some());
    view.read_with(cx, |view, cx| {
        assert!(view.is_editor_invalid());
        assert_eq!(
            view.active_editor_kind(),
            Some(PowerUserKind::CustomShortcut)
        );
        assert_eq!(
            view.text_state().expect("draft preserved").read(cx).value(),
            "Ctrl+Shift"
        );
        assert_eq!(bound_action(AppState::try_read(cx).unwrap(), &f1), None);
    });

    drop(view);
    cx.update(|window, _| window.remove_window());
    cx.run_until_parked();
}

#[gpui::test]
fn editor_refuses_saving_without_target_or_after_key_or_scope_changes(
    cx: &mut gpui::TestAppContext,
) {
    let (state, _commands) = crate::state::tests::keypad_pages::keypad_state();
    cx.update(|cx| {
        let state = cx.new(|_| state);
        AppState::set_global(state, cx);
        let view = cx.new(FunctionRowView::new);
        let f1 = key_slots(None, None)[1].target.clone();
        let f2 = key_slots(None, None)[2].target.clone();

        view.update(cx, |view, cx| {
            view.sync_edit_scope(AppState::try_read(cx));

            // 1. Without a selected key target, opening and saving are refused.
            assert_eq!(
                view.transition_editor(EditorTransition::Open {
                    kind: PowerUserKind::CustomShortcut,
                    key_target: None,
                }),
                EditorOutcome::Refused
            );
            assert_eq!(
                view.transition_editor(EditorTransition::CommitText {
                    expected_target: &f1,
                    raw_text: "Ctrl+Alt+T".into(),
                }),
                EditorOutcome::Refused
            );
            assert_eq!(view.active_editor_kind(), None);

            // 2. Open an editor on slot 1 without SyncSlot binding `key_target` yet:
            // saving before a concrete KeyTarget is bound is refused.
            view.select_key(Some(1), cx);
            view.open_editor(PowerUserKind::CustomShortcut, cx);
            assert_eq!(
                view.transition_editor(EditorTransition::CommitText {
                    expected_target: &f1,
                    raw_text: "Ctrl+Alt+T".into(),
                }),
                EditorOutcome::Refused
            );
            assert_eq!(view.active_editor_kind(), None);

            // 3. Open for F1 explicitly, then switch selected key to F2 (slot 2):
            // the draft is dropped and saving against F1 or F2 is refused.
            view.open_editor_for_target(PowerUserKind::CustomShortcut, f1.clone(), cx);
            view.select_key(Some(2), cx);
            assert_eq!(view.active_editor_kind(), None);
            assert_eq!(
                view.transition_editor(EditorTransition::CommitText {
                    expected_target: &f1,
                    raw_text: "Ctrl+Alt+T".into(),
                }),
                EditorOutcome::Refused
            );
            assert_eq!(
                view.transition_editor(EditorTransition::CommitText {
                    expected_target: &f2,
                    raw_text: "Ctrl+Alt+T".into(),
                }),
                EditorOutcome::Refused
            );

            // 4. Open for F2, then change app profile scope before sync_edit_scope runs
            // or after sync_edit_scope runs: saving the old-scope draft is refused.
            view.open_editor_for_target(PowerUserKind::CustomShortcut, f2.clone(), cx);
        });

        AppState::global(cx).update(cx, |state, _| {
            let _ = state.set_editing_app(Some("com.apple.Safari".into()));
        });
        view.update(cx, |view, cx| {
            view.sync_edit_scope(AppState::try_read(cx));
            assert_eq!(view.active_editor_kind(), None);
            assert_eq!(
                view.transition_editor(EditorTransition::CommitText {
                    expected_target: &f2,
                    raw_text: "Ctrl+Alt+T".into(),
                }),
                EditorOutcome::Refused
            );
        });
    });
}

/// The view edits grid keys on its chosen page by moving their targets there;
/// the paging buttons and F-row keys have no pages and stay as they are.
#[test]
fn only_grid_targets_move_to_the_edited_page() {
    use openlogi_core::binding::{GridSlot, KeypadPage};
    let second = KeypadPage::new(2).unwrap();

    assert_eq!(
        KeyTarget::grid(GridKey::Middle).on_page(second),
        KeyTarget::Grid(GridSlot {
            page: second,
            key: GridKey::Middle,
        })
    );
    let paging = KeyTarget::Control(ButtonId::Control(Cid::RIGHT_PAGING));
    assert_eq!(paging.clone().on_page(second), paging);
    // Every keypad layout slot starts on page 1, whatever page is edited.
    let keypad = key_surface(None, mx_keypad(), None).slots();
    assert!(
        keypad
            .iter()
            .filter_map(|slot| match &slot.target {
                KeyTarget::Grid(grid) => Some(grid.page),
                _ => None,
            })
            .all(|page| page == KeypadPage::FIRST)
    );
}

/// A key-row view whose workflow editor has a draft open on keypad page 2.
fn view_with_a_draft_on_page_two(cx: &mut gpui::TestAppContext) -> Entity<FunctionRowView> {
    use crate::services::assets::AssetResolver;
    use crate::state::Sources;

    cx.update(|cx| {
        let (commands, _receiver) = tokio::sync::mpsc::unbounded_channel();
        let resolver = AssetResolver::new();
        let state = cx.new(|_| {
            AppState::new(Sources::in_memory(
                openlogi_core::config::Config::ephemeral(),
                &resolver,
                commands,
            ))
        });
        AppState::set_global(state, cx);
        cx.new(|cx| {
            let mut view = FunctionRowView::new(cx);
            view.set_keypad_page(KeypadPage::new(2).unwrap(), cx);
            view.select_key(Some(0), cx);
            view.open_editor(PowerUserKind::Workflow, cx);
            view.push_workflow_step(WorkflowStep::Delay { millis: 50 }, cx);
            view
        })
    })
}

#[gpui::test]
fn turning_the_page_drops_a_draft_for_the_old_page(cx: &mut gpui::TestAppContext) {
    let view = view_with_a_draft_on_page_two(cx);
    cx.update(|cx| {
        view.update(cx, |view, cx| {
            view.set_keypad_page(KeypadPage::FIRST, cx);
            assert_eq!(view.active_editor_kind(), None);
            assert!(view.workflow_draft().is_empty());
        });
    });
}

#[gpui::test]
fn removing_the_edited_page_drops_its_draft(cx: &mut gpui::TestAppContext) {
    let view = view_with_a_draft_on_page_two(cx);
    cx.update(|cx| {
        view.update(cx, |view, _| {
            // No device has a second page, so the edited page clamps to 1.
            view.sync_edit_scope(None);
            assert_eq!(view.keypad_page, KeypadPage::FIRST);
            assert_eq!(view.active_editor_kind(), None);
            assert!(view.workflow_draft().is_empty());
        });
    });
}

#[gpui::test]
fn switching_the_app_profile_drops_a_draft_for_the_old_one(cx: &mut gpui::TestAppContext) {
    let (state, _commands) = crate::state::tests::keypad_pages::keypad_state();
    cx.update(|cx| {
        let state = cx.new(|_| state);
        AppState::set_global(state, cx);
        let view = cx.new(FunctionRowView::new);
        view.update(cx, |view, cx| {
            view.sync_edit_scope(AppState::try_read(cx));
            view.select_key(Some(0), cx);
            view.open_editor(PowerUserKind::Workflow, cx);
            view.push_workflow_step(WorkflowStep::Delay { millis: 50 }, cx);
        });

        AppState::global(cx).update(cx, |state, _| {
            let _ = state.set_editing_app(Some("com.apple.Safari".into()));
        });
        view.update(cx, |view, cx| {
            view.sync_edit_scope(AppState::try_read(cx));
            assert_eq!(view.active_editor_kind(), None);
            assert!(view.workflow_draft().is_empty());
            // The key stays selected: only the draft belonged to the profile.
            assert_eq!(view.selected_key, Some(0));
        });
    });
}

fn mx_mechanical_36_asset() -> ResolvedAsset {
    const BASE_CONTROLS: [(u16, f32, f32); 23] = [
        (0x00c7, 5.4, 10.9),
        (0x00c8, 9.8, 10.9),
        (0x00e2, 14.2, 10.9),
        (0x00e3, 18.5, 10.9),
        (0x0103, 23.0, 10.9),
        (0x0108, 27.5, 10.9),
        (0x010a, 31.9, 10.9),
        (0x011c, 36.4, 10.6),
        (0x00e4, 40.9, 10.7),
        (0x00e5, 45.25, 10.7),
        (0x00e6, 49.8, 10.7),
        (0x00e7, 54.2, 10.7),
        (0x00e8, 58.6, 10.7),
        (0x00e9, 63.0, 10.7),
        (0x000a, 82.4, 10.8),
        (0x006e, 86.8, 10.8),
        (0x00d4, 91.1, 10.8),
        (0x006f, 95.5, 10.8),
        (0x0116, 68.3, 25.3),
        (0x0118, 72.7, 25.3),
        (0x0119, 72.6, 40.0),
        (0x011a, 77.1, 25.3),
        (0x011b, 77.0, 40.0),
    ];
    ResolvedAsset {
        depot: "mx_mechanical".to_string(),
        display_name: "MX Mechanical".to_string(),
        ..asset_with_controls(&BASE_CONTROLS)
    }
}

#[test]
fn mx_mechanical_and_mini_extended_keys_form_clean_four_side_perimeter_callouts() {
    let _locale = crate::services::i18n::LOCALE_LOCK.lock().unwrap();
    rust_i18n::set_locale("en");
    let all_13: [u16; 13] = [
        0x010b, 0x010c, 0x010d, 0x010e, 0x010f, 0x0110, 0x0111, 0x0112, 0x0113, 0x0114, 0x0115,
        0x0117, 0x011e,
    ];
    let asset = mx_mechanical_36_asset();
    let slots = key_surface_with_extended(
        Some(&asset),
        None,
        None,
        &all_13,
        true,
        &std::collections::HashSet::new(),
        None,
    )
    .slots();
    assert_eq!(slots.len(), 36);
    assert!(slots.iter().all(|slot| slot.placement.uses_callout()));

    let markers: Vec<(f32, f32)> = slots
        .iter()
        .map(|slot| (slot.point.x_frac, slot.point.y_frac))
        .collect();
    for img_w in [380.0_f32, 520., 700., 960., 1320.] {
        let img_h = (img_w * 728. / 1872.).max(KEYBOARD_MIN_IMG_H);
        let layout = callout_layout(&markers, img_w, img_h);
        assert_clean_callouts(&layout);
        assert!(layout.image_left > 0., "left column reserves space");
        assert!(
            layout.pane_h > CALLOUT_BAND_H + img_h,
            "bottom band reserves space below keyboard"
        );
        // Grave, Tab, Caps Lock, Left Shift sit in the left column.
        for cid in [0x010b_u16, 0x010c, 0x010d, 0x010e] {
            let idx = slots
                .iter()
                .position(|s| s.target == KeyTarget::Control(ButtonId::control(cid)))
                .unwrap();
            assert!(
                layout.cards[idx].left < layout.image_left,
                "cid 0x{cid:04x} should sit in the left column"
            );
        }
        // Bottom-row modifiers and Right Shift sit in the bottom band.
        for cid in [0x010f_u16, 0x0110, 0x0111, 0x0112, 0x0113, 0x0114, 0x0115] {
            let idx = slots
                .iter()
                .position(|s| s.target == KeyTarget::Control(ButtonId::control(cid)))
                .unwrap();
            assert!(
                layout.cards[idx].top >= CALLOUT_BAND_H + img_h,
                "cid 0x{cid:04x} should sit in the bottom band"
            );
        }
        // Delete and Backslash sit in the top band alongside Ins/Home/End/PgUp/PgDn.
        for cid in [0x0117_u16, 0x011e] {
            let idx = slots
                .iter()
                .position(|s| s.target == KeyTarget::Control(ButtonId::control(cid)))
                .unwrap();
            assert!(
                layout.cards[idx].top < CALLOUT_BAND_H,
                "cid 0x{cid:04x} should sit in the top band"
            );
        }
    }

    // Compact 75% MX Mechanical Mini: 12 top + 4 right + 11 extended = 27 clean callouts.
    let mini_top: Vec<(f32, f32)> = [
        25.9_f32, 32., 38.15, 44.4, 50.5, 56.7, 63., 69., 75.2, 81.3, 87.35, 93.6,
    ]
    .into_iter()
    .map(|x| (x / 100. + 0.02, 0.133))
    .collect();
    let mini_right: Vec<(f32, f32)> = [25.3_f32, 39.7, 54., 68.7]
        .into_iter()
        .map(|y| (0.956, y / 100. + 0.023))
        .collect();
    let mini_ext: [(f32, f32); 11] = [
        (0.038, 0.285),
        (0.052, 0.425),
        (0.895, 0.425),
        (0.060, 0.568),
        (0.075, 0.712),
        (0.835, 0.712),
        (0.044, 0.856),
        (0.112, 0.856),
        (0.180, 0.856),
        (0.632, 0.856),
        (0.765, 0.856),
    ];
    let mut mini_markers = mini_top;
    mini_markers.extend(mini_right);
    mini_markers.extend(mini_ext);
    for img_w in [380.0_f32, 700., 1320.] {
        let img_h = (img_w * 728. / 1872.).max(KEYBOARD_MIN_IMG_H);
        let layout = callout_layout(&mini_markers, img_w, img_h);
        assert_clean_callouts(&layout);
        // All 4 right-edge nav keys stay in the right column.
        for idx in 12..16 {
            assert!(
                layout.cards[idx].left >= layout.image_left + img_w,
                "mini right-edge key {idx} must stay in right column"
            );
        }
    }
}

struct PerimeterPaneHarness {
    slots: Vec<KeySlot>,
    keys: Entity<FunctionRowView>,
}

impl Render for PerimeterPaneHarness {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let selected = self.keys.read(cx).selected_key;
        let hovered = self.keys.read(cx).hovered_key;
        v_flex().size_full().items_center().justify_center().child(
            KeyboardPane::new(
                self.slots.clone(),
                None,
                None,
                (960., 374.),
                self.keys.clone(),
            )
            .selected(selected)
            .hovered(hovered),
        )
    }
}

#[gpui::test]
fn extended_keys_render_as_perimeter_callouts_and_select_on_click(cx: &mut gpui::TestAppContext) {
    let _locale = crate::services::i18n::LOCALE_LOCK.lock().unwrap();
    rust_i18n::set_locale("en");
    install_state(cx);

    let all_13: [u16; 13] = [
        0x010b, 0x010c, 0x010d, 0x010e, 0x010f, 0x0110, 0x0111, 0x0112, 0x0113, 0x0114, 0x0115,
        0x0117, 0x011e,
    ];
    let asset = mx_mechanical_36_asset();
    let layouts = key_surface_with_extended(
        Some(&asset),
        None,
        None,
        &all_13,
        true,
        &std::collections::HashSet::new(),
        None,
    )
    .slots();
    let slots = key_slots_from_layouts(
        layouts,
        None,
        KeyEditScope {
            page: KeypadPage::FIRST,
            g_profile: GKeyProfile::M1,
            gaming_mode: GamingKeyMode::default(),
        },
    );
    assert_eq!(slots.len(), 36);

    let (harness, cx) = cx.add_window_view(|_, cx| PerimeterPaneHarness {
        slots: slots.clone(),
        keys: cx.new(FunctionRowView::new),
    });
    cx.simulate_resize(gpui::size(px(1280.), px(820.)));
    settle(cx);

    for idx in 0..36 {
        let callout_sel: &'static str = format!("key-callout-{idx}").leak();
        let target_sel: &'static str = format!("key-target-{idx}").leak();
        let legacy_sel: &'static str = format!("key-extended-target-{idx}").leak();
        assert!(
            cx.debug_bounds(callout_sel).is_some(),
            "missing perimeter callout {callout_sel}"
        );
        assert!(
            cx.debug_bounds(target_sel).is_some(),
            "missing keycap target {target_sel}"
        );
        assert!(
            cx.debug_bounds(legacy_sel).is_none(),
            "legacy on-keycap pill {legacy_sel} must not render"
        );
    }

    // Verify Left column card (Tab = idx 24) sits to the left of its keycap target,
    // and Bottom band card (Left Ctrl = idx 27) sits below its keycap target.
    let tab_callout = cx.debug_bounds("key-callout-24").unwrap();
    let tab_target = cx.debug_bounds("key-target-24").unwrap();
    assert!(
        tab_callout.right() < tab_target.left(),
        "Tab callout {tab_callout:?} should sit left of its keycap {tab_target:?}"
    );

    let ctrl_callout = cx.debug_bounds("key-callout-27").unwrap();
    let ctrl_target = cx.debug_bounds("key-target-27").unwrap();
    assert!(
        ctrl_callout.top() > ctrl_target.bottom(),
        "Left Ctrl callout {ctrl_callout:?} should sit below its keycap {ctrl_target:?}"
    );

    // Clicking the Left column Tab callout selects slot 24 cleanly.
    cx.simulate_click(tab_callout.center(), gpui::Modifiers::default());
    redraw(cx);
    harness.read_with(cx, |h, cx| {
        assert_eq!(h.keys.read(cx).selected_key, Some(24));
    });
}

#[gpui::test]
fn keyboard_layout_studio_opens_in_developer_mode_and_saves_and_resets(
    cx: &mut gpui::TestAppContext,
) {
    use crate::services::custom_hardware;

    let _locale = crate::i18n::LOCALE_LOCK.lock().unwrap();
    rust_i18n::set_locale("en");
    let tmp = tempfile::tempdir().expect("tempdir");
    let custom_root = tmp.path().join("custom_hardware");

    let (view, vcx) = keys_tab(cx);
    vcx.update(|_, cx| {
        AppState::apply(cx, |state| state.commit_developer_mode(true));
    });
    vcx.simulate_resize(gpui::size(px(1280.), px(820.)));
    redraw(vcx);

    assert!(
        vcx.debug_bounds("keys-enter-studio").is_some(),
        "Edit layout button must show on Keyboard tab when developer_mode is enabled"
    );

    let slug = view.update(vcx, |view, cx| {
        view.enter_studio(cx);
        let studio = view.studio.as_mut().expect("keyboard studio opened");
        studio.root_override = Some(custom_root.clone());
        let slug = studio.active_slug();
        studio.draft.keyboard_controls.insert(
            "fn:F1".to_owned(),
            custom_hardware::KeyboardControlOverride {
                x_frac: Some(0.12),
                y_frac: Some(0.18),
                band: Some(custom_hardware::CustomKeyBand::Top),
                ..custom_hardware::KeyboardControlOverride::default()
            },
        );
        view.save_studio_layout(cx);
        slug
    });
    redraw(vcx);

    assert!(
        vcx.debug_bounds("keys-studio-toolbar").is_some(),
        "Keyboard Studio toolbar must render"
    );
    assert!(
        vcx.debug_bounds("keys-studio-inspector").is_some(),
        "Keyboard Studio inspector must render"
    );
    assert!(
        custom_root.join(&slug).join("layout.toml").is_file(),
        "save_studio_layout must persist layout.toml into the custom hardware root"
    );

    view.update(vcx, |view, cx| {
        view.reset_studio_device_factory(cx);
    });
    assert!(
        !custom_root.join(&slug).exists(),
        "reset_studio_device_factory must remove the custom keyboard directory cleanly"
    );

    // Disabling allow_device_layout_studio or developer_mode in Settings must
    // immediately close an active Keyboard Layout Studio session.
    vcx.update(|_, cx| {
        AppState::apply(cx, |state| state.commit_allow_device_layout_studio(false));
    });
    redraw(vcx);
    assert!(
        vcx.debug_bounds("keys-studio-toolbar").is_none()
            && vcx.debug_bounds("keys-studio-inspector").is_none()
            && vcx.debug_bounds("keys-enter-studio").is_none(),
        "disabling allow_device_layout_studio must immediately exit Keyboard Layout Studio"
    );

    vcx.update(|_, cx| {
        AppState::apply(cx, |state| state.commit_allow_device_layout_studio(true));
    });
    redraw(vcx);
    assert!(vcx.debug_bounds("keys-enter-studio").is_some());
    view.update(vcx, |view, cx| view.set_studio_active(true, cx));
    redraw(vcx);
    assert!(vcx.debug_bounds("keys-studio-toolbar").is_some());

    vcx.update(|_, cx| {
        AppState::apply(cx, |state| state.commit_developer_mode(false));
    });
    redraw(vcx);
    assert!(
        vcx.debug_bounds("keys-studio-toolbar").is_none()
            && vcx.debug_bounds("keys-studio-inspector").is_none()
            && vcx.debug_bounds("keys-enter-studio").is_none(),
        "disabling developer_mode must immediately exit Keyboard Layout Studio"
    );

    drop(view);
    vcx.update(|window, _| window.remove_window());
    vcx.run_until_parked();
}

#[gpui::test]
fn keyboard_modified_click_editor_seeds_and_per_app_long_press_resolves_arms(
    cx: &mut gpui::TestAppContext,
) {
    use openlogi_core::binding::{BareModifiers, ClickCount, ModifiedClick, MouseButton};

    let _locale = crate::services::i18n::LOCALE_LOCK.lock().unwrap();
    let (view, vcx) = keys_tab(cx);

    // Select F1 (index 1 on fallback F-row) and open ModifiedClick Power User editor.
    let f1_target = key_slots(None, None)[1].target.clone();
    view.update(vcx, |v, cx| {
        v.select_key(Some(1), cx);
        v.open_editor_for_target(PowerUserKind::ModifiedClick, f1_target.clone(), cx);
    });
    redraw(vcx);

    view.update(vcx, |v, cx| {
        assert_eq!(v.active_editor_kind(), Some(PowerUserKind::ModifiedClick));
        // Default draft starts at Ctrl + Left + Single; switch to Alt+Shift + Middle + Triple.
        v.toggle_modified_click_flag(HoldModifierFlag::Ctrl, cx);
        v.toggle_modified_click_flag(HoldModifierFlag::Alt, cx);
        v.toggle_modified_click_flag(HoldModifierFlag::Shift, cx);
        v.set_modified_click_button(MouseButton::Middle, cx);
        v.set_modified_click_count(ClickCount::Triple, cx);
    });
    redraw(vcx);

    let save_bounds = vcx
        .debug_bounds("key-modclick-save")
        .expect("ModifiedClick save button renders in keyboard inspector");
    vcx.simulate_click(save_bounds.center(), gpui::Modifiers::default());
    redraw(vcx);

    let expected_mods: BareModifiers = "Shift+Alt".parse().expect("valid modifiers");
    let expected_action = Action::ModifiedClick(ModifiedClick::with_count(
        expected_mods,
        MouseButton::Middle,
        ClickCount::Triple,
    ));
    vcx.update(|_, cx| {
        let state = AppState::try_read(cx).expect("AppState installed");
        assert_eq!(
            bound_action(state, &f1_target),
            Some(expected_action.clone())
        );
        assert!(power_user_selected(
            Some(&expected_action),
            PowerUserKind::ModifiedClick
        ));
    });

    // Reopen ModifiedClick on F1: `SyncSlot` must seed `Alt+Shift + Middle + Triple`.
    view.update(vcx, |v, cx| {
        v.open_editor_for_target(PowerUserKind::ModifiedClick, f1_target.clone(), cx);
    });
    redraw(vcx);
    view.read_with(vcx, |v, _| {
        let EditorState::ModifiedClick { draft, seeded, .. } = &v.editor else {
            panic!("expected EditorState::ModifiedClick");
        };
        assert!(*seeded);
        assert!(!draft.ctrl);
        assert!(draft.shift);
        assert!(draft.alt);
        assert!(!draft.win);
        assert_eq!(draft.button, MouseButton::Middle);
        assert_eq!(draft.count, ClickCount::Triple);
    });

    // Install an online HID++ keyboard and verify per-app LongPress resolves both arms
    // in `active_editor_action` when `editing_app().is_some()`.
    vcx.update(|_, cx| {
        let resolver = crate::services::assets::AssetResolver::new();
        let kb_inv = crate::state::tests::fn_lock::keyboard_inventory(true);
        let calc_button = ButtonId::Control(Cid::RIGHT_PAGING);
        let calc_target = KeyTarget::Control(calc_button);
        AppState::global(cx).update(cx, |state, _| {
            let _ = state.refresh_inventories(&[kb_inv], &[], &resolver, &[]);
            let _ = state.commit_binding(calc_button, Action::Copy);
            let _ = state.set_editing_app(Some("exe:code.exe".into()));
            let _ = state.commit_long_press_binding(
                calc_button,
                Action::Paste,
                Action::Screenshot,
                Some(500),
            );
            assert_eq!(
                active_editor_action(state, &calc_target, LongPressArm::Short),
                Some(Action::Paste)
            );
            assert_eq!(
                active_editor_action(state, &calc_target, LongPressArm::Long),
                Some(Action::Screenshot)
            );
        });
    });

    drop(view);
    vcx.update(|window, _| window.remove_window());
    vcx.run_until_parked();
}
