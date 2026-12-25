//! Cold-start orphaned-diversion sanitizer and full hardware factory reset.
//!
//! Protects against soft-bricks after an abrupt process crash or third-party
//! tool state (`0x1b04`, `0x1c00`, `0x4521`, `0x4522`, `0x2121`, `0x2150`).

use std::sync::Arc;

use hidpp::{
    channel::HidppChannel,
    device::{Device, DeviceError},
    feature::{
        CreatableFeature as _,
        disable_keys::{DisableKeysFeature, DisableableKeys},
        disable_keys_by_usage::DisableKeysByUsageFeature,
        high_res_scrolling::HighResScrollingFeature,
        hires_wheel::{HiResWheelFeature, WheelEventTarget, WheelResolution},
        persistent_remappable_action::{HostMask, PersistentRemappableActionFeature},
    },
    protocol::{
        v10::{ErrorType as Hidpp10ErrorType, Hidpp10Error},
        v20::Hidpp20Error,
    },
    register::notifications::{update_feature_flags, update_report_flags},
};
use openlogi_core::hid::HardwareResetReport;
use tracing::{debug, info};

use crate::SharedChannel;
use crate::backend::HidBackend;
use crate::channel::route::DeviceRoute;
use crate::reprog_controls::{self, CidReportingChange, ControlId, ReprogControlsV4};
use crate::thumbwheel::{self, Thumbwheel};
use crate::write_guard::NvmWriteLimiter;

use super::{WriteError, with_route};

/// Clear orphaned volatile or persistent `0x1b04` diversions and return wheels
/// (`0x2121`, `0x2150`) to native HID reporting on an already-open channel.
///
/// Optionally also unlocks `0x4521` / `0x4522` disabled keys when invoked for
/// an emergency panic reset (`unlock_disabled_keys = true`).
pub async fn sanitize_orphaned_diversions_on(
    shared: &SharedChannel,
    unlock_disabled_keys: bool,
) -> Result<u16, WriteError> {
    sanitize_orphaned_diversions_on_channel(
        shared.channel(),
        shared.device_index(),
        unlock_disabled_keys,
    )
    .await
}

/// Direct route variant of [`sanitize_orphaned_diversions_on`] for CLI rescue
/// when the background agent is not running.
pub async fn sanitize_orphaned_diversions(
    backend: &dyn HidBackend,
    route: &DeviceRoute,
    unlock_disabled_keys: bool,
) -> Result<u16, WriteError> {
    let index = route.device_index();
    with_route(backend, route, move |channel| async move {
        sanitize_orphaned_diversions_on_channel(&channel, index, unlock_disabled_keys).await
    })
    .await
}

/// Reset all mutable hardware input state on an already-open [`SharedChannel`]
/// back to factory firmware defaults:
/// - `0x1b04`: v6 `reset_all_cid_report_settings` when supported plus per-CID
///   undivert, clear `persistently_diverted`, and restore self-remap (`Read-Before-Write`).
/// - `0x1c00`: `reset_to_factory_settings(HostMask::all())`.
/// - `0x4521`: `set_disabled_keys(DisableableKeys::empty())`.
/// - `0x4522`: `enable_all_keys()`.
/// - `0x2121` & `0x2150`: native non-diverted HID wheel reporting.
pub async fn factory_reset_hardware_on(
    shared: &SharedChannel,
) -> Result<HardwareResetReport, WriteError> {
    factory_reset_hardware_on_channel(shared.channel(), shared.device_index()).await
}

/// Direct route variant of [`factory_reset_hardware_on`] for CLI rescue.
pub async fn factory_reset_hardware(
    backend: &dyn HidBackend,
    route: &DeviceRoute,
) -> Result<HardwareResetReport, WriteError> {
    let index = route.device_index();
    with_route(backend, route, move |channel| async move {
        factory_reset_hardware_on_channel(&channel, index).await
    })
    .await
}

