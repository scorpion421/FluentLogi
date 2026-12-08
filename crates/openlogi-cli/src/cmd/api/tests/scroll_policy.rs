use std::fs;

use openlogi_core::app::{BUILTIN_SMOOTH_BROWSERS, DEFAULT_SMOOTH_ENABLED_APPS};
use openlogi_core::config::{Config, SmoothWheelMode};
use openlogi_core::device::{DeviceModelInfo, DeviceTransports};
use openlogi_core::paths::CONFIG_FILE;

use super::*;

fn identified_snapshot() -> AgentSnapshot {
    let mut snapshot = snapshot();
    snapshot.inventory[0].paired[0].model_info = Some(DeviceModelInfo {
        entity_count: 1,
        serial_number: None,
        unit_id: [0x12, 0x34, 0x56, 0x78],
        transports: DeviceTransports::default(),
        model_ids: [0xb042, 0, 0],
        extended_model_id: 0,
    });
    snapshot
}

async fn run_offline(path: &Path, device: Option<&str>, command: ScrollPolicyCommand) -> Value {
    let args = ScrollPolicyArgs {
        device: device.map(str::to_owned),
        command,
    };
    envelope(crate::cmd::api::scroll_policy::execute(&args, path, None).await)
}

async fn run_online(
    path: &Path,
    device: Option<&str>,
    command: ScrollPolicyCommand,
    steps: Vec<Step>,
) -> Value {
    let args = ScrollPolicyArgs {
        device: device.map(str::to_owned),
        command,
    };
    let queue = Arc::new(Mutex::new(VecDeque::from(steps)));
    let calls = queue.clone();
    let client = in_memory_agent(
        move |request| {
            let step = calls.lock().unwrap().pop_front().expect("unexpected RPC");
            let response = step(request);
            Box::pin(async move { Ok(response) })
        },
        pending(),
    );
    let result =
        envelope(crate::cmd::api::scroll_policy::execute(&args, path, Some(&client)).await);
    assert!(
        queue.lock().unwrap().is_empty(),
        "expected RPC was not sent"
    );
    result
}

#[test]
fn parser_supports_all_scroll_policy_subcommands_and_device_positions() {
    let cases = [
        vec!["fluentlogi", "api", "scroll-policy", "get"],
        vec![
            "fluentlogi",
            "api",
            "scroll-policy",
            "get",
            "--device",
            "unit:12345678",
        ],
        vec![
            "fluentlogi",
            "api",
            "scroll-policy",
            "--device",
            "unit:12345678",
            "get",
        ],
        vec![
            "fluentlogi",
            "api",
            "scroll-policy",
            "set-mode",
            "selective",
            "--include-builtin-browsers",
            "false",
        ],
        vec![
            "fluentlogi",
            "api",
            "scroll-policy",
            "set-mode",
            "off",
            "--device",
            "unit:12345678",
        ],
        vec!["fluentlogi", "api", "scroll-policy", "allow", "vivaldi"],
        vec![
            "fluentlogi",
            "api",
            "scroll-policy",
            "exclude",
            "chrome.exe",
            "--device",
            "unit:12345678",
        ],
        vec!["fluentlogi", "api", "scroll-policy", "remove", "code.exe"],
        vec!["fluentlogi", "api", "scroll-policy", "toggle"],
        vec![
            "fluentlogi",
            "api",
            "scroll-policy",
            "set-hotkey",
            "Ctrl+Alt+S",
        ],
        vec![
            "fluentlogi",
            "api",
            "scroll-policy",
            "set-hotkey",
            "--clear",
        ],
        vec![
            "fluentlogi",
            "api",
            "scroll-policy",
            "eval",
            "firefox.exe",
            "--device",
            "unit:12345678",
        ],
    ];
    for argv in cases {
        crate::Cli::try_parse_from(&argv).unwrap_or_else(|error| panic!("{argv:?}: {error}"));
    }

    for rejected in ["always", "invalid"] {
        crate::Cli::try_parse_from(["fluentlogi", "api", "scroll-policy", "set-mode", rejected])
            .expect_err("removed or unknown scroll-policy mode must fail to parse");
    }
}

