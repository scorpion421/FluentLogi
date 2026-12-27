//! Opt-in update checks: one shared [`Updater`], run by Sparkle where the
//! bundle embeds it, by [`PortableZipDriver`] for Windows portable copies, and
//! by the built-in engine everywhere else.
//!
//! [`install`] builds the entity at GPUI startup and publishes it as a
//! [`SharedUpdater`] global. Settings -> Updates, the app menu and the consent
//! prompt all drive that one entity and read the same [`UpdateStatus`] from
//! it, whichever backend runs it:
//!
//! - **Sparkle** ([`gpui_updater_sparkle`]) when the running bundle embeds
//!   `Sparkle.framework` - the macOS release bundle `xtask macos package`
//!   builds. It reads its per-architecture appcast and EdDSA key from
//!   `Info.plist`, installs on quit, and can replace an `/Applications` copy
//!   the user cannot write to.
//! - **Windows portable ZIP driver** ([`PortableZipDriver`]) when the running
//!   Windows executable belongs to a portable directory (`fluentlogi-installation.json`
//!   with `"source": "windows-portable"` and not owned by an `.msi` registry
//!   install location). It selects only the matching `-portable.zip` asset
//!   (`format = "zip"`), verifies SHA-256 and Ed25519 minisign under
//!   [`Verification::Strict`], extracts and stages a pure-Rust self-update
//!   helper in `%TEMP%`, and updates the portable directory in place on restart
//!   without ever running `msiexec` or touching `config.toml`, `data\`, or `state\`.
//! - **The built-in engine** otherwise - Windows `.msi` installations, Linux,
//!   an unbundled `cargo run`, a bundle without Sparkle, or one whose Sparkle
//!   fails to load - on the minisign-verified static `latest.json` manifest.
//!
//! Neither backend polls. With [`AppSettings::check_for_updates`] on, exactly
//! one check runs per launch and it opens no window; the result shows in
//! Settings -> Updates. With [`AppSettings::auto_install_updates`] also on, a
//! found update downloads and stages in the background and applies on the
//! next restart. Sparkle's own schedule stays off: the bundle ships
//! `SUEnableAutomaticChecks = NO`, and [`install`] switches it back off should
//! the user defaults ever say otherwise.
//!
//! A check the user asks for ("Check for Updates" in Settings -> Updates or the
//! app menu) works regardless of the settings. Under Sparkle it opens
//! Sparkle's update window, which carries the release notes and the install
//! button.
//!
//! All backends follow one [`UpdateChannel`], initialized at launch with
//! [`UpdateChannel::followed`]. On Windows and Linux (built-in engine and
//! [`PortableZipDriver`]), picking a channel in Settings -> About switches the
//! active manifest URL immediately at runtime and runs a fresh cache-busted
//! update check without requiring an application restart. Under embedded macOS
//! Sparkle, a channel change applies on the next launch.
//!
//! [`AppSettings::auto_install_updates`] is owned by the config; Sparkle's
//! `automaticallyDownloadsUpdates` mirrors it. Sparkle's update window has a
//! checkbox for the same preference, so a change made there is adopted back
//! into the config instead of being overwritten at the next launch.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{App, AppContext as _, Context, Entity, Global, Subscription, Task};
use gpui_updater::{EngineConfig, UpdateStatus, Updater, Verification, Version};
use gpui_updater_sparkle::{SparkleDriver, SparkleOptions, StagedUpdatePolicy};
use openlogi_core::config::AppSettings;
use openlogi_core::update_feed::{UpdateChannel, effective_update_base_url};

use super::installation::InstallationSource;
use super::portable_updater::{
    ChannelAtom, ChannelManifestSource, PortableZipDriver, StagedPortableUpdate,
    spawn_staged_helper_process,
};
use crate::state::AppState;

/// The update host, embedded at build time by the release workflow. A build
/// without an override reads FluentLogi's signed GitHub update feed branch.
const UPDATE_BASE_URL: &str = effective_update_base_url();

/// Summary of an actionable update state surfaced in the `Devices` header bar
/// and left-rail `Settings` indicator dot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum HeaderUpdateNotice {
    /// A newer release (`version` without leading `v`) is available to download.
    Available(String),
    /// A release is actively downloading or staging.
    Updating,
    /// A verified release (`version` without leading `v`) is staged and ready on restart.
    Staged(String),
}

struct PendingUserInstall(bool);
impl Global for PendingUserInstall {}

struct LastSyncedAgentUpdate(Option<String>);
impl Global for LastSyncedAgentUpdate {}

struct PeriodicUpdateTimer(
    #[expect(dead_code, reason = "held to keep the background update-check timer alive")] Task<()>,
);
impl Global for PeriodicUpdateTimer {}

/// Live atomic channel shared between GPUI state and the shared [`Updater`]'s
/// manifest source so runtime channel switches take effect immediately.
struct ChannelInUse(ChannelAtom);

impl Global for ChannelInUse {}

/// Holds a one-shot observer waiting for an in-flight engine check to finish so
/// a live channel switch immediately re-checks the newly selected channel.
struct PendingChannelRecheck(
    #[expect(dead_code, reason = "held until the one-shot recheck fires")] Option<Subscription>,
);

impl Global for PendingChannelRecheck {}

/// The channel the shared updater currently follows.
pub(crate) fn channel_in_use(cx: &App) -> UpdateChannel {
    cx.try_global::<ChannelInUse>().map_or_else(
        || followed_channel(AppState::try_read(cx).map(AppState::app_settings)),
        |in_use| in_use.0.get(),
    )
}

fn ensure_channel_atom(cx: &mut App) -> ChannelAtom {
    if let Some(existing) = cx.try_global::<ChannelInUse>() {
        return existing.0.clone();
    }
    let initial = followed_channel(AppState::try_read(cx).map(AppState::app_settings));
    let atom = ChannelAtom::new(initial);
    cx.set_global(ChannelInUse(atom.clone()));
    atom
}

/// The channel `settings` make this build follow; without settings, the
/// running version's channel.
pub(crate) fn followed_channel(settings: Option<&AppSettings>) -> UpdateChannel {
    UpdateChannel::followed(
        settings.and_then(|settings| settings.update_channel),
        env!("CARGO_PKG_VERSION"),
    )
}

/// Host of the compiled update host URL, without credentials or path data.
///
/// Every channel's manifest, and the release bundle's Sparkle feed
/// (`SUFeedURL`), live on this host: the app and `xtask macos package` both
/// read it from `OPENLOGI_UPDATE_BASE_URL`.
pub(crate) fn manifest_host() -> Result<String, url::ParseError> {
    manifest_host_from_url(UPDATE_BASE_URL)
}

fn manifest_host_from_url(manifest_url: &str) -> Result<String, url::ParseError> {
    let url = url::Url::parse(manifest_url)?;
    url.host_str()
        .map(str::to_owned)
        .ok_or(url::ParseError::EmptyHost)
}

