//! Button, thumb-wheel, gesture and Actions Ring edits, global and per-app.

use super::*;
use openlogi_core::binding::LongPressBinding;

#[test]
fn picking_a_short_action_preserves_the_long_press_binding() {
    use openlogi_core::config::ConfigFile;

    for button in [
        ButtonId::Back,
        ButtonId::Forward,
        ButtonId::DpiToggle,
        ButtonId::HapticPanel,
        ButtonId::GestureButton,
        ButtonId::MiddleClick,
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(openlogi_core::paths::CONFIG_FILE);
        let (mut config, mut file) = ConfigFile::load_from_path(&path).unwrap();
        config.set_binding(
            KNOWN_MOUSE_KEY,
            button,
            Binding::LongPress(LongPressBinding::new(Action::Copy, Action::MissionControl)),
        );
        file.save(&config).unwrap();
        let resolver = AssetResolver::new();
        let (commands, mut receiver) = tokio::sync::mpsc::unbounded_channel();
        let mut state = AppState::new(Sources {
            inventories: &[direct_inventory([0xa3, 0x93, 0xca, 0xe0])],
            persistence: ConfigPersistence::UserFile(file),
            ..Sources::in_memory(config, &resolver, commands)
        });
        super::fn_lock::drain(&mut receiver);

        for action in [Action::Screenshot, Action::None] {
            let events = state.commit_binding(button, action.clone());

            let expected = Binding::LongPress(LongPressBinding::new(
                action.clone(),
                Action::MissionControl,
            ));
            assert_eq!(
                state.config.stored_bindings(KNOWN_MOUSE_KEY).get(&button),
                Some(&expected),
                "editing {button:?}'s short action must retain its long action"
            );
            assert_eq!(state.button_bindings()[&button], action);
            assert_eq!(
                Config::load_from_path(&path)
                    .unwrap()
                    .stored_bindings(KNOWN_MOUSE_KEY)
                    .get(&button),
                Some(&expected)
            );
            assert_eq!(
                events,
                [StateEvent::BindingsChanged(DeviceKey::from(
                    KNOWN_MOUSE_KEY
                ))]
            );
            let commands = super::fn_lock::drain(&mut receiver);
            assert!(matches!(
                commands.as_slice(),
                [crate::services::ipc::Command::ReloadConfig(_)]
            ));
        }
    }
}

#[test]
fn per_app_action_edits_leave_the_global_long_press_intact() {
    let mut config = Config::ephemeral();
    let binding = Binding::LongPress(LongPressBinding::new(Action::Copy, Action::MissionControl));
    config.set_binding(KNOWN_MOUSE_KEY, ButtonId::HapticPanel, binding.clone());
    let resolver = AssetResolver::new();
    let (commands, _receiver) = tokio::sync::mpsc::unbounded_channel();
    let mut state = AppState::new(Sources {
        inventories: &[direct_inventory([0xa3, 0x93, 0xca, 0xe0])],
        ..Sources::in_memory(config, &resolver, commands)
    });
    let _ = state.set_editing_app(Some("com.apple.Safari".into()));

    let _ = state.commit_binding(ButtonId::HapticPanel, Action::Paste);

    assert_eq!(
        state
            .config
            .stored_bindings(KNOWN_MOUSE_KEY)
            .get(&ButtonId::HapticPanel),
        Some(&binding)
    );
    assert_eq!(
        state.button_bindings()[&ButtonId::HapticPanel],
        Action::Paste
    );
    let _ = state.clear_app_binding(ButtonId::HapticPanel);
    assert_eq!(
        state.button_bindings()[&ButtonId::HapticPanel],
        Action::Copy
    );
    assert_eq!(
        state
            .config
            .stored_bindings(KNOWN_MOUSE_KEY)
            .get(&ButtonId::HapticPanel),
        Some(&binding)
    );
}

#[test]
fn failed_short_action_save_restores_both_long_press_actions() {
    let mut config = Config::ephemeral();
    let binding = Binding::LongPress(LongPressBinding::new(Action::Copy, Action::MissionControl));
    config.set_binding(KNOWN_MOUSE_KEY, ButtonId::HapticPanel, binding.clone());
    let resolver = AssetResolver::new();
    let (commands, mut receiver) = tokio::sync::mpsc::unbounded_channel();
    let mut state = AppState::new(Sources {
        inventories: &[direct_inventory([0xa3, 0x93, 0xca, 0xe0])],
        persistence: ConfigPersistence::ReadOnly("read-only".into()),
        ..Sources::in_memory(config, &resolver, commands)
    });
    super::fn_lock::drain(&mut receiver);

    let _ = state.commit_binding(ButtonId::HapticPanel, Action::Paste);

    assert_eq!(
        state
            .config
            .stored_bindings(KNOWN_MOUSE_KEY)
            .get(&ButtonId::HapticPanel),
        Some(&binding)
    );
    assert_eq!(
        state.button_bindings()[&ButtonId::HapticPanel],
        Action::Copy
    );
    assert_eq!(state.config_issue(), Some("read-only"));
    assert!(
        receiver.try_recv().is_err(),
        "a failed save must not reload the agent"
    );
}

#[test]
fn thumbwheel_pair_updates_both_memory_and_config_entries() {
    let mut bindings = std::collections::BTreeMap::new();
    let mut config = Config::ephemeral();
    let key = "2b034";

    assert!(apply_thumbwheel_pair(
        &mut bindings,
        &mut config,
        Some(key),
        None,
        ThumbwheelPreset::Volume.pair(),
    ));
    assert_eq!(
        bindings.get(&ButtonId::ThumbwheelScrollDown),
        Some(&Action::VolumeDown)
    );
    assert_eq!(
        bindings.get(&ButtonId::ThumbwheelScrollUp),
        Some(&Action::VolumeUp)
    );
    let persisted = config.stored_bindings(key);
    assert_eq!(
        persisted.get(&ButtonId::ThumbwheelScrollDown),
        Some(&Binding::Single(Action::VolumeDown))
    );
    assert_eq!(
        persisted.get(&ButtonId::ThumbwheelScrollUp),
        Some(&Binding::Single(Action::VolumeUp))
    );
}

#[test]
fn transient_thumbwheel_pair_stays_in_memory_without_persistence() {
    let mut bindings = std::collections::BTreeMap::new();
    let mut config = Config::ephemeral();

    assert!(!apply_thumbwheel_pair(
        &mut bindings,
        &mut config,
        None,
        None,
        ThumbwheelPreset::CycleDpi.pair(),
    ));
    assert_eq!(bindings.len(), 2);
    assert!(config.stored_bindings("missing").is_empty());
}

