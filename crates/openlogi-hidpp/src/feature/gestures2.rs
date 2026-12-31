//! HID++ `Gestures2` (feature `0x6501`) descriptor discovery, enable/divert
//! bitmask access, and diverted gesture event decoding.
//!
//! Older MX mice (such as MX Master 2S) expose the horizontal thumb wheel as
//! gesture id `46` under `0x6501`, whereas Logitech touchpads and living-room
//! touchpad keyboards (`K400 Plus`, `K400 Professional`, `K830`, `T650`,
//! `Casa`) expose tap-to-click, two-finger scrolling, natural scrolling (`45`),
//! pinch-to-zoom, and multi-finger swipe descriptors through the same feature.

use std::sync::Arc;

use crate::{
    channel::{HidppChannel, LONG_REPORT_LENGTH},
    feature::{
        CreatableFeature, DecodeEvent, EmittingFeature, EventSource, Feature, FeatureEndpoint,
    },
    protocol::v20::Hidpp20Error,
};

/// Gestures2 gesture id for one-finger tap-to-click.
pub const TAP_1_FINGER_GESTURE_ID: u8 = 1;
/// Gestures2 gesture id for two-finger tap (secondary click).
pub const TAP_2_FINGER_GESTURE_ID: u8 = 2;
/// Gestures2 gesture id for three-finger tap.
pub const TAP_3_FINGER_GESTURE_ID: u8 = 3;
/// Gestures2 gesture id for physical one-finger click.
pub const CLICK_1_FINGER_GESTURE_ID: u8 = 10;
/// Gestures2 gesture id for physical two-finger click.
pub const CLICK_2_FINGER_GESTURE_ID: u8 = 11;
/// Gestures2 gesture id for physical three-finger click.
pub const CLICK_3_FINGER_GESTURE_ID: u8 = 12;
/// Gestures2 gesture id for single-finger edge scroll.
pub const SCROLL_1_FINGER_GESTURE_ID: u8 = 40;
/// Gestures2 gesture id for two-finger horizontal scroll.
pub const SCROLL_2_FINGER_HORIZONTAL_GESTURE_ID: u8 = 42;
/// Gestures2 gesture id for two-finger vertical scroll.
pub const SCROLL_2_FINGER_VERTICAL_GESTURE_ID: u8 = 43;
/// Gestures2 gesture id for stateless two-finger vertical/horizontal scroll.
pub const SCROLL_2_FINGER_STATELESS_GESTURE_ID: u8 = 44;
/// Gestures2 gesture id for natural (content-tracks-finger) scroll direction.
pub const NATURAL_SCROLLING_GESTURE_ID: u8 = 45;
/// Gestures2 gesture id for the horizontal thumb wheel (MX Master 2S).
pub const THUMBWHEEL_GESTURE_ID: u8 = 46;
/// Gestures2 gesture id for three-finger horizontal swipe.
pub const SWIPE_3_FINGER_HORIZONTAL_GESTURE_ID: u8 = 50;
/// Gestures2 gesture id for three-finger vertical swipe.
pub const SWIPE_3_FINGER_VERTICAL_GESTURE_ID: u8 = 51;
/// Gestures2 gesture id for four-finger horizontal swipe.
pub const SWIPE_4_FINGER_HORIZONTAL_GESTURE_ID: u8 = 52;
/// Gestures2 gesture id for four-finger vertical swipe.
pub const SWIPE_4_FINGER_VERTICAL_GESTURE_ID: u8 = 53;
/// Gestures2 gesture id for two-finger pinch zoom-out.
pub const ZOOM_2_FINGER_PINCH_GESTURE_ID: u8 = 60;
/// Gestures2 gesture id for two-finger spread zoom-in.
pub const ZOOM_2_FINGER_SPREAD_GESTURE_ID: u8 = 61;
/// Gestures2 gesture id for stateless two-finger pinch/spread zoom.
pub const ZOOM_2_FINGER_STATELESS_GESTURE_ID: u8 = 63;
/// Gestures2 gesture id for bidirectional two-finger zoom.
pub const ZOOM_2_FINGER_BIDIRECTIONAL_GESTURE_ID: u8 = 84;

/// Maximum descriptor fields accepted before treating a malformed table as an
/// unsupported response. Real device tables are tiny; the bound prevents a
/// broken device from causing an unbounded probe loop.
const MAX_DESCRIPTOR_FIELDS: u16 = 1024;

