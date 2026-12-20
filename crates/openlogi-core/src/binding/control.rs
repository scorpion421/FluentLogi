//! HID++ `0x1b04` reprogrammable controls as rebindable buttons.
//!
//! A Logitech keyboard's media and shortcut keys are not F-keys to the host:
//! each is a *control* the firmware identifies by a 16-bit control ID (CID),
//! reports in its `0x1b04` table with `divertable` and friends, and - once
//! diverted - delivers as a HID++ notification instead of a keystroke. The
//! CID is therefore the key's real identity, on the wire, in Options+'s own
//! slot names (`c266` is `0x010A`), and here.
//!
//! [`Cid`] carries that identity - the codebase's own name for a `0x1b04`
//! control ID. The [`KNOWN_CONTROLS`] catalog gives
//! the controls OpenLogi has met a stable config name, an English label and a
//! locale key; a control outside the catalog is still a first-class
//! [`ButtonId`](super::ButtonId) - it is written as `control:0x0141` and shown
//! by its number - so a keyboard OpenLogi has never seen is bindable the day it
//! ships, and adding a catalog row is a data change, not a new enum variant.

use std::borrow::Cow;
use std::fmt;

use super::action::Action;

/// One HID++ `0x1b04` control, by its firmware control ID.
///
/// Distinct from the HID++ layer's own `ControlId` on purpose: this is the
/// config-facing identity of a rebindable control, and the two crates never
/// depend on each other.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Cid(u16);

impl Cid {
    /// The MX Creative Keypad's left paging button.
    pub const LEFT_PAGING: Self = Self(0x01a1);
    /// The MX Creative Keypad's right paging button.
    pub const RIGHT_PAGING: Self = Self(0x01a2);
    /// Both paging buttons, left to right - the keypad's only `0x1b04`
    /// controls, drawn under its grid and seeded with the page actions on a
    /// keypad that has more than one page.
    pub const PAGING: [Self; 2] = [Self::LEFT_PAGING, Self::RIGHT_PAGING];

    /// Wrap a raw `0x1b04` control ID.
    #[must_use]
    pub const fn new(cid: u16) -> Self {
        Self(cid)
    }

    /// The raw control ID as the firmware reports it.
    #[must_use]
    pub const fn raw(self) -> u16 {
        self.0
    }

