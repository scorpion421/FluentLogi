//! The Device tab's hardware telemetry card: local sensor odometer (`0x2250`),
//! physical scroll-wheel and thumbwheel revolutions (`0x2251` + `0x2121`), and
//! per-switch hardware click counts (`0x1b04` + `0x2150`).
//!
//! Every row is strictly gated on the connected device's measured HID++
//! capabilities so keyboards, webcams, lights, and mice without on-chip
//! counters never render unsupported placeholders.

use gpui::{
    AnyElement, App, InteractiveElement as _, IntoElement, ParentElement as _, SharedString,
    Styled as _, div, prelude::FluentBuilder as _,
};
use gpui_kit::component::{
    Disableable as _, Icon, Selectable as _,
    button::{Button, ButtonGroup},
    h_flex, v_flex,
};
use openlogi_core::device::Capabilities;
use openlogi_core::hid::{HardwareTelemetry, TelemetrySwitch};

use crate::state::{AppState, DeviceKey, TelemetryLoad, TelemetryScope};
use crate::ui::components::{PanelCard, control_button};
use crate::ui::section::section_label;
use crate::ui::status::{retry_line, status_line};
use crate::ui::theme::{Palette, SelectableStyle as _, Typography as _};

/// Everything the telemetry card needs about the selected device.
pub(super) struct TelemetryFacts {
    key: DeviceKey,
    caps: Capabilities,
    load: TelemetryLoad,
    scope: TelemetryScope,
    reachable: bool,
}

impl TelemetryFacts {
    /// Selected device telemetry facts, or `None` when no device is selected or
    /// its measured firmware capabilities include no hardware telemetry
    /// features.
    pub(super) fn current(cx: &App) -> Option<Self> {
        let state = AppState::try_read(cx)?;
        if !state.current_hardware_telemetry_supported() {
            return None;
        }
        let record = state.current_record()?;
        let caps = record.capabilities?;
        Some(Self {
            key: record.device_key(),
            caps,
            load: state.current_hardware_telemetry_load(),
            scope: state.telemetry_scope(),
            reachable: record.route.is_some(),
        })
    }
}

/// Render the Fluent 2 `Hardware telemetry` card, or `None` when unsupported or
/// offline without a cached snapshot.
pub(super) fn telemetry_card(
    facts: Option<TelemetryFacts>,
    pal: Palette,
    cx: &App,
) -> Option<AnyElement> {
    let TelemetryFacts {
        key,
        caps,
        load,
        scope,
        reachable,
    } = facts?;
    let body: AnyElement = match load {
        TelemetryLoad::Ready(reading) => {
            telemetry_rows(&reading, caps, scope, reachable, pal, cx).into_any_element()
        }
        TelemetryLoad::Unknown | TelemetryLoad::Loading if !reachable => return None,
        TelemetryLoad::Unknown | TelemetryLoad::Loading => {
            status_line(tr!("telemetry.reading"), pal).into_any_element()
        }
        TelemetryLoad::Failed(_) => retry_line(
            "telemetry-retry",
            tr!("telemetry.read_failed_retry"),
            move |cx| AppState::apply(cx, |state| state.retry_hardware_telemetry_read(&key)),
        )
        .into_any_element(),
        TelemetryLoad::Unsupported(_) => return None,
    };
    Some(
        PanelCard::new(
            tr!("telemetry.title"),
            Icon::empty().path("action-icons/gauge.svg"),
            body,
        )
        .into_any_element(),
    )
}