#[tokio::test]
async fn global_get_and_set_mode_seed_selective_defaults_and_sync_smooth_scroll() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(CONFIG_FILE);

    let initial = run_offline(&path, None, ScrollPolicyCommand::Get).await;
    assert_eq!(initial["schema_version"], 1);
    assert_eq!(initial["ok"], true);
    assert_eq!(
        initial["data"],
        json!({
            "scope": "global",
            "mode": "off",
            "include_builtin_browsers": true,
            "builtin_browsers": BUILTIN_SMOOTH_BROWSERS,
            "enabled_apps": [],
            "disabled_apps": [],
        })
    );

    let seeded = run_offline(
        &path,
        None,
        ScrollPolicyCommand::SetMode {
            mode: ScrollPolicyModeArg::Selective,
            include_builtin_browsers: None,
        },
    )
    .await;
    assert_eq!(seeded["ok"], true);
    assert_eq!(seeded["data"]["scope"], "global");
    assert_eq!(seeded["data"]["mode"], "selective");
    assert_eq!(seeded["data"]["include_builtin_browsers"], true);
    assert_eq!(
        seeded["data"]["enabled_apps"],
        json!(DEFAULT_SMOOTH_ENABLED_APPS)
    );
    assert_eq!(seeded["data"]["disabled_apps"], json!([]));
    assert_eq!(seeded["data"]["agent_reloaded"], false);

    let saved = Config::load_from_path(&path).unwrap();
    assert!(saved.app_settings.smooth_scroll);
    assert_eq!(
        saved.app_settings.effective_smooth_scroll_policy().mode,
        SmoothWheelMode::Selective
    );

    let toggled = run_offline(
        &path,
        None,
        ScrollPolicyCommand::SetMode {
            mode: ScrollPolicyModeArg::Selective,
            include_builtin_browsers: Some(false),
        },
    )
    .await;
    assert_eq!(toggled["ok"], true);
    assert_eq!(toggled["data"]["include_builtin_browsers"], false);
    assert_eq!(
        toggled["data"]["enabled_apps"],
        json!(DEFAULT_SMOOTH_ENABLED_APPS)
    );

    let off = run_offline(
        &path,
        None,
        ScrollPolicyCommand::SetMode {
            mode: ScrollPolicyModeArg::Off,
            include_builtin_browsers: None,
        },
    )
    .await;
    assert_eq!(off["ok"], true);
    assert_eq!(off["data"]["mode"], "off");
    assert!(
        !Config::load_from_path(&path)
            .unwrap()
            .app_settings
            .smooth_scroll
    );
}

#[tokio::test]
async fn allow_exclude_and_remove_normalize_deduplicate_and_reject_empty_patterns() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(CONFIG_FILE);

    let allowed = run_offline(
        &path,
        None,
        ScrollPolicyCommand::Allow {
            pattern: r"C:\Apps\MyEditor.EXE".to_string(),
        },
    )
    .await;
    assert_eq!(allowed["ok"], true);
    assert_eq!(allowed["data"]["enabled_apps"], json!(["myeditor.exe"]));

    let deduped = run_offline(
        &path,
        None,
        ScrollPolicyCommand::Allow {
            pattern: "  MyEditor  ".to_string(),
        },
    )
    .await;
    assert_eq!(deduped["data"]["enabled_apps"], json!(["myeditor.exe"]));

    let excluded = run_offline(
        &path,
        None,
        ScrollPolicyCommand::Exclude {
            pattern: "myeditor".to_string(),
        },
    )
    .await;
    assert_eq!(excluded["ok"], true);
    assert_eq!(excluded["data"]["enabled_apps"], json!([]));
    assert_eq!(excluded["data"]["disabled_apps"], json!(["myeditor.exe"]));

    let removed_disabled = run_offline(
        &path,
        None,
        ScrollPolicyCommand::Remove {
            pattern: "MYEDITOR.EXE".to_string(),
        },
    )
    .await;
    assert_eq!(removed_disabled["ok"], true);
    assert_eq!(removed_disabled["data"]["disabled_apps"], json!([]));

    assert_eq!(
        run_offline(
            &path,
            None,
            ScrollPolicyCommand::Allow {
                pattern: "code".to_string(),
            },
        )
        .await["data"]["enabled_apps"],
        json!(["code.exe"])
    );
    let removed_enabled = run_offline(
        &path,
        None,
        ScrollPolicyCommand::Remove {
            pattern: "code.exe".to_string(),
        },
    )
    .await;
    assert_eq!(removed_enabled["data"]["enabled_apps"], json!([]));

    for empty in ["", "   ", "\"\"", "exe:"] {
        for command in [
            ScrollPolicyCommand::Allow {
                pattern: empty.to_string(),
            },
            ScrollPolicyCommand::Exclude {
                pattern: empty.to_string(),
            },
            ScrollPolicyCommand::Remove {
                pattern: empty.to_string(),
            },
        ] {
            let err = run_offline(&path, None, command).await;
            assert_eq!(err["ok"], false);
            assert_eq!(err["error"]["code"], "invalid_value");
        }
    }
}

