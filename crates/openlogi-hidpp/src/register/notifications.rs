//! HID++ 1.0 notification and individual-feature registers (`0x00` and `0x01`)
//! together with unsolicited HID++ 1.0 peripheral notification decoding.
//!
//! Legacy HID++ 1.0 peripherals (such as the Performance MX, M705, M510,
//! K800, K350, K520, and MK710) divert extra mouse buttons, multimedia keys,
//! F-keys, high-resolution scrolling, and button swap through registers `0x00`
//! (`ENABLE_REPORTS`) and `0x01` (`ENABLE_INDIVIDUAL_FEATURES`).

use crate::{
    channel::{HidppChannel, HidppMessage},
    protocol::v10::{ErrorType, Hidpp10Error, Message},
};

/// HID++ 1.0 register `0x00` (`ENABLE_REPORTS`).
pub const REGISTER_ENABLE_REPORTS: u8 = 0x00;

/// HID++ 1.0 register `0x01` (`ENABLE_INDIVIDUAL_FEATURES`).
pub const REGISTER_ENABLE_FEATURES: u8 = 0x01;

/// Three-byte bitfield stored in HID++ 1.0 register `0x00` (`ENABLE_REPORTS`).
///
/// All typed modifiers preserve untouched bits across all three bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct ReportFlags(
    /// Raw three-byte register payload.
    pub [u8; 3],
);

impl ReportFlags {
    /// Byte `0`: consumer / multimedia vendor key notifications (`0x03`).
    pub const CONSUMER_KEYS: u8 = 0x01;
    /// Byte `0`: extra mouse button notifications (`0x02` / `0x06` / `0x49`).
    pub const EXTRA_MOUSE_BUTTONS: u8 = 0x08;
    /// Byte `0`: battery status change notifications (`0x07`).
    pub const BATTERY_STATUS: u8 = 0x10;
    /// Byte `0`: vertical high-resolution wheel notifications.
    pub const VERTICAL_HIGH_RES: u8 = 0x20;
    /// Byte `0`: keyboard F-key notifications (`0x04`).
    pub const F_KEYS: u8 = 0x40;
    /// Byte `0`: 3D scroll / tilt notifications.
    pub const SCROLL_3D: u8 = 0x80;

    /// Byte `1`: wireless device connection notifications (`0x41`).
    pub const WIRELESS: u8 = 0x01;
    /// Byte `1`: host software present flag.
    pub const SOFTWARE_PRESENT: u8 = 0x08;

    /// Wraps raw three-byte register data.
    #[must_use]
    pub const fn new(bytes: [u8; 3]) -> Self {
        Self(bytes)
    }

    /// Returns the raw three-byte register value.
    #[must_use]
    pub const fn bytes(self) -> [u8; 3] {
        self.0
    }

    /// Tests `mask` inside `byte_index` (`0..3`). Returns `false` if `byte_index >= 3`.
    #[must_use]
    pub const fn has_bit(self, byte_index: usize, mask: u8) -> bool {
        byte_index < 3 && (self.0[byte_index] & mask != 0)
    }

    /// Sets or clears `mask` inside `byte_index` (`0..3`), preserving all other bits.
    #[must_use]
    pub const fn with_bit(mut self, byte_index: usize, mask: u8, enabled: bool) -> Self {
        if byte_index < 3 {
            if enabled {
                self.0[byte_index] |= mask;
            } else {
                self.0[byte_index] &= !mask;
            }
        }
        self
    }

    /// Whether consumer / multimedia key reports (`0x03`) are enabled.
    #[must_use]
    pub const fn consumer_keys(self) -> bool {
        self.has_bit(0, Self::CONSUMER_KEYS)
    }

    /// Returns a copy with [`Self::CONSUMER_KEYS`] set or cleared.
    #[must_use]
    pub const fn with_consumer_keys(self, enabled: bool) -> Self {
        self.with_bit(0, Self::CONSUMER_KEYS, enabled)
    }

    /// Mutates [`Self::CONSUMER_KEYS`] in place.
    pub fn set_consumer_keys(&mut self, enabled: bool) {
        *self = self.with_consumer_keys(enabled);
    }

