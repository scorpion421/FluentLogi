//! Floating status popups page (`Settings -> Floating status popups`):
//! 1. Built-in popup event switches (smooth scrolling, lock keys, keyboard
//!    backlight, DPI, SmartShift, low battery, device connections, app profile
//!    switches, and Easy-Switch / Flow).
//! 2. Advanced Mode custom popup rules editor with inline rule builder and
//!    live per-rule preview.
//! 3. Shared layout and appearance controls (7-anchor screen-position picker,
//!    target display, opacity, edge distance, display duration, live preview,
//!    and reset).

use gpui::{
    App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, Styled as _, Subscription, Window, div,
    prelude::FluentBuilder as _, px,
};
use gpui_kit::base::Button as BaseButton;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, IconName, Selectable as _, Sizable as _,
    Size as ComponentSize,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{InputEvent, InputState},
    v_flex,
};
use openlogi_core::config::{
    BatteryAlertSettings, BatteryReminderInterval, CustomPopupRule, HudDisplayTarget,
    HudOverlaySettings, HudPosition, PopupAccent, PopupEventSettings, PopupStateFilter,
    PopupTriggerKind,
};

use super::{
    AppState, SettingField, SettingGroup, SettingItem, SettingPage, Slider, SliderState,
    StateEvent, theme,
};
use crate::ui::commit_slider::SliderUnit as _;
use crate::ui::components::{
    Pill, Toggle, control_button, control_input, localize_placeholder, toggle_row,
};
use crate::ui::slider_row::SliderRow;
use crate::ui::theme::{
    FocusRingStyle as _, Palette, PressableStyle as _, SelectableStyle as _, Typography as _,
};

pub(super) const MIN_DURATION_TENTHS: u8 = 5;
pub(super) const MAX_DURATION_TENTHS: u8 = 100;
const _: () = assert!(
    (MIN_DURATION_TENTHS as u16) * 100 == HudOverlaySettings::MIN_DURATION_MS,
    "MIN_DURATION_TENTHS must equal MIN_DURATION_MS in tenths of a second"
);
const _: () = assert!(
    (MAX_DURATION_TENTHS as u16) * 100 == HudOverlaySettings::MAX_DURATION_MS,
    "MAX_DURATION_TENTHS must equal MAX_DURATION_MS in tenths of a second"
);

/// Convert a millisecond HUD duration (`500..=10000`) to rounded tenths of a
/// second (`5..=100`) for the coarse slider thumb.
pub(super) fn duration_ms_to_tenths(duration_ms: u16) -> u8 {
    u8::try_from((duration_ms.saturating_add(50) / 100).clamp(
        u16::from(MIN_DURATION_TENTHS),
        u16::from(MAX_DURATION_TENTHS),
    ))
    .unwrap_or(15)
}

/// Parse a user-entered millisecond HUD duration (e.g. `"1750"` or `"1750 ms"`),
/// clamping into `HudOverlaySettings::MIN_DURATION_MS..=MAX_DURATION_MS` (`500..=10000`).
pub(super) fn parse_hud_duration_ms(raw: &str) -> Option<u16> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let digits = trimmed
        .strip_suffix("ms")
        .or_else(|| trimmed.strip_suffix("MS"))
        .unwrap_or(trimmed)
        .trim();
    let parsed: u32 = digits.parse().ok()?;
    let clamped = parsed.clamp(
        u32::from(HudOverlaySettings::MIN_DURATION_MS),
        u32::from(HudOverlaySettings::MAX_DURATION_MS),
    );
    u16::try_from(clamped).ok()
}

/// Sliders and inputs owned by [`super::SettingsView`] for floating status popup tuning.
pub(super) struct HudPopupSliders {
    pub(super) opacity: Entity<SliderState>,
    pub(super) margin: Entity<SliderState>,
    /// Tenths of a second (`5..=100` mapping to `500..=10000 ms`).
    pub(super) duration_tenths: Entity<SliderState>,
    /// Continuous `1 ms` custom duration input (`500..=10000 ms`).
    pub(super) duration_input: Entity<InputState>,
    /// Low-battery warning threshold percentage (`10..=40%`).
    pub(super) battery_low: Entity<SliderState>,
    /// Critical-battery escalation threshold percentage (`2..=20%`).
    pub(super) battery_critical: Entity<SliderState>,
}

/// Interactive Fluent 2 editor for Advanced Mode custom popup rules.
pub(super) struct CustomPopupRulesEditor {
    trigger: PopupTriggerKind,
    state_filter: PopupStateFilter,
    accent: PopupAccent,
    filter_input: Entity<InputState>,
    message_input: Entity<InputState>,
    rule_duration_input: Entity<InputState>,
    #[expect(dead_code, reason = "held to keep the AppState subscription alive")]
    state_obs: Subscription,
}

