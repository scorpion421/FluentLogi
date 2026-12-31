//! `fluentlogi firmware` - inspect firmware, check opt-in LVFS updates, verify
//! `.cab`/`.dfu` bundles (offline or with live 10-gate preflight), run
//! hardware-signed DFU updates with explicit bank-switch confirmation, and
//! perform keyboard-only `BOT` bootloader recovery without a working mouse.

use std::borrow::Cow;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow, bail};
use clap::{Args, Subcommand};
use openlogi_core::firmware::verify::load_and_verify_bundle;
use openlogi_core::firmware::{
    BootloaderRecoveryAction, DfuPreflightReport, DfuProgressPhase, DfuProtocolClass,
    DfuSessionStatus, FirmwareBundleFormat, FirmwareEntityKind, FirmwareInventoryReport,
    FirmwareSecurityAdvisory, FirmwareTransportKind, LvfsUpdateCandidate, VerifiedFirmwareBundle,
};
use openlogi_core::paths::{DFU_JOURNAL_FILE, dfu_journal_path};
use openlogi_ipc::{AgentClient, FirmwareVerificationResult};
use serde::Serialize;

use crate::agent::{self, CallFailure};

/// Timeout for multi-device HID++ `0x0003` firmware inspection over IPC.
const INSPECT_TIMEOUT: Duration = Duration::from_secs(15);
/// Timeout for opt-in LVFS HTTPS catalog queries over IPC.
const LVFS_TIMEOUT: Duration = Duration::from_secs(30);
/// Timeout for bundle unpacking and 10-gate live preflight verification.
const VERIFY_TIMEOUT: Duration = Duration::from_secs(15);
/// Timeout for starting, confirming, or recovering a DFU session.
const CONTROL_TIMEOUT: Duration = Duration::from_secs(30);
/// Timeout for quick status and cancel RPCs.
const STATUS_TIMEOUT: Duration = Duration::from_secs(5);
/// Polling cadence while tracking an active DFU or recovery session.
const POLL_INTERVAL: Duration = Duration::from_millis(250);

/// Arguments for `fluentlogi firmware`.
#[derive(Debug, Args)]
pub struct FirmwareArgs {
    /// Emit machine-readable JSON output.
    #[arg(long, global = true)]
    pub json: bool,

    #[command(subcommand)]
    pub action: FirmwareCmd,
}

/// Subcommands under `fluentlogi firmware`.
#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum FirmwareCmd {
    /// Inspect firmware entities, DFU safety class, and advisories for connected devices.
    List {
        /// Restrict inspection to one device key.
        #[arg(long, value_name = "KEY")]
        device: Option<String>,
    },
    /// Query LVFS (manual opt-in) for matching firmware updates for a device.
    Check {
        /// Target device key from `fluentlogi firmware list`.
        #[arg(long, value_name = "KEY")]
        device: String,
    },
    /// Verify a local `.cab` or `.dfu` bundle (offline, or with live 10-gate preflight when `--device` is given).
    Verify {
        /// Path to a local `.cab` or `.dfu` firmware bundle.
        #[arg(value_name = "BUNDLE_PATH")]
        bundle_path: PathBuf,
        /// Target device key to also evaluate all 10 live safety preflight gates.
        #[arg(long, value_name = "KEY")]
        device: Option<String>,
        /// Acknowledge temporary disconnection of devices paired to a receiver being updated.
        #[arg(long)]
        confirm_receiver_disconnect: bool,
    },
    /// Apply a verified firmware bundle to a device and track progress cleanly.
    Apply {
        /// Path to a local `.cab` or `.dfu` firmware bundle.
        #[arg(value_name = "BUNDLE_PATH")]
        bundle_path: PathBuf,
        /// Target device key from `fluentlogi firmware list`.
        #[arg(long, value_name = "KEY")]
        device: String,
        /// Acknowledge temporary disconnection of devices paired to a receiver being updated.
        #[arg(long)]
        confirm_receiver_disconnect: bool,
    },
    /// Explicitly confirm bank activation on a dual-bank (`0x00d1`) firmware update session.
    ConfirmSwitch {
        /// Active session identifier printed by `fluentlogi firmware apply` or `status`.
        #[arg(long, value_name = "SESSION_ID")]
        session: String,
    },
    /// Cancel an active firmware update session when it is in a cancellable phase.
    Cancel {
        /// Active session identifier printed by `fluentlogi firmware apply` or `status`.
        #[arg(long, value_name = "SESSION_ID")]
        session: String,
    },
    /// Keyboard-only emergency recovery for a device stuck in `BOT` bootloader mode.
    Recover {
        /// Target device key from `fluentlogi firmware list`.
        #[arg(long, value_name = "KEY")]
        device: String,
        #[command(flatten)]
        action: RecoverActionArgs,
    },
    /// Show the current or last firmware update session status and `dfu-journal.jsonl` path.
    Status,
}

/// Mutually exclusive bootloader recovery actions for `fluentlogi firmware recover`.
#[derive(Debug, Clone, PartialEq, Eq, Args)]
#[group(required = true, multiple = false)]
pub struct RecoverActionArgs {
    /// Ask the device bootloader to exit back into the installed application image.
    #[arg(long)]
    pub exit_bootloader: bool,
    /// Reflash the bootloader-mode device using a local `.cab` or `.dfu` bundle.
    #[arg(long, value_name = "BUNDLE_PATH")]
    pub file: Option<PathBuf>,
}

impl RecoverActionArgs {
    fn into_ipc_action(self) -> Result<BootloaderRecoveryAction> {
        if self.exit_bootloader {
            Ok(BootloaderRecoveryAction::ExitBootloader)
        } else if let Some(path) = self.file {
            Ok(BootloaderRecoveryAction::ReflashBundle {
                bundle_path: resolve_ipc_bundle_path(&path),
            })
        } else {
            bail!("specify either --exit-bootloader or --file <bundle_path>")
        }
    }
}

#[derive(Debug, Serialize)]
struct FirmwareCancelJson {
    session_id: String,
    cancelled: bool,
}

