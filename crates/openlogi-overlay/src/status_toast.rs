//! Unified transient status toast overlay: renders built-in status events
//! (DPI, precision mode, wheel mode, device connections, profiles, Easy-Switch,
//! Flow) and Advanced Mode custom popup rules.
//!
//! The agent decides what shows and for how long
//! ([`openlogi_ipc::StatusToastObservation`]); this module only draws it.

use gpui::{
    AnyWindowHandle, App, AppContext as _, Bounds, Context, Hsla, IntoElement, ParentElement,
    Render, Size, Styled, Window, WindowBackgroundAppearance, WindowBounds, WindowHandle,
    WindowKind, WindowOptions, div, prelude::FluentBuilder as _, px, svg,
};
use openlogi_core::config::HudOverlaySettings;
use openlogi_ipc::{StatusToastAccent, StatusToastIcon, StatusToastPayload};
use tracing::warn;

use crate::fluent;
use crate::platform::NoticePlacement;

const WIDTH_SINGLE: f32 = 360.0;
const HEIGHT_SINGLE: f32 = 72.0;
const WIDTH_DETAIL: f32 = 380.0;
const HEIGHT_DETAIL: f32 = 84.0;
const APP_ID: &str = "openlogi-status-toast";

/// Resolve the embedded `action-icons/*.svg` path for `icon`.
#[must_use]
pub(crate) const fn icon_path(icon: StatusToastIcon) -> &'static str {
    match icon {
        StatusToastIcon::SmoothScroll => "action-icons/mouse.svg",
        StatusToastIcon::Dpi => "action-icons/gauge.svg",
        StatusToastIcon::WheelMode => "action-icons/refresh-cw.svg",
        StatusToastIcon::Device => "action-icons/bolt.svg",
        StatusToastIcon::Profile => "action-icons/layers.svg",
        StatusToastIcon::HostSwitch => "action-icons/arrow-left-right.svg",
        StatusToastIcon::Battery => "action-icons/battery-low.svg",
        StatusToastIcon::LockKey => "action-icons/keyboard.svg",
        StatusToastIcon::Backlight => "action-icons/star.svg",
        StatusToastIcon::Bell => "action-icons/bell.svg",
        StatusToastIcon::Microphone => "action-icons/volume-2.svg",
        StatusToastIcon::MicrophoneOff => "action-icons/volume-x.svg",
    }
}

/// Resolve the logical card size for `payload`.
#[must_use]
pub(crate) const fn toast_size(payload: &StatusToastPayload) -> Size<gpui::Pixels> {
    if payload.subtitle.is_some() {
        Size {
            width: px(WIDTH_DETAIL),
            height: px(HEIGHT_DETAIL),
        }
    } else {
        Size {
            width: px(WIDTH_SINGLE),
            height: px(HEIGHT_SINGLE),
        }
    }
}

/// Resolve the Fluent 2 glyph color for `accent` and `active` state.
#[must_use]
fn glyph_color(accent: StatusToastAccent, active: bool, dark: bool, opacity: u8) -> Hsla {
    match accent {
        StatusToastAccent::Neutral => {
            if active {
                fluent::text_primary_for(dark, opacity)
            } else {
                fluent::inactive_glyph_for(dark, opacity)
            }
        }
        StatusToastAccent::Accent => {
            if active {
                fluent::accent_for(dark, opacity)
            } else {
                fluent::inactive_glyph_for(dark, opacity)
            }
        }
        StatusToastAccent::Success => {
            if let Some(hc) = fluent::high_contrast() {
                return Hsla {
                    a: 1.0,
                    ..hc.highlight
                };
            }
            Hsla {
                h: 142.0 / 360.0,
                s: 0.64,
                l: if dark { 0.56 } else { 0.38 },
                a: fluent::content_alpha(opacity),
            }
        }
        StatusToastAccent::Caution => {
            if let Some(hc) = fluent::high_contrast() {
                return Hsla {
                    a: 1.0,
                    ..hc.highlight
                };
            }
            Hsla {
                h: 38.0 / 360.0,
                s: 0.92,
                l: if dark { 0.56 } else { 0.42 },
                a: fluent::content_alpha(opacity),
            }
        }
        StatusToastAccent::Critical => {
            if let Some(hc) = fluent::high_contrast() {
                return Hsla {
                    a: 1.0,
                    ..hc.highlight
                };
            }
            Hsla {
                h: 4.0 / 360.0,
                s: 0.82,
                l: if dark { 0.62 } else { 0.48 },
                a: fluent::content_alpha(opacity),
            }
        }
    }
}