impl CustomPopupRulesEditor {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let filter_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(tr!("app.hud_rule_filter_placeholder"))
        });
        let message_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(tr!("app.hud_rule_message_placeholder"))
        });
        let rule_duration_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(tr!("app.hud_rule_duration_placeholder"))
        });
        for submit_input in [&message_input, &rule_duration_input] {
            cx.subscribe_in(
                submit_input,
                window,
                |this, _, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::PressEnter { .. }) {
                        this.add_rule(window, cx);
                    }
                },
            )
            .detach();
        }
        let state_obs = AppState::repaint_on(cx, |event| {
            matches!(
                event,
                StateEvent::SettingsChanged | StateEvent::LanguageChanged
            )
        });
        Self {
            trigger: PopupTriggerKind::SmoothScrollChanged,
            state_filter: PopupStateFilter::Any,
            accent: PopupAccent::Accent,
            filter_input,
            message_input,
            rule_duration_input,
            state_obs,
        }
    }

    fn add_rule(&self, window: &mut Window, cx: &mut Context<Self>) {
        let filter = self.filter_input.read(cx).value().trim().to_string();
        let template = self.message_input.read(cx).value().trim().to_string();
        let duration_ms = parse_hud_duration_ms(&self.rule_duration_input.read(cx).value());
        let mut rules = current_rules(cx);
        let id = next_rule_id(&rules);
        rules.push(CustomPopupRule {
            id,
            enabled: true,
            trigger: self.trigger,
            state_filter: self.state_filter,
            target_filter: (!filter.is_empty()).then_some(filter),
            message_template: template,
            accent: self.accent,
            duration_ms,
        });
        AppState::apply(cx, |state| state.commit_hud_custom_rules(rules));
        self.filter_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.message_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.rule_duration_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        cx.notify();
    }

    fn render_builder_card(&self, pal: Palette, cx: &mut Context<Self>) -> gpui::Div {
        let view = cx.entity();
        let trigger_pills = PopupTriggerKind::ALL
            .into_iter()
            .enumerate()
            .map(|(ix, kind)| {
                let active = self.trigger == kind;
                let view = view.clone();
                Pill::new(("hud-rule-trigger", ix), trigger_label(kind))
                    .selected(active)
                    .on_click(move |_, _, cx| {
                        view.update(cx, |this, cx| {
                            this.trigger = kind;
                            cx.notify();
                        });
                    })
            });

        let trigger_row = h_flex()
            .w_full()
            .min_w_0()
            .flex_wrap()
            .gap_1p5()
            .children(trigger_pills);
        let state_group = build_state_filter_group(self.state_filter, &view, cx);
        let accent_group = build_accent_group(self.accent, &view, cx);

        v_flex()
            .debug_selector(|| "hud-custom-rule-builder".into())
            .w_full()
            .min_w_0()
            .p_3()
            .gap_3()
            .rounded(pal.card_radius)
            .border_1()
            .border_color(pal.border)
            .bg(pal.panel)
            .child(labeled_group(tr!("app.hud_rule_trigger"), trigger_row, pal))
            .child(labeled_group(tr!("app.hud_rule_state"), state_group, pal))
            .child(labeled_group(tr!("app.hud_rule_accent"), accent_group, pal))
            .child(labeled_input(
                tr!("app.hud_rule_filter"),
                &self.filter_input,
                pal,
            ))
            .child(labeled_input(
                tr!("app.hud_rule_message"),
                &self.message_input,
                pal,
            ))
            .child(labeled_input(
                tr!("app.hud_rule_duration"),
                &self.rule_duration_input,
                pal,
            ))
            .child(
                h_flex().w_full().justify_end().child(
                    control_button("hud-rule-add")
                        .debug_selector(|| "hud-rule-add".into())
                        .accessibility_label(tr!("app.hud_rule_add"))
                        .primary()
                        .icon(IconName::Plus)
                        .label(tr!("app.hud_rule_add"))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.add_rule(window, cx);
                        })),
                ),
            )
    }
}

impl Render for CustomPopupRulesEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        localize_placeholder(
            &self.filter_input,
            tr!("app.hud_rule_filter_placeholder"),
            window,
            cx,
        );
        localize_placeholder(
            &self.message_input,
            tr!("app.hud_rule_message_placeholder"),
            window,
            cx,
        );
        localize_placeholder(
            &self.rule_duration_input,
            tr!("app.hud_rule_duration_placeholder"),
            window,
            cx,
        );

        let pal = theme::palette(cx);
        let advanced_enabled =
            AppState::try_read(cx).is_some_and(|state| state.app_settings().hud_advanced_mode);
        let enable_row = toggle_row(
            "hud-advanced-enable-row",
            pal,
            tr!("app.hud_advanced_enable"),
            tr!("app.hud_advanced_enable_description"),
            Toggle::new("hud-advanced-enable-toggle")
                .with_size(ComponentSize::Medium)
                .selected(advanced_enabled)
                .on_change(|enabled, _, cx| {
                    let enabled = *enabled;
                    AppState::apply(cx, |state| state.commit_hud_advanced_mode(enabled));
                }),
        );

        v_flex()
            .w_full()
            .min_w_0()
            .gap_4()
            .child(enable_row)
            .when(advanced_enabled, |col| {
                let rules = current_rules(cx);
                col.child(
                    v_flex()
                        .debug_selector(|| "hud-advanced-rules-editor".into())
                        .w_full()
                        .min_w_0()
                        .gap_3()
                        .child(render_rule_list_card(&rules, pal))
                        .child(self.render_builder_card(pal, cx)),
                )
            })
    }
}

/// Build the full `Floating status popups` Settings page with 3 groups:
/// popup events, Advanced Mode custom rules, and layout/appearance.
pub(super) fn popups_page(
    custom_editor: Entity<CustomPopupRulesEditor>,
    sliders: HudPopupSliders,
) -> SettingPage {
    let battery_low = sliders.battery_low.clone();
    let battery_critical = sliders.battery_critical.clone();
    SettingPage::new(tr!("app.hud_popups_title"))
        .icon(IconName::Bell)
        .resettable(false)
        .group(popup_events_group())
        .group(battery_alerts_group(battery_low, battery_critical))
        .group(advanced_rules_group(custom_editor))
        .group(popup_layout_group(sliders))
}

