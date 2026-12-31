//! Export and import portable per-application profile bundles (`TOML` / `JSON`).

use std::io::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use atomic_write_file::AtomicWriteFile;
use clap::{Args, Subcommand};
use openlogi_core::config::{ConfigEdit, ProfileBundle};
use tarpc::context;

use crate::agent;

/// Subcommands under `openlogi profile`.
#[derive(Debug, Subcommand)]
pub enum ProfileCmd {
    /// Export per-application profiles to TOML or JSON.
    Export(ExportArgs),
    /// Import a TOML or JSON profile bundle into `config.toml`.
    Import(ImportArgs),
}

/// Arguments for `openlogi profile export`.
#[derive(Debug, Args)]
pub struct ExportArgs {
    /// Export only profiles matching this application key.
    #[arg(long)]
    pub app: Option<String>,
    /// Emit JSON instead of the default TOML format.
    #[arg(long)]
    pub json: bool,
    /// Write the bundle to a file instead of standard output.
    #[arg(long, short = 'o')]
    pub output: Option<PathBuf>,
}

/// Arguments for `openlogi profile import`.
#[derive(Debug, Args)]
pub struct ImportArgs {
    /// Path to a `.toml` or `.json` profile bundle.
    pub path: PathBuf,
    /// Overwrite existing per-application profiles when keys collide.
    #[arg(long)]
    pub overwrite: bool,
}

impl ProfileCmd {
    /// Execute the requested profile subcommand.
    pub async fn run(self) -> Result<()> {
        let config_path = openlogi_core::paths::config_path()
            .context("could not determine OpenLogi config path")?;
        match self {
            Self::Export(args) => {
                let rendered = export_from_config(&config_path, args.app.as_deref(), args.json)?;
                if let Some(output) = args.output {
                    write_atomic(&output, rendered.as_bytes())?;
                    println!("Exported profiles to {}", output.display());
                } else {
                    let mut stdout = std::io::stdout().lock();
                    stdout
                        .write_all(rendered.as_bytes())
                        .context("failed to write exported bundle to stdout")?;
                    if !rendered.ends_with('\n') {
                        writeln!(stdout).context("failed to write trailing newline")?;
                    }
                }
                Ok(())
            }
            Self::Import(args) => {
                let imported = import_into_config(&config_path, &args.path, args.overwrite)?;
                let reloaded = try_reload_agent().await;
                if reloaded {
                    println!("Imported {imported} profile(s) and reloaded the running agent.");
                } else {
                    println!(
                        "Imported {imported} profile(s) into {} (agent offline; changes apply on next start).",
                        config_path.display()
                    );
                }
                Ok(())
            }
        }
    }
}

/// Load `config_path` and serialize its per-application profiles as TOML or JSON.
pub(crate) fn export_from_config(
    config_path: &Path,
    app_filter: Option<&str>,
    as_json: bool,
) -> Result<String> {
    let edit = ConfigEdit::load(config_path)
        .with_context(|| format!("failed to load config at {}", config_path.display()))?;
    let bundle = edit.config().export_profile_bundle(app_filter);
    if as_json {
        bundle
            .to_json()
            .context("failed to serialize profile bundle as JSON")
    } else {
        bundle
            .to_toml()
            .context("failed to serialize profile bundle as TOML")
    }
}

