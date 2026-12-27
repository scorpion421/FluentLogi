//! What a config reload or an app switch publishes to the hook and the capture managers.

use std::collections::BTreeSet;

use openlogi_core::device_order::PhysicalDeviceKey;
use openlogi_hid::reprog_controls::BACK_CIDS;

use super::*;
use crate::runtime::PointerSelection;

#[test]
fn a_new_route_does_not_rearm_an_existing_capture() {
    let mut orch = orchestrator(Config::default());
    let old = direct_inventory(Some("old"), [1, 2, 3, 4]);
    let mut new = direct_inventory(Some("new"), [5, 6, 7, 8]);
    new.receiver.product_id = 0xb042;
    orch.refresh_inventory(std::slice::from_ref(&old), &[], false);
    let before = orch.shared.capture_plans.borrow().plans()[0].target.clone();
    orch.refresh_inventory(&[old, new], &[], false);
    let plans = orch.shared.capture_plans.borrow();
    let retained = plans
        .plans()
        .iter()
        .find(|plan| plan.target.route == before.route)
        .unwrap();
    assert_eq!(
        retained.target, before,
        "discovery on another route must not send the existing capture into native teardown"
    );
}

#[test]
fn settings_reapply_after_a_node_change_does_not_rearm_other_captures() {
    let mut orch = orchestrator(Config::default());
    let inventory = direct_inventory(Some("old"), [1, 2, 3, 4]);
    orch.refresh_inventory(std::slice::from_ref(&inventory), &[], false);
    let before = orch.shared.capture_plans.borrow().clone();
    orch.reapply_volatile_on_next_refresh();
    orch.refresh_inventory(std::slice::from_ref(&inventory), &[], false);
    assert_eq!(
        orch.shared.capture_plans.borrow().as_ref(),
        before.as_ref(),
        "general settings reapply must not retire an unrelated capture on node changes"
    );
}

#[test]
fn a_device_wake_does_not_rearm_other_routes_but_system_resume_does() {
    for resume_first in [false, true] {
        let mut orch = orchestrator(Config::default());
        let old = direct_inventory(Some("old"), [1, 2, 3, 4]);
        let mut other = direct_inventory(Some("other"), [5, 6, 7, 8]);
        other.receiver.product_id = 0xb042;
        let devices = [old, other];
        orch.refresh_inventory(&devices, &[], false);
        let before = orch.shared.capture_plans.borrow().clone();
        orch.reapply_reconnected_on_next_refresh();
        orch.refresh_inventory(&devices, &[], false);
        assert_eq!(
            orch.shared.capture_plans.borrow().as_ref(),
            before.as_ref(),
            "a session owns its wireless wake rearm; an identity-free notification must not cycle every capture"
        );
        if resume_first {
            orch.reapply_after_system_resume();
            orch.reapply_reconnected_on_next_refresh();
        } else {
            orch.reapply_reconnected_on_next_refresh();
            orch.reapply_after_system_resume();
        }
        orch.refresh_inventory(&devices, &[], false);
        let resumed = orch.shared.capture_plans.borrow().clone();
        for (old, new) in before.plans().iter().zip(resumed.plans()) {
            assert_ne!(
                old.target.rearm_generation, new.target.rearm_generation,
                "a system wake must retain its request to rearm every online route"
            );
        }
        orch.refresh_inventory(&devices, &[], false);
        assert_eq!(
            orch.shared.capture_plans.borrow().as_ref(),
            resumed.as_ref(),
            "the refresh that rearmed every route drains the wake's request"
        );
    }
}

#[test]
fn config_reload_publishes_scroll_preferences_without_restarting_the_hook() {
    let mut orch = orchestrator(Config::default());
    orch.set_current_app(Some(ForegroundApp::unnamed("chrome.exe".into())));
    let preferences = Arc::clone(&orch.shared.scroll_preferences);
    assert!(!preferences.smooth_scroll_enabled());
    assert_eq!(
        preferences.vertical_sensitivity(),
        VerticalScrollSensitivity::DEFAULT
    );

    let mut config = Config::default();
    config.app_settings.smooth_scroll = true;
    config.app_settings.vertical_scroll_sensitivity =
        VerticalScrollSensitivity::try_new(7).expect("valid sensitivity");
    orch.reload_config(config);

    assert!(preferences.smooth_scroll_enabled());
    assert_eq!(
        preferences.vertical_sensitivity(),
        VerticalScrollSensitivity::try_new(7).expect("valid sensitivity")
    );
}

#[test]
fn desktop_switches_follow_the_animation_setting() {
    let mut settings = Config::default().app_settings;
    assert_eq!(
        desktop_switch(&settings),
        openlogi_inject::DesktopSwitch::Animated
    );
    settings.animate_desktop_switch = false;
    assert_eq!(
        desktop_switch(&settings),
        openlogi_inject::DesktopSwitch::Instant
    );
}

/// The published capture plan's Back binding for the first device, if any.
fn published_back_binding(orch: &Orchestrator) -> Option<Action> {
    let published = orch.shared.capture_plans.borrow();
    published.plans().first().and_then(|plan| {
        plan.dispatch
            .bindings
            .get(&ButtonId::Back)
            .map(Binding::click_action)
    })
}

/// The published plan carries the held-wheel inversion of the device's
/// link, which `plan_for_device` alone cannot resolve.
#[test]
fn published_plans_carry_the_held_wheel_inversion_of_the_link() {
    let mut config = Config::default();
    config.set_invert_scroll("a", false);
    let mut device = dev("a", 1, true);
    device.capabilities = Some(Capabilities {
        scroll_inversion: true,
        ..Capabilities::default()
    });
    let mut link = LinkConfig::default();
    link.overrides.invert_scroll = Some(true);
    config
        .devices
        .entry("a".to_owned())
        .or_default()
        .links
        .insert(stable_id(&device).route_key(), link);
    let mut orch = orchestrator(config);
    orch.devices = vec![device];
    orch.rebuild();
    let published = orch.shared.capture_plans.borrow();
    let plan = published
        .plans()
        .first()
        .expect("the online device is planned");
    assert!(plan.dispatch.invert_wheel);
}

/// A smooth-wheel device's published plan asks its session to divert the
/// wheel once the hook may post the scrolling, and leaves it native again
/// when the hook goes away.
#[test]
fn published_plans_divert_the_main_wheel_only_while_the_hook_runs() {
    let mut config = Config::default();
    config.set_smooth_wheel("a", true);
    let mut device = dev("a", 1, true);
    device.capabilities = Some(Capabilities {
        hires_wheel: true,
        ..Capabilities::default()
    });
    let mut orch = orchestrator(config);
    orch.devices = vec![device];
    let main_wheel = |orch: &Orchestrator| {
        orch.shared
            .capture_plans
            .borrow()
            .plans()
            .first()
            .expect("the online device is planned")
            .target
            .spec
            .divert_main_wheel
    };
    orch.set_os_mouse_hook_available(true);
    orch.rebuild();
    assert_eq!(
        main_wheel(&orch),
        Some(openlogi_hid::session::gesture::MainWheelDivert {
            resolution: None,
            inverted: None,
            high_resolution: true,
        })
    );
    orch.set_os_mouse_hook_available(false);
    orch.rebuild();
    assert_eq!(main_wheel(&orch), None);
}

#[test]
fn app_switch_republishes_capture_plans() {
    // HID++ dispatch reads `plan.dispatch.bindings` at event time, so a
    // foreground-app change must republish the capture plans - their
    // binding maps and divert sets are per-app effective - or every
    // diverted button keeps firing the previous app's actions.
    let mut config = Config::default();
    config.app_settings.mouse_profile_target = openlogi_core::config::MouseProfileTarget::Focused;
    config.set_per_app_binding(
        "a",
        "com.example.editor",
        ButtonId::Back,
        Some(Action::Undo),
    );
    let mut orch = orchestrator(config);
    orch.devices = vec![dev("a", 1, true)];
    orch.rebuild();
    assert_ne!(
        published_back_binding(&orch),
        Some(Action::Undo),
        "no per-app overlay while no app is in front"
    );
    orch.set_current_app(Some(ForegroundApp::unnamed("com.example.editor".into())));
    assert_eq!(published_back_binding(&orch), Some(Action::Undo));
}

#[test]
fn app_switch_cancels_held_buttons_only_when_a_per_app_override_is_involved() {
    let mut config = Config::default();
    config.set_per_app_binding("a", "editor", ButtonId::Back, Some(Action::Undo));
    let mut orch = orchestrator(config);
    orch.devices = vec![dev("a", 1, true)];
    orch.rebuild();
    // No profile on either side: a desktop-switch gesture changing the front
    // app must not end its own hold (#1634).
    assert!(!orch.set_current_app(Some(ForegroundApp::unnamed("finder".into()))));
    assert!(!orch.set_current_app(Some(ForegroundApp::unnamed("safari".into()))));
    // Entering or leaving an app with a profile changes the bindings.
    assert!(orch.set_current_app(Some(ForegroundApp::unnamed("editor".into()))));
    assert!(orch.set_current_app(Some(ForegroundApp::unnamed("safari".into()))));
}

