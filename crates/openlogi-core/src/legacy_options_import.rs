//! Read-only legacy `Logitech Options` (`9.x` / `10.26.14`) XML profile,
//! `DuoLink` (`MX-Shift`), and hardware settings importer.
//!
//! Parses `%APPDATA%\Logishrd\LogiOptions` (Windows) and
//! `~/Library/Application Support/Logitech/Logitech Options` (macOS) XML files
//! (`options.xml`, `apptable.xml`, `profiles/*.xml`, `devices/*.xml`) using a
//! 100% safe, zero-dependency pure-Rust XML DOM parser (`unsafe_code = "deny"`).
//!
//! In-memory XML parsing and profile mapping are available unconditionally
//! (including `wasm32-unknown-unknown --no-default-features`), while host
//! directory discovery and read-only file snapshots are gated on `feature = "fs"`.

use std::collections::{BTreeMap, BTreeSet};
#[cfg(feature = "fs")]
use std::fs;
#[cfg(feature = "fs")]
use std::io;
#[cfg(feature = "fs")]
use std::path::{Path, PathBuf};

use az::SaturatingAs;
use openlogi_device_registry::legacy_options::{self, LegacyDeviceKind};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::binding::{
    Action, ApplicationTarget, BareModifiers, Binding, ButtonId, Cid, ClickCount,
    GestureDirection, KeyCombo, KeyboardUsage, ModifiedClick, Modifiers, MouseButton,
    RingAdjustSpec,
};
use crate::config::{
    BatteryAlertSettings, Config, DeviceConfig, DisableKey, SMARTSHIFT_AUTO_DISENGAGE_DEFAULT,
    SMARTSHIFT_MIN_AUTO_DISENGAGE, SmartShift, SmoothWheelPolicy, ThumbwheelSensitivity, WheelMode,
};
use crate::hid::{
    CrownAppProfile, CrownConfig, CrownTactileMode, DisableKeysMask, Dpi, PointerSpeed,
    SmartShiftAutoDisengage, SmartShiftThreshold, TouchpadConfig,
};
use crate::smart_actions::normalize_imported_app_selector;

/// Maximum permitted XML element nesting depth to guard against pathological inputs.
const MAX_XML_DEPTH: usize = 64;

/// Errors returned while reading or parsing legacy `Logitech Options` XML configurations.
#[derive(Debug, Error)]
pub enum LegacyOptionsImportError {
    /// Filesystem read error while snapshotting legacy XML files.
    #[cfg(feature = "fs")]
    #[error("could not read Logitech Options file: {0}")]
    Io(#[from] io::Error),
    /// No legacy `Logitech Options` directory or XML file existed at the requested location.
    #[error("Logitech Options configuration directory was not found")]
    NotFound,
    /// Directory existed, but contained no readable `Logitech Options` XML documents.
    #[error("Logitech Options directory contained no configuration XML files")]
    EmptyBundle,
    /// An XML file had malformed markup or invalid structure.
    #[error("invalid Logitech Options XML in '{file}': {message}")]
    XmlParse {
        /// Relative or virtual XML file name.
        file: String,
        /// Human-readable parse error description.
        message: String,
    },
}

/// In-memory collection of legacy `Logitech Options` XML documents.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LegacyOptionsXmlBundle {
    /// Contents of `options.xml` (`<useroptions>`), when present.
    pub options_xml: Option<String>,
    /// Contents of `apptable.xml` (application GUID-to-executable table), when present.
    pub apptable_xml: Option<String>,
    /// `(source_label, xml_text)` pairs from `profiles/*.xml` and `devices/*.xml`.
    pub profile_xmls: Vec<(String, String)>,
}

impl LegacyOptionsXmlBundle {
    /// Whether this bundle carries zero XML documents.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.options_xml.is_none() && self.apptable_xml.is_none() && self.profile_xmls.is_empty()
    }
}

/// Summary of one Logitech device discovered during a legacy `Logitech Options` import.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LegacyImportedDeviceSummary {
    /// Normalized lowercase hex model ID from `Logitech Options` (e.g. `"6b019"`).
    pub model_id: String,
    /// Human-readable device display name.
    pub display_name: String,
    /// Resolved `Config.devices` key in `FluentLogi` (e.g. `"serial:..."` or `"model:6b019"`).
    pub target_config_key: String,
    /// Whether `target_config_key` matched an already-known device in `Config`.
    pub matched_existing_device: bool,
    /// Whether this device is classified as a keyboard (eligible for `fn_triggers_mx_shift`).
    pub is_keyboard: bool,
    /// Count of global and per-app button, key, thumbwheel, and gesture bindings mapped.
    pub mapped_bindings: usize,
    /// Count of `<fn_link>` `DuoLink` single and gesture bindings mapped into `MX-Shift`.
    pub mapped_duolink_bindings: usize,
    /// Count of hardware settings mapped (`DPI`, `PointerSpeed`, `SmartShift`, Scroll, Swap, `Fn`, Keys, Crown, Touchpad).
    pub mapped_settings: usize,
}

/// Dry-run preview and execution summary produced by the legacy `Logitech Options` importer.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LegacyOptionsImportReport {
    /// Per-device mapping breakdown.
    pub devices: Vec<LegacyImportedDeviceSummary>,
    /// Total standard button, key, thumbwheel, and gesture bindings mapped across all devices.
    pub total_bindings: usize,
    /// Total `<fn_link>` `DuoLink` bindings mapped to `MX-Shift` (`gshift_bindings` + `gshift_gesture_bindings`).
    pub total_duolink_bindings: usize,
    /// Total distinct per-application profiles mapped.
    pub total_app_profiles: usize,
    /// Total per-device hardware settings mapped.
    pub total_device_settings: usize,
    /// Total global `options.xml` notification/HUD settings mapped.
    pub total_app_settings: usize,
    /// Human-readable notes for unmapped or skipped legacy task IDs.
    pub skipped_notes: Vec<String>,
}

#[derive(Clone, Copy, Debug, Default)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "tracks which independent options.xml user preferences were explicitly present in the imported XML"
)]
struct ImportedAppOptionFlags {
    low_battery_notifications: bool,
    lock_key_notifications: bool,
    backlight_popup: bool,
    mic_mute_popup: bool,
}

/// Parsed intermediate plan ready for dry-run inspection or commit into [`Config`].
#[derive(Clone, Debug)]
pub struct LegacyOptionsImportPlan {
    /// Dry-run statistics and per-device summary.
    pub report: LegacyOptionsImportReport,
    staged_config: Config,
    touched_devices: BTreeSet<String>,
    app_option_flags: ImportedAppOptionFlags,
}

impl LegacyOptionsImportPlan {
    /// Inspect the staged [`Config`] produced during planning.
    #[must_use]
    pub const fn staged_config(&self) -> &Config {
        &self.staged_config
    }

    /// Apply this import plan onto `target`, returning the number of imported items.
    ///
    /// When `overwrite` is `false` (`Merge`), existing bindings, `DuoLink` / `G-Shift` layers,
    /// per-app overrides, and explicitly configured device settings in `target` are preserved.
    pub fn apply_to_config(&self, target: &mut Config, overwrite: bool) -> usize {
        let mut applied = self.apply_app_options(target, overwrite);
        for dev_key in &self.touched_devices {
            let Some(src_dev) = self.staged_config.devices.get(dev_key) else {
                continue;
            };
            let dst_dev = target.devices.entry(dev_key.clone()).or_default();
            applied += merge_device_bindings(src_dev, dst_dev, overwrite);
            applied += merge_device_settings(src_dev, dst_dev, overwrite);
        }
        applied
    }

    fn apply_app_options(&self, target: &mut Config, overwrite: bool) -> usize {
        let mut applied = 0usize;
        let src = &self.staged_config.app_settings;
        let dst = &mut target.app_settings;
        if self.app_option_flags.low_battery_notifications {
            if overwrite || dst.low_battery_notifications {
                dst.low_battery_notifications = src.low_battery_notifications;
                applied += 1;
            }
            if src.low_battery_notifications && (overwrite || dst.battery_alerts.is_default()) {
                dst.battery_alerts = src.battery_alerts;
                applied += 1;
            }
        }
        if self.app_option_flags.lock_key_notifications && (overwrite || dst.lock_key_notifications)
        {
            dst.lock_key_notifications = src.lock_key_notifications;
            applied += 1;
        }
        if self.app_option_flags.backlight_popup && (overwrite || dst.popup_events.backlight) {
            dst.popup_events.backlight = src.popup_events.backlight;
            applied += 1;
        }
        if self.app_option_flags.mic_mute_popup && (overwrite || dst.popup_events.mic_mute) {
            dst.popup_events.mic_mute = src.popup_events.mic_mute;
            applied += 1;
        }
        applied
    }
}

fn merge_device_bindings(src: &DeviceConfig, dst: &mut DeviceConfig, overwrite: bool) -> usize {
    let mut applied = 0usize;
    for (btn, binding) in &src.bindings {
        if overwrite || !dst.bindings.contains_key(btn) {
            dst.bindings.insert(*btn, binding.clone());
            applied += 1;
        }
    }
    for (btn, act) in &src.gshift_bindings {
        if overwrite || !dst.gshift_bindings.contains_key(btn) {
            dst.gshift_bindings.insert(*btn, act.clone());
            applied += 1;
        }
    }
    for (btn, gestures) in &src.gshift_gesture_bindings {
        if overwrite || !dst.gshift_gesture_bindings.contains_key(btn) {
            dst.gshift_gesture_bindings.insert(*btn, gestures.clone());
            applied += 1;
        }
    }
    for (dir, act) in &src.fn_freehand_gestures {
        if overwrite || !dst.fn_freehand_gestures.contains_key(dir) {
            dst.fn_freehand_gestures.insert(*dir, act.clone());
            applied += 1;
        }
    }
    for (app_key, fn_map) in &src.per_app_fn_freehand_gestures {
        let dst_map = dst
            .per_app_fn_freehand_gestures
            .entry(app_key.clone())
            .or_default();
        for (dir, act) in fn_map {
            if overwrite || !dst_map.contains_key(dir) {
                dst_map.insert(*dir, act.clone());
                applied += 1;
            }
        }
    }
    for (app_key, app_map) in &src.per_app_bindings {
        let dst_map = dst.per_app_bindings.entry(app_key.clone()).or_default();
        for (btn, binding) in app_map {
            if overwrite || !dst_map.contains_key(btn) {
                dst_map.insert(*btn, binding.clone());
                applied += 1;
            }
        }
    }
    applied
}

#[expect(
    clippy::too_many_lines,
    reason = "merges all global and per-app DeviceConfig settings in one deterministic pass"
)]
fn merge_device_settings(src: &DeviceConfig, dst: &mut DeviceConfig, overwrite: bool) -> usize {
    let mut applied = 0usize;
    if let Some(dpi) = src.dpi
        && (overwrite || dst.dpi.is_none())
    {
        dst.dpi = Some(dpi);
        applied += 1;
    }
    if !src.dpi_presets.is_empty() && (overwrite || dst.dpi_presets.is_empty()) {
        dst.dpi_presets.clone_from(&src.dpi_presets);
        applied += 1;
    }
    if let Some(speed) = src.pointer_speed
        && (overwrite || dst.pointer_speed.is_none())
    {
        dst.pointer_speed = Some(speed);
        applied += 1;
    }
    for (app_key, &dpi) in &src.per_app_dpi {
        if overwrite || !dst.per_app_dpi.contains_key(app_key) {
            dst.per_app_dpi.insert(app_key.clone(), dpi);
            applied += 1;
        }
    }
    if let Some(ss) = src.smartshift
        && (overwrite || dst.smartshift.is_none())
    {
        dst.smartshift = Some(ss);
        applied += 1;
    }
    for (app_key, &ss) in &src.per_app_smartshift {
        if overwrite || !dst.per_app_smartshift.contains_key(app_key) {
            dst.per_app_smartshift.insert(app_key.clone(), ss);
            applied += 1;
        }
    }
    if src.invert_scroll && (overwrite || !dst.invert_scroll) {
        dst.invert_scroll = true;
        applied += 1;
    }
    if src.invert_thumbwheel && (overwrite || !dst.invert_thumbwheel) {
        dst.invert_thumbwheel = true;
        applied += 1;
    }
    if let Some(sens) = src.thumbwheel_sensitivity
        && (overwrite || dst.thumbwheel_sensitivity.is_none())
    {
        dst.thumbwheel_sensitivity = Some(sens);
        applied += 1;
    }
    for (app_key, &inv) in &src.per_app_invert_scroll {
        if overwrite || !dst.per_app_invert_scroll.contains_key(app_key) {
            dst.per_app_invert_scroll.insert(app_key.clone(), inv);
            applied += 1;
        }
    }
    for (app_key, &sens) in &src.per_app_thumbwheel_sensitivity {
        if overwrite || !dst.per_app_thumbwheel_sensitivity.contains_key(app_key) {
            dst.per_app_thumbwheel_sensitivity
                .insert(app_key.clone(), sens);
            applied += 1;
        }
    }
    for (app_key, &inv_tw) in &src.per_app_invert_thumbwheel {
        if overwrite || !dst.per_app_invert_thumbwheel.contains_key(app_key) {
            dst.per_app_invert_thumbwheel
                .insert(app_key.clone(), inv_tw);
            applied += 1;
        }
    }
    if let Some(policy) = &src.smooth_wheel_policy
        && (overwrite || dst.smooth_wheel_policy.is_none())
    {
        dst.smooth_wheel_policy = Some(policy.clone());
        applied += 1;
    }
    if src.swap_left_right && (overwrite || !dst.swap_left_right) {
        dst.swap_left_right = true;
        applied += 1;
    }
    if src.fn_triggers_mx_shift && (overwrite || !dst.fn_triggers_mx_shift) {
        dst.fn_triggers_mx_shift = true;
        applied += 1;
    }
    if let Some(fn_lock) = src.fn_lock
        && (overwrite || dst.fn_lock.is_none())
    {
        dst.fn_lock = Some(fn_lock);
        applied += 1;
    }
    if let Some(disabled) = &src.disabled_keys
        && (overwrite || dst.disabled_keys.is_none())
    {
        dst.disabled_keys = Some(disabled.clone());
        applied += 1;
    }
    if let Some(crown) = &src.crown
        && (overwrite || dst.crown.is_none())
    {
        dst.crown = Some(crown.clone());
        applied += 1;
    }
    if let Some(tp) = &src.touchpad
        && (overwrite || dst.touchpad.is_none())
    {
        dst.touchpad = Some(tp.clone());
        applied += 1;
    }
    applied
}

// -- Host Filesystem Discovery (`feature = "fs"`) --

/// Locate the default local `Logitech Options` user configuration directory on
/// Windows (`%APPDATA%\Logishrd\LogiOptions`) or macOS
/// (`~/Library/Application Support/Logitech/Logitech Options`).
#[cfg(feature = "fs")]
#[must_use]
pub fn default_legacy_options_dir() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        if let Some(appdata) = std::env::var_os("APPDATA") {
            let candidate = PathBuf::from(appdata).join("Logishrd").join("LogiOptions");
            if candidate.is_dir() {
                return Some(candidate);
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(home) = crate::paths::home_dir() {
            let base = home
                .join("Library")
                .join("Application Support")
                .join("Logitech");
            for folder in ["Logitech Options", "Options"] {
                let candidate = base.join(folder);
                if candidate.is_dir() {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

/// Scan `source_path` (or [`default_legacy_options_dir`] when `None`) strictly
/// read-only into memory and build a [`LegacyOptionsImportPlan`].
#[cfg(feature = "fs")]
pub fn scan_legacy_options_from_path(
    source_path: Option<&Path>,
    existing: &Config,
) -> Result<LegacyOptionsImportPlan, LegacyOptionsImportError> {
    let resolved;
    let target = if let Some(path) = source_path {
        path
    } else {
        resolved = default_legacy_options_dir().ok_or(LegacyOptionsImportError::NotFound)?;
        resolved.as_path()
    };
    scan_legacy_options_dir(target, existing)
}

/// Read `options.xml`, `apptable.xml`, `profiles/*.xml`, and `devices/*.xml`
/// inside `dir` strictly read-only into memory and build a [`LegacyOptionsImportPlan`].
#[cfg(feature = "fs")]
pub fn scan_legacy_options_dir(
    dir: &Path,
    existing: &Config,
) -> Result<LegacyOptionsImportPlan, LegacyOptionsImportError> {
    if !dir.exists() {
        return Err(LegacyOptionsImportError::NotFound);
    }
    let mut bundle = LegacyOptionsXmlBundle::default();
    if dir.is_file() {
        let name = dir
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("profile.xml");
        let text = fs::read_to_string(dir)?;
        if name.eq_ignore_ascii_case("options.xml") {
            bundle.options_xml = Some(text);
        } else if name.eq_ignore_ascii_case("apptable.xml") {
            bundle.apptable_xml = Some(text);
        } else {
            bundle.profile_xmls.push((name.to_owned(), text));
        }
        return scan_legacy_options_bundle(&bundle, existing);
    }

    collect_root_xml_files(dir, &mut bundle)?;
    for subdir_name in ["profiles", "devices", "Profiles", "Devices"] {
        let sub = dir.join(subdir_name);
        if sub.is_dir() {
            collect_subdir_xml_files(&sub, &subdir_name.to_ascii_lowercase(), &mut bundle)?;
        }
    }

    if bundle.is_empty() {
        return Err(LegacyOptionsImportError::EmptyBundle);
    }
    scan_legacy_options_bundle(&bundle, existing)
}

#[cfg(feature = "fs")]
fn collect_root_xml_files(dir: &Path, bundle: &mut LegacyOptionsXmlBundle) -> io::Result<()> {
    let mut extra_files: Vec<(String, PathBuf)> = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            continue;
        }
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !name
            .rsplit_once('.')
            .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("xml"))
        {
            continue;
        }
        let lower = name.to_ascii_lowercase();
        match lower.as_str() {
            "options.xml" => bundle.options_xml = Some(fs::read_to_string(&path)?),
            "apptable.xml" => bundle.apptable_xml = Some(fs::read_to_string(&path)?),
            "swcrosslink.xml" | "defaults.xml" | "controlids.xml" | "gestures.xml"
            | "features.xml" | "taskids.xml" => {}
            _ => extra_files.push((name.to_owned(), path)),
        }
    }
    extra_files.sort_by(|a, b| a.0.cmp(&b.0));
    for (name, path) in extra_files {
        bundle.profile_xmls.push((name, fs::read_to_string(&path)?));
    }
    Ok(())
}

#[cfg(feature = "fs")]
fn collect_subdir_xml_files(
    subdir: &Path,
    prefix: &str,
    bundle: &mut LegacyOptionsXmlBundle,
) -> io::Result<()> {
    let mut entries: Vec<(String, PathBuf)> = Vec::new();
    for entry in fs::read_dir(subdir)? {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            continue;
        }
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name
            .rsplit_once('.')
            .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("xml"))
        {
            let label = format!("{prefix}/{name}");
            if !bundle.profile_xmls.iter().any(|(existing, _)| {
                existing.eq_ignore_ascii_case(&label)
            }) {
                entries.push((label, path));
            }
        }
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    for (label, path) in entries {
        bundle
            .profile_xmls
            .push((label, fs::read_to_string(&path)?));
    }
    Ok(())
}

// -- Safe Zero-Dependency Pure-Rust XML DOM Parser --

/// A parsed XML element node from a `Logitech Options` configuration document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct XmlNode {
    tag: String,
    attributes: BTreeMap<String, String>,
    text: String,
    children: Vec<Self>,
}

impl XmlNode {
    /// Element tag name as written in the XML source.
    #[must_use]
    pub fn tag(&self) -> &str {
        &self.tag
    }

    /// Case-insensitive tag comparison.
    #[must_use]
    pub fn is_tag(&self, expected: &str) -> bool {
        self.tag.eq_ignore_ascii_case(expected)
    }

