//! Actions Ring configuration vocabulary.
//!
//! The ring is host-side UI: a trigger opens an eight-position layout and the
//! agent executes the selected action. The types live beside [`Action`] because
//! they are persisted directly in `config.toml` and shared by the agent and GUI.

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use nutype::nutype;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use super::key_combo::{KeyCombo, KeyboardUsage};
use super::modifiers::Modifiers;
use super::Action;
use crate::app::{AppAliases, overlay_for, profile_key_for};

mod icon;

pub use icon::ActionRingIcon;

/// Default hold duration (in milliseconds) before releasing the trigger activates the hovered slot.
pub const DEFAULT_HOLD_THRESHOLD_MS: u16 = 250;
/// Minimum configurable hold-to-choose threshold in milliseconds.
pub const MIN_HOLD_THRESHOLD_MS: u16 = 150;
/// Maximum configurable hold-to-choose threshold in milliseconds.
pub const MAX_HOLD_THRESHOLD_MS: u16 = 1500;

/// Default hover-dwell duration (in milliseconds) before a folder slot auto-opens while the trigger is held (`0` disables auto-open).
pub const DEFAULT_FOLDER_DWELL_MS: u16 = 240;
/// Minimum active folder hover-dwell duration in milliseconds.
pub const MIN_FOLDER_DWELL_MS: u16 = 120;
/// Maximum active folder hover-dwell duration in milliseconds.
pub const MAX_FOLDER_DWELL_MS: u16 = 800;

/// Default ring surface opacity percentage.
pub const DEFAULT_RING_OPACITY_PERCENT: u8 = 92;
/// Minimum configurable ring opacity percentage.
pub const MIN_RING_OPACITY_PERCENT: u8 = 40;
/// Maximum configurable ring opacity percentage.
pub const MAX_RING_OPACITY_PERCENT: u8 = 100;

/// Default auto-close timeout in seconds (`0` disables automatic timeout dismissal).
pub const DEFAULT_RING_TIMEOUT_SECONDS: u8 = 15;
/// Minimum active auto-close timeout in seconds.
pub const MIN_RING_TIMEOUT_SECONDS: u8 = 3;
/// Maximum active auto-close timeout in seconds.
pub const MAX_RING_TIMEOUT_SECONDS: u8 = 60;

/// Maximum nested sub-ring folder depth reachable from the root ring.
pub const MAX_SUB_RING_DEPTH: usize = 3;

/// One of the eight fixed positions in an Actions Ring, clockwise from the top.
///
/// Variant names are part of the TOML schema and must remain stable.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ActionRingSlot {
    /// Twelve o'clock.
    Top,
    /// Between top and right.
    TopRight,
    /// Three o'clock.
    Right,
    /// Between right and bottom.
    BottomRight,
    /// Six o'clock.
    Bottom,
    /// Between bottom and left.
    BottomLeft,
    /// Nine o'clock.
    Left,
    /// Between left and top.
    TopLeft,
}

impl ActionRingSlot {
    /// All ring positions in clockwise display order.
    pub const ALL: [Self; 8] = [
        Self::Top,
        Self::TopRight,
        Self::Right,
        Self::BottomRight,
        Self::Bottom,
        Self::BottomLeft,
        Self::Left,
        Self::TopLeft,
    ];

    /// Unit vector from the ring's centre to this slot, with positive Y
    /// pointing **down** - the screen convention both GPUI frontends draw in,
    /// not the mathematical one.
    #[must_use]
    pub fn unit_offset(self) -> (f32, f32) {
        let diagonal = std::f32::consts::FRAC_1_SQRT_2;
        match self {
            Self::Top => (0.0, -1.0),
            Self::TopRight => (diagonal, -diagonal),
            Self::Right => (1.0, 0.0),
            Self::BottomRight => (diagonal, diagonal),
            Self::Bottom => (0.0, 1.0),
            Self::BottomLeft => (-diagonal, diagonal),
            Self::Left => (-1.0, 0.0),
            Self::TopLeft => (-diagonal, -diagonal),
        }
    }

    /// The slot whose 45° sector holds the direction `(x, y)` from the ring's
    /// centre, in the same down-pointing Y as [`Self::unit_offset`]. Each
    /// sector is centred on its slot, so the boundaries fall halfway between
    /// neighbours. A zero vector has no direction and reads as `Right`.
    #[must_use]
    pub fn toward(x: f32, y: f32) -> Self {
        // Clockwise on screen from Right, one slot per 45°.
        const CLOCKWISE: [ActionRingSlot; 8] = [
            ActionRingSlot::Right,
            ActionRingSlot::BottomRight,
            ActionRingSlot::Bottom,
            ActionRingSlot::BottomLeft,
            ActionRingSlot::Left,
            ActionRingSlot::TopLeft,
            ActionRingSlot::Top,
            ActionRingSlot::TopRight,
        ];
        let eighths = (y.atan2(x) / std::f32::consts::FRAC_PI_4).round();
        #[expect(
            clippy::cast_possible_truncation,
            reason = "a rounded angle in eighths of a turn is an integer in -4..=4"
        )]
        let index = (eighths as i32).rem_euclid(8) as usize;
        CLOCKWISE[index]
    }

    /// Top-left corner at which to place this slot's `slot_size` box, on a
    /// square `canvas` whose ring has the given `radius`. All in the caller's
    /// own units; the live overlay and the settings preview differ only in
    /// what they pass.
    #[must_use]
    pub fn placement(self, canvas: f32, radius: f32, slot_size: f32) -> (f32, f32) {
        let (x, y) = self.unit_offset();
        (
            canvas / 2.0 + x * radius - slot_size / 2.0,
            canvas / 2.0 + y * radius - slot_size / 2.0,
        )
    }

    /// Stable display index matching [`Self::ALL`].
    #[must_use]
    pub const fn index(self) -> usize {
        match self {
            Self::Top => 0,
            Self::TopRight => 1,
            Self::Right => 2,
            Self::BottomRight => 3,
            Self::Bottom => 4,
            Self::BottomLeft => 5,
            Self::Left => 6,
            Self::TopLeft => 7,
        }
    }

    /// One-based keyboard quick-pick badge (`1..=8`, clockwise from [`Self::Top`]).
    #[must_use]
    pub const fn number_badge(self) -> u8 {
        #[expect(
            clippy::cast_possible_truncation,
            reason = "slot index is bounded in 0..8"
        )]
        {
            (self.index() as u8) + 1
        }
    }

    /// Resolve a `1..=8` keyboard quick-pick digit to its clockwise slot.
    #[must_use]
    pub const fn from_number_badge(badge: u8) -> Option<Self> {
        match badge {
            1..=8 => Some(Self::ALL[(badge - 1) as usize]),
            _ => None,
        }
    }

    /// Neighboring slot one step clockwise (`forward == true`) or counter-clockwise.
    #[must_use]
    pub const fn step_clockwise(self, forward: bool) -> Self {
        let idx = self.index();
        let next = if forward { (idx + 1) % 8 } else { (idx + 7) % 8 };
        Self::ALL[next]
    }
}

/// How trigger press and release interact with Actions Ring slot selection.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionRingActivationMode {
    /// Short tap leaves the ring open for pointer or keyboard selection;
    /// holding past `hold_threshold_ms` activates the hovered slot on release.
    #[default]
    ClickAndHold,
    /// Trigger only toggles the ring open or closed; releasing never activates a slot.
    ClickOnly,
    /// Radial drag-and-release mode: releasing the trigger always activates the
    /// hovered slot (or closes when centered).
    HoldOnly,
}

