//! Isolated HID++ 2.0 DFU engine, 10-gate preflight safety checks,
//! deterministic `0x00d0` and `0x00d1` transfer state machines, bootloader
//! recovery, and crash-safe flight-recorder journaling.
//!
//! All write-capable DFU operations require a non-cloneable, module-sealed
//! [`crate::write_guard::DfuExecutionPermit`] issued only after all preflight
//! checks succeed. General `write_guard::assert_writable_feature` callers remain
//! permanently blocked from `0x00c0..=0x00d3`.

use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use hidpp::feature::dfu::DfuStatusCode;
use hidpp::feature::dfu_control::DEFAULT_DFU_MAGIC_KEY;
use hidpp::feature::dfu_resumable::RdfuStatusCode;
use openlogi_core::firmware::{DfuPreflightReport, VerifiedFirmwareBundle};
use openlogi_core::hid::WriteError;
use thiserror::Error;

/// Crash-safe `dfu-journal.jsonl` append-only flight recorder.
pub mod journal;
/// Ten-gate preflight safety evaluator and sealed permit issuance.
pub mod preflight;
/// Read-only firmware inventory inspection, live HID++ transports, and
/// bootloader recovery entry points.
pub mod recovery;
/// Deterministic `0x00c2`/`0x00c3` + `0x00d0` signed bootloader DFU state machine.
pub mod session_d0;
/// Deterministic `0x00d1` dual-bank resumable DFU state machine.
pub mod session_d1;

#[cfg(test)]
mod tests;

pub use journal::{DfuJournal, DfuJournalEntry, entities_snapshot_strings, now_utc_iso8601};
pub use preflight::{
    CONFLICTING_LOGITECH_PROCESSES, MIN_DEVICE_BATTERY_PERCENT, MIN_HOST_BATTERY_PERCENT,
    PreflightHostContext, evaluate_preflight, filter_conflicting_processes,
};
pub use recovery::{
    ChannelFirmwareInspection, ChannelReopener, HidppD0Transport, HidppD1Transport,
    exit_bootloader_recovery, exit_bootloader_recovery_with_transport,
    inspect_bolt_receiver_firmware, inspect_channel_firmware, inspect_channel_firmware_detailed,
    inspect_firmware_from_entities, inspect_unifying_receiver_firmware,
};
pub use session_d0::{DfuD0Transport, execute_d0_session};
pub use session_d1::{DfuD1Transport, confirm_d1_bank_switch, execute_d1_transfer};

/// Boxed asynchronous future returned by DFU transport traits without pulling
/// external proc-macro dependencies into `openlogi-device`.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Verified firmware metadata and raw payload bytes handed to the DFU transfer
/// state machines.
///
/// Mirrors `openlogi_core::firmware::verify::LoadedFirmwareBundle` without
/// coupling `openlogi-device` to host filesystem or cabinet-extraction crates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DfuFirmwareImage {
    /// Verified high-level bundle metadata and compatibility attributes.
    pub meta: VerifiedFirmwareBundle,
    /// First 16 bytes of the `.dfu` image (`0x00d0` `dfuStart` header), or
    /// `[fw_entity, magic[0..10], 0, 0, 0, 0, 0]` for `0x00d1` RDFU bundles.
    pub dfu_header: [u8; 16],
    /// Remaining 16-byte-aligned firmware data and signature packets after
    /// `dfu_header` (`0x00d0`), or concatenated block bytes (`0x00d1`).
    pub dfu_payload: Vec<u8>,
    /// Per-block payloads for `0x00d1` RDFU JSON bundles (empty for `0x00d0`).
    pub rdfu_blocks: Vec<Vec<u8>>,
    /// Optional 12-hex uppercase `modelId` declared in `0x00d1` RDFU JSON
    /// metadata (e.g. `Some("B03400000000")`).
    pub rdfu_model_id: Option<String>,
    /// Optional 12-hex uppercase `0x0003` hardware `model_id` read from the
    /// target device, cross-checked against `rdfu_model_id` when both exist.
    pub device_model_id: Option<String>,
}

/// Configuration options controlling DFU transfer pacing and bootloader arming.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DfuSessionConfig {
    /// Three-byte DFU unlock magic key sent to `0x00c2`/`0x00c3` (defaults to `"DFU"`).
    pub magic_key: [u8; 3],
    /// Upper bound on cooldown durations honored from device status responses.
    pub max_cooldown: Duration,
    /// Whether to perform real asynchronous sleeps for device-requested cooldowns.
    ///
    /// Set to `false` in deterministic simulation tests to avoid wall-clock waits.
    pub honor_cooldown_sleep: bool,
    /// Maximum consecutive wait / busy status replies tolerated per step before
    /// declaring the device stalled.
    pub max_wait_events_per_packet: u8,
}

