//! Mouse, gesture, and keyboard binding commits.

use std::collections::{BTreeMap, BTreeSet};

use openlogi_core::binding::{
    Action, Binding, ButtonId, GamingLayout, GestureDirection, KeypadPage, LongPressBinding,
    PRIMARY_CLICK_CANDIDATES, WarningTier, WheelHoldBinding, atomic_swap_primary_click_actions,
    atomic_swap_primary_clicks, default_binding, default_binding_for, default_binding_on,
    ensures_reachable_left_click, warning_tier_for_button,
};
use openlogi_core::bindings::{
    bindings_for, button_bindings_for, hidpp_gesture_maps_for, oshook_gestures_for,
};
use openlogi_core::config::{Config, KeyTrigger};
use tracing::debug;

use crate::features::mouse::thumbwheel::{ThumbwheelPair, ThumbwheelPreset};
use crate::state::devices::DeviceRecord;

use super::events::StateEvents;
use super::{AppState, DeviceKey, StateEvent};

/// The per-app profile and/or G-Shift (`MX-Shift`) layer being edited, tied to
/// the device it was opened for so it never carries over to another mouse.
struct EditingScope {
    persistent_key: String,
    app: Option<String>,
    gshift: bool,
}

/// Binding-editor state projected from the persisted configuration.
pub(super) struct BindingState {
    editing_scope: Option<EditingScope>,
    /// The hotspot the user most recently armed by clicking.
    active_button: Option<ButtonId>,
    /// Effective bindings for the selected device and open profile.
    button_bindings: BTreeMap<ButtonId, Action>,
    /// Effective per-direction gesture bindings in the active editing scope.
    gesture_bindings: BTreeMap<ButtonId, BTreeMap<GestureDirection, Action>>,
    /// Buttons whose hold turns the main wheel into a virtual thumb wheel in
    /// the active editing scope.
    wheel_hold_buttons: BTreeSet<ButtonId>,
    /// Overridden click/short actions in the active per-app or MX-Shift layer,
    /// or `None` when viewing the Default profile.
    overridden_actions: Option<BTreeMap<ButtonId, Action>>,
    /// Global keyboard F-key bindings (Esc + F1-F19).
    keyboard_bindings: BTreeMap<KeyTrigger, Action>,
}

impl BindingState {
    pub(super) fn new(
        config: &Config,
        persistent_key: Option<&str>,
        layout: Option<&GamingLayout>,
    ) -> Self {
        let mut state = Self {
            editing_scope: None,
            active_button: None,
            button_bindings: BTreeMap::new(),
            gesture_bindings: BTreeMap::new(),
            wheel_hold_buttons: BTreeSet::new(),
            overridden_actions: None,
            keyboard_bindings: config.keyboard.bindings.clone(),
        };
        state.refresh_device(config, persistent_key, layout);
        state
    }

    fn scope_for(&self, persistent_key: Option<&str>) -> Option<&EditingScope> {
        let key = persistent_key?;
        self.editing_scope
            .as_ref()
            .filter(|scope| scope.persistent_key == key)
    }

    fn editing_app<'a>(&'a self, persistent_key: Option<&str>) -> Option<&'a str> {
        self.scope_for(persistent_key)
            .and_then(|scope| scope.app.as_deref())
    }

    fn editing_gshift(&self, persistent_key: Option<&str>) -> bool {
        self.scope_for(persistent_key)
            .is_some_and(|scope| scope.gshift)
    }

    fn set_app(
        &mut self,
        config: &Config,
        persistent_key: Option<&str>,
        layout: Option<&GamingLayout>,
        app: Option<String>,
    ) {
        let prev_gshift = self.editing_gshift(persistent_key);
        self.editing_scope = persistent_key.and_then(|key| {
            (app.is_some() || prev_gshift).then(|| EditingScope {
                persistent_key: key.to_string(),
                app,
                gshift: prev_gshift,
            })
        });
        self.refresh_device(config, persistent_key, layout);
    }

    fn set_gshift(
        &mut self,
        config: &Config,
        persistent_key: Option<&str>,
        layout: Option<&GamingLayout>,
        gshift: bool,
    ) {
        let prev_app = self.editing_app(persistent_key).map(str::to_owned);
        self.editing_scope = persistent_key.and_then(|key| {
            (prev_app.is_some() || gshift).then(|| EditingScope {
                persistent_key: key.to_string(),
                app: prev_app,
                gshift,
            })
        });
        self.refresh_device(config, persistent_key, layout);
    }

    /// Rebuild the projections for the device `persistent_key`, whose
    /// G-series `layout` names the stock functions of its unset G buttons.
    fn refresh_device(
        &mut self,
        config: &Config,
        persistent_key: Option<&str>,
        layout: Option<&GamingLayout>,
    ) {
        let gshift = self.editing_gshift(persistent_key);
        let editing_app = if gshift {
            None
        } else {
            self.editing_app(persistent_key).map(str::to_owned)
        };
        let app = editing_app.as_deref();
        let mut button_bindings = bindings_for(config, persistent_key, app, layout);
        let gesture_bindings = if gshift {
            gshift_gesture_maps_for(config, persistent_key)
        } else {
            gesture_maps_for(config, persistent_key, app)
        };
        if gshift {
            if let Some(layer) = persistent_key.and_then(|key| config.gshift_overrides(key)) {
                button_bindings.extend(layer.clone());
            }
            for (&button, map) in &gesture_bindings {
                let click = map
                    .get(&GestureDirection::Click)
                    .cloned()
                    .unwrap_or_else(|| default_binding_on(layout, button));
                button_bindings.insert(button, click);
            }
        }
        self.button_bindings = button_bindings;
        self.gesture_bindings = gesture_bindings;
        self.wheel_hold_buttons = if gshift {
            BTreeSet::new()
        } else {
            persistent_key.map_or_else(BTreeSet::new, |key| {
                config
                    .effective_bindings(key, app)
                    .into_iter()
                    .filter_map(|(button, binding)| binding.is_wheel_hold().then_some(button))
                    .collect()
            })
        };
        self.overridden_actions = if gshift {
            persistent_key.and_then(|key| config.gshift_overrides(key).cloned())
        } else if let (Some(key), Some(app_key)) = (persistent_key, app) {
            config.per_app_overrides(key, app_key).map(|overrides| {
                overrides
                    .iter()
                    .map(|(&button, binding)| {
                        let action = match binding {
                            Binding::Gesture(map) => map
                                .get(&GestureDirection::Click)
                                .cloned()
                                .unwrap_or_else(|| default_binding_on(layout, button)),
                            other => other.click_action(),
                        };
                        (button, action)
                    })
                    .collect()
            })
        } else {
            None
        };
    }

    fn restore(
        &mut self,
        config: &Config,
        persistent_key: Option<&str>,
        layout: Option<&GamingLayout>,
    ) {
        self.refresh_device(config, persistent_key, layout);
        self.keyboard_bindings = config.keyboard.bindings.clone();
    }
}

fn gesture_maps_for(
    config: &Config,
    persistent_key: Option<&str>,
    app: Option<&str>,
) -> BTreeMap<ButtonId, BTreeMap<GestureDirection, Action>> {
    let Some(key) = persistent_key else {
        return BTreeMap::new();
    };
    let mut maps = hidpp_gesture_maps_for(config, Some(key), app);
    maps.extend(oshook_gestures_for(config, Some(key), app));
    maps
}

fn gshift_gesture_maps_for(
    config: &Config,
    persistent_key: Option<&str>,
) -> BTreeMap<ButtonId, BTreeMap<GestureDirection, Action>> {
    let Some(key) = persistent_key else {
        return BTreeMap::new();
    };
    config
        .gshift_gesture_bindings(key)
        .iter()
        .map(|(&button, stored_map)| {
            let mut map = stored_map.clone();
            if button.is_hidpp_gesture_source() || button.is_tilt_button() {
                let mut binding = Binding::Gesture(map);
                binding.fill_gesture_defaults();
                map = match binding {
                    Binding::Gesture(filled) => filled,
                    _ => BTreeMap::new(),
                };
            }
            (button, map)
        })
        .collect()
}