/// A known mouse with `app`'s profile open for editing.
fn state_editing(app: &str) -> AppState {
    let mut state = state_with_a_known_mouse();
    let _ = state.set_editing_app(Some(app.to_string()));
    assert_eq!(state.editing_app(), Some(app), "scope did not take");
    state
}

#[test]
fn a_binding_committed_in_a_per_app_profile_leaves_the_global_one_alone() {
    let mut state = state_editing("com.apple.Safari");
    let _ = state.commit_binding(ButtonId::Back, Action::Undo);

    assert_eq!(
        state
            .config
            .per_app_overrides(KNOWN_MOUSE_KEY, "com.apple.Safari"),
        Some(&BTreeMap::from([(
            ButtonId::Back,
            Binding::Single(Action::Undo)
        )]))
    );
    assert!(
        state.config.stored_bindings(KNOWN_MOUSE_KEY).is_empty(),
        "the device's global bindings must be untouched"
    );
}

fn ring_action(action: Action) -> RingAction {
    RingAction::new(action).expect("test action must be valid in the Actions Ring")
}

#[test]
fn an_unsaved_action_ring_profile_inherits_default_until_its_first_edit() {
    let mut state = state_with_a_known_mouse();
    let inherited = state.current_action_ring_layout();

    let _ = state.set_editing_action_ring_app(Some("com.apple.Safari".into()));

    assert_eq!(state.current_action_ring_layout(), inherited);
    assert!(
        state.current_action_ring().per_app.is_empty(),
        "selecting an application must not persist an unchanged layout"
    );

    let _ = state.commit_action_ring_slot(ActionRingSlot::Top, Some(ring_action(Action::NewTab)));

    let ring = state.current_action_ring();
    let safari = ring
        .per_app
        .get("com.apple.Safari")
        .expect("the first edit creates the application layout");
    assert_eq!(
        ring.default, inherited,
        "the default layout stays unchanged"
    );
    assert_eq!(safari.slots[&ActionRingSlot::Top].action(), &Action::NewTab);
    assert_eq!(
        safari.slots[&ActionRingSlot::Bottom],
        inherited.slots[&ActionRingSlot::Bottom],
        "the application profile starts as a complete copy of Default"
    );
}

#[test]
fn an_action_ring_icon_edit_targets_the_open_application_layout() {
    let mut state = state_with_a_known_mouse();
    let _ = state.set_editing_action_ring_app(Some("com.apple.Safari".into()));

    let _ = state.commit_action_ring_icon(ActionRingSlot::Top, Some(ActionRingIcon::Keyboard));

    let ring = state.current_action_ring();
    assert_eq!(ring.default.slots[&ActionRingSlot::Top].custom_icon(), None);
    assert_eq!(
        ring.per_app["com.apple.Safari"].slots[&ActionRingSlot::Top].custom_icon(),
        Some(ActionRingIcon::Keyboard)
    );
}

#[test]
fn removing_an_action_ring_profile_leaves_button_overrides_untouched() {
    let mut state = state_with_a_known_mouse();
    let _ = state.set_editing_app(Some("com.apple.Safari".into()));
    let _ = state.commit_binding(ButtonId::Back, Action::Undo);
    let _ = state.set_editing_action_ring_app(Some("com.apple.Safari".into()));
    let _ = state.commit_action_ring_slot(ActionRingSlot::Top, Some(ring_action(Action::NewTab)));

    let _ = state.remove_action_ring_profile(&DeviceKey::from(KNOWN_MOUSE_KEY), "com.apple.Safari");

    assert_eq!(state.editing_action_ring_app(), None);
    assert!(state.current_action_ring().per_app.is_empty());
    assert_eq!(
        state
            .config
            .per_app_overrides(KNOWN_MOUSE_KEY, "com.apple.Safari"),
        Some(&BTreeMap::from([(
            ButtonId::Back,
            Binding::Single(Action::Undo)
        )]))
    );
    assert_eq!(
        state.editing_app(),
        Some("com.apple.Safari"),
        "the Buttons editor keeps its independent scope"
    );
}

#[test]
fn clearing_an_override_falls_back_to_the_global_binding() {
    let mut state = state_with_a_known_mouse();
    let _ = state.commit_binding(ButtonId::Back, Action::Copy);
    let _ = state.set_editing_app(Some("com.apple.Safari".into()));
    let _ = state.commit_binding(ButtonId::Back, Action::Undo);
    assert_eq!(
        state.button_bindings().get(&ButtonId::Back),
        Some(&Action::Undo)
    );

    let _ = state.clear_app_binding(ButtonId::Back);

    assert_eq!(
        state.button_bindings().get(&ButtonId::Back),
        Some(&Action::Copy),
        "the panel falls back to what the default profile binds"
    );
    assert!(
        state
            .config
            .per_app_overrides(KNOWN_MOUSE_KEY, "com.apple.Safari")
            .is_none(),
        "an emptied profile is pruned, not left behind"
    );
}

#[test]
fn clearing_a_thumbwheel_override_drops_both_directions() {
    let mut state = state_with_a_known_mouse();
    let _ = state.commit_thumbwheel_preset(ThumbwheelPreset::Volume);
    let _ = state.set_editing_app(Some("com.apple.Safari".into()));
    let _ = state.commit_thumbwheel_preset(ThumbwheelPreset::CycleDpi);

    let _ = state.clear_app_thumbwheel();

    assert_eq!(
        state.button_bindings().get(&ButtonId::ThumbwheelScrollDown),
        Some(&Action::VolumeDown)
    );
    assert_eq!(
        state.button_bindings().get(&ButtonId::ThumbwheelScrollUp),
        Some(&Action::VolumeUp)
    );
    assert!(
        state
            .config
            .per_app_overrides(KNOWN_MOUSE_KEY, "com.apple.Safari")
            .is_none(),
        "both halves must be cleared so the empty profile is pruned"
    );
}

#[test]
fn gesture_mode_is_editable_per_app_without_mutating_default_profile() {
    let mut state = state_editing("com.apple.Safari");

    let _ = state.commit_gesture_mode(ButtonId::DpiToggle, true);
    let _ = state.commit_gesture_binding(ButtonId::DpiToggle, GestureDirection::Up, Action::Copy);

    assert!(
        !state
            .config
            .is_gesture_mode(KNOWN_MOUSE_KEY, ButtonId::DpiToggle),
        "a per-app gesture override must not promote the button globally"
    );
    assert_eq!(
        state
            .current_gesture_maps()
            .get(&ButtonId::DpiToggle)
            .and_then(|map| map.get(&GestureDirection::Up)),
        Some(&Action::Copy),
        "per-app scope offers and edits its own gesture map"
    );
}

