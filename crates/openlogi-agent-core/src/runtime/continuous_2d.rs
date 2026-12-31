//! Continuous 2D hold coordinator (`Pan2D`, `PanTouch`, `PanSpaceDrag`, `ZoomRotate2D`),
//! OS-hook motion correlation for diverted HID++ gesture controls lacking hardware `RawXy`
//! (`0x005b` / `0x005d` tilt wheel), and volatile `0x1a01` presenter air-mouse hold tracking.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};

use openlogi_core::binding::{
    Action, ButtonId, GestureDirection, SwipeAccumulator, default_binding,
};
use openlogi_inject::{SpaceDragSession, TouchPanSession};
use tokio::sync::watch;

use super::button::{HidppSessionId, PressToken};

/// Vertical pointer travel (in pixels) per zoom step during [`Action::ZoomRotate2D`].
pub const ZOOM_2D_STEP_PX: i32 = 22;

/// Horizontal pointer travel (in pixels) per rotation step during [`Action::ZoomRotate2D`].
pub const ROTATE_2D_STEP_PX: i32 = 24;

#[derive(Debug)]
enum Active2dMode {
    Pan2D,
    PanTouch(TouchPanSession),
    PanSpaceDrag(SpaceDragSession),
    ZoomRotate {
        zoom_residual: i32,
        rotate_residual: i32,
    },
}

impl Active2dMode {
    fn from_action(action: &Action) -> Option<Self> {
        match action {
            Action::Pan2D => Some(Self::Pan2D),
            Action::PanTouch => Some(Self::PanTouch(TouchPanSession::new())),
            Action::PanSpaceDrag => Some(Self::PanSpaceDrag(SpaceDragSession::new())),
            Action::ZoomRotate2D => Some(Self::ZoomRotate {
                zoom_residual: 0,
                rotate_residual: 0,
            }),
            _ => None,
        }
    }

    /// Feed `(dx, dy)` and return whether OS cursor travel must stay locked (`true`)
    /// or unlocked (`false`, for engaged `PanSpaceDrag` Hand-tool dragging).
    fn update(&mut self, dx: i32, dy: i32, from_raw_xy: bool) -> bool {
        match self {
            Self::Pan2D => {
                openlogi_inject::post_pan_2d(dx, dy);
                true
            }
            Self::PanTouch(session) => {
                session.update(dx, dy);
                true
            }
            Self::PanSpaceDrag(session) => {
                let engaged = session.update(dx, dy);
                if engaged {
                    openlogi_hook::set_gesture_cursor_locked(false);
                    if from_raw_xy && (dx != 0 || dy != 0) {
                        openlogi_inject::move_cursor_relative(dx, dy);
                    }
                    false
                } else {
                    true
                }
            }
            Self::ZoomRotate {
                zoom_residual,
                rotate_residual,
            } => {
                step_zoom_rotate(zoom_residual, rotate_residual, dx, dy);
                true
            }
        }
    }

    fn finish(&mut self) {
        match self {
            Self::PanTouch(session) => session.finish(),
            Self::PanSpaceDrag(session) => session.finish(),
            Self::Pan2D | Self::ZoomRotate { .. } => {}
        }
    }
}

