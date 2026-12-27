//! App-wide and per-device *value* settings: [`AppSettings`], [`Appearance`],
//! [`UiScale`], [`AppIcon`], [`Lighting`], [`ScrollResolution`], [`WheelMode`] /
//! [`SmartShift`], and the legacy [`GestureOwner`], plus their serde helpers.

use std::collections::BTreeMap;
use std::num::NonZeroU32;
use std::time::Duration;

use az::SaturatingAs;
use nutype::nutype;
use serde::{Deserialize, Serialize};

use crate::binding::ButtonId;
use crate::color::Rgb;
use crate::device::{BatteryAlertSettings, ChangedOnLight};
use crate::hid::{
    LightCommand, SmartShiftAutoDisengage, SmartShiftStatus, SmartShiftThreshold, TunableTorque,
};
use crate::update_feed::UpdateChannel;

use super::popup_rules::{CustomPopupRule, PopupEventSettings};
use super::tray_menu::TrayMenuConfig;

/// Light/dark appearance preference. `System` follows the OS appearance (the
/// historical behaviour); `Light` / `Dark` force a mode regardless of the OS.
/// Platform-free so the core crate stays GUI-agnostic - the GUI maps this onto
/// gpui-component's `ThemeMode`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Appearance {
    /// Follow the operating system's light/dark setting.
    #[default]
    System,
    /// Always use the light variant of the selected theme.
    Light,
    /// Always use the dark variant of the selected theme.
    Dark,
}

/// User-selected scale for text and rem-based interface spacing.
///
/// The core stores a semantic choice rather than GPUI pixels; the desktop maps
/// each variant's percentage onto the window's rem size. Keeping the supported
/// range finite lets every layout be verified at every scale.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiScale {
    /// 90% of the standard interface size.
    Small,
    /// The standard interface size.
    #[default]
    Normal,
    /// 110% of the standard interface size.
    Large,
    /// 125% of the standard interface size.
    ExtraLarge,
}

impl UiScale {
    /// Every supported scale, in the order Settings offers them.
    pub const ALL: [Self; 4] = [Self::Small, Self::Normal, Self::Large, Self::ExtraLarge];

    /// The displayed percentage for this scale.
    #[must_use]
    pub const fn percent(self) -> u16 {
        match self {
            Self::Small => 90,
            Self::Normal => 100,
            Self::Large => 110,
            Self::ExtraLarge => 125,
        }
    }
}

/// Layout used for the Home device gallery.
///
/// This is a presentation preference: the GUI owns how each mode renders, while
/// core keeps the persisted vocabulary platform-free alongside [`Appearance`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceViewMode {
    /// Responsive cards that wrap to keep the finite device set visible.
    #[default]
    Grid,
    /// Compact full-width rows for scanning identity and status.
    List,
    /// A horizontally scrolling row navigated with previous/next controls.
    Carousel,
}

/// Which icon the app wears.
///
/// Variant names are one string doing three jobs, and all three are part of a
/// contract: the value persisted in `config.toml`, the file each alternate
/// ships as inside the macOS bundle, and the name the build compiles its source
/// document under. Renaming one renames all three.
///
/// Platform-free, like [`Appearance`]: honouring it is the frontend's business,
/// and today only macOS can - Windows embeds its icon in the executable at
/// compile time and Linux installs a fixed one from the package.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, strum::Display)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum AppIcon {
    /// The icon the app is signed with, and the one it wears until a user picks
    /// another.
    #[default]
    Openlogi,
    /// The geometric mark on a faceted, light-refracting fill.
    Prism,
}

impl AppIcon {
    /// Every icon, in the order Settings offers them.
    pub const ALL: [Self; 2] = [Self::Openlogi, Self::Prism];

    /// Whether this is the icon the installed bundle already wears - the one
    /// case a frontend applies by clearing its override rather than by handing
    /// the system a file.
    #[must_use]
    pub fn is_default(self) -> bool {
        matches!(self, Self::Openlogi)
    }
}

/// Preferred source for on-demand device assets.
///
/// `Automatic` races every built-in mirror; the other variants pin a sync to
/// one source. The GUI maps this persisted preference to the shared asset
/// client's source type, keeping endpoint URLs and npm routing out of config.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssetSourcePreference {
    /// Use the first healthy built-in mirror.
    #[default]
    Automatic,
    /// Use OpenLogi's official asset endpoint.
    #[serde(rename = "openlogi")]
    OpenLogi,
    /// Use the versioned endpoint on Cloudflare's network.
    Cloudflare,
    /// Use the versioned npm packages through Fastly's network.
    Fastly,
}

/// How smooth wheel scrolling applies across applications.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SmoothWheelMode {
    /// Leave wheel input discrete (+/-120 `WHEEL_DELTA` notches).
    #[default]
    Off,
    /// Smooth wheel input only in built-in browsers and `enabled_apps` unless
    /// excluded by `disabled_apps`.
    ///
    /// Legacy configs containing `mode = "always"` automatically migrate to
    /// `Selective` on load.
    #[serde(alias = "always")]
    Selective,
}

impl SmoothWheelMode {
    /// Every supported smooth-wheel mode, in UI selection order.
    pub const ALL: [Self; 2] = [Self::Off, Self::Selective];
}

/// Per-application smooth-scrolling policy for a device's diverted main wheel
/// or the app-wide OS scroll hook.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SmoothWheelPolicy {
    /// Operating mode for smooth scrolling (`off` or `selective`).
    #[serde(default)]
    pub mode: SmoothWheelMode,
    /// Whether built-in browsers (`firefox.exe`, `chrome.exe`, `msedge.exe`,
    /// `iexplore.exe`) receive smooth scrolling in selective mode.
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub include_builtin_browsers: bool,
    /// User-editable application patterns that receive smooth scrolling in
    /// selective mode.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub enabled_apps: Vec<String>,
    /// User-editable application patterns forced to discrete 120-delta notches,
    /// overriding built-in browsers and `enabled_apps`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub disabled_apps: Vec<String>,
}

impl Default for SmoothWheelPolicy {
    fn default() -> Self {
        Self {
            mode: SmoothWheelMode::Off,
            include_builtin_browsers: true,
            enabled_apps: Vec::new(),
            disabled_apps: Vec::new(),
        }
    }
}

impl SmoothWheelPolicy {
    /// Build a selective policy seeded with [`crate::app::DEFAULT_SMOOTH_ENABLED_APPS`]
    /// and built-in browsers enabled.
    #[must_use]
    pub fn selective_with_defaults() -> Self {
        Self {
            mode: SmoothWheelMode::Selective,
            include_builtin_browsers: true,
            enabled_apps: crate::app::DEFAULT_SMOOTH_ENABLED_APPS
                .into_iter()
                .map(str::to_owned)
                .collect(),
            disabled_apps: Vec::new(),
        }
    }

    /// Whether this policy equals [`Self::default`].
    #[must_use]
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// Return a copy with `enabled_apps` and `disabled_apps` normalized via
    /// [`crate::app::normalize_app_pattern`], dropping empty entries and
    /// deduplicating while preserving first-seen order.
    #[must_use]
    pub fn normalized(&self) -> Self {
        Self {
            mode: self.mode,
            include_builtin_browsers: self.include_builtin_browsers,
            enabled_apps: normalize_pattern_list(&self.enabled_apps),
            disabled_apps: normalize_pattern_list(&self.disabled_apps),
        }
    }
}

fn normalize_pattern_list(patterns: &[String]) -> Vec<String> {
    let mut normalized = Vec::with_capacity(patterns.len());
    for raw in patterns {
        let entry = crate::app::normalize_app_pattern(raw);
        if !entry.is_empty() && !normalized.contains(&entry) {
            normalized.push(entry);
        }
    }
    normalized
}

/// Screen anchor within the target monitor's usable work area for floating
/// status popups (lock keys, keyboard backlight, and battery notices).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HudPosition {
    /// Top-left corner of the usable work area.
    TopLeft,
    /// Top center of the usable work area.
    TopCenter,
    /// Top-right corner of the usable work area.
    TopRight,
    /// Center of the usable work area.
    Center,
    /// Bottom-left corner of the usable work area.
    BottomLeft,
    /// Bottom center of the usable work area, above the taskbar.
    #[default]
    BottomCenter,
    /// Bottom-right corner of the usable work area.
    BottomRight,
}