#[test]
fn pointer_profiles_switch_to_desktop_without_changing_keyboard_focus() {
    use openlogi_hook::{PointerContext, PointerTarget};

    let mut config = Config::default();
    config.set_binding(
        "a",
        ButtonId::Back,
        Binding::Single(Action::PreviousDesktop),
    );
    config.set_per_app_binding("a", "browser", ButtonId::Back, Some(Action::BrowserBack));
    config.set_per_app_binding("keyboard", "browser", ButtonId::Back, Some(Action::Copy));
    let mut orch = orchestrator(config.clone());
    let mut keyboard = dev("keyboard", 2, true);
    keyboard.kind = DeviceKind::Keyboard;
    orch.devices = vec![dev("a", 1, true), keyboard];
    orch.set_current_app(Some(ForegroundApp::unnamed("browser".into())));
    let window = PointerTarget::Window {
        process_id: 41,
        window_id: 7,
    };
    assert!(orch.set_pointer_context(PointerContext {
        app: Some(ForegroundApp::unnamed("browser".into())),
        target: window,
        elevated_above_self: false,
    }));
    assert_eq!(published_back_binding(&orch), Some(Action::BrowserBack));
    assert!(orch.set_pointer_context(PointerContext {
        app: None,
        target: PointerTarget::Desktop,
        elevated_above_self: false,
    }));
    assert_eq!(published_back_binding(&orch), Some(Action::PreviousDesktop));
    {
        let maps = orch.shared.hook_maps.read().expect("hook maps");
        assert_eq!(
            maps.bindings[&ButtonId::Back].click_action(),
            Action::PreviousDesktop
        );
        assert_eq!(
            maps.pointer.as_ref().map(PointerSelection::target),
            Some(PointerTarget::Desktop)
        );
    }
    let published = orch.shared.capture_plans.borrow();
    let keyboard = published
        .plans()
        .iter()
        .find(|plan| plan.dispatch.config_key == "keyboard")
        .expect("keyboard plan");
    assert_eq!(
        keyboard.dispatch.bindings[&ButtonId::Back].click_action(),
        Action::Copy
    );
    assert_eq!(keyboard.dispatch.pointer, None);
    drop(published);
    assert_eq!(orch.current_app.as_deref(), Some("browser"));

    // The explicit option takes effect immediately without moving the pointer.
    config.app_settings.mouse_profile_target = openlogi_core::config::MouseProfileTarget::Focused;
    orch.reload_config(config);
    assert_eq!(published_back_binding(&orch), Some(Action::BrowserBack));
    assert_eq!(
        orch.shared.hook_maps.read().expect("hook maps").pointer,
        None
    );
}

#[test]
fn pointer_selection_names_the_buttons_bound_unlike_the_focused_app() {
    use openlogi_hook::{PointerContext, PointerTarget};

    use crate::runtime::FocusBinding;
    // #2214: over the desktop or an unfocused window, a press sends its
    // keystrokes only when the focused app binds the button the same way.
    let mut config = Config::default();
    config.set_binding("a", ButtonId::Back, Binding::Single(Action::Copy));
    config.set_per_app_binding("a", "editor", ButtonId::Forward, Some(Action::Undo));
    config.set_per_app_binding("a", "browser", ButtonId::Forward, Some(Action::Undo));
    config.set_per_app_binding("a", "browser", ButtonId::Back, Some(Action::BrowserBack));
    let mut orch = orchestrator(config);
    orch.devices = vec![dev("a", 1, true)];
    let unlike_focus = |orch: &Orchestrator| {
        let hook = orch.shared.hook_maps.read().expect("maps").pointer.clone();
        let plan = orch
            .shared
            .capture_plans
            .borrow()
            .plans()
            .first()
            .expect("mouse plan")
            .dispatch
            .pointer
            .clone();
        assert_eq!(hook, plan, "OS hook and HID++ share one mouse context");
        let selection = hook.expect("pointer mode");
        [ButtonId::Back, ButtonId::Forward]
            .into_iter()
            .filter(|&button| selection.press(button).focus == FocusBinding::Distinct)
            .collect::<BTreeSet<_>>()
    };
    orch.set_current_app(Some(ForegroundApp::unnamed("finder".into())));
    orch.set_pointer_context(PointerContext {
        app: None,
        target: PointerTarget::Desktop,
        elevated_above_self: false,
    });
    // Neither the desktop nor Finder has a profile.
    assert_eq!(unlike_focus(&orch), BTreeSet::new());
    // The editor overrides Forward only. Back's global binding is still shared.
    orch.set_current_app(Some(ForegroundApp::unnamed("editor".into())));
    assert_eq!(unlike_focus(&orch), BTreeSet::from([ButtonId::Forward]));
    // Over a browser window, Forward is overridden the same way as in the
    // focused editor. Only Back differs.
    orch.set_pointer_context(PointerContext {
        app: Some(ForegroundApp::unnamed("browser".into())),
        target: PointerTarget::Window {
            process_id: 41,
            window_id: 7,
        },
        elevated_above_self: false,
    });
    assert_eq!(unlike_focus(&orch), BTreeSet::from([ButtonId::Back]));
    // Focus moves into the hovered app.
    orch.set_current_app(Some(ForegroundApp::unnamed("browser".into())));
    assert_eq!(unlike_focus(&orch), BTreeSet::new());
}

#[test]
fn unidentified_pointer_context_uses_the_focused_profile_never_the_desktop() {
    use openlogi_hook::{PointerContext, PointerTarget};
    let mut config = Config::default();
    config.set_binding(
        "a",
        ButtonId::Back,
        Binding::Single(Action::PreviousDesktop),
    );
    config.set_per_app_binding("a", "browser", ButtonId::Back, Some(Action::BrowserBack));
    let mut orch = orchestrator(config);
    orch.devices = vec![dev("a", 1, true)];
    orch.set_current_app(Some(ForegroundApp::unnamed("browser".into())));
    let published_pointer_target = |orch: &Orchestrator| {
        let hook = orch.shared.hook_maps.read().expect("maps").pointer.clone();
        let plan = orch
            .shared
            .capture_plans
            .borrow()
            .plans()
            .first()
            .expect("mouse plan")
            .dispatch
            .pointer
            .clone();
        assert_eq!(hook, plan, "OS hook and HID++ share one mouse context");
        hook.as_ref().map(PointerSelection::target)
    };
    assert!(orch.set_pointer_context(PointerContext {
        app: None,
        target: PointerTarget::Desktop,
        elevated_above_self: false,
    }));
    assert_eq!(published_back_binding(&orch), Some(Action::PreviousDesktop));

    // An overlay or a failed lookup leaves the target unidentified, possibly
    // for the whole session. The mouse then uses the focused application's
    // profile, as `mouse_profile_target = "focused"` would, never the
    // desktop's, and every press stays revalidated against the pointer.
    assert!(
        orch.set_pointer_context(PointerContext {
            app: None,
            target: PointerTarget::Unavailable,
            elevated_above_self: false,
        }),
        "presses resolved against the desktop's profile must end"
    );
    assert_eq!(published_back_binding(&orch), Some(Action::BrowserBack));
    assert_eq!(
        published_pointer_target(&orch),
        Some(PointerTarget::Unavailable)
    );

    // Reaching an identified target ends presses resolved against the
    // focused profile, exactly as moving between two windows does.
    assert!(orch.set_pointer_context(PointerContext {
        app: None,
        target: PointerTarget::Desktop,
        elevated_above_self: false,
    }));
    assert_eq!(published_back_binding(&orch), Some(Action::PreviousDesktop));
    assert_eq!(
        published_pointer_target(&orch),
        Some(PointerTarget::Desktop)
    );

    // Unsupported compositors follow focus outright: nothing to revalidate.
    orch.set_pointer_context(PointerContext {
        app: None,
        target: PointerTarget::Unsupported,
        elevated_above_self: false,
    });
    assert_eq!(published_back_binding(&orch), Some(Action::BrowserBack));
    assert_eq!(published_pointer_target(&orch), None);
}

