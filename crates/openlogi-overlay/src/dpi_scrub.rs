//! Non-activating Windows 11 Fluent 2 HUD overlay for interactive hold-and-move
//! DPI scrubbing and preset slot switching.
//!
//! The agent owns the sensor range, preset slots, and dismissal timer
//! ([`openlogi_ipc::DpiScrubObservation`]); this module renders the live
//! readout, active preset badge, slider track with `Speed 1` / `Speed 2` preset
//! markers, and scrub hint caption.

use gpui::{
    AnyWindowHandle, App, AppContext as _, Bounds, Context, Hsla, IntoElement, ParentElement,
    Render, Size, Styled, Window, WindowBackgroundAppearance, WindowBounds, WindowHandle,
    WindowKind, WindowOptions, div, prelude::FluentBuilder as _, px, svg,
};
use openlogi_core::config::HudOverlaySettings;
use openlogi_ipc::{DpiScrubPayload, DpiScrubUnit};
use openlogi_ui::color::neutral;
use tracing::warn;

use crate::fluent;
use crate::platform::NoticePlacement;

const WIDTH: f32 = 420.0;
const HEIGHT_COMPACT: f32 = 92.0;
const HEIGHT_SCRUBBING: f32 = 112.0;
const TRACK_WIDTH: f32 = 380.0;
const TRACK_CONTAINER_HEIGHT: f32 = 12.0;
const THUMB_SIZE: f32 = 8.0;
const MARKER_WIDTH: f32 = 2.0;
const MARKER_HEIGHT: f32 = 10.0;
const APP_ID: &str = "openlogi-dpi-scrub-osd";
const GAUGE_ICON: &str = "action-icons/gauge.svg";

/// Resolve the logical card dimensions for `payload`.
#[must_use]
pub(crate) const fn hud_size(payload: &DpiScrubPayload) -> Size<gpui::Pixels> {
    let height = if payload.scrubbing {
        HEIGHT_SCRUBBING
    } else {
        HEIGHT_COMPACT
    };
    Size {
        width: px(WIDTH),
        height: px(height),
    }
}

/// Normalize `dpi` into `[0.0, 1.0]` across `[min_dpi, max_dpi]`.
#[must_use]
pub(crate) fn dpi_fraction(dpi: u16, min_dpi: u16, max_dpi: u16) -> f32 {
    if max_dpi <= min_dpi {
        return 0.0;
    }
    let clamped = dpi.clamp(min_dpi, max_dpi);
    f32::from(clamped - min_dpi) / f32::from(max_dpi - min_dpi)
}

/// Localized label for `active_slot` (`0` = Speed 1, `1` = Speed 2).
#[must_use]
pub(crate) fn slot_badge_label(active_slot: u8) -> String {
    match active_slot {
        0 => fluent::tr_overlay("pointer.dpi_speed_1"),
        1 => fluent::tr_overlay("pointer.dpi_speed_2"),
        other => format!("#{}", u16::from(other) + 1),
    }
}

/// Format the live value readout according to `unit`.
#[must_use]
pub(crate) fn format_readout(value: u16, unit: DpiScrubUnit) -> String {
    match unit {
        DpiScrubUnit::Dpi => format!("{value} DPI"),
        DpiScrubUnit::PointerSpeedPercent => fluent::tr_overlay_with(
            "classic_secrets.pointer_speed_unit_percent",
            &[("value", &value.to_string())],
        ),
    }
}

/// Localized preset slot badge for `payload` and `unit`.
#[must_use]
pub(crate) fn slot_badge_for_unit(payload: &DpiScrubPayload, unit: DpiScrubUnit) -> String {
    let base = slot_badge_label(payload.active_slot);
    match unit {
        DpiScrubUnit::Dpi => base,
        DpiScrubUnit::PointerSpeedPercent => {
            let preset_pct = match payload.active_slot {
                0 => Some(payload.slot_1_dpi),
                1 => Some(payload.slot_2_dpi),
                _ => None,
            };
            if let Some(pct) = preset_pct {
                format!("{base} ({pct}%)")
            } else {
                base
            }
        }
    }
}