/// The transient status toast window's view.
pub(crate) struct StatusToastView {
    payload: StatusToastPayload,
    hud: HudOverlaySettings,
    dark_mode: bool,
}

impl Render for StatusToastView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let opacity = self.hud.opacity_percent;
        let dark = self.dark_mode;
        let size = toast_size(&self.payload);
        let glyph = glyph_color(self.payload.accent, self.payload.active, dark, opacity);
        let has_subtitle = self.payload.subtitle.is_some();

        div().size_full().p(px(fluent::STACK_INSET)).child(
            fluent::apply_overlay_font(div())
                .flex()
                .flex_row()
                .items_center()
                .when(!has_subtitle, gpui::Styled::justify_center)
                .gap(px(12.0))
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
                    svg()
                        .path(icon_path(self.payload.icon))
                        .size(px(24.0))
                        .flex_none()
                        .text_color(glyph),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .min_w_0()
                        .gap(px(2.0))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_sm()
                                .font_weight(fluent::TITLE_WEIGHT)
                                .child(self.payload.title.clone()),
                        )
                        .when_some(self.payload.subtitle.clone(), |col, subtitle| {
                            col.child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_xs()
                                    .font_weight(fluent::BODY_WEIGHT)
                                    .text_color(fluent::text_secondary_for(dark, opacity))
                                    .child(subtitle),
                            )
                        }),
                ),
        )
    }
}

/// Localized OS window title for the status toast window.
pub(crate) fn window_title() -> String {
    rust_i18n::t!("overlay.status_toast_window_title").into_owned()
}

/// Close any open status toast window (e.g. when another transient indicator
/// takes the shared HUD anchor).
pub(crate) fn close_open(cx: &mut App) {
    let open: Vec<WindowHandle<StatusToastView>> = cx
        .windows()
        .iter()
        .filter_map(AnyWindowHandle::downcast::<StatusToastView>)
        .collect();
    for view in open {
        let _ = view.update(cx, |_, window, _| window.remove_window());
    }
}