#[test]
fn a_gesture_button_stays_one_when_the_scope_returns_to_the_default_profile() {
    let mut state = state_with_a_known_mouse();
    let _ = state.commit_gesture_mode(ButtonId::DpiToggle, true);
    let global = state.current_gesture_maps();
    assert!(global.contains_key(&ButtonId::DpiToggle));

    let _ = state.set_editing_app(Some("com.apple.Safari".into()));
    assert_eq!(
        state.current_gesture_maps(),
        global,
        "an unoverridden app profile inherits the default gesture maps"
    );
    assert_eq!(state.gesture_bindings(), &global);
    assert_eq!(
        state.device_gesture_binding_count(),
        global.values().map(BTreeMap::len).sum::<usize>()
    );

    let _ = state.set_editing_app(None);
    assert_eq!(state.current_gesture_maps(), global);
}

#[test]
fn dpi_gesture_enablement_requires_measured_support_but_preserves_stored_maps() {
    for capabilities in [
        None,
        Some(Capabilities::presumed_from_kind(DeviceKind::Mouse)),
    ] {
        let mut state = state_with_a_known_mouse();
        let _ = state.commit_binding(ButtonId::DpiToggle, Action::Paste);
        state.devices.records[0].capabilities = capabilities;
        let _ = state.commit_gesture_mode(ButtonId::DpiToggle, true);
        assert!(
            !state
                .config
                .is_gesture_mode(KNOWN_MOUSE_KEY, ButtonId::DpiToggle)
        );
        assert_eq!(
            state.button_bindings().get(&ButtonId::DpiToggle),
            Some(&Action::Paste)
        );

        // A stored map survives a missing/negative capability snapshot and
        // remains editable and removable, but cannot be newly enabled.
        state
            .config
            .edit(|config| config.set_gesture_mode(KNOWN_MOUSE_KEY, ButtonId::DpiToggle, true));
        let _ =
            state.commit_gesture_binding(ButtonId::DpiToggle, GestureDirection::Up, Action::Copy);
        assert_eq!(
            state.current_gesture_maps()[&ButtonId::DpiToggle][&GestureDirection::Up],
            Action::Copy
        );
        let _ = state.commit_gesture_mode(ButtonId::DpiToggle, false);
        assert!(
            !state
                .config
                .is_gesture_mode(KNOWN_MOUSE_KEY, ButtonId::DpiToggle)
        );
        let _ = state.commit_gesture_mode(ButtonId::DpiToggle, true);
        assert!(
            !state
                .config
                .is_gesture_mode(KNOWN_MOUSE_KEY, ButtonId::DpiToggle)
        );
    }
}

#[test]
fn unsupported_controls_cannot_enter_gesture_mode_through_the_ui_state() {
    let mut state = state_with_a_known_mouse();

    for button in [
        ButtonId::LeftClick,
        ButtonId::RightClick,
        ButtonId::WheelTiltLeft,
        ButtonId::WheelTiltRight,
        ButtonId::Thumbwheel,
        ButtonId::ThumbwheelScrollUp,
        ButtonId::ThumbwheelScrollDown,
    ] {
        let _ = state.commit_gesture_mode(button, true);
        assert!(
            !state.config.is_gesture_mode(KNOWN_MOUSE_KEY, button),
            "unsupported control {button:?} entered gesture mode"
        );
    }
}

#[test]
fn middle_click_can_enter_gesture_mode_from_a_fresh_binding() {
    let mut state = state_with_a_known_mouse();

    let _ = state.commit_gesture_mode(ButtonId::MiddleClick, true);

    assert!(
        state
            .config
            .is_gesture_mode(KNOWN_MOUSE_KEY, ButtonId::MiddleClick)
    );
    assert_eq!(
        state
            .current_gesture_maps()
            .get(&ButtonId::MiddleClick)
            .and_then(|map| map.get(&GestureDirection::Click)),
        Some(&Action::MiddleClick),
        "a tap must retain native middle-click behavior"
    );
}

#[test]
fn middle_click_gesture_can_be_edited_disabled_and_reenabled() {
    let middle = BTreeMap::from([
        (GestureDirection::Click, Action::MiddleClick),
        (GestureDirection::Up, Action::Copy),
    ]);
    let mut config = Config::ephemeral();
    config.set_binding(
        KNOWN_MOUSE_KEY,
        ButtonId::MiddleClick,
        Binding::Gesture(middle.clone()),
    );
    let resolver = AssetResolver::new();
    let (commands, _receiver) = tokio::sync::mpsc::unbounded_channel();
    let mut state = AppState::new(Sources {
        inventories: &[direct_inventory([0xa3, 0x93, 0xca, 0xe0])],
        ..Sources::in_memory(config, &resolver, commands)
    });

    assert_eq!(
        state.current_gesture_maps().get(&ButtonId::MiddleClick),
        Some(&middle),
        "the inspector must expose the persisted directions"
    );

    let _ =
        state.commit_gesture_binding(ButtonId::MiddleClick, GestureDirection::Down, Action::Paste);
    assert_eq!(
        state
            .current_gesture_maps()
            .get(&ButtonId::MiddleClick)
            .and_then(|map| map.get(&GestureDirection::Down)),
        Some(&Action::Paste),
        "an existing Middle Click gesture must remain editable"
    );

    let _ = state.commit_gesture_mode(ButtonId::MiddleClick, false);
    assert!(
        !state
            .config
            .is_gesture_mode(KNOWN_MOUSE_KEY, ButtonId::MiddleClick)
    );
    assert!(
        !state
            .current_gesture_maps()
            .contains_key(&ButtonId::MiddleClick)
    );

    let _ = state.commit_gesture_mode(ButtonId::MiddleClick, true);
    assert!(
        state
            .config
            .is_gesture_mode(KNOWN_MOUSE_KEY, ButtonId::MiddleClick)
    );
    assert_eq!(
        state
            .current_gesture_maps()
            .get(&ButtonId::MiddleClick)
            .and_then(|map| map.get(&GestureDirection::Down)),
        Some(&Action::Paste),
        "re-enabling must restore the edited directions"
    );
}

