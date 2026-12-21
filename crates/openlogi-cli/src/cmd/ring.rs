//! `fluentlogi ring` - inspect and control Actions Ring 2.0 from the CLI.

use std::io::{self, Write};
use std::path::Path;
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow, bail};
use clap::{Args, Subcommand};
use openlogi_core::binding::{
    ActionRingActivationMode, ActionRingConfig, ActionRingLayout, ActionRingSize, ActionRingSlot,
    KeyCombo, RingAdjustSpec,
};
use openlogi_core::config::{Config, ConfigEdit};
use openlogi_ipc::AgentClient;
use serde::Serialize;
use tarpc::context;

use crate::agent::{self, CallFailure};

/// Arguments for `fluentlogi ring`.
#[derive(Debug, Args)]
pub struct RingArgs {
    /// Emit machine-readable JSON output.
    #[arg(long, global = true)]
    pub json: bool,

    #[command(subcommand)]
    pub action: Option<RingCmd>,
}

/// Subcommands under `fluentlogi ring`.
#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum RingCmd {
    /// Print Actions Ring scope, behavior settings, global shortcut, and 8-slot summary.
    Status {
        /// Inspect the effective ring for a specific device key instead of the shared ring.
        #[arg(long)]
        device: Option<String>,
    },
    /// Open the live Actions Ring overlay at the current cursor position via the running agent.
    Open {
        /// Open using a specific device's effective Actions Ring configuration.
        #[arg(long)]
        device: Option<String>,
    },
    /// Dismiss any currently open Actions Ring overlay session via the running agent.
    Dismiss,
    /// Enable the Actions Ring in `config.toml` and reload the running agent.
    Enable {
        /// Target a specific device's custom Actions Ring override instead of the shared ring.
        #[arg(long)]
        device: Option<String>,
    },
    /// Disable the Actions Ring in `config.toml` and reload the running agent.
    Disable {
        /// Target a specific device's custom Actions Ring override instead of the shared ring.
        #[arg(long)]
        device: Option<String>,
    },
    /// Toggle the Actions Ring on or off in `config.toml` and reload the running agent.
    Toggle {
        /// Target a specific device's custom Actions Ring override instead of the shared ring.
        #[arg(long)]
        device: Option<String>,
    },
    /// Set the global keyboard shortcut that opens the shared Actions Ring anywhere on Windows.
    SetHotkey {
        /// Keyboard chord such as `Ctrl+Shift+Space`, `Alt+R`, or `F13`.
        chord: String,
    },
    /// Clear the global keyboard shortcut for the shared Actions Ring.
    ClearHotkey,
    /// Reset the default Actions Ring layout (or all sub-rings, per-app layouts, and settings with `--all`).
    Reset {
        /// Reset a specific device's custom Actions Ring override (or return it to shared mode with `--all`).
        #[arg(long)]
        device: Option<String>,
        /// Reset all ring layouts, sub-rings, per-app overrides, behavior settings, and global shortcut.
        #[arg(long)]
        all: bool,
    },
}

