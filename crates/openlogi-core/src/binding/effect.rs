//! A platform-neutral synthesis IR.
//!
//! [`Action`] has one variant per user-facing behaviour (52 of them), but the
//! three `openlogi-inject` backends don't care about most of that
//! granularity - they care about *mechanism*: "press this chord", "click
//! this mouse button", "fire this media key", "there is no portable way to
//! do this, use the OS-specific path". [`Action::effect`] is the single
//! exhaustive match that sorts every variant into one of those buckets, so
//! each backend matches on ~10-variant [`Effect`] instead of re-deriving the
//! full `Action` vocabulary three times.
//!
//! [`Shortcut`], [`MediaKey`], and [`NativeAction`] are semantic, not
//! mechanical: the same named shortcut is not the same chord on every OS
//! (`BrowserBack` is ⌘\[ on macOS, Alt+Left on Linux, and a dedicated
//! virtual key with no modifier on Windows), so each backend owns its own
//! lookup table from these enums to its platform's key/API. The
//! exhaustiveness check on those enums is what keeps all three backends
//! honest when a variant is added - a backend that forgets a case fails to
//! compile rather than silently no-op-ing.

use serde::{Deserialize, Serialize};

use super::action::{Action, ModifiedClick, WorkflowStep};
use super::key_combo::{KeyCombo, KeyboardUsage};
use super::modifiers::Modifiers;

const CONTEXT_MENU_KEY: KeyCombo = match KeyboardUsage::try_new(0x65) {
    Ok(usage) => KeyCombo::new(Modifiers::empty(), usage),
    Err(_) => unreachable!(),
};