    /// Whether extra mouse button reports (`0x02` / `0x06` / `0x49`) are enabled.
    #[must_use]
    pub const fn extra_mouse_buttons(self) -> bool {
        self.has_bit(0, Self::EXTRA_MOUSE_BUTTONS)
    }

    /// Returns a copy with [`Self::EXTRA_MOUSE_BUTTONS`] set or cleared.
    #[must_use]
    pub const fn with_extra_mouse_buttons(self, enabled: bool) -> Self {
        self.with_bit(0, Self::EXTRA_MOUSE_BUTTONS, enabled)
    }

    /// Mutates [`Self::EXTRA_MOUSE_BUTTONS`] in place.
    pub fn set_extra_mouse_buttons(&mut self, enabled: bool) {
        *self = self.with_extra_mouse_buttons(enabled);
    }

    /// Whether battery status notifications are enabled.
    #[must_use]
    pub const fn battery_status(self) -> bool {
        self.has_bit(0, Self::BATTERY_STATUS)
    }

    /// Returns a copy with [`Self::BATTERY_STATUS`] set or cleared.
    #[must_use]
    pub const fn with_battery_status(self, enabled: bool) -> Self {
        self.with_bit(0, Self::BATTERY_STATUS, enabled)
    }

    /// Mutates [`Self::BATTERY_STATUS`] in place.
    pub fn set_battery_status(&mut self, enabled: bool) {
        *self = self.with_battery_status(enabled);
    }

    /// Whether vertical high-resolution wheel reports are enabled.
    #[must_use]
    pub const fn vertical_high_res(self) -> bool {
        self.has_bit(0, Self::VERTICAL_HIGH_RES)
    }

    /// Returns a copy with [`Self::VERTICAL_HIGH_RES`] set or cleared.
    #[must_use]
    pub const fn with_vertical_high_res(self, enabled: bool) -> Self {
        self.with_bit(0, Self::VERTICAL_HIGH_RES, enabled)
    }

    /// Mutates [`Self::VERTICAL_HIGH_RES`] in place.
    pub fn set_vertical_high_res(&mut self, enabled: bool) {
        *self = self.with_vertical_high_res(enabled);
    }

    /// Whether keyboard F-key notifications (`0x04`) are enabled.
    #[must_use]
    pub const fn f_keys(self) -> bool {
        self.has_bit(0, Self::F_KEYS)
    }

    /// Returns a copy with [`Self::F_KEYS`] set or cleared.
    #[must_use]
    pub const fn with_f_keys(self, enabled: bool) -> Self {
        self.with_bit(0, Self::F_KEYS, enabled)
    }

    /// Mutates [`Self::F_KEYS`] in place.
    pub fn set_f_keys(&mut self, enabled: bool) {
        *self = self.with_f_keys(enabled);
    }

    /// Whether 3D scroll notifications are enabled.
    #[must_use]
    pub const fn scroll_3d(self) -> bool {
        self.has_bit(0, Self::SCROLL_3D)
    }

    /// Returns a copy with [`Self::SCROLL_3D`] set or cleared.
    #[must_use]
    pub const fn with_scroll_3d(self, enabled: bool) -> Self {
        self.with_bit(0, Self::SCROLL_3D, enabled)
    }

    /// Mutates [`Self::SCROLL_3D`] in place.
    pub fn set_scroll_3d(&mut self, enabled: bool) {
        *self = self.with_scroll_3d(enabled);
    }

    /// Whether wireless link notifications are enabled.
    #[must_use]
    pub const fn wireless(self) -> bool {
        self.has_bit(1, Self::WIRELESS)
    }

    /// Returns a copy with [`Self::WIRELESS`] set or cleared.
    #[must_use]
    pub const fn with_wireless(self, enabled: bool) -> Self {
        self.with_bit(1, Self::WIRELESS, enabled)
    }

    /// Mutates [`Self::WIRELESS`] in place.
    pub fn set_wireless(&mut self, enabled: bool) {
        *self = self.with_wireless(enabled);
    }

    /// Whether the software-present flag is set.
    #[must_use]
    pub const fn software_present(self) -> bool {
        self.has_bit(1, Self::SOFTWARE_PRESENT)
    }

