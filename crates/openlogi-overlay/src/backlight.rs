//! Compact transient keyboard-backlight indicator.

use gpui::{
    App, AppContext as _, Context, IntoElement, ParentElement, Render, Size, Styled, Window, div,
    prelude::FluentBuilder as _, px,
};
#[cfg(any(not(target_os = "windows"), test))]
use gpui::{Bounds, WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions};
use openlogi_core::config::HudOverlaySettings;
use openlogi_core::hid::backlight::max_backlight_level;
use openlogi_ipc::{BacklightInhibitReason, BacklightObservation};
use tracing::debug;

use crate::fluent;
#[cfg(all(target_os = "windows", not(test)))]
use crate::platform::NoticePlacement;
#[cfg(any(not(target_os = "windows"), test))]
use crate::platform::{self, IndicatorBackend};

const WIDTH: f32 = 348.0;
const TRACK_WIDTH: f32 = 288.0;
const HEIGHT: f32 = 88.0;
const HEIGHT_INHIBITED: f32 = 108.0;

#[must_use]
pub(crate) const fn inhibit_reason_key(reason: BacklightInhibitReason) -> &'static str {
    match reason {
        BacklightInhibitReason::AmbientLightSaturated => "classic_gems.backlight_off_ambient",
        BacklightInhibitReason::LowBatteryPowerSave => "classic_gems.backlight_off_low_battery",
    }
}

#[must_use]
pub(crate) const fn card_height(observation: &BacklightObservation) -> f32 {
    if observation.inhibit_reason.is_some() {
        HEIGHT_INHIBITED
    } else {
        HEIGHT
    }
}

pub(crate) struct BacklightView {
    pub(crate) observation: BacklightObservation,
    hud: HudOverlaySettings,
    dark_mode: bool,
}

impl BacklightView {
    pub(crate) fn new(
        observation: BacklightObservation,
        hud: HudOverlaySettings,
        dark_mode: bool,
    ) -> Self {
        Self {
            observation,
            hud,
            dark_mode,
        }
    }
}

impl Render for BacklightView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let max_level = max_backlight_level(self.observation.levels);
        let opacity = self.hud.opacity_percent;
        let dark = self.dark_mode;
        let accent = fluent::accent_for(dark, opacity);
        // The settings app's own "Backlight" label, already translated in
        // every catalog; the level and its maximum are plain numbers.
        let level = format!(
            "{} {} / {}",
            fluent::tr_overlay("device.backlight"),
            self.observation.current_level,
            max_level
        );
        div().size_full().p(px(fluent::STACK_INSET)).child(
            fluent::apply_overlay_font(div())
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_2()
                .w(px(WIDTH))
                .h(px(card_height(&self.observation)))
                .px(px(16.0))
                .rounded(px(fluent::OVERLAY_RADIUS))
                .bg(fluent::surface_for(dark, opacity))
                .border_1()
                .border_color(fluent::border_for(dark, opacity))
                .shadow(fluent::card_shadow(dark))
                .text_color(fluent::text_primary_for(dark, opacity))
                .child(
                    div()
                        .max_w_full()
                        .min_w_0()
                        .truncate()
                        .text_sm()
                        .font_weight(fluent::TITLE_WEIGHT)
                        .child(level),
                )
                .child(
                    div()
                        .w(px(TRACK_WIDTH))
                        .h(px(fluent::PROGRESS_TRACK_HEIGHT))
                        .rounded(px(fluent::PROGRESS_TRACK_RADIUS))
                        .bg(fluent::progress_track_for(dark, opacity))
                        .child(
                            div()
                                .h_full()
                                .w(px(TRACK_WIDTH
                                    * relative_level(
                                        self.observation.current_level,
                                        max_level,
                                    )))
                                .rounded(px(fluent::PROGRESS_TRACK_RADIUS))
                                .bg(accent),
                        ),
                )
                .when_some(self.observation.inhibit_reason, |card, reason| {
                    card.child(
                        div()
                            .max_w(px(WIDTH - 32.0))
                            .min_w_0()
                            .truncate()
                            .text_xs()
                            .font_weight(fluent::BODY_WEIGHT)
                            .text_color(fluent::text_secondary_for(dark, opacity))
                            .child(fluent::tr_overlay(inhibit_reason_key(reason))),
                    )
                }),
        )
    }
}

