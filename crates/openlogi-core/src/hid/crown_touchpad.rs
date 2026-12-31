//! Wire-format and persisted configuration types for HID++ `0x4600 Crown`
//! (Logitech Craft and rotary dial devices) and `0x6501` / `0x6100 Touchpad`
//! (`K400 Plus`, `K400 Professional`, `K830`, `T650`, `Casa`).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::app::{AppAliases, overlay_for};
use crate::binding::{Action, GestureDirection, RingAdjustSpec};

const fn default_true() -> bool {
    true
}

const fn default_scroll_speed_percent() -> u8 {
    TouchpadConfig::DEFAULT_SCROLL_SPEED_PERCENT
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires a reference predicate"
)]
const fn is_true(value: &bool) -> bool {
    *value
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires a reference predicate"
)]
const fn is_false(value: &bool) -> bool {
    !*value
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires a reference predicate"
)]
const fn is_default_scroll_speed(value: &u8) -> bool {
    *value == TouchpadConfig::DEFAULT_SCROLL_SPEED_PERCENT
}

const fn default_none_action() -> Action {
    Action::None
}

fn is_none_action(action: &Action) -> bool {
    matches!(action, Action::None)
}

fn is_default_short_press(action: &Action) -> bool {
    matches!(action, Action::ShowActionsRing)
}

fn default_crown_short_press() -> Action {
    Action::ShowActionsRing
}

#[expect(
    clippy::unnecessary_wraps,
    reason = "serde default attribute on Option<RingAdjustSpec> requires fn() -> Option<RingAdjustSpec>"
)]
fn default_crown_turn_adjust() -> Option<RingAdjustSpec> {
    Some(RingAdjustSpec::SystemVolume)
}

/// Tactile rotation resistance mode for a `0x4600 Crown` rotary dial.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CrownTactileMode {
    /// Stepped magnetic/mechanical detents (`relative_ratchet_rotation`).
    #[default]
    Ratchet,
    /// Smooth continuous rotation (`relative_slot_rotation`).
    FreeSpin,
}

impl CrownTactileMode {
    /// Both tactile modes in UI display order.
    pub const ALL: [Self; 2] = [Self::Ratchet, Self::FreeSpin];
}

/// Hardware capability and live mode snapshot read from HID++ `0x4600 Crown`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "wire capability snapshot mirrors independent HID++ 0x4600 Crown feature flags"
)]
pub struct CrownState {
    /// Current hardware tactile mode (`Ratchet` or `FreeSpin`).
    pub tactile_mode: CrownTactileMode,
    /// Whether the hardware supports software-controlled ratchet switching.
    pub supports_ratchet_control: bool,
    /// Whether the Crown reports capacitive touch / tap gestures.
    pub supports_touch_tap: bool,
    /// Whether the Crown reports proximity approach events.
    pub supports_proximity: bool,
    /// Whether the Crown reports physical press / short-long press states.
    pub supports_press: bool,
}

/// Per-application rotary override for a `0x4600 Crown` dial.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CrownAppProfile {
    /// Optional tactile mode override when this application is active.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tactile_mode: Option<CrownTactileMode>,
    /// Optional 2-way rotation preset override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_adjust: Option<RingAdjustSpec>,
    /// Optional multi-tool rotary cycle override for this application.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_cycle: Vec<RingAdjustSpec>,
    /// Optional per-tool tactile resistance overrides keyed by zero-based index
    /// into [`Self::tool_cycle`].
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub tool_tactile_modes: BTreeMap<usize, CrownTactileMode>,
    /// Optional 2-way press-and-turn preset override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub press_turn_adjust: Option<RingAdjustSpec>,
    /// Optional short-press action override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub short_press: Option<Action>,
}

impl CrownAppProfile {
    /// Whether every override field is unset.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.tactile_mode.is_none()
            && self.turn_adjust.is_none()
            && self.tool_cycle.is_empty()
            && self.tool_tactile_modes.is_empty()
            && self.press_turn_adjust.is_none()
            && self.short_press.is_none()
    }

    /// Drop any tactile mode overrides pointing at indices outside `tool_cycle`.
    pub fn prune_tool_tactile_modes(&mut self) {
        let len = self.tool_cycle.len();
        self.tool_tactile_modes.retain(|&idx, _| idx < len);
    }

    /// Remove the rotary tool at `index`, shifting higher `tool_tactile_modes`
    /// indices down by one and pruning any out-of-range keys.
    pub fn remove_tool_at(&mut self, index: usize) -> Option<RingAdjustSpec> {
        remove_tool_and_shift_tactile_modes(
            &mut self.tool_cycle,
            &mut self.tool_tactile_modes,
            index,
        )
    }
}

