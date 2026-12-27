//! Persistent user-supplied hardware images and visual layout overrides.
//!
//! Every target lives inside its own self-contained folder under
//! [`openlogi_core::paths::custom_hardware_dir`]:
//! - Portable builds (`fluentlogi-installation.json` with
//!   `"source": "windows-portable"`): `<portable_root>\data\custom_hardware\<slug>\`
//! - Installed Windows builds (`.msi`):
//!   `%APPDATA%\FluentLogi\data\custom_hardware\<slug>\`
//! - Unix builds: `$XDG_DATA_HOME/fluentlogi/custom_hardware/<slug>/`
//!
//! Keeping user hardware assets outside `data/assets` guarantees that
//! `Settings -> Assets -> Clear cache` and depot re-syncs never delete custom
//! photos or marker adjustments, and storing strictly relative filenames
//! (`stage.png`, `hero.png`, `side.png`) inside `layout.toml` keeps portable
//! copies 100% relocatable across drives and USB sticks.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use atomic_write_file::AtomicWriteFile;
use flate2::Compression;
use flate2::read::DeflateDecoder;
use flate2::write::DeflateEncoder;
use openlogi_assets::http::safe_component_path;
use openlogi_core::binding::{ButtonId, Cid};
use serde::{Deserialize, Serialize};
use tracing::warn;

use crate::features::keyboard::function_row::KeyTarget;
use crate::features::mouse::hotspots::MouseControlId;
use crate::services::assets::read_image_dimensions_pub;

/// Current on-disk schema version for `layout.toml`.
pub const SCHEMA_VERSION: u32 = 1;
/// File name of the per-target hardware layout manifest.
pub const LAYOUT_FILE_NAME: &str = "layout.toml";
/// Maximum accepted source image file size (`32 MiB`).
const MAX_IMAGE_FILE_BYTES: u64 = 32 * 1024 * 1024;
/// Maximum accepted uncompressed hardware pack `.zip` payload (`64 MiB`).
const MAX_PACK_UNCOMPRESSED_BYTES: u64 = 64 * 1024 * 1024;
/// Minimum accepted custom image dimension on either axis.
const MIN_IMAGE_DIM: u32 = 32;
/// Maximum accepted custom image dimension on either axis.
const MAX_IMAGE_DIM: u32 = 8192;

/// Whether a custom layout targets every device sharing a model/depot or one
/// specific physical unit (`config_key`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HardwareScope {
    /// Model-wide scope (default): applies to every device matching the depot
    /// or model key.
    Model(String),
    /// Physical unit scope: applies only to the device with this `config_key`.
    Unit(String),
}

impl HardwareScope {
    /// Canonical filesystem directory slug under `custom_hardware_dir()`.
    #[must_use]
    pub fn slug(&self) -> String {
        match self {
            Self::Model(raw) => model_scope_slug(raw),
            Self::Unit(raw) => unit_scope_slug(raw),
        }
    }

    /// Whether this scope targets a single physical device unit.
    #[must_use]
    pub const fn is_unit(&self) -> bool {
        matches!(self, Self::Unit(_))
    }
}

/// Sanitize a raw identifier into a strict lowercase ASCII `[a-z0-9_-]` slug
/// safe for a single filesystem path component.
#[must_use]
pub fn sanitize_slug(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(80));
    let mut prev_underscore = false;
    for ch in raw.chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_alphanumeric() || lower == '-' {
            out.push(lower);
            prev_underscore = false;
        } else if !prev_underscore && !out.is_empty() {
            out.push('_');
            prev_underscore = true;
        }
        if out.len() >= 80 {
            break;
        }
    }
    let trimmed = out.trim_matches('_').to_owned();
    if trimmed.is_empty() {
        "device".to_owned()
    } else {
        trimmed
    }
}

/// Directory slug for a model/depot-scoped custom hardware pack.
#[must_use]
pub fn model_scope_slug(depot_or_model: &str) -> String {
    format!("depot_{}", sanitize_slug(depot_or_model))
}

/// Directory slug for a unit-scoped custom hardware pack.
#[must_use]
pub fn unit_scope_slug(config_key: &str) -> String {
    format!("unit_{}", sanitize_slug(config_key))
}

/// Which image slot inside a device's custom hardware directory is being edited.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CustomImageSlot {
    /// Primary stage photo used in `Buttons` and `Keys`.
    Stage,
    /// Optional Home gallery hero image (falls back to `Stage` when unset).
    Hero,
    /// Optional gaming-mouse side view drawn left of the main render.
    Side,
}

impl CustomImageSlot {
    /// Base filename stem for this slot.
    #[must_use]
    pub const fn stem(self) -> &'static str {
        match self {
            Self::Stage => "stage",
            Self::Hero => "hero",
            Self::Side => "side",
        }
    }
}

/// Side of the mouse render a callout card is assigned to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CustomMouseSide {
    Left,
    Right,
}

/// Perimeter band around a keyboard render a key callout badge is assigned to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CustomKeyBand {
    Top,
    Bottom,
    Left,
    Right,
}

/// Per-control visual override for one mouse button or thumb-wheel target.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MouseControlOverride {
    /// Normalized anchor X coordinate (`0.0..=1.0`) across rendered `mouse_w`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x_frac: Option<f32>,
    /// Normalized anchor Y coordinate (`0.0..=1.0`) across rendered `mouse_h`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y_frac: Option<f32>,
    /// Explicit callout side (`Left` or `Right`); `None` uses automatic side split.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub side: Option<CustomMouseSide>,
    /// Optional pinned vertical card center (`-0.25..=1.25` of `mouse_h`);
    /// `None` uses automatic uniform `spread_in_order` spacing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card_y_frac: Option<f32>,
    /// Optional custom leader-line elbow X fraction (`-0.25..=1.25` of `mouse_w`);
    /// `None` uses automatic 45-degree routing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub elbow_x_frac: Option<f32>,
    /// Hide this hotspot/card in normal view when `true`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hidden: bool,
}

