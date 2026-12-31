//! Implements the `DfuResumable` (`0x00d1` / RDFU) HID++2.0 resumable dual-bank
//! firmware update feature.
//!
//! Verified function map:
//! - Function `0`: `getCapabilities()` -> 1-byte capability bitmask
//! - Function `1`: `startDfu(fw_entity, magic[10])` -> [`ResumableDfuStatus`]
//! - Function `2`: `getDfuStatus(fw_entity)` -> [`ResumableDfuStatus`]
//! - Function `3`: `applyDfu(fw_entity, flags)` -> activate staged firmware bank
//! - Function `4`: `transferDfuData(data[16])` -> [`ResumableDfuStatus`]
//! - Event sub-id `0`: unsolicited [`ResumableDfuStatus`] notification

use num_enum::{FromPrimitive, IntoPrimitive};
use openlogi_hidpp_derive::Feature;

use crate::{
    feature::{DecodeEvent, EventSource, FeatureEndpoint},
    protocol::v20::Hidpp20Error,
};

/// Feature ID for `DfuResumable` (`0x00d1` / RDFU).
pub const FEATURE_ID: u16 = 0x00d1;

/// Minimum wire payload length required for a `0x00d1` status reply or event
/// (`fw_entity` 1 byte + `status_code` 1 byte).
const STATUS_MIN_PAYLOAD_LEN: usize = 2;

/// Resumable DFU capabilities reported by `getCapabilities` (function `0`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct ResumableDfuCapabilities {
    /// Bit 0 (`0x01`): device supports resuming an interrupted DFU session.
    pub supports_resume: bool,
    /// Bit 1 (`0x02`): device supports deferring firmware activation (`applyDfu`).
    pub supports_defer: bool,
    /// Bit 2 (`0x04`): device supports forcing immediate activation (`applyDfu`).
    pub supports_force: bool,
    /// Raw capability flags byte from `payload[0]`.
    pub raw_flags: u8,
}

impl ResumableDfuCapabilities {
    /// Decodes a `getCapabilities` payload into [`ResumableDfuCapabilities`].
    #[must_use]
    pub const fn from_payload(payload: &[u8; 16]) -> Self {
        let raw_flags = payload[0];
        Self {
            supports_resume: (raw_flags & (1 << 0)) != 0,
            supports_defer: (raw_flags & (1 << 1)) != 0,
            supports_force: (raw_flags & (1 << 2)) != 0,
            raw_flags,
        }
    }
}

/// Response and status codes returned by `0x00d1` (`startDfu`, `getDfuStatus`,
/// `transferDfuData`, and event sub-id `0`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, IntoPrimitive, FromPrimitive)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[repr(u8)]
pub enum RdfuStatusCode {
    /// No DFU session is currently active (`0x01`).
    DfuNotStarted = 0x01,
    /// Device is ready for block `block_id` (`payload[2..4]`, `0x02`).
    DataTransferReady = 0x02,
    /// Device is busy writing/erasing; host must wait `wait_ms` (`payload[2..4]`, `0x03`).
    DataTransferWait = 0x03,
    /// Full image transfer and verification completed; ready for `applyDfu` (`0x04`).
    DfuTransferComplete = 0x04,
    /// A previously staged firmware update is pending activation (`0x05`).
    DfuApplyPending = 0x05,
    /// Packet accepted; next expected 0-based packet index in `pkt_number` (`payload[2..6]`, `0x06`).
    DfuTransferPktAck = 0x06,
    /// Device aborted the DFU session (`0x07`).
    DfuAbort = 0x07,
    /// Magic string did not match the target entity (`0x80`).
    InvalidMagicString = 0x80,
    /// Target firmware entity index is invalid (`0x81`).
    InvalidFwEntity = 0x81,
    /// Device is temporarily busy (`0x82`).
    DeviceBusy = 0x82,
    /// Flash or cryptographic operation failed on the device (`0x83`).
    DeviceOperationFailure = 0x83,
    /// Requested DFU operation or flag is not supported (`0x84`).
    NotSupported = 0x84,
    /// DFU state machine mismatch; caller may recover via `getDfuStatus` (`0x85`).
    DfuStateError = 0x85,
    /// Invalid block requested or received; caller may recover via `getDfuStatus` (`0x86`).
    InvalidBlock = 0x86,
    /// Unrecognized status code byte.
    #[num_enum(catch_all)]
    Other(u8),
    /// Unspecified RDFU error (`0xFF`).
    GenericError = 0xff,
}