fn badge_fill(dark: bool, opacity_percent: u8) -> Hsla {
    if let Some(hc) = fluent::high_contrast() {
        return Hsla { a: 1.0, ..hc.window };
    }
    let alpha = 0.08 * (f32::from(opacity_percent.clamp(30, 100)) / 100.0);
    if dark {
        neutral(1.0, alpha)
    } else {
        neutral(0.0, alpha * 0.75)
    }
}

fn marker_fill(dark: bool, opacity_percent: u8) -> Hsla {
    if let Some(hc) = fluent::high_contrast() {
        return Hsla {
            a: 1.0,
            ..hc.window_text
        };
    }
    let alpha = 0.45 * fluent::content_alpha(opacity_percent);
    if dark {
        neutral(1.0, alpha)
    } else {
        neutral(0.25, alpha)
    }
}

/// Non-activating Fluent 2 HUD view for interactive DPI scrubbing.
pub(crate) struct DpiScrubView {
    payload: DpiScrubPayload,
    unit: DpiScrubUnit,
    hud: HudOverlaySettings,
    dark_mode: bool,
}

impl DpiScrubView {
    fn render_slider_track(&self, dark: bool, opacity: u8, accent: Hsla) -> gpui::Div {
        let current_ratio = dpi_fraction(
            self.payload.current_dpi,
            self.payload.min_dpi,
            self.payload.max_dpi,
        );
        let slot_1_ratio = dpi_fraction(
            self.payload.slot_1_dpi,
            self.payload.min_dpi,
            self.payload.max_dpi,
        );
        let slot_2_ratio = dpi_fraction(
            self.payload.slot_2_dpi,
            self.payload.min_dpi,
            self.payload.max_dpi,
        );
        let fill_width = (TRACK_WIDTH * current_ratio).clamp(0.0, TRACK_WIDTH);
        let slot_1_x =
            (TRACK_WIDTH * slot_1_ratio - MARKER_WIDTH * 0.5).clamp(0.0, TRACK_WIDTH - MARKER_WIDTH);
        let slot_2_x =
            (TRACK_WIDTH * slot_2_ratio - MARKER_WIDTH * 0.5).clamp(0.0, TRACK_WIDTH - MARKER_WIDTH);
        let thumb_x =
            (TRACK_WIDTH * current_ratio - THUMB_SIZE * 0.5).clamp(0.0, TRACK_WIDTH - THUMB_SIZE);
        let track_top = (TRACK_CONTAINER_HEIGHT - fluent::PROGRESS_TRACK_HEIGHT) * 0.5;
        let marker_top = (TRACK_CONTAINER_HEIGHT - MARKER_HEIGHT) * 0.5;
        let thumb_top = (TRACK_CONTAINER_HEIGHT - THUMB_SIZE) * 0.5;

        div()
            .relative()
            .w(px(TRACK_WIDTH))
            .h(px(TRACK_CONTAINER_HEIGHT))
            .child(
                div()
                    .absolute()
                    .left(px(0.0))
                    .top(px(track_top))
                    .w(px(TRACK_WIDTH))
                    .h(px(fluent::PROGRESS_TRACK_HEIGHT))
                    .rounded(px(fluent::PROGRESS_TRACK_RADIUS))
                    .bg(fluent::progress_track_for(dark, opacity))
                    .child(
                        div()
                            .h_full()
                            .w(px(fill_width))
                            .rounded(px(fluent::PROGRESS_TRACK_RADIUS))
                            .bg(accent),
                    ),
            )
            .child(
                div()
                    .absolute()
                    .left(px(slot_1_x))
                    .top(px(marker_top))
                    .w(px(MARKER_WIDTH))
                    .h(px(MARKER_HEIGHT))
                    .rounded(px(1.0))
                    .bg(marker_fill(dark, opacity)),
            )
            .when(self.payload.slot_2_dpi != self.payload.slot_1_dpi, |bar| {
                bar.child(
                    div()
                        .absolute()
                        .left(px(slot_2_x))
                        .top(px(marker_top))
                        .w(px(MARKER_WIDTH))
                        .h(px(MARKER_HEIGHT))
                        .rounded(px(1.0))
                        .bg(marker_fill(dark, opacity)),
                )
            })
            .child(
                div()
                    .absolute()
                    .left(px(thumb_x))
                    .top(px(thumb_top))
                    .size(px(THUMB_SIZE))
                    .rounded(px(fluent::CONTROL_RADIUS))
                    .bg(accent),
            )
    }
}

