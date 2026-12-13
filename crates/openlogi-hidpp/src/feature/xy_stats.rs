//! Implements HID++ `XyStats` (feature `0x2250`), on-device optical sensor
//! movement accumulators.
//!
//! Verified on MX Master 3S (`0x2250` v1):
//! - Function `0` (`getInfo`): returns `[enabled, capability_flags, ...]`.
//! - Function `1` (`setEnabled`): enables (`1`) or disables (`0`) accumulation.
//! - Function `2` (`getAndResetCounts`): atomically reads and clears four
//!   big-endian `u32` directional axis accumulators (`x_neg`, `x_pos`, `y_neg`,
//!   `y_pos`).

use openlogi_hidpp_derive::Feature;

use crate::{feature::FeatureEndpoint, protocol::v20::Hidpp20Error};

/// Implements the `XyStats` / `0x2250` feature.
#[derive(Feature)]
#[creatable(id = 0x2250, version = 0)]
pub struct XyStatsFeature {
    endpoint: FeatureEndpoint,
}

/// Current enablement and capability byte reported by `0x2250` function `0`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct XyStatsInfo {
    /// Whether the hardware XY movement counters are actively accumulating.
    pub enabled: bool,
    /// Firmware capability byte (`0x01` on MX Master 3S).
    pub capabilities: u8,
}

/// Directional optical sensor counts atomically read and cleared from `0x2250`
/// function `2`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct XyStatsCounts {
    /// Accumulated negative-X (left) sensor counts.
    pub x_neg: u32,
    /// Accumulated positive-X (right) sensor counts.
    pub x_pos: u32,
    /// Accumulated negative-Y (up) sensor counts.
    pub y_neg: u32,
    /// Accumulated positive-Y (down) sensor counts.
    pub y_pos: u32,
}

impl XyStatsCounts {
    fn from_payload(payload: &[u8; 16]) -> Self {
        Self {
            x_neg: u32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]]),
            x_pos: u32::from_be_bytes([payload[4], payload[5], payload[6], payload[7]]),
            y_neg: u32::from_be_bytes([payload[8], payload[9], payload[10], payload[11]]),
            y_pos: u32::from_be_bytes([payload[12], payload[13], payload[14], payload[15]]),
        }
    }

    /// Total absolute horizontal counts (`|dx|`).
    #[must_use]
    pub const fn total_x(self) -> u64 {
        self.x_neg as u64 + self.x_pos as u64
    }

    /// Total absolute vertical counts (`|dy|`).
    #[must_use]
    pub const fn total_y(self) -> u64 {
        self.y_neg as u64 + self.y_pos as u64
    }

    /// Whether all four directional registers read zero.
    #[must_use]
    pub const fn is_zero(self) -> bool {
        self.x_neg == 0 && self.x_pos == 0 && self.y_neg == 0 && self.y_pos == 0
    }

    /// Euclidean 2D travel in sensor counts (`sqrt(total_x^2 + total_y^2)`),
    /// rounded to the nearest integer count.
    #[must_use]
    #[expect(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "u32 pair sums fit cleanly in f64 53-bit mantissa and non-negative hypot fits u64"
    )]
    pub fn euclidean_counts(self) -> u64 {
        if self.is_zero() {
            return 0;
        }
        (self.total_x() as f64).hypot(self.total_y() as f64).round() as u64
    }
}

impl XyStatsFeature {
    /// Reads whether hardware XY movement counting is enabled and its flags.
    pub async fn get_info(&self) -> Result<XyStatsInfo, Hidpp20Error> {
        let payload = self.endpoint.call(0, [0; 3]).await?.extend_payload();
        Ok(XyStatsInfo {
            enabled: payload[0] != 0,
            capabilities: payload[1],
        })
    }

    /// Enables or disables on-chip XY movement accumulation and returns the
    /// echoed enablement flag.
    pub async fn set_enabled(&self, enabled: bool) -> Result<bool, Hidpp20Error> {
        let payload = self
            .endpoint
            .call(1, [u8::from(enabled), 0, 0])
            .await?
            .extend_payload();
        Ok(payload[0] != 0)
    }

    /// Atomically reads and clears the four 32-bit hardware XY movement
    /// accumulators.
    pub async fn get_and_reset_counts(&self) -> Result<XyStatsCounts, Hidpp20Error> {
        let payload = self.endpoint.call(2, [0; 3]).await?.extend_payload();
        Ok(XyStatsCounts::from_payload(&payload))
    }
}

#[cfg(test)]
mod tests {
    use super::XyStatsCounts;

    #[test]
    fn decodes_four_big_endian_axis_counters_and_euclidean_travel() {
        let mut payload = [0u8; 16];
        payload[0..4].copy_from_slice(&1_000u32.to_be_bytes());
        payload[4..8].copy_from_slice(&2_000u32.to_be_bytes());
        payload[8..12].copy_from_slice(&1_500u32.to_be_bytes());
        payload[12..16].copy_from_slice(&2_500u32.to_be_bytes());

        let counts = XyStatsCounts::from_payload(&payload);
        assert_eq!(counts.total_x(), 3_000);
        assert_eq!(counts.total_y(), 4_000);
        assert_eq!(counts.euclidean_counts(), 5_000);
        assert!(!counts.is_zero());
        assert!(XyStatsCounts::default().is_zero());
    }
}
