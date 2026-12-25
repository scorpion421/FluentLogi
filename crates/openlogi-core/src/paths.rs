//! Per-OS application directories, following the XDG Base Directory spec on
//! **every** platform - including macOS, so configuration lives at the
//! familiar `~/.config/fluentlogi/` rather than macOS's
//! `~/Library/Application Support/`.
//!
//! | kind   | env override        | default                         |
//! |--------|---------------------|---------------------------------|
//! | config | `$XDG_CONFIG_HOME`  | `~/.config/fluentlogi`          |
//! | data   | `$XDG_DATA_HOME`    | `~/.local/share/fluentlogi`     |
//! | state  | `$XDG_STATE_HOME`   | `~/.local/state/fluentlogi`     |
//!
//! On Windows `$HOME` falls back to `%USERPROFILE%`, so paths resolve to
//! `%USERPROFILE%\.config\fluentlogi` etc.
//!
//! **Decision (#347):** the Windows location is final, not best-effort.
//! XDG-on-every-platform is this module's deliberate design - macOS also
//! skips its native `~/Library/Application Support` - and Windows follows
//! the same rule rather than `%APPDATA%`. Recorded before the agent first
//! shipped in Windows artifacts, because moving it afterwards would strand
//! every existing user's `config.toml` and the agent's first-run state.

//! Local packaged macOS builds stamped with dev-channel identifiers use the
//! same layout under a `fluentlogi-dev` app directory.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use etcetera::{BaseStrategy, base_strategy::Xdg};
use thiserror::Error;

/// Production subdirectory created under each XDG base directory.
const APP_DIR: &str = "fluentlogi";
/// Local macOS dev builds use a separate profile so development agents
/// cannot take over the installed app's socket, lock, config, or asset cache.
#[cfg(not(target_os = "windows"))]
const DEV_APP_DIR: &str = "fluentlogi-dev";
/// Legacy OpenLogi subdirectory checked once for non-destructive config import.
const LEGACY_APP_DIR: &str = "openlogi";
/// The user's configuration file, under [`config_dir`].
pub const CONFIG_FILE: &str = "config.toml";
/// Marker file placed beside `FluentLogi.exe` in portable distributions.
pub const PORTABLE_MARKER_FILE: &str = "fluentlogi-installation.json";
/// Subdirectory holding user-editable `*.toml` translation catalogs.
pub const LOCALES_DIR_NAME: &str = "locales";
/// Subdirectory holding daily rolling diagnostic log files (`agent`, `desktop`,
/// and `overlay`), separated between portable and installed distributions.
pub const LOGS_DIR_NAME: &str = "logs";
/// Subdirectory holding offline `.fluentlogi-backup.zip` system archives and
/// automatic rollback snapshots, separated between portable and installed distributions.
pub const BACKUPS_DIR_NAME: &str = "backups";
/// Subdirectory under [`data_dir`] holding user-supplied hardware images and
/// visual layout overrides. Deliberately separated from `data_dir()/assets`
/// so clearing the downloaded Logitech asset cache never deletes user files.
pub const CUSTOM_HARDWARE_DIR_NAME: &str = "custom_hardware";
/// Subdirectory under [`data_dir`] holding user-imported custom Actions Ring
/// slot icons (`SVG`, `PNG`, `WebP`). Stored outside `data_dir()/assets` so
/// clearing downloaded hardware assets never deletes user icons.
pub const CUSTOM_ICONS_DIR_NAME: &str = "custom_icons";
/// Subdirectory under [`data_dir`] (in portable mode or when `Downloads` is
/// absent) holding files received via Flow Cross-Border Drag and Drop.
pub const FLOW_RECEIVED_DIR_NAME: &str = "flow_received";
/// Folder name created under the user's `Downloads` directory in installed mode
/// for files received via Flow Cross-Border Drag and Drop.
pub const FLOW_DOWNLOADS_FOLDER_NAME: &str = "FluentLogi Flow";

/// Which of the two side-by-side installs a process belongs to.
///
/// Decides the per-profile directory under every XDG base, so a local dev
/// build never touches the shipped app's socket, lock, config, or asset cache.
/// Tooling that has to name a profile's files from outside a process of that
/// profile - `xtask macos dev-bundle` waiting for the dev agent's socket, or
/// remembering the developer's codesigning certificate - asks for that
/// profile's paths by name instead of rebuilding them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Profile {
    /// The shipped app.
    Production,
    /// A local packaged macOS build stamped with dev-channel identifiers.
    Dev,
}

