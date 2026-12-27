//! OS-hook capture and gesture interpretation.
//!
//! Installs the platform hook lazily, reads atomically published button maps,
//! and converts callback-thread mouse/key input into the shared action runtime.

mod diverted;

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::mpsc;
use std::sync::{Arc, RwLock};
use std::thread;
use std::time::{Duration, Instant};

use openlogi_core::binding::{
    Action, Binding, ButtonId, GestureDirection, SwipeAccumulator, default_binding,
};
use openlogi_core::config::KeyTrigger;
use openlogi_hid::DeviceRoute;
use openlogi_hook::{
    EventDevice, EventDisposition, Hook, HookEvent, KeyEvent, MouseEvent, source_is_remappable,
};
use tracing::{debug, info, warn};

use super::button::PressControl;
use super::scroll::ScrollInputHandle;
use super::{
    ActionDispatchTarget, ActionDispatcher, PointerPress, PointerSelection, PressToken,
    log_bound_action,
};
use crate::event_monitor::SharedEventMonitor;
use crate::flow::FlowInput;
pub(crate) use diverted::DivertedButtons;

/// The button maps and HID++ capture observations the OS-hook callback reads,
/// kept behind ONE lock so a config rebuild publishes one coherent snapshot. A
/// callback during a device/app switch can never combine one device's bindings
/// with another device's capture state.
#[derive(Default)]
pub struct HookMaps {
    /// Per-button immediate or threshold binding - the non-gesture dispatch path.
    pub bindings: BTreeMap<ButtonId, Binding>,
    /// Per-direction maps for the OS-hook gesture buttons (Middle/Back/Forward in
    /// gesture mode), so a hold+swipe resolves to a bound action. HID++
    /// gesture sources use the gesture watcher's separate map instead.
    pub gestures: BTreeMap<ButtonId, BTreeMap<GestureDirection, Action>>,
    /// The pointer context that selected this snapshot, or `None` for the
    /// focused policy.
    pub(crate) pointer: Option<PointerSelection>,
    /// Device whose binding maps this snapshot contains.
    pub(crate) selected_device: Option<String>,
    /// The HID++ route of `selected_device`, which names that device's
    /// capture sessions in `diverted_buttons`.
    pub(crate) selected_route: Option<DeviceRoute>,
    /// OS-hook buttons that live HID++ capture sessions have diverted,
    /// reported by the sessions themselves. These are hardware observations,
    /// not configuration, so they survive map rebuilds.
    pub(crate) diverted_buttons: DivertedButtons,
    /// The selected device's G-Shift bindings.
    pub(crate) shift_bindings: BTreeMap<ButtonId, Binding>,
    /// The selected device's 4-way movement and click gestures on the `DuoLink` / `MX-Shift` layer.
    pub shift_gestures: BTreeMap<ButtonId, BTreeMap<GestureDirection, Action>>,
    /// Buttonless `DuoLink` `Fn` free-hand 4-way mouse motion gestures active
    /// for the selected device and foreground application (filtered to `!= Action::None`).
    pub fn_freehand_gestures: BTreeMap<GestureDirection, Action>,
    /// Devices with a G-Shift button held, set by HID++ capture. Survives map
    /// rebuilds like `diverted_buttons`.
    pub(crate) shift_held: BTreeSet<String>,
    /// Swap physical primary `LeftClick` and `RightClick` in the OS hook when
    /// enabled for a pointing device that does not perform button swap in hardware.
    pub swap_left_right: bool,
}

impl HookMaps {
    /// Whether G-Shift / `MX-Shift` is currently active on the selected device
    /// or cross-device via [`crate::runtime::global_shift`].
    fn is_shifted(&self) -> bool {
        crate::runtime::global_shift().is_active()
            || self
                .selected_device
                .as_ref()
                .is_some_and(|device| self.shift_held.contains(device))
    }

    /// The binding for `id`, whether it is a gesture button, and whether that
    /// gesture hold started on the `MX-Shift` layer (`shift_gestures`).
    fn press_binding(&self, id: ButtonId) -> (Option<Binding>, bool, bool) {
        if self.is_shifted() {
            if self.shift_gestures.contains_key(&id) {
                return (None, true, true);
            }
            if let Some(binding) = self.shift_bindings.get(&id) {
                return (Some(binding.clone()), false, false);
            }
        }
        (
            self.bindings.get(&id).cloned(),
            self.gestures.contains_key(&id),
            false,
        )
    }

    /// The pointer identity that a press of `id` carries, judged on the layer
    /// that [`Self::press_binding`] reads.
    fn pointer_press(&self, id: ButtonId) -> Option<PointerPress> {
        let pointer = self.pointer.as_ref()?;
        let on_shift_layer = self.is_shifted()
            && (self.shift_gestures.contains_key(&id) || self.shift_bindings.contains_key(&id));
        Some(if on_shift_layer {
            pointer.unscoped_press()
        } else {
            pointer.press(id)
        })
    }

    /// What a live HID++ diversion of `id` says about a press from `source`.
    fn diverted_press(&self, id: ButtonId, source: Option<&EventDevice>) -> Option<DivertedPress> {
        match source {
            Some(source) => self
                .diverted_buttons
                .owns(source, id)
                .then_some(DivertedPress::Echo),
            None => self
                .selected_route
                .as_ref()
                .is_some_and(|route| self.diverted_buttons.diverted_on(route, id))
                .then_some(DivertedPress::OtherDevice),
        }
    }
}

/// A press of an OS-hook button that HID++ capture has taken over somewhere.
/// Both edges of the press get the same disposition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DivertedPress {
    /// The OS copy of a control a capture session diverted on the same device.
    /// The session dispatches that press, so the hook must not dispatch it
    /// again (#2158). It must not pass it through either: diversion already
    /// took the control out of the native report, so this copy reaching the
    /// desktop would be a second, unbound press.
    Echo,
    /// An unattributed press of a control the selected device has diverted.
    /// None of that device's presses of it reach the OS, so another mouse sent
    /// this one and the selected device's binding is not its own (#2381). It
    /// stays native.
    OtherDevice,
}

impl DivertedPress {
    fn disposition(self) -> EventDisposition {
        match self {
            Self::Echo => EventDisposition::Suppress,
            Self::OtherDevice => EventDisposition::PassThrough,
        }
    }
}

/// Shared, atomically-published [`HookMaps`], threaded between the config owner
/// (orchestrator), the OS-hook callback, and the gesture watcher.
pub type SharedHookMaps = Arc<RwLock<HookMaps>>;

/// Shared keyboard trigger->action map for the function-key remapper. Unlike
/// mouse bindings these are not per-app-profile (M1 scope - per the spec's
/// non-goals), so a single map suffices. Keyed by the config `KeyTrigger`
/// (keycode + modifiers).
pub type SharedKeyboardBindings = Arc<RwLock<BTreeMap<KeyTrigger, Action>>>;

