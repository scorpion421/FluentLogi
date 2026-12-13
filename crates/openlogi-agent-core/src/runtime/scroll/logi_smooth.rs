//! Authentic Logitech Options+ Windows smooth-scrolling filter and DWM VSync
//! pacer.
//!
//! Reproduces the two-stage velocity-adaptive exponential filter and
//! fractional residual accumulator used by Logitech Options+ (`v3.0.1033034`)
//! on Windows:
//!
//! 1. **Speed-adaptive input scaling**: slow high-resolution turns (`<= 120`
//!    `WHEEL_DELTA`/s, i.e. 1 notch/s) pass through at `1.0x` and are divided
//!    by `accel_max` (`3.0`) on output, yielding 1 line per notch on Windows'
//!    default 3-lines-per-notch setting for fine precision. As turning speed
//!    rises linearly across `120..1000` `WHEEL_DELTA`/s, the input factor
//!    ramps smoothly from `1.0` to `3.0`, reaching full `1.0x` 1:1 travel with
//!    no sudden threshold cliff or free-spin jump.
//! 2. **Stage 1 velocity estimator**: tracks low-pass filtered scroll speed in
//!    `WHEEL_DELTA`/ms and resets immediately on direction reversal, mapping
//!    speed linearly onto the exponential smoothing factor `alpha`.
//! 3. **Stage 2 exponential target follower**: advances smoothly toward the
//!    cumulative target on every monitor VBlank (`DwmFlush` on Windows),
//!    normalizing `alpha` to the 60 Hz reference frame (`16.667 ms`) so 60 Hz,
//!    120 Hz, 144 Hz, and 240 Hz displays share the exact same physical glide
//!    envelope.
//! 4. **Residual accumulator and dominant-axis lock**: accumulates floating
//!    output per axis, emits exact integer `WHEEL_DELTA` increments while
//!    retaining sub-unit remainders, and suppresses incidental cross-axis
//!    leakage with a 100 ms `2:3` hysteresis window.

use std::time::Duration;

/// Standard Windows wheel detent magnitude (`WHEEL_DELTA`).
pub(crate) const WHEEL_DELTA: f64 = 120.0;
/// Reference 60 Hz VBlank frame duration in milliseconds (`1000 / 60`).
const REFERENCE_FRAME_MS: f64 = 1000.0 / 60.0;
/// Minimum per-frame Stage 2 step magnitude before settling (`0.04`).
const MIN_STEP_OUTPUT: f64 = 0.04;
/// Input speed (`WHEEL_DELTA`/s) below which HiRes acceleration stays `1.0`.
const ACCEL_MIN_SPEED: f64 = 120.0;
/// Dominant-axis lock retention window in milliseconds.
const AXIS_LOCK_WINDOW_MS: f64 = 100.0;

/// Tuned smoothing parameters for one wheel resolution class.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct LogiSmoothParams {
    /// Minimum velocity mapped to `alpha_min` (`WHEEL_DELTA`/ms).
    pub v_min: f64,
    /// Maximum velocity mapped to `alpha_min + alpha_span` (`WHEEL_DELTA`/ms).
    pub v_max: f64,
    /// Nonlinear low-velocity boost factor (`<= 1.0` disables boost).
    pub vel_boost_k: f64,
    /// Nonlinear low-velocity boost exponent.
    pub vel_boost_exp: f64,
    /// Floor for the exponential smoothing factor `alpha`.
    pub alpha_min: f64,
    /// Linear `alpha` span from `v_min` to `v_max`.
    pub alpha_span: f64,
    /// Multiplier for the Stage 2 per-frame step cap (`max_step`).
    pub max_step_scale: f64,
    /// Steady-state decay cap applied to `alpha` after each frame step.
    pub alpha_decay_cap: f64,
    /// Backlog distance (`WHEEL_DELTA`) that lifts `alpha` up to `1.0` (`0.0` disables).
    pub error_norm: f64,
    /// Maximum input acceleration factor (output is divided by this value).
    pub accel_max: f64,
    /// Speed (`WHEEL_DELTA`/s) where input acceleration reaches `accel_max`.
    pub accel_max_speed: f64,
}

impl LogiSmoothParams {
    /// Authentic Logi Options+ preset for high-resolution wheels (`per_notch > 1`,
    /// e.g. MX Master 3S `0x2121` with multiplier 8).
    pub(crate) const HIGH_RES: Self = Self {
        v_min: WHEEL_DELTA / 4000.0,
        v_max: WHEEL_DELTA / 20.0,
        vel_boost_k: 1.0,
        vel_boost_exp: 1.0,
        alpha_min: 0.01,
        alpha_span: 0.09,
        max_step_scale: 1.0,
        alpha_decay_cap: 0.4,
        error_norm: 1000.0,
        accel_max: 3.0,
        accel_max_speed: 1000.0,
    };