#[test]
fn gesture_maps_cover_every_gesture_mode_button() {
    // With per-button gesture mode, the GUI's display maps carry one entry
    // per gesture-mode button: the dedicated button's seeded default map
    // plus a promoted OS-hook button's stored map - simultaneously.
    use openlogi_core::binding::{ButtonId, GestureDirection};

    let mut config = Config::default();
    config.set_device_identity(
        "2b042",
        DeviceIdentity {
            display_name: "MX Master 4".to_string(),
            kind: DeviceKind::Mouse,
            capabilities: Capabilities::presumed_from_kind(DeviceKind::Mouse),
            light_capabilities: None,
            model_info: None,
            codename: None,
            driver_id: None,
            registry_model_id: None,
            divertable_cids: Vec::new(),
            physical_layout: None,
        },
    );
    config.set_gesture_mode("2b042", ButtonId::Back, true);
    let (commands, _receiver) = tokio::sync::mpsc::unbounded_channel();
    let state = AppState::new(Sources::in_memory(config, &AssetResolver::new(), commands));

    let maps = state.current_gesture_maps();
    let dedicated = maps
        .get(&ButtonId::GestureButton)
        .expect("the dedicated button's default gesture mode must be shown");
    assert!(
        dedicated.contains_key(&GestureDirection::Up),
        "HID++ maps are shown seeded, matching watcher dispatch"
    );
    assert!(
        maps.contains_key(&ButtonId::Back),
        "a promoted OS-hook button gets its own menu simultaneously"
    );
}

#[test]
fn last_left_click_standing_and_safety_revert_timer_protect_primary_clicks() {
    use openlogi_core::binding::{Action, ButtonId};

    let mut config = Config::default();
    config.set_device_identity(
        "2b034",
        DeviceIdentity {
            display_name: "MX Master 3S".to_string(),
            kind: DeviceKind::Mouse,
            capabilities: Capabilities::presumed_from_kind(DeviceKind::Mouse),
            light_capabilities: None,
            model_info: None,
            codename: None,
            driver_id: None,
            registry_model_id: None,
            divertable_cids: Vec::new(),
            physical_layout: None,
        },
    );
    let (commands, _receiver) = tokio::sync::mpsc::unbounded_channel();
    let mut state = AppState::new(Sources::in_memory(config, &AssetResolver::new(), commands));

    // Removing the sole reachable Left Click must be refused with a Tier 3 notice.
    let _ = state.commit_binding(ButtonId::LeftClick, Action::Copy);
    assert!(
        state.last_left_click_blocked_notice().is_some(),
        "removing the last LeftClick must be blocked"
    );
    assert_ne!(
        state.button_bindings().get(&ButtonId::LeftClick),
        Some(&Action::Copy)
    );

    // Atomic Left/Right swap must succeed and arm the 15-second revert countdown.
    let _ = state.swap_primary_clicks();
    assert!(state.last_left_click_blocked_notice().is_none());
    assert_eq!(
        state.button_bindings().get(&ButtonId::LeftClick),
        Some(&Action::RightClick)
    );
    assert_eq!(
        state.button_bindings().get(&ButtonId::RightClick),
        Some(&Action::LeftClick)
    );
    let generation = state
        .pending_safety_revert()
        .expect("swap must arm 15s revert timer")
        .generation;

    // Resetting ONLY RightClick while LeftClick is still RightClick must be blocked.
    let _ = state.clear_binding(ButtonId::RightClick);
    assert!(
        state.last_left_click_blocked_notice().is_some(),
        "resetting the sole surrogate LeftClick must be blocked"
    );
    assert_eq!(
        state.button_bindings().get(&ButtonId::RightClick),
        Some(&Action::LeftClick)
    );

    // Letting the 15-second countdown expire must revert both clicks back to native.
    for _ in 0..15 {
        let (keep_going, _) = state.tick_safety_revert(generation);
        if !keep_going {
            break;
        }
    }
    assert!(state.pending_safety_revert().is_none());
    assert!(state.current_full_binding(ButtonId::LeftClick).is_none());
    assert!(state.current_full_binding(ButtonId::RightClick).is_none());
    assert_eq!(
        state.button_bindings().get(&ButtonId::LeftClick),
        Some(&Action::LeftClick)
    );
    assert_eq!(
        state.button_bindings().get(&ButtonId::RightClick),
        Some(&Action::RightClick)
    );

    // Confirming an armed swap disarms the timer without reverting.
    let _ = state.swap_primary_clicks();
    assert!(state.pending_safety_revert().is_some());
    let _ = state.confirm_safety_revert();
    assert!(state.pending_safety_revert().is_none());
    assert_eq!(
        state.button_bindings().get(&ButtonId::LeftClick),
        Some(&Action::RightClick)
    );
}

#[test]
fn mx_shift_layer_supports_five_direction_gestures_presets_demotion_and_reset() {
    use crate::state::BindingLayer;

    let mut state = state_with_a_known_mouse();
    let _ = state.set_binding_layer(BindingLayer::GShift);
    assert!(!state.has_custom_bindings_in_current_scope(false));
    assert!(state.current_gesture_maps().is_empty());

    // Promote MiddleClick to Gestures on the MX-Shift (GShift) layer.
    let _ = state.commit_gesture_mode(ButtonId::MiddleClick, true);
    assert!(state.has_custom_bindings_in_current_scope(false));
    assert!(
        state
            .config
            .gshift_gesture_bindings(KNOWN_MOUSE_KEY)
            .contains_key(&ButtonId::MiddleClick)
    );

    // Edit Click and Up directions on MX-Shift.
    let _ = state.commit_gesture_binding(ButtonId::MiddleClick, GestureDirection::Click, Action::PlayPause);
    let _ = state.commit_gesture_binding(ButtonId::MiddleClick, GestureDirection::Up, Action::VolumeUp);
    assert_eq!(
        state
            .current_gesture_maps()
            .get(&ButtonId::MiddleClick)
            .and_then(|m| m.get(&GestureDirection::Click)),
        Some(&Action::PlayPause)
    );
    assert_eq!(
        state.button_bindings().get(&ButtonId::MiddleClick),
        Some(&Action::PlayPause)
    );

    // Apply a 4-direction gesture preset on MX-Shift.
    let _ = state.commit_gesture_preset(
        ButtonId::MiddleClick,
        [
            (GestureDirection::Up, Action::VolumeUp),
            (GestureDirection::Down, Action::VolumeDown),
            (GestureDirection::Left, Action::PrevTrack),
            (GestureDirection::Right, Action::NextTrack),
        ],
    );
    assert_eq!(
        state
            .current_gesture_maps()
            .get(&ButtonId::MiddleClick)
            .and_then(|m| m.get(&GestureDirection::Right)),
        Some(&Action::NextTrack)
    );

    // Demote back to single action on MX-Shift; Click action survives in gshift_bindings.
    let _ = state.commit_gesture_mode(ButtonId::MiddleClick, false);
    assert!(!state.current_gesture_maps().contains_key(&ButtonId::MiddleClick));
    assert_eq!(
        state.button_bindings().get(&ButtonId::MiddleClick),
        Some(&Action::PlayPause)
    );

    // Promote again and reset the MX-Shift scope.
    let _ = state.commit_gesture_mode(ButtonId::MiddleClick, true);
    let _ = state.reset_current_scope_bindings(false);
    assert!(!state.has_custom_bindings_in_current_scope(false));
    assert!(state.current_gesture_maps().is_empty());
}

