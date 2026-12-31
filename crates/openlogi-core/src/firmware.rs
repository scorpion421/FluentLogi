//! Core firmware inventory, DFU protocol classification, security advisory,
//! compatibility verification, and session progress models.
//!
//! All data types in this module are pure data with zero host I/O so they
//! compile cleanly under `--no-default-features` / `wasm32-unknown-unknown`.
//! Filesystem, cabinet extraction, and cryptographic verification routines
//! live in the `fs`-gated [`cab`] and [`verify`] submodules.

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Pure-Rust Microsoft Cabinet (`MSCF` / `MSZIP`) extractor for LVFS archives.
#[cfg(feature = "fs")]
pub mod cab;
/// Cryptographic `JCat` / `SHA-256`, 16-byte `.dfu` header, and LVFS XML verifiers.
#[cfg(feature = "fs")]
pub mod verify;

/// Minimum safe firmware version for Unifying `RQR12` receivers patched against
/// Bastille / MouseJack (CVE-2016-10761 and related RF injection flaws).
pub const BASTILLE_SAFE_MIN_RQR12: &str = "12.08.0000";

/// Minimum safe firmware version for Unifying `RQR24` receivers patched against
/// Bastille / MouseJack.
pub const BASTILLE_SAFE_MIN_RQR24: &str = "24.06.0000";

/// Kind of firmware entity reported by HID++ 2.0 `0x0003` (`IFirmwareInfo`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FirmwareEntityKind {
    /// Primary application MCU firmware.
    MainApplication,
    /// Resident device bootloader.
    Bootloader,
    /// Hardware revision descriptor.
    Hardware,
    /// Integrated touchpad controller firmware.
    Touchpad,
    /// Optical sensor firmware.
    OpticalSensor,
    /// Wireless stack softdevice image (e.g. Nordic BLE stack).
    Softdevice,
    /// Companion RF microcontroller firmware.
    RfCompanionMcu,
    /// Factory test / diagnostic application.
    FactoryApplication,
    /// Custom RGB lighting effect table.
    RgbCustomEffect,
    /// SmartShift / haptic motor drive controller firmware.
    MotorDrive,
    /// Unrecognized HID++ firmware entity type byte.
    Other(u8),
}

impl FirmwareEntityKind {
    /// Decode a raw HID++ `0x0003` firmware entity type byte.
    #[must_use]
    pub const fn from_entity_type_byte(raw: u8) -> Self {
        match raw {
            0 => Self::MainApplication,
            1 => Self::Bootloader,
            2 => Self::Hardware,
            3 => Self::Touchpad,
            4 => Self::OpticalSensor,
            5 => Self::Softdevice,
            6 => Self::RfCompanionMcu,
            7 => Self::FactoryApplication,
            8 => Self::RgbCustomEffect,
            9 => Self::MotorDrive,
            other => Self::Other(other),
        }
    }
}

/// One firmware entity entry reported by a device or receiver.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FirmwareEntityRecord {
    /// Zero-based HID++ firmware entity slot index.
    pub entity_index: u8,
    /// Role of this firmware entity.
    pub kind: FirmwareEntityKind,
    /// Firmware prefix identifier (e.g. `"MPM"`, `"MPK"`, `"RBM"`, `"RQR12"`).
    pub prefix: String,
    /// Major firmware version byte.
    pub major: u8,
    /// Minor firmware version byte.
    pub minor: u8,
    /// Build number.
    pub build: u16,
    /// Whether this entity is currently executing.
    pub active: bool,
    /// Optional USB/transport product ID reported alongside the entity.
    pub transport_pid: Option<u16>,
}

impl FirmwareEntityRecord {
    /// Format this entity's version as `"MM.mm.BBBB"`.
    #[must_use]
    pub fn version_string(&self) -> String {
        format!("{:02}.{:02}.{:04}", self.major, self.minor, self.build)
    }
}

/// Safety classification of a device's exposed DFU protocol capabilities.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DfuProtocolClass {
    /// Class 0: no supported DFU feature is exposed by the device.
    ReadOnlyOnly,
    /// Class 1A: `0x00d1` dual-bank shadow flash with resumable transfer and bank switch.
    DualBankResumableD1,
    /// Class 1B: `0x00c2`/`0x00c3` DFU control plus `0x00d0` chip-signed bootloader.
    SignedBootloaderD0,
    /// Class 2: `0x00c0`/`0x00c1` unsigned legacy DFU, blocked by default.
    LegacyUnsignedD0Blocked,
    /// Class 3: `RQR12`/`RQR24` HID++ 1.0 Unifying ICP or UVC webcam flash, permanently blocked.
    RawIcpFlashHardBlocked,
}

