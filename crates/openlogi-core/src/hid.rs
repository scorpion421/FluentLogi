//! Wire-format types for HID++ device control that need no device I/O.
//!
//! These are the addressing scheme ([`route`]), read-back snapshots (DPI,
//! SmartShift), and command/error vocabularies that cross the agent-GUI IPC
//! boundary. The actual HID++ transport lives in the sibling `openlogi-hid`
//! crate, which re-exports every type here unchanged so its existing callers
//! keep using `openlogi_hid::X`; the GUI (a pure IPC client with no device
//! I/O of its own) depends on this module directly instead of linking the
//! HID stack.

pub mod backlight;
pub mod crown_touchpad;
pub mod disable_keys;
pub mod dpi;
pub mod easy_switch;
pub mod error;
pub mod fn_lock;
pub mod force_sensing;
pub mod keyboard_layout;
pub mod light;
pub mod onboard;
pub mod os_layout;
pub mod pairing;
pub mod pointer_speed;
pub mod report_rate;
pub mod route;
pub mod safety;
pub mod scroll;
pub mod sidetone;
pub mod smartshift;
pub mod solar;
pub mod telemetry;

pub use backlight::{
    BacklightChange, BacklightControls, BacklightDuration, BacklightEffect, BacklightEffects,
    BacklightMode, BacklightState, BacklightStatus,
};
pub use crown_touchpad::{
    CrownAppProfile, CrownConfig, CrownState, CrownTactileMode, TouchpadConfig,
    TouchpadGestureSupport, TouchpadState,
};
pub use disable_keys::{DisableKeysMask, DisableKeysState};
pub use dpi::{Dpi, DpiCapabilities, DpiInfo};
pub use easy_switch::{EasySwitchHosts, EasySwitchSlot, HostConnection, HostOsInfo, HostOsKind};
pub use error::{HidppFeatureErrorKind, HidppOperation, WriteError};
pub use fn_lock::FnLockState;
pub use force_sensing::ForceSensingInfo;
pub use keyboard_layout::{PhysicalFormFactor, PhysicalKeyboardLayout};
pub use light::{LightCommand, commands_for_light_settings};
pub use onboard::{OnboardMode, OnboardProfile, OnboardState, ProfileIndex};
pub use os_layout::{HostOsPlatform, OsLayoutState};
pub use pairing::{Click, PairingError, PasskeyMethod, ReceiverSelector};
pub use pointer_speed::PointerSpeed;
pub use report_rate::{ReportRate, ReportRateInfo};
pub use route::{
    DIRECT_DEVICE_INDEX, DeviceRoute, KeypadDescriptor, LOGITECH_VENDOR_ID, RECEIVERS,
    ReceiverBrand, ReceiverDescriptor, ReceiverProtocol, find_receiver, is_receiver_pid,
    receiver_display_name, speaks_unifying_protocol,
};
pub use safety::{HardwareResetReport, PersistentRemapEntry, PersistentRemapSummary};
pub use scroll::{ScrollReportingTarget, ScrollWheelMode};
pub use sidetone::SidetoneLevel;
pub use smartshift::{
    SmartShiftAutoDisengage, SmartShiftMode, SmartShiftStatus, SmartShiftThreshold, TunableTorque,
};
pub use solar::{SolarDashboardStatus, SolarLightTier};
pub use telemetry::{
    HardwareTelemetry, HardwareTelemetryCounters, MICROMETERS_PER_INCH, TelemetrySwitch,
};
