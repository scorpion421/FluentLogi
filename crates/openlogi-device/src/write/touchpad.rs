//! Read, configure, and restore factory defaults for HID++ `0x6501 Gestures2`
//! and `0x6100 TouchpadRawXy` Logitech touchpads (`K400 Plus`, `K400 Pro`,
//! `K830`, `T650`, `Casa`).

use std::sync::Arc;

use hidpp::{
    channel::HidppChannel,
    device::Device,
    feature::{
        CreatableFeature as _,
        gestures2::{GestureDescriptor, Gestures2Feature},
        touchpad_raw_xy::TouchpadRawXyFeature,
    },
};
use openlogi_core::hid::{TouchpadConfig, TouchpadGestureSupport, TouchpadState};

use crate::SharedChannel;
use crate::backend::HidBackend;
use crate::channel::route::DeviceRoute;

use super::{HidppOperation, WriteError, classify_hidpp_error, with_route};

/// Read the live `0x6501` / `0x6100` touchpad gesture capabilities and enable
/// flags on `route`.
pub async fn get_touchpad_state(
    backend: &dyn HidBackend,
    route: &DeviceRoute,
) -> Result<TouchpadState, WriteError> {
    let index = route.device_index();
    with_route(backend, route, move |channel| async move {
        get_touchpad_state_on_channel(&channel, index).await
    })
    .await
}

/// Read the live `0x6501` / `0x6100` touchpad gesture capabilities and enable
/// flags on an already-open [`SharedChannel`].
pub async fn get_touchpad_state_on(shared: &SharedChannel) -> Result<TouchpadState, WriteError> {
    get_touchpad_state_on_channel(shared.channel(), shared.device_index()).await
}

/// Apply `config`'s `0x6501` touchpad enable flags (`tap_to_click`,
/// `natural_scroll`, two-finger scroll, `pinch_to_zoom`) on `route` and return
/// the read-back state.
pub async fn set_touchpad_config(
    backend: &dyn HidBackend,
    route: &DeviceRoute,
    config: &TouchpadConfig,
) -> Result<TouchpadState, WriteError> {
    let index = route.device_index();
    let cfg = config.clamped();
    with_route(backend, route, move |channel| async move {
        set_touchpad_config_on_channel(&channel, index, &cfg).await
    })
    .await
}

/// Apply `config`'s `0x6501` touchpad enable flags on an already-open
/// [`SharedChannel`] and return the read-back state.
pub async fn set_touchpad_config_on(
    shared: &SharedChannel,
    config: &TouchpadConfig,
) -> Result<TouchpadState, WriteError> {
    let cfg = config.clamped();
    set_touchpad_config_on_channel(shared.channel(), shared.device_index(), &cfg).await
}

pub(crate) async fn get_touchpad_state_on_channel(
    channel: &Arc<HidppChannel>,
    index: u8,
) -> Result<TouchpadState, WriteError> {
    let device = Device::new(Arc::clone(channel), index)
        .await
        .map_err(|_| WriteError::DeviceUnreachable { index })?;
    let raw_xy = device
        .root()
        .get_feature(TouchpadRawXyFeature::ID)
        .await
        .ok()
        .flatten()
        .is_some();
    let gestures_info = device
        .root()
        .get_feature(Gestures2Feature::ID)
        .await
        .map_err(|e| {
            classify_hidpp_error(e, HidppOperation::ResolveFeature, Gestures2Feature::ID)
        })?;

    let Some(info) = gestures_info else {
        if raw_xy {
            return Ok(TouchpadState {
                support: TouchpadGestureSupport {
                    raw_xy: true,
                    ..Default::default()
                },
                tap_to_click: true,
                natural_scroll: true,
                vertical_scroll: true,
                horizontal_scroll: true,
                pinch_to_zoom: true,
            });
        }
        return Err(WriteError::FeatureUnsupported {
            feature_hex: Gestures2Feature::ID,
        });
    };

    crate::write_guard::assert_writable_feature(Gestures2Feature::ID, Some(info.typ))?;
    let gestures = Gestures2Feature::new(Arc::clone(channel), index, info.index);
    read_touchpad_snapshot(&gestures, raw_xy).await
}