    /// Returns a copy with [`Self::SOFTWARE_PRESENT`] set or cleared.
    #[must_use]
    pub const fn with_software_present(self, enabled: bool) -> Self {
        self.with_bit(1, Self::SOFTWARE_PRESENT, enabled)
    }

    /// Mutates [`Self::SOFTWARE_PRESENT`] in place.
    pub fn set_software_present(&mut self, enabled: bool) {
        *self = self.with_software_present(enabled);
    }
}

impl From<[u8; 3]> for ReportFlags {
    fn from(bytes: [u8; 3]) -> Self {
        Self(bytes)
    }
}

impl From<ReportFlags> for [u8; 3] {
    fn from(flags: ReportFlags) -> Self {
        flags.0
    }
}

/// Three-byte bitfield stored in HID++ 1.0 register `0x01` (`ENABLE_INDIVIDUAL_FEATURES`).
///
/// All typed modifiers preserve untouched bits across all three bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct IndividualFeatureFlags(
    /// Raw three-byte register payload.
    pub [u8; 3],
);

impl IndividualFeatureFlags {
    /// Byte `0`: special buttons diversion.
    pub const SPECIAL_BUTTONS: u8 = 0x02;
    /// Byte `0`: enhanced keyboard key usage reporting.
    pub const ENHANCED_KEY_USAGE: u8 = 0x04;
    /// Byte `0`: fast-forward / rewind media reporting.
    pub const FAST_FORWARD_REWIND: u8 = 0x08;
    /// Byte `0`: firmware scroll acceleration.
    pub const SCROLL_ACCEL: u8 = 0x40;

    /// Byte `1`: left/right primary mouse button swap.
    pub const BUTTONS_SWAP: u8 = 0x01;

    /// Byte `2`: inhibit lock-key sound.
    pub const INHIBIT_LOCK_KEY_SOUND: u8 = 0x01;
    /// Byte `2`: high-resolution scroll wheel mode.
    pub const HIGH_RES_WHEEL: u8 = 0x40;

    /// Wraps raw three-byte register data.
    #[must_use]
    pub const fn new(bytes: [u8; 3]) -> Self {
        Self(bytes)
    }

    /// Returns the raw three-byte register value.
    #[must_use]
    pub const fn bytes(self) -> [u8; 3] {
        self.0
    }

    /// Tests `mask` inside `byte_index` (`0..3`). Returns `false` if `byte_index >= 3`.
    #[must_use]
    pub const fn has_bit(self, byte_index: usize, mask: u8) -> bool {
        byte_index < 3 && (self.0[byte_index] & mask != 0)
    }

    /// Sets or clears `mask` inside `byte_index` (`0..3`), preserving all other bits.
    #[must_use]
    pub const fn with_bit(mut self, byte_index: usize, mask: u8, enabled: bool) -> Self {
        if byte_index < 3 {
            if enabled {
                self.0[byte_index] |= mask;
            } else {
                self.0[byte_index] &= !mask;
            }
        }
        self
    }

    /// Whether special buttons diversion is enabled.
    #[must_use]
    pub const fn special_buttons(self) -> bool {
        self.has_bit(0, Self::SPECIAL_BUTTONS)
    }

    /// Returns a copy with [`Self::SPECIAL_BUTTONS`] set or cleared.
    #[must_use]
    pub const fn with_special_buttons(self, enabled: bool) -> Self {
        self.with_bit(0, Self::SPECIAL_BUTTONS, enabled)
    }

    /// Mutates [`Self::SPECIAL_BUTTONS`] in place.
    pub fn set_special_buttons(&mut self, enabled: bool) {
        *self = self.with_special_buttons(enabled);
    }

    /// Whether enhanced keyboard key usage reporting is enabled.
    #[must_use]
    pub const fn enhanced_key_usage(self) -> bool {
        self.has_bit(0, Self::ENHANCED_KEY_USAGE)
    }

    /// Returns a copy with [`Self::ENHANCED_KEY_USAGE`] set or cleared.
    #[must_use]
    pub const fn with_enhanced_key_usage(self, enabled: bool) -> Self {
        self.with_bit(0, Self::ENHANCED_KEY_USAGE, enabled)
    }

