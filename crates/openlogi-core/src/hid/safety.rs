//! Wire-safe DTOs for hardware factory reset and `0x1c00` persistent EEPROM
//! remap inspection/cleanup.

use serde::{Deserialize, Serialize};

/// Outcome of a full device hardware factory reset (`0x1b04`, `0x1c00`,
/// `0x4521`, `0x4522`, `0x2121`, `0x2150`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HardwareResetReport {
    /// Number of `0x1b04` controls undiverted or restored to default remap.
    pub cids_reset: u16,
    /// Whether `0x1c00` onboard EEPROM host remaps were reset to factory.
    pub persistent_remaps_reset: bool,
    /// Whether `0x4521` / `0x4522` disabled keys were re-enabled.
    pub disable_keys_cleared: bool,
    /// Whether `0x2121` / `0x2150` wheels were returned to native HID reporting.
    pub wheels_restored: bool,
}

/// One active non-default remap stored in a device's `0x1c00` EEPROM table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersistentRemapEntry {
    /// Zero-based Easy-Switch host slot (`0` = Host 1).
    pub host: u8,
    /// Firmware `0x1b04` control ID that is remapped on this host slot.
    pub cid: u16,
    /// Human-readable summary of the stored persistent action.
    pub action_summary: String,
}

/// Inspection snapshot of a device's `0x1c00 PersistentRemappableAction` table.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersistentRemapSummary {
    /// Whether the device exposes HID++ `0x1c00`.
    pub supported: bool,
    /// Number of Easy-Switch host slots reported by `0x1c00`.
    pub host_count: u8,
    /// Every `(host, cid)` entry whose EEPROM status is `REMAPPED`.
    pub active_remaps: Vec<PersistentRemapEntry>,
}
