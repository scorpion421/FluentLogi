//! Self-contained Windows portable `.zip` update driver, archive extractor,
//! and detached in-place file applier.
//!
//! Portable Windows copies carry `fluentlogi-installation.json` (`"source":
//! "windows-portable"`) next to `FluentLogi.exe` and keep `config.toml`,
//! `locales\`, `data\`, and `state\` inside their own folder. Running the
//! `.msi` installer from a portable copy would register a separate per-user
//! installation under `%LocalAppData%\Programs\FluentLogi` instead of updating
//! the portable directory.
//!
//! Because `gpui-updater-core` on Windows rejects `.zip` artifacts (`expected
//! .exe or .msi`), portable copies delegate to [`PortableZipDriver`]:
//!
//! 1. **Check & verify**: Uses `gpui_updater::UpdateEngine` with
//!    `Verification::Strict` (requiring both SHA-256 and Ed25519 minisign
//!    verification against FluentLogi's embedded public key) while filtering
//!    `latest.json` strictly to `os = "windows"`, matching `arch`,
//!    `format = "zip"`, and `-portable.zip` asset names. `.msi` assets are
//!    never matched or executed.
//! 2. **Stage & validate**: Extracts the verified `-portable.zip` in pure Rust
//!    into a temporary staging folder under `%TEMP%`, verifies CRC-32 and byte
//!    lengths for every entry, rejects path traversal, checks that core
//!    portable binaries and `fluentlogi-installation.json` are present, copies
//!    the running `FluentLogi.exe` to `<stage>\fluentlogi-updater-helper.exe`,
//!    and writes `<stage>\fluentlogi-portable-update.json`.
//! 3. **Apply & relaunch**: On restart, `fluentlogi-updater-helper.exe` runs
//!    from `%TEMP%`, waits for the GUI process to exit, stops any running
//!    `fluentlogi-agent.exe` or `fluentlogi-overlay.exe` belonging to that
//!    portable folder, overlays updated application files without touching
//!    `config.toml`, `data\`, `state\`, or extra user files, and relaunches
//!    `<portable_root>\FluentLogi.exe`.

use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use gpui_updater::{
    DriverEvent, DriverEvents, EngineConfig, Release, StaticManifestSource, UpdateDriver,
    UpdateEngine, UpdateSource,
};
use openlogi_core::paths::PORTABLE_MARKER_FILE;
use openlogi_core::update_feed::UpdateChannel;
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc::UnboundedSender;

/// CLI flag passed to the temporary helper copy in `%TEMP%` to apply a staged
/// portable update after the parent GUI exits.
pub const APPLY_PORTABLE_UPDATE_ARG: &str = "--apply-portable-update";

/// File name of the temporary helper copy placed in the staging directory.
///
/// When GPUI's generic `cx.restart()` invokes `cx.set_restart_path` without
/// custom arguments, the helper detects its own executable name plus the
/// sibling [`STAGE_MANIFEST_NAME`] file and runs the staged update job.
pub const HELPER_EXE_NAME: &str = "fluentlogi-updater-helper.exe";

/// JSON job manifest written next to [`HELPER_EXE_NAME`].
pub const STAGE_MANIFEST_NAME: &str = "fluentlogi-portable-update.json";

/// Prefix for temporary staging folders under `%TEMP%`.
const STAGE_DIR_PREFIX: &str = "fluentlogi-portable-update-";

/// Maximum total uncompressed payload accepted from a portable `.zip` (`1 GiB`).
const MAX_PORTABLE_UNCOMPRESSED_BYTES: u64 = 1024 * 1024 * 1024;

/// ZIP signatures.
const ZIP_LOCAL_HEADER_SIG: u32 = 0x0403_4b50;
const ZIP_CENTRAL_HEADER_SIG: u32 = 0x0201_4b50;
const ZIP_EOCD_SIG: u32 = 0x0605_4b50;
const ZIP_EOCD64_LOCATOR_SIG: u32 = 0x0706_4b50;
const ZIP_EOCD64_SIG: u32 = 0x0606_4b50;
const ZIP64_EXTRA_HEADER_ID: u16 = 0x0001;

/// Serialized portable self-update job consumed by [`HELPER_EXE_NAME`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PortableUpdateJob {
    /// PID of the GUI process that staged the update and is exiting.
    pub wait_pid: u32,
    /// Directory holding the extracted and validated new portable files.
    pub payload_dir: PathBuf,
    /// Target portable installation root directory.
    pub target_dir: PathBuf,
    /// Full path to `<target_dir>\FluentLogi.exe` relaunched after applying.
    pub relaunch_exe: PathBuf,
}

/// Paths produced once a verified `-portable.zip` has been extracted and staged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StagedPortableUpdate {
    /// Root staging directory under `%TEMP%`.
    pub stage_dir: PathBuf,
    /// Copy of the running GUI executable outside `target_dir`.
    pub helper_exe: PathBuf,
    /// Path to [`STAGE_MANIFEST_NAME`] inside `stage_dir`.
    pub manifest_path: PathBuf,
}

/// Build the [`StaticManifestSource`] used exclusively by Windows portable
/// installations.
///
/// Requires `os = "windows"`, `arch = arch`, `format = "zip"`, and an asset
/// filename containing `"-portable.zip"` (case-insensitive), ensuring `.msi`
/// installers are never selected even when both formats share `latest.json`.
#[must_use]
pub fn portable_manifest_source(
    manifest_url: impl Into<String>,
    arch: &str,
) -> StaticManifestSource {
    StaticManifestSource::new(manifest_url)
        .os("windows")
        .arch(arch)
        .format("zip")
        .asset_contains("-portable.zip")
}

/// Build the [`StaticManifestSource`] used by installed (non-portable) builds.
#[must_use]
pub fn standard_manifest_source(
    manifest_url: impl Into<String>,
    os: &str,
    arch: &str,
    format: &str,
) -> StaticManifestSource {
    let source = StaticManifestSource::new(manifest_url)
        .os(os)
        .arch(arch)
        .format(format);
    if os.eq_ignore_ascii_case("windows") && format.eq_ignore_ascii_case("msi") {
        source.asset_contains(".msi")
    } else {
        source
    }
}

/// Shared atomic holder for the active [`UpdateChannel`] and a monotonic
/// cache-busting counter so switching between `Stable` and `Beta` takes effect
/// immediately at runtime without restarting FluentLogi.
#[derive(Clone, Debug)]
pub struct ChannelAtom {
    channel: Arc<AtomicU8>,
    cache_bust_seq: Arc<AtomicU64>,
}

impl ChannelAtom {
    const STABLE: u8 = 0;
    const BETA: u8 = 1;

    /// Initialize an atomic channel tracker starting on `channel`.
    #[must_use]
    pub fn new(channel: UpdateChannel) -> Self {
        Self {
            channel: Arc::new(AtomicU8::new(Self::encode(channel))),
            cache_bust_seq: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Read the currently active [`UpdateChannel`].
    #[must_use]
    pub fn get(&self) -> UpdateChannel {
        match self.channel.load(Ordering::Acquire) {
            Self::BETA => UpdateChannel::Beta,
            _ => UpdateChannel::Stable,
        }
    }

    /// Switch the active [`UpdateChannel`] in place for subsequent checks.
    pub fn set(&self, channel: UpdateChannel) {
        self.channel.store(Self::encode(channel), Ordering::Release);
    }

    /// Append a unique `cb=<epoch_ms>-<seq>` query parameter to `manifest_url`
    /// so Fastly (`Cache-Control: max-age=300` on `raw.githubusercontent.com`)
    /// and intermediate HTTP caches serve the freshest `latest.json`.
    #[must_use]
    pub fn cache_busted_url(&self, manifest_url: &str) -> String {
        let seq = self.cache_bust_seq.fetch_add(1, Ordering::Relaxed) + 1;
        let epoch_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_millis());
        let separator = if manifest_url.contains('?') { '&' } else { '?' };
        format!("{manifest_url}{separator}cb={epoch_ms}-{seq}")
    }

    const fn encode(channel: UpdateChannel) -> u8 {
        match channel {
            UpdateChannel::Stable => Self::STABLE,
            UpdateChannel::Beta => Self::BETA,
        }
    }
}

/// Target package flavor selected from a channel's `latest.json`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ManifestTarget {
    /// Windows portable `.zip` installation (`-portable.zip`).
    PortableZip { arch: &'static str },
    /// Standard per-OS installed package (`.msi`, `.dmg`, `.tar.gz`).
    Installed {
        os: &'static str,
        arch: &'static str,
        format: &'static str,
    },
}

/// Dynamic [`UpdateSource`] that resolves the active [`UpdateChannel`] from a
/// shared [`ChannelAtom`] on every check and busts CDN manifest caching.
pub struct ChannelManifestSource {
    base_url: String,
    atom: ChannelAtom,
    target: ManifestTarget,
}

impl ChannelManifestSource {
    /// Build a live channel-aware manifest source for Windows portable copies.
    #[must_use]
    pub fn portable_zip(
        base_url: impl Into<String>,
        atom: ChannelAtom,
        arch: &'static str,
    ) -> Self {
        Self {
            base_url: base_url.into(),
            atom,
            target: ManifestTarget::PortableZip { arch },
        }
    }

