//! HID++ `0x4301 SolarKeyboardDashboard` battery and ambient lux measurements
//! (`Logitech Wireless Solar Keyboard K750`).

use std::sync::Arc;
use std::time::Duration;

use hidpp::{
    channel::HidppChannel,
    device::Device,
    feature::{
        CreatableFeature as _, EmittingFeature as _,
        solar_dashboard::{SolarDashboardFeature, SolarEvent, SolarStatus},
    },
};
pub use openlogi_core::hid::{SolarDashboardStatus, SolarLightTier};
use tokio::time::timeout;

use crate::SharedChannel;
use crate::backend::HidBackend;
use crate::channel::route::DeviceRoute;

use super::{HidppOperation, WriteError, classify_hidpp_error, open_feature, with_route};

/// Timeout waiting for a scheduled `0x4301` [`SolarEvent::LightMeasure`] broadcast.
const SOLAR_REPORT_TIMEOUT: Duration = Duration::from_millis(1500);

/// Timeout for best-effort cancellation when a solar report never arrived.
const SOLAR_CANCEL_TIMEOUT: Duration = Duration::from_millis(150);

/// Read the current solar charge buffer percentage and ambient illumination (lux)
/// from the `0x4301 SolarKeyboardDashboard` feature on `route`.
pub async fn get_solar_status(
    backend: &dyn HidBackend,
    route: &DeviceRoute,
) -> Result<SolarDashboardStatus, WriteError> {
    let index = route.device_index();
    with_route(backend, route, move |channel| async move {
        measure_solar_on_channel(&channel, index, HidppOperation::ReadSolarDashboard).await
    })
    .await
}

/// Read the current solar charge buffer percentage and ambient illumination (lux)
/// on an already-open [`SharedChannel`].
pub async fn get_solar_status_on(
    shared: &SharedChannel,
) -> Result<SolarDashboardStatus, WriteError> {
    measure_solar_on_channel(
        shared.channel(),
        shared.device_index(),
        HidppOperation::ReadSolarDashboard,
    )
    .await
}

/// Trigger an on-demand ambient illumination measurement on `route` (`0x4301`)
/// and return the measured charge and lux tier.
pub async fn trigger_solar_light_check(
    backend: &dyn HidBackend,
    route: &DeviceRoute,
) -> Result<SolarDashboardStatus, WriteError> {
    let index = route.device_index();
    with_route(backend, route, move |channel| async move {
        measure_solar_on_channel(&channel, index, HidppOperation::TriggerSolarLightCheck).await
    })
    .await
}

/// Trigger an on-demand ambient illumination measurement on an already-open
/// [`SharedChannel`] (`0x4301`) and return the measured charge and lux tier.
pub async fn trigger_solar_light_check_on(
    shared: &SharedChannel,
) -> Result<SolarDashboardStatus, WriteError> {
    measure_solar_on_channel(
        shared.channel(),
        shared.device_index(),
        HidppOperation::TriggerSolarLightCheck,
    )
    .await
}

async fn measure_solar_on_channel(
    channel: &Arc<HidppChannel>,
    index: u8,
    operation: HidppOperation,
) -> Result<SolarDashboardStatus, WriteError> {
    let mut device = Device::new(Arc::clone(channel), index)
        .await
        .map_err(|_| WriteError::DeviceUnreachable { index })?;
    let feature = open_feature::<SolarDashboardFeature>(&mut device).await?;
    let rx = feature.listen();
    feature
        .set_light_measure(1, 1)
        .await
        .map_err(|e| classify_hidpp_error(e, operation, SolarDashboardFeature::ID))?;

    let mut fallback_battery: Option<SolarStatus> = None;
    let received = timeout(SOLAR_REPORT_TIMEOUT, async {
        while let Ok(event) = rx.recv().await {
            match event {
                SolarEvent::LightMeasure(status) | SolarEvent::CheckLightButton(status) => {
                    return Some(status);
                }
                SolarEvent::Battery(status) => {
                    fallback_battery = Some(status);
                }
                _ => {}
            }
        }
        None
    })
    .await;

    let status = match received {
        Ok(Some(status)) => Some(status),
        Ok(None) | Err(_) => fallback_battery,
    };

    let Some(status) = status else {
        let _ = timeout(SOLAR_CANCEL_TIMEOUT, feature.set_light_measure(0, 0)).await;
        return Err(WriteError::RequestTimedOut { operation });
    };

    Ok(SolarDashboardStatus::new(
        status.battery_level.min(100),
        status.light_level,
    ))
}

