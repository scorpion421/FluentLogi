//! Agent-owned state and scrubbing machine for the interactive DPI control
//! overlay (`Action::InteractiveDpiControl`).

use std::time::{Duration, Instant};

use openlogi_core::hid::{Dpi, DpiCapabilities, PointerSpeed};
use openlogi_ipc::{DpiScrubObservation, DpiScrubPayload, DpiScrubUnit, Generation, OBSERVE_HOLD};
use tokio::sync::watch;

/// Slider percentage step (`0..=100%`) per [`SCRUB_PIXELS_PER_STEP`] drag on `0x2205` scaled mice.
pub const POINTER_SPEED_SCRUB_STEP_PERCENT: u16 = 2;
/// Default secondary (`Speed 2`) slider percentage for `0x2205` scaled mice.
pub const DEFAULT_POINTER_SPEED_SLOT_1_PERCENT: u16 = 35;
/// Alternate secondary (`Speed 2`) slider percentage when current speed is already `35%`.
pub const DEFAULT_POINTER_SPEED_SLOT_2_PERCENT: u16 = 75;

/// Hold threshold at or beyond which a press enters interactive DPI scrub mode
/// even before horizontal pointer motion crosses [`SCRUB_DRAG_THRESHOLD_PX`].
pub const SCRUB_HOLD_THRESHOLD: Duration = Duration::from_millis(220);

/// Horizontal travel (in pixels) that immediately freezes cursor motion and
/// enters interactive DPI scrub mode.
pub const SCRUB_DRAG_THRESHOLD_PX: i32 = 12;

/// Horizontal drag distance (in pixels) per DPI step while scrubbing.
pub const SCRUB_PIXELS_PER_STEP: i32 = 24;

/// Minimum DPI step size used when scrubbing a discrete or fine-stepped sensor.
pub const MIN_SCRUB_STEP_DPI: u16 = 50;

/// Minimum interval between live volatile `set_dpi_on` hardware writes (`25 Hz`).
pub const LIVE_DPI_WRITE_INTERVAL: Duration = Duration::from_millis(40);

/// Display lifetime for a quick-click `Speed 1 <-> Speed 2` toggle toast.
pub const QUICK_TOGGLE_DISPLAY_DURATION: Duration = Duration::from_millis(1500);

/// Display lifetime after releasing an interactive DPI scrub drag.
pub const SCRUB_RELEASE_HIDE_DURATION: Duration = Duration::from_millis(700);

/// Live IPC cell observed by `openlogi-overlay` via `observe_dpi_scrub`.
#[derive(Clone)]
pub struct DpiScrubIndicator {
    published: watch::Sender<DpiScrubObservation>,
}

impl Default for DpiScrubIndicator {
    fn default() -> Self {
        let (published, _) = watch::channel(DpiScrubObservation {
            generation: 1,
            shown: None,
            language: None,
            unit: DpiScrubUnit::Dpi,
        });
        Self { published }
    }
}

impl DpiScrubIndicator {
    /// Publish or update a live interactive DPI scrub state (`DpiScrubUnit::Dpi`).
    pub fn show_live(&self, payload: DpiScrubPayload, language: Option<String>) {
        self.show_live_with_unit(payload, DpiScrubUnit::Dpi, language);
    }

    /// Publish or update a live interactive speed scrub state with explicit `unit`.
    pub fn show_live_with_unit(
        &self,
        payload: DpiScrubPayload,
        unit: DpiScrubUnit,
        language: Option<String>,
    ) {
        self.published.send_modify(|observation| {
            observation.generation = observation.generation.wrapping_add(1);
            observation.shown = Some(payload);
            observation.language = language;
            observation.unit = unit;
        });
    }

    /// Publish `payload` (`DpiScrubUnit::Dpi`) and dismiss it after `duration` unless superseded.
    pub fn show_for(&self, payload: DpiScrubPayload, language: Option<String>, duration: Duration) {
        self.show_for_with_unit(payload, DpiScrubUnit::Dpi, language, duration);
    }