#[expect(
    clippy::too_many_lines,
    reason = "Battery alerts group lays out thresholds, presets, reminder frequency, charge-complete switch, and live previews"
)]
fn battery_alerts_group(
    battery_low: Entity<SliderState>,
    battery_critical: Entity<SliderState>,
) -> SettingGroup {
    SettingGroup::new()
        .title(tr!("battery_alerts.group_title"))
        .description(tr!("battery_alerts.group_description"))
        .item(
            SettingItem::new(
                tr!("battery_alerts.enable_alerts"),
                SettingField::switch(
                    |cx| {
                        AppState::try_read(cx)
                            .is_some_and(|s| s.app_settings().low_battery_notifications)
                    },
                    |enabled, cx| {
                        AppState::apply(cx, |state| {
                            state.commit_low_battery_notifications(enabled)
                        });
                    },
                ),
            )
            .description(tr!("battery_alerts.enable_alerts_description")),
        )
        .item(
            SettingItem::render(move |_, _, cx| {
                let value = u8::from_slider(battery_low.read(cx).value().start());
                SliderRow::new(
                    tr!("battery_alerts.low_threshold"),
                    Slider::new(&battery_low).horizontal(),
                )
                .value(format!("{value}%"), ["40%"])
                .when(value == BatteryAlertSettings::DEFAULT_LOW_PERCENT, |r| {
                    r.marker(tr!("common.default"))
                })
                .description(tr!("battery_alerts.low_threshold_description"))
                .compact()
            })
            .keywords([tr!("battery_alerts.low_threshold")]),
        )
        .item(
            SettingItem::render(move |_, _, cx| {
                let value = u8::from_slider(battery_critical.read(cx).value().start());
                SliderRow::new(
                    tr!("battery_alerts.critical_threshold"),
                    Slider::new(&battery_critical).horizontal(),
                )
                .value(format!("{value}%"), ["20%"])
                .when(
                    value == BatteryAlertSettings::DEFAULT_CRITICAL_PERCENT,
                    |r| r.marker(tr!("common.default")),
                )
                .description(tr!("battery_alerts.critical_threshold_description"))
                .compact()
            })
            .keywords([tr!("battery_alerts.critical_threshold")]),
        )
        .item(
            SettingItem::render(|_, _, cx| {
                let alerts = AppState::try_read(cx)
                    .map_or_else(BatteryAlertSettings::default, |s| {
                        s.app_settings().battery_alerts.resolved()
                    });
                let is_opt_plus =
                    alerts.low_threshold_percent == 15 && alerts.critical_threshold_percent == 5;
                let is_def = alerts.low_threshold_percent
                    == BatteryAlertSettings::DEFAULT_LOW_PERCENT
                    && alerts.critical_threshold_percent
                        == BatteryAlertSettings::DEFAULT_CRITICAL_PERCENT;
                h_flex()
                    .w_full()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(
                        Pill::new(
                            "battery-preset-options-plus",
                            tr!("battery_alerts.preset_options_plus"),
                        )
                        .selected(is_opt_plus)
                        .on_click(|_, _, cx| {
                            AppState::apply(cx, |state| {
                                let mut next = state.app_settings().battery_alerts.resolved();
                                next.low_threshold_percent = 15;
                                next.critical_threshold_percent = 5;
                                state.commit_battery_alerts(next)
                            });
                        }),
                    )
                    .child(
                        Pill::new(
                            "battery-preset-default",
                            tr!("battery_alerts.preset_default"),
                        )
                        .selected(is_def)
                        .on_click(|_, _, cx| {
                            AppState::apply(cx, |state| {
                                let mut next = state.app_settings().battery_alerts.resolved();
                                next.low_threshold_percent =
                                    BatteryAlertSettings::DEFAULT_LOW_PERCENT;
                                next.critical_threshold_percent =
                                    BatteryAlertSettings::DEFAULT_CRITICAL_PERCENT;
                                state.commit_battery_alerts(next)
                            });
                        }),
                    )
            })
            .keywords([
                tr!("battery_alerts.preset_options_plus"),
                tr!("battery_alerts.preset_default"),
            ]),
        )
        .item(
            SettingItem::new(
                tr!("battery_alerts.reminder_label"),
                SettingField::render(|_, _, cx| {
                    let current = AppState::try_read(cx)
                        .map_or(BatteryReminderInterval::OncePerDischarge, |s| {
                            s.app_settings().battery_alerts.repeat_reminder
                        });
                    h_flex().flex_wrap().gap_1p5().children(
                        [
                            (
                                BatteryReminderInterval::OncePerDischarge,
                                "once",
                                tr!("battery_alerts.reminder_once"),
                            ),
                            (
                                BatteryReminderInterval::Every12Hours,
                                "12h",
                                tr!("battery_alerts.reminder_12h"),
                            ),
                            (
                                BatteryReminderInterval::Every24Hours,
                                "24h",
                                tr!("battery_alerts.reminder_24h"),
                            ),
                        ]
                        .into_iter()
                        .map(|(interval, slug, label)| {
                            Pill::new(
                                SharedString::from(format!("battery-reminder-{slug}")),
                                label,
                            )
                            .selected(current == interval)
                            .on_click(move |_, _, cx| {
                                AppState::apply(cx, |state| {
                                    let mut next = state.app_settings().battery_alerts.resolved();
                                    next.repeat_reminder = interval;
                                    state.commit_battery_alerts(next)
                                });
                            })
                        }),
                    )
                }),
            )
            .layout(gpui::Axis::Vertical)
            .description(tr!("battery_alerts.reminder_description")),
        )
        .item(
            SettingItem::new(
                tr!("battery_alerts.notify_charged"),
                SettingField::switch(
                    |cx| {
                        AppState::try_read(cx)
                            .is_some_and(|s| s.app_settings().battery_alerts.notify_when_charged)
                    },
                    |enabled, cx| {
                        AppState::apply(cx, |state| {
                            let mut next = state.app_settings().battery_alerts.resolved();
                            next.notify_when_charged = enabled;
                            state.commit_battery_alerts(next)
                        });
                    },
                ),
            )
            .description(tr!("battery_alerts.notify_charged_description")),
        )
        .item(
            SettingItem::render(|_, _, _| {
                h_flex()
                    .w_full()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(
                        control_button("battery-preview-low")
                            .debug_selector(|| "battery-preview-low".into())
                            .outline()
                            .label(tr!("battery_alerts.preview_low"))
                            .on_click(|_, _, cx| {
                                if let Some(state) = AppState::try_read(cx) {
                                    state.preview_battery_notice(false, false);
                                }
                            }),
                    )
                    .child(
                        control_button("battery-preview-critical")
                            .debug_selector(|| "battery-preview-critical".into())
                            .outline()
                            .label(tr!("battery_alerts.preview_critical"))
                            .on_click(|_, _, cx| {
                                if let Some(state) = AppState::try_read(cx) {
                                    state.preview_battery_notice(true, false);
                                }
                            }),
                    )
                    .child(
                        control_button("battery-preview-charged")
                            .debug_selector(|| "battery-preview-charged".into())
                            .outline()
                            .label(tr!("battery_alerts.preview_charged"))
                            .on_click(|_, _, cx| {
                                if let Some(state) = AppState::try_read(cx) {
                                    state.preview_battery_notice(false, true);
                                }
                            }),
                    )
            })
            .keywords([
                tr!("battery_alerts.preview_low"),
                tr!("battery_alerts.preview_critical"),
                tr!("battery_alerts.preview_charged"),
            ]),
        )
}

