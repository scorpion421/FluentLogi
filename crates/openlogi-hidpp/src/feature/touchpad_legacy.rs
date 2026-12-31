//! Implements legacy HID++ 2.0 touchpad gesture and tap features:
//! `TouchpadFwItems` (`0x6010`), `TouchpadSwItems` (`0x6011`), and `TapEnable` (`0x6020`).
//!
//! Used by integrated keyboard touchpads and standalone touchpads such as the
//! K400, K400 Plus, K830, T650, and TK820.

use openlogi_hidpp_derive::Feature;

use crate::{feature::FeatureEndpoint, protocol::v20::Hidpp20Error};

bitflags::bitflags! {
    /// Gesture and tap item bitflags for `0x6010` (`TouchpadFwItems`) and `0x6011` (`TouchpadSwItems`).
    ///
    /// Decoded via [`Self::from_bits_retain`] so firmware-specific bits beyond
    /// bit `5` survive round-trips intact.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
    #[cfg_attr(feature = "serde", derive(serde::Serialize))]
    pub struct TouchpadItemFlags: u16 {
        /// Tap-to-click enabled (`1 << 0`).
        const TAP = 1 << 0;
        /// Two-finger vertical scrolling enabled (`1 << 1`).
        const VERTICAL_SCROLL = 1 << 1;
        /// Two-finger horizontal scrolling enabled (`1 << 2`).
        const HORIZONTAL_SCROLL = 1 << 2;
        /// Single-finger edge scrolling enabled (`1 << 3`).
        const EDGE_SCROLL = 1 << 3;
        /// Natural (content-tracks-finger) scrolling direction enabled (`1 << 4`).
        const NATURAL_SCROLL = 1 << 4;
        /// Pinch-to-zoom gesture enabled (`1 << 5`).
        const ZOOM = 1 << 5;
    }
}

impl TouchpadItemFlags {
    /// Wraps a single-byte item bitmask while retaining all unknown bits.
    #[must_use]
    pub const fn from_byte(byte: u8) -> Self {
        Self::from_bits_retain(u16::from_le_bytes([byte, 0]))
    }

    /// Extracts the low 8-bit mask sent to `setItems`.
    #[must_use]
    pub const fn to_byte(self) -> u8 {
        self.bits().to_le_bytes()[0]
    }
}

/// Touchpad item state and capability masks returned by `getItems` on `0x6010` and `0x6011`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct TouchpadItems {
    /// Currently enabled items.
    pub enabled: TouchpadItemFlags,
    /// Items that can be toggled independently of other items.
    pub independent: TouchpadItemFlags,
    /// Items supported by the device firmware.
    pub supported: TouchpadItemFlags,
}

impl TouchpadItems {
    /// Decodes Solaar's `0x6010` 3-byte `(enabled, independent, supported)` layout.
    #[must_use]
    const fn from_single_byte_masks(payload: &[u8; 16]) -> Self {
        Self {
            enabled: TouchpadItemFlags::from_byte(payload[0]),
            independent: TouchpadItemFlags::from_byte(payload[1]),
            supported: TouchpadItemFlags::from_byte(payload[2]),
        }
    }

    /// Decodes `0x6011` replies: 3-byte `(enabled, independent, supported)` when bytes `4..6`
    /// are zero, or 16-bit big-endian `(enabled, independent, supported)` when a 16-bit
    /// supported mask is present in bytes `4..=5`.
    #[must_use]
    const fn from_sw_payload(payload: &[u8; 16]) -> Self {
        if payload[4] == 0 && payload[5] == 0 {
            Self::from_single_byte_masks(payload)
        } else {
            Self {
                enabled: TouchpadItemFlags::from_bits_retain(u16::from_be_bytes([
                    payload[0], payload[1],
                ])),
                independent: TouchpadItemFlags::from_bits_retain(u16::from_be_bytes([
                    payload[2], payload[3],
                ])),
                supported: TouchpadItemFlags::from_bits_retain(u16::from_be_bytes([
                    payload[4], payload[5],
                ])),
            }
        }
    }