#[derive(Debug, Serialize)]
struct FirmwareStatusJson {
    active: bool,
    session: Option<DfuSessionStatus>,
    journal_path: String,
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
            run_check(&client, &key, args.json, &mut stdout).await
        }
        FirmwareCmd::Verify {
            bundle_path,
            device,
            confirm_receiver_disconnect,
        } => {
            if let Some(raw_device) = device {
                let key = normalize_required_arg(&raw_device, "--device")?;
                let client = require_agent("firmware verify --device").await?;
                run_verify_online(
                    &client,
                    key,
                    &bundle_path,
                    confirm_receiver_disconnect,
                    args.json,
                    &mut stdout,
                )
                .await
            } else {
                run_verify_offline(&bundle_path, args.json, &mut stdout)
            }
        }
        FirmwareCmd::Apply {
            bundle_path,
            device,
            confirm_receiver_disconnect,
        } => {
            let key = normalize_required_arg(&device, "--device")?;
            let client = require_agent("firmware apply").await?;
            run_apply(
                &client,
                key,
                &bundle_path,
                confirm_receiver_disconnect,
                POLL_INTERVAL,
                args.json,
                &mut stdout,
            )
            .await
        }
        FirmwareCmd::ConfirmSwitch { session } => {
            let session_id = normalize_required_arg(&session, "--session")?;
            let client = require_agent("firmware confirm-switch").await?;
            run_confirm_switch(&client, session_id, POLL_INTERVAL, args.json, &mut stdout).await
        }
        FirmwareCmd::Cancel { session } => {
            let session_id = normalize_required_arg(&session, "--session")?;
            let client = require_agent("firmware cancel").await?;
            run_cancel(&client, &session_id, args.json, &mut stdout).await
        }
        FirmwareCmd::Recover { device, action } => {
            let key = normalize_required_arg(&device, "--device")?;
            let ipc_action = action.into_ipc_action()?;
            let client = require_agent("firmware recover").await?;
            run_recover(
                &client,
                key,
                ipc_action,
                POLL_INTERVAL,
                args.json,
                &mut stdout,
            )
            .await
        }
        FirmwareCmd::Status => {
            let client = require_agent("firmware status").await?;
            run_status(&client, args.json, &mut stdout).await
        }
    }
}

async fn run_list(
    client: &AgentClient,
    device_key: Option<String>,
    json: bool,
    out: &mut impl Write,
) -> Result<()> {
    let ctx = agent::context_with_timeout(INSPECT_TIMEOUT);
    let reports = agent::call_with_timeout(INSPECT_TIMEOUT, client.inspect_firmware(ctx, device_key))
        .await
        .map_err(|failure| call_error("firmware list", failure))?
        .map_err(|err| anyhow!("{err}"))?;

    if json {
        writeln!(out, "{}", serde_json::to_string_pretty(&reports)?)?;
        return Ok(());
    }

    if reports.is_empty() {
        writeln!(
            out,
            "No Logitech devices or receivers found for firmware inspection."
        )?;
        return Ok(());
    }

    for (index, report) in reports.iter().enumerate() {
        if index > 0 {
            writeln!(out)?;
        }
        print_inventory_report(out, report)?;
    }
    Ok(())
}

async fn run_check(
    client: &AgentClient,
    device_key: &str,
    json: bool,
    out: &mut impl Write,
) -> Result<()> {
    let ctx = agent::context_with_timeout(LVFS_TIMEOUT);
    let candidates = agent::call_with_timeout(
        LVFS_TIMEOUT,
        client.check_lvfs_updates(ctx, device_key.to_owned()),
    )
    .await
    .map_err(|failure| call_error("firmware check", failure))?
    .map_err(|err| anyhow!("{err}"))?;

    if json {
        writeln!(out, "{}", serde_json::to_string_pretty(&candidates)?)?;
        return Ok(());
    }

    if candidates.is_empty() {
        writeln!(
            out,
            "No matching LVFS firmware updates found for '{device_key}'."
        )?;
        return Ok(());
    }

    writeln!(
        out,
        "LVFS firmware candidates for '{device_key}' ({} found):",
        candidates.len()
    )?;
    for candidate in &candidates {
        writeln!(out)?;
        print_lvfs_candidate(out, candidate)?;
    }
    Ok(())
}

fn run_verify_offline(bundle_path: &Path, json: bool, out: &mut impl Write) -> Result<()> {
    let loaded = load_and_verify_bundle(bundle_path)
        .with_context(|| format!("failed to verify firmware bundle {}", bundle_path.display()))?;

    if json {
        writeln!(out, "{}", serde_json::to_string_pretty(&loaded.meta)?)?;
        return Ok(());
    }

    print_verified_bundle(out, &loaded.meta)?;
    writeln!(
        out,
        "Mode: offline local verification (pass --device <key> to run live 10-gate device preflight)."
    )?;
    Ok(())
}

async fn run_verify_online(
    client: &AgentClient,
    device_key: String,
    bundle_path: &Path,
    confirm_receiver_disconnect: bool,
    json: bool,
    out: &mut impl Write,
) -> Result<()> {
    let resolved_path = resolve_ipc_bundle_path(bundle_path);
    let ctx = agent::context_with_timeout(VERIFY_TIMEOUT);
    let result: FirmwareVerificationResult = agent::call_with_timeout(
        VERIFY_TIMEOUT,
        client.verify_firmware_bundle(ctx, device_key, resolved_path, confirm_receiver_disconnect),
    )
    .await
    .map_err(|failure| call_error("firmware verify", failure))?
    .map_err(|err| anyhow!("{err}"))?;

    if json {
        writeln!(out, "{}", serde_json::to_string_pretty(&result)?)?;
        return Ok(());
    }

    print_verified_bundle(out, &result.bundle)?;
    writeln!(out)?;
    print_preflight_report(out, &result.preflight)?;
    Ok(())
}

async fn run_apply(
    client: &AgentClient,
    device_key: String,
    bundle_path: &Path,
    confirm_receiver_disconnect: bool,
    poll_interval: Duration,
    json: bool,
    out: &mut impl Write,
) -> Result<()> {
    let resolved_path = resolve_ipc_bundle_path(bundle_path);
    let ctx = agent::context_with_timeout(CONTROL_TIMEOUT);
    let initial = agent::call_with_timeout(
        CONTROL_TIMEOUT,
        client.start_firmware_update(ctx, device_key, resolved_path, confirm_receiver_disconnect),
    )
    .await
    .map_err(|failure| call_error("firmware apply", failure))?
    .map_err(|err| anyhow!("{err}"))?;

    poll_session_until_settled(client, initial, poll_interval, json, out).await?;
    Ok(())
}

async fn run_confirm_switch(
    client: &AgentClient,
    session_id: String,
    poll_interval: Duration,
    json: bool,
    out: &mut impl Write,
) -> Result<()> {
    let ctx = agent::context_with_timeout(CONTROL_TIMEOUT);
    let initial = agent::call_with_timeout(
        CONTROL_TIMEOUT,
        client.confirm_firmware_bank_switch(ctx, session_id),
    )
    .await
    .map_err(|failure| call_error("firmware confirm-switch", failure))?
    .map_err(|err| anyhow!("{err}"))?;

    poll_session_until_settled(client, initial, poll_interval, json, out).await?;
    Ok(())
}

async fn run_cancel(
    client: &AgentClient,
    session_id: &str,
    json: bool,
    out: &mut impl Write,
) -> Result<()> {
    let ctx = agent::context_with_timeout(STATUS_TIMEOUT);
    let cancelled = agent::call_with_timeout(
        STATUS_TIMEOUT,
        client.cancel_firmware_update(ctx, session_id.to_owned()),
    )
    .await
    .map_err(|failure| call_error("firmware cancel", failure))?
    .map_err(|err| anyhow!("{err}"))?;

    if json {
        let payload = FirmwareCancelJson {
            session_id: session_id.to_owned(),
            cancelled,
        };
        writeln!(out, "{}", serde_json::to_string_pretty(&payload)?)?;
        return Ok(());
    }

    if cancelled {
        writeln!(out, "[OK] Cancelled firmware update session '{session_id}'.")?;
    } else {
        writeln!(
            out,
            "[INFO] Firmware update session '{session_id}' was not active or could not be cancelled."
        )?;
    }
    Ok(())
}

