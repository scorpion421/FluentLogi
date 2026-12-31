//! Solar keyboard dashboard (`0x4301`), primary mouse button swap (`0x2001` /
//! `0x2005` / `HID++ 1.0` `0x01`), and keyboard `Fn` `DuoLink` (`MX-Shift`)
//! state management.

use std::collections::{BTreeMap, BTreeSet};

use openlogi_core::hid::{DeviceRoute, SolarDashboardStatus, WriteError};
use tracing::{debug, warn};

use super::device_key::DeviceKey;
use super::devices::DeviceRecord;
use super::events::StateEvents;
use super::load::{Load, SolarStatusLoad};
use super::{AppState, StateEvent};
use crate::services::ipc::{ReadSolarStatus, SetButtonSwap, TriggerSolarLightCheck};

#[derive(Debug, Default)]
pub(super) struct SolarUiState {
    loads: BTreeMap<DeviceKey, SolarStatusLoad>,
    routes: BTreeMap<DeviceKey, DeviceRoute>,
    in_flight: BTreeMap<DeviceKey, DeviceRoute>,
    check_pending: BTreeSet<DeviceKey>,
}

impl AppState {
    /// Cached ambient-light and solar charge reading for the active device.
    #[must_use]
    pub fn current_solar_status_load(&self) -> SolarStatusLoad {
        self.current_record()
            .and_then(|record| self.solar.loads.get(&record.device_key()))
            .cloned()
            .unwrap_or_default()
    }

    /// Whether an explicit `TriggerSolarLightCheck` measurement is in flight
    /// for the active device.
    #[must_use]
    pub fn current_solar_check_in_flight(&self) -> bool {
        self.current_record()
            .is_some_and(|record| self.solar.check_pending.contains(&record.device_key()))
    }

    /// Start an initial `ReadSolarStatus` query when the selected device is
    /// online and advertises `caps.solar_dashboard`.
    pub(crate) fn request_current_solar_status(&mut self) {
        let Some((key, route)) = self
            .current_record()
            .filter(|record| {
                record.is_online()
                    && record
                        .capabilities
                        .is_some_and(|caps| caps.solar_dashboard)
            })
            .and_then(|record| Some((record.device_key(), record.route.clone()?)))
        else {
            return;
        };
        if self.solar.in_flight.get(&key) == Some(&route) {
            return;
        }
        let needs_read = match self.solar.loads.get(&key) {
            None | Some(Load::Unknown) => {
                self.solar.loads.insert(key.clone(), Load::Loading);
                true
            }
            Some(Load::Ready(_)) => self.solar.routes.get(&key) != Some(&route),
            Some(Load::Loading | Load::Failed(_) | Load::Unsupported(_)) => false,
        };
        if needs_read {
            self.solar.in_flight.insert(key.clone(), route.clone());
            self.send_ipc(ReadSolarStatus { key, route });
        }
    }

    /// Refresh the active solar keyboard's ambient lux reading in the background.
    pub fn refresh_current_solar_status(&mut self) -> StateEvents {
        let Some((key, route)) = self
            .current_record()
            .filter(|record| {
                record.is_online()
                    && record
                        .capabilities
                        .is_some_and(|caps| caps.solar_dashboard)
            })
            .and_then(|record| Some((record.device_key(), record.route.clone()?)))
        else {
            return StateEvents::none();
        };
        if matches!(self.solar.loads.get(&key), Some(Load::Unsupported(_)))
            || self.solar.in_flight.get(&key) == Some(&route)
        {
            return StateEvents::none();
        }
        let mut events = StateEvents::none();
        if matches!(
            self.solar.loads.get(&key),
            None | Some(Load::Unknown | Load::Failed(_))
        ) {
            self.solar.loads.insert(key.clone(), Load::Loading);
            events = StateEvent::SolarStatusChanged(key.clone()).into();
        }
        self.solar.in_flight.insert(key.clone(), route.clone());
        self.send_ipc(ReadSolarStatus { key, route });
        events
    }

    /// Trigger an immediate ambient light measurement (`0x4301`) on the active
    /// solar keyboard.
    pub fn trigger_current_solar_light_check(&mut self) -> StateEvents {
        let Some((key, route)) = self
            .current_record()
            .filter(|record| {
                record.is_online()
                    && record
                        .capabilities
                        .is_some_and(|caps| caps.solar_dashboard)
            })
            .and_then(|record| Some((record.device_key(), record.route.clone()?)))
        else {
            return StateEvents::none();
        };
        if self.solar.check_pending.contains(&key) {
            return StateEvents::none();
        }
        self.solar.check_pending.insert(key.clone());
        self.solar.in_flight.insert(key.clone(), route.clone());
        self.send_ipc(TriggerSolarLightCheck {
            key: key.clone(),
            route,
        });
        StateEvent::SolarStatusChanged(key).into()
    }

