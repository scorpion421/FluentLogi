//! Per-device scroll inversion, wheel resolution, and selective smooth-wheel policies.

use tracing::debug;

use openlogi_core::app::{ForegroundApp, normalize_app_pattern};
use openlogi_core::config::{
    AppSettings, Config, MomentumScrolling, SmoothWheelMode, SmoothWheelPolicy,
};

use crate::state::devices::DeviceRecord;

use super::events::StateEvents;
use super::{AppState, StateEvent};

/// Inline `InfoBar` confirmation prompt shown instead of a blocking modal dialog
/// when toggling smooth wheel and momentum glide together.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SmoothWheelMomentumPrompt {
    /// Ask before turning on both Glide on free spin and Smooth wheel.
    TurnBothOn,
    /// Ask before turning off both Smooth wheel and Glide on free spin.
    TurnBothOff,
}

impl AppState {
    /// Per-application vertical scroll inversion override for the open app profile.
    #[must_use]
    pub fn editing_app_invert_scroll_override(&self) -> Option<bool> {
        let key = self
            .current_record()
            .and_then(DeviceRecord::persistent_config_key)?;
        let app = self.editing_app()?;
        self.config.per_app_invert_scroll_override(key, app)
    }

    /// Clear the active per-application vertical scroll inversion override.
    pub fn clear_app_invert_scroll(&mut self) -> StateEvents {
        let events = self
            .for_current_device(StateEvent::DeviceConfigChanged)
            .and(self.for_current_device(StateEvent::BindingsChanged));
        let Some(key) = self
            .current_record()
            .and_then(DeviceRecord::persistent_config_key)
            .map(str::to_string)
        else {
            return events;
        };
        let Some(app) = self.editing_app().map(str::to_string) else {
            return events;
        };
        self.config
            .edit(|config| config.set_per_app_invert_scroll(&key, &app, None));
        self.persist_and_reload("per-app invert scroll");
        events
    }

    /// Whether the active device's scroll wheel is inverted (issue #126) in the
    /// active editing scope (`Default` or open per-application profile).
    /// `false` when no device is selected or the device hasn't opted in.
    #[must_use]
    pub fn current_invert_scroll(&self) -> bool {
        if let Some(app_override) = self.editing_app_invert_scroll_override() {
            return app_override;
        }
        self.current_record().is_some_and(|record| {
            record
                .persistent_config_key()
                .and_then(|key| self.config.devices.get(key))
                .is_some_and(|device| device.effective_invert_scroll(&record.route_key))
        })
    }
    /// Whether the active device reports native HID++ wheel inversion support.
    #[must_use]
    pub fn current_scroll_inversion_supported(&self) -> bool {
        self.current_record()
            .and_then(|record| record.capabilities)
            .is_some_and(|capabilities| capabilities.scroll_inversion)
    }
    /// Whether the toggle should be offered at all - natively, or through the
    /// capture layer for a device whose firmware has no invert bit (#694,
    /// #776). Requires a device with resolved capabilities either way, so an
    /// unprobed device still reads as unavailable rather than silently
    /// offering a control that would do nothing.
    #[must_use]
    pub fn current_scroll_inversion_available(&self) -> bool {
        self.current_scroll_inversion_supported()
            || ((openlogi_hook::SOFTWARE_SCROLL_INVERSION || cfg!(target_os = "windows"))
                && self
                    .current_record()
                    .is_some_and(|record| record.capabilities.is_some() && !record.hidpp10))
    }
    /// Whether inverting the active device's wheel goes through the capture
    /// layer rather than the firmware - the case the GUI labels as a software
    /// fallback.
    #[must_use]
    pub fn current_scroll_inversion_is_software(&self) -> bool {
        self.current_scroll_inversion_available() && !self.current_scroll_inversion_supported()
    }
    /// Set the active device's scroll-wheel inversion, persist it, and reload
    /// the agent so it applies it - as a native HID++ write where the firmware
    /// supports it, otherwise through the capture layer. No-op when no device
    /// is selected or neither route is available.
    pub fn commit_invert_scroll(&mut self, invert: bool) -> StateEvents {
        let events = self.for_current_device(StateEvent::DeviceConfigChanged);
        if !self.current_scroll_inversion_available() {
            debug!("active device cannot invert its scroll wheel");
            return events;
        }
        let Some(key) = self
            .current_record()
            .and_then(DeviceRecord::persistent_config_key)
            .map(str::to_string)
        else {
            debug!("no persistent device key - invert-scroll change ignored");
            return events;
        };
        if let Some(app) = self.editing_app().map(str::to_string) {
            self.config
                .edit(|config| config.set_per_app_invert_scroll(&key, &app, Some(invert)));
            self.persist_and_reload("per-app invert scroll");
            return events.and(self.for_current_device(StateEvent::BindingsChanged));
        }
        self.config
            .edit(|config| config.set_invert_scroll(&key, invert));
        self.persist_and_reload("invert scroll");
        events
    }

