//! Implements HID++ `WheelStats` (feature `0x2251`), on-device MagSpeed main
//! wheel, horizontal thumbwheel, and clutch switch accumulators.
//!
//! Verified on MX Master 3S (`0x2251` v0):
//! - Function `0` (`getCapabilities`): returns `[counter_mask, main_per_rev_hi,
//!   main_per_rev_lo, thumb_per_rev_hi, thumb_per_rev_lo, ...]` (`0x0f`, `360`
//!   main-wheel pulses/rev, `120` thumbwheel pulses/rev).
//! - Function `1` (`getEnabled`): returns `[enabled, ...]`.
//! - Function `2` (`setEnabled`): enables (`1`) or disables (`0`) wheel stats
//!   accumulation (required before reading functions `3` and `4`, which return
//!   `NotAllowed` while disabled).
//! - Function `3` (`getAndResetWheelCounts`): atomically reads and clears four
//!   big-endian `u32` wheel pulse counters (`main_down`, `main_up`,
//!   `thumb_left`, `thumb_right`).
//! - Function `4` (`getAndResetSwitchCounts`): atomically reads and clears four
//!   big-endian `u32` wheel mode/clutch transition counters.

use openlogi_hidpp_derive::Feature;

use crate::{feature::FeatureEndpoint, protocol::v20::Hidpp20Error};

/// Implements the `WheelStats` / `0x2251` feature.
#[derive(Feature)]
#[creatable(id = 0x2251, version = 0)]
pub struct WheelStatsFeature {
    endpoint: FeatureEndpoint,
}

/// Capabilities and encoder resolutions reported by `0x2251` function `0`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct WheelStatsCapabilities {
    /// Bitmask of supported wheel counters (`0x0f` when main + thumbwheel are present).
    pub counter_mask: u8,
    /// Main scroll-wheel encoder pulses per full revolution (`360` on MX Master 3S).
    pub main_counts_per_revolution: u16,
    /// Horizontal thumbwheel encoder pulses per full revolution (`120` on MX Master 3S).
    pub thumb_counts_per_revolution: u16,
}

impl WheelStatsCapabilities {
    fn from_payload(payload: &[u8; 16]) -> Self {
        Self {
            counter_mask: payload[0],
            main_counts_per_revolution: u16::from_be_bytes([payload[1], payload[2]]),
            thumb_counts_per_revolution: u16::from_be_bytes([payload[3], payload[4]]),
        }
    }
}

/// Directional scroll-wheel pulse counts atomically read and cleared from
/// `0x2251` function `3`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct WheelStatsCounts {
    /// Main wheel pulses in the primary direction (down / toward user).
    pub main_down: u32,
    /// Main wheel pulses in the opposite direction (up / away from user).
    pub main_up: u32,
    /// Thumbwheel pulses in the primary direction.
    pub thumb_left: u32,
    /// Thumbwheel pulses in the opposite direction.
    pub thumb_right: u32,
}

impl WheelStatsCounts {
    fn from_payload(payload: &[u8; 16]) -> Self {
        Self {
            main_down: u32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]]),
            main_up: u32::from_be_bytes([payload[4], payload[5], payload[6], payload[7]]),
            thumb_left: u32::from_be_bytes([payload[8], payload[9], payload[10], payload[11]]),
            thumb_right: u32::from_be_bytes([payload[12], payload[13], payload[14], payload[15]]),
        }
    }

    /// Total main-wheel pulses across both rotation directions.
    #[must_use]
    pub const fn main_total(self) -> u64 {
        self.main_down as u64 + self.main_up as u64
    }

    /// Total thumbwheel pulses across both rotation directions.
    #[must_use]
    pub const fn thumb_total(self) -> u64 {
        self.thumb_left as u64 + self.thumb_right as u64
    }
}

/// Four `u32` wheel-clutch / ratchet mode transition counters read and cleared
/// from `0x2251` function `4`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct WheelSwitchCounts(pub [u32; 4]);