impl Profile {
    /// The profile this process runs under: forced by [`crate::env::PROFILE`],
    /// or detected from the bundle the executable lives in. Memoized - the
    /// answer cannot change within a process lifetime.
    #[must_use]
    pub fn current() -> Self {
        static CURRENT: OnceLock<Profile> = OnceLock::new();
        *CURRENT.get_or_init(Self::detect)
    }

    /// The launchd service label this profile's bundle declares - what its
    /// embedded LaunchAgent plist carries, `SMAppService` registers, and
    /// `launchctl` addresses. The dev variant is suffixed, so a dev
    /// registration can never collide with the shipped one. Frozen once
    /// shipped; see [`crate::brand::AGENT_SERVICE_LABEL`].
    #[must_use]
    pub fn agent_service_label(self) -> String {
        match self {
            Self::Production => crate::brand::AGENT_SERVICE_LABEL.to_owned(),
            Self::Dev => crate::brand::dev_id(crate::brand::AGENT_SERVICE_LABEL),
        }
    }

    fn detect() -> Self {
        match std::env::var(crate::env::PROFILE) {
            Ok(value) if value == Self::Dev.env_value() => return Self::Dev,
            // `production` is the long-hand spelling older docs used.
            Ok(value) if value == Self::Production.env_value() || value == "production" => {
                return Self::Production;
            }
            _ => {}
        }

        #[cfg(target_os = "macos")]
        {
            if let Some(identifier) = current_bundle_identifier()
                && crate::brand::is_dev_id(&identifier)
            {
                return Self::Dev;
            }
        }

        Self::Production
    }

    /// The value of [`crate::env::PROFILE`] that forces this profile.
    #[must_use]
    pub const fn env_value(self) -> &'static str {
        match self {
            Self::Production => "prod",
            Self::Dev => "dev",
        }
    }

    /// The per-profile directory name under each XDG base.
    #[cfg(not(target_os = "windows"))]
    const fn app_dir(self) -> &'static str {
        match self {
            Self::Production => APP_DIR,
            Self::Dev => DEV_APP_DIR,
        }
    }
}

/// Failure resolving the per-user base directories.
#[derive(Debug, Error)]
pub enum PathsError {
    /// No home directory could be determined for the current user, so none
    /// of the XDG bases resolve.
    #[error("could not resolve a home directory for the current user")]
    HomeNotFound,
}

fn xdg() -> Result<Xdg, PathsError> {
    Xdg::new().map_err(|_| PathsError::HomeNotFound)
}

#[cfg(not(target_os = "windows"))]
fn app_dir() -> &'static str {
    Profile::current().app_dir()
}

/// Whether this process runs under the dev profile; see [`Profile::current`].
#[must_use]
pub fn is_dev_profile() -> bool {
    Profile::current() == Profile::Dev
}

/// Root directory of a portable distribution when `fluentlogi-installation.json`
/// declaring `"source": "windows-portable"` sits next to the executable (or in
/// its parent directory for `bin/fluentlogi.exe`). Memoized for the process
/// lifetime.
#[must_use]
pub fn portable_root() -> Option<&'static Path> {
    static PORTABLE_ROOT: OnceLock<Option<PathBuf>> = OnceLock::new();
    PORTABLE_ROOT
        .get_or_init(|| {
            let exe = std::env::current_exe().ok()?;
            detect_portable_root_from_exe(&exe)
        })
        .as_deref()
}

/// Whether this process is running from a self-contained portable directory.
#[must_use]
pub fn is_portable() -> bool {
    portable_root().is_some()
}

fn detect_portable_root_from_exe(exe: &Path) -> Option<PathBuf> {
    let dir = exe.parent()?;
    if dir_has_portable_marker(dir) {
        return Some(dir.to_path_buf());
    }
    // `bin/fluentlogi.exe` sits one level below the portable root directory.
    if dir
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case("bin"))
        && let Some(parent) = dir.parent()
        && dir_has_portable_marker(parent)
    {
        return Some(parent.to_path_buf());
    }
    None
}

fn dir_has_portable_marker(dir: &Path) -> bool {
    let marker_path = dir.join(PORTABLE_MARKER_FILE);
    std::fs::read(&marker_path).is_ok_and(|bytes| is_portable_marker_json(&bytes))
}