impl Render for DpiScrubView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let opacity = self.hud.opacity_percent;
        let dark = self.dark_mode;
        let size = hud_size(&self.payload);
        let accent = fluent::accent_for(dark, opacity);
        let readout = format_readout(self.payload.current_dpi, self.unit);
        let badge = slot_badge_for_unit(&self.payload, self.unit);

        div().size_full().p(px(fluent::STACK_INSET)).child(
            fluent::apply_overlay_font(div())
                .flex()
                .flex_col()
                .justify_center()
                .gap(px(8.0))
                .w(size.width)
                .h(size.height)
                .px(px(20.0))
                .rounded(px(fluent::OVERLAY_RADIUS))
                .bg(fluent::surface_for(dark, opacity))
                .border_1()
                .border_color(fluent::border_for(dark, opacity))
                .shadow(fluent::card_shadow(dark))
                .text_color(fluent::text_primary_for(dark, opacity))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(10.0))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .min_w_0()
                                .gap(px(8.0))
                                .child(
                                    svg()
                                        .path(GAUGE_ICON)
                                        .size(px(18.0))
                                        .flex_none()
                                        .text_color(accent),
                                )
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_sm()
                                        .font_weight(fluent::TITLE_WEIGHT)
                                        .child(self.payload.device_name.clone()),
                                )
                                .child(
                                    div()
                                        .flex_none()
                                        .max_w(px(164.0))
                                        .truncate()
                                        .px(px(6.0))
                                        .py(px(1.0))
                                        .rounded(px(fluent::CONTROL_RADIUS))
                                        .bg(badge_fill(dark, opacity))
                                        .border_1()
                                        .border_color(fluent::border_for(dark, opacity))
                                        .text_xs()
                                        .font_weight(fluent::BODY_WEIGHT)
                                        .text_color(fluent::text_secondary_for(dark, opacity))
                                        .child(badge),
                                ),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_sm()
                                .font_weight(fluent::TITLE_WEIGHT)
                                .child(readout),
                        ),
                )
                .child(self.render_slider_track(dark, opacity, accent))
                .when(self.payload.scrubbing, |card| {
                    card.child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_xs()
                            .font_weight(fluent::BODY_WEIGHT)
                            .text_color(fluent::text_secondary_for(dark, opacity))
                            .child(fluent::tr_overlay("pointer.dpi_scrub_hint")),
                    )
                }),
        )
    }
}

/// Localized OS window title for the interactive DPI scrub HUD window.
pub(crate) fn window_title() -> String {
    fluent::tr_overlay("overlay.status_toast_window_title")
}

/// Close any open interactive DPI scrub HUD window.
pub(crate) fn close_open(cx: &mut App) {
    let open: Vec<WindowHandle<DpiScrubView>> = cx
        .windows()
        .iter()
        .filter_map(AnyWindowHandle::downcast::<DpiScrubView>)
        .collect();
    for view in open {
        let _ = view.update(cx, |_, window, _| window.remove_window());
    }
}

/// Show `shown`, update the open DPI scrub HUD in place, or close it when `None`.
pub(crate) fn present(cx: &mut App, shown: Option<DpiScrubPayload>, unit: DpiScrubUnit) {
    let open: Vec<WindowHandle<DpiScrubView>> = cx
        .windows()
        .iter()
        .filter_map(AnyWindowHandle::downcast::<DpiScrubView>)
        .collect();
    let Some(payload) = shown else {
        for view in open {
            let _ = view.update(cx, |_, window, _| window.remove_window());
        }
        return;
    };
    crate::lock_key::close_open(cx);
    crate::smooth_scroll::close_open(cx);
    crate::status_toast::close_open(cx);
    crate::crown_hud::close_open(cx);
    let hud = crate::hud_config::current();
    let dark_mode = crate::hud_config::is_dark_mode();
    let title = window_title();
    if open.is_empty() {
        open_hud_window(cx, &title, payload, unit, hud, dark_mode);
        return;
    }
    let next_size = hud_size(&payload);
    for view in open {
        let mut layout_changed = false;
        let _ = view.update(cx, |view, window, cx| {
            let prev_size = hud_size(&view.payload);
            window.set_window_title(&title);
            view.payload = payload.clone();
            view.unit = unit;
            view.dark_mode = dark_mode;
            if view.hud != hud || prev_size != next_size {
                view.hud = hud;
                layout_changed = true;
            }
            cx.notify();
        });
        if layout_changed && !cfg!(test) {
            reposition_hud_window(cx, view, next_size, hud);
        }
    }
}

