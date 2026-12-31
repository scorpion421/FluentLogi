//! Portable TOML and JSON export/import bundles for device bindings, Actions
//! Ring layouts, and per-application profiles (bindings, rings, DPI, and
//! SmartShift).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use super::button_map::{deserialize_button_map, deserialize_button_maps_by_app};
use super::{Config, SmartShift, ThumbwheelSensitivity};
use crate::app::{AppAlias, AppAliasName, AppAliases};
use crate::binding::{Action, ActionRingLayout, Binding, ButtonId, GestureDirection};
use crate::hid::{CrownConfig, Dpi, PointerSpeed, TouchpadConfig};
use crate::smart_actions::SmartAction;

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires a reference predicate"
)]
const fn is_false(value: &bool) -> bool {
    !*value
}

/// Current schema version for exported [`ProfileBundle`] documents.
pub const PROFILE_BUNDLE_VERSION: u32 = 1;

const fn default_bundle_version() -> u32 {
    PROFILE_BUNDLE_VERSION
}

/// Errors returned while serializing or parsing a [`ProfileBundle`].
#[derive(Debug, Error)]
pub enum ProfileBundleError {
    /// Failed to serialize the bundle as TOML.
    #[error("could not serialize profile bundle to TOML: {0}")]
    TomlSerialize(#[from] toml::ser::Error),
    /// Failed to parse the bundle from TOML.
    #[error("could not parse profile bundle from TOML: {0}")]
    TomlDeserialize(#[from] toml::de::Error),
    /// Failed to serialize the bundle as JSON.
    #[error("could not serialize profile bundle to JSON: {0}")]
    JsonSerialize(#[source] serde_json::Error),
    /// Failed to parse the bundle from JSON.
    #[error("could not parse profile bundle from JSON: {0}")]
    JsonDeserialize(#[source] serde_json::Error),
    /// Bundle carries an unsupported future format version.
    #[error("unsupported profile bundle version {0}")]
    UnsupportedVersion(u32),
}

/// Per-device bindings, Actions Ring layouts, and per-application overrides
/// carried inside a [`ProfileBundle`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeviceProfileBundle {
    /// Global device button and gesture bindings (omitted for single-app exports).
    #[serde(
        default,
        deserialize_with = "deserialize_button_map",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub bindings: BTreeMap<ButtonId, Binding>,
    /// Global G-Shift layer bindings (omitted for single-app exports).
    #[serde(
        default,
        deserialize_with = "deserialize_button_map",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub gshift_bindings: BTreeMap<ButtonId, Action>,
    /// Global G-Shift / MX-Shift 4-way and 5-way gesture direction maps.
    #[serde(
        default,
        deserialize_with = "deserialize_button_map",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub gshift_gesture_bindings: BTreeMap<ButtonId, BTreeMap<GestureDirection, Action>>,
    /// Free-hand 4-direction `DuoLink` `Fn` motion gestures.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub fn_freehand_gestures: BTreeMap<GestureDirection, Action>,
    /// Per-application free-hand `DuoLink` `Fn` motion gesture overrides.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub per_app_fn_freehand_gestures: BTreeMap<String, BTreeMap<GestureDirection, Action>>,
    /// Default Actions Ring layout when customized.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_ring: Option<ActionRingLayout>,
    /// Named nested sub-ring layouts.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub sub_rings: BTreeMap<String, ActionRingLayout>,
    /// Per-application button and gesture overrides.
    #[serde(
        default,
        deserialize_with = "deserialize_button_maps_by_app",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub per_app_bindings: BTreeMap<String, BTreeMap<ButtonId, Binding>>,
    /// Per-application Actions Ring layouts.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub per_app_rings: BTreeMap<String, ActionRingLayout>,
    /// Per-application sensor DPI overrides.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub per_app_dpi: BTreeMap<String, Dpi>,
    /// Two saved `0x2205` pointer-speed preset slots (omitted for single-app exports).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pointer_speed_presets: Option<[PointerSpeed; 2]>,
    /// Per-application `0x2205` pointer-speed overrides.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub per_app_pointer_speed: BTreeMap<String, PointerSpeed>,
    /// Per-application SmartShift wheel overrides.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub per_app_smartshift: BTreeMap<String, SmartShift>,
    /// Device-wide horizontal thumbwheel inversion flag.
    #[serde(default, skip_serializing_if = "is_false")]
    pub invert_thumbwheel: bool,
    /// Per-application vertical scroll inversion overrides.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub per_app_invert_scroll: BTreeMap<String, bool>,
    /// Per-application thumbwheel sensitivity overrides.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub per_app_thumbwheel_sensitivity: BTreeMap<String, ThumbwheelSensitivity>,
    /// Per-application horizontal thumbwheel inversion overrides.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub per_app_invert_thumbwheel: BTreeMap<String, bool>,
    /// Rotary Crown configuration when customized.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crown: Option<CrownConfig>,
    /// Touchpad gesture configuration when customized.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub touchpad: Option<TouchpadConfig>,
}

impl DeviceProfileBundle {
    /// Whether this device slice carries zero bindings, layouts, or overrides.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.bindings.is_empty()
            && self.gshift_bindings.is_empty()
            && self.gshift_gesture_bindings.is_empty()
            && self.fn_freehand_gestures.is_empty()
            && self.per_app_fn_freehand_gestures.is_empty()
            && self.default_ring.is_none()
            && self.sub_rings.is_empty()
            && self.per_app_bindings.is_empty()
            && self.per_app_rings.is_empty()
            && self.per_app_dpi.is_empty()
            && self.pointer_speed_presets.is_none()
            && self.per_app_pointer_speed.is_empty()
            && self.per_app_smartshift.is_empty()
            && !self.invert_thumbwheel
            && self.per_app_invert_scroll.is_empty()
            && self.per_app_thumbwheel_sensitivity.is_empty()
            && self.per_app_invert_thumbwheel.is_empty()
            && self.crown.is_none()
            && self.touchpad.is_none()
    }
}

/// Shared cross-device Actions Ring layouts carried inside a [`ProfileBundle`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SharedRingBundle {
    /// Default shared Actions Ring layout when customized.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_ring: Option<ActionRingLayout>,
    /// Named nested sub-ring layouts (up to 3 levels deep).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub sub_rings: BTreeMap<String, ActionRingLayout>,
    /// Per-application shared Actions Ring layouts.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub per_app_rings: BTreeMap<String, ActionRingLayout>,
}

impl SharedRingBundle {
    /// Whether this shared ring slice carries zero customized layouts.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.default_ring.is_none() && self.sub_rings.is_empty() && self.per_app_rings.is_empty()
    }
}