/// Minimal zero-dependency check for `{"source": "windows-portable"}`.
fn is_portable_marker_json(bytes: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return false;
    };
    let compact: String = text.chars().filter(|ch| !ch.is_whitespace()).collect();
    compact.contains("\"source\":\"windows-portable\"")
}

/// Candidate executable-adjacent installation root (`<exe_dir>` or its parent
/// when running from `<root>/bin/fluentlogi.exe`).
fn executable_install_root() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    if dir
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case("bin"))
        && let Some(parent) = dir.parent()
    {
        return Some(parent.to_path_buf());
    }
    Some(dir.to_path_buf())
}

#[cfg(target_os = "macos")]
fn current_bundle_identifier() -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    for ancestor in exe.ancestors() {
        if !ancestor
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("app"))
        {
            continue;
        }

        let info = ancestor.join("Contents/Info.plist");
        let Ok(plist) = plist::Value::from_file(info) else {
            continue;
        };
        let Some(identifier) = plist
            .as_dictionary()
            .and_then(|dictionary| dictionary.get("CFBundleIdentifier"))
            .and_then(plist::Value::as_string)
        else {
            continue;
        };
        return Some(identifier.to_owned());
    }

    None
}

/// The current user's home directory.
///
/// The plain home, not an XDG base - for callers placing files under
/// OS-native locations (e.g. macOS `~/Library/LaunchAgents`).
pub fn home_dir() -> Result<PathBuf, PathsError> {
    Ok(xdg()?.home_dir().to_path_buf())
}

/// The raw XDG config home directory (without the `openlogi` subdirectory).
///
/// Honours an absolute `$XDG_CONFIG_HOME`; falls back to `~/.config`.
/// Useful when reading files that belong to another app's namespace under the
/// same base. This tier is the user's own: generated files belong under
/// [`xdg_data_home`] instead, which systemd and friends rank below it.
pub fn xdg_config_home() -> Result<PathBuf, PathsError> {
    Ok(xdg()?.config_dir())
}

/// The raw XDG data home directory (without the `openlogi` subdirectory).
///
/// Honours an absolute `$XDG_DATA_HOME`; falls back to `~/.local/share`.
/// The counterpart to [`xdg_config_home`] for files that belong to another
/// app's namespace under the same base - generated systemd user units at
/// `$XDG_DATA_HOME/systemd/user/`, which is the tier systemd reserves for
/// units installed on the user's behalf rather than authored by them.
pub fn xdg_data_home() -> Result<PathBuf, PathsError> {
    Ok(xdg()?.data_dir())
}

/// Native Windows application directory name under `%APPDATA%`.
#[cfg(target_os = "windows")]
const WINDOWS_APP_DIR: &str = "FluentLogi";
/// Native Windows dev-profile directory name under `%APPDATA%`.
#[cfg(target_os = "windows")]
const WINDOWS_DEV_APP_DIR: &str = "FluentLogi-Dev";

/// Resolve `%APPDATA%\FluentLogi` (or `FluentLogi-Dev`) on Windows using native
/// path separators, never Linux-style `~/.config/fluentlogi`.
#[cfg(target_os = "windows")]
fn windows_appdata_root(profile: Profile) -> Result<PathBuf, PathsError> {
    let dir_name = match profile {
        Profile::Production => WINDOWS_APP_DIR,
        Profile::Dev => WINDOWS_DEV_APP_DIR,
    };
    if let Some(appdata) = std::env::var_os("APPDATA").filter(|value| !value.is_empty()) {
        return Ok(PathBuf::from(appdata).join(dir_name));
    }
    Ok(home_dir()?.join("AppData").join("Roaming").join(dir_name))
}

/// Directory holding the user's `config.toml`.
///
/// - Portable mode: the portable executable directory itself (`<portable_root>\config.toml`).
/// - Windows (installed): `%APPDATA%\FluentLogi`.
/// - Unix: `$XDG_CONFIG_HOME/fluentlogi`, defaulting to `~/.config/fluentlogi`.
pub fn config_dir() -> Result<PathBuf, PathsError> {
    config_dir_for(Profile::current())
}

