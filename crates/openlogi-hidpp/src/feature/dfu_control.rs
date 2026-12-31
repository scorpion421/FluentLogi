//! Implements the `DfuControlSigned` (`0x00c2`) and `DfuControlBolt` (`0x00c3`)
//! HID++2.0 features for arming and disarming device firmware update (DFU)
//! bootloader entry.

use openlogi_hidpp_derive::Feature;

use crate::{
    feature::{DecodeEvent, EventSource, FeatureEndpoint},
    protocol::v20::Hidpp20Error,
};

/// Feature ID for `DfuControlSigned` (`0x00c2`).
pub const SIGNED_FEATURE_ID: u16 = 0x00c2;

/// Feature ID for `DfuControlBolt` (`0x00c3`).
pub const BOLT_FEATURE_ID: u16 = 0x00c3;

/// Default 3-byte DFU unlock magic key (`"DFU"`).
pub const DEFAULT_DFU_MAGIC_KEY: [u8; 3] = [0x44, 0x46, 0x55];

/// Current DFU control state reported by `getDfuStatus` (function 0).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct DfuControlState {
    /// Whether bootloader entry on next power cycle or reset is enabled.
    pub enable_dfu: bool,
    /// Device-specific DFU control parameter byte.
    pub dfu_control_param: u8,
    /// Remaining DFU enable timeout window in seconds.
    pub dfu_control_timeout_secs: u8,
    /// Three-byte DFU unlock magic key echoed by the device (or zeroes if write-only).
    pub dfu_magic_key: [u8; 3],
}

impl DfuControlState {
    /// Decodes a `getDfuStatus` payload into [`DfuControlState`].
    #[must_use]
    pub const fn from_payload(payload: &[u8; 16]) -> Self {
        Self {
            enable_dfu: (payload[0] & 0x01) != 0,
            dfu_control_param: payload[1],
            dfu_control_timeout_secs: payload[2],
            dfu_magic_key: [payload[3], payload[4], payload[5]],
        }
    }
}

/// Broadcast events emitted by [`DfuControlSignedFeature`] and
/// [`DfuControlBoltFeature`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub enum DfuControlEvent {
    /// Emitted when the DFU arming timeout expires before bootloader entry
    /// (event sub-id 0).
    DfuTimeout,
}

impl DecodeEvent for DfuControlEvent {
    fn decode(sub_id: u8, _payload: &[u8; 16]) -> Option<Self> {
        if sub_id == 0 {
            Some(Self::DfuTimeout)
        } else {
            None
        }
    }
}

impl DfuControlEvent {
    /// Decodes one event payload for DFU control features, returning `None`
    /// for any unsupported event sub-id.
    #[must_use]
    pub fn decode(function_id: u8, payload: &[u8; 16]) -> Option<Self> {
        <Self as DecodeEvent>::decode(function_id, payload)
    }
}

/// Encodes the 16-byte long report payload for `setDfuControl` (function 1).
#[must_use]
fn encode_set_dfu_control(enable_dfu: bool, param: u8, magic_key: [u8; 3]) -> [u8; 16] {
    [
        u8::from(enable_dfu),
        param,
        0x00,
        magic_key[0],
        magic_key[1],
        magic_key[2],
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
    ]
}

/// Shared `getDfuStatus` (function 0) helper for `0x00c2` and `0x00c3`.
async fn get_dfu_control_impl(endpoint: &FeatureEndpoint) -> Result<DfuControlState, Hidpp20Error> {
    let payload = endpoint.call(0, [0; 3]).await?.extend_payload();
    Ok(DfuControlState::from_payload(&payload))
}

/// Shared `setDfuControl` (function 1) helper for `0x00c2` and `0x00c3`.
async fn set_dfu_control_impl(
    endpoint: &FeatureEndpoint,
    enable_dfu: bool,
    param: u8,
    magic_key: [u8; 3],
) -> Result<(), Hidpp20Error> {
    let payload = encode_set_dfu_control(enable_dfu, param, magic_key);
    endpoint.call_long(1, payload).await?;
    Ok(())
}