impl MouseControlOverride {
    /// Whether every override field is unset/default.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.x_frac.is_none()
            && self.y_frac.is_none()
            && self.side.is_none()
            && self.card_y_frac.is_none()
            && self.elbow_x_frac.is_none()
            && !self.hidden
    }
}

/// Per-key visual override for one keyboard or keypad slot.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct KeyboardControlOverride {
    /// Normalized keycap anchor X coordinate (`0.0..=1.0`) across `img_w`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x_frac: Option<f32>,
    /// Normalized keycap anchor Y coordinate (`0.0..=1.0`) across `img_h`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y_frac: Option<f32>,
    /// Explicit perimeter band (`Top`, `Bottom`, `Left`, `Right`); `None` uses
    /// automatic 4-side band classification.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub band: Option<CustomKeyBand>,
    /// Optional manual card position along the band (`0.0..=1.0`); `None` uses
    /// automatic `spread_in_order` / `spread_at_offsets` spacing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card_offset_frac: Option<f32>,
    /// Optional custom leader elbow bend fraction (`0.0..=1.0`); `None` uses
    /// automatic parallel-slope routing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub elbow_frac: Option<f32>,
    /// Promote an `InspectorOnly` control onto the photo (`Some(true)`) or hide
    /// a callout back to the inspector (`Some(false)`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placed: Option<bool>,
}

impl KeyboardControlOverride {
    /// Whether every override field is unset/default.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.x_frac.is_none()
            && self.y_frac.is_none()
            && self.band.is_none()
            && self.card_offset_frac.is_none()
            && self.elbow_frac.is_none()
            && self.placed.is_none()
    }
}

const fn default_schema_version() -> u32 {
    SCHEMA_VERSION
}

/// On-disk `layout.toml` schema for one device model or unit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CustomHardwareLayout {
    /// Schema revision for forward compatibility.
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    /// Human-readable device label surfaced in `Settings -> Developer`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    /// Relative filename (`stage.png` / `stage.webp`) inside this target dir.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage_image: Option<String>,
    /// Relative filename (`hero.png` / `hero.webp`) inside this target dir.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hero_image: Option<String>,
    /// Relative filename (`side.png` / `side.webp`) inside this target dir.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub side_image: Option<String>,
    /// Whether to keep the stock inter-key RGB glow mask when a custom stage
    /// photo replaces the factory keyboard render.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub keep_keyboard_glow: bool,
    /// Per-control mouse hotspot, card side, and leader-line overrides.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub mouse_controls: BTreeMap<String, MouseControlOverride>,
    /// Per-key keyboard hotspot, callout band, and leader-line overrides.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub keyboard_controls: BTreeMap<String, KeyboardControlOverride>,
}

impl Default for CustomHardwareLayout {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            display_name: None,
            stage_image: None,
            hero_image: None,
            side_image: None,
            keep_keyboard_glow: false,
            mouse_controls: BTreeMap::new(),
            keyboard_controls: BTreeMap::new(),
        }
    }
}

impl CustomHardwareLayout {
    /// Remove empty no-op override entries before saving.
    pub fn prune_empty(&mut self) {
        self.mouse_controls.retain(|_, ov| !ov.is_empty());
        self.keyboard_controls.retain(|_, ov| !ov.is_empty());
    }

    /// Number of controls/keys carrying an active visual override.
    #[must_use]
    pub fn override_count(&self) -> usize {
        self.mouse_controls
            .values()
            .filter(|ov| !ov.is_empty())
            .count()
            + self
                .keyboard_controls
                .values()
                .filter(|ov| !ov.is_empty())
                .count()
    }

    /// Whether at least one custom image slot is populated.
    #[must_use]
    pub const fn has_any_image(&self) -> bool {
        self.stage_image.is_some() || self.hero_image.is_some() || self.side_image.is_some()
    }

    /// Whether this layout carries zero custom images and zero overrides.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        !self.has_any_image() && self.override_count() == 0 && !self.keep_keyboard_glow
    }

    /// Relative filename configured for `slot`.
    #[must_use]
    pub fn image_filename(&self, slot: CustomImageSlot) -> Option<&str> {
        match slot {
            CustomImageSlot::Stage => self.stage_image.as_deref(),
            CustomImageSlot::Hero => self.hero_image.as_deref(),
            CustomImageSlot::Side => self.side_image.as_deref(),
        }
    }

    /// Set or clear the relative filename configured for `slot`.
    pub fn set_image_filename(&mut self, slot: CustomImageSlot, filename: Option<String>) {
        match slot {
            CustomImageSlot::Stage => self.stage_image = filename,
            CustomImageSlot::Hero => self.hero_image = filename,
            CustomImageSlot::Side => self.side_image = filename,
        }
    }

    /// Clear every manual card rail pin and custom elbow while keeping anchor
    /// coordinates and side/band assignments intact.
    pub fn clear_manual_card_spacing(&mut self) {
        for ov in self.mouse_controls.values_mut() {
            ov.card_y_frac = None;
            ov.elbow_x_frac = None;
        }
        for ov in self.keyboard_controls.values_mut() {
            ov.card_offset_frac = None;
            ov.elbow_frac = None;
        }
        self.prune_empty();
    }
}

