//! Per-application profiles: the button overrides a device stores for one
//! application, and how the application in front is matched to them.
//!
//! An override replaces a whole button with a single action. Editing addresses
//! a profile by its exact key; matching goes through [`overlay_for`], which
//! also falls back from a Windows executable path to that executable's
//! `exe:<filename>` key, and then to the `app:<alias>` key of the
//! [`Config::apps`] alias that lists the application.

use std::collections::{BTreeMap, BTreeSet};

use super::{Config, SmartShift, ThumbwheelSensitivity};
use crate::app::{overlay_for, profile_key_for};
use crate::binding::{Action, Binding, ButtonId, GestureDirection};
use crate::hid::{Dpi, PointerSpeed};

impl Config {
    /// Resolve the effective binding map for `device_key`, overlaying the
    /// per-app entry for `bundle_id` (if any) on top of the global per-device
    /// `bindings`. A per-app override replaces the whole button with its
    /// configured [`Binding`] (`Single`, `Gesture`, `LongPress`, or `WheelHold`);
    /// everything else falls through.
    ///
    /// Returns an empty map when the device has no recorded bindings yet.
    /// Callers (the GUI / hook) layer their own defaults on top.
    #[must_use]
    pub fn effective_bindings(
        &self,
        device_key: &str,
        bundle_id: Option<&str>,
    ) -> BTreeMap<ButtonId, Binding> {
        let Some(device) = self.devices.get(device_key) else {
            return BTreeMap::new();
        };
        let mut out = device.bindings.clone();
        if let Some(bid) = bundle_id
            && let Some(overlay) = overlay_for(&device.per_app_bindings, &self.apps, bid)
        {
            for (k, v) in overlay {
                out.insert(*k, v.clone());
            }
        }
        out
    }

    /// Records a single-action per-app override (`Binding::Single`). Creates
    /// the device and app entries as needed; passing `None` removes the
    /// override and prunes an empty app map.
    pub fn set_per_app_binding(
        &mut self,
        device_key: &str,
        bundle_id: &str,
        button: ButtonId,
        action: Option<Action>,
    ) {
        self.set_per_app_full_binding(device_key, bundle_id, button, action.map(Binding::Single));
    }

    /// Records a full [`Binding`] (`Single`, `Gesture`, `LongPress`, or
    /// `WheelHold`) per-app override for `button` on `device_key`. Passing
    /// `None` removes the override and prunes an empty app map.
    pub fn set_per_app_full_binding(
        &mut self,
        device_key: &str,
        bundle_id: &str,
        button: ButtonId,
        binding: Option<Binding>,
    ) {
        let entry = self
            .devices
            .entry(device_key.to_string())
            .or_default()
            .per_app_bindings
            .entry(bundle_id.to_string())
            .or_default();
        match binding {
            Some(b) => {
                entry.insert(button, b);
            }
            None => {
                entry.remove(&button);
            }
        }
        if let Some(d) = self.devices.get_mut(device_key) {
            d.per_app_bindings.retain(|_, m| !m.is_empty());
        }
    }

    /// Apply `binding` to `button` on `device_key`'s default profile and align
    /// every existing per-application profile on `device_key` so all profiles
    /// resolve `button` to `binding` without dropping any application profile
    /// tab. Returns the number of existing application profiles on the device.
    pub fn apply_binding_to_all_apps(
        &mut self,
        device_key: &str,
        button: ButtonId,
        binding: Binding,
    ) -> usize {
        let app_keys: Vec<String> = self.app_profiles(device_key).map(str::to_owned).collect();
        if let Some(device) = self.devices.get_mut(device_key) {
            for app_key in &app_keys {
                let has_other_overrides = device.per_app_dpi.contains_key(app_key)
                    || device.per_app_smartshift.contains_key(app_key)
                    || device.per_app_invert_scroll.contains_key(app_key)
                    || device.per_app_thumbwheel_sensitivity.contains_key(app_key)
                    || device.per_app_invert_thumbwheel.contains_key(app_key)
                    || device.per_app_fn_freehand_gestures.contains_key(app_key);
                if let Some(map) = device.per_app_bindings.get_mut(app_key)
                    && map.contains_key(&button)
                {
                    if map.len() > 1 || has_other_overrides {
                        map.remove(&button);
                    } else {
                        map.insert(button, binding.clone());
                    }
                }
            }
            device.per_app_bindings.retain(|_, m| !m.is_empty());
        }
        self.set_binding(device_key, button, binding);
        app_keys.len()
    }

    /// Set or clear a per-application sensor DPI override for `device_key`.
    pub fn set_per_app_dpi(&mut self, device_key: &str, bundle_id: &str, dpi: Option<Dpi>) {
        let device = self.devices.entry(device_key.to_string()).or_default();
        match dpi {
            Some(dpi) => {
                device.per_app_dpi.insert(bundle_id.to_string(), dpi);
            }
            None => {
                device.per_app_dpi.remove(bundle_id);
            }
        }
    }

