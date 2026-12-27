//! Resolve captured HID++ inputs against the active per-device plan.

mod wheel;

use std::collections::{HashMap, HashSet};
use std::num::NonZeroU8;
use std::time::{Duration, Instant as StdInstant};

use openlogi_core::app::SmoothVerdict;
use openlogi_core::binding::{Action, Binding, ButtonId, HeldWheel, default_binding};
use openlogi_core::config::ThumbwheelSensitivity;
use openlogi_core::scroll::ScrollDelta;
use openlogi_hid::CapturedInput;
use openlogi_hid::thumbwheel::WheelResolution;
use tokio::time::Instant as TokioInstant;
use tracing::debug;

use self::wheel::{ScrollScale, WheelAccumulators, WheelOutput, WheelRotation};
use super::GestureOutputs;
use crate::capture_plan::DispatchPlan;
use crate::runtime::hook::SharedHookMaps;
use crate::runtime::{HidppSessionId, PointerPress, PressToken};

/// Disambiguation window between a single and double capacitive tap on a
/// `0x2150 Thumbwheel` when [`ButtonId::ThumbwheelDoubleTap`] is bound.
pub(crate) const THUMBWHEEL_DOUBLE_TAP_WINDOW: Duration = Duration::from_millis(260);

#[derive(Clone, Debug)]
struct PendingThumbwheelTap {
    due_at: TokioInstant,
    single_binding: Option<Binding>,
    pointer: Option<PointerPress>,
}

/// Effective thumb-wheel configuration whose continuity is tied to one
/// dispatch plan. A binding or sensitivity update clears accumulated state
/// without cycling an unchanged HID++ diversion.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct WheelConfiguration {
    up: Action,
    down: Action,
    sensitivity: ThumbwheelSensitivity,
}

impl WheelConfiguration {
    /// Resolve both directional bindings and their shared sensitivity, honoring
    /// active cross-device `MX-Shift` / `G-Shift` overrides.
    pub(super) fn for_plan(plan: &DispatchPlan, shifted: bool) -> Self {
        let action = |button| {
            press_binding(plan, button, shifted)
                .map_or_else(|| default_binding(button), Binding::click_action)
        };
        Self {
            up: action(ButtonId::ThumbwheelScrollUp),
            down: action(ButtonId::ThumbwheelScrollDown),
            sensitivity: plan.thumbwheel_sensitivity,
        }
    }

    fn action(&self, rotation: WheelRotation) -> &Action {
        match rotation.button() {
            ButtonId::ThumbwheelScrollUp => &self.up,
            ButtonId::ThumbwheelScrollDown => &self.down,
            _ => unreachable!("wheel rotations only map to thumb-wheel directions"),
        }
    }
}

#[derive(Clone, Debug)]
struct HeldPress {
    press: PressToken,
    is_gesture: bool,
    started_shifted: bool,
}

/// Correlates what happens during a held press - a completed HID++ gesture,
/// or wheel movement under a wheel-hold button - with the exact physical
/// press token admitted by the shared button runtime. The runtime remains the
/// sole authority on whether the token is still active.
#[derive(Default)]
struct HeldPresses {
    tokens: HashMap<(HidppSessionId, ButtonId), HeldPress>,
}

impl HeldPresses {
    fn start(
        &mut self,
        session: &HidppSessionId,
        button: ButtonId,
        press: PressToken,
        is_gesture: bool,
        started_shifted: bool,
    ) {
        self.tokens.insert(
            (session.clone(), button),
            HeldPress {
                press,
                is_gesture,
                started_shifted,
            },
        );
    }

    fn get(&self, session: &HidppSessionId, button: ButtonId) -> Option<&HeldPress> {
        self.tokens.get(&(session.clone(), button))
    }

    fn end(&mut self, session: &HidppSessionId, button: ButtonId) {
        self.tokens.remove(&(session.clone(), button));
    }

    fn cancel_session(&mut self, session: &HidppSessionId) {
        self.tokens.retain(|(candidate, _), _| candidate != session);
    }
}

/// Wheel state scoped to exact capture-session incarnations. Keying by session
/// rather than device prevents a replacement epoch from inheriting progress or
/// having its state removed by a stale completion from the previous epoch.
#[derive(Default)]
struct SessionWheels(HashMap<HidppSessionId, WheelAccumulators>);