impl HudPosition {
    /// Every supported screen anchor, top-to-bottom and left-to-right.
    pub const ALL: [Self; 7] = [
        Self::TopLeft,
        Self::TopCenter,
        Self::TopRight,
        Self::Center,
        Self::BottomLeft,
        Self::BottomCenter,
        Self::BottomRight,
    ];
}

/// Which monitor hosts transient floating status popups.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HudDisplayTarget {
    /// Monitor currently containing the mouse pointer.
    #[default]
    ActiveCursor,
    /// Primary operating-system monitor.
    Primary,
}

impl HudDisplayTarget {
    /// Every supported monitor target, in Settings selection order.
    pub const ALL: [Self; 2] = [Self::ActiveCursor, Self::Primary];
}

/// Appearance, placement, and timing preferences for floating status popups
/// (Caps/Num/Scroll Lock, keyboard backlight, and low-battery notices).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HudOverlaySettings {
    /// Anchor within the target monitor's usable work area.
    pub position: HudPosition,
    /// Which monitor shows transient status popups.
    pub display: HudDisplayTarget,
    /// Card surface opacity percentage (`30..=100`, default `95`).
    pub opacity_percent: u8,
    /// Clearance from the monitor work-area edge in logical pixels (`16..=120`, default `48`).
    pub margin_px: u16,
    /// Transient indicator lifetime in milliseconds (`500..=10000`, default `1500`).
    pub duration_ms: u16,
}

impl HudOverlaySettings {
    /// Minimum selectable card surface opacity percentage.
    pub const MIN_OPACITY_PERCENT: u8 = 30;
    /// Maximum selectable card surface opacity percentage.
    pub const MAX_OPACITY_PERCENT: u8 = 100;
    /// Default card surface opacity percentage.
    pub const DEFAULT_OPACITY_PERCENT: u8 = 95;

    /// Minimum selectable clearance from the screen or taskbar edge in logical pixels.
    pub const MIN_MARGIN_PX: u16 = 16;
    /// Maximum selectable clearance from the screen or taskbar edge in logical pixels.
    pub const MAX_MARGIN_PX: u16 = 120;
    /// Default clearance from the screen or taskbar edge in logical pixels.
    pub const DEFAULT_MARGIN_PX: u16 = 48;

    /// Minimum display duration for transient status indicators in milliseconds.
    pub const MIN_DURATION_MS: u16 = 500;
    /// Maximum display duration for transient status indicators in milliseconds.
    pub const MAX_DURATION_MS: u16 = 10_000;
    /// Default display duration for transient status indicators in milliseconds.
    pub const DEFAULT_DURATION_MS: u16 = 1500;
    /// Quick-select duration presets offered alongside the continuous HUD timer input.
    pub const DURATION_PRESETS_MS: [u16; 7] = [500, 1000, 1500, 2000, 3000, 5000, 10_000];

    /// Whether every field matches [`Self::default`].
    #[must_use]
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// Clamp hand-edited numeric values into their supported ranges.
    #[must_use]
    pub const fn resolved(self) -> Self {
        Self {
            position: self.position,
            display: self.display,
            opacity_percent: clamp_u8(
                self.opacity_percent,
                Self::MIN_OPACITY_PERCENT,
                Self::MAX_OPACITY_PERCENT,
            ),
            margin_px: clamp_u16(self.margin_px, Self::MIN_MARGIN_PX, Self::MAX_MARGIN_PX),
            duration_ms: clamp_u16(
                self.duration_ms,
                Self::MIN_DURATION_MS,
                Self::MAX_DURATION_MS,
            ),
        }
    }

    /// Clamped display lifetime for transient lock-key and backlight indicators.
    #[must_use]
    pub const fn indicator_duration(self) -> Duration {
        Duration::from_millis(self.resolved().duration_ms as u64)
    }
}

impl Default for HudOverlaySettings {
    fn default() -> Self {
        Self {
            position: HudPosition::BottomCenter,
            display: HudDisplayTarget::ActiveCursor,
            opacity_percent: Self::DEFAULT_OPACITY_PERCENT,
            margin_px: Self::DEFAULT_MARGIN_PX,
            duration_ms: Self::DEFAULT_DURATION_MS,
        }
    }
}

const fn clamp_u8(value: u8, min: u8, max: u8) -> u8 {
    if value < min {
        min
    } else if value > max {
        max
    } else {
        value
    }
}

const fn clamp_u16(value: u16, min: u16, max: u16) -> u16 {
    if value < min {
        min
    } else if value > max {
        max
    } else {
        value
    }
}

/// Which application supplies per-app mouse button bindings.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MouseProfileTarget {
    /// Use the application under the pointer wherever it can be identified,
    /// and the focused one elsewhere.
    #[default]
    Pointer,
    /// Use the application with keyboard focus.
    Focused,
}

/// Diagnostic log verbosity configured in Settings -> Developer.
///
/// Controls runtime tracing filters and daily rolling log file output across
/// `FluentLogi`, `fluentlogi-agent`, and `fluentlogi-overlay`. Log files live
/// in [`crate::paths::logs_dir`], separated between portable (`<portable_root>\logs`)
/// and installed (`%APPDATA%\FluentLogi\logs` on Windows) layouts.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogLevel {
    /// Disable diagnostic logging completely (`off`) and create no log files.
    Off,
    /// Record unrecoverable or unexpected failures only (`error`).
    Error,
    /// Record warnings and errors (`warn`).
    #[default]
    Warn,
    /// Record standard operational lifecycle events (`info`).
    Info,
    /// Record verbose debugging diagnostics (`debug`).
    Debug,
    /// Record full low-level protocol and event traces (`trace`).
    Trace,
}

impl LogLevel {
    /// Every selectable log level in ascending verbosity order.
    pub const ALL: [Self; 6] = [
        Self::Off,
        Self::Error,
        Self::Warn,
        Self::Info,
        Self::Debug,
        Self::Trace,
    ];

    /// Whether `self` equals [`Self::default`] (`Warn`), used to omit default
    /// values from `config.toml`.
    #[must_use]
    pub const fn is_default(self) -> bool {
        matches!(self, Self::Warn)
    }

    /// Whether file and diagnostic logging are turned off completely.
    #[must_use]
    pub const fn is_off(self) -> bool {
        matches!(self, Self::Off)
    }

    /// `tracing_subscriber::EnvFilter` directive corresponding to this level.
    ///
    /// Silences high-frequency third-party RPC/HTTP/TLS transport internals
    /// (`tarpc`'s per-poll OpenTelemetry / `poll_flush` diagnostics, `hyper`,
    /// `h2`, `rustls`, `mio`, `tokio_util`, and GPU shader compilers) so
    /// `Debug` and `Trace` logs record `FluentLogi` and `HID++` activity rather
    /// than tens of megabytes of idle long-poll transport chatter. Set
    /// `OPENLOGI_LOG=trace` explicitly when raw third-party transport traces
    /// are needed.
    #[must_use]
    pub const fn directive(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Error => "error",
            Self::Warn => "warn,tarpc=error",
            Self::Info => "info,tarpc=error",
            Self::Debug => {
                "debug,tarpc=error,hyper=warn,h2=warn,rustls=warn,ureq=warn,reqwest=warn,mio=warn,tokio_util=warn,want=warn"
            }
            Self::Trace => {
                "trace,tarpc=error,hyper=warn,h2=warn,rustls=warn,ureq=warn,reqwest=warn,mio=warn,tokio_util=warn,want=warn,blade_graphics=info,naga=warn,wgpu=warn"
            }
        }
    }

    /// Encoding index (`0..=5`) for lock-free atomic state tracking.
    #[must_use]
    pub const fn to_u8(self) -> u8 {
        match self {
            Self::Off => 0,
            Self::Error => 1,
            Self::Warn => 2,
            Self::Info => 3,
            Self::Debug => 4,
            Self::Trace => 5,
        }
    }

    /// Decode an atomic index produced by [`Self::to_u8`].
    #[must_use]
    pub const fn from_u8(raw: u8) -> Self {
        match raw {
            0 => Self::Off,
            1 => Self::Error,
            3 => Self::Info,
            4 => Self::Debug,
            5 => Self::Trace,
            _ => Self::Warn,
        }
    }
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if predicates receive the field by reference"
)]
const fn is_default_log_level(level: &LogLevel) -> bool {
    level.is_default()
}

