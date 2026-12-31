//! Volatile HID++ `0x1a01 Sensor3D` presenter air-mouse session (`Spotlight`).
//!
//! Enables `Sensor3dFeature::set_reporting(true)` only while [`openlogi_core::binding::Action::PresenterAirMouse`]
//! is held, scales 3-axis gyroscope angular velocity samples with a `180`-unit
//! noise deadzone into smooth relative `(dx, dy)` cursor deltas, and guarantees
//! `Sensor3dFeature::set_reporting(false)` on release, cancellation, channel
//! disconnect, panic reset, or agent shutdown.

use std::sync::Arc;
use std::time::Duration;

use hidpp::{
    device::Device,
    feature::{
        CreatableFeature as _, EmittingFeature as _,
        sensor_3d::{FN_SET_REPORTING, RawXyzReport, Sensor3dEvent, Sensor3dFeature},
    },
};
use tokio::sync::watch;
use tracing::{debug, info};

use crate::SharedChannel;

/// Noise deadzone in raw signed 16-bit gyroscope units (`|g| < 180` -> `0`).
pub const AIR_MOUSE_GYRO_DEADZONE: i16 = 180;

/// Default divisor converting deadzone-compensated raw gyroscope units into
/// fractional screen pixels per sample.
pub const DEFAULT_AIR_MOUSE_DIVISOR: f32 = 56.0;

/// Maximum per-report cursor step in pixels along each axis.
const MAX_STEP_PX: f32 = 120.0;

/// Timeout bounding volatile `set_reporting(true/false)` HID++ calls so
/// teardown never hangs on an unplugged or sleeping presenter remote.
const SET_REPORTING_TIMEOUT: Duration = Duration::from_millis(750);

/// Subtract [`AIR_MOUSE_GYRO_DEADZONE`] sign-preservingly, clamping samples
/// inside `(-180, 180)` to `0` so resting sensor jitter never drifts the cursor.
#[must_use]
pub fn apply_gyro_deadzone(sample: i16) -> i32 {
    let val = i32::from(sample);
    let dz = i32::from(AIR_MOUSE_GYRO_DEADZONE);
    if val.abs() < dz {
        0
    } else if val > 0 {
        val - dz
    } else {
        val + dz
    }
}

/// Stateful sub-pixel scaler turning `0x1a01` [`RawXyzReport`] gyroscope frames
/// into smooth integer `(dx, dy)` cursor deltas.
#[derive(Clone, Copy, Debug)]
pub struct AirMouseScaler {
    divisor: f32,
    residual_x: f32,
    residual_y: f32,
}

impl Default for AirMouseScaler {
    fn default() -> Self {
        Self::new()
    }
}

impl AirMouseScaler {
    /// Construct a scaler with [`DEFAULT_AIR_MOUSE_DIVISOR`].
    #[must_use]
    pub const fn new() -> Self {
        Self {
            divisor: DEFAULT_AIR_MOUSE_DIVISOR,
            residual_x: 0.0,
            residual_y: 0.0,
        }
    }

    /// Construct a scaler with a custom positive `divisor` (smaller = faster cursor).
    #[must_use]
    pub const fn with_divisor(divisor: f32) -> Self {
        let safe = if divisor > 1.0 {
            divisor
        } else {
            DEFAULT_AIR_MOUSE_DIVISOR
        };
        Self {
            divisor: safe,
            residual_x: 0.0,
            residual_y: 0.0,
        }
    }

    /// Clear retained sub-pixel remainder.
    pub const fn reset(&mut self) {
        self.residual_x = 0.0;
        self.residual_y = 0.0;
    }

    /// Convert one [`RawXyzReport`] into integer `(dx, dy)` relative cursor pixels.
    ///
    /// Uses yaw (`-gz`) for horizontal pointer motion and pitch (`-gx`) for
    /// vertical pointer motion, matching right-hand Spotlight orientation.
    #[must_use]
    pub fn scale(&mut self, report: RawXyzReport) -> (i32, i32) {
        let yaw = -apply_gyro_deadzone(report.gz);
        let pitch = -apply_gyro_deadzone(report.gx);
        let dx = Self::step_axis(&mut self.residual_x, yaw, self.divisor);
        let dy = Self::step_axis(&mut self.residual_y, pitch, self.divisor);
        (dx, dy)
    }

    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_precision_loss,
        reason = "clamped to [-MAX_STEP_PX, MAX_STEP_PX] before truncating to i32"
    )]
    fn step_axis(residual: &mut f32, deadzoned: i32, divisor: f32) -> i32 {
        if deadzoned == 0 {
            *residual = 0.0;
            return 0;
        }
        let mag = (deadzoned.abs() as f32) / divisor;
        // Gentle non-linear boost for deliberate fast sweeps while keeping fine aiming linear.
        let boosted = mag.mul_add(1.0 + (mag * 0.03).min(1.5), 0.0);
        let signed = if deadzoned > 0 { boosted } else { -boosted };
        let exact = (*residual + signed).clamp(-MAX_STEP_PX, MAX_STEP_PX);
        let out = exact.trunc() as i32;
        *residual = exact - (out as f32);
        out
    }
}

