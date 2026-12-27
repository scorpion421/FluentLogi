//! Stateful 2D panning sessions: Windows Touch Injection (`TouchPanSession`)
//! and creative Hand-tool `Space + Left Drag` (`SpaceDragSession`).

/// Movement threshold in pixels required before [`SpaceDragSession`] presses
/// `VK_SPACE` and `MOUSEEVENTF_LEFTDOWN`.
pub const SPACE_DRAG_DEADZONE_PX: i32 = 8;

/// Ordered synthetic edge emitted by [`SpaceDragSession`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpaceDragEvent {
    /// Press `Space` down to engage the target app's Hand tool.
    SpaceDown,
    /// Brief `5 ms` settle gap between `Space` down and `LeftDown` so creative
    /// canvas apps (Photoshop, Illustrator, Figma, Affinity) switch tools first.
    SettleBeforeLeftDown,
    /// Press primary mouse button down to start dragging the Hand tool.
    LeftDown,
    /// Release primary mouse button first (`LIFO` order).
    LeftUp,
    /// Release `Space` second (`LIFO` order).
    SpaceUp,
}

/// Stateful `Space + Left Drag` Hand-tool session with an `8 px` engagement
/// deadzone and strict `LIFO` (`LeftUp` then `SpaceUp`) release semantics.
///
/// If finished or dropped before cumulative motion reaches `8 px`, neither
/// `Space` nor `LeftDown` is ever emitted.
pub struct SpaceDragSession {
    accum_dx: i32,
    accum_dy: i32,
    engaged: bool,
    finished: bool,
    sink: Box<dyn FnMut(SpaceDragEvent) + Send>,
}

impl Default for SpaceDragSession {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for SpaceDragSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SpaceDragSession")
            .field("accum_dx", &self.accum_dx)
            .field("accum_dy", &self.accum_dy)
            .field("engaged", &self.engaged)
            .field("finished", &self.finished)
            .finish_non_exhaustive()
    }
}

impl SpaceDragSession {
    /// Create a live OS-backed `Space + Left Drag` session.
    #[must_use]
    pub fn new() -> Self {
        Self::with_sink(emit_os_space_drag_event)
    }

    /// Create a session backed by a custom event sink (used by deterministic unit tests).
    #[must_use]
    pub fn with_sink<F>(sink: F) -> Self
    where
        F: FnMut(SpaceDragEvent) + Send + 'static,
    {
        Self {
            accum_dx: 0,
            accum_dy: 0,
            engaged: false,
            finished: false,
            sink: Box::new(sink),
        }
    }

    /// Whether movement has crossed [`SPACE_DRAG_DEADZONE_PX`] and pressed
    /// `Space + LeftDown`. While engaged, the caller should leave native cursor
    /// motion unlocked so the Hand tool drags smoothly.
    #[must_use]
    pub const fn is_engaged(&self) -> bool {
        self.engaged
    }

    /// Feed relative pointer movement `(dx, dy)` into the session and return
    /// whether the Hand-tool drag is now engaged.
    pub fn update(&mut self, dx: i32, dy: i32) -> bool {
        if self.finished {
            return false;
        }
        if self.engaged {
            return true;
        }
        self.accum_dx = self.accum_dx.saturating_add(dx);
        self.accum_dy = self.accum_dy.saturating_add(dy);
        let horiz = i64::from(self.accum_dx);
        let vert = i64::from(self.accum_dy);
        let threshold_sq = i64::from(SPACE_DRAG_DEADZONE_PX) * i64::from(SPACE_DRAG_DEADZONE_PX);
        if horiz.saturating_mul(horiz).saturating_add(vert.saturating_mul(vert)) < threshold_sq {
            return false;
        }
        (self.sink)(SpaceDragEvent::SpaceDown);
        (self.sink)(SpaceDragEvent::SettleBeforeLeftDown);
        (self.sink)(SpaceDragEvent::LeftDown);
        self.engaged = true;
        true
    }

    /// Explicitly release any engaged drag in strict `LIFO` order
    /// (`LeftUp` first, then `SpaceUp`). Idempotent.
    pub fn finish(&mut self) {
        if self.finished {
            return;
        }
        self.finished = true;
        if self.engaged {
            self.engaged = false;
            (self.sink)(SpaceDragEvent::LeftUp);
            (self.sink)(SpaceDragEvent::SpaceUp);
        }
    }
}

impl Drop for SpaceDragSession {
    fn drop(&mut self) {
        self.finish();
    }
}

fn emit_os_space_drag_event(event: SpaceDragEvent) {
    cfg_select! {
        target_os = "windows" => {
            super::windows::emit_space_drag_event(event);
        }
        _ => {
            let _ = event;
        }
    }
}