/// Background cadence for automatic update checks when
/// [`AppSettings::check_for_updates`] is enabled.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateCheckInterval {
    /// Check once at process launch only (no periodic background timer).
    StartupOnly,
    /// Check at launch and every 6 hours while running.
    #[default]
    Every6Hours,
    /// Check at launch and every 12 hours while running.
    Every12Hours,
    /// Check at launch and every 24 hours while running.
    Daily,
}

impl UpdateCheckInterval {
    /// Every interval option in ascending order, as offered in Settings -> About.
    pub const ALL: [Self; 4] = [
        Self::StartupOnly,
        Self::Every6Hours,
        Self::Every12Hours,
        Self::Daily,
    ];

    /// Whether `self` equals [`Self::default`] (`Every6Hours`).
    #[must_use]
    pub const fn is_default(self) -> bool {
        matches!(self, Self::Every6Hours)
    }

    /// Periodic repeat interval in seconds, or `None` for [`Self::StartupOnly`].
    #[must_use]
    pub const fn period_secs(self) -> Option<u64> {
        match self {
            Self::StartupOnly => None,
            Self::Every6Hours => Some(6 * 3600),
            Self::Every12Hours => Some(12 * 3600),
            Self::Daily => Some(24 * 3600),
        }
    }
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if predicates receive the field by reference"
)]
const fn is_default_update_check_interval(interval: &UpdateCheckInterval) -> bool {
    interval.is_default()
}

/// App-wide preferences not tied to any particular device.
///
/// All fields are `#[serde(default)]` so adding a new one is backward
/// compatible - old config files just keep the default for the new field.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent on/off user preferences, not a state machine"
)]
pub struct AppSettings {
    /// Start the background agent at login. **On by default**: the agent is
    /// what keeps remaps working, so a fresh install that silently died on
    /// reboot would be broken-by-default. On macOS this is a *sunk* switch:
    /// the `SMAppService` login item stays registered either way (visible and
    /// revocable under System Settings › Login Items - that consent surface
    /// is what makes the default defensible), and the agent itself reads this
    /// value when launchd starts it - off, and with no client connecting, it
    /// idles out instead of arming. On Linux/Windows the agent reconciles its
    /// autostart unit / Run-key with it. A config written before the flip
    /// keeps the value it saved.
    #[serde(default = "default_true")]
    pub launch_at_login: bool,
    /// Opt-in update check (P2.8). **Off by default** to honour the
    /// README's "no telemetry, no auto-update poller" promise. When true,
    /// the app makes exactly one `HEAD /repos/AprilNEA/OpenLogi/releases/
    /// latest` request per launch and logs whether a newer version is
    /// available - no automatic download.
    #[serde(default)]
    pub check_for_updates: bool,
    /// Opt-in automatic install. When true *and* [`Self::check_for_updates`]
    /// surfaces a newer version, the GUI downloads and stages it in the
    /// background; the update is applied on the next restart (never mid-session,
    /// and never auto-relaunched). **Off by default** - it only acts after a
    /// check the user already opted into, and stays inert in unsigned dev builds
    /// where verification fails closed.
    #[serde(default)]
    pub auto_install_updates: bool,
    /// True once the first-run "check for updates?" prompt has been answered
    /// (either way), so it is never shown again. The prompt is how a
    /// privacy-conscious default of `check_for_updates = false` still lets a
    /// user opt in on first launch.
    #[serde(default)]
    pub update_prompt_seen: bool,
    /// The update channel picked in Settings -> About, or `None` to follow
    /// the running version's channel (see [`UpdateChannel::followed`]). On
    /// Windows and Linux, switching channels applies immediately at runtime;
    /// on macOS Sparkle bundles, a change applies on the next launch.
    /// Omitted from the file until a user picks a channel.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update_channel: Option<UpdateChannel>,
    /// Whether OpenLogi shows a macOS menu-bar (status item) icon - and, on
    /// Windows, the notification-area (tray) icon. `true` (default) → the
    /// agent is visible in the menu bar / tray; `false` → it runs with no
    /// visible presence (macOS additionally keeps the ordinary Dock icon
    /// while a window is open). Ignored on Linux.
    #[serde(default = "default_true")]
    pub show_in_menu_bar: bool,
    /// Whether the agent installs the OS-level mouse hook (CGEventTap /
    /// exclusive `evdev` grab / `WH_MOUSE_LL`) that intercepts mouse events
    /// for button remapping. `true` (default) keeps remapping active;
    /// `false` is an escape hatch that leaves every input device untouched
    /// (on Linux: no exclusive grabs at all; on macOS the agent also skips
    /// the startup Accessibility prompt). HID++-side features - DPI,
    /// SmartShift, the gesture button, the thumb wheel - are unaffected.
    /// Takes effect on agent restart.
    #[serde(default = "default_true")]
    pub capture_mouse_events: bool,
    /// Whether ordinary mouse-wheel input is replaced with a finite smooth
    /// scroll animation. **Off by default**: while enabled the OS hook
    /// suppresses eligible physical wheel events only after its non-blocking
    /// scroll worker accepts them. Trackpad and other continuous pixel input
    /// remains native. Windows' low-level hook cannot attribute wheel messages
    /// to a device, so the preference applies to every traditional mouse-wheel
    /// message there.
    #[serde(default)]
    pub smooth_scroll: bool,
    /// Optional per-application policy for host-hook smooth scrolling. When set,
    /// this supersedes the legacy boolean [`Self::smooth_scroll`] toggle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub smooth_scroll_policy: Option<SmoothWheelPolicy>,
    /// Distance multiplier for traditional vertical mouse-wheel input.
    /// [`VerticalScrollSensitivity::DEFAULT`] means 1×; trackpad and other
    /// continuous pixel input is never scaled.
    #[serde(default)]
    pub vertical_scroll_sensitivity: VerticalScrollSensitivity,
    /// Momentum scrolling for a smoothed main wheel: the default for every
    /// mouse, which a device's
    /// [`DeviceConfig::momentum_scrolling`](crate::config::DeviceConfig::momentum_scrolling)
    /// overrides. Off by default.
    #[serde(default)]
    pub momentum_scrolling: MomentumScrolling,
    /// Which app icon the user picked. Applied at launch, and whenever it
    /// changes, by whichever process owns a surface showing one - on macOS the
    /// GUI hands the choice to the Dock and writes it onto the bundle (so the
    /// icon survives a quit), and the agent restyles the menu-bar item, which
    /// is its own glyph and no one else's to set. Elsewhere it is inert.
    /// Defaults to the icon the app is signed with.
    #[serde(default)]
    pub app_icon: AppIcon,
    /// Whether the GUI automatically downloads device images from the selected
    /// source when a device appears. `true` (default) keeps the current behavior;
    /// `false` makes no asset network requests at all (the app falls back to
    /// bundled art and the synthetic silhouette). A manual "Refresh assets" in
    /// Settings still fetches on demand regardless.
    #[serde(default = "default_true")]
    pub auto_download_assets: bool,
    /// Preferred mirror for automatic and manual device-asset downloads.
    /// Defaults to racing all built-in mirrors; `OPENLOGI_ASSETS` remains a
    /// process-level override for development and diagnostics.
    #[serde(default)]
    pub asset_source: AssetSourcePreference,
    /// UI language as a BCP-47-ish locale code matching the GUI's bundled
    /// locales (e.g. `"en"`, `"de"`, `"pt-BR"`, `"zh-CN"`, `"zh-TW"`; see the
    /// GUI's `i18n::SUPPORTED`). `None` means "follow the system locale", which
    /// the GUI resolves at startup. Stored here so a user's explicit choice
    /// survives restarts regardless of the OS setting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    /// Thumb-wheel responsiveness. It scales both the speed of the wheel's
    /// continuous horizontal or remapped vertical scroll and how few rotation
    /// increments a custom wheel action needs to fire.
    /// [`ThumbwheelSensitivity::DEFAULT`] means 1× scroll speed; the wheel is
    /// only diverted from native scrolling once this leaves the default.
    #[serde(default)]
    pub thumbwheel_sensitivity: ThumbwheelSensitivity,
    /// Light/dark appearance preference. Defaults to following the OS.
    #[serde(default)]
    pub appearance: Appearance,
    /// Text and rem-based interface scale. Defaults to 100%.
    #[serde(default)]
    pub ui_scale: UiScale,
    /// Layout used for the Home device gallery. Defaults to the responsive grid.
    #[serde(default)]
    pub device_view_mode: DeviceViewMode,
    /// Name of the theme used in light mode (a [`crate`]-agnostic string
    /// matching a gpui-component theme, e.g. `"OpenLogi Light"`). `None` uses
    /// the OpenLogi brand light theme.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme_light: Option<String>,
    /// Name of the theme used in dark mode. `None` uses the OpenLogi brand dark
    /// theme.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme_dark: Option<String>,
    /// Corner-radius override for the UI, in pixels (the Appearance page offers
    /// `0` / `6` / `12`). `None` keeps each theme's own radius.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ui_radius: Option<u8>,
    /// Application used to select per-app mouse button bindings. Defaults to
    /// the application under the pointer; unsupported platforms and
    /// unidentified pointer targets use focus.
    #[serde(default)]
    pub mouse_profile_target: MouseProfileTarget,
    /// Whether the overlay shows a notice when a device's battery runs low.
    /// **On by default**, as in Logi Options+. A device announces itself once
    /// per discharge and again only after it has been charged; see
    /// [`BatteryInfo::needs_attention`](crate::device::BatteryInfo::needs_attention)
    /// for what counts as low.
    #[serde(default = "default_true")]
    pub low_battery_notifications: bool,
    /// Whether the overlay briefly shows a lock key a keyboard turned on or
    /// off. **On by default.** Caps Lock shows on every platform; Num Lock
    /// and Scroll Lock do not show on macOS, as in Logi Options+ (see
    /// [`LockKey::is_indicated_here`](crate::device::LockKey::is_indicated_here)).
    #[serde(default = "default_true")]
    pub lock_key_notifications: bool,
    /// Whether Previous Desktop and Next Desktop slide to the neighbouring
    /// desktop the way a three-finger swipe does. **On by default**, as in
    /// Logi Options+; off switches instantly. Only macOS reads it.
    #[serde(default = "default_true")]
    pub animate_desktop_switch: bool,
    /// Automatically request Windows Administrator privileges (UAC) whenever
    /// FluentLogi starts so smooth scrolling also works inside elevated apps.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub always_run_as_admin: bool,
    /// Placement, target monitor, opacity, margin, and duration for floating
    /// status popups (lock keys, backlight, and low-battery notices).
    #[serde(default, skip_serializing_if = "HudOverlaySettings::is_default")]
    pub hud_overlay: HudOverlaySettings,
    /// Optional global keyboard shortcut that toggles smooth scrolling
    /// between `Selective` and `Off` from any application.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub smooth_scroll_hotkey: Option<crate::binding::KeyCombo>,
    /// Built-in status popup event toggles (smooth scrolling, backlight, DPI,
    /// SmartShift, device connections, profile switches, and host switches).
    #[serde(default, skip_serializing_if = "PopupEventSettings::is_default")]
    pub popup_events: PopupEventSettings,
    /// Whether Advanced Mode custom status popup trigger rules are evaluated.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hud_advanced_mode: bool,
    /// User-defined status popup rules evaluated when [`Self::hud_advanced_mode`]
    /// is enabled.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hud_custom_rules: Vec<CustomPopupRule>,
    /// Personalized system tray menu layout and left-click action.
    #[serde(default, skip_serializing_if = "TrayMenuConfig::is_default")]
    pub tray_menu: TrayMenuConfig,
    /// Whether Developer settings (custom hardware pack management, live HID++
    /// inspector, and optional device Design Editor permission) are enabled.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub developer_mode: bool,
    /// Whether devices show the on-device Design Editor switch when
    /// [`Self::developer_mode`] is enabled. Defaults to `true` so turning on
    /// Developer settings permits the Design Editor out of the box, while
    /// allowing developers to disable the on-device editor independently.
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub allow_device_layout_studio: bool,
    /// Diagnostic log verbosity configured in Settings -> Developer.
    #[serde(default, skip_serializing_if = "is_default_log_level")]
    pub log_level: LogLevel,
    /// Configurable low/critical battery alert thresholds, reminder frequency,
    /// and optional full-charge notification.
    #[serde(default, skip_serializing_if = "BatteryAlertSettings::is_default")]
    pub battery_alerts: BatteryAlertSettings,
    /// When `true` (default), holding a physical `NextTrack` or `PrevTrack`
    /// button/key past the hold threshold repeats media seek (`FastForward` /
    /// `Rewind`), while a quick tap skips tracks normally.
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub media_hold_to_seek: bool,
    /// Periodic background update-check cadence when [`Self::check_for_updates`]
    /// is enabled. Defaults to [`UpdateCheckInterval::Every6Hours`].
    #[serde(
        default,
        skip_serializing_if = "is_default_update_check_interval"
    )]
    pub update_check_interval: UpdateCheckInterval,
    /// When `true` (default), surface a subtle update indicator button in the
    /// `Devices` top header bar (and a subtle dot on `Settings` in the left rail)
    /// whenever an update is available or staged.
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub show_header_update_button: bool,
    /// When `true` (default), draw a subtle green top-right dot badge on the
    /// system tray icon whenever a newer update is available.
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub show_tray_update_badge: bool,
    /// When `true` (default), surface a contextual one-click `Install update`
    /// entry in the system tray context menu whenever an update is available.
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub show_tray_update_menu_item: bool,
}

