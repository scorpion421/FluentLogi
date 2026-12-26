//! AppState methods for the reusable Smart Actions 2.0 library, reverse
//! hardware-binding lookup, runtime execution status, and import/export.

use std::collections::BTreeMap;

use openlogi_core::binding::{Action, ActionRingConfig, Binding, WorkflowStep};
use openlogi_core::config::{
    SMART_ACTION_BUNDLE_VERSION, SmartAction, SmartActionBundle, SmartActionCategory,
    SmartActionRepeatMode, sanitize_smart_action_id,
};
use openlogi_ipc::SmartActionRuntimeStatus;

use super::events::StateEvents;
use super::{AppState, StateEvent};

impl AppState {
    /// All reusable Smart Actions configured in `config.toml`.
    #[must_use]
    pub fn smart_actions(&self) -> &BTreeMap<String, SmartAction> {
        &self.config.smart_actions
    }

    /// Latest running Smart Action IDs and `RegisterHotKey` shortcut conflicts
    /// reported by the background agent.
    #[must_use]
    pub fn smart_action_runtime_status(&self) -> &SmartActionRuntimeStatus {
        &self.smart_action_status
    }

    /// Ask the background agent to refresh running Smart Actions and hotkey conflicts.
    pub fn refresh_smart_action_status(&self) {
        let _ = self
            .ipc_commands
            .send(crate::services::ipc::QuerySmartActionStatus.into());
    }

    /// Adopt the latest Smart Action runtime status snapshot from the agent.
    pub(crate) fn apply_smart_action_status(
        &mut self,
        status: SmartActionRuntimeStatus,
    ) -> StateEvents {
        if self.smart_action_status == status {
            return StateEvents::none();
        }
        self.smart_action_status = status;
        StateEvent::SmartActionsChanged.into()
    }

    /// Trigger a live test execution of Smart Action `id` on the background agent.
    pub fn test_run_smart_action(&self, id: String) {
        let _ = self
            .ipc_commands
            .send(crate::services::ipc::RunSmartAction { id }.into());
    }

    /// Stop all currently executing Smart Actions (`WhileHeld`, `ToggleLoop`, sequences).
    pub fn stop_active_smart_actions(&self) {
        let _ = self
            .ipc_commands
            .send(crate::services::ipc::StopSmartActions.into());
    }

    /// Generate a unique Smart Action slug ID based on `base_name`.
    #[must_use]
    pub fn next_unique_smart_action_id(&self, base_name: &str) -> String {
        let base = {
            let slug = sanitize_smart_action_id(base_name);
            if slug.is_empty() {
                "smart-action".to_owned()
            } else {
                slug
            }
        };
        if !self.config.smart_actions.contains_key(&base) {
            return base;
        }
        let mut suffix = 2usize;
        loop {
            let candidate = format!("{base}-{suffix}");
            if !self.config.smart_actions.contains_key(&candidate) {
                return candidate;
            }
            suffix = suffix.saturating_add(1);
        }
    }

    /// Insert or update `action` in `Config.smart_actions`, persist `config.toml`,
    /// and reload the background agent so hotkeys and app triggers sync live.
    pub fn commit_upsert_smart_action(&mut self, mut action: SmartAction) -> StateEvents {
        action.repeat_mode = action.repeat_mode.clamped();
        if action.id.trim().is_empty() {
            action.id = self.next_unique_smart_action_id(&action.name);
        }
        if self.config.smart_actions.get(&action.id) == Some(&action) {
            return StateEvent::SmartActionsChanged.into();
        }
        self.config.edit(|config| {
            config
                .smart_actions
                .insert(action.id.clone(), action.clone());
        });
        self.persist_and_reload("save Smart Action");
        self.refresh_smart_action_status();
        StateEvents::from(StateEvent::SmartActionsChanged)
            .and(self.for_current_device(StateEvent::BindingsChanged))
    }

