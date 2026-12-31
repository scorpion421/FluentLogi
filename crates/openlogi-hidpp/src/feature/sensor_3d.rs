//! Implements the `Sensor3D` feature (ID `0x1a01`, Logitech `Feature1A013DSensor`).
//!
//! Used by 3D inertial presentation remotes such as the Logitech Spotlight (`0x4065`)
//! to stream volatile 3-axis gyroscope and accelerometer deltas while an air-mouse
//! control is held. Only volatile read and reporting-toggle functions (`0x00` and
//! `0x01`) are exposed; factory calibration and persistent flash/EEPROM functions
//! (`>= 0x02`) are omitted and blocked so non-volatile device state is never modified.

use openlogi_hidpp_derive::Feature;

use crate::{
    feature::{DecodeEvent, EventSource, FeatureEndpoint},
    protocol::v20::{self, Hidpp20Error},
};

/// HID++ 2.0 feature identifier for `Sensor3D` (`Feature1A013DSensor`).
pub const FEATURE_ID: u16 = 0x1a01;

/// Function `0x00`: query sensor capabilities and current volatile reporting state.
pub const FN_GET_REPORTING: u8 = 0x00;

/// Function `0x01`: enable or disable volatile runtime `raw_xyz_report` streaming.
pub const FN_SET_REPORTING: u8 = 0x01;

/// Capability/state bit `0`: volatile reporting active / 3-axis gyroscope available.
const FLAG_REPORTING_OR_GYRO: u8 = 0x01;

/// Capability bit `1`: 3-axis accelerometer available alongside gyroscope data.
const FLAG_HAS_ACCELEROMETER: u8 = 0x02;

/// Returns `true` only for non-volatile-safe `0x1a01` functions (`0x00` query and
/// `0x01` volatile reporting toggle), blocking calibration and EEPROM writes (`>= 0x02`).
#[must_use]
pub const fn is_volatile_safe_function(function_id: u8) -> bool {
    function_id <= FN_SET_REPORTING
}

/// Implements the `Sensor3D` / `0x1a01` feature (`Feature1A013DSensor`).
#[derive(Feature)]
#[creatable(id = 0x1a01, version = 0)]
pub struct Sensor3dFeature {
    /// The endpoint this feature talks to.
    endpoint: FeatureEndpoint,

    /// Publishes unsolicited 3D inertial sensor events to listeners.
    events: EventSource<Sensor3dEvent>,
}

/// Capabilities and volatile reporting state reported by [`Sensor3dFeature::get_capabilities`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct Sensor3dCapabilities {
    /// Whether volatile 3D sensor event reporting is currently enabled (`payload[0] & 0x01 != 0`).
    pub reporting_enabled: bool,
    /// Whether 3-axis gyroscope reporting is advertised (`payload[0]` or `payload[1]` bit `0`).
    pub has_gyroscope: bool,
    /// Whether 3-axis accelerometer reporting is advertised (`payload[0]` or `payload[1]` bit `1`).
    pub has_accelerometer: bool,
    /// Raw primary flags/state byte (`payload[0]`).
    pub raw_flags: u8,
    /// Raw secondary capability/mode byte (`payload[1]`).
    pub raw_mode: u8,
    /// Full 16-byte zero-extended capability payload.
    pub raw: [u8; 16],
}

impl Sensor3dCapabilities {
    /// Decodes a zero-extended 16-byte response payload from function `0x00`.
    #[must_use]
    pub const fn from_payload(payload: [u8; 16]) -> Self {
        let flags = payload[0];
        let mode = payload[1];
        Self {
            reporting_enabled: flags & FLAG_REPORTING_OR_GYRO != 0,
            has_gyroscope: (flags & FLAG_REPORTING_OR_GYRO != 0)
                || (mode & FLAG_REPORTING_OR_GYRO != 0),
            has_accelerometer: (flags & FLAG_HAS_ACCELEROMETER != 0)
                || (mode & FLAG_HAS_ACCELEROMETER != 0),
            raw_flags: flags,
            raw_mode: mode,
            raw: payload,
        }
    }
}

/// Signed 3-axis gyroscope and accelerometer deltas decoded from event `0` (`raw_xyz_report`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct RawXyzReport {
    /// Signed big-endian X-axis gyroscope angular velocity delta.
    pub gx: i16,
    /// Signed big-endian Y-axis gyroscope angular velocity delta.
    pub gy: i16,
    /// Signed big-endian Z-axis gyroscope angular velocity delta.
    pub gz: i16,
    /// Signed big-endian X-axis accelerometer delta (`0` on 6-byte gyro-only reports).
    pub ax: i16,
    /// Signed big-endian Y-axis accelerometer delta (`0` on 6-byte gyro-only reports).
    pub ay: i16,
    /// Signed big-endian Z-axis accelerometer delta (`0` on 6-byte gyro-only reports).
    pub az: i16,
}

