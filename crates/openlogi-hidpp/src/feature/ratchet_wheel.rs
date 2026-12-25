//! Implements the `RatchetWheel` feature (ID `0x2130`).
//!
//! Controls diversion of standard ratchet scroll wheel movement to HID++
//! notifications on legacy HID++ 2.0 mice.

use openlogi_hidpp_derive::Feature;

use crate::{
    feature::{DecodeEvent, EventSource, FeatureEndpoint},
    protocol::v20::Hidpp20Error,
};

/// Bit `0` of `wheelMode`: `1` diverts wheel movement to HID++, `0` keeps native HID reporting.
const MODE_DIVERTED: u8 = 0x01;

/// Implements the `RatchetWheel` / `0x2130` feature.
#[derive(Feature)]
#[creatable(id = 0x2130, version = 0)]
pub struct RatchetWheelFeature {
    /// The endpoint this feature talks to.
    endpoint: FeatureEndpoint,

    /// Publishes diverted wheel movement events to listeners.
    events: EventSource<RatchetWheelEvent>,
}

/// Unsolicited event emitted by [`RatchetWheelFeature`] while wheel reporting is diverted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub enum RatchetWheelEvent {
    /// Diverted wheel movement notification (event `0`).
    WheelMovement {
        /// Signed ratchet delta (`payload[0]`).
        delta: i8,
        /// Optional signed 16-bit big-endian fine delta (`payload[1..=2]`).
        hi_res_delta: i16,
    },
}

impl DecodeEvent for RatchetWheelEvent {
    fn decode(sub_id: u8, payload: &[u8; 16]) -> Option<Self> {
        if sub_id != 0 {
            return None;
        }
        Some(Self::WheelMovement {
            delta: i8::from_be_bytes([payload[0]]),
            hi_res_delta: i16::from_be_bytes([payload[1], payload[2]]),
        })
    }
}

impl RatchetWheelFeature {
    /// Retrieves whether ratchet wheel movement is diverted to HID++ (function `0`).
    pub async fn get_wheel_mode(&self) -> Result<bool, Hidpp20Error> {
        let payload = self.endpoint.call(0, [0; 3]).await?.extend_payload();
        Ok(payload[0] & MODE_DIVERTED != 0)
    }

    /// Sets whether ratchet wheel movement is diverted to HID++ and returns the applied state (function `1`).
    pub async fn set_wheel_mode(&self, diverted: bool) -> Result<bool, Hidpp20Error> {
        let payload = self
            .endpoint
            .call(1, [u8::from(diverted), 0, 0])
            .await?
            .extend_payload();
        Ok(payload[0] & MODE_DIVERTED != 0)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::{RatchetWheelEvent, RatchetWheelFeature};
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
    fn reads_and_writes_diverted_wheel_mode_and_emits_events() {
        futures::executor::block_on(async {
            let (raw, handle) = MockRawHidChannel::new();
            let channel = Arc::new(channel_with_reader(raw).await);
            let feature = RatchetWheelFeature::new(Arc::clone(&channel), 1, 7);
            let rx = feature.listen();

            handle.queue_response(Message::Short(header(1, 7, 0, 1), [0x00, 0, 0]).into());
            let Ok(initial) = feature.get_wheel_mode().await else {
                panic!("get_wheel_mode failed");
            };
            assert!(!initial);

            handle.queue_response(Message::Short(header(1, 7, 1, 1), [0x01, 0, 0]).into());
            let Ok(applied) = feature.set_wheel_mode(true).await else {
                panic!("set_wheel_mode failed");
            };
            assert!(applied);

            let written = handle.written_reports();
            let Some(last) = written.last() else {
                panic!("no report written");
            };
            assert_eq!(&last[4..7], &[0x01, 0, 0]);

            handle
                .send_incoming(Message::Short(header(1, 7, 0, 0), [0xff, 0x00, 0x00]).into())
                .await;
            let Ok(event) = rx.recv().await else {
                panic!("expected wheel movement event");
            };
            assert_eq!(
                event,
                RatchetWheelEvent::WheelMovement {
                    delta: -1,
                    hi_res_delta: 0,
                }
            );
        });
    }
}
