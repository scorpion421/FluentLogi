//! Strictly read-only firmware inventory, security advisory, official updater
//! link, and LVFS metadata models.
//!
//! FluentLogi performs zero flash writes and never enters device bootloader
//! mode. All data types in this module are pure data with zero host I/O so
//! they compile cleanly under `--no-default-features` / `wasm32-unknown-unknown`.
//! Read-only LVFS AppStream XML parsing lives in the `fs`-gated [`lvfs`] module.

use serde::{Deserialize, Serialize};

/// Read-only LVFS AppStream `firmware.xml` catalog parser.
#[cfg(feature = "fs")]
pub mod lvfs;

/// Minimum safe firmware version for Unifying `RQR12` receivers patched against
/// Bastille / MouseJack (CVE-2016-10761 and related RF injection flaws).
pub const BASTILLE_SAFE_MIN_RQR12: &str = "12.08.0000";

/// Minimum safe firmware version for Unifying `RQR24` receivers patched against
/// Bastille / MouseJack.
pub const BASTILLE_SAFE_MIN_RQR24: &str = "24.06.0000";

/// Official browser-based Logitech WebHID updater (requires no local install
/// for supported Bolt and MX peripherals).
pub const LOGI_WEB_CONNECT_URL: &str = "https://logiwebconnect.com/";

/// Official Logitech Options+ download page for modern MX and Bolt hardware.
pub const LOGI_OPTIONS_PLUS_URL: &str =
    "https://www.logitech.com/software/logi-options-plus.html";

/// Official Logitech Firmware Update Tool support page for legacy Unifying and
/// older wireless peripherals.
pub const LOGI_FIRMWARE_UPDATE_TOOL_URL: &str =
    "https://support.logi.com/hc/articles/360035037273";

/// Kind of firmware entity reported by HID++ 2.0 `0x0003` (`IFirmwareInfo`) or
/// read-only HID++ 1.0 receiver registers (`0xF1` / `0xF4`).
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

/// Actionable read-only security or bootloader advisory derived from a device's
/// firmware inventory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum FirmwareSecurityAdvisory {
    /// Unifying receiver firmware is vulnerable to Bastille / MouseJack RF attacks.
    BastilleMouseJack {
        /// Installed vulnerable version string.
        current_version: String,
        /// Minimum patched version string.
        safe_min_version: String,
    },
    /// Device is currently booted into its recovery bootloader and needs an
    /// official Logitech updater to restore normal firmware.
    BootloaderModeActive {
        /// Active bootloader entity prefix.
        bootloader_prefix: String,
    },
}

/// Complete read-only firmware inventory snapshot for one connected Logitech
/// device or receiver.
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
    /// Firmware entities reported by `0x0003` or read-only receiver registers.
    pub entities: Vec<FirmwareEntityRecord>,
    /// Whether the device is currently operating in bootloader mode.
    pub in_bootloader_mode: bool,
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

    /// Inspect `entities` and `in_bootloader` to produce all applicable
    /// read-only security and bootloader advisories.
    #[must_use]
    pub fn detect_security_advisories(
        entities: &[FirmwareEntityRecord],
        in_bootloader: bool,
    ) -> Vec<FirmwareSecurityAdvisory> {
        let mut advisories = Vec::new();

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
            advisories.push(FirmwareSecurityAdvisory::BootloaderModeActive {
                bootloader_prefix,
            });
        }

        advisories
    }
}

/// Candidate firmware release discovered in the public LVFS `firmware.xml`
/// catalog (informational read-only check; FluentLogi does not flash firmware).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LvfsUpdateCandidate {
    /// AppStream component identifier (e.g. `"com.logitech.Unifying.RQR12.firmware"`).
    pub component_id: String,
    /// Human-readable device or component name.
    pub name: String,
    /// Release version string declared in LVFS metadata.
    pub version: String,
    /// Short one-line component summary.
    pub summary: String,
    /// HTTPS metadata/download URL listed by LVFS.
    pub download_url: String,
    /// Expected lowercase hexadecimal SHA-256 digest declared by LVFS.
    pub sha256_hex: String,
    /// Plain-text release notes.
    pub release_notes: String,
    /// Expected download size in bytes (`0` if omitted in metadata).
    pub size_bytes: u64,
    /// Lowercase flashed-firmware GUID that matched this candidate.
    pub matched_guid: String,
}

fn normalize_prefix(raw: &str) -> String {
    raw.trim().to_ascii_uppercase()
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

    #[test]
    fn entity_version_string_formats_zero_padded_triplet() {
        let entity = sample_entity(0, FirmwareEntityKind::MainApplication, "MPM", 22, 1, 6, true);
        assert_eq!(entity.version_string(), "22.01.0006");
    }

    #[test]
    fn bastille_mousejack_advisory_flags_unpatched_rqr12_and_rqr24() {
        let old_rqr12 = vec![sample_entity(
            0,
            FirmwareEntityKind::MainApplication,
            "RQR12",
            12,
            7,
            29,
            true,
        )];
        let adv12 = FirmwareInventoryReport::detect_security_advisories(&old_rqr12, false);
        assert_eq!(
            adv12,
            vec![FirmwareSecurityAdvisory::BastilleMouseJack {
                current_version: "12.07.0029".to_owned(),
                safe_min_version: BASTILLE_SAFE_MIN_RQR12.to_owned(),
            }]
        );

        let patched_rqr12 = vec![sample_entity(
            0,
            FirmwareEntityKind::MainApplication,
            "RQR12",
            12,
            11,
            32,
            true,
        )];
        assert!(
            FirmwareInventoryReport::detect_security_advisories(&patched_rqr12, false).is_empty()
        );

        let old_rqr24 = vec![sample_entity(
            0,
            FirmwareEntityKind::MainApplication,
            "RQR24",
            24,
            5,
            29,
            true,
        )];
        let adv24 = FirmwareInventoryReport::detect_security_advisories(&old_rqr24, false);
        assert_eq!(
            adv24,
            vec![FirmwareSecurityAdvisory::BastilleMouseJack {
                current_version: "24.05.0029".to_owned(),
                safe_min_version: BASTILLE_SAFE_MIN_RQR24.to_owned(),
            }]
        );

        let patched_rqr24 = vec![sample_entity(
            0,
            FirmwareEntityKind::MainApplication,
            "RQR24",
            24,
            11,
            36,
            true,
        )];
        assert!(
            FirmwareInventoryReport::detect_security_advisories(&patched_rqr24, false).is_empty()
        );
    }

    #[test]
    fn bootloader_mode_emits_informational_advisory() {
        let entities = vec![sample_entity(
            1,
            FirmwareEntityKind::Bootloader,
            "BOT64",
            64,
            1,
            3,
            true,
        )];
        let advisories = FirmwareInventoryReport::detect_security_advisories(&entities, true);
        assert_eq!(
            advisories,
            vec![FirmwareSecurityAdvisory::BootloaderModeActive {
                bootloader_prefix: "BOT64".to_owned(),
            }]
        );
    }
}
