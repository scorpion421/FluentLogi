//! Built-in popup event switches and Advanced Mode custom status popup rules.

use serde::{Deserialize, Serialize};

use super::HudOverlaySettings;

const fn default_true() -> bool {
    true
}

/// Built-in transient status popup switches complementing
/// [`super::AppSettings::lock_key_notifications`] and
/// [`super::AppSettings::low_battery_notifications`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent user-facing status popup switches serialized directly to TOML"
)]
pub struct PopupEventSettings {
    /// Show a floating popup when smooth scrolling is toggled On or Off.
    #[serde(default = "default_true")]
    pub smooth_scroll: bool,
    /// Show a floating popup when keyboard backlight brightness changes.
    #[serde(default = "default_true")]
    pub backlight: bool,
    /// Show a floating popup when mouse DPI preset or precision mode changes.
    #[serde(default = "default_true")]
    pub dpi: bool,
    /// Show a floating popup when SmartShift wheel mode switches (Ratchet / Free spin).
    #[serde(default = "default_true")]
    pub smartshift: bool,
    /// Show a floating popup when a paired device connects or disconnects.
    #[serde(default)]
    pub device_connection: bool,
    /// Show a floating popup when an application activates a custom per-app profile.
    #[serde(default)]
    pub profile_switch: bool,
    /// Show a floating popup when Easy-Switch or Flow switches active hosts.
    #[serde(default)]
    pub host_switch: bool,
    /// Show a floating popup when system microphone mute state changes.
    #[serde(default = "default_true")]
    pub mic_mute: bool,
    /// Show a floating popup when keyboard Fn-lock state changes.
    #[serde(default = "default_true")]
    pub fn_lock: bool,
}

impl Default for PopupEventSettings {
    fn default() -> Self {
        Self {
            smooth_scroll: true,
            backlight: true,
            dpi: true,
            smartshift: true,
            device_connection: false,
            profile_switch: false,
            host_switch: false,
            mic_mute: true,
            fn_lock: true,
        }
    }
}

impl PopupEventSettings {
    /// Whether every switch matches [`Self::default`].
    #[must_use]
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// Which runtime state change or event fires an Advanced Mode custom popup rule.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PopupTriggerKind {
    /// Smooth scrolling switched between Selective (On) and Off.
    #[default]
    SmoothScrollChanged,
    /// Caps Lock, Num Lock, or Scroll Lock toggled.
    LockKeyChanged,
    /// Keyboard backlight level changed.
    BacklightChanged,
    /// Mouse DPI preset or Precision mode changed.
    DpiChanged,
    /// SmartShift wheel mode switched between Ratchet and Free spin.
    WheelModeChanged,
    /// Device battery crossed Low, Critical, Charging, or Full.
    BatteryStateChanged,
    /// Paired device connected or disconnected.
    DeviceConnectionChanged,
    /// Foreground or pointer application changed.
    ActiveAppChanged,
    /// Easy-Switch channel or Flow host link changed.
    HostOrFlowChanged,
    /// Keypad binding page turned.
    KeypadPageChanged,
    /// System microphone mute toggled.
    MicMuteChanged,
    /// Keyboard Fn-lock toggled.
    FnLockChanged,
}

impl PopupTriggerKind {
    /// All supported trigger kinds in Settings display order.
    pub const ALL: [Self; 12] = [
        Self::SmoothScrollChanged,
        Self::LockKeyChanged,
        Self::BacklightChanged,
        Self::DpiChanged,
        Self::WheelModeChanged,
        Self::BatteryStateChanged,
        Self::DeviceConnectionChanged,
        Self::ActiveAppChanged,
        Self::HostOrFlowChanged,
        Self::KeypadPageChanged,
        Self::MicMuteChanged,
        Self::FnLockChanged,
    ];
}

/// Optional boolean state filter for triggers that have an On/Off direction.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PopupStateFilter {
    /// Trigger on every transition regardless of state.
    #[default]
    Any,
    /// Trigger only when entering the active / enabled / connected state.
    Enabled,
    /// Trigger only when entering the inactive / disabled / disconnected state.
    Disabled,
}

impl PopupStateFilter {
    /// Every supported state filter in segmented-control order.
    pub const ALL: [Self; 3] = [Self::Any, Self::Enabled, Self::Disabled];

    /// Whether a transition with `active` passes this filter.
    #[must_use]
    pub const fn matches(self, active: Option<bool>) -> bool {
        match (self, active) {
            (Self::Any, _) | (_, None) => true,
            (Self::Enabled, Some(v)) => v,
            (Self::Disabled, Some(v)) => !v,
        }
    }
}

/// Semantic accent tone applied to a floating status popup's icon and highlight.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PopupAccent {
    /// Standard neutral Fluent surface styling.
    #[default]
    Neutral,
    /// Windows system accent tint.
    Accent,
    /// Positive / enabled state tint.
    Success,
    /// Attention / caution state tint.
    Caution,
    /// Critical / warning state tint.
    Critical,
}

impl PopupAccent {
    /// All semantic accents in Settings selection order.
    pub const ALL: [Self; 5] = [
        Self::Neutral,
        Self::Accent,
        Self::Success,
        Self::Caution,
        Self::Critical,
    ];
}

/// One user-authored Advanced Mode status popup rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CustomPopupRule {
    /// Stable rule identifier (unique within [`super::AppSettings::hud_custom_rules`]).
    pub id: String,
    /// Whether this rule actively triggers popups.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Event or state transition that activates this rule.
    pub trigger: PopupTriggerKind,
    /// Optional state direction filter (`Any`, `Enabled`, `Disabled`).
    pub state_filter: PopupStateFilter,
    /// Optional case-insensitive substring filter matched against device name or app executable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_filter: Option<String>,
    /// Custom title template supporting `{state}`, `{device}`, `{value}`, and `{app}`.
    pub message_template: String,
    /// Visual accent tone for the popup icon.
    pub accent: PopupAccent,
    /// Optional per-rule display lifetime in milliseconds (`800..=5000`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u16>,
}