    /// Case-insensitive attribute lookup.
    #[must_use]
    pub fn attr(&self, name: &str) -> Option<&str> {
        if let Some(val) = self.attributes.get(name) {
            return Some(val.as_str());
        }
        self.attributes
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    /// First non-empty attribute matching any of `names` (case-insensitively).
    #[must_use]
    pub fn attr_any(&self, names: &[&str]) -> Option<&str> {
        names
            .iter()
            .find_map(|name| self.attr(name).map(str::trim).filter(|v| !v.is_empty()))
    }

    /// Complete attribute map for this element.
    #[must_use]
    pub const fn attrs(&self) -> &BTreeMap<String, String> {
        &self.attributes
    }

    /// Accumulated unescaped character/CDATA text directly inside this element.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Ordered child elements.
    #[must_use]
    pub fn children(&self) -> &[Self] {
        &self.children
    }

    /// First direct child matching `tag` case-insensitively.
    #[must_use]
    pub fn child(&self, tag: &str) -> Option<&Self> {
        self.children.iter().find(|c| c.is_tag(tag))
    }
}

/// Parse an XML document string into its root [`XmlNode`].
pub fn parse_xml(input: &str) -> Result<XmlNode, String> {
    let stripped = input.strip_prefix('\u{feff}').unwrap_or(input);
    let mut cursor = XmlCursor::new(stripped);
    cursor.skip_trivia()?;
    if cursor.is_eof() {
        return Err("empty XML document".to_owned());
    }
    let root = cursor.parse_element(0)?;
    cursor.skip_trivia()?;
    Ok(root)
}

struct XmlCursor<'a> {
    src: &'a str,
    pos: usize,
}

impl<'a> XmlCursor<'a> {
    const fn new(src: &'a str) -> Self {
        Self { src, pos: 0 }
    }

    const fn is_eof(&self) -> bool {
        self.pos >= self.src.len()
    }

    fn rest(&self) -> &'a str {
        &self.src[self.pos..]
    }

    fn starts_with(&self, prefix: &str) -> bool {
        self.rest().starts_with(prefix)
    }

    fn skip_ws(&mut self) {
        let trimmed = self.rest().trim_start_matches(char::is_whitespace);
        self.pos = self.src.len() - trimmed.len();
    }

    fn skip_trivia(&mut self) -> Result<(), String> {
        loop {
            self.skip_ws();
            if self.starts_with("<!--") {
                self.pos += 4;
                let Some(end) = self.rest().find("-->") else {
                    return Err("unclosed XML comment".to_owned());
                };
                self.pos += end + 3;
            } else if self.starts_with("<?") {
                self.pos += 2;
                let Some(end) = self.rest().find("?>") else {
                    return Err("unclosed XML processing instruction".to_owned());
                };
                self.pos += end + 2;
            } else if self.starts_with("<!DOCTYPE") || self.starts_with("<!doctype") {
                self.skip_doctype()?;
            } else {
                break;
            }
        }
        Ok(())
    }

    fn skip_doctype(&mut self) -> Result<(), String> {
        let mut depth = 0usize;
        for (idx, ch) in self.rest().char_indices() {
            match ch {
                '<' => depth += 1,
                '>' => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        self.pos += idx + 1;
                        return Ok(());
                    }
                }
                _ => {}
            }
        }
        Err("unclosed XML DOCTYPE declaration".to_owned())
    }

    fn parse_element(&mut self, depth: usize) -> Result<XmlNode, String> {
        if depth > MAX_XML_DEPTH {
            return Err("XML nesting depth exceeded safety limit".to_owned());
        }
        if !self.starts_with("<") || self.starts_with("</") {
            return Err(format!("expected opening tag at byte {}", self.pos));
        }
        self.pos += 1;
        let tag = self.read_name();
        if tag.is_empty() {
            return Err(format!("missing tag name at byte {}", self.pos));
        }

        let mut attributes = BTreeMap::new();
        let self_closing = loop {
            self.skip_ws();
            if self.starts_with("/>") {
                self.pos += 2;
                break true;
            }
            if self.starts_with(">") {
                self.pos += 1;
                break false;
            }
            if self.is_eof() {
                return Err(format!("unclosed start tag '<{tag}>'"));
            }
            let attr_name = self.read_name();
            if attr_name.is_empty() {
                return Err(format!("invalid attribute in '<{tag}>' at byte {}", self.pos));
            }
            self.skip_ws();
            if !self.starts_with("=") {
                return Err(format!("expected '=' after attribute '{attr_name}'"));
            }
            self.pos += 1;
            self.skip_ws();
            let attr_val = self.read_quoted_value()?;
            attributes.insert(attr_name, attr_val);
        };

        if self_closing {
            return Ok(XmlNode {
                tag,
                attributes,
                text: String::new(),
                children: Vec::new(),
            });
        }

        let (text, children) = self.parse_children(&tag, depth)?;
        Ok(XmlNode {
            tag,
            attributes,
            text,
            children,
        })
    }

    fn parse_children(
        &mut self,
        parent_tag: &str,
        depth: usize,
    ) -> Result<(String, Vec<XmlNode>), String> {
        let mut text = String::new();
        let mut children = Vec::new();
        loop {
            if self.is_eof() {
                return Err(format!("unclosed element '<{parent_tag}>'"));
            }
            if self.starts_with("</") {
                self.pos += 2;
                let close_tag = self.read_name();
                self.skip_ws();
                if !self.starts_with(">") {
                    return Err(format!("unclosed end tag '</{close_tag}>'"));
                }
                self.pos += 1;
                if close_tag != parent_tag {
                    return Err(format!(
                        "mismatched closing tag '</{close_tag}>' for '<{parent_tag}>'"
                    ));
                }
                break;
            } else if self.starts_with("<!--") {
                self.pos += 4;
                let Some(end) = self.rest().find("-->") else {
                    return Err("unclosed XML comment".to_owned());
                };
                self.pos += end + 3;
            } else if self.starts_with("<![CDATA[") {
                self.pos += 9;
                let Some(end) = self.rest().find("]]>") else {
                    return Err("unclosed CDATA section".to_owned());
                };
                text.push_str(&self.rest()[..end]);
                self.pos += end + 3;
            } else if self.starts_with("<?") {
                self.pos += 2;
                let Some(end) = self.rest().find("?>") else {
                    return Err("unclosed XML processing instruction".to_owned());
                };
                self.pos += end + 2;
            } else if self.starts_with("<") {
                children.push(self.parse_element(depth + 1)?);
            } else {
                let rest = self.rest();
                let chunk_len = rest.find('<').unwrap_or(rest.len());
                let raw_chunk = &rest[..chunk_len];
                self.pos += chunk_len;
                let unescaped = unescape_xml_entities(raw_chunk)?;
                if !unescaped.trim().is_empty() || !text.is_empty() {
                    text.push_str(&unescaped);
                }
            }
        }
        Ok((text.trim().to_owned(), children))
    }

    fn read_name(&mut self) -> String {
        let rest = self.rest();
        let mut len = 0usize;
        for (idx, ch) in rest.char_indices() {
            let valid = ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | ':' | '.');
            if !valid {
                break;
            }
            len = idx + ch.len_utf8();
        }
        let name = rest[..len].to_owned();
        self.pos += len;
        name
    }

    fn read_quoted_value(&mut self) -> Result<String, String> {
        let quote = self
            .rest()
            .chars()
            .next()
            .filter(|&c| c == '"' || c == '\'')
            .ok_or_else(|| format!("expected quoted attribute value at byte {}", self.pos))?;
        self.pos += 1;
        let Some(end) = self.rest().find(quote) else {
            return Err("unterminated attribute value".to_owned());
        };
        let raw = &self.rest()[..end];
        self.pos += end + 1;
        unescape_xml_entities(raw)
    }
}