    /// Authentic Logi Options+ preset for standard discrete wheels (`per_notch == 1`).
    pub(crate) const LOW_RES: Self = Self {
        v_min: WHEEL_DELTA / 2000.0,
        v_max: WHEEL_DELTA / 10.0,
        vel_boost_k: 4.0,
        vel_boost_exp: 2.0,
        alpha_min: 0.01,
        alpha_span: 0.99,
        max_step_scale: 0.6,
        alpha_decay_cap: 0.2,
        error_norm: 0.0,
        accel_max: 1.0,
        accel_max_speed: 0.0,
    };

    /// Responsive smooth-glide preset for `0x2150` thumbwheels without the
    /// `3.0x` MagSpeed acceleration spike.
    pub(crate) const THUMBWHEEL: Self = Self {
        v_min: WHEEL_DELTA / 2000.0,
        v_max: WHEEL_DELTA / 20.0,
        vel_boost_k: 1.0,
        vel_boost_exp: 1.0,
        alpha_min: 0.08,
        alpha_span: 0.32,
        max_step_scale: 1.0,
        alpha_decay_cap: 0.45,
        error_norm: 480.0,
        accel_max: 1.0,
        accel_max_speed: 0.0,
    };

    /// Linearly map unsigned velocity (`WHEEL_DELTA`/ms) onto `alpha` in `[alpha_min, 1.0]`.
    #[must_use]
    fn alpha_for_velocity(self, abs_velocity: f64) -> f64 {
        let slope = self.alpha_span / (self.v_max - self.v_min);
        let intercept = self.alpha_min - slope * self.v_min;
        (abs_velocity * slope + intercept).clamp(self.alpha_min, 1.0)
    }
}

/// Stage 1 velocity estimator.
#[derive(Clone, Copy, Debug, Default)]
struct Stage1Velocity {
    last_input_ms: Option<f64>,
    last_step_ms: f64,
    velocity: f64,
    consumed: f64,
    pending_target: f64,
    prev_delta: f64,
}

impl Stage1Velocity {
    fn calc_instant_velocity(&mut self, now_ms: f64, delta: f64, params: &LogiSmoothParams) -> f64 {
        let same_sign = (self.prev_delta > 0.0 && delta > 0.0)
            || (self.prev_delta < 0.0 && delta < 0.0)
            || (self.prev_delta == 0.0 && delta == 0.0);

        let raw_v = match self.last_input_ms {
            Some(prev_ms) if same_sign => {
                let dt = (now_ms - prev_ms).max(1.0);
                delta / dt
            }
            _ => {
                self.last_input_ms = None;
                0.0
            }
        };
        self.prev_delta = delta;

        let sign = if delta < 0.0 { -1.0 } else { 1.0 };
        let abs_v = raw_v * sign;

        if params.vel_boost_k <= 1.0 || abs_v >= params.v_min {
            return abs_v * sign;
        }

        let floored = abs_v.max(params.v_min / params.vel_boost_k);
        let ratio = params.v_min / floored;
        let boosted = if (params.vel_boost_exp - 2.0).abs() <= f64::EPSILON {
            params.v_min * ratio * ratio
        } else {
            params.v_min * ratio.powf(params.vel_boost_exp)
        };
        boosted * sign
    }

    fn on_input(&mut self, now_ms: f64, delta: f64, params: &LogiSmoothParams) {
        let Some(prev_input_ms) = self.last_input_ms else {
            self.pending_target = delta;
            self.velocity = self.calc_instant_velocity(now_ms, delta, params);
            self.last_input_ms = Some(now_ms);
            self.last_step_ms = now_ms;
            self.consumed = 0.0;
            return;
        };

        let mut next_consumed = self.consumed + (now_ms - self.last_step_ms) * self.velocity;
        let overshoot = next_consumed - self.pending_target;
        if sign_i8(overshoot) == sign_i8(self.pending_target) {
            next_consumed = self.pending_target;
        }
        self.consumed = next_consumed;
        self.last_step_ms = now_ms;
        self.pending_target = delta + (self.pending_target - self.consumed);

        let inst_v = self.calc_instant_velocity(now_ms, delta, params);
        if self.last_input_ms.is_some() {
            let dt = (now_ms - prev_input_ms).max(8.0);
            let prev_v = self.velocity.clamp(-1.0, 1.0);
            let w = dt / 1000.0 + 0.3;
            self.velocity = (inst_v * w + prev_v) / (w + 1.0);
        } else {
            self.velocity = inst_v;
        }
        self.last_input_ms = Some(now_ms);
        self.consumed = 0.0;
    }

    fn step(&mut self, now_ms: f64) {
        if self.last_input_ms.is_none() {
            return;
        }
        let next_consumed = self.consumed + (now_ms - self.last_step_ms) * self.velocity;
        let overshoot = next_consumed - self.pending_target;
        if sign_i8(overshoot) == sign_i8(self.pending_target) {
            self.consumed = self.pending_target;
        } else {
            self.consumed = next_consumed;
        }
        self.last_step_ms = now_ms;
    }
}

/// Stage 2 exponential target follower.
#[derive(Clone, Copy, Debug)]
struct Stage2Follower {
    pos: f64,
    alpha: f64,
    max_step: f64,
    target: f64,
}

impl Default for Stage2Follower {
    fn default() -> Self {
        Self {
            pos: 0.0,
            alpha: LogiSmoothParams::HIGH_RES.alpha_min,
            max_step: 0.0,
            target: 0.0,
        }
    }
}

