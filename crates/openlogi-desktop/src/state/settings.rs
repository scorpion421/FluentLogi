//! App-level settings (launch-at-login, theme, assets, language).

use super::device_key::DeviceKey;
use super::events::StateEvents;
use super::{AppState, StateEvent};
use crate::platform::app_icon::AppIconExt as _;
use gpui_kit::component::ThemeMode;
#[cfg(any(target_os = "macos", target_os = "windows"))]
use openlogi_core::config::TrayMenuConfig;
use openlogi_core::config::{
    AppIcon, AppSettings, Appearance, AssetSourcePreference, CustomPopupRule, DeviceViewMode,
    LogLevel, MomentumScrolling, MouseProfileTarget, PopupEventSettings, PopupSignalContext,
    PopupStateFilter, PopupTriggerKind, ProfileBundle, ThumbwheelSensitivity, UiScale,
    UpdateCheckInterval, VerticalScrollSensitivity,
};
use openlogi_core::device::DeviceKind;
use openlogi_core::update_feed::UpdateChannel;
use openlogi_ipc::{StatusToastAccent, StatusToastIcon, StatusToastPayload};

impl AppState {
    /// App-wide settings backing the Settings window (launch-at-login,
    /// update check). Read-only view; mutate via the `commit_*` methods below
    /// so the change is persisted.
    #[must_use]
    pub fn app_settings(&self) -> &AppSettings {
        &self.config.app_settings
    }
    /// Toggle launch-at-login by persisting it to `config.toml` - which *is*
    /// the switch: the agent reads it (see `platform::registration`), and on
    /// Linux/Windows reconciles its autostart on config reload. Registration
    /// is only ensured opportunistically here, healing drift without
    /// re-prompting - and giving a dev build its explicit way in. Disk
    /// failures restore the persisted value and surface a config error.
    pub fn commit_launch_at_login(&mut self, enabled: bool) -> StateEvents {
        if self.config.app_settings.launch_at_login == enabled {
            return StateEvent::SettingsChanged.into();
        }
        self.config
            .edit(|config| config.app_settings.launch_at_login = enabled);
        if self.persist_and_reload("launch-at-login setting")
            && let Err(error) = crate::platform::registration::ensure_registered()
        {
            tracing::warn!(error, enabled, "service registration failed");
        }
        StateEvent::SettingsChanged.into()
    }
    /// Toggle the menu-bar (status item) icon preference and persist it. The
    /// icon is hosted by the always-on agent: on macOS the `ReloadConfig` this
    /// triggers installs or removes the status item live; the Windows
    /// notification-area icon follows on the agent's next launch. An
    /// already-set value writes nothing and is still reported.
    ///
    /// The callers are the menu-bar / notification-area toggle in Settings,
    /// shown only where there's a tray (macOS + Windows), so the setter is
    /// gated the same way to stay dead-code-clean on Linux.
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    pub fn commit_show_in_menu_bar(&mut self, enabled: bool) -> StateEvents {
        if self.config.app_settings.show_in_menu_bar == enabled {
            return StateEvent::SettingsChanged.into();
        }
        self.config
            .edit(|config| config.app_settings.show_in_menu_bar = enabled);
        self.persist_and_reload("show-in-menu-bar setting");
        StateEvent::SettingsChanged.into()
    }
    /// Toggle the opt-in update check, persist it, and reload the background
    /// agent so its periodic feed monitor starts or stops immediately.
    pub fn commit_check_for_updates(&mut self, enabled: bool) -> StateEvents {
        if self.config.app_settings.check_for_updates == enabled {
            return StateEvent::SettingsChanged.into();
        }
        self.config
            .edit(|config| config.app_settings.check_for_updates = enabled);
        self.persist_and_reload("update-check setting");
        StateEvent::SettingsChanged.into()
    }
    /// Pick the update channel, persist it, and reload the background agent.
    /// Callers driving the interactive Settings UI go through
    /// [`crate::platform::updater::set_update_channel`] so the live manifest
    /// source switches and re-checks immediately.
    pub fn commit_update_channel(&mut self, channel: UpdateChannel) -> StateEvents {
        if self.config.app_settings.update_channel == Some(channel) {
            return StateEvent::SettingsChanged.into();
        }
        self.config
            .edit(|config| config.app_settings.update_channel = Some(channel));
        self.persist_and_reload("update-channel setting");
        StateEvent::SettingsChanged.into()
    }
    /// Persist the periodic background update-check cadence and reload the
    /// background agent so its timer reschedules immediately.
    pub fn commit_update_check_interval(&mut self, interval: UpdateCheckInterval) -> StateEvents {
        if self.config.app_settings.update_check_interval == interval {
            return StateEvent::SettingsChanged.into();
        }
        self.config
            .edit(|config| config.app_settings.update_check_interval = interval);
        self.persist_and_reload("update-check-interval setting");
        StateEvent::SettingsChanged.into()
    }
    /// Toggle whether an available update surfaces as a subtle button in the
    /// `Devices` top bar (and as a dot on `Settings` in the left rail).
    pub fn commit_show_header_update_button(&mut self, enabled: bool) -> StateEvents {
        if self.config.app_settings.show_header_update_button == enabled {
            return StateEvent::SettingsChanged.into();
        }
        self.config
            .edit(|config| config.app_settings.show_header_update_button = enabled);
        self.persist_and_reload("show-header-update-button setting");
        StateEvent::SettingsChanged.into()
    }
    /// Toggle whether an available update renders a subtle green dot badge on
    /// the system tray icon (and hover tooltip line).
    pub fn commit_show_tray_update_badge(&mut self, enabled: bool) -> StateEvents {
        if self.config.app_settings.show_tray_update_badge == enabled {
            return StateEvent::SettingsChanged.into();
        }
        self.config
            .edit(|config| config.app_settings.show_tray_update_badge = enabled);
        self.persist_and_reload("show-tray-update-badge setting");
        StateEvent::SettingsChanged.into()
    }
    /// Toggle whether an available update adds a contextual one-click install
    /// action to the system tray context menu.
    pub fn commit_show_tray_update_menu_item(&mut self, enabled: bool) -> StateEvents {
        if self.config.app_settings.show_tray_update_menu_item == enabled {
            return StateEvent::SettingsChanged.into();
        }
        self.config
            .edit(|config| config.app_settings.show_tray_update_menu_item = enabled);
        self.persist_and_reload("show-tray-update-menu-item setting");
        StateEvent::SettingsChanged.into()
    }
    /// Toggle opt-in automatic install and persist it. The launch-time updater
    /// observer reads this live, so a newer version found after this is enabled
    /// downloads and stages on its own; no immediate side effect here. An
    /// already-set value writes nothing and is still reported.
    pub fn commit_auto_install_updates(&mut self, enabled: bool) -> StateEvents {
        if self.config.app_settings.auto_install_updates == enabled {
            return StateEvent::SettingsChanged.into();
        }
        self.config
            .edit(|config| config.app_settings.auto_install_updates = enabled);
        self.persist_config("auto-install setting");
        StateEvent::SettingsChanged.into()
    }
    /// Persist the light/dark appearance preference. The caller re-applies the
    /// live theme via [`crate::ui::theme::apply_from_settings`]; this only
    /// writes the choice. An already-set value writes nothing and is still
    /// reported.
    pub fn commit_appearance(&mut self, appearance: Appearance) -> StateEvents {
        if self.config.app_settings.appearance == appearance {
            return StateEvent::SettingsChanged.into();
        }
        self.config
            .edit(|config| config.app_settings.appearance = appearance);
        self.persist_config("appearance setting");
        StateEvent::SettingsChanged.into()
    }
    /// Persist the text and interface scale. Open window roots apply the new
    /// rem size when the caller refreshes them. An already-set value writes
    /// nothing and is still reported.
    pub fn commit_ui_scale(&mut self, scale: UiScale) -> StateEvents {
        if self.config.app_settings.ui_scale == scale {
            return StateEvent::SettingsChanged.into();
        }
        self.config
            .edit(|config| config.app_settings.ui_scale = scale);
        self.persist_config("UI scale setting");
        StateEvent::SettingsChanged.into()
    }
    /// Persist the chosen theme name for one mode's slot (`None` = the OpenLogi
    /// brand theme). An already-set value writes nothing and is still reported.
    pub fn commit_theme(&mut self, mode: ThemeMode, name: Option<String>) -> StateEvents {
        let current = match mode {
            ThemeMode::Light => &self.config.app_settings.theme_light,
            ThemeMode::Dark => &self.config.app_settings.theme_dark,
        };
        if *current == name {
            return StateEvent::SettingsChanged.into();
        }
        self.config.edit(|config| {
            let slot = match mode {
                ThemeMode::Light => &mut config.app_settings.theme_light,
                ThemeMode::Dark => &mut config.app_settings.theme_dark,
            };
            *slot = name;
        });
        self.persist_config("theme setting");
        StateEvent::SettingsChanged.into()
    }
    /// Persist the chosen app icon and wear it now. Unlike the theme settings
    /// this one leaves the process twice over: the icon is written onto the app
    /// bundle so it survives a quit, and the agent is told so it can restyle
    /// the menu-bar item - the one surface showing an icon that the GUI cannot
    /// reach. An already-set value writes nothing and is still reported.
    pub fn commit_app_icon(&mut self, icon: AppIcon) -> StateEvents {
        if self.config.app_settings.app_icon == icon {
            return StateEvent::SettingsChanged.into();
        }
        self.config
            .edit(|config| config.app_settings.app_icon = icon);
        // Only wear what the config kept: a failed write rolls the setting
        // back, and an icon applied over that would outlive the choice it came
        // from - Finder would show one thing and Settings another.
        if self.persist_and_reload("app icon setting") {
            icon.apply();
        }
        StateEvent::SettingsChanged.into()
    }
    /// Persist the UI corner-radius override (`None` = each theme's own
    /// radius). An already-set value writes nothing and is still reported.
    pub fn commit_ui_radius(&mut self, radius: Option<u8>) -> StateEvents {
        if self.config.app_settings.ui_radius == radius {
            return StateEvent::SettingsChanged.into();
        }
        self.config
            .edit(|config| config.app_settings.ui_radius = radius);
        self.persist_config("UI radius setting");
        StateEvent::SettingsChanged.into()
    }
    /// Persist the Home device-gallery layout. An already-set value writes
    /// nothing and is still reported.
    pub fn commit_device_view_mode(&mut self, mode: DeviceViewMode) -> StateEvents {
        if self.config.app_settings.device_view_mode == mode {
            return StateEvent::SettingsChanged.into();
        }
        self.config
            .edit(|config| config.app_settings.device_view_mode = mode);
        self.persist_config("device view mode");
        StateEvent::SettingsChanged.into()
    }
    /// Persist whether holding a Next/Previous Track binding seeks smoothly
    /// through active media instead of firing a single skip on press.
    pub fn commit_media_hold_to_seek(&mut self, enabled: bool) -> StateEvents {
        if self.config.app_settings.media_hold_to_seek == enabled {
            return StateEvent::SettingsChanged.into();
        }
        self.config
            .edit(|config| config.app_settings.media_hold_to_seek = enabled);
        self.persist_and_reload("media hold-to-seek setting");
        StateEvent::SettingsChanged.into()
    }
    /// Persist whether Developer settings (pack management, live HID++
    /// inspector, and optional device Design Editor permission) are enabled.
    pub fn commit_developer_mode(&mut self, enabled: bool) -> StateEvents {
        if self.config.app_settings.developer_mode == enabled {
            return StateEvent::SettingsChanged.into();
        }
        self.config
            .edit(|config| config.app_settings.developer_mode = enabled);
        self.persist_config("developer mode setting");
        StateEvent::SettingsChanged.into()
    }
    /// Persist whether devices show the on-device Design Editor switch while
    /// Developer settings are enabled.
    pub fn commit_allow_device_layout_studio(&mut self, allowed: bool) -> StateEvents {
        if self.config.app_settings.allow_device_layout_studio == allowed {
            return StateEvent::SettingsChanged.into();
        }
        self.config
            .edit(|config| config.app_settings.allow_device_layout_studio = allowed);
        self.persist_config("allow device layout studio setting");
        StateEvent::SettingsChanged.into()
    }
    /// Persist the diagnostic log level (`Off`, `Error`, `Warn`, `Info`,
    /// `Debug`, `Trace`), immediately reload the desktop process's tracing
    /// filter and file writer, and trigger an agent config reload so the
    /// background agent switches log levels live too.
    pub fn commit_log_level(&mut self, level: LogLevel) -> StateEvents {
        if self.config.app_settings.log_level == level {
            return StateEvent::SettingsChanged.into();
        }
        self.config
            .edit(|config| config.app_settings.log_level = level);
        self.persist_and_reload("diagnostic log level setting");
        openlogi_core::logging::set_log_level(self.config.app_settings.log_level);
        StateEvent::SettingsChanged.into()
    }
    /// Whether OpenLogi manages `key` (capture + volatile re-apply).
    #[must_use]
    pub fn device_enabled(&self, key: &str) -> bool {
        self.config.device_enabled(key)
    }