impl RdfuStatusCode {
    /// Returns `true` for recoverable state/block desynchronization codes that
    /// can be resynchronized via `getDfuStatus`.
    #[must_use]
    pub const fn is_recoverable_desync(self) -> bool {
        matches!(self, Self::DfuStateError | Self::InvalidBlock)
    }

    /// Returns `true` for fatal error or abort status codes (`0x07`, `0x80..`).
    #[must_use]
    pub const fn is_error(self) -> bool {
        matches!(
            self,
            Self::DfuAbort
                | Self::InvalidMagicString
                | Self::InvalidFwEntity
                | Self::DeviceBusy
                | Self::DeviceOperationFailure
                | Self::NotSupported
                | Self::DfuStateError
                | Self::InvalidBlock
                | Self::GenericError
                | Self::Other(_)
        )
    }
}

/// Decoded `0x00d1` RDFU status returned by `startDfu`, `getDfuStatus`,
/// `transferDfuData`, and event sub-id `0`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct ResumableDfuStatus {
    /// Target firmware entity index echoed in `payload[0]`.
    pub fw_entity: u8,
    /// RDFU status code from `payload[1]`.
    pub status: RdfuStatusCode,
    /// Requested 0-based block index when `status == DataTransferReady` (`payload[2..4]`).
    pub block_id: Option<u16>,
    /// Requested wait delay in milliseconds when `status == DataTransferWait` (`payload[2..4]`).
    pub wait_ms: Option<u16>,
    /// Next expected 0-based packet index within the current block when
    /// `status == DfuTransferPktAck` (`payload[2..6]`).
    pub pkt_number: Option<u32>,
    /// Raw trailing parameter bytes `payload[2..16]`.
    pub raw_params: [u8; 14],
}

impl ResumableDfuStatus {
    /// Decodes a 16-byte HID++2.0 `0x00d1` status reply or event payload.
    #[must_use]
    pub fn from_payload(payload: &[u8; 16]) -> Self {
        let fw_entity = payload[0];
        let status = RdfuStatusCode::from(payload[1]);
        let mut raw_params = [0u8; 14];
        raw_params.copy_from_slice(&payload[2..16]);

        let block_id = (status == RdfuStatusCode::DataTransferReady)
            .then(|| u16::from_be_bytes([payload[2], payload[3]]));
        let wait_ms = (status == RdfuStatusCode::DataTransferWait)
            .then(|| u16::from_be_bytes([payload[2], payload[3]]));
        let pkt_number = (status == RdfuStatusCode::DfuTransferPktAck)
            .then(|| u32::from_be_bytes([payload[2], payload[3], payload[4], payload[5]]));

        Self {
            fw_entity,
            status,
            block_id,
            wait_ms,
            pkt_number,
            raw_params,
        }
    }
}

/// Broadcast events emitted by [`DfuResumableFeature`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub enum ResumableDfuEvent {
    /// Unsolicited status broadcast (sub-id `0`).
    Status(ResumableDfuStatus),
}

impl DecodeEvent for ResumableDfuEvent {
    fn decode(sub_id: u8, payload: &[u8; 16]) -> Option<Self> {
        if sub_id != 0 {
            return None;
        }
        Some(Self::Status(ResumableDfuStatus::from_payload(payload)))
    }

    fn min_payload_len(sub_id: u8) -> usize {
        if sub_id == 0 {
            STATUS_MIN_PAYLOAD_LEN
        } else {
            0
        }
    }
}

impl ResumableDfuEvent {
    /// Decodes one event payload for `DfuResumable`, returning `None` for any
    /// unsupported event sub-id.
    #[must_use]
    pub fn decode(function_id: u8, payload: &[u8; 16]) -> Option<Self> {
        <Self as DecodeEvent>::decode(function_id, payload)
    }
}

/// Encodes the 16-byte long report payload for `startDfu` (function `1`):
/// `[fw_entity, magic[0..10], 0, 0, 0, 0, 0]`.
#[must_use]
fn encode_start_dfu(fw_entity: u8, magic: [u8; 10]) -> [u8; 16] {
    let mut payload = [0u8; 16];
    payload[0] = fw_entity;
    payload[1..11].copy_from_slice(&magic);
    payload
}