const SENSITIVITY_MIN: u8 = 1;
const SENSITIVITY_MAX: u8 = 100;
const SENSITIVITY_DEFAULT: u8 = 14;

/// Traditional vertical mouse-wheel responsiveness on OpenLogi's `1..=100`
/// scale.
///
/// This is deliberately distinct from [`ThumbwheelSensitivity`]: vertical
/// sensitivity changes only scroll distance and never changes a custom action
/// threshold.
#[nutype(
    const_fn,
    validate(greater_or_equal = SENSITIVITY_MIN, less_or_equal = SENSITIVITY_MAX),
    derive(
        Debug,
        Clone,
        Copy,
        PartialEq,
        Eq,
        PartialOrd,
        Ord,
        TryFrom,
        Into,
        Display,
        Serialize,
        Deserialize
    )
)]
pub struct VerticalScrollSensitivity(u8);

impl VerticalScrollSensitivity {
    /// Lowest selectable sensitivity.
    pub const MIN: Self = match Self::try_new(SENSITIVITY_MIN) {
        Ok(value) => value,
        Err(_) => panic!("valid minimum vertical scroll sensitivity"),
    };
    /// Highest selectable sensitivity.
    pub const MAX: Self = match Self::try_new(SENSITIVITY_MAX) {
        Ok(value) => value,
        Err(_) => panic!("valid maximum vertical scroll sensitivity"),
    };
    /// Out-of-the-box sensitivity. At this value scrolling runs at 1×.
    pub const DEFAULT: Self = match Self::try_new(SENSITIVITY_DEFAULT) {
        Ok(value) => value,
        Err(_) => panic!("valid default vertical scroll sensitivity"),
    };

    /// Round and clamp a floating-point slider value into the valid range.
    #[must_use]
    pub fn from_rounded(value: f32) -> Self {
        let raw = rounded_sensitivity(value);
        let Ok(value) = Self::try_new(raw) else {
            unreachable!("clamped vertical scroll sensitivity is always valid");
        };
        value
    }

    /// Vertical scroll-distance multiplier relative to [`Self::DEFAULT`].
    #[must_use]
    pub fn scroll_multiplier(self) -> f64 {
        f64::from(self.into_inner()) / f64::from(Self::DEFAULT.into_inner())
    }
}

impl Default for VerticalScrollSensitivity {
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl From<VerticalScrollSensitivity> for f32 {
    fn from(sensitivity: VerticalScrollSensitivity) -> Self {
        Self::from(sensitivity.into_inner())
    }
}

/// Thumb-wheel responsiveness on OpenLogi's `1..=100` scale.
#[nutype(
    const_fn,
    validate(greater_or_equal = SENSITIVITY_MIN, less_or_equal = SENSITIVITY_MAX),
    derive(
        Debug,
        Clone,
        Copy,
        PartialEq,
        Eq,
        PartialOrd,
        Ord,
        TryFrom,
        Into,
        Display,
        Serialize,
        Deserialize
    )
)]
pub struct ThumbwheelSensitivity(u8);

