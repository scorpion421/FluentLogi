//! `fluentlogi flow` - inspect and control cross-machine Flow 2.0 from the CLI.

use std::io::{self, Write};

use anyhow::{Context as _, Result, anyhow, bail};
use clap::{Args, Subcommand};
use openlogi_core::config::{Config, ConfigEdit, FlowConfig, FlowPeerName};
use openlogi_ipc::{AgentClient, FlowLinkState};
use serde::Serialize;
use tarpc::context;

use crate::agent::{self, CallFailure};

/// Arguments for `fluentlogi flow`.
#[derive(Debug, Args)]
pub struct FlowArgs {
    /// Emit machine-readable JSON output.
    #[arg(long, global = true)]
    pub json: bool,

    #[command(subcommand)]
    pub action: Option<FlowCmd>,
}

/// Subcommands under `fluentlogi flow`.
#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum FlowCmd {
    /// Print Flow enablement, paired peers, link states, and transfer progress.
    Status,
    /// Enable Flow in `config.toml` and reload the running agent.
    Enable,
    /// Disable Flow in `config.toml` and reload the running agent.
    Disable,
    /// Toggle Flow on or off in `config.toml` and reload the running agent.
    Toggle,
    /// List paired Flow computers with their link state, platform, and WoL MAC.
    Peers,
    /// Trigger an immediate software Flow handoff to a paired computer.
    Switch {
        /// Paired Flow computer name.
        peer: String,
    },
    /// Broadcast IEEE 802.3 Wake-on-LAN magic packets to wake a paired computer.
    Wake {
        /// Paired Flow computer name.
        peer: String,
    },
    /// Auto-detect Easy-Switch device channels across `0x1814` / `0x1815` and connected peers.
    AutoChannels,
    /// Reset `[flow]` settings to factory defaults (preserving paired computer keys unless `--forget-peers` is passed).
    Reset {
        /// Also remove all paired Flow computer identities and topology entries.
        #[arg(long)]
        forget_peers: bool,
    },
}

#[derive(Serialize)]
struct FlowStatusJson {
    enabled: bool,
    agent_connected: bool,
    receive_directory: String,
    peers: Vec<FlowPeerJson>,
}

#[derive(Serialize)]
struct FlowPeerJson {
    name: String,
    state: &'static str,
    machine_name: Option<String>,
    platform: String,
    mac_address: Option<String>,
    kvm_active: bool,
}

/// Dispatch `fluentlogi flow`.
pub async fn run(args: FlowArgs) -> Result<()> {
    let cmd = args.action.unwrap_or(FlowCmd::Status);
    let mut stdout = io::stdout();
    match cmd {
        FlowCmd::Status => run_status(args.json, &mut stdout).await,
        FlowCmd::Peers => run_peers(args.json, &mut stdout).await,
        FlowCmd::Enable => run_set_enabled(Some(true), args.json, &mut stdout).await,
        FlowCmd::Disable => run_set_enabled(Some(false), args.json, &mut stdout).await,
        FlowCmd::Toggle => run_set_enabled(None, args.json, &mut stdout).await,
        FlowCmd::Switch { peer } => run_switch(&peer, args.json, &mut stdout).await,
        FlowCmd::Wake { peer } => run_wake(&peer, args.json, &mut stdout).await,
        FlowCmd::AutoChannels => run_auto_channels(args.json, &mut stdout).await,
        FlowCmd::Reset { forget_peers } => run_reset(forget_peers, args.json, &mut stdout).await,
    }
}

