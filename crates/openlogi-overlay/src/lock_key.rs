//! Compact transient lock-key indicator: "Caps Lock On" and the like, shown
//! when a keyboard reports one of its lock keys turning on or off.
//!
//! The agent decides what shows and for how long
//! ([`openlogi_ipc::LockKeyObservation`]); this module only draws it. The window
//! opens with the first change, shows each later change in place, and closes
//! when the agent reports nothing showing.

use gpui::{
    AnyWindowHandle, App, AppContext as _, Context, Hsla, IntoElement, ParentElement, Render, Size,
    Styled, Window, WindowHandle, div, px, svg,
};
#[cfg(any(not(target_os = "windows"), test))]
use gpui::{Bounds, WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions};
use openlogi_core::config::HudOverlaySettings;
use openlogi_core::device::LockKey;
use openlogi_ipc::LockKeyChange;
use openlogi_ui::action_icons::LOCK_KEY_ICON;
use openlogi_ui::color::{self, neutral};
use tracing::warn;

use crate::fluent;
#[cfg(all(target_os = "windows", not(test)))]
use crate::platform::NoticePlacement;

/// Wide enough for the longest translated title on one line.
const WIDTH: f32 = 360.0;
const HEIGHT: f32 = 72.0;

/// The glyph of a key that is now off.
const RELEASED: Hsla = neutral(0.60, 1.0);

/// The catalog key for the text that announces `change`.
pub(crate) const fn title_key(change: LockKeyChange) -> &'static str {
    match (change.key, change.engaged) {
        (LockKey::CapsLock, true) => "keyboard.caps_lock_on",
        (LockKey::CapsLock, false) => "keyboard.caps_lock_off",
        (LockKey::NumLock, true) => "keyboard.num_lock_on",
        (LockKey::NumLock, false) => "keyboard.num_lock_off",
        (LockKey::ScrollLock, true) => "keyboard.scroll_lock_on",
        (LockKey::ScrollLock, false) => "keyboard.scroll_lock_off",
    }
}

/// The colour of the glyph for a key that is now `engaged` or not. A key that
/// is on takes the brand accent, the same blue the backlight indicator's bar
/// and the settings app paint with.
fn glyph_colour(engaged: bool) -> Hsla {
    if engaged { color::accent() } else { RELEASED }
}

/// The indicator window's view: the latest change the agent is showing.
pub(crate) struct LockKeyView {
    change: LockKeyChange,
    hud: HudOverlaySettings,
}

impl Render for LockKeyView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let opacity = self.hud.opacity_percent;
        let glyph = Hsla {
            a: fluent::content_alpha(opacity),
            ..glyph_colour(self.change.engaged)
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
                    .path(LOCK_KEY_ICON)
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
                    .child(rust_i18n::t!(title_key(self.change)).into_owned()),
            )
    }
}

/// Localized OS window title for the lock-key indicator window.
pub(crate) fn window_title() -> String {
    rust_i18n::t!("overlay.lock_keys_window_title").into_owned()
}

/// Close any open lock-key indicator window (e.g. when another transient
/// indicator takes the shared HUD anchor).
pub(crate) fn close_open(cx: &mut App) {
    let open: Vec<WindowHandle<LockKeyView>> = cx
        .windows()
        .iter()
        .filter_map(AnyWindowHandle::downcast::<LockKeyView>)
        .collect();
    for view in open {
        let _ = view.update(cx, |_, window, _| window.remove_window());
    }
}

