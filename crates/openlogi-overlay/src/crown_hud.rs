//! Non-activating Windows 11 Fluent 2 HUD overlay for the `0x4600 Crown`
//! capacitive touch preview and multi-tool tap cycle.
//!
//! Displays the active tool title, tactile mode or foreground app badge,
//! counter-clockwise and clockwise rotation hints, and a row of cycle indicator
//! dots when `tool_count > 1`.

use gpui::{
    AnyWindowHandle, App, AppContext as _, Bounds, Context, Hsla, IntoElement, ParentElement,
    Render, Size, Styled, Window, WindowBackgroundAppearance, WindowBounds, WindowHandle,
    WindowKind, WindowOptions, div, prelude::FluentBuilder as _, px, svg,
};
use openlogi_core::config::HudOverlaySettings;
use openlogi_ipc::CrownHudPayload;
use openlogi_ui::action_icons::CROWN_ICON;
use openlogi_ui::color::neutral;
use tracing::warn;

use crate::fluent;
use crate::platform::NoticePlacement;

const WIDTH: f32 = 420.0;
const HEIGHT_SINGLE_TOOL: f32 = 90.0;
const HEIGHT_MULTI_TOOL: f32 = 106.0;
const DOT_RADIUS: f32 = 2.0;
const DOT_SIZE: f32 = 4.0;
const ACTIVE_DOT_WIDTH: f32 = 10.0;
const MAX_VISIBLE_DOTS: u8 = 16;
const APP_ID: &str = "openlogi-crown-hud-osd";
const ROTATE_CCW_ICON: &str = "action-icons/rotate-ccw.svg";
const ROTATE_CW_ICON: &str = "action-icons/rotate-cw.svg";

/// Resolve the logical card size for `payload`.
#[must_use]
pub(crate) const fn hud_size(payload: &CrownHudPayload) -> Size<gpui::Pixels> {
    let height = if payload.tool_count > 1 {
        HEIGHT_MULTI_TOOL
    } else {
        HEIGHT_SINGLE_TOOL
    };
    Size {
        width: px(WIDTH),
        height: px(height),
    }
}

/// Catalog key for `ratchet` tactile mode.
#[must_use]
pub(crate) const fn tactile_mode_key(ratchet: bool) -> &'static str {
    if ratchet {
        "crown.mode_ratchet"
    } else {
        "crown.mode_free_spin"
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

fn inactive_dot_fill(dark: bool, opacity_percent: u8) -> Hsla {
    if let Some(hc) = fluent::high_contrast() {
        return Hsla {
            a: 1.0,
            ..hc.gray_text
        };
    }
    let alpha = 0.28 * fluent::content_alpha(opacity_percent);
    if dark {
        neutral(1.0, alpha)
    } else {
        neutral(0.25, alpha)
    }
}

/// Non-activating Fluent 2 HUD view for `0x4600 Crown` capacitive touch preview.
pub(crate) struct CrownHudView {
    payload: CrownHudPayload,
    hud: HudOverlaySettings,
    dark_mode: bool,
}

impl CrownHudView {
    fn render_header_row(
        &self,
        dark: bool,
        opacity: u8,
        accent: Hsla,
        secondary: Hsla,
    ) -> gpui::Div {
        let mode_label = fluent::tr_overlay(tactile_mode_key(self.payload.ratchet));
        let app_badge = self
            .payload
            .app_name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_owned);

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
                            .path(CROWN_ICON)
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
                            .child(self.payload.active_tool_label.clone()),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .flex_none()
                    .gap(px(6.0))
                    .when_some(app_badge, |row, app_name| {
                        row.child(
                            div()
                                .max_w(px(120.0))
                                .truncate()
                                .px(px(6.0))
                                .py(px(1.0))
                                .rounded(px(fluent::CONTROL_RADIUS))
                                .bg(badge_fill(dark, opacity))
                                .border_1()
                                .border_color(fluent::border_for(dark, opacity))
                                .text_xs()
                                .font_weight(fluent::BODY_WEIGHT)
                                .text_color(secondary)
                                .child(app_name),
                        )
                    })
                    .child(
                        div()
                            .flex_none()
                            .px(px(6.0))
                            .py(px(1.0))
                            .rounded(px(fluent::CONTROL_RADIUS))
                            .bg(badge_fill(dark, opacity))
                            .border_1()
                            .border_color(fluent::border_for(dark, opacity))
                            .text_xs()
                            .font_weight(fluent::BODY_WEIGHT)
                            .text_color(secondary)
                            .child(mode_label),
                    ),
            )
    }

    fn render_rotation_hints(&self, secondary: Hsla) -> gpui::Div {
        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .min_w_0()
                    .gap(px(6.0))
                    .child(
                        svg()
                            .path(ROTATE_CCW_ICON)
                            .size(px(14.0))
                            .flex_none()
                            .text_color(secondary),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_xs()
                            .font_weight(fluent::BODY_WEIGHT)
                            .text_color(secondary)
                            .child(self.payload.left_label.clone()),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .min_w_0()
                    .gap(px(6.0))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_xs()
                            .font_weight(fluent::BODY_WEIGHT)
                            .text_color(secondary)
                            .child(self.payload.right_label.clone()),
                    )
                    .child(
                        svg()
                            .path(ROTATE_CW_ICON)
                            .size(px(14.0))
                            .flex_none()
                            .text_color(secondary),
                    ),
            )
    }
}