    /// Publish `payload` with explicit `unit` and dismiss it after `duration` unless superseded.
    pub fn show_for_with_unit(
        &self,
        payload: DpiScrubPayload,
        unit: DpiScrubUnit,
        language: Option<String>,
        duration: Duration,
    ) {
        let mut generation = 0;
        self.published.send_modify(|observation| {
            observation.generation = observation.generation.wrapping_add(1);
            observation.shown = Some(payload);
            observation.language = language;
            observation.unit = unit;
            generation = observation.generation;
        });
        let published = self.published.clone();
        tokio::spawn(async move {
            tokio::time::sleep(duration).await;
            published.send_if_modified(|observation| {
                if observation.generation != generation {
                    return false;
                }
                observation.generation = observation.generation.wrapping_add(1);
                observation.shown = None;
                true
            });
        });
    }

    /// Schedule dismissal of the currently displayed payload after `duration`.
    pub fn hide_after(&self, duration: Duration) {
        let generation = self.published.borrow().generation;
        if self.published.borrow().shown.is_none() {
            return;
        }
        let published = self.published.clone();
        tokio::spawn(async move {
            tokio::time::sleep(duration).await;
            published.send_if_modified(|observation| {
                if observation.generation != generation || observation.shown.is_none() {
                    return false;
                }
                observation.generation = observation.generation.wrapping_add(1);
                observation.shown = None;
                true
            });
        });
    }

    /// Long-poll the interactive DPI scrub cell.
    pub async fn observe(&self, since: Generation) -> DpiScrubObservation {
        let mut receiver = self.published.subscribe();
        let changed = receiver.wait_for(|observation| observation.generation != since);
        match tokio::time::timeout(OBSERVE_HOLD, changed).await {
            Ok(Ok(observation)) => observation.clone(),
            Ok(Err(_)) | Err(_) => self.published.borrow().clone(),
        }
    }
}

/// Resolve `(slot_1_dpi, slot_2_dpi, active_slot, min_dpi, max_dpi, step_dpi)`
/// from a device's configured presets, live `current_dpi`, and hardware capabilities.
#[must_use]
pub fn resolve_speed_slots(
    presets: &[Dpi],
    current_dpi: u16,
    capabilities: &DpiCapabilities,
    remembered_slot: Option<u8>,
) -> (u16, u16, u8, u16, u16, u16) {
    let (min_dpi, max_dpi, step_dpi) = capabilities_bounds(capabilities);
    let (slot_1, slot_2) = if presets.len() >= 2 {
        (presets[0].into_inner(), presets[1].into_inner())
    } else {
        let base = presets
            .first()
            .map_or(current_dpi, |dpi| dpi.into_inner())
            .clamp(min_dpi, max_dpi);
        let half = (base / 2).clamp(min_dpi, max_dpi);
        let snapped_half = capabilities.nearest(Dpi::new(half)).into_inner();
        (base, snapped_half)
    };
    let active_slot = match remembered_slot {
        Some(slot @ (0 | 1)) => slot,
        _ if current_dpi == slot_2 && current_dpi != slot_1 => 1,
        _ => 0,
    };
    (slot_1, slot_2, active_slot, min_dpi, max_dpi, step_dpi)
}

fn capabilities_bounds(capabilities: &DpiCapabilities) -> (u16, u16, u16) {
    (
        capabilities.min().into_inner(),
        capabilities.max().into_inner(),
        capabilities.step_hint().into_inner(),
    )
}