impl DfuProtocolClass {
    /// Returns `true` only for chip-signed DFU classes permitted to flash.
    #[must_use]
    pub const fn is_flash_permitted(self) -> bool {
        matches!(self, Self::DualBankResumableD1 | Self::SignedBootloaderD0)
    }
}

/// Physical transport path currently connecting the device to the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FirmwareTransportKind {
    /// Direct wired USB connection.
    Usb,
    /// Connected through a Logi Bolt wireless receiver.
    BoltReceiver,
    /// Connected through a legacy Logitech Unifying receiver.
    UnifyingReceiver,
    /// Direct host Bluetooth Low Energy connection.
    BluetoothDirect,
    /// Unclassified or unknown transport.
    Unknown,
}

impl FirmwareTransportKind {
    /// Returns whether flashing with `class` is permitted over this transport.
    ///
    /// `SignedBootloaderD0` (`0x00d0`) requires a deterministic USB or receiver
    /// link and is never permitted over `BluetoothDirect` or `Unknown`.
    /// `DualBankResumableD1` (`0x00d1`) is permitted over USB, Bolt, Unifying,
    /// and direct Bluetooth links.
    #[must_use]
    pub const fn allows_protocol(self, class: DfuProtocolClass) -> bool {
        matches!(
            (self, class),
            (
                Self::Usb | Self::BoltReceiver | Self::UnifyingReceiver,
                DfuProtocolClass::SignedBootloaderD0,
            ) | (
                Self::Usb | Self::BoltReceiver | Self::UnifyingReceiver | Self::BluetoothDirect,
                DfuProtocolClass::DualBankResumableD1,
            )
        )
    }
}

/// Actionable security or recovery advisory derived from a device's firmware inventory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum FirmwareSecurityAdvisory {
    /// Unifying receiver firmware is vulnerable to Bastille / MouseJack RF attacks.
    BastilleMouseJack {
        /// Installed vulnerable version string.
        current_version: String,
        /// Minimum patched version string.
        safe_min_version: String,
    },
    /// Device is currently booted into its recovery bootloader.
    BootloaderRecoveryActive {
        /// Active bootloader entity prefix.
        bootloader_prefix: String,
    },
    /// Device belongs to a permanently blocked Class 3 raw-flash family.
    HardBlockedClass3 {
        /// Blocked firmware prefix identifier.
        prefix: String,
    },
}

/// Complete firmware inventory snapshot for one connected Logitech device or receiver.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FirmwareInventoryReport {
    /// Stable device key used across the agent and desktop UI.
    pub device_key: String,
    /// Human-readable device display name.
    pub device_name: String,
    /// Active physical transport link.
    pub transport: FirmwareTransportKind,
    /// Whether this target is a wireless receiver itself rather than a paired peripheral.
    pub is_receiver: bool,
    /// Firmware entities reported by `0x0003`.
    pub entities: Vec<FirmwareEntityRecord>,
    /// Derived DFU safety class.
    pub protocol_class: DfuProtocolClass,
    /// Whether the device is currently operating in bootloader recovery mode.
    pub in_bootloader_recovery: bool,
    /// Current battery percentage (`0..=100`) if battery-powered and known.
    pub battery_percent: Option<u8>,
    /// Whether the device is currently connected to charging power.
    pub charging: bool,
    /// Security and operational advisories for this inventory snapshot.
    pub advisories: Vec<FirmwareSecurityAdvisory>,
    /// Optional LVFS flashed-firmware GUID hint computed from device metadata.
    pub lvfs_guid_hint: Option<String>,
}

impl FirmwareInventoryReport {
    /// Return the currently active main application entity, falling back to the
    /// first `MainApplication` entity when none is marked active.
    #[must_use]
    pub fn active_main_entity(&self) -> Option<&FirmwareEntityRecord> {
        self.entities
            .iter()
            .find(|entity| entity.kind == FirmwareEntityKind::MainApplication && entity.active)
            .or_else(|| {
                self.entities
                    .iter()
                    .find(|entity| entity.kind == FirmwareEntityKind::MainApplication)
            })
    }

    /// Return the active bootloader entity, falling back to the first
    /// `Bootloader` entity when none is marked active.
    #[must_use]
    pub fn bootloader_entity(&self) -> Option<&FirmwareEntityRecord> {
        self.entities
            .iter()
            .find(|entity| entity.kind == FirmwareEntityKind::Bootloader && entity.active)
            .or_else(|| {
                self.entities
                    .iter()
                    .find(|entity| entity.kind == FirmwareEntityKind::Bootloader)
            })
    }