    /// Delete Smart Action `id` from `Config.smart_actions` and clear any hardware
    /// bindings that pointed directly to `Action::RunSmartAction(id)`.
    pub fn commit_remove_smart_action(&mut self, id: &str) -> StateEvents {
        if !self.config.smart_actions.contains_key(id) {
            return StateEvents::none();
        }
        let target_id = id.to_owned();
        self.config.edit(|config| {
            config.smart_actions.remove(&target_id);
            prune_smart_action_references(config, &target_id);
        });
        self.refresh_binding_projections();
        self.persist_and_reload("delete Smart Action");
        self.refresh_smart_action_status();
        StateEvents::from(StateEvent::SmartActionsChanged)
            .and(self.for_current_device(StateEvent::BindingsChanged))
    }

    /// Save an inline `Action::Workflow` step list into the reusable Smart Actions
    /// library and return `(created_id, events)`.
    pub fn commit_save_workflow_as_smart_action(
        &mut self,
        name: &str,
        steps: Vec<WorkflowStep>,
    ) -> (String, StateEvents) {
        let clean_name = if name.trim().is_empty() {
            "Saved workflow".to_owned()
        } else {
            name.trim().to_owned()
        };
        let id = self.next_unique_smart_action_id(&clean_name);
        let action = SmartAction {
            id: id.clone(),
            name: clean_name,
            description: None,
            icon: None,
            enabled: true,
            category: SmartActionCategory::General,
            triggers: Vec::new(),
            repeat_mode: SmartActionRepeatMode::Once,
            steps,
        };
        let events = self.commit_upsert_smart_action(action);
        (id, events)
    }

    /// Export all Smart Actions (or a single action when `only_id` is `Some`) as a
    /// portable [`SmartActionBundle`].
    #[must_use]
    pub fn export_smart_action_bundle(&self, only_id: Option<&str>) -> SmartActionBundle {
        let smart_actions = match only_id {
            Some(id) => self
                .config
                .smart_actions
                .get(id)
                .cloned()
                .map(|item| (id.to_owned(), item))
                .into_iter()
                .collect(),
            None => self.config.smart_actions.clone(),
        };
        SmartActionBundle {
            bundle_version: SMART_ACTION_BUNDLE_VERSION,
            smart_actions,
        }
    }

    /// Import `bundle` into `Config.smart_actions` (`overwrite = false` assigns
    /// unique suffixed IDs on collision; `overwrite = true` replaces matching IDs).
    pub fn commit_import_smart_action_bundle(
        &mut self,
        bundle: &SmartActionBundle,
        overwrite: bool,
    ) -> (usize, StateEvents) {
        let mut count = 0usize;
        let mut staged: Vec<SmartAction> = Vec::with_capacity(bundle.smart_actions.len());
        for raw in bundle.smart_actions.values() {
            let mut item = raw.clone();
            item.repeat_mode = item.repeat_mode.clamped();
            let base_id = sanitize_smart_action_id(&item.id);
            item.id = if base_id.is_empty() {
                self.next_unique_smart_action_id(&item.name)
            } else if !overwrite
                && (self.config.smart_actions.contains_key(&base_id)
                    || staged.iter().any(|s| s.id == base_id))
            {
                let mut suffix = 2usize;
                loop {
                    let cand = format!("{base_id}-{suffix}");
                    if !self.config.smart_actions.contains_key(&cand)
                        && !staged.iter().any(|s| s.id == cand)
                    {
                        break cand;
                    }
                    suffix = suffix.saturating_add(1);
                }
            } else {
                base_id
            };
            staged.push(item);
        }
        if staged.is_empty() {
            return (0, StateEvents::none());
        }
        self.config.edit(|config| {
            for item in staged {
                config.smart_actions.insert(item.id.clone(), item);
                count += 1;
            }
        });
        self.persist_and_reload("import Smart Actions");
        self.refresh_smart_action_status();
        (
            count,
            StateEvents::from(StateEvent::SmartActionsChanged)
                .and(self.for_current_device(StateEvent::BindingsChanged)),
        )
    }

