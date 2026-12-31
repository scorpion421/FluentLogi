//! The Device tab's backlight card: a keyboard's HID++ `0x1982` backlight.
//!
//! Nothing is stored on this computer - the keyboard keeps its backlight in
//! its own memory and changes it by itself - so every row shows the
//! keyboard's last reading, and only the controls that reading says it
//! accepts are offered. Each one goes through [`AppState::commit_backlight`],
//! which shows the change at once and lets the keyboard's read-back replace
//! it.

use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, Styled as _, Subscription, Window, div,
    prelude::FluentBuilder as _, px,
};
use gpui_kit::component::{
    Disableable as _, Icon, IconName, Selectable as _,
    button::Button,
    h_flex,
    input::{InputEvent, InputState},
    v_flex,
};
use openlogi_core::hid::{
    BacklightChange, BacklightControls, BacklightDuration, BacklightEffect, BacklightMode,
    BacklightState, BacklightStatus, backlight::max_backlight_level,
};

use crate::state::{AppState, BacklightLoad, DeviceKey, DurationSteps, StateEvent};
use crate::ui::components::{
    PanelCard, Pill, Toggle, control_button, control_input, localize_placeholder, toggle_row,
};
use crate::ui::status::{retry_line, status_line};
use crate::ui::theme::{self, Palette, Typography as _};

/// What the card needs about the selected device.
#[derive(Clone)]
pub(super) struct BacklightFacts {
    key: DeviceKey,
    load: BacklightLoad,
    reachable: bool,
    /// Which timer steps are on screen. Not a keyboard setting.
    steps: DurationSteps,
}

impl BacklightFacts {
    /// The selected device's backlight facts, or `None` when nothing is
    /// selected or the device reports no backlight control.
    pub(super) fn current(cx: &App) -> Option<Self> {
        let state = AppState::try_read(cx)?;
        if !state.current_backlight_supported() {
            return None;
        }
        let record = state.current_record()?;
        Some(Self {
            key: record.device_key(),
            load: state.current_backlight_load(),
            reachable: record.route.is_some(),
            steps: state.duration_steps(),
        })
    }