/// Default FluentLogi release minisign public key (Ed25519). Overridable at
/// compile time via `OPENLOGI_UPDATE_MINISIGN_PUBLIC_KEY`.
const DEFAULT_MINISIGN_PUBLIC_KEY: &str =
    "RWST+LFbNn40SUOxBPbpEJjLgSLb6s3CKGf6t2B/noD59YGLISRUNhRl";

/// Base64 minisign public key used to verify downloaded Windows installers and
/// portable ZIP archives under [`Verification::Strict`].
const MINISIGN_PUBLIC_KEY: Option<&str> = match option_env!("OPENLOGI_UPDATE_MINISIGN_PUBLIC_KEY") {
    Some(key) if !key.is_empty() => Some(key),
    _ => Some(DEFAULT_MINISIGN_PUBLIC_KEY),
};

/// App-global handle to the shared updater entity.
#[derive(Clone)]
pub struct SharedUpdater(pub Entity<Updater>);

impl Global for SharedUpdater {}

/// Holds the shared updater's observer alive for the app's lifetime. Dropping
/// the [`Subscription`] would stop both the engine's background download of a
/// found update and the adoption of Sparkle's auto-install checkbox, so it
/// lives in a global rather than a local.
struct UpdaterObserver(
    #[expect(dead_code, reason = "held to keep the observer alive")] Subscription,
);

impl Global for UpdaterObserver {}

/// Decide whether a Windows process must use the in-place portable `.zip`
/// updater (`Some(portable_root)`) rather than the `.msi` installer (`None`).
///
/// An authoritative per-user MSI registry registration (`WindowsMsi`) always
/// uses the `.msi` flow even if a stray marker file sits in its directory,
/// whereas `WindowsPortable` (or a renamed executable inside a directory marked
/// by `fluentlogi-installation.json`) strictly updates via `-portable.zip`.
fn resolve_windows_portable_update_root(
    detected_source: InstallationSource,
    portable_root: Option<&Path>,
) -> Option<PathBuf> {
    match detected_source {
        InstallationSource::WindowsMsi => None,
        InstallationSource::WindowsPortable => portable_root.map(Path::to_path_buf).or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|exe| exe.parent().map(Path::to_path_buf))
        }),
        _ => portable_root.map(Path::to_path_buf),
    }
}

fn windows_portable_update_root() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        resolve_windows_portable_update_root(
            InstallationSource::detect(),
            openlogi_core::paths::portable_root(),
        )
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = resolve_windows_portable_update_root(InstallationSource::Unknown, None);
        None
    }
}

/// Build an updater entity for this app's static update manifest and running
/// version (using [`PortableZipDriver`] for Windows portable copies and the
/// built-in engine otherwise). The shared entity [`install`] publishes prefers
/// Sparkle on macOS; this one is for a view opened without it.
///
/// The asset is matched by platform metadata and, under
/// [`Verification::Strict`], verified against both the manifest's SHA-256 and
/// a minisign signature made with [`MINISIGN_PUBLIC_KEY`]. Release builds
/// embed that key and update normally. A build without it (local/dev) fails
/// closed: `check` returns an error rather than installing an unverified
/// artifact.
pub fn new_entity(cx: &mut App) -> Entity<Updater> {
    let atom = ensure_channel_atom(cx);
    cx.new(|cx| match windows_portable_update_root() {
        Some(portable_root) => portable_zip_updater(atom, UPDATE_BASE_URL, portable_root, cx),
        None => engine_updater(atom, UPDATE_BASE_URL, cx),
    })
}

fn engine_config() -> EngineConfig {
    #[expect(
        clippy::expect_used,
        reason = "CARGO_PKG_VERSION is cargo-provided and always valid semver"
    )]
    let version = Version::parse(env!("CARGO_PKG_VERSION")).expect("valid embedded version");
    let mut config = EngineConfig::new(version).verification(Verification::Strict);
    if let Some(key) = minisign_public_key() {
        config = config.minisign_public_key(key);
    }
    config
}

fn engine_updater(atom: ChannelAtom, base_url: &str, cx: &mut Context<Updater>) -> Updater {
    let source = ChannelManifestSource::installed(
        base_url,
        atom,
        std::env::consts::OS,
        release_arch(),
        installed_release_format(),
    );
    Updater::new(source, engine_config(), cx)
}

fn portable_zip_updater(
    atom: ChannelAtom,
    base_url: &str,
    portable_root: PathBuf,
    cx: &mut Context<Updater>,
) -> Updater {
    tracing::info!(
        portable_root = %portable_root.display(),
        "configuring Windows portable ZIP in-place updater"
    );
    let source = ChannelManifestSource::portable_zip(base_url, atom, release_arch());
    let (relaunch_tx, mut relaunch_rx) =
        tokio::sync::mpsc::unbounded_channel::<StagedPortableUpdate>();

    cx.spawn(async move |this, cx| {
        while let Some(staged) = relaunch_rx.recv().await {
            let _ = openlogi_core::system_backup::create_auto_rollback_snapshot(
                openlogi_core::system_backup::AutoSnapshotReason::PreSelfUpdate,
            );
            cx.update(|_| {
                crate::services::ipc::mark_suite_quitting();
            });
            match spawn_staged_helper_process(&staged) {
                Ok(()) => {
                    let _ = std::thread::Builder::new()
                        .name("fluentlogi-portable-quit-watchdog".to_owned())
                        .spawn(|| {
                            std::thread::sleep(std::time::Duration::from_secs(3));
                            #[expect(
                                clippy::exit,
                                reason = "release portable executable lock if graceful GPUI quit takes longer than 3s"
                            )]
                            std::process::exit(0);
                        });
                    cx.update(|cx| cx.quit());
                    break;
                }
                Err(error) => {
                    let _ = this.update(cx, |updater, _| {
                        if let Some(driver) = updater.driver_mut::<PortableZipDriver>() {
                            driver.report_relaunch_error(error);
                        }
                    });
                }
            }
        }
    })
    .detach();

    let driver = PortableZipDriver::new(source, engine_config(), portable_root, relaunch_tx);
    Updater::with_driver(driver, cx)
}

/// The embedded minisign public key, trimmed, or `None` when the build did not
/// bake one in.
fn minisign_public_key() -> Option<&'static str> {
    MINISIGN_PUBLIC_KEY
        .map(str::trim)
        .filter(|key| !key.is_empty())
}

fn release_arch() -> &'static str {
    match std::env::consts::ARCH {
        "aarch64" => "arm64",
        arch => arch,
    }
}

fn installed_release_format() -> &'static str {
    match std::env::consts::OS {
        "macos" => "dmg",
        // Matches the `format` field `xtask release windows-feed` emits for
        // installed per-arch MSIs (portable Windows copies use PortableZipDriver
        // with `format = "zip"` instead and never reach this path).
        "windows" => "msi",
        _ => "tar.gz",
    }
}