#[expect(
    clippy::too_many_lines,
    reason = "assembles scope toggle, sensor-gated odometer rows, per-switch counters, and reset footer inline"
)]
fn telemetry_rows(
    reading: &HardwareTelemetry,
    caps: Capabilities,
    scope: TelemetryScope,
    reachable: bool,
    pal: Palette,
    cx: &App,
) -> impl IntoElement {
    let locale = rust_i18n::locale();
    let counters = match scope {
        TelemetryScope::Lifetime => &reading.lifetime,
        TelemetryScope::Session => &reading.session,
    };
    let lifetime_selected = scope == TelemetryScope::Lifetime;

    let scope_bar = ButtonGroup::new("telemetry-scope")
        .w_full()
        .outline()
        .child(
            Button::new("telemetry-scope-lifetime")
                .flex_1()
                .label(tr!("telemetry.scope_lifetime"))
                .selected(lifetime_selected)
                .selected_segment(lifetime_selected, cx)
                .on_click(|_, _, cx| {
                    AppState::apply(cx, |state| {
                        state.set_telemetry_scope(TelemetryScope::Lifetime)
                    });
                }),
        )
        .child(
            Button::new("telemetry-scope-session")
                .flex_1()
                .label(tr!("telemetry.scope_session"))
                .selected(!lifetime_selected)
                .selected_segment(!lifetime_selected, cx)
                .on_click(|_, _, cx| {
                    AppState::apply(cx, |state| {
                        state.set_telemetry_scope(TelemetryScope::Session)
                    });
                }),
        );

    let has_odometer = caps.xy_stats || caps.wheel_stats;
    let switches = visible_switches(reading, counters);
    let show_switches = caps.button_analytics || !switches.is_empty();

    v_flex()
        .debug_selector(|| "telemetry-card-body".into())
        .w_full()
        .min_w_0()
        .gap_3()
        .child(scope_bar)
        .when(has_odometer, |body| {
            body.child(
                v_flex()
                    .w_full()
                    .min_w_0()
                    .gap_2()
                    .when(caps.xy_stats, |rows| {
                        let dist = format_distance(counters.sensor_distance_um, &locale);
                        let value = match reading.active_dpi {
                            Some(dpi) if dpi > 0 => tr!(
                                "telemetry.sensor_distance_dpi",
                                distance => dist,
                                dpi => format_u64_localized(u64::from(dpi), &locale)
                            ),
                            _ => dist,
                        };
                        rows.child(metric_row(
                            "telemetry-sensor-distance",
                            tr!("telemetry.sensor_distance"),
                            value,
                            pal,
                        ))
                    })
                    .when(caps.wheel_stats, |rows| {
                        let revs = format_f64_localized(
                            counters.main_wheel_revolutions(reading.main_wheel_counts_per_rev),
                            1,
                            &locale,
                        );
                        let value = match counters.main_wheel_distance_um(
                            reading.main_wheel_counts_per_rev,
                            reading.wheel_diameter_mm,
                        ) {
                            Some(um) => tr!(
                                "telemetry.wheel_distance_and_revs",
                                distance => format_distance(um, &locale),
                                revs => revs
                            ),
                            None => tr!("telemetry.wheel_revs_only", revs => revs),
                        };
                        rows.child(metric_row(
                            "telemetry-scroll-wheel",
                            tr!("telemetry.scroll_wheel"),
                            value,
                            pal,
                        ))
                        .when(
                            caps.thumbwheel && reading.thumb_wheel_counts_per_rev > 0,
                            |rows| {
                                let thumb_revs = format_f64_localized(
                                    counters.thumb_wheel_revolutions(
                                        reading.thumb_wheel_counts_per_rev,
                                    ),
                                    1,
                                    &locale,
                                );
                                rows.child(metric_row(
                                    "telemetry-thumb-wheel",
                                    tr!("telemetry.thumb_wheel"),
                                    tr!("telemetry.wheel_revs_only", revs => thumb_revs),
                                    pal,
                                ))
                            },
                        )
                        .when(counters.ratchet_switches > 0, |rows| {
                            rows.child(metric_row(
                                "telemetry-smartshift-switches",
                                tr!("telemetry.smartshift_switches"),
                                format_u64_localized(counters.ratchet_switches, &locale),
                                pal,
                            ))
                        })
                    }),
            )
        })
        .when(show_switches, |body| {
            body.child(
                v_flex()
                    .debug_selector(|| "telemetry-switches-section".into())
                    .w_full()
                    .min_w_0()
                    .gap_2()
                    .when(has_odometer, |section| {
                        section.border_t_1().border_color(pal.border).pt_3()
                    })
                    .child(section_label(tr!("telemetry.microswitch_clicks"), pal))
                    .child(metric_row(
                        "telemetry-total-clicks",
                        tr!("telemetry.total_clicks"),
                        format_u64_localized(counters.total_clicks(), &locale),
                        pal,
                    ))
                    .children(switches.into_iter().map(|sw| {
                        metric_row(
                            switch_selector(sw),
                            tr!(sw.translation_key()),
                            format_u64_localized(counters.clicks_for(sw), &locale),
                            pal,
                        )
                    })),
            )
        })
        .child(
            v_flex()
                .w_full()
                .min_w_0()
                .gap_2p5()
                .border_t_1()
                .border_color(pal.border)
                .pt_3()
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .text_caption()
                        .text_color(pal.text_muted)
                        .child(tr!("telemetry.hardware_note")),
                )
                .child(
                    h_flex().w_full().justify_end().child(
                        control_button("telemetry-reset")
                            .debug_selector(|| "telemetry-reset".into())
                            .outline()
                            .disabled(!reachable)
                            .label(tr!("telemetry.reset"))
                            .on_click(|_, _, cx| {
                                AppState::apply(cx, AppState::reset_current_hardware_telemetry);
                            }),
                    ),
                ),
        )
}

fn visible_switches(
    reading: &HardwareTelemetry,
    counters: &openlogi_core::hid::HardwareTelemetryCounters,
) -> Vec<TelemetrySwitch> {
    let mut out = reading.supported_switches.clone();
    for sw in TelemetrySwitch::ALL {
        if counters.switch_clicks.contains_key(&sw) && !out.contains(&sw) {
            out.push(sw);
        }
    }
    out
}