/// Summary row shown in `Settings -> Developer` for each customized target.
#[expect(
    clippy::struct_excessive_bools,
    reason = "flat UI summary flags for unit scope and each optional image slot"
)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomHardwareSummary {
    pub slug: String,
    pub display_name: String,
    pub is_unit_scope: bool,
    pub has_stage_image: bool,
    pub has_hero_image: bool,
    pub has_side_image: bool,
    pub override_count: usize,
    pub total_bytes: u64,
    pub dir_path: PathBuf,
}

/// Encode a [`MouseControlId`] into a stable canonical `layout.toml` key.
#[must_use]
pub fn encode_mouse_control(id: MouseControlId) -> String {
    match id {
        MouseControlId::ThumbwheelRotation => "thumbwheel".to_owned(),
        MouseControlId::Button(button) => match button {
            ButtonId::LeftClick => "left_click".to_owned(),
            ButtonId::RightClick => "right_click".to_owned(),
            ButtonId::MiddleClick => "middle_click".to_owned(),
            ButtonId::Back => "back".to_owned(),
            ButtonId::Forward => "forward".to_owned(),
            ButtonId::DpiToggle => "dpi_toggle".to_owned(),
            ButtonId::GestureButton => "gesture_button".to_owned(),
            ButtonId::WheelTiltLeft => "wheel_tilt_left".to_owned(),
            ButtonId::WheelTiltRight => "wheel_tilt_right".to_owned(),
            ButtonId::ThumbwheelScrollUp => "thumbwheel_up".to_owned(),
            ButtonId::ThumbwheelScrollDown => "thumbwheel_down".to_owned(),
            ButtonId::Thumbwheel => "thumbwheel_tap".to_owned(),
            ButtonId::HapticPanel => "haptic_panel".to_owned(),
            ButtonId::G6 => "g6".to_owned(),
            ButtonId::G7 => "g7".to_owned(),
            ButtonId::G8 => "g8".to_owned(),
            ButtonId::G9 => "g9".to_owned(),
            ButtonId::MainWheelUp => "main_wheel_up".to_owned(),
            ButtonId::MainWheelDown => "main_wheel_down".to_owned(),
            ButtonId::Control(cid) => format!("cid:0x{:04x}", cid.raw()),
            other => format!("button:{other:?}"),
        },
    }
}

/// Decode a canonical `layout.toml` key back into a [`MouseControlId`].
#[must_use]
pub fn decode_mouse_control(key: &str) -> Option<MouseControlId> {
    match key {
        "thumbwheel" => Some(MouseControlId::ThumbwheelRotation),
        "left_click" => Some(MouseControlId::Button(ButtonId::LeftClick)),
        "right_click" => Some(MouseControlId::Button(ButtonId::RightClick)),
        "middle_click" => Some(MouseControlId::Button(ButtonId::MiddleClick)),
        "back" => Some(MouseControlId::Button(ButtonId::Back)),
        "forward" => Some(MouseControlId::Button(ButtonId::Forward)),
        "dpi_toggle" => Some(MouseControlId::Button(ButtonId::DpiToggle)),
        "gesture_button" => Some(MouseControlId::Button(ButtonId::GestureButton)),
        "wheel_tilt_left" => Some(MouseControlId::Button(ButtonId::WheelTiltLeft)),
        "wheel_tilt_right" => Some(MouseControlId::Button(ButtonId::WheelTiltRight)),
        "thumbwheel_up" => Some(MouseControlId::Button(ButtonId::ThumbwheelScrollUp)),
        "thumbwheel_down" => Some(MouseControlId::Button(ButtonId::ThumbwheelScrollDown)),
        "thumbwheel_tap" => Some(MouseControlId::Button(ButtonId::Thumbwheel)),
        "haptic_panel" => Some(MouseControlId::Button(ButtonId::HapticPanel)),
        "g6" => Some(MouseControlId::Button(ButtonId::G6)),
        "g7" => Some(MouseControlId::Button(ButtonId::G7)),
        "g8" => Some(MouseControlId::Button(ButtonId::G8)),
        "g9" => Some(MouseControlId::Button(ButtonId::G9)),
        "main_wheel_up" => Some(MouseControlId::Button(ButtonId::MainWheelUp)),
        "main_wheel_down" => Some(MouseControlId::Button(ButtonId::MainWheelDown)),
        other => other
            .strip_prefix("cid:0x")
            .and_then(|hex| u16::from_str_radix(hex, 16).ok())
            .map(|raw| MouseControlId::Button(ButtonId::Control(Cid::new(raw)))),
    }
}

/// Encode a keyboard [`KeyTarget`] into a stable physical-key `layout.toml` key
/// (page- and profile-independent so one position applies across pages/profiles).
#[must_use]
pub fn encode_key_target(target: &KeyTarget) -> String {
    match target {
        KeyTarget::Control(button) => match button.cid() {
            Some(cid) => format!("cid:0x{:04x}", cid.raw()),
            None => encode_mouse_control(MouseControlId::Button(*button)),
        },
        KeyTarget::FunctionKey(trigger) => format!("fn:{trigger}"),
        KeyTarget::Grid(slot) => {
            let pos = slot.key.position();
            format!("grid:{}:{}", pos.row, pos.col)
        }
        KeyTarget::GKey(slot) => format!("gkey:{}", slot.key.label()),
        KeyTarget::ModeKey(mode) => format!("mode:{}", mode.label()),
    }
}

/// Return the default on-disk `custom_hardware` directory for this runtime
/// (portable `<portable_root>\data\custom_hardware` or installed
/// `%APPDATA%\FluentLogi\data\custom_hardware`).
pub fn custom_hardware_root() -> Result<PathBuf> {
    openlogi_core::paths::custom_hardware_dir().context("resolve custom hardware directory")
}

