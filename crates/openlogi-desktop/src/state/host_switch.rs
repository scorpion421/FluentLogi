//! Linked Easy-Switch configuration for the active keyboard.

use openlogi_core::device::DeviceKind;

use super::events::StateEvents;
use super::{AppState, DeviceRecord, StateEvent};

/// One pointing device that can follow the active keyboard's Easy-Switch
/// channel. The configuration key is the stable identity used by the agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HostSwitchTarget {
    pub(crate) key: String,
    pub(crate) name: String,
    pub(crate) online: bool,
    pub(crate) selected: bool,
}

/// Switching needs only `0x1814 ChangeHost`: the engine reads `0x1815
/// HostsInfo` slot names when a device has them and otherwise moves it to the
/// keyboard's slot number.
fn supports_host_switch(record: &DeviceRecord) -> bool {
    record
        .capabilities
        .is_some_and(|capabilities| capabilities.change_host)
}

impl DeviceRecord {
    /// Whether this record is a keyboard whose Easy-Switch channel other
    /// devices can follow. A measured pointer makes it a target instead.
    pub(crate) fn is_host_switch_keyboard(&self) -> bool {
        self.kind == DeviceKind::Keyboard
            && !self
                .capabilities
                .is_some_and(|capabilities| capabilities.pointer)
            && supports_host_switch(self)
    }

    /// Whether this record is an Easy-Switch-capable pointing device that can
    /// link with a keyboard from its own Device tab (`Switch together`).
    pub(crate) fn is_host_switch_pointing_device(&self) -> bool {
        is_pointing_device(self) && supports_host_switch(self)
    }

    /// Whether the Device tab should display the `Switch together` card.
    pub(crate) fn supports_switch_together(&self) -> bool {
        self.is_host_switch_keyboard() || self.is_host_switch_pointing_device()
    }
}

fn is_pointing_device(record: &DeviceRecord) -> bool {
    record
        .capabilities
        .is_some_and(|capabilities| capabilities.pointer)
        || matches!(
            record.kind,
            DeviceKind::Mouse | DeviceKind::Trackball | DeviceKind::Touchpad
        )
}

fn is_pure_keyboard(record: &DeviceRecord) -> bool {
    record.kind == DeviceKind::Keyboard
        && !record
            .capabilities
            .is_some_and(|capabilities| capabilities.pointer)
}

impl AppState {
    /// Easy-Switch partner devices available to link with the active keyboard
    /// or pointing device. Offline known devices remain configurable and apply
    /// later.
    #[must_use]
    pub(crate) fn current_host_switch_targets(&self) -> Vec<HostSwitchTarget> {
        let Some(current) = self.current_record() else {
            return Vec::new();
        };
        let Some(current_key) = current.persistent_config_key() else {
            return Vec::new();
        };
        if current.is_host_switch_keyboard() {
            let selected = self.config.host_switch_targets(current_key);
            return self
                .devices
                .records
                .iter()
                .filter_map(|record| {
                    let key = record.persistent_config_key()?;
                    let selected = selected.iter().any(|selected| selected == key);
                    // A target that lost ChangeHost stays listed while selected,
                    // so it can still be removed.
                    if !is_pointing_device(record) || !(selected || supports_host_switch(record)) {
                        return None;
                    }
                    Some(HostSwitchTarget {
                        key: key.to_string(),
                        name: record.display_name.clone(),
                        online: record.is_online(),
                        selected,
                    })
                })
                .collect();
        }
        if current.is_host_switch_pointing_device() {
            return self
                .devices
                .records
                .iter()
                .filter_map(|record| {
                    let key = record.persistent_config_key()?;
                    let selected = self
                        .config
                        .host_switch_targets(key)
                        .iter()
                        .any(|target| target == current_key);
                    if !is_pure_keyboard(record) || !(selected || supports_host_switch(record)) {
                        return None;
                    }
                    Some(HostSwitchTarget {
                        key: key.to_string(),
                        name: record.display_name.clone(),
                        online: record.is_online(),
                        selected,
                    })
                })
                .collect();
        }
        Vec::new()
    }