impl ThumbwheelSensitivity {
    /// Lowest selectable sensitivity.
    pub const MIN: Self = match Self::try_new(SENSITIVITY_MIN) {
        Ok(value) => value,
        Err(_) => panic!("valid minimum thumb-wheel sensitivity"),
    };
    /// Highest selectable sensitivity.
    pub const MAX: Self = match Self::try_new(SENSITIVITY_MAX) {
        Ok(value) => value,
        Err(_) => panic!("valid maximum thumb-wheel sensitivity"),
    };
    /// Out-of-the-box sensitivity. At this value scrolling runs at 1× and
    /// remains native unless a thumb-wheel binding is customized.
    pub const DEFAULT: Self = match Self::try_new(SENSITIVITY_DEFAULT) {
        Ok(value) => value,
        Err(_) => panic!("valid default thumb-wheel sensitivity"),
    };

    /// Round and clamp a floating-point slider value into the valid range.
    #[must_use]
    pub fn from_rounded(value: f32) -> Self {
        let raw = rounded_sensitivity(value);
        let Ok(value) = Self::try_new(raw) else {
            unreachable!("clamped thumb-wheel sensitivity is always valid");
        };
        value
    }

    /// Continuous-scroll speed multiplier relative to [`Self::DEFAULT`].
    #[must_use]
    pub fn scroll_multiplier(self) -> f64 {
        f64::from(self.into_inner()) / f64::from(Self::DEFAULT.into_inner())
    }

    /// Rotation increments required to fire a discrete thumb-wheel action.
    #[must_use]
    pub fn action_threshold(self) -> i32 {
        (2 * i32::from(Self::DEFAULT) - i32::from(self)).max(1)
    }
}

impl Default for ThumbwheelSensitivity {
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl From<ThumbwheelSensitivity> for f32 {
    fn from(sensitivity: ThumbwheelSensitivity) -> Self {
        Self::from(sensitivity.into_inner())
    }
}

impl From<ThumbwheelSensitivity> for i32 {
    fn from(sensitivity: ThumbwheelSensitivity) -> Self {
        Self::from(sensitivity.into_inner())
    }
}

fn rounded_sensitivity(value: f32) -> u8 {
    let value = if value.is_nan() {
        f32::from(SENSITIVITY_MIN)
    } else {
        value
    };
    value
        .clamp(f32::from(SENSITIVITY_MIN), f32::from(SENSITIVITY_MAX))
        .round()
        .saturating_as::<u8>()
}

impl AppSettings {
    /// `skip_serializing_if` helper: true when nothing diverges from the
    /// default, so empty settings don't clutter `config.toml`.
    #[must_use]
    pub fn is_default(&self) -> bool {
        self == &Self::default()
    }

    /// Whether the interactive Hardware Design Editor toggle is permitted on
    /// device workspaces (`Buttons` and `Keys`).
    #[must_use]
    pub const fn is_device_layout_studio_allowed(&self) -> bool {
        self.developer_mode && self.allow_device_layout_studio
    }

    /// Effective app-wide smooth-scrolling policy, resolving legacy
    /// `smooth_scroll = true` to [`SmoothWheelPolicy::selective_with_defaults`]
    /// when [`Self::smooth_scroll_policy`] is `None`.
    #[must_use]
    pub fn effective_smooth_scroll_policy(&self) -> SmoothWheelPolicy {
        if let Some(policy) = &self.smooth_scroll_policy {
            policy.clone()
        } else if self.smooth_scroll {
            SmoothWheelPolicy::selective_with_defaults()
        } else {
            SmoothWheelPolicy::default()
        }
    }

    /// Persist a normalized app-wide smooth-scrolling policy, keeping the
    /// legacy `smooth_scroll` boolean synchronized and omitting default-only
    /// tables.
    pub fn store_smooth_scroll_policy(&mut self, normalized: SmoothWheelPolicy) {
        self.smooth_scroll = normalized.mode != SmoothWheelMode::Off;
        self.smooth_scroll_policy = if normalized.is_default() {
            None
        } else {
            Some(normalized)
        };
    }

    /// Toggle app-wide smooth scrolling between `Selective` and `Off` while
    /// preserving all custom application rules. When entering `Selective` with
    /// empty allow/exclude lists, seeds the default applications.
    pub fn toggle_smooth_scroll_mode(&mut self) -> SmoothWheelMode {
        let mut policy = self.effective_smooth_scroll_policy().normalized();
        let next = match policy.mode {
            SmoothWheelMode::Off => SmoothWheelMode::Selective,
            SmoothWheelMode::Selective => SmoothWheelMode::Off,
        };
        if next == SmoothWheelMode::Selective
            && policy.enabled_apps.is_empty()
            && policy.disabled_apps.is_empty()
        {
            policy.enabled_apps = SmoothWheelPolicy::selective_with_defaults().enabled_apps;
        }
        policy.mode = next;
        self.store_smooth_scroll_policy(policy.normalized());
        next
    }
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            launch_at_login: true,
            check_for_updates: false,
            auto_install_updates: false,
            update_prompt_seen: false,
            update_channel: None,
            show_in_menu_bar: true,
            capture_mouse_events: true,
            smooth_scroll: false,
            smooth_scroll_policy: None,
            vertical_scroll_sensitivity: VerticalScrollSensitivity::DEFAULT,
            momentum_scrolling: MomentumScrolling::default(),
            auto_download_assets: true,
            asset_source: AssetSourcePreference::Automatic,
            language: None,
            thumbwheel_sensitivity: ThumbwheelSensitivity::DEFAULT,
            appearance: Appearance::System,
            ui_scale: UiScale::Normal,
            device_view_mode: DeviceViewMode::Grid,
            app_icon: AppIcon::Openlogi,
            theme_light: None,
            theme_dark: None,
            ui_radius: None,
            mouse_profile_target: MouseProfileTarget::Pointer,
            low_battery_notifications: true,
            lock_key_notifications: true,
            animate_desktop_switch: true,
            always_run_as_admin: false,
            hud_overlay: HudOverlaySettings::default(),
            smooth_scroll_hotkey: None,
            popup_events: PopupEventSettings::default(),
            hud_advanced_mode: false,
            hud_custom_rules: Vec::new(),
            tray_menu: TrayMenuConfig::default(),
            developer_mode: false,
            allow_device_layout_studio: true,
            log_level: LogLevel::default(),
            battery_alerts: BatteryAlertSettings::default(),
            media_hold_to_seek: true,
            update_check_interval: UpdateCheckInterval::default(),
            show_header_update_button: true,
            show_tray_update_badge: true,
            show_tray_update_menu_item: true,
        }
    }
}

/// Momentum scrolling for a mouse whose main wheel OpenLogi smooths (its
/// per-device Smooth wheel switch).
///
/// Once SmartShift lets the wheel spin freely, the page glides off at the
/// speed the wheel was spun, slows along the chosen [`GlideShape`], and stops
/// the moment a finger stops the wheel. Ratchet scrolling stays notch by
/// notch. This is the on-disk shape; consumers take [`Self::resolve`], which
/// clamps a hand-edited value into its range once, so no consumer
/// re-validates it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MomentumScrolling {
    /// Whether momentum scrolling is on. **Off by default.**
    pub enabled: bool,
    /// How far one wheel notch scrolls, in reference pixels - ratchet steps
    /// and the glide's start speed alike. macOS receives pixel events; other
    /// platforms scale native wheel ticks relative to the default distance,
    /// leaving their final pixel distance to the application.
    pub pixels_per_notch: u16,
    /// How the glide slows down toward its stop.
    pub glide_shape: GlideShape,
    /// The fastest one spin sends the page gliding, in pixels per second;
    /// repeated spins speed it up to three times past it.
    pub max_glide_speed: u16,
    /// The glide's time constant, in milliseconds: it covers its start speed
    /// times this, whatever its shape.
    pub glide_ms: u16,
    /// Speed-up per repeated spin onto a still-running glide, in percent
    /// (135 = ×1.35 per spin); 100 turns it off.
    pub repeat_boost: u16,
}

/// How a glide slows toward its stop: its speed falls as `(1 − t/T)^p`.
/// Every shape covers the same distance; a higher `p` brakes earlier and
/// trails a longer, softer tail.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GlideShape {
    /// Holds its speed and brakes late (`p` = ½).
    Sharp,
    /// Brakes evenly (`p` = 1).
    Linear,
    /// Eases out gently (`p` = 2).
    #[default]
    Smooth,
    /// Trails a long, soft tail (`p` = 4).
    Floaty,
}