fn unescape_xml_entities(raw: &str) -> Result<String, String> {
    if !raw.contains('&') {
        return Ok(raw.to_owned());
    }
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(amp_idx) = rest.find('&') {
        out.push_str(&rest[..amp_idx]);
        let after_amp = &rest[amp_idx + 1..];
        let Some(semi_idx) = after_amp.find(';') else {
            return Err("unterminated XML entity reference".to_owned());
        };
        let entity = &after_amp[..semi_idx];
        let decoded = decode_single_entity(entity)?;
        out.push(decoded);
        rest = &after_amp[semi_idx + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

fn decode_single_entity(entity: &str) -> Result<char, String> {
    match entity {
        "amp" => Ok('&'),
        "lt" => Ok('<'),
        "gt" => Ok('>'),
        "quot" => Ok('"'),
        "apos" => Ok('\''),
        _ if entity.starts_with("#x") || entity.starts_with("#X") => {
            let code = u32::from_str_radix(&entity[2..], 16)
                .map_err(|_| format!("invalid hex XML character reference '&{entity};'"))?;
            char::from_u32(code)
                .ok_or_else(|| format!("out-of-range XML character reference '&{entity};'"))
        }
        _ if entity.starts_with('#') => {
            let code = entity[1..]
                .parse::<u32>()
                .map_err(|_| format!("invalid decimal XML character reference '&{entity};'"))?;
            char::from_u32(code)
                .ok_or_else(|| format!("out-of-range XML character reference '&{entity};'"))
        }
        _ => Err(format!("unknown XML entity '&{entity};'")),
    }
}

// -- Bundle Scanner & Profile Orchestrator --

#[derive(Clone, Debug)]
struct DeviceTrackRecord {
    model_id: String,
    display_name: String,
    config_key: String,
    matched_existing: bool,
    is_keyboard: bool,
    mapped_bindings: usize,
    mapped_duolink_bindings: usize,
    mapped_settings: usize,
}

struct ScanState<'a> {
    existing: &'a Config,
    app_table: BTreeMap<String, String>,
    staged: Config,
    touched_devices: BTreeSet<String>,
    device_records: BTreeMap<String, DeviceTrackRecord>,
    seen_app_selectors: BTreeSet<String>,
    app_option_flags: ImportedAppOptionFlags,
    total_app_settings: usize,
    skipped_notes: Vec<String>,
}

/// Parse an in-memory [`LegacyOptionsXmlBundle`] and map all settings, per-app
/// profiles, `0x1b04` tasks, and `<fn_link>` `DuoLink` layers into a [`LegacyOptionsImportPlan`].
pub fn scan_legacy_options_bundle(
    bundle: &LegacyOptionsXmlBundle,
    existing_config: &Config,
) -> Result<LegacyOptionsImportPlan, LegacyOptionsImportError> {
    if bundle.is_empty() {
        return Err(LegacyOptionsImportError::EmptyBundle);
    }

    let mut state = ScanState {
        existing: existing_config,
        app_table: builtin_options_app_guids(),
        staged: Config::default(),
        touched_devices: BTreeSet::new(),
        device_records: BTreeMap::new(),
        seen_app_selectors: BTreeSet::new(),
        app_option_flags: ImportedAppOptionFlags::default(),
        total_app_settings: 0,
        skipped_notes: Vec::new(),
    };

    if let Some(options_text) = &bundle.options_xml {
        let root = parse_xml(options_text).map_err(|message| LegacyOptionsImportError::XmlParse {
            file: "options.xml".to_owned(),
            message,
        })?;
        apply_options_xml(&root, &mut state);
    }

    if let Some(apptable_text) = &bundle.apptable_xml {
        let root =
            parse_xml(apptable_text).map_err(|message| LegacyOptionsImportError::XmlParse {
                file: "apptable.xml".to_owned(),
                message,
            })?;
        collect_apptable_entries(&root, &mut state.app_table);
    }

    for (file_label, xml_text) in &bundle.profile_xmls {
        let root = parse_xml(xml_text).map_err(|message| LegacyOptionsImportError::XmlParse {
            file: file_label.clone(),
            message,
        })?;
        // A profile XML may also embed `<apptable>` / `<applications>` headers.
        collect_apptable_entries(&root, &mut state.app_table);
        process_profile_document(file_label, &root, &mut state);
    }

    Ok(finalize_import_plan(state))
}

fn finalize_import_plan(mut state: ScanState<'_>) -> LegacyOptionsImportPlan {
    let total_duolink_bindings: usize = state
        .device_records
        .values()
        .map(|r| r.mapped_duolink_bindings)
        .sum();

    // When any DuoLink (`<fn_link>`) binding was imported across the bundle,
    // automatically enable `fn_triggers_mx_shift = true` on every imported keyboard.
    if total_duolink_bindings > 0 {
        for rec in state.device_records.values_mut() {
            if rec.is_keyboard {
                let dev_cfg = state
                    .staged
                    .devices
                    .entry(rec.config_key.clone())
                    .or_default();
                if !dev_cfg.fn_triggers_mx_shift {
                    dev_cfg.fn_triggers_mx_shift = true;
                    rec.mapped_settings += 1;
                    state.touched_devices.insert(rec.config_key.clone());
                }
            }
        }
    }

    let mut devices = Vec::with_capacity(state.device_records.len());
    let mut total_bindings = 0usize;
    let mut total_device_settings = 0usize;
    for rec in state.device_records.into_values() {
        if rec.mapped_bindings == 0
            && rec.mapped_duolink_bindings == 0
            && rec.mapped_settings == 0
            && !rec.matched_existing
        {
            continue;
        }
        total_bindings += rec.mapped_bindings;
        total_device_settings += rec.mapped_settings;
        devices.push(LegacyImportedDeviceSummary {
            model_id: rec.model_id,
            display_name: rec.display_name,
            target_config_key: rec.config_key,
            matched_existing_device: rec.matched_existing,
            is_keyboard: rec.is_keyboard,
            mapped_bindings: rec.mapped_bindings,
            mapped_duolink_bindings: rec.mapped_duolink_bindings,
            mapped_settings: rec.mapped_settings,
        });
    }

    state.skipped_notes.sort();
    state.skipped_notes.dedup();

    LegacyOptionsImportPlan {
        report: LegacyOptionsImportReport {
            devices,
            total_bindings,
            total_duolink_bindings,
            total_app_profiles: state.seen_app_selectors.len(),
            total_device_settings,
            total_app_settings: state.total_app_settings,
            skipped_notes: state.skipped_notes,
        },
        staged_config: state.staged,
        touched_devices: state.touched_devices,
        app_option_flags: state.app_option_flags,
    }
}

// -- `options.xml` & `apptable.xml` Mapping --

fn apply_options_xml(node: &XmlNode, state: &mut ScanState<'_>) {
    if (node.is_tag("useroption") || node.is_tag("option"))
        && let (Some(name), Some(val_str)) = (
            node.attr_any(&["name", "id", "key"]),
            node.attr_any(&["value", "enabled", "val"]),
        )
        && let Some(enabled) = parse_legacy_bool(val_str)
    {
        match name {
            n if n.eq_ignore_ascii_case("showLowBatteryNotifications") => {
                state.staged.app_settings.low_battery_notifications = enabled;
                if enabled {
                    state.staged.app_settings.battery_alerts =
                        BatteryAlertSettings::options_plus_preset();
                }
                state.app_option_flags.low_battery_notifications = true;
                state.total_app_settings += 1;
            }
            n if n.eq_ignore_ascii_case("showLockNotifications") => {
                state.staged.app_settings.lock_key_notifications = enabled;
                state.app_option_flags.lock_key_notifications = true;
                state.total_app_settings += 1;
            }
            n if n.eq_ignore_ascii_case("showBacklightingAdjustments") => {
                state.staged.app_settings.popup_events.backlight = enabled;
                state.app_option_flags.backlight_popup = true;
                state.total_app_settings += 1;
            }
            n if n.eq_ignore_ascii_case("showMicMuteNotifications") => {
                state.staged.app_settings.popup_events.mic_mute = enabled;
                state.app_option_flags.mic_mute_popup = true;
                state.total_app_settings += 1;
            }
            _ => {}
        }
    }
    for child in node.children() {
        apply_options_xml(child, state);
    }
}

fn builtin_options_app_guids() -> BTreeMap<String, String> {
    // Official Logitech Options GUID catalog from `migration/device_app_table_win.json`.
    const WELL_KNOWN: &[(&str, &str)] = &[
        ("dfbaf1b7-a4fe-4f9c-9806-c332d47e9224", "exe:msedge.exe"),
        ("26f0bda7-21d1-43a0-8a5a-b2b7ceb8ba1f", "exe:msedge.exe"),
        ("26f0bda7-7562-4c58-8a25-ddb00e9ebabd", "exe:chrome.exe"),
        ("3a1386c9-926f-4e5a-97b9-7d500db06f51", "exe:Zoom.exe"),
        ("190ff3c4-36ad-41e6-a0b7-47c25f182ece", "exe:ms-teams.exe"),
        ("4caa44eb-cdf0-4ecd-b823-38b28187e59a", "exe:EXCEL.EXE"),
        ("ca7c0911-fbf7-4e87-9c23-25987358303b", "exe:WINWORD.EXE"),
        ("abc9594a-1092-4a3a-8a1d-d05e602a10b8", "exe:POWERPNT.EXE"),
        ("b230b36c-c624-40e3-a120-5486fdf4df0e", "exe:Photoshop.exe"),
        (
            "5a41d08c-ea91-4958-8543-8721072c6924",
            "exe:Adobe Premiere Pro.exe",
        ),
        (
            "74350dfc-af50-4c6d-a794-713241725690",
            "exe:Illustrator.exe",
        ),
        ("847b44c9-a9c5-45f7-927a-a6e1960ad317", "exe:InDesign.exe"),
        ("b230b36c-64c3-4aaf-9b06-e9dca28659e2", "exe:Lightroom.exe"),
        ("5bca6be6-fed8-4423-b509-82de912402ee", "exe:Spotify.exe"),
        ("c2bc3dda-9b95-4c59-a3e7-3c3c82c4e372", "exe:WeChat.exe"),
        ("5a95685e-b8ac-46d9-9e58-8683e4c3ecb1", "exe:WeChat.exe"),
    ];
    WELL_KNOWN
        .iter()
        .map(|(guid, sel)| ((*guid).to_owned(), (*sel).to_owned()))
        .collect()
}

fn normalize_guid_key(raw: &str) -> String {
    raw.trim()
        .trim_start_matches('{')
        .trim_end_matches('}')
        .to_ascii_lowercase()
}

fn collect_apptable_entries(node: &XmlNode, app_table: &mut BTreeMap<String, String>) {
    if node.is_tag("application") || node.is_tag("app") || node.is_tag("appentry") {
        let guid = node
            .attr_any(&["id", "guid", "optionsguid", "appid", "profileid"])
            .or_else(|| {
                node.child("guid")
                    .or_else(|| node.child("id"))
                    .map(XmlNode::text)
                    .filter(|s| !s.is_empty())
            });
        let exe_path = node
            .attr_any(&["path", "exepath", "executable", "exe", "apppath", "name"])
            .or_else(|| {
                node.child("path")
                    .or_else(|| node.child("exepath"))
                    .or_else(|| node.child("executable"))
                    .or_else(|| node.child("name"))
                    .map(XmlNode::text)
                    .filter(|s| !s.is_empty())
            });
        if let (Some(g), Some(p)) = (guid, exe_path) {
            let norm_guid = normalize_guid_key(g);
            if !norm_guid.is_empty() && !is_default_profile_token(&norm_guid) {
                app_table.insert(norm_guid, normalize_imported_app_selector(p));
            }
        }
    }
    for child in node.children() {
        collect_apptable_entries(child, app_table);
    }
}

fn is_default_profile_token(token: &str) -> bool {
    let lower = normalize_guid_key(token);
    lower.is_empty()
        || matches!(
            lower.as_str(),
            "default"
                | "global"
                | "all"
                | "all_applications"
                | "profile_name_default"
                | "0"
                | "00000000-0000-0000-0000-000000000000"
        )
}

fn resolve_profile_app_selector(
    profile_node: &XmlNode,
    app_table: &BTreeMap<String, String>,
) -> Option<String> {
    if profile_node
        .attr_any(&["isdefault", "default", "global"])
        .and_then(parse_legacy_bool)
        == Some(true)
    {
        return None;
    }
    if let Some(direct_path) =
        profile_node.attr_any(&["exepath", "path", "executable", "exe", "appname"])
        && !is_default_profile_token(direct_path)
    {
        let norm_key = normalize_guid_key(direct_path);
        if let Some(mapped) = app_table.get(&norm_key) {
            return Some(mapped.clone());
        }
        return Some(normalize_imported_app_selector(direct_path));
    }
    let id_token = profile_node.attr_any(&["appid", "guid", "applicationid", "id", "name"])?;
    if is_default_profile_token(id_token) {
        return None;
    }
    let norm_guid = normalize_guid_key(id_token);
    if let Some(mapped) = app_table.get(&norm_guid) {
        return Some(mapped.clone());
    }
    // Skip raw unmapped UUIDs without a matching apptable entry unless they name an executable.
    if looks_like_bare_uuid(&norm_guid) {
        return None;
    }
    Some(normalize_imported_app_selector(id_token))
}

fn looks_like_bare_uuid(s: &str) -> bool {
    s.len() == 36
        && s.bytes()
            .enumerate()
            .all(|(i, b)| matches!(i, 8 | 13 | 18 | 23) && b == b'-' || b.is_ascii_hexdigit())
}

// -- Profile & Device Tree Traversal --

fn process_profile_document(file_label: &str, root: &XmlNode, state: &mut ScanState<'_>) {
    let file_stem = file_stem_hint(file_label);
    let file_app_hint = resolve_filename_app_hint(file_label, &state.app_table);
    walk_xml_context(root, file_stem, file_app_hint.as_deref(), state);
}

fn file_stem_hint(file_label: &str) -> Option<&str> {
    let base = file_label.rsplit(['/', '\\']).next().unwrap_or(file_label);
    let stem = base
        .rsplit_once('.')
        .map_or(base, |(s, _)| s)
        .trim();
    (!stem.is_empty()).then_some(stem)
}

fn resolve_filename_app_hint(
    file_label: &str,
    app_table: &BTreeMap<String, String>,
) -> Option<String> {
    let lower_label = file_label.to_ascii_lowercase();
    if !lower_label.starts_with("profiles/") && !lower_label.starts_with("profiles\\") {
        return None;
    }
    let stem = file_stem_hint(file_label)?;
    if is_default_profile_token(stem) {
        return None;
    }
    let norm = normalize_guid_key(stem);
    app_table.get(&norm).cloned()
}

fn walk_xml_context(
    node: &XmlNode,
    file_stem: Option<&str>,
    inherited_app: Option<&str>,
    state: &mut ScanState<'_>,
) {
    if node.is_tag("profile") {
        let profile_app = resolve_profile_app_selector(node, &state.app_table)
            .or_else(|| inherited_app.map(str::to_owned));
        if let Some(sel) = &profile_app {
            state.seen_app_selectors.insert(sel.clone());
        }
        for child in node.children() {
            walk_xml_context(child, file_stem, profile_app.as_deref(), state);
        }
        return;
    }

    if node.is_tag("device") {
        process_device_node(node, file_stem, inherited_app, state);
        return;
    }

    for child in node.children() {
        walk_xml_context(child, file_stem, inherited_app, state);
    }
}

fn process_device_node(
    device_node: &XmlNode,
    file_stem: Option<&str>,
    inherited_app: Option<&str>,
    state: &mut ScanState<'_>,
) {
    let raw_model = device_node
        .attr_any(&["modelid", "model", "id", "pid", "wpid", "devicemodel"])
        .or_else(|| {
            file_stem.filter(|s| {
                s.trim_start_matches("0x")
                    .chars()
                    .all(|c| c.is_ascii_hexdigit() || c == '_')
            })
        })
        .unwrap_or("unknown");
    let serial = device_node.attr_any(&["serial", "serialnumber", "sn"]);
    let unit_id = device_node.attr_any(&["unitid", "uid", "unit_id"]);
    let xml_name = device_node.attr_any(&["name", "displayname", "productname"]);

    let dev_key = ensure_device_record(raw_model, serial, unit_id, xml_name, device_node, state);

    // Device-level boolean attributes (`swapButtons`, `leftRightSwap`, `fnInversion`).
    apply_inline_device_attributes(device_node, &dev_key, inherited_app, state);

    for child in device_node.children() {
        if child.is_tag("profile") {
            let sub_app = resolve_profile_app_selector(child, &state.app_table)
                .or_else(|| inherited_app.map(str::to_owned));
            if let Some(sel) = &sub_app {
                state.seen_app_selectors.insert(sel.clone());
            }
            apply_device_body(child, &dev_key, sub_app.as_deref(), state);
        } else if child.is_tag("profiles") {
            for prof in child.children() {
                if prof.is_tag("profile") {
                    let sub_app = resolve_profile_app_selector(prof, &state.app_table)
                        .or_else(|| inherited_app.map(str::to_owned));
                    if let Some(sel) = &sub_app {
                        state.seen_app_selectors.insert(sel.clone());
                    }
                    apply_device_body(prof, &dev_key, sub_app.as_deref(), state);
                }
            }
        } else {
            apply_device_section_child(child, &dev_key, inherited_app, state);
        }
    }
}

fn apply_device_body(
    container: &XmlNode,
    dev_key: &str,
    app_selector: Option<&str>,
    state: &mut ScanState<'_>,
) {
    apply_inline_device_attributes(container, dev_key, app_selector, state);
    for child in container.children() {
        apply_device_section_child(child, dev_key, app_selector, state);
    }
}

// -- Target `Config.devices` Key Resolution --

fn normalize_hex_model_id(raw: &str) -> String {
    let base = raw.trim().split('_').next().unwrap_or(raw).trim();
    let no_prefix = base
        .strip_prefix("0x")
        .or_else(|| base.strip_prefix("0X"))
        .unwrap_or(base);
    let trimmed = no_prefix.trim_start_matches('0');
    if trimmed.is_empty() {
        "0".to_owned()
    } else {
        trimmed.to_ascii_lowercase()
    }
}

fn ensure_device_record(
    raw_model: &str,
    serial: Option<&str>,
    unit_id: Option<&str>,
    xml_name: Option<&str>,
    device_node: &XmlNode,
    state: &mut ScanState<'_>,
) -> String {
    let norm_model = normalize_hex_model_id(raw_model);
    let descriptor = legacy_options::find_by_options_model_id(&norm_model);
    let (config_key, matched_existing, resolved_name, existing_is_kb) =
        resolve_legacy_device_target(
            state.existing,
            &norm_model,
            serial,
            unit_id,
            xml_name,
            descriptor,
        );

    let inferred_kb = existing_is_kb
        .or_else(|| descriptor.map(|d| d.kind == LegacyDeviceKind::Keyboard))
        .unwrap_or_else(|| detect_keyboard_from_xml(&norm_model, device_node));

    state
        .device_records
        .entry(config_key.clone())
        .and_modify(|rec| {
            rec.is_keyboard |= inferred_kb;
            if rec.model_id == "0" || rec.model_id == "unknown" {
                rec.model_id.clone_from(&norm_model);
            }
        })
        .or_insert_with(|| DeviceTrackRecord {
            model_id: norm_model,
            display_name: resolved_name,
            config_key: config_key.clone(),
            matched_existing,
            is_keyboard: inferred_kb,
            mapped_bindings: 0,
            mapped_duolink_bindings: 0,
            mapped_settings: 0,
        });
    config_key
}

fn detect_keyboard_from_xml(norm_model: &str, node: &XmlNode) -> bool {
    if node
        .attr_any(&["type", "devicetype", "kind"])
        .is_some_and(|t| t.eq_ignore_ascii_case("keyboard"))
    {
        return true;
    }
    if norm_model.len() == 5
        && (norm_model.starts_with("6b3") || norm_model.starts_with("2b3"))
    {
        return true;
    }
    has_keyboard_only_feature(node)
}

fn has_keyboard_only_feature(node: &XmlNode) -> bool {
    if let Some(fid) = parse_feature_node_id(node)
        && matches!(fid, 0x40a0 | 0x40a2 | 0x40a3 | 0x4301 | 0x4521 | 0x4600)
    {
        return true;
    }
    node.children().iter().any(has_keyboard_only_feature)
}

fn resolve_legacy_device_target(
    existing: &Config,
    norm_model: &str,
    serial: Option<&str>,
    unit_id: Option<&str>,
    xml_name: Option<&str>,
    descriptor: Option<&'static legacy_options::LegacyOptionsDescriptor>,
) -> (String, bool, String, Option<bool>) {
    // 1. Exact serial number match.
    if let Some(sn) = serial.map(str::trim).filter(|s| !s.is_empty()) {
        let lower_key = format!("serial:{}", sn.to_ascii_lowercase());
        let exact_key = format!("serial:{sn}");
        for candidate in [&lower_key, &exact_key] {
            if let Some(dev) = existing.devices.get(candidate) {
                return matched_device_tuple(candidate, dev, norm_model, xml_name, descriptor);
            }
        }
    }

    // 2. Exact unit_id match (`unit:<8-hex>`).
    if let Some(clean_uid) = unit_id.and_then(normalize_unit_id_hex) {
        let unit_key = format!("unit:{clean_uid}");
        if let Some(dev) = existing.devices.get(&unit_key) {
            return matched_device_tuple(&unit_key, dev, norm_model, xml_name, descriptor);
        }
    }

    // 3. Match existing `DeviceIdentity` via `registry_model_id`, `model_info`, or legacy PIDs.
    let pid_tail = norm_model
        .get(norm_model.len().saturating_sub(4)..)
        .and_then(|tail| u16::from_str_radix(tail, 16).ok())
        .filter(|&p| p != 0);
    for (key, dev) in &existing.devices {
        let Some(id) = &dev.identity else {
            continue;
        };
        let reg_matches = id.registry_model_id.as_deref().is_some_and(|rm| {
            normalize_hex_model_id(rm) == norm_model
                || descriptor
                    .and_then(|d| d.asset_model_id_hint)
                    .is_some_and(|hint| rm.eq_ignore_ascii_case(hint))
        });
        let model_matches = id.model_info.as_ref().is_some_and(|mi| {
            let mk = normalize_hex_model_id(&mi.model_key());
            mk == norm_model
                || descriptor
                    .and_then(|d| d.asset_model_id_hint)
                    .is_some_and(|hint| mk == normalize_hex_model_id(hint))
                || pid_tail.is_some_and(|pid| mi.model_ids.contains(&pid))
                || descriptor.is_some_and(|d| {
                    mi.model_ids.iter().copied().filter(|&p| p != 0).any(|p| {
                        d.wpids.contains(&p)
                            || d.usb_pids.contains(&p)
                            || d.bluetooth_pids.contains(&p)
                    })
                })
        });
        if reg_matches || model_matches {
            return matched_device_tuple(key, dev, norm_model, xml_name, descriptor);
        }
    }

    // 4. Clean deterministic key for unpaired/offline legacy hardware.
    let fallback_key = if let Some(sn) = serial.map(str::trim).filter(|s| !s.is_empty()) {
        format!("serial:{}", sn.to_ascii_lowercase())
    } else if let Some(clean_uid) = unit_id.and_then(normalize_unit_id_hex) {
        format!("unit:{clean_uid}")
    } else if let Some(desc) = descriptor
        .filter(|d| d.protocol == legacy_options::LegacyProtocolFamily::UsbHidOnly)
        && let Some(&pid) = desc.usb_pids.first()
    {
        let (usage_page, usage_id) = if desc.kind == legacy_options::LegacyDeviceKind::Keyboard {
            (0x0001_u16, 0x0006_u16)
        } else {
            (0x0001_u16, 0x0002_u16)
        };
        format!("raw:046d:{pid:04x}:{usage_page:04x}:{usage_id:04x}:stable:{pid:04x}")
    } else {
        format!("model:{norm_model}")
    };
    let display_name = xml_name
        .map(str::to_owned)
        .or_else(|| descriptor.map(|d| d.canonical_name.to_owned()))
        .unwrap_or_else(|| format!("Logitech Device ({norm_model})"));
    (fallback_key, false, display_name, None)
}

fn matched_device_tuple(
    key: &str,
    dev: &DeviceConfig,
    norm_model: &str,
    xml_name: Option<&str>,
    descriptor: Option<&'static legacy_options::LegacyOptionsDescriptor>,
) -> (String, bool, String, Option<bool>) {
    let name = dev
        .custom_name
        .clone()
        .or_else(|| dev.identity.as_ref().map(|i| i.display_name.clone()))
        .or_else(|| xml_name.map(str::to_owned))
        .or_else(|| descriptor.map(|d| d.canonical_name.to_owned()))
        .unwrap_or_else(|| format!("Logitech Device ({norm_model})"));
    let is_kb = dev.identity.as_ref().map(|i| i.kind.is_keyboard_family());
    (key.to_owned(), true, name, is_kb)
}

fn normalize_unit_id_hex(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let hex = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        .unwrap_or(trimmed);
    if hex.len() == 8
        && hex.bytes().all(|b| b.is_ascii_hexdigit())
        && hex != "00000000"
    {
        Some(hex.to_ascii_lowercase())
    } else {
        None
    }
}

// -- Per-Device Feature & Control Dispatch --

fn apply_inline_device_attributes(
    node: &XmlNode,
    dev_key: &str,
    app_selector: Option<&str>,
    state: &mut ScanState<'_>,
) {
    if app_selector.is_none() {
        if let Some(swap) = node
            .attr_any(&["swapbuttons", "leftrightswap", "buttonswap", "swap_left_right"])
            .and_then(parse_legacy_bool)
        {
            let dev_cfg = state.staged.devices.entry(dev_key.to_owned()).or_default();
            dev_cfg.swap_left_right = swap;
            record_setting_hit(state, dev_key);
        }
        if let Some(fn_inv) = node
            .attr_any(&["fninversion", "fn_inversion", "fnlock", "fn_lock"])
            .and_then(parse_legacy_bool)
        {
            let dev_cfg = state.staged.devices.entry(dev_key.to_owned()).or_default();
            dev_cfg.fn_lock = Some(fn_inv);
            record_setting_hit(state, dev_key);
        }
    }
}

fn apply_device_section_child(
    node: &XmlNode,
    dev_key: &str,
    app_selector: Option<&str>,
    state: &mut ScanState<'_>,
) {
    if node.is_tag("controlids") || node.is_tag("controls") {
        for ctrl in node.children() {
            apply_control_node(ctrl, dev_key, app_selector, state);
        }
        return;
    }
    if node.is_tag("controlid") || node.is_tag("control") {
        apply_control_node(node, dev_key, app_selector, state);
        return;
    }
    if node.is_tag("gestureids") || node.is_tag("gestures") {
        apply_gestures_section(node, dev_key, app_selector, state);
        return;
    }
    if node.is_tag("gesture") {
        apply_single_gesture_node(node, dev_key, app_selector, state);
        return;
    }
    if node.is_tag("appspecificpointscrollsettings") {
        apply_app_specific_point_scroll(node, dev_key, state);
        return;
    }
    if node.is_tag("swapbuttons") || node.is_tag("leftrightswap") {
        apply_button_swap_node(node, dev_key, app_selector, state);
        return;
    }
    if node.is_tag("fninversion") {
        apply_fn_inversion_node(node, dev_key, app_selector, state);
        return;
    }
    if node.is_tag("disablekeys") {
        apply_disable_keys_node(node, dev_key, app_selector, state);
        return;
    }
    if node.is_tag("crown") {
        apply_crown_node(node, dev_key, app_selector, state);
        return;
    }
    if let Some(fid) = parse_feature_node_id(node) {
        apply_feature_by_id(fid, node, dev_key, app_selector, state);
        return;
    }
    if node.is_tag("features") {
        for feat in node.children() {
            apply_device_section_child(feat, dev_key, app_selector, state);
        }
    }
}

fn parse_feature_node_id(node: &XmlNode) -> Option<u16> {
    if node.is_tag("feature") {
        return node
            .attr_any(&["id", "featureid", "fid"])
            .and_then(parse_u16_auto);
    }
    let lower = node.tag().to_ascii_lowercase();
    if let Some(hex_suffix) = lower.strip_prefix("feature0x") {
        return u16::from_str_radix(hex_suffix, 16).ok();
    }
    if let Some(rest) = lower.strip_prefix("feature")
        && !rest.is_empty()
        && rest != "s"
    {
        return parse_u16_auto(rest);
    }
    match lower.as_str() {
        "dpi" | "adjustable_dpi" => Some(0x2201),
        "pointerspeed" | "pointer_speed" => Some(0x2205),
        "smartshift" => Some(0x2110),
        "hireswheel" | "scroll" | "scrollwheel" => Some(0x2121),
        "thumbwheel" => Some(0x2150),
        "touchpad" => Some(0x6501),
        _ => None,
    }
}

fn apply_feature_by_id(
    fid: u16,
    node: &XmlNode,
    dev_key: &str,
    app_selector: Option<&str>,
    state: &mut ScanState<'_>,
) {
    match fid {
        0x1b04 => {
            for child in node.children() {
                if child.is_tag("controlids") || child.is_tag("controls") {
                    for ctrl in child.children() {
                        apply_control_node(ctrl, dev_key, app_selector, state);
                    }
                } else {
                    apply_control_node(child, dev_key, app_selector, state);
                }
            }
        }
        0x2201 | 0x2202 | 0x2205 => apply_dpi_or_pointer_speed(fid, node, dev_key, app_selector, state),
        0x2110 | 0x2111 => apply_smartshift_node(node, dev_key, app_selector, state),
        0x2120 | 0x2121 => apply_hires_wheel_node(node, dev_key, app_selector, state),
        0x2150 => apply_thumbwheel_feature_node(node, dev_key, app_selector, state),
        0x6010 | 0x6011 | 0x6020 | 0x6100 | 0x6501 => {
            apply_gestures_section(node, dev_key, app_selector, state);
        }
        0x2001 | 0x2005 => apply_button_swap_node(node, dev_key, app_selector, state),
        0x40a0 | 0x40a2 | 0x40a3 => apply_fn_inversion_node(node, dev_key, app_selector, state),
        0x4521 => apply_disable_keys_node(node, dev_key, app_selector, state),
        0x4600 => apply_crown_node(node, dev_key, app_selector, state),
        _ => {}
    }
}

fn record_binding_hit(state: &mut ScanState<'_>, dev_key: &str) {
    state.touched_devices.insert(dev_key.to_owned());
    if let Some(rec) = state.device_records.get_mut(dev_key) {
        rec.mapped_bindings += 1;
    }
}

fn record_duolink_hit(state: &mut ScanState<'_>, dev_key: &str) {
    state.touched_devices.insert(dev_key.to_owned());
    if let Some(rec) = state.device_records.get_mut(dev_key) {
        rec.mapped_duolink_bindings += 1;
    }
}

fn record_setting_hit(state: &mut ScanState<'_>, dev_key: &str) {
    state.touched_devices.insert(dev_key.to_owned());
    if let Some(rec) = state.device_records.get_mut(dev_key) {
        rec.mapped_settings += 1;
    }
}

// -- `0x1b04` CIDs, Tasks, Keystrokes, 5-Way Gestures, and `<fn_link>` DuoLink --

const fn map_legacy_cid_to_button(cid: u16) -> ButtonId {
    match cid {
        0x0050 => ButtonId::LeftClick,
        0x0051 => ButtonId::RightClick,
        0x0052 => ButtonId::MiddleClick,
        0x0053 | 0x0054 | 0x00bd | 0x00ce => ButtonId::Back,
        0x0056 | 0x0057 | 0x00cf => ButtonId::Forward,
        0x005b => ButtonId::WheelTiltLeft,
        0x005d => ButtonId::WheelTiltRight,
        0x00c3 | 0x00cc | 0x00d0 | 0x00d7 => ButtonId::GestureButton,
        0x00c4 | 0x00ed | 0x00fd => ButtonId::DpiToggle,
        0x01a0 => ButtonId::HapticPanel,
        other => ButtonId::Control(Cid::new(other)),
    }
}

fn apply_control_node(
    node: &XmlNode,
    dev_key: &str,
    app_selector: Option<&str>,
    state: &mut ScanState<'_>,
) {
    if !node.is_tag("controlid") && !node.is_tag("control") {
        return;
    }
    let Some(cid) = node.attr_any(&["id", "cid", "controlid"]).and_then(parse_u16_auto) else {
        return;
    };

    // Classic Options `<control id="0x00d7">` (`fn_link`): DuoLink free-hand `Fn` motion gestures.
    if cid == 0x00d7 && apply_duolink_freehand_control_node(node, dev_key, app_selector, state) {
        return;
    }

    let button = map_legacy_cid_to_button(cid);

    let has_normal_assignment = node.attr_any(&["taskid", "task", "actiongroup"]).is_some()
        || node.child("actions").is_some()
        || node.child("gesture").is_some();

    if has_normal_assignment {
        if let Some(binding) = map_node_to_binding(node) {
            let dev_cfg = state.staged.devices.entry(dev_key.to_owned()).or_default();
            if let Some(app_sel) = app_selector {
                dev_cfg
                    .per_app_bindings
                    .entry(app_sel.to_owned())
                    .or_default()
                    .insert(button, binding);
            } else {
                dev_cfg.bindings.insert(button, binding);
            }
            record_binding_hit(state, dev_key);
        } else if let Some(raw_tid) = node.attr_any(&["taskid", "task"]) {
            state
                .skipped_notes
                .push(format!("Skipped unmapped legacy task '{raw_tid}' on CID {cid:#06x}"));
        }
    }

    // `<fn_link>` DuoLink layer -> `MX-Shift` (`gshift_bindings` or `gshift_gesture_bindings`).
    if app_selector.is_none() {
        for child in node.children() {
            if child.is_tag("fn_link") || child.is_tag("fnlink") || child.is_tag("duolink") {
                apply_duolink_control(child, button, dev_key, state);
            }
        }
    }
}

fn apply_duolink_freehand_control_node(
    node: &XmlNode,
    dev_key: &str,
    app_selector: Option<&str>,
    state: &mut ScanState<'_>,
) -> bool {
    let mut imported_any = false;
    for child in node.children() {
        if (child.is_tag("fn_link") || child.is_tag("fnlink") || child.is_tag("duolink"))
            && let Some(Binding::Gesture(mut gmap)) = map_node_to_binding(child)
        {
            if gmap.get(&GestureDirection::Click) == Some(&Action::None) {
                gmap.remove(&GestureDirection::Click);
            }
            if !gmap.is_empty() {
                store_freehand_fn_gestures(state, dev_key, app_selector, gmap);
                imported_any = true;
            }
        }
    }
    if !imported_any
        && let Some(Binding::Gesture(mut gmap)) = map_node_to_binding(node)
    {
        if gmap.get(&GestureDirection::Click) == Some(&Action::None) {
            gmap.remove(&GestureDirection::Click);
        }
        if !gmap.is_empty() {
            store_freehand_fn_gestures(state, dev_key, app_selector, gmap);
            imported_any = true;
        }
    }
    imported_any
}

fn store_freehand_fn_gestures(
    state: &mut ScanState<'_>,
    dev_key: &str,
    app_selector: Option<&str>,
    gestures: BTreeMap<GestureDirection, Action>,
) {
    let dev_cfg = state.staged.devices.entry(dev_key.to_owned()).or_default();
    if let Some(app_sel) = app_selector {
        dev_cfg
            .per_app_fn_freehand_gestures
            .entry(app_sel.to_owned())
            .or_default()
            .extend(gestures);
    } else {
        dev_cfg.fn_freehand_gestures.extend(gestures);
    }
    record_duolink_hit(state, dev_key);
}

fn apply_duolink_control(
    fn_node: &XmlNode,
    button: ButtonId,
    dev_key: &str,
    state: &mut ScanState<'_>,
) {
    let Some(binding) = map_node_to_binding(fn_node) else {
        return;
    };
    let dev_cfg = state.staged.devices.entry(dev_key.to_owned()).or_default();
    match binding {
        Binding::Gesture(gesture_map) if !gesture_map.is_empty() => {
            dev_cfg.gshift_gesture_bindings.insert(button, gesture_map);
            record_duolink_hit(state, dev_key);
        }
        other => {
            let act = flatten_binding_for_app_overlay(other);
            dev_cfg.gshift_bindings.insert(button, act);
            record_duolink_hit(state, dev_key);
        }
    }
}

fn flatten_binding_for_app_overlay(binding: Binding) -> Action {
    match binding {
        Binding::Single(a) => a,
        Binding::LongPress(lp) => lp.short().clone(),
        Binding::WheelHold(wh) => wh.click().clone(),
        Binding::Gesture(mut g) => g.remove(&GestureDirection::Click).unwrap_or(Action::None),
    }
}

fn map_node_to_binding(node: &XmlNode) -> Option<Binding> {
    if let Some(gesture_map) = extract_explicit_gesture_directions(node)
        && !gesture_map.is_empty()
    {
        return Some(Binding::Gesture(gesture_map));
    }

    let raw_task = node.attr_any(&["taskid", "task"]);
    let task_id = raw_task.and_then(parse_u32_auto);

    let has_gesture_group_attr = node
        .attr_any(&["actiongroup", "gesture", "selectedgesturecard"])
        .is_some();
    let is_gesture_task = has_gesture_group_attr
        || matches!(
            task_id,
            Some(
                0x9c
                    | 0xa8
                    | 0xa9
                    | 0xad
                    | 0x1_0013
                    | 0x1_0019
                    | 0x1_0020
                    | 0x1_002c
                    | 0x1_0030
                    | 0x1_0035
                    | 0x1_0038
                    | 0x1_0047
                    | 0x1_0056
                    | 0x1_0200
            )
        );
    if is_gesture_task && let Some(preset_map) = map_preset_gesture_group(node, task_id) {
        return Some(Binding::Gesture(preset_map));
    }

    map_node_to_single_action(node, task_id).map(Binding::Single)
}

fn extract_explicit_gesture_directions(
    node: &XmlNode,
) -> Option<BTreeMap<GestureDirection, Action>> {
    let mut map = BTreeMap::new();

    // Form 1: `<actions><action id="up" taskid="..."/></actions>` or `<gesture>` child.
    for container in [node.child("actions"), node.child("gesture"), Some(node)]
        .into_iter()
        .flatten()
    {
        for child in container.children() {
            if !child.is_tag("action") && !child.is_tag("direction") {
                continue;
            }
            let Some(dir_str) = child.attr_any(&["id", "direction", "dir", "name"]) else {
                continue;
            };
            let Some(dir) = parse_gesture_direction_name(dir_str) else {
                continue;
            };
            let sub_tid = child.attr_any(&["taskid", "task"]).and_then(parse_u32_auto);
            if let Some(act) = map_node_to_single_action(child, sub_tid) {
                map.insert(dir, act);
            }
        }
    }

    // Form 2: Direct direction attributes `click="0x04" up="0x01" down="0x02" ...` or child tags `<up .../>`.
    for (name, dir) in [
        ("click", GestureDirection::Click),
        ("press", GestureDirection::Click),
        ("up", GestureDirection::Up),
        ("down", GestureDirection::Down),
        ("left", GestureDirection::Left),
        ("right", GestureDirection::Right),
    ] {
        if let std::collections::btree_map::Entry::Vacant(entry) = map.entry(dir) {
            if let Some(dir_child) = node.child(name) {
                let sub_tid = dir_child
                    .attr_any(&["taskid", "task"])
                    .and_then(parse_u32_auto);
                if let Some(act) = map_node_to_single_action(dir_child, sub_tid) {
                    entry.insert(act);
                }
            } else if let Some(attr_val) = node.attr(name)
                && let Some(tid) = parse_u32_auto(attr_val)
                && let Some(act) = map_static_task_id(tid)
            {
                entry.insert(act);
            }
        }
    }

    (!map.is_empty()).then_some(map)
}

fn parse_gesture_direction_name(raw: &str) -> Option<GestureDirection> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "click" | "press" | "tap" | "center" => Some(GestureDirection::Click),
        "up" | "north" => Some(GestureDirection::Up),
        "down" | "south" => Some(GestureDirection::Down),
        "left" | "west" => Some(GestureDirection::Left),
        "right" | "east" => Some(GestureDirection::Right),
        _ => None,
    }
}

