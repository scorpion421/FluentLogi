//! Lightweight mtime-cached reader for [`HudOverlaySettings`] and
//! [`Appearance`] in `config.toml`.
//!
//! Lets `fluentlogi-overlay` honor live position, target display, opacity,
//! edge distance, duration, and theme appearance updates immediately after
//! Settings writes `config.toml` without adding extra IPC round-trips or
//! breaking existing headless tests.

use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

use openlogi_core::config::{Appearance, Config, HudOverlaySettings};

struct CachedHudConfig {
    modified: Option<SystemTime>,
    settings: HudOverlaySettings,
    appearance: Appearance,
}

fn cache() -> &'static Mutex<CachedHudConfig> {
    static CACHE: OnceLock<Mutex<CachedHudConfig>> = OnceLock::new();
    CACHE.get_or_init(|| {
        Mutex::new(CachedHudConfig {
            modified: None,
            settings: HudOverlaySettings::default(),
            appearance: Appearance::default(),
        })
    })
}

fn load_cached() -> (HudOverlaySettings, Appearance) {
    if cfg!(test) {
        return (HudOverlaySettings::default(), Appearance::default());
    }
    let Ok(path) = openlogi_core::paths::config_path() else {
        return (HudOverlaySettings::default(), Appearance::default());
    };
    let modified = std::fs::metadata(&path)
        .ok()
        .and_then(|meta| meta.modified().ok());
    let mut guard = cache()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if modified.is_some() && guard.modified == modified {
        return (guard.settings, guard.appearance);
    }
    let (settings, appearance) = match Config::load_from_path(&path) {
        Ok(config) => (
            config.app_settings.hud_overlay.resolved(),
            config.app_settings.appearance,
        ),
        Err(_) => (HudOverlaySettings::default(), Appearance::default()),
    };
    guard.modified = modified;
    guard.settings = settings;
    guard.appearance = appearance;
    (settings, appearance)
}

/// Return the active [`HudOverlaySettings`], re-reading `config.toml` only when
/// its modification timestamp changes. Falls back to defaults in tests or when
/// no config file exists yet.
#[must_use]
pub(crate) fn current() -> HudOverlaySettings {
    load_cached().0
}

/// Resolve whether transient status popups should render with the Fluent 2 dark
/// surface (`true`) or light surface (`false`), honoring `AppSettings.appearance`.
#[must_use]
pub(crate) fn is_dark_mode() -> bool {
    match load_cached().1 {
        Appearance::Dark | Appearance::System => true,
        Appearance::Light => false,
    }
}