fn relative_level(level: u8, max_level: u8) -> f32 {
    if max_level == 0 {
        0.0
    } else {
        f32::from(level.min(max_level)) / f32::from(max_level)
    }
}

#[cfg(any(not(target_os = "windows"), test))]
pub(crate) fn window_options(cx: &mut App) -> WindowOptions {
    let bounds = Bounds::centered(
        None,
        fluent::with_shadow_inset(Size::new(px(WIDTH), px(HEIGHT))),
        cx,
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
        app_id: Some("openlogi-backlight-osd".to_string()),
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        ..WindowOptions::default()
    }
}

/// Localized OS window title for the keyboard-backlight indicator window.
pub(crate) fn window_title() -> String {
    fluent::tr_overlay("overlay.backlight_window_title")
}

/// Open the backlight indicator with the captured backend's preferred surface,
/// falling back to its ordinary window if the preferred surface cannot open.
#[cfg(any(not(target_os = "windows"), test))]
pub(crate) fn open_window<H>(
    options: WindowOptions,
    backend: IndicatorBackend,
    open: impl FnMut(WindowOptions) -> anyhow::Result<H>,
) -> Option<H> {
    let alternatives = backend
        .windows(options)
        .into_iter()
        .map(|options| vec![options])
        .collect();
    platform::open_first(alternatives, open)
}

/// Show `observation`, update the open indicator in place, or close it when
/// `observation.visible` is `false`.
pub(crate) fn present(cx: &mut App, observation: &BacklightObservation) {
    let hud = crate::hud_config::current();
    let dark_mode = crate::hud_config::is_dark_mode();
    let title = window_title();
    let next_height = card_height(observation);
    for handle in cx.windows() {
        if let Some(view) = handle.downcast::<BacklightView>() {
            let mut layout_changed = false;
            let _ = view.update(cx, |view, window, cx| {
                let prev_height = card_height(&view.observation);
                window.set_window_title(&title);
                view.observation = observation.clone();
                view.dark_mode = dark_mode;
                if view.hud != hud || (prev_height - next_height).abs() > f32::EPSILON {
                    view.hud = hud;
                    layout_changed = true;
                }
                cx.notify();
            });
            #[cfg(all(target_os = "windows", not(test)))]
            if layout_changed
                && observation.visible
                && let Ok(placement) = NoticePlacement::capture_hud(
                    cx,
                    fluent::with_shadow_inset(Size::new(px(WIDTH), px(next_height))),
                    Some("openlogi-backlight-osd"),
                    hud,
                    fluent::STACK_INSET,
                    true,
                )
            {
                let _ = view.update(cx, |_, window, cx| {
                    let _ = placement
                        .reposition(window)
                        .map(|()| window.bounds_changed(cx));
                });
            }
            #[cfg(not(all(target_os = "windows", not(test))))]
            let _ = layout_changed;
        }
    }
    if !observation.visible {
        for handle in cx.windows() {
            if handle.downcast::<BacklightView>().is_some() {
                let _ = handle.update(cx, |_, window, _| window.remove_window());
            }
        }
        return;
    }
    if cx
        .windows()
        .iter()
        .all(|handle| handle.downcast::<BacklightView>().is_none())
    {
        open_backlight_indicator(cx, &title, observation, hud, dark_mode);
    }
}

#[cfg(all(target_os = "windows", not(test)))]
fn open_backlight_indicator(
    cx: &mut App,
    title: &str,
    observation: &BacklightObservation,
    hud: HudOverlaySettings,
    dark_mode: bool,
) {
    let Ok(placement) = NoticePlacement::capture_hud(
        cx,
        fluent::with_shadow_inset(Size::new(px(WIDTH), px(card_height(observation)))),
        Some("openlogi-backlight-osd"),
        hud,
        fluent::STACK_INSET,
        true,
    ) else {
        return;
    };
    let Some(options) = placement.openings().into_iter().next() else {
        return;
    };
    let Ok(handle) = cx.open_window(options, |window, cx| {
        window.set_window_title(title);
        cx.new(|_| BacklightView::new(observation.clone(), hud, dark_mode))
    }) else {
        debug!(success = false, "backlight window opened");
        return;
    };
    let placed = handle
        .update(cx, |_, window, cx| {
            placement.show(window).map(|()| window.bounds_changed(cx))
        })
        .and_then(std::convert::identity);
    if placed.is_err() {
        let _ = handle.update(cx, |_, window, _| window.remove_window());
    }
    debug!(success = placed.is_ok(), "backlight window opened");
}

