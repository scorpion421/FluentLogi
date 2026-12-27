//! SmartShift wheel controls for the pointer-detail column.
//!
//! Three controls over the HID++ `0x2111` config: a wheel-mode segmented
//! control (free-spin <-> ratchet), an auto-disengage **sensitivity** slider,
//! and a **permanent ratchet** toggle. The latter two only apply in ratchet
//! mode, so they grey out under free-spin.
//!
//! Each change is written to the device *and* persisted to `config.toml` (via
//! [`AppState::commit_smartshift`]): the device holds wheel mode / threshold /
//! torque in volatile RAM that resets on a power cycle (#189), so the agent
//! re-applies the saved config when the device reconnects. [`AppState`] reads
//! the current value through the agent when selection/inventory lifecycle
//! events make a device active; this view only consumes the resulting cache.

use gpui::{
    AnyElement, App, Context, InteractiveElement, IntoElement, ParentElement, Render,
    SharedString, Styled, Subscription, Window, div, prelude::FluentBuilder as _,
};
use gpui_kit::component::{Disableable as _, Selectable as _, h_flex, slider::Slider, v_flex};
use openlogi_core::config::{
    SMARTSHIFT_AUTO_DISENGAGE_DEFAULT, SMARTSHIFT_MIN_AUTO_DISENGAGE, ThumbwheelSensitivity,
};
use openlogi_core::hid::{
    SmartShiftAutoDisengage, SmartShiftMode, SmartShiftStatus, SmartShiftThreshold, TunableTorque,
};

use crate::state::{
    AppState, DeviceKey, SmartShiftLoad, SmartShiftWriteStatus, StateEvent,
};
use crate::ui::commit_slider::{CommitSlider, SliderRange};
use crate::ui::components::{Pill, Toggle, toggle_row};
use crate::ui::section::section_label;
use crate::ui::slider_row::{SliderRow, disabled_track};
use crate::ui::status::{retry_line, status_line};
use crate::ui::theme::{self, Palette, Typography as _};

/// Friendly slider range for the `autoDisengage` threshold. The wire field is
/// `0x01`-`0xFE` (0.25 turn/s steps); the slider exposes the usable band
/// [`SMARTSHIFT_MIN_AUTO_DISENGAGE`]-`50` (~2-12.5 turn/s, default ~16).
/// Thresholds below the floor free-spin on everyday scrolling (#317), so the
/// floor and default are shared with the `openlogi-core` config contract. A device
/// reporting a value outside the band is normalised for display by
/// [`clamp_threshold`]. The config cannot hold a value below the floor, so
/// [`AppState::commit_smartshift`] also replaces one on the next write (#2079).
const THRESHOLD_MIN: SmartShiftThreshold = SMARTSHIFT_MIN_AUTO_DISENGAGE;
const THRESHOLD_MAX: SmartShiftThreshold = match SmartShiftThreshold::try_new(50) {
    Ok(value) => value,
    Err(_) => panic!("valid maximum SmartShift slider threshold"),
};
const DEFAULT_THRESHOLD: SmartShiftThreshold = SMARTSHIFT_AUTO_DISENGAGE_DEFAULT;

pub struct SmartShiftPanel {
    /// The auto-disengage threshold slider. Always constructed (range is
    /// builder-only); only *rendered* in ratchet, non-permanent mode. The
    /// value it was last seated on is what toggling "permanent" off restores.
    threshold: CommitSlider<SmartShiftThreshold>,
    /// The tunable torque (scrolling force) slider. Rendered only when the
    /// device supports tunable torque.
    torque: CommitSlider<TunableTorque>,
    /// The per-device thumb-wheel sensitivity slider (device override; devices
    /// without one follow the app-wide default from Settings -> General).
    wheel_sensitivity: CommitSlider<ThumbwheelSensitivity>,
    _state_obs: Subscription,
}

