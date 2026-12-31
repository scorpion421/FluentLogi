//! Implements the `Backlight1` feature (ID `0x1981`) used by legacy wireless
//! illuminated keyboards such as the `K800` (`0x406e`) and early `K830` (`0x4032`).

use openlogi_hidpp_derive::Feature;

use crate::{feature::FeatureEndpoint, protocol::v20::Hidpp20Error};

/// Default brightness level count assumed when `getBacklightConfig` leaves the
/// upper nibble of byte 1 zero.
const DEFAULT_BACKLIGHT1_LEVELS: u8 = 4;

/// Configuration reported by [`Backlight1Feature::get_backlight_config`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct Backlight1Config {
    /// Whether keyboard illumination is enabled (`payload[0] & 0x01 != 0`).
    pub enabled: bool,
    /// Full byte 0 from the device, preserved across writes.
    pub raw_byte0: u8,
    /// Active brightness level (`payload[1] & 0x0f`).
    pub level: u8,
    /// Number of discrete brightness levels (`payload[1] >> 4`, or `4` when zero).
    pub nb_levels: u8,
    /// Full byte 1 from the device, preserved across writes.
    pub raw_byte1: u8,
    /// Firmware hands-out timeout byte (`payload[2]`), preserved across writes.
    pub timeout_raw: u8,
}

impl Backlight1Config {
    #[must_use]
    const fn from_payload(payload: [u8; 16]) -> Self {
        let upper = payload[1] >> 4;
        Self {
            enabled: payload[0] & 0x01 != 0,
            raw_byte0: payload[0],
            level: payload[1] & 0x0f,
            nb_levels: if upper > 0 {
                upper
            } else {
                DEFAULT_BACKLIGHT1_LEVELS
            },
            raw_byte1: payload[1],
            timeout_raw: payload[2],
        }
    }
}

/// Implements the `Backlight1` / `0x1981` feature.
#[derive(Clone, Feature)]
#[creatable(id = 0x1981, version = 0)]
pub struct Backlight1Feature {
    /// The endpoint this feature talks to.
    endpoint: FeatureEndpoint,
}

impl Backlight1Feature {
    /// Reads the current `0x1981` backlight configuration (function `0`).
    pub async fn get_backlight_config(&self) -> Result<Backlight1Config, Hidpp20Error> {
        let payload = self.endpoint.call(0, [0; 3]).await?.extend_payload();
        Ok(Backlight1Config::from_payload(payload))
    }

    /// Writes `enabled` and `level` while preserving reserved bits and `timeout_raw`
    /// from `preserve` (function `1`).
    pub async fn set_backlight_config(
        &self,
        enabled: bool,
        level: u8,
        preserve: Backlight1Config,
    ) -> Result<(), Hidpp20Error> {
        let b0 = if enabled {
            preserve.raw_byte0 | 0x01
        } else {
            preserve.raw_byte0 & !0x01
        };
        let b1 = (preserve.raw_byte1 & 0xf0) | (level & 0x0f);
        self.endpoint
            .call(1, [b0, b1, preserve.timeout_raw])
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::{Backlight1Config, Backlight1Feature};
    use crate::{
        channel::mock::{MockRawHidChannel, channel_with_reader},
        feature::CreatableFeature as _,
        nibble::U4,
        protocol::v20::{Message, MessageHeader},
    };

    fn header(device_index: u8, feature_index: u8, function: u8, software: u8) -> MessageHeader {
        MessageHeader {
            device_index,
            feature_index,
            function_id: U4::from_lo(function),
            software_id: U4::from_lo(software),
        }
    }

    #[test]
    fn reads_and_writes_backlight1_preserving_reserved_bits_and_timeout() {
        futures::executor::block_on(async {
            let (raw, handle) = MockRawHidChannel::new();
            let channel = Arc::new(channel_with_reader(raw).await);
            let feature = Backlight1Feature::new(Arc::clone(&channel), 1, 7);

            handle.queue_response(Message::Short(header(1, 7, 0, 1), [0x81, 0x42, 0x1e]).into());
            let Ok(cfg) = feature.get_backlight_config().await else {
                panic!("get_backlight_config failed");
            };
            assert_eq!(
                cfg,
                Backlight1Config {
                    enabled: true,
                    raw_byte0: 0x81,
                    level: 2,
                    nb_levels: 4,
                    raw_byte1: 0x42,
                    timeout_raw: 0x1e,
                }
            );

            handle.queue_response(Message::Short(header(1, 7, 1, 1), [0x80, 0x43, 0x1e]).into());
            let Ok(()) = feature.set_backlight_config(false, 3, cfg).await else {
                panic!("set_backlight_config failed");
            };
            let written = handle.written_reports();
            let Some(last) = written.last() else {
                panic!("expected written report");
            };
            assert_eq!(&last[4..7], &[0x80, 0x43, 0x1e]);
        });
    }
}