    /// Build a live channel-aware manifest source for standard installed builds.
    #[must_use]
    pub fn installed(
        base_url: impl Into<String>,
        atom: ChannelAtom,
        os: &'static str,
        arch: &'static str,
        format: &'static str,
    ) -> Self {
        Self {
            base_url: base_url.into(),
            atom,
            target: ManifestTarget::Installed { os, arch, format },
        }
    }
}

impl UpdateSource for ChannelManifestSource {
    fn fetch_latest(&self) -> gpui_updater::Result<Release> {
        let channel = self.atom.get();
        let manifest_url = self
            .atom
            .cache_busted_url(&channel.manifest_url(&self.base_url));
        match self.target {
            ManifestTarget::PortableZip { arch } => {
                portable_manifest_source(manifest_url, arch).fetch_latest()
            }
            ManifestTarget::Installed { os, arch, format } => {
                standard_manifest_source(manifest_url, os, arch, format).fetch_latest()
            }
        }
    }
}

/// Whether `artifact_name_or_path` is an allowed Windows portable ZIP asset
/// (must end in `.zip` and never `.msi` or `.exe`).
#[must_use]
pub fn is_valid_portable_zip_asset(path: &Path) -> bool {
    path.file_name().is_some()
        && path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
}

/// GPUI [`UpdateDriver`] that checks, verifies, extracts, stages, and applies
/// signed `-portable.zip` updates in place for Windows portable copies.
pub struct PortableZipDriver {
    engine: Arc<UpdateEngine<Box<dyn UpdateSource>>>,
    portable_root: PathBuf,
    events: Option<DriverEvents>,
    available: Arc<Mutex<Option<Release>>>,
    staged: Arc<Mutex<Option<StagedPortableUpdate>>>,
    busy: Arc<AtomicBool>,
    recheck_requested: Arc<AtomicBool>,
    relaunch_tx: UnboundedSender<StagedPortableUpdate>,
}

impl PortableZipDriver {
    /// Construct a new portable `.zip` driver targeting `portable_root`.
    #[must_use]
    pub fn new<S: UpdateSource>(
        source: S,
        config: EngineConfig,
        portable_root: PathBuf,
        relaunch_tx: UnboundedSender<StagedPortableUpdate>,
    ) -> Self {
        let boxed: Box<dyn UpdateSource> = Box::new(source);
        Self {
            engine: Arc::new(UpdateEngine::new(boxed, config)),
            portable_root,
            events: None,
            available: Arc::new(Mutex::new(None)),
            staged: Arc::new(Mutex::new(None)),
            busy: Arc::new(AtomicBool::new(false)),
            recheck_requested: Arc::new(AtomicBool::new(false)),
            relaunch_tx,
        }
    }

    /// Path to the staged `fluentlogi-updater-helper.exe`, once an update has
    /// reached `UpdateStatus::Staged`.
    #[must_use]
    pub fn staged_helper_path(&self) -> Option<PathBuf> {
        self.staged
            .lock()
            .ok()
            .and_then(|guard| guard.as_ref().map(|s| s.helper_exe.clone()))
    }

    /// Report a failure from the foreground relaunch handoff if spawning the
    /// helper process ever fails.
    pub fn report_relaunch_error(&self, message: String) {
        if let Some(events) = &self.events {
            events.emit(DriverEvent::Failed(message));
        }
    }
}

impl UpdateDriver for PortableZipDriver {
    fn start(&mut self, events: DriverEvents) {
        self.events = Some(events);
    }

    fn check(&mut self) {
        let Some(events) = self.events.clone() else {
            return;
        };
        if self
            .busy
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            self.recheck_requested.store(true, Ordering::Release);
            return;
        }

        self.recheck_requested.store(false, Ordering::Release);
        events.emit(DriverEvent::Checking);
        let engine = self.engine.clone();
        let available_slot = self.available.clone();
        let busy = self.busy.clone();
        let recheck_requested = self.recheck_requested.clone();
        let worker_events = events.clone();

        if let Err(error) = std::thread::Builder::new()
            .name("fluentlogi-portable-check".to_owned())
            .spawn(move || {
                loop {
                    recheck_requested.store(false, Ordering::Release);
                    let outcome = engine.check();
                    if recheck_requested.swap(false, Ordering::AcqRel) {
                        continue;
                    }
                    busy.store(false, Ordering::Release);
                    match outcome {
                        Ok(Some(release)) => {
                            if !is_valid_portable_zip_asset(Path::new(&release.asset.name)) {
                                worker_events.emit(DriverEvent::Failed(format!(
                                    "refusing non-ZIP update asset '{}' in portable mode",
                                    release.asset.name
                                )));
                                return;
                            }
                            if let Ok(mut guard) = available_slot.lock() {
                                *guard = Some(release.clone());
                            }
                            worker_events.emit(DriverEvent::Found(release));
                        }
                        Ok(None) => {
                            if let Ok(mut guard) = available_slot.lock() {
                                *guard = None;
                            }
                            worker_events.emit(DriverEvent::UpToDate);
                        }
                        Err(error) => {
                            worker_events.emit(DriverEvent::Failed(error.to_string()));
                        }
                    }
                    break;
                }
            })
        {
            self.busy.store(false, Ordering::Release);
            events.emit(DriverEvent::Failed(format!(
                "could not spawn portable update check worker: {error}"
            )));
        }
    }

    fn install(&mut self) {
        let Some(events) = self.events.clone() else {
            return;
        };
        let Some(release) = self.available.lock().ok().and_then(|guard| guard.clone()) else {
            return;
        };
        if self
            .busy
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }

        let initial_total = (release.asset.size > 0).then_some(release.asset.size);
        events.emit(DriverEvent::Downloading {
            downloaded: 0,
            total: initial_total,
        });

        let engine = self.engine.clone();
        let portable_root = self.portable_root.clone();
        let staged_slot = self.staged.clone();
        let busy = self.busy.clone();
        let worker_events = events.clone();

        if let Err(error) = std::thread::Builder::new()
            .name("fluentlogi-portable-install".to_owned())
            .spawn(move || {
                let result = download_verify_and_stage_portable(
                    &engine,
                    &release,
                    &portable_root,
                    &worker_events,
                );
                busy.store(false, Ordering::Release);
                match result {
                    Ok(staged) => {
                        if let Ok(mut guard) = staged_slot.lock() {
                            *guard = Some(staged);
                        }
                        worker_events.emit(DriverEvent::ReadyToRelaunch(release.version));
                    }
                    Err(message) => {
                        worker_events.emit(DriverEvent::Failed(message));
                    }
                }
            })
        {
            self.busy.store(false, Ordering::Release);
            events.emit(DriverEvent::Failed(format!(
                "could not spawn portable update installer worker: {error}"
            )));
        }
    }

    fn relaunch(&mut self) {
        let Some(staged) = self.staged.lock().ok().and_then(|guard| guard.clone()) else {
            return;
        };
        let _ = self.relaunch_tx.send(staged);
    }
}

fn download_verify_and_stage_portable(
    engine: &UpdateEngine<Box<dyn UpdateSource>>,
    release: &Release,
    portable_root: &Path,
    events: &DriverEvents,
) -> Result<StagedPortableUpdate, String> {
    if !is_valid_portable_zip_asset(Path::new(&release.asset.name)) {
        return Err(format!(
            "refusing non-ZIP update asset '{}' in portable mode",
            release.asset.name
        ));
    }

    let mut last_emit = Instant::now();
    let artifact = engine
        .download(release, |downloaded, total| {
            let done = total.is_some_and(|tot| tot > 0 && downloaded >= tot);
            if done || last_emit.elapsed() >= Duration::from_millis(100) {
                last_emit = Instant::now();
                events.emit(DriverEvent::Downloading { downloaded, total });
            }
        })
        .map_err(|error| error.to_string())?;

    events.emit(DriverEvent::Installing);

    let current_exe = std::env::current_exe()
        .map_err(|error| format!("could not resolve current executable path: {error}"))?;
    let wait_pid = std::process::id();
    let staged = stage_verified_portable_zip(&artifact, portable_root, &current_exe, wait_pid);

    // Clean up the verified download archive (and its temp gpui-updater folder
    // if empty) regardless of whether extraction succeeded.
    let download_parent = artifact.parent().map(Path::to_path_buf);
    let _ = fs::remove_file(&artifact);
    if let Some(parent) = download_parent
        && parent
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|name| name.starts_with("gpui-updater-"))
    {
        let _ = fs::remove_dir(&parent);
    }

    staged
}

