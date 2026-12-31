//! Lightweight mtime-cached reader for [`HudOverlaySettings`] and
//! [`Appearance`] in `config.toml`.
//!
//! Lets `fluentlogi-overlay` honor live position, target display, opacity,
//! edge distance, duration, and theme appearance updates immediately after
//! Settings writes `config.toml` without adding extra IPC round-trips or
//! breaking existing headless tests.

use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

use openlogi_core::config::{Appearance, BatteryAlertSettings, Config, HudOverlaySettings};

struct CachedHudConfig {
    modified: Option<SystemTime>,
    settings: HudOverlaySettings,
    appearance: Appearance,
    battery_alerts: BatteryAlertSettings,
}

fn cache() -> &'static Mutex<CachedHudConfig> {
    static CACHE: OnceLock<Mutex<CachedHudConfig>> = OnceLock::new();
    CACHE.get_or_init(|| {
        Mutex::new(CachedHudConfig {
            modified: None,
            settings: HudOverlaySettings::default(),
            appearance: Appearance::default(),
            battery_alerts: BatteryAlertSettings::default(),
        })
    })
}

fn load_cached() -> (HudOverlaySettings, Appearance, BatteryAlertSettings) {
    if cfg!(test) {
        return (
            HudOverlaySettings::default(),
            Appearance::default(),
            BatteryAlertSettings::default(),
        );
    }
    let Ok(path) = openlogi_core::paths::config_path() else {
        return (
            HudOverlaySettings::default(),
            Appearance::default(),
            BatteryAlertSettings::default(),
        );
    };
    let modified = std::fs::metadata(&path)
        .ok()
        .and_then(|meta| meta.modified().ok());
    let mut guard = cache()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if modified.is_some() && guard.modified == modified {
        return (guard.settings, guard.appearance, guard.battery_alerts);
    }
    let (settings, appearance, battery_alerts) = match Config::load_from_path(&path) {
        Ok(config) => (
            config.app_settings.hud_overlay.resolved(),
            config.app_settings.appearance,
            config.app_settings.battery_alerts.resolved(),
        ),
        Err(_) => (
            HudOverlaySettings::default(),
            Appearance::default(),
            BatteryAlertSettings::default(),
        ),
    };
    guard.modified = modified;
    guard.settings = settings;
    guard.appearance = appearance;
    guard.battery_alerts = battery_alerts;
    (settings, appearance, battery_alerts)
}

/// Return the active [`HudOverlaySettings`], re-reading `config.toml` only when
/// its modification timestamp changes. Falls back to defaults in tests or when
/// no config file exists yet.
#[must_use]
pub(crate) fn current() -> HudOverlaySettings {
    load_cached().0
}

/// Return the active [`BatteryAlertSettings`], re-reading `config.toml` only when
/// its modification timestamp changes.
#[must_use]
pub(crate) fn battery_alerts() -> BatteryAlertSettings {
    load_cached().2
}

/// Resolve whether transient status popups should render with the Fluent 2 dark
/// surface (`true`) or light surface (`false`), honoring `AppSettings.appearance`.
///
/// For [`Appearance::System`], queries the live OS theme outside the
/// `config.toml` mtime cache so Windows Light/Dark switches apply immediately.
#[must_use]
pub(crate) fn is_dark_mode() -> bool {
    resolve_dark_mode(load_cached().1, system_is_dark_mode)
}

fn resolve_dark_mode(appearance: Appearance, system_is_dark: impl FnOnce() -> bool) -> bool {
    match appearance {
        Appearance::Dark => true,
        Appearance::Light => false,
        Appearance::System => system_is_dark(),
    }
}

/// Convert the Windows `AppsUseLightTheme` registry DWORD into a dark-mode flag
/// (`0` -> dark `true`, `1` -> light `false`, missing/error -> dark `true`).
#[cfg_attr(
    not(any(target_os = "windows", test)),
    expect(dead_code, reason = "used on Windows targets and cross-platform tests")
)]
const fn apps_use_light_theme_to_dark_mode(apps_use_light_theme: Option<u32>) -> bool {
    !matches!(apps_use_light_theme, Some(1))
}

#[cfg(target_os = "windows")]
fn system_is_dark_mode() -> bool {
    use winreg::RegKey;
    use winreg::enums::HKEY_CURRENT_USER;

    let value: Option<u32> = RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize")
        .ok()
        .and_then(|key| key.get_value("AppsUseLightTheme").ok());
    apps_use_light_theme_to_dark_mode(value)
}

#[cfg(not(target_os = "windows"))]
fn system_is_dark_mode() -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appearance_dark_and_light_override_system_theme() {
        assert!(resolve_dark_mode(Appearance::Dark, || false));
        assert!(!resolve_dark_mode(Appearance::Light, || true));
    }

    #[test]
    fn appearance_system_follows_live_os_theme_query() {
        assert!(resolve_dark_mode(Appearance::System, || true));
        assert!(!resolve_dark_mode(Appearance::System, || false));
    }

    #[test]
    fn apps_use_light_theme_dword_maps_zero_to_dark_one_to_light_and_none_to_dark() {
        assert!(apps_use_light_theme_to_dark_mode(Some(0)));
        assert!(!apps_use_light_theme_to_dark_mode(Some(1)));
        assert!(apps_use_light_theme_to_dark_mode(None));
    }
}
