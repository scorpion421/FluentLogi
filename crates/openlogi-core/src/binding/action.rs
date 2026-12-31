//! The action vocabulary a button can bind to, plus workflow steps.

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::application_target::ApplicationTarget;
use super::category::Category;
use super::effect::MouseButton;
use super::key_combo::KeyCombo;
use super::modifiers::BareModifiers;

/// Number of mouse button clicks synthesized while holding modifiers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ClickCount {
    /// One click (default).
    #[default]
    Single,
    /// Two clicks (`Double Click`).
    Double,
    /// Three clicks (`Triple Click`).
    Triple,
}

impl ClickCount {
    /// All click counts in UI picker order.
    pub const ALL: [Self; 3] = [Self::Single, Self::Double, Self::Triple];

    /// Whether this count is [`Self::Single`].
    #[must_use]
    pub const fn is_single(self) -> bool {
        matches!(self, Self::Single)
    }

    /// Numeric click count (`1`, `2`, or `3`).
    #[must_use]
    pub const fn taps(self) -> u8 {
        match self {
            Self::Single => 1,
            Self::Double => 2,
            Self::Triple => 3,
        }
    }
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires a reference predicate"
)]
const fn is_single_click(count: &ClickCount) -> bool {
    count.is_single()
}

/// A mouse button click paired with one or more held keyboard modifiers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ModifiedClick {
    /// Non-empty set of keyboard modifiers held around the click.
    pub modifiers: BareModifiers,
    /// Physical mouse button to click.
    pub button: MouseButton,
    /// Number of clicks synthesized while holding `modifiers`.
    pub count: ClickCount,
}

#[derive(Serialize, Deserialize)]
struct ModifiedClickHuman {
    modifiers: BareModifiers,
    button: MouseButton,
    #[serde(default, skip_serializing_if = "is_single_click")]
    count: ClickCount,
}

#[derive(Serialize, Deserialize)]
struct ModifiedClickWire {
    modifiers: BareModifiers,
    button: MouseButton,
    count: ClickCount,
}

impl Serialize for ModifiedClick {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if serializer.is_human_readable() {
            ModifiedClickHuman {
                modifiers: self.modifiers,
                button: self.button,
                count: self.count,
            }
            .serialize(serializer)
        } else {
            ModifiedClickWire {
                modifiers: self.modifiers,
                button: self.button,
                count: self.count,
            }
            .serialize(serializer)
        }
    }
}

impl<'de> Deserialize<'de> for ModifiedClick {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        if deserializer.is_human_readable() {
            let human = ModifiedClickHuman::deserialize(deserializer)?;
            Ok(Self {
                modifiers: human.modifiers,
                button: human.button,
                count: human.count,
            })
        } else {
            let wire = ModifiedClickWire::deserialize(deserializer)?;
            Ok(Self {
                modifiers: wire.modifiers,
                button: wire.button,
                count: wire.count,
            })
        }
    }
}

impl ModifiedClick {
    /// Construct a single modified click from `modifiers` and `button`.
    #[must_use]
    pub const fn new(modifiers: BareModifiers, button: MouseButton) -> Self {
        Self {
            modifiers,
            button,
            count: ClickCount::Single,
        }
    }

    /// Construct a modified click with an explicit [`ClickCount`].
    #[must_use]
    pub const fn with_count(modifiers: BareModifiers, button: MouseButton, count: ClickCount) -> Self {
        Self {
            modifiers,
            button,
            count,
        }
    }

    /// Canonical English display label (for example, `"Ctrl+Left Click"` or `"Ctrl+Double Left Click"`).
    #[must_use]
    pub fn rendered_label(self) -> String {
        let mods = self.modifiers.rendered_label();
        let btn = self.button.click_label();
        match self.count {
            ClickCount::Single => format!("{mods}+{btn}"),
            ClickCount::Double => format!("{mods}+Double {btn}"),
            ClickCount::Triple => format!("{mods}+Triple {btn}"),
        }
    }
}