    /// Set the user-facing name of one gallery device. Whitespace-only names
    /// clear the alias and restore the hardware model name. `record_key` is
    /// distinct per live serial-less camera even though their hardware settings
    /// intentionally share a model-scoped config key.
    pub fn commit_device_custom_name(
        &mut self,
        record_key: &str,
        custom_name: &str,
    ) -> StateEvents {
        let custom_name = match custom_name.trim() {
            "" => None,
            name => Some(name.to_string()),
        };
        if self.config.device_custom_name(record_key) == custom_name.as_deref() {
            return StateEvent::InventoryChanged.into();
        }
        self.config.edit(|config| {
            config.set_device_custom_name(record_key, custom_name.clone());
        });
        if !self.persist_config("device name") {
            return StateEvent::InventoryChanged.into();
        }
        for record in self
            .devices
            .records
            .iter_mut()
            .filter(|record| record.record_key() == record_key)
        {
            record.display_name = custom_name
                .clone()
                .unwrap_or_else(|| record.model_name.clone());
        }
        StateEvent::InventoryChanged.into()
    }

    /// Enable or disable OpenLogi's management of `key` and persist it. The
    /// agent tears down or re-arms the device's capture session on reload.
    pub fn commit_device_enabled(&mut self, key: &DeviceKey, enabled: bool) -> StateEvents {
        let events = StateEvent::DeviceConfigChanged(key.clone()).into();
        let key = key.as_str();
        if self.config.device_enabled(key) == enabled {
            return events;
        }
        self.config
            .edit(|config| config.set_device_enabled(key, enabled));
        self.persist_and_reload("device enabled");
        events
    }

    /// The effective thumb-wheel sensitivity for `key` (its per-device
    /// override, else the app-wide default).
    #[must_use]
    pub fn device_thumbwheel_sensitivity(&self, key: &str) -> ThumbwheelSensitivity {
        self.config.thumbwheel_sensitivity(key)
    }

