//! Ten-gate DFU preflight safety evaluator and sealed permit issuer.
//!
//! Every DFU transfer (`0x00d0` or `0x00d1`) must pass all mandatory gates in
//! [`evaluate_preflight`] before [`authorize_and_issue_permit`] will mint a
//! non-cloneable [`DfuExecutionPermit`].

use openlogi_core::firmware::{
    DfuPreflightCheck, DfuPreflightReport, DfuProtocolClass, FirmwareInventoryReport,
    FirmwareTransportKind, VerifiedFirmwareBundle, check_bundle_compatibility,
};

use crate::dfu::DfuError;
use crate::write_guard::{DfuExecutionPermit, issue_dfu_permit};

/// Minimum required wireless device battery percentage (`30%`) when not on USB
/// or actively charging.
pub const MIN_DEVICE_BATTERY_PERCENT: u8 = 30;

/// Minimum required host battery percentage (`25%`) when running off AC power.
pub const MIN_HOST_BATTERY_PERCENT: u8 = 25;

/// Logitech host background executables known to contend for exclusive HID
/// handles during firmware updates.
pub const CONFLICTING_LOGITECH_PROCESSES: &[&str] = &[
    "logioptionsplus_agent.exe",
    "lghub_agent.exe",
    "LogiTuneAgent.exe",
    "LogiBolt.exe",
    "FirmwareUpdateTool.exe",
];

/// Host environment facts inspected during DFU preflight evaluation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreflightHostContext {
    /// Active conflicting Logitech host processes detected on the system.
    pub active_conflicting_processes: Vec<String>,
    /// Whether the host machine is currently running on AC wall power.
    pub host_on_ac_power: bool,
    /// Host battery percentage (`0..=100`), if battery-powered and readable.
    pub host_battery_percent: Option<u8>,
    /// Explicit user confirmation that devices paired to a receiver will
    /// temporarily disconnect while the receiver updates.
    pub confirm_receiver_disconnect: bool,
}

impl Default for PreflightHostContext {
    fn default() -> Self {
        Self {
            active_conflicting_processes: Vec::new(),
            host_on_ac_power: true,
            host_battery_percent: None,
            confirm_receiver_disconnect: false,
        }
    }
}

/// Filter a list of running host process names down to those matching
/// [`CONFLICTING_LOGITECH_PROCESSES`] (case-insensitive).
#[must_use]
pub fn filter_conflicting_processes<I, S>(running_processes: I) -> Vec<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut found = Vec::new();
    for proc_name in running_processes {
        let name = proc_name.as_ref().trim();
        let is_conflict = CONFLICTING_LOGITECH_PROCESSES
            .iter()
            .any(|known| known.eq_ignore_ascii_case(name));
        if is_conflict && !found.iter().any(|existing: &String| existing.eq_ignore_ascii_case(name))
        {
            found.push(name.to_owned());
        }
    }
    found
}

/// Evaluate all mandatory DFU preflight safety gates against `bundle`,
/// `report`, and `host`, returning a structured [`DfuPreflightReport`].
#[must_use]
pub fn evaluate_preflight(
    bundle: &VerifiedFirmwareBundle,
    report: &FirmwareInventoryReport,
    host: &PreflightHostContext,
) -> DfuPreflightReport {
    let checks = vec![
        check_foreign_processes(host),
        check_bundle_integrity(bundle),
        check_protocol_whitelist(report),
        check_compatibility(bundle, report),
        check_transport_safety(report),
        check_device_power(report),
        check_host_power(host),
        check_receiver_disconnect_confirm(report, host),
    ];

    let blocking_reasons: Vec<String> = checks
        .iter()
        .filter(|check| !check.passed)
        .map(|check| check.detail.clone())
        .collect();
    let ready = blocking_reasons.is_empty();

    DfuPreflightReport {
        ready,
        requires_receiver_disconnect_confirm: report.is_receiver,
        checks,
        blocking_reasons,
    }
}

/// Run [`evaluate_preflight`] and issue a sealed [`DfuExecutionPermit`] ONLY
/// when every mandatory safety gate passes (`preflight.ready == true`).
pub(crate) fn authorize_and_issue_permit(
    bundle: &VerifiedFirmwareBundle,
    report: &FirmwareInventoryReport,
    host: &PreflightHostContext,
) -> Result<(DfuPreflightReport, DfuExecutionPermit), DfuError> {
    let preflight = evaluate_preflight(bundle, report, host);
    if !preflight.ready {
        return Err(DfuError::PreflightBlocked {
            reasons: preflight.blocking_reasons.clone(),
            report: preflight,
        });
    }

    let permit = issue_dfu_permit(report.device_key.clone(), report.protocol_class)?;
    Ok((preflight, permit))
}

