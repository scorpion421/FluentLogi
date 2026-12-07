//! CLI automation subcommands for inspecting, editing, and evaluating
//! per-application smooth-scrolling policies (`api scroll-policy`).

use std::path::Path;

use clap::{Args, Subcommand, ValueEnum};
use openlogi_core::app::{
    BUILTIN_SMOOTH_BROWSERS, SmoothReason, SmoothVerdict, normalize_app_pattern,
};
use openlogi_core::config::{
    AppSettings, Config, ConfigEdit, ConfigError, SmoothWheelMode, SmoothWheelPolicy,
};
use openlogi_core::device_order::{DeviceIdentity, DeviceStableId, PhysicalDeviceKey};
use openlogi_core::hid::DeviceRoute;
use openlogi_ipc::{AgentClient, AgentSnapshot};
use serde_json::{Value, json};
use tarpc::context;

use crate::agent;

use super::output::{ApiError, select_device};

/// Inspect, edit, or evaluate per-application smooth-scrolling policies.
#[derive(Debug, Args)]
pub struct ScrollPolicyArgs {
    /// Target device selector (opaque `api devices` ID or physical config key
    /// such as `unit:<hex>`). Omit to target the global app-wide policy.
    #[arg(long, global = true)]
    pub device: Option<String>,
    /// The scroll-policy operation to execute.
    #[command(subcommand)]
    pub command: ScrollPolicyCommand,
}

/// Operations supported under `api scroll-policy`.
#[derive(Debug, Subcommand)]
pub enum ScrollPolicyCommand {
    /// Read the effective smooth-scrolling policy.
    Get,
    /// Set the smooth-scrolling mode (`off`, `selective`, or `always`).
    SetMode {
        /// Desired smooth-scrolling mode.
        #[arg(value_enum)]
        mode: ScrollPolicyModeArg,
        /// Whether built-in browsers receive smooth scrolling in selective mode.
        #[arg(long)]
        include_builtin_browsers: Option<bool>,
    },
    /// Allow smooth scrolling for an application pattern (removes any exclusion).
    Allow {
        /// Application executable name, path, or wildcard pattern (`*`, `?`).
        pattern: String,
    },
    /// Exclude an application pattern from smooth scrolling (removes any allow entry).
    Exclude {
        /// Application executable name, path, or wildcard pattern (`*`, `?`).
        pattern: String,
    },
    /// Remove an application pattern from both enabled and disabled lists.
    Remove {
        /// Application executable name, path, or wildcard pattern (`*`, `?`).
        pattern: String,
    },
    /// Evaluate a target application identifier against the active policy.
    Eval {
        /// Executable name, full path, or application identifier to evaluate.
        target: String,
    },
}

/// Smooth-scrolling operating modes accepted at the CLI boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ScrollPolicyModeArg {
    /// Leave wheel input discrete (+/-120 notches).
    Off,
    /// Smooth built-in browsers and `enabled_apps` unless excluded by `disabled_apps`.
    Selective,
    /// Smooth all applications unless excluded by `disabled_apps`.
    Always,
}

impl From<ScrollPolicyModeArg> for SmoothWheelMode {
    fn from(mode: ScrollPolicyModeArg) -> Self {
        match mode {
            ScrollPolicyModeArg::Off => Self::Off,
            ScrollPolicyModeArg::Selective => Self::Selective,
            ScrollPolicyModeArg::Always => Self::Always,
        }
    }
}

enum PolicyScope {
    Global,
    Device {
        key: String,
        adopt_route: Option<String>,
    },
}

impl PolicyScope {
    fn label(&self) -> String {
        match self {
            Self::Global => "global".to_string(),
            Self::Device { key, .. } => format!("device:{key}"),
        }
    }

    fn read_policy(&self, config: &Config) -> SmoothWheelPolicy {
        match self {
            Self::Global => config
                .app_settings
                .effective_smooth_scroll_policy()
                .normalized(),
            Self::Device { key, .. } => config.smooth_wheel_policy(key).normalized(),
        }
    }