/// A gesture hold this old is presumed stale - real hold+swipe interactions
/// finish in well under a second, and only a lost button-up (with no OS
/// interrupt to end it, see [`press_transition`]) leaves one lingering.
const HOLD_STALE_AFTER: Duration = Duration::from_secs(10);

/// A gesture button's (Middle/Back/Forward) press held for a swipe. The swipe
/// detection itself is the hold's own [`SwipeAccumulator`], which commits a
/// swipe *mid-motion* like the HID++ gesture-button path in `openlogi-hid`; a
/// hold that never commits a direction is a plain click, fired on release.
/// The accumulator begins and ends with the hold that owns it.
#[derive(Debug)]
struct GestureHold {
    started_at: Instant,
    press: PressToken,
    swipe: SwipeAccumulator,
    started_shifted: bool,
}

impl GestureHold {
    /// Hold the press the accepted lifecycle `Down` returned.
    #[cfg(test)]
    fn new(press: PressToken, now: Instant) -> Self {
        Self::with_shift(press, now, false)
    }

    /// Hold the press the accepted lifecycle `Down` returned, recording whether
    /// it began on the `DuoLink` / `MX-Shift` gesture layer.
    fn with_shift(press: PressToken, now: Instant, started_shifted: bool) -> Self {
        let mut swipe = SwipeAccumulator::default();
        swipe.begin();
        Self {
            started_at: now,
            press,
            swipe,
            started_shifted,
        }
    }

    /// End the hold, returning its exact token and whether it was a click. A
    /// hold that committed a swipe returns `false`.
    #[cfg(test)]
    fn end(self) -> (PressToken, bool) {
        let (press, was_click, _) = self.end_with_shift();
        (press, was_click)
    }

    /// End the hold, returning `(press, was_click, started_shifted)`.
    fn end_with_shift(mut self) -> (PressToken, bool, bool) {
        let was_click = self.swipe.end();
        (self.press, was_click, self.started_shifted)
    }
}

/// Where a press of an OS-hook button stands on its callback thread. A button
/// with no phase recorded is up. Both edges of a press get its phase's
/// [`disposition`](Self::disposition), so the hook and the desktop never split
/// a press: a release follows its press, not the bindings in force when it
/// arrives.
#[derive(Debug)]
enum PressPhase {
    /// A gesture press whose lifecycle the runtime accepted. At most one
    /// button per thread holds: a gesture press is first admitted by
    /// [`ButtonPresses::admit_from`], which refuses it while another
    /// button's hold is live and ends one that went stale.
    HeldAsGesture { hold: GestureHold },
    /// A remapped press whose lifecycle the runtime accepted. Its release is
    /// suppressed too, even when moving the pointer restores a native binding
    /// before the physical release. The token is the press to cancel when
    /// attribution is lost before that release.
    Suppressed { press: PressToken },
    /// A press judged against a HID++ diversion. Its release follows the
    /// press, even if the capture session ends in between.
    Diverted(DivertedPress),
    /// A press delivered natively: unbound, bound to its own native click, or
    /// refused by the runtime.
    Passthrough,
}

impl PressPhase {
    fn disposition(&self) -> EventDisposition {
        match self {
            Self::HeldAsGesture { .. } | Self::Suppressed { .. } => EventDisposition::Suppress,
            Self::Diverted(diverted) => diverted.disposition(),
            Self::Passthrough => EventDisposition::PassThrough,
        }
    }
}

/// An input to one button's [`PressPhase`].
enum PressEvent {
    /// The button went down, and the hook gave the press this phase.
    Pressed(PressPhase),
    /// The button came up.
    Released,
    /// The OS dropped input, possibly a release with it.
    CaptureInterrupted,
}

/// What a [`PressEvent`] does to a button's recorded phase.
#[derive(Debug)]
enum NextPhase {
    /// The phase stays as recorded.
    Keep,
    /// The button is up; a release hands its press back for the I/O that ends it.
    Up,
    /// The button enters this phase.
    Enter(PressPhase),
}

/// The per-button press machine: what `event` does to a button whose recorded
/// phase is `phase` (`None`: up). Pure and total; [`ButtonPresses`] applies it
/// and the hook performs the I/O.
fn press_transition(phase: Option<&PressPhase>, event: PressEvent) -> NextPhase {
    match (phase, event) {
        // A button cannot be pressed while it is down, so a phase still
        // recorded here belongs to a press whose release was lost. The new
        // press replaces it. Kept beside the new press, a stale hold would
        // claim its release - suppressing it even when the press went native,
        // a stuck button - and turn its motion into phantom swipes.
        (_, PressEvent::Pressed(next)) => NextPhase::Enter(next),
        // A release ends its press. An interrupt ends a hold: it may have
        // dropped the hold's release, and a hold left behind turns the next
        // stray pointer move into a phantom swipe.
        (_, PressEvent::Released)
        | (Some(PressPhase::HeldAsGesture { .. }), PressEvent::CaptureInterrupted) => NextPhase::Up,
        // Any other press keeps its disposition for a release that still comes.
        (_, PressEvent::CaptureInterrupted) => NextPhase::Keep,
    }
}

/// The admission of a gesture press to its thread's one hold.
enum HoldAdmission {
    Begin,
    /// Begin after ending another button's stale hold, whose press this is.
    Replace(PressToken),
    Refuse,
}

/// A button and the device attributed to its press. macOS's one tap thread
/// sees every mouse, so two devices pressing the same button stay apart.
type PressKey = (ButtonId, Option<EventDevice>);

/// The [`PressPhase`] of every OS-hook button down on one callback thread.
#[derive(Default)]
struct ButtonPresses {
    phases: HashMap<PressKey, PressPhase>,
}

impl ButtonPresses {
    /// Record an unattributed press of `id`. Tests drive the machine without a
    /// device; the hook itself calls [`Self::press_at`].
    #[cfg(test)]
    fn press(&mut self, id: ButtonId, phase: PressPhase) -> Option<PressPhase> {
        self.press_at(id, None, phase)
    }

    fn press_at(
        &mut self,
        id: ButtonId,
        source: Option<&EventDevice>,
        phase: PressPhase,
    ) -> Option<PressPhase> {
        self.apply((id, source.cloned()), PressEvent::Pressed(phase))
    }

    /// Release an unattributed press of `id`.
    #[cfg(test)]
    fn release(&mut self, id: ButtonId) -> Option<PressPhase> {
        self.release_at(id, None)
    }

    fn release_at(&mut self, id: ButtonId, source: Option<&EventDevice>) -> Option<PressPhase> {
        self.apply((id, source.cloned()), PressEvent::Released)
    }

    /// Drop `source`'s press of `id`. Used when that device's release can no
    /// longer be recognized. A suppressed press carries its token in the phase.
    fn take_source(&mut self, id: ButtonId, source: &EventDevice) -> Option<PressPhase> {
        self.phases.remove(&(id, Some(source.clone())))
    }