async fn run_recover(
    client: &AgentClient,
    device_key: String,
    action: BootloaderRecoveryAction,
    poll_interval: Duration,
    json: bool,
    out: &mut impl Write,
) -> Result<()> {
    let ctx = agent::context_with_timeout(CONTROL_TIMEOUT);
    let initial = agent::call_with_timeout(
        CONTROL_TIMEOUT,
        client.recover_bootloader_device(ctx, device_key, action),
    )
    .await
    .map_err(|failure| call_error("firmware recover", failure))?
    .map_err(|err| anyhow!("{err}"))?;

    poll_session_until_settled(client, initial, poll_interval, json, out).await?;
    Ok(())
}

async fn run_status(client: &AgentClient, json: bool, out: &mut impl Write) -> Result<()> {
    let ctx = agent::context_with_timeout(STATUS_TIMEOUT);
    let session = agent::call_with_timeout(STATUS_TIMEOUT, client.firmware_status(ctx))
        .await
        .map_err(|failure| call_error("firmware status", failure))?;

    let journal_path = session
        .as_ref()
        .map(|s| s.journal_path.trim())
        .filter(|path| !path.is_empty())
        .map_or_else(default_journal_path, str::to_owned);

    if json {
        let payload = FirmwareStatusJson {
            active: session.as_ref().is_some_and(|s| s.phase.is_active()),
            session,
            journal_path,
        };
        writeln!(out, "{}", serde_json::to_string_pretty(&payload)?)?;
        return Ok(());
    }

    let Some(status) = session else {
        writeln!(out, "No active or recent firmware update session.")?;
        writeln!(out, "Journal: {journal_path}")?;
        return Ok(());
    };

    print_session_status(out, &status, &journal_path)?;
    Ok(())
}

async fn poll_session_until_settled(
    client: &AgentClient,
    initial: DfuSessionStatus,
    poll_interval: Duration,
    json: bool,
    out: &mut impl Write,
) -> Result<DfuSessionStatus> {
    let mut current = initial;
    if !json {
        writeln!(out, "Session:  {}", current.session_id)?;
        writeln!(out, "Device:   {} ({})", current.device_name, current.device_key)?;
        writeln!(out, "Protocol: {}", protocol_class_label(current.protocol_class))?;
        writeln!(out, "Journal:  {}", session_journal_path(&current))?;
        if !is_settled_phase(&current.phase) {
            writeln!(out, "  {}", format_phase_line(&current.phase))?;
        }
        out.flush()?;
    }

    while !is_settled_phase(&current.phase) {
        if !poll_interval.is_zero() {
            tokio::time::sleep(poll_interval).await;
        }
        let ctx = agent::context_with_timeout(STATUS_TIMEOUT);
        let next = agent::call_with_timeout(STATUS_TIMEOUT, client.firmware_status(ctx))
            .await
            .map_err(|failure| call_error("firmware status", failure))?;

        let Some(next_status) = next else {
            bail!(
                "firmware update session '{}' is no longer reported by the running agent",
                current.session_id
            );
        };
        if next_status.session_id != current.session_id {
            bail!(
                "firmware update session '{}' was superseded by session '{}'",
                current.session_id,
                next_status.session_id
            );
        }
        if next_status.phase != current.phase {
            if !json && !is_settled_phase(&next_status.phase) {
                writeln!(out, "  {}", format_phase_line(&next_status.phase))?;
                out.flush()?;
            }
            current = next_status;
        }
    }

    if json {
        writeln!(out, "{}", serde_json::to_string_pretty(&current)?)?;
    } else {
        print_settled_summary(out, &current)?;
    }

    match &current.phase {
        DfuProgressPhase::RecoverableBootloader { message } => bail!(
            "firmware session '{}' stopped in recoverable bootloader mode: {message}",
            current.session_id
        ),
        DfuProgressPhase::Failed { message } => {
            bail!("firmware session '{}' failed: {message}", current.session_id)
        }
        _ => Ok(current),
    }
}

fn print_inventory_report(out: &mut impl Write, report: &FirmwareInventoryReport) -> io::Result<()> {
    let role = if report.is_receiver {
        "receiver"
    } else {
        "peripheral"
    };
    writeln!(
        out,
        "Device: {} [key: {}] ({role})",
        report.device_name, report.device_key
    )?;
    writeln!(out, "  Transport: {}", transport_label(report.transport))?;
    writeln!(
        out,
        "  Protocol:  {}",
        protocol_class_label(report.protocol_class)
    )?;

    if let Some(percent) = report.battery_percent {
        let charging = if report.charging { " (charging)" } else { "" };
        writeln!(out, "  Battery:   {percent}%{charging}")?;
    } else if report.charging {
        writeln!(out, "  Battery:   charging")?;
    }
    if let Some(guid) = report.lvfs_guid_hint.as_deref()
        && !guid.trim().is_empty()
    {
        writeln!(out, "  LVFS GUID: {guid}")?;
    }

    print_advisories(out, report)?;

    writeln!(out, "  Entities (0x0003):")?;
    if report.entities.is_empty() {
        writeln!(out, "    (none reported)")?;
        return Ok(());
    }
    writeln!(
        out,
        "    {:<4} {:<18} {:<8} {:<11} {:<9} PID",
        "IDX", "KIND", "PREFIX", "VERSION", "STATE"
    )?;
    for entity in &report.entities {
        let kind = entity_kind_label(entity.kind);
        let prefix = if entity.prefix.trim().is_empty() {
            "-"
        } else {
            entity.prefix.trim()
        };
        let state = if entity.active { "[active]" } else { "inactive" };
        let pid = entity
            .transport_pid
            .map_or_else(|| "-".to_owned(), |id| format!("0x{id:04x}"));
        writeln!(
            out,
            "    {:<4} {kind:<18} {prefix:<8} {:<11} {state:<9} {pid}",
            entity.entity_index,
            entity.version_string(),
        )?;
    }
    Ok(())
}

