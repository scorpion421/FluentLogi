//! Protocol-level safety firewall and non-volatile memory (`NVM`) write
//! limiter for HID++ devices.
//!
//! Every write path in `openlogi-device` passes through this module so that:
//! 1. Firmware update (`DFU` `0x00c0..=0x00d3`), hidden manufacturing, and
//!    engineering features can NEVER be written by any code in FluentLogi.
//! 2. `0x1b04` `persistently_diverted = true` is structurally forbidden (keys
//!    never go silent on BIOS/login screens or without a running agent).
//! 3. Non-volatile `EEPROM` / flash writes (`0x1b04` remap, `0x1c00`, `0x1815`,
//!    `0x1982`) are rate-limited to at most one write per `500 ms` per device.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use hidpp::feature::FeatureType;
use openlogi_core::hid::WriteError;

use crate::reprog_controls::CidReportingChange;

/// Minimum interval between consecutive non-volatile memory (`NVM`) writes to
/// the same device route, preventing EEPROM/flash wear from rapid UI clicks.
pub const NVM_WRITE_MIN_INTERVAL: Duration = Duration::from_millis(500);

/// Explicitly audited reverse-engineered end-user features that Logitech
/// firmware marks with `FeatureType::HIDDEN` on some models (`MX Master 3S/4`, `Spotlight`).
const AUDITED_HIDDEN_END_USER_FEATURES: [u16; 5] = [
    0x19b0, // HapticFeedback (MX Master 4)
    0x19c0, // ForceSensingButton (MX Master 4)
    0x1a01, // Sensor3D (Spotlight volatile air-mouse gyro; gated to func <= 0x01)
    0x2250, // XyStats (local optical odometer)
    0x2251, // WheelStats (local wheel revolution odometer)
];

/// Reject writes to DFU/bootloader registers, hidden manufacturing registers,
/// or engineering features before any HID++ packet leaves the host.
pub fn assert_writable_feature(
    feature_id: u16,
    feature_type: Option<FeatureType>,
) -> Result<(), WriteError> {
    if is_forbidden_feature_id(feature_id) {
        return Err(WriteError::ForbiddenFeature { feature_id });
    }
    if let Some(typ) = feature_type {
        if typ.contains(FeatureType::ENGINEERING) {
            return Err(WriteError::ForbiddenFeature { feature_id });
        }
        if typ.contains(FeatureType::HIDDEN)
            && !AUDITED_HIDDEN_END_USER_FEATURES.contains(&feature_id)
        {
            return Err(WriteError::ForbiddenFeature { feature_id });
        }
    }
    Ok(())
}

/// Reject forbidden features and enforce per-feature function-ID whitelists
/// (specifically restricting `0x1a01 Sensor3D` to volatile read/reporting
/// functions `<= 0x01` and blocking calibration/flash functions `>= 0x02`).
pub fn assert_writable_feature_function(
    feature_id: u16,
    feature_type: Option<FeatureType>,
    function_id: u8,
) -> Result<(), WriteError> {
    assert_writable_feature(feature_id, feature_type)?;
    if feature_id == hidpp::feature::sensor_3d::FEATURE_ID
        && !hidpp::feature::sensor_3d::is_volatile_safe_function(function_id)
    {
        return Err(WriteError::ForbiddenFeature { feature_id });
    }
    Ok(())
}

/// Whether `feature_id` lies in a permanently blocked DFU, bootloader,
/// manufacturing, or RF calibration range.
#[must_use]
pub const fn is_forbidden_feature_id(feature_id: u16) -> bool {
    matches!(
        feature_id,
        0x00c0..=0x00d3 // DFU / DFUControl / DFUControlSigned / DFUControlBolt / DfuResumable
            | 0x1800..=0x1807 // GenericTest / Manufacturing / RFTest
            | 0x1830..=0x18b0 // PowerModes / Manufacturing / Compliance
            | 0x1e00..=0x1eff // EnableHidden / Manufacturing engineering bank
            | 0x9000..=0x9fff // Sensor / RF calibration registers
    )
}

/// Reject any `0x1b04 setCidReporting` payload that attempts to enable
/// persistent diversion (`persistently_diverted = Some(true)`).
pub fn assert_no_persistent_diversion(
    cid: u16,
    change: &CidReportingChange,
) -> Result<(), WriteError> {
    if change.persistently_diverted == Some(true) {
        return Err(WriteError::PersistentDiversionForbidden { cid });
    }
    Ok(())
}

/// Per-device `NVM` write rate limiter enforcing [`NVM_WRITE_MIN_INTERVAL`].
#[derive(Default)]
pub struct NvmWriteLimiter {
    last_writes: Mutex<HashMap<String, Instant>>,
}

