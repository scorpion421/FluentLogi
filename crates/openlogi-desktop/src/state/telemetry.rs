//! Local hardware odometer and microswitch telemetry state (`0x2250`, `0x2251`,
//! `0x1b04`).
//!
//! Reads harvest the device's volatile silicon accumulators into the agent's
//! persistent local store (`hardware_telemetry.json`) and project both lifetime
//! and current-session counters to the Device tab without flickering an
//! already-loaded reading during background refreshes.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use openlogi_core::hid::{DeviceRoute, HardwareTelemetry, WriteError};
use tracing::debug;

use super::device_key::DeviceKey;
use super::events::StateEvents;
use super::load::{Load, TelemetryLoad};
use super::{AppState, StateEvent};
use crate::services::ipc::{ReadHardwareTelemetry, ResetHardwareTelemetry};

/// Which counter accumulator the Device tab's hardware telemetry card displays.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TelemetryScope {
    /// Cumulative local lifetime counters persisted on disk.
    #[default]
    Lifetime,
    /// Counters accumulated during the current background-agent session.
    Session,
}

#[derive(Debug, Default)]
pub(super) struct TelemetryUiState {
    scope: TelemetryScope,
    loads: BTreeMap<DeviceKey, TelemetryLoad>,
    routes: BTreeMap<DeviceKey, DeviceRoute>,
    in_flight: BTreeMap<DeviceKey, DeviceRoute>,
    reset_pending: BTreeSet<DeviceKey>,
}

impl AppState {
    /// Whether the active device reports at least one hardware telemetry
    /// capability (`0x2250 XyStats`, `0x2251 WheelStats`, or `0x1b04` button
    /// analytics).
    #[must_use]
    pub fn current_hardware_telemetry_supported(&self) -> bool {
        self.current_record()
            .and_then(|record| record.capabilities)
            .is_some_and(|capabilities| capabilities.has_hardware_telemetry())
    }

    /// What is known of the active device's hardware telemetry counters.
    #[must_use]
    pub fn current_hardware_telemetry_load(&self) -> TelemetryLoad {
        self.current_record()
            .and_then(|record| self.telemetry.loads.get(&record.device_key()))
            .cloned()
            .unwrap_or_default()
    }

    /// Which counter scope (`Lifetime` or `Session`) the telemetry card shows.
    #[must_use]
    pub fn telemetry_scope(&self) -> TelemetryScope {
        self.telemetry.scope
    }

    /// Switch the telemetry card between `Lifetime` and `Session` counters.
    pub fn set_telemetry_scope(&mut self, scope: TelemetryScope) -> StateEvents {
        if self.telemetry.scope == scope {
            return StateEvents::none();
        }
        self.telemetry.scope = scope;
        self.for_current_device(StateEvent::HardwareTelemetryChanged)
    }

    /// Ensure an initial hardware telemetry read has been started for the
    /// active device on its current route.
    pub(super) fn request_current_hardware_telemetry(&mut self) {
        let Some((key, route)) = self
            .current_record()
            .filter(|record| {
                record
                    .capabilities
                    .is_some_and(|capabilities| capabilities.has_hardware_telemetry())
            })
            .and_then(|record| Some((record.device_key(), record.route.clone()?)))
        else {
            return;
        };
        if self.telemetry.in_flight.get(&key) == Some(&route) {
            return;
        }
        let needs_initial_read = match self.telemetry.loads.get(&key) {
            None | Some(Load::Unknown) => {
                self.telemetry.loads.insert(key.clone(), Load::Loading);
                true
            }
            Some(Load::Ready(_)) => self.telemetry.routes.get(&key) != Some(&route),
            Some(Load::Loading | Load::Failed(_) | Load::Unsupported(_)) => false,
        };
        if needs_initial_read {
            self.telemetry.in_flight.insert(key.clone(), route.clone());
            self.send_ipc(ReadHardwareTelemetry { key, route });
        }
    }