/// Extract a verified `-portable.zip`, validate its portable bundle structure,
/// copy `current_exe` to `<stage_dir>\fluentlogi-updater-helper.exe`, and write
/// `<stage_dir>\fluentlogi-portable-update.json`.
pub fn stage_verified_portable_zip(
    zip_artifact: &Path,
    portable_root: &Path,
    current_exe: &Path,
    wait_pid: u32,
) -> Result<StagedPortableUpdate, String> {
    if !is_valid_portable_zip_asset(zip_artifact) {
        return Err(format!(
            "portable updater only accepts .zip archives, got {}",
            zip_artifact.display()
        ));
    }
    probe_directory_writable(portable_root)?;

    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let stage_dir = std::env::temp_dir().join(format!("{STAGE_DIR_PREFIX}{wait_pid}-{nanos}"));
    let payload_dir = stage_dir.join("payload");
    fs::create_dir_all(&payload_dir)
        .map_err(|error| format!("could not create portable staging folder: {error}"))?;

    let stage_result = (|| -> Result<StagedPortableUpdate, String> {
        extract_portable_zip(zip_artifact, &payload_dir)?;
        validate_extracted_portable_payload(&payload_dir)?;

        let helper_exe = stage_dir.join(HELPER_EXE_NAME);
        fs::copy(current_exe, &helper_exe).map_err(|error| {
            format!(
                "could not stage portable update helper {}: {error}",
                helper_exe.display()
            )
        })?;

        let job = PortableUpdateJob {
            wait_pid,
            payload_dir: payload_dir.clone(),
            target_dir: portable_root.to_path_buf(),
            relaunch_exe: portable_root.join("FluentLogi.exe"),
        };
        let manifest_json = serde_json::to_vec_pretty(&job)
            .map_err(|error| format!("could not serialize portable update job: {error}"))?;
        let manifest_path = stage_dir.join(STAGE_MANIFEST_NAME);
        fs::write(&manifest_path, manifest_json).map_err(|error| {
            format!(
                "could not write portable update manifest {}: {error}",
                manifest_path.display()
            )
        })?;

        Ok(StagedPortableUpdate {
            stage_dir: stage_dir.clone(),
            helper_exe,
            manifest_path,
        })
    })();

    if stage_result.is_err() {
        let _ = fs::remove_dir_all(&stage_dir);
    }
    stage_result
}

fn probe_directory_writable(dir: &Path) -> Result<(), String> {
    if !dir.is_dir() {
        return Err(format!(
            "portable root directory does not exist: {}",
            dir.display()
        ));
    }
    let probe = dir.join(format!(".fluentlogi-write-probe-{}", std::process::id()));
    File::create(&probe)
        .and_then(|mut file| {
            file.write_all(b"ok")?;
            file.sync_all()
        })
        .map_err(|error| {
            format!(
                "portable directory {} is not writable: {error}",
                dir.display()
            )
        })?;
    let _ = fs::remove_file(&probe);
    Ok(())
}

/// Validate that `payload_dir` looks like a genuine FluentLogi Windows portable
/// archive before allowing the updater to stage a restart.
pub fn validate_extracted_portable_payload(payload_dir: &Path) -> Result<(), String> {
    for required in [
        "FluentLogi.exe",
        "fluentlogi-agent.exe",
        "fluentlogi-overlay.exe",
        PORTABLE_MARKER_FILE,
    ] {
        let path = payload_dir.join(required);
        let meta = fs::metadata(&path).map_err(|_| {
            format!("portable update archive is missing required file '{required}'")
        })?;
        if !meta.is_file() || meta.len() == 0 {
            return Err(format!(
                "portable update archive contains invalid or empty '{required}'"
            ));
        }
    }

    let marker_bytes = fs::read(payload_dir.join(PORTABLE_MARKER_FILE))
        .map_err(|error| format!("could not read extracted {PORTABLE_MARKER_FILE}: {error}"))?;
    let marker_text = std::str::from_utf8(&marker_bytes)
        .map_err(|_| format!("extracted {PORTABLE_MARKER_FILE} is not valid UTF-8"))?;
    let compact: String = marker_text
        .chars()
        .filter(|ch| !ch.is_whitespace())
        .collect();
    if !compact.contains("\"source\":\"windows-portable\"") {
        return Err(format!(
            "extracted {PORTABLE_MARKER_FILE} does not declare windows-portable"
        ));
    }

    Ok(())
}

/// Relative paths inside a portable root that belong to the user and must never
/// be overwritten or deleted during an in-place portable update.
#[must_use]
pub fn is_protected_user_data_rel_path(rel_path: &Path) -> bool {
    let mut components = rel_path.components();
    let Some(Component::Normal(first)) = components.next() else {
        return false;
    };
    let first_str = first.to_string_lossy();
    if components.next().is_none() && first_str.eq_ignore_ascii_case("config.toml") {
        return true;
    }
    first_str.eq_ignore_ascii_case("data")
        || first_str.eq_ignore_ascii_case("state")
        || first_str.eq_ignore_ascii_case("logs")
}

/// Overlay every extracted application file from `payload_dir` into
/// `target_dir` without deleting extra user files or touching `config.toml`,
/// `data\`, or `state\`.
pub fn apply_payload_to_portable_dir(payload_dir: &Path, target_dir: &Path) -> Result<(), String> {
    if !payload_dir.is_dir() {
        return Err(format!(
            "staged payload directory is missing: {}",
            payload_dir.display()
        ));
    }
    if !target_dir.is_dir() {
        return Err(format!(
            "target portable directory is missing: {}",
            target_dir.display()
        ));
    }

    let mut files = Vec::new();
    collect_payload_files(payload_dir, payload_dir, &mut files)?;
    files.sort();

    for rel_path in files {
        if is_protected_user_data_rel_path(&rel_path) {
            continue;
        }
        let src = payload_dir.join(&rel_path);
        let dst = target_dir.join(&rel_path);
        replace_target_file_with_retry(&src, &dst)?;
    }

    Ok(())
}

fn collect_payload_files(
    root: &Path,
    current: &Path,
    out: &mut Vec<PathBuf>,
) -> Result<(), String> {
    let entries = fs::read_dir(current)
        .map_err(|error| format!("could not read {}: {error}", current.display()))?;
    for entry in entries {
        let entry = entry.map_err(|error| error.to_string())?;
        let path = entry.path();
        let file_type = entry
            .file_type()
            .map_err(|error| format!("could not stat {}: {error}", path.display()))?;
        if file_type.is_dir() {
            collect_payload_files(root, &path, out)?;
        } else if file_type.is_file() {
            let rel = path
                .strip_prefix(root)
                .map_err(|error| error.to_string())?
                .to_path_buf();
            out.push(rel);
        }
    }
    Ok(())
}

