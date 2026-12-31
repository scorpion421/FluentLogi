//! One device's stored settings, a field at a time: the getters and setters
//! that address a [`DeviceConfig`](super::DeviceConfig) entry by its config key.
//!
//! A getter answers for a device with no entry the way a fresh entry would, and
//! a setter creates the entry it needs. Settings with rules of their own live
//! beside this file: gesture mode in [`gestures`](super::gestures),
//! per-application profiles in [`per_app`](super::per_app).

use std::collections::{BTreeMap, BTreeSet};

use super::{
    CameraControls, CameraStreamMode, Config, DeviceConfig, DeviceIdentity, DisableKey, GKeyOwner,
    GamingKeyMode, LightSettings, Lighting, MomentumScrolling, OnboardMemory, ScrollResolution,
    SmartShift, SmoothWheelMode, SmoothWheelPolicy, ThumbwheelSensitivity,
};
use crate::binding::{
    Action, ActionRingConfig, ActionRingIcon, ActionRingSize, ActionRingSlot, Binding, ButtonId,
    GKeyProfile, GamingLayout, GestureDirection, KeypadPage, RingAction, default_binding_on,
};
use crate::hid::{Dpi, PointerSpeed, ReportRate};

impl Config {
    /// The bindings stored for `device_key` as they were committed, or an
    /// empty map when the device has none yet. The effective per-button map,
    /// with defaults and the per-app overlay applied, is
    /// [`crate::bindings::bindings_for`].
    #[must_use]
    pub fn stored_bindings(&self, device_key: &str) -> BTreeMap<ButtonId, Binding> {
        self.devices
            .get(device_key)
            .map_or_else(Default::default, |d| d.bindings.clone())
    }

    /// Records `binding` for `button` on `device_key`, creating the device
    /// entry if needed. Replaces the whole binding (use
    /// [`Self::set_gesture_direction`] to edit one direction of a gesture
    /// binding in place).
    pub fn set_binding(&mut self, device_key: &str, button: ButtonId, binding: Binding) {
        self.devices
            .entry(device_key.to_string())
            .or_default()
            .bindings
            .insert(button, binding);
    }

    /// Whether `device_key` uses a custom device-specific Actions Ring override
    /// rather than the shared cross-device [`Self::action_ring`].
    #[must_use]
    pub fn uses_custom_action_ring(&self, device_key: &str) -> bool {
        self.devices
            .get(device_key)
            .is_some_and(DeviceConfig::has_custom_action_ring)
    }

    /// Enable or disable a custom device-specific Actions Ring override for
    /// `device_key`.
    ///
    /// Enabling seeds the device's override from the current shared ring (when
    /// the device has no custom ring yet) without copying the global shortcut;
    /// disabling returns the device to the shared ring and clears its dormant
    /// override table.
    pub fn set_use_custom_action_ring(&mut self, device_key: &str, use_custom: bool) {
        let shared = self.action_ring.clone();
        let device = self.devices.entry(device_key.to_string()).or_default();
        if use_custom {
            if device.action_ring.is_default() {
                let mut seeded = shared;
                seeded.shortcut = None;
                device.action_ring = seeded;
            }
            device.use_custom_action_ring = true;
        } else {
            device.use_custom_action_ring = false;
            device.action_ring = ActionRingConfig::default();
        }
    }

    /// Copy the shared Actions Ring layouts and appearance into `device_key`'s
    /// custom override and activate `use_custom_action_ring = true`.
    pub fn copy_shared_ring_to_device(&mut self, device_key: &str) {
        let mut seeded = self.action_ring.clone();
        seeded.shortcut = None;
        let device = self.devices.entry(device_key.to_string()).or_default();
        device.action_ring = seeded;
        device.use_custom_action_ring = true;
    }

    /// Promote `device_key`'s custom Actions Ring into the shared cross-device
    /// [`Self::action_ring`] (preserving the existing global shortcut) and
    /// switch `device_key` back to shared mode.
    pub fn promote_device_ring_to_shared(&mut self, device_key: &str) {
        let existing_shortcut = self.action_ring.shortcut.clone();
        if let Some(device) = self.devices.get_mut(device_key)
            && device.has_custom_action_ring()
        {
            let mut promoted = std::mem::take(&mut device.action_ring);
            promoted.shortcut = existing_shortcut;
            self.action_ring = promoted;
            device.use_custom_action_ring = false;
        }
    }

    /// Effective Actions Ring configuration for an optional triggering device:
    /// returns `device_key`'s custom override when enabled, otherwise the
    /// shared cross-device [`Self::action_ring`].
    #[must_use]
    pub fn effective_action_ring(&self, device_key: Option<&str>) -> ActionRingConfig {
        if let Some(key) = device_key
            && let Some(device) = self.devices.get(key)
            && device.has_custom_action_ring()
        {
            return device.action_ring.clone();
        }
        self.action_ring.clone()
    }

    /// Mutable reference to the active Actions Ring targeted by `device_key`
    /// (`device.action_ring` when `device_key` uses a custom override, else the
    /// shared cross-device [`Self::action_ring`]).
    pub fn target_action_ring_mut(&mut self, device_key: Option<&str>) -> &mut ActionRingConfig {
        if let Some(key) = device_key
            && self.uses_custom_action_ring(key)
        {
            return &mut self.devices.entry(key.to_string()).or_default().action_ring;
        }
        &mut self.action_ring
    }