/// The Sparkle.framework the running bundle embeds, or `None` - and the engine
/// takes over - when it embeds none or Sparkle cannot run.
///
/// Sparkle always offers the appcast's untagged items, the stable releases.
/// Off the stable channel it also offers the items tagged with `channel`.
fn load_sparkle(channel: UpdateChannel) -> Option<SparkleDriver> {
    // Settings -> Updates offers "Restart to Update" itself, so Sparkle prompts
    // for nothing once an update is staged; it still installs on quit.
    let mut options = SparkleOptions::new().staged_updates(StagedUpdatePolicy::HostRelaunches);
    if channel != UpdateChannel::Stable {
        options = options.channel(channel.as_str());
    }
    SparkleDriver::load(options).unwrap_or_else(|error| {
        tracing::warn!(%error, "Sparkle is embedded but cannot run; updating through the built-in engine");
        None
    })
}

/// Whether `updater` is backed specifically by macOS [`SparkleDriver`] (which
/// manages its own native update window, unlike the built-in engine and
/// [`PortableZipDriver`] which present progress on `Settings -> Updates`).
pub(crate) fn is_sparkle_backed(updater: &Entity<Updater>, cx: &mut App) -> bool {
    with_sparkle(updater, cx, |_| ()).is_some()
}

/// Publish the shared updater as a global and, when the user has opted in, run
/// exactly one check on launch. Call once from the GPUI `run` closure, on the
/// main thread (Sparkle requires it).
pub fn install(cx: &mut App, settings: &AppSettings) {
    let channel = followed_channel(Some(settings));
    tracing::info!(channel = channel.as_str(), "update channel");
    let atom = ChannelAtom::new(channel);
    cx.set_global(ChannelInUse(atom.clone()));
    let updater = cx.new(|cx| match load_sparkle(channel) {
        Some(sparkle) => Updater::with_driver(sparkle, cx),
        None => match windows_portable_update_root() {
            Some(portable_root) => portable_zip_updater(atom, UPDATE_BASE_URL, portable_root, cx),
            None => engine_updater(atom, UPDATE_BASE_URL, cx),
        },
    });
    with_sparkle(&updater, cx, |sparkle| {
        // FluentLogi never polls - see the module docs.
        if sparkle.automatically_checks_for_updates() == Some(true) {
            sparkle.set_automatically_checks_for_updates(false);
        }
        mirror_auto_install(sparkle, settings.auto_install_updates);
    });

    // Reads the setting live, so toggling it at runtime - or a later manual
    // check - is honoured. Inert until the app state is up.
    let observer = cx.observe(&updater, |updater, cx| {
        if matches!(updater.read(cx).status(), UpdateStatus::Staged(_)) {
            let staged_helper = updater.update(cx, |u, _| {
                u.driver_mut::<PortableZipDriver>()
                    .and_then(|driver| driver.staged_helper_path())
            });
            if let Some(helper_path) = staged_helper {
                cx.set_restart_path(helper_path);
            }
        }

        let pending_user_install = cx
            .try_global::<PendingUserInstall>()
            .is_some_and(|flag| flag.0);
        if pending_user_install && matches!(updater.read(cx).status(), UpdateStatus::Available(_)) {
            cx.set_global(PendingUserInstall(false));
            let _ = openlogi_core::system_backup::create_auto_rollback_snapshot(
                openlogi_core::system_backup::AutoSnapshotReason::PreSelfUpdate,
            );
            updater.update(cx, Updater::download_and_install);
            return;
        }

        let Some(auto_install) =
            AppState::try_read(cx).map(|state| state.app_settings().auto_install_updates)
        else {
            return;
        };
        if is_sparkle_backed(&updater, cx) {
            adopt_sparkle_auto_install(&updater, auto_install, cx);
        } else if auto_install && matches!(updater.read(cx).status(), UpdateStatus::Available(_)) {
            let _ = openlogi_core::system_backup::create_auto_rollback_snapshot(
                openlogi_core::system_backup::AutoSnapshotReason::PreSelfUpdate,
            );
            // The engine or portable ZIP driver found a newer version and the
            // user opted into automatic install: download and stage it (applied
            // on the next restart, never mid-session). Sparkle does this on its own.
            updater.update(cx, Updater::download_and_install);
        }
    });
    cx.set_global(UpdaterObserver(observer));

    if settings.check_for_updates {
        start_background_check(&updater, settings.auto_install_updates, cx);
    }
    cx.set_global(SharedUpdater(updater));
    install_periodic_check_timer(cx);
}

fn install_periodic_check_timer(cx: &mut App) {
    const TICK: Duration = Duration::from_secs(60);
    let task = cx.spawn(async move |cx| {
        let mut last_checked = Instant::now();
        loop {
            cx.background_executor().timer(TICK).await;
            let should_fire = cx.update(|cx| {
                let Some(state) = AppState::try_read(cx) else {
                    return false;
                };
                let settings = state.app_settings();
                if !settings.check_for_updates {
                    return false;
                }
                let Some(period_secs) = settings.update_check_interval.period_secs() else {
                    return false;
                };
                if last_checked.elapsed() >= Duration::from_secs(period_secs) {
                    last_checked = Instant::now();
                    true
                } else {
                    false
                }
            });
            if should_fire {
                cx.update(check_in_background);
            }
        }
    });
    cx.set_global(PeriodicUpdateTimer(task));
}

/// Resolve the active update indicator notice for the `Devices` header bar and
/// left-rail `Settings` badge, combining the GUI's [`SharedUpdater`] with any
/// newer release already discovered by the background agent.
#[must_use]
pub(crate) fn active_update_notice(cx: &App) -> Option<HeaderUpdateNotice> {
    if let Some(updater) = shared(cx) {
        match updater.read(cx).status() {
            UpdateStatus::Staged(version) => {
                return Some(HeaderUpdateNotice::Staged(version.to_string()));
            }
            UpdateStatus::Downloading { .. } | UpdateStatus::Installing => {
                return Some(HeaderUpdateNotice::Updating);
            }
            UpdateStatus::Available(version) => {
                return Some(HeaderUpdateNotice::Available(version.to_string()));
            }
            UpdateStatus::Idle
            | UpdateStatus::Checking
            | UpdateStatus::UpToDate
            | UpdateStatus::Errored(_) => {}
        }
    }
    AppState::try_read(cx)
        .and_then(AppState::agent_status)
        .and_then(|status| status.available_update.as_ref())
        .map(|version| HeaderUpdateNotice::Available(version.clone()))
}