#[expect(
    clippy::struct_excessive_bools,
    reason = "JSON status payload serializes independent boolean fields"
)]
#[derive(Debug, PartialEq, Eq, Serialize)]
struct RingStatusJson {
    enabled: bool,
    scope: &'static str,
    device_key: Option<String>,
    agent_connected: bool,
    global_shortcut: Option<String>,
    hotkey_conflict: Option<String>,
    activation_mode: &'static str,
    hold_threshold_ms: u16,
    folder_dwell_ms: u16,
    size: &'static str,
    opacity_percent: u8,
    timeout_seconds: u8,
    show_number_badges: bool,
    haptics: bool,
    sub_ring_count: usize,
    per_app_count: usize,
    slots: Vec<RingSlotJson>,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
struct RingSlotJson {
    slot: &'static str,
    number: usize,
    action: Option<String>,
    custom_label: Option<String>,
    keep_open: bool,
    adjust: Option<String>,
}

/// Dispatch `fluentlogi ring`.
pub async fn run(args: RingArgs) -> Result<()> {
    let cmd = args.action.unwrap_or(RingCmd::Status { device: None });
    let mut stdout = io::stdout();
    match cmd {
        RingCmd::Status { device } => run_status(device.as_deref(), args.json, &mut stdout).await,
        RingCmd::Open { device } => run_open(device.as_deref(), args.json, &mut stdout).await,
        RingCmd::Dismiss => run_dismiss(args.json, &mut stdout).await,
        RingCmd::Enable { device } => {
            run_set_enabled(Some(true), device.as_deref(), args.json, &mut stdout).await
        }
        RingCmd::Disable { device } => {
            run_set_enabled(Some(false), device.as_deref(), args.json, &mut stdout).await
        }
        RingCmd::Toggle { device } => {
            run_set_enabled(None, device.as_deref(), args.json, &mut stdout).await
        }
        RingCmd::SetHotkey { chord } => run_set_hotkey(&chord, args.json, &mut stdout).await,
        RingCmd::ClearHotkey => run_clear_hotkey(args.json, &mut stdout).await,
        RingCmd::Reset { device, all } => {
            run_reset(device.as_deref(), all, args.json, &mut stdout).await
        }
    }
}

async fn run_status(raw_device: Option<&str>, json: bool, out: &mut impl Write) -> Result<()> {
    let config = load_disk_config()?;
    let resolved_device = raw_device.map(|q| resolve_device_key(&config, q));
    let (agent_connected, hotkey_conflict) = query_agent_hotkey_state().await;
    let payload = build_status_json(
        &config,
        resolved_device,
        agent_connected,
        hotkey_conflict,
    );

    if json {
        writeln!(out, "{}", serde_json::to_string_pretty(&payload)?)?;
        return Ok(());
    }

    let target_desc = payload
        .device_key
        .as_deref()
        .map_or_else(|| "shared".to_owned(), |dk| format!("{dk} ({})", payload.scope));
    writeln!(
        out,
        "Actions Ring: {} (scope: {target_desc}, agent: {})",
        if payload.enabled {
            "enabled"
        } else {
            "disabled"
        },
        if payload.agent_connected {
            "connected"
        } else {
            "offline"
        }
    )?;
    writeln!(
        out,
        "Global shortcut: {}",
        payload.global_shortcut.as_deref().unwrap_or("none")
    )?;
    if let Some(conflict) = &payload.hotkey_conflict {
        writeln!(out, "Shortcut warning: {conflict}")?;
    }
    writeln!(
        out,
        "Behavior: mode={}, hold={} ms, folder_dwell={}, timeout={}, badges={}, haptics={}",
        payload.activation_mode,
        payload.hold_threshold_ms,
        if payload.folder_dwell_ms == 0 {
            "off".to_owned()
        } else {
            format!("{} ms", payload.folder_dwell_ms)
        },
        if payload.timeout_seconds == 0 {
            "never".to_owned()
        } else {
            format!("{} s", payload.timeout_seconds)
        },
        if payload.show_number_badges {
            "1-8"
        } else {
            "off"
        },
        if payload.haptics { "on" } else { "off" }
    )?;
    writeln!(
        out,
        "Appearance: size={}, opacity={}% (sub-rings: {}, per-app layouts: {})",
        payload.size, payload.opacity_percent, payload.sub_ring_count, payload.per_app_count
    )?;
    writeln!(out, "Default ring slots:")?;
    for slot in &payload.slots {
        let action_desc = slot.action.as_deref().unwrap_or("(empty)");
        let mut extras = Vec::new();
        if let Some(lbl) = &slot.custom_label {
            extras.push(format!("label={lbl:?}"));
        }
        if let Some(adj) = &slot.adjust {
            extras.push(format!("adjust={adj}"));
        }
        if slot.keep_open {
            extras.push("keep_open".to_owned());
        }
        if extras.is_empty() {
            writeln!(out, "  {}. {:<11} -> {action_desc}", slot.number, slot.slot)?;
        } else {
            writeln!(
                out,
                "  {}. {:<11} -> {action_desc} [{}]",
                slot.number,
                slot.slot,
                extras.join(", ")
            )?;
        }
    }
    Ok(())
}

async fn run_open(raw_device: Option<&str>, json: bool, out: &mut impl Write) -> Result<()> {
    let config = load_disk_config()?;
    let device_key = raw_device.map(|q| resolve_device_key(&config, q));
    let client = require_agent("ring open").await?;
    let opened = agent::call(client.action_ring_open(context::current(), device_key.clone()))
        .await
        .map_err(|f| call_error("ring open", f))?
        .map_err(|e| anyhow!("{e}"))?;

    if json {
        writeln!(
            out,
            "{}",
            serde_json::json!({
                "ok": true,
                "opened": opened,
                "device": device_key,
            })
        )?;
    } else if opened {
        writeln!(out, "[OK] Opened Actions Ring at the cursor.")?;
    } else {
        writeln!(out, "[OK] Actions Ring is disabled for the selected scope.")?;
    }
    Ok(())
}

async fn run_dismiss(json: bool, out: &mut impl Write) -> Result<()> {
    let client = require_agent("ring dismiss").await?;
    let dismissed = agent::call(client.action_ring_dismiss(context::current()))
        .await
        .map_err(|f| call_error("ring dismiss", f))?;

    if json {
        writeln!(
            out,
            "{}",
            serde_json::json!({ "ok": true, "dismissed": dismissed })
        )?;
    } else if dismissed {
        writeln!(out, "[OK] Dismissed active Actions Ring session.")?;
    } else {
        writeln!(out, "[OK] No active Actions Ring session was open.")?;
    }
    Ok(())
}

async fn run_set_enabled(
    target: Option<bool>,
    raw_device: Option<&str>,
    json: bool,
    out: &mut impl Write,
) -> Result<()> {
    let path = config_file_path()?;
    let (enabled, resolved_device) = apply_set_enabled(&path, target, raw_device)?;
    reload_running_agent_if_up().await;

    if json {
        writeln!(
            out,
            "{}",
            serde_json::json!({
                "ok": true,
                "enabled": enabled,
                "device": resolved_device,
            })
        )?;
    } else if let Some(dk) = resolved_device {
        writeln!(
            out,
            "[OK] Custom Actions Ring for {dk} is now {}.",
            if enabled { "enabled" } else { "disabled" }
        )?;
    } else {
        writeln!(
            out,
            "[OK] Shared Actions Ring is now {}.",
            if enabled { "enabled" } else { "disabled" }
        )?;
    }
    Ok(())
}

async fn run_set_hotkey(raw_chord: &str, json: bool, out: &mut impl Write) -> Result<()> {
    let path = config_file_path()?;
    let label = apply_set_hotkey(&path, raw_chord)?;
    let conflict = reload_and_check_hotkey_conflict().await;

    if json {
        writeln!(
            out,
            "{}",
            serde_json::json!({
                "ok": true,
                "shortcut": label,
                "conflict": conflict,
            })
        )?;
    } else {
        writeln!(out, "[OK] Set global Actions Ring shortcut to {label}.")?;
        if let Some(msg) = conflict {
            writeln!(out, "[WARN] {msg}")?;
        }
    }
    Ok(())
}

async fn run_clear_hotkey(json: bool, out: &mut impl Write) -> Result<()> {
    let path = config_file_path()?;
    apply_clear_hotkey(&path)?;
    reload_running_agent_if_up().await;

    if json {
        writeln!(
            out,
            "{}",
            serde_json::json!({ "ok": true, "shortcut": serde_json::Value::Null })
        )?;
    } else {
        writeln!(out, "[OK] Cleared global Actions Ring shortcut.")?;
    }
    Ok(())
}

async fn run_reset(
    raw_device: Option<&str>,
    all: bool,
    json: bool,
    out: &mut impl Write,
) -> Result<()> {
    let path = config_file_path()?;
    let resolved_device = apply_reset(&path, raw_device, all)?;
    reload_running_agent_if_up().await;

    if json {
        writeln!(
            out,
            "{}",
            serde_json::json!({
                "ok": true,
                "device": resolved_device,
                "all": all,
            })
        )?;
    } else if let Some(dk) = resolved_device {
        if all {
            writeln!(
                out,
                "[OK] Cleared custom Actions Ring override for {dk} (now using shared ring)."
            )?;
        } else {
            writeln!(
                out,
                "[OK] Reset default Actions Ring layout for {dk} to factory slots."
            )?;
        }
    } else if all {
        writeln!(
            out,
            "[OK] Reset shared Actions Ring layouts, sub-rings, per-app profiles, and settings to factory defaults."
        )?;
    } else {
        writeln!(
            out,
            "[OK] Reset shared default Actions Ring layout to factory slots."
        )?;
    }
    Ok(())
}

fn build_status_json(
    config: &Config,
    device_key: Option<String>,
    agent_connected: bool,
    hotkey_conflict: Option<String>,
) -> RingStatusJson {
    let scope = match device_key.as_deref() {
        Some(dk) if config.uses_custom_action_ring(dk) => "custom",
        _ => "shared",
    };
    let ring = config.effective_action_ring(device_key.as_deref());
    let slots = ActionRingSlot::ALL
        .into_iter()
        .map(|slot| {
            let entry = ring.default.slots.get(&slot);
            RingSlotJson {
                slot: slot_name(slot),
                number: slot.index() + 1,
                action: entry.map(|e| e.action().label()),
                custom_label: entry.and_then(|e| e.custom_label().map(str::to_owned)),
                keep_open: entry.is_some_and(openlogi_core::binding::ActionRingEntry::keep_open),
                adjust: entry.and_then(|e| e.adjust().map(describe_adjust)),
            }
        })
        .collect();

    RingStatusJson {
        enabled: ring.enabled,
        scope,
        device_key,
        agent_connected,
        global_shortcut: config
            .action_ring
            .shortcut
            .as_ref()
            .map(KeyCombo::rendered_label),
        hotkey_conflict,
        activation_mode: activation_mode_name(ring.activation_mode),
        hold_threshold_ms: ring.hold_threshold_ms,
        folder_dwell_ms: ring.folder_dwell_ms,
        size: size_name(ring.size),
        opacity_percent: ring.opacity_percent,
        timeout_seconds: ring.timeout_seconds,
        show_number_badges: ring.show_number_badges,
        haptics: ring.haptics,
        sub_ring_count: ring.sub_rings.len(),
        per_app_count: ring.per_app.len(),
        slots,
    }
}

fn apply_set_enabled(
    config_path: &Path,
    target: Option<bool>,
    raw_device: Option<&str>,
) -> Result<(bool, Option<String>)> {
    let mut edit = ConfigEdit::load(config_path).context("could not load config.toml")?;
    let resolved_device = raw_device.map(|q| resolve_device_key(edit.config(), q));
    let enabled = if let Some(ref dk) = resolved_device {
        if !edit.config().uses_custom_action_ring(dk) {
            edit.config_mut().set_use_custom_action_ring(dk, true);
        }
        let next = target.unwrap_or_else(|| !edit.config().effective_action_ring(Some(dk)).enabled);
        edit.config_mut().set_action_ring_enabled(dk, next);
        next
    } else {
        let next = target.unwrap_or_else(|| !edit.config().action_ring.enabled);
        edit.config_mut().action_ring.enabled = next;
        next
    };
    edit.commit().context("could not save config.toml")?;
    Ok((enabled, resolved_device))
}

fn apply_set_hotkey(config_path: &Path, raw_chord: &str) -> Result<String> {
    let combo = parse_and_validate_global_hotkey(raw_chord)?;
    let label = combo.rendered_label();
    let mut edit = ConfigEdit::load(config_path).context("could not load config.toml")?;
    edit.config_mut().action_ring.shortcut = Some(combo);
    edit.commit().context("could not save config.toml")?;
    Ok(label)
}

fn apply_clear_hotkey(config_path: &Path) -> Result<()> {
    let mut edit = ConfigEdit::load(config_path).context("could not load config.toml")?;
    edit.config_mut().action_ring.shortcut = None;
    edit.commit().context("could not save config.toml")?;
    Ok(())
}

fn apply_reset(
    config_path: &Path,
    raw_device: Option<&str>,
    all: bool,
) -> Result<Option<String>> {
    let mut edit = ConfigEdit::load(config_path).context("could not load config.toml")?;
    let resolved_device = raw_device.map(|q| resolve_device_key(edit.config(), q));
    if let Some(ref dk) = resolved_device {
        if all || !edit.config().uses_custom_action_ring(dk) {
            edit.config_mut().set_use_custom_action_ring(dk, false);
        } else {
            edit.config_mut().target_action_ring_mut(Some(dk)).default =
                ActionRingLayout::default();
        }
    } else if all {
        edit.config_mut().action_ring = ActionRingConfig::default();
    } else {
        edit.config_mut().action_ring.default = ActionRingLayout::default();
    }
    edit.commit().context("could not save config.toml")?;
    Ok(resolved_device)
}

fn parse_and_validate_global_hotkey(raw_chord: &str) -> Result<KeyCombo> {
    let combo: KeyCombo = raw_chord
        .trim()
        .parse()
        .map_err(|e| anyhow!("invalid keyboard shortcut {raw_chord:?}: {e}"))?;
    if combo.modifiers().is_empty() && !is_function_key_label(&combo.rendered_key()) {
        bail!(
            "global Actions Ring shortcut must include at least one modifier (Ctrl, Alt, Shift, or Win) or use F1-F24"
        );
    }
    Ok(combo)
}

fn is_function_key_label(key_label: &str) -> bool {
    key_label
        .strip_prefix('F')
        .and_then(|digits| digits.parse::<u8>().ok())
        .is_some_and(|n| (1..=24).contains(&n))
}

fn resolve_device_key(config: &Config, query: &str) -> String {
    let trimmed = query.trim();
    if config.devices.contains_key(trimmed) {
        return trimmed.to_owned();
    }
    let needle = trimmed.to_ascii_lowercase();
    let mut matches = config
        .devices
        .keys()
        .filter(|key| key.to_ascii_lowercase() == needle || key.to_ascii_lowercase().contains(&needle));
    if let Some(first) = matches.next()
        && matches.next().is_none()
    {
        return first.clone();
    }
    trimmed.to_owned()
}

const fn slot_name(slot: ActionRingSlot) -> &'static str {
    match slot {
        ActionRingSlot::Top => "Top",
        ActionRingSlot::TopRight => "TopRight",
        ActionRingSlot::Right => "Right",
        ActionRingSlot::BottomRight => "BottomRight",
        ActionRingSlot::Bottom => "Bottom",
        ActionRingSlot::BottomLeft => "BottomLeft",
        ActionRingSlot::Left => "Left",
        ActionRingSlot::TopLeft => "TopLeft",
    }
}

