//! HID++ 1.0 Fn-key inversion register (`0x09` `FN_SWAP`).
//!
//! Legacy HID++ 1.0 keyboards (including the K800 `0x2010`, K750, K350, K520,
//! and MK710) store Fn-key swap state in register `0x09`. Depending on
//! keyboard firmware, Solaar observes two wire layouts for `[b0, b1, b2]`:
//!
//! - `[0x00, state, _]` (mask `[0x00, 0x01, 0x00]`, the most common K800/K750/K350/MK710 layout),
//! - `[0x01, state, _]` or `[state, 0x00, _]` (mask `[0x01, 0x01, 0x00]` or byte-0 state).
//!
//! [`read_fn_swap`] therefore treats `(b0 | b1) & 0x01 != 0` as inverted, and
//! [`write_fn_swap`] performs a read-modify-write that preserves all upper
//! bits (`!0x01`) and `b2` while setting `0x01` in the active byte (defaulting
//! to `b1` when starting from `[0x00, 0x00, _]`) or clearing `0x01` in both
//! `b0` and `b1` when disabling Fn swap.

use crate::{
    channel::HidppChannel,
    protocol::v10::{ErrorType, Hidpp10Error},
};

/// HID++ 1.0 register `0x09` (`FN_SWAP`).
pub const REGISTER_FN_SWAP: u8 = 0x09;

/// Probes whether `device_index` implements register `0x09` (`FN_SWAP`).
///
/// Returns `Ok(false)` only on [`ErrorType::InvalidAddress`].
pub async fn is_implemented(chan: &HidppChannel, device_index: u8) -> Result<bool, Hidpp10Error> {
    match chan.read_register(device_index, REGISTER_FN_SWAP, [0; 3]).await {
        Ok(_) => Ok(true),
        Err(Hidpp10Error::RegisterAccess(ErrorType::InvalidAddress)) => Ok(false),
        Err(error) => Err(error),
    }
}

/// Reads whether Fn-key inversion is enabled on `device_index`.
pub async fn read_fn_swap(chan: &HidppChannel, device_index: u8) -> Result<bool, Hidpp10Error> {
    let [b0, b1, _] = chan
        .read_register(device_index, REGISTER_FN_SWAP, [0; 3])
        .await?;
    Ok(decode_fn_swap([b0, b1]))
}

/// Updates Fn-key inversion on `device_index` via read-modify-write, preserving
/// untouched bits and returning the applied `bool` state.
pub async fn write_fn_swap(
    chan: &HidppChannel,
    device_index: u8,
    fn_inverted: bool,
) -> Result<bool, Hidpp10Error> {
    let current = chan
        .read_register(device_index, REGISTER_FN_SWAP, [0; 3])
        .await?;
    let next = encode_fn_swap(current, fn_inverted);
    chan.write_register(device_index, REGISTER_FN_SWAP, next)
        .await?;
    Ok(decode_fn_swap([next[0], next[1]]))
}

#[must_use]
const fn decode_fn_swap([b0, b1]: [u8; 2]) -> bool {
    (b0 | b1) & 0x01 != 0
}

#[must_use]
const fn encode_fn_swap([b0, b1, b2]: [u8; 3], fn_inverted: bool) -> [u8; 3] {
    if fn_inverted {
        // If byte 0 exclusively holds the active bit, keep byte 0 as the active byte;
        // otherwise set bit 0 in byte 1 (matching Solaar's `[0x00, 0x01, 0x00]` and
        // preserving `b0 & 0x01` if `[0x01, 0x01, 0x00]` was already active).
        if (b0 & 0x01 != 0) && (b1 & 0x01 == 0) {
            [b0 | 0x01, b1, b2]
        } else {
            [b0, b1 | 0x01, b2]
        }
    } else {
        [b0 & !0x01, b1 & !0x01, b2]
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::{REGISTER_FN_SWAP, is_implemented, read_fn_swap, write_fn_swap};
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
            REGISTER_FN_SWAP,
            data[0],
            data[1],
            data[2],
        ])
    }

    fn set_ack(device: u8) -> HidppMessage {
        HidppMessage::Short([
            device,
            MessageType::SetRegister.into(),
            REGISTER_FN_SWAP,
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
            REGISTER_FN_SWAP,
            error.into(),
            0,
        ])
    }

    #[test]
    fn supports_solaar_layouts_and_preserves_untouched_bits() {
        futures::executor::block_on(async {
            let (raw, handle) = MockRawHidChannel::new();
            let channel = Arc::new(channel_with_reader(raw).await);

            handle.queue_response(get_error(1, ErrorType::InvalidAddress));
            let Ok(supported) = is_implemented(&channel, 1).await else {
                panic!("is_implemented failed");
            };
            assert!(!supported);

            for (wire, expected) in [
                ([0x00, 0x00, 0x00], false),
                ([0x00, 0x01, 0x00], true),
                ([0x01, 0x01, 0x00], true),
                ([0x01, 0x00, 0x00], true),
            ] {
                handle.queue_response(get_reply(1, wire));
                let Ok(val) = read_fn_swap(&channel, 1).await else {
                    panic!("read_fn_swap failed");
                };
                assert_eq!(val, expected, "{wire:02x?}");
            }

            // Enabling from `[0x80, 0x40, 0x55]` sets `0x01` in byte 1 and preserves upper bits.
            handle.queue_response(get_reply(1, [0x80, 0x40, 0x55]));
            handle.queue_response(set_ack(1));
            let Ok(applied_on) = write_fn_swap(&channel, 1, true).await else {
                panic!("write_fn_swap(true) failed");
            };
            assert!(applied_on);
            let written = handle.written_reports();
            let Some(last_on) = written.last() else {
                panic!("no report written");
            };
            assert_eq!(&last_on[4..7], &[0x80, 0x41, 0x55]);

            // Disabling from `[0x81, 0x41, 0x55]` clears bit 0 in both bytes and preserves upper bits.
            handle.queue_response(get_reply(1, [0x81, 0x41, 0x55]));
            handle.queue_response(set_ack(1));
            let Ok(applied_off) = write_fn_swap(&channel, 1, false).await else {
                panic!("write_fn_swap(false) failed");
            };
            assert!(!applied_off);
            let written = handle.written_reports();
            let Some(last_off) = written.last() else {
                panic!("no report written");
            };
            assert_eq!(&last_off[4..7], &[0x80, 0x40, 0x55]);
        });
    }
}