/// Descriptor metadata needed to divert the legacy thumb wheel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ThumbwheelGesture {
    /// Sequential index among gestures that advertise the divertable bit.
    /// `None` means gesture 46 exists but cannot be diverted.
    pub diversion_index: Option<u16>,
}

/// Parsed `0x6501` gesture entry with its enable and diversion bitmask indices.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GestureDescriptor {
    /// Protocol gesture identifier (`low` byte of the `0x80` gesture header).
    pub gesture_id: u8,
    /// Sequential index in the `getEnabled` / `setEnabled` bitmask when bit 0
    /// (`0x01`) is advertised on the gesture header.
    pub enable_index: Option<u16>,
    /// Sequential index in the `getDiverted` / `setDiverted` bitmask when bit 1
    /// (`0x02`) is advertised on the gesture header.
    pub diversion_index: Option<u16>,
    /// Whether the firmware marks the gesture enabled out of the box (`0x04`).
    pub default_enabled: bool,
}

impl GestureDescriptor {
    /// Whether this descriptor belongs to a touchpad surface gesture rather
    /// than a mouse horizontal thumb wheel (`THUMBWHEEL_GESTURE_ID = 46`).
    #[must_use]
    pub const fn is_touchpad_gesture(self) -> bool {
        matches!(
            self.gesture_id,
            TAP_1_FINGER_GESTURE_ID
                | TAP_2_FINGER_GESTURE_ID
                | TAP_3_FINGER_GESTURE_ID
                | CLICK_1_FINGER_GESTURE_ID
                | CLICK_2_FINGER_GESTURE_ID
                | CLICK_3_FINGER_GESTURE_ID
                | SCROLL_1_FINGER_GESTURE_ID
                | SCROLL_2_FINGER_HORIZONTAL_GESTURE_ID
                | SCROLL_2_FINGER_VERTICAL_GESTURE_ID
                | SCROLL_2_FINGER_STATELESS_GESTURE_ID
                | NATURAL_SCROLLING_GESTURE_ID
                | SWIPE_3_FINGER_HORIZONTAL_GESTURE_ID
                | SWIPE_3_FINGER_VERTICAL_GESTURE_ID
                | SWIPE_4_FINGER_HORIZONTAL_GESTURE_ID
                | SWIPE_4_FINGER_VERTICAL_GESTURE_ID
                | ZOOM_2_FINGER_PINCH_GESTURE_ID
                | ZOOM_2_FINGER_SPREAD_GESTURE_ID
                | ZOOM_2_FINGER_STATELESS_GESTURE_ID
                | ZOOM_2_FINGER_BIDIRECTIONAL_GESTURE_ID
        )
    }

    /// Whether this descriptor controls one- or two-finger tap-to-click.
    #[must_use]
    pub const fn is_tap_to_click(self) -> bool {
        matches!(
            self.gesture_id,
            TAP_1_FINGER_GESTURE_ID | TAP_2_FINGER_GESTURE_ID
        )
    }

    /// Whether this descriptor controls two-finger vertical scrolling.
    #[must_use]
    pub const fn is_vertical_scroll(self) -> bool {
        matches!(
            self.gesture_id,
            SCROLL_2_FINGER_VERTICAL_GESTURE_ID | SCROLL_2_FINGER_STATELESS_GESTURE_ID
        )
    }

    /// Whether this descriptor controls two-finger horizontal scrolling.
    #[must_use]
    pub const fn is_horizontal_scroll(self) -> bool {
        self.gesture_id == SCROLL_2_FINGER_HORIZONTAL_GESTURE_ID
    }

    /// Whether this descriptor controls natural scroll direction (`45`).
    #[must_use]
    pub const fn is_natural_scroll(self) -> bool {
        self.gesture_id == NATURAL_SCROLLING_GESTURE_ID
    }

    /// Whether this descriptor controls two-finger pinch/spread zoom.
    #[must_use]
    pub const fn is_pinch_to_zoom(self) -> bool {
        matches!(
            self.gesture_id,
            ZOOM_2_FINGER_PINCH_GESTURE_ID
                | ZOOM_2_FINGER_SPREAD_GESTURE_ID
                | ZOOM_2_FINGER_STATELESS_GESTURE_ID
                | ZOOM_2_FINGER_BIDIRECTIONAL_GESTURE_ID
        )
    }