    /// The OS interrupted capture: a hold ends without firing anything.
    fn interrupt(&mut self) {
        let ended: Vec<PressKey> = self
            .phases
            .iter()
            .filter_map(|(key, phase)| {
                let keep = matches!(
                    press_transition(Some(phase), PressEvent::CaptureInterrupted),
                    NextPhase::Keep
                );
                (!keep).then_some(key.clone())
            })
            .collect();
        for key in ended {
            self.phases.remove(&key);
        }
    }

    /// Apply `event` to `key`, returning the phase it ended or displaced.
    fn apply(&mut self, key: PressKey, event: PressEvent) -> Option<PressPhase> {
        match press_transition(self.phases.get(&key), event) {
            NextPhase::Keep => None,
            NextPhase::Up => self.phases.remove(&key),
            NextPhase::Enter(phase) => self.phases.insert(key, phase),
        }
    }

    fn has_gesture_hold(&self) -> bool {
        self.phases
            .values()
            .any(|phase| matches!(phase, PressPhase::HeldAsGesture { .. }))
    }

    #[cfg(test)]
    fn admit_gesture(&mut self, id: ButtonId, now: Instant) -> HoldAdmission {
        self.admit_from(id, None, now)
    }

    /// Admit a gesture press of `id` from `source` to the hold. With several
    /// gesture buttons the first live hold wins, so a second button - or the
    /// same button from another device - cannot hijack accumulated motion.
    /// The caller obtains a fresh [`PressToken`] only after this admission step.
    ///
    /// Two presses recover a hold whose button-up was lost (nothing else ever
    /// clears it when the OS drops a release without an interrupt): a re-press
    /// of the held button by the same device, whose new phase replaces the
    /// hold, and any press once the hold has aged past [`HOLD_STALE_AFTER`],
    /// without which every other gesture button would stay refused indefinitely.
    fn admit_from(
        &mut self,
        id: ButtonId,
        source: Option<&EventDevice>,
        now: Instant,
    ) -> HoldAdmission {
        let other = self
            .phases
            .iter()
            .find_map(|(&(button, ref held), phase)| match phase {
                PressPhase::HeldAsGesture { hold } if button != id || held.as_ref() != source => {
                    Some((button, held.clone(), hold.press.clone(), hold.started_at))
                }
                _ => None,
            });
        let Some((button, held, stale, started_at)) = other else {
            return HoldAdmission::Begin;
        };
        if now.saturating_duration_since(started_at) < HOLD_STALE_AFTER {
            return HoldAdmission::Refuse;
        }
        self.phases.remove(&(button, held));
        HoldAdmission::Replace(stale)
    }

    /// Feed a pointer-move delta into the hold, tagging a committed swipe with
    /// its exact press token and held button. Returns `None` while still too
    /// short, already fired, or not holding.
    #[cfg(test)]
    fn accumulate(&mut self, dx: i32, dy: i32) -> Option<(PressToken, ButtonId, GestureDirection)> {
        self.accumulate_with(dx, dy, |_, _, _| None)
            .map(|(press, button, dir, _, _)| (press, button, dir))
    }

    /// Feed a pointer-move delta into the hold, supporting both one-shot swipes
    /// and continuous proportional scrubbing actions.
    fn accumulate_with(
        &mut self,
        dx: i32,
        dy: i32,
        step_for: impl Fn(ButtonId, GestureDirection, bool) -> Option<i32>,
    ) -> Option<(PressToken, ButtonId, GestureDirection, u32, bool)> {
        let (button, hold) =
            self.phases
                .iter_mut()
                .find_map(|(&(button, _), phase)| match phase {
                    PressPhase::HeldAsGesture { hold } => Some((button, hold)),
                    _ => None,
                })?;
        let started_shifted = hold.started_shifted;
        let (dir, count) = hold
            .swipe
            .accumulate_proportional(dx, dy, |dir| step_for(button, dir, started_shifted))?;
        Some((hold.press.clone(), button, dir, count, started_shifted))
    }
}

/// Deadzone (in pixels) at which buttonless `DuoLink` `Fn` free-hand motion
/// freezes cursor drift while waiting for a `42 px` swipe commit.
pub const FREEHAND_FN_DEADZONE_PX: i32 = 18;

/// Dominant-axis travel (in pixels) at which buttonless `DuoLink` `Fn`
/// free-hand motion commits a discrete 4-way swipe.
pub const FREEHAND_FN_COMMIT_PX: i32 = 42;

/// Pause after which another discrete swipe in the same direction may fire
/// during one continuous `Fn` hold.
const FREEHAND_FN_REARM_PAUSE: Duration = Duration::from_millis(220);

/// Buttonless `DuoLink` `Fn` free-hand 4-way motion state machine.
#[derive(Clone, Debug, Default)]
pub struct FreehandFnTracker {
    epoch: Option<u64>,
    dx: i32,
    dy: i32,
    armed_hook_hold: bool,
    cursor_suppressed: bool,
    committed_dir: Option<GestureDirection>,
    scrub_axis_horizontal: Option<bool>,
    scrub_residual: i32,
    last_move_at: Option<Instant>,
}

/// Output of feeding one `(delta_x, delta_y)` motion sample into [`FreehandFnTracker`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FreehandFnStep {
    /// Whether this cursor move should be suppressed (`>= 18 px` deadzone).
    pub suppress_cursor: bool,
    /// Optional committed `(direction, repeat_count)` to execute.
    pub committed: Option<(GestureDirection, u32)>,
}

impl FreehandFnTracker {
    /// Reset all accumulated free-hand motion state.
    pub fn reset(&mut self) {
        self.epoch = None;
        self.dx = 0;
        self.dy = 0;
        self.armed_hook_hold = false;
        self.cursor_suppressed = false;
        self.committed_dir = None;
        self.scrub_axis_horizontal = None;
        self.scrub_residual = 0;
        self.last_move_at = None;
    }

    /// Record that `openlogi_hook::set_gesture_hold_active(true)` was set for
    /// this free-hand motion session (even before travel crosses `18 px`).
    pub fn arm_hook_hold(&mut self) {
        self.armed_hook_hold = true;
    }

    /// Reset this tracker and return `true` if it had armed the OS hook hold or
    /// suppressed cursor drift.
    pub fn take_active_or_suppressing(&mut self) -> bool {
        let was_active = self.armed_hook_hold || self.cursor_suppressed;
        self.reset();
        was_active
    }

    /// Whether this tracker is currently locking cursor drift.
    #[must_use]
    pub const fn is_suppressing_cursor(&self) -> bool {
        self.cursor_suppressed
    }