/// What firing an [`Action`] should do, independent of platform.
///
/// `openlogi_inject`'s per-OS backends match on this instead of on
/// [`Action`] directly.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect<'a> {
    /// Suppress the input entirely: no OS event at all.
    None,
    /// Synthesise a physical mouse button click.
    Click(MouseButton),
    /// Synthesise a multi-click sequence (such as double-click or triple-click).
    MultiClick {
        /// Physical mouse button to click.
        button: MouseButton,
        /// Number of rapid clicks to emit.
        count: u8,
    },
    /// Synthesise a mouse button click with keyboard modifiers held around it.
    ModifiedClick(ModifiedClick),
    /// Fire a named shortcut. Each backend maps this to its own platform
    /// chord (or, for the rare shortcut with no chord at all on some OS, a
    /// dedicated native code path) - see that backend's `combo` table.
    Shortcut(Shortcut),
    /// Press an already-resolved keyboard chord: a user-recorded
    /// [`Action::CustomShortcut`], or a workflow's `PressKey` step.
    Key(&'a KeyCombo),
    /// A user-recorded chord whose output is held by a lifecycle-aware
    /// runtime. A one-shot executor treats this as [`Effect::Key`] so direct
    /// dispatch remains balanced when no matching release can arrive.
    ///
    /// Which keys the runtime actually holds is the action's business, not
    /// the backend's: [`Action::HoldShortcut`] holds the whole chord while
    /// [`Action::TapKeyHoldingModifiers`] holds only the modifiers. Both
    /// degrade to the same balanced chord tap here, so the split lives in
    /// [`Action::held_chord`] rather than in this IR.
    HeldKey(&'a KeyCombo),
    /// Synthesise one scroll tick. `dx`/`dy` are unit direction (-1/0/1);
    /// each backend applies its own tick magnitude.
    Scroll {
        /// Horizontal direction: -1 left, 1 right, 0 none.
        dx: i8,
        /// Vertical direction: -1 down, 1 up, 0 none.
        dy: i8,
    },
    /// Fire a media/volume key. Every backend reaches these through a
    /// dedicated OS mechanism rather than an ordinary keyboard chord.
    Media(MediaKey),
    /// A window-manager or power action with no shared cross-platform
    /// chord - each backend has its own dedicated handling, which may be a
    /// debug-logged no-op where the OS has no equivalent at all.
    Native(NativeAction),
    /// A power-user scripting escape hatch.
    Script(Script<'a>),
    /// Type this text via unicode input.
    Text(&'a str),
    /// Handled entirely by the agent/hook layer - DPI presets, SmartShift,
    /// the Actions Ring, and launching an application. The injector logs
    /// and does nothing.
    ///
    /// [`Action::OpenApplication`] is included here even though
    /// `openlogi_inject::execute` does open it: that happens in the
    /// platform-independent dispatcher *before* a backend ever sees the
    /// action (the config target is opened via the `opener` crate, not
    /// through any per-OS synthesis path), so from a backend's point of
    /// view it is exactly as much a no-op as the DPI actions.
    ///
    /// [`Action::HoldModifier`] is here because the agent holds its modifiers
    /// for the lifetime of the press (`openlogi_inject::press_hold_modifier`),
    /// so a one-shot dispatch has nothing to post.
    AgentSide,
}

/// A physical mouse button an [`Effect::Click`] should press.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MouseButton {
    /// Primary button.
    Left,
    /// Secondary button.
    Right,
    /// Wheel-click button.
    Middle,
    /// Extra "back" side button (button 4).
    Back,
    /// Extra "forward" side button (button 5).
    Forward,
}

impl MouseButton {
    /// Human-readable English label for a click of this mouse button.
    #[must_use]
    pub const fn click_label(self) -> &'static str {
        match self {
            Self::Left => "Left Click",
            Self::Right => "Right Click",
            Self::Middle => "Middle Click",
            Self::Back => "Back Click",
            Self::Forward => "Forward Click",
        }
    }
}

/// A named shortcut whose chord is the same *concept* on every OS but not
/// the same keys.
///
/// Each backend owns a `Shortcut -> KeyCombo` table (plus, for the couple of
/// shortcuts a given OS has no ordinary chord for, a small override) rather
/// than sharing one table - see the per-backend `combo`/`press_shortcut`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, strum::VariantArray)]
pub enum Shortcut {
    /// Copy the selection.
    Copy,
    /// Paste from the clipboard.
    Paste,
    /// Cut the selection.
    Cut,
    /// Undo the last action.
    Undo,
    /// Redo the last undone action.
    Redo,
    /// Select all content.
    SelectAll,
    /// Open find/search.
    Find,
    /// Save the current document.
    Save,
    /// Navigate backward in browser history.
    BrowserBack,
    /// Navigate forward in browser history.
    BrowserForward,
    /// Open a new tab.
    NewTab,
    /// Close the current tab.
    CloseTab,
    /// Reopen the last closed tab.
    ReopenTab,
    /// Switch to the next tab.
    NextTab,
    /// Switch to the previous tab.
    PrevTab,
    /// Reload the current page.
    ReloadPage,
    /// Zoom in.
    ZoomIn,
    /// Zoom out.
    ZoomOut,
    /// Reset zoom to 100%.
    ZoomReset,
    /// Increase brush or tool size.
    BrushSizeUp,
    /// Decrease brush or tool size.
    BrushSizeDown,
}

impl Shortcut {
    /// Every named shortcut, in declaration order.
    ///
    /// `#[derive(strum::VariantArray)]` generates this straight from the
    /// enum's variant list at compile time, so it cannot go stale the way a
    /// hand-written array literal could: there is no second, independently
    /// editable list for it to drift from - a variant that's missing here
    /// would mean the enum itself doesn't have it. The single shared
    /// iteration source for each backend's `Shortcut -> KeyCombo`
    /// table-completeness test.
    pub const ALL: &'static [Shortcut] = <Shortcut as strum::VariantArray>::VARIANTS;
}

/// A media/volume key.
///
/// Every backend reaches these through a dedicated OS mechanism - NX
/// system-defined keys on macOS, MPRIS/XF86 keys on Linux, dedicated media
/// virtual keys on Windows - rather than an ordinary keyboard chord.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MediaKey {
    /// Toggle play/pause.
    PlayPause,
    /// Stop media playback.
    Stop,
    /// Skip to the next track.
    NextTrack,
    /// Go back to the previous track.
    PrevTrack,
    /// Seek forward within the current media stream.
    FastForward,
    /// Seek backward within the current media stream.
    Rewind,
    /// Increase system volume.
    VolumeUp,
    /// Decrease system volume.
    VolumeDown,
    /// Toggle system mute.
    Mute,
}