    /// Exact-key lookup for a device's per-application DPI override.
    #[must_use]
    pub fn per_app_dpi_override(&self, device_key: &str, app: &str) -> Option<Dpi> {
        self.devices.get(device_key)?.per_app_dpi.get(app).copied()
    }

    /// Set or clear a per-application `0x2205` pointer-speed override for `device_key`.
    pub fn set_per_app_pointer_speed(
        &mut self,
        device_key: &str,
        bundle_id: &str,
        speed: Option<PointerSpeed>,
    ) {
        let device = self.devices.entry(device_key.to_owned()).or_default();
        match speed {
            Some(val) => {
                device.per_app_pointer_speed.insert(bundle_id.to_owned(), val);
            }
            None => {
                device.per_app_pointer_speed.remove(bundle_id);
            }
        }
    }

    /// Exact-key lookup for a device's per-application `0x2205` pointer-speed override.
    #[must_use]
    pub fn per_app_pointer_speed_override(
        &self,
        device_key: &str,
        app: &str,
    ) -> Option<PointerSpeed> {
        self.devices
            .get(device_key)?
            .per_app_pointer_speed
            .get(app)
            .copied()
    }

    /// Effective `0x2205` pointer speed for `device_key` when `active_app` has
    /// focus/hover: resolves any matching [`DeviceConfig::per_app_pointer_speed`]
    /// override before falling back to [`DeviceConfig::pointer_speed`].
    #[must_use]
    pub fn effective_pointer_speed(
        &self,
        device_key: &str,
        active_app: Option<&str>,
    ) -> Option<PointerSpeed> {
        let device = self.devices.get(device_key)?;
        device.effective_pointer_speed_for_app(&self.apps, active_app)
    }

    /// Set or clear a per-application SmartShift override for `device_key`.
    pub fn set_per_app_smartshift(
        &mut self,
        device_key: &str,
        bundle_id: &str,
        smartshift: Option<SmartShift>,
    ) {
        let device = self.devices.entry(device_key.to_string()).or_default();
        match smartshift {
            Some(smartshift) => {
                device
                    .per_app_smartshift
                    .insert(bundle_id.to_string(), smartshift);
            }
            None => {
                device.per_app_smartshift.remove(bundle_id);
            }
        }
    }

    /// Exact-key lookup for a device's per-application SmartShift override.
    #[must_use]
    pub fn per_app_smartshift_override(&self, device_key: &str, app: &str) -> Option<SmartShift> {
        self.devices
            .get(device_key)?
            .per_app_smartshift
            .get(app)
            .copied()
    }

    /// Set or clear a per-application vertical scroll inversion override for `device_key`.
    pub fn set_per_app_invert_scroll(
        &mut self,
        device_key: &str,
        bundle_id: &str,
        invert: Option<bool>,
    ) {
        let device = self.devices.entry(device_key.to_string()).or_default();
        match invert {
            Some(inv) => {
                device
                    .per_app_invert_scroll
                    .insert(bundle_id.to_string(), inv);
            }
            None => {
                device.per_app_invert_scroll.remove(bundle_id);
            }
        }
    }

    /// Exact-key lookup for a device's per-application vertical scroll inversion override.
    #[must_use]
    pub fn per_app_invert_scroll_override(&self, device_key: &str, app: &str) -> Option<bool> {
        self.devices
            .get(device_key)?
            .per_app_invert_scroll
            .get(app)
            .copied()
    }

    /// Set or clear a per-application thumbwheel sensitivity override for `device_key`.
    pub fn set_per_app_thumbwheel_sensitivity(
        &mut self,
        device_key: &str,
        bundle_id: &str,
        sensitivity: Option<ThumbwheelSensitivity>,
    ) {
        let device = self.devices.entry(device_key.to_string()).or_default();
        match sensitivity {
            Some(sens) => {
                device
                    .per_app_thumbwheel_sensitivity
                    .insert(bundle_id.to_string(), sens);
            }
            None => {
                device.per_app_thumbwheel_sensitivity.remove(bundle_id);
            }
        }
    }

    /// Exact-key lookup for a device's per-application thumbwheel sensitivity override.
    #[must_use]
    pub fn per_app_thumbwheel_sensitivity_override(
        &self,
        device_key: &str,
        app: &str,
    ) -> Option<ThumbwheelSensitivity> {
        self.devices
            .get(device_key)?
            .per_app_thumbwheel_sensitivity
            .get(app)
            .copied()
    }

    /// Set or clear a per-application horizontal thumbwheel inversion override for `device_key`.
    pub fn set_per_app_invert_thumbwheel(
        &mut self,
        device_key: &str,
        bundle_id: &str,
        invert: Option<bool>,
    ) {
        let device = self.devices.entry(device_key.to_string()).or_default();
        match invert {
            Some(inv) => {
                device
                    .per_app_invert_thumbwheel
                    .insert(bundle_id.to_string(), inv);
            }
            None => {
                device.per_app_invert_thumbwheel.remove(bundle_id);
            }
        }
    }