    /// Feed `(delta_x, delta_y)` at `now` for active shift `epoch`.
    pub fn feed(
        &mut self,
        epoch: u64,
        delta_x: i32,
        delta_y: i32,
        now: Instant,
        step_for: impl Fn(GestureDirection) -> Option<i32>,
    ) -> FreehandFnStep {
        if self.epoch != Some(epoch) {
            let keep_armed = self.armed_hook_hold;
            self.reset();
            self.armed_hook_hold = keep_armed;
            self.epoch = Some(epoch);
        }
        if self
            .last_move_at
            .is_some_and(|prev| now.saturating_duration_since(prev) >= FREEHAND_FN_REARM_PAUSE)
            && self.scrub_axis_horizontal.is_none()
        {
            self.dx = 0;
            self.dy = 0;
            self.committed_dir = None;
        }
        self.last_move_at = Some(now);

        // Continuous proportional scrubbing once an axis with `continuous_gesture_step` committed.
        if let Some(horizontal) = self.scrub_axis_horizontal
            && let Some(step_out) =
                self.feed_continuous_scrub(horizontal, delta_x, delta_y, &step_for)
        {
            return step_out;
        }

        self.dx = self.dx.saturating_add(delta_x);
        self.dy = self.dy.saturating_add(delta_y);
        let (abs_x, abs_y) = (self.dx.saturating_abs(), self.dy.saturating_abs());
        let dominant = abs_x.max(abs_y);
        if dominant >= FREEHAND_FN_DEADZONE_PX {
            self.cursor_suppressed = true;
        }
        if dominant < FREEHAND_FN_COMMIT_PX {
            return FreehandFnStep {
                suppress_cursor: self.cursor_suppressed,
                committed: None,
            };
        }
        let cross = abs_x.min(abs_y);
        let cross_limit = FREEHAND_FN_DEADZONE_PX.max(dominant.saturating_mul(45) / 100);
        if cross > cross_limit {
            return FreehandFnStep {
                suppress_cursor: self.cursor_suppressed,
                committed: None,
            };
        }
        let dir = if abs_x >= abs_y {
            if self.dx > 0 {
                GestureDirection::Right
            } else {
                GestureDirection::Left
            }
        } else if self.dy > 0 {
            GestureDirection::Down
        } else {
            GestureDirection::Up
        };
        self.dx = 0;
        self.dy = 0;
        if self.committed_dir == Some(dir) {
            return FreehandFnStep {
                suppress_cursor: true,
                committed: None,
            };
        }
        self.committed_dir = Some(dir);
        if let Some(step) = step_for(dir).filter(|&s| s > 0) {
            self.scrub_axis_horizontal =
                Some(matches!(dir, GestureDirection::Left | GestureDirection::Right));
            let excess = dominant.saturating_sub(FREEHAND_FN_COMMIT_PX).max(0);
            let extra = u32::try_from(excess / step).unwrap_or(19);
            let rem = excess % step;
            self.scrub_residual = match dir {
                GestureDirection::Right | GestureDirection::Down => rem,
                GestureDirection::Left | GestureDirection::Up => -rem,
                GestureDirection::Click => 0,
            };
            return FreehandFnStep {
                suppress_cursor: true,
                committed: Some((dir, (1 + extra).min(20))),
            };
        }
        FreehandFnStep {
            suppress_cursor: true,
            committed: Some((dir, 1)),
        }
    }

    fn feed_continuous_scrub(
        &mut self,
        horizontal: bool,
        delta_x: i32,
        delta_y: i32,
        step_for: &impl Fn(GestureDirection) -> Option<i32>,
    ) -> Option<FreehandFnStep> {
        let delta = if horizontal { delta_x } else { delta_y };
        let total = self.scrub_residual.saturating_add(delta);
        if total == 0 {
            self.scrub_residual = 0;
            return Some(FreehandFnStep {
                suppress_cursor: true,
                committed: None,
            });
        }
        let dir = match (horizontal, total > 0) {
            (true, true) => GestureDirection::Right,
            (true, false) => GestureDirection::Left,
            (false, true) => GestureDirection::Down,
            (false, false) => GestureDirection::Up,
        };
        if let Some(step) = step_for(dir).filter(|&s| s > 0) {
            let mag = total.saturating_abs();
            if mag < step {
                self.scrub_residual = total;
                return Some(FreehandFnStep {
                    suppress_cursor: true,
                    committed: None,
                });
            }
            let count = u32::try_from(mag / step).unwrap_or(20).min(20);
            let rem = mag % step;
            self.scrub_residual = if total > 0 { rem } else { -rem };
            return Some(FreehandFnStep {
                suppress_cursor: true,
                committed: (count > 0).then_some((dir, count)),
            });
        }
        self.scrub_axis_horizontal = None;
        self.scrub_residual = 0;
        None
    }
}

thread_local! {
    /// The OS-hook button presses of one hook-callback thread: the single
    /// macOS tap thread, or - on Linux - one thread per device, so two mice
    /// never share a hold (a press on one can't hijack the other's swipe).
    /// Thread-local rather than a shared `Mutex` keeps the hot path lock-free and
    /// free of cross-thread contention on the freeze-sensitive callback.
    static PRESSES: RefCell<ButtonPresses> = RefCell::new(ButtonPresses::default());
    /// Buttonless `DuoLink` `Fn` free-hand motion tracker for this hook thread.
    static FREEHAND_FN: RefCell<FreehandFnTracker> = RefCell::new(FreehandFnTracker::default());
    /// Function keys whose held action owns an accepted lifecycle. Repeated
    /// key-down events are auto-repeat, not replacement presses; their first
    /// matching key-up ends the lifecycle. A button's repeated press is the
    /// opposite, a lost release, which is why keys stay out of `PRESSES`.
    static HELD_KEYS: RefCell<HashSet<u16>> = RefCell::new(HashSet::new());
    /// Fractional wheel-tick accumulator for un-diverted / legacy OS-hook
    /// `Fn` / `MX-Shift` + `MainWheelUp` / `MainWheelDown` bindings.
    static SHIFT_HOOK_WHEEL_RESIDUAL: RefCell<f64> = const { RefCell::new(0.0) };
}

fn disarm_freehand_on_hook_thread() {
    super::global_shift().disarm_freehand();
    super::continuous_2d_bridge().end_freehand_fn();
    let was_active = FREEHAND_FN.with_borrow_mut(FreehandFnTracker::take_active_or_suppressing);
    if was_active
        && !PRESSES.with_borrow(ButtonPresses::has_gesture_hold)
        && !super::interactive_dpi_bridge().is_active()
        && !super::continuous_2d_bridge().is_active()
        && !super::diverted_hook_gesture_bridge().is_active()
    {
        openlogi_hook::set_gesture_cursor_locked(false);
        openlogi_hook::set_gesture_hold_active(false);
    }
}

/// Whether a button event's physical source may be remapped/suppressed.
///
/// macOS fails closed because its hook is global: only a known Logitech,
/// non-trackpad source may be suppressed. Bluetooth-direct Back/Forward
/// gestures are captured through their device-specific HID++ session instead
/// of weakening this policy. Linux and Windows keep an unavailable source
/// eligible. Windows never names one, so a press there reads the selected
/// device's bindings whichever mouse sent it, unless
/// [`DivertedPress::OtherDevice`] rules that device out.
fn button_source_may_remap(device: Option<&EventDevice>) -> bool {
    match device {
        Some(d) => source_is_remappable(Some(d)),
        // Linux/Windows restrict which devices the hook attaches to upstream.
        // macOS uses one global tap, so an unattributed event must fail closed.
        None => !cfg!(target_os = "macos"),
    }
}

