//! Customizable system tray menu layout, hover tooltip, and left-click behavior.

use serde::{Deserialize, Serialize};

use crate::binding::KeyCombo;

const fn default_true() -> bool {
    true
}

/// Action triggered when the user left-clicks the notification-area tray icon.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrayLeftClickAction {
    /// Focus or open the main FluentLogi window.
    #[default]
    ShowApp,
    /// Open the Fluent 2 tray popup menu.
    OpenTrayMenu,
    /// Open the Actions Ring overlay at the cursor position.
    ShowActionsRing,
    /// Toggle smooth scrolling immediately between Selective and Off.
    ToggleSmoothScrolling,
    /// Open the Settings window.
    OpenSettings,
}

impl TrayLeftClickAction {
    /// All left-click actions in Settings presentation order.
    pub const ALL: [Self; 5] = [
        Self::ShowApp,
        Self::OpenTrayMenu,
        Self::ShowActionsRing,
        Self::ToggleSmoothScrolling,
        Self::OpenSettings,
    ];
}

/// One configurable entry inside the system tray menu.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TrayMenuItemKind {
    /// Dynamic list of currently connected Logitech devices (with DPI & wheel submenus).
    ConnectedDevices,
    /// Dynamic list of all paired devices (connected and offline).
    AllDevices,
    /// Global smooth-scrolling toggle (`Selective` <-> `Off`) preserving app rules.
    ToggleSmoothScrolling,
    /// Global momentum-scrolling toggle (`On` <-> `Off`).
    ToggleMomentumScrolling,
    /// Cycle DPI preset on the active connected mouse.
    CycleDpi,
    /// Toggle SmartShift wheel mode (`Ratchet` <-> `Free spin`) on the active mouse.
    ToggleSmartShift,
    /// Display the active foreground application profile and jump to its editor.
    ActiveProfile,
    /// Display Logitech Flow status and open Flow settings.
    FlowStatus,
    /// Open the Add Device pairing dialog (Bolt, Unifying, Bluetooth).
    AddDevice,
    /// Show or foreground the main FluentLogi window.
    ShowApp,
    /// Open the Settings window.
    OpenSettings,
    /// Open Settings directly on the Status popups page.
    OpenPopupsSettings,
    /// Open Settings directly on the Tray menu customization page.
    CustomizeTrayMenu,
    /// Run a manual update check and open Settings -> Updates.
    CheckForUpdates,
    /// Reload `config.toml` on the running background agent.
    ReloadConfig,
    /// Launch a custom application, file, URL, or shell command.
    CustomCommand {
        /// Menu label shown in the tray popup.
        label: String,
        /// Target URL, executable path, or shell command.
        target: String,
    },
    /// Send a custom keyboard shortcut chord right from the tray menu.
    CustomShortcut {
        /// Menu label shown in the tray popup.
        label: String,
        /// Keyboard chord injected when clicked.
        chord: KeyCombo,
    },
    /// Non-interactive muted caption header grouping subsequent entries.
    SectionLabel {
        /// Section heading text.
        text: String,
    },
    /// Horizontal Fluent 2 divider line.
    Separator,
    /// Quit FluentLogi and its background agent.
    Quit,
    /// Toggle system microphone mute state.
    MicMuteToggle,
    /// Open the Actions Ring overlay at the current pointer position.
    ShowActionsRing,
    /// Contextual one-click update action (rendered only while an update is available).
    InstallUpdate,
}