    /// Per-application thumb-wheel sensitivity override for the open app profile.
    #[must_use]
    pub fn editing_app_thumbwheel_sensitivity_override(&self) -> Option<ThumbwheelSensitivity> {
        let key = self
            .current_record()
            .and_then(super::devices::DeviceRecord::persistent_config_key)?;
        let app = self.editing_app()?;
        self.config.per_app_thumbwheel_sensitivity_override(key, app)
    }

    /// Effective thumb-wheel sensitivity in the active Pointer editing scope
    /// (`Default` or open per-application profile).
    #[must_use]
    pub fn current_editing_thumbwheel_sensitivity(&self) -> ThumbwheelSensitivity {
        if let Some(app_override) = self.editing_app_thumbwheel_sensitivity_override() {
            return app_override;
        }
        self.current_record().map_or(
            self.config.app_settings.thumbwheel_sensitivity,
            |record| self.device_thumbwheel_sensitivity(&record.config_key),
        )
    }

    /// Persist thumb-wheel sensitivity in the active Pointer editing scope
    /// (`Default` per-device override or open per-application profile).
    pub fn commit_current_thumbwheel_sensitivity(
        &mut self,
        sensitivity: ThumbwheelSensitivity,
    ) -> StateEvents {
        let Some(record) = self.current_record() else {
            return StateEvents::none();
        };
        let device_key = record.device_key();
        if let (Some(persistent_key), Some(app)) = (
            record.persistent_config_key().map(str::to_string),
            self.editing_app().map(str::to_string),
        ) {
            if self
                .config
                .per_app_thumbwheel_sensitivity_override(&persistent_key, &app)
                == Some(sensitivity)
            {
                return StateEvent::DeviceConfigChanged(device_key).into();
            }
            self.config.edit(|config| {
                config.set_per_app_thumbwheel_sensitivity(&persistent_key, &app, Some(sensitivity));
            });
            self.persist_and_reload("per-app thumbwheel sensitivity");
            return StateEvents::from(StateEvent::DeviceConfigChanged(device_key))
                .and(self.for_current_device(StateEvent::BindingsChanged));
        }
        self.commit_device_thumbwheel_sensitivity(&device_key, sensitivity)
    }

    /// Clear the active per-application thumb-wheel sensitivity override.
    pub fn clear_app_thumbwheel_sensitivity(&mut self) -> StateEvents {
        let events = self
            .for_current_device(StateEvent::DeviceConfigChanged)
            .and(self.for_current_device(StateEvent::BindingsChanged));
        let Some(key) = self
            .current_record()
            .and_then(super::devices::DeviceRecord::persistent_config_key)
            .map(str::to_string)
        else {
            return events;
        };
        let Some(app) = self.editing_app().map(str::to_string) else {
            return events;
        };
        self.config
            .edit(|config| config.set_per_app_thumbwheel_sensitivity(&key, &app, None));
        self.persist_and_reload("per-app thumbwheel sensitivity");
        events
    }

    /// Set `key`'s per-device thumb-wheel sensitivity override and persist it.
    /// Committing the app-wide default *clears* the override - the slider is
    /// the device's only sensitivity control, so landing on the default is the
    /// "no override" gesture, and the device goes back to following Settings ->
    /// General instead of pinning today's default forever. The agent picks the
    /// change up through the reloaded capture plans. A stored override that
    /// would not change writes nothing and is still reported.
    pub fn commit_device_thumbwheel_sensitivity(
        &mut self,
        key: &DeviceKey,
        sensitivity: ThumbwheelSensitivity,
    ) -> StateEvents {
        let events = StateEvent::DeviceConfigChanged(key.clone()).into();
        let key = key.as_str();
        let override_value =
            (sensitivity != self.config.app_settings.thumbwheel_sensitivity).then_some(sensitivity);
        let stored = self
            .config
            .devices
            .get(key)
            .and_then(|d| d.thumbwheel_sensitivity);
        if stored == override_value {
            return events;
        }
        self.config.edit(|config| {
            config.set_device_thumbwheel_sensitivity(key, override_value);
        });
        self.persist_and_reload("device thumbwheel sensitivity");
        events
    }

    /// Set the app-wide default thumb-wheel sensitivity and persist it -
    /// devices without a per-device override follow it through the reloaded
    /// capture plans. An already-set value writes nothing and is still
    /// reported. Disk failures restore the persisted value and surface a
    /// configuration error.
    pub fn commit_thumbwheel_sensitivity(
        &mut self,
        sensitivity: ThumbwheelSensitivity,
    ) -> StateEvents {
        if self.config.app_settings.thumbwheel_sensitivity == sensitivity {
            return StateEvent::SettingsChanged.into();
        }
        self.config
            .edit(|config| config.app_settings.thumbwheel_sensitivity = sensitivity);
        self.persist_and_reload("thumbwheel sensitivity");
        StateEvent::SettingsChanged.into()
    }
    /// Persist the application target for mouse button profiles and reload the
    /// agent. An unchanged value writes nothing; failed saves restore the
    /// previous selection through the shared configuration rollback boundary.
    pub fn commit_mouse_profile_target(&mut self, target: MouseProfileTarget) -> StateEvents {
        if self.config.app_settings.mouse_profile_target == target {
            return StateEvent::SettingsChanged.into();
        }
        self.config
            .edit(|config| config.app_settings.mouse_profile_target = target);
        self.persist_and_reload("mouse profile target");
        StateEvent::SettingsChanged.into()
    }
    /// Toggle finite animation for traditional mouse-wheel input and persist
    /// it. The agent publishes the change to the scroll worker on config
    /// reload. An already-set value writes nothing and is still reported; disk
    /// failures restore the persisted value.
    #[cfg(test)]
    pub fn commit_smooth_scroll(&mut self, enabled: bool) -> StateEvents {
        let target_mode = if enabled {
            openlogi_core::config::SmoothWheelMode::Selective
        } else {
            openlogi_core::config::SmoothWheelMode::Off
        };
        if self.config.app_settings.smooth_scroll == enabled
            && self
                .config
                .app_settings
                .effective_smooth_scroll_policy()
                .mode
                == target_mode
        {
            return StateEvent::SettingsChanged.into();
        }
        self.config.edit(|config| {
            config.app_settings.smooth_scroll = enabled;
            if let Some(policy) = &mut config.app_settings.smooth_scroll_policy {
                policy.mode = target_mode;
                if policy.is_default() {
                    config.app_settings.smooth_scroll_policy = None;
                }
            }
        });
        self.persist_and_reload("smooth scroll");
        StateEvent::SettingsChanged.into()
    }
    /// Persist the app-wide momentum-scrolling settings, the default for
    /// every device without its own. The agent reads them on config reload,
    /// and re-arms a smoothed wheel's capture when the switch flips. An
    /// unchanged value writes nothing and is still reported; disk failures
    /// restore the persisted value.
    pub fn commit_momentum_scrolling(&mut self, momentum: MomentumScrolling) -> StateEvents {
        if self.config.app_settings.momentum_scrolling == momentum {
            return StateEvent::SettingsChanged.into();
        }
        self.config
            .edit(|config| config.app_settings.momentum_scrolling = momentum);
        self.persist_and_reload("momentum scrolling");
        StateEvent::SettingsChanged.into()
    }

    /// The effective momentum-scrolling settings for `key` (its per-device
    /// override, else the app-wide default).
    #[must_use]
    pub fn device_momentum_scrolling(&self, key: &str) -> MomentumScrolling {
        self.config.momentum_scrolling(key)
    }