fn is_stored_binding_customized(
    layout: Option<&GamingLayout>,
    button: ButtonId,
    binding: &Binding,
) -> bool {
    match button {
        ButtonId::Control(_) | ButtonId::Grid(_) | ButtonId::GKey(_) | ButtonId::ModeKey(_) => true,
        ButtonId::GestureButton => match binding {
            Binding::Gesture(map) => GestureDirection::ALL.into_iter().any(|direction| {
                map.get(&direction)
                    != Some(&openlogi_core::binding::default_gesture_binding(direction))
            }),
            _ => true,
        },
        other => {
            *binding != Binding::Single(openlogi_core::binding::default_binding_on(layout, other))
        }
    }
}

/// Write both halves of a thumb-wheel preset into `app`'s profile, or the
/// device's global bindings when `app` is `None`.
pub(super) fn apply_thumbwheel_pair(
    button_bindings: &mut BTreeMap<ButtonId, Action>,
    config: &mut openlogi_core::config::Config,
    persistent_key: Option<&str>,
    app: Option<&str>,
    pair: ThumbwheelPair,
) -> bool {
    button_bindings.insert(ButtonId::ThumbwheelScrollDown, pair.backward.clone());
    button_bindings.insert(ButtonId::ThumbwheelScrollUp, pair.forward.clone());

    let Some(key) = persistent_key else {
        return false;
    };
    for (button, action) in [
        (ButtonId::ThumbwheelScrollDown, pair.backward),
        (ButtonId::ThumbwheelScrollUp, pair.forward),
    ] {
        match app {
            Some(app) => config.set_per_app_binding(key, app, button, Some(action)),
            None => config.set_binding(key, button, Binding::Single(action)),
        }
    }
    true
}

/// Which bindings the mouse editor edits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BindingLayer {
    /// The normal bindings, or an app profile's.
    Normal,
    /// The bindings used while G-Shift is held.
    GShift,
}

impl AppState {
    /// The application whose profile the binding panels are editing, or `None`
    /// for the device's global profile.
    #[must_use]
    pub fn editing_app(&self) -> Option<&str> {
        self.bindings.editing_app(
            self.current_record()
                .and_then(DeviceRecord::persistent_config_key),
        )
    }

    /// Edit `app`'s profile for the active device, or its global profile with
    /// `None`. Re-derives the editor projections without persisting this
    /// window-local choice.
    pub fn set_editing_app(&mut self, app: Option<String>) -> StateEvents {
        let key = self
            .current_record()
            .and_then(DeviceRecord::persistent_config_key)
            .map(str::to_string);
        let layout = self.current_gaming_layout();
        self.bindings
            .set_app(&self.config, key.as_deref(), layout, app);
        self.pointer.dpi = self
            .editing_app_dpi_override()
            .unwrap_or_else(|| self.dpi_for_current());
        self.for_current_device(StateEvent::BindingsChanged)
            .and(self.for_current_device(StateEvent::DpiChanged))
            .and(self.for_current_device(StateEvent::PointerSpeedChanged))
            .and(self.for_current_device(StateEvent::SmartShiftChanged))
    }

    /// Open, in the button and the Actions Ring editors, the profile the
    /// active device runs the foreground application `app` under - matched as
    /// the agent matches it, so an `exe:` or alias profile that already covers
    /// `app` opens rather than a new draft keyed by `app` itself.
    pub fn open_app_profile(&mut self, app: &str) -> StateEvents {
        let Some(key) = self
            .current_record()
            .and_then(DeviceRecord::persistent_config_key)
        else {
            return StateEvents::none();
        };
        let buttons = self
            .config
            .app_profile_for(key, app)
            .unwrap_or(app)
            .to_owned();
        let ring = self
            .config
            .effective_action_ring(Some(key))
            .profile_for(&self.config.apps, app)
            .unwrap_or(app)
            .to_owned();
        self.set_editing_app(Some(buttons))
            .and(self.set_editing_action_ring_app(Some(ring)))
    }

    /// Which bindings the mouse editor edits.
    #[must_use]
    pub fn binding_layer(&self) -> BindingLayer {
        if self.bindings.editing_gshift(
            self.current_record()
                .and_then(DeviceRecord::persistent_config_key),
        ) {
            BindingLayer::GShift
        } else {
            BindingLayer::Normal
        }
    }

    pub fn set_binding_layer(&mut self, layer: BindingLayer) -> StateEvents {
        let key = self
            .current_record()
            .and_then(DeviceRecord::persistent_config_key)
            .map(str::to_string);
        let layout = self.current_gaming_layout();
        self.bindings.set_gshift(
            &self.config,
            key.as_deref(),
            layout,
            layer == BindingLayer::GShift,
        );
        self.for_current_device(StateEvent::BindingsChanged)
    }

    /// The hotspot most recently armed in the mouse editor.
    #[must_use]
    pub fn active_button(&self) -> Option<ButtonId> {
        self.bindings.active_button
    }

    /// Effective mouse bindings for the selected device and open profile.
    #[must_use]
    pub fn button_bindings(&self) -> &BTreeMap<ButtonId, Action> {
        &self.bindings.button_bindings
    }

    /// Device-global gesture direction maps for the selected device.
    #[must_use]
    pub fn gesture_bindings(&self) -> &BTreeMap<ButtonId, BTreeMap<GestureDirection, Action>> {
        &self.bindings.gesture_bindings
    }

    /// The selected device's buttons that hold the wheel to scroll sideways.
    /// Device-level like [`Self::gesture_bindings`], so it does not vary with
    /// the profile this window has open.
    #[must_use]
    pub fn wheel_hold_buttons(&self) -> &BTreeSet<ButtonId> {
        &self.bindings.wheel_hold_buttons
    }

    /// Global keyboard F-key bindings.
    #[must_use]
    pub fn keyboard_bindings(&self) -> &BTreeMap<KeyTrigger, Action> {
        &self.bindings.keyboard_bindings
    }

    /// The last of the selected device's keypad binding pages - its page
    /// count; one for any device that never had more.
    #[must_use]
    pub fn current_keypad_pages(&self) -> KeypadPage {
        self.current_record()
            .and_then(DeviceRecord::persistent_config_key)
            .map_or(KeypadPage::FIRST, |key| self.config.keypad_pages(key))
    }

    /// What each of the selected keypad's grid keys shows in the open
    /// profile ([`Binding::key_action`]) - the face the agent paints on its
    /// LCD. A key that does nothing is absent.
    ///
    /// Unlike [`Self::button_bindings`], a long press with only its long arm
    /// set shows that arm.
    #[must_use]
    pub fn keypad_key_actions(&self) -> BTreeMap<ButtonId, Action> {
        let key = self
            .current_record()
            .and_then(DeviceRecord::persistent_config_key);
        button_bindings_for(&self.config, key, self.editing_app(), None)
            .into_iter()
            .filter(|(button, _)| button.grid_slot().is_some())
            .filter_map(|(button, binding)| Some((button, binding.key_action()?)))
            .collect()
    }

    /// Whether the selected keypad binds any key on `page` in any profile -
    /// what removing that page would drop.
    #[must_use]
    pub fn current_keypad_page_binds(&self, page: KeypadPage) -> bool {
        self.current_record()
            .and_then(DeviceRecord::persistent_config_key)
            .is_some_and(|key| self.config.keypad_page_binds(key, page))
    }

    /// Give the selected keypad pages `1..=last`, persist it, and have the
    /// agent reload. Shrinking drops the removed pages' grid bindings (see
    /// [`Config::set_keypad_pages`]); the binding projection is refreshed so
    /// the editor and the paging buttons' seeded actions follow at once.
    pub fn commit_keypad_pages(&mut self, last: KeypadPage) -> StateEvents {
        let events = self.for_current_device(StateEvent::BindingsChanged);
        let Some(key) = self
            .current_record()
            .and_then(DeviceRecord::persistent_config_key)
            .map(str::to_string)
        else {
            debug!("no persistent device key - keypad pages not stored");
            return StateEvents::default();
        };
        self.config
            .edit(|config| config.set_keypad_pages(&key, last));
        self.refresh_binding_projections();
        self.persist_and_reload("keypad pages");
        events
    }