fn step_zoom_rotate(zoom_residual: &mut i32, rotate_residual: &mut i32, dx: i32, dy: i32) {
    if (*zoom_residual > 0 && dy < 0) || (*zoom_residual < 0 && dy > 0) {
        *zoom_residual = 0;
    }
    if (*rotate_residual > 0 && dx < 0) || (*rotate_residual < 0 && dx > 0) {
        *rotate_residual = 0;
    }
    *zoom_residual = zoom_residual.saturating_add(dy);
    *rotate_residual = rotate_residual.saturating_add(dx);

    let zoom_steps = *zoom_residual / ZOOM_2D_STEP_PX;
    *zoom_residual %= ZOOM_2D_STEP_PX;
    if zoom_steps != 0 {
        let zoom_action = if zoom_steps < 0 {
            Action::ZoomIn
        } else {
            Action::ZoomOut
        };
        for _ in 0..zoom_steps.unsigned_abs().min(8) {
            openlogi_inject::execute(&zoom_action);
        }
    }

    let rotate_steps = *rotate_residual / ROTATE_2D_STEP_PX;
    *rotate_residual %= ROTATE_2D_STEP_PX;
    if rotate_steps != 0 {
        let clockwise = rotate_steps > 0;
        for _ in 0..rotate_steps.unsigned_abs().min(8) {
            openlogi_inject::post_rotate_step(clockwise);
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Owner2d {
    Press(PressToken),
    FreehandFn(u64),
}

struct Active2dEntry {
    owner: Owner2d,
    action: Action,
    mode: Active2dMode,
}

/// Process-wide bridge routing relative `(dx, dy)` motion from HID++ `RawXy`,
/// the OS mouse hook, or `DuoLink` free-hand `Fn` into an active 2D hold session.
#[derive(Default)]
pub struct Continuous2dBridge {
    active: AtomicBool,
    state: Mutex<Option<Active2dEntry>>,
}

static CONTINUOUS_2D_BRIDGE: OnceLock<Continuous2dBridge> = OnceLock::new();

/// Shared process-wide [`Continuous2dBridge`].
#[must_use]
pub fn continuous_2d_bridge() -> &'static Continuous2dBridge {
    CONTINUOUS_2D_BRIDGE.get_or_init(Continuous2dBridge::default)
}

impl Continuous2dBridge {
    /// Whether a continuous 2D hold session is currently active.
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }

    /// Begin a continuous 2D hold session owned by `token` when `action.is_continuous_2d_hold()`.
    pub(crate) fn begin_press(&self, token: PressToken, action: &Action) -> bool {
        let Some(mode) = Active2dMode::from_action(action) else {
            return false;
        };
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(mut prev) = guard.take() {
            prev.mode.finish();
        }
        *guard = Some(Active2dEntry {
            owner: Owner2d::Press(token),
            action: action.clone(),
            mode,
        });
        self.active.store(true, Ordering::Release);
        drop(guard);
        openlogi_hook::set_gesture_hold_active(true);
        openlogi_hook::set_gesture_cursor_locked(true);
        true
    }

    /// Drive a buttonless `DuoLink` free-hand `Fn` 2D motion sample for `epoch`,
    /// returning `true` when OS cursor travel must be suppressed.
    pub fn on_freehand_fn_motion(
        &self,
        epoch: u64,
        action: &Action,
        dx: i32,
        dy: i32,
    ) -> Option<bool> {
        if !action.is_continuous_2d_hold() {
            return None;
        }
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let needs_init = match guard.as_ref() {
            Some(entry) => entry.owner != Owner2d::FreehandFn(epoch) || entry.action != *action,
            None => true,
        };
        if needs_init {
            if let Some(mut prev) = guard.take() {
                prev.mode.finish();
            }
            let mode = Active2dMode::from_action(action)?;
            *guard = Some(Active2dEntry {
                owner: Owner2d::FreehandFn(epoch),
                action: action.clone(),
                mode,
            });
            self.active.store(true, Ordering::Release);
            openlogi_hook::set_gesture_hold_active(true);
            openlogi_hook::set_gesture_cursor_locked(true);
        }
        let lock_cursor = guard.as_mut()?.mode.update(dx, dy, false);
        openlogi_hook::set_gesture_cursor_locked(lock_cursor);
        Some(lock_cursor)
    }

    /// Feed relative `(dx, dy)` motion into an active 2D session, returning
    /// `Some(suppress_cursor)` when handled or `None` when idle.
    pub fn on_motion(&self, dx: i32, dy: i32, from_raw_xy: bool) -> Option<bool> {
        if !self.is_active() {
            return None;
        }
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let entry = guard.as_mut()?;
        let lock_cursor = entry.mode.update(dx, dy, from_raw_xy);
        openlogi_hook::set_gesture_cursor_locked(lock_cursor);
        Some(lock_cursor)
    }

    /// End the session owned by `token`, if it is still the active owner.
    pub(crate) fn end_press(&self, token: &PressToken) {
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let matches = guard
            .as_ref()
            .is_some_and(|e| e.owner == Owner2d::Press(token.clone()));
        if matches && let Some(mut prev) = guard.take() {
            self.active.store(false, Ordering::Release);
            prev.mode.finish();
            drop(guard);
            unlock_hook_if_idle();
        }
    }

    /// End any active buttonless `DuoLink` free-hand `Fn` 2D session.
    pub fn end_freehand_fn(&self) {
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let matches = guard
            .as_ref()
            .is_some_and(|e| matches!(e.owner, Owner2d::FreehandFn(_)));
        if matches && let Some(mut prev) = guard.take() {
            self.active.store(false, Ordering::Release);
            prev.mode.finish();
            drop(guard);
            unlock_hook_if_idle();
        }
    }

    /// Immediately tear down any active `TouchPanSession`, `SpaceDragSession`
    /// (strict `LIFO` release!), or `ZoomRotate2D` session on cancel or panic reset.
    pub fn cancel_all(&self) {
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        self.active.store(false, Ordering::Release);
        if let Some(mut prev) = guard.take() {
            prev.mode.finish();
        }
        drop(guard);
        unlock_hook_if_idle();
    }
}

struct DivertedHookGestureHold {
    session: HidppSessionId,
    button: ButtonId,
    press: PressToken,
    gesture_map: BTreeMap<GestureDirection, Action>,
    swipe: SwipeAccumulator,
    saw_hardware_raw_xy: bool,
    engaged_2d: bool,
}

/// Correlates OS-hook relative motion with a held HID++-diverted gesture button
/// whose hardware control lacks `0x1b04` `raw_xy` (such as `0x005b` / `0x005d`
/// tilt-wheel controls).
#[derive(Default)]
pub struct DivertedHookGestureBridge {
    active: AtomicBool,
    hold: Mutex<Option<DivertedHookGestureHold>>,
}

static DIVERTED_HOOK_GESTURE_BRIDGE: OnceLock<DivertedHookGestureBridge> = OnceLock::new();

/// Shared process-wide [`DivertedHookGestureBridge`].
#[must_use]
pub fn diverted_hook_gesture_bridge() -> &'static DivertedHookGestureBridge {
    DIVERTED_HOOK_GESTURE_BRIDGE.get_or_init(DivertedHookGestureBridge::default)
}