impl Default for DfuSessionConfig {
    fn default() -> Self {
        Self {
            magic_key: DEFAULT_DFU_MAGIC_KEY,
            max_cooldown: Duration::from_secs(5),
            honor_cooldown_sleep: true,
            max_wait_events_per_packet: 16,
        }
    }
}

/// Outcome of executing a `0x00d0` or `0x00d1` DFU session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DfuSessionOutcome {
    /// Transfer, chip signature verification, restart, and post-reboot `0x0003`
    /// version verification all succeeded.
    Completed {
        /// Firmware version installed before the update.
        previous_version: String,
        /// Confirmed firmware version reported after restart.
        new_version: String,
    },
    /// `0x00d1` dual-bank transfer into inactive Bank B succeeded and passed
    /// chip signature verification; waiting for explicit user confirmation
    /// before calling `applyDfu` (`switchFirmware`).
    AwaitingBankSwitchConfirm {
        /// Target firmware entity index ready to switch.
        entity_index: u8,
        /// Firmware version installed before the update.
        previous_version: String,
    },
    /// `0x00d0` transfer was interrupted or rejected after bootloader entry,
    /// leaving the device safely reachable in bootloader recovery mode.
    RecoverableBootloader {
        /// Human-readable diagnostic and recovery instruction.
        message: String,
        /// Number of 16-byte packets acknowledged prior to interruption.
        packets_sent: u32,
        /// Total 16-byte packets in the firmware image.
        packets_total: u32,
    },
}

/// Errors returned by DFU inspection, preflight authorization, transfer
/// execution, and bootloader recovery.
#[derive(Debug, Error)]
pub enum DfuError {
    /// One or more mandatory preflight safety gates failed.
    #[error("DFU preflight blocked: {reasons:?}")]
    PreflightBlocked {
        /// Ordered list of human-readable blocking reasons.
        reasons: Vec<String>,
        /// Complete preflight report detailing every evaluated gate.
        report: DfuPreflightReport,
    },
    /// The write firewall rejected a permit request or feature access.
    #[error("DFU write firewall denied operation: {0}")]
    FirewallDenied(#[from] WriteError),
    /// Firmware payload violated required alignment, size, or block bounds.
    #[error("invalid DFU firmware payload: {0}")]
    InvalidPayload(String),
    /// Device rejected a `0x00d0` bootloader command or signature check.
    #[error("device rejected 0x00d0 DFU command at packet {pkt_num}: {status:?}")]
    D0DeviceRejected {
        /// Packet sequence number echoed by the bootloader.
        pkt_num: u32,
        /// Bootloader status code.
        status: DfuStatusCode,
    },
    /// Device rejected a `0x00d1` resumable DFU command or verification step.
    #[error("device rejected 0x00d1 resumable DFU for entity #{fw_entity}: {status:?}")]
    D1DeviceRejected {
        /// Target firmware entity index echoed by the device.
        fw_entity: u8,
        /// Reported RDFU status code.
        status: RdfuStatusCode,
    },
    /// Device did not reconnect in bootloader mode within the arming timeout.
    #[error("timed out after {timeout_secs}s waiting for device bootloader reconnect")]
    BootloaderReconnectTimeout {
        /// Configured bootloader arming window in seconds.
        timeout_secs: u16,
    },
    /// Underlying HID++ channel or device transport error.
    #[error("DFU transport error: {0}")]
    Transport(String),
    /// Bootloader recovery was invoked for a device not currently in bootloader mode.
    #[error("device '{device_key}' is not currently in bootloader recovery mode")]
    NotInBootloaderMode {
        /// Target device key.
        device_key: String,
    },
    /// Required HID++ feature ID is not exposed by the target device.
    #[error("required HID++ DFU feature {feature_id:#06x} is not supported by device")]
    FeatureUnsupported {
        /// Missing HID++ feature ID.
        feature_id: u16,
    },
    /// Failed to persist an entry to the crash-safe `dfu-journal.jsonl` log.
    #[error("failed to append to DFU flight-recorder journal: {0}")]
    JournalIo(#[from] std::io::Error),
}
