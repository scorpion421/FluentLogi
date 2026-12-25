//! Wire-format types for HID++ `0x4301 SolarKeyboardDashboard` (`Logitech K750`
//! and wireless solar keyboards) - pure data, no device I/O.

use serde::{Deserialize, Serialize};

/// Qualitative ambient illumination tier derived from a solar keyboard's lux meter.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SolarLightTier {
    /// Insufficient light to sustain charging (`0..50` lux).
    LowLight,
    /// Typical indoor lighting able to maintain charge (`50..200` lux).
    GoodIndoor,
    /// Bright indoor or daylight illumination actively charging (`>= 200` lux).
    StrongCharging,
}

impl SolarLightTier {
    /// Classify an ambient illumination reading in lux (`0..=65535`).
    #[must_use]
    pub const fn from_lux(lux: u16) -> Self {
        match lux {
            0..50 => Self::LowLight,
            50..200 => Self::GoodIndoor,
            200..=u16::MAX => Self::StrongCharging,
        }
    }
}

/// Battery charge and ambient light reading reported by HID++ `0x4301
/// SolarKeyboardDashboard`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SolarDashboardStatus {
    /// Reported solar buffer charge percentage (`0..=100`).
    pub battery_percent: u8,
    /// Measured ambient illumination in lux.
    pub ambient_lux: u16,
    /// Qualitative charging tier derived from [`Self::ambient_lux`].
    pub tier: SolarLightTier,
}

impl SolarDashboardStatus {
    /// Build a solar dashboard snapshot from `battery_percent` and `ambient_lux`,
    /// computing [`Self::tier`] via [`SolarLightTier::from_lux`].
    #[must_use]
    pub const fn new(battery_percent: u8, ambient_lux: u16) -> Self {
        Self {
            battery_percent,
            ambient_lux,
            tier: SolarLightTier::from_lux(ambient_lux),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{SolarDashboardStatus, SolarLightTier};

    #[test]
    fn classifies_lux_thresholds_into_solar_light_tiers() {
        assert_eq!(SolarLightTier::from_lux(0), SolarLightTier::LowLight);
        assert_eq!(SolarLightTier::from_lux(49), SolarLightTier::LowLight);
        assert_eq!(SolarLightTier::from_lux(50), SolarLightTier::GoodIndoor);
        assert_eq!(SolarLightTier::from_lux(199), SolarLightTier::GoodIndoor);
        assert_eq!(SolarLightTier::from_lux(200), SolarLightTier::StrongCharging);
        assert_eq!(
            SolarLightTier::from_lux(u16::MAX),
            SolarLightTier::StrongCharging
        );
    }

    #[test]
    fn solar_dashboard_status_derives_tier_and_roundtrips() {
        let status = SolarDashboardStatus::new(88, 135);
        assert_eq!(status.battery_percent, 88);
        assert_eq!(status.ambient_lux, 135);
        assert_eq!(status.tier, SolarLightTier::GoodIndoor);

        let json = serde_json::to_string(&status).expect("serialize solar status");
        let parsed: SolarDashboardStatus =
            serde_json::from_str(&json).expect("deserialize solar status");
        assert_eq!(parsed, status);
    }
}