    /// Add one partner to the active device's linked switch group, then reload
    /// the agent so its existing host-switch watcher uses the new relationship.
    pub(crate) fn link_host_switch_target(&mut self, target_key: &str) -> StateEvents {
        let events = self.for_current_device(StateEvent::DeviceConfigChanged);
        let Some((keyboard_key, pointing_key, _)) = self
            .listed_host_switch_target(target_key)
            .filter(|(_, _, target)| !target.selected)
        else {
            return events;
        };
        self.config.edit(|config| {
            config.link_host_switch_target(&keyboard_key, &pointing_key);
        });
        self.persist_and_reload("Easy-Switch target");
        events
    }

    /// Remove one partner from the active device's linked switch group, then
    /// reload the agent.
    pub(crate) fn unlink_host_switch_target(&mut self, target_key: &str) -> StateEvents {
        let events = self.for_current_device(StateEvent::DeviceConfigChanged);
        let Some((keyboard_key, pointing_key, _)) = self
            .listed_host_switch_target(target_key)
            .filter(|(_, _, target)| target.selected)
        else {
            return events;
        };
        self.config.edit(|config| {
            config.unlink_host_switch_target(&keyboard_key, &pointing_key);
        });
        self.persist_and_reload("Easy-Switch target");
        events
    }

