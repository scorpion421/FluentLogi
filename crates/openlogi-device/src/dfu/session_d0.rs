//! Deterministic `0x00c2`/`0x00c3` + `0x00d0` chip-signed bootloader DFU state
//! machine.
//!
//! Operates over the [`DfuD0Transport`] trait so both real HID++ channels
//! ([`crate::dfu::HidppD0Transport`]) and deterministic fault-injection mocks
//! execute the exact same preflight, 1-based modulo-4 framing (`1, 2, 3, 0`),
//! cooldown, system-restart (`0xFF`), recovery, and crash-safe journaling logic.

use std::time::Duration;

use hidpp::feature::dfu::{DfuStatusCode, DfuStatusPacket, RESTART_ALL_ENTITIES};
use openlogi_core::firmware::{
    DfuProgressPhase, DfuProtocolClass, FirmwareEntityRecord, FirmwareInventoryReport,
};
use openlogi_core::hid::WriteError;

use crate::dfu::journal::DfuJournal;
use crate::dfu::preflight::{PreflightHostContext, authorize_and_issue_permit};
use crate::dfu::{BoxFuture, DfuError, DfuFirmwareImage, DfuSessionConfig, DfuSessionOutcome};
use crate::write_guard::DfuExecutionPermit;

/// Hardware or simulated transport backing a `0x00c2`/`0x00c3` + `0x00d0`
/// chip-signed bootloader DFU session.
pub trait DfuD0Transport: Send {
    /// Arm bootloader entry on next power cycle via `0x00c2`/`0x00c3`
    /// `setDfuControl`, returning the bootloader arming timeout in seconds.
    ///
    /// Skipped automatically when the device is already in bootloader recovery
    /// mode (`report.in_bootloader_recovery == true`).
    fn prepare_bootloader<'a>(
        &'a mut self,
        permit: &'a DfuExecutionPermit,
        magic_key: [u8; 3],
    ) -> BoxFuture<'a, Result<u16, DfuError>>;

    /// Wait for the device to reconnect in bootloader mode within
    /// `timeout_secs`.
    fn wait_for_bootloader_reconnect(
        &mut self,
        timeout_secs: u16,
    ) -> BoxFuture<'_, Result<(), DfuError>>;

    /// Send the 16-byte DFU start header (`0x00d0` function `0x04`).
    fn send_dfu_start<'a>(
        &'a mut self,
        permit: &'a DfuExecutionPermit,
        header: [u8; 16],
    ) -> BoxFuture<'a, Result<DfuStatusPacket, DfuError>>;

    /// Send one 16-byte firmware data packet (`0x00d0` functions `0x00..=0x03`,
    /// addressed by 1-based `(packet_index + 1) % 4`).
    fn send_dfu_data<'a>(
        &'a mut self,
        permit: &'a DfuExecutionPermit,
        seq_mod_4: u8,
        chunk: [u8; 16],
    ) -> BoxFuture<'a, Result<DfuStatusPacket, DfuError>>;

    /// Wait for an unsolicited `onDfuStatus` broadcast after receiving
    /// [`DfuStatusCode::WaitForEvent`] or [`DfuStatusCode::CommandInProgress`].
    fn wait_for_status_event(&mut self) -> BoxFuture<'_, Result<DfuStatusPacket, DfuError>>;

    /// Instruct the bootloader to restart `entity_index` (`0x00d0` function
    /// `0x05`; [`RESTART_ALL_ENTITIES`] = `0xFF` for system restart).
    fn restart_entity<'a>(
        &'a mut self,
        permit: &'a DfuExecutionPermit,
        entity_index: u8,
    ) -> BoxFuture<'a, Result<(), DfuError>>;

    /// Re-query `0x0003` after restart and return the active entity version
    /// string (`"MM.mm.BBBB"`).
    fn verify_post_restart_version(&mut self) -> BoxFuture<'_, Result<String, DfuError>>;
}

