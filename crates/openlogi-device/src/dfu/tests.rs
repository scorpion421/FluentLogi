//! Deterministic simulated fault-injection, firewall, preflight, and recovery
//! tests for the isolated DFU engine.

use std::fs;
use std::path::Path;

use hidpp::feature::FeatureType;
use hidpp::feature::dfu::{DfuStatusCode, DfuStatusPacket, RESTART_ALL_ENTITIES};
use hidpp::feature::dfu_resumable::{
    RdfuStatusCode, ResumableDfuCapabilities, ResumableDfuStatus,
};
use openlogi_core::firmware::{
    DfuProgressPhase, DfuProtocolClass, FirmwareBundleFormat, FirmwareEntityKind,
    FirmwareEntityRecord, FirmwareInventoryReport, FirmwareSecurityAdvisory, FirmwareTransportKind,
    VerifiedFirmwareBundle,
};
use openlogi_core::hid::WriteError;
use tempfile::tempdir;

use crate::channel::scripted::{ScriptedRawHidChannel, ping_reply, register_error, scripted_channel};
use crate::dfu::journal::{DfuJournal, DfuJournalEntry};
use crate::dfu::preflight::{
    MIN_DEVICE_BATTERY_PERCENT, MIN_HOST_BATTERY_PERCENT, PreflightHostContext, evaluate_preflight,
    filter_conflicting_processes,
};
use crate::dfu::recovery::{
    HidppD0Transport, exit_bootloader_recovery_with_transport, inspect_bolt_receiver_firmware,
    inspect_firmware_from_entities, inspect_unifying_receiver_firmware,
};
use crate::dfu::session_d0::{DfuD0Transport, execute_d0_session};
use crate::dfu::session_d1::{DfuD1Transport, confirm_d1_bank_switch, execute_d1_transfer};
use crate::dfu::{BoxFuture, DfuError, DfuFirmwareImage, DfuSessionConfig, DfuSessionOutcome};
use crate::replay::ChannelConnection;
use crate::write_guard::{
    DfuExecutionPermit, assert_writable_feature, authorize_dfu_feature, issue_dfu_permit,
};

const VALID_SHA256: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn make_entity(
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

fn make_report(
    protocol_class: DfuProtocolClass,
    transport: FirmwareTransportKind,
    is_receiver: bool,
    in_bootloader_recovery: bool,
    entities: Vec<FirmwareEntityRecord>,
    battery_percent: Option<u8>,
    charging: bool,
) -> FirmwareInventoryReport {
    let advisories = FirmwareInventoryReport::detect_security_advisories(
        &entities,
        protocol_class,
        in_bootloader_recovery,
    );
    FirmwareInventoryReport {
        device_key: "dev-mx-master-3s".to_owned(),
        device_name: "MX Master 3S".to_owned(),
        transport,
        is_receiver,
        entities,
        protocol_class,
        in_bootloader_recovery,
        battery_percent,
        charging,
        advisories,
        lvfs_guid_hint: None,
    }
}

fn make_image(
    magic_prefix: &str,
    target_entity_index: u8,
    major: u8,
    minor: u8,
    build: u16,
    packet_count: usize,
    sha256_hex: &str,
) -> DfuFirmwareImage {
    let mut header = [0u8; 16];
    header[0] = target_entity_index;
    let prefix_bytes = magic_prefix.as_bytes();
    let copy_len = prefix_bytes.len().min(10);
    header[1..=copy_len].copy_from_slice(&prefix_bytes[..copy_len]);
    header[11] = 1; // AES encryption mode
    header[13] = 2; // security level
    header[14..16].copy_from_slice(&build.to_be_bytes());

    let mut payload = Vec::with_capacity(packet_count * 16);
    for idx in 0..packet_count {
        let marker = u8::try_from(idx % 251).unwrap_or(0);
        payload.extend_from_slice(&[marker; 16]);
    }
    let payload_len = u64::try_from(payload.len()).unwrap_or(0);

    DfuFirmwareImage {
        meta: VerifiedFirmwareBundle {
            source_path: "firmware.cab".to_owned(),
            format: FirmwareBundleFormat::LvfsCab,
            sha256_hex: sha256_hex.to_owned(),
            magic_prefix: magic_prefix.to_owned(),
            target_entity_index,
            major,
            minor,
            build,
            security_level: 2,
            payload_len,
            jcat_verified: true,
            pkcs7_signature_present: true,
            release_notes: Some("Stability fix".to_owned()),
            warnings: Vec::new(),
        },
        dfu_header: header,
        dfu_payload: payload,
        rdfu_blocks: Vec::new(),
        rdfu_model_id: None,
        device_model_id: None,
    }
}

fn make_rdfu_image(
    magic_prefix: &str,
    target_entity_index: u8,
    version: (u8, u8, u16),
    block_count: usize,
    packets_per_block: usize,
    sha256_hex: &str,
) -> DfuFirmwareImage {
    let (major, minor, build) = version;
    let mut header = [0u8; 16];
    header[0] = target_entity_index;
    header[1..11].copy_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8, 9, 10]);

    let mut blocks = Vec::with_capacity(block_count);
    let mut flat = Vec::new();
    for blk in 0..block_count {
        let mut block_bytes = Vec::with_capacity(packets_per_block * 16);
        for pkt in 0..packets_per_block {
            let marker = u8::try_from((blk * 16 + pkt + 1) % 255).unwrap_or(1);
            block_bytes.extend_from_slice(&[marker; 16]);
        }
        flat.extend_from_slice(&block_bytes);
        blocks.push(block_bytes);
    }
    let payload_len = u64::try_from(flat.len()).unwrap_or(0);

    DfuFirmwareImage {
        meta: VerifiedFirmwareBundle {
            source_path: "firmware.cab".to_owned(),
            format: FirmwareBundleFormat::LvfsCab,
            sha256_hex: sha256_hex.to_owned(),
            magic_prefix: magic_prefix.to_owned(),
            target_entity_index,
            major,
            minor,
            build,
            security_level: 0,
            payload_len,
            jcat_verified: true,
            pkcs7_signature_present: true,
            release_notes: Some("RDFU dual-bank update".to_owned()),
            warnings: Vec::new(),
        },
        dfu_header: header,
        dfu_payload: flat,
        rdfu_blocks: blocks,
        rdfu_model_id: None,
        device_model_id: None,
    }
}