fn open_hud_window(
    cx: &mut App,
    title: &str,
    payload: DpiScrubPayload,
    unit: DpiScrubUnit,
    hud: HudOverlaySettings,
    dark_mode: bool,
) {
    let size = fluent::with_shadow_inset(hud_size(&payload));
    if cfg!(test) {
        let options = test_window_options(cx, size);
        if let Err(error) = cx.open_window(options, |window, cx| {
            window.set_window_title(title);
            cx.new(|_| DpiScrubView {
                payload,
                unit,
                hud,
                dark_mode,
            })
        }) {
            warn!(%error, "could not open the DPI scrub HUD window");
        }
        return;
    }
    #[cfg_attr(
        windows,
        expect(
            unused_mut,
            reason = "only the macOS and Linux placements drain their openings"
        )
    )]
    let mut placement = match NoticePlacement::capture_hud(
        cx,
        size,
        Some(APP_ID),
        hud,
        fluent::STACK_INSET,
        true,
    ) {
        Ok(placement) => placement,
        Err(error) => {
            warn!(%error, "could not locate the DPI scrub HUD display");
            return;
        }
    };
    let Some(options) = placement.openings().into_iter().next() else {
        return;
    };
    let handle = match cx.open_window(options, |window, cx| {
        window.set_window_title(title);
        cx.new(|_| DpiScrubView {
            payload,
            unit,
            hud,
            dark_mode,
        })
    }) {
        Ok(handle) => handle,
        Err(error) => {
            warn!(%error, "could not open the DPI scrub HUD window");
            return;
        }
    };
    let placed = handle
        .update(cx, |_, window, cx| {
            placement.show(window).map(|()| window.bounds_changed(cx))
        })
        .and_then(std::convert::identity);
    if let Err(error) = placed {
        warn!(%error, "could not position the DPI scrub HUD window");
        let _ = handle.update(cx, |_, window, _| window.remove_window());
    }
}

fn reposition_hud_window(
    cx: &mut App,
    handle: WindowHandle<DpiScrubView>,
    size: Size<gpui::Pixels>,
    hud: HudOverlaySettings,
) {
    let Ok(placement) = NoticePlacement::capture_hud(
        cx,
        fluent::with_shadow_inset(size),
        Some(APP_ID),
        hud,
        fluent::STACK_INSET,
        true,
    ) else {
        return;
    };
    let _ = handle.update(cx, |_, window, cx| {
        let _ = placement
            .reposition(window)
            .map(|()| window.bounds_changed(cx));
    });
}