/// Encodes the 16-byte long report payload for `applyDfu` / `switchFirmware`
/// (function `3`): `[fw_entity, flags, 0..]` where `flags` bit 0 = `defer`,
/// bit 1 = `force`.
#[must_use]
fn encode_apply_dfu(fw_entity: u8, defer: bool, force: bool) -> [u8; 16] {
    let mut payload = [0u8; 16];
    payload[0] = fw_entity;
    payload[1] = u8::from(defer) | (u8::from(force) << 1);
    payload
}

/// Implements the `DfuResumable` / `0x00d1` (RDFU) feature.
#[derive(Feature)]
#[creatable(id = 0x00d1, version = 0)]
pub struct DfuResumableFeature {
    /// The endpoint this feature talks to.
    endpoint: FeatureEndpoint,

    /// Publishes unsolicited resumable DFU status events to listeners.
    events: EventSource<ResumableDfuEvent>,
}

impl DfuResumableFeature {
    /// Queries resumable DFU capabilities (`getCapabilities`, function `0`).
    ///
    /// Uses function-ID-tolerant matching because real Logitech `0x00d1`
    /// firmware has a known quirk where `getCapabilities` replies with
    /// `function_id = 0x7` instead of `0x0`.
    pub async fn get_capabilities(&self) -> Result<ResumableDfuCapabilities, Hidpp20Error> {
        let payload = self
            .endpoint
            .call_ignoring_function_id(0, [0; 3])
            .await?
            .extend_payload();
        Ok(ResumableDfuCapabilities::from_payload(&payload))
    }

    /// Starts or resumes a resumable DFU session (`startDfu`, function `1`).
    pub async fn start_dfu(
        &self,
        fw_entity: u8,
        magic: [u8; 10],
    ) -> Result<ResumableDfuStatus, Hidpp20Error> {
        let args = encode_start_dfu(fw_entity, magic);
        let payload = self.endpoint.call_long(1, args).await?.extend_payload();
        Ok(ResumableDfuStatus::from_payload(&payload))
    }

    /// Queries the current resumable DFU session status for `fw_entity`
    /// (`getDfuStatus`, function `2`).
    pub async fn get_dfu_status(&self, fw_entity: u8) -> Result<ResumableDfuStatus, Hidpp20Error> {
        let payload = self
            .endpoint
            .call(2, [fw_entity, 0, 0])
            .await?
            .extend_payload();
        Ok(ResumableDfuStatus::from_payload(&payload))
    }

    /// Activates the staged firmware bank for `fw_entity` (`applyDfu` /
    /// `switchFirmware`, function `3`).
    ///
    /// Sent fire-and-forget as a long report because forced activation resets
    /// the device immediately without replying.
    pub async fn switch_firmware(
        &self,
        fw_entity: u8,
        defer: bool,
        force: bool,
    ) -> Result<(), Hidpp20Error> {
        let args = encode_apply_dfu(fw_entity, defer, force);
        self.endpoint.notify_long(3, args).await
    }

