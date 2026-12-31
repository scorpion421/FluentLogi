use std::process::ExitCode;

use anyhow::Result;
use clap::Subcommand;

pub mod api;
pub mod assets;
pub mod backlight;
pub mod backup;
pub mod camera;
pub mod diag;
pub mod firmware;
pub mod fixture;
pub mod flow;
pub mod hardware_reset;
pub mod import_legacy_options;
pub mod import_options_plus;
#[cfg(target_os = "macos")]
mod input_monitoring;
pub mod light;
pub mod list;
pub mod macro_cmd;
pub mod panic_reset;
pub mod profile;
pub mod ring;
pub mod snapshot;

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Versioned JSON automation through the running agent (no hardware fallback).
    Api(api::ApiArgs),
    /// List connected Logitech HID++ devices.
    List(list::ListArgs),
    /// Read or persistently set the keyboard backlight (HID++ 0x1982).
    Backlight(backlight::BacklightArgs),
    /// Capture one frame from a Logitech webcam to a PNG.
    Snapshot(snapshot::SnapshotArgs),
    /// Read or write device-level UVC image controls on a webcam.
    Camera(camera::CameraArgs),
    /// Manage assets fetched from OpenLogi's asset mirrors.
    #[command(subcommand)]
    Assets(assets::AssetsCmd),
    /// Real-device round-trip smoke tests against the HID++ write path.
    #[command(subcommand)]
    Diag(diag::DiagCmd),
    /// Record and validate privacy-safe device fixtures.
    #[command(subcommand)]
    Fixture(fixture::FixtureCmd),
    /// Inspect and control standalone Logitech lights.
    #[command(subcommand)]
    Light(light::LightCmd),
    /// Export and import portable per-application profile bundles.
    #[command(subcommand)]
    Profile(profile::ProfileCmd),
    /// Inspect and control cross-machine Flow 2.0 peers, handoff, channels, and Wake-on-LAN.
    Flow(flow::FlowArgs),
    /// Inspect, open, dismiss, and configure Actions Ring 2.0 layouts and global shortcuts.
    Ring(ring::RingArgs),
    /// List, execute, stop, export, and import Smart Actions 2.0 workflows.
    Macro(macro_cmd::MacroArgs),
    /// Create, verify, selectively restore, and list offline `.fluentlogi-backup.zip` archives.
    Backup(backup::BackupArgs),
    /// Read-only local `Logi Options+` SQLite3 + WAL profile, Actions Ring, and Smart Actions importer.
    ImportOptionsPlus(import_options_plus::ImportOptionsPlusArgs),
    /// Read-only local legacy `Logitech Options` XML profile, `DuoLink` (`MX-Shift`), and hardware settings importer.
    ImportLegacyOptions(import_legacy_options::ImportLegacyOptionsArgs),
    /// Emergency panic reset: undivert controls, unlock keys, and enter or exit safe mode.
    PanicReset(panic_reset::PanicResetArgs),
    /// Reset mutable hardware state on matched Logitech HID++ devices to factory defaults.
    HardwareReset(hardware_reset::HardwareResetArgs),
    /// Inspect firmware, check LVFS updates, verify bundles, apply hardware-signed DFU, and recover bootloaders.
    Firmware(firmware::FirmwareArgs),
}

impl Command {
    /// Dispatch the parsed subcommand and report the process exit status.
    ///
    /// `list` distinguishes nothing connected; `api` emits its own JSON errors.
    /// Other subcommands either succeed or fail outright.
    pub async fn run(self) -> Result<ExitCode> {
        match self {
            Self::Api(command) => return api::run(command).await,
            Self::List(args) => return list::run(args).await,
            Self::Backlight(args) => backlight::run(args).await?,
            // Camera capture is blocking AVFoundation - no need for the async runtime.
            Self::Snapshot(args) => snapshot::run(args)?,
            // UVC control transfers are blocking IOKit - no async runtime needed.
            Self::Camera(args) => camera::run(args)?,
            // `assets sync` is blocking HTTP - no need for the async runtime.
            Self::Assets(cmd) => cmd.run()?,
            Self::Diag(cmd) => cmd.run().await?,
            Self::Fixture(cmd) => cmd.run().await?,
            Self::Light(cmd) => cmd.run().await?,
            Self::Profile(cmd) => cmd.run().await?,
            Self::Flow(args) => flow::run(args).await?,
            Self::Ring(args) => ring::run(args).await?,
            Self::Macro(args) => macro_cmd::run(args).await?,
            Self::Backup(args) => backup::run(args).await?,
            Self::ImportOptionsPlus(args) => import_options_plus::run(args).await?,
            Self::ImportLegacyOptions(args) => import_legacy_options::run(args).await?,
            Self::PanicReset(args) => panic_reset::run(args).await?,
            Self::HardwareReset(args) => hardware_reset::run(args).await?,
            Self::Firmware(args) => firmware::run(args).await?,
        }
        Ok(ExitCode::SUCCESS)
    }
}