    /// Whether the card has anything to show on the Device tab.
    pub(super) const fn is_visible(&self) -> bool {
        match &self.load {
            BacklightLoad::Ready(_) | BacklightLoad::Failed(_) => true,
            BacklightLoad::Unknown | BacklightLoad::Loading => self.reachable,
            BacklightLoad::Unsupported(_) => false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TimerKind {
    HandsOut,
    HandsIn,
    Powered,
}

impl TimerKind {
    const fn make_change(self) -> fn(BacklightDuration) -> BacklightChange {
        match self {
            Self::HandsOut => BacklightChange::Duration,
            Self::HandsIn => BacklightChange::HandsInDuration,
            Self::Powered => BacklightChange::PoweredDuration,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TimerInputFeedback {
    Snapped(BacklightDuration),
    Invalid,
}

#[derive(Default)]
struct TimerInputSlot {
    input: Option<Entity<InputState>>,
    feedback: Option<TimerInputFeedback>,
    clear_pending: bool,
}

/// Persistent view hosting the Device tab's `0x1982` backlight card so custom
/// duration `InputState`s retain cursor focus and quantum-snap feedback across
/// background refreshes.
pub(crate) struct BacklightPanel {
    device_key: Option<DeviceKey>,
    hands_out: TimerInputSlot,
    hands_in: TimerInputSlot,
    powered: TimerInputSlot,
    #[cfg(test)]
    test_facts: Option<BacklightFacts>,
    #[expect(dead_code, reason = "held to keep the AppState subscription alive")]
    state_obs: Option<Subscription>,
}

impl BacklightPanel {
    pub(crate) fn new(cx: &mut Context<Self>) -> Self {
        let state_obs = AppState::try_global(cx).map(|state| {
            cx.subscribe(&state, |_, _, event: &StateEvent, cx| {
                if matches!(
                    event,
                    StateEvent::BacklightChanged(_)
                        | StateEvent::DeviceSelected(_)
                        | StateEvent::InventoryChanged
                        | StateEvent::LanguageChanged
                        | StateEvent::SettingsChanged
                ) {
                    cx.notify();
                }
            })
        });
        Self {
            device_key: None,
            hands_out: TimerInputSlot::default(),
            hands_in: TimerInputSlot::default(),
            powered: TimerInputSlot::default(),
            #[cfg(test)]
            test_facts: None,
            state_obs,
        }
    }

    #[cfg(test)]
    fn with_test_facts(facts: BacklightFacts, cx: &mut Context<Self>) -> Self {
        let mut panel = Self::new(cx);
        panel.test_facts = Some(facts);
        panel
    }

    fn slot_mut(&mut self, kind: TimerKind) -> &mut TimerInputSlot {
        match kind {
            TimerKind::HandsOut => &mut self.hands_out,
            TimerKind::HandsIn => &mut self.hands_in,
            TimerKind::Powered => &mut self.powered,
        }
    }

    fn slot(&self, kind: TimerKind) -> &TimerInputSlot {
        match kind {
            TimerKind::HandsOut => &self.hands_out,
            TimerKind::HandsIn => &self.hands_in,
            TimerKind::Powered => &self.powered,
        }
    }

    fn clear_all_feedback(&mut self) {
        self.hands_out.feedback = None;
        self.hands_in.feedback = None;
        self.powered.feedback = None;
    }

    fn ensure_timer_input(
        &mut self,
        kind: TimerKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        let placeholder = tr!("backlight.custom_duration_placeholder");
        let slot = self.slot_mut(kind);
        let input = if let Some(existing) = &slot.input {
            localize_placeholder(existing, placeholder, window, cx);
            existing.clone()
        } else {
            let created = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
            cx.subscribe_in(
                &created,
                window,
                move |this, _, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => {
                        if this.slot(kind).feedback.is_some() {
                            this.slot_mut(kind).feedback = None;
                            cx.notify();
                        }
                    }
                    InputEvent::PressEnter { .. } => {
                        this.submit_custom_duration(kind, window, cx);
                    }
                    _ => {}
                },
            )
            .detach();
            self.slot_mut(kind).input = Some(created.clone());
            created
        };
        if self.slot(kind).clear_pending {
            self.slot_mut(kind).clear_pending = false;
            if !input.read(cx).value().is_empty() {
                input.update(cx, |state, cx| state.set_value("", window, cx));
            }
        }
        input
    }

    #[cfg_attr(
        not(test),
        expect(
            clippy::unused_self,
            reason = "updates in-memory test_facts snapshot in unit tests"
        )
    )]
    fn dispatch_change(&mut self, change: BacklightChange, cx: &mut Context<Self>) {
        #[cfg(test)]
        if let Some(facts) = &mut self.test_facts
            && let BacklightLoad::Ready(current) = &facts.load
            && current.accepts(change)
        {
            facts.load = BacklightLoad::Ready(std::sync::Arc::new(current.changed(change)));
        }
        commit(cx, change);
        cx.notify();
    }

    fn submit_custom_duration(
        &mut self,
        kind: TimerKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(input) = self.slot(kind).input.clone() else {
            return;
        };
        let raw = input.read(cx).value().to_string();
        if let Some((duration, was_adjusted)) = BacklightDuration::parse_and_snap(&raw) {
            self.slot_mut(kind).feedback =
                was_adjusted.then_some(TimerInputFeedback::Snapped(duration));
            input.update(cx, |state, cx| {
                state.set_value(format!("{}s", duration.seconds()), window, cx);
            });
            let make_change = kind.make_change();
            self.dispatch_change(make_change(duration), cx);
        } else {
            self.slot_mut(kind).feedback = Some(TimerInputFeedback::Invalid);
            cx.notify();
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "composes all independent 0x1982 backlight controls in display order"
    )]
    fn render_rows(
        &self,
        state: BacklightState,
        steps: DurationSteps,
        pal: Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let view = cx.entity();
        let lit_row = toggle_row(
            "backlight-row",
            pal,
            tr!("device.light_the_keys"),
            lit_caption(state),
            Toggle::new("backlight-toggle")
                .selected(state.enabled)
                .on_change({
                    let view = view.clone();
                    move |on, _window, cx| {
                        let enabled = *on;
                        view.update(cx, |this, cx| {
                            this.dispatch_change(BacklightChange::Enabled(enabled), cx);
                        });
                    }
                }),
        );

        let has_hands_in = state
            .controls
            .contains(BacklightControls::HANDS_IN_DURATION);
        let hands_out_title = if has_hands_in {
            tr!("backlight.hands_out_duration")
        } else {
            tr!("device.backlight_duration")
        };
        let hands_out_desc = if has_hands_in {
            tr!("backlight.hands_out_description")
        } else {
            tr!("device.backlight_duration_description")
        };

        v_flex()
            .w_full()
            .min_w_0()
            .gap_4()
            .child(lit_row)
            .when(
                state.controls.contains(BacklightControls::AUTOMATIC),
                |rows| {
                    let view = view.clone();
                    rows.child(toggle_row(
                        "automatic-brightness-row",
                        pal,
                        tr!("device.automatic_brightness"),
                        automatic_caption(state),
                        Toggle::new("automatic-brightness-toggle")
                            .selected(state.is_automatic())
                            .disabled(!state.enabled)
                            .on_change(move |on, _window, cx| {
                                let auto = *on;
                                view.update(cx, |this, cx| {
                                    this.dispatch_change(BacklightChange::Automatic(auto), cx);
                                });
                            }),
                    ))
                },
            )
            .when(state.controls.contains(BacklightControls::LEVEL), |rows| {
                rows.child(level_row(state, &view, pal))
            })
            .when(state.controls.contains(BacklightControls::EFFECT), |rows| {
                rows.child(effect_row(state, &view, pal))
            })
            .when(state.controls.contains(BacklightControls::WOW), |rows| {
                let view = view.clone();
                rows.child(toggle_row(
                    "greeting-wave-row",
                    pal,
                    tr!("backlight.wow_title"),
                    tr!("backlight.wow_description"),
                    Toggle::new("greeting-wave-toggle")
                        .selected(state.wow)
                        .on_change(move |on, _window, cx| {
                            let wow = *on;
                            view.update(cx, |this, cx| {
                                this.dispatch_change(BacklightChange::Wow(wow), cx);
                            });
                        }),
                ))
            })
            .when(
                state.controls.contains(BacklightControls::POWER_SAVE),
                |rows| {
                    let view = view.clone();
                    rows.child(toggle_row(
                        "battery-saving-row",
                        pal,
                        tr!("device.battery_saving"),
                        power_save_caption(state),
                        Toggle::new("battery-saving-toggle")
                            .selected(state.power_save)
                            .on_change(move |on, _window, cx| {
                                let ps = *on;
                                view.update(cx, |this, cx| {
                                    this.dispatch_change(BacklightChange::PowerSave(ps), cx);
                                });
                            }),
                    ))
                },
            )
            .when(
                state.controls.contains(BacklightControls::DURATION),
                |rows| {
                    rows.child(self.timer_section(
                        TimerSectionSpec {
                            kind: TimerKind::HandsOut,
                            row_selector: "backlight-duration-row",
                            id_prefix: "backlight-duration",
                            title: hands_out_title,
                            default_description: hands_out_desc,
                            current: state.duration,
                            oob: state.oob_duration,
                            enabled: state.enabled,
                            steps,
                        },
                        &view,
                        pal,
                    ))
                },
            )
            .when(has_hands_in, |rows| {
                rows.child(self.timer_section(
                    TimerSectionSpec {
                        kind: TimerKind::HandsIn,
                        row_selector: "backlight-hands-in-duration-row",
                        id_prefix: "backlight-hands-in-duration",
                        title: tr!("backlight.hands_in_duration"),
                        default_description: tr!("backlight.hands_in_description"),
                        current: state.hands_in_duration,
                        oob: state.oob_hands_in_duration,
                        enabled: state.enabled,
                        steps,
                    },
                    &view,
                    pal,
                ))
            })
            .when(
                state.controls.contains(BacklightControls::POWERED_DURATION),
                |rows| {
                    rows.child(self.timer_section(
                        TimerSectionSpec {
                            kind: TimerKind::Powered,
                            row_selector: "backlight-powered-duration-row",
                            id_prefix: "backlight-powered-duration",
                            title: tr!("backlight.powered_duration"),
                            default_description: tr!("backlight.powered_duration_description"),
                            current: state.powered_duration,
                            oob: state.oob_powered_duration,
                            enabled: state.enabled,
                            steps,
                        },
                        &view,
                        pal,
                    ))
                },
            )
            .when(state.has_factory_durations(), |rows| {
                let view = view.clone();
                rows.child(
                    h_flex().w_full().min_w_0().flex_wrap().child(
                        control_button("backlight-restore-factory-timers")
                            .debug_selector(|| "backlight-restore-factory-timers".into())
                            .outline()
                            .icon(IconName::Undo)
                            .label(tr!("backlight.restore_factory_timers"))
                            .disabled(!state.enabled || state.is_at_factory_durations())
                            .on_click(move |_, _, cx| {
                                view.update(cx, |this, cx| {
                                    this.clear_all_feedback();
                                    this.dispatch_change(
                                        BacklightChange::RestoreFactoryDurations,
                                        cx,
                                    );
                                });
                            }),
                    ),
                )
            })
            .when(
                state.controls.intersects(
                    BacklightControls::DURATION
                        | BacklightControls::HANDS_IN_DURATION
                        | BacklightControls::POWERED_DURATION,
                ),
                |rows| rows.child(extended_durations_row(steps, &view, pal)),
            )
    }

    #[expect(
        clippy::too_many_lines,
        reason = "renders header badge, preset pills, +/-5 s steppers, custom input, snap hint, and factory caption"
    )]
    fn timer_section(
        &self,
        spec: TimerSectionSpec,
        view: &Entity<Self>,
        pal: Palette,
    ) -> impl IntoElement {
        let TimerSectionSpec {
            kind,
            row_selector,
            id_prefix,
            title,
            default_description,
            current,
            oob,
            enabled,
            steps,
        } = spec;
        let slot = self.slot(kind);
        let feedback = slot.feedback;
        let input = slot.input.clone();
        let make_change = kind.make_change();

        let can_step_down =
            enabled && current.is_some_and(|d| d.seconds() > BacklightDuration::UNIT_SECONDS);
        let can_step_up =
            enabled && current.is_some_and(|d| d.seconds() < BacklightDuration::MAX_SECONDS);

        let view_minus = view.clone();
        let view_plus = view.clone();
        let view_apply = view.clone();

        v_flex()
            .debug_selector(move || row_selector.into())
            .w_full()
            .min_w_0()
            .gap_2()
            .child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        div()
                            .min_w_0()
                            .text_body()
                            .text_color(pal.text_primary)
                            .child(title),
                    )
                    .when_some(current, |header, dur| {
                        let is_unlisted = !steps.contains(dur.seconds());
                        header.child(
                            div()
                                .debug_selector(move || format!("{id_prefix}-current"))
                                .px_1p5()
                                .py_0p5()
                                .rounded(pal.control_radius)
                                .border_1()
                                .border_color(if is_unlisted { pal.accent } else { pal.border })
                                .bg(if is_unlisted {
                                    theme::accent_tint_for(pal.accent)
                                } else {
                                    pal.control
                                })
                                .text_caption()
                                .text_color(if is_unlisted {
                                    pal.text_accent
                                } else {
                                    pal.text_muted
                                })
                                .child(duration_label(dur.seconds())),
                        )
                    }),
            )
            .children(steps.steps().iter().map(|table| {
                duration_pills(id_prefix, kind, current, enabled, table, view, make_change)
            }))
            .child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .flex_wrap()
                    .items_center()
                    .gap_1p5()
                    .child(
                        Button::new(SharedString::from(format!("{id_prefix}-minus-5s")))
                            .debug_selector(move || format!("{id_prefix}-minus-5s"))
                            .compact()
                            .outline()
                            .label(tr!("backlight.step_minus_5s"))
                            .disabled(!can_step_down)
                            .on_click(move |_, _, cx| {
                                if let Some(dur) = current {
                                    let stepped = dur.step_units(-1);
                                    view_minus.update(cx, |this, cx| {
                                        this.slot_mut(kind).feedback = None;
                                        this.dispatch_change(make_change(stepped), cx);
                                    });
                                }
                            }),
                    )
                    .child(
                        Button::new(SharedString::from(format!("{id_prefix}-plus-5s")))
                            .debug_selector(move || format!("{id_prefix}-plus-5s"))
                            .compact()
                            .outline()
                            .label(tr!("backlight.step_plus_5s"))
                            .disabled(!can_step_up)
                            .on_click(move |_, _, cx| {
                                if let Some(dur) = current {
                                    let stepped = dur.step_units(1);
                                    view_plus.update(cx, |this, cx| {
                                        this.slot_mut(kind).feedback = None;
                                        this.dispatch_change(make_change(stepped), cx);
                                    });
                                }
                            }),
                    )
                    .when_some(input, |row, input_state| {
                        row.child(
                            div()
                                .flex_1()
                                .min_w(px(108.))
                                .debug_selector(move || format!("{id_prefix}-custom-input"))
                                .child(control_input(&input_state).disabled(!enabled)),
                        )
                        .child(
                            Button::new(SharedString::from(format!("{id_prefix}-custom-apply")))
                                .debug_selector(move || format!("{id_prefix}-custom-apply"))
                                .compact()
                                .outline()
                                .label(tr!("backlight.custom_duration_apply"))
                                .disabled(!enabled)
                                .on_click(move |_, window, cx| {
                                    view_apply.update(cx, |this, cx| {
                                        this.submit_custom_duration(kind, window, cx);
                                    });
                                }),
                        )
                    }),
            )
            .when_some(feedback, |col, fb| {
                let (text, color) = match fb {
                    TimerInputFeedback::Snapped(snapped) => (
                        tr!(
                            "backlight.quantum_snapped_hint",
                            value => duration_label(snapped.seconds())
                        ),
                        pal.text_accent,
                    ),
                    TimerInputFeedback::Invalid => {
                        (tr!("backlight.quantum_invalid_hint"), pal.text_danger)
                    }
                };
                col.child(
                    div()
                        .debug_selector(move || format!("{id_prefix}-feedback"))
                        .w_full()
                        .min_w_0()
                        .text_caption()
                        .text_color(color)
                        .child(text),
                )
            })
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .text_caption()
                    .text_color(pal.text_muted)
                    .child(timer_caption(current, steps, default_description)),
            )
            .when_some(oob, |col, factory| {
                col.child(
                    div()
                        .debug_selector(move || format!("{id_prefix}-factory-default"))
                        .w_full()
                        .min_w_0()
                        .text_caption()
                        .text_color(pal.text_muted)
                        .child(tr!(
                            "backlight.factory_default_value",
                            value => duration_label(factory.seconds())
                        )),
                )
            })
    }
}