#[test]
fn unidentified_pointer_context_without_a_focused_app_uses_the_global_bindings() {
    use openlogi_hook::{PointerContext, PointerTarget};
    // Before the foreground watcher publishes an app there is no focused
    // profile to fall back on. The global bindings then apply, exactly as
    // `mouse_profile_target = "focused"` applies them in the same state, and
    // the press stays pointer-scoped so it ends once a target is identified.
    let bindings = |config: &mut Config| {
        config.set_binding(
            "a",
            ButtonId::Back,
            Binding::Single(Action::PreviousDesktop),
        );
        config.set_per_app_binding("a", "browser", ButtonId::Back, Some(Action::BrowserBack));
    };
    let mut config = Config::default();
    bindings(&mut config);
    let mut orch = orchestrator(config);
    orch.devices = vec![dev("a", 1, true)];
    orch.set_current_app(None);
    orch.rebuild();
    orch.set_pointer_context(PointerContext {
        app: None,
        target: PointerTarget::Unavailable,
        elevated_above_self: false,
    });
    assert_eq!(published_back_binding(&orch), Some(Action::PreviousDesktop));
    assert_eq!(
        orch.shared
            .hook_maps
            .read()
            .expect("maps")
            .pointer
            .as_ref()
            .map(PointerSelection::target),
        Some(PointerTarget::Unavailable)
    );

    let mut config = Config::default();
    config.app_settings.mouse_profile_target = openlogi_core::config::MouseProfileTarget::Focused;
    bindings(&mut config);
    let mut orch = orchestrator(config);
    orch.devices = vec![dev("a", 1, true)];
    orch.set_current_app(None);
    orch.rebuild();
    assert_eq!(published_back_binding(&orch), Some(Action::PreviousDesktop));
    assert_eq!(orch.shared.hook_maps.read().expect("maps").pointer, None);
}

#[test]
fn hook_maps_publish_selection_and_preserve_capture_observations() {
    let mut orch = orchestrator(Config::default());
    orch.devices = vec![dev("a", 1, true)];
    orch.rebuild();

    {
        let mut maps = orch.shared.hook_maps.write().expect("hook maps");
        assert_eq!(maps.selected_device.as_deref(), Some("a"));
        maps.shift_held.insert("a".to_owned());
    }

    // Config/app rebuilds replace binding maps but hardware observations must
    // remain in the same atomically published snapshot.
    orch.reload_config(Config::default());
    let maps = orch.shared.hook_maps.read().expect("hook maps");
    assert_eq!(maps.selected_device.as_deref(), Some("a"));
    assert!(maps.shift_held.contains("a"));
}

/// The hook tells another mouse's press from the selected device's by the
/// selected device's route, so the snapshot names it and keeps the diversions
/// sessions reported on it across a rebuild (#2381).
#[test]
fn hook_maps_name_the_selected_route_its_diversions_are_kept_under() {
    let mut orch = orchestrator(Config::default());
    orch.devices = vec![dev("a", 1, true), dev("b", 2, true)];
    orch.rebuild();
    let route = mouse_route("AA00", 1);
    {
        let mut maps = orch.shared.hook_maps.write().expect("hook maps");
        assert_eq!(maps.selected_device.as_deref(), Some("a"));
        assert_eq!(maps.selected_route.as_ref(), Some(&route));
        maps.diverted_buttons.record(
            &crate::runtime::HidppSessionId::with_epoch("a", 3),
            &route,
            ButtonId::MiddleClick,
        );
    }
    orch.reload_config(Config::default());
    let maps = orch.shared.hook_maps.read().expect("hook maps");
    assert_eq!(maps.selected_route.as_ref(), Some(&route));
    assert!(
        maps.diverted_buttons
            .diverted_on(&route, ButtonId::MiddleClick)
    );
}

/// A mouse seen on two links has an entry per link under one key. The hook
/// names the link of the entry selection picked, where its capture session
/// runs, not the first entry with that key.
#[test]
fn hook_maps_name_the_route_of_the_selected_entry_when_two_links_share_a_key() {
    let direct = DeviceRoute::Direct {
        vendor_id: 0x046d,
        product_id: 0xb034,
    };
    let mut orch = orchestrator(Config::default());
    orch.devices = vec![
        dev("mx", 1, false),
        AgentDevice {
            route: Some(direct.clone()),
            ..dev("mx", 0, true)
        },
    ];
    orch.reload_config(Config::default());
    assert_eq!(orch.current_key(), Some("mx"));
    let maps = orch.shared.hook_maps.read().expect("hook maps");
    assert_eq!(
        maps.selected_route.as_ref(),
        Some(&direct),
        "the offline Bolt entry runs no session"
    );
}

fn assert_side_gesture_capture_follows_platform_ownership_and_hook_availability(button: ButtonId) {
    let mut config = Config::default();
    config.set_gesture_mode("a", button, true);
    let mut orch = orchestrator(config);
    orch.devices = vec![dev("a", 1, true)];
    orch.rebuild();
    let mut capture_plans = orch.shared.capture_plans.clone();
    let _ = capture_plans.borrow_and_update();

    let side_gesture_is_requested = |orch: &Orchestrator| {
        orch.shared.capture_plans.borrow().plans()[0]
            .target
            .spec
            .divert_gesture_buttons
            .iter()
            .any(|&(_, b)| b == button)
    };
    assert!(
        !side_gesture_is_requested(&orch),
        "HID++ diversion must wait for the movement hook"
    );

    orch.set_os_mouse_hook_available(true);
    assert_eq!(
        capture_plans
            .has_changed()
            .expect("publication remains open"),
        cfg!(any(target_os = "macos", target_os = "windows")),
        "only a semantic capture-plan change should wake reconciliation"
    );
    let _ = capture_plans.borrow_and_update();
    let hook_maps = orch
        .shared
        .hook_maps
        .read()
        .expect("hook maps should not be poisoned");
    if cfg!(target_os = "macos") && button != ButtonId::MiddleClick {
        assert!(!hook_maps.bindings.contains_key(&button));
        assert!(!hook_maps.gestures.contains_key(&button));
        assert!(side_gesture_is_requested(&orch));
    } else if cfg!(any(target_os = "macos", target_os = "windows")) {
        assert!(hook_maps.gestures.contains_key(&button));
        assert!(
            side_gesture_is_requested(&orch),
            "{button} must request HID++ raw XY while retaining the passive hook fallback"
        );
    } else {
        assert!(hook_maps.gestures.contains_key(&button));
        assert!(!side_gesture_is_requested(&orch));
    }
    drop(hook_maps);

    orch.set_os_mouse_hook_available(false);
    assert_eq!(
        capture_plans
            .has_changed()
            .expect("publication remains open"),
        cfg!(any(target_os = "macos", target_os = "windows")),
        "only a semantic capture-plan change should wake reconciliation"
    );
    assert!(
        !side_gesture_is_requested(&orch),
        "revoking the movement hook must restore native HID++ controls"
    );
}

/// macOS hands Back/Forward gestures to HID++ raw XY, which a spy-only mouse
/// cannot report, so its gestures must stay in the hook's maps.
#[test]
fn a_spy_only_mouse_keeps_its_side_gestures_in_the_os_hook() {
    let mut config = Config::default();
    config.set_gesture_mode("0407f", ButtonId::Back, true);
    let mut orch = orchestrator(config);
    orch.devices = vec![dev("0407f", 1, true)];
    orch.rebuild();
    orch.set_os_mouse_hook_available(true);

    let hook_maps = orch
        .shared
        .hook_maps
        .read()
        .expect("hook maps should not be poisoned");
    assert!(hook_maps.gestures.contains_key(&ButtonId::Back));
}

#[test]
fn side_gesture_capture_follows_platform_ownership_and_hook_availability() {
    assert_side_gesture_capture_follows_platform_ownership_and_hook_availability(ButtonId::Forward);
}

#[test]
fn middle_click_gesture_capture_follows_platform_ownership_and_hook_availability() {
    assert_side_gesture_capture_follows_platform_ownership_and_hook_availability(
        ButtonId::MiddleClick,
    );
}

#[test]
fn keyboard_control_bindings_never_enter_the_mouse_capture_plan() {
    // The keyboard watcher owns `0x1b04` key diversion. The gesture watcher
    // also plans a session for every online device, so a keyboard key must
    // not appear in that plan's divert set or the two sessions would each
    // divert the same control on the same channel.
    let mut config = Config::default();
    config.set_binding(
        "keyboard",
        ButtonId::control(0x010a),
        Binding::Single(Action::Screenshot),
    );
    let mut orch = orchestrator(config);
    let mut keyboard = dev("keyboard", 2, true);
    keyboard.kind = DeviceKind::Keyboard;
    orch.devices = vec![keyboard];
    orch.rebuild();

    let published = orch.shared.capture_plans.borrow();
    let plan = published.plans().first().expect("keyboard plan");
    let spec = &plan.target.spec;
    let diverted_controls: Vec<u16> = spec
        .divert_buttons
        .iter()
        .chain(&spec.divert_gesture_buttons)
        .filter(|(_, button)| button.cid().is_some())
        .map(|(cid, _)| *cid)
        .collect();
    assert!(diverted_controls.is_empty(), "{diverted_controls:#06x?}");
    assert!(!spec.divert_gesture_sources.contains(&0x010a));
    assert_eq!(
        plan.dispatch.bindings[&ButtonId::control(0x010a)].click_action(),
        Action::Screenshot,
        "the key still resolves in the plan's binding map for dispatch"
    );
}