    /// Exact-key lookup for a device's per-application horizontal thumbwheel inversion override.
    #[must_use]
    pub fn per_app_invert_thumbwheel_override(&self, device_key: &str, app: &str) -> Option<bool> {
        self.devices
            .get(device_key)?
            .per_app_invert_thumbwheel
            .get(app)
            .copied()
    }

    /// Set the per-application free-hand `DuoLink` `Fn` motion gesture map for
    /// `bundle_id` on `device_key`. Passing an empty map records an explicit
    /// per-application `Off` override; call
    /// [`Self::clear_per_app_fn_freehand_gestures`] to inherit the device default.
    pub fn set_per_app_fn_freehand_gestures(
        &mut self,
        device_key: &str,
        bundle_id: &str,
        gestures: BTreeMap<GestureDirection, Action>,
    ) {
        self.devices
            .entry(device_key.to_string())
            .or_default()
            .per_app_fn_freehand_gestures
            .insert(bundle_id.to_string(), gestures);
    }

    /// Set or clear a single `direction` inside `bundle_id`'s per-application
    /// free-hand `DuoLink` `Fn` motion gesture map on `device_key`.
    ///
    /// When `bundle_id` does not yet have its own map, seeds it from the device
    /// default [`Self::fn_freehand_gestures`] first so editing one direction
    /// preserves the remaining directions. Clearing all four directions leaves
    /// an explicit empty (`Off`) per-application entry intact.
    pub fn set_per_app_fn_freehand_gesture_direction(
        &mut self,
        device_key: &str,
        bundle_id: &str,
        direction: GestureDirection,
        action: Option<Action>,
    ) {
        let seeded = self.fn_freehand_gestures(device_key).clone();
        let map = self
            .devices
            .entry(device_key.to_string())
            .or_default()
            .per_app_fn_freehand_gestures
            .entry(bundle_id.to_string())
            .or_insert(seeded);
        match action {
            Some(act) => {
                map.insert(direction, act);
            }
            None => {
                map.remove(&direction);
            }
        }
    }

    /// Remove `bundle_id`'s per-application free-hand `DuoLink` `Fn` motion
    /// gesture override on `device_key` so `bundle_id` inherits the device default.
    pub fn clear_per_app_fn_freehand_gestures(&mut self, device_key: &str, bundle_id: &str) {
        if let Some(device) = self.devices.get_mut(device_key) {
            device.per_app_fn_freehand_gestures.remove(bundle_id);
        }
    }

    /// Exact-key lookup for a device's per-application free-hand `DuoLink` `Fn`
    /// gesture map (`Some(&empty_map)` when explicitly turned `Off` for `app`,
    /// `None` when inheriting the device default).
    #[must_use]
    pub fn per_app_fn_freehand_gestures_override(
        &self,
        device_key: &str,
        app: &str,
    ) -> Option<&BTreeMap<GestureDirection, Action>> {
        self.devices
            .get(device_key)?
            .per_app_fn_freehand_gestures
            .get(app)
    }

    /// Persist an interactively toggled or scrubbed [`Dpi`] value (and optional
    /// updated preset slots) into the active scope without clobbering unrelated
    /// profiles:
    ///
    /// - When `active_app` matches an authored [`DeviceConfig::per_app_dpi`]
    ///   entry for `device_key`, updates that per-application DPI override and
    ///   leaves the device-wide DPI untouched.
    /// - Otherwise, when `route_key` carries a per-link DPI override, updates
    ///   that link override (and `dpi_presets` when `updated_presets` is `Some`).
    /// - Otherwise updates the device-wide [`DeviceConfig::dpi`] (and
    ///   `dpi_presets` when `updated_presets` is `Some`).
    pub fn persist_interactive_dpi(
        &mut self,
        device_key: &str,
        route_key: &str,
        active_app: Option<&str>,
        dpi: Dpi,
        updated_presets: Option<Vec<Dpi>>,
    ) {
        let matched_app_key = active_app.and_then(|app| {
            let device = self.devices.get(device_key)?;
            profile_key_for(&device.per_app_dpi, &self.apps, app).map(str::to_owned)
        });
        if let Some(app_key) = matched_app_key {
            self.set_per_app_dpi(device_key, &app_key, Some(dpi));
            return;
        }
        if let Some(device) = self.devices.get_mut(device_key)
            && let Some(link) = device.links.get_mut(route_key)
            && link.overrides.dpi.is_some()
        {
            link.overrides.dpi = Some(dpi);
            if let Some(presets) = updated_presets {
                device.dpi_presets = presets;
            }
            return;
        }
        self.set_dpi(device_key, dpi);
        if let Some(presets) = updated_presets {
            self.devices
                .entry(device_key.to_owned())
                .or_default()
                .dpi_presets = presets;
        }
    }

