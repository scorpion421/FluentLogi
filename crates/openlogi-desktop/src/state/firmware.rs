//! Firmware inventory, LVFS lookup cache, local `.cab`/`.dfu` verification
//! assistant, and live DFU session progress state for [`super::AppState`].

use std::collections::BTreeMap;

use openlogi_core::firmware::{
    BootloaderRecoveryAction, DfuProgressPhase, DfuSessionStatus, FirmwareInventoryReport,
    LvfsUpdateCandidate,
};
use openlogi_ipc::FirmwareVerificationResult;

use super::devices::DeviceRecord;
use super::events::{StateEvent, StateEvents};
use super::receivers::ReceiverSlots;
use super::AppState;
use crate::services::ipc::{
    CancelFirmwareUpdate, CheckLvfsUpdates, ConfirmFirmwareBankSwitch, InspectFirmware,
    QueryFirmwareStatus, RecoverBootloaderDevice, StartFirmwareUpdate, VerifyFirmwareBundle,
};

/// UI cache for firmware inspection, LVFS update checks, two-step bundle
/// verification, and active DFU session progress.
#[derive(Debug, Default)]
pub(super) struct FirmwareUiState {
    pub(super) firmware_reports: BTreeMap<String, FirmwareInventoryReport>,
    pub(super) lvfs_candidates: BTreeMap<String, Vec<LvfsUpdateCandidate>>,
    pub(super) pending_verification: Option<(String, FirmwareVerificationResult)>,
    pub(super) active_dfu_session: Option<DfuSessionStatus>,
    pub(super) receiver_disconnect_confirmed: bool,
    pub(super) firmware_busy: bool,
    pub(super) firmware_error: Option<String>,
    pub(super) close_blocked_notice: bool,
}

impl AppState {
    /// Returns `true` while the background agent is in a non-interruptible
    /// DFU write, chip signature verification, or device restart phase.
    #[must_use]
    pub fn is_firmware_write_in_progress(&self) -> bool {
        self.firmware
            .active_dfu_session
            .as_ref()
            .is_some_and(|session| session.phase.is_critical_write_phase())
    }

    /// Returns `true` while any DFU session is actively executing.
    #[must_use]
    pub fn has_active_dfu_session(&self) -> bool {
        self.firmware
            .active_dfu_session
            .as_ref()
            .is_some_and(|session| session.phase.is_active())
    }

    /// Returns `true` after an accidental window-close attempt was intercepted
    /// during a critical DFU write phase.
    #[must_use]
    pub const fn firmware_close_blocked_notice(&self) -> bool {
        self.firmware.close_blocked_notice
    }

    /// Record that a window close attempt was blocked during a critical DFU
    /// write phase so the root view surfaces the non-destructive Fluent 2 banner.
    pub fn note_firmware_close_blocked(&mut self) -> StateEvents {
        if self.firmware.close_blocked_notice {
            return StateEvents::none();
        }
        self.firmware.close_blocked_notice = true;
        StateEvent::FirmwareChanged.into()
    }

    /// Dismiss the window-close-blocked notice banner.
    pub fn dismiss_firmware_close_blocked(&mut self) -> StateEvents {
        if !self.firmware.close_blocked_notice {
            return StateEvents::none();
        }
        self.firmware.close_blocked_notice = false;
        StateEvent::FirmwareChanged.into()
    }

    /// Latest cached firmware inventory report keyed by exact `device_key`.
    #[must_use]
    pub fn firmware_report(&self, device_key: &str) -> Option<&FirmwareInventoryReport> {
        self.firmware.firmware_reports.get(device_key)
    }

    /// Resolve the cached firmware inventory report for a peripheral [`DeviceRecord`].
    #[must_use]
    pub fn firmware_report_for_record(
        &self,
        record: &DeviceRecord,
    ) -> Option<&FirmwareInventoryReport> {
        self.firmware_report(&record.config_key)
            .or_else(|| self.firmware_report(&record.route_key))
            .or_else(|| {
                record
                    .canonical_key
                    .as_deref()
                    .and_then(|key| self.firmware_report(key))
            })
            .or_else(|| {
                self.firmware.firmware_reports.values().find(|report| {
                    !report.is_receiver
                        && (report.device_name == record.display_name
                            || report.device_name == record.model_name)
                })
            })
    }