#[test]
fn per_app_full_bindings_and_apply_to_all_apps() {
    use openlogi_core::binding::WheelHoldBinding;

    let mut inventory = direct_inventory([0xa3, 0x93, 0xca, 0xe0]);
    inventory.paired[0]
        .capabilities
        .as_mut()
        .expect("fixture capabilities")
        .virtual_thumbwheel = true;
    let resolver = AssetResolver::new();
    let (commands, _receiver) = tokio::sync::mpsc::unbounded_channel();
    let mut state = AppState::new(Sources {
        inventories: &[inventory],
        ..Sources::in_memory(Config::ephemeral(), &resolver, commands)
    });

    // Seed two app profiles (`exe:code.exe` and `exe:chrome.exe`).
    let _ = state.set_editing_app(Some("exe:code.exe".into()));
    let _ = state.commit_long_press_binding(ButtonId::Back, Action::Undo, Action::Redo, None);
    assert_eq!(
        state.current_full_binding(ButtonId::Back),
        Some(Binding::LongPress(LongPressBinding::new(
            Action::Undo,
            Action::Redo
        )))
    );
    let _ = state.commit_wheel_hold(ButtonId::Forward, true);
    assert_eq!(
        state.current_full_binding(ButtonId::Forward),
        Some(Binding::WheelHold(WheelHoldBinding::horizontal_scroll(
            Action::MouseForward
        )))
    );

    let _ = state.set_editing_app(Some("exe:chrome.exe".into()));
    let _ = state.commit_binding(ButtonId::Back, Action::MouseBack);

    // Return to Default, set a Gesture binding on Back, and apply to all apps.
    let _ = state.set_editing_app(None);
    assert!(
        !matches!(
            state.current_full_binding(ButtonId::Back),
            Some(Binding::LongPress(_))
        ),
        "per-app LongPress must not mutate Default"
    );
    let _ = state.commit_gesture_mode(ButtonId::Back, true);
    let _ = state.commit_gesture_binding(
        ButtonId::Back,
        GestureDirection::Up,
        Action::MissionControl,
    );

    let (count, _) = state.apply_binding_to_all_apps(ButtonId::Back);
    assert_eq!(count, 2);
    assert_eq!(state.last_applied_to_all_apps_count(ButtonId::Back), Some(2));
    for app in ["exe:code.exe", "exe:chrome.exe"] {
        assert!(
            state.config.app_profiles(KNOWN_MOUSE_KEY).any(|p| p == app),
            "apply_binding_to_all_apps must keep profile tab {app}"
        );
        let effective = state
            .config
            .effective_bindings(KNOWN_MOUSE_KEY, Some(app))
            .remove(&ButtonId::Back);
        assert!(
            matches!(effective, Some(Binding::Gesture(_))),
            "expected {app} effective Back binding to become Gesture, got {effective:?}"
        );
    }
}

#[test]
fn destructive_power_actions_cannot_replace_last_left_click() {
    let resolver = AssetResolver::new();
    let (commands, _receiver) = tokio::sync::mpsc::unbounded_channel();
    let mut state = AppState::new(Sources {
        inventories: &[direct_inventory([0xa3, 0x93, 0xca, 0xe0])],
        ..Sources::in_memory(Config::ephemeral(), &resolver, commands)
    });

    for destructive in [Action::SignOut, Action::Hibernate, Action::ShutDown] {
        let _ = state.commit_binding(ButtonId::LeftClick, destructive.clone());
        assert_eq!(
            state.button_bindings().get(&ButtonId::LeftClick),
            Some(&Action::LeftClick),
            "{destructive:?} must be blocked when LeftClick is the sole primary click"
        );
    }

    // LongPress whose long action is ShutDown must also be rejected on the sole LeftClick.
    let _ = state.commit_long_press_binding(
        ButtonId::LeftClick,
        Action::LeftClick,
        Action::ShutDown,
        None,
    );
    assert!(
        !matches!(
            state.current_full_binding(ButtonId::LeftClick),
            Some(Binding::LongPress(_))
        )
    );
}

#[test]
fn freehand_fn_motion_commits_default_and_per_app_on_mx_shift() {
    use crate::state::BindingLayer;

    let resolver = AssetResolver::new();
    let (commands, _receiver) = tokio::sync::mpsc::unbounded_channel();
    let mut state = AppState::new(Sources {
        inventories: &[direct_inventory([0xa3, 0x93, 0xca, 0xe0])],
        ..Sources::in_memory(Config::ephemeral(), &resolver, commands)
    });

    let _ = state.set_binding_layer(BindingLayer::GShift);
    let _ = state.commit_fn_freehand_gesture_direction(
        GestureDirection::Left,
        Some(Action::PreviousDesktop),
    );
    assert_eq!(
        state
            .current_fn_freehand_gestures()
            .get(&GestureDirection::Left),
        Some(&Action::PreviousDesktop)
    );

    // Switch to an app profile while staying on MX-Shift (`BindingLayer::GShift`).
    let _ = state.set_editing_app(Some("exe:code.exe".into()));
    assert_eq!(state.binding_layer(), BindingLayer::GShift);
    assert!(!state.editing_app_has_fn_freehand_override());

    let _ = state.commit_fn_freehand_gestures(BTreeMap::from([
        (GestureDirection::Up, Action::ZoomIn),
        (GestureDirection::Down, Action::ZoomOut),
    ]));
    assert!(state.editing_app_has_fn_freehand_override());
    assert_eq!(
        state.current_fn_freehand_gestures().get(&GestureDirection::Up),
        Some(&Action::ZoomIn)
    );

    // Clearing the per-app override falls back to Default's free-hand Fn map.
    let _ = state.clear_app_fn_freehand_gestures();
    assert!(!state.editing_app_has_fn_freehand_override());
    assert_eq!(
        state
            .current_fn_freehand_gestures()
            .get(&GestureDirection::Left),
        Some(&Action::PreviousDesktop)
    );
}

