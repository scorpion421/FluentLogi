//! User configuration, persisted as TOML at the platform-standard config
//! path.
//!
//! Per-device state (button bindings, …) lives under the
//! [`Config::devices`] map, keyed by the device's own identity such as
//! `"unit:6be9d300"` - or, for a device that reports none, by the route it was
//! reached on, such as `"receiver:abc123:slot:2"`. Schema migrations branch on
//! [`Config::schema_version`].

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

mod button_map;
mod device;
#[cfg(feature = "fs")]
mod edit;
#[cfg(feature = "fs")]
mod file;
mod flow;
mod function_key;
mod gestures;
mod identity;
mod key_trigger;
mod migrate;
mod per_app;
mod per_device;
mod popup_rules;
mod profile_bundle;
mod revision;
mod settings;
mod starter_templates;
mod tray_menu;
mod wheel_hold;

// Stacked, not `all(test, …)`: clippy reads the combined form as a test
// outside a test module and withdraws the `unwrap`/`expect` exemption.
#[cfg(test)]
#[cfg(feature = "fs")]
mod tests;

pub use crate::device::{BatteryAlertSettings, BatteryReminderInterval};
pub use crate::smart_actions::{
    AppLifecycleEvent, BacklightEffectPreset, DeviceWorkflowOp, SMART_ACTION_BUNDLE_VERSION,
    SequenceEvent, SequenceModifier, SequenceTiming, SmartAction, SmartActionBundle,
    SmartActionBundleError, SmartActionCategory, SmartActionRepeatMode, SmartActionTrigger,
    WindowManagementOp, builtin_smart_action_templates, sanitize_smart_action_id,
};
pub use device::{DeviceConfig, DeviceIdentity, DisableKey, LinkConfig, LinkOverrides};
#[cfg(feature = "fs")]
pub use edit::{ConfigEdit, DeviceEdit, DeviceEditError, DeviceSetting};
#[cfg(all(test, feature = "fs", unix))]
use file::resolve_symlinks;
#[cfg(feature = "fs")]
pub use file::{ConfigError, ConfigFile};
#[cfg(all(test, feature = "fs"))]
use file::{backup_existing_config, config_backup_path};
pub use flow::{
    DEFAULT_CORNER_DEADZONE_PX, DEFAULT_EXCLUDED_APPS, DEFAULT_MAX_FILE_SIZE_MIB,
    DEFAULT_TRANSITION_BUFFER_MS, FlowAdjacentSegment, FlowConfig, FlowConfigError,
    FlowConfigParts, FlowDevice, FlowEdge, FlowHostSlot, FlowLayout, FlowPeer, FlowPeerName,
    FlowPublicKey, FlowTopologyNode, FlowTransferMode, MAX_CORNER_DEADZONE_PX,
    MAX_TRANSITION_BUFFER_MS, MIN_TRANSITION_BUFFER_MS, SELF_CHANNEL, TOPOLOGY_SNAP_TOLERANCE_PX,
    canonicalize_mac_address,
};
pub use function_key::FunctionKey;
pub use identity::canonical_device_key;
pub use key_trigger::{KeyModifiers, KeyTrigger, KeyboardConfig, ParseTriggerError};
pub use popup_rules::{
    CustomPopupRule, FormattedCustomPopup, PopupAccent, PopupEventSettings, PopupSignalContext,
    PopupStateFilter, PopupTriggerKind,
};
pub use profile_bundle::{
    DeviceProfileBundle, PROFILE_BUNDLE_VERSION, ProfileBundle, ProfileBundleError,
    SharedRingBundle,
};
pub use revision::ConfigRevision;
pub use settings::LightSettings;
pub use settings::{
    AppIcon, AppSettings, Appearance, AssetSourcePreference, CameraControls, CameraStreamMode,
    DeviceViewMode, GKeyOwner, GamingKeyMode, GlideShape, HudDisplayTarget, HudOverlaySettings,
    HudPosition, Lighting, LogLevel, MomentumParams, MomentumScrolling, MouseProfileTarget,
    OnboardMemory, SMARTSHIFT_AUTO_DISENGAGE_DEFAULT, SMARTSHIFT_MIN_AUTO_DISENGAGE,
    ScrollResolution, SmartShift, SmoothWheelMode, SmoothWheelPolicy, ThumbwheelSensitivity,
    UiScale, UpdateCheckInterval, VerticalScrollSensitivity, WheelMode,
};
pub use starter_templates::{
    STARTER_TEMPLATES, StarterAppTemplate, apply_starter_template,
    apply_starter_template_for_device, apply_starter_template_to_action_ring,
    starter_template_by_id, starter_template_ring_layout, starter_templates,
};
pub use tray_menu::{
    TrayLeftClickAction, TrayMenuConfig, TrayMenuEntry, TrayMenuItemKind, TrayTooltipConfig,
    TrayTooltipEntry, TrayTooltipItemKind,
};