/// Whether a wheel event may be replaced by host-side smooth output.
///
/// Native trackpad/pixel gestures always stay untouched. macOS additionally
/// requires a known Logitech sender; Linux and Windows perform device
/// selection before this callback and therefore admit their unattributed
/// wheel events through the same policy as button remapping.
fn scroll_source_may_intercept(from_trackpad: bool, device: Option<&EventDevice>) -> bool {
    !from_trackpad && button_source_may_remap(device)
}

/// Off-thread worker for bound actions so the tap callback never injects input
/// or writes a log line. The control is carried only for that log line.
type QueuedAction = (Action, ActionDispatchTarget, PressControl);

fn spawn_action_worker(dispatcher: ActionDispatcher) -> mpsc::SyncSender<QueuedAction> {
    let (tx, rx) = mpsc::sync_channel::<QueuedAction>(64);
    let _ = thread::Builder::new()
        .name("openlogi-action".into())
        .spawn(move || {
            while let Ok((action, target, control)) = rx.recv() {
                log_bound_action(&control, &action);
                dispatcher.executor.dispatch_to(&action, None, target);
            }
        });
    tx
}

/// Queue a bound action without blocking the tap callback. Returns `false` if
/// the queue is full (caller should fail open and pass the physical event).
fn try_queue_action(
    tx: &mpsc::SyncSender<QueuedAction>,
    action: Action,
    target: ActionDispatchTarget,
    control: PressControl,
) -> bool {
    if tx.try_send((action, target, control)).is_err() {
        warn!("action queue full - dropping bound action to keep the input hook live");
        false
    } else {
        true
    }
}

/// Remap path for Middle/Back/Forward (plus host-side L/R button swap when
/// `HookMaps::swap_left_right` is active). Must stay lock-light and non-blocking.
fn handle_button(
    id: ButtonId,
    pressed: bool,
    device: Option<&EventDevice>,
    invalidated_sources: &[EventDevice],
    hooks: &SharedHookMaps,
    dispatcher: &ActionDispatcher,
    capture_safari_pid: impl FnOnce() -> Option<i32>,
) -> EventDisposition {
    if pressed {
        // Zero-conflict priority invariant: pressing ANY physical mouse button
        // immediately cancels and disarms buttonless Fn free-hand tracking for
        // the remainder of the current Fn hold.
        disarm_freehand_on_hook_thread();
    }
    let is_primary = matches!(id, ButtonId::LeftClick | ButtonId::RightClick);
    if !id.is_os_hook_button() && !is_primary {
        return EventDisposition::PassThrough;
    }
    // An attributed press can lose its attribution mid-press (its holder became
    // unreadable, was unplugged, or its release was ambiguous). The release that
    // would end that press never arrives as that device's, so cancel only that
    // device's hold or binding.
    for source in invalidated_sources {
        let (phase, has_hold) = PRESSES.with_borrow_mut(|presses| {
            let phase = presses.take_source(id, source);
            (phase, presses.has_gesture_hold())
        });
        openlogi_hook::set_os_button_gesture_hold(has_hold);
        if !has_hold && !super::interactive_dpi_bridge().is_active() {
            openlogi_hook::set_gesture_hold_active(false);
        }
        match phase {
            Some(PressPhase::HeldAsGesture { hold }) => {
                dispatcher.cancel_stale_hook_press(&hold.press);
            }
            Some(PressPhase::Suppressed { press }) => {
                dispatcher.cancel_stale_hook_press(&press);
            }
            _ => {}
        }
    }
    if !button_source_may_remap(device) {
        return EventDisposition::PassThrough;
    }
    if !pressed {
        // Drop the PRESSES borrow before any queueing (re-entrancy freeze hazard).
        let (released, has_hold) = PRESSES.with_borrow_mut(|presses| {
            let released = presses.release_at(id, device);
            (released, presses.has_gesture_hold())
        });
        openlogi_hook::set_os_button_gesture_hold(has_hold);
        if !has_hold && !super::interactive_dpi_bridge().is_active() {
            openlogi_hook::set_gesture_hold_active(false);
        }
        return end_press(id, device, released, hooks, dispatcher);
    }
    if is_primary {
        return handle_primary_button_swap(id, device, hooks, dispatcher, capture_safari_pid);
    }
    // `try_read` only: a blocking read on the tap thread freezes every pointer
    // event while a config rebuild holds the write lock. Fail open if unavailable.
    let (binding, is_gesture, started_shifted, pointer, diverted) =
        hooks
            .try_read()
            .map_or((None, false, false, None, None), |maps| {
                let (binding, is_gesture, started_shifted) = maps.press_binding(id);
                (
                    binding,
                    is_gesture,
                    started_shifted,
                    maps.pointer_press(id),
                    maps.diverted_press(id, device),
                )
            });
    let phase = match diverted {
        Some(diverted) => PressPhase::Diverted(diverted),
        None => start_press(
            id,
            device,
            binding,
            is_gesture,
            started_shifted,
            ActionDispatchTarget::for_pointer(pointer, capture_safari_pid),
            dispatcher,
        ),
    };
    let disposition = phase.disposition();
    // A lifecycle the runtime accepted for this press replaces a lost one on
    // the same button from the same device. Any other press must end a
    // displaced hold's lifecycle itself, or a shortcut it holds stays down.
    let restarted = matches!(
        phase,
        PressPhase::HeldAsGesture { .. } | PressPhase::Suppressed { .. }
    );
    let entered_gesture_hold = matches!(phase, PressPhase::HeldAsGesture { .. });
    let (displaced, has_hold) = PRESSES.with_borrow_mut(|presses| {
        let displaced = presses.press_at(id, device, phase);
        (displaced, presses.has_gesture_hold())
    });
    openlogi_hook::set_os_button_gesture_hold(has_hold);
    if entered_gesture_hold {
        openlogi_hook::set_gesture_hold_active(true);
    } else if !has_hold && !super::interactive_dpi_bridge().is_active() {
        openlogi_hook::set_gesture_hold_active(false);
    }
    if !restarted && let Some(PressPhase::HeldAsGesture { hold }) = displaced {
        dispatcher.cancel_stale_hook_press(&hold.press);
    }
    disposition
}

/// Host-side primary left/right click swap when `HookMaps::swap_left_right` is enabled.
fn handle_primary_button_swap(
    id: ButtonId,
    device: Option<&EventDevice>,
    hooks: &SharedHookMaps,
    dispatcher: &ActionDispatcher,
    capture_safari_pid: impl FnOnce() -> Option<i32>,
) -> EventDisposition {
    let swap_pointer = hooks
        .try_read()
        .ok()
        .filter(|maps| maps.swap_left_right)
        .map(|maps| maps.pointer.as_ref().map(PointerSelection::unscoped_press));
    let Some(pointer) = swap_pointer else {
        return EventDisposition::PassThrough;
    };
    let swapped = if id == ButtonId::LeftClick {
        Action::RightClick
    } else {
        Action::LeftClick
    };
    let phase = start_press(
        id,
        device,
        Some(Binding::Single(swapped)),
        false,
        false,
        ActionDispatchTarget::for_pointer(pointer, capture_safari_pid),
        dispatcher,
    );
    let disposition = phase.disposition();
    PRESSES.with_borrow_mut(|presses| {
        let _ = presses.press_at(id, device, phase);
    });
    disposition
}