fn fast_config() -> DfuSessionConfig {
    DfuSessionConfig {
        honor_cooldown_sleep: false,
        ..DfuSessionConfig::default()
    }
}

fn read_journal_entries(path: &Path) -> Vec<DfuJournalEntry> {
    let Ok(raw) = fs::read_to_string(path) else {
        panic!("journal file should exist and be readable");
    };
    raw.lines()
        .map(|line| {
            let Ok(entry) = serde_json::from_str::<DfuJournalEntry>(line) else {
                panic!("each journal line must be valid DfuJournalEntry JSON: {line}");
            };
            entry
        })
        .collect()
}

/// Deterministic simulated `0x00d0` transport supporting mid-transfer
/// disconnects, `WaitForEvent`/`CommandInProgress` cooldowns, system restart,
/// and bootloader recovery re-entry.
struct MockD0Transport {
    prepare_calls: u32,
    reconnect_calls: u32,
    start_calls: u32,
    received_sequences: Vec<u8>,
    received_packets: u32,
    restart_calls: Vec<u8>,
    fail_on_packet_index: Option<u32>,
    wait_on_packet_index: Option<u32>,
    pending_event: Option<DfuStatusPacket>,
    total_expected_packets: u32,
    post_restart_version: String,
    reject_status: Option<DfuStatusCode>,
    final_success_code: DfuStatusCode,
}

impl MockD0Transport {
    fn new(total_expected_packets: u32, post_restart_version: &str) -> Self {
        Self {
            prepare_calls: 0,
            reconnect_calls: 0,
            start_calls: 0,
            received_sequences: Vec::new(),
            received_packets: 0,
            restart_calls: Vec::new(),
            fail_on_packet_index: None,
            wait_on_packet_index: None,
            pending_event: None,
            total_expected_packets,
            post_restart_version: post_restart_version.to_owned(),
            reject_status: None,
            final_success_code: DfuStatusCode::SuccessEntityRestartRequired,
        }
    }
}

impl DfuD0Transport for MockD0Transport {
    fn prepare_bootloader<'a>(
        &'a mut self,
        permit: &'a DfuExecutionPermit,
        _magic_key: [u8; 3],
    ) -> BoxFuture<'a, Result<u16, DfuError>> {
        Box::pin(async move {
            authorize_dfu_feature(permit, hidpp::feature::dfu_control::SIGNED_FEATURE_ID)?;
            self.prepare_calls += 1;
            Ok(30)
        })
    }

    fn wait_for_bootloader_reconnect(
        &mut self,
        _timeout_secs: u16,
    ) -> BoxFuture<'_, Result<(), DfuError>> {
        Box::pin(async move {
            self.reconnect_calls += 1;
            Ok(())
        })
    }

    fn send_dfu_start<'a>(
        &'a mut self,
        permit: &'a DfuExecutionPermit,
        _header: [u8; 16],
    ) -> BoxFuture<'a, Result<DfuStatusPacket, DfuError>> {
        Box::pin(async move {
            authorize_dfu_feature(permit, hidpp::feature::dfu::FEATURE_ID)?;
            self.start_calls += 1;
            Ok(DfuStatusPacket {
                pkt_num: 0,
                status: DfuStatusCode::PacketSuccess,
                has_device_params: false,
                cooldown_ms: 0,
                raw_params: [0; 4],
            })
        })
    }

    fn send_dfu_data<'a>(
        &'a mut self,
        permit: &'a DfuExecutionPermit,
        seq_mod_4: u8,
        _chunk: [u8; 16],
    ) -> BoxFuture<'a, Result<DfuStatusPacket, DfuError>> {
        Box::pin(async move {
            authorize_dfu_feature(permit, hidpp::feature::dfu::FEATURE_ID)?;
            let current = self.received_packets;
            if self.fail_on_packet_index == Some(current) {
                return Err(DfuError::Transport(format!(
                    "simulated USB disconnect and timeout at packet {current}"
                )));
            }
            if let Some(err_status) = self.reject_status {
                return Ok(DfuStatusPacket {
                    pkt_num: current,
                    status: err_status,
                    has_device_params: false,
                    cooldown_ms: 0,
                    raw_params: [0; 4],
                });
            }

            self.received_sequences.push(seq_mod_4);
            self.received_packets += 1;

            let is_last = self.received_packets == self.total_expected_packets;
            let final_code = if is_last {
                self.final_success_code
            } else {
                DfuStatusCode::PacketSuccess
            };

            if self.wait_on_packet_index == Some(current) {
                self.pending_event = Some(DfuStatusPacket {
                    pkt_num: self.received_packets,
                    status: final_code,
                    has_device_params: true,
                    cooldown_ms: 0,
                    raw_params: [0; 4],
                });
                return Ok(DfuStatusPacket {
                    pkt_num: self.received_packets,
                    status: DfuStatusCode::WaitForEvent,
                    has_device_params: true,
                    cooldown_ms: 250,
                    raw_params: [0, 250, 0, 0],
                });
            }

            Ok(DfuStatusPacket {
                pkt_num: self.received_packets,
                status: final_code,
                has_device_params: false,
                cooldown_ms: 0,
                raw_params: [0; 4],
            })
        })
    }

    fn wait_for_status_event(&mut self) -> BoxFuture<'_, Result<DfuStatusPacket, DfuError>> {
        Box::pin(async move {
            self.pending_event.take().ok_or_else(|| {
                DfuError::Transport("no pending simulated 0x00d0 status event".to_owned())
            })
        })
    }

    fn restart_entity<'a>(
        &'a mut self,
        permit: &'a DfuExecutionPermit,
        entity_index: u8,
    ) -> BoxFuture<'a, Result<(), DfuError>> {
        Box::pin(async move {
            authorize_dfu_feature(permit, hidpp::feature::dfu::FEATURE_ID)?;
            self.restart_calls.push(entity_index);
            Ok(())
        })
    }

    fn verify_post_restart_version(&mut self) -> BoxFuture<'_, Result<String, DfuError>> {
        Box::pin(async move { Ok(self.post_restart_version.clone()) })
    }
}

/// Deterministic simulated `0x00d1` dual-bank RDFU transport with persistent
/// Bank B progress across disconnects while Bank A remains running.
struct MockD1Transport {
    total_blocks: u16,
    packets_per_block: u32,
    current_block: u16,
    current_pkt: u32,
    started: bool,
    completed: bool,
    disconnect_once_at_block: Option<u16>,
    wait_once_at_block: Option<u16>,
    pending_event: Option<ResumableDfuStatus>,
    start_calls: u32,
    sent_blocks: Vec<u16>,
    switch_calls: Vec<(u8, bool, bool)>,
    bank_a_active: bool,
    post_switch_version: String,
    fw_entity: u8,
}