pub(crate) async fn set_touchpad_config_on_channel(
    channel: &Arc<HidppChannel>,
    index: u8,
    config: &TouchpadConfig,
) -> Result<TouchpadState, WriteError> {
    let device = Device::new(Arc::clone(channel), index)
        .await
        .map_err(|_| WriteError::DeviceUnreachable { index })?;
    let raw_xy = device
        .root()
        .get_feature(TouchpadRawXyFeature::ID)
        .await
        .ok()
        .flatten()
        .is_some();
    let info = device
        .root()
        .get_feature(Gestures2Feature::ID)
        .await
        .map_err(|e| classify_hidpp_error(e, HidppOperation::ResolveFeature, Gestures2Feature::ID))?
        .ok_or(WriteError::FeatureUnsupported {
            feature_hex: Gestures2Feature::ID,
        })?;
    crate::write_guard::assert_writable_feature(Gestures2Feature::ID, Some(info.typ))?;
    let gestures = Gestures2Feature::new(Arc::clone(channel), index, info.index);

    let descriptors = gestures
        .descriptors()
        .await
        .map_err(|e| classify_hidpp_error(e, HidppOperation::ReadTouchpad, Gestures2Feature::ID))?;

    for desc in descriptors
        .iter()
        .copied()
        .filter(|d| d.is_touchpad_gesture())
    {
        let Some(enable_idx) = desc.enable_index else {
            continue;
        };
        let desired = if desc.is_tap_to_click() {
            Some(config.tap_to_click)
        } else if desc.is_natural_scroll() {
            Some(config.natural_scroll)
        } else if desc.is_vertical_scroll() {
            Some(config.vertical_scroll)
        } else if desc.is_horizontal_scroll() {
            Some(config.horizontal_scroll)
        } else if desc.is_pinch_to_zoom() {
            Some(config.pinch_to_zoom)
        } else {
            None
        };
        if let Some(target) = desired {
            let current = gestures.gesture_enabled(enable_idx).await.map_err(|e| {
                classify_hidpp_error(e, HidppOperation::ReadTouchpad, Gestures2Feature::ID)
            })?;
            if current != target {
                gestures
                    .set_gesture_enabled(enable_idx, target)
                    .await
                    .map_err(|e| {
                        classify_hidpp_error(e, HidppOperation::WriteTouchpad, Gestures2Feature::ID)
                    })?;
            }
        }
    }

    read_touchpad_snapshot(&gestures, raw_xy).await
}

async fn read_touchpad_snapshot(
    gestures: &Gestures2Feature,
    raw_xy: bool,
) -> Result<TouchpadState, WriteError> {
    let descriptors = gestures
        .descriptors()
        .await
        .map_err(|e| classify_hidpp_error(e, HidppOperation::ReadTouchpad, Gestures2Feature::ID))?;

    let tp_descs: Vec<GestureDescriptor> = descriptors
        .into_iter()
        .filter(|d| d.is_touchpad_gesture())
        .collect();
    if tp_descs.is_empty() && !raw_xy {
        return Err(WriteError::FeatureUnsupported {
            feature_hex: Gestures2Feature::ID,
        });
    }

    let mut support = TouchpadGestureSupport {
        raw_xy,
        ..Default::default()
    };
    let mut tap_to_click = true;
    let mut natural_scroll = true;
    let mut vertical_scroll = true;
    let mut horizontal_scroll = true;
    let mut pinch_to_zoom = true;

    for desc in tp_descs {
        if desc.is_multifinger_divertable() {
            support.multifinger_gestures = true;
        }
        let Some(enable_idx) = desc.enable_index else {
            continue;
        };
        let enabled = gestures.gesture_enabled(enable_idx).await.map_err(|e| {
            classify_hidpp_error(e, HidppOperation::ReadTouchpad, Gestures2Feature::ID)
        })?;
        if desc.is_tap_to_click() {
            support.tap_to_click = true;
            tap_to_click = enabled;
        } else if desc.is_natural_scroll() {
            support.natural_scroll = true;
            natural_scroll = enabled;
        } else if desc.is_vertical_scroll() {
            support.vertical_scroll = true;
            vertical_scroll = enabled;
        } else if desc.is_horizontal_scroll() {
            support.horizontal_scroll = true;
            horizontal_scroll = enabled;
        } else if desc.is_pinch_to_zoom() {
            support.pinch_to_zoom = true;
            pinch_to_zoom = enabled;
        }
    }

    Ok(TouchpadState {
        support,
        tap_to_click,
        natural_scroll,
        vertical_scroll,
        horizontal_scroll,
        pinch_to_zoom,
    })
}