    /// Refresh the active device's hardware telemetry counters in the
    /// background without replacing an already-rendered `Ready` snapshot with a
    /// loading indicator.
    pub fn refresh_current_hardware_telemetry(&mut self) -> StateEvents {
        let Some((key, route)) = self
            .current_record()
            .filter(|record| {
                record
                    .capabilities
                    .is_some_and(|capabilities| capabilities.has_hardware_telemetry())
            })
            .and_then(|record| Some((record.device_key(), record.route.clone()?)))
        else {
            return StateEvents::none();
        };
        if matches!(self.telemetry.loads.get(&key), Some(Load::Unsupported(_))) {
            return StateEvents::none();
        }
        if self.telemetry.in_flight.get(&key) == Some(&route) {
            return StateEvents::none();
        }
        let mut events = StateEvents::none();
        if matches!(self.telemetry.loads.get(&key), None | Some(Load::Unknown)) {
            self.telemetry.loads.insert(key.clone(), Load::Loading);
            events = StateEvent::HardwareTelemetryChanged(key.clone()).into();
        }
        self.telemetry.in_flight.insert(key.clone(), route.clone());
        self.send_ipc(ReadHardwareTelemetry { key, route });
        events
    }

    /// Retry a failed hardware telemetry read when the user clicks the retry
    /// prompt.
    pub(crate) fn retry_hardware_telemetry_read(&mut self, key: &DeviceKey) -> StateEvents {
        let Some(route) = self
            .devices()
            .iter()
            .find(|record| record.device_key() == *key)
            .and_then(|record| record.route.clone())
        else {
            return StateEvents::none();
        };
        self.telemetry.loads.insert(key.clone(), Load::Loading);
        self.telemetry.in_flight.insert(key.clone(), route.clone());
        self.send_ipc(ReadHardwareTelemetry {
            key: key.clone(),
            route,
        });
        StateEvent::HardwareTelemetryChanged(key.clone()).into()
    }

    /// Reset both session and local lifetime counters for the active device.
    pub fn reset_current_hardware_telemetry(&mut self) -> StateEvents {
        let Some((key, route)) = self
            .current_record()
            .filter(|record| {
                record
                    .capabilities
                    .is_some_and(|capabilities| capabilities.has_hardware_telemetry())
            })
            .and_then(|record| Some((record.device_key(), record.route.clone()?)))
        else {
            return StateEvents::none();
        };
        self.telemetry.reset_pending.insert(key.clone());
        self.telemetry.in_flight.insert(key.clone(), route.clone());
        self.send_ipc(ResetHardwareTelemetry { key, route });
        StateEvents::none()
    }

    /// Apply a `ReadHardwareTelemetry` or `ResetHardwareTelemetry` reply from
    /// the background agent.
    pub fn apply_hardware_telemetry_loaded(
        &mut self,
        key: &DeviceKey,
        route: &DeviceRoute,
        result: Result<HardwareTelemetry, WriteError>,
    ) -> StateEvents {
        if self.telemetry.in_flight.get(key) == Some(route) {
            self.telemetry.in_flight.remove(key);
        }
        let was_reset = self.telemetry.reset_pending.remove(key);

        let moved_to_other_route = self
            .devices()
            .iter()
            .find(|record| record.device_key() == *key)
            .and_then(|record| record.route.as_ref())
            .is_some_and(|active_route| active_route != route);
        if moved_to_other_route {
            debug!(
                key = %key,
                "dropping hardware telemetry answer from superseded route"
            );
            return StateEvents::none();
        }

        match result {
            Ok(snapshot) => {
                self.telemetry.routes.insert(key.clone(), route.clone());
                if let Some(Load::Ready(previous)) = self.telemetry.loads.get(key)
                    && **previous == snapshot
                {
                    return StateEvents::none();
                }
                self.telemetry
                    .loads
                    .insert(key.clone(), Load::Ready(Arc::new(snapshot)));
                StateEvent::HardwareTelemetryChanged(key.clone()).into()
            }
            Err(WriteError::FeatureUnsupported { feature_hex }) => {
                self.telemetry.loads.insert(
                    key.clone(),
                    Load::Unsupported(format!("{feature_hex:#06x}")),
                );
                StateEvent::HardwareTelemetryChanged(key.clone()).into()
            }
            Err(error) => {
                if !was_reset && matches!(self.telemetry.loads.get(key), Some(Load::Ready(_))) {
                    debug!(
                        %error,
                        key = %key,
                        "background hardware telemetry refresh failed - keeping previous reading"
                    );
                    return StateEvents::none();
                }
                let failed = Load::Failed(error.to_string());
                if self.telemetry.loads.get(key) == Some(&failed) {
                    return StateEvents::none();
                }
                self.telemetry.loads.insert(key.clone(), failed);
                StateEvent::HardwareTelemetryChanged(key.clone()).into()
            }
        }
    }
}