#[tokio::test]
async fn device_scoped_online_and_offline_resolution_persists_and_reloads() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(CONFIG_FILE);
    fs::write(&path, "# keep comment\nschema_version = 12\n").unwrap();

    let online_set = run_online(
        &path,
        Some(&route().to_string()),
        ScrollPolicyCommand::SetMode {
            mode: ScrollPolicyModeArg::Selective,
            include_builtin_browsers: Some(true),
        },
        vec![
            Box::new(|request| {
                assert!(matches!(request, AgentRequest::Snapshot {}));
                AgentResponse::Snapshot(identified_snapshot())
            }),
            Box::new(|request| {
                assert!(matches!(request, AgentRequest::ReloadConfig {}));
                AgentResponse::ReloadConfig(Ok(()))
            }),
        ],
    )
    .await;
    assert_eq!(online_set["ok"], true);
    assert_eq!(online_set["data"]["scope"], "device:unit:12345678");
    assert_eq!(online_set["data"]["mode"], "selective");
    assert_eq!(
        online_set["data"]["enabled_apps"],
        json!(DEFAULT_SMOOTH_ENABLED_APPS)
    );
    assert_eq!(online_set["data"]["agent_reloaded"], true);
    assert!(
        fs::read_to_string(&path)
            .unwrap()
            .contains("# keep comment")
    );

    let offline_allow = run_offline(
        &path,
        Some("unit:12345678"),
        ScrollPolicyCommand::Allow {
            pattern: "custom*.exe".to_string(),
        },
    )
    .await;
    assert_eq!(offline_allow["ok"], true);
    assert_eq!(offline_allow["data"]["scope"], "device:unit:12345678");
    assert_eq!(offline_allow["data"]["agent_reloaded"], false);
    assert!(
        offline_allow["data"]["enabled_apps"]
            .as_array()
            .unwrap()
            .contains(&json!("custom*.exe"))
    );

    let offline_opaque =
        run_offline(&path, Some(&route().to_string()), ScrollPolicyCommand::Get).await;
    assert_eq!(offline_opaque["ok"], false);
    assert_eq!(offline_opaque["error"]["code"], "agent_unavailable");

    let reload_rejected = run_online(
        &path,
        Some("unit:12345678"),
        ScrollPolicyCommand::Exclude {
            pattern: "chrome.exe".to_string(),
        },
        vec![Box::new(|request| {
            assert!(matches!(request, AgentRequest::ReloadConfig {}));
            AgentResponse::ReloadConfig(Err(openlogi_ipc::ConfigReloadError {
                message: "reload refused".to_string(),
            }))
        })],
    )
    .await;
    assert_eq!(reload_rejected["ok"], false);
    assert_eq!(reload_rejected["error"]["code"], "config_reload_failed");
    assert_eq!(reload_rejected["error"]["persistence"], "saved");
    assert!(
        Config::load_from_path(&path)
            .unwrap()
            .smooth_wheel_policy("unit:12345678")
            .disabled_apps
            .contains(&"chrome.exe".to_string())
    );
}

async fn assert_eval(
    path: &Path,
    device: Option<&str>,
    target: &str,
    expected_scope: &str,
    expected_verdict: &str,
    expected_reason: &Value,
) {
    let result = run_offline(
        path,
        device,
        ScrollPolicyCommand::Eval {
            target: target.to_string(),
        },
    )
    .await;
    assert_eq!(result["ok"], true);
    assert_eq!(
        result["data"],
        json!({
            "scope": expected_scope,
            "target": target,
            "verdict": expected_verdict,
            "reason": expected_reason,
        })
    );
}

