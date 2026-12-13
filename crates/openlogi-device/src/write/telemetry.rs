//! On-device HID++ hardware odometer and microswitch metadata harvesting
//! (`0x2250 XyStats`, `0x2251 WheelStats`, `0x2121 HiResWheel`, `0x2150
//! Thumbwheel`, and `0x1b04 ReprogControls`).

use std::collections::BTreeSet;
use std::sync::Arc;

use hidpp::{
    channel::HidppChannel,
    device::Device,
    feature::{
        CreatableFeature as _, hires_wheel::HiResWheelFeature,
        reprog_controls::ReprogControlsFeature, wheel_stats::WheelStatsFeature,
        xy_stats::XyStatsFeature,
    },
};
use openlogi_core::hid::TelemetrySwitch;

use crate::SharedChannel;
use crate::thumbwheel::{self, Thumbwheel};

use super::{WriteError, dpi::get_dpi_info_on};

/// One hardware register harvest from a mouse's on-chip telemetry counters,
/// optionally paired with static wheel geometry and switch inventory.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HarvestedHardwareStats {
    /// Euclidean optical sensor counts read and cleared from `0x2250 XyStats`.
    pub sensor_counts: u64,
    /// Active hardware DPI read from `0x2201` / `0x2202` at harvest time.
    pub active_dpi: Option<u16>,
    /// Main scroll-wheel encoder pulses read and cleared from `0x2251 WheelStats`.
    pub main_wheel_pulses: u64,
    /// Horizontal thumbwheel encoder pulses read and cleared from `0x2251 WheelStats`.
    pub thumb_wheel_pulses: u64,
    /// SmartShift clutch transitions read and cleared from `0x2251 WheelStats`.
    pub ratchet_switches: u64,
    /// Main-wheel encoder pulses per full revolution (`0` when not queried).
    pub main_wheel_counts_per_rev: u16,
    /// Thumbwheel encoder pulses per full revolution (`0` when not queried).
    pub thumb_wheel_counts_per_rev: u16,
    /// Physical main-wheel diameter in millimeters from `0x2121` (`0` when not queried).
    pub wheel_diameter_mm: u8,
    /// Physical microswitches advertised by firmware (`empty` when not queried).
    pub supported_switches: Vec<TelemetrySwitch>,
}

/// Harvests and clears the device's on-chip `0x2250` and `0x2251` telemetry
/// accumulators on an already-open [`SharedChannel`].
///
/// When `include_static_metadata` is `true`, also queries `0x2251` encoder
/// pulses-per-revolution, `0x2121` physical wheel diameter, and `0x1b04` /
/// `0x2150` switch capabilities so callers can cache static hardware geometry.
pub async fn harvest_hardware_telemetry_on(
    shared: &SharedChannel,
    include_static_metadata: bool,
) -> Result<HarvestedHardwareStats, WriteError> {
    let channel = shared.channel();
    let index = shared.device_index();
    let mut device = Device::new(Arc::clone(channel), index)
        .await
        .map_err(|_| WriteError::DeviceUnreachable { index })?;

    let active_dpi = get_dpi_info_on(shared)
        .await
        .ok()
        .map(|info| info.current.into_inner());

    let mut out = HarvestedHardwareStats {
        active_dpi,
        ..HarvestedHardwareStats::default()
    };

    harvest_xy_stats(&mut device, &mut out).await;
    harvest_wheel_stats(&mut device, include_static_metadata, &mut out).await;

    if include_static_metadata {
        probe_static_geometry_and_switches(&mut device, channel, index, &mut out).await;
    }

    Ok(out)
}

async fn harvest_xy_stats(device: &mut Device, out: &mut HarvestedHardwareStats) {
    let Ok(Some(info)) = device.root().get_feature(XyStatsFeature::ID).await else {
        return;
    };
    let xy = device.add_feature::<XyStatsFeature>(info.index);
    if let Ok(state) = xy.get_info().await
        && !state.enabled
    {
        let _ = xy.set_enabled(true).await;
    }
    if let Ok(counts) = xy.get_and_reset_counts().await {
        out.sensor_counts = counts.euclidean_counts();
    }
}