    /// Effective Actions Ring settings for `device_key`, resolving to the
    /// shared cross-device ring unless `device_key` opts into a custom override.
    #[must_use]
    pub fn action_ring(&self, device_key: &str) -> ActionRingConfig {
        self.effective_action_ring(Some(device_key))
    }

    /// Enable or disable the Actions Ring active for `device_key`.
    pub fn set_action_ring_enabled(&mut self, device_key: &str, enabled: bool) {
        self.target_action_ring_mut(Some(device_key)).enabled = enabled;
    }

    /// Enable or disable ring hover and activation haptics for `device_key`'s active ring.
    pub fn set_action_ring_haptics(&mut self, device_key: &str, enabled: bool) {
        self.target_action_ring_mut(Some(device_key)).haptics = enabled;
    }

    /// Set how large `device_key`'s active Actions Ring is drawn.
    pub fn set_action_ring_size(&mut self, device_key: &str, size: ActionRingSize) {
        self.target_action_ring_mut(Some(device_key)).size = size;
    }

    /// Replace or clear one slot in `device_key`'s active default Actions Ring layout.
    pub fn set_action_ring_slot(
        &mut self,
        device_key: &str,
        slot: ActionRingSlot,
        action: Option<RingAction>,
    ) {
        self.target_action_ring_mut(Some(device_key))
            .default
            .set_action(slot, action);
    }

    /// Set or restore the action-derived icon for one default ring slot on `device_key`'s active ring.
    pub fn set_action_ring_icon(
        &mut self,
        device_key: &str,
        slot: ActionRingSlot,
        icon: Option<ActionRingIcon>,
    ) {
        self.target_action_ring_mut(Some(device_key))
            .default
            .set_icon(slot, icon);
    }

    /// The ordered DPI preset list for `device_key`, or an empty `Vec` if the
    /// device has none configured yet.
    #[must_use]
    pub fn dpi_presets(&self, device_key: &str) -> Vec<Dpi> {
        self.devices
            .get(device_key)
            .map_or_else(Default::default, |d| d.dpi_presets.clone())
    }

    /// Replace the DPI preset list for `device_key`. Pass an empty `Vec` to
    /// clear (the device block is kept; the field is just omitted on save
    /// thanks to `skip_serializing_if`).
    pub fn set_dpi_presets(&mut self, device_key: &str, presets: Vec<Dpi>) {
        self.devices
            .entry(device_key.to_string())
            .or_default()
            .dpi_presets = presets;
    }

    /// The last-known [`DeviceIdentity`] for `device_key`, or `None` if the
    /// device has never been seen online (or was configured before identities
    /// were recorded).
    #[must_use]
    pub fn device_identity(&self, device_key: &str) -> Option<&DeviceIdentity> {
        self.devices
            .get(device_key)
            .and_then(|d| d.identity.as_ref())
    }

    /// Record (or refresh) the identity captured for `device_key` while it was
    /// online, creating the device entry if needed.
    pub fn set_device_identity(&mut self, device_key: &str, identity: DeviceIdentity) {
        self.devices
            .entry(device_key.to_string())
            .or_default()
            .identity = Some(identity.without_unit_identifiers());
    }

    /// Drop everything recorded for `device_key` - identity, custom name, and
    /// per-device settings. Returns whether an entry existed.
    pub fn remove_device(&mut self, device_key: &str) -> bool {
        self.devices.remove(device_key).is_some()
    }

    /// The user-assigned name for `device_key`, if one is configured.
    #[must_use]
    pub fn device_custom_name(&self, device_key: &str) -> Option<&str> {
        self.devices
            .get(device_key)
            .and_then(|device| device.custom_name.as_deref())
    }

    /// Set the user-assigned name for `device_key`, or clear it to use the
    /// hardware model name again.
    pub fn set_device_custom_name(&mut self, device_key: &str, custom_name: Option<String>) {
        self.devices
            .entry(device_key.to_string())
            .or_default()
            .custom_name = custom_name;
    }

    /// Iterate every device we've recorded an identity for, as
    /// `(config_key, identity)`. Used to seed offline placeholder cards so a
    /// known device stays visible (with its panels) before any live probe.
    pub fn known_identities(&self) -> impl Iterator<Item = (&str, &DeviceIdentity)> {
        self.devices
            .iter()
            .filter_map(|(k, d)| d.identity.as_ref().map(|i| (k.as_str(), i)))
    }

    /// The lighting config for `device_key`, or `None` if unset.
    #[must_use]
    pub fn lighting(&self, device_key: &str) -> Option<Lighting> {
        self.devices
            .get(device_key)
            .and_then(|d| d.lighting.clone())
    }

    /// Replace the lighting config for `device_key`.
    pub fn set_lighting(&mut self, device_key: &str, lighting: Lighting) {
        self.devices
            .entry(device_key.to_string())
            .or_default()
            .lighting = Some(lighting);
    }

    /// The saved UVC image controls for `device_key`, or `None` if never set.
    #[must_use]
    pub fn camera_controls(&self, device_key: &str) -> Option<CameraControls> {
        self.devices
            .get(device_key)
            .and_then(|d| d.camera_controls.clone())
    }

    /// Replace the saved UVC image controls for `device_key`.
    pub fn set_camera_controls(&mut self, device_key: &str, controls: CameraControls) {
        self.devices
            .entry(device_key.to_string())
            .or_default()
            .camera_controls = Some(controls);
    }