const fn activation_mode_name(mode: ActionRingActivationMode) -> &'static str {
    match mode {
        ActionRingActivationMode::ClickAndHold => "click_and_hold",
        ActionRingActivationMode::ClickOnly => "click_only",
        ActionRingActivationMode::HoldOnly => "hold_only",
    }
}

const fn size_name(size: ActionRingSize) -> &'static str {
    match size {
        ActionRingSize::Small => "small",
        ActionRingSize::Medium => "medium",
        ActionRingSize::Large => "large",
    }
}

fn describe_adjust(spec: &RingAdjustSpec) -> String {
    match spec {
        RingAdjustSpec::SystemVolume => "system_volume".to_owned(),
        RingAdjustSpec::DisplayBrightness => "display_brightness".to_owned(),
        RingAdjustSpec::Zoom => "zoom".to_owned(),
        RingAdjustSpec::BrowserTabs => "browser_tabs".to_owned(),
        RingAdjustSpec::VirtualDesktops => "virtual_desktops".to_owned(),
        RingAdjustSpec::ApplicationSwitcher => "application_switcher".to_owned(),
        RingAdjustSpec::MediaTrack => "media_track".to_owned(),
        RingAdjustSpec::HistoryNavigation => "history_navigation".to_owned(),
        RingAdjustSpec::BrushSize => "brush_size".to_owned(),
        RingAdjustSpec::KeyboardBacklight => "keyboard_backlight".to_owned(),
        RingAdjustSpec::MouseDpi => "mouse_dpi".to_owned(),
        RingAdjustSpec::HorizontalScroll => "horizontal_scroll".to_owned(),
        RingAdjustSpec::CustomPair {
            decrement,
            increment,
        } => format!(
            "custom({} / {})",
            decrement.action().label(),
            increment.action().label()
        ),
    }
}