    /// Inspect `entities`, `protocol_class`, and `in_bootloader` to produce all
    /// applicable security and recovery advisories.
    #[must_use]
    pub fn detect_security_advisories(
        entities: &[FirmwareEntityRecord],
        protocol_class: DfuProtocolClass,
        in_bootloader: bool,
    ) -> Vec<FirmwareSecurityAdvisory> {
        let mut advisories = Vec::new();
        let mut blocked_prefix: Option<String> = None;

        for entity in entities {
            let norm = normalize_prefix(&entity.prefix);
            if (norm == "RQR12" || (norm == "RQR" && entity.major == 12))
                && (entity.major, entity.minor) < (12, 8)
            {
                let advisory = FirmwareSecurityAdvisory::BastilleMouseJack {
                    current_version: entity.version_string(),
                    safe_min_version: BASTILLE_SAFE_MIN_RQR12.to_owned(),
                };
                if !advisories.contains(&advisory) {
                    advisories.push(advisory);
                }
            } else if (norm == "RQR24" || (norm == "RQR" && entity.major == 24))
                && (entity.major, entity.minor) < (24, 6)
            {
                let advisory = FirmwareSecurityAdvisory::BastilleMouseJack {
                    current_version: entity.version_string(),
                    safe_min_version: BASTILLE_SAFE_MIN_RQR24.to_owned(),
                };
                if !advisories.contains(&advisory) {
                    advisories.push(advisory);
                }
            }

            if blocked_prefix.is_none() && is_hard_blocked_class3_prefix(&norm) {
                blocked_prefix = Some(norm);
            }
        }

        if protocol_class == DfuProtocolClass::RawIcpFlashHardBlocked || blocked_prefix.is_some() {
            let prefix = blocked_prefix
                .or_else(|| {
                    entities
                        .iter()
                        .find(|entity| entity.kind == FirmwareEntityKind::MainApplication)
                        .or_else(|| entities.first())
                        .map(|entity| normalize_prefix(&entity.prefix))
                        .filter(|prefix| !prefix.is_empty())
                })
                .unwrap_or_else(|| "CLASS3".to_owned());
            advisories.push(FirmwareSecurityAdvisory::HardBlockedClass3 { prefix });
        }

        if in_bootloader {
            let bootloader_prefix = entities
                .iter()
                .find(|entity| entity.kind == FirmwareEntityKind::Bootloader && entity.active)
                .or_else(|| {
                    entities
                        .iter()
                        .find(|entity| entity.kind == FirmwareEntityKind::Bootloader)
                })
                .or_else(|| entities.iter().find(|entity| entity.active))
                .map(|entity| normalize_prefix(&entity.prefix))
                .filter(|prefix| !prefix.is_empty())
                .unwrap_or_else(|| "BOOTLOADER".to_owned());
            advisories.push(FirmwareSecurityAdvisory::BootloaderRecoveryActive {
                bootloader_prefix,
            });
        }

        advisories
    }
}

/// Container format of a verified firmware bundle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FirmwareBundleFormat {
    /// LVFS `.cab` archive containing `firmware.jcat`, `*.metainfo.xml`, and payload.
    LvfsCab,
    /// Standalone signed Logitech `.dfu` binary image.
    SignedDfu,
}

/// Verified metadata extracted from a firmware bundle prior to flashing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerifiedFirmwareBundle {
    /// Original file path or logical source label.
    pub source_path: String,
    /// Detected archive or image format.
    pub format: FirmwareBundleFormat,
    /// Lowercase hexadecimal SHA-256 digest of the complete `.dfu` payload image.
    pub sha256_hex: String,
    /// Three-character uppercase ASCII firmware prefix (e.g. `"MPM"`, `"MPK"`, `"RBM"`).
    pub magic_prefix: String,
    /// Target HID++ firmware entity index encoded in the 16-byte DFU header.
    pub target_entity_index: u8,
    /// Target firmware major version.
    pub major: u8,
    /// Target firmware minor version.
    pub minor: u8,
    /// Target firmware build number.
    pub build: u16,
    /// Security level byte encoded in the 16-byte DFU header.
    pub security_level: u8,
    /// Byte length of transferable firmware packets following the 16-byte header.
    pub payload_len: u64,
    /// Whether the payload digest was cryptographically matched against `firmware.jcat`.
    pub jcat_verified: bool,
    /// Whether `firmware.jcat` carried a PKCS#7 or GPG signature blob.
    pub pkcs7_signature_present: bool,
    /// Optional human-readable release notes extracted from `*.metainfo.xml`.
    pub release_notes: Option<String>,
    /// Non-fatal verification warnings presented to the user before flashing.
    pub warnings: Vec<String>,
}

impl VerifiedFirmwareBundle {
    /// Format this bundle's version as `"MM.mm.BBBB"`.
    #[must_use]
    pub fn version_string(&self) -> String {
        format!("{:02}.{:02}.{:04}", self.major, self.minor, self.build)
    }
}