impl MockD1Transport {
    fn new(total_blocks: u16, packets_per_block: u32, post_switch_version: &str) -> Self {
        Self {
            total_blocks,
            packets_per_block,
            current_block: 0,
            current_pkt: 0,
            started: false,
            completed: false,
            disconnect_once_at_block: None,
            wait_once_at_block: None,
            pending_event: None,
            start_calls: 0,
            sent_blocks: Vec::new(),
            switch_calls: Vec::new(),
            bank_a_active: true,
            post_switch_version: post_switch_version.to_owned(),
            fw_entity: 0,
        }
    }

    fn status_ready(&self) -> ResumableDfuStatus {
        let mut payload = [0u8; 16];
        payload[0] = self.fw_entity;
        if self.completed {
            payload[1] = u8::from(RdfuStatusCode::DfuTransferComplete);
        } else if !self.started {
            payload[1] = u8::from(RdfuStatusCode::DfuNotStarted);
        } else {
            payload[1] = u8::from(RdfuStatusCode::DataTransferReady);
            payload[2..4].copy_from_slice(&self.current_block.to_be_bytes());
        }
        ResumableDfuStatus::from_payload(&payload)
    }

    fn status_pkt_ack(&self, pkt: u32) -> ResumableDfuStatus {
        let mut payload = [0u8; 16];
        payload[0] = self.fw_entity;
        payload[1] = u8::from(RdfuStatusCode::DfuTransferPktAck);
        payload[2..6].copy_from_slice(&pkt.to_be_bytes());
        ResumableDfuStatus::from_payload(&payload)
    }

    fn status_wait(&self, delay_ms: u16) -> ResumableDfuStatus {
        let mut payload = [0u8; 16];
        payload[0] = self.fw_entity;
        payload[1] = u8::from(RdfuStatusCode::DataTransferWait);
        payload[2..4].copy_from_slice(&delay_ms.to_be_bytes());
        ResumableDfuStatus::from_payload(&payload)
    }
}

impl DfuD1Transport for MockD1Transport {
    fn get_capabilities<'a>(
        &'a mut self,
        permit: &'a DfuExecutionPermit,
    ) -> BoxFuture<'a, Result<ResumableDfuCapabilities, DfuError>> {
        Box::pin(async move {
            authorize_dfu_feature(permit, hidpp::feature::dfu_resumable::FEATURE_ID)?;
            Ok(ResumableDfuCapabilities {
                supports_resume: true,
                supports_defer: true,
                supports_force: true,
                raw_flags: 0x07,
            })
        })
    }

    fn get_status<'a>(
        &'a mut self,
        permit: &'a DfuExecutionPermit,
        fw_entity: u8,
    ) -> BoxFuture<'a, Result<ResumableDfuStatus, DfuError>> {
        Box::pin(async move {
            authorize_dfu_feature(permit, hidpp::feature::dfu_resumable::FEATURE_ID)?;
            self.fw_entity = fw_entity;
            Ok(self.status_ready())
        })
    }

    fn start_dfu<'a>(
        &'a mut self,
        permit: &'a DfuExecutionPermit,
        fw_entity: u8,
        _magic: [u8; 10],
    ) -> BoxFuture<'a, Result<ResumableDfuStatus, DfuError>> {
        Box::pin(async move {
            authorize_dfu_feature(permit, hidpp::feature::dfu_resumable::FEATURE_ID)?;
            self.start_calls += 1;
            self.started = true;
            self.fw_entity = fw_entity;
            self.current_block = 0;
            self.current_pkt = 0;
            Ok(self.status_ready())
        })
    }

    fn transfer_dfu_data<'a>(
        &'a mut self,
        permit: &'a DfuExecutionPermit,
        _data: [u8; 16],
    ) -> BoxFuture<'a, Result<ResumableDfuStatus, DfuError>> {
        Box::pin(async move {
            authorize_dfu_feature(permit, hidpp::feature::dfu_resumable::FEATURE_ID)?;
            if self.disconnect_once_at_block == Some(self.current_block) {
                self.disconnect_once_at_block = None;
                self.current_pkt = 0;
                return Err(DfuError::Transport(format!(
                    "simulated BLE drop at block {}; Bank A stays active",
                    self.current_block
                )));
            }

            if self.current_pkt == 0 {
                self.sent_blocks.push(self.current_block);
            }
            self.current_pkt += 1;

            if self.current_pkt < self.packets_per_block {
                return Ok(self.status_pkt_ack(self.current_pkt));
            }

            let finished_block = self.current_block;
            self.current_pkt = 0;
            self.current_block += 1;
            if self.current_block >= self.total_blocks {
                self.completed = true;
            }
            let next_status = self.status_ready();
            if self.wait_once_at_block == Some(finished_block) {
                self.wait_once_at_block = None;
                self.pending_event = Some(next_status);
                return Ok(self.status_wait(50));
            }
            Ok(next_status)
        })
    }

    fn wait_for_status_event(
        &mut self,
        _wait_ms: u16,
    ) -> BoxFuture<'_, Result<Option<ResumableDfuStatus>, DfuError>> {
        Box::pin(async move { Ok(self.pending_event.take()) })
    }

    fn switch_firmware<'a>(
        &'a mut self,
        permit: &'a DfuExecutionPermit,
        fw_entity: u8,
        defer: bool,
        force: bool,
    ) -> BoxFuture<'a, Result<(), DfuError>> {
        Box::pin(async move {
            authorize_dfu_feature(permit, hidpp::feature::dfu_resumable::FEATURE_ID)?;
            self.switch_calls.push((fw_entity, defer, force));
            self.bank_a_active = false;
            Ok(())
        })
    }

    fn verify_post_restart_version(&mut self) -> BoxFuture<'_, Result<String, DfuError>> {
        Box::pin(async move { Ok(self.post_switch_version.clone()) })
    }
}