/// [`config_dir`] for a named profile, for tooling outside that profile.
pub fn config_dir_for(profile: Profile) -> Result<PathBuf, PathsError> {
    if profile == Profile::Production
        && let Some(root) = portable_root()
    {
        return Ok(root.to_path_buf());
    }
    #[cfg(target_os = "windows")]
    {
        windows_appdata_root(profile)
    }
    #[cfg(not(target_os = "windows"))]
    {
        Ok(xdg_config_home()?.join(profile.app_dir()))
    }
}

/// Full path to the user config file.
pub fn config_path() -> Result<PathBuf, PathsError> {
    Ok(config_dir()?.join(CONFIG_FILE))
}

/// Sibling legacy config path for one-time non-destructive import on the
/// production profile (`None` on dev builds or portable copies).
///
/// On Windows, checks the pre-0.1.3 `%USERPROFILE%\.config\fluentlogi\config.toml`
/// location first before falling back to legacy OpenLogi.
pub(crate) fn legacy_config_path() -> Result<Option<PathBuf>, PathsError> {
    if is_portable() {
        return Ok(None);
    }
    match Profile::current() {
        Profile::Production => {
            #[cfg(target_os = "windows")]
            {
                let old_fluentlogi = xdg_config_home()?.join(APP_DIR).join(CONFIG_FILE);
                if old_fluentlogi.is_file() {
                    return Ok(Some(old_fluentlogi));
                }
            }
            Ok(Some(
                xdg_config_home()?.join(LEGACY_APP_DIR).join(CONFIG_FILE),
            ))
        }
        Profile::Dev => Ok(None),
    }
}

/// Directory for downloaded application data; the device-render asset cache
/// lives under `data_dir()/assets`.
///
/// - Portable mode: `<portable_root>\data`.
/// - Windows (installed): `%APPDATA%\FluentLogi\data`.
/// - Unix: `$XDG_DATA_HOME/fluentlogi`, default `~/.local/share/fluentlogi`.
pub fn data_dir() -> Result<PathBuf, PathsError> {
    if Profile::current() == Profile::Production
        && let Some(root) = portable_root()
    {
        return Ok(root.join("data"));
    }
    #[cfg(target_os = "windows")]
    {
        Ok(windows_appdata_root(Profile::current())?.join("data"))
    }
    #[cfg(not(target_os = "windows"))]
    {
        Ok(xdg()?.data_dir().join(app_dir()))
    }
}

/// Directory for user-supplied custom hardware images and visual layout
/// overrides (`layout.toml`, `stage.{png,webp}`, `hero.{png,webp}`,
/// `side.{png,webp}`).
///
/// Kept strictly outside `data_dir()/assets` so `Settings -> Assets -> Clear
/// cache` never removes user customizations, and strictly separated between
/// portable and installed distributions:
///
/// - Portable mode: `<portable_root>\data\custom_hardware` (zero writes outside
///   the portable directory; preserved across `-portable.zip` updates).
/// - Windows (installed): `%APPDATA%\FluentLogi\data\custom_hardware` (isolated
///   from `%LocalAppData%\Programs\FluentLogi` `.msi` upgrades).
/// - Unix: `$XDG_DATA_HOME/fluentlogi/custom_hardware`, default
///   `~/.local/share/fluentlogi/custom_hardware`.
pub fn custom_hardware_dir() -> Result<PathBuf, PathsError> {
    Ok(data_dir()?.join(CUSTOM_HARDWARE_DIR_NAME))
}

/// Directory for user-imported Actions Ring icons (`SVG`, `PNG`, `WebP`).
///
/// Kept outside `data_dir()/assets` and separated between portable and
/// installed distributions:
///
/// - Portable mode: `<portable_root>\data\custom_icons`.
/// - Windows (installed): `%APPDATA%\FluentLogi\data\custom_icons`.
/// - Unix: `$XDG_DATA_HOME/fluentlogi/custom_icons`.
pub fn custom_icons_dir() -> Result<PathBuf, PathsError> {
    Ok(data_dir()?.join(CUSTOM_ICONS_DIR_NAME))
}

/// Resolve a stored Actions Ring custom icon path.
///
/// Relative filenames (such as `"macro-a1b2c3d4.svg"`) resolve inside
/// [`custom_icons_dir`] so portable copies survive folder or drive-letter
/// changes; existing absolute paths are returned unchanged. Relative paths
/// containing `..` parent traversal segments are rejected.
#[must_use]
pub fn resolve_custom_icon_path(stored: &str) -> Option<PathBuf> {
    let trimmed = stored.trim();
    if trimmed.is_empty() {
        return None;
    }
    let candidate = Path::new(trimmed);
    if candidate.is_absolute() {
        return Some(candidate.to_path_buf());
    }
    if candidate
        .components()
        .any(|component| matches!(component, std::path::Component::ParentDir))
    {
        return None;
    }
    Some(custom_icons_dir().ok()?.join(candidate))
}