async fn reset_hidpp10_flags(channel: &Arc<HidppChannel>, index: u8) -> Result<bool, WriteError> {
    let mut changed = false;
    match update_report_flags(channel, index, |flags| {
        flags
            .with_extra_mouse_buttons(false)
            .with_f_keys(false)
            .with_vertical_high_res(false)
    })
    .await
    {
        Ok((before, after)) => changed |= before != after,
        Err(Hidpp10Error::RegisterAccess(
            Hidpp10ErrorType::InvalidAddress
            | Hidpp10ErrorType::InvalidSubId
            | Hidpp10ErrorType::RequestUnavailable,
        )) => {}
        Err(e) => {
            return Err(super::classify_hidpp10_error(
                e,
                super::HidppOperation::WriteWheelMode,
                HiResWheelFeature::ID,
                index,
            ));
        }
    }

    match update_feature_flags(channel, index, |flags| {
        flags
            .with_special_buttons(false)
            .with_buttons_swap(false)
            .with_high_res_wheel(false)
    })
    .await
    {
        Ok((before, after)) => changed |= before != after,
        Err(Hidpp10Error::RegisterAccess(
            Hidpp10ErrorType::InvalidAddress
            | Hidpp10ErrorType::InvalidSubId
            | Hidpp10ErrorType::RequestUnavailable,
        )) => {}
        Err(e) => {
            return Err(super::classify_hidpp10_error(
                e,
                super::HidppOperation::WriteButtonSwap,
                0x2005,
                index,
            ));
        }
    }
    Ok(changed)
}

async fn sanitize_orphaned_diversions_on_channel(
    channel: &Arc<HidppChannel>,
    index: u8,
    unlock_disabled_keys: bool,
) -> Result<u16, WriteError> {
    let device = match Device::new(Arc::clone(channel), index).await {
        Ok(device) => device,
        Err(DeviceError::UnsupportedProtocolVersion) => {
            let changed = reset_hidpp10_flags(channel, index).await?;
            return Ok(u16::from(changed));
        }
        Err(_) => return Err(WriteError::DeviceUnreachable { index }),
    };

    let mut cleared = 0u16;

    if let Ok(Some((feature_id, info))) =
        reprog_controls::resolve_reprog_feature_info(&device).await
    {
        let controls =
            ReprogControlsV4::with_feature_id(Arc::clone(channel), index, info.index, feature_id);
        if let Ok(count) = controls.get_count().await {
            for row in 0..count {
                let Ok(ctrl) = controls.get_cid_info(row).await else {
                    continue;
                };
                if !ctrl.flags.is_divertable() && !ctrl.flags.is_persistently_divertable() {
                    continue;
                }
                let Ok(current) = controls.get_cid_reporting(ctrl.cid.0).await else {
                    continue;
                };
                if !current.diverted && !current.persistently_diverted && !current.raw_xy {
                    continue;
                }
                let change = CidReportingChange {
                    diverted: ctrl.flags.is_divertable().then_some(false),
                    persistently_diverted: ctrl.flags.is_persistently_divertable().then_some(false),
                    raw_xy: ctrl.flags.supports_raw_xy().then_some(false),
                    raw_wheel: ctrl.flags.supports_raw_wheel().then_some(false),
                    ..Default::default()
                };
                if controls
                    .set_cid_reporting_full(ctrl.cid.0, change)
                    .await
                    .is_ok()
                {
                    cleared = cleared.saturating_add(1);
                }
            }
        }
    }

    let _ = restore_wheels_native(&device, channel, index).await;
    let _ = super::crown::restore_crown_native_on_channel(&device, channel, index).await;
    let _ =
        super::touchpad::restore_touchpad_native_on_channel(&device, channel, index, false).await;
    if unlock_disabled_keys {
        let _ = unlock_all_disabled_keys(&device, channel, index).await;
    }

    if cleared > 0 {
        info!(
            index,
            cleared, unlock_disabled_keys, "sanitized orphaned HID++ control diversions"
        );
    }
    Ok(cleared)
}