impl RawXyzReport {
    /// Minimum payload byte count for a 3-axis signed `i16` gyroscope sample.
    pub const GYRO_PAYLOAD_LEN: usize = 6;

    /// Payload byte count for a full 6-axis signed `i16` gyroscope + accelerometer sample.
    pub const FULL_PAYLOAD_LEN: usize = 12;

    /// Decodes signed big-endian 3-axis gyroscope (and optional 3-axis accelerometer)
    /// deltas from `payload`.
    ///
    /// - Payloads with `>= 12` bytes decode `(gx, gy, gz, ax, ay, az)`.
    /// - Payloads with `6..12` bytes decode `(gx, gy, gz)` and set `ax = ay = az = 0`.
    /// - Payloads shorter than `6` bytes return `None` without panicking.
    #[must_use]
    pub const fn from_bytes(payload: &[u8]) -> Option<Self> {
        if payload.len() >= Self::FULL_PAYLOAD_LEN {
            Some(Self {
                gx: i16::from_be_bytes([payload[0], payload[1]]),
                gy: i16::from_be_bytes([payload[2], payload[3]]),
                gz: i16::from_be_bytes([payload[4], payload[5]]),
                ax: i16::from_be_bytes([payload[6], payload[7]]),
                ay: i16::from_be_bytes([payload[8], payload[9]]),
                az: i16::from_be_bytes([payload[10], payload[11]]),
            })
        } else if payload.len() >= Self::GYRO_PAYLOAD_LEN {
            Some(Self {
                gx: i16::from_be_bytes([payload[0], payload[1]]),
                gy: i16::from_be_bytes([payload[2], payload[3]]),
                gz: i16::from_be_bytes([payload[4], payload[5]]),
                ax: 0,
                ay: 0,
                az: 0,
            })
        } else {
            None
        }
    }
}

/// Unsolicited event emitted by [`Sensor3dFeature`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub enum Sensor3dEvent {
    /// Raw 3-axis gyroscope / accelerometer sample (`raw_xyz_report`, event sub-id `0`).
    RawXyz(RawXyzReport),
    /// Unsolicited event on a non-zero sub-id (`1..=15`).
    Other {
        /// Event sub-id (`1..=15`).
        sub_id: u8,
        /// Full 16-byte zero-extended payload.
        raw: [u8; 16],
    },
}

impl DecodeEvent for Sensor3dEvent {
    fn min_payload_len(sub_id: u8) -> usize {
        if sub_id == 0 {
            RawXyzReport::GYRO_PAYLOAD_LEN
        } else {
            0
        }
    }

    fn decode(sub_id: u8, payload: &[u8; 16]) -> Option<Self> {
        if sub_id == 0 {
            RawXyzReport::from_bytes(payload).map(Self::RawXyz)
        } else {
            Some(Self::Other {
                sub_id,
                raw: *payload,
            })
        }
    }
}

/// Decodes an unsolicited `0x1a01` HID++ message addressed to `(device_index, feature_index)`.
#[must_use]
pub fn decode_event(
    msg: &v20::Message,
    device_index: u8,
    feature_index: u8,
) -> Option<Sensor3dEvent> {
    let header = msg.header();
    if header.device_index != device_index
        || header.feature_index != feature_index
        || header.software_id.to_lo() != 0
    {
        return None;
    }
    Sensor3dEvent::decode_message(msg)
}

impl Sensor3dFeature {
    /// Queries 3D sensor capabilities and current volatile reporting state (function `0`).
    pub async fn get_capabilities(&self) -> Result<Sensor3dCapabilities, Hidpp20Error> {
        debug_assert!(is_volatile_safe_function(FN_GET_REPORTING));
        let payload = self
            .endpoint
            .call(FN_GET_REPORTING, [0; 3])
            .await?
            .extend_payload();
        Ok(Sensor3dCapabilities::from_payload(payload))
    }

    /// Queries whether volatile 3D sensor reporting is currently enabled (function `0`).
    pub async fn get_reporting(&self) -> Result<bool, Hidpp20Error> {
        Ok(self.get_capabilities().await?.reporting_enabled)
    }

