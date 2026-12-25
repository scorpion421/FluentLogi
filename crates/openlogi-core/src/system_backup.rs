//! Full local system backup, inspection, selective restoration, and automatic
//! rollback snapshots (`.fluentlogi-backup.zip`).
//!
//! Strictly offline and zero-cloud: archives `config.toml`, `data/custom_hardware`,
//! `data/custom_icons`, `data/hardware_telemetry.json`, and user-modified
//! `locales/*.toml` with per-entry SHA-256 verification and strict separation
//! between Portable (`<portable_root>\backups`) and Installed
//! (`%APPDATA%\FluentLogi\backups` on Windows) distributions.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use atomic_write_file::AtomicWriteFile;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::config::{Config, ConfigError, FlowConfig};
use crate::paths::{self, PathsError};
use crate::zip_archive::{
    DEFAULT_MAX_ARCHIVE_ENTRIES, DEFAULT_MAX_UNCOMPRESSED_BYTES, ZipArchiveError, build_zip_bytes,
    read_zip_file, sha256_hex, validate_relative_entry_path,
};

/// Format version for `.fluentlogi-backup.zip` manifests.
pub const SYSTEM_BACKUP_FORMAT_VERSION: u32 = 1;

/// Maximum number of automatic rollback snapshots retained in [`paths::backups_dir`].
pub const MAX_AUTO_ROLLBACK_SNAPSHOTS: usize = 5;

const MANIFEST_ENTRY_NAME: &str = "manifest.json";
const CONFIG_ENTRY_NAME: &str = "config.toml";
const TELEMETRY_ENTRY_NAME: &str = "data/hardware_telemetry.json";
const CUSTOM_HARDWARE_PREFIX: &str = "data/custom_hardware/";
const CUSTOM_ICONS_PREFIX: &str = "data/custom_icons/";
const LOCALES_PREFIX: &str = "locales/";

const fn default_true() -> bool {
    true
}

/// Why an automatic pre-change rollback snapshot was created.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutoSnapshotReason {
    /// Taken automatically right before restoring a backup archive.
    PreRestore,
    /// Taken automatically right before applying a `Logi Options+` profile import.
    PreOptionsPlusImport,
    /// Taken automatically right before staging/applying an in-app self-update.
    PreSelfUpdate,
    /// Taken automatically right before applying a legacy `Logitech Options` profile import.
    PreLegacyOptionsImport,
}

impl AutoSnapshotReason {
    /// Short filename slug used in `auto-<slug>-<unix_ts>.fluentlogi-backup.zip`.
    #[must_use]
    pub const fn slug(self) -> &'static str {
        match self {
            Self::PreRestore => "pre-restore",
            Self::PreOptionsPlusImport => "pre-options-plus-import",
            Self::PreSelfUpdate => "pre-self-update",
            Self::PreLegacyOptionsImport => "pre-legacy-options-import",
        }
    }

    /// Human-readable English label for UI rollback rows and CLI output.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::PreRestore => "Before backup restore",
            Self::PreOptionsPlusImport => "Before Logi Options+ import",
            Self::PreSelfUpdate => "Before application update",
            Self::PreLegacyOptionsImport => "Before Logitech Options (legacy) import",
        }
    }
}

/// Integrity record for a single file stored inside a `.fluentlogi-backup.zip`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupFileEntry {
    /// Normalized `/` relative path inside the archive.
    pub path: String,
    /// Uncompressed byte length.
    pub size_bytes: u64,
    /// Lowercase hexadecimal SHA-256 digest of the uncompressed payload.
    pub sha256: String,
}