    /// The saved custom camera profiles for `device_key` (name → snapshot).
    #[must_use]
    pub fn camera_profiles(&self, device_key: &str) -> BTreeMap<String, CameraControls> {
        self.devices
            .get(device_key)
            .map_or_else(Default::default, |d| d.camera_profiles.clone())
    }

    /// Save (or overwrite) a custom camera profile for `device_key`.
    pub fn save_camera_profile(&mut self, device_key: &str, name: &str, snap: CameraControls) {
        self.devices
            .entry(device_key.to_string())
            .or_default()
            .camera_profiles
            .insert(name.to_string(), snap);
    }

    /// Delete a custom camera profile, clearing the active selection if it
    /// named it. Unknown names are a no-op.
    pub fn delete_camera_profile(&mut self, device_key: &str, name: &str) {
        if let Some(device) = self.devices.get_mut(device_key) {
            device.camera_profiles.remove(name);
            if device.camera_profile.as_deref() == Some(name) {
                device.camera_profile = None;
            }
        }
    }

    /// The last-applied camera profile name for `device_key`, if any.
    #[must_use]
    pub fn camera_active_profile(&self, device_key: &str) -> Option<String> {
        self.devices
            .get(device_key)
            .and_then(|d| d.camera_profile.clone())
    }

    /// Record which camera profile `device_key` last applied.
    pub fn set_camera_active_profile(&mut self, device_key: &str, name: Option<String>) {
        self.devices
            .entry(device_key.to_string())
            .or_default()
            .camera_profile = name;
    }

    /// The frame size and rate saved for `device_key`'s live preview, or
    /// `None` when the user never picked one.
    #[must_use]
    pub fn camera_stream_mode(&self, device_key: &str) -> Option<CameraStreamMode> {
        self.devices
            .get(device_key)
            .and_then(|d| d.camera_stream_mode)
    }

    /// Record the frame size and rate `device_key`'s live preview opens at.
    pub fn set_camera_stream_mode(&mut self, device_key: &str, mode: CameraStreamMode) {
        self.devices
            .entry(device_key.to_string())
            .or_default()
            .camera_stream_mode = Some(mode);
    }

    /// The standalone-light config for `device_key`, or `None` if unset.
    #[must_use]
    pub fn light(&self, device_key: &str) -> Option<LightSettings> {
        self.devices.get(device_key).and_then(|d| d.light)
    }

    /// Replace the standalone-light config for `device_key`.
    pub fn set_light(&mut self, device_key: &str, light: LightSettings) {
        self.devices
            .entry(device_key.to_string())
            .or_default()
            .light = Some(light);
    }

    /// The committed sensor DPI for `device_key`, or `None` if never set.
    #[must_use]
    pub fn dpi(&self, device_key: &str) -> Option<Dpi> {
        self.devices.get(device_key).and_then(|d| d.dpi)
    }

    /// Record the committed sensor DPI for `device_key`, so the agent can
    /// re-apply it when the device reconnects (#189).
    pub fn set_dpi(&mut self, device_key: &str, dpi: Dpi) {
        self.devices.entry(device_key.to_string()).or_default().dpi = Some(dpi);
    }

    /// Known keys managed for `device_key`, or `None` when OpenLogi should not
    /// change the keyboard's current `DisableKeys` state.
    #[must_use]
    pub fn disabled_keys(&self, device_key: &str) -> Option<&BTreeSet<DisableKey>> {
        self.devices
            .get(device_key)
            .and_then(|device| device.disabled_keys.as_ref())
    }

    /// Persist the complete desired known-key set for `device_key`.
    pub fn set_disabled_keys(&mut self, device_key: &str, disabled_keys: BTreeSet<DisableKey>) {
        self.devices
            .entry(device_key.to_string())
            .or_default()
            .disabled_keys = Some(disabled_keys);
    }

    /// The physical device keys that should follow `keyboard_key` when its
    /// Easy-Switch channel changes.
    #[must_use]
    pub fn host_switch_targets(&self, keyboard_key: &str) -> &[String] {
        self.devices
            .get(keyboard_key)
            .map_or(&[], |device| device.host_switch_targets.as_slice())
    }

    /// Add one physical device to `keyboard_key`'s linked Easy-Switch group.
    /// Linking a device again is a no-op and keeps the target order already
    /// stored in the configuration.
    pub fn link_host_switch_target(&mut self, keyboard_key: &str, target_key: &str) {
        let targets = &mut self
            .devices
            .entry(keyboard_key.to_string())
            .or_default()
            .host_switch_targets;
        if !targets.iter().any(|target| target == target_key) {
            targets.push(target_key.to_string());
        }
    }

    /// Remove one physical device from `keyboard_key`'s linked Easy-Switch
    /// group. Unlinking a device that is not linked is a no-op.
    pub fn unlink_host_switch_target(&mut self, keyboard_key: &str, target_key: &str) {
        if let Some(device) = self.devices.get_mut(keyboard_key) {
            device
                .host_switch_targets
                .retain(|target| target != target_key);
        }
    }

    /// Return `device_key` to unmanaged Disable Keys state.
    pub fn clear_disabled_keys(&mut self, device_key: &str) {
        if let Some(device) = self.devices.get_mut(device_key) {
            device.disabled_keys = None;
        }
    }

    /// The SmartShift wheel config for `device_key`, or `None` if never set.
    #[must_use]
    pub fn smartshift(&self, device_key: &str) -> Option<SmartShift> {
        self.devices.get(device_key).and_then(|d| d.smartshift)
    }