/// Show `shown`, or close the indicator when it is `None`.
///
/// A change while the window is open replaces its text in place, so presses
/// in quick succession do not flash the window closed and open again.
pub(crate) fn present(cx: &mut App, shown: Option<LockKeyChange>) {
    let open: Vec<WindowHandle<LockKeyView>> = cx
        .windows()
        .iter()
        .filter_map(AnyWindowHandle::downcast::<LockKeyView>)
        .collect();
    let Some(change) = shown else {
        for view in open {
            let _ = view.update(cx, |_, window, _| window.remove_window());
        }
        return;
    };
    crate::smooth_scroll::close_open(cx);
    crate::status_toast::close_open(cx);
    crate::dpi_scrub::close_open(cx);
    crate::crown_hud::close_open(cx);
    let hud = crate::hud_config::current();
    let title = window_title();
    if open.is_empty() {
        open_indicator_window(cx, &title, change, hud);
        return;
    }
    for view in open {
        let mut hud_changed = false;
        let _ = view.update(cx, |view, window, cx| {
            window.set_window_title(&title);
            view.change = change;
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
fn open_indicator_window(
    cx: &mut App,
    title: &str,
    change: LockKeyChange,
    hud: HudOverlaySettings,
) {
    let placement = match NoticePlacement::capture_hud(
        cx,
        Size::new(px(WIDTH), px(HEIGHT)),
        Some("openlogi-lock-key-osd"),
        hud,
        0.0,
    ) {
        Ok(placement) => placement,
        Err(error) => {
            warn!(%error, "could not locate the lock-key indicator display");
            return;
        }
    };
    let Some(options) = placement.openings().into_iter().next() else {
        return;
    };
    let handle = match cx.open_window(options, |window, cx| {
        window.set_window_title(title);
        cx.new(|_| LockKeyView { change, hud })
    }) {
        Ok(handle) => handle,
        Err(error) => {
            warn!(%error, "could not open the lock-key indicator window");
            return;
        }
    };
    let placed = handle
        .update(cx, |_, window, cx| {
            placement.show(window).map(|()| window.bounds_changed(cx))
        })
        .and_then(std::convert::identity);
    if let Err(error) = placed {
        warn!(%error, "could not position the lock-key indicator window");
        let _ = handle.update(cx, |_, window, _| window.remove_window());
    }
}

#[cfg(all(target_os = "windows", not(test)))]
fn reposition_windows_indicator(
    cx: &mut App,
    handle: WindowHandle<LockKeyView>,
    hud: HudOverlaySettings,
) {
    let Ok(placement) = NoticePlacement::capture_hud(
        cx,
        Size::new(px(WIDTH), px(HEIGHT)),
        Some("openlogi-lock-key-osd"),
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
fn open_indicator_window(
    cx: &mut App,
    title: &str,
    change: LockKeyChange,
    hud: HudOverlaySettings,
) {
    let options = window_options(cx);
    if let Err(error) = cx.open_window(options, |window, cx| {
        window.set_window_title(title);
        cx.new(|_| LockKeyView { change, hud })
    }) {
        warn!(%error, "could not open the lock-key indicator window");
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
        app_id: Some("openlogi-lock-key-osd".to_string()),
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        ..WindowOptions::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn change(key: LockKey, engaged: bool) -> LockKeyChange {
        LockKeyChange { key, engaged }
    }

    #[test]
    fn each_change_announces_its_own_key_and_state() {
        let expected = [
            (change(LockKey::CapsLock, true), "keyboard.caps_lock_on"),
            (change(LockKey::CapsLock, false), "keyboard.caps_lock_off"),
            (change(LockKey::NumLock, true), "keyboard.num_lock_on"),
            (change(LockKey::NumLock, false), "keyboard.num_lock_off"),
            (change(LockKey::ScrollLock, true), "keyboard.scroll_lock_on"),
            (
                change(LockKey::ScrollLock, false),
                "keyboard.scroll_lock_off",
            ),
        ];
        // Exhaustive on purpose: a new lock key stops this compiling until it
        // is listed above.
        let _: fn(LockKey) = |key| match key {
            LockKey::CapsLock | LockKey::NumLock | LockKey::ScrollLock => {}
        };
        for (change, key) in expected {
            assert_eq!(title_key(change), key, "{change:?}");
        }
    }

    /// A key missing from the catalog would show the raw key on screen. The
    /// other locales are held to the same keys by `catalog_parity`.
    #[test]
    fn every_announcement_is_in_the_catalog() {
        for key in [LockKey::CapsLock, LockKey::NumLock, LockKey::ScrollLock] {
            for engaged in [true, false] {
                let title = title_key(change(key, engaged));
                assert_ne!(rust_i18n::t!(title, locale = "en"), title);
            }
        }
    }

    #[test]
    fn a_key_turning_on_is_drawn_apart_from_one_turning_off() {
        assert_eq!(glyph_colour(true), color::accent());
        assert_eq!(glyph_colour(false), RELEASED);
        assert_ne!(glyph_colour(true), glyph_colour(false));
    }

    /// The change each open indicator window shows.
    fn shown(cx: &mut gpui::TestAppContext) -> Vec<LockKeyChange> {
        cx.update(|cx| {
            cx.windows()
                .iter()
                .filter_map(AnyWindowHandle::downcast::<LockKeyView>)
                .filter_map(|window| window.read(cx).ok().map(|view| view.change))
                .collect()
        })
    }

    #[gpui::test]
    fn one_window_shows_each_change_in_place_until_nothing_shows(cx: &mut gpui::TestAppContext) {
        let on = change(LockKey::CapsLock, true);
        let off = change(LockKey::CapsLock, false);

        cx.update(|cx| present(cx, None));
        assert!(shown(cx).is_empty(), "nothing showing opens nothing");

        cx.update(|cx| present(cx, Some(on)));
        assert_eq!(shown(cx), [on]);

        cx.update(|cx| present(cx, Some(off)));
        cx.run_until_parked();
        assert_eq!(shown(cx), [off], "the open window shows the newer change");

        cx.update(|cx| present(cx, None));
        cx.run_until_parked();
        assert!(shown(cx).is_empty(), "nothing showing closes the window");
    }
}