    fn write_policy(&self, config: &mut Config, policy: &SmoothWheelPolicy) {
        let normalized = policy.normalized();
        match self {
            Self::Global => store_app_smooth_scroll_policy(&mut config.app_settings, normalized),
            Self::Device { key, adopt_route } => {
                if let Some(route_key) = adopt_route
                    && let Some(physical) = PhysicalDeviceKey::parse(key)
                {
                    config.adopt_route(&physical, route_key, None);
                }
                let stored = (!normalized.is_default()).then_some(normalized);
                config.set_smooth_wheel_policy(key, stored);
            }
        }
    }
}

fn store_app_smooth_scroll_policy(settings: &mut AppSettings, normalized: SmoothWheelPolicy) {
    settings.smooth_scroll = normalized.mode != SmoothWheelMode::Off;
    settings.smooth_scroll_policy = (!normalized.is_default()).then_some(normalized);
}

/// Execute a `scroll-policy` subcommand against `path`, optionally notifying
/// `client` via `reload_config` when online.
pub(super) async fn execute(
    args: &ScrollPolicyArgs,
    path: &Path,
    client: Option<&AgentClient>,
) -> Result<Value, ApiError> {
    execute_with_snapshot(args, path, client, None).await
}

pub(super) async fn execute_with_snapshot(
    args: &ScrollPolicyArgs,
    path: &Path,
    client: Option<&AgentClient>,
    preloaded_snapshot: Option<&AgentSnapshot>,
) -> Result<Value, ApiError> {
    // Reject empty patterns before touching config or agent IPC.
    let validated_pattern = match &args.command {
        ScrollPolicyCommand::Allow { pattern }
        | ScrollPolicyCommand::Exclude { pattern }
        | ScrollPolicyCommand::Remove { pattern } => Some(require_pattern(pattern)?),
        ScrollPolicyCommand::Get
        | ScrollPolicyCommand::SetMode { .. }
        | ScrollPolicyCommand::Eval { .. } => None,
    };

    let edit =
        ConfigEdit::load(path).map_err(|error| ApiError::new("config_error", error.to_string()))?;
    let scope = resolve_scope(
        args.device.as_deref(),
        edit.config(),
        client,
        preloaded_snapshot,
    )
    .await?;

    match &args.command {
        ScrollPolicyCommand::Get => {
            let policy = scope.read_policy(edit.config());
            Ok(policy_json(&scope, &policy, None))
        }
        ScrollPolicyCommand::Eval { target } => {
            let policy = scope.read_policy(edit.config());
            let evaluation = policy.evaluate(Some(target));
            Ok(json!({
                "scope": scope.label(),
                "target": target,
                "verdict": verdict_str(evaluation.verdict),
                "reason": reason_json(&evaluation.reason),
            }))
        }
        ScrollPolicyCommand::SetMode {
            mode,
            include_builtin_browsers,
        } => {
            let mut policy = scope.read_policy(edit.config());
            let target_mode = SmoothWheelMode::from(*mode);
            if target_mode == SmoothWheelMode::Selective
                && policy.mode != SmoothWheelMode::Selective
                && policy.enabled_apps.is_empty()
                && policy.disabled_apps.is_empty()
            {
                policy.enabled_apps = SmoothWheelPolicy::selective_with_defaults().enabled_apps;
            }
            policy.mode = target_mode;
            if let Some(include) = include_builtin_browsers {
                policy.include_builtin_browsers = *include;
            }
            commit_and_reload(edit, &scope, policy, client).await
        }
        ScrollPolicyCommand::Allow { .. } => {
            let pattern = validated_pattern.unwrap_or_default();
            let mut policy = scope.read_policy(edit.config());
            policy
                .disabled_apps
                .retain(|existing| normalize_app_pattern(existing) != pattern);
            if !policy
                .enabled_apps
                .iter()
                .any(|existing| normalize_app_pattern(existing) == pattern)
            {
                policy.enabled_apps.push(pattern);
            }
            commit_and_reload(edit, &scope, policy, client).await
        }
        ScrollPolicyCommand::Exclude { .. } => {
            let pattern = validated_pattern.unwrap_or_default();
            let mut policy = scope.read_policy(edit.config());
            policy
                .enabled_apps
                .retain(|existing| normalize_app_pattern(existing) != pattern);
            if !policy
                .disabled_apps
                .iter()
                .any(|existing| normalize_app_pattern(existing) == pattern)
            {
                policy.disabled_apps.push(pattern);
            }
            commit_and_reload(edit, &scope, policy, client).await
        }
        ScrollPolicyCommand::Remove { .. } => {
            let pattern = validated_pattern.unwrap_or_default();
            let mut policy = scope.read_policy(edit.config());
            policy
                .enabled_apps
                .retain(|existing| normalize_app_pattern(existing) != pattern);
            policy
                .disabled_apps
                .retain(|existing| normalize_app_pattern(existing) != pattern);
            commit_and_reload(edit, &scope, policy, client).await
        }
    }
}