    /// Returns the low byte of [`Self::enabled`] suitable for `set_items`.
    #[must_use]
    pub const fn enabled_byte(self) -> u8 {
        self.enabled.to_byte()
    }

    /// Returns the low byte of [`Self::independent`].
    #[must_use]
    pub const fn independent_byte(self) -> u8 {
        self.independent.to_byte()
    }

    /// Returns the low byte of [`Self::supported`].
    #[must_use]
    pub const fn supported_byte(self) -> u8 {
        self.supported.to_byte()
    }
}

/// Implements the `TouchpadFwItems` / `0x6010` feature.
#[derive(Clone, Feature)]
#[creatable(id = 0x6010, version = 0)]
pub struct TouchpadFwItemsFeature {
    /// The endpoint this feature talks to.
    endpoint: FeatureEndpoint,
}

impl TouchpadFwItemsFeature {
    /// Retrieves the firmware touchpad items: `(enabled, independent, supported)` in bytes `0..3` (function `0`).
    pub async fn get_items(&self) -> Result<TouchpadItems, Hidpp20Error> {
        let payload = self.endpoint.call(0, [0; 3]).await?.extend_payload();
        Ok(TouchpadItems::from_single_byte_masks(&payload))
    }

    /// Writes the 1-byte enabled items bitmask and returns the echoed byte (function `1`).
    pub async fn set_items(&self, enabled: u8) -> Result<u8, Hidpp20Error> {
        let payload = self.endpoint.call(1, [enabled, 0, 0]).await?.extend_payload();
        Ok(payload[0])
    }
}

/// Implements the `TouchpadSwItems` / `0x6011` feature.
#[derive(Clone, Feature)]
#[creatable(id = 0x6011, version = 0)]
pub struct TouchpadSwItemsFeature {
    /// The endpoint this feature talks to.
    endpoint: FeatureEndpoint,
}

impl TouchpadSwItemsFeature {
    /// Retrieves the software-managed touchpad items (function `0`).
    pub async fn get_items(&self) -> Result<TouchpadItems, Hidpp20Error> {
        let payload = self.endpoint.call(0, [0; 3]).await?.extend_payload();
        Ok(TouchpadItems::from_sw_payload(&payload))
    }

    /// Writes the 1-byte enabled items bitmask and returns the echoed byte (function `1`).
    pub async fn set_items(&self, enabled: u8) -> Result<u8, Hidpp20Error> {
        let payload = self.endpoint.call(1, [enabled, 0, 0]).await?.extend_payload();
        Ok(payload[0])
    }
}

/// Implements the `TapEnable` / `0x6020` feature.
#[derive(Clone, Feature)]
#[creatable(id = 0x6020, version = 0)]
pub struct TapEnableFeature {
    /// The endpoint this feature talks to.
    endpoint: FeatureEndpoint,
}

impl TapEnableFeature {
    /// Retrieves whether tap-to-click is enabled (function `0`).
    pub async fn get_tap_enabled(&self) -> Result<bool, Hidpp20Error> {
        let payload = self.endpoint.call(0, [0; 3]).await?.extend_payload();
        Ok(payload[0] & 0x01 != 0)
    }

