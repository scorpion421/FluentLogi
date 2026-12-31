//! Implements the `DfuResumable` (`0x00d1`) HID++2.0 resumable firmware update
//! feature.

use num_enum::{FromPrimitive, IntoPrimitive};
use openlogi_hidpp_derive::Feature;

use crate::{
    feature::{DecodeEvent, EventSource, FeatureEndpoint},
    protocol::v20::{self, Hidpp20Error},
};

/// Feature ID for `DfuResumable` (`0x00d1`).
pub const FEATURE_ID: u16 = 0x00d1;

/// Minimum wire payload length required for a `0x00d1` status reply or event
/// (`phase` 1 byte + `next_block_id` 4 bytes + `cooldown_ms` 2 bytes +
/// `error_code` 1 byte).
const STATUS_MIN_PAYLOAD_LEN: usize = 8;

/// Resumable DFU capabilities reported by `getCapabilities` (function 0).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct ResumableDfuCapabilities {
    /// Maximum block size in bytes supported by the target device.
    pub max_block_size: u16,
    /// Whether the device supports resuming an interrupted transfer.
    pub supports_resume: bool,
    /// Whether the device verifies firmware signatures before switching banks.
    pub supports_signature_verify: bool,
    /// Raw capability flags byte from the wire payload.
    pub raw_flags: u8,
}

impl ResumableDfuCapabilities {
    /// Decodes a `getCapabilities` payload into [`ResumableDfuCapabilities`].
    #[must_use]
    pub const fn from_payload(payload: &[u8; 16]) -> Self {
        let max_block_size = u16::from_be_bytes([payload[0], payload[1]]);
        let raw_flags = payload[2];
        Self {
            max_block_size,
            supports_resume: (raw_flags & (1 << 0)) != 0,
            supports_signature_verify: (raw_flags & (1 << 1)) != 0,
            raw_flags,
        }
    }
}

/// Phase of a resumable DFU session reported in [`ResumableDfuStatus`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, IntoPrimitive, FromPrimitive)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[repr(u8)]
pub enum ResumableDfuPhase {
    /// No DFU session is currently active.
    Idle = 0,
    /// Session is initialized and ready to receive block chunks.
    ReadyForData = 1,
    /// Firmware block transfer is in progress.
    TransferInProgress = 2,
    /// Transferred image is being verified by the device.
    Verifying = 3,
    /// Image verification succeeded and the device is ready to switch banks.
    ReadyToSwitch = 4,
    /// The DFU session failed; inspect [`ResumableDfuStatus::error_code`].
    Failed = 5,
    /// An unrecognized phase value reported by the device.
    #[num_enum(catch_all)]
    Other(u8),
}

/// Resumable DFU status returned by `getDfuStatus`, `startDfu`,
/// `sendBlockChunk`, and sub-id 0 status events.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct ResumableDfuStatus {
    /// Current resumable DFU phase (byte `0`).
    pub phase: ResumableDfuPhase,
    /// Next expected 0-based block identifier (big-endian bytes `1..5`).
    pub next_block_id: u32,
    /// Requested cooldown in milliseconds before the next chunk (big-endian bytes `5..7`).
    pub cooldown_ms: u16,
    /// Device-reported error code (`0` when no error occurred, byte `7`).
    pub error_code: u8,
}

impl ResumableDfuStatus {
    /// Decodes a 16-byte HID++2.0 `0x00d1` status reply or event payload.
    #[must_use]
    pub fn from_payload(payload: &[u8; 16]) -> Self {
        Self {
            phase: ResumableDfuPhase::from(payload[0]),
            next_block_id: u32::from_be_bytes([payload[1], payload[2], payload[3], payload[4]]),
            cooldown_ms: u16::from_be_bytes([payload[5], payload[6]]),
            error_code: payload[7],
        }
    }
}

/// Broadcast events emitted by [`DfuResumableFeature`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub enum ResumableDfuEvent {
    /// Unsolicited status broadcast (sub-id 0).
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

/// Encodes the 16-byte long report payload for `startDfu` (function 2).
#[must_use]
fn encode_start_dfu(entity_index: u8, total_bytes: u32, header_prefix: [u8; 8]) -> [u8; 16] {
    let mut payload = [0u8; 16];
    payload[0] = entity_index;
    payload[1..5].copy_from_slice(&total_bytes.to_be_bytes());
    payload[5..13].copy_from_slice(&header_prefix);
    payload
}