fn replace_target_file_with_retry(src: &Path, dst: &Path) -> Result<(), String> {
    let Some(parent) = dst.parent() else {
        return Err(format!("invalid destination path: {}", dst.display()));
    };
    fs::create_dir_all(parent)
        .map_err(|error| format!("could not create directory {}: {error}", parent.display()))?;

    let file_name = dst
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("payload");
    let temp_dst = parent.join(format!(
        ".{file_name}.fluentlogi-new-{}",
        std::process::id()
    ));
    let _ = fs::remove_file(&temp_dst);
    fs::copy(src, &temp_dst).map_err(|error| {
        format!(
            "could not write temporary update file {}: {error}",
            temp_dst.display()
        )
    })?;

    let max_attempts = 60;
    let mut last_error = String::new();
    for attempt in 0..max_attempts {
        match fs::rename(&temp_dst, dst) {
            Ok(()) => return Ok(()),
            Err(error) => {
                last_error = error.to_string();
                // After 1 second of direct overwrite retries, try the Windows
                // rename-aside fallback (`<file>.old`) in case a background
                // image section or scanner still holds `dst` open.
                if attempt >= 10 && dst.exists() && try_rename_aside_swap(&temp_dst, dst).is_ok() {
                    return Ok(());
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }

    let _ = fs::remove_file(&temp_dst);
    Err(format!(
        "could not replace {} after {} retries: {last_error}",
        dst.display(),
        max_attempts
    ))
}

fn try_rename_aside_swap(temp_dst: &Path, dst: &Path) -> io::Result<()> {
    let old_backup = append_old_suffix(dst);
    let _ = fs::remove_file(&old_backup);
    fs::rename(dst, &old_backup)?;
    match fs::rename(temp_dst, dst) {
        Ok(()) => {
            let _ = fs::remove_file(&old_backup);
            Ok(())
        }
        Err(error) => {
            let _ = fs::rename(&old_backup, dst);
            Err(error)
        }
    }
}

fn append_old_suffix(path: &Path) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(".old");
    PathBuf::from(os)
}

/// Best-effort startup sweep that deletes leftover `*.exe.old` backups inside
/// `portable_root` and stale `fluentlogi-portable-update-*` folders in `%TEMP%`.
pub fn cleanup_stale_portable_update_artifacts(portable_root: Option<&Path>) {
    if let Some(root) = portable_root {
        for rel in [
            "FluentLogi.exe.old",
            "fluentlogi-agent.exe.old",
            "fluentlogi-overlay.exe.old",
            r"bin\fluentlogi.exe.old",
        ] {
            let candidate = root.join(rel);
            if candidate.is_file() {
                let _ = fs::remove_file(candidate);
            }
        }
    }

    let cutoff = SystemTime::now().checked_sub(Duration::from_hours(2));
    let Ok(entries) = fs::read_dir(std::env::temp_dir()) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if !name_str.starts_with(STAGE_DIR_PREFIX) {
            continue;
        }
        let stale = cutoff.is_some_and(|limit| {
            entry
                .metadata()
                .and_then(|meta| meta.modified())
                .is_ok_and(|modified| modified < limit)
        });
        if stale {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

/// Check at the very start of `main()` whether this process was launched as the
/// temporary `%TEMP%\...\fluentlogi-updater-helper.exe` applier.
///
/// Returns `Ok(true)` when this process handled a portable update job and
/// `main()` must exit immediately without opening windows or acquiring the
/// single-instance lock.
pub fn maybe_run_staged_helper() -> anyhow::Result<bool> {
    let Some(manifest_path) = detect_staged_helper_manifest() else {
        return Ok(false);
    };
    run_portable_update_job_from_manifest(&manifest_path)?;
    Ok(true)
}

fn detect_staged_helper_manifest() -> Option<PathBuf> {
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        if arg == APPLY_PORTABLE_UPDATE_ARG {
            return args.next().map(PathBuf::from);
        }
    }

    let current_exe = std::env::current_exe().ok()?;
    let exe_name = current_exe.file_name()?.to_str()?;
    if exe_name.eq_ignore_ascii_case(HELPER_EXE_NAME) {
        let candidate = current_exe.parent()?.join(STAGE_MANIFEST_NAME);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn run_portable_update_job_from_manifest(manifest_path: &Path) -> anyhow::Result<()> {
    let bytes = fs::read(manifest_path)
        .map_err(|error| anyhow::anyhow!("could not read {}: {error}", manifest_path.display()))?;
    let job: PortableUpdateJob = serde_json::from_slice(&bytes)
        .map_err(|error| anyhow::anyhow!("invalid portable update manifest: {error}"))?;

    let stage_dir = manifest_path.parent().map(Path::to_path_buf);

    wait_for_pid_exit(job.wait_pid, Duration::from_secs(15));
    stop_processes_under_portable_root(&job.target_dir);

    if let Err(error) = apply_payload_to_portable_dir(&job.payload_dir, &job.target_dir) {
        if let Some(dir) = &stage_dir {
            let _ = fs::write(dir.join("apply-error.log"), &error);
        }
        // Still attempt to relaunch the existing executable so the user is not
        // left without a running app.
        let _ = spawn_relaunched_portable_gui(&job.relaunch_exe, &job.target_dir);
        anyhow::bail!("{error}");
    }

    let _ = fs::remove_dir_all(&job.payload_dir);
    let _ = fs::remove_file(manifest_path);

    spawn_relaunched_portable_gui(&job.relaunch_exe, &job.target_dir).map_err(|error| {
        anyhow::anyhow!("could not relaunch {}: {error}", job.relaunch_exe.display())
    })?;

    Ok(())
}

fn spawn_relaunched_portable_gui(relaunch_exe: &Path, target_dir: &Path) -> io::Result<()> {
    let mut cmd = std::process::Command::new(relaunch_exe);
    cmd.current_dir(target_dir);
    let _child = cmd.spawn()?;
    Ok(())
}

/// Spawn `staged.helper_exe` from `%TEMP%` without a console window so the
/// caller can quit `FluentLogi.exe` and let the helper replace the portable
/// directory in place.
pub fn spawn_staged_helper_process(staged: &StagedPortableUpdate) -> Result<(), String> {
    let mut cmd = std::process::Command::new(&staged.helper_exe);
    cmd.arg(APPLY_PORTABLE_UPDATE_ARG)
        .arg(&staged.manifest_path)
        .current_dir(std::env::temp_dir())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt as _;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    cmd.spawn()
        .map(|_| ())
        .map_err(|error| format!("could not launch {}: {error}", staged.helper_exe.display()))
}

/// Normalize a Windows filesystem path for case-insensitive containment checks,
/// stripping verbatim `\\?\` prefixes and trailing separators.
#[must_use]
pub fn normalize_windows_compare_path(path: &Path) -> String {
    let resolved = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let mut text = resolved.to_string_lossy().replace('/', "\\");
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        text = format!(r"\\{rest}");
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        text = rest.to_owned();
    }
    while text.len() > 3 && text.ends_with('\\') {
        text.pop();
    }
    text.to_lowercase()
}

/// Return `true` when `candidate` equals `dir` or lives strictly beneath `dir`
/// under Windows case-insensitive path semantics (rejecting sibling prefix
/// collisions such as `FluentLogiBackup` vs `FluentLogi`).
#[must_use]
pub fn path_is_within_portable_dir(candidate: &Path, dir: &Path) -> bool {
    let cand = normalize_windows_compare_path(candidate);
    let root = normalize_windows_compare_path(dir);
    if root.is_empty() {
        return false;
    }
    cand == root || (cand.starts_with(&root) && cand.as_bytes().get(root.len()) == Some(&b'\\'))
}

#[cfg(target_os = "windows")]
#[expect(
    unsafe_code,
    reason = "OpenProcess(SYNCHRONIZE) + WaitForSingleObject waits for the parent GUI PID to exit"
)]
fn wait_for_pid_exit(pid: u32, timeout: Duration) {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
    };

    if pid == 0 || pid == std::process::id() {
        return;
    }
    // SAFETY: opening parent process handle for synchronization only.
    let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
    if handle.is_null() {
        return;
    }
    let timeout_ms = u32::try_from(timeout.as_millis()).unwrap_or(15_000);
    // SAFETY: handle is valid and closed right after waiting.
    unsafe {
        let _ = WaitForSingleObject(handle, timeout_ms);
        CloseHandle(handle);
    }
}

#[cfg(not(target_os = "windows"))]
fn wait_for_pid_exit(_pid: u32, _timeout: Duration) {}

#[cfg(target_os = "windows")]
#[expect(
    unsafe_code,
    reason = "Win32 process enumeration and graceful WM_CLOSE / TerminateProcess teardown scoped to portable_root"
)]
fn stop_processes_under_portable_root(portable_root: &Path) {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, TerminateProcess, WaitForSingleObject,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        FindWindowW, GetWindowThreadProcessId, PostMessageW, WM_CLOSE,
    };

    if pids_within_portable_root(portable_root).is_empty() {
        return;
    }

    // Ask the tray window to shut down cleanly first (removes the tray icon and
    // resets HID++ 0x2121 wheel diversion back to 1x OS mode) when it belongs
    // to this portable directory.
    let class_name: Vec<u16> = "FluentLogiAgentTray"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: class_name is NUL-terminated UTF-16.
    let tray_hwnd = unsafe { FindWindowW(class_name.as_ptr(), std::ptr::null()) };
    if !tray_hwnd.is_null() {
        let mut tray_pid: u32 = 0;
        // SAFETY: tray_hwnd was just returned by FindWindowW; tray_pid is a stack u32.
        unsafe {
            GetWindowThreadProcessId(tray_hwnd, &raw mut tray_pid);
        }
        let belongs_to_root = query_process_image_path(tray_pid)
            .is_none_or(|exe| path_is_within_portable_dir(&exe, portable_root));
        if belongs_to_root {
            // SAFETY: queuing WM_CLOSE asynchronously to the hidden tray HWND.
            unsafe {
                let _ = PostMessageW(tray_hwnd, WM_CLOSE, 0, 0);
            }
        }
    }

    // Wait up to 8.0 seconds (160 * 50 ms) for the background agent to drain
    // active HID++ sessions and restore `0x2121 HiResWheel` back to standard
    // 1x native OS reporting before falling back to `TerminateProcess`. Exits
    // immediately as soon as all processes under `portable_root` terminate.
    for _ in 0..160 {
        if pids_within_portable_root(portable_root).is_empty() {
            std::thread::sleep(Duration::from_millis(150));
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }

    for pid in pids_within_portable_root(portable_root) {
        // SAFETY: opening a sibling process inside portable_root with terminate + synchronize rights.
        let handle = unsafe { OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, 0, pid) };
        if !handle.is_null() {
            // SAFETY: handle is valid and closed immediately after waiting.
            unsafe {
                let _ = TerminateProcess(handle, 0);
                let _ = WaitForSingleObject(handle, 2_000);
                CloseHandle(handle);
            }
        }
    }
    std::thread::sleep(Duration::from_millis(150));
}

#[cfg(not(target_os = "windows"))]
fn stop_processes_under_portable_root(_portable_root: &Path) {}

#[cfg(target_os = "windows")]
#[expect(
    unsafe_code,
    reason = "CreateToolhelp32Snapshot process scan filtered by QueryFullProcessImageNameW under portable_root"
)]
fn pids_within_portable_root(portable_root: &Path) -> Vec<u32> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };

    let self_pid = std::process::id();
    // SAFETY: read-only snapshot of running processes; handle is closed before return.
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot.is_null() || snapshot == INVALID_HANDLE_VALUE {
        return Vec::new();
    }
    let Ok(entry_size) = u32::try_from(std::mem::size_of::<PROCESSENTRY32W>()) else {
        // SAFETY: snapshot is valid.
        unsafe { CloseHandle(snapshot) };
        return Vec::new();
    };
    let mut entry = PROCESSENTRY32W {
        dwSize: entry_size,
        cntUsage: 0,
        th32ProcessID: 0,
        th32DefaultHeapID: 0,
        th32ModuleID: 0,
        cntThreads: 0,
        th32ParentProcessID: 0,
        pcPriClassBase: 0,
        dwFlags: 0,
        szExeFile: [0; 260],
    };

    let mut matching = Vec::new();
    // SAFETY: snapshot and entry are valid.
    if unsafe { Process32FirstW(snapshot, &raw mut entry) } != 0 {
        loop {
            let pid = entry.th32ProcessID;
            if pid != 0 && pid != self_pid {
                let len = entry
                    .szExeFile
                    .iter()
                    .position(|&ch| ch == 0)
                    .unwrap_or(entry.szExeFile.len());
                let exe_name = String::from_utf16_lossy(&entry.szExeFile[..len]);
                if is_fluentlogi_suite_exe_name(&exe_name)
                    && let Some(full_path) = query_process_image_path(pid)
                    && path_is_within_portable_dir(&full_path, portable_root)
                {
                    matching.push(pid);
                }
            }
            // SAFETY: snapshot and entry remain valid.
            if unsafe { Process32NextW(snapshot, &raw mut entry) } == 0 {
                break;
            }
        }
    }
    // SAFETY: snapshot is valid.
    unsafe { CloseHandle(snapshot) };
    matching
}

