//! AppState read/write and persistence methods for HID++ `0x4600 Crown` and
//! `0x6501` / `0x6100 Touchpad` device tabs.

use gpui::Context;
use openlogi_core::hid::{
    CrownAppProfile, CrownConfig, CrownState, DeviceRoute, TouchpadConfig, TouchpadState,
    WriteError,
};

use super::device_key::DeviceKey;
use super::events::StateEvents;
use super::load::{CrownLoad, TouchpadLoad};
use super::{AppState, StateEvent};

impl AppState {
    /// Subscribe to the selected device's `0x4600 Crown` read when supported.
    pub(crate) fn load_current_crown(&mut self, cx: &mut Context<Self>) {
        let Some(record) = self.current_record() else {
            return;
        };
        if !record.capabilities_or_presumed().crown {
            return;
        }
        self.refresh_crown_plugin_server_status();
        let Some(route) = record.route.clone() else {
            return;
        };
        let key = record.device_key();
        let commands = self.ipc_commands.clone();
        self.pointer.reads.ensure_crown(key, route, commands, cx);
    }

    /// Cached runtime status of the opt-in localhost Logi Craft SDK WebSocket server.
    #[must_use]
    pub fn crown_plugin_server_status(&self) -> &openlogi_ipc::CrownPluginServerStatus {
        &self.crown_plugin_server_status
    }

    /// Request an immediate status refresh for the localhost Logi Craft SDK WebSocket server.
    pub fn refresh_crown_plugin_server_status(&self) {
        let _ = self.send_ipc(crate::services::ipc::QueryCrownPluginServerStatus);
    }

    /// Store the latest runtime status of the localhost Logi Craft SDK WebSocket server.
    pub(crate) fn apply_crown_plugin_server_status(
        &mut self,
        status: openlogi_ipc::CrownPluginServerStatus,
    ) -> StateEvents {
        if self.crown_plugin_server_status == status {
            return StateEvents::none();
        }
        self.crown_plugin_server_status = status;
        self.for_current_device(StateEvent::CrownChanged)
    }

    /// Subscribe to the selected device's `0x6501` / `0x6100 Touchpad` read when supported.
    pub(crate) fn load_current_touchpad(&mut self, cx: &mut Context<Self>) {
        let Some(record) = self.current_record() else {
            return;
        };
        if !record.capabilities_or_presumed().touchpad {
            return;
        }
        let Some(route) = record.route.clone() else {
            return;
        };
        let key = record.device_key();
        let commands = self.ipc_commands.clone();
        self.pointer.reads.ensure_touchpad(key, route, commands, cx);
    }

    /// Live `0x4600 Crown` hardware read for the selected device.
    #[must_use]
    pub fn current_crown_load(&self) -> Option<&CrownLoad> {
        let key = self.current_record()?.device_key();
        self.pointer.reads.crown_load(&key)
    }

    /// Saved [`CrownConfig`] for the selected persistent device.
    #[must_use]
    pub fn current_crown_config(&self) -> CrownConfig {
        self.current_record()
            .and_then(|r| r.persistent_config_key())
            .and_then(|key| self.config.devices.get(key))
            .and_then(|dev| dev.crown.clone())
            .unwrap_or_default()
    }

    /// Active per-application profile key selected in the Crown tab (`None` = Default).
    #[must_use]
    pub fn editing_crown_app(&self) -> Option<&str> {
        let key = self.current_record()?.persistent_config_key()?;
        self.crown_editing_apps.get(key).map(String::as_str)
    }

    /// Switch the per-application profile edited in the Crown tab (`None` = Default).
    pub fn set_editing_crown_app(&mut self, app: Option<String>) -> StateEvents {
        let Some(dev_key) = self
            .current_record()
            .and_then(|r| r.persistent_config_key())
            .map(str::to_owned)
        else {
            return StateEvents::none();
        };
        match app {
            Some(app_id) if !app_id.trim().is_empty() => {
                self.crown_editing_apps.insert(dev_key, app_id);
            }
            _ => {
                self.crown_editing_apps.remove(&dev_key);
            }
        }
        self.for_current_device(StateEvent::CrownChanged)
    }

    /// Add an application profile entry to the selected device's Crown configuration
    /// and switch the Crown editor onto it.
    pub fn commit_add_crown_app_profile(&mut self, app: &str) -> StateEvents {
        let trimmed = app.trim().to_owned();
        if trimmed.is_empty() {
            return StateEvents::none();
        }
        let mut cfg = self.current_crown_config();
        cfg.per_app.entry(trimmed.clone()).or_default();
        let events = self.commit_crown_config(&cfg);
        events.and(self.set_editing_crown_app(Some(trimmed)))
    }

    /// Remove an application profile override from the selected device's Crown configuration.
    pub fn commit_remove_crown_app_profile(&mut self, app: &str) -> StateEvents {
        let mut cfg = self.current_crown_config();
        cfg.per_app.remove(app);
        let clear_sel = if self.editing_crown_app() == Some(app) {
            self.set_editing_crown_app(None)
        } else {
            StateEvents::none()
        };
        self.commit_crown_config(&cfg).and(clear_sel)
    }

