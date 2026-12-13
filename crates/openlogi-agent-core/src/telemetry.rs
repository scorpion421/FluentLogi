//! Local persistent store for on-device mouse hardware odometer and
//! microswitch telemetry (`0x2250`, `0x2251`, `0x2121`, `0x1b04`).
//!
//! Stores cumulative local lifetime statistics in `<data_dir>/hardware_telemetry.json`
//! (100% local, zero network telemetry, portable-mode safe) while keeping
//! current-session counters in memory.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use openlogi_core::hid::{HardwareTelemetry, HardwareTelemetryCounters, TelemetrySwitch};
use openlogi_hid::HarvestedHardwareStats;
use serde::{Deserialize, Serialize};
use tracing::{debug, warn};

/// Minimum interval between background debounced disk flushes driven by rapid
/// microswitch clicks.
const FLUSH_DEBOUNCE: Duration = Duration::from_secs(12);

/// File name under `openlogi_core::paths::data_dir()`.
pub const TELEMETRY_FILE_NAME: &str = "hardware_telemetry.json";

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct PersistedTelemetryFile {
    #[serde(default)]
    devices: BTreeMap<String, PersistedDeviceEntry>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct PersistedDeviceEntry {
    #[serde(default)]
    lifetime: HardwareTelemetryCounters,
    #[serde(default)]
    active_dpi: Option<u16>,
    #[serde(default)]
    main_wheel_counts_per_rev: u16,
    #[serde(default)]
    thumb_wheel_counts_per_rev: u16,
    #[serde(default)]
    wheel_diameter_mm: u8,
    #[serde(default)]
    supported_switches: Vec<TelemetrySwitch>,
}

#[derive(Clone, Debug, Default)]
struct RuntimeDeviceEntry {
    session: HardwareTelemetryCounters,
    persisted: PersistedDeviceEntry,
    static_probed: bool,
}

impl RuntimeDeviceEntry {
    fn snapshot(&self) -> HardwareTelemetry {
        HardwareTelemetry {
            session: self.session.clone(),
            lifetime: self.persisted.lifetime.clone(),
            active_dpi: self.persisted.active_dpi,
            main_wheel_counts_per_rev: self.persisted.main_wheel_counts_per_rev,
            thumb_wheel_counts_per_rev: self.persisted.thumb_wheel_counts_per_rev,
            wheel_diameter_mm: self.persisted.wheel_diameter_mm,
            supported_switches: self.persisted.supported_switches.clone(),
        }
    }
}

struct StoreInner {
    path: Option<PathBuf>,
    entries: BTreeMap<String, RuntimeDeviceEntry>,
    dirty: bool,
    last_saved: Option<Instant>,
}

impl StoreInner {
    fn save_now(&mut self) {
        let Some(path) = self.path.as_ref() else {
            self.dirty = false;
            return;
        };
        let file = PersistedTelemetryFile {
            devices: self
                .entries
                .iter()
                .map(|(k, v)| (k.clone(), v.persisted.clone()))
                .collect(),
        };
        let Ok(json) = serde_json::to_vec_pretty(&file) else {
            return;
        };
        if let Some(parent) = path.parent()
            && let Err(error) = fs::create_dir_all(parent)
        {
            warn!(?error, path = %parent.display(), "failed to create telemetry directory");
            return;
        }
        let tmp = path.with_extension("json.tmp");
        if let Err(error) = fs::write(&tmp, &json) {
            warn!(?error, path = %tmp.display(), "failed to stage hardware telemetry");
            return;
        }
        if let Err(error) = fs::rename(&tmp, path) {
            if fs::write(path, &json).is_err() {
                warn!(?error, path = %path.display(), "failed to commit hardware telemetry");
                let _ = fs::remove_file(&tmp);
                return;
            }
            let _ = fs::remove_file(&tmp);
        }
        self.dirty = false;
        self.last_saved = Some(Instant::now());
    }

    fn save_debounced(&mut self) {
        if !self.dirty {
            return;
        }
        let due = self
            .last_saved
            .is_none_or(|t| t.elapsed() >= FLUSH_DEBOUNCE);
        if due {
            self.save_now();
        }
    }
}

/// Thread-safe, cloneable store for per-device local hardware telemetry.
#[derive(Clone)]
pub struct HardwareTelemetryStore {
    inner: Arc<Mutex<StoreInner>>,
}

impl Default for HardwareTelemetryStore {
    fn default() -> Self {
        Self::in_memory()
    }
}

impl HardwareTelemetryStore {
    /// Opens or initializes the persistent telemetry store at `path`.
    #[must_use]
    pub fn open(path: PathBuf) -> Self {
        let loaded = load_from_disk(&path);
        let entries = loaded
            .devices
            .into_iter()
            .map(|(key, persisted)| {
                (
                    key,
                    RuntimeDeviceEntry {
                        session: HardwareTelemetryCounters::default(),
                        persisted,
                        static_probed: false,
                    },
                )
            })
            .collect();
        Self {
            inner: Arc::new(Mutex::new(StoreInner {
                path: Some(path),
                entries,
                dirty: false,
                last_saved: None,
            })),
        }
    }

    /// Creates an in-memory store that never touches disk (used in unit tests).
    #[must_use]
    pub fn in_memory() -> Self {
        Self {
            inner: Arc::new(Mutex::new(StoreInner {
                path: None,
                entries: BTreeMap::new(),
                dirty: false,
                last_saved: None,
            })),
        }
    }

    /// Whether static wheel geometry and switch inventory have already been
    /// probed in this agent run for `device_key`.
    #[must_use]
    pub fn has_probed_static_metadata(&self, device_key: &str) -> bool {
        let guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        guard
            .entries
            .get(device_key)
            .is_some_and(|e| e.static_probed)
    }

    /// Records hardware microswitch clicks reported by `0x1b04` / `0x2150`.
    pub fn record_switch_clicks(&self, device_key: &str, switch: TelemetrySwitch, count: u64) {
        if count == 0 || device_key.is_empty() {
            return;
        }
        let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let entry = guard.entries.entry(device_key.to_owned()).or_default();
        entry.session.record_switch_clicks(switch, count);
        entry.persisted.lifetime.record_switch_clicks(switch, count);
        guard.dirty = true;
        guard.save_debounced();
    }

    /// Applies one harvested hardware counter sample (`0x2250` + `0x2251`) and
    /// returns the updated [`HardwareTelemetry`] snapshot.
    pub fn apply_harvest(
        &self,
        device_key: &str,
        sample: &HarvestedHardwareStats,
        included_static_metadata: bool,
    ) -> HardwareTelemetry {
        let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let entry = guard.entries.entry(device_key.to_owned()).or_default();

        if let Some(dpi) = sample.active_dpi {
            entry.persisted.active_dpi = Some(dpi);
        }
        if included_static_metadata {
            if sample.main_wheel_counts_per_rev > 0 {
                entry.persisted.main_wheel_counts_per_rev = sample.main_wheel_counts_per_rev;
            }
            if sample.thumb_wheel_counts_per_rev > 0 {
                entry.persisted.thumb_wheel_counts_per_rev = sample.thumb_wheel_counts_per_rev;
            }
            if sample.wheel_diameter_mm > 0 {
                entry.persisted.wheel_diameter_mm = sample.wheel_diameter_mm;
            }
            if !sample.supported_switches.is_empty() {
                entry
                    .persisted
                    .supported_switches
                    .clone_from(&sample.supported_switches);
            }
            entry.static_probed = true;
        }

        let effective_dpi = sample.active_dpi.or(entry.persisted.active_dpi);
        let non_zero_delta = sample.sensor_counts > 0
            || sample.main_wheel_pulses > 0
            || sample.thumb_wheel_pulses > 0
            || sample.ratchet_switches > 0;

        entry.session.record_harvest(
            sample.sensor_counts,
            effective_dpi,
            sample.main_wheel_pulses,
            sample.thumb_wheel_pulses,
            sample.ratchet_switches,
        );
        entry.persisted.lifetime.record_harvest(
            sample.sensor_counts,
            effective_dpi,
            sample.main_wheel_pulses,
            sample.thumb_wheel_pulses,
            sample.ratchet_switches,
        );

        let snapshot = entry.snapshot();
        if non_zero_delta || included_static_metadata {
            guard.dirty = true;
            guard.save_debounced();
        }
        snapshot
    }

    /// Returns the cached snapshot for `device_key` without hardware I/O.
    #[must_use]
    pub fn snapshot_for(&self, device_key: &str) -> HardwareTelemetry {
        let guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        guard
            .entries
            .get(device_key)
            .map(RuntimeDeviceEntry::snapshot)
            .unwrap_or_default()
    }

    /// Resets both session and cumulative lifetime counters for `device_key`,
    /// preserving hardware geometry metadata, and flushes immediately to disk.
    pub fn reset_device(
        &self,
        device_key: &str,
        fresh_metadata: Option<&HarvestedHardwareStats>,
    ) -> HardwareTelemetry {
        let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let entry = guard.entries.entry(device_key.to_owned()).or_default();
        entry.session = HardwareTelemetryCounters::default();
        entry.persisted.lifetime = HardwareTelemetryCounters::default();
        if let Some(sample) = fresh_metadata {
            if let Some(dpi) = sample.active_dpi {
                entry.persisted.active_dpi = Some(dpi);
            }
            if sample.main_wheel_counts_per_rev > 0 {
                entry.persisted.main_wheel_counts_per_rev = sample.main_wheel_counts_per_rev;
            }
            if sample.thumb_wheel_counts_per_rev > 0 {
                entry.persisted.thumb_wheel_counts_per_rev = sample.thumb_wheel_counts_per_rev;
            }
            if sample.wheel_diameter_mm > 0 {
                entry.persisted.wheel_diameter_mm = sample.wheel_diameter_mm;
            }
            if !sample.supported_switches.is_empty() {
                entry
                    .persisted
                    .supported_switches
                    .clone_from(&sample.supported_switches);
            }
            entry.static_probed = true;
        }
        let snapshot = entry.snapshot();
        guard.dirty = true;
        guard.save_now();
        snapshot
    }

    /// Flushes any pending unsaved telemetry changes to disk immediately.
    pub fn flush(&self) {
        let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if guard.dirty {
            guard.save_now();
        }
    }
}

fn load_from_disk(path: &Path) -> PersistedTelemetryFile {
    let Ok(bytes) = fs::read(path) else {
        return PersistedTelemetryFile::default();
    };
    match serde_json::from_slice(&bytes) {
        Ok(parsed) => parsed,
        Err(error) => {
            debug!(?error, path = %path.display(), "ignoring unreadable hardware_telemetry.json");
            PersistedTelemetryFile::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persists_lifetime_across_restarts_while_session_starts_fresh_and_resets_cleanly() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join(TELEMETRY_FILE_NAME);

        let store = HardwareTelemetryStore::open(path.clone());
        store.record_switch_clicks("2b034:unit:2340lz53", TelemetrySwitch::LeftClick, 12);
        let sample = HarvestedHardwareStats {
            sensor_counts: 16_000,
            active_dpi: Some(8_000),
            main_wheel_pulses: 720,
            thumb_wheel_pulses: 120,
            ratchet_switches: 2,
            main_wheel_counts_per_rev: 360,
            thumb_wheel_counts_per_rev: 120,
            wheel_diameter_mm: 24,
            supported_switches: vec![TelemetrySwitch::LeftClick, TelemetrySwitch::RightClick],
        };
        let snap1 = store.apply_harvest("2b034:unit:2340lz53", &sample, true);
        assert_eq!(snap1.session.sensor_distance_um, 50_800);
        assert_eq!(snap1.lifetime.sensor_distance_um, 50_800);
        assert_eq!(snap1.lifetime.clicks_for(TelemetrySwitch::LeftClick), 12);
        store.flush();

        // Simulate agent restart: session starts at 0, lifetime keeps 50,800 um and 12 clicks.
        let reloaded = HardwareTelemetryStore::open(path);
        reloaded.record_switch_clicks("2b034:unit:2340lz53", TelemetrySwitch::LeftClick, 3);
        let snap2 = reloaded.snapshot_for("2b034:unit:2340lz53");
        assert_eq!(snap2.session.sensor_distance_um, 0);
        assert_eq!(snap2.session.clicks_for(TelemetrySwitch::LeftClick), 3);
        assert_eq!(snap2.lifetime.sensor_distance_um, 50_800);
        assert_eq!(snap2.lifetime.clicks_for(TelemetrySwitch::LeftClick), 15);
        assert_eq!(snap2.wheel_diameter_mm, 24);

        let cleared = reloaded.reset_device("2b034:unit:2340lz53", Some(&sample));
        assert_eq!(cleared.session.total_clicks(), 0);
        assert_eq!(cleared.lifetime.total_clicks(), 0);
        assert_eq!(cleared.lifetime.sensor_distance_um, 0);
        assert_eq!(cleared.wheel_diameter_mm, 24);
    }
}