struct TimerSectionSpec {
    kind: TimerKind,
    row_selector: &'static str,
    id_prefix: &'static str,
    title: SharedString,
    default_description: SharedString,
    current: Option<BacklightDuration>,
    oob: Option<BacklightDuration>,
    enabled: bool,
    steps: DurationSteps,
}

impl Render for BacklightPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        let facts = self
            .test_facts
            .clone()
            .or_else(|| BacklightFacts::current(cx));
        #[cfg(not(test))]
        let facts = BacklightFacts::current(cx);

        let Some(BacklightFacts {
            key,
            load,
            reachable,
            steps,
        }) = facts
        else {
            return div().into_any_element();
        };

        if self.device_key.as_ref() != Some(&key) {
            self.device_key = Some(key.clone());
            self.clear_all_feedback();
            self.hands_out.clear_pending = true;
            self.hands_in.clear_pending = true;
            self.powered.clear_pending = true;
        }

        if let BacklightLoad::Ready(state) = &load {
            if state.controls.contains(BacklightControls::DURATION) {
                let _ = self.ensure_timer_input(TimerKind::HandsOut, window, cx);
            }
            if state
                .controls
                .contains(BacklightControls::HANDS_IN_DURATION)
            {
                let _ = self.ensure_timer_input(TimerKind::HandsIn, window, cx);
            }
            if state.controls.contains(BacklightControls::POWERED_DURATION) {
                let _ = self.ensure_timer_input(TimerKind::Powered, window, cx);
            }
        }

        let pal = theme::palette(cx);
        let body: AnyElement = match load {
            BacklightLoad::Ready(state) => {
                self.render_rows(*state, steps, pal, cx).into_any_element()
            }
            BacklightLoad::Unknown | BacklightLoad::Loading if !reachable => {
                return div().into_any_element();
            }
            BacklightLoad::Unknown | BacklightLoad::Loading => {
                status_line(tr!("device.reading_backlight"), pal).into_any_element()
            }
            BacklightLoad::Failed(_) => retry_line(
                "backlight-retry",
                tr!("device.couldnt_read_backlight_click_to_retry"),
                move |cx| AppState::apply(cx, |state| state.retry_backlight_read(&key)),
            )
            .into_any_element(),
            BacklightLoad::Unsupported(_) => return div().into_any_element(),
        };

        PanelCard::new(tr!("device.backlight"), Icon::new(IconName::Sun), body).into_any_element()
    }
}

