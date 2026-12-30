//! HID device access status for `openlogi-hid`.
//!
//! On Windows, raw HID++ access requires no OS privacy consent gate.

/// Whether this process currently holds HID input-monitoring access.
#[must_use]
pub const fn has_access() -> bool {
    true
}

/// No-op on Windows, where HID access has no privacy consent prompt.
pub const fn request_access() {}