/// Persisted configuration for a device's `0x4600 Crown` rotary dial.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CrownConfig {
    /// Tactile resistance mode (`Ratchet` by default, matching `Craft`).
    #[serde(default)]
    pub tactile_mode: CrownTactileMode,
    /// Two-way analog adjustment executed on left/right rotation (`Volume` by default).
    #[serde(
        default = "default_crown_turn_adjust",
        skip_serializing_if = "Option::is_none"
    )]
    pub turn_adjust: Option<RingAdjustSpec>,
    /// Ordered list of 2-way tools cycled by [`Action::CycleCrownTool`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_cycle: Vec<RingAdjustSpec>,
    /// Optional per-tool tactile resistance overrides keyed by zero-based index
    /// into [`Self::tool_cycle`].
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub tool_tactile_modes: BTreeMap<usize, CrownTactileMode>,
    /// Secondary two-way adjustment executed while pressing and rotating the Crown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub press_turn_adjust: Option<RingAdjustSpec>,
    /// Action triggered on a short Crown press (`ShowActionsRing` by default).
    #[serde(
        default = "default_crown_short_press",
        skip_serializing_if = "is_default_short_press"
    )]
    pub short_press: Action,
    /// Action triggered on a long Crown press.
    #[serde(
        default = "default_none_action",
        skip_serializing_if = "is_none_action"
    )]
    pub long_press: Action,
    /// Action triggered on a single capacitive tap on top of the Crown.
    #[serde(
        default = "default_none_action",
        skip_serializing_if = "is_none_action"
    )]
    pub tap: Action,
    /// Action triggered on a capacitive double-tap on top of the Crown.
    #[serde(
        default = "default_none_action",
        skip_serializing_if = "is_none_action"
    )]
    pub double_tap: Action,
    /// When `true` (default), rotating the Crown while the Actions Ring overlay
    /// is open adjusts the hovered 2-way slot directly.
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub adjust_open_actions_ring: bool,
    /// When `true` (default), touching the Crown shows the contextual tool preview HUD.
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub show_touch_hud: bool,
    /// When `true` (`false` by default), start the opt-in localhost Logi Craft
    /// SDK WebSocket server (`127.0.0.1:10134`) for creative app plugins.
    #[serde(default, skip_serializing_if = "is_false")]
    pub enable_plugin_websocket: bool,
    /// Per-application rotary overrides keyed by application selector.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub per_app: BTreeMap<String, CrownAppProfile>,
}

impl Default for CrownConfig {
    fn default() -> Self {
        Self {
            tactile_mode: CrownTactileMode::Ratchet,
            turn_adjust: default_crown_turn_adjust(),
            tool_cycle: Vec::new(),
            tool_tactile_modes: BTreeMap::new(),
            press_turn_adjust: None,
            short_press: default_crown_short_press(),
            long_press: Action::None,
            tap: Action::None,
            double_tap: Action::None,
            adjust_open_actions_ring: true,
            show_touch_hud: true,
            enable_plugin_websocket: false,
            per_app: BTreeMap::new(),
        }
    }
}

fn remove_tool_and_shift_tactile_modes(
    tool_cycle: &mut Vec<RingAdjustSpec>,
    tool_tactile_modes: &mut BTreeMap<usize, CrownTactileMode>,
    index: usize,
) -> Option<RingAdjustSpec> {
    if index >= tool_cycle.len() {
        let len = tool_cycle.len();
        tool_tactile_modes.retain(|&idx, _| idx < len);
        return None;
    }
    let removed = tool_cycle.remove(index);
    let len = tool_cycle.len();
    let shifted: BTreeMap<usize, CrownTactileMode> = std::mem::take(tool_tactile_modes)
        .into_iter()
        .filter_map(|(idx, mode)| {
            if idx == index {
                None
            } else {
                let next_idx = if idx > index { idx - 1 } else { idx };
                (next_idx < len).then_some((next_idx, mode))
            }
        })
        .collect();
    *tool_tactile_modes = shifted;
    Some(removed)
}