impl SmartShiftPanel {
    pub fn new(cx: &mut Context<Self>) -> Self {
        // Drive the device only on release (a drag would stream a write burst);
        // dragging just updates the numeric label.
        let threshold = CommitSlider::new(
            SliderRange::new(THRESHOLD_MIN, THRESHOLD_MAX),
            DEFAULT_THRESHOLD,
            cx,
            |_, threshold, cx| {
                let status = AppState::try_read(cx).and_then(AppState::current_editing_smartshift);
                if let Some(status) = status {
                    AppState::update_smartshift(
                        cx,
                        SmartShiftStatus {
                            mode: SmartShiftMode::Ratchet,
                            auto_disengage: SmartShiftAutoDisengage::Threshold(threshold),
                            ..status
                        },
                    );
                }
            },
        );
        let torque = CommitSlider::new(
            SliderRange::new(TunableTorque::MIN, TunableTorque::MAX),
            TunableTorque::DEFAULT,
            cx,
            |_, torque, cx| {
                let status = AppState::try_read(cx).and_then(AppState::current_editing_smartshift);
                if let Some(status) = status {
                    AppState::update_smartshift(
                        cx,
                        SmartShiftStatus {
                            tunable_torque: Some(torque),
                            ..status
                        },
                    );
                }
            },
        );
        let wheel_sensitivity = CommitSlider::new(
            SliderRange::new(ThumbwheelSensitivity::MIN, ThumbwheelSensitivity::MAX),
            ThumbwheelSensitivity::DEFAULT,
            cx,
            |_, sensitivity, cx| {
                AppState::apply(cx, |state| {
                    state.commit_current_thumbwheel_sensitivity(sensitivity)
                });
            },
        );
        let state_obs = AppState::repaint_on(cx, |event| {
            matches!(
                event,
                StateEvent::SmartShiftChanged(_)
                    | StateEvent::BindingsChanged(_)
                    | StateEvent::DeviceConfigChanged(_)
                    | StateEvent::InventoryChanged
                    | StateEvent::DeviceSelected(_)
            )
        });
        Self {
            threshold,
            torque,
            wheel_sensitivity,
            _state_obs: state_obs,
        }
    }

    /// The interactive body shown once the device's SmartShift config resolves.
    fn ready_body(
        &mut self,
        status: SmartShiftStatus,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let pal = theme::palette(cx);
        let mode = status.mode;
        let permanent = status.auto_disengage.is_permanent();
        let ratchet = matches!(mode, SmartShiftMode::Ratchet);
        let sensitivity_enabled = ratchet && !permanent;

        let committed = status
            .auto_disengage
            .threshold()
            .map_or_else(|| self.threshold.seated(), clamp_threshold);
        // Re-seat the thumb on an external change (device re-read / mode switch),
        // never mid-drag, so what it is seated on keeps tracking the real value
        // and a permanent->off toggle can restore it.
        if !permanent {
            self.threshold.sync(committed, window, cx);
        }
        let display = self.threshold.shown(committed);
        let restore_threshold = if permanent {
            self.threshold.seated()
        } else {
            committed
        };

        let mode_row = v_flex()
            .gap_2()
            .child(section_label(tr!("pointer.wheel_mode"), pal))
            .child(
                h_flex()
                    .gap_2()
                    .child(mode_pill(
                        tr!("pointer.free_spin"),
                        !ratchet,
                        SmartShiftStatus {
                            mode: SmartShiftMode::Free,
                            ..status
                        },
                    ))
                    .child(mode_pill(
                        tr!("pointer.ratchet"),
                        ratchet,
                        // `committed`, not the current setting: when the cached value is
                        // `0xFF` (permanent ratchet) this resolves to the last
                        // real threshold, so switching to ratchet mode doesn't
                        // silently re-arm permanent ratchet behind the toggle.
                        SmartShiftStatus {
                            mode: SmartShiftMode::Ratchet,
                            auto_disengage: SmartShiftAutoDisengage::Threshold(committed),
                            ..status
                        },
                    )),
            );

        let sensitivity_row = SliderRow::new(
            tr!("pointer.sensitivity"),
            if sensitivity_enabled {
                Slider::new(self.threshold.slider())
                    .horizontal()
                    .into_any_element()
            } else {
                disabled_track(pal).into_any_element()
            },
        )
        .value(display.to_string(), [THRESHOLD_MAX.to_string()])
        .description(tr!("pointer.smartshift_sensitivity_description"))
        .disabled(!sensitivity_enabled);

        let torque_row = self.torque_row(status, ratchet, window, cx);
        let permanent_row = permanent_row(permanent, ratchet, restore_threshold, status, pal);

        v_flex()
            .gap_4()
            .w_full()
            .child(mode_row)
            .child(sensitivity_row)
            .children(torque_row)
            .child(permanent_row)
    }
}