    /// Mutates [`Self::ENHANCED_KEY_USAGE`] in place.
    pub fn set_enhanced_key_usage(&mut self, enabled: bool) {
        *self = self.with_enhanced_key_usage(enabled);
    }

    /// Whether fast-forward / rewind reporting is enabled.
    #[must_use]
    pub const fn fast_forward_rewind(self) -> bool {
        self.has_bit(0, Self::FAST_FORWARD_REWIND)
    }

    /// Returns a copy with [`Self::FAST_FORWARD_REWIND`] set or cleared.
    #[must_use]
    pub const fn with_fast_forward_rewind(self, enabled: bool) -> Self {
        self.with_bit(0, Self::FAST_FORWARD_REWIND, enabled)
    }

    /// Mutates [`Self::FAST_FORWARD_REWIND`] in place.
    pub fn set_fast_forward_rewind(&mut self, enabled: bool) {
        *self = self.with_fast_forward_rewind(enabled);
    }

    /// Whether firmware scroll acceleration is enabled.
    #[must_use]
    pub const fn scroll_accel(self) -> bool {
        self.has_bit(0, Self::SCROLL_ACCEL)
    }

    /// Returns a copy with [`Self::SCROLL_ACCEL`] set or cleared.
    #[must_use]
    pub const fn with_scroll_accel(self, enabled: bool) -> Self {
        self.with_bit(0, Self::SCROLL_ACCEL, enabled)
    }

    /// Mutates [`Self::SCROLL_ACCEL`] in place.
    pub fn set_scroll_accel(&mut self, enabled: bool) {
        *self = self.with_scroll_accel(enabled);
    }

    /// Whether left and right primary mouse buttons are swapped.
    #[must_use]
    pub const fn buttons_swap(self) -> bool {
        self.has_bit(1, Self::BUTTONS_SWAP)
    }

    /// Returns a copy with [`Self::BUTTONS_SWAP`] set or cleared.
    #[must_use]
    pub const fn with_buttons_swap(self, enabled: bool) -> Self {
        self.with_bit(1, Self::BUTTONS_SWAP, enabled)
    }

    /// Mutates [`Self::BUTTONS_SWAP`] in place.
    pub fn set_buttons_swap(&mut self, enabled: bool) {
        *self = self.with_buttons_swap(enabled);
    }

    /// Whether lock-key sound inhibition is enabled.
    #[must_use]
    pub const fn inhibit_lock_key_sound(self) -> bool {
        self.has_bit(2, Self::INHIBIT_LOCK_KEY_SOUND)
    }

    /// Returns a copy with [`Self::INHIBIT_LOCK_KEY_SOUND`] set or cleared.
    #[must_use]
    pub const fn with_inhibit_lock_key_sound(self, enabled: bool) -> Self {
        self.with_bit(2, Self::INHIBIT_LOCK_KEY_SOUND, enabled)
    }

    /// Mutates [`Self::INHIBIT_LOCK_KEY_SOUND`] in place.
    pub fn set_inhibit_lock_key_sound(&mut self, enabled: bool) {
        *self = self.with_inhibit_lock_key_sound(enabled);
    }

    /// Whether high-resolution wheel reporting is enabled.
    #[must_use]
    pub const fn high_res_wheel(self) -> bool {
        self.has_bit(2, Self::HIGH_RES_WHEEL)
    }

    /// Returns a copy with [`Self::HIGH_RES_WHEEL`] set or cleared.
    #[must_use]
    pub const fn with_high_res_wheel(self, enabled: bool) -> Self {
        self.with_bit(2, Self::HIGH_RES_WHEEL, enabled)
    }

    /// Mutates [`Self::HIGH_RES_WHEEL`] in place.
    pub fn set_high_res_wheel(&mut self, enabled: bool) {
        *self = self.with_high_res_wheel(enabled);
    }
}

impl From<[u8; 3]> for IndividualFeatureFlags {
    fn from(bytes: [u8; 3]) -> Self {
        Self(bytes)
    }
}

impl From<IndividualFeatureFlags> for [u8; 3] {
    fn from(flags: IndividualFeatureFlags) -> Self {
        flags.0
    }
}