fn popup_events_group() -> SettingGroup {
    SettingGroup::new()
        .title(tr!("app.hud_events_title"))
        .description(tr!("app.hud_events_description"))
        .item(popup_event_switch(
            tr!("app.smooth_scroll_notifications"),
            tr!("app.smooth_scroll_notifications_description"),
            |events| events.smooth_scroll,
            |events, enabled| events.smooth_scroll = enabled,
        ))
        .item(lock_key_notifications_item())
        .item(popup_event_switch(
            tr!("app.backlight_notifications"),
            tr!("app.backlight_notifications_description"),
            |events| events.backlight,
            |events, enabled| events.backlight = enabled,
        ))
        .item(popup_event_switch(
            tr!("app.dpi_notifications"),
            tr!("app.dpi_notifications_description"),
            |events| events.dpi,
            |events, enabled| events.dpi = enabled,
        ))
        .item(popup_event_switch(
            tr!("app.smartshift_notifications"),
            tr!("app.smartshift_notifications_description"),
            |events| events.smartshift,
            |events, enabled| events.smartshift = enabled,
        ))
        .item(low_battery_notifications_item())
        .item(popup_event_switch(
            tr!("app.device_connection_notifications"),
            tr!("app.device_connection_notifications_description"),
            |events| events.device_connection,
            |events, enabled| events.device_connection = enabled,
        ))
        .item(popup_event_switch(
            tr!("app.profile_switch_notifications"),
            tr!("app.profile_switch_notifications_description"),
            |events| events.profile_switch,
            |events, enabled| events.profile_switch = enabled,
        ))
        .item(popup_event_switch(
            tr!("app.host_switch_notifications"),
            tr!("app.host_switch_notifications_description"),
            |events| events.host_switch,
            |events, enabled| events.host_switch = enabled,
        ))
        .item(popup_event_switch(
            tr!("app.mic_mute_notifications"),
            tr!("app.mic_mute_notifications_description"),
            |events| events.mic_mute,
            |events, enabled| events.mic_mute = enabled,
        ))
        .item(popup_event_switch(
            tr!("app.fn_lock_notifications"),
            tr!("app.fn_lock_notifications_description"),
            |events| events.fn_lock,
            |events, enabled| events.fn_lock = enabled,
        ))
}

fn advanced_rules_group(custom_editor: Entity<CustomPopupRulesEditor>) -> SettingGroup {
    SettingGroup::new()
        .title(tr!("app.hud_advanced_title"))
        .description(tr!("app.hud_advanced_description"))
        .item(
            SettingItem::render(move |_, _, _| custom_editor.clone()).keywords([
                tr!("app.hud_advanced_title"),
                tr!("app.hud_advanced_enable"),
                tr!("app.hud_advanced_enable_description"),
                tr!("app.hud_rule_add"),
                tr!("app.hud_rule_trigger"),
                tr!("app.hud_rule_state"),
                tr!("app.hud_rule_filter"),
                tr!("app.hud_rule_message"),
                tr!("app.hud_rule_duration"),
                tr!("app.hud_rule_accent"),
            ]),
        )
}

fn popup_layout_group(sliders: HudPopupSliders) -> SettingGroup {
    let HudPopupSliders {
        opacity,
        margin,
        duration_tenths,
        duration_input,
        ..
    } = sliders;

    SettingGroup::new()
        .title(tr!("app.hud_layout_title"))
        .description(tr!("app.hud_layout_description"))
        .item(
            SettingItem::new(
                tr!("app.hud_position"),
                SettingField::render(|_, _, cx| position_grid_picker(cx)),
            )
            .layout(gpui::Axis::Vertical)
            .description(tr!("app.hud_position_description")),
        )
        .item(
            SettingItem::new(
                tr!("app.hud_display"),
                SettingField::render(|_, _, cx| display_target_segment(cx)),
            )
            .layout(gpui::Axis::Vertical)
            .description(tr!("app.hud_display_description")),
        )
        .item(hud_opacity_item(opacity))
        .item(hud_margin_item(margin))
        .item(hud_duration_item(duration_tenths, duration_input))
        .item(
            SettingItem::render(|_, _, cx| hud_actions_row(cx))
                .keywords([tr!("app.hud_preview"), tr!("app.hud_reset_defaults")]),
        )
}

fn popup_event_switch(
    title: SharedString,
    description: SharedString,
    get: fn(&PopupEventSettings) -> bool,
    set: fn(&mut PopupEventSettings, bool),
) -> SettingItem {
    SettingItem::new(
        title,
        SettingField::switch(
            move |cx| {
                AppState::try_read(cx).is_some_and(|state| get(&state.app_settings().popup_events))
            },
            move |enabled, cx| {
                let mut events = AppState::try_read(cx)
                    .map_or_else(PopupEventSettings::default, |state| {
                        state.app_settings().popup_events
                    });
                set(&mut events, enabled);
                AppState::apply(cx, |state| state.commit_popup_events(events));
            },
        ),
    )
    .description(description)
}

fn low_battery_notifications_item() -> SettingItem {
    SettingItem::new(
        tr!("app.low_battery_notifications"),
        SettingField::switch(
            |cx| AppState::try_read(cx).is_some_and(|s| s.app_settings().low_battery_notifications),
            |enabled, cx| {
                AppState::apply(cx, |state| state.commit_low_battery_notifications(enabled));
            },
        ),
    )
    .description(tr!("app.low_battery_notifications_description"))
}