/// What pressing a [`ButtonId`](crate::binding::ButtonId) should do.
///
/// Serialization uses serde's default external tagging: unit variants
/// serialize as a bare string (`"BrowserBack"`) and the tuple variant
/// serializes as a single-key table (`{ CustomShortcut = "my chord" }`).
///
/// **Stability contract:** existing variant *names* are frozen - they form the
/// on-disk `config.toml` schema. New variants may be appended freely; removing
/// or renaming a variant requires a `schema_version` bump and a migration.
///
/// This type is pure config data: OS-level event synthesis for each variant
/// lives in the `openlogi-inject` crate (`openlogi_inject::execute`), keeping
/// this crate platform- and IO-free.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Action {
    // ── System ───────────────────────────────────────────────────────────────
    /// Suppress the input entirely - the button or wheel direction is captured
    /// but no OS event is synthesised, so the physical input does nothing.
    None,

    // ── Mouse ────────────────────────────────────────────────────────────────
    /// Primary mouse button.
    LeftClick,
    /// Secondary mouse button.
    RightClick,
    /// Middle mouse button (wheel click).
    MiddleClick,
    /// Mouse "back" side button (extra button 4). Synthesizes the real mouse
    /// button event, which browsers and most apps interpret as "navigate back"
    /// natively - unlike [`Action::BrowserBack`], which sends ⌘[ and is ignored
    /// by many apps.
    MouseBack,
    /// Mouse "forward" side button (extra button 5). Native counterpart to
    /// [`Action::MouseBack`]; see [`Action::BrowserForward`] for the ⌘] form.
    MouseForward,

    // ── Editing ──────────────────────────────────────────────────────────────
    /// Copy the current selection (⌘C / Ctrl+C).
    Copy,
    /// Paste from the clipboard (⌘V / Ctrl+V).
    Paste,
    /// Cut the current selection (⌘X / Ctrl+X).
    Cut,
    /// Undo the last action (⌘Z / Ctrl+Z).
    Undo,
    /// Redo the last undone action (⌘⇧Z on macOS / Ctrl+Shift+Z on Linux).
    ///
    /// Note: Ctrl+Y is the dominant redo shortcut in LibreOffice and many GTK
    /// apps. Ctrl+Shift+Z is used here because it mirrors the macOS convention
    /// and works in GNOME text fields, browsers, and Electron apps. If Ctrl+Y
    /// coverage is needed, a `CustomShortcut` binding is the escape hatch.
    Redo,
    /// Select all content (⌘A / Ctrl+A).
    SelectAll,
    /// Open the find / search bar (⌘F / Ctrl+F).
    Find,
    /// Save the current document (⌘S / Ctrl+S).
    Save,

    // ── Browser / Navigation ──────────────────────────────────────────────────
    /// Navigate backward in browser history.
    BrowserBack,
    /// Navigate forward in browser history.
    BrowserForward,
    /// Open a new tab (⌘T / Ctrl+T).
    NewTab,
    /// Close the current tab (⌘W / Ctrl+W).
    CloseTab,
    /// Reopen the last closed tab (⌘⇧T / Ctrl+Shift+T).
    ReopenTab,
    /// Switch to the next tab (⌃⇥ / Ctrl+Tab).
    NextTab,
    /// Switch to the previous tab (⌃⇧⇥ / Ctrl+Shift+Tab).
    PrevTab,
    /// Reload the current page (⌘R / Ctrl+R).
    ReloadPage,

    // ── Navigation / Window ───────────────────────────────────────────────────
    /// macOS Mission Control (⌃↑).
    MissionControl,
    /// macOS App Exposé - all windows for the current app (⌃↓).
    AppExpose,
    /// Switch to the previous desktop / Space.
    PreviousDesktop,
    /// Switch to the next desktop / Space.
    NextDesktop,
    /// Show the desktop (hide all windows).
    ShowDesktop,
    /// Open Launchpad.
    LaunchpadShow,

    // ── System ────────────────────────────────────────────────────────────────
    /// Lock the screen (⌘⌃Q on macOS).
    ///
    /// On Linux, calls `org.freedesktop.login1.Manager.LockSession($XDG_SESSION_ID)`
    /// on the system bus (current session only). Falls back to Super+L when
    /// `$XDG_SESSION_ID` is unset or on non-systemd systems.
    LockScreen,
    /// Capture a screenshot.
    Screenshot,
    /// Capture a selected screen region to the clipboard.
    ///
    /// macOS uses Cmd+Shift+Ctrl+4; Windows uses Win+Shift+S. Linux delegates
    /// to the desktop environment's screenshot handler via Print Screen.
    CaptureRegion,

    // ── Media ────────────────────────────────────────────────────────────────
    /// Toggle media play/pause.
    PlayPause,
    /// Skip to the next track.
    NextTrack,
    /// Go back to the previous track.
    PrevTrack,
    /// Increase system volume.
    VolumeUp,
    /// Decrease system volume.
    VolumeDown,
    /// Toggle system mute.
    MuteVolume,

    // ── DPI ──────────────────────────────────────────────────────────────────
    /// Step through the configured DPI preset list (P1.7).
    CycleDpiPresets,
    /// Jump to a specific zero-based preset in the device's DPI preset list.
    /// Out-of-range indices clamp to the list length at fire time (P1.7).
    SetDpiPreset(u8),
    /// Toggle the HID++ SmartShift ratchet/free-spin wheel mode (P1.1).
    ToggleSmartShift,

    // ── Scroll ───────────────────────────────────────────────────────────────
    /// Synthesise a vertical scroll-up tick.
    ScrollUp,
    /// Synthesise a vertical scroll-down tick.
    ScrollDown,
    /// Synthesise a horizontal scroll-left tick.
    HorizontalScrollLeft,
    /// Synthesise a horizontal scroll-right tick.
    HorizontalScrollRight,

    // ── Custom ───────────────────────────────────────────────────────────────
    /// Replay an arbitrary recorded key chord (P1.3).
    ///
    /// Holds the structured chord data so `openlogi_inject::execute` can post the
    /// real keystroke (macOS: CGEventPost with the encoded modifier flags).
    /// The `display` field is used by [`Action::label`] so the popover
    /// shows the user-friendly chord name.
    CustomShortcut(KeyCombo),

    // ── System (appended) ────────────────────────────────────────────────────
    /// Put the computer to sleep. Appended after `CustomShortcut` because the
    /// serde variant index is the wire format (see the stability contract
    /// above) - new variants only ever go at the end.
    Sleep,
    /// Type an arbitrary string by emitting unicode characters (macOS
    /// `CGEventKeyboardSetUnicodeString`). Used for macro text. Power-user
    /// escape hatch - excluded from the default catalog.
    TypeText(String),
    /// Run an AppleScript via `osascript -e <source>`. Power-user escape hatch.
    RunAppleScript(String),
    /// Run a shell command via `/bin/sh -c <command>`. Power-user escape hatch.
    RunShellCommand(String),
    /// Run a timed, ordered sequence of steps - the native, no-code version of
    /// "type 'bite me', wait 5s, press Enter, wait 5s, type more, Escape". Each
    /// step is one of the power-user actions or a `Delay`. The sequencer
    /// (`openlogi-inject`) runs them in order, awaiting `Delay`s. Power-user
    /// escape hatch - excluded from the default catalog.
    Workflow(Vec<WorkflowStep>),
    /// Open the configured Actions Ring at the current pointer position.
    /// The agent handles the ring session rather than the OS injector.
    ShowActionsRing,
    /// Open an application, folder, filesystem path, or platform URL.
    OpenApplication(ApplicationTarget),
    /// Hold an arbitrary recorded key chord for the lifetime of its physical
    /// button press. This is the push-to-talk counterpart to
    /// [`Action::CustomShortcut`], which emits an immediate down/up pair.
    ///
    /// Lifecycle-aware runtimes emit the chord's down edge when the press
    /// starts and its up edge for every terminal outcome, including capture
    /// cancellation and shutdown. Dispatchers without a release context must
    /// degrade this action to a balanced tap rather than leave keys held.
    HoldShortcut(KeyCombo),
    /// Hold the chord's modifiers for the lifetime of the physical press while
    /// tapping its ordinary key exactly once, the way a hand does on a
    /// keyboard.
    ///
    /// This is the shape an application switcher needs. Cmd+Tab steps one
    /// window forward and leaves the switcher on screen for as long as Cmd is
    /// down. Neither existing variant can express it:
    /// [`Action::CustomShortcut`] releases Cmd immediately, so the switcher
    /// closes again at once, and [`Action::HoldShortcut`] holds Tab down too,
    /// so key repeat walks the switcher to its last window and parks there.
    ///
    /// Lifecycle-aware runtimes emit the modifier down edges plus one tap of
    /// the ordinary key when the press starts, and the modifier up edges for
    /// every terminal outcome. The tap is skipped while another held chord
    /// keeps that same key down, so the other hold is never released early.
    /// Dispatchers without a release context degrade
    /// this to a balanced tap of the whole chord, exactly as they do for
    /// [`Action::HoldShortcut`].
    TapKeyHoldingModifiers(KeyCombo),
    /// Turn precision mode on or off, as the precision button of an MX Ergo
    /// does in Logi Options+: on, the mouse moves at its slowest speed; off,
    /// it returns to its saved speed. On a mouse whose speed HID++ `0x2205`
    /// scales
    /// ([`Capabilities::pointer_scaling`](crate::device::Capabilities::pointer_scaling))
    /// the slowest speed is the slowest
    /// [`PointerSpeed`](crate::hid::PointerSpeed), and with none saved the
    /// mouse returns to 1×. On a mouse with adjustable DPI
    /// ([`Capabilities::pointer`](crate::device::Capabilities::pointer)) it
    /// is the lowest DPI the sensor lists, and with none saved the mouse
    /// returns to the sensor's default DPI. A DPI LED (HID++ `0x1300`) is
    /// lit while the mode is on. Does nothing on other devices.
    TogglePrecisionMode,
    /// Next DPI preset, without wrapping.
    NextDpiPreset,
    /// Previous DPI preset, without wrapping.
    PreviousDpiPreset,
    /// Lowest DPI preset while held.
    DpiShift,
    /// G-Shift bindings for the other buttons while held.
    GShift,
    /// Move the pressing keypad to its previous binding page, wrapping from
    /// page 1 to the last. The agent owns the keypad's current page; on any
    /// other device this does nothing. Appended - variant order is wire format.
    PreviousKeypadPage,
    /// Move the pressing keypad to its next binding page, wrapping from the
    /// last page to page 1. Appended - variant order is wire format.
    NextKeypadPage,
    /// Hold one or more bare modifiers (Ctrl, Shift, Alt, Cmd, Super, or any
    /// combination) for the lifetime of the physical button press, with no
    /// ordinary key. The held state composes with input from other devices:
    /// a keystroke typed on the keyboard meanwhile arrives modified. On macOS
    /// that needs the virtual HID keyboard that release builds use.
    ///
    /// [`BareModifiers`] names modifiers exactly as [`KeyCombo`] does.
    ///
    /// Lifecycle: modifiers down on press start, up on every terminal outcome
    /// (release, capture cancellation, invalid binding, shutdown). A one-shot
    /// dispatcher with no release context degrades to a no-op rather than a
    /// balanced tap: a lone modifier tap is never what the binding means, and
    /// on its own Alt focuses the menu bar on Windows and Super opens the
    /// Start menu or the desktop's launcher.
    HoldModifier(BareModifiers),
    /// Move the device that fired the action to its first Easy-Switch
    /// channel, as its own channel key would (HID++ `0x1814`). See
    /// [`Action::easy_switch_host`].
    ///
    /// A channel that has no paired computer is refused before anything is
    /// sent, but only on a device that reports its channels (`0x1815`
    /// HostsInfo). One with `0x1814` alone, like the MX Master 3, cannot be
    /// checked: the request is sent, and the device may leave this computer
    /// until its own channel key brings it back.
    EasySwitchChannel1,
    /// Move the device to its second Easy-Switch channel.
    EasySwitchChannel2,
    /// Move the device to its third Easy-Switch channel.
    EasySwitchChannel3,
    /// Toggle global smooth scrolling between `Selective` and `Off`.
    ToggleSmoothScroll,
    /// Synthesise a primary double-click.
    DoubleClick,
    /// Synthesise a primary triple-click.
    TripleClick,
    /// Toggle system microphone mute state.
    ToggleMicMute,
    /// Mute the system microphone.
    MuteMic,
    /// Unmute the system microphone.
    UnmuteMic,
    /// Zoom in (`Ctrl+=` / `Cmd+=`).
    ZoomIn,
    /// Zoom out (`Ctrl+-` / `Cmd+-`).
    ZoomOut,
    /// Reset zoom to 100% (`Ctrl+0` / `Cmd+0`).
    ZoomReset,
    /// Increase creative brush or tool size (`]`).
    BrushSizeUp,
    /// Decrease creative brush or tool size (`[`).
    BrushSizeDown,
    /// Increase display brightness.
    BrightnessUp,
    /// Decrease display brightness.
    BrightnessDown,
    /// Cycle the keyboard's HID++ `0x1982` backlight effect.
    CycleBacklightEffect,
    /// Step the keyboard's HID++ `0x1982` backlight brightness up.
    BacklightLevelUp,
    /// Step the keyboard's HID++ `0x1982` backlight brightness down.
    BacklightLevelDown,
    /// Toggle the keyboard's Fn-lock state.
    ToggleFnLock,
    /// Close the active window (`Alt+F4` / `Cmd+Q`).
    CloseWindow,
    /// Maximize the active window (`Win+Up`).
    MaximizeWindow,
    /// Minimize the active window (`Win+Down`).
    MinimizeWindow,
    /// Snap the active window to the left half of the monitor (`Win+Left`).
    SnapWindowLeft,
    /// Snap the active window to the right half of the monitor (`Win+Right`).
    SnapWindowRight,
    /// Move the active window to the next monitor (`Win+Shift+Right`).
    MoveWindowNextMonitor,
    /// Open the persistent application switcher (`Ctrl+Alt+Tab`).
    SwitchApplications,
    /// Open the system emoji picker (`Win+.`).
    EmojiPicker,
    /// Start system voice typing (`Win+H`).
    VoiceTyping,
    /// Open the system notification center (`Win+N`).
    NotificationCenter,
    /// Open system search (`Win+S`).
    WindowsSearch,
    /// Switch to the next keyboard input language (`Win+Space`).
    SwitchInputLanguage,
    /// Launch the system calculator (`VK_LAUNCH_APP2`).
    OpenCalculator,
    /// Launch File Explorer (`Win+E`).
    OpenFileExplorer,
    /// Open System Settings (`Win+I`).
    OpenWindowsSettings,
    /// Click a mouse button while holding one or more keyboard modifiers.
    ModifiedClick(ModifiedClick),
    /// Open a nested Actions Ring sub-ring by its configured identifier.
    OpenSubRing(String),
    /// Toggle cross-machine Flow on or off.
    FlowToggle,
    /// Switch devices and focus to the next connected Flow computer.
    FlowNextPeer,
    /// Switch devices and focus directly to the named Flow computer.
    FlowSwitchPeer(String),
    /// Return from a nested Actions Ring sub-ring directly to the root Main Ring.
    OpenMainRing,
    /// Run a named reusable Smart Action from [`crate::config::Config::smart_actions`].
    RunSmartAction(String),
    /// Quick-click toggles between two saved DPI slots; holding and dragging
    /// horizontally scrubs live sensor DPI with a floating OSD slider.
    InteractiveDpiControl,
    /// Step through the active `0x4600 Crown` rotary `tool_cycle` and flash
    /// the Crown touch preview HUD.
    CycleCrownTool,
    /// Launch or focus the FluentLogi desktop settings window.
    OpenFluentLogi,
    /// Open the keyboard context menu (`VK_APPS` / HID usage `0x65`).
    ContextMenu,
    /// Stop media playback (`VK_MEDIA_STOP`).
    MediaStop,
    /// Open the system default email client (`VK_LAUNCH_MAIL`).
    OpenDefaultMail,
    /// Open the system default media player (`VK_LAUNCH_MEDIA_SELECT`).
    OpenMediaPlayer,
    /// Minimize all open desktop windows (`Win+M`).
    MinimizeAllWindows,
    /// Sign out of the current desktop session (guarded against accidental clicks).
    SignOut,
    /// Hibernate the computer to disk.
    Hibernate,
    /// Shut down the computer cleanly (guarded against accidental clicks).
    ShutDown,
    /// Continuous 2D free-angle wheel pan while held.
    Pan2D,
    /// Continuous Windows Touch Injection (`0x1002a`) pan while held.
    PanTouch,
    /// Creative Hand-tool (`0x10087`) `Space + Left Drag` pan while held.
    PanSpaceDrag,
    /// Counter-clockwise or left rotation step.
    RotateLeft,
    /// Clockwise or right rotation step.
    RotateRight,
    /// Dual-axis (`0x10029`) vertical zoom and horizontal rotate while held.
    ZoomRotate2D,
    /// Media playback seek fast-forward.
    MediaFastForward,
    /// Media playback seek rewind.
    MediaRewind,
    /// 3D IMU gyro (`0x1a01`) presenter air-mouse pointer control while held.
    /// Appended last - variant order is wire format.
    PresenterAirMouse,
}