impl CrownConfig {
    /// Whether this configuration equals [`Self::default`].
    #[must_use]
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// Drop any tactile mode overrides pointing at indices outside `tool_cycle`,
    /// both on the device-wide `tool_tactile_modes` and in every `per_app` profile.
    pub fn prune_tool_tactile_modes(&mut self) {
        let len = self.tool_cycle.len();
        self.tool_tactile_modes.retain(|&idx, _| idx < len);
        for profile in self.per_app.values_mut() {
            profile.prune_tool_tactile_modes();
        }
    }

    /// Remove the device-wide rotary tool at `index`, shifting higher
    /// `tool_tactile_modes` indices down by one and pruning out-of-range keys.
    pub fn remove_tool_at(&mut self, index: usize) -> Option<RingAdjustSpec> {
        remove_tool_and_shift_tactile_modes(
            &mut self.tool_cycle,
            &mut self.tool_tactile_modes,
            index,
        )
    }

    /// Resolve the effective [`CrownTactileMode`] for `tool_index` in `app_id`.
    #[must_use]
    pub fn effective_tactile_mode_for_tool(
        &self,
        aliases: &AppAliases,
        app_id: Option<&str>,
        tool_index: usize,
    ) -> CrownTactileMode {
        if let Some(app) = app_id
            && let Some(profile) = overlay_for(&self.per_app, aliases, app)
        {
            if !profile.tool_cycle.is_empty() {
                if let Some(&mode) = profile
                    .tool_tactile_modes
                    .get(&tool_index)
                    .filter(|_| tool_index < profile.tool_cycle.len())
                {
                    return mode;
                }
                return profile.tactile_mode.unwrap_or(self.tactile_mode);
            }
            if profile.turn_adjust.is_some() {
                return profile.tactile_mode.unwrap_or(self.tactile_mode);
            }
            if let Some(app_mode) = profile.tactile_mode {
                if !self.tool_cycle.is_empty()
                    && tool_index < self.tool_cycle.len()
                    && let Some(&tool_mode) = self.tool_tactile_modes.get(&tool_index)
                {
                    return tool_mode;
                }
                return app_mode;
            }
        }
        if !self.tool_cycle.is_empty()
            && tool_index < self.tool_cycle.len()
            && let Some(&mode) = self.tool_tactile_modes.get(&tool_index)
        {
            return mode;
        }
        self.tactile_mode
    }

    /// Resolve the ordered rotary tool list active for `app_id`.
    ///
    /// Precedence:
    /// 1. Matching per-application `tool_cycle` when non-empty.
    /// 2. Matching per-application `turn_adjust` as a 1-element list when `Some`.
    /// 3. Device-wide `tool_cycle` when non-empty.
    /// 4. Device-wide `turn_adjust` as a 1-element list when `Some`.
    /// 5. Empty vector when rotation is unbound.
    #[must_use]
    pub fn effective_tools_for_app(
        &self,
        aliases: &AppAliases,
        app_id: Option<&str>,
    ) -> Vec<RingAdjustSpec> {
        if let Some(app) = app_id
            && let Some(profile) = overlay_for(&self.per_app, aliases, app)
        {
            if !profile.tool_cycle.is_empty() {
                return profile.tool_cycle.clone();
            }
            if let Some(turn) = &profile.turn_adjust {
                return vec![turn.clone()];
            }
        }
        if !self.tool_cycle.is_empty() {
            return self.tool_cycle.clone();
        }
        if let Some(turn) = &self.turn_adjust {
            return vec![turn.clone()];
        }
        Vec::new()
    }
}

/// Hardware gesture support flags discovered from a touchpad's `0x6501` / `0x6100`
/// feature descriptors.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "wire capability snapshot reflects independent hardware gesture descriptor bits"
)]
pub struct TouchpadGestureSupport {
    /// One- or two-finger tap-to-click can be toggled in `0x6501`.
    pub tap_to_click: bool,
    /// Natural scroll direction (`gesture 45`) can be toggled in `0x6501`.
    pub natural_scroll: bool,
    /// Two-finger vertical scroll can be toggled in `0x6501`.
    pub vertical_scroll: bool,
    /// Two-finger horizontal scroll can be toggled in `0x6501`.
    pub horizontal_scroll: bool,
    /// Two-finger pinch-to-zoom can be toggled in `0x6501`.
    pub pinch_to_zoom: bool,
    /// Three- or four-finger swipes/taps can be diverted to software actions.
    pub multifinger_gestures: bool,
    /// Raw multi-touch surface reporting (`0x6100 TouchpadRawXy`) is present.
    pub raw_xy: bool,
}