impl WheelSwitchCounts {
    fn from_payload(payload: &[u8; 16]) -> Self {
        Self([
            u32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]]),
            u32::from_be_bytes([payload[4], payload[5], payload[6], payload[7]]),
            u32::from_be_bytes([payload[8], payload[9], payload[10], payload[11]]),
            u32::from_be_bytes([payload[12], payload[13], payload[14], payload[15]]),
        ])
    }

    /// Sum of all ratchet / free-spin mode switch transitions reported in the
    /// register bank.
    #[must_use]
    pub const fn total(self) -> u64 {
        self.0[0] as u64 + self.0[1] as u64 + self.0[2] as u64 + self.0[3] as u64
    }
}

impl WheelStatsFeature {
    /// Reads the encoder pulses-per-revolution capabilities for main and thumb
    /// wheels.
    pub async fn get_capabilities(&self) -> Result<WheelStatsCapabilities, Hidpp20Error> {
        let payload = self.endpoint.call(0, [0; 3]).await?.extend_payload();
        Ok(WheelStatsCapabilities::from_payload(&payload))
    }

    /// Reads whether hardware wheel statistics accumulation is enabled.
    pub async fn get_enabled(&self) -> Result<bool, Hidpp20Error> {
        let payload = self.endpoint.call(1, [0; 3]).await?.extend_payload();
        Ok(payload[0] != 0)
    }

    /// Enables or disables hardware wheel statistics accumulation.
    pub async fn set_enabled(&self, enabled: bool) -> Result<bool, Hidpp20Error> {
        let payload = self
            .endpoint
            .call(2, [u8::from(enabled), 0, 0])
            .await?
            .extend_payload();
        Ok(payload[0] != 0)
    }

    /// Atomically reads and clears the main-wheel and thumbwheel pulse
    /// accumulators.
    pub async fn get_and_reset_wheel_counts(&self) -> Result<WheelStatsCounts, Hidpp20Error> {
        let payload = self.endpoint.call(3, [0; 3]).await?.extend_payload();
        Ok(WheelStatsCounts::from_payload(&payload))
    }

    /// Atomically reads and clears the SmartShift ratchet/free-spin clutch
    /// transition counters.
    pub async fn get_and_reset_switch_counts(&self) -> Result<WheelSwitchCounts, Hidpp20Error> {
        let payload = self.endpoint.call(4, [0; 3]).await?.extend_payload();
        Ok(WheelSwitchCounts::from_payload(&payload))
    }
}

#[cfg(test)]
mod tests {
    use super::{WheelStatsCapabilities, WheelStatsCounts, WheelSwitchCounts};

    #[test]
    fn decodes_mx_master_3s_wheel_stats_registers() {
        let mut cap_payload = [0u8; 16];
        cap_payload[..5].copy_from_slice(&[0x0f, 0x01, 0x68, 0x00, 0x78]);
        let caps = WheelStatsCapabilities::from_payload(&cap_payload);
        assert_eq!(caps.counter_mask, 0x0f);
        assert_eq!(caps.main_counts_per_revolution, 360);
        assert_eq!(caps.thumb_counts_per_revolution, 120);

        let wheel_payload = [
            0x00, 0x02, 0x93, 0x9e, 0x00, 0x00, 0x9d, 0xa7, 0x00, 0x00, 0x01, 0x24, 0x00, 0x00,
            0x03, 0x09,
        ];
        let wheel = WheelStatsCounts::from_payload(&wheel_payload);
        assert_eq!(wheel.main_down, 168_862);
        assert_eq!(wheel.main_up, 40_359);
        assert_eq!(wheel.main_total(), 209_221);
        assert_eq!(wheel.thumb_left, 292);
        assert_eq!(wheel.thumb_right, 777);
        assert_eq!(wheel.thumb_total(), 1_069);

        let mut switch_payload = [0u8; 16];
        switch_payload[11] = 0x0b;
        let switches = WheelSwitchCounts::from_payload(&switch_payload);
        assert_eq!(switches.total(), 11);
    }
}