fn lock_key_notifications_item() -> SettingItem {
    SettingItem::new(
        tr!("app.lock_key_notifications"),
        SettingField::switch(
            |cx| AppState::try_read(cx).is_some_and(|s| s.app_settings().lock_key_notifications),
            |enabled, cx| {
                AppState::apply(cx, |state| state.commit_lock_key_notifications(enabled));
            },
        ),
    )
    .description(if cfg!(target_os = "macos") {
        tr!("app.lock_key_notifications_description_macos")
    } else {
        tr!("app.lock_key_notifications_description")
    })
}

fn current_rules(cx: &App) -> Vec<CustomPopupRule> {
    AppState::try_read(cx).map_or_else(Vec::new, |state| {
        state.app_settings().hud_custom_rules.clone()
    })
}

fn mutate_rules(cx: &mut App, mutate: impl FnOnce(&mut Vec<CustomPopupRule>)) {
    let mut rules = current_rules(cx);
    mutate(&mut rules);
    AppState::apply(cx, |state| state.commit_hud_custom_rules(rules));
}

fn next_rule_id(existing: &[CustomPopupRule]) -> String {
    let mut next_num = existing
        .iter()
        .filter_map(|rule| rule.id.strip_prefix("rule-")?.parse::<usize>().ok())
        .max()
        .unwrap_or(0)
        .saturating_add(1);
    loop {
        let candidate = format!("rule-{next_num}");
        if !existing.iter().any(|rule| rule.id == candidate) {
            return candidate;
        }
        next_num = next_num.saturating_add(1);
    }
}

fn render_rule_list_card(rules: &[CustomPopupRule], pal: Palette) -> gpui::Div {
    let total = rules.len();
    let card = v_flex()
        .debug_selector(|| "hud-custom-rules-list".into())
        .w_full()
        .p_3()
        .gap_2()
        .rounded(pal.card_radius)
        .border_1()
        .border_color(pal.border)
        .bg(pal.panel);
    if rules.is_empty() {
        return card.child(
            div()
                .text_caption()
                .text_color(pal.text_muted)
                .child(tr!("app.hud_rule_empty")),
        );
    }
    card.children(
        rules
            .iter()
            .enumerate()
            .map(|(index, rule)| render_rule_row(index, total, rule, pal)),
    )
}

fn render_rule_row(index: usize, total: usize, rule: &CustomPopupRule, pal: Palette) -> gpui::Div {
    let title = trigger_label(rule.trigger);
    let state_badge = state_filter_label(rule.state_filter);
    let filter_badge = rule
        .target_filter
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(ToOwned::to_owned);
    let template_preview = if rule.message_template.trim().is_empty() {
        accent_label(rule.accent)
    } else {
        SharedString::from(rule.message_template.clone())
    };
    let preview_rule = rule.clone();

    h_flex()
        .debug_selector(move || format!("hud-rule-row-{index}"))
        .w_full()
        .items_center()
        .justify_between()
        .gap_2()
        .px_2()
        .py_1p5()
        .rounded(pal.control_radius)
        .border_1()
        .border_color(pal.border)
        .bg(pal.control)
        .child(
            Toggle::new(("hud-rule-toggle", index))
                .selected(rule.enabled)
                .accessibility_label(title.clone())
                .on_change(move |enabled, _, cx| {
                    let enabled = *enabled;
                    mutate_rules(cx, |rules| {
                        if let Some(item) = rules.get_mut(index) {
                            item.enabled = enabled;
                        }
                    });
                }),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_0p5()
                .child(
                    h_flex()
                        .w_full()
                        .min_w_0()
                        .items_center()
                        .gap_1p5()
                        .flex_wrap()
                        .child(
                            div()
                                .text_body()
                                .text_color(if rule.enabled {
                                    pal.text_primary
                                } else {
                                    pal.text_muted
                                })
                                .child(title),
                        )
                        .child(caption_badge(state_badge, pal))
                        .when_some(filter_badge, |row, filter| {
                            row.child(caption_badge(SharedString::from(filter), pal))
                        })
                        .when_some(rule.duration_ms, |row, ms| {
                            row.child(caption_badge(SharedString::from(format!("{ms} ms")), pal))
                        }),
                )
                .child(
                    div()
                        .text_caption()
                        .text_color(pal.text_muted)
                        .truncate()
                        .child(template_preview),
                ),
        )
        .child(rule_row_actions(index, total, preview_rule))
}

fn rule_row_actions(index: usize, total: usize, preview_rule: CustomPopupRule) -> gpui::Div {
    h_flex()
        .items_center()
        .gap_1()
        .flex_none()
        .child(
            Button::new(("hud-rule-test", index))
                .debug_selector(move || format!("hud-rule-test-{index}"))
                .accessibility_label(tr!("app.hud_rule_test"))
                .compact()
                .outline()
                .label(tr!("app.hud_rule_test"))
                .on_click(move |_, _, cx| {
                    if let Some(state) = AppState::try_read(cx) {
                        state.preview_custom_popup_rule(&preview_rule);
                    }
                }),
        )
        .child(
            Button::new(("hud-rule-up", index))
                .accessibility_label(tr!("tray.move_up"))
                .compact()
                .ghost()
                .icon(IconName::ArrowUp)
                .disabled(index == 0)
                .on_click(move |_, _, cx| {
                    mutate_rules(cx, |rules| {
                        if index > 0 && index < rules.len() {
                            rules.swap(index - 1, index);
                        }
                    });
                }),
        )
        .child(
            Button::new(("hud-rule-down", index))
                .accessibility_label(tr!("tray.move_down"))
                .compact()
                .ghost()
                .icon(IconName::ArrowDown)
                .disabled(index + 1 >= total)
                .on_click(move |_, _, cx| {
                    mutate_rules(cx, |rules| {
                        if index + 1 < rules.len() {
                            rules.swap(index, index + 1);
                        }
                    });
                }),
        )
        .child(
            Button::new(("hud-rule-remove", index))
                .accessibility_label(tr!("tray.remove_item"))
                .compact()
                .ghost()
                .icon(IconName::Close)
                .on_click(move |_, _, cx| {
                    mutate_rules(cx, |rules| {
                        if index < rules.len() {
                            rules.remove(index);
                        }
                    });
                }),
        )
}