    /// Per-application horizontal thumbwheel direction inversion override for
    /// the open app profile.
    #[must_use]
    pub fn editing_app_invert_thumbwheel_override(&self) -> Option<bool> {
        let key = self
            .current_record()
            .and_then(DeviceRecord::persistent_config_key)?;
        let app = self.editing_app()?;
        self.config.per_app_invert_thumbwheel_override(key, app)
    }

    /// Whether the active device's horizontal thumbwheel direction is inverted
    /// in the active editing scope (`Default` or open per-application profile).
    #[must_use]
    pub fn current_invert_thumbwheel(&self) -> bool {
        if let Some(app_override) = self.editing_app_invert_thumbwheel_override() {
            return app_override;
        }
        self.current_record()
            .and_then(DeviceRecord::persistent_config_key)
            .is_some_and(|key| self.config.invert_thumbwheel(key))
    }

    /// Persist horizontal thumbwheel direction inversion in the active editing
    /// scope (`Default` or open per-application profile) and reload the agent.
    pub fn commit_invert_thumbwheel(&mut self, invert: bool) -> StateEvents {
        let events = self.for_current_device(StateEvent::DeviceConfigChanged);
        let Some(key) = self
            .current_record()
            .and_then(DeviceRecord::persistent_config_key)
            .map(str::to_string)
        else {
            debug!("no persistent device key - invert-thumbwheel change ignored");
            return events;
        };
        if let Some(app) = self.editing_app().map(str::to_string) {
            self.config
                .edit(|config| config.set_per_app_invert_thumbwheel(&key, &app, Some(invert)));
            self.persist_and_reload("per-app invert thumbwheel");
            return events.and(self.for_current_device(StateEvent::BindingsChanged));
        }
        if self.config.invert_thumbwheel(&key) == invert {
            return events;
        }
        self.config
            .edit(|config| config.set_invert_thumbwheel(&key, invert));
        self.persist_and_reload("invert thumbwheel");
        events
    }

    /// Clear the active per-application horizontal thumbwheel inversion override.
    pub fn clear_app_invert_thumbwheel(&mut self) -> StateEvents {
        let events = self
            .for_current_device(StateEvent::DeviceConfigChanged)
            .and(self.for_current_device(StateEvent::BindingsChanged));
        let Some(key) = self
            .current_record()
            .and_then(DeviceRecord::persistent_config_key)
            .map(str::to_string)
        else {
            return events;
        };
        let Some(app) = self.editing_app().map(str::to_string) else {
            return events;
        };
        self.config
            .edit(|config| config.set_per_app_invert_thumbwheel(&key, &app, None));
        self.persist_and_reload("per-app invert thumbwheel");
        events
    }
    /// The active device's persisted wheel resolution, or `None` when OpenLogi
    /// leaves the device default untouched.
    #[must_use]
    pub fn current_scroll_resolution(&self) -> Option<openlogi_core::config::ScrollResolution> {
        self.current_record().and_then(|record| {
            record
                .persistent_config_key()
                .and_then(|key| self.config.devices.get(key))
                .and_then(|device| device.effective_scroll_resolution(&record.route_key))
        })
    }
    /// Whether the active device exposes HID++ `0x2121 HiResWheel`.
    #[must_use]
    pub fn current_hires_wheel_supported(&self) -> bool {
        self.current_record()
            .and_then(|record| record.capabilities)
            .is_some_and(|capabilities| capabilities.hires_wheel)
    }
    /// Whether some *other* link of the active device measured a hi-res wheel.
    ///
    /// A device may expose `0x2121` on one transport and not another, so an
    /// absent capability here is not the same claim as "this device cannot do
    /// it" - and telling a user their mouse lacks a feature it demonstrably
    /// has on its receiver is the confusing half of #660.
    #[must_use]
    pub fn hires_wheel_supported_on_another_link(&self) -> bool {
        let Some(record) = self.current_record() else {
            return false;
        };
        self.config
            .devices
            .get(record.config_key.as_str())
            .is_some_and(|device| {
                device.links.iter().any(|(route, link)| {
                    route != &record.route_key
                        && link.capabilities.is_some_and(|caps| caps.hires_wheel)
                })
            })
    }
    /// Persist the active device's wheel resolution and ask the agent to reload
    /// it. `None` removes OpenLogi's override. No-op without a selected,
    /// HiResWheel-capable device.
    pub fn commit_scroll_resolution(
        &mut self,
        resolution: Option<openlogi_core::config::ScrollResolution>,
    ) -> StateEvents {
        let events = self.for_current_device(StateEvent::DeviceConfigChanged);
        let Some((key, supported)) = self.current_record().and_then(|record| {
            let key = record.persistent_config_key()?.to_string();
            Some((
                key,
                record
                    .capabilities
                    .is_some_and(|capabilities| capabilities.hires_wheel),
            ))
        }) else {
            debug!("no persistent device key - wheel-resolution change ignored");
            return events;
        };
        if !self
            .config
            .edit(|config| set_scroll_resolution_if_supported(config, &key, supported, resolution))
        {
            debug!("active device does not support HiResWheel");
            return events;
        }
        self.persist_and_reload("wheel resolution");
        events
    }
    /// Whether the active device's main wheel is smoothed by OpenLogi through
    /// its diverted HID++ reports. `false` when no device is selected or it
    /// hasn't opted in.
    #[must_use]
    pub fn current_smooth_wheel(&self) -> bool {
        self.current_record()
            .and_then(DeviceRecord::persistent_config_key)
            .is_some_and(|key| self.config.smooth_wheel(key))
    }