/// Validate a single-segment relative image filename (`stage.png`, etc.).
fn validate_relative_image_name(name: &str) -> Result<&str> {
    if name.is_empty()
        || name.contains('/')
        || name.contains('\\')
        || name.contains("..")
        || !matches!(
            name,
            "stage.png" | "stage.webp" | "hero.png" | "hero.webp" | "side.png" | "side.webp"
        )
    {
        bail!("unsupported or unsafe custom image filename: {name}");
    }
    Ok(name)
}

/// Resolve a validated target directory under `root`.
pub fn target_dir(root: &Path, slug: &str) -> Result<PathBuf> {
    let clean = sanitize_slug(slug);
    if clean != slug {
        bail!("invalid custom hardware slug: {slug}");
    }
    safe_component_path(root, &clean, "custom hardware target")
        .context("validate custom hardware target path")
}

/// Resolve a validated custom image file inside `<root>/<slug>/<filename>`.
#[must_use]
pub fn resolve_image_path(root: &Path, slug: &str, relative_name: &str) -> Option<PathBuf> {
    let name = validate_relative_image_name(relative_name).ok()?;
    let dir = target_dir(root, slug).ok()?;
    let path = safe_component_path(&dir, name, "custom hardware image").ok()?;
    path.is_file().then_some(path)
}

/// Load `layout.toml` for `slug` under `root`, or `None` when absent or unreadable.
#[must_use]
pub fn load_layout(root: &Path, slug: &str) -> Option<CustomHardwareLayout> {
    let dir = target_dir(root, slug).ok()?;
    let manifest_path = dir.join(LAYOUT_FILE_NAME);
    let raw = fs::read_to_string(&manifest_path).ok()?;
    match toml::from_str::<CustomHardwareLayout>(&raw) {
        Ok(mut layout) => {
            // Drop any hand-edited unsafe image filenames rather than crashing.
            if layout
                .stage_image
                .as_deref()
                .is_some_and(|n| validate_relative_image_name(n).is_err())
            {
                layout.stage_image = None;
            }
            if layout
                .hero_image
                .as_deref()
                .is_some_and(|n| validate_relative_image_name(n).is_err())
            {
                layout.hero_image = None;
            }
            if layout
                .side_image
                .as_deref()
                .is_some_and(|n| validate_relative_image_name(n).is_err())
            {
                layout.side_image = None;
            }
            Some(layout)
        }
        Err(error) => {
            warn!(path = %manifest_path.display(), %error, "ignoring unreadable custom hardware layout.toml");
            None
        }
    }
}

/// Atomically persist `layout.toml` for `slug` under `root`. If `layout` has no
/// custom images and no control overrides, cleans up the empty directory.
pub fn save_layout(root: &Path, slug: &str, layout: &CustomHardwareLayout) -> Result<()> {
    let dir = target_dir(root, slug)?;
    let mut normalized = layout.clone();
    normalized.schema_version = SCHEMA_VERSION;
    normalized.prune_empty();

    if normalized.is_empty() {
        if dir.exists() {
            fs::remove_dir_all(&dir)
                .with_context(|| format!("remove empty custom hardware dir {}", dir.display()))?;
        }
        return Ok(());
    }

    for slot in [
        CustomImageSlot::Stage,
        CustomImageSlot::Hero,
        CustomImageSlot::Side,
    ] {
        if let Some(name) = normalized.image_filename(slot) {
            validate_relative_image_name(name)?;
        }
    }

    fs::create_dir_all(&dir)
        .with_context(|| format!("create custom hardware dir {}", dir.display()))?;
    let serialized = toml::to_string_pretty(&normalized).context("serialize custom layout.toml")?;
    let path = dir.join(LAYOUT_FILE_NAME);
    atomic_write_bytes(&path, serialized.as_bytes())
}

/// Detect whether `bytes` starts with a PNG or WebP file signature.
fn detect_image_extension(bytes: &[u8]) -> Option<&'static str> {
    const PNG_SIG: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    if bytes.starts_with(&PNG_SIG) {
        return Some("png");
    }
    if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        return Some("webp");
    }
    None
}

/// Validate `source_path` as a PNG or WebP image (`32..=8192 px`, `<= 32 MiB`),
/// copy it atomically into `<root>/<slug>/<slot>.{png,webp}`, and return the
/// relative filename stored in `layout.toml`.
pub fn import_image(
    root: &Path,
    slug: &str,
    slot: CustomImageSlot,
    source_path: &Path,
) -> Result<String> {
    let meta = fs::metadata(source_path)
        .with_context(|| format!("read image metadata {}", source_path.display()))?;
    if !meta.is_file() {
        bail!("selected path is not a regular file");
    }
    if meta.len() == 0 || meta.len() > MAX_IMAGE_FILE_BYTES {
        bail!("image file size must be between 1 byte and 32 MiB");
    }
    let (width, height) = read_image_dimensions_pub(source_path).with_context(|| {
        format!(
            "image must be a valid PNG or WebP: {}",
            source_path.display()
        )
    })?;
    if !(MIN_IMAGE_DIM..=MAX_IMAGE_DIM).contains(&width)
        || !(MIN_IMAGE_DIM..=MAX_IMAGE_DIM).contains(&height)
    {
        bail!(
            "image dimensions {width}x{height} out of supported range ({MIN_IMAGE_DIM}..={MAX_IMAGE_DIM} px)"
        );
    }

    let bytes = fs::read(source_path)
        .with_context(|| format!("read image bytes {}", source_path.display()))?;
    let ext = detect_image_extension(&bytes)
        .ok_or_else(|| anyhow::anyhow!("unsupported image format (expected PNG or WebP)"))?;
    let filename = format!("{}.{ext}", slot.stem());
    let dir = target_dir(root, slug)?;
    fs::create_dir_all(&dir)
        .with_context(|| format!("create custom hardware dir {}", dir.display()))?;

    // Remove stale sibling format (e.g. stage.webp when importing stage.png).
    for stale_ext in ["png", "webp"] {
        if stale_ext != ext {
            let stale = dir.join(format!("{}.{stale_ext}", slot.stem()));
            if stale.exists() {
                let _ = fs::remove_file(stale);
            }
        }
    }

    let dest = dir.join(&filename);
    atomic_write_bytes(&dest, &bytes)?;
    Ok(filename)
}