/// Encodes the 16-byte long report payload for `sendBlockChunk` (function 3):
/// 4-byte big-endian `block_id` + 1-byte `chunk_index` + 11-byte `data`.
#[must_use]
fn encode_block_chunk(block_id: u32, chunk_index: u8, data: [u8; 11]) -> [u8; 16] {
    let mut payload = [0u8; 16];
    payload[0..4].copy_from_slice(&block_id.to_be_bytes());
    payload[4] = chunk_index;
    payload[5..16].copy_from_slice(&data);
    payload
}

/// Implements the `DfuResumable` / `0x00d1` feature.
#[derive(Feature)]
#[creatable(id = 0x00d1, version = 0)]
pub struct DfuResumableFeature {
    /// The endpoint this feature talks to.
    endpoint: FeatureEndpoint,

    /// Publishes unsolicited resumable DFU status events to listeners.
    events: EventSource<ResumableDfuEvent>,
}

impl DfuResumableFeature {
    /// Queries resumable DFU capabilities (`getCapabilities`, function 0).
    pub async fn get_capabilities(&self) -> Result<ResumableDfuCapabilities, Hidpp20Error> {
        let payload = self.endpoint.call(0, [0; 3]).await?.extend_payload();
        Ok(ResumableDfuCapabilities::from_payload(&payload))
    }

    /// Queries the current resumable DFU session status (`getDfuStatus`, function 1).
    pub async fn get_dfu_status(&self) -> Result<ResumableDfuStatus, Hidpp20Error> {
        let v20::Message::Long(_, payload) = self.endpoint.call(1, [0; 3]).await? else {
            return Err(Hidpp20Error::UnsupportedResponse);
        };
        Ok(ResumableDfuStatus::from_payload(&payload))
    }

    /// Starts or resumes a resumable DFU transfer (`startDfu`, function 2).
    pub async fn start_dfu(
        &self,
        entity_index: u8,
        total_bytes: u32,
        header_prefix: [u8; 8],
    ) -> Result<ResumableDfuStatus, Hidpp20Error> {
        let args = encode_start_dfu(entity_index, total_bytes, header_prefix);
        let v20::Message::Long(_, payload) = self.endpoint.call_long(2, args).await? else {
            return Err(Hidpp20Error::UnsupportedResponse);
        };
        Ok(ResumableDfuStatus::from_payload(&payload))
    }

    /// Sends one 11-byte chunk of block `block_id` (`sendBlockChunk`, function 3).
    pub async fn send_block_chunk(
        &self,
        block_id: u32,
        chunk_index: u8,
        data: [u8; 11],
    ) -> Result<ResumableDfuStatus, Hidpp20Error> {
        let args = encode_block_chunk(block_id, chunk_index, data);
        let v20::Message::Long(_, payload) = self.endpoint.call_long(3, args).await? else {
            return Err(Hidpp20Error::UnsupportedResponse);
        };
        Ok(ResumableDfuStatus::from_payload(&payload))
    }

