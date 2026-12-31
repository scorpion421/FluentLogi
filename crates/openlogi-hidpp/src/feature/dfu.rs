//! Implements the `Dfu` (`0x00d0`) HID++2.0 bootloader firmware transfer
//! feature.

use num_enum::{FromPrimitive, IntoPrimitive};
use openlogi_hidpp_derive::Feature;

use crate::{
    feature::{DecodeEvent, EventSource, FeatureEndpoint},
    protocol::v20::{self, Hidpp20Error},
};

/// Feature ID for `Dfu` (`0x00d0`).
pub const FEATURE_ID: u16 = 0x00d0;

/// Minimum wire payload length required for a `0x00d0` status packet
/// (`pkt_num` 4 bytes + `status` 1 byte).
const STATUS_MIN_PAYLOAD_LEN: usize = 5;

/// Status code reported in a `0x00d0` command reply or `onDfuStatus` broadcast.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, IntoPrimitive, FromPrimitive)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[repr(u8)]
pub enum DfuStatusCode {
    /// Current data packet was accepted by the bootloader.
    PacketSuccess = 0x01,
    /// Full firmware update completed successfully.
    DfuSuccess = 0x02,
    /// Host must pause and wait for an `onDfuStatus` event or cooldown.
    WaitForEvent = 0x03,
    /// Unspecified bootloader failure.
    GenericError = 0x04,
    /// Update succeeded and requires restarting the updated entity.
    SuccessEntityRestartRequired = 0x05,
    /// Update succeeded and requires restarting the entire system.
    SuccessSystemRestartRequired = 0x06,
    /// Unknown bootloader error.
    UnknownError = 0x10,
    /// Supply voltage is out of range for flashing.
    BadVoltage = 0x11,
    /// Requested encryption mode is unsupported by the bootloader.
    UnsupportedEncryptionMode = 0x12,
    /// Magic string in the DFU header did not match the target device.
    BadMagicString = 0x13,
    /// Flash erase operation failed.
    EraseFailure = 0x14,
    /// Data packet was received before `dfuStart`.
    DfuNotStarted = 0x15,
    /// Packet sequence number did not match the bootloader expectation.
    BadSequenceNumber = 0x16,
    /// Bootloader command is not supported.
    UnsupportedCommand = 0x17,
    /// Previous bootloader command is still executing.
    CommandInProgress = 0x18,
    /// Target flash address is out of range.
    AddressOutOfRange = 0x19,
    /// Target flash address is not properly aligned.
    UnalignedAddress = 0x1a,
    /// Firmware or program payload size is invalid.
    BadSize = 0x1b,
    /// Expected program data block was missing.
    MissingProgramData = 0x1c,
    /// Expected signature or check data block was missing.
    MissingCheckData = 0x1d,
    /// Flash programming failed to start.
    ProgramFailedToStart = 0x1e,
    /// Flash programming verification failed.
    ProgramFailedToVerify = 0x1f,
    /// Firmware image was rejected as incompatible or corrupt.
    BadFirmware = 0x20,
    /// Final firmware integrity or signature check failed.
    FirmwareCheckFailure = 0x21,
    /// Firmware update is blocked because battery charge is too low.
    BlockedDueToBattery = 0x22,
    /// An unrecognized status code byte reported by the bootloader.
    #[num_enum(catch_all)]
    Other(u8),
}

impl DfuStatusCode {
    /// Returns `true` if the status represents packet-level or final DFU
    /// success.
    #[must_use]
    pub const fn is_success(self) -> bool {
        matches!(
            self,
            Self::PacketSuccess
                | Self::DfuSuccess
                | Self::SuccessEntityRestartRequired
                | Self::SuccessSystemRestartRequired
        )
    }

    /// Returns `true` if the status represents completion of the entire DFU
    /// transfer.
    #[must_use]
    pub const fn is_terminal_success(self) -> bool {
        matches!(
            self,
            Self::DfuSuccess
                | Self::SuccessEntityRestartRequired
                | Self::SuccessSystemRestartRequired
        )
    }

    /// Returns `true` if the bootloader requested the host to wait for an
    /// `onDfuStatus` event or cooldown before sending the next packet.
    #[must_use]
    pub const fn is_wait(self) -> bool {
        matches!(self, Self::WaitForEvent)
    }

    /// Returns `true` if the status represents any bootloader error.
    #[must_use]
    pub const fn is_error(self) -> bool {
        !self.is_success() && !self.is_wait()
    }
}