impl GlideShape {
    /// Every shape, sharpest first.
    pub const ALL: [Self; 4] = [Self::Sharp, Self::Linear, Self::Smooth, Self::Floaty];

    /// The exponent `p` of the glide's speed curve. Crate-private: consumers
    /// read the curve through [`GlideCurve`](crate::scroll::GlideCurve).
    #[must_use]
    pub(crate) const fn exponent(self) -> f64 {
        match self {
            Self::Sharp => 0.5,
            Self::Linear => 1.0,
            Self::Smooth => 2.0,
            Self::Floaty => 4.0,
        }
    }
}

/// Momentum-scrolling settings resolved for the agent: every value inside its
/// selectable range and in physical units. Only [`MomentumScrolling::resolve`]
/// builds one, and only while momentum scrolling is on.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MomentumParams {
    pixels_per_notch: f64,
    glide_shape: GlideShape,
    max_glide_speed: f64,
    glide_length: Duration,
    repeat_boost: f64,
}

impl MomentumParams {
    /// Reference pixels one wheel notch scrolls.
    #[must_use]
    pub const fn pixels_per_notch(&self) -> f64 {
        self.pixels_per_notch
    }

    /// How the glide slows toward its stop.
    #[must_use]
    pub const fn glide_shape(&self) -> GlideShape {
        self.glide_shape
    }

    /// The fastest one spin sends the page gliding, px/s.
    #[must_use]
    pub const fn max_glide_speed(&self) -> f64 {
        self.max_glide_speed
    }

    /// The glide's time constant: it covers its start speed times this.
    #[must_use]
    pub const fn glide_length(&self) -> Duration {
        self.glide_length
    }

    /// Glide multiplier per repeated spin, `>= 1.0` (1 is off).
    #[must_use]
    pub const fn repeat_boost(&self) -> f64 {
        self.repeat_boost
    }
}

impl MomentumScrolling {
    /// Selectable pixels per notch.
    pub const PIXELS_PER_NOTCH_MIN: u16 = 10;
    /// See [`Self::PIXELS_PER_NOTCH_MIN`].
    pub const PIXELS_PER_NOTCH_MAX: u16 = 60;
    /// Selectable max glide speeds, px/s.
    pub const MAX_GLIDE_SPEED_MIN: u16 = 2000;
    /// See [`Self::MAX_GLIDE_SPEED_MIN`].
    pub const MAX_GLIDE_SPEED_MAX: u16 = 15000;
    /// Selectable glide lengths, ms.
    pub const GLIDE_MS_MIN: u16 = 150;
    /// See [`Self::GLIDE_MS_MIN`].
    pub const GLIDE_MS_MAX: u16 = 1200;
    /// Largest selectable repeat speed-up, percent.
    pub const REPEAT_BOOST_MAX: u16 = 200;

    /// The settings the agent runs with, each clamped into its range - or
    /// `None` while momentum scrolling is off.
    #[must_use]
    pub fn resolve(&self) -> Option<MomentumParams> {
        self.enabled.then(|| self.params())
    }

    /// These settings clamped into their ranges, whether or not momentum
    /// scrolling is on - for showing what they would do.
    #[must_use]
    pub fn params(&self) -> MomentumParams {
        MomentumParams {
            pixels_per_notch: f64::from(
                self.pixels_per_notch
                    .clamp(Self::PIXELS_PER_NOTCH_MIN, Self::PIXELS_PER_NOTCH_MAX),
            ),
            glide_shape: self.glide_shape,
            max_glide_speed: f64::from(
                self.max_glide_speed
                    .clamp(Self::MAX_GLIDE_SPEED_MIN, Self::MAX_GLIDE_SPEED_MAX),
            ),
            glide_length: Duration::from_millis(u64::from(
                self.glide_ms.clamp(Self::GLIDE_MS_MIN, Self::GLIDE_MS_MAX),
            )),
            repeat_boost: f64::from(self.repeat_boost.clamp(100, Self::REPEAT_BOOST_MAX)) / 100.0,
        }
    }
}

impl Default for MomentumScrolling {
    fn default() -> Self {
        Self {
            enabled: false,
            // About what a line event scrolls in a native macOS view.
            pixels_per_notch: 28,
            glide_shape: GlideShape::Smooth,
            max_glide_speed: 8000,
            glide_ms: 400,
            repeat_boost: 135,
        }
    }
}

/// serde default for the on-by-default [`AppSettings`] toggles
/// ([`AppSettings::show_in_menu_bar`], [`AppSettings::capture_mouse_events`],
/// [`AppSettings::auto_download_assets`],
/// [`AppSettings::low_battery_notifications`],
/// [`AppSettings::animate_desktop_switch`]), so configs predating a field keep
/// the out-of-the-box behavior.
fn default_true() -> bool {
    true
}

/// Per-device RGB lighting: a single static color, brightness, and on/off.
/// Deliberately basic - per-key effects are a later addition.
///
/// Crosses the agent↔GUI IPC (`set_lighting`), so field order is wire format -
/// changes require a `PROTOCOL_VERSION` bump (guarded by
/// `openlogi-ipc/tests/wire_format.rs`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Lighting {
    /// Master on/off for the device's lighting. The color and brightness
    /// persist while disabled, so re-enabling restores the previous look.
    #[serde(default = "default_lighting_enabled")]
    pub enabled: bool,
    /// Static color as 6 hex digits `"RRGGBB"` (no leading `#`). A value
    /// that does not parse is rejected with its TOML location.
    #[serde(
        default = "default_lighting_color",
        deserialize_with = "deserialize_lighting_color"
    )]
    pub color: Rgb,
    /// Brightness percent (`0`-`100`).
    #[serde(
        default = "default_lighting_brightness",
        deserialize_with = "deserialize_brightness"
    )]
    pub brightness: u8,
}

/// Persisted settings for a standalone light such as Logitech Litra.
///
/// Brightness is stored as a normalized percentage so the same config shape
/// works for lumen-based, percentage-based, and stepped light protocols. The
/// selected driver maps it to its native range when applying the setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LightSettings {
    /// Whether the light should be on.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Link power to aggregate host-camera activity. This is a policy setting:
    /// brightness, colour temperature, and the persisted manual power choice
    /// remain independent from the transient effective power state.
    #[serde(default, skip_serializing_if = "is_false")]
    pub auto_camera: bool,
    /// Brightness across the device's advertised range.
    #[serde(
        default = "default_light_brightness",
        deserialize_with = "deserialize_brightness"
    )]
    pub brightness_percent: u8,
    /// Desired colour temperature, when the device supports it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temperature_kelvin: Option<u16>,
    /// Optional colour for a driver that exposes RGB controls.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<Rgb>,
}

const fn default_light_brightness() -> u8 {
    100
}

impl Default for LightSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            auto_camera: false,
            brightness_percent: default_light_brightness(),
            temperature_kelvin: None,
            color: None,
        }
    }
}

impl LightSettings {
    /// Create settings with a normalized brightness percentage.
    #[must_use]
    pub fn new(enabled: bool, brightness_percent: u8, temperature_kelvin: Option<u16>) -> Self {
        Self {
            enabled,
            auto_camera: false,
            brightness_percent: brightness_percent.min(100),
            temperature_kelvin,
            color: None,
        }
    }

    /// The settings once a light has taken `command`. A brightness in the
    /// light's native unit changes nothing saved: settings keep brightness as
    /// a percentage of the light's range, which the command does not name.
    pub fn apply(&mut self, command: LightCommand) {
        match command {
            LightCommand::Power(enabled) => self.enabled = enabled,
            LightCommand::BrightnessPercent(percent) => self.brightness_percent = percent.min(100),
            LightCommand::TemperatureKelvin(kelvin) => self.temperature_kelvin = Some(kelvin),
            LightCommand::BrightnessNative(_) => {}
        }
    }

    /// Take the values changed on the light itself in place of these.
    pub fn apply_changes_on_light(&mut self, changed: ChangedOnLight) {
        if let Some(enabled) = changed.enabled {
            self.enabled = enabled;
        }
        if let Some(percent) = changed.brightness_percent {
            self.brightness_percent = percent;
        }
        if let Some(kelvin) = changed.temperature_kelvin {
            self.temperature_kelvin = Some(kelvin);
        }
    }
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde's skip_serializing_if requires a fn(&T) -> bool signature"
)]
const fn is_true(value: &bool) -> bool {
    *value
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde's skip_serializing_if requires a fn(&T) -> bool signature"
)]
const fn is_false(value: &bool) -> bool {
    !*value
}

