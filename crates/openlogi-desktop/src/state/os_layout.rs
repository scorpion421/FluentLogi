//! Keeping a multi-platform keyboard on the host OS's key layout (HID++
//! `0x4531`), the "keep keyboard in OS layout" setting of Logi Options+, and
//! live mismatch detection (`read_os_layout` / `sync_os_layout_to_host`).

use std::collections::{BTreeMap, BTreeSet};

use openlogi_core::hid::{DeviceRoute, HostOsPlatform, OsLayoutState, WriteError};
use tracing::debug;

use super::device_key::DeviceKey;
use super::events::StateEvents;
use super::load::{Load, OsLayoutLoad};
use super::{AppState, StateEvent};
use crate::services::ipc::{ReadOsLayout, SyncOsLayoutToHost};
use crate::state::devices::DeviceRecord;

#[derive(Debug, Default)]
pub(super) struct OsLayoutUiState {
    loads: BTreeMap<DeviceKey, OsLayoutLoad>,
    routes: BTreeMap<DeviceKey, DeviceRoute>,
    in_flight: BTreeMap<DeviceKey, DeviceRoute>,
    sync_pending: BTreeSet<DeviceKey>,
}

impl OsLayoutUiState {
    /// Drop cached `0x4531` OS-layout state for devices no longer in the gallery.
    pub(super) fn retain_present(&mut self, mut keep: impl FnMut(&str) -> bool) {
        self.loads.retain(|key, _| keep(key.as_str()));
        self.routes.retain(|key, _| keep(key.as_str()));
        self.in_flight.retain(|key, _| keep(key.as_str()));
        self.sync_pending.retain(|key| keep(key.as_str()));
    }
}

impl AppState {
    /// Whether the active keyboard lets software set its key layout.
    #[must_use]
    pub fn current_os_layout_supported(&self) -> bool {
        self.current_record()
            .and_then(|record| record.capabilities)
            .is_some_and(|capabilities| capabilities.os_layout)
    }

    /// Cached `0x4531` OS-layout reading for the active keyboard.
    #[cfg(test)]
    #[must_use]
    pub fn current_os_layout_load(&self) -> OsLayoutLoad {
        self.current_record()
            .and_then(|record| self.os_layout.loads.get(&record.device_key()))
            .cloned()
            .unwrap_or_default()
    }

    /// Whether a `SyncOsLayoutToHost` write is currently in flight for the active keyboard.
    #[must_use]
    pub fn current_os_layout_sync_in_flight(&self) -> bool {
        self.current_record()
            .is_some_and(|record| self.os_layout.sync_pending.contains(&record.device_key()))
    }

    /// Live `0x4531` OS-layout mismatch state when the active online keyboard is
    /// settable and currently running a known non-host OS layout (e.g. `macOS` on Windows).
    #[must_use]
    pub fn current_os_layout_mismatch(&self) -> Option<OsLayoutState> {
        let record = self.current_record()?;
        if !record.is_online() || !self.current_os_layout_supported() {
            return None;
        }
        let Load::Ready(state) = self.os_layout.loads.get(&record.device_key())? else {
            return None;
        };
        (!state.matches_host && state.settable && state.active_platform != HostOsPlatform::Unknown)
            .then_some(*state)
    }

    /// Start a `ReadOsLayout` query when the selected keyboard is online and
    /// advertises `capabilities.os_layout`.
    pub(crate) fn request_current_os_layout(&mut self) {
        let Some((key, route)) = self
            .current_record()
            .filter(|record| {
                record.is_online() && record.capabilities.is_some_and(|caps| caps.os_layout)
            })
            .and_then(|record| Some((record.device_key(), record.route.clone()?)))
        else {
            return;
        };
        if self.os_layout.in_flight.get(&key) == Some(&route) {
            return;
        }
        let needs_read = match self.os_layout.loads.get(&key) {
            None | Some(Load::Unknown | Load::Failed(_)) => {
                self.os_layout.loads.insert(key.clone(), Load::Loading);
                true
            }
            Some(Load::Ready(_)) => self.os_layout.routes.get(&key) != Some(&route),
            Some(Load::Loading | Load::Unsupported(_)) => false,
        };
        if needs_read {
            self.os_layout.in_flight.insert(key.clone(), route.clone());
            self.send_ipc(ReadOsLayout { key, route });
        }
    }