    /// Whether `key` has its own momentum-scrolling settings.
    #[must_use]
    pub fn has_device_momentum_scrolling(&self, key: &str) -> bool {
        self.config
            .devices
            .get(key)
            .is_some_and(|device| device.momentum_scrolling.is_some())
    }

    /// Number of saved devices with their own momentum-scrolling settings,
    /// offline devices included.
    #[must_use]
    pub fn momentum_override_count(&self) -> usize {
        self.config
            .devices
            .values()
            .filter(|device| device.momentum_scrolling.is_some())
            .count()
    }

    /// Set `key`'s own momentum-scrolling settings and persist them.
    /// Settings equal to the app-wide ones *clear* the override, so the
    /// device follows Settings -> General again instead of pinning today's
    /// values. The agent picks the change up through the reloaded capture
    /// plans. A stored override that would not change writes nothing and is
    /// still reported.
    pub fn commit_device_momentum_scrolling(
        &mut self,
        key: &DeviceKey,
        momentum: MomentumScrolling,
    ) -> StateEvents {
        let events = StateEvent::DeviceConfigChanged(key.clone()).into();
        let key = key.as_str();
        let override_value =
            (momentum != self.config.app_settings.momentum_scrolling).then_some(momentum);
        let stored = self
            .config
            .devices
            .get(key)
            .and_then(|device| device.momentum_scrolling);
        if stored == override_value {
            return events;
        }
        self.config.edit(|config| {
            config.set_device_momentum_scrolling(key, override_value);
        });
        self.persist_and_reload("device momentum scrolling");
        events
    }

    /// Toggle the overlay's low-battery notices and persist it. The agent
    /// decides when a battery is low, so it reads the new value on config
    /// reload; while off it posts no notice. An already-set value writes
    /// nothing and is still reported; disk failures restore the persisted
    /// value.
    pub fn commit_low_battery_notifications(&mut self, enabled: bool) -> StateEvents {
        if self.config.app_settings.low_battery_notifications == enabled {
            return StateEvent::SettingsChanged.into();
        }
        self.config
            .edit(|config| config.app_settings.low_battery_notifications = enabled);
        self.persist_and_reload("low-battery notifications setting");
        StateEvent::SettingsChanged.into()
    }
    /// Toggle the overlay's lock-key indicator and persist it. The agent
    /// decides what the indicator shows, so it reads the new value on config
    /// reload; while off it shows nothing. An already-set value writes nothing
    /// and is still reported; disk failures restore the persisted value.
    pub fn commit_lock_key_notifications(&mut self, enabled: bool) -> StateEvents {
        if self.config.app_settings.lock_key_notifications == enabled {
            return StateEvent::SettingsChanged.into();
        }
        self.config
            .edit(|config| config.app_settings.lock_key_notifications = enabled);
        self.persist_and_reload("lock-key notifications setting");
        StateEvent::SettingsChanged.into()
    }
    /// Toggle the Previous/Next Desktop slide and persist it. The agent
    /// switches desktops, so it reads the new value on config reload; the
    /// next switch uses it. An already-set value writes nothing and is still
    /// reported; disk failures restore the persisted value.
    pub fn commit_animate_desktop_switch(&mut self, enabled: bool) -> StateEvents {
        if self.config.app_settings.animate_desktop_switch == enabled {
            return StateEvent::SettingsChanged.into();
        }
        self.config
            .edit(|config| config.app_settings.animate_desktop_switch = enabled);
        self.persist_and_reload("desktop switch animation setting");
        StateEvent::SettingsChanged.into()
    }
    /// Set traditional vertical mouse-wheel sensitivity and persist it. The
    /// agent publishes the value to its scroll worker on config reload. An
    /// already-set value writes nothing and is still reported; disk failures
    /// restore the persisted value.
    pub fn commit_vertical_scroll_sensitivity(
        &mut self,
        sensitivity: VerticalScrollSensitivity,
    ) -> StateEvents {
        if self.config.app_settings.vertical_scroll_sensitivity == sensitivity {
            return StateEvent::SettingsChanged.into();
        }
        self.config
            .edit(|config| config.app_settings.vertical_scroll_sensitivity = sensitivity);
        self.persist_and_reload("vertical scroll sensitivity");
        StateEvent::SettingsChanged.into()
    }
    pub fn commit_auto_download_assets(&mut self, enabled: bool) -> StateEvents {
        if self.config.app_settings.auto_download_assets == enabled {
            return StateEvent::SettingsChanged.into();
        }
        self.config
            .edit(|config| config.app_settings.auto_download_assets = enabled);
        self.persist_config("auto-download-assets setting");
        StateEvent::SettingsChanged.into()
    }
    /// Persist the preferred device-asset source. The Settings view requests a
    /// refresh separately when automatic downloads are enabled, so this setter
    /// remains side-effect-free beyond configuration I/O.
    pub fn commit_asset_source(&mut self, source: AssetSourcePreference) -> StateEvents {
        if self.config.app_settings.asset_source == source {
            return StateEvent::SettingsChanged.into();
        }
        self.config
            .edit(|config| config.app_settings.asset_source = source);
        self.persist_config("asset-source setting");
        StateEvent::SettingsChanged.into()
    }
    /// Record the answer to the first-run update-check prompt: enable (or leave
    /// disabled) the check, and mark the prompt as seen so it never reappears.
    /// Persists once.
    pub fn record_update_consent(&mut self, enabled: bool) -> StateEvents {
        self.config.edit(|config| {
            config.app_settings.check_for_updates = enabled;
            config.app_settings.update_prompt_seen = true;
        });
        self.persist_config("update-check consent");
        StateEvent::SettingsChanged.into()
    }
    /// The stored UI-language preference: `Some(code)` for an explicit choice,
    /// `None` for "follow system". Distinct from the *active* locale that
    /// `None` resolves to at startup, so the Settings picker can show "Follow
    /// system" as the selected option.
    #[must_use]
    pub fn language(&self) -> Option<&str> {
        self.config.app_settings.language.as_deref()
    }
    /// Set the UI language (`None` = follow system), persist it, and switch the
    /// process-global locale via [`openlogi_core::locale`]. Emitting the
    /// [`StateEvent::LanguageChanged`] this reports is what repaints open UI.
    /// An already-set value writes nothing and is still reported.
    pub fn commit_language(&mut self, language: Option<String>) -> StateEvents {
        if self.config.app_settings.language == language {
            return StateEvent::SettingsChanged.into();
        }
        self.config
            .edit(|config| config.app_settings.language = language);
        // Reload, not just persist: the agent renders the menu-bar tray in the
        // configured language and relocalizes it on config reload.
        self.persist_and_reload("language setting");
        openlogi_core::locale::activate(self.config.app_settings.language.as_deref());
        StateEvents::from(StateEvent::LanguageChanged).and(StateEvent::SettingsChanged)
    }

    /// Persist whether FluentLogi automatically requests Windows Administrator
    /// privileges (UAC) on startup.
    pub fn commit_always_run_as_admin(&mut self, enabled: bool) -> StateEvents {
        if self.config.app_settings.always_run_as_admin == enabled {
            return StateEvent::SettingsChanged.into();
        }
        self.config
            .edit(|config| config.app_settings.always_run_as_admin = enabled);
        self.persist_config("always run as administrator");
        StateEvent::SettingsChanged.into()
    }