    /// Whether the active device exposes a physical or virtual thumbwheel.
    #[must_use]
    pub fn current_thumbwheel_supported(&self) -> bool {
        self.current_record().is_some_and(|record| {
            let caps = record.capabilities_or_presumed();
            caps.thumbwheel || caps.virtual_thumbwheel
        })
    }

    /// Whether sub-detent smooth thumbwheel synthesis is enabled for the
    /// active device.
    #[must_use]
    pub fn current_smooth_thumbwheel(&self) -> bool {
        self.current_record()
            .and_then(DeviceRecord::persistent_config_key)
            .and_then(|key| self.config.devices.get(key))
            .is_some_and(|device| device.smooth_thumbwheel)
    }

    /// Persist `smooth_thumbwheel` for the active device and reload the agent.
    pub fn commit_smooth_thumbwheel(&mut self, enabled: bool) -> StateEvents {
        let events = self.for_current_device(StateEvent::DeviceConfigChanged);
        let Some(key) = self
            .current_record()
            .and_then(DeviceRecord::persistent_config_key)
            .map(str::to_string)
        else {
            debug!("no persistent device key - smooth-thumbwheel change ignored");
            return events;
        };
        let unchanged = self
            .config
            .devices
            .get(&key)
            .is_some_and(|device| device.smooth_thumbwheel == enabled)
            || (!enabled && !self.config.devices.contains_key(&key));
        if unchanged {
            return events;
        }
        self.config.edit(|config| {
            config.devices.entry(key).or_default().smooth_thumbwheel = enabled;
        });
        self.persist_and_reload("smooth thumbwheel");
        events
    }

    /// Whether the active device supports HID++ `0x1b04` hardware remapping.
    #[must_use]
    pub fn current_hardware_remap_supported(&self) -> bool {
        self.current_record()
            .is_some_and(|record| !record.hidpp10 && record.capabilities_or_presumed().buttons)
    }

    /// Whether persistent HID++ `0x1b04` hardware button remapping is enabled
    /// for the active device.
    #[must_use]
    pub fn current_hardware_remap(&self) -> bool {
        self.current_record()
            .and_then(DeviceRecord::persistent_config_key)
            .and_then(|key| self.config.devices.get(key))
            .is_some_and(|device| device.hardware_remap)
    }

    /// Whether the active device currently displays an inline factory-reset
    /// confirmation notice for hardware button remaps.
    #[must_use]
    pub fn current_hardware_remap_reset_notice(&self) -> bool {
        self.current_record()
            .and_then(DeviceRecord::persistent_config_key)
            .is_some_and(|key| self.hardware_remap_reset_notices.contains(key))
    }

