//! `fluentlogi import-legacy-options` - strictly read-only local legacy
//! `Logitech Options` (`9.x` / `10.26.14`) XML profile, `DuoLink` (`MX-Shift`),
//! and hardware settings importer.

use std::path::PathBuf;

use anyhow::{Context as _, Result};
use clap::Args;
use openlogi_core::config::ConfigEdit;
use openlogi_core::legacy_options_import::{
    LegacyOptionsImportReport, scan_legacy_options_from_path,
};
use openlogi_core::system_backup::{AutoSnapshotReason, create_auto_rollback_snapshot};
use tarpc::context;

use crate::agent;

/// Arguments for `fluentlogi import-legacy-options`.
#[derive(Debug, Args)]
pub struct ImportLegacyOptionsArgs {
    /// Optional explicit path to a `Logitech Options` XML file or data directory.
    #[arg(long)]
    pub path: Option<PathBuf>,
    /// Preview discovered devices, bindings, `DuoLink` (`MX-Shift`) layers, app profiles, and settings without modifying `config.toml`.
    #[arg(long)]
    pub dry_run: bool,
    /// Overwrite colliding bindings, `DuoLink` layers, profiles, and settings instead of merging.
    #[arg(long)]
    pub overwrite: bool,
    /// Emit machine-readable JSON output.
    #[arg(long)]
    pub json: bool,
}

/// Dispatch `fluentlogi import-legacy-options`.
pub async fn run(args: ImportLegacyOptionsArgs) -> Result<()> {
    let config_path = openlogi_core::paths::config_path()
        .context("could not determine FluentLogi config path")?;
    let mut edit = ConfigEdit::load(&config_path)
        .with_context(|| format!("failed to load config at {}", config_path.display()))?;

    let plan = scan_legacy_options_from_path(args.path.as_deref(), edit.config())
        .context("failed to read local legacy Logitech Options XML configuration")?;

    if args.dry_run {
        if args.json {
            println!("{}", serde_json::to_string_pretty(&plan.report)?);
        } else {
            print_human_report(&plan.report, None, false);
        }
        return Ok(());
    }

    let _ = create_auto_rollback_snapshot(AutoSnapshotReason::PreLegacyOptionsImport);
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
    report: &LegacyOptionsImportReport,
    applied: Option<usize>,
    reloaded: bool,
) {
    match applied {
        None => println!("Logitech Options (legacy) dry-run preview:"),
        Some(n) => println!(
            "Imported {n} item(s) from legacy Logitech Options (agent reloaded: {reloaded}):"
        ),
    }
    println!(
        "  Devices: {}, Bindings: {}, DuoLink/MX-Shift bindings: {}, App profiles: {}, Device settings: {}, App settings: {}",
        report.devices.len(),
        report.total_bindings,
        report.total_duolink_bindings,
        report.total_app_profiles,
        report.total_device_settings,
        report.total_app_settings
    );
    for dev in &report.devices {
        println!(
            "  - {} ({}) -> {} [{} bindings, {} DuoLink/MX-Shift, {} settings]",
            dev.display_name,
            dev.model_id,
            dev.target_config_key,
            dev.mapped_bindings,
            dev.mapped_duolink_bindings,
            dev.mapped_settings
        );
    }
    for note in &report.skipped_notes {
        println!("  note: {note}");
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
        import: ImportLegacyOptionsArgs,
    }

    #[test]
    fn parses_import_legacy_options_flags_and_defaults() {
        let defaults = TestCli::try_parse_from(["test"]).unwrap();
        assert!(defaults.import.path.is_none());
        assert!(!defaults.import.dry_run);
        assert!(!defaults.import.overwrite);
        assert!(!defaults.import.json);

        let parsed = TestCli::try_parse_from([
            "test",
            "--path",
            "LogiOptions",
            "--dry-run",
            "--overwrite",
            "--json",
        ])
        .unwrap();
        assert_eq!(
            parsed.import.path.as_deref(),
            Some(std::path::Path::new("LogiOptions"))
        );
        assert!(parsed.import.dry_run);
        assert!(parsed.import.overwrite);
        assert!(parsed.import.json);
    }

    #[test]
    fn top_level_cli_dispatches_import_legacy_options_subcommand() {
        let cli = crate::Cli::try_parse_from([
            "fluentlogi",
            "import-legacy-options",
            "--path",
            "options.xml",
            "--dry-run",
        ])
        .unwrap();
        assert!(matches!(
            cli.cmd,
            Some(crate::cmd::Command::ImportLegacyOptions(ref args))
                if args.dry_run && args.path.as_deref() == Some(std::path::Path::new("options.xml"))
        ));
    }
}