#[test]
fn thumbwheel_double_tap_commits_and_clears_per_app_and_default() {
    let resolver = AssetResolver::new();
    let (commands, _receiver) = tokio::sync::mpsc::unbounded_channel();
    let mut state = AppState::new(Sources {
        inventories: &[direct_inventory([0xa3, 0x93, 0xca, 0xe0])],
        ..Sources::in_memory(Config::ephemeral(), &resolver, commands)
    });

    let _ = state.commit_binding(ButtonId::ThumbwheelDoubleTap, Action::PlayPause);
    assert_eq!(
        state.button_bindings().get(&ButtonId::ThumbwheelDoubleTap),
        Some(&Action::PlayPause)
    );

    let _ = state.set_editing_app(Some("exe:vlc.exe".into()));
    let _ = state.commit_binding(ButtonId::ThumbwheelDoubleTap, Action::MediaStop);
    assert_eq!(
        state.button_bindings().get(&ButtonId::ThumbwheelDoubleTap),
        Some(&Action::MediaStop)
    );

    let _ = state.clear_app_binding(ButtonId::ThumbwheelDoubleTap);
    assert_eq!(
        state.button_bindings().get(&ButtonId::ThumbwheelDoubleTap),
        Some(&Action::PlayPause)
    );

    let _ = state.set_editing_app(None);
    let _ = state.clear_binding(ButtonId::ThumbwheelDoubleTap);
    assert_eq!(
        state.button_bindings().get(&ButtonId::ThumbwheelDoubleTap),
        Some(&Action::None)
    );
}

#[test]
fn per_app_pointer_scroll_and_thumbwheel_overrides_round_trip() {
    let resolver = AssetResolver::new();
    let (commands, _receiver) = tokio::sync::mpsc::unbounded_channel();
    let mut state = AppState::new(Sources {
        inventories: &[direct_inventory([0xa3, 0x93, 0xca, 0xe0])],
        ..Sources::in_memory(Config::ephemeral(), &resolver, commands)
    });

    // Global thumbwheel direction defaults to false and toggles cleanly.
    assert!(!state.current_invert_thumbwheel());
    let _ = state.commit_invert_thumbwheel(true);
    assert!(state.current_invert_thumbwheel());

    // Open an app profile and override invert_scroll, invert_thumbwheel, and sensitivity.
    let _ = state.set_editing_app(Some("exe:excel.exe".into()));
    assert_eq!(state.editing_app_invert_thumbwheel_override(), None);
    assert!(state.current_invert_thumbwheel());

    let _ = state.commit_invert_thumbwheel(false);
    assert_eq!(state.editing_app_invert_thumbwheel_override(), Some(false));
    assert!(!state.current_invert_thumbwheel());

    let fast = ThumbwheelSensitivity::from_rounded(1.5);
    let _ = state.commit_current_thumbwheel_sensitivity(fast);
    assert_eq!(state.editing_app_thumbwheel_sensitivity_override(), Some(fast));
    assert_eq!(state.current_editing_thumbwheel_sensitivity(), fast);

    if state.current_scroll_inversion_available() {
        let _ = state.commit_invert_scroll(true);
        assert_eq!(state.editing_app_invert_scroll_override(), Some(true));
        assert!(state.current_invert_scroll());
        let _ = state.clear_app_invert_scroll();
        assert_eq!(state.editing_app_invert_scroll_override(), None);
    }

    let _ = state.clear_app_invert_thumbwheel();
    assert_eq!(state.editing_app_invert_thumbwheel_override(), None);
    assert!(state.current_invert_thumbwheel());

    let _ = state.clear_app_thumbwheel_sensitivity();
    assert_eq!(state.editing_app_thumbwheel_sensitivity_override(), None);
}

#[test]
fn detected_starter_apps_apply_non_destructively_and_report_configured() {
    use openlogi_core::app_discovery::DetectedInstalledApp;

    let resolver = AssetResolver::new();
    let (commands, _receiver) = tokio::sync::mpsc::unbounded_channel();
    let mut state = AppState::new(Sources {
        inventories: &[direct_inventory([0xa3, 0x93, 0xca, 0xe0])],
        ..Sources::in_memory(Config::ephemeral(), &resolver, commands)
    });

    // Pre-configure one custom binding on `exe:code.exe` to prove non-destructive merge.
    let _ = state.set_editing_app(Some("exe:code.exe".into()));
    let _ = state.commit_binding(ButtonId::Back, Action::Screenshot);
    let _ = state.set_editing_app(None);

    assert!(state.is_starter_app_configured("exe:code.exe"));
    assert!(!state.is_starter_app_configured("exe:chrome.exe"));

    let detected = vec![
        DetectedInstalledApp {
            exe_name: "code.exe".into(),
            app_key: "exe:code.exe".into(),
            display_name: "Visual Studio Code".into(),
            template_id: "code-editors",
            install_hint: "Microsoft VS Code/Code.exe".into(),
        },
        DetectedInstalledApp {
            exe_name: "chrome.exe".into(),
            app_key: "exe:chrome.exe".into(),
            display_name: "Google Chrome".into(),
            template_id: "web-browsers",
            install_hint: "Google/Chrome/Application/chrome.exe".into(),
        },
    ];

    let (_, applied, _) = state
        .commit_apply_detected_starter_apps(&detected)
        .expect("bulk starter onboarding succeeds");
    assert_eq!(applied, 2);
    assert!(state.is_starter_app_configured("exe:chrome.exe"));

    // Existing custom Back binding on `exe:code.exe` must be preserved.
    assert_eq!(
        state
            .config
            .per_app_overrides(KNOWN_MOUSE_KEY, "exe:code.exe")
            .and_then(|m| m.get(&ButtonId::Back)),
        Some(&Binding::Single(Action::Screenshot))
    );
}