async fn harvest_wheel_stats(
    device: &mut Device,
    include_static_metadata: bool,
    out: &mut HarvestedHardwareStats,
) {
    let Ok(Some(info)) = device.root().get_feature(WheelStatsFeature::ID).await else {
        return;
    };
    let ws = device.add_feature::<WheelStatsFeature>(info.index);
    if include_static_metadata && let Ok(caps) = ws.get_capabilities().await {
        out.main_wheel_counts_per_rev = caps.main_counts_per_revolution;
        out.thumb_wheel_counts_per_rev = caps.thumb_counts_per_revolution;
    }
    if let Ok(enabled) = ws.get_enabled().await
        && !enabled
    {
        let _ = ws.set_enabled(true).await;
    }
    if let Ok(wheel) = ws.get_and_reset_wheel_counts().await {
        out.main_wheel_pulses = wheel.main_total();
        out.thumb_wheel_pulses = wheel.thumb_total();
    }
    if let Ok(switches) = ws.get_and_reset_switch_counts().await {
        out.ratchet_switches = switches.total();
    }
}

async fn probe_static_geometry_and_switches(
    device: &mut Device,
    channel: &Arc<HidppChannel>,
    index: u8,
    out: &mut HarvestedHardwareStats,
) {
    if let Ok(Some(info)) = device.root().get_feature(HiResWheelFeature::ID).await {
        let hires = device.add_feature::<HiResWheelFeature>(info.index);
        if let Ok(caps) = hires.get_wheel_capabilities().await {
            out.wheel_diameter_mm = caps.wheel_diameter;
            if out.main_wheel_counts_per_rev == 0 {
                out.main_wheel_counts_per_rev =
                    u16::from(caps.ratches_per_rotation) * u16::from(caps.multiplier);
            }
        }
    }

    let mut switches = BTreeSet::new();
    if let Ok(Some(info)) = device.root().get_feature(ReprogControlsFeature::ID).await {
        let rc = device.add_feature::<ReprogControlsFeature>(info.index);
        if let Ok(count) = rc.get_count().await {
            for row in 0..count {
                if let Ok(cid_info) = rc.get_cid_info(row).await
                    && cid_info.flags.is_mouse()
                    && (cid_info.flags.supports_analytics_key_events()
                        || cid_info.flags.is_divertable())
                    && let Some(sw) = TelemetrySwitch::from_cid(cid_info.cid.0)
                {
                    switches.insert(sw);
                }
            }
        }
    }

    if let Ok(Some(info)) = device.root().get_feature(thumbwheel::FEATURE_ID).await {
        let tw = Thumbwheel::new(Arc::clone(channel), index, info.index);
        if let Ok(tw_info) = tw.get_info().await {
            if out.thumb_wheel_counts_per_rev == 0 {
                out.thumb_wheel_counts_per_rev = tw_info.resolution.diverted_res;
            }
            if tw_info.supports_single_tap {
                switches.insert(TelemetrySwitch::ThumbwheelTap);
            }
        }
    }

    out.supported_switches = TelemetrySwitch::ALL
        .into_iter()
        .filter(|sw| switches.contains(sw))
        .collect();
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;
    use crate::DeviceRoute;
    use crate::channel::scripted::{ScriptedRawHidChannel, scripted_channel};

    fn scripted_mx_master_3s_responder() -> impl Fn(&[u8]) -> Option<Vec<u8>> + Send + Sync + 'static
    {
        let xy_enabled = Mutex::new(false);
        let wheel_enabled = Mutex::new(false);
        move |req| {
            if req.len() < 7 || !matches!(req[0], 0x10 | 0x11) {
                return None;
            }
            let mut payload = [0u8; 16];
            let mut long = true;
            match (req[2], req[3] >> 4) {
                (0x00, 0x01) => {
                    payload[..2].copy_from_slice(&[4, 5]);
                    long = false;
                }
                (0x00, 0x00) => {
                    payload[0] = match u16::from_be_bytes([req[4], req[5]]) {
                        0x2201 => 0x0a,
                        0x2250 => 0x0c,
                        0x2121 => 0x0f,
                        0x2150 => 0x10,
                        0x2251 => 0x11,
                        0x1b04 => 0x09,
                        _ => 0x00,
                    };
                    payload[2] = 1;
                    long = false;
                }
                (0x0a, 0x00) => payload[0] = 1,
                (0x0a, 0x01) => {
                    payload[..7].copy_from_slice(&[0, 0x00, 0xc8, 0xe0, 0x32, 0x1f, 0x40]);
                }
                (0x0a, 0x02) => payload[..5].copy_from_slice(&[0, 0x1f, 0x40, 0x03, 0xe8]),
                (0x0c, 0x00) => {
                    payload[..2].copy_from_slice(&[u8::from(*xy_enabled.lock().unwrap()), 1]);
                }
                (0x0c, 0x01) => {
                    let en = req[4] != 0;
                    *xy_enabled.lock().unwrap() = en;
                    payload[0] = u8::from(en);
                }
                (0x0c, 0x02) => {
                    payload[0..4].copy_from_slice(&3_000u32.to_be_bytes());
                    payload[8..12].copy_from_slice(&4_000u32.to_be_bytes());
                }
                (0x11, 0x00) => payload[..5].copy_from_slice(&[0x0f, 0x01, 0x68, 0x00, 0x78]),
                (0x11, 0x01) => payload[0] = u8::from(*wheel_enabled.lock().unwrap()),
                (0x11, 0x02) => {
                    let en = req[4] != 0;
                    *wheel_enabled.lock().unwrap() = en;
                    payload[0] = u8::from(en);
                }
                (0x11, 0x03) => {
                    payload[0..4].copy_from_slice(&720u32.to_be_bytes());
                    payload[8..12].copy_from_slice(&240u32.to_be_bytes());
                }
                (0x11, 0x04) => payload[8..12].copy_from_slice(&5u32.to_be_bytes()),
                (0x0f, 0x00) => payload[..4].copy_from_slice(&[15, 0x1c, 24, 24]),
                (0x10, 0x00) => {
                    payload[..8].copy_from_slice(&[0x00, 0x12, 0x00, 0x78, 0x00, 0x0f, 0x03, 0xe8]);
                }
                (0x09, 0x00) => payload[0] = 2,
                (0x09, 0x01) => {
                    let cid: u16 = if req[4] == 0 { 0x0050 } else { 0x0051 };
                    payload[0..2].copy_from_slice(&cid.to_be_bytes());
                    payload[4] = 0x01;
                    payload[8] = 0x04;
                }
                _ => return None,
            }
            let mut resp = vec![0u8; if long { 20 } else { 7 }];
            resp[0] = if long { 0x11 } else { 0x10 };
            resp[1..4].copy_from_slice(&req[1..4]);
            let len = resp.len() - 4;
            resp[4..].copy_from_slice(&payload[..len]);
            Some(resp)
        }
    }

    #[tokio::test]
    async fn harvests_xy_wheel_dpi_and_sensor_specific_switches_on_shared_channel() {
        let (raw, _handle) =
            ScriptedRawHidChannel::with_dynamic_responder(scripted_mx_master_3s_responder());

        let route = DeviceRoute::Bolt {
            receiver_uid: "ACDA46F1".into(),
            slot: 3,
        };
        let shared = SharedChannel::new(scripted_channel(raw).await, route);
        let stats = harvest_hardware_telemetry_on(&shared, true)
            .await
            .expect("harvest succeeds");

        assert_eq!(stats.active_dpi, Some(8_000));
        assert_eq!(stats.sensor_counts, 5_000);
        assert_eq!(stats.main_wheel_pulses, 720);
        assert_eq!(stats.thumb_wheel_pulses, 240);
        assert_eq!(stats.ratchet_switches, 5);
        assert_eq!(stats.main_wheel_counts_per_rev, 360);
        assert_eq!(stats.thumb_wheel_counts_per_rev, 120);
        assert_eq!(stats.wheel_diameter_mm, 24);
        assert_eq!(
            stats.supported_switches,
            vec![
                TelemetrySwitch::LeftClick,
                TelemetrySwitch::RightClick,
                TelemetrySwitch::ThumbwheelTap,
            ]
        );
    }
}