impl ActionRingActivationMode {
    /// All activation modes in Settings display order.
    pub const ALL: [Self; 3] = [Self::ClickAndHold, Self::ClickOnly, Self::HoldOnly];
}

/// Subtle semantic Fluent 2 border accent for an Actions Ring bubble.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RingSlotAccent {
    /// Fluent accent blue.
    Blue,
    /// Calm cyan/teal tint.
    Teal,
    /// Positive/active green tint.
    Green,
    /// Warm amber tint.
    Amber,
    /// Soft coral/red alert tint.
    Coral,
    /// Neutral slate outline.
    Slate,
}

impl RingSlotAccent {
    /// All slot accents in Settings display order.
    pub const ALL: [Self; 6] = [
        Self::Blue,
        Self::Teal,
        Self::Green,
        Self::Amber,
        Self::Coral,
        Self::Slate,
    ];
}

/// Two-way analog adjustment attached to an Actions Ring slot for scroll wheel,
/// thumbwheel, horizontal drag, or arrow-key scrubbing.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RingAdjustSpec {
    /// Master speaker volume (`VolumeDown` / `VolumeUp`).
    SystemVolume,
    /// Display brightness (`BrightnessDown` / `BrightnessUp`).
    DisplayBrightness,
    /// Document or canvas zoom (`ZoomOut` / `ZoomIn`).
    Zoom,
    /// Browser or editor tabs (`PrevTab` / `NextTab`).
    BrowserTabs,
    /// Virtual desktops (`PreviousDesktop` / `NextDesktop`).
    VirtualDesktops,
    /// Open windows in Z-order (`Alt+Shift+Esc` / `Alt+Esc` on Windows).
    ApplicationSwitcher,
    /// Media playback track (`PrevTrack` / `NextTrack`).
    MediaTrack,
    /// Browser or editor history (`BrowserBack` / `BrowserForward`).
    HistoryNavigation,
    /// Creative brush or tool size (`BrushSizeDown` / `BrushSizeUp`).
    BrushSize,
    /// Keyboard backlight brightness (`BacklightLevelDown` / `BacklightLevelUp`).
    KeyboardBacklight,
    /// Mouse sensor DPI in 50 DPI increments.
    MouseDpi,
    /// Horizontal scrolling (`HorizontalScrollLeft` / `HorizontalScrollRight`).
    HorizontalScroll,
    /// Custom decrement (`-`) and increment (`+`) action pair.
    CustomPair {
        /// Action executed on negative steps (`-`).
        decrement: Box<RingAction>,
        /// Action executed on positive steps (`+`).
        increment: Box<RingAction>,
    },
}

impl RingAdjustSpec {
    /// All built-in parameterless 2-way presets in UI catalog order.
    pub const PRESETS: [Self; 12] = [
        Self::SystemVolume,
        Self::DisplayBrightness,
        Self::Zoom,
        Self::BrowserTabs,
        Self::VirtualDesktops,
        Self::ApplicationSwitcher,
        Self::MediaTrack,
        Self::HistoryNavigation,
        Self::BrushSize,
        Self::KeyboardBacklight,
        Self::MouseDpi,
        Self::HorizontalScroll,
    ];

    /// Localization catalog key for built-in presets, or `"action_ring.adjust_custom_pair"` for custom pairs.
    #[must_use]
    pub const fn translation_key(&self) -> &'static str {
        match self {
            Self::SystemVolume => "action_ring.adjust_system_volume",
            Self::DisplayBrightness => "action_ring.adjust_display_brightness",
            Self::Zoom => "action_ring.adjust_zoom",
            Self::BrowserTabs => "action_ring.adjust_browser_tabs",
            Self::VirtualDesktops => "action_ring.adjust_virtual_desktops",
            Self::ApplicationSwitcher => "action_ring.adjust_application_switcher",
            Self::MediaTrack => "action_ring.adjust_media_track",
            Self::HistoryNavigation => "action_ring.adjust_history_navigation",
            Self::BrushSize => "action_ring.adjust_brush_size",
            Self::KeyboardBacklight => "action_ring.adjust_keyboard_backlight",
            Self::MouseDpi => "action_ring.adjust_mouse_dpi",
            Self::HorizontalScroll => "action_ring.adjust_horizontal_scroll",
            Self::CustomPair { .. } => "action_ring.adjust_custom_pair",
        }
    }

    /// Concise English fallback label describing what this 2-way control adjusts.
    #[must_use]
    pub fn english_label(&self) -> String {
        match self {
            Self::SystemVolume => "Volume".to_owned(),
            Self::DisplayBrightness => "Brightness".to_owned(),
            Self::Zoom => "Zoom".to_owned(),
            Self::BrowserTabs => "Tabs".to_owned(),
            Self::VirtualDesktops => "Desktops".to_owned(),
            Self::ApplicationSwitcher => "Windows".to_owned(),
            Self::MediaTrack => "Track".to_owned(),
            Self::HistoryNavigation => "History".to_owned(),
            Self::BrushSize => "Brush size".to_owned(),
            Self::KeyboardBacklight => "Backlight".to_owned(),
            Self::MouseDpi => "Mouse DPI".to_owned(),
            Self::HorizontalScroll => "Horizontal scroll".to_owned(),
            Self::CustomPair {
                decrement,
                increment,
            } => format!(
                "{} / {}",
                decrement.action().label(),
                increment.action().label()
            ),
        }
    }

    /// Recommended click action when assigning this 2-way preset to an empty slot.
    #[must_use]
    pub fn default_click_action(&self) -> Action {
        match self {
            Self::SystemVolume => Action::MuteVolume,
            Self::DisplayBrightness => Action::BrightnessUp,
            Self::Zoom => Action::ZoomReset,
            Self::BrowserTabs => Action::NewTab,
            Self::VirtualDesktops => Action::MissionControl,
            Self::ApplicationSwitcher => Action::SwitchApplications,
            Self::MediaTrack => Action::PlayPause,
            Self::HistoryNavigation => Action::ReloadPage,
            Self::BrushSize => Action::Undo,
            Self::KeyboardBacklight => Action::CycleBacklightEffect,
            Self::MouseDpi => Action::CycleDpiPresets,
            Self::HorizontalScroll => Action::MiddleClick,
            Self::CustomPair { increment, .. } => increment.action().clone(),
        }
    }

    /// Default icon matching this 2-way preset.
    #[must_use]
    pub fn default_icon(&self) -> ActionRingIcon {
        match self {
            Self::SystemVolume => ActionRingIcon::Volume,
            Self::DisplayBrightness => ActionRingIcon::Monitor,
            Self::Zoom => ActionRingIcon::Search,
            Self::BrowserTabs => ActionRingIcon::NextTab,
            Self::VirtualDesktops => ActionRingIcon::NextDesktop,
            Self::ApplicationSwitcher => ActionRingIcon::Applications,
            Self::MediaTrack => ActionRingIcon::Play,
            Self::HistoryNavigation => ActionRingIcon::Reload,
            Self::BrushSize => ActionRingIcon::Palette,
            Self::KeyboardBacklight => ActionRingIcon::Star,
            Self::MouseDpi => ActionRingIcon::Gauge,
            Self::HorizontalScroll => ActionRingIcon::ScrollRight,
            Self::CustomPair { increment, .. } => ActionRingIcon::for_action(increment.action()),
        }
    }

    /// Executable step [`Action`] for one positive (`+`) or negative (`-`) tick,
    /// or `None` when handled natively by a device/hardware subsystem (`MouseDpi`).
    #[must_use]
    pub fn step_action(&self, positive: bool) -> Option<Action> {
        match self {
            Self::SystemVolume => Some(if positive {
                Action::VolumeUp
            } else {
                Action::VolumeDown
            }),
            Self::DisplayBrightness => Some(if positive {
                Action::BrightnessUp
            } else {
                Action::BrightnessDown
            }),
            Self::Zoom => Some(if positive {
                Action::ZoomIn
            } else {
                Action::ZoomOut
            }),
            Self::BrowserTabs => Some(if positive {
                Action::NextTab
            } else {
                Action::PrevTab
            }),
            Self::VirtualDesktops => Some(if positive {
                Action::NextDesktop
            } else {
                Action::PreviousDesktop
            }),
            Self::ApplicationSwitcher => Some(application_switcher_step_action(positive)),
            Self::MediaTrack => Some(if positive {
                Action::NextTrack
            } else {
                Action::PrevTrack
            }),
            Self::HistoryNavigation => Some(if positive {
                Action::BrowserForward
            } else {
                Action::BrowserBack
            }),
            Self::BrushSize => Some(if positive {
                Action::BrushSizeUp
            } else {
                Action::BrushSizeDown
            }),
            Self::KeyboardBacklight => Some(if positive {
                Action::BacklightLevelUp
            } else {
                Action::BacklightLevelDown
            }),
            Self::MouseDpi => None,
            Self::HorizontalScroll => Some(if positive {
                Action::HorizontalScrollRight
            } else {
                Action::HorizontalScrollLeft
            }),
            Self::CustomPair {
                decrement,
                increment,
            } => Some(if positive {
                increment.action().clone()
            } else {
                decrement.action().clone()
            }),
        }
    }
}