/// Which of a held chord's keys stay down for the lifetime of the press.
///
/// Both shapes hold the chord's modifiers; they differ in the ordinary key.
/// See [`Action::held_chord`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeldKeys {
    /// Modifiers and ordinary key alike stay down
    /// ([`Action::HoldShortcut`]).
    WholeChord,
    /// The modifiers stay down and the ordinary key is tapped once as the
    /// hold starts, unless another hold already keeps that key down
    /// ([`Action::TapKeyHoldingModifiers`]).
    ModifiersOnly,
}

/// One step in a [`Action::Workflow`]. A workflow is a `Vec<WorkflowStep>`
/// executed in order by the inject layer; `Delay` introduces a pause between
/// the surrounding steps.
///
/// `PressKey` reuses [`KeyCombo`] (the same model as [`Action::CustomShortcut`])
/// so a step can press a key chord. The other variants mirror their standalone
/// [`Action`] counterparts.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum WorkflowStep {
    /// Type a unicode string (see [`Action::TypeText`]).
    TypeText(String),
    /// Press a key chord (see [`Action::CustomShortcut`] / [`KeyCombo`]).
    PressKey(KeyCombo),
    /// Wait `millis` milliseconds before the next step.
    Delay {
        /// Pause length in milliseconds.
        millis: u64,
    },
    /// Run an AppleScript (see [`Action::RunAppleScript`]).
    RunAppleScript(String),
    /// Run a shell command (see [`Action::RunShellCommand`]).
    RunShellCommand(String),
    /// Click a physical mouse button.
    ClickMouse(MouseButton),
    /// Open an application, folder, filesystem path, or URL.
    OpenApplication(ApplicationTarget),
    /// Replay a recorded key/mouse down-up timeline with configurable timing.
    /// Appended last - variant order is wire format.
    InputSequence {
        /// Ordered down/up edges and recorded pauses.
        events: Vec<crate::smart_actions::SequenceEvent>,
        /// How pauses between events are replayed.
        timing: crate::smart_actions::SequenceTiming,
    },
    /// Open a validated `https://`, `http://`, or `mailto:` URL in the system handler.
    OpenUrl(String),
    /// Focus, launch, snap, minimize, maximize, or close an application window.
    WindowManagement {
        /// Optional application selector (`exe:<name>` or `app:<alias>`); `None` targets the active window.
        target_app: Option<String>,
        /// Window operation to perform.
        operation: crate::smart_actions::WindowManagementOp,
    },
    /// Execute a built-in system, media, microphone, or capture action inside a Smart Action.
    SystemAction(Box<Action>),
    /// Execute a native Logitech hardware or Flow operation inside a Smart Action.
    DeviceControl {
        /// Optional target device config key (`None` targets the firing or active device).
        device_key: Option<String>,
        /// Hardware or Flow operation to execute.
        operation: crate::smart_actions::DeviceWorkflowOp,
    },
}