/// Why the keys are dark when the firmware, not the user, turned them off;
/// otherwise where the setting lives.
fn lit_caption(state: BacklightState) -> SharedString {
    match state.status {
        _ if !state.enabled => tr!("device.light_the_keys_description"),
        BacklightStatus::DisabledByCriticalBattery => tr!("device.backlight_off_battery"),
        BacklightStatus::AlsSaturated => tr!("device.backlight_off_bright"),
        BacklightStatus::DisabledBySoftware
        | BacklightStatus::AlsAutomatic
        | BacklightStatus::TemporaryManual
        | BacklightStatus::PermanentManual => tr!("device.light_the_keys_description"),
    }
}

/// Live ambient-light sensor (`ALS`) feedback for the automatic-brightness row.
fn automatic_caption(state: BacklightState) -> SharedString {
    if !state.enabled {
        return tr!("device.automatic_brightness_description");
    }
    match (state.mode, state.status) {
        (_, BacklightStatus::AlsSaturated) => tr!("backlight.als_status_saturated"),
        (_, BacklightStatus::AlsAutomatic) => tr!(
            "backlight.als_status_active",
            level => state.current_level,
            max => max_backlight_level(state.nb_levels)
        ),
        (BacklightMode::TemporaryManual, _) | (_, BacklightStatus::TemporaryManual) => {
            tr!("backlight.als_status_temp_manual")
        }
        _ => tr!("device.automatic_brightness_description"),
    }
}