impl SessionWheels {
    fn for_session(&mut self, session: &HidppSessionId) -> &mut WheelAccumulators {
        self.0.entry(session.clone()).or_default()
    }

    fn cancel_session(&mut self, session: &HidppSessionId) {
        self.0.remove(session);
    }
}

/// Accumulates high-resolution HID++ `0x2121` sub-notch increments into whole
/// discrete detents for `Standard120` target applications.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct MainWheelNotchAccumulator {
    remainder: i32,
    per_notch: Option<NonZeroU8>,
}

impl MainWheelNotchAccumulator {
    /// Add `delta` sub-notch increments at `per_notch` resolution and return
    /// the signed number of whole notches crossed.
    ///
    /// Reversing scroll direction immediately discards any stale sub-notch
    /// remainder in the opposite direction so the first physical detent after a
    /// reversal fires without slack.
    fn accumulate(&mut self, delta: i16, per_notch: NonZeroU8) -> i32 {
        if delta == 0 {
            return 0;
        }
        if self.per_notch != Some(per_notch) {
            self.remainder = 0;
            self.per_notch = Some(per_notch);
        }
        let delta = i32::from(delta);
        if (self.remainder > 0 && delta < 0) || (self.remainder < 0 && delta > 0) {
            self.remainder = 0;
        }
        let step = i32::from(per_notch.get());
        let total = self.remainder + delta;
        let notches = total / step;
        self.remainder = total % step;
        notches
    }
}

/// Accumulates fractional `0x2150` thumbwheel ticks into whole `+/-1.0`
/// (`+/-120` `WHEEL_DELTA`) detents for `Standard120` target applications.
#[derive(Clone, Copy, Debug, Default)]
struct ThumbwheelNotchAccumulator {
    rem_x: f64,
    rem_y: f64,
}

impl ThumbwheelNotchAccumulator {
    fn accumulate(&mut self, delta: ScrollDelta) -> (i32, i32) {
        (
            Self::step_axis(&mut self.rem_x, delta.x()),
            Self::step_axis(&mut self.rem_y, delta.y()),
        )
    }

    #[expect(
        clippy::cast_possible_truncation,
        reason = "clamped to [-128.0, 128.0] before truncation"
    )]
    fn step_axis(rem: &mut f64, delta: f64) -> i32 {
        if !delta.is_finite() || delta == 0.0 {
            return 0;
        }
        if (*rem > 0.0 && delta < 0.0) || (*rem < 0.0 && delta > 0.0) {
            *rem = 0.0;
        }
        let total = (*rem + delta).clamp(-128.0, 128.0);
        let notches = total.trunc() as i32;
        *rem = total - f64::from(notches);
        notches
    }
}

/// Input routing plus the per-session state retained between
/// captured events. Capture-session lifecycle remains owned by the parent.
pub(super) struct InputDispatcher {
    hook_maps: SharedHookMaps,
    outputs: GestureOutputs,
    wheels: SessionWheels,
    main_wheel_notches: HashMap<HidppSessionId, MainWheelNotchAccumulator>,
    shift_wheel_notches: HashMap<HidppSessionId, MainWheelNotchAccumulator>,
    thumbwheel_notches: HashMap<HidppSessionId, ThumbwheelNotchAccumulator>,
    pending_thumbwheel_taps: HashMap<HidppSessionId, PendingThumbwheelTap>,
    held_presses: HeldPresses,
    shift_held: HeldShift,
}

impl InputDispatcher {
    /// Build a dispatcher for session-owned capture-plan snapshots.
    pub(super) fn new(outputs: GestureOutputs) -> Self {
        Self {
            hook_maps: outputs.hook_maps.clone(),
            outputs,
            wheels: SessionWheels::default(),
            main_wheel_notches: HashMap::new(),
            shift_wheel_notches: HashMap::new(),
            thumbwheel_notches: HashMap::new(),
            pending_thumbwheel_taps: HashMap::new(),
            held_presses: HeldPresses::default(),
            shift_held: HeldShift::default(),
        }
    }

    /// Earliest pending `260 ms` single-tap expiry across active sessions.
    pub(super) fn next_thumbwheel_tap_deadline(&self) -> Option<TokioInstant> {
        self.pending_thumbwheel_taps
            .values()
            .map(|pending| pending.due_at)
            .min()
    }