/// Top-level metadata stored at `manifest.json` inside every `.fluentlogi-backup.zip`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemBackupManifest {
    /// Backup archive format version (`1`).
    pub format_version: u32,
    /// FluentLogi application version that created the backup.
    pub app_version: String,
    /// Unix epoch timestamp (UTC seconds) when the archive was created.
    pub created_at_unix_seconds: u64,
    /// `"portable"` or `"installed"` distribution mode of the source instance.
    pub distribution_mode: String,
    /// `config.toml` schema version stored inside the archive.
    pub config_schema_version: u32,
    /// Optional automatic rollback reason (`None` for user-initiated backups).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_reason: Option<AutoSnapshotReason>,
    /// Number of configured devices in `config.toml`.
    pub device_count: usize,
    /// Number of reusable Smart Actions in `config.toml`.
    pub smart_action_count: usize,
    /// Every non-manifest file in the archive with its SHA-256 digest.
    pub files: Vec<BackupFileEntry>,
}

/// Which sections of a `.fluentlogi-backup.zip` should be applied during restore.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "restore checkboxes correspond to independent user-selectable archive sections"
)]
pub struct BackupRestoreSelection {
    /// Restore `config.toml` device settings, bindings, per-app profiles, Actions Ring, and HUD/Tray settings.
    #[serde(default = "default_true")]
    pub include_config_and_profiles: bool,
    /// Restore reusable Smart Actions 2.0 definitions (`Config.smart_actions`).
    #[serde(default = "default_true")]
    pub include_smart_actions: bool,
    /// Restore `data/custom_hardware/**`, `data/custom_icons/**`, and `locales/*.toml`.
    #[serde(default = "default_true")]
    pub include_custom_assets: bool,
    /// Restore `data/hardware_telemetry.json` odometer and switch click counters.
    #[serde(default = "default_true")]
    pub include_hardware_telemetry: bool,
    /// Restore `[flow]` mTLS identity and peer certificates (`false` when migrating
    /// settings to a second computer so two peers do not share one private key).
    #[serde(default = "default_true")]
    pub include_flow_identity: bool,
}

impl Default for BackupRestoreSelection {
    fn default() -> Self {
        Self {
            include_config_and_profiles: true,
            include_smart_actions: true,
            include_custom_assets: true,
            include_hardware_telemetry: true,
            include_flow_identity: true,
        }
    }
}

/// Summary returned after restoring a `.fluentlogi-backup.zip`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BackupRestoreReport {
    /// Parsed manifest from the restored archive.
    pub manifest: SystemBackupManifest,
    /// Number of files written to the local configuration/data directories.
    pub restored_files: usize,
    /// Path of the automatic pre-restore rollback archive, when created.
    pub pre_restore_snapshot: Option<PathBuf>,
}

/// Metadata entry for an automatic rollback snapshot discovered in [`paths::backups_dir`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutoSnapshotInfo {
    /// Full path to the `.fluentlogi-backup.zip` file.
    pub path: PathBuf,
    /// Parsed manifest from the archive.
    pub manifest: SystemBackupManifest,
    /// Compressed file size on disk in bytes.
    pub archive_size_bytes: u64,
}

/// Resolved local directories for backup creation and restoration (injectable in tests).
#[derive(Clone, Debug)]
pub struct SystemBackupRoots {
    /// Path to `config.toml`.
    pub config_path: PathBuf,
    /// Path to `data/` (`<portable_root>\data` or `%APPDATA%\FluentLogi\data`).
    pub data_dir: PathBuf,
    /// Path to user-editable `locales/` directory when present.
    pub locales_dir: Option<PathBuf>,
    /// Path to `backups/` directory for automatic rollback snapshots.
    pub backups_dir: PathBuf,
    /// Whether the running instance is a portable distribution.
    pub is_portable: bool,
}

impl SystemBackupRoots {
    /// Resolve the active process's backup roots from [`crate::paths`].
    pub fn resolve_current() -> Result<Self, PathsError> {
        Ok(Self {
            config_path: paths::config_path()?,
            data_dir: paths::data_dir()?,
            locales_dir: paths::config_dir()
                .ok()
                .map(|dir| dir.join(paths::LOCALES_DIR_NAME)),
            backups_dir: paths::backups_dir()?,
            is_portable: paths::is_portable(),
        })
    }
}