/// Live critical-battery (`< 10%`) power-save feedback for the battery-saving row.
fn power_save_caption(state: BacklightState) -> SharedString {
    if state.enabled && state.status == BacklightStatus::DisabledByCriticalBattery {
        tr!("device.backlight_off_battery")
    } else {
        tr!("backlight.power_save_description")
    }
}

/// The brightness levels as pills, `0` (dark) up to the highest the keyboard
/// reports; the selected pill is the level the keys show now, whoever chose
/// it.
fn level_row(
    state: BacklightState,
    view: &Entity<BacklightPanel>,
    pal: Palette,
) -> impl IntoElement {
    v_flex()
        .debug_selector(|| "backlight-level-row".into())
        .w_full()
        .min_w_0()
        .gap_2()
        .child(
            div()
                .text_body()
                .text_color(pal.text_primary)
                .child(tr!("device.backlight_level")),
        )
        .child(
            h_flex()
                .w_full()
                .min_w_0()
                .gap_2()
                .flex_wrap()
                .children((0..state.nb_levels).map(|level| {
                    let view = view.clone();
                    Pill::new(("backlight-level", usize::from(level)), level.to_string())
                        .selected(level == state.current_level)
                        .disabled(!state.enabled)
                        .on_click(move |_event, _window, cx| {
                            view.update(cx, |this, cx| {
                                this.dispatch_change(BacklightChange::Level(level), cx);
                            });
                        })
                })),
        )
        .when(
            state.controls.contains(BacklightControls::AUTOMATIC),
            |row| {
                row.child(
                    div()
                        .text_caption()
                        .text_color(pal.text_muted)
                        .child(tr!("device.backlight_level_leaves_automatic")),
                )
            },
        )
}

/// Supported keyboard backlight effects as Fluent 2 pills.
fn effect_row(
    state: BacklightState,
    view: &Entity<BacklightPanel>,
    pal: Palette,
) -> impl IntoElement {
    let offered = BacklightEffect::ALL
        .into_iter()
        .filter(|&eff| state.supported_effects.contains_effect(eff));
    v_flex()
        .debug_selector(|| "backlight-effect-row".into())
        .w_full()
        .min_w_0()
        .gap_2()
        .child(
            div()
                .text_body()
                .text_color(pal.text_primary)
                .child(tr!("backlight.effect")),
        )
        .child(
            h_flex()
                .w_full()
                .min_w_0()
                .gap_2()
                .flex_wrap()
                .children(offered.enumerate().map(|(ix, eff)| {
                    let view = view.clone();
                    Pill::new(("backlight-effect", ix), tr!(eff.translation_key()))
                        .selected(eff == state.effect)
                        .disabled(!state.enabled)
                        .on_click(move |_event, _window, cx| {
                            view.update(cx, |this, cx| {
                                this.dispatch_change(BacklightChange::Effect(eff), cx);
                            });
                        })
                })),
        )
}

fn extended_durations_row(
    steps: DurationSteps,
    view: &Entity<BacklightPanel>,
    pal: Palette,
) -> impl IntoElement {
    let view = view.clone();
    toggle_row(
        "extended-durations-row",
        pal,
        tr!("device.enable_extended_durations"),
        tr!("device.extended_durations_warning"),
        Toggle::new("extended-durations-toggle")
            .selected(steps == DurationSteps::Extended)
            .on_change(move |on, _window, cx| {
                let next = if *on {
                    DurationSteps::Extended
                } else {
                    DurationSteps::Short
                };
                if AppState::try_global(cx).is_some() {
                    AppState::apply(cx, |state| state.set_duration_steps(next));
                }
                view.update(cx, |this, cx| {
                    #[cfg(test)]
                    if let Some(facts) = &mut this.test_facts {
                        facts.steps = next;
                    }
                    let _ = this;
                    cx.notify();
                });
            }),
    )
}

fn duration_pills(
    id_prefix: &'static str,
    kind: TimerKind,
    current: Option<BacklightDuration>,
    enabled: bool,
    steps: &[u16],
    view: &Entity<BacklightPanel>,
    make_change: fn(BacklightDuration) -> BacklightChange,
) -> impl IntoElement {
    h_flex()
        .w_full()
        .min_w_0()
        .gap_2()
        .flex_wrap()
        .children(steps.iter().copied().map(|seconds| {
            #[expect(
                clippy::expect_used,
                reason = "every panel step is covered by \
                          `every_step_the_panel_shows_is_a_valid_timer`; a const \
                          constructor does not exist"
            )]
            let duration = BacklightDuration::try_from(seconds)
                .expect("the panel only offers steps the keyboard can store");
            let view = view.clone();
            Pill::new((id_prefix, usize::from(seconds)), duration_label(seconds))
                .selected(Some(duration) == current)
                .disabled(!enabled)
                .on_click(move |_event, _window, cx| {
                    view.update(cx, |this, cx| {
                        this.slot_mut(kind).feedback = None;
                        this.dispatch_change(make_change(duration), cx);
                    });
                })
        }))
}