fn print_advisories(out: &mut impl Write, report: &FirmwareInventoryReport) -> io::Result<()> {
    let has_bootloader_advisory = report
        .advisories
        .iter()
        .any(|adv| matches!(adv, FirmwareSecurityAdvisory::BootloaderRecoveryActive { .. }));
    if report.advisories.is_empty() && !report.in_bootloader_recovery {
        return Ok(());
    }

    writeln!(out, "  Advisories:")?;
    for advisory in &report.advisories {
        match advisory {
            FirmwareSecurityAdvisory::BastilleMouseJack {
                current_version,
                safe_min_version,
            } => writeln!(
                out,
                "    [SECURITY] Bastille / MouseJack vulnerability: installed {current_version} < safe minimum {safe_min_version}"
            )?,
            FirmwareSecurityAdvisory::BootloaderRecoveryActive { bootloader_prefix } => writeln!(
                out,
                "    [RECOVERY] BOOTLOADER RECOVERY ACTIVE ({bootloader_prefix}) - run `fluentlogi firmware recover --device {} --exit-bootloader` or `--file <bundle_path>`",
                report.device_key
            )?,
            FirmwareSecurityAdvisory::HardBlockedClass3 { prefix } => writeln!(
                out,
                "    [BLOCKED] Hard-blocked Class 3 firmware family ({prefix}): flashing is permanently disabled"
            )?,
        }
    }
    if report.in_bootloader_recovery && !has_bootloader_advisory {
        writeln!(
            out,
            "    [RECOVERY] BOOTLOADER RECOVERY ACTIVE - run `fluentlogi firmware recover --device {} --exit-bootloader` or `--file <bundle_path>`",
            report.device_key
        )?;
    }
    Ok(())
}

fn print_lvfs_candidate(out: &mut impl Write, candidate: &LvfsUpdateCandidate) -> io::Result<()> {
    writeln!(out, "  Version:       {}", candidate.version)?;
    writeln!(out, "  Component ID:  {}", candidate.component_id)?;
    if !candidate.name.trim().is_empty() {
        writeln!(out, "  Name:          {}", candidate.name.trim())?;
    }
    if !candidate.summary.trim().is_empty() {
        writeln!(out, "  Summary:       {}", candidate.summary.trim())?;
    }
    writeln!(out, "  Size:          {} bytes", candidate.size_bytes)?;
    writeln!(out, "  SHA-256:       {}", candidate.sha256_hex)?;
    writeln!(out, "  Download URL:  {}", candidate.download_url)?;
    if !candidate.matched_guid.trim().is_empty() {
        writeln!(out, "  Matched GUID:  {}", candidate.matched_guid.trim())?;
    }
    if !candidate.release_notes.trim().is_empty() {
        writeln!(out, "  Release notes: {}", candidate.release_notes.trim())?;
    }
    Ok(())
}

fn print_verified_bundle(out: &mut impl Write, bundle: &VerifiedFirmwareBundle) -> io::Result<()> {
    writeln!(out, "Verified firmware bundle:")?;
    writeln!(out, "  Source:           {}", bundle.source_path)?;
    writeln!(out, "  Format:           {}", bundle_format_label(bundle.format))?;
    writeln!(out, "  Magic prefix:     {}", bundle.magic_prefix)?;
    writeln!(out, "  Version:          {}", bundle.version_string())?;
    writeln!(out, "  Entity index:     {}", bundle.target_entity_index)?;
    writeln!(out, "  Security level:   {}", bundle.security_level)?;
    writeln!(out, "  Payload size:     {} bytes", bundle.payload_len)?;
    writeln!(out, "  SHA-256:          {}", bundle.sha256_hex)?;
    writeln!(out, "  JCat verified:    {}", yes_no(bundle.jcat_verified))?;
    writeln!(
        out,
        "  PKCS#7/GPG sig:   {}",
        yes_no(bundle.pkcs7_signature_present)
    )?;
    if let Some(notes) = bundle.release_notes.as_deref()
        && !notes.trim().is_empty()
    {
        writeln!(out, "  Release notes:    {}", notes.trim())?;
    }
    if !bundle.warnings.is_empty() {
        writeln!(out, "  Warnings:")?;
        for warning in &bundle.warnings {
            writeln!(out, "    - [WARN] {warning}")?;
        }
    }
    Ok(())
}

fn print_preflight_report(out: &mut impl Write, preflight: &DfuPreflightReport) -> io::Result<()> {
    let passed_count = preflight.checks.iter().filter(|check| check.passed).count();
    writeln!(
        out,
        "Live preflight checklist ({passed_count}/{} gates passed):",
        preflight.checks.len()
    )?;
    for check in &preflight.checks {
        let tag = if check.passed { "[PASS]" } else { "[FAIL]" };
        writeln!(out, "  {tag} {}: {}", check.id, check.detail)?;
    }
    if preflight.requires_receiver_disconnect_confirm {
        writeln!(
            out,
            "Receiver disconnect confirmation required: pass --confirm-receiver-disconnect"
        )?;
    }
    writeln!(
        out,
        "Preflight verdict: {}",
        if preflight.ready { "READY" } else { "BLOCKED" }
    )?;
    if !preflight.blocking_reasons.is_empty() {
        writeln!(out, "Blocking reasons:")?;
        for reason in &preflight.blocking_reasons {
            writeln!(out, "  - {reason}")?;
        }
    }
    Ok(())
}

fn print_session_status(
    out: &mut impl Write,
    status: &DfuSessionStatus,
    journal_path: &str,
) -> io::Result<()> {
    writeln!(out, "Firmware update session:")?;
    writeln!(out, "  Session ID:  {}", status.session_id)?;
    writeln!(out, "  Device:      {} ({})", status.device_name, status.device_key)?;
    writeln!(
        out,
        "  Protocol:    {}",
        protocol_class_label(status.protocol_class)
    )?;
    writeln!(out, "  Phase:       {}", format_phase_line(&status.phase))?;
    writeln!(out, "  Started UTC: {}", status.started_at_utc)?;
    writeln!(out, "  Can cancel:  {}", yes_no(status.can_cancel))?;
    writeln!(out, "  Journal:     {journal_path}")?;

    match &status.phase {
        DfuProgressPhase::AwaitingBankSwitchConfirm { .. } => {
            print_bank_switch_instructions(out, &status.session_id)?;
        }
        DfuProgressPhase::RecoverableBootloader { .. } => {
            print_recovery_instructions(out, &status.device_key)?;
        }
        _ => {}
    }
    Ok(())
}

fn print_settled_summary(out: &mut impl Write, status: &DfuSessionStatus) -> io::Result<()> {
    let journal = session_journal_path(status);
    match &status.phase {
        DfuProgressPhase::Completed {
            previous_version,
            new_version,
        } => {
            writeln!(
                out,
                "[OK] Firmware update completed: {previous_version} -> {new_version}"
            )?;
            writeln!(out, "Journal: {journal}")?;
        }
        DfuProgressPhase::AwaitingBankSwitchConfirm { entity_index } => {
            writeln!(
                out,
                "[ACTION REQUIRED] New firmware verified in inactive bank (entity {entity_index})."
            )?;
            print_bank_switch_instructions(out, &status.session_id)?;
            writeln!(out, "Journal: {journal}")?;
        }
        DfuProgressPhase::RecoverableBootloader { message } => {
            writeln!(
                out,
                "[RECOVERY] Device remains safely reachable in bootloader mode: {message}"
            )?;
            print_recovery_instructions(out, &status.device_key)?;
            writeln!(out, "Journal: {journal}")?;
        }
        DfuProgressPhase::Failed { message } => {
            writeln!(out, "[ERR] Firmware update failed: {message}")?;
            writeln!(out, "Journal: {journal}")?;
        }
        DfuProgressPhase::Idle => {
            writeln!(out, "[INFO] Firmware session '{}' is idle.", status.session_id)?;
            writeln!(out, "Journal: {journal}")?;
        }
        other => {
            writeln!(out, "[INFO] {}", format_phase_line(other))?;
            writeln!(out, "Journal: {journal}")?;
        }
    }
    Ok(())
}