/// One `0x1b04` control, one owner. A K380's multiplatform Back key is both
/// a Back-family member the mouse plan diverts for a non-default `Back`
/// binding and, bound by number, a key of the keyboard session. The explicit
/// key binding wins: the keyboard's plan releases exactly that control and
/// keeps diverting the rest of the family.
#[test]
fn a_control_the_keyboard_session_owns_leaves_the_keyboard_capture_plan() {
    let [
        back,
        multiplatform_back,
        multiplatform_back_alt,
        back_generic,
    ] = BACK_CIDS;
    let mut config = Config::default();
    config.set_binding("kbd", ButtonId::Back, Binding::Single(Action::Copy));
    config.set_binding(
        "kbd",
        ButtonId::control(multiplatform_back),
        Binding::Single(Action::Paste),
    );
    let mut orch = orchestrator(config);
    let mut keyboard = dev("kbd", 2, true);
    keyboard.kind = DeviceKind::Keyboard;
    orch.devices = vec![keyboard];
    orch.rebuild();

    let spec = sole_keyboard_spec(&orch).expect("the bound key publishes a spec");
    assert_eq!(
        spec.wanted.keys().copied().collect::<Vec<_>>(),
        [multiplatform_back]
    );
    let published = orch.shared.capture_plans.borrow();
    let diverted: Vec<u16> = published.plans()[0]
        .target
        .spec
        .divert_buttons
        .iter()
        .map(|(cid, _)| *cid)
        .collect();
    assert!(
        !diverted.contains(&multiplatform_back),
        "{diverted:#06x?} must leave the keyboard session's control alone"
    );
    for cid in [back, multiplatform_back_alt, back_generic] {
        assert!(
            diverted.contains(&cid),
            "{cid:#06x} stays with the Back binding"
        );
    }
}

/// Without a competing key binding, a hand-edited `Back` on a keyboard keeps
/// its whole family in the mouse plan - the release is per owned control,
/// not a blanket ban on keyboards.
#[test]
fn a_back_binding_alone_keeps_its_whole_family_on_a_keyboard() {
    let mut config = Config::default();
    config.set_binding("kbd", ButtonId::Back, Binding::Single(Action::Copy));
    let mut orch = orchestrator(config);
    let mut keyboard = dev("kbd", 2, true);
    keyboard.kind = DeviceKind::Keyboard;
    orch.devices = vec![keyboard];
    orch.rebuild();

    assert!(sole_keyboard_spec(&orch).is_none());
    let published = orch.shared.capture_plans.borrow();
    let diverted: Vec<u16> = published.plans()[0]
        .target
        .spec
        .divert_buttons
        .iter()
        .map(|(cid, _)| *cid)
        .collect();
    for cid in BACK_CIDS {
        assert!(diverted.contains(&cid), "{cid:#06x}");
    }
}

/// A keyboard that binds a key only for one app keeps its capture session
/// while other apps are in front, with nothing diverted. A focus change then
/// changes the divert set of the same target in place, instead of arming the
/// keyboard from scratch (#2140).
#[test]
fn a_per_app_only_key_keeps_the_keyboard_session_with_nothing_diverted() {
    const KEY: u16 = 0x00e7;
    let mut config = Config::default();
    config.set_per_app_binding("kbd", "editor", ButtonId::control(KEY), Some(Action::Copy));
    let mut orch = orchestrator(config);
    let mut keyboard = dev("kbd", 2, true);
    keyboard.kind = DeviceKind::Keyboard;
    orch.devices = vec![keyboard];
    orch.rebuild();
    let elsewhere = sole_keyboard_spec(&orch).expect("a per-app key holds the session");
    assert!(elsewhere.wanted.is_empty(), "{:#06x?}", elsewhere.wanted);

    orch.set_current_app(Some(ForegroundApp::unnamed("editor".into())));
    let in_editor = sole_keyboard_spec(&orch).expect("spec");
    assert_eq!(in_editor.route, elsewhere.route);
    assert_eq!(
        in_editor.wanted.into_iter().collect::<Vec<_>>(),
        [(KEY, ButtonId::control(KEY))]
    );
}
/// On a route two inventory entries share, a keyboard that binds keys only
/// for another app never takes the session from a keyboard whose bindings
/// apply now, even when it comes first in inventory order. On routes of
/// their own, each holds a session.
#[test]
fn a_keyboard_with_current_bindings_wins_over_a_per_app_only_one() {
    let mut config = Config::default();
    config.set_per_app_binding(
        "editor-only",
        "editor",
        ButtonId::control(0x00e7),
        Some(Action::Copy),
    );
    config.set_binding(
        "everywhere",
        ButtonId::control(0x00e8),
        Binding::Single(Action::Paste),
    );
    let mut orch = orchestrator(config);
    let keyboards = || {
        [("editor-only", 2), ("everywhere", 3)].map(|(key, index)| {
            let mut keyboard = dev(key, index, true);
            keyboard.kind = DeviceKind::Keyboard;
            keyboard
        })
    };
    orch.devices = keyboards().into();
    orch.rebuild();
    assert_eq!(
        orch.keyboard_specs_for()
            .into_iter()
            .map(|spec| (spec.config_key, spec.wanted.is_empty()))
            .collect::<Vec<_>>(),
        [
            ("editor-only".to_owned(), true),
            ("everywhere".to_owned(), false)
        ]
    );

    let mut sharing = keyboards();
    sharing[1].route = sharing[0].route.clone();
    orch.devices = sharing.into();
    orch.rebuild();
    assert_eq!(
        sole_keyboard_spec(&orch).expect("spec").config_key,
        "everywhere"
    );
}
#[test]
fn a_disabled_mouse_keeps_its_latest_route_for_restore() {
    let mut config = Config::default();
    config.set_device_enabled("mouse", false);
    let mut orch = orchestrator(config);
    let mut mouse = dev("mouse", 2, true);
    mouse.unit_id = [0x01, 0x02, 0x03, 0x04];
    mouse.route = Some(DeviceRoute::Bolt {
        receiver_uid: "receiver-b".to_owned(),
        slot: 2,
    });
    orch.devices = vec![dev("other", 1, true), mouse];
    orch.rebuild();

    let key = PhysicalDeviceKey::parse("unit:01020304").expect("unit id should be a physical key");
    {
        let published = orch.shared.capture_plans.borrow();
        assert!(
            published
                .plans()
                .iter()
                .all(|plan| plan.dispatch.config_key != "mouse"),
            "disabling capture must not arm a session"
        );
        assert!(
            published
                .plans()
                .iter()
                .any(|plan| plan.dispatch.config_key == "other"),
            "an enabled device still publishes a capture plan"
        );
        assert_eq!(
            published.restore_route(&key).cloned(),
            Some(mouse_route("receiver-b", 2))
        );
    }

    let mut publication = orch.shared.capture_plans.clone();
    let _ = publication.borrow_and_update();
    orch.devices[1].route = Some(DeviceRoute::Bolt {
        receiver_uid: "receiver-c".to_owned(),
        slot: 1,
    });
    orch.devices[1].slot = 1;
    orch.rebuild();

    assert!(
        publication.has_changed().expect("publication remains open"),
        "a route change must wake restoration even when capture stays disabled"
    );
    let published = orch.shared.capture_plans.borrow();
    assert!(
        published
            .plans()
            .iter()
            .all(|plan| plan.dispatch.config_key != "mouse")
    );
    assert_eq!(
        published.restore_route(&key).cloned(),
        Some(mouse_route("receiver-c", 1))
    );
}

/// Bolt route named by the disabled-mouse restore test.
fn mouse_route(receiver_uid: &str, slot: u8) -> DeviceRoute {
    DeviceRoute::Bolt {
        receiver_uid: receiver_uid.to_owned(),
        slot,
    }
}

#[cfg(target_os = "windows")]
#[test]
fn two_mouse_hidpp_plans_are_device_scoped_while_hook_fallback_is_selected_device_global() {
    let mut config = Config::default();
    config.set_gesture_mode("selected", ButtonId::Forward, true);
    let mut orch = orchestrator(config);
    orch.devices = vec![dev("selected", 1, true), dev("other", 2, true)];
    orch.rebuild();
    orch.set_os_mouse_hook_available(true);

    let published = orch.shared.capture_plans.borrow();
    let selected = published
        .plans()
        .iter()
        .find(|plan| plan.dispatch.config_key == "selected")
        .expect("selected device plan");
    let other = published
        .plans()
        .iter()
        .find(|plan| plan.dispatch.config_key == "other")
        .expect("other device plan");
    assert!(
        selected
            .dispatch
            .side_gesture_bindings
            .contains_key(&ButtonId::Forward),
        "HID++ input keeps the selected device's dispatch plan"
    );
    assert!(other.dispatch.side_gesture_bindings.is_empty());
    drop(published);

    let hook_maps = orch
        .shared
        .hook_maps
        .read()
        .expect("hook maps should not be poisoned");
    assert_eq!(hook_maps.selected_device.as_deref(), Some("selected"));
    assert!(
        hook_maps.gestures.contains_key(&ButtonId::Forward),
        "the passive Windows fallback is one selected-device map, not a per-source map"
    );
}