    /// Persist an interactively toggled or scrubbed [`PointerSpeed`] value (and
    /// optional updated 2-slot presets) into the active scope without clobbering
    /// unrelated profiles:
    ///
    /// - When `active_app` matches an authored [`DeviceConfig::per_app_pointer_speed`]
    ///   entry for `device_key`, updates that per-application pointer speed
    ///   override and leaves the device-wide pointer speed and presets untouched.
    /// - Otherwise updates the device-wide [`DeviceConfig::pointer_speed`] (and
    ///   [`DeviceConfig::pointer_speed_presets`] when `updated_presets` is `Some`).
    pub fn persist_interactive_pointer_speed(
        &mut self,
        device_key: &str,
        active_app: Option<&str>,
        speed: PointerSpeed,
        updated_presets: Option<[PointerSpeed; 2]>,
    ) {
        let matched_app_key = active_app.and_then(|app| {
            let device = self.devices.get(device_key)?;
            profile_key_for(&device.per_app_pointer_speed, &self.apps, app).map(str::to_owned)
        });
        if let Some(app_key) = matched_app_key {
            self.set_per_app_pointer_speed(device_key, &app_key, Some(speed));
            return;
        }
        self.set_pointer_speed(device_key, speed);
        if let Some(presets) = updated_presets {
            self.devices
                .entry(device_key.to_owned())
                .or_default()
                .pointer_speed_presets = Some(presets);
        }
    }

    /// Persist a hardware-toggled [`SmartShift`] state into the active scope so
    /// subsequent cold restarts, wireless wakes (`0x1d4b`), and confirmation
    /// passes preserve the user's chosen wheel mode instead of reverting it.
    ///
    /// - When `active_app` matches an authored [`DeviceConfig::per_app_smartshift`]
    ///   entry for `device_key`, updates that per-application override.
    /// - Otherwise, when `route_key` carries a per-link SmartShift override,
    ///   updates that link override.
    /// - Otherwise updates the device-wide [`DeviceConfig::smartshift`] setting.
    pub fn persist_toggled_smartshift(
        &mut self,
        device_key: &str,
        route_key: &str,
        active_app: Option<&str>,
        smartshift: SmartShift,
    ) {
        let matched_app_key = active_app.and_then(|app| {
            let device = self.devices.get(device_key)?;
            profile_key_for(&device.per_app_smartshift, &self.apps, app).map(str::to_owned)
        });
        if let Some(app_key) = matched_app_key {
            self.set_per_app_smartshift(device_key, &app_key, Some(smartshift));
            return;
        }
        if let Some(link) = self
            .devices
            .get_mut(device_key)
            .and_then(|device| device.links.get_mut(route_key))
            && link.overrides.smartshift.is_some()
        {
            link.overrides.smartshift = Some(smartshift);
            return;
        }
        self.set_smartshift(device_key, smartshift);
    }

    /// The overrides `device_key` stores for the application key `app`,
    /// or `None` when it has no profile for it.
    ///
    /// Exact key, deliberately: this answers "what did the user author under
    /// this key", which is what an editor needs to show and to clear. The
    /// question [`Self::has_app_override`] answers - "will the app in front hit
    /// a profile" - is the matcher's, and goes through the same `exe:` and
    /// alias fallbacks the matcher does. The two look interchangeable and are
    /// not.
    #[must_use]
    pub fn per_app_overrides(
        &self,
        device_key: &str,
        app: &str,
    ) -> Option<&BTreeMap<ButtonId, Binding>> {
        self.devices
            .get(device_key)?
            .per_app_bindings
            .get(app)
            .filter(|overrides| !overrides.is_empty())
    }

    /// Every application key `device_key` has a profile for (bindings, `Fn`
    /// free-hand gestures, DPI, SmartShift, or scroll/thumbwheel overrides),
    /// deduplicated in sorted key order.
    pub fn app_profiles(&self, device_key: &str) -> impl Iterator<Item = &str> {
        let keys: BTreeSet<&str> = self
            .devices
            .get(device_key)
            .into_iter()
            .flat_map(|device| {
                device
                    .per_app_bindings
                    .keys()
                    .chain(device.per_app_fn_freehand_gestures.keys())
                    .chain(device.per_app_dpi.keys())
                    .chain(device.per_app_pointer_speed.keys())
                    .chain(device.per_app_smartshift.keys())
                    .chain(device.per_app_invert_scroll.keys())
                    .chain(device.per_app_thumbwheel_sensitivity.keys())
                    .chain(device.per_app_invert_thumbwheel.keys())
                    .map(String::as_str)
            })
            .collect();
        keys.into_iter()
    }

    /// Drop `device_key`'s whole profile (bindings, `Fn` free-hand gestures,
    /// DPI, SmartShift, and scroll/thumbwheel overrides) for `app`. Nothing
    /// happens when there is none.
    pub fn remove_app_profile(&mut self, device_key: &str, app: &str) {
        if let Some(device) = self.devices.get_mut(device_key) {
            device.per_app_bindings.remove(app);
            device.per_app_fn_freehand_gestures.remove(app);
            device.per_app_dpi.remove(app);
            device.per_app_pointer_speed.remove(app);
            device.per_app_smartshift.remove(app);
            device.per_app_invert_scroll.remove(app);
            device.per_app_thumbwheel_sensitivity.remove(app);
            device.per_app_invert_thumbwheel.remove(app);
        }
    }