impl DivertedHookGestureBridge {
    /// Whether a diverted HID++ gesture button is awaiting OS-hook motion correlation.
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }

    /// Register a held diverted gesture press `(session, button, press, gesture_map)`.
    pub(crate) fn begin(
        &self,
        session: &HidppSessionId,
        button: ButtonId,
        press: PressToken,
        gesture_map: BTreeMap<GestureDirection, Action>,
    ) {
        let mut swipe = SwipeAccumulator::default();
        swipe.begin();
        // If any direction in the gesture map is a continuous 2D action, start it on motion.
        let mut guard = self.hold.lock().unwrap_or_else(PoisonError::into_inner);
        *guard = Some(DivertedHookGestureHold {
            session: session.clone(),
            button,
            press,
            gesture_map,
            swipe,
            saw_hardware_raw_xy: false,
            engaged_2d: false,
        });
        self.active.store(true, Ordering::Release);
        drop(guard);
        openlogi_hook::set_gesture_hold_active(true);
    }

    /// Mark that hardware `RawXy` arrived for `(session, button)`, handing
    /// swipe detection completely to firmware `RawXy` so OS-hook motion never
    /// double-accumulates.
    pub(crate) fn note_hardware_raw_xy(&self, session: &HidppSessionId, button: ButtonId) {
        let mut guard = self.hold.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(hold) = guard.as_mut()
            && hold.session == *session
            && hold.button == button
        {
            hold.saw_hardware_raw_xy = true;
        }
    }

    /// Feed OS-hook `(dx, dy)` while a non-`RawXy` diverted gesture control is held.
    ///
    /// Returns `(suppress_cursor, Option<(PressToken, Action, u32)>)`.
    pub(crate) fn on_hook_motion(
        &self,
        dx: i32,
        dy: i32,
    ) -> (bool, Option<(PressToken, Action, u32)>) {
        if !self.is_active() {
            return (false, None);
        }
        let mut guard = self.hold.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(hold) = guard.as_mut() else {
            return (false, None);
        };
        if hold.saw_hardware_raw_xy {
            return (false, None);
        }
        if let Some(action_2d) = hold
            .gesture_map
            .values()
            .find(|a| a.is_continuous_2d_hold())
            .cloned()
        {
            if hold.engaged_2d {
                drop(guard);
            } else {
                hold.engaged_2d = true;
                let token = hold.press.clone();
                drop(guard);
                continuous_2d_bridge().begin_press(token, &action_2d);
            }
            let suppress = continuous_2d_bridge()
                .on_motion(dx, dy, false)
                .unwrap_or(false);
            return (suppress, None);
        }

        let committed = hold.swipe.accumulate_proportional(dx, dy, |dir| {
            hold.gesture_map
                .get(&dir)
                .and_then(Action::continuous_gesture_step)
        });
        if let Some((dir, count)) = committed {
            openlogi_hook::set_gesture_cursor_locked(true);
            let action = hold
                .gesture_map
                .get(&dir)
                .cloned()
                .unwrap_or_else(|| resolve_click(&hold.gesture_map, hold.button));
            return (true, Some((hold.press.clone(), action, count)));
        }
        (false, None)
    }

    /// Finish `(session, button)` on `ButtonUp`, returning `Some((press, click_action))`
    /// when hardware `RawXy` never ran and no OS-hook swipe committed during the hold.
    pub(crate) fn end_on_button_up(
        &self,
        session: &HidppSessionId,
        button: ButtonId,
    ) -> Option<(PressToken, Action)> {
        let mut guard = self.hold.lock().unwrap_or_else(PoisonError::into_inner);
        let matches = guard
            .as_ref()
            .is_some_and(|h| h.session == *session && h.button == button);
        if !matches {
            return None;
        }
        self.active.store(false, Ordering::Release);
        let mut hold = guard.take()?;
        drop(guard);
        if hold.engaged_2d {
            continuous_2d_bridge().end_press(&hold.press);
            unlock_hook_if_idle();
            return None;
        }
        unlock_hook_if_idle();
        if hold.saw_hardware_raw_xy {
            return None;
        }
        hold.swipe
            .end()
            .then(|| (hold.press, resolve_click(&hold.gesture_map, hold.button)))
    }

    /// Cancel any pending hold for `session`.
    pub(crate) fn cancel_session(&self, session: &HidppSessionId) {
        let mut guard = self.hold.lock().unwrap_or_else(PoisonError::into_inner);
        if guard.as_ref().is_some_and(|h| h.session == *session) {
            self.active.store(false, Ordering::Release);
            if let Some(hold) = guard.take()
                && hold.engaged_2d
            {
                drop(guard);
                continuous_2d_bridge().end_press(&hold.press);
            } else {
                drop(guard);
            }
            unlock_hook_if_idle();
        }
    }

    /// Immediately tear down any active diverted-hook gesture hold.
    pub fn cancel_all(&self) {
        let mut guard = self.hold.lock().unwrap_or_else(PoisonError::into_inner);
        self.active.store(false, Ordering::Release);
        let taken = guard.take();
        drop(guard);
        if let Some(hold) = taken
            && hold.engaged_2d
        {
            continuous_2d_bridge().end_press(&hold.press);
        }
        unlock_hook_if_idle();
    }
}