/// A window-manager or power action with no shared cross-platform chord.
///
/// Each backend reaches it through its own dedicated OS API - or, where the
/// OS has no equivalent at all, a debug-logged no-op.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NativeAction {
    /// Show all windows across spaces (macOS Mission Control).
    MissionControl,
    /// Show all windows of the frontmost app (macOS App Exposé).
    AppExpose,
    /// Switch to the previous desktop/space.
    PreviousDesktop,
    /// Switch to the next desktop/space.
    NextDesktop,
    /// Hide all windows to reveal the desktop.
    ShowDesktop,
    /// Open the application launcher.
    LaunchpadShow,
    /// Lock the screen.
    LockScreen,
    /// Capture a full-screen screenshot.
    Screenshot,
    /// Capture a selected screen region.
    CaptureRegion,
    /// Put the computer to sleep.
    Sleep,
    /// Increase display brightness.
    BrightnessUp,
    /// Decrease display brightness.
    BrightnessDown,
    /// Close the active window.
    CloseWindow,
    /// Maximize the active window.
    MaximizeWindow,
    /// Minimize the active window.
    MinimizeWindow,
    /// Snap the active window to the left half of the display.
    SnapWindowLeft,
    /// Snap the active window to the right half of the display.
    SnapWindowRight,
    /// Move the active window to the next monitor.
    MoveWindowNextMonitor,
    /// Open the persistent application switcher view.
    SwitchApplications,
    /// Open the system emoji picker.
    EmojiPicker,
    /// Start system voice typing / dictation.
    VoiceTyping,
    /// Open the system notification center.
    NotificationCenter,
    /// Open system search.
    WindowsSearch,
    /// Switch to the next keyboard input language.
    SwitchInputLanguage,
    /// Launch the system calculator.
    OpenCalculator,
    /// Launch the system file manager.
    OpenFileExplorer,
    /// Open the system settings application.
    OpenWindowsSettings,
    /// Open the system default email client.
    OpenDefaultMail,
    /// Open the system default media player.
    OpenMediaPlayer,
    /// Minimize all open desktop windows (`Win+M`).
    MinimizeAllWindows,
    /// Sign out of the current desktop session.
    SignOut,
    /// Hibernate the computer to disk.
    Hibernate,
    /// Shut down the computer cleanly.
    ShutDown,
}