    pub(super) fn refresh_binding_projections(&mut self) {
        let key = self
            .current_record()
            .and_then(DeviceRecord::persistent_config_key)
            .map(str::to_string);
        let layout = self.current_gaming_layout();
        self.bindings
            .refresh_device(&self.config, key.as_deref(), layout);
    }

    pub(super) fn restore_binding_projections(&mut self) {
        let key = self
            .current_record()
            .and_then(DeviceRecord::persistent_config_key)
            .map(str::to_string);
        let layout = self.current_gaming_layout();
        self.bindings.restore(&self.config, key.as_deref(), layout);
    }

    /// Update a single binding in memory, on disk, and in the shared hook
    /// map for the currently selected device - in whichever profile
    /// [`AppState::editing_app`] has open.
    ///
    /// Enforces the Stage 0 `Last-Left-Click-Standing` invariant on primary
    /// click candidates and arms the 15-second automatic revert countdown when
    /// modifying a Tier 2 critical control to a non-default binding.
    ///
    /// In the global profile a long-press button keeps its long action and a
    /// wheel-hold button keeps holding the wheel: the picked action replaces
    /// only the short or click action.
    ///
    /// Disk failures restore the persisted projection and surface a config
    /// error instead of crashing the UI thread.
    pub fn commit_binding(&mut self, button: ButtonId, action: Action) -> StateEvents {
        let events = self.for_current_device(StateEvent::BindingsChanged);
        if matches!(button, ButtonId::LeftClick | ButtonId::RightClick)
            && action.requires_power_confirmation()
        {
            debug!(
                ?button,
                ?action,
                "refusing confirmation-gated power action on primary mouse click"
            );
            return events;
        }
        let Some(key) = self
            .current_record()
            .and_then(DeviceRecord::persistent_config_key)
            .map(str::to_string)
        else {
            self.bindings.button_bindings.insert(button, action);
            debug!(
                ?button,
                "no persistent device key - binding kept in memory only"
            );
            return events;
        };
        let gshift = self.binding_layer() == BindingLayer::GShift;
        let app = (!gshift).then(|| self.editing_app().map(str::to_string)).flatten();
        let layout = self.current_gaming_layout();
        self.last_applied_to_all_apps = None;

        let shape_source = if let Some(app_key) = app.as_deref() {
            self.config
                .per_app_overrides(&key, app_key)
                .and_then(|m| m.get(&button))
                .cloned()
                .or_else(|| {
                    self.bindings
                        .wheel_hold_buttons
                        .contains(&button)
                        .then(|| Binding::WheelHold(WheelHoldBinding::horizontal_scroll(action.clone())))
                })
        } else if gshift {
            None
        } else {
            self.config.stored_bindings(&key).get(&button).cloned()
        };
        let next_binding = match shape_source {
            Some(Binding::LongPress(lp)) => Binding::LongPress(LongPressBinding::with_threshold_ms(
                action.clone(),
                lp.long().clone(),
                lp.threshold_ms(),
            )),
            Some(Binding::WheelHold(_)) => {
                Binding::WheelHold(WheelHoldBinding::horizontal_scroll(action.clone()))
            }
            _ => Binding::Single(action.clone()),
        };

        // Stage 0 invariant: Last-Left-Click-Standing.
        if PRIMARY_CLICK_CANDIDATES.contains(&button) {
            let mut candidate = self.effective_bindings_for_safety(&key, app.as_deref(), gshift);
            candidate.insert(button, next_binding.clone());
            if !self.candidate_preserves_left_click(&key, &candidate) {
                self.safety.last_left_click_blocked =
                    Some(tr!("safety.last_left_click_blocked").to_string());
                return events;
            }
        }
        self.safety.last_left_click_blocked = None;

        let previous_config = (*self.config).clone();
        let is_default_action = match button {
            ButtonId::Control(_) => false,
            other => action == default_binding_on(layout, other),
        };
        let needs_revert_countdown =
            !is_default_action && warning_tier_for_button(button) == WarningTier::CautionRevert15s;

        self.bindings.button_bindings.insert(button, action.clone());
        self.config.edit(|config| {
            if let Some(app) = app {
                config.set_per_app_full_binding(&key, &app, button, Some(next_binding));
            } else if gshift {
                config.clear_gshift_gesture_binding(&key, button);
                config.set_gshift_binding(&key, button, Some(action));
            } else {
                config.set_binding(&key, button, next_binding);
            }
        });
        self.refresh_binding_projections();
        if self.persist_and_reload("binding") && needs_revert_countdown {
            let _ = self.arm_safety_revert(previous_config);
        }
        events
    }

    /// Return all `0x1b04` CIDs that currently have a saved custom binding on
    /// the active device across Default, G-Shift/MX-Shift, or per-app scopes.
    #[must_use]
    pub fn current_bound_control_cids(&self) -> std::collections::HashSet<u16> {
        let mut cids = std::collections::HashSet::new();
        for button in self.bindings.button_bindings.keys() {
            if let Some(cid) = button.cid() {
                cids.insert(cid.raw());
            }
        }
        if let Some(key) = self
            .current_record()
            .and_then(DeviceRecord::persistent_config_key)
            && let Some(device) = self.config.devices.get(key)
        {
            for button in device.bindings.keys() {
                if let Some(cid) = button.cid() {
                    cids.insert(cid.raw());
                }
            }
            for button in device.gshift_bindings.keys() {
                if let Some(cid) = button.cid() {
                    cids.insert(cid.raw());
                }
            }
            for button in device.gshift_gesture_bindings.keys() {
                if let Some(cid) = button.cid() {
                    cids.insert(cid.raw());
                }
            }
            for overrides in device.per_app_bindings.values() {
                for button in overrides.keys() {
                    if let Some(cid) = button.cid() {
                        cids.insert(cid.raw());
                    }
                }
            }
        }
        cids
    }

    /// Return the full effective [`Binding`] for `button` in the active
    /// editing scope (`Default`, open `App` profile, or `G-Shift` layer).
    #[must_use]
    pub fn current_full_binding(&self, button: ButtonId) -> Option<Binding> {
        let key = self
            .current_record()
            .and_then(DeviceRecord::persistent_config_key)?;
        if self.binding_layer() == BindingLayer::GShift {
            if let Some(map) = self.config.gshift_gesture_bindings(key).get(&button) {
                return Some(Binding::Gesture(map.clone()));
            }
            return self
                .config
                .gshift_overrides(key)
                .and_then(|map| map.get(&button))
                .cloned()
                .map(Binding::Single);
        }
        if let Some(app) = self.editing_app() {
            return self
                .config
                .effective_bindings(key, Some(app))
                .remove(&button);
        }
        self.config.stored_bindings(key).get(&button).cloned()
    }

    /// Commit a `Tap & Long Press` binding (short tap action, long press
    /// action, and optional threshold in ms) for `button` in the Default or
    /// open per-application profile. Enforces `Last-Left-Click-Standing` and
    /// arms the 15s revert countdown on Tier 2 controls.
    pub fn commit_long_press_binding(
        &mut self,
        button: ButtonId,
        short: Action,
        long: Action,
        threshold_ms: Option<u16>,
    ) -> StateEvents {
        let events = self.for_current_device(StateEvent::BindingsChanged);
        if self.binding_layer() == BindingLayer::GShift {
            return events;
        }
        if matches!(button, ButtonId::LeftClick | ButtonId::RightClick)
            && (short.requires_power_confirmation() || long.requires_power_confirmation())
        {
            debug!(
                ?button,
                "refusing confirmation-gated power action on primary mouse click long-press"
            );
            return events;
        }
        let Some(key) = self
            .current_record()
            .and_then(DeviceRecord::persistent_config_key)
            .map(str::to_string)
        else {
            return events;
        };
        self.last_applied_to_all_apps = None;
        let app = self.editing_app().map(str::to_string);
        let binding = Binding::LongPress(LongPressBinding::with_threshold_ms(
            short,
            long,
            threshold_ms,
        ));
        if PRIMARY_CLICK_CANDIDATES.contains(&button) {
            let mut candidate = self.effective_bindings_for_safety(&key, app.as_deref(), false);
            candidate.insert(button, binding.clone());
            if !self.candidate_preserves_left_click(&key, &candidate) {
                self.safety.last_left_click_blocked =
                    Some(tr!("safety.last_left_click_blocked").to_string());
                return events;
            }
        }
        self.safety.last_left_click_blocked = None;
        let previous_config = (*self.config).clone();
        let needs_revert_countdown =
            warning_tier_for_button(button) == WarningTier::CautionRevert15s;

        self.config.edit(|config| {
            if let Some(app) = app {
                config.set_per_app_full_binding(&key, &app, button, Some(binding));
            } else {
                config.set_binding(&key, button, binding);
            }
        });
        self.refresh_binding_projections();
        if self.persist_and_reload("long-press binding") && needs_revert_countdown {
            let _ = self.arm_safety_revert(previous_config);
        }
        events
    }

