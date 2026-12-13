use openlogi_hid::thumbwheel::WheelResolution;

use super::wheel::{ScrollScale, WheelOutput, WheelRotation};
use super::*;

fn rotation(magnitude: i32) -> WheelRotation {
    let increments = i16::try_from(magnitude).expect("test magnitude fits in i16");
    WheelRotation::from_increments(increments).expect("non-zero test rotation")
}

fn scale() -> ScrollScale {
    ScrollScale::new(WheelResolution::UNKNOWN, ThumbwheelSensitivity::DEFAULT)
}

#[test]
fn replacement_session_does_not_inherit_progress_or_cooldown() {
    let old = HidppSessionId::with_epoch("mouse-a", 7);
    let replacement = HidppSessionId::with_epoch("mouse-a", 8);
    let threshold = ThumbwheelSensitivity::DEFAULT.action_threshold();
    let now = Instant::now();
    let mut wheels = SessionWheels::default();

    assert_eq!(
        wheels.for_session(&old).advance(
            rotation(threshold),
            &Action::MissionControl,
            scale(),
            now,
        ),
        WheelOutput::FireAction(1)
    );
    assert_eq!(
        wheels.for_session(&old).advance(
            rotation(threshold),
            &Action::MissionControl,
            scale(),
            now,
        ),
        WheelOutput::Idle,
        "the old session must still be cooling down"
    );
    assert_eq!(
        wheels.for_session(&replacement).advance(
            rotation(threshold),
            &Action::MissionControl,
            scale(),
            now,
        ),
        WheelOutput::FireAction(1),
        "a new session must not inherit the old session's cooldown"
    );

    wheels.cancel_session(&old);
    assert!(
        wheels.0.contains_key(&replacement),
        "canceling a stale epoch must not erase its replacement's state"
    );
}

#[test]
fn replacement_session_does_not_inherit_partial_progress() {
    let old = HidppSessionId::with_epoch("mouse-a", 7);
    let replacement = HidppSessionId::with_epoch("mouse-a", 8);
    let threshold = ThumbwheelSensitivity::DEFAULT.action_threshold();
    let now = Instant::now();
    let mut wheels = SessionWheels::default();

    assert_eq!(
        wheels
            .for_session(&old)
            .advance(rotation(threshold - 1), &Action::VolumeUp, scale(), now,),
        WheelOutput::Idle
    );
    assert_eq!(
        wheels
            .for_session(&replacement)
            .advance(rotation(1), &Action::VolumeUp, scale(), now,),
        WheelOutput::Idle,
        "a new session must start with no action progress"
    );
}

fn per_notch(units: u8) -> NonZeroU8 {
    NonZeroU8::new(units).expect("non-zero test multiplier")
}

fn horizontal(delta: ScrollDelta) -> f64 {
    assert!(
        delta.y().abs() < f64::EPSILON,
        "a held wheel never scrolls vertically"
    );
    delta.x()
}

/// The thumb wheel's default bindings scroll left for its "up" direction, so
/// the virtual one does too: away from the user is left, toward is right.
#[test]
fn a_held_wheel_scrolls_left_away_from_the_user_and_right_toward() {
    assert!((horizontal(held_wheel_scroll(1, NonZeroU8::MIN, false)) + 1.0).abs() < f64::EPSILON);
    assert!((horizontal(held_wheel_scroll(-3, NonZeroU8::MIN, false)) - 3.0).abs() < f64::EPSILON);
}

#[test]
fn a_high_resolution_held_wheel_scrolls_its_share_of_a_notch() {
    assert!((horizontal(held_wheel_scroll(4, per_notch(8), false)) + 0.5).abs() < f64::EPSILON);
    assert!((horizontal(held_wheel_scroll(-16, per_notch(8), false)) - 2.0).abs() < f64::EPSILON);
}

#[test]
fn an_inverted_wheel_inverts_its_held_scroll() {
    assert!((horizontal(held_wheel_scroll(1, NonZeroU8::MIN, true)) - 1.0).abs() < f64::EPSILON);
    assert!((horizontal(held_wheel_scroll(-8, per_notch(8), true)) + 1.0).abs() < f64::EPSILON);
}

fn vertical(delta: ScrollDelta) -> f64 {
    assert!(
        delta.x().abs() < f64::EPSILON,
        "a diverted main wheel never scrolls sideways"
    );
    delta.y()
}

