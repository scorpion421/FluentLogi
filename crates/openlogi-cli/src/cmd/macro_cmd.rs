//! `fluentlogi macro` - list, run, stop, export, and import Smart Actions 2.0
//! workflows (including cross-platform `Logi Options+` macro JSON).

use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, anyhow, bail};
use atomic_write_file::AtomicWriteFile;
use clap::{Args, Subcommand};
use openlogi_core::config::{
    ConfigEdit, SMART_ACTION_BUNDLE_VERSION, SmartActionBundle, sanitize_smart_action_id,
};
use serde::Serialize;
use tarpc::context;

use crate::agent;

/// Arguments for `fluentlogi macro`.
#[derive(Debug, Args)]
pub struct MacroArgs {
    /// Emit machine-readable JSON output.
    #[arg(long, global = true)]
    pub json: bool,

    #[command(subcommand)]
    pub action: MacroCmd,
}

/// Subcommands under `fluentlogi macro`.
#[derive(Debug, Subcommand)]
pub enum MacroCmd {
    /// List configured Smart Actions, trigger counts, and live execution status.
    List,
    /// Execute a Smart Action by ID through the running background agent.
    Run {
        /// Identifier of the Smart Action to trigger.
        id: String,
    },
    /// Stop all currently executing Smart Actions (`WhileHeld`, `ToggleLoop`, sequences).
    Stop,
    /// Export Smart Actions to a `.toml` or `.json` bundle.
    Export {
        /// Destination `.toml` or `.json` file path.
        path: PathBuf,
        /// Export only the Smart Action with this ID.
        #[arg(long)]
        id: Option<String>,
    },
    /// Import a `.toml`, `.json`, or `Logi Options+` macro JSON file into `config.toml`.
    Import {
        /// Source `.toml` or `.json` file path.
        path: PathBuf,
        /// Overwrite existing Smart Actions when IDs collide.
        #[arg(long)]
        overwrite: bool,
    },
}

#[derive(Debug, Serialize)]
struct MacroListRow {
    id: String,
    name: String,
    enabled: bool,
    steps: usize,
    triggers: usize,
    running: bool,
    hotkey_conflict: Option<String>,
}

/// Dispatch `fluentlogi macro`.
pub async fn run(args: MacroArgs) -> Result<()> {
    let config_path = openlogi_core::paths::config_path()
        .context("could not determine FluentLogi config path")?;
    match args.action {
        MacroCmd::List => run_list(&config_path, args.json).await,
        MacroCmd::Run { id } => run_trigger(&id, args.json).await,
        MacroCmd::Stop => run_stop(args.json).await,
        MacroCmd::Export { path, id } => {
            let count = export_macros(&config_path, &path, id.as_deref())?;
            if args.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "exported": count,
                        "path": path.display().to_string(),
                    }))?
                );
            } else {
                println!("Exported {count} Smart Action(s) to {}", path.display());
            }
            Ok(())
        }
        MacroCmd::Import { path, overwrite } => {
            let count = import_macros(&config_path, &path, overwrite)?;
            let reloaded = try_reload_agent().await;
            if args.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "imported": count,
                        "agent_reloaded": reloaded,
                    }))?
                );
            } else if reloaded {
                println!("Imported {count} Smart Action(s) and reloaded the running agent.");
            } else {
                println!(
                    "Imported {count} Smart Action(s) into {}.",
                    config_path.display()
                );
            }
            Ok(())
        }
    }
}

async fn run_list(config_path: &Path, json: bool) -> Result<()> {
    let edit = ConfigEdit::load(config_path)
        .with_context(|| format!("failed to load config at {}", config_path.display()))?;
    let runtime_status = if let Ok(client) = agent::connect().await {
        agent::call(client.smart_action_status(context::current()))
            .await
            .ok()
            .unwrap_or_default()
    } else {
        openlogi_ipc::SmartActionRuntimeStatus::default()
    };

    let rows: Vec<MacroListRow> = edit
        .config()
        .smart_actions
        .values()
        .map(|sa| MacroListRow {
            id: sa.id.clone(),
            name: sa.name.clone(),
            enabled: sa.enabled,
            steps: sa.steps.len(),
            triggers: sa.triggers.len(),
            running: runtime_status.running_ids.contains(&sa.id),
            hotkey_conflict: runtime_status.hotkey_conflicts.get(&sa.id).cloned(),
        })
        .collect();

    if json {
        println!("{}", serde_json::to_string_pretty(&rows)?);
        return Ok(());
    }

    if rows.is_empty() {
        println!("No Smart Actions configured.");
        return Ok(());
    }
    for row in rows {
        let state = if row.running {
            "RUNNING"
        } else if row.enabled {
            "enabled"
        } else {
            "disabled"
        };
        println!(
            "{} ({}) - {} [{} steps, {} triggers]",
            row.id, row.name, state, row.steps, row.triggers
        );
    }
    Ok(())
}

fn format_call_failure(failure: agent::CallFailure, op: &str) -> anyhow::Error {
    match failure {
        agent::CallFailure::TimedOut => anyhow!("the running agent timed out during {op}"),
        agent::CallFailure::Disconnected => anyhow!("the running agent disconnected during {op}"),
    }
}