fn check_foreign_processes(host: &PreflightHostContext) -> DfuPreflightCheck {
    if host.active_conflicting_processes.is_empty() {
        DfuPreflightCheck {
            id: "foreign_processes".to_owned(),
            passed: true,
            detail: "No conflicting Logitech host agents detected.".to_owned(),
        }
    } else {
        DfuPreflightCheck {
            id: "foreign_processes".to_owned(),
            passed: false,
            detail: format!(
                "Conflicting Logitech host processes must be closed before DFU: {}",
                host.active_conflicting_processes.join(", ")
            ),
        }
    }
}

fn check_bundle_integrity(bundle: &VerifiedFirmwareBundle) -> DfuPreflightCheck {
    let valid_sha256 = bundle.sha256_hex.len() == 64
        && bundle
            .sha256_hex
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit());
    let has_payload = bundle.payload_len > 0;

    if valid_sha256 && has_payload {
        let sig_note = if bundle.jcat_verified && bundle.pkcs7_signature_present {
            "JCat SHA-256 and signature metadata verified; chip hardware signature check remains mandatory"
        } else if bundle.jcat_verified {
            "JCat SHA-256 verified; chip hardware signature check remains mandatory"
        } else {
            "SHA-256 verified for standalone signed .dfu; chip hardware signature check remains mandatory"
        };
        DfuPreflightCheck {
            id: "bundle_integrity".to_owned(),
            passed: true,
            detail: format!(
                "Bundle payload ({} bytes) passed digest validation ({sig_note}).",
                bundle.payload_len
            ),
        }
    } else if !valid_sha256 {
        DfuPreflightCheck {
            id: "bundle_integrity".to_owned(),
            passed: false,
            detail: "Firmware bundle SHA-256 digest is missing or malformed (must be 64 hex chars)."
                .to_owned(),
        }
    } else {
        DfuPreflightCheck {
            id: "bundle_integrity".to_owned(),
            passed: false,
            detail: "Firmware bundle payload is empty (0 bytes).".to_owned(),
        }
    }
}

fn check_protocol_whitelist(report: &FirmwareInventoryReport) -> DfuPreflightCheck {
    match report.protocol_class {
        DfuProtocolClass::DualBankResumableD1 => DfuPreflightCheck {
            id: "protocol_whitelist".to_owned(),
            passed: true,
            detail: "Protocol Class 1A (0x00d1 dual-bank resumable DFU) is permitted.".to_owned(),
        },
        DfuProtocolClass::SignedBootloaderD0 => DfuPreflightCheck {
            id: "protocol_whitelist".to_owned(),
            passed: true,
            detail: "Protocol Class 1B (0x00c2/0x00c3 + 0x00d0 chip-signed bootloader) is permitted."
                .to_owned(),
        },
        DfuProtocolClass::RawIcpFlashHardBlocked => DfuPreflightCheck {
            id: "protocol_whitelist".to_owned(),
            passed: false,
            detail: "Protocol Class 3 (RQR12/RQR24/U00 raw ICP or UVC flash) is permanently blocked."
                .to_owned(),
        },
        DfuProtocolClass::LegacyUnsignedD0Blocked => DfuPreflightCheck {
            id: "protocol_whitelist".to_owned(),
            passed: false,
            detail: "Protocol Class 2 (legacy unsigned 0x00c0/0x00c1 DFU) is blocked.".to_owned(),
        },
        DfuProtocolClass::ReadOnlyOnly => DfuPreflightCheck {
            id: "protocol_whitelist".to_owned(),
            passed: false,
            detail: "Protocol Class 0 (read-only device with no supported DFU protocol) cannot be flashed."
                .to_owned(),
        },
    }
}

fn check_compatibility(
    bundle: &VerifiedFirmwareBundle,
    report: &FirmwareInventoryReport,
) -> DfuPreflightCheck {
    match check_bundle_compatibility(bundle, report) {
        Ok(matched) => DfuPreflightCheck {
            id: "bundle_compatibility".to_owned(),
            passed: true,
            detail: format!(
                "Bundle {} ({}) matches entity #{} ({} {}) and satisfies anti-downgrade rules.",
                bundle.magic_prefix,
                bundle.version_string(),
                matched.entity_index,
                matched.prefix,
                matched.version_string()
            ),
        },
        Err(err) => DfuPreflightCheck {
            id: "bundle_compatibility".to_owned(),
            passed: false,
            detail: err.to_string(),
        },
    }
}

