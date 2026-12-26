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
fn v15_migrates_and_v16_classic_gems_fields_roundtrip_while_v17_is_rejected() {
    let dir = tempfile::tempdir().expect("tempdir");
    let v17_path = dir.path().join("future_config.toml");
    fs::write(&v17_path, "schema_version = 17\n").expect("write future v17 config");
    assert_matches!(
        Config::load_from_path(&v17_path).expect_err("v17 must fail"),
        ConfigError::UnsupportedSchemaVersion { found: 17, .. }
    );

    // Verify existing v15 per_app_bindings single-action TOML loads seamlessly into v16.
    let v15_path = dir.path().join("v15_config.toml");
    fs::write(
        &v15_path,
        "schema_version = 15\n[devices.mouse.per_app_bindings.\"exe:code.exe\"]\nBack = \"Undo\"\n",
    )
    .expect("write v15 config");
    let from_v15 = Config::load_from_path(&v15_path).expect("v15 loads into v16");
    assert_eq!(from_v15.schema_version, 16);
    assert_eq!(
        from_v15
            .effective_bindings("mouse", Some(r"c:\vscode\code.exe"))
            .get(&ButtonId::Back),
        Some(&Binding::Single(Action::Undo))
    );

    let path = dir.path().join("config.toml");
    let mut cfg = Config::default();
    assert_eq!(cfg.schema_version, 16);
    cfg.set_swap_left_right("mouse", true);
    cfg.set_invert_thumbwheel("mouse", true);
    cfg.set_fn_triggers_mx_shift("keyboard", true);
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
    cfg.save_to_path(&path).expect("save v16 config");

    let reloaded = Config::load_from_path(&path).expect("reload v16 config");
    assert_eq!(reloaded.schema_version, 16);
    assert!(reloaded.swap_left_right("mouse"));
    assert!(reloaded.invert_thumbwheel("mouse"));
    assert!(reloaded.fn_triggers_mx_shift("keyboard"));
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
    ] {
        assert!(toml::from_str::<Config>(body).is_err(), "accepted: {body}");
    }
}