    /// Resolve `(keyboard_key, pointing_key, listed_row)` for `target_key`
    /// regardless of whether the currently open Device tab belongs to the
    /// keyboard or the pointing device. Only a listed row is ever written.
    fn listed_host_switch_target(
        &self,
        target_key: &str,
    ) -> Option<(String, String, HostSwitchTarget)> {
        let target = self
            .current_host_switch_targets()
            .into_iter()
            .find(|target| target.key == target_key)?;
        let current = self.current_record()?;
        let current_key = current.persistent_config_key()?.to_string();
        if current.is_host_switch_keyboard() {
            Some((current_key, target_key.to_string(), target))
        } else if current.is_host_switch_pointing_device() {
            Some((target_key.to_string(), current_key, target))
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::assets::AssetResolver;
    use crate::services::ipc::Command;
    use crate::state::DeviceKey;
    use crate::state::{ConfigPersistence, Sources};
    use openlogi_core::config::Config;
    use openlogi_core::device::{
        Capabilities, DeviceInventory, DeviceModelInfo, DeviceTransports, PairedDevice,
        ReceiverInfo,
    };

    const CHANGE_HOST: u16 = 0x1814;
    const HOSTS_INFO: u16 = 0x1815;

    fn inventory(
        name: &str,
        kind: DeviceKind,
        unit_id: [u8; 4],
        host_features: &[u16],
    ) -> DeviceInventory {
        let measured = Capabilities::from_feature_ids(host_features);
        let mut capabilities = Capabilities::presumed_from_kind(kind);
        capabilities.easy_switch = measured.easy_switch;
        capabilities.change_host = measured.change_host;
        DeviceInventory {
            receiver: ReceiverInfo {
                name: format!("{name} receiver"),
                vendor_id: 0x046d,
                product_id: 0xc548,
                unique_id: Some(format!("receiver-{name}")),
            },
            paired: vec![PairedDevice {
                slot: 1,
                codename: Some(name.to_string()),
                wpid: None,
                kind,
                online: true,
                battery: None,
                model_info: Some(DeviceModelInfo {
                    entity_count: 1,
                    serial_number: None,
                    unit_id,
                    transports: DeviceTransports::default(),
                    model_ids: [0, 0, 0],
                    extended_model_id: 0,
                }),
                capabilities: Some(capabilities),
                settings_revision: 0,
                hidpp10: false,
                divertable_cids: Vec::new(),
                physical_layout: None,
            }],
        }
    }

    fn state() -> (AppState, tokio::sync::mpsc::UnboundedReceiver<Command>) {
        state_with_keyboard(&[CHANGE_HOST, HOSTS_INFO])
    }

    fn state_with_keyboard(
        keyboard_features: &[u16],
    ) -> (AppState, tokio::sync::mpsc::UnboundedReceiver<Command>) {
        let inventories = [
            inventory(
                "MX Keys",
                DeviceKind::Keyboard,
                [1, 2, 3, 4],
                keyboard_features,
            ),
            inventory(
                "MX Master",
                DeviceKind::Mouse,
                [5, 6, 7, 8],
                &[CHANGE_HOST, HOSTS_INFO],
            ),
            inventory("Basic Mouse", DeviceKind::Mouse, [9, 10, 11, 12], &[]),
            // The MX Master 3 has ChangeHost but no HostsInfo.
            inventory(
                "MX Master 3",
                DeviceKind::Mouse,
                [13, 14, 15, 16],
                &[CHANGE_HOST],
            ),
            inventory(
                "Names Only",
                DeviceKind::Mouse,
                [17, 18, 19, 20],
                &[HOSTS_INFO],
            ),
        ];
        let mut config = Config::ephemeral();
        config.set_selected_device(Some("unit:01020304".to_string()));
        let (commands, receiver) = tokio::sync::mpsc::unbounded_channel();
        let state = AppState::new(Sources {
            config,
            inventories: &inventories,
            standalone: &[],
            resolver: &AssetResolver::new(),
            cameras: &[],
            persistence: ConfigPersistence::MemoryOnly,
            ipc_commands: commands,
        });
        (state, receiver)
    }

    #[test]
    fn only_change_host_pointing_devices_are_offered() {
        let (state, _receiver) = state();

        assert_eq!(
            state.current_host_switch_targets(),
            [
                HostSwitchTarget {
                    key: "unit:05060708".to_string(),
                    name: "MX Master".to_string(),
                    online: true,
                    selected: false,
                },
                HostSwitchTarget {
                    key: "unit:0d0e0f10".to_string(),
                    name: "MX Master 3".to_string(),
                    online: true,
                    selected: false,
                },
            ]
        );
    }

    #[test]
    fn a_keyboard_needs_change_host_but_not_hosts_info() {
        let (state, _receiver) = state_with_keyboard(&[CHANGE_HOST]);
        assert!(!state.current_host_switch_targets().is_empty());

        let (state, _receiver) = state_with_keyboard(&[HOSTS_INFO]);
        assert!(state.current_host_switch_targets().is_empty());
    }

    #[test]
    fn target_toggle_persists_and_reloads_the_agent() {
        let (mut state, mut receiver) = state();
        while receiver.try_recv().is_ok() {}

        let events = state.link_host_switch_target("unit:05060708");

        assert_eq!(
            events,
            [StateEvent::DeviceConfigChanged(DeviceKey::from(
                "unit:01020304"
            ))]
        );
        assert_eq!(
            state.config.host_switch_targets("unit:01020304"),
            ["unit:05060708"]
        );
        assert!(matches!(receiver.try_recv(), Ok(Command::ReloadConfig(_))));
        assert!(receiver.try_recv().is_err());
    }

    #[test]
    fn an_old_unsupported_target_stays_visible_and_can_be_removed() {
        let (mut state, mut receiver) = state();
        while receiver.try_recv().is_ok() {}
        state.config.edit(|config| {
            config.link_host_switch_target("unit:01020304", "unit:090a0b0c");
        });

        let targets = state.current_host_switch_targets();
        assert!(targets.iter().any(|target| {
            target.key == "unit:090a0b0c" && target.name == "Basic Mouse" && target.selected
        }));

        let _ = state.unlink_host_switch_target("unit:090a0b0c");
        assert!(
            !state
                .config
                .host_switch_targets("unit:01020304")
                .iter()
                .any(|target| target == "unit:090a0b0c")
        );
        assert!(matches!(receiver.try_recv(), Ok(Command::ReloadConfig(_))));
    }

    #[test]
    fn a_pointing_device_lists_and_toggles_change_host_keyboards() {
        let (mut state, mut receiver) = state();
        let mouse_idx = state
            .devices()
            .iter()
            .position(|record| record.config_key == "unit:0d0e0f10")
            .expect("MX Master 3 record present");
        assert!(state.devices.select(mouse_idx));
        while receiver.try_recv().is_ok() {}

        assert_eq!(
            state.current_host_switch_targets(),
            [HostSwitchTarget {
                key: "unit:01020304".to_string(),
                name: "MX Keys".to_string(),
                online: true,
                selected: false,
            }]
        );

        let _ = state.link_host_switch_target("unit:01020304");
        assert_eq!(
            state.config.host_switch_targets("unit:01020304"),
            ["unit:0d0e0f10"]
        );
        assert!(state.current_host_switch_targets()[0].selected);
        assert!(matches!(receiver.try_recv(), Ok(Command::ReloadConfig(_))));

        let _ = state.unlink_host_switch_target("unit:01020304");
        assert!(state.config.host_switch_targets("unit:01020304").is_empty());
        assert!(!state.current_host_switch_targets()[0].selected);
    }
}