fn test_window_options(cx: &mut App, size: Size<gpui::Pixels>) -> WindowOptions {
    let bounds = Bounds::centered(None, size, cx);
    WindowOptions {
        titlebar: None,
        focus: false,
        show: true,
        kind: WindowKind::PopUp,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        window_background: WindowBackgroundAppearance::Transparent,
        app_id: Some(APP_ID.to_owned()),
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        ..WindowOptions::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_payload(scrubbing: bool, current_dpi: u16, active_slot: u8) -> DpiScrubPayload {
        DpiScrubPayload {
            device_name: "MX Master 3S".to_owned(),
            active_slot,
            slot_1_dpi: 1000,
            slot_2_dpi: 2400,
            current_dpi,
            min_dpi: 200,
            max_dpi: 8000,
            step_dpi: 50,
            scrubbing,
        }
    }

    #[test]
    fn dpi_fraction_clamps_and_normalizes_range() {
        assert!((dpi_fraction(200, 200, 8200) - 0.0).abs() < 1e-6);
        assert!((dpi_fraction(4200, 200, 8200) - 0.5).abs() < 1e-6);
        assert!((dpi_fraction(8200, 200, 8200) - 1.0).abs() < 1e-6);
        assert!((dpi_fraction(100, 200, 8200) - 0.0).abs() < 1e-6);
        assert!((dpi_fraction(9000, 200, 8200) - 1.0).abs() < 1e-6);
        assert!((dpi_fraction(1000, 1000, 1000) - 0.0).abs() < 1e-6);
    }

    #[test]
    fn slot_badges_and_scrub_hint_resolve_in_catalog() {
        let _lock = crate::tests::LOCALE_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        rust_i18n::set_locale("en");
        assert_ne!(slot_badge_label(0), "pointer.dpi_speed_1");
        assert_ne!(slot_badge_label(1), "pointer.dpi_speed_2");
        assert_eq!(slot_badge_label(2), "#3");
        assert_ne!(
            rust_i18n::t!("pointer.dpi_scrub_hint", locale = "en"),
            "pointer.dpi_scrub_hint"
        );
        assert!(openlogi_ui::action_icons::embedded_icon(GAUGE_ICON).is_some());
    }

    #[test]
    fn hud_size_expands_when_scrubbing_hint_is_active() {
        let compact = hud_size(&sample_payload(false, 1000, 0));
        let scrubbing = hud_size(&sample_payload(true, 1600, 1));
        assert_eq!(compact.width, px(WIDTH));
        assert_eq!(compact.height, px(HEIGHT_COMPACT));
        assert_eq!(scrubbing.width, px(WIDTH));
        assert_eq!(scrubbing.height, px(HEIGHT_SCRUBBING));
    }

    fn shown_dpis(cx: &mut gpui::TestAppContext) -> Vec<(u16, u8, bool, DpiScrubUnit)> {
        cx.update(|cx| {
            cx.windows()
                .iter()
                .filter_map(AnyWindowHandle::downcast::<DpiScrubView>)
                .filter_map(|window| {
                    window.read(cx).ok().map(|view| {
                        (
                            view.payload.current_dpi,
                            view.payload.active_slot,
                            view.payload.scrubbing,
                            view.unit,
                        )
                    })
                })
                .collect()
        })
    }

    #[test]
    fn pointer_speed_percent_formats_localized_percentage_while_dpi_stays_unchanged() {
        let _lock = crate::tests::LOCALE_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        openlogi_core::locale::activate(Some("en"));
        assert_eq!(format_readout(1600, DpiScrubUnit::Dpi), "1600 DPI");
        let speed_readout = format_readout(65, DpiScrubUnit::PointerSpeedPercent);
        assert_eq!(speed_readout, "65% speed");

        let mut trackball = sample_payload(false, 65, 0);
        trackball.slot_1_dpi = 35;
        trackball.slot_2_dpi = 75;
        assert_eq!(slot_badge_for_unit(&trackball, DpiScrubUnit::Dpi), "Speed 1");
        assert_eq!(
            slot_badge_for_unit(&trackball, DpiScrubUnit::PointerSpeedPercent),
            "Speed 1 (35%)"
        );
        trackball.active_slot = 1;
        assert_eq!(
            slot_badge_for_unit(&trackball, DpiScrubUnit::PointerSpeedPercent),
            "Speed 2 (75%)"
        );
    }

    #[gpui::test]
    fn dpi_scrub_hud_opens_updates_in_place_and_closes(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| present(cx, None, DpiScrubUnit::Dpi));
        assert!(shown_dpis(cx).is_empty());

        cx.update(|cx| present(cx, Some(sample_payload(false, 1000, 0)), DpiScrubUnit::Dpi));
        assert_eq!(shown_dpis(cx), [(1000, 0, false, DpiScrubUnit::Dpi)]);

        cx.update(|cx| {
            present(
                cx,
                Some(sample_payload(true, 60, 1)),
                DpiScrubUnit::PointerSpeedPercent,
            );
        });
        cx.run_until_parked();
        assert_eq!(
            shown_dpis(cx),
            [(60, 1, true, DpiScrubUnit::PointerSpeedPercent)]
        );

        cx.update(|cx| present(cx, None, DpiScrubUnit::Dpi));
        cx.run_until_parked();
        assert!(shown_dpis(cx).is_empty());
    }
}
