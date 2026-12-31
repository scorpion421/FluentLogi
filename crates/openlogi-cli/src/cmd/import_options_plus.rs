//! `fluentlogi import-options-plus` - strictly read-only local `Logi Options+`
//! SQLite3 + WAL v2 profile, Actions Ring, and Smart Actions importer.

use std::path::PathBuf;

use anyhow::{Context as _, Result};
use clap::Args;
use openlogi_core::config::ConfigEdit;
use openlogi_core::options_plus_import::scan_options_plus_from_path;
use openlogi_core::system_backup::{AutoSnapshotReason, create_auto_rollback_snapshot};
use tarpc::context;

use crate::agent;

/// Arguments for `fluentlogi import-options-plus`.
#[derive(Debug, Args)]
pub struct ImportOptionsPlusArgs {
    /// Optional explicit path to `settings.db` or a `Logi Options+` data folder.
    #[arg(long)]
    pub path: Option<PathBuf>,
    /// Preview discovered devices, bindings, app profiles, Actions Ring slots, and Smart Actions without modifying `config.toml`.
    #[arg(long)]
    pub dry_run: bool,
    /// Overwrite colliding bindings, profiles, and Smart Actions instead of merging.
    #[arg(long)]
    pub overwrite: bool,
    /// Emit machine-readable JSON output.
    #[arg(long)]
    pub json: bool,
}

/// Dispatch `fluentlogi import-options-plus`.
pub async fn run(args: ImportOptionsPlusArgs) -> Result<()> {
    let config_path = openlogi_core::paths::config_path()
        .context("could not determine FluentLogi config path")?;
    let mut edit = ConfigEdit::load(&config_path)
        .with_context(|| format!("failed to load config at {}", config_path.display()))?;

    let plan = scan_options_plus_from_path(args.path.as_deref(), edit.config())
        .context("failed to read local Logi Options+ database")?;

    if args.dry_run {
        if args.json {
            println!("{}", serde_json::to_string_pretty(&plan.report)?);
        } else {
            print_human_report(&plan.report, None, false);
        }
        return Ok(());
    }

    let _ = create_auto_rollback_snapshot(AutoSnapshotReason::PreOptionsPlusImport);
    let applied = plan.apply_to_config(edit.config_mut(), args.overwrite);
    edit.commit()
        .with_context(|| format!("failed to save updated config at {}", config_path.display()))?;
    let reloaded = try_reload_agent().await;

    if args.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "applied_items": applied,
                "overwrite": args.overwrite,
                "agent_reloaded": reloaded,
                "report": plan.report,
            }))?
        );
    } else {
        print_human_report(&plan.report, Some(applied), reloaded);
    }
    Ok(())
}

fn print_human_report(
    report: &openlogi_core::options_plus_import::OptionsPlusImportReport,
    applied: Option<usize>,
    reloaded: bool,
) {
    match applied {
        None => println!(
            "Logi Options+ dry-run preview (source schema v{}):",
            report.source_schema_version
        ),
        Some(n) => {
            println!("Imported {n} item(s) from Logi Options+ (agent reloaded: {reloaded}):");
        }
    }
    println!(
        "  Devices: {}, Bindings: {}, App profiles: {}, Actions Ring slots: {}, Smart Actions: {}, Device settings: {}",
        report.devices.len(),
        report.total_bindings,
        report.total_app_profiles,
        report.total_action_ring_slots,
        report.total_smart_actions,
        report.total_device_settings
    );
    for dev in &report.devices {
        println!(
            "  - {} ({}) -> {} [{} bindings, {} settings]",
            dev.display_name,
            dev.slot_prefix,
            dev.target_config_key,
            dev.mapped_bindings,
            dev.mapped_settings
        );
    }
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
    use clap::Parser;

    use super::*;

    #[derive(Debug, Parser)]
    struct TestCli {
        #[command(flatten)]
        import: ImportOptionsPlusArgs,
    }

    #[test]
    fn parses_import_options_plus_flags() {
        let parsed = TestCli::try_parse_from([
            "test",
            "--path",
            "settings.db",
            "--dry-run",
            "--overwrite",
            "--json",
        ])
        .unwrap();
        assert_eq!(
            parsed.import.path.as_deref(),
            Some(std::path::Path::new("settings.db"))
        );
        assert!(parsed.import.dry_run);
        assert!(parsed.import.overwrite);
        assert!(parsed.import.json);
    }
}