/// Candidate firmware release discovered in an LVFS `firmware.xml` catalog.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LvfsUpdateCandidate {
    /// AppStream component identifier (e.g. `"com.logitech.RBM24.firmware"`).
    pub component_id: String,
    /// Human-readable device or component name.
    pub name: String,
    /// Release version string declared in LVFS metadata.
    pub version: String,
    /// Short one-line component summary.
    pub summary: String,
    /// HTTPS download URL of the `.cab` archive.
    pub download_url: String,
    /// Expected lowercase hexadecimal SHA-256 digest of the downloaded archive.
    pub sha256_hex: String,
    /// Plain-text release notes.
    pub release_notes: String,
    /// Expected download size in bytes (`0` if omitted in metadata).
    pub size_bytes: u64,
    /// Lowercase flashed-firmware GUID that matched this candidate.
    pub matched_guid: String,
}

/// Individual preflight verification gate outcome before starting DFU.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DfuPreflightCheck {
    /// Stable machine-readable check identifier.
    pub id: String,
    /// Whether the gate passed.
    pub passed: bool,
    /// Human-readable diagnostic explanation.
    pub detail: String,
}

/// Aggregated preflight safety evaluation for a pending DFU operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DfuPreflightReport {
    /// Whether all mandatory safety gates passed and flashing may begin.
    pub ready: bool,
    /// Whether the user must confirm temporary disconnect of devices paired to a receiver.
    pub requires_receiver_disconnect_confirm: bool,
    /// Ordered list of individual preflight check outcomes.
    pub checks: Vec<DfuPreflightCheck>,
    /// Human-readable explanations for every failed gate.
    pub blocking_reasons: Vec<String>,
}

/// Current lifecycle phase of an active or completed DFU session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum DfuProgressPhase {
    /// No DFU session is running.
    Idle,
    /// Evaluating preflight compatibility, transport, and battery checks.
    Preflight,
    /// Quiescing background agent polling so the device handle is exclusively owned.
    QuiescingAgent,
    /// Waiting for the user to toggle the physical power switch to enter bootloader mode.
    WaitingForPhysicalPowerCycle {
        /// Remaining timeout in seconds.
        timeout_secs: u16,
    },
    /// Streaming 16-byte DFU packets to the device.
    Transferring {
        /// Number of packets transmitted so far.
        packets_sent: u32,
        /// Total packets in the transfer.
        packets_total: u32,
        /// Number of payload bytes transmitted so far.
        bytes_sent: u64,
        /// Total payload bytes in the transfer.
        bytes_total: u64,
    },
    /// Waiting for the device MCU to validate the cryptographic firmware signature.
    VerifyingChipSignature,
    /// Waiting for explicit confirmation to switch banks on a `0x00d1` dual-bank device.
    AwaitingBankSwitchConfirm {
        /// Target firmware entity index ready to activate.
        entity_index: u8,
    },
    /// Rebooting the device into the newly flashed image.
    RestartingDevice,
    /// Re-enumerating the device and confirming the new `0x0003` firmware version.
    VerifyingNewVersion,
    /// DFU succeeded and the new version was confirmed.
    Completed {
        /// Version installed before the update.
        previous_version: String,
        /// Confirmed version after the update.
        new_version: String,
    },
    /// Transfer aborted or failed, but the device remains safely reachable in bootloader mode.
    RecoverableBootloader {
        /// Explanation and recommended recovery step.
        message: String,
    },
    /// DFU failed with a terminal error.
    Failed {
        /// Failure reason.
        message: String,
    },
}

impl DfuProgressPhase {
    /// Returns `true` while a DFU workflow is actively in progress.
    #[must_use]
    pub const fn is_active(&self) -> bool {
        matches!(
            self,
            Self::Preflight
                | Self::QuiescingAgent
                | Self::WaitingForPhysicalPowerCycle { .. }
                | Self::Transferring { .. }
                | Self::VerifyingChipSignature
                | Self::AwaitingBankSwitchConfirm { .. }
                | Self::RestartingDevice
                | Self::VerifyingNewVersion
        )
    }

    /// Returns `true` during non-interruptible flash write, verification, or
    /// reboot phases so the desktop window close-guard blocks accidental exit.
    #[must_use]
    pub const fn is_critical_write_phase(&self) -> bool {
        matches!(
            self,
            Self::Transferring { .. } | Self::VerifyingChipSignature | Self::RestartingDevice
        )
    }
}

/// Live status snapshot of a DFU session streamed between agent and desktop UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DfuSessionStatus {
    /// Unique identifier for this DFU session.
    pub session_id: String,
    /// Target device key.
    pub device_key: String,
    /// Human-readable target device name.
    pub device_name: String,
    /// Current DFU phase.
    pub phase: DfuProgressPhase,
    /// Protocol class used for this session.
    pub protocol_class: DfuProtocolClass,
    /// UTC ISO-8601 timestamp when the session began.
    pub started_at_utc: String,
    /// Path to the append-only `dfu-journal.jsonl` audit log.
    pub journal_path: String,
    /// Whether the user may cancel this session safely right now.
    pub can_cancel: bool,
}