const PRECEDENCE_WITH_BUILTINS: &[(&str, &str, &str, Option<&str>)] = &[
    (
        r"C:\Program Files\Google\Chrome\Application\chrome.exe",
        "standard120",
        "disabled_apps",
        Some("chrome.exe"),
    ),
    (
        "custom-legacy.exe",
        "standard120",
        "disabled_apps",
        Some("custom-legacy.exe"),
    ),
    (
        r"C:\Program Files\Mozilla Firefox\firefox.exe",
        "smooth_hi_dpi",
        "builtin_browsers",
        Some("firefox.exe"),
    ),
    (
        "custom-reader.exe",
        "smooth_hi_dpi",
        "enabled_apps",
        Some("custom*.exe"),
    ),
    ("game.exe", "standard120", "unmatched_fallback", None),
];

const PRECEDENCE_WITHOUT_BUILTINS: &[(&str, &str, &str, Option<&str>)] = &[
    ("firefox.exe", "standard120", "unmatched_fallback", None),
    (
        "custom-reader.exe",
        "smooth_hi_dpi",
        "enabled_apps",
        Some("custom*.exe"),
    ),
    (
        "chrome.exe",
        "standard120",
        "disabled_apps",
        Some("chrome.exe"),
    ),
];

async fn assert_scope_precedence(path: &Path, device: Option<&str>, scope: &str) {
    assert_eval(
        path,
        device,
        "firefox.exe",
        scope,
        "standard120",
        &json!({ "tier": "mode_off", "rule": null }),
    )
    .await;

    for command in [
        ScrollPolicyCommand::SetMode {
            mode: ScrollPolicyModeArg::Selective,
            include_builtin_browsers: Some(true),
        },
        ScrollPolicyCommand::Allow {
            pattern: "custom*.exe".to_string(),
        },
        ScrollPolicyCommand::Exclude {
            pattern: "chrome.exe".to_string(),
        },
        ScrollPolicyCommand::Exclude {
            pattern: "custom-legacy.exe".to_string(),
        },
    ] {
        assert_eq!(run_offline(path, device, command).await["ok"], true);
    }

    for &(target, verdict, tier, rule) in PRECEDENCE_WITH_BUILTINS {
        assert_eval(
            path,
            device,
            target,
            scope,
            verdict,
            &json!({ "tier": tier, "rule": rule }),
        )
        .await;
    }

    assert_eq!(
        run_offline(
            path,
            device,
            ScrollPolicyCommand::SetMode {
                mode: ScrollPolicyModeArg::Selective,
                include_builtin_browsers: Some(false),
            },
        )
        .await["ok"],
        true
    );
    for &(target, verdict, tier, rule) in PRECEDENCE_WITHOUT_BUILTINS {
        assert_eval(
            path,
            device,
            target,
            scope,
            verdict,
            &json!({ "tier": tier, "rule": rule }),
        )
        .await;
    }
}

#[tokio::test]
async fn eval_reports_four_tier_precedence_and_wildcards_for_global_and_device_scopes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(CONFIG_FILE);

    for (device, scope) in [
        (None, "global"),
        (Some("unit:12345678"), "device:unit:12345678"),
    ] {
        assert_scope_precedence(&path, device, scope).await;
    }
}

#[tokio::test]
async fn toggle_and_set_hotkey_round_trip_and_preserve_rules() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(CONFIG_FILE);

    let set_hk = run_offline(
        &path,
        None,
        ScrollPolicyCommand::SetHotkey {
            hotkey: Some("Ctrl+Alt+S".to_string()),
            clear: false,
        },
    )
    .await;
    assert_eq!(set_hk["ok"], true);
    assert_eq!(set_hk["data"]["toggle_hotkey"], "Ctrl+Alt+S");

    let on = run_offline(&path, None, ScrollPolicyCommand::Toggle).await;
    assert_eq!(on["ok"], true);
    assert_eq!(on["data"]["mode"], "selective");
    assert_eq!(on["data"]["toggle_hotkey"], "Ctrl+Alt+S");

    let off = run_offline(&path, None, ScrollPolicyCommand::Toggle).await;
    assert_eq!(off["ok"], true);
    assert_eq!(off["data"]["mode"], "off");
    assert_eq!(off["data"]["toggle_hotkey"], "Ctrl+Alt+S");

    let cleared = run_offline(
        &path,
        None,
        ScrollPolicyCommand::SetHotkey {
            hotkey: None,
            clear: true,
        },
    )
    .await;
    assert_eq!(cleared["ok"], true);
    assert_eq!(cleared["data"]["toggle_hotkey"], Value::Null);
}