#[tokio::test]
async fn scenario_1_tampered_sha256_rejected_before_any_dfu_call() {
    let Ok(dir) = tempdir() else {
        panic!("tempdir should succeed");
    };
    let journal = DfuJournal::new(dir.path().join("dfu-journal.jsonl"), "sess-tampered");
    let report = make_report(
        DfuProtocolClass::SignedBootloaderD0,
        FirmwareTransportKind::BoltReceiver,
        false,
        false,
        vec![make_entity(
            0,
            FirmwareEntityKind::MainApplication,
            "MPM",
            22,
            1,
            5,
            true,
        )],
        Some(80),
        false,
    );
    let bad_image = make_image("MPM", 0, 22, 1, 6, 4, "tampered-short-digest");
    let mut transport = MockD0Transport::new(4, "22.01.0006");

    let result = execute_d0_session(
        &mut transport,
        &bad_image,
        &report,
        &PreflightHostContext::default(),
        &journal,
        fast_config(),
        |_| {},
    )
    .await;

    assert!(matches!(result, Err(DfuError::PreflightBlocked { .. })));
    assert_eq!(transport.prepare_calls, 0);
    assert_eq!(transport.start_calls, 0);
    assert_eq!(transport.received_packets, 0);
}

#[tokio::test]
async fn scenario_2_keyboard_mpk_rejected_on_mouse_mpm() {
    let Ok(dir) = tempdir() else {
        panic!("tempdir should succeed");
    };
    let journal = DfuJournal::new(dir.path().join("dfu-journal.jsonl"), "sess-prefix");
    let report = make_report(
        DfuProtocolClass::SignedBootloaderD0,
        FirmwareTransportKind::Usb,
        false,
        false,
        vec![make_entity(
            0,
            FirmwareEntityKind::MainApplication,
            "MPM",
            22,
            1,
            5,
            true,
        )],
        Some(100),
        true,
    );
    let keyboard_image = make_image("MPK", 0, 22, 2, 1, 4, VALID_SHA256);
    let mut transport = MockD0Transport::new(4, "22.02.0001");

    let result = execute_d0_session(
        &mut transport,
        &keyboard_image,
        &report,
        &PreflightHostContext::default(),
        &journal,
        fast_config(),
        |_| {},
    )
    .await;

    let Err(DfuError::PreflightBlocked { reasons, .. }) = result else {
        panic!("MPK bundle must be blocked on MPM mouse");
    };
    assert!(
        reasons
            .iter()
            .any(|reason| reason.contains("firmware prefix mismatch")),
        "expected PrefixMismatch reason, got {reasons:?}"
    );
    assert_eq!(transport.prepare_calls, 0);
    assert_eq!(transport.start_calls, 0);
}

#[tokio::test]
async fn scenario_3_downgrade_blocked_before_bootloader() {
    let Ok(dir) = tempdir() else {
        panic!("tempdir should succeed");
    };
    let journal = DfuJournal::new(dir.path().join("dfu-journal.jsonl"), "sess-downgrade");
    let report = make_report(
        DfuProtocolClass::SignedBootloaderD0,
        FirmwareTransportKind::BoltReceiver,
        false,
        false,
        vec![make_entity(
            0,
            FirmwareEntityKind::MainApplication,
            "MPM",
            22,
            2,
            10,
            true,
        )],
        Some(75),
        false,
    );
    let older_image = make_image("MPM", 0, 22, 1, 9, 4, VALID_SHA256);
    let mut transport = MockD0Transport::new(4, "22.01.0009");

    let result = execute_d0_session(
        &mut transport,
        &older_image,
        &report,
        &PreflightHostContext::default(),
        &journal,
        fast_config(),
        |_| {},
    )
    .await;

    let Err(DfuError::PreflightBlocked { reasons, .. }) = result else {
        panic!("older bundle must be blocked before bootloader entry");
    };
    assert!(
        reasons
            .iter()
            .any(|reason| reason.contains("downgrade blocked")),
        "expected DowngradeBlocked reason, got {reasons:?}"
    );
    assert_eq!(transport.prepare_calls, 0);
}

#[test]
fn scenario_4_class3_rqr12_and_rqr24_hard_blocked_by_preflight_and_firewall() {
    for (prefix, major, minor) in [("RQR12", 12u8, 5u8), ("RQR24", 24u8, 3u8)] {
        let report = make_report(
            DfuProtocolClass::RawIcpFlashHardBlocked,
            FirmwareTransportKind::UnifyingReceiver,
            true,
            false,
            vec![make_entity(
                0,
                FirmwareEntityKind::MainApplication,
                prefix,
                major,
                minor,
                1,
                true,
            )],
            None,
            false,
        );
        assert!(
            report
                .advisories
                .iter()
                .any(|adv| matches!(adv, FirmwareSecurityAdvisory::HardBlockedClass3 { .. })),
            "{prefix} must carry HardBlockedClass3 advisory"
        );

        let bundle = make_image(prefix, 0, major, minor + 5, 1, 4, VALID_SHA256).meta;
        let host = PreflightHostContext {
            confirm_receiver_disconnect: true,
            ..PreflightHostContext::default()
        };
        let preflight = evaluate_preflight(&bundle, &report, &host);
        assert!(!preflight.ready, "{prefix} preflight must never be ready");
        assert!(
            preflight
                .checks
                .iter()
                .any(|c| c.id == "protocol_whitelist" && !c.passed)
        );
        assert!(
            preflight
                .checks
                .iter()
                .any(|c| c.id == "bundle_compatibility" && !c.passed)
        );

        let firewall_res = issue_dfu_permit(report.device_key, report.protocol_class);
        assert!(
            matches!(
                firewall_res,
                Err(WriteError::ForbiddenFeature {
                    feature_id: hidpp::feature::dfu::FEATURE_ID
                })
            ),
            "WriteFirewall must hard-block permit issuance for Class 3 {prefix}"
        );
    }
}