    /// Collect human-readable badges for every hardware button, keyboard key,
    /// Actions Ring slot, Touchpad gesture, or Crown control currently bound to
    /// `Action::RunSmartAction(target_id)`.
    #[must_use]
    pub fn bound_hardware_for_smart_action(&self, target_id: &str) -> Vec<String> {
        let mut out = Vec::new();
        let matches_target =
            |act: &Action| matches!(act, Action::RunSmartAction(id) if id == target_id);

        for (dev_key, dev) in &self.config.devices {
            let dev_label = self
                .devices
                .records
                .iter()
                .find(|r| r.persistent_config_key() == Some(dev_key.as_str()))
                .map(|r| r.display_name.clone())
                .or_else(|| dev.identity.as_ref().map(|i| i.display_name.clone()))
                .unwrap_or_else(|| dev_key.clone());

            for (btn, binding) in &dev.bindings {
                if binding_references_target(binding, &matches_target) {
                    out.push(format!("{dev_label}: {btn}"));
                }
            }
            for (btn, act) in &dev.gshift_bindings {
                if matches_target(act) {
                    out.push(format!("{dev_label} (Shift): {btn}"));
                }
            }
            for (app, map) in &dev.per_app_bindings {
                for (btn, binding) in map {
                    if binding_references_target(binding, &matches_target) {
                        out.push(format!("{dev_label} ({app}): {btn}"));
                    }
                }
            }
            for (dir, act) in &dev.fn_freehand_gestures {
                if matches_target(act) {
                    out.push(format!("{dev_label} (Fn motion): {dir:?}"));
                }
            }
            for (app, map) in &dev.per_app_fn_freehand_gestures {
                for (dir, act) in map {
                    if matches_target(act) {
                        out.push(format!("{dev_label} ({app} Fn motion): {dir:?}"));
                    }
                }
            }
            if let Some(crown) = &dev.crown {
                for (label, act) in [
                    ("Crown press", &crown.short_press),
                    ("Crown long press", &crown.long_press),
                    ("Crown tap", &crown.tap),
                    ("Crown double tap", &crown.double_tap),
                ] {
                    if matches_target(act) {
                        out.push(format!("{dev_label}: {label}"));
                    }
                }
                for (app, ovr) in &crown.per_app {
                    if ovr.short_press.as_ref().is_some_and(matches_target) {
                        out.push(format!("{dev_label} ({app}): Crown press"));
                    }
                }
            }
            if let Some(tp) = &dev.touchpad {
                for (dir, act) in &tp.three_finger_gestures {
                    if matches_target(act) {
                        out.push(format!("{dev_label}: Touchpad {dir:?}"));
                    }
                }
            }
            if dev.use_custom_action_ring {
                collect_ring_references(&dev_label, &dev.action_ring, target_id, &mut out);
            }
        }
        for (trigger, act) in &self.config.keyboard.bindings {
            if matches_target(act) {
                out.push(format!("Keyboard: {trigger}"));
            }
        }
        collect_ring_references(
            "Actions Ring",
            &self.config.action_ring,
            target_id,
            &mut out,
        );
        out
    }
}

fn binding_references_target(binding: &Binding, pred: &impl Fn(&Action) -> bool) -> bool {
    match binding {
        Binding::Single(act) => pred(act),
        Binding::LongPress(lp) => pred(lp.short()) || pred(lp.long()),
        Binding::Gesture(map) => map.values().any(pred),
        Binding::WheelHold(wh) => pred(wh.click()),
    }
}

