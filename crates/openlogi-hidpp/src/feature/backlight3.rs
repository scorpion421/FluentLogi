//! Implements the `Backlight3` feature (ID `0x1983`).
//!
//! Mirrors Logitech Options `get_backlighting_1983_settings` for keyboards
//! advertising `0x1983` with big-endian timeout fields.

use openlogi_hidpp_derive::Feature;

use crate::{
    feature::{DecodeEvent, EventSource, FeatureEndpoint},
    protocol::v20::Hidpp20Error,
};

/// Implements the `Backlight3` / `0x1983` feature.
#[derive(Feature)]
#[creatable(id = 0x1983, version = 0)]
pub struct Backlight3Feature {
    /// The endpoint this feature talks to.
    endpoint: FeatureEndpoint,

    /// Publishes unsolicited backlight info updates to listeners.
    events: EventSource<Backlight3Event>,
}

/// Configuration reported by [`Backlight3Feature::get_backlight_config`] and written by
/// [`Backlight3Feature::set_backlight_config`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct Backlight3Config {
    /// Whether the backlight system is enabled (`payload[0] & 0x01 != 0`).
    pub enabled: bool,
    /// Enabled option bits (`payload[1]`).
    pub options: u8,
    /// Capability bits reported by the keyboard (`payload[2]`).
    pub supported: u8,
    /// Active backlight mode (`payload[3]`).
    pub mode: u8,
    /// Current manual brightness level (`payload[4]`).
    pub current_level: u8,
    /// Fade-out duration with hands out of proximity, big-endian (`payload[5..=6]`).
    pub duration_hands_out: u16,
    /// Full 16-byte payload from the device, used to preserve trailing durations and reserved bits on write.
    pub raw: [u8; 16],
}

impl Backlight3Config {
    #[must_use]
    const fn from_payload(payload: [u8; 16]) -> Self {
        Self {
            enabled: payload[0] & 0x01 != 0,
            options: payload[1],
            supported: payload[2],
            mode: payload[3],
            current_level: payload[4],
            duration_hands_out: u16::from_be_bytes([payload[5], payload[6]]),
            raw: payload,
        }
    }

    #[must_use]
    const fn to_payload(self) -> [u8; 16] {
        let mut out = self.raw;
        out[0] = if self.enabled {
            self.raw[0] | 0x01
        } else {
            self.raw[0] & !0x01
        };
        out[1] = self.options;
        out[2] = self.supported;
        out[3] = self.mode;
        out[4] = self.current_level;
        let [hi, lo] = self.duration_hands_out.to_be_bytes();
        out[5] = hi;
        out[6] = lo;
        out
    }
}

/// Level and status summary reported by [`Backlight3Feature::get_backlight_info`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct Backlight3Info {
    /// Number of user-selectable brightness levels (`payload[0]`).
    pub nb_levels: u8,
    /// Current brightness level (`payload[1]`).
    pub current_level: u8,
    /// Raw backlight status code (`payload[2]`).
    pub status: u8,
}

impl Backlight3Info {
    #[must_use]
    const fn from_payload(payload: &[u8; 16]) -> Self {
        Self {
            nb_levels: payload[0],
            current_level: payload[1],
            status: payload[2],
        }
    }
}

/// Unsolicited event emitted by [`Backlight3Feature`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub enum Backlight3Event {
    /// Hardware backlight level or status changed on the keyboard (event `0`).
    InfoChanged(Backlight3Info),
}

impl DecodeEvent for Backlight3Event {
    fn decode(sub_id: u8, payload: &[u8; 16]) -> Option<Self> {
        if sub_id != 0 {
            return None;
        }
        Some(Self::InfoChanged(Backlight3Info::from_payload(payload)))
    }
}

impl Backlight3Feature {
    /// Retrieves the current backlight configuration (function `0`).
    pub async fn get_backlight_config(&self) -> Result<Backlight3Config, Hidpp20Error> {
        let payload = self.endpoint.call(0, [0; 3]).await?.extend_payload();
        Ok(Backlight3Config::from_payload(payload))
    }

    /// Writes `config` as a long report while preserving trailing bytes in `config.raw` (function `1`).
    pub async fn set_backlight_config(&self, config: &Backlight3Config) -> Result<(), Hidpp20Error> {
        self.endpoint.call_long(1, config.to_payload()).await?;
        Ok(())
    }

    /// Retrieves general backlight level and status information (function `2`).
    pub async fn get_backlight_info(&self) -> Result<Backlight3Info, Hidpp20Error> {
        let payload = self.endpoint.call(2, [0; 3]).await?.extend_payload();
        Ok(Backlight3Info::from_payload(&payload))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::{Backlight3Config, Backlight3Event, Backlight3Feature, Backlight3Info};
    use crate::{
        channel::mock::{MockRawHidChannel, channel_with_reader},
        feature::{CreatableFeature as _, EmittingFeature as _},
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
    fn reads_and_writes_config_preserving_trailing_bytes() {
        futures::executor::block_on(async {
            let (raw, handle) = MockRawHidChannel::new();
            let channel = Arc::new(channel_with_reader(raw).await);
            let feature = Backlight3Feature::new(Arc::clone(&channel), 1, 9);
            let rx = feature.listen();

            let wire = [
                0x81, 0x04, 0x3b, 0x03, 0x05, 0x00, 0x3c, 0x00, 0x78, 0x01, 0x2c, 0xaa, 0xbb, 0xcc,
                0xdd, 0xee,
            ];
            handle.queue_response(Message::Long(header(1, 9, 0, 1), wire).into());
            let Ok(mut cfg) = feature.get_backlight_config().await else {
                panic!("get_backlight_config failed");
            };
            assert_eq!(
                cfg,
                Backlight3Config {
                    enabled: true,
                    options: 0x04,
                    supported: 0x3b,
                    mode: 0x03,
                    current_level: 0x05,
                    duration_hands_out: 60,
                    raw: wire,
                }
            );

            cfg.enabled = false;
            cfg.current_level = 2;
            cfg.duration_hands_out = 300;
            handle.queue_response(Message::Long(header(1, 9, 1, 1), [0; 16]).into());
            let Ok(()) = feature.set_backlight_config(&cfg).await else {
                panic!("set_backlight_config failed");
            };

            let written = handle.written_reports();
            let Some(last) = written.last() else {
                panic!("no report written");
            };
            assert_eq!(
                &last[4..20],
                &[
                    0x80, 0x04, 0x3b, 0x03, 0x02, 0x01, 0x2c, 0x00, 0x78, 0x01, 0x2c, 0xaa, 0xbb,
                    0xcc, 0xdd, 0xee,
                ]
            );

            handle.queue_response(Message::Short(header(1, 9, 2, 1), [8, 2, 5]).into());
            let Ok(info) = feature.get_backlight_info().await else {
                panic!("get_backlight_info failed");
            };
            assert_eq!(
                info,
                Backlight3Info {
                    nb_levels: 8,
                    current_level: 2,
                    status: 5,
                }
            );

            handle
                .send_incoming(Message::Short(header(1, 9, 0, 0), [8, 4, 5]).into())
                .await;
            let Ok(ev) = rx.recv().await else {
                panic!("expected backlight3 event");
            };
            assert_eq!(
                ev,
                Backlight3Event::InfoChanged(Backlight3Info {
                    nb_levels: 8,
                    current_level: 4,
                    status: 5,
                })
            );
        });
    }
}
