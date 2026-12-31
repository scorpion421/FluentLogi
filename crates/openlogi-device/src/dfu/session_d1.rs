//! Deterministic `0x00d1` dual-bank resumable (`DfuResumable`) state machine.
//!
//! Writes firmware chunks exclusively into the device's inactive shadow bank
//! (Bank B) while Bank A remains running. Supports seamless resumption from the
//! device-reported `next_block_id` after mid-transfer disconnects and ALWAYS
//! pauses at [`DfuProgressPhase::AwaitingBankSwitchConfirm`] until the caller
//! explicitly invokes [`confirm_d1_bank_switch`].

use std::time::Duration;

use hidpp::feature::dfu_resumable::{
    ResumableDfuCapabilities, ResumableDfuPhase, ResumableDfuStatus,
};
use openlogi_core::firmware::{
    DfuProgressPhase, DfuProtocolClass, FirmwareEntityRecord, FirmwareInventoryReport,
};
use openlogi_core::hid::WriteError;

use crate::dfu::journal::DfuJournal;
use crate::dfu::preflight::{PreflightHostContext, authorize_and_issue_permit};
use crate::dfu::{BoxFuture, DfuError, DfuFirmwareImage, DfuSessionConfig, DfuSessionOutcome};
use crate::write_guard::DfuExecutionPermit;

/// Fixed chunk payload width (`11` bytes) carried by each `0x00d1`
/// `sendBlockChunk` long report.
const D1_CHUNK_DATA_BYTES: usize = 11;

/// Maximum repeated attempts on the same `block_id` without advancing before
/// reporting a stalled transport.
const MAX_STALLED_BLOCK_ATTEMPTS: u8 = 3;

/// Hardware or simulated transport backing a `0x00d1` dual-bank resumable DFU
/// session.
pub trait DfuD1Transport: Send {
    /// Query `0x00d1` capabilities (`getCapabilities`, function 0).
    fn get_capabilities<'a>(
        &'a mut self,
        permit: &'a DfuExecutionPermit,
    ) -> BoxFuture<'a, Result<ResumableDfuCapabilities, DfuError>>;

    /// Query current `0x00d1` transfer status (`getDfuStatus`, function 1).
    fn get_status<'a>(
        &'a mut self,
        permit: &'a DfuExecutionPermit,
    ) -> BoxFuture<'a, Result<ResumableDfuStatus, DfuError>>;

    /// Initialize or restart a `0x00d1` transfer (`startDfu`, function 2).
    fn start_dfu<'a>(
        &'a mut self,
        permit: &'a DfuExecutionPermit,
        entity_index: u8,
        total_bytes: u32,
        header_prefix: [u8; 8],
    ) -> BoxFuture<'a, Result<ResumableDfuStatus, DfuError>>;

    /// Transmit one 11-byte chunk of `block_id` (`sendBlockChunk`, function 3).
    fn send_block_chunk<'a>(
        &'a mut self,
        permit: &'a DfuExecutionPermit,
        block_id: u32,
        chunk_index: u8,
        data: [u8; 11],
    ) -> BoxFuture<'a, Result<ResumableDfuStatus, DfuError>>;

    /// Activate the verified inactive firmware bank (`switchFirmware`, function 4).
    ///
    /// Must only be invoked after explicit user confirmation via
    /// [`confirm_d1_bank_switch`].
    fn switch_firmware<'a>(
        &'a mut self,
        permit: &'a DfuExecutionPermit,
        entity_index: u8,
    ) -> BoxFuture<'a, Result<(), DfuError>>;

    /// Re-query `0x0003` after bank switch and return the active entity version
    /// string (`"MM.mm.BBBB"`).
    fn verify_post_restart_version(&mut self) -> BoxFuture<'_, Result<String, DfuError>>;
}