#[expect(
    clippy::expect_used,
    reason = "HID usages 0x29 (Escape) and 0x2b (Tab) are statically valid KeyboardUsage codes"
)]
fn application_switcher_step_action(positive: bool) -> Action {
    #[cfg(target_os = "windows")]
    {
        // On Windows, discrete `Alt+Esc` / `Alt+Shift+Esc` cycles sequentially
        // through all open windows in Z-order without `Alt+Tab`'s two-window flip.
        let esc = KeyboardUsage::try_new(0x29).expect("Escape HID usage");
        let modifiers = if positive {
            Modifiers::OPTION
        } else {
            Modifiers::OPTION | Modifiers::SHIFT
        };
        Action::CustomShortcut(KeyCombo::new(modifiers, esc))
    }
    #[cfg(target_os = "macos")]
    {
        let tab = KeyboardUsage::try_new(0x2b).expect("Tab HID usage");
        let modifiers = if positive {
            Modifiers::SUPER
        } else {
            Modifiers::SUPER | Modifiers::SHIFT
        };
        Action::CustomShortcut(KeyCombo::new(modifiers, tab))
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let tab = KeyboardUsage::try_new(0x2b).expect("Tab HID usage");
        let modifiers = if positive {
            Modifiers::OPTION
        } else {
            Modifiers::OPTION | Modifiers::SHIFT
        };
        Action::CustomShortcut(KeyCombo::new(modifiers, tab))
    }
}

/// Why an [`Action`] cannot be placed in an Actions Ring slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
pub enum RingActionError {
    /// Empty slots are represented by an absent map entry, not `Action::None`.
    #[error("Do Nothing is represented by an empty Actions Ring slot")]
    EmptyAction,
    /// A ring cannot recursively open itself.
    #[error("Show Actions Ring cannot be assigned inside an Actions Ring")]
    RecursiveTrigger,
    /// A sub-ring action must name a non-empty sub-ring identifier.
    #[error("Sub-ring identifier cannot be empty")]
    EmptySubRingId,
}

/// An action that is valid inside an Actions Ring.
///
/// Construction and deserialization reject actions that would make the ring's
/// state ambiguous (`None`) or recursively invoke another ring
/// (`ShowActionsRing`).
#[nutype(
    validate(with = validate_ring_action, error = RingActionError),
    derive(Clone, Debug, PartialEq, Eq, Hash, AsRef, TryFrom, Into, Serialize, Deserialize),
)]
pub struct RingAction(Action);

impl RingAction {
    /// Validate and wrap an ordinary action for placement in a ring.
    pub fn new(action: Action) -> Result<Self, RingActionError> {
        Self::try_new(action)
    }

    /// The action the agent should execute when this slot is activated.
    #[must_use]
    pub fn action(&self) -> &Action {
        self.as_ref()
    }

    /// Consume the wrapper and return its action.
    #[must_use]
    pub fn into_action(self) -> Action {
        self.into_inner()
    }
}

fn validate_ring_action(action: &Action) -> Result<(), RingActionError> {
    match action {
        Action::None => Err(RingActionError::EmptyAction),
        Action::ShowActionsRing => Err(RingActionError::RecursiveTrigger),
        Action::OpenSubRing(id) if id.trim().is_empty() => Err(RingActionError::EmptySubRingId),
        _ => Ok(()),
    }
}

/// One populated Actions Ring slot.
///
/// Keeping the action and optional presentation icon in one value makes an
/// orphan icon impossible: clearing a slot removes the complete entry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActionRingEntry {
    action: RingAction,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    icon: Option<ActionRingIcon>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    custom_icon_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    adjust: Option<RingAdjustSpec>,
    #[serde(default, skip_serializing_if = "is_false")]
    keep_open: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    accent: Option<RingSlotAccent>,
}

impl ActionRingEntry {
    /// Create a slot with its action-derived icon and label.
    #[must_use]
    pub const fn new(action: RingAction) -> Self {
        Self {
            action,
            icon: None,
            label: None,
            custom_icon_path: None,
            adjust: None,
            keep_open: false,
            accent: None,
        }
    }

    /// Create a slot with an action and an analog 2-way adjustment spec.
    #[must_use]
    pub const fn with_adjust(action: RingAction, adjust: RingAdjustSpec) -> Self {
        Self {
            action,
            icon: None,
            label: None,
            custom_icon_path: None,
            adjust: Some(adjust),
            keep_open: false,
            accent: None,
        }
    }

    /// Executable action for this slot.
    #[must_use]
    pub fn action(&self) -> &Action {
        self.action.action()
    }

    /// User-selected icon, or `None` to derive it from [`Self::action`].
    #[must_use]
    pub const fn custom_icon(&self) -> Option<ActionRingIcon> {
        self.icon
    }

    /// User-provided display label, or `None` to derive one from
    /// [`Self::action`]. Free text: the overlay's localization pass returns
    /// unknown keys verbatim, so user labels render as written.
    #[must_use]
    pub fn custom_label(&self) -> Option<&str> {
        self.label.as_deref()
    }

    /// Optional filesystem path (or portable filename under `custom_icons/`)
    /// to a custom SVG, PNG, or WebP icon for this slot.
    #[must_use]
    pub fn custom_icon_path(&self) -> Option<&str> {
        self.custom_icon_path.as_deref()
    }

    /// Set or clear a custom icon file path on this entry.
    pub fn set_custom_icon_path(&mut self, path: Option<String>) {
        self.custom_icon_path = path;
    }

    /// Optional 2-way analog adjustment attached to this slot.
    #[must_use]
    pub const fn adjust(&self) -> Option<&RingAdjustSpec> {
        self.adjust.as_ref()
    }

    /// Set or clear the 2-way analog adjustment on this slot.
    pub fn set_adjust(&mut self, adjust: Option<RingAdjustSpec>) {
        self.adjust = adjust;
    }

    /// Whether clicking this slot keeps the Actions Ring open and refreshes live status.
    #[must_use]
    pub const fn keep_open(&self) -> bool {
        self.keep_open
    }