    /// Whether `device_key` has a non-empty per-app override (bindings, `Fn`
    /// free-hand gestures, DPI, SmartShift, or scroll/thumbwheel settings) for
    /// the foreground app `app`.
    #[must_use]
    pub fn has_app_override(&self, device_key: &str, app: &str) -> bool {
        self.devices.get(device_key).is_some_and(|d| {
            overlay_for(&d.per_app_bindings, &self.apps, app)
                .is_some_and(|overlay| !overlay.is_empty())
                || overlay_for(&d.per_app_fn_freehand_gestures, &self.apps, app).is_some()
                || overlay_for(&d.per_app_dpi, &self.apps, app).is_some()
                || overlay_for(&d.per_app_pointer_speed, &self.apps, app).is_some()
                || overlay_for(&d.per_app_smartshift, &self.apps, app).is_some()
                || overlay_for(&d.per_app_invert_scroll, &self.apps, app).is_some()
                || overlay_for(&d.per_app_thumbwheel_sensitivity, &self.apps, app).is_some()
                || overlay_for(&d.per_app_invert_thumbwheel, &self.apps, app).is_some()
        })
    }

    /// The key of the profile `device_key` runs the foreground application
    /// `app` under, matched across all per-app binding, gesture, pointer, and
    /// scroll maps.
    #[must_use]
    pub fn app_profile_for(&self, device_key: &str, app: &str) -> Option<&str> {
        let device = self.devices.get(device_key)?;
        profile_key_for(&device.per_app_bindings, &self.apps, app)
            .or_else(|| profile_key_for(&device.per_app_fn_freehand_gestures, &self.apps, app))
            .or_else(|| profile_key_for(&device.per_app_dpi, &self.apps, app))
            .or_else(|| profile_key_for(&device.per_app_pointer_speed, &self.apps, app))
            .or_else(|| profile_key_for(&device.per_app_smartshift, &self.apps, app))
            .or_else(|| profile_key_for(&device.per_app_invert_scroll, &self.apps, app))
            .or_else(|| profile_key_for(&device.per_app_thumbwheel_sensitivity, &self.apps, app))
            .or_else(|| profile_key_for(&device.per_app_invert_thumbwheel, &self.apps, app))
    }