#[expect(
    clippy::too_many_lines,
    reason = "coordinates sequential factory resets across ReprogControls, PersistentRemap, DisableKeys, ButtonSwap, Wheels, Crown, and Touchpad"
)]
async fn factory_reset_hardware_on_channel(
    channel: &Arc<HidppChannel>,
    index: u8,
) -> Result<HardwareResetReport, WriteError> {
    let device = match Device::new(Arc::clone(channel), index).await {
        Ok(device) => device,
        Err(DeviceError::UnsupportedProtocolVersion) => {
            let changed = reset_hidpp10_flags(channel, index).await?;
            return Ok(HardwareResetReport {
                wheels_restored: changed,
                ..HardwareResetReport::default()
            });
        }
        Err(_) => return Err(WriteError::DeviceUnreachable { index }),
    };

    NvmWriteLimiter::global()
        .throttle(&format!("factory-reset:{index}"))
        .await;

    let mut report = HardwareResetReport::default();

    // 1. 0x1b04 / 0x1b03 / 0x1b02 ReprogControls: try v6 bulk reset, then verify/reset each CID.
    if let Ok(Some((feature_id, info))) =
        reprog_controls::resolve_reprog_feature_info(&device).await
    {
        let controls =
            ReprogControlsV4::with_feature_id(Arc::clone(channel), index, info.index, feature_id);
        if feature_id == reprog_controls::FEATURE_ID
            && info.version >= 6
            && controls
                .get_capabilities()
                .await
                .is_ok_and(|caps| caps.reset_all_cid_report_settings)
            && let Err(error) = controls.reset_all_cid_report_settings().await
        {
            debug!(index, ?error, "v6 reset_all_cid_report_settings ignored");
        }
        if let Ok(count) = controls.get_count().await {
            for row in 0..count {
                let Ok(ctrl) = controls.get_cid_info(row).await else {
                    continue;
                };
                // Read-before-write: skip controls already at clean factory state.
                let needs_write = match controls.get_cid_reporting(ctrl.cid.0).await {
                    Ok(cur) => {
                        cur.diverted
                            || cur.persistently_diverted
                            || cur.raw_xy
                            || cur.raw_wheel
                            || cur.remap.is_some_and(|r| r != ctrl.cid)
                    }
                    Err(_) => true,
                };
                if !needs_write {
                    continue;
                }
                let change = CidReportingChange {
                    diverted: ctrl.flags.is_divertable().then_some(false),
                    persistently_diverted: ctrl.flags.is_persistently_divertable().then_some(false),
                    raw_xy: ctrl.flags.supports_raw_xy().then_some(false),
                    raw_wheel: ctrl.flags.supports_raw_wheel().then_some(false),
                    remap: Some(ControlId(ctrl.cid.0)),
                    ..Default::default()
                };
                match controls.set_cid_reporting_full(ctrl.cid.0, change).await {
                    Ok(_) => report.cids_reset = report.cids_reset.saturating_add(1),
                    Err(Hidpp20Error::Feature(kind)) => {
                        debug!(
                            index,
                            cid = format_args!("{:#06x}", ctrl.cid.0),
                            ?kind,
                            "skipping non-resettable CID during hardware factory reset"
                        );
                    }
                    Err(error) => {
                        debug!(
                            index,
                            cid = format_args!("{:#06x}", ctrl.cid.0),
                            ?error,
                            "CID reset error during hardware factory reset"
                        );
                    }
                }
            }
        }
    }

    // 2. 0x1c00 PersistentRemappableAction: factory-reset all Easy-Switch hosts.
    if let Ok(Some(info)) = device
        .root()
        .get_feature(PersistentRemappableActionFeature::ID)
        .await
    {
        let persistent =
            PersistentRemappableActionFeature::new(Arc::clone(channel), index, info.index);
        if persistent
            .reset_to_factory_settings(HostMask::all())
            .await
            .is_ok()
        {
            report.persistent_remaps_reset = true;
        }
    }

    // 3. 0x4521 DisableKeys and 0x4522 DisableKeysByUsage: unlock all keys.
    report.disable_keys_cleared = unlock_all_disabled_keys(&device, channel, index).await;

    // 4. ButtonSwap, HiResWheel, Thumbwheel, Crown, and Touchpad: restore native HID mode.
    let _ = super::button_swap::reset_button_swap_on_device(&device, channel, index).await;
    report.wheels_restored = restore_wheels_native(&device, channel, index).await
        | super::crown::restore_crown_native_on_channel(&device, channel, index).await
        | super::touchpad::restore_touchpad_native_on_channel(&device, channel, index, true).await;

    info!(index, ?report, "completed full hardware factory reset");
    Ok(report)
}