#[cfg(target_os = "windows")]
fn is_fluentlogi_suite_exe_name(name: &str) -> bool {
    name.eq_ignore_ascii_case("FluentLogi.exe")
        || name.eq_ignore_ascii_case("fluentlogi-desktop.exe")
        || name.eq_ignore_ascii_case("fluentlogi-agent.exe")
        || name.eq_ignore_ascii_case("fluentlogi-overlay.exe")
        || name.eq_ignore_ascii_case("fluentlogi.exe")
}

#[cfg(target_os = "windows")]
#[expect(
    unsafe_code,
    reason = "OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION) + QueryFullProcessImageNameW read-only query"
)]
fn query_process_image_path(pid: u32) -> Option<PathBuf> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
    };

    if pid == 0 {
        return None;
    }
    // SAFETY: PROCESS_QUERY_LIMITED_INFORMATION succeeds across UIPI for same-user processes.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return None;
    }
    let mut buf = vec![0u16; 1024];
    let mut size: u32 = 1024;
    // SAFETY: handle is valid, buf has capacity 1024 UTF-16 code units, and handle is closed immediately.
    let ok = unsafe { QueryFullProcessImageNameW(handle, 0, buf.as_mut_ptr(), &raw mut size) };
    // SAFETY: handle was opened by OpenProcess above.
    unsafe { CloseHandle(handle) };
    if ok == 0 || size == 0 {
        return None;
    }
    let slice = buf.get(..usize::try_from(size).ok()?)?;
    Some(PathBuf::from(String::from_utf16_lossy(slice)))
}

// ---------------------------------------------------------------------------
// Pure-Rust ZIP Central-Directory extractor (Store + Deflate + ZIP64 + CRC32)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct ZipCentralEntry {
    rel_path: PathBuf,
    method: u16,
    crc32: u32,
    compressed_size: u64,
    uncompressed_size: u64,
    local_header_offset: u64,
}

/// Extract a standard `.zip` archive (such as those built by PowerShell
/// `Compress-Archive` / `.NET ZipArchive`) into `dest_dir`, verifying CRC-32
/// and uncompressed byte counts for every file and rejecting path traversal.
pub fn extract_portable_zip(zip_path: &Path, dest_dir: &Path) -> Result<(), String> {
    let mut file = File::open(zip_path)
        .map_err(|error| format!("could not open archive {}: {error}", zip_path.display()))?;
    let file_len = file
        .metadata()
        .map_err(|error| format!("could not stat archive {}: {error}", zip_path.display()))?
        .len();
    if file_len < 22 {
        return Err("ZIP archive is truncated (smaller than End of Central Directory)".to_owned());
    }

    let (cd_offset, cd_size, entry_count) = locate_central_directory(&mut file, file_len)?;
    let mut entries =
        parse_central_directory(&mut file, file_len, cd_offset, cd_size, entry_count)?;
    strip_single_top_level_wrapper_if_present(&mut entries);

    let mut total_uncompressed: u64 = 0;
    for entry in &entries {
        total_uncompressed = total_uncompressed
            .checked_add(entry.uncompressed_size)
            .ok_or_else(|| "ZIP uncompressed size overflow".to_owned())?;
        if total_uncompressed > MAX_PORTABLE_UNCOMPRESSED_BYTES {
            return Err("ZIP payload exceeds maximum allowed portable package size".to_owned());
        }
    }

    for entry in &entries {
        extract_single_entry(&mut file, file_len, entry, dest_dir)?;
    }

    Ok(())
}

fn locate_central_directory(file: &mut File, file_len: u64) -> Result<(u64, u64, u64), String> {
    let max_tail = file_len.min(65_557);
    let tail_start = file_len - max_tail;
    file.seek(SeekFrom::Start(tail_start))
        .map_err(|error| format!("ZIP seek failed: {error}"))?;
    let mut tail = vec![0u8; usize::try_from(max_tail).map_err(|_| "invalid ZIP tail size")?];
    file.read_exact(&mut tail)
        .map_err(|error| format!("ZIP read failed: {error}"))?;

    let mut eocd_pos = None;
    if tail.len() >= 22 {
        for idx in (0..=tail.len() - 22).rev() {
            if read_u32_le(&tail, idx) == Some(ZIP_EOCD_SIG) {
                let comment_len = usize::from(read_u16_le(&tail, idx + 20).unwrap_or(0));
                if idx + 22 + comment_len == tail.len() {
                    eocd_pos = Some(idx);
                    break;
                }
            }
        }
    }
    let eocd_idx = eocd_pos
        .ok_or_else(|| "invalid ZIP archive: End of Central Directory not found".to_owned())?;

    let disk_num = read_u16_le(&tail, eocd_idx + 4).unwrap_or(0);
    let cd_disk = read_u16_le(&tail, eocd_idx + 6).unwrap_or(0);
    if disk_num != 0 || cd_disk != 0 {
        return Err("multi-disk ZIP archives are not supported".to_owned());
    }

    let entries_16 = read_u16_le(&tail, eocd_idx + 10).unwrap_or(0);
    let cd_size_32 = read_u32_le(&tail, eocd_idx + 12).unwrap_or(0);
    let cd_offset_32 = read_u32_le(&tail, eocd_idx + 16).unwrap_or(0);

    let needs_zip64 = entries_16 == u16::MAX || cd_size_32 == u32::MAX || cd_offset_32 == u32::MAX;
    if needs_zip64
        && eocd_idx >= 20
        && read_u32_le(&tail, eocd_idx - 20) == Some(ZIP_EOCD64_LOCATOR_SIG)
    {
        let eocd64_offset = read_u64_le(&tail, eocd_idx - 12)
            .ok_or_else(|| "corrupt ZIP64 EOCD locator".to_owned())?;
        file.seek(SeekFrom::Start(eocd64_offset))
            .map_err(|error| format!("ZIP64 seek failed: {error}"))?;
        let mut eocd64 = [0u8; 56];
        file.read_exact(&mut eocd64)
            .map_err(|error| format!("ZIP64 EOCD read failed: {error}"))?;
        if read_u32_le(&eocd64, 0) != Some(ZIP_EOCD64_SIG) {
            return Err("invalid ZIP64 End of Central Directory signature".to_owned());
        }
        let entries = read_u64_le(&eocd64, 32).unwrap_or(0);
        let cd_size = read_u64_le(&eocd64, 40).unwrap_or(0);
        let cd_offset = read_u64_le(&eocd64, 48).unwrap_or(0);
        return Ok((cd_offset, cd_size, entries));
    }

    Ok((
        u64::from(cd_offset_32),
        u64::from(cd_size_32),
        u64::from(entries_16),
    ))
}