fn config_file_path() -> Result<std::path::PathBuf> {
    openlogi_core::paths::config_path()
        .context("could not resolve FluentLogi configuration path")
}

fn load_disk_config() -> Result<Config> {
    let path = config_file_path()?;
    if !path.exists() {
        return Ok(Config::default());
    }
    Config::load_from_path(&path).context("could not read config.toml")
}

async fn query_agent_hotkey_state() -> (bool, Option<String>) {
    if let Ok(client) = agent::connect().await
        && let Ok(conflict) = agent::call(client.action_ring_hotkey_conflict(context::current())).await
    {
        return (true, conflict);
    }
    (false, None)
}

async fn reload_running_agent_if_up() {
    if let Ok(client) = agent::connect().await {
        let _ = agent::call(client.reload_config(context::current())).await;
    }
}

async fn reload_and_check_hotkey_conflict() -> Option<String> {
    let Ok(client) = agent::connect().await else {
        return None;
    };
    let _ = agent::call(client.reload_config(context::current())).await;
    tokio::time::sleep(Duration::from_millis(60)).await;
    agent::call(client.action_ring_hotkey_conflict(context::current()))
        .await
        .ok()
        .flatten()
}

async fn require_agent(op: &str) -> Result<AgentClient> {
    agent::connect()
        .await
        .with_context(|| format!("`fluentlogi {op}` requires a running FluentLogi agent"))
}