/// User-selected recovery operation when a device is stuck in bootloader mode.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum BootloaderRecoveryAction {
    /// Ask the bootloader to exit back into the existing application image.
    ExitBootloader,
    /// Reflash the device from a verified firmware bundle path.
    ReflashBundle {
        /// Filesystem path to the `.cab` or `.dfu` bundle.
        bundle_path: String,
    },
}

/// Failure when checking whether a verified firmware bundle may be flashed onto
/// a specific device inventory report.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum FirmwareCompatibilityError {
    /// Device or bundle belongs to a permanently blocked Class 3 family (`RQR*` / `U00*`).
    #[error("firmware family '{prefix}' is permanently hard-blocked (Class 3 raw ICP/UVC flash)")]
    HardBlockedClass3 {
        /// Blocked prefix identifier.
        prefix: String,
    },
    /// Device only exposes unsigned legacy `0x00c0`/`0x00c1` DFU, blocked by default.
    #[error("device only exposes legacy unsigned DFU (Class 2), which is blocked by default")]
    UnsignedLegacyBlocked,
    /// Device exposes no supported DFU protocol feature.
    #[error("device is read-only and exposes no supported DFU feature (Class 0)")]
    ReadOnlyDevice,
    /// Bundle magic prefix does not match any compatible firmware entity on the device.
    #[error("firmware prefix mismatch: bundle targets '{bundle_prefix}', device reports {device_prefixes:?}")]
    PrefixMismatch {
        /// Prefix declared by the firmware bundle.
        bundle_prefix: String,
        /// Prefixes reported by the target device's firmware entities.
        device_prefixes: Vec<String>,
    },
    /// Bundle version is strictly older than the currently installed entity version.
    #[error("firmware downgrade blocked: bundle {bundle_version} is older than installed {current_version}")]
    DowngradeBlocked {
        /// Bundle version string.
        bundle_version: String,
        /// Installed device entity version string.
        current_version: String,
    },
    /// Bundle security level is strictly lower than the device's required security level.
    #[error("security level downgrade blocked: bundle level {bundle_level} < current level {current_level}")]
    SecurityLevelDowngrade {
        /// Security level encoded in the firmware bundle.
        bundle_level: u8,
        /// Minimum security level enforced by the device.
        current_level: u8,
    },
    /// Target entity index was not present in the device's firmware inventory.
    #[error("target firmware entity index {entity_index} was not found on device")]
    EntityNotFound {
        /// Requested entity index.
        entity_index: u8,
    },
}

/// Returns `true` if `prefix` belongs to a permanently hard-blocked Class 3
/// family (`RQR*` Unifying ICP receivers or `U00*` legacy Unifying dongles).
#[must_use]
pub fn is_hard_blocked_class3_prefix(prefix: &str) -> bool {
    let norm = normalize_prefix(prefix);
    norm.starts_with("RQR") || norm.starts_with("U00")
}