/// Implements the `DfuControlSigned` / `0x00c2` feature.
#[derive(Feature)]
#[creatable(id = 0x00c2, version = 0)]
pub struct DfuControlSignedFeature {
    /// The endpoint this feature talks to.
    endpoint: FeatureEndpoint,

    /// Publishes decoded timeout events to listeners.
    events: EventSource<DfuControlEvent>,
}

impl DfuControlSignedFeature {
    /// Reads the current DFU control state (`getDfuStatus`, function 0).
    pub async fn get_dfu_control(&self) -> Result<DfuControlState, Hidpp20Error> {
        get_dfu_control_impl(&self.endpoint).await
    }

    /// Arms or disarms DFU mode (`setDfuControl`, function 1).
    pub async fn set_dfu_control(
        &self,
        enable_dfu: bool,
        param: u8,
        magic_key: [u8; 3],
    ) -> Result<(), Hidpp20Error> {
        set_dfu_control_impl(&self.endpoint, enable_dfu, param, magic_key).await
    }
}

/// Implements the `DfuControlBolt` / `0x00c3` feature.
#[derive(Feature)]
#[creatable(id = 0x00c3, version = 0)]
pub struct DfuControlBoltFeature {
    /// The endpoint this feature talks to.
    endpoint: FeatureEndpoint,

    /// Publishes decoded timeout events to listeners.
    events: EventSource<DfuControlEvent>,
}

impl DfuControlBoltFeature {
    /// Reads the current DFU control state (`getDfuStatus`, function 0).
    pub async fn get_dfu_control(&self) -> Result<DfuControlState, Hidpp20Error> {
        get_dfu_control_impl(&self.endpoint).await
    }