    /// Persist floating status popup placement, display target, opacity, edge
    /// margin, and duration, and notify the agent so transient indicator timers
    /// pick up the updated duration immediately.
    pub fn commit_hud_overlay(
        &mut self,
        hud: openlogi_core::config::HudOverlaySettings,
    ) -> StateEvents {
        let hud = hud.resolved();
        if self.config.app_settings.hud_overlay == hud {
            return StateEvent::SettingsChanged.into();
        }
        self.config
            .edit(|config| config.app_settings.hud_overlay = hud);
        self.persist_and_reload("floating status popup settings");
        StateEvent::SettingsChanged.into()
    }

    /// Trigger a live floating popup preview on screen using the current UI
    /// locale and configured display duration.
    pub fn preview_hud_overlay(&self) {
        let duration_ms = self.config.app_settings.hud_overlay.resolved().duration_ms;
        let _ = self.ipc_commands.send(
            crate::services::ipc::PreviewHudOverlay {
                language: self.config.app_settings.language.clone(),
                duration_ms,
            }
            .into(),
        );
    }

    /// Persist built-in status popup event toggles and reload the agent so
    /// status emitters honor the updated switches immediately.
    pub fn commit_popup_events(&mut self, events: PopupEventSettings) -> StateEvents {
        if self.config.app_settings.popup_events == events {
            return StateEvent::SettingsChanged.into();
        }
        self.config
            .edit(|config| config.app_settings.popup_events = events);
        self.persist_and_reload("popup event settings");
        StateEvent::SettingsChanged.into()
    }

    /// Toggle Advanced Mode custom status popup rules and reload the agent.
    pub fn commit_hud_advanced_mode(&mut self, enabled: bool) -> StateEvents {
        if self.config.app_settings.hud_advanced_mode == enabled {
            return StateEvent::SettingsChanged.into();
        }
        self.config
            .edit(|config| config.app_settings.hud_advanced_mode = enabled);
        self.persist_and_reload("advanced popup mode setting");
        StateEvent::SettingsChanged.into()
    }

    /// Persist the ordered list of Advanced Mode custom popup rules and reload
    /// the agent.
    pub fn commit_hud_custom_rules(&mut self, rules: Vec<CustomPopupRule>) -> StateEvents {
        if self.config.app_settings.hud_custom_rules == rules {
            return StateEvent::SettingsChanged.into();
        }
        self.config
            .edit(|config| config.app_settings.hud_custom_rules = rules);
        self.persist_and_reload("custom popup rules");
        StateEvent::SettingsChanged.into()
    }

    /// Trigger a live preview of one Advanced Mode custom popup rule using a
    /// synthetic sample signal matching the rule's trigger and filter.
    pub fn preview_custom_popup_rule(&self, rule: &CustomPopupRule) {
        let default_duration_ms = self.config.app_settings.hud_overlay.resolved().duration_ms;
        let signal = sample_signal_for_rule(rule);
        let mut preview_rule = rule.clone();
        preview_rule.enabled = true;
        let (title, subtitle, accent, duration_ms, active) = preview_rule
            .evaluate(&signal, default_duration_ms)
            .map_or_else(
                || {
                    (
                        signal.default_title.clone(),
                        signal.subtitle.clone(),
                        rule.accent,
                        default_duration_ms,
                        signal.active.unwrap_or(true),
                    )
                },
                |formatted| {
                    (
                        formatted.title,
                        formatted.subtitle,
                        formatted.accent,
                        formatted.duration_ms,
                        formatted.active,
                    )
                },
            );
        let toast = StatusToastPayload {
            icon: status_toast_icon_for_trigger(rule.trigger),
            active,
            title,
            subtitle,
            accent: StatusToastAccent::from(accent),
        };
        let _ = self.ipc_commands.send(
            crate::services::ipc::PreviewCustomToast {
                toast,
                language: self.config.app_settings.language.clone(),
                duration_ms,
            }
            .into(),
        );
    }

    /// Persist the customized system tray menu layout and left-click action,
    /// reloading the agent so the live tray updates immediately.
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    pub fn commit_tray_menu(&mut self, menu: TrayMenuConfig) -> StateEvents {
        if self.config.app_settings.tray_menu == menu {
            return StateEvent::SettingsChanged.into();
        }
        self.config
            .edit(|config| config.app_settings.tray_menu = menu);
        self.persist_and_reload("tray menu settings");
        StateEvent::SettingsChanged.into()
    }

    /// Open a live preview of the configured Fluent 2 tray flyout at the cursor.
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    pub fn preview_tray_flyout(&self) {
        let _ = self
            .ipc_commands
            .send(crate::services::ipc::PreviewTrayFlyout.into());
    }

    /// Resolve a device's live or saved DPI for the tray mouseover preview card.
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    #[must_use]
    pub(crate) fn tooltip_preview_dpi(
        &self,
        record: &super::devices::DeviceRecord,
    ) -> Option<openlogi_core::hid::Dpi> {
        if !record.capabilities_or_presumed().pointer {
            return None;
        }
        if let Some(super::load::Load::Ready(info)) =
            self.pointer.reads.dpi_load(&record.device_key())
        {
            return Some(info.current);
        }
        record
            .persistent_config_key()
            .and_then(|key| self.config.devices.get(key))
            .and_then(|device| device.effective_dpi(&record.route_key))
    }

    /// Resolve a device's live or saved SmartShift wheel status for the tray
    /// mouseover preview card.
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    #[must_use]
    pub(crate) fn tooltip_preview_wheel(
        &self,
        record: &super::devices::DeviceRecord,
    ) -> Option<openlogi_core::hid::SmartShiftStatus> {
        if !record.capabilities_or_presumed().pointer {
            return None;
        }
        if let Some(super::load::Load::Ready(status)) =
            self.pointer.reads.smartshift_load(&record.device_key())
        {
            return Some(**status);
        }
        record
            .persistent_config_key()
            .and_then(|key| self.config.devices.get(key))
            .and_then(|device| device.effective_smartshift(&record.route_key))
            .map(Into::into)
    }

    /// Resolve the active non-FluentLogi foreground application name for the
    /// tray mouseover preview card.
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    #[must_use]
    pub(crate) fn tooltip_preview_active_app(&self) -> Option<String> {
        self.foreground()
            .recent
            .first()
            .map(|app| app.display_name.clone())
            .or_else(|| {
                let current = self.foreground().current.as_ref()?;
                if openlogi_core::brand::is_openlogi_foreground_id(&current.id) {
                    return None;
                }
                Some(if current.display_name.trim().is_empty() {
                    current.id.clone()
                } else {
                    current.display_name.clone()
                })
            })
    }

    /// Whether Logitech Flow is currently enabled in the agent snapshot.
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    #[must_use]
    pub(crate) fn tooltip_preview_flow_enabled(&self) -> bool {
        self.agent.flow.enabled
    }

    /// Select the persistent mouse or keyboard that receives starter profile
    /// templates: the currently selected compatible device, else the first
    /// persistent mouse, trackball, or keyboard in the device catalog.
    #[must_use]
    pub fn target_profile_device(&self) -> Option<(String, String)> {
        let is_compatible = |kind: DeviceKind| {
            matches!(kind, DeviceKind::Mouse | DeviceKind::Trackball) || kind.is_keyboard_family()
        };
        if let Some(record) = self.current_record()
            && is_compatible(record.kind)
            && let Some(key) = record.persistent_config_key()
        {
            return Some((key.to_owned(), record.display_name.clone()));
        }
        self.devices().iter().find_map(|record| {
            is_compatible(record.kind).then_some(())?;
            let key = record.persistent_config_key()?;
            Some((key.to_owned(), record.display_name.clone()))
        })
    }

