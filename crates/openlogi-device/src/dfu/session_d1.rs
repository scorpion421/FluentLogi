//! Deterministic `0x00d1` dual-bank resumable (`DfuResumable` / RDFU) state
//! machine.
//!
//! Writes firmware blocks exclusively into the device's inactive shadow bank
//! (Bank B) while Bank A remains running. Implements Logitech's verified
//! pull-driven block + 16-byte packet-ack RDFU protocol (`getCapabilities` ->
//! `startDfu(entity, magic[10])` -> `DataTransferReady(block_id)` /
//! `transferDfuData(16B)` / `DfuTransferPktAck(pkt)` / `DataTransferWait` ->
//! `DfuTransferComplete`) and ALWAYS pauses at
//! [`DfuProgressPhase::AwaitingBankSwitchConfirm`] until the caller explicitly
//! invokes [`confirm_d1_bank_switch`].

use std::time::Duration;

use hidpp::feature::dfu_resumable::{
    RdfuStatusCode, ResumableDfuCapabilities, ResumableDfuStatus,
};
use openlogi_core::firmware::{
    DfuProgressPhase, DfuProtocolClass, FirmwareEntityRecord, FirmwareInventoryReport,
};
use openlogi_core::hid::WriteError;

use crate::dfu::journal::DfuJournal;
use crate::dfu::preflight::{PreflightHostContext, authorize_and_issue_permit};
use crate::dfu::{BoxFuture, DfuError, DfuFirmwareImage, DfuSessionConfig, DfuSessionOutcome};
use crate::write_guard::DfuExecutionPermit;

/// Raw wire payload size (`16` bytes) per `0x00d1` `transferDfuData` packet.
const RDFU_PACKET_BYTES: usize = 16;

/// Maximum recoverable desynchronization retries (`DfuStateError`,
/// `InvalidBlock`, or skipped packet ACK) before aborting.
const MAX_RDFU_DESYNC_RETRIES: u8 = 4;

/// Hardware or simulated transport backing a `0x00d1` dual-bank resumable DFU
/// session.
pub trait DfuD1Transport: Send {
    /// Query `0x00d1` capabilities (`getCapabilities`, function `0`).
    fn get_capabilities<'a>(
        &'a mut self,
        permit: &'a DfuExecutionPermit,
    ) -> BoxFuture<'a, Result<ResumableDfuCapabilities, DfuError>>;

    /// Query current `0x00d1` status for `fw_entity` (`getDfuStatus`, function `2`).
    fn get_status<'a>(
        &'a mut self,
        permit: &'a DfuExecutionPermit,
        fw_entity: u8,
    ) -> BoxFuture<'a, Result<ResumableDfuStatus, DfuError>>;

    /// Start or resume a `0x00d1` transfer (`startDfu`, function `1`).
    fn start_dfu<'a>(
        &'a mut self,
        permit: &'a DfuExecutionPermit,
        fw_entity: u8,
        magic: [u8; 10],
    ) -> BoxFuture<'a, Result<ResumableDfuStatus, DfuError>>;

    /// Transfer one raw 16-byte firmware data packet (`transferDfuData`,
    /// function `4`).
    fn transfer_dfu_data<'a>(
        &'a mut self,
        permit: &'a DfuExecutionPermit,
        data: [u8; 16],
    ) -> BoxFuture<'a, Result<ResumableDfuStatus, DfuError>>;

    /// Wait for an unsolicited sub-id `0` `ResumableDfuStatus` event after
    /// receiving [`RdfuStatusCode::DataTransferWait`].
    ///
    /// Returns `Ok(None)` if the wait window expires without an event so the
    /// state machine can resynchronize cleanly via `getDfuStatus`.
    fn wait_for_status_event(
        &mut self,
        wait_ms: u16,
    ) -> BoxFuture<'_, Result<Option<ResumableDfuStatus>, DfuError>>;

    /// Activate the verified inactive firmware bank (`applyDfu` /
    /// `switchFirmware`, function `3`).
    ///
    /// Must only be invoked after explicit user confirmation via
    /// [`confirm_d1_bank_switch`].
    fn switch_firmware<'a>(
        &'a mut self,
        permit: &'a DfuExecutionPermit,
        fw_entity: u8,
        defer: bool,
        force: bool,
    ) -> BoxFuture<'a, Result<(), DfuError>>;

    /// Re-query `0x0003` after bank switch and return the active entity version
    /// string (`"MM.mm.BBBB"`).
    fn verify_post_restart_version(&mut self) -> BoxFuture<'_, Result<String, DfuError>>;
}