/// Validate protocol class, Class 3 hard-blocks, prefix/entity matching, and
/// anti-downgrade rules before allowing `bundle` to be flashed onto `report`.
pub fn check_bundle_compatibility<'a>(
    bundle: &VerifiedFirmwareBundle,
    report: &'a FirmwareInventoryReport,
) -> Result<&'a FirmwareEntityRecord, FirmwareCompatibilityError> {
    let bundle_prefix = normalize_prefix(&bundle.magic_prefix);

    // 1. Enforce DFU protocol class policy.
    match report.protocol_class {
        DfuProtocolClass::DualBankResumableD1 | DfuProtocolClass::SignedBootloaderD0 => {}
        DfuProtocolClass::RawIcpFlashHardBlocked => {
            let prefix = report
                .entities
                .iter()
                .map(|entity| normalize_prefix(&entity.prefix))
                .find(|prefix| is_hard_blocked_class3_prefix(prefix))
                .unwrap_or_else(|| {
                    if bundle_prefix.is_empty() {
                        "CLASS3".to_owned()
                    } else {
                        bundle_prefix.clone()
                    }
                });
            return Err(FirmwareCompatibilityError::HardBlockedClass3 { prefix });
        }
        DfuProtocolClass::LegacyUnsignedD0Blocked => {
            return Err(FirmwareCompatibilityError::UnsignedLegacyBlocked);
        }
        DfuProtocolClass::ReadOnlyOnly => {
            return Err(FirmwareCompatibilityError::ReadOnlyDevice);
        }
    }

    // 2. Reject any Class 3 bundle prefix unconditionally.
    if is_hard_blocked_class3_prefix(&bundle_prefix) {
        return Err(FirmwareCompatibilityError::HardBlockedClass3 {
            prefix: bundle_prefix,
        });
    }

    // 3. Match bundle prefix and target entity against device inventory.
    let matched = find_matching_entity(bundle, &bundle_prefix, report)?;

    let matched_prefix = normalize_prefix(&matched.prefix);
    if is_hard_blocked_class3_prefix(&matched_prefix) {
        return Err(FirmwareCompatibilityError::HardBlockedClass3 {
            prefix: matched_prefix,
        });
    }

    // 4. Enforce anti-downgrade: reject strictly older versions (`<`), while
    // allowing same-or-newer (`>=`) so bootloader recovery reflash succeeds.
    // When minimal bootloader recovery mode exposes only the active `BOT`
    // bootloader entity (e.g. `BOT64.01`) and `find_matching_entity` falls back
    // to it for an application bundle (e.g. `MPM22.02`), `matched` holds the
    // bootloader ROM version rather than the application version, so skip
    // cross-entity software comparison and rely on hardware `securLvl` checks.
    let comparing_app_against_bootloader_fallback = report.in_bootloader_recovery
        && matched.kind == FirmwareEntityKind::Bootloader
        && !prefixes_match(&matched.prefix, &bundle_prefix);
    if !comparing_app_against_bootloader_fallback {
        let bundle_ver = (bundle.major, bundle.minor, bundle.build);
        let current_ver = (matched.major, matched.minor, matched.build);
        if bundle_ver < current_ver {
            return Err(FirmwareCompatibilityError::DowngradeBlocked {
                bundle_version: bundle.version_string(),
                current_version: matched.version_string(),
            });
        }
    }

    Ok(matched)
}

fn find_matching_entity<'a>(
    bundle: &VerifiedFirmwareBundle,
    bundle_prefix: &str,
    report: &'a FirmwareInventoryReport,
) -> Result<&'a FirmwareEntityRecord, FirmwareCompatibilityError> {
    if report.entities.is_empty() {
        return Err(FirmwareCompatibilityError::EntityNotFound {
            entity_index: bundle.target_entity_index,
        });
    }

    // Exact match on both target entity index and prefix.
    if let Some(entity) = report.entities.iter().find(|entity| {
        entity.entity_index == bundle.target_entity_index
            && prefixes_match(&entity.prefix, bundle_prefix)
    }) {
        return Ok(entity);
    }

    // Prefix match across any reported entity.
    if let Some(entity) = report
        .entities
        .iter()
        .find(|entity| prefixes_match(&entity.prefix, bundle_prefix))
    {
        return Ok(entity);
    }

    // Bootloader recovery fallback: allow matching when bootloader is active
    // and either the target entity slot exists without a conflicting app prefix
    // or only a bootloader entity is exposed.
    if report.in_bootloader_recovery {
        let has_conflicting_app_prefix = report.entities.iter().any(|entity| {
            entity.kind != FirmwareEntityKind::Bootloader
                && !entity.prefix.trim().is_empty()
                && !prefixes_match(&entity.prefix, bundle_prefix)
                && !prefixes_share_family(&entity.prefix, bundle_prefix)
        });

        if !has_conflicting_app_prefix {
            if let Some(target) = report
                .entities
                .iter()
                .find(|entity| entity.entity_index == bundle.target_entity_index)
            {
                return Ok(target);
            }
            if let Some(boot) = report.bootloader_entity()
                && boot.active
            {
                return Ok(boot);
            }
        }
    }

    let device_prefixes = report
        .entities
        .iter()
        .map(|entity| normalize_prefix(&entity.prefix))
        .filter(|prefix| !prefix.is_empty())
        .collect();

    Err(FirmwareCompatibilityError::PrefixMismatch {
        bundle_prefix: bundle_prefix.to_owned(),
        device_prefixes,
    })
}

fn normalize_prefix(raw: &str) -> String {
    raw.trim().to_ascii_uppercase()
}

fn prefixes_match(entity_prefix: &str, bundle_prefix: &str) -> bool {
    let ep = normalize_prefix(entity_prefix);
    let bp = normalize_prefix(bundle_prefix);
    if ep.is_empty() || bp.is_empty() {
        return false;
    }
    if ep == bp {
        return true;
    }
    if let (Some(e3), Some(b3)) = (ep.get(..3), bp.get(..3)) {
        return e3 == b3;
    }
    false
}