fn map_preset_gesture_group(
    node: &XmlNode,
    task_id: Option<u32>,
) -> Option<BTreeMap<GestureDirection, Action>> {
    let group = node
        .attr_any(&["actiongroup", "gesture", "selectedgesturecard"])
        .unwrap_or("")
        .to_ascii_lowercase();

    match (group.as_str(), task_id) {
        ("fn_virtualdesktop", _) | (_, Some(0x1_0056)) => Some(BTreeMap::from([
            (GestureDirection::Click, Action::None),
            (GestureDirection::Up, Action::MissionControl),
            (GestureDirection::Down, Action::ShowDesktop),
            (GestureDirection::Left, Action::NextDesktop),
            (GestureDirection::Right, Action::PreviousDesktop),
        ])),
        ("virtualdesktop" | "virtual_desktops", _)
        | (_, Some(0x1_0047 | 0xa8 | 0xa9 | 0xad | 0x9c | 0x1_002c)) => {
            Some(BTreeMap::from([
                (GestureDirection::Click, Action::MissionControl),
                (GestureDirection::Up, Action::MissionControl),
                (GestureDirection::Down, Action::ShowDesktop),
                (GestureDirection::Left, Action::NextDesktop),
                (GestureDirection::Right, Action::PreviousDesktop),
            ]))
        }
        ("mediagestures" | "media_control", _) | (_, Some(0x1_0030)) => {
            Some(BTreeMap::from([
                (GestureDirection::Click, Action::PlayPause),
                (GestureDirection::Up, Action::VolumeUp),
                (GestureDirection::Down, Action::VolumeDown),
                (GestureDirection::Left, Action::PrevTrack),
                (GestureDirection::Right, Action::NextTrack),
            ]))
        }
        (
            "winarrangement" | "window_management" | "arrange_windows",
            _,
        )
        | (_, Some(0x1_0038)) => Some(BTreeMap::from([
            (GestureDirection::Click, Action::ShowDesktop),
            (GestureDirection::Up, Action::MaximizeWindow),
            (GestureDirection::Down, Action::MinimizeWindow),
            (GestureDirection::Left, Action::SnapWindowLeft),
            (GestureDirection::Right, Action::SnapWindowRight),
        ])),
        (
            "win8nav" | "win8nav2" | "win7nav" | "application_navigation"
            | "duolinkgestureappnavigation",
            _,
        )
        | (_, Some(0x1_0019 | 0x1_0020 | 0x1_0035 | 0x1_0200)) => {
            Some(BTreeMap::from([
                (GestureDirection::Click, Action::MissionControl),
                (GestureDirection::Up, Action::MissionControl),
                (GestureDirection::Down, Action::ShowDesktop),
                (GestureDirection::Left, Action::SwitchApplications),
                (GestureDirection::Right, Action::SwitchApplications),
            ]))
        }
        ("panzoom" | "pan", _) | (_, Some(0x1_0013)) => Some(BTreeMap::from([
            (GestureDirection::Click, Action::MiddleClick),
            (GestureDirection::Up, Action::ScrollUp),
            (GestureDirection::Down, Action::ScrollDown),
            (GestureDirection::Left, Action::HorizontalScrollLeft),
            (GestureDirection::Right, Action::HorizontalScrollRight),
        ])),
        ("zoomrotate" | "zoom_rotate", _) => Some(BTreeMap::from([
            (GestureDirection::Click, Action::ZoomReset),
            (GestureDirection::Up, Action::ZoomIn),
            (GestureDirection::Down, Action::ZoomOut),
        ])),
        ("disabled", _) => Some(BTreeMap::from([
            (GestureDirection::Click, Action::None),
            (GestureDirection::Up, Action::None),
            (GestureDirection::Down, Action::None),
            (GestureDirection::Left, Action::None),
            (GestureDirection::Right, Action::None),
        ])),
        _ => None,
    }
}

fn map_node_to_single_action(node: &XmlNode, task_id: Option<u32>) -> Option<Action> {
    let params = node.child("params").unwrap_or(node);

    if let Some(tid) = task_id {
        match tid {
            // Custom keystroke assignment (`0x10000`, `0x10054`).
            0x1_0000 | 0x1_0054 => {
                return parse_legacy_keystroke(params).or_else(|| parse_legacy_keystroke(node));
            }
            // Bare modifier hold (`0x10039` / `65593`).
            0x1_0039 => {
                return parse_legacy_hold_modifier(params)
                    .or_else(|| parse_legacy_hold_modifier(node));
            }
            // Advanced / modified click (`0x10040` / `65600`).
            0x1_0040 => {
                let src = if params.attrs().is_empty() {
                    node
                } else {
                    params
                };
                return Some(parse_legacy_modified_click(src));
            }
            // Launch application (`0x10004`) and open file/folder (`0x10008`, `0x10009`).
            0x1_0004 | 0x1_0008 | 0x1_0009 => {
                return parse_legacy_open_target(params, false)
                    .or_else(|| parse_legacy_open_target(node, false));
            }
            // Open web URL (`0x1000a`, `0x47`).
            0x1_000a | 0x47 => {
                return parse_legacy_open_target(params, true)
                    .or_else(|| parse_legacy_open_target(node, true));
            }
            // Easy-Switch host switch (`0x10036`).
            0x1_0036 => return Some(parse_legacy_host_switch(params)),
            // Plugin / app-specific task delegates (`0x20000..=0x20004`).
            0x2_0000..=0x2_0004 => {
                if let Some(act) = map_plugin_delegate_task(node, params) {
                    return Some(act);
                }
            }
            other => {
                if let Some(act) = map_static_task_id(other) {
                    return Some(act);
                }
            }
        }
    }

    // Fallback if an element carries direct keystroke, actiongroup, or taskname attributes without a numeric ID.
    if let Some(name) = node
        .attr_any(&["taskname", "command", "actiongroup", "gesture"])
        .or_else(|| params.attr_any(&["taskname", "command", "actiongroup", "gesture"]))
        && let Some(act) = map_named_app_task(name)
    {
        return Some(act);
    }
    parse_legacy_keystroke(params)
}

fn map_static_task_id(tid: u32) -> Option<Action> {
    match tid {
        // Do Nothing / Disabled.
        0x0 | 0x52 | 0x525 | 0x2150 | 0x6501 | 0x1_000e | 0xfffe | 0xffff => Some(Action::None),
        // Mouse clicks.
        0x38 => Some(Action::LeftClick),
        0x20 | 0x39 | 0x98 | 0xb3 => Some(Action::RightClick),
        0x3a => Some(Action::MiddleClick),
        0x1_000c => Some(Action::DoubleClick),
        0x79 | 0xc3 => Some(Action::ContextMenu),
        // Navigation & browser.
        0x3b | 0x3c | 0x99 | 0xab => Some(Action::MouseBack),
        0x3d | 0x3e | 0xac => Some(Action::MouseForward),
        0x3f | 0x1_0011 => Some(Action::HorizontalScrollLeft),
        0x40 | 0x1_0012 => Some(Action::HorizontalScrollRight),
        0x1_0013 => Some(Action::ScrollUp),
        0x1_0014 => Some(Action::ScrollDown),
        0xc5 => Some(Action::NewTab),
        0x08 | 0x96 | 0xd4 | 0xd5 | 0xde => Some(Action::SwitchApplications),
        0xbf | 0x1_0051 | 0x1_0053 => Some(Action::MissionControl),
        0x1c | 0x43 => Some(Action::ShowDesktop),
        0x94 => Some(Action::MinimizeWindow),
        0x1e => Some(Action::MinimizeAllWindows),
        0x1b | 0x95 => Some(Action::MaximizeWindow),
        0x9f => Some(Action::SnapWindowLeft),
        0x10a => Some(Action::SnapWindowRight),
        0x0c => Some(Action::CloseWindow),
        0x93 => Some(Action::MoveWindowNextMonitor),
        0x1_0044 => Some(Action::NextDesktop),
        0x1_0045 => Some(Action::PreviousDesktop),
        0x1_0042 => "Super+Ctrl+D".parse().ok().map(Action::CustomShortcut),
        0x1_0043 => "Super+Ctrl+F4".parse().ok().map(Action::CustomShortcut),
        // Editing & Zoom.
        0x4e => Some(Action::Copy),
        0x51 => Some(Action::Cut),
        0x85 => Some(Action::Paste),
        0x86 | 0x1_0089 => Some(Action::Undo),
        0x8b | 0x1_008a => Some(Action::Redo),
        0x33 => Some(Action::ZoomIn),
        0x35 => Some(Action::ZoomOut),
        0x37 => Some(Action::ZoomReset),
        0x1_0029 => Some(Action::ZoomRotate2D),
        0x1_002a => Some(Action::PanTouch),
        0x1_0087 => Some(Action::PanSpaceDrag),
        // Media, Volume, Mic, Dictation, Emoji, Screen Capture.
        0x01 => Some(Action::VolumeUp),
        0x02 => Some(Action::VolumeDown),
        0x03 => Some(Action::MuteVolume),
        0x04 => Some(Action::PlayPause),
        0x07 => Some(Action::MediaStop),
        0x05 | 0x1_0007 => Some(Action::NextTrack),
        0x06 | 0x1_000b => Some(Action::PrevTrack),
        0xf1 => Some(Action::ToggleMicMute),
        0xd8 => Some(Action::VoiceTyping),
        0xd9..=0xdd | 0x2_2222..=0x2_2227 => Some(Action::EmojiPicker),
        0x9e | 0xdf | 0x9005 => Some(Action::CaptureRegion),
        0x9b | 0x1_0078 => Some(Action::Screenshot),
        // System, Brightness, Backlight, Power, Quick Access.
        0xa4 => Some(Action::BrightnessUp),
        0xa3 => Some(Action::BrightnessDown),
        0xc1 => Some(Action::BacklightLevelDown),
        0xc2 => Some(Action::BacklightLevelUp),
        0x44 => Some(Action::LockScreen),
        0x2f => Some(Action::Sleep),
        0x1_0001 => Some(Action::SignOut),
        0x1_0002 => Some(Action::ShutDown),
        0x1_0003 => Some(Action::Hibernate),
        0x92 => Some(Action::OpenFluentLogi),
        0x0b | 0x0e => Some(Action::OpenDefaultMail),
        0x1d => Some(Action::OpenMediaPlayer),
        0x0a => Some(Action::OpenCalculator),
        0x27 | 0x48 => Some(Action::OpenFileExplorer),
        0x8a => Some(Action::OpenWindowsSettings),
        0x2d | 0x87 | 0xb0 | 0xb1 | 0x1_0055 => Some(Action::WindowsSearch),
        0xba => Some(Action::SwitchInputLanguage),
        0xc0 | 0x1_0052 | 0x1_1052 => Some(Action::NotificationCenter),
        // Editing cluster keys (`235..=240`, `0x9001..=0x9004`).
        0xeb => "Insert".parse().ok().map(Action::CustomShortcut),
        0xec => "Delete".parse().ok().map(Action::CustomShortcut),
        0xed | 0x9003 => "Home".parse().ok().map(Action::CustomShortcut),
        0xee | 0x9004 => "End".parse().ok().map(Action::CustomShortcut),
        0xef | 0x9001 => "PageUp".parse().ok().map(Action::CustomShortcut),
        0xf0 | 0x9002 => "PageDown".parse().ok().map(Action::CustomShortcut),
        // Pointer DPI, Interactive DPI Scrub, Precision Mode, SmartShift, Smooth Scroll.
        0x9a | 0x1_006f | 0x1_0110 => Some(Action::InteractiveDpiControl),
        0xd2 | 0x1_0037 | 0x1_0111 | 0x1_0137 => Some(Action::CycleDpiPresets),
        0xc4 => Some(Action::TogglePrecisionMode),
        0x9d => Some(Action::ToggleSmartShift),
        0x1_0041 => Some(Action::ToggleSmoothScroll),
        _ => None,
    }
}

fn map_plugin_delegate_task(node: &XmlNode, params: &XmlNode) -> Option<Action> {
    if let Some(name) = node
        .attr_any(&["taskname", "displayid", "name"])
        .or_else(|| params.attr_any(&["taskname", "displayid", "name"]))
        && let Some(act) = map_named_app_task(name)
    {
        return Some(act);
    }
    if let Some(inner_tid) = params
        .attr_any(&["taskid", "task"])
        .and_then(parse_u32_auto)
        .filter(|&id| !matches!(id, 0x2_0000..=0x2_0004))
    {
        return map_static_task_id(inner_tid);
    }
    parse_legacy_keystroke(params)
}

