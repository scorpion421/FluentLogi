//! Implements the strictly read-only `KeyboardInternationalLayouts` feature
//! (ID `0x4540`, version 0) reporting a keyboard's factory physical keycap
//! layout code.
//!
//! Verified against Logi Options+ (`devio::Feature4540KBLayout::GetKeyboardLayout`)
//! and live hardware (`MX Mechanical` `0xb366` returning `0x04` = German ISO):
//!
//! - `getKeyboardLayout` (function `0`) takes no parameters and returns the
//!   factory layout ID in payload byte `0` (`logi.protocol.keyboard.Layout`).
//! - Function `1` is rejected by firmware with `InvalidFunctionId` (`0x07`).
//! - By hardware and type-system design this module exposes zero write methods.

use openlogi_hidpp_derive::Feature;

use crate::{feature::FeatureEndpoint, protocol::v20::Hidpp20Error};

/// Strictly read-only implementation of HID++ `KeyboardInternationalLayouts` (`0x4540`).
#[derive(Feature)]
#[creatable(id = 0x4540, version = 0)]
pub struct KeyboardInternationalLayoutsFeature {
    /// The endpoint this feature talks to.
    endpoint: FeatureEndpoint,
}

impl KeyboardInternationalLayoutsFeature {
    /// Reads the keyboard's factory physical keycap layout identifier
    /// (function `0`, `getKeyboardLayout`).
    pub async fn get_keyboard_layout(&self) -> Result<u8, Hidpp20Error> {
        let payload = self.endpoint.call(0, [0; 3]).await?.extend_payload();
        Ok(Self::decode_layout(&payload))
    }

    /// Extracts the factory layout byte from a `getKeyboardLayout` response payload.
    #[must_use]
    pub const fn decode_layout(payload: &[u8; 16]) -> u8 {
        payload[0]
    }
}

#[cfg(test)]
mod tests {
    use super::KeyboardInternationalLayoutsFeature;
    use crate::feature::CreatableFeature;

    #[test]
    fn metadata_matches_hidpp_0x4540_v0() {
        assert_eq!(KeyboardInternationalLayoutsFeature::ID, 0x4540);
        assert_eq!(KeyboardInternationalLayoutsFeature::STARTING_VERSION, 0);
    }

    #[test]
    fn decode_layout_reads_first_byte_and_ignores_padding() {
        let mut payload = [0xff; 16];
        payload[0] = 0x04; // German ISO on MX Mechanical
        assert_eq!(
            KeyboardInternationalLayoutsFeature::decode_layout(&payload),
            0x04
        );

        payload[0] = 0x00; // Unspecified / invalid
        assert_eq!(
            KeyboardInternationalLayoutsFeature::decode_layout(&payload),
            0x00
        );

        payload[0] = 0x7f; // Future unknown layout byte preserved verbatim
        assert_eq!(
            KeyboardInternationalLayoutsFeature::decode_layout(&payload),
            0x7f
        );
    }
}