/// Offer a press the hook may remap to the runtime, returning the phase it
/// enters.
fn start_press(
    id: ButtonId,
    device: Option<&EventDevice>,
    binding: Option<Binding>,
    is_gesture: bool,
    started_shifted: bool,
    target: ActionDispatchTarget,
    dispatcher: &ActionDispatcher,
) -> PressPhase {
    if is_gesture {
        // A refused admission - a second gesture button, or the same button
        // from another device, pressed mid-hold - falls through to the
        // single-action path: the first hold wins and this press still means
        // its plain click.
        let now = Instant::now();
        match PRESSES.with_borrow_mut(|presses| presses.admit_from(id, device, now)) {
            HoldAdmission::Refuse => {}
            admission => {
                if let HoldAdmission::Replace(stale) = &admission {
                    dispatcher.cancel_stale_hook_press(stale);
                }
                return dispatcher
                    .try_hook_button_down(device, id, None, target)
                    .map_or(PressPhase::Passthrough, |press| PressPhase::HeldAsGesture {
                        hold: GestureHold::with_shift(press, now, started_shifted),
                    });
            }
        }
    }
    let accepted = binding.and_then(|binding| {
        (!binding_is_native_click(id, &binding))
            .then(|| dispatcher.try_hook_button_down(device, id, Some(&binding), target))
            .flatten()
    });
    if let Some(press) = accepted {
        PressPhase::Suppressed { press }
    } else {
        PressPhase::Passthrough
    }
}

/// Finish the release of `id`, whose press was `released`: give it that
/// press's disposition and end the lifecycle the runtime accepted for it.
fn end_press(
    id: ButtonId,
    device: Option<&EventDevice>,
    released: Option<PressPhase>,
    hooks: &SharedHookMaps,
    dispatcher: &ActionDispatcher,
) -> EventDisposition {
    let Some(phase) = released else {
        return EventDisposition::PassThrough;
    };
    let disposition = phase.disposition();
    match phase {
        PressPhase::HeldAsGesture { hold } => {
            let (press, was_click, started_shifted) = hold.end_with_shift();
            if was_click {
                let action = hooks.try_read().ok().map(|m| {
                    let gesture_map = if started_shifted {
                        &m.shift_gestures
                    } else {
                        &m.gestures
                    };
                    resolve_gesture_click(gesture_map, id)
                });
                if let Some(action) = action {
                    dispatcher.try_dispatch_while_pressed(&press, &action);
                }
            }
            dispatcher.try_hook_button_up(device, id);
        }
        PressPhase::Suppressed { .. } => {
            dispatcher.try_hook_button_up(device, id);
        }
        PressPhase::Diverted(_) | PressPhase::Passthrough => {}
    }
    disposition
}

/// Whether the hook should let the press through natively. A long press
/// always needs the runtime to time it. A wheel-hold binding reaching the hook
/// was not armed over HID++ (no raw-wheel diversion), so it degrades to its
/// click, which stays native when that is the button's own action.
fn binding_is_native_click(id: ButtonId, binding: &Binding) -> bool {
    !matches!(binding, Binding::LongPress(_)) && is_native_click(id, &binding.click_action())
}

/// Suppress only input accepted by an off-thread runtime. Rejected input must
/// fail open so the hook never swallows an edge it could not dispatch.
fn queued_event_disposition(queued: bool) -> EventDisposition {
    if queued {
        EventDisposition::Suppress
    } else {
        EventDisposition::PassThrough
    }
}

/// Feed an in-progress gesture hold, interactive DPI scrub, or buttonless
/// `DuoLink` `Fn` free-hand swipe; suppress cursor drift when locked.
#[cfg(test)]
fn handle_moved(
    delta_x: i32,
    delta_y: i32,
    hooks: &SharedHookMaps,
    dispatcher: &ActionDispatcher,
) -> EventDisposition {
    handle_moved_with_queue(delta_x, delta_y, hooks, dispatcher, None)
}

fn try_handle_freehand_fn_move(
    delta_x: i32,
    delta_y: i32,
    hooks: &SharedHookMaps,
    dispatcher: &ActionDispatcher,
    action_tx: Option<&mpsc::SyncSender<QueuedAction>>,
) -> Option<EventDisposition> {
    let shift = super::global_shift();
    if let Some(epoch) = shift.active_epoch().filter(|_| !shift.is_freehand_disarmed()) {
        if let Some(action_2d) = hooks.try_read().ok().and_then(|maps| {
            maps.fn_freehand_gestures
                .values()
                .find(|a| a.is_continuous_2d_hold())
                .cloned()
        }) && let Some(suppress) = super::continuous_2d_bridge().on_freehand_fn_motion(
            epoch,
            &action_2d,
            delta_x,
            delta_y,
        ) {
            return Some(if suppress {
                EventDisposition::Suppress
            } else {
                EventDisposition::PassThrough
            });
        }
        let freehand_step = hooks.try_read().ok().and_then(|maps| {
            let has_bound = maps
                .fn_freehand_gestures
                .values()
                .any(|action| *action != Action::None);
            if !has_bound {
                return None;
            }
            openlogi_hook::set_gesture_hold_active(true);
            let step = FREEHAND_FN.with_borrow_mut(|tracker| {
                tracker.arm_hook_hold();
                tracker.feed(epoch, delta_x, delta_y, Instant::now(), |dir| {
                    maps.fn_freehand_gestures
                        .get(&dir)
                        .and_then(Action::continuous_gesture_step)
                })
            });
            let action = step.committed.and_then(|(dir, count)| {
                maps.fn_freehand_gestures
                    .get(&dir)
                    .filter(|a| **a != Action::None)
                    .cloned()
                    .map(|act| (dir, count, act, maps.selected_device.clone()))
            });
            Some((step.suppress_cursor, action))
        });
        if let Some((suppress_cursor, maybe_action)) = freehand_step {
            if suppress_cursor {
                openlogi_hook::set_gesture_cursor_locked(true);
            }
            if let Some((dir, count, action, selected_device)) = maybe_action {
                debug!(?dir, count, action = %action.label(), "DuoLink Fn free-hand swipe committed");
                for _ in 0..count {
                    if let Some(tx) = action_tx {
                        let _ = try_queue_action(
                            tx,
                            action.clone(),
                            ActionDispatchTarget::Keyboard,
                            PressControl::Button(ButtonId::GestureButton),
                        );
                    } else {
                        dispatcher.dispatch(&action, selected_device.as_deref());
                    }
                }
            }
            return Some(if suppress_cursor {
                EventDisposition::Suppress
            } else {
                EventDisposition::PassThrough
            });
        }
    }
    super::continuous_2d_bridge().end_freehand_fn();
    let was_active = FREEHAND_FN.with_borrow_mut(FreehandFnTracker::take_active_or_suppressing);
    if was_active
        && !PRESSES.with_borrow(ButtonPresses::has_gesture_hold)
        && !super::interactive_dpi_bridge().is_active()
        && !super::continuous_2d_bridge().is_active()
        && !super::diverted_hook_gesture_bridge().is_active()
    {
        openlogi_hook::set_gesture_cursor_locked(false);
        openlogi_hook::set_gesture_hold_active(false);
    }
    None
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "wheel ticks are clamped to [-32.0, 32.0] before integer truncation"
)]
fn accumulate_shifted_hook_wheel_ticks(residual: &mut f64, delta_y: f64) -> i32 {
    if !delta_y.is_finite() || delta_y == 0.0 {
        return 0;
    }
    if (*residual > 0.0 && delta_y < 0.0) || (*residual < 0.0 && delta_y > 0.0) {
        *residual = 0.0;
    }
    let total = (*residual + delta_y).clamp(-32.0, 32.0);
    let ticks = total.trunc() as i32;
    *residual = total - f64::from(ticks);
    ticks
}