fn parse_central_directory(
    file: &mut File,
    file_len: u64,
    cd_offset: u64,
    cd_size: u64,
    expected_entries: u64,
) -> Result<Vec<ZipCentralEntry>, String> {
    let cd_end = cd_offset
        .checked_add(cd_size)
        .ok_or_else(|| "ZIP Central Directory offset overflow".to_owned())?;
    if cd_end > file_len {
        return Err("ZIP Central Directory extends past end of file".to_owned());
    }
    let cd_len =
        usize::try_from(cd_size).map_err(|_| "ZIP Central Directory is too large".to_owned())?;

    file.seek(SeekFrom::Start(cd_offset))
        .map_err(|error| format!("ZIP Central Directory seek failed: {error}"))?;
    let mut buf = vec![0u8; cd_len];
    file.read_exact(&mut buf)
        .map_err(|error| format!("ZIP Central Directory read failed: {error}"))?;

    let mut cursor = 0usize;
    let mut entries = Vec::new();
    let mut seen_records = 0u64;

    while cursor < buf.len() {
        if cursor + 46 > buf.len() {
            return Err("truncated ZIP Central Directory header".to_owned());
        }
        if read_u32_le(&buf, cursor) != Some(ZIP_CENTRAL_HEADER_SIG) {
            return Err("invalid ZIP Central Directory file header signature".to_owned());
        }

        let flags = read_u16_le(&buf, cursor + 8).unwrap_or(0);
        if (flags & 0x0001) != 0 {
            return Err("encrypted ZIP entries are not supported".to_owned());
        }
        let method = read_u16_le(&buf, cursor + 10).unwrap_or(0);
        let crc32 = read_u32_le(&buf, cursor + 16).unwrap_or(0);
        let comp_32 = read_u32_le(&buf, cursor + 20).unwrap_or(0);
        let uncomp_32 = read_u32_le(&buf, cursor + 24).unwrap_or(0);
        let name_len = usize::from(read_u16_le(&buf, cursor + 28).unwrap_or(0));
        let extra_len = usize::from(read_u16_le(&buf, cursor + 30).unwrap_or(0));
        let comment_len = usize::from(read_u16_le(&buf, cursor + 32).unwrap_or(0));
        let offset_32 = read_u32_le(&buf, cursor + 42).unwrap_or(0);

        let record_end = cursor
            .checked_add(46)
            .and_then(|v| v.checked_add(name_len))
            .and_then(|v| v.checked_add(extra_len))
            .and_then(|v| v.checked_add(comment_len))
            .ok_or_else(|| "ZIP Central Directory entry size overflow".to_owned())?;
        if record_end > buf.len() {
            return Err("ZIP Central Directory entry exceeds directory bounds".to_owned());
        }

        let name_bytes = &buf[cursor + 46..cursor + 46 + name_len];
        let extra_bytes = &buf[cursor + 46 + name_len..cursor + 46 + name_len + extra_len];

        let (uncompressed_size, compressed_size, local_header_offset) =
            resolve_zip64_fields(uncomp_32, comp_32, offset_32, extra_bytes)?;

        let raw_name = std::str::from_utf8(name_bytes)
            .map_err(|_| "ZIP entry filename is not valid UTF-8".to_owned())?;

        if !raw_name.ends_with('/') && !raw_name.ends_with('\\') {
            let rel_path = sanitize_zip_entry_path(raw_name)?;
            entries.push(ZipCentralEntry {
                rel_path,
                method,
                crc32,
                compressed_size,
                uncompressed_size,
                local_header_offset,
            });
        }

        cursor = record_end;
        seen_records += 1;
    }

    if seen_records != expected_entries {
        return Err(format!(
            "ZIP Central Directory entry count mismatch: expected {expected_entries}, found {seen_records}"
        ));
    }

    Ok(entries)
}

fn resolve_zip64_fields(
    uncomp_32: u32,
    comp_32: u32,
    offset_32: u32,
    extra: &[u8],
) -> Result<(u64, u64, u64), String> {
    let mut uncomp = u64::from(uncomp_32);
    let mut comp = u64::from(comp_32);
    let mut offset = u64::from(offset_32);

    if uncomp_32 != u32::MAX && comp_32 != u32::MAX && offset_32 != u32::MAX {
        return Ok((uncomp, comp, offset));
    }

    let mut pos = 0usize;
    while pos + 4 <= extra.len() {
        let header_id = read_u16_le(extra, pos).unwrap_or(0);
        let data_size = usize::from(read_u16_le(extra, pos + 2).unwrap_or(0));
        let data_start = pos + 4;
        let Some(data_end) = data_start.checked_add(data_size) else {
            break;
        };
        if data_end > extra.len() {
            break;
        }
        if header_id == ZIP64_EXTRA_HEADER_ID {
            let field = &extra[data_start..data_end];
            let mut fpos = 0usize;
            if uncomp_32 == u32::MAX {
                uncomp = read_u64_le(field, fpos)
                    .ok_or_else(|| "truncated ZIP64 uncompressed size".to_owned())?;
                fpos += 8;
            }
            if comp_32 == u32::MAX {
                comp = read_u64_le(field, fpos)
                    .ok_or_else(|| "truncated ZIP64 compressed size".to_owned())?;
                fpos += 8;
            }
            if offset_32 == u32::MAX {
                offset = read_u64_le(field, fpos)
                    .ok_or_else(|| "truncated ZIP64 local header offset".to_owned())?;
            }
            return Ok((uncomp, comp, offset));
        }
        pos = data_end;
    }

    Err("ZIP entry requires ZIP64 sizes, but no ZIP64 extra field was found".to_owned())
}

/// Validate and normalize a ZIP entry path into a safe relative [`PathBuf`],
/// rejecting absolute paths, drive prefixes, NUL bytes, and `..` traversal.
pub fn sanitize_zip_entry_path(raw_name: &str) -> Result<PathBuf, String> {
    if raw_name.is_empty() || raw_name.contains('\0') {
        return Err("ZIP entry contains an empty or NUL filename".to_owned());
    }
    let normalized = raw_name.replace('\\', "/");
    if normalized.starts_with('/') {
        return Err(format!("ZIP entry path must be relative, got '{raw_name}'"));
    }

    let mut clean = PathBuf::new();
    for segment in normalized.split('/') {
        if segment.is_empty() || segment == "." {
            continue;
        }
        if segment == ".." || segment.contains(':') {
            return Err(format!(
                "ZIP entry contains disallowed path traversal or drive prefix: '{raw_name}'"
            ));
        }
        clean.push(segment);
    }

    if clean.as_os_str().is_empty() {
        return Err(format!("ZIP entry resolves to an empty path: '{raw_name}'"));
    }
    Ok(clean)
}

/// If every entry in the archive is nested under one common wrapper directory
/// (for example `FluentLogi-0.6.2-windows-x64-portable/FluentLogi.exe`) and
/// there is no `FluentLogi.exe` at the archive root, strip that single outer
/// directory so extraction lands directly at `dest_dir/FluentLogi.exe`.
fn strip_single_top_level_wrapper_if_present(entries: &mut [ZipCentralEntry]) {
    if entries.is_empty() {
        return;
    }
    if entries
        .iter()
        .any(|e| e.rel_path == Path::new("FluentLogi.exe"))
    {
        return;
    }

    let mut common_first: Option<std::ffi::OsString> = None;
    for entry in entries.iter() {
        let mut comps = entry.rel_path.components();
        let Some(Component::Normal(first)) = comps.next() else {
            return;
        };
        if comps.next().is_none() {
            // A file sits directly at the archive root, so there is no wrapper folder.
            return;
        }
        match &common_first {
            None => common_first = Some(first.to_os_string()),
            Some(existing) if existing == first => {}
            Some(_) => return,
        }
    }

    let Some(wrapper) = common_first else {
        return;
    };
    let wrapper_exe = PathBuf::from(&wrapper).join("FluentLogi.exe");
    if !entries.iter().any(|e| e.rel_path == wrapper_exe) {
        return;
    }

    for entry in entries.iter_mut() {
        if let Ok(stripped) = entry.rel_path.strip_prefix(&wrapper) {
            entry.rel_path = stripped.to_path_buf();
        }
    }
}

fn extract_single_entry(
    file: &mut File,
    file_len: u64,
    entry: &ZipCentralEntry,
    dest_dir: &Path,
) -> Result<(), String> {
    let header_end = entry
        .local_header_offset
        .checked_add(30)
        .ok_or_else(|| "ZIP local header offset overflow".to_owned())?;
    if header_end > file_len {
        return Err(format!(
            "ZIP local header for {} extends past EOF",
            entry.rel_path.display()
        ));
    }

    file.seek(SeekFrom::Start(entry.local_header_offset))
        .map_err(|error| format!("ZIP local header seek failed: {error}"))?;
    let mut local_hdr = [0u8; 30];
    file.read_exact(&mut local_hdr)
        .map_err(|error| format!("ZIP local header read failed: {error}"))?;
    if read_u32_le(&local_hdr, 0) != Some(ZIP_LOCAL_HEADER_SIG) {
        return Err(format!(
            "invalid ZIP local file header signature for {}",
            entry.rel_path.display()
        ));
    }

    let local_name_len = u64::from(read_u16_le(&local_hdr, 26).unwrap_or(0));
    let local_extra_len = u64::from(read_u16_le(&local_hdr, 28).unwrap_or(0));
    let data_offset = header_end
        .checked_add(local_name_len)
        .and_then(|v| v.checked_add(local_extra_len))
        .ok_or_else(|| "ZIP data offset overflow".to_owned())?;
    let data_end = data_offset
        .checked_add(entry.compressed_size)
        .ok_or_else(|| "ZIP compressed data range overflow".to_owned())?;
    if data_end > file_len {
        return Err(format!(
            "ZIP compressed payload for {} extends past EOF",
            entry.rel_path.display()
        ));
    }

    file.seek(SeekFrom::Start(data_offset))
        .map_err(|error| format!("ZIP payload seek failed: {error}"))?;

    let out_path = dest_dir.join(&entry.rel_path);
    if let Some(parent) = out_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("could not create {}: {error}", parent.display()))?;
    }
    let out_file = File::create(&out_path)
        .map_err(|error| format!("could not create {}: {error}", out_path.display()))?;
    let mut writer = Crc32CountingWriter::new(out_file);

    let limited = (&*file).take(entry.compressed_size);
    match entry.method {
        0 => {
            let mut reader = limited;
            io::copy(&mut reader, &mut writer).map_err(|error| {
                format!(
                    "failed reading stored ZIP entry {}: {error}",
                    entry.rel_path.display()
                )
            })?;
        }
        8 => {
            let mut decoder = flate2::read::DeflateDecoder::new(limited);
            io::copy(&mut decoder, &mut writer).map_err(|error| {
                format!(
                    "failed decompressing Deflate ZIP entry {}: {error}",
                    entry.rel_path.display()
                )
            })?;
        }
        other => {
            return Err(format!(
                "unsupported ZIP compression method {other} for {}",
                entry.rel_path.display()
            ));
        }
    }

    let (actual_bytes, actual_crc32) = writer
        .finish()
        .map_err(|error| format!("failed flushing {}: {error}", out_path.display()))?;

    if actual_bytes != entry.uncompressed_size {
        return Err(format!(
            "ZIP size mismatch for {}: expected {} bytes, extracted {actual_bytes}",
            entry.rel_path.display(),
            entry.uncompressed_size
        ));
    }
    if actual_crc32 != entry.crc32 {
        return Err(format!(
            "ZIP CRC-32 mismatch for {}: expected {:08x}, computed {actual_crc32:08x}",
            entry.rel_path.display(),
            entry.crc32
        ));
    }

    Ok(())
}

