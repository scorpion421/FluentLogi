use std::time::Instant;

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

#[test]
fn shift_gestures_dispatch_4way_swipes_when_shifted_and_single_binding_when_unshifted() {
    use std::collections::BTreeMap;
    use std::sync::mpsc;

    use crate::hardware::DeviceAccess;
    use crate::receiver_access::ReceiverAccess;
    use crate::runtime::button::{ButtonRuntimeEvent, ButtonRuntimeOwner};
    use crate::runtime::scroll::{ScrollPreferences, ScrollRuntime};
    use crate::runtime::{ActionDispatcher, ActionExecutor};
    use openlogi_core::binding::GestureDirection;
    use openlogi_core::config::VerticalScrollSensitivity;
    use openlogi_hid::CaptureChannelSlot;

    let (events_tx, events_rx) = mpsc::channel();
    let mut button_owner = ButtonRuntimeOwner::spawn(move |ev| {
        let _ = events_tx.send(ev);
    })
    .unwrap();
    let (_signal, device_io) = openlogi_hid::device_io_channel();
    let (ring_tx, _ring_rx) = tokio::sync::mpsc::unbounded_channel();
    let access = DeviceAccess {
        channel: CaptureChannelSlot::default(),
        registry: openlogi_hid::ChannelRegistry::default(),
        receiver_access: ReceiverAccess::default(),
        device_io,
        transport_turns: crate::hardware::TransportTurns::default(),
    };
    let actions = ActionDispatcher {
        executor: ActionExecutor {
            dpi_cycle: std::sync::Arc::default(),
            pointer_speeds: std::sync::Arc::default(),
            access,
            requests: ring_tx,
        },
        buttons: button_owner.input(),
    };
    let mut scroll = ScrollRuntime::spawn(std::sync::Arc::new(ScrollPreferences::new(
        false,
        VerticalScrollSensitivity::default(),
    )))
    .unwrap();
    let mut dispatcher = InputDispatcher::new(GestureOutputs::new(
        actions,
        scroll.input(),
        std::sync::Arc::default(),
    ));

    // Configure GestureButton with a single unshifted binding (Copy) and a 4-way
    // DuoLink shift_gestures map on MX-Shift.
    let mut cfg = openlogi_core::config::Config::default();
    cfg.set_gesture_mode("mouse-a", ButtonId::GestureButton, false);
    cfg.set_binding(
        "mouse-a",
        ButtonId::GestureButton,
        Binding::Single(Action::Copy),
    );
    cfg.set_gshift_gesture_binding(
        "mouse-a",
        ButtonId::GestureButton,
        BTreeMap::from([
            (GestureDirection::Click, Action::Paste),
            (GestureDirection::Left, Action::NextDesktop),
            (GestureDirection::Right, Action::PreviousDesktop),
        ]),
    );
    let plan = crate::capture_plan::plan_for_device(
        &cfg,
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

    let session = HidppSessionId::with_epoch("mouse-a", 1);

    // 1. Unshifted press: dispatches single binding (Copy) and ignores raw-XY Click on release.
    dispatcher.dispatch(
        &session,
        &plan,
        CapturedInput::ButtonDown(ButtonId::GestureButton),
    );
    assert!(!dispatcher.holds_gesture_press(&session, ButtonId::GestureButton));
    let started = events_rx
        .recv_timeout(std::time::Duration::from_secs(1))
        .expect("unshifted button down");
    let ButtonRuntimeEvent::Started(active) = started else {
        panic!("expected Started event");
    };
    assert_eq!(active.start_action(), Some(&Action::Copy));

    dispatcher.dispatch(
        &session,
        &plan,
        CapturedInput::Gesture(ButtonId::GestureButton, GestureDirection::Click),
    );
    dispatcher.dispatch(
        &session,
        &plan,
        CapturedInput::ButtonUp(ButtonId::GestureButton),
    );
    let ended = events_rx
        .recv_timeout(std::time::Duration::from_secs(1))
        .expect("unshifted button up");
    assert!(matches!(ended, ButtonRuntimeEvent::Ended { .. }));

    // 2. Shifted press: holds gesture even if shift releases before Gesture(Left) arrives.
    dispatcher.shift_held.press(&session, ButtonId::G9);
    dispatcher.dispatch(
        &session,
        &plan,
        CapturedInput::ButtonDown(ButtonId::GestureButton),
    );
    assert!(dispatcher.holds_gesture_press(&session, ButtonId::GestureButton));
    let started_shift = events_rx
        .recv_timeout(std::time::Duration::from_secs(1))
        .expect("shifted gesture down");
    let ButtonRuntimeEvent::Started(active_shift) = started_shift else {
        panic!("expected Started event");
    };
    assert_eq!(active_shift.start_action(), None);

    // Release local shift before swipe completes: started_shifted keeps resolving shift_gestures.
    dispatcher.shift_held.release(&session, ButtonId::G9);
    dispatcher.dispatch(
        &session,
        &plan,
        CapturedInput::Gesture(ButtonId::GestureButton, GestureDirection::Left),
    );
    let gestured = events_rx
        .recv_timeout(std::time::Duration::from_secs(1))
        .expect("shifted swipe action");
    assert!(matches!(
        gestured,
        ButtonRuntimeEvent::Triggered {
            action: Action::NextDesktop,
            ..
        }
    ));

    dispatcher.dispatch(
        &session,
        &plan,
        CapturedInput::ButtonUp(ButtonId::GestureButton),
    );
    let _ = events_rx.recv_timeout(std::time::Duration::from_secs(1));

    scroll.shutdown();
    assert!(button_owner.shutdown());
}

#[tokio::test(start_paused = true)]
async fn thumbwheel_double_tap_uses_0ms_fast_path_when_unbound_and_260ms_disambiguator_when_bound() {
    use std::sync::mpsc;

    use crate::hardware::DeviceAccess;
    use crate::receiver_access::ReceiverAccess;
    use crate::runtime::button::{ButtonRuntimeEvent, ButtonRuntimeOwner};
    use crate::runtime::scroll::{ScrollPreferences, ScrollRuntime};
    use crate::runtime::{ActionDispatcher, ActionExecutor};
    use openlogi_core::config::VerticalScrollSensitivity;
    use openlogi_hid::CaptureChannelSlot;

    let (events_tx, events_rx) = mpsc::channel();
    let mut button_owner = ButtonRuntimeOwner::spawn(move |ev| {
        let _ = events_tx.send(ev);
    })
    .unwrap();
    let (_signal, device_io) = openlogi_hid::device_io_channel();
    let (ring_tx, _ring_rx) = tokio::sync::mpsc::unbounded_channel();
    let access = DeviceAccess {
        channel: CaptureChannelSlot::default(),
        registry: openlogi_hid::ChannelRegistry::default(),
        receiver_access: ReceiverAccess::default(),
        device_io,
        transport_turns: crate::hardware::TransportTurns::default(),
    };
    let actions = ActionDispatcher {
        executor: ActionExecutor {
            dpi_cycle: std::sync::Arc::default(),
            pointer_speeds: std::sync::Arc::default(),
            access,
            requests: ring_tx,
        },
        buttons: button_owner.input(),
    };
    let mut scroll = ScrollRuntime::spawn(std::sync::Arc::new(ScrollPreferences::new(
        false,
        VerticalScrollSensitivity::default(),
    )))
    .unwrap();
    let mut dispatcher = InputDispatcher::new(GestureOutputs::new(
        actions,
        scroll.input(),
        std::sync::Arc::default(),
    ));

    let make_plan = |cfg: &openlogi_core::config::Config| {
        crate::capture_plan::plan_for_device(
            cfg,
            crate::capture_plan::PlanDevice {
                physical_key: openlogi_core::device_order::PhysicalDeviceKey::parse(
                    "receiver:cafe:slot:1",
                )
                .expect("physical key"),
                config_key: "mx-3s",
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
        .dispatch
    };

    let session = HidppSessionId::with_epoch("mx-3s", 1);

    // 1. Fast path (0 ms latency): ThumbwheelDoubleTap is unbound -> single tap fires immediately!
    let mut fast_cfg = openlogi_core::config::Config::default();
    fast_cfg.set_binding("mx-3s", ButtonId::Thumbwheel, Binding::Single(Action::Copy));
    let fast_plan = make_plan(&fast_cfg);

    dispatcher.dispatch(
        &session,
        &fast_plan,
        CapturedInput::ButtonPulse(ButtonId::Thumbwheel),
    );
    assert!(dispatcher.next_thumbwheel_tap_deadline().is_none());
    let ButtonRuntimeEvent::Started(fast_press) = events_rx
        .recv_timeout(std::time::Duration::from_secs(1))
        .expect("immediate single tap")
    else {
        panic!("expected Started");
    };
    assert_eq!(fast_press.start_action(), Some(&Action::Copy));
    let _ = events_rx.recv_timeout(std::time::Duration::from_secs(1));

    // 2. Bound ThumbwheelDoubleTap: arms 260 ms window, cancels on rotation, fires double-tap
    // on second tap within 260 ms, and fires single-tap after 260 ms expiry.
    let mut dt_cfg = fast_cfg;
    dt_cfg.set_binding(
        "mx-3s",
        ButtonId::ThumbwheelDoubleTap,
        Binding::Single(Action::Paste),
    );
    let dt_plan = make_plan(&dt_cfg);

    // 2a. Tap followed by rotation cancels the pending tap immediately.
    dispatcher.dispatch(
        &session,
        &dt_plan,
        CapturedInput::ButtonPulse(ButtonId::Thumbwheel),
    );
    assert!(dispatcher.next_thumbwheel_tap_deadline().is_some());
    assert!(events_rx.try_recv().is_err());
    dispatcher.dispatch(
        &session,
        &dt_plan,
        CapturedInput::Scroll {
            increments: 1,
            resolution: WheelResolution::UNKNOWN,
        },
    );
    assert!(dispatcher.next_thumbwheel_tap_deadline().is_none());
    tokio::time::advance(THUMBWHEEL_DOUBLE_TAP_WINDOW + std::time::Duration::from_millis(20)).await;
    dispatcher.flush_due_thumbwheel_taps(tokio::time::Instant::now());
    assert!(events_rx.try_recv().is_err());

    // 2b. Two taps within 260 ms dispatch ThumbwheelDoubleTap (Paste) immediately.
    dispatcher.dispatch(
        &session,
        &dt_plan,
        CapturedInput::ButtonPulse(ButtonId::Thumbwheel),
    );
    tokio::time::advance(std::time::Duration::from_millis(110)).await;
    dispatcher.dispatch(
        &session,
        &dt_plan,
        CapturedInput::ButtonPulse(ButtonId::Thumbwheel),
    );
    assert!(dispatcher.next_thumbwheel_tap_deadline().is_none());
    let ButtonRuntimeEvent::Started(double_press) = events_rx
        .recv_timeout(std::time::Duration::from_secs(1))
        .expect("double tap")
    else {
        panic!("expected Started");
    };
    assert_eq!(double_press.start_action(), Some(&Action::Paste));
    let _ = events_rx.recv_timeout(std::time::Duration::from_secs(1));

    // 2c. Single tap expiring at 260 ms dispatches Thumbwheel (Copy).
    dispatcher.dispatch(
        &session,
        &dt_plan,
        CapturedInput::ButtonPulse(ButtonId::Thumbwheel),
    );
    assert!(dispatcher.next_thumbwheel_tap_deadline().is_some());
    tokio::time::advance(THUMBWHEEL_DOUBLE_TAP_WINDOW).await;
    dispatcher.flush_due_thumbwheel_taps(tokio::time::Instant::now());
    assert!(dispatcher.next_thumbwheel_tap_deadline().is_none());
    let ButtonRuntimeEvent::Started(single_press) = events_rx
        .recv_timeout(std::time::Duration::from_secs(1))
        .expect("expired single tap")
    else {
        panic!("expected Started");
    };
    assert_eq!(single_press.start_action(), Some(&Action::Copy));
    let _ = events_rx.recv_timeout(std::time::Duration::from_secs(1));

    scroll.shutdown();
    assert!(button_owner.shutdown());
}

#[tokio::test]
async fn invert_thumbwheel_reverses_thumbwheel_scroll_direction() {
    use std::sync::{Arc, Mutex};

    use crate::hardware::DeviceAccess;
    use crate::receiver_access::ReceiverAccess;
    use crate::runtime::scroll::{ScrollPreferences, ScrollRuntime};
    use openlogi_core::config::VerticalScrollSensitivity;
    use openlogi_hid::CaptureChannelSlot;

    let (_signal, device_io) = openlogi_hid::device_io_channel();
    let (ring, _ring_rx) = tokio::sync::mpsc::unbounded_channel();
    let access = DeviceAccess {
        channel: CaptureChannelSlot::default(),
        registry: openlogi_hid::ChannelRegistry::default(),
        receiver_access: ReceiverAccess::default(),
        device_io,
        transport_turns: crate::hardware::TransportTurns::default(),
    };
    let mut actions =
        crate::runtime::ActionRuntime::new(Arc::default(), Arc::default(), access, ring).unwrap();
    let mut scroll = ScrollRuntime::spawn(Arc::new(ScrollPreferences::new(
        false,
        VerticalScrollSensitivity::default(),
    )))
    .unwrap();

    let emitted = Arc::new(Mutex::new(Vec::new()));
    let emitted_sink = Arc::clone(&emitted);
    let outputs = GestureOutputs::new(actions.dispatcher(), scroll.input(), Arc::default())
        .with_standard_wheel_probes(
            Arc::new(move |delta| emitted_sink.lock().unwrap().push(delta)),
            Arc::default(),
        );
    let mut dispatcher = InputDispatcher::new(outputs);

    let mut normal_plan = standard_wheel_dispatch_plan();
    normal_plan.smooth_thumbwheel_verdict = openlogi_core::app::SmoothVerdict::Standard120;
    normal_plan.invert_thumbwheel = false;

    let mut inverted_plan = normal_plan.clone();
    inverted_plan.invert_thumbwheel = true;

    let session_a = HidppSessionId::with_epoch("mouse-a", 1);
    let session_b = HidppSessionId::with_epoch("mouse-a", 2);

    dispatcher.dispatch(
        &session_a,
        &normal_plan,
        CapturedInput::Scroll {
            increments: 4,
            resolution: WheelResolution::UNKNOWN,
        },
    );
    let normal_x = emitted.lock().unwrap()[0].x();
    emitted.lock().unwrap().clear();

    dispatcher.dispatch(
        &session_b,
        &inverted_plan,
        CapturedInput::Scroll {
            increments: 4,
            resolution: WheelResolution::UNKNOWN,
        },
    );
    let inverted_x = emitted.lock().unwrap()[0].x();

    assert!(normal_x != 0.0);
    assert!((normal_x + inverted_x).abs() < f64::EPSILON);

    scroll.shutdown();
    actions.shutdown();
}

#[test]
fn regression_2c_raw_xy_feeds_interactive_dpi_motion_when_button_has_shift_gestures() {
    use std::collections::BTreeMap;

    use crate::hardware::DeviceAccess;
    use crate::receiver_access::ReceiverAccess;
    use crate::runtime::scroll::{ScrollPreferences, ScrollRuntime};
    use crate::runtime::{ActionRequest, ActionRuntime, interactive_dpi_bridge};
    use openlogi_core::binding::GestureDirection;
    use openlogi_core::config::VerticalScrollSensitivity;
    use openlogi_hid::CaptureChannelSlot;

    interactive_dpi_bridge().cancel();

    let (_signal, device_io) = openlogi_hid::device_io_channel();
    let (req_tx, mut req_rx) = tokio::sync::mpsc::unbounded_channel();
    let access = DeviceAccess {
        channel: CaptureChannelSlot::default(),
        registry: openlogi_hid::ChannelRegistry::default(),
        receiver_access: ReceiverAccess::default(),
        device_io,
        transport_turns: crate::hardware::TransportTurns::default(),
    };
    let mut actions =
        ActionRuntime::new(std::sync::Arc::default(), std::sync::Arc::default(), access, req_tx)
            .unwrap();
    let mut scroll = ScrollRuntime::spawn(std::sync::Arc::new(ScrollPreferences::new(
        false,
        VerticalScrollSensitivity::default(),
    )))
    .unwrap();
    let mut dispatcher = InputDispatcher::new(GestureOutputs::new(
        actions.dispatcher(),
        scroll.input(),
        std::sync::Arc::default(),
    ));

    let mut cfg = openlogi_core::config::Config::default();
    cfg.set_gesture_mode("mx-3s", ButtonId::GestureButton, false);
    cfg.set_binding(
        "mx-3s",
        ButtonId::GestureButton,
        Binding::Single(Action::InteractiveDpiControl),
    );
    cfg.set_gshift_gesture_binding(
        "mx-3s",
        ButtonId::GestureButton,
        BTreeMap::from([(GestureDirection::Left, Action::NextDesktop)]),
    );
    let plan = crate::capture_plan::plan_for_device(
        &cfg,
        crate::capture_plan::PlanDevice {
            physical_key: openlogi_core::device_order::PhysicalDeviceKey::parse(
                "receiver:cafe:slot:1",
            )
            .expect("physical key"),
            config_key: "mx-3s",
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

    let session = HidppSessionId::with_epoch("mx-3s", 42);
    dispatcher.dispatch(
        &session,
        &plan,
        CapturedInput::ButtonDown(ButtonId::GestureButton),
    );

    // Wait for ButtonRuntimeOwner worker thread to process Started -> interactive_dpi_bridge().begin.
    let begin = std::iter::repeat_with(|| {
        std::thread::sleep(std::time::Duration::from_millis(5));
        req_rx.try_recv().ok()
    })
    .take(40)
    .flatten()
    .next()
    .expect("InteractiveDpiBegin emitted");
    assert!(matches!(begin, ActionRequest::InteractiveDpiBegin { .. }));
    assert!(interactive_dpi_bridge().is_active());

    // RawXy from firmware (because shift_gestures armed RawXy diversion) feeds InteractiveDpiMotion!
    dispatcher.dispatch(
        &session,
        &plan,
        CapturedInput::RawXy {
            button: ButtonId::GestureButton,
            dx: 36,
            dy: 2,
        },
    );
    assert!(interactive_dpi_bridge().is_cursor_frozen());
    assert_eq!(
        req_rx.try_recv().expect("InteractiveDpiMotion"),
        ActionRequest::InteractiveDpiMotion { delta_x: 36 }
    );

    dispatcher.dispatch(
        &session,
        &plan,
        CapturedInput::ButtonUp(ButtonId::GestureButton),
    );
    interactive_dpi_bridge().cancel();
    scroll.shutdown();
    actions.shutdown();
}

#[test]
fn shifted_main_wheel_accumulates_notches_resets_on_reversal_and_dispatches_action() {
    use std::sync::{Arc, Mutex};

    use crate::hardware::DeviceAccess;
    use crate::receiver_access::ReceiverAccess;
    use crate::runtime::scroll::{ScrollPreferences, ScrollRuntime};
    use crate::runtime::{ActionRequest, ActionRuntime};
    use openlogi_core::config::VerticalScrollSensitivity;
    use openlogi_hid::CaptureChannelSlot;

    let (_signal, device_io) = openlogi_hid::device_io_channel();
    let (req_tx, mut req_rx) = tokio::sync::mpsc::unbounded_channel();
    let access = DeviceAccess {
        channel: CaptureChannelSlot::default(),
        registry: openlogi_hid::ChannelRegistry::default(),
        receiver_access: ReceiverAccess::default(),
        device_io,
        transport_turns: crate::hardware::TransportTurns::default(),
    };
    let mut actions =
        ActionRuntime::new(Arc::default(), Arc::default(), access, req_tx).unwrap();
    let mut scroll = ScrollRuntime::spawn(Arc::new(ScrollPreferences::new(
        false,
        VerticalScrollSensitivity::default(),
    )))
    .unwrap();
    let wheel_ticks = Arc::new(Mutex::new(Vec::new()));
    let wheel_sink = Arc::clone(&wheel_ticks);
    let outputs = GestureOutputs::new(actions.dispatcher(), scroll.input(), Arc::default())
        .with_standard_wheel_probes(
            Arc::new(move |d| wheel_sink.lock().unwrap().push(d)),
            Arc::default(),
        );
    let mut dispatcher = InputDispatcher::new(outputs);

    let mut cfg = openlogi_core::config::Config::default();
    cfg.set_gshift_binding(
        "mx-3s",
        ButtonId::MainWheelUp,
        Some(Action::BacklightLevelUp),
    );
    cfg.set_gshift_binding(
        "mx-3s",
        ButtonId::MainWheelDown,
        Some(Action::BacklightLevelDown),
    );
    let mut plan = crate::capture_plan::plan_for_device(
        &cfg,
        crate::capture_plan::PlanDevice {
            physical_key: openlogi_core::device_order::PhysicalDeviceKey::parse(
                "receiver:cafe:slot:1",
            )
            .expect("physical key"),
            config_key: "mx-3s",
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

    let session = HidppSessionId::with_epoch("mx-3s", 77);
    let res = per_notch(8);
    dispatcher.shift_held.press(&session, ButtonId::G9);

    // Sub-notch +5 + +4 = 9 -> 1 MainWheelUp notch (+1 remainder), zero scroll output.
    dispatcher.dispatch(
        &session,
        &plan,
        CapturedInput::MainWheel {
            delta: 5,
            per_notch: res,
        },
    );
    assert!(req_rx.try_recv().is_err());
    dispatcher.dispatch(
        &session,
        &plan,
        CapturedInput::MainWheel {
            delta: 4,
            per_notch: res,
        },
    );
    assert_eq!(
        req_rx.try_recv().expect("MainWheelUp action"),
        ActionRequest::BacklightLevelStep {
            device_key: Some("mx-3s".into()),
            up: true,
        }
    );
    assert!(wheel_ticks.lock().unwrap().is_empty());

    // Reversal (-8) discards +1 remainder and fires MainWheelDown immediately.
    dispatcher.dispatch(
        &session,
        &plan,
        CapturedInput::MainWheel {
            delta: -8,
            per_notch: res,
        },
    );
    assert_eq!(
        req_rx.try_recv().expect("MainWheelDown action"),
        ActionRequest::BacklightLevelStep {
            device_key: Some("mx-3s".into()),
            up: false,
        }
    );
    assert!(wheel_ticks.lock().unwrap().is_empty());

    scroll.shutdown();
    actions.shutdown();
}