    /// Explicitly switches the active firmware bank for `entity_index`
    /// (`switchFirmware`, function 4).
    ///
    /// Sent fire-and-forget because switching firmware banks resets the device
    /// immediately.
    pub async fn switch_firmware(&self, entity_index: u8) -> Result<(), Hidpp20Error> {
        self.endpoint.notify(4, [entity_index, 0, 0]).await
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::{
        DfuResumableFeature, FEATURE_ID, ResumableDfuCapabilities, ResumableDfuEvent,
        ResumableDfuPhase, ResumableDfuStatus, encode_block_chunk, encode_start_dfu,
    };
    use crate::{
        channel::{
            LONG_REPORT_ID, SHORT_REPORT_ID,
            mock::{MockRawHidChannel, channel_with_reader},
        },
        feature::{CreatableFeature, DecodeEvent, EmittingFeature},
        nibble::U4,
        protocol::v20::{Hidpp20Error, Message, MessageHeader},
    };

    #[test]
    fn feature_id_constant_matches_creatable_id() {
        assert_eq!(DfuResumableFeature::ID, FEATURE_ID);
    }

    #[test]
    fn decodes_capabilities_payload() {
        let mut payload = [0u8; 16];
        payload[..3].copy_from_slice(&[0x04, 0x00, 0x03]);
        assert_eq!(
            ResumableDfuCapabilities::from_payload(&payload),
            ResumableDfuCapabilities {
                max_block_size: 1024,
                supports_resume: true,
                supports_signature_verify: true,
                raw_flags: 0x03,
            }
        );

        let mut resume_only = [0u8; 16];
        resume_only[..3].copy_from_slice(&[0x01, 0x00, 0x81]);
        assert_eq!(
            ResumableDfuCapabilities::from_payload(&resume_only),
            ResumableDfuCapabilities {
                max_block_size: 256,
                supports_resume: true,
                supports_signature_verify: false,
                raw_flags: 0x81,
            }
        );
    }

    #[test]
    fn decodes_status_and_phase_variants() {
        let phases = [
            (0, ResumableDfuPhase::Idle),
            (1, ResumableDfuPhase::ReadyForData),
            (2, ResumableDfuPhase::TransferInProgress),
            (3, ResumableDfuPhase::Verifying),
            (4, ResumableDfuPhase::ReadyToSwitch),
            (5, ResumableDfuPhase::Failed),
            (9, ResumableDfuPhase::Other(9)),
        ];
        for (raw, expected) in phases {
            let phase = ResumableDfuPhase::from(raw);
            assert_eq!(phase, expected);
            assert_eq!(u8::from(phase), raw);
        }

        let mut payload = [0u8; 16];
        payload[..8].copy_from_slice(&[0x02, 0x00, 0x00, 0x00, 0x2a, 0x00, 0x64, 0x00]);
        assert_eq!(
            ResumableDfuStatus::from_payload(&payload),
            ResumableDfuStatus {
                phase: ResumableDfuPhase::TransferInProgress,
                next_block_id: 42,
                cooldown_ms: 100,
                error_code: 0,
            }
        );
    }

    #[test]
    fn encodes_start_dfu_and_block_chunk_framing() {
        let prefix = [0x10, 0x20, 0x30, 0x40, 0x50, 0x60, 0x70, 0x80];
        let start = encode_start_dfu(2, 0x0004_0000, prefix);
        assert_eq!(start[0], 2);
        assert_eq!(start[1..5], [0x00, 0x04, 0x00, 0x00]);
        assert_eq!(start[5..13], prefix);
        assert_eq!(start[13..16], [0, 0, 0]);

        let data = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11];
        let chunk = encode_block_chunk(0x0102_0304, 7, data);
        assert_eq!(chunk[0..4], [0x01, 0x02, 0x03, 0x04]);
        assert_eq!(chunk[4], 7);
        assert_eq!(chunk[5..16], data);
    }

    #[test]
    fn decodes_status_event_and_rejects_short_or_unknown_sub_id() {
        let mut payload = [0u8; 16];
        payload[..8].copy_from_slice(&[0x04, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00]);

        assert_eq!(
            ResumableDfuEvent::decode(0, &payload),
            Some(ResumableDfuEvent::Status(ResumableDfuStatus {
                phase: ResumableDfuPhase::ReadyToSwitch,
                next_block_id: 256,
                cooldown_ms: 0,
                error_code: 0,
            }))
        );
        assert_eq!(ResumableDfuEvent::decode(1, &payload), None);

        let short_msg = Message::Short(
            MessageHeader {
                device_index: 1,
                feature_index: 9,
                function_id: U4::from_lo(0),
                software_id: U4::from_lo(0),
            },
            [0x04, 0x00, 0x00],
        );
        assert_eq!(ResumableDfuEvent::decode_message(&short_msg), None);
    }