    /// Arms or disarms DFU mode (`setDfuControl`, function 1).
    pub async fn set_dfu_control(
        &self,
        enable_dfu: bool,
        param: u8,
        magic_key: [u8; 3],
    ) -> Result<(), Hidpp20Error> {
        set_dfu_control_impl(&self.endpoint, enable_dfu, param, magic_key).await
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::{
        BOLT_FEATURE_ID, DEFAULT_DFU_MAGIC_KEY, DfuControlBoltFeature, DfuControlEvent,
        DfuControlSignedFeature, DfuControlState, SIGNED_FEATURE_ID, encode_set_dfu_control,
    };
    use crate::{
        channel::{
            LONG_REPORT_ID,
            mock::{MockRawHidChannel, channel_with_reader},
        },
        feature::{CreatableFeature, EmittingFeature},
        nibble::U4,
        protocol::v20::{Message, MessageHeader},
    };

    #[test]
    fn feature_id_constants_match_creatable_ids() {
        assert_eq!(DfuControlSignedFeature::ID, SIGNED_FEATURE_ID);
        assert_eq!(DfuControlBoltFeature::ID, BOLT_FEATURE_ID);
        assert_eq!(DEFAULT_DFU_MAGIC_KEY, *b"DFU");
    }

    #[test]
    fn decodes_dfu_control_state_payload() {
        let mut payload = [0u8; 16];
        payload[..6].copy_from_slice(&[0x01, 0x04, 30, 0x44, 0x46, 0x55]);

        let state = DfuControlState::from_payload(&payload);
        assert_eq!(
            state,
            DfuControlState {
                enable_dfu: true,
                dfu_control_param: 0x04,
                dfu_control_timeout_secs: 30,
                dfu_magic_key: DEFAULT_DFU_MAGIC_KEY,
            }
        );

        let disabled = DfuControlState::from_payload(&[0u8; 16]);
        assert!(!disabled.enable_dfu);
        assert_eq!(disabled.dfu_control_param, 0);
        assert_eq!(disabled.dfu_control_timeout_secs, 0);
        assert_eq!(disabled.dfu_magic_key, [0, 0, 0]);
    }

    #[test]
    fn encodes_set_dfu_control_payload_bytes() {
        let encoded = encode_set_dfu_control(true, 0x02, DEFAULT_DFU_MAGIC_KEY);
        assert_eq!(encoded[..6], [0x01, 0x02, 0x00, 0x44, 0x46, 0x55]);
        assert_eq!(encoded[6..], [0u8; 10]);

        let disarmed = encode_set_dfu_control(false, 0x00, [0x01, 0x02, 0x03]);
        assert_eq!(disarmed[..6], [0x00, 0x00, 0x00, 0x01, 0x02, 0x03]);
        assert_eq!(disarmed[6..], [0u8; 10]);
    }

    #[test]
    fn decodes_dfu_timeout_event_only_on_sub_id_zero() {
        assert_eq!(
            DfuControlEvent::decode(0, &[0u8; 16]),
            Some(DfuControlEvent::DfuTimeout)
        );
        assert_eq!(DfuControlEvent::decode(1, &[0u8; 16]), None);
        assert_eq!(DfuControlEvent::decode(0x0f, &[0u8; 16]), None);
    }

    #[test]
    fn signed_and_bolt_features_round_trip_wire_requests_and_events() {
        futures::executor::block_on(async {
            let (raw, handle) = MockRawHidChannel::new();
            let channel = Arc::new(channel_with_reader(raw).await);

            let signed = DfuControlSignedFeature::new(Arc::clone(&channel), 2, 5);
            let bolt = DfuControlBoltFeature::new(Arc::clone(&channel), 2, 6);
            let rx = bolt.listen();

            let mut status_reply = [0u8; 16];
            status_reply[..6].copy_from_slice(&[0x01, 0x03, 15, 0x44, 0x46, 0x55]);
            handle.queue_response(
                Message::Long(
                    MessageHeader {
                        device_index: 2,
                        feature_index: 5,
                        function_id: U4::from_lo(0),
                        software_id: U4::from_lo(1),
                    },
                    status_reply,
                )
                .into(),
            );

            let Ok(state) = signed.get_dfu_control().await else {
                panic!("get_dfu_control should succeed");
            };
            assert!(state.enable_dfu);
            assert_eq!(state.dfu_control_param, 0x03);
            assert_eq!(state.dfu_control_timeout_secs, 15);
            assert_eq!(state.dfu_magic_key, DEFAULT_DFU_MAGIC_KEY);

            handle.queue_response(
                Message::Long(
                    MessageHeader {
                        device_index: 2,
                        feature_index: 6,
                        function_id: U4::from_lo(1),
                        software_id: U4::from_lo(1),
                    },
                    [0u8; 16],
                )
                .into(),
            );

            let Ok(()) = bolt
                .set_dfu_control(true, 0x07, DEFAULT_DFU_MAGIC_KEY)
                .await
            else {
                panic!("set_dfu_control should succeed");
            };

            let written = handle.written_reports();
            assert_eq!(written.len(), 2);
            let set_report = &written[1];
            assert_eq!(set_report[0], LONG_REPORT_ID);
            assert_eq!(set_report[1], 2);
            assert_eq!(set_report[2], 6);
            assert_eq!(set_report[3] >> 4, 1);
            assert_eq!(set_report[4..10], [0x01, 0x07, 0x00, 0x44, 0x46, 0x55]);

            handle
                .send_incoming(
                    Message::Short(
                        MessageHeader {
                            device_index: 2,
                            feature_index: 6,
                            function_id: U4::from_lo(0),
                            software_id: U4::from_lo(0),
                        },
                        [0; 3],
                    )
                    .into(),
                )
                .await;

            let Ok(event) = rx.recv().await else {
                panic!("timeout event should arrive");
            };
            assert_eq!(event, DfuControlEvent::DfuTimeout);
        });
    }
}