/// Live read-back snapshot of a touchpad's `0x6501` enable flags and capabilities.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "wire state snapshot mirrors independent on-device touchpad switches"
)]
pub struct TouchpadState {
    /// Discovered gesture capabilities for this touchpad.
    pub support: TouchpadGestureSupport,
    /// Current tap-to-click state on the device.
    pub tap_to_click: bool,
    /// Current natural scroll direction state on the device.
    pub natural_scroll: bool,
    /// Current two-finger vertical scroll state on the device.
    pub vertical_scroll: bool,
    /// Current two-finger horizontal scroll state on the device.
    pub horizontal_scroll: bool,
    /// Current two-finger pinch-to-zoom state on the device.
    pub pinch_to_zoom: bool,
}

/// Persisted configuration for an integrated or standalone Logitech touchpad.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "TOML schema mirrors independent user-facing touchpad switches matching Logi Options+"
)]
pub struct TouchpadConfig {
    /// Tap with one or two fingers to left/right click (`true` by default).
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub tap_to_click: bool,
    /// Content tracks finger motion (`true` by default, matching Logi Options+ `NATURAL`).
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub natural_scroll: bool,
    /// Enable two-finger vertical scrolling (`true` by default).
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub vertical_scroll: bool,
    /// Enable two-finger horizontal scrolling (`true` by default).
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub horizontal_scroll: bool,
    /// Enable two-finger pinch/spread zoom (`true` by default).
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub pinch_to_zoom: bool,
    /// Software scrolling speed scale percentage (`25..=200`, default `100`).
    #[serde(
        default = "default_scroll_speed_percent",
        skip_serializing_if = "is_default_scroll_speed"
    )]
    pub scroll_speed_percent: u8,
    /// Custom software bindings for diverted three-finger swipes and tap.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub three_finger_gestures: BTreeMap<GestureDirection, Action>,
}

impl TouchpadConfig {
    /// Minimum selectable touchpad scroll speed scale percentage.
    pub const MIN_SCROLL_SPEED_PERCENT: u8 = 25;
    /// Maximum selectable touchpad scroll speed scale percentage.
    pub const MAX_SCROLL_SPEED_PERCENT: u8 = 200;
    /// Default 1x touchpad scroll speed scale percentage.
    pub const DEFAULT_SCROLL_SPEED_PERCENT: u8 = 100;

    /// Whether this configuration equals [`Self::default`].
    #[must_use]
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// Clamp `scroll_speed_percent` into `25..=200`.
    #[must_use]
    pub fn clamped(&self) -> Self {
        let mut copy = self.clone();
        copy.scroll_speed_percent = copy.scroll_speed_percent.clamp(
            Self::MIN_SCROLL_SPEED_PERCENT,
            Self::MAX_SCROLL_SPEED_PERCENT,
        );
        copy
    }
}