fn try_handle_shifted_hook_wheel(
    delta: openlogi_core::scroll::ScrollDelta,
    from_trackpad: bool,
    device: Option<&EventDevice>,
    hooks: &SharedHookMaps,
    dispatcher: &ActionDispatcher,
    action_tx: Option<&mpsc::SyncSender<QueuedAction>>,
) -> Option<EventDisposition> {
    if !scroll_source_may_intercept(from_trackpad, device) || delta.y() == 0.0 {
        return None;
    }
    let resolved = hooks.try_read().ok().and_then(|maps| {
        if !maps.is_shifted() {
            return None;
        }
        let button = if delta.y() > 0.0 {
            ButtonId::MainWheelUp
        } else {
            ButtonId::MainWheelDown
        };
        let action = maps.shift_bindings.get(&button)?.click_action();
        (action != Action::None).then(|| (button, action, maps.selected_device.clone()))
    });
    let Some((button, action, selected_device)) = resolved else {
        SHIFT_HOOK_WHEEL_RESIDUAL.with_borrow_mut(|r| *r = 0.0);
        return None;
    };
    let ticks = SHIFT_HOOK_WHEEL_RESIDUAL
        .with_borrow_mut(|r| accumulate_shifted_hook_wheel_ticks(r, delta.y()));
    for _ in 0..ticks.unsigned_abs() {
        if let Some(tx) = action_tx {
            let _ = try_queue_action(
                tx,
                action.clone(),
                ActionDispatchTarget::Keyboard,
                PressControl::Button(button),
            );
        } else {
            dispatcher.dispatch(&action, selected_device.as_deref());
        }
    }
    Some(EventDisposition::Suppress)
}

fn handle_moved_with_queue(
    delta_x: i32,
    delta_y: i32,
    hooks: &SharedHookMaps,
    dispatcher: &ActionDispatcher,
    action_tx: Option<&mpsc::SyncSender<QueuedAction>>,
) -> EventDisposition {
    if super::interactive_dpi_bridge().on_motion(delta_x) {
        return EventDisposition::Suppress;
    }
    if let Some(suppress) = super::continuous_2d_bridge().on_motion(delta_x, delta_y, false) {
        return if suppress {
            EventDisposition::Suppress
        } else {
            EventDisposition::PassThrough
        };
    }
    if super::diverted_hook_gesture_bridge().is_active() {
        let (suppress, committed) =
            super::diverted_hook_gesture_bridge().on_hook_motion(delta_x, delta_y);
        if let Some((press, action, count)) = committed {
            for _ in 0..count {
                dispatcher.try_dispatch_while_pressed(&press, &action);
            }
        }
        if suppress {
            return EventDisposition::Suppress;
        }
    }

    if !PRESSES.with_borrow(ButtonPresses::has_gesture_hold)
        && let Some(disposition) =
            try_handle_freehand_fn_move(delta_x, delta_y, hooks, dispatcher, action_tx)
    {
        return disposition;
    }

    let held_2d = {
        let maps = hooks.try_read().ok();
        PRESSES.with_borrow(|presses| {
            presses.phases.iter().find_map(|(&(button, _), phase)| {
                let PressPhase::HeldAsGesture { hold } = phase else {
                    return None;
                };
                let map = maps.as_ref().and_then(|m| {
                    if hold.started_shifted {
                        m.shift_gestures.get(&button)
                    } else {
                        m.gestures.get(&button)
                    }
                })?;
                let action_2d = map.values().find(|a| a.is_continuous_2d_hold())?.clone();
                Some((hold.press.clone(), action_2d))
            })
        })
    };
    if let Some((press, action_2d)) = held_2d {
        let _ = super::continuous_2d_bridge().begin_press(press, &action_2d);
        if let Some(suppress) = super::continuous_2d_bridge().on_motion(delta_x, delta_y, false) {
            return if suppress {
                EventDisposition::Suppress
            } else {
                EventDisposition::PassThrough
            };
        }
    }

    let commit = {
        let maps = hooks.try_read().ok();
        PRESSES.with_borrow_mut(|presses| {
            presses
                .accumulate_with(delta_x, delta_y, |button, dir, started_shifted| {
                    maps.as_ref()
                        .and_then(|m| {
                            if started_shifted {
                                m.shift_gestures.get(&button)
                            } else {
                                m.gestures.get(&button)
                            }
                        })
                        .and_then(|dirs| dirs.get(&dir))
                        .and_then(Action::continuous_gesture_step)
                })
                .map(|(press, button, dir, count, started_shifted)| {
                    let action = maps.as_ref().map(|m| {
                        let gesture_map = if started_shifted {
                            &m.shift_gestures
                        } else {
                            &m.gestures
                        };
                        gesture_map
                            .get(&button)
                            .and_then(|dirs| dirs.get(&dir).cloned())
                            .unwrap_or_else(|| resolve_gesture_click(gesture_map, button))
                    });
                    (press, button, dir, count, action)
                })
        })
    };
    if let Some((press, button, dir, count, Some(action))) = commit {
        openlogi_hook::set_gesture_cursor_locked(true);
        debug!(button = %button, ?dir, count, "gesture swipe committed");
        for _ in 0..count {
            dispatcher.try_dispatch_while_pressed(&press, &action);
        }
    }
    EventDisposition::PassThrough
}

