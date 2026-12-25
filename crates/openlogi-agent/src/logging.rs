//! Agent tracing setup: delegates to [`openlogi_core::logging`] so the agent,
//! desktop GUI, and overlay share live [`LogLevel`] hot-reloading and write
//! separated daily log files (`agent.<date>.log`) under
//! [`openlogi_core::paths::logs_dir`].

use openlogi_core::config::LogLevel;

/// Install the agent's reloadable tracing subscriber before acquiring the
/// single-instance lock. Starts with [`LogLevel::Off`] so duplicate exiting
/// instances never create log files; `main` applies the persisted
/// `app_settings.log_level` immediately after loading `config.toml`.
pub(crate) fn init() {
    openlogi_core::logging::init_process("agent", LogLevel::Off);
}

/// Apply the persisted [`LogLevel`] from `config.toml` live at startup and on
/// every `reload_config`.
pub(crate) fn apply_level(level: LogLevel) {
    openlogi_core::logging::set_log_level(level);
}