    fn target_profile_device_meta(
        &self,
        device_key: &str,
    ) -> (
        Option<DeviceKind>,
        Option<openlogi_core::device::Capabilities>,
    ) {
        if let Some(record) = self
            .devices()
            .iter()
            .find(|r| r.persistent_config_key() == Some(device_key))
        {
            let caps = record.capabilities.or_else(|| {
                self.config
                    .devices
                    .get(device_key)
                    .and_then(|d| d.identity.as_ref().map(|id| id.capabilities))
            });
            return (Some(record.kind), caps);
        }
        let identity = self
            .config
            .devices
            .get(device_key)
            .and_then(|d| d.identity.as_ref());
        (
            identity.map(|id| id.kind),
            identity.map(|id| id.capabilities),
        )
    }

    /// Apply a built-in starter application profile template to the target
    /// persistent device, persist the configuration, and reload the agent.
    pub fn commit_apply_starter_template(
        &mut self,
        template_id: &str,
    ) -> Result<(String, StateEvents), String> {
        let Some((device_key, display_name)) = self.target_profile_device() else {
            return Err(rust_i18n::t!("presets.select_device_first").into_owned());
        };
        let (kind, capabilities) = self.target_profile_device_meta(&device_key);
        let applied = self.config.edit(|config| {
            openlogi_core::config::apply_starter_template_for_device(
                config,
                &device_key,
                template_id,
                kind,
                capabilities,
            )
        });
        if !applied {
            return Err(rust_i18n::t!("presets.unknown_template", id = template_id).into_owned());
        }
        if !self.persist_and_reload("starter profile template") {
            return Err(rust_i18n::t!("presets.save_config_failed").into_owned());
        }
        self.restore_binding_projections();
        self.pointer.dpi = self
            .editing_app_dpi_override()
            .unwrap_or_else(|| self.dpi_for_current());
        let events = StateEvents::from(StateEvent::SettingsChanged)
            .and(self.for_current_device(StateEvent::BindingsChanged))
            .and(self.for_current_device(StateEvent::DpiChanged))
            .and(self.for_current_device(StateEvent::SmartShiftChanged))
            .and(self.for_current_device(StateEvent::CrownChanged));
        Ok((display_name, events))
    }

    /// Whether `app_key` (e.g. `"exe:chrome.exe"`) already has a configured
    /// profile on the target starter-profile device or shared Actions Ring.
    #[must_use]
    pub fn is_starter_app_configured(&self, app_key: &str) -> bool {
        let matches_key = |candidate: &str| candidate.eq_ignore_ascii_case(app_key);
        if let Some((device_key, _)) = self.target_profile_device() {
            if self.config.app_profiles(&device_key).any(matches_key)
                || self.config.has_app_override(&device_key, app_key)
            {
                return true;
            }
            if self
                .config
                .devices
                .get(&device_key)
                .is_some_and(|d| d.action_ring.per_app.keys().any(|k| matches_key(k)))
            {
                return true;
            }
            if self
                .config
                .devices
                .get(&device_key)
                .and_then(|d| d.crown.as_ref())
                .is_some_and(|crown| crown.per_app.keys().any(|k| matches_key(k)))
            {
                return true;
            }
        }
        self.config
            .action_ring
            .per_app
            .keys()
            .any(|k| matches_key(k))
    }

    /// Whether `app_key` already has a per-application layout in the currently
    /// active Actions Ring scope (shared ring or per-device custom ring).
    #[must_use]
    pub fn is_action_ring_starter_app_configured(&self, app_key: &str) -> bool {
        self.current_action_ring()
            .per_app
            .keys()
            .any(|k| k.eq_ignore_ascii_case(app_key))
    }

    /// Apply a built-in starter template directly onto the active Actions Ring
    /// scope (`SHARED_ACTION_RING_SCOPE` or per-device custom ring) without
    /// modifying any device's mouse buttons, DPI, or SmartShift settings.
    #[cfg(test)]
    pub fn commit_apply_starter_template_to_action_ring(
        &mut self,
        template_id: &str,
    ) -> Result<StateEvents, String> {
        let custom_device_key = (!self.editing_shared_action_ring_scope())
            .then(|| {
                self.current_record()
                    .and_then(super::devices::DeviceRecord::persistent_config_key)
                    .map(str::to_owned)
            })
            .flatten();
        let applied = self.config.edit(|config| {
            openlogi_core::config::apply_starter_template_to_action_ring(
                config.target_action_ring_mut(custom_device_key.as_deref()),
                template_id,
            )
        });
        if !applied {
            return Err(rust_i18n::t!("presets.unknown_template", id = template_id).into_owned());
        }
        if !self.persist_and_reload("Actions Ring starter template") {
            return Err(rust_i18n::t!("presets.save_config_failed").into_owned());
        }
        let shared = StateEvent::BindingsChanged(DeviceKey::of_record(
            super::action_ring::SHARED_ACTION_RING_SCOPE,
        ));
        Ok(StateEvents::from(StateEvent::SettingsChanged)
            .and(shared)
            .and(self.for_current_device(StateEvent::BindingsChanged)))
    }

    /// Apply each selected [`openlogi_core::app_discovery::DetectedInstalledApp`]'s
    /// curated Actions Ring layout non-destructively onto the active Actions
    /// Ring scope (`SHARED_ACTION_RING_SCOPE` or custom device ring), working
    /// even when zero hardware devices are paired.
    pub fn commit_apply_detected_starter_apps_to_action_ring(
        &mut self,
        selected: &[openlogi_core::app_discovery::DetectedInstalledApp],
    ) -> Result<(usize, StateEvents), String> {
        use openlogi_core::config::{
            apply_starter_template_to_action_ring, starter_template_ring_layout,
        };

        if selected.is_empty() {
            return Ok((0, StateEvents::none()));
        }
        let custom_device_key = (!self.editing_shared_action_ring_scope())
            .then(|| {
                self.current_record()
                    .and_then(super::devices::DeviceRecord::persistent_config_key)
                    .map(str::to_owned)
            })
            .flatten();
        let mut applied_count = 0usize;
        self.config.edit(|config| {
            let ring = config.target_action_ring_mut(custom_device_key.as_deref());
            for detected in selected {
                let app_key = detected.app_key.trim();
                if app_key.is_empty() {
                    if apply_starter_template_to_action_ring(ring, detected.template_id) {
                        applied_count += 1;
                    }
                } else if let Some(layout) = starter_template_ring_layout(detected.template_id) {
                    ring.per_app.entry(app_key.to_owned()).or_insert(layout);
                    applied_count += 1;
                }
            }
        });
        if applied_count > 0 && !self.persist_and_reload("Actions Ring starter app profiles") {
            return Err(rust_i18n::t!("presets.save_config_failed").into_owned());
        }
        let shared = StateEvent::BindingsChanged(DeviceKey::of_record(
            super::action_ring::SHARED_ACTION_RING_SCOPE,
        ));
        let events = StateEvents::from(StateEvent::SettingsChanged)
            .and(shared)
            .and(self.for_current_device(StateEvent::BindingsChanged));
        Ok((applied_count, events))
    }