/// Transfer firmware into inactive Bank B over `0x00d1` with resume support,
/// pausing at [`DfuSessionOutcome::AwaitingBankSwitchConfirm`] once chip
/// verification succeeds.
///
/// This function NEVER calls `switch_firmware` automatically.
#[expect(
    clippy::too_many_lines,
    reason = "linear resumable DFU state machine with explicit preflight, journal, and pause phases"
)]
pub async fn execute_d1_transfer<T, F>(
    transport: &mut T,
    loaded: &DfuFirmwareImage,
    report: &FirmwareInventoryReport,
    host: &PreflightHostContext,
    journal: &DfuJournal,
    config: DfuSessionConfig,
    mut on_progress: F,
) -> Result<DfuSessionOutcome, DfuError>
where
    T: DfuD1Transport + ?Sized,
    F: FnMut(DfuProgressPhase),
{
    on_progress(DfuProgressPhase::Preflight);
    journal.log_phase(
        report,
        &loaded.meta.sha256_hex,
        "Preflight",
        "Evaluating 10-gate DFU preflight checks for 0x00d1 dual-bank transfer",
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

    if permit.protocol_class() != DfuProtocolClass::DualBankResumableD1 {
        return Err(DfuError::FirewallDenied(WriteError::ForbiddenFeature {
            feature_id: hidpp::feature::dfu_resumable::FEATURE_ID,
        }));
    }

    let (total_bytes, bytes_total) = validate_d1_payload(&loaded.dfu_payload)?;
    let previous_version = report
        .active_main_entity()
        .map_or_else(|| "unknown".to_owned(), FirmwareEntityRecord::version_string);
    let entity_index = loaded.meta.target_entity_index;

    let caps = transport.get_capabilities(&permit).await?;
    let block_size = validate_d1_block_size(caps.max_block_size)?;
    let total_blocks = u32::try_from(loaded.dfu_payload.len().div_ceil(block_size))
        .map_err(|_| DfuError::InvalidPayload("0x00d1 block count exceeds u32".to_owned()))?;

    let initial_status = begin_or_resume_d1(
        transport,
        &permit,
        loaded,
        report,
        journal,
        caps,
        entity_index,
        total_bytes,
        total_blocks,
        bytes_total,
    )
    .await?;

    if initial_status.phase == ResumableDfuPhase::ReadyToSwitch {
        return pause_for_bank_switch(
            journal,
            report,
            &loaded.meta.sha256_hex,
            entity_index,
            previous_version,
            &mut on_progress,
        );
    }

    let after_transfer = transfer_d1_blocks(
        transport,
        &permit,
        loaded,
        report,
        journal,
        config,
        initial_status,
        caps.max_block_size,
        total_blocks,
        bytes_total,
        &mut on_progress,
    )
    .await?;

    let verified = wait_d1_verification(
        transport,
        &permit,
        report,
        &loaded.meta.sha256_hex,
        journal,
        config,
        after_transfer,
        &mut on_progress,
    )
    .await?;

    if verified.phase != ResumableDfuPhase::ReadyToSwitch {
        let err = DfuError::D1DeviceRejected {
            phase: verified.phase,
            error_code: verified.error_code,
        };
        let message = err.to_string();
        on_progress(DfuProgressPhase::Failed {
            message: message.clone(),
        });
        journal.log_phase(report, &loaded.meta.sha256_hex, "Failed", message)?;
        return Err(err);
    }

    pause_for_bank_switch(
        journal,
        report,
        &loaded.meta.sha256_hex,
        entity_index,
        previous_version,
        &mut on_progress,
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal helper separates start/resume negotiation from block streaming"
)]
async fn begin_or_resume_d1<T>(
    transport: &mut T,
    permit: &DfuExecutionPermit,
    loaded: &DfuFirmwareImage,
    report: &FirmwareInventoryReport,
    journal: &DfuJournal,
    caps: ResumableDfuCapabilities,
    entity_index: u8,
    total_bytes: u32,
    total_blocks: u32,
    bytes_total: u64,
) -> Result<ResumableDfuStatus, DfuError>
where
    T: DfuD1Transport + ?Sized,
{
    let status = transport.get_status(permit).await?;
    if status.phase == ResumableDfuPhase::ReadyToSwitch {
        return Ok(status);
    }

    let should_start_fresh = matches!(
        status.phase,
        ResumableDfuPhase::Idle | ResumableDfuPhase::Failed
    ) || !caps.supports_resume;

    if should_start_fresh {
        let mut header_prefix = [0u8; 8];
        header_prefix.copy_from_slice(&loaded.dfu_header[..8]);
        journal.log_phase(
            report,
            &loaded.meta.sha256_hex,
            "D1StartDfu",
            format!("Starting 0x00d1 dual-bank transfer ({total_blocks} blocks, {bytes_total} bytes)"),
        )?;
        transport
            .start_dfu(permit, entity_index, total_bytes, header_prefix)
            .await
    } else {
        journal.log_phase(
            report,
            &loaded.meta.sha256_hex,
            "D1ResumeDfu",
            format!(
                "Resuming 0x00d1 dual-bank transfer from block {}/{total_blocks} while Bank A remains active",
                status.next_block_id
            ),
        )?;
        Ok(status)
    }
}

/// Explicitly activate the verified inactive Bank B firmware on a `0x00d1`
/// dual-bank device after user confirmation, then verify the running version
/// via `0x0003`.
pub async fn confirm_d1_bank_switch<T, F>(
    transport: &mut T,
    loaded: &DfuFirmwareImage,
    report: &FirmwareInventoryReport,
    host: &PreflightHostContext,
    journal: &DfuJournal,
    mut on_progress: F,
) -> Result<DfuSessionOutcome, DfuError>
where
    T: DfuD1Transport + ?Sized,
    F: FnMut(DfuProgressPhase),
{
    let (_preflight, permit) = authorize_and_issue_permit(&loaded.meta, report, host)?;
    if permit.protocol_class() != DfuProtocolClass::DualBankResumableD1 {
        return Err(DfuError::FirewallDenied(WriteError::ForbiddenFeature {
            feature_id: hidpp::feature::dfu_resumable::FEATURE_ID,
        }));
    }

    let status = transport.get_status(&permit).await?;
    if status.phase != ResumableDfuPhase::ReadyToSwitch {
        return Err(DfuError::D1DeviceRejected {
            phase: status.phase,
            error_code: status.error_code,
        });
    }

    let previous_version = report
        .active_main_entity()
        .map_or_else(|| "unknown".to_owned(), FirmwareEntityRecord::version_string);
    let entity_index = loaded.meta.target_entity_index;

    on_progress(DfuProgressPhase::RestartingDevice);
    journal.log_phase(
        report,
        &loaded.meta.sha256_hex,
        "SwitchFirmwareBank",
        format!("User confirmed bank switch; sending 0x00d1 switchFirmware({entity_index})"),
    )?;

    transport.switch_firmware(&permit, entity_index).await?;

    on_progress(DfuProgressPhase::VerifyingNewVersion);
    journal.log_phase(
        report,
        &loaded.meta.sha256_hex,
        "VerifyingNewVersion",
        "Waiting for device reboot into Bank B and confirming 0x0003 version",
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
        format!("Dual-bank firmware switched from {previous_version} to {new_version}"),
    )?;

    Ok(DfuSessionOutcome::Completed {
        previous_version,
        new_version,
    })
}

fn validate_d1_payload(payload: &[u8]) -> Result<(u32, u64), DfuError> {
    if payload.is_empty() {
        return Err(DfuError::InvalidPayload(
            "0x00d1 firmware payload must not be empty".to_owned(),
        ));
    }
    let total_bytes = u32::try_from(payload.len())
        .map_err(|_| DfuError::InvalidPayload("0x00d1 payload size exceeds u32".to_owned()))?;
    let bytes_total = u64::from(total_bytes);
    Ok((total_bytes, bytes_total))
}

fn validate_d1_block_size(max_block_size: u16) -> Result<usize, DfuError> {
    let block_size = usize::from(max_block_size);
    if block_size == 0 {
        return Err(DfuError::InvalidPayload(
            "0x00d1 device reported max_block_size = 0".to_owned(),
        ));
    }
    let max_chunks = block_size.div_ceil(D1_CHUNK_DATA_BYTES);
    if max_chunks > usize::from(u8::MAX) {
        return Err(DfuError::InvalidPayload(format!(
            "0x00d1 max_block_size ({block_size}) requires {max_chunks} chunks exceeding u8 index"
        )));
    }
    Ok(block_size)
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal block-transfer loop keeps execute_d1_transfer modular"
)]
async fn transfer_d1_blocks<T, F>(
    transport: &mut T,
    permit: &DfuExecutionPermit,
    loaded: &DfuFirmwareImage,
    report: &FirmwareInventoryReport,
    journal: &DfuJournal,
    config: DfuSessionConfig,
    mut status: ResumableDfuStatus,
    max_block_size: u16,
    total_blocks: u32,
    bytes_total: u64,
    on_progress: &mut F,
) -> Result<ResumableDfuStatus, DfuError>
where
    T: DfuD1Transport + ?Sized,
    F: FnMut(DfuProgressPhase),
{
    let block_size = usize::from(max_block_size);
    let mut stalled_attempts: u8 = 0;

    while matches!(
        status.phase,
        ResumableDfuPhase::ReadyForData | ResumableDfuPhase::TransferInProgress
    ) {
        let block_id = status.next_block_id;
        let block_idx = usize::try_from(block_id)
            .map_err(|_| DfuError::InvalidPayload("next_block_id exceeds usize".to_owned()))?;
        let block_start = block_idx.saturating_mul(block_size);
        if block_start >= loaded.dfu_payload.len() {
            status = transport.get_status(permit).await?;
            break;
        }
        let block_end = block_start
            .saturating_add(block_size)
            .min(loaded.dfu_payload.len());

        status = send_single_d1_block(
            transport,
            permit,
            &loaded.dfu_payload[block_start..block_end],
            block_id,
            total_blocks,
            report,
            &loaded.meta.sha256_hex,
            journal,
            config,
        )
        .await?;

        let completed_blocks = status.next_block_id.min(total_blocks);
        let bytes_sent =
            (u64::from(completed_blocks) * u64::from(max_block_size)).min(bytes_total);
        on_progress(DfuProgressPhase::Transferring {
            packets_sent: completed_blocks,
            packets_total: total_blocks,
            bytes_sent,
            bytes_total,
        });

        if matches!(
            status.phase,
            ResumableDfuPhase::ReadyForData | ResumableDfuPhase::TransferInProgress
        ) {
            if status.next_block_id > block_id {
                stalled_attempts = 0;
            } else {
                stalled_attempts = stalled_attempts.saturating_add(1);
                if stalled_attempts >= MAX_STALLED_BLOCK_ATTEMPTS {
                    return Err(DfuError::Transport(format!(
                        "0x00d1 device failed to advance past block {block_id} after {MAX_STALLED_BLOCK_ATTEMPTS} attempts"
                    )));
                }
            }
        }
    }

    Ok(status)
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal chunk sender keeps transfer_d1_blocks concise"
)]
async fn send_single_d1_block<T>(
    transport: &mut T,
    permit: &DfuExecutionPermit,
    block_bytes: &[u8],
    block_id: u32,
    total_blocks: u32,
    report: &FirmwareInventoryReport,
    bundle_sha256: &str,
    journal: &DfuJournal,
    config: DfuSessionConfig,
) -> Result<ResumableDfuStatus, DfuError>
where
    T: DfuD1Transport + ?Sized,
{
    let mut status = ResumableDfuStatus {
        phase: ResumableDfuPhase::TransferInProgress,
        next_block_id: block_id,
        cooldown_ms: 0,
        error_code: 0,
    };

    for (chunk_pos, raw_chunk) in block_bytes.chunks(D1_CHUNK_DATA_BYTES).enumerate() {
        let chunk_index = u8::try_from(chunk_pos)
            .map_err(|_| DfuError::InvalidPayload("0x00d1 chunk index exceeded u8".to_owned()))?;
        let mut chunk_buf = [0u8; D1_CHUNK_DATA_BYTES];
        chunk_buf[..raw_chunk.len()].copy_from_slice(raw_chunk);

        status = match transport
            .send_block_chunk(permit, block_id, chunk_index, chunk_buf)
            .await
        {
            Ok(next) => next,
            Err(err) => {
                journal.log_phase(
                    report,
                    bundle_sha256,
                    "D1TransferInterrupted",
                    format!(
                        "Interrupted at block {block_id}/{total_blocks} chunk {chunk_index}; Bank A stays active: {err}"
                    ),
                )?;
                return Err(err);
            }
        };

        if config.honor_cooldown_sleep && status.cooldown_ms > 0 {
            let requested = Duration::from_millis(u64::from(status.cooldown_ms));
            tokio::time::sleep(requested.min(config.max_cooldown)).await;
        }

        if status.phase == ResumableDfuPhase::Failed {
            let err = DfuError::D1DeviceRejected {
                phase: status.phase,
                error_code: status.error_code,
            };
            journal.log_phase(report, bundle_sha256, "Failed", err.to_string())?;
            return Err(err);
        }

        if matches!(
            status.phase,
            ResumableDfuPhase::Verifying | ResumableDfuPhase::ReadyToSwitch
        ) || status.next_block_id > block_id
        {
            break;
        }
    }

    Ok(status)
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal verification polling helper keeps execute_d1_transfer concise"
)]
async fn wait_d1_verification<T, F>(
    transport: &mut T,
    permit: &DfuExecutionPermit,
    report: &FirmwareInventoryReport,
    bundle_sha256: &str,
    journal: &DfuJournal,
    config: DfuSessionConfig,
    mut status: ResumableDfuStatus,
    on_progress: &mut F,
) -> Result<ResumableDfuStatus, DfuError>
where
    T: DfuD1Transport + ?Sized,
    F: FnMut(DfuProgressPhase),
{
    if status.phase != ResumableDfuPhase::Verifying {
        return Ok(status);
    }

    on_progress(DfuProgressPhase::VerifyingChipSignature);
    journal.log_phase(
        report,
        bundle_sha256,
        "VerifyingChipSignature",
        "Waiting for 0x00d1 device to verify Bank B cryptographic signature",
    )?;

    let mut polls = 0u8;
    while status.phase == ResumableDfuPhase::Verifying {
        if polls >= config.max_wait_events_per_packet {
            return Err(DfuError::Transport(format!(
                "0x00d1 verification did not complete after {} status polls",
                config.max_wait_events_per_packet
            )));
        }
        polls = polls.saturating_add(1);
        if config.honor_cooldown_sleep && status.cooldown_ms > 0 {
            let requested = Duration::from_millis(u64::from(status.cooldown_ms));
            tokio::time::sleep(requested.min(config.max_cooldown)).await;
        }
        status = transport.get_status(permit).await?;
    }

    Ok(status)
}

fn pause_for_bank_switch<F>(
    journal: &DfuJournal,
    report: &FirmwareInventoryReport,
    bundle_sha256: &str,
    entity_index: u8,
    previous_version: String,
    on_progress: &mut F,
) -> Result<DfuSessionOutcome, DfuError>
where
    F: FnMut(DfuProgressPhase),
{
    on_progress(DfuProgressPhase::AwaitingBankSwitchConfirm { entity_index });
    journal.log_phase(
        report,
        bundle_sha256,
        "AwaitingBankSwitchConfirm",
        format!(
            "Bank B verified for entity #{entity_index}; awaiting explicit user confirmation to switch banks"
        ),
    )?;
    Ok(DfuSessionOutcome::AwaitingBankSwitchConfirm {
        entity_index,
        previous_version,
    })
}
