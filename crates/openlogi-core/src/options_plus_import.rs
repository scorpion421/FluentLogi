//! Read-only local `Logi Options+` profile and Smart Actions importer.
//!
//! Forensically parses `%LOCALAPPDATA%\LogiOptionsPlus\settings.db` (plus its
//! active `settings.db-wal` write-ahead log) and `macros.db` (plus
//! `macros.db-wal`) using a 100% safe pure-Rust SQLite3 B-tree + WAL v2 page
//! reader (`unsafe_code = "deny"`).
//!
//! Zero files are ever created, locked, or modified inside the `Logi Options+`
//! directory: filesystem loaders read shared byte snapshots into memory first.

use std::collections::{BTreeMap, BTreeSet};
#[cfg(feature = "fs")]
use std::fs;
#[cfg(feature = "fs")]
use std::io;
#[cfg(feature = "fs")]
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::binding::{
    Action, ActionRingEntry, ActionRingLayout, ActionRingSlot, Binding, ButtonId, Cid,
    GestureDirection, RingAction, WorkflowStep,
};
use crate::config::{
    Config, DisableKey, SMARTSHIFT_AUTO_DISENGAGE_DEFAULT, SMARTSHIFT_MIN_AUTO_DISENGAGE,
    SmartShift, SmoothWheelPolicy, WheelMode,
};
use crate::hid::{
    CrownTactileMode, Dpi, SmartShiftAutoDisengage, SmartShiftThreshold, TouchpadConfig,
};
use crate::smart_actions::{
    SmartAction, normalize_imported_app_selector, parse_options_plus_card_steps,
    parse_options_plus_keystroke, parse_options_plus_macro_info,
};

/// Errors returned while reading or mapping a `Logi Options+` database.
#[derive(Debug, Error)]
pub enum OptionsPlusImportError {
    /// Filesystem read error while copying database bytes.
    #[cfg(feature = "fs")]
    #[error("could not read Logi Options+ file: {0}")]
    Io(#[from] io::Error),
    /// No `Logi Options+` installation directory or `settings.db` could be found.
    #[error("Logi Options+ settings.db was not found at the default location")]
    NotFound,
    /// Database header, B-tree page, or overflow chain is not a valid SQLite3 file.
    #[error("invalid SQLite3 database structure: {0}")]
    InvalidSqlite(&'static str),
    /// The `data` table inside `settings.db` contained no UTF-8 JSON document.
    #[error("Logi Options+ settings.db contains no JSON payload in table 'data'")]
    MissingSettingsJson,
    /// JSON payload inside `settings.db` or `macros.db` could not be parsed.
    #[error("could not parse Logi Options+ JSON payload: {0}")]
    Json(#[from] serde_json::Error),
}

/// Summary of one Logitech device discovered in `Logi Options+` `settings.db`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportedDeviceSummary {
    /// `Logi Options+` slot prefix (e.g. `"mx-master-3s-2b034"`).
    pub slot_prefix: String,
    /// Human-readable model or device type label.
    pub display_name: String,
    /// Target `Config.devices` key resolved in `FluentLogi` (e.g. `"serial:2340lz53k178"`).
    pub target_config_key: String,
    /// Whether `target_config_key` already existed in the user's `FluentLogi` `Config`.
    pub matched_existing_device: bool,
    /// Count of global and per-app button/key bindings mapped for this device.
    pub mapped_bindings: usize,
    /// Count of device-level hardware settings mapped (DPI, SmartShift, Scroll, Backlight, Disabled keys, Crown, Touchpad).
    pub mapped_settings: usize,
}

/// Dry-run preview and execution summary produced by the `Logi Options+` importer.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OptionsPlusImportReport {
    /// `schema_version` reported inside `Logi Options+` `settings.db` (e.g. `26`).
    pub source_schema_version: u32,
    /// Per-device mapping breakdown.
    pub devices: Vec<ImportedDeviceSummary>,
    /// Total global and per-application button/key/gesture bindings mapped.
    pub total_bindings: usize,
    /// Total per-application profiles discovered and mapped.
    pub total_app_profiles: usize,
    /// Total Actions Ring slots and sub-rings mapped from `radial-menu-virtual-device-10000000`.
    pub total_action_ring_slots: usize,
    /// Total reusable Smart Actions mapped from `settings.db` and `macros.db`.
    pub total_smart_actions: usize,
    /// Total device hardware settings mapped (DPI, SmartShift, Scroll, Disabled keys, Crown, Touchpad).
    pub total_device_settings: usize,
    /// Human-readable notes for unmapped or skipped vendor-proprietary cards.
    pub skipped_notes: Vec<String>,
}

/// Parsed intermediate representation ready for dry-run inspection or commit into [`Config`].
#[derive(Clone, Debug)]
pub struct OptionsPlusImportPlan {
    /// Dry-run statistics and per-device summary.
    pub report: OptionsPlusImportReport,
    staged_config: Config,
    touched_devices: BTreeSet<String>,
    has_ring: bool,
}

impl OptionsPlusImportPlan {
    /// Apply this import plan onto `target`, returning the number of imported items.
    ///
    /// When `overwrite` is `false` (`Merge`), existing bindings, per-app overrides,
    /// device settings, Actions Ring slots, and Smart Actions in `target` are preserved.
    #[expect(
        clippy::too_many_lines,
        reason = "merges or overwrites Smart Actions, app aliases, device settings, bindings, Crown/Touchpad, and Actions Ring slots in one pass"
    )]
    pub fn apply_to_config(&self, target: &mut Config, overwrite: bool) -> usize {
        let mut applied = 0usize;

        for (id, action) in &self.staged_config.smart_actions {
            if overwrite || !target.smart_actions.contains_key(id) {
                target.smart_actions.insert(id.clone(), action.clone());
                applied += 1;
            }
        }

        if self.has_ring {
            for slot in ActionRingSlot::ALL {
                if let Some(entry) = self.staged_config.action_ring.default.slots.get(&slot)
                    && (overwrite || !target.action_ring.default.slots.contains_key(&slot))
                {
                    target.action_ring.default.slots.insert(slot, entry.clone());
                    applied += 1;
                }
            }
            for (sub_id, layout) in &self.staged_config.action_ring.sub_rings {
                if overwrite || !target.action_ring.sub_rings.contains_key(sub_id) {
                    target
                        .action_ring
                        .sub_rings
                        .insert(sub_id.clone(), layout.clone());
                    applied += 1;
                }
            }
            for (app_key, ring) in &self.staged_config.action_ring.per_app {
                if overwrite || !target.action_ring.per_app.contains_key(app_key) {
                    target
                        .action_ring
                        .per_app
                        .insert(app_key.clone(), ring.clone());
                    applied += 1;
                }
            }
            target.action_ring.sanitize_sub_ring_graph();
        }

        for dev_key in &self.touched_devices {
            let Some(src_dev) = self.staged_config.devices.get(dev_key) else {
                continue;
            };
            let dst_dev = target.devices.entry(dev_key.clone()).or_default();

            for (btn, binding) in &src_dev.bindings {
                if overwrite || !dst_dev.bindings.contains_key(btn) {
                    dst_dev.bindings.insert(*btn, binding.clone());
                    applied += 1;
                }
            }
            for (app_key, app_map) in &src_dev.per_app_bindings {
                let dst_map = dst_dev.per_app_bindings.entry(app_key.clone()).or_default();
                for (btn, binding) in app_map {
                    if overwrite || !dst_map.contains_key(btn) {
                        dst_map.insert(*btn, binding.clone());
                        applied += 1;
                    }
                }
            }
            for (dir, act) in &src_dev.fn_freehand_gestures {
                if overwrite || !dst_dev.fn_freehand_gestures.contains_key(dir) {
                    dst_dev.fn_freehand_gestures.insert(*dir, act.clone());
                    applied += 1;
                }
            }
            for (app_key, app_map) in &src_dev.per_app_fn_freehand_gestures {
                let dst_map = dst_dev
                    .per_app_fn_freehand_gestures
                    .entry(app_key.clone())
                    .or_default();
                for (dir, act) in app_map {
                    if overwrite || !dst_map.contains_key(dir) {
                        dst_map.insert(*dir, act.clone());
                        applied += 1;
                    }
                }
            }
            for (app_key, &dpi) in &src_dev.per_app_dpi {
                if overwrite || !dst_dev.per_app_dpi.contains_key(app_key) {
                    dst_dev.per_app_dpi.insert(app_key.clone(), dpi);
                    applied += 1;
                }
            }
            for (app_key, &ss) in &src_dev.per_app_smartshift {
                if overwrite || !dst_dev.per_app_smartshift.contains_key(app_key) {
                    dst_dev.per_app_smartshift.insert(app_key.clone(), ss);
                    applied += 1;
                }
            }
            for (app_key, &inv) in &src_dev.per_app_invert_scroll {
                if overwrite || !dst_dev.per_app_invert_scroll.contains_key(app_key) {
                    dst_dev.per_app_invert_scroll.insert(app_key.clone(), inv);
                    applied += 1;
                }
            }
            for (app_key, &sens) in &src_dev.per_app_thumbwheel_sensitivity {
                if overwrite
                    || !dst_dev
                        .per_app_thumbwheel_sensitivity
                        .contains_key(app_key)
                {
                    dst_dev
                        .per_app_thumbwheel_sensitivity
                        .insert(app_key.clone(), sens);
                    applied += 1;
                }
            }
            for (app_key, &inv) in &src_dev.per_app_invert_thumbwheel {
                if overwrite || !dst_dev.per_app_invert_thumbwheel.contains_key(app_key) {
                    dst_dev
                        .per_app_invert_thumbwheel
                        .insert(app_key.clone(), inv);
                    applied += 1;
                }
            }
            if let Some(dpi) = src_dev.dpi
                && (overwrite || dst_dev.dpi.is_none())
            {
                dst_dev.dpi = Some(dpi);
                applied += 1;
            }
            if let Some(ss) = src_dev.smartshift
                && (overwrite || dst_dev.smartshift.is_none())
            {
                dst_dev.smartshift = Some(ss);
                applied += 1;
            }
            if let Some(policy) = &src_dev.smooth_wheel_policy
                && (overwrite || dst_dev.smooth_wheel_policy.is_none())
            {
                dst_dev.smooth_wheel_policy = Some(policy.clone());
                applied += 1;
            }
            if src_dev.invert_scroll && (overwrite || !dst_dev.invert_scroll) {
                dst_dev.invert_scroll = true;
                applied += 1;
            }
            if src_dev.invert_thumbwheel && (overwrite || !dst_dev.invert_thumbwheel) {
                dst_dev.invert_thumbwheel = true;
                applied += 1;
            }
            if !src_dev.smooth_thumbwheel && overwrite {
                dst_dev.smooth_thumbwheel = false;
                applied += 1;
            }
            if let Some(disabled) = &src_dev.disabled_keys
                && (overwrite || dst_dev.disabled_keys.is_none())
            {
                dst_dev.disabled_keys = Some(disabled.clone());
                applied += 1;
            }
            if let Some(crown) = &src_dev.crown
                && (overwrite || dst_dev.crown.is_none())
            {
                dst_dev.crown = Some(crown.clone());
                applied += 1;
            }
            if let Some(tp) = &src_dev.touchpad
                && (overwrite || dst_dev.touchpad.is_none())
            {
                dst_dev.touchpad = Some(tp.clone());
                applied += 1;
            }
        }

        applied
    }
}