    /// Convert a `LongPress` binding back to `Binding::Single` using its short
    /// tap action (preserving `Last-Left-Click-Standing`) in the Default or
    /// open per-application profile.
    pub fn convert_binding_to_single(&mut self, button: ButtonId) -> StateEvents {
        let events = self.for_current_device(StateEvent::BindingsChanged);
        if self.binding_layer() == BindingLayer::GShift {
            return events;
        }
        let Some(key) = self
            .current_record()
            .and_then(DeviceRecord::persistent_config_key)
            .map(str::to_string)
        else {
            return events;
        };
        let Some(Binding::LongPress(lp)) = self.current_full_binding(button) else {
            return events;
        };
        self.last_applied_to_all_apps = None;
        let app = self.editing_app().map(str::to_string);
        let short = lp.short().clone();
        if PRIMARY_CLICK_CANDIDATES.contains(&button) {
            let mut candidate = self.effective_bindings_for_safety(&key, app.as_deref(), false);
            candidate.insert(button, Binding::Single(short.clone()));
            if !self.candidate_preserves_left_click(&key, &candidate) {
                self.safety.last_left_click_blocked =
                    Some(tr!("safety.last_left_click_blocked").to_string());
                return events;
            }
        }
        self.safety.last_left_click_blocked = None;
        self.config.edit(|config| {
            if let Some(app) = app {
                config.set_per_app_full_binding(&key, &app, button, Some(Binding::Single(short)));
            } else {
                config.set_binding(&key, button, Binding::Single(short));
            }
        });
        self.refresh_binding_projections();
        self.persist_and_reload("single binding");
        events
    }

    /// Apply `button`'s current binding in the active scope to the Default
    /// profile and align every configured per-application profile on the active
    /// device so all applications resolve `button` to this binding.
    pub fn apply_binding_to_all_apps(&mut self, button: ButtonId) -> (usize, StateEvents) {
        let events = self.for_current_device(StateEvent::BindingsChanged);
        let Some(key) = self
            .current_record()
            .and_then(DeviceRecord::persistent_config_key)
            .map(str::to_string)
        else {
            return (0, events);
        };
        let layout = self.current_button_layout();
        let binding = self.current_full_binding(button).unwrap_or_else(|| {
            let action = self
                .bindings
                .button_bindings
                .get(&button)
                .cloned()
                .unwrap_or_else(|| default_binding_on(layout, button));
            Binding::Single(action)
        });
        if PRIMARY_CLICK_CANDIDATES.contains(&button) {
            let mut default_candidate = self.effective_bindings_for_safety(&key, None, false);
            default_candidate.insert(button, binding.clone());
            let app_keys: Vec<String> = self.config.app_profiles(&key).map(str::to_owned).collect();
            let safe_for_all = self.candidate_preserves_left_click(&key, &default_candidate)
                && app_keys.iter().all(|app| {
                    let mut cand = self.effective_bindings_for_safety(&key, Some(app), false);
                    cand.insert(button, binding.clone());
                    self.candidate_preserves_left_click(&key, &cand)
                });
            if !safe_for_all {
                self.safety.last_left_click_blocked =
                    Some(tr!("safety.last_left_click_blocked").to_string());
                return (0, events);
            }
        }
        self.safety.last_left_click_blocked = None;
        let mut count = 0usize;
        self.config.edit(|config| {
            count = config.apply_binding_to_all_apps(&key, button, binding);
        });
        self.refresh_binding_projections();
        if self.persist_and_reload("apply binding to all applications") {
            self.last_applied_to_all_apps = Some((key, button, count));
        }
        (count, events)
    }

    /// Count of app profiles most recently updated by [`Self::apply_binding_to_all_apps`]
    /// for `button` on the active device, used for inline confirmation feedback.
    #[must_use]
    pub fn last_applied_to_all_apps_count(&self, button: ButtonId) -> Option<usize> {
        let key = self
            .current_record()
            .and_then(DeviceRecord::persistent_config_key)?;
        self.last_applied_to_all_apps
            .as_ref()
            .filter(|(saved_key, saved_btn, _)| saved_key == key && *saved_btn == button)
            .map(|(_, _, count)| *count)
    }

    /// Effective `Free-hand Fn motion` (`DuoLink` `Fn` + move mouse) direction map
    /// for the active scope (`Default` or open per-application profile).
    #[must_use]
    pub fn current_fn_freehand_gestures(&self) -> BTreeMap<GestureDirection, Action> {
        let Some(key) = self
            .current_record()
            .and_then(DeviceRecord::persistent_config_key)
        else {
            return BTreeMap::new();
        };
        if let Some(app) = self.editing_app()
            && let Some(overrides) = self.config.per_app_fn_freehand_gestures_override(key, app)
        {
            return overrides.clone();
        }
        self.config.fn_freehand_gestures(key).clone()
    }

    /// Whether the open per-application profile has its own `Free-hand Fn motion`
    /// override map rather than inheriting from `Default`.
    #[must_use]
    pub fn editing_app_has_fn_freehand_override(&self) -> bool {
        let Some(key) = self
            .current_record()
            .and_then(DeviceRecord::persistent_config_key)
        else {
            return false;
        };
        let Some(app) = self.editing_app() else {
            return false;
        };
        self.config
            .per_app_fn_freehand_gestures_override(key, app)
            .is_some()
    }

    /// Clear the open per-application `Free-hand Fn motion` override so it
    /// inherits the device's `Default` free-hand gestures again.
    pub fn clear_app_fn_freehand_gestures(&mut self) -> StateEvents {
        let events = self.for_current_device(StateEvent::BindingsChanged);
        let Some(key) = self
            .current_record()
            .and_then(DeviceRecord::persistent_config_key)
            .map(str::to_string)
        else {
            return events;
        };
        let Some(app) = self.editing_app().map(str::to_string) else {
            return events;
        };
        self.config.edit(|config| {
            config.clear_per_app_fn_freehand_gestures(&key, &app);
        });
        self.persist_and_reload("per-app freehand Fn gestures");
        events
    }

    /// Replace the `Free-hand Fn motion` (`DuoLink` `Fn` + move mouse) direction
    /// map in the active scope (`Default` or open per-application profile).
    pub fn commit_fn_freehand_gestures(
        &mut self,
        mut gestures: BTreeMap<GestureDirection, Action>,
    ) -> StateEvents {
        let events = self.for_current_device(StateEvent::BindingsChanged);
        let Some(key) = self
            .current_record()
            .and_then(DeviceRecord::persistent_config_key)
            .map(str::to_string)
        else {
            return events;
        };
        gestures.retain(|dir, act| *dir != GestureDirection::Click && !matches!(act, Action::None));
        let app = self.editing_app().map(str::to_string);
        self.config.edit(|config| {
            if let Some(app) = app {
                config.set_per_app_fn_freehand_gestures(&key, &app, gestures);
            } else {
                config.set_fn_freehand_gestures(&key, gestures);
            }
        });
        self.persist_and_reload("freehand Fn gestures");
        events
    }

    /// Set or clear one `direction` of `Free-hand Fn motion` in the active scope.
    pub fn commit_fn_freehand_gesture_direction(
        &mut self,
        direction: GestureDirection,
        action: Option<Action>,
    ) -> StateEvents {
        if direction == GestureDirection::Click {
            return self.for_current_device(StateEvent::BindingsChanged);
        }
        let mut map = self.current_fn_freehand_gestures();
        match action {
            Some(act) if !matches!(act, Action::None) => {
                map.insert(direction, act);
            }
            _ => {
                map.remove(&direction);
            }
        }
        self.commit_fn_freehand_gestures(map)
    }