    /// Enables or disables tap-to-click (function `1`).
    pub async fn set_tap_enabled(&self, enabled: bool) -> Result<(), Hidpp20Error> {
        self.endpoint.call(1, [u8::from(enabled), 0, 0]).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::{
        TapEnableFeature, TouchpadFwItemsFeature, TouchpadItemFlags, TouchpadSwItemsFeature,
    };
    use crate::{
        channel::mock::{MockRawHidChannel, channel_with_reader},
        feature::CreatableFeature as _,
        nibble::U4,
        protocol::v20::{Message, MessageHeader},
    };

    fn header(device_index: u8, feature_index: u8, function: u8, software: u8) -> MessageHeader {
        MessageHeader {
            device_index,
            feature_index,
            function_id: U4::from_lo(function),
            software_id: U4::from_lo(software),
        }
    }

    #[test]
    fn touchpad_fw_items_6010_decodes_solaar_three_byte_layout_and_retains_unknown_bits() {
        futures::executor::block_on(async {
            let (raw, handle) = MockRawHidChannel::new();
            let channel = Arc::new(channel_with_reader(raw).await);
            let feature = TouchpadFwItemsFeature::new(Arc::clone(&channel), 1, 5);

            // enabled = TAP | VERTICAL_SCROLL | 0x80, independent = 0xb3, supported = 0xb7
            handle.queue_response(Message::Short(header(1, 5, 0, 1), [0x83, 0xb3, 0xb7]).into());
            let Ok(items) = feature.get_items().await else {
                panic!("get_items failed");
            };
            assert!(items.enabled.contains(TouchpadItemFlags::TAP));
            assert!(items.enabled.contains(TouchpadItemFlags::VERTICAL_SCROLL));
            assert_eq!(items.enabled_byte(), 0x83);
            assert_eq!(items.independent_byte(), 0xb3);
            assert_eq!(items.supported_byte(), 0xb7);

            let next = (items.enabled | TouchpadItemFlags::NATURAL_SCROLL).to_byte();
            assert_eq!(next, 0x93);
            handle.queue_response(Message::Short(header(1, 5, 1, 1), [0x93, 0, 0]).into());
            let Ok(echoed) = feature.set_items(next).await else {
                panic!("set_items failed");
            };
            assert_eq!(echoed, 0x93);

            let written = handle.written_reports();
            let Some(last) = written.last() else {
                panic!("no report written");
            };
            assert_eq!(&last[4..7], &[0x93, 0, 0]);
        });
    }

    #[test]
    fn touchpad_sw_items_6011_handles_one_byte_and_two_byte_masks() {
        futures::executor::block_on(async {
            let (raw, handle) = MockRawHidChannel::new();
            let channel = Arc::new(channel_with_reader(raw).await);
            let feature = TouchpadSwItemsFeature::new(Arc::clone(&channel), 2, 6);

            handle.queue_response(Message::Short(header(2, 6, 0, 1), [0x11, 0x3f, 0x3f]).into());
            let Ok(short_items) = feature.get_items().await else {
                panic!("get_items short failed");
            };
            assert_eq!(short_items.enabled_byte(), 0x11);
            assert_eq!(short_items.supported_byte(), 0x3f);

            let mut wide = [0u8; 16];
            wide[0..6].copy_from_slice(&[0x01, 0x05, 0x01, 0x3f, 0x01, 0x3f]);
            handle.queue_response(Message::Long(header(2, 6, 0, 1), wide).into());
            let Ok(wide_items) = feature.get_items().await else {
                panic!("get_items wide failed");
            };
            assert_eq!(wide_items.enabled.bits(), 0x0105);
            assert_eq!(wide_items.independent.bits(), 0x013f);
            assert_eq!(wide_items.supported.bits(), 0x013f);
        });
    }

    #[test]
    fn tap_enable_6020_reads_and_writes() {
        futures::executor::block_on(async {
            let (raw, handle) = MockRawHidChannel::new();
            let channel = Arc::new(channel_with_reader(raw).await);
            let feature = TapEnableFeature::new(Arc::clone(&channel), 1, 9);

            handle.queue_response(Message::Short(header(1, 9, 0, 1), [0x01, 0, 0]).into());
            let Ok(enabled) = feature.get_tap_enabled().await else {
                panic!("get_tap_enabled failed");
            };
            assert!(enabled);

            handle.queue_response(Message::Short(header(1, 9, 1, 1), [0x00, 0, 0]).into());
            let Ok(()) = feature.set_tap_enabled(false).await else {
                panic!("set_tap_enabled failed");
            };

            let written = handle.written_reports();
            let Some(last) = written.last() else {
                panic!("no report written");
            };
            assert_eq!(&last[4..7], &[0x00, 0, 0]);
        });
    }
}