    /// The persisted keyboard Fn-lock state for `device_key`, or `None` when
    /// the user never set one (the keyboard keeps its own state).
    #[must_use]
    pub fn fn_lock(&self, device_key: &str) -> Option<bool> {
        self.devices.get(device_key).and_then(|d| d.fn_lock)
    }

    /// Record the keyboard Fn-lock state for `device_key`; the agent writes
    /// it on reload and re-applies it when the keyboard reconnects.
    pub fn set_fn_lock(&mut self, device_key: &str, fn_lock: bool) {
        self.devices
            .entry(device_key.to_string())
            .or_default()
            .fn_lock = Some(fn_lock);
    }

    /// Whether the agent keeps `device_key`'s key layout on the host OS. On
    /// unless the user turned it off, as in Logi Options+.
    #[must_use]
    pub fn keep_os_layout(&self, device_key: &str) -> bool {
        self.devices
            .get(device_key)
            .and_then(|d| d.keep_os_layout)
            .unwrap_or(true)
    }
    /// Record whether the agent keeps `device_key`'s key layout on the host
    /// OS.
    pub fn set_keep_os_layout(&mut self, device_key: &str, keep: bool) {
        self.devices
            .entry(device_key.to_string())
            .or_default()
            .keep_os_layout = Some(keep);
    }

    /// The stored onboard memory of `device_key`.
    #[must_use]
    pub fn onboard_memory(&self, device_key: &str) -> Option<OnboardMemory> {
        self.devices.get(device_key).and_then(|d| d.onboard_memory)
    }

    /// Store the onboard memory of `device_key`.
    pub fn set_onboard_memory(&mut self, device_key: &str, memory: Option<OnboardMemory>) {
        self.devices
            .entry(device_key.to_string())
            .or_default()
            .onboard_memory = memory;
    }

    /// The persisted report rate for `device_key`, or `None` when the user
    /// never chose one (the device keeps its own rate).
    #[must_use]
    pub fn report_rate(&self, device_key: &str) -> Option<ReportRate> {
        self.devices.get(device_key).and_then(|d| d.report_rate)
    }
    /// Record the report rate for `device_key`; the agent re-applies it when
    /// the device reconnects on a connection that lists it.
    pub fn set_report_rate(&mut self, device_key: &str, rate: ReportRate) {
        self.devices
            .entry(device_key.to_string())
            .or_default()
            .report_rate = Some(rate);
    }

    /// The persisted pointer speed for `device_key`, or `None` when the user
    /// never chose one (the mouse keeps its own speed).
    #[must_use]
    pub fn pointer_speed(&self, device_key: &str) -> Option<PointerSpeed> {
        self.devices.get(device_key).and_then(|d| d.pointer_speed)
    }

    /// Record the pointer speed for `device_key`; the agent re-applies it
    /// when the mouse reconnects.
    pub fn set_pointer_speed(&mut self, device_key: &str, speed: PointerSpeed) {
        self.devices
            .entry(device_key.to_string())
            .or_default()
            .pointer_speed = Some(speed);
    }

    /// Two saved `0x2205` pointer-speed preset slots for `device_key`, if configured.
    #[must_use]
    pub fn pointer_speed_presets(&self, device_key: &str) -> Option<[PointerSpeed; 2]> {
        self.devices
            .get(device_key)
            .and_then(|d| d.pointer_speed_presets)
    }

    /// Set or clear the two `0x2205` pointer-speed preset slots for `device_key`.
    pub fn set_pointer_speed_presets(
        &mut self,
        device_key: &str,
        presets: Option<[PointerSpeed; 2]>,
    ) {
        self.devices
            .entry(device_key.to_string())
            .or_default()
            .pointer_speed_presets = presets;
    }

    /// The persisted press force for `device_key`'s force-sensing button, or
    /// `None` when the user never chose one (the device keeps its own force).
    #[must_use]
    pub fn force_sensing(&self, device_key: &str) -> Option<u16> {
        self.devices.get(device_key).and_then(|d| d.force_sensing)
    }

    /// Record the press force for `device_key`'s force-sensing button; the
    /// agent re-applies it, clamped into the device's range, when the device
    /// reconnects.
    pub fn set_force_sensing(&mut self, device_key: &str, force: u16) {
        self.devices
            .entry(device_key.to_string())
            .or_default()
            .force_sensing = Some(force);
    }

    /// Who runs `device_key`'s G1-G5.
    #[must_use]
    pub fn g_key_owner(&self, device_key: &str) -> GKeyOwner {
        self.devices
            .get(device_key)
            .map_or_else(Default::default, |device| device.g_key_owner)
    }

    /// Record who runs `device_key`'s G1-G5.
    pub fn set_g_key_owner(&mut self, device_key: &str, owner: GKeyOwner) {
        self.devices
            .entry(device_key.to_string())
            .or_default()
            .g_key_owner = owner;
    }

    /// What `device_key`'s M1-M3 and MR do while OpenLogi owns its gaming
    /// cluster.
    #[must_use]
    pub fn gaming_key_mode(&self, device_key: &str) -> GamingKeyMode {
        self.devices
            .get(device_key)
            .map_or_else(Default::default, |device| device.gaming_key_mode)
    }

    /// The name the user gave `device_key`'s G-key `profile`, if any.
    #[must_use]
    pub fn g_key_profile_name(&self, device_key: &str, profile: GKeyProfile) -> Option<&str> {
        self.devices
            .get(device_key)?
            .g_key_profile_names
            .get(&profile)
            .map(String::as_str)
    }