    /// Atomically swap `LeftClick` and `RightClick` in the current editing
    /// scope (for left-handed users) without ever violating
    /// `Last-Left-Click-Standing`, and arm the 15-second revert countdown.
    pub fn swap_primary_clicks(&mut self) -> StateEvents {
        let events = self.for_current_device(StateEvent::BindingsChanged);
        let Some(key) = self
            .current_record()
            .and_then(DeviceRecord::persistent_config_key)
            .map(str::to_string)
        else {
            return events;
        };
        let gshift = self.binding_layer() == BindingLayer::GShift;
        let app = (!gshift).then(|| self.editing_app().map(str::to_string)).flatten();
        let previous_config = (*self.config).clone();
        self.safety.last_left_click_blocked = None;

        self.config.edit(|config| {
            let dev = config.devices.entry(key.clone()).or_default();
            dev.show_primary_clicks = true;
            if gshift {
                atomic_swap_primary_click_actions(&mut dev.gshift_bindings);
            } else if let Some(app) = app {
                let map = dev.per_app_bindings.entry(app).or_default();
                atomic_swap_primary_clicks(map);
            } else {
                atomic_swap_primary_clicks(&mut dev.bindings);
            }
        });
        self.refresh_binding_projections();
        if self.persist_and_reload("swap primary clicks") {
            let _ = self.arm_safety_revert(previous_config);
        }
        events
    }

    fn candidate_preserves_left_click(
        &self,
        _key: &str,
        candidate: &BTreeMap<ButtonId, Binding>,
    ) -> bool {
        let is_pointer = self.current_record().is_some_and(|record| {
            let caps = record.capabilities_or_presumed();
            caps.pointer
                || matches!(
                    record.kind,
                    openlogi_core::device::DeviceKind::Mouse
                        | openlogi_core::device::DeviceKind::Trackball
                )
        });
        if !is_pointer {
            return true;
        }
        let no_hw_remaps = BTreeMap::new();
        ensures_reachable_left_click(
            &PRIMARY_CLICK_CANDIDATES,
            |btn| candidate.get(&btn),
            &no_hw_remaps,
        ) && PRIMARY_CLICK_CANDIDATES.iter().any(|btn| match candidate.get(btn) {
            Some(Binding::Single(act)) => {
                *act == Action::LeftClick && !act.is_destructive_power_action()
            }
            Some(Binding::LongPress(lp)) => {
                *lp.short() == Action::LeftClick
                    && !lp.short().is_destructive_power_action()
                    && !lp.long().is_destructive_power_action()
            }
            _ => false,
        })
    }

    fn effective_bindings_for_safety(
        &self,
        key: &str,
        app: Option<&str>,
        gshift: bool,
    ) -> BTreeMap<ButtonId, Binding> {
        let mut effective = button_bindings_for(&self.config, Some(key), app, None);
        if gshift && let Some(overrides) = self.config.gshift_overrides(key) {
            for (btn, act) in overrides {
                effective.insert(*btn, Binding::Single(act.clone()));
            }
        }
        effective
    }

    /// Remove the whole assignment in the open scope. The default scope
    /// returns to the device's native/default behavior; an app or G-Shift scope
    /// inherits the device default again. Unlike `Action::None`, this does not
    /// suppress a keyboard control.
    pub fn clear_binding(&mut self, button: ButtonId) -> StateEvents {
        if self.editing_app().is_some() || self.binding_layer() == BindingLayer::GShift {
            return self.clear_app_binding(button);
        }
        let events = self.for_current_device(StateEvent::BindingsChanged);
        let Some(key) = self
            .current_record()
            .and_then(DeviceRecord::persistent_config_key)
            .map(str::to_string)
        else {
            self.bindings.button_bindings.remove(&button);
            return events;
        };
        if PRIMARY_CLICK_CANDIDATES.contains(&button) {
            let layout = self.current_button_layout();
            let mut candidate = self.effective_bindings_for_safety(&key, None, false);
            candidate.insert(button, Binding::Single(default_binding_on(layout, button)));
            if !self.candidate_preserves_left_click(&key, &candidate) {
                self.safety.last_left_click_blocked =
                    Some(tr!("safety.last_left_click_blocked").to_string());
                return events;
            }
        }
        self.safety.last_left_click_blocked = None;
        self.bindings.button_bindings.remove(&button);
        self.config.edit(|config| {
            if let Some(device) = config.devices.get_mut(&key) {
                device.bindings.remove(&button);
                device.disabled_gestures.remove(&button);
            }
        });
        self.refresh_binding_projections();
        self.persist_and_reload("binding");
        events
    }

    /// Reset both halves of the thumb wheel's rotation in the open scope back
    /// to their factory defaults (or default-profile inheritance in an app /
    /// G-Shift layer) in one atomic persistence and reload.
    pub fn reset_thumbwheel_rotation(&mut self) -> StateEvents {
        if self.editing_app().is_some() || self.binding_layer() == BindingLayer::GShift {
            return self.clear_app_thumbwheel();
        }
        let events = self.for_current_device(StateEvent::BindingsChanged);
        let Some(key) = self
            .current_record()
            .and_then(DeviceRecord::persistent_config_key)
            .map(str::to_string)
        else {
            self.bindings
                .button_bindings
                .remove(&ButtonId::ThumbwheelScrollDown);
            self.bindings
                .button_bindings
                .remove(&ButtonId::ThumbwheelScrollUp);
            return events;
        };
        self.config.edit(|config| {
            if let Some(device) = config.devices.get_mut(&key) {
                for button in [ButtonId::ThumbwheelScrollDown, ButtonId::ThumbwheelScrollUp] {
                    device.bindings.remove(&button);
                    device.disabled_gestures.remove(&button);
                }
            }
        });
        self.refresh_binding_projections();
        self.persist_and_reload("thumb-wheel binding");
        events
    }

    /// Whether the active persistent device carries any customized button,
    /// gesture, wheel-hold, or key binding in its Default profile.
    #[must_use]
    pub fn has_custom_default_device_bindings(&self) -> bool {
        let Some(key) = self
            .current_record()
            .and_then(DeviceRecord::persistent_config_key)
        else {
            return false;
        };
        let Some(device) = self.config.devices.get(key) else {
            return false;
        };
        let layout = self.current_button_layout();
        !device.disabled_gestures.is_empty()
            || !device.fn_freehand_gestures.is_empty()
            || device
                .gshift_bindings
                .iter()
                .any(|(btn, act)| btn.is_shift_only_main_wheel() && !matches!(act, Action::None))
            || device
                .bindings
                .iter()
                .any(|(&button, binding)| is_stored_binding_customized(layout, button, binding))
    }

    /// Whether the currently open editing scope (Default profile, G-Shift
    /// layer, open App profile, or global F-row fallback) carries any custom
    /// bindings that a full scope reset would restore.
    #[must_use]
    pub fn has_custom_bindings_in_current_scope(&self, global_f_row: bool) -> bool {
        if global_f_row {
            return !self.bindings.keyboard_bindings.is_empty();
        }
        if let Some(app) = self.editing_app() {
            return self
                .current_record()
                .and_then(DeviceRecord::persistent_config_key)
                .is_some_and(|key| self.config.has_app_override(key, app));
        }
        if self.binding_layer() == BindingLayer::GShift {
            return self
                .current_record()
                .and_then(DeviceRecord::persistent_config_key)
                .is_some_and(|key| {
                    !self.config.gshift_gesture_bindings(key).is_empty()
                        || self
                            .config
                            .gshift_overrides(key)
                            .is_some_and(|overrides| !overrides.is_empty())
                        || !self.config.fn_freehand_gestures(key).is_empty()
                });
        }
        self.has_custom_default_device_bindings()
    }