/// Lossless localized duration label for any `0x1982` timer value (`5 s`
/// through `2 h`), formatting composite minute+second and hour+minute(+second)
/// values without truncating remainders.
pub(super) fn duration_label(seconds: u16) -> SharedString {
    if seconds < 60 {
        return tr!("device.backlight_duration_seconds", seconds => seconds);
    }
    let hours = seconds / 3_600;
    let minutes = (seconds % 3_600) / 60;
    let rem_seconds = seconds % 60;
    match (hours, minutes, rem_seconds) {
        (0, minutes, 0) => tr!("device.backlight_duration_minutes", minutes => minutes),
        (0, minutes, seconds) => tr!(
            "backlight.duration_minutes_seconds",
            minutes => minutes,
            seconds => seconds
        ),
        (hours, 0, 0) => tr!("device.backlight_duration_hours", hours => hours),
        (hours, minutes, 0) => tr!(
            "backlight.duration_hours_minutes",
            hours => hours,
            minutes => minutes
        ),
        (hours, minutes, seconds) => tr!(
            "backlight.duration_hours_minutes_seconds",
            hours => hours,
            minutes => minutes,
            seconds => seconds
        ),
    }
}

/// The usual explanation, or the seconds the keyboard actually stored when
/// they are not one of the steps this row is showing.
#[cfg(test)]
fn duration_caption(state: BacklightState, steps: DurationSteps) -> SharedString {
    let default_desc = if state
        .controls
        .contains(BacklightControls::HANDS_IN_DURATION)
    {
        tr!("backlight.hands_out_description")
    } else {
        tr!("device.backlight_duration_description")
    };
    timer_caption(state.duration, steps, default_desc)
}

fn timer_caption(
    timer: Option<BacklightDuration>,
    steps: DurationSteps,
    default_description: SharedString,
) -> SharedString {
    match timer {
        Some(timer) if !steps.contains(timer.seconds()) => tr!(
            "device.backlight_duration_other",
            seconds => timer.seconds()
        ),
        _ => default_description,
    }
}