    /// Name `device_key`'s G-key `profile`, trimmed; a blank name removes it.
    pub fn set_g_key_profile_name(&mut self, device_key: &str, profile: GKeyProfile, name: &str) {
        let names = &mut self
            .devices
            .entry(device_key.to_string())
            .or_default()
            .g_key_profile_names;
        match name.trim() {
            "" => names.remove(&profile),
            name => names.insert(profile, name.to_owned()),
        };
    }

    /// Record what `device_key`'s M1-M3 and MR do. The bindings of the other
    /// mode stay stored.
    pub fn set_gaming_key_mode(&mut self, device_key: &str, mode: GamingKeyMode) {
        self.devices
            .entry(device_key.to_string())
            .or_default()
            .gaming_key_mode = mode;
    }

    /// The G-Shift layer of `device_key`, if not empty.
    #[must_use]
    pub fn gshift_overrides(&self, device_key: &str) -> Option<&BTreeMap<ButtonId, Action>> {
        self.devices
            .get(device_key)
            .map(|d| &d.gshift_bindings)
            .filter(|bindings| !bindings.is_empty())
    }

    /// Set or clear a G-Shift binding.
    pub fn set_gshift_binding(
        &mut self,
        device_key: &str,
        button: ButtonId,
        action: Option<Action>,
    ) {
        let bindings = &mut self
            .devices
            .entry(device_key.to_string())
            .or_default()
            .gshift_bindings;
        match action {
            Some(action) => bindings.insert(button, action),
            None => bindings.remove(&button),
        };
    }

    /// Whether `device_key` swaps primary left and right mouse clicks.
    #[must_use]
    pub fn swap_left_right(&self, device_key: &str) -> bool {
        self.devices
            .get(device_key)
            .is_some_and(|d| d.swap_left_right)
    }

    /// Enable or disable primary left/right click swapping for `device_key`.
    pub fn set_swap_left_right(&mut self, device_key: &str, swap: bool) {
        self.devices
            .entry(device_key.to_string())
            .or_default()
            .swap_left_right = swap;
    }

    /// Whether holding `device_key`'s keyboard `Fn` key activates the
    /// cross-device `MX-Shift` / `DuoLink` layer.
    #[must_use]
    pub fn fn_triggers_mx_shift(&self, device_key: &str) -> bool {
        self.devices
            .get(device_key)
            .is_some_and(|d| d.fn_triggers_mx_shift)
    }

    /// Enable or disable keyboard `Fn` triggering `MX-Shift` / `DuoLink` for `device_key`.
    pub fn set_fn_triggers_mx_shift(&mut self, device_key: &str, enabled: bool) {
        self.devices
            .entry(device_key.to_string())
            .or_default()
            .fn_triggers_mx_shift = enabled;
    }

    /// The `G-Shift` / `MX-Shift` 4-way and 5-way gesture direction maps configured
    /// for `device_key` (empty when none are stored).
    #[must_use]
    pub fn gshift_gesture_bindings(
        &self,
        device_key: &str,
    ) -> &BTreeMap<ButtonId, BTreeMap<GestureDirection, Action>> {
        static EMPTY: BTreeMap<ButtonId, BTreeMap<GestureDirection, Action>> = BTreeMap::new();
        self.devices
            .get(device_key)
            .map_or(&EMPTY, |d| &d.gshift_gesture_bindings)
    }

    /// Set the G-Shift / MX-Shift gesture direction map for `button` on
    /// `device_key`. Passing an empty `directions` map removes `button` from
    /// `gshift_gesture_bindings`.
    pub fn set_gshift_gesture_binding(
        &mut self,
        device_key: &str,
        button: ButtonId,
        directions: BTreeMap<GestureDirection, Action>,
    ) {
        if directions.is_empty() {
            self.clear_gshift_gesture_binding(device_key, button);
        } else {
            self.devices
                .entry(device_key.to_string())
                .or_default()
                .gshift_gesture_bindings
                .insert(button, directions);
        }
    }

    /// Clear any G-Shift / MX-Shift gesture direction map stored for `button`
    /// on `device_key`.
    pub fn clear_gshift_gesture_binding(&mut self, device_key: &str, button: ButtonId) {
        if let Some(device) = self.devices.get_mut(device_key) {
            device.gshift_gesture_bindings.remove(&button);
        }
    }

    /// Set or clear a single `direction` inside `button`'s G-Shift / MX-Shift
    /// gesture direction map on `device_key`.
    pub fn set_gshift_gesture_direction(
        &mut self,
        device_key: &str,
        button: ButtonId,
        direction: GestureDirection,
        action: Option<Action>,
    ) {
        match action {
            Some(act) => {
                self.devices
                    .entry(device_key.to_string())
                    .or_default()
                    .gshift_gesture_bindings
                    .entry(button)
                    .or_default()
                    .insert(direction, act);
            }
            None => {
                if let Some(device) = self.devices.get_mut(device_key) {
                    let remove_button = if let Some(map) =
                        device.gshift_gesture_bindings.get_mut(&button)
                    {
                        map.remove(&direction);
                        map.is_empty()
                    } else {
                        false
                    };
                    if remove_button {
                        device.gshift_gesture_bindings.remove(&button);
                    }
                }
            }
        }
    }

    /// Free-hand 4-direction `DuoLink` `Fn` motion gestures configured for `device_key`.
    #[must_use]
    pub fn fn_freehand_gestures(&self, device_key: &str) -> &BTreeMap<GestureDirection, Action> {
        static EMPTY: BTreeMap<GestureDirection, Action> = BTreeMap::new();
        self.devices
            .get(device_key)
            .map_or(&EMPTY, |d| &d.fn_freehand_gestures)
    }

