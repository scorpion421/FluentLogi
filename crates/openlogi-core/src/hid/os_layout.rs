//! HID++ `0x4531 MultiPlatform` operating-system key-layout readback DTOs.

use serde::{Deserialize, Serialize};

/// Target operating-system key layout active on a `0x4531` keyboard slot.
///
/// Variants are append-only because this enum crosses bincode IPC.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum HostOsPlatform {
    /// Microsoft Windows (`Win` / `Alt` key order).
    Windows,
    /// Apple macOS (`Cmd` / `Option` key order).
    MacOs,
    /// Linux / X11 / Wayland.
    Linux,
    /// Google ChromeOS.
    ChromeOs,
    /// Apple iOS / iPadOS.
    Ios,
    /// Google Android.
    Android,
    /// Unrecognized or unreported firmware platform slot.
    Unknown,
}

impl HostOsPlatform {
    /// Platform layout expected for the host operating system running FluentLogi.
    #[must_use]
    pub const fn current_host() -> Self {
        #[cfg(target_os = "windows")]
        {
            Self::Windows
        }
        #[cfg(target_os = "macos")]
        {
            Self::MacOs
        }
        #[cfg(target_os = "linux")]
        {
            Self::Linux
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
        {
            Self::Unknown
        }
    }

    /// Human-readable English platform name.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Windows => "Windows",
            Self::MacOs => "macOS",
            Self::Linux => "Linux",
            Self::ChromeOs => "ChromeOS",
            Self::Ios => "iOS",
            Self::Android => "Android",
            Self::Unknown => "Unknown",
        }
    }
}

/// Live `0x4531 MultiPlatform` OS-layout readback for a keyboard.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OsLayoutState {
    /// Active platform layout reported by the current Easy-Switch slot.
    pub active_platform: HostOsPlatform,
    /// Whether `active_platform` matches the host OS running FluentLogi.
    pub matches_host: bool,
    /// Whether firmware allows software to switch the slot's platform.
    pub settable: bool,
}