    /// Drop any pending `260 ms` thumbwheel single-taps when device I/O suspends.
    pub(super) fn clear_pending_thumbwheel_taps(&mut self) {
        self.pending_thumbwheel_taps.clear();
    }

    /// Dispatch any pending `ButtonId::Thumbwheel` single-tap whose `260 ms`
    /// double-tap window expired at or before `now`.
    pub(super) fn flush_due_thumbwheel_taps(&mut self, now: TokioInstant) {
        let due_sessions: Vec<HidppSessionId> = self
            .pending_thumbwheel_taps
            .iter()
            .filter_map(|(session, pending)| (pending.due_at <= now).then_some(session.clone()))
            .collect();
        for session in due_sessions {
            if let Some(pending) = self.pending_thumbwheel_taps.remove(&session) {
                debug!(
                    key = session.device_key(),
                    "thumbwheel 260 ms window elapsed -> firing single tap"
                );
                self.outputs.actions.dispatch_hidpp_button_pulse(
                    &session,
                    ButtonId::Thumbwheel,
                    pending.single_binding.as_ref(),
                    pending.pointer,
                );
            }
        }
    }

    /// Whether `session` still holds an admitted gesture press for `button`.
    #[cfg(test)]
    pub(super) fn holds_gesture_press(&self, session: &HidppSessionId, button: ButtonId) -> bool {
        self.held_presses
            .get(session, button)
            .is_some_and(|held| held.is_gesture)
    }

    /// Cancel every input lifecycle retained for one capture session.
    pub(super) fn cancel_session(&mut self, session: &HidppSessionId) {
        self.outputs.cancel_session(session);
        self.wheels.cancel_session(session);
        self.main_wheel_notches.remove(session);
        self.shift_wheel_notches.remove(session);
        self.thumbwheel_notches.remove(session);
        self.pending_thumbwheel_taps.remove(session);
        self.held_presses.cancel_session(session);
        crate::runtime::diverted_hook_gesture_bridge().cancel_session(session);
        self.shift_held.0.remove(session);
        crate::runtime::global_shift().cancel_session(session);
        self.publish_shift(session);
    }

    /// Flush active smooth/momentum main-wheel output and reset sub-notch state
    /// when `session` transitions from `SmoothHiDpi` to `Standard120`.
    pub(super) fn flush_main_wheel_to_standard(&mut self, session: &HidppSessionId) {
        self.main_wheel_notches.remove(session);
        self.outputs.flush_main_wheel_to_standard(session);
    }

    /// Clear any partial sub-notch remainder stored for `session`.
    pub(super) fn reset_main_wheel_notches(&mut self, session: &HidppSessionId) {
        self.main_wheel_notches.remove(session);
    }

    /// Flush active smooth thumbwheel VSync glide and reset sub-notch state
    /// when `session` transitions from `SmoothHiDpi` to `Standard120`.
    pub(super) fn flush_thumbwheel_to_standard(&mut self, session: &HidppSessionId) {
        self.thumbwheel_notches.remove(session);
        self.outputs.flush_thumbwheel_to_standard(session);
    }

    /// Clear any partial thumbwheel sub-notch remainder stored for `session`.
    pub(super) fn reset_thumbwheel_notches(&mut self, session: &HidppSessionId) {
        self.thumbwheel_notches.remove(session);
    }

    /// Tell the OS hook whether `session`'s device has G-Shift held, so its
    /// gesture buttons resolve the shifted layer too.
    fn publish_shift(&self, session: &HidppSessionId) {
        let key = session.device_key();
        if let Ok(mut maps) = self.hook_maps.write() {
            if self.shift_held.active(session) {
                maps.shift_held.insert(key.to_owned());
            } else {
                maps.shift_held.remove(key);
            }
        }
    }

    /// Hold G-Shift if `button` is bound to it; `true` when it was.
    fn start_gshift(
        &mut self,
        session: &HidppSessionId,
        plan: &DispatchPlan,
        button: ButtonId,
    ) -> bool {
        let is_shift = plan.bindings.get(&button).is_some_and(Binding::is_gshift);
        if is_shift {
            debug!(
                key = session.device_key(),
                ?button,
                "G-Shift / MX-Shift held"
            );
            self.shift_held.press(session, button);
            crate::runtime::global_shift().press(session, button);
            self.publish_shift(session);
        }
        is_shift
    }