fn resolve_click(map: &BTreeMap<GestureDirection, Action>, button: ButtonId) -> Action {
    map.get(&GestureDirection::Click)
        .cloned()
        .unwrap_or_else(|| default_binding(button))
}

fn unlock_hook_if_idle() {
    if !continuous_2d_bridge().is_active()
        && !diverted_hook_gesture_bridge().is_active()
        && !super::interactive_dpi_bridge().is_active()
    {
        openlogi_hook::set_gesture_cursor_locked(false);
        openlogi_hook::set_gesture_hold_active(false);
    }
}

#[derive(Default)]
struct AirMouseHoldMap {
    by_press: HashMap<PressToken, u64>,
    by_id: HashMap<u64, watch::Sender<bool>>,
}

/// Process-wide registry of active volatile `0x1a01` presenter air-mouse holds,
/// guaranteeing `set_reporting(false)` on button release, cancel, shutdown, or panic reset.
#[derive(Default)]
pub struct AirMouseHoldRegistry {
    next_id: AtomicU64,
    inner: Mutex<AirMouseHoldMap>,
}

static AIR_MOUSE_HOLDS: OnceLock<AirMouseHoldRegistry> = OnceLock::new();

/// Shared process-wide [`AirMouseHoldRegistry`].
#[must_use]
pub fn air_mouse_holds() -> &'static AirMouseHoldRegistry {
    AIR_MOUSE_HOLDS.get_or_init(AirMouseHoldRegistry::default)
}

impl AirMouseHoldRegistry {
    pub(crate) fn register(&self, press: PressToken) -> u64 {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
        let (tx, _) = watch::channel(false);
        let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(prev_id) = guard.by_press.insert(press, id)
            && let Some(prev_tx) = guard.by_id.remove(&prev_id)
        {
            prev_tx.send_replace(true);
        }
        guard.by_id.insert(id, tx);
        id
    }

    /// Subscribe to the cancellation watch for `hold_id`, returning `None` if
    /// the press was already released or canceled before the lifecycle loop
    /// processed the start request.
    #[must_use]
    pub fn subscribe(&self, hold_id: u64) -> Option<watch::Receiver<bool>> {
        let guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        guard.by_id.get(&hold_id).map(watch::Sender::subscribe)
    }

    pub(crate) fn stop_press(&self, press: &PressToken) {
        let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(id) = guard.by_press.remove(press)
            && let Some(tx) = guard.by_id.remove(&id)
        {
            tx.send_replace(true);
        }
    }

    /// Signal every active `0x1a01` air-mouse task to send `set_reporting(false)` immediately.
    pub fn stop_all(&self) {
        let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        guard.by_press.clear();
        for (_, tx) in guard.by_id.drain() {
            tx.send_replace(true);
        }
    }
}
