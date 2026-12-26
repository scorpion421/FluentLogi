//! Compact transient smooth-scrolling indicator: "Smooth scrolling: On" or
//! "Smooth scrolling: Off", shown when toggled via global hotkey or action.
//!
//! The agent decides what shows and for how long
//! ([`openlogi_ipc::SmoothScrollObservation`]); this module only draws it.

use gpui::{
    AnyWindowHandle, App, AppContext as _, Context, Hsla, IntoElement, ParentElement, Render, Size,
    Styled, Window, WindowHandle, div, px, svg,
};
#[cfg(any(not(target_os = "windows"), test))]
use gpui::{Bounds, WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions};
use openlogi_core::config::HudOverlaySettings;
use openlogi_ui::action_icons::SMOOTH_SCROLL_ICON;
use openlogi_ui::color::{self, neutral};
use tracing::warn;

use crate::fluent;
#[cfg(all(target_os = "windows", not(test)))]
use crate::platform::NoticePlacement;

/// Wide enough for the longest translated title on one line.
const WIDTH: f32 = 360.0;
const HEIGHT: f32 = 72.0;

/// The glyph color when smooth scrolling is off.
const RELEASED: Hsla = neutral(0.60, 1.0);

/// The catalog key for the text that announces `enabled`.
pub(crate) const fn title_key(enabled: bool) -> &'static str {
    if enabled {
        "overlay.smooth_scroll_on"
    } else {
        "overlay.smooth_scroll_off"
    }
}

fn glyph_colour(enabled: bool) -> Hsla {
    if enabled { color::accent() } else { RELEASED }
}

/// The indicator window's view: the latest smooth-scrolling toggle state.
pub(crate) struct SmoothScrollView {
    enabled: bool,
    hud: HudOverlaySettings,
}

impl Render for SmoothScrollView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let opacity = self.hud.opacity_percent;
        let glyph = Hsla {
            a: fluent::content_alpha(opacity),
            ..glyph_colour(self.enabled)
        };
        fluent::apply_overlay_font(div())
            .flex()
            .flex_row()
            .items_center()
            .justify_center()
            .gap(px(12.0))
            .w(px(WIDTH))
            .h(px(HEIGHT))
            .px(px(20.0))
            .rounded(px(fluent::OVERLAY_RADIUS))
            .bg(fluent::surface_dark(opacity))
            .border_1()
            .border_color(fluent::border_dark(opacity))
            .text_color(fluent::text_primary_dark(opacity))
            .child(
                svg()
                    .path(SMOOTH_SCROLL_ICON)
                    .size(px(24.0))
                    .flex_none()
                    .text_color(glyph),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_sm()
                    .font_weight(fluent::TITLE_WEIGHT)
                    .child(rust_i18n::t!(title_key(self.enabled)).into_owned()),
            )
    }
}

/// Localized OS window title for the smooth-scrolling indicator window.
pub(crate) fn window_title() -> String {
    rust_i18n::t!("overlay.smooth_scroll_window_title").into_owned()
}

/// Close any open smooth-scrolling indicator window (e.g. when a lock-key
/// indicator takes the shared HUD anchor).
pub(crate) fn close_open(cx: &mut App) {
    let open: Vec<WindowHandle<SmoothScrollView>> = cx
        .windows()
        .iter()
        .filter_map(AnyWindowHandle::downcast::<SmoothScrollView>)
        .collect();
    for view in open {
        let _ = view.update(cx, |_, window, _| window.remove_window());
    }
}