async fn run_trigger(id: &str, json: bool) -> Result<()> {
    let client = agent::connect()
        .await
        .context("running background agent is required to execute a Smart Action")?;
    match agent::call(client.run_smart_action(context::current(), id.to_owned()))
        .await
        .map_err(|f| format_call_failure(f, "run_smart_action"))?
    {
        Ok(()) => {
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "started": true,
                        "id": id,
                    }))?
                );
            } else {
                println!("Triggered Smart Action '{id}'.");
            }
            Ok(())
        }
        Err(err) => bail!("{err}"),
    }
}

async fn run_stop(json: bool) -> Result<()> {
    let client = agent::connect()
        .await
        .context("running background agent is required to stop Smart Actions")?;
    let stopped = agent::call(client.stop_smart_actions(context::current()))
        .await
        .map_err(|f| format_call_failure(f, "stop_smart_actions"))?;
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({ "stopped": stopped }))?
        );
    } else {
        println!("Stopped {stopped} active Smart Action(s).");
    }
    Ok(())
}

pub(crate) fn export_macros(
    config_path: &Path,
    output_path: &Path,
    only_id: Option<&str>,
) -> Result<usize> {
    let edit = ConfigEdit::load(config_path)
        .with_context(|| format!("failed to load config at {}", config_path.display()))?;
    let smart_actions: BTreeMap<_, _> = match only_id {
        Some(id) => {
            let item = edit
                .config()
                .smart_actions
                .get(id)
                .cloned()
                .with_context(|| format!("Smart Action '{id}' not found"))?;
            BTreeMap::from([(id.to_owned(), item)])
        }
        None => edit.config().smart_actions.clone(),
    };
    let count = smart_actions.len();
    let bundle = SmartActionBundle {
        bundle_version: SMART_ACTION_BUNDLE_VERSION,
        smart_actions,
    };
    let is_json = output_path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("json"));
    let body = if is_json {
        bundle.to_json()?
    } else {
        bundle.to_toml()?
    };
    write_atomic(output_path, body.as_bytes())?;
    Ok(count)
}

pub(crate) fn import_macros(
    config_path: &Path,
    input_path: &Path,
    overwrite: bool,
) -> Result<usize> {
    let raw = std::fs::read_to_string(input_path)
        .with_context(|| format!("failed to read {}", input_path.display()))?;
    let bundle = SmartActionBundle::parse_auto(&raw, !cfg!(target_os = "macos"))
        .with_context(|| format!("failed to parse Smart Actions at {}", input_path.display()))?;
    let mut edit = ConfigEdit::load(config_path)
        .with_context(|| format!("failed to load config at {}", config_path.display()))?;
    let mut count = 0usize;
    for mut item in bundle.smart_actions.into_values() {
        item.repeat_mode = item.repeat_mode.clamped();
        let slug = sanitize_smart_action_id(&item.id);
        let base = if slug.is_empty() {
            let from_name = sanitize_smart_action_id(&item.name);
            if from_name.is_empty() {
                "smart-action".to_owned()
            } else {
                from_name
            }
        } else {
            slug
        };
        if !overwrite && edit.config().smart_actions.contains_key(&base) {
            let mut n = 2usize;
            loop {
                let cand = format!("{base}-{n}");
                if !edit.config().smart_actions.contains_key(&cand) {
                    item.id = cand;
                    break;
                }
                n += 1;
            }
        } else {
            item.id = base;
        }
        edit.config_mut()
            .smart_actions
            .insert(item.id.clone(), item);
        count += 1;
    }
    edit.commit()
        .with_context(|| format!("failed to save {}", config_path.display()))?;
    Ok(count)
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    let mut file = AtomicWriteFile::open(path)?;
    file.write_all(bytes)?;
    file.commit()?;
    Ok(())
}

async fn try_reload_agent() -> bool {
    let Ok(client) = agent::connect().await else {
        return false;
    };
    matches!(
        agent::call(client.reload_config(context::current())).await,
        Ok(Ok(()))
    )
}

#[cfg(test)]
mod tests {
    use openlogi_core::binding::WorkflowStep;
    use openlogi_core::config::{SmartAction, SmartActionCategory, SmartActionRepeatMode};

    use super::*;

    #[test]
    fn cli_macro_export_and_import_roundtrips_toml_and_json() {
        let dir = tempfile::tempdir().unwrap();
        let src_cfg = dir.path().join("src.toml");
        let dst_cfg = dir.path().join("dst.toml");
        let json_out = dir.path().join("macros.json");

        {
            let mut edit = ConfigEdit::load(&src_cfg).unwrap();
            edit.config_mut().smart_actions.insert(
                "hello-macro".into(),
                SmartAction {
                    id: "hello-macro".into(),
                    name: "Hello".into(),
                    description: None,
                    icon: None,
                    enabled: true,
                    category: SmartActionCategory::General,
                    triggers: Vec::new(),
                    repeat_mode: SmartActionRepeatMode::Once,
                    steps: vec![WorkflowStep::TypeText("Hello".into())],
                },
            );
            edit.commit().unwrap();
        }

        assert_eq!(export_macros(&src_cfg, &json_out, None).unwrap(), 1);
        assert_eq!(import_macros(&dst_cfg, &json_out, false).unwrap(), 1);
        let loaded = ConfigEdit::load(&dst_cfg).unwrap();
        assert!(loaded.config().smart_actions.contains_key("hello-macro"));
    }
}