impl Default for TouchpadConfig {
    fn default() -> Self {
        Self {
            tap_to_click: true,
            natural_scroll: true,
            vertical_scroll: true,
            horizontal_scroll: true,
            pinch_to_zoom: true,
            scroll_speed_percent: Self::DEFAULT_SCROLL_SPEED_PERCENT,
            three_finger_gestures: BTreeMap::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crown_and_touchpad_defaults_roundtrip_cleanly() {
        let mut crown = CrownConfig::default();
        assert!(crown.is_default());
        crown.tactile_mode = CrownTactileMode::FreeSpin;
        crown.tap = Action::PlayPause;
        let toml_text = toml::to_string(&crown).expect("serialize crown");
        let parsed: CrownConfig = toml::from_str(&toml_text).expect("parse crown");
        assert_eq!(parsed, crown);

        let mut tp = TouchpadConfig::default();
        assert!(tp.is_default());
        tp.tap_to_click = false;
        tp.three_finger_gestures
            .insert(GestureDirection::Up, Action::MissionControl);
        let tp_toml = toml::to_string(&tp).expect("serialize touchpad");
        let parsed_tp: TouchpadConfig = toml::from_str(&tp_toml).expect("parse touchpad");
        assert_eq!(parsed_tp, tp);
    }

    #[test]
    fn crown_effective_tools_for_app_resolves_four_tier_precedence() {
        let aliases = AppAliases::default();
        let mut crown = CrownConfig::default();

        // Tier 4: default device turn_adjust (`SystemVolume`).
        assert_eq!(
            crown.effective_tools_for_app(&aliases, None),
            vec![RingAdjustSpec::SystemVolume]
        );

        // Tier 3: device tool_cycle overrides device turn_adjust.
        crown.tool_cycle = vec![RingAdjustSpec::Zoom, RingAdjustSpec::BrowserTabs];
        assert_eq!(
            crown.effective_tools_for_app(&aliases, Some(r"c:\apps\unknown.exe")),
            vec![RingAdjustSpec::Zoom, RingAdjustSpec::BrowserTabs]
        );

        // Tier 2: per-app turn_adjust overrides device tool_cycle when app tool_cycle is empty.
        crown.per_app.insert(
            "exe:code.exe".into(),
            CrownAppProfile {
                turn_adjust: Some(RingAdjustSpec::HorizontalScroll),
                ..CrownAppProfile::default()
            },
        );
        assert_eq!(
            crown.effective_tools_for_app(&aliases, Some(r"c:\vscode\code.exe")),
            vec![RingAdjustSpec::HorizontalScroll]
        );

        // Tier 1: per-app tool_cycle wins over per-app turn_adjust and device tool_cycle.
        crown.per_app.insert(
            "exe:Photoshop.exe".into(),
            CrownAppProfile {
                turn_adjust: Some(RingAdjustSpec::SystemVolume),
                tool_cycle: vec![
                    RingAdjustSpec::BrushSize,
                    RingAdjustSpec::Zoom,
                    RingAdjustSpec::HorizontalScroll,
                ],
                ..CrownAppProfile::default()
            },
        );
        assert_eq!(
            crown.effective_tools_for_app(&aliases, Some(r"c:\adobe\photoshop.exe")),
            vec![
                RingAdjustSpec::BrushSize,
                RingAdjustSpec::Zoom,
                RingAdjustSpec::HorizontalScroll,
            ]
        );
    }

    #[test]
    fn crown_tool_tactile_modes_shift_prune_and_plugin_websocket_roundtrips() {
        let aliases = AppAliases::default();
        let mut crown = CrownConfig::default();
        assert!(!crown.enable_plugin_websocket);
        assert!(crown.is_default());

        crown.enable_plugin_websocket = true;
        assert!(!crown.is_default());

        crown.tool_cycle = vec![
            RingAdjustSpec::SystemVolume,
            RingAdjustSpec::BrushSize,
            RingAdjustSpec::Zoom,
        ];
        crown.tool_tactile_modes = BTreeMap::from([
            (0, CrownTactileMode::Ratchet),
            (1, CrownTactileMode::FreeSpin),
            (2, CrownTactileMode::Ratchet),
            (9, CrownTactileMode::FreeSpin),
        ]);
        assert_eq!(
            crown.effective_tactile_mode_for_tool(&aliases, None, 1),
            CrownTactileMode::FreeSpin
        );

        // Removing index 1 shifts index 2 down to 1 and prunes index 9.
        assert_eq!(crown.remove_tool_at(1), Some(RingAdjustSpec::BrushSize));
        assert_eq!(
            crown.tool_cycle,
            vec![RingAdjustSpec::SystemVolume, RingAdjustSpec::Zoom]
        );
        assert_eq!(
            crown.tool_tactile_modes,
            BTreeMap::from([
                (0, CrownTactileMode::Ratchet),
                (1, CrownTactileMode::Ratchet),
            ])
        );

        let mut app_prof = CrownAppProfile {
            tool_cycle: vec![RingAdjustSpec::BrushSize, RingAdjustSpec::HorizontalScroll],
            tool_tactile_modes: BTreeMap::from([
                (0, CrownTactileMode::FreeSpin),
                (1, CrownTactileMode::Ratchet),
            ]),
            ..CrownAppProfile::default()
        };
        assert!(!app_prof.is_empty());
        assert_eq!(app_prof.remove_tool_at(0), Some(RingAdjustSpec::BrushSize));
        assert_eq!(
            app_prof.tool_tactile_modes,
            BTreeMap::from([(0, CrownTactileMode::Ratchet)])
        );
        crown.per_app.insert("exe:Photoshop.exe".into(), app_prof);

        let json = serde_json::to_string(&crown).expect("serialize crown json");
        let parsed: CrownConfig = serde_json::from_str(&json).expect("deserialize crown json");
        assert_eq!(parsed, crown);
    }
}
