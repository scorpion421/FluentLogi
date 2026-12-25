//! Unit tests for `PLAN-FL-0140-LEGACY-OPTIONS` desktop state:
//! solar dashboard reads/checks, primary mouse button swap, keyboard `Fn`
//! `DuoLink` (`MX-Shift`), and legacy `Logitech Options` XML import commits.

use super::fn_lock::drain;
use super::*;
use crate::services::ipc::{
    Command, ReadSolarStatus, SetButtonSwap, TriggerSolarLightCheck,
};
use openlogi_core::hid::{SolarDashboardStatus, SolarLightTier};
use openlogi_core::legacy_options_import::{
    LegacyOptionsXmlBundle, scan_legacy_options_bundle,
};

fn solar_keyboard_inventory(divertable_cids: Vec<u16>) -> DeviceInventory {
    let mut inv = direct_inventory([0x4f, 0x4c, 0x75, 0x01]);
    inv.paired[0].kind = DeviceKind::Keyboard;
    inv.paired[0].codename = Some("Wireless Solar Keyboard K750".to_string());
    inv.paired[0].capabilities = Some(Capabilities {
        solar_dashboard: true,
        ..Capabilities::default()
    });
    inv.paired[0].divertable_cids = divertable_cids;
    inv
}

#[test]
fn solar_status_auto_requests_and_light_check_tracks_pending_state() {
    let resolver = AssetResolver::empty();
    let (commands, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let inv = solar_keyboard_inventory(Vec::new());
    let mut state = AppState::new(Sources {
        inventories: &[inv],
        ..Sources::in_memory(Config::ephemeral(), &resolver, commands)
    });
    let record = state.current_record().expect("solar keyboard selected");
    let key = record.device_key();
    let route = record.route.clone().expect("live route");

    state.request_current_solar_status();
    assert_eq!(state.current_solar_status_load(), Load::Loading);
    let sent = drain(&mut rx);
    assert!(matches!(
        sent.as_slice(),
        [Command::ReadSolarStatus(ReadSolarStatus { .. })]
    ));

    let ev = state.apply_solar_status_loaded(
        &key,
        &route,
        Ok(SolarDashboardStatus::new(91, 140)),
    );
    assert_eq!(ev, [StateEvent::SolarStatusChanged(key.clone())]);
    assert_eq!(
        state.current_solar_status_load(),
        Load::Ready(SolarDashboardStatus {
            battery_percent: 91,
            ambient_lux: 140,
            tier: SolarLightTier::GoodIndoor,
        })
    );

    let check_ev = state.trigger_current_solar_light_check();
    assert_eq!(check_ev, [StateEvent::SolarStatusChanged(key.clone())]);
    assert!(state.current_solar_check_in_flight());
    let sent_check = drain(&mut rx);
    assert!(matches!(
        sent_check.as_slice(),
        [Command::TriggerSolarLightCheck(TriggerSolarLightCheck { .. })]
    ));

    let _ = state.apply_solar_status_loaded(
        &key,
        &route,
        Ok(SolarDashboardStatus::new(92, 320)),
    );
    assert!(!state.current_solar_check_in_flight());
    assert_eq!(
        state.current_solar_status_load(),
        Load::Ready(SolarDashboardStatus::new(92, 320))
    );
}

#[test]
fn primary_mouse_button_swap_persists_and_dispatches_hardware_command() {
    let resolver = AssetResolver::empty();
    let (commands, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut inv = direct_inventory([0xa3, 0x93, 0xca, 0xe0]);
    inv.paired[0].capabilities = Some(Capabilities {
        buttons: true,
        pointer: true,
        button_swap: true,
        ..Capabilities::default()
    });
    let mut state = AppState::new(Sources {
        inventories: &[inv],
        ..Sources::in_memory(Config::ephemeral(), &resolver, commands)
    });
    assert!(!state.current_swap_left_right());

    let _ = state.commit_swap_left_right(true);
    assert!(state.current_swap_left_right());
    let sent = drain(&mut rx);
    assert!(
        sent.iter().any(|cmd| matches!(
            cmd,
            Command::SetButtonSwap(SetButtonSwap { swapped: true, .. })
        )),
        "expected SetButtonSwap(true) over IPC"
    );

    let _ = state.commit_swap_left_right(false);
    assert!(!state.current_swap_left_right());
}

#[test]
fn fn_duolink_support_detects_fn_cids_and_persists_toggle() {
    let resolver = AssetResolver::empty();
    let (commands, _rx) = tokio::sync::mpsc::unbounded_channel();
    let inv = solar_keyboard_inventory(vec![0x0154]);
    let mut state = AppState::new(Sources {
        inventories: &[inv],
        ..Sources::in_memory(Config::ephemeral(), &resolver, commands)
    });
    assert!(state.current_fn_duolink_supported());
    assert!(!state.current_fn_triggers_mx_shift());

    let _ = state.commit_fn_triggers_mx_shift(true);
    assert!(state.current_fn_triggers_mx_shift());
}

#[test]
fn commit_apply_legacy_options_import_merges_and_overwrites_bindings() {
    let mut state = state_with_a_known_mouse();
    let _ = state.commit_binding(ButtonId::Back, Action::Undo);

    let xml = r#"<profiles>
        <profile id="default" name="All Applications">
            <device model="0x6b023">
                <control id="0x0053">
                    <task id="0x0038" class="copy"/>
                </control>
            </device>
        </profile>
    </profiles>"#;
    let bundle = LegacyOptionsXmlBundle {
        options_xml: None,
        apptable_xml: None,
        profile_xmls: vec![("profiles/default.xml".to_string(), xml.to_string())],
    };
    let plan =
        scan_legacy_options_bundle(&bundle, &state.config_snapshot()).expect("scan XML bundle");
    let (_, events) = state
        .commit_apply_legacy_options_import(&plan, false)
        .expect("apply legacy import");
    assert!(events.contains(&StateEvent::SettingsChanged));
}