impl TrayMenuItemKind {
    /// Standard catalog items offered as 1-click additions in the tray customizer.
    pub const CATALOG: &'static [Self] = &[
        Self::ConnectedDevices,
        Self::AllDevices,
        Self::ShowActionsRing,
        Self::ToggleSmoothScrolling,
        Self::ToggleMomentumScrolling,
        Self::CycleDpi,
        Self::ToggleSmartShift,
        Self::MicMuteToggle,
        Self::ActiveProfile,
        Self::FlowStatus,
        Self::AddDevice,
        Self::ShowApp,
        Self::OpenSettings,
        Self::OpenPopupsSettings,
        Self::CustomizeTrayMenu,
        Self::InstallUpdate,
        Self::CheckForUpdates,
        Self::ReloadConfig,
        Self::Quit,
    ];

    /// Alias for [`Self::CATALOG`] covering all parameterless built-in tray items.
    pub const ALL: &'static [Self] = Self::CATALOG;

    /// English fallback label for this tray menu item.
    #[must_use]
    pub fn default_label(&self) -> &str {
        match self {
            Self::ConnectedDevices => "Connected devices",
            Self::AllDevices => "All paired devices",
            Self::ShowActionsRing => "Open Actions Ring",
            Self::ToggleSmoothScrolling => "Smooth scrolling",
            Self::ToggleMomentumScrolling => "Momentum scrolling",
            Self::CycleDpi => "Cycle DPI preset",
            Self::ToggleSmartShift => "Toggle wheel mode",
            Self::MicMuteToggle => "Microphone mute",
            Self::ActiveProfile => "Active app profile",
            Self::FlowStatus => "Logitech Flow",
            Self::AddDevice => "Add device",
            Self::ShowApp => "Show FluentLogi",
            Self::OpenSettings => "Settings",
            Self::OpenPopupsSettings => "Status popups",
            Self::CustomizeTrayMenu => "Customize tray menu",
            Self::InstallUpdate => "Install available update",
            Self::CheckForUpdates => "Check for updates",
            Self::ReloadConfig => "Reload configuration",
            Self::CustomCommand { label, .. } | Self::CustomShortcut { label, .. } => label,
            Self::SectionLabel { text } => text,
            Self::Separator => "Separator",
            Self::Quit => "Quit FluentLogi",
        }
    }
}

/// One ordered row in [`TrayMenuConfig::items`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrayMenuEntry {
    /// Whether the entry is currently visible in the tray popup.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Concrete item type and optional parameters.
    #[serde(flatten)]
    pub item: TrayMenuItemKind,
}

impl TrayMenuEntry {
    /// Construct a new enabled tray menu entry.
    #[must_use]
    pub const fn new(item: TrayMenuItemKind) -> Self {
        Self {
            enabled: true,
            item,
        }
    }
}

/// One configurable line or dynamic block inside the system tray hover tooltip.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TrayTooltipItemKind {
    /// Application title header (`FluentLogi`).
    AppHeader,
    /// Connected Logitech devices with optional battery, link, DPI, and wheel details.
    ConnectedDevices,
    /// Dedicated battery status summary across connected battery-powered devices.
    BatterySummary,
    /// Offline paired devices (including last known battery when enabled).
    OfflineDevices,
    /// Global smooth-scrolling status (`On` / `Off`).
    SmoothScrollStatus,
    /// Global momentum-scrolling status (`On` / `Off`).
    MomentumStatus,
    /// Active foreground application profile name.
    ActiveAppProfile,
    /// System microphone mute status (`Muted` / `Active`).
    MicMuteStatus,
    /// Logitech Flow status and connected peer summary.
    FlowStatus,
    /// User-defined custom text line.
    CustomText {
        /// Custom line displayed verbatim in the hover tooltip.
        text: String,
    },
}

impl TrayTooltipItemKind {
    /// Built-in parameterless tooltip items offered as 1-click catalog buttons.
    pub const CATALOG: &'static [Self] = &[
        Self::AppHeader,
        Self::ConnectedDevices,
        Self::BatterySummary,
        Self::OfflineDevices,
        Self::SmoothScrollStatus,
        Self::MomentumStatus,
        Self::ActiveAppProfile,
        Self::MicMuteStatus,
        Self::FlowStatus,
    ];

    /// English fallback label for this tooltip line kind.
    #[must_use]
    pub fn default_label(&self) -> &str {
        match self {
            Self::AppHeader => "App title (FluentLogi)",
            Self::ConnectedDevices => "Connected devices",
            Self::BatterySummary => "Battery status summary",
            Self::OfflineDevices => "Offline devices",
            Self::SmoothScrollStatus => "Smooth scrolling status",
            Self::MomentumStatus => "Momentum scrolling status",
            Self::ActiveAppProfile => "Active app profile",
            Self::MicMuteStatus => "Microphone mute status",
            Self::FlowStatus => "Logitech Flow status",
            Self::CustomText { text } => text,
        }
    }
}

/// One ordered entry in [`TrayTooltipConfig::items`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrayTooltipEntry {
    /// Whether this tooltip line is active when building the hover text.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Concrete tooltip line kind and optional parameters.
    #[serde(flatten)]
    pub item: TrayTooltipItemKind,
}

impl TrayTooltipEntry {
    /// Construct a new enabled tooltip entry.
    #[must_use]
    pub const fn new(item: TrayTooltipItemKind) -> Self {
        Self {
            enabled: true,
            item,
        }
    }
}