    /// Resolve the cached firmware inventory report for a connected receiver on
    /// Settings -> Receivers.
    #[must_use]
    pub(crate) fn firmware_report_for_receiver(
        &self,
        receiver: &ReceiverSlots,
    ) -> Option<&FirmwareInventoryReport> {
        if let Some(report) = self.firmware_report(&receiver.receiver_key) {
            return Some(report);
        }
        self.firmware.firmware_reports.values().find(|report| {
            if !report.is_receiver {
                return false;
            }
            if let Some(uid) = receiver.unique_id.as_deref()
                && report
                    .device_key
                    .to_ascii_lowercase()
                    .contains(&uid.to_ascii_lowercase())
            {
                return true;
            }
            let pid_hex = format!("{:04x}", receiver.product_id);
            report.device_key.to_ascii_lowercase().contains(&pid_hex)
                || report.device_name == receiver.name
        })
    }

    /// Cached on-demand LVFS update candidates for `device_key`, if checked.
    #[must_use]
    pub fn lvfs_candidates(&self, device_key: &str) -> Option<&[LvfsUpdateCandidate]> {
        self.firmware
            .lvfs_candidates
            .get(device_key)
            .map(Vec::as_slice)
    }

    /// Currently verified offline bundle and 10-gate preflight awaiting user
    /// confirmation, if any.
    #[must_use]
    pub fn pending_firmware_verification(&self) -> Option<(&str, &FirmwareVerificationResult)> {
        self.firmware
            .pending_verification
            .as_ref()
            .map(|(key, result)| (key.as_str(), result))
    }

    /// Latest live or recently completed DFU session reported by the agent.
    #[must_use]
    pub const fn active_dfu_session(&self) -> Option<&DfuSessionStatus> {
        self.firmware.active_dfu_session.as_ref()
    }

    /// Whether the user has explicitly confirmed temporary receiver disconnect.
    #[must_use]
    pub const fn receiver_disconnect_confirmed(&self) -> bool {
        self.firmware.receiver_disconnect_confirmed
    }

    /// Whether a firmware inspection, LVFS lookup, verification, or DFU RPC
    /// request is currently in flight.
    #[must_use]
    pub const fn firmware_busy(&self) -> bool {
        self.firmware.firmware_busy
    }

    /// Latest human-readable firmware operation error, if any.
    #[must_use]
    pub fn firmware_error(&self) -> Option<&str> {
        self.firmware.firmware_error.as_deref()
    }

    /// Clear any displayed firmware error banner.
    pub fn clear_firmware_error(&mut self) -> StateEvents {
        if self.firmware.firmware_error.take().is_some() {
            StateEvent::FirmwareChanged.into()
        } else {
            StateEvents::none()
        }
    }

    /// Request read-only `0x0003` firmware inspection for one device (`Some`)
    /// or all connected devices and receivers (`None`).
    pub fn inspect_firmware(&mut self, device_key: Option<String>) -> StateEvents {
        self.firmware.firmware_busy = true;
        self.firmware.firmware_error = None;
        self.send_ipc(InspectFirmware { device_key });
        StateEvent::FirmwareChanged.into()
    }

    /// Query LVFS on demand for matching firmware updates for `device_key`.
    pub fn check_lvfs_updates(&mut self, device_key: String) -> StateEvents {
        self.firmware.firmware_busy = true;
        self.firmware.firmware_error = None;
        self.send_ipc(CheckLvfsUpdates { device_key });
        StateEvent::FirmwareChanged.into()
    }