fn map_named_app_task(name: &str) -> Option<Action> {
    match name.trim() {
        "closeTab" => Some(Action::CloseTab),
        "reopenClosedTab" => Some(Action::ReopenTab),
        "nextTab" | "tabNavigationNext" => Some(Action::NextTab),
        "previousTab" | "tabNavigationPrev" => Some(Action::PrevTab),
        "refreshPage" => Some(Action::ReloadPage),
        "newBrowser" => "Ctrl+N".parse().ok().map(Action::CustomShortcut),
        "muteAudio" => Some(Action::ToggleMicMute),
        "save" => Some(Action::Save),
        "find" => Some(Action::Find),
        "brushSizeUp" => Some(Action::BrushSizeUp),
        "brushSizeDown" => Some(Action::BrushSizeDown),
        "zoomIn" => Some(Action::ZoomIn),
        "zoomOut" => Some(Action::ZoomOut),
        "zoomToFitScreen" => Some(Action::ZoomReset),
        "middleButton" | "pan" => Some(Action::MiddleClick),
        "undo2" => Some(Action::Undo),
        "redo" => Some(Action::Redo),
        "pageUp" => "PageUp".parse().ok().map(Action::CustomShortcut),
        "pageDown" => "PageDown".parse().ok().map(Action::CustomShortcut),
        "print" => "Ctrl+P".parse().ok().map(Action::CustomShortcut),
        "deleteSelection" => "Delete".parse().ok().map(Action::CustomShortcut),
        "startPausePlayback" => "Space".parse().ok().map(Action::CustomShortcut),
        "screenCaptureWeChat" => Some(Action::CaptureRegion),
        "dpishift" | "dpi_shift" | "interactiveDpi" | "interactive_dpi" => {
            Some(Action::InteractiveDpiControl)
        }
        "minimizeAll" | "minimizeAllWindows" => Some(Action::MinimizeAllWindows),
        _ => None,
    }
}

fn parse_legacy_modifiers(node: &XmlNode, right_prefix: bool) -> Modifiers {
    let mut mods = Modifiers::empty();
    let (ctrl_k, alt_k, shift_k, win_k, cmd_k) = if right_prefix {
        (
            &["rctrl"][..],
            &["ralt"][..],
            &["rshift"][..],
            &["rwin", "rgui"][..],
            &["rcmd"][..],
        )
    } else {
        (
            &["ctrl", "control"][..],
            &["alt", "option"][..],
            &["shift"][..],
            &["win", "gui", "super", "meta"][..],
            &["cmd", "command"][..],
        )
    };

    if node.attr_any(ctrl_k).and_then(parse_legacy_bool) == Some(true) {
        mods |= Modifiers::CONTROL;
    }
    if node.attr_any(alt_k).and_then(parse_legacy_bool) == Some(true) {
        mods |= Modifiers::OPTION;
    }
    if node.attr_any(shift_k).and_then(parse_legacy_bool) == Some(true) {
        mods |= Modifiers::SHIFT;
    }
    if node.attr_any(win_k).and_then(parse_legacy_bool) == Some(true) {
        mods |= Modifiers::SUPER;
    }
    if node.attr_any(cmd_k).and_then(parse_legacy_bool) == Some(true) {
        mods |= Modifiers::COMMAND;
    }
    if !right_prefix
        && let Some(mask) = node
            .attr_any(&["modifiers", "modifier", "mod"])
            .and_then(parse_u32_auto)
    {
        // Legacy Options modifier bitmask: bit 0 = Shift/Ctrl conventions; support standard Win/HID bitmasks:
        // In Options XML: 1=Ctrl, 2=Alt, 4=Shift, 8=Win/Cmd when `modifiers` integer is used.
        if mask & 0x01 != 0 {
            mods |= Modifiers::CONTROL;
        }
        if mask & 0x02 != 0 {
            mods |= Modifiers::OPTION;
        }
        if mask & 0x04 != 0 {
            mods |= Modifiers::SHIFT;
        }
        if mask & 0x08 != 0 {
            mods |= Modifiers::SUPER;
        }
    }
    mods
}

fn parse_legacy_keystroke(node: &XmlNode) -> Option<Action> {
    parse_legacy_key_combo(node, false).map(Action::CustomShortcut)
}

fn parse_legacy_key_combo(node: &XmlNode, right_prefix: bool) -> Option<KeyCombo> {
    // 1. Explicit chord string (`keystroke="Ctrl+Shift+T"`, `shortcut="..."`) or SendKeys `command="^c"`.
    if !right_prefix {
        if let Some(chord_str) = node.attr_any(&["keystroke", "shortcut", "chord"])
            && let Ok(combo) = chord_str.parse::<KeyCombo>()
        {
            return Some(combo);
        }
        if let Some(send_keys) = node.attr_any(&["command", "command10", "command8", "command7"])
            && let Some(combo) = parse_sendkeys_chord(send_keys)
        {
            return Some(combo);
        }
    }

    let mods = parse_legacy_modifiers(node, right_prefix);

    // 2. Direct USB HID usage (`hid="0x17"`, `hidusage="23"`).
    let hid_attrs = if right_prefix {
        &["rhid", "rhidusage"][..]
    } else {
        &["hid", "hidusage", "usage"][..]
    };
    if let Some(hid_code) = node
        .attr_any(hid_attrs)
        .and_then(parse_u32_auto)
        .and_then(|v| u8::try_from(v).ok())
        .filter(|&v| v != 0)
        && let Ok(usage) = KeyboardUsage::try_new(hid_code)
    {
        return Some(KeyCombo::new(mods, usage));
    }

    // 3. Windows Virtual-Key code (`vkey="68"`, `vk="0x44"`, `keycode="..."`).
    let vk_attrs = if right_prefix {
        &["rvkey", "rvk"][..]
    } else {
        &["vkey", "vk", "virtualkey", "keycode"][..]
    };
    if let Some(vk) = node
        .attr_any(vk_attrs)
        .and_then(parse_u32_auto)
        .and_then(|v| u16::try_from(v).ok())
        .filter(|&v| v != 0)
        && let Some(usage) = win_vk_to_keyboard_usage(vk)
    {
        return Some(KeyCombo::new(mods, usage));
    }

    // 4. Symbolic key name (`key="T"`, `keyname="F5"`).
    let key_attrs = if right_prefix {
        &["rkey"][..]
    } else {
        &["key", "keyname"][..]
    };
    if let Some(key_token) = node.attr_any(key_attrs)
        && let Ok(parsed_key) = key_token.parse::<KeyCombo>()
    {
        return Some(KeyCombo::new(mods | parsed_key.modifiers(), parsed_key.key()));
    }

    None
}

fn parse_sendkeys_chord(raw: &str) -> Option<KeyCombo> {
    let mut s = raw.trim();
    if s.is_empty() {
        return None;
    }
    // Handle `{*LEFT}` where modifier sits inside braces.
    if let Some(inner) = s.strip_prefix('{').and_then(|r| r.strip_suffix('}'))
        && inner.starts_with(['^', '+', '%', '*'])
    {
        s = inner;
    }
    let mut mods = Modifiers::empty();
    let mut rest = s;
    while let Some(first) = rest.chars().next() {
        match first {
            '^' => mods |= Modifiers::CONTROL,
            '+' => mods |= Modifiers::SHIFT,
            '%' => mods |= Modifiers::OPTION,
            '*' => mods |= Modifiers::SUPER,
            _ => break,
        }
        rest = &rest[first.len_utf8()..];
    }
    let token = rest
        .strip_prefix('{')
        .and_then(|r| r.strip_suffix('}'))
        .unwrap_or(rest)
        .trim();
    if token.is_empty() {
        return None;
    }
    let base = token.parse::<KeyCombo>().ok()?;
    Some(KeyCombo::new(mods | base.modifiers(), base.key()))
}

fn win_vk_to_keyboard_usage(vk: u16) -> Option<KeyboardUsage> {
    let code: u8 = match vk {
        0x41..=0x5a => 0x04 + u8::try_from(vk - 0x41).ok()?, // A..=Z
        0x31..=0x39 => 0x1e + u8::try_from(vk - 0x31).ok()?, // 1..=9
        0x30 => 0x27,                                        // 0
        0x0d => 0x28,                                        // VK_RETURN
        0x1b => 0x29,                                        // VK_ESCAPE
        0x08 => 0x2a,                                        // VK_BACK
        0x09 => 0x2b,                                        // VK_TAB
        0x20 => 0x2c,                                        // VK_SPACE
        0xbd => 0x2d,                                        // VK_OEM_MINUS
        0xbb => 0x2e,                                        // VK_OEM_PLUS ('=')
        0xdb => 0x2f,                                        // '['
        0xdd => 0x30,                                        // ']'
        0xdc => 0x31,                                        // '\\'
        0xba => 0x33,                                        // ';'
        0xde => 0x34,                                        // '\''
        0xc0 => 0x35,                                        // '`'
        0xbc => 0x36,                                        // ','
        0xbe => 0x37,                                        // '.'
        0xbf => 0x38,                                        // '/'
        0x70..=0x7b => 0x3a + u8::try_from(vk - 0x70).ok()?, // F1..=F12
        0x7c..=0x87 => 0x68 + u8::try_from(vk - 0x7c).ok()?, // F13..=F24
        0x2c => 0x46,                                        // VK_SNAPSHOT
        0x91 => 0x47,                                        // VK_SCROLL
        0x13 => 0x48,                                        // VK_PAUSE
        0x2d => 0x49,                                        // VK_INSERT
        0x24 => 0x4a,                                        // VK_HOME
        0x21 => 0x4b,                                        // VK_PRIOR (PageUp)
        0x2e => 0x4c,                                        // VK_DELETE
        0x23 => 0x4d,                                        // VK_END
        0x22 => 0x4e,                                        // VK_NEXT (PageDown)
        0x27 => 0x4f,                                        // VK_RIGHT
        0x25 => 0x50,                                        // VK_LEFT
        0x28 => 0x51,                                        // VK_DOWN
        0x26 => 0x52,                                        // VK_UP
        0x6f => 0x54,                                        // VK_DIVIDE
        0x6a => 0x55,                                        // VK_MULTIPLY
        0x6d => 0x56,                                        // VK_SUBTRACT
        0x6b => 0x57,                                        // VK_ADD
        0x61..=0x69 => 0x59 + u8::try_from(vk - 0x61).ok()?, // VK_NUMPAD1..=9
        0x60 => 0x62,                                        // VK_NUMPAD0
        0x6e => 0x63,                                        // VK_DECIMAL
        0xe2 => 0x64,                                        // VK_OEM_102 ('<')
        0x5d => 0x65,                                        // VK_APPS
        _ => return None,
    };
    KeyboardUsage::try_new(code).ok()
}

fn parse_legacy_hold_modifier(node: &XmlNode) -> Option<Action> {
    let mods = parse_legacy_modifiers(node, false);
    BareModifiers::try_new(mods).map(Action::HoldModifier)
}

fn parse_legacy_modified_click(node: &XmlNode) -> Action {
    let mods = parse_legacy_modifiers(node, false);
    let raw_type = node.attr_any(&["clicktype", "button", "vkey"]).unwrap_or("");
    let lower_type = raw_type.to_ascii_lowercase();
    let btn = if lower_type.contains("right") || raw_type == "2" {
        MouseButton::Right
    } else if lower_type.contains("middle") || raw_type == "3" {
        MouseButton::Middle
    } else if lower_type.contains("back") || raw_type == "4" {
        MouseButton::Back
    } else if lower_type.contains("forward") || raw_type == "5" {
        MouseButton::Forward
    } else {
        MouseButton::Left
    };
    let count = match node
        .attr_any(&["count", "clicks", "clickcount", "click_count", "numclicks", "taps"])
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("3" | "triple" | "tripleclick") => ClickCount::Triple,
        Some("2" | "double" | "doubleclick") => ClickCount::Double,
        None if lower_type.contains("triple") => ClickCount::Triple,
        None if lower_type.contains("double") => ClickCount::Double,
        Some(_) | None => ClickCount::Single,
    };
    if let Some(bm) = BareModifiers::try_new(mods) {
        Action::ModifiedClick(ModifiedClick::with_count(bm, btn, count))
    } else {
        match (btn, count) {
            (MouseButton::Left, ClickCount::Double) => Action::DoubleClick,
            (MouseButton::Left, ClickCount::Triple) => Action::TripleClick,
            (MouseButton::Left, ClickCount::Single) => Action::LeftClick,
            (MouseButton::Right, _) => Action::RightClick,
            (MouseButton::Middle, _) => Action::MiddleClick,
            (MouseButton::Back, _) => Action::MouseBack,
            (MouseButton::Forward, _) => Action::MouseForward,
        }
    }
}

fn parse_legacy_open_target(node: &XmlNode, is_web_url: bool) -> Option<Action> {
    let raw_target = if is_web_url {
        node.attr_any(&["weburl", "url", "path", "target"])?
    } else {
        node.attr_any(&[
            "exe",
            "path",
            "file",
            "filename",
            "folder",
            "foldername",
            "target",
        ])?
    };
    let normalized_path = if is_web_url
        && !raw_target.contains("://")
        && !raw_target.starts_with("mailto:")
    {
        format!("https://{raw_target}")
    } else {
        raw_target.to_owned()
    };
    let display_name = node
        .attr_any(&["displayname", "name", "appname", "title"])
        .unwrap_or("");
    ApplicationTarget::new(normalized_path, display_name)
        .ok()
        .map(Action::OpenApplication)
}

fn parse_legacy_host_switch(params: &XmlNode) -> Action {
    match params
        .attr_any(&["host", "channel", "slot", "hostindex"])
        .and_then(parse_u32_auto)
    {
        Some(1) => {
            if params.attr("slot").is_some() || params.attr("channel").is_some() {
                Action::EasySwitchChannel1
            } else {
                Action::EasySwitchChannel2
            }
        }
        Some(2) => {
            if params.attr("slot").is_some() || params.attr("channel").is_some() {
                Action::EasySwitchChannel2
            } else {
                Action::EasySwitchChannel3
            }
        }
        Some(3) => Action::EasySwitchChannel3,
        _ => Action::EasySwitchChannel1,
    }
}

// -- Hardware Features (`0x2201`/`0x2205`, `0x2110`, `0x2120`, `0x2150`/`0x6501`, `0x2001`, `0x40a0`, `0x4521`, `0x4600`) --

fn apply_dpi_or_pointer_speed(
    fid: u16,
    node: &XmlNode,
    dev_key: &str,
    app_selector: Option<&str>,
    state: &mut ScanState<'_>,
) {
    let params = node.child("params").unwrap_or(node);
    let mut changed = false;

    let dpi1 = params
        .attr_any(&["dpi1", "dpi", "curdpi", "value"])
        .or_else(|| node.attr_any(&["dpi1", "dpi", "curdpi"]))
        .and_then(parse_u16_auto)
        .filter(|&v| (200..=32_000).contains(&v));
    let dpi2 = params
        .attr_any(&["dpi2", "shiftdpi"])
        .or_else(|| node.attr_any(&["dpi2", "shiftdpi"]))
        .and_then(parse_u16_auto)
        .filter(|&v| (200..=32_000).contains(&v));

    if let Some(primary) = dpi1 {
        let dev_cfg = state.staged.devices.entry(dev_key.to_owned()).or_default();
        if let Some(app_sel) = app_selector {
            dev_cfg
                .per_app_dpi
                .insert(app_sel.to_owned(), Dpi::new(primary));
        } else {
            dev_cfg.dpi = Some(Dpi::new(primary));
            if let Some(secondary) = dpi2 {
                let mut presets = vec![Dpi::new(primary)];
                if secondary != primary {
                    presets.push(Dpi::new(secondary));
                    presets.sort();
                }
                dev_cfg.dpi_presets = presets;
            }
        }
        changed = true;
    }

    if app_selector.is_none()
        && let Some(speed) = extract_pointer_speed(fid, node, params)
    {
        let dev_cfg = state.staged.devices.entry(dev_key.to_owned()).or_default();
        dev_cfg.pointer_speed = Some(speed);
        changed = true;
    }

    for child in node.children() {
        if child.is_tag("appspecificpointscrollsettings") || child.is_tag("app") {
            apply_app_specific_point_scroll(child, dev_key, state);
        }
    }

    if changed {
        record_setting_hit(state, dev_key);
    }
}

fn extract_pointer_speed(fid: u16, node: &XmlNode, params: &XmlNode) -> Option<PointerSpeed> {
    if let Some(slider_str) = params
        .attr_any(&["slider", "percent"])
        .or_else(|| node.attr_any(&["slider", "percent"]))
        && let Ok(pct) = slider_str.parse::<f32>()
    {
        return Some(PointerSpeed::from_slider(pct));
    }

    let speed_raw = params
        .attr_any(&["pointerspeed", "pointer_speed", "speed", "multiplier"])
        .or_else(|| node.attr_any(&["pointerspeed", "pointer_speed", "speed", "multiplier"]))
        .or_else(|| (fid == 0x2205).then(|| params.attr_any(&["value", "cur"])).flatten())?;

    if speed_raw.contains('.')
        && let Ok(mult) = speed_raw.parse::<f32>()
        && mult.is_finite()
        && mult > 0.0
    {
        let raw_factor = (mult * 256.0).round().clamp(32.0, 768.0).saturating_as::<u16>();
        return Some(PointerSpeed::clamped(raw_factor));
    }

    let num = parse_u16_auto(speed_raw)?;
    if (32..=768).contains(&num) {
        Some(PointerSpeed::clamped(num))
    } else if (1..=20).contains(&num) {
        Some(PointerSpeed::from_slider(f32::from(num) * 5.0))
    } else {
        None
    }
}

fn parse_legacy_scroll_invert_flag(raw: &str) -> Option<bool> {
    if raw.eq_ignore_ascii_case("inverted") || raw.eq_ignore_ascii_case("natural") {
        Some(true)
    } else if raw.eq_ignore_ascii_case("standard")
        || raw.eq_ignore_ascii_case("normal")
        || raw.eq_ignore_ascii_case("traditional")
    {
        Some(false)
    } else {
        parse_legacy_bool(raw)
    }
}

fn parse_legacy_thumbwheel_sensitivity(raw: &str) -> Option<ThumbwheelSensitivity> {
    if let Ok(pct) = raw.trim().parse::<f32>()
        && pct.is_finite()
        && pct >= 1.0
    {
        return Some(ThumbwheelSensitivity::from_rounded(pct));
    }
    let val = parse_u16_auto(raw)?;
    if (1..=100).contains(&val) {
        Some(ThumbwheelSensitivity::from_rounded(f32::from(val)))
    } else {
        None
    }
}

fn apply_app_specific_point_scroll(node: &XmlNode, dev_key: &str, state: &mut ScanState<'_>) {
    if let Some(app_sel) = resolve_profile_app_selector(node, &state.app_table) {
        state.seen_app_selectors.insert(app_sel.clone());
        let mut changed = false;
        let dev_cfg = state.staged.devices.entry(dev_key.to_owned()).or_default();
        if let Some(dpi_val) = node
            .attr_any(&["dpi", "dpi1", "curdpi"])
            .and_then(parse_u16_auto)
            .filter(|&v| (200..=32_000).contains(&v))
        {
            dev_cfg
                .per_app_dpi
                .insert(app_sel.clone(), Dpi::new(dpi_val));
            changed = true;
        }
        if let Some(ss) = parse_smartshift_struct(node) {
            dev_cfg.per_app_smartshift.insert(app_sel.clone(), ss);
            changed = true;
        }
        if let Some(inv) = node
            .attr_any(&[
                "invert",
                "inverted",
                "invertscroll",
                "invert_scroll",
                "scrolldirection",
                "vscrollinvert",
            ])
            .and_then(parse_legacy_scroll_invert_flag)
        {
            dev_cfg.per_app_invert_scroll.insert(app_sel.clone(), inv);
            changed = true;
        }
        if let Some(sens) = node
            .attr_any(&[
                "thumbwheelsensitivity",
                "thumbwheel_sensitivity",
                "thumbwheelspeed",
                "hscrollspeed",
                "horzspeed",
            ])
            .and_then(parse_legacy_thumbwheel_sensitivity)
        {
            dev_cfg
                .per_app_thumbwheel_sensitivity
                .insert(app_sel.clone(), sens);
            changed = true;
        }
        if let Some(inv_tw) = node
            .attr_any(&[
                "invertthumbwheel",
                "invert_thumbwheel",
                "thumbwheelinverted",
                "hscrollinvert",
                "horzinvert",
            ])
            .and_then(parse_legacy_scroll_invert_flag)
        {
            dev_cfg
                .per_app_invert_thumbwheel
                .insert(app_sel, inv_tw);
            changed = true;
        }
        if changed {
            record_setting_hit(state, dev_key);
        }
    }
    for child in node.children() {
        apply_app_specific_point_scroll(child, dev_key, state);
    }
}