    /// The catalog row for this control, when OpenLogi knows it.
    #[must_use]
    pub fn known(self) -> Option<&'static KnownControl> {
        KNOWN_CONTROLS.iter().find(|control| control.id == self)
    }

    /// The control a config name denotes: a catalog name such as
    /// `KeyScreenCapture`, or the `control:0x…` form any control has.
    #[must_use]
    pub fn from_config_name(name: &str) -> Option<Self> {
        if let Some(hex) = name.strip_prefix(CONFIG_PREFIX) {
            let digits = hex.strip_prefix("0x")?;
            // `from_str_radix` would also accept a leading sign; the grammar
            // is hex digits only.
            if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
                return None;
            }
            return u16::from_str_radix(digits, 16).ok().map(Self);
        }
        KNOWN_CONTROLS
            .iter()
            .find(|control| control.name == name)
            .map(|control| control.id)
    }

    /// The name this control is written with in `config.toml`: its catalog
    /// name when it has one, else `control:0x…`. Stable - a control that later
    /// gains a catalog row keeps loading under its numeric name.
    #[must_use]
    pub fn config_name(self) -> Cow<'static, str> {
        match self.known() {
            Some(control) => Cow::Borrowed(control.name),
            None => Cow::Owned(format!("{CONFIG_PREFIX}{:#06x}", self.0)),
        }
    }

    /// English label for logs and non-localized contexts. An uncataloged
    /// control is named by number - `Control 0x01f3`, deliberately not the
    /// `control:0x01f3` config form, so a label pasted into `config.toml`
    /// fails to parse instead of half-working.
    #[must_use]
    pub fn label(self) -> Cow<'static, str> {
        match self.known() {
            Some(control) => Cow::Borrowed(control.label),
            None => Cow::Owned(format!("Control {}", self.hex())),
        }
    }

    /// Stable catalog key for the localized label. An uncataloged control
    /// resolves to [`UNKNOWN_CONTROL_TRANSLATION_KEY`], the plain word
    /// "Control"; callers that show the number append [`Cid::hex`].
    #[must_use]
    pub fn translation_key(self) -> &'static str {
        self.known()
            .map_or(UNKNOWN_CONTROL_TRANSLATION_KEY, |control| {
                control.translation_key
            })
    }

    /// The control ID as `0x01f3`, for labels of uncataloged controls.
    #[must_use]
    pub fn hex(self) -> String {
        format!("{:#06x}", self.0)
    }

    /// Every `0x1b04` keyboard control ID that may require default host-side
    /// diversion and synthesis on at least one desktop platform, mirroring
    /// Logi Options+'s `defaults_control_win.json` and
    /// `programmable_manager::_update_usage_for_special_key`.
    ///
    /// Firmware-native controls - keyboard backlight level/effect (`0x00e2`,
    /// `0x00e3`, `0x00f7`), standard HID consumer media/volume keys (`0x00e4`
    /// through `0x00e9`, `0x0141`) whose hardware auto-repeat and lock-screen
    /// handling come from the device, `Print Screen` (`0x00bf`), `Fn Lock`
    /// (`0x00de`), and standard typing/modifier/navigation keys (`0x010b`
    /// through `0x011b`, `0x011e`, `0x00be`) - are intentionally absent here so
    /// they stay undiverted in firmware until explicitly rebound.
    pub const HOST_DEFAULT_CIDS: &[Self] = &[
        Self(0x0008),
        Self(0x000a),
        Self(0x000c),
        Self(0x003e),
        Self(0x0040),
        Self(0x0046),
        Self(0x0049),
        Self(0x006e),
        Self(0x006f),
        Self(0x0090),
        Self(0x0091),
        Self(0x00a6),
        Self(0x00ba),
        Self(0x00c0),
        Self(0x00c1),
        Self(0x00c2),
        Self(0x00c7),
        Self(0x00c8),
        Self(0x00d4),
        Self(0x00dd),
        Self(0x00e0),
        Self(0x00e1),
        Self(0x00ee),
        Self(0x00ff),
        Self(0x0100),
        Self(0x0103),
        Self(0x0108),
        Self(0x0109),
        Self(0x010a),
        Self(0x011c),
        Self(0x011f),
        Self(0x0120),
        Self(0x01a3),
        Self(0x01a9),
        Self(0x01aa),
        Self(0x01ab),
    ];

    /// Default action that the host agent diverts and dispatches for `self`
    /// when the user has not configured an explicit binding, or `None` when the
    /// control should remain undiverted on its native firmware report.
    #[must_use]
    pub const fn host_default_action(self) -> Option<Action> {
        match self.0 {
            // Calculator (`c10` above numpad, `c419` POP Icon Circle key).
            0x000a | 0x01a3 if !cfg!(target_os = "macos") => Some(Action::OpenCalculator),
            // Display brightness (`c199`/`c200`, legacy `c192`/`c193`): on
            // Windows, Logi Options+ diverts these to drive external DDC/CI
            // desktop monitors as well as laptop WMI panels.
            0x00c0 | 0x00c7 if cfg!(windows) => Some(Action::BrightnessDown),
            0x00c1 | 0x00c8 if cfg!(windows) => Some(Action::BrightnessUp),
            // Dictation / Voice Typing (`c259` -> `Win+H` on Windows).
            0x0103 if cfg!(windows) => Some(Action::VoiceTyping),
            // Emoji Picker (`c264` -> `Win+.` / `Cmd+Ctrl+Space`).
            0x0108 => Some(Action::EmojiPicker),
            // Screen Snip / Screen Capture (`c266` -> `Win+Shift+S`).
            0x010a => Some(Action::CaptureRegion),
            // Global microphone mute (`c284` -> WASAPI / system mic mute + OSD).
            0x011c => Some(Action::ToggleMicMute),
            // Show Desktop (`c110` -> `Win+D`), Search (`c212`/`c62` -> `Win+S`),
            // and Lock (`c111`/`c194` -> `LockWorkStation`).
            0x006e => Some(Action::ShowDesktop),
            0x003e | 0x00d4 => Some(Action::WindowsSearch),
            0x006f | 0x00c2 => Some(Action::LockScreen),
            // Task View / Mission Control (`c224`).
            0x00e0 => Some(Action::MissionControl),
            // Launchpad / Action Center (`c225`, `c255`).
            0x00e1 | 0x00ff => {
                if cfg!(windows) {
                    Some(Action::NotificationCenter)
                } else {
                    Some(Action::LaunchpadShow)
                }
            }
            // Application Switcher (`c8`, `c186`, `c256`, `c265`).
            0x0008 | 0x0100 => Some(Action::SwitchApplications),
            0x00ba => {
                if cfg!(target_os = "macos") {
                    Some(Action::MissionControl)
                } else {
                    Some(Action::SwitchApplications)
                }
            }
            0x0109 => {
                if cfg!(target_os = "macos") {
                    Some(Action::LaunchpadShow)
                } else {
                    Some(Action::SwitchApplications)
                }
            }
            // Input language switch (`c221` -> `Win+Space` / `Ctrl+Space`).
            0x00dd => Some(Action::SwitchInputLanguage),
            // Browser & window management shortcut controls.
            0x00ee => Some(Action::NewTab),
            0x011f => Some(Action::ReloadPage),
            0x0120 => Some(Action::CloseTab),
            0x000c => Some(Action::CloseWindow),
            0x0090 => Some(Action::MinimizeWindow),
            0x0091 if !cfg!(target_os = "macos") => Some(Action::MaximizeWindow),
            0x00a6 if cfg!(windows) => Some(Action::OpenWindowsSettings),
            0x0040 => Some(Action::Sleep),
            0x0046 => Some(Action::ZoomIn),
            0x0049 => Some(Action::ZoomOut),
            0x01a9 => Some(Action::Cut),
            0x01aa => Some(Action::Copy),
            0x01ab => Some(Action::Paste),
            _ => None,
        }
    }

    /// Iterator over every `(Cid, Action)` pair that an enabled `0x1b04`
    /// keyboard diverts and dispatches by default on the current host OS.
    pub fn host_defaults() -> impl Iterator<Item = (Self, Action)> {
        Self::HOST_DEFAULT_CIDS
            .iter()
            .copied()
            .filter_map(|cid| cid.host_default_action().map(|action| (cid, action)))
    }

    /// Stock out-of-the-box semantic [`Action`] associated with `self` for UI
    /// presentation, covering both host-diverted defaults
    /// ([`Self::host_default_action`]) and firmware-handled special controls
    /// (keyboard backlight, standard HID media/volume, Print Screen, Fn Lock).
    ///
    /// Standard typing, modifier, and navigation keys (`Home`, `End`, `Insert`,
    /// `Delete`, `Page Up`, `Page Down`, `Tab`, `Caps Lock`, etc.) return
    /// `None` so the UI continues showing `"Native function"`.
    #[must_use]
    pub fn stock_action(self) -> Option<Action> {
        if let Some(action) = self.host_default_action() {
            return Some(action);
        }
        match self.0 {
            0x000a | 0x01a3 => Some(Action::OpenCalculator),
            0x00c0 | 0x00c7 => Some(Action::BrightnessDown),
            0x00c1 | 0x00c8 => Some(Action::BrightnessUp),
            0x0103 => Some(Action::VoiceTyping),
            0x0091 => Some(Action::MaximizeWindow),
            0x00a6 => Some(Action::OpenWindowsSettings),
            0x00e2 => Some(Action::BacklightLevelDown),
            0x00e3 => Some(Action::BacklightLevelUp),
            0x00f7 | 0x01a7 | 0x01b1 => Some(Action::CycleBacklightEffect),
            0x00de => Some(Action::ToggleFnLock),
            0x00bf => Some(Action::Screenshot),
            0x0006 | 0x00e4 => Some(Action::PrevTrack),
            0x0004 | 0x00e5 | 0x0141 => Some(Action::PlayPause),
            0x0005 | 0x00e6 => Some(Action::NextTrack),
            0x0003 | 0x00e7 => Some(Action::MuteVolume),
            0x0002 | 0x00e8 => Some(Action::VolumeDown),
            0x0001 | 0x00e9 => Some(Action::VolumeUp),
            0x0121 => Some(Action::SwitchInputLanguage),
            _ => None,
        }
    }

    /// Native fallback [`Action`] synthesized when a key had to be diverted
    /// solely for an `MX-Shift` secondary binding (with no normal-layer
    /// override) and is pressed while `MX-Shift` is not held.
    #[must_use]
    pub fn native_fallback_action(self) -> Option<Action> {
        use super::key_combo::{KeyCombo, KeyboardUsage};
        use super::modifiers::{BareModifiers, Modifiers};

        if let Some(stock) = self.stock_action() {
            return Some(stock);
        }
        let plain_key = |usage: u8| {
            KeyboardUsage::try_new(usage)
                .ok()
                .map(|key| Action::CustomShortcut(KeyCombo::new(Modifiers::empty(), key)))
        };
        let hold_mod = |mods: Modifiers| BareModifiers::try_new(mods).map(Action::HoldModifier);
        match self.0 {
            0x010b => plain_key(0x35), // Grave / Caret
            0x010c => plain_key(0x2b), // Tab
            0x010e | 0x0115 => hold_mod(Modifiers::SHIFT),
            0x010f | 0x0114 => hold_mod(Modifiers::CONTROL),
            0x0110 | 0x0113 => hold_mod(Modifiers::SUPER),
            0x0111 | 0x0112 => hold_mod(Modifiers::OPTION),
            0x0116 | 0x00be => plain_key(0x49), // Insert
            0x0117 => plain_key(0x4c),          // Delete
            0x0118 => plain_key(0x4a),          // Home
            0x0119 => plain_key(0x4d),          // End
            0x011a => plain_key(0x4b),          // Page Up
            0x011b => plain_key(0x4e),          // Page Down
            0x011e => plain_key(0x32),          // ISO Backslash / Hash
            _ => None,
        }
    }
}