fn caption_badge(text: SharedString, pal: Palette) -> gpui::Div {
    div()
        .max_w(px(180.))
        .px_1p5()
        .py_0p5()
        .rounded(pal.control_radius)
        .border_1()
        .border_color(pal.border)
        .bg(pal.muted)
        .truncate()
        .text_caption()
        .text_color(pal.text_muted)
        .child(text)
}

fn labeled_group(label: SharedString, control: impl IntoElement, pal: Palette) -> gpui::Div {
    v_flex()
        .w_full()
        .min_w_0()
        .gap_1p5()
        .child(div().text_caption().text_color(pal.text_muted).child(label))
        .child(control)
}

fn labeled_input(label: SharedString, state: &Entity<InputState>, pal: Palette) -> gpui::Div {
    v_flex()
        .w_full()
        .min_w_0()
        .gap_1()
        .child(div().text_caption().text_color(pal.text_muted).child(label))
        .child(control_input(state))
}

fn build_state_filter_group(
    selected: PopupStateFilter,
    view: &Entity<CustomPopupRulesEditor>,
    cx: &App,
) -> gpui::Div {
    h_flex()
        .debug_selector(|| "hud-rule-state-group".into())
        .w_full()
        .min_w_0()
        .flex_wrap()
        .gap_1p5()
        .children(
            PopupStateFilter::ALL
                .into_iter()
                .enumerate()
                .map(|(ix, filter)| {
                    let active = selected == filter;
                    let label = state_filter_label(filter);
                    let view = view.clone();
                    control_button(("hud-rule-state", ix))
                        .debug_selector(move || format!("hud-rule-state-{ix}"))
                        .accessibility_label(label.clone())
                        .outline()
                        .label(label)
                        .selected(active)
                        .selected_segment(active, cx)
                        .on_click(move |_, _, cx| {
                            view.update(cx, |this, cx| {
                                this.state_filter = filter;
                                cx.notify();
                            });
                        })
                }),
        )
}

fn build_accent_group(
    selected: PopupAccent,
    view: &Entity<CustomPopupRulesEditor>,
    cx: &App,
) -> gpui::Div {
    h_flex()
        .debug_selector(|| "hud-rule-accent-group".into())
        .w_full()
        .min_w_0()
        .flex_wrap()
        .gap_1p5()
        .children(
            PopupAccent::ALL
                .into_iter()
                .enumerate()
                .map(|(ix, accent)| {
                    let active = selected == accent;
                    let label = accent_label(accent);
                    let view = view.clone();
                    control_button(("hud-rule-accent", ix))
                        .debug_selector(move || format!("hud-rule-accent-{ix}"))
                        .accessibility_label(label.clone())
                        .outline()
                        .label(label)
                        .selected(active)
                        .selected_segment(active, cx)
                        .on_click(move |_, _, cx| {
                            view.update(cx, |this, cx| {
                                this.accent = accent;
                                cx.notify();
                            });
                        })
                }),
        )
}

fn trigger_label(trigger: PopupTriggerKind) -> SharedString {
    match trigger {
        PopupTriggerKind::SmoothScrollChanged => tr!("app.hud_trigger_smooth_scroll"),
        PopupTriggerKind::LockKeyChanged => tr!("app.hud_trigger_lock_key"),
        PopupTriggerKind::BacklightChanged => tr!("app.hud_trigger_backlight"),
        PopupTriggerKind::DpiChanged => tr!("app.hud_trigger_dpi"),
        PopupTriggerKind::WheelModeChanged => tr!("app.hud_trigger_wheel_mode"),
        PopupTriggerKind::BatteryStateChanged => tr!("app.hud_trigger_battery"),
        PopupTriggerKind::DeviceConnectionChanged => tr!("app.hud_trigger_device_connection"),
        PopupTriggerKind::ActiveAppChanged => tr!("app.hud_trigger_active_app"),
        PopupTriggerKind::HostOrFlowChanged => tr!("app.hud_trigger_host_switch"),
        PopupTriggerKind::KeypadPageChanged => tr!("app.hud_trigger_keypad_page"),
        PopupTriggerKind::MicMuteChanged => tr!("app.hud_trigger_mic_mute"),
        PopupTriggerKind::FnLockChanged => tr!("app.hud_trigger_fn_lock"),
    }
}

fn state_filter_label(filter: PopupStateFilter) -> SharedString {
    match filter {
        PopupStateFilter::Any => tr!("app.hud_rule_state_any"),
        PopupStateFilter::Enabled => tr!("app.hud_rule_state_enabled"),
        PopupStateFilter::Disabled => tr!("app.hud_rule_state_disabled"),
    }
}

fn accent_label(accent: PopupAccent) -> SharedString {
    match accent {
        PopupAccent::Neutral => tr!("app.hud_rule_accent_neutral"),
        PopupAccent::Accent => tr!("app.hud_rule_accent_accent"),
        PopupAccent::Success => tr!("app.hud_rule_accent_success"),
        PopupAccent::Caution => tr!("app.hud_rule_accent_caution"),
        PopupAccent::Critical => tr!("app.hud_rule_accent_critical"),
    }
}

fn current_hud(cx: &App) -> HudOverlaySettings {
    AppState::try_read(cx).map_or_else(HudOverlaySettings::default, |state| {
        state.app_settings().hud_overlay.resolved()
    })
}

fn update_hud(cx: &mut App, mutate: impl FnOnce(&mut HudOverlaySettings)) {
    let mut hud = current_hud(cx);
    mutate(&mut hud);
    AppState::apply(cx, |state| state.commit_hud_overlay(hud));
}

pub(super) fn position_label(position: HudPosition) -> SharedString {
    match position {
        HudPosition::TopLeft => tr!("app.hud_pos_top_left"),
        HudPosition::TopCenter => tr!("app.hud_pos_top_center"),
        HudPosition::TopRight => tr!("app.hud_pos_top_right"),
        HudPosition::Center => tr!("app.hud_pos_center"),
        HudPosition::BottomLeft => tr!("app.hud_pos_bottom_left"),
        HudPosition::BottomCenter => tr!("app.hud_pos_bottom_center"),
        HudPosition::BottomRight => tr!("app.hud_pos_bottom_right"),
    }
}