/// Shareable export/import document containing either one application profile
/// or all device bindings, Actions Rings, and per-application overrides.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileBundle {
    /// Bundle format version (`1`).
    #[serde(default = "default_bundle_version")]
    pub bundle_version: u32,
    /// Application profile key when exported for a single app, or `None` for a
    /// full profile export.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_filter: Option<String>,
    /// Referenced cross-platform application aliases.
    #[serde(default, skip_serializing_if = "AppAliases::is_empty")]
    pub apps: AppAliases,
    /// Shared cross-device Actions Ring layouts when customized.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shared_ring: Option<SharedRingBundle>,
    /// Reusable Smart Actions included in a full profile export.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub smart_actions: BTreeMap<String, SmartAction>,
    /// Exported per-device profile slices keyed by device config key.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub devices: BTreeMap<String, DeviceProfileBundle>,
}

impl Default for ProfileBundle {
    fn default() -> Self {
        Self {
            bundle_version: PROFILE_BUNDLE_VERSION,
            app_filter: None,
            apps: AppAliases::default(),
            shared_ring: None,
            smart_actions: BTreeMap::new(),
            devices: BTreeMap::new(),
        }
    }
}

impl ProfileBundle {
    /// Serialize this bundle to pretty-printed TOML.
    pub fn to_toml(&self) -> Result<String, ProfileBundleError> {
        let value = toml::Value::try_from(self)?;
        Ok(toml::to_string_pretty(&value)?)
    }