#[test]
fn scenario_5a_device_and_host_power_gates_reject_unsafe_levels() {
    let entities = vec![make_entity(
        0,
        FirmwareEntityKind::MainApplication,
        "MPM",
        22,
        1,
        5,
        true,
    )];
    let bundle = make_image("MPM", 0, 22, 1, 6, 4, VALID_SHA256).meta;

    // Wireless device battery < 30%.
    let low_battery = make_report(
        DfuProtocolClass::SignedBootloaderD0,
        FirmwareTransportKind::BoltReceiver,
        false,
        false,
        entities.clone(),
        Some(MIN_DEVICE_BATTERY_PERCENT - 1),
        false,
    );
    let low_res = evaluate_preflight(&bundle, &low_battery, &PreflightHostContext::default());
    assert!(!low_res.ready);
    assert!(low_res.checks.iter().any(|c| c.id == "device_power" && !c.passed));

    // Unreadable wireless battery (None) off USB / not charging fails in runtime,
    // but passes when already in minimal bootloader recovery mode (where 0x1004 is absent).
    let unreadable = make_report(
        DfuProtocolClass::SignedBootloaderD0,
        FirmwareTransportKind::BoltReceiver,
        false,
        false,
        entities.clone(),
        None,
        false,
    );
    let unreadable_res = evaluate_preflight(&bundle, &unreadable, &PreflightHostContext::default());
    assert!(!unreadable_res.ready);
    assert!(
        unreadable_res
            .checks
            .iter()
            .any(|c| c.id == "device_power" && !c.passed)
    );

    let bootloader_no_battery = make_report(
        DfuProtocolClass::SignedBootloaderD0,
        FirmwareTransportKind::BoltReceiver,
        false,
        true,
        vec![make_entity(
            1,
            FirmwareEntityKind::Bootloader,
            "BOT",
            64,
            1,
            2,
            true,
        )],
        None,
        false,
    );
    let bootloader_power_res = evaluate_preflight(
        &bundle,
        &bootloader_no_battery,
        &PreflightHostContext::default(),
    );
    assert!(
        bootloader_power_res.ready,
        "minimal bootloader recovery without 0x1004 battery telemetry must pass preflight: {bootloader_power_res:?}"
    );

    // Host battery < 25% off AC power.
    let healthy = make_report(
        DfuProtocolClass::SignedBootloaderD0,
        FirmwareTransportKind::BoltReceiver,
        false,
        false,
        entities,
        Some(80),
        false,
    );
    let low_host_ctx = PreflightHostContext {
        host_on_ac_power: false,
        host_battery_percent: Some(MIN_HOST_BATTERY_PERCENT - 1),
        ..PreflightHostContext::default()
    };
    let low_host_res = evaluate_preflight(&bundle, &healthy, &low_host_ctx);
    assert!(!low_host_res.ready);
    assert!(
        low_host_res
            .checks
            .iter()
            .any(|c| c.id == "host_power" && !c.passed)
    );
}

#[test]
fn scenario_5b_conflicting_process_and_bluetooth_d0_are_rejected() {
    let entities = vec![make_entity(
        0,
        FirmwareEntityKind::MainApplication,
        "MPM",
        22,
        1,
        5,
        true,
    )];
    let bundle = make_image("MPM", 0, 22, 1, 6, 4, VALID_SHA256).meta;

    let conflicts = filter_conflicting_processes(["explorer.exe", "LogiOptionsPlus_Agent.exe"]);
    assert_eq!(conflicts, vec!["LogiOptionsPlus_Agent.exe".to_owned()]);

    let healthy = make_report(
        DfuProtocolClass::SignedBootloaderD0,
        FirmwareTransportKind::BoltReceiver,
        false,
        false,
        entities.clone(),
        Some(80),
        false,
    );
    let conflict_ctx = PreflightHostContext {
        active_conflicting_processes: vec!["logioptionsplus_agent.exe".to_owned()],
        ..PreflightHostContext::default()
    };
    let conflict_res = evaluate_preflight(&bundle, &healthy, &conflict_ctx);
    assert!(!conflict_res.ready);
    assert!(
        conflict_res
            .checks
            .iter()
            .any(|c| c.id == "foreign_processes" && !c.passed)
    );

    let ble_d0 = make_report(
        DfuProtocolClass::SignedBootloaderD0,
        FirmwareTransportKind::BluetoothDirect,
        false,
        false,
        entities,
        Some(90),
        false,
    );
    let ble_res = evaluate_preflight(&bundle, &ble_d0, &PreflightHostContext::default());
    assert!(!ble_res.ready);
    assert!(
        ble_res
            .checks
            .iter()
            .any(|c| c.id == "transport_safety" && !c.passed)
    );
}

#[test]
fn scenario_6_receiver_update_requires_explicit_disconnect_confirmation() {
    let bolt_receiver_report = make_report(
        DfuProtocolClass::SignedBootloaderD0,
        FirmwareTransportKind::Usb,
        true,
        false,
        vec![make_entity(
            0,
            FirmwareEntityKind::MainApplication,
            "RBM",
            5,
            1,
            2,
            true,
        )],
        None,
        false,
    );
    let receiver_bundle = make_image("RBM", 0, 5, 2, 0, 4, VALID_SHA256).meta;

    let unconfirmed = evaluate_preflight(
        &receiver_bundle,
        &bolt_receiver_report,
        &PreflightHostContext::default(),
    );
    assert!(unconfirmed.requires_receiver_disconnect_confirm);
    assert!(!unconfirmed.ready);
    assert!(
        unconfirmed
            .checks
            .iter()
            .any(|c| c.id == "receiver_disconnect_confirm" && !c.passed)
    );

    let confirmed_ctx = PreflightHostContext {
        confirm_receiver_disconnect: true,
        ..PreflightHostContext::default()
    };
    let confirmed = evaluate_preflight(&receiver_bundle, &bolt_receiver_report, &confirmed_ctx);
    assert!(confirmed.requires_receiver_disconnect_confirm);
    assert!(confirmed.ready);
}

fn d0_app_and_bootloader_reports() -> (FirmwareInventoryReport, FirmwareInventoryReport) {
    let app_report = make_report(
        DfuProtocolClass::SignedBootloaderD0,
        FirmwareTransportKind::BoltReceiver,
        false,
        false,
        vec![
            make_entity(0, FirmwareEntityKind::MainApplication, "MPM", 22, 1, 5, true),
            make_entity(1, FirmwareEntityKind::Bootloader, "BOT", 1, 0, 1, false),
        ],
        Some(85),
        false,
    );
    let bootloader_report = make_report(
        DfuProtocolClass::SignedBootloaderD0,
        FirmwareTransportKind::BoltReceiver,
        false,
        true,
        vec![
            make_entity(0, FirmwareEntityKind::MainApplication, "MPM", 22, 1, 5, false),
            make_entity(1, FirmwareEntityKind::Bootloader, "BOT", 1, 0, 1, true),
        ],
        Some(85),
        false,
    );
    (app_report, bootloader_report)
}

