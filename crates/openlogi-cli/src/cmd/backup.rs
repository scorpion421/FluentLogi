//! `fluentlogi backup` - create, cryptographically inspect, selectively
//! restore, and list automatic `.fluentlogi-backup.zip` offline archives.

use std::path::PathBuf;

use anyhow::{Context as _, Result};
use clap::{Args, Subcommand};
use openlogi_core::system_backup::{
    BackupRestoreSelection, create_system_backup, inspect_system_backup,
    list_auto_rollback_snapshots, restore_system_backup,
};
use tarpc::context;

use crate::agent;

/// Arguments for `fluentlogi backup`.
#[derive(Debug, Args)]
pub struct BackupArgs {
    /// Emit machine-readable JSON output.
    #[arg(long, global = true)]
    pub json: bool,

    #[command(subcommand)]
    pub action: BackupCmd,
}

/// Subcommands under `fluentlogi backup`.
#[derive(Debug, Subcommand)]
pub enum BackupCmd {
    /// Create a full offline `.fluentlogi-backup.zip` archive.
    Create {
        /// Destination `.zip` file path.
        path: PathBuf,
    },
    /// Verify SHA-256 digests and print the manifest of a `.fluentlogi-backup.zip` archive.
    Inspect {
        /// Archive `.zip` file path to inspect.
        path: PathBuf,
    },
    /// Restore a `.fluentlogi-backup.zip` archive (creating an automatic rollback snapshot first).
    Restore {
        /// Archive `.zip` file path to restore.
        path: PathBuf,
        /// Omit Flow private identity keys and paired computer certificates (recommended on a second PC).
        #[arg(long)]
        no_flow_identity: bool,
    },
    /// List automatic pre-change rollback snapshots stored in the local `backups` folder.
    ListAuto,
}

/// Dispatch `fluentlogi backup`.
#[expect(
    clippy::too_many_lines,
    reason = "dispatches create, inspect, restore, and list-auto subcommands with human and JSON formatting"
)]
pub async fn run(args: BackupArgs) -> Result<()> {
    match args.action {
        BackupCmd::Create { path } => {
            let manifest = create_system_backup(&path)
                .with_context(|| format!("failed to create backup at {}", path.display()))?;
            if args.json {
                println!("{}", serde_json::to_string_pretty(&manifest)?);
            } else {
                println!(
                    "Created backup at {} ({} files, schema v{}, mode: {}).",
                    path.display(),
                    manifest.files.len(),
                    manifest.config_schema_version,
                    manifest.distribution_mode
                );
            }
            Ok(())
        }
        BackupCmd::Inspect { path } => {
            let manifest = inspect_system_backup(&path)
                .with_context(|| format!("failed to verify backup at {}", path.display()))?;
            if args.json {
                println!("{}", serde_json::to_string_pretty(&manifest)?);
            } else {
                println!(
                    "Verified FluentLogi backup (v{}, mode: {}, schema v{}, {} devices, {} Smart Actions, {} files):",
                    manifest.app_version,
                    manifest.distribution_mode,
                    manifest.config_schema_version,
                    manifest.device_count,
                    manifest.smart_action_count,
                    manifest.files.len()
                );
                for file in &manifest.files {
                    println!(
                        "  {} ({} bytes, sha256:{})",
                        file.path,
                        file.size_bytes,
                        &file.sha256[..12]
                    );
                }
            }
            Ok(())
        }
        BackupCmd::Restore {
            path,
            no_flow_identity,
        } => {
            let selection = BackupRestoreSelection {
                include_flow_identity: !no_flow_identity,
                ..BackupRestoreSelection::default()
            };
            let report = restore_system_backup(&path, selection, true)
                .with_context(|| format!("failed to restore backup from {}", path.display()))?;
            let reloaded = try_reload_agent().await;
            if args.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "restored_files": report.restored_files,
                        "pre_restore_snapshot": report.pre_restore_snapshot,
                        "agent_reloaded": reloaded,
                    }))?
                );
            } else {
                println!(
                    "Restored {} file(s) from {} (agent reloaded: {}).",
                    report.restored_files,
                    path.display(),
                    reloaded
                );
                if let Some(snap) = report.pre_restore_snapshot {
                    println!("Automatic rollback snapshot saved at {}", snap.display());
                }
            }
            Ok(())
        }
        BackupCmd::ListAuto => {
            let snapshots = list_auto_rollback_snapshots()
                .context("failed to list automatic rollback snapshots")?;
            if args.json {
                let items: Vec<_> = snapshots
                    .iter()
                    .map(|s| {
                        serde_json::json!({
                            "path": s.path.display().to_string(),
                            "reason": s.manifest.auto_reason,
                            "app_version": s.manifest.app_version,
                            "created_at_unix_seconds": s.manifest.created_at_unix_seconds,
                            "files": s.manifest.files.len(),
                        })
                    })
                    .collect();
                println!("{}", serde_json::to_string_pretty(&items)?);
            } else if snapshots.is_empty() {
                println!("No automatic rollback snapshots found.");
            } else {
                for snap in snapshots {
                    let reason = snap.manifest.auto_reason.map_or("Manual", |r| r.label());
                    println!(
                        "{} - {} (v{}, {} files)",
                        snap.path.display(),
                        reason,
                        snap.manifest.app_version,
                        snap.manifest.files.len()
                    );
                }
            }
            Ok(())
        }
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
        backup: BackupArgs,
    }

    #[test]
    fn parses_backup_subcommands_and_flags() {
        let create = TestCli::try_parse_from(["test", "--json", "create", "out.zip"]).unwrap();
        assert!(create.backup.json);
        assert!(matches!(create.backup.action, BackupCmd::Create { .. }));

        let restore = TestCli::try_parse_from([
            "test",
            "restore",
            "snapshot.fluentlogi-backup.zip",
            "--no-flow-identity",
        ])
        .unwrap();
        assert!(matches!(
            restore.backup.action,
            BackupCmd::Restore {
                no_flow_identity: true,
                ..
            }
        ));

        let list_auto = TestCli::try_parse_from(["test", "list-auto"]).unwrap();
        assert!(matches!(list_auto.backup.action, BackupCmd::ListAuto));
    }
}