impl Default for CustomPopupRule {
    fn default() -> Self {
        Self {
            id: String::new(),
            enabled: true,
            trigger: PopupTriggerKind::SmoothScrollChanged,
            state_filter: PopupStateFilter::Any,
            target_filter: None,
            message_template: String::new(),
            accent: PopupAccent::Accent,
            duration_ms: None,
        }
    }
}

/// Runtime event context evaluated against [`CustomPopupRule`] entries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PopupSignalContext {
    /// Trigger kind that fired.
    pub trigger: PopupTriggerKind,
    /// Active/enabled state of the transition when applicable.
    pub active: Option<bool>,
    /// Human-readable state word (`"On"`, `"Off"`, `"Connected"`, `"Ratchet"`, ...).
    pub state_label: String,
    /// Device name when device-scoped.
    pub device: Option<String>,
    /// Application label or executable when app-scoped.
    pub app: Option<String>,
    /// Primary numeric or mode value (`"1600 DPI"`, `"Page 2/3"`, ...).
    pub value: Option<String>,
    /// Fallback title used when `message_template` is blank.
    pub default_title: String,
    /// Optional subtitle shown below the title.
    pub subtitle: Option<String>,
}

/// Resolved custom popup text and display overrides produced by a matching rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormattedCustomPopup {
    /// Rendered title line.
    pub title: String,
    /// Optional secondary line.
    pub subtitle: Option<String>,
    /// Semantic accent tone.
    pub accent: PopupAccent,
    /// Resolved display duration in milliseconds.
    pub duration_ms: u16,
    /// Whether the signal represents an active/on state.
    pub active: bool,
}

impl CustomPopupRule {
    /// Evaluate this rule against `signal` and return the formatted popup if it matches.
    #[must_use]
    pub fn evaluate(
        &self,
        signal: &PopupSignalContext,
        default_duration_ms: u16,
    ) -> Option<FormattedCustomPopup> {
        if !self.enabled || self.trigger != signal.trigger {
            return None;
        }
        if !self.state_filter.matches(signal.active) {
            return None;
        }
        if let Some(filter) = self.target_filter.as_deref().map(str::trim)
            && !filter.is_empty()
            && !matches_target(filter, signal)
        {
            return None;
        }
        let template = self.message_template.trim();
        let title = if template.is_empty() {
            signal.default_title.clone()
        } else {
            expand_template(template, signal)
        };
        let duration_ms = self.duration_ms.map_or(default_duration_ms, |ms| {
            ms.clamp(
                HudOverlaySettings::MIN_DURATION_MS,
                HudOverlaySettings::MAX_DURATION_MS,
            )
        });
        Some(FormattedCustomPopup {
            title,
            subtitle: signal.subtitle.clone(),
            accent: self.accent,
            duration_ms,
            active: signal.active.unwrap_or(true),
        })
    }
}

fn matches_target(filter: &str, signal: &PopupSignalContext) -> bool {
    let needle = filter.to_ascii_lowercase();
    let haystacks = [
        signal.device.as_deref(),
        signal.app.as_deref(),
        signal.value.as_deref(),
    ];
    haystacks
        .into_iter()
        .flatten()
        .any(|text| text.to_ascii_lowercase().contains(&needle))
}

fn expand_template(template: &str, signal: &PopupSignalContext) -> String {
    let device = signal.device.as_deref().unwrap_or("");
    let app = signal.app.as_deref().unwrap_or("");
    let value = signal.value.as_deref().unwrap_or(&signal.state_label);
    template
        .replace("{state}", &signal.state_label)
        .replace("{device}", device)
        .replace("{app}", app)
        .replace("{value}", value)
        .trim()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_rule_matches_trigger_state_and_target_and_expands_placeholders() {
        let rule = CustomPopupRule {
            id: "r1".into(),
            enabled: true,
            trigger: PopupTriggerKind::ActiveAppChanged,
            state_filter: PopupStateFilter::Any,
            target_filter: Some("firefox".into()),
            message_template: "Browser profile: {app} ({state})".into(),
            accent: PopupAccent::Success,
            duration_ms: Some(2200),
        };
        let signal = PopupSignalContext {
            trigger: PopupTriggerKind::ActiveAppChanged,
            active: Some(true),
            state_label: "Custom".into(),
            device: Some("MX Master 3S".into()),
            app: Some("firefox.exe".into()),
            value: None,
            default_title: "Profile: firefox.exe".into(),
            subtitle: None,
        };
        let formatted = rule.evaluate(&signal, 1500).expect("rule should match");
        assert_eq!(formatted.title, "Browser profile: firefox.exe (Custom)");
        assert_eq!(formatted.accent, PopupAccent::Success);
        assert_eq!(formatted.duration_ms, 2200);

        let non_matching = PopupSignalContext {
            app: Some("notepad.exe".into()),
            ..signal
        };
        assert!(rule.evaluate(&non_matching, 1500).is_none());
    }

    #[test]
    fn popup_event_settings_default_enables_smooth_scroll() {
        let defaults = PopupEventSettings::default();
        assert!(defaults.is_default());
        assert!(defaults.smooth_scroll);
        assert!(defaults.backlight);
        assert!(defaults.dpi);
        assert!(defaults.smartshift);
        assert!(!defaults.device_connection);
        assert!(!defaults.profile_switch);
        assert!(!defaults.host_switch);
        assert!(defaults.mic_mute);
        assert!(defaults.fn_lock);
        assert_eq!(PopupTriggerKind::ALL.len(), 12);
    }
}