#[tokio::test]
async fn scenario_7_d0_mid_transfer_disconnect_recovers_via_exit_and_reflash() {
    let Ok(dir) = tempdir() else {
        panic!("tempdir should succeed");
    };
    let journal_path = dir.path().join("dfu-journal.jsonl");
    let journal = DfuJournal::new(journal_path.clone(), "sess-d0-fault");
    let (app_report, bootloader_report) = d0_app_and_bootloader_reports();
    let image = make_image("MPM", 0, 22, 1, 6, 40, VALID_SHA256);

    // Phase A: Disconnect at packet 17 of 40 (with WaitForEvent at packet 5).
    let mut failing = MockD0Transport::new(40, "22.01.0006");
    failing.wait_on_packet_index = Some(5);
    failing.fail_on_packet_index = Some(17);

    let mut phases = Vec::new();
    let outcome = execute_d0_session(
        &mut failing,
        &image,
        &app_report,
        &PreflightHostContext::default(),
        &journal,
        fast_config(),
        |phase| phases.push(phase),
    )
    .await;

    let Ok(DfuSessionOutcome::RecoverableBootloader {
        packets_sent,
        packets_total,
        ..
    }) = outcome
    else {
        panic!("mid-transfer disconnect must yield RecoverableBootloader, got {outcome:?}");
    };
    assert_eq!((packets_sent, packets_total), (17, 40));
    assert_eq!((failing.prepare_calls, failing.reconnect_calls), (1, 1));
    assert!(matches!(
        phases.last(),
        Some(DfuProgressPhase::RecoverableBootloader { .. })
    ));
    // Verify 1-based packet sequence modulo 4: 1, 2, 3, 0, 1, 2, 3, 0...
    for (idx, &seq) in failing.received_sequences.iter().enumerate() {
        assert_eq!(seq, u8::try_from((idx + 1) % 4).unwrap_or(0));
    }

    // Phase B: Recovery path 1 - ExitBootloader via 0xFF back to existing 22.01.0005.
    let mut exit_transport = MockD0Transport::new(40, "22.01.0005");
    let exit_res = exit_bootloader_recovery_with_transport(
        &mut exit_transport,
        &bootloader_report,
        RESTART_ALL_ENTITIES,
        &journal,
    )
    .await;
    assert!(matches!(exit_res, Ok(ref v) if v == "22.01.0005"));
    assert_eq!(exit_transport.restart_calls, vec![RESTART_ALL_ENTITIES]);

    // Phase C: Recovery path 2 - ReflashBundle in bootloader mode skips power cycle
    // and honors SuccessSystemRestartRequired by sending restart(0xFF).
    let mut reflash = MockD0Transport::new(40, "22.01.0006");
    reflash.final_success_code = DfuStatusCode::SuccessSystemRestartRequired;
    let mut reflash_phases = Vec::new();
    let reflash_res = execute_d0_session(
        &mut reflash,
        &image,
        &bootloader_report,
        &PreflightHostContext::default(),
        &journal,
        fast_config(),
        |phase| reflash_phases.push(phase),
    )
    .await;

    let Ok(DfuSessionOutcome::Completed {
        previous_version,
        new_version,
    }) = reflash_res
    else {
        panic!("ReflashBundle recovery must complete cleanly, got {reflash_res:?}");
    };
    assert_eq!(
        (previous_version.as_str(), new_version.as_str()),
        ("22.01.0005", "22.01.0006")
    );
    assert_eq!(
        (reflash.prepare_calls, reflash.reconnect_calls, reflash.received_packets),
        (0, 0, 40)
    );
    assert_eq!(reflash.restart_calls, vec![RESTART_ALL_ENTITIES]);
    assert!(!reflash_phases.iter().any(|p| matches!(
        p,
        DfuProgressPhase::WaitingForPhysicalPowerCycle { .. }
    )));

    let entries = read_journal_entries(&journal_path);
    for expected in [
        "RecoverableBootloader",
        "BootloaderRecoveryExited",
        "BootloaderRecoveryResumed",
        "Completed",
    ] {
        assert!(
            entries.iter().any(|e| e.phase == expected),
            "missing journal phase {expected}"
        );
    }
}

#[tokio::test]
async fn scenario_7b_d0_error_codes_stop_immediately_in_recoverable_bootloader() {
    let Ok(dir) = tempdir() else {
        panic!("tempdir should succeed");
    };
    let (_, bootloader_report) = d0_app_and_bootloader_reports();
    let image = make_image("MPM", 0, 22, 1, 6, 8, VALID_SHA256);

    for err_code in [
        DfuStatusCode::BadMagicString,
        DfuStatusCode::FirmwareCheckFailure,
        DfuStatusCode::BadPower,
        DfuStatusCode::BadIncompatibleSecurityLevel,
    ] {
        let journal = DfuJournal::new(dir.path().join("dfu-err.jsonl"), "sess-d0-err");
        let mut transport = MockD0Transport::new(8, "22.01.0006");
        transport.reject_status = Some(err_code);

        let res = execute_d0_session(
            &mut transport,
            &image,
            &bootloader_report,
            &PreflightHostContext::default(),
            &journal,
            fast_config(),
            |_| {},
        )
        .await;

        assert!(
            matches!(
                res,
                Ok(DfuSessionOutcome::RecoverableBootloader { packets_sent: 0, .. })
            ),
            "error {err_code:?} must stop immediately in RecoverableBootloader, got {res:?}"
        );
        assert_eq!(transport.received_packets, 0);
        assert!(transport.restart_calls.is_empty());
    }
}