/// Default directory where files received via Flow Cross-Border Drag and Drop
/// are saved when `[flow].receive_directory` is unset (`None`).
///
/// - Portable mode: `<portable_root>\data\flow_received` (strictly inside the
///   portable directory so zero files leak onto the host PC's `Downloads`).
/// - Installed mode: `<home_dir>/Downloads/FluentLogi Flow` when `<home_dir>/Downloads`
///   exists, falling back to `<data_dir>/flow_received`.
pub fn default_flow_receive_dir() -> Result<PathBuf, PathsError> {
    if Profile::current() == Profile::Production
        && let Some(root) = portable_root()
    {
        return Ok(root.join("data").join(FLOW_RECEIVED_DIR_NAME));
    }
    if let Ok(home) = home_dir() {
        let downloads = home.join("Downloads");
        if downloads.is_dir() {
            return Ok(downloads.join(FLOW_DOWNLOADS_FOLDER_NAME));
        }
    }
    Ok(data_dir()?.join(FLOW_RECEIVED_DIR_NAME))
}

/// Resolve the effective Flow receive directory from an optional user override
/// (`[flow].receive_directory`). Blank strings fall back to [`default_flow_receive_dir`].
pub fn resolve_flow_receive_dir(custom: Option<&str>) -> Result<PathBuf, PathsError> {
    if let Some(trimmed) = custom.map(str::trim).filter(|s| !s.is_empty()) {
        return Ok(PathBuf::from(trimmed));
    }
    default_flow_receive_dir()
}

/// Directory for rebuildable process state such as single-instance locks,
/// IPC sockets, and pending deeplinks.
///
/// - Portable mode: `<portable_root>\state`.
/// - Windows (installed): `%APPDATA%\FluentLogi\state`.
/// - Unix: `$XDG_STATE_HOME/fluentlogi`, default `~/.local/state/fluentlogi`.
pub fn state_dir() -> Result<PathBuf, PathsError> {
    if Profile::current() == Profile::Production
        && let Some(root) = portable_root()
    {
        return Ok(root.join("state"));
    }
    #[cfg(target_os = "windows")]
    {
        Ok(windows_appdata_root(Profile::current())?.join("state"))
    }
    #[cfg(not(target_os = "windows"))]
    {
        let xdg = xdg()?;
        Ok(xdg
            .state_dir()
            .map_or_else(|| xdg.data_dir().join(app_dir()), |dir| dir.join(app_dir())))
    }
}

/// Directory for daily rolling diagnostic log files (`desktop.<date>.log`,
/// `agent.<date>.log`, and `overlay.<date>.log`), strictly separated between
/// portable and installed distributions:
///
/// - Portable mode: `<portable_root>\logs` (completely self-contained inside
///   the portable directory and preserved across `-portable.zip` updates).
/// - Windows (installed): `%APPDATA%\FluentLogi\logs` (isolated in the user's
///   profile folder outside `%LocalAppData%\Programs\FluentLogi`).
/// - Unix: `<state_dir>/logs` (`$XDG_STATE_HOME/fluentlogi/logs`, defaulting
///   to `~/.local/state/fluentlogi/logs`).
pub fn logs_dir() -> Result<PathBuf, PathsError> {
    if Profile::current() == Profile::Production
        && let Some(root) = portable_root()
    {
        return Ok(root.join(LOGS_DIR_NAME));
    }
    #[cfg(target_os = "windows")]
    {
        Ok(windows_appdata_root(Profile::current())?.join(LOGS_DIR_NAME))
    }
    #[cfg(not(target_os = "windows"))]
    {
        Ok(state_dir()?.join(LOGS_DIR_NAME))
    }
}