impl Stage2Follower {
    fn add_delta(&mut self, delta: f64, alpha: f64, params: &LogiSmoothParams) {
        self.alpha = alpha;
        self.target += delta;
        if params.error_norm > 0.0 {
            let err_ratio = ((self.target - self.pos).abs() / params.error_norm).min(1.0);
            if err_ratio > self.alpha {
                self.alpha = err_ratio;
            }
        }
        self.max_step = (self.target - self.pos) * self.alpha * params.max_step_scale;
    }

    /// Advance one frame of duration `dt_ms` and return the raw filtered delta.
    fn step(&mut self, dt_ms: f64, params: &LogiSmoothParams) -> f64 {
        let dt_ratio = (dt_ms / REFERENCE_FRAME_MS).clamp(0.1, 3.0);
        // Normalize exponential smoothing to the 60 Hz reference frame so
        // 120 Hz / 144 Hz / 240 Hz monitors match 60 Hz glide duration while
        // remaining bit-identical at 60 Hz (`dt_ratio == 1.0`).
        let alpha_eff = if (dt_ratio - 1.0).abs() <= 1e-6 {
            self.alpha
        } else {
            1.0 - (1.0 - self.alpha).powf(dt_ratio)
        };
        let mut step = (self.target - self.pos) * alpha_eff;
        let scaled_max = self.max_step * dt_ratio;
        if step > 0.0 && scaled_max > 0.0 {
            step = step.min(scaled_max);
        } else if step < 0.0 && scaled_max < 0.0 {
            step = step.max(scaled_max);
        }
        if self.alpha > params.alpha_decay_cap {
            self.alpha = params.alpha_decay_cap;
        }
        let next_pos = self.pos + step;
        let delta = next_pos - self.pos;
        self.pos = next_pos;
        delta
    }
}

/// Complete single-axis Logi Options+ smooth-scroll filter.
#[derive(Clone, Copy, Debug)]
struct LogiAxisFilter {
    params: LogiSmoothParams,
    prev_accel_ms: Option<f64>,
    prev_accel_delta: f64,
    stage1: Stage1Velocity,
    stage2: Stage2Follower,
    active: bool,
}

impl Default for LogiAxisFilter {
    fn default() -> Self {
        Self {
            params: LogiSmoothParams::HIGH_RES,
            prev_accel_ms: None,
            prev_accel_delta: 0.0,
            stage1: Stage1Velocity::default(),
            stage2: Stage2Follower::default(),
            active: false,
        }
    }
}

impl LogiAxisFilter {
    fn apply_accel(&mut self, now_ms: f64, delta: f64) -> f64 {
        if (self.params.accel_max - 1.0).abs() <= f64::EPSILON {
            return delta;
        }
        if self.prev_accel_delta != 0.0
            && ((self.prev_accel_delta < 0.0 && delta > 0.0)
                || (self.prev_accel_delta > 0.0 && delta < 0.0))
        {
            self.prev_accel_ms = None;
        }
        let prev_ms = self.prev_accel_ms;
        self.prev_accel_delta = delta;

        let mut factor = 1.0;
        if let Some(prev) = prev_ms {
            let dt_ms = (now_ms - prev).max(1.0);
            let speed = (delta * 1000.0 / dt_ms).abs();
            if speed >= self.params.accel_max_speed {
                factor = self.params.accel_max;
            } else if speed > ACCEL_MIN_SPEED {
                factor = 1.0
                    + (self.params.accel_max - 1.0) * (speed - ACCEL_MIN_SPEED)
                        / (self.params.accel_max_speed - ACCEL_MIN_SPEED);
            }
        }
        self.prev_accel_ms = Some(now_ms);
        factor * delta
    }

    fn enqueue(&mut self, now_ms: f64, delta_wd: f64, is_hires: bool) {
        let params = if is_hires {
            LogiSmoothParams::HIGH_RES
        } else {
            LogiSmoothParams::LOW_RES
        };
        self.enqueue_with_params(now_ms, delta_wd, params);
    }

    fn enqueue_with_params(&mut self, now_ms: f64, delta_wd: f64, params: LogiSmoothParams) {
        if !delta_wd.is_finite() || delta_wd == 0.0 {
            return;
        }
        if self.active
            && (self.params.accel_max - params.accel_max).abs() > f64::EPSILON
            && self.params.accel_max > 0.0
        {
            let remaining =
                (self.stage2.target - self.stage2.pos) * (params.accel_max / self.params.accel_max);
            self.stage2.pos = 0.0;
            self.stage2.target = remaining;
        }
        self.params = params;
        let scaled = self.apply_accel(now_ms, delta_wd);
        self.stage1.on_input(now_ms, scaled, &self.params);
        let alpha = self.params.alpha_for_velocity(self.stage1.velocity.abs());
        self.stage2.add_delta(scaled, alpha, &self.params);
        self.active = true;
    }