    /// Persist `hardware_remap` for the active device and reload the agent.
    pub fn commit_hardware_remap(&mut self, enabled: bool) -> StateEvents {
        let events = self.for_current_device(StateEvent::DeviceConfigChanged);
        if enabled && !self.current_hardware_remap_supported() {
            return events;
        }
        let Some(key) = self
            .current_record()
            .and_then(DeviceRecord::persistent_config_key)
            .map(str::to_string)
        else {
            debug!("no persistent device key - hardware-remap change ignored");
            return events;
        };
        self.hardware_remap_reset_notices.remove(&key);
        let unchanged = self
            .config
            .devices
            .get(&key)
            .is_some_and(|device| device.hardware_remap == enabled)
            || (!enabled && !self.config.devices.contains_key(&key));
        if unchanged {
            return events;
        }
        self.config.edit(|config| {
            config.devices.entry(key).or_default().hardware_remap = enabled;
        });
        self.persist_and_reload("hardware remap");
        if !enabled {
            self.reset_current_hardware_remaps();
        }
        events
    }

    /// Ask the agent to clear every persistent `0x1b04` hardware remap on the
    /// active device back to factory defaults, turn `hardware_remap` off, and
    /// surface inline confirmation feedback.
    pub fn reset_and_disable_current_hardware_remaps(&mut self) -> StateEvents {
        let events = self.commit_hardware_remap(false);
        self.reset_current_hardware_remaps();
        if let Some(key) = self
            .current_record()
            .and_then(DeviceRecord::persistent_config_key)
        {
            self.hardware_remap_reset_notices.insert(key.to_owned());
        }
        events
    }

    /// Ask the agent to clear every persistent `0x1b04` hardware remap on the
    /// active device back to factory defaults.
    pub fn reset_current_hardware_remaps(&self) {
        let Some(route) = self
            .current_record()
            .and_then(|record| record.route.clone())
        else {
            debug!("no active device route - reset hardware remaps ignored");
            return;
        };
        self.send_ipc(crate::services::ipc::ResetHardwareRemaps { route });
    }

    /// The active device's effective momentum-scrolling settings: its own,
    /// else Settings -> General's, which also answer when no persistent device
    /// is selected.
    #[must_use]
    pub fn current_momentum_scrolling(&self) -> MomentumScrolling {
        self.current_record()
            .and_then(DeviceRecord::persistent_config_key)
            .map_or(self.config.app_settings.momentum_scrolling, |key| {
                self.device_momentum_scrolling(key)
            })
    }

    /// Whether the active device has its own momentum-scrolling settings.
    #[must_use]
    pub fn current_has_momentum_override(&self) -> bool {
        self.current_record()
            .and_then(DeviceRecord::persistent_config_key)
            .is_some_and(|key| self.has_device_momentum_scrolling(key))
    }

    /// Persist the active device's own momentum-scrolling settings; settings
    /// equal to Settings -> General's clear its override. Without a persistent
    /// device selected nothing is saved.
    pub fn commit_current_momentum_scrolling(
        &mut self,
        momentum: MomentumScrolling,
    ) -> StateEvents {
        self.smooth_wheel_momentum_prompt = None;
        let Some(key) = self
            .current_record()
            .filter(|record| record.is_persistent())
            .map(DeviceRecord::device_key)
        else {
            debug!("no persistent device key - momentum scrolling change ignored");
            return self.for_current_device(StateEvent::DeviceConfigChanged);
        };
        self.commit_device_momentum_scrolling(&key, momentum)
    }

    /// Pending inline `InfoBar` confirmation for the active device, if any.
    #[must_use]
    pub fn current_smooth_wheel_momentum_prompt(&self) -> Option<SmoothWheelMomentumPrompt> {
        let current_key = self
            .current_record()
            .and_then(DeviceRecord::persistent_config_key)?;
        self.smooth_wheel_momentum_prompt
            .as_ref()
            .filter(|(key, _)| key == current_key)
            .map(|(_, prompt)| *prompt)
    }

    /// Show or dismiss the inline `InfoBar` confirmation for the active device.
    pub fn set_smooth_wheel_momentum_prompt(
        &mut self,
        prompt: Option<SmoothWheelMomentumPrompt>,
    ) -> StateEvents {
        let events = self.for_current_device(StateEvent::DeviceConfigChanged);
        match prompt {
            None => {
                self.smooth_wheel_momentum_prompt = None;
            }
            Some(prompt) => {
                let Some(key) = self
                    .current_record()
                    .and_then(DeviceRecord::persistent_config_key)
                    .map(str::to_string)
                else {
                    return events;
                };
                self.smooth_wheel_momentum_prompt = Some((key, prompt));
            }
        }
        events
    }