/// A power-user scripting escape hatch, borrowed from the originating
/// [`Action::RunAppleScript`], [`Action::RunShellCommand`], or
/// [`Action::Workflow`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Script<'a> {
    /// Run an AppleScript source string. macOS-only; other backends warn.
    AppleScript(&'a str),
    /// Run a shell command string.
    ShellCommand(&'a str),
    /// Run an ordered sequence of workflow steps.
    Workflow(&'a [WorkflowStep]),
}

impl Action {
    /// Classify this action into the platform-neutral [`Effect`] IR that
    /// `openlogi-inject`'s backends dispatch on.
    ///
    /// This is the single exhaustive match over the full [`Action`]
    /// vocabulary that a new backend needs - see the module docs.
    #[must_use]
    #[expect(
        clippy::too_many_lines,
        reason = "single exhaustive mapping table from Action to Effect"
    )]
    pub fn effect(&self) -> Effect<'_> {
        match self {
            Action::None => Effect::None,

            Action::LeftClick => Effect::Click(MouseButton::Left),
            Action::RightClick => Effect::Click(MouseButton::Right),
            Action::MiddleClick => Effect::Click(MouseButton::Middle),
            Action::MouseBack => Effect::Click(MouseButton::Back),
            Action::MouseForward => Effect::Click(MouseButton::Forward),
            Action::DoubleClick => Effect::MultiClick {
                button: MouseButton::Left,
                count: 2,
            },
            Action::TripleClick => Effect::MultiClick {
                button: MouseButton::Left,
                count: 3,
            },
            Action::ModifiedClick(spec) => Effect::ModifiedClick(*spec),

            Action::Copy => Effect::Shortcut(Shortcut::Copy),
            Action::Paste => Effect::Shortcut(Shortcut::Paste),
            Action::Cut => Effect::Shortcut(Shortcut::Cut),
            Action::Undo => Effect::Shortcut(Shortcut::Undo),
            Action::Redo => Effect::Shortcut(Shortcut::Redo),
            Action::SelectAll => Effect::Shortcut(Shortcut::SelectAll),
            Action::Find => Effect::Shortcut(Shortcut::Find),
            Action::Save => Effect::Shortcut(Shortcut::Save),
            Action::ZoomIn => Effect::Shortcut(Shortcut::ZoomIn),
            Action::ZoomOut => Effect::Shortcut(Shortcut::ZoomOut),
            Action::ZoomReset => Effect::Shortcut(Shortcut::ZoomReset),
            Action::BrushSizeUp => Effect::Shortcut(Shortcut::BrushSizeUp),
            Action::BrushSizeDown => Effect::Shortcut(Shortcut::BrushSizeDown),

            Action::BrowserBack => Effect::Shortcut(Shortcut::BrowserBack),
            Action::BrowserForward => Effect::Shortcut(Shortcut::BrowserForward),
            Action::NewTab => Effect::Shortcut(Shortcut::NewTab),
            Action::CloseTab => Effect::Shortcut(Shortcut::CloseTab),
            Action::ReopenTab => Effect::Shortcut(Shortcut::ReopenTab),
            Action::NextTab => Effect::Shortcut(Shortcut::NextTab),
            Action::PrevTab => Effect::Shortcut(Shortcut::PrevTab),
            Action::ReloadPage => Effect::Shortcut(Shortcut::ReloadPage),

            Action::MissionControl => Effect::Native(NativeAction::MissionControl),
            Action::AppExpose => Effect::Native(NativeAction::AppExpose),
            Action::PreviousDesktop => Effect::Native(NativeAction::PreviousDesktop),
            Action::NextDesktop => Effect::Native(NativeAction::NextDesktop),
            Action::ShowDesktop => Effect::Native(NativeAction::ShowDesktop),
            Action::LaunchpadShow => Effect::Native(NativeAction::LaunchpadShow),

            Action::LockScreen => Effect::Native(NativeAction::LockScreen),
            Action::Screenshot => Effect::Native(NativeAction::Screenshot),
            Action::CaptureRegion => Effect::Native(NativeAction::CaptureRegion),
            Action::Sleep => Effect::Native(NativeAction::Sleep),
            Action::BrightnessUp => Effect::Native(NativeAction::BrightnessUp),
            Action::BrightnessDown => Effect::Native(NativeAction::BrightnessDown),
            Action::CloseWindow => Effect::Native(NativeAction::CloseWindow),
            Action::MaximizeWindow => Effect::Native(NativeAction::MaximizeWindow),
            Action::MinimizeWindow => Effect::Native(NativeAction::MinimizeWindow),
            Action::SnapWindowLeft => Effect::Native(NativeAction::SnapWindowLeft),
            Action::SnapWindowRight => Effect::Native(NativeAction::SnapWindowRight),
            Action::MoveWindowNextMonitor => Effect::Native(NativeAction::MoveWindowNextMonitor),
            Action::SwitchApplications => Effect::Native(NativeAction::SwitchApplications),
            Action::EmojiPicker => Effect::Native(NativeAction::EmojiPicker),
            Action::VoiceTyping => Effect::Native(NativeAction::VoiceTyping),
            Action::NotificationCenter => Effect::Native(NativeAction::NotificationCenter),
            Action::WindowsSearch => Effect::Native(NativeAction::WindowsSearch),
            Action::SwitchInputLanguage => Effect::Native(NativeAction::SwitchInputLanguage),
            Action::OpenCalculator => Effect::Native(NativeAction::OpenCalculator),
            Action::OpenFileExplorer => Effect::Native(NativeAction::OpenFileExplorer),
            Action::OpenWindowsSettings => Effect::Native(NativeAction::OpenWindowsSettings),
            Action::OpenDefaultMail => Effect::Native(NativeAction::OpenDefaultMail),
            Action::OpenMediaPlayer => Effect::Native(NativeAction::OpenMediaPlayer),
            Action::MinimizeAllWindows => Effect::Native(NativeAction::MinimizeAllWindows),
            Action::SignOut => Effect::Native(NativeAction::SignOut),
            Action::Hibernate => Effect::Native(NativeAction::Hibernate),
            Action::ShutDown => Effect::Native(NativeAction::ShutDown),

            Action::PlayPause => Effect::Media(MediaKey::PlayPause),
            Action::MediaStop => Effect::Media(MediaKey::Stop),
            Action::NextTrack => Effect::Media(MediaKey::NextTrack),
            Action::PrevTrack => Effect::Media(MediaKey::PrevTrack),
            Action::MediaFastForward => Effect::Media(MediaKey::FastForward),
            Action::MediaRewind => Effect::Media(MediaKey::Rewind),
            Action::VolumeUp => Effect::Media(MediaKey::VolumeUp),
            Action::VolumeDown => Effect::Media(MediaKey::VolumeDown),
            Action::MuteVolume => Effect::Media(MediaKey::Mute),

            // DPI/SmartShift/precision mode/Easy-Switch/the Actions
            // Ring/OpenApplication are all handled above (or beside) the
            // injector - see `Effect::AgentSide`.
            Action::CycleDpiPresets
            | Action::NextDpiPreset
            | Action::PreviousDpiPreset
            | Action::DpiShift
            | Action::GShift
            | Action::SetDpiPreset(_)
            | Action::ToggleSmartShift
            | Action::TogglePrecisionMode
            | Action::EasySwitchChannel1
            | Action::EasySwitchChannel2
            | Action::EasySwitchChannel3
            | Action::ShowActionsRing
            | Action::PreviousKeypadPage
            | Action::NextKeypadPage
            | Action::OpenApplication(_)
            | Action::HoldModifier(_)
            | Action::ToggleSmoothScroll
            | Action::ToggleMicMute
            | Action::MuteMic
            | Action::UnmuteMic
            | Action::CycleBacklightEffect
            | Action::BacklightLevelUp
            | Action::BacklightLevelDown
            | Action::ToggleFnLock
            | Action::OpenSubRing(_)
            | Action::OpenMainRing
            | Action::FlowToggle
            | Action::FlowNextPeer
            | Action::FlowSwitchPeer(_)
            | Action::RunSmartAction(_)
            | Action::InteractiveDpiControl
            | Action::CycleCrownTool
            | Action::OpenFluentLogi
            | Action::Pan2D
            | Action::PanTouch
            | Action::PanSpaceDrag
            | Action::RotateLeft
            | Action::RotateRight
            | Action::ZoomRotate2D
            | Action::PresenterAirMouse => Effect::AgentSide,

            Action::ScrollUp => Effect::Scroll { dx: 0, dy: 1 },
            Action::ScrollDown => Effect::Scroll { dx: 0, dy: -1 },
            Action::HorizontalScrollLeft => Effect::Scroll { dx: -1, dy: 0 },
            Action::HorizontalScrollRight => Effect::Scroll { dx: 1, dy: 0 },

            Action::ContextMenu => Effect::Key(&CONTEXT_MENU_KEY),
            Action::CustomShortcut(combo) => Effect::Key(combo),
            Action::HoldShortcut(combo) | Action::TapKeyHoldingModifiers(combo) => {
                Effect::HeldKey(combo)
            }

            Action::TypeText(text) => Effect::Text(text),
            Action::RunAppleScript(src) => Effect::Script(Script::AppleScript(src)),
            Action::RunShellCommand(cmd) => Effect::Script(Script::ShellCommand(cmd)),
            Action::Workflow(steps) => Effect::Script(Script::Workflow(steps)),
        }
    }
}