fn call_error(op: &str, failure: CallFailure) -> anyhow::Error {
    match failure {
        CallFailure::TimedOut => anyhow!("running agent timed out during `{op}`"),
        CallFailure::Disconnected => anyhow!("running agent disconnected during `{op}`"),
    }
}

#[cfg(test)]
mod tests {
    use clap::Parser;
    use openlogi_core::binding::{Action, RingAction};

    use super::*;
    use crate::cmd::Command;

    #[derive(Debug, Parser)]
    struct TestCli {
        #[command(subcommand)]
        command: Command,
    }

    #[test]
    fn parses_ring_cli_subcommands() {
        let status = TestCli::try_parse_from(["fluentlogi", "ring", "--json"]).unwrap();
        match status.command {
            Command::Ring(args) => {
                assert!(args.json);
                assert_eq!(args.action, None);
            }
            other => panic!("expected ring command, got {other:?}"),
        }

        let open = TestCli::try_parse_from(["fluentlogi", "ring", "open", "--device", "mx3s"])
            .unwrap();
        match open.command {
            Command::Ring(args) => {
                assert_eq!(
                    args.action,
                    Some(RingCmd::Open {
                        device: Some("mx3s".to_owned()),
                    })
                );
            }
            other => panic!("expected ring open command, got {other:?}"),
        }

        let hotkey = TestCli::try_parse_from([
            "fluentlogi",
            "ring",
            "set-hotkey",
            "Ctrl+Shift+Space",
        ])
        .unwrap();
        match hotkey.command {
            Command::Ring(args) => {
                assert_eq!(
                    args.action,
                    Some(RingCmd::SetHotkey {
                        chord: "Ctrl+Shift+Space".to_owned(),
                    })
                );
            }
            other => panic!("expected ring set-hotkey command, got {other:?}"),
        }

        let reset = TestCli::try_parse_from(["fluentlogi", "ring", "reset", "--all"]).unwrap();
        match reset.command {
            Command::Ring(args) => {
                assert_eq!(
                    args.action,
                    Some(RingCmd::Reset {
                        device: None,
                        all: true,
                    })
                );
            }
            other => panic!("expected ring reset command, got {other:?}"),
        }
    }