    /// Switch the active online `0x4531` keyboard to the host OS layout (`Windows`).
    pub fn sync_current_os_layout_to_host(&mut self) -> StateEvents {
        let Some((key, route)) = self
            .current_record()
            .filter(|record| {
                record.is_online() && record.capabilities.is_some_and(|caps| caps.os_layout)
            })
            .and_then(|record| Some((record.device_key(), record.route.clone()?)))
        else {
            return StateEvents::none();
        };
        if self.os_layout.sync_pending.contains(&key) {
            return StateEvents::none();
        }
        self.os_layout.sync_pending.insert(key.clone());
        self.os_layout.in_flight.insert(key.clone(), route.clone());
        self.send_ipc(SyncOsLayoutToHost {
            key: key.clone(),
            route,
        });
        StateEvent::DeviceConfigChanged(key).into()
    }

    /// Apply a `ReadOsLayout` or `SyncOsLayoutToHost` reply from the agent.
    pub fn apply_os_layout_loaded(
        &mut self,
        key: &DeviceKey,
        route: &DeviceRoute,
        result: Result<OsLayoutState, WriteError>,
    ) -> StateEvents {
        if self.os_layout.in_flight.get(key) == Some(route) {
            self.os_layout.in_flight.remove(key);
        }
        let was_sync = self.os_layout.sync_pending.remove(key);
        let moved_to_other_route = self
            .devices()
            .iter()
            .find(|record| record.device_key() == *key)
            .and_then(|record| record.route.as_ref())
            .is_some_and(|active_route| active_route != route);
        if moved_to_other_route {
            debug!(key = %key, "dropping OS layout answer from superseded route");
            return if was_sync {
                StateEvent::DeviceConfigChanged(key.clone()).into()
            } else {
                StateEvents::none()
            };
        }

        match result {
            Ok(state) => {
                self.os_layout.routes.insert(key.clone(), route.clone());
                self.os_layout.loads.insert(key.clone(), Load::Ready(state));
                StateEvent::DeviceConfigChanged(key.clone()).into()
            }
            Err(WriteError::FeatureUnsupported { feature_hex }) => {
                self.os_layout.loads.insert(
                    key.clone(),
                    Load::Unsupported(format!("{feature_hex:#06x}")),
                );
                StateEvent::DeviceConfigChanged(key.clone()).into()
            }
            Err(error) => {
                if !was_sync && matches!(self.os_layout.loads.get(key), Some(Load::Ready(_))) {
                    debug!(%error, key = %key, "OS layout refresh failed - keeping previous reading");
                    return StateEvents::none();
                }
                self.os_layout
                    .loads
                    .insert(key.clone(), Load::Failed(error.to_string()));
                StateEvent::DeviceConfigChanged(key.clone()).into()
            }
        }
    }

    /// Whether the agent keeps the active keyboard on the host OS's layout:
    /// on unless the user turned it off, as in Logi Options+.
    #[must_use]
    pub fn current_keep_os_layout(&self) -> bool {
        self.current_record()
            .and_then(DeviceRecord::persistent_config_key)
            .is_none_or(|key| self.config.keep_os_layout(key))
    }

    /// Invalidate cached `0x4531` OS-layout state for `key` so the next
    /// selection or inventory refresh re-queries the device.
    pub(super) fn invalidate_os_layout(&mut self, key: &DeviceKey) {
        self.os_layout.loads.remove(key);
        self.os_layout.routes.remove(key);
        self.os_layout.in_flight.remove(key);
        self.os_layout.sync_pending.remove(key);
    }

    /// Persist whether the agent keeps the active keyboard on the host OS's
    /// layout, and reload the agent, which sets the layout when the setting
    /// turns on. No-op when no device is selected, the keyboard does not let
    /// software set its layout, or it has no persistent key.
    pub fn commit_keep_os_layout(&mut self, keep: bool) -> StateEvents {
        let events = self.for_current_device(StateEvent::DeviceConfigChanged);
        if !self.current_os_layout_supported() {
            debug!("active device cannot have its key layout set");
            return events;
        }
        let device_key = self.current_record().map(DeviceRecord::device_key);
        let Some(key) = self
            .current_record()
            .and_then(DeviceRecord::persistent_config_key)
            .map(str::to_string)
        else {
            debug!("no persistent device key - keep-OS-layout change ignored");
            return events;
        };
        self.config
            .edit(|config| config.set_keep_os_layout(&key, keep));
        self.persist_and_reload("keep OS layout");
        if let Some(device_key) = device_key {
            let should_refresh = keep || self.os_layout.loads.contains_key(&device_key);
            self.invalidate_os_layout(&device_key);
            if should_refresh {
                self.request_current_os_layout();
            }
        }
        events
    }
}