    /// Replace the free-hand 4-direction `DuoLink` `Fn` motion gesture map on `device_key`.
    pub fn set_fn_freehand_gestures(
        &mut self,
        device_key: &str,
        gestures: BTreeMap<GestureDirection, Action>,
    ) {
        self.devices
            .entry(device_key.to_string())
            .or_default()
            .fn_freehand_gestures = gestures;
    }

    /// Set or clear a single `direction` inside `device_key`'s free-hand `DuoLink`
    /// `Fn` motion gesture map.
    pub fn set_fn_freehand_gesture_direction(
        &mut self,
        device_key: &str,
        direction: GestureDirection,
        action: Option<Action>,
    ) {
        let map = &mut self
            .devices
            .entry(device_key.to_string())
            .or_default()
            .fn_freehand_gestures;
        match action {
            Some(act) => {
                map.insert(direction, act);
            }
            None => {
                map.remove(&direction);
            }
        }
    }

    /// Whether `device_key` uses G-Shift / MX-Shift.
    #[must_use]
    pub fn uses_gshift(&self, device_key: &str) -> bool {
        self.devices.get(device_key).is_some_and(|device| {
            device.fn_triggers_mx_shift
                || !device.gshift_bindings.is_empty()
                || !device.gshift_gesture_bindings.is_empty()
                || !device.fn_freehand_gestures.is_empty()
                || !device.per_app_fn_freehand_gestures.is_empty()
                || device.bindings.values().any(Binding::is_gshift)
                || device
                    .per_app_bindings
                    .values()
                    .flat_map(BTreeMap::values)
                    .any(Binding::is_gshift)
        })
    }

    /// The stored choice, else host mode when a setting needs it.
    #[must_use]
    pub fn effective_onboard_memory(
        &self,
        device_key: &str,
        layout: Option<&GamingLayout>,
    ) -> Option<OnboardMemory> {
        let device = self.devices.get(device_key)?;
        if device.onboard_memory.is_some() {
            return device.onboard_memory;
        }
        let layout = layout?;
        let customized = |button: &ButtonId, binding: &Binding| {
            layout.needs_host_mode(*button)
                && (!matches!(binding, Binding::Single(_))
                    || binding.click_action() != default_binding_on(Some(layout), *button))
        };
        let needs_host = device.report_rate.is_some()
            || self.uses_gshift(device_key)
            || device
                .bindings
                .iter()
                .any(|(b, binding)| customized(b, binding))
            || device
                .per_app_bindings
                .values()
                .flatten()
                .any(|(b, binding)| customized(b, binding));
        needs_host.then_some(OnboardMemory::Off)
    }

    /// Record the SmartShift wheel config for `device_key`, so the agent can
    /// re-apply it when the device reconnects (#189).
    pub fn set_smartshift(&mut self, device_key: &str, smartshift: SmartShift) {
        self.devices
            .entry(device_key.to_string())
            .or_default()
            .smartshift = Some(smartshift);
    }

    /// Whether `device_key`'s scroll wheel is inverted (issue #126). `false`
    /// (the native direction) for an unconfigured or absent device.
    #[must_use]
    pub fn invert_scroll(&self, device_key: &str) -> bool {
        self.devices
            .get(device_key)
            .is_some_and(|d| d.invert_scroll)
    }

    /// Set whether `device_key`'s scroll wheel is inverted. The agent reads this
    /// on the next `ReloadConfig` and applies it in the OS hook.
    pub fn set_invert_scroll(&mut self, device_key: &str, invert: bool) {
        self.devices
            .entry(device_key.to_string())
            .or_default()
            .invert_scroll = invert;
    }

    /// Whether `device_key`'s horizontal thumbwheel direction is inverted.
    #[must_use]
    pub fn invert_thumbwheel(&self, device_key: &str) -> bool {
        self.devices
            .get(device_key)
            .is_some_and(|d| d.invert_thumbwheel)
    }

    /// Set whether `device_key`'s horizontal thumbwheel direction is inverted.
    pub fn set_invert_thumbwheel(&mut self, device_key: &str, invert: bool) {
        self.devices
            .entry(device_key.to_string())
            .or_default()
            .invert_thumbwheel = invert;
    }

    /// The configured wheel resolution for `device_key`, or `None` when
    /// OpenLogi should leave the device's current resolution unchanged.
    #[must_use]
    pub fn scroll_resolution(&self, device_key: &str) -> Option<ScrollResolution> {
        self.devices
            .get(device_key)
            .and_then(|device| device.scroll_resolution)
    }

    /// Set the wheel resolution OpenLogi should restore for `device_key`.
    /// Passing `None` returns the device to its unmanaged default state.
    pub fn set_scroll_resolution(
        &mut self,
        device_key: &str,
        resolution: Option<ScrollResolution>,
    ) {
        self.devices
            .entry(device_key.to_string())
            .or_default()
            .scroll_resolution = resolution;
    }

    /// Whether OpenLogi manages `device_key` at all (capture + volatile
    /// re-apply). Unconfigured devices are managed.
    #[must_use]
    pub fn device_enabled(&self, device_key: &str) -> bool {
        self.devices.get(device_key).is_none_or(|d| d.enabled)
    }