/// Execute a complete `0x00c2`/`0x00c3` + `0x00d0` chip-signed bootloader DFU
/// session with preflight enforcement, crash-safe journaling, and structured
/// bootloader recovery transitions.
pub async fn execute_d0_session<T, F>(
    transport: &mut T,
    loaded: &DfuFirmwareImage,
    report: &FirmwareInventoryReport,
    host: &PreflightHostContext,
    journal: &DfuJournal,
    config: DfuSessionConfig,
    mut on_progress: F,
) -> Result<DfuSessionOutcome, DfuError>
where
    T: DfuD0Transport + ?Sized,
    F: FnMut(DfuProgressPhase),
{
    on_progress(DfuProgressPhase::Preflight);
    journal.log_phase(
        report,
        &loaded.meta.sha256_hex,
        "Preflight",
        "Evaluating 10-gate DFU preflight safety checks",
    )?;

    let (_preflight, permit) = match authorize_and_issue_permit(&loaded.meta, report, host) {
        Ok(authorized) => authorized,
        Err(err) => {
            journal.log_phase(
                report,
                &loaded.meta.sha256_hex,
                "PreflightBlocked",
                err.to_string(),
            )?;
            return Err(err);
        }
    };

    if permit.protocol_class() != DfuProtocolClass::SignedBootloaderD0 {
        return Err(DfuError::FirewallDenied(WriteError::ForbiddenFeature {
            feature_id: hidpp::feature::dfu::FEATURE_ID,
        }));
    }

    let (packets_total, bytes_total) = validate_d0_payload(&loaded.dfu_payload)?;
    let previous_version = report
        .active_main_entity()
        .or_else(|| report.bootloader_entity())
        .map_or_else(|| "unknown".to_owned(), FirmwareEntityRecord::version_string);

    enter_bootloader_if_needed(
        transport,
        &permit,
        report,
        &loaded.meta.sha256_hex,
        journal,
        config,
        &mut on_progress,
    )
    .await?;

    let terminal_status = match stream_d0_payload(
        transport,
        &permit,
        loaded,
        report,
        journal,
        config,
        packets_total,
        bytes_total,
        &mut on_progress,
    )
    .await?
    {
        D0StepOutcome::Continue(status) => status,
        D0StepOutcome::Recoverable(recoverable) => return Ok(recoverable),
    };

    finish_d0_restart_and_verify(
        transport,
        &permit,
        loaded,
        report,
        journal,
        previous_version,
        packets_total,
        terminal_status,
        &mut on_progress,
    )
    .await
}

fn validate_d0_payload(payload: &[u8]) -> Result<(u32, u64), DfuError> {
    if payload.is_empty() {
        return Err(DfuError::InvalidPayload(
            "0x00d0 firmware payload must not be empty".to_owned(),
        ));
    }
    if !payload.len().is_multiple_of(16) {
        return Err(DfuError::InvalidPayload(format!(
            "0x00d0 firmware payload length {} is not 16-byte aligned",
            payload.len()
        )));
    }
    let packets_total = u32::try_from(payload.len() / 16).map_err(|_| {
        DfuError::InvalidPayload("0x00d0 firmware packet count exceeds u32".to_owned())
    })?;
    let bytes_total = u64::try_from(payload.len())
        .map_err(|_| DfuError::InvalidPayload("0x00d0 firmware byte count exceeds u64".to_owned()))?;
    Ok((packets_total, bytes_total))
}

async fn enter_bootloader_if_needed<T, F>(
    transport: &mut T,
    permit: &DfuExecutionPermit,
    report: &FirmwareInventoryReport,
    bundle_sha256: &str,
    journal: &DfuJournal,
    config: DfuSessionConfig,
    on_progress: &mut F,
) -> Result<(), DfuError>
where
    T: DfuD0Transport + ?Sized,
    F: FnMut(DfuProgressPhase),
{
    if report.in_bootloader_recovery {
        journal.log_phase(
            report,
            bundle_sha256,
            "BootloaderRecoveryResumed",
            "Device already in bootloader recovery mode; skipping physical power-cycle wait",
        )?;
        return Ok(());
    }

    journal.log_phase(
        report,
        bundle_sha256,
        "PrepareBootloader",
        "Sending 0x00c2/0x00c3 setDfuControl arming command",
    )?;
    let timeout_secs = transport
        .prepare_bootloader(permit, config.magic_key)
        .await?;

    on_progress(DfuProgressPhase::WaitingForPhysicalPowerCycle { timeout_secs });
    journal.log_phase(
        report,
        bundle_sha256,
        "WaitingForPhysicalPowerCycle",
        format!("Waiting up to {timeout_secs}s for bootloader reconnect"),
    )?;

    if let Err(err) = transport.wait_for_bootloader_reconnect(timeout_secs).await {
        let message = err.to_string();
        on_progress(DfuProgressPhase::Failed {
            message: message.clone(),
        });
        journal.log_phase(report, bundle_sha256, "Failed", message)?;
        return Err(err);
    }

    journal.log_phase(
        report,
        bundle_sha256,
        "BootloaderConnected",
        "Device reconnected in 0x00d0 bootloader mode",
    )?;
    Ok(())
}