/// Transfer firmware into inactive Bank B over `0x00d1` RDFU with resume
/// support, pausing at [`DfuSessionOutcome::AwaitingBankSwitchConfirm`] once
/// the device reports [`RdfuStatusCode::DfuTransferComplete`] or
/// [`RdfuStatusCode::DfuApplyPending`].
///
/// This function NEVER calls `switch_firmware` automatically.
#[expect(
    clippy::too_many_lines,
    reason = "linear RDFU block-pull state machine with explicit preflight, journal, resume, and pause phases"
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
        "Evaluating 10-gate DFU preflight checks for 0x00d1 dual-bank RDFU transfer",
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

    if let (Some(bundle_model), Some(device_model)) = (
        loaded.rdfu_model_id.as_deref(),
        loaded.device_model_id.as_deref(),
    ) && !bundle_model.eq_ignore_ascii_case(device_model)
    {
        let err = DfuError::InvalidPayload(format!(
            "0x00d1 RDFU modelId mismatch: bundle targets {bundle_model}, device reports {device_model}"
        ));
        record_d1_failure(
            journal,
            report,
            &loaded.meta.sha256_hex,
            &err,
            &mut on_progress,
        )?;
        return Err(err);
    }

    let (total_blocks, bytes_total) = validate_rdfu_blocks(&loaded.rdfu_blocks)?;
    let previous_version = report
        .active_main_entity()
        .map_or_else(|| "unknown".to_owned(), FirmwareEntityRecord::version_string);
    let entity_index = loaded.meta.target_entity_index;
    let mut magic = [0u8; 10];
    magic.copy_from_slice(&loaded.dfu_header[1..11]);

    let caps = transport.get_capabilities(&permit).await?;
    // Query `getDfuStatus` before `startDfu`: if an earlier resumable session
    // is already in `DataTransferReady` (or `DfuTransferComplete`), calling
    // `startDfu` unconditionally on real Logitech `0x00d1` hardware resets
    // Bank B progress back to block 0 instead of resuming.
    let probed_status = match transport.get_status(&permit, entity_index).await {
        Ok(initial) => resolve_d1_wait(transport, &permit, entity_index, initial, config)
            .await
            .ok(),
        Err(_) => None,
    };

    let mut status = match probed_status {
        Some(existing)
            if caps.supports_resume && existing.status == RdfuStatusCode::DataTransferReady =>
        {
            let resume_block = existing.block_id.unwrap_or(0);
            journal.log_phase(
                report,
                &loaded.meta.sha256_hex,
                "D1ResumeDfu",
                format!(
                    "Resuming active 0x00d1 RDFU session from block {resume_block}/{total_blocks} via getDfuStatus while Bank A remains active"
                ),
            )?;
            existing
        }
        Some(existing) if existing.status == RdfuStatusCode::DfuTransferComplete => existing,
        _ => {
            journal.log_phase(
                report,
                &loaded.meta.sha256_hex,
                "D1StartDfu",
                format!(
                    "Starting 0x00d1 RDFU transfer for entity #{entity_index} ({total_blocks} blocks, {bytes_total} bytes, resume={}, force={})",
                    caps.supports_resume, caps.supports_force
                ),
            )?;
            let started = transport.start_dfu(&permit, entity_index, magic).await?;
            let resolved = resolve_d1_wait(transport, &permit, entity_index, started, config).await?;
            if let Some(block_id) = resolved.block_id
                && block_id > 0
            {
                journal.log_phase(
                    report,
                    &loaded.meta.sha256_hex,
                    "D1ResumeDfu",
                    format!(
                        "Resuming 0x00d1 RDFU transfer from block {block_id}/{total_blocks} while Bank A remains active"
                    ),
                )?;
            }
            resolved
        }
    };

    let mut current_block: Option<usize> = None;
    let mut current_pkt: usize = 0;
    let mut desync_retries: u8 = 0;

    loop {
        match status.status {
            RdfuStatusCode::DfuTransferComplete | RdfuStatusCode::DfuApplyPending => {
                on_progress(DfuProgressPhase::VerifyingChipSignature);
                return pause_for_bank_switch(
                    journal,
                    report,
                    &loaded.meta.sha256_hex,
                    entity_index,
                    previous_version,
                    &mut on_progress,
                );
            }
            RdfuStatusCode::DataTransferReady => {
                let block_id = status.block_id.unwrap_or(0);
                let block_idx = usize::from(block_id);
                if block_idx >= loaded.rdfu_blocks.len() {
                    return Err(DfuError::InvalidPayload(format!(
                        "0x00d1 device requested out-of-range block {block_id} (bundle has {total_blocks})"
                    )));
                }
                desync_retries = 0;
                current_block = Some(block_idx);
                current_pkt = 0;

                let bytes_sent = completed_block_bytes(&loaded.rdfu_blocks, block_idx);
                on_progress(DfuProgressPhase::Transferring {
                    packets_sent: u32::from(block_id),
                    packets_total: total_blocks,
                    bytes_sent,
                    bytes_total,
                });

                let chunk = extract_rdfu_packet(&loaded.rdfu_blocks[block_idx], 0)?;
                status = send_rdfu_packet(
                    transport,
                    &permit,
                    chunk,
                    block_idx,
                    0,
                    total_blocks,
                    report,
                    &loaded.meta.sha256_hex,
                    journal,
                )
                .await?;
                status = resolve_d1_wait(transport, &permit, entity_index, status, config).await?;
            }
            RdfuStatusCode::DfuTransferPktAck => {
                let Some(block_idx) = current_block else {
                    desync_retries = desync_retries.saturating_add(1);
                    if desync_retries > MAX_RDFU_DESYNC_RETRIES {
                        return Err(DfuError::Transport(
                            "0x00d1 received DfuTransferPktAck before DataTransferReady".to_owned(),
                        ));
                    }
                    status = transport.get_status(&permit, entity_index).await?;
                    status =
                        resolve_d1_wait(transport, &permit, entity_index, status, config).await?;
                    continue;
                };

                let ack_pkt = usize::try_from(status.pkt_number.unwrap_or(0)).map_err(|_| {
                    DfuError::InvalidPayload("0x00d1 pkt_number exceeds usize".to_owned())
                })?;

                if ack_pkt <= current_pkt {
                    let err = DfuError::Transport(format!(
                        "0x00d1 non-monotonic packet ack {ack_pkt} (expected {}) for block {block_idx}",
                        current_pkt + 1
                    ));
                    record_d1_failure(journal, report, &loaded.meta.sha256_hex, &err, &mut on_progress)?;
                    return Err(err);
                }
                if ack_pkt > current_pkt + 1 {
                    desync_retries = desync_retries.saturating_add(1);
                    if desync_retries > MAX_RDFU_DESYNC_RETRIES {
                        let err = DfuError::Transport(format!(
                            "0x00d1 skipped packet ack {ack_pkt} (expected {}) exceeded retries",
                            current_pkt + 1
                        ));
                        record_d1_failure(
                            journal,
                            report,
                            &loaded.meta.sha256_hex,
                            &err,
                            &mut on_progress,
                        )?;
                        return Err(err);
                    }
                    status = transport.get_status(&permit, entity_index).await?;
                    status =
                        resolve_d1_wait(transport, &permit, entity_index, status, config).await?;
                    continue;
                }

                desync_retries = 0;
                current_pkt = ack_pkt;
                let chunk = extract_rdfu_packet(&loaded.rdfu_blocks[block_idx], current_pkt)?;
                status = send_rdfu_packet(
                    transport,
                    &permit,
                    chunk,
                    block_idx,
                    current_pkt,
                    total_blocks,
                    report,
                    &loaded.meta.sha256_hex,
                    journal,
                )
                .await?;
                status = resolve_d1_wait(transport, &permit, entity_index, status, config).await?;
            }
            RdfuStatusCode::DataTransferWait => {
                status = resolve_d1_wait(transport, &permit, entity_index, status, config).await?;
            }
            code if code.is_recoverable_desync() => {
                desync_retries = desync_retries.saturating_add(1);
                if desync_retries > MAX_RDFU_DESYNC_RETRIES {
                    let err = DfuError::D1DeviceRejected {
                        fw_entity: status.fw_entity,
                        status: code,
                    };
                    record_d1_failure(journal, report, &loaded.meta.sha256_hex, &err, &mut on_progress)?;
                    return Err(err);
                }
                status = transport.get_status(&permit, entity_index).await?;
                status = resolve_d1_wait(transport, &permit, entity_index, status, config).await?;
            }
            other => {
                let err = DfuError::D1DeviceRejected {
                    fw_entity: status.fw_entity,
                    status: other,
                };
                record_d1_failure(journal, report, &loaded.meta.sha256_hex, &err, &mut on_progress)?;
                return Err(err);
            }
        }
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

    let entity_index = loaded.meta.target_entity_index;
    let status = transport.get_status(&permit, entity_index).await?;
    if !matches!(
        status.status,
        RdfuStatusCode::DfuTransferComplete | RdfuStatusCode::DfuApplyPending
    ) {
        return Err(DfuError::D1DeviceRejected {
            fw_entity: status.fw_entity,
            status: status.status,
        });
    }

    let previous_version = report
        .active_main_entity()
        .map_or_else(|| "unknown".to_owned(), FirmwareEntityRecord::version_string);

    on_progress(DfuProgressPhase::RestartingDevice);
    journal.log_phase(
        report,
        &loaded.meta.sha256_hex,
        "SwitchFirmwareBank",
        format!(
            "User confirmed bank switch; sending 0x00d1 applyDfu(entity={entity_index}, defer=false, force=true)"
        ),
    )?;

    transport
        .switch_firmware(&permit, entity_index, false, true)
        .await?;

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

fn validate_rdfu_blocks(blocks: &[Vec<u8>]) -> Result<(u32, u64), DfuError> {
    if blocks.is_empty() {
        return Err(DfuError::InvalidPayload(
            "0x00d1 RDFU bundle must contain at least one firmware block".to_owned(),
        ));
    }
    let total_blocks = u32::try_from(blocks.len())
        .map_err(|_| DfuError::InvalidPayload("0x00d1 block count exceeds u32".to_owned()))?;
    let mut total_bytes = 0u64;
    for (idx, block) in blocks.iter().enumerate() {
        if block.is_empty() {
            return Err(DfuError::InvalidPayload(format!(
                "0x00d1 RDFU block #{idx} must not be empty"
            )));
        }
        let len = u64::try_from(block.len())
            .map_err(|_| DfuError::InvalidPayload("0x00d1 block length exceeds u64".to_owned()))?;
        total_bytes = total_bytes.saturating_add(len);
    }
    Ok((total_blocks, total_bytes))
}

fn extract_rdfu_packet(block: &[u8], pkt_idx: usize) -> Result<[u8; RDFU_PACKET_BYTES], DfuError> {
    let offset = pkt_idx.saturating_mul(RDFU_PACKET_BYTES);
    if offset >= block.len() {
        return Err(DfuError::InvalidPayload(format!(
            "0x00d1 packet index {pkt_idx} out of range for {}-byte block",
            block.len()
        )));
    }
    let end = offset.saturating_add(RDFU_PACKET_BYTES).min(block.len());
    let mut buf = [0u8; RDFU_PACKET_BYTES];
    buf[..(end - offset)].copy_from_slice(&block[offset..end]);
    Ok(buf)
}

fn completed_block_bytes(blocks: &[Vec<u8>], completed_blocks: usize) -> u64 {
    blocks
        .iter()
        .take(completed_blocks)
        .map(|b| u64::try_from(b.len()).unwrap_or(0))
        .sum()
}

#[expect(
    clippy::too_many_arguments,
    reason = "sends one 16-byte RDFU packet and logs interruption to crash-safe journal"
)]
async fn send_rdfu_packet<T>(
    transport: &mut T,
    permit: &DfuExecutionPermit,
    chunk: [u8; RDFU_PACKET_BYTES],
    block_idx: usize,
    pkt_idx: usize,
    total_blocks: u32,
    report: &FirmwareInventoryReport,
    bundle_sha256: &str,
    journal: &DfuJournal,
) -> Result<ResumableDfuStatus, DfuError>
where
    T: DfuD1Transport + ?Sized,
{
    match transport.transfer_dfu_data(permit, chunk).await {
        Ok(next) => Ok(next),
        Err(err) => {
            journal.log_phase(
                report,
                bundle_sha256,
                "D1TransferInterrupted",
                format!(
                    "Interrupted at block {block_idx}/{total_blocks} packet {pkt_idx}; Bank A stays active: {err}"
                ),
            )?;
            Err(err)
        }
    }
}