/// Show `shown`, or close the toast when `None`.
///
/// Updates an already-open toast in place and repositions it whenever the HUD
/// layout settings or card dimensions change.
pub(crate) fn present(cx: &mut App, shown: Option<StatusToastPayload>) {
    let open: Vec<WindowHandle<StatusToastView>> = cx
        .windows()
        .iter()
        .filter_map(AnyWindowHandle::downcast::<StatusToastView>)
        .collect();
    let Some(payload) = shown else {
        for view in open {
            let _ = view.update(cx, |_, window, _| window.remove_window());
        }
        return;
    };
    crate::lock_key::close_open(cx);
    crate::smooth_scroll::close_open(cx);
    crate::dpi_scrub::close_open(cx);
    crate::crown_hud::close_open(cx);
    let hud = crate::hud_config::current();
    let dark_mode = crate::hud_config::is_dark_mode();
    let title = window_title();
    if open.is_empty() {
        open_toast_window(cx, &title, payload, hud, dark_mode);
        return;
    }
    let next_size = toast_size(&payload);
    for view in open {
        let mut layout_changed = false;
        let _ = view.update(cx, |view, window, cx| {
            let prev_size = toast_size(&view.payload);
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
            reposition_toast_window(cx, view, next_size, hud);
        }
    }
}

fn open_toast_window(
    cx: &mut App,
    title: &str,
    payload: StatusToastPayload,
    hud: HudOverlaySettings,
    dark_mode: bool,
) {
    let size = fluent::with_shadow_inset(toast_size(&payload));
    if cfg!(test) {
        let options = test_window_options(cx, size);
        if let Err(error) = cx.open_window(options, |window, cx| {
            window.set_window_title(title);
            cx.new(|_| StatusToastView {
                payload,
                hud,
                dark_mode,
            })
        }) {
            warn!(%error, "could not open the status toast window");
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
            warn!(%error, "could not locate the status toast display");
            return;
        }
    };
    let Some(options) = placement.openings().into_iter().next() else {
        return;
    };
    let handle = match cx.open_window(options, |window, cx| {
        window.set_window_title(title);
        cx.new(|_| StatusToastView {
            payload,
            hud,
            dark_mode,
        })
    }) {
        Ok(handle) => handle,
        Err(error) => {
            warn!(%error, "could not open the status toast window");
            return;
        }
    };
    let placed = handle
        .update(cx, |_, window, cx| {
            placement.show(window).map(|()| window.bounds_changed(cx))
        })
        .and_then(std::convert::identity);
    if let Err(error) = placed {
        warn!(%error, "could not position the status toast window");
        let _ = handle.update(cx, |_, window, _| window.remove_window());
    }
}

fn reposition_toast_window(
    cx: &mut App,
    handle: WindowHandle<StatusToastView>,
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

    fn sample_payload(subtitle: Option<&str>) -> StatusToastPayload {
        StatusToastPayload {
            icon: StatusToastIcon::Dpi,
            active: true,
            title: "MX Master 3S: 1600 DPI".to_owned(),
            subtitle: subtitle.map(str::to_owned),
            accent: StatusToastAccent::Accent,
        }
    }

    #[test]
    fn every_status_toast_icon_resolves_to_an_embedded_svg() {
        const ALL: [StatusToastIcon; 12] = [
            StatusToastIcon::SmoothScroll,
            StatusToastIcon::Dpi,
            StatusToastIcon::WheelMode,
            StatusToastIcon::Device,
            StatusToastIcon::Profile,
            StatusToastIcon::HostSwitch,
            StatusToastIcon::Battery,
            StatusToastIcon::LockKey,
            StatusToastIcon::Backlight,
            StatusToastIcon::Bell,
            StatusToastIcon::Microphone,
            StatusToastIcon::MicrophoneOff,
        ];
        for icon in ALL {
            let path = icon_path(icon);
            assert!(
                openlogi_ui::action_icons::embedded_icon(path).is_some(),
                "missing embedded icon for {icon:?} at {path}"
            );
        }
    }

    #[test]
    fn toast_size_expands_for_subtitle() {
        let single = toast_size(&sample_payload(None));
        let detail = toast_size(&sample_payload(Some("Preset 2")));
        assert_eq!(single.width, px(WIDTH_SINGLE));
        assert_eq!(single.height, px(HEIGHT_SINGLE));
        assert_eq!(detail.width, px(WIDTH_DETAIL));
        assert_eq!(detail.height, px(HEIGHT_DETAIL));
    }

    fn shown_titles(cx: &mut gpui::TestAppContext) -> Vec<String> {
        cx.update(|cx| {
            cx.windows()
                .iter()
                .filter_map(AnyWindowHandle::downcast::<StatusToastView>)
                .filter_map(|window| window.read(cx).ok().map(|view| view.payload.title.clone()))
                .collect()
        })
    }

    #[gpui::test]
    fn status_toast_opens_updates_in_place_and_closes(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| present(cx, None));
        assert!(shown_titles(cx).is_empty());

        cx.update(|cx| present(cx, Some(sample_payload(None))));
        assert_eq!(shown_titles(cx), ["MX Master 3S: 1600 DPI"]);

        let mut next = sample_payload(Some("Precision mode"));
        next.title = "Precision mode: On".to_owned();
        cx.update(|cx| present(cx, Some(next)));
        cx.run_until_parked();
        assert_eq!(shown_titles(cx), ["Precision mode: On"]);

        cx.update(|cx| present(cx, None));
        cx.run_until_parked();
        assert!(shown_titles(cx).is_empty());
    }
}