    /// Enable or disable OpenLogi's management of `device_key`.
    pub fn set_device_enabled(&mut self, device_key: &str, enabled: bool) {
        self.devices
            .entry(device_key.to_string())
            .or_default()
            .enabled = enabled;
    }

    /// The last of `device_key`'s keypad binding pages - its page count.
    /// One page for any device that never had more.
    #[must_use]
    pub fn keypad_pages(&self, device_key: &str) -> KeypadPage {
        self.devices
            .get(device_key)
            .map_or(KeypadPage::FIRST, |device| device.keypad_pages)
    }

    /// Give `device_key` pages `1..=last`. Shrinking drops every grid binding
    /// on a removed page - device-wide and in each per-app overlay - so a
    /// page re-added later starts empty instead of resurrecting old keys.
    pub fn set_keypad_pages(&mut self, device_key: &str, last: KeypadPage) {
        let device = self.devices.entry(device_key.to_string()).or_default();
        device.keypad_pages = last;
        let kept = |button: &ButtonId| button.grid_slot().is_none_or(|slot| slot.page <= last);
        device.bindings.retain(|button, _| kept(button));
        device.disabled_gestures.retain(|button, _| kept(button));
        device.gshift_bindings.retain(|button, _| kept(button));
        device
            .gshift_gesture_bindings
            .retain(|button, _| kept(button));
        for overlay in device.per_app_bindings.values_mut() {
            overlay.retain(|button, _| kept(button));
        }
    }

    /// Whether any grid key on `page` of `device_key` is bound - device-wide
    /// or in any per-app overlay - i.e. whether shrinking past `page`
    /// ([`Self::set_keypad_pages`]) would drop a binding.
    #[must_use]
    pub fn keypad_page_binds(&self, device_key: &str, page: KeypadPage) -> bool {
        let Some(device) = self.devices.get(device_key) else {
            return false;
        };
        let on_page = |button: &ButtonId| button.grid_slot().is_some_and(|slot| slot.page == page);
        device
            .bindings
            .iter()
            .any(|(button, binding)| on_page(button) && *binding != Binding::Single(Action::None))
            || device
                .per_app_bindings
                .values()
                .flatten()
                .any(|(button, binding)| {
                    on_page(button) && *binding != Binding::Single(Action::None)
                })
    }

    /// The effective thumb-wheel sensitivity for `device_key`: the device's
    /// override when set, else the app-wide default.
    #[must_use]
    pub fn thumbwheel_sensitivity(&self, device_key: &str) -> ThumbwheelSensitivity {
        self.devices
            .get(device_key)
            .and_then(|d| d.thumbwheel_sensitivity)
            .unwrap_or(self.app_settings.thumbwheel_sensitivity)
    }

    /// Set (or clear, with `None`) `device_key`'s thumb-wheel sensitivity
    /// override.
    pub fn set_device_thumbwheel_sensitivity(
        &mut self,
        device_key: &str,
        sensitivity: Option<ThumbwheelSensitivity>,
    ) {
        self.devices
            .entry(device_key.to_string())
            .or_default()
            .thumbwheel_sensitivity = sensitivity;
    }

    /// The effective momentum-scrolling settings for `device_key`: the
    /// device's override when set, else the app-wide default.
    #[must_use]
    pub fn momentum_scrolling(&self, device_key: &str) -> MomentumScrolling {
        self.devices
            .get(device_key)
            .and_then(|d| d.momentum_scrolling)
            .unwrap_or(self.app_settings.momentum_scrolling)
    }

    /// Set (or clear, with `None`) `device_key`'s momentum-scrolling
    /// override.
    pub fn set_device_momentum_scrolling(
        &mut self,
        device_key: &str,
        momentum: Option<MomentumScrolling>,
    ) {
        self.devices
            .entry(device_key.to_string())
            .or_default()
            .momentum_scrolling = momentum;
    }

    /// Whether `device_key`'s main wheel is diverted under an active smooth
    /// wheel policy (`Selective`). Unconfigured devices keep a native wheel
    /// (`false`).
    #[must_use]
    pub fn smooth_wheel(&self, device_key: &str) -> bool {
        self.smooth_wheel_policy(device_key).mode != SmoothWheelMode::Off
    }

    /// Turn `device_key`'s diverted smooth wheel on or off via the legacy
    /// boolean toggle, clearing an active [`SmoothWheelPolicy`] when turned off.
    pub fn set_smooth_wheel(&mut self, device_key: &str, enabled: bool) {
        let device = self.devices.entry(device_key.to_string()).or_default();
        device.smooth_wheel = enabled;
        if !enabled {
            device.smooth_wheel_policy = None;
        } else if let Some(policy) = &mut device.smooth_wheel_policy
            && policy.mode == SmoothWheelMode::Off
        {
            if policy.enabled_apps.is_empty() && policy.disabled_apps.is_empty() {
                policy.enabled_apps = SmoothWheelPolicy::selective_with_defaults().enabled_apps;
            }
            policy.mode = SmoothWheelMode::Selective;
        }
    }

    /// Effective per-application smooth-wheel policy stored on `device_key`.
    #[must_use]
    pub fn smooth_wheel_policy(&self, device_key: &str) -> SmoothWheelPolicy {
        self.devices.get(device_key).map_or_else(
            SmoothWheelPolicy::default,
            DeviceConfig::effective_smooth_wheel_policy,
        )
    }