    /// Transfers one raw 16-byte firmware data packet (`transferDfuData`,
    /// function `4`).
    pub async fn transfer_dfu_data(
        &self,
        data: [u8; 16],
    ) -> Result<ResumableDfuStatus, Hidpp20Error> {
        let payload = self.endpoint.call_long(4, data).await?.extend_payload();
        Ok(ResumableDfuStatus::from_payload(&payload))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::{
        DfuResumableFeature, FEATURE_ID, RdfuStatusCode, ResumableDfuCapabilities,
        ResumableDfuEvent, ResumableDfuStatus, encode_apply_dfu, encode_start_dfu,
    };
    use crate::{
        channel::{
            LONG_REPORT_ID,
            mock::{MockRawHidChannel, channel_with_reader},
        },
        feature::{CreatableFeature, DecodeEvent, EmittingFeature},
        nibble::U4,
        protocol::v20::{Message, MessageHeader},
    };

    #[test]
    fn feature_id_constant_matches_creatable_id() {
        assert_eq!(DfuResumableFeature::ID, FEATURE_ID);
    }

    #[test]
    fn decodes_single_byte_capabilities_bitmask() {
        let mut payload = [0u8; 16];
        payload[0] = 0x07;
        assert_eq!(
            ResumableDfuCapabilities::from_payload(&payload),
            ResumableDfuCapabilities {
                supports_resume: true,
                supports_defer: true,
                supports_force: true,
                raw_flags: 0x07,
            }
        );

        let mut resume_only = [0u8; 16];
        resume_only[0] = 0x01;
        assert_eq!(
            ResumableDfuCapabilities::from_payload(&resume_only),
            ResumableDfuCapabilities {
                supports_resume: true,
                supports_defer: false,
                supports_force: false,
                raw_flags: 0x01,
            }
        );
    }

    #[test]
    fn decodes_rdfu_status_variants_and_parameters() {
        let mut ready = [0u8; 16];
        ready[..4].copy_from_slice(&[0x00, 0x02, 0x00, 0x2a]);
        let decoded_ready = ResumableDfuStatus::from_payload(&ready);
        assert_eq!(decoded_ready.fw_entity, 0);
        assert_eq!(decoded_ready.status, RdfuStatusCode::DataTransferReady);
        assert_eq!(decoded_ready.block_id, Some(42));
        assert_eq!(decoded_ready.wait_ms, None);
        assert_eq!(decoded_ready.pkt_number, None);

        let mut wait = [0u8; 16];
        wait[..4].copy_from_slice(&[0x01, 0x03, 0x01, 0xf4]);
        let decoded_wait = ResumableDfuStatus::from_payload(&wait);
        assert_eq!(decoded_wait.fw_entity, 1);
        assert_eq!(decoded_wait.status, RdfuStatusCode::DataTransferWait);
        assert_eq!(decoded_wait.wait_ms, Some(500));

        let mut ack = [0u8; 16];
        ack[..6].copy_from_slice(&[0x00, 0x06, 0x00, 0x00, 0x00, 0x07]);
        let decoded_ack = ResumableDfuStatus::from_payload(&ack);
        assert_eq!(decoded_ack.status, RdfuStatusCode::DfuTransferPktAck);
        assert_eq!(decoded_ack.pkt_number, Some(7));

        assert!(RdfuStatusCode::DfuStateError.is_recoverable_desync());
        assert!(RdfuStatusCode::InvalidBlock.is_recoverable_desync());
        assert!(RdfuStatusCode::InvalidMagicString.is_error());
        assert!(!RdfuStatusCode::DfuTransferComplete.is_error());
    }

    #[test]
    fn encodes_start_dfu_and_apply_dfu_framing() {
        let magic = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10];
        let start = encode_start_dfu(2, magic);
        assert_eq!(start[0], 2);
        assert_eq!(start[1..11], magic);
        assert_eq!(start[11..16], [0; 5]);

        let apply_force = encode_apply_dfu(1, false, true);
        assert_eq!(apply_force[..3], [1, 0x02, 0]);

        let apply_defer = encode_apply_dfu(1, true, false);
        assert_eq!(apply_defer[..3], [1, 0x01, 0]);
    }

    #[test]
    fn decodes_status_event_and_rejects_other_sub_ids() {
        let mut payload = [0u8; 16];
        payload[..2].copy_from_slice(&[0x00, 0x04]);

        let decoded = ResumableDfuEvent::decode(0, &payload);
        assert!(matches!(
            decoded,
            Some(ResumableDfuEvent::Status(ResumableDfuStatus {
                fw_entity: 0,
                status: RdfuStatusCode::DfuTransferComplete,
                ..
            }))
        ));
        assert_eq!(ResumableDfuEvent::decode(1, &payload), None);

        let short_msg = Message::Short(
            MessageHeader {
                device_index: 1,
                feature_index: 9,
                function_id: U4::from_lo(0),
                software_id: U4::from_lo(0),
            },
            [0x00, 0x04, 0x00],
        );
        assert!(matches!(
            ResumableDfuEvent::decode_message(&short_msg),
            Some(ResumableDfuEvent::Status(ResumableDfuStatus {
                status: RdfuStatusCode::DfuTransferComplete,
                ..
            }))
        ));
    }