    /// Set whether clicking this slot keeps the Actions Ring open.
    pub fn set_keep_open(&mut self, keep_open: bool) {
        self.keep_open = keep_open;
    }

    /// Optional subtle semantic Fluent 2 border accent for this slot.
    #[must_use]
    pub const fn accent(&self) -> Option<RingSlotAccent> {
        self.accent
    }

    /// Set or clear the semantic Fluent 2 border accent on this slot.
    pub fn set_accent(&mut self, accent: Option<RingSlotAccent>) {
        self.accent = accent;
    }

    /// Reset custom label, icon overrides, and accent while keeping the slot's
    /// executable action, 2-way adjuster, and `keep_open` behavior intact.
    pub fn reset_presentation(&mut self) {
        self.icon = None;
        self.label = None;
        self.custom_icon_path = None;
        self.accent = None;
    }

    /// Consume the entry into its executable action and presentation
    /// overrides (icon, label).
    #[must_use]
    pub fn into_parts(self) -> (Action, Option<ActionRingIcon>, Option<String>) {
        (self.action.into_action(), self.icon, self.label)
    }

    fn replace_action(&mut self, action: RingAction) {
        self.action = action;
    }

    fn set_icon(&mut self, icon: Option<ActionRingIcon>) {
        self.icon = icon;
    }

    fn set_label(&mut self, label: Option<String>) {
        self.label = label;
    }
}

/// The actions displayed at the eight fixed ring positions.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActionRingLayout {
    /// Populated ring positions. An absent key is an intentionally empty slot.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub slots: BTreeMap<ActionRingSlot, ActionRingEntry>,
}

impl ActionRingLayout {
    /// Construct an empty 8-slot layout with zero populated bubbles.
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            slots: BTreeMap::new(),
        }
    }

    /// Replace or clear a slot while preserving its custom icon when replaced.
    pub fn set_action(&mut self, slot: ActionRingSlot, action: Option<RingAction>) {
        match (self.slots.entry(slot), action) {
            (Entry::Occupied(mut entry), Some(action)) => entry.get_mut().replace_action(action),
            (Entry::Vacant(entry), Some(action)) => {
                entry.insert(ActionRingEntry::new(action));
            }
            (Entry::Occupied(entry), None) => {
                entry.remove();
            }
            (Entry::Vacant(_), None) => {}
        }
    }

    /// Replace or clear a full [`ActionRingEntry`] (used by slot copy/paste).
    pub fn set_entry(&mut self, slot: ActionRingSlot, entry: Option<ActionRingEntry>) {
        match entry {
            Some(entry) => {
                self.slots.insert(slot, entry);
            }
            None => {
                self.slots.remove(&slot);
            }
        }
    }

    /// Swap two slot positions cleanly, including moving a populated slot into
    /// an empty slot.
    pub fn swap_slots(&mut self, a: ActionRingSlot, b: ActionRingSlot) {
        if a == b {
            return;
        }
        let first = self.slots.remove(&a);
        let second = self.slots.remove(&b);
        if let Some(entry) = first {
            self.slots.insert(b, entry);
        }
        if let Some(entry) = second {
            self.slots.insert(a, entry);
        }
    }

    /// Set a custom icon for a populated slot. Empty slots remain empty.
    pub fn set_icon(&mut self, slot: ActionRingSlot, icon: Option<ActionRingIcon>) {
        if let Some(entry) = self.slots.get_mut(&slot) {
            entry.set_icon(icon);
        }
    }

    /// Set a custom label for a populated slot. Empty slots remain empty.
    pub fn set_label(&mut self, slot: ActionRingSlot, label: Option<String>) {
        if let Some(entry) = self.slots.get_mut(&slot) {
            entry.set_label(label);
        }
    }

    /// Set a custom icon file path for a populated slot. Empty slots remain empty.
    pub fn set_custom_icon_path(&mut self, slot: ActionRingSlot, path: Option<String>) {
        if let Some(entry) = self.slots.get_mut(&slot) {
            entry.set_custom_icon_path(path);
        }
    }

    /// Set or clear a 2-way analog adjustment for a populated slot.
    pub fn set_adjust(&mut self, slot: ActionRingSlot, adjust: Option<RingAdjustSpec>) {
        if let Some(entry) = self.slots.get_mut(&slot) {
            entry.set_adjust(adjust);
        }
    }

    /// Set whether clicking `slot` keeps the ring open.
    pub fn set_keep_open(&mut self, slot: ActionRingSlot, keep_open: bool) {
        if let Some(entry) = self.slots.get_mut(&slot) {
            entry.set_keep_open(keep_open);
        }
    }

    /// Set or clear the subtle Fluent 2 accent border on `slot`.
    pub fn set_accent(&mut self, slot: ActionRingSlot, accent: Option<RingSlotAccent>) {
        if let Some(entry) = self.slots.get_mut(&slot) {
            entry.set_accent(accent);
        }
    }

    /// Reset custom label, icon overrides, and accent on `slot`.
    pub fn reset_slot_presentation(&mut self, slot: ActionRingSlot) {
        if let Some(entry) = self.slots.get_mut(&slot) {
            entry.reset_presentation();
        }
    }
}

impl Default for ActionRingLayout {
    #[expect(
        clippy::expect_used,
        reason = "the built-in ring actions are statically known to satisfy RingAction's invariant"
    )]
    fn default() -> Self {
        use ActionRingSlot as Slot;

        let actions = [
            (Slot::Top, Action::Cut),
            (Slot::TopRight, Action::Copy),
            (Slot::Right, Action::Paste),
            (Slot::BottomRight, Action::BrowserForward),
            (Slot::Bottom, Action::PlayPause),
            (Slot::BottomLeft, Action::BrowserBack),
            (Slot::Left, Action::Undo),
            (Slot::TopLeft, Action::Redo),
        ];
        let slots = actions
            .into_iter()
            .map(|(slot, action)| {
                (
                    slot,
                    ActionRingEntry::new(
                        RingAction::new(action).expect("default ring actions must be valid"),
                    ),
                )
            })
            .collect();
        Self { slots }
    }
}

/// How large the overlay draws the ring around the cursor.
///
/// The core stores the semantic choice; the overlay owns the geometry each
/// size maps to.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionRingSize {
    /// A tighter ring, for a hand that barely moves the mouse.
    Small,
    /// The standard ring.
    #[default]
    Medium,
    /// A wider ring with larger slots.
    Large,
}

impl ActionRingSize {
    /// Every size, smallest first: the order the settings offer them.
    pub const ALL: [Self; 3] = [Self::Small, Self::Medium, Self::Large];
}