/// X-macro table of every payload-free [`Action`] variant.
///
/// Each row is `Variant "Label" "i18n.key" Category Icon`, optionally followed
/// by `not_pickable` for a row [`Action::catalog`] must omit. This is the single
/// place a plain action is declared; payload-carrying variants (`SetDpiPreset`,
/// `CustomShortcut`, …) build their label/category/icon from their payload and
/// keep hand-written arms alongside the generated ones instead.
///
/// `macro_rules!` can only emit items into the module it is invoked from, so
/// this table doesn't generate code itself - it forwards its rows verbatim to
/// a `$callback!` macro chosen by the caller. `action.rs` (below) uses it to
/// derive [`Action::label`], [`Action::category`], and [`Action::catalog`];
/// `action_ring::icon` uses it to derive [`ActionRingIcon::for_action`](
/// super::action_ring::ActionRingIcon::for_action). Row order is
/// [`Action::catalog`]'s output order, grouped by category to match the
/// popover section layout - edit rows here only, never in a callback's match.
macro_rules! for_each_unit_action {
    ($callback:ident) => {
        $callback! {
            // Mouse
            LeftClick "Left Click" "actions.left_click" Mouse MouseLeft,
            RightClick "Right Click" "actions.right_click" Mouse MouseRight,
            MiddleClick "Middle Click" "actions.middle_click" Mouse Mouse,
            MouseBack "Back (Button 4)" "actions.back_button_4" Mouse MouseBack,
            MouseForward "Forward (Button 5)" "actions.forward_button_5" Mouse MouseForward,
            DoubleClick "Double Click" "actions.double_click" Mouse Pointer,
            TripleClick "Triple Click" "actions.triple_click" Mouse Pointer,
            PresenterAirMouse "Air Mouse Pointer (3D Gyro)" "actions.presenter_air_mouse" Mouse Pointer,
            GShift "MX-Shift / G-Shift (Hold)" "actions.g_shift_hold" Mouse Layers not_pickable,
            // Editing
            Copy "Copy" "common.copy" Editing Copy,
            Paste "Paste" "common.paste" Editing Paste,
            Cut "Cut" "common.cut" Editing Cut,
            Undo "Undo" "common.undo" Editing Undo,
            Redo "Redo" "common.redo" Editing Redo,
            SelectAll "Select All" "common.select_all" Editing SelectAll,
            Find "Find" "actions.find" Editing Search,
            Save "Save" "common.save" Editing Save,
            ZoomIn "Zoom In" "actions.zoom_in" Editing Search,
            ZoomOut "Zoom Out" "actions.zoom_out" Editing Search,
            ZoomReset "Reset Zoom" "actions.zoom_reset" Editing Search,
            BrushSizeUp "Increase Brush Size" "actions.brush_size_up" Editing Palette,
            BrushSizeDown "Decrease Brush Size" "actions.brush_size_down" Editing Palette,
            RotateLeft "Rotate Left" "actions.rotate_left" Editing Undo,
            RotateRight "Rotate Right" "actions.rotate_right" Editing Redo,
            ZoomRotate2D "Zoom & Rotate (2D)" "actions.zoom_rotate_2d" Editing Search,
            PanSpaceDrag "Hand Tool Pan (Space + Drag)" "actions.pan_space_drag" Editing Palette,
            // Browser
            BrowserBack "Browser Back" "actions.browser_back" Browser ArrowLeft,
            BrowserForward "Browser Forward" "actions.browser_forward" Browser ArrowRight,
            NewTab "New Tab" "actions.new_tab" Browser NewTab,
            CloseTab "Close Tab" "actions.close_tab" Browser CloseTab,
            ReopenTab "Reopen Tab" "actions.reopen_tab" Browser ReopenTab,
            NextTab "Next Tab" "actions.next_tab" Browser NextTab,
            PrevTab "Previous Tab" "actions.previous_tab" Browser PreviousTab,
            ReloadPage "Reload Page" "actions.reload_page" Browser Reload,
            // Navigation
            MissionControl "Mission Control" "actions.mission_control" Navigation Grid,
            AppExpose "App Exposé" "actions.app_expose" Navigation Layers,
            PreviousDesktop "Previous Desktop" "actions.previous_desktop" Navigation PreviousDesktop,
            NextDesktop "Next Desktop" "actions.next_desktop" Navigation NextDesktop,
            ShowDesktop "Show Desktop" "actions.show_desktop" Navigation Monitor,
            LaunchpadShow "Launchpad" "actions.launchpad" Navigation Applications,
            CloseWindow "Close Window" "actions.close_window" Navigation CloseTab,
            MaximizeWindow "Maximize Window" "actions.maximize_window" Navigation Monitor,
            MinimizeWindow "Minimize Window" "actions.minimize_window" Navigation Monitor,
            SnapWindowLeft "Snap Window Left" "actions.snap_window_left" Navigation PreviousDesktop,
            SnapWindowRight "Snap Window Right" "actions.snap_window_right" Navigation NextDesktop,
            MoveWindowNextMonitor "Move Window to Next Monitor" "actions.move_window_next_monitor" Navigation Monitor,
            MinimizeAllWindows "Minimize All Windows" "actions.minimize_all_windows" Navigation Monitor,
            SwitchApplications "Switch Applications" "actions.switch_applications" Navigation Applications,
            // System
            None "Do Nothing" "pointer.do_nothing" System Ban,
            OpenFluentLogi "Open FluentLogi" "actions.open_fluentlogi" System Settings,
            ContextMenu "Context Menu" "actions.context_menu" System Applications,
            OpenDefaultMail "Open Default Email" "actions.open_default_mail" System Folder,
            OpenMediaPlayer "Open Media Player" "actions.open_media_player" System Play,
            CycleCrownTool "Cycle Crown Tool" "actions.cycle_crown_tool" System Refresh,
            LockScreen "Lock Screen" "actions.lock_screen" System Lock,
            Screenshot "Screenshot" "actions.screenshot" System Camera,
            CaptureRegion "Capture Region" "actions.capture_region" System Camera,
            Sleep "Sleep" "actions.sleep" System Monitor,
            SignOut "Sign Out" "actions.sign_out" System Lock,
            Hibernate "Hibernate" "actions.hibernate" System Monitor,
            ShutDown "Shut Down" "actions.shut_down" System Ban,
            BrightnessUp "Brightness Up" "actions.brightness_up" System Monitor,
            BrightnessDown "Brightness Down" "actions.brightness_down" System Monitor,
            CycleBacklightEffect "Cycle Backlight Effect" "actions.cycle_backlight_effect" System Star,
            BacklightLevelUp "Backlight Brightness Up" "actions.backlight_level_up" System Star,
            BacklightLevelDown "Backlight Brightness Down" "actions.backlight_level_down" System Star,
            ToggleFnLock "Toggle Fn Lock" "actions.toggle_fn_lock" System Keyboard,
            EmojiPicker "Emoji Picker" "actions.emoji_picker" System Heart,
            VoiceTyping "Voice Typing" "actions.voice_typing" System Volume,
            NotificationCenter "Notification Center" "actions.notification_center" System Bell,
            WindowsSearch "System Search" "actions.system_search" System Search,
            SwitchInputLanguage "Switch Input Language" "actions.switch_input_language" System Globe,
            OpenCalculator "Open Calculator" "actions.open_calculator" System Applications,
            OpenFileExplorer "Open File Explorer" "actions.open_file_explorer" System Folder,
            OpenWindowsSettings "Open System Settings" "actions.open_system_settings" System Settings,
            ShowActionsRing "Actions Ring" "action_ring.actions_ring" System ActionsRing,
            OpenMainRing "Back to main ring" "action_ring.back_to_main_ring" System ActionsRing not_pickable,
            PreviousKeypadPage "Previous Keypad Page" "actions.previous_keypad_page" System PreviousTab,
            NextKeypadPage "Next Keypad Page" "actions.next_keypad_page" System NextTab,
            EasySwitchChannel1 "Easy-Switch Channel 1" "actions.easy_switch_channel_1" System Channel1,
            EasySwitchChannel2 "Easy-Switch Channel 2" "actions.easy_switch_channel_2" System Channel2,
            EasySwitchChannel3 "Easy-Switch Channel 3" "actions.easy_switch_channel_3" System Channel3,
            FlowToggle "Toggle Flow" "actions.flow_toggle" System Globe,
            FlowNextPeer "Flow: Next Computer" "actions.flow_next_peer" System NextDesktop,
            // Media
            PlayPause "Play / Pause" "actions.play_pause" Media Play,
            MediaStop "Stop Media" "actions.media_stop" Media Ban,
            NextTrack "Next Track" "actions.next_track" Media NextTrack,
            PrevTrack "Previous Track" "actions.previous_track" Media PreviousTrack,
            MediaFastForward "Fast Forward" "actions.media_fast_forward" Media NextTrack,
            MediaRewind "Rewind" "actions.media_rewind" Media PreviousTrack,
            VolumeUp "Volume Up" "actions.volume_up" Media Volume,
            VolumeDown "Volume Down" "actions.volume_down" Media VolumeDown,
            MuteVolume "Mute" "actions.mute" Media Mute,
            ToggleMicMute "Toggle Microphone Mute" "actions.toggle_mic_mute" Media Mute,
            MuteMic "Mute Microphone" "actions.mute_mic" Media Mute,
            UnmuteMic "Unmute Microphone" "actions.unmute_mic" Media Volume,
            // DPI
            CycleDpiPresets "Cycle DPI Presets" "pointer.cycle_dpi_presets" Dpi Gauge,
            InteractiveDpiControl "Interactive Pointer Speed" "pointer.interactive_dpi_control" Dpi Gauge,
            NextDpiPreset "Next DPI Preset" "pointer.next_dpi_preset" Dpi ArrowUp,
            PreviousDpiPreset "Previous DPI Preset" "pointer.previous_dpi_preset" Dpi ArrowDown,
            DpiShift "DPI Shift (Hold)" "pointer.dpi_shift" Dpi Gauge not_pickable,
            ToggleSmartShift "Toggle SmartShift" "pointer.toggle_smartshift" Dpi Refresh,
            TogglePrecisionMode "Precision Mode" "pointer.precision_mode" Dpi Gauge,
            // Scroll
            ScrollUp "Scroll Up" "actions.scroll_up" Scroll ArrowUp,
            ScrollDown "Scroll Down" "actions.scroll_down" Scroll ArrowDown,
            HorizontalScrollLeft "Scroll Left" "actions.scroll_left" Scroll ScrollLeft,
            HorizontalScrollRight "Scroll Right" "actions.scroll_right" Scroll ScrollRight,
            Pan2D "Pan (2D Wheel)" "actions.pan_2d" Scroll Grid,
            PanTouch "Touch Pan (2D)" "actions.pan_touch" Scroll Grid,
            ToggleSmoothScroll "Toggle Smooth Scrolling" "pointer.toggle_smooth_scrolling" Scroll Refresh,
        }
    };
}
pub(super) use for_each_unit_action;