    /// Parse and validate a bundle from TOML text.
    pub fn from_toml(text: &str) -> Result<Self, ProfileBundleError> {
        let bundle: Self = toml::from_str(text)?;
        bundle.validate_version()?;
        Ok(bundle)
    }

    /// Serialize this bundle to pretty-printed JSON.
    pub fn to_json(&self) -> Result<String, ProfileBundleError> {
        serde_json::to_string_pretty(self).map_err(ProfileBundleError::JsonSerialize)
    }

    /// Parse and validate a bundle from JSON text.
    pub fn from_json(text: &str) -> Result<Self, ProfileBundleError> {
        let bundle: Self =
            serde_json::from_str(text).map_err(ProfileBundleError::JsonDeserialize)?;
        bundle.validate_version()?;
        Ok(bundle)
    }

    /// Auto-detect JSON (leading `{`) vs TOML and parse the bundle.
    pub fn parse_auto(text: &str) -> Result<Self, ProfileBundleError> {
        if text.trim_start().starts_with('{') {
            Self::from_json(text)
        } else {
            Self::from_toml(text)
        }
    }

    fn validate_version(&self) -> Result<(), ProfileBundleError> {
        if self.bundle_version == 0 || self.bundle_version > PROFILE_BUNDLE_VERSION {
            return Err(ProfileBundleError::UnsupportedVersion(self.bundle_version));
        }
        Ok(())
    }
}