/// Read `bundle_path`, merge its profiles into `config_path`, and commit atomically.
pub(crate) fn import_into_config(
    config_path: &Path,
    bundle_path: &Path,
    overwrite: bool,
) -> Result<usize> {
    let raw = std::fs::read_to_string(bundle_path)
        .with_context(|| format!("failed to read profile bundle at {}", bundle_path.display()))?;
    let bundle = ProfileBundle::parse_auto(&raw).with_context(|| {
        format!(
            "failed to parse profile bundle at {}",
            bundle_path.display()
        )
    })?;
    let mut edit = ConfigEdit::load(config_path)
        .with_context(|| format!("failed to load config at {}", config_path.display()))?;
    let imported = edit.config_mut().import_profile_bundle(&bundle, overwrite);
    edit.commit()
        .with_context(|| format!("failed to save updated config at {}", config_path.display()))?;
    Ok(imported)
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("failed to create directory {}", parent.display()))?;
    }
    let mut file = AtomicWriteFile::open(path)
        .with_context(|| format!("failed to open {} for atomic write", path.display()))?;
    file.write_all(bytes)
        .with_context(|| format!("failed to write {}", path.display()))?;
    file.commit()
        .with_context(|| format!("failed to commit {}", path.display()))?;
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
    use clap::Parser;
    use openlogi_core::binding::{Action, Binding, ButtonId};
    use openlogi_core::config::ConfigEdit;
    use openlogi_core::hid::Dpi;

    use super::*;
    use crate::cmd::Command;

    #[derive(Debug, Parser)]
    struct TestCli {
        #[command(subcommand)]
        command: Command,
    }

    #[test]
    fn parses_export_and_import_cli_arguments() {
        let export = TestCli::try_parse_from([
            "openlogi",
            "profile",
            "export",
            "--app",
            "code.exe",
            "--json",
            "--output",
            "bundle.json",
        ])
        .unwrap();
        match export.command {
            Command::Profile(ProfileCmd::Export(args)) => {
                assert_eq!(args.app.as_deref(), Some("code.exe"));
                assert!(args.json);
                assert_eq!(args.output, Some(PathBuf::from("bundle.json")));
            }
            other => panic!("expected profile export command, got {other:?}"),
        }

        let import = TestCli::try_parse_from([
            "openlogi",
            "profile",
            "import",
            "bundle.toml",
            "--overwrite",
        ])
        .unwrap();
        match import.command {
            Command::Profile(ProfileCmd::Import(args)) => {
                assert_eq!(args.path, PathBuf::from("bundle.toml"));
                assert!(args.overwrite);
            }
            other => panic!("expected profile import command, got {other:?}"),
        }
    }

    #[test]
    fn toml_and_json_roundtrip_respects_app_filter_and_overwrite() {
        let dir = tempfile::tempdir().unwrap();
        let source_cfg = dir.path().join("source.toml");
        let target_cfg = dir.path().join("target.toml");
        let toml_bundle = dir.path().join("profiles.toml");
        let json_bundle = dir.path().join("profiles.json");

        {
            let mut edit = ConfigEdit::load(&source_cfg).unwrap();
            edit.config_mut().set_per_app_binding(
                "unit:11111111",
                "code.exe",
                ButtonId::Back,
                Some(Action::Copy),
            );
            edit.config_mut()
                .set_per_app_dpi("unit:11111111", "code.exe", Some(Dpi::new(2400)));
            edit.config_mut().set_per_app_binding(
                "unit:11111111",
                "firefox.exe",
                ButtonId::Forward,
                Some(Action::Paste),
            );
            edit.commit().unwrap();
        }

        // Export only code.exe as TOML and import into target config.
        let toml_text = export_from_config(&source_cfg, Some("code.exe"), false).unwrap();
        write_atomic(&toml_bundle, toml_text.as_bytes()).unwrap();
        let imported = import_into_config(&target_cfg, &toml_bundle, false).unwrap();
        assert_eq!(imported, 2);

        {
            let loaded = ConfigEdit::load(&target_cfg).unwrap();
            let device = loaded.config().devices.get("unit:11111111").unwrap();
            assert_eq!(
                device
                    .per_app_bindings
                    .get("code.exe")
                    .and_then(|map| map.get(&ButtonId::Back)),
                Some(&Binding::Single(Action::Copy))
            );
            assert_eq!(device.per_app_dpi.get("code.exe"), Some(&Dpi::new(2400)));
            assert!(!device.per_app_bindings.contains_key("firefox.exe"));
        }

        // Export all apps as JSON after changing code.exe DPI to 3200.
        {
            let mut edit = ConfigEdit::load(&source_cfg).unwrap();
            edit.config_mut()
                .set_per_app_dpi("unit:11111111", "code.exe", Some(Dpi::new(3200)));
            edit.commit().unwrap();
        }
        let json_text = export_from_config(&source_cfg, None, true).unwrap();
        write_atomic(&json_bundle, json_text.as_bytes()).unwrap();

        // Without --overwrite, existing code.exe keeps 2400 while firefox.exe is added.
        let imported_no_overwrite = import_into_config(&target_cfg, &json_bundle, false).unwrap();
        assert_eq!(imported_no_overwrite, 1);
        {
            let loaded = ConfigEdit::load(&target_cfg).unwrap();
            let device = loaded.config().devices.get("unit:11111111").unwrap();
            assert_eq!(device.per_app_dpi.get("code.exe"), Some(&Dpi::new(2400)));
            assert!(device.per_app_bindings.contains_key("firefox.exe"));
        }

        // With --overwrite, code.exe updates to 3200 (2 code.exe entries + 1 firefox.exe entry).
        let imported_overwrite = import_into_config(&target_cfg, &json_bundle, true).unwrap();
        assert_eq!(imported_overwrite, 3);
        {
            let loaded = ConfigEdit::load(&target_cfg).unwrap();
            let device = loaded.config().devices.get("unit:11111111").unwrap();
            assert_eq!(device.per_app_dpi.get("code.exe"), Some(&Dpi::new(3200)));
        }
    }
}