/// Builds `label`, `translation_key`, `category`, and `catalog` from
/// [`for_each_unit_action!`]'s rows, splicing in the hand-written arms for
/// payload-carrying variants so each generated `match` still covers every
/// [`Action`] variant exhaustively.
macro_rules! derive_action_core {
    ( $( $variant:ident $label:literal $translation_key:literal $category:ident $icon:ident $( $tag:ident )? ),* $(,)? ) => {
        impl Action {
            /// Display label for the popover row.
            ///
            /// Returns `String` rather than `&str` so parameterized variants (e.g.
            /// `SetDpiPreset(i)`, `CustomShortcut(s)`) can build a label that
            /// includes their payload.
            #[must_use]
            pub fn label(&self) -> String {
                match self {
                    $( Action::$variant => $label.into(), )*
                    Action::SetDpiPreset(i) => format!("DPI Preset {}", i + 1),
                    Action::CustomShortcut(combo) => combo.rendered_label(),
                    Action::TypeText(s) => format!("Type \"{s}\""),
                    Action::RunAppleScript(_) => "Run AppleScript".into(),
                    Action::RunShellCommand(_) => "Run Command".into(),
                    Action::Workflow(steps) => format!("Workflow ({} steps)", steps.len()),
                    Action::OpenApplication(target) => format!("Open {}", target.display_name()),
                    Action::HoldShortcut(combo) => format!("Hold {}", combo.rendered_label()),
                    Action::TapKeyHoldingModifiers(combo) => match combo.rendered_modifiers() {
                        Some(modifiers) => {
                            format!("Hold {modifiers}, tap {}", combo.rendered_key())
                        }
                        None => format!("Tap {}", combo.rendered_key()),
                    },
                    Action::HoldModifier(mods) => format!("Hold {}", mods.rendered_label()),
                    Action::ModifiedClick(spec) => spec.rendered_label(),
                    Action::OpenSubRing(id) => format!("Sub-Ring: {id}"),
                    Action::FlowSwitchPeer(peer) => format!("Flow: Switch to {peer}"),
                    Action::RunSmartAction(id) => format!("Smart Action: {id}"),
                }
            }

            /// Stable catalog key for a payload-free action label.
            ///
            /// Payload-carrying actions return `None`: their display text needs
            /// interpolation or contains user data and cannot be represented by
            /// a key alone.
            #[must_use]
            pub fn translation_key(&self) -> Option<&'static str> {
                match self {
                    $( Action::$variant => Some($translation_key), )*
                    Action::SetDpiPreset(_)
                    | Action::CustomShortcut(_)
                    | Action::TypeText(_)
                    | Action::RunAppleScript(_)
                    | Action::RunShellCommand(_)
                    | Action::Workflow(_)
                    | Action::OpenApplication(_)
                    | Action::HoldShortcut(_)
                    | Action::TapKeyHoldingModifiers(_)
                    | Action::HoldModifier(_)
                    | Action::ModifiedClick(_)
                    | Action::OpenSubRing(_)
                    | Action::FlowSwitchPeer(_)
                    | Action::RunSmartAction(_) => None,
                }
            }

            /// Resolve the stable key for a payload-free English action label.
            ///
            /// The Actions Ring wire contract carries this English label for
            /// compatibility with older helpers. The overlay converts it at
            /// the localization boundary rather than changing the wire value.
            #[must_use]
            pub fn translation_key_for_label(label: &str) -> Option<&'static str> {
                match label {
                    $( $label => Some($translation_key), )*
                    _ => None,
                }
            }

            /// Which [`Category`] this action belongs to, used for popover grouping.
            #[must_use]
            pub fn category(&self) -> Category {
                match self {
                    $( Action::$variant => Category::$category, )*
                    // CustomShortcut is assigned to Editing so it doesn't need a
                    // separate arm (it's not in the picker catalog).
                    Action::CustomShortcut(_)
                    | Action::TypeText(_)
                    | Action::RunAppleScript(_)
                    | Action::RunShellCommand(_)
                    | Action::Workflow(_)
                    | Action::RunSmartAction(_)
                    | Action::HoldShortcut(_)
                    | Action::TapKeyHoldingModifiers(_)
                    | Action::HoldModifier(_) => Category::Editing,
                    Action::SetDpiPreset(_) => Category::Dpi,
                    Action::ModifiedClick(_) => Category::Mouse,
                    Action::OpenApplication(_)
                    | Action::OpenSubRing(_)
                    | Action::FlowSwitchPeer(_) => Category::System,
                }
            }

            /// All pickable actions in a deterministic order.
            ///
            /// [`Action::CustomShortcut`] is intentionally excluded - it is opened via
            /// "Record shortcut…" (P1.3), not selected from the catalog. Table rows
            /// tagged `not_pickable` are excluded from the catalog the same way.
            #[must_use]
            pub fn catalog() -> Vec<Action> {
                [ $( derive_action_core!(@item $variant $( $tag )?) ),* ]
                    .into_iter()
                    .flatten()
                    .collect()
            }
        }
    };
    (@item $variant:ident) => {
        Some(Action::$variant)
    };
    (@item $variant:ident not_pickable) => {
        None
    };
}