const fn switch_selector(sw: TelemetrySwitch) -> &'static str {
    match sw {
        TelemetrySwitch::LeftClick => "telemetry-switch-left",
        TelemetrySwitch::RightClick => "telemetry-switch-right",
        TelemetrySwitch::MiddleClick => "telemetry-switch-middle",
        TelemetrySwitch::Back => "telemetry-switch-back",
        TelemetrySwitch::Forward => "telemetry-switch-forward",
        TelemetrySwitch::GestureButton => "telemetry-switch-gesture",
        TelemetrySwitch::SmartShiftDpi => "telemetry-switch-smartshift",
        TelemetrySwitch::WheelTiltLeft => "telemetry-switch-tilt-left",
        TelemetrySwitch::WheelTiltRight => "telemetry-switch-tilt-right",
        TelemetrySwitch::HapticPanel => "telemetry-switch-haptic",
        TelemetrySwitch::ThumbwheelTap => "telemetry-switch-thumbwheel-tap",
    }
}

fn metric_row(
    selector: &'static str,
    label: impl Into<SharedString>,
    value: impl Into<SharedString>,
    pal: Palette,
) -> impl IntoElement {
    h_flex()
        .debug_selector(move || selector.into())
        .w_full()
        .min_w_0()
        .items_baseline()
        .justify_between()
        .gap_3()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_body()
                .text_color(pal.text_muted)
                .child(label.into()),
        )
        .child(
            div()
                .flex_none()
                .text_body()
                .text_color(pal.text_primary)
                .child(value.into()),
        )
}

#[expect(
    clippy::cast_precision_loss,
    reason = "display formatting converts micrometer totals to meters or kilometers"
)]
fn format_distance(micrometers: u64, locale: &str) -> SharedString {
    if micrometers >= 1_000_000_000 {
        let km = micrometers as f64 / 1_000_000_000.0;
        tr!(
            "telemetry.distance_km",
            km => format_f64_localized(km, 2, locale)
        )
    } else {
        let meters = micrometers as f64 / 1_000_000.0;
        tr!(
            "telemetry.distance_m",
            meters => format_f64_localized(meters, 2, locale)
        )
    }
}

const fn locale_separators(locale: &str) -> (char, char) {
    match locale.as_bytes() {
        b"de" | b"es" | b"it" | b"pt" | b"pt-BR" | b"nl" | b"da" | b"tr" | b"el" | b"ro"
        | b"vi" | b"id" => ('.', ','),
        b"fr" | b"pl" | b"cs" | b"fi" | b"nb" | b"sv" | b"ru" | b"uk" | b"hu" => (' ', ','),
        _ => (',', '.'),
    }
}

fn format_u64_localized(value: u64, locale: &str) -> String {
    let (thousands, _) = locale_separators(locale);
    let digits = value.to_string();
    let len = digits.len();
    let mut out = String::with_capacity(len + len / 3);
    for (idx, ch) in digits.chars().enumerate() {
        if idx > 0 && (len - idx).is_multiple_of(3) {
            out.push(thousands);
        }
        out.push(ch);
    }
    out
}