    /// Release `button` if it is a held G-Shift button; `true` when it was.
    fn end_gshift(&mut self, session: &HidppSessionId, button: ButtonId) -> bool {
        let local = self.shift_held.release(session, button);
        let global = crate::runtime::global_shift().release(session, button);
        let released = local || global;
        if released {
            self.publish_shift(session);
        }
        released
    }

    /// `button`'s binding, from the G-Shift layer while G-Shift is held, and
    /// the pointer identity that the press carries. A gesture source has no
    /// binding: its click/swipe map owns the press.
    fn binding_for<'p>(
        &self,
        session: &HidppSessionId,
        plan: &'p DispatchPlan,
        button: ButtonId,
        is_gesture: bool,
    ) -> (Option<&'p Binding>, Option<PointerPress>) {
        let shifted = !is_gesture
            && (self.shift_held.active(session) || crate::runtime::global_shift().is_active());
        let pointer = plan.pointer.as_ref().map(|pointer| {
            if shift_binding(plan, button, shifted).is_some() {
                pointer.unscoped_press()
            } else {
                pointer.press(button)
            }
        });
        let binding = (!is_gesture)
            .then(|| press_binding(plan, button, shifted))
            .flatten();
        (binding, pointer)
    }

    /// Route one captured input from `session` to its bound action or
    /// re-synthesised scroll output.
    pub(super) fn dispatch(
        &mut self,
        session: &HidppSessionId,
        plan: &DispatchPlan,
        input: CapturedInput,
    ) {
        let key = session.device_key();
        match input {
            CapturedInput::Gesture(button, direction) => {
                self.dispatch_gesture(session, plan, button, direction);
            }
            CapturedInput::RawXy { button, dx, dy } => {
                crate::runtime::diverted_hook_gesture_bridge().note_hardware_raw_xy(session, button);
                if crate::runtime::continuous_2d_bridge().is_active() {
                    let _ = crate::runtime::continuous_2d_bridge().on_motion(
                        i32::from(dx),
                        i32::from(dy),
                        true,
                    );
                    return;
                }
                let held = self.held_presses.get(session, button);
                let is_gesture = held.is_some_and(|h| h.is_gesture);
                if is_gesture
                    && let Some(held) = held
                    && let Some(action_2d) =
                        Self::gesture_2d_action(plan, button, held.started_shifted)
                {
                    let _ = crate::runtime::continuous_2d_bridge()
                        .begin_press(held.press.clone(), &action_2d);
                    let _ = crate::runtime::continuous_2d_bridge().on_motion(
                        i32::from(dx),
                        i32::from(dy),
                        true,
                    );
                    return;
                }
                if !is_gesture && dx != 0 && crate::runtime::interactive_dpi_bridge().is_active() {
                    let _ = crate::runtime::interactive_dpi_bridge().on_motion(i32::from(dx));
                }
            }
            CapturedInput::ButtonDown(button) => {
                crate::runtime::global_shift().disarm_freehand();
                self.dispatch_button_down(session, plan, button);
            }
            CapturedInput::ButtonUp(button) => {
                if self.end_gshift(session, button) {
                    return;
                }
                if let Some((press_tok, click_action)) =
                    crate::runtime::diverted_hook_gesture_bridge().end_on_button_up(session, button)
                {
                    let _ = self
                        .outputs
                        .actions
                        .try_dispatch_while_pressed(&press_tok, &click_action);
                }
                self.outputs.actions.try_hidpp_button_up(session, button);
                self.held_presses.end(session, button);
            }
            CapturedInput::ButtonPulse(button) => {
                crate::runtime::global_shift().disarm_freehand();
                self.dispatch_button_pulse(session, plan, button);
            }
            CapturedInput::Scroll {
                increments,
                resolution,
            } => {
                if increments != 0 {
                    crate::runtime::global_shift().disarm_freehand();
                }
                self.dispatch_wheel(session, plan, increments, resolution);
            }
            CapturedInput::HeldWheel {
                button,
                delta,
                per_notch,
            } => {
                if delta != 0 {
                    crate::runtime::global_shift().disarm_freehand();
                }
                self.dispatch_held_wheel(session, plan, button, delta, per_notch);
            }
            CapturedInput::MainWheel { delta, per_notch } => {
                if delta != 0 {
                    crate::runtime::global_shift().disarm_freehand();
                }
                self.dispatch_main_wheel(session, plan, delta, per_notch);
            }
            CapturedInput::Interrupted => self.cancel_session(session),
            CapturedInput::HostModeEntered => self.outputs.actions.host_mode_entered(key),
            CapturedInput::SwitchAnalytics { switch, count } => {
                self.outputs
                    .telemetry
                    .record_switch_clicks(key, switch, u64::from(count));
            }
            CapturedInput::ButtonDiverted(_) => {
                unreachable!("the session's forwarder records diverted buttons instead")
            }
        }
    }

    fn gesture_2d_action(
        plan: &DispatchPlan,
        button: ButtonId,
        started_shifted: bool,
    ) -> Option<Action> {
        let map = if started_shifted {
            plan.shift_gestures.get(&button)
        } else {
            plan.gesture_bindings
                .get(&button)
                .or_else(|| plan.side_gesture_bindings.get(&button))
        }?;
        map.values().find(|a| a.is_continuous_2d_hold()).cloned()
    }

    fn dispatch_gesture(
        &self,
        session: &HidppSessionId,
        plan: &DispatchPlan,
        button: ButtonId,
        direction: openlogi_core::binding::GestureDirection,
    ) {
        let key = session.device_key();
        let Some(held) = self
            .held_presses
            .get(session, button)
            .filter(|held| held.is_gesture)
        else {
            debug!(key, %button, ?direction, "gesture from a non-gesture or canceled button lifecycle - ignored");
            return;
        };
        if Self::gesture_2d_action(plan, button, held.started_shifted).is_some()
            && direction != openlogi_core::binding::GestureDirection::Click
        {
            return;
        }
        let gesture_map = if held.started_shifted {
            plan.shift_gestures.get(&button)
        } else {
            plan.gesture_bindings
                .get(&button)
                .or_else(|| plan.side_gesture_bindings.get(&button))
        };
        if let Some(action) = gesture_map.and_then(|map| map.get(&direction)) {
            debug!(key, %button, ?direction, action = %action.label(), "gesture -> action");
            if !self
                .outputs
                .actions
                .try_dispatch_while_pressed(&held.press, action)
            {
                debug!(key, %button, ?direction, "gesture press no longer active - ignored");
            }
        } else {
            debug!(key, %button, ?direction, "gesture with no binding - ignored");
        }
    }

    fn dispatch_button_down(
        &mut self,
        session: &HidppSessionId,
        plan: &DispatchPlan,
        button: ButtonId,
    ) {
        if self.start_gshift(session, plan, button) {
            return;
        }
        let key = session.device_key();
        let shifted = self.shift_held.active(session) || crate::runtime::global_shift().is_active();
        // A raw-XY gesture source owns its click/swipe map; its physical
        // lifecycle is still tracked, but it must not also fire the
        // single-action projection on down. When a source was raw-XY
        // diverted solely for `shift_gestures`, an unshifted press
        // dispatches its normal single/long-press/wheel-hold binding.
        let (is_gesture, started_shifted) = if shifted && plan.shift_gestures.contains_key(&button)
        {
            (true, true)
        } else if shifted && plan.shift_bindings.contains_key(&button) {
            (false, false)
        } else {
            (
                plan.gesture_bindings.contains_key(&button)
                    || plan.side_gesture_bindings.contains_key(&button),
                false,
            )
        };
        let (binding, pointer) = self.binding_for(session, plan, button, is_gesture);
        let tracks_hold = is_gesture || binding.is_some_and(Binding::is_wheel_hold);
        if let Some(binding) = binding {
            debug!(key, ?button, action = %binding.click_action().label(), "HID++ button -> binding");
        } else {
            debug!(key, ?button, "HID++ button with no binding - ignored");
        }
        let press = self
            .outputs
            .actions
            .try_hidpp_button_down(session, button, binding, pointer);
        if tracks_hold {
            if let Some(press) = press {
                if is_gesture && button.is_tilt_button() {
                    let gesture_map = if started_shifted {
                        plan.shift_gestures.get(&button)
                    } else {
                        plan.gesture_bindings
                            .get(&button)
                            .or_else(|| plan.side_gesture_bindings.get(&button))
                    };
                    if let Some(map) = gesture_map {
                        crate::runtime::diverted_hook_gesture_bridge().begin(
                            session,
                            button,
                            press.clone(),
                            map.clone(),
                        );
                    }
                }
                self.held_presses
                    .start(session, button, press, is_gesture, started_shifted);
            } else {
                self.held_presses.end(session, button);
            }
        }
    }

    /// Route one diverted `0x2121` main-wheel report according to the active
    /// target window's smooth-wheel verdict (or the bonus `Fn` / `MX-Shift`
    /// `MainWheelUp` / `MainWheelDown` layer when active).
    fn dispatch_main_wheel(
        &mut self,
        session: &HidppSessionId,
        plan: &DispatchPlan,
        delta: i16,
        per_notch: NonZeroU8,
    ) {
        let shifted = self.shift_held.active(session) || crate::runtime::global_shift().is_active();
        if shifted && delta != 0 {
            let wheel_button = if delta > 0 {
                ButtonId::MainWheelUp
            } else {
                ButtonId::MainWheelDown
            };
            if let Some(binding) = plan.shift_bindings.get(&wheel_button) {
                let action = binding.click_action();
                if action != Action::None {
                    let notches = self
                        .shift_wheel_notches
                        .entry(session.clone())
                        .or_default()
                        .accumulate(delta, per_notch);
                    for _ in 0..notches.unsigned_abs() {
                        self.outputs.actions.dispatch_pointer_action(
                            &action,
                            Some(session.device_key()),
                            plan.pointer.as_ref().map(crate::runtime::PointerSelection::unscoped_press),
                        );
                    }
                    return;
                }
            }
        } else if !shifted {
            self.shift_wheel_notches.remove(session);
        }
        let natural = openlogi_inject::natural_scrolling();
        let verdict = if self.outputs.is_ring_showing() {
            SmoothVerdict::Standard120
        } else {
            plan.smooth_wheel_verdict
        };
        match verdict {
            SmoothVerdict::SmoothHiDpi => {
                self.outputs.post_main_wheel_scroll(
                    session,
                    main_wheel_scroll(delta, per_notch, plan.invert_wheel, natural),
                    per_notch.get() > 1,
                    plan.momentum.resolve(),
                );
            }
            SmoothVerdict::Standard120 => {
                let notches = self
                    .main_wheel_notches
                    .entry(session.clone())
                    .or_default()
                    .accumulate(delta, per_notch);
                if notches == 0 {
                    return;
                }
                let tick = standard_wheel_tick(notches, plan.invert_wheel, natural);
                for _ in 0..notches.unsigned_abs() {
                    self.outputs.post_standard_wheel_notch(tick);
                }
            }
        }
    }

    /// A firmware-reported tap with no hold, such as the thumb-wheel touch
    /// sensor: fire `button`'s binding once, or run the `260 ms` double-tap
    /// disambiguator when `button == ButtonId::Thumbwheel` and
    /// `ButtonId::ThumbwheelDoubleTap` is bound in the active scope.
    fn dispatch_button_pulse(
        &mut self,
        session: &HidppSessionId,
        plan: &DispatchPlan,
        button: ButtonId,
    ) {
        let key = session.device_key();
        let shifted = self.shift_held.active(session) || crate::runtime::global_shift().is_active();
        if button == ButtonId::Thumbwheel {
            let double_binding = press_binding(plan, ButtonId::ThumbwheelDoubleTap, shifted)
                .filter(|b| b.click_action() != Action::None);
            if let Some(double_binding) = double_binding {
                let now = TokioInstant::now();
                if let Some(pending) = self.pending_thumbwheel_taps.remove(session) {
                    if now <= pending.due_at {
                        debug!(
                            key,
                            action = %double_binding.click_action().label(),
                            "thumbwheel second tap within 260 ms -> firing ThumbwheelDoubleTap"
                        );
                        self.outputs.actions.dispatch_hidpp_button_pulse(
                            session,
                            ButtonId::ThumbwheelDoubleTap,
                            Some(double_binding),
                            plan.pointer
                                .as_ref()
                                .map(|pointer| pointer.press(ButtonId::ThumbwheelDoubleTap)),
                        );
                        return;
                    }
                    // Previous pending tap already expired before this second tap arrived;
                    // flush the expired single tap first and arm a fresh window below.
                    self.outputs.actions.dispatch_hidpp_button_pulse(
                        session,
                        ButtonId::Thumbwheel,
                        pending.single_binding.as_ref(),
                        pending.pointer,
                    );
                }
                debug!(key, "thumbwheel first tap -> arming 260 ms double-tap window");
                self.pending_thumbwheel_taps.insert(
                    session.clone(),
                    PendingThumbwheelTap {
                        due_at: now + THUMBWHEEL_DOUBLE_TAP_WINDOW,
                        single_binding: press_binding(plan, ButtonId::Thumbwheel, shifted).cloned(),
                        pointer: plan
                            .pointer
                            .as_ref()
                            .map(|pointer| pointer.press(ButtonId::Thumbwheel)),
                    },
                );
                return;
            }
            // Fast path (0 ms latency): ThumbwheelDoubleTap is unbound -> clear any
            // stale pending tap and dispatch Thumbwheel immediately below!
            self.pending_thumbwheel_taps.remove(session);
        }
        let binding = press_binding(plan, button, shifted);
        if let Some(binding) = binding {
            debug!(key, ?button, action = %binding.click_action().label(), "HID++ button pulse -> binding");
        } else {
            debug!(key, ?button, "HID++ button pulse with no binding - ignored");
        }
        self.outputs.actions.dispatch_hidpp_button_pulse(
            session,
            button,
            binding,
            plan.pointer.as_ref().map(|pointer| pointer.press(button)),
        );
    }

    /// Main-wheel movement under a held wheel-hold button: scroll in its
    /// place. The press learns of the movement first, so its click is
    /// suppressed even when the scroll cannot be posted.
    fn dispatch_held_wheel(
        &mut self,
        session: &HidppSessionId,
        plan: &DispatchPlan,
        button: ButtonId,
        delta: i16,
        per_notch: NonZeroU8,
    ) {
        let key = session.device_key();
        let Some(held) = self.held_presses.get(session, button) else {
            debug!(key, %button, delta, "held wheel from a canceled button lifecycle - ignored");
            return;
        };
        if !self.outputs.actions.try_wheel_while_pressed(&held.press) {
            debug!(key, %button, delta, "held wheel after the press ended - ignored");
            return;
        }
        let Some(Binding::WheelHold(binding)) = plan.bindings.get(&button) else {
            debug!(key, %button, "held wheel without a wheel-hold binding - ignored");
            return;
        };
        match binding.wheel() {
            HeldWheel::HorizontalScroll => self.outputs.post_scroll(
                session,
                held_wheel_scroll(delta, per_notch, plan.invert_wheel),
            ),
        }
    }

    fn dispatch_wheel(
        &mut self,
        session: &HidppSessionId,
        plan: &DispatchPlan,
        increments: i16,
        resolution: WheelResolution,
    ) {
        if increments != 0 {
            // Any thumbwheel rotation cancels a pending single-tap immediately
            // so scrolling never triggers a false delayed tap.
            self.pending_thumbwheel_taps.remove(session);
        }
        let effective_increments = if plan.invert_thumbwheel {
            increments.saturating_neg()
        } else {
            increments
        };
        let Some(rotation) = WheelRotation::from_increments(effective_increments) else {
            return;
        };
        let key = session.device_key();
        let button = rotation.button();
        let shifted = self.shift_held.active(session) || crate::runtime::global_shift().is_active();
        let configuration = WheelConfiguration::for_plan(plan, shifted);
        let action = configuration.action(rotation);
        let wheels = self.wheels.for_session(session);
        match wheels.advance(
            rotation,
            action,
            ScrollScale::new(resolution, configuration.sensitivity),
            StdInstant::now(),
        ) {
            WheelOutput::Idle => {}
            WheelOutput::Scroll(delta) => {
                let delta = if plan.invert_wheel && delta.y() != 0.0 {
                    ScrollDelta::wheel_ticks(delta.x(), -delta.y())
                } else {
                    delta
                };
                debug!(key, ?button, action = %action.label(), ?delta, "thumb wheel -> scroll");
                let verdict = if self.outputs.is_ring_showing() {
                    SmoothVerdict::Standard120
                } else {
                    plan.smooth_thumbwheel_verdict
                };
                match verdict {
                    SmoothVerdict::SmoothHiDpi => {
                        self.outputs.post_thumbwheel_scroll(
                            session,
                            delta,
                            SmoothVerdict::SmoothHiDpi,
                        );
                    }
                    SmoothVerdict::Standard120 => {
                        let (nx, ny) = self
                            .thumbwheel_notches
                            .entry(session.clone())
                            .or_default()
                            .accumulate(delta);
                        if nx != 0 {
                            let step = if nx > 0 { 1.0 } else { -1.0 };
                            let tick = ScrollDelta::wheel_ticks(step, 0.0);
                            for _ in 0..nx.unsigned_abs() {
                                self.outputs.post_standard_wheel_notch(tick);
                            }
                        }
                        if ny != 0 {
                            let step = if ny > 0 { 1.0 } else { -1.0 };
                            let tick = ScrollDelta::wheel_ticks(0.0, step);
                            for _ in 0..ny.unsigned_abs() {
                                self.outputs.post_standard_wheel_notch(tick);
                            }
                        }
                    }
                }
            }
            WheelOutput::FireAction(repeats) => {
                debug!(key, ?button, action = %action.label(), repeats, "thumb wheel -> action");
                for _ in 0..repeats {
                    self.outputs.actions.dispatch_pointer_action(
                        action,
                        Some(key),
                        plan.pointer.as_ref().map(|pointer| pointer.press(button)),
                    );
                }
            }
        }
    }
}