    /// Mark local offline firmware package validation as in progress before
    /// handing off to the background agent's 10-gate hardware preflight.
    pub fn begin_local_firmware_check(&mut self) -> StateEvents {
        self.firmware.firmware_busy = true;
        self.firmware.firmware_error = None;
        self.firmware.pending_verification = None;
        self.firmware.receiver_disconnect_confirmed = false;
        StateEvent::FirmwareChanged.into()
    }

    /// Surface an immediate offline file validation error (wrong extension,
    /// corrupt `.cab`/`.dfu` header, tampered `SHA-256`, or Class 3 block)
    /// without sending any request to the hardware agent.
    pub fn fail_local_firmware_check(&mut self, message: String) -> StateEvents {
        self.firmware.firmware_busy = false;
        self.firmware.pending_verification = None;
        self.firmware.receiver_disconnect_confirmed = false;
        self.firmware.firmware_error = Some(message);
        StateEvent::FirmwareChanged.into()
    }

    /// Verify a user-selected `.cab` or `.dfu` file against `device_key` and
    /// run all 10 DFU safety preflight gates.
    pub fn verify_firmware_bundle(
        &mut self,
        device_key: String,
        bundle_path: String,
    ) -> StateEvents {
        self.firmware.firmware_busy = true;
        self.firmware.firmware_error = None;
        self.firmware.receiver_disconnect_confirmed = false;
        self.send_ipc(VerifyFirmwareBundle {
            device_key,
            bundle_path,
            confirm_receiver_disconnect: false,
        });
        StateEvent::FirmwareChanged.into()
    }

    /// Toggle explicit receiver-disconnect consent and re-run the 10-gate
    /// preflight check against the pending bundle so `preflight.ready` updates.
    pub fn set_receiver_disconnect_confirmed(&mut self, confirmed: bool) -> StateEvents {
        if self.firmware.receiver_disconnect_confirmed == confirmed {
            return StateEvents::none();
        }
        self.firmware.receiver_disconnect_confirmed = confirmed;
        if let Some((device_key, verification)) = self.firmware.pending_verification.as_ref() {
            let device_key = device_key.clone();
            let bundle_path = verification.bundle.source_path.clone();
            self.firmware.firmware_busy = true;
            self.firmware.firmware_error = None;
            self.send_ipc(VerifyFirmwareBundle {
                device_key,
                bundle_path,
                confirm_receiver_disconnect: confirmed,
            });
        }
        StateEvent::FirmwareChanged.into()
    }

    /// Dismiss the two-step bundle confirmation assistant without flashing.
    pub fn clear_pending_firmware_verification(&mut self) -> StateEvents {
        self.firmware.pending_verification = None;
        self.firmware.receiver_disconnect_confirmed = false;
        self.firmware.firmware_error = None;
        StateEvent::FirmwareChanged.into()
    }

    /// Start a verified hardware-signed DFU session owned by the background
    /// agent, automatically routing bootloader-recovery devices through
    /// `RecoverBootloaderDevice(ReflashBundle)` after the user confirms the
    /// passed 10-gate preflight summary.
    pub fn start_firmware_update(
        &mut self,
        device_key: String,
        bundle_path: String,
    ) -> StateEvents {
        let in_bootloader = self
            .firmware_report(&device_key)
            .is_some_and(|report| report.in_bootloader_recovery);
        if in_bootloader {
            return self.recover_bootloader_device(
                device_key,
                BootloaderRecoveryAction::ReflashBundle { bundle_path },
            );
        }
        let confirmed = self.firmware.receiver_disconnect_confirmed;
        self.firmware.firmware_busy = true;
        self.firmware.firmware_error = None;
        self.send_ipc(StartFirmwareUpdate {
            device_key,
            bundle_path,
            confirm_receiver_disconnect: confirmed,
        });
        StateEvent::FirmwareChanged.into()
    }

    /// Confirm dual-bank activation (`0x00d1`) for `session_id`.
    pub fn confirm_firmware_bank_switch(&mut self, session_id: String) -> StateEvents {
        self.firmware.firmware_busy = true;
        self.firmware.firmware_error = None;
        self.send_ipc(ConfirmFirmwareBankSwitch { session_id });
        StateEvent::FirmwareChanged.into()
    }