/// Directory for full offline system backup archives and automatic rollback
/// snapshots (`auto-<reason>-<utc>.fluentlogi-backup.zip`), strictly separated
/// between portable and installed distributions:
///
/// - Portable mode: `<portable_root>\backups` (100% self-contained inside the
///   portable directory).
/// - Windows (installed): `%APPDATA%\FluentLogi\backups`.
/// - Unix: `<data_dir>/backups`.
pub fn backups_dir() -> Result<PathBuf, PathsError> {
    if Profile::current() == Profile::Production
        && let Some(root) = portable_root()
    {
        return Ok(root.join(BACKUPS_DIR_NAME));
    }
    #[cfg(target_os = "windows")]
    {
        Ok(windows_appdata_root(Profile::current())?.join(BACKUPS_DIR_NAME))
    }
    #[cfg(not(target_os = "windows"))]
    {
        Ok(data_dir()?.join(BACKUPS_DIR_NAME))
    }
}

/// Directory for runtime sockets - the background agent's IPC endpoint.
pub fn runtime_dir() -> Result<PathBuf, PathsError> {
    runtime_dir_for(Profile::current())
}

/// [`runtime_dir`] for a named profile, for tooling outside that profile.
pub fn runtime_dir_for(profile: Profile) -> Result<PathBuf, PathsError> {
    if profile == Profile::Production
        && let Some(root) = portable_root()
    {
        return Ok(root.join("state"));
    }
    #[cfg(target_os = "windows")]
    {
        Ok(windows_appdata_root(profile)?.join("state"))
    }
    #[cfg(not(target_os = "windows"))]
    {
        let xdg = xdg()?;
        Ok(xdg.runtime_dir().map_or_else(
            || xdg.config_dir().join(profile.app_dir()),
            |dir| dir.join(profile.app_dir()),
        ))
    }
}

/// Ordered list of directories searched for user-editable `*.toml` locale files
/// (highest priority first).
///
/// - Portable mode: strictly `<portable_root>/locales`.
/// - Installed / standard mode: `<config_dir>/locales` (user overrides that
///   survive upgrades) followed by `<install_root>/locales` (shipped editable
///   files installed beside the executable).
#[must_use]
pub fn locale_search_dirs() -> Vec<PathBuf> {
    if Profile::current() == Profile::Production
        && let Some(root) = portable_root()
    {
        return vec![root.join(LOCALES_DIR_NAME)];
    }
    let mut dirs = Vec::new();
    if let Ok(cfg) = config_dir() {
        dirs.push(cfg.join(LOCALES_DIR_NAME));
    }
    if let Some(install_root) = executable_install_root() {
        let candidate = install_root.join(LOCALES_DIR_NAME);
        if !dirs.contains(&candidate) {
            dirs.push(candidate);
        }
    }
    dirs
}

/// Primary directory shown when the user clicks "Open locales folder".
///
/// - Portable mode: `<portable_root>/locales`.
/// - Installed mode: `<install_root>/locales` when shipped beside the
///   executable, else `<config_dir>/locales`.
pub fn locales_dir() -> Result<PathBuf, PathsError> {
    if Profile::current() == Profile::Production
        && let Some(root) = portable_root()
    {
        return Ok(root.join(LOCALES_DIR_NAME));
    }
    if let Some(install_root) = executable_install_root() {
        let shipped = install_root.join(LOCALES_DIR_NAME);
        if shipped.is_dir() {
            return Ok(shipped);
        }
    }
    Ok(config_dir()?.join(LOCALES_DIR_NAME))
}

/// Path to the background agent's Unix-domain IPC socket: the GUI connects here
/// to reach the agent that owns device I/O.
pub fn agent_socket_path() -> Result<PathBuf, PathsError> {
    agent_socket_path_for(Profile::current())
}

/// [`agent_socket_path`] for a named profile: where tooling waits for a dev
/// agent it just started, without being a dev-profile process itself.
pub fn agent_socket_path_for(profile: Profile) -> Result<PathBuf, PathsError> {
    Ok(runtime_dir_for(profile)?.join("agent.sock"))
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use super::*;

    #[test]
    fn config_dir_keeps_fluentlogi_under_xdg_config_home() {
        assert!(config_dir().expect("config dir").ends_with("fluentlogi"));
    }

    #[test]
    fn data_dir_keeps_fluentlogi_under_xdg_data_home() {
        assert!(data_dir().expect("data dir").ends_with("fluentlogi"));
    }

    #[test]
    fn runtime_dir_keeps_fluentlogi_suffix() {
        assert!(runtime_dir().expect("runtime dir").ends_with("fluentlogi"));
    }

    #[test]
    fn a_named_profile_resolves_its_own_directories() {
        assert!(
            config_dir_for(Profile::Dev)
                .expect("dev config dir")
                .ends_with("fluentlogi-dev")
        );
        assert!(
            agent_socket_path_for(Profile::Dev)
                .expect("dev socket")
                .ends_with("fluentlogi-dev/agent.sock")
        );
        assert!(
            agent_socket_path_for(Profile::Production)
                .expect("production socket")
                .ends_with("fluentlogi/agent.sock")
        );
    }
}