for_each_unit_action!(derive_action_core);

impl Action {
    /// The zero-based Easy-Switch channel this action moves its device to,
    /// or `None` for any other action.
    #[must_use]
    pub fn easy_switch_host(&self) -> Option<u8> {
        match self {
            Self::EasySwitchChannel1 => Some(0),
            Self::EasySwitchChannel2 => Some(1),
            Self::EasySwitchChannel3 => Some(2),
            _ => None,
        }
    }

    /// Whether this action acts on the device that fired it, so a trigger
    /// that cannot name its device - a global function-key binding, which
    /// any keyboard may send - must not bind it: the selected device would
    /// stand in for the keyboard that was pressed.
    #[must_use]
    pub fn needs_firing_device(&self) -> bool {
        Self::NEEDS_FIRING_DEVICE.contains(self)
    }

    /// Every action [`Self::needs_firing_device`] holds for.
    pub const NEEDS_FIRING_DEVICE: [Self; 8] = [
        Self::EasySwitchChannel1,
        Self::EasySwitchChannel2,
        Self::EasySwitchChannel3,
        Self::CycleBacklightEffect,
        Self::BacklightLevelUp,
        Self::BacklightLevelDown,
        Self::ToggleFnLock,
        Self::CycleCrownTool,
    ];

    /// Whether executing this power action requires double-press or confirmation
    /// protection against accidental mouse clicks (`SignOut` and `ShutDown`).
    #[must_use]
    pub const fn requires_power_confirmation(&self) -> bool {
        matches!(self, Self::SignOut | Self::ShutDown)
    }