fn display_label(target: HudDisplayTarget) -> SharedString {
    match target {
        HudDisplayTarget::ActiveCursor => tr!("app.hud_display_cursor"),
        HudDisplayTarget::Primary => tr!("app.hud_display_primary"),
    }
}

/// Visual 16:10 miniature screen grid with 7 selectable Fluent 2 anchor cells.
fn position_grid_picker(cx: &App) -> gpui::Div {
    let pal = theme::palette(cx);
    let accent = cx.theme().primary;
    let on_accent = cx.theme().primary_foreground;
    let selected = current_hud(cx).position;

    let cell = |id: &'static str, pos: HudPosition| {
        let active = selected == pos;
        let label = position_label(pos);
        BaseButton::new(id)
            .debug_selector(move || id.into())
            .accessibility_label(label)
            .flex_1()
            .h(px(theme::COMPACT_CONTROL_H))
            .rounded(pal.control_radius)
            .border_1()
            .border_color(if active { accent } else { pal.border })
            .bg(if active { accent } else { pal.control })
            .text_color(if active { on_accent } else { pal.text_muted })
            .cursor_pointer()
            .flex()
            .items_center()
            .justify_center()
            .when(!active, |btn| btn.pressable_fill(false, pal))
            .focus_visible(move |s| s.focus_ring(pal))
            .child(div().w(px(14.)).h(px(4.)).rounded(px(2.)).bg(if active {
                on_accent
            } else if pal.is_high_contrast {
                pal.text_muted
            } else {
                pal.text_muted.opacity(0.6)
            }))
            .on_click(move |_, _, cx| {
                update_hud(cx, |hud| hud.position = pos);
            })
    };

    h_flex()
        .w_full()
        .min_w_0()
        .flex_wrap()
        .items_center()
        .gap_4()
        .child(
            v_flex()
                .w(px(228.))
                .p_2()
                .gap_1p5()
                .rounded(pal.card_radius)
                .border_1()
                .border_color(pal.border)
                .bg(pal.panel)
                .child(
                    h_flex()
                        .w_full()
                        .gap_1p5()
                        .child(cell("hud-pos-top-left", HudPosition::TopLeft))
                        .child(cell("hud-pos-top-center", HudPosition::TopCenter))
                        .child(cell("hud-pos-top-right", HudPosition::TopRight)),
                )
                .child(
                    h_flex()
                        .w_full()
                        .gap_1p5()
                        .child(div().flex_1().h(px(theme::COMPACT_CONTROL_H)))
                        .child(cell("hud-pos-center", HudPosition::Center))
                        .child(div().flex_1().h(px(theme::COMPACT_CONTROL_H))),
                )
                .child(
                    h_flex()
                        .w_full()
                        .gap_1p5()
                        .child(cell("hud-pos-bottom-left", HudPosition::BottomLeft))
                        .child(cell("hud-pos-bottom-center", HudPosition::BottomCenter))
                        .child(cell("hud-pos-bottom-right", HudPosition::BottomRight)),
                ),
        )
        .child(
            div()
                .text_caption()
                .text_color(pal.text_primary)
                .child(position_label(selected)),
        )
}

fn display_target_segment(cx: &App) -> gpui::Div {
    let selected = current_hud(cx).display;
    h_flex()
        .debug_selector(|| "hud-display-target".into())
        .w_full()
        .min_w_0()
        .flex_wrap()
        .gap_1p5()
        .children(HudDisplayTarget::ALL.into_iter().map(|target| {
            let active = selected == target;
            let id = match target {
                HudDisplayTarget::ActiveCursor => "hud-display-cursor",
                HudDisplayTarget::Primary => "hud-display-primary",
            };
            let label = display_label(target);
            control_button(id)
                .debug_selector(move || id.into())
                .accessibility_label(label.clone())
                .outline()
                .label(label)
                .selected(active)
                .selected_segment(active, cx)
                .on_click(move |_, _, cx| {
                    update_hud(cx, |hud| hud.display = target);
                })
        }))
}

fn hud_opacity_item(slider: Entity<SliderState>) -> SettingItem {
    let title = tr!("app.hud_opacity");
    let description = tr!("app.hud_opacity_description");
    SettingItem::render({
        let (title, description) = (title.clone(), description.clone());
        move |_, _, cx| {
            let value = u8::from_slider(slider.read(cx).value().start());
            SliderRow::new(title.clone(), Slider::new(&slider).horizontal())
                .value(format!("{value}%"), ["100%"])
                .when(
                    value == HudOverlaySettings::DEFAULT_OPACITY_PERCENT,
                    |row| row.marker(tr!("common.default")),
                )
                .description(description.clone())
                .compact()
        }
    })
    .keywords([title, description])
}

fn hud_margin_item(slider: Entity<SliderState>) -> SettingItem {
    let title = tr!("app.hud_margin");
    let description = tr!("app.hud_margin_description");
    SettingItem::render({
        let (title, description) = (title.clone(), description.clone());
        move |_, _, cx| {
            let value = u16::from_slider(slider.read(cx).value().start());
            SliderRow::new(title.clone(), Slider::new(&slider).horizontal())
                .value(format!("{value} px"), ["120 px"])
                .when(value == HudOverlaySettings::DEFAULT_MARGIN_PX, |row| {
                    row.marker(tr!("common.default"))
                })
                .description(description.clone())
                .compact()
        }
    })
    .keywords([title, description])
}