    /// Apply a `ReadSolarStatus` or `TriggerSolarLightCheck` reply from the agent.
    pub fn apply_solar_status_loaded(
        &mut self,
        key: &DeviceKey,
        route: &DeviceRoute,
        result: Result<SolarDashboardStatus, WriteError>,
    ) -> StateEvents {
        if self.solar.in_flight.get(key) == Some(route) {
            self.solar.in_flight.remove(key);
        }
        let was_check = self.solar.check_pending.remove(key);
        let moved_to_other_route = self
            .devices()
            .iter()
            .find(|record| record.device_key() == *key)
            .and_then(|record| record.route.as_ref())
            .is_some_and(|active_route| active_route != route);
        if moved_to_other_route {
            debug!(key = %key, "dropping solar status answer from superseded route");
            return if was_check {
                StateEvent::SolarStatusChanged(key.clone()).into()
            } else {
                StateEvents::none()
            };
        }

        match result {
            Ok(status) => {
                self.solar.routes.insert(key.clone(), route.clone());
                self.solar.loads.insert(key.clone(), Load::Ready(status));
                StateEvent::SolarStatusChanged(key.clone()).into()
            }
            Err(WriteError::FeatureUnsupported { feature_hex }) => {
                self.solar.loads.insert(
                    key.clone(),
                    Load::Unsupported(format!("{feature_hex:#06x}")),
                );
                StateEvent::SolarStatusChanged(key.clone()).into()
            }
            Err(error) => {
                if !was_check && matches!(self.solar.loads.get(key), Some(Load::Ready(_))) {
                    debug!(%error, key = %key, "solar status refresh failed - keeping previous reading");
                    return StateEvents::none();
                }
                self.solar
                    .loads
                    .insert(key.clone(), Load::Failed(error.to_string()));
                StateEvent::SolarStatusChanged(key.clone()).into()
            }
        }
    }

    /// Whether the active mouse or trackball swaps primary left and right buttons.
    #[must_use]
    pub fn current_swap_left_right(&self) -> bool {
        self.current_record()
            .and_then(DeviceRecord::persistent_config_key)
            .is_some_and(|key| self.config.swap_left_right(key))
    }

    /// Persist primary left/right mouse button swap (`false` = Left, `true` = Right),
    /// reload the background agent, and write hardware button swap when online.
    pub fn commit_swap_left_right(&mut self, swapped: bool) -> StateEvents {
        let events = self.for_current_device(StateEvent::DeviceConfigChanged);
        let Some(record) = self.current_record() else {
            return events;
        };
        let device_key = record.device_key();
        let persistent_key = record.persistent_config_key().map(str::to_string);
        let online_hw_swap = record.is_online()
            && record.capabilities_or_presumed().button_swap
            && record.route.is_some();
        let route = record.route.clone();
        if let Some(key) = persistent_key {
            if self.config.swap_left_right(&key) == swapped {
                return events;
            }
            self.config
                .edit(|config| config.set_swap_left_right(&key, swapped));
            if !self.persist_and_reload("primary mouse button") {
                return events;
            }
        }
        if online_hw_swap && let Some(route) = route {
            self.send_ipc(SetButtonSwap {
                key: device_key,
                route,
                swapped,
            });
        }
        events
    }

    /// Handle the agent's read-back from `ReadButtonSwap` or `SetButtonSwap`.
    pub(crate) fn apply_button_swap_result(
        &self,
        key: &DeviceKey,
        _route: &DeviceRoute,
        result: &Result<bool, WriteError>,
    ) -> StateEvents {
        if !self.devices().iter().any(|record| record.device_key() == *key) {
            return StateEvents::none();
        }
        if let Err(error) = result {
            warn!(%error, key = %key, "hardware button-swap operation failed");
        }
        StateEvent::DeviceConfigChanged(key.clone()).into()
    }

    /// Whether holding `Fn` on the active keyboard triggers cross-device `MX-Shift` (`DuoLink`).
    #[must_use]
    pub fn current_fn_triggers_mx_shift(&self) -> bool {
        self.current_record()
            .and_then(DeviceRecord::persistent_config_key)
            .is_some_and(|key| self.config.fn_triggers_mx_shift(key))
    }

    /// Whether the active keyboard exposes a divertable `Fn` CID (`0x0154` or
    /// `0x00c1`) for `DuoLink`, or already has `fn_triggers_mx_shift` enabled.
    #[must_use]
    pub fn current_fn_duolink_supported(&self) -> bool {
        if self.current_fn_triggers_mx_shift() {
            return true;
        }
        self.current_record().is_some_and(|record| {
            record.divertable_cids.contains(&0x0154) || record.divertable_cids.contains(&0x00c1)
        })
    }

    /// Whether any configured device currently has `Fn` `DuoLink`
    /// (`fn_triggers_mx_shift`) enabled in `config.toml`.
    #[must_use]
    pub fn any_keyboard_has_fn_duolink_enabled(&self) -> bool {
        self.config
            .devices
            .keys()
            .any(|key| self.config.fn_triggers_mx_shift(key))
    }

    /// Persist whether holding `Fn` on the active keyboard activates `MX-Shift` (`DuoLink`).
    pub fn commit_fn_triggers_mx_shift(&mut self, enabled: bool) -> StateEvents {
        let events = self.for_current_device(StateEvent::DeviceConfigChanged);
        let Some(key) = self
            .current_record()
            .and_then(DeviceRecord::persistent_config_key)
            .map(str::to_string)
        else {
            return events;
        };
        if self.config.fn_triggers_mx_shift(&key) == enabled {
            return events;
        }
        self.config
            .edit(|config| config.set_fn_triggers_mx_shift(&key, enabled));
        self.persist_and_reload("Fn DuoLink MX-Shift");
        events
    }
}