fn print_bank_switch_instructions(out: &mut impl Write, session_id: &str) -> io::Result<()> {
    writeln!(
        out,
        "Bank switch is never performed automatically. To activate the new firmware, run:"
    )?;
    writeln!(out, "  fluentlogi firmware confirm-switch --session {session_id}")?;
    writeln!(out, "To abort without switching banks, run:")?;
    writeln!(out, "  fluentlogi firmware cancel --session {session_id}")?;
    Ok(())
}

fn print_recovery_instructions(out: &mut impl Write, device_key: &str) -> io::Result<()> {
    writeln!(out, "Keyboard-only recovery commands:")?;
    writeln!(
        out,
        "  fluentlogi firmware recover --device {device_key} --exit-bootloader"
    )?;
    writeln!(
        out,
        "  fluentlogi firmware recover --device {device_key} --file <bundle_path>"
    )?;
    Ok(())
}

fn format_phase_line(phase: &DfuProgressPhase) -> String {
    match phase {
        DfuProgressPhase::Idle => "Idle".to_owned(),
        DfuProgressPhase::Preflight => "Running 10-gate preflight safety checks...".to_owned(),
        DfuProgressPhase::QuiescingAgent => {
            "Quiescing background agent polling for exclusive device access...".to_owned()
        }
        DfuProgressPhase::WaitingForPhysicalPowerCycle { timeout_secs } => format!(
            "Waiting for physical power cycle (toggle device power switch; {timeout_secs}s remaining)..."
        ),
        DfuProgressPhase::Transferring {
            packets_sent,
            packets_total,
            bytes_sent,
            bytes_total,
        } => {
            let pct = transfer_percent(*packets_sent, *packets_total, *bytes_sent, *bytes_total);
            format!(
                "[{pct:>3}%] Transferring firmware packets ({packets_sent}/{packets_total} packets, {bytes_sent}/{bytes_total} bytes)"
            )
        }
        DfuProgressPhase::VerifyingChipSignature => {
            "Waiting for device MCU cryptographic signature verification...".to_owned()
        }
        DfuProgressPhase::AwaitingBankSwitchConfirm { entity_index } => {
            format!("Awaiting explicit bank-switch confirmation (entity {entity_index})")
        }
        DfuProgressPhase::RestartingDevice => {
            "Restarting device into newly flashed firmware...".to_owned()
        }
        DfuProgressPhase::VerifyingNewVersion => {
            "Re-enumerating device and confirming new 0x0003 firmware version...".to_owned()
        }
        DfuProgressPhase::Completed {
            previous_version,
            new_version,
        } => format!("Completed ({previous_version} -> {new_version})"),
        DfuProgressPhase::RecoverableBootloader { message } => {
            format!("Recoverable bootloader ({message})")
        }
        DfuProgressPhase::Failed { message } => format!("Failed ({message})"),
    }
}

const fn is_settled_phase(phase: &DfuProgressPhase) -> bool {
    matches!(
        phase,
        DfuProgressPhase::Idle
            | DfuProgressPhase::AwaitingBankSwitchConfirm { .. }
            | DfuProgressPhase::Completed { .. }
            | DfuProgressPhase::RecoverableBootloader { .. }
            | DfuProgressPhase::Failed { .. }
    )
}

fn transfer_percent(
    packets_sent: u32,
    packets_total: u32,
    bytes_sent: u64,
    bytes_total: u64,
) -> u64 {
    bytes_sent
        .saturating_mul(100)
        .checked_div(bytes_total)
        .or_else(|| {
            u64::from(packets_sent)
                .saturating_mul(100)
                .checked_div(u64::from(packets_total))
        })
        .unwrap_or(0)
}

const fn protocol_class_label(class: DfuProtocolClass) -> &'static str {
    match class {
        DfuProtocolClass::DualBankResumableD1 => "Dual-bank resumable (0x00d1)",
        DfuProtocolClass::SignedBootloaderD0 => "Chip-signed bootloader (0x00c2/0x00c3 + 0x00d0)",
        DfuProtocolClass::ReadOnlyOnly => "Read-only",
        DfuProtocolClass::LegacyUnsignedD0Blocked => {
            "Legacy unsigned DFU (0x00c0/0x00c1, blocked)"
        }
        DfuProtocolClass::RawIcpFlashHardBlocked => "Hard-blocked Class 3 (RQR12/RQR24 ICP)",
    }
}

const fn transport_label(transport: FirmwareTransportKind) -> &'static str {
    match transport {
        FirmwareTransportKind::Usb => "USB",
        FirmwareTransportKind::BoltReceiver => "Bolt receiver",
        FirmwareTransportKind::UnifyingReceiver => "Unifying receiver",
        FirmwareTransportKind::BluetoothDirect => "Bluetooth direct",
        FirmwareTransportKind::Unknown => "Unknown",
    }
}

fn entity_kind_label(kind: FirmwareEntityKind) -> Cow<'static, str> {
    match kind {
        FirmwareEntityKind::MainApplication => Cow::Borrowed("MainApplication"),
        FirmwareEntityKind::Bootloader => Cow::Borrowed("Bootloader"),
        FirmwareEntityKind::Hardware => Cow::Borrowed("Hardware"),
        FirmwareEntityKind::Touchpad => Cow::Borrowed("Touchpad"),
        FirmwareEntityKind::OpticalSensor => Cow::Borrowed("OpticalSensor"),
        FirmwareEntityKind::Softdevice => Cow::Borrowed("Softdevice"),
        FirmwareEntityKind::RfCompanionMcu => Cow::Borrowed("RfCompanionMcu"),
        FirmwareEntityKind::FactoryApplication => Cow::Borrowed("FactoryApplication"),
        FirmwareEntityKind::RgbCustomEffect => Cow::Borrowed("RgbCustomEffect"),
        FirmwareEntityKind::MotorDrive => Cow::Borrowed("MotorDrive"),
        FirmwareEntityKind::Other(code) => Cow::Owned(format!("Other(0x{code:02x})")),
    }
}

const fn bundle_format_label(format: FirmwareBundleFormat) -> &'static str {
    match format {
        FirmwareBundleFormat::LvfsCab => "LVFS .cab archive",
        FirmwareBundleFormat::SignedDfu => "Signed .dfu image",
    }
}

const fn yes_no(flag: bool) -> &'static str {
    if flag { "yes" } else { "no" }
}

fn session_journal_path(status: &DfuSessionStatus) -> String {
    let trimmed = status.journal_path.trim();
    if trimmed.is_empty() {
        default_journal_path()
    } else {
        trimmed.to_owned()
    }
}