impl NvmWriteLimiter {
    /// Return the process-global `NVM` write limiter shared across write paths.
    #[must_use]
    pub fn global() -> &'static Self {
        static INSTANCE: OnceLock<NvmWriteLimiter> = OnceLock::new();
        INSTANCE.get_or_init(Self::default)
    }

    /// Compute how long the caller should wait before issuing an `NVM` write
    /// for `device_key`, recording the new write timestamp immediately.
    #[must_use]
    pub fn reserve_delay(&self, device_key: &str, now: Instant) -> Duration {
        let Ok(mut guard) = self.last_writes.lock() else {
            return Duration::ZERO;
        };
        let delay = guard.get(device_key).map_or(Duration::ZERO, |prev| {
            NVM_WRITE_MIN_INTERVAL.saturating_sub(now.saturating_duration_since(*prev))
        });
        guard.insert(device_key.to_string(), now + delay);
        delay
    }

    /// Asynchronously wait if needed so consecutive `NVM` writes to
    /// `device_key` are spaced by at least [`NVM_WRITE_MIN_INTERVAL`].
    pub async fn throttle(&self, device_key: &str) {
        let delay = self.reserve_delay(device_key, Instant::now());
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn firewall_unconditionally_blocks_all_dfu_hidden_and_engineering_features() {
        for dfu in 0x00c0..=0x00d3 {
            assert_eq!(
                assert_writable_feature(dfu, Some(FeatureType::empty())),
                Err(WriteError::ForbiddenFeature { feature_id: dfu }),
                "DFU feature {dfu:#06x} must be unconditionally blocked"
            );
        }
        for hidden_bank in [0x1802, 0x1861, 0x1e00, 0x1eb0, 0x9000, 0x9300] {
            assert_eq!(
                assert_writable_feature(hidden_bank, None),
                Err(WriteError::ForbiddenFeature {
                    feature_id: hidden_bank
                }),
                "manufacturing register {hidden_bank:#06x} must be blocked"
            );
        }
        assert_eq!(
            assert_writable_feature(0x1b04, Some(FeatureType::ENGINEERING)),
            Err(WriteError::ForbiddenFeature { feature_id: 0x1b04 })
        );
        assert_eq!(
            assert_writable_feature(0x4521, Some(FeatureType::HIDDEN)),
            Err(WriteError::ForbiddenFeature { feature_id: 0x4521 })
        );
        // Audited end-user features stay permitted.
        assert_eq!(
            assert_writable_feature(0x1b04, Some(FeatureType::empty())),
            Ok(())
        );
        assert_eq!(
            assert_writable_feature(0x19b0, Some(FeatureType::HIDDEN)),
            Ok(())
        );
        assert_eq!(
            assert_writable_feature(0x2250, Some(FeatureType::HIDDEN)),
            Ok(())
        );
    }

    #[test]
    fn firewall_rejects_persistent_diversion_writes() {
        let bad = CidReportingChange {
            persistently_diverted: Some(true),
            ..Default::default()
        };
        assert_eq!(
            assert_no_persistent_diversion(0x0117, &bad),
            Err(WriteError::PersistentDiversionForbidden { cid: 0x0117 })
        );
        let clear = CidReportingChange {
            diverted: Some(false),
            persistently_diverted: Some(false),
            ..Default::default()
        };
        assert_eq!(assert_no_persistent_diversion(0x0117, &clear), Ok(()));
    }

    #[test]
    fn nvm_limiter_spaces_back_to_back_writes() {
        let limiter = NvmWriteLimiter::default();
        let t0 = Instant::now();
        assert_eq!(limiter.reserve_delay("dev-a", t0), Duration::ZERO);
        let d1 = limiter.reserve_delay("dev-a", t0 + Duration::from_millis(100));
        assert_eq!(d1, Duration::from_millis(400));
        // Independent devices do not block each other.
        assert_eq!(limiter.reserve_delay("dev-b", t0), Duration::ZERO);
    }

    #[test]
    fn firewall_allows_only_volatile_safe_sensor_3d_functions() {
        for typ in [Some(FeatureType::empty()), Some(FeatureType::HIDDEN), None] {
            assert_eq!(assert_writable_feature_function(0x1a01, typ, 0x00), Ok(()));
            assert_eq!(assert_writable_feature_function(0x1a01, typ, 0x01), Ok(()));
            for forbidden_fn in 0x02..=0x0f {
                assert_eq!(
                    assert_writable_feature_function(0x1a01, typ, forbidden_fn),
                    Err(WriteError::ForbiddenFeature { feature_id: 0x1a01 }),
                    "0x1a01 function {forbidden_fn:#04x} must be blocked"
                );
            }
        }
        assert_eq!(
            assert_writable_feature_function(0x1a01, Some(FeatureType::ENGINEERING), 0x01),
            Err(WriteError::ForbiddenFeature { feature_id: 0x1a01 })
        );
    }
}