/// Locate the default local `Logi Options+` data directory on Windows or macOS.
#[cfg(feature = "fs")]
#[must_use]
pub fn default_options_plus_dir() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            let candidate = PathBuf::from(local).join("LogiOptionsPlus");
            if candidate.join("settings.db").is_file() {
                return Some(candidate);
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(home) = crate::paths::home_dir() {
            let candidate = home
                .join("Library")
                .join("Application Support")
                .join("LogiOptionsPlus");
            if candidate.join("settings.db").is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// Read `settings.db` (+ optional `settings.db-wal`, `macros.db`, `macros.db-wal`)
/// strictly read-only into memory and build an [`OptionsPlusImportPlan`].
///
/// `source_path` may point either to `settings.db` directly or to the directory
/// containing `settings.db`.
#[cfg(feature = "fs")]
pub fn scan_options_plus_from_path(
    source_path: Option<&Path>,
    existing_config: &Config,
) -> Result<OptionsPlusImportPlan, OptionsPlusImportError> {
    let settings_db_path = match source_path {
        Some(p) if p.is_dir() => p.join("settings.db"),
        Some(p) => p.to_path_buf(),
        None => default_options_plus_dir()
            .map(|dir| dir.join("settings.db"))
            .ok_or(OptionsPlusImportError::NotFound)?,
    };
    if !settings_db_path.is_file() {
        return Err(OptionsPlusImportError::NotFound);
    }
    let dir = settings_db_path.parent();

    // Read-only shared byte snapshots; zero files created or locked in the source folder.
    let settings_db = fs::read(&settings_db_path)?;
    let settings_wal = read_companion_wal(&settings_db_path);

    let (macros_db, macros_wal) = if let Some(parent) = dir {
        let m_path = parent.join("macros.db");
        if m_path.is_file() {
            (fs::read(&m_path).ok(), read_companion_wal(&m_path))
        } else {
            (None, None)
        }
    } else {
        (None, None)
    };

    scan_options_plus_bytes(
        &settings_db,
        settings_wal.as_deref(),
        macros_db.as_deref(),
        macros_wal.as_deref(),
        existing_config,
    )
}

#[cfg(feature = "fs")]
fn read_companion_wal(db_path: &Path) -> Option<Vec<u8>> {
    let mut wal_os = db_path.as_os_str().to_os_string();
    wal_os.push("-wal");
    let wal_path = PathBuf::from(wal_os);
    if wal_path.is_file() {
        fs::read(wal_path).ok()
    } else {
        None
    }
}

/// Parse in-memory `settings.db` (+ optional `-wal`) and `macros.db` (+ optional `-wal`)
/// byte slices and produce an [`OptionsPlusImportPlan`].
pub fn scan_options_plus_bytes(
    settings_db: &[u8],
    settings_wal: Option<&[u8]>,
    macros_db: Option<&[u8]>,
    macros_wal: Option<&[u8]>,
    existing_config: &Config,
) -> Result<OptionsPlusImportPlan, OptionsPlusImportError> {
    let settings_json_bytes = sqlite_ro::extract_latest_data_file_blob(settings_db, settings_wal)?
        .ok_or(OptionsPlusImportError::MissingSettingsJson)?;
    let settings_doc: serde_json::Value = serde_json::from_slice(&settings_json_bytes)?;

    let macros_doc: Option<serde_json::Value> = macros_db
        .and_then(|db| {
            sqlite_ro::extract_latest_data_file_blob(db, macros_wal)
                .ok()
                .flatten()
        })
        .and_then(|blob| serde_json::from_slice(&blob).ok());

    Ok(build_import_plan(
        &settings_doc,
        macros_doc.as_ref(),
        existing_config,
    ))
}

// -- Forensic JSON Mapper --

struct SlotDeviceTarget {
    config_key: String,
    display_name: String,
    matched_existing: bool,
}

#[expect(
    clippy::too_many_lines,
    reason = "orchestrates device resolution, application table mapping, profile assignments, Actions Ring, and Smart Actions in one deterministic pass"
)]
fn build_import_plan(
    doc: &serde_json::Value,
    macros_doc: Option<&serde_json::Value>,
    existing: &Config,
) -> OptionsPlusImportPlan {
    let source_schema_version = u32::try_from(
        doc.get("schema_version")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0),
    )
    .unwrap_or(0);

    let slot_devices = resolve_slot_devices(doc, existing);
    let app_map = resolve_applications_map(doc);

    let mut staged = Config::default();
    let mut touched_devices = BTreeSet::new();
    let mut per_device_binding_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut per_device_setting_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut skipped_notes = Vec::new();
    let mut total_app_profiles = 0usize;
    let mut total_action_ring_slots = 0usize;
    let mut has_ring = false;

    // 1. Walk `profile_keys` -> `profile-<uuid>`.
    let profile_keys: Vec<String> = doc
        .get("profile_keys")
        .and_then(serde_json::Value::as_array)
        .map_or_else(
            || {
                doc.as_object()
                    .into_iter()
                    .flatten()
                    .filter(|(k, _)| k.starts_with("profile-"))
                    .map(|(k, _)| k.clone())
                    .collect()
            },
            |arr| {
                arr.iter()
                    .filter_map(serde_json::Value::as_str)
                    .map(str::to_owned)
                    .collect()
            },
        );

    for pk in &profile_keys {
        let Some(profile) = doc.get(pk) else {
            continue;
        };
        let prof_name = profile
            .get("name")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        let prof_id = profile
            .get("id")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        let app_id = profile
            .get("applicationId")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");

        let is_default_profile =
            prof_name == "PROFILE_NAME_DEFAULT" || (!prof_id.is_empty() && prof_id == app_id);
        let app_selector: Option<String> = if is_default_profile {
            None
        } else {
            let resolved = app_map
                .get(app_id)
                .cloned()
                .unwrap_or_else(|| normalize_imported_app_selector(app_id));
            total_app_profiles += 1;
            Some(resolved)
        };

        let Some(assignments) = profile
            .get("assignments")
            .and_then(serde_json::Value::as_array)
        else {
            continue;
        };

        for assignment in assignments {
            let slot_id = assignment
                .get("slotId")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            let card_id = assignment
                .get("cardId")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            let card = assignment.get("card").unwrap_or(&serde_json::Value::Null);

            // Virtual device `10000000`: Actions Ring (`c408..=c415`).
            if let Some(ring_suffix) = slot_id.strip_prefix("radial-menu-virtual-device-10000000_c")
            {
                if let Ok(cid_num) = ring_suffix.parse::<u16>()
                    && let Some(ring_slot) = map_options_plus_ring_cid(cid_num)
                    && let Some(entry) = map_ring_assignment(
                        card_id,
                        card,
                        &mut staged.action_ring.sub_rings,
                        ring_slot,
                    )
                {
                    let layout = match &app_selector {
                        None => &mut staged.action_ring.default,
                        Some(app_sel) => staged
                            .action_ring
                            .per_app
                            .entry(app_sel.clone())
                            .or_default(),
                    };
                    layout.slots.insert(ring_slot, entry);
                    total_action_ring_slots += 1;
                    has_ring = true;
                }
                continue;
            }

            // Virtual device `10000001`: buttonless Smart Actions trigger slot.
            if slot_id.starts_with("software-events-virtual-device-10000001") {
                continue;
            }

            // Match physical `<slotPrefix>_<rest>`.
            let Some((slot_prefix, suffix)) = match_slot_prefix(slot_id, &slot_devices) else {
                continue;
            };
            let target_info = &slot_devices[slot_prefix];
            let dev_key = &target_info.config_key;
            touched_devices.insert(dev_key.clone());
            let dev_cfg = staged.devices.entry(dev_key.clone()).or_default();

            if let Some(cid_str) = suffix.strip_prefix("c")
                && let Ok(cid) = cid_str.parse::<u16>()
            {
                let button = button_id_for_options_plus_cid(cid);
                if let Some(binding) = map_card_to_binding(card_id, card) {
                    match &app_selector {
                        None => {
                            dev_cfg.bindings.insert(button, binding);
                        }
                        Some(app_sel) => {
                            dev_cfg
                                .per_app_bindings
                                .entry(app_sel.clone())
                                .or_default()
                                .insert(button, binding);
                        }
                    }
                    *per_device_binding_counts
                        .entry(slot_prefix.to_owned())
                        .or_default() += 1;
                } else if !card_id.is_empty() {
                    skipped_notes
                        .push(format!("Skipped unsupported card '{card_id}' on {slot_id}"));
                }
                continue;
            }

            // Device settings cards (`mouse_scroll_wheel_settings`, `mouse_settings`, etc.).
            if apply_device_setting_slot(suffix, card_id, card, app_selector.as_deref(), dev_cfg) {
                *per_device_setting_counts
                    .entry(slot_prefix.to_owned())
                    .or_default() += 1;
            } else if suffix == "thumb_wheel_adapter"
                && apply_thumbwheel_adapter(card_id, card, app_selector.as_deref(), dev_cfg)
            {
                *per_device_binding_counts
                    .entry(slot_prefix.to_owned())
                    .or_default() += 1;
            }
        }
    }

    // 2. Extract reusable Smart Actions from `settings.db` and `macros.db`.
    for source_doc in [Some(doc), macros_doc].into_iter().flatten() {
        extract_macros_from_doc(source_doc, &mut staged.smart_actions);
    }

    let mut device_summaries = Vec::new();
    let mut total_bindings = 0usize;
    let mut total_device_settings = 0usize;
    for (prefix, info) in &slot_devices {
        let b_cnt = per_device_binding_counts.get(prefix).copied().unwrap_or(0);
        let s_cnt = per_device_setting_counts.get(prefix).copied().unwrap_or(0);
        if b_cnt == 0 && s_cnt == 0 && !info.matched_existing {
            continue;
        }
        total_bindings += b_cnt;
        total_device_settings += s_cnt;
        device_summaries.push(ImportedDeviceSummary {
            slot_prefix: prefix.clone(),
            display_name: info.display_name.clone(),
            target_config_key: info.config_key.clone(),
            matched_existing_device: info.matched_existing,
            mapped_bindings: b_cnt,
            mapped_settings: s_cnt,
        });
    }

    skipped_notes.sort();
    skipped_notes.dedup();

    let report = OptionsPlusImportReport {
        source_schema_version,
        devices: device_summaries,
        total_bindings,
        total_app_profiles,
        total_action_ring_slots,
        total_smart_actions: staged.smart_actions.len(),
        total_device_settings,
        skipped_notes,
    };

    OptionsPlusImportPlan {
        report,
        staged_config: staged,
        touched_devices,
        has_ring,
    }
}

