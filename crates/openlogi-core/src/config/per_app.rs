//! Per-application profiles: the button overrides a device stores for one
//! application, and how the application in front is matched to them.
//!
//! An override replaces a whole button with a single action. Editing addresses
//! a profile by its exact key; matching goes through [`overlay_for`], which
//! also falls back from a Windows executable path to that executable's
//! `exe:<filename>` key, and then to the `app:<alias>` key of the
//! [`Config::apps`] alias that lists the application.

use std::collections::{BTreeMap, BTreeSet};

use super::{Config, SmartShift};
use crate::app::{overlay_for, profile_key_for};
use crate::binding::{Action, Binding, ButtonId};
use crate::hid::Dpi;

impl Config {
    /// Resolve the effective binding map for `device_key`, overlaying the
    /// per-app entry for `bundle_id` (if any) on top of the global per-device
    /// `bindings`. A per-app override replaces the whole button with a
    /// [`Binding::Single`]; everything else falls through.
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
                out.insert(*k, Binding::Single(v.clone()));
            }
        }
        out
    }

    /// Records a per-app override. Creates the device + app entries as
    /// needed; passing an action of `None` removes the override and prunes
    /// the empty app map.
    pub fn set_per_app_binding(
        &mut self,
        device_key: &str,
        bundle_id: &str,
        button: ButtonId,
        action: Option<Action>,
    ) {
        let entry = self
            .devices
            .entry(device_key.to_string())
            .or_default()
            .per_app_bindings
            .entry(bundle_id.to_string())
            .or_default();
        match action {
            Some(a) => {
                entry.insert(button, a);
            }
            None => {
                entry.remove(&button);
            }
        }
        if let Some(d) = self.devices.get_mut(device_key) {
            d.per_app_bindings.retain(|_, m| !m.is_empty());
        }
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
    ) -> Option<&BTreeMap<ButtonId, Action>> {
        self.devices
            .get(device_key)?
            .per_app_bindings
            .get(app)
            .filter(|overrides| !overrides.is_empty())
    }

    /// Every application key `device_key` has a profile for (bindings, DPI, or
    /// SmartShift), deduplicated in sorted key order.
    pub fn app_profiles(&self, device_key: &str) -> impl Iterator<Item = &str> {
        let keys: BTreeSet<&str> = self
            .devices
            .get(device_key)
            .into_iter()
            .flat_map(|device| {
                device
                    .per_app_bindings
                    .keys()
                    .chain(device.per_app_dpi.keys())
                    .chain(device.per_app_smartshift.keys())
                    .map(String::as_str)
            })
            .collect();
        keys.into_iter()
    }

    /// Drop `device_key`'s whole profile (bindings, DPI, and SmartShift) for
    /// `app`. Nothing happens when there is none.
    pub fn remove_app_profile(&mut self, device_key: &str, app: &str) {
        if let Some(device) = self.devices.get_mut(device_key) {
            device.per_app_bindings.remove(app);
            device.per_app_dpi.remove(app);
            device.per_app_smartshift.remove(app);
        }
    }

    /// Whether `device_key` has a non-empty per-app override (bindings, DPI,
    /// or SmartShift) for the foreground app `app`.
    #[must_use]
    pub fn has_app_override(&self, device_key: &str, app: &str) -> bool {
        self.devices.get(device_key).is_some_and(|d| {
            overlay_for(&d.per_app_bindings, &self.apps, app)
                .is_some_and(|overlay| !overlay.is_empty())
                || overlay_for(&d.per_app_dpi, &self.apps, app).is_some()
                || overlay_for(&d.per_app_smartshift, &self.apps, app).is_some()
        })
    }

    /// The key of the profile `device_key` runs the foreground application
    /// `app` under, matched across per-app bindings, DPI, and SmartShift.
    #[must_use]
    pub fn app_profile_for(&self, device_key: &str, app: &str) -> Option<&str> {
        let device = self.devices.get(device_key)?;
        profile_key_for(&device.per_app_bindings, &self.apps, app)
            .or_else(|| profile_key_for(&device.per_app_dpi, &self.apps, app))
            .or_else(|| profile_key_for(&device.per_app_smartshift, &self.apps, app))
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
                    .chain(device.action_ring.per_app.keys())
                    .chain(device.per_app_dpi.keys())
                    .chain(device.per_app_smartshift.keys())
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
    use crate::config::{SMARTSHIFT_AUTO_DISENGAGE_DEFAULT, WheelMode};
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
}