/// Shared or per-device Actions Ring settings, behavior options, and
/// application-specific layouts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActionRingConfig {
    /// Whether `ShowActionsRing` opens this ring.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Whether ring hover, adjustment, and activation transitions play device haptics.
    #[serde(default = "default_true")]
    pub haptics: bool,
    /// How large the ring is drawn.
    #[serde(default)]
    pub size: ActionRingSize,
    /// Optional global keyboard shortcut opening the shared Actions Ring at the cursor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shortcut: Option<KeyCombo>,
    /// Trigger press/release interaction policy.
    #[serde(default, skip_serializing_if = "is_default_activation_mode")]
    pub activation_mode: ActionRingActivationMode,
    /// Hold duration in milliseconds (`150..=1500`) before trigger release activates the hovered slot.
    #[serde(
        default = "default_hold_threshold_ms",
        skip_serializing_if = "is_default_hold_threshold_ms"
    )]
    pub hold_threshold_ms: u16,
    /// Folder hover-dwell duration in milliseconds (`120..=800`) while the trigger is held (`0` disables auto-open).
    #[serde(
        default = "default_folder_dwell_ms",
        skip_serializing_if = "is_default_folder_dwell_ms"
    )]
    pub folder_dwell_ms: u16,
    /// Ring surface opacity percentage (`40..=100`, default `92`).
    #[serde(
        default = "default_opacity_percent",
        skip_serializing_if = "is_default_opacity_percent"
    )]
    pub opacity_percent: u8,
    /// Auto-close timeout in seconds (`3..=60`, default `15`, `0` disables auto-close).
    #[serde(
        default = "default_timeout_seconds",
        skip_serializing_if = "is_default_timeout_seconds"
    )]
    pub timeout_seconds: u8,
    /// Whether subtle `1..8` quick-pick number badges are drawn on ring bubbles.
    #[serde(default, skip_serializing_if = "is_false")]
    pub show_number_badges: bool,
    /// Layout used when the foreground application has no override.
    #[serde(default)]
    pub default: ActionRingLayout,
    /// Complete layout overrides keyed by foreground application identifier.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub per_app: BTreeMap<String, ActionRingLayout>,
    /// Named nested sub-ring layouts reachable via [`Action::OpenSubRing`].
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub sub_rings: BTreeMap<String, ActionRingLayout>,
}

impl Default for ActionRingConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            haptics: true,
            size: ActionRingSize::default(),
            shortcut: None,
            activation_mode: ActionRingActivationMode::default(),
            hold_threshold_ms: DEFAULT_HOLD_THRESHOLD_MS,
            folder_dwell_ms: DEFAULT_FOLDER_DWELL_MS,
            opacity_percent: DEFAULT_RING_OPACITY_PERCENT,
            timeout_seconds: DEFAULT_RING_TIMEOUT_SECONDS,
            show_number_badges: false,
            default: ActionRingLayout::default(),
            per_app: BTreeMap::new(),
            sub_rings: BTreeMap::new(),
        }
    }
}

impl ActionRingConfig {
    /// Whether this value is exactly the implicit default and can be omitted
    /// from `config.toml`.
    #[must_use]
    pub fn is_default(&self) -> bool {
        self == &Self::default()
    }

    /// Clamped hold-to-choose threshold duration (`150..=1500 ms`).
    #[must_use]
    pub fn effective_hold_threshold(&self) -> Duration {
        Duration::from_millis(u64::from(
            self.hold_threshold_ms
                .clamp(MIN_HOLD_THRESHOLD_MS, MAX_HOLD_THRESHOLD_MS),
        ))
    }

    /// Clamped folder hover-dwell duration (`120..=800 ms`), or `None` when disabled (`0`).
    #[must_use]
    pub fn effective_folder_dwell(&self) -> Option<Duration> {
        if self.folder_dwell_ms == 0 {
            None
        } else {
            Some(Duration::from_millis(u64::from(
                self.folder_dwell_ms
                    .clamp(MIN_FOLDER_DWELL_MS, MAX_FOLDER_DWELL_MS),
            )))
        }
    }

    /// Clamped ring surface opacity percentage (`40..=100`).
    #[must_use]
    pub fn effective_opacity_percent(&self) -> u8 {
        self.opacity_percent
            .clamp(MIN_RING_OPACITY_PERCENT, MAX_RING_OPACITY_PERCENT)
    }

    /// Clamped auto-close display timeout (`3..=60 s`), or `None` when disabled (`0`).
    #[must_use]
    pub fn effective_timeout(&self) -> Option<Duration> {
        if self.timeout_seconds == 0 {
            None
        } else {
            Some(Duration::from_secs(u64::from(
                self.timeout_seconds
                    .clamp(MIN_RING_TIMEOUT_SECONDS, MAX_RING_TIMEOUT_SECONDS),
            )))
        }
    }

    /// Resolve the complete layout for the foreground application.
    ///
    /// `per_app` takes the same selectors as `per_app_bindings` and is matched
    /// the same way ([`overlay_for`]): the exact key, then on Windows the
    /// `exe:<filename>` fallback a versioned install path needs, then the
    /// `app:<alias>` key of the alias in `aliases` that lists the application.
    #[must_use]
    pub fn effective_layout(&self, aliases: &AppAliases, app_id: Option<&str>) -> ActionRingLayout {
        app_id
            .and_then(|app| overlay_for(&self.per_app, aliases, app))
            .cloned()
            .unwrap_or_else(|| self.default.clone())
    }

