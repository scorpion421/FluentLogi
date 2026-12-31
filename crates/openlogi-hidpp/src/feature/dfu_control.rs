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
///
/// Note that `0x00c2` (`DfuControlSigned`) and `0x00c3` (`DfuControlBolt`)
/// carry distinct `getDfuStatus` wire layouts:
/// - `0x00c2`: `payload[0] & 0x01` holds `enable_dfu`, `payload[1]` holds
///   `dfu_control_param`, and `payload[2] & 0x01` holds `dfu_not_available`
///   (`notAvail`; `0x00c2` does not report a timeout byte).
/// - `0x00c3`: `payload[0] & 0x01` holds `enable_dfu`, `payload[1]` holds
///   `dfu_control_param`, `payload[2]` holds `dfu_control_timeout_secs`,
///   `payload[3]` holds `action_type` (`0` = immediate reboot with no reply,
///   `> 0` = physical user action required), and `payload[4..7]` holds
///   `action_data`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct DfuControlState {
    /// Whether bootloader entry on next power cycle or reset is enabled.
    pub enable_dfu: bool,
    /// Device-specific DFU control parameter byte.
    pub dfu_control_param: u8,
    /// Remaining DFU enable timeout window in seconds (or `0` if unspecified).
    pub dfu_control_timeout_secs: u8,
    /// Whether `0x00c2` reported bit 0 of byte 2 (`notAvail`), indicating DFU
    /// entry is currently unavailable on the device.
    pub dfu_not_available: bool,
    /// Required user action type (`0x00c3`: `0` = immediate reboot, `> 0` = user action).
    pub action_type: u8,
    /// Three-byte action metadata (`0x00c3` bytes `4..7`).
    pub action_data: [u8; 3],
}

impl DfuControlState {
    /// Decodes a `0x00c2` (`DfuControlSigned`) `getDfuStatus` payload.
    ///
    /// Wire layout:
    /// - `payload[0] & 0x01`: `enable_dfu`
    /// - `payload[1]`: `dfu_control_param`
    /// - `payload[2] & 0x01`: `dfu_not_available` (`notAvail`)
    #[must_use]
    pub const fn from_signed_payload(payload: &[u8; 16]) -> Self {
        Self {
            enable_dfu: (payload[0] & 0x01) != 0,
            dfu_control_param: payload[1],
            dfu_control_timeout_secs: 0,
            dfu_not_available: (payload[2] & 0x01) != 0,
            action_type: 1,
            action_data: [0, 0, 0],
        }
    }

    /// Decodes a `0x00c3` (`DfuControlBolt`) `getDfuStatus` payload.
    ///
    /// Wire layout:
    /// - `payload[0] & 0x01`: `enable_dfu`
    /// - `payload[1]`: `dfu_control_param`
    /// - `payload[2]`: `dfu_control_timeout_secs`
    /// - `payload[3]`: `action_type` (`0` = immediate reboot without reply, `> 0` = physical action)
    /// - `payload[4..7]`: `action_data`
    #[must_use]
    pub const fn from_bolt_payload(payload: &[u8; 16]) -> Self {
        Self {
            enable_dfu: (payload[0] & 0x01) != 0,
            dfu_control_param: payload[1],
            dfu_control_timeout_secs: payload[2],
            dfu_not_available: false,
            action_type: payload[3],
            action_data: [payload[4], payload[5], payload[6]],
        }
    }