#[test]
fn pointer_context_evaluates_selective_smooth_scrolling_without_rearming_capture() {
    use std::sync::atomic::Ordering;

    use openlogi_core::app::SmoothVerdict;
    use openlogi_core::config::SmoothWheelPolicy;
    use openlogi_hook::{PointerContext, PointerTarget};

    let mut global_policy = SmoothWheelPolicy::selective_with_defaults();
    global_policy.disabled_apps.push("vivaldi.exe".to_owned());

    let mut config = Config::default();
    config.app_settings.smooth_scroll = true;
    config.app_settings.smooth_scroll_policy = Some(global_policy);
    config.set_smooth_wheel("a", true);

    let mut mouse = dev("a", 1, true);
    mouse.capabilities = Some(Capabilities {
        hires_wheel: true,
        ..Capabilities::default()
    });
    let mut orch = orchestrator(config);
    orch.devices = vec![mouse];
    orch.set_os_mouse_hook_available(true);
    orch.rebuild();

    let window = |id: u64, app: &str| PointerContext {
        app: Some(ForegroundApp::unnamed(app.to_owned())),
        target: PointerTarget::Window {
            process_id: 100,
            window_id: id,
        },
        elevated_above_self: false,
    };
    let current_verdict_and_target = |orch: &Orchestrator| {
        let published = orch.shared.capture_plans.borrow();
        let plan = published.plans().first().expect("mouse plan");
        (plan.dispatch.smooth_wheel_verdict, plan.target.clone())
    };

    orch.set_current_app(Some(ForegroundApp::unnamed(
        r"C:\Games\Quake\quake.exe".into(),
    )));
    orch.set_pointer_context(window(
        1,
        r"C:\Program Files\Google\Chrome\Application\chrome.exe",
    ));
    let (verdict_chrome, target_chrome) = current_verdict_and_target(&orch);
    assert_eq!(verdict_chrome, SmoothVerdict::SmoothHiDpi);
    assert!(target_chrome.spec.divert_main_wheel.is_some());
    assert!(orch.shared.scroll_preferences.smooth_scroll_enabled());
    assert!(
        !orch
            .published_scroll_hook_passthrough
            .load(Ordering::Relaxed)
    );

    orch.set_pointer_context(window(2, r"C:\Games\Quake\quake.exe"));
    let (verdict_game, target_game) = current_verdict_and_target(&orch);
    assert_eq!(verdict_game, SmoothVerdict::Standard120);
    assert_eq!(
        target_game, target_chrome,
        "crossing windows must never cycle 0x2121 firmware diversion"
    );
    assert!(!orch.shared.scroll_preferences.smooth_scroll_enabled());
    assert!(
        orch.published_scroll_hook_passthrough
            .load(Ordering::Relaxed)
    );

    // Excluding an app in the single global whitelist applies equally to the
    // diverted HID++ mouse and the OS scroll hook.
    orch.set_pointer_context(window(3, r"C:\Apps\Vivaldi\Application\vivaldi.exe"));
    assert_eq!(
        current_verdict_and_target(&orch).0,
        SmoothVerdict::Standard120
    );
    assert!(!orch.shared.scroll_preferences.smooth_scroll_enabled());
    assert!(
        orch.published_scroll_hook_passthrough
            .load(Ordering::Relaxed)
    );
}

#[test]
fn focused_profile_target_and_sensitivity_govern_smooth_scroll_publication() {
    use std::sync::atomic::Ordering;

    use openlogi_core::app::SmoothVerdict;
    use openlogi_core::config::{MouseProfileTarget, SmoothWheelMode, SmoothWheelPolicy};
    use openlogi_hook::{PointerContext, PointerTarget};

    let mut config = Config::default();
    config.app_settings.smooth_scroll_policy = Some(SmoothWheelPolicy::selective_with_defaults());
    config.set_smooth_wheel_policy("a", Some(SmoothWheelPolicy::selective_with_defaults()));

    let mut mouse = dev("a", 1, true);
    mouse.capabilities = Some(Capabilities {
        hires_wheel: true,
        ..Capabilities::default()
    });
    let mut orch = orchestrator(config.clone());
    orch.devices = vec![mouse];
    orch.set_os_mouse_hook_available(true);
    orch.rebuild();

    orch.set_current_app(Some(ForegroundApp::unnamed("chrome.exe".into())));
    orch.set_pointer_context(PointerContext {
        app: None,
        target: PointerTarget::Desktop,
        elevated_above_self: false,
    });
    assert_eq!(
        orch.shared.capture_plans.borrow().plans()[0]
            .dispatch
            .smooth_wheel_verdict,
        SmoothVerdict::Standard120
    );

    config.app_settings.mouse_profile_target = MouseProfileTarget::Focused;
    orch.reload_config(config.clone());
    assert_eq!(
        orch.shared.capture_plans.borrow().plans()[0]
            .dispatch
            .smooth_wheel_verdict,
        SmoothVerdict::SmoothHiDpi
    );
    assert!(orch.shared.scroll_preferences.smooth_scroll_enabled());

    config.app_settings.smooth_scroll_policy = Some(SmoothWheelPolicy {
        mode: SmoothWheelMode::Off,
        ..SmoothWheelPolicy::default()
    });
    config.app_settings.vertical_scroll_sensitivity =
        VerticalScrollSensitivity::try_new(7).expect("valid sensitivity");
    orch.reload_config(config);
    assert!(!orch.shared.scroll_preferences.smooth_scroll_enabled());
    assert!(
        !orch
            .published_scroll_hook_passthrough
            .load(Ordering::Relaxed),
        "non-default vertical scroll sensitivity requires hook interception"
    );
}

#[test]
fn elevated_pointer_target_releases_wheel_diversion_and_hook_interception() {
    use std::sync::atomic::Ordering;

    use openlogi_core::config::SmoothWheelPolicy;
    use openlogi_hook::{PointerContext, PointerTarget};

    let mut policy = SmoothWheelPolicy::selective_with_defaults();
    policy.enabled_apps.push("antigravity.exe".to_owned());

    let mut config = Config::default();
    config.app_settings.smooth_scroll_policy = Some(policy.clone());
    config.set_smooth_wheel_policy("a", Some(policy));

    let mut mouse = dev("a", 1, true);
    mouse.capabilities = Some(Capabilities {
        hires_wheel: true,
        ..Capabilities::default()
    });
    let mut orch = orchestrator(config);
    orch.devices = vec![mouse];
    orch.set_os_mouse_hook_available(true);
    orch.rebuild();

    // Standard-integrity whitelisted window: 0x2121 wheel stays diverted.
    orch.set_pointer_context(PointerContext {
        app: Some(ForegroundApp::unnamed("chrome.exe".into())),
        target: PointerTarget::Window {
            process_id: 100,
            window_id: 1,
        },
        elevated_above_self: false,
    });
    assert!(
        orch.shared.capture_plans.borrow().plans()[0]
            .target
            .spec
            .divert_main_wheel
            .is_some()
    );
    assert!(orch.shared.scroll_preferences.smooth_scroll_enabled());
    assert!(
        !orch
            .published_scroll_hook_passthrough
            .load(Ordering::Relaxed)
    );

    // Hovering an elevated window (even when whitelisted) must release 0x2121
    // diversion and force OS-hook passthrough so Windows UIPI cannot swallow
    // scrolling.
    orch.set_pointer_context(PointerContext {
        app: Some(ForegroundApp::unnamed("antigravity.exe".into())),
        target: PointerTarget::Window {
            process_id: 200,
            window_id: 2,
        },
        elevated_above_self: true,
    });
    assert!(
        orch.shared.capture_plans.borrow().plans()[0]
            .target
            .spec
            .divert_main_wheel
            .is_none(),
        "elevated target must release 0x2121 wheel diversion for native kernel scrolling"
    );
    assert!(!orch.shared.scroll_preferences.smooth_scroll_enabled());
    assert!(
        orch.published_scroll_hook_passthrough
            .load(Ordering::Relaxed),
        "elevated target must force OS-hook passthrough"
    );

    // Returning to a standard-integrity window re-arms 0x2121 wheel diversion.
    orch.set_pointer_context(PointerContext {
        app: Some(ForegroundApp::unnamed("chrome.exe".into())),
        target: PointerTarget::Window {
            process_id: 100,
            window_id: 1,
        },
        elevated_above_self: false,
    });
    assert!(
        orch.shared.capture_plans.borrow().plans()[0]
            .target
            .spec
            .divert_main_wheel
            .is_some()
    );
    assert!(orch.shared.scroll_preferences.smooth_scroll_enabled());
}

