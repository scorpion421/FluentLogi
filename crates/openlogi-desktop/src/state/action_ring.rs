//! Actions Ring settings and editor scope for the selected device.

use openlogi_core::binding::{
    Action, ActionRingConfig, ActionRingIcon, ActionRingLayout, ActionRingSize, ActionRingSlot,
    RingAction,
};

use super::events::StateEvents;
use super::{AppState, DeviceKey, DeviceRecord, StateEvent};

impl AppState {
    /// Actions Ring settings for the active device, including its implicit
    /// default layout when nothing has been persisted yet.
    #[must_use]
    pub fn current_action_ring(&self) -> ActionRingConfig {
        self.current_record()
            .and_then(DeviceRecord::persistent_config_key)
            .map_or_else(Default::default, |key| self.config.action_ring(key))
    }

    /// Application profile open in the Actions Ring editor, or `None` for the
    /// default layout.
    #[must_use]
    pub fn editing_action_ring_app(&self) -> Option<&str> {
        let key = self
            .current_record()
            .and_then(DeviceRecord::persistent_config_key)?;
        self.action_ring_editing_apps.get(key).map(String::as_str)
    }

    /// Open an application-specific Actions Ring layout, or the default
    /// layout with `None`. This window-local choice is not persisted.
    pub fn set_editing_action_ring_app(&mut self, app: Option<String>) -> StateEvents {
        let events = self.for_current_device(StateEvent::BindingsChanged);
        let Some(key) = self
            .current_record()
            .and_then(DeviceRecord::persistent_config_key)
            .map(str::to_string)
        else {
            return events;
        };
        self.action_ring_editing_sub_rings.remove(&key);
        if let Some(app) = app {
            self.action_ring_editing_apps.insert(key, app);
        } else {
            self.action_ring_editing_apps.remove(&key);
        }
        events
    }

    /// Sub-ring open in the Actions Ring editor, or `None` for the main ring.
    #[must_use]
    pub fn editing_action_ring_sub_ring(&self) -> Option<&str> {
        let key = self
            .current_record()
            .and_then(DeviceRecord::persistent_config_key)?;
        self.action_ring_editing_sub_rings
            .get(key)
            .map(String::as_str)
    }

    /// Select a named sub-ring to edit on the ring canvas, or `None` to return
    /// to the main ring layout.
    pub fn set_editing_action_ring_sub_ring(&mut self, sub_ring: Option<String>) -> StateEvents {
        let events = self.for_current_device(StateEvent::BindingsChanged);
        let Some(key) = self
            .current_record()
            .and_then(DeviceRecord::persistent_config_key)
            .map(str::to_string)
        else {
            return events;
        };
        if let Some(sub_ring) = sub_ring {
            self.action_ring_editing_sub_rings.insert(key, sub_ring);
        } else {
            self.action_ring_editing_sub_rings.remove(&key);
        }
        events
    }