impl SmartShiftPanel {
    /// The tunable-torque (scrolling force) row: label, live percentage, slider.
    /// Rendered only when the device supports tunable torque hardware.
    fn torque_row(
        &mut self,
        status: SmartShiftStatus,
        ratchet: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<SliderRow> {
        let pal = theme::palette(cx);
        let committed_torque = status.tunable_torque?;
        self.torque.sync(committed_torque, window, cx);
        let display = self.torque.shown(committed_torque);
        let control = if ratchet {
            Slider::new(self.torque.slider())
                .horizontal()
                .into_any_element()
        } else {
            disabled_track(pal).into_any_element()
        };
        Some(
            SliderRow::new(tr!("pointer.scrolling_force"), control)
                .value(format!("{display}%"), [format!("{}%", TunableTorque::MAX)])
                .description(tr!("pointer.scrolling_force_description"))
                .disabled(!ratchet),
        )
    }

    /// The thumb-wheel sensitivity row: label, live value, slider.
    /// Reads the active editing scope's effective value (`Default` or open app
    /// profile) and re-seats the thumb on a device/profile switch, never mid-drag.
    fn wheel_sensitivity_row(&mut self, window: &mut Window, cx: &mut Context<Self>) -> SliderRow {
        let committed = AppState::try_read(cx)
            .map_or(ThumbwheelSensitivity::DEFAULT, AppState::current_editing_thumbwheel_sensitivity);
        self.wheel_sensitivity.sync(committed, window, cx);
        let display = self.wheel_sensitivity.shown(committed);
        SliderRow::new(
            tr!("pointer.thumb_wheel_sensitivity"),
            Slider::new(self.wheel_sensitivity.slider()).horizontal(),
        )
        .value(
            display.to_string(),
            [ThumbwheelSensitivity::MAX.to_string()],
        )
    }

    fn thumbwheel_sensitivity_section(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Div> {
        let supported = AppState::try_read(cx).is_some_and(|s| {
            s.current_thumbwheel_supported()
                || s.editing_app_thumbwheel_sensitivity_override().is_some()
        });
        if !supported {
            return None;
        }
        let wheel_row = self.wheel_sensitivity_row(window, cx);
        let wheel_override_reset = AppState::try_read(cx)
            .is_some_and(|s| {
                s.editing_app().is_some()
                    && s.editing_app_thumbwheel_sensitivity_override().is_some()
            })
            .then(|| {
                h_flex().w_full().justify_end().child(
                    Pill::new(
                        "thumbwheel-sens-use-default-profile",
                        tr!("profiles.use_the_default_profile"),
                    )
                    .on_click(|_, _, cx| {
                        AppState::apply(cx, AppState::clear_app_thumbwheel_sensitivity);
                    }),
                )
            });
        Some(
            v_flex()
                .debug_selector(|| "pointer-thumbwheel-sensitivity-section".into())
                .w_full()
                .gap_3()
                .child(wheel_row)
                .children(wheel_override_reset),
        )
    }
}

impl Render for SmartShiftPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pal = theme::palette(cx);

        let (key, status, editing_app, app_override, effective_status) = AppState::try_read(cx)
            .and_then(|state| {
                let key = state.current_record()?.device_key();
                Some((
                    Some(key.clone()),
                    state.smartshift_load_for(&key),
                    state.editing_app().is_some(),
                    state.editing_app_smartshift_override(),
                    state.current_editing_smartshift(),
                ))
            })
            .unwrap_or((None, SmartShiftLoad::Unknown, false, None, None));
        let write_status = (!editing_app)
            .then(|| AppState::try_read(cx).and_then(AppState::current_smartshift_write_status))
            .flatten();
        let reachable = AppState::try_read(cx)
            .and_then(AppState::current_record)
            .is_some_and(|r| r.route.is_some());

        let show_write_status = matches!(status, SmartShiftLoad::Ready(_));
        let override_banner = editing_app.then(|| {
            let has_override = app_override.is_some();
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap_2()
                .flex_wrap()
                .child(
                    div()
                        .px_2()
                        .py_0p5()
                        .rounded(pal.control_radius)
                        .border_1()
                        .border_color(if has_override { pal.accent } else { pal.border })
                        .bg(if has_override {
                            theme::accent_tint_for(pal.accent)
                        } else {
                            pal.muted
                        })
                        .text_caption()
                        .text_color(if has_override {
                            pal.text_primary
                        } else {
                            pal.text_muted
                        })
                        .child(if has_override {
                            tr!("profiles.smartshift_override")
                        } else {
                            tr!("profiles.inherited_from_default")
                        }),
                )
                .when(has_override, |row| {
                    row.child(
                        Pill::new(
                            "smartshift-use-default-profile",
                            tr!("profiles.use_the_default_profile"),
                        )
                        .on_click(|_, _, cx| {
                            AppState::apply(cx, AppState::clear_app_smartshift);
                        }),
                    )
                })
        });

        let content: AnyElement = match status {
            SmartShiftLoad::Ready(s) => self
                .ready_body(effective_status.unwrap_or(*s), window, cx)
                .into_any_element(),
            SmartShiftLoad::Loading | SmartShiftLoad::Unknown if !reachable => {
                status_line(tr!("pointer.device_offline_smartshift_is_unavailable"), pal)
                    .into_any_element()
            }
            SmartShiftLoad::Loading | SmartShiftLoad::Unknown => {
                status_line(tr!("pointer.reading_smartshift_settings"), pal).into_any_element()
            }
            SmartShiftLoad::Failed(_) => retry_line(
                "smartshift-retry",
                tr!("pointer.couldnt_read_smartshift_click_to_retry"),
                retry_smartshift_closure(key.clone()),
            )
            .into_any_element(),
            SmartShiftLoad::Unsupported(_) => {
                status_line(tr!("pointer.this_device_does_not_support_smartshift"), pal)
                    .into_any_element()
            }
        };

        let feedback = show_write_status
            .then(|| smartshift_write_feedback(write_status, key, pal))
            .flatten();
        let wheel_section = self.thumbwheel_sensitivity_section(window, cx);
        v_flex()
            .gap_3()
            .w_full()
            .children(override_banner)
            .child(content)
            .children(feedback)
            .children(wheel_section)
    }
}