impl Config {
    /// Export a [`ProfileBundle`] scoped either to a single application profile
    /// key (`Some(app_key)`) or to all profiles, device bindings, and Actions
    /// Rings (`None`).
    #[must_use]
    #[expect(
        clippy::too_many_lines,
        reason = "exports per-app or full profile bundle including device overrides, rings, Smart Actions, and Crown/Touchpad settings in one pass"
    )]
    pub fn export_profile_bundle(&self, app_filter: Option<&str>) -> ProfileBundle {
        let apps = match app_filter {
            Some(key) => self
                .apps
                .for_profile_key(key)
                .and_then(|(name, alias)| {
                    AppAliases::try_from(BTreeMap::from([(name.clone(), alias.clone())])).ok()
                })
                .unwrap_or_default(),
            None => self.apps.clone(),
        };

        let mut devices = BTreeMap::new();
        for (device_key, device) in &self.devices {
            let slice = if let Some(filter) = app_filter {
                let mut per_app_bindings = BTreeMap::new();
                if let Some(map) = device.per_app_bindings.get(filter)
                    && !map.is_empty()
                {
                    per_app_bindings.insert(filter.to_string(), map.clone());
                }
                let mut per_app_rings = BTreeMap::new();
                let mut sub_rings = BTreeMap::new();
                if let Some(ring) = device.action_ring.per_app.get(filter) {
                    for sub_id in device.action_ring.reachable_sub_rings_from(ring) {
                        if let Some(sub_layout) = device.action_ring.sub_rings.get(&sub_id) {
                            sub_rings.insert(sub_id, sub_layout.clone());
                        }
                    }
                    per_app_rings.insert(filter.to_string(), ring.clone());
                }
                let mut per_app_dpi = BTreeMap::new();
                if let Some(&dpi) = device.per_app_dpi.get(filter) {
                    per_app_dpi.insert(filter.to_string(), dpi);
                }
                let mut per_app_pointer_speed = BTreeMap::new();
                if let Some(&speed) = device.per_app_pointer_speed.get(filter) {
                    per_app_pointer_speed.insert(filter.to_string(), speed);
                }
                let mut per_app_smartshift = BTreeMap::new();
                if let Some(&ss) = device.per_app_smartshift.get(filter) {
                    per_app_smartshift.insert(filter.to_string(), ss);
                }
                let mut per_app_fn_freehand_gestures = BTreeMap::new();
                if let Some(fn_map) = device.per_app_fn_freehand_gestures.get(filter) {
                    per_app_fn_freehand_gestures.insert(filter.to_string(), fn_map.clone());
                }
                let mut per_app_invert_scroll = BTreeMap::new();
                if let Some(&inv) = device.per_app_invert_scroll.get(filter) {
                    per_app_invert_scroll.insert(filter.to_string(), inv);
                }
                let mut per_app_thumbwheel_sensitivity = BTreeMap::new();
                if let Some(&sens) = device.per_app_thumbwheel_sensitivity.get(filter) {
                    per_app_thumbwheel_sensitivity.insert(filter.to_string(), sens);
                }
                let mut per_app_invert_thumbwheel = BTreeMap::new();
                if let Some(&inv_tw) = device.per_app_invert_thumbwheel.get(filter) {
                    per_app_invert_thumbwheel.insert(filter.to_string(), inv_tw);
                }
                DeviceProfileBundle {
                    bindings: BTreeMap::new(),
                    gshift_bindings: BTreeMap::new(),
                    gshift_gesture_bindings: BTreeMap::new(),
                    fn_freehand_gestures: BTreeMap::new(),
                    per_app_fn_freehand_gestures,
                    default_ring: None,
                    sub_rings,
                    per_app_bindings,
                    per_app_rings,
                    per_app_dpi,
                    pointer_speed_presets: None,
                    per_app_pointer_speed,
                    per_app_smartshift,
                    invert_thumbwheel: false,
                    per_app_invert_scroll,
                    per_app_thumbwheel_sensitivity,
                    per_app_invert_thumbwheel,
                    crown: None,
                    touchpad: None,
                }
            } else {
                let default_ring = (device.action_ring.default != ActionRingLayout::default())
                    .then(|| device.action_ring.default.clone());
                DeviceProfileBundle {
                    bindings: device.bindings.clone(),
                    gshift_bindings: device.gshift_bindings.clone(),
                    gshift_gesture_bindings: device.gshift_gesture_bindings.clone(),
                    fn_freehand_gestures: device.fn_freehand_gestures.clone(),
                    per_app_fn_freehand_gestures: device.per_app_fn_freehand_gestures.clone(),
                    default_ring,
                    sub_rings: device.action_ring.sub_rings.clone(),
                    per_app_bindings: device.per_app_bindings.clone(),
                    per_app_rings: device.action_ring.per_app.clone(),
                    per_app_dpi: device.per_app_dpi.clone(),
                    pointer_speed_presets: device.pointer_speed_presets,
                    per_app_pointer_speed: device.per_app_pointer_speed.clone(),
                    per_app_smartshift: device.per_app_smartshift.clone(),
                    invert_thumbwheel: device.invert_thumbwheel,
                    per_app_invert_scroll: device.per_app_invert_scroll.clone(),
                    per_app_thumbwheel_sensitivity: device.per_app_thumbwheel_sensitivity.clone(),
                    per_app_invert_thumbwheel: device.per_app_invert_thumbwheel.clone(),
                    crown: device.crown.clone(),
                    touchpad: device.touchpad.clone(),
                }
            };
            if !slice.is_empty() {
                devices.insert(device_key.clone(), slice);
            }
        }

        let shared_slice = if let Some(filter) = app_filter {
            let mut per_app_rings = BTreeMap::new();
            let mut sub_rings = BTreeMap::new();
            if let Some(ring) = self.action_ring.per_app.get(filter) {
                for sub_id in self.action_ring.reachable_sub_rings_from(ring) {
                    if let Some(sub_layout) = self.action_ring.sub_rings.get(&sub_id) {
                        sub_rings.insert(sub_id, sub_layout.clone());
                    }
                }
                per_app_rings.insert(filter.to_string(), ring.clone());
            }
            SharedRingBundle {
                default_ring: None,
                sub_rings,
                per_app_rings,
            }
        } else {
            let default_ring = (self.action_ring.default != ActionRingLayout::default())
                .then(|| self.action_ring.default.clone());
            SharedRingBundle {
                default_ring,
                sub_rings: self.action_ring.sub_rings.clone(),
                per_app_rings: self.action_ring.per_app.clone(),
            }
        };
        let shared_ring = (!shared_slice.is_empty()).then_some(shared_slice);

        let smart_actions = if app_filter.is_none() {
            self.smart_actions.clone()
        } else {
            BTreeMap::new()
        };

        ProfileBundle {
            bundle_version: PROFILE_BUNDLE_VERSION,
            app_filter: app_filter.map(str::to_owned),
            apps,
            shared_ring,
            smart_actions,
            devices,
        }
    }

    /// Import `bundle` into this config, returning the number of imported
    /// entries. When `overwrite` is `false`, existing bindings, layouts, and
    /// overrides are preserved.
    pub fn import_profile_bundle(&mut self, bundle: &ProfileBundle, overwrite: bool) -> usize {
        let mut imported = 0;

        if !bundle.apps.is_empty() {
            let mut merged: BTreeMap<AppAliasName, AppAlias> = self
                .apps
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            for (name, alias) in bundle.apps.iter() {
                if overwrite || !merged.contains_key(name) {
                    merged.insert(name.clone(), alias.clone());
                }
            }
            if let Ok(valid) = AppAliases::try_from(merged) {
                self.apps = valid;
            }
        }

        if let Some(shared) = &bundle.shared_ring {
            imported += self.import_shared_ring_bundle(shared, overwrite);
        }

        for (id, smart_action) in &bundle.smart_actions {
            if overwrite || !self.smart_actions.contains_key(id) {
                self.smart_actions.insert(id.clone(), smart_action.clone());
                imported += 1;
            }
        }

        for (device_key, slice) in &bundle.devices {
            imported += self.import_device_profile_slice(device_key, slice, overwrite);
        }

        imported
    }

    fn import_shared_ring_bundle(&mut self, shared: &SharedRingBundle, overwrite: bool) -> usize {
        let mut imported = 0;
        if let Some(default_ring) = &shared.default_ring
            && (overwrite || self.action_ring.default == ActionRingLayout::default())
        {
            self.action_ring.default = default_ring.clone();
            imported += 1;
        }
        for (sub_id, layout) in &shared.sub_rings {
            if overwrite || !self.action_ring.sub_rings.contains_key(sub_id) {
                self.action_ring
                    .sub_rings
                    .insert(sub_id.clone(), layout.clone());
                imported += 1;
            }
        }
        for (app_key, ring_layout) in &shared.per_app_rings {
            if overwrite || !self.action_ring.per_app.contains_key(app_key) {
                self.action_ring
                    .per_app
                    .insert(app_key.clone(), ring_layout.clone());
                imported += 1;
            }
        }
        self.action_ring.sanitize_sub_ring_graph();
        imported
    }

    #[expect(
        clippy::too_many_lines,
        reason = "imports every device binding, Fn free-hand gesture, ring layout, and per-app pointer/scroll override in one deterministic pass"
    )]
    fn import_device_profile_slice(
        &mut self,
        device_key: &str,
        slice: &DeviceProfileBundle,
        overwrite: bool,
    ) -> usize {
        let mut imported = 0;
        let device = self.devices.entry(device_key.to_owned()).or_default();

        for (button, binding) in &slice.bindings {
            if overwrite || !device.bindings.contains_key(button) {
                device.bindings.insert(*button, binding.clone());
                imported += 1;
            }
        }
        for (button, action) in &slice.gshift_bindings {
            if overwrite || !device.gshift_bindings.contains_key(button) {
                device.gshift_bindings.insert(*button, action.clone());
                imported += 1;
            }
        }
        for (button, gestures) in &slice.gshift_gesture_bindings {
            if gestures.is_empty() {
                continue;
            }
            if overwrite || !device.gshift_gesture_bindings.contains_key(button) {
                device
                    .gshift_gesture_bindings
                    .insert(*button, gestures.clone());
                imported += 1;
            }
        }
        for (dir, act) in &slice.fn_freehand_gestures {
            if overwrite || !device.fn_freehand_gestures.contains_key(dir) {
                device.fn_freehand_gestures.insert(*dir, act.clone());
                imported += 1;
            }
        }
        for (app_key, fn_map) in &slice.per_app_fn_freehand_gestures {
            if overwrite || !device.per_app_fn_freehand_gestures.contains_key(app_key) {
                device
                    .per_app_fn_freehand_gestures
                    .insert(app_key.clone(), fn_map.clone());
                imported += 1;
            }
        }
        if let Some(default_ring) = &slice.default_ring
            && (overwrite || device.action_ring.default == ActionRingLayout::default())
        {
            device.action_ring.default = default_ring.clone();
            imported += 1;
        }
        for (sub_id, layout) in &slice.sub_rings {
            if overwrite || !device.action_ring.sub_rings.contains_key(sub_id) {
                device
                    .action_ring
                    .sub_rings
                    .insert(sub_id.clone(), layout.clone());
                imported += 1;
            }
        }
        for (app_key, app_map) in &slice.per_app_bindings {
            if app_map.is_empty() {
                continue;
            }
            if overwrite || !device.per_app_bindings.contains_key(app_key) {
                device
                    .per_app_bindings
                    .insert(app_key.clone(), app_map.clone());
                imported += 1;
            } else if let Some(existing) = device.per_app_bindings.get_mut(app_key) {
                let mut added_any = false;
                for (btn, act) in app_map {
                    if !existing.contains_key(btn) {
                        existing.insert(*btn, act.clone());
                        added_any = true;
                    }
                }
                if added_any {
                    imported += 1;
                }
            }
        }
        for (app_key, ring_layout) in &slice.per_app_rings {
            if overwrite || !device.action_ring.per_app.contains_key(app_key) {
                device
                    .action_ring
                    .per_app
                    .insert(app_key.clone(), ring_layout.clone());
                imported += 1;
            }
        }
        for (app_key, &dpi) in &slice.per_app_dpi {
            if overwrite || !device.per_app_dpi.contains_key(app_key) {
                device.per_app_dpi.insert(app_key.clone(), dpi);
                imported += 1;
            }
        }
        if let Some(presets) = slice.pointer_speed_presets
            && (overwrite || device.pointer_speed_presets.is_none())
        {
            device.pointer_speed_presets = Some(presets);
            imported += 1;
        }
        for (app_key, &speed) in &slice.per_app_pointer_speed {
            if overwrite || !device.per_app_pointer_speed.contains_key(app_key) {
                device.per_app_pointer_speed.insert(app_key.clone(), speed);
                imported += 1;
            }
        }
        for (app_key, &ss) in &slice.per_app_smartshift {
            if overwrite || !device.per_app_smartshift.contains_key(app_key) {
                device.per_app_smartshift.insert(app_key.clone(), ss);
                imported += 1;
            }
        }
        if slice.invert_thumbwheel && (overwrite || !device.invert_thumbwheel) {
            device.invert_thumbwheel = true;
            imported += 1;
        }
        for (app_key, &inv) in &slice.per_app_invert_scroll {
            if overwrite || !device.per_app_invert_scroll.contains_key(app_key) {
                device.per_app_invert_scroll.insert(app_key.clone(), inv);
                imported += 1;
            }
        }
        for (app_key, &sens) in &slice.per_app_thumbwheel_sensitivity {
            if overwrite || !device.per_app_thumbwheel_sensitivity.contains_key(app_key) {
                device
                    .per_app_thumbwheel_sensitivity
                    .insert(app_key.clone(), sens);
                imported += 1;
            }
        }
        for (app_key, &inv_tw) in &slice.per_app_invert_thumbwheel {
            if overwrite || !device.per_app_invert_thumbwheel.contains_key(app_key) {
                device
                    .per_app_invert_thumbwheel
                    .insert(app_key.clone(), inv_tw);
                imported += 1;
            }
        }
        if let Some(crown) = &slice.crown
            && (overwrite || device.crown.is_none())
        {
            device.crown = Some(crown.clone());
            imported += 1;
        }
        if let Some(touchpad) = &slice.touchpad
            && (overwrite || device.touchpad.is_none())
        {
            device.touchpad = Some(touchpad.clone());
            imported += 1;
        }

        imported
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{SMARTSHIFT_AUTO_DISENGAGE_DEFAULT, WheelMode};
    use crate::hid::SmartShiftAutoDisengage;

    #[test]
    fn profile_bundle_exports_and_imports_single_app_and_full_in_toml_and_json() {
        let mut source = Config::default();
        let dev = "unit:6be9d300";
        source
            .devices
            .entry(dev.into())
            .or_default()
            .bindings
            .insert(ButtonId::MiddleClick, Binding::Single(Action::NewTab));
        source.set_per_app_binding(dev, "exe:Photoshop.exe", ButtonId::Back, Some(Action::Undo));
        source.set_per_app_dpi(dev, "exe:Photoshop.exe", Some(Dpi::new(1600)));
        source.set_per_app_smartshift(
            dev,
            "exe:excel.exe",
            Some(SmartShift {
                mode: WheelMode::Free,
                auto_disengage: SmartShiftAutoDisengage::Threshold(
                    SMARTSHIFT_AUTO_DISENGAGE_DEFAULT,
                ),
                tunable_torque: None,
            }),
        );

        // Single-app export only includes Photoshop overrides.
        let single = source.export_profile_bundle(Some("exe:Photoshop.exe"));
        assert_eq!(single.app_filter.as_deref(), Some("exe:Photoshop.exe"));
        let toml_text = single.to_toml().expect("TOML export succeeds");
        let parsed_toml = ProfileBundle::parse_auto(&toml_text).expect("TOML import succeeds");
        assert_eq!(parsed_toml, single);

        let mut dest_single = Config::default();
        let count_single = dest_single.import_profile_bundle(&parsed_toml, false);
        assert_eq!(count_single, 2);
        assert_eq!(
            dest_single.per_app_dpi_override(dev, "exe:Photoshop.exe"),
            Some(Dpi::new(1600))
        );
        assert_eq!(
            dest_single.per_app_smartshift_override(dev, "exe:excel.exe"),
            None
        );

        // Full export roundtrips through JSON and respects overwrite = false vs true.
        let full = source.export_profile_bundle(None);
        let json_text = full.to_json().expect("JSON export succeeds");
        let parsed_json = ProfileBundle::parse_auto(&json_text).expect("JSON import succeeds");
        assert_eq!(parsed_json, full);

        let mut dest_full = Config::default();
        dest_full.set_per_app_dpi(dev, "exe:Photoshop.exe", Some(Dpi::new(800)));
        let non_overwrite = dest_full.import_profile_bundle(&parsed_json, false);
        assert!(non_overwrite >= 3);
        assert_eq!(
            dest_full.per_app_dpi_override(dev, "exe:Photoshop.exe"),
            Some(Dpi::new(800)),
            "existing DPI must not be overwritten when overwrite is false"
        );

        let overwritten = dest_full.import_profile_bundle(&parsed_json, true);
        assert!(overwritten >= 4);
        assert_eq!(
            dest_full.per_app_dpi_override(dev, "exe:Photoshop.exe"),
            Some(Dpi::new(1600))
        );
        assert_eq!(
            dest_full
                .per_app_smartshift_override(dev, "exe:excel.exe")
                .map(|s| s.mode),
            Some(WheelMode::Free)
        );
    }
}
