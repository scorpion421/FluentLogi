//! Implements legacy primary mouse button swap features:
//! `SwapLeftRightButton` (`0x2001`) and `ButtonSwapCancel` (`0x2005`).

use openlogi_hidpp_derive::Feature;

use crate::{
    feature::{DecodeEvent, EventSource, FeatureEndpoint},
    protocol::v20::Hidpp20Error,
};

/// Bit `0`: whether primary left/right buttons are swapped.
const FLAG_SWAPPED: u8 = 0x01;

/// Bit `0` of byte `1` on `0x2005`: whether hardware chord swap-cancel is supported.
const FLAG_SWAP_CANCEL_SUPPORTED: u8 = 0x01;

/// Implements the `SwapLeftRightButton` / `0x2001` feature.
#[derive(Clone, Feature)]
#[creatable(id = 0x2001, version = 0)]
pub struct SwapLeftRightButtonFeature {
    /// The endpoint this feature talks to.
    endpoint: FeatureEndpoint,
}

impl SwapLeftRightButtonFeature {
    /// Retrieves whether left and right mouse buttons are swapped (function `0`).
    pub async fn get_swap_enabled(&self) -> Result<bool, Hidpp20Error> {
        let payload = self.endpoint.call(0, [0; 3]).await?.extend_payload();
        Ok(payload[0] & FLAG_SWAPPED != 0)
    }

    /// Sets whether left and right mouse buttons are swapped and returns the echoed state (function `1`).
    pub async fn set_swap_enabled(&self, swapped: bool) -> Result<bool, Hidpp20Error> {
        let payload = self
            .endpoint
            .call(1, [u8::from(swapped), 0, 0])
            .await?
            .extend_payload();
        Ok(payload[0] & FLAG_SWAPPED != 0)
    }
}

/// Swap state and capabilities reported by [`ButtonSwapCancelFeature::get_swap_info`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct ButtonSwapInfo {
    /// Whether left and right mouse buttons are currently swapped (`payload[0] & 0x01 != 0`).
    pub swapped: bool,
    /// Whether hardware swap-cancel is supported (`payload[1] & 0x01 != 0`).
    pub swap_cancel_supported: bool,
}

/// Unsolicited event emitted by [`ButtonSwapCancelFeature`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub enum ButtonSwapCancelEvent {
    /// Hardware swap state changed on the device (event `0`).
    SwapChanged {
        /// New button swap state (`payload[0] & 0x01 != 0`).
        swapped: bool,
    },
}

impl DecodeEvent for ButtonSwapCancelEvent {
    fn decode(sub_id: u8, payload: &[u8; 16]) -> Option<Self> {
        if sub_id != 0 {
            return None;
        }
        Some(Self::SwapChanged {
            swapped: payload[0] & FLAG_SWAPPED != 0,
        })
    }
}

/// Implements the `ButtonSwapCancel` / `0x2005` feature.
#[derive(Feature)]
#[creatable(id = 0x2005, version = 0)]
pub struct ButtonSwapCancelFeature {
    /// The endpoint this feature talks to.
    endpoint: FeatureEndpoint,

    /// Publishes hardware swap-cancel events to listeners.
    events: EventSource<ButtonSwapCancelEvent>,
}

impl ButtonSwapCancelFeature {
    /// Retrieves the current button swap state and swap-cancel capability (function `0`).
    pub async fn get_swap_info(&self) -> Result<ButtonSwapInfo, Hidpp20Error> {
        let payload = self.endpoint.call(0, [0; 3]).await?.extend_payload();
        Ok(ButtonSwapInfo {
            swapped: payload[0] & FLAG_SWAPPED != 0,
            swap_cancel_supported: payload[1] & FLAG_SWAP_CANCEL_SUPPORTED != 0,
        })
    }

    /// Sets whether left and right mouse buttons are swapped and returns the echoed state (function `1`).
    pub async fn set_swap_enabled(&self, swapped: bool) -> Result<bool, Hidpp20Error> {
        let payload = self
            .endpoint
            .call(1, [u8::from(swapped), 0, 0])
            .await?
            .extend_payload();
        Ok(payload[0] & FLAG_SWAPPED != 0)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::{
        ButtonSwapCancelEvent, ButtonSwapCancelFeature, ButtonSwapInfo, SwapLeftRightButtonFeature,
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
    fn swap_left_right_button_2001_reads_and_writes() {
        futures::executor::block_on(async {
            let (raw, handle) = MockRawHidChannel::new();
            let channel = Arc::new(channel_with_reader(raw).await);
            let feature = SwapLeftRightButtonFeature::new(Arc::clone(&channel), 1, 3);

            handle.queue_response(Message::Short(header(1, 3, 0, 1), [0x00, 0, 0]).into());
            let Ok(swapped) = feature.get_swap_enabled().await else {
                panic!("get_swap_enabled failed");
            };
            assert!(!swapped);

            handle.queue_response(Message::Short(header(1, 3, 1, 1), [0x01, 0, 0]).into());
            let Ok(applied) = feature.set_swap_enabled(true).await else {
                panic!("set_swap_enabled failed");
            };
            assert!(applied);

            let written = handle.written_reports();
            let Some(last) = written.last() else {
                panic!("no report written");
            };
            assert_eq!(&last[4..7], &[0x01, 0, 0]);
        });
    }

    #[test]
    fn button_swap_cancel_2005_reads_writes_and_emits_events() {
        futures::executor::block_on(async {
            let (raw, handle) = MockRawHidChannel::new();
            let channel = Arc::new(channel_with_reader(raw).await);
            let feature = ButtonSwapCancelFeature::new(Arc::clone(&channel), 2, 8);
            let rx = feature.listen();

            handle.queue_response(Message::Short(header(2, 8, 0, 1), [0x01, 0x01, 0]).into());
            let Ok(info) = feature.get_swap_info().await else {
                panic!("get_swap_info failed");
            };
            assert_eq!(
                info,
                ButtonSwapInfo {
                    swapped: true,
                    swap_cancel_supported: true,
                }
            );

            handle.queue_response(Message::Short(header(2, 8, 1, 1), [0x00, 0, 0]).into());
            let Ok(applied) = feature.set_swap_enabled(false).await else {
                panic!("set_swap_enabled failed");
            };
            assert!(!applied);

            handle
                .send_incoming(Message::Short(header(2, 8, 0, 0), [0x00, 0, 0]).into())
                .await;
            let Ok(ev) = rx.recv().await else {
                panic!("expected swap changed event");
            };
            assert_eq!(ev, ButtonSwapCancelEvent::SwapChanged { swapped: false });
        });
    }
}