    /// Whether this action locks, suspends, logs off, or powers down the host session.
    #[must_use]
    pub const fn is_destructive_power_action(&self) -> bool {
        matches!(
            self,
            Self::SignOut | Self::Hibernate | Self::ShutDown | Self::Sleep | Self::LockScreen
        )
    }

    /// Raw-XY step distance (in device travel units) for continuous proportional
    /// gesture scrubbing, or `None` when the action uses discrete swipe steps.
    #[must_use]
    pub const fn continuous_gesture_step(&self) -> Option<i32> {
        match self {
            Self::VolumeUp
            | Self::VolumeDown
            | Self::BrightnessUp
            | Self::BrightnessDown
            | Self::ScrollUp
            | Self::ScrollDown
            | Self::HorizontalScrollLeft
            | Self::HorizontalScrollRight
            | Self::BrushSizeUp
            | Self::BrushSizeDown => Some(45),
            Self::RotateLeft | Self::RotateRight => Some(60),
            Self::ZoomIn
            | Self::ZoomOut
            | Self::PrevTab
            | Self::NextTab
            | Self::Undo
            | Self::Redo
            | Self::BacklightLevelUp
            | Self::BacklightLevelDown => Some(110),
            _ => None,
        }
    }

    /// The chord whose output must remain down until the originating press
    /// ends, together with which of its keys stay down. `None` for an
    /// instantaneous action.
    #[must_use]
    pub fn held_chord(&self) -> Option<(&KeyCombo, HeldKeys)> {
        match self {
            Self::HoldShortcut(combo) => Some((combo, HeldKeys::WholeChord)),
            Self::TapKeyHoldingModifiers(combo) => Some((combo, HeldKeys::ModifiersOnly)),
            _ => None,
        }
    }