fn prefixes_share_family(entity_prefix: &str, bundle_prefix: &str) -> bool {
    let ep = normalize_prefix(entity_prefix);
    let bp = normalize_prefix(bundle_prefix);
    if let (Some(e2), Some(b2)) = (ep.get(..2), bp.get(..2)) {
        return e2 == b2;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_entity(
        index: u8,
        kind: FirmwareEntityKind,
        prefix: &str,
        major: u8,
        minor: u8,
        build: u16,
        active: bool,
    ) -> FirmwareEntityRecord {
        FirmwareEntityRecord {
            entity_index: index,
            kind,
            prefix: prefix.to_owned(),
            major,
            minor,
            build,
            active,
            transport_pid: None,
        }
    }

    fn sample_report(
        protocol_class: DfuProtocolClass,
        entities: Vec<FirmwareEntityRecord>,
        in_bootloader_recovery: bool,
    ) -> FirmwareInventoryReport {
        let advisories = FirmwareInventoryReport::detect_security_advisories(
            &entities,
            protocol_class,
            in_bootloader_recovery,
        );
        FirmwareInventoryReport {
            device_key: "dev-1".to_owned(),
            device_name: "MX Master 3S".to_owned(),
            transport: FirmwareTransportKind::BoltReceiver,
            is_receiver: false,
            entities,
            protocol_class,
            in_bootloader_recovery,
            battery_percent: Some(85),
            charging: false,
            advisories,
            lvfs_guid_hint: None,
        }
    }

    fn sample_bundle(
        prefix: &str,
        target_entity_index: u8,
        major: u8,
        minor: u8,
        build: u16,
    ) -> VerifiedFirmwareBundle {
        VerifiedFirmwareBundle {
            source_path: "test.cab".to_owned(),
            format: FirmwareBundleFormat::LvfsCab,
            sha256_hex: "0".repeat(64),
            magic_prefix: prefix.to_owned(),
            target_entity_index,
            major,
            minor,
            build,
            security_level: 1,
            payload_len: 1024,
            jcat_verified: true,
            pkcs7_signature_present: true,
            release_notes: None,
            warnings: Vec::new(),
        }
    }

    #[test]
    fn protocol_and_transport_rules_enforce_safety_matrix() {
        assert!(DfuProtocolClass::DualBankResumableD1.is_flash_permitted());
        assert!(DfuProtocolClass::SignedBootloaderD0.is_flash_permitted());
        assert!(!DfuProtocolClass::ReadOnlyOnly.is_flash_permitted());
        assert!(!DfuProtocolClass::LegacyUnsignedD0Blocked.is_flash_permitted());
        assert!(!DfuProtocolClass::RawIcpFlashHardBlocked.is_flash_permitted());

        assert!(
            FirmwareTransportKind::Usb.allows_protocol(DfuProtocolClass::SignedBootloaderD0)
        );
        assert!(
            FirmwareTransportKind::BoltReceiver
                .allows_protocol(DfuProtocolClass::SignedBootloaderD0)
        );
        assert!(
            FirmwareTransportKind::UnifyingReceiver
                .allows_protocol(DfuProtocolClass::SignedBootloaderD0)
        );
        assert!(
            !FirmwareTransportKind::BluetoothDirect
                .allows_protocol(DfuProtocolClass::SignedBootloaderD0)
        );
        assert!(
            !FirmwareTransportKind::Unknown.allows_protocol(DfuProtocolClass::SignedBootloaderD0)
        );

        assert!(
            FirmwareTransportKind::BluetoothDirect
                .allows_protocol(DfuProtocolClass::DualBankResumableD1)
        );
        assert!(
            !FirmwareTransportKind::Unknown.allows_protocol(DfuProtocolClass::DualBankResumableD1)
        );
        assert!(
            !FirmwareTransportKind::Usb.allows_protocol(DfuProtocolClass::RawIcpFlashHardBlocked)
        );
    }

    #[test]
    fn progress_phase_activity_and_close_guard_helpers() {
        assert!(!DfuProgressPhase::Idle.is_active());
        assert!(DfuProgressPhase::QuiescingAgent.is_active());
        assert!(!DfuProgressPhase::QuiescingAgent.is_critical_write_phase());

        let transferring = DfuProgressPhase::Transferring {
            packets_sent: 1,
            packets_total: 10,
            bytes_sent: 16,
            bytes_total: 160,
        };
        assert!(transferring.is_active());
        assert!(transferring.is_critical_write_phase());
        assert!(DfuProgressPhase::VerifyingChipSignature.is_critical_write_phase());
        assert!(DfuProgressPhase::RestartingDevice.is_critical_write_phase());
        assert!(!DfuProgressPhase::AwaitingBankSwitchConfirm { entity_index: 0 }.is_critical_write_phase());
        assert!(DfuProgressPhase::AwaitingBankSwitchConfirm { entity_index: 0 }.is_active());
    }

    #[test]
    fn detects_bastille_mousejack_and_class3_advisories() {
        let entities = vec![sample_entity(
            0,
            FirmwareEntityKind::MainApplication,
            "RQR12",
            12,
            7,
            29,
            true,
        )];
        let advisories = FirmwareInventoryReport::detect_security_advisories(
            &entities,
            DfuProtocolClass::RawIcpFlashHardBlocked,
            false,
        );
        assert!(advisories.contains(&FirmwareSecurityAdvisory::BastilleMouseJack {
            current_version: "12.07.0029".to_owned(),
            safe_min_version: BASTILLE_SAFE_MIN_RQR12.to_owned(),
        }));
        assert!(advisories.contains(&FirmwareSecurityAdvisory::HardBlockedClass3 {
            prefix: "RQR12".to_owned(),
        }));

        // Patched RQR12.08 should not trigger Bastille but remains Class 3 hard-blocked.
        let patched = vec![sample_entity(
            0,
            FirmwareEntityKind::MainApplication,
            "RQR12",
            12,
            8,
            30,
            true,
        )];
        let patched_advisories = FirmwareInventoryReport::detect_security_advisories(
            &patched,
            DfuProtocolClass::RawIcpFlashHardBlocked,
            false,
        );
        assert!(
            !patched_advisories
                .iter()
                .any(|item| matches!(item, FirmwareSecurityAdvisory::BastilleMouseJack { .. }))
        );
        assert!(patched_advisories.contains(&FirmwareSecurityAdvisory::HardBlockedClass3 {
            prefix: "RQR12".to_owned(),
        }));
    }

    #[test]
    fn compatibility_rejects_prefix_mismatch_downgrade_and_class3() {
        let report = sample_report(
            DfuProtocolClass::SignedBootloaderD0,
            vec![
                sample_entity(0, FirmwareEntityKind::MainApplication, "MPM", 22, 1, 6, true),
                sample_entity(1, FirmwareEntityKind::Bootloader, "BOT", 1, 0, 1, false),
            ],
            false,
        );

        let upgrade = sample_bundle("MPM", 0, 22, 2, 1);
        let Ok(matched) = check_bundle_compatibility(&upgrade, &report) else {
            panic!("expected MPM upgrade to match");
        };
        assert_eq!(matched.prefix, "MPM");

        let wrong_prefix = sample_bundle("MPK", 0, 22, 2, 1);
        assert!(matches!(
            check_bundle_compatibility(&wrong_prefix, &report),
            Err(FirmwareCompatibilityError::PrefixMismatch { .. })
        ));

        let downgrade = sample_bundle("MPM", 0, 22, 0, 99);
        assert!(matches!(
            check_bundle_compatibility(&downgrade, &report),
            Err(FirmwareCompatibilityError::DowngradeBlocked { .. })
        ));

        let class3_bundle = sample_bundle("RQR", 0, 25, 0, 1);
        assert!(matches!(
            check_bundle_compatibility(&class3_bundle, &report),
            Err(FirmwareCompatibilityError::HardBlockedClass3 { .. })
        ));

        let class3_report = sample_report(
            DfuProtocolClass::RawIcpFlashHardBlocked,
            vec![sample_entity(
                0,
                FirmwareEntityKind::MainApplication,
                "RQR12",
                12,
                7,
                29,
                true,
            )],
            false,
        );
        assert!(matches!(
            check_bundle_compatibility(&upgrade, &class3_report),
            Err(FirmwareCompatibilityError::HardBlockedClass3 { .. })
        ));
    }

    #[test]
    fn bootloader_recovery_allows_same_version_reflash_and_bootloader_only_inventory() {
        let recovery_with_app = sample_report(
            DfuProtocolClass::SignedBootloaderD0,
            vec![
                sample_entity(0, FirmwareEntityKind::MainApplication, "MPM", 22, 1, 6, false),
                sample_entity(1, FirmwareEntityKind::Bootloader, "BOT", 1, 0, 1, true),
            ],
            true,
        );
        let same_version = sample_bundle("MPM", 0, 22, 1, 6);
        assert!(matches!(
            check_bundle_compatibility(&same_version, &recovery_with_app),
            Ok(entity) if entity.prefix == "MPM"
        ));

        let boot_only = sample_report(
            DfuProtocolClass::SignedBootloaderD0,
            vec![sample_entity(
                1,
                FirmwareEntityKind::Bootloader,
                "BOT",
                64,
                1,
                2,
                true,
            )],
            true,
        );
        assert!(matches!(
            check_bundle_compatibility(&same_version, &boot_only),
            Ok(entity) if entity.kind == FirmwareEntityKind::Bootloader
        ));

        // Direct BOT-to-BOT downgrade must still be blocked.
        let older_bot = sample_bundle("BOT", 1, 64, 0, 1);
        assert!(matches!(
            check_bundle_compatibility(&older_bot, &boot_only),
            Err(FirmwareCompatibilityError::DowngradeBlocked { .. })
        ));
    }
}
