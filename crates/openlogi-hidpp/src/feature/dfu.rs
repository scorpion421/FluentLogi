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

/// Special `restart` entity index (`0xFF`) that restarts all firmware entities
/// (used for `SuccessSystemRestartRequired` and bootloader recovery exit).
pub const RESTART_ALL_ENTITIES: u8 = 0xff;

/// Bit 7 mask in the `0x00d0` status byte indicating that extra device-specific
/// parameter bytes follow (`With_Device_Params`).
const STATUS_HAS_DEVICE_PARAMS_BIT: u8 = 0x80;

/// Mask extracting the 7-bit `DfuStatusCode` value from the wire status byte.
const STATUS_CODE_MASK: u8 = 0x7f;

/// Minimum wire payload length required for a `0x00d0` status packet
/// (`pkt_num` 4 bytes + `status` 1 byte).
const STATUS_MIN_PAYLOAD_LEN: usize = 5;

/// Status code reported in a `0x00d0` command reply or `onDfuStatus` broadcast
/// (after masking off bit 7 `With_Device_Params`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, IntoPrimitive, FromPrimitive)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[repr(u8)]
pub enum DfuStatusCode {
    /// No status reported (accepted on `dfuStart` by some bootloaders).
    NoStatus = 0x00,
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
    /// Update succeeded and requires restarting the entire system (`0xFF`).
    SuccessSystemRestartRequired = 0x06,
    /// Unknown bootloader error.
    UnknownError = 0x10,
    /// Supply voltage or battery power is out of range for flashing.
    BadPower = 0x11,
    /// Requested firmware entity index is not supported by this bootloader.
    UnsupportedFwEntity = 0x12,
    /// Requested encryption mode is unsupported by the bootloader.
    UnsupportedEncryptionMode = 0x13,
    /// Magic string in the DFU header did not match the target device.
    BadMagicString = 0x14,
    /// Flash erase operation failed.
    EraseFailure = 0x15,
    /// Data packet was received before `dfuStart`.
    DfuNotStarted = 0x16,
    /// Packet sequence number did not match the bootloader expectation.
    BadSequenceNumber = 0x17,
    /// Bootloader command is not supported.
    UnsupportedCommand = 0x18,
    /// Previous bootloader command is still executing; host must wait for event.
    CommandInProgress = 0x19,
    /// Target flash address and size combination is out of range.
    AddressOutOfRange = 0x1a,
    /// Target flash address is not properly aligned.
    UnalignedAddress = 0x1b,
    /// Firmware or program payload size is invalid.
    BadSize = 0x1c,
    /// Expected program data block was missing.
    MissingProgramData = 0x1d,
    /// Expected signature or check data block was missing.
    MissingCheckData = 0x1e,
    /// Flash programming write failed.
    DataWriteFailure = 0x1f,
    /// Flash programming verification failed.
    DataVerifyFailure = 0x20,
    /// Firmware image was rejected as incompatible or corrupt.
    BadFirmware = 0x21,
    /// Final firmware integrity or signature check failed.
    FirmwareCheckFailure = 0x22,
    /// Command was blocked and requires a restart before retrying.
    BlockedCommandRestartRequired = 0x23,
    /// Previous flash erase abort is still in progress.
    EraseAbortInProgress = 0x24,
    /// Flag field in the DFU header is incompatible with this bootloader.
    BadIncompatibleFlagField = 0x25,
    /// Program or check data decryption failed.
    ProgramCheckDataDecryptionFailure = 0x26,
    /// Security level in the DFU header is incompatible or lower than required.
    BadIncompatibleSecurityLevel = 0x27,
    /// Required prerequisite firmware entity is missing.
    MissingPrerequisite = 0x28,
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

