//! Headless orchestration for the OpenLogi background agent.
//!
//! Everything here is GUI-free: the CGEventTap hook runtime, background HID++
//! writes, DPI-cycle state, and the Actions Ring's runtime session state. It
//! was extracted from `openlogi-desktop` so the always-on agent process can own
//! the input/device path without linking gpui.
//!
//! The wire contract this agent answers over IPC lives in `openlogi-ipc`, and
//! the pure binding-map / device-ordering / Actions-Ring-timing helpers
//! shared with the GUI live in `openlogi-core` - splitting those out of this
//! crate is what keeps the GUI from linking `openlogi-hid`/`hidpp`/`async-hid`.

pub mod action_ring;
pub mod app_triggers;
pub mod backlight_overlay;
pub mod capture_plan;
pub mod crown_hud_overlay;
pub mod dfu_guard;
mod dpi;
pub mod dpi_scrub_overlay;
pub mod event_monitor;
pub mod flow;
pub mod flow_edge_flash;
pub mod hardware;
pub mod lock_keys;
pub mod macro_runner;
pub mod notices;
pub mod observable;
pub mod orchestrator;
pub mod pointer_speed;
pub mod receiver_access;
pub mod runtime;
pub mod smooth_scroll_overlay;
pub mod status_toast;
pub mod telemetry;
#[cfg(test)]
mod test_support;
pub mod watchers;

pub use dfu_guard::{DfuQuiescentBusy, DfuQuiescentGuard, FirmwareDeviceTarget};
pub use dpi::{DpiCycleState, DpiCycles};
pub use pointer_speed::PointerSpeeds;
