//! Strictly read-only firmware inventory and on-demand LVFS lookup cache for
//! [`super::AppState`].

use std::collections::BTreeMap;

use openlogi_core::firmware::{FirmwareInventoryReport, LvfsUpdateCandidate};

use super::AppState;
use super::devices::DeviceRecord;
use super::events::{StateEvent, StateEvents};
use super::receivers::ReceiverSlots;
use crate::services::ipc::{CheckLvfsUpdates, InspectFirmware};

/// UI cache for read-only firmware inspection and on-demand LVFS release notes.
#[derive(Debug, Default)]
pub(super) struct FirmwareUiState {
    pub(super) firmware_reports: BTreeMap<String, FirmwareInventoryReport>,
    pub(super) lvfs_candidates: BTreeMap<String, Vec<LvfsUpdateCandidate>>,
    pub(super) firmware_busy: bool,
    pub(super) firmware_error: Option<String>,
}

impl AppState {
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
    /// `Settings -> Receivers`.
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

    /// Cached on-demand LVFS release info for `device_key`, if checked.
    #[must_use]
    pub fn lvfs_candidates(&self, device_key: &str) -> Option<&[LvfsUpdateCandidate]> {
        self.firmware
            .lvfs_candidates
            .get(device_key)
            .map(Vec::as_slice)
    }

    /// Whether a read-only firmware inspection or LVFS lookup RPC is in flight.
    #[must_use]
    pub const fn firmware_busy(&self) -> bool {
        self.firmware.firmware_busy
    }

    /// Latest human-readable firmware inspection error, if any.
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

    /// Request strictly read-only firmware inspection for one device (`Some`)
    /// or all connected devices and receivers (`None`).
    pub fn inspect_firmware(&mut self, device_key: Option<String>) -> StateEvents {
        self.firmware.firmware_busy = true;
        self.firmware.firmware_error = None;
        self.send_ipc(InspectFirmware { device_key });
        StateEvent::FirmwareChanged.into()
    }

    /// Query LVFS on demand for read-only release info matching `device_key`.
    pub fn check_lvfs_updates(&mut self, device_key: String) -> StateEvents {
        self.firmware.firmware_busy = true;
        self.firmware.firmware_error = None;
        self.send_ipc(CheckLvfsUpdates { device_key });
        StateEvent::FirmwareChanged.into()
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
            Err(message) => {
                self.firmware.firmware_error = Some(message);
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
                self.firmware.lvfs_candidates.insert(device_key, candidates);
            }
            Err(message) => {
                self.firmware.firmware_error = Some(message);
            }
        }
        StateEvent::FirmwareChanged.into()
    }
}

#[cfg(test)]
mod tests {
    use openlogi_core::config::Config;
    use openlogi_core::firmware::{FirmwareEntityKind, FirmwareEntityRecord, FirmwareTransportKind};

    use super::*;
    use crate::services::assets::AssetResolver;
    use crate::services::ipc::Command;
    use crate::state::Sources;

    #[test]
    fn inspect_and_lvfs_check_dispatch_readonly_commands_and_cache_results() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut state = AppState::new(Sources::in_memory(
            Config::ephemeral(),
            &AssetResolver::new(),
            tx,
        ));
        let _ = state.inspect_firmware(Some("unit:mx3s".to_owned()));
        assert!(state.firmware_busy());
        assert!(matches!(
            rx.try_recv(),
            Ok(Command::InspectFirmware(InspectFirmware { device_key: Some(ref k) })) if k == "unit:mx3s"
        ));

        let report = FirmwareInventoryReport {
            device_key: "unit:mx3s".to_owned(),
            device_name: "MX Master 3S".to_owned(),
            transport: FirmwareTransportKind::BoltReceiver,
            is_receiver: false,
            entities: vec![FirmwareEntityRecord {
                entity_index: 0,
                kind: FirmwareEntityKind::MainApplication,
                prefix: "MPM".to_owned(),
                major: 22,
                minor: 1,
                build: 6,
                active: true,
                transport_pid: Some(0xb034),
            }],
            in_bootloader_mode: false,
            battery_percent: Some(80),
            charging: false,
            advisories: Vec::new(),
            lvfs_guid_hint: None,
        };
        let _ = state.apply_firmware_inspected(Ok(vec![report]));
        assert!(!state.firmware_busy());
        assert_eq!(
            state
                .firmware_report("unit:mx3s")
                .and_then(FirmwareInventoryReport::active_main_entity)
                .map(FirmwareEntityRecord::version_string)
                .as_deref(),
            Some("22.01.0006")
        );

        let _ = state.check_lvfs_updates("unit:mx3s".to_owned());
        assert!(matches!(
            rx.try_recv(),
            Ok(Command::CheckLvfsUpdates(CheckLvfsUpdates { ref device_key })) if device_key == "unit:mx3s"
        ));
        let _ = state.apply_lvfs_updates_checked("unit:mx3s".to_owned(), Ok(Vec::new()));
        assert_eq!(state.lvfs_candidates("unit:mx3s"), Some(&[][..]));
    }
}