    fn step(&mut self, now_ms: f64, dt_ms: f64) -> f64 {
        if !self.active {
            return 0.0;
        }
        self.stage1.step(now_ms);
        let raw_step = self.stage2.step(dt_ms, &self.params);
        if !raw_step.is_finite() {
            self.reset();
            return 0.0;
        }
        let dt_ratio = (dt_ms / REFERENCE_FRAME_MS).clamp(0.1, 3.0);
        let threshold = MIN_STEP_OUTPUT * dt_ratio;
        if raw_step.abs() >= threshold {
            raw_step / self.params.accel_max
        } else {
            // Once the tail falls below the 0.04/frame perception floor,
            // finish cleanly so the VSync worker returns to 0% CPU idle.
            self.stage2.pos = self.stage2.target;
            self.stage1 = Stage1Velocity::default();
            self.active = false;
            0.0
        }
    }

    fn reset(&mut self) {
        let params = self.params;
        *self = Self {
            params,
            ..Self::default()
        };
        self.stage2.alpha = params.alpha_min;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LockedAxis {
    Vertical,
    Horizontal,
}

/// Dominant-axis lock preventing accidental cross-axis jitter during rapid
/// scrolling (100 ms window, `2:3` hysteresis ratio).
#[derive(Clone, Copy, Debug, Default)]
struct DominantAxisLock {
    locked: Option<(LockedAxis, f64)>,
}

impl DominantAxisLock {
    fn filter(&mut self, now_ms: f64, dx: i32, dy: i32) -> (i32, i32) {
        if dx == 0 && dy == 0 {
            return (0, 0);
        }
        let abs_x = i64::from(dx).abs();
        let abs_y = i64::from(dy).abs();

        let active_lock = self
            .locked
            .filter(|(_, at)| now_ms - *at <= AXIS_LOCK_WINDOW_MS)
            .map(|(axis, _)| axis);

        if dx != 0 && dy == 0 {
            if active_lock == Some(LockedAxis::Vertical) {
                return (0, 0);
            }
            self.locked = Some((LockedAxis::Horizontal, now_ms));
            return (dx, 0);
        }
        if dy != 0 && dx == 0 {
            if active_lock == Some(LockedAxis::Horizontal) {
                return (0, 0);
            }
            self.locked = Some((LockedAxis::Vertical, now_ms));
            return (0, dy);
        }

        // Both axes non-zero simultaneously: apply 2:3 hysteresis.
        let chosen = match active_lock {
            Some(LockedAxis::Vertical) if abs_x * 2 <= abs_y * 3 => LockedAxis::Vertical,
            Some(LockedAxis::Horizontal) if abs_y * 2 <= abs_x * 3 => LockedAxis::Horizontal,
            _ if abs_y >= abs_x => LockedAxis::Vertical,
            _ => LockedAxis::Horizontal,
        };
        self.locked = Some((chosen, now_ms));
        match chosen {
            LockedAxis::Vertical => (0, dy),
            LockedAxis::Horizontal => (dx, 0),
        }
    }

    fn reset(&mut self) {
        self.locked = None;
    }
}

/// Pure two-axis Logitech Options+ smooth-scroll engine.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct LogiSmoothEngine {
    vertical: LogiAxisFilter,
    horizontal: LogiAxisFilter,
    accum_v: f64,
    accum_h: f64,
    axis_lock: DominantAxisLock,
    /// True while horizontal motion originated from an independent `0x2150`
    /// thumbwheel, so simultaneous vertical main-wheel scrolling never drops
    /// horizontal thumbwheel output through `DominantAxisLock`.
    horizontal_from_thumbwheel: bool,
}

impl LogiSmoothEngine {
    /// Enqueue a vertical scroll impulse in `WHEEL_DELTA` units (`120.0` = 1 notch).
    pub(crate) fn enqueue_vertical(&mut self, now_ms: f64, delta_wd: f64, is_hires: bool) {
        self.vertical.enqueue(now_ms, delta_wd, is_hires);
    }

    /// Enqueue a horizontal scroll impulse in `WHEEL_DELTA` units (`120.0` = 1 notch).
    pub(crate) fn enqueue_horizontal(&mut self, now_ms: f64, delta_wd: f64, is_hires: bool) {
        self.horizontal_from_thumbwheel = false;
        self.horizontal.enqueue(now_ms, delta_wd, is_hires);
    }

    /// Enqueue a `0x2150` thumbwheel impulse using [`LogiSmoothParams::THUMBWHEEL`].
    pub(crate) fn enqueue_thumbwheel(&mut self, now_ms: f64, horiz_wd: f64, vert_wd: f64) {
        if horiz_wd.is_finite() && horiz_wd != 0.0 {
            self.horizontal_from_thumbwheel = true;
            self.horizontal
                .enqueue_with_params(now_ms, horiz_wd, LogiSmoothParams::THUMBWHEEL);
        }
        if vert_wd.is_finite() && vert_wd != 0.0 {
            self.vertical
                .enqueue_with_params(now_ms, vert_wd, LogiSmoothParams::THUMBWHEEL);
        }
    }

    /// Whether either axis still has active motion to step on the next VBlank.
    #[must_use]
    pub(crate) fn is_active(&self) -> bool {
        self.vertical.active || self.horizontal.active
    }