    /// Cancel an active cancellable DFU session.
    pub fn cancel_firmware_update(&mut self, session_id: String) -> StateEvents {
        self.firmware.firmware_busy = true;
        self.firmware.firmware_error = None;
        self.send_ipc(CancelFirmwareUpdate { session_id });
        StateEvent::FirmwareChanged.into()
    }

    /// Execute a bootloader recovery action (`ExitBootloader` or `ReflashBundle`).
    pub fn recover_bootloader_device(
        &mut self,
        device_key: String,
        action: BootloaderRecoveryAction,
    ) -> StateEvents {
        self.firmware.firmware_busy = true;
        self.firmware.firmware_error = None;
        self.send_ipc(RecoverBootloaderDevice { device_key, action });
        StateEvent::FirmwareChanged.into()
    }

    /// Ask the agent for its latest DFU session status.
    pub fn refresh_firmware_status(&self) {
        self.send_ipc(QueryFirmwareStatus);
    }

    /// Apply a `FirmwareInspected` reply from the agent.
    pub(crate) fn apply_firmware_inspected(
        &mut self,
        result: Result<Vec<FirmwareInventoryReport>, String>,
    ) -> StateEvents {
        self.firmware.firmware_busy = false;
        match result {
            Ok(reports) => {
                self.firmware.firmware_error = None;
                for report in reports {
                    self.firmware
                        .firmware_reports
                        .insert(report.device_key.clone(), report);
                }
            }
            Err(error) => {
                self.firmware.firmware_error = Some(error);
            }
        }
        StateEvent::FirmwareChanged.into()
    }

    /// Apply a `LvfsUpdatesChecked` reply from the agent.
    pub(crate) fn apply_lvfs_updates_checked(
        &mut self,
        device_key: String,
        result: Result<Vec<LvfsUpdateCandidate>, String>,
    ) -> StateEvents {
        self.firmware.firmware_busy = false;
        match result {
            Ok(candidates) => {
                self.firmware.firmware_error = None;
                self.firmware
                    .lvfs_candidates
                    .insert(device_key, candidates);
            }
            Err(error) => {
                self.firmware.firmware_error = Some(error);
            }
        }
        StateEvent::FirmwareChanged.into()
    }

    /// Apply a `FirmwareBundleVerified` reply from the agent.
    pub(crate) fn apply_firmware_bundle_verified(
        &mut self,
        device_key: String,
        result: Result<FirmwareVerificationResult, String>,
    ) -> StateEvents {
        self.firmware.firmware_busy = false;
        match result {
            Ok(verification) => {
                self.firmware.firmware_error = None;
                self.firmware.pending_verification = Some((device_key, verification));
            }
            Err(error) => {
                self.firmware.pending_verification = None;
                self.firmware.firmware_error = Some(error);
            }
        }
        StateEvent::FirmwareChanged.into()
    }

    /// Apply a `FirmwareUpdateStarted` reply from the agent.
    pub(crate) fn apply_firmware_update_started(
        &mut self,
        result: Result<DfuSessionStatus, String>,
    ) -> StateEvents {
        self.firmware.firmware_busy = false;
        match result {
            Ok(session) => {
                self.firmware.firmware_error = None;
                self.firmware.pending_verification = None;
                self.firmware.receiver_disconnect_confirmed = false;
                self.update_dfu_session(Some(session));
            }
            Err(error) => {
                self.firmware.firmware_error = Some(error);
            }
        }
        StateEvent::FirmwareChanged.into()
    }

    /// Apply a `FirmwareBankSwitchConfirmed` reply from the agent.
    pub(crate) fn apply_firmware_bank_switch_confirmed(
        &mut self,
        result: Result<DfuSessionStatus, String>,
    ) -> StateEvents {
        self.firmware.firmware_busy = false;
        match result {
            Ok(session) => {
                self.firmware.firmware_error = None;
                self.update_dfu_session(Some(session));
            }
            Err(error) => {
                self.firmware.firmware_error = Some(error);
            }
        }
        StateEvent::FirmwareChanged.into()
    }