/// Decoded `0x00d0` bootloader status reply or `onDfuStatus` event payload.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct DfuStatusPacket {
    /// Packet sequence number echoed by the bootloader (big-endian bytes `0..4`).
    pub pkt_num: u32,
    /// Bootloader status code (byte `4`).
    pub status: DfuStatusCode,
    /// Requested cooldown duration in milliseconds (big-endian bytes `5..7`).
    pub cooldown_ms: u16,
    /// Raw status parameter bytes `5..9`.
    pub raw_params: [u8; 4],
}

impl DfuStatusPacket {
    /// Decodes a 16-byte HID++2.0 `0x00d0` reply or event payload.
    #[must_use]
    pub fn from_payload(payload: &[u8; 16]) -> Self {
        let pkt_num = u32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]]);
        let status = DfuStatusCode::from(payload[4]);
        let raw_params = [payload[5], payload[6], payload[7], payload[8]];
        let cooldown_ms = u16::from_be_bytes([payload[5], payload[6]]);
        Self {
            pkt_num,
            status,
            cooldown_ms,
            raw_params,
        }
    }

    /// Decodes one `onDfuStatus` broadcast payload, returning `None` for any
    /// unsupported event sub-id.
    #[must_use]
    pub fn decode(function_id: u8, payload: &[u8; 16]) -> Option<Self> {
        <Self as DecodeEvent>::decode(function_id, payload)
    }
}

impl DecodeEvent for DfuStatusPacket {
    fn decode(sub_id: u8, payload: &[u8; 16]) -> Option<Self> {
        if sub_id != 0 {
            return None;
        }
        Some(Self::from_payload(payload))
    }

    fn min_payload_len(sub_id: u8) -> usize {
        if sub_id == 0 {
            STATUS_MIN_PAYLOAD_LEN
        } else {
            0
        }
    }
}

/// Maps a packet sequence counter to the `dfuCmdData0..3` function id (`0..=3`).
#[must_use]
const fn data_packet_function_id(seq_mod_4: u8) -> u8 {
    seq_mod_4 & 0x03
}

/// Implements the `Dfu` / `0x00d0` feature.
#[derive(Feature)]
#[creatable(id = 0x00d0, version = 0)]
pub struct DfuFeature {
    /// The endpoint this feature talks to.
    endpoint: FeatureEndpoint,

    /// Publishes unsolicited `onDfuStatus` events to listeners.
    events: EventSource<DfuStatusPacket>,
}

impl DfuFeature {
    /// Sends one 16-byte firmware data packet using `dfuCmdData0..3`
    /// (function `seq_mod_4 & 0x03`).
    pub async fn send_data_packet(
        &self,
        seq_mod_4: u8,
        data: [u8; 16],
    ) -> Result<DfuStatusPacket, Hidpp20Error> {
        let function = data_packet_function_id(seq_mod_4);
        let v20::Message::Long(_, payload) = self.endpoint.call_long(function, data).await? else {
            return Err(Hidpp20Error::UnsupportedResponse);
        };
        Ok(DfuStatusPacket::from_payload(&payload))
    }

    /// Starts a DFU session by sending the 16-byte firmware header
    /// (`dfuStart`, function `0x04`).
    pub async fn dfu_start(&self, header: [u8; 16]) -> Result<DfuStatusPacket, Hidpp20Error> {
        let v20::Message::Long(_, payload) = self.endpoint.call_long(0x04, header).await? else {
            return Err(Hidpp20Error::UnsupportedResponse);
        };
        Ok(DfuStatusPacket::from_payload(&payload))
    }