fn format_f64_localized(value: f64, decimals: usize, locale: &str) -> String {
    let (_, decimal_sep) = locale_separators(locale);
    let formatted = format!("{value:.decimals$}");
    match formatted.split_once('.') {
        Some((whole, frac)) => {
            let whole_num = whole.parse::<u64>().unwrap_or(0);
            format!(
                "{}{decimal_sep}{frac}",
                format_u64_localized(whole_num, locale)
            )
        }
        None => formatted,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use gpui::{
        Context, IntoElement, ParentElement as _, Render, Styled as _, TestAppContext, Window, div,
        px, size,
    };
    use openlogi_core::device::Capabilities;
    use openlogi_core::hid::{HardwareTelemetry, HardwareTelemetryCounters, TelemetrySwitch};

    use super::{TelemetryFacts, format_distance, format_u64_localized, telemetry_card};
    use crate::services::i18n::LOCALE_LOCK;
    use crate::state::{DeviceKey, Load, TelemetryScope};
    use crate::ui::theme;

    fn sample_mx_master_3s_telemetry() -> HardwareTelemetry {
        let mut lifetime = HardwareTelemetryCounters::default();
        // 800,000 counts at 8,000 DPI = 100 inches = 2.54 m.
        lifetime.record_harvest(800_000, Some(8_000), 360 * 100, 120 * 12, 7);
        lifetime.record_switch_clicks(TelemetrySwitch::LeftClick, 1_240);
        lifetime.record_switch_clicks(TelemetrySwitch::RightClick, 310);
        lifetime.record_switch_clicks(TelemetrySwitch::GestureButton, 18);
        lifetime.record_switch_clicks(TelemetrySwitch::ThumbwheelTap, 5);

        let mut session = HardwareTelemetryCounters::default();
        session.record_harvest(80_000, Some(8_000), 360 * 10, 120 * 2, 1);
        session.record_switch_clicks(TelemetrySwitch::LeftClick, 42);

        HardwareTelemetry {
            session,
            lifetime,
            active_dpi: Some(8_000),
            main_wheel_counts_per_rev: 360,
            thumb_wheel_counts_per_rev: 120,
            wheel_diameter_mm: 24,
            supported_switches: vec![
                TelemetrySwitch::LeftClick,
                TelemetrySwitch::RightClick,
                TelemetrySwitch::MiddleClick,
                TelemetrySwitch::Back,
                TelemetrySwitch::Forward,
                TelemetrySwitch::GestureButton,
                TelemetrySwitch::SmartShiftDpi,
                TelemetrySwitch::ThumbwheelTap,
            ],
        }
    }

    struct CardHost {
        caps: Capabilities,
        reading: HardwareTelemetry,
    }

    impl Render for CardHost {
        fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let facts = TelemetryFacts {
                key: DeviceKey::from("bolt:test:3:unit:a393cae0"),
                caps: self.caps,
                load: Load::Ready(Arc::new(self.reading.clone())),
                scope: TelemetryScope::Lifetime,
                reachable: true,
            };
            div()
                .w(px(360.))
                .children(telemetry_card(Some(facts), theme::palette(cx), cx))
        }
    }

    fn draw(
        cx: &mut TestAppContext,
        caps: Capabilities,
        reading: HardwareTelemetry,
    ) -> &mut gpui::VisualTestContext {
        cx.update(gpui_kit::init);
        let (_view, cx) = cx.add_window_view(|_, _| CardHost { caps, reading });
        cx.simulate_resize(size(px(800.), px(800.)));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx
    }

    #[gpui::test]
    fn renders_all_mx_master_3s_hardware_metrics_inside_360px_card(cx: &mut TestAppContext) {
        let _locale = LOCALE_LOCK.lock().unwrap();
        rust_i18n::set_locale("de");
        let caps = Capabilities {
            xy_stats: true,
            wheel_stats: true,
            hires_wheel: true,
            thumbwheel: true,
            button_analytics: true,
            ..Capabilities::default()
        };
        let cx = draw(cx, caps, sample_mx_master_3s_telemetry());

        for selector in [
            "telemetry-card-body",
            "telemetry-sensor-distance",
            "telemetry-scroll-wheel",
            "telemetry-thumb-wheel",
            "telemetry-smartshift-switches",
            "telemetry-switches-section",
            "telemetry-total-clicks",
            "telemetry-switch-left",
            "telemetry-switch-right",
            "telemetry-switch-gesture",
            "telemetry-switch-thumbwheel-tap",
            "telemetry-reset",
        ] {
            let bounds = cx
                .debug_bounds(selector)
                .unwrap_or_else(|| panic!("{selector} must render"));
            assert!(
                bounds.size.width <= px(360.),
                "{selector} {bounds:?} must fit inside 360px card"
            );
        }
    }

    #[gpui::test]
    fn hides_unsupported_wheel_and_switch_sections_on_xy_only_device(cx: &mut TestAppContext) {
        let _locale = LOCALE_LOCK.lock().unwrap();
        rust_i18n::set_locale("en");
        let caps = Capabilities {
            xy_stats: true,
            ..Capabilities::default()
        };
        let mut reading = HardwareTelemetry::default();
        reading
            .lifetime
            .record_harvest(16_000, Some(1_600), 0, 0, 0);
        let cx = draw(cx, caps, reading);

        assert!(cx.debug_bounds("telemetry-sensor-distance").is_some());
        assert!(cx.debug_bounds("telemetry-scroll-wheel").is_none());
        assert!(cx.debug_bounds("telemetry-thumb-wheel").is_none());
        assert!(cx.debug_bounds("telemetry-switches-section").is_none());
    }

    #[test]
    fn formats_localized_distances_and_counts() {
        let _locale = LOCALE_LOCK.lock().unwrap();
        rust_i18n::set_locale("de");
        assert_eq!(format_u64_localized(168_862, "de"), "168.862");
        assert_eq!(format_distance(2_540_000, "de").as_ref(), "2,54 m");
        assert_eq!(format_distance(1_250_000_000, "de").as_ref(), "1,25 km");

        rust_i18n::set_locale("en");
        assert_eq!(format_u64_localized(168_862, "en"), "168,862");
        assert_eq!(format_distance(2_540_000, "en").as_ref(), "2.54 m");
        assert_eq!(format_distance(1_250_000_000, "en").as_ref(), "1.25 km");
    }
}