    /// Apply a `FirmwareUpdateCancelled` reply from the agent.
    pub(crate) fn apply_firmware_update_cancelled(
        &mut self,
        result: Result<bool, String>,
    ) -> StateEvents {
        self.firmware.firmware_busy = false;
        match result {
            Ok(_) => {
                self.firmware.firmware_error = None;
                self.refresh_firmware_status();
            }
            Err(error) => {
                self.firmware.firmware_error = Some(error);
            }
        }
        StateEvent::FirmwareChanged.into()
    }

    /// Apply a `BootloaderRecoveryStarted` reply from the agent.
    pub(crate) fn apply_bootloader_recovery_started(
        &mut self,
        result: Result<DfuSessionStatus, String>,
    ) -> StateEvents {
        self.firmware.firmware_busy = false;
        match result {
            Ok(session) => {
                self.firmware.firmware_error = None;
                self.firmware.pending_verification = None;
                self.firmware.receiver_disconnect_confirmed = false;
                self.update_dfu_session(Some(session));
            }
            Err(error) => {
                self.firmware.firmware_error = Some(error);
            }
        }
        StateEvent::FirmwareChanged.into()
    }

    /// Apply a `FirmwareStatusLoaded` status poll from the agent.
    pub(crate) fn apply_firmware_status_loaded(
        &mut self,
        status: Option<DfuSessionStatus>,
    ) -> StateEvents {
        if self.firmware.active_dfu_session == status {
            return StateEvents::none();
        }
        self.update_dfu_session(status);
        StateEvent::FirmwareChanged.into()
    }

    fn update_dfu_session(&mut self, next: Option<DfuSessionStatus>) {
        let was_active = self.has_active_dfu_session();
        let finished_device = next.as_ref().and_then(|session| {
            matches!(
                session.phase,
                DfuProgressPhase::Completed { .. } | DfuProgressPhase::RecoverableBootloader { .. }
            )
            .then(|| session.device_key.clone())
        });
        if !next
            .as_ref()
            .is_some_and(|session| session.phase.is_critical_write_phase())
        {
            self.firmware.close_blocked_notice = false;
        }
        self.firmware.active_dfu_session = next;
        if was_active && let Some(device_key) = finished_device {
            self.send_ipc(InspectFirmware {
                device_key: Some(device_key),
            });
        }
    }

    #[cfg(test)]
    pub(crate) fn set_firmware_report_for_test(&mut self, report: FirmwareInventoryReport) {
        self.firmware
            .firmware_reports
            .insert(report.device_key.clone(), report);
    }

    #[cfg(test)]
    pub(crate) fn set_active_dfu_session_for_test(&mut self, session: Option<DfuSessionStatus>) {
        self.update_dfu_session(session);
    }

    #[cfg(test)]
    pub(crate) fn set_pending_verification_for_test(
        &mut self,
        pending: Option<(String, FirmwareVerificationResult)>,
    ) {
        self.firmware.pending_verification = pending;
    }
}

#[cfg(test)]
mod tests {
    use openlogi_core::config::Config;
    use openlogi_core::firmware::{
        DfuPreflightReport, DfuProgressPhase, DfuProtocolClass, DfuSessionStatus,
        FirmwareBundleFormat, FirmwareInventoryReport, FirmwareTransportKind,
        VerifiedFirmwareBundle,
    };
    use openlogi_ipc::FirmwareVerificationResult;

    use crate::services::assets::AssetResolver;
    use crate::state::{AppState, Sources, StateEvent};

    fn session_in_phase(phase: DfuProgressPhase) -> DfuSessionStatus {
        DfuSessionStatus {
            session_id: "dfu-test".to_owned(),
            device_key: "unit:a393cae0".to_owned(),
            device_name: "MX Master 3S".to_owned(),
            phase,
            protocol_class: DfuProtocolClass::DualBankResumableD1,
            started_at_utc: "2026-12-31T00:00:00Z".to_owned(),
            journal_path: "dfu-journal.jsonl".to_owned(),
            can_cancel: false,
        }
    }