    /// Restarts the target firmware entity (`restart`, function `0x05`).
    ///
    /// Sent fire-and-forget because the bootloader typically resets the device
    /// immediately without sending a reply.
    pub async fn restart(&self, fw_entity: u8) -> Result<(), Hidpp20Error> {
        self.endpoint.notify(0x05, [fw_entity, 0, 0]).await
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::{
        DfuFeature, DfuStatusCode, DfuStatusPacket, FEATURE_ID, data_packet_function_id,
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
        assert_eq!(DfuFeature::ID, FEATURE_ID);
    }

    #[test]
    fn maps_sequence_numbers_modulo_four_to_data_functions() {
        for seq in 0u8..=15 {
            assert_eq!(data_packet_function_id(seq), seq % 4);
        }
        assert_eq!(data_packet_function_id(0xff), 3);
    }

    #[test]
    fn classifies_all_dfu_status_codes() {
        let successes = [
            (0x01, DfuStatusCode::PacketSuccess, false),
            (0x02, DfuStatusCode::DfuSuccess, true),
            (0x05, DfuStatusCode::SuccessEntityRestartRequired, true),
            (0x06, DfuStatusCode::SuccessSystemRestartRequired, true),
        ];
        for (raw, expected, terminal) in successes {
            let code = DfuStatusCode::from(raw);
            assert_eq!(code, expected);
            assert_eq!(u8::from(code), raw);
            assert!(code.is_success());
            assert_eq!(code.is_terminal_success(), terminal);
            assert!(!code.is_wait());
            assert!(!code.is_error());
        }

        let wait = DfuStatusCode::from(0x03);
        assert_eq!(wait, DfuStatusCode::WaitForEvent);
        assert!(!wait.is_success());
        assert!(!wait.is_terminal_success());
        assert!(wait.is_wait());
        assert!(!wait.is_error());

        let errors = [
            (0x04, DfuStatusCode::GenericError),
            (0x10, DfuStatusCode::UnknownError),
            (0x11, DfuStatusCode::BadVoltage),
            (0x12, DfuStatusCode::UnsupportedEncryptionMode),
            (0x13, DfuStatusCode::BadMagicString),
            (0x14, DfuStatusCode::EraseFailure),
            (0x15, DfuStatusCode::DfuNotStarted),
            (0x16, DfuStatusCode::BadSequenceNumber),
            (0x17, DfuStatusCode::UnsupportedCommand),
            (0x18, DfuStatusCode::CommandInProgress),
            (0x19, DfuStatusCode::AddressOutOfRange),
            (0x1a, DfuStatusCode::UnalignedAddress),
            (0x1b, DfuStatusCode::BadSize),
            (0x1c, DfuStatusCode::MissingProgramData),
            (0x1d, DfuStatusCode::MissingCheckData),
            (0x1e, DfuStatusCode::ProgramFailedToStart),
            (0x1f, DfuStatusCode::ProgramFailedToVerify),
            (0x20, DfuStatusCode::BadFirmware),
            (0x21, DfuStatusCode::FirmwareCheckFailure),
            (0x22, DfuStatusCode::BlockedDueToBattery),
            (0xfe, DfuStatusCode::Other(0xfe)),
        ];
        for (raw, expected) in errors {
            let code = DfuStatusCode::from(raw);
            assert_eq!(code, expected);
            assert_eq!(u8::from(code), raw);
            assert!(!code.is_success());
            assert!(!code.is_terminal_success());
            assert!(!code.is_wait());
            assert!(code.is_error());
        }
    }

    #[test]
    fn decodes_status_packet_success_wait_and_error() {
        let mut wait_payload = [0u8; 16];
        wait_payload[..9].copy_from_slice(&[0x00, 0x00, 0x01, 0x2a, 0x03, 0x01, 0xf4, 0xaa, 0xbb]);
        let wait_pkt = DfuStatusPacket::from_payload(&wait_payload);
        assert_eq!(
            wait_pkt,
            DfuStatusPacket {
                pkt_num: 0x012a,
                status: DfuStatusCode::WaitForEvent,
                cooldown_ms: 500,
                raw_params: [0x01, 0xf4, 0xaa, 0xbb],
            }
        );

        let mut ok_payload = [0u8; 16];
        ok_payload[..5].copy_from_slice(&[0x00, 0x00, 0x00, 0x07, 0x01]);
        let ok_pkt = DfuStatusPacket::from_payload(&ok_payload);
        assert_eq!(ok_pkt.pkt_num, 7);
        assert_eq!(ok_pkt.status, DfuStatusCode::PacketSuccess);
        assert_eq!(ok_pkt.cooldown_ms, 0);
        assert_eq!(ok_pkt.raw_params, [0, 0, 0, 0]);
    }

    #[test]
    fn decodes_dfu_status_event_and_rejects_short_or_other_sub_ids() {
        let mut payload = [0u8; 16];
        payload[..7].copy_from_slice(&[0x00, 0x00, 0x00, 0x09, 0x02, 0x00, 0x00]);

        let decoded = DfuStatusPacket::decode(0, &payload);
        assert_eq!(
            decoded,
            Some(DfuStatusPacket {
                pkt_num: 9,
                status: DfuStatusCode::DfuSuccess,
                cooldown_ms: 0,
                raw_params: [0, 0, 0, 0],
            })
        );
        assert_eq!(DfuStatusPacket::decode(1, &payload), None);

        let short_msg = Message::Short(
            MessageHeader {
                device_index: 1,
                feature_index: 4,
                function_id: U4::from_lo(0),
                software_id: U4::from_lo(0),
            },
            [0x00, 0x00, 0x01],
        );
        assert_eq!(DfuStatusPacket::decode_message(&short_msg), None);
    }

    #[test]
    fn sends_start_data_modulo_four_and_restart_over_wire() {
        futures::executor::block_on(async {
            let (raw, handle) = MockRawHidChannel::new();
            let channel = Arc::new(channel_with_reader(raw).await);
            let dfu = DfuFeature::new(channel, 1, 8);

            let mut start_reply = [0u8; 16];
            start_reply[..5].copy_from_slice(&[0, 0, 0, 0, 0x01]);
            handle.queue_response(
                Message::Long(
                    MessageHeader {
                        device_index: 1,
                        feature_index: 8,
                        function_id: U4::from_lo(4),
                        software_id: U4::from_lo(1),
                    },
                    start_reply,
                )
                .into(),
            );

            let header_bytes = [0x55u8; 16];
            let Ok(start_status) = dfu.dfu_start(header_bytes).await else {
                panic!("dfu_start should succeed");
            };
            assert_eq!(start_status.status, DfuStatusCode::PacketSuccess);

            let mut data_reply = [0u8; 16];
            data_reply[..7].copy_from_slice(&[0, 0, 0, 6, 0x03, 0x00, 0xfa]);
            handle.queue_response(
                Message::Long(
                    MessageHeader {
                        device_index: 1,
                        feature_index: 8,
                        function_id: U4::from_lo(2),
                        software_id: U4::from_lo(1),
                    },
                    data_reply,
                )
                .into(),
            );

            let chunk = [0xabu8; 16];
            let Ok(pkt_status) = dfu.send_data_packet(6, chunk).await else {
                panic!("send_data_packet should succeed");
            };
            assert_eq!(pkt_status.pkt_num, 6);
            assert_eq!(pkt_status.status, DfuStatusCode::WaitForEvent);
            assert_eq!(pkt_status.cooldown_ms, 250);

            handle.queue_response(
                Message::Short(
                    MessageHeader {
                        device_index: 1,
                        feature_index: 8,
                        function_id: U4::from_lo(3),
                        software_id: U4::from_lo(1),
                    },
                    [0, 0, 0],
                )
                .into(),
            );
            let Err(Hidpp20Error::UnsupportedResponse) = dfu.send_data_packet(3, chunk).await
            else {
                panic!("short reply to send_data_packet must be rejected");
            };

            let Ok(()) = dfu.restart(0x01).await else {
                panic!("restart should succeed");
            };

            let written = handle.written_reports();
            assert_eq!(written.len(), 4);
            assert_eq!(written[0][0], LONG_REPORT_ID);
            assert_eq!(written[0][3] >> 4, 4);
            assert_eq!(written[0][4..20], header_bytes);
            assert_eq!(written[1][0], LONG_REPORT_ID);
            assert_eq!(written[1][3] >> 4, 2);
            assert_eq!(written[1][4..20], chunk);
            assert_eq!(written[3][0], SHORT_REPORT_ID);
            assert_eq!(written[3][3] >> 4, 5);
            assert_eq!(written[3][4..7], [0x01, 0x00, 0x00]);
        });
    }

    #[test]
    fn emits_unsolicited_dfu_status_events() {
        futures::executor::block_on(async {
            let (raw, handle) = MockRawHidChannel::new();
            let channel = Arc::new(channel_with_reader(raw).await);
            let dfu = DfuFeature::new(channel, 1, 8);
            let rx = dfu.listen();

            let mut event_payload = [0u8; 16];
            event_payload[..5].copy_from_slice(&[0, 0, 0, 6, 0x02]);
            handle
                .send_incoming(
                    Message::Long(
                        MessageHeader {
                            device_index: 1,
                            feature_index: 8,
                            function_id: U4::from_lo(0),
                            software_id: U4::from_lo(0),
                        },
                        event_payload,
                    )
                    .into(),
                )
                .await;

            let Ok(event) = rx.recv().await else {
                panic!("onDfuStatus event should arrive");
            };
            assert_eq!(event.pkt_num, 6);
            assert_eq!(event.status, DfuStatusCode::DfuSuccess);
        });
    }
}
