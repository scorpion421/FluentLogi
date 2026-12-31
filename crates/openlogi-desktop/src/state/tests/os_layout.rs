//! Keep OS layout: the toggle persists an agent setting and reloads the agent;
//! the app never writes the keyboard's layout itself.
use super::fn_lock::{drain, keyboard_inventory};
use super::*;
use crate::services::ipc::Command;

/// The fn-lock test keyboard, with or without a settable key layout.
fn keyboard_state(os_layout: bool) -> (AppState, tokio::sync::mpsc::UnboundedReceiver<Command>) {
    let mut inventory = keyboard_inventory(true);
    if let Some(capabilities) = inventory.paired[0].capabilities.as_mut() {
        capabilities.os_layout = os_layout;
    }
    let resolver = AssetResolver::new();
    let (commands, receiver) = tokio::sync::mpsc::unbounded_channel();
    let state = AppState::new(Sources {
        inventories: &[inventory],
        ..Sources::in_memory(Config::ephemeral(), &resolver, commands)
    });
    (state, receiver)
}

#[test]
fn keep_os_layout_is_on_by_default_and_the_toggle_saves_and_reloads_only() {
    let (mut state, mut receiver) = keyboard_state(true);
    drain(&mut receiver);
    assert!(state.current_os_layout_supported());
    assert!(state.current_keep_os_layout());
    let record = state.current_record().expect("the keyboard is selected");
    let key = record.device_key();
    let config_key = record
        .persistent_config_key()
        .expect("a unit id makes the keyboard persistent")
        .to_string();
    let events = state.commit_keep_os_layout(false);
    assert_eq!(events, [StateEvent::DeviceConfigChanged(key.clone())]);
    assert!(!state.config.keep_os_layout(&config_key));
    assert!(!state.current_keep_os_layout());
    let commands = drain(&mut receiver);
    assert!(
        matches!(commands.as_slice(), [Command::ReloadConfig(_)]),
        "only a reload reaches the agent, got {} commands",
        commands.len()
    );
    assert_eq!(
        state.commit_keep_os_layout(true),
        [StateEvent::DeviceConfigChanged(key)]
    );
    assert!(state.current_keep_os_layout());
}

#[test]
fn a_keyboard_without_a_settable_layout_ignores_the_toggle() {
    let (mut state, mut receiver) = keyboard_state(false);
    drain(&mut receiver);
    assert!(!state.current_os_layout_supported());
    let key = state
        .current_record()
        .expect("the keyboard is selected")
        .device_key();
    // The event still fires so the toggle re-renders the unchanged value.
    assert_eq!(
        state.commit_keep_os_layout(false),
        [StateEvent::DeviceConfigChanged(key)]
    );
    assert!(state.current_keep_os_layout());
    assert!(drain(&mut receiver).is_empty());
}

#[test]
fn live_os_layout_mismatch_surfaces_banner_and_clears_after_host_sync() {
    use openlogi_core::hid::{HostOsPlatform, OsLayoutState};

    let (mut state, mut receiver) = keyboard_state(true);
    drain(&mut receiver);
    state.request_current_os_layout();
    let startup_cmds = drain(&mut receiver);
    assert!(
        startup_cmds
            .iter()
            .any(|cmd| matches!(cmd, Command::ReadOsLayout(_))),
        "selecting an online 0x4531 keyboard must request ReadOsLayout"
    );

    let record = state.current_record().expect("keyboard selected");
    let key = record.device_key();
    let route = record.route.clone().expect("online route");

    // Non-host layout (`MacOs` on Windows) that is settable triggers mismatch banner.
    let mismatch_state = OsLayoutState {
        active_platform: HostOsPlatform::MacOs,
        matches_host: false,
        settable: true,
    };
    let events = state.apply_os_layout_loaded(&key, &route, Ok(mismatch_state));
    assert_eq!(events, [StateEvent::DeviceConfigChanged(key.clone())]);
    assert!(matches!(state.current_os_layout_load(), Load::Ready(_)));
    assert_eq!(state.current_os_layout_mismatch(), Some(mismatch_state));
    assert!(!state.current_os_layout_sync_in_flight());

    // Clicking "Switch to Windows layout" queues SyncOsLayoutToHost once.
    let sync_events = state.sync_current_os_layout_to_host();
    assert_eq!(sync_events, [StateEvent::DeviceConfigChanged(key.clone())]);
    assert!(state.current_os_layout_sync_in_flight());
    let sync_cmds = drain(&mut receiver);
    assert!(
        matches!(sync_cmds.as_slice(), [Command::SyncOsLayoutToHost(_)]),
        "expected SyncOsLayoutToHost, got {} commands",
        sync_cmds.len()
    );

    // Agent confirms host layout (`Windows`, matches_host = true): mismatch clears.
    let synced_state = OsLayoutState {
        active_platform: HostOsPlatform::Windows,
        matches_host: true,
        settable: true,
    };
    let _ = state.apply_os_layout_loaded(&key, &route, Ok(synced_state));
    assert_eq!(state.current_os_layout_mismatch(), None);
    assert!(!state.current_os_layout_sync_in_flight());
}

