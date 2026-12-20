//! Stage 0 & Stage 5 safety UI state: 15-second revert countdown for
//! critical-control remaps, Last-Left-Click-Standing refusal notices,
//! emergency panic safe mode controls, factory hardware reset reports,
//! `0x1c00` onboard EEPROM remap inspection, and `0x1814`-only host slot
//! confirmations.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use openlogi_core::binding::SAFETY_REVERT_SECONDS;
use openlogi_core::config::Config;
use openlogi_core::hid::{DeviceRoute, HardwareResetReport, PersistentRemapSummary, WriteError};

use super::device_key::DeviceKey;
use super::devices::DeviceRecord;
use super::events::{StateEvent, StateEvents};
use super::load::Load;
use super::{AgentLink, AppState};
use crate::services::ipc::{
    FactoryResetHardware, ReadPersistentRemaps, ResetPersistentRemaps, ResumeFromPanic,
};

/// Active non-blocking 15-second confirmation countdown armed after changing a
/// Tier 2 critical control (`LeftClick`, `RightClick`, `Caps Lock`, `Left
/// Shift`, `Left Ctrl`, `Left Win`, `Left Alt`, `Delete`).
#[derive(Debug, Clone)]
pub struct PendingSafetyRevert {
    pub previous_config: Config,
    pub remaining_secs: u8,
    pub generation: u64,
}

/// Per-session safety and onboard-register state owned by [`AppState`].
#[derive(Default)]
pub(super) struct SafetyUiState {
    pub(super) pending_revert: Option<PendingSafetyRevert>,
    pub(super) next_generation: u64,
    pub(super) last_left_click_blocked: Option<String>,
    pub(super) hardware_reset_reports: BTreeMap<DeviceKey, Result<HardwareResetReport, String>>,
    pub(super) persistent_remaps: BTreeMap<DeviceKey, Load<PersistentRemapSummary>>,
}

impl AppState {
    /// Whether the connected background agent is currently in emergency panic
    /// safe mode (all custom remaps paused).
    #[must_use]
    pub fn is_panic_safe_mode(&self) -> bool {
        match self.agent_link() {
            AgentLink::Ready(status) | AgentLink::Reconnecting(status) => status.panic_safe_mode,
            AgentLink::Connecting | AgentLink::Unreachable { .. } | AgentLink::OutdatedGui => false,
        }
    }

    /// Ask the agent to leave emergency panic safe mode and re-apply custom
    /// remaps.
    pub fn resume_from_panic(&self) {
        self.send_ipc(ResumeFromPanic);
    }

    /// Active 15-second revert countdown, if any.
    #[must_use]
    pub fn pending_safety_revert(&self) -> Option<&PendingSafetyRevert> {
        self.safety.pending_revert.as_ref()
    }

    /// Active Tier 3 refusal notice when an edit tried to remove the last
    /// reachable Left Click, if any.
    #[must_use]
    pub fn last_left_click_blocked_notice(&self) -> Option<&str> {
        self.safety.last_left_click_blocked.as_deref()
    }

    /// Dismiss the Tier 3 Last-Left-Click-Standing refusal banner.
    pub fn dismiss_left_click_blocked_notice(&mut self) -> StateEvents {
        if self.safety.last_left_click_blocked.take().is_some() {
            self.for_current_device(StateEvent::BindingsChanged)
        } else {
            StateEvents::none()
        }
    }

    /// Arm a fresh 15-second confirmation countdown capturing `previous_config`
    /// so the edit automatically rolls back if the user cannot confirm it.
    pub(super) fn arm_safety_revert(&mut self, previous_config: Config) -> u64 {
        self.safety.next_generation = self.safety.next_generation.wrapping_add(1).max(1);
        let generation = self.safety.next_generation;
        self.safety.pending_revert = Some(PendingSafetyRevert {
            previous_config,
            remaining_secs: u8::try_from(SAFETY_REVERT_SECONDS).unwrap_or(15),
            generation,
        });
        generation
    }

