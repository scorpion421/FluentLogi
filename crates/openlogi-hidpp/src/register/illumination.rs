//! HID++ 1.0 keyboard illumination register (`0x17` `ILLUMINATION`).
//!
//! Used by the original Unifying HID++ 1.0 Wireless Illuminated Keyboard K800
//! (`WPID 0x2010`) prior to the HID++ 2.0 `0x1981 Backlight1` revision.

use crate::{
    channel::HidppChannel,
    protocol::v10::{ErrorType, Hidpp10Error},
};

/// HID++ 1.0 register `0x17` (`ILLUMINATION`).
pub const REGISTER_ILLUMINATION: u8 = 0x17;

/// Decoded reading and write payload for HID++ 1.0 register `0x17`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct Hidpp10Illumination {
    /// Whether keyboard illumination is enabled (`raw[0] & 0x01 != 0`).
    pub enabled: bool,
    /// Brightness level stored in the lower nibble of byte `1` (`raw[1] & 0x0f`).
    pub level: u8,
    /// Raw three-byte register payload, preserved across updates so upper bits and byte `2` survive.
    pub raw: [u8; 3],
}

impl Hidpp10Illumination {
    /// Decodes a three-byte register `0x17` payload.
    #[must_use]
    pub const fn from_raw(raw: [u8; 3]) -> Self {
        Self {
            enabled: raw[0] & 0x01 != 0,
            level: raw[1] & 0x0f,
            raw,
        }
    }

    /// Encodes `enabled` and `level` back into a three-byte register payload while preserving
    /// untouched upper bits in `raw[0]`, `raw[1]`, and `raw[2]`.
    #[must_use]
    pub const fn to_raw(self) -> [u8; 3] {
        let b0 = if self.enabled {
            self.raw[0] | 0x01
        } else {
            self.raw[0] & !0x01
        };
        let b1 = (self.raw[1] & 0xf0) | (self.level & 0x0f);
        [b0, b1, self.raw[2]]
    }
}

/// Probes whether `device_index` implements register `0x17` (`ILLUMINATION`).
///
/// Returns `Ok(false)` only on [`ErrorType::InvalidAddress`].
pub async fn is_implemented(chan: &HidppChannel, device_index: u8) -> Result<bool, Hidpp10Error> {
    match chan
        .read_register(device_index, REGISTER_ILLUMINATION, [0; 3])
        .await
    {
        Ok(_) => Ok(true),
        Err(Hidpp10Error::RegisterAccess(ErrorType::InvalidAddress)) => Ok(false),
        Err(error) => Err(error),
    }
}

/// Reads the current illumination state from register `0x17` on `device_index`.
pub async fn read_illumination(
    chan: &HidppChannel,
    device_index: u8,
) -> Result<Hidpp10Illumination, Hidpp10Error> {
    let raw = chan
        .read_register(device_index, REGISTER_ILLUMINATION, [0; 3])
        .await?;
    Ok(Hidpp10Illumination::from_raw(raw))
}

/// Writes `illumination` to register `0x17` on `device_index`, preserving untouched bits in `illumination.raw`.
pub async fn write_illumination(
    chan: &HidppChannel,
    device_index: u8,
    illumination: Hidpp10Illumination,
) -> Result<(), Hidpp10Error> {
    chan.write_register(device_index, REGISTER_ILLUMINATION, illumination.to_raw())
        .await
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::{
        Hidpp10Illumination, REGISTER_ILLUMINATION, is_implemented, read_illumination,
        write_illumination,
    };
    use crate::{
        channel::{
            HidppMessage,
            mock::{MockRawHidChannel, channel_with_reader},
        },
        protocol::v10::{ErrorType, MessageType},
    };

    fn get_reply(device: u8, data: [u8; 3]) -> HidppMessage {
        HidppMessage::Short([
            device,
            MessageType::GetRegister.into(),
            REGISTER_ILLUMINATION,
            data[0],
            data[1],
            data[2],
        ])
    }

    fn set_ack(device: u8) -> HidppMessage {
        HidppMessage::Short([
            device,
            MessageType::SetRegister.into(),
            REGISTER_ILLUMINATION,
            0,
            0,
            0,
        ])
    }

    fn get_error(device: u8, error: ErrorType) -> HidppMessage {
        HidppMessage::Short([
            device,
            MessageType::Error.into(),
            MessageType::GetRegister.into(),
            REGISTER_ILLUMINATION,
            error.into(),
            0,
        ])
    }

    #[test]
    fn reads_and_writes_k800_illumination_preserving_raw_bits() {
        futures::executor::block_on(async {
            let (raw, handle) = MockRawHidChannel::new();
            let channel = Arc::new(channel_with_reader(raw).await);

            handle.queue_response(get_error(2, ErrorType::InvalidAddress));
            let Ok(present) = is_implemented(&channel, 2).await else {
                panic!("is_implemented failed");
            };
            assert!(!present);

            handle.queue_response(get_reply(2, [0x07, 0x42, 0x1e]));
            let Ok(mut state) = read_illumination(&channel, 2).await else {
                panic!("read_illumination failed");
            };
            assert_eq!(
                state,
                Hidpp10Illumination {
                    enabled: true,
                    level: 2,
                    raw: [0x07, 0x42, 0x1e],
                }
            );

            state.enabled = false;
            state.level = 4;
            handle.queue_response(set_ack(2));
            let Ok(()) = write_illumination(&channel, 2, state).await else {
                panic!("write_illumination failed");
            };

            let written = handle.written_reports();
            let Some(last) = written.last() else {
                panic!("no report written");
            };
            assert_eq!(&last[4..7], &[0x06, 0x44, 0x1e]);
        });
    }
}
