//! Smart Actions 2.0 reusable library, buttonless triggers, live input
//! sequence model, hardware/window workflow operations, built-in templates,
//! and cross-platform export/import (including `Logi Options+` macro JSON).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::binding::{
    Action, ApplicationTarget, KeyCombo, KeyboardUsage, Modifiers, MouseButton, WorkflowStep,
};
use crate::config::WheelMode;

/// Current format version for exported [`SmartActionBundle`] documents.
pub const SMART_ACTION_BUNDLE_VERSION: u32 = 1;

/// Default fixed inter-event delay (in milliseconds) for [`SequenceTiming::FixedDelay`].
pub const DEFAULT_SEQUENCE_FIXED_DELAY_MS: u32 = 20;

/// Default repeat interval (in milliseconds) for [`SmartActionRepeatMode::WhileHeld`]
/// and [`SmartActionRepeatMode::ToggleLoop`].
pub const DEFAULT_REPEAT_INTERVAL_MS: u32 = 150;

/// Minimum permitted repeat interval in milliseconds (`25 ms` = max 40 Hz).
pub const MIN_REPEAT_INTERVAL_MS: u32 = 25;

/// Maximum permitted repeat interval in milliseconds (`60 s`).
pub const MAX_REPEAT_INTERVAL_MS: u32 = 60_000;

/// Default safety cap on iterations for [`SmartActionRepeatMode::ToggleLoop`].
pub const DEFAULT_MAX_LOOP_ITERATIONS: u32 = 500;

/// Hard upper safety cap on iterations for [`SmartActionRepeatMode::ToggleLoop`].
pub const MAX_LOOP_ITERATIONS_CAP: u32 = 10_000;

const fn default_true() -> bool {
    true
}

const fn default_bundle_version() -> u32 {
    SMART_ACTION_BUNDLE_VERSION
}

const fn default_fixed_delay_ms() -> u32 {
    DEFAULT_SEQUENCE_FIXED_DELAY_MS
}

const fn default_repeat_interval_ms() -> u32 {
    DEFAULT_REPEAT_INTERVAL_MS
}

const fn default_max_loop_iterations() -> u32 {
    DEFAULT_MAX_LOOP_ITERATIONS
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires a reference predicate"
)]
const fn is_true(value: &bool) -> bool {
    *value
}

/// Organizational category shown in the Smart Actions Studio filter bar.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SmartActionCategory {
    /// General-purpose automation.
    #[default]
    General,
    /// Office, coding, and writing productivity.
    Productivity,
    /// Video calls, microphone, and conferencing workflows.
    Meetings,
    /// Design, photo, audio, and video editing setups.
    Creative,
    /// Multi-window arrangement and workspace layouts.
    WindowLayout,
    /// Hardware and operating-system control.
    System,
}

impl SmartActionCategory {
    /// All categories in Studio filter display order.
    pub const ALL: [Self; 6] = [
        Self::General,
        Self::Productivity,
        Self::Meetings,
        Self::Creative,
        Self::WindowLayout,
        Self::System,
    ];
}

/// Application lifecycle state transition that can fire a buttonless Smart Action.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppLifecycleEvent {
    /// Application process started.
    Launched,
    /// Application window gained foreground focus.
    #[default]
    Focused,
    /// Application process exited.
    Closed,
}

impl AppLifecycleEvent {
    /// All lifecycle event kinds in UI selector order.
    pub const ALL: [Self; 3] = [Self::Focused, Self::Launched, Self::Closed];
}

/// Standalone buttonless trigger attached to a [`SmartAction`].
///
/// Hardware buttons, keyboard keys, Actions Ring slots, and Crown gestures bind
/// to a Smart Action via [`Action::RunSmartAction`], which the Studio surfaces
/// as reverse-linked device triggers alongside these standalone triggers.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SmartActionTrigger {
    /// System-wide keyboard shortcut registered via kernel `RegisterHotKey`.
    GlobalHotkey {
        /// Recorded key chord.
        shortcut: KeyCombo,
    },
    /// Foreground or process lifecycle event for a target application.
    AppEvent {
        /// Application selector (`exe:Code.exe` or `app:<alias>`).
        app: String,
        /// Lifecycle transition to match.
        #[serde(default)]
        event: AppLifecycleEvent,
        /// Minimum seconds between consecutive firings (`0` = no cooldown).
        #[serde(default)]
        cooldown_seconds: u32,
        /// Fire at most once per agent run for this application.
        #[serde(default)]
        once_per_session: bool,
    },
}

/// How a [`SmartAction`] repeats when triggered.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum SmartActionRepeatMode {
    /// Run the step list once per trigger activation.
    #[default]
    Once,
    /// Repeat while the physical button or key remains held down.
    WhileHeld {
        /// Pause between iterations in milliseconds (`25..=60000`).
        #[serde(default = "default_repeat_interval_ms")]
        interval_ms: u32,
    },
    /// Toggle repeating playback until triggered again or stopped by the global
    /// panic chord (`Left Shift + Right Shift + Esc`).
    ToggleLoop {
        /// Pause between iterations in milliseconds (`25..=60000`).
        #[serde(default = "default_repeat_interval_ms")]
        interval_ms: u32,
        /// Safety upper bound on iterations (`1..=10000`).
        #[serde(default = "default_max_loop_iterations")]
        max_iterations: u32,
    },
}

impl SmartActionRepeatMode {
    /// Return a copy with timing and iteration counts clamped into safe bounds.
    #[must_use]
    pub const fn clamped(self) -> Self {
        match self {
            Self::Once => Self::Once,
            Self::WhileHeld { interval_ms } => Self::WhileHeld {
                interval_ms: clamp_u32(interval_ms, MIN_REPEAT_INTERVAL_MS, MAX_REPEAT_INTERVAL_MS),
            },
            Self::ToggleLoop {
                interval_ms,
                max_iterations,
            } => Self::ToggleLoop {
                interval_ms: clamp_u32(interval_ms, MIN_REPEAT_INTERVAL_MS, MAX_REPEAT_INTERVAL_MS),
                max_iterations: clamp_u32(max_iterations, 1, MAX_LOOP_ITERATIONS_CAP),
            },
        }
    }