fn check_transport_safety(report: &FirmwareInventoryReport) -> DfuPreflightCheck {
    if report.transport.allows_protocol(report.protocol_class) {
        DfuPreflightCheck {
            id: "transport_safety".to_owned(),
            passed: true,
            detail: format!(
                "Transport {:?} is safe for {:?}.",
                report.transport, report.protocol_class
            ),
        }
    } else if report.transport == FirmwareTransportKind::BluetoothDirect
        && report.protocol_class == DfuProtocolClass::SignedBootloaderD0
    {
        DfuPreflightCheck {
            id: "transport_safety".to_owned(),
            passed: false,
            detail: "0x00d0 bootloader DFU is blocked over direct Bluetooth; connect via USB or Bolt receiver."
                .to_owned(),
        }
    } else {
        DfuPreflightCheck {
            id: "transport_safety".to_owned(),
            passed: false,
            detail: format!(
                "Transport {:?} is not permitted for protocol class {:?}.",
                report.transport, report.protocol_class
            ),
        }
    }
}

fn check_device_power(report: &FirmwareInventoryReport) -> DfuPreflightCheck {
    if report.is_receiver {
        return DfuPreflightCheck {
            id: "device_power".to_owned(),
            passed: true,
            detail: "Target is a host-powered USB receiver.".to_owned(),
        };
    }
    if report.transport == FirmwareTransportKind::Usb {
        return DfuPreflightCheck {
            id: "device_power".to_owned(),
            passed: true,
            detail: "Target is connected over wired USB power.".to_owned(),
        };
    }
    if report.charging {
        return DfuPreflightCheck {
            id: "device_power".to_owned(),
            passed: true,
            detail: "Target wireless device is actively charging.".to_owned(),
        };
    }
    match report.battery_percent {
        Some(percent) if percent >= MIN_DEVICE_BATTERY_PERCENT => DfuPreflightCheck {
            id: "device_power".to_owned(),
            passed: true,
            detail: format!(
                "Wireless device battery ({percent}%) meets the {MIN_DEVICE_BATTERY_PERCENT}% minimum."
            ),
        },
        Some(percent) => DfuPreflightCheck {
            id: "device_power".to_owned(),
            passed: false,
            detail: format!(
                "Wireless device battery ({percent}%) is below the required {MIN_DEVICE_BATTERY_PERCENT}% minimum."
            ),
        },
        None if report.in_bootloader_recovery => DfuPreflightCheck {
            id: "device_power".to_owned(),
            passed: true,
            detail: "Device is in minimal bootloader recovery mode (battery telemetry is not exposed by recovery bootloader; keep charging power connected during reflash)."
                .to_owned(),
        },
        None => DfuPreflightCheck {
            id: "device_power".to_owned(),
            passed: false,
            detail: format!(
                "Wireless device battery level could not be read; at least {MIN_DEVICE_BATTERY_PERCENT}% charge or USB power is required."
            ),
        },
    }
}

fn check_host_power(host: &PreflightHostContext) -> DfuPreflightCheck {
    if host.host_on_ac_power {
        return DfuPreflightCheck {
            id: "host_power".to_owned(),
            passed: true,
            detail: "Host system is connected to AC power.".to_owned(),
        };
    }
    match host.host_battery_percent {
        Some(percent) if percent >= MIN_HOST_BATTERY_PERCENT => DfuPreflightCheck {
            id: "host_power".to_owned(),
            passed: true,
            detail: format!(
                "Host battery ({percent}%) meets the {MIN_HOST_BATTERY_PERCENT}% minimum."
            ),
        },
        Some(percent) => DfuPreflightCheck {
            id: "host_power".to_owned(),
            passed: false,
            detail: format!(
                "Host battery ({percent}%) is below the required {MIN_HOST_BATTERY_PERCENT}% minimum off AC power."
            ),
        },
        None => DfuPreflightCheck {
            id: "host_power".to_owned(),
            passed: false,
            detail: format!(
                "Host is off AC power and battery level is unknown; connect AC power or ensure >= {MIN_HOST_BATTERY_PERCENT}% host battery."
            ),
        },
    }
}

fn check_receiver_disconnect_confirm(
    report: &FirmwareInventoryReport,
    host: &PreflightHostContext,
) -> DfuPreflightCheck {
    if !report.is_receiver {
        DfuPreflightCheck {
            id: "receiver_disconnect_confirm".to_owned(),
            passed: true,
            detail: "Target is not a wireless receiver; receiver disconnect confirmation not required."
                .to_owned(),
        }
    } else if host.confirm_receiver_disconnect {
        DfuPreflightCheck {
            id: "receiver_disconnect_confirm".to_owned(),
            passed: true,
            detail: "User confirmed temporary disconnect of devices paired to this receiver."
                .to_owned(),
        }
    } else {
        DfuPreflightCheck {
            id: "receiver_disconnect_confirm".to_owned(),
            passed: false,
            detail: "Updating a wireless receiver temporarily disconnects paired peripherals; explicit user confirmation is required."
                .to_owned(),
        }
    }
}