    /// Apply each selected [`openlogi_core::app_discovery::DetectedInstalledApp`]'s
    /// curated [`openlogi_core::config::StarterAppTemplate`] non-destructively
    /// onto the target persistent device in one atomic save and agent reload.
    #[expect(
        clippy::too_many_lines,
        reason = "gates per-app ring, Crown tool cycle, button bindings, DPI, and SmartShift by device kind and hardware capabilities"
    )]
    pub fn commit_apply_detected_starter_apps(
        &mut self,
        selected: &[openlogi_core::app_discovery::DetectedInstalledApp],
    ) -> Result<(String, usize, StateEvents), String> {
        use openlogi_core::binding::{Binding, ButtonId};
        use openlogi_core::config::{starter_template_by_id, starter_template_ring_layout};
        use openlogi_core::hid::CrownConfig;

        let Some((device_key, display_name)) = self.target_profile_device() else {
            return Err(rust_i18n::t!("presets.select_device_first").into_owned());
        };
        if selected.is_empty() {
            return Ok((display_name, 0, StateEvents::none()));
        }
        let (kind, capabilities) = self.target_profile_device_meta(&device_key);
        let is_keyboard = kind.is_some_and(DeviceKind::is_keyboard_family);
        let allow_thumbwheel = capabilities.is_none_or(|c| c.thumbwheel);
        let allow_dpi = capabilities.is_none_or(|c| c.pointer);
        let allow_smartshift = capabilities.is_none_or(|c| c.hires_wheel);

        let mut applied_count = 0usize;
        self.config.edit(|config| {
            let supports_crown = capabilities.is_some_and(|c| c.crown)
                || config
                    .devices
                    .get(&device_key)
                    .is_some_and(|d| d.crown.is_some());
            for detected in selected {
                let Some(template) = starter_template_by_id(detected.template_id) else {
                    continue;
                };
                let app_key = detected.app_key.as_str();
                if let Some(layout) = starter_template_ring_layout(template.id) {
                    config
                        .target_action_ring_mut(Some(&device_key))
                        .per_app
                        .entry(app_key.to_owned())
                        .or_insert(layout);
                }
                if is_keyboard {
                    if supports_crown && !template.crown_tools.is_empty() {
                        let crown = config
                            .devices
                            .entry(device_key.clone())
                            .or_default()
                            .crown
                            .get_or_insert_with(CrownConfig::default);
                        let prof = crown.per_app.entry(app_key.to_owned()).or_default();
                        if prof.tool_cycle.is_empty() {
                            prof.tool_cycle = template.crown_tools.to_vec();
                        }
                        if prof.turn_adjust.is_none() {
                            prof.turn_adjust = template.crown_tools.first().cloned();
                        }
                    }
                    applied_count += 1;
                    continue;
                }
                for (button, action) in template.bindings {
                    if !allow_thumbwheel
                        && matches!(
                            button,
                            ButtonId::ThumbwheelScrollUp | ButtonId::ThumbwheelScrollDown
                        )
                    {
                        continue;
                    }
                    let already_bound = config
                        .per_app_overrides(&device_key, app_key)
                        .is_some_and(|m| m.contains_key(button));
                    if !already_bound {
                        config.set_per_app_full_binding(
                            &device_key,
                            app_key,
                            *button,
                            Some(Binding::Single(action.clone())),
                        );
                    }
                }
                if allow_dpi
                    && let Some(dpi) = template.dpi_override
                    && config.per_app_dpi_override(&device_key, app_key).is_none()
                {
                    config.set_per_app_dpi(&device_key, app_key, Some(dpi));
                }
                if allow_smartshift
                    && let Some(smartshift) = template.smartshift_override
                    && config
                        .per_app_smartshift_override(&device_key, app_key)
                        .is_none()
                {
                    config.set_per_app_smartshift(&device_key, app_key, Some(smartshift));
                }
                applied_count += 1;
            }
        });
        if applied_count > 0 && !self.persist_and_reload("detected starter app profiles") {
            return Err(rust_i18n::t!("presets.save_config_failed").into_owned());
        }
        self.restore_binding_projections();
        self.pointer.dpi = self
            .editing_app_dpi_override()
            .unwrap_or_else(|| self.dpi_for_current());
        let events = StateEvents::from(StateEvent::SettingsChanged)
            .and(self.for_current_device(StateEvent::BindingsChanged))
            .and(self.for_current_device(StateEvent::DpiChanged))
            .and(self.for_current_device(StateEvent::SmartShiftChanged))
            .and(self.for_current_device(StateEvent::CrownChanged));
        Ok((display_name, applied_count, events))
    }

    /// Export all configured per-application profiles into a portable bundle.
    #[must_use]
    pub fn export_profile_bundle(&self, app_filter: Option<&str>) -> ProfileBundle {
        self.config.export_profile_bundle(app_filter)
    }

    /// Import a parsed profile bundle into the live configuration, persist it,
    /// and reload the agent.
    pub fn commit_import_profile_bundle(
        &mut self,
        bundle: &ProfileBundle,
        overwrite: bool,
    ) -> Result<(usize, StateEvents), String> {
        let imported = self
            .config
            .edit(|config| config.import_profile_bundle(bundle, overwrite));
        if !self.persist_and_reload("profile import") {
            return Err(rust_i18n::t!("presets.save_config_failed").into_owned());
        }
        self.restore_binding_projections();
        self.pointer.dpi = self
            .editing_app_dpi_override()
            .unwrap_or_else(|| self.dpi_for_current());
        let events = StateEvents::from(StateEvent::SettingsChanged)
            .and(self.for_current_device(StateEvent::BindingsChanged))
            .and(self.for_current_device(StateEvent::DpiChanged))
            .and(self.for_current_device(StateEvent::SmartShiftChanged));
        Ok((imported, events))
    }

    /// Persist configurable 2-tier low/critical battery thresholds, reminder
    /// interval, and full-charge notifications, reloading the agent immediately.
    pub fn commit_battery_alerts(
        &mut self,
        alerts: openlogi_core::config::BatteryAlertSettings,
    ) -> StateEvents {
        let alerts = alerts.resolved();
        if self.config.app_settings.battery_alerts == alerts {
            return StateEvent::SettingsChanged.into();
        }
        self.config
            .edit(|config| config.app_settings.battery_alerts = alerts);
        self.persist_and_reload("battery alert settings");
        StateEvent::SettingsChanged.into()
    }

    /// Trigger a live preview of a Low, Critical, or Fully Charged battery
    /// alert card on screen via the background agent.
    pub fn preview_battery_notice(&self, critical: bool, charged: bool) {
        let _ = self
            .ipc_commands
            .send(crate::services::ipc::PreviewBatteryNotice { critical, charged }.into());
    }

    /// Apply a scanned `Logi Options+` import plan (`Merge` or `Overwrite`),
    /// taking an automatic pre-import rollback snapshot first when backed by a
    /// disk config file, persisting `config.toml`, and reloading the agent.
    pub fn commit_apply_options_plus_import(
        &mut self,
        plan: &openlogi_core::options_plus_import::OptionsPlusImportPlan,
        overwrite: bool,
    ) -> Result<(usize, StateEvents), String> {
        if self.config.should_reload_agent() {
            let _ = openlogi_core::system_backup::create_auto_rollback_snapshot(
                openlogi_core::system_backup::AutoSnapshotReason::PreOptionsPlusImport,
            );
        }
        let applied = self
            .config
            .edit(|config| plan.apply_to_config(config, overwrite));
        if !self.persist_and_reload("Logi Options+ profile import") {
            return Err(rust_i18n::t!("presets.save_config_failed").into_owned());
        }
        self.restore_binding_projections();
        self.pointer.dpi = self
            .editing_app_dpi_override()
            .unwrap_or_else(|| self.dpi_for_current());
        self.refresh_smart_action_status();
        let events = StateEvents::from(StateEvent::SettingsChanged)
            .and(StateEvent::SmartActionsChanged)
            .and(self.for_current_device(StateEvent::BindingsChanged))
            .and(self.for_current_device(StateEvent::CrownChanged))
            .and(self.for_current_device(StateEvent::TouchpadChanged))
            .and(self.for_current_device(StateEvent::DpiChanged))
            .and(self.for_current_device(StateEvent::SmartShiftChanged));
        Ok((applied, events))
    }

    /// Clone a read-only snapshot of the current in-memory [`Config`] for
    /// dry-run migration planners (`Logitech Options` / `Logi Options+`).
    #[must_use]
    pub fn config_snapshot(&self) -> openlogi_core::config::Config {
        (*self.config).clone()
    }

    /// Apply a scanned legacy `Logitech Options` XML import plan (`Merge` or
    /// `Overwrite`), taking an automatic pre-import rollback snapshot first
    /// when backed by a disk config file, persisting `config.toml`, and
    /// reloading the agent.
    pub fn commit_apply_legacy_options_import(
        &mut self,
        plan: &openlogi_core::legacy_options_import::LegacyOptionsImportPlan,
        overwrite: bool,
    ) -> Result<(usize, StateEvents), String> {
        if self.config.should_reload_agent() {
            let _ = openlogi_core::system_backup::create_auto_rollback_snapshot(
                openlogi_core::system_backup::AutoSnapshotReason::PreLegacyOptionsImport,
            );
        }
        let applied = self
            .config
            .edit(|config| plan.apply_to_config(config, overwrite));
        if !self.persist_and_reload("Logitech Options (legacy) profile import") {
            return Err(rust_i18n::t!("presets.save_config_failed").into_owned());
        }
        self.restore_binding_projections();
        self.pointer.dpi = self
            .editing_app_dpi_override()
            .unwrap_or_else(|| self.dpi_for_current());
        let events = StateEvents::from(StateEvent::SettingsChanged)
            .and(self.for_current_device(StateEvent::BindingsChanged))
            .and(self.for_current_device(StateEvent::CrownChanged))
            .and(self.for_current_device(StateEvent::TouchpadChanged))
            .and(self.for_current_device(StateEvent::DpiChanged))
            .and(self.for_current_device(StateEvent::SmartShiftChanged))
            .and(self.for_current_device(StateEvent::DeviceConfigChanged));
        Ok((applied, events))
    }

    /// Reload in-memory `ConfigState`, locale, projections, and the background
    /// agent right after [`openlogi_core::system_backup::restore_system_backup`]
    /// replaces `config.toml` and user assets on disk.
    pub fn reload_after_backup_restore(&mut self) -> Result<StateEvents, String> {
        let Ok(events) = self.reconcile_external_config() else {
            return Err(rust_i18n::t!("presets.save_config_failed").into_owned());
        };
        openlogi_core::locale::reload_external_catalogs();
        openlogi_core::locale::activate(self.config.app_settings.language.as_deref());
        if self.config.should_reload_agent() {
            self.send_ipc(crate::services::ipc::LoadConfig);
        }
        self.refresh_smart_action_status();
        Ok(events
            .and(StateEvent::LanguageChanged)
            .and(StateEvent::FlowChanged)
            .and(StateEvent::InventoryChanged))
    }
}