async fn resolve_d1_wait<T>(
    transport: &mut T,
    permit: &DfuExecutionPermit,
    fw_entity: u8,
    mut status: ResumableDfuStatus,
    config: DfuSessionConfig,
) -> Result<ResumableDfuStatus, DfuError>
where
    T: DfuD1Transport + ?Sized,
{
    let mut waits = 0u8;
    while status.status == RdfuStatusCode::DataTransferWait {
        if waits >= config.max_wait_events_per_packet {
            return Err(DfuError::Transport(format!(
                "0x00d1 exceeded {} consecutive DataTransferWait responses",
                config.max_wait_events_per_packet
            )));
        }
        waits = waits.saturating_add(1);
        let wait_ms = status.wait_ms.unwrap_or(50);
        if let Some(event_status) = transport.wait_for_status_event(wait_ms).await? {
            status = event_status;
        } else {
            if config.honor_cooldown_sleep && wait_ms > 0 {
                let requested = Duration::from_millis(u64::from(wait_ms));
                tokio::time::sleep(requested.min(config.max_cooldown)).await;
            }
            status = transport.get_status(permit, fw_entity).await?;
        }
    }
    Ok(status)
}

fn record_d1_failure<F>(
    journal: &DfuJournal,
    report: &FirmwareInventoryReport,
    bundle_sha256: &str,
    err: &DfuError,
    on_progress: &mut F,
) -> Result<(), DfuError>
where
    F: FnMut(DfuProgressPhase),
{
    let message = err.to_string();
    on_progress(DfuProgressPhase::Failed {
        message: message.clone(),
    });
    journal.log_phase(report, bundle_sha256, "Failed", message)?;
    Ok(())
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