    /// Turn the active device's smooth wheel on or off, persist it, and reload
    /// the agent so it diverts the wheel or hands it back. Turning it on needs
    /// `0x2121 HiResWheel` on the current link; turning it off stays possible
    /// without it, so a setting made on another link can always be removed.
    /// Committing the current value saves and reloads nothing.
    pub fn commit_smooth_wheel(&mut self, enabled: bool) -> StateEvents {
        self.smooth_wheel_momentum_prompt = None;
        let events = self.for_current_device(StateEvent::DeviceConfigChanged);
        if enabled && !self.current_hires_wheel_supported() {
            debug!("smooth wheel requires HiResWheel on this link");
            return events;
        }
        let Some(key) = self
            .current_record()
            .and_then(DeviceRecord::persistent_config_key)
            .map(str::to_string)
        else {
            debug!("no persistent device key - smooth-wheel change ignored");
            return events;
        };
        if self.config.smooth_wheel(&key) == enabled {
            return events;
        }
        self.config.edit(|config| {
            config.set_smooth_wheel(&key, enabled);
            if enabled
                && config.app_settings.effective_smooth_scroll_policy().mode == SmoothWheelMode::Off
            {
                let mut policy = config
                    .app_settings
                    .effective_smooth_scroll_policy()
                    .normalized();
                if apply_mode_transition(&mut policy, SmoothWheelMode::Selective) {
                    store_app_smooth_scroll_policy(&mut config.app_settings, policy.normalized());
                }
            }
        });
        self.persist_and_reload("smooth wheel");
        events
    }

    /// Turn the active device's Glide on free spin and smooth wheel on or off
    /// together - the glide only works on a smoothed wheel - with one save
    /// and one agent reload. Turning them on needs `0x2121 HiResWheel` on the
    /// current link; without it nothing changes. The glide switch is this
    /// device's own: its override is cleared when the result matches
    /// Settings -> General, and other mice keep theirs.
    pub fn commit_glide_with_smooth_wheel(&mut self, enabled: bool) -> StateEvents {
        self.smooth_wheel_momentum_prompt = None;
        let events = self.for_current_device(StateEvent::DeviceConfigChanged);
        if enabled && !self.current_hires_wheel_supported() {
            debug!("smooth wheel requires HiResWheel on this link");
            return events;
        }
        let Some(key) = self
            .current_record()
            .and_then(DeviceRecord::persistent_config_key)
            .map(str::to_string)
        else {
            debug!("no persistent device key - glide and smooth-wheel change ignored");
            return events;
        };
        let momentum = MomentumScrolling {
            enabled,
            ..self.config.momentum_scrolling(&key)
        };
        if self.config.smooth_wheel(&key) == enabled
            && self.config.momentum_scrolling(&key).enabled == enabled
        {
            return events;
        }
        let override_value =
            (momentum != self.config.app_settings.momentum_scrolling).then_some(momentum);
        self.config.edit(|config| {
            config.set_smooth_wheel(&key, enabled);
            config.set_device_momentum_scrolling(&key, override_value);
        });
        self.persist_and_reload("glide and smooth wheel");
        events
    }

    /// Effective app-wide smooth-scrolling policy shared by all mice.
    #[must_use]
    pub fn smooth_scroll_policy(&self) -> SmoothWheelPolicy {
        self.config.app_settings.effective_smooth_scroll_policy()
    }

    /// Configured global keyboard shortcut for toggling smooth scrolling, if set.
    #[must_use]
    pub fn smooth_scroll_hotkey(&self) -> Option<&openlogi_core::binding::KeyCombo> {
        self.config.app_settings.smooth_scroll_hotkey.as_ref()
    }

    /// Save (or clear) the global smooth-scrolling toggle keyboard shortcut.
    pub fn commit_smooth_scroll_hotkey(
        &mut self,
        hotkey: Option<openlogi_core::binding::KeyCombo>,
    ) -> StateEvents {
        if self.config.app_settings.smooth_scroll_hotkey == hotkey {
            return StateEvent::SettingsChanged.into();
        }
        self.config.edit(|config| {
            config.app_settings.smooth_scroll_hotkey = hotkey;
        });
        self.persist_and_reload("smooth scroll hotkey");
        StateEvent::SettingsChanged.into()
    }

    /// Suspend or resume the agent's global OS hotkey while the Settings
    /// shortcut recorder is actively capturing keystrokes.
    pub fn set_smooth_scroll_hotkey_recording(&self, recording: bool) {
        let _ = self
            .ipc_commands
            .send(crate::services::ipc::SetHotkeyRecording { recording }.into());
    }

    /// The live foreground application evaluated for smooth-scrolling previews:
    /// the current foreground app when it is not FluentLogi itself, otherwise
    /// the most recent external application.
    #[must_use]
    pub fn smooth_scroll_target_app(&self) -> Option<&ForegroundApp> {
        self.foreground()
            .current
            .as_ref()
            .filter(|app| !openlogi_core::brand::is_openlogi_foreground_id(&app.id))
            .or_else(|| self.foreground().recent.first())
    }