    /// Spawn a 1-second GPUI background timer loop driving the active safety
    /// revert countdown until it is confirmed, manually reverted, superseded,
    /// or expires automatically.
    pub(crate) fn spawn_safety_revert_timer(cx: &mut gpui::App, generation: u64) {
        cx.spawn(async move |cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let keep_going = cx.update(|cx| {
                    if AppState::try_global(cx).is_none() {
                        return false;
                    }
                    let mut should_continue = false;
                    AppState::apply(cx, |state| {
                        let (next, events) = state.tick_safety_revert(generation);
                        should_continue = next;
                        events
                    });
                    should_continue
                });
                if !keep_going {
                    break;
                }
            }
        })
        .detach();
    }

    /// Confirm and keep the pending Tier 2 critical-control change, disarming
    /// the automatic revert countdown.
    pub fn confirm_safety_revert(&mut self) -> StateEvents {
        if self.safety.pending_revert.take().is_some() {
            self.for_current_device(StateEvent::BindingsChanged)
        } else {
            StateEvents::none()
        }
    }

    /// Immediately revert the pending Tier 2 critical-control change back to
    /// its pre-edit snapshot and reload the agent.
    pub fn revert_safety_change_now(&mut self) -> StateEvents {
        let Some(pending) = self.safety.pending_revert.take() else {
            return StateEvents::none();
        };
        let previous = pending.previous_config;
        self.config.edit(|config| *config = previous);
        self.refresh_binding_projections();
        self.persist_and_reload("safety revert");
        self.for_current_device(StateEvent::BindingsChanged)
    }

    /// Advance the safety revert countdown by one second for `generation`.
    /// Returns `(keep_ticking, events)`.
    pub fn tick_safety_revert(&mut self, generation: u64) -> (bool, StateEvents) {
        let Some(pending) = self.safety.pending_revert.as_mut() else {
            return (false, StateEvents::none());
        };
        if pending.generation != generation {
            return (false, StateEvents::none());
        }
        if pending.remaining_secs <= 1 {
            let events = self.revert_safety_change_now();
            return (false, events);
        }
        pending.remaining_secs -= 1;
        (true, self.for_current_device(StateEvent::BindingsChanged))
    }

    /// Whether the `Keys` tab shows extended `0x1b04` hardware keys for the
    /// current device.
    #[must_use]
    pub fn current_show_extended_keys(&self) -> bool {
        self.current_record()
            .and_then(DeviceRecord::persistent_config_key)
            .and_then(|key| self.config.devices.get(key))
            .is_some_and(|dev| dev.show_extended_keys)
    }

    /// Persist whether the `Keys` tab shows extended `0x1b04` hardware keys.
    pub fn commit_show_extended_keys(&mut self, show: bool) -> StateEvents {
        let Some(key) = self
            .current_record()
            .and_then(DeviceRecord::persistent_config_key)
            .map(str::to_string)
        else {
            return StateEvents::none();
        };
        let changed = self.config.edit(|config| {
            let dev = config.devices.entry(key.clone()).or_default();
            if dev.show_extended_keys == show {
                return false;
            }
            dev.show_extended_keys = show;
            true
        });
        if changed {
            self.persist_config("extended keys toggle");
        }
        self.for_current_device(StateEvent::BindingsChanged)
    }

    /// Whether the `Buttons` tab exposes primary Left/Right Click hotspots for
    /// the current mouse.
    #[must_use]
    pub fn current_show_primary_clicks(&self) -> bool {
        self.current_record()
            .and_then(DeviceRecord::persistent_config_key)
            .and_then(|key| self.config.devices.get(key))
            .is_some_and(|dev| dev.show_primary_clicks)
    }

    /// Persist whether the `Buttons` tab exposes primary Left/Right Click
    /// hotspots.
    pub fn commit_show_primary_clicks(&mut self, show: bool) -> StateEvents {
        let Some(key) = self
            .current_record()
            .and_then(DeviceRecord::persistent_config_key)
            .map(str::to_string)
        else {
            return StateEvents::none();
        };
        let changed = self.config.edit(|config| {
            let dev = config.devices.entry(key.clone()).or_default();
            if dev.show_primary_clicks == show {
                return false;
            }
            dev.show_primary_clicks = show;
            true
        });
        if changed {
            self.persist_config("primary clicks toggle");
        }
        self.for_current_device(StateEvent::BindingsChanged)
    }

    /// Confirmed paired Easy-Switch host slots (0-based) for a `0x1814`-only
    /// device without `0x1815 HostsInfo`.
    #[must_use]
    pub fn current_confirmed_host_slots(&self) -> BTreeSet<u8> {
        self.current_record()
            .and_then(DeviceRecord::persistent_config_key)
            .and_then(|key| self.config.devices.get(key))
            .map(|dev| dev.confirmed_host_slots.clone())
            .unwrap_or_default()
    }

    /// Mark or unmark an Easy-Switch host slot as confirmed paired on a
    /// `0x1814`-only device.
    pub fn commit_confirmed_host_slot(&mut self, slot: u8, confirmed: bool) -> StateEvents {
        let Some(key) = self
            .current_record()
            .and_then(DeviceRecord::persistent_config_key)
            .map(str::to_string)
        else {
            return StateEvents::none();
        };
        let changed = self.config.edit(|config| {
            let dev = config.devices.entry(key.clone()).or_default();
            if confirmed {
                dev.confirmed_host_slots.insert(slot)
            } else {
                dev.confirmed_host_slots.remove(&slot)
            }
        });
        if changed {
            self.persist_and_reload("confirmed host slots");
        }
        self.for_current_device(StateEvent::DeviceConfigChanged)
    }

    /// Trigger a full hardware factory reset on the selected online device.
    pub fn factory_reset_current_hardware(&mut self) -> StateEvents {
        let Some(record) = self.current_record() else {
            return StateEvents::none();
        };
        let Some(route) = record.addressable_route().cloned() else {
            return StateEvents::none();
        };
        let key = record.device_key();
        self.safety.hardware_reset_reports.remove(&key);
        self.send_ipc(FactoryResetHardware {
            key: key.clone(),
            route,
        });
        StateEvent::DeviceConfigChanged(key).into()
    }

    /// Record the outcome of [`FactoryResetHardware`] from the agent.
    pub(crate) fn apply_hardware_factory_reset_completed(
        &mut self,
        key: &DeviceKey,
        _route: &DeviceRoute,
        result: Result<HardwareResetReport, WriteError>,
    ) -> StateEvents {
        let mapped = result.map_err(|err| err.to_string());
        self.safety
            .hardware_reset_reports
            .insert(key.clone(), mapped);
        // Refresh 0x1c00 persistent remaps view if supported.
        self.request_current_persistent_remaps();
        StateEvent::DeviceConfigChanged(key.clone()).into()
    }

    /// Latest hardware factory reset report for the currently selected device.
    #[must_use]
    pub fn current_hardware_reset_report(&self) -> Option<&Result<HardwareResetReport, String>> {
        let key = self.current_record()?.device_key();
        self.safety.hardware_reset_reports.get(&key)
    }

    /// Request a fresh `0x1c00` persistent-remap EEPROM read for the current
    /// device when it advertises `Capabilities::persistent_remap`.
    pub fn request_current_persistent_remaps(&mut self) {
        let Some(record) = self.current_record() else {
            return;
        };
        if !record
            .capabilities
            .is_some_and(|caps| caps.persistent_remap)
        {
            return;
        }
        let Some(route) = record.addressable_route().cloned() else {
            return;
        };
        let key = record.device_key();
        self.safety
            .persistent_remaps
            .entry(key.clone())
            .or_insert(Load::Loading);
        self.send_ipc(ReadPersistentRemaps { key, route });
    }

    /// Record the outcome of [`ReadPersistentRemaps`] from the agent.
    pub(crate) fn apply_persistent_remaps_loaded(
        &mut self,
        key: &DeviceKey,
        _route: &DeviceRoute,
        result: Result<PersistentRemapSummary, WriteError>,
    ) -> StateEvents {
        let load = match result {
            Ok(summary) => Load::Ready(summary),
            Err(WriteError::FeatureUnsupported { .. }) => {
                Load::Unsupported("0x1c00 unsupported".to_owned())
            }
            Err(error) => Load::Failed(error.to_string()),
        };
        self.safety.persistent_remaps.insert(key.clone(), load);
        StateEvent::DeviceConfigChanged(key.clone()).into()
    }

    /// Ask the agent to reset `0x1c00` EEPROM remaps for `host_mask` (`None`
    /// for all hosts, `Some(mask)` for specific hosts).
    pub fn reset_current_persistent_remaps(&mut self, host_mask: Option<u8>) -> StateEvents {
        let Some(record) = self.current_record() else {
            return StateEvents::none();
        };
        let Some(route) = record.addressable_route().cloned() else {
            return StateEvents::none();
        };
        let key = record.device_key();
        self.safety
            .persistent_remaps
            .insert(key.clone(), Load::Loading);
        self.send_ipc(ResetPersistentRemaps {
            key: key.clone(),
            route,
            host_mask,
        });
        StateEvent::DeviceConfigChanged(key).into()
    }

    /// Record the outcome of [`ResetPersistentRemaps`] with its read-back
    /// summary from the cleared EEPROM table.
    pub(crate) fn apply_persistent_remaps_reset(
        &mut self,
        key: &DeviceKey,
        _route: &DeviceRoute,
        result: Result<PersistentRemapSummary, WriteError>,
    ) -> StateEvents {
        let load = match result {
            Ok(summary) => Load::Ready(summary),
            Err(WriteError::FeatureUnsupported { .. }) => {
                Load::Unsupported("0x1c00 unsupported".to_owned())
            }
            Err(error) => Load::Failed(error.to_string()),
        };
        self.safety.persistent_remaps.insert(key.clone(), load);
        StateEvent::DeviceConfigChanged(key.clone()).into()
    }

    /// Cached `0x1c00` persistent-remap summary for the currently selected
    /// device.
    #[must_use]
    pub fn current_persistent_remaps(&self) -> Load<PersistentRemapSummary> {
        let Some(key) = self.current_record().map(DeviceRecord::device_key) else {
            return Load::Unsupported(String::new());
        };
        self.safety
            .persistent_remaps
            .get(&key)
            .cloned()
            .unwrap_or(Load::Loading)
    }
}