    #[test]
    fn round_trips_rdfu_capabilities_and_status_over_wire() {
        futures::executor::block_on(async {
            let (raw, handle) = MockRawHidChannel::new();
            let channel = Arc::new(channel_with_reader(raw).await);
            let resumable = DfuResumableFeature::new(channel, 3, 10);

            handle.queue_response(
                Message::Short(
                    MessageHeader {
                        device_index: 3,
                        feature_index: 10,
                        // Simulate real Logitech 0x00d1 firmware bug replying with function_id = 7.
                        function_id: U4::from_lo(7),
                        software_id: U4::from_lo(1),
                    },
                    [0x05, 0x00, 0x00],
                )
                .into(),
            );
            let Ok(caps) = resumable.get_capabilities().await else {
                panic!("get_capabilities should succeed even with function_id=0x7 firmware quirk");
            };
            assert!(caps.supports_resume);
            assert!(!caps.supports_defer);
            assert!(caps.supports_force);

            let mut status_reply = [0u8; 16];
            status_reply[..4].copy_from_slice(&[0x00, 0x02, 0x00, 0x03]);
            handle.queue_response(
                Message::Long(
                    MessageHeader {
                        device_index: 3,
                        feature_index: 10,
                        function_id: U4::from_lo(2),
                        software_id: U4::from_lo(1),
                    },
                    status_reply,
                )
                .into(),
            );
            let Ok(status) = resumable.get_dfu_status(0).await else {
                panic!("get_dfu_status should succeed");
            };
            assert_eq!(status.status, RdfuStatusCode::DataTransferReady);
            assert_eq!(status.block_id, Some(3));

            let written = handle.written_reports();
            assert_eq!(written.len(), 2);
            assert_eq!(written[0][3] >> 4, 0);
            assert_eq!(written[1][3] >> 4, 2);
            assert_eq!(written[1][4], 0);
        });
    }

    #[test]
    fn round_trips_rdfu_start_transfer_apply_and_events_over_wire() {
        futures::executor::block_on(async {
            let (raw, handle) = MockRawHidChannel::new();
            let channel = Arc::new(channel_with_reader(raw).await);
            let resumable = DfuResumableFeature::new(channel, 3, 10);
            let rx = resumable.listen();

            let mut start_reply = [0u8; 16];
            start_reply[..4].copy_from_slice(&[0x00, 0x02, 0x00, 0x00]);
            handle.queue_response(
                Message::Long(
                    MessageHeader {
                        device_index: 3,
                        feature_index: 10,
                        function_id: U4::from_lo(1),
                        software_id: U4::from_lo(1),
                    },
                    start_reply,
                )
                .into(),
            );
            let magic = [0xaa; 10];
            let Ok(started) = resumable.start_dfu(0, magic).await else {
                panic!("start_dfu should succeed");
            };
            assert_eq!(started.status, RdfuStatusCode::DataTransferReady);
            assert_eq!(started.block_id, Some(0));

            let mut pkt_reply = [0u8; 16];
            pkt_reply[..6].copy_from_slice(&[0x00, 0x06, 0x00, 0x00, 0x00, 0x01]);
            handle.queue_response(
                Message::Long(
                    MessageHeader {
                        device_index: 3,
                        feature_index: 10,
                        function_id: U4::from_lo(4),
                        software_id: U4::from_lo(1),
                    },
                    pkt_reply,
                )
                .into(),
            );
            let pkt_data = [0x11u8; 16];
            let Ok(after_pkt) = resumable.transfer_dfu_data(pkt_data).await else {
                panic!("transfer_dfu_data should succeed");
            };
            assert_eq!(after_pkt.status, RdfuStatusCode::DfuTransferPktAck);
            assert_eq!(after_pkt.pkt_number, Some(1));

            let Ok(()) = resumable.switch_firmware(0, false, true).await else {
                panic!("switch_firmware should succeed");
            };

            let written = handle.written_reports();
            assert_eq!(written.len(), 3);
            assert_eq!(written[0][0], LONG_REPORT_ID);
            assert_eq!(written[0][3] >> 4, 1);
            assert_eq!(written[0][4], 0);
            assert_eq!(written[0][5..15], magic);
            assert_eq!(written[1][0], LONG_REPORT_ID);
            assert_eq!(written[1][3] >> 4, 4);
            assert_eq!(written[1][4..20], pkt_data);
            assert_eq!(written[2][0], LONG_REPORT_ID);
            assert_eq!(written[2][3] >> 4, 3);
            assert_eq!(written[2][4..6], [0, 0x02]);

            let mut event_payload = [0u8; 16];
            event_payload[..2].copy_from_slice(&[0x00, 0x04]);
            handle
                .send_incoming(
                    Message::Long(
                        MessageHeader {
                            device_index: 3,
                            feature_index: 10,
                            function_id: U4::from_lo(0),
                            software_id: U4::from_lo(0),
                        },
                        event_payload,
                    )
                    .into(),
                )
                .await;

            let Ok(event) = rx.recv().await else {
                panic!("status event should arrive");
            };
            assert!(matches!(
                event,
                ResumableDfuEvent::Status(ResumableDfuStatus {
                    status: RdfuStatusCode::DfuTransferComplete,
                    ..
                })
            ));
        });
    }
}