/// Outcome of releasing an [`InteractiveDpiSession`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InteractiveDpiRelease {
    /// Quick click (`< 220 ms` and `|total_dx| < 12 px`): toggled `Speed 1 <-> Speed 2`.
    Toggled {
        /// Newly active slot (`0` or `1`).
        active_slot: u8,
        /// Target DPI to write and persist.
        dpi: u16,
        /// Updated `(slot_1_dpi, slot_2_dpi)`.
        slots: (u16, u16),
        /// Toast payload (`scrubbing = false`) to show for [`QUICK_TOGGLE_DISPLAY_DURATION`].
        payload: DpiScrubPayload,
    },
    /// Completed hold/drag scrub: persist final preset + active DPI and hide after [`SCRUB_RELEASE_HIDE_DURATION`].
    Scrubbed {
        /// Active slot (`0` or `1`) whose preset was scrubbed.
        active_slot: u8,
        /// Final scrubbed DPI value.
        dpi: u16,
        /// Updated `(slot_1_dpi, slot_2_dpi)`.
        slots: (u16, u16),
        /// Whether a final volatile hardware write is still owed because of `40 ms` throttling.
        needs_final_write: bool,
        /// Final payload (`scrubbing = true`) to hold for [`SCRUB_RELEASE_HIDE_DURATION`].
        payload: DpiScrubPayload,
    },
}

/// Convert a `0..=100` slider percentage back to a hardware [`PointerSpeed`] (`32..=768`).
#[must_use]
pub fn pointer_speed_from_percent(pct: u16) -> PointerSpeed {
    let clamped = pct.min(100);
    PointerSpeed::from_slider((f32::from(clamped) / 100.0).clamp(0.0, 1.0))
}

/// Resolve `(slot_1_pct, slot_2_pct, active_slot)` for a `0x2205` `PointerSpeed` device.
#[must_use]
pub fn resolve_pointer_speed_slots(
    presets: Option<[PointerSpeed; 2]>,
    current_speed: PointerSpeed,
    remembered_slot: Option<u8>,
) -> (u16, u16, u8) {
    let current_pct = u16::from(current_speed.slider_percent()).min(100);
    let (slot_1, slot_2) = match presets {
        Some([p1, p2]) => (
            u16::from(p1.slider_percent()).min(100),
            u16::from(p2.slider_percent()).min(100),
        ),
        None => {
            if current_pct == DEFAULT_POINTER_SPEED_SLOT_1_PERCENT {
                (
                    DEFAULT_POINTER_SPEED_SLOT_1_PERCENT,
                    DEFAULT_POINTER_SPEED_SLOT_2_PERCENT,
                )
            } else {
                (current_pct, DEFAULT_POINTER_SPEED_SLOT_1_PERCENT)
            }
        }
    };
    let active_slot = match remembered_slot {
        Some(slot @ (0 | 1)) => slot,
        _ if current_pct == slot_2 && current_pct != slot_1 => 1,
        _ => 0,
    };
    (slot_1, slot_2, active_slot)
}

/// Pure, deterministic state machine for one held `Action::InteractiveDpiControl` press
/// (supporting both optical sensor `Dpi` and `0x2205` `PointerSpeedPercent` `0..=100%`).
#[derive(Clone, Debug)]
pub struct InteractiveDpiSession {
    device_name: String,
    unit: DpiScrubUnit,
    capabilities: Option<DpiCapabilities>,
    started_at: Instant,
    active_slot: u8,
    slot_1_dpi: u16,
    slot_2_dpi: u16,
    current_dpi: u16,
    min_dpi: u16,
    max_dpi: u16,
    step_dpi: u16,
    total_dx: i32,
    scrub_residual_px: i32,
    scrubbing: bool,
    last_written_dpi: u16,
    last_write_at: Option<Instant>,
}

impl InteractiveDpiSession {
    /// Start a new optical-sensor DPI press session at `now`.
    #[must_use]
    pub fn new(
        device_name: String,
        presets: &[Dpi],
        current_dpi: u16,
        capabilities: DpiCapabilities,
        remembered_slot: Option<u8>,
        now: Instant,
    ) -> Self {
        let (slot_1_dpi, slot_2_dpi, active_slot, min_dpi, max_dpi, step_dpi) =
            resolve_speed_slots(presets, current_dpi, &capabilities, remembered_slot);
        let initial_slot_dpi = if active_slot == 0 {
            slot_1_dpi
        } else {
            slot_2_dpi
        };
        Self {
            device_name,
            unit: DpiScrubUnit::Dpi,
            capabilities: Some(capabilities),
            started_at: now,
            active_slot,
            slot_1_dpi,
            slot_2_dpi,
            current_dpi: initial_slot_dpi,
            min_dpi,
            max_dpi,
            step_dpi,
            total_dx: 0,
            scrub_residual_px: 0,
            scrubbing: false,
            last_written_dpi: current_dpi,
            last_write_at: None,
        }
    }