async fn run_status(json: bool, out: &mut impl Write) -> Result<()> {
    let config = load_disk_config()?;
    let recv_dir =
        openlogi_core::paths::resolve_flow_receive_dir(config.flow.receive_directory.as_deref())
            .map(|p| p.display().to_string())
            .unwrap_or_default();

    let (agent_connected, peers) = collect_peer_rows(&config).await;
    if json {
        let payload = FlowStatusJson {
            enabled: config.flow.enabled,
            agent_connected,
            receive_directory: recv_dir,
            peers,
        };
        writeln!(out, "{}", serde_json::to_string_pretty(&payload)?)?;
        return Ok(());
    }

    writeln!(
        out,
        "Flow: {} (agent: {})",
        if config.flow.enabled {
            "enabled"
        } else {
            "disabled"
        },
        if agent_connected {
            "connected"
        } else {
            "offline"
        }
    )?;
    writeln!(out, "Receive folder: {recv_dir}")?;
    if peers.is_empty() {
        writeln!(out, "Peers: none paired")?;
    } else {
        writeln!(out, "Peers ({}):", peers.len())?;
        for peer in peers {
            let mac = peer.mac_address.as_deref().unwrap_or("-");
            let kvm = if peer.kvm_active { " [KVM]" } else { "" };
            writeln!(
                out,
                "  - {} ({}, platform: {}, MAC: {mac}){kvm}",
                peer.name, peer.state, peer.platform
            )?;
        }
    }
    Ok(())
}

async fn run_peers(json: bool, out: &mut impl Write) -> Result<()> {
    let config = load_disk_config()?;
    let (_, peers) = collect_peer_rows(&config).await;
    if json {
        writeln!(out, "{}", serde_json::to_string_pretty(&peers)?)?;
        return Ok(());
    }
    if peers.is_empty() {
        writeln!(out, "No Flow computers paired.")?;
        return Ok(());
    }
    for peer in peers {
        let mac = peer.mac_address.as_deref().unwrap_or("-");
        writeln!(
            out,
            "{}\t{}\t{}\t{}",
            peer.name, peer.state, peer.platform, mac
        )?;
    }
    Ok(())
}

async fn collect_peer_rows(config: &Config) -> (bool, Vec<FlowPeerJson>) {
    if let Ok(client) = agent::connect().await
        && let Ok(snap) = agent::snapshot(&client).await
    {
        let rows = snap
            .flow
            .peers
            .into_iter()
            .map(|p| FlowPeerJson {
                name: p.name.as_str().to_owned(),
                state: match p.state {
                    FlowLinkState::Connected => "connected",
                    FlowLinkState::Degraded => "unstable",
                    FlowLinkState::Lost => "offline",
                },
                machine_name: p.machine_name,
                platform: format!("{:?}", p.platform).to_lowercase(),
                mac_address: p.mac_address,
                kvm_active: p.kvm_active,
            })
            .collect();
        return (true, rows);
    }
    let rows = config
        .flow
        .peers()
        .iter()
        .map(|p| FlowPeerJson {
            name: p.name.as_str().to_owned(),
            state: "offline",
            machine_name: None,
            platform: "unknown".to_owned(),
            mac_address: p.mac_address.clone(),
            kvm_active: false,
        })
        .collect();
    (false, rows)
}

async fn run_set_enabled(target: Option<bool>, json: bool, out: &mut impl Write) -> Result<()> {
    let path = openlogi_core::paths::config_path()
        .context("could not resolve FluentLogi configuration path")?;
    let mut edit = ConfigEdit::load(&path).context("could not load config.toml")?;
    let enabled = target.unwrap_or_else(|| !edit.config().flow.enabled);
    edit.config_mut().flow.enabled = enabled;
    edit.commit().context("could not save config.toml")?;
    reload_running_agent_if_up().await;

    if json {
        writeln!(
            out,
            "{}",
            serde_json::json!({ "ok": true, "enabled": enabled })
        )?;
    } else {
        writeln!(
            out,
            "[OK] Flow is now {}.",
            if enabled { "enabled" } else { "disabled" }
        )?;
    }
    Ok(())
}

async fn run_switch(raw_peer: &str, json: bool, out: &mut impl Write) -> Result<()> {
    let peer = parse_peer_name(raw_peer)?;
    let client = require_agent("flow switch").await?;
    agent::call(client.flow_switch_to_peer(context::current(), peer.clone()))
        .await
        .map_err(|f| call_error("flow switch", f))?
        .map_err(|e| anyhow!("{e}"))?;
    if json {
        writeln!(
            out,
            "{}",
            serde_json::json!({ "ok": true, "peer": peer.as_str() })
        )?;
    } else {
        writeln!(out, "[OK] Triggered Flow switch to {}.", peer.as_str())?;
    }
    Ok(())
}