/// Probes whether `device_index` implements short HID++ 1.0 `register`.
///
/// Returns `Ok(false)` only on [`ErrorType::InvalidAddress`]. Transient errors
/// (such as [`ErrorType::ResourceError`] while a wireless peripheral is asleep)
/// are propagated.
pub async fn is_register_implemented(
    chan: &HidppChannel,
    device_index: u8,
    register: u8,
) -> Result<bool, Hidpp10Error> {
    match chan.read_register(device_index, register, [0; 3]).await {
        Ok(_) => Ok(true),
        Err(Hidpp10Error::RegisterAccess(ErrorType::InvalidAddress)) => Ok(false),
        Err(error) => Err(error),
    }
}

/// Reads register `0x00` (`ENABLE_REPORTS`) from `device_index`.
pub async fn read_report_flags(
    chan: &HidppChannel,
    device_index: u8,
) -> Result<ReportFlags, Hidpp10Error> {
    chan.read_register(device_index, REGISTER_ENABLE_REPORTS, [0; 3])
        .await
        .map(ReportFlags)
}

/// Writes `flags` to register `0x00` (`ENABLE_REPORTS`) on `device_index`.
pub async fn write_report_flags(
    chan: &HidppChannel,
    device_index: u8,
    flags: ReportFlags,
) -> Result<(), Hidpp10Error> {
    chan.write_register(device_index, REGISTER_ENABLE_REPORTS, flags.0)
        .await
}

/// Performs a read-modify-write update on register `0x00` (`ENABLE_REPORTS`),
/// returning `(previous, applied)`.
pub async fn update_report_flags(
    chan: &HidppChannel,
    device_index: u8,
    update: impl FnOnce(ReportFlags) -> ReportFlags,
) -> Result<(ReportFlags, ReportFlags), Hidpp10Error> {
    let previous = read_report_flags(chan, device_index).await?;
    let applied = update(previous);
    write_report_flags(chan, device_index, applied).await?;
    Ok((previous, applied))
}

/// Reads register `0x01` (`ENABLE_INDIVIDUAL_FEATURES`) from `device_index`.
pub async fn read_feature_flags(
    chan: &HidppChannel,
    device_index: u8,
) -> Result<IndividualFeatureFlags, Hidpp10Error> {
    chan.read_register(device_index, REGISTER_ENABLE_FEATURES, [0; 3])
        .await
        .map(IndividualFeatureFlags)
}

/// Writes `flags` to register `0x01` (`ENABLE_INDIVIDUAL_FEATURES`) on `device_index`.
pub async fn write_feature_flags(
    chan: &HidppChannel,
    device_index: u8,
    flags: IndividualFeatureFlags,
) -> Result<(), Hidpp10Error> {
    chan.write_register(device_index, REGISTER_ENABLE_FEATURES, flags.0)
        .await
}

/// Performs a read-modify-write update on register `0x01` (`ENABLE_INDIVIDUAL_FEATURES`),
/// returning `(previous, applied)`.
pub async fn update_feature_flags(
    chan: &HidppChannel,
    device_index: u8,
    update: impl FnOnce(IndividualFeatureFlags) -> IndividualFeatureFlags,
) -> Result<(IndividualFeatureFlags, IndividualFeatureFlags), Hidpp10Error> {
    let previous = read_feature_flags(chan, device_index).await?;
    let applied = update(previous);
    write_feature_flags(chan, device_index, applied).await?;
    Ok((previous, applied))
}

/// Unsolicited HID++ 1.0 input notification decoded from a short or long report.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub enum Hidpp10Notification {
    /// Consumer / multimedia key report (`sub_id` `0x03`).
    ConsumerKeys {
        /// Up to two simultaneous 16-bit little-endian HID Consumer Page usages.
        usages: [u16; 2],
        /// Leading four payload bytes `[p0, p1, p2, p3]`.
        raw: [u8; 4],
    },
    /// Diverted keyboard F-keys / hotkeys bitmask (`sub_id` `0x04`).
    FKeys {
        /// Little-endian 32-bit key bitmask from `[p0, p1, p2, p3]`.
        mask: u32,
        /// Leading four payload bytes `[p0, p1, p2, p3]`.
        raw: [u8; 4],
    },
    /// Extra mouse buttons bitmask (`sub_id` `0x02`, `0x06`, or `0x49`) covering
    /// thumb, zoom, tilt, back, and forward buttons.
    ExtraMouseButtons {
        /// Notification `sub_id` (`0x02`, `0x06`, or `0x49`).
        sub_id: u8,
        /// Two-byte button bitmask `[b0, b1]`.
        buttons: [u8; 2],
        /// Leading four payload bytes `[p0, p1, p2, p3]`.
        raw: [u8; 4],
    },
}