    /// Whether this repeat mode equals [`Self::Once`].
    #[must_use]
    pub const fn is_once(self) -> bool {
        matches!(self, Self::Once)
    }
}

const fn clamp_u32(value: u32, min: u32, max: u32) -> u32 {
    if value < min {
        min
    } else if value > max {
        max
    } else {
        value
    }
}

/// Standard USB HID keyboard modifier key (`0xE0..=0xE7`) for recorded down/up edges.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SequenceModifier {
    /// USB HID `0xE0` (`Left Control`).
    LeftCtrl,
    /// USB HID `0xE1` (`Left Shift`).
    LeftShift,
    /// USB HID `0xE2` (`Left Alt` / `Left Option`).
    LeftAlt,
    /// USB HID `0xE3` (`Left Super` / `Left Windows` / `Left Command`).
    LeftSuper,
    /// USB HID `0xE4` (`Right Control`).
    RightCtrl,
    /// USB HID `0xE5` (`Right Shift`).
    RightShift,
    /// USB HID `0xE6` (`Right Alt` / `AltGr` / `Right Option`).
    RightAlt,
    /// USB HID `0xE7` (`Right Super` / `Right Windows` / `Right Command`).
    RightSuper,
}

impl SequenceModifier {
    /// Decode a standard USB HID modifier usage (`0xE0..=0xE7`).
    #[must_use]
    pub const fn from_hid_usage(code: u8) -> Option<Self> {
        match code {
            0xE0 => Some(Self::LeftCtrl),
            0xE1 => Some(Self::LeftShift),
            0xE2 => Some(Self::LeftAlt),
            0xE3 => Some(Self::LeftSuper),
            0xE4 => Some(Self::RightCtrl),
            0xE5 => Some(Self::RightShift),
            0xE6 => Some(Self::RightAlt),
            0xE7 => Some(Self::RightSuper),
            _ => None,
        }
    }

    /// Standard USB HID usage byte (`0xE0..=0xE7`).
    #[must_use]
    pub const fn hid_usage(self) -> u8 {
        match self {
            Self::LeftCtrl => 0xE0,
            Self::LeftShift => 0xE1,
            Self::LeftAlt => 0xE2,
            Self::LeftSuper => 0xE3,
            Self::RightCtrl => 0xE4,
            Self::RightShift => 0xE5,
            Self::RightAlt => 0xE6,
            Self::RightSuper => 0xE7,
        }
    }

    /// Human-readable display label for sequence chips.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::LeftCtrl => "Left Ctrl",
            Self::LeftShift => "Left Shift",
            Self::LeftAlt => "Left Alt",
            Self::LeftSuper => "Left Win",
            Self::RightCtrl => "Right Ctrl",
            Self::RightShift => "Right Shift",
            Self::RightAlt => "Right Alt",
            Self::RightSuper => "Right Win",
        }
    }
}

/// Atomic down/up input edge or pause recorded inside [`WorkflowStep::InputSequence`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum SequenceEvent {
    /// Press and hold an ordinary keyboard HID usage.
    KeyDown(KeyboardUsage),
    /// Release a previously pressed keyboard HID usage.
    KeyUp(KeyboardUsage),
    /// Press and hold a physical modifier key (`0xE0..=0xE7`).
    ModifierDown(SequenceModifier),
    /// Release a previously pressed physical modifier key (`0xE0..=0xE7`).
    ModifierUp(SequenceModifier),
    /// Press and hold a mouse button.
    MouseDown(MouseButton),
    /// Release a previously pressed mouse button.
    MouseUp(MouseButton),
    /// Recorded pause in milliseconds (`1..=60000`).
    WaitMs(u32),
}

/// How pauses between events in [`WorkflowStep::InputSequence`] are replayed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum SequenceTiming {
    /// Honour the recorded [`SequenceEvent::WaitMs`] intervals verbatim.
    #[default]
    Recorded,
    /// Ignore recorded pauses and insert a uniform `millis` delay between edges.
    FixedDelay {
        /// Fixed delay in milliseconds (`1..=10000`, default `20`).
        #[serde(default = "default_fixed_delay_ms")]
        millis: u32,
    },
    /// Replay all edges back-to-back with zero intermediate delay.
    Instant,
}

/// Window management action executed by [`WorkflowStep::WindowManagement`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowManagementOp {
    /// Focus the target application's main window, launching it if not running.
    BringToForegroundOrLaunch,
    /// Minimize the target (or active) window.
    Minimize,
    /// Maximize the target (or active) window.
    Maximize,
    /// Close the target (or active) window politely.
    Close,
    /// Snap the target (or active) window to the left half of its display.
    SnapLeft,
    /// Snap the target (or active) window to the right half of its display.
    SnapRight,
    /// Move the target (or active) window to the next display.
    MoveNextMonitor,
}

impl WindowManagementOp {
    /// All window-management operations in UI picker order.
    pub const ALL: [Self; 7] = [
        Self::BringToForegroundOrLaunch,
        Self::Maximize,
        Self::Minimize,
        Self::SnapLeft,
        Self::SnapRight,
        Self::MoveNextMonitor,
        Self::Close,
    ];

    /// Human-readable English summary label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::BringToForegroundOrLaunch => "Bring to foreground",
            Self::Minimize => "Minimize window",
            Self::Maximize => "Maximize window",
            Self::Close => "Close window",
            Self::SnapLeft => "Snap window left",
            Self::SnapRight => "Snap window right",
            Self::MoveNextMonitor => "Move to next monitor",
        }
    }
}

