//! `fluentlogi firmware` - strictly read-only firmware inspection, security
//! advisory diagnostics, and opt-in LVFS metadata lookup.
//!
//! FluentLogi never writes to device flash memory or enters bootloader mode.
//! Use Logitech's official updaters (Logi Web Connect, Logi Options+, or the
//! Logitech Firmware Update Tool) to install firmware updates.

use std::io::{self, Write};
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use clap::{Args, Subcommand};
use openlogi_core::firmware::{
    FirmwareEntityKind, FirmwareInventoryReport, FirmwareSecurityAdvisory, FirmwareTransportKind,
    LOGI_FIRMWARE_UPDATE_TOOL_URL, LOGI_OPTIONS_PLUS_URL, LOGI_WEB_CONNECT_URL,
    LvfsUpdateCandidate,
};
use openlogi_ipc::AgentClient;

use crate::agent::{self, CallFailure};

/// Timeout for multi-device HID++ `0x0003` / receiver firmware inspection over IPC.
const INSPECT_TIMEOUT: Duration = Duration::from_secs(15);
/// Timeout for opt-in LVFS HTTPS catalog queries over IPC.
const LVFS_TIMEOUT: Duration = Duration::from_secs(30);

/// Arguments for `fluentlogi firmware`.
#[derive(Debug, Args)]
pub struct FirmwareArgs {
    /// Emit machine-readable JSON output.
    #[arg(long, global = true)]
    pub json: bool,

    #[command(subcommand)]
    pub action: FirmwareCmd,
}

/// Strictly read-only subcommands under `fluentlogi firmware`.
#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum FirmwareCmd {
    /// Inspect installed firmware entities and security advisories for connected devices.
    List {
        /// Restrict inspection to one device key.
        #[arg(long, value_name = "KEY")]
        device: Option<String>,
    },
    /// Query the public LVFS catalog (manual opt-in, read-only) for matching firmware info.
    Check {
        /// Target device key from `fluentlogi firmware list`.
        #[arg(long, value_name = "KEY")]
        device: String,
    },
}

/// Dispatch `fluentlogi firmware`.
pub async fn run(args: FirmwareArgs) -> Result<()> {
    let mut stdout = io::stdout();
    match args.action {
        FirmwareCmd::List { device } => {
            let filter = normalize_optional_arg(device.as_deref(), "--device")?;
            let client = require_agent("firmware list").await?;
            run_list(&client, filter, args.json, &mut stdout).await
        }
        FirmwareCmd::Check { device } => {
            let key = normalize_required_arg(&device, "--device")?;
            let client = require_agent("firmware check").await?;
            run_check(&client, key, args.json, &mut stdout).await
        }
    }
}

async fn require_agent(command: &str) -> Result<AgentClient> {
    agent::connect().await.map_err(|err| {
        anyhow!("agent is not running ({err}); start FluentLogi before running `{command}`")
    })
}

async fn run_list(
    client: &AgentClient,
    device_key: Option<String>,
    json: bool,
    out: &mut impl Write,
) -> Result<()> {
    let ctx = agent::context_with_timeout(INSPECT_TIMEOUT);
    let reports = unwrap_rpc(
        agent::call_with_timeout(INSPECT_TIMEOUT, client.inspect_firmware(ctx, device_key)).await,
        "inspect_firmware",
    )?;
    if json {
        writeln!(out, "{}", serde_json::to_string_pretty(&reports)?)?;
    } else {
        write_list_text(&reports, out)?;
    }
    Ok(())
}

async fn run_check(
    client: &AgentClient,
    device_key: String,
    json: bool,
    out: &mut impl Write,
) -> Result<()> {
    let ctx = agent::context_with_timeout(LVFS_TIMEOUT);
    let candidates = unwrap_rpc(
        agent::call_with_timeout(LVFS_TIMEOUT, client.check_lvfs_updates(ctx, device_key.clone()))
            .await,
        "check_lvfs_updates",
    )?;
    if json {
        writeln!(out, "{}", serde_json::to_string_pretty(&candidates)?)?;
    } else {
        write_check_text(&device_key, &candidates, out)?;
    }
    Ok(())
}

