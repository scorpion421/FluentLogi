//! Read, switch tactile mode, and restore native HID reporting for HID++
//! `0x4600 Crown` rotary dials (Logitech Craft).

use std::sync::Arc;

use hidpp::{
    channel::HidppChannel,
    device::Device,
    feature::{
        CreatableFeature as _,
        crown::{
            CrownControlCapabilities, CrownFeature, CrownSensorCapabilities, RatchetMode,
            ReportingMode, SetCrownMode,
        },
    },
};
use openlogi_core::hid::{CrownState, CrownTactileMode};

use crate::SharedChannel;
use crate::backend::HidBackend;
use crate::channel::route::DeviceRoute;

use super::{HidppOperation, WriteError, classify_hidpp_error, open_feature, with_route};

const fn to_wire_ratchet(mode: CrownTactileMode) -> RatchetMode {
    match mode {
        CrownTactileMode::Ratchet => RatchetMode::Ratchet,
        CrownTactileMode::FreeSpin => RatchetMode::Free,
    }
}

fn from_wire_ratchet(mode: RatchetMode) -> CrownTactileMode {
    match mode {
        RatchetMode::Free => CrownTactileMode::FreeSpin,
        _ => CrownTactileMode::Ratchet,
    }
}

/// Read the live tactile mode and capabilities of a `0x4600 Crown` dial on `route`.
pub async fn get_crown_state(
    backend: &dyn HidBackend,
    route: &DeviceRoute,
) -> Result<CrownState, WriteError> {
    let index = route.device_index();
    with_route(backend, route, move |channel| async move {
        get_crown_state_on_channel(&channel, index).await
    })
    .await
}

/// Read the live tactile mode and capabilities of a `0x4600 Crown` dial on an
/// already-open [`SharedChannel`].
pub async fn get_crown_state_on(shared: &SharedChannel) -> Result<CrownState, WriteError> {
    get_crown_state_on_channel(shared.channel(), shared.device_index()).await
}

/// Switch the volatile tactile mode (`Ratchet` or `FreeSpin`) on `route` and
/// return the updated hardware state.
pub async fn set_crown_tactile_mode(
    backend: &dyn HidBackend,
    route: &DeviceRoute,
    mode: CrownTactileMode,
) -> Result<CrownState, WriteError> {
    let index = route.device_index();
    with_route(backend, route, move |channel| async move {
        set_crown_tactile_mode_on_channel(&channel, index, mode).await
    })
    .await
}

/// Switch the volatile tactile mode (`Ratchet` or `FreeSpin`) on an already-open
/// [`SharedChannel`] and return the updated hardware state.
pub async fn set_crown_tactile_mode_on(
    shared: &SharedChannel,
    mode: CrownTactileMode,
) -> Result<CrownState, WriteError> {
    set_crown_tactile_mode_on_channel(shared.channel(), shared.device_index(), mode).await
}

pub(crate) async fn get_crown_state_on_channel(
    channel: &Arc<HidppChannel>,
    index: u8,
) -> Result<CrownState, WriteError> {
    let mut device = Device::new(Arc::clone(channel), index)
        .await
        .map_err(|_| WriteError::DeviceUnreachable { index })?;
    let crown = open_feature::<CrownFeature>(&mut device).await?;
    read_crown_snapshot(&crown).await
}

pub(crate) async fn set_crown_tactile_mode_on_channel(
    channel: &Arc<HidppChannel>,
    index: u8,
    mode: CrownTactileMode,
) -> Result<CrownState, WriteError> {
    let mut device = Device::new(Arc::clone(channel), index)
        .await
        .map_err(|_| WriteError::DeviceUnreachable { index })?;
    let crown = open_feature::<CrownFeature>(&mut device).await?;
    crown
        .set_mode(SetCrownMode {
            diverting: None,
            ratchet_mode: Some(to_wire_ratchet(mode)),
            rotation_timeout: None,
            short_long_timeout: None,
            double_tap_speed: None,
        })
        .await
        .map_err(|e| classify_hidpp_error(e, HidppOperation::WriteCrown, CrownFeature::ID))?;
    read_crown_snapshot(&crown).await
}

async fn read_crown_snapshot(crown: &CrownFeature) -> Result<CrownState, WriteError> {
    let info = crown
        .get_info()
        .await
        .map_err(|e| classify_hidpp_error(e, HidppOperation::ReadCrown, CrownFeature::ID))?;
    let mode = crown
        .get_mode()
        .await
        .map_err(|e| classify_hidpp_error(e, HidppOperation::ReadCrown, CrownFeature::ID))?;

    Ok(CrownState {
        tactile_mode: from_wire_ratchet(mode.ratchet_mode),
        supports_ratchet_control: info
            .controls
            .contains(CrownControlCapabilities::MECHANIZED_RATCHET)
            || info.ratchets > 0,
        supports_touch_tap: info.sensors.intersects(
            CrownSensorCapabilities::TOUCH
                | CrownSensorCapabilities::TAP_GESTURE
                | CrownSensorCapabilities::DOUBLE_TAP_GESTURE,
        ),
        supports_proximity: info.sensors.contains(CrownSensorCapabilities::PROXIMITY),
        supports_press: info.controls.intersects(
            CrownControlCapabilities::BUTTON | CrownControlCapabilities::BUTTON_LONG_PRESS,
        ),
    })
}

