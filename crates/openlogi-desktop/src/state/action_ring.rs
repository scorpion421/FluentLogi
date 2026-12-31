//! Actions Ring settings, shared vs. per-device scope, 3-level sub-ring CRUD,
//! 2-way analog slot properties, portable custom icon import, and live preview.

use std::path::Path;

use openlogi_core::binding::{
    Action, ActionRingActivationMode, ActionRingConfig, ActionRingEntry, ActionRingIcon,
    ActionRingLayout, ActionRingSize, ActionRingSlot, KeyCombo, MAX_FOLDER_DWELL_MS,
    MAX_HOLD_THRESHOLD_MS, MAX_RING_OPACITY_PERCENT, MAX_RING_TIMEOUT_SECONDS, MIN_FOLDER_DWELL_MS,
    MIN_HOLD_THRESHOLD_MS, MIN_RING_OPACITY_PERCENT, MIN_RING_TIMEOUT_SECONDS, RingAction,
    RingAdjustSpec, RingSlotAccent,
};
use openlogi_core::bindings::button_bindings_for;

use super::events::StateEvents;
use super::{AppState, DeviceKey, DeviceRecord, StateEvent};

/// Synthetic scope key used for editor state and `BindingsChanged` events when
/// editing the top-level shared Actions Ring (`Config.action_ring`).
pub(crate) const SHARED_ACTION_RING_SCOPE: &str = "__shared_action_ring__";

/// Maximum custom icon file size accepted when copying into `data/custom_icons/` (2 MiB).
const MAX_CUSTOM_ICON_BYTES: u64 = 2 * 1024 * 1024;

impl AppState {
    fn action_ring_events(&self) -> StateEvents {
        let current = self.for_current_device(StateEvent::BindingsChanged);
        let shared = StateEvent::BindingsChanged(DeviceKey::of_record(SHARED_ACTION_RING_SCOPE));
        if current.is_empty() {
            shared.into()
        } else {
            current.and(shared)
        }
    }

    /// Whether the window is explicitly viewing the top-level shared Actions Ring page.
    #[must_use]
    pub fn force_shared_action_ring_editor(&self) -> bool {
        self.force_shared_action_ring_editor
    }

    /// Pin or unpin the Actions Ring editor to the shared cross-device scope.
    pub fn set_force_shared_action_ring_editor(&mut self, shared: bool) -> StateEvents {
        self.force_shared_action_ring_editor = shared;
        self.action_ring_events()
    }

    /// Whether the selected device currently opts into a custom device-specific
    /// Actions Ring override instead of inheriting the shared ring.
    #[must_use]
    pub fn current_device_uses_custom_action_ring(&self) -> bool {
        self.current_record()
            .and_then(DeviceRecord::persistent_config_key)
            .is_some_and(|key| self.config.uses_custom_action_ring(key))
    }

    /// Whether the Actions Ring editor is currently reading and writing the
    /// shared cross-device `Config.action_ring` rather than a device override.
    #[must_use]
    pub fn editing_shared_action_ring_scope(&self) -> bool {
        self.force_shared_action_ring_editor || !self.current_device_uses_custom_action_ring()
    }

    /// Enable or disable a custom device-specific Actions Ring override on the
    /// currently selected persistent device.
    pub fn commit_use_custom_action_ring(&mut self, custom: bool) -> StateEvents {
        let events = self.action_ring_events();
        let Some(key) = self
            .current_record()
            .and_then(DeviceRecord::persistent_config_key)
            .map(str::to_owned)
        else {
            return events;
        };
        if custom {
            self.force_shared_action_ring_editor = false;
        }
        self.config
            .edit(|config| config.set_use_custom_action_ring(&key, custom));
        self.persist_and_reload("Actions Ring device override");
        events
    }