fn cold_start_bolt_inventory() -> DeviceInventory {
    DeviceInventory {
        receiver: ReceiverInfo {
            name: "Bolt Receiver".to_string(),
            vendor_id: 0x046d,
            product_id: 0xc548,
            unique_id: Some("acda46f1".to_string()),
        },
        paired: vec![
            PairedDevice {
                slot: 1,
                codename: Some("MX Mechanical".to_string()),
                wpid: Some(0xb366),
                kind: DeviceKind::Keyboard,
                online: true,
                battery: None,
                model_info: Some(DeviceModelInfo {
                    entity_count: 1,
                    serial_number: Some("kbd1".to_string()),
                    unit_id: [1, 2, 3, 4],
                    transports: DeviceTransports::default(),
                    model_ids: [0xb366, 0, 0],
                    extended_model_id: 0,
                }),
                capabilities: Some(Capabilities {
                    buttons: true,
                    fn_lock: true,
                    backlight: true,
                    ..Capabilities::default()
                }),
                divertable_cids: vec![0x00c7],
                settings_revision: 0,
                hidpp10: false,
                physical_layout: None,
            },
            PairedDevice {
                slot: 3,
                codename: Some("MX Master 3S".to_string()),
                wpid: Some(0xb034),
                kind: DeviceKind::Mouse,
                online: true,
                battery: None,
                model_info: Some(DeviceModelInfo {
                    entity_count: 1,
                    serial_number: Some("mouse1".to_string()),
                    unit_id: [5, 6, 7, 8],
                    transports: DeviceTransports::default(),
                    model_ids: [0xb034, 0, 0],
                    extended_model_id: 0,
                }),
                capabilities: Some(Capabilities {
                    buttons: true,
                    pointer: true,
                    hires_wheel: true,
                    thumbwheel: true,
                    ..Capabilities::default()
                }),
                divertable_cids: vec![0x0053, 0x0056, 0x00c3, 0x00c4],
                settings_revision: 0,
                hidpp10: false,
                physical_layout: None,
            },
        ],
    }
}

#[test]
fn cold_start_sanitizer_holds_back_mouse_and_keyboard_captures_until_complete() {
    let mut config = Config::default();
    config.set_smooth_wheel("serial:mouse1", true);
    config.set_binding(
        "serial:mouse1",
        ButtonId::Forward,
        Binding::Single(Action::ToggleSmoothScroll),
    );
    config.set_binding(
        "serial:kbd1",
        ButtonId::Control(openlogi_core::binding::Cid::new(0x00c7)),
        Binding::Single(Action::BrightnessDown),
    );

    let inventory = cold_start_bolt_inventory();

    let kbd_route = DeviceRoute::Bolt {
        receiver_uid: "acda46f1".to_string(),
        slot: 1,
    };
    let mouse_route = DeviceRoute::Bolt {
        receiver_uid: "acda46f1".to_string(),
        slot: 3,
    };

    let mut orch = orchestrator(config);
    orch.enable_cold_start_sanitizer();
    orch.set_os_mouse_hook_available(true);
    orch.refresh_inventory(std::slice::from_ref(&inventory), &[], false);

    // 1. Both routes are queued for sanitization, and NO capture session is
    // allowed to arm concurrently while sanitization is in flight.
    let pending = orch.take_pending_cold_start_sanitizes();
    assert_eq!(pending, vec![kbd_route.clone(), mouse_route.clone()]);
    assert!(
        orch.shared.capture_plans.borrow().plans().is_empty(),
        "mouse/keyboard capture plans must stay empty while cold-start sanitization runs"
    );
    assert!(
        orch.shared.keyboard_specs.borrow().is_empty(),
        "keyboard specs must stay empty while cold-start sanitization runs"
    );

    // 2. Completing keyboard sanitization publishes only the keyboard session;
    // mouse capture stays gated until its own sanitizer finishes.
    orch.complete_cold_start_sanitize(&kbd_route);
    assert_eq!(orch.shared.keyboard_specs.borrow().len(), 1);
    assert!(
        orch.shared
            .capture_plans
            .borrow()
            .plans()
            .iter()
            .all(|p| p.target.route != mouse_route),
        "mouse capture must remain gated until mouse route sanitization finishes"
    );

    // 3. Completing mouse sanitization immediately publishes mouse capture
    // (including 0x2121 divert_main_wheel) with zero follow-up sanitizer queued.
    orch.complete_cold_start_sanitize(&mouse_route);
    let mouse_plan = orch
        .shared
        .capture_plans
        .borrow()
        .plans()
        .iter()
        .find(|p| p.target.route == mouse_route)
        .cloned()
        .expect("mouse capture plan published after sanitization completes");
    assert!(mouse_plan.target.spec.divert_main_wheel.is_some());
    assert!(orch.take_pending_cold_start_sanitizes().is_empty());

    // 4. Subsequent inventory refreshes do not re-queue already-sanitized routes.
    orch.refresh_inventory(std::slice::from_ref(&inventory), &[], false);
    assert!(orch.take_pending_cold_start_sanitizes().is_empty());
}

#[test]
fn fn_triggers_mx_shift_seeds_duolink_fn_cids_without_overwriting_user_or_0x00d1() {
    use openlogi_core::binding::Cid;

    let fn_primary = Cid::new(0x0154);
    let fn_alt = Cid::new(0x00c1);
    let easy_switch_host1 = Cid::new(0x00d1);

    let mut config = Config::default();
    config.set_fn_triggers_mx_shift("serial:craft", true);

    let mut kbd = dev("serial:craft", 1, true);
    kbd.kind = DeviceKind::Keyboard;
    kbd.capabilities = Some(Capabilities {
        buttons: true,
        ..Capabilities::default()
    });
    kbd.divertable_cids = vec![0x00c1, 0x0154];

    let mut orch = orchestrator(config.clone());
    orch.devices = vec![kbd];
    orch.rebuild();

    let spec = sole_keyboard_spec(&orch).expect("fn_triggers_mx_shift publishes keyboard spec");
    assert_eq!(
        spec.bindings.get(&ButtonId::Control(fn_primary)),
        Some(&Binding::Single(Action::GShift))
    );
    assert_eq!(
        spec.bindings.get(&ButtonId::Control(fn_alt)),
        Some(&Binding::Single(Action::GShift)),
        "DuoLink Fn on 0x00c1 must win over host-default BrightnessUp"
    );
    assert!(!spec.wanted.contains_key(&easy_switch_host1.raw()));
    assert!(!spec.bindings.contains_key(&ButtonId::Control(easy_switch_host1)));

    // Explicit user binding on 0x0154 is preserved over synthesized GShift.
    config.set_binding(
        "serial:craft",
        ButtonId::Control(fn_primary),
        Binding::Single(Action::PlayPause),
    );
    orch.reload_config(config);
    let updated = sole_keyboard_spec(&orch).expect("keyboard spec");
    assert_eq!(
        updated.bindings.get(&ButtonId::Control(fn_primary)),
        Some(&Binding::Single(Action::PlayPause))
    );
    assert_eq!(
        updated.bindings.get(&ButtonId::Control(fn_alt)),
        Some(&Binding::Single(Action::GShift))
    );
}