    /// The bare modifiers whose output must remain down until the originating
    /// press ends, or `None` for actions that hold a chord or nothing.
    #[must_use]
    pub fn held_modifier(&self) -> Option<BareModifiers> {
        match self {
            Self::HoldModifier(mods) => Some(*mods),
            _ => None,
        }
    }

    /// Whether holding this action drives continuous 2D cursor, wheel, or touch
    /// motion (`Pan2D`, `PanTouch`, `PanSpaceDrag`, or `ZoomRotate2D`).
    #[must_use]
    pub const fn is_continuous_2d_hold(&self) -> bool {
        matches!(
            self,
            Self::Pan2D | Self::PanTouch | Self::PanSpaceDrag | Self::ZoomRotate2D
        )
    }

    /// Whether holding this action drives the `0x1a01` 3D IMU gyro air-mouse pointer.
    #[must_use]
    pub const fn is_presenter_air_mouse(&self) -> bool {
        matches!(self, Self::PresenterAirMouse)
    }

    /// Whether holding this media track action (`NextTrack` / `PrevTrack`) can
    /// transition into hold-to-seek (`MediaFastForward` / `MediaRewind`).
    #[must_use]
    pub const fn is_hold_seek_media_track(&self) -> bool {
        matches!(self, Self::NextTrack | Self::PrevTrack)
    }

    /// Whether the action lasts as long as its press. Only a source that
    /// delivers both edges can run it, so the catalog leaves these out.
    #[must_use]
    pub fn is_held(&self) -> bool {
        self.held_chord().is_some()
            || self.held_modifier().is_some()
            || matches!(self, Self::DpiShift | Self::GShift)
    }
}