/// A diverted main wheel turned away from the user scrolls up, as the native
/// wheel does with neither OpenLogi's inversion nor natural scrolling on, and
/// a high-resolution report moves its share of a notch.
#[test]
fn a_diverted_main_wheel_scrolls_up_away_from_the_user() {
    let away = main_wheel_scroll(1, NonZeroU8::MIN, false, false);
    assert!((vertical(away) - 1.0).abs() < f64::EPSILON);
    let toward = main_wheel_scroll(-12, per_notch(8), false, false);
    assert!((vertical(toward) + 1.5).abs() < f64::EPSILON);
}

/// macOS reverses the wheel's own events for natural scrolling but not the
/// ones OpenLogi posts in their place, and the wheel's invert bit is off
/// while diverted: each reverses the scroll once, and both together cancel.
#[test]
fn inversion_and_natural_scrolling_each_reverse_a_diverted_main_wheel() {
    for (inverted, natural, expected) in [
        (false, false, 2.0),
        (true, false, -2.0),
        (false, true, -2.0),
        (true, true, 2.0),
    ] {
        let scroll = main_wheel_scroll(16, per_notch(8), inverted, natural);
        assert!(
            (vertical(scroll) - expected).abs() < f64::EPSILON,
            "inverted {inverted}, natural {natural}"
        );
    }
}

#[test]
fn shifted_presses_use_the_gshift_layer_and_fall_back_to_normal() {
    let mut config = openlogi_core::config::Config::default();
    config.set_binding("g502", ButtonId::G8, Binding::Single(Action::Copy));
    config.set_gshift_binding("g502", ButtonId::G8, Some(Action::Paste));
    let plan = crate::capture_plan::plan_for_device(
        &config,
        crate::capture_plan::PlanDevice {
            physical_key: openlogi_core::device_order::PhysicalDeviceKey::parse(
                "receiver:cafe:slot:1",
            )
            .expect("physical key"),
            config_key: "g502",
            route: openlogi_hid::DeviceRoute::Bolt {
                receiver_uid: "cafe".into(),
                slot: 1,
            },
            layout: Some(&openlogi_core::binding::G502_LIGHTSPEED),
        },
        None,
        0,
        true,
    )
    .dispatch;

    let action = |button, shifted| press_binding(&plan, button, shifted).map(Binding::click_action);
    assert_eq!(action(ButtonId::G8, false), Some(Action::Copy));
    assert_eq!(action(ButtonId::G8, true), Some(Action::Paste));
    assert_eq!(action(ButtonId::G7, true), Some(Action::PreviousDpiPreset));
}

#[test]
fn shift_layer_stays_on_until_every_shift_button_is_released() {
    let session = HidppSessionId::with_epoch("mouse-a", 1);
    let mut held = HeldShift::default();
    held.press(&session, ButtonId::Forward);
    held.press(&session, ButtonId::G9);
    assert!(held.release(&session, ButtonId::G9));
    assert!(held.active(&session));
    assert!(!held.release(&session, ButtonId::G7));
    assert!(held.release(&session, ButtonId::Forward));
    assert!(!held.active(&session));
}

#[test]
fn main_wheel_notch_accumulator_collects_whole_notches_and_resets_on_reversal() {
    let mut acc = MainWheelNotchAccumulator::default();
    let res = per_notch(8);

    // Sub-notch increments accumulate until crossing +/-8.
    assert_eq!(acc.accumulate(3, res), 0);
    assert_eq!(acc.accumulate(3, res), 0);
    assert_eq!(acc.accumulate(3, res), 1);
    assert_eq!(acc.remainder, 1);
    assert_eq!(acc.accumulate(7, res), 1);
    assert_eq!(acc.remainder, 0);

    // Multi-notch fast spin emits multiple whole notches and keeps remainder.
    assert_eq!(acc.accumulate(21, res), 2);
    assert_eq!(acc.remainder, 5);

    // Reversing direction immediately discards the +5 remainder so the first
    // full -8 detent fires without slack.
    assert_eq!(acc.accumulate(-8, res), -1);
    assert_eq!(acc.remainder, 0);

    // Partial negative remainder (-6) resets immediately on positive reversal (+3).
    assert_eq!(acc.accumulate(-6, res), 0);
    assert_eq!(acc.remainder, -6);
    assert_eq!(acc.accumulate(3, res), 0);
    assert_eq!(acc.remainder, 3);
    assert_eq!(acc.accumulate(5, res), 1);
    assert_eq!(acc.remainder, 0);

    // Zero delta leaves state untouched; changing multiplier resets stale remainder.
    assert_eq!(acc.accumulate(4, res), 0);
    assert_eq!(acc.accumulate(0, res), 0);
    assert_eq!(acc.remainder, 4);
    assert_eq!(acc.accumulate(1, per_notch(1)), 1);
    assert_eq!(acc.remainder, 0);
}