    /// Copy the shared Actions Ring layout, sub-rings, and behavior onto the
    /// selected device's custom override.
    pub fn commit_copy_shared_ring_to_device(&mut self) -> StateEvents {
        let events = self.action_ring_events();
        let Some(key) = self
            .current_record()
            .and_then(DeviceRecord::persistent_config_key)
            .map(str::to_owned)
        else {
            return events;
        };
        self.force_shared_action_ring_editor = false;
        self.config
            .edit(|config| config.copy_shared_ring_to_device(&key));
        self.persist_and_reload("copy shared Actions Ring to device");
        events
    }

    /// Promote the selected device's custom Actions Ring to the shared ring
    /// across all devices and clear its device-specific override.
    pub fn commit_promote_device_ring_to_shared(&mut self) -> StateEvents {
        let events = self.action_ring_events();
        let Some(key) = self
            .current_record()
            .and_then(DeviceRecord::persistent_config_key)
            .map(str::to_owned)
        else {
            return events;
        };
        self.config
            .edit(|config| config.promote_device_ring_to_shared(&key));
        self.persist_and_reload("apply device Actions Ring to all devices");
        events
    }

    /// Names of devices that currently maintain a custom per-device Actions Ring override.
    #[must_use]
    pub fn devices_with_custom_action_ring(&self) -> Vec<String> {
        self.devices()
            .iter()
            .filter(|record| {
                record
                    .persistent_config_key()
                    .is_some_and(|key| self.config.uses_custom_action_ring(key))
            })
            .map(|record| record.display_name.clone())
            .collect()
    }

    /// Human-readable `(device_name, control_name)` pairs currently bound to
    /// [`Action::ShowActionsRing`] across mice, keyboards, and per-app profiles.
    #[must_use]
    pub fn physical_action_ring_triggers(&self) -> Vec<(String, String)> {
        let mut out = Vec::new();
        for record in self.devices() {
            let Some(key) = record.persistent_config_key() else {
                continue;
            };
            let bindings = button_bindings_for(&self.config, Some(key), None, None);
            for (button, binding) in bindings {
                if binding.key_action() == Some(Action::ShowActionsRing) {
                    out.push((record.display_name.clone(), button.label().into_owned()));
                }
            }
        }
        for (trigger, action) in &self.config.keyboard.bindings {
            if *action == Action::ShowActionsRing {
                out.push(("Keyboard".to_owned(), trigger.to_string()));
            }
        }
        out
    }

    fn active_ring_scope_key(&self) -> String {
        if self.editing_shared_action_ring_scope() {
            SHARED_ACTION_RING_SCOPE.to_owned()
        } else {
            self.current_record()
                .and_then(DeviceRecord::persistent_config_key)
                .unwrap_or(SHARED_ACTION_RING_SCOPE)
                .to_owned()
        }
    }

    fn target_device_override_key(&self) -> Option<String> {
        (!self.editing_shared_action_ring_scope())
            .then(|| {
                self.current_record()
                    .and_then(DeviceRecord::persistent_config_key)
                    .map(str::to_owned)
            })
            .flatten()
    }

    /// Target [`DeviceKey`] passed to [`crate::features::profiles::action_ring_profile_scope_bar`].
    #[must_use]
    pub(crate) fn action_ring_profile_target_key(&self) -> Option<DeviceKey> {
        if self.editing_shared_action_ring_scope() {
            Some(DeviceKey::of_record(SHARED_ACTION_RING_SCOPE))
        } else {
            self.current_record()
                .filter(|record| record.persistent)
                .map(DeviceRecord::device_key)
        }
    }

    /// Actions Ring settings for the active scope (shared cross-device ring or
    /// the active device's custom override).
    #[must_use]
    pub fn current_action_ring(&self) -> ActionRingConfig {
        let dev_key = self.target_device_override_key();
        self.config
            .effective_action_ring(dev_key.as_deref())
            .clone()
    }

    /// Global keyboard shortcut opening the shared Actions Ring anywhere on Windows.
    #[must_use]
    pub fn shared_action_ring_shortcut(&self) -> Option<&KeyCombo> {
        self.config.action_ring.shortcut.as_ref()
    }