fn extract_macros_from_doc(doc: &serde_json::Value, out: &mut BTreeMap<String, SmartAction>) {
    for key in ["macros", "user_macros", "macro_infos", "custom_macros"] {
        let Some(node) = doc.get(key) else {
            continue;
        };
        let list = if let Some(arr) = node.as_array() {
            Some(arr)
        } else {
            node.get("macro_infos")
                .and_then(serde_json::Value::as_array)
        };
        if let Some(arr) = list {
            for (idx, item) in arr.iter().enumerate() {
                let origin = item
                    .get("originType")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("");
                if origin.eq_ignore_ascii_case("PREDEFINED") {
                    continue;
                }
                if let Some(parsed) = parse_options_plus_macro_info(item, idx, true) {
                    out.insert(parsed.id.clone(), parsed);
                }
            }
        }
    }
}

fn resolve_slot_devices(
    doc: &serde_json::Value,
    existing: &Config,
) -> BTreeMap<String, SlotDeviceTarget> {
    let mut map = BTreeMap::new();

    if let Some(arr) = doc
        .get("ever_connected_devices")
        .and_then(|e| e.get("devices"))
        .and_then(serde_json::Value::as_array)
    {
        for entry in arr {
            let dev_type = entry
                .get("deviceType")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            if dev_type.eq_ignore_ascii_case("RECEIVER") {
                continue;
            }
            let Some(prefix) = entry.get("slotPrefix").and_then(serde_json::Value::as_str) else {
                continue;
            };
            if map.contains_key(prefix) {
                continue;
            }
            let serial = entry
                .get("serialNumber")
                .and_then(serde_json::Value::as_str)
                .filter(|s| !s.trim().is_empty());
            let model = entry
                .get("deviceModel")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");

            let (config_key, matched_existing, display_name) =
                match_existing_fluentlogi_device(existing, prefix, serial, model);
            map.insert(
                prefix.to_owned(),
                SlotDeviceTarget {
                    config_key,
                    display_name,
                    matched_existing,
                },
            );
        }
    }

    if let Some(prefixes) = doc
        .get("slot_prefixes_ever_seen")
        .and_then(serde_json::Value::as_array)
    {
        for p in prefixes.iter().filter_map(serde_json::Value::as_str) {
            if p.contains("virtual-device") || map.contains_key(p) {
                continue;
            }
            let model_hint = p.rsplit('-').next().unwrap_or("");
            let (config_key, matched_existing, display_name) =
                match_existing_fluentlogi_device(existing, p, None, model_hint);
            map.insert(
                p.to_owned(),
                SlotDeviceTarget {
                    config_key,
                    display_name,
                    matched_existing,
                },
            );
        }
    }

    map
}

fn match_existing_fluentlogi_device(
    existing: &Config,
    slot_prefix: &str,
    serial: Option<&str>,
    model_id: &str,
) -> (String, bool, String) {
    // 1. Exact serial key match (`serial:<lowercase_sn>`).
    if let Some(sn) = serial {
        let lower_key = format!("serial:{}", sn.to_ascii_lowercase());
        let exact_key = format!("serial:{sn}");
        for candidate in [&lower_key, &exact_key] {
            if let Some(dev) = existing.devices.get(candidate) {
                let name = dev
                    .custom_name
                    .clone()
                    .or_else(|| dev.identity.as_ref().map(|i| i.display_name.clone()))
                    .unwrap_or_else(|| prettify_slot_prefix(slot_prefix));
                return (candidate.clone(), true, name);
            }
        }
    }

    // 2. Model PID suffix match against `DeviceIdentity::model_info` (`2b034` -> PID `0xb034`).
    let pid_hex = model_id
        .trim()
        .get(model_id.len().saturating_sub(4)..)
        .and_then(|tail| u16::from_str_radix(tail, 16).ok());
    if let Some(pid) = pid_hex {
        for (key, dev) in &existing.devices {
            if let Some(id) = &dev.identity
                && let Some(mi) = &id.model_info
                && mi.model_ids.contains(&pid)
            {
                let name = dev
                    .custom_name
                    .clone()
                    .unwrap_or_else(|| id.display_name.clone());
                return (key.clone(), true, name);
            }
        }
    }

    // 3. Prepare clean serial or model entry for offline/unpaired hardware.
    let fallback_key = match serial {
        Some(sn) => format!("serial:{}", sn.to_ascii_lowercase()),
        None => format!("imported:{slot_prefix}"),
    };
    (fallback_key, false, prettify_slot_prefix(slot_prefix))
}