#[cfg(any(not(target_os = "windows"), test))]
fn open_backlight_indicator(
    cx: &mut App,
    title: &str,
    observation: &BacklightObservation,
    hud: HudOverlaySettings,
    dark_mode: bool,
) {
    let options = window_options(cx);
    let opened = open_window(options, IndicatorBackend::current(), |options| {
        cx.open_window(options, |window, cx| {
            window.set_window_title(title);
            cx.new(|_| BacklightView::new(observation.clone(), hud, dark_mode))
        })
    });
    debug!(success = opened.is_some(), "backlight window opened");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn backlight_window_selection(cx: &mut gpui::TestAppContext) {
        let cases = [(IndicatorBackend::Plain, false, &["popup"][..])];
        #[cfg(target_os = "linux")]
        let cases = cases.into_iter().chain([
            (IndicatorBackend::WaylandLayerShell, false, &["layer"][..]),
            (
                IndicatorBackend::WaylandLayerShell,
                true,
                &["layer", "popup"][..],
            ),
        ]);

        for (backend, reject_layer, expected) in cases {
            let options = cx.update(window_options);
            let bounds = options.window_bounds;
            let mut attempted = Vec::new();
            let opened = open_window(options, backend, |options| {
                assert_eq!(options.app_id.as_deref(), Some("openlogi-backlight-osd"));
                assert_eq!(options.window_bounds, bounds);
                assert!(!options.focus);
                assert!(!options.is_movable);
                assert!(!options.is_resizable);
                let kind = match options.kind {
                    #[cfg(target_os = "linux")]
                    WindowKind::LayerShell(layer) => {
                        use gpui::layer_shell::{Anchor, KeyboardInteractivity, Layer};

                        assert_eq!(layer.namespace, "openlogi-backlight-osd");
                        assert_eq!(layer.layer, Layer::Overlay);
                        assert_eq!(layer.anchor, Anchor::BOTTOM);
                        assert_eq!(layer.exclusive_zone, None);
                        assert_eq!(layer.keyboard_interactivity, KeyboardInteractivity::None);
                        assert_eq!(
                            layer.margin,
                            Some((px(0.0), px(0.0), px(crate::notice::BOTTOM_MARGIN), px(0.0)))
                        );
                        "layer"
                    }
                    WindowKind::PopUp => "popup",
                    other => panic!("unexpected backlight window kind: {other:?}"),
                };
                attempted.push(kind);
                if reject_layer && kind == "layer" {
                    anyhow::bail!("compositor refused the preferred layer surface");
                }
                Ok(attempted.len())
            });
            assert_eq!(attempted, expected, "backlight opening order");
            assert_eq!(opened, Some(expected.len()), "a backlight window opened");
        }
    }

    #[test]
    fn highest_reported_level_fills_the_bar() {
        assert_eq!(relative_level(7, max_backlight_level(8)), 1.0);
        assert_eq!(relative_level(0, max_backlight_level(8)), 0.0);
    }

    #[test]
    fn inhibit_reason_keys_resolve_and_expand_card_height() {
        for reason in [
            BacklightInhibitReason::AmbientLightSaturated,
            BacklightInhibitReason::LowBatteryPowerSave,
        ] {
            let key = inhibit_reason_key(reason);
            assert_ne!(rust_i18n::t!(key, locale = "en"), key);
        }

        let normal = BacklightObservation {
            generation: 1,
            current_level: 2,
            levels: 8,
            visible: true,
            inhibit_reason: None,
            language: None,
        };
        let mut inhibited = normal.clone();
        inhibited.current_level = 0;
        inhibited.inhibit_reason = Some(BacklightInhibitReason::AmbientLightSaturated);
        assert_eq!(card_height(&normal), HEIGHT);
        assert_eq!(card_height(&inhibited), HEIGHT_INHIBITED);
        assert!(card_height(&inhibited) > card_height(&normal));
    }
}
