//! Lock-free DFU quiescence coordination and firmware inspection target types.
//!
//! While a hardware-signed firmware DFU session is running, background
//! inventory polling, periodic battery/telemetry reads, Flow device handoffs,
//! and Smart Action hardware operations check the shared atomic `dfu_quiescent`
//! flag and yield cleanly so the DFU engine holds exclusive ownership of the
//! HID++ bus.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use openlogi_core::firmware::FirmwareTransportKind;
use openlogi_hid::DeviceRoute;
use thiserror::Error;

/// Error returned when a caller attempts to start a second concurrent DFU
/// session while another session already holds [`DfuQuiescentGuard`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("another firmware DFU session is already active")]
pub struct DfuQuiescentBusy;

/// RAII guard holding the agent's lock-free `dfu_quiescent` flag for the
/// duration of a firmware DFU or bootloader recovery session.
///
/// Acquiring the guard atomically transitions `dfu_quiescent` from `false` to
/// `true` via `compare_exchange`, rejecting concurrent DFU attempts with
/// [`DfuQuiescentBusy`]. Dropping the guard unconditionally clears the flag
/// back to `false`, even on error or task cancellation.
#[derive(Debug)]
pub struct DfuQuiescentGuard {
    flag: Arc<AtomicBool>,
}

impl DfuQuiescentGuard {
    /// Atomically acquire exclusive DFU quiescence on `flag`.
    pub fn try_acquire(flag: Arc<AtomicBool>) -> Result<Self, DfuQuiescentBusy> {
        flag.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| DfuQuiescentBusy)?;
        Ok(Self { flag })
    }

    /// Query whether `flag` currently indicates an active DFU session.
    #[must_use]
    pub fn is_active(flag: &AtomicBool) -> bool {
        flag.load(Ordering::Acquire)
    }
}

impl Drop for DfuQuiescentGuard {
    fn drop(&mut self) {
        self.flag.store(false, Ordering::Release);
    }
}

/// Metadata for one inspectable HID++ receiver or peripheral known to the
/// orchestrator, handed to the agent's firmware inspector and DFU coordinator.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "flat metadata snapshot of independent HID++ device target flags"
)]
pub struct FirmwareDeviceTarget {
    /// Stable config key (for peripherals) or synthetic receiver key.
    pub device_key: String,
    /// Human-readable device display name.
    pub device_name: String,
    /// HID++ route used to open the transport channel.
    pub route: DeviceRoute,
    /// HID++ device index (`1..=6` for paired slots, `0xff` for direct/receiver).
    pub device_index: u8,
    /// Physical transport classification.
    pub transport: FirmwareTransportKind,
    /// Whether this target is a wireless USB receiver itself.
    pub is_receiver: bool,
    /// Whether the device was online in the last inventory snapshot.
    pub online: bool,
    /// Whether the device answered as legacy HID++ 1.0.
    pub hidpp10: bool,
    /// Whether this receiver speaks the Unifying HID++ 1.0 protocol.
    pub is_unifying_receiver: bool,
    /// Latest known battery percentage (`0..=100`), if any.
    pub battery_percent: Option<u8>,
    /// Whether the device is actively charging or full on external power.
    pub charging: bool,
    /// USB / HID vendor ID for LVFS model GUID derivation (never serial/unit_id).
    pub vendor_id: u16,
    /// USB / HID product ID for LVFS model GUID derivation (never serial/unit_id).
    pub product_id: u16,
    /// Optional wireless product ID (`WPID`) for receiver-paired peripherals.
    pub wpid: Option<u16>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guard_enforces_exclusivity_and_releases_on_drop() {
        let flag = Arc::new(AtomicBool::new(false));
        assert!(!DfuQuiescentGuard::is_active(&flag));

        let guard = DfuQuiescentGuard::try_acquire(Arc::clone(&flag))
            .expect("initial DFU quiescent acquisition must succeed");
        assert!(DfuQuiescentGuard::is_active(&flag));

        let concurrent = DfuQuiescentGuard::try_acquire(Arc::clone(&flag));
        assert_eq!(concurrent.unwrap_err(), DfuQuiescentBusy);
        assert!(DfuQuiescentGuard::is_active(&flag));

        drop(guard);
        assert!(
            !DfuQuiescentGuard::is_active(&flag),
            "dropping DfuQuiescentGuard must clear dfu_quiescent"
        );

        let reacquired = DfuQuiescentGuard::try_acquire(Arc::clone(&flag))
            .expect("re-acquisition must succeed after drop");
        assert!(DfuQuiescentGuard::is_active(&flag));
        drop(reacquired);
        assert!(!DfuQuiescentGuard::is_active(&flag));
    }
}