    /// The key of the `per_app` layout [`Self::effective_layout`] resolves
    /// `app` to, or `None` when the default layout applies.
    #[must_use]
    pub fn profile_for<'a>(&'a self, aliases: &AppAliases, app: &str) -> Option<&'a str> {
        profile_key_for(&self.per_app, aliases, app)
    }

    /// The complete layout saved under the profile key `key`, or the default
    /// layout when `key` is `None` or has none: what an editor that addresses
    /// `key` shows. Unlike [`Self::effective_layout`], no other key's layout
    /// stands in, because the first edit creates `key`'s layout from the
    /// default, and the editor must show the layout that edit changes.
    #[must_use]
    pub fn profile_layout(&self, key: Option<&str>) -> ActionRingLayout {
        key.and_then(|key| self.per_app.get(key))
            .cloned()
            .unwrap_or_else(|| self.default.clone())
    }

    /// Look up a named sub-ring layout by its identifier.
    #[must_use]
    pub fn sub_ring_layout(&self, id: &str) -> Option<&ActionRingLayout> {
        self.sub_rings.get(id)
    }

    /// Outgoing [`Action::OpenSubRing`] targets referenced by `layout`.
    fn outgoing_sub_rings(layout: &ActionRingLayout) -> Vec<&str> {
        layout
            .slots
            .values()
            .filter_map(|entry| match entry.action() {
                Action::OpenSubRing(sub_id) => Some(sub_id.as_str()),
                _ => None,
            })
            .collect()
    }

    /// Compute the maximum outgoing nested folder height below `sub_id`, or
    /// `None` if `sub_id`'s outgoing subgraph already contains a cycle.
    ///
    /// A leaf sub-ring with zero [`Action::OpenSubRing`] slots has height `0`.
    #[must_use]
    pub fn sub_ring_subtree_height(&self, sub_id: &str) -> Option<usize> {
        fn dfs<'a>(
            rings: &'a BTreeMap<String, ActionRingLayout>,
            node: &'a str,
            visiting: &mut BTreeSet<&'a str>,
        ) -> Option<usize> {
            let Some(layout) = rings.get(node) else {
                return Some(0);
            };
            if !visiting.insert(node) {
                return None;
            }
            let mut max_child = 0usize;
            for child in ActionRingConfig::outgoing_sub_rings(layout) {
                if rings.contains_key(child) {
                    let child_h = dfs(rings, child, visiting)?;
                    max_child = max_child.max(1 + child_h);
                }
            }
            visiting.remove(node);
            Some(max_child)
        }
        let mut visiting = BTreeSet::new();
        dfs(&self.sub_rings, sub_id, &mut visiting)
    }

    /// Whether `start` can reach `goal` through existing sub-ring links.
    fn sub_ring_reaches(&self, start: &str, goal: &str) -> bool {
        fn visit<'a>(
            rings: &'a BTreeMap<String, ActionRingLayout>,
            node: &'a str,
            goal: &str,
            seen: &mut BTreeSet<&'a str>,
        ) -> bool {
            if node == goal {
                return true;
            }
            if !seen.insert(node) {
                return false;
            }
            let Some(layout) = rings.get(node) else {
                return false;
            };
            ActionRingConfig::outgoing_sub_rings(layout)
                .into_iter()
                .any(|next| visit(rings, next, goal, seen))
        }
        let mut seen = BTreeSet::new();
        visit(&self.sub_rings, start, goal, &mut seen)
    }

    /// Maximum folder depth (`1..=MAX_SUB_RING_DEPTH`) at which `sub_id` is
    /// currently reachable from any root layout (`default` or `per_app`), or
    /// `1` if `sub_id` is not yet linked from a root ring.
    #[must_use]
    pub fn max_incoming_depth(&self, sub_id: &str) -> usize {
        fn longest_from<'a>(
            rings: &'a BTreeMap<String, ActionRingLayout>,
            current: &'a str,
            target: &str,
            depth: usize,
            path: &mut BTreeSet<&'a str>,
        ) -> Option<usize> {
            if current == target {
                return Some(depth);
            }
            if depth >= MAX_SUB_RING_DEPTH || !path.insert(current) {
                return None;
            }
            let mut best = None;
            if let Some(layout) = rings.get(current) {
                for next in ActionRingConfig::outgoing_sub_rings(layout) {
                    if let Some(found) = longest_from(rings, next, target, depth + 1, path) {
                        best = Some(best.map_or(found, |prev: usize| prev.max(found)));
                    }
                }
            }
            path.remove(current);
            best
        }

        let mut best: Option<usize> = None;
        for root in std::iter::once(&self.default).chain(self.per_app.values()) {
            for first in Self::outgoing_sub_rings(root) {
                let mut path = BTreeSet::new();
                if let Some(found) = longest_from(&self.sub_rings, first, sub_id, 1, &mut path) {
                    best = Some(best.map_or(found, |prev| prev.max(found)));
                }
            }
        }
        if let Some(depth) = best {
            return depth;
        }

        // Unlinked from root so far: check any incoming sub-ring chain (`X -> sub_id`).
        let mut chain_best = 1usize;
        for start in self.sub_rings.keys() {
            if start != sub_id {
                let mut path = BTreeSet::new();
                if let Some(found) =
                    longest_from(&self.sub_rings, start.as_str(), sub_id, 1, &mut path)
                {
                    chain_best = chain_best.max(found);
                }
            }
        }
        chain_best
    }

    /// Whether linking `Action::OpenSubRing(target_sub_ring)` inside
    /// `from_sub_ring` (`None` = root/per-app ring, `Some(parent)` = inside
    /// `parent` sub-ring) preserves an acyclic graph of depth `<= 3`.
    #[must_use]
    pub fn can_link_sub_ring(&self, from_sub_ring: Option<&str>, target_sub_ring: &str) -> bool {
        let target = target_sub_ring.trim();
        if target.is_empty() || !self.sub_rings.contains_key(target) {
            return false;
        }
        let Some(target_height) = self.sub_ring_subtree_height(target) else {
            return false;
        };
        match from_sub_ring {
            None => target_height < MAX_SUB_RING_DEPTH,
            Some(parent) => {
                if parent == target || self.sub_ring_reaches(target, parent) {
                    return false;
                }
                let parent_depth = self.max_incoming_depth(parent);
                parent_depth + 1 + target_height <= MAX_SUB_RING_DEPTH
            }
        }
    }

    /// Collect all sub-ring identifiers transitively reachable from `layout`
    /// (up to [`MAX_SUB_RING_DEPTH`]), used when exporting single-app profile bundles.
    #[must_use]
    pub fn reachable_sub_rings_from(&self, layout: &ActionRingLayout) -> BTreeSet<String> {
        let mut collected = BTreeSet::new();
        let mut frontier: Vec<(&str, usize)> = Self::outgoing_sub_rings(layout)
            .into_iter()
            .map(|id| (id, 1))
            .collect();
        while let Some((sub_id, depth)) = frontier.pop() {
            if depth > MAX_SUB_RING_DEPTH || !self.sub_rings.contains_key(sub_id) {
                continue;
            }
            if collected.insert(sub_id.to_owned())
                && depth < MAX_SUB_RING_DEPTH
                && let Some(sub_layout) = self.sub_rings.get(sub_id)
            {
                for next in Self::outgoing_sub_rings(sub_layout) {
                    frontier.push((next, depth + 1));
                }
            }
        }
        collected
    }

    /// Prune any hand-edited cyclic or over-deep (`> 3`) [`Action::OpenSubRing`]
    /// edges so neither the editor nor runtime navigation can ever loop.
    pub fn sanitize_sub_ring_graph(&mut self) {
        // First drop self-references and cycles inside `sub_rings`.
        let sub_ids: Vec<String> = self.sub_rings.keys().cloned().collect();
        for sub_id in &sub_ids {
            let mut visited = BTreeSet::from([sub_id.clone()]);
            let bad_slots: Vec<ActionRingSlot> = self
                .sub_rings
                .get(sub_id)
                .map(|layout| {
                    layout
                        .slots
                        .iter()
                        .filter_map(|(&slot, entry)| match entry.action() {
                            Action::OpenSubRing(target) => {
                                if target == sub_id || self.sub_ring_reaches(target, sub_id) {
                                    Some(slot)
                                } else {
                                    let _ = visited.insert(target.clone());
                                    None
                                }
                            }
                            _ => None,
                        })
                        .collect()
                })
                .unwrap_or_default();
            if let Some(layout) = self.sub_rings.get_mut(sub_id) {
                for slot in bad_slots {
                    layout.slots.remove(&slot);
                }
            }
        }

        // Next enforce `MAX_SUB_RING_DEPTH` (`<= 3`) across all root -> sub-ring paths.
        for sub_id in &sub_ids {
            let parent_depth = self.max_incoming_depth(sub_id);
            let over_deep_slots: Vec<ActionRingSlot> = self
                .sub_rings
                .get(sub_id)
                .map(|layout| {
                    layout
                        .slots
                        .iter()
                        .filter_map(|(&slot, entry)| match entry.action() {
                            Action::OpenSubRing(target) => {
                                let child_h = self.sub_ring_subtree_height(target).unwrap_or(0);
                                (parent_depth + 1 + child_h > MAX_SUB_RING_DEPTH).then_some(slot)
                            }
                            _ => None,
                        })
                        .collect()
                })
                .unwrap_or_default();
            if let Some(layout) = self.sub_rings.get_mut(sub_id) {
                for slot in over_deep_slots {
                    layout.slots.remove(&slot);
                }
            }
        }
    }
}

const fn default_true() -> bool {
    true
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
fn is_default_activation_mode(mode: &ActionRingActivationMode) -> bool {
    *mode == ActionRingActivationMode::default()
}

const fn default_hold_threshold_ms() -> u16 {
    DEFAULT_HOLD_THRESHOLD_MS
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires a reference predicate"
)]
const fn is_default_hold_threshold_ms(ms: &u16) -> bool {
    *ms == DEFAULT_HOLD_THRESHOLD_MS
}

const fn default_folder_dwell_ms() -> u16 {
    DEFAULT_FOLDER_DWELL_MS
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires a reference predicate"
)]
const fn is_default_folder_dwell_ms(ms: &u16) -> bool {
    *ms == DEFAULT_FOLDER_DWELL_MS
}

const fn default_opacity_percent() -> u8 {
    DEFAULT_RING_OPACITY_PERCENT
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires a reference predicate"
)]
const fn is_default_opacity_percent(pct: &u8) -> bool {
    *pct == DEFAULT_RING_OPACITY_PERCENT
}