    /// Persist or clear the global keyboard shortcut for the Actions Ring.
    pub fn commit_action_ring_shortcut(&mut self, shortcut: Option<KeyCombo>) -> StateEvents {
        let events = self.action_ring_events();
        if self.config.action_ring.shortcut == shortcut {
            return events;
        }
        self.action_ring_hotkey_conflict = None;
        self.config.edit(|config| {
            config.action_ring.shortcut = shortcut;
        });
        if self.persist_and_reload("Actions Ring global shortcut") {
            self.refresh_action_ring_hotkey_conflict();
        }
        events
    }

    /// Ask the agent whether `RegisterHotKey` reported a conflict for the
    /// global Actions Ring shortcut.
    pub fn refresh_action_ring_hotkey_conflict(&self) {
        let _ = self.send_ipc(crate::services::ipc::QueryActionRingHotkeyConflict);
    }

    /// Latest `RegisterHotKey` conflict reported for the global Actions Ring shortcut.
    #[must_use]
    pub fn action_ring_hotkey_conflict(&self) -> Option<&str> {
        self.action_ring_hotkey_conflict.as_deref()
    }

    /// Apply a queried hotkey-conflict verdict from the background agent.
    pub fn apply_action_ring_hotkey_conflict(&mut self, conflict: Option<String>) -> StateEvents {
        if self.action_ring_hotkey_conflict == conflict {
            return StateEvents::none();
        }
        self.action_ring_hotkey_conflict = conflict;
        self.action_ring_events()
    }

    /// Ask the live background agent to open the Actions Ring at the cursor
    /// (`"Test ring now"`).
    pub fn open_action_ring_preview(&self) {
        let device_key = self.target_device_override_key();
        let _ = self.send_ipc(crate::services::ipc::OpenActionsRingPreview { device_key });
    }

    /// Application profile open in the Actions Ring editor, or `None` for the
    /// default layout.
    #[must_use]
    pub fn editing_action_ring_app(&self) -> Option<&str> {
        let scope = self.active_ring_scope_key();
        self.action_ring_editing_apps
            .get(&scope)
            .map(String::as_str)
    }

    /// Open an application-specific Actions Ring layout, or the default
    /// layout with `None`.
    pub fn set_editing_action_ring_app(&mut self, app: Option<String>) -> StateEvents {
        let events = self.action_ring_events();
        let scope = self.active_ring_scope_key();
        self.action_ring_editing_sub_rings.remove(&scope);
        if let Some(app) = app {
            self.action_ring_editing_apps.insert(scope, app);
        } else {
            self.action_ring_editing_apps.remove(&scope);
        }
        events
    }

    /// Sub-ring open in the Actions Ring editor, or `None` for the main ring.
    #[must_use]
    pub fn editing_action_ring_sub_ring(&self) -> Option<&str> {
        let scope = self.active_ring_scope_key();
        self.action_ring_editing_sub_rings
            .get(&scope)
            .map(String::as_str)
    }

    /// Select a named sub-ring to edit on the ring canvas, or `None` to return
    /// to the main ring layout.
    pub fn set_editing_action_ring_sub_ring(&mut self, sub_ring: Option<String>) -> StateEvents {
        let events = self.action_ring_events();
        let scope = self.active_ring_scope_key();
        if let Some(sub_ring) = sub_ring {
            self.action_ring_editing_sub_rings.insert(scope, sub_ring);
        } else {
            self.action_ring_editing_sub_rings.remove(&scope);
        }
        events
    }

    fn edit_target_ring(&mut self, what: &str, edit: impl FnOnce(&mut ActionRingConfig)) -> bool {
        let dev_key = self.target_device_override_key();
        self.config.edit(|config| {
            let ring = config.target_action_ring_mut(dev_key.as_deref());
            edit(ring);
            ring.sanitize_sub_ring_graph();
        });
        self.persist_and_reload(what)
    }