use crate::app::AppAliases;
use crate::binding::{Action, ActionRingConfig};
#[cfg(all(test, feature = "fs"))]
use crate::binding::{Binding, ButtonId, GestureDirection};
/// The schema version the current build produces. Bumped whenever the
/// persisted shape or enum vocabulary changes; readers inspect this value
/// before consuming the rest of the file.
///
/// v18 adds configurable periodic background update checking
/// (`UpdateCheckInterval` and `AppSettings::update_check_interval`), optional
/// update indicator switches (`show_header_update_button`,
/// `show_tray_update_badge`, `show_tray_update_menu_item`), and
/// `TrayMenuItemKind::InstallUpdate`.
///
/// v17 adds nine classic continuous/media/presenter `Action` variants
/// (`Pan2D`, `PanTouch`, `PanSpaceDrag`, `RotateLeft`, `RotateRight`,
/// `ZoomRotate2D`, `MediaFastForward`, `MediaRewind`, `PresenterAirMouse`),
/// `MX-Shift` main-wheel rotation targets (`MainWheelUp`, `MainWheelDown`),
/// diverted tilt-wheel 4-way/5-way gesture bindings (`WheelTiltLeft`,
/// `WheelTiltRight`), `Capabilities::sensor_3d` (`0x1a01`) and `0x6110`/`0x6120`
/// touchpad detection, per-tool `Crown` tactile overrides (`tool_tactile_modes`)
/// and plugin WebSocket opt-in (`enable_plugin_websocket`), 2-slot
/// `pointer_speed_presets` and `per_app_pointer_speed`,
/// `AppSettings::media_hold_to_seek`, and `FlowConfig::edge_highlight`.
///
/// v16 widens `per_app_bindings` from `Action` to full [`Binding`] shapes
/// (`Single`, `Gesture`, `LongPress`, `WheelHold`), adds `ThumbwheelDoubleTap`,
/// `ClickCount` on `ModifiedClick`, 11 classic `Logitech Options` actions
/// (`InteractiveDpiControl`, `CycleCrownTool`, `OpenFluentLogi`, `ContextMenu`,
/// `MediaStop`, `OpenDefaultMail`, `OpenMediaPlayer`, `MinimizeAllWindows`,
/// `SignOut`, `Hibernate`, `ShutDown`), `DuoLink` free-hand `Fn` motion gestures
/// (`fn_freehand_gestures`, `per_app_fn_freehand_gestures`), per-application
/// scroll and thumbwheel overrides (`invert_thumbwheel`, `per_app_invert_scroll`,
/// `per_app_thumbwheel_sensitivity`, `per_app_invert_thumbwheel`), and `Crown`
/// multi-tool `tool_cycle` + `show_touch_hud`.
///
/// v15 adds per-device primary left/right click swapping (`swap_left_right`),
/// keyboard `Fn` `DuoLink` `MX-Shift` activation (`fn_triggers_mx_shift`), and
/// `G-Shift` / `MX-Shift` 4-way and 5-way gesture overlays (`gshift_gesture_bindings`).
///
/// v14 adds the reusable top-level `smart_actions` library (buttonless global
/// hotkeys, application lifecycle triggers, live input sequences, repeat modes,
/// and hardware/window workflow steps), configurable `battery_alerts` thresholds,
/// and per-device `crown` (`0x4600`) and `touchpad` (`0x6501` / `0x6100`) tables.
///
/// v13 adds the top-level shared `[action_ring]` table (including global
/// keyboard shortcut, 2-way analog slot adjusters, multi-level sub-rings, and
/// behavior/opacity/timeout settings) plus per-device `use_custom_action_ring`
/// opt-in overrides. Pre-v13 customized device rings promote automatically into
/// `[action_ring]` on load without losing multi-device differences.
///
/// v12 adds selective per-application smooth-scrolling policies
/// ([`SmoothWheelPolicy`] and [`SmoothWheelMode`]) on devices and app settings.
/// Pre-v12 device `smooth_wheel = true` flags migrate on load to an explicit
/// `mode = "always"` policy.
///
/// v11 adds the `[flow]` section for cross-machine device handoff. Nothing
/// older needs migrating, and a file without it loads as disabled Flow. The
/// bump makes a v10 build refuse a file that may hold `[flow]` at the version
/// check, instead of failing on the unknown field.
///
/// v10 adds per-device [`DeviceConfig::disabled_keys`]. Older files omit the
/// setting and leave the firmware unmanaged. The bump makes a v9 build reject
/// a file that stores the field at the version check instead of failing after
/// parsing an unknown field.
///
/// v9 adds the `[apps]` alias table and `app:<alias>` per-app profile keys
/// (see [`Config::apps`]). Nothing older needs migrating; the bump makes a v8
/// build refuse a file that may hold either at the version check, instead of
/// failing on the unknown table or keeping `app:` profiles that never match.
///
/// v8 adds `{ click = ..., wheel = "HorizontalScroll" }` wheel-hold button
/// bindings and the per-device `smooth_wheel` switch. Nothing older needs
/// migrating; the bump makes a v7 build refuse a file that may hold either at
/// the version check, instead of failing on the binding shape or the unknown
/// device field.
///
/// v7 aligns the thumb-wheel scroll defaults with its normalised physical
/// direction. Pre-v7 explicit default pairs are migrated in device and
/// per-application profiles so they remain native rather than becoming a
/// reversal (see `Config::migrate_thumbwheel_native_direction`).
///
/// v6 adds threshold-based `{ short = ..., long = ... }` button bindings.
///
/// v5 also drops the transport prefix from `direct:` keys: `direct:046d:c08d:unit:6be9d300`
/// names the mouse *and the cable it was plugged into*, so a device moved to a
/// different route was silently orphaned from its settings.
/// [`Config::migrate_transport_scoped_keys`] rewrites such a key to its bare
/// identity fragment (`unit:6be9d300`) - including `selected_device` and every
/// `host_switch_targets` entry - and keeps the dropped route as a
/// [`DeviceConfig::links`] entry. `receiver:` keys are left alone: nothing on
/// disk says which device occupies a pairing slot, so those are folded at
/// runtime instead, on the next online sighting (see `adopt_route`).
///
/// v5 adds the app-wide `ui_scale` preference. Older files default to the
/// standard 100% scale.
///
/// Per-device custom names and the Home gallery view preference are optional
/// and did not require a version bump: absent fields use the model name and
/// responsive grid respectively.
///
/// v4 removes the one-gesture-button-per-device owner lock: gesture mode is a
/// per-button fact read from the binding shape, so `gesture_owner` no longer
/// serializes. Loading a v3-or-older file resolves the old owner and rewrites
/// the shapes to dispatch identically
/// (see `Config::migrate_owner_locked_gestures`); the version gate is what
/// keeps that pass off v4 files, where several gesture-shaped buttons are a
/// deliberate state, not a dormant leftover.
///
/// v3 changes the device map from model keys to physical-device keys. No v2
/// device entries are migrated because model-scoped settings cannot be assigned
/// safely when two identical devices exist.
///
/// v2 merged the per-device `button_bindings` + `gesture_bindings` maps into a
/// single `bindings: BTreeMap<ButtonId, Binding>`. A v1 file still loads (the
/// `RawDeviceConfig` shim folds the legacy fields) and self-heals to v2 on the
/// next save; [`Config::load_from_path`] accepts supported versions `1` through
/// [`SCHEMA_VERSION`] so an invalid or forward file fails loudly instead of
/// silently losing bindings.
pub const SCHEMA_VERSION: u32 = 18;