/// Remap one function-key edge without blocking the hook callback.
fn handle_key(
    event: KeyEvent,
    bindings: &SharedKeyboardBindings,
    action_tx: &mpsc::SyncSender<QueuedAction>,
    dispatcher: &ActionDispatcher,
    capture_target: impl FnOnce() -> ActionDispatchTarget,
) -> EventDisposition {
    let KeyEvent {
        keycode,
        pressed,
        modifiers,
    } = event;
    if !pressed {
        return HELD_KEYS.with_borrow_mut(|keys| {
            if keys.remove(&keycode) {
                queued_event_disposition(dispatcher.try_hook_key_up(keycode))
            } else {
                EventDisposition::PassThrough
            }
        });
    }
    if HELD_KEYS.with_borrow(|keys| keys.contains(&keycode)) {
        return EventDisposition::Suppress;
    }
    let trigger = KeyTrigger { keycode, modifiers };
    let Some(action) = bindings
        .try_read()
        .ok()
        .and_then(|map| map.get(&trigger).cloned())
    else {
        return EventDisposition::PassThrough;
    };
    // The hook cannot say which keyboard sent the key, and the selected
    // device is not a stand-in for it.
    if action.needs_firing_device() {
        info!(keycode, action = %action.label(), "key bound to a device-scoped action - passing through");
        return EventDisposition::PassThrough;
    }

    let action_target = capture_target();
    let queued = if action.is_held() {
        let queued = dispatcher.try_hook_key_down(keycode, &action, action_target);
        if queued {
            HELD_KEYS.with_borrow_mut(|keys| {
                keys.insert(keycode);
            });
        }
        queued
    } else {
        try_queue_action(action_tx, action, action_target, PressControl::Key(keycode))
    };
    queued_event_disposition(queued)
}

/// Attempt to start the OS hook. Returns `None` if Accessibility is not
/// granted or on an unsupported platform - the app continues without crashing.
pub fn start(
    hooks: SharedHookMaps,
    keyboard_bindings: SharedKeyboardBindings,
    dispatcher: ActionDispatcher,
    scroll: ScrollInputHandle,
    monitor: SharedEventMonitor,
    flow: FlowInput,
) -> Option<Hook> {
    if !Hook::has_accessibility() {
        warn!(
            "Accessibility not granted - events will not be captured. \
             Open System Settings -> Privacy & Security -> Accessibility."
        );
        return None;
    }

    // Actions never run on the tap callback thread (HID CGEventTap freeze hazard).
    let action_tx = spawn_action_worker(dispatcher.clone());
    let move_action_tx = action_tx.clone();

    // The per-hold pointer accumulator lives in the thread-local `PRESSES`;
    // the callback must never block - see the freeze-hazard note in `macos.rs`.
    let result = Hook::start(move |event| match event {
        HookEvent::Mouse(event) => {
            monitor.record(&event);
            match event {
                MouseEvent::Button {
                    id,
                    pressed,
                    device,
                    invalidated_sources,
                } => handle_button(
                    id,
                    pressed,
                    device.as_ref(),
                    &invalidated_sources,
                    &hooks,
                    &dispatcher,
                    openlogi_hook::frontmost_safari_pid,
                ),
                MouseEvent::Moved { delta_x, delta_y } => {
                    flow.moved();
                    handle_moved_with_queue(
                        delta_x,
                        delta_y,
                        &hooks,
                        &dispatcher,
                        Some(&move_action_tx),
                    )
                }
                MouseEvent::CaptureInterrupted => {
                    PRESSES.with_borrow_mut(ButtonPresses::interrupt);
                    FREEHAND_FN.with_borrow_mut(FreehandFnTracker::reset);
                    SHIFT_HOOK_WHEEL_RESIDUAL.with_borrow_mut(|r| *r = 0.0);
                    openlogi_hook::set_os_button_gesture_hold(false);
                    super::interactive_dpi_bridge().cancel();
                    super::continuous_2d_bridge().cancel_all();
                    super::diverted_hook_gesture_bridge().cancel_all();
                    openlogi_hook::set_gesture_hold_active(false);
                    HELD_KEYS.with_borrow_mut(HashSet::clear);
                    dispatcher.cancel_hook_thread_buttons();
                    scroll.cancel_hooks();
                    EventDisposition::PassThrough
                }
                MouseEvent::Scroll {
                    delta,
                    from_trackpad,
                    device,
                } => {
                    disarm_freehand_on_hook_thread();
                    if let Some(disposition) = try_handle_shifted_hook_wheel(
                        delta,
                        from_trackpad,
                        device.as_ref(),
                        &hooks,
                        &dispatcher,
                        Some(&action_tx),
                    ) {
                        return disposition;
                    }
                    // No thumb-wheel binding is resolved here. A rebound thumb
                    // wheel is diverted over `0x2150`, so its HID++ capture
                    // session dispatches it and the wheel sends no native
                    // ticks. A native horizontal tick therefore comes from
                    // another source, such as a touchpad pan or RDP input
                    // (#2242, #1708), which the hook cannot attribute.
                    if scroll_source_may_intercept(from_trackpad, device.as_ref()) {
                        return queued_event_disposition(scroll.try_hook_scroll(delta));
                    }
                    EventDisposition::PassThrough
                }
            }
        }
        // Function-key remapper: ordinary actions remain one-shot, while a
        // held chord or held modifiers enter the same down/up/cancel
        // lifecycle as a mouse button. The active set pairs key-up even if
        // modifier state or config changes while the key is down.
        HookEvent::Key(event) => handle_key(
            event,
            &keyboard_bindings,
            &action_tx,
            &dispatcher,
            ActionDispatchTarget::capture,
        ),
    });

    match result {
        Ok(hook) => {
            info!("OS input hook installed");
            Some(hook)
        }
        Err(e) => {
            warn!(error = %e, "could not install OS input hook - events will not be captured");
            None
        }
    }
}

/// The action a gesture button's plain (no-swipe) click should fire: its
/// explicit [`GestureDirection::Click`] entry - honoring an explicit
/// [`Action::None`] ("Do Nothing") - or the button's [`default_binding`] when
/// the gesture map has no `Click` key (a sparse / hand-edited map, or the button
/// left the gesture set mid-hold). The fallback guarantees a gesture button's
/// suppressed press is never swallowed into nothing.
fn resolve_gesture_click(
    gestures: &BTreeMap<ButtonId, BTreeMap<GestureDirection, Action>>,
    id: ButtonId,
) -> Action {
    gestures
        .get(&id)
        .and_then(|m| m.get(&GestureDirection::Click).cloned())
        .unwrap_or_else(|| default_binding(id))
}

/// Whether `action` is just `id`'s own native event - i.e. the button is mapped
/// to the very click (or extra-button press) it already produces. In that case
/// the hook should pass the event through to the OS rather than suppress and
/// re-synthesise it. For Back/Forward this keeps the genuine hardware button
/// 4/5 intact instead of round-tripping it through synthesis.
fn is_native_click(id: ButtonId, action: &Action) -> bool {
    matches!(
        (id, action),
        (ButtonId::LeftClick, Action::LeftClick)
            | (ButtonId::RightClick, Action::RightClick)
            | (ButtonId::MiddleClick, Action::MiddleClick)
            | (ButtonId::Back, Action::MouseBack)
            | (ButtonId::Forward, Action::MouseForward)
    )
}

#[cfg(test)]
mod tests;