const fn default_timeout_seconds() -> u8 {
    DEFAULT_RING_TIMEOUT_SECONDS
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires a reference predicate"
)]
const fn is_default_timeout_seconds(secs: &u8) -> bool {
    *secs == DEFAULT_RING_TIMEOUT_SECONDS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_layout_populates_every_position() {
        let layout = ActionRingLayout::default();
        assert_eq!(layout.slots.len(), ActionRingSlot::ALL.len());
        assert!(
            ActionRingSlot::ALL
                .iter()
                .all(|slot| layout.slots.contains_key(slot))
        );
    }

    #[test]
    fn each_slot_owns_the_sector_around_its_own_direction() {
        for slot in ActionRingSlot::ALL {
            let (x, y) = slot.unit_offset();
            assert_eq!(ActionRingSlot::toward(x, y), slot);
        }
        // Sector edges sit 22.5° either side of a slot, with Y pointing down.
        let at = |degrees: f32| {
            let radians = degrees.to_radians();
            ActionRingSlot::toward(radians.cos(), radians.sin())
        };
        assert_eq!(at(22.0), ActionRingSlot::Right);
        assert_eq!(at(23.0), ActionRingSlot::BottomRight);
        assert_eq!(at(-22.0), ActionRingSlot::Right);
        assert_eq!(at(-23.0), ActionRingSlot::TopRight);
        // Either side of the wrap from +180° to -180°.
        assert_eq!(at(179.0), ActionRingSlot::Left);
        assert_eq!(at(-179.0), ActionRingSlot::Left);
        assert_eq!(at(-158.0), ActionRingSlot::Left);
        assert_eq!(at(-157.0), ActionRingSlot::TopLeft);
    }

    #[test]
    fn ring_size_is_a_snake_case_key_that_defaults_to_medium() {
        let config: ActionRingConfig =
            toml::from_str("size = \"large\"").expect("could not parse ring size");
        assert_eq!(config.size, ActionRingSize::Large);
        let config: ActionRingConfig = toml::from_str("").expect("could not parse empty ring");
        assert_eq!(config.size, ActionRingSize::Medium);
    }

    #[test]
    fn invalid_ring_actions_are_rejected() {
        assert_eq!(
            RingAction::new(Action::None),
            Err(RingActionError::EmptyAction)
        );
        assert_eq!(
            RingAction::new(Action::ShowActionsRing),
            Err(RingActionError::RecursiveTrigger)
        );
    }

    #[test]
    fn ring_action_serializes_like_the_wrapped_action() {
        #[derive(Serialize)]
        struct Wrapper {
            action: RingAction,
        }

        let action = RingAction::new(Action::Copy).expect("copy must be a valid ring action");
        let encoded =
            toml::to_string(&Wrapper { action }).expect("could not serialize ring action");
        assert_eq!(encoded, "action = \"Copy\"\n");
    }

    #[test]
    fn custom_labels_roundtrip_and_survive_action_replacement() {
        let mut layout: ActionRingLayout = toml::from_str(
            r#"
            [slots]
            Top = { action = "Copy", label = "Copy Invoice" }
            "#,
        )
        .expect("could not deserialize labelled layout");
        assert_eq!(
            layout.slots[&ActionRingSlot::Top].custom_label(),
            Some("Copy Invoice")
        );

        let encoded = toml::to_string(&layout).expect("could not serialize labelled layout");
        let decoded = toml::from_str::<ActionRingLayout>(&encoded)
            .expect("could not deserialize labelled layout");
        assert_eq!(decoded, layout);

        // Like icons, a label sticks to its slot when the action is replaced.
        layout.set_action(
            ActionRingSlot::Top,
            Some(RingAction::new(Action::Paste).expect("paste must be a valid ring action")),
        );
        assert_eq!(
            layout.slots[&ActionRingSlot::Top].custom_label(),
            Some("Copy Invoice")
        );
    }

    #[test]
    fn unlabelled_entries_serialize_without_a_label_key() {
        let layout = ActionRingLayout::default();
        let encoded = toml::to_string(&layout).expect("could not serialize ring layout");
        assert!(!encoded.contains("label"));
    }

    #[test]
    fn clearing_a_slot_cannot_leave_an_orphan_icon() {
        let mut layout = ActionRingLayout::default();
        layout.set_icon(ActionRingSlot::Top, Some(ActionRingIcon::Keyboard));
        layout.set_action(ActionRingSlot::Top, None);
        assert!(!layout.slots.contains_key(&ActionRingSlot::Top));
    }

    #[test]
    fn custom_icons_roundtrip_without_changing_slot_actions() {
        let mut layout = ActionRingLayout::default();
        layout.set_icon(ActionRingSlot::Top, Some(ActionRingIcon::Keyboard));
        let encoded = toml::to_string(&layout).expect("could not serialize ring layout");
        let decoded = toml::from_str::<ActionRingLayout>(&encoded)
            .expect("could not deserialize ring layout");
        assert_eq!(decoded, layout);
        assert_eq!(decoded.slots[&ActionRingSlot::Top].action(), &Action::Cut);
        assert_eq!(
            decoded.slots[&ActionRingSlot::Top].custom_icon(),
            Some(ActionRingIcon::Keyboard)
        );
    }

    #[test]
    fn documented_inline_slots_deserialize() {
        let layout = toml::from_str::<ActionRingLayout>(
            r#"
[slots]
Top = { action = "Copy", icon = "Keyboard" }
Bottom = { action = { CustomShortcut = "Cmd+Shift+P" } }
"#,
        )
        .expect("documented ring layout failed");
        assert_eq!(layout.slots[&ActionRingSlot::Top].action(), &Action::Copy);
        assert_eq!(
            layout.slots[&ActionRingSlot::Top].custom_icon(),
            Some(ActionRingIcon::Keyboard)
        );
        assert!(matches!(
            layout.slots[&ActionRingSlot::Bottom].action(),
            Action::CustomShortcut(_)
        ));
    }

    #[test]
    fn recursive_action_fails_deserialization() {
        // A bare `"ShowActionsRing"` is not a TOML document, so the slot has to
        // be deserialized the way config.toml stores it - otherwise the parse
        // fails on syntax and never reaches the recursion guard.
        let error = match toml::from_str::<ActionRingEntry>("action = \"ShowActionsRing\"") {
            Ok(entry) => panic!("a ring slot must not recursively open the ring, got {entry:?}"),
            Err(error) => error,
        };
        assert!(
            error
                .to_string()
                .contains(&RingActionError::RecursiveTrigger.to_string()),
            "expected the recursion guard to reject the slot, got: {error}"
        );
    }

    #[test]
    fn app_layout_replaces_the_default_layout() {
        let mut config = ActionRingConfig::default();
        let safari = ActionRingLayout {
            slots: BTreeMap::from([(
                ActionRingSlot::Top,
                ActionRingEntry::new(
                    RingAction::new(Action::NewTab).expect("new tab must be a valid ring action"),
                ),
            )]),
        };
        config
            .per_app
            .insert("com.apple.Safari".to_string(), safari.clone());

        let aliases = AppAliases::default();
        assert_eq!(
            config.effective_layout(&aliases, Some("com.apple.Safari")),
            safari
        );
        assert_eq!(
            config.effective_layout(&aliases, Some("other")),
            config.default
        );
        assert_eq!(
            config.profile_for(&aliases, "com.apple.Safari"),
            Some("com.apple.Safari")
        );
        assert_eq!(config.profile_for(&aliases, "other"), None);
    }

    #[test]
    fn a_ring_layout_keyed_by_executable_survives_a_versioned_install_path() {
        let mut config = ActionRingConfig::default();
        let sharex = ActionRingLayout {
            slots: BTreeMap::from([(
                ActionRingSlot::Top,
                ActionRingEntry::new(
                    RingAction::new(Action::Copy).expect("copy must be a valid ring action"),
                ),
            )]),
        };
        config
            .per_app
            .insert("exe:sharex.exe".to_string(), sharex.clone());

        // The same selector `per_app_bindings` honours: a Store app's path
        // changes with every update, its executable name does not.
        let aliases = AppAliases::default();
        assert_eq!(
            config.effective_layout(
                &aliases,
                Some(r"c:\program files\windowsapps\sharex_17.1_x64\sharex.exe")
            ),
            sharex
        );
        assert_eq!(
            config.effective_layout(&aliases, Some("com.getsharex.exe")),
            config.default,
            "a bundle id is never reinterpreted as an executable"
        );
    }

    #[test]
    fn an_editor_sees_only_the_layout_saved_under_its_key() {
        #[derive(Deserialize)]
        struct Apps {
            apps: AppAliases,
        }
        let Apps { apps } = toml::from_str(concat!(
            "[apps.sharex]\n",
            "macos = \"sharex-id\"\nlinux = \"sharex-id\"\nwindows = \"sharex-id\"\n",
        ))
        .expect("alias table");
        let top = |action| ActionRingLayout {
            slots: BTreeMap::from([(
                ActionRingSlot::Top,
                ActionRingEntry::new(RingAction::new(action).expect("a valid ring action")),
            )]),
        };
        let (copy, paste) = (top(Action::Copy), top(Action::Paste));
        let mut config = ActionRingConfig::default();
        config
            .per_app
            .insert("exe:sharex.exe".to_string(), copy.clone());
        config
            .per_app
            .insert("app:sharex".to_string(), paste.clone());
        let path = r"c:\tools\sharex.exe";

        // The application in front takes another key's layout when its own
        // key has none ...
        assert_eq!(config.effective_layout(&apps, Some(path)), copy);
        assert_eq!(config.effective_layout(&apps, Some("sharex-id")), paste);
        // ... but an editor shows what its first edit would start from.
        assert_eq!(config.profile_layout(Some(path)), config.default);
        assert_eq!(config.profile_layout(Some("sharex-id")), config.default);
        assert_eq!(config.profile_layout(Some("exe:sharex.exe")), copy);
        assert_eq!(config.profile_layout(Some("app:sharex")), paste);
        assert_eq!(config.profile_layout(None), config.default);
    }

    #[test]
    fn sub_rings_and_custom_icon_paths_roundtrip_and_validate() {
        assert_eq!(
            RingAction::new(Action::OpenSubRing("   ".into())),
            Err(RingActionError::EmptySubRingId)
        );
        let open_media =
            RingAction::new(Action::OpenSubRing("media".into())).expect("valid sub-ring action");
        let mut main = ActionRingLayout::default();
        main.set_action(ActionRingSlot::Top, Some(open_media));
        main.set_custom_icon_path(ActionRingSlot::Top, Some("C:/icons/media.svg".into()));

        let mut config = ActionRingConfig {
            default: main,
            ..ActionRingConfig::default()
        };
        let mut media_ring = ActionRingLayout {
            slots: BTreeMap::new(),
        };
        media_ring.set_action(
            ActionRingSlot::Right,
            Some(RingAction::new(Action::PlayPause).expect("valid action")),
        );
        config.sub_rings.insert("media".into(), media_ring.clone());

        let encoded = toml::to_string(&config).expect("serialize ring config");
        let decoded: ActionRingConfig = toml::from_str(&encoded).expect("deserialize ring config");
        assert_eq!(decoded, config);
        assert_eq!(decoded.sub_ring_layout("media"), Some(&media_ring));
        assert_eq!(
            decoded.default.slots[&ActionRingSlot::Top].custom_icon_path(),
            Some("C:/icons/media.svg")
        );
    }

    #[test]
    fn two_way_adjusters_accents_keep_open_and_slot_swapping_roundtrip() {
        let mut layout = ActionRingLayout::default();
        layout.set_action(
            ActionRingSlot::Right,
            Some(RingAction::new(Action::MuteVolume).expect("valid mute")),
        );
        layout.set_adjust(
            ActionRingSlot::Right,
            Some(RingAdjustSpec::SystemVolume),
        );
        layout.set_keep_open(ActionRingSlot::Right, true);
        layout.set_accent(ActionRingSlot::Right, Some(RingSlotAccent::Teal));

        let custom_pair = RingAdjustSpec::CustomPair {
            decrement: Box::new(RingAction::new(Action::Undo).expect("undo")),
            increment: Box::new(RingAction::new(Action::Redo).expect("redo")),
        };
        layout.set_adjust(ActionRingSlot::Left, Some(custom_pair.clone()));

        let encoded = toml::to_string(&layout).expect("serialize layout");
        let decoded: ActionRingLayout = toml::from_str(&encoded).expect("deserialize layout");
        assert_eq!(decoded, layout);
        assert_eq!(
            decoded.slots[&ActionRingSlot::Right].adjust(),
            Some(&RingAdjustSpec::SystemVolume)
        );
        assert!(decoded.slots[&ActionRingSlot::Right].keep_open());
        assert_eq!(
            decoded.slots[&ActionRingSlot::Right].accent(),
            Some(RingSlotAccent::Teal)
        );
        assert_eq!(
            decoded.slots[&ActionRingSlot::Left].adjust(),
            Some(&custom_pair)
        );

        let mut swapped = decoded.clone();
        swapped.set_action(ActionRingSlot::Bottom, None);
        swapped.swap_slots(ActionRingSlot::Right, ActionRingSlot::Bottom);
        assert!(!swapped.slots.contains_key(&ActionRingSlot::Right));
        assert_eq!(
            swapped.slots[&ActionRingSlot::Bottom].adjust(),
            Some(&RingAdjustSpec::SystemVolume)
        );
    }

    #[test]
    fn three_level_sub_ring_graph_allows_depth_three_and_blocks_cycles_and_depth_four() {
        let mut config = ActionRingConfig::default();
        for id in ["level1", "level2", "level3", "level4"] {
            let mut sub = ActionRingLayout::empty();
            sub.set_action(
                ActionRingSlot::Right,
                Some(RingAction::new(Action::Copy).expect("copy")),
            );
            config.sub_rings.insert(id.to_owned(), sub);
        }

        // Root -> level1 (depth 1) -> level2 (depth 2) -> level3 (depth 3) is allowed.
        assert!(config.can_link_sub_ring(None, "level1"));
        config.default.set_action(
            ActionRingSlot::Top,
            Some(RingAction::new(Action::OpenSubRing("level1".into())).expect("l1")),
        );
        assert!(config.can_link_sub_ring(Some("level1"), "level2"));
        config
            .sub_rings
            .get_mut("level1")
            .expect("l1")
            .set_action(
                ActionRingSlot::Top,
                Some(RingAction::new(Action::OpenSubRing("level2".into())).expect("l2")),
            );
        assert!(config.can_link_sub_ring(Some("level2"), "level3"));
        config
            .sub_rings
            .get_mut("level2")
            .expect("l2")
            .set_action(
                ActionRingSlot::Top,
                Some(RingAction::new(Action::OpenSubRing("level3".into())).expect("l3")),
            );

        // Cycles (`level3 -> level1`, `level2 -> level2`) and depth 4 (`level3 -> level4`) are blocked.
        assert!(!config.can_link_sub_ring(Some("level3"), "level1"));
        assert!(!config.can_link_sub_ring(Some("level2"), "level2"));
        assert!(!config.can_link_sub_ring(Some("level3"), "level4"));
        assert_eq!(
            config.reachable_sub_rings_from(&config.default),
            BTreeSet::from(["level1".into(), "level2".into(), "level3".into()])
        );
    }
}