    /// Returns `true` when `0x00c3` reports `action_type == 0`, meaning the
    /// target reboots into bootloader mode immediately upon receiving
    /// `setDfuControl(enable = true)` without sending a HID++ reply.
    #[must_use]
    pub const fn reboots_immediately(self) -> bool {
        self.action_type == 0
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
///
/// Verified HID++ 2.0 `0x00c2` / `0x00c3` wire layout:
/// - Byte `0`: `enable_dfu` (`0x01` enable, `0x00` disable)
/// - Byte `1`: `param` (`dfuControlParam`)
/// - Bytes `2..4`: `0x00, 0x00` (reserved / `dfuControlTimeout` zero-padded)
/// - Bytes `4..7`: 3-byte ASCII magic key (`"DFU"` = `[0x44, 0x46, 0x55]`)
#[must_use]
fn encode_set_dfu_control(enable_dfu: bool, param: u8, magic_key: [u8; 3]) -> [u8; 16] {
    [
        u8::from(enable_dfu),
        param,
        0x00,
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
    ]
}

/// Shared `setDfuControl` (function 1) helper waiting for a device reply.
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

/// Shared fire-and-forget `setDfuControl` (function 1) helper for devices that
/// reboot immediately into bootloader mode without replying.
async fn set_dfu_control_no_reply_impl(
    endpoint: &FeatureEndpoint,
    enable_dfu: bool,
    param: u8,
    magic_key: [u8; 3],
) -> Result<(), Hidpp20Error> {
    let payload = encode_set_dfu_control(enable_dfu, param, magic_key);
    endpoint.notify_long(1, payload).await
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
    /// Reads the current `0x00c2` DFU control state (`getDfuStatus`, function 0).
    pub async fn get_dfu_control(&self) -> Result<DfuControlState, Hidpp20Error> {
        let payload = self.endpoint.call(0, [0; 3]).await?.extend_payload();
        Ok(DfuControlState::from_signed_payload(&payload))
    }

    /// Arms or disarms DFU mode (`setDfuControl`, function 1) and awaits the
    /// HID++ reply.
    pub async fn set_dfu_control(
        &self,
        enable_dfu: bool,
        param: u8,
        magic_key: [u8; 3],
    ) -> Result<(), Hidpp20Error> {
        set_dfu_control_impl(&self.endpoint, enable_dfu, param, magic_key).await
    }

    /// Arms or disarms DFU mode (`setDfuControl`, function 1) without waiting
    /// for a reply.
    pub async fn set_dfu_control_no_reply(
        &self,
        enable_dfu: bool,
        param: u8,
        magic_key: [u8; 3],
    ) -> Result<(), Hidpp20Error> {
        set_dfu_control_no_reply_impl(&self.endpoint, enable_dfu, param, magic_key).await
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
    /// Reads the current `0x00c3` DFU control state (`getDfuStatus`, function 0).
    pub async fn get_dfu_control(&self) -> Result<DfuControlState, Hidpp20Error> {
        let payload = self.endpoint.call(0, [0; 3]).await?.extend_payload();
        Ok(DfuControlState::from_bolt_payload(&payload))
    }

    /// Arms or disarms DFU mode (`setDfuControl`, function 1) and awaits the
    /// HID++ reply.
    pub async fn set_dfu_control(
        &self,
        enable_dfu: bool,
        param: u8,
        magic_key: [u8; 3],
    ) -> Result<(), Hidpp20Error> {
        set_dfu_control_impl(&self.endpoint, enable_dfu, param, magic_key).await
    }

    /// Arms DFU mode (`setDfuControl`, function 1) fire-and-forget for `0x00c3`
    /// targets with `action_type == 0` that reboot into bootloader mode
    /// immediately without sending a reply.
    pub async fn set_dfu_control_no_reply(
        &self,
        enable_dfu: bool,
        param: u8,
        magic_key: [u8; 3],
    ) -> Result<(), Hidpp20Error> {
        set_dfu_control_no_reply_impl(&self.endpoint, enable_dfu, param, magic_key).await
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
    fn decodes_signed_and_bolt_dfu_control_state_payloads() {
        // 0x00c2 (DfuControlSigned): byte 0 bit 0 is enable_dfu, byte 1 is param,
        // byte 2 bit 0 is dfu_not_available (no timeout byte on 0x00c2).
        let mut signed_payload = [0u8; 16];
        signed_payload[..3].copy_from_slice(&[0x01, 0x04, 0x01]);
        let signed_state = DfuControlState::from_signed_payload(&signed_payload);
        assert_eq!(
            signed_state,
            DfuControlState {
                enable_dfu: true,
                dfu_control_param: 0x04,
                dfu_control_timeout_secs: 0,
                dfu_not_available: true,
                action_type: 1,
                action_data: [0, 0, 0],
            }
        );
        assert!(!signed_state.reboots_immediately());

        // 0x00c3 (DfuControlBolt): 7-byte layout including action_type and action_data.
        let mut bolt_payload = [0u8; 16];
        bolt_payload[..7].copy_from_slice(&[0x01, 0x04, 30, 0x00, 0xaa, 0xbb, 0xcc]);
        let bolt_state = DfuControlState::from_bolt_payload(&bolt_payload);
        assert_eq!(
            bolt_state,
            DfuControlState {
                enable_dfu: true,
                dfu_control_param: 0x04,
                dfu_control_timeout_secs: 30,
                dfu_not_available: false,
                action_type: 0x00,
                action_data: [0xaa, 0xbb, 0xcc],
            }
        );
        assert!(bolt_state.reboots_immediately());

        let disabled = DfuControlState::from_bolt_payload(&[0u8; 16]);
        assert!(!disabled.enable_dfu);
        assert_eq!(disabled.dfu_control_param, 0);
        assert_eq!(disabled.dfu_control_timeout_secs, 0);
        assert_eq!(disabled.action_type, 0);
        assert_eq!(disabled.action_data, [0, 0, 0]);
    }

    #[test]
    fn encodes_set_dfu_control_magic_at_bytes_4_to_6() {
        let encoded = encode_set_dfu_control(true, 0x02, DEFAULT_DFU_MAGIC_KEY);
        assert_eq!(encoded[..7], [0x01, 0x02, 0x00, 0x00, b'D', b'F', b'U']);
        assert_eq!(encoded[7..], [0u8; 9]);

        let disarmed = encode_set_dfu_control(false, 0x00, [0x01, 0x02, 0x03]);
        assert_eq!(disarmed[..7], [0x00, 0x00, 0x00, 0x00, 0x01, 0x02, 0x03]);
        assert_eq!(disarmed[7..], [0u8; 9]);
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
    fn signed_and_bolt_get_status_decode_distinct_layouts() {
        futures::executor::block_on(async {
            let (raw, handle) = MockRawHidChannel::new();
            let channel = Arc::new(channel_with_reader(raw).await);
            let signed = DfuControlSignedFeature::new(Arc::clone(&channel), 2, 5);
            let bolt = DfuControlBoltFeature::new(Arc::clone(&channel), 2, 6);

            let mut signed_reply = [0u8; 16];
            signed_reply[..3].copy_from_slice(&[0x01, 0x03, 0x00]);
            handle.queue_response(
                Message::Long(
                    MessageHeader {
                        device_index: 2,
                        feature_index: 5,
                        function_id: U4::from_lo(0),
                        software_id: U4::from_lo(1),
                    },
                    signed_reply,
                )
                .into(),
            );
            let Ok(state) = signed.get_dfu_control().await else {
                panic!("signed get_dfu_control should succeed");
            };
            assert!(state.enable_dfu);
            assert_eq!(state.dfu_control_param, 0x03);
            assert_eq!(state.dfu_control_timeout_secs, 0);
            assert!(!state.dfu_not_available);

            let mut bolt_reply = [0u8; 16];
            bolt_reply[..7].copy_from_slice(&[0x01, 0x02, 25, 0x02, 0x10, 0x20, 0x30]);
            handle.queue_response(
                Message::Long(
                    MessageHeader {
                        device_index: 2,
                        feature_index: 6,
                        function_id: U4::from_lo(0),
                        software_id: U4::from_lo(1),
                    },
                    bolt_reply,
                )
                .into(),
            );
            let Ok(bolt_state) = bolt.get_dfu_control().await else {
                panic!("bolt get_dfu_control should succeed");
            };
            assert!(bolt_state.enable_dfu);
            assert_eq!(bolt_state.dfu_control_param, 0x02);
            assert_eq!(bolt_state.dfu_control_timeout_secs, 25);
            assert_eq!(bolt_state.action_type, 0x02);
            assert_eq!(bolt_state.action_data, [0x10, 0x20, 0x30]);
        });
    }

    #[test]
    fn bolt_set_control_no_reply_and_timeout_events_round_trip() {
        futures::executor::block_on(async {
            let (raw, handle) = MockRawHidChannel::new();
            let channel = Arc::new(channel_with_reader(raw).await);
            let bolt = DfuControlBoltFeature::new(Arc::clone(&channel), 2, 6);
            let rx = bolt.listen();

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
            let Ok(()) = bolt
                .set_dfu_control_no_reply(true, 0x00, DEFAULT_DFU_MAGIC_KEY)
                .await
            else {
                panic!("set_dfu_control_no_reply should succeed");
            };

            let written = handle.written_reports();
            assert_eq!(written.len(), 2);
            assert_eq!(written[0][0], LONG_REPORT_ID);
            assert_eq!(written[0][3] >> 4, 1);
            assert_eq!(written[0][4..11], [0x01, 0x07, 0x00, 0x00, b'D', b'F', b'U']);
            assert_eq!(written[1][0], LONG_REPORT_ID);
            assert_eq!(written[1][3] >> 4, 1);
            assert_eq!(written[1][4..11], [0x01, 0x00, 0x00, 0x00, b'D', b'F', b'U']);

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