impl Default for Lighting {
    fn default() -> Self {
        Self {
            enabled: default_lighting_enabled(),
            color: default_lighting_color(),
            brightness: default_lighting_brightness(),
        }
    }
}

fn default_lighting_enabled() -> bool {
    true
}

fn default_lighting_color() -> Rgb {
    Rgb::WHITE
}

fn default_lighting_brightness() -> u8 {
    100
}

/// Reject brightness outside the UI and hardware contract.
fn deserialize_brightness<'de, D>(deserializer: D) -> Result<u8, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = u8::deserialize(deserializer)?;
    if value <= 100 {
        Ok(value)
    } else {
        Err(serde::de::Error::custom(format_args!(
            "brightness must be between 0 and 100, got {value}"
        )))
    }
}

/// Accept the optional `#` prefix supported by older releases, then parse the
/// validated RGB value.
fn deserialize_lighting_color<'de, D>(deserializer: D) -> Result<Rgb, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let color = String::deserialize(deserializer)?;
    color
        .strip_prefix('#')
        .unwrap_or(color.as_str())
        .parse()
        .map_err(serde::de::Error::custom)
}

/// Per-webcam UVC controls, keyed by control name (`brightness`, `focus`,
/// `focus_auto`, …). Each value is the raw device unit (its scale comes from
/// the camera's own min/max); auto toggles store 0/1. Persisted so values
/// survive an unplug or reboot - the GUI re-applies them over USB when the
/// camera is next viewed, since the hardware only retains them until it loses
/// power. Serializes to the same TOML table the earlier fixed-field struct
/// wrote, so existing saved controls load unchanged.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CameraControls(pub BTreeMap<String, i32>);

/// The frame size and rate a webcam's live preview asks for when it opens its
/// stream, picked in the Camera tab.
///
/// Not a UVC control: nothing is written to the camera for it, and other
/// applications negotiate their own mode. So it is stored beside
/// [`CameraControls`], not in it, and camera profiles neither capture nor
/// apply it. A camera that no longer offers the mode opens at its default.
/// Every value is non-zero, so a zero refuses to load like any other
/// out-of-range setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CameraStreamMode {
    /// Frame width in pixels.
    pub width: NonZeroU32,
    /// Frame height in pixels.
    pub height: NonZeroU32,
    /// Whole frames per second.
    pub fps: NonZeroU32,
}

/// Who owns a gaming mouse's buttons, DPI levels and report rate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OnboardMemory {
    /// Host mode.
    Off,
    /// An onboard profile.
    Profile(crate::hid::ProfileIndex),
}

/// Who runs a G-series keyboard's G1-G5 (HID++ `0x8010`). The keyboard has
/// no per-key ownership: OpenLogi takes the whole row or none of it, so
/// taking it silences every G-key without a binding. Only this explicit
/// choice takes it, never a saved G-key binding.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GKeyOwner {
    /// The keyboard's onboard actions.
    #[default]
    Keyboard,
    /// OpenLogi: every G-key runs its binding.
    #[serde(rename = "openlogi")]
    OpenLogi,
}

/// What M1-M3 and MR do while OpenLogi runs a G-series keyboard's G-keys
/// ([`GKeyOwner::OpenLogi`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GamingKeyMode {
    /// M1-M3 switch G1-G5 between three profiles, starting on M1 each time
    /// capture starts. MR keeps its onboard function.
    #[default]
    Profiles,
    /// G1-G5, M1-M3 and MR are nine keys with a binding each. G1-G5 run their
    /// M1 profile.
    NineButtons,
}

/// Vertical wheel reporting resolution for HID++ `0x2121 HiResWheel`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScrollResolution {
    /// One scroll report per physical ratchet step.
    Low,
    /// Finer-grained reports between physical ratchet steps.
    High,
}

/// Scroll-wheel mode for [`SmartShift`]: free-spin or ratchet (clicky).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WheelMode {
    /// Free-spin - the wheel rotates without detents.
    Free,
    /// Ratchet (clicky) scrolling. With SmartShift enabled the firmware
    /// auto-releases into free-spin past the configured
    /// [`auto_disengage`](SmartShift::auto_disengage) speed.
    Ratchet,
}

/// SmartShift auto-disengage out-of-box default (`16`, approx. 4 turn/s, per the
/// x2110 / x2111 spec). The sensitivity slider's default.
pub const SMARTSHIFT_AUTO_DISENGAGE_DEFAULT: SmartShiftThreshold =
    match SmartShiftThreshold::try_new(16) {
        Ok(value) => value,
        Err(_) => panic!("valid default SmartShift threshold"),
    };

/// Smallest auto-disengage threshold OpenLogi will store or apply (`8` ≈
/// 2 turn/s). Below this the ratchet releases into free-spin at everyday scroll
/// speeds, leaving the wheel "stuck" spinning (#317); `0` is also the firmware
/// "do not change" sentinel that must never be stored as a real value. A
/// persisted threshold below this floor is rejected on load.
pub const SMARTSHIFT_MIN_AUTO_DISENGAGE: SmartShiftThreshold = match SmartShiftThreshold::try_new(8)
{
    Ok(value) => value,
    Err(_) => panic!("valid minimum SmartShift threshold"),
};

/// Reject a persisted auto-disengage threshold below the supported floor.
fn deserialize_auto_disengage<'de, D>(deserializer: D) -> Result<SmartShiftAutoDisengage, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = SmartShiftAutoDisengage::deserialize(deserializer)?;
    if SmartShift::accepts_auto_disengage(value) {
        Ok(value)
    } else {
        Err(serde::de::Error::custom(format_args!(
            "SmartShift auto_disengage must be between {SMARTSHIFT_MIN_AUTO_DISENGAGE} and 255, got {}",
            u8::from(value)
        )))
    }
}

/// Per-device SmartShift wheel configuration, persisted so the agent can
/// re-apply it when the device reconnects: the values are written to device
/// RAM and do not survive a power cycle (#189), despite earlier assumptions
/// that the device kept them in NVM.
///
/// Config-file only - never crosses the IPC (the agent reads it from
/// `config.toml` on reload), so it is free to evolve without a
/// `PROTOCOL_VERSION` bump.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SmartShift {
    /// The persisted wheel mode, re-applied to device RAM on reconnect.
    pub mode: WheelMode,
    /// SmartShift auto-disengage threshold (`0x08`-`0xFE`, in 0.25 turn/s
    /// steps), or `0xFF` for a permanently engaged ratchet. A persisted value
    /// below [`SMARTSHIFT_MIN_AUTO_DISENGAGE`] is rejected on load.
    #[serde(deserialize_with = "deserialize_auto_disengage")]
    pub auto_disengage: SmartShiftAutoDisengage,
    /// Tunable-torque level in percent of the wheel's maximum force
    /// (`1`-`100`), `0` when the device reports no torque level. A persisted
    /// value above `100` is rejected on load.
    #[serde(with = "crate::hid::smartshift::optional_tunable_torque")]
    pub tunable_torque: Option<TunableTorque>,
}

impl SmartShift {
    /// Whether a firmware auto-disengage value is safe to persist and reapply.
    /// The config parser and interactive writers share this policy.
    #[must_use]
    pub fn accepts_auto_disengage(value: SmartShiftAutoDisengage) -> bool {
        !matches!(value, SmartShiftAutoDisengage::Threshold(threshold) if threshold < SMARTSHIFT_MIN_AUTO_DISENGAGE)
    }

    /// Convert a live firmware [`SmartShiftStatus`] into a persistable
    /// [`SmartShift`] entry, raising any sub-floor firmware threshold (such as
    /// `4` on MX Master 3) to [`SMARTSHIFT_AUTO_DISENGAGE_DEFAULT`] so
    /// `config.toml` never rejects the saved value on reload.
    #[must_use]
    pub fn from_persistable_status(status: SmartShiftStatus) -> Self {
        let auto_disengage = if Self::accepts_auto_disengage(status.auto_disengage) {
            status.auto_disengage
        } else {
            SmartShiftAutoDisengage::Threshold(SMARTSHIFT_AUTO_DISENGAGE_DEFAULT)
        };
        Self {
            mode: status.mode.into(),
            auto_disengage,
            tunable_torque: status.tunable_torque,
        }
    }
}