    /// Advance one VBlank frame of duration `dt_ms` and return exact integer
    /// `(dx, dy)` `WHEEL_DELTA` increments ready for `SendInput`.
    pub(crate) fn step(&mut self, now_ms: f64, dt_ms: f64) -> (i32, i32) {
        self.accum_v += self.vertical.step(now_ms, dt_ms);
        self.accum_h += self.horizontal.step(now_ms, dt_ms);

        let out_v = trunc_to_i32(self.accum_v);
        let out_h = trunc_to_i32(self.accum_h);
        self.accum_v -= f64::from(out_v);
        self.accum_h -= f64::from(out_h);

        if !self.vertical.active && out_v == 0 {
            self.accum_v = 0.0;
        }
        if !self.horizontal.active && out_h == 0 {
            self.accum_h = 0.0;
            self.horizontal_from_thumbwheel = false;
        }

        if self.horizontal_from_thumbwheel && out_h != 0 {
            return (out_h, out_v);
        }

        self.axis_lock.filter(now_ms, out_h, out_v)
    }

    /// Immediately discard all vertical motion and residual (used when switching
    /// focus to a `Standard120` app so zero smooth frames bleed across).
    pub(crate) fn reset_vertical(&mut self) {
        self.vertical.reset();
        self.accum_v = 0.0;
        if !self.horizontal.active {
            self.axis_lock.reset();
        }
    }

    /// Immediately discard all horizontal motion and residual (used when switching
    /// focus to a `Standard120` app so zero smooth thumbwheel frames bleed across).
    pub(crate) fn reset_horizontal(&mut self) {
        self.horizontal.reset();
        self.accum_h = 0.0;
        self.horizontal_from_thumbwheel = false;
        if !self.vertical.active {
            self.axis_lock.reset();
        }
    }

    /// Immediately discard all motion and residuals on both axes.
    pub(crate) fn reset_all(&mut self) {
        self.vertical.reset();
        self.horizontal.reset();
        self.accum_v = 0.0;
        self.accum_h = 0.0;
        self.horizontal_from_thumbwheel = false;
        self.axis_lock.reset();
    }
}

fn sign_i8(v: f64) -> i8 {
    if v > 0.0 {
        1
    } else if v < 0.0 {
        -1
    } else {
        0
    }
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "clamped to i32::MIN..=i32::MAX before truncation"
)]
fn trunc_to_i32(value: f64) -> i32 {
    if !value.is_finite() {
        return 0;
    }
    value
        .trunc()
        .clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32
}

/// Fallback sleep duration when `DwmFlush` is unavailable (matches Logi Options+
/// `Sleep(10)` fallback).
#[cfg(target_os = "windows")]
const VSYNC_FALLBACK_SLEEP: Duration = Duration::from_millis(10);

/// Windows DWM VSync smooth-scroll worker owning a [`LogiSmoothEngine`].
///
/// Producer threads enqueue impulses or cancel motion in ~50 ns without waiting
/// for VBlank. While active, the dedicated thread wakes on every Windows DWM
/// VBlank (`DwmFlush`), advances the filter using measured frame duration, and
/// emits exact integer `WHEEL_DELTA` events via [`openlogi_inject::post_wheel_delta`].
/// When idle, the thread parks on its condvar at 0% CPU.
#[cfg(target_os = "windows")]
pub(crate) struct LogiVsyncWorker {
    shared: std::sync::Arc<LogiVsyncShared>,
    thread: Option<std::thread::JoinHandle<()>>,
}

#[cfg(target_os = "windows")]
struct LogiVsyncShared {
    origin: std::time::Instant,
    state: std::sync::Mutex<LogiVsyncState>,
    wake: std::sync::Condvar,
}

#[cfg(target_os = "windows")]
struct LogiVsyncState {
    engine: LogiSmoothEngine,
    shutdown: bool,
}

#[cfg(target_os = "windows")]
impl LogiVsyncWorker {
    pub(crate) fn spawn() -> std::io::Result<Self> {
        let shared = std::sync::Arc::new(LogiVsyncShared {
            origin: std::time::Instant::now(),
            state: std::sync::Mutex::new(LogiVsyncState {
                engine: LogiSmoothEngine::default(),
                shutdown: false,
            }),
            wake: std::sync::Condvar::new(),
        });
        let runner = std::sync::Arc::clone(&shared);
        let thread = std::thread::Builder::new()
            .name("fluentlogi-vsync-scroll".into())
            .spawn(move || run_vsync_loop(&runner))?;
        Ok(Self {
            shared,
            thread: Some(thread),
        })
    }

    pub(crate) fn enqueue_vertical(&self, delta_wd: f64, is_hires: bool) {
        let now_ms = self.now_ms();
        let Ok(mut state) = self.shared.state.lock() else {
            return;
        };
        let was_active = state.engine.is_active();
        state.engine.enqueue_vertical(now_ms, delta_wd, is_hires);
        if !was_active && state.engine.is_active() {
            self.shared.wake.notify_one();
        }
    }