#[cfg(test)]
mod tests {
    use std::sync::OnceLock;

    use tokio::sync::mpsc;

    use super::*;
    use crate::channel::scripted::{ScriptedRawHidChannel, scripted_channel};

    const SOLAR_INDEX: u8 = 0x06;

    async fn run_solar_probe(charge: u8, lux: u16, trigger_check: bool) -> SolarDashboardStatus {
        let incoming_slot: Arc<OnceLock<mpsc::UnboundedSender<Vec<u8>>>> = Arc::new(OnceLock::new());
        let slot_clone = Arc::clone(&incoming_slot);
        let (raw, handle) = ScriptedRawHidChannel::with_dynamic_responder(move |request| {
            if request.len() < 7 || !matches!(request[0], 0x10 | 0x11) {
                return None;
            }
            let mut payload = [0u8; 3];
            match (request[2], request[3] >> 4) {
                (0x00, 0x01) => payload[0] = 4,
                (0x00, 0x00) => {
                    if u16::from_be_bytes([request[4], request[5]]) == SolarDashboardFeature::ID {
                        payload[0] = SOLAR_INDEX;
                    }
                }
                (SOLAR_INDEX, 0x00) => {
                    if request[4] > 0
                        && let Some(tx) = slot_clone.get()
                    {
                        let [lux_hi, lux_lo] = lux.to_be_bytes();
                        // Event sub_id 1 = LightMeasure, software_id 0.
                        let _ = tx.send(vec![
                            0x10,
                            request[1],
                            SOLAR_INDEX,
                            0x10,
                            charge,
                            lux_hi,
                            lux_lo,
                        ]);
                    }
                }
                _ => return None,
            }
            let mut response = vec![0x10, request[1], request[2], request[3]];
            response.extend_from_slice(&payload);
            Some(response)
        });
        let _ = incoming_slot.set(raw.incoming_sender());
        let shared = SharedChannel::new(
            scripted_channel(raw).await,
            DeviceRoute::Unifying {
                receiver_uid: "DA2699E1".into(),
                slot: 1,
            },
        );

        let status = if trigger_check {
            trigger_solar_light_check_on(&shared)
                .await
                .expect("trigger solar check succeeds")
        } else {
            get_solar_status_on(&shared)
                .await
                .expect("get solar status succeeds")
        };

        let measure_calls: Vec<[u8; 3]> = handle
            .written_reports()
            .into_iter()
            .filter(|r| r.len() >= 7 && r[2] == SOLAR_INDEX && (r[3] >> 4) == 0x00)
            .map(|r| [r[4], r[5], r[6]])
            .collect();
        assert_eq!(measure_calls, vec![[1, 1, 0]]);
        status
    }

    #[tokio::test]
    async fn reads_solar_dashboard_charge_and_classifies_lux_tiers() {
        let low = run_solar_probe(42, 25, false).await;
        assert_eq!(low.battery_percent, 42);
        assert_eq!(low.ambient_lux, 25);
        assert_eq!(low.tier, SolarLightTier::LowLight);

        let indoor = run_solar_probe(78, 125, false).await;
        assert_eq!(indoor.battery_percent, 78);
        assert_eq!(indoor.ambient_lux, 125);
        assert_eq!(indoor.tier, SolarLightTier::GoodIndoor);

        let strong = run_solar_probe(120, 380, true).await;
        assert_eq!(
            strong.battery_percent, 100,
            "out-of-range charge bytes clamp to 100"
        );
        assert_eq!(strong.ambient_lux, 380);
        assert_eq!(strong.tier, SolarLightTier::StrongCharging);
    }
}