    /// Whether this descriptor is a divertable three- or four-finger gesture.
    #[must_use]
    pub const fn is_multifinger_divertable(self) -> bool {
        self.diversion_index.is_some()
            && matches!(
                self.gesture_id,
                TAP_3_FINGER_GESTURE_ID
                    | CLICK_3_FINGER_GESTURE_ID
                    | SWIPE_3_FINGER_HORIZONTAL_GESTURE_ID
                    | SWIPE_3_FINGER_VERTICAL_GESTURE_ID
                    | SWIPE_4_FINGER_HORIZONTAL_GESTURE_ID
                    | SWIPE_4_FINGER_VERTICAL_GESTURE_ID
            )
    }
}

/// Broadcast event emitted by `0x6501` when a diverted gesture triggers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Gestures2Event {
    /// Gesture identifier (`payload[0]`).
    pub gesture_id: u8,
    /// Primary signed 16-bit delta (`payload[1..=2]`), such as horizontal travel or scale.
    pub dx: i16,
    /// Secondary signed 16-bit delta (`payload[3..=4]`), such as vertical travel.
    pub dy: i16,
}

impl DecodeEvent for Gestures2Event {
    fn decode(sub_id: u8, payload: &[u8; LONG_REPORT_LENGTH - 4]) -> Option<Self> {
        if sub_id != 0 || payload[0] == 0 {
            return None;
        }
        Some(Self {
            gesture_id: payload[0],
            dx: i16::from_be_bytes([payload[1], payload[2]]),
            dy: i16::from_be_bytes([payload[3], payload[4]]),
        })
    }