/// Synchronize the GUI's [`SharedUpdater`] whenever the background agent's
/// periodic feed monitor reports a newly discovered release while the window
/// is open.
pub(crate) fn sync_with_agent_hint(agent_version: Option<&str>, cx: &mut App) {
    let Some(version) = agent_version else {
        cx.set_global(LastSyncedAgentUpdate(None));
        return;
    };
    let already_synced = cx
        .try_global::<LastSyncedAgentUpdate>()
        .is_some_and(|prev| prev.0.as_deref() == Some(version));
    if already_synced {
        return;
    }
    cx.set_global(LastSyncedAgentUpdate(Some(version.to_owned())));
    let Some(updater) = shared(cx) else {
        return;
    };
    if matches!(
        updater.read(cx).status(),
        UpdateStatus::Idle | UpdateStatus::UpToDate
    ) {
        check_in_background(cx);
    }
}

/// Commit the user's `Check for updates` switch from Settings -> About and,
/// when turned on, trigger an immediate silent background check.
pub(crate) fn set_check_for_updates(enabled: bool, cx: &mut App) {
    AppState::apply(cx, |state| state.commit_check_for_updates(enabled));
    if enabled {
        check_in_background(cx);
    }
}

/// Start downloading and staging an available update on explicit user action
/// (for example clicking `Install update vX.Y.Z` in the Windows system tray
/// context menu). When the GUI just launched and has not loaded the signed
/// manifest yet, runs a manifest check first and chains `download_and_install`
/// automatically upon `UpdateStatus::Available`.
pub(crate) fn trigger_install_from_user(cx: &mut App) {
    let Some(updater) = shared(cx) else {
        return;
    };
    match updater.read(cx).status().clone() {
        UpdateStatus::Available(_) => {
            cx.set_global(PendingUserInstall(false));
            let _ = openlogi_core::system_backup::create_auto_rollback_snapshot(
                openlogi_core::system_backup::AutoSnapshotReason::PreSelfUpdate,
            );
            updater.update(cx, Updater::download_and_install);
        }
        UpdateStatus::Checking => {
            cx.set_global(PendingUserInstall(true));
        }
        UpdateStatus::Idle | UpdateStatus::UpToDate | UpdateStatus::Errored(_) => {
            cx.set_global(PendingUserInstall(true));
            updater.update(cx, Updater::check);
        }
        UpdateStatus::Downloading { .. } | UpdateStatus::Installing | UpdateStatus::Staged(_) => {}
    }
}

/// The shared updater entity, if [`install`] has run.
pub fn shared(cx: &App) -> Option<Entity<Updater>> {
    cx.try_global::<SharedUpdater>().map(|g| g.0.clone())
}

/// Run the check FluentLogi starts on its own - at launch, or right after the
/// user opts in - as opposed to one the user asks for. It opens no window, and
/// a found update downloads only when the user opted into automatic install.
pub(crate) fn check_in_background(cx: &mut App) {
    let Some(updater) = shared(cx) else {
        return;
    };
    let auto_install =
        AppState::try_read(cx).is_some_and(|state| state.app_settings().auto_install_updates);
    start_background_check(&updater, auto_install, cx);
}

fn start_background_check(updater: &Entity<Updater>, auto_install: bool, cx: &mut App) {
    let checked_by_sparkle = with_sparkle(updater, cx, |sparkle| {
        if auto_install {
            // Sparkle's unattended check: with automatic downloads mirrored
            // on, a found update downloads and stages without any window.
            sparkle.check_in_background();
        } else {
            // Ask the feed only; the answer lands in Settings -> Updates.
            sparkle.check_for_update_information();
        }
    });
    if checked_by_sparkle.is_none() {
        // The engine's and portable driver's check is silent; the observer
        // installed by `install` downloads what it finds when the user opted in.
        updater.update(cx, Updater::check);
    }
}

/// Commit the user's update-channel choice (`Stable` or `Beta`), switch the
/// live manifest source immediately, and trigger a fresh check on the selected
/// channel when the built-in engine or Windows portable driver is active.
///
/// Pass `trigger_check = true` from interactive UI actions so switching to
/// `Beta` or `Stable` immediately queries the new feed without restarting.
pub(crate) fn set_update_channel(channel: UpdateChannel, trigger_check: bool, cx: &mut App) {
    let previous = channel_in_use(cx);
    AppState::apply(cx, |state| state.commit_update_channel(channel));
    let retained = followed_channel(AppState::try_read(cx).map(AppState::app_settings));

    let Some(updater) = shared(cx) else {
        let atom = ensure_channel_atom(cx);
        atom.set(retained);
        return;
    };

    if is_sparkle_backed(&updater, cx) {
        // Sparkle reads its channel option when loaded at launch.
        return;
    }

    let atom = ensure_channel_atom(cx);
    atom.set(retained);
    tracing::info!(
        previous = previous.as_str(),
        active = retained.as_str(),
        "switched live update channel"
    );

    if !trigger_check {
        return;
    }

    let status = updater.read(cx).status().clone();
    if matches!(
        status,
        UpdateStatus::Downloading { .. } | UpdateStatus::Installing
    ) {
        return;
    }

    if matches!(status, UpdateStatus::Checking) && !updater.read(cx).is_driver_backed() {
        let fired = Rc::new(Cell::new(false));
        let sub = cx.observe(&updater, move |target, cx| {
            if !fired.get() && !target.read(cx).status().is_busy() {
                fired.set(true);
                target.update(cx, Updater::check);
            }
        });
        cx.set_global(PendingChannelRecheck(Some(sub)));
        return;
    }

    updater.update(cx, Updater::check);
}

/// Commit the user's automatic-install choice from Settings -> About and
/// mirror it into Sparkle.
///
/// Sparkle is written first: were it still holding the old value when an
/// updater notification arrives, the observer would adopt that value back. The
/// value the config retains is mirrored once more after the commit, so a
/// refused save takes Sparkle back with it.
pub(crate) fn set_auto_install_updates(enabled: bool, cx: &mut App) {
    let updater = shared(cx);
    if let Some(updater) = &updater {
        with_sparkle(updater, cx, |sparkle| {
            mirror_auto_install(sparkle, enabled);
        });
    }
    AppState::apply(cx, |state| state.commit_auto_install_updates(enabled));
    if let Some(updater) = &updater {
        mirror_retained_auto_install(updater, cx);
    }
}

/// Run `f` on the Sparkle driver when Sparkle runs `updater`; `None` when the
/// engine or portable ZIP driver does.
fn with_sparkle<R>(
    updater: &Entity<Updater>,
    cx: &mut App,
    f: impl FnOnce(&SparkleDriver) -> R,
) -> Option<R> {
    updater.update(cx, |updater, _| {
        updater.driver_mut::<SparkleDriver>().as_deref().map(f)
    })
}