/// Delete a custom image file for `slot` from `<root>/<slug>/` (ignoring missing files).
pub fn remove_image_files(root: &Path, slug: &str, slot: CustomImageSlot) -> Result<()> {
    let dir = target_dir(root, slug)?;
    for ext in ["png", "webp"] {
        let candidate = dir.join(format!("{}.{ext}", slot.stem()));
        if candidate.exists() {
            fs::remove_file(&candidate)
                .with_context(|| format!("remove custom image {}", candidate.display()))?;
        }
    }
    Ok(())
}

/// Remove a target's entire custom hardware directory (`layout.toml` + images).
pub fn reset_target(root: &Path, slug: &str) -> Result<()> {
    let dir = target_dir(root, slug)?;
    match fs::remove_dir_all(&dir) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err).with_context(|| format!("remove {}", dir.display())),
    }
}

/// Remove every customized hardware target under `root`.
pub fn reset_all(root: &Path) -> Result<()> {
    let Ok(entries) = fs::read_dir(root) else {
        return Ok(());
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            fs::remove_dir_all(&path)
                .with_context(|| format!("remove custom hardware dir {}", path.display()))?;
        }
    }
    Ok(())
}

/// Enumerate all customized hardware targets stored under `root`.
#[must_use]
pub fn list_entries(root: &Path) -> Vec<CustomHardwareSummary> {
    let Ok(entries) = fs::read_dir(root) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(slug) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if sanitize_slug(&slug) != slug {
            continue;
        }
        let Some(layout) = load_layout(root, &slug) else {
            continue;
        };
        let total_bytes = dir_file_bytes(&path);
        let display_name = layout
            .display_name
            .clone()
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| slug.clone());
        out.push(CustomHardwareSummary {
            is_unit_scope: slug.starts_with("unit_"),
            slug,
            display_name,
            has_stage_image: layout.stage_image.as_deref().is_some_and(|n| {
                resolve_image_path(root, &entry.file_name().to_string_lossy(), n).is_some()
            }),
            has_hero_image: layout.hero_image.as_deref().is_some_and(|n| {
                resolve_image_path(root, &entry.file_name().to_string_lossy(), n).is_some()
            }),
            has_side_image: layout.side_image.as_deref().is_some_and(|n| {
                resolve_image_path(root, &entry.file_name().to_string_lossy(), n).is_some()
            }),
            override_count: layout.override_count(),
            total_bytes,
            dir_path: path,
        });
    }
    out.sort_by(|a, b| {
        a.display_name
            .cmp(&b.display_name)
            .then(a.slug.cmp(&b.slug))
    });
    out
}

/// Open `custom_hardware_dir()` in the OS file manager, creating it first if needed.
pub fn reveal_custom_hardware_in_file_manager() {
    let Ok(root) = custom_hardware_root() else {
        return;
    };
    if let Err(error) = fs::create_dir_all(&root) {
        warn!(path = %root.display(), %error, "could not create custom hardware dir");
        return;
    }
    if let Err(error) = opener::open(&root) {
        warn!(path = %root.display(), %error, "could not open custom hardware dir");
    }
}

/// Export one customized hardware target (`layout.toml` + any relative images)
/// into a portable `.zip` archive using pure-Rust DEFLATE compression.
pub fn export_pack_zip(root: &Path, slug: &str, dest_zip: &Path) -> Result<()> {
    let dir = target_dir(root, slug)?;
    let layout = load_layout(root, slug)
        .ok_or_else(|| anyhow::anyhow!("no custom hardware layout found for {slug}"))?;

    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    let manifest_bytes = toml::to_string_pretty(&layout)
        .context("serialize layout.toml for pack")?
        .into_bytes();
    files.push((LAYOUT_FILE_NAME.to_owned(), manifest_bytes));

    for slot in [
        CustomImageSlot::Stage,
        CustomImageSlot::Hero,
        CustomImageSlot::Side,
    ] {
        if let Some(name) = layout.image_filename(slot) {
            let valid = validate_relative_image_name(name)?;
            let img_path = dir.join(valid);
            if img_path.is_file() {
                let bytes = fs::read(&img_path)
                    .with_context(|| format!("read image for export {}", img_path.display()))?;
                files.push((valid.to_owned(), bytes));
            }
        }
    }

    let zip_bytes = build_zip_archive(&files)?;
    if let Some(parent) = dest_zip.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    atomic_write_bytes(dest_zip, &zip_bytes)
}