const fn status_toast_icon_for_trigger(trigger: PopupTriggerKind) -> StatusToastIcon {
    match trigger {
        PopupTriggerKind::SmoothScrollChanged => StatusToastIcon::SmoothScroll,
        PopupTriggerKind::LockKeyChanged | PopupTriggerKind::FnLockChanged => {
            StatusToastIcon::LockKey
        }
        PopupTriggerKind::BacklightChanged => StatusToastIcon::Backlight,
        PopupTriggerKind::DpiChanged => StatusToastIcon::Dpi,
        PopupTriggerKind::WheelModeChanged => StatusToastIcon::WheelMode,
        PopupTriggerKind::BatteryStateChanged => StatusToastIcon::Battery,
        PopupTriggerKind::DeviceConnectionChanged => StatusToastIcon::Device,
        PopupTriggerKind::ActiveAppChanged => StatusToastIcon::Profile,
        PopupTriggerKind::HostOrFlowChanged => StatusToastIcon::HostSwitch,
        PopupTriggerKind::KeypadPageChanged => StatusToastIcon::Bell,
        PopupTriggerKind::MicMuteChanged => StatusToastIcon::Microphone,
    }
}

fn sample_signal_for_rule(rule: &CustomPopupRule) -> PopupSignalContext {
    let active = !matches!(rule.state_filter, PopupStateFilter::Disabled);
    let custom_target = rule
        .target_filter
        .as_deref()
        .map(str::trim)
        .filter(|filter| !filter.is_empty())
        .map(ToOwned::to_owned);
    let device = custom_target
        .clone()
        .unwrap_or_else(|| "MX Master 3S".to_owned());
    let app = custom_target.unwrap_or_else(|| "firefox.exe".to_owned());
    let (state_label, value, default_title) =
        sample_trigger_copy(rule.trigger, active, &device, &app);
    PopupSignalContext {
        trigger: rule.trigger,
        active: Some(active),
        state_label,
        device: Some(device),
        app: Some(app),
        value,
        default_title,
        subtitle: None,
    }
}

fn sample_trigger_copy(
    trigger: PopupTriggerKind,
    active: bool,
    device: &str,
    app: &str,
) -> (String, Option<String>, String) {
    let on_off = if active { "On" } else { "Off" };
    match trigger {
        PopupTriggerKind::SmoothScrollChanged => (
            on_off.to_owned(),
            None,
            format!("Smooth scrolling: {on_off}"),
        ),
        PopupTriggerKind::LockKeyChanged => {
            (on_off.to_owned(), None, format!("Caps Lock {on_off}"))
        }
        PopupTriggerKind::BacklightChanged => (
            on_off.to_owned(),
            Some("60%".to_owned()),
            "Backlight: 60%".to_owned(),
        ),
        PopupTriggerKind::DpiChanged => (
            on_off.to_owned(),
            Some("1600 DPI".to_owned()),
            format!("{device}: 1600 DPI"),
        ),
        PopupTriggerKind::WheelModeChanged => {
            let mode = if active { "Free spin" } else { "Ratchet" };
            (
                mode.to_owned(),
                Some(mode.to_owned()),
                format!("Wheel mode: {mode}"),
            )
        }
        PopupTriggerKind::BatteryStateChanged => (
            if active { "Charging" } else { "Low" }.to_owned(),
            Some("15%".to_owned()),
            format!("{device}: Low battery (15%)"),
        ),
        PopupTriggerKind::DeviceConnectionChanged => {
            let state = if active { "Connected" } else { "Disconnected" };
            (state.to_owned(), None, format!("{device}: {state}"))
        }
        PopupTriggerKind::ActiveAppChanged => (
            if active { "Active" } else { "Default" }.to_owned(),
            Some(app.to_owned()),
            format!("Profile: {app}"),
        ),
        PopupTriggerKind::HostOrFlowChanged => (
            "Host 2".to_owned(),
            Some("Host 2".to_owned()),
            format!("{device}: Host 2"),
        ),
        PopupTriggerKind::KeypadPageChanged => (
            "Page 2/3".to_owned(),
            Some("Page 2/3".to_owned()),
            format!("{device}: Page 2 of 3"),
        ),
        PopupTriggerKind::MicMuteChanged => {
            let state = if active { "Muted" } else { "Unmuted" };
            (
                state.to_owned(),
                Some(state.to_owned()),
                format!("Microphone: {state}"),
            )
        }
        PopupTriggerKind::FnLockChanged => (
            on_off.to_owned(),
            Some(on_off.to_owned()),
            format!("Fn Lock {on_off}"),
        ),
    }
}