fn standard_wheel_dispatch_plan() -> DispatchPlan {
    let mut plan = crate::capture_plan::plan_for_device(
        &openlogi_core::config::Config::default(),
        crate::capture_plan::PlanDevice {
            physical_key: openlogi_core::device_order::PhysicalDeviceKey::parse(
                "receiver:cafe:slot:1",
            )
            .expect("physical key"),
            config_key: "mouse-a",
            route: openlogi_hid::DeviceRoute::Bolt {
                receiver_uid: "cafe".into(),
                slot: 1,
            },
            layout: None,
        },
        None,
        0,
        true,
    )
    .dispatch;
    plan.smooth_wheel_verdict = openlogi_core::app::SmoothVerdict::Standard120;
    plan.invert_wheel = false;
    plan
}

#[tokio::test]
async fn standard_verdict_emits_discrete_whole_notches_bypassing_scroll_engine() {
    use std::sync::{Arc, Mutex};

    use crate::hardware::DeviceAccess;
    use crate::receiver_access::ReceiverAccess;
    use crate::runtime::scroll::{ScrollPreferences, ScrollRuntime};
    use openlogi_core::config::VerticalScrollSensitivity;
    use openlogi_hid::CaptureChannelSlot;

    let (_signal, device_io) = openlogi_hid::device_io_channel();
    let (ring, _ring_rx) = tokio::sync::mpsc::unbounded_channel();
    let device_access = DeviceAccess {
        channel: CaptureChannelSlot::default(),
        registry: openlogi_hid::ChannelRegistry::default(),
        receiver_access: ReceiverAccess::default(),
        device_io,
        transport_turns: crate::hardware::TransportTurns::default(),
    };
    let mut actions =
        crate::runtime::ActionRuntime::new(Arc::default(), Arc::default(), device_access, ring)
            .unwrap();
    let mut scroll = ScrollRuntime::spawn(Arc::new(ScrollPreferences::new(
        false,
        VerticalScrollSensitivity::default(),
    )))
    .unwrap();

    let emitted = Arc::new(Mutex::new(Vec::new()));
    let emitted_sink = Arc::clone(&emitted);
    let flushed = Arc::new(Mutex::new(Vec::new()));
    let outputs = GestureOutputs::new(actions.dispatcher(), scroll.input(), Arc::default())
        .with_standard_wheel_probes(
            Arc::new(move |delta| emitted_sink.lock().unwrap().push(delta)),
            flushed,
        );
    let mut dispatcher = InputDispatcher::new(outputs);
    let plan = standard_wheel_dispatch_plan();

    let session = HidppSessionId::with_epoch("mouse-a", 1);
    let res = per_notch(8);
    let expected_sign = if openlogi_inject::natural_scrolling() {
        -1.0
    } else {
        1.0
    };

    dispatcher.dispatch(
        &session,
        &plan,
        CapturedInput::MainWheel {
            delta: 4,
            per_notch: res,
        },
    );
    assert!(emitted.lock().unwrap().is_empty());

    dispatcher.dispatch(
        &session,
        &plan,
        CapturedInput::MainWheel {
            delta: 4,
            per_notch: res,
        },
    );
    assert_eq!(
        *emitted.lock().unwrap(),
        vec![ScrollDelta::wheel_ticks(0.0, expected_sign)]
    );

    // Fast 2-notch downward spin after partial +5 upward remainder resets remainder
    // immediately and emits two discrete -1.0 * expected_sign ticks.
    emitted.lock().unwrap().clear();
    dispatcher.dispatch(
        &session,
        &plan,
        CapturedInput::MainWheel {
            delta: 5,
            per_notch: res,
        },
    );
    dispatcher.dispatch(
        &session,
        &plan,
        CapturedInput::MainWheel {
            delta: -18,
            per_notch: res,
        },
    );
    assert_eq!(
        *emitted.lock().unwrap(),
        vec![
            ScrollDelta::wheel_ticks(0.0, -expected_sign),
            ScrollDelta::wheel_ticks(0.0, -expected_sign),
        ]
    );

    scroll.shutdown();
    actions.shutdown();
}