    /// Reset every binding in the currently open scope back to factory defaults
    /// (Default profile or global F-row) or back to Default-profile inheritance
    /// (when an App profile or G-Shift layer is open), persisting and reloading
    /// once.
    pub fn reset_current_scope_bindings(&mut self, global_f_row: bool) -> StateEvents {
        if global_f_row {
            let events = self.for_current_device(StateEvent::BindingsChanged);
            if self.config.keyboard.bindings.is_empty() {
                return events;
            }
            self.config.edit(|config| config.keyboard.bindings.clear());
            self.restore_binding_projections();
            self.persist_and_reload("keyboard bindings");
            return events;
        }
        if let Some(app) = self.editing_app().map(str::to_string) {
            let Some(device_key) = self.current_record().map(DeviceRecord::device_key) else {
                return StateEvents::none();
            };
            return self.reset_app_profile(&device_key, &app);
        }
        let events = self.for_current_device(StateEvent::BindingsChanged);
        let Some(key) = self
            .current_record()
            .and_then(DeviceRecord::persistent_config_key)
            .map(str::to_string)
        else {
            return events;
        };
        if self.binding_layer() == BindingLayer::GShift {
            let changed = self.config.edit(|config| {
                let Some(device) = config.devices.get_mut(&key) else {
                    return false;
                };
                if device.gshift_bindings.is_empty()
                    && device.gshift_gesture_bindings.is_empty()
                    && device.fn_freehand_gestures.is_empty()
                {
                    return false;
                }
                device.gshift_bindings.clear();
                device.gshift_gesture_bindings.clear();
                device.fn_freehand_gestures.clear();
                true
            });
            if changed {
                self.refresh_binding_projections();
                self.persist_and_reload("G-Shift bindings");
            }
            return events;
        }
        let changed = self.config.edit(|config| {
            let Some(device) = config.devices.get_mut(&key) else {
                return false;
            };
            let has_shift_wheel = device
                .gshift_bindings
                .keys()
                .any(|btn| btn.is_shift_only_main_wheel());
            if device.bindings.is_empty()
                && device.disabled_gestures.is_empty()
                && device.fn_freehand_gestures.is_empty()
                && !has_shift_wheel
            {
                return false;
            }
            device.bindings.clear();
            device.disabled_gestures.clear();
            device.fn_freehand_gestures.clear();
            device
                .gshift_bindings
                .retain(|btn, _| !btn.is_shift_only_main_wheel());
            true
        });
        if changed {
            self.refresh_binding_projections();
            self.persist_and_reload("default bindings");
        }
        events
    }

    /// Drop `button`'s override in the open per-app profile, so it inherits the
    /// device's global binding again. A no-op in the global profile, which has
    /// nothing to inherit from.
    pub fn clear_app_binding(&mut self, button: ButtonId) -> StateEvents {
        self.clear_app_bindings([button])
    }

    /// Drop both halves of a thumb-wheel override together.
    pub fn clear_app_thumbwheel(&mut self) -> StateEvents {
        self.clear_app_bindings([ButtonId::ThumbwheelScrollDown, ButtonId::ThumbwheelScrollUp])
    }

    fn clear_app_bindings(&mut self, buttons: impl IntoIterator<Item = ButtonId>) -> StateEvents {
        let events = self.for_current_device(StateEvent::BindingsChanged);
        let Some(key) = self
            .current_record()
            .and_then(DeviceRecord::persistent_config_key)
            .map(str::to_string)
        else {
            return events;
        };
        let gshift = self.binding_layer() == BindingLayer::GShift;
        let app = (!gshift).then(|| self.editing_app().map(str::to_string)).flatten();
        if app.is_none() && !gshift {
            return events;
        }
        let buttons: Vec<ButtonId> = buttons.into_iter().collect();
        if !gshift && buttons.iter().any(|b| PRIMARY_CLICK_CANDIDATES.contains(b)) {
            let base = self.effective_bindings_for_safety(&key, None, false);
            let layout = self.current_button_layout();
            let mut candidate = self.effective_bindings_for_safety(&key, app.as_deref(), false);
            for &button in &buttons {
                let inherited = base
                    .get(&button)
                    .cloned()
                    .unwrap_or_else(|| Binding::Single(default_binding_on(layout, button)));
                candidate.insert(button, inherited);
            }
            if !self.candidate_preserves_left_click(&key, &candidate) {
                self.safety.last_left_click_blocked =
                    Some(tr!("safety.last_left_click_blocked").to_string());
                return events;
            }
        }
        self.safety.last_left_click_blocked = None;
        self.config.edit(|config| {
            for button in buttons {
                if let Some(app) = &app {
                    config.set_per_app_binding(&key, app, button, None);
                } else {
                    config.set_gshift_binding(&key, button, None);
                    config.clear_gshift_gesture_binding(&key, button);
                }
            }
        });
        self.refresh_binding_projections();
        self.persist_and_reload("per-app binding");
        events
    }

    /// Restore live default inheritance without leaving the application's editor.
    pub fn reset_app_profile(&mut self, key: &DeviceKey, app: &str) -> StateEvents {
        let had_dpi = self.config.per_app_dpi_override(key.as_str(), app).is_some();
        let had_pointer_speed = self
            .config
            .per_app_pointer_speed_override(key.as_str(), app)
            .is_some();
        let had_smartshift = self
            .config
            .per_app_smartshift_override(key.as_str(), app)
            .is_some();
        self.clear_app_profile(key.as_str(), app);
        self.pointer.dpi = self
            .editing_app_dpi_override()
            .unwrap_or_else(|| self.dpi_for_current());
        let mut events = StateEvents::from(StateEvent::BindingsChanged(key.clone()));
        if had_dpi {
            events = events.and(StateEvent::DpiChanged(key.clone()));
        }
        if had_pointer_speed {
            events = events.and(StateEvent::PointerSpeedChanged(key.clone()));
        }
        if had_smartshift {
            events = events.and(StateEvent::SmartShiftChanged(key.clone()));
        }
        events
    }

    /// Delete both per-app configuration sections in one save/reload. A failed
    /// save restores both sections and leaves both editor selections intact.
    pub fn remove_all_app_profiles(&mut self, key: &DeviceKey, app: &str) -> StateEvents {
        let targets_shared_ring = key.as_str() == super::action_ring::SHARED_ACTION_RING_SCOPE
            || !self.config.uses_custom_action_ring(key.as_str());
        let changed = self.config.edit(|config| {
            let buttons = config
                .devices
                .get_mut(key.as_str())
                .is_some_and(|device| device.per_app_bindings.remove(app).is_some());
            let ring = if targets_shared_ring {
                config.action_ring.per_app.remove(app).is_some()
            } else {
                config
                    .devices
                    .get_mut(key.as_str())
                    .is_some_and(|device| device.action_ring.per_app.remove(app).is_some())
            };
            buttons || ring
        });
        if changed && !self.persist_and_reload("all application profiles") {
            return StateEvent::BindingsChanged(key.clone()).into();
        }

        // Both saved sections are gone, so the scoped removals only close their
        // matching editors; neither writes or reloads an already absent profile.
        let events = self.remove_app_profile(key, app);
        let _ = self.remove_action_ring_profile(key, app);
        events
    }

    /// Remove the named profile, not whichever profile is selected when a
    /// confirmation completes. Only leave its editor after a successful save.
    pub fn remove_app_profile(&mut self, key: &DeviceKey, app: &str) -> StateEvents {
        let had_dpi = self.config.per_app_dpi_override(key.as_str(), app).is_some();
        let had_pointer_speed = self
            .config
            .per_app_pointer_speed_override(key.as_str(), app)
            .is_some();
        let had_smartshift = self
            .config
            .per_app_smartshift_override(key.as_str(), app)
            .is_some();
        if self.clear_app_profile(key.as_str(), app)
            && self.bindings.editing_scope.as_ref().is_some_and(|scope| {
                scope.persistent_key == key.as_str() && scope.app.as_deref() == Some(app)
            })
        {
            if let Some(scope) = &mut self.bindings.editing_scope {
                scope.app = None;
                if !scope.gshift {
                    self.bindings.editing_scope = None;
                }
            }
            self.refresh_binding_projections();
        }
        self.pointer.dpi = self
            .editing_app_dpi_override()
            .unwrap_or_else(|| self.dpi_for_current());
        let mut events = StateEvents::from(StateEvent::BindingsChanged(key.clone()));
        if had_dpi {
            events = events.and(StateEvent::DpiChanged(key.clone()));
        }
        if had_pointer_speed {
            events = events.and(StateEvent::PointerSpeedChanged(key.clone()));
        }
        if had_smartshift {
            events = events.and(StateEvent::SmartShiftChanged(key.clone()));
        }
        events
    }