/// The horizontal scroll one held-wheel report stands for: away from the
/// user scrolls left and toward the user right, matching the thumb wheel's
/// default bindings, flipped when the device's wheel scrolls inverted (Logi
/// Options+ flips it for natural scrolling the same way).
fn held_wheel_scroll(delta: i16, per_notch: NonZeroU8, inverted: bool) -> ScrollDelta {
    let notches = f64::from(delta) / f64::from(per_notch.get());
    let rightward = if inverted { notches } else { -notches };
    ScrollDelta::wheel_ticks(rightward, 0.0)
}

/// The scroll a diverted main wheel's movement stands for: `delta` units
/// away from the user scroll up by `delta / per_notch` notches, as the wheel
/// does natively. It is reversed for the device's inversion, which the
/// wheel's native invert bit no longer applies while diverted, and for the
/// OS's natural scrolling, which macOS applies to the wheel's own events but
/// not to synthesised ones; both on cancel out.
fn main_wheel_scroll(
    delta: i16,
    per_notch: NonZeroU8,
    inverted: bool,
    natural: bool,
) -> ScrollDelta {
    let notches = f64::from(delta) / f64::from(per_notch.get());
    let upward = if inverted == natural {
        notches
    } else {
        -notches
    };
    ScrollDelta::wheel_ticks(0.0, upward)
}