fn prettify_slot_prefix(slot_prefix: &str) -> String {
    let parts: Vec<&str> = slot_prefix.split('-').collect();
    let slice = if parts.len() > 1
        && parts
            .last()
            .is_some_and(|last| last.chars().all(|c| c.is_ascii_hexdigit()))
    {
        &parts[..parts.len() - 1]
    } else {
        &parts[..]
    };
    slice
        .iter()
        .map(|part| {
            if part.eq_ignore_ascii_case("mx") || part.len() <= 2 {
                part.to_ascii_uppercase()
            } else {
                let mut chars = part.chars();
                match chars.next() {
                    Some(f) => format!("{}{}", f.to_ascii_uppercase(), chars.as_str()),
                    None => String::new(),
                }
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn resolve_applications_map(doc: &serde_json::Value) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    if let Some(arr) = doc
        .get("applications")
        .and_then(|a| a.get("applications"))
        .and_then(serde_json::Value::as_array)
    {
        for app in arr {
            let Some(app_id) = app.get("applicationId").and_then(serde_json::Value::as_str) else {
                continue;
            };
            let path = app
                .get("applicationPath")
                .and_then(serde_json::Value::as_str)
                .unwrap_or(app_id);
            map.insert(app_id.to_owned(), normalize_imported_app_selector(path));
        }
    }
    map
}

fn match_slot_prefix<'a>(
    slot_id: &'a str,
    known: &'a BTreeMap<String, SlotDeviceTarget>,
) -> Option<(&'a str, &'a str)> {
    for prefix in known.keys() {
        if let Some(rest) = slot_id.strip_prefix(prefix.as_str())
            && let Some(suffix) = rest.strip_prefix('_')
        {
            return Some((prefix.as_str(), suffix));
        }
    }
    slot_id.split_once('_')
}

const fn map_options_plus_ring_cid(cid: u16) -> Option<ActionRingSlot> {
    // Logi Options+ radial-menu virtual device uses CIDs 408..=415 clockwise from Top.
    match cid {
        408 => Some(ActionRingSlot::Top),
        409 => Some(ActionRingSlot::TopRight),
        410 => Some(ActionRingSlot::Right),
        411 => Some(ActionRingSlot::BottomRight),
        412 => Some(ActionRingSlot::Bottom),
        413 => Some(ActionRingSlot::BottomLeft),
        414 => Some(ActionRingSlot::Left),
        415 => Some(ActionRingSlot::TopLeft),
        _ => None,
    }
}

fn map_ring_assignment(
    card_id: &str,
    card: &serde_json::Value,
    sub_rings: &mut BTreeMap<String, ActionRingLayout>,
    slot: ActionRingSlot,
) -> Option<ActionRingEntry> {
    let attr = card
        .get("attribute")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    if attr == "FOLDER" || card_id == "card_global_presets_folder" {
        let folder_name = card
            .get("customName")
            .or_else(|| card.get("title"))
            .and_then(serde_json::Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map_or_else(
                || format!("imported-folder-{}", slot.number_badge()),
                str::to_owned,
            );
        let mut sub_layout = ActionRingLayout::empty();
        if let Some(nested) = card
            .get("nestedCards")
            .and_then(serde_json::Value::as_object)
        {
            for (idx, (_, child_card)) in nested.iter().take(8).enumerate() {
                let child_slot = ActionRingSlot::ALL[idx];
                let child_id = child_card
                    .get("id")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("");
                if let Some(act) = map_card_to_single_action(child_id, child_card)
                    && let Ok(ring_act) = RingAction::new(act)
                {
                    sub_layout
                        .slots
                        .insert(child_slot, ActionRingEntry::new(ring_act));
                }
            }
        }
        sub_rings.insert(folder_name.clone(), sub_layout);
        let open_sub = RingAction::new(Action::OpenSubRing(folder_name)).ok()?;
        return Some(ActionRingEntry::new(open_sub));
    }

    let act = map_card_to_single_action(card_id, card)?;
    let ring_act = RingAction::new(act).ok()?;
    Some(ActionRingEntry::new(ring_act))
}

const fn button_id_for_options_plus_cid(cid: u16) -> ButtonId {
    match cid {
        80 => ButtonId::LeftClick,
        81 => ButtonId::RightClick,
        82 => ButtonId::MiddleClick,
        83 | 84 => ButtonId::Back,
        86 | 87 => ButtonId::Forward,
        195 => ButtonId::GestureButton,
        196 => ButtonId::DpiToggle,
        416 => ButtonId::HapticPanel,
        other => ButtonId::Control(Cid::new(other)),
    }
}

fn map_card_to_binding(card_id: &str, card: &serde_json::Value) -> Option<Binding> {
    let attr = card
        .get("attribute")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    if attr == "ADAPTER_4WAYS"
        && let Some(nested) = card
            .get("nestedCards")
            .and_then(serde_json::Value::as_object)
    {
        let mut map = BTreeMap::new();
        for (dir_key, dir_enum) in [
            ("up", GestureDirection::Up),
            ("down", GestureDirection::Down),
            ("left", GestureDirection::Left),
            ("right", GestureDirection::Right),
            ("click", GestureDirection::Click),
            ("press", GestureDirection::Click),
        ] {
            if let Some(sub) = nested.get(dir_key) {
                let sub_id = sub
                    .get("id")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("");
                if let Some(act) = map_card_to_single_action(sub_id, sub) {
                    map.insert(dir_enum, act);
                }
            }
        }
        if !map.is_empty() {
            return Some(Binding::Gesture(map));
        }
    }
    map_card_to_single_action(card_id, card).map(Binding::Single)
}

fn map_card_to_single_action(card_id: &str, card: &serde_json::Value) -> Option<Action> {
    match card_id {
        "card_global_presets_do_nothing" => return Some(Action::None),
        "card_global_presets_left_click" => return Some(Action::LeftClick),
        "card_global_presets_right_click" => return Some(Action::RightClick),
        "card_global_presets_middle_button" => return Some(Action::MiddleClick),
        "card_global_presets_win_back" | "card_global_presets_osx_back" => {
            return Some(Action::MouseBack);
        }
        "card_global_presets_win_forward" | "card_global_presets_osx_forward" => {
            return Some(Action::MouseForward);
        }
        "card_global_presets_double_click" => return Some(Action::DoubleClick),
        "card_global_presets_mode_shift" => return Some(Action::ToggleSmartShift),
        "card_global_presets_pointer_speed" | "card_global_presets_dpi_switch" => {
            return Some(Action::CycleDpiPresets);
        }
        "card_global_presets_actions_ring" | "card_global_presets_radial_menu" => {
            return Some(Action::ShowActionsRing);
        }
        "card_global_presets_win_copy" | "card_global_presets_osx_copy" => {
            return Some(Action::Copy);
        }
        "card_global_presets_win_paste" | "card_global_presets_osx_paste" => {
            return Some(Action::Paste);
        }
        "card_global_presets_win_cut" | "card_global_presets_osx_cut" => return Some(Action::Cut),
        "card_global_presets_win_undo" | "card_global_presets_osx_undo" => {
            return Some(Action::Undo);
        }
        "card_global_presets_win_redo" | "card_global_presets_osx_redo" => {
            return Some(Action::Redo);
        }
        "card_global_presets_select_all" => return Some(Action::SelectAll),
        "card_global_presets_new_browser_tab" => return Some(Action::NewTab),
        "card_global_presets_close_tab" => return Some(Action::CloseTab),
        "card_global_presets_reopen_closed_tab" => return Some(Action::ReopenTab),
        "card_global_presets_volume_up" => return Some(Action::VolumeUp),
        "card_global_presets_volume_down" => return Some(Action::VolumeDown),
        "card_global_presets_volume_mute" => return Some(Action::MuteVolume),
        "card_global_presets_media_play_pause" => return Some(Action::PlayPause),
        "card_global_presets_media_next_track" => return Some(Action::NextTrack),
        "card_global_presets_media_previous_track" => return Some(Action::PrevTrack),
        "card_global_presets_microphone_mute" => return Some(Action::ToggleMicMute),
        "card_global_presets_calculator" => return Some(Action::OpenCalculator),
        "card_global_presets_win_hide_show_desktop" => return Some(Action::ShowDesktop),
        "card_global_presets_win_task_view" | "card_global_presets_osx_mission_control" => {
            return Some(Action::MissionControl);
        }
        "card_global_presets_osx_app_expose" => return Some(Action::AppExpose),
        "card_global_presets_win_switch_applications" => return Some(Action::SwitchApplications),
        "card_global_presets_search" => return Some(Action::WindowsSearch),
        "card_global_presets_win_dictation" => return Some(Action::VoiceTyping),
        "card_global_presets_win_emojis_menu" => return Some(Action::EmojiPicker),
        "card_global_presets_win_screen_snip" => return Some(Action::CaptureRegion),
        "card_global_presets_screen_capture" => return Some(Action::Screenshot),
        "card_global_presets_lock" => return Some(Action::LockScreen),
        "card_global_presets_brightness_down" => return Some(Action::BrightnessDown),
        "card_global_presets_brightness_up" => return Some(Action::BrightnessUp),
        "card_global_presets_backlight_down" => return Some(Action::BacklightLevelDown),
        "card_global_presets_backlight_up" => return Some(Action::BacklightLevelUp),
        "card_global_presets_zoom_in" => return Some(Action::ZoomIn),
        "card_global_presets_zoom_out" => return Some(Action::ZoomOut),
        "card_global_presets_zoom_reset" => return Some(Action::ZoomReset),
        "card_global_presets_scroll_left" => return Some(Action::HorizontalScrollLeft),
        "card_global_presets_scroll_right" => return Some(Action::HorizontalScrollRight),
        "card_global_presets_win_maximize" => return Some(Action::MaximizeWindow),
        "card_global_presets_win_minimize" => return Some(Action::MinimizeWindow),
        _ => {}
    }

    // Check macro payload (`KEYSTROKE`, `OPEN_FILE_FOLDER`, `OPEN_WEB_PAGE`, `TEXT_BLOCK`, multi-step).
    let macro_obj = card.get("macro")?;
    let kind = macro_obj
        .get("type")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    if kind == "DO_NOTHING" {
        return Some(Action::None);
    }
    if kind == "KEYSTROKE"
        && let Some(ks) = macro_obj.get("keystroke")
        && let Some(combo) = parse_options_plus_keystroke(ks, true)
    {
        return Some(Action::CustomShortcut(combo));
    }
    let steps = parse_options_plus_card_steps(card, true);
    match steps.len() {
        0 => None,
        1 => match steps.into_iter().next()? {
            WorkflowStep::PressKey(combo) => Some(Action::CustomShortcut(combo)),
            WorkflowStep::TypeText(text) => Some(Action::TypeText(text)),
            WorkflowStep::OpenApplication(target) => Some(Action::OpenApplication(target)),
            WorkflowStep::SystemAction(act) => Some(*act),
            other => Some(Action::Workflow(vec![other])),
        },
        _ => Some(Action::Workflow(steps)),
    }
}

fn apply_thumbwheel_adapter(
    card_id: &str,
    card: &serde_json::Value,
    app_selector: Option<&str>,
    dev_cfg: &mut crate::config::DeviceConfig,
) -> bool {
    let pair = match card_id {
        "card_global_presets_horizontal_scroll" => {
            Some((Action::HorizontalScrollLeft, Action::HorizontalScrollRight))
        }
        "card_global_presets_win_forward_back" | "card_global_presets_osx_forward_back" => {
            Some((Action::MouseForward, Action::MouseBack))
        }
        "card_global_presets_zoom" | "card_global_presets_osx_zoom" => {
            Some((Action::ZoomIn, Action::ZoomOut))
        }
        "card_global_presets_browser_tabs" | "card_global_presets_navigate_tabs" => {
            Some((Action::NextTab, Action::PrevTab))
        }
        "card_global_presets_switch_between_desktops" => {
            Some((Action::NextDesktop, Action::PreviousDesktop))
        }
        "card_global_presets_volume_control" => Some((Action::VolumeUp, Action::VolumeDown)),
        "card_global_presets_brightness" => Some((Action::BrightnessUp, Action::BrightnessDown)),
        _ => {
            let nested = card.get("nestedCards");
            let up = nested
                .and_then(|n| n.get("up").or_else(|| n.get("right")))
                .and_then(|c| {
                    let cid = c
                        .get("id")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("");
                    map_card_to_single_action(cid, c)
                });
            let down = nested
                .and_then(|n| n.get("down").or_else(|| n.get("left")))
                .and_then(|c| {
                    let cid = c
                        .get("id")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("");
                    map_card_to_single_action(cid, c)
                });
            up.zip(down)
        }
    };
    let Some((up_act, down_act)) = pair else {
        return false;
    };
    if let Some(app_sel) = app_selector {
        let map = dev_cfg
            .per_app_bindings
            .entry(app_sel.to_owned())
            .or_default();
        map.insert(ButtonId::ThumbwheelScrollUp, Binding::Single(up_act));
        map.insert(ButtonId::ThumbwheelScrollDown, Binding::Single(down_act));
    } else {
        dev_cfg
            .bindings
            .insert(ButtonId::ThumbwheelScrollUp, Binding::Single(up_act));
        dev_cfg
            .bindings
            .insert(ButtonId::ThumbwheelScrollDown, Binding::Single(down_act));
    }
    true
}

#[expect(
    clippy::too_many_lines,
    reason = "maps all Logi Options+ hardware setting slots (scroll wheel, DPI, thumbwheel, backlight, disable keys, Crown, Touchpad) in one match"
)]
fn apply_device_setting_slot(
    suffix: &str,
    _card_id: &str,
    card: &serde_json::Value,
    app_selector: Option<&str>,
    dev_cfg: &mut crate::config::DeviceConfig,
) -> bool {
    match suffix {
        "mouse_scroll_wheel_settings" => {
            let Some(msw) = card.get("mouseScrollWheelSettings") else {
                return false;
            };
            let mut changed = false;
            if let Some(dir_str) = msw.get("dir").and_then(serde_json::Value::as_str) {
                let inverted = dir_str.eq_ignore_ascii_case("INVERTED")
                    || dir_str.eq_ignore_ascii_case("NATURAL");
                if let Some(app_sel) = app_selector {
                    dev_cfg
                        .per_app_invert_scroll
                        .insert(app_sel.to_owned(), inverted);
                    changed = true;
                } else if inverted {
                    dev_cfg.invert_scroll = true;
                    changed = true;
                }
            }
            if app_selector.is_none()
                && let Some(is_smooth) = msw.get("isSmooth").and_then(serde_json::Value::as_bool)
            {
                dev_cfg.smooth_wheel_policy = Some(if is_smooth {
                    SmoothWheelPolicy::selective_with_defaults()
                } else {
                    SmoothWheelPolicy::default()
                });
                changed = true;
            }
            if let Some(ss_obj) = msw.get("smartshift") {
                let mode = match ss_obj
                    .get("mode")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("RATCHET")
                {
                    m if m.eq_ignore_ascii_case("FREESPIN") => WheelMode::Free,
                    _ => WheelMode::Ratchet,
                };
                let is_enabled = ss_obj
                    .get("isEnabled")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(true);
                let auto_disengage = if !is_enabled {
                    SmartShiftAutoDisengage::Permanent
                } else if let Some(sens) = ss_obj
                    .get("sensitivity")
                    .and_then(serde_json::Value::as_u64)
                {
                    // Logi Options+ sensitivity 0..=100 maps inversely to 50..=8 threshold.
                    let clamped_sens = sens.min(100);
                    let raw_thresh = u8::try_from(50 - (clamped_sens * 42 / 100)).unwrap_or(16);
                    let threshold = SmartShiftThreshold::try_new(
                        raw_thresh.max(u8::from(SMARTSHIFT_MIN_AUTO_DISENGAGE)),
                    )
                    .unwrap_or(SMARTSHIFT_AUTO_DISENGAGE_DEFAULT);
                    SmartShiftAutoDisengage::Threshold(threshold)
                } else {
                    SmartShiftAutoDisengage::Threshold(SMARTSHIFT_AUTO_DISENGAGE_DEFAULT)
                };
                let ss = SmartShift {
                    mode,
                    auto_disengage,
                    tunable_torque: None,
                };
                if let Some(app_sel) = app_selector {
                    dev_cfg.per_app_smartshift.insert(app_sel.to_owned(), ss);
                } else {
                    dev_cfg.smartshift = Some(ss);
                }
                changed = true;
            }
            changed
        }
        "mouse_settings" => {
            let dpi_val = card
                .get("mouseSettings")
                .and_then(|m| m.get("pointerSpeed"))
                .and_then(|p| {
                    p.get("dpi")
                        .or_else(|| p.get("active").and_then(|a| a.get("dpi")))
                        .and_then(serde_json::Value::as_u64)
                })
                .and_then(|v| u16::try_from(v).ok())
                .filter(|&v| (200..=32_000).contains(&v));
            if let Some(raw_dpi) = dpi_val {
                let dpi = Dpi::new(raw_dpi);
                if let Some(app_sel) = app_selector {
                    dev_cfg.per_app_dpi.insert(app_sel.to_owned(), dpi);
                } else {
                    dev_cfg.dpi = Some(dpi);
                }
                return true;
            }
            false
        }
        "mouse_thumb_wheel_settings" => {
            let Some(mtw) = card.get("mouseThumbWheelSettings") else {
                return false;
            };
            let mut changed = false;
            if app_selector.is_none()
                && let Some(is_smooth) = mtw.get("isSmooth").and_then(serde_json::Value::as_bool)
            {
                dev_cfg.smooth_thumbwheel = is_smooth;
                changed = true;
            }
            let inverted_opt = mtw
                .get("isInverted")
                .and_then(serde_json::Value::as_bool)
                .or_else(|| {
                    mtw.get("dir")
                        .and_then(serde_json::Value::as_str)
                        .map(|d| {
                            d.eq_ignore_ascii_case("INVERTED")
                                || d.eq_ignore_ascii_case("NATURAL")
                        })
                });
            if let Some(inverted) = inverted_opt {
                if let Some(app_sel) = app_selector {
                    dev_cfg
                        .per_app_invert_thumbwheel
                        .insert(app_sel.to_owned(), inverted);
                    changed = true;
                } else if inverted {
                    dev_cfg.invert_thumbwheel = true;
                    changed = true;
                }
            }
            changed
        }
        "disable_keys_settings" if app_selector.is_none() => {
            let Some(dk) = card
                .get("disableKeysSettings")
                .and_then(serde_json::Value::as_object)
            else {
                return false;
            };
            let mut set = BTreeSet::new();
            for (k, flag) in [
                ("capsLockKey", DisableKey::CapsLock),
                ("numLockKey", DisableKey::NumLock),
                ("scrollLockKey", DisableKey::ScrollLock),
                ("insertKey", DisableKey::Insert),
                ("winKey", DisableKey::WindowsCommand),
            ] {
                if dk.get(k).and_then(serde_json::Value::as_bool) == Some(true) {
                    set.insert(flag);
                }
            }
            if !set.is_empty() {
                dev_cfg.disabled_keys = Some(set);
                return true;
            }
            false
        }
        "craft_crown_settings" | "crown_mode_settings" if app_selector.is_none() => {
            let mode_str = card
                .pointer("/crownModeSettings/crown_mode/ratchet")
                .or_else(|| card.pointer("/crown_mode/ratchet"))
                .and_then(serde_json::Value::as_str);
            if let Some(m) = mode_str {
                let crown = dev_cfg.crown.get_or_insert_with(Default::default);
                crown.tactile_mode = if m.contains("FREE") {
                    CrownTactileMode::FreeSpin
                } else {
                    CrownTactileMode::Ratchet
                };
                return true;
            }
            false
        }
        "touchpad_settings" if app_selector.is_none() => {
            let Some(tp_obj) = card.get("touchpadSettings") else {
                return false;
            };
            let mut tp = TouchpadConfig::default();
            if let Some(v) = tp_obj
                .get("isTapToClickEnabled")
                .and_then(serde_json::Value::as_bool)
            {
                tp.tap_to_click = v;
            }
            if let Some(dir) = tp_obj
                .get("scrollDirection")
                .and_then(serde_json::Value::as_str)
            {
                tp.natural_scroll = dir.eq_ignore_ascii_case("NATURAL");
            }
            if let Some(v) = tp_obj
                .get("isVerticalScrollEnabled")
                .and_then(serde_json::Value::as_bool)
            {
                tp.vertical_scroll = v;
            }
            if let Some(v) = tp_obj
                .get("isHorizontalScrollEnabled")
                .and_then(serde_json::Value::as_bool)
            {
                tp.horizontal_scroll = v;
            }
            if let Some(v) = tp_obj
                .get("isZoomTwoFingersEnabled")
                .and_then(serde_json::Value::as_bool)
            {
                tp.pinch_to_zoom = v;
            }
            dev_cfg.touchpad = Some(tp);
            true
        }
        _ => false,
    }
}

// -- Safe Pure-Rust Read-Only SQLite3 B-Tree + WAL v2 Extractor --

mod sqlite_ro {
    use std::collections::HashMap;

    use super::OptionsPlusImportError;

    const SQLITE_HEADER_MAGIC: &[u8; 16] = b"SQLite format 3\0";
    const WAL_MAGIC_LE: u32 = 0x377f_0682;
    const WAL_MAGIC_BE: u32 = 0x377f_0683;
    const MAX_BTREE_DEPTH: usize = 16;
    const MAX_OVERFLOW_PAGES: usize = 32_768;

    struct Pager<'a> {
        db: &'a [u8],
        page_size: usize,
        usable_size: usize,
        db_pages: u32,
        wal_pages: HashMap<u32, &'a [u8]>,
    }

    impl<'a> Pager<'a> {
        fn open(db: &'a [u8], wal: Option<&'a [u8]>) -> Result<Self, OptionsPlusImportError> {
            if db.len() < 100 || &db[..16] != SQLITE_HEADER_MAGIC {
                return Err(OptionsPlusImportError::InvalidSqlite(
                    "missing SQLite format 3 header",
                ));
            }
            let raw_ps = u16::from_be_bytes([db[16], db[17]]);
            let page_size = if raw_ps == 1 {
                65_536usize
            } else {
                usize::from(raw_ps)
            };
            if !page_size.is_power_of_two() || !(512..=65_536).contains(&page_size) {
                return Err(OptionsPlusImportError::InvalidSqlite("invalid page size"));
            }
            let reserved = usize::from(db[20]);
            if reserved >= page_size || page_size - reserved < 480 {
                return Err(OptionsPlusImportError::InvalidSqlite(
                    "invalid usable page size",
                ));
            }
            let usable_size = page_size - reserved;
            let hdr_pages = u32::from_be_bytes([db[28], db[29], db[30], db[31]]);
            let inferred_pages = u32::try_from(db.len() / page_size).unwrap_or(0);
            let mut db_pages = if hdr_pages > 0 {
                hdr_pages
            } else {
                inferred_pages
            };

            let mut wal_pages = HashMap::new();
            if let Some(wal_bytes) = wal
                && let Some((committed_map, committed_size)) =
                    replay_wal_commits(wal_bytes, page_size)
            {
                wal_pages = committed_map;
                db_pages = committed_size;
            }

            Ok(Self {
                db,
                page_size,
                usable_size,
                db_pages,
                wal_pages,
            })
        }

        fn page(&self, page_no: u32) -> Result<&'a [u8], OptionsPlusImportError> {
            if page_no == 0 || (self.db_pages > 0 && page_no > self.db_pages) {
                return Err(OptionsPlusImportError::InvalidSqlite(
                    "page number out of bounds",
                ));
            }
            if let Some(&wal_slice) = self.wal_pages.get(&page_no) {
                return Ok(wal_slice);
            }
            let offset = (page_no as usize - 1).checked_mul(self.page_size).ok_or(
                OptionsPlusImportError::InvalidSqlite("page offset overflow"),
            )?;
            let end = offset
                .checked_add(self.page_size)
                .ok_or(OptionsPlusImportError::InvalidSqlite("page end overflow"))?;
            if end > self.db.len() {
                return Err(OptionsPlusImportError::InvalidSqlite(
                    "truncated database file",
                ));
            }
            Ok(&self.db[offset..end])
        }
    }

    fn replay_wal_commits(
        wal: &[u8],
        expected_page_size: usize,
    ) -> Option<(HashMap<u32, &[u8]>, u32)> {
        if wal.len() < 32 {
            return None;
        }
        let magic = u32::from_be_bytes([wal[0], wal[1], wal[2], wal[3]]);
        let big_endian_cksum = match magic {
            WAL_MAGIC_LE => false,
            WAL_MAGIC_BE => true,
            _ => return None,
        };
        let wal_ps = u32::from_be_bytes([wal[8], wal[9], wal[10], wal[11]]) as usize;
        if wal_ps != expected_page_size {
            return None;
        }
        let salt1 = [wal[16], wal[17], wal[18], wal[19]];
        let salt2 = [wal[20], wal[21], wal[22], wal[23]];
        let expected_hdr_s1 = u32::from_be_bytes([wal[24], wal[25], wal[26], wal[27]]);
        let expected_hdr_s2 = u32::from_be_bytes([wal[28], wal[29], wal[30], wal[31]]);
        let (mut s1, mut s2) = wal_checksum(&wal[..24], 0, 0, big_endian_cksum);
        if s1 != expected_hdr_s1 || s2 != expected_hdr_s2 {
            return None;
        }

        let frame_len = 24 + expected_page_size;
        let mut offset = 32usize;
        let mut committed: HashMap<u32, &[u8]> = HashMap::new();
        let mut pending: Vec<(u32, &[u8])> = Vec::new();
        let mut latest_db_pages = 0u32;

        while offset + frame_len <= wal.len() {
            let fh = &wal[offset..offset + 24];
            let page_data = &wal[offset + 24..offset + frame_len];
            if fh[8..12] != salt1 || fh[12..16] != salt2 {
                break;
            }
            let frame_s1 = u32::from_be_bytes([fh[16], fh[17], fh[18], fh[19]]);
            let frame_s2 = u32::from_be_bytes([fh[20], fh[21], fh[22], fh[23]]);
            (s1, s2) = wal_checksum(&fh[..8], s1, s2, big_endian_cksum);
            (s1, s2) = wal_checksum(page_data, s1, s2, big_endian_cksum);
            if s1 != frame_s1 || s2 != frame_s2 {
                break;
            }

            let page_no = u32::from_be_bytes([fh[0], fh[1], fh[2], fh[3]]);
            let db_size_after_commit = u32::from_be_bytes([fh[4], fh[5], fh[6], fh[7]]);
            if page_no > 0 {
                pending.push((page_no, page_data));
            }
            if db_size_after_commit > 0 {
                for (pno, pdata) in pending.drain(..) {
                    committed.insert(pno, pdata);
                }
                latest_db_pages = db_size_after_commit;
            }
            offset += frame_len;
        }

        (latest_db_pages > 0).then_some((committed, latest_db_pages))
    }

    pub(super) fn wal_checksum(
        bytes: &[u8],
        mut s1: u32,
        mut s2: u32,
        big_endian: bool,
    ) -> (u32, u32) {
        let (chunks, _) = bytes.as_chunks::<8>();
        for chunk in chunks {
            let w0 = if big_endian {
                u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]])
            } else {
                u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]])
            };
            let w1 = if big_endian {
                u32::from_be_bytes([chunk[4], chunk[5], chunk[6], chunk[7]])
            } else {
                u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]])
            };
            s1 = s1.wrapping_add(w0).wrapping_add(s2);
            s2 = s2.wrapping_add(w1).wrapping_add(s1);
        }
        (s1, s2)
    }

    #[derive(Clone, Debug)]
    enum SqlValue {
        Null,
        Int(i64),
        Bytes(Vec<u8>),
    }

    impl SqlValue {
        fn as_str(&self) -> Option<&str> {
            match self {
                Self::Bytes(b) => std::str::from_utf8(b).ok(),
                _ => None,
            }
        }

        fn as_i64(&self) -> Option<i64> {
            match self {
                Self::Int(v) => Some(*v),
                _ => None,
            }
        }

        fn into_bytes(self) -> Option<Vec<u8>> {
            match self {
                Self::Bytes(b) => Some(b),
                _ => None,
            }
        }
    }

    /// Extract the `file` BLOB/TEXT column from the highest-rowid row of
    /// `CREATE TABLE data(...)` in a `Logi Options+` `settings.db` or `macros.db`.
    pub(super) fn extract_latest_data_file_blob(
        db: &[u8],
        wal: Option<&[u8]>,
    ) -> Result<Option<Vec<u8>>, OptionsPlusImportError> {
        let pager = Pager::open(db, wal)?;

        // 1. Walk `sqlite_master` rooted at Page 1 to locate table `"data"`.
        let mut master_rows = Vec::new();
        walk_table_btree(&pager, 1, 0, &mut master_rows)?;

        let mut data_root_page = None;
        let mut data_sql = String::new();
        for (_, cols) in master_rows {
            // sqlite_master columns: (type, name, tbl_name, rootpage, sql)
            if cols.len() >= 5
                && cols[0].as_str() == Some("table")
                && cols[1].as_str() == Some("data")
                && let Some(root) = cols[3].as_i64().and_then(|v| u32::try_from(v).ok())
            {
                data_root_page = Some(root);
                if let Some(sql_txt) = cols[4].as_str() {
                    sql_txt.clone_into(&mut data_sql);
                }
                break;
            }
        }

        let Some(root_page) = data_root_page else {
            return Ok(None);
        };
        let file_col_index = infer_file_column_index(&data_sql);

        let mut data_rows = Vec::new();
        walk_table_btree(&pager, root_page, 0, &mut data_rows)?;
        data_rows.sort_by_key(|(rowid, _)| *rowid);

        for (_, mut cols) in data_rows.into_iter().rev() {
            if file_col_index < cols.len() {
                let val = cols.swap_remove(file_col_index);
                if let Some(bytes) = val.into_bytes()
                    && !bytes.is_empty()
                {
                    return Ok(Some(bytes));
                }
            }
        }
        Ok(None)
    }

    fn infer_file_column_index(create_sql: &str) -> usize {
        // Logi Options+ schema: `CREATE TABLE data(_id INTEGER PRIMARY KEY, _date_created datetime default current_timestamp, file BLOB NOT NULL)`
        let Some((_, after_paren)) = create_sql.split_once('(') else {
            return 2;
        };
        let Some((inside, _)) = after_paren.rsplit_once(')') else {
            return 2;
        };
        for (idx, col_def) in inside.split(',').enumerate() {
            let name = col_def
                .split_whitespace()
                .next()
                .unwrap_or("")
                .trim_matches(['"', '`', '[']);
            if name.eq_ignore_ascii_case("file") {
                return idx;
            }
        }
        2
    }

    fn walk_table_btree(
        pager: &Pager<'_>,
        page_no: u32,
        depth: usize,
        out_rows: &mut Vec<(i64, Vec<SqlValue>)>,
    ) -> Result<(), OptionsPlusImportError> {
        if depth > MAX_BTREE_DEPTH {
            return Err(OptionsPlusImportError::InvalidSqlite(
                "B-tree depth exceeded safety limit",
            ));
        }
        let page = pager.page(page_no)?;
        let hdr_off = if page_no == 1 { 100usize } else { 0usize };
        if hdr_off + 8 > pager.usable_size {
            return Err(OptionsPlusImportError::InvalidSqlite(
                "truncated B-tree page header",
            ));
        }
        let page_type = page[hdr_off];
        let cell_count = usize::from(u16::from_be_bytes([page[hdr_off + 3], page[hdr_off + 4]]));

        match page_type {
            0x05 => {
                // Interior table B-tree page (12-byte header).
                if hdr_off + 12 + cell_count * 2 > pager.usable_size {
                    return Err(OptionsPlusImportError::InvalidSqlite(
                        "truncated interior table page",
                    ));
                }
                let right_most = u32::from_be_bytes([
                    page[hdr_off + 8],
                    page[hdr_off + 9],
                    page[hdr_off + 10],
                    page[hdr_off + 11],
                ]);
                let ptrs_start = hdr_off + 12;
                for i in 0..cell_count {
                    let cell_off = usize::from(u16::from_be_bytes([
                        page[ptrs_start + i * 2],
                        page[ptrs_start + i * 2 + 1],
                    ]));
                    if cell_off + 4 > pager.usable_size {
                        return Err(OptionsPlusImportError::InvalidSqlite(
                            "invalid interior cell pointer",
                        ));
                    }
                    let left_child = u32::from_be_bytes([
                        page[cell_off],
                        page[cell_off + 1],
                        page[cell_off + 2],
                        page[cell_off + 3],
                    ]);
                    walk_table_btree(pager, left_child, depth + 1, out_rows)?;
                }
                walk_table_btree(pager, right_most, depth + 1, out_rows)
            }
            0x0d => {
                // Leaf table B-tree page (8-byte header).
                let ptrs_start = hdr_off + 8;
                if ptrs_start + cell_count * 2 > pager.usable_size {
                    return Err(OptionsPlusImportError::InvalidSqlite(
                        "truncated leaf table cell array",
                    ));
                }
                for i in 0..cell_count {
                    let cell_off = usize::from(u16::from_be_bytes([
                        page[ptrs_start + i * 2],
                        page[ptrs_start + i * 2 + 1],
                    ]));
                    let (rowid, record_bytes) = read_leaf_table_cell(pager, page, cell_off)?;
                    let values = decode_record(&record_bytes, rowid)?;
                    out_rows.push((rowid, values));
                }
                Ok(())
            }
            _ => Err(OptionsPlusImportError::InvalidSqlite(
                "unexpected B-tree page type",
            )),
        }
    }

    fn read_leaf_table_cell(
        pager: &Pager<'_>,
        page: &[u8],
        cell_off: usize,
    ) -> Result<(i64, Vec<u8>), OptionsPlusImportError> {
        if cell_off >= pager.usable_size {
            return Err(OptionsPlusImportError::InvalidSqlite(
                "leaf cell offset out of bounds",
            ));
        }
        let (payload_len_u64, n1) = read_varint(&page[cell_off..pager.usable_size])?;
        let (rowid_u64, n2) = read_varint(&page[cell_off + n1..pager.usable_size])?;
        #[expect(
            clippy::cast_possible_wrap,
            reason = "SQLite varint encodes two's-complement 64-bit signed rowid"
        )]
        let rowid = rowid_u64 as i64;
        let payload_size = usize::try_from(payload_len_u64)
            .map_err(|_| OptionsPlusImportError::InvalidSqlite("payload length overflow"))?;
        if payload_size > 64 * 1024 * 1024 {
            return Err(OptionsPlusImportError::InvalidSqlite(
                "cell payload exceeds 64 MiB safety limit",
            ));
        }

        let u = pager.usable_size;
        let x = u - 35;
        let m = ((u - 12) * 32 / 255) - 23;
        let local_size = if payload_size <= x {
            payload_size
        } else {
            let k = m + ((payload_size - m) % (u - 4));
            if k <= x { k } else { m }
        };

        let payload_start = cell_off + n1 + n2;
        if payload_start + local_size > u {
            return Err(OptionsPlusImportError::InvalidSqlite(
                "leaf local payload out of bounds",
            ));
        }

        let mut full = Vec::with_capacity(payload_size);
        full.extend_from_slice(&page[payload_start..payload_start + local_size]);

        if local_size < payload_size {
            if payload_start + local_size + 4 > u {
                return Err(OptionsPlusImportError::InvalidSqlite(
                    "missing overflow page pointer",
                ));
            }
            let mut next_overflow = u32::from_be_bytes([
                page[payload_start + local_size],
                page[payload_start + local_size + 1],
                page[payload_start + local_size + 2],
                page[payload_start + local_size + 3],
            ]);
            let mut hops = 0usize;
            while full.len() < payload_size && next_overflow != 0 {
                hops += 1;
                if hops > MAX_OVERFLOW_PAGES {
                    return Err(OptionsPlusImportError::InvalidSqlite(
                        "overflow chain cycle or excessive length",
                    ));
                }
                let ov_page = pager.page(next_overflow)?;
                next_overflow =
                    u32::from_be_bytes([ov_page[0], ov_page[1], ov_page[2], ov_page[3]]);
                let chunk_avail = u - 4;
                let needed = (payload_size - full.len()).min(chunk_avail);
                full.extend_from_slice(&ov_page[4..4 + needed]);
            }
            if full.len() != payload_size {
                return Err(OptionsPlusImportError::InvalidSqlite(
                    "truncated overflow page chain",
                ));
            }
        }

        Ok((rowid, full))
    }

    fn decode_record(record: &[u8], rowid: i64) -> Result<Vec<SqlValue>, OptionsPlusImportError> {
        if record.is_empty() {
            return Ok(Vec::new());
        }
        let (hdr_len_u64, mut hdr_cursor) = read_varint(record)?;
        let hdr_end = usize::try_from(hdr_len_u64)
            .map_err(|_| OptionsPlusImportError::InvalidSqlite("record header overflow"))?;
        if hdr_end > record.len() {
            return Err(OptionsPlusImportError::InvalidSqlite(
                "truncated record header",
            ));
        }

        let mut serial_types = Vec::new();
        while hdr_cursor < hdr_end {
            let (st, consumed) = read_varint(&record[hdr_cursor..hdr_end])?;
            serial_types.push(st);
            hdr_cursor += consumed;
        }

        let mut body_cursor = hdr_end;
        let mut values = Vec::with_capacity(serial_types.len());
        for (col_ix, st) in serial_types.into_iter().enumerate() {
            match st {
                0 => {
                    // INTEGER PRIMARY KEY aliases rowid and stores NULL in the record header.
                    if col_ix == 0 {
                        values.push(SqlValue::Int(rowid));
                    } else {
                        values.push(SqlValue::Null);
                    }
                }
                8 => values.push(SqlValue::Int(0)),
                9 => values.push(SqlValue::Int(1)),
                1..=6 => {
                    let width = match st {
                        1 => 1usize,
                        2 => 2,
                        3 => 3,
                        4 => 4,
                        5 => 6,
                        _ => 8,
                    };
                    if body_cursor + width > record.len() {
                        return Err(OptionsPlusImportError::InvalidSqlite(
                            "truncated integer column",
                        ));
                    }
                    let slice = &record[body_cursor..body_cursor + width];
                    body_cursor += width;
                    let mut acc = if slice[0] & 0x80 != 0 { -1i64 } else { 0i64 };
                    for &b in slice {
                        acc = (acc << 8) | i64::from(b);
                    }
                    values.push(SqlValue::Int(acc));
                }
                7 => {
                    if body_cursor + 8 > record.len() {
                        return Err(OptionsPlusImportError::InvalidSqlite(
                            "truncated float column",
                        ));
                    }
                    body_cursor += 8;
                    values.push(SqlValue::Null);
                }
                n if n >= 12 => {
                    let byte_len = usize::try_from((n - 12) / 2).map_err(|_| {
                        OptionsPlusImportError::InvalidSqlite("blob length overflow")
                    })?;
                    if body_cursor + byte_len > record.len() {
                        return Err(OptionsPlusImportError::InvalidSqlite(
                            "truncated text or blob column",
                        ));
                    }
                    values.push(SqlValue::Bytes(
                        record[body_cursor..body_cursor + byte_len].to_vec(),
                    ));
                    body_cursor += byte_len;
                }
                _ => {
                    return Err(OptionsPlusImportError::InvalidSqlite(
                        "unsupported reserved SQLite serial type",
                    ));
                }
            }
        }
        Ok(values)
    }

    fn read_varint(buf: &[u8]) -> Result<(u64, usize), OptionsPlusImportError> {
        if buf.is_empty() {
            return Err(OptionsPlusImportError::InvalidSqlite(
                "unexpected EOF in varint",
            ));
        }
        let mut acc = 0u64;
        for (i, &byte) in buf.iter().take(8).enumerate() {
            acc = (acc << 7) | u64::from(byte & 0x7f);
            if byte & 0x80 == 0 {
                return Ok((acc, i + 1));
            }
        }
        if buf.len() >= 9 {
            acc = (acc << 8) | u64::from(buf[8]);
            return Ok((acc, 9));
        }
        Err(OptionsPlusImportError::InvalidSqlite(
            "truncated 9-byte varint",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_varint(mut v: u64) -> Vec<u8> {
        let mut tmp = [0u8; 9];
        let mut n = 0usize;
        loop {
            tmp[n] = u8::try_from(v & 0x7f).unwrap();
            v >>= 7;
            n += 1;
            if v == 0 {
                break;
            }
        }
        tmp[..n].reverse();
        for b in &mut tmp[..n - 1] {
            *b |= 0x80;
        }
        tmp[..n].to_vec()
    }

    fn build_sqlite_record(cols: &[(&str, &[u8])]) -> Vec<u8> {
        let mut hdr_types = Vec::new();
        let mut body = Vec::new();
        for &(kind, data) in cols {
            match kind {
                "null" => hdr_types.extend(encode_varint(0)),
                "int1" => {
                    hdr_types.extend(encode_varint(1));
                    body.push(data[0]);
                }
                "text" => {
                    let st = (data.len() as u64) * 2 + 13;
                    hdr_types.extend(encode_varint(st));
                    body.extend_from_slice(data);
                }
                "blob" => {
                    let st = (data.len() as u64) * 2 + 12;
                    hdr_types.extend(encode_varint(st));
                    body.extend_from_slice(data);
                }
                _ => unreachable!(),
            }
        }
        let hdr_len = (hdr_types.len() + 1) as u64;
        let mut rec = encode_varint(hdr_len);
        rec.extend(hdr_types);
        rec.extend(body);
        rec
    }

    /// Build a genuine multi-page SQLite3 database (`4096`-byte pages) with an
    /// overflow chain (`> 10 KB` JSON payload) AND a WAL v2 overlay that updates
    /// Page 2 + appends trailing uncommitted garbage to test WAL transaction isolation.
    #[expect(
        clippy::too_many_lines,
        reason = "constructs a complete multi-page SQLite3 B-tree image with overflow chain and WAL v2 transaction frames"
    )]
    fn build_test_sqlite_with_wal(old_json: &[u8], wal_updated_json: &[u8]) -> (Vec<u8>, Vec<u8>) {
        let ps = 4096usize;
        let create_sql =
            b"CREATE TABLE data(_id INTEGER PRIMARY KEY,_date_created datetime,file BLOB NOT NULL)";

        // Page 1: SQLite header + sqlite_master leaf table pointing `data` to rootpage 2.
        let mut page1 = vec![0u8; ps];
        page1[..16].copy_from_slice(b"SQLite format 3\0");
        page1[16..18].copy_from_slice(&4096u16.to_be_bytes());

        let master_rec = build_sqlite_record(&[
            ("text", b"table"),
            ("text", b"data"),
            ("text", b"data"),
            ("int1", &[2u8]),
            ("text", create_sql),
        ]);
        let mut master_cell = encode_varint(master_rec.len() as u64);
        master_cell.extend(encode_varint(1));
        master_cell.extend(&master_rec);
        let cell1_off = ps - master_cell.len();
        page1[100] = 0x0d; // leaf table
        page1[103..105].copy_from_slice(&1u16.to_be_bytes());
        page1[105..107].copy_from_slice(&(u16::try_from(cell1_off).unwrap()).to_be_bytes());
        page1[108..110].copy_from_slice(&(u16::try_from(cell1_off).unwrap()).to_be_bytes());
        page1[cell1_off..].copy_from_slice(&master_cell);

        let pack_data_pages = |json_blob: &[u8], start_overflow_page: u32| -> Vec<Vec<u8>> {
            let rec = build_sqlite_record(&[
                ("null", &[]),
                ("text", b"2026-12-25 09:00:00"),
                ("blob", json_blob),
            ]);
            let payload_size = rec.len();
            let x = ps - 35;
            let m = ((ps - 12) * 32 / 255) - 23;
            let local_size = if payload_size <= x {
                payload_size
            } else {
                let k = m + ((payload_size - m) % (ps - 4));
                if k <= x { k } else { m }
            };
            let mut cell = encode_varint(payload_size as u64);
            cell.extend(encode_varint(1));
            cell.extend_from_slice(&rec[..local_size]);
            let mut extra_pages = Vec::new();
            if local_size < payload_size {
                cell.extend_from_slice(&start_overflow_page.to_be_bytes());
                let mut cursor = local_size;
                let mut cur_pno = start_overflow_page;
                while cursor < payload_size {
                    let take = (payload_size - cursor).min(ps - 4);
                    let has_more = cursor + take < payload_size;
                    let next_pno = if has_more { cur_pno + 1 } else { 0 };
                    let mut ov = vec![0u8; ps];
                    ov[..4].copy_from_slice(&next_pno.to_be_bytes());
                    ov[4..4 + take].copy_from_slice(&rec[cursor..cursor + take]);
                    extra_pages.push(ov);
                    cursor += take;
                    cur_pno += 1;
                }
            }
            let mut root = vec![0u8; ps];
            let c_off = ps - cell.len();
            root[0] = 0x0d;
            root[3..5].copy_from_slice(&1u16.to_be_bytes());
            root[5..7].copy_from_slice(&(u16::try_from(c_off).unwrap()).to_be_bytes());
            root[8..10].copy_from_slice(&(u16::try_from(c_off).unwrap()).to_be_bytes());
            root[c_off..].copy_from_slice(&cell);

            let mut all = vec![root];
            all.extend(extra_pages);
            all
        };

        let base_data_pages = pack_data_pages(old_json, 3);
        let total_base_pages = u32::try_from(1 + base_data_pages.len()).unwrap();
        page1[28..32].copy_from_slice(&total_base_pages.to_be_bytes());

        let mut db = page1;
        for p in base_data_pages {
            db.extend_from_slice(&p);
        }

        // Build WAL v2 with committed updated pages + one trailing uncommitted corrupt frame.
        let wal_data_pages = pack_data_pages(wal_updated_json, 3);
        let committed_total_pages = u32::try_from(1 + wal_data_pages.len()).unwrap();

        let mut wal = vec![0u8; 32];
        wal[0..4].copy_from_slice(&0x377f_0682_u32.to_be_bytes());
        wal[4..8].copy_from_slice(&3_007_000_u32.to_be_bytes());
        wal[8..12].copy_from_slice(&4096u32.to_be_bytes());
        let salt1 = [0x11, 0x22, 0x33, 0x44];
        let salt2 = [0xaa, 0xbb, 0xcc, 0xdd];
        wal[16..20].copy_from_slice(&salt1);
        wal[20..24].copy_from_slice(&salt2);
        let (mut s1, mut s2) = sqlite_ro::wal_checksum(&wal[..24], 0, 0, false);
        wal[24..28].copy_from_slice(&s1.to_be_bytes());
        wal[28..32].copy_from_slice(&s2.to_be_bytes());

        let last_ix = wal_data_pages.len() - 1;
        for (ix, p_bytes) in wal_data_pages.into_iter().enumerate() {
            let pno = u32::try_from(2 + ix).unwrap();
            let db_sz = if ix == last_ix {
                committed_total_pages
            } else {
                0
            };
            let mut fh = [0u8; 24];
            fh[0..4].copy_from_slice(&pno.to_be_bytes());
            fh[4..8].copy_from_slice(&db_sz.to_be_bytes());
            fh[8..12].copy_from_slice(&salt1);
            fh[12..16].copy_from_slice(&salt2);
            (s1, s2) = sqlite_ro::wal_checksum(&fh[..8], s1, s2, false);
            (s1, s2) = sqlite_ro::wal_checksum(&p_bytes, s1, s2, false);
            fh[16..20].copy_from_slice(&s1.to_be_bytes());
            fh[20..24].copy_from_slice(&s2.to_be_bytes());
            wal.extend_from_slice(&fh);
            wal.extend_from_slice(&p_bytes);
        }

        // Append an uncommitted frame (`db_sz = 0`) that must be ignored!
        let mut uncommitted_fh = [0u8; 24];
        uncommitted_fh[0..4].copy_from_slice(&2u32.to_be_bytes());
        uncommitted_fh[8..12].copy_from_slice(&salt1);
        uncommitted_fh[12..16].copy_from_slice(&salt2);
        let junk_page = vec![0xffu8; ps];
        (s1, s2) = sqlite_ro::wal_checksum(&uncommitted_fh[..8], s1, s2, false);
        (s1, s2) = sqlite_ro::wal_checksum(&junk_page, s1, s2, false);
        uncommitted_fh[16..20].copy_from_slice(&s1.to_be_bytes());
        uncommitted_fh[20..24].copy_from_slice(&s2.to_be_bytes());
        wal.extend_from_slice(&uncommitted_fh);
        wal.extend_from_slice(&junk_page);

        (db, wal)
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "end-to-end test fixture verifying WAL replay, overflow assembly, and full Logi Options+ schema v26 mapping"
    )]
    fn replays_wal_overflow_pages_and_maps_real_options_plus_settings_schema() {
        let stale_json = br#"{"schema_version": 25, "profile_keys": []}"#;
        let padding = "x".repeat(12_000);
        let live_wal_json = format!(
            r#"{{
              "schema_version": 26,
              "padding": "{padding}",
              "ever_connected_devices": {{
                "devices": [
                  {{
                    "deviceModel": "2b034",
                    "deviceType": "MOUSE",
                    "serialNumber": "2340LZ53K178",
                    "slotPrefix": "mx-master-3s-2b034"
                  }},
                  {{
                    "deviceModel": "2b366",
                    "deviceType": "KEYBOARD",
                    "serialNumber": "2315SCT00D98",
                    "slotPrefix": "mx-mechanical-2b366"
                  }}
                ]
              }},
              "applications": {{
                "applications": [
                  {{
                    "applicationId": "application_id_microsoft_edge_chromium",
                    "applicationPath": "C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe"
                  }}
                ]
              }},
              "profile_keys": ["profile-default", "profile-edge"],
              "profile-default": {{
                "id": "default-uuid",
                "applicationId": "default-uuid",
                "name": "PROFILE_NAME_DEFAULT",
                "assignments": [
                  {{
                    "slotId": "mx-master-3s-2b034_c196",
                    "cardId": "card_global_presets_mode_shift",
                    "card": {{ "attribute": "MACRO_PLAYBACK" }}
                  }},
                  {{
                    "slotId": "mx-master-3s-2b034_mouse_scroll_wheel_settings",
                    "cardId": "wheel",
                    "card": {{
                      "mouseScrollWheelSettings": {{
                        "dir": "STANDARD",
                        "isSmooth": true,
                        "smartshift": {{ "isEnabled": true, "mode": "FREESPIN", "sensitivity": 100 }}
                      }}
                    }}
                  }},
                  {{
                    "slotId": "mx-mechanical-2b366_c10",
                    "cardId": "card_global_presets_calculator",
                    "card": {{ "attribute": "MACRO_PLAYBACK" }}
                  }},
                  {{
                    "slotId": "radial-menu-virtual-device-10000000_c408",
                    "cardId": "card_global_presets_win_cut",
                    "card": {{ "attribute": "MACRO_PLAYBACK" }}
                  }}
                ]
              }},
              "profile-edge": {{
                "id": "edge-uuid",
                "applicationId": "application_id_microsoft_edge_chromium",
                "name": "Edge",
                "assignments": [
                  {{
                    "slotId": "mx-master-3s-2b034_c83",
                    "cardId": "card_global_presets_new_browser_tab",
                    "card": {{ "attribute": "MACRO_PLAYBACK" }}
                  }},
                  {{
                    "slotId": "mx-master-3s-2b034_c195",
                    "cardId": "card_gesture_custom",
                    "card": {{
                      "attribute": "ADAPTER_4WAYS",
                      "nestedCards": {{
                        "up": {{ "id": "card_global_presets_zoom_in" }},
                        "down": {{ "id": "card_global_presets_zoom_out" }},
                        "left": {{ "id": "card_global_presets_osx_back" }},
                        "right": {{ "id": "card_global_presets_osx_forward" }},
                        "click": {{ "id": "card_global_presets_close_tab" }}
                      }}
                    }}
                  }}
                ]
              }}
            }}"#
        );

        let (db, wal) = build_test_sqlite_with_wal(stale_json, live_wal_json.as_bytes());

        let mut existing = Config::default();
        existing
            .devices
            .entry("serial:2340lz53k178".to_owned())
            .or_default();

        let plan =
            scan_options_plus_bytes(&db, Some(&wal), None, None, &existing).expect("scan WAL DB");
        assert_eq!(plan.report.source_schema_version, 26);
        assert_eq!(plan.report.total_app_profiles, 1);
        assert_eq!(plan.report.total_action_ring_slots, 1);
        assert_eq!(plan.report.total_bindings, 4);
        assert_eq!(plan.report.total_device_settings, 1);

        let mut target = existing.clone();
        let applied = plan.apply_to_config(&mut target, false);
        assert!(applied >= 6);

        let mouse = &target.devices["serial:2340lz53k178"];
        assert_eq!(
            mouse.bindings.get(&ButtonId::DpiToggle),
            Some(&Binding::Single(Action::ToggleSmartShift))
        );
        assert_eq!(mouse.smartshift.map(|s| s.mode), Some(WheelMode::Free));
        assert_eq!(
            mouse
                .per_app_bindings
                .get("exe:msedge.exe")
                .and_then(|m| m.get(&ButtonId::Back)),
            Some(&Binding::Single(Action::NewTab))
        );
        let expected_gesture = BTreeMap::from([
            (GestureDirection::Up, Action::ZoomIn),
            (GestureDirection::Down, Action::ZoomOut),
            (GestureDirection::Left, Action::MouseBack),
            (GestureDirection::Right, Action::MouseForward),
            (GestureDirection::Click, Action::CloseTab),
        ]);
        assert_eq!(
            mouse
                .per_app_bindings
                .get("exe:msedge.exe")
                .and_then(|m| m.get(&ButtonId::GestureButton)),
            Some(&Binding::Gesture(expected_gesture))
        );
        assert_eq!(
            target
                .action_ring
                .default
                .slots
                .get(&ActionRingSlot::Top)
                .map(ActionRingEntry::action),
            Some(&Action::Cut)
        );
    }
}