    /// Start a new `0x2205` `PointerSpeedPercent` (`0..=100%`) press session at `now`.
    #[must_use]
    pub fn new_pointer_speed(
        device_name: String,
        presets: Option<[PointerSpeed; 2]>,
        current_speed: PointerSpeed,
        remembered_slot: Option<u8>,
        now: Instant,
    ) -> Self {
        let current_pct = u16::from(current_speed.slider_percent()).min(100);
        let (slot_1_pct, slot_2_pct, active_slot) =
            resolve_pointer_speed_slots(presets, current_speed, remembered_slot);
        let initial_slot_pct = if active_slot == 0 {
            slot_1_pct
        } else {
            slot_2_pct
        };
        Self {
            device_name,
            unit: DpiScrubUnit::PointerSpeedPercent,
            capabilities: None,
            started_at: now,
            active_slot,
            slot_1_dpi: slot_1_pct,
            slot_2_dpi: slot_2_pct,
            current_dpi: initial_slot_pct,
            min_dpi: 0,
            max_dpi: 100,
            step_dpi: POINTER_SPEED_SCRUB_STEP_PERCENT,
            total_dx: 0,
            scrub_residual_px: 0,
            scrubbing: false,
            last_written_dpi: current_pct,
            last_write_at: None,
        }
    }

    /// Display unit (`Dpi` vs `PointerSpeedPercent`) for this session.
    #[must_use]
    pub const fn unit(&self) -> DpiScrubUnit {
        self.unit
    }

    fn snap_value(&self, raw: u16) -> u16 {
        let clamped = raw.clamp(self.min_dpi, self.max_dpi);
        if let Some(ref caps) = self.capabilities {
            caps.nearest(Dpi::new(clamped)).into_inner()
        } else {
            clamped
        }
    }

    fn effective_scrub_step(&self) -> i32 {
        match self.unit {
            DpiScrubUnit::Dpi => i32::from(self.step_dpi.max(MIN_SCRUB_STEP_DPI)),
            DpiScrubUnit::PointerSpeedPercent => i32::from(self.step_dpi.max(1)),
        }
    }

    /// Whether this press has committed to scrub mode (cursor frozen, HUD live).
    #[must_use]
    pub const fn is_scrubbing(&self) -> bool {
        self.scrubbing
    }

    /// Current live [`DpiScrubPayload`].
    #[must_use]
    pub fn payload(&self) -> DpiScrubPayload {
        DpiScrubPayload {
            device_name: self.device_name.clone(),
            active_slot: self.active_slot,
            slot_1_dpi: self.slot_1_dpi,
            slot_2_dpi: self.slot_2_dpi,
            current_dpi: self.current_dpi,
            min_dpi: self.min_dpi,
            max_dpi: self.max_dpi,
            step_dpi: self.step_dpi,
            scrubbing: self.scrubbing,
        }
    }

    /// Check whether holding past [`SCRUB_HOLD_THRESHOLD`] at `now` transitions
    /// the press into scrub mode. Returns `Some(payload)` on transition.
    pub fn poll_hold_timeout(&mut self, now: Instant) -> Option<DpiScrubPayload> {
        if !self.scrubbing && now.saturating_duration_since(self.started_at) >= SCRUB_HOLD_THRESHOLD
        {
            self.scrubbing = true;
            return Some(self.payload());
        }
        None
    }