    pub(crate) fn enqueue_horizontal(&self, delta_wd: f64, is_hires: bool) {
        let now_ms = self.now_ms();
        let Ok(mut state) = self.shared.state.lock() else {
            return;
        };
        let was_active = state.engine.is_active();
        state.engine.enqueue_horizontal(now_ms, delta_wd, is_hires);
        if !was_active && state.engine.is_active() {
            self.shared.wake.notify_one();
        }
    }

    pub(crate) fn enqueue_thumbwheel(&self, horiz_wd: f64, vert_wd: f64) {
        let now_ms = self.now_ms();
        let Ok(mut state) = self.shared.state.lock() else {
            return;
        };
        let was_active = state.engine.is_active();
        state.engine.enqueue_thumbwheel(now_ms, horiz_wd, vert_wd);
        if !was_active && state.engine.is_active() {
            self.shared.wake.notify_one();
        }
    }

    pub(crate) fn reset_vertical(&self) {
        if let Ok(mut state) = self.shared.state.lock() {
            state.engine.reset_vertical();
        }
    }

    pub(crate) fn reset_horizontal(&self) {
        if let Ok(mut state) = self.shared.state.lock() {
            state.engine.reset_horizontal();
        }
    }

    pub(crate) fn reset_all(&self) {
        if let Ok(mut state) = self.shared.state.lock() {
            state.engine.reset_all();
        }
    }