impl fmt::Display for Cid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.label())
    }
}

/// Prefix of the numeric config form, `control:0x0141`.
const CONFIG_PREFIX: &str = "control:";

/// Locale key for a control with no catalog row: the plain word "Control",
/// to which the GUI appends [`Cid::hex`]. Deliberately not an interpolating
/// message - every caller resolves button keys with a bare `tr!`.
pub const UNKNOWN_CONTROL_TRANSLATION_KEY: &str = "keyboard.control_key";

/// A control OpenLogi knows by name.
#[derive(Debug, PartialEq, Eq)]
pub struct KnownControl {
    /// The firmware control ID.
    pub id: Cid,
    /// The name it is written with in `config.toml`. Persisted, so append-only
    /// and never renamed: the nine `Key…` names predate the catalog and are
    /// kept byte-for-byte.
    pub name: &'static str,
    /// English label.
    pub label: &'static str,
    /// Locale catalog key for the label.
    pub translation_key: &'static str,
}

const fn known(
    cid: u16,
    name: &'static str,
    label: &'static str,
    translation_key: &'static str,
) -> KnownControl {
    KnownControl {
        id: Cid(cid),
        name,
        label,
        translation_key,
    }
}

/// Every control OpenLogi names, in the order a keyboard's function row lays
/// them out (brightness, backlight, then the shortcut and media keys, then the
/// keys above the numpad). CIDs are Logitech's own (the `0x1b04` control-ID
/// list, cross-checked against Solaar's `special_keys.py` and the slot IDs in
/// Logi's device metadata).
pub const KNOWN_CONTROLS: &[KnownControl] = &[
    known(
        0x00c7,
        "KeyBrightnessDown",
        "Brightness Down Key",
        "keyboard.brightness_down_key",
    ),
    known(
        0x00c8,
        "KeyBrightnessUp",
        "Brightness Up Key",
        "keyboard.brightness_up_key",
    ),
    known(
        0x00e2,
        "KeyBacklightDown",
        "Backlight Down Key",
        "keyboard.backlight_down_key",
    ),
    known(
        0x00e3,
        "KeyBacklightUp",
        "Backlight Up Key",
        "keyboard.backlight_up_key",
    ),
    known(
        0x00e0,
        "KeyMissionControl",
        "Mission Control Key",
        "keyboard.mission_control_key",
    ),
    known(
        0x00e1,
        "KeyLaunchpad",
        "Launchpad Key",
        "keyboard.launchpad_key",
    ),
    known(
        0x006e,
        "KeyShowDesktop",
        "Show Desktop Key",
        "keyboard.show_desktop_key",
    ),
    known(0x00d4, "KeySearch", "Search Key", "keyboard.search_key"),
    known(
        0x0103,
        "KeyDictation",
        "Dictation Key",
        "keyboard.dictation_key",
    ),
    known(0x0108, "KeyEmoji", "Emoji Key", "keyboard.emoji_key"),
    known(
        0x010a,
        "KeyScreenCapture",
        "Screen Capture Key",
        "keyboard.screen_capture_key",
    ),
    known(
        0x00bf,
        "KeyPrintScreen",
        "Print Screen Key",
        "keyboard.print_screen_key",
    ),
    known(
        0x011c,
        "KeyMicMute",
        "Mic Mute Key",
        "keyboard.mic_mute_key",
    ),
    known(
        0x00e4,
        "KeyPreviousTrack",
        "Previous Track Key",
        "keyboard.previous_track_key",
    ),
    known(
        0x00e5,
        "KeyPlayPause",
        "Play/Pause Key",
        "keyboard.play_pause_key",
    ),
    known(
        0x0141,
        "KeyPlayPauseTrack",
        "Play/Pause Key (track)",
        "keyboard.play_pause_track_key",
    ),
    known(
        0x00e6,
        "KeyNextTrack",
        "Next Track Key",
        "keyboard.next_track_key",
    ),
    known(0x00e7, "KeyMute", "Mute Key", "keyboard.mute_key"),
    known(
        0x00e8,
        "KeyVolumeDown",
        "Volume Down Key",
        "keyboard.volume_down_key",
    ),
    known(
        0x00e9,
        "KeyVolumeUp",
        "Volume Up Key",
        "keyboard.volume_up_key",
    ),
    known(
        0x000a,
        "KeyCalculator",
        "Calculator Key",
        "keyboard.calculator_key",
    ),
    known(0x006f, "KeyLock", "Lock Key", "keyboard.lock_key"),
    known(
        0x011d,
        "KeyDoNotDisturb",
        "Do Not Disturb Key",
        "keyboard.do_not_disturb_key",
    ),
    known(
        0x0104,
        "KeyEmojiHeartEyes",
        "Heart-Eyes Emoji Key",
        "keyboard.emoji_heart_eyes_key",
    ),
    known(
        0x0105,
        "KeyEmojiCrying",
        "Crying Emoji Key",
        "keyboard.emoji_crying_key",
    ),
    known(
        0x0106,
        "KeyEmojiSmiley",
        "Smiley Emoji Key",
        "keyboard.emoji_smiley_key",
    ),
    known(
        0x0107,
        "KeyEmojiTears",
        "Tears-of-Joy Emoji Key",
        "keyboard.emoji_tears_key",
    ),
    known(0x00ea, "KeyLookUp", "Look Up Key", "keyboard.look_up_key"),
    known(
        0x0100,
        "KeyAppSwitch",
        "App Switch Key",
        "keyboard.app_switch_key",
    ),
    known(
        0x0109,
        "KeyAppSwitchLaunchpad",
        "App Switch / Launchpad Key",
        "keyboard.app_switch_launchpad_key",
    ),
    known(0x0118, "KeyHome", "Home Key", "keyboard.home_key"),
    known(0x0119, "KeyEnd", "End Key", "keyboard.end_key"),
    known(0x011a, "KeyPageUp", "Page Up Key", "keyboard.page_up_key"),
    known(
        0x011b,
        "KeyPageDown",
        "Page Down Key",
        "keyboard.page_down_key",
    ),
    // The K380 / K400 multiplatform row. Its Back key (`0x00bd`) is a member
    // of the Back family `openlogi_device::reprog_controls::BACK_CIDS` owns
    // and dispatches as `ButtonId::Back`, so it is deliberately not a catalog
    // row here: a second name for one control would make the same key two
    // buttons. It still loads and binds as `control:0x00bd`.
    known(
        0x00ba,
        "KeyMultiPlatformAppSwitch",
        "App Switch Key (multiplatform)",
        "keyboard.multiplatform_app_switch_key",
    ),
    known(
        0x00bb,
        "KeyMultiPlatformHome",
        "Home Key (multiplatform)",
        "keyboard.multiplatform_home_key",
    ),
    known(
        0x00bc,
        "KeyMultiPlatformMenu",
        "Menu Key (multiplatform)",
        "keyboard.multiplatform_menu_key",
    ),
    known(
        0x00be,
        "KeyMultiPlatformInsert",
        "Insert Key (multiplatform)",
        "keyboard.multiplatform_insert_key",
    ),
    known(
        0x00dd,
        "KeyLanguageSwitch",
        "Language Switch Key",
        "keyboard.language_switch_key",
    ),
    // The POP Icon Keys' four shape keys.
    known(0x01a3, "KeyCircle", "Circle Key", "keyboard.circle_key"),
    known(
        0x01a4,
        "KeyTriangle",
        "Triangle Key",
        "keyboard.triangle_key",
    ),
    known(0x01a5, "KeyDiamond", "Diamond Key", "keyboard.diamond_key"),
    known(0x01a6, "KeyStar", "Star Key", "keyboard.star_key"),
    // The MX Creative Keypad's paging buttons. Both are divertable; the rest of
    // the keypad's keys (its LCD grid) report through a vendor report, not
    // 0x1b04, so they have no CIDs to catalog.
    known(
        Cid::LEFT_PAGING.0,
        "KeyLeftPaging",
        "Left Paging Button",
        "keyboard.left_paging_key",
    ),
    known(
        Cid::RIGHT_PAGING.0,
        "KeyRightPaging",
        "Right Paging Button",
        "keyboard.right_paging_key",
    ),
    // MX Mechanical (2b366) and Logitech full-keyboard divertable CIDs.
    known(0x00de, "KeyFnLock", "Fn Lock Key", "keyboard.fn_lock_key"),
    known(
        0x00f7,
        "KeyBacklightEffect",
        "Backlight Effect Key",
        "keyboard.backlight_effect_key",
    ),
    known(
        0x010b,
        "KeyGraveAccent",
        "Grave Accent Key",
        "keyboard.grave_accent_key",
    ),
    known(0x010c, "KeyTab", "Tab Key", "keyboard.tab_key"),
    known(
        0x010d,
        "KeyCapsLock",
        "Caps Lock Key",
        "keyboard.caps_lock_key",
    ),
    known(
        0x010e,
        "KeyLeftShift",
        "Left Shift Key",
        "keyboard.left_shift_key",
    ),
    known(
        0x010f,
        "KeyLeftControl",
        "Left Control Key",
        "keyboard.left_control_key",
    ),
    known(
        0x0110,
        "KeyLeftStart",
        "Left Start Key",
        "keyboard.left_start_key",
    ),
    known(
        0x0111,
        "KeyLeftAlt",
        "Left Alt Key",
        "keyboard.left_alt_key",
    ),
    known(
        0x0112,
        "KeyRightAlt",
        "Right Alt Key",
        "keyboard.right_alt_key",
    ),
    known(
        0x0113,
        "KeyRightStart",
        "Right Start Key",
        "keyboard.right_start_key",
    ),
    known(
        0x0114,
        "KeyRightControl",
        "Right Control Key",
        "keyboard.right_control_key",
    ),
    known(
        0x0115,
        "KeyRightShift",
        "Right Shift Key",
        "keyboard.right_shift_key",
    ),
    known(0x0116, "KeyInsert", "Insert Key", "keyboard.insert_key"),
    known(0x0117, "KeyDelete", "Delete Key", "keyboard.delete_key"),
    known(
        0x011e,
        "KeyBackslash",
        "Backslash Key",
        "keyboard.backslash_key",
    ),
    known(0x011f, "KeyRefresh", "Refresh Key", "keyboard.refresh_key"),
    known(
        0x0120,
        "KeyCloseTab",
        "Close Tab Key",
        "keyboard.close_tab_key",
    ),
    known(
        0x0121,
        "KeyInputLanguage",
        "Input Language Key",
        "keyboard.input_language_key",
    ),
];

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    #[test]
    fn catalog_names_and_ids_are_unique() {
        let ids: BTreeSet<_> = KNOWN_CONTROLS.iter().map(|c| c.id).collect();
        let names: BTreeSet<_> = KNOWN_CONTROLS.iter().map(|c| c.name).collect();
        let keys: BTreeSet<_> = KNOWN_CONTROLS.iter().map(|c| c.translation_key).collect();
        assert_eq!(ids.len(), KNOWN_CONTROLS.len());
        assert_eq!(names.len(), KNOWN_CONTROLS.len());
        assert_eq!(keys.len(), KNOWN_CONTROLS.len());
        for control in KNOWN_CONTROLS {
            assert!(
                Cid::from_config_name(control.name).is_some(),
                "{} must parse back as a config name",
                control.name
            );
        }
    }

    #[test]
    fn config_names_round_trip_for_catalogued_and_raw_controls() {
        for control in KNOWN_CONTROLS {
            assert_eq!(
                Cid::from_config_name(&control.id.config_name()),
                Some(control.id)
            );
        }
        let raw = Cid::new(0x01f3);
        assert_eq!(raw.config_name(), "control:0x01f3");
        assert_eq!(Cid::from_config_name("control:0x01f3"), Some(raw));
        assert_eq!(Cid::from_config_name("control:0x1F3"), Some(raw));
        // The numeric form names a catalogued control too - a file written
        // before the row existed keeps loading.
        assert_eq!(
            Cid::from_config_name("control:0x010a"),
            Some(Cid::new(0x010a))
        );
    }

    #[test]
    fn config_name_parser_rejects_everything_else() {
        for bogus in [
            "",
            "Key",
            "KeyBogus",
            "control:",
            "control:0x",
            "control:010a",
            "control:0xZZ",
            "control:0x+1a3",
            "control:0x-1",
            "control:0x1ffff",
            "0x010a",
        ] {
            assert_eq!(Cid::from_config_name(bogus), None, "{bogus:?}");
        }
    }

    #[test]
    fn the_nine_original_key_names_are_preserved() {
        // These have been persisted in config.toml since 0.7; renaming any of
        // them is a migration event.
        for (cid, name) in [
            (0x00d4, "KeySearch"),
            (0x0103, "KeyDictation"),
            (0x0108, "KeyEmoji"),
            (0x010a, "KeyScreenCapture"),
            (0x011c, "KeyMicMute"),
            (0x00e5, "KeyPlayPause"),
            (0x00e7, "KeyMute"),
            (0x00e8, "KeyVolumeDown"),
            (0x00e9, "KeyVolumeUp"),
        ] {
            assert_eq!(Cid::new(cid).config_name(), name);
        }
    }

    #[test]
    fn unknown_controls_label_and_localize_by_number() {
        let raw = Cid::new(0x01f3);
        assert_eq!(raw.label(), "Control 0x01f3");
        assert_eq!(raw.to_string(), "Control 0x01f3");
        assert_eq!(raw.hex(), "0x01f3");
        assert_ne!(
            raw.label(),
            raw.config_name(),
            "a label must not be a valid config name"
        );
        assert_eq!(raw.translation_key(), UNKNOWN_CONTROL_TRANSLATION_KEY);
        assert_eq!(
            Cid::new(0x010a).translation_key(),
            "keyboard.screen_capture_key"
        );
    }

    #[test]
    fn host_defaults_are_sorted_unique_and_leave_firmware_keys_undiverted() {
        let mut prev = None;
        for &cid in Cid::HOST_DEFAULT_CIDS {
            if let Some(last) = prev {
                assert!(last < cid, "HOST_DEFAULT_CIDS must stay strictly sorted");
            }
            prev = Some(cid);
            assert!(
                cid.stock_action().is_some(),
                "{} must also expose a stock_action for the UI",
                cid.hex()
            );
        }

        // Host-executed special controls map to their Logi Options+ defaults.
        if !cfg!(target_os = "macos") {
            assert_eq!(
                Cid::new(0x000a).host_default_action(),
                Some(Action::OpenCalculator)
            );
            assert_eq!(
                Cid::new(0x01a3).host_default_action(),
                Some(Action::OpenCalculator)
            );
        }
        assert_eq!(
            Cid::new(0x011c).host_default_action(),
            Some(Action::ToggleMicMute)
        );
        assert_eq!(
            Cid::new(0x010a).host_default_action(),
            Some(Action::CaptureRegion)
        );
        assert_eq!(
            Cid::new(0x0108).host_default_action(),
            Some(Action::EmojiPicker)
        );
        assert_eq!(
            Cid::new(0x006e).host_default_action(),
            Some(Action::ShowDesktop)
        );
        assert_eq!(
            Cid::new(0x00d4).host_default_action(),
            Some(Action::WindowsSearch)
        );
        assert_eq!(
            Cid::new(0x006f).host_default_action(),
            Some(Action::LockScreen)
        );

        // Firmware-owned backlight, media/volume, Fn-lock, and navigation keys
        // must never be diverted by default.
        for firmware_cid in [
            0x00e2, 0x00e3, 0x00f7, 0x00de, 0x00bf, 0x00e4, 0x00e5, 0x0141, 0x00e6, 0x00e7, 0x00e8,
            0x00e9, 0x0116, 0x0117, 0x0118, 0x0119, 0x011a, 0x011b, 0x01a1, 0x01a2,
        ] {
            assert_eq!(
                Cid::new(firmware_cid).host_default_action(),
                None,
                "{firmware_cid:#06x} must stay firmware-native when unbound"
            );
        }
        // Firmware media and backlight keys still know their stock UI label,
        // while standard navigation keys stay on generic Native function.
        assert_eq!(
            Cid::new(0x00e2).stock_action(),
            Some(Action::BacklightLevelDown)
        );
        assert_eq!(Cid::new(0x00e5).stock_action(), Some(Action::PlayPause));
        assert_eq!(Cid::new(0x0118).stock_action(), None);
    }
}