#[test]
fn os_layout_refreshes_on_keep_toggle_reconnect_and_failed_retry() {
    use openlogi_core::hid::{HostOsPlatform, OsLayoutState, WriteError};

    let (mut state, mut receiver) = keyboard_state(true);
    drain(&mut receiver);
    state.request_current_os_layout();
    let _ = drain(&mut receiver);

    let record = state.current_record().expect("keyboard selected");
    let key = record.device_key();
    let route = record.route.clone().expect("online route");

    // 1. A failed read retries on the next request / selection instead of sticking permanently.
    let _ = state.apply_os_layout_loaded(&key, &route, Err(WriteError::AgentUnavailable));
    assert!(matches!(state.current_os_layout_load(), Load::Failed(_)));
    state.request_current_os_layout();
    let retry_cmds = drain(&mut receiver);
    assert!(
        retry_cmds
            .iter()
            .any(|cmd| matches!(cmd, Command::ReadOsLayout(_))),
        "Load::Failed must retry ReadOsLayout when requested again"
    );

    // 2. Seed a live mismatch, then toggle keep_os_layout -> invalidates cache and re-queries.
    let mismatch = OsLayoutState {
        active_platform: HostOsPlatform::MacOs,
        matches_host: false,
        settable: true,
    };
    let _ = state.apply_os_layout_loaded(&key, &route, Ok(mismatch));
    assert_eq!(state.current_os_layout_mismatch(), Some(mismatch));

    let _ = state.commit_keep_os_layout(false);
    let _ = drain(&mut receiver);
    let _ = state.commit_keep_os_layout(true);
    let toggle_cmds = drain(&mut receiver);
    assert!(
        toggle_cmds
            .iter()
            .any(|cmd| matches!(cmd, Command::ReadOsLayout(_))),
        "enabling keep_os_layout must invalidate cached reading and re-query ReadOsLayout"
    );
    assert!(matches!(state.current_os_layout_load(), Load::Loading));

    // 3. Reconnect (offline -> online) invalidates cached Ready state and re-queries ReadOsLayout.
    let _ = state.apply_os_layout_loaded(&key, &route, Ok(mismatch));
    assert_eq!(state.current_os_layout_mismatch(), Some(mismatch));

    let resolver = AssetResolver::new();
    let mut offline_inv = keyboard_inventory(true);
    offline_inv.paired[0].online = false;
    if let Some(caps) = offline_inv.paired[0].capabilities.as_mut() {
        caps.os_layout = true;
    }
    let _ = state.refresh_inventories(&[offline_inv], &[], &resolver, &[]);
    let _ = drain(&mut receiver);

    let mut online_inv = keyboard_inventory(true);
    if let Some(caps) = online_inv.paired[0].capabilities.as_mut() {
        caps.os_layout = true;
    }
    let _ = state.refresh_inventories(&[online_inv], &[], &resolver, &[]);
    let reconnect_cmds = drain(&mut receiver);
    assert!(
        reconnect_cmds
            .iter()
            .any(|cmd| matches!(cmd, Command::ReadOsLayout(_))),
        "reconnecting an online 0x4531 keyboard must re-query ReadOsLayout"
    );
}