/// Top-level config document.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// Schema version the file was written with. Compared against
    /// [`SCHEMA_VERSION`] on load: supported older layouts migrate, while zero
    /// and newer layouts are rejected rather than silently losing settings.
    pub schema_version: u32,
    /// Non-device-scoped preferences (autostart, tray, language, …).
    #[serde(default, skip_serializing_if = "AppSettings::is_default")]
    pub app_settings: AppSettings,
    /// Physical config key of the active device, persisted so a
    /// restart restores the last view rather than always landing on the
    /// first paired device. `None` means "fall back to the first device".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_device: Option<String>,
    /// Cross-machine Flow handoff configuration.
    #[serde(default, skip_serializing_if = "FlowConfig::is_default")]
    pub flow: FlowConfig,
    /// Shared cross-device Actions Ring settings, global keyboard shortcut,
    /// sub-rings, and per-application ring layouts.
    #[serde(default, skip_serializing_if = "ActionRingConfig::is_default")]
    pub action_ring: ActionRingConfig,
    /// Reusable named Smart Actions 2.0 library, keyed by stable Smart Action ID.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub smart_actions: BTreeMap<String, crate::smart_actions::SmartAction>,
    /// When set (see [`Self::ephemeral`]), [`Self::save_atomic`] is a no-op:
    /// this config never writes the on-disk file. Never true for a loaded or
    /// default-constructed config.
    #[serde(skip)]
    // Read only by the `fs` half, which is where saving happens. The field
    // stays in every build: `Config::ephemeral()` is public API, and a field
    // that exists conditionally is a struct whose shape depends on a feature.
    #[cfg_attr(
        not(feature = "fs"),
        expect(dead_code, reason = "only the `fs` half suppresses a save")
    )]
    ephemeral: bool,
    /// Per-device state, normally keyed by the stable physical-device
    /// identifier (e.g. `"receiver:abc123:slot:2"`). A serial-less camera's
    /// custom name instead uses its OS capture id so same-model cameras remain
    /// distinguishable.
    #[serde(default)]
    pub devices: BTreeMap<String, DeviceConfig>,
    /// Keyboard remappings, independent of device. The function-key remapper
    /// (M1) reads this; `#[serde(default)]` keeps older configs without a
    /// `[keyboard]` section loading unchanged.
    #[serde(default)]
    pub keyboard: KeyboardConfig,
    /// Application aliases: one name for an application across the
    /// identifiers each platform reports, so a per-app profile keyed
    /// `app:<alias>` applies on every platform the alias lists. Loading
    /// rejects an `app:` profile key that names no alias here.
    #[serde(default, skip_serializing_if = "AppAliases::is_empty")]
    pub apps: AppAliases,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            app_settings: AppSettings::default(),
            selected_device: None,
            flow: FlowConfig::default(),
            action_ring: ActionRingConfig::default(),
            smart_actions: BTreeMap::new(),
            devices: BTreeMap::new(),
            ephemeral: false,
            keyboard: KeyboardConfig::default(),
            apps: AppAliases::default(),
        }
    }
}

