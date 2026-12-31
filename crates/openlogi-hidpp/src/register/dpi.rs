//! HID++ 1.0 sensor resolution / DPI register (`0x63` `SENSOR_RESOLUTION`).
//!
//! Used by HID++ 1.0 wireless and gaming mice (such as the Performance MX,
//! M705, and Anywhere MX) to read and select device-specific DPI preset codes.

use crate::{
    channel::HidppChannel,
    protocol::v10::{ErrorType, Hidpp10Error},
};

/// HID++ 1.0 register `0x63` (`SENSOR_RESOLUTION`).
pub const REGISTER_DPI: u8 = 0x63;

/// Probes whether `device_index` implements register `0x63` (`SENSOR_RESOLUTION`).
///
/// Returns `Ok(false)` only on [`ErrorType::InvalidAddress`].
pub async fn is_implemented(chan: &HidppChannel, device_index: u8) -> Result<bool, Hidpp10Error> {
    match chan.read_register(device_index, REGISTER_DPI, [0; 3]).await {
        Ok(_) => Ok(true),
        Err(Hidpp10Error::RegisterAccess(ErrorType::InvalidAddress)) => Ok(false),
        Err(error) => Err(error),
    }
}

/// Reads the raw device-specific DPI code (`byte 0`) from register `0x63`.
pub async fn read_raw_dpi(chan: &HidppChannel, device_index: u8) -> Result<u8, Hidpp10Error> {
    let [raw_code, _, _] = chan.read_register(device_index, REGISTER_DPI, [0; 3]).await?;
    Ok(raw_code)
}

/// Writes `raw_code` (`[raw_code, 0, 0]`) to register `0x63` and returns `raw_code`.
pub async fn write_raw_dpi(
    chan: &HidppChannel,
    device_index: u8,
    raw_code: u8,
) -> Result<u8, Hidpp10Error> {
    chan.write_register(device_index, REGISTER_DPI, [raw_code, 0, 0])
        .await?;
    Ok(raw_code)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::{REGISTER_DPI, is_implemented, read_raw_dpi, write_raw_dpi};
    use crate::{
        channel::{
            HidppMessage,
            mock::{MockRawHidChannel, channel_with_reader},
        },
        protocol::v10::{ErrorType, Hidpp10Error, MessageType},
    };

    fn get_reply(device: u8, raw_code: u8) -> HidppMessage {
        HidppMessage::Short([
            device,
            MessageType::GetRegister.into(),
            REGISTER_DPI,
            raw_code,
            0,
            0,
        ])
    }

    fn set_ack(device: u8) -> HidppMessage {
        HidppMessage::Short([
            device,
            MessageType::SetRegister.into(),
            REGISTER_DPI,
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
            REGISTER_DPI,
            error.into(),
            0,
        ])
    }

    #[test]
    fn probes_reads_and_writes_raw_dpi_code() {
        futures::executor::block_on(async {
            let (raw, handle) = MockRawHidChannel::new();
            let channel = Arc::new(channel_with_reader(raw).await);

            handle.queue_response(get_error(1, ErrorType::InvalidAddress));
            let Ok(present) = is_implemented(&channel, 1).await else {
                panic!("is_implemented failed");
            };
            assert!(!present);

            handle.queue_response(get_error(1, ErrorType::ResourceError));
            assert!(matches!(
                is_implemented(&channel, 1).await,
                Err(Hidpp10Error::RegisterAccess(ErrorType::ResourceError))
            ));

            handle.queue_response(get_reply(1, 0x8a));
            let Ok(code) = read_raw_dpi(&channel, 1).await else {
                panic!("read_raw_dpi failed");
            };
            assert_eq!(code, 0x8a);

            handle.queue_response(set_ack(1));
            let Ok(written_code) = write_raw_dpi(&channel, 1, 0x8f).await else {
                panic!("write_raw_dpi failed");
            };
            assert_eq!(written_code, 0x8f);

            let written = handle.written_reports();
            let Some(last) = written.last() else {
                panic!("no report written");
            };
            assert_eq!(&last[4..7], &[0x8f, 0, 0]);
        });
    }
}