    fn clear_app_profile(&mut self, key: &str, app: &str) -> bool {
        if !self
            .config
            .app_profiles(key)
            .any(|candidate| candidate == app)
        {
            // An application selected but never edited is window-local only.
            return true;
        }
        self.config
            .edit(|config| config.remove_app_profile(key, app));
        let saved = self.persist_and_reload("per-app profile");
        self.refresh_binding_projections();
        saved
    }

    /// The open per-app profile's overrides (projected to their click/short
    /// action), so the panel can tell an override apart from a binding
    /// inherited from the global profile. `None` in the global profile, where
    /// there is nothing to distinguish.
    #[must_use]
    pub fn editing_app_overrides(&self) -> Option<&BTreeMap<ButtonId, Action>> {
        self.bindings.overridden_actions.as_ref()
    }

    /// Total number of per-application button and free-hand `Fn` gesture
    /// overrides saved in the open app profile, regardless of active layer.
    #[must_use]
    pub fn editing_app_total_override_count(&self) -> Option<usize> {
        let app_key = self.editing_app()?;
        let dev_key = self
            .current_record()
            .and_then(DeviceRecord::persistent_config_key)?;
        let button_count = self
            .config
            .per_app_overrides(dev_key, app_key)
            .map_or(0, BTreeMap::len);
        let freehand_count = usize::from(self.editing_app_has_fn_freehand_override());
        Some(button_count + freehand_count)
    }

    /// Apply one paired thumb-wheel preset atomically. Both directional
    /// bindings are updated before the single config persistence/reload.
    pub fn commit_thumbwheel_preset(&mut self, preset: ThumbwheelPreset) -> StateEvents {
        let events = self.for_current_device(StateEvent::BindingsChanged);
        let pair = preset.pair();
        let key = self
            .current_record()
            .and_then(DeviceRecord::persistent_config_key)
            .map(str::to_string);
        let app = self.editing_app().map(str::to_string);
        let changed = self.config.edit(|config| {
            apply_thumbwheel_pair(
                &mut self.bindings.button_bindings,
                config,
                key.as_deref(),
                app.as_deref(),
                pair,
            )
        });
        if !changed {
            debug!("no persistent device key - thumb-wheel pair kept in memory only");
            return events;
        }
        self.persist_and_reload("thumb-wheel binding");
        events
    }
    /// Records (or, with `action = None`, clears) the F-key `trigger` binding
    /// in the global `[keyboard]` map. Mirrors [`Self::commit_binding`] minus
    /// the device key - keyboard bindings are device-agnostic, so the write
    /// happens with or without a selected device; only the event it reports is
    /// addressed to the selected device, as every binding change's is. The
    /// agent's `rebuild()` republishes its shared keyboard map on
    /// `reload_config`, so this lands live.
    pub fn commit_keyboard_binding(
        &mut self,
        trigger: KeyTrigger,
        action: Option<Action>,
    ) -> StateEvents {
        match action {
            Some(ref a) => {
                self.bindings
                    .keyboard_bindings
                    .insert(trigger.clone(), a.clone());
            }
            None => {
                self.bindings.keyboard_bindings.remove(&trigger);
            }
        }
        self.config
            .edit(|config| config.set_keyboard_binding(trigger, action));
        self.persist_and_reload("keyboard binding");
        self.for_current_device(StateEvent::BindingsChanged)
    }

    /// How many gesture directions the active device has bound across Default,
    /// `MX-Shift` (`G-Shift`), per-application button gesture overrides, and
    /// `Free-hand Fn motion` (`fn_freehand_gestures` and per-app overrides).
    #[must_use]
    pub fn device_gesture_binding_count(&self) -> usize {
        let Some(key) = self
            .current_record()
            .and_then(DeviceRecord::persistent_config_key)
        else {
            return 0;
        };
        let normal: usize = gesture_maps_for(&self.config, Some(key), None)
            .values()
            .map(BTreeMap::len)
            .sum();
        let gshift: usize = gshift_gesture_maps_for(&self.config, Some(key))
            .values()
            .map(BTreeMap::len)
            .sum();
        let (per_app_gestures, freehand_gestures) =
            self.config.devices.get(key).map_or((0, 0), |device| {
                let per_app: usize = device
                    .per_app_bindings
                    .values()
                    .flat_map(|bindings| bindings.values())
                    .filter_map(|binding| match binding {
                        Binding::Gesture(map) => Some(
                            map.iter()
                                .filter(|(dir, act)| {
                                    **dir != GestureDirection::Click && !matches!(act, Action::None)
                                })
                                .count(),
                        ),
                        _ => None,
                    })
                    .sum();
                let default_freehand = device
                    .fn_freehand_gestures
                    .iter()
                    .filter(|(dir, act)| {
                        **dir != GestureDirection::Click && !matches!(act, Action::None)
                    })
                    .count();
                let app_freehand: usize = device
                    .per_app_fn_freehand_gestures
                    .values()
                    .map(|map| {
                        map.iter()
                            .filter(|(dir, act)| {
                                **dir != GestureDirection::Click && !matches!(act, Action::None)
                            })
                            .count()
                    })
                    .sum();
                (per_app, default_freehand + app_freehand)
            });
        normal + gshift + per_app_gestures + freehand_gestures
    }

    /// Effective gesture menus in the active editing scope (`Default`, open
    /// `App` profile, or `MX-Shift`).
    #[must_use]
    #[cfg(test)]
    pub fn current_gesture_maps(&self) -> BTreeMap<ButtonId, BTreeMap<GestureDirection, Action>> {
        let Some(key) = self
            .current_record()
            .and_then(DeviceRecord::persistent_config_key)
        else {
            return BTreeMap::new();
        };
        if self.binding_layer() == BindingLayer::GShift {
            return gshift_gesture_maps_for(&self.config, Some(key));
        }
        gesture_maps_for(&self.config, Some(key), self.editing_app())
    }

    /// Turn gesture mode on or off for one button of the current device in the
    /// Default, open per-application, or `MX-Shift` (`BindingLayer::GShift`) layer.
    pub fn commit_gesture_mode(&mut self, button: ButtonId, enabled: bool) -> StateEvents {
        let events = self.for_current_device(StateEvent::BindingsChanged);
        let divertable_cids = self
            .current_record()
            .map_or(&[][..], |record| record.divertable_cids.as_slice());
        if enabled && !button.supports_gesture_mode_with_cids(divertable_cids) {
            debug!(?button, "gesture mode is not supported for this control");
            return events;
        }
        if enabled
            && button == ButtonId::DpiToggle
            && !self
                .current_record()
                .and_then(|record| record.capabilities)
                .is_some_and(|caps| caps.dpi_gestures)
        {
            debug!("DPI gestures require measured raw-XY support");
            return events;
        }
        let Some(key) = self
            .current_record()
            .and_then(DeviceRecord::persistent_config_key)
            .map(str::to_string)
        else {
            return events;
        };
        self.last_applied_to_all_apps = None;
        if self.binding_layer() == BindingLayer::GShift {
            if self.config.gshift_gesture_bindings(&key).contains_key(&button) == enabled {
                return events;
            }
            self.config.edit(|config| {
                if enabled {
                    let mut seed = config
                        .gshift_overrides(&key)
                        .and_then(|m| m.get(&button))
                        .cloned()
                        .map_or_else(|| default_binding_for(button), Binding::Single);
                    seed.upgrade_to_gesture();
                    seed.fill_gesture_defaults();
                    config.set_gshift_binding(&key, button, None);
                    if let Binding::Gesture(map) = seed {
                        config.set_gshift_gesture_binding(&key, button, map);
                    }
                } else if let Some(map) = config.gshift_gesture_bindings(&key).get(&button).cloned()
                {
                    let click = map
                        .get(&GestureDirection::Click)
                        .cloned()
                        .unwrap_or_else(|| default_binding(button));
                    config.clear_gshift_gesture_binding(&key, button);
                    config.set_gshift_binding(&key, button, Some(click));
                }
            });
            self.refresh_binding_projections();
            self.persist_and_reload("G-Shift gesture-mode change");
            return events;
        }
        if let Some(app) = self.editing_app().map(str::to_string) {
            let currently_gesture = self.bindings.gesture_bindings.contains_key(&button);
            if currently_gesture == enabled {
                return events;
            }
            let next = if enabled {
                let mut seed = self
                    .current_full_binding(button)
                    .unwrap_or_else(|| default_binding_for(button));
                seed.upgrade_to_gesture();
                seed.fill_gesture_defaults();
                seed
            } else {
                let click = self
                    .bindings
                    .gesture_bindings
                    .get(&button)
                    .and_then(|map| map.get(&GestureDirection::Click))
                    .cloned()
                    .unwrap_or_else(|| default_binding(button));
                Binding::Single(click)
            };
            self.config.edit(|config| {
                config.set_per_app_full_binding(&key, &app, button, Some(next));
            });
            self.refresh_binding_projections();
            self.persist_and_reload("per-app gesture-mode change");
            return events;
        }
        if self.config.is_gesture_mode(&key, button) == enabled {
            return events;
        }
        self.config
            .edit(|config| config.set_gesture_mode(&key, button, enabled));
        // The mode change shuffles bindings between the single + gesture maps.
        self.refresh_binding_projections();
        self.persist_and_reload("gesture-mode change");
        events
    }