    /// Create a named sub-ring on the active ring scope and select it for editing.
    pub fn commit_create_action_ring_sub_ring(&mut self, name: &str) -> StateEvents {
        let events = self.action_ring_events();
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return events;
        }
        let scope = self.active_ring_scope_key();
        let sub_id = trimmed.to_owned();
        let saved = self.edit_target_ring("Actions Ring sub-ring", |ring| {
            ring.sub_rings
                .entry(sub_id.clone())
                .or_insert_with(ActionRingLayout::empty);
        });
        if saved {
            self.action_ring_editing_sub_rings.insert(scope, sub_id);
        }
        events
    }

    /// Rename an existing sub-ring and rewrite any `Action::OpenSubRing` slots
    /// referencing `old_name` across root, per-app, and nested sub-ring layouts.
    pub fn commit_rename_action_ring_sub_ring(
        &mut self,
        old_name: &str,
        new_name: &str,
    ) -> StateEvents {
        let events = self.action_ring_events();
        let trimmed = new_name.trim();
        if trimmed.is_empty() || trimmed == old_name {
            return events;
        }
        let scope = self.active_ring_scope_key();
        let dev_key = self.target_device_override_key();
        let target_name = trimmed.to_owned();
        let renamed = self.config.edit(|config| {
            let ring = config.target_action_ring_mut(dev_key.as_deref());
            if ring.sub_rings.contains_key(&target_name) {
                return false;
            }
            let Ok(next_action) = RingAction::new(Action::OpenSubRing(target_name.clone())) else {
                return false;
            };
            let Some(layout) = ring.sub_rings.remove(old_name) else {
                return false;
            };
            ring.sub_rings.insert(target_name.clone(), layout);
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
            rewrite(&mut ring.default);
            for per_app in ring.per_app.values_mut() {
                rewrite(per_app);
            }
            for sub in ring.sub_rings.values_mut() {
                rewrite(sub);
            }
            true
        });
        if renamed
            && self.persist_and_reload("Actions Ring sub-ring rename")
            && self
                .action_ring_editing_sub_rings
                .get(&scope)
                .is_some_and(|selected| selected == old_name)
        {
            self.action_ring_editing_sub_rings
                .insert(scope, target_name);
        }
        events
    }

    /// Delete a named sub-ring from the active ring scope and clear any
    /// `Action::OpenSubRing` slots pointing to it across root, per-app, and
    /// nested sub-ring layouts.
    pub fn commit_delete_action_ring_sub_ring(&mut self, name: &str) -> StateEvents {
        let events = self.action_ring_events();
        let scope = self.active_ring_scope_key();
        let saved = self.edit_target_ring("Actions Ring sub-ring removal", |ring| {
            ring.sub_rings.remove(name);
            let strip = |layout: &mut ActionRingLayout| {
                layout.slots.retain(
                    |_, entry| !matches!(entry.action(), Action::OpenSubRing(id) if id == name),
                );
            };
            strip(&mut ring.default);
            for per_app in ring.per_app.values_mut() {
                strip(per_app);
            }
            for sub in ring.sub_rings.values_mut() {
                strip(sub);
            }
        });
        if saved
            && self
                .action_ring_editing_sub_rings
                .get(&scope)
                .is_some_and(|selected| selected == name)
        {
            self.action_ring_editing_sub_rings.remove(&scope);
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
            return ring
                .sub_ring_layout(sub_id)
                .cloned()
                .unwrap_or_else(ActionRingLayout::empty);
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

    /// Set or clear a custom literal display label for `slot`.
    pub fn commit_action_ring_label(
        &mut self,
        slot: ActionRingSlot,
        label: Option<String>,
    ) -> StateEvents {
        let cleaned = label.and_then(|raw| {
            let trimmed = raw.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        });
        self.edit_action_ring_layout("Actions Ring slot label", |layout| {
            layout.set_label(slot, cleaned);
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

    /// Set or clear a custom local icon file path or portable filename (`SVG`, `PNG`, `WebP`) for one slot.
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

    /// Attach or clear a 2-way analog adjustment specification on `slot`.
    /// When `slot` is empty, automatically populates `spec.default_click_action()`
    /// so assigning a 2-way control works in one click.
    pub fn commit_action_ring_adjust(
        &mut self,
        slot: ActionRingSlot,
        adjust: Option<RingAdjustSpec>,
    ) -> StateEvents {
        self.edit_action_ring_layout("Actions Ring 2-way adjustment", |layout| {
            if let Some(spec) = &adjust
                && !layout.slots.contains_key(&slot)
                && let Ok(default_click) = RingAction::new(spec.default_click_action())
            {
                layout.set_action(slot, Some(default_click));
                layout.set_icon(slot, Some(spec.default_icon()));
            }
            layout.set_adjust(slot, adjust);
        })
    }

    /// Toggle whether clicking `slot` executes its action without closing the ring.
    pub fn commit_action_ring_keep_open(
        &mut self,
        slot: ActionRingSlot,
        keep_open: bool,
    ) -> StateEvents {
        self.edit_action_ring_layout("Actions Ring keep-open flag", |layout| {
            layout.set_keep_open(slot, keep_open);
        })
    }

    /// Set or clear a subtle Fluent 2 semantic accent tint on `slot`.
    pub fn commit_action_ring_accent(
        &mut self,
        slot: ActionRingSlot,
        accent: Option<RingSlotAccent>,
    ) -> StateEvents {
        self.edit_action_ring_layout("Actions Ring slot accent", |layout| {
            layout.set_accent(slot, accent);
        })
    }

    /// Reset custom label, custom icon, and custom accent on `slot` back to the
    /// underlying action's defaults while preserving its action and 2-way adjuster.
    pub fn commit_reset_action_ring_slot_presentation(
        &mut self,
        slot: ActionRingSlot,
    ) -> StateEvents {
        self.edit_action_ring_layout("Actions Ring slot presentation reset", |layout| {
            layout.reset_slot_presentation(slot);
        })
    }

    /// Swap two slots in the currently open Actions Ring layout (drag-and-drop
    /// or context-menu swap).
    pub fn commit_swap_action_ring_slots(
        &mut self,
        first: ActionRingSlot,
        second: ActionRingSlot,
    ) -> StateEvents {
        if first == second {
            return StateEvents::none();
        }
        self.edit_action_ring_layout("Actions Ring slot swap", |layout| {
            layout.swap_slots(first, second);
        })
    }

    /// Read the window-local copied Actions Ring slot entry, if any.
    #[must_use]
    pub fn copied_action_ring_slot(&self) -> Option<&ActionRingEntry> {
        self.copied_action_ring_slot.as_ref()
    }

    /// Store an Actions Ring slot entry in the window-local clipboard.
    pub fn copy_action_ring_slot(&mut self, entry: ActionRingEntry) -> StateEvents {
        self.copied_action_ring_slot = Some(entry);
        self.action_ring_events()
    }

    /// Paste the copied Actions Ring slot entry onto `slot` (guarding against
    /// sub-ring cycles or > 3-level nesting).
    pub fn commit_paste_action_ring_slot(&mut self, slot: ActionRingSlot) -> StateEvents {
        let Some(entry) = self.copied_action_ring_slot.clone() else {
            return StateEvents::none();
        };
        if let Action::OpenSubRing(sub_id) = entry.action() {
            let ring = self.current_action_ring();
            if !ring.can_link_sub_ring(self.editing_action_ring_sub_ring(), sub_id) {
                return StateEvents::none();
            }
        }
        self.edit_action_ring_layout("Actions Ring slot paste", |layout| {
            layout.set_entry(slot, Some(entry));
        })
    }

    /// Reset ONLY the currently open ring layout (sub-ring -> empty, app profile ->
    /// inherited default, or default root ring -> factory 8-slot layout).
    pub fn commit_reset_current_action_ring(&mut self) -> StateEvents {
        let events = self.action_ring_events();
        if let Some(sub_id) = self.editing_action_ring_sub_ring().map(str::to_owned) {
            self.edit_target_ring("Actions Ring sub-ring reset", |ring| {
                ring.sub_rings.insert(sub_id, ActionRingLayout::empty());
            });
            return events;
        }
        if let Some(app) = self.editing_action_ring_app().map(str::to_owned) {
            self.edit_target_ring("Actions Ring app profile reset", |ring| {
                ring.per_app.remove(&app);
            });
            return events;
        }
        self.edit_target_ring("Actions Ring default layout reset", |ring| {
            ring.default = ActionRingLayout::default();
        });
        events
    }

    /// Factory-reset the entire active Actions Ring scope (root layout, all
    /// sub-rings, per-app ring profiles, and behavior/visual tuning).
    pub fn commit_reset_all_action_rings(&mut self) -> StateEvents {
        let events = self.action_ring_events();
        let scope = self.active_ring_scope_key();
        let saved = self.edit_target_ring("Actions Ring full factory reset", |ring| {
            let preserved_shortcut = ring.shortcut.clone();
            *ring = ActionRingConfig::default();
            ring.shortcut = preserved_shortcut;
        });
        if saved {
            self.action_ring_editing_apps.remove(&scope);
            self.action_ring_editing_sub_rings.remove(&scope);
        }
        events
    }

    fn edit_action_ring_layout(
        &mut self,
        what: &str,
        edit: impl FnOnce(&mut ActionRingLayout),
    ) -> StateEvents {
        let events = self.action_ring_events();
        let sub_ring = self.editing_action_ring_sub_ring().map(str::to_string);
        let app = self.editing_action_ring_app().map(str::to_string);
        self.edit_target_ring(what, |ring| {
            let layout = if let Some(sub_id) = sub_ring {
                ring.sub_rings
                    .entry(sub_id)
                    .or_insert_with(ActionRingLayout::empty)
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
        let scope_key = self.profile_command_scope_key(key.as_str());
        if self.clear_action_ring_profile(key.as_str(), app)
            && self
                .action_ring_editing_apps
                .get(&scope_key)
                .is_some_and(|selected| selected == app)
        {
            self.action_ring_editing_apps.remove(&scope_key);
        }
        StateEvent::BindingsChanged(key.clone()).into()
    }

    pub(super) fn profile_command_scope_key(&self, key: &str) -> String {
        if key == SHARED_ACTION_RING_SCOPE || !self.config.uses_custom_action_ring(key) {
            SHARED_ACTION_RING_SCOPE.to_owned()
        } else {
            key.to_owned()
        }
    }

    fn clear_action_ring_profile(&mut self, key: &str, app: &str) -> bool {
        let targets_shared =
            key == SHARED_ACTION_RING_SCOPE || !self.config.uses_custom_action_ring(key);
        let present = if targets_shared {
            self.config.action_ring.per_app.contains_key(app)
        } else {
            self.config
                .devices
                .get(key)
                .is_some_and(|device| device.action_ring.per_app.contains_key(app))
        };
        if !present {
            return true;
        }
        self.config.edit(|config| {
            if targets_shared {
                config.action_ring.per_app.remove(app);
            } else if let Some(device) = config.devices.get_mut(key) {
                device.action_ring.per_app.remove(app);
            }
        });
        self.persist_and_reload("Actions Ring application profile")
    }

    /// Enable or disable the active scope's Actions Ring.
    pub fn commit_action_ring_enabled(&mut self, enabled: bool) -> StateEvents {
        let events = self.action_ring_events();
        self.edit_target_ring("Actions Ring enabled state", |ring| {
            ring.enabled = enabled;
        });
        events
    }

    /// Enable or disable hover and activation haptics for the active ring.
    pub fn commit_action_ring_haptics(&mut self, enabled: bool) -> StateEvents {
        let events = self.action_ring_events();
        self.edit_target_ring("Actions Ring haptics", |ring| {
            ring.haptics = enabled;
        });
        events
    }

    /// Set how large the active ring is drawn.
    pub fn commit_action_ring_size(&mut self, size: ActionRingSize) -> StateEvents {
        let events = self.action_ring_events();
        self.edit_target_ring("Actions Ring size", |ring| {
            ring.size = size;
        });
        events
    }

    /// Set the trigger press/release activation mode (`ClickAndHold`, `ClickOnly`, `HoldOnly`).
    pub fn commit_action_ring_activation_mode(
        &mut self,
        mode: ActionRingActivationMode,
    ) -> StateEvents {
        let events = self.action_ring_events();
        self.edit_target_ring("Actions Ring activation mode", |ring| {
            ring.activation_mode = mode;
        });
        events
    }

    /// Set the hold threshold in milliseconds (`150..=1500 ms`).
    pub fn commit_action_ring_hold_threshold_ms(&mut self, ms: u16) -> StateEvents {
        let clamped = ms.clamp(MIN_HOLD_THRESHOLD_MS, MAX_HOLD_THRESHOLD_MS);
        let events = self.action_ring_events();
        self.edit_target_ring("Actions Ring hold threshold", |ring| {
            ring.hold_threshold_ms = clamped;
        });
        events
    }

    /// Set the folder hover-dwell threshold (`0` = Off, or `120..=800 ms`).
    pub fn commit_action_ring_folder_dwell_ms(&mut self, ms: u16) -> StateEvents {
        let clamped = if ms == 0 {
            0
        } else {
            ms.clamp(MIN_FOLDER_DWELL_MS, MAX_FOLDER_DWELL_MS)
        };
        let events = self.action_ring_events();
        self.edit_target_ring("Actions Ring folder dwell", |ring| {
            ring.folder_dwell_ms = clamped;
        });
        events
    }

    /// Set the ring surface opacity (`40..=100%`).
    pub fn commit_action_ring_opacity_percent(&mut self, percent: u8) -> StateEvents {
        let clamped = percent.clamp(MIN_RING_OPACITY_PERCENT, MAX_RING_OPACITY_PERCENT);
        let events = self.action_ring_events();
        self.edit_target_ring("Actions Ring opacity", |ring| {
            ring.opacity_percent = clamped;
        });
        events
    }

    /// Set the ring auto-close timeout (`0` = Off, or `3..=60 s`).
    pub fn commit_action_ring_timeout_seconds(&mut self, seconds: u8) -> StateEvents {
        let clamped = if seconds == 0 {
            0
        } else {
            seconds.clamp(MIN_RING_TIMEOUT_SECONDS, MAX_RING_TIMEOUT_SECONDS)
        };
        let events = self.action_ring_events();
        self.edit_target_ring("Actions Ring timeout", |ring| {
            ring.timeout_seconds = clamped;
        });
        events
    }

    /// Toggle `1..8` numeric shortcut badges on the ring overlay.
    pub fn commit_action_ring_show_number_badges(&mut self, show: bool) -> StateEvents {
        let events = self.action_ring_events();
        self.edit_target_ring("Actions Ring number badges", |ring| {
            ring.show_number_badges = show;
        });
        events
    }
}

/// Validate and copy an external `.svg`, `.png`, or `.webp` icon into the
/// portable/installed `custom_icons/` folder, returning its bare portable filename.
pub(crate) fn import_custom_icon_to_data_dir(src: &Path) -> Result<String, String> {
    let ext = src
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .filter(|e| matches!(e.as_str(), "svg" | "png" | "webp"))
        .ok_or_else(|| "Unsupported icon format (choose SVG, PNG, or WebP).".to_owned())?;
    let meta = std::fs::metadata(src).map_err(|e| e.to_string())?;
    if !meta.is_file() || meta.len() == 0 {
        return Err("Selected icon file is empty.".to_owned());
    }
    if meta.len() > MAX_CUSTOM_ICON_BYTES {
        return Err("Icon file exceeds 2 MiB limit.".to_owned());
    }
    let bytes = std::fs::read(src).map_err(|e| e.to_string())?;
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in &bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    let raw_stem = src.file_stem().and_then(|s| s.to_str()).unwrap_or("icon");
    let mut clean_stem: String = raw_stem
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(24)
        .collect();
    if clean_stem.is_empty() {
        clean_stem.push_str("icon");
    }
    let filename = format!("{clean_stem}-{hash:012x}.{ext}");
    let dir = openlogi_core::paths::custom_icons_dir().map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let dest = dir.join(&filename);
    std::fs::write(&dest, &bytes).map_err(|e| e.to_string())?;
    Ok(filename)
}