/// User-personalized mouseover tooltip configuration persisted under
/// `[app_settings.tray_menu.tooltip]`.
#[expect(
    clippy::struct_excessive_bools,
    reason = "TrayTooltipConfig stores independent user detail toggles for connected-device hover lines"
)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TrayTooltipConfig {
    /// Include battery percentage and charging status on device lines.
    pub show_battery: bool,
    /// Include transport type (Bolt, Unifying, Lightspeed, Bluetooth, USB) on device lines.
    pub show_connection: bool,
    /// Include active mouse DPI on connected mouse lines.
    pub show_dpi: bool,
    /// Include active SmartShift wheel mode on connected mouse lines.
    pub show_wheel_mode: bool,
    /// Abbreviate transport names so more lines fit within the Win32 tooltip character budget.
    pub compact: bool,
    /// Ordered lines rendered top-to-bottom on tray icon mouseover.
    pub items: Vec<TrayTooltipEntry>,
}

impl Default for TrayTooltipConfig {
    fn default() -> Self {
        Self {
            show_battery: true,
            show_connection: true,
            show_dpi: true,
            show_wheel_mode: false,
            compact: true,
            items: vec![
                TrayTooltipEntry::new(TrayTooltipItemKind::AppHeader),
                TrayTooltipEntry::new(TrayTooltipItemKind::ConnectedDevices),
                TrayTooltipEntry::new(TrayTooltipItemKind::SmoothScrollStatus),
            ],
        }
    }
}

impl TrayTooltipConfig {
    /// Maximum UTF-16 code units Win32 `NOTIFYICONDATAW.szTip` can display (128 minus NUL).
    pub const MAX_UTF16_UNITS: usize = 127;

    /// Whether this tooltip configuration equals [`Self::default`].
    #[must_use]
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// Move item at `index` one slot upward, returning the new index if moved.
    pub fn move_up(&mut self, index: usize) -> Option<usize> {
        if index == 0 || index >= self.items.len() {
            return None;
        }
        self.items.swap(index - 1, index);
        Some(index - 1)
    }

    /// Move item at `index` one slot downward, returning the new index if moved.
    pub fn move_down(&mut self, index: usize) -> Option<usize> {
        if index + 1 >= self.items.len() {
            return None;
        }
        self.items.swap(index, index + 1);
        Some(index + 1)
    }

    /// Insert `entry` directly after `after_index`, or at the end when `None`.
    pub fn insert_after(&mut self, after_index: Option<usize>, entry: TrayTooltipEntry) -> usize {
        let pos = match after_index {
            Some(ix) if ix < self.items.len() => ix + 1,
            _ => self.items.len(),
        };
        self.items.insert(pos, entry);
        pos
    }

    /// Remove the item at `index` if present.
    pub fn remove_at(&mut self, index: usize) -> bool {
        if index >= self.items.len() {
            return false;
        }
        self.items.remove(index);
        true
    }

    /// Toggle whether the item at `index` is enabled.
    pub fn set_enabled(&mut self, index: usize, enabled: bool) -> bool {
        let Some(row) = self.items.get_mut(index) else {
            return false;
        };
        if row.enabled == enabled {
            return false;
        }
        row.enabled = enabled;
        true
    }
}

/// User-personalized tray icon, hover tooltip, and menu structure persisted under
/// `[app_settings.tray_menu]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TrayMenuConfig {
    /// Action executed on left-clicking the notification-area icon.
    pub left_click: TrayLeftClickAction,
    /// Personalized mouseover tooltip lines and per-device detail flags.
    #[serde(default, skip_serializing_if = "TrayTooltipConfig::is_default")]
    pub tooltip: TrayTooltipConfig,
    /// Ordered entries displayed in the tray popup menu.
    pub items: Vec<TrayMenuEntry>,
}

impl Default for TrayMenuConfig {
    fn default() -> Self {
        Self {
            left_click: TrayLeftClickAction::ShowApp,
            tooltip: TrayTooltipConfig::default(),
            items: vec![
                TrayMenuEntry::new(TrayMenuItemKind::ConnectedDevices),
                TrayMenuEntry::new(TrayMenuItemKind::Separator),
                TrayMenuEntry::new(TrayMenuItemKind::ToggleSmoothScrolling),
                TrayMenuEntry::new(TrayMenuItemKind::Separator),
                TrayMenuEntry::new(TrayMenuItemKind::ShowApp),
                TrayMenuEntry::new(TrayMenuItemKind::OpenSettings),
                TrayMenuEntry::new(TrayMenuItemKind::CustomizeTrayMenu),
                TrayMenuEntry::new(TrayMenuItemKind::Separator),
                TrayMenuEntry::new(TrayMenuItemKind::Quit),
            ],
        }
    }
}