async fn unlock_all_disabled_keys(device: &Device, channel: &Arc<HidppChannel>, index: u8) -> bool {
    let mut cleared = false;
    if let Ok(Some(info)) = device.root().get_feature(DisableKeysFeature::ID).await {
        let dk = DisableKeysFeature::new(Arc::clone(channel), index, info.index);
        if dk.set_disabled_keys(DisableableKeys::empty()).await.is_ok() {
            cleared = true;
        }
    }
    if let Ok(Some(info)) = device
        .root()
        .get_feature(DisableKeysByUsageFeature::ID)
        .await
    {
        let dku = DisableKeysByUsageFeature::new(Arc::clone(channel), index, info.index);
        if dku.enable_all_keys().await.is_ok() {
            cleared = true;
        }
    }
    cleared
}

async fn restore_wheels_native(device: &Device, channel: &Arc<HidppChannel>, index: u8) -> bool {
    let mut restored = false;
    if let Ok(Some(info)) = device.root().get_feature(HiResWheelFeature::ID).await {
        let wheel = HiResWheelFeature::new(Arc::clone(channel), index, info.index);
        if let Ok(mut current) = wheel.get_wheel_mode().await {
            let needs_target_reset = current.target != WheelEventTarget::Native;
            // Over Logi Bolt, Unifying, and Lightspeed USB receivers on Windows,
            // generic mouse HID collections have no Resolution Multiplier scale
            // factor for vendor `0x2121 HiResWheel`, so leaving `High` active
            // with `Native` reporting causes 8x-12x line jumps (24-36 lines per
            // physical ratchet step). Also reset `High` -> `Low` whenever handing
            // back an orphaned `Diverted` wheel on any OS.
            let needs_resolution_reset = (needs_target_reset || cfg!(target_os = "windows"))
                && current.resolution != WheelResolution::Low;
            if needs_target_reset || needs_resolution_reset {
                current.target = WheelEventTarget::Native;
                current.resolution = WheelResolution::Low;
                if wheel.set_wheel_mode(current).await.is_ok() {
                    restored = true;
                }
            }
        }
    } else if let Ok(Some(info)) = device
        .root()
        .get_feature(HighResScrollingFeature::ID)
        .await
    {
        let wheel = HighResScrollingFeature::new(Arc::clone(channel), index, info.index);
        if let Ok(mut current) = wheel.get_wheel_mode().await
            && (current.high_resolution || current.inverted)
        {
            current.high_resolution = false;
            current.inverted = false;
            if wheel.set_wheel_mode(current).await.is_ok() {
                restored = true;
            }
        }
    }
    if let Ok(Some(info)) = device.root().get_feature(thumbwheel::FEATURE_ID).await {
        let tw = Thumbwheel::new(Arc::clone(channel), index, info.index);
        if tw.restore_native().await.is_ok_and(|changed| changed) {
            restored = true;
        }
    }
    restored
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::channel::scripted::{ScriptedRawHidChannel, scripted_channel};
    use crate::reprog_controls::{LEFT_CLICK_CID, MIDDLE_CLICK_CID};

    const REPROG_INDEX: u8 = 0x05;
    const PERSISTENT_INDEX: u8 = 0x06;
    const DISABLE_KEYS_INDEX: u8 = 0x07;
    const DISABLE_BY_USAGE_INDEX: u8 = 0x08;

    #[tokio::test]
    async fn cold_start_sanitizer_clears_orphaned_diverted_and_persistent_bits()
    -> Result<(), WriteError> {
        let (raw, handle) = ScriptedRawHidChannel::with_dynamic_responder(move |request| {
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
                    let fid = u16::from_be_bytes([request[4], request[5]]);
                    if fid == reprog_controls::FEATURE_ID {
                        payload[0] = REPROG_INDEX;
                    }
                    false
                }
                (REPROG_INDEX, 0x00) => {
                    payload[0] = 2;
                    false
                }
                (REPROG_INDEX, 0x01) => {
                    let cid = if request[4] == 0 {
                        LEFT_CLICK_CID
                    } else {
                        MIDDLE_CLICK_CID
                    };
                    let [hi, lo] = cid.to_be_bytes();
                    payload[0] = hi;
                    payload[1] = lo;
                    // DIVERTABLE (0x20) | PERSISTENTLY_DIVERTABLE (0x40)
                    payload[4] = 0x60;
                    true
                }
                (REPROG_INDEX, 0x02) => {
                    let cid = u16::from_be_bytes([request[4], request[5]]);
                    let [hi, lo] = cid.to_be_bytes();
                    payload[0] = hi;
                    payload[1] = lo;
                    // Simulate orphaned crash state on MIDDLE_CLICK: diverted + persistently_diverted.
                    payload[2] = if cid == MIDDLE_CLICK_CID { 0x05 } else { 0x00 };
                    true
                }
                (REPROG_INDEX, 0x03) => {
                    payload[..6].copy_from_slice(&request[4..10]);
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
        let cleared = sanitize_orphaned_diversions_on_channel(&channel, 0xff, false).await?;
        assert_eq!(cleared, 1);

        let writes: Vec<(u16, u8)> = handle
            .written_reports()
            .into_iter()
            .filter(|r| r.len() >= 10 && r[2] == REPROG_INDEX && (r[3] >> 4) == 0x03)
            .map(|r| (u16::from_be_bytes([r[4], r[5]]), r[6]))
            .collect();
        // Only MIDDLE_CLICK had orphaned bits; flags 0x0A = dValid(0x02) + persistValid(0x08) with values 0.
        assert_eq!(writes, vec![(MIDDLE_CLICK_CID, 0x0a)]);
        Ok(())
    }

    #[tokio::test]
    async fn factory_reset_clears_reprog_persistent_and_disabled_keys() -> Result<(), WriteError> {
        let (raw, handle) = ScriptedRawHidChannel::with_dynamic_responder(move |request| {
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
                    let fid = u16::from_be_bytes([request[4], request[5]]);
                    match fid {
                        reprog_controls::FEATURE_ID => {
                            payload[0] = REPROG_INDEX;
                            payload[2] = 6; // v6
                        }
                        PersistentRemappableActionFeature::ID => payload[0] = PERSISTENT_INDEX,
                        DisableKeysFeature::ID => payload[0] = DISABLE_KEYS_INDEX,
                        DisableKeysByUsageFeature::ID => payload[0] = DISABLE_BY_USAGE_INDEX,
                        _ => {}
                    }
                    false
                }
                (REPROG_INDEX, 0x04) => {
                    payload[0] = 1; // reset_all_cid_report_settings supported
                    false
                }
                (REPROG_INDEX, 0x05)
                | (PERSISTENT_INDEX, 0x06)
                | (DISABLE_KEYS_INDEX, 0x02)
                | (DISABLE_BY_USAGE_INDEX, 0x03) => false,
                (REPROG_INDEX, 0x00) => {
                    payload[0] = 1;
                    false
                }
                (REPROG_INDEX, 0x01) => {
                    let [hi, lo] = MIDDLE_CLICK_CID.to_be_bytes();
                    payload[0] = hi;
                    payload[1] = lo;
                    payload[4] = 0x20;
                    true
                }
                (REPROG_INDEX, 0x02) => {
                    let [hi, lo] = MIDDLE_CLICK_CID.to_be_bytes();
                    payload[0] = hi;
                    payload[1] = lo;
                    payload[2] = 0x01; // diverted
                    true
                }
                (REPROG_INDEX, 0x03) => true,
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
        let report = factory_reset_hardware_on_channel(&channel, 0xff).await?;
        assert_eq!(report.cids_reset, 1);
        assert!(report.persistent_remaps_reset);
        assert!(report.disable_keys_cleared);
        assert!(
            handle
                .written_reports()
                .iter()
                .any(|r| r.len() >= 4 && r[2] == PERSISTENT_INDEX && (r[3] >> 4) == 0x06)
        );
        assert!(
            handle
                .written_reports()
                .iter()
                .any(|r| r.len() >= 4 && r[2] == DISABLE_BY_USAGE_INDEX && (r[3] >> 4) == 0x03)
        );
        Ok(())
    }

    #[tokio::test]
    async fn restore_wheels_resets_diverted_and_windows_high_res_wheel_to_native_low()
    -> Result<(), WriteError> {
        const HIRES_WHEEL_INDEX: u8 = 0x09;

        // Test both orphaned `Diverted | High` (0x03) and, on Windows, a wheel
        // previously stranded in `Native | High` (0x02). Both must be written
        // back to `Native | Low` (bits 0..=1 cleared) while preserving invert
        // (0x04) and firmware-owned upper bits (0x80).
        let modes_to_heal: &[u8] = if cfg!(target_os = "windows") {
            &[0x87, 0x86]
        } else {
            &[0x87]
        };

        for &initial_mode in modes_to_heal {
            let (raw, handle) = ScriptedRawHidChannel::with_dynamic_responder(move |request| {
                if request.len() < 7 || !matches!(request[0], 0x10 | 0x11) {
                    return None;
                }
                let mut payload = [0u8; 16];
                match (request[2], request[3] >> 4) {
                    (0x00, 0x01) => payload[0] = 4,
                    (0x00, 0x00) => {
                        if u16::from_be_bytes([request[4], request[5]]) == HiResWheelFeature::ID {
                            payload[0] = HIRES_WHEEL_INDEX;
                        }
                    }
                    // getWheelMode -> initial_mode
                    (HIRES_WHEEL_INDEX, 0x01) => payload[0] = initial_mode,
                    // setWheelMode -> echo written mode byte
                    (HIRES_WHEEL_INDEX, 0x02) => payload[0] = request[4],
                    _ => return None,
                }
                let mut response = vec![0u8; 7];
                response[0] = 0x10;
                response[1..4].copy_from_slice(&request[1..4]);
                response[4..7].copy_from_slice(&payload[..3]);
                Some(response)
            });

            let channel = scripted_channel(raw).await;
            sanitize_orphaned_diversions_on_channel(&channel, 0xff, false).await?;

            let wheel_writes: Vec<u8> = handle
                .written_reports()
                .into_iter()
                .filter(|r| r.len() >= 5 && r[2] == HIRES_WHEEL_INDEX && (r[3] >> 4) == 0x02)
                .map(|r| r[4])
                .collect();
            // 0x87 / 0x86 with target(0x01) and resolution(0x02) cleared -> 0x84.
            assert_eq!(
                wheel_writes,
                vec![0x84],
                "initial mode {initial_mode:#04x} must normalize to Native + Low (0x84)"
            );
        }
        Ok(())
    }
}