    /// Set the app-wide smooth-scrolling mode (`Off` or `Selective`),
    /// seeding default applications when entering `Selective` with empty lists.
    pub fn commit_smooth_scroll_mode(&mut self, mode: SmoothWheelMode) -> StateEvents {
        self.edit_app_smooth_scroll_policy("smooth scroll mode", |policy| {
            apply_mode_transition(policy, mode)
        })
    }

    /// Toggle whether default web browsers remain smoothed in `Selective` mode.
    pub fn commit_smooth_scroll_builtin_browsers(&mut self, include: bool) -> StateEvents {
        self.edit_app_smooth_scroll_policy("smooth scroll builtin browsers", |policy| {
            if policy.include_builtin_browsers == include {
                return false;
            }
            policy.include_builtin_browsers = include;
            true
        })
    }

    /// Add an application pattern to `smooth_scroll_policy.enabled_apps`,
    /// removing any conflicting rule from `disabled_apps`.
    pub fn commit_add_smooth_scroll_enabled_app(&mut self, raw_pattern: &str) -> StateEvents {
        self.edit_app_smooth_scroll_policy("add smooth scroll enabled app", |policy| {
            apply_add_enabled_app(policy, raw_pattern)
        })
    }

    /// Remove an application pattern from `smooth_scroll_policy.enabled_apps`.
    pub fn commit_remove_smooth_scroll_enabled_app(&mut self, raw_pattern: &str) -> StateEvents {
        self.edit_app_smooth_scroll_policy("remove smooth scroll enabled app", |policy| {
            apply_remove_enabled_app(policy, raw_pattern)
        })
    }

    /// Add an application pattern to `smooth_scroll_policy.disabled_apps`,
    /// removing any conflicting rule from `enabled_apps`.
    pub fn commit_add_smooth_scroll_disabled_app(&mut self, raw_pattern: &str) -> StateEvents {
        self.edit_app_smooth_scroll_policy("add smooth scroll disabled app", |policy| {
            apply_add_disabled_app(policy, raw_pattern)
        })
    }

    /// Remove an application pattern from `smooth_scroll_policy.disabled_apps`.
    pub fn commit_remove_smooth_scroll_disabled_app(&mut self, raw_pattern: &str) -> StateEvents {
        self.edit_app_smooth_scroll_policy("remove smooth scroll disabled app", |policy| {
            apply_remove_disabled_app(policy, raw_pattern)
        })
    }

    fn edit_app_smooth_scroll_policy(
        &mut self,
        what: &str,
        mutate: impl FnOnce(&mut SmoothWheelPolicy) -> bool,
    ) -> StateEvents {
        let mut policy = self
            .config
            .app_settings
            .effective_smooth_scroll_policy()
            .normalized();
        if !mutate(&mut policy) {
            return StateEvent::SettingsChanged.into();
        }
        let normalized = policy.normalized();
        self.config.edit(|config| {
            store_app_smooth_scroll_policy(&mut config.app_settings, normalized);
            // Collapse any legacy per-device smooth_wheel_policy tables into a
            // plain smooth_wheel boolean so one unified whitelist governs all mice.
            for device in config.devices.values_mut() {
                if let Some(legacy) = device.smooth_wheel_policy.take() {
                    device.smooth_wheel = legacy.mode != SmoothWheelMode::Off;
                }
            }
        });
        self.persist_and_reload(what);
        StateEvent::SettingsChanged.into()
    }
}

fn store_app_smooth_scroll_policy(settings: &mut AppSettings, normalized: SmoothWheelPolicy) {
    settings.store_smooth_scroll_policy(normalized);
}

fn apply_mode_transition(policy: &mut SmoothWheelPolicy, mode: SmoothWheelMode) -> bool {
    if policy.mode == mode {
        return false;
    }
    if mode == SmoothWheelMode::Selective
        && policy.enabled_apps.is_empty()
        && policy.disabled_apps.is_empty()
    {
        policy.enabled_apps = SmoothWheelPolicy::selective_with_defaults().enabled_apps;
    }
    policy.mode = mode;
    true
}