    #[test]
    fn set_hotkey_enable_and_reset_roundtrip_on_temp_config() {
        let dir = tempfile::tempdir().unwrap();
        let cfg_path = dir.path().join("config.toml");

        // Reject bare typing keys without modifiers.
        apply_set_hotkey(&cfg_path, "A").unwrap_err();

        // Accept function keys and modified chords.
        let fn_label = apply_set_hotkey(&cfg_path, "F13").unwrap();
        assert_eq!(fn_label, "F13");
        let chord_label = apply_set_hotkey(&cfg_path, "Alt+Shift+R").unwrap();
        assert!(!chord_label.is_empty());

        // Disable shared ring, enable custom override on one device, and inspect status JSON.
        let (shared_enabled, _) = apply_set_enabled(&cfg_path, Some(false), None).unwrap();
        assert!(!shared_enabled);
        let (dev_enabled, resolved) =
            apply_set_enabled(&cfg_path, Some(true), Some("unit:mx3s")).unwrap();
        assert!(dev_enabled);
        assert_eq!(resolved.as_deref(), Some("unit:mx3s"));

        {
            let mut edit = ConfigEdit::load(&cfg_path).unwrap();
            edit.config_mut().action_ring.default.slots.insert(
                ActionRingSlot::Top,
                openlogi_core::binding::ActionRingEntry::new(
                    RingAction::new(Action::PlayPause).unwrap(),
                ),
            );
            edit.config_mut()
                .action_ring
                .sub_rings
                .insert("media".to_owned(), ActionRingLayout::default());
            edit.commit().unwrap();
        }

        let disk = Config::load_from_path(&cfg_path).unwrap();
        let shared_status = build_status_json(&disk, None, false, None);
        assert!(!shared_status.enabled);
        assert_eq!(shared_status.scope, "shared");
        assert_eq!(shared_status.sub_ring_count, 1);
        assert!(shared_status.global_shortcut.is_some());

        let custom_status =
            build_status_json(&disk, Some("unit:mx3s".to_owned()), true, None);
        assert!(custom_status.enabled);
        assert_eq!(custom_status.scope, "custom");

        // Reset shared default layout without touching sub-rings or shortcut.
        apply_reset(&cfg_path, None, false).unwrap();
        let after_partial = Config::load_from_path(&cfg_path).unwrap();
        assert_eq!(
            after_partial.action_ring.default,
            ActionRingLayout::default()
        );
        assert_eq!(after_partial.action_ring.sub_rings.len(), 1);
        assert!(after_partial.action_ring.shortcut.is_some());

        // Clear hotkey and full reset (--all) both device override and shared ring.
        apply_clear_hotkey(&cfg_path).unwrap();
        apply_reset(&cfg_path, Some("mx3s"), true).unwrap();
        apply_reset(&cfg_path, None, true).unwrap();
        let after_full = Config::load_from_path(&cfg_path).unwrap();
        assert!(!after_full.uses_custom_action_ring("unit:mx3s"));
        assert!(after_full.action_ring.is_default());
    }
}