/// Errors returned by full system backup or restore operations.
#[derive(Debug, Error)]
pub enum SystemBackupError {
    /// Could not resolve application directories.
    #[error("could not resolve backup paths: {0}")]
    Paths(#[from] PathsError),
    /// Filesystem I/O failure.
    #[error("backup filesystem error: {0}")]
    Io(#[from] io::Error),
    /// ZIP archive encoding or decoding failure.
    #[error("backup archive error: {0}")]
    Zip(#[from] ZipArchiveError),
    /// Manifest JSON serialization or deserialization failed.
    #[error("invalid backup manifest: {0}")]
    ManifestJson(#[from] serde_json::Error),
    /// Config parsing or writing failed.
    #[error("backup configuration error: {0}")]
    Config(#[from] ConfigError),
    /// Archive carries an unsupported future backup format version.
    #[error("unsupported backup format version {0}")]
    UnsupportedFormatVersion(u32),
    /// Archive is missing `manifest.json` or a listed file.
    #[error("backup archive is incomplete: missing {0}")]
    MissingEntry(String),
    /// Uncompressed file SHA-256 or byte size did not match `manifest.json`.
    #[error("backup integrity check failed for {0}")]
    HashMismatch(String),
}

/// Create a full offline `.fluentlogi-backup.zip` at `destination` from the
/// active process's directories.
pub fn create_system_backup(destination: &Path) -> Result<SystemBackupManifest, SystemBackupError> {
    let roots = SystemBackupRoots::resolve_current()?;
    create_system_backup_from_roots(&roots, destination, None)
}

/// Create an automatic pre-change rollback snapshot in [`paths::backups_dir`]
/// and prune older automatic snapshots beyond [`MAX_AUTO_ROLLBACK_SNAPSHOTS`].
pub fn create_auto_rollback_snapshot(
    reason: AutoSnapshotReason,
) -> Result<PathBuf, SystemBackupError> {
    let roots = SystemBackupRoots::resolve_current()?;
    create_auto_rollback_snapshot_in_roots(&roots, reason)
}

/// Create an automatic rollback snapshot using explicit `roots` (used by tests
/// and production alike).
pub fn create_auto_rollback_snapshot_in_roots(
    roots: &SystemBackupRoots,
    reason: AutoSnapshotReason,
) -> Result<PathBuf, SystemBackupError> {
    fs::create_dir_all(&roots.backups_dir)?;
    let now = unix_now_seconds();
    let filename = format!("auto-{}-{now}.fluentlogi-backup.zip", reason.slug());
    let mut target = roots.backups_dir.join(filename);
    let mut suffix = 1u32;
    while target.exists() {
        target = roots.backups_dir.join(format!(
            "auto-{}-{now}-{suffix}.fluentlogi-backup.zip",
            reason.slug()
        ));
        suffix = suffix.saturating_add(1);
    }
    create_system_backup_from_roots(roots, &target, Some(reason))?;
    prune_auto_snapshots(&roots.backups_dir, MAX_AUTO_ROLLBACK_SNAPSHOTS);
    Ok(target)
}

/// List automatic rollback snapshots in [`paths::backups_dir`], newest first.
pub fn list_auto_rollback_snapshots() -> Result<Vec<AutoSnapshotInfo>, SystemBackupError> {
    let roots = SystemBackupRoots::resolve_current()?;
    Ok(list_auto_rollback_snapshots_in_dir(&roots.backups_dir))
}

/// List automatic rollback snapshots inside `backups_dir`, newest first.
#[must_use]
pub fn list_auto_rollback_snapshots_in_dir(backups_dir: &Path) -> Vec<AutoSnapshotInfo> {
    let Ok(read_dir) = fs::read_dir(backups_dir) else {
        return Vec::new();
    };
    let mut items = Vec::new();
    for entry in read_dir.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !name.starts_with("auto-") || !name.ends_with(".fluentlogi-backup.zip") {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if let Ok(manifest) = inspect_system_backup(&path) {
            items.push(AutoSnapshotInfo {
                path,
                manifest,
                archive_size_bytes: meta.len(),
            });
        }
    }
    items.sort_by(|a, b| {
        b.manifest
            .created_at_unix_seconds
            .cmp(&a.manifest.created_at_unix_seconds)
            .then_with(|| b.path.cmp(&a.path))
    });
    items
}

fn prune_auto_snapshots(backups_dir: &Path, keep: usize) {
    let snapshots = list_auto_rollback_snapshots_in_dir(backups_dir);
    for stale in snapshots.into_iter().skip(keep) {
        let _ = fs::remove_file(stale.path);
    }
}

/// Build and atomically write a `.fluentlogi-backup.zip` from `roots`.
pub fn create_system_backup_from_roots(
    roots: &SystemBackupRoots,
    destination: &Path,
    auto_reason: Option<AutoSnapshotReason>,
) -> Result<SystemBackupManifest, SystemBackupError> {
    let config = if roots.config_path.is_file() {
        Config::load_from_path(&roots.config_path)?
    } else {
        Config::default()
    };
    let config_toml = toml::to_string_pretty(&config).map_err(ConfigError::Serialize)?;

    let mut payload_files: Vec<(String, Vec<u8>)> = Vec::new();
    payload_files.push((CONFIG_ENTRY_NAME.to_owned(), config_toml.into_bytes()));

    let custom_hw_dir = roots.data_dir.join(paths::CUSTOM_HARDWARE_DIR_NAME);
    collect_directory_files(&custom_hw_dir, CUSTOM_HARDWARE_PREFIX, &mut payload_files)?;

    let custom_icons_dir = roots.data_dir.join(paths::CUSTOM_ICONS_DIR_NAME);
    collect_directory_files(&custom_icons_dir, CUSTOM_ICONS_PREFIX, &mut payload_files)?;

    let telemetry_path = roots.data_dir.join("hardware_telemetry.json");
    if telemetry_path.is_file() {
        payload_files.push((TELEMETRY_ENTRY_NAME.to_owned(), fs::read(&telemetry_path)?));
    }

    if let Some(locales_dir) = &roots.locales_dir
        && locales_dir.is_dir()
    {
        collect_toml_files_only(locales_dir, LOCALES_PREFIX, &mut payload_files)?;
    }

    payload_files.sort_by(|a, b| a.0.cmp(&b.0));

    let manifest_entries: Vec<BackupFileEntry> = payload_files
        .iter()
        .map(|(path, bytes)| BackupFileEntry {
            path: path.clone(),
            size_bytes: bytes.len() as u64,
            sha256: sha256_hex(bytes),
        })
        .collect();

    let manifest = SystemBackupManifest {
        format_version: SYSTEM_BACKUP_FORMAT_VERSION,
        app_version: env!("CARGO_PKG_VERSION").to_owned(),
        created_at_unix_seconds: unix_now_seconds(),
        distribution_mode: if roots.is_portable {
            "portable".to_owned()
        } else {
            "installed".to_owned()
        },
        config_schema_version: config.schema_version,
        auto_reason,
        device_count: config.devices.len(),
        smart_action_count: config.smart_actions.len(),
        files: manifest_entries,
    };

    let manifest_bytes = serde_json::to_vec_pretty(&manifest)?;
    let mut all_entries = Vec::with_capacity(payload_files.len() + 1);
    all_entries.push((MANIFEST_ENTRY_NAME.to_owned(), manifest_bytes));
    all_entries.extend(payload_files);

    let zip_bytes = build_zip_bytes(&all_entries)?;
    if let Some(parent) = destination.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    write_bytes_atomic(destination, &zip_bytes)?;
    Ok(manifest)
}

/// Inspect and cryptographically verify every file hash inside a
/// `.fluentlogi-backup.zip` without modifying local state.
pub fn inspect_system_backup(
    archive_path: &Path,
) -> Result<SystemBackupManifest, SystemBackupError> {
    let (_, manifest) = load_and_verify_archive(archive_path)?;
    Ok(manifest)
}

/// Restore selected sections from `archive_path` into the active process's
/// configuration and data directories, taking an automatic pre-restore rollback
/// snapshot first when `create_pre_restore_snapshot` is `true`.
pub fn restore_system_backup(
    archive_path: &Path,
    selection: BackupRestoreSelection,
    create_pre_restore_snapshot: bool,
) -> Result<BackupRestoreReport, SystemBackupError> {
    let roots = SystemBackupRoots::resolve_current()?;
    restore_system_backup_to_roots(&roots, archive_path, selection, create_pre_restore_snapshot)
}

/// Restore selected sections from `archive_path` into `roots`.
pub fn restore_system_backup_to_roots(
    roots: &SystemBackupRoots,
    archive_path: &Path,
    selection: BackupRestoreSelection,
    create_pre_restore_snapshot: bool,
) -> Result<BackupRestoreReport, SystemBackupError> {
    let (entries, manifest) = load_and_verify_archive(archive_path)?;

    // Parse the archive's config upfront so a malformed TOML fails closed
    // before touching a single file on disk.
    let archive_config = if let Some(cfg_bytes) = entries.get(CONFIG_ENTRY_NAME) {
        let cfg_text = std::str::from_utf8(cfg_bytes)
            .map_err(|_| SystemBackupError::HashMismatch(CONFIG_ENTRY_NAME.to_owned()))?;
        Some(Config::parse_from_str(
            Path::new(CONFIG_ENTRY_NAME),
            cfg_text,
        )?)
    } else {
        None
    };

    let pre_restore_snapshot = if create_pre_restore_snapshot && roots.config_path.is_file() {
        Some(create_auto_rollback_snapshot_in_roots(
            roots,
            AutoSnapshotReason::PreRestore,
        )?)
    } else {
        None
    };

    let mut restored_files = 0usize;

    if let Some(incoming) = archive_config
        && (selection.include_config_and_profiles || selection.include_smart_actions)
    {
        let existing = if roots.config_path.is_file() {
            Config::load_from_path(&roots.config_path)?
        } else {
            Config::default()
        };

        let mut merged = if selection.include_config_and_profiles {
            let mut base = incoming.clone();
            if !selection.include_flow_identity {
                base.flow = strip_flow_private_identity(&base.flow, &existing.flow);
            }
            if !selection.include_smart_actions {
                base.smart_actions = existing.smart_actions;
            }
            base
        } else {
            let mut base = existing;
            if selection.include_smart_actions {
                base.smart_actions = incoming.smart_actions;
            }
            base
        };
        merged.schema_version = crate::config::SCHEMA_VERSION;
        if let Some(parent) = roots.config_path.parent() {
            fs::create_dir_all(parent)?;
        }
        merged.save_to_path(&roots.config_path)?;
        restored_files += 1;
    }

    if selection.include_hardware_telemetry
        && let Some(telemetry_bytes) = entries.get(TELEMETRY_ENTRY_NAME)
    {
        let dest = roots.data_dir.join("hardware_telemetry.json");
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        write_bytes_atomic(&dest, telemetry_bytes)?;
        restored_files += 1;
    }

    if selection.include_custom_assets {
        for (rel_path, bytes) in &entries {
            if let Some(sub) = rel_path.strip_prefix(CUSTOM_HARDWARE_PREFIX) {
                let dest = join_validated_subpath(
                    &roots.data_dir.join(paths::CUSTOM_HARDWARE_DIR_NAME),
                    sub,
                )?;
                write_parent_and_atomic(&dest, bytes)?;
                restored_files += 1;
            } else if let Some(sub) = rel_path.strip_prefix(CUSTOM_ICONS_PREFIX) {
                let dest = join_validated_subpath(
                    &roots.data_dir.join(paths::CUSTOM_ICONS_DIR_NAME),
                    sub,
                )?;
                write_parent_and_atomic(&dest, bytes)?;
                restored_files += 1;
            } else if let Some(sub) = rel_path.strip_prefix(LOCALES_PREFIX)
                && let Some(locales_dir) = &roots.locales_dir
            {
                let dest = join_validated_subpath(locales_dir, sub)?;
                write_parent_and_atomic(&dest, bytes)?;
                restored_files += 1;
            }
        }
    }

    Ok(BackupRestoreReport {
        manifest,
        restored_files,
        pre_restore_snapshot,
    })
}

fn strip_flow_private_identity(incoming: &FlowConfig, existing: &FlowConfig) -> FlowConfig {
    // Retain the target machine's own mTLS certificate/key (or clean disabled
    // identity when unconfigured) so restoring onto a second computer never
    // clones another machine's private key onto the LAN.
    let _ = incoming;
    existing.clone()
}

fn load_and_verify_archive(
    archive_path: &Path,
) -> Result<(BTreeMap<String, Vec<u8>>, SystemBackupManifest), SystemBackupError> {
    let entries = read_zip_file(
        archive_path,
        DEFAULT_MAX_UNCOMPRESSED_BYTES,
        DEFAULT_MAX_ARCHIVE_ENTRIES,
    )?;
    let manifest_bytes = entries
        .get(MANIFEST_ENTRY_NAME)
        .ok_or_else(|| SystemBackupError::MissingEntry(MANIFEST_ENTRY_NAME.to_owned()))?;
    let manifest: SystemBackupManifest = serde_json::from_slice(manifest_bytes)?;
    if manifest.format_version == 0 || manifest.format_version > SYSTEM_BACKUP_FORMAT_VERSION {
        return Err(SystemBackupError::UnsupportedFormatVersion(
            manifest.format_version,
        ));
    }
    for item in &manifest.files {
        let clean = validate_relative_entry_path(&item.path)?;
        let bytes = entries
            .get(&clean)
            .ok_or_else(|| SystemBackupError::MissingEntry(clean.clone()))?;
        if bytes.len() as u64 != item.size_bytes || sha256_hex(bytes) != item.sha256 {
            return Err(SystemBackupError::HashMismatch(clean));
        }
    }
    Ok((entries, manifest))
}

fn collect_directory_files(
    root: &Path,
    prefix: &str,
    out: &mut Vec<(String, Vec<u8>)>,
) -> io::Result<()> {
    if !root.is_dir() {
        return Ok(());
    }
    collect_directory_files_rec(root, root, prefix, out)
}

fn collect_directory_files_rec(
    base: &Path,
    current: &Path,
    prefix: &str,
    out: &mut Vec<(String, Vec<u8>)>,
) -> io::Result<()> {
    for entry in fs::read_dir(current)? {
        let entry = entry?;
        let ft = entry.file_type()?;
        if ft.is_symlink() {
            continue;
        }
        let path = entry.path();
        if ft.is_dir() {
            collect_directory_files_rec(base, &path, prefix, out)?;
        } else if ft.is_file()
            && let Ok(rel) = path.strip_prefix(base)
        {
            let rel_str = rel.to_string_lossy().replace('\\', "/");
            out.push((format!("{prefix}{rel_str}"), fs::read(&path)?));
        }
    }
    Ok(())
}

fn collect_toml_files_only(
    dir: &Path,
    prefix: &str,
    out: &mut Vec<(String, Vec<u8>)>,
) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let ft = entry.file_type()?;
        if !ft.is_file() || ft.is_symlink() {
            continue;
        }
        let path = entry.path();
        if path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("toml"))
            && let Some(name) = path.file_name().and_then(|n| n.to_str())
        {
            out.push((format!("{prefix}{name}"), fs::read(&path)?));
        }
    }
    Ok(())
}

fn join_validated_subpath(base: &Path, relative: &str) -> Result<PathBuf, SystemBackupError> {
    let clean = validate_relative_entry_path(relative)?;
    let mut out = base.to_path_buf();
    for part in clean.split('/') {
        out.push(part);
    }
    Ok(out)
}

fn write_parent_and_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    write_bytes_atomic(path, bytes)
}

fn write_bytes_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = AtomicWriteFile::options().open(path)?;
    io::Write::write_all(&mut file, bytes)?;
    file.commit()
}