#[test]
fn rom_mice_and_hidpp10_enroll_cleanly_and_route_swap_left_right_and_panic_mode() {
    use openlogi_core::binding::GestureDirection;
    use std::collections::BTreeMap;

    let m500_key = "raw:046d:c069:0001:0002:stable:c069";
    let mut config = Config::default();
    config.set_swap_left_right(m500_key, true);
    config.set_binding(m500_key, ButtonId::Back, Binding::Single(Action::Copy));
    config.set_gshift_gesture_binding(
        m500_key,
        ButtonId::MiddleClick,
        BTreeMap::from([(
            GestureDirection::Up,
            Action::MissionControl,
        )]),
    );

    let m500 = StandaloneDevice {
        address: RawDeviceAddress {
            vendor_id: 0x046d,
            product_id: 0xc069,
            usage_page: 0x0001,
            usage_id: 0x0002,
            identity: "stable:c069".to_string(),
        },
        display_name: "Corded Mouse M500".to_string(),
        manufacturer: Some("Logitech".to_string()),
        serial_number: None,
        unit_id: [0; 4],
        kind: DeviceKind::Mouse,
        online: true,
        capabilities: Some(Capabilities::for_legacy_usb_hid(DeviceKind::Mouse)),
        light_capabilities: None,
        driver_id: openlogi_hid::LEGACY_USB_HID_DRIVER_ID.to_string(),
        registry_model_id: Some("8c069".to_string()),
    };

    let mut orch = orchestrator(config.clone());
    orch.refresh_inventory(&[], &[m500], false);

    // Pure USB-HID RomMice becomes selected input target for HookMaps (with host swap_left_right),
    // while publishing zero HID++ 2.0 capture sessions.
    assert_eq!(orch.current_key(), Some(m500_key));
    assert!(orch.shared.capture_plans.borrow().plans().is_empty());
    {
        let maps = orch.shared.hook_maps.read().expect("hook maps");
        assert!(
            maps.swap_left_right,
            "legacy-usb-hid mouse has no hardware swap register so HookMaps must swap L/R"
        );
        assert_eq!(
            maps.bindings.get(&ButtonId::Back),
            Some(&Binding::Single(Action::Copy))
        );
        assert_eq!(
            maps.shift_gestures
                .get(&ButtonId::MiddleClick)
                .and_then(|g| g.get(&GestureDirection::Up)),
            Some(&Action::MissionControl)
        );
    }

    // Panic safe mode immediately clears swap_left_right and shift_gestures.
    orch.set_panic_safe_mode(true);
    {
        let maps = orch.shared.hook_maps.read().expect("hook maps");
        assert!(!maps.swap_left_right);
        assert!(maps.shift_gestures.is_empty());
    }
    orch.set_panic_safe_mode(false);

    // A HID++ 1.0 Performance MX (hidpp10: true, model_info: None, capabilities.button_swap: true)
    // enrolls without model_info, records its WPID, publishes Hidpp10Spec when extra buttons are
    // rebound, and leaves HookMaps.swap_left_right false because swap runs in hardware register 0x01.
    let unifying_key = "receiver:da2699e1:slot:1";
    config.set_swap_left_right(unifying_key, true);
    config.set_binding(unifying_key, ButtonId::Back, Binding::Single(Action::Paste));
    config.set_selected_device(Some(unifying_key.to_string()));
    orch.reload_config(config);

    let perf_mx_inv = DeviceInventory {
        receiver: ReceiverInfo {
            name: "Unifying Receiver".to_string(),
            vendor_id: 0x046d,
            product_id: 0xc52b,
            unique_id: Some("da2699e1".to_string()),
        },
        paired: vec![PairedDevice {
            slot: 1,
            codename: Some("Performance MX".to_string()),
            wpid: Some(0x101a),
            kind: DeviceKind::Mouse,
            online: true,
            battery: None,
            model_info: None,
            capabilities: Some(Capabilities {
                buttons: true,
                pointer: true,
                hires_wheel: true,
                button_swap: true,
                ..Capabilities::default()
            }),
            divertable_cids: Vec::new(),
            settings_revision: 0,
            hidpp10: true,
            physical_layout: None,
        }],
    };
    orch.refresh_inventory(&[perf_mx_inv], &[], false);

    assert_eq!(orch.current_key(), Some(unifying_key));
    {
        let maps = orch.shared.hook_maps.read().expect("hook maps");
        assert!(
            !maps.swap_left_right,
            "hardware button_swap mouse must not double-swap in HookMaps"
        );
    }
    let hidpp10_specs = orch.shared.hidpp10_specs.borrow();
    assert_eq!(hidpp10_specs.len(), 1);
    assert_eq!(hidpp10_specs[0].config_key, unifying_key);
    assert!(hidpp10_specs[0].wanted.extra_mouse_buttons);
    assert!(!hidpp10_specs[0].wanted.f_keys);
}

#[test]
fn per_app_full_bindings_and_point_and_scroll_overrides_republish_on_app_switch() {
    use std::collections::BTreeMap;

    use openlogi_core::binding::{GestureDirection, LongPressBinding, WheelHoldBinding};
    use openlogi_core::config::ThumbwheelSensitivity;

    let mut config = Config::default();
    config.app_settings.mouse_profile_target = openlogi_core::config::MouseProfileTarget::Focused;
    config.set_gesture_mode("mx", ButtonId::GestureButton, false);
    config.set_binding(
        "mx",
        ButtonId::GestureButton,
        Binding::Single(Action::MissionControl),
    );

    let dev_cfg = config.devices.entry("mx".into()).or_default();
    dev_cfg.per_app_bindings.insert(
        "figma".into(),
        BTreeMap::from([
            (
                ButtonId::GestureButton,
                Binding::Gesture(BTreeMap::from([
                    (GestureDirection::Click, Action::Copy),
                    (GestureDirection::Left, Action::Undo),
                    (GestureDirection::Right, Action::Redo),
                ])),
            ),
            (
                ButtonId::Forward,
                Binding::LongPress(LongPressBinding::new(
                    Action::BrowserForward,
                    Action::ShowActionsRing,
                )),
            ),
            (
                ButtonId::Back,
                Binding::WheelHold(WheelHoldBinding::horizontal_scroll(Action::BrowserBack)),
            ),
        ]),
    );
    dev_cfg.per_app_invert_scroll.insert("figma".into(), true);
    dev_cfg.per_app_thumbwheel_sensitivity.insert(
        "figma".into(),
        ThumbwheelSensitivity::try_new(9).expect("valid sensitivity"),
    );
    dev_cfg
        .per_app_invert_thumbwheel
        .insert("figma".into(), true);
    dev_cfg.per_app_fn_freehand_gestures.insert(
        "figma".into(),
        BTreeMap::from([(GestureDirection::Left, Action::PreviousDesktop)]),
    );

    let mut mouse = dev("mx", 1, true);
    mouse.capabilities = Some(Capabilities {
        hires_wheel: true,
        scroll_inversion: true,
        thumbwheel: true,
        ..Capabilities::default()
    });
    let mut orch = orchestrator(config);
    orch.devices = vec![mouse];
    orch.set_os_mouse_hook_available(true);
    orch.rebuild();

    // Global scope: GestureButton is Single(MissionControl), wheel/thumbwheel not inverted.
    {
        let plans = orch.shared.capture_plans.borrow();
        let plan = &plans.plans()[0];
        assert!(plan.target.spec.divert_gesture_sources.is_empty());
        assert!(!plan.dispatch.invert_wheel);
        assert!(!plan.dispatch.invert_thumbwheel);
        assert_eq!(
            plan.dispatch.thumbwheel_sensitivity,
            ThumbwheelSensitivity::DEFAULT
        );
        let maps = orch.shared.hook_maps.read().expect("hook maps");
        assert!(maps.fn_freehand_gestures.is_empty());
    }

    // Focus Figma: GestureButton promotes to raw-XY 4-way gesture diversion, Forward/Back
    // carry LongPress/WheelHold, and per-app Point & Scroll + Fn freehand gestures activate!
    orch.set_current_app(Some(ForegroundApp::unnamed("figma".into())));
    {
        let plans = orch.shared.capture_plans.borrow();
        let plan = &plans.plans()[0];
        assert!(
            !plan.target.spec.divert_gesture_sources.is_empty(),
            "per-app Binding::Gesture on GestureButton must arm raw-XY diversion"
        );
        assert!(
            plan.target
                .spec
                .divert_wheel_buttons
                .iter()
                .any(|&(_, b)| b == ButtonId::Back),
            "per-app Binding::WheelHold on Back must arm wheel-hold diversion"
        );
        assert_eq!(
            plan.dispatch
                .gesture_bindings
                .get(&ButtonId::GestureButton)
                .and_then(|g| g.get(&GestureDirection::Left)),
            Some(&Action::Undo)
        );
        assert!(matches!(
            plan.dispatch.bindings.get(&ButtonId::Forward),
            Some(Binding::LongPress(_))
        ));
        assert!(matches!(
            plan.dispatch.bindings.get(&ButtonId::Back),
            Some(Binding::WheelHold(_))
        ));
        assert!(plan.dispatch.invert_wheel);
        assert!(plan.dispatch.invert_thumbwheel);
        assert_eq!(
            plan.dispatch.thumbwheel_sensitivity,
            ThumbwheelSensitivity::try_new(9).expect("valid")
        );
        let maps = orch.shared.hook_maps.read().expect("hook maps");
        assert_eq!(
            maps.fn_freehand_gestures.get(&GestureDirection::Left),
            Some(&Action::PreviousDesktop)
        );
    }
}