/// Restore a diverted `0x4600 Crown` back to native [`ReportingMode::Hid`]
/// during cold-start sanitization, panic reset, or hardware factory reset.
pub(crate) async fn restore_crown_native_on_channel(
    device: &Device,
    channel: &Arc<HidppChannel>,
    index: u8,
) -> bool {
    let Ok(Some(info)) = device.root().get_feature(CrownFeature::ID).await else {
        return false;
    };
    let crown = CrownFeature::new(Arc::clone(channel), index, info.index);
    let Ok(current) = crown.get_mode().await else {
        return false;
    };
    if current.diverting == ReportingMode::Hid {
        return false;
    }
    crown
        .set_mode(SetCrownMode {
            diverting: Some(ReportingMode::Hid),
            ratchet_mode: None,
            rotation_timeout: None,
            short_long_timeout: None,
            double_tap_speed: None,
        })
        .await
        .is_ok()
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU8, Ordering};

    use super::*;
    use crate::channel::scripted::{ScriptedRawHidChannel, scripted_channel};

    const CROWN_INDEX: u8 = 0x0a;

    #[tokio::test]
    async fn reads_switches_tactile_mode_and_restores_crown_to_native_hid() -> Result<(), WriteError>
    {
        let reporting = Arc::new(AtomicU8::new(2)); // Diverted
        let ratchet = Arc::new(AtomicU8::new(2)); // Ratchet
        let rep_c = Arc::clone(&reporting);
        let rat_c = Arc::clone(&ratchet);

        let (raw, _handle) = ScriptedRawHidChannel::with_dynamic_responder(move |request| {
            if request.len() < 7 || !matches!(request[0], 0x10 | 0x11) {
                return None;
            }
            let mut payload = [0u8; 16];
            let long = match (request[2], request[3] >> 4) {
                (0x00, 0x01) => {
                    payload[0] = 4;
                    false
                }
                (0x00, 0x00) => {
                    if u16::from_be_bytes([request[4], request[5]]) == CrownFeature::ID {
                        payload[0] = CROWN_INDEX;
                    }
                    false
                }
                (CROWN_INDEX, 0x00) => {
                    // BUTTON | BUTTON_LONG_PRESS | MECHANIZED_RATCHET
                    payload[0] = 0x07;
                    // PROXIMITY | TOUCH | TAP_GESTURE | DOUBLE_TAP_GESTURE
                    payload[1] = 0x0f;
                    payload[2..4].copy_from_slice(&360u16.to_be_bytes());
                    payload[4..6].copy_from_slice(&30u16.to_be_bytes());
                    true
                }
                (CROWN_INDEX, 0x01) => {
                    payload[0] = rep_c.load(Ordering::Acquire);
                    payload[1] = rat_c.load(Ordering::Acquire);
                    payload[2] = 20;
                    payload[3] = 50;
                    payload[4] = 30;
                    true
                }
                (CROWN_INDEX, 0x02) => {
                    if request[4] != 0 {
                        rep_c.store(request[4], Ordering::Release);
                    }
                    if request[5] != 0 {
                        rat_c.store(request[5], Ordering::Release);
                    }
                    payload[..5].copy_from_slice(&request[4..9]);
                    true
                }
                _ => return None,
            };
            let mut response = vec![0u8; if long { 20 } else { 7 }];
            response[0] = if long { 0x11 } else { 0x10 };
            response[1..4].copy_from_slice(&request[1..4]);
            let len = response.len() - 4;
            response[4..].copy_from_slice(&payload[..len]);
            Some(response)
        });

        let channel = scripted_channel(raw).await;
        let initial = get_crown_state_on_channel(&channel, 0xff).await?;
        assert_eq!(initial.tactile_mode, CrownTactileMode::Ratchet);
        assert!(initial.supports_ratchet_control);
        assert!(initial.supports_touch_tap);
        assert!(initial.supports_proximity);
        assert!(initial.supports_press);

        let updated =
            set_crown_tactile_mode_on_channel(&channel, 0xff, CrownTactileMode::FreeSpin).await?;
        assert_eq!(updated.tactile_mode, CrownTactileMode::FreeSpin);

        let dev = Device::new(Arc::clone(&channel), 0xff).await.unwrap();
        assert!(restore_crown_native_on_channel(&dev, &channel, 0xff).await);
        assert_eq!(reporting.load(Ordering::Acquire), 1); // ReportingMode::Hid
        assert!(!restore_crown_native_on_channel(&dev, &channel, 0xff).await);
        Ok(())
    }
}