fn apply_smartshift_node(
    node: &XmlNode,
    dev_key: &str,
    app_selector: Option<&str>,
    state: &mut ScanState<'_>,
) {
    let params = node.child("params").unwrap_or(node);
    let Some(ss) = parse_smartshift_struct(params).or_else(|| parse_smartshift_struct(node)) else {
        return;
    };
    let dev_cfg = state.staged.devices.entry(dev_key.to_owned()).or_default();
    if let Some(app_sel) = app_selector {
        dev_cfg.per_app_smartshift.insert(app_sel.to_owned(), ss);
    } else {
        dev_cfg.smartshift = Some(ss);
    }
    record_setting_hit(state, dev_key);
}

fn parse_smartshift_struct(node: &XmlNode) -> Option<SmartShift> {
    let mode_raw = node.attr_any(&["mode", "wheelmode"]);
    let force_raw = node.attr_any(&["curforce", "force", "threshold", "autodisengage", "sensitivity"]);
    let enabled_raw = node.attr_any(&["enabled", "smartshift", "issmartshiftenabled"]);

    if mode_raw.is_none() && force_raw.is_none() && enabled_raw.is_none() {
        return None;
    }

    // In HID++ `0x2110` / `0x2111`, firmware wheel mode `1` is FreeSpin and `2` is Ratchet.
    let mode = match mode_raw {
        Some(m)
            if m == "1"
                || m.eq_ignore_ascii_case("freespin")
                || m.eq_ignore_ascii_case("free") =>
        {
            WheelMode::Free
        }
        _ => WheelMode::Ratchet,
    };

    let is_enabled = enabled_raw.and_then(parse_legacy_bool).unwrap_or(true);
    let force_val = force_raw.and_then(parse_u16_auto);
    let auto_disengage = if !is_enabled || force_val == Some(0) || force_val == Some(0xff) {
        SmartShiftAutoDisengage::Permanent
    } else if let Some(raw_f) = force_val {
        let min_thresh = u16::from(u8::from(SMARTSHIFT_MIN_AUTO_DISENGAGE));
        let clamped = u8::try_from(raw_f.clamp(min_thresh, 50)).unwrap_or(16);
        let thresh =
            SmartShiftThreshold::try_new(clamped).unwrap_or(SMARTSHIFT_AUTO_DISENGAGE_DEFAULT);
        SmartShiftAutoDisengage::Threshold(thresh)
    } else {
        SmartShiftAutoDisengage::Threshold(SMARTSHIFT_AUTO_DISENGAGE_DEFAULT)
    };

    Some(SmartShift {
        mode,
        auto_disengage,
        tunable_torque: None,
    })
}

fn apply_hires_wheel_node(
    node: &XmlNode,
    dev_key: &str,
    app_selector: Option<&str>,
    state: &mut ScanState<'_>,
) {
    let params = node.child("params").unwrap_or(node);
    let mut changed = false;

    if let Some(inv_raw) = params
        .attr_any(&["invert", "inverted", "scrolldirection", "natural", "dir"])
        .or_else(|| node.attr_any(&["invert", "inverted", "scrolldirection", "natural", "dir"]))
        && let Some(inverted) = parse_legacy_scroll_invert_flag(inv_raw)
    {
        let dev_cfg = state.staged.devices.entry(dev_key.to_owned()).or_default();
        if let Some(app_sel) = app_selector {
            dev_cfg
                .per_app_invert_scroll
                .insert(app_sel.to_owned(), inverted);
        } else {
            dev_cfg.invert_scroll = inverted;
        }
        changed = true;
    }

    if app_selector.is_none()
        && let Some(smooth_val) = params
            .attr_any(&["smooth", "smoothscroll", "smoothscrolling", "issmooth"])
            .or_else(|| node.attr_any(&["smooth", "smoothscroll", "smoothscrolling", "issmooth"]))
            .and_then(parse_legacy_bool)
    {
        let dev_cfg = state.staged.devices.entry(dev_key.to_owned()).or_default();
        dev_cfg.smooth_wheel_policy = Some(if smooth_val {
            SmoothWheelPolicy::selective_with_defaults()
        } else {
            SmoothWheelPolicy::default()
        });
        changed = true;
    }

    if changed {
        record_setting_hit(state, dev_key);
    }
}

fn apply_thumbwheel_feature_node(
    node: &XmlNode,
    dev_key: &str,
    app_selector: Option<&str>,
    state: &mut ScanState<'_>,
) {
    let params = node.child("params").unwrap_or(node);
    let mut setting_changed = false;
    if let Some(sens) = params
        .attr_any(&[
            "thumbwheelsensitivity",
            "thumbwheel_sensitivity",
            "sensitivity",
            "speed",
            "horzspeed",
        ])
        .or_else(|| {
            node.attr_any(&[
                "thumbwheelsensitivity",
                "thumbwheel_sensitivity",
                "sensitivity",
                "speed",
                "horzspeed",
            ])
        })
        .and_then(parse_legacy_thumbwheel_sensitivity)
    {
        let dev_cfg = state.staged.devices.entry(dev_key.to_owned()).or_default();
        if let Some(app_sel) = app_selector {
            dev_cfg
                .per_app_thumbwheel_sensitivity
                .insert(app_sel.to_owned(), sens);
        } else {
            dev_cfg.thumbwheel_sensitivity = Some(sens);
        }
        setting_changed = true;
    }
    if resolve_thumbwheel_pair(node).is_none()
        && let Some(inv_tw) = params
            .attr_any(&[
                "invertthumbwheel",
                "invert_thumbwheel",
                "thumbwheelinverted",
                "invert",
                "inverted",
                "horzinvert",
            ])
            .or_else(|| {
                node.attr_any(&[
                    "invertthumbwheel",
                    "invert_thumbwheel",
                    "thumbwheelinverted",
                    "invert",
                    "inverted",
                    "horzinvert",
                ])
            })
            .and_then(parse_legacy_scroll_invert_flag)
    {
        let dev_cfg = state.staged.devices.entry(dev_key.to_owned()).or_default();
        if let Some(app_sel) = app_selector {
            dev_cfg
                .per_app_invert_thumbwheel
                .insert(app_sel.to_owned(), inv_tw);
        } else {
            dev_cfg.invert_thumbwheel = inv_tw;
        }
        setting_changed = true;
    }
    if setting_changed {
        record_setting_hit(state, dev_key);
    }

    apply_thumbwheel_rotation_node(node, dev_key, app_selector, state);
    if let Some(tap_child) = node.child("tap").or_else(|| node.child("singletap")) {
        apply_thumbwheel_tap_node(
            tap_child,
            ButtonId::Thumbwheel,
            dev_key,
            app_selector,
            state,
        );
    }
    if let Some(dtap_child) = node
        .child("doubletap")
        .or_else(|| node.child("double_tap"))
    {
        apply_thumbwheel_tap_node(
            dtap_child,
            ButtonId::ThumbwheelDoubleTap,
            dev_key,
            app_selector,
            state,
        );
    }
}

fn apply_gestures_section(
    node: &XmlNode,
    dev_key: &str,
    app_selector: Option<&str>,
    state: &mut ScanState<'_>,
) {
    for child in node.children() {
        if child.is_tag("gesture") {
            apply_single_gesture_node(child, dev_key, app_selector, state);
        } else if parse_feature_node_id(child).is_some() || child.is_tag("gestures") {
            apply_gestures_section(child, dev_key, app_selector, state);
        }
    }
}

fn apply_single_gesture_node(
    node: &XmlNode,
    dev_key: &str,
    app_selector: Option<&str>,
    state: &mut ScanState<'_>,
) {
    let Some(gid) = node
        .attr_any(&["id", "gestureid", "gid"])
        .and_then(parse_u16_auto)
    else {
        return;
    };

    match gid {
        // `0x2e` (46): Horizontal thumbwheel rotation (+ optional `<fn_link>` DuoLink).
        0x002e => apply_thumbwheel_rotation_node(node, dev_key, app_selector, state),
        // `0x63` (99): Thumbwheel single tap -> `ButtonId::Thumbwheel`.
        0x0063 => apply_thumbwheel_tap_node(node, ButtonId::Thumbwheel, dev_key, app_selector, state),
        // `0x64` (100): Thumbwheel double tap -> `ButtonId::ThumbwheelDoubleTap`.
        0x0064 => apply_thumbwheel_tap_node(
            node,
            ButtonId::ThumbwheelDoubleTap,
            dev_key,
            app_selector,
            state,
        ),
        // `0x2c` (44): Smooth scrolling gesture toggle.
        0x002c if app_selector.is_none() => {
            if let Some(enabled) = parse_gesture_task_enabled(node, 0x02) {
                state
                    .staged
                    .devices
                    .entry(dev_key.to_owned())
                    .or_default()
                    .smooth_wheel_policy = Some(if enabled {
                    SmoothWheelPolicy::selective_with_defaults()
                } else {
                    SmoothWheelPolicy::default()
                });
                record_setting_hit(state, dev_key);
            }
        }
        // Touchpad gesture switches (`0x21`, `0x2d`, `0x2a`, `0x2b`, `0x54`, `0x14`).
        0x0021 | 0x002d | 0x002a | 0x002b | 0x0054 | 0x0014 if app_selector.is_none() => {
            apply_touchpad_gesture_item(gid, node, dev_key, state);
        }
        _ => {}
    }
}

fn apply_thumbwheel_rotation_node(
    node: &XmlNode,
    dev_key: &str,
    app_selector: Option<&str>,
    state: &mut ScanState<'_>,
) {
    if let Some((up_act, down_act)) = resolve_thumbwheel_pair(node) {
        let dev_cfg = state.staged.devices.entry(dev_key.to_owned()).or_default();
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
        record_binding_hit(state, dev_key);
    }

    if app_selector.is_none() {
        for child in node.children() {
            if (child.is_tag("fn_link") || child.is_tag("fnlink") || child.is_tag("duolink"))
                && let Some((fn_up, fn_down)) = resolve_thumbwheel_pair(child)
            {
                let dev_cfg = state.staged.devices.entry(dev_key.to_owned()).or_default();
                dev_cfg
                    .gshift_bindings
                    .insert(ButtonId::ThumbwheelScrollUp, fn_up);
                dev_cfg
                    .gshift_bindings
                    .insert(ButtonId::ThumbwheelScrollDown, fn_down);
                record_duolink_hit(state, dev_key);
            }
        }
    }
}

fn resolve_thumbwheel_pair(node: &XmlNode) -> Option<(Action, Action)> {
    let params = node.child("params").unwrap_or(node);
    let inverted = params
        .attr_any(&["thumbwheelinverted", "invert", "inverted"])
        .or_else(|| node.attr_any(&["thumbwheelinverted", "invert", "inverted"]))
        .and_then(parse_legacy_bool)
        .unwrap_or(false);

    let pair = if let Some(group) = node.attr_any(&["actiongroup", "mode"]) {
        map_thumbwheel_group_name(group, node, params)
    } else if let Some(tid) = node
        .attr_any(&["taskid", "gesturetaskid", "task"])
        .and_then(parse_u32_auto)
    {
        map_thumbwheel_task_id(tid, node, params)
    } else {
        extract_thumbwheel_actions_children(node)
    };

    pair.map(|(up, down)| if inverted { (down, up) } else { (up, down) })
}

fn map_thumbwheel_group_name(
    group: &str,
    node: &XmlNode,
    params: &XmlNode,
) -> Option<(Action, Action)> {
    match group.trim().to_ascii_lowercase().as_str() {
        "thumbwheelhorzscroll" | "horizontalscroll" | "horzscroll" => {
            Some((Action::HorizontalScrollLeft, Action::HorizontalScrollRight))
        }
        "thumbwheelzoom" | "zoom" => Some((Action::ZoomIn, Action::ZoomOut)),
        "thumbwheelvolume" | "volume" => Some((Action::VolumeUp, Action::VolumeDown)),
        "thumbwheeltabs" | "tabs" => Some((Action::NextTab, Action::PrevTab)),
        "thumbwheelnextprev" | "nextprev" => Some((Action::NextTrack, Action::PrevTrack)),
        "thumbwheelbackforward" | "thumbwheelbackforwardtouch" | "backforward" => {
            Some((Action::MouseForward, Action::MouseBack))
        }
        "thumbwheelalttab" | "alttab" => {
            Some((Action::SwitchApplications, Action::SwitchApplications))
        }
        "thumbwheelbrightness" | "brightness" => {
            Some((Action::BrightnessUp, Action::BrightnessDown))
        }
        "thumbwheelvirtualdesktop" | "virtualdesktop" => {
            Some((Action::NextDesktop, Action::PreviousDesktop))
        }
        "thumbwheelredoundo" | "thumbwheelpsundoredo" | "redoundo" => {
            Some((Action::Redo, Action::Undo))
        }
        "thumbwheeldonothing" | "donothing" | "disabled" => Some((Action::None, Action::None)),
        "thumbwheelcustomkey" | "customkey" => {
            parse_dual_keystroke_pair(params).or_else(|| extract_thumbwheel_actions_children(node))
        }
        _ => extract_thumbwheel_actions_children(node),
    }
}

fn map_thumbwheel_task_id(
    tid: u32,
    node: &XmlNode,
    params: &XmlNode,
) -> Option<(Action, Action)> {
    match tid {
        0x0c | 0x1_0015 => {
            Some((Action::HorizontalScrollLeft, Action::HorizontalScrollRight))
        }
        0x0d | 0x1_0016 => Some((Action::ZoomIn, Action::ZoomOut)),
        0x1_0017 => Some((Action::VolumeUp, Action::VolumeDown)),
        0x1_0018 => Some((Action::NextTab, Action::PrevTab)),
        0x1_0023 => Some((Action::NextTrack, Action::PrevTrack)),
        0x1_0024 | 0x1_002b => Some((Action::MouseForward, Action::MouseBack)),
        0x1_0025 => Some((Action::SwitchApplications, Action::SwitchApplications)),
        0x1_0028 => Some((Action::BrightnessUp, Action::BrightnessDown)),
        0x1_0046 => Some((Action::NextDesktop, Action::PreviousDesktop)),
        0x1_0058 | 0x1_0088 => Some((Action::Redo, Action::Undo)),
        0x1_0072 => {
            parse_dual_keystroke_pair(params).or_else(|| extract_thumbwheel_actions_children(node))
        }
        0x00 | 0x52 | 0x2150 | 0x6501 | 0xfffe | 0xffff => Some((Action::None, Action::None)),
        _ => extract_thumbwheel_actions_children(node),
    }
}

fn parse_dual_keystroke_pair(params: &XmlNode) -> Option<(Action, Action)> {
    let first = parse_legacy_key_combo(params, false).map(Action::CustomShortcut)?;
    let second = parse_legacy_key_combo(params, true).map(Action::CustomShortcut)?;
    Some((first, second))
}

fn extract_thumbwheel_actions_children(node: &XmlNode) -> Option<(Action, Action)> {
    let actions = node.child("actions").unwrap_or(node);
    let mut up = None;
    let mut down = None;
    for child in actions.children() {
        if !child.is_tag("action") {
            continue;
        }
        let id = child.attr_any(&["id", "direction", "dir"]).unwrap_or("");
        let tid = child.attr_any(&["taskid", "task"]).and_then(parse_u32_auto);
        let act = tid
            .and_then(|t| map_thumbwheel_task_id(t, child, child.child("params").unwrap_or(child)))
            .map(|(u, d)| {
                if id.eq_ignore_ascii_case("down") || id.eq_ignore_ascii_case("left") {
                    d
                } else {
                    u
                }
            })
            .or_else(|| map_node_to_single_action(child, tid));
        if id.eq_ignore_ascii_case("up")
            || id.eq_ignore_ascii_case("right")
            || id.eq_ignore_ascii_case("redo")
        {
            up = act;
        } else if id.eq_ignore_ascii_case("down")
            || id.eq_ignore_ascii_case("left")
            || id.eq_ignore_ascii_case("undo")
        {
            down = act;
        }
    }
    up.zip(down)
}

fn apply_thumbwheel_tap_node(
    node: &XmlNode,
    target_button: ButtonId,
    dev_key: &str,
    app_selector: Option<&str>,
    state: &mut ScanState<'_>,
) {
    let tid = node.attr_any(&["taskid", "task"]).and_then(parse_u32_auto);
    let action = if tid.is_some() {
        map_node_to_single_action(node, tid)
    } else if parse_gesture_task_enabled(node, 0x0e) == Some(false) {
        Some(Action::None)
    } else {
        None
    };
    let Some(act) = action else {
        return;
    };
    let dev_cfg = state.staged.devices.entry(dev_key.to_owned()).or_default();
    if let Some(app_sel) = app_selector {
        dev_cfg
            .per_app_bindings
            .entry(app_sel.to_owned())
            .or_default()
            .insert(target_button, Binding::Single(act));
    } else {
        dev_cfg
            .bindings
            .insert(target_button, Binding::Single(act));
    }
    record_binding_hit(state, dev_key);
}

fn parse_gesture_task_enabled(node: &XmlNode, active_gtid: u16) -> Option<bool> {
    if let Some(b) = node
        .attr_any(&["enabled", "value"])
        .and_then(parse_legacy_bool)
    {
        return Some(b);
    }
    if let Some(gtid) = node
        .attr_any(&["gesturetaskid", "taskid"])
        .and_then(parse_u16_auto)
    {
        if gtid == 0 {
            return Some(false);
        }
        if gtid == active_gtid {
            return Some(true);
        }
    }
    None
}

fn apply_touchpad_gesture_item(
    gid: u16,
    node: &XmlNode,
    dev_key: &str,
    state: &mut ScanState<'_>,
) {
    let dev_cfg = state.staged.devices.entry(dev_key.to_owned()).or_default();
    let tp = dev_cfg.touchpad.get_or_insert_with(TouchpadConfig::default);
    let mut changed = false;

    match gid {
        0x0021 => {
            if let Some(v) = parse_gesture_task_enabled(node, 0x01) {
                tp.tap_to_click = v;
                changed = true;
            }
        }
        0x002d => {
            let natural = if let Some(dir) = node.attr_any(&["direction", "scrolldirection"]) {
                Some(dir.eq_ignore_ascii_case("natural") || parse_legacy_bool(dir) == Some(true))
            } else if let Some(gtid) = node
                .attr_any(&["gesturetaskid", "taskid"])
                .and_then(parse_u16_auto)
            {
                // `defaults.xml` lines 3362-3365: `0x3` = traditional (`false`), `0x4` = natural (`true`).
                match gtid {
                    0x03 => Some(false),
                    0x04 => Some(true),
                    _ => None,
                }
            } else {
                node.attr_any(&["natural", "enabled", "value"])
                    .and_then(parse_legacy_bool)
            };
            if let Some(v) = natural {
                tp.natural_scroll = v;
                changed = true;
            }
        }
        0x002a => {
            if let Some(v) = parse_gesture_task_enabled(node, 0x05) {
                tp.horizontal_scroll = v;
                changed = true;
            }
        }
        0x002b => {
            if let Some(v) = parse_gesture_task_enabled(node, 0x06) {
                tp.vertical_scroll = v;
                changed = true;
            }
        }
        0x0054 => {
            if let Some(v) = parse_gesture_task_enabled(node, 0x0a) {
                tp.pinch_to_zoom = v;
                changed = true;
            }
        }
        0x0014 => {
            let params = node.child("params").unwrap_or(node);
            if let Some(pct) = params
                .attr_any(&["scroll_speed_percent", "percent", "speed_percent"])
                .or_else(|| node.attr_any(&["scroll_speed_percent", "percent", "speed_percent"]))
                .and_then(parse_u16_auto)
            {
                let clamped = u8::try_from(pct.clamp(25, 200)).unwrap_or(100);
                tp.scroll_speed_percent = clamped;
                changed = true;
            } else if let Some(cur) = params
                .attr_any(&["cur", "value", "speed"])
                .or_else(|| node.attr_any(&["cur", "value", "speed"]))
                .and_then(parse_u16_auto)
            {
                // `defaults.xml` gesturetask `0xb`: `min="1" cur="10" max="20"` (`10` = `100%`).
                let scaled = if cur <= 20 {
                    cur.saturating_mul(10)
                } else {
                    cur
                };
                tp.scroll_speed_percent = u8::try_from(scaled.clamp(25, 200)).unwrap_or(100);
                changed = true;
            }
        }
        _ => {}
    }

    if changed {
        record_setting_hit(state, dev_key);
    }
}