fn require_pattern(raw: &str) -> Result<String, ApiError> {
    let normalized = normalize_app_pattern(raw);
    if normalized.is_empty() {
        return Err(ApiError::new(
            "invalid_value",
            "application pattern must not be empty",
        ));
    }
    Ok(normalized)
}

async fn resolve_scope(
    selector: Option<&str>,
    config: &Config,
    client: Option<&AgentClient>,
    preloaded_snapshot: Option<&AgentSnapshot>,
) -> Result<PolicyScope, ApiError> {
    let Some(selector) = selector else {
        return Ok(PolicyScope::Global);
    };
    if selector.trim().is_empty() {
        return Err(ApiError::new(
            "invalid_value",
            "device selector must not be empty",
        ));
    }
    if config.devices.contains_key(selector) || PhysicalDeviceKey::parse(selector).is_some() {
        return Ok(PolicyScope::Device {
            key: selector.to_string(),
            adopt_route: None,
        });
    }

    let fetched_snapshot;
    let snapshot = if let Some(snapshot) = preloaded_snapshot {
        snapshot
    } else if let Some(client) = client {
        fetched_snapshot = agent::call(client.snapshot(context::current())).await?;
        &fetched_snapshot
    } else {
        return Err(ApiError::new(
            "agent_unavailable",
            "agent is offline; pass a persistent device config key or start the agent to resolve a route ID",
        ));
    };

    resolve_device_from_snapshot(snapshot, config, selector)
}

fn resolve_device_from_snapshot(
    snapshot: &AgentSnapshot,
    config: &Config,
    selector: &str,
) -> Result<PolicyScope, ApiError> {
    let route = select_device(snapshot, selector)?;
    let (slot, model) = snapshot
        .inventory
        .iter()
        .find_map(|inventory| {
            inventory.paired.iter().find_map(|paired| {
                (DeviceRoute::for_slot(inventory, paired.slot).as_ref() == Some(&route))
                    .then_some(paired)
                    .and_then(|paired| paired.model_info.as_ref().map(|model| (paired.slot, model)))
            })
        })
        .ok_or_else(|| {
            ApiError::new(
                "identity_unavailable",
                "saving requires a probed HID++ device identity",
            )
        })?;
    let identity = DeviceIdentity::from_parts(model.serial_number.as_deref(), model.unit_id);
    if identity.config_key().is_none() {
        return Err(ApiError::new(
            "identity_unavailable",
            "device has no persistent physical identity",
        ));
    }
    let stable = DeviceStableId::from_parts(
        Some(&route),
        slot,
        model.serial_number.as_deref(),
        model.unit_id,
    );
    let key = config
        .resolve_device_key(&stable, Some(&identity))
        .ok_or_else(|| {
            ApiError::new(
                "identity_unavailable",
                "device has no persistent configuration key",
            )
        })?;
    let route_key = stable.route_key();
    let adopt_route = (key.as_str() != route_key).then_some(route_key);
    Ok(PolicyScope::Device {
        key: key.into_string(),
        adopt_route,
    })
}