/// A retry action bound to `key`, or a no-op when there is no active device.
fn retry_smartshift_closure(key: Option<DeviceKey>) -> impl Fn(&mut App) + 'static {
    move |cx| {
        if let Some(key) = &key {
            AppState::apply(cx, |state| state.retry_smartshift_read(key));
        }
    }
}

fn smartshift_write_feedback(
    status: Option<SmartShiftWriteStatus>,
    key: Option<DeviceKey>,
    pal: Palette,
) -> Option<AnyElement> {
    match status {
        Some(SmartShiftWriteStatus::Applying { .. }) => {
            Some(status_line(tr!("pointer.reading_smartshift_settings"), pal).into_any_element())
        }
        Some(SmartShiftWriteStatus::Confirmed) => {
            Some(status_line(tr!("common.done"), pal).into_any_element())
        }
        Some(SmartShiftWriteStatus::Failed) => Some(
            retry_line(
                "smartshift-confirm-retry",
                tr!("pointer.couldnt_read_smartshift_click_to_retry"),
                retry_smartshift_closure(key),
            )
            .into_any_element(),
        ),
        None => None,
    }
}

/// The "Permanent ratchet" toggle row.
fn permanent_row(
    permanent: bool,
    ratchet: bool,
    restore_threshold: SmartShiftThreshold,
    status: SmartShiftStatus,
    pal: Palette,
) -> impl IntoElement {
    toggle_row(
        "smartshift-permanent-row",
        pal,
        tr!("pointer.permanent_ratchet"),
        tr!("pointer.never_auto_switch_to_free_spin"),
        Toggle::new("smartshift-permanent")
            .selected(permanent)
            .disabled(!ratchet)
            .on_change(move |permanent, _window, cx| {
                let auto_disengage = if *permanent {
                    SmartShiftAutoDisengage::Permanent
                } else {
                    SmartShiftAutoDisengage::Threshold(restore_threshold)
                };
                AppState::update_smartshift(
                    cx,
                    SmartShiftStatus {
                        mode: SmartShiftMode::Ratchet,
                        auto_disengage,
                        ..status
                    },
                );
            }),
    )
}

/// One wheel-mode pill. Clicking it writes `target` while preserving the
/// device's current threshold + torque.
fn mode_pill(label: SharedString, selected: bool, status: SmartShiftStatus) -> impl IntoElement {
    let id = match status.mode {
        SmartShiftMode::Free => "smartshift-mode-free",
        SmartShiftMode::Ratchet => "smartshift-mode-ratchet",
    };
    Pill::new(id, label)
        .selected(selected)
        .on_click(move |_event, _window, cx| {
            AppState::update_smartshift(cx, status);
        })
}