fn default_journal_path() -> String {
    dfu_journal_path().map_or_else(
        |_| DFU_JOURNAL_FILE.to_owned(),
        |path| path.display().to_string(),
    )
}

fn resolve_ipc_bundle_path(path: &Path) -> String {
    if path.is_relative()
        && let Ok(cwd) = std::env::current_dir()
    {
        return cwd.join(path).display().to_string();
    }
    path.display().to_string()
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
        Some(value) => Ok(Some(normalize_required_arg(value, flag)?)),
        None => Ok(None),
    }
}

async fn require_agent(op: &str) -> Result<AgentClient> {
    agent::connect()
        .await
        .with_context(|| format!("`fluentlogi {op}` requires a running FluentLogi agent"))
}

fn call_error(op: &str, failure: CallFailure) -> anyhow::Error {
    match failure {
        CallFailure::TimedOut => anyhow!("running agent timed out during `{op}`"),
        CallFailure::Disconnected => anyhow!("running agent disconnected during `{op}`"),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::future::pending;
    use std::sync::{Arc, Mutex};

    use clap::Parser;
    use openlogi_core::firmware::{DfuPreflightCheck, FirmwareEntityRecord};
    use openlogi_ipc::testing::in_memory_agent;
    use openlogi_ipc::{AgentRequest, AgentResponse};

    use super::*;
    use crate::cmd::Command;

    type Step = Box<dyn FnOnce(AgentRequest) -> AgentResponse + Send>;

    #[derive(Debug, Parser)]
    struct TestCli {
        #[command(subcommand)]
        command: Command,
    }

    fn mock_agent(steps: Vec<Step>) -> (AgentClient, Arc<Mutex<VecDeque<Step>>>) {
        let queue = Arc::new(Mutex::new(VecDeque::from(steps)));
        let calls = Arc::clone(&queue);
        let client = in_memory_agent(
            move |request| {
                let Ok(mut guard) = calls.lock() else {
                    panic!("mock RPC queue lock poisoned");
                };
                let Some(step) = guard.pop_front() else {
                    panic!("unexpected RPC request: {request:?}");
                };
                let response = step(request);
                Box::pin(async move { Ok(response) })
            },
            pending(),
        );
        (client, queue)
    }

    fn sample_session(phase: DfuProgressPhase) -> DfuSessionStatus {
        DfuSessionStatus {
            session_id: "dfu-session-01".to_owned(),
            device_key: "unit:mx3s".to_owned(),
            device_name: "MX Master 3S".to_owned(),
            phase,
            protocol_class: DfuProtocolClass::DualBankResumableD1,
            started_at_utc: "2026-04-20T10:00:00Z".to_owned(),
            journal_path: "logs/dfu-journal.jsonl".to_owned(),
            can_cancel: true,
        }
    }

    #[test]
    fn parses_list_check_and_status_subcommands() -> Result<()> {
        let bare_list = TestCli::try_parse_from(["fluentlogi", "firmware", "list"])?;
        match bare_list.command {
            Command::Firmware(args) => {
                assert!(!args.json);
                assert_eq!(args.action, FirmwareCmd::List { device: None });
            }
            other => bail!("expected Firmware(List), got {other:?}"),
        }

        let filtered_list = TestCli::try_parse_from([
            "fluentlogi",
            "firmware",
            "list",
            "--device",
            "unit:mx3s",
            "--json",
        ])?;
        match filtered_list.command {
            Command::Firmware(args) => {
                assert!(args.json);
                assert_eq!(
                    args.action,
                    FirmwareCmd::List {
                        device: Some("unit:mx3s".to_owned()),
                    }
                );
            }
            other => bail!("expected Firmware(List), got {other:?}"),
        }

        let global_json_list =
            TestCli::try_parse_from(["fluentlogi", "firmware", "--json", "list"])?;
        match global_json_list.command {
            Command::Firmware(args) => {
                assert!(args.json);
                assert_eq!(args.action, FirmwareCmd::List { device: None });
            }
            other => bail!("expected Firmware(List), got {other:?}"),
        }

        let check = TestCli::try_parse_from([
            "fluentlogi",
            "firmware",
            "check",
            "--device",
            "unit:mx3s",
            "--json",
        ])?;
        match check.command {
            Command::Firmware(args) => {
                assert!(args.json);
                assert_eq!(
                    args.action,
                    FirmwareCmd::Check {
                        device: "unit:mx3s".to_owned(),
                    }
                );
            }
            other => bail!("expected Firmware(Check), got {other:?}"),
        }

        let Err(_) = TestCli::try_parse_from(["fluentlogi", "firmware", "check"]) else {
            bail!("expected parse failure for missing --device");
        };

        let status = TestCli::try_parse_from(["fluentlogi", "firmware", "status", "--json"])?;
        match status.command {
            Command::Firmware(args) => {
                assert!(args.json);
                assert_eq!(args.action, FirmwareCmd::Status);
            }
            other => bail!("expected Firmware(Status), got {other:?}"),
        }

        let Err(_) = TestCli::try_parse_from(["fluentlogi", "firmware"]) else {
            bail!("expected parse failure for missing firmware subcommand");
        };
        Ok(())
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "verifies clap parsing across verify, apply, confirm-switch, and cancel subcommands"
    )]
    fn parses_verify_apply_confirm_switch_and_cancel_subcommands() -> Result<()> {
        let offline_verify =
            TestCli::try_parse_from(["fluentlogi", "firmware", "verify", "bundle.cab"])?;
        match offline_verify.command {
            Command::Firmware(args) => {
                assert!(!args.json);
                assert_eq!(
                    args.action,
                    FirmwareCmd::Verify {
                        bundle_path: PathBuf::from("bundle.cab"),
                        device: None,
                        confirm_receiver_disconnect: false,
                    }
                );
            }
            other => bail!("expected Firmware(Verify), got {other:?}"),
        }

        let online_verify = TestCli::try_parse_from([
            "fluentlogi",
            "firmware",
            "verify",
            "bundle.dfu",
            "--device",
            "bolt:rx1",
            "--confirm-receiver-disconnect",
            "--json",
        ])?;
        match online_verify.command {
            Command::Firmware(args) => {
                assert!(args.json);
                assert_eq!(
                    args.action,
                    FirmwareCmd::Verify {
                        bundle_path: PathBuf::from("bundle.dfu"),
                        device: Some("bolt:rx1".to_owned()),
                        confirm_receiver_disconnect: true,
                    }
                );
            }
            other => bail!("expected Firmware(Verify), got {other:?}"),
        }

        let apply = TestCli::try_parse_from([
            "fluentlogi",
            "firmware",
            "apply",
            "fw.cab",
            "--device",
            "unit:mx3s",
            "--confirm-receiver-disconnect",
        ])?;
        match apply.command {
            Command::Firmware(args) => {
                assert!(!args.json);
                assert_eq!(
                    args.action,
                    FirmwareCmd::Apply {
                        bundle_path: PathBuf::from("fw.cab"),
                        device: "unit:mx3s".to_owned(),
                        confirm_receiver_disconnect: true,
                    }
                );
            }
            other => bail!("expected Firmware(Apply), got {other:?}"),
        }

        let Err(_) = TestCli::try_parse_from(["fluentlogi", "firmware", "apply", "fw.cab"]) else {
            bail!("expected parse failure for apply without --device");
        };

        let confirm = TestCli::try_parse_from([
            "fluentlogi",
            "firmware",
            "confirm-switch",
            "--session",
            "sess-99",
            "--json",
        ])?;
        match confirm.command {
            Command::Firmware(args) => {
                assert!(args.json);
                assert_eq!(
                    args.action,
                    FirmwareCmd::ConfirmSwitch {
                        session: "sess-99".to_owned(),
                    }
                );
            }
            other => bail!("expected Firmware(ConfirmSwitch), got {other:?}"),
        }

        let cancel = TestCli::try_parse_from([
            "fluentlogi",
            "firmware",
            "cancel",
            "--session",
            "sess-99",
        ])?;
        match cancel.command {
            Command::Firmware(args) => {
                assert!(!args.json);
                assert_eq!(
                    args.action,
                    FirmwareCmd::Cancel {
                        session: "sess-99".to_owned(),
                    }
                );
            }
            other => bail!("expected Firmware(Cancel), got {other:?}"),
        }

        let Err(_) = TestCli::try_parse_from(["fluentlogi", "firmware", "confirm-switch"]) else {
            bail!("expected parse failure for confirm-switch without --session");
        };
        let Err(_) = TestCli::try_parse_from(["fluentlogi", "firmware", "cancel"]) else {
            bail!("expected parse failure for cancel without --session");
        };
        Ok(())
    }

    #[test]
    fn parses_recover_subcommand_and_enforces_mutually_exclusive_actions() -> Result<()> {
        let exit_boot = TestCli::try_parse_from([
            "fluentlogi",
            "firmware",
            "recover",
            "--device",
            "unit:mx3s",
            "--exit-bootloader",
        ])?;
        match exit_boot.command {
            Command::Firmware(args) => {
                assert!(!args.json);
                assert_eq!(
                    args.action,
                    FirmwareCmd::Recover {
                        device: "unit:mx3s".to_owned(),
                        action: RecoverActionArgs {
                            exit_bootloader: true,
                            file: None,
                        },
                    }
                );
            }
            other => bail!("expected Firmware(Recover), got {other:?}"),
        }

        let reflash = TestCli::try_parse_from([
            "fluentlogi",
            "firmware",
            "recover",
            "--device",
            "unit:mx3s",
            "--file",
            "rescue.cab",
            "--json",
        ])?;
        match reflash.command {
            Command::Firmware(args) => {
                assert!(args.json);
                assert_eq!(
                    args.action,
                    FirmwareCmd::Recover {
                        device: "unit:mx3s".to_owned(),
                        action: RecoverActionArgs {
                            exit_bootloader: false,
                            file: Some(PathBuf::from("rescue.cab")),
                        },
                    }
                );
            }
            other => bail!("expected Firmware(Recover), got {other:?}"),
        }

        // Neither --exit-bootloader nor --file must fail.
        let Err(_) =
            TestCli::try_parse_from(["fluentlogi", "firmware", "recover", "--device", "unit:mx3s"])
        else {
            bail!("expected parse failure when neither recovery action is set");
        };
        // Both --exit-bootloader and --file must fail.
        let Err(_) = TestCli::try_parse_from([
            "fluentlogi",
            "firmware",
            "recover",
            "--device",
            "unit:mx3s",
            "--exit-bootloader",
            "--file",
            "rescue.cab",
        ]) else {
            bail!("expected parse failure when both recovery actions are set");
        };
        // Missing --device must fail.
        let Err(_) =
            TestCli::try_parse_from(["fluentlogi", "firmware", "recover", "--exit-bootloader"])
        else {
            bail!("expected parse failure when --device is omitted");
        };
        Ok(())
    }

    #[test]
    fn offline_verify_validates_local_signed_dfu_without_agent() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("mpm_test.dfu");
        let mut bytes = vec![0u8; 32];
        bytes[0] = 0; // entity index
        bytes[1..4].copy_from_slice(b"MPM");
        bytes[4..9].copy_from_slice(b"22.01");
        bytes[11] = 1; // encryption mode
        bytes[13] = 1; // security level
        bytes[14..16].copy_from_slice(&6u16.to_be_bytes());
        bytes[16..32].fill(0xAA);
        std::fs::write(&path, &bytes)?;

        let mut text_out = Vec::new();
        run_verify_offline(&path, false, &mut text_out)?;
        let text = String::from_utf8(text_out)?;
        assert!(text.is_ascii());
        assert!(text.contains("Signed .dfu image"));
        assert!(text.contains("Magic prefix:     MPM"));
        assert!(text.contains("Version:          22.01.0006"));
        assert!(text.contains("JCat verified:    no"));
        assert!(text.contains("offline local verification"));

        let mut json_out = Vec::new();
        run_verify_offline(&path, true, &mut json_out)?;
        let parsed: VerifiedFirmwareBundle = serde_json::from_slice(&json_out)?;
        assert_eq!(parsed.magic_prefix, "MPM");
        assert_eq!(parsed.version_string(), "22.01.0006");
        assert!(!parsed.jcat_verified);
        Ok(())
    }

    #[tokio::test]
    async fn list_renders_safety_classes_entities_and_advisories() -> Result<()> {
        let report = FirmwareInventoryReport {
            device_key: "unifying:rx1".to_owned(),
            device_name: "Unifying Receiver".to_owned(),
            transport: FirmwareTransportKind::UnifyingReceiver,
            is_receiver: true,
            entities: vec![
                FirmwareEntityRecord {
                    entity_index: 0,
                    kind: FirmwareEntityKind::MainApplication,
                    prefix: "RQR12".to_owned(),
                    major: 12,
                    minor: 1,
                    build: 19,
                    active: true,
                    transport_pid: Some(0xc52b),
                },
                FirmwareEntityRecord {
                    entity_index: 1,
                    kind: FirmwareEntityKind::Bootloader,
                    prefix: "BOT".to_owned(),
                    major: 1,
                    minor: 2,
                    build: 3,
                    active: false,
                    transport_pid: None,
                },
            ],
            protocol_class: DfuProtocolClass::RawIcpFlashHardBlocked,
            in_bootloader_recovery: true,
            battery_percent: None,
            charging: false,
            advisories: vec![
                FirmwareSecurityAdvisory::BastilleMouseJack {
                    current_version: "12.01.0019".to_owned(),
                    safe_min_version: "12.08.0000".to_owned(),
                },
                FirmwareSecurityAdvisory::BootloaderRecoveryActive {
                    bootloader_prefix: "BOT".to_owned(),
                },
                FirmwareSecurityAdvisory::HardBlockedClass3 {
                    prefix: "RQR12".to_owned(),
                },
            ],
            lvfs_guid_hint: None,
        };

        let (client, queue) = mock_agent(vec![Box::new(move |request| {
            let AgentRequest::InspectFirmware { device_key } = request else {
                panic!("expected InspectFirmware, got {request:?}");
            };
            assert_eq!(device_key, None);
            AgentResponse::InspectFirmware(Ok(vec![report]))
        })]);

        let mut out = Vec::new();
        run_list(&client, None, false, &mut out).await?;
        let text = String::from_utf8(out)?;
        assert!(text.is_ascii());
        assert!(text.contains("Hard-blocked Class 3 (RQR12/RQR24 ICP)"));
        assert!(text.contains("MainApplication"));
        assert!(text.contains("12.01.0019"));
        assert!(text.contains("[active]"));
        assert!(text.contains("Bastille / MouseJack"));
        assert!(text.contains("BOOTLOADER RECOVERY ACTIVE"));
        assert!(queue.lock().is_ok_and(|q| q.is_empty()));
        Ok(())
    }

    #[tokio::test]
    async fn apply_polls_until_bank_switch_and_never_auto_switches() -> Result<()> {
        let initial = sample_session(DfuProgressPhase::Preflight);
        let transferring = sample_session(DfuProgressPhase::Transferring {
            packets_sent: 50,
            packets_total: 100,
            bytes_sent: 800,
            bytes_total: 1600,
        });
        let awaiting = sample_session(DfuProgressPhase::AwaitingBankSwitchConfirm {
            entity_index: 0,
        });

        let (client, queue) = mock_agent(vec![
            Box::new(move |request| {
                let AgentRequest::StartFirmwareUpdate {
                    device_key,
                    confirm_receiver_disconnect,
                    ..
                } = request
                else {
                    panic!("expected StartFirmwareUpdate, got {request:?}");
                };
                assert_eq!(device_key, "unit:mx3s");
                assert!(!confirm_receiver_disconnect);
                AgentResponse::StartFirmwareUpdate(Ok(initial))
            }),
            Box::new(move |request| {
                assert!(matches!(request, AgentRequest::FirmwareStatus {}));
                AgentResponse::FirmwareStatus(Some(transferring))
            }),
            Box::new(move |request| {
                assert!(matches!(request, AgentRequest::FirmwareStatus {}));
                AgentResponse::FirmwareStatus(Some(awaiting))
            }),
        ]);

        let mut out = Vec::new();
        run_apply(
            &client,
            "unit:mx3s".to_owned(),
            Path::new("fw.cab"),
            false,
            Duration::ZERO,
            false,
            &mut out,
        )
        .await?;

        let text = String::from_utf8(out)?;
        assert!(text.is_ascii());
        assert!(text.contains("[ 50%] Transferring firmware packets"));
        assert!(text.contains("fluentlogi firmware confirm-switch --session dfu-session-01"));
        assert!(queue.lock().is_ok_and(|q| q.is_empty()));
        Ok(())
    }

    #[tokio::test]
    async fn verify_online_renders_bundle_and_preflight_checklist() -> Result<()> {
        let verification = FirmwareVerificationResult {
            bundle: VerifiedFirmwareBundle {
                source_path: "fw.cab".to_owned(),
                format: FirmwareBundleFormat::LvfsCab,
                sha256_hex: "a".repeat(64),
                magic_prefix: "MPM".to_owned(),
                target_entity_index: 0,
                major: 22,
                minor: 2,
                build: 8,
                security_level: 1,
                payload_len: 4096,
                jcat_verified: true,
                pkcs7_signature_present: true,
                release_notes: Some("Stability fix".to_owned()),
                warnings: Vec::new(),
            },
            preflight: DfuPreflightReport {
                ready: false,
                requires_receiver_disconnect_confirm: true,
                checks: vec![
                    DfuPreflightCheck {
                        id: "protocol_class".to_owned(),
                        passed: true,
                        detail: "0x00d1 dual-bank supported".to_owned(),
                    },
                    DfuPreflightCheck {
                        id: "battery_threshold".to_owned(),
                        passed: false,
                        detail: "battery 12% is below 30% minimum".to_owned(),
                    },
                ],
                blocking_reasons: vec!["battery 12% is below 30% minimum".to_owned()],
            },
        };

        let (client, queue) = mock_agent(vec![Box::new(move |request| {
            let AgentRequest::VerifyFirmwareBundle { device_key, .. } = request else {
                panic!("expected VerifyFirmwareBundle, got {request:?}");
            };
            assert_eq!(device_key, "unit:mx3s");
            AgentResponse::VerifyFirmwareBundle(Ok(verification))
        })]);

        let mut out = Vec::new();
        run_verify_online(
            &client,
            "unit:mx3s".to_owned(),
            Path::new("fw.cab"),
            false,
            false,
            &mut out,
        )
        .await?;

        let text = String::from_utf8(out)?;
        assert!(text.is_ascii());
        assert!(text.contains("[PASS] protocol_class"));
        assert!(text.contains("[FAIL] battery_threshold"));
        assert!(text.contains("Preflight verdict: BLOCKED"));
        assert!(queue.lock().is_ok_and(|q| q.is_empty()));
        Ok(())
    }

    #[tokio::test]
    async fn recover_and_status_print_completion_and_journal_path() -> Result<()> {
        let completed = sample_session(DfuProgressPhase::Completed {
            previous_version: "22.01.0006".to_owned(),
            new_version: "22.02.0008".to_owned(),
        });

        let (client, queue) = mock_agent(vec![
            Box::new(move |request| {
                let AgentRequest::RecoverBootloaderDevice { device_key, action } = request else {
                    panic!("expected RecoverBootloaderDevice, got {request:?}");
                };
                assert_eq!(device_key, "unit:mx3s");
                assert_eq!(action, BootloaderRecoveryAction::ExitBootloader);
                AgentResponse::RecoverBootloaderDevice(Ok(completed))
            }),
            Box::new(|request| {
                assert!(matches!(request, AgentRequest::FirmwareStatus {}));
                AgentResponse::FirmwareStatus(None)
            }),
        ]);

        let mut recover_out = Vec::new();
        run_recover(
            &client,
            "unit:mx3s".to_owned(),
            BootloaderRecoveryAction::ExitBootloader,
            Duration::ZERO,
            false,
            &mut recover_out,
        )
        .await?;
        let recover_text = String::from_utf8(recover_out)?;
        assert!(recover_text.contains("[OK] Firmware update completed: 22.01.0006 -> 22.02.0008"));

        let mut status_out = Vec::new();
        run_status(&client, false, &mut status_out).await?;
        let status_text = String::from_utf8(status_out)?;
        assert!(status_text.contains("No active or recent firmware update session."));
        assert!(status_text.contains("dfu-journal.jsonl"));
        assert!(queue.lock().is_ok_and(|q| q.is_empty()));
        Ok(())
    }
}