fn collect_ring_references(
    scope_name: &str,
    ring: &ActionRingConfig,
    target_id: &str,
    out: &mut Vec<String>,
) {
    for (slot, entry) in &ring.default.slots {
        if matches!(entry.action(), Action::RunSmartAction(id) if id == target_id) {
            out.push(format!("{scope_name}: #{num}", num = slot.number_badge()));
        }
    }
    for (app_name, layout) in &ring.per_app {
        for (slot, entry) in &layout.slots {
            if matches!(entry.action(), Action::RunSmartAction(id) if id == target_id) {
                out.push(format!(
                    "{scope_name} ({app_name}): #{num}",
                    num = slot.number_badge()
                ));
            }
        }
    }
    for (sub_name, sub) in &ring.sub_rings {
        for (slot, entry) in &sub.slots {
            if matches!(entry.action(), Action::RunSmartAction(id) if id == target_id) {
                out.push(format!(
                    "{scope_name} ({sub_name}): #{num}",
                    num = slot.number_badge()
                ));
            }
        }
    }
}

fn prune_binding_map(
    bindings: &mut BTreeMap<openlogi_core::binding::ButtonId, Binding>,
    is_target: &impl Fn(&Action) -> bool,
) {
    use openlogi_core::binding::{LongPressBinding, WheelHoldBinding};

    bindings.retain(|_, binding| match binding {
        Binding::Single(act) => !is_target(act),
        Binding::LongPress(lp) => {
            let short = if is_target(lp.short()) {
                Action::None
            } else {
                lp.short().clone()
            };
            let long = if is_target(lp.long()) {
                Action::None
            } else {
                lp.long().clone()
            };
            if matches!((&short, &long), (Action::None, Action::None)) {
                false
            } else {
                *lp = LongPressBinding::with_threshold_ms(short, long, lp.threshold_ms());
                true
            }
        }
        Binding::Gesture(map) => {
            map.retain(|_, act| !is_target(act));
            !map.is_empty()
        }
        Binding::WheelHold(wh) => {
            if is_target(wh.click()) {
                *wh = WheelHoldBinding::horizontal_scroll(Action::None);
            }
            true
        }
    });
}

fn prune_smart_action_references(config: &mut openlogi_core::config::Config, target_id: &str) {
    let is_target = |act: &Action| matches!(act, Action::RunSmartAction(id) if id == target_id);
    config.keyboard.bindings.retain(|_, act| !is_target(act));
    prune_ring_config(&mut config.action_ring, &is_target);

    for dev in config.devices.values_mut() {
        prune_binding_map(&mut dev.bindings, &is_target);
        for map in dev.disabled_gestures.values_mut() {
            map.retain(|_, act| !is_target(act));
        }
        dev.disabled_gestures.retain(|_, map| !map.is_empty());
        dev.gshift_bindings.retain(|_, act| !is_target(act));
        for map in dev.per_app_bindings.values_mut() {
            prune_binding_map(map, &is_target);
        }
        dev.per_app_bindings.retain(|_, map| !map.is_empty());
        dev.fn_freehand_gestures.retain(|_, act| !is_target(act));
        for map in dev.per_app_fn_freehand_gestures.values_mut() {
            map.retain(|_, act| !is_target(act));
        }
        dev.per_app_fn_freehand_gestures
            .retain(|_, map| !map.is_empty());
        if let Some(crown) = &mut dev.crown {
            for act in [
                &mut crown.short_press,
                &mut crown.long_press,
                &mut crown.tap,
                &mut crown.double_tap,
            ] {
                if is_target(act) {
                    *act = Action::None;
                }
            }
            for ovr in crown.per_app.values_mut() {
                if ovr.short_press.as_ref().is_some_and(is_target) {
                    ovr.short_press = None;
                }
            }
            crown.per_app.retain(|_, ovr| !ovr.is_empty());
        }
        if let Some(tp) = &mut dev.touchpad {
            tp.three_finger_gestures.retain(|_, act| !is_target(act));
        }
        prune_ring_config(&mut dev.action_ring, &is_target);
    }
}

fn prune_ring_config(ring: &mut ActionRingConfig, is_target: &impl Fn(&Action) -> bool) {
    ring.default.slots.retain(|_, e| !is_target(e.action()));
    for layout in ring.per_app.values_mut() {
        layout.slots.retain(|_, e| !is_target(e.action()));
    }
    for layout in ring.sub_rings.values_mut() {
        layout.slots.retain(|_, e| !is_target(e.action()));
    }
}
