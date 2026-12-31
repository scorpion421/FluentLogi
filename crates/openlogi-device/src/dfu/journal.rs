//! Crash-safe append-only `dfu-journal.jsonl` flight recorder.
//!
//! Every DFU phase transition is flushed to disk with [`std::fs::File::sync_all`]
//! immediately after writing so power loss or process crashes still leave a
//! forensic trail of the exact pre-flash firmware inventory and last reached
//! phase.

use std::fmt::Write as _;
use std::fs::{self, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use openlogi_core::firmware::FirmwareInventoryReport;
use serde::{Deserialize, Serialize};

/// Single append-only audit line persisted to `dfu-journal.jsonl`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DfuJournalEntry {
    /// UTC ISO-8601 timestamp (`YYYY-MM-DDTHH:MM:SSZ`).
    pub timestamp_utc: String,
    /// Stable identifier of the DFU session.
    pub session_id: String,
    /// Stable device key identifying the target peripheral or receiver.
    pub device_key: String,
    /// DFU lifecycle phase name recorded by this entry.
    pub phase: String,
    /// Lowercase hexadecimal SHA-256 digest of the firmware bundle.
    pub bundle_sha256: String,
    /// Transport description active during this session.
    pub transport: String,
    /// Snapshot of firmware entities reported before or during the session.
    pub entities_snapshot: Vec<String>,
    /// Human-readable phase detail or diagnostic message.
    pub detail: String,
}

/// Crash-safe append-only JSON Lines flight recorder for DFU sessions.
#[derive(Debug, Clone)]
pub struct DfuJournal {
    path: PathBuf,
    session_id: String,
}

impl DfuJournal {
    /// Create a flight recorder targeting `path` for `session_id`.
    #[must_use]
    pub fn new(path: PathBuf, session_id: impl Into<String>) -> Self {
        Self {
            path,
            session_id: session_id.into(),
        }
    }

    /// Filesystem path of the `dfu-journal.jsonl` log file.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Session identifier stamped onto entries logged by this recorder.
    #[must_use]
    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    /// Append one [`DfuJournalEntry`] as a single compact JSON line and call
    /// [`std::fs::File::sync_all`] immediately for crash safety.
    pub fn append(&self, entry: &DfuJournalEntry) -> io::Result<()> {
        if let Some(parent) = self.path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }

        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        let mut line = encode_entry_json_line(entry);
        line.push('\n');
        file.write_all(line.as_bytes())?;
        file.sync_all()?;
        Ok(())
    }

    /// Convenience helper building and durably appending a [`DfuJournalEntry`]
    /// from an inventory snapshot and phase label.
    pub fn log_phase(
        &self,
        report: &FirmwareInventoryReport,
        bundle_sha256: &str,
        phase: &str,
        detail: impl Into<String>,
    ) -> io::Result<()> {
        let entry = DfuJournalEntry {
            timestamp_utc: now_utc_iso8601(),
            session_id: self.session_id.clone(),
            device_key: report.device_key.clone(),
            phase: phase.to_owned(),
            bundle_sha256: bundle_sha256.to_owned(),
            transport: format!("{:?}", report.transport),
            entities_snapshot: entities_snapshot_strings(report),
            detail: detail.into(),
        };
        self.append(&entry)
    }
}

/// Format all entities in `report` into compact audit summary strings.
#[must_use]
pub fn entities_snapshot_strings(report: &FirmwareInventoryReport) -> Vec<String> {
    report
        .entities
        .iter()
        .map(|entity| {
            format!(
                "#{}:{:?}:{}:{}:active={}",
                entity.entity_index,
                entity.kind,
                entity.prefix,
                entity.version_string(),
                entity.active
            )
        })
        .collect()
}

/// Return the current system wall-clock time formatted as UTC ISO-8601
/// (`YYYY-MM-DDTHH:MM:SSZ`) without external datetime crates.
#[must_use]
pub fn now_utc_iso8601() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs());
    format_unix_secs_iso8601(secs)
}

/// Convert seconds since the Unix epoch into `YYYY-MM-DDTHH:MM:SSZ` using
/// Howard Hinnant's civil-from-days calendar conversion.
fn format_unix_secs_iso8601(unix_secs: u64) -> String {
    let days_since_epoch = unix_secs / 86_400;
    let secs_of_day = unix_secs % 86_400;
    let hour = secs_of_day / 3_600;
    let minute = (secs_of_day % 3_600) / 60;
    let second = secs_of_day % 60;

    let civil_days = i64::try_from(days_since_epoch).unwrap_or(0) + 719_468;
    let era = if civil_days >= 0 {
        civil_days
    } else {
        civil_days - 146_096
    } / 146_097;
    let day_of_era = u64::try_from(civil_days - era * 146_097).unwrap_or(0);
    let year_of_era = (day_of_era - day_of_era / 1_460 + day_of_era / 36_524
        - day_of_era / 146_096)
        / 365;
    let base_year = i64::try_from(year_of_era).unwrap_or(0) + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = if month_prime < 10 {
        month_prime + 3
    } else {
        month_prime - 9
    };
    let year = base_year + i64::from(month <= 2);

    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

/// Encode [`DfuJournalEntry`] as a single compact RFC 8259 JSON object line
/// without requiring `serde_json` as a runtime dependency of `openlogi-device`.
fn encode_entry_json_line(entry: &DfuJournalEntry) -> String {
    let mut out = String::with_capacity(256);
    out.push('{');
    push_json_kv(&mut out, "timestamp_utc", &entry.timestamp_utc, false);
    push_json_kv(&mut out, "session_id", &entry.session_id, true);
    push_json_kv(&mut out, "device_key", &entry.device_key, true);
    push_json_kv(&mut out, "phase", &entry.phase, true);
    push_json_kv(&mut out, "bundle_sha256", &entry.bundle_sha256, true);
    push_json_kv(&mut out, "transport", &entry.transport, true);
    out.push_str(",\"entities_snapshot\":[");
    for (idx, item) in entry.entities_snapshot.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        push_json_string(&mut out, item);
    }
    out.push(']');
    push_json_kv(&mut out, "detail", &entry.detail, true);
    out.push('}');
    out
}

fn push_json_kv(out: &mut String, key: &str, value: &str, leading_comma: bool) {
    if leading_comma {
        out.push(',');
    }
    push_json_string(out, key);
    out.push(':');
    push_json_string(out, value);
}

fn push_json_string(out: &mut String, value: &str) {
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if u32::from(c) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}
