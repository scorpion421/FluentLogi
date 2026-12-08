//! Lightweight mtime-cached reader for [`HudOverlaySettings`] in `config.toml`.
//!
//! Lets `fluentlogi-overlay` honor live position, target display, opacity,
//! edge distance, and duration updates immediately after Settings writes
//! `config.toml` without adding extra IPC round-trips or breaking existing
//! headless tests.

use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

use openlogi_core::config::{Config, HudOverlaySettings};

struct CachedHudConfig {
    modified: Option<SystemTime>,
    settings: HudOverlaySettings,
}

fn cache() -> &'static Mutex<CachedHudConfig> {
    static CACHE: OnceLock<Mutex<CachedHudConfig>> = OnceLock::new();
    CACHE.get_or_init(|| {
        Mutex::new(CachedHudConfig {
            modified: None,
            settings: HudOverlaySettings::default(),
        })
    })
}

/// Return the active [`HudOverlaySettings`], re-reading `config.toml` only when
/// its modification timestamp changes. Falls back to defaults in tests or when
/// no config file exists yet.
#[must_use]
pub(crate) fn current() -> HudOverlaySettings {
    if cfg!(test) {
        return HudOverlaySettings::default();
    }
    let Ok(path) = openlogi_core::paths::config_path() else {
        return HudOverlaySettings::default();
    };
    let modified = std::fs::metadata(&path)
        .ok()
        .and_then(|meta| meta.modified().ok());
    let mut guard = cache()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if modified.is_some() && guard.modified == modified {
        return guard.settings;
    }
    let resolved = match Config::load_from_path(&path) {
        Ok(config) => config.app_settings.hud_overlay.resolved(),
        Err(_) => HudOverlaySettings::default(),
    };
    guard.modified = modified;
    guard.settings = resolved;
    resolved
}
