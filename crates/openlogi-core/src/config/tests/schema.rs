//! Schema versions and the strictness of the current one.

use std::collections::BTreeSet;

use super::*;

#[test]
fn rejects_next_schema_version_but_accepts_v1() {
    // A future version is rejected loudly; the current and older versions
    // load (older ones migrate through the shim).
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("config.toml");
    let future = SCHEMA_VERSION + 1;
    fs::write(&path, format!("schema_version = {future}\n")).expect("write");
    let error = Config::load_from_path(&path).expect_err("next schema should fail");
    assert_matches!(
        error,
        ConfigError::UnsupportedSchemaVersion { found, .. } if found == future
    );

    fs::write(&path, "schema_version = 1\n").expect("write");
    assert!(
        Config::load_from_path(&path).is_ok(),
        "v1 should still load"
    );
}

#[test]
fn v15_and_v16_migrate_to_v17_and_classic_secrets_fields_roundtrip_while_v18_is_rejected() {
    let dir = tempfile::tempdir().expect("tempdir");
    let v18_path = dir.path().join("future_config.toml");
    fs::write(&v18_path, "schema_version = 18\n").expect("write future v18 config");
    assert_matches!(
        Config::load_from_path(&v18_path).expect_err("v18 must fail"),
        ConfigError::UnsupportedSchemaVersion { found: 18, .. }
    );

    // Verify existing v15 per_app_bindings single-action TOML loads seamlessly into v17.
    let v15_path = dir.path().join("v15_config.toml");
    fs::write(
        &v15_path,
        "schema_version = 15\n[devices.mouse.per_app_bindings.\"exe:code.exe\"]\nBack = \"Undo\"\n",
    )
    .expect("write v15 config");
    let from_v15 = Config::load_from_path(&v15_path).expect("v15 loads into v17");
    assert_eq!(from_v15.schema_version, 17);
    assert_eq!(
        from_v15
            .effective_bindings("mouse", Some(r"c:\vscode\code.exe"))
            .get(&ButtonId::Back),
        Some(&Binding::Single(Action::Undo))
    );

    // Verify v16 loads losslessly into v17 and preserves `.v16.bak` rollback snapshot on save.
    let v16_path = dir.path().join("v16_config.toml");
    let v16_raw = "schema_version = 16\n[devices.mouse]\nswap_left_right = true\n";
    fs::write(&v16_path, v16_raw).expect("write v16 config");
    let (mut from_v16, mut v16_file) =
        ConfigFile::load_from_path(&v16_path).expect("v16 loads into v17");
    assert_eq!(from_v16.schema_version, 17);
    assert!(from_v16.swap_left_right("mouse"));
    from_v16.set_gshift_binding("mouse", ButtonId::MainWheelUp, Some(Action::ZoomIn));
    v16_file.save(&from_v16).expect("save migrated v17 config");
    assert_eq!(
        fs::read_to_string(dir.path().join("v16_config.toml.v16.bak")).expect("read v16 backup"),
        v16_raw
    );

    let path = dir.path().join("config.toml");
    let mut cfg = Config::default();
    assert_eq!(cfg.schema_version, 17);
    cfg.set_swap_left_right("mouse", true);
    cfg.set_invert_thumbwheel("mouse", true);
    cfg.set_fn_triggers_mx_shift("keyboard", true);
    cfg.set_gshift_binding("mouse", ButtonId::MainWheelUp, Some(Action::ZoomIn));
    cfg.set_gshift_binding("mouse", ButtonId::MainWheelDown, Some(Action::ZoomOut));
    cfg.set_gshift_gesture_binding(
        "mouse",
        ButtonId::GestureButton,
        std::collections::BTreeMap::from([
            (GestureDirection::Up, Action::MissionControl),
            (GestureDirection::Left, Action::PreviousDesktop),
        ]),
    );
    cfg.set_fn_freehand_gesture_direction("mouse", GestureDirection::Up, Some(Action::VolumeUp));
    cfg.set_per_app_full_binding(
        "mouse",
        "exe:Photoshop.exe",
        ButtonId::GestureButton,
        Some(Binding::Gesture(std::collections::BTreeMap::from([
            (GestureDirection::Click, Action::ZoomReset),
            (GestureDirection::Up, Action::ZoomIn),
        ]))),
    );
    cfg.set_per_app_invert_scroll("mouse", "exe:Photoshop.exe", Some(true));
    cfg.set_per_app_invert_thumbwheel("mouse", "exe:Photoshop.exe", Some(false));
    cfg.app_settings.media_hold_to_seek = false;
    let mut flow_parts = cfg.flow.clone().into_parts();
    flow_parts.edge_highlight = false;
    cfg.flow = FlowConfig::try_from(flow_parts).expect("valid flow");
    cfg.save_to_path(&path).expect("save v17 config");

    let reloaded = Config::load_from_path(&path).expect("reload v17 config");
    assert_eq!(reloaded.schema_version, 17);
    assert!(reloaded.swap_left_right("mouse"));
    assert!(reloaded.invert_thumbwheel("mouse"));
    assert!(reloaded.fn_triggers_mx_shift("keyboard"));
    assert!(!reloaded.app_settings.media_hold_to_seek);
    assert!(!reloaded.flow.edge_highlight);
    assert_eq!(
        reloaded
            .gshift_overrides("mouse")
            .and_then(|m| m.get(&ButtonId::MainWheelUp)),
        Some(&Action::ZoomIn)
    );
    assert_eq!(
        reloaded
            .gshift_overrides("mouse")
            .and_then(|m| m.get(&ButtonId::MainWheelDown)),
        Some(&Action::ZoomOut)
    );
    assert_eq!(
        reloaded
            .gshift_gesture_bindings("mouse")
            .get(&ButtonId::GestureButton)
            .and_then(|m| m.get(&GestureDirection::Up)),
        Some(&Action::MissionControl)
    );
    assert_eq!(
        reloaded
            .fn_freehand_gestures("mouse")
            .get(&GestureDirection::Up),
        Some(&Action::VolumeUp)
    );
    assert_eq!(
        reloaded
            .per_app_invert_scroll_override("mouse", "exe:Photoshop.exe"),
        Some(true)
    );
    assert_eq!(
        reloaded
            .per_app_invert_thumbwheel_override("mouse", "exe:Photoshop.exe"),
        Some(false)
    );
}