/// Enable volatile `0x1a01 Sensor3D` reporting on `shared`, stream scaled
/// `(dx, dy)` cursor steps to `on_delta`, and unconditionally restore
/// `set_reporting(false)` when `stop` becomes `true` or the channel closes.
pub async fn run_sensor_3d_air_mouse_session<F>(
    shared: SharedChannel,
    mut stop: watch::Receiver<bool>,
    mut on_delta: F,
) where
    F: FnMut(i32, i32) + Send,
{
    let index = shared.device_index();
    let Ok(device) = Device::new(Arc::clone(shared.channel()), index).await else {
        return;
    };
    let Ok(Some(info)) = device.root().get_feature(Sensor3dFeature::ID).await else {
        return;
    };
    if crate::write_guard::assert_writable_feature_function(
        Sensor3dFeature::ID,
        Some(info.typ),
        FN_SET_REPORTING,
    )
    .is_err()
    {
        return;
    }

    let sensor = Sensor3dFeature::new(Arc::clone(shared.channel()), index, info.index);
    if *stop.borrow() {
        let _ = tokio::time::timeout(SET_REPORTING_TIMEOUT, sensor.set_reporting(false)).await;
        return;
    }

    let events = sensor.listen();
    match tokio::time::timeout(SET_REPORTING_TIMEOUT, sensor.set_reporting(true)).await {
        Ok(Ok(())) => {
            info!(index, "armed volatile 0x1a01 Sensor3D air-mouse session");
        }
        Ok(Err(error)) => {
            debug!(index, ?error, "0x1a01 set_reporting(true) refused");
            return;
        }
        Err(_) => {
            debug!(index, "0x1a01 set_reporting(true) timed out");
            let _ = tokio::time::timeout(SET_REPORTING_TIMEOUT, sensor.set_reporting(false)).await;
            return;
        }
    }

    let mut scaler = AirMouseScaler::new();
    loop {
        if *stop.borrow() {
            break;
        }
        tokio::select! {
            biased;
            changed = stop.changed() => {
                if changed.is_err() || *stop.borrow() {
                    break;
                }
            }
            event = events.recv() => {
                match event {
                    Ok(Sensor3dEvent::RawXyz(report)) => {
                        let (dx, dy) = scaler.scale(report);
                        if dx != 0 || dy != 0 {
                            on_delta(dx, dy);
                        }
                    }
                    Ok(Sensor3dEvent::Other { .. }) => {}
                    Err(_) => break,
                }
            }
        }
    }

    let _ = tokio::time::timeout(SET_REPORTING_TIMEOUT, sensor.set_reporting(false)).await;
    debug!(index, "disarmed volatile 0x1a01 Sensor3D air-mouse session");
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use hidpp::feature::sensor_3d::RawXyzReport;
    use tokio::sync::watch;

    use super::{
        AIR_MOUSE_GYRO_DEADZONE, AirMouseScaler, apply_gyro_deadzone,
        run_sensor_3d_air_mouse_session,
    };
    use crate::channel::scripted::{ScriptedRawHidChannel, scripted_channel};
    use crate::{DeviceRoute, SharedChannel};

    #[test]
    fn gyro_deadzone_suppresses_resting_noise_below_180_units() {
        assert_eq!(AIR_MOUSE_GYRO_DEADZONE, 180);
        for noisy in [-179_i16, -100, -1, 0, 1, 95, 179] {
            assert_eq!(apply_gyro_deadzone(noisy), 0, "sample {noisy} must zero");
        }
        assert_eq!(apply_gyro_deadzone(180), 0);
        assert_eq!(apply_gyro_deadzone(-180), 0);
        assert_eq!(apply_gyro_deadzone(236), 56);
        assert_eq!(apply_gyro_deadzone(-236), -56);

        let mut scaler = AirMouseScaler::new();
        assert_eq!(
            scaler.scale(RawXyzReport {
                gx: 175,
                gy: -179,
                gz: -170,
                ax: 0,
                ay: 0,
                az: 0,
            }),
            (0, 0)
        );
        // Rightward wrist yaw (gz = -460 -> deadzoned yaw = +280) and upward pitch
        // (gx = 460 -> deadzoned pitch = -280) produce positive dx and negative dy.
        let (dx, dy) = scaler.scale(RawXyzReport {
            gx: 460,
            gy: 0,
            gz: -460,
            ax: 0,
            ay: 0,
            az: 0,
        });
        assert!(dx > 0, "expected positive rightward dx, got {dx}");
        assert!(dy < 0, "expected negative upward dy, got {dy}");
    }

    #[tokio::test]
    async fn air_mouse_session_enables_streams_and_guarantees_disable_on_stop() {
        // Feature 0x1a01 mapped to runtime index 0x05 on direct slot 0xff.
        let (raw, handle) = ScriptedRawHidChannel::with_dynamic_responder(|req| {
            let mut resp = vec![0u8; 20];
            resp[0] = 0x11;
            resp[1] = req[1];
            resp[2] = req[2];
            resp[3] = req[3];
            match (req[2], req[3] >> 4) {
                (0x00, 0x01) => {
                    resp[4] = 4;
                    resp[5] = 2;
                }
                (0x00, 0x00) => {
                    let feat = u16::from_be_bytes([req[4], req[5]]);
                    if feat == 0x1a01 {
                        resp[4] = 0x05;
                    }
                }
                (0x05, 0x01) => {
                    resp[4] = req[4];
                }
                _ => {}
            }
            Some(resp)
        });
        let incoming_tx = raw.incoming_sender();
        let channel = scripted_channel(raw).await;
        let shared = SharedChannel::new(
            channel,
            DeviceRoute::Direct {
                vendor_id: 0x046d,
                product_id: 0xc53e,
            },
        );
        let (stop_tx, stop_rx) = watch::channel(false);
        let deltas = Arc::new(Mutex::new(Vec::new()));
        let deltas_sink = Arc::clone(&deltas);

        let task = tokio::spawn(async move {
            run_sensor_3d_air_mouse_session(shared, stop_rx, move |dx, dy| {
                deltas_sink.lock().expect("deltas lock").push((dx, dy));
            })
            .await;
        });

        // Wait until set_reporting(true) lands.
        for _ in 0..50 {
            let enabled_seen = handle
                .written_reports()
                .iter()
                .any(|r| r.get(2) == Some(&0x05) && (r[3] >> 4) == 0x01 && r.get(4) == Some(&0x01));
            if enabled_seen {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }

        // Push one below-deadzone frame (ignored) and one above-deadzone frame.
        let mut quiet = [0u8; 20];
        quiet[0] = 0x11;
        quiet[1] = 0xff;
        quiet[2] = 0x05;
        quiet[4..6].copy_from_slice(&120_i16.to_be_bytes());
        quiet[8..10].copy_from_slice(&(-150_i16).to_be_bytes());
        incoming_tx
            .send(quiet.to_vec())
            .expect("send below-deadzone frame");

        let mut active = [0u8; 20];
        active[0] = 0x11;
        active[1] = 0xff;
        active[2] = 0x05;
        active[4..6].copy_from_slice(&(-400_i16).to_be_bytes()); // gx
        active[8..10].copy_from_slice(&(-500_i16).to_be_bytes()); // gz
        incoming_tx
            .send(active.to_vec())
            .expect("send active gyro frame");

        for _ in 0..50 {
            if !deltas.lock().expect("deltas lock").is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }

        stop_tx.send_replace(true);
        task.await.expect("air-mouse task completes cleanly");

        let recorded = deltas.lock().expect("deltas lock").clone();
        assert_eq!(recorded.len(), 1);
        assert!(recorded[0].0 > 0 && recorded[0].1 > 0);

        let reporting_writes: Vec<u8> = handle
            .written_reports()
            .into_iter()
            .filter(|r| r.get(2) == Some(&0x05) && (r[3] >> 4) == 0x01)
            .map(|r| r[4])
            .collect();
        assert_eq!(
            reporting_writes,
            vec![0x01, 0x00],
            "session must enable reporting once and guarantee set_reporting(false) on teardown"
        );
    }
}