    /// Persist `crown` on the selected device and reload the background agent.
    pub fn commit_crown_config(&mut self, crown: &CrownConfig) -> StateEvents {
        let Some(record) = self.current_record() else {
            return StateEvents::none();
        };
        let Some(config_key) = record.persistent_config_key().map(str::to_owned) else {
            return StateEvents::none();
        };
        let device_key = record.device_key();
        let route = record.route.clone();
        let stored = if crown.is_default() && crown.per_app.is_empty() {
            None
        } else {
            Some(crown.clone())
        };
        let prev = self
            .config
            .devices
            .get(&config_key)
            .and_then(|d| d.crown.clone());
        if prev == stored {
            return StateEvent::CrownChanged(device_key).into();
        }
        let mode_changed = prev.as_ref().map(|c| c.tactile_mode) != Some(crown.tactile_mode);
        let plugin_ws_changed = prev
            .as_ref()
            .is_some_and(|c| c.enable_plugin_websocket)
            != crown.enable_plugin_websocket;
        self.config.edit(|config| {
            let entry = config.devices.entry(config_key).or_default();
            entry.crown = stored;
        });
        if self.persist_and_reload("Crown configuration") {
            if mode_changed && let Some(route) = route {
                self.send_ipc(crate::services::ipc::SetCrownMode {
                    key: device_key.clone(),
                    route,
                    mode: crown.tactile_mode,
                });
            }
            if plugin_ws_changed {
                self.refresh_crown_plugin_server_status();
            }
        }
        StateEvent::CrownChanged(device_key).into()
    }

    /// Update a per-application Crown override on the selected device.
    pub fn commit_crown_app_override(
        &mut self,
        app: &str,
        mutate: impl FnOnce(&mut CrownAppProfile),
    ) -> StateEvents {
        let mut cfg = self.current_crown_config();
        let profile = cfg.per_app.entry(app.to_owned()).or_default();
        mutate(profile);
        self.commit_crown_config(&cfg)
    }

    /// Reset the selected device's Crown configuration to factory defaults.
    pub fn commit_reset_crown(&mut self) -> StateEvents {
        let clear = self.set_editing_crown_app(None);
        self.commit_crown_config(&CrownConfig::default()).and(clear)
    }

    /// Apply the agent's read-back from [`crate::services::ipc::SetCrownMode`].
    pub(crate) fn apply_crown_written(
        &mut self,
        key: &DeviceKey,
        _route: &DeviceRoute,
        result: &Result<CrownState, WriteError>,
    ) -> StateEvents {
        match result {
            Ok(state) => self.pointer.reads.set_crown_ready(key, *state),
            Err(_) => self.pointer.reads.refresh_crown(key),
        }
        StateEvent::CrownChanged(key.clone()).into()
    }

    /// Live `0x6501` / `0x6100 Touchpad` hardware read for the selected device.
    #[must_use]
    pub fn current_touchpad_load(&self) -> Option<&TouchpadLoad> {
        let key = self.current_record()?.device_key();
        self.pointer.reads.touchpad_load(&key)
    }

    /// Saved [`TouchpadConfig`] for the selected persistent device.
    #[must_use]
    pub fn current_touchpad_config(&self) -> TouchpadConfig {
        self.current_record()
            .and_then(|r| r.persistent_config_key())
            .and_then(|key| self.config.devices.get(key))
            .and_then(|dev| dev.touchpad.clone())
            .unwrap_or_default()
            .clamped()
    }

    /// Persist `touchpad` on the selected device, write `0x6501` enable flags
    /// live to the hardware, and reload the agent.
    pub fn commit_touchpad_config(&mut self, touchpad: &TouchpadConfig) -> StateEvents {
        let touchpad = touchpad.clone().clamped();
        let Some(record) = self.current_record() else {
            return StateEvents::none();
        };
        let Some(config_key) = record.persistent_config_key().map(str::to_owned) else {
            return StateEvents::none();
        };
        let device_key = record.device_key();
        let route = record.route.clone();
        let stored = (!touchpad.is_default()).then(|| touchpad.clone());
        let prev = self
            .config
            .devices
            .get(&config_key)
            .and_then(|d| d.touchpad.clone());
        if prev == stored {
            return StateEvent::TouchpadChanged(device_key).into();
        }
        self.config.edit(|config| {
            let entry = config.devices.entry(config_key).or_default();
            entry.touchpad = stored;
        });
        if self.persist_and_reload("Touchpad configuration")
            && let Some(route) = route
        {
            self.send_ipc(crate::services::ipc::SetTouchpad {
                key: device_key.clone(),
                route,
                config: touchpad,
            });
        }
        StateEvent::TouchpadChanged(device_key).into()
    }

    /// Reset the selected device's Touchpad settings to factory defaults (`0x6501` too).
    pub fn commit_reset_touchpad(&mut self) -> StateEvents {
        let Some(record) = self.current_record() else {
            return StateEvents::none();
        };
        let device_key = record.device_key();
        let route = record.route.clone();
        let defaults = TouchpadConfig::default();
        if let Some(config_key) = record.persistent_config_key().map(str::to_owned) {
            self.config.edit(|config| {
                if let Some(entry) = config.devices.get_mut(&config_key) {
                    entry.touchpad = None;
                }
            });
            self.persist_and_reload("reset Touchpad configuration");
        }
        if let Some(route) = route {
            self.send_ipc(crate::services::ipc::SetTouchpad {
                key: device_key.clone(),
                route,
                config: defaults,
            });
        }
        StateEvent::TouchpadChanged(device_key).into()
    }

    /// Apply the agent's read-back from [`crate::services::ipc::SetTouchpad`].
    pub(crate) fn apply_touchpad_written(
        &mut self,
        key: &DeviceKey,
        _route: &DeviceRoute,
        result: &Result<TouchpadState, WriteError>,
    ) -> StateEvents {
        match result {
            Ok(state) => self.pointer.reads.set_touchpad_ready(key, *state),
            Err(_) => self.pointer.reads.refresh_touchpad(key),
        }
        StateEvent::TouchpadChanged(key.clone()).into()
    }
}