/// Map a device-reported threshold into the slider's friendly band for display.
///
/// A non-permanent auto-disengage below [`THRESHOLD_MIN`] releases the wheel
/// into free-spin on the gentlest scroll (#317), so it must never seed the
/// slider or permanent-ratchet restore at that runaway value. Such values are
/// normalised to the default; values above the band clamp to [`THRESHOLD_MAX`].
fn clamp_threshold(value: SmartShiftThreshold) -> SmartShiftThreshold {
    if value < THRESHOLD_MIN {
        DEFAULT_THRESHOLD
    } else {
        value.min(THRESHOLD_MAX)
    }
}

#[cfg(test)]
mod tests {
    use openlogi_core::hid::SmartShiftThreshold;

    use super::{DEFAULT_THRESHOLD, THRESHOLD_MAX, THRESHOLD_MIN, clamp_threshold};

    #[test]
    fn clamp_threshold_heals_sub_floor_to_default() {
        // A sub-floor device value used to seed the slider / permanent-ratchet
        // restore with a runaway free-spin threshold (#317).
        assert_eq!(
            clamp_threshold(SmartShiftThreshold::from_rounded(1.0)),
            DEFAULT_THRESHOLD
        );
        assert_eq!(
            clamp_threshold(SmartShiftThreshold::from_rounded(7.0)),
            DEFAULT_THRESHOLD
        );
    }

    #[test]
    fn clamp_threshold_keeps_in_band_values_and_clamps_high() {
        assert_eq!(clamp_threshold(THRESHOLD_MIN), THRESHOLD_MIN);
        let default = SmartShiftThreshold::from_rounded(16.0);
        assert_eq!(clamp_threshold(default), default);
        assert_eq!(
            clamp_threshold(SmartShiftThreshold::from_rounded(200.0)),
            THRESHOLD_MAX
        );
    }

    #[test]
    fn tunable_torque_slider_conversion_and_bounds() {
        use openlogi_core::hid::TunableTorque;

        assert_eq!(TunableTorque::from_rounded(0.0), TunableTorque::MIN);
        assert_eq!(TunableTorque::from_rounded(50.4), TunableTorque::DEFAULT);
        assert_eq!(TunableTorque::from_rounded(150.0), TunableTorque::MAX);
    }

    #[gpui::test]
    fn thumbwheel_sensitivity_renders_without_smartshift_ready_and_hides_when_unsupported(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::services::assets::AssetResolver;
        use crate::state::tests::direct_inventory;
        use crate::state::{AppState, Sources};
        use gpui::AppContext as _;
        use openlogi_core::config::Config;

        let _locale = crate::services::i18n::LOCALE_LOCK.lock().unwrap();
        cx.update(gpui_kit::init);

        // 1. Mouse with physical thumbwheel, before SmartShiftLoad::Ready resolves:
        //    thumbwheel sensitivity section STILL renders!
        let mut with_thumbwheel = direct_inventory([0xa3, 0x93, 0xca, 0xe0]);
        if let Some(caps) = with_thumbwheel.paired[0].capabilities.as_mut() {
            caps.thumbwheel = true;
            caps.hires_wheel = false;
        }
        cx.update(|cx| {
            let resolver = AssetResolver::new();
            let (commands, _rx) = tokio::sync::mpsc::unbounded_channel();
            let state = cx.new(|_| {
                AppState::new(Sources {
                    inventories: &[with_thumbwheel],
                    ..Sources::in_memory(Config::ephemeral(), &resolver, commands)
                })
            });
            AppState::set_global(state, cx);
        });
        let (panel, vcx) = cx.add_window_view(|_, cx| super::SmartShiftPanel::new(cx));
        vcx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(
            vcx.debug_bounds("pointer-thumbwheel-sensitivity-section")
                .is_some(),
            "thumbwheel sensitivity must render even when SmartShift is not Ready"
        );

        // 2. Mouse without physical or virtual thumbwheel: section hides cleanly.
        let mut without_thumbwheel = direct_inventory([0xa3, 0x93, 0xca, 0xe0]);
        if let Some(caps) = without_thumbwheel.paired[0].capabilities.as_mut() {
            caps.thumbwheel = false;
            caps.virtual_thumbwheel = false;
        }
        vcx.update(|_, cx| {
            let resolver = AssetResolver::new();
            AppState::apply(cx, |s| {
                s.refresh_inventories(&[without_thumbwheel], &[], &resolver, &[])
            });
        });
        vcx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(
            vcx.debug_bounds("pointer-thumbwheel-sensitivity-section")
                .is_none(),
            "thumbwheel sensitivity must hide on mice without physical or virtual thumbwheel"
        );

        drop(panel);
        vcx.update(|window, _| window.remove_window());
        vcx.run_until_parked();
    }
}