#[tokio::test]
async fn scenario_8_d1_mid_transfer_disconnect_resumes_and_requires_bank_switch_confirm() {
    let Ok(dir) = tempdir() else {
        panic!("tempdir should succeed");
    };
    let journal_path = dir.path().join("dfu-d1-journal.jsonl");
    let journal = DfuJournal::new(journal_path.clone(), "sess-d1-resume");
    let report = make_report(
        DfuProtocolClass::DualBankResumableD1,
        FirmwareTransportKind::BluetoothDirect,
        false,
        false,
        vec![make_entity(
            0,
            FirmwareEntityKind::MainApplication,
            "MPM",
            30,
            1,
            0,
            true,
        )],
        Some(70),
        false,
    );
    let image = make_rdfu_image("MPM", 0, (30, 2, 0), 4, 2, VALID_SHA256);
    let mut transport = MockD1Transport::new(4, 2, "30.02.0000");
    transport.disconnect_once_at_block = Some(2);
    transport.wait_once_at_block = Some(1);

    // Attempt 1: Drops at block 2 while Bank A stays active.
    let drop_res = execute_d1_transfer(
        &mut transport,
        &image,
        &report,
        &PreflightHostContext::default(),
        &journal,
        fast_config(),
        |_| {},
    )
    .await;
    assert!(matches!(drop_res, Err(DfuError::Transport(_))));
    assert!(transport.bank_a_active);
    assert_eq!(transport.current_block, 2);
    assert!(transport.switch_calls.is_empty());

    // Attempt 2: Resumes from block 2 via getDfuStatus WITHOUT calling startDfu again,
    // then pauses at AwaitingBankSwitchConfirm.
    let mut resume_phases = Vec::new();
    let pause_res = execute_d1_transfer(
        &mut transport,
        &image,
        &report,
        &PreflightHostContext::default(),
        &journal,
        fast_config(),
        |phase| resume_phases.push(phase),
    )
    .await;
    assert!(matches!(
        pause_res,
        Ok(DfuSessionOutcome::AwaitingBankSwitchConfirm { entity_index: 0, .. })
    ));
    assert_eq!(
        transport.start_calls, 1,
        "resuming an active DataTransferReady session must not re-send startDfu"
    );
    assert_eq!(transport.sent_blocks, vec![0, 1, 2, 3]);
    assert!(transport.bank_a_active && transport.switch_calls.is_empty());
    assert!(matches!(
        resume_phases.last(),
        Some(DfuProgressPhase::AwaitingBankSwitchConfirm { entity_index: 0 })
    ));

    // Attempt 3: Explicit confirmation activates Bank B (defer=false, force=true) and verifies version.
    let switch_res = confirm_d1_bank_switch(
        &mut transport,
        &image,
        &report,
        &PreflightHostContext::default(),
        &journal,
        |_| {},
    )
    .await;
    assert!(matches!(
        switch_res,
        Ok(DfuSessionOutcome::Completed { ref previous_version, ref new_version })
            if previous_version == "30.01.0000" && new_version == "30.02.0000"
    ));
    assert_eq!(transport.switch_calls, vec![(0, false, true)]);
    assert!(!transport.bank_a_active);

    let entries = read_journal_entries(&journal_path);
    for expected in [
        "D1ResumeDfu",
        "AwaitingBankSwitchConfirm",
        "SwitchFirmwareBank",
        "Completed",
    ] {
        assert!(
            entries.iter().any(|e| e.phase == expected),
            "missing journal phase {expected}"
        );
    }
}

#[test]
fn scenario_9_firewall_always_blocks_dfu_features_without_permit() {
    for feature_id in 0x00c0..=0x00d3 {
        assert_eq!(
            assert_writable_feature(feature_id, Some(FeatureType::empty())),
            Err(WriteError::ForbiddenFeature { feature_id }),
            "assert_writable_feature must reject {feature_id:#06x} without permit"
        );
    }

    // Verify protocol classification maps 0x00c0/0x00c1 to LegacyUnsignedD0Blocked
    // and empty feature lists to ReadOnlyOnly.
    let legacy = inspect_firmware_from_entities(
        "dev-legacy".to_owned(),
        "Legacy Device".to_owned(),
        FirmwareTransportKind::Usb,
        false,
        &[],
        &[0x00c0, 0x00d0],
        None,
        false,
        None,
    );
    assert_eq!(
        legacy.protocol_class,
        DfuProtocolClass::LegacyUnsignedD0Blocked
    );

    let read_only = inspect_firmware_from_entities(
        "dev-ro".to_owned(),
        "Read Only".to_owned(),
        FirmwareTransportKind::Usb,
        false,
        &[],
        &[0x0003, 0x1004],
        Some(90),
        false,
        None,
    );
    assert_eq!(read_only.protocol_class, DfuProtocolClass::ReadOnlyOnly);

    // Ensure permit issuance rejects both.
    assert!(matches!(
        issue_dfu_permit("dev-legacy".to_owned(), legacy.protocol_class),
        Err(WriteError::ForbiddenFeature { .. })
    ));
    assert!(matches!(
        issue_dfu_permit("dev-ro".to_owned(), read_only.protocol_class),
        Err(WriteError::ForbiddenFeature { .. })
    ));
}

#[tokio::test]
async fn scenario_10_unifying_0xf1_and_bolt_0xf4_receiver_inspection_and_bastille_advisory() {
    // 1. Vulnerable Unifying receiver answering HID++ 1.0 short register 0xF1:
    // RQR12.07_B0029 + BOT01.02 (< 12.08 -> triggers BastilleMouseJack + HardBlockedClass3).
    let (ufy_raw, _ufy_hdl) = ScriptedRawHidChannel::with_dynamic_responder(|req| {
        if req.len() >= 5 && req[0] == 0x10 && req[1] == 0xff && req[2] == 0x81 && req[3] == 0xf1 {
            return match req[4] {
                0x01 => Some(vec![0x10, 0xff, 0x81, 0xf1, 0x01, 0x12, 0x07]),
                0x02 => Some(vec![0x10, 0xff, 0x81, 0xf1, 0x02, 0x00, 0x29]),
                0x04 => Some(vec![0x10, 0xff, 0x81, 0xf1, 0x04, 0x01, 0x02]),
                _ => Some(register_error(req, 0x03)),
            };
        }
        Some(register_error(req, 0x01))
    });
    let ufy_chan = scripted_channel(ufy_raw).await;
    let Ok(ufy_report) = inspect_unifying_receiver_firmware(
        &ufy_chan,
        "receiver-ufy".to_owned(),
        "Logitech Unifying Receiver".to_owned(),
        0xc52b,
    )
    .await
    else {
        panic!("Unifying 0xF1 inspection should succeed");
    };
    assert_eq!(
        ufy_report.protocol_class,
        DfuProtocolClass::RawIcpFlashHardBlocked
    );
    assert_eq!(ufy_report.entities.len(), 2);
    assert_eq!(ufy_report.entities[0].prefix, "RQR12");
    assert_eq!(ufy_report.entities[0].version_string(), "12.07.0029");
    assert_eq!(ufy_report.entities[1].prefix, "BOT01");
    assert!(ufy_report.advisories.iter().any(|adv| matches!(
        adv,
        FirmwareSecurityAdvisory::BastilleMouseJack { current_version, safe_min_version }
            if current_version == "12.07.0029" && safe_min_version == "12.08.0000"
    )));

    // 2. Logi Bolt receiver (0xC548) answering HID++ 1.0 long register 0xF4:
    // slot 0 -> MPR 05.01.0016, slot 1 -> BOT 00.02.0004, slot 2 -> InvalidValue.
    let (bolt_raw, _bolt_hdl) = ScriptedRawHidChannel::with_dynamic_responder(|req| {
        if req.len() >= 5 && req[0] == 0x10 && req[1] == 0xff && req[2] == 0x83 && req[3] == 0xf4 {
            return match req[4] {
                0x00 => {
                    let mut resp = vec![0u8; 20];
                    resp[..9].copy_from_slice(&[
                        0x11, 0xff, 0x83, 0xf4, 0x00, 0x05, 0x01, 0x00, 0x16,
                    ]);
                    Some(resp)
                }
                0x01 => {
                    let mut resp = vec![0u8; 20];
                    resp[..9].copy_from_slice(&[
                        0x11, 0xff, 0x83, 0xf4, 0x01, 0x00, 0x02, 0x00, 0x04,
                    ]);
                    Some(resp)
                }
                _ => Some(register_error(req, 0x03)),
            };
        }
        Some(register_error(req, 0x01))
    });
    let bolt_chan = scripted_channel(bolt_raw).await;
    let Ok(bolt_report) = inspect_bolt_receiver_firmware(
        &bolt_chan,
        "receiver-bolt".to_owned(),
        "Logi Bolt USB Receiver".to_owned(),
        0xc548,
    )
    .await
    else {
        panic!("Bolt 0xF4 inspection should succeed");
    };
    assert_eq!(bolt_report.protocol_class, DfuProtocolClass::ReadOnlyOnly);
    assert_eq!(bolt_report.entities.len(), 2);
    assert_eq!(bolt_report.entities[0].prefix, "MPR");
    assert_eq!(bolt_report.entities[0].version_string(), "05.01.0016");
    assert!(bolt_report.entities[0].active);
    assert_eq!(bolt_report.entities[1].prefix, "BOT");
    assert_eq!(bolt_report.entities[1].version_string(), "00.02.0004");
}