/// Compute whether advancing `(x, y)` by `(dx, dy)` approaches `bounds`
/// `(left, top, right, bottom)` within a safe margin, returning
/// `(needs_recenter, anchor_x, anchor_y)` where `(anchor_x, anchor_y)` is the
/// monitor center when `needs_recenter` is `true` and `(x, y)` otherwise.
#[must_use]
pub(crate) fn recenter_if_near_edge(
    x: i32,
    y: i32,
    dx: i32,
    dy: i32,
    bounds: (i32, i32, i32, i32),
) -> (bool, i32, i32) {
    let (left, top, right, bottom) = bounds;
    let width = right.saturating_sub(left);
    let height = bottom.saturating_sub(top);
    let margin_x = (width / 8).clamp(24, 96);
    let margin_y = (height / 8).clamp(24, 96);
    let min_x = left.saturating_add(margin_x);
    let max_x = right.saturating_sub(margin_x);
    let min_y = top.saturating_add(margin_y);
    let max_y = bottom.saturating_sub(margin_y);
    if min_x >= max_x || min_y >= max_y {
        return (false, x, y);
    }
    let next_x = x.saturating_add(dx);
    let next_y = y.saturating_add(dy);
    if next_x < min_x || next_x > max_x || next_y < min_y || next_y > max_y {
        let center_x = left.saturating_add(width / 2);
        let center_y = top.saturating_add(height / 2);
        (true, center_x, center_y)
    } else {
        (false, x, y)
    }
}

/// Stateful Windows Touch Injection (`InjectTouchInput`) 2D panning session
/// that automatically falls back to [`super::post_pan_2d`] when touch injection
/// is unavailable or rejected (for example over an elevated UIPI window).
#[derive(Debug, Default)]
pub struct TouchPanSession {
    #[cfg(target_os = "windows")]
    inner: super::windows::WindowsTouchPanState,
    #[cfg(not(target_os = "windows"))]
    finished: bool,
}

impl TouchPanSession {
    /// Start a new touch-pan session (contact is placed lazily on first non-zero delta).
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Advance the virtual touch contact by `(dx, dy)` pixels, re-centering
    /// cleanly when approaching monitor edges or falling back to 2D wheel pan.
    pub fn update(&mut self, dx: i32, dy: i32) {
        if dx == 0 && dy == 0 {
            return;
        }
        cfg_select! {
            target_os = "windows" => {
                self.inner.update(dx, dy);
            }
            _ => {
                if !self.finished {
                    super::post_pan_2d(dx, dy);
                }
            }
        }
    }

    /// Lift any active virtual touch contact (`POINTER_FLAG_UP`). Idempotent.
    pub fn finish(&mut self) {
        cfg_select! {
            target_os = "windows" => {
                self.inner.finish();
            }
            _ => {
                self.finished = true;
            }
        }
    }
}

impl Drop for TouchPanSession {
    fn drop(&mut self) {
        self.finish();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::{SPACE_DRAG_DEADZONE_PX, SpaceDragEvent, SpaceDragSession, recenter_if_near_edge};

    #[test]
    fn space_drag_under_deadzone_emits_nothing_on_finish_or_drop() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let sink_events = Arc::clone(&events);
        {
            let mut session = SpaceDragSession::with_sink(move |ev| {
                sink_events.lock().expect("events lock").push(ev);
            });
            assert!(!session.update(3, 4)); // 3^2 + 4^2 = 25 < 64
            assert!(!session.is_engaged());
            assert!(!session.update(2, 1)); // 5^2 + 5^2 = 50 < 64
            assert!(!session.is_engaged());
            session.finish();
        }
        assert!(
            events.lock().expect("events lock").is_empty(),
            "releasing under the 8 px deadzone must never press VK_SPACE or LEFTDOWN"
        );
        assert_eq!(SPACE_DRAG_DEADZONE_PX, 8);
    }

    #[test]
    fn space_drag_engages_at_deadzone_and_releases_strictly_lifo_on_finish() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let sink_events = Arc::clone(&events);
        let mut session = SpaceDragSession::with_sink(move |ev| {
            sink_events.lock().expect("events lock").push(ev);
        });

        assert!(!session.update(4, 4)); // 32 < 64
        assert!(session.update(4, 3)); // 8^2 + 7^2 = 113 >= 64 -> engages!
        assert!(session.is_engaged());
        // Subsequent drag updates keep session engaged without duplicating down edges.
        assert!(session.update(20, -15));

        session.finish();
        // Second finish and subsequent Drop must be idempotent.
        session.finish();
        drop(session);

        assert_eq!(
            *events.lock().expect("events lock"),
            vec![
                SpaceDragEvent::SpaceDown,
                SpaceDragEvent::SettleBeforeLeftDown,
                SpaceDragEvent::LeftDown,
                SpaceDragEvent::LeftUp,
                SpaceDragEvent::SpaceUp,
            ]
        );
    }

    #[test]
    fn space_drag_drop_without_explicit_finish_still_releases_lifo() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let sink_events = Arc::clone(&events);
        {
            let mut session = SpaceDragSession::with_sink(move |ev| {
                sink_events.lock().expect("events lock").push(ev);
            });
            assert!(session.update(8, 0));
        }
        assert_eq!(
            *events.lock().expect("events lock"),
            vec![
                SpaceDragEvent::SpaceDown,
                SpaceDragEvent::SettleBeforeLeftDown,
                SpaceDragEvent::LeftDown,
                SpaceDragEvent::LeftUp,
                SpaceDragEvent::SpaceUp,
            ]
        );
    }

    #[test]
    fn touch_pan_recenter_detects_monitor_margin_and_snaps_to_center() {
        let bounds = (0, 0, 1920, 1080);
        let (recentered, x, y) = recenter_if_near_edge(960, 540, 25, -15, bounds);
        assert!(!recentered);
        assert_eq!((x, y), (960, 540));

        // Moving into the right 96 px margin re-centers to (960, 540).
        let (recentered_edge, cx, cy) = recenter_if_near_edge(1815, 540, 30, 0, bounds);
        assert!(recentered_edge);
        assert_eq!((cx, cy), (960, 540));
    }
}