#[test]
fn future_version_is_rejected_before_incompatible_fields_are_parsed() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("config.toml");
    fs::write(
        &path,
        "schema_version = 99\n[app_settings]\nthumbwheel_sensitivity = \"future\"\n",
    )
    .expect("write");
    assert_matches!(
        Config::load_from_path(&path).expect_err("future schema must fail by version"),
        ConfigError::UnsupportedSchemaVersion { found: 99, .. }
    );
}

#[test]
fn v9_without_disabled_keys_loads_and_a_save_stamps_the_current_schema() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("config.toml");
    fs::write(
        &path,
        "schema_version = 9\n[devices.keyboard]\nfn_lock = true\n",
    )
    .expect("write v9 config");

    let (mut config, mut file) = ConfigFile::load_from_path(&path).expect("load v9 config");
    assert_eq!(config.schema_version, SCHEMA_VERSION);
    assert_eq!(config.disabled_keys("keyboard"), None);

    let disabled_keys = BTreeSet::from([DisableKey::CapsLock, DisableKey::WindowsCommand]);
    config.set_disabled_keys("keyboard", disabled_keys.clone());
    file.save(&config).expect("save v10 config");

    let saved = fs::read_to_string(&path).expect("read saved config");
    assert!(
        saved.starts_with(&format!("schema_version = {SCHEMA_VERSION}\n")),
        "saved header: {saved}"
    );
    let reloaded = Config::load_from_path(&path).expect("reload v10 config");
    assert_eq!(reloaded.disabled_keys("keyboard"), Some(&disabled_keys));
}

#[test]
fn schema_version_zero_is_rejected() {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("config.toml");
    fs::write(&path, "schema_version = 0\n").expect("write config");

    assert!(matches!(
        Config::load_from_path(&path),
        Err(ConfigError::UnsupportedSchemaVersion { found: 0, .. })
    ));
}

#[test]
fn current_schema_rejects_unknown_and_obsolete_fields() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("config.toml");
    fs::write(
        &path,
        "schema_version = 6\n[app_settings]\nthumbwheel_sensitivty = 14\n",
    )
    .expect("write typo");
    assert_matches!(
        Config::load_from_path(&path).expect_err("typo must fail"),
        ConfigError::Parse { .. }
    );

    fs::write(
        &path,
        r#"schema_version = 6
[devices.mouse.identity]
display_name = "Mouse"
kind = "mouse"
capabilities = { buttons = true, pointer = true, lighting = false, scroll_inversion = false, typo = true }
"#,
    )
    .expect("write nested typo");
    assert_matches!(
        Config::load_from_path(&path).expect_err("nested typo must fail"),
        ConfigError::Parse { .. }
    );

    fs::write(
        &path,
        "schema_version = 6\n[devices.mouse]\ngesture_owner = \"Off\"\n",
    )
    .expect("write obsolete field");
    assert_matches!(
        Config::load_from_path(&path).expect_err("current-schema legacy field must fail"),
        ConfigError::ObsoleteField { .. }
    );
}

#[test]
fn persisted_numeric_contracts_reject_unsafe_values() {
    for body in [
        "schema_version = 6\n[app_settings]\nthumbwheel_sensitivity = 0\n",
        "schema_version = 6\n[app_settings]\nthumbwheel_sensitivity = 101\n",
        "schema_version = 6\n[app_settings]\nthumbwheel_sensitivity = -2147483648\n",
        "schema_version = 6\n[app_settings]\nvertical_scroll_sensitivity = 0\n",
        "schema_version = 6\n[app_settings]\nvertical_scroll_sensitivity = 101\n",
        "schema_version = 6\n[app_settings]\nvertical_scroll_sensitivity = -2147483648\n",
        "schema_version = 6\n[devices.mouse]\nthumbwheel_sensitivity = -1\n",
        "schema_version = 6\n[devices.mouse]\ndpi = 65536\n",
        "schema_version = 6\n[devices.mouse]\ndpi_presets = [800, 70000]\n",
        "schema_version = 17\n[devices.mouse]\npointer_speed_presets = [256, 1]\n",
    ] {
        assert!(toml::from_str::<Config>(body).is_err(), "accepted: {body}");
    }
}