enum D0StepOutcome<T> {
    Continue(T),
    Recoverable(DfuSessionOutcome),
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal transfer helper orchestrates start, data stream, and signature verification"
)]
async fn stream_d0_payload<T, F>(
    transport: &mut T,
    permit: &DfuExecutionPermit,
    loaded: &DfuFirmwareImage,
    report: &FirmwareInventoryReport,
    journal: &DfuJournal,
    config: DfuSessionConfig,
    packets_total: u32,
    bytes_total: u64,
    on_progress: &mut F,
) -> Result<D0StepOutcome<DfuStatusCode>, DfuError>
where
    T: DfuD0Transport + ?Sized,
    F: FnMut(DfuProgressPhase),
{
    let start_terminal = match send_d0_start(
        transport,
        permit,
        loaded,
        report,
        journal,
        config,
        packets_total,
        bytes_total,
        on_progress,
    )
    .await?
    {
        D0StepOutcome::Continue(status) => status,
        D0StepOutcome::Recoverable(outcome) => return Ok(D0StepOutcome::Recoverable(outcome)),
    };

    let (packets_sent, terminal_status) = match send_d0_data_packets(
        transport,
        permit,
        loaded,
        report,
        journal,
        config,
        start_terminal,
        packets_total,
        bytes_total,
        on_progress,
    )
    .await?
    {
        D0StepOutcome::Continue(state) => state,
        D0StepOutcome::Recoverable(outcome) => return Ok(D0StepOutcome::Recoverable(outcome)),
    };

    await_d0_final_verification(
        transport,
        loaded,
        report,
        journal,
        config,
        terminal_status,
        packets_sent,
        packets_total,
        on_progress,
    )
    .await
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal helper carries session context for crash-safe journaling"
)]
async fn send_d0_start<T, F>(
    transport: &mut T,
    permit: &DfuExecutionPermit,
    loaded: &DfuFirmwareImage,
    report: &FirmwareInventoryReport,
    journal: &DfuJournal,
    config: DfuSessionConfig,
    packets_total: u32,
    bytes_total: u64,
    on_progress: &mut F,
) -> Result<D0StepOutcome<Option<DfuStatusCode>>, DfuError>
where
    T: DfuD0Transport + ?Sized,
    F: FnMut(DfuProgressPhase),
{
    journal.log_phase(
        report,
        &loaded.meta.sha256_hex,
        "DfuStart",
        format!(
            "Starting 0x00d0 transfer ({packets_total} packets, {bytes_total} bytes, prefix {})",
            loaded.meta.magic_prefix
        ),
    )?;

    let start_raw = match transport.send_dfu_start(permit, loaded.dfu_header).await {
        Ok(pkt) => pkt,
        Err(err) => {
            return record_recoverable(
                journal,
                report,
                &loaded.meta.sha256_hex,
                on_progress,
                0,
                packets_total,
                format!("dfuStart interrupted: {err}"),
            )
            .map(D0StepOutcome::Recoverable);
        }
    };

    let start_status = match resolve_d0_status(transport, start_raw, config).await {
        Ok(pkt) => pkt,
        Err(err) => {
            return record_recoverable(
                journal,
                report,
                &loaded.meta.sha256_hex,
                on_progress,
                0,
                packets_total,
                format!("dfuStart wait-for-event failed: {err}"),
            )
            .map(D0StepOutcome::Recoverable);
        }
    };

    if !start_status.status.is_start_ok() {
        return record_recoverable(
            journal,
            report,
            &loaded.meta.sha256_hex,
            on_progress,
            0,
            packets_total,
            format!(
                "Bootloader rejected dfuStart header: {:?}",
                start_status.status
            ),
        )
        .map(D0StepOutcome::Recoverable);
    }

    let terminal = start_status
        .status
        .is_terminal_success()
        .then_some(start_status.status);
    Ok(D0StepOutcome::Continue(terminal))
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal data loop helper tracks packet progress and crash-safe recovery"
)]
async fn send_d0_data_packets<T, F>(
    transport: &mut T,
    permit: &DfuExecutionPermit,
    loaded: &DfuFirmwareImage,
    report: &FirmwareInventoryReport,
    journal: &DfuJournal,
    config: DfuSessionConfig,
    mut terminal_status: Option<DfuStatusCode>,
    packets_total: u32,
    bytes_total: u64,
    on_progress: &mut F,
) -> Result<D0StepOutcome<(u32, Option<DfuStatusCode>)>, DfuError>
where
    T: DfuD0Transport + ?Sized,
    F: FnMut(DfuProgressPhase),
{
    let mut packets_sent: u32 = 0;
    let mut bytes_sent: u64 = 0;

    on_progress(DfuProgressPhase::Transferring {
        packets_sent: 0,
        packets_total,
        bytes_sent: 0,
        bytes_total,
    });

    for (packet_index, &chunk) in loaded.dfu_payload.as_chunks::<16>().0.iter().enumerate() {
        if terminal_status.is_some() {
            break;
        }
        // Logitech HID++ 2.0 0x00d0 data packets use 1-based sequence modulo 4:
        // dfuStart is packet 0 (func 4), data packet #1 uses func 1, #2 -> 2, #3 -> 3, #4 -> 0.
        let sequence_mod_4 = u8::try_from((packet_index + 1) % 4).unwrap_or(0);

        let reply = match transport.send_dfu_data(permit, sequence_mod_4, chunk).await {
            Ok(pkt) => pkt,
            Err(err) => {
                return record_recoverable(
                    journal,
                    report,
                    &loaded.meta.sha256_hex,
                    on_progress,
                    packets_sent,
                    packets_total,
                    format!(
                        "Connection interrupted at packet {packets_sent}/{packets_total}: {err}"
                    ),
                )
                .map(D0StepOutcome::Recoverable);
            }
        };

        let resolved = match resolve_d0_status(transport, reply, config).await {
            Ok(pkt) => pkt,
            Err(err) => {
                return record_recoverable(
                    journal,
                    report,
                    &loaded.meta.sha256_hex,
                    on_progress,
                    packets_sent,
                    packets_total,
                    format!(
                        "Status event interrupted at packet {packets_sent}/{packets_total}: {err}"
                    ),
                )
                .map(D0StepOutcome::Recoverable);
            }
        };

        if resolved.status.is_error() {
            return record_recoverable(
                journal,
                report,
                &loaded.meta.sha256_hex,
                on_progress,
                packets_sent,
                packets_total,
                format!(
                    "Bootloader rejected packet {packets_sent}/{packets_total} with {:?}",
                    resolved.status
                ),
            )
            .map(D0StepOutcome::Recoverable);
        }

        packets_sent = packets_sent.saturating_add(1);
        bytes_sent = bytes_sent.saturating_add(16);
        on_progress(DfuProgressPhase::Transferring {
            packets_sent,
            packets_total,
            bytes_sent,
            bytes_total,
        });

        if resolved.status.is_terminal_success() {
            terminal_status = Some(resolved.status);
            break;
        }
    }

    Ok(D0StepOutcome::Continue((packets_sent, terminal_status)))
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal final-signature verification helper keeps stream_d0_payload concise"
)]
async fn await_d0_final_verification<T, F>(
    transport: &mut T,
    loaded: &DfuFirmwareImage,
    report: &FirmwareInventoryReport,
    journal: &DfuJournal,
    config: DfuSessionConfig,
    terminal_status: Option<DfuStatusCode>,
    packets_sent: u32,
    packets_total: u32,
    on_progress: &mut F,
) -> Result<D0StepOutcome<DfuStatusCode>, DfuError>
where
    T: DfuD0Transport + ?Sized,
    F: FnMut(DfuProgressPhase),
{
    on_progress(DfuProgressPhase::VerifyingChipSignature);
    journal.log_phase(
        report,
        &loaded.meta.sha256_hex,
        "VerifyingChipSignature",
        format!("All {packets_sent}/{packets_total} packets sent; awaiting chip signature check"),
    )?;

    if let Some(status) = terminal_status {
        return Ok(D0StepOutcome::Continue(status));
    }

    let final_pkt = match transport.wait_for_status_event().await {
        Ok(pkt) => match resolve_d0_status(transport, pkt, config).await {
            Ok(resolved) => resolved,
            Err(err) => {
                return record_recoverable(
                    journal,
                    report,
                    &loaded.meta.sha256_hex,
                    on_progress,
                    packets_sent,
                    packets_total,
                    format!("Chip verification event failed: {err}"),
                )
                .map(D0StepOutcome::Recoverable);
            }
        },
        Err(err) => {
            return record_recoverable(
                journal,
                report,
                &loaded.meta.sha256_hex,
                on_progress,
                packets_sent,
                packets_total,
                format!("Timed out waiting for chip signature verification: {err}"),
            )
            .map(D0StepOutcome::Recoverable);
        }
    };

    if !final_pkt.status.is_terminal_success() {
        return record_recoverable(
            journal,
            report,
            &loaded.meta.sha256_hex,
            on_progress,
            packets_sent,
            packets_total,
            format!(
                "Chip signature verification rejected image with {:?}",
                final_pkt.status
            ),
        )
        .map(D0StepOutcome::Recoverable);
    }

    Ok(D0StepOutcome::Continue(final_pkt.status))
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal finalization helper keeps execute_d0_session concise"
)]
async fn finish_d0_restart_and_verify<T, F>(
    transport: &mut T,
    permit: &DfuExecutionPermit,
    loaded: &DfuFirmwareImage,
    report: &FirmwareInventoryReport,
    journal: &DfuJournal,
    previous_version: String,
    packets_total: u32,
    terminal_status: DfuStatusCode,
    on_progress: &mut F,
) -> Result<DfuSessionOutcome, DfuError>
where
    T: DfuD0Transport + ?Sized,
    F: FnMut(DfuProgressPhase),
{
    let restart_entity = if terminal_status.requires_system_restart() {
        RESTART_ALL_ENTITIES
    } else {
        loaded.meta.target_entity_index
    };

    on_progress(DfuProgressPhase::RestartingDevice);
    journal.log_phase(
        report,
        &loaded.meta.sha256_hex,
        "RestartingDevice",
        format!(
            "Sending 0x00d0 restart(0x{restart_entity:02x}) after {terminal_status:?}"
        ),
    )?;

    if let Err(err) = transport.restart_entity(permit, restart_entity).await {
        return record_recoverable(
            journal,
            report,
            &loaded.meta.sha256_hex,
            on_progress,
            packets_total,
            packets_total,
            format!("Failed to send bootloader restart command: {err}"),
        );
    }

    on_progress(DfuProgressPhase::VerifyingNewVersion);
    journal.log_phase(
        report,
        &loaded.meta.sha256_hex,
        "VerifyingNewVersion",
        "Waiting for device reboot and confirming 0x0003 firmware version",
    )?;

    let new_version = transport.verify_post_restart_version().await?;
    on_progress(DfuProgressPhase::Completed {
        previous_version: previous_version.clone(),
        new_version: new_version.clone(),
    });
    journal.log_phase(
        report,
        &loaded.meta.sha256_hex,
        "Completed",
        format!("Firmware updated from {previous_version} to {new_version}"),
    )?;

    Ok(DfuSessionOutcome::Completed {
        previous_version,
        new_version,
    })
}

