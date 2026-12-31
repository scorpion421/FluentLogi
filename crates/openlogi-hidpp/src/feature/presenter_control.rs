//! Implements the `PresenterControl` feature (ID `0x1a00`).
//!
//! Used by Logitech presentation remotes such as the Spotlight (`0x4065`)
//! for capability queries, haptic timer vibration alerts, and presenter notifications.

use openlogi_hidpp_derive::Feature;

use crate::{
    feature::{DecodeEvent, EventSource, FeatureEndpoint},
    protocol::v20::{self, Hidpp20Error},
};

/// Capability bit `0` in `payload[0]`: presenter includes a haptic vibrator motor.
const CAP_HAS_VIBRATOR: u8 = 0x01;

/// Capability bit `1` in `payload[0]`: presenter includes a controllable pointer/status indicator.
const CAP_HAS_POINTER_LED: u8 = 0x02;

/// Implements the `PresenterControl` / `0x1a00` feature.
#[derive(Feature)]
#[creatable(id = 0x1a00, version = 0)]
pub struct PresenterControlFeature {
    /// The endpoint this feature talks to.
    endpoint: FeatureEndpoint,

    /// Publishes unsolicited presenter events to listeners.
    events: EventSource<PresenterEvent>,
}

/// Capabilities reported by [`PresenterControlFeature::get_capabilities`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct PresenterCapabilities {
    /// Whether the presenter supports vibration playback (`payload[0] & 0x01 != 0`).
    pub has_vibrator: bool,
    /// Whether the presenter exposes pointer/indicator control (`payload[0] & 0x02 != 0`).
    pub has_pointer_led: bool,
    /// Raw capability flags byte (`payload[0]`).
    pub raw_flags: u8,
    /// Maximum advertised intensity value (`payload[1]`).
    pub max_intensity: u8,
    /// Full 16-byte zero-extended capability payload.
    pub raw: [u8; 16],
}

impl PresenterCapabilities {
    #[must_use]
    const fn from_payload(payload: [u8; 16]) -> Self {
        let flags = payload[0];
        Self {
            has_vibrator: flags & CAP_HAS_VIBRATOR != 0,
            has_pointer_led: flags & CAP_HAS_POINTER_LED != 0,
            raw_flags: flags,
            max_intensity: payload[1],
            raw: payload,
        }
    }
}

/// Unsolicited event emitted by [`PresenterControlFeature`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub enum PresenterEvent {
    /// Primary presenter notification (event sub-id `0`).
    Notification {
        /// Status or event code reported in `payload[0]`.
        status: u8,
        /// Full 16-byte zero-extended payload.
        raw: [u8; 16],
    },
    /// Unsolicited event on a non-zero sub-id.
    Other {
        /// Event sub-id (`1..=15`).
        sub_id: u8,
        /// Full 16-byte zero-extended payload.
        raw: [u8; 16],
    },
}

impl DecodeEvent for PresenterEvent {
    fn decode(sub_id: u8, payload: &[u8; 16]) -> Option<Self> {
        if sub_id == 0 {
            Some(Self::Notification {
                status: payload[0],
                raw: *payload,
            })
        } else {
            Some(Self::Other {
                sub_id,
                raw: *payload,
            })
        }
    }
}

/// Decodes an unsolicited `0x1a00` HID++ message addressed to `(device_index, feature_index)`.
#[must_use]
pub fn decode_event(
    msg: &v20::Message,
    device_index: u8,
    feature_index: u8,
) -> Option<PresenterEvent> {
    let header = msg.header();
    if header.device_index != device_index
        || header.feature_index != feature_index
        || header.software_id.to_lo() != 0
    {
        return None;
    }
    PresenterEvent::decode_message(msg)
}

impl PresenterControlFeature {
    /// Retrieves the presenter capabilities (function `0`).
    pub async fn get_capabilities(&self) -> Result<PresenterCapabilities, Hidpp20Error> {
        let payload = self.endpoint.call(0, [0; 3]).await?.extend_payload();
        Ok(PresenterCapabilities::from_payload(payload))
    }

    /// Triggers a vibration pulse with `intensity` and `duration_ms` (big-endian `u16`, function `1`).
    pub async fn vibrate(&self, intensity: u8, duration_ms: u16) -> Result<(), Hidpp20Error> {
        let [dur_hi, dur_lo] = duration_ms.to_be_bytes();
        self.endpoint.call(1, [intensity, dur_hi, dur_lo]).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::{PresenterControlFeature, PresenterEvent, decode_event};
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
    fn queries_capabilities_triggers_vibration_and_emits_events() {
        futures::executor::block_on(async {
            let (raw, handle) = MockRawHidChannel::new();
            let channel = Arc::new(channel_with_reader(raw).await);
            let feature = PresenterControlFeature::new(Arc::clone(&channel), 1, 0x0a);
            let rx = feature.listen();

            handle.queue_response(Message::Short(header(1, 0x0a, 0, 1), [0x03, 100, 0]).into());
            let Ok(caps) = feature.get_capabilities().await else {
                panic!("get_capabilities failed");
            };
            assert!(caps.has_vibrator);
            assert!(caps.has_pointer_led);
            assert_eq!(caps.raw_flags, 0x03);
            assert_eq!(caps.max_intensity, 100);

            handle.queue_response(Message::Short(header(1, 0x0a, 1, 1), [0; 3]).into());
            let Ok(()) = feature.vibrate(80, 500).await else {
                panic!("vibrate failed");
            };

            let written = handle.written_reports();
            let Some(last) = written.last() else {
                panic!("no report written");
            };
            // 80 = 0x50, 500 = 0x01f4
            assert_eq!(&last[4..7], &[0x50, 0x01, 0xf4]);

            let ev_msg = Message::Short(header(1, 0x0a, 0, 0), [0x02, 0, 0]);
            assert!(matches!(
                decode_event(&ev_msg, 1, 0x0a),
                Some(PresenterEvent::Notification { status: 0x02, .. })
            ));
            handle.send_incoming(ev_msg.into()).await;
            let Ok(received) = rx.recv().await else {
                panic!("expected presenter event");
            };
            assert!(matches!(
                received,
                PresenterEvent::Notification { status: 0x02, .. }
            ));
        });
    }
}