    /// Turn wheel-hold on or off for one button of the current device:
    /// holding it then turns the main wheel into a horizontal scroll, and a
    /// press without scrolling still runs its action. Persists, tells the
    /// agent to rebuild, and refreshes the projections the UI reads.
    pub fn commit_wheel_hold(&mut self, button: ButtonId, enabled: bool) -> StateEvents {
        let events = self.for_current_device(StateEvent::BindingsChanged);
        if !button.supports_wheel_hold() {
            debug!(?button, "wheel-hold is not supported for this control");
            return events;
        }
        // Turning it off stays possible without the capability, so a binding
        // carried over from another device can always be removed.
        if enabled
            && !self
                .current_record()
                .and_then(|record| record.capabilities)
                .is_some_and(|caps| caps.virtual_thumbwheel)
        {
            debug!("wheel-hold requires measured raw-wheel support");
            return events;
        }
        let Some(key) = self
            .current_record()
            .and_then(DeviceRecord::persistent_config_key)
            .map(str::to_string)
        else {
            return events;
        };
        if self.binding_layer() == BindingLayer::GShift {
            debug!(?button, "wheel-hold is not editable in a G-Shift profile");
            return events;
        }
        self.last_applied_to_all_apps = None;
        if let Some(app) = self.editing_app().map(str::to_string) {
            let currently_wheel_hold = self.bindings.wheel_hold_buttons.contains(&button);
            if currently_wheel_hold == enabled {
                return events;
            }
            let click = self
                .bindings
                .button_bindings
                .get(&button)
                .cloned()
                .unwrap_or_else(|| default_binding(button));
            let next = if enabled {
                Binding::WheelHold(WheelHoldBinding::horizontal_scroll(click))
            } else {
                Binding::Single(click)
            };
            self.config.edit(|config| {
                config.set_per_app_full_binding(&key, &app, button, Some(next));
            });
            self.refresh_binding_projections();
            self.persist_and_reload("per-app wheel-hold change");
            return events;
        }
        if self.config.is_wheel_hold(&key, button) == enabled {
            return events;
        }
        self.config
            .edit(|config| config.set_wheel_hold(&key, button, enabled));
        // Leaving gesture mode moves the button between the projected maps.
        self.refresh_binding_projections();
        self.persist_and_reload("wheel-hold change");
        events
    }

    /// Update one direction of `button`'s gesture binding in memory, on disk,
    /// and (via reload) in the maps the agent dispatches from.
    pub fn commit_gesture_binding(
        &mut self,
        button: ButtonId,
        direction: GestureDirection,
        action: Action,
    ) -> StateEvents {
        let events = self.for_current_device(StateEvent::BindingsChanged);
        let Some(key) = self
            .current_record()
            .and_then(DeviceRecord::persistent_config_key)
            .map(str::to_string)
        else {
            debug!(
                ?button,
                ?direction,
                "no persistent device key - gesture binding edit ignored"
            );
            return events;
        };
        let gshift = self.binding_layer() == BindingLayer::GShift;
        let app = (!gshift).then(|| self.editing_app().map(str::to_string)).flatten();
        let is_gesture_mode = if gshift {
            self.config.gshift_gesture_bindings(&key).contains_key(&button)
        } else if app.is_some() {
            self.bindings.gesture_bindings.contains_key(&button)
        } else {
            self.config.is_gesture_mode(&key, button)
        };
        let divertable_cids = self
            .current_record()
            .map_or(&[][..], |record| record.divertable_cids.as_slice());
        let is_stored_gesture = (button.is_os_hook_button() || button.is_tilt_button())
            && is_gesture_mode;
        if !button.supports_gesture_mode_with_cids(divertable_cids) && !is_stored_gesture {
            debug!(?button, "gestures are not supported for this control");
            return events;
        }
        if !is_gesture_mode {
            debug!(
                ?button,
                ?direction,
                "button is not in gesture mode - ignoring gesture binding edit"
            );
            return events;
        }
        self.last_applied_to_all_apps = None;
        let mut updated_map = self
            .bindings
            .gesture_bindings
            .get(&button)
            .cloned()
            .unwrap_or_default();
        updated_map
            .entry(GestureDirection::Click)
            .or_insert_with(|| default_binding(button));
        updated_map.insert(direction, action.clone());
        self.bindings
            .gesture_bindings
            .insert(button, updated_map.clone());
        if direction == GestureDirection::Click {
            self.bindings
                .button_bindings
                .insert(button, action.clone());
        }
        self.config.edit(|config| {
            if gshift {
                config.set_gshift_gesture_direction(&key, button, direction, Some(action));
            } else if let Some(app) = app {
                config.set_per_app_full_binding(
                    &key,
                    &app,
                    button,
                    Some(Binding::Gesture(updated_map)),
                );
            } else {
                config.set_gesture_direction(&key, button, direction, action);
            }
        });
        self.refresh_binding_projections();
        self.persist_and_reload("gesture binding");
        events
    }

    /// Apply all four directional actions of a gesture preset onto `button` in
    /// one atomic config edit and reload.
    pub fn commit_gesture_preset(
        &mut self,
        button: ButtonId,
        directions: [(GestureDirection, Action); 4],
    ) -> StateEvents {
        let events = self.for_current_device(StateEvent::BindingsChanged);
        let Some(key) = self
            .current_record()
            .and_then(DeviceRecord::persistent_config_key)
            .map(str::to_string)
        else {
            return events;
        };
        let gshift = self.binding_layer() == BindingLayer::GShift;
        let app = (!gshift).then(|| self.editing_app().map(str::to_string)).flatten();
        let is_gesture_mode = if gshift {
            self.config.gshift_gesture_bindings(&key).contains_key(&button)
        } else if app.is_some() {
            self.bindings.gesture_bindings.contains_key(&button)
        } else {
            self.config.is_gesture_mode(&key, button)
        };
        if !is_gesture_mode {
            return events;
        }
        self.last_applied_to_all_apps = None;
        let mut updated_map = self
            .bindings
            .gesture_bindings
            .get(&button)
            .cloned()
            .unwrap_or_default();
        updated_map
            .entry(GestureDirection::Click)
            .or_insert_with(|| default_binding(button));
        for (direction, action) in &directions {
            updated_map.insert(*direction, action.clone());
        }
        self.bindings
            .gesture_bindings
            .insert(button, updated_map.clone());
        self.config.edit(|config| {
            if let Some(app) = app {
                config.set_per_app_full_binding(
                    &key,
                    &app,
                    button,
                    Some(Binding::Gesture(updated_map)),
                );
            } else {
                for (direction, action) in directions {
                    if gshift {
                        config.set_gshift_gesture_direction(&key, button, direction, Some(action));
                    } else {
                        config.set_gesture_direction(&key, button, direction, action);
                    }
                }
            }
        });
        self.refresh_binding_projections();
        self.persist_and_reload("gesture preset");
        events
    }
}