    fn min_payload_len(sub_id: u8) -> usize {
        usize::from(sub_id == 0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PageCursor {
    next_enable_index: u16,
    next_diversion_index: u16,
    reached_end: bool,
}

fn parse_descriptor_page(
    payload: &[u8],
    mut next_enable_index: u16,
    mut next_diversion_index: u16,
    out: &mut Vec<GestureDescriptor>,
) -> PageCursor {
    let (fields, _partial) = payload.as_chunks::<2>();
    for &[high, low] in fields.iter().take(8) {
        if high == 0x00 || high == 0x01 {
            return PageCursor {
                next_enable_index,
                next_diversion_index,
                reached_end: true,
            };
        }
        if high & 0x80 == 0 {
            continue;
        }
        let can_enable = high & 0x01 != 0;
        let can_divert = high & 0x02 != 0;
        let default_enabled = high & 0x04 != 0;
        let enable_index = can_enable.then_some(next_enable_index);
        let diversion_index = can_divert.then_some(next_diversion_index);
        if can_enable {
            next_enable_index = next_enable_index.saturating_add(1);
        }
        if can_divert {
            next_diversion_index = next_diversion_index.saturating_add(1);
        }
        out.push(GestureDescriptor {
            gesture_id: low,
            enable_index,
            diversion_index,
            default_enabled,
        });
    }
    PageCursor {
        next_enable_index,
        next_diversion_index,
        reached_end: false,
    }
}

fn bitmask_address(index: u16) -> Result<(u8, u8), Hidpp20Error> {
    let offset = u8::try_from(index >> 3).map_err(|_| Hidpp20Error::UnsupportedResponse)?;
    let mask = 1u8 << u32::from(index & 7);
    Ok((offset, mask))
}

fn bitmask_write_payload(index: u16, active: bool) -> Result<[u8; 16], Hidpp20Error> {
    let (offset, mask) = bitmask_address(index)?;
    let mut payload = [0u8; 16];
    payload[..4].copy_from_slice(&[offset, 0x01, mask, if active { mask } else { 0 }]);
    Ok(payload)
}

/// Typed accessor for `Gestures2` (`0x6501`) descriptor discovery, enable/divert
/// bitmasks, and diverted gesture notifications.
#[derive(Clone)]
pub struct Gestures2Feature {
    endpoint: FeatureEndpoint,
    events: Arc<EventSource<Gestures2Event>>,
}

impl Feature for Gestures2Feature {}

impl CreatableFeature for Gestures2Feature {
    const ID: u16 = 0x6501;
    const STARTING_VERSION: u8 = 0;

    fn new(chan: Arc<HidppChannel>, device_index: u8, feature_index: u8) -> Self {
        let events = Arc::new(EventSource::attach(&chan, device_index, feature_index));
        let endpoint = FeatureEndpoint::new(chan, device_index, feature_index);
        Self { endpoint, events }
    }
}

impl EmittingFeature<Gestures2Event> for Gestures2Feature {
    fn listen(&self) -> async_channel::Receiver<Gestures2Event> {
        self.events.listen()
    }
}

impl Gestures2Feature {
    /// Walk the full `0x6501` descriptor stream up to the `0x01` end marker.
    pub async fn descriptors(&self) -> Result<Vec<GestureDescriptor>, Hidpp20Error> {
        let mut index = 0u16;
        let mut next_enable_index = 0u16;
        let mut next_diversion_index = 0u16;
        let mut descriptors = Vec::new();
        while index < MAX_DESCRIPTOR_FIELDS {
            let [hi, lo] = index.to_be_bytes();
            let payload = self.endpoint.call(0, [hi, lo, 0]).await?.extend_payload();
            let cursor = parse_descriptor_page(
                &payload,
                next_enable_index,
                next_diversion_index,
                &mut descriptors,
            );
            if cursor.reached_end {
                return Ok(descriptors);
            }
            next_enable_index = cursor.next_enable_index;
            next_diversion_index = cursor.next_diversion_index;
            index = index.saturating_add(8);
        }
        Err(Hidpp20Error::UnsupportedResponse)
    }

    /// Whether the `0x6501` table exposes at least one touchpad surface gesture
    /// (strictly excluding mouse-only thumbwheel gesture `46`).
    pub async fn has_touchpad_gestures(&self) -> Result<bool, Hidpp20Error> {
        Ok(self
            .descriptors()
            .await?
            .into_iter()
            .any(GestureDescriptor::is_touchpad_gesture))
    }

    /// Read whether the gesture at `enable_index` is enabled (Function `1`).
    pub async fn gesture_enabled(&self, enable_index: u16) -> Result<bool, Hidpp20Error> {
        let (offset, mask) = bitmask_address(enable_index)?;
        let payload = self
            .endpoint
            .call(1, [offset, 0x01, mask])
            .await?
            .extend_payload();
        Ok(payload[0] & mask != 0)
    }

    /// Enable or disable the gesture at `enable_index` (Function `2`).
    pub async fn set_gesture_enabled(
        &self,
        enable_index: u16,
        enabled: bool,
    ) -> Result<(), Hidpp20Error> {
        self.endpoint
            .call_long(2, bitmask_write_payload(enable_index, enabled)?)
            .await?;
        Ok(())
    }

    /// Read whether the gesture at `diversion_index` is diverted to software (Function `3`).
    pub async fn gesture_diverted(&self, diversion_index: u16) -> Result<bool, Hidpp20Error> {
        let (offset, mask) = bitmask_address(diversion_index)?;
        let payload = self
            .endpoint
            .call(3, [offset, 0x01, mask])
            .await?
            .extend_payload();
        Ok(payload[0] & mask != 0)
    }

    /// Divert or restore the gesture at `diversion_index` (Function `4`).
    pub async fn set_gesture_diverted(
        &self,
        diversion_index: u16,
        diverted: bool,
    ) -> Result<(), Hidpp20Error> {
        self.endpoint
            .call_long(4, bitmask_write_payload(diversion_index, diverted)?)
            .await?;
        Ok(())
    }

    /// Find gesture id 46 (Thumbwheel) and its diversion index. Merely exposing
    /// `0x6501` is not enough: touchpads and other gesture devices can expose
    /// the feature without a thumb wheel. Stops as soon as gesture 46 is seen
    /// so arming a mouse thumb wheel avoids extra HID++ descriptor round-trips.
    pub async fn thumbwheel(&self) -> Result<Option<ThumbwheelGesture>, Hidpp20Error> {
        let mut index = 0u16;
        let mut next_enable_index = 0u16;
        let mut next_diversion_index = 0u16;
        let mut page_descriptors = Vec::new();
        while index < MAX_DESCRIPTOR_FIELDS {
            let [hi, lo] = index.to_be_bytes();
            let payload = self.endpoint.call(0, [hi, lo, 0]).await?.extend_payload();
            page_descriptors.clear();
            let cursor = parse_descriptor_page(
                &payload,
                next_enable_index,
                next_diversion_index,
                &mut page_descriptors,
            );
            if let Some(desc) = page_descriptors
                .iter()
                .find(|desc| desc.gesture_id == THUMBWHEEL_GESTURE_ID)
            {
                return Ok(Some(ThumbwheelGesture {
                    diversion_index: desc.diversion_index,
                }));
            }
            if cursor.reached_end {
                return Ok(None);
            }
            next_enable_index = cursor.next_enable_index;
            next_diversion_index = cursor.next_diversion_index;
            index = index.saturating_add(8);
        }
        Err(Hidpp20Error::UnsupportedResponse)
    }

    /// Return whether this device's descriptor table contains gesture id 46.
    pub async fn has_thumbwheel(&self) -> Result<bool, Hidpp20Error> {
        Ok(self.thumbwheel().await?.is_some())
    }

    /// Read the current diversion state for gesture id 46. `None` means the
    /// thumb wheel is absent or present but not divertable.
    pub async fn thumbwheel_diverted(&self) -> Result<Option<bool>, Hidpp20Error> {
        let Some(index) = self.thumbwheel().await?.and_then(|g| g.diversion_index) else {
            return Ok(None);
        };
        self.gesture_diverted(index).await.map(Some)
    }

    /// Divert or restore gesture id 46. Returns `false` when the thumb wheel is
    /// absent or not divertable. Function 4 is the `0x40` Gestures2 diversion
    /// write; its four-byte body requires a long HID++ report.
    pub async fn set_thumbwheel_diverted(&self, diverted: bool) -> Result<bool, Hidpp20Error> {
        let Some(index) = self.thumbwheel().await?.and_then(|g| g.diversion_index) else {
            return Ok(false);
        };
        self.set_gesture_diverted(index, diverted).await?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descriptor_page_detects_thumbwheel_touchpad_and_end_marker() {
        let mut payload = [0u8; 16];
        payload[0] = 0x87; // gesture + can_enable + can_divert + default_enabled
        payload[1] = TAP_1_FINGER_GESTURE_ID;
        payload[2] = 0x81; // gesture + can_enable only
        payload[3] = NATURAL_SCROLLING_GESTURE_ID;
        payload[4] = 0x82; // gesture + can_divert only
        payload[5] = THUMBWHEEL_GESTURE_ID;
        payload[6] = 0x01; // end marker

        let mut out = Vec::new();
        let cursor = parse_descriptor_page(&payload, 0, 0, &mut out);
        assert!(cursor.reached_end);
        assert_eq!(out.len(), 3);

        assert_eq!(
            out[0],
            GestureDescriptor {
                gesture_id: TAP_1_FINGER_GESTURE_ID,
                enable_index: Some(0),
                diversion_index: Some(0),
                default_enabled: true,
            }
        );
        assert!(out[0].is_touchpad_gesture());
        assert!(out[0].is_tap_to_click());

        assert_eq!(
            out[1],
            GestureDescriptor {
                gesture_id: NATURAL_SCROLLING_GESTURE_ID,
                enable_index: Some(1),
                diversion_index: None,
                default_enabled: false,
            }
        );
        assert!(out[1].is_touchpad_gesture());
        assert!(out[1].is_natural_scroll());

        assert_eq!(
            out[2],
            GestureDescriptor {
                gesture_id: THUMBWHEEL_GESTURE_ID,
                enable_index: None,
                diversion_index: Some(1),
                default_enabled: false,
            }
        );
        assert!(
            !out[2].is_touchpad_gesture(),
            "MX Master 2S thumbwheel gesture 46 must never classify as a touchpad gesture"
        );
    }

    #[test]
    fn bitmask_write_payload_uses_offset_mask_and_value() {
        let enabled = bitmask_write_payload(9, true).unwrap();
        assert_eq!(&enabled[..4], &[1, 1, 2, 2]);

        let disabled = bitmask_write_payload(9, false).unwrap();
        assert_eq!(&disabled[..4], &[1, 1, 2, 0]);
    }

    #[test]
    fn decodes_diverted_gesture_broadcast_events() {
        let mut payload = [0u8; 16];
        payload[0] = SWIPE_3_FINGER_HORIZONTAL_GESTURE_ID;
        payload[1..3].copy_from_slice(&(-120i16).to_be_bytes());
        payload[3..5].copy_from_slice(&15i16.to_be_bytes());

        let decoded = Gestures2Event::decode(0, &payload).expect("valid gesture event");
        assert_eq!(decoded.gesture_id, SWIPE_3_FINGER_HORIZONTAL_GESTURE_ID);
        assert_eq!(decoded.dx, -120);
        assert_eq!(decoded.dy, 15);
        assert_eq!(Gestures2Event::decode(1, &payload), None);
    }

    #[test]
    fn zero_padded_descriptor_page_terminates_cleanly() {
        let mut payload = [0u8; 16];
        payload[0] = 0x83;
        payload[1] = THUMBWHEEL_GESTURE_ID;
        let mut out = Vec::new();
        let cursor = parse_descriptor_page(&payload, 0, 0, &mut out);
        assert!(cursor.reached_end);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].gesture_id, THUMBWHEEL_GESTURE_ID);
        assert_eq!(out[0].diversion_index, Some(0));
    }
}