async fn commit_and_reload(
    mut edit: ConfigEdit,
    scope: &PolicyScope,
    policy: SmoothWheelPolicy,
    client: Option<&AgentClient>,
) -> Result<Value, ApiError> {
    let normalized = policy.normalized();
    scope.write_policy(edit.config_mut(), &normalized);
    edit.commit().map_err(|error| commit_error(&error))?;

    let agent_reloaded = if let Some(client) = client {
        match agent::call(client.reload_config(context::current())).await {
            Ok(Ok(())) => true,
            Ok(Err(error)) => {
                return Err(ApiError::new(
                    "config_reload_failed",
                    format!(
                        "configuration was saved, but the agent rejected reload: {}",
                        error.message
                    ),
                )
                .after_write("saved"));
            }
            Err(error) => {
                return Err(ApiError::new(
                    "config_reload_unknown",
                    format!(
                        "configuration was saved, but reload acknowledgement was lost: {error:?}"
                    ),
                )
                .after_write("saved"));
            }
        }
    } else {
        false
    };

    Ok(policy_json(scope, &normalized, Some(agent_reloaded)))
}

fn commit_error(error: &ConfigError) -> ApiError {
    let code = match error {
        ConfigError::Conflict { .. } => "config_conflict",
        ConfigError::Write { source, .. } if source.kind() == std::io::ErrorKind::WouldBlock => {
            "config_busy"
        }
        _ => "config_save_failed",
    };
    ApiError::new(code, format!("configuration was not saved: {error}")).after_write("not_saved")
}

const fn mode_str(mode: SmoothWheelMode) -> &'static str {
    match mode {
        SmoothWheelMode::Off => "off",
        SmoothWheelMode::Selective => "selective",
        SmoothWheelMode::Always => "always",
    }
}

const fn verdict_str(verdict: SmoothVerdict) -> &'static str {
    match verdict {
        SmoothVerdict::Standard120 => "standard120",
        SmoothVerdict::SmoothHiDpi => "smooth_hi_dpi",
    }
}

fn reason_json(reason: &SmoothReason) -> Value {
    match reason {
        SmoothReason::ModeOff => json!({ "tier": "mode_off", "rule": Value::Null }),
        SmoothReason::ModeAlways => json!({ "tier": "mode_always", "rule": Value::Null }),
        SmoothReason::NoTargetApp => json!({ "tier": "no_target_app", "rule": Value::Null }),
        SmoothReason::MatchedDisabled(rule) => json!({ "tier": "disabled_apps", "rule": rule }),
        SmoothReason::MatchedBuiltinBrowser(rule) => {
            json!({ "tier": "builtin_browsers", "rule": rule })
        }
        SmoothReason::MatchedEnabled(rule) => json!({ "tier": "enabled_apps", "rule": rule }),
        SmoothReason::UnmatchedFallback => {
            json!({ "tier": "unmatched_fallback", "rule": Value::Null })
        }
    }
}

fn policy_json(scope: &PolicyScope, policy: &SmoothWheelPolicy, agent_reloaded: Option<bool>) -> Value {
    let mut data = json!({
        "scope": scope.label(),
        "mode": mode_str(policy.mode),
        "include_builtin_browsers": policy.include_builtin_browsers,
        "builtin_browsers": BUILTIN_SMOOTH_BROWSERS,
        "enabled_apps": policy.enabled_apps,
        "disabled_apps": policy.disabled_apps,
    });
    if let Some(reloaded) = agent_reloaded {
        data["agent_reloaded"] = json!(reloaded);
    }
    data
}