    #[test]
    fn queries_capabilities_and_status_over_wire() {
        futures::executor::block_on(async {
            let (raw, handle) = MockRawHidChannel::new();
            let channel = Arc::new(channel_with_reader(raw).await);
            let resumable = DfuResumableFeature::new(channel, 3, 10);

            handle.queue_response(
                Message::Short(
                    MessageHeader {
                        device_index: 3,
                        feature_index: 10,
                        function_id: U4::from_lo(0),
                        software_id: U4::from_lo(1),
                    },
                    [0x02, 0x00, 0x03],
                )
                .into(),
            );
            let Ok(caps) = resumable.get_capabilities().await else {
                panic!("get_capabilities should succeed");
            };
            assert_eq!(caps.max_block_size, 512);
            assert!(caps.supports_resume);
            assert!(caps.supports_signature_verify);

            let mut status_payload = [0u8; 16];
            status_payload[..8].copy_from_slice(&[0x01, 0x00, 0x00, 0x00, 0x05, 0x00, 0x32, 0x00]);
            handle.queue_response(
                Message::Long(
                    MessageHeader {
                        device_index: 3,
                        feature_index: 10,
                        function_id: U4::from_lo(1),
                        software_id: U4::from_lo(1),
                    },
                    status_payload,
                )
                .into(),
            );
            let Ok(status) = resumable.get_dfu_status().await else {
                panic!("get_dfu_status should succeed");
            };
            assert_eq!(status.phase, ResumableDfuPhase::ReadyForData);
            assert_eq!(status.next_block_id, 5);
            assert_eq!(status.cooldown_ms, 50);

            handle.queue_response(
                Message::Short(
                    MessageHeader {
                        device_index: 3,
                        feature_index: 10,
                        function_id: U4::from_lo(1),
                        software_id: U4::from_lo(1),
                    },
                    [0, 0, 0],
                )
                .into(),
            );
            let Err(Hidpp20Error::UnsupportedResponse) = resumable.get_dfu_status().await else {
                panic!("short reply to get_dfu_status must be rejected");
            };
        });
    }

    #[test]
    fn sends_start_chunk_switch_and_receives_status_events() {
        futures::executor::block_on(async {
            let (raw, handle) = MockRawHidChannel::new();
            let channel = Arc::new(channel_with_reader(raw).await);
            let resumable = DfuResumableFeature::new(channel, 3, 10);
            let rx = resumable.listen();

            let mut start_reply = [0u8; 16];
            start_reply[..8].copy_from_slice(&[0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]);
            handle.queue_response(
                Message::Long(
                    MessageHeader {
                        device_index: 3,
                        feature_index: 10,
                        function_id: U4::from_lo(2),
                        software_id: U4::from_lo(1),
                    },
                    start_reply,
                )
                .into(),
            );
            let Ok(started) = resumable.start_dfu(1, 0x0001_0000, [0xaa; 8]).await else {
                panic!("start_dfu should succeed");
            };
            assert_eq!(started.phase, ResumableDfuPhase::TransferInProgress);

            let mut chunk_reply = [0u8; 16];
            chunk_reply[..8].copy_from_slice(&[0x02, 0x00, 0x00, 0x00, 0x01, 0x00, 0x10, 0x00]);
            handle.queue_response(
                Message::Long(
                    MessageHeader {
                        device_index: 3,
                        feature_index: 10,
                        function_id: U4::from_lo(3),
                        software_id: U4::from_lo(1),
                    },
                    chunk_reply,
                )
                .into(),
            );
            let chunk_data = [0x11u8; 11];
            let Ok(after_chunk) = resumable.send_block_chunk(0, 2, chunk_data).await else {
                panic!("send_block_chunk should succeed");
            };
            assert_eq!(after_chunk.next_block_id, 1);
            assert_eq!(after_chunk.cooldown_ms, 16);

            let Ok(()) = resumable.switch_firmware(1).await else {
                panic!("switch_firmware should succeed");
            };

            let written = handle.written_reports();
            assert_eq!(written.len(), 3);
            assert_eq!(written[0][0], LONG_REPORT_ID);
            assert_eq!(written[0][3] >> 4, 2);
            assert_eq!(written[0][4], 1);
            assert_eq!(written[0][5..9], [0x00, 0x01, 0x00, 0x00]);
            assert_eq!(written[1][0], LONG_REPORT_ID);
            assert_eq!(written[1][3] >> 4, 3);
            assert_eq!(written[1][4..8], [0, 0, 0, 0]);
            assert_eq!(written[1][8], 2);
            assert_eq!(written[1][9..20], chunk_data);
            assert_eq!(written[2][0], SHORT_REPORT_ID);
            assert_eq!(written[2][3] >> 4, 4);
            assert_eq!(written[2][4..7], [1, 0, 0]);

            let mut event_payload = [0u8; 16];
            event_payload[..8].copy_from_slice(&[0x04, 0x00, 0x00, 0x00, 0x10, 0x00, 0x00, 0x00]);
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
            assert_eq!(
                event,
                ResumableDfuEvent::Status(ResumableDfuStatus {
                    phase: ResumableDfuPhase::ReadyToSwitch,
                    next_block_id: 16,
                    cooldown_ms: 0,
                    error_code: 0,
                })
            );
        });
    }
}