/// Keyboard `0x1982` backlight effect preset selectable from a Smart Action.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BacklightEffectPreset {
    /// Steady static illumination.
    Static,
    /// Smooth breathing pulse.
    Breathing,
    /// High-contrast zone split.
    Contrast,
    /// Per-keypress reactive illumination.
    Reaction,
    /// Random key twinkle.
    Random,
    /// Moving light wave.
    Waves,
}

impl BacklightEffectPreset {
    /// All backlight effect presets in UI order.
    pub const ALL: [Self; 6] = [
        Self::Static,
        Self::Breathing,
        Self::Contrast,
        Self::Reaction,
        Self::Random,
        Self::Waves,
    ];
}

/// Native Logitech hardware or Flow operation executed inside a Smart Action
/// ([`WorkflowStep::DeviceControl`]).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum DeviceWorkflowOp {
    /// Set mouse sensor resolution in DPI (`200..=32000`).
    SetDpi {
        /// Target DPI value.
        dpi: u16,
    },
    /// Advance through the device's configured DPI presets.
    CycleDpiPresets,
    /// Switch MagSpeed / SmartShift wheel mode between `Free` and `Ratchet`.
    SetSmartShiftMode {
        /// Desired wheel mode.
        mode: WheelMode,
    },
    /// Toggle SmartShift wheel mode.
    ToggleSmartShift,
    /// Explicitly enable or disable smooth scrolling.
    SetSmoothScrolling {
        /// `true` for selective smooth scrolling, `false` for discrete `120` notches.
        enabled: bool,
    },
    /// Toggle smooth scrolling on or off.
    ToggleSmoothScrolling,
    /// Set keyboard `0x1982` backlight brightness level (`0` = off).
    SetBacklightLevel {
        /// Brightness step index (`0..=16`).
        level: u8,
    },
    /// Set keyboard `0x1982` lighting effect preset.
    SetBacklightEffect {
        /// Desired effect preset.
        effect: BacklightEffectPreset,
    },
    /// Cycle keyboard `0x1982` lighting effect.
    CycleBacklightEffect,
    /// Trigger a `0x19b0` haptic waveform on haptic-capable mice or consoles.
    PlayHapticWaveform {
        /// Firmware waveform identifier.
        waveform: u8,
    },
    /// Move the target device to zero-based Easy-Switch channel `0..=2` (guarded
    /// against unpaired slots via `0x1815`).
    SwitchEasySwitchChannel {
        /// Zero-based Easy-Switch slot (`0`, `1`, or `2`).
        channel: u8,
    },
    /// Hand off focus and linked devices to a paired Flow computer.
    FlowSwitchPeer {
        /// Target Flow peer name.
        peer: String,
    },
}

impl DeviceWorkflowOp {
    /// Concise English description for step badges and logs.
    #[must_use]
    pub fn summary(&self) -> String {
        match self {
            Self::SetDpi { dpi } => format!("Set DPI to {dpi}"),
            Self::CycleDpiPresets => "Cycle DPI presets".to_owned(),
            Self::SetSmartShiftMode { mode } => match mode {
                WheelMode::Free => "Set wheel to Free-spin".to_owned(),
                WheelMode::Ratchet => "Set wheel to Ratchet".to_owned(),
            },
            Self::ToggleSmartShift => "Toggle SmartShift".to_owned(),
            Self::SetSmoothScrolling { enabled } => {
                if *enabled {
                    "Enable Smooth Scrolling".to_owned()
                } else {
                    "Disable Smooth Scrolling".to_owned()
                }
            }
            Self::ToggleSmoothScrolling => "Toggle Smooth Scrolling".to_owned(),
            Self::SetBacklightLevel { level } => format!("Set backlight level {level}"),
            Self::SetBacklightEffect { effect } => format!("Backlight effect: {effect:?}"),
            Self::CycleBacklightEffect => "Cycle backlight effect".to_owned(),
            Self::PlayHapticWaveform { waveform } => format!("Play haptic waveform #{waveform}"),
            Self::SwitchEasySwitchChannel { channel } => {
                format!("Easy-Switch channel {}", channel.saturating_add(1))
            }
            Self::FlowSwitchPeer { peer } => format!("Flow switch to {peer}"),
        }
    }
}

/// Named, reusable Smart Action stored in [`crate::config::Config::smart_actions`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SmartAction {
    /// Stable identifier referenced by [`Action::RunSmartAction`].
    pub id: String,
    /// User-facing display title.
    pub name: String,
    /// Optional subtitle explaining what the workflow automates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Optional custom or built-in icon identifier (`data/custom_icons/<file>` or preset key).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// Whether standalone and device triggers are allowed to run this Smart Action.
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub enabled: bool,
    /// Studio filter category.
    #[serde(default)]
    pub category: SmartActionCategory,
    /// Standalone non-button triggers (global hotkeys and application events).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub triggers: Vec<SmartActionTrigger>,
    /// Repeat / loop behavior when activated.
    #[serde(default, skip_serializing_if = "is_once_repeat")]
    pub repeat_mode: SmartActionRepeatMode,
    /// Ordered workflow steps executed when triggered.
    #[serde(default)]
    pub steps: Vec<WorkflowStep>,
}

const fn is_once_repeat(mode: &SmartActionRepeatMode) -> bool {
    mode.is_once()
}