fn apply_add_enabled_app(policy: &mut SmoothWheelPolicy, raw_pattern: &str) -> bool {
    let pattern = normalize_app_pattern(raw_pattern);
    if pattern.is_empty() {
        return false;
    }
    let before = policy.clone();
    policy
        .disabled_apps
        .retain(|existing| normalize_app_pattern(existing) != pattern);
    if !policy
        .enabled_apps
        .iter()
        .any(|existing| normalize_app_pattern(existing) == pattern)
    {
        policy.enabled_apps.push(pattern);
    }
    *policy != before
}

fn apply_remove_enabled_app(policy: &mut SmoothWheelPolicy, raw_pattern: &str) -> bool {
    let pattern = normalize_app_pattern(raw_pattern);
    if pattern.is_empty() {
        return false;
    }
    let before_len = policy.enabled_apps.len();
    policy
        .enabled_apps
        .retain(|existing| normalize_app_pattern(existing) != pattern);
    policy.enabled_apps.len() != before_len
}

fn apply_add_disabled_app(policy: &mut SmoothWheelPolicy, raw_pattern: &str) -> bool {
    let pattern = normalize_app_pattern(raw_pattern);
    if pattern.is_empty() {
        return false;
    }
    let before = policy.clone();
    policy
        .enabled_apps
        .retain(|existing| normalize_app_pattern(existing) != pattern);
    if !policy
        .disabled_apps
        .iter()
        .any(|existing| normalize_app_pattern(existing) == pattern)
    {
        policy.disabled_apps.push(pattern);
    }
    *policy != before
}

fn apply_remove_disabled_app(policy: &mut SmoothWheelPolicy, raw_pattern: &str) -> bool {
    let pattern = normalize_app_pattern(raw_pattern);
    if pattern.is_empty() {
        return false;
    }
    let before_len = policy.disabled_apps.len();
    policy
        .disabled_apps
        .retain(|existing| normalize_app_pattern(existing) != pattern);
    policy.disabled_apps.len() != before_len
}

pub(crate) fn set_scroll_resolution_if_supported(
    config: &mut Config,
    key: &str,
    supported: bool,
    resolution: Option<openlogi_core::config::ScrollResolution>,
) -> bool {
    if !supported {
        return false;
    }
    config.set_scroll_resolution(key, resolution);
    true
}

#[cfg(test)]
mod tests {
    use openlogi_core::config::{Config, DeviceConfig, LinkConfig, LinkOverrides};
    use openlogi_core::device::{Capabilities, DeviceKind};

    use crate::services::assets::AssetResolver;
    use crate::state::Sources;
    use crate::state::devices::{DeviceRecord, Link, Presence};

    use super::AppState;

    impl AppState {
        /// Test-only: select a single synthetic record without going through
        /// inventory enumeration, so a test can pin `config_key` / `route_key`
        /// independently of any real HID++ probe.
        fn set_current_record_for_test(
            &mut self,
            config_key: &str,
            route_key: &str,
            hires_wheel: bool,
        ) {
            let record = DeviceRecord {
                config_key: config_key.to_string(),
                canonical_key: None,
                persistent: true,
                route_key: route_key.to_string(),
                model_key: config_key.to_string(),
                model_name: "test device".to_string(),
                display_name: "test device".to_string(),
                asset: None,
                model_info: None,
                codename: None,
                wpid: None,
                serial_number: None,
                unit_id: [0; 4],
                driver_id: None,
                registry_model_id: None,
                route: None,
                receiver_brand: None,
                capture_id: None,
                kind: DeviceKind::Mouse,
                capabilities: Some(Capabilities {
                    hires_wheel,
                    ..Capabilities::default()
                }),
                hidpp10: false,
                light_capabilities: None,
                slot: 1,
                presence: Presence::Listed(Link::Online),
                battery: None,
                settings_revision: 0,
                stale_pairings: Vec::new(),
                divertable_cids: Vec::new(),
                physical_layout: None,
            };
            // #974 moved the record list and its selection into one store, so
            // the fixture installs both together.
            self.devices.replace(vec![record], 0);
        }
    }

    /// An in-memory-only `AppState` around `config`, with no live inventory.
    fn test_state(config: Config) -> AppState {
        let resolver = AssetResolver::new();
        let (commands, _receiver) = tokio::sync::mpsc::unbounded_channel();
        AppState::new(Sources::in_memory(config, &resolver, commands))
    }

    /// An `AppState` whose selected device is on the **first** listed link and
    /// whose config records `hires_wheel` per link as given.
    fn state_with_links(links: &[(&str, bool)]) -> AppState {
        let mut device = DeviceConfig::default();
        for (route, hires_wheel) in links {
            device.links.insert(
                (*route).to_string(),
                LinkConfig {
                    capabilities: Some(Capabilities {
                        hires_wheel: *hires_wheel,
                        ..Capabilities::default()
                    }),
                    overrides: LinkOverrides::default(),
                },
            );
        }
        let mut config = Config::default();
        config.devices.insert("unit:6be9d300".to_string(), device);
        let mut state = test_state(config);
        state.set_current_record_for_test("unit:6be9d300", links[0].0, links[0].1);
        state
    }