#[cfg(test)]
mod portable_tests {
    use super::*;

    #[test]
    fn portable_marker_detects_root_for_gui_agent_and_bin_cli() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        std::fs::write(
            root.join(PORTABLE_MARKER_FILE),
            "{\n  \"source\": \"windows-portable\"\n}\n",
        )
        .expect("write marker");
        std::fs::create_dir_all(root.join("bin")).expect("mkdir bin");

        assert_eq!(
            detect_portable_root_from_exe(&root.join("FluentLogi.exe")),
            Some(root.to_path_buf())
        );
        assert_eq!(
            detect_portable_root_from_exe(&root.join("fluentlogi-agent.exe")),
            Some(root.to_path_buf())
        );
        assert_eq!(
            detect_portable_root_from_exe(&root.join("bin").join("fluentlogi.exe")),
            Some(root.to_path_buf())
        );
    }

    #[test]
    fn non_portable_or_missing_marker_returns_none() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert_eq!(
            detect_portable_root_from_exe(&dir.path().join("FluentLogi.exe")),
            None
        );

        std::fs::write(
            dir.path().join(PORTABLE_MARKER_FILE),
            r#"{"source":"windows-msi"}"#,
        )
        .expect("write non-portable marker");
        assert_eq!(
            detect_portable_root_from_exe(&dir.path().join("FluentLogi.exe")),
            None
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn installed_windows_config_dir_lives_under_appdata_without_mixed_slashes() {
        let dir = config_dir().expect("config dir");
        let rendered = dir.to_string_lossy();
        assert!(
            !rendered.contains('/'),
            "Windows config path must not contain forward slashes: {rendered}"
        );
        assert!(
            rendered.ends_with(r"\FluentLogi"),
            "Windows config dir should end with \\FluentLogi: {rendered}"
        );
    }

    #[test]
    fn custom_hardware_dir_is_a_sibling_of_assets_under_data_dir() {
        let data = data_dir().expect("data dir");
        let custom = custom_hardware_dir().expect("custom hardware dir");
        let assets = data.join("assets");
        assert_eq!(custom, data.join(CUSTOM_HARDWARE_DIR_NAME));
        assert_ne!(custom, assets);
        assert!(
            !custom.starts_with(&assets),
            "custom_hardware_dir must never live inside data_dir()/assets"
        );
        #[cfg(target_os = "windows")]
        {
            let rendered = custom.to_string_lossy();
            assert!(
                !rendered.contains('/'),
                "Windows custom hardware path must not contain forward slashes: {rendered}"
            );
        }
    }

    #[test]
    fn flow_receive_dir_honors_custom_override_and_defaults_cleanly() {
        let custom = resolve_flow_receive_dir(Some("  D:\\FlowInbox  ")).expect("custom dir");
        assert_eq!(custom, PathBuf::from("D:\\FlowInbox"));
        let fallback = resolve_flow_receive_dir(Some("   ")).expect("default dir");
        assert_eq!(
            fallback,
            default_flow_receive_dir().expect("default flow dir")
        );
    }

    #[test]
    fn custom_icons_dir_resolves_relative_names_and_rejects_parent_traversal() {
        let icons_dir = custom_icons_dir().expect("custom icons dir");
        assert_eq!(
            icons_dir,
            data_dir().expect("data dir").join(CUSTOM_ICONS_DIR_NAME)
        );
        assert_eq!(
            resolve_custom_icon_path("  brush-1234.svg  "),
            Some(icons_dir.join("brush-1234.svg"))
        );
        assert_eq!(resolve_custom_icon_path("   "), None);
        assert_eq!(resolve_custom_icon_path("../secret.svg"), None);
        let abs = std::env::temp_dir().join("ring-icon.png");
        assert_eq!(resolve_custom_icon_path(&abs.to_string_lossy()), Some(abs));
    }
}