fn write_list_text(reports: &[FirmwareInventoryReport], out: &mut impl Write) -> Result<()> {
    if reports.is_empty() {
        writeln!(out, "No Logitech HID++ devices or receivers detected.")?;
        return Ok(());
    }
    writeln!(
        out,
        "Read-only firmware inspection (FluentLogi never writes device flash memory):"
    )?;
    for report in reports {
        writeln!(
            out,
            "\n{} [{}] ({})",
            report.device_name,
            report.device_key,
            transport_label(report.transport)
        )?;
        if let Some(pct) = report.battery_percent {
            let suffix = if report.charging { ", charging" } else { "" };
            writeln!(out, "  Battery: {pct}%{suffix}")?;
        }
        if report.entities.is_empty() {
            writeln!(out, "  Entities: none reported (offline or HID++ 1.0 only)")?;
        } else {
            for entity in &report.entities {
                let active = if entity.active { " [active]" } else { "" };
                writeln!(
                    out,
                    "  Entity #{}: {:14} {} {}{}",
                    entity.entity_index,
                    entity_kind_label(entity.kind),
                    entity.prefix,
                    entity.version_string(),
                    active
                )?;
            }
        }
        for advisory in &report.advisories {
            match advisory {
                FirmwareSecurityAdvisory::BastilleMouseJack {
                    current_version,
                    safe_min_version,
                } => {
                    writeln!(
                        out,
                        "  [SECURITY] Vulnerable to Bastille / MouseJack ({current_version}; update to >= {safe_min_version} via {LOGI_FIRMWARE_UPDATE_TOOL_URL})"
                    )?;
                }
                FirmwareSecurityAdvisory::BootloaderModeActive { bootloader_prefix } => {
                    writeln!(
                        out,
                        "  [BOOTLOADER] Active bootloader '{bootloader_prefix}' detected. Restore firmware using Logi Options+ ({LOGI_OPTIONS_PLUS_URL}) or Logitech Firmware Update Tool ({LOGI_FIRMWARE_UPDATE_TOOL_URL})."
                    )?;
                }
            }
        }
    }
    Ok(())
}

fn write_check_text(
    device_key: &str,
    candidates: &[LvfsUpdateCandidate],
    out: &mut impl Write,
) -> Result<()> {
    if candidates.is_empty() {
        writeln!(
            out,
            "No public LVFS firmware entries found for '{device_key}'."
        )?;
        writeln!(
            out,
            "Logitech distributes most modern MX/Bolt updates exclusively through official tools:"
        )?;
        writeln!(out, "  Logi Web Connect (browser): {LOGI_WEB_CONNECT_URL}")?;
        writeln!(out, "  Logi Options+:              {LOGI_OPTIONS_PLUS_URL}")?;
        writeln!(
            out,
            "  Firmware Update Tool:       {LOGI_FIRMWARE_UPDATE_TOOL_URL}"
        )?;
        return Ok(());
    }

    writeln!(
        out,
        "Public LVFS catalog entries for '{device_key}' (read-only informational check):"
    )?;
    for candidate in candidates {
        writeln!(
            out,
            "  {} {} ({})",
            candidate.name, candidate.version, candidate.component_id
        )?;
        if !candidate.summary.is_empty() {
            writeln!(out, "    Summary: {}", candidate.summary)?;
        }
        if !candidate.release_notes.is_empty() {
            writeln!(out, "    Notes:   {}", candidate.release_notes)?;
        }
        writeln!(out, "    LVFS:    {}", candidate.download_url)?;
    }
    writeln!(
        out,
        "\nInstall updates with official Logitech tools:\n  Logi Web Connect:     {LOGI_WEB_CONNECT_URL}\n  Logi Options+:        {LOGI_OPTIONS_PLUS_URL}\n  Firmware Update Tool: {LOGI_FIRMWARE_UPDATE_TOOL_URL}"
    )?;
    Ok(())
}