/// Errors returned when serializing, parsing, or importing Smart Action bundles.
#[derive(Debug, Error)]
pub enum SmartActionBundleError {
    /// Failed to serialize bundle as TOML.
    #[error("could not serialize Smart Actions to TOML: {0}")]
    TomlSerialize(#[from] toml::ser::Error),
    /// Failed to parse bundle from TOML.
    #[error("could not parse Smart Actions TOML: {0}")]
    TomlDeserialize(#[from] toml::de::Error),
    /// Failed to serialize bundle as JSON.
    #[error("could not serialize Smart Actions to JSON: {0}")]
    JsonSerialize(#[source] serde_json::Error),
    /// Failed to parse bundle or Logi Options+ JSON.
    #[error("could not parse Smart Actions JSON: {0}")]
    JsonDeserialize(#[source] serde_json::Error),
    /// Bundle format version is newer than supported.
    #[error("unsupported Smart Actions bundle version {0}")]
    UnsupportedVersion(u32),
    /// No valid Smart Actions were found in the imported file.
    #[error("no Smart Actions found in document")]
    EmptyBundle,
}

/// Portable export/import container for one or more [`SmartAction`] definitions.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SmartActionBundle {
    /// Bundle format version (`1`).
    #[serde(default = "default_bundle_version")]
    pub bundle_version: u32,
    /// Exported Smart Actions keyed by `id`.
    #[serde(default)]
    pub smart_actions: BTreeMap<String, SmartAction>,
}

impl Default for SmartActionBundle {
    fn default() -> Self {
        Self {
            bundle_version: SMART_ACTION_BUNDLE_VERSION,
            smart_actions: BTreeMap::new(),
        }
    }
}

impl SmartActionBundle {
    /// Serialize this bundle to pretty-printed TOML.
    pub fn to_toml(&self) -> Result<String, SmartActionBundleError> {
        let value = toml::Value::try_from(self)?;
        Ok(toml::to_string_pretty(&value)?)
    }

    /// Parse a native FluentLogi Smart Actions bundle from TOML.
    pub fn from_toml(text: &str) -> Result<Self, SmartActionBundleError> {
        let bundle: Self = toml::from_str(text)?;
        bundle.validate_version()?;
        Ok(bundle)
    }

    /// Serialize this bundle to pretty-printed JSON.
    pub fn to_json(&self) -> Result<String, SmartActionBundleError> {
        serde_json::to_string_pretty(self).map_err(SmartActionBundleError::JsonSerialize)
    }

    /// Parse either a native FluentLogi JSON/TOML bundle OR an exported
    /// `Logi Options+` Smart Action `.json` file (`macro_infos` / single `MacroInfo`),
    /// optionally translating macOS `Cmd` (`227`/`231`) modifiers to `Ctrl` on
    /// non-macOS hosts so cross-OS shared macros work out of the box.
    pub fn parse_auto(
        text: &str,
        translate_foreign_cmd_to_ctrl: bool,
    ) -> Result<Self, SmartActionBundleError> {
        let trimmed = text.trim_start();
        if trimmed.starts_with('{') {
            if let Ok(native) = serde_json::from_str::<Self>(trimmed) {
                native.validate_version()?;
                if !native.smart_actions.is_empty() {
                    return Ok(native);
                }
            }
            Self::from_options_plus_json(trimmed, translate_foreign_cmd_to_ctrl)
        } else {
            Self::from_toml(text)
        }
    }

    /// Parse a `Logi Options+` Smart Action JSON payload (`{"macro_infos": [...]}`
    /// or a single `MacroInfo` object exported via `on_macros_export`).
    pub fn from_options_plus_json(
        json_text: &str,
        translate_foreign_cmd_to_ctrl: bool,
    ) -> Result<Self, SmartActionBundleError> {
        let value: serde_json::Value =
            serde_json::from_str(json_text).map_err(SmartActionBundleError::JsonDeserialize)?;
        let entries: Vec<&serde_json::Value> = if let Some(arr) = value
            .get("macro_infos")
            .and_then(serde_json::Value::as_array)
        {
            arr.iter().collect()
        } else if let Some(inner) = value.get("macro_info") {
            vec![inner]
        } else if value.get("cards").is_some() {
            vec![&value]
        } else {
            return Err(SmartActionBundleError::EmptyBundle);
        };

        let mut smart_actions = BTreeMap::new();
        for (idx, item) in entries.into_iter().enumerate() {
            if let Some(parsed) =
                parse_options_plus_macro_info(item, idx, translate_foreign_cmd_to_ctrl)
            {
                smart_actions.insert(parsed.id.clone(), parsed);
            }
        }
        if smart_actions.is_empty() {
            return Err(SmartActionBundleError::EmptyBundle);
        }
        Ok(Self {
            bundle_version: SMART_ACTION_BUNDLE_VERSION,
            smart_actions,
        })
    }

    fn validate_version(&self) -> Result<(), SmartActionBundleError> {
        if self.bundle_version == 0 || self.bundle_version > SMART_ACTION_BUNDLE_VERSION {
            return Err(SmartActionBundleError::UnsupportedVersion(
                self.bundle_version,
            ));
        }
        Ok(())
    }
}

/// Convert one `Logi Options+` `MacroInfo` JSON object into a [`SmartAction`].
pub(crate) fn parse_options_plus_macro_info(
    item: &serde_json::Value,
    fallback_idx: usize,
    translate_foreign_cmd_to_ctrl: bool,
) -> Option<SmartAction> {
    let raw_id = item
        .get("id")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    let fallback_id;
    let id_source = if raw_id.is_empty() {
        fallback_id = format!("imported-macro-{}", fallback_idx + 1);
        fallback_id.as_str()
    } else {
        raw_id
    };
    let id = sanitize_smart_action_id(id_source);
    let raw_name = item
        .get("name")
        .and_then(serde_json::Value::as_str)
        .unwrap_or(&id);
    let name = humanize_options_plus_macro_title(raw_name);
    let description = item
        .get("description")
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.trim().is_empty() && !s.starts_with("MACRO_DESCRIPTION_"))
        .map(str::to_owned);
    let enabled = item
        .get("state")
        .and_then(serde_json::Value::as_str)
        .is_none_or(|state| !state.eq_ignore_ascii_case("INACTIVE"));

    let mut triggers = Vec::new();
    if let Some(trig_arr) = item.get("triggers").and_then(serde_json::Value::as_array) {
        for trig in trig_arr {
            if let Some(parsed_trig) =
                parse_options_plus_trigger(trig, translate_foreign_cmd_to_ctrl)
            {
                triggers.push(parsed_trig);
            }
        }
    }

    let mut steps = Vec::new();
    if let Some(cards) = item.get("cards").and_then(serde_json::Value::as_array) {
        for card in cards {
            steps.extend(parse_options_plus_card_steps(
                card,
                translate_foreign_cmd_to_ctrl,
            ));
        }
    }
    if steps.is_empty() {
        return None;
    }

    Some(SmartAction {
        id,
        name,
        description,
        icon: None,
        enabled,
        category: SmartActionCategory::General,
        triggers,
        repeat_mode: SmartActionRepeatMode::Once,
        steps,
    })
}

fn parse_options_plus_trigger(
    trig: &serde_json::Value,
    translate_foreign_cmd_to_ctrl: bool,
) -> Option<SmartActionTrigger> {
    if let Some(hk) = trig.get("hotkey").or_else(|| trig.get("keystroke")) {
        let combo = parse_options_plus_keystroke(hk, translate_foreign_cmd_to_ctrl)?;
        return Some(SmartActionTrigger::GlobalHotkey { shortcut: combo });
    }
    if let Some(app_ev) = trig
        .get("appEvent")
        .or_else(|| trig.get("applicationEvent"))
    {
        let app_raw = app_ev
            .get("applicationPath")
            .or_else(|| app_ev.get("appName"))
            .or_else(|| app_ev.get("applicationId"))
            .and_then(serde_json::Value::as_str)?
            .trim();
        if app_raw.is_empty() {
            return None;
        }
        let app = normalize_imported_app_selector(app_raw);
        let event = match app_ev
            .get("eventType")
            .or_else(|| app_ev.get("action"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or("FOCUSED")
        {
            s if s.contains("LAUNCH") || s.contains("OPEN") => AppLifecycleEvent::Launched,
            s if s.contains("CLOSE") || s.contains("EXIT") => AppLifecycleEvent::Closed,
            _ => AppLifecycleEvent::Focused,
        };
        return Some(SmartActionTrigger::AppEvent {
            app,
            event,
            cooldown_seconds: 5,
            once_per_session: false,
        });
    }
    None
}

/// Translate one `Logi Options+` card object (`card.macro`) into zero or more
/// FluentLogi [`WorkflowStep`]s. Shared by both the Smart Action JSON importer
/// and the `settings.db` / `macros.db` profile importer.
#[expect(
    clippy::too_many_lines,
    reason = "translates all Logi Options+ macro step variants (delay, text, keystroke, URL, app, window management, audio/media, input sequence) in one dispatch table"
)]
pub(crate) fn parse_options_plus_card_steps(
    card: &serde_json::Value,
    translate_foreign_cmd_to_ctrl: bool,
) -> Vec<WorkflowStep> {
    let macro_obj = card.get("macro").unwrap_or(card);
    let kind = macro_obj
        .get("type")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");

    match kind {
        "DELAY" => {
            let ms = macro_obj
                .get("delay")
                .and_then(|d| d.get("durationMs"))
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(250);
            vec![WorkflowStep::Delay {
                millis: ms.clamp(1, 300_000),
            }]
        }
        "TEXT_BLOCK" => {
            let text = macro_obj
                .get("textBlock")
                .and_then(|t| t.get("text"))
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            if text.is_empty() {
                Vec::new()
            } else {
                vec![WorkflowStep::TypeText(text.to_owned())]
            }
        }
        "KEYSTROKE" => macro_obj
            .get("keystroke")
            .and_then(|ks| parse_options_plus_keystroke(ks, translate_foreign_cmd_to_ctrl))
            .map(|combo| vec![WorkflowStep::PressKey(combo)])
            .unwrap_or_default(),
        "OPEN_WEB_PAGE" => {
            let url = macro_obj
                .get("open_web_page")
                .or_else(|| macro_obj.get("openWebPage"))
                .and_then(|o| o.get("url"))
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
                .trim();
            if url.starts_with("https://") || url.starts_with("http://") {
                vec![WorkflowStep::OpenUrl(url.to_owned())]
            } else {
                Vec::new()
            }
        }
        "OPEN_FILE_FOLDER" => {
            let folder = macro_obj
                .get("open_file_folder")
                .or_else(|| macro_obj.get("openFileFolder"));
            let path = folder
                .and_then(|f| f.get("path"))
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
                .trim();
            let app_name = folder
                .and_then(|f| f.get("appName"))
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
                .trim();
            let target_str = if path.is_empty() { app_name } else { path };
            ApplicationTarget::new(target_str, app_name)
                .ok()
                .map(|t| vec![WorkflowStep::OpenApplication(t)])
                .unwrap_or_default()
        }
        "APP_WINDOWS_MANAGEMENT" => {
            let wm = macro_obj
                .get("appWindowsManagement")
                .or_else(|| macro_obj.get("app_windows_management"));
            let op = match wm
                .and_then(|w| w.get("action"))
                .and_then(serde_json::Value::as_str)
                .unwrap_or("BRING_TO_FOREGROUND")
            {
                "CLOSE" => WindowManagementOp::Close,
                "MINIMIZE" => WindowManagementOp::Minimize,
                "MAXIMIZE" => WindowManagementOp::Maximize,
                "SNAP_LEFT" => WindowManagementOp::SnapLeft,
                "SNAP_RIGHT" => WindowManagementOp::SnapRight,
                _ => WindowManagementOp::BringToForegroundOrLaunch,
            };
            let raw_target = wm
                .and_then(|w| {
                    w.get("path")
                        .and_then(serde_json::Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                        .or_else(|| {
                            w.get("appName")
                                .and_then(serde_json::Value::as_str)
                                .filter(|s| !s.trim().is_empty())
                        })
                })
                .or_else(|| {
                    card.get("applicationId")
                        .and_then(serde_json::Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                });
            let target_app = raw_target.map(normalize_imported_app_selector);
            vec![WorkflowStep::WindowManagement {
                target_app,
                operation: op,
            }]
        }
        "INPUT_SEQUENCE" => {
            parse_options_plus_input_sequence(macro_obj, translate_foreign_cmd_to_ctrl)
        }
        "AUDIO" => {
            let act = macro_obj
                .get("audio")
                .and_then(|a| a.get("action"))
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            if act.contains("MUTE") {
                vec![WorkflowStep::SystemAction(Box::new(Action::ToggleMicMute))]
            } else {
                Vec::new()
            }
        }
        "MEDIA" => {
            let usage = macro_obj
                .get("media")
                .and_then(|m| m.get("usage"))
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            let mapped = match usage {
                "PLAY_PAUSE" => Some(Action::PlayPause),
                "NEXT_TRACK" => Some(Action::NextTrack),
                "PREVIOUS_TRACK" | "PREV_TRACK" => Some(Action::PrevTrack),
                "VOLUME_UP" => Some(Action::VolumeUp),
                "VOLUME_DOWN" => Some(Action::VolumeDown),
                "MUTE" => Some(Action::MuteVolume),
                _ => None,
            };
            mapped
                .map(|a| vec![WorkflowStep::SystemAction(Box::new(a))])
                .unwrap_or_default()
        }
        "MOUSE" => {
            let m_act = macro_obj
                .get("mouse")
                .and_then(|m| m.get("action"))
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            let hid_usage = macro_obj
                .get("mouse")
                .and_then(|m| m.get("hidUsage"))
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(1);
            let btn = match (m_act, hid_usage) {
                ("WIN_BACK" | "OSX_BACK", _) | (_, 4) => MouseButton::Back,
                ("WIN_FORWARD" | "OSX_FORWARD", _) | (_, 5) => MouseButton::Forward,
                (_, 2) => MouseButton::Right,
                (_, 3) => MouseButton::Middle,
                _ => MouseButton::Left,
            };
            vec![WorkflowStep::ClickMouse(btn)]
        }
        _ => Vec::new(),
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "parses Logi Options+ inputSequence component lists with modifier, HID key, mouse button, and recorded/fixed timing modes"
)]
fn parse_options_plus_input_sequence(
    macro_obj: &serde_json::Value,
    translate_foreign_cmd_to_ctrl: bool,
) -> Vec<WorkflowStep> {
    let Some(seq) = macro_obj.get("inputSequence") else {
        return Vec::new();
    };
    let use_default_delay = seq
        .get("useDefaultDelay")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let default_delay = u32::try_from(
        seq.get("defaultDelay")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or_else(|| u64::from(DEFAULT_SEQUENCE_FIXED_DELAY_MS)),
    )
    .unwrap_or(DEFAULT_SEQUENCE_FIXED_DELAY_MS)
    .clamp(1, 10_000);

    let timing = if use_default_delay {
        SequenceTiming::FixedDelay {
            millis: default_delay,
        }
    } else {
        SequenceTiming::Recorded
    };

    let mut events = Vec::new();
    if let Some(lists) = seq
        .get("componentLists")
        .and_then(serde_json::Value::as_array)
    {
        for list in lists {
            let Some(components) = list.get("components").and_then(serde_json::Value::as_array)
            else {
                continue;
            };
            for comp in components {
                if let Some(ms) = comp
                    .get("delay")
                    .and_then(|d| d.get("durationMs"))
                    .and_then(serde_json::Value::as_u64)
                {
                    let clamped = u32::try_from(ms.clamp(1, 60_000)).unwrap_or(20);
                    events.push(SequenceEvent::WaitMs(clamped));
                } else if let Some(kb) = comp.get("keyboard") {
                    let hid = kb
                        .get("hidUsage")
                        .or_else(|| kb.get("code"))
                        .and_then(serde_json::Value::as_u64)
                        .and_then(|v| u8::try_from(v).ok());
                    let is_down = kb
                        .get("isDown")
                        .and_then(serde_json::Value::as_bool)
                        .unwrap_or(false);
                    if let Some(code) = hid {
                        if let Some(mut modifier) = SequenceModifier::from_hid_usage(code) {
                            if translate_foreign_cmd_to_ctrl && cfg!(not(target_os = "macos")) {
                                modifier = match modifier {
                                    SequenceModifier::LeftSuper => SequenceModifier::LeftCtrl,
                                    SequenceModifier::RightSuper => SequenceModifier::RightCtrl,
                                    other => other,
                                };
                            }
                            events.push(if is_down {
                                SequenceEvent::ModifierDown(modifier)
                            } else {
                                SequenceEvent::ModifierUp(modifier)
                            });
                        } else if let Ok(usage) = KeyboardUsage::try_new(code) {
                            events.push(if is_down {
                                SequenceEvent::KeyDown(usage)
                            } else {
                                SequenceEvent::KeyUp(usage)
                            });
                        }
                    }
                } else if let Some(ms_ev) = comp.get("mouse") {
                    let button_num = ms_ev
                        .get("button")
                        .or_else(|| ms_ev.get("hidUsage"))
                        .and_then(serde_json::Value::as_u64)
                        .unwrap_or(1);
                    let btn = match button_num {
                        2 => MouseButton::Right,
                        3 => MouseButton::Middle,
                        4 => MouseButton::Back,
                        5 => MouseButton::Forward,
                        _ => MouseButton::Left,
                    };
                    let is_down = ms_ev
                        .get("isDown")
                        .and_then(serde_json::Value::as_bool)
                        .unwrap_or(false);
                    events.push(if is_down {
                        SequenceEvent::MouseDown(btn)
                    } else {
                        SequenceEvent::MouseUp(btn)
                    });
                }
            }
        }
    }

    if events.is_empty() {
        Vec::new()
    } else {
        vec![WorkflowStep::InputSequence { events, timing }]
    }
}

/// Parse a `Logi Options+` `keystroke` JSON object (`{"code": 23, "modifiers": [224]}`).
///
/// HID modifier usages in Logi Options+:
/// - `224` (`0xE0`) / `228` (`0xE4`): Left/Right Control
/// - `225` (`0xE1`) / `229` (`0xE5`): Left/Right Shift
/// - `226` (`0xE2`) / `230` (`0xE6`): Left/Right Alt / Option
/// - `227` (`0xE3`) / `231` (`0xE7`): Left/Right GUI (`Win` on Windows, `Cmd` on macOS)
pub(crate) fn parse_options_plus_keystroke(
    ks: &serde_json::Value,
    translate_foreign_cmd_to_ctrl: bool,
) -> Option<KeyCombo> {
    let raw_code = ks
        .get("code")
        .or_else(|| ks.get("hidUsage"))
        .and_then(serde_json::Value::as_u64)?;
    let code = u8::try_from(raw_code).ok()?;
    let usage = KeyboardUsage::try_new(code).ok()?;

    let mut mods = Modifiers::empty();
    if let Some(arr) = ks.get("modifiers").and_then(serde_json::Value::as_array) {
        for item in arr {
            let Some(m) = item.as_u64() else {
                continue;
            };
            match m {
                224 | 228 => mods |= Modifiers::CONTROL,
                225 | 229 => mods |= Modifiers::SHIFT,
                226 | 230 => mods |= Modifiers::OPTION,
                227 | 231 => {
                    if translate_foreign_cmd_to_ctrl && !cfg!(target_os = "macos") {
                        mods |= Modifiers::CONTROL;
                    } else if cfg!(target_os = "macos") {
                        mods |= Modifiers::COMMAND;
                    } else {
                        mods |= Modifiers::SUPER;
                    }
                }
                _ => {}
            }
        }
    }
    Some(KeyCombo::new(mods, usage))
}

/// Normalize a `Logi Options+` application path or `application_id_*` token into
/// a FluentLogi `exe:<filename>` selector.
pub(crate) fn normalize_imported_app_selector(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.starts_with("exe:") || trimmed.starts_with("app:") {
        return trimmed.to_owned();
    }
    if let Some(known) = map_known_options_plus_app_id(trimmed) {
        return format!("exe:{known}");
    }
    let basename = trimmed
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(trimmed)
        .trim_matches('"');
    if basename
        .rsplit_once('.')
        .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("exe"))
    {
        format!("exe:{basename}")
    } else {
        format!("exe:{basename}.exe")
    }
}

pub(crate) fn map_known_options_plus_app_id(app_id: &str) -> Option<&'static str> {
    match app_id {
        "application_id_google_chrome" => Some("chrome.exe"),
        "application_id_microsoft_edge_chromium" => Some("msedge.exe"),
        "application_id_mozilla_firefox" => Some("firefox.exe"),
        "application_id_zoom" => Some("Zoom.exe"),
        "application_id_microsoft_teams" => Some("ms-teams.exe"),
        "application_id_microsoft_excel" => Some("EXCEL.EXE"),
        "application_id_microsoft_word" => Some("WINWORD.EXE"),
        "application_id_microsoft_powerpoint" => Some("POWERPNT.EXE"),
        "application_id_adobe_photoshop" => Some("Photoshop.exe"),
        "application_id_adobe_premierepro" => Some("Adobe Premiere Pro.exe"),
        "application_id_adobe_illustrator" => Some("Illustrator.exe"),
        "application_id_visual_studio_code" => Some("Code.exe"),
        "application_id_spotify" => Some("Spotify.exe"),
        _ => None,
    }
}

/// Sanitize a raw macro identifier into a clean lowercase ASCII slug.
#[must_use]
pub fn sanitize_smart_action_id(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_dash = false;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() {
        "smart-action".to_owned()
    } else {
        out
    }
}

fn humanize_options_plus_macro_title(raw: &str) -> String {
    if let Some(stripped) = raw.strip_prefix("MACRO_NAME_") {
        let words: Vec<String> = stripped
            .split('_')
            .filter(|w| !w.is_empty())
            .map(|w| {
                let lower = w.to_ascii_lowercase();
                let mut chars = lower.chars();
                match chars.next() {
                    Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
                    None => String::new(),
                }
            })
            .collect();
        if !words.is_empty() {
            return words.join(" ");
        }
    }
    raw.to_owned()
}

/// Six curated local Smart Actions 2.0 starter templates available out of the box.
#[must_use]
#[expect(
    clippy::too_many_lines,
    reason = "defines all six built-in Smart Actions 2.0 starter templates as one self-contained catalog"
)]
pub fn builtin_smart_action_templates() -> Vec<SmartAction> {
    vec![
        SmartAction {
            id: "template-meeting-ready".to_owned(),
            name: "Meeting ready".to_owned(),
            description: Some(
                "Mute the microphone, pause media playback, and steady keyboard illumination."
                    .to_owned(),
            ),
            icon: None,
            enabled: true,
            category: SmartActionCategory::Meetings,
            triggers: Vec::new(),
            repeat_mode: SmartActionRepeatMode::Once,
            steps: vec![
                WorkflowStep::SystemAction(Box::new(Action::MuteMic)),
                WorkflowStep::SystemAction(Box::new(Action::MuteVolume)),
                WorkflowStep::DeviceControl {
                    device_key: None,
                    operation: DeviceWorkflowOp::SetBacklightEffect {
                        effect: BacklightEffectPreset::Static,
                    },
                },
            ],
        },
        SmartAction {
            id: "template-deep-work-focus".to_owned(),
            name: "Deep work focus".to_owned(),
            description: Some(
                "Enable Smooth Scrolling, switch wheel to Free-spin, and snap the active editor."
                    .to_owned(),
            ),
            icon: None,
            enabled: true,
            category: SmartActionCategory::Productivity,
            triggers: Vec::new(),
            repeat_mode: SmartActionRepeatMode::Once,
            steps: vec![
                WorkflowStep::DeviceControl {
                    device_key: None,
                    operation: DeviceWorkflowOp::SetSmoothScrolling { enabled: true },
                },
                WorkflowStep::DeviceControl {
                    device_key: None,
                    operation: DeviceWorkflowOp::SetSmartShiftMode {
                        mode: WheelMode::Free,
                    },
                },
                WorkflowStep::WindowManagement {
                    target_app: None,
                    operation: WindowManagementOp::Maximize,
                },
            ],
        },
        SmartAction {
            id: "template-creator-canvas".to_owned(),
            name: "Creator precision canvas".to_owned(),
            description: Some(
                "Switch wheel to tactile Ratchet mode, lower sensor to 800 DPI, and reset zoom."
                    .to_owned(),
            ),
            icon: None,
            enabled: true,
            category: SmartActionCategory::Creative,
            triggers: Vec::new(),
            repeat_mode: SmartActionRepeatMode::Once,
            steps: vec![
                WorkflowStep::DeviceControl {
                    device_key: None,
                    operation: DeviceWorkflowOp::SetSmartShiftMode {
                        mode: WheelMode::Ratchet,
                    },
                },
                WorkflowStep::DeviceControl {
                    device_key: None,
                    operation: DeviceWorkflowOp::SetDpi { dpi: 800 },
                },
                WorkflowStep::SystemAction(Box::new(Action::ZoomReset)),
            ],
        },
        SmartAction {
            id: "template-split-workspace".to_owned(),
            name: "Split window workspace".to_owned(),
            description: Some(
                "Snap the active window to the left half of the display and open File Explorer."
                    .to_owned(),
            ),
            icon: None,
            enabled: true,
            category: SmartActionCategory::WindowLayout,
            triggers: Vec::new(),
            repeat_mode: SmartActionRepeatMode::Once,
            steps: vec![
                WorkflowStep::WindowManagement {
                    target_app: None,
                    operation: WindowManagementOp::SnapLeft,
                },
                WorkflowStep::Delay { millis: 150 },
                WorkflowStep::SystemAction(Box::new(Action::OpenFileExplorer)),
            ],
        },
        SmartAction {
            id: "template-quick-signature".to_owned(),
            name: "Quick reply boilerplate".to_owned(),
            description: Some(
                "Type a customizable greeting block followed by a clean newline.".to_owned(),
            ),
            icon: None,
            enabled: true,
            category: SmartActionCategory::Productivity,
            triggers: Vec::new(),
            repeat_mode: SmartActionRepeatMode::Once,
            steps: vec![WorkflowStep::TypeText(
                "Thank you for the update. Best regards,\n".to_owned(),
            )],
        },
        SmartAction {
            id: "template-presentation-mode".to_owned(),
            name: "Presentation mode".to_owned(),
            description: Some(
                "Maximize the active slide deck, unmute audio, and set responsive 1600 DPI."
                    .to_owned(),
            ),
            icon: None,
            enabled: true,
            category: SmartActionCategory::System,
            triggers: Vec::new(),
            repeat_mode: SmartActionRepeatMode::Once,
            steps: vec![
                WorkflowStep::WindowManagement {
                    target_app: None,
                    operation: WindowManagementOp::Maximize,
                },
                WorkflowStep::DeviceControl {
                    device_key: None,
                    operation: DeviceWorkflowOp::SetDpi { dpi: 1600 },
                },
            ],
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imports_logi_options_plus_predefined_macro_json_and_maps_steps() {
        let sample = r#"{
          "macro_infos": [
            {
              "id": "macros_preset_work_mode",
              "name": "MACRO_NAME_WORK_MODE",
              "state": "ACTIVE",
              "cards": [
                {
                  "applicationId": "application_id_google_chrome",
                  "macro": {
                    "type": "APP_WINDOWS_MANAGEMENT",
                    "appWindowsManagement": { "action": "BRING_TO_FOREGROUND" }
                  }
                },
                {
                  "macro": {
                    "type": "DELAY",
                    "delay": { "durationMs": 500 }
                  }
                },
                {
                  "macro": {
                    "type": "KEYSTROKE",
                    "keystroke": { "code": 23, "modifiers": [227] }
                  }
                },
                {
                  "macro": {
                    "type": "INPUT_SEQUENCE",
                    "inputSequence": {
                      "useDefaultDelay": true,
                      "defaultDelay": 21,
                      "componentLists": [
                        {
                          "components": [
                            { "keyboard": { "hidUsage": 40, "isDown": true } },
                            { "keyboard": { "hidUsage": 40, "isDown": false } }
                          ]
                        }
                      ]
                    }
                  }
                }
              ]
            }
          ]
        }"#;

        let bundle =
            SmartActionBundle::parse_auto(sample, true).expect("parse Logi Options+ macro JSON");
        let action = bundle
            .smart_actions
            .get("macros-preset-work-mode")
            .expect("macro slug present");
        assert_eq!(action.name, "Work Mode");
        assert_eq!(action.steps.len(), 4);
        assert!(matches!(
            &action.steps[0],
            WorkflowStep::WindowManagement {
                target_app: Some(app),
                operation: WindowManagementOp::BringToForegroundOrLaunch,
            } if app == "exe:chrome.exe"
        ));
        assert_eq!(action.steps[1], WorkflowStep::Delay { millis: 500 });
        assert!(matches!(&action.steps[2], WorkflowStep::PressKey(_)));
        assert!(matches!(
            &action.steps[3],
            WorkflowStep::InputSequence {
                events,
                timing: SequenceTiming::FixedDelay { millis: 21 }
            } if events.len() == 2
        ));

        let toml_text = bundle.to_toml().expect("serialize TOML");
        let roundtrip = SmartActionBundle::parse_auto(&toml_text, false).expect("parse TOML");
        assert_eq!(roundtrip, bundle);
    }
}