/// One discrete `+/-1.0` wheel-tick step (`+/-120` `WHEEL_DELTA`) matching the
/// direction of `notches` after device inversion and OS natural scrolling.
fn standard_wheel_tick(notches: i32, inverted: bool, natural: bool) -> ScrollDelta {
    debug_assert_ne!(notches, 0);
    let upward = if (notches > 0) == (inverted == natural) {
        1.0
    } else {
        -1.0
    };
    ScrollDelta::wheel_ticks(0.0, upward)
}

/// G-Shift buttons held per session; the layer stays on until all are released.
#[derive(Default)]
struct HeldShift(HashMap<HidppSessionId, HashSet<ButtonId>>);

impl HeldShift {
    fn press(&mut self, session: &HidppSessionId, button: ButtonId) {
        self.0.entry(session.clone()).or_default().insert(button);
    }

    /// Whether `button` was a held G-Shift button.
    fn release(&mut self, session: &HidppSessionId, button: ButtonId) -> bool {
        self.0
            .get_mut(session)
            .is_some_and(|held| held.remove(&button))
    }

    fn active(&self, session: &HidppSessionId) -> bool {
        self.0.get(session).is_some_and(|held| !held.is_empty())
    }
}

/// The held G-Shift layer's binding for `button`.
fn shift_binding(plan: &DispatchPlan, button: ButtonId, shifted: bool) -> Option<&Binding> {
    shifted.then(|| plan.shift_bindings.get(&button)).flatten()
}

fn press_binding(plan: &DispatchPlan, button: ButtonId, shifted: bool) -> Option<&Binding> {
    shift_binding(plan, button, shifted).or_else(|| plan.bindings.get(&button))
}

#[cfg(test)]
mod tests;