#[tokio::test]
async fn scenario_11a_channel_reopener_recovers_disconnected_usb_handle() {
    // Direct USB channel handle disconnects on reboot; ChannelReopener rebinds
    // HidppD0Transport to the newly enumerated bootloader & post-restart channels.
    let (stale_raw, stale_hdl) = ScriptedRawHidChannel::with_dynamic_responder(ping_reply);
    let stale_chan = scripted_channel(stale_raw).await;
    stale_hdl.set_connection(ChannelConnection::Disconnected);
    assert!(!stale_chan.is_connected());

    let (reopened_raw, _reopened_hdl) = ScriptedRawHidChannel::with_dynamic_responder(|req| {
        if let Some(pong) = ping_reply(req) {
            return Some(pong);
        }
        let sw_nibble = req[3] & 0x0f;
        let func = req[3] >> 4;
        // Root (0x00) getFeature (func 0): 0x0003 -> index 2, 0x00d0 -> index 8.
        if req[2] == 0x00 && func == 0 {
            let feat_id = u16::from_be_bytes([req[4], req[5]]);
            let mut resp = vec![0u8; 20];
            resp[0] = 0x11;
            resp[1] = req[1];
            resp[2] = 0x00;
            resp[3] = sw_nibble;
            resp[4] = match feat_id {
                0x0003 => 2,
                0x00d0 => 8,
                _ => 0,
            };
            return Some(resp);
        }
        // DeviceInformation (0x0003 at index 2): func 0 = getDeviceInfo, func 1 = getFwInfo(0).
        if req[2] == 2 && func == 0 {
            let mut resp = vec![0u8; 20];
            resp[0] = 0x11;
            resp[1] = req[1];
            resp[2] = 2;
            resp[3] = sw_nibble;
            resp[4] = 1; // entity_count = 1
            return Some(resp);
        }
        if req[2] == 2 && func == 1 {
            let mut resp = vec![0u8; 20];
            resp[0] = 0x11;
            resp[1] = req[1];
            resp[2] = 2;
            resp[3] = (1 << 4) | sw_nibble;
            resp[4] = 0; // MainApplication
            resp[5..8].copy_from_slice(b"MPM");
            resp[8..10].copy_from_slice(&[0x22, 0x02]); // 22.02 BCD
            resp[10..12].copy_from_slice(&[0x00, 0x09]); // build 0009 BCD
            resp[12] = 1; // active = true
            return Some(resp);
        }
        None
    });
    let reopened_chan = scripted_channel(reopened_raw).await;
    let reopener_target = std::sync::Arc::clone(&reopened_chan);

    let mut d0_live = HidppD0Transport::new(stale_chan, 0xff).with_channel_reopener(Box::new(
        move || {
            let ch = std::sync::Arc::clone(&reopener_target);
            Box::pin(async move { Ok(Some((ch, 0xff))) })
        },
    ));
    d0_live
        .wait_for_bootloader_reconnect(2)
        .await
        .expect("reopener must replace disconnected USB handle and find 0x00d0");
    let confirmed_ver = d0_live
        .verify_post_restart_version()
        .await
        .expect("reopener must read post-restart 0x0003 version");
    assert_eq!(confirmed_ver, "22.02.0009");
}

#[tokio::test]
async fn scenario_11b_d1_model_id_mismatch_blocks_before_start_dfu() {
    let Ok(dir) = tempdir() else {
        panic!("tempdir should succeed");
    };
    let journal = DfuJournal::new(dir.path().join("dfu-d1-mid.jsonl"), "sess-d1-mid");
    let report = make_report(
        DfuProtocolClass::DualBankResumableD1,
        FirmwareTransportKind::BluetoothDirect,
        false,
        false,
        vec![make_entity(
            0,
            FirmwareEntityKind::MainApplication,
            "MPM",
            30,
            1,
            0,
            true,
        )],
        Some(80),
        false,
    );
    let mut mismatched = make_rdfu_image("MPM", 0, (30, 2, 0), 2, 1, VALID_SHA256);
    mismatched.rdfu_model_id = Some("B03400000000".to_owned());
    mismatched.device_model_id = Some("B36300000000".to_owned());
    let mut d1_transport = MockD1Transport::new(2, 1, "30.02.0000");

    let mismatch_res = execute_d1_transfer(
        &mut d1_transport,
        &mismatched,
        &report,
        &PreflightHostContext::default(),
        &journal,
        fast_config(),
        |_| {},
    )
    .await;
    assert!(matches!(mismatch_res, Err(DfuError::InvalidPayload(_))));
    assert_eq!(d1_transport.start_calls, 0);
}