    #[test]
    fn critical_write_phase_guards_window_close_and_clears_on_completion() {
        let (commands, _rx) = tokio::sync::mpsc::unbounded_channel();
        let mut state = AppState::new(Sources::in_memory(
            Config::ephemeral(),
            &AssetResolver::new(),
            commands,
        ));
        assert!(!state.is_firmware_write_in_progress());

        let events = state.apply_firmware_status_loaded(Some(session_in_phase(
            DfuProgressPhase::Transferring {
                packets_sent: 10,
                packets_total: 100,
                bytes_sent: 160,
                bytes_total: 1600,
            },
        )));
        assert_eq!(events, [StateEvent::FirmwareChanged]);
        assert!(state.is_firmware_write_in_progress());

        let blocked = state.note_firmware_close_blocked();
        assert_eq!(blocked, [StateEvent::FirmwareChanged]);
        assert!(state.firmware_close_blocked_notice());

        let _ = state.apply_firmware_status_loaded(Some(session_in_phase(
            DfuProgressPhase::Completed {
                previous_version: "22.00.0005".to_owned(),
                new_version: "22.01.0006".to_owned(),
            },
        )));
        assert!(!state.is_firmware_write_in_progress());
        assert!(!state.firmware_close_blocked_notice());
    }

    #[test]
    fn local_bundle_check_and_bootloader_reflash_preflight_clear_pending_state() {
        let (commands, _rx) = tokio::sync::mpsc::unbounded_channel();
        let mut state = AppState::new(Sources::in_memory(
            Config::ephemeral(),
            &AssetResolver::new(),
            commands,
        ));

        let _ = state.begin_local_firmware_check();
        assert!(state.firmware_busy());
        assert!(state.firmware_error().is_none());

        let _ = state.fail_local_firmware_check("corrupt .cab archive".to_owned());
        assert!(!state.firmware_busy());
        assert_eq!(state.firmware_error(), Some("corrupt .cab archive"));

        state.set_firmware_report_for_test(FirmwareInventoryReport {
            device_key: "unit:a393cae0".to_owned(),
            device_name: "MX Master 3S".to_owned(),
            transport: FirmwareTransportKind::BoltReceiver,
            is_receiver: false,
            entities: Vec::new(),
            protocol_class: DfuProtocolClass::SignedBootloaderD0,
            in_bootloader_recovery: true,
            battery_percent: None,
            charging: false,
            advisories: Vec::new(),
            lvfs_guid_hint: None,
        });
        state.set_pending_verification_for_test(Some((
            "unit:a393cae0".to_owned(),
            FirmwareVerificationResult {
                bundle: VerifiedFirmwareBundle {
                    source_path: "MPM22.02.dfu".to_owned(),
                    format: FirmwareBundleFormat::SignedDfu,
                    sha256_hex: "a".repeat(64),
                    magic_prefix: "MPM".to_owned(),
                    target_entity_index: 0,
                    major: 22,
                    minor: 2,
                    build: 9,
                    security_level: 1,
                    payload_len: 128,
                    jcat_verified: false,
                    pkcs7_signature_present: false,
                    release_notes: None,
                    warnings: Vec::new(),
                },
                preflight: DfuPreflightReport {
                    ready: true,
                    requires_receiver_disconnect_confirm: false,
                    checks: Vec::new(),
                    blocking_reasons: Vec::new(),
                },
            },
        )));

        let _ = state.start_firmware_update("unit:a393cae0".to_owned(), "MPM22.02.dfu".to_owned());
        assert!(state.firmware_busy());

        let _ = state.apply_bootloader_recovery_started(Ok(session_in_phase(
            DfuProgressPhase::QuiescingAgent,
        )));
        assert!(!state.firmware_busy());
        assert!(state.pending_firmware_verification().is_none());
    }
}