/// Import a `.zip` hardware pack into `root`, returning the target slug written.
pub fn import_pack_zip(root: &Path, src_zip: &Path, override_slug: Option<&str>) -> Result<String> {
    let entries = read_zip_archive(src_zip)?;
    let manifest_bytes = entries
        .get(LAYOUT_FILE_NAME)
        .ok_or_else(|| anyhow::anyhow!("hardware pack archive is missing layout.toml"))?;
    let manifest_text =
        std::str::from_utf8(manifest_bytes).context("layout.toml in archive is not UTF-8")?;
    let mut layout: CustomHardwareLayout =
        toml::from_str(manifest_text).context("parse layout.toml in archive")?;

    let derived_slug = override_slug
        .map(sanitize_slug)
        .or_else(|| {
            src_zip
                .file_stem()
                .and_then(|s| s.to_str())
                .map(|s| s.trim_end_matches(".fluentlogi-hardware"))
                .filter(|s| !s.is_empty())
                .map(sanitize_slug)
        })
        .or_else(|| layout.display_name.as_deref().map(model_scope_slug))
        .unwrap_or_else(|| "depot_custom".to_owned());
    let slug = if derived_slug.starts_with("depot_") || derived_slug.starts_with("unit_") {
        derived_slug
    } else {
        model_scope_slug(&derived_slug)
    };

    let dir = target_dir(root, &slug)?;
    fs::create_dir_all(&dir)?;

    for slot in [
        CustomImageSlot::Stage,
        CustomImageSlot::Hero,
        CustomImageSlot::Side,
    ] {
        let Some(name) = layout.image_filename(slot).map(str::to_owned) else {
            continue;
        };
        let valid = validate_relative_image_name(&name)?;
        let Some(bytes) = entries.get(valid) else {
            layout.set_image_filename(slot, None);
            continue;
        };
        if detect_image_extension(bytes).is_none() {
            bail!("archive image {valid} is not a valid PNG or WebP");
        }
        let dest = dir.join(valid);
        atomic_write_bytes(&dest, bytes)?;
        // Confirm dimensions after writing.
        let (w, h) = read_image_dimensions_pub(&dest)
            .with_context(|| format!("invalid image header in archive entry {valid}"))?;
        if !(MIN_IMAGE_DIM..=MAX_IMAGE_DIM).contains(&w)
            || !(MIN_IMAGE_DIM..=MAX_IMAGE_DIM).contains(&h)
        {
            let _ = fs::remove_file(&dest);
            bail!("archive image {valid} dimensions {w}x{h} out of range");
        }
    }

    save_layout(root, &slug, &layout)?;
    Ok(slug)
}

fn atomic_write_bytes(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = AtomicWriteFile::options()
        .open(path)
        .with_context(|| format!("open atomic write target {}", path.display()))?;
    file.write_all(bytes)
        .with_context(|| format!("write {}", path.display()))?;
    file.commit()
        .with_context(|| format!("commit {}", path.display()))?;
    Ok(())
}

fn dir_file_bytes(dir: &Path) -> u64 {
    fs::read_dir(dir)
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.metadata().ok())
        .filter(fs::Metadata::is_file)
        .map(|m| m.len())
        .sum()
}