    /// The first per-app profile, by device and then key, whose `app:` key
    /// names an alias [`Self::apps`] does not define, as `(device, key)`.
    /// Such a profile could never apply, so loading rejects it.
    #[cfg(feature = "fs")]
    pub(super) fn undefined_app_alias(&self) -> Option<(&str, &str)> {
        self.devices
            .iter()
            .find_map(|(device_key, device)| {
                device
                    .per_app_bindings
                    .keys()
                    .chain(device.per_app_fn_freehand_gestures.keys())
                    .chain(device.action_ring.per_app.keys())
                    .chain(device.per_app_dpi.keys())
                    .chain(device.per_app_pointer_speed.keys())
                    .chain(device.per_app_smartshift.keys())
                    .chain(device.per_app_invert_scroll.keys())
                    .chain(device.per_app_thumbwheel_sensitivity.keys())
                    .chain(device.per_app_invert_thumbwheel.keys())
                    .find(|key| self.apps.is_undefined_reference(key))
                    .map(|key| (device_key.as_str(), key.as_str()))
            })
            .or_else(|| {
                self.action_ring
                    .per_app
                    .keys()
                    .find(|key| self.apps.is_undefined_reference(key))
                    .map(|key| ("action_ring", key.as_str()))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{ProfileBundle, SMARTSHIFT_AUTO_DISENGAGE_DEFAULT, WheelMode};
    use crate::hid::SmartShiftAutoDisengage;

    #[test]
    fn per_app_dpi_and_smartshift_participate_in_profile_enumeration_lookup_and_deletion() {
        let mut cfg = Config::default();
        let dev = "unit:1234";
        cfg.set_per_app_dpi(dev, "exe:Photoshop.exe", Some(Dpi::new(1600)));
        let free = SmartShift {
            mode: WheelMode::Free,
            auto_disengage: SmartShiftAutoDisengage::Threshold(SMARTSHIFT_AUTO_DISENGAGE_DEFAULT),
            tunable_torque: None,
        };
        cfg.set_per_app_smartshift(dev, "exe:excel.exe", Some(free));
        cfg.set_per_app_binding(dev, "exe:Photoshop.exe", ButtonId::Back, Some(Action::Undo));

        let profiles: Vec<&str> = cfg.app_profiles(dev).collect();
        assert_eq!(profiles, ["exe:Photoshop.exe", "exe:excel.exe"]);
        assert!(cfg.has_app_override(dev, r"c:\office\excel.exe"));
        assert_eq!(
            cfg.app_profile_for(dev, r"c:\office\excel.exe"),
            Some("exe:excel.exe")
        );

        cfg.remove_app_profile(dev, "exe:Photoshop.exe");
        assert_eq!(cfg.per_app_dpi_override(dev, "exe:Photoshop.exe"), None);
        assert_eq!(cfg.per_app_overrides(dev, "exe:Photoshop.exe"), None);
        assert_eq!(cfg.app_profiles(dev).collect::<Vec<_>>(), ["exe:excel.exe"]);
    }

    #[test]
    fn persist_toggled_smartshift_updates_active_scope_without_clobbering_defaults() {
        let mut cfg = Config::default();
        let dev = "serial:2340lz53k178";
        let route = "bolt:aa00:1";
        let ratchet = SmartShift {
            mode: WheelMode::Ratchet,
            auto_disengage: SmartShiftAutoDisengage::Threshold(SMARTSHIFT_AUTO_DISENGAGE_DEFAULT),
            tunable_torque: None,
        };
        let free = SmartShift {
            mode: WheelMode::Free,
            ..ratchet
        };

        // 1. Default device scope: persists `free` directly to `[devices.<key>.smartshift]`.
        cfg.set_smartshift(dev, ratchet);
        cfg.persist_toggled_smartshift(dev, route, Some("exe:notepad.exe"), free);
        assert_eq!(cfg.devices[dev].smartshift, Some(free));

        // 2. Active per-app SmartShift override: updates the matching app override
        //    while leaving the device-wide fallback untouched.
        cfg.set_per_app_smartshift(dev, "exe:excel.exe", Some(ratchet));
        cfg.persist_toggled_smartshift(dev, route, Some(r"C:\Office\EXCEL.EXE"), free);
        assert_eq!(
            cfg.per_app_smartshift_override(dev, "exe:excel.exe"),
            Some(free)
        );

        // 3. Per-link SmartShift override (when no per-app override matches):
        //    updates the link override so reconnects on that link keep free-spin.
        cfg.set_smartshift(dev, ratchet);
        let canonical = crate::device_order::PhysicalDeviceKey::parse(dev).expect("canonical key");
        cfg.adopt_route(&canonical, route, None);
        cfg.devices
            .get_mut(dev)
            .expect("device exists")
            .links
            .get_mut(route)
            .expect("link exists")
            .overrides
            .smartshift = Some(ratchet);
        cfg.persist_toggled_smartshift(dev, route, Some("exe:notepad.exe"), free);
        assert_eq!(
            cfg.devices[dev].effective_smartshift(route),
            Some(free),
            "per-link override must update to the toggled wheel mode"
        );
    }

    #[test]
    fn per_app_full_bindings_scroll_overrides_and_apply_to_all_apps_preserve_profiles() {
        let mut cfg = Config::default();
        let dev = "unit:mx3s";

        // App A has ONLY a Back override (`Paste`); App B has Back (`Undo`) + DPI (`1600`);
        // App C has per-app scroll/thumbwheel and Fn free-hand gesture overrides.
        cfg.set_per_app_binding(dev, "exe:app_a.exe", ButtonId::Back, Some(Action::Paste));
        let gesture_override = Binding::Gesture(BTreeMap::from([
            (GestureDirection::Click, Action::PlayPause),
            (GestureDirection::Up, Action::VolumeUp),
        ]));
        cfg.set_per_app_full_binding(
            dev,
            "exe:app_b.exe",
            ButtonId::GestureButton,
            Some(gesture_override.clone()),
        );
        cfg.set_per_app_binding(dev, "exe:app_b.exe", ButtonId::Back, Some(Action::Undo));
        cfg.set_per_app_dpi(dev, "exe:app_b.exe", Some(Dpi::new(1600)));

        cfg.set_per_app_invert_scroll(dev, "exe:app_c.exe", Some(true));
        let sens = ThumbwheelSensitivity::from_rounded(75.0);
        cfg.set_per_app_thumbwheel_sensitivity(dev, "exe:app_c.exe", Some(sens));
        cfg.set_per_app_invert_thumbwheel(dev, "exe:app_c.exe", Some(true));
        cfg.set_per_app_fn_freehand_gesture_direction(
            dev,
            "exe:app_c.exe",
            GestureDirection::Left,
            Some(Action::PrevTab),
        );

        assert_eq!(
            cfg.effective_bindings(dev, Some(r"c:\bin\app_b.exe"))
                .get(&ButtonId::GestureButton),
            Some(&gesture_override)
        );
        let dev_cfg = &cfg.devices[dev];
        assert!(dev_cfg.effective_invert_scroll_for_app(
            &cfg.apps,
            "bolt:1",
            Some(r"c:\bin\app_c.exe")
        ));
        assert_eq!(
            dev_cfg.effective_thumbwheel_sensitivity_for_app(
                &cfg.apps,
                ThumbwheelSensitivity::from_rounded(20.0),
                Some(r"c:\bin\app_c.exe")
            ),
            sens
        );
        assert!(
            dev_cfg.effective_invert_thumbwheel_for_app(&cfg.apps, Some(r"c:\bin\app_c.exe"))
        );
        assert_eq!(
            dev_cfg
                .effective_fn_freehand_gestures_for_app(&cfg.apps, Some(r"c:\bin\app_c.exe"))
                .get(&GestureDirection::Left),
            Some(&Action::PrevTab)
        );

        // Apply `Back = Copy` to all apps: every profile resolves `Back` to `Copy`,
        // AND `exe:app_a.exe` (which only had `Back` overridden) remains in `app_profiles`!
        let count = cfg.apply_binding_to_all_apps(dev, ButtonId::Back, Binding::Single(Action::Copy));
        assert_eq!(count, 3);
        assert_eq!(
            cfg.app_profiles(dev).collect::<Vec<_>>(),
            ["exe:app_a.exe", "exe:app_b.exe", "exe:app_c.exe"]
        );
        for app in ["exe:app_a.exe", "exe:app_b.exe", "exe:app_c.exe"] {
            assert_eq!(
                cfg.effective_bindings(dev, Some(app)).get(&ButtonId::Back),
                Some(&Binding::Single(Action::Copy)),
                "{app} must resolve Back to Copy"
            );
        }
    }

    #[test]
    fn persist_interactive_dpi_updates_default_per_app_and_link_scopes() {
        let mut cfg = Config::default();
        let dev = "serial:2340lz53k178";
        let route = "bolt:aa00:1";

        // 1. Default scope: updates global `device.dpi` and `dpi_presets`.
        cfg.persist_interactive_dpi(
            dev,
            route,
            Some("exe:notepad.exe"),
            Dpi::new(1200),
            Some(vec![Dpi::new(1200), Dpi::new(2400)]),
        );
        assert_eq!(cfg.devices[dev].dpi, Some(Dpi::new(1200)));
        assert_eq!(
            cfg.devices[dev].dpi_presets,
            vec![Dpi::new(1200), Dpi::new(2400)]
        );

        // 2. Per-app DPI scope: updates only `per_app_dpi` without clobbering global `dpi`.
        cfg.set_per_app_dpi(dev, "exe:Photoshop.exe", Some(Dpi::new(800)));
        cfg.persist_interactive_dpi(
            dev,
            route,
            Some(r"C:\Program Files\Adobe\Photoshop.exe"),
            Dpi::new(1650),
            Some(vec![Dpi::new(900), Dpi::new(1650)]),
        );
        assert_eq!(
            cfg.per_app_dpi_override(dev, "exe:Photoshop.exe"),
            Some(Dpi::new(1650))
        );
        assert_eq!(
            cfg.devices[dev].dpi,
            Some(Dpi::new(1200)),
            "global DPI must remain untouched when scrubbing inside a per-app DPI profile"
        );
        assert_eq!(
            cfg.devices[dev].dpi_presets,
            vec![Dpi::new(1200), Dpi::new(2400)]
        );

        // 3. Per-link DPI override scope: updates `links[route].overrides.dpi` and `dpi_presets`.
        let canonical = crate::device_order::PhysicalDeviceKey::parse(dev).expect("canonical key");
        cfg.adopt_route(&canonical, route, None);
        cfg.devices
            .get_mut(dev)
            .expect("device exists")
            .links
            .get_mut(route)
            .expect("link exists")
            .overrides
            .dpi = Some(Dpi::new(1000));
        cfg.persist_interactive_dpi(
            dev,
            route,
            Some("exe:notepad.exe"),
            Dpi::new(1800),
            Some(vec![Dpi::new(1800), Dpi::new(3200)]),
        );
        assert_eq!(cfg.devices[dev].effective_dpi(route), Some(Dpi::new(1800)));
        assert_eq!(cfg.devices[dev].dpi, Some(Dpi::new(1200)));
        assert_eq!(
            cfg.devices[dev].dpi_presets,
            vec![Dpi::new(1800), Dpi::new(3200)]
        );
    }

    #[test]
    fn persist_interactive_pointer_speed_and_bundle_roundtrip_default_and_per_app_scopes() {
        let mut cfg = Config::default();
        let dev = "unit:m590";
        let slow = PointerSpeed::clamped(160);
        let normal = PointerSpeed::DEFAULT;
        let fast = PointerSpeed::clamped(480);

        // 1. Default scope: updates device.pointer_speed and pointer_speed_presets.
        cfg.persist_interactive_pointer_speed(
            dev,
            Some("exe:notepad.exe"),
            fast,
            Some([normal, fast]),
        );
        assert_eq!(cfg.effective_pointer_speed(dev, None), Some(fast));
        assert_eq!(
            cfg.effective_pointer_speed(dev, Some("exe:notepad.exe")),
            Some(fast)
        );
        assert_eq!(cfg.pointer_speed_presets(dev), Some([normal, fast]));

        // 2. Per-app scope: updates per_app_pointer_speed without clobbering global pointer_speed.
        cfg.set_per_app_pointer_speed(dev, "exe:Photoshop.exe", Some(slow));
        assert!(cfg.has_app_override(dev, r"C:\Adobe\Photoshop.exe"));
        assert_eq!(
            cfg.effective_pointer_speed(dev, Some(r"C:\Adobe\Photoshop.exe")),
            Some(slow)
        );

        let refined = PointerSpeed::clamped(200);
        cfg.persist_interactive_pointer_speed(
            dev,
            Some(r"C:\Adobe\Photoshop.exe"),
            refined,
            Some([slow, refined]),
        );
        assert_eq!(
            cfg.per_app_pointer_speed_override(dev, "exe:Photoshop.exe"),
            Some(refined)
        );
        assert_eq!(cfg.pointer_speed(dev), Some(fast));
        assert_eq!(cfg.pointer_speed_presets(dev), Some([normal, fast]));

        // 3. ProfileBundle full & single-app export/import round-trip.
        let full_bundle = cfg.export_profile_bundle(None);
        let full_json = full_bundle.to_json().expect("serialize full bundle");
        let parsed_full = ProfileBundle::from_json(&full_json).expect("parse full bundle");
        let mut imported_cfg = Config::default();
        assert!(imported_cfg.import_profile_bundle(&parsed_full, false) >= 2);
        assert_eq!(
            imported_cfg.pointer_speed_presets(dev),
            Some([normal, fast])
        );
        assert_eq!(
            imported_cfg.per_app_pointer_speed_override(dev, "exe:Photoshop.exe"),
            Some(refined)
        );

        cfg.remove_app_profile(dev, "exe:Photoshop.exe");
        assert_eq!(
            cfg.per_app_pointer_speed_override(dev, "exe:Photoshop.exe"),
            None
        );
    }

    #[test]
    fn per_app_fn_freehand_gestures_explicit_off_roundtrips_toml_and_clears_to_default() {
        let mut cfg = Config::default();
        let dev = "unit:mx3s";
        let default_desktops = BTreeMap::from([
            (GestureDirection::Left, Action::PreviousDesktop),
            (GestureDirection::Right, Action::NextDesktop),
            (GestureDirection::Up, Action::MissionControl),
            (GestureDirection::Down, Action::ShowDesktop),
        ]);
        cfg.set_fn_freehand_gestures(dev, default_desktops.clone());

        // Setting empty map on Photoshop explicitly disables free-hand Fn motion in Photoshop.
        cfg.set_per_app_fn_freehand_gestures(dev, "exe:Photoshop.exe", BTreeMap::new());
        assert_eq!(
            cfg.per_app_fn_freehand_gestures_override(dev, "exe:Photoshop.exe"),
            Some(&BTreeMap::new())
        );
        assert!(cfg.has_app_override(dev, r"c:\adobe\Photoshop.exe"));
        assert!(
            cfg.devices[dev]
                .effective_fn_freehand_gestures_for_app(&cfg.apps, Some(r"c:\adobe\Photoshop.exe"))
                .is_empty()
        );

        // Editing a single direction on a fresh app seeds from Default (`default_desktops`).
        cfg.set_per_app_fn_freehand_gesture_direction(
            dev,
            "exe:code.exe",
            GestureDirection::Left,
            Some(Action::PrevTab),
        );
        let code_map = cfg.devices[dev]
            .effective_fn_freehand_gestures_for_app(&cfg.apps, Some("exe:code.exe"));
        assert_eq!(code_map.get(&GestureDirection::Left), Some(&Action::PrevTab));
        assert_eq!(
            code_map.get(&GestureDirection::Right),
            Some(&Action::NextDesktop)
        );

        // Round-trip through TOML (`toml::to_string` / `toml::from_str`) and ProfileBundle.
        let encoded = toml::to_string(&cfg).expect("serialize config");
        let reloaded: Config = toml::from_str(&encoded).expect("deserialize config");
        assert!(
            reloaded.devices[dev]
                .effective_fn_freehand_gestures_for_app(
                    &reloaded.apps,
                    Some("exe:Photoshop.exe")
                )
                .is_empty(),
            "explicit empty per-app Off map must survive TOML round-trip"
        );
        assert_eq!(
            reloaded.devices[dev]
                .effective_fn_freehand_gestures_for_app(&reloaded.apps, Some("exe:notepad.exe")),
            &default_desktops
        );

        let bundle = reloaded.export_profile_bundle(Some("exe:Photoshop.exe"));
        let bundle_toml = bundle.to_toml().expect("bundle toml");
        let parsed_bundle = ProfileBundle::from_toml(&bundle_toml).expect("parse bundle");
        let mut imported_cfg = Config::default();
        imported_cfg.set_fn_freehand_gestures(dev, default_desktops.clone());
        assert_eq!(imported_cfg.import_profile_bundle(&parsed_bundle, true), 1);
        assert!(
            imported_cfg.devices[dev]
                .effective_fn_freehand_gestures_for_app(
                    &imported_cfg.apps,
                    Some("exe:Photoshop.exe")
                )
                .is_empty()
        );

        // `clear_per_app_fn_freehand_gestures` removes the override and restores Default inheritance.
        let mut cleared = reloaded;
        cleared.clear_per_app_fn_freehand_gestures(dev, "exe:Photoshop.exe");
        assert_eq!(
            cleared.per_app_fn_freehand_gestures_override(dev, "exe:Photoshop.exe"),
            None
        );
        assert_eq!(
            cleared.devices[dev]
                .effective_fn_freehand_gestures_for_app(&cleared.apps, Some("exe:Photoshop.exe")),
            &default_desktops
        );
    }
}