/// Write `enabled` to Sparkle's automatic downloads unless it already holds
/// it - Sparkle persists every write in the user defaults.
fn mirror_auto_install(sparkle: &SparkleDriver, enabled: bool) {
    if sparkle.automatically_downloads_updates() != Some(enabled) {
        sparkle.set_automatically_downloads_updates(enabled);
    }
}

/// Mirror the automatic-install value the config retained into Sparkle. A save
/// the config refuses - `config.toml` changed on disk, or it cannot be
/// written - restores the previous value, and Sparkle must not keep
/// downloading on its own while the config says it does not.
fn mirror_retained_auto_install(updater: &Entity<Updater>, cx: &mut App) {
    let Some(retained) =
        AppState::try_read(cx).map(|state| state.app_settings().auto_install_updates)
    else {
        return;
    };
    with_sparkle(updater, cx, |sparkle| {
        mirror_auto_install(sparkle, retained);
    });
}

/// Adopt a change made with the "Automatically download and install updates"
/// checkbox in Sparkle's update window. OpenLogi writes Sparkle's value only
/// alongside the config ([`install`], [`set_auto_install_updates`]), so a
/// difference can only have come from that checkbox.
fn adopt_sparkle_auto_install(updater: &Entity<Updater>, configured: bool, cx: &mut App) {
    let chosen =
        with_sparkle(updater, cx, SparkleDriver::automatically_downloads_updates).flatten();
    if let Some(chosen) = chosen
        && chosen != configured
    {
        AppState::apply(cx, |state| state.commit_auto_install_updates(chosen));
        mirror_retained_auto_install(updater, cx);
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read as _, Write as _};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    use gpui::TestAppContext;
    use gpui_updater::{DriverEvent, DriverEvents, UpdateDriver as _, UpdateEngine};
    use openlogi_core::config::Config;
    use sha2::{Digest as _, Sha256};

    use super::*;
    use crate::platform::portable_updater::{
        PortableUpdateJob, apply_payload_to_portable_dir, portable_manifest_source,
        standard_manifest_source,
    };
    use crate::services::assets::AssetResolver;
    use crate::state::{ConfigPersistence, Sources};

    fn make_valid_portable_zip_for_driver_test() -> Vec<u8> {
        use flate2::Compression;
        use flate2::write::DeflateEncoder;

        let files: &[(&str, &[u8])] = &[
            ("FluentLogi.exe", b"signed-gui-0.6.2"),
            ("fluentlogi-agent.exe", b"signed-agent-0.6.2"),
            ("fluentlogi-overlay.exe", b"signed-overlay-0.6.2"),
            ("bin/fluentlogi.exe", b"signed-cli-0.6.2"),
            (
                "fluentlogi-installation.json",
                br#"{"source": "windows-portable"}"#,
            ),
            ("locales/de.toml", b"updated = \"0.6.2\"\n"),
        ];

        let mut out = Vec::new();
        let mut cd = Vec::new();
        for &(name, data) in files {
            let local_off = u32::try_from(out.len()).unwrap();
            let mut crc_hasher = crc32fast::Hasher::new();
            crc_hasher.update(data);
            let crc = crc_hasher.finalize();

            let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
            enc.write_all(data).unwrap();
            let compressed = enc.finish().unwrap();

            let comp_len = u32::try_from(compressed.len()).unwrap();
            let uncomp_len = u32::try_from(data.len()).unwrap();
            let name_b = name.as_bytes();
            let name_len = u16::try_from(name_b.len()).unwrap();

            out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
            out.extend_from_slice(&20u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&8u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&crc.to_le_bytes());
            out.extend_from_slice(&comp_len.to_le_bytes());
            out.extend_from_slice(&uncomp_len.to_le_bytes());
            out.extend_from_slice(&name_len.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(name_b);
            out.extend_from_slice(&compressed);

            cd.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&8u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&crc.to_le_bytes());
            cd.extend_from_slice(&comp_len.to_le_bytes());
            cd.extend_from_slice(&uncomp_len.to_le_bytes());
            cd.extend_from_slice(&name_len.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u32.to_le_bytes());
            cd.extend_from_slice(&local_off.to_le_bytes());
            cd.extend_from_slice(name_b);
        }
        let cd_off = u32::try_from(out.len()).unwrap();
        let cd_len = u32::try_from(cd.len()).unwrap();
        let count = u16::try_from(files.len()).unwrap();
        out.extend_from_slice(&cd);
        out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&cd_len.to_le_bytes());
        out.extend_from_slice(&cd_off.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    fn spawn_test_feed_server(
        requests: usize,
        make_manifest: impl FnOnce(&str) -> String,
        zip_bytes: Vec<u8>,
        msi_bytes: Vec<u8>,
    ) -> (String, std::thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        let manifest_json = make_manifest(&base_url);
        let handle = std::thread::spawn(move || {
            for stream in listener.incoming().take(requests) {
                let Ok(mut stream) = stream else { break };
                let mut req = [0u8; 2048];
                let n = stream.read(&mut req).unwrap_or(0);
                let first_line = String::from_utf8_lossy(&req[..n]);
                let path = first_line
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or("/latest.json");
                let (ct, body): (&str, &[u8]) = match path {
                    "/FluentLogi-99.0.0-windows-x64-portable.zip" => {
                        ("application/zip", &zip_bytes)
                    }
                    "/FluentLogi-99.0.0-windows-x64.msi" => ("application/x-msi", &msi_bytes),
                    _ => ("application/json", manifest_json.as_bytes()),
                };
                let hdr = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(hdr.as_bytes());
                let _ = stream.write_all(body);
            }
        });
        (base_url, handle)
    }

    fn wait_for_driver_event(
        events_log: &Arc<Mutex<Vec<DriverEvent>>>,
        predicate: impl Fn(&DriverEvent) -> bool,
    ) {
        for _ in 0..750 {
            if events_log.lock().unwrap().iter().any(&predicate) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    fn dual_asset_manifest_json(
        base_url: &str,
        msi_size: usize,
        msi_sha: &str,
        zip_size: usize,
        zip_sha: &str,
        sig_field: &str,
        sig_val: &str,
    ) -> String {
        let mut msi = serde_json::json!({
            "name": "FluentLogi-99.0.0-windows-x64.msi",
            "url": format!("{base_url}/FluentLogi-99.0.0-windows-x64.msi"),
            "os": "windows",
            "arch": "x86_64",
            "format": "msi",
            "size": msi_size,
            "sha256": msi_sha,
        });
        msi[sig_field] = serde_json::Value::String(sig_val.to_owned());
        let mut zip = serde_json::json!({
            "name": "FluentLogi-99.0.0-windows-x64-portable.zip",
            "url": format!("{base_url}/FluentLogi-99.0.0-windows-x64-portable.zip"),
            "os": "windows",
            "arch": "x86_64",
            "format": "zip",
            "size": zip_size,
            "sha256": zip_sha,
        });
        zip[sig_field] = serde_json::Value::String(sig_val.to_owned());
        serde_json::json!({
            "schema_version": 1,
            "version": "v99.0.0",
            "channel": "stable",
            "assets": [msi, zip],
        })
        .to_string()
    }

    #[test]
    fn portable_zip_driver_end_to_end_strict_signed_download_stage_and_apply_preserves_user_data() {
        use base64::Engine as _;
        use base64::engine::general_purpose::STANDARD as BASE64;

        let zip_bytes = make_valid_portable_zip_for_driver_test();
        let zip_sha = format!("{:x}", Sha256::digest(&zip_bytes));
        let zip_len = zip_bytes.len();
        let seed = ed25519_compact::Seed::new([42; ed25519_compact::Seed::BYTES]);
        let pair = ed25519_compact::KeyPair::from_seed(seed);
        let pub_b64 = BASE64.encode(*pair.pk);
        let sig_b64 = BASE64.encode(*pair.sk.sign(&zip_bytes, None));

        let (base_url, server) = spawn_test_feed_server(
            2,
            |url| {
                dual_asset_manifest_json(
                    url,
                    16,
                    "0000000000000000000000000000000000000000000000000000000000000000",
                    zip_len,
                    &zip_sha,
                    "ed25519_signature",
                    &sig_b64,
                )
            },
            zip_bytes,
            b"unused-msi".to_vec(),
        );

        let temp = tempfile::tempdir().unwrap();
        let portable_dir = temp.path().join("PortableCopy");
        for dir in ["data", "state"] {
            std::fs::create_dir_all(portable_dir.join(dir)).unwrap();
        }
        for (rel, data) in [
            ("FluentLogi.exe", b"old-0.6.0".as_slice()),
            ("config.toml", b"user_preserved_setting = 1\n"),
            ("data/icons.db", b"my-icons"),
            ("state/agent.log", b"my-logs"),
        ] {
            std::fs::write(portable_dir.join(rel), data).unwrap();
        }

        let (relaunch_tx, mut relaunch_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut driver = PortableZipDriver::new(
            portable_manifest_source(format!("{base_url}/latest.json"), "x86_64"),
            EngineConfig::new(Version::new(0, 6, 2))
                .verification(Verification::Strict)
                .ed25519_public_key(pub_b64),
            portable_dir.clone(),
            relaunch_tx,
        );
        let events_log: Arc<Mutex<Vec<DriverEvent>>> = Arc::new(Mutex::new(Vec::new()));
        let log_clone = events_log.clone();
        driver.start(DriverEvents::new(move |ev| {
            log_clone.lock().unwrap().push(ev);
        }));

        driver.check();
        wait_for_driver_event(&events_log, |e| {
            matches!(e, DriverEvent::Found(_) | DriverEvent::Failed(_))
        });
        driver.install();
        wait_for_driver_event(&events_log, |e| {
            matches!(e, DriverEvent::ReadyToRelaunch(_) | DriverEvent::Failed(_))
        });

        let recorded_events = events_log.lock().unwrap().clone();
        assert!(
            recorded_events.iter().any(
                |e| matches!(e, DriverEvent::ReadyToRelaunch(v) if *v == Version::new(99, 0, 0))
            ),
            "expected ReadyToRelaunch(99.0.0), got: {recorded_events:?}"
        );
        assert!(driver.staged_helper_path().unwrap().is_file());

        driver.relaunch();
        let staged = relaunch_rx.try_recv().expect("staged job queued");
        let job: PortableUpdateJob =
            serde_json::from_slice(&std::fs::read(&staged.manifest_path).unwrap()).unwrap();
        apply_payload_to_portable_dir(&job.payload_dir, &job.target_dir).unwrap();

        for (rel, expected) in [
            ("FluentLogi.exe", b"signed-gui-0.6.2".as_slice()),
            ("fluentlogi-agent.exe", b"signed-agent-0.6.2"),
            ("bin/fluentlogi.exe", b"signed-cli-0.6.2"),
            ("config.toml", b"user_preserved_setting = 1\n"),
            ("data/icons.db", b"my-icons"),
            ("state/agent.log", b"my-logs"),
        ] {
            assert_eq!(std::fs::read(portable_dir.join(rel)).unwrap(), expected);
        }

        let _ = std::fs::remove_dir_all(&staged.stage_dir);
        let _ = server.join();
    }

    #[test]
    fn manifest_host_excludes_credentials_paths_and_queries() {
        for (manifest_url, host) in [
            (
                "https://updates.openlogi.org/channels/stable/latest.json",
                "updates.openlogi.org",
            ),
            (
                "https://mirror.example.org/channels/stable/latest.json",
                "mirror.example.org",
            ),
            (
                "https://user:secret@mirror.example.org:8443/latest.json?token=private#fragment",
                "mirror.example.org",
            ),
            (
                "https://mirror.example.org?token=private#fragment",
                "mirror.example.org",
            ),
            ("https://[2001:db8::1]:8443/latest.json", "[2001:db8::1]"),
        ] {
            assert_eq!(manifest_host_from_url(manifest_url).unwrap(), host);
        }
    }

    #[test]
    fn manifest_host_rejects_invalid_or_hostless_urls() {
        assert_eq!(
            manifest_host_from_url("not a URL").unwrap_err(),
            url::ParseError::RelativeUrlWithoutBase
        );
        for manifest_url in [
            "https://",
            "file:///latest.json",
            "mailto:updates@example.org",
        ] {
            assert_eq!(
                manifest_host_from_url(manifest_url).unwrap_err(),
                url::ParseError::EmptyHost
            );
        }
    }

    #[test]
    fn portable_root_resolution_strictly_separates_portable_and_msi_installations() {
        let portable_dir = Path::new(r"C:\Users\Claymore\Desktop\FluentLogi");

        // Portable copy -> uses portable ZIP updater on portable_dir
        assert_eq!(
            resolve_windows_portable_update_root(
                InstallationSource::WindowsPortable,
                Some(portable_dir)
            ),
            Some(portable_dir.to_path_buf())
        );

        // Renamed executable inside a marked portable directory (no MSI match) -> still portable
        assert_eq!(
            resolve_windows_portable_update_root(InstallationSource::Unknown, Some(portable_dir)),
            Some(portable_dir.to_path_buf())
        );

        // Registered MSI installation -> NEVER uses portable ZIP updater, even if
        // a stray marker file sits in the MSI directory
        assert_eq!(
            resolve_windows_portable_update_root(
                InstallationSource::WindowsMsi,
                Some(portable_dir)
            ),
            None
        );
        assert_eq!(
            resolve_windows_portable_update_root(InstallationSource::WindowsMsi, None),
            None
        );

        // Unmarked copy without MSI registration -> standard engine
        assert_eq!(
            resolve_windows_portable_update_root(InstallationSource::Unknown, None),
            None
        );
    }

    /// A single `latest.json` publishes both `.msi` (listed FIRST!) and
    /// `-portable.zip`. Portable mode must select ONLY `-portable.zip`, while
    /// MSI mode selects ONLY `.msi`, and tampered or unsigned portable ZIPs must
    /// fail closed under `Verification::Strict`.
    #[test]
    fn mixed_feed_selects_portable_zip_for_portable_and_msi_for_installed_with_strict_signature_check()
     {
        let zip_payload = b"PK-simulated-portable-zip-payload";
        let msi_payload = b"MSI-simulated-installer-payload";
        let zip_sha = format!("{:x}", Sha256::digest(zip_payload));
        let msi_sha = format!("{:x}", Sha256::digest(msi_payload));
        let forged_sig = "untrusted comment: test\nRWST+LFbNn40SUOxBPbpEJjLgSLb6s3CKGf6t2B/noD59YGLISRUNhRl\ntrusted comment: test\nAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA==";

        let (base_url, server) = spawn_test_feed_server(
            4,
            |url| {
                dual_asset_manifest_json(
                    url,
                    msi_payload.len(),
                    &msi_sha,
                    zip_payload.len(),
                    &zip_sha,
                    "signature",
                    forged_sig,
                )
            },
            zip_payload.to_vec(),
            msi_payload.to_vec(),
        );

        let manifest_url = format!("{base_url}/latest.json");
        let strict_cfg = || {
            EngineConfig::new(Version::new(0, 6, 2))
                .verification(Verification::Strict)
                .minisign_public_key(DEFAULT_MINISIGN_PUBLIC_KEY)
        };

        // 1. Portable source MUST select `-portable.zip` even though `.msi` is listed first!
        let portable_release = UpdateEngine::new(
            portable_manifest_source(&manifest_url, "x86_64"),
            strict_cfg(),
        )
        .check()
        .expect("portable check succeeds")
        .expect("newer portable release found");
        assert_eq!(
            portable_release.asset.name,
            "FluentLogi-99.0.0-windows-x64-portable.zip"
        );
        assert!(
            !Path::new(&portable_release.asset.name)
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("msi"))
        );

        // 2. Installed MSI source MUST select `.msi` and ignore `-portable.zip`!
        let msi_release = UpdateEngine::new(
            standard_manifest_source(&manifest_url, "windows", "x86_64", "msi"),
            strict_cfg(),
        )
        .check()
        .expect("msi check succeeds")
        .expect("newer msi release found");
        assert_eq!(msi_release.asset.name, "FluentLogi-99.0.0-windows-x64.msi");

        // 3. PortableZipDriver with forged minisign signature MUST fail closed before staging!
        let temp = tempfile::tempdir().unwrap();
        let (relaunch_tx, _relaunch_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut driver = PortableZipDriver::new(
            portable_manifest_source(&manifest_url, "x86_64"),
            strict_cfg(),
            temp.path().to_path_buf(),
            relaunch_tx,
        );
        let events_log: Arc<Mutex<Vec<DriverEvent>>> = Arc::new(Mutex::new(Vec::new()));
        let log_clone = events_log.clone();
        driver.start(DriverEvents::new(move |ev| {
            log_clone.lock().unwrap().push(ev);
        }));

        driver.check();
        wait_for_driver_event(&events_log, |e| {
            matches!(e, DriverEvent::Found(_) | DriverEvent::Failed(_))
        });
        assert!(
            events_log.lock().unwrap().iter().any(
                |e| matches!(e, DriverEvent::Found(r) if r.asset.name == "FluentLogi-99.0.0-windows-x64-portable.zip")
            )
        );

        driver.install();
        wait_for_driver_event(&events_log, |e| {
            matches!(e, DriverEvent::Failed(_) | DriverEvent::ReadyToRelaunch(_))
        });
        assert!(
            events_log
                .lock()
                .unwrap()
                .iter()
                .any(|e| matches!(e, DriverEvent::Failed(_)))
        );
        assert!(driver.staged_helper_path().is_none());

        let _ = server.join();
    }

    /// A test binary is no `.app` bundle, so it exercises the path every
    /// non-release build takes: no Sparkle, the engine, and settings that
    /// still reach the config.
    #[gpui::test]
    fn without_an_embedded_sparkle_the_engine_runs_and_settings_still_commit(
        cx: &mut TestAppContext,
    ) {
        cx.update(|cx| {
            let (commands, _) = tokio::sync::mpsc::unbounded_channel();
            let state = cx.new(|_| {
                AppState::new(Sources::in_memory(
                    Config::ephemeral(),
                    &AssetResolver::new(),
                    commands,
                ))
            });
            AppState::set_global(state, cx);
            let settings = AppState::try_read(cx).unwrap().app_settings().clone();
            assert!(!settings.check_for_updates, "no check may run in this test");
            install(cx, &settings);

            let updater = shared(cx).unwrap();
            assert!(!updater.read(cx).is_driver_backed());
            assert!(!is_sparkle_backed(&updater, cx));
            assert!(with_sparkle(&updater, cx, |_| ()).is_none());

            for enabled in [true, false] {
                set_auto_install_updates(enabled, cx);
                assert_eq!(
                    AppState::try_read(cx)
                        .unwrap()
                        .app_settings()
                        .auto_install_updates,
                    enabled
                );
            }
        });
    }

    /// A channel picked after launch commits to settings and switches the live
    /// non-Sparkle updater channel immediately without requiring a restart.
    #[gpui::test]
    fn a_picked_channel_commits_and_switches_channel_in_use_live(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let (commands, _) = tokio::sync::mpsc::unbounded_channel();
            let state = cx.new(|_| {
                AppState::new(Sources::in_memory(
                    Config::ephemeral(),
                    &AssetResolver::new(),
                    commands,
                ))
            });
            AppState::set_global(state, cx);
            let settings = AppState::try_read(cx).unwrap().app_settings().clone();
            assert!(!settings.check_for_updates, "no check may run in this test");
            assert_eq!(settings.update_channel, None);
            let launched = followed_channel(None);
            assert_eq!(channel_in_use(cx), launched);
            install(cx, &settings);

            let picked = match launched {
                UpdateChannel::Stable => UpdateChannel::Beta,
                UpdateChannel::Beta => UpdateChannel::Stable,
            };
            set_update_channel(picked, false, cx);
            let committed = AppState::try_read(cx).unwrap().app_settings().clone();
            assert_eq!(committed.update_channel, Some(picked));
            assert_eq!(followed_channel(Some(&committed)), picked);
            assert_eq!(channel_in_use(cx), picked);
            assert_eq!(
                crate::services::diagnostics::collect(cx).app.update_channel,
                Some(picked),
                "the report reflects the live switched channel immediately"
            );
        });
    }

    fn sign_zip_for_channel_test(zip_bytes: &[u8]) -> (String, String, String) {
        use base64::Engine as _;
        use ed25519_compact::{KeyPair, Seed};

        let keypair = KeyPair::from_seed(Seed::new([19u8; 32]));
        let key_id = [0x99, 0x88, 0x77, 0x66, 0x55, 0x44, 0x33, 0x22];
        let mut pub_bin = Vec::with_capacity(42);
        pub_bin.extend_from_slice(b"Ed");
        pub_bin.extend_from_slice(&key_id);
        pub_bin.extend_from_slice(keypair.pk.as_ref());
        let public_key = base64::engine::general_purpose::STANDARD.encode(&pub_bin);

        let zip_digest = Sha256::digest(zip_bytes);
        let zip_sha = zip_digest.iter().fold(String::new(), |mut acc, b| {
            use std::fmt::Write as _;
            let _ = write!(acc, "{b:02x}");
            acc
        });
        let raw_sig = keypair.sk.sign(zip_digest, None);
        let mut sig_bin = Vec::with_capacity(74);
        sig_bin.extend_from_slice(b"ED");
        sig_bin.extend_from_slice(&key_id);
        sig_bin.extend_from_slice(raw_sig.as_ref());
        let sig_b64 = base64::engine::general_purpose::STANDARD.encode(&sig_bin);
        let trusted =
            "timestamp:1710000000\tfile:FluentLogi-99.2.0-beta.1-windows-x64-portable.zip\thashed";
        let mut global_msg = Vec::from(raw_sig.as_ref());
        global_msg.extend_from_slice(trusted.as_bytes());
        let global_b64 = base64::engine::general_purpose::STANDARD
            .encode(keypair.sk.sign(&global_msg, None).as_ref());
        let minisig = format!(
            "untrusted comment: test\n{sig_b64}\ntrusted comment: {trusted}\n{global_b64}\n"
        );
        (public_key, zip_sha, minisig)
    }

    #[test]
    fn live_channel_manifest_source_switches_channels_and_busts_cdn_cache_without_restart() {
        let zip_bytes = make_valid_portable_zip_for_driver_test();
        let (public_key, zip_sha, minisig) = sign_zip_for_channel_test(&zip_bytes);

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        let observed_paths: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let paths_log = observed_paths.clone();
        let server_base = base_url.clone();
        let zip_len = zip_bytes.len();
        let server = std::thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut incoming = [0u8; 2048];
                let n = stream.read(&mut incoming).unwrap_or(0);
                let first_line = std::str::from_utf8(&incoming[..n])
                    .unwrap_or("")
                    .lines()
                    .next()
                    .unwrap_or("");
                let target_uri = first_line.split(' ').nth(1).unwrap_or("").to_owned();
                paths_log.lock().unwrap().push(target_uri.clone());

                let (ver, chan) = if target_uri.starts_with("/channels/beta/latest.json") {
                    ("99.2.0-beta.1", "beta")
                } else {
                    ("0.11.0", "stable")
                };
                let body = serde_json::json!({
                    "schema_version": 1,
                    "version": ver,
                    "channel": chan,
                    "assets": [{
                        "name": format!("FluentLogi-{ver}-windows-x64-portable.zip"),
                        "url": format!("{server_base}/FluentLogi-{ver}-windows-x64-portable.zip"),
                        "signature": minisig,
                        "os": "windows",
                        "arch": "x86_64",
                        "format": "zip",
                        "size": zip_len,
                        "sha256": zip_sha
                    }]
                })
                .to_string();
                let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                stream.write_all(header.as_bytes()).unwrap();
                stream.write_all(body.as_bytes()).unwrap();
            }
        });

        let atom = ChannelAtom::new(UpdateChannel::Stable);
        let dyn_source = ChannelManifestSource::portable_zip(&base_url, atom.clone(), "x86_64");
        let cfg = EngineConfig::new(Version::new(0, 12, 1))
            .verification(Verification::Strict)
            .minisign_public_key(&public_key);
        let engine = UpdateEngine::new(dyn_source, cfg);

        assert!(engine.check().unwrap().is_none());

        atom.set(UpdateChannel::Beta);
        let found = engine
            .check()
            .unwrap()
            .expect("live switch to Beta must find 99.2.0-beta.1");
        assert_eq!(found.version.to_string(), "99.2.0-beta.1");

        server.join().unwrap();
        let recorded = observed_paths.lock().unwrap().clone();
        assert_eq!(recorded.len(), 2);
        assert!(
            recorded[0].starts_with("/channels/stable/latest.json?cb="),
            "expected cache-busted stable query, got {}",
            recorded[0]
        );
        assert!(
            recorded[1].starts_with("/channels/beta/latest.json?cb="),
            "expected cache-busted beta query, got {}",
            recorded[1]
        );
        assert_ne!(recorded[0], recorded[1]);
    }

    /// A save the config refuses keeps the configured value; that retained
    /// value is what `set_auto_install_updates` mirrors into Sparkle afterwards.
    #[gpui::test]
    fn a_refused_save_keeps_the_configured_auto_install(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let (commands, _) = tokio::sync::mpsc::unbounded_channel();
            let resolver = AssetResolver::new();
            let state = cx.new(|_| {
                AppState::new(Sources {
                    persistence: ConfigPersistence::ReadOnly("read-only".into()),
                    ..Sources::in_memory(Config::ephemeral(), &resolver, commands)
                })
            });
            AppState::set_global(state, cx);
            let settings = AppState::try_read(cx).unwrap().app_settings().clone();
            assert!(!settings.check_for_updates, "no check may run in this test");
            install(cx, &settings);

            let configured = settings.auto_install_updates;
            set_auto_install_updates(!configured, cx);
            assert_eq!(
                AppState::try_read(cx)
                    .unwrap()
                    .app_settings()
                    .auto_install_updates,
                configured
            );
        });
    }

    #[test]
    fn default_update_feed_uses_fluentlogi_github_and_embedded_minisign_key() {
        use openlogi_core::update_feed::DEFAULT_UPDATE_BASE_URL;
        assert_eq!(
            manifest_host_from_url(DEFAULT_UPDATE_BASE_URL).unwrap(),
            "raw.githubusercontent.com"
        );
        assert_eq!(
            UpdateChannel::Stable.manifest_url(DEFAULT_UPDATE_BASE_URL),
            "https://raw.githubusercontent.com/scorpion421/FluentLogi/update-feed/channels/stable/latest.json"
        );
        assert_eq!(
            UpdateChannel::Beta.manifest_url(DEFAULT_UPDATE_BASE_URL),
            "https://raw.githubusercontent.com/scorpion421/FluentLogi/update-feed/channels/beta/latest.json"
        );
        let key = minisign_public_key().expect("default minisign public key must be embedded");
        assert!(
            key.starts_with("RW"),
            "unexpected minisign public key: {key}"
        );
    }
}