    /// Create a named sub-ring on the active device and select it for editing.
    pub fn commit_create_action_ring_sub_ring(&mut self, name: &str) -> StateEvents {
        let events = self.for_current_device(StateEvent::BindingsChanged);
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return events;
        }
        let Some(key) = self
            .current_record()
            .and_then(DeviceRecord::persistent_config_key)
            .map(str::to_string)
        else {
            return events;
        };
        let sub_id = trimmed.to_owned();
        self.config.edit(|config| {
            config
                .devices
                .entry(key.clone())
                .or_default()
                .action_ring
                .sub_rings
                .entry(sub_id.clone())
                .or_default();
        });
        if self.persist_and_reload("Actions Ring sub-ring") {
            self.action_ring_editing_sub_rings.insert(key, sub_id);
        }
        events
    }

    /// Rename an existing sub-ring on the active device and rewrite any
    /// `Action::OpenSubRing` slots referencing `old_name`.
    pub fn commit_rename_action_ring_sub_ring(
        &mut self,
        old_name: &str,
        new_name: &str,
    ) -> StateEvents {
        let events = self.for_current_device(StateEvent::BindingsChanged);
        let trimmed = new_name.trim();
        if trimmed.is_empty() || trimmed == old_name {
            return events;
        }
        let Some(key) = self
            .current_record()
            .and_then(DeviceRecord::persistent_config_key)
            .map(str::to_string)
        else {
            return events;
        };
        let target_name = trimmed.to_owned();
        let renamed = self.config.edit(|config| {
            let Some(device) = config.devices.get_mut(&key) else {
                return false;
            };
            if device.action_ring.sub_rings.contains_key(&target_name) {
                return false;
            }
            let Ok(next_action) = RingAction::new(Action::OpenSubRing(target_name.clone())) else {
                return false;
            };
            let Some(layout) = device.action_ring.sub_rings.remove(old_name) else {
                return false;
            };
            device
                .action_ring
                .sub_rings
                .insert(target_name.clone(), layout);
            let rewrite = |ring_layout: &mut ActionRingLayout| {
                let slots_to_update: Vec<ActionRingSlot> = ring_layout
                    .slots
                    .iter()
                    .filter(|(_, entry)| {
                        matches!(entry.action(), Action::OpenSubRing(id) if id == old_name)
                    })
                    .map(|(&slot, _)| slot)
                    .collect();
                for slot in slots_to_update {
                    ring_layout.set_action(slot, Some(next_action.clone()));
                }
            };
            rewrite(&mut device.action_ring.default);
            for per_app in device.action_ring.per_app.values_mut() {
                rewrite(per_app);
            }
            true
        });
        if renamed
            && self.persist_and_reload("Actions Ring sub-ring rename")
            && self
                .action_ring_editing_sub_rings
                .get(&key)
                .is_some_and(|selected| selected == old_name)
        {
            self.action_ring_editing_sub_rings.insert(key, target_name);
        }
        events
    }

    /// Delete a named sub-ring from the active device, clear any dangling
    /// `Action::OpenSubRing` slots pointing to it, and return to the main ring.
    pub fn commit_delete_action_ring_sub_ring(&mut self, name: &str) -> StateEvents {
        let events = self.for_current_device(StateEvent::BindingsChanged);
        let Some(key) = self
            .current_record()
            .and_then(DeviceRecord::persistent_config_key)
            .map(str::to_string)
        else {
            return events;
        };
        self.config.edit(|config| {
            if let Some(device) = config.devices.get_mut(&key) {
                device.action_ring.sub_rings.remove(name);
                device.action_ring.default.slots.retain(
                    |_, entry| !matches!(entry.action(), Action::OpenSubRing(id) if id == name),
                );
                for per_app in device.action_ring.per_app.values_mut() {
                    per_app.slots.retain(
                        |_, entry| !matches!(entry.action(), Action::OpenSubRing(id) if id == name),
                    );
                }
            }
        });
        if self.persist_and_reload("Actions Ring sub-ring removal")
            && self
                .action_ring_editing_sub_rings
                .get(&key)
                .is_some_and(|selected| selected == name)
        {
            self.action_ring_editing_sub_rings.remove(&key);
        }
        events
    }

    /// Complete layout shown by the Actions Ring editor: the active sub-ring
    /// when one is selected, otherwise the layout saved under the profile key
    /// it edits.
    #[must_use]
    pub fn current_action_ring_layout(&self) -> ActionRingLayout {
        let ring = self.current_action_ring();
        if let Some(sub_id) = self.editing_action_ring_sub_ring() {
            return ring.sub_ring_layout(sub_id).cloned().unwrap_or_default();
        }
        ring.profile_layout(self.editing_action_ring_app())
    }

    /// Replace or clear one slot in the open Actions Ring layout.
    pub fn commit_action_ring_slot(
        &mut self,
        slot: ActionRingSlot,
        action: Option<RingAction>,
    ) -> StateEvents {
        self.edit_action_ring_layout("Actions Ring slot", |layout| {
            layout.set_action(slot, action);
        })
    }

    /// Set or restore the action-derived icon for one slot in the open layout.
    pub fn commit_action_ring_icon(
        &mut self,
        slot: ActionRingSlot,
        icon: Option<ActionRingIcon>,
    ) -> StateEvents {
        self.edit_action_ring_layout("Actions Ring icon", |layout| {
            layout.set_icon(slot, icon);
        })
    }

    /// Set or clear a custom local icon file path (`SVG` or `PNG`) for one slot.
    pub fn commit_action_ring_custom_icon_path(
        &mut self,
        slot: ActionRingSlot,
        path: Option<String>,
    ) -> StateEvents {
        let cleaned = path.and_then(|raw| {
            let trimmed = raw.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        });
        self.edit_action_ring_layout("Actions Ring custom icon path", |layout| {
            layout.set_custom_icon_path(slot, cleaned);
        })
    }

    fn edit_action_ring_layout(
        &mut self,
        what: &str,
        edit: impl FnOnce(&mut ActionRingLayout),
    ) -> StateEvents {
        let events = self.for_current_device(StateEvent::BindingsChanged);
        let Some(key) = self
            .current_record()
            .and_then(DeviceRecord::persistent_config_key)
            .map(str::to_string)
        else {
            return events;
        };
        let sub_ring = self.editing_action_ring_sub_ring().map(str::to_string);
        let app = self.editing_action_ring_app().map(str::to_string);
        self.config.edit(|config| {
            let ring = &mut config.devices.entry(key).or_default().action_ring;
            let layout = if let Some(sub_id) = sub_ring {
                ring.sub_rings.entry(sub_id).or_default()
            } else {
                match app {
                    Some(app) => {
                        let inherited = ring.default.clone();
                        ring.per_app.entry(app).or_insert(inherited)
                    }
                    None => &mut ring.default,
                }
            };
            edit(layout);
        });
        self.persist_and_reload(what);
        events
    }

    /// Restore live default inheritance while keeping the application's editor open.
    pub fn reset_action_ring_profile(&mut self, key: &DeviceKey, app: &str) -> StateEvents {
        self.clear_action_ring_profile(key.as_str(), app);
        StateEvent::BindingsChanged(key.clone()).into()
    }

    /// Remove the named ring profile without touching button bindings or a
    /// different editor selection. Failed saves preserve the open editor.
    pub fn remove_action_ring_profile(&mut self, key: &DeviceKey, app: &str) -> StateEvents {
        if self.clear_action_ring_profile(key.as_str(), app)
            && self
                .action_ring_editing_apps
                .get(key.as_str())
                .is_some_and(|selected| selected == app)
        {
            self.action_ring_editing_apps.remove(key.as_str());
        }
        StateEvent::BindingsChanged(key.clone()).into()
    }

    fn clear_action_ring_profile(&mut self, key: &str, app: &str) -> bool {
        if !self
            .config
            .devices
            .get(key)
            .is_some_and(|device| device.action_ring.per_app.contains_key(app))
        {
            return true;
        }
        self.config.edit(|config| {
            if let Some(device) = config.devices.get_mut(key) {
                device.action_ring.per_app.remove(app);
            }
        });
        self.persist_and_reload("Actions Ring application profile")
    }

    /// Enable or disable the active device's Actions Ring.
    pub fn commit_action_ring_enabled(&mut self, enabled: bool) -> StateEvents {
        let events = self.for_current_device(StateEvent::BindingsChanged);
        let Some(key) = self
            .current_record()
            .and_then(DeviceRecord::persistent_config_key)
            .map(str::to_string)
        else {
            return events;
        };
        self.config
            .edit(|config| config.set_action_ring_enabled(&key, enabled));
        self.persist_and_reload("Actions Ring enabled state");
        events
    }

    /// Enable or disable hover and activation haptics for the active ring.
    pub fn commit_action_ring_haptics(&mut self, enabled: bool) -> StateEvents {
        let events = self.for_current_device(StateEvent::BindingsChanged);
        let Some(key) = self
            .current_record()
            .and_then(DeviceRecord::persistent_config_key)
            .map(str::to_string)
        else {
            return events;
        };
        self.config
            .edit(|config| config.set_action_ring_haptics(&key, enabled));
        self.persist_and_reload("Actions Ring haptics");
        events
    }

    /// Set how large the active device's ring is drawn.
    pub fn commit_action_ring_size(&mut self, size: ActionRingSize) -> StateEvents {
        let events = self.for_current_device(StateEvent::BindingsChanged);
        let Some(key) = self
            .current_record()
            .and_then(DeviceRecord::persistent_config_key)
            .map(str::to_string)
        else {
            return events;
        };
        self.config
            .edit(|config| config.set_action_ring_size(&key, size));
        self.persist_and_reload("Actions Ring size");
        events
    }
}