/// The v3-and-older owner-lock choice: which control owned a device's single
/// gesture role. Deserialize-only since v4 - the load migration
/// (`Config::migrate_owner_locked_gestures`) consumes it and rewrites the
/// binding shapes, which are the whole truth from then on. Read as a bare TOML
/// scalar (`"Off"` or a [`ButtonId`] name).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum GestureOwner {
    /// Gestures were explicitly turned off for this device.
    Off,
    /// The named button owned the gesture role.
    Button(ButtonId),
}

/// Lenient legacy deserializer for v3-and-older `gesture_owner`. Those releases
/// already treated an unknown value as absent and inferred the owner; preserving
/// that behavior keeps migration compatible. Current schemas reject the field
/// before device deserialization.
pub(super) fn deserialize_gesture_owner<'de, D>(
    deserializer: D,
) -> Result<Option<GestureOwner>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let s = String::deserialize(deserializer)?;
    if s == "Off" {
        return Ok(Some(GestureOwner::Off));
    }
    // Parse the button name with a throwaway error type so an unknown token maps
    // to `None` (infer) rather than propagating an error.
    let button = ButtonId::deserialize(
        serde::de::value::StrDeserializer::<serde::de::value::Error>::new(&s),
    )
    .ok();
    Ok(button.map(GestureOwner::Button))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smartshift_rejects_values_outside_the_persisted_contract() {
        let parse = |auto_disengage: u8, tunable_torque: u8| {
            let body = format!(
                "mode = \"ratchet\"\nauto_disengage = {auto_disengage}\ntunable_torque = {tunable_torque}\n"
            );
            toml::from_str::<SmartShift>(&body)
        };
        let minimum = u8::from(SMARTSHIFT_MIN_AUTO_DISENGAGE);
        parse(minimum - 1, 50)
            .expect_err("auto_disengage below the persisted minimum must be rejected");
        parse(minimum, 50).expect("the minimum itself is in contract");
        parse(0xff, 100).expect("the top of both ranges is in contract");
        parse(minimum, 101).expect_err("torque above 100% must be rejected");
        assert_eq!(
            parse(minimum, 0)
                .expect("zero torque represents unsupported hardware")
                .tunable_torque,
            None
        );
    }

    #[test]
    fn floating_thumbwheel_sensitivity_rounds_and_saturates_into_the_domain() {
        assert_eq!(u8::from(ThumbwheelSensitivity::from_rounded(49.6)), 50);
        assert_eq!(
            ThumbwheelSensitivity::from_rounded(f32::NAN),
            ThumbwheelSensitivity::MIN
        );
        assert_eq!(
            ThumbwheelSensitivity::from_rounded(f32::NEG_INFINITY),
            ThumbwheelSensitivity::MIN
        );
        assert_eq!(
            ThumbwheelSensitivity::from_rounded(f32::INFINITY),
            ThumbwheelSensitivity::MAX
        );
    }

    #[test]
    fn momentum_scrolling_is_off_and_defaulted_in_older_configs() {
        let settings: AppSettings = toml::from_str("smooth_scroll = true").expect("parse");
        assert_eq!(settings.momentum_scrolling, MomentumScrolling::default());
        assert!(!settings.momentum_scrolling.enabled);

        let settings: AppSettings = toml::from_str(
            "[momentum_scrolling]\nenabled = true\nmax_glide_speed = 12000\nglide_shape = \"floaty\"",
        )
        .expect("parse");
        assert!(settings.momentum_scrolling.enabled);
        assert_eq!(settings.momentum_scrolling.max_glide_speed, 12000);
        assert_eq!(settings.momentum_scrolling.glide_shape, GlideShape::Floaty);
        assert_eq!(
            settings.momentum_scrolling.glide_ms,
            MomentumScrolling::default().glide_ms
        );
    }

    #[test]
    fn momentum_resolves_only_while_on_and_clamps_hand_edited_values() {
        assert_eq!(MomentumScrolling::default().resolve(), None);

        let defaults = MomentumScrolling {
            enabled: true,
            ..MomentumScrolling::default()
        }
        .resolve()
        .expect("on");
        assert!((defaults.pixels_per_notch() - 28.0).abs() < f64::EPSILON);
        assert_eq!(defaults.glide_shape(), GlideShape::Smooth);
        assert!((defaults.max_glide_speed() - 8000.0).abs() < f64::EPSILON);
        assert_eq!(defaults.glide_length(), Duration::from_millis(400));
        assert!((defaults.repeat_boost() - 1.35).abs() < f64::EPSILON);

        let low = MomentumScrolling {
            enabled: true,
            pixels_per_notch: 0,
            max_glide_speed: 0,
            glide_ms: 0,
            repeat_boost: 0,
            ..MomentumScrolling::default()
        }
        .resolve()
        .expect("on");
        assert!((low.pixels_per_notch() - 10.0).abs() < 1e-9);
        assert!((low.max_glide_speed() - 2000.0).abs() < 1e-9);
        assert_eq!(low.glide_length(), Duration::from_millis(150));
        assert!((low.repeat_boost() - 1.0).abs() < 1e-9);

        let high = MomentumScrolling {
            enabled: true,
            pixels_per_notch: u16::MAX,
            glide_shape: GlideShape::Sharp,
            max_glide_speed: u16::MAX,
            glide_ms: u16::MAX,
            repeat_boost: u16::MAX,
        }
        .resolve()
        .expect("on");
        assert!((high.pixels_per_notch() - 60.0).abs() < 1e-9);
        assert_eq!(high.glide_shape(), GlideShape::Sharp);
        assert!((high.max_glide_speed() - 15000.0).abs() < 1e-9);
        assert_eq!(high.glide_length(), Duration::from_millis(1200));
        assert!((high.repeat_boost() - 2.0).abs() < 1e-9);
    }

    #[test]
    fn floating_vertical_scroll_sensitivity_rounds_and_saturates_into_the_domain() {
        assert_eq!(u8::from(VerticalScrollSensitivity::from_rounded(49.6)), 50);
        assert_eq!(
            VerticalScrollSensitivity::from_rounded(f32::NAN),
            VerticalScrollSensitivity::MIN
        );
        assert_eq!(
            VerticalScrollSensitivity::from_rounded(f32::NEG_INFINITY),
            VerticalScrollSensitivity::MIN
        );
        assert_eq!(
            VerticalScrollSensitivity::from_rounded(f32::INFINITY),
            VerticalScrollSensitivity::MAX
        );
    }

    #[test]
    fn developer_mode_defaults_off_and_roundtrips_cleanly() {
        let default = AppSettings::default();
        assert!(!default.developer_mode);
        assert!(default.allow_device_layout_studio);
        assert!(!default.is_device_layout_studio_allowed());
        let serialized_default = toml::to_string(&default).expect("serialize default settings");
        assert!(
            !serialized_default.contains("developer_mode"),
            "default developer_mode = false must be omitted from config.toml"
        );
        assert!(
            !serialized_default.contains("allow_device_layout_studio"),
            "default allow_device_layout_studio = true must be omitted from config.toml"
        );

        let enabled = AppSettings {
            developer_mode: true,
            ..AppSettings::default()
        };
        assert!(enabled.is_device_layout_studio_allowed());
        let serialized_enabled = toml::to_string(&enabled).expect("serialize enabled settings");
        assert!(serialized_enabled.contains("developer_mode = true"));
        let parsed: AppSettings =
            toml::from_str(&serialized_enabled).expect("parse enabled settings");
        assert!(parsed.developer_mode);
        assert!(parsed.allow_device_layout_studio);
        assert!(parsed.is_device_layout_studio_allowed());

        let studio_forbidden = AppSettings {
            developer_mode: true,
            allow_device_layout_studio: false,
            ..AppSettings::default()
        };
        assert!(!studio_forbidden.is_device_layout_studio_allowed());
        let serialized_forbidden =
            toml::to_string(&studio_forbidden).expect("serialize studio_forbidden");
        assert!(serialized_forbidden.contains("allow_device_layout_studio = false"));
        let parsed_forbidden: AppSettings =
            toml::from_str(&serialized_forbidden).expect("parse studio_forbidden");
        assert!(parsed_forbidden.developer_mode);
        assert!(!parsed_forbidden.allow_device_layout_studio);
        assert!(!parsed_forbidden.is_device_layout_studio_allowed());
    }
}