struct Crc32CountingWriter<W> {
    inner: W,
    hasher: crc32fast::Hasher,
    written: u64,
}

impl<W: Write> Crc32CountingWriter<W> {
    fn new(inner: W) -> Self {
        Self {
            inner,
            hasher: crc32fast::Hasher::new(),
            written: 0,
        }
    }

    fn finish(mut self) -> io::Result<(u64, u32)> {
        self.inner.flush()?;
        Ok((self.written, self.hasher.finalize()))
    }
}

impl<W: Write> Write for Crc32CountingWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.inner.write(buf)?;
        if let Some(written_slice) = buf.get(..n) {
            self.hasher.update(written_slice);
            self.written += u64::try_from(n).unwrap_or(0);
        }
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

fn read_u16_le(buf: &[u8], offset: usize) -> Option<u16> {
    let bytes: [u8; 2] = buf.get(offset..offset + 2)?.try_into().ok()?;
    Some(u16::from_le_bytes(bytes))
}

fn read_u32_le(buf: &[u8], offset: usize) -> Option<u32> {
    let bytes: [u8; 4] = buf.get(offset..offset + 4)?.try_into().ok()?;
    Some(u32::from_le_bytes(bytes))
}

fn read_u64_le(buf: &[u8], offset: usize) -> Option<u64> {
    let bytes: [u8; 8] = buf.get(offset..offset + 8)?.try_into().ok()?;
    Some(u64::from_le_bytes(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::DeflateEncoder;

    /// Minimal test ZIP builder supporting both Store (`0`), Deflate (`8`),
    /// and streaming Data Descriptor (`bit 3`) records with zeroed local header
    /// sizes/CRCs (matching `.NET ZipArchive` / `Compress-Archive`).
    fn build_test_zip(entries: &[(&str, &[u8], u16, bool)]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut central = Vec::new();

        for &(name, data, method, use_data_descriptor) in entries {
            let local_offset = u32::try_from(out.len()).unwrap();
            let mut hasher = crc32fast::Hasher::new();
            hasher.update(data);
            let crc = hasher.finalize();

            let compressed = match method {
                0 => data.to_vec(),
                8 => {
                    let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
                    enc.write_all(data).unwrap();
                    enc.finish().unwrap()
                }
                other => panic!("unsupported test method {other}"),
            };

            let comp_len = u32::try_from(compressed.len()).unwrap();
            let uncomp_len = u32::try_from(data.len()).unwrap();
            let name_bytes = name.as_bytes();
            let name_len = u16::try_from(name_bytes.len()).unwrap();
            let flags: u16 = if use_data_descriptor { 0x0008 } else { 0x0000 };

            // Local file header
            out.extend_from_slice(&ZIP_LOCAL_HEADER_SIG.to_le_bytes());
            out.extend_from_slice(&20u16.to_le_bytes());
            out.extend_from_slice(&flags.to_le_bytes());
            out.extend_from_slice(&method.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            if use_data_descriptor {
                out.extend_from_slice(&0u32.to_le_bytes());
                out.extend_from_slice(&0u32.to_le_bytes());
                out.extend_from_slice(&0u32.to_le_bytes());
            } else {
                out.extend_from_slice(&crc.to_le_bytes());
                out.extend_from_slice(&comp_len.to_le_bytes());
                out.extend_from_slice(&uncomp_len.to_le_bytes());
            }
            out.extend_from_slice(&name_len.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(name_bytes);
            out.extend_from_slice(&compressed);
            if use_data_descriptor {
                out.extend_from_slice(&0x0807_4b50u32.to_le_bytes());
                out.extend_from_slice(&crc.to_le_bytes());
                out.extend_from_slice(&comp_len.to_le_bytes());
                out.extend_from_slice(&uncomp_len.to_le_bytes());
            }

            // Central directory header (authoritative sizes & CRC)
            central.extend_from_slice(&ZIP_CENTRAL_HEADER_SIG.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&flags.to_le_bytes());
            central.extend_from_slice(&method.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&crc.to_le_bytes());
            central.extend_from_slice(&comp_len.to_le_bytes());
            central.extend_from_slice(&uncomp_len.to_le_bytes());
            central.extend_from_slice(&name_len.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u32.to_le_bytes());
            central.extend_from_slice(&local_offset.to_le_bytes());
            central.extend_from_slice(name_bytes);
        }

        let cd_offset = u32::try_from(out.len()).unwrap();
        let cd_size = u32::try_from(central.len()).unwrap();
        let count = u16::try_from(entries.len()).unwrap();
        out.extend_from_slice(&central);

        // End of Central Directory
        out.extend_from_slice(&ZIP_EOCD_SIG.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    fn valid_portable_zip_bytes() -> Vec<u8> {
        build_test_zip(&[
            ("FluentLogi.exe", b"new-gui-binary-0.6.2", 8, true),
            ("fluentlogi-agent.exe", b"new-agent-binary-0.6.2", 8, true),
            (
                "fluentlogi-overlay.exe",
                b"new-overlay-binary-0.6.2",
                8,
                false,
            ),
            ("bin\\fluentlogi.exe", b"new-cli-binary-0.6.2", 0, false),
            (
                "fluentlogi-installation.json",
                br#"{"source": "windows-portable"}"#,
                0,
                false,
            ),
            ("locales/en.toml", b"greeting = \"Hello 0.6.2\"\n", 8, true),
            ("locales/de.toml", b"greeting = \"Hallo 0.6.2\"\n", 8, true),
            ("README.md", b"# FluentLogi 0.6.2\n", 8, false),
            // Even if an archive ever included config.toml or data/state files,
            // the applier must never overwrite user data!
            ("config.toml", b"clobbered = true\n", 0, false),
            ("data/cache.bin", b"clobbered-data", 0, false),
            ("state/agent.log", b"clobbered-state", 0, false),
        ])
    }

    #[test]
    fn portable_asset_validator_strictly_accepts_zip_and_rejects_msi_or_exe() {
        assert!(is_valid_portable_zip_asset(Path::new(
            "FluentLogi-0.6.2-windows-x64-portable.zip"
        )));
        assert!(is_valid_portable_zip_asset(Path::new(
            "C:\\Temp\\FluentLogi-0.6.2-windows-arm64-portable.ZIP"
        )));
        assert!(!is_valid_portable_zip_asset(Path::new(
            "FluentLogi-0.6.2-windows-x64.msi"
        )));
        assert!(!is_valid_portable_zip_asset(Path::new(
            "FluentLogi-0.6.2-windows-x64.MSI"
        )));
        assert!(!is_valid_portable_zip_asset(Path::new("FluentLogi.exe")));
    }

    #[test]
    fn sanitize_zip_entry_path_blocks_zip_slip_and_drive_prefixes() {
        assert_eq!(
            sanitize_zip_entry_path("bin\\fluentlogi.exe").unwrap(),
            PathBuf::from("bin").join("fluentlogi.exe")
        );
        for malicious in [
            "../evil.exe",
            "locales/../../evil.exe",
            "..\\..\\Windows\\System32\\cmd.exe",
            "/etc/passwd",
            "\\Windows\\win.ini",
            "C:\\evil.exe",
            "C:evil.exe",
            "bad\0name.exe",
            "",
        ] {
            assert!(
                sanitize_zip_entry_path(malicious).is_err(),
                "expected '{malicious}' to be rejected"
            );
        }
    }

    const USER_CONFIG_BYTES: &[u8] =
        b"schema_version = 12\n[app_settings]\nalways_run_as_admin = true\n";

    fn seed_portable_v060_directory(portable_dir: &Path) -> PathBuf {
        for sub in ["bin", "locales", "data/assets", "state"] {
            fs::create_dir_all(portable_dir.join(sub)).unwrap();
        }
        let running_exe = portable_dir.join("FluentLogi.exe");
        for (rel, data) in [
            ("FluentLogi.exe", b"old-gui-0.6.0".as_slice()),
            ("fluentlogi-agent.exe", b"old-agent-0.6.0"),
            ("fluentlogi-overlay.exe", b"old-overlay-0.6.0"),
            ("bin/fluentlogi.exe", b"old-cli-0.6.0"),
            (
                "fluentlogi-installation.json",
                br#"{"source":"windows-portable"}"#,
            ),
            ("locales/en.toml", b"greeting = \"Hello 0.6.0\"\n"),
            ("config.toml", USER_CONFIG_BYTES),
            ("data/assets/mx-master-3s.png", b"cached-render-bytes"),
            ("data/cache.bin", b"user-owned-data-cache"),
            ("state/agent.log", b"user-owned-log"),
            ("locales/de-AT-custom.toml", b"custom_locale = true\n"),
        ] {
            fs::write(portable_dir.join(rel), data).unwrap();
        }
        running_exe
    }

    #[test]
    fn extract_stage_and_apply_updates_binaries_while_preserving_config_data_state_and_custom_files()
     {
        let temp = tempfile::tempdir().unwrap();
        let portable_dir = temp.path().join("FluentLogiPortable");
        let running_exe = seed_portable_v060_directory(&portable_dir);

        let zip_path = temp
            .path()
            .join("FluentLogi-0.6.2-windows-x64-portable.zip");
        fs::write(&zip_path, valid_portable_zip_bytes()).unwrap();

        // Rejects `.msi` artifacts outright
        let fake_msi = temp.path().join("FluentLogi-0.6.2-windows-x64.msi");
        fs::write(&fake_msi, b"fake-msi").unwrap();
        stage_verified_portable_zip(&fake_msi, &portable_dir, &running_exe, 4242).unwrap_err();

        // Stage and apply the `.zip`
        let staged =
            stage_verified_portable_zip(&zip_path, &portable_dir, &running_exe, 4242).unwrap();
        assert_eq!(fs::read(&staged.helper_exe).unwrap(), b"old-gui-0.6.0");

        let job: PortableUpdateJob =
            serde_json::from_slice(&fs::read(&staged.manifest_path).unwrap()).unwrap();
        assert_eq!(job.wait_pid, 4242);
        assert_eq!(job.target_dir, portable_dir);
        assert_eq!(job.relaunch_exe, portable_dir.join("FluentLogi.exe"));

        apply_payload_to_portable_dir(&job.payload_dir, &job.target_dir).unwrap();

        for (rel, expected) in [
            ("FluentLogi.exe", b"new-gui-binary-0.6.2".as_slice()),
            ("fluentlogi-agent.exe", b"new-agent-binary-0.6.2"),
            ("fluentlogi-overlay.exe", b"new-overlay-binary-0.6.2"),
            ("bin/fluentlogi.exe", b"new-cli-binary-0.6.2"),
            ("locales/en.toml", b"greeting = \"Hello 0.6.2\"\n"),
            ("locales/de.toml", b"greeting = \"Hallo 0.6.2\"\n"),
            ("config.toml", USER_CONFIG_BYTES),
            ("data/assets/mx-master-3s.png", b"cached-render-bytes"),
            ("data/cache.bin", b"user-owned-data-cache"),
            ("state/agent.log", b"user-owned-log"),
            ("locales/de-AT-custom.toml", b"custom_locale = true\n"),
        ] {
            assert_eq!(fs::read(portable_dir.join(rel)).unwrap(), expected, "{rel}");
        }

        let _ = fs::remove_dir_all(&staged.stage_dir);
    }

    #[test]
    fn corrupt_crc32_in_zip_is_rejected_before_staging_completes() {
        let mut zip_bytes = build_test_zip(&[
            ("FluentLogi.exe", b"authentic-binary-payload", 0, false),
            ("fluentlogi-agent.exe", b"agent", 0, false),
            ("fluentlogi-overlay.exe", b"overlay", 0, false),
            (
                "fluentlogi-installation.json",
                br#"{"source":"windows-portable"}"#,
                0,
                false,
            ),
        ]);
        // Flip one byte inside the stored payload of FluentLogi.exe
        let needle = b"authentic-binary-payload";
        let pos = zip_bytes
            .windows(needle.len())
            .position(|w| w == needle)
            .expect("payload present");
        zip_bytes[pos] ^= 0xFF;

        let temp = tempfile::tempdir().unwrap();
        let zip_path = temp.path().join("corrupt-portable.zip");
        let dest = temp.path().join("out");
        fs::create_dir_all(&dest).unwrap();
        fs::write(&zip_path, zip_bytes).unwrap();

        let err = extract_portable_zip(&zip_path, &dest).unwrap_err();
        assert!(err.contains("CRC-32 mismatch"), "unexpected error: {err}");
    }

    #[test]
    fn single_wrapper_folder_zip_is_unwrapped_to_portable_root() {
        let zip_bytes = build_test_zip(&[
            (
                "FluentLogi-0.6.2-windows-x64-portable/FluentLogi.exe",
                b"gui",
                8,
                true,
            ),
            (
                "FluentLogi-0.6.2-windows-x64-portable/fluentlogi-agent.exe",
                b"agent",
                8,
                true,
            ),
            (
                "FluentLogi-0.6.2-windows-x64-portable/fluentlogi-overlay.exe",
                b"overlay",
                8,
                true,
            ),
            (
                "FluentLogi-0.6.2-windows-x64-portable/fluentlogi-installation.json",
                br#"{"source":"windows-portable"}"#,
                0,
                false,
            ),
        ]);
        let temp = tempfile::tempdir().unwrap();
        let zip_path = temp.path().join("wrapped-portable.zip");
        let out = temp.path().join("extracted");
        fs::create_dir_all(&out).unwrap();
        fs::write(&zip_path, zip_bytes).unwrap();

        extract_portable_zip(&zip_path, &out).unwrap();
        validate_extracted_portable_payload(&out).unwrap();
        assert_eq!(fs::read(out.join("FluentLogi.exe")).unwrap(), b"gui");
    }

    #[test]
    fn windows_portable_dir_containment_handles_verbatim_prefix_casing_and_sibling_collisions() {
        let root = Path::new(r"\\?\C:\Users\Claymore\Desktop\FluentLogi\");
        assert!(path_is_within_portable_dir(
            Path::new(r"c:\users\claymore\desktop\fluentlogi\fluentlogi-agent.exe"),
            root
        ));
        assert!(path_is_within_portable_dir(
            Path::new(r"C:\Users\Claymore\Desktop\FluentLogi\bin\fluentlogi.exe"),
            root
        ));
        assert!(!path_is_within_portable_dir(
            Path::new(r"C:\Users\Claymore\Desktop\FluentLogiBackup\fluentlogi-agent.exe"),
            root
        ));
        assert!(!path_is_within_portable_dir(
            Path::new(r"C:\Users\Claymore\AppData\Local\Programs\FluentLogi\FluentLogi.exe"),
            root
        ));
    }

    #[test]
    fn real_powershell_compress_archive_zip_extracts_cleanly() {
        let temp = tempfile::tempdir().unwrap();
        let src = temp.path().join("src");
        fs::create_dir_all(src.join("bin")).unwrap();
        fs::create_dir_all(src.join("locales")).unwrap();
        fs::write(src.join("FluentLogi.exe"), vec![0x4Du8; 8192]).unwrap();
        fs::write(src.join("fluentlogi-agent.exe"), vec![0x5Au8; 4096]).unwrap();
        fs::write(src.join("fluentlogi-overlay.exe"), vec![0x90u8; 2048]).unwrap();
        fs::write(src.join("bin").join("fluentlogi.exe"), b"cli-binary").unwrap();
        fs::write(
            src.join("fluentlogi-installation.json"),
            br#"{"source": "windows-portable"}"#,
        )
        .unwrap();
        fs::write(
            src.join("locales").join("de.toml"),
            b"title = \"FluentLogi\"\n",
        )
        .unwrap();

        let zip_path = temp.path().join("ps-portable.zip");
        let status = std::process::Command::new("pwsh")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                &format!(
                    "Compress-Archive -Path '{}' -DestinationPath '{}' -CompressionLevel Optimal",
                    src.join("*").display(),
                    zip_path.display()
                ),
            ])
            .status();

        if let Ok(status) = status
            && status.success()
        {
            let out = temp.path().join("out");
            fs::create_dir_all(&out).unwrap();
            extract_portable_zip(&zip_path, &out).unwrap();
            validate_extracted_portable_payload(&out).unwrap();
            assert_eq!(fs::read(out.join("FluentLogi.exe")).unwrap().len(), 8192);
            assert_eq!(
                fs::read(out.join("bin").join("fluentlogi.exe")).unwrap(),
                b"cli-binary"
            );
            assert_eq!(
                fs::read(out.join("locales").join("de.toml")).unwrap(),
                b"title = \"FluentLogi\"\n"
            );
        }
    }

    #[test]
    fn protected_portable_paths_preserve_config_data_state_and_logs() {
        assert!(is_protected_user_data_rel_path(Path::new("config.toml")));
        assert!(is_protected_user_data_rel_path(Path::new(
            r"data\custom_hardware\mx\layout.toml"
        )));
        assert!(is_protected_user_data_rel_path(Path::new(
            r"state\agent.sock"
        )));
        assert!(is_protected_user_data_rel_path(Path::new(
            r"logs\agent.2026-12-25.log"
        )));
        assert!(is_protected_user_data_rel_path(Path::new(
            r"LOGS\desktop.2026-12-25.log"
        )));
        assert!(!is_protected_user_data_rel_path(Path::new(
            "FluentLogi.exe"
        )));
        assert!(!is_protected_user_data_rel_path(Path::new(
            r"locales\de.toml"
        )));
    }
}