async fn run_wake(raw_peer: &str, json: bool, out: &mut impl Write) -> Result<()> {
    let peer = parse_peer_name(raw_peer)?;
    let client = require_agent("flow wake").await?;
    let sent = agent::call(client.flow_wake_peer(context::current(), peer.clone()))
        .await
        .map_err(|f| call_error("flow wake", f))?
        .map_err(|e| anyhow!("{e}"))?;
    if json {
        writeln!(
            out,
            "{}",
            serde_json::json!({ "ok": true, "peer": peer.as_str(), "packets_sent": sent })
        )?;
    } else {
        writeln!(
            out,
            "[OK] Sent {sent} Wake-on-LAN magic packet(s) to {}.",
            peer.as_str()
        )?;
    }
    Ok(())
}

async fn run_auto_channels(json: bool, out: &mut impl Write) -> Result<()> {
    let client = require_agent("flow auto-channels").await?;
    let updated = agent::call(client.flow_auto_detect_channels(context::current()))
        .await
        .map_err(|f| call_error("flow auto-channels", f))?
        .map_err(|e| anyhow!("{e}"))?;
    if json {
        writeln!(
            out,
            "{}",
            serde_json::json!({ "ok": true, "updated_channels": updated })
        )?;
    } else {
        writeln!(
            out,
            "[OK] Auto-detected and updated {updated} Easy-Switch channel mapping(s)."
        )?;
    }
    Ok(())
}

async fn run_reset(forget_peers: bool, json: bool, out: &mut impl Write) -> Result<()> {
    let path = openlogi_core::paths::config_path()
        .context("could not resolve FluentLogi configuration path")?;
    let mut edit = ConfigEdit::load(&path).context("could not load config.toml")?;
    if forget_peers {
        edit.config_mut().flow = FlowConfig::default();
    } else {
        let existing = edit.config().flow.clone().into_parts();
        let mut fresh = FlowConfig::default().into_parts();
        fresh.enabled = existing.enabled;
        fresh.peers = existing.peers;
        fresh.layout = existing.layout;
        fresh.topology = existing.topology;
        fresh.topology_revision = existing.topology_revision;
        fresh.devices = existing.devices;
        edit.config_mut().flow =
            FlowConfig::try_from(fresh).context("could not rebuild Flow configuration")?;
    }
    edit.commit().context("could not save config.toml")?;
    reload_running_agent_if_up().await;

    if json {
        writeln!(
            out,
            "{}",
            serde_json::json!({ "ok": true, "forgot_peers": forget_peers })
        )?;
    } else if forget_peers {
        writeln!(
            out,
            "[OK] Reset all Flow settings and removed paired computers."
        )?;
    } else {
        writeln!(
            out,
            "[OK] Reset Flow guard, keyboard, and transfer settings to defaults (paired computers preserved)."
        )?;
    }
    Ok(())
}

fn load_disk_config() -> Result<Config> {
    let path = openlogi_core::paths::config_path()
        .context("could not resolve FluentLogi configuration path")?;
    if !path.exists() {
        return Ok(Config::default());
    }
    Config::load_from_path(&path).context("could not read config.toml")
}

async fn reload_running_agent_if_up() {
    if let Ok(client) = agent::connect().await {
        let _ = agent::call(client.reload_config(context::current())).await;
    }
}

async fn require_agent(op: &str) -> Result<AgentClient> {
    agent::connect()
        .await
        .with_context(|| format!("`fluentlogi {op}` requires a running FluentLogi agent"))
}

fn parse_peer_name(raw: &str) -> Result<FlowPeerName> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        bail!("peer name must not be empty");
    }
    FlowPeerName::new(trimmed).map_err(|e| anyhow!("invalid Flow peer name {trimmed:?}: {e}"))
}

fn call_error(op: &str, failure: CallFailure) -> anyhow::Error {
    match failure {
        CallFailure::TimedOut => anyhow!("running agent timed out during `{op}`"),
        CallFailure::Disconnected => anyhow!("running agent disconnected during `{op}`"),
    }
}