/// Undivert all `0x6501` touchpad gestures (excluding mouse thumbwheel gesture
/// `46`), and optionally restore `default_enabled` on every touchpad gesture
/// during a full hardware factory reset.
pub(crate) async fn restore_touchpad_native_on_channel(
    device: &Device,
    channel: &Arc<HidppChannel>,
    index: u8,
    restore_default_enables: bool,
) -> bool {
    let Ok(Some(info)) = device.root().get_feature(Gestures2Feature::ID).await else {
        return false;
    };
    let gestures = Gestures2Feature::new(Arc::clone(channel), index, info.index);
    let Ok(descriptors) = gestures.descriptors().await else {
        return false;
    };
    let mut changed = false;
    for desc in descriptors.into_iter().filter(|d| d.is_touchpad_gesture()) {
        if let Some(div_idx) = desc.diversion_index
            && gestures.gesture_diverted(div_idx).await.unwrap_or(false)
            && gestures.set_gesture_diverted(div_idx, false).await.is_ok()
        {
            changed = true;
        }
        if restore_default_enables
            && let Some(en_idx) = desc.enable_index
            && let Ok(current) = gestures.gesture_enabled(en_idx).await
            && current != desc.default_enabled
            && gestures
                .set_gesture_enabled(en_idx, desc.default_enabled)
                .await
                .is_ok()
        {
            changed = true;
        }
    }
    changed
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU8, Ordering};

    use hidpp::feature::gestures2::{
        NATURAL_SCROLLING_GESTURE_ID, SWIPE_3_FINGER_HORIZONTAL_GESTURE_ID,
        TAP_1_FINGER_GESTURE_ID, THUMBWHEEL_GESTURE_ID,
    };

    use super::*;
    use crate::channel::scripted::{ScriptedRawHidChannel, scripted_channel};

    const GESTURES2_INDEX: u8 = 0x0b;

    #[tokio::test]
    async fn touchpad_config_toggles_6501_bits_ignores_mouse_gesture46_and_restores_defaults()
    -> Result<(), WriteError> {
        // Bit 0: TAP_1_FINGER (default_enabled = true)
        // Bit 1: NATURAL_SCROLLING (default_enabled = true)
        let enable_bits = Arc::new(AtomicU8::new(0x03));
        // Divert bit 0: SWIPE_3_FINGER_HORIZONTAL, Divert bit 1: THUMBWHEEL(46)
        let divert_bits = Arc::new(AtomicU8::new(0x03));
        let en_c = Arc::clone(&enable_bits);
        let div_c = Arc::clone(&divert_bits);

        let (raw, _handle) = ScriptedRawHidChannel::with_dynamic_responder(move |request| {
            if request.len() < 7 || !matches!(request[0], 0x10 | 0x11) {
                return None;
            }
            let mut payload = [0u8; 16];
            let long = match (request[2], request[3] >> 4) {
                (0x00, 0x01) => {
                    payload[0] = 4;
                    false
                }
                (0x00, 0x00) => {
                    if u16::from_be_bytes([request[4], request[5]]) == Gestures2Feature::ID {
                        payload[0] = GESTURES2_INDEX;
                    }
                    false
                }
                (GESTURES2_INDEX, 0x00) => {
                    // 0x85 = gesture(0x80) + can_enable(0x01) + default_enabled(0x04)
                    payload[0] = 0x85;
                    payload[1] = TAP_1_FINGER_GESTURE_ID;
                    payload[2] = 0x85;
                    payload[3] = NATURAL_SCROLLING_GESTURE_ID;
                    // 0x82 = gesture(0x80) + can_divert(0x02) -> divert_index 0
                    payload[4] = 0x82;
                    payload[5] = SWIPE_3_FINGER_HORIZONTAL_GESTURE_ID;
                    // Mouse thumbwheel 46 -> divert_index 1 (must NOT be touched by touchpad restore!)
                    payload[6] = 0x82;
                    payload[7] = THUMBWHEEL_GESTURE_ID;
                    payload[8] = 0x01; // end
                    true
                }
                (GESTURES2_INDEX, 0x01) => {
                    payload[0] = en_c.load(Ordering::Acquire);
                    false
                }
                (GESTURES2_INDEX, 0x02) => {
                    let mask = request[6];
                    let val = request[7];
                    let cur = en_c.load(Ordering::Acquire);
                    en_c.store((cur & !mask) | (val & mask), Ordering::Release);
                    true
                }
                (GESTURES2_INDEX, 0x03) => {
                    payload[0] = div_c.load(Ordering::Acquire);
                    false
                }
                (GESTURES2_INDEX, 0x04) => {
                    let mask = request[6];
                    let val = request[7];
                    let cur = div_c.load(Ordering::Acquire);
                    div_c.store((cur & !mask) | (val & mask), Ordering::Release);
                    true
                }
                _ => return None,
            };
            let mut response = vec![0u8; if long { 20 } else { 7 }];
            response[0] = if long { 0x11 } else { 0x10 };
            response[1..4].copy_from_slice(&request[1..4]);
            let len = response.len() - 4;
            response[4..].copy_from_slice(&payload[..len]);
            Some(response)
        });

        let channel = scripted_channel(raw).await;
        let state = get_touchpad_state_on_channel(&channel, 0xff).await?;
        assert!(state.support.tap_to_click);
        assert!(state.support.natural_scroll);
        assert!(state.support.multifinger_gestures);
        assert!(state.tap_to_click);
        assert!(state.natural_scroll);

        let desired = TouchpadConfig {
            tap_to_click: false,
            natural_scroll: false,
            ..TouchpadConfig::default()
        };
        let updated = set_touchpad_config_on_channel(&channel, 0xff, &desired).await?;
        assert!(!updated.tap_to_click);
        assert!(!updated.natural_scroll);
        assert_eq!(enable_bits.load(Ordering::Acquire), 0x00);

        let dev = Device::new(Arc::clone(&channel), 0xff).await.unwrap();
        assert!(restore_touchpad_native_on_channel(&dev, &channel, 0xff, true).await);
        // Touchpad enable bits restored to default_enabled (0x03):
        assert_eq!(enable_bits.load(Ordering::Acquire), 0x03);
        // Touchpad divert bit 0 cleared, while mouse thumbwheel 46 divert bit 1 stayed untouched (0x02):
        assert_eq!(divert_bits.load(Ordering::Acquire), 0x02);
        Ok(())
    }
}