fn hud_duration_item(
    slider: Entity<SliderState>,
    duration_input: Entity<InputState>,
) -> SettingItem {
    let title = tr!("app.hud_duration");
    let description = tr!("app.hud_duration_description");
    SettingItem::render({
        let (title, description) = (title.clone(), description.clone());
        move |_, _, cx| {
            let pal = theme::palette(cx);
            let current_ms = current_hud(cx).duration_ms;
            let tenths = u8::from_slider(slider.read(cx).value().start());
            let label = format!("{}.{} s", tenths / 10, tenths % 10);

            v_flex()
                .w_full()
                .min_w_0()
                .gap_2()
                .child(
                    SliderRow::new(title.clone(), Slider::new(&slider).horizontal())
                        .value(label, ["10.0 s"])
                        .when(
                            current_ms == HudOverlaySettings::DEFAULT_DURATION_MS
                                && u16::from(tenths) * 100
                                    == HudOverlaySettings::DEFAULT_DURATION_MS,
                            |row| row.marker(tr!("common.default")),
                        )
                        .description(description.clone())
                        .compact(),
                )
                .child(hud_duration_custom_controls(
                    current_ms,
                    &slider,
                    &duration_input,
                    pal,
                ))
        }
    })
    .keywords([title, description])
}

fn hud_duration_custom_controls(
    current_ms: u16,
    slider: &Entity<SliderState>,
    duration_input: &Entity<InputState>,
    pal: Palette,
) -> gpui::Div {
    let is_custom_ms = !HudOverlaySettings::DURATION_PRESETS_MS.contains(&current_ms);
    let slider_for_apply = slider.clone();
    let input_for_apply = duration_input.clone();

    v_flex()
        .w_full()
        .min_w_0()
        .gap_2()
        .child(
            h_flex()
                .debug_selector(|| "hud-duration-presets".into())
                .w_full()
                .min_w_0()
                .flex_wrap()
                .gap_1p5()
                .children(
                    HudOverlaySettings::DURATION_PRESETS_MS
                        .into_iter()
                        .map(|ms| {
                            let slider_for_pill = slider.clone();
                            Pill::new(("hud-duration-preset", usize::from(ms)), format!("{ms} ms"))
                                .selected(current_ms == ms)
                                .on_click(move |_, window, cx| {
                                    update_hud(cx, |hud| hud.duration_ms = ms);
                                    let snapped_tenths = duration_ms_to_tenths(ms);
                                    slider_for_pill.update(cx, |state, cx| {
                                        state.set_value(f32::from(snapped_tenths), window, cx);
                                    });
                                })
                        }),
                ),
        )
        .child(
            h_flex()
                .w_full()
                .min_w_0()
                .items_center()
                .gap_1p5()
                .child(
                    div()
                        .debug_selector(|| "hud-duration-active-ms".into())
                        .flex_none()
                        .px_1p5()
                        .py_0p5()
                        .rounded(pal.control_radius)
                        .border_1()
                        .border_color(if is_custom_ms { pal.accent } else { pal.border })
                        .bg(if is_custom_ms {
                            theme::accent_tint_for(pal.accent)
                        } else {
                            pal.control
                        })
                        .text_caption()
                        .text_color(if is_custom_ms {
                            pal.text_accent
                        } else {
                            pal.text_muted
                        })
                        .child(format!("{current_ms} ms")),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .debug_selector(|| "hud-duration-custom-input".into())
                        .child(control_input(duration_input)),
                )
                .child(
                    Button::new("hud-duration-custom-apply")
                        .debug_selector(|| "hud-duration-custom-apply".into())
                        .compact()
                        .outline()
                        .label(tr!("backlight.custom_duration_apply"))
                        .on_click(move |_, window, cx| {
                            if let Some(ms) =
                                parse_hud_duration_ms(&input_for_apply.read(cx).value())
                            {
                                update_hud(cx, |hud| hud.duration_ms = ms);
                                let snapped_tenths = duration_ms_to_tenths(ms);
                                slider_for_apply.update(cx, |state, cx| {
                                    state.set_value(f32::from(snapped_tenths), window, cx);
                                });
                                input_for_apply.update(cx, |state, cx| {
                                    state.set_value(ms.to_string(), window, cx);
                                });
                            }
                        }),
                ),
        )
}

fn hud_actions_row(cx: &App) -> gpui::Div {
    let is_default = current_hud(cx).is_default();

    h_flex()
        .w_full()
        .min_w_0()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap_2()
        .child(
            control_button("hud-preview-button")
                .debug_selector(|| "hud-preview-button".into())
                .accessibility_label(tr!("app.hud_preview"))
                .primary()
                .label(tr!("app.hud_preview"))
                .on_click(|_, _, cx| {
                    if let Some(state) = AppState::try_read(cx) {
                        state.preview_hud_overlay();
                    }
                }),
        )
        .child(
            control_button("hud-reset-defaults")
                .debug_selector(|| "hud-reset-defaults".into())
                .accessibility_label(tr!("app.hud_reset_defaults"))
                .outline()
                .disabled(is_default)
                .label(tr!("app.hud_reset_defaults"))
                .on_click(|_, _, cx| {
                    AppState::apply(cx, |state| {
                        state.commit_hud_overlay(HudOverlaySettings::default())
                    });
                }),
        )
}

#[cfg(test)]
mod tests {
    use super::{
        MAX_DURATION_TENTHS, MIN_DURATION_TENTHS, duration_ms_to_tenths, parse_hud_duration_ms,
    };

    #[test]
    fn hud_duration_helpers_cover_500_to_10000_ms_range_and_1ms_precision() {
        assert_eq!(MIN_DURATION_TENTHS, 5);
        assert_eq!(MAX_DURATION_TENTHS, 100);
        assert_eq!(parse_hud_duration_ms(""), None);
        assert_eq!(parse_hud_duration_ms("abc"), None);
        assert_eq!(parse_hud_duration_ms("100"), Some(500));
        assert_eq!(parse_hud_duration_ms("1750"), Some(1750));
        assert_eq!(parse_hud_duration_ms("2200 ms"), Some(2200));
        assert_eq!(parse_hud_duration_ms("25000"), Some(10_000));

        assert_eq!(duration_ms_to_tenths(500), 5);
        assert_eq!(duration_ms_to_tenths(1750), 18);
        assert_eq!(duration_ms_to_tenths(10_000), 100);
    }
}