impl Config {
    /// A config that never touches the on-disk file: [`Self::save_atomic`] is
    /// a no-op. For tests that drive the state layer's persistence paths -
    /// with a default config those would overwrite the developer's real
    /// `config.toml` with test fixtures.
    #[must_use]
    pub fn ephemeral() -> Self {
        Self {
            ephemeral: true,
            ..Self::default()
        }
    }

    /// Records (or, with `action = None`, clears) the F-key `trigger` binding
    /// in the global `[keyboard]` map. Keyboard bindings are device-agnostic -
    /// one map applies across all keyboards - so this mirrors [`Self::set_binding`]
    /// minus the device key.
    pub fn set_keyboard_binding(&mut self, trigger: KeyTrigger, action: Option<Action>) {
        match action {
            Some(a) => {
                self.keyboard.bindings.insert(trigger, a);
            }
            None => {
                self.keyboard.bindings.remove(&trigger);
            }
        }
    }

    /// The global keyboard F-key bindings (read accessor).
    #[must_use]
    pub fn keyboard_bindings(&self) -> &BTreeMap<KeyTrigger, Action> {
        &self.keyboard.bindings
    }

    /// HID++ config key of the active device, if any.
    #[must_use]
    pub fn selected_device(&self) -> Option<&str> {
        self.selected_device.as_deref()
    }

    /// Update the active device. Pass `None` to clear the
    /// selection (e.g. when the previously-selected device disappears).
    pub fn set_selected_device(&mut self, key: Option<String>) {
        self.selected_device = key;
    }
}