    #[test]
    fn a_capability_present_on_another_link_is_distinguishable() {
        // A G502 has no hi-res wheel over USB and does over its receiver.
        // "This device does not support wheel resolution control" is wrong for
        // that device; it does, just not on this cable.
        let state = state_with_links(&[
            ("direct:046d:c08d", false),
            ("receiver:82839805:slot:1", true),
        ]);
        assert!(!state.current_hires_wheel_supported());
        assert!(state.hires_wheel_supported_on_another_link());
    }

    #[test]
    fn a_device_that_never_had_it_is_not_excused() {
        let state = state_with_links(&[("direct:046d:b012", false)]);
        assert!(!state.hires_wheel_supported_on_another_link());
    }

    #[test]
    fn selective_mode_seeds_defaults_and_normalizes_mutually_exclusive_rules() {
        use super::SmoothWheelMomentumPrompt;
        use openlogi_core::app::SmoothVerdict;
        use openlogi_core::config::{SmoothWheelMode, SmoothWheelPolicy};

        let mut state = state_with_links(&[("receiver:82839805:slot:1", true)]);
        assert_eq!(state.smooth_scroll_policy().mode, SmoothWheelMode::Off);
        assert!(!state.current_smooth_wheel());

        // Turning Smooth wheel on for a mouse also activates the unified global
        // whitelist with defaults when it was still Off.
        let _ = state.commit_smooth_wheel(true);
        assert!(state.current_smooth_wheel());
        let seeded = state.smooth_scroll_policy();
        assert_eq!(seeded.mode, SmoothWheelMode::Selective);
        assert!(state.app_settings().smooth_scroll);
        assert_eq!(
            seeded.enabled_apps,
            SmoothWheelPolicy::selective_with_defaults().enabled_apps
        );
        assert_eq!(
            seeded
                .evaluate(Some(
                    r"C:\Program Files\Google\Chrome\Application\chrome.exe"
                ))
                .verdict,
            SmoothVerdict::SmoothHiDpi
        );

        // Toggling default browsers off disables Chrome until explicitly added.
        let _ = state.commit_smooth_scroll_builtin_browsers(false);
        assert!(!state.smooth_scroll_policy().include_builtin_browsers);
        assert_eq!(
            state
                .smooth_scroll_policy()
                .evaluate(Some("chrome.exe"))
                .verdict,
            SmoothVerdict::Standard120
        );

        // Adding a full Windows path normalizes to lowercase exe and moves across lists.
        let _ = state.commit_add_smooth_scroll_enabled_app(r"C:\Apps\MyEditor.EXE");
        assert!(
            state
                .smooth_scroll_policy()
                .enabled_apps
                .contains(&"myeditor.exe".to_string())
        );

        let _ = state.commit_add_smooth_scroll_disabled_app("MyEditor.exe");
        let after_exclude = state.smooth_scroll_policy();
        assert!(
            !after_exclude
                .enabled_apps
                .contains(&"myeditor.exe".to_string())
        );
        assert!(
            after_exclude
                .disabled_apps
                .contains(&"myeditor.exe".to_string())
        );
        assert_eq!(
            after_exclude.evaluate(Some("myeditor.exe")).verdict,
            SmoothVerdict::Standard120
        );

        let _ = state.commit_remove_smooth_scroll_disabled_app("myeditor.exe");
        assert!(
            !state
                .smooth_scroll_policy()
                .disabled_apps
                .contains(&"myeditor.exe".to_string())
        );

        // Turning Off clears the legacy smooth_scroll boolean as well.
        let _ = state.commit_smooth_scroll_mode(SmoothWheelMode::Off);
        assert!(!state.app_settings().smooth_scroll);

        // Inline InfoBar prompt tracks the active device and clears on dismiss.
        let _ =
            state.set_smooth_wheel_momentum_prompt(Some(SmoothWheelMomentumPrompt::TurnBothOff));
        assert_eq!(
            state.current_smooth_wheel_momentum_prompt(),
            Some(SmoothWheelMomentumPrompt::TurnBothOff)
        );
        let _ = state.set_smooth_wheel_momentum_prompt(None);
        assert_eq!(state.current_smooth_wheel_momentum_prompt(), None);
    }
}