    /// Feed horizontal pointer delta `dx` at `now`.
    ///
    /// Returns `(updated_payload_if_scrubbing, due_volatile_dpi_write)`.
    pub fn on_motion(&mut self, dx: i32, now: Instant) -> (Option<DpiScrubPayload>, Option<u16>) {
        self.total_dx = self.total_dx.saturating_add(dx);
        let entered_now = !self.scrubbing
            && (self.total_dx.saturating_abs() >= SCRUB_DRAG_THRESHOLD_PX
                || now.saturating_duration_since(self.started_at) >= SCRUB_HOLD_THRESHOLD);
        if entered_now {
            self.scrubbing = true;
            // Count any initial drag past the 12 px threshold toward the first 24 px step.
            let excess = if self.total_dx > 0 {
                (self.total_dx - SCRUB_DRAG_THRESHOLD_PX).max(0)
            } else {
                (self.total_dx + SCRUB_DRAG_THRESHOLD_PX).min(0)
            };
            self.scrub_residual_px = excess;
        } else if self.scrubbing {
            self.scrub_residual_px = self.scrub_residual_px.saturating_add(dx);
        } else {
            return (None, None);
        }

        let steps = self.scrub_residual_px / SCRUB_PIXELS_PER_STEP;
        self.scrub_residual_px %= SCRUB_PIXELS_PER_STEP;
        if steps != 0 {
            let effective_step = self.effective_scrub_step();
            let raw_next = i32::from(self.current_dpi)
                .saturating_add(steps.saturating_mul(effective_step))
                .clamp(i32::from(self.min_dpi), i32::from(self.max_dpi));
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "clamped to u16 min_dpi..=max_dpi"
            )]
            let snapped = self.snap_value(raw_next as u16);
            self.current_dpi = snapped;
            if self.active_slot == 0 {
                self.slot_1_dpi = snapped;
            } else {
                self.slot_2_dpi = snapped;
            }
        }

        let due_write = self.take_due_write(now);
        if entered_now || steps != 0 {
            (Some(self.payload()), due_write)
        } else {
            (None, due_write)
        }
    }

    /// Check if a throttled live hardware write is due at `now`.
    pub fn take_due_write(&mut self, now: Instant) -> Option<u16> {
        if !self.scrubbing || self.current_dpi == self.last_written_dpi {
            return None;
        }
        let ready = self
            .last_write_at
            .is_none_or(|prev| now.saturating_duration_since(prev) >= LIVE_DPI_WRITE_INTERVAL);
        if ready {
            self.last_written_dpi = self.current_dpi;
            self.last_write_at = Some(now);
            Some(self.current_dpi)
        } else {
            None
        }
    }

    /// Complete the press on button release at `now`.
    #[must_use]
    pub fn finish(mut self, now: Instant) -> InteractiveDpiRelease {
        if !self.scrubbing
            && now.saturating_duration_since(self.started_at) < SCRUB_HOLD_THRESHOLD
            && self.total_dx.saturating_abs() < SCRUB_DRAG_THRESHOLD_PX
        {
            self.active_slot = u8::from(self.active_slot == 0);
            let target_raw = if self.active_slot == 0 {
                self.slot_1_dpi
            } else {
                self.slot_2_dpi
            };
            let target_dpi = self.snap_value(target_raw);
            self.current_dpi = target_dpi;
            if self.active_slot == 0 {
                self.slot_1_dpi = target_dpi;
            } else {
                self.slot_2_dpi = target_dpi;
            }
            let payload = self.payload();
            InteractiveDpiRelease::Toggled {
                active_slot: self.active_slot,
                dpi: target_dpi,
                slots: (self.slot_1_dpi, self.slot_2_dpi),
                payload,
            }
        } else {
            self.scrubbing = true;
            let needs_final_write = self.current_dpi != self.last_written_dpi;
            let payload = self.payload();
            InteractiveDpiRelease::Scrubbed {
                active_slot: self.active_slot,
                dpi: self.current_dpi,
                slots: (self.slot_1_dpi, self.slot_2_dpi),
                needs_final_write,
                payload,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn range_caps() -> DpiCapabilities {
        DpiCapabilities::new((200..=8000).step_by(50).collect()).expect("non-empty test range")
    }

    #[test]
    fn derives_second_slot_when_fewer_than_two_presets_exist() {
        let (s1, s2, active, min, max, step) =
            resolve_speed_slots(&[], 1600, &range_caps(), None);
        assert_eq!((s1, s2, active, min, max, step), (1600, 800, 0, 200, 8000, 50));
    }

    #[test]
    fn quick_click_toggles_between_speed_1_and_speed_2() {
        let start = Instant::now();
        let presets = [Dpi::new(1000), Dpi::new(2400)];
        let mut session = InteractiveDpiSession::new(
            "MX Master 3S".into(),
            &presets,
            1000,
            range_caps(),
            Some(0),
            start,
        );
        // Minor tremor under 12 px and released at 90 ms -> quick toggle to Speed 2 (2400).
        let (hud, write) = session.on_motion(5, start + Duration::from_millis(40));
        assert!(hud.is_none());
        assert!(write.is_none());
        match session.finish(start + Duration::from_millis(90)) {
            InteractiveDpiRelease::Toggled {
                active_slot,
                dpi,
                slots,
                payload,
            } => {
                assert_eq!(active_slot, 1);
                assert_eq!(dpi, 2400);
                assert_eq!(slots, (1000, 2400));
                assert!(!payload.scrubbing);
            }
            other => panic!("expected quick toggle, got {other:?}"),
        }
    }

    #[test]
    fn horizontal_drag_scrubs_by_24px_steps_and_throttles_live_writes_to_25hz() {
        let start = Instant::now();
        let presets = [Dpi::new(1000), Dpi::new(2000)];
        let mut session = InteractiveDpiSession::new(
            "MX Master 3S".into(),
            &presets,
            1000,
            range_caps(),
            Some(0),
            start,
        );
        // Drag +36 px at t=10 ms: 12 px crosses deadzone + 24 px = +1 step (+50 DPI -> 1050).
        let (hud, write1) = session.on_motion(36, start + Duration::from_millis(10));
        assert_eq!(hud.expect("entered scrub").current_dpi, 1050);
        assert_eq!(write1, Some(1050));

        // Drag another +48 px (+100 DPI -> 1150) only 15 ms later (t=25 ms < 50 ms):
        // HUD updates immediately, but hardware write is throttled!
        let (hud2, write2) = session.on_motion(48, start + Duration::from_millis(25));
        assert_eq!(hud2.expect("live HUD updates").current_dpi, 1150);
        assert_eq!(write2, None);

        // At t=55 ms (>= 40 ms after t=10 ms), due write flushes 1150.
        assert_eq!(
            session.take_due_write(start + Duration::from_millis(55)),
            Some(1150)
        );

        // Drag another -24 px (-50 DPI -> 1100) at t=60 ms and release at t=70 ms:
        // release reports `needs_final_write = true` so 1100 is flushed once.
        let _ = session.on_motion(-24, start + Duration::from_millis(60));
        match session.finish(start + Duration::from_millis(70)) {
            InteractiveDpiRelease::Scrubbed {
                active_slot,
                dpi,
                slots,
                needs_final_write,
                payload,
            } => {
                assert_eq!(active_slot, 0);
                assert_eq!(dpi, 1100);
                assert_eq!(slots, (1100, 2000));
                assert!(needs_final_write);
                assert!(payload.scrubbing);
            }
            other => panic!("expected scrubbed release, got {other:?}"),
        }
    }

    #[tokio::test(start_paused = true)]
    async fn indicator_publishes_live_updates_and_auto_hides_after_release() {
        let ind = DpiScrubIndicator::default();
        let initial = ind.observe(0).await;
        assert!(initial.shown.is_none());

        let payload = DpiScrubPayload {
            device_name: "MX Master 3S".into(),
            active_slot: 0,
            slot_1_dpi: 1200,
            slot_2_dpi: 600,
            current_dpi: 1200,
            min_dpi: 200,
            max_dpi: 8000,
            step_dpi: 50,
            scrubbing: true,
        };
        ind.show_live(payload.clone(), Some("en".into()));
        let live = ind.observe(initial.generation).await;
        assert_eq!(live.shown, Some(payload));

        ind.hide_after(SCRUB_RELEASE_HIDE_DURATION);
        tokio::task::yield_now().await;
        tokio::time::advance(SCRUB_RELEASE_HIDE_DURATION).await;
        let hidden = ind.observe(live.generation).await;
        assert!(hidden.shown.is_none());
    }

    #[test]
    fn regression_2d_quick_tap_with_delayed_read_dpi_toggles_slots_using_physical_timestamps() {
        // Simulate an 80 ms physical tap (`ended_at = started_at + 80 ms`) on a wireless
        // mouse whose `read_dpi` completed 320 ms after `started_at`.
        let started_at = Instant::now();
        let ended_at = started_at + Duration::from_millis(80);
        let presets = [Dpi::new(1200), Dpi::new(2400)];
        let session = InteractiveDpiSession::new(
            "MX Anywhere 3S".into(),
            &presets,
            1200,
            range_caps(),
            Some(0),
            started_at,
        );
        match session.finish(ended_at) {
            InteractiveDpiRelease::Toggled {
                active_slot, dpi, ..
            } => {
                assert_eq!(active_slot, 1);
                assert_eq!(dpi, 2400);
            }
            other => panic!("80 ms tap must toggle slots even after slow read_dpi, got {other:?}"),
        }
    }

    #[test]
    fn pointer_speed_percent_session_toggles_and_scrubs_0_to_100_at_25hz() {
        let start = Instant::now();
        let default_speed = PointerSpeed::default();
        let default_pct = u16::from(default_speed.slider_percent());

        // Quick tap toggles from default_pct (Speed 1) to 35% (Speed 2).
        let tap_session = InteractiveDpiSession::new_pointer_speed(
            "MX Ergo".into(),
            None,
            default_speed,
            Some(0),
            start,
        );
        assert_eq!(tap_session.unit(), DpiScrubUnit::PointerSpeedPercent);
        match tap_session.finish(start + Duration::from_millis(60)) {
            InteractiveDpiRelease::Toggled {
                active_slot,
                dpi,
                slots,
                ..
            } => {
                assert_eq!(active_slot, 1);
                assert_eq!(dpi, 35);
                assert_eq!(slots, (default_pct, 35));
            }
            other => panic!("expected pointer speed quick toggle, got {other:?}"),
        }

        // Hold + drag scrubs in 2% increments over 0..=100% with 40 ms (25 Hz) throttling.
        let p1 = pointer_speed_from_percent(40);
        let p2 = pointer_speed_from_percent(80);
        let mut scrub = InteractiveDpiSession::new_pointer_speed(
            "MX Ergo".into(),
            Some([p1, p2]),
            p1,
            Some(0),
            start,
        );
        let base_pct = u16::from(p1.slider_percent());
        // +36 px = 12 px deadzone + 24 px (+1 step = +2%).
        let (hud1, w1) = scrub.on_motion(36, start + Duration::from_millis(10));
        assert_eq!(hud1.expect("scrub hud").current_dpi, base_pct + 2);
        assert_eq!(w1, Some(base_pct + 2));

        // +48 px (+2 steps = +4%) 10 ms later -> throttled hardware write, live HUD update.
        let (hud2, w2) = scrub.on_motion(48, start + Duration::from_millis(20));
        assert_eq!(hud2.expect("live hud").current_dpi, base_pct + 6);
        assert_eq!(w2, None);

        assert_eq!(
            scrub.take_due_write(start + Duration::from_millis(55)),
            Some(base_pct + 6)
        );
    }
}