    /// Returns `true` if the status is acceptable as a non-error response to
    /// `dfuStart` (includes [`Self::NoStatus`]).
    #[must_use]
    pub const fn is_start_ok(self) -> bool {
        self.is_success() || matches!(self, Self::NoStatus)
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

    /// Returns `true` if completion requires restarting all entities (`0xFF`).
    #[must_use]
    pub const fn requires_system_restart(self) -> bool {
        matches!(self, Self::SuccessSystemRestartRequired)
    }

    /// Returns `true` if the bootloader requested the host to wait for an
    /// `onDfuStatus` event or cooldown before sending the next packet.
    #[must_use]
    pub const fn is_wait(self) -> bool {
        matches!(self, Self::WaitForEvent | Self::CommandInProgress)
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
    /// Bootloader status code (byte `4` masked with `0x7F`).
    pub status: DfuStatusCode,
    /// Whether bit 7 (`0x80`, `With_Device_Params`) was set in wire byte `4`.
    pub has_device_params: bool,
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
        let raw_status = payload[4];
        let has_device_params = (raw_status & STATUS_HAS_DEVICE_PARAMS_BIT) != 0;
        let status = DfuStatusCode::from(raw_status & STATUS_CODE_MASK);
        let raw_params = [payload[5], payload[6], payload[7], payload[8]];
        let cooldown_ms = u16::from_be_bytes([payload[5], payload[6]]);
        Self {
            pkt_num,
            status,
            has_device_params,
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
    /// Pass [`RESTART_ALL_ENTITIES`] (`0xFF`) for system-wide restart or
    /// bootloader recovery exit. Sent fire-and-forget as a 20-byte LONG report
    /// (`0x11`), matching official Logitech updaters and `fwupd`, because
    /// minimal `0x00d0` bootloaders reset immediately without replying and may
    /// ignore 7-byte short reports.
    pub async fn restart(&self, fw_entity: u8) -> Result<(), Hidpp20Error> {
        let mut payload = [0u8; 16];
        payload[0] = fw_entity;
        self.endpoint.notify_long(0x05, payload).await
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::{
        DfuFeature, DfuStatusCode, DfuStatusPacket, FEATURE_ID, RESTART_ALL_ENTITIES,
        data_packet_function_id,
    };
    use crate::{
        channel::{
            LONG_REPORT_ID,
            mock::{MockRawHidChannel, channel_with_reader},
        },
        feature::{CreatableFeature, DecodeEvent, EmittingFeature},
        nibble::U4,
        protocol::v20::{Hidpp20Error, Message, MessageHeader},
    };

    #[test]
    fn feature_id_constant_matches_creatable_id() {
        assert_eq!(DfuFeature::ID, FEATURE_ID);
        assert_eq!(RESTART_ALL_ENTITIES, 0xff);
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
        let no_status = DfuStatusCode::from(0x00);
        assert_eq!(no_status, DfuStatusCode::NoStatus);
        assert!(no_status.is_start_ok());
        assert!(!no_status.is_success());

        let successes = [
            (0x01, DfuStatusCode::PacketSuccess, false, false),
            (0x02, DfuStatusCode::DfuSuccess, true, false),
            (0x05, DfuStatusCode::SuccessEntityRestartRequired, true, false),
            (0x06, DfuStatusCode::SuccessSystemRestartRequired, true, true),
        ];
        for (raw, expected, terminal, sys_restart) in successes {
            let code = DfuStatusCode::from(raw);
            assert_eq!(code, expected);
            assert_eq!(u8::from(code), raw);
            assert!(code.is_success());
            assert!(code.is_start_ok());
            assert_eq!(code.is_terminal_success(), terminal);
            assert_eq!(code.requires_system_restart(), sys_restart);
            assert!(!code.is_wait());
            assert!(!code.is_error());
        }

        for (raw, expected) in [
            (0x03, DfuStatusCode::WaitForEvent),
            (0x19, DfuStatusCode::CommandInProgress),
        ] {
            let wait = DfuStatusCode::from(raw);
            assert_eq!(wait, expected);
            assert!(!wait.is_success());
            assert!(!wait.is_terminal_success());
            assert!(wait.is_wait());
            assert!(!wait.is_error());
        }

        let errors = [
            (0x04, DfuStatusCode::GenericError),
            (0x10, DfuStatusCode::UnknownError),
            (0x11, DfuStatusCode::BadPower),
            (0x12, DfuStatusCode::UnsupportedFwEntity),
            (0x13, DfuStatusCode::UnsupportedEncryptionMode),
            (0x14, DfuStatusCode::BadMagicString),
            (0x15, DfuStatusCode::EraseFailure),
            (0x16, DfuStatusCode::DfuNotStarted),
            (0x17, DfuStatusCode::BadSequenceNumber),
            (0x18, DfuStatusCode::UnsupportedCommand),
            (0x1a, DfuStatusCode::AddressOutOfRange),
            (0x1b, DfuStatusCode::UnalignedAddress),
            (0x1c, DfuStatusCode::BadSize),
            (0x1d, DfuStatusCode::MissingProgramData),
            (0x1e, DfuStatusCode::MissingCheckData),
            (0x1f, DfuStatusCode::DataWriteFailure),
            (0x20, DfuStatusCode::DataVerifyFailure),
            (0x21, DfuStatusCode::BadFirmware),
            (0x22, DfuStatusCode::FirmwareCheckFailure),
            (0x23, DfuStatusCode::BlockedCommandRestartRequired),
            (0x24, DfuStatusCode::EraseAbortInProgress),
            (0x25, DfuStatusCode::BadIncompatibleFlagField),
            (0x26, DfuStatusCode::ProgramCheckDataDecryptionFailure),
            (0x27, DfuStatusCode::BadIncompatibleSecurityLevel),
            (0x28, DfuStatusCode::MissingPrerequisite),
            (0x7e, DfuStatusCode::Other(0x7e)),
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
    fn masks_with_device_params_bit_7_on_status_packet() {
        for (raw, expected) in [
            (0x81, DfuStatusCode::PacketSuccess),
            (0x82, DfuStatusCode::DfuSuccess),
            (0x83, DfuStatusCode::WaitForEvent),
            (0x99, DfuStatusCode::CommandInProgress),
        ] {
            let mut payload = [0u8; 16];
            payload[..5].copy_from_slice(&[0x00, 0x00, 0x00, 0x05, raw]);
            let pkt = DfuStatusPacket::from_payload(&payload);
            assert_eq!(pkt.status, expected);
            assert!(pkt.has_device_params);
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
                has_device_params: false,
                cooldown_ms: 500,
                raw_params: [0x01, 0xf4, 0xaa, 0xbb],
            }
        );

        let mut ok_payload = [0u8; 16];
        ok_payload[..5].copy_from_slice(&[0x00, 0x00, 0x00, 0x07, 0x01]);
        let ok_pkt = DfuStatusPacket::from_payload(&ok_payload);
        assert_eq!(ok_pkt.pkt_num, 7);
        assert_eq!(ok_pkt.status, DfuStatusCode::PacketSuccess);
        assert!(!ok_pkt.has_device_params);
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
                has_device_params: false,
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

            let Ok(()) = dfu.restart(RESTART_ALL_ENTITIES).await else {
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
            assert_eq!(written[3][0], LONG_REPORT_ID);
            assert_eq!(written[3][3] >> 4, 5);
            assert_eq!(written[3][4], RESTART_ALL_ENTITIES);
            assert_eq!(written[3][5..20], [0u8; 15]);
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
            event_payload[..5].copy_from_slice(&[0, 0, 0, 6, 0x82]);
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
            assert!(event.has_device_params);
        });
    }
}