#[tokio::test(start_paused = true)]
async fn crown_touch_hud_and_tool_cycle_advance_tools_and_hide_after_release() {
    use openlogi_core::binding::RingAdjustSpec;

    let mut config = Config::default();
    {
        let crown = config
            .devices
            .entry("craft".into())
            .or_default()
            .crown
            .get_or_insert_with(Default::default);
        crown.show_touch_hud = true;
        crown.tap = Action::None;
        crown.tool_cycle = vec![RingAdjustSpec::SystemVolume, RingAdjustSpec::Zoom];
    }
    let observable = Arc::new(ObservableState::new("test".into()));
    let mut orch = Orchestrator::new(config, Arc::clone(&observable));
    let mut craft = dev("craft", 1, true);
    craft.kind = DeviceKind::Keyboard;
    craft.codename = Some("Craft".into());
    orch.devices = vec![craft];

    // Touch start publishes tool 0 (Volume) immediately.
    orch.handle_crown_touch("craft", true);
    let shown = observable.crown_hud().observe(0).await;
    let payload = shown.shown.expect("Crown HUD visible on touch");
    assert_eq!(payload.tool_index, 0);
    assert_eq!(payload.tool_count, 2);
    assert_eq!(
        orch.active_crown_tool_for("craft", false),
        Some(RingAdjustSpec::SystemVolume)
    );

    // Tap with `tap == Action::None` and `tools.len() >= 2` cycles to tool 1 (Zoom).
    assert!(orch.try_cycle_crown_tool_on_tap("craft"));
    assert_eq!(
        orch.active_crown_tool_for("craft", false),
        Some(RingAdjustSpec::Zoom)
    );
    let cycled = observable.crown_hud().observe(shown.generation).await;
    assert_eq!(cycled.shown.expect("refreshed HUD").tool_index, 1);

    // Explicit `cycle_crown_tool` wraps back to tool 0.
    orch.cycle_crown_tool(Some("craft"));
    assert_eq!(
        orch.active_crown_tool_for("craft", false),
        Some(RingAdjustSpec::SystemVolume)
    );

    // Touch release schedules hide after 900 ms.
    let before_release = observable.crown_hud().observe(0).await.generation;
    orch.handle_crown_touch("craft", false);
    tokio::task::yield_now().await;
    tokio::time::advance(crate::crown_hud_overlay::CROWN_TOUCH_RELEASE_HIDE_DELAY).await;
    let hidden = observable.crown_hud().observe(before_release).await;
    assert!(hidden.shown.is_none());
}

#[tokio::test]
async fn power_confirmation_requires_second_press_within_2500ms_and_backlight_inhibit_maps_status()
{
    use std::time::{Duration, Instant};

    use openlogi_core::device::{BatteryInfo, BatteryLevel, BatteryStatus};
    use openlogi_core::hid::BacklightStatus;
    use openlogi_ipc::{BacklightInhibitReason, StatusToastAccent};

    let observable = Arc::new(ObservableState::new("test".into()));
    let mut orch = Orchestrator::new(Config::default(), Arc::clone(&observable));
    let t0 = Instant::now();

    // First press of ShutDown arms the guard and flashes a Caution toast instead of executing.
    assert!(!orch.check_power_confirmation(&Action::ShutDown, t0, None));
    let toast = observable.status_toast().observe(0).await;
    let toast_payload = toast.shown.expect("Caution toast published");
    assert_eq!(toast_payload.accent, StatusToastAccent::Caution);
    assert!(toast_payload.title.contains("shut down"));

    // Different power action (SignOut) does NOT confirm ShutDown; it re-arms SignOut.
    assert!(!orch.check_power_confirmation(&Action::SignOut, t0 + Duration::from_millis(800), None));

    // Pressing SignOut after > 2.5 s expires and re-arms instead of executing.
    let t_late = t0 + Duration::from_millis(3500);
    assert!(!orch.check_power_confirmation(&Action::SignOut, t_late, None));

    // Bug 10A: sub-180 ms repeat (key bounce / macro burst) is ignored without confirming!
    assert!(!orch.check_power_confirmation(
        &Action::SignOut,
        t_late + Duration::from_millis(50),
        None,
    ));

    // Second human press of SignOut within 180 ms..=2500 ms confirms and clears the guard!
    assert!(orch.check_power_confirmation(
        &Action::SignOut,
        t_late + Duration::from_millis(900),
        None,
    ));
    assert!(!orch.check_power_confirmation(
        &Action::SignOut,
        t_late + Duration::from_millis(1200),
        None,
    ));

    // Backlight inhibit reason mapping + Bug 7A proximity-wake deduplication:
    let mut cfg_de = Config::default();
    cfg_de.app_settings.language = Some("de".into());
    orch.reload_config(cfg_de);
    let mut kbd = dev("mx-keys", 2, true);
    kbd.kind = DeviceKind::Keyboard;
    kbd.battery = Some(BatteryInfo {
        percentage: Some(5),
        level: BatteryLevel::Critical,
        status: BatteryStatus::Discharging,
    });
    orch.devices = vec![kbd];

    assert_eq!(
        orch.backlight_broadcast_inhibit_reason(2, 0, BacklightStatus::AlsSaturated),
        Some(BacklightInhibitReason::AmbientLightSaturated)
    );
    assert_eq!(
        orch.backlight_broadcast_inhibit_reason(2, 0, BacklightStatus::DisabledByCriticalBattery),
        Some(BacklightInhibitReason::LowBatteryPowerSave)
    );
    assert_eq!(
        orch.backlight_broadcast_inhibit_reason(2, 0, BacklightStatus::TemporaryManual),
        Some(BacklightInhibitReason::LowBatteryPowerSave)
    );
    assert_eq!(
        orch.backlight_broadcast_inhibit_reason(2, 3, BacklightStatus::TemporaryManual),
        None
    );

    // First transition into AlsSaturated announces once with configured language ("de");
    // repeated Hands-In proximity-wake broadcasts with identical (AlsSaturated, 0) are suppressed!
    let first_eval =
        orch.evaluate_backlight_broadcast(2, 0, 8, false, BacklightStatus::AlsSaturated);
    assert_eq!(
        first_eval.as_ref().map(|(r, _, lang)| (*r, lang.as_deref())),
        Some((
            Some(BacklightInhibitReason::AmbientLightSaturated),
            Some("de")
        ))
    );
    assert!(
        orch.evaluate_backlight_broadcast(2, 0, 8, false, BacklightStatus::AlsSaturated)
            .is_none(),
        "repeated proximity-wake AlsSaturated broadcast must not re-flash OSD"
    );
    // Transitioning to manual level 3 and then back to AlsSaturated announces again.
    assert!(
        orch.evaluate_backlight_broadcast(2, 3, 8, true, BacklightStatus::TemporaryManual)
            .is_some()
    );
    assert!(
        orch.evaluate_backlight_broadcast(2, 0, 8, false, BacklightStatus::AlsSaturated)
            .is_some()
    );
}

#[test]
fn regression_1e_duolink_fn_seeds_both_0154_and_00c1_when_divertable_cids_empty() {
    let mut config = Config::default();
    config
        .devices
        .entry("kbd".into())
        .or_default()
        .fn_triggers_mx_shift = true;
    let mut orch = orchestrator(config);
    let mut keyboard = dev("kbd", 2, true);
    keyboard.kind = DeviceKind::Keyboard;
    keyboard.divertable_cids = Vec::new();
    orch.devices = vec![keyboard];
    orch.rebuild();

    let spec = sole_keyboard_spec(&orch).expect("keyboard spec published");
    assert!(spec.wanted.contains_key(&0x0154));
    assert!(spec.wanted.contains_key(&0x00c1));
}

#[test]
fn regression_2a_4a_pointer_hover_updates_mouse_dpi_scope_and_interactive_dpi_context() {
    use openlogi_hook::{PointerContext, PointerTarget};

    let mut config = Config::default();
    // Default MouseProfileTarget::Pointer!
    config.set_dpi("mx", Dpi::new(1000));
    config.set_per_app_dpi("mx", "photoshop", Some(Dpi::new(2400)));

    let mut mouse = dev("mx", 1, true);
    mouse.capabilities = Some(Capabilities {
        pointer: true,
        ..Capabilities::default()
    });
    let mut orch = orchestrator(config);
    orch.devices = vec![mouse];
    orch.rebuild();

    // Keyboard focus stays in "terminal" (no DPI override), while pointer hovers "photoshop".
    orch.set_current_app(Some(ForegroundApp::unnamed("terminal".into())));
    orch.set_pointer_context(PointerContext {
        app: Some(ForegroundApp::unnamed("photoshop".into())),
        target: PointerTarget::Window {
            process_id: 77,
            window_id: 88,
        },
        elevated_above_self: false,
    });

    // Bug 4A: dpi_cycle reflects hovered app ("photoshop" -> 2400), NOT keyboard focus ("terminal" -> 1000)!
    {
        let cycles = orch.shared.dpi_cycle.read().expect("dpi_cycle");
        assert_eq!(cycles.by_key["mx"].committed, Some(Dpi::new(2400)));
    }

    // Bug 2A: InteractiveDpiContext carries hovered app ("photoshop") and Bolt route_key
    // so Config::persist_interactive_dpi updates per_app_dpi["photoshop"] without clobbering global 1000 DPI!
    let ctx = orch
        .resolve_interactive_dpi_context(Some("mx"))
        .expect("interactive DPI context");
    assert_eq!(ctx.active_app.as_deref(), Some("photoshop"));
    assert!(!ctx.route_key.is_empty());

    let mut persisted = orch.config.clone();
    persisted.persist_interactive_dpi(
        &ctx.device_key,
        &ctx.route_key,
        ctx.active_app.as_deref(),
        Dpi::new(2800),
        None,
    );
    assert_eq!(
        persisted.devices["mx"].dpi,
        Some(Dpi::new(1000)),
        "global DPI must remain untouched when per_app_dpi is active"
    );
    assert_eq!(
        persisted.devices["mx"].per_app_dpi.get("photoshop"),
        Some(&Dpi::new(2800))
    );
}