impl Render for CrownHudView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let opacity = self.hud.opacity_percent;
        let dark = self.dark_mode;
        let size = hud_size(&self.payload);
        let accent = fluent::accent_for(dark, opacity);
        let secondary = fluent::text_secondary_for(dark, opacity);
        let dot_count = self.payload.tool_count.min(MAX_VISIBLE_DOTS);
        let active_dot = if dot_count > 0 {
            self.payload.tool_index.min(dot_count - 1)
        } else {
            0
        };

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
                .child(self.render_header_row(dark, opacity, accent, secondary))
                .child(self.render_rotation_hints(secondary))
                .when(dot_count > 1, |card| {
                    let inactive = inactive_dot_fill(dark, opacity);
                    card.child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_center()
                            .gap(px(5.0))
                            .children((0..dot_count).map(move |idx| {
                                let is_active = idx == active_dot;
                                div()
                                    .w(px(if is_active {
                                        ACTIVE_DOT_WIDTH
                                    } else {
                                        DOT_SIZE
                                    }))
                                    .h(px(DOT_SIZE))
                                    .rounded(px(DOT_RADIUS))
                                    .bg(if is_active { accent } else { inactive })
                            })),
                    )
                }),
        )
    }
}

/// Localized OS window title for the Crown touch preview HUD window.
pub(crate) fn window_title() -> String {
    fluent::tr_overlay("overlay.status_toast_window_title")
}

/// Close any open Crown touch preview HUD window.
pub(crate) fn close_open(cx: &mut App) {
    let open: Vec<WindowHandle<CrownHudView>> = cx
        .windows()
        .iter()
        .filter_map(AnyWindowHandle::downcast::<CrownHudView>)
        .collect();
    for view in open {
        let _ = view.update(cx, |_, window, _| window.remove_window());
    }
}