#[test]
fn per_app_freehand_fn_off_and_reset_scope_isolation_preserve_global_gshift() {
    use crate::state::BindingLayer;

    let resolver = AssetResolver::new();
    let (commands, _receiver) = tokio::sync::mpsc::unbounded_channel();
    let mut state = AppState::new(Sources {
        inventories: &[direct_inventory([0xa3, 0x93, 0xca, 0xe0])],
        ..Sources::in_memory(Config::ephemeral(), &resolver, commands)
    });

    // Configure device-global G-Shift button and Default free-hand Fn motion.
    let _ = state.set_binding_layer(BindingLayer::GShift);
    let _ = state.commit_binding(ButtonId::Forward, Action::MissionControl);
    let _ = state.commit_fn_freehand_gestures(BTreeMap::from([
        (GestureDirection::Left, Action::PreviousDesktop),
        (GestureDirection::Right, Action::NextDesktop),
    ]));
    assert!(
        state
            .config
            .gshift_overrides(KNOWN_MOUSE_KEY)
            .is_some_and(|m| m.get(&ButtonId::Forward) == Some(&Action::MissionControl))
    );

    // Default + Normal tracks fn_freehand_gestures as customized.
    let _ = state.set_binding_layer(BindingLayer::Normal);
    assert!(state.has_custom_default_device_bindings());

    // Enter app profile `exe:figma.exe` on MX-Shift (`BindingLayer::GShift`) and set explicit `Off`.
    let _ = state.set_editing_app(Some("exe:figma.exe".into()));
    let _ = state.set_binding_layer(BindingLayer::GShift);
    assert_eq!(
        state
            .current_fn_freehand_gestures()
            .get(&GestureDirection::Left),
        Some(&Action::PreviousDesktop),
        "before overriding, app profile inherits Default free-hand Fn gestures"
    );

    let _ = state.commit_fn_freehand_gestures(BTreeMap::new());
    assert!(
        state.editing_app_has_fn_freehand_override(),
        "explicit empty map must register as an explicit per-app Off override"
    );
    assert!(
        state.current_fn_freehand_gestures().is_empty(),
        "explicit per-app Off must suppress Default free-hand Fn gestures in that app"
    );
    assert!(state.has_custom_bindings_in_current_scope(false));

    // Resetting while `editing_app.is_some()` on `BindingLayer::GShift` must ONLY reset
    // the app profile and NEVER wipe device-global `gshift_bindings` or `fn_freehand_gestures`.
    let _ = state.reset_current_scope_bindings(false);
    assert!(!state.editing_app_has_fn_freehand_override());
    assert_eq!(
        state
            .config
            .gshift_overrides(KNOWN_MOUSE_KEY)
            .and_then(|m| m.get(&ButtonId::Forward)),
        Some(&Action::MissionControl),
        "resetting an app profile on MX-Shift must never clear device-global gshift_bindings"
    );
    assert_eq!(
        state
            .current_fn_freehand_gestures()
            .get(&GestureDirection::Left),
        Some(&Action::PreviousDesktop),
        "after resetting the app profile, Default free-hand Fn gestures remain intact"
    );

    // Returning to Default + Normal and resetting clears Default `fn_freehand_gestures` too.
    let _ = state.set_editing_app(None);
    let _ = state.set_binding_layer(BindingLayer::Normal);
    let _ = state.reset_current_scope_bindings(false);
    assert!(state.config.fn_freehand_gestures(KNOWN_MOUSE_KEY).is_empty());
}

#[test]
fn starter_apps_respect_keyboard_capabilities_and_zero_device_action_ring_scope() {
    use super::fn_lock::keyboard_inventory;
    use openlogi_core::app_discovery::DetectedInstalledApp;

    let resolver = AssetResolver::new();

    // 1. Zero paired hardware devices: Action Ring onboarding still succeeds and
    //    leaves `config.devices` completely empty.
    let (cmd_empty, _rx_empty) = tokio::sync::mpsc::unbounded_channel();
    let mut empty_state = AppState::new(Sources {
        inventories: &[],
        ..Sources::in_memory(Config::ephemeral(), &resolver, cmd_empty)
    });
    assert!(empty_state.target_profile_device().is_none());
    assert!(empty_state.action_ring_profile_target_key().is_some());

    let detected_browser = vec![DetectedInstalledApp {
        exe_name: "firefox.exe".into(),
        app_key: "exe:firefox.exe".into(),
        display_name: "Mozilla Firefox".into(),
        template_id: "web-browsers",
        install_hint: "Mozilla Firefox/firefox.exe".into(),
    }];
    let (applied_ring, _) = empty_state
        .commit_apply_detected_starter_apps_to_action_ring(&detected_browser)
        .expect("Action Ring onboarding works with zero paired devices");
    assert_eq!(applied_ring, 1);
    assert!(empty_state.is_action_ring_starter_app_configured("exe:firefox.exe"));
    let _ = empty_state
        .commit_apply_starter_template_to_action_ring("code-editors")
        .expect("Action Ring category template applies with zero paired devices");
    assert!(empty_state.is_action_ring_starter_app_configured("exe:code.exe"));
    assert!(
        empty_state.config.devices.is_empty(),
        "Action Ring starter onboarding must not create spurious device entries"
    );

    // 2. Keyboard device (`MX Mechanical` / `Craft`): applying starter templates or
    //    detected starter apps never writes mouse buttons, per_app_dpi, or per_app_smartshift.
    let mut kb_inv = keyboard_inventory(true);
    if let Some(caps) = kb_inv.paired[0].capabilities.as_mut() {
        caps.crown = true;
    }
    let (cmd_kb, _rx_kb) = tokio::sync::mpsc::unbounded_channel();
    let mut kb_state = AppState::new(Sources {
        inventories: &[kb_inv],
        ..Sources::in_memory(Config::ephemeral(), &resolver, cmd_kb)
    });
    let (kb_key, _) = kb_state
        .target_profile_device()
        .expect("keyboard is a valid starter profile target");

    let _ = kb_state
        .commit_apply_starter_template("creative-design")
        .expect("starter template applies to keyboard");
    let (_, applied_kb, _) = kb_state
        .commit_apply_detected_starter_apps(&detected_browser)
        .expect("detected starter apps apply to keyboard");
    assert_eq!(applied_kb, 1);

    let kb_cfg = kb_state
        .config
        .devices
        .get(&kb_key)
        .expect("keyboard config exists");
    assert!(
        kb_cfg.per_app_bindings.is_empty(),
        "keyboard must never receive mouse ButtonId overrides from starter templates"
    );
    assert!(
        kb_cfg.per_app_dpi.is_empty(),
        "keyboard must never receive per_app_dpi from starter templates"
    );
    assert!(
        kb_cfg.per_app_smartshift.is_empty(),
        "keyboard must never receive per_app_smartshift from starter templates"
    );
    assert!(
        kb_cfg
            .crown
            .as_ref()
            .is_some_and(|c| !c.per_app.is_empty()),
        "Crown-capable keyboard receives per-app Crown tool_cycle presets"
    );
    assert!(kb_state.config.action_ring.per_app.contains_key("exe:firefox.exe"));
}