    pub(crate) fn shutdown(&mut self) {
        if let Ok(mut state) = self.shared.state.lock() {
            state.engine.reset_all();
            state.shutdown = true;
            self.shared.wake.notify_all();
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }

    fn now_ms(&self) -> f64 {
        self.shared.origin.elapsed().as_secs_f64() * 1000.0
    }
}

#[cfg(target_os = "windows")]
impl Drop for LogiVsyncWorker {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(target_os = "windows")]
fn run_vsync_loop(shared: &LogiVsyncShared) {
    let mut last_frame: Option<std::time::Instant> = None;
    loop {
        {
            let Ok(mut state) = shared.state.lock() else {
                return;
            };
            while !state.shutdown && !state.engine.is_active() {
                last_frame = None;
                let Ok(guard) = shared.wake.wait(state) else {
                    return;
                };
                state = guard;
            }
            if state.shutdown {
                return;
            }
        }

        let before_wait = std::time::Instant::now();
        wait_for_vblank();
        let now = std::time::Instant::now();
        let dt_ms = last_frame
            .map_or(REFERENCE_FRAME_MS, |prev| {
                now.saturating_duration_since(prev).as_secs_f64() * 1000.0
            })
            .clamp(1.0, 50.0);
        // Guard against tight spin loops if `DwmFlush` returns instantly on a
        // headless or disconnected display session.
        if now.saturating_duration_since(before_wait) < Duration::from_millis(1) {
            std::thread::sleep(VSYNC_FALLBACK_SLEEP);
        }
        let step_now = std::time::Instant::now();
        last_frame = Some(step_now);
        let now_ms = step_now
            .saturating_duration_since(shared.origin)
            .as_secs_f64()
            * 1000.0;

        let (dx, dy) = {
            let Ok(mut state) = shared.state.lock() else {
                return;
            };
            if state.shutdown {
                return;
            }
            state.engine.step(now_ms, dt_ms)
        };

        if dx != 0 || dy != 0 {
            openlogi_inject::post_wheel_delta(dx, dy);
        }
    }
}

#[cfg(target_os = "windows")]
#[expect(
    unsafe_code,
    reason = "DwmFlush is the Win32 DWM API for synchronizing with the display VBlank"
)]
fn wait_for_vblank() {
    // SAFETY: `DwmFlush` takes no pointers and is safe to call from any thread.
    let hr = unsafe { windows_sys::Win32::Graphics::Dwm::DwmFlush() };
    if hr != 0 {
        std::thread::sleep(VSYNC_FALLBACK_SLEEP);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drain_frames(
        engine: &mut LogiSmoothEngine,
        start_ms: f64,
        frame_ms: f64,
    ) -> Vec<(i32, i32)> {
        let mut out = Vec::new();
        let mut t = start_ms;
        for _ in 0..600 {
            if !engine.is_active() {
                break;
            }
            t += frame_ms;
            let delta = engine.step(t, frame_ms);
            if delta != (0, 0) {
                out.push(delta);
            }
        }
        out
    }

    #[test]
    fn preset_constants_match_logi_options_plus_tables() {
        assert!((LogiSmoothParams::HIGH_RES.v_min - 0.03).abs() < 1e-12);
        assert!((LogiSmoothParams::HIGH_RES.v_max - 6.0).abs() < 1e-12);
        assert!((LogiSmoothParams::HIGH_RES.alpha_min - 0.01).abs() < 1e-12);
        assert!((LogiSmoothParams::HIGH_RES.alpha_decay_cap - 0.4).abs() < 1e-12);
        assert!((LogiSmoothParams::HIGH_RES.error_norm - 1000.0).abs() < 1e-12);
        assert!((LogiSmoothParams::HIGH_RES.accel_max - 3.0).abs() < 1e-12);
        assert!((LogiSmoothParams::HIGH_RES.accel_max_speed - 1000.0).abs() < 1e-12);

        assert!((LogiSmoothParams::LOW_RES.v_min - 0.06).abs() < 1e-12);
        assert!((LogiSmoothParams::LOW_RES.v_max - 12.0).abs() < 1e-12);
        assert!((LogiSmoothParams::LOW_RES.vel_boost_k - 4.0).abs() < 1e-12);
        assert!((LogiSmoothParams::LOW_RES.max_step_scale - 0.6).abs() < 1e-12);
        assert!((LogiSmoothParams::LOW_RES.alpha_decay_cap - 0.2).abs() < 1e-12);
        assert!((LogiSmoothParams::LOW_RES.accel_max - 1.0).abs() < 1e-12);
    }

    #[test]
    fn slow_hires_scrolling_gives_precise_one_line_per_notch_without_jumps() {
        let mut engine = LogiSmoothEngine::default();
        // 8 HiRes ticks of 15 WHEEL_DELTA (= 1 full notch = 120 WHEEL_DELTA)
        // turned slowly at 150 ms per tick (speed = 100 WHEEL_DELTA/s <= 120).
        let mut t = 0.0;
        let mut total_y = 0_i32;
        let mut max_frame_y = 0_i32;
        for _ in 0..8 {
            engine.enqueue_vertical(t, 15.0, true);
            for _ in 0..9 {
                t += REFERENCE_FRAME_MS;
                let (_, dy) = engine.step(t, REFERENCE_FRAME_MS);
                total_y += dy;
                max_frame_y = max_frame_y.max(dy.abs());
            }
        }
        for (_, dy) in drain_frames(&mut engine, t, REFERENCE_FRAME_MS) {
            total_y += dy;
            max_frame_y = max_frame_y.max(dy.abs());
        }
        // Slow turning (<= 120/s) scales by 1.0 / accel_max(3.0) = ~40 WHEEL_DELTA
        // (~1 exact line instead of 3), with tiny smooth per-frame steps.
        assert!(
            (30..=42).contains(&total_y),
            "expected ~40 WHEEL_DELTA for slow 1-notch precision scroll, got {total_y}"
        );
        assert!(
            max_frame_y <= 4,
            "slow scroll emitted an unexpectedly large single-frame jump: {max_frame_y}"
        );
    }

    #[test]
    fn continuous_freespin_never_exhibits_sudden_jump_cliff() {
        let mut engine = LogiSmoothEngine::default();
        // Simulate MX Master 3S free-spin accelerating smoothly from 30 to 160
        // notches/s across 80 reports at 8 ms cadence.
        let mut t = 0.0;
        let mut next_vblank = REFERENCE_FRAME_MS;
        let mut frame_deltas = Vec::new();
        let mut total_input = 0.0;

        for step_idx in 0..80_u32 {
            // 1..=10 HiRes increments per 8 ms report (each increment = 15 WD).
            let increments = 1 + (step_idx / 10).min(8);
            let delta = f64::from(increments) * 15.0;
            total_input += delta;
            engine.enqueue_vertical(t, delta, true);
            t += 8.0;
            while next_vblank <= t {
                let (_, dy) = engine.step(next_vblank, REFERENCE_FRAME_MS);
                frame_deltas.push(dy);
                next_vblank += REFERENCE_FRAME_MS;
            }
        }
        for (_, dy) in drain_frames(&mut engine, next_vblank, REFERENCE_FRAME_MS) {
            frame_deltas.push(dy);
        }

        let total_emitted: i32 = frame_deltas.iter().sum();
        // Fast spinning reaches accel_max(3.0) / accel_max(3.0) = 1.0x travel,
        // so total emitted stays tightly bounded at <= 1.0x input (never 3x-9x!).
        assert!(
            f64::from(total_emitted) <= total_input + 1.0
                && f64::from(total_emitted) >= total_input * 0.90,
            "emitted {total_emitted} vs input {total_input}"
        );
        // Verify no sudden multi-line cliff between consecutive frames once moving.
        for pair in frame_deltas.windows(2) {
            if pair[0] >= 20 {
                assert!(
                    pair[1] <= pair[0] * 2 + 25,
                    "abrupt frame jump detected: {} -> {}",
                    pair[0],
                    pair[1]
                );
            }
        }
    }

    #[test]
    fn high_refresh_rate_matches_60hz_total_distance() {
        let run_at = |frame_ms: f64| -> (i32, usize) {
            let mut engine = LogiSmoothEngine::default();
            let mut t = 0.0;
            let mut next_vblank = frame_ms;
            let mut total = 0_i32;
            let mut frames = 0_usize;
            for _ in 0..16 {
                engine.enqueue_vertical(t, 30.0, true);
                t += 8.0;
                while next_vblank <= t {
                    let (_, dy) = engine.step(next_vblank, frame_ms);
                    if dy != 0 {
                        total += dy;
                        frames += 1;
                    }
                    next_vblank += frame_ms;
                }
            }
            for (_, dy) in drain_frames(&mut engine, next_vblank, frame_ms) {
                total += dy;
                frames += 1;
            }
            (total, frames)
        };

        let (total_60, frames_60) = run_at(1000.0 / 60.0);
        let (total_144, frames_144) = run_at(1000.0 / 144.0);
        let (total_240, frames_240) = run_at(1000.0 / 240.0);

        assert!(
            (total_60 - total_144).abs() <= 10,
            "60 Hz ({total_60}) vs 144 Hz ({total_144}) diverged"
        );
        assert!(
            (total_60 - total_240).abs() <= 15,
            "60 Hz ({total_60}) vs 240 Hz ({total_240}) diverged"
        );
        assert!(
            frames_144 > frames_60 && frames_240 >= frames_144,
            "higher refresh rates should produce finer per-VBlank frames ({frames_60}, {frames_144}, {frames_240})"
        );
    }

    #[test]
    fn sign_symmetry_and_reset_prevent_cross_window_bleed() {
        let mut up = LogiSmoothEngine::default();
        let mut down = LogiSmoothEngine::default();
        for i in 0..6 {
            let t = f64::from(i) * 8.0;
            up.enqueue_vertical(t, 30.0, true);
            down.enqueue_vertical(t, -30.0, true);
        }
        let up_frames = drain_frames(&mut up, 48.0, REFERENCE_FRAME_MS);
        let down_frames = drain_frames(&mut down, 48.0, REFERENCE_FRAME_MS);
        assert_eq!(up_frames.len(), down_frames.len());
        for (a, b) in up_frames.iter().zip(&down_frames) {
            assert_eq!(a.1, -b.1);
        }

        // Switching to a Standard120 window calls reset_vertical() and must emit 0.
        let mut engine = LogiSmoothEngine::default();
        engine.enqueue_vertical(0.0, 120.0, true);
        assert!(engine.is_active());
        engine.reset_vertical();
        assert!(!engine.is_active());
        assert_eq!(engine.step(REFERENCE_FRAME_MS, REFERENCE_FRAME_MS), (0, 0));
    }

    #[test]
    fn dominant_axis_lock_suppresses_incidental_cross_axis_scroll() {
        let mut lock = DominantAxisLock::default();
        assert_eq!(lock.filter(0.0, 0, 20), (0, 20));
        // Minor horizontal noise within 100 ms stays suppressed.
        assert_eq!(lock.filter(20.0, 8, 0), (0, 0));
        assert_eq!(lock.filter(40.0, 12, 10), (0, 10));
        // Strong horizontal (> 1.5x vertical) breaks the lock.
        assert_eq!(lock.filter(50.0, 40, 10), (40, 0));
        // After 100 ms quiet window, vertical works again immediately.
        assert_eq!(lock.filter(200.0, 0, 15), (0, 15));
    }

    #[test]
    fn thumbwheel_uses_responsive_glide_without_magspeed_spikes() {
        let mut engine = LogiSmoothEngine::default();
        let mut t = 0.0;
        let mut next_vblank = REFERENCE_FRAME_MS;
        let mut total_x = 0_i32;
        let mut max_frame_x = 0_i32;
        for _ in 0..8 {
            engine.enqueue_thumbwheel(t, 60.0, 0.0);
            t += 12.0;
            while next_vblank <= t {
                let (dx, dy) = engine.step(next_vblank, REFERENCE_FRAME_MS);
                assert_eq!(dy, 0);
                total_x += dx;
                max_frame_x = max_frame_x.max(dx.abs());
                next_vblank += REFERENCE_FRAME_MS;
            }
        }
        for (dx, dy) in drain_frames(&mut engine, next_vblank, REFERENCE_FRAME_MS) {
            assert_eq!(dy, 0);
            total_x += dx;
            max_frame_x = max_frame_x.max(dx.abs());
        }
        assert!(
            (320..=500).contains(&total_x),
            "thumbwheel total travel should stay bounded near 1x input (480), got {total_x}"
        );
        assert!(
            max_frame_x <= 120,
            "thumbwheel frame step should stay smooth without 3x spikes, got {max_frame_x}"
        );
    }

    #[test]
    fn simultaneous_thumbwheel_horizontal_is_not_dropped_by_vertical_axis_lock() {
        let mut engine = LogiSmoothEngine::default();
        engine.enqueue_vertical(0.0, 120.0, true);
        let (dx0, dy0) = engine.step(REFERENCE_FRAME_MS, REFERENCE_FRAME_MS);
        assert_eq!(dx0, 0);
        assert!(dy0 > 0, "vertical lock should now be engaged");

        // Enqueue a small horizontal thumbwheel impulse while vertical scrolling is active.
        engine.enqueue_thumbwheel(REFERENCE_FRAME_MS, 24.0, 0.0);
        engine.enqueue_vertical(REFERENCE_FRAME_MS, 60.0, true);
        let mut total_x = 0_i32;
        let mut total_y = 0_i32;
        for (dx, dy) in drain_frames(&mut engine, REFERENCE_FRAME_MS * 2.0, REFERENCE_FRAME_MS) {
            total_x += dx;
            total_y += dy;
        }
        assert!(
            total_x > 0,
            "horizontal thumbwheel scroll must not be dropped by vertical DominantAxisLock"
        );
        assert!(
            total_y > 0,
            "vertical main-wheel scroll should continue concurrently"
        );
    }
}