async fn resolve_d0_status<T>(
    transport: &mut T,
    mut status: DfuStatusPacket,
    config: DfuSessionConfig,
) -> Result<DfuStatusPacket, DfuError>
where
    T: DfuD0Transport + ?Sized,
{
    let mut waits = 0u8;
    while status.status.is_wait() {
        if waits >= config.max_wait_events_per_packet {
            return Err(DfuError::Transport(format!(
                "exceeded {} consecutive wait replies ({:?}) at packet {}",
                config.max_wait_events_per_packet, status.status, status.pkt_num
            )));
        }
        waits = waits.saturating_add(1);
        sleep_cooldown(status.cooldown_ms, config).await;
        status = transport.wait_for_status_event().await?;
    }
    Ok(status)
}

async fn sleep_cooldown(cooldown_ms: u16, config: DfuSessionConfig) {
    if config.honor_cooldown_sleep && cooldown_ms > 0 {
        let requested = Duration::from_millis(u64::from(cooldown_ms));
        tokio::time::sleep(requested.min(config.max_cooldown)).await;
    }
}

fn record_recoverable<F>(
    journal: &DfuJournal,
    report: &FirmwareInventoryReport,
    bundle_sha256: &str,
    on_progress: &mut F,
    packets_sent: u32,
    packets_total: u32,
    message: String,
) -> Result<DfuSessionOutcome, DfuError>
where
    F: FnMut(DfuProgressPhase),
{
    on_progress(DfuProgressPhase::RecoverableBootloader {
        message: message.clone(),
    });
    journal.log_phase(
        report,
        bundle_sha256,
        "RecoverableBootloader",
        message.clone(),
    )?;
    Ok(DfuSessionOutcome::RecoverableBootloader {
        message,
        packets_sent,
        packets_total,
    })
}