fn unix_now_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::binding::{Action, Binding, ButtonId};
    use crate::smart_actions::{SmartAction, SmartActionCategory, SmartActionRepeatMode};

    #[test]
    fn full_backup_roundtrips_config_assets_telemetry_and_rotates_auto_snapshots() {
        let src_dir = tempfile::tempdir().expect("src tempdir");
        let dst_dir = tempfile::tempdir().expect("dst tempdir");

        let src_roots = SystemBackupRoots {
            config_path: src_dir.path().join("config.toml"),
            data_dir: src_dir.path().join("data"),
            locales_dir: Some(src_dir.path().join("locales")),
            backups_dir: src_dir.path().join("backups"),
            is_portable: true,
        };
        fs::create_dir_all(src_roots.data_dir.join("custom_icons")).expect("mkdir icons");
        fs::create_dir_all(src_roots.data_dir.join("custom_hardware/mx_master_3s"))
            .expect("mkdir hw");
        fs::create_dir_all(src_roots.locales_dir.as_ref().unwrap()).expect("mkdir locales");

        let mut cfg = Config::default();
        cfg.devices
            .entry("serial:2340LZ53K178".to_owned())
            .or_default()
            .bindings
            .insert(ButtonId::MiddleClick, Binding::Single(Action::NewTab));
        cfg.smart_actions.insert(
            "focus-mode".to_owned(),
            SmartAction {
                id: "focus-mode".to_owned(),
                name: "Focus mode".to_owned(),
                description: None,
                icon: Some("star.svg".to_owned()),
                enabled: true,
                category: SmartActionCategory::Productivity,
                triggers: Vec::new(),
                repeat_mode: SmartActionRepeatMode::Once,
                steps: Vec::new(),
            },
        );
        cfg.save_to_path(&src_roots.config_path)
            .expect("save config");

        fs::write(src_roots.data_dir.join("custom_icons/star.svg"), b"<svg/>").expect("write icon");
        fs::write(
            src_roots
                .data_dir
                .join("custom_hardware/mx_master_3s/layout.toml"),
            b"version = 1\n",
        )
        .expect("write layout");
        fs::write(
            src_roots.data_dir.join("hardware_telemetry.json"),
            br#"{"total_clicks":42}"#,
        )
        .expect("write telemetry");

        let archive_path = src_dir.path().join("export.fluentlogi-backup.zip");
        let manifest = create_system_backup_from_roots(&src_roots, &archive_path, None)
            .expect("create backup");
        assert_eq!(manifest.distribution_mode, "portable");
        assert_eq!(manifest.device_count, 1);
        assert_eq!(manifest.smart_action_count, 1);

        // Verify rotation cap of 5 automatic snapshots.
        for _ in 0..7 {
            create_auto_rollback_snapshot_in_roots(&src_roots, AutoSnapshotReason::PreRestore)
                .expect("auto snapshot");
        }
        let auto_list = list_auto_rollback_snapshots_in_dir(&src_roots.backups_dir);
        assert_eq!(auto_list.len(), MAX_AUTO_ROLLBACK_SNAPSHOTS);

        // Restore into clean destination roots.
        let dst_roots = SystemBackupRoots {
            config_path: dst_dir.path().join("config.toml"),
            data_dir: dst_dir.path().join("data"),
            locales_dir: Some(dst_dir.path().join("locales")),
            backups_dir: dst_dir.path().join("backups"),
            is_portable: false,
        };
        let report = restore_system_backup_to_roots(
            &dst_roots,
            &archive_path,
            BackupRestoreSelection::default(),
            true,
        )
        .expect("restore backup");
        assert!(report.restored_files >= 4);

        let restored_cfg = Config::load_from_path(&dst_roots.config_path).expect("load restored");
        assert!(restored_cfg.smart_actions.contains_key("focus-mode"));
        assert!(dst_roots.data_dir.join("custom_icons/star.svg").is_file());
        assert!(
            dst_roots
                .data_dir
                .join("custom_hardware/mx_master_3s/layout.toml")
                .is_file()
        );
        assert_eq!(
            fs::read_to_string(dst_roots.data_dir.join("hardware_telemetry.json")).unwrap(),
            r#"{"total_clicks":42}"#
        );
    }
}