fn apply_button_swap_node(
    node: &XmlNode,
    dev_key: &str,
    app_selector: Option<&str>,
    state: &mut ScanState<'_>,
) {
    if app_selector.is_some() {
        return;
    }
    let params = node.child("params").unwrap_or(node);
    let Some(swap) = params
        .attr_any(&["swap", "swapped", "enabled", "value", "swapbuttons", "leftrightswap"])
        .or_else(|| {
            node.attr_any(&[
                "swap",
                "swapped",
                "enabled",
                "value",
                "swapbuttons",
                "leftrightswap",
            ])
        })
        .or_else(|| (!node.text().is_empty()).then_some(node.text()))
        .and_then(parse_legacy_bool)
    else {
        return;
    };
    state
        .staged
        .devices
        .entry(dev_key.to_owned())
        .or_default()
        .swap_left_right = swap;
    record_setting_hit(state, dev_key);
}

fn apply_fn_inversion_node(
    node: &XmlNode,
    dev_key: &str,
    app_selector: Option<&str>,
    state: &mut ScanState<'_>,
) {
    if app_selector.is_some() {
        return;
    }
    let params = node.child("params").unwrap_or(node);
    let Some(fn_lock) = params
        .attr_any(&["fninversion", "fn_inversion", "fnlock", "enabled", "state", "value"])
        .or_else(|| {
            node.attr_any(&[
                "fninversion",
                "fn_inversion",
                "fnlock",
                "enabled",
                "state",
                "value",
            ])
        })
        .or_else(|| (!node.text().is_empty()).then_some(node.text()))
        .and_then(parse_legacy_bool)
    else {
        return;
    };
    state
        .staged
        .devices
        .entry(dev_key.to_owned())
        .or_default()
        .fn_lock = Some(fn_lock);
    record_setting_hit(state, dev_key);
}

fn apply_disable_keys_node(
    node: &XmlNode,
    dev_key: &str,
    app_selector: Option<&str>,
    state: &mut ScanState<'_>,
) {
    if app_selector.is_some() {
        return;
    }
    let params = node.child("params").unwrap_or(node);
    let mut set = BTreeSet::new();
    let mut found_any = false;

    if let Some(mask_val) = params
        .attr_any(&["mask", "disabledkeys", "disabled", "value"])
        .or_else(|| node.attr_any(&["mask", "disabledkeys", "disabled", "value"]))
        .and_then(parse_u16_auto)
        .and_then(|v| u8::try_from(v).ok())
    {
        set.extend(DisableKey::disabled_in(DisableKeysMask::from_bits_retain(
            mask_val,
        )));
        found_any = true;
    }

    for (attrs, key_enum) in [
        (&["capslock", "caps_lock", "capslockkey"][..], DisableKey::CapsLock),
        (&["numlock", "num_lock", "numlockkey"][..], DisableKey::NumLock),
        (
            &["scrolllock", "scroll_lock", "scrolllockkey"][..],
            DisableKey::ScrollLock,
        ),
        (&["insert", "insertkey"][..], DisableKey::Insert),
        (
            &["win", "winkey", "windows", "command", "windows_command"][..],
            DisableKey::WindowsCommand,
        ),
    ] {
        if let Some(flag) = params
            .attr_any(attrs)
            .or_else(|| node.attr_any(attrs))
            .and_then(parse_legacy_bool)
        {
            found_any = true;
            if flag {
                set.insert(key_enum);
            }
        }
    }

    for child in node.children() {
        if (child.is_tag("key") || child.is_tag("disablekey"))
            && child
                .attr_any(&["disabled", "enabled", "value"])
                .and_then(parse_legacy_bool)
                .unwrap_or(true)
            && let Some(k_name) = child.attr_any(&["id", "name", "key"])
        {
            let mapped = match k_name.to_ascii_lowercase().as_str() {
                "capslock" | "caps_lock" | "1" | "0x01" => Some(DisableKey::CapsLock),
                "numlock" | "num_lock" | "2" | "0x02" => Some(DisableKey::NumLock),
                "scrolllock" | "scroll_lock" | "4" | "0x04" => Some(DisableKey::ScrollLock),
                "insert" | "8" | "0x08" => Some(DisableKey::Insert),
                "win" | "windows" | "command" | "16" | "0x10" => Some(DisableKey::WindowsCommand),
                _ => None,
            };
            if let Some(dk) = mapped {
                set.insert(dk);
                found_any = true;
            }
        }
    }

    if found_any {
        state
            .staged
            .devices
            .entry(dev_key.to_owned())
            .or_default()
            .disabled_keys = Some(set);
        record_setting_hit(state, dev_key);
    }
}

fn parse_crown_tool_cycle(node: &XmlNode, params: &XmlNode) -> Vec<RingAdjustSpec> {
    let mut tools = Vec::new();
    for container in [Some(node), node.child("tools"), node.child("contextual")]
        .into_iter()
        .flatten()
    {
        for child in container.children() {
            if (child.is_tag("tool") || child.is_tag("turn") || child.is_tag("rotate"))
                && let Some(spec) =
                    parse_crown_turn_spec(child, child.child("params").unwrap_or(params))
                && !tools.contains(&spec)
            {
                tools.push(spec);
            }
        }
    }
    if tools.len() >= 2 { tools } else { Vec::new() }
}

fn apply_crown_node(
    node: &XmlNode,
    dev_key: &str,
    app_selector: Option<&str>,
    state: &mut ScanState<'_>,
) {
    let params = node.child("params").unwrap_or(node);
    let tactile = parse_crown_tactile_mode(node, params);
    let tool_cycle = parse_crown_tool_cycle(node, params);
    let turn = parse_crown_turn_spec(node, params).or_else(|| tool_cycle.first().cloned());
    let press_turn = node
        .child("pressturn")
        .and_then(|pt| parse_crown_turn_spec(pt, pt.child("params").unwrap_or(pt)));
    let short_press = node
        .child("shortpress")
        .or_else(|| node.child("press"))
        .and_then(|n| {
            let tid = n.attr_any(&["taskid", "task"]).and_then(parse_u32_auto);
            map_node_to_single_action(n, tid)
        });
    let tap = node.child("tap").and_then(|n| {
        let tid = n.attr_any(&["taskid", "task"]).and_then(parse_u32_auto);
        map_node_to_single_action(n, tid)
    });

    if tactile.is_none()
        && turn.is_none()
        && tool_cycle.is_empty()
        && press_turn.is_none()
        && short_press.is_none()
        && tap.is_none()
    {
        return;
    }

    let dev_cfg = state.staged.devices.entry(dev_key.to_owned()).or_default();
    let crown = dev_cfg.crown.get_or_insert_with(CrownConfig::default);

    if let Some(app_sel) = app_selector {
        let prof = CrownAppProfile {
            tactile_mode: tactile,
            turn_adjust: turn,
            tool_cycle,
            tool_tactile_modes: BTreeMap::new(),
            press_turn_adjust: press_turn,
            short_press,
        };
        if !prof.is_empty() {
            crown.per_app.insert(app_sel.to_owned(), prof);
            record_setting_hit(state, dev_key);
        }
    } else {
        if let Some(tm) = tactile {
            crown.tactile_mode = tm;
        }
        if let Some(ta) = turn {
            crown.turn_adjust = Some(ta);
        }
        if !tool_cycle.is_empty() {
            crown.tool_cycle = tool_cycle;
        }
        if let Some(pta) = press_turn {
            crown.press_turn_adjust = Some(pta);
        }
        if let Some(sp) = short_press {
            crown.short_press = sp;
        }
        if let Some(t) = tap {
            crown.tap = t;
        }
        record_setting_hit(state, dev_key);
    }
}

fn parse_crown_tactile_mode(node: &XmlNode, params: &XmlNode) -> Option<CrownTactileMode> {
    if let Some(ratchet_bool) = params
        .attr_any(&["ratchet"])
        .or_else(|| node.attr_any(&["ratchet"]))
        .and_then(parse_legacy_bool)
    {
        return Some(if ratchet_bool {
            CrownTactileMode::Ratchet
        } else {
            CrownTactileMode::FreeSpin
        });
    }
    let mode_str = params
        .attr_any(&["mode", "tactilemode", "crownmode"])
        .or_else(|| node.attr_any(&["mode", "tactilemode", "crownmode"]))?;
    if mode_str.to_ascii_lowercase().contains("free") || mode_str == "0" {
        Some(CrownTactileMode::FreeSpin)
    } else {
        Some(CrownTactileMode::Ratchet)
    }
}

fn parse_crown_turn_spec(node: &XmlNode, params: &XmlNode) -> Option<RingAdjustSpec> {
    let rotate_node = node.child("turn").or_else(|| node.child("rotate")).unwrap_or(node);
    let rotate_params = rotate_node.child("params").unwrap_or(params);
    if let Some(tid) = rotate_node
        .attr_any(&["taskid", "task"])
        .and_then(parse_u32_auto)
    {
        return match tid {
            0x1_0059 | 0x1_0075 => Some(RingAdjustSpec::SystemVolume),
            0x1_005a => Some(RingAdjustSpec::VirtualDesktops),
            0x1_005b => Some(RingAdjustSpec::DisplayBrightness),
            0x1_005c | 0x1_0074 => Some(RingAdjustSpec::MediaTrack),
            0x1_005d => Some(RingAdjustSpec::ApplicationSwitcher),
            0x1_005f | 0x1_0066 => Some(RingAdjustSpec::BrowserTabs),
            0x1_0061 => Some(RingAdjustSpec::Zoom),
            0x1_0062 => Some(RingAdjustSpec::HistoryNavigation),
            0x1_0063 => {
                parse_dual_keystroke_pair(rotate_params).and_then(|(left_act, right_act)| {
                    Some(RingAdjustSpec::CustomPair {
                        decrement: Box::new(crate::binding::RingAction::new(left_act).ok()?),
                        increment: Box::new(crate::binding::RingAction::new(right_act).ok()?),
                    })
                })
            }
            0x1_0065 => {
                let dec = crate::binding::RingAction::new(Action::Undo).ok()?;
                let inc = crate::binding::RingAction::new(Action::Redo).ok()?;
                Some(RingAdjustSpec::CustomPair {
                    decrement: Box::new(dec),
                    increment: Box::new(inc),
                })
            }
            0x1_0067 => Some(RingAdjustSpec::HorizontalScroll),
            _ => None,
        };
    }
    match rotate_node
        .attr_any(&["function", "tool", "taskname"])?
        .to_ascii_lowercase()
        .as_str()
    {
        "volume" | "crownvolume" => Some(RingAdjustSpec::SystemVolume),
        "brightness" | "crownbrightness" => Some(RingAdjustSpec::DisplayBrightness),
        "zoom" | "crownzoom" => Some(RingAdjustSpec::Zoom),
        "tabs" | "crowntabscommand" | "tabnavigation" => Some(RingAdjustSpec::BrowserTabs),
        "desktop" | "desktops" | "crownswitchdesktop" => Some(RingAdjustSpec::VirtualDesktops),
        "appswitch" | "crownexposeappswitch" => Some(RingAdjustSpec::ApplicationSwitcher),
        "media" | "crownmediacontrol" => Some(RingAdjustSpec::MediaTrack),
        "brushsize" => Some(RingAdjustSpec::BrushSize),
        "hscroll" | "horizontalscroll" | "crownhscroll" => Some(RingAdjustSpec::HorizontalScroll),
        _ => None,
    }
}

// -- Primitive Numeric & Boolean Parsers --

fn parse_u32_auto(raw: &str) -> Option<u32> {
    let trimmed = raw.trim();
    if let Some(hex) = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
    {
        u32::from_str_radix(hex, 16).ok()
    } else {
        trimmed.parse::<u32>().ok()
    }
}

fn parse_u16_auto(raw: &str) -> Option<u16> {
    parse_u32_auto(raw).and_then(|v| u16::try_from(v).ok())
}

