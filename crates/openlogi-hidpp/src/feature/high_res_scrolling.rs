//! Implements the legacy `HighResolutionScrolling` feature (ID `0x2120`).
//!
//! Used by Unifying and Bluetooth devices predating `0x2121 HiResWheel`, such
//! as the MX Master (Gen 1), MX Anywhere 2, M720, M545, M510 (44051), and M335.

use openlogi_hidpp_derive::Feature;

use crate::{
    feature::{DecodeEvent, EventSource, FeatureEndpoint},
    protocol::v20::{self, Hidpp20Error},
};

/// Capability bit in `getWheelCapability` byte `1` indicating a ratchet switch.
const CAP_HAS_SWITCH: u8 = 0x01;

/// Capability bit in `getWheelCapability` byte `1` indicating hardware scroll inversion.
const CAP_HAS_INVERT: u8 = 0x04;

/// Mode bit in `getWheelMode` / `setWheelMode` byte `0` enabling high-resolution reporting.
const MODE_HIGH_RESOLUTION: u8 = 0x02;

/// Mode bit in `getWheelMode` / `setWheelMode` byte `0` enabling inverted scroll direction.
const MODE_INVERTED: u8 = 0x04;

/// Event sub-id for wheel movement reports.
const EVENT_WHEEL_MOVEMENT: u8 = 0;

/// Minimum wire payload bytes required for a `0x2120` wheel movement report.
const MOVEMENT_MIN_PAYLOAD_LEN: usize = 3;

/// Implements the `HighResolutionScrolling` / `0x2120` feature.
#[derive(Feature)]
#[creatable(id = 0x2120, version = 0)]
pub struct HighResScrollingFeature {
    /// The endpoint this feature talks to.
    endpoint: FeatureEndpoint,

    /// Publishes decoded events to listeners.
    events: EventSource<HighResScrollingEvent>,
}

/// Capabilities reported by [`HighResScrollingFeature::get_wheel_capability`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct HighResScrollingCapability {
    /// Resolution multiplier relative to standard ratchet reporting (`0` means `8` on early firmware).
    pub multiplier: u8,
    /// Whether the mouse has a physical free-spin / ratchet switch.
    pub has_switch: bool,
    /// Whether firmware-level scroll direction inversion is supported.
    pub has_invert: bool,
    /// Unmodified capability flags byte (`payload[1]`).
    pub raw_flags: u8,
}

impl HighResScrollingCapability {
    #[must_use]
    fn from_payload(payload: &[u8; 16]) -> Self {
        let flags = payload[1];
        Self {
            multiplier: payload[0],
            has_switch: flags & CAP_HAS_SWITCH != 0,
            has_invert: flags & CAP_HAS_INVERT != 0,
            raw_flags: flags,
        }
    }
}

/// Wheel mode reported by [`HighResScrollingFeature::get_wheel_mode`] and written by
/// [`HighResScrollingFeature::set_wheel_mode`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct HighResScrollingMode {
    /// Whether high-resolution scrolling reports are enabled (`0x02`).
    pub high_resolution: bool,
    /// Whether firmware scroll direction inversion is enabled (`0x04`).
    pub inverted: bool,
    /// Raw mode flags byte (`payload[0]`), preserved across read-modify-write updates.
    pub raw_flags: u8,
}

impl HighResScrollingMode {
    #[must_use]
    fn from_payload(payload: &[u8; 16]) -> Self {
        let flags = payload[0];
        Self {
            high_resolution: flags & MODE_HIGH_RESOLUTION != 0,
            inverted: flags & MODE_INVERTED != 0,
            raw_flags: flags,
        }
    }

    #[must_use]
    const fn to_request(self) -> [u8; 3] {
        let mut flags = self.raw_flags & !(MODE_HIGH_RESOLUTION | MODE_INVERTED);
        if self.high_resolution {
            flags |= MODE_HIGH_RESOLUTION;
        }
        if self.inverted {
            flags |= MODE_INVERTED;
        }
        [flags, 0, 0]
    }
}

/// Unsolicited event emitted by [`HighResScrollingFeature`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub enum HighResScrollingEvent {
    /// Vertical scroll wheel movement notification (event `0`).
    WheelMovement {
        /// Upper-nibble flags from byte `0` (`payload[0] & 0xf0`; bit `4` (`0x10`) indicates high resolution).
        flags: u8,
        /// Sampling periods count from the lower nibble of byte `0` (`payload[0] & 0x0f`).
        periods: u8,
        /// Signed 16-bit big-endian vertical scroll delta (`payload[1..=2]`).
        delta_v: i16,
    },
}

impl HighResScrollingEvent {
    /// Flag bit (`0x10`) in `flags` indicating high-resolution movement.
    pub const HI_RES_FLAG: u8 = 0x10;

    /// Returns whether this movement report carries high-resolution units.
    #[must_use]
    pub const fn is_high_resolution(self) -> bool {
        match self {
            Self::WheelMovement { flags, .. } => flags & Self::HI_RES_FLAG != 0,
        }
    }
}