const fn transport_label(transport: FirmwareTransportKind) -> &'static str {
    match transport {
        FirmwareTransportKind::Usb => "USB",
        FirmwareTransportKind::BoltReceiver => "Logi Bolt",
        FirmwareTransportKind::UnifyingReceiver => "Unifying",
        FirmwareTransportKind::BluetoothDirect => "Bluetooth",
        FirmwareTransportKind::Unknown => "Unknown",
    }
}

const fn entity_kind_label(kind: FirmwareEntityKind) -> &'static str {
    match kind {
        FirmwareEntityKind::MainApplication => "MainApp",
        FirmwareEntityKind::Bootloader => "Bootloader",
        FirmwareEntityKind::Hardware => "Hardware",
        FirmwareEntityKind::Touchpad => "Touchpad",
        FirmwareEntityKind::OpticalSensor => "OpticalSensor",
        FirmwareEntityKind::Softdevice => "Softdevice",
        FirmwareEntityKind::RfCompanionMcu => "RfCompanion",
        FirmwareEntityKind::FactoryApplication => "FactoryApp",
        FirmwareEntityKind::RgbCustomEffect => "RgbEffect",
        FirmwareEntityKind::MotorDrive => "MotorDrive",
        FirmwareEntityKind::Other(_) => "Other",
    }
}

fn unwrap_rpc<T>(res: Result<Result<T, String>, CallFailure>, op: &str) -> Result<T> {
    match res {
        Ok(Ok(val)) => Ok(val),
        Ok(Err(msg)) => bail!("{op} failed: {msg}"),
        Err(CallFailure::TimedOut) => bail!("{op} timed out waiting for the agent"),
        Err(CallFailure::Disconnected) => bail!("agent disconnected during {op}"),
    }
}

fn normalize_required_arg(raw: &str, flag: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        bail!("{flag} must not be empty");
    }
    Ok(trimmed.to_owned())
}

fn normalize_optional_arg(raw: Option<&str>, flag: &str) -> Result<Option<String>> {
    match raw {
        None => Ok(None),
        Some(value) => Ok(Some(normalize_required_arg(value, flag)?)),
    }
}

#[cfg(test)]
mod tests {
    use openlogi_core::firmware::FirmwareEntityRecord;

    use super::*;

    #[test]
    fn write_list_text_prints_entities_and_bastille_advisory() {
        let reports = vec![FirmwareInventoryReport {
            device_key: "receiver:c52b:abc".to_owned(),
            device_name: "Unifying Receiver".to_owned(),
            transport: FirmwareTransportKind::UnifyingReceiver,
            is_receiver: true,
            entities: vec![FirmwareEntityRecord {
                entity_index: 0,
                kind: FirmwareEntityKind::MainApplication,
                prefix: "RQR12".to_owned(),
                major: 12,
                minor: 7,
                build: 29,
                active: true,
                transport_pid: Some(0xc52b),
            }],
            in_bootloader_mode: false,
            battery_percent: None,
            charging: false,
            advisories: vec![FirmwareSecurityAdvisory::BastilleMouseJack {
                current_version: "12.07.0029".to_owned(),
                safe_min_version: "12.08.0000".to_owned(),
            }],
            lvfs_guid_hint: None,
        }];
        let mut buf = Vec::new();
        write_list_text(&reports, &mut buf).expect("render list");
        let text = String::from_utf8(buf).expect("utf8");
        assert!(text.contains("RQR12 12.07.0029 [active]"));
        assert!(text.contains("MouseJack"));
        assert!(text.contains(LOGI_FIRMWARE_UPDATE_TOOL_URL));
    }

    #[test]
    fn write_check_text_empty_points_to_official_logitech_updaters() {
        let mut buf = Vec::new();
        write_check_text("unit:mx3s", &[], &mut buf).expect("render empty check");
        let text = String::from_utf8(buf).expect("utf8");
        assert!(text.contains(LOGI_WEB_CONNECT_URL));
        assert!(text.contains(LOGI_OPTIONS_PLUS_URL));
        assert!(text.contains(LOGI_FIRMWARE_UPDATE_TOOL_URL));
    }
}