fn commit(cx: &mut App, change: BacklightChange) {
    if AppState::try_global(cx).is_some() {
        AppState::apply(cx, |state| state.commit_backlight(change));
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use gpui::{
        AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render, Styled as _,
        TestAppContext, Window, div, px, size,
    };
    use openlogi_core::hid::{
        BacklightControls, BacklightDuration, BacklightMode, BacklightState, BacklightStatus,
    };

    use super::{
        BacklightFacts, BacklightPanel, TimerInputFeedback, TimerKind, automatic_caption,
        duration_caption, duration_label, lit_caption, power_save_caption,
    };
    use crate::services::i18n::LOCALE_LOCK;
    use crate::state::{DeviceKey, DurationSteps, Load};

    /// A test duration; the type guarantees every constructed value is legal.
    fn duration(seconds: u16) -> BacklightDuration {
        BacklightDuration::try_from(seconds).expect("a listed step is a valid duration")
    }

    const ROWS: [&str; 6] = [
        "backlight-row",
        "automatic-brightness-row",
        "backlight-level-row",
        "battery-saving-row",
        "backlight-duration-row",
        "extended-durations-row",
    ];

    fn reading(controls: BacklightControls) -> BacklightState {
        BacklightState {
            enabled: true,
            mode: BacklightMode::Automatic,
            status: BacklightStatus::AlsAutomatic,
            current_level: 2,
            nb_levels: 5,
            power_save: true,
            duration: Some(duration(30)),
            powered_duration: None,
            effect: openlogi_core::hid::BacklightEffect::default(),
            supported_effects: openlogi_core::hid::BacklightEffects::default(),
            wow: true,
            hands_in_duration: None,
            oob_duration: None,
            oob_hands_in_duration: None,
            oob_powered_duration: None,
            controls,
        }
    }

    /// Hosts the card at a narrow card width so long captions and controls have to wrap.
    struct CardHost(Entity<BacklightPanel>);

    impl Render for CardHost {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div().w(px(360.)).child(self.0.clone())
        }
    }

    fn facts_for(state: BacklightState) -> BacklightFacts {
        BacklightFacts {
            key: DeviceKey::from("direct:046d:b35b:unit:a393cae0"),
            load: Load::Ready(Arc::new(state)),
            reachable: true,
            steps: match state.duration {
                Some(timer) if timer.seconds() > 60 => DurationSteps::Extended,
                _ => DurationSteps::Short,
            },
        }
    }

    fn draw_with_panel(
        cx: &mut TestAppContext,
        state: BacklightState,
    ) -> (Entity<BacklightPanel>, &mut gpui::VisualTestContext) {
        cx.update(gpui_kit::init);
        let mut panel_slot = None;
        let (_view, cx) = cx.add_window_view(|_, cx| {
            let panel = cx.new(|cx| BacklightPanel::with_test_facts(facts_for(state), cx));
            panel_slot = Some(panel.clone());
            CardHost(panel)
        });
        cx.simulate_resize(size(px(800.), px(900.)));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        (panel_slot.expect("panel initialized"), cx)
    }

    fn draw(cx: &mut TestAppContext, state: BacklightState) -> &mut gpui::VisualTestContext {
        draw_with_panel(cx, state).1
    }

    #[gpui::test]
    fn every_offered_control_gets_a_row_that_keeps_its_toggle_inside(cx: &mut TestAppContext) {
        // Finnish carries the longest backlight captions.
        let _locale = LOCALE_LOCK.lock().unwrap();
        rust_i18n::set_locale("fi");
        let cx = draw(
            cx,
            reading(
                BacklightControls::AUTOMATIC
                    | BacklightControls::LEVEL
                    | BacklightControls::POWER_SAVE
                    | BacklightControls::DURATION,
            ),
        );

        for row in ROWS {
            let bounds = cx
                .debug_bounds(row)
                .unwrap_or_else(|| panic!("{row} renders"));
            assert!(
                bounds.size.width <= px(360.),
                "{row} {bounds:?} must fit its card"
            );
        }
        for (row, control) in [
            ("backlight-row", "backlight-row-control"),
            (
                "automatic-brightness-row",
                "automatic-brightness-row-control",
            ),
            ("battery-saving-row", "battery-saving-row-control"),
            ("extended-durations-row", "extended-durations-row-control"),
        ] {
            let bounds = cx.debug_bounds(row).expect("row");
            let control = cx
                .debug_bounds(control)
                .unwrap_or_else(|| panic!("{row} renders its toggle"));
            assert!(
                control.left() >= bounds.left() && control.right() <= bounds.right(),
                "{row}'s toggle {control:?} must sit inside its row {bounds:?}"
            );
        }
    }

    #[gpui::test]
    fn a_keyboard_offering_only_on_off_gets_only_that_row(cx: &mut TestAppContext) {
        let _locale = LOCALE_LOCK.lock().unwrap();
        rust_i18n::set_locale("en");
        let cx = draw(cx, reading(BacklightControls::default()));

        assert!(cx.debug_bounds("backlight-row").is_some());
        for row in &ROWS[1..] {
            assert!(cx.debug_bounds(row).is_none(), "{row} is not offered");
        }
    }

    #[test]
    fn the_caption_says_why_the_firmware_turned_the_keys_off() {
        let _locale = LOCALE_LOCK.lock().unwrap();
        rust_i18n::set_locale("en");
        let lit = reading(BacklightControls::default());
        let with = |status| BacklightState { status, ..lit };
        assert_eq!(
            lit_caption(with(BacklightStatus::DisabledByCriticalBattery)),
            tr!("device.backlight_off_battery")
        );
        assert_eq!(
            lit_caption(with(BacklightStatus::AlsSaturated)),
            tr!("device.backlight_off_bright")
        );
        assert_eq!(lit_caption(lit), tr!("device.light_the_keys_description"));
        // Turned off by the user: no firmware reason to give.
        let off = BacklightState {
            enabled: false,
            ..with(BacklightStatus::DisabledByCriticalBattery)
        };
        assert_eq!(lit_caption(off), tr!("device.light_the_keys_description"));
    }

    #[test]
    fn an_unoffered_duration_is_named_instead_of_being_hidden() {
        let _locale = LOCALE_LOCK.lock().unwrap();
        rust_i18n::set_locale("en");
        let offered = reading(BacklightControls::DURATION);
        assert_eq!(
            duration_caption(offered, DurationSteps::Short),
            tr!("device.backlight_duration_description")
        );
        let longer = BacklightState {
            duration: Some(duration(55)),
            ..offered
        };
        assert_eq!(
            duration_caption(longer, DurationSteps::Extended),
            tr!("device.backlight_duration_other", seconds => 55u16)
        );
        // A two-hour timer is one of the extended steps, so it needs no aside.
        let max = BacklightState {
            duration: Some(duration(7_200)),
            ..offered
        };
        assert_eq!(
            duration_caption(max, DurationSteps::Extended),
            tr!("device.backlight_duration_description")
        );
    }

    #[test]
    fn composite_duration_labels_format_minutes_and_hours_without_truncation() {
        let _locale = LOCALE_LOCK.lock().unwrap();
        rust_i18n::set_locale("en");
        assert_eq!(duration_label(45).as_ref(), "45 s");
        assert_eq!(duration_label(60).as_ref(), "1 min");
        assert_eq!(duration_label(90).as_ref(), "1 min 30 s");
        assert_eq!(duration_label(3_600).as_ref(), "1 h");
        assert_eq!(duration_label(5_400).as_ref(), "1 h 30 min");
        assert_eq!(duration_label(3_695).as_ref(), "1 h 1 min 35 s");
    }

    #[gpui::test]
    fn effect_and_powered_duration_rows_render_when_supported(cx: &mut TestAppContext) {
        use openlogi_core::hid::{BacklightEffect, BacklightEffects};

        let _locale = LOCALE_LOCK.lock().unwrap();
        rust_i18n::set_locale("en");
        let mut state = reading(
            BacklightControls::LEVEL
                | BacklightControls::EFFECT
                | BacklightControls::DURATION
                | BacklightControls::POWERED_DURATION,
        );
        state.effect = BacklightEffect::Breathing;
        state.supported_effects =
            BacklightEffects::STATIC | BacklightEffects::BREATHING | BacklightEffects::WAVES;
        state.powered_duration = Some(duration(300));
        let cx = draw(cx, state);

        for selector in [
            "backlight-effect-row",
            "backlight-duration-row",
            "backlight-powered-duration-row",
            "extended-durations-row",
        ] {
            let bounds = cx
                .debug_bounds(selector)
                .unwrap_or_else(|| panic!("{selector} should render"));
            assert!(
                bounds.size.width <= px(360.),
                "{selector} {bounds:?} must fit inside 360px card"
            );
        }
        assert!(
            cx.debug_bounds("greeting-wave-row").is_none(),
            "greeting-wave-row must stay hidden when WOW_SUPPORTED is absent"
        );
    }

    #[gpui::test]
    fn granular_hands_in_oob_defaults_and_custom_snap_fit_narrow_card_in_de_and_fi(
        cx: &mut TestAppContext,
    ) {
        let _locale = LOCALE_LOCK.lock().unwrap();
        let mut state = reading(
            BacklightControls::DURATION
                | BacklightControls::HANDS_IN_DURATION
                | BacklightControls::POWERED_DURATION,
        );
        state.duration = Some(duration(45));
        state.hands_in_duration = Some(duration(90));
        state.powered_duration = Some(duration(300));
        state.oob_duration = Some(duration(15));
        state.oob_hands_in_duration = Some(duration(30));
        state.oob_powered_duration = Some(duration(300));

        rust_i18n::set_locale("de");
        let (panel, vcx) = draw_with_panel(cx, state);

        for selector in [
            "backlight-duration-row",
            "backlight-hands-in-duration-row",
            "backlight-powered-duration-row",
            "backlight-restore-factory-timers",
            "extended-durations-row",
            "backlight-duration-factory-default",
            "backlight-hands-in-duration-factory-default",
            "backlight-powered-duration-factory-default",
        ] {
            let bounds = vcx
                .debug_bounds(selector)
                .unwrap_or_else(|| panic!("{selector} should render in German"));
            assert!(
                bounds.size.width <= px(360.),
                "{selector} {bounds:?} must fit inside 360px card in German"
            );
        }

        // Custom duration snapping only commits on submit, never on keystrokes.
        vcx.update(|window, cx| {
            let input = panel
                .read(cx)
                .slot(TimerKind::HandsIn)
                .input
                .clone()
                .expect("hands-in input initialized");
            input.update(cx, |s, cx| s.set_value("1m 28s", window, cx));
            // Keystroke alone must not mutate hands_in_duration (still 90s).
            let Load::Ready(before) = &panel.read(cx).test_facts.as_ref().unwrap().load else {
                panic!("ready");
            };
            assert_eq!(before.hands_in_duration, Some(duration(90)));

            // Explicit submit snaps 88s -> 90s and records quantum-snapped feedback.
            panel.update(cx, |p, cx| {
                p.submit_custom_duration(TimerKind::HandsIn, window, cx);
            });
            assert_eq!(
                panel.read(cx).slot(TimerKind::HandsIn).feedback,
                Some(TimerInputFeedback::Snapped(duration(90)))
            );

            // Invalid expression records Invalid feedback without altering state.
            input.update(cx, |s, cx| s.set_value("not-a-timer", window, cx));
            panel.update(cx, |p, cx| {
                p.submit_custom_duration(TimerKind::HandsIn, window, cx);
            });
            assert_eq!(
                panel.read(cx).slot(TimerKind::HandsIn).feedback,
                Some(TimerInputFeedback::Invalid)
            );
            window.draw(cx).clear(cx);
        });

        let fb_bounds = vcx
            .debug_bounds("backlight-hands-in-duration-feedback")
            .expect("invalid hint renders");
        assert!(fb_bounds.size.width <= px(360.));

        // Re-check width in Finnish as well with all three timer sections + feedback active.
        rust_i18n::set_locale("fi");
        vcx.update(|window, cx| window.draw(cx).clear(cx));
        for selector in [
            "backlight-duration-row",
            "backlight-hands-in-duration-row",
            "backlight-powered-duration-row",
            "backlight-restore-factory-timers",
        ] {
            let bounds = vcx.debug_bounds(selector).expect("renders in Finnish");
            assert!(
                bounds.size.width <= px(360.),
                "{selector} {bounds:?} must fit inside 360px card in Finnish"
            );
        }
        rust_i18n::set_locale("en");
    }

    #[gpui::test]
    fn wow_greeting_wave_and_live_als_power_save_captions_render_when_supported(
        cx: &mut TestAppContext,
    ) {
        let _locale = LOCALE_LOCK.lock().unwrap();
        rust_i18n::set_locale("de");
        let state = reading(
            BacklightControls::AUTOMATIC | BacklightControls::WOW | BacklightControls::POWER_SAVE,
        );
        assert_eq!(
            automatic_caption(state),
            tr!("backlight.als_status_active", level => 2u8, max => 4u8)
        );
        assert_eq!(
            automatic_caption(BacklightState {
                status: BacklightStatus::AlsSaturated,
                ..state
            }),
            tr!("backlight.als_status_saturated")
        );
        assert_eq!(
            automatic_caption(BacklightState {
                mode: BacklightMode::TemporaryManual,
                status: BacklightStatus::TemporaryManual,
                ..state
            }),
            tr!("backlight.als_status_temp_manual")
        );
        assert_eq!(
            power_save_caption(BacklightState {
                status: BacklightStatus::DisabledByCriticalBattery,
                ..state
            }),
            tr!("device.backlight_off_battery")
        );
        assert_eq!(
            power_save_caption(state),
            tr!("backlight.power_save_description")
        );

        let cx = draw(cx, state);
        let bounds = cx
            .debug_bounds("greeting-wave-row")
            .expect("greeting-wave-row renders when WOW is supported");
        let control = cx
            .debug_bounds("greeting-wave-row-control")
            .expect("greeting-wave-row renders its toggle");
        assert!(bounds.size.width <= px(360.));
        assert!(control.left() >= bounds.left() && control.right() <= bounds.right());
    }
}