impl TrayMenuConfig {
    /// Whether this configuration equals [`Self::default`].
    #[must_use]
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// Move item at `index` one slot upward, returning the new index if moved.
    pub fn move_up(&mut self, index: usize) -> Option<usize> {
        if index == 0 || index >= self.items.len() {
            return None;
        }
        self.items.swap(index - 1, index);
        Some(index - 1)
    }

    /// Move item at `index` one slot downward, returning the new index if moved.
    pub fn move_down(&mut self, index: usize) -> Option<usize> {
        if index + 1 >= self.items.len() {
            return None;
        }
        self.items.swap(index, index + 1);
        Some(index + 1)
    }

    /// Insert `entry` directly after `after_index`, or before `Quit` when `None`.
    pub fn insert_after(&mut self, after_index: Option<usize>, entry: TrayMenuEntry) -> usize {
        let pos = match after_index {
            Some(ix) if ix < self.items.len() => ix + 1,
            _ => self
                .items
                .iter()
                .rposition(|row| matches!(row.item, TrayMenuItemKind::Quit))
                .unwrap_or(self.items.len()),
        };
        self.items.insert(pos, entry);
        pos
    }

    /// Remove the item at `index` if present.
    pub fn remove_at(&mut self, index: usize) -> bool {
        if index >= self.items.len() {
            return false;
        }
        self.items.remove(index);
        true
    }

    /// Toggle whether the item at `index` is enabled.
    pub fn set_enabled(&mut self, index: usize, enabled: bool) -> bool {
        let Some(row) = self.items.get_mut(index) else {
            return false;
        };
        if row.enabled == enabled {
            return false;
        }
        row.enabled = enabled;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_tray_menu_contains_global_smooth_scroll_toggle_and_roundtrips_toml() {
        let cfg = TrayMenuConfig::default();
        assert!(cfg.is_default());
        assert!(
            cfg.items
                .iter()
                .any(|e| matches!(e.item, TrayMenuItemKind::ToggleSmoothScrolling))
        );
        let serialized = toml::to_string(&cfg).expect("tray menu serializes");
        let parsed: TrayMenuConfig = toml::from_str(&serialized).expect("tray menu parses");
        assert_eq!(parsed, cfg);
    }

    #[test]
    fn tray_menu_reorder_insert_and_remove_work_deterministically() {
        let mut cfg = TrayMenuConfig::default();
        let initial_len = cfg.items.len();
        let inserted = cfg.insert_after(Some(0), TrayMenuEntry::new(TrayMenuItemKind::CycleDpi));
        assert_eq!(inserted, 1);
        assert_eq!(cfg.items.len(), initial_len + 1);
        assert_eq!(cfg.move_up(1), Some(0));
        assert!(matches!(cfg.items[0].item, TrayMenuItemKind::CycleDpi));
        assert_eq!(cfg.move_down(0), Some(1));
        assert!(cfg.set_enabled(1, false));
        assert!(!cfg.items[1].enabled);
        assert!(cfg.remove_at(1));
        assert_eq!(cfg.items.len(), initial_len);
    }

    #[test]
    fn tray_tooltip_defaults_roundtrip_and_missing_toml_table_loads_defaults() {
        let legacy_toml = r#"
left_click = "show_app"
items = [{ kind = "show_app" }, { kind = "quit" }]
"#;
        let parsed_legacy: TrayMenuConfig =
            toml::from_str(legacy_toml).expect("legacy tray_menu without tooltip parses");
        assert!(parsed_legacy.tooltip.is_default());

        let mut cfg = TrayMenuConfig::default();
        cfg.tooltip.show_wheel_mode = true;
        cfg.tooltip.insert_after(
            None,
            TrayTooltipEntry::new(TrayTooltipItemKind::BatterySummary),
        );
        cfg.tooltip.insert_after(
            Some(0),
            TrayTooltipEntry::new(TrayTooltipItemKind::CustomText {
                text: "Workstation A".to_owned(),
            }),
        );
        assert!(!cfg.tooltip.is_default());
        assert_eq!(cfg.tooltip.move_up(1), Some(0));
        assert_eq!(cfg.tooltip.move_down(0), Some(1));
        assert!(cfg.tooltip.set_enabled(1, false));

        let serialized = toml::to_string(&cfg).expect("customized tooltip serializes");
        let roundtripped: TrayMenuConfig =
            toml::from_str(&serialized).expect("customized tooltip parses");
        assert_eq!(roundtripped, cfg);
        assert!(cfg.tooltip.remove_at(1));
    }
}