    /// Enables or disables volatile 3D sensor `raw_xyz_report` streaming (function `1`).
    ///
    /// This setting lives strictly in volatile device RAM and resets when turned off
    /// or when the device sleeps/disconnects. Calibration and flash-write functions
    /// (`>= 0x02`) are intentionally not exposed.
    pub async fn set_reporting(&self, enabled: bool) -> Result<(), Hidpp20Error> {
        debug_assert!(is_volatile_safe_function(FN_SET_REPORTING));
        self.endpoint
            .call(FN_SET_REPORTING, [u8::from(enabled), 0, 0])
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::{
        FN_GET_REPORTING, FN_SET_REPORTING, RawXyzReport, Sensor3dEvent, Sensor3dFeature,
        decode_event, is_volatile_safe_function,
    };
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
    fn decodes_six_byte_gyro_only_and_twelve_byte_gyro_accel_payloads() {
        // 6-byte gyro-only payload: gx = 258 (0x0102), gy = 772 (0x0304), gz = 1286 (0x0506).
        let gyro_only = [0x01, 0x02, 0x03, 0x04, 0x05, 0x06];
        let Some(gyro_sample) = RawXyzReport::from_bytes(&gyro_only) else {
            panic!("6-byte gyro payload should decode");
        };
        assert_eq!(
            gyro_sample,
            RawXyzReport {
                gx: 0x0102,
                gy: 0x0304,
                gz: 0x0506,
                ax: 0,
                ay: 0,
                az: 0,
            }
        );

        // Intermediate 9-byte payload still decodes gyro cleanly and zeroes incomplete accel.
        let partial_accel = [0x00, 0x2a, 0x00, 0x3b, 0x00, 0x4c, 0x7f, 0xff, 0x12];
        let Some(partial_sample) = RawXyzReport::from_bytes(&partial_accel) else {
            panic!("9-byte payload should decode gyro fields cleanly");
        };
        assert_eq!(
            partial_sample,
            RawXyzReport {
                gx: 0x002a,
                gy: 0x003b,
                gz: 0x004c,
                ax: 0,
                ay: 0,
                az: 0,
            }
        );

        // 12-byte combined gyro + accel payload.
        let full = [
            0x01, 0x10, // gx = 272
            0x02, 0x20, // gy = 544
            0x03, 0x30, // gz = 816
            0x04, 0x40, // ax = 1088
            0x05, 0x50, // ay = 1360
            0x06, 0x60, // az = 1632
        ];
        let Some(combined_sample) = RawXyzReport::from_bytes(&full) else {
            panic!("12-byte gyro+accel payload should decode");
        };
        assert_eq!(
            combined_sample,
            RawXyzReport {
                gx: 272,
                gy: 544,
                gz: 816,
                ax: 1088,
                ay: 1360,
                az: 1632,
            }
        );
    }

    #[test]
    fn decodes_negative_twos_complement_values() {
        let mut payload = [0u8; 16];
        payload[0..2].copy_from_slice(&(-1_i16).to_be_bytes());
        payload[2..4].copy_from_slice(&i16::MIN.to_be_bytes());
        payload[4..6].copy_from_slice(&i16::MAX.to_be_bytes());
        payload[6..8].copy_from_slice(&(-1234_i16).to_be_bytes());
        payload[8..10].copy_from_slice(&(-5678_i16).to_be_bytes());
        payload[10..12].copy_from_slice(&(-9012_i16).to_be_bytes());

        let msg = Message::Long(header(1, 0x0b, 0, 0), payload);
        let Some(Sensor3dEvent::RawXyz(report)) = decode_event(&msg, 1, 0x0b) else {
            panic!("expected negative two's-complement RawXyz event");
        };
        assert_eq!(
            report,
            RawXyzReport {
                gx: -1,
                gy: i16::MIN,
                gz: i16::MAX,
                ax: -1234,
                ay: -5678,
                az: -9012,
            }
        );
    }

    #[test]
    fn rejects_short_payloads_without_panicking() {
        for len in 0..RawXyzReport::GYRO_PAYLOAD_LEN {
            let buf = [0xff; 5];
            assert_eq!(
                RawXyzReport::from_bytes(&buf[..len]),
                None,
                "slice of length {len} must return None"
            );
        }

        // A 3-byte HID++2.0 Short broadcast on sub-id 0 is below min_payload_len (6)
        // and must be dropped rather than zero-padded into a synthetic sample.
        let short_msg = Message::Short(header(1, 0x0b, 0, 0), [0xff, 0xfe, 0xfd]);
        assert_eq!(decode_event(&short_msg, 1, 0x0b), None);

        // Wrong device index, wrong feature index, or non-zero software_id must also return None.
        let valid_long = Message::Long(header(1, 0x0b, 0, 0), [0; 16]);
        assert_eq!(decode_event(&valid_long, 2, 0x0b), None);
        assert_eq!(decode_event(&valid_long, 1, 0x0c), None);
        let reply_msg = Message::Long(header(1, 0x0b, 0, 1), [0; 16]);
        assert_eq!(decode_event(&reply_msg, 1, 0x0b), None);
    }

    #[test]
    fn volatile_function_firewall_blocks_calibration_and_eeprom_writes() {
        assert!(is_volatile_safe_function(FN_GET_REPORTING));
        assert!(is_volatile_safe_function(FN_SET_REPORTING));
        for forbidden_fn in 0x02..=0x0f {
            assert!(
                !is_volatile_safe_function(forbidden_fn),
                "function {forbidden_fn:#04x} must be blocked as non-volatile/calibration"
            );
        }
    }

    #[test]
    fn queries_reporting_writes_set_reporting_bytes_and_emits_events() {
        futures::executor::block_on(async {
            let (raw, handle) = MockRawHidChannel::new();
            let channel = Arc::new(channel_with_reader(raw).await);
            let feature = Sensor3dFeature::new(Arc::clone(&channel), 1, 0x0b);
            let rx = feature.listen();

            handle.queue_response(Message::Short(header(1, 0x0b, 0, 1), [0x01, 0x03, 0x00]).into());
            let Ok(caps) = feature.get_capabilities().await else {
                panic!("get_capabilities failed");
            };
            assert!(caps.reporting_enabled);
            assert!(caps.has_gyroscope);
            assert!(caps.has_accelerometer);
            assert_eq!(caps.raw_flags, 0x01);
            assert_eq!(caps.raw_mode, 0x03);

            handle.queue_response(Message::Short(header(1, 0x0b, 0, 1), [0x00, 0x01, 0x00]).into());
            let Ok(enabled) = feature.get_reporting().await else {
                panic!("get_reporting failed");
            };
            assert!(!enabled);

            // Enable volatile reporting -> function 0x01, payload [0x01, 0x00, 0x00].
            handle.queue_response(Message::Short(header(1, 0x0b, 1, 1), [0x01, 0, 0]).into());
            let Ok(()) = feature.set_reporting(true).await else {
                panic!("set_reporting(true) failed");
            };
            {
                let written = handle.written_reports();
                let Some(last) = written.last() else {
                    panic!("no report written for set_reporting(true)");
                };
                // Byte 0: report ID (0x10), byte 1: dev 0x01, byte 2: feat 0x0b,
                // byte 3: fn 1 << 4 | sw 1 = 0x11, bytes 4..7: [0x01, 0x00, 0x00].
                assert_eq!(last[1], 0x01);
                assert_eq!(last[2], 0x0b);
                assert_eq!(last[3] >> 4, FN_SET_REPORTING);
                assert_eq!(&last[4..7], &[0x01, 0x00, 0x00]);
            }

            // Disable volatile reporting -> function 0x01, payload [0x00, 0x00, 0x00].
            handle.queue_response(Message::Short(header(1, 0x0b, 1, 1), [0x00, 0, 0]).into());
            let Ok(()) = feature.set_reporting(false).await else {
                panic!("set_reporting(false) failed");
            };
            {
                let written = handle.written_reports();
                let Some(last) = written.last() else {
                    panic!("no report written for set_reporting(false)");
                };
                assert_eq!(last[3] >> 4, FN_SET_REPORTING);
                assert_eq!(&last[4..7], &[0x00, 0x00, 0x00]);
            }

            // Short event on sub-id 0 is ignored; valid long event is emitted.
            handle
                .send_incoming(Message::Short(header(1, 0x0b, 0, 0), [0x01, 0x02, 0x03]).into())
                .await;

            let mut ev_payload = [0u8; 16];
            ev_payload[0..2].copy_from_slice(&(-120_i16).to_be_bytes());
            ev_payload[2..4].copy_from_slice(&45_i16.to_be_bytes());
            ev_payload[4..6].copy_from_slice(&(-300_i16).to_be_bytes());
            handle
                .send_incoming(Message::Long(header(1, 0x0b, 0, 0), ev_payload).into())
                .await;

            let Ok(received) = rx.recv().await else {
                panic!("expected Sensor3dEvent from listener");
            };
            assert_eq!(
                received,
                Sensor3dEvent::RawXyz(RawXyzReport {
                    gx: -120,
                    gy: 45,
                    gz: -300,
                    ax: 0,
                    ay: 0,
                    az: 0,
                })
            );
        });
    }
}