/// Minimal pure-Rust ZIP archive writer (DEFLATE method 8) for small hardware
/// packs (`layout.toml` + up to 3 PNG/WebP images).
#[expect(
    clippy::cast_possible_truncation,
    reason = "pack entries and archive offsets are strictly bounded below 64 MiB"
)]
fn build_zip_archive(files: &[(String, Vec<u8>)]) -> Result<Vec<u8>> {
    struct CentralEntry {
        name: Vec<u8>,
        crc32: u32,
        comp_len: u32,
        uncomp_len: u32,
        local_offset: u32,
    }

    let mut out = Vec::new();
    let mut central = Vec::with_capacity(files.len());

    for (name, raw) in files {
        let local_offset = out.len() as u32;
        let crc = crc32fast::hash(raw);
        let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(raw)?;
        let compressed = encoder.finish()?;
        let name_bytes = name.as_bytes();

        // Local file header (PK\x03\x04).
        out.extend_from_slice(&0x0403_4b50_u32.to_le_bytes());
        out.extend_from_slice(&20_u16.to_le_bytes()); // version needed
        out.extend_from_slice(&0_u16.to_le_bytes()); // flags
        out.extend_from_slice(&8_u16.to_le_bytes()); // DEFLATE
        out.extend_from_slice(&0_u16.to_le_bytes()); // mod time
        out.extend_from_slice(&0_u16.to_le_bytes()); // mod date
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&(compressed.len() as u32).to_le_bytes());
        out.extend_from_slice(&(raw.len() as u32).to_le_bytes());
        out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        out.extend_from_slice(&0_u16.to_le_bytes()); // extra len
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(&compressed);

        central.push(CentralEntry {
            name: name_bytes.to_vec(),
            crc32: crc,
            comp_len: compressed.len() as u32,
            uncomp_len: raw.len() as u32,
            local_offset,
        });
    }

    let central_start = out.len() as u32;
    for entry in &central {
        // Central directory header (PK\x01\x02).
        out.extend_from_slice(&0x0201_4b50_u32.to_le_bytes());
        out.extend_from_slice(&20_u16.to_le_bytes()); // version made by
        out.extend_from_slice(&20_u16.to_le_bytes()); // version needed
        out.extend_from_slice(&0_u16.to_le_bytes()); // flags
        out.extend_from_slice(&8_u16.to_le_bytes()); // DEFLATE
        out.extend_from_slice(&0_u16.to_le_bytes()); // mod time
        out.extend_from_slice(&0_u16.to_le_bytes()); // mod date
        out.extend_from_slice(&entry.crc32.to_le_bytes());
        out.extend_from_slice(&entry.comp_len.to_le_bytes());
        out.extend_from_slice(&entry.uncomp_len.to_le_bytes());
        out.extend_from_slice(&(entry.name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0_u16.to_le_bytes()); // extra len
        out.extend_from_slice(&0_u16.to_le_bytes()); // comment len
        out.extend_from_slice(&0_u16.to_le_bytes()); // disk number
        out.extend_from_slice(&0_u16.to_le_bytes()); // internal attrs
        out.extend_from_slice(&0_u32.to_le_bytes()); // external attrs
        out.extend_from_slice(&entry.local_offset.to_le_bytes());
        out.extend_from_slice(&entry.name);
    }
    let central_size = out.len() as u32 - central_start;

    // End of central directory record (PK\x05\x06).
    out.extend_from_slice(&0x0605_4b50_u32.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out.extend_from_slice(&(central.len() as u16).to_le_bytes());
    out.extend_from_slice(&(central.len() as u16).to_le_bytes());
    out.extend_from_slice(&central_size.to_le_bytes());
    out.extend_from_slice(&central_start.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    Ok(out)
}

/// Strictly validated pure-Rust ZIP reader accepting only allowlisted hardware
/// pack filenames (`layout.toml` and `stage|hero|side.{png,webp}`).
#[expect(
    clippy::too_many_lines,
    reason = "validates EOCD, central directory, local headers, and deflated payloads in one pass"
)]
fn read_zip_archive(path: &Path) -> Result<BTreeMap<String, Vec<u8>>> {
    let mut file = File::open(path).with_context(|| format!("open archive {}", path.display()))?;
    let file_len = file.metadata()?.len();
    if !(22..=MAX_PACK_UNCOMPRESSED_BYTES).contains(&file_len) {
        bail!("invalid hardware pack archive size");
    }

    let tail_len = usize::try_from(file_len.min(65_557)).unwrap_or(65_557);
    file.seek(SeekFrom::End(-(i64::try_from(tail_len).unwrap_or(22))))?;
    let mut tail = vec![0u8; tail_len];
    file.read_exact(&mut tail)?;

    let eocd_pos = tail
        .windows(4)
        .rposition(|w| w == 0x0605_4b50_u32.to_le_bytes())
        .ok_or_else(|| anyhow::anyhow!("not a valid ZIP archive (missing EOCD)"))?;
    if eocd_pos + 22 > tail.len() {
        bail!("truncated ZIP EOCD record");
    }
    let entry_count = u16::from_le_bytes([tail[eocd_pos + 10], tail[eocd_pos + 11]]) as usize;
    let cd_size = u32::from_le_bytes([
        tail[eocd_pos + 12],
        tail[eocd_pos + 13],
        tail[eocd_pos + 14],
        tail[eocd_pos + 15],
    ]) as usize;
    let cd_offset = u64::from(u32::from_le_bytes([
        tail[eocd_pos + 16],
        tail[eocd_pos + 17],
        tail[eocd_pos + 18],
        tail[eocd_pos + 19],
    ]));
    if entry_count == 0 || entry_count > 16 {
        bail!("unexpected number of entries in hardware pack archive ({entry_count})");
    }

    file.seek(SeekFrom::Start(cd_offset))?;
    let mut cd = vec![0u8; cd_size];
    file.read_exact(&mut cd)?;

    let mut cursor = 0usize;
    let mut total_uncompressed = 0u64;
    let mut result = BTreeMap::new();

    for _ in 0..entry_count {
        if cursor + 46 > cd.len() || cd[cursor..cursor + 4] != 0x0201_4b50_u32.to_le_bytes() {
            bail!("malformed ZIP central directory entry");
        }
        let method = u16::from_le_bytes([cd[cursor + 10], cd[cursor + 11]]);
        let expected_crc = u32::from_le_bytes([
            cd[cursor + 16],
            cd[cursor + 17],
            cd[cursor + 18],
            cd[cursor + 19],
        ]);
        let comp_size = u32::from_le_bytes([
            cd[cursor + 20],
            cd[cursor + 21],
            cd[cursor + 22],
            cd[cursor + 23],
        ]) as usize;
        let uncomp_size = u32::from_le_bytes([
            cd[cursor + 24],
            cd[cursor + 25],
            cd[cursor + 26],
            cd[cursor + 27],
        ]) as usize;
        let name_len = u16::from_le_bytes([cd[cursor + 28], cd[cursor + 29]]) as usize;
        let extra_len = u16::from_le_bytes([cd[cursor + 30], cd[cursor + 31]]) as usize;
        let comment_len = u16::from_le_bytes([cd[cursor + 32], cd[cursor + 33]]) as usize;
        let local_offset = u64::from(u32::from_le_bytes([
            cd[cursor + 42],
            cd[cursor + 43],
            cd[cursor + 44],
            cd[cursor + 45],
        ]));
        let name_start = cursor + 46;
        let name_end = name_start + name_len;
        if name_end + extra_len + comment_len > cd.len() {
            bail!("truncated ZIP central directory filename");
        }
        let name = std::str::from_utf8(&cd[name_start..name_end])
            .context("non-UTF-8 entry name in hardware pack")?
            .to_owned();
        cursor = name_end + extra_len + comment_len;

        // Strictly allow only top-level pack files.
        if name != LAYOUT_FILE_NAME {
            validate_relative_image_name(&name)?;
        }
        total_uncompressed = total_uncompressed.saturating_add(uncomp_size as u64);
        if total_uncompressed > MAX_PACK_UNCOMPRESSED_BYTES {
            bail!("hardware pack exceeds 64 MiB safety limit");
        }

        file.seek(SeekFrom::Start(local_offset))?;
        let mut local_hdr = [0u8; 30];
        file.read_exact(&mut local_hdr)?;
        if local_hdr[0..4] != 0x0403_4b50_u32.to_le_bytes() {
            bail!("malformed ZIP local file header");
        }
        let local_name_len = u16::from_le_bytes([local_hdr[26], local_hdr[27]]) as usize;
        let local_extra_len = u16::from_le_bytes([local_hdr[28], local_hdr[29]]) as usize;
        file.seek(SeekFrom::Current(
            i64::try_from(local_name_len + local_extra_len).unwrap_or(0),
        ))?;

        let mut comp_buf = vec![0u8; comp_size];
        file.read_exact(&mut comp_buf)?;
        let decoded = match method {
            0 => comp_buf,
            8 => {
                let decoder = DeflateDecoder::new(&comp_buf[..]);
                let mut out = Vec::with_capacity(uncomp_size);
                decoder
                    .take((uncomp_size as u64).saturating_add(1))
                    .read_to_end(&mut out)?;
                out
            }
            other => bail!("unsupported ZIP compression method {other}"),
        };
        if decoded.len() != uncomp_size || crc32fast::hash(&decoded) != expected_crc {
            bail!("CRC-32 or length mismatch for archive entry {name}");
        }
        result.insert(name, decoded);
    }

    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageBuffer, Rgba};

    fn write_test_png(path: &Path, width: u32, height: u32) {
        let img: ImageBuffer<Rgba<u8>, Vec<u8>> =
            ImageBuffer::from_pixel(width, height, Rgba([64, 128, 220, 255]));
        img.save(path).expect("save test png");
    }

    #[test]
    fn mouse_control_encoding_roundtrips_all_standard_and_cid_controls() {
        let controls = [
            MouseControlId::ThumbwheelRotation,
            MouseControlId::Button(ButtonId::LeftClick),
            MouseControlId::Button(ButtonId::RightClick),
            MouseControlId::Button(ButtonId::MiddleClick),
            MouseControlId::Button(ButtonId::Back),
            MouseControlId::Button(ButtonId::Forward),
            MouseControlId::Button(ButtonId::DpiToggle),
            MouseControlId::Button(ButtonId::GestureButton),
            MouseControlId::Button(ButtonId::Control(Cid::new(0x0195))),
        ];
        for id in controls {
            let encoded = encode_mouse_control(id);
            assert_eq!(decode_mouse_control(&encoded), Some(id));
        }
    }

    #[test]
    fn custom_hardware_save_import_zip_roundtrip_and_reset() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path().join("custom_hardware");
        let src_png = tmp.path().join("my_mouse.png");
        write_test_png(&src_png, 320, 480);

        let slug = model_scope_slug("MX Master 3S");
        assert_eq!(slug, "depot_mx_master_3s");

        let rel_stage =
            import_image(&root, &slug, CustomImageSlot::Stage, &src_png).expect("import valid png");
        assert_eq!(rel_stage, "stage.png");

        let mut layout = CustomHardwareLayout {
            display_name: Some("MX Master 3S".to_owned()),
            stage_image: Some(rel_stage),
            ..CustomHardwareLayout::default()
        };
        layout.mouse_controls.insert(
            encode_mouse_control(MouseControlId::Button(ButtonId::LeftClick)),
            MouseControlOverride {
                x_frac: Some(0.52),
                y_frac: Some(0.21),
                side: Some(CustomMouseSide::Left),
                card_y_frac: None,
                elbow_x_frac: None,
                hidden: false,
            },
        );
        save_layout(&root, &slug, &layout).expect("save layout");

        let loaded = load_layout(&root, &slug).expect("reload layout");
        assert_eq!(loaded, layout);
        assert!(resolve_image_path(&root, &slug, "stage.png").is_some());
        assert_eq!(list_entries(&root).len(), 1);

        let pack_zip = tmp.path().join("mx_master_3s.fluentlogi-hardware.zip");
        export_pack_zip(&root, &slug, &pack_zip).expect("export zip pack");

        let import_root = tmp.path().join("portable_copy").join("custom_hardware");
        let imported_slug =
            import_pack_zip(&import_root, &pack_zip, Some(&slug)).expect("import zip pack");
        assert_eq!(imported_slug, slug);
        assert_eq!(load_layout(&import_root, &slug), Some(layout));
        assert!(resolve_image_path(&import_root, &slug, "stage.png").is_some());

        reset_target(&root, &slug).expect("reset target");
        assert!(load_layout(&root, &slug).is_none());
        assert!(list_entries(&root).is_empty());
    }

    #[test]
    fn unsafe_filenames_and_tiny_images_are_rejected() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path().join("custom_hardware");
        let tiny_png = tmp.path().join("tiny.png");
        write_test_png(&tiny_png, 8, 8);
        import_image(&root, "depot_test", CustomImageSlot::Stage, &tiny_png).unwrap_err();

        let layout = CustomHardwareLayout {
            stage_image: Some("../escape.png".to_owned()),
            ..CustomHardwareLayout::default()
        };
        save_layout(&root, "depot_test", &layout).unwrap_err();
    }

    #[test]
    fn custom_hardware_survives_assets_cache_wipe_in_sibling_directory() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let data_root = tmp.path().join("data");
        let assets_cache = data_root.join("assets");
        let custom_root = data_root.join(openlogi_core::paths::CUSTOM_HARDWARE_DIR_NAME);
        fs::create_dir_all(&assets_cache).expect("create assets cache");
        fs::write(assets_cache.join("index.json"), b"{}").expect("seed cache");

        let src_png = tmp.path().join("custom.png");
        write_test_png(&src_png, 200, 200);
        let stage = import_image(
            &custom_root,
            "depot_mx_master_3s",
            CustomImageSlot::Stage,
            &src_png,
        )
        .expect("import stage");
        let layout = CustomHardwareLayout {
            display_name: Some("MX Master 3S".to_owned()),
            stage_image: Some(stage),
            ..CustomHardwareLayout::default()
        };
        save_layout(&custom_root, "depot_mx_master_3s", &layout).expect("save layout");

        // Simulate Settings -> Assets -> Clear cache wiping data/assets.
        fs::remove_dir_all(&assets_cache).expect("clear assets cache");
        assert!(!assets_cache.exists());
        assert_eq!(
            load_layout(&custom_root, "depot_mx_master_3s"),
            Some(layout)
        );
        assert!(resolve_image_path(&custom_root, "depot_mx_master_3s", "stage.png").is_some());
    }
}
