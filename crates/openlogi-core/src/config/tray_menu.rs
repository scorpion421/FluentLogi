//! Customizable system tray menu layout and left-click behavior.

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
    /// Toggle smooth scrolling immediately between Selective and Off.
    ToggleSmoothScrolling,
    /// Open the Settings window.
    OpenSettings,
}

impl TrayLeftClickAction {
    /// All left-click actions in Settings presentation order.
    pub const ALL: [Self; 4] = [
        Self::ShowApp,
        Self::OpenTrayMenu,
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
}

impl TrayMenuItemKind {
    /// Standard catalog items offered as 1-click additions in the tray customizer.
    pub const CATALOG: &'static [Self] = &[
        Self::ConnectedDevices,
        Self::AllDevices,
        Self::ToggleSmoothScrolling,
        Self::ToggleMomentumScrolling,
        Self::CycleDpi,
        Self::ToggleSmartShift,
        Self::ActiveProfile,
        Self::FlowStatus,
        Self::AddDevice,
        Self::ShowApp,
        Self::OpenSettings,
        Self::OpenPopupsSettings,
        Self::CustomizeTrayMenu,
        Self::CheckForUpdates,
        Self::ReloadConfig,
        Self::Quit,
    ];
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

/// User-personalized tray icon and menu structure persisted under
/// `[app_settings.tray_menu]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TrayMenuConfig {
    /// Action executed on left-clicking the notification-area icon.
    pub left_click: TrayLeftClickAction,
    /// Ordered entries displayed in the tray popup menu.
    pub items: Vec<TrayMenuEntry>,
}

impl Default for TrayMenuConfig {
    fn default() -> Self {
        Self {
            left_click: TrayLeftClickAction::ShowApp,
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
}