#[test]
fn primary_left_and_right_clicks_reject_confirmation_power_actions() {
    let resolver = AssetResolver::new();
    let (commands, _receiver) = tokio::sync::mpsc::unbounded_channel();
    let mut state = AppState::new(Sources {
        inventories: &[direct_inventory([0xa3, 0x93, 0xca, 0xe0])],
        ..Sources::in_memory(Config::ephemeral(), &resolver, commands)
    });

    // Put LeftClick on MiddleClick so Last-Left-Click-Standing would not block LeftClick.
    let _ = state.commit_binding(ButtonId::MiddleClick, Action::LeftClick);

    for primary in [ButtonId::LeftClick, ButtonId::RightClick] {
        let before = state.button_bindings().get(&primary).cloned();
        for forbidden in [Action::SignOut, Action::ShutDown] {
            assert!(forbidden.requires_power_confirmation());
            let _ = state.commit_binding(primary, forbidden.clone());
            assert_eq!(
                state.button_bindings().get(&primary),
                before.as_ref(),
                "{forbidden:?} must be rejected on {primary:?}"
            );
            let _ = state.commit_long_press_binding(
                primary,
                Action::Copy,
                forbidden.clone(),
                Some(500),
            );
            assert!(
                !matches!(
                    state.current_full_binding(primary),
                    Some(Binding::LongPress(_))
                ),
                "long-press {forbidden:?} must be rejected on {primary:?}"
            );
        }
    }
}

#[test]
fn pointer_per_app_dpi_survives_inventory_refresh_and_resets_with_profile() {
    use openlogi_core::device::{BatteryInfo, BatteryLevel, BatteryStatus};
    use openlogi_core::hid::Dpi;

    let resolver = AssetResolver::new();
    let (commands, _receiver) = tokio::sync::mpsc::unbounded_channel();
    let mut inv = direct_inventory([0xa3, 0x93, 0xca, 0xe0]);
    let mut state = AppState::new(Sources {
        inventories: std::slice::from_ref(&inv),
        ..Sources::in_memory(Config::ephemeral(), &resolver, commands)
    });

    let global_dpi = Dpi::new(1000);
    let app_dpi = Dpi::new(2400);
    let key = state.current_record().expect("mouse selected").device_key();
    state.config.edit(|cfg| {
        cfg.set_dpi(KNOWN_MOUSE_KEY, global_dpi);
        cfg.set_per_app_dpi(KNOWN_MOUSE_KEY, "exe:blender.exe", Some(app_dpi));
        cfg.set_per_app_smartshift(
            KNOWN_MOUSE_KEY,
            "exe:blender.exe",
            Some(openlogi_core::config::SmartShift::from_persistable_status(
                SmartShiftStatus {
                    mode: SmartShiftMode::Free,
                    auto_disengage: SmartShiftAutoDisengage::Permanent,
                    tunable_torque: None,
                },
            )),
        );
    });
    let _ = state.set_editing_app(Some("exe:blender.exe".into()));
    assert_eq!(state.dpi(), app_dpi);

    // Simulate a background battery update causing `refresh_inventories` to rebuild records.
    inv.paired[0].battery = Some(BatteryInfo {
        percentage: Some(72),
        level: BatteryLevel::Good,
        status: BatteryStatus::Discharging,
    });
    let _ = state.refresh_inventories(&[inv], &[], &resolver, &[]);
    assert_eq!(
        state.dpi(),
        app_dpi,
        "background inventory refresh must not snap Pointer DPI back to global DPI while editing an app profile"
    );

    // Resetting the app profile restores `self.pointer.dpi` to global_dpi and emits DpiChanged.
    let reset_events = state.reset_app_profile(&key, "exe:blender.exe");
    assert_eq!(state.dpi(), global_dpi);
    assert!(reset_events.contains(&StateEvent::DpiChanged(key.clone())));
    assert!(reset_events.contains(&StateEvent::SmartShiftChanged(key)));
}

#[test]
fn device_gesture_binding_count_includes_per_app_and_freehand_gestures() {
    use crate::state::BindingLayer;

    let resolver = AssetResolver::new();
    let (commands, _receiver) = tokio::sync::mpsc::unbounded_channel();
    let mut state = AppState::new(Sources {
        inventories: &[direct_inventory([0xa3, 0x93, 0xca, 0xe0])],
        ..Sources::in_memory(Config::ephemeral(), &resolver, commands)
    });

    let baseline = state.device_gesture_binding_count();

    // Add 2 Default free-hand Fn directions.
    let _ = state.set_binding_layer(BindingLayer::GShift);
    let _ = state.commit_fn_freehand_gestures(BTreeMap::from([
        (GestureDirection::Up, Action::VolumeUp),
        (GestureDirection::Down, Action::VolumeDown),
    ]));
    assert_eq!(state.device_gesture_binding_count(), baseline + 2);

    // Add a per-app gesture override on Forward (+4 default directions) and per-app free-hand (+1).
    let _ = state.set_binding_layer(BindingLayer::Normal);
    let _ = state.set_editing_app(Some("exe:gimp.exe".into()));
    let _ = state.commit_gesture_mode(ButtonId::Forward, true);
    let _ =
        state.commit_gesture_binding(ButtonId::Forward, GestureDirection::Left, Action::Undo);
    let _ = state.commit_fn_freehand_gestures(BTreeMap::from([(
        GestureDirection::Right,
        Action::Redo,
    )]));
    assert!(state.device_gesture_binding_count() >= baseline + 4);
}

#[test]
fn keyboard_per_app_long_press_commits_without_mutating_default() {
    use super::fn_lock::keyboard_inventory;
    use openlogi_core::binding::Cid;

    let resolver = AssetResolver::new();
    let (commands, _receiver) = tokio::sync::mpsc::unbounded_channel();
    let mut state = AppState::new(Sources {
        inventories: &[keyboard_inventory(true)],
        ..Sources::in_memory(Config::ephemeral(), &resolver, commands)
    });
    let kb_key = state
        .current_record()
        .and_then(|r| r.persistent_config_key())
        .expect("persistent keyboard")
        .to_owned();
    let calc_key = ButtonId::Control(Cid::RIGHT_PAGING);

    // Seed Default as Single(Copy).
    let _ = state.commit_binding(calc_key, Action::Copy);
    assert_eq!(
        state.config.stored_bindings(&kb_key).get(&calc_key),
        Some(&Binding::Single(Action::Copy))
    );

    // Switch to `exe:excel.exe` and configure Tap & long press (Paste / Undo, 650 ms).
    let _ = state.set_editing_app(Some("exe:excel.exe".into()));
    let _ = state.commit_long_press_binding(calc_key, Action::Paste, Action::Undo, Some(650));

    let Some(Binding::LongPress(lp)) = state
        .config
        .per_app_overrides(&kb_key, "exe:excel.exe")
        .and_then(|m| m.get(&calc_key))
    else {
        panic!("expected Binding::LongPress stored in per_app_bindings");
    };
    assert_eq!(lp.short(), &Action::Paste);
    assert_eq!(lp.long(), &Action::Undo);
    assert_eq!(lp.threshold_ms(), Some(650));

    // Default binding must remain untouched as Single(Copy).
    assert_eq!(
        state.config.stored_bindings(&kb_key).get(&calc_key),
        Some(&Binding::Single(Action::Copy))
    );
}