impl Hidpp10Notification {
    /// Returns the 16-bit little-endian button mask when this is [`Self::ExtraMouseButtons`].
    #[must_use]
    pub const fn extra_button_mask(self) -> Option<u16> {
        match self {
            Self::ExtraMouseButtons { buttons, .. } => Some(u16::from_le_bytes(buttons)),
            Self::ConsumerKeys { .. } | Self::FKeys { .. } => None,
        }
    }
}

/// Pure packet decoder for HID++ 1.0 unsolicited peripheral notifications.
///
/// Returns `None` if `msg` is addressed to a different device index or carries
/// a non-notification `sub_id` (such as RAP register replies `0x80..=0x8f`).
#[must_use]
pub fn decode_hidpp10_notification(
    msg: &HidppMessage,
    expected_device_index: u8,
) -> Option<Hidpp10Notification> {
    let v10 = Message::from(*msg);
    let header = v10.header();
    if header.device_index != expected_device_index {
        return None;
    }

    let payload = v10.extend_payload();
    let raw = [payload[0], payload[1], payload[2], payload[3]];

    match header.sub_id {
        0x03 => Some(Hidpp10Notification::ConsumerKeys {
            usages: [
                u16::from_le_bytes([raw[0], raw[1]]),
                u16::from_le_bytes([raw[2], raw[3]]),
            ],
            raw,
        }),
        0x04 => Some(Hidpp10Notification::FKeys {
            mask: u32::from_le_bytes(raw),
            raw,
        }),
        sub_id @ (0x02 | 0x06 | 0x49) => Some(Hidpp10Notification::ExtraMouseButtons {
            sub_id,
            buttons: [raw[0], raw[1]],
            raw,
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::{
        Hidpp10Notification, IndividualFeatureFlags, REGISTER_ENABLE_FEATURES,
        REGISTER_ENABLE_REPORTS, decode_hidpp10_notification, is_register_implemented,
        update_feature_flags, update_report_flags,
    };
    use crate::{
        channel::{
            HidppMessage,
            mock::{MockRawHidChannel, channel_with_reader},
        },
        protocol::v10::{ErrorType, Hidpp10Error, MessageType},
    };

    fn get_reply(device: u8, address: u8, data: [u8; 3]) -> HidppMessage {
        HidppMessage::Short([
            device,
            MessageType::GetRegister.into(),
            address,
            data[0],
            data[1],
            data[2],
        ])
    }

    fn set_ack(device: u8, address: u8) -> HidppMessage {
        HidppMessage::Short([device, MessageType::SetRegister.into(), address, 0, 0, 0])
    }

    fn get_error(device: u8, address: u8, error: ErrorType) -> HidppMessage {
        HidppMessage::Short([
            device,
            MessageType::Error.into(),
            MessageType::GetRegister.into(),
            address,
            error.into(),
            0x00,
        ])
    }

    #[test]
    fn report_and_feature_flags_preserve_untouched_bits_across_rmw() {
        futures::executor::block_on(async {
            let (raw, handle) = MockRawHidChannel::new();
            let channel = Arc::new(channel_with_reader(raw).await);

            handle.queue_response(get_error(1, REGISTER_ENABLE_FEATURES, ErrorType::InvalidAddress));
            let Ok(present) =
                is_register_implemented(&channel, 1, REGISTER_ENABLE_FEATURES).await
            else {
                panic!("is_register_implemented failed");
            };
            assert!(!present);

            handle.queue_response(get_error(1, REGISTER_ENABLE_FEATURES, ErrorType::ResourceError));
            assert!(matches!(
                is_register_implemented(&channel, 1, REGISTER_ENABLE_FEATURES).await,
                Err(Hidpp10Error::RegisterAccess(ErrorType::ResourceError))
            ));

            // Read-modify-write register 0x00 preserving unknown bits 0x04 in byte 0 and 0xaa in byte 2.
            handle.queue_response(get_reply(1, REGISTER_ENABLE_REPORTS, [0x14, 0x01, 0xaa]));
            handle.queue_response(set_ack(1, REGISTER_ENABLE_REPORTS));
            let Ok((prev_rep, next_rep)) = update_report_flags(&channel, 1, |flags| {
                flags
                    .with_extra_mouse_buttons(true)
                    .with_software_present(true)
            })
            .await
            else {
                panic!("update_report_flags failed");
            };
            assert!(prev_rep.battery_status());
            assert!(prev_rep.wireless());
            assert!(!prev_rep.extra_mouse_buttons());
            assert_eq!(next_rep.bytes(), [0x1c, 0x09, 0xaa]);

            // Read-modify-write register 0x01 preserving unknown bits 0x80 in byte 0 and 0x20 in byte 1.
            handle.queue_response(get_reply(1, REGISTER_ENABLE_FEATURES, [0x80, 0x20, 0x01]));
            handle.queue_response(set_ack(1, REGISTER_ENABLE_FEATURES));
            let Ok((prev_feat, next_feat)) = update_feature_flags(&channel, 1, |mut flags| {
                flags.set_special_buttons(true);
                flags.set_buttons_swap(true);
                flags.set_high_res_wheel(true);
                flags
            })
            .await
            else {
                panic!("update_feature_flags failed");
            };
            assert!(prev_feat.inhibit_lock_key_sound());
            assert!(!prev_feat.buttons_swap());
            assert_eq!(
                next_feat,
                IndividualFeatureFlags([0x82, 0x21, 0x41])
            );
        });
    }

    #[test]
    fn decodes_consumer_fkeys_and_extra_mouse_button_notifications() {
        // Consumer key (0x03): Play/Pause 0x00cd.
        let consumer = HidppMessage::Short([2, 0x03, 0xcd, 0x00, 0x00, 0x00]);
        assert_eq!(
            decode_hidpp10_notification(&consumer, 2),
            Some(Hidpp10Notification::ConsumerKeys {
                usages: [0x00cd, 0x0000],
                raw: [0xcd, 0x00, 0x00, 0x00],
            })
        );
        // Wrong device index is ignored.
        assert_eq!(decode_hidpp10_notification(&consumer, 1), None);

        // F-keys (0x04).
        let fkeys = HidppMessage::Short([2, 0x04, 0x05, 0x01, 0x00, 0x00]);
        assert_eq!(
            decode_hidpp10_notification(&fkeys, 2),
            Some(Hidpp10Notification::FKeys {
                mask: 0x0000_0105,
                raw: [0x05, 0x01, 0x00, 0x00],
            })
        );

        // Extra mouse buttons (0x49, 0x06, 0x02) across short and long frames.
        for sub_id in [0x02, 0x06, 0x49] {
            let msg = HidppMessage::Short([1, sub_id, 0x18, 0x02, 0x00, 0x00]);
            let Some(decoded) = decode_hidpp10_notification(&msg, 1) else {
                panic!("expected extra mouse buttons for sub_id {sub_id:#04x}");
            };
            assert_eq!(
                decoded,
                Hidpp10Notification::ExtraMouseButtons {
                    sub_id,
                    buttons: [0x18, 0x02],
                    raw: [0x18, 0x02, 0x00, 0x00],
                }
            );
            assert_eq!(decoded.extra_button_mask(), Some(0x0218));
        }

        let mut long_bytes = [0u8; 19];
        long_bytes[0..4].copy_from_slice(&[1, 0x49, 0x08, 0x01]);
        assert_eq!(
            decode_hidpp10_notification(&HidppMessage::Long(long_bytes), 1),
            Some(Hidpp10Notification::ExtraMouseButtons {
                sub_id: 0x49,
                buttons: [0x08, 0x01],
                raw: [0x08, 0x01, 0x00, 0x00],
            })
        );

        // RAP replies are never notifications.
        let rap = get_reply(1, 0x00, [0, 0, 0]);
        assert_eq!(decode_hidpp10_notification(&rap, 1), None);
    }
}