/// Show `shown`, or close the indicator when it is `None`.
pub(crate) fn present(cx: &mut App, shown: Option<bool>) {
    let open: Vec<WindowHandle<SmoothScrollView>> = cx
        .windows()
        .iter()
        .filter_map(AnyWindowHandle::downcast::<SmoothScrollView>)
        .collect();
    let Some(enabled) = shown else {
        for view in open {
            let _ = view.update(cx, |_, window, _| window.remove_window());
        }
        return;
    };
    crate::lock_key::close_open(cx);
    crate::status_toast::close_open(cx);
    crate::dpi_scrub::close_open(cx);
    crate::crown_hud::close_open(cx);
    let hud = crate::hud_config::current();
    let title = window_title();
    if open.is_empty() {
        open_indicator_window(cx, &title, enabled, hud);
        return;
    }
    for view in open {
        let mut hud_changed = false;
        let _ = view.update(cx, |view, window, cx| {
            window.set_window_title(&title);
            view.enabled = enabled;
            if view.hud != hud {
                view.hud = hud;
                hud_changed = true;
            }
            cx.notify();
        });
        #[cfg(all(target_os = "windows", not(test)))]
        if hud_changed {
            reposition_windows_indicator(cx, view, hud);
        }
        #[cfg(not(all(target_os = "windows", not(test))))]
        let _ = hud_changed;
    }
}

#[cfg(all(target_os = "windows", not(test)))]
fn open_indicator_window(cx: &mut App, title: &str, enabled: bool, hud: HudOverlaySettings) {
    let placement = match NoticePlacement::capture_hud(
        cx,
        Size::new(px(WIDTH), px(HEIGHT)),
        Some("openlogi-smooth-scroll-osd"),
        hud,
        0.0,
    ) {
        Ok(placement) => placement,
        Err(error) => {
            warn!(%error, "could not locate the smooth-scrolling indicator display");
            return;
        }
    };
    let Some(options) = placement.openings().into_iter().next() else {
        return;
    };
    let handle = match cx.open_window(options, |window, cx| {
        window.set_window_title(title);
        cx.new(|_| SmoothScrollView { enabled, hud })
    }) {
        Ok(handle) => handle,
        Err(error) => {
            warn!(%error, "could not open the smooth-scrolling indicator window");
            return;
        }
    };
    let placed = handle
        .update(cx, |_, window, cx| {
            placement.show(window).map(|()| window.bounds_changed(cx))
        })
        .and_then(std::convert::identity);
    if let Err(error) = placed {
        warn!(%error, "could not position the smooth-scrolling indicator window");
        let _ = handle.update(cx, |_, window, _| window.remove_window());
    }
}

#[cfg(all(target_os = "windows", not(test)))]
fn reposition_windows_indicator(
    cx: &mut App,
    handle: WindowHandle<SmoothScrollView>,
    hud: HudOverlaySettings,
) {
    let Ok(placement) = NoticePlacement::capture_hud(
        cx,
        Size::new(px(WIDTH), px(HEIGHT)),
        Some("openlogi-smooth-scroll-osd"),
        hud,
        0.0,
    ) else {
        return;
    };
    let _ = handle.update(cx, |_, window, cx| {
        let _ = placement.show(window).map(|()| window.bounds_changed(cx));
    });
}

#[cfg(any(not(target_os = "windows"), test))]
fn open_indicator_window(cx: &mut App, title: &str, enabled: bool, hud: HudOverlaySettings) {
    let options = window_options(cx);
    if let Err(error) = cx.open_window(options, |window, cx| {
        window.set_window_title(title);
        cx.new(|_| SmoothScrollView { enabled, hud })
    }) {
        warn!(%error, "could not open the smooth-scrolling indicator window");
    }
}

#[cfg(any(not(target_os = "windows"), test))]
fn window_options(cx: &mut App) -> WindowOptions {
    let bounds = Bounds::centered(None, Size::new(px(WIDTH), px(HEIGHT)), cx);
    WindowOptions {
        titlebar: None,
        focus: false,
        show: true,
        kind: WindowKind::PopUp,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        window_background: WindowBackgroundAppearance::Transparent,
        app_id: Some("openlogi-smooth-scroll-osd".to_string()),
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        ..WindowOptions::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn title_key_distinguishes_on_and_off() {
        assert_eq!(title_key(true), "overlay.smooth_scroll_on");
        assert_eq!(title_key(false), "overlay.smooth_scroll_off");
    }
}