    /// Effective smooth-scrolling policy governing `device_key`'s diverted main
    /// wheel at runtime.
    ///
    /// When `device_key` has `smooth_wheel` enabled, the single app-wide
    /// whitelist (`app_settings.smooth_scroll_policy`) decides which
    /// applications receive smooth scrolling so all mice share one consistent
    /// rule set. Falls back to a legacy per-device `smooth_wheel_policy` only
    /// when no app-wide policy has been configured yet.
    #[must_use]
    pub fn effective_device_smooth_policy(&self, device_key: &str) -> SmoothWheelPolicy {
        if !self.smooth_wheel(device_key) {
            return SmoothWheelPolicy::default();
        }
        let has_legacy_device_policy = self
            .devices
            .get(device_key)
            .is_some_and(|device| device.smooth_wheel_policy.is_some());
        if self.app_settings.smooth_scroll_policy.is_some()
            || self.app_settings.smooth_scroll
            || !has_legacy_device_policy
        {
            self.app_settings.effective_smooth_scroll_policy()
        } else {
            self.smooth_wheel_policy(device_key)
        }
    }

    /// Toggle app-wide smooth scrolling between `Selective` and `Off`,
    /// collapsing any legacy per-device policy tables while keeping device
    /// `smooth_wheel` opt-in flags intact for zero-latency switching.
    pub fn toggle_smooth_scroll(&mut self) -> SmoothWheelMode {
        for device in self.devices.values_mut() {
            if let Some(legacy) = device.smooth_wheel_policy.take() {
                device.smooth_wheel = legacy.mode != SmoothWheelMode::Off;
            }
        }
        self.app_settings.toggle_smooth_scroll_mode()
    }

    /// Set or clear `device_key`'s per-application smooth-wheel policy,
    /// normalizing application patterns and clearing any legacy `smooth_wheel`
    /// boolean flag.
    pub fn set_smooth_wheel_policy(&mut self, device_key: &str, policy: Option<SmoothWheelPolicy>) {
        let device = self.devices.entry(device_key.to_string()).or_default();
        device.smooth_wheel = false;
        device.smooth_wheel_policy = policy.map(|p| p.normalized());
    }
}

#[cfg(test)]
mod tests {
    use super::Config;

    #[test]
    fn host_switch_target_edits_are_idempotent_and_ordered() {
        let mut config = Config::ephemeral();

        config.link_host_switch_target("keyboard", "mouse-b");
        config.link_host_switch_target("keyboard", "mouse-a");
        config.link_host_switch_target("keyboard", "mouse-b");
        assert_eq!(
            config.host_switch_targets("keyboard"),
            ["mouse-b", "mouse-a"]
        );

        config.unlink_host_switch_target("keyboard", "mouse-b");
        config.unlink_host_switch_target("keyboard", "missing");
        assert_eq!(config.host_switch_targets("keyboard"), ["mouse-a"]);
    }

    #[test]
    fn toggle_smooth_scroll_preserves_rules_and_turns_off_hires_devices() {
        use crate::binding::KeyCombo;
        use crate::config::{AppSettings, SmoothWheelMode, SmoothWheelPolicy};

        let mut config = Config::ephemeral();
        config.set_smooth_wheel("mouse-a", true);
        config
            .app_settings
            .store_smooth_scroll_policy(SmoothWheelPolicy {
                mode: SmoothWheelMode::Selective,
                include_builtin_browsers: false,
                enabled_apps: vec!["vivaldi.exe".to_string()],
                disabled_apps: vec!["game.exe".to_string()],
            });

        assert_eq!(
            config.effective_device_smooth_policy("mouse-a").mode,
            SmoothWheelMode::Selective
        );

        assert_eq!(config.toggle_smooth_scroll(), SmoothWheelMode::Off);
        assert!(config.smooth_wheel("mouse-a"));
        assert_eq!(
            config.effective_device_smooth_policy("mouse-a").mode,
            SmoothWheelMode::Off
        );
        let stored = config.app_settings.effective_smooth_scroll_policy();
        assert!(!stored.include_builtin_browsers);
        assert_eq!(stored.enabled_apps, vec!["vivaldi.exe"]);
        assert_eq!(stored.disabled_apps, vec!["game.exe"]);

        assert_eq!(config.toggle_smooth_scroll(), SmoothWheelMode::Selective);
        assert_eq!(
            config.effective_device_smooth_policy("mouse-a").mode,
            SmoothWheelMode::Selective
        );

        // Even with empty lists (so default Off policy serializes as None),
        // turning app-wide smooth scrolling off must turn off the device too.
        config
            .app_settings
            .store_smooth_scroll_policy(SmoothWheelPolicy {
                mode: SmoothWheelMode::Off,
                include_builtin_browsers: true,
                enabled_apps: Vec::new(),
                disabled_apps: Vec::new(),
            });
        assert!(config.app_settings.smooth_scroll_policy.is_none());
        assert_eq!(
            config.effective_device_smooth_policy("mouse-a").mode,
            SmoothWheelMode::Off
        );

        let hotkey: KeyCombo = "Ctrl+Alt+S".parse().expect("valid hotkey");
        let settings = AppSettings {
            smooth_scroll_hotkey: Some(hotkey.clone()),
            ..AppSettings::default()
        };
        let toml_text = toml::to_string(&settings).expect("serialize");
        assert!(toml_text.contains("smooth_scroll_hotkey = \"Ctrl+Alt+S\""));
        let parsed: AppSettings = toml::from_str(&toml_text).expect("deserialize");
        assert_eq!(parsed.smooth_scroll_hotkey, Some(hotkey));
    }
}