/// Show `shown`, update the open Crown HUD in place, or close it when `None`.
pub(crate) fn present(cx: &mut App, shown: Option<CrownHudPayload>) {
    let open: Vec<WindowHandle<CrownHudView>> = cx
        .windows()
        .iter()
        .filter_map(AnyWindowHandle::downcast::<CrownHudView>)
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
    crate::dpi_scrub::close_open(cx);
    let hud = crate::hud_config::current();
    let dark_mode = crate::hud_config::is_dark_mode();
    let title = window_title();
    if open.is_empty() {
        open_hud_window(cx, &title, payload, hud, dark_mode);
        return;
    }
    let next_size = hud_size(&payload);
    for view in open {
        let mut layout_changed = false;
        let _ = view.update(cx, |view, window, cx| {
            let prev_size = hud_size(&view.payload);
            window.set_window_title(&title);
            view.payload = payload.clone();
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
    payload: CrownHudPayload,
    hud: HudOverlaySettings,
    dark_mode: bool,
) {
    let size = fluent::with_shadow_inset(hud_size(&payload));
    if cfg!(test) {
        let options = test_window_options(cx, size);
        if let Err(error) = cx.open_window(options, |window, cx| {
            window.set_window_title(title);
            cx.new(|_| CrownHudView {
                payload,
                hud,
                dark_mode,
            })
        }) {
            warn!(%error, "could not open the Crown HUD window");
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
            warn!(%error, "could not locate the Crown HUD display");
            return;
        }
    };
    let Some(options) = placement.openings().into_iter().next() else {
        return;
    };
    let handle = match cx.open_window(options, |window, cx| {
        window.set_window_title(title);
        cx.new(|_| CrownHudView {
            payload,
            hud,
            dark_mode,
        })
    }) {
        Ok(handle) => handle,
        Err(error) => {
            warn!(%error, "could not open the Crown HUD window");
            return;
        }
    };
    let placed = handle
        .update(cx, |_, window, cx| {
            placement.show(window).map(|()| window.bounds_changed(cx))
        })
        .and_then(std::convert::identity);
    if let Err(error) = placed {
        warn!(%error, "could not position the Crown HUD window");
        let _ = handle.update(cx, |_, window, _| window.remove_window());
    }
}

fn reposition_hud_window(
    cx: &mut App,
    handle: WindowHandle<CrownHudView>,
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

    fn sample_payload(tool_index: u8, tool_count: u8, ratchet: bool) -> CrownHudPayload {
        CrownHudPayload {
            app_name: Some("Photoshop".to_owned()),
            active_tool_label: "Brush size".to_owned(),
            tool_index,
            tool_count,
            left_label: "Decrease".to_owned(),
            right_label: "Increase".to_owned(),
            ratchet,
        }
    }

    #[test]
    fn crown_hud_icons_and_tactile_keys_resolve() {
        assert!(openlogi_ui::action_icons::embedded_icon(CROWN_ICON).is_some());
        assert!(openlogi_ui::action_icons::embedded_icon(ROTATE_CCW_ICON).is_some());
        assert!(openlogi_ui::action_icons::embedded_icon(ROTATE_CW_ICON).is_some());
        for ratchet in [true, false] {
            let key = tactile_mode_key(ratchet);
            assert_ne!(rust_i18n::t!(key, locale = "en"), key);
        }
    }

    #[test]
    fn hud_size_expands_when_multiple_cycle_tools_are_configured() {
        let single = hud_size(&sample_payload(0, 1, true));
        let multi = hud_size(&sample_payload(1, 3, false));
        assert_eq!(single.width, px(WIDTH));
        assert_eq!(single.height, px(HEIGHT_SINGLE_TOOL));
        assert_eq!(multi.width, px(WIDTH));
        assert_eq!(multi.height, px(HEIGHT_MULTI_TOOL));
    }

    fn shown_tools(cx: &mut gpui::TestAppContext) -> Vec<(String, u8, u8)> {
        cx.update(|cx| {
            cx.windows()
                .iter()
                .filter_map(AnyWindowHandle::downcast::<CrownHudView>)
                .filter_map(|window| {
                    window.read(cx).ok().map(|view| {
                        (
                            view.payload.active_tool_label.clone(),
                            view.payload.tool_index,
                            view.payload.tool_count,
                        )
                    })
                })
                .collect()
        })
    }

    #[gpui::test]
    fn crown_hud_opens_cycles_in_place_and_closes(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| present(cx, None));
        assert!(shown_tools(cx).is_empty());

        cx.update(|cx| present(cx, Some(sample_payload(0, 3, false))));
        assert_eq!(shown_tools(cx), [("Brush size".to_owned(), 0, 3)]);

        let mut next = sample_payload(1, 3, true);
        next.active_tool_label = "Zoom".to_owned();
        cx.update(|cx| present(cx, Some(next)));
        cx.run_until_parked();
        assert_eq!(shown_tools(cx), [("Zoom".to_owned(), 1, 3)]);

        cx.update(|cx| present(cx, None));
        cx.run_until_parked();
        assert!(shown_tools(cx).is_empty());
    }
}