impl DecodeEvent for HighResScrollingEvent {
    fn decode(sub_id: u8, payload: &[u8; 16]) -> Option<Self> {
        if sub_id != EVENT_WHEEL_MOVEMENT {
            return None;
        }
        Some(Self::WheelMovement {
            flags: payload[0] & 0xf0,
            periods: payload[0] & 0x0f,
            delta_v: i16::from_be_bytes([payload[1], payload[2]]),
        })
    }

    fn min_payload_len(sub_id: u8) -> usize {
        if sub_id == EVENT_WHEEL_MOVEMENT {
            MOVEMENT_MIN_PAYLOAD_LEN
        } else {
            0
        }
    }
}

/// Decodes an unsolicited `0x2120` HID++ message addressed to `(device_index, feature_index)`.
#[must_use]
pub fn decode_event(
    msg: &v20::Message,
    device_index: u8,
    feature_index: u8,
) -> Option<HighResScrollingEvent> {
    let header = msg.header();
    if header.device_index != device_index
        || header.feature_index != feature_index
        || header.software_id.to_lo() != 0
    {
        return None;
    }
    HighResScrollingEvent::decode_message(msg)
}

impl HighResScrollingFeature {
    /// Retrieves the high-resolution wheel capabilities (function `0`).
    pub async fn get_wheel_capability(&self) -> Result<HighResScrollingCapability, Hidpp20Error> {
        let payload = self.endpoint.call(0, [0; 3]).await?.extend_payload();
        Ok(HighResScrollingCapability::from_payload(&payload))
    }

    /// Retrieves the current wheel mode (function `1`).
    pub async fn get_wheel_mode(&self) -> Result<HighResScrollingMode, Hidpp20Error> {
        let payload = self.endpoint.call(1, [0; 3]).await?.extend_payload();
        Ok(HighResScrollingMode::from_payload(&payload))
    }

    /// Updates the wheel mode while preserving untouched bits in `mode.raw_flags` (function `2`).
    pub async fn set_wheel_mode(
        &self,
        mode: HighResScrollingMode,
    ) -> Result<HighResScrollingMode, Hidpp20Error> {
        let payload = self
            .endpoint
            .call(2, mode.to_request())
            .await?
            .extend_payload();
        Ok(HighResScrollingMode::from_payload(&payload))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::{
        HighResScrollingCapability, HighResScrollingEvent, HighResScrollingFeature,
        HighResScrollingMode, decode_event,
    };
    use crate::{
        channel::mock::{MockRawHidChannel, channel_with_reader},
        feature::{CreatableFeature as _, EmittingFeature as _},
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
    fn capability_and_mode_round_trip_untouched_bits() {
        futures::executor::block_on(async {
            let (raw, handle) = MockRawHidChannel::new();
            let channel = Arc::new(channel_with_reader(raw).await);
            let feature = HighResScrollingFeature::new(Arc::clone(&channel), 1, 5);

            handle.queue_response(Message::Short(header(1, 5, 0, 1), [8, 0x85, 0]).into());
            let Ok(cap) = feature.get_wheel_capability().await else {
                panic!("get_wheel_capability failed");
            };
            assert_eq!(
                cap,
                HighResScrollingCapability {
                    multiplier: 8,
                    has_switch: true,
                    has_invert: true,
                    raw_flags: 0x85,
                }
            );

            handle.queue_response(Message::Short(header(1, 5, 1, 1), [0x81, 0, 0]).into());
            let Ok(mut mode) = feature.get_wheel_mode().await else {
                panic!("get_wheel_mode failed");
            };
            assert!(!mode.high_resolution);
            assert!(!mode.inverted);
            assert_eq!(mode.raw_flags, 0x81);

            mode.high_resolution = true;
            mode.inverted = true;
            handle.queue_response(Message::Short(header(1, 5, 2, 1), [0x87, 0, 0]).into());
            let Ok(applied) = feature.set_wheel_mode(mode).await else {
                panic!("set_wheel_mode failed");
            };
            assert_eq!(
                applied,
                HighResScrollingMode {
                    high_resolution: true,
                    inverted: true,
                    raw_flags: 0x87,
                }
            );

            let written = handle.written_reports();
            let Some(last) = written.last() else {
                panic!("no report written");
            };
            assert_eq!(&last[4..7], &[0x87, 0, 0]);
        });
    }

    #[test]
    fn decodes_short_and_long_movement_events() {
        futures::executor::block_on(async {
            let (raw, handle) = MockRawHidChannel::new();
            let channel = Arc::new(channel_with_reader(raw).await);
            let feature = HighResScrollingFeature::new(Arc::clone(&channel), 2, 6);
            let rx = feature.listen();

            let [hi, lo] = (-24i16).to_be_bytes();
            let short_event = Message::Short(header(2, 6, 0, 0), [0x12, hi, lo]);
            assert_eq!(
                decode_event(&short_event, 2, 6),
                Some(HighResScrollingEvent::WheelMovement {
                    flags: 0x10,
                    periods: 2,
                    delta_v: -24,
                })
            );

            handle.send_incoming(short_event.into()).await;
            let Ok(received) = rx.recv().await else {
                panic!("expected wheel movement event");
            };
            assert!(received.is_high_resolution());
            assert_eq!(
                received,
                HighResScrollingEvent::WheelMovement {
                    flags: 0x10,
                    periods: 2,
                    delta_v: -24,
                }
            );
        });
    }
}