fn parse_legacy_bool(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "-1" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

// -- Unit Tests --

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::DeviceIdentity;
    use crate::device::{Capabilities, DeviceKind, DeviceModelInfo, DeviceTransports};

    #[test]
    fn xml_parser_handles_prolog_comments_cdata_self_closing_and_entities() {
        let doc = r#"<?xml version="1.0" encoding="utf-8"?>
        <!-- Top-level comment -->
        <root version='10.26.14' label="A &amp; B &lt;C&gt; &quot;D&quot; &apos;E&apos; &#65; &#x42;">
            <!-- Inner comment -->
            <empty flag="1"/>
            <script><![CDATA[x < y && y > z]]></script>
            <nested>  Hello &amp; World  </nested>
        </root>"#;

        let root = parse_xml(doc).expect("valid XML must parse");
        assert!(root.is_tag("ROOT"));
        assert_eq!(root.attr("Version"), Some("10.26.14"));
        assert_eq!(root.attr("label"), Some("A & B <C> \"D\" 'E' A B"));
        assert_eq!(root.children().len(), 3);
        assert_eq!(root.child("empty").and_then(|n| n.attr("flag")), Some("1"));
        assert_eq!(
            root.child("script").map(XmlNode::text),
            Some("x < y && y > z")
        );
        assert_eq!(
            root.child("nested").map(XmlNode::text),
            Some("Hello & World")
        );

        let _ = parse_xml("<unclosed>").unwrap_err();
        let _ = parse_xml("<a></b>").unwrap_err();
        let _ = parse_xml("<a x=\"&bogus;\"/>").unwrap_err();
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "end-to-end XML fixture verifying classic Options schema mapping in one test"
    )]
    fn imports_options_xml_apptable_tasks_keystrokes_gestures_and_duolink_mx_shift() {
        let mut existing = Config::default();
        existing.set_device_identity(
            "serial:1922mx2s01",
            DeviceIdentity {
                display_name: "MX Master 2S".to_owned(),
                model_info: Some(DeviceModelInfo {
                    entity_count: 1,
                    serial_number: None,
                    unit_id: [0; 4],
                    transports: DeviceTransports {
                        equad: true,
                        ..DeviceTransports::default()
                    },
                    model_ids: [0x4069, 0, 0],
                    extended_model_id: 0x06,
                }),
                codename: Some("MX Master 2S".to_owned()),
                kind: DeviceKind::Mouse,
                capabilities: Capabilities::default(),
                light_capabilities: None,
                driver_id: None,
                registry_model_id: Some("6b019".to_owned()),
                divertable_cids: Vec::new(),
                physical_layout: None,
            },
        );

        let options_xml = r#"<?xml version="1.0" encoding="utf-8"?>
        <useroptions>
            <useroption name="showLowBatteryNotifications" value="1" />
            <useroption name="showLockNotifications" value="0" />
            <useroption name="showBacklightingAdjustments" value="0" />
            <useroption name="showMicMuteNotifications" value="1" />
        </useroptions>"#;

        let apptable_xml = r#"<?xml version="1.0" encoding="utf-8"?>
        <apptable>
            <application id="{11111111-2222-3333-4444-555555555555}" path="C:\Program Files\Mozilla Firefox\firefox.exe" />
        </apptable>"#;

        let default_profile_xml = r#"<?xml version="1.0" encoding="utf-8"?>
        <profiles>
            <profile id="default" isdefault="1">
                <device modelid="0x6b019">
                    <feature id="0x1b04">
                        <controlids>
                            <controlid id="0x0052" taskid="0x10000">
                                <params ctrl="1" shift="1" vkey="84" />
                                <fn_link taskid="0x04" />
                            </controlid>
                            <controlid id="0x0053" taskid="0x10004">
                                <params exe="C:\Windows\notepad.exe" name="Notepad" />
                            </controlid>
                            <controlid id="0x0056" taskid="0x1000A">
                                <params weburl="www.logitech.com/support" />
                            </controlid>
                            <controlid id="0x00c3" taskid="0x1002c">
                                <actions>
                                    <action id="click" taskid="0x10053" />
                                    <action id="up" taskid="0x95" />
                                    <action id="down" taskid="0x94" />
                                    <action id="left" taskid="0x9f" />
                                    <action id="right" taskid="0x10a" />
                                </actions>
                                <fn_link taskid="0x1002c">
                                    <actions>
                                        <action id="click" taskid="0x04" />
                                        <action id="up" taskid="0x01" />
                                        <action id="down" taskid="0x02" />
                                        <action id="left" taskid="0x06" />
                                        <action id="right" taskid="0x05" />
                                    </actions>
                                </fn_link>
                            </controlid>
                            <controlid id="0x00c4" taskid="0x9d" />
                        </controlids>
                    </feature>
                    <feature id="0x2201" dpi1="1600" dpi2="800" />
                    <feature id="0x2110" mode="1" curForce="24" />
                    <feature id="0x2121" invert="1" smooth="1" />
                    <feature0x6501>
                        <gesture id="0x2e" actiongroup="thumbwheelzoom">
                            <fn_link actiongroup="thumbwheelvolume" />
                        </gesture>
                        <gesture id="0x64" taskid="0x96" />
                    </feature0x6501>
                </device>
                <device modelid="0x6b350">
                    <feature id="0x1b04">
                        <controlids>
                            <controlid id="0x010a" taskid="0x9e" />
                        </controlids>
                    </feature>
                    <feature id="0x40a3" fnInversion="1" />
                    <feature id="0x4521" mask="0x11" />
                    <feature id="0x4600" ratchet="0">
                        <turn taskid="0x10061" />
                        <tap taskid="0x04" />
                    </feature>
                </device>
            </profile>
            <profile id="11111111-2222-3333-4444-555555555555">
                <device modelid="6b019">
                    <controlids>
                        <controlid id="0x0053" taskid="0x4e" />
                    </controlids>
                    <feature id="0x2201" dpi1="2400" />
                    <feature id="0x2110" mode="2" enabled="0" />
                </device>
            </profile>
            <profile id="b230b36c-c624-40e3-a120-5486fdf4df0e">
                <device modelid="6b019">
                    <controlids>
                        <controlid id="0x0056" taskid="131073" taskname="brushSizeUp" />
                    </controlids>
                </device>
            </profile>
        </profiles>"#;

        let bundle = LegacyOptionsXmlBundle {
            options_xml: Some(options_xml.to_owned()),
            apptable_xml: Some(apptable_xml.to_owned()),
            profile_xmls: vec![("profiles/default.xml".to_owned(), default_profile_xml.to_owned())],
        };

        let plan = scan_legacy_options_bundle(&bundle, &existing).expect("bundle scan succeeds");
        assert_eq!(plan.report.devices.len(), 2);
        assert_eq!(plan.report.total_duolink_bindings, 3);
        assert_eq!(plan.report.total_app_profiles, 2);
        assert_eq!(plan.report.total_app_settings, 4);

        let mut target = existing.clone();
        let applied = plan.apply_to_config(&mut target, false);
        assert!(applied > 10);

        // 1. Verify `options.xml` mapping.
        assert!(target.app_settings.low_battery_notifications);
        assert_eq!(
            target.app_settings.battery_alerts,
            BatteryAlertSettings::options_plus_preset()
        );
        assert!(!target.app_settings.lock_key_notifications);
        assert!(!target.app_settings.popup_events.backlight);
        assert!(target.app_settings.popup_events.mic_mute);

        // 2. Verify MX Master 2S matched existing `serial:1922mx2s01`.
        let mouse = &target.devices["serial:1922mx2s01"];
        assert_eq!(
            mouse.bindings.get(&ButtonId::MiddleClick),
            Some(&Binding::Single(Action::CustomShortcut(
                "Ctrl+Shift+T".parse().expect("chord")
            )))
        );
        assert_eq!(
            mouse.bindings.get(&ButtonId::Back),
            Some(&Binding::Single(Action::OpenApplication(
                ApplicationTarget::new(r"C:\Windows\notepad.exe", "Notepad").expect("target")
            )))
        );
        assert_eq!(
            mouse.bindings.get(&ButtonId::Forward),
            Some(&Binding::Single(Action::OpenApplication(
                ApplicationTarget::new("https://www.logitech.com/support", "").expect("url")
            )))
        );
        assert_eq!(
            mouse.bindings.get(&ButtonId::DpiToggle),
            Some(&Binding::Single(Action::ToggleSmartShift))
        );
        assert_eq!(
            mouse.bindings.get(&ButtonId::ThumbwheelScrollUp),
            Some(&Binding::Single(Action::ZoomIn))
        );
        assert_eq!(
            mouse.bindings.get(&ButtonId::ThumbwheelScrollDown),
            Some(&Binding::Single(Action::ZoomOut))
        );
        assert_eq!(
            mouse.bindings.get(&ButtonId::ThumbwheelDoubleTap),
            Some(&Binding::Single(Action::SwitchApplications))
        );

        // Verify 5-way custom gesture on `0x00c3` + DuoLink 5-way gesture in `gshift_gesture_bindings`.
        let Some(Binding::Gesture(gmap)) = mouse.bindings.get(&ButtonId::GestureButton) else {
            panic!("expected 5-way Binding::Gesture on GestureButton");
        };
        assert_eq!(gmap.get(&GestureDirection::Up), Some(&Action::MaximizeWindow));
        assert_eq!(gmap.get(&GestureDirection::Left), Some(&Action::SnapWindowLeft));

        assert_eq!(
            mouse.gshift_bindings.get(&ButtonId::MiddleClick),
            Some(&Action::PlayPause)
        );
        assert_eq!(
            mouse.gshift_bindings.get(&ButtonId::ThumbwheelScrollUp),
            Some(&Action::VolumeUp)
        );
        let fn_gestures = mouse
            .gshift_gesture_bindings
            .get(&ButtonId::GestureButton)
            .expect("DuoLink 5-way gesture map");
        assert_eq!(fn_gestures.get(&GestureDirection::Click), Some(&Action::PlayPause));
        assert_eq!(fn_gestures.get(&GestureDirection::Up), Some(&Action::VolumeUp));
        assert_eq!(fn_gestures.get(&GestureDirection::Right), Some(&Action::NextTrack));

        // Verify DPI, presets, SmartShift, Scroll, and per-app profiles (`apptable.xml` + built-in Photoshop GUID).
        assert_eq!(mouse.dpi, Some(Dpi::new(1600)));
        assert_eq!(mouse.dpi_presets, vec![Dpi::new(800), Dpi::new(1600)]);
        assert_eq!(mouse.smartshift.map(|s| s.mode), Some(WheelMode::Free));
        assert!(mouse.invert_scroll);
        assert!(mouse.smooth_wheel_policy.is_some());
        assert_eq!(
            mouse
                .per_app_bindings
                .get("exe:firefox.exe")
                .and_then(|m| m.get(&ButtonId::Back)),
            Some(&Binding::Single(Action::Copy))
        );
        assert_eq!(
            mouse.per_app_dpi.get("exe:firefox.exe"),
            Some(&Dpi::new(2400))
        );
        assert_eq!(
            mouse
                .per_app_smartshift
                .get("exe:firefox.exe")
                .map(|s| s.auto_disengage),
            Some(SmartShiftAutoDisengage::Permanent)
        );
        assert_eq!(
            mouse
                .per_app_bindings
                .get("exe:Photoshop.exe")
                .and_then(|m| m.get(&ButtonId::Forward)),
            Some(&Binding::Single(Action::BrushSizeUp))
        );

        // 3. Verify Craft keyboard (`model:6b350`) received automatic `fn_triggers_mx_shift = true`,
        // `fn_lock`, `disabled_keys`, and `crown` configuration!
        let craft = &target.devices["model:6b350"];
        assert!(
            craft.fn_triggers_mx_shift,
            "DuoLink bindings in bundle must enable fn_triggers_mx_shift on imported keyboards"
        );
        assert_eq!(craft.fn_lock, Some(true));
        assert_eq!(
            craft.disabled_keys,
            Some(BTreeSet::from([
                DisableKey::CapsLock,
                DisableKey::WindowsCommand
            ]))
        );
        let crown = craft.crown.as_ref().expect("Crown config present");
        assert_eq!(crown.tactile_mode, CrownTactileMode::FreeSpin);
        assert_eq!(crown.turn_adjust, Some(RingAdjustSpec::Zoom));
        assert_eq!(crown.tap, Action::PlayPause);
    }

    #[test]
    fn imports_pointer_speed_touchpad_button_swap_and_honors_merge_vs_overwrite() {
        let xml = r#"<?xml version="1.0" encoding="utf-8"?>
        <devices>
            <device modelid="0x4101" swapButtons="1">
                <feature id="0x2205" pointerSpeed="384" />
                <feature id="0x6501">
                    <gesture id="0x21" gesturetaskid="0x0" />
                    <gesture id="0x2d" gesturetaskid="0x3" />
                    <gesture id="0x2a" gesturetaskid="0x5" />
                    <gesture id="0x2b" gesturetaskid="0x0" />
                    <gesture id="0x54" gesturetaskid="0x0" />
                    <gesture id="0x14" cur="15" />
                </feature>
                <controlids>
                    <controlid id="0x0053" taskid="0x4e" />
                </controlids>
            </device>
        </devices>"#;

        let bundle = LegacyOptionsXmlBundle {
            options_xml: None,
            apptable_xml: None,
            profile_xmls: vec![("devices/4101.xml".to_owned(), xml.to_owned())],
        };
        let plan = scan_legacy_options_bundle(&bundle, &Config::default()).expect("scan succeeds");

        let mut dest = Config::default();
        dest.set_binding("model:4101", ButtonId::Back, Binding::Single(Action::Paste));
        dest.set_pointer_speed("model:4101", PointerSpeed::DEFAULT);

        // Merge (`overwrite = false`) preserves existing Back binding and pointer_speed,
        // while importing unset touchpad and swap_left_right settings.
        plan.apply_to_config(&mut dest, false);
        let dev = &dest.devices["model:4101"];
        assert_eq!(
            dev.bindings.get(&ButtonId::Back),
            Some(&Binding::Single(Action::Paste))
        );
        assert_eq!(dev.pointer_speed, Some(PointerSpeed::DEFAULT));
        assert!(dev.swap_left_right);
        let tp = dev.touchpad.as_ref().expect("touchpad config imported");
        assert!(!tp.tap_to_click);
        assert!(!tp.natural_scroll);
        assert!(tp.horizontal_scroll);
        assert!(!tp.vertical_scroll);
        assert!(!tp.pinch_to_zoom);
        assert_eq!(tp.scroll_speed_percent, 150);

        // Overwrite (`overwrite = true`) replaces Back binding and pointer_speed (`384`).
        plan.apply_to_config(&mut dest, true);
        let dev_overwritten = &dest.devices["model:4101"];
        assert_eq!(
            dev_overwritten.bindings.get(&ButtonId::Back),
            Some(&Binding::Single(Action::Copy))
        );
        assert_eq!(
            dev_overwritten.pointer_speed,
            Some(PointerSpeed::clamped(384))
        );
    }

    #[cfg(feature = "fs")]
    #[test]
    fn scan_legacy_options_dir_reads_multi_file_tree_strictly_read_only() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        fs::create_dir_all(root.join("profiles")).expect("mkdir profiles");
        fs::create_dir_all(root.join("devices")).expect("mkdir devices");

        fs::write(
            root.join("options.xml"),
            r#"<useroptions><useroption name="showLowBatteryNotifications" value="1"/></useroptions>"#,
        )
        .expect("write options.xml");
        fs::write(
            root.join("apptable.xml"),
            r#"<apptable><application id="app-vscode" path="C:\Users\Test\Code.exe"/></apptable>"#,
        )
        .expect("write apptable.xml");
        fs::write(
            root.join("profiles/app-vscode.xml"),
            r#"<profile id="app-vscode"><device modelid="0x6b015"><controlids><controlid id="0x0052" taskid="0x86"/></controlids></device></profile>"#,
        )
        .expect("write profile xml");
        fs::write(
            root.join("devices/6b015.xml"),
            r#"<device modelid="0x6b015" serial="M720SN99"><feature id="0x2201" dpi1="1000"/></device>"#,
        )
        .expect("write device xml");

        let plan =
            scan_legacy_options_dir(root, &Config::default()).expect("directory scan succeeds");
        let mut cfg = Config::default();
        plan.apply_to_config(&mut cfg, true);

        assert_eq!(cfg.dpi("serial:m720sn99"), Some(Dpi::new(1000)));
        assert_eq!(
            cfg.devices
                .get("model:6b015")
                .and_then(|d| d.per_app_bindings.get("exe:Code.exe"))
                .and_then(|m| m.get(&ButtonId::MiddleClick)),
            Some(&Binding::Single(Action::Undo))
        );
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "end-to-end XML fixture verifying v16 Classic Gems import mapping in one test"
    )]
    fn imports_v16_freehand_duolink_per_app_gestures_scroll_crown_cycle_and_classic_tasks() {
        let xml = r#"<?xml version="1.0" encoding="utf-8"?>
        <profiles>
            <profile id="default" isdefault="1">
                <device modelid="0x6b023">
                    <controlids>
                        <control id="0x00d7">
                            <fn_link>
                                <actions>
                                    <action id="up" taskid="0x01" />
                                    <action id="down" taskid="0x02" />
                                    <action id="left" taskid="0x06" />
                                    <action id="right" taskid="0x05" />
                                </actions>
                            </fn_link>
                        </control>
                        <control id="0x00c4" actiongroup="dpishift" />
                        <control id="0x0052" taskid="0x10040">
                            <params ctrl="1" button="1" count="2" />
                        </control>
                        <control id="0x0053" taskid="0x07" />
                        <control id="0x0056" taskid="0x92" />
                        <control id="0x005b" taskid="0xc3" />
                        <control id="0x005d" taskid="0x0e" />
                    </controlids>
                    <appspecificpointscrollsettings>
                        <app exepath="C:\Program Files\Adobe\Photoshop.exe"
                             dpi="1200"
                             invertScroll="1"
                             thumbwheelSensitivity="80"
                             invertThumbwheel="1" />
                    </appspecificpointscrollsettings>
                    <feature0x6501>
                        <gesture id="0x63" taskid="0x1d" />
                        <gesture id="0x64" taskid="0x10001" />
                    </feature0x6501>
                </device>
                <device modelid="0x6b350">
                    <controlids>
                        <control id="0x0101" taskid="0x10002" />
                        <control id="0x0102" taskid="0x10003" />
                    </controlids>
                    <crown ratchet="1">
                        <tools>
                            <tool function="brushsize" />
                            <tool function="zoom" />
                            <tool function="hscroll" />
                        </tools>
                    </crown>
                </device>
            </profile>
            <profile id="b230b36c-c624-40e3-a120-5486fdf4df0e">
                <device modelid="0x6b023">
                    <controlids>
                        <control id="0x00c3" taskid="0x1002c">
                            <actions>
                                <action id="click" taskid="0x37" />
                                <action id="up" taskid="0x33" />
                                <action id="down" taskid="0x35" />
                            </actions>
                        </control>
                        <control id="0x00d7">
                            <fn_link actiongroup="mediagestures" />
                        </control>
                    </controlids>
                </device>
            </profile>
        </profiles>"#;

        let bundle = LegacyOptionsXmlBundle {
            options_xml: None,
            apptable_xml: None,
            profile_xmls: vec![("profiles/default.xml".into(), xml.into())],
        };
        let plan = scan_legacy_options_bundle(&bundle, &Config::default()).expect("scan");
        let mut cfg = Config::default();
        plan.apply_to_config(&mut cfg, true);

        let mouse = &cfg.devices["model:6b023"];
        assert_eq!(
            mouse.fn_freehand_gestures.get(&GestureDirection::Up),
            Some(&Action::VolumeUp)
        );
        assert_eq!(
            mouse.fn_freehand_gestures.get(&GestureDirection::Right),
            Some(&Action::NextTrack)
        );
        assert_eq!(
            mouse
                .per_app_fn_freehand_gestures
                .get("exe:Photoshop.exe")
                .and_then(|m| m.get(&GestureDirection::Click)),
            Some(&Action::PlayPause)
        );
        assert_eq!(
            mouse.bindings.get(&ButtonId::DpiToggle),
            Some(&Binding::Single(Action::InteractiveDpiControl))
        );
        assert_eq!(
            mouse.bindings.get(&ButtonId::MiddleClick),
            Some(&Binding::Single(Action::ModifiedClick(
                ModifiedClick::with_count(
                    "Ctrl".parse().unwrap(),
                    MouseButton::Left,
                    ClickCount::Double,
                )
            )))
        );
        assert_eq!(
            mouse.bindings.get(&ButtonId::Back),
            Some(&Binding::Single(Action::MediaStop))
        );
        assert_eq!(
            mouse.bindings.get(&ButtonId::Forward),
            Some(&Binding::Single(Action::OpenFluentLogi))
        );
        assert_eq!(
            mouse.bindings.get(&ButtonId::WheelTiltLeft),
            Some(&Binding::Single(Action::ContextMenu))
        );
        assert_eq!(
            mouse.bindings.get(&ButtonId::WheelTiltRight),
            Some(&Binding::Single(Action::OpenDefaultMail))
        );
        assert_eq!(
            mouse.bindings.get(&ButtonId::Thumbwheel),
            Some(&Binding::Single(Action::OpenMediaPlayer))
        );
        assert_eq!(
            mouse.bindings.get(&ButtonId::ThumbwheelDoubleTap),
            Some(&Binding::Single(Action::SignOut))
        );
        assert_eq!(
            mouse.per_app_invert_scroll.get("exe:Photoshop.exe"),
            Some(&true)
        );
        assert_eq!(
            mouse.per_app_thumbwheel_sensitivity.get("exe:Photoshop.exe"),
            Some(&ThumbwheelSensitivity::from_rounded(80.0))
        );
        assert_eq!(
            mouse.per_app_invert_thumbwheel.get("exe:Photoshop.exe"),
            Some(&true)
        );
        let Some(Binding::Gesture(ps_gesture)) = mouse
            .per_app_bindings
            .get("exe:Photoshop.exe")
            .and_then(|m| m.get(&ButtonId::GestureButton))
        else {
            panic!("expected full Binding::Gesture preserved in per_app_bindings");
        };
        assert_eq!(ps_gesture.get(&GestureDirection::Up), Some(&Action::ZoomIn));
        assert_eq!(
            ps_gesture.get(&GestureDirection::Down),
            Some(&Action::ZoomOut)
        );

        let craft = &cfg.devices["model:6b350"];
        assert!(craft.fn_triggers_mx_shift);
        assert_eq!(
            craft.bindings.get(&ButtonId::control(0x0101)),
            Some(&Binding::Single(Action::ShutDown))
        );
        assert_eq!(
            craft.bindings.get(&ButtonId::control(0x0102)),
            Some(&Binding::Single(Action::Hibernate))
        );
        let crown = craft.crown.as_ref().expect("crown imported");
        assert_eq!(
            crown.tool_cycle,
            vec![
                RingAdjustSpec::BrushSize,
                RingAdjustSpec::Zoom,
                RingAdjustSpec::HorizontalScroll,
            ]
        );
    }

    #[test]
    fn imports_v17_pan_touch_space_drag_zoom_rotate_interactive_dpi_and_tilt_gestures() {
        let xml = r#"<?xml version="1.0" encoding="utf-8"?>
        <profiles>
            <profile id="default" isdefault="1">
                <device modelid="0x6b023">
                    <controlids>
                        <control id="0x0052" taskid="0x10087" />
                        <control id="0x0053" taskid="0x1002a" />
                        <control id="0x0056" taskid="0x10029" />
                        <control id="0x00c4" taskid="0x10110" />
                        <control id="0x00c3" actiongroup="win8nav" taskid="0x1002a" />
                        <control id="0x01a0" actiongroup="zoomrotate" taskid="0x10029" />
                        <control id="0x005b">
                            <actions>
                                <action id="click" taskid="0x3f" />
                                <action id="up" taskid="0x01" />
                                <action id="down" taskid="0x02" />
                                <action id="left" taskid="0x06" />
                                <action id="right" taskid="0x05" />
                            </actions>
                        </control>
                        <control id="0x005d" actiongroup="mediagestures" />
                    </controlids>
                </device>
            </profile>
        </profiles>"#;

        let bundle = LegacyOptionsXmlBundle {
            options_xml: None,
            apptable_xml: None,
            profile_xmls: vec![("profiles/default.xml".into(), xml.into())],
        };
        let plan = scan_legacy_options_bundle(&bundle, &Config::default()).expect("scan");
        let mut cfg = Config::default();
        plan.apply_to_config(&mut cfg, true);

        let mouse = &cfg.devices["model:6b023"];
        assert_eq!(
            mouse.bindings.get(&ButtonId::MiddleClick),
            Some(&Binding::Single(Action::PanSpaceDrag))
        );
        assert_eq!(
            mouse.bindings.get(&ButtonId::Back),
            Some(&Binding::Single(Action::PanTouch))
        );
        assert_eq!(
            mouse.bindings.get(&ButtonId::Forward),
            Some(&Binding::Single(Action::ZoomRotate2D))
        );
        assert_eq!(
            mouse.bindings.get(&ButtonId::DpiToggle),
            Some(&Binding::Single(Action::InteractiveDpiControl))
        );

        // Named preset gesture groups (`win8nav` and `zoomrotate`) remain intact.
        let Some(Binding::Gesture(win8_map)) = mouse.bindings.get(&ButtonId::GestureButton) else {
            panic!("expected win8nav Binding::Gesture on GestureButton");
        };
        assert_eq!(
            win8_map.get(&GestureDirection::Left),
            Some(&Action::SwitchApplications)
        );
        let Some(Binding::Gesture(zr_map)) = mouse.bindings.get(&ButtonId::HapticPanel) else {
            panic!("expected zoomrotate Binding::Gesture on HapticPanel");
        };
        assert_eq!(zr_map.get(&GestureDirection::Up), Some(&Action::ZoomIn));
        assert_eq!(
            zr_map.get(&GestureDirection::Click),
            Some(&Action::ZoomReset)
        );

        // Tilt switches (`0x005b` and `0x005d`) store 4-way/5-way Binding::Gesture maps.
        let Some(Binding::Gesture(tilt_left)) = mouse.bindings.get(&ButtonId::WheelTiltLeft) else {
            panic!("expected 5-way Binding::Gesture on WheelTiltLeft (0x005b)");
        };
        assert_eq!(
            tilt_left.get(&GestureDirection::Click),
            Some(&Action::HorizontalScrollLeft)
        );
        assert_eq!(
            tilt_left.get(&GestureDirection::Up),
            Some(&Action::VolumeUp)
        );
        let Some(Binding::Gesture(tilt_right)) = mouse.bindings.get(&ButtonId::WheelTiltRight)
        else {
            panic!("expected preset Binding::Gesture on WheelTiltRight (0x005d)");
        };
        assert_eq!(
            tilt_right.get(&GestureDirection::Click),
            Some(&Action::PlayPause)
        );
        assert_eq!(
            tilt_right.get(&GestureDirection::Right),
            Some(&Action::NextTrack)
        );
    }
}
