//! Read, configure, and restore factory defaults for HID++ `0x6501 Gestures2`,
//! `0x6010 TouchpadFwItems`, `0x6011 TouchpadSwItems`, `0x6020 TapEnable`,
//! and `0x6100 TouchpadRawXy` Logitech touchpads (`K400`, `K400 Plus`,
//! `K400 Pro`, `K830`, `T650`, `TK820`, `Casa`).

use std::sync::Arc;

use hidpp::{
    channel::HidppChannel,
    device::Device,
    feature::{
        CreatableFeature as _,
        gestures2::{GestureDescriptor, Gestures2Feature},
        touchpad_legacy::{
            TapEnableFeature, TouchpadFwItemsFeature, TouchpadItemFlags, TouchpadItems,
            TouchpadSwItemsFeature,
        },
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

    if let Some(info) = gestures_info {
        crate::write_guard::assert_writable_feature(Gestures2Feature::ID, Some(info.typ))?;
        let gestures = Gestures2Feature::new(Arc::clone(channel), index, info.index);
        if let Some(snapshot) = try_read_6501_snapshot(&gestures, raw_xy).await? {
            return Ok(snapshot);
        }
    }

    if let Some(legacy_state) = read_legacy_touchpad_state(&device, channel, index, raw_xy).await? {
        return Ok(legacy_state);
    }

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
    Err(WriteError::FeatureUnsupported {
        feature_hex: Gestures2Feature::ID,
    })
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
    let gestures_info = device
        .root()
        .get_feature(Gestures2Feature::ID)
        .await
        .map_err(|e| {
            classify_hidpp_error(e, HidppOperation::ResolveFeature, Gestures2Feature::ID)
        })?;

    if let Some(info) = gestures_info {
        crate::write_guard::assert_writable_feature(Gestures2Feature::ID, Some(info.typ))?;
        let gestures = Gestures2Feature::new(Arc::clone(channel), index, info.index);
        let descriptors = gestures.descriptors().await.map_err(|e| {
            classify_hidpp_error(e, HidppOperation::ReadTouchpad, Gestures2Feature::ID)
        })?;
        let tp_descs: Vec<GestureDescriptor> = descriptors
            .into_iter()
            .filter(|d| d.is_touchpad_gesture())
            .collect();
        if !tp_descs.is_empty() {
            apply_6501_touchpad_config(&gestures, &tp_descs, config).await?;
            return read_touchpad_snapshot_from_descs(&gestures, tp_descs, raw_xy).await;
        }
    }

    if let Some(state) =
        write_legacy_touchpad_config(&device, channel, index, config, raw_xy).await?
    {
        return Ok(state);
    }

    Err(WriteError::FeatureUnsupported {
        feature_hex: Gestures2Feature::ID,
    })
}

async fn apply_6501_touchpad_config(
    gestures: &Gestures2Feature,
    tp_descs: &[GestureDescriptor],
    config: &TouchpadConfig,
) -> Result<(), WriteError> {
    for desc in tp_descs.iter().copied() {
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
    Ok(())
}

async fn try_read_6501_snapshot(
    gestures: &Gestures2Feature,
    raw_xy: bool,
) -> Result<Option<TouchpadState>, WriteError> {
    let descriptors = gestures
        .descriptors()
        .await
        .map_err(|e| classify_hidpp_error(e, HidppOperation::ReadTouchpad, Gestures2Feature::ID))?;

    let tp_descs: Vec<GestureDescriptor> = descriptors
        .into_iter()
        .filter(|d| d.is_touchpad_gesture())
        .collect();
    if tp_descs.is_empty() {
        return Ok(None);
    }
    read_touchpad_snapshot_from_descs(gestures, tp_descs, raw_xy)
        .await
        .map(Some)
}

async fn read_touchpad_snapshot_from_descs(
    gestures: &Gestures2Feature,
    tp_descs: Vec<GestureDescriptor>,
    raw_xy: bool,
) -> Result<TouchpadState, WriteError> {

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

fn legacy_item_mask(items: TouchpadItems) -> TouchpadItemFlags {
    if items.supported.is_empty() {
        items.independent
    } else {
        items.supported
    }
}

fn merge_legacy_items_into_state(items: TouchpadItems, state: &mut TouchpadState) {
    let mask = legacy_item_mask(items);
    if mask.contains(TouchpadItemFlags::TAP) {
        state.support.tap_to_click = true;
        state.tap_to_click = items.enabled.contains(TouchpadItemFlags::TAP);
    }
    if mask.contains(TouchpadItemFlags::NATURAL_SCROLL) {
        state.support.natural_scroll = true;
        state.natural_scroll = items.enabled.contains(TouchpadItemFlags::NATURAL_SCROLL);
    }
    if mask.contains(TouchpadItemFlags::VERTICAL_SCROLL) {
        state.support.vertical_scroll = true;
        state.vertical_scroll = items.enabled.contains(TouchpadItemFlags::VERTICAL_SCROLL);
    }
    if mask.contains(TouchpadItemFlags::HORIZONTAL_SCROLL) {
        state.support.horizontal_scroll = true;
        state.horizontal_scroll = items.enabled.contains(TouchpadItemFlags::HORIZONTAL_SCROLL);
    }
    if mask.contains(TouchpadItemFlags::ZOOM) {
        state.support.pinch_to_zoom = true;
        state.pinch_to_zoom = items.enabled.contains(TouchpadItemFlags::ZOOM);
    }
}

fn desired_legacy_items_byte(items: TouchpadItems, config: &TouchpadConfig) -> u8 {
    let mask = legacy_item_mask(items);
    let mut next = items.enabled;
    for (flag, value) in [
        (TouchpadItemFlags::TAP, config.tap_to_click),
        (TouchpadItemFlags::NATURAL_SCROLL, config.natural_scroll),
        (TouchpadItemFlags::VERTICAL_SCROLL, config.vertical_scroll),
        (
            TouchpadItemFlags::HORIZONTAL_SCROLL,
            config.horizontal_scroll,
        ),
        (TouchpadItemFlags::ZOOM, config.pinch_to_zoom),
    ] {
        if mask.contains(flag) {
            next.set(flag, value);
        }
    }
    next.to_byte()
}

async fn read_legacy_touchpad_state(
    device: &Device,
    channel: &Arc<HidppChannel>,
    index: u8,
    raw_xy: bool,
) -> Result<Option<TouchpadState>, WriteError> {
    let mut found = false;
    let mut state = TouchpadState {
        support: TouchpadGestureSupport {
            raw_xy,
            ..Default::default()
        },
        tap_to_click: true,
        natural_scroll: true,
        vertical_scroll: true,
        horizontal_scroll: true,
        pinch_to_zoom: true,
    };

    if let Some(info) = device
        .root()
        .get_feature(TouchpadFwItemsFeature::ID)
        .await
        .map_err(|e| {
            classify_hidpp_error(
                e,
                HidppOperation::ResolveFeature,
                TouchpadFwItemsFeature::ID,
            )
        })?
    {
        crate::write_guard::assert_writable_feature(TouchpadFwItemsFeature::ID, Some(info.typ))?;
        let fw = TouchpadFwItemsFeature::new(Arc::clone(channel), index, info.index);
        let items = fw.get_items().await.map_err(|e| {
            classify_hidpp_error(e, HidppOperation::ReadTouchpad, TouchpadFwItemsFeature::ID)
        })?;
        merge_legacy_items_into_state(items, &mut state);
        found = true;
    }

    if let Some(info) = device
        .root()
        .get_feature(TouchpadSwItemsFeature::ID)
        .await
        .map_err(|e| {
            classify_hidpp_error(
                e,
                HidppOperation::ResolveFeature,
                TouchpadSwItemsFeature::ID,
            )
        })?
    {
        crate::write_guard::assert_writable_feature(TouchpadSwItemsFeature::ID, Some(info.typ))?;
        let sw = TouchpadSwItemsFeature::new(Arc::clone(channel), index, info.index);
        let items = sw.get_items().await.map_err(|e| {
            classify_hidpp_error(e, HidppOperation::ReadTouchpad, TouchpadSwItemsFeature::ID)
        })?;
        merge_legacy_items_into_state(items, &mut state);
        found = true;
    }

    if let Some(info) = device
        .root()
        .get_feature(TapEnableFeature::ID)
        .await
        .map_err(|e| {
            classify_hidpp_error(e, HidppOperation::ResolveFeature, TapEnableFeature::ID)
        })?
    {
        crate::write_guard::assert_writable_feature(TapEnableFeature::ID, Some(info.typ))?;
        let tap = TapEnableFeature::new(Arc::clone(channel), index, info.index);
        state.support.tap_to_click = true;
        state.tap_to_click = tap.get_tap_enabled().await.map_err(|e| {
            classify_hidpp_error(e, HidppOperation::ReadTouchpad, TapEnableFeature::ID)
        })?;
        found = true;
    }

    Ok(found.then_some(state))
}

async fn write_legacy_touchpad_config(
    device: &Device,
    channel: &Arc<HidppChannel>,
    index: u8,
    config: &TouchpadConfig,
    raw_xy: bool,
) -> Result<Option<TouchpadState>, WriteError> {
    let mut found = false;

    if let Some(info) = device
        .root()
        .get_feature(TouchpadFwItemsFeature::ID)
        .await
        .map_err(|e| {
            classify_hidpp_error(
                e,
                HidppOperation::ResolveFeature,
                TouchpadFwItemsFeature::ID,
            )
        })?
    {
        crate::write_guard::assert_writable_feature(TouchpadFwItemsFeature::ID, Some(info.typ))?;
        let fw = TouchpadFwItemsFeature::new(Arc::clone(channel), index, info.index);
        let items = fw.get_items().await.map_err(|e| {
            classify_hidpp_error(e, HidppOperation::ReadTouchpad, TouchpadFwItemsFeature::ID)
        })?;
        let next = desired_legacy_items_byte(items, config);
        if next != items.enabled_byte() {
            fw.set_items(next).await.map_err(|e| {
                classify_hidpp_error(e, HidppOperation::WriteTouchpad, TouchpadFwItemsFeature::ID)
            })?;
        }
        found = true;
    }

    if let Some(info) = device
        .root()
        .get_feature(TouchpadSwItemsFeature::ID)
        .await
        .map_err(|e| {
            classify_hidpp_error(
                e,
                HidppOperation::ResolveFeature,
                TouchpadSwItemsFeature::ID,
            )
        })?
    {
        crate::write_guard::assert_writable_feature(TouchpadSwItemsFeature::ID, Some(info.typ))?;
        let sw = TouchpadSwItemsFeature::new(Arc::clone(channel), index, info.index);
        let items = sw.get_items().await.map_err(|e| {
            classify_hidpp_error(e, HidppOperation::ReadTouchpad, TouchpadSwItemsFeature::ID)
        })?;
        let next = desired_legacy_items_byte(items, config);
        if next != items.enabled_byte() {
            sw.set_items(next).await.map_err(|e| {
                classify_hidpp_error(e, HidppOperation::WriteTouchpad, TouchpadSwItemsFeature::ID)
            })?;
        }
        found = true;
    }

    if let Some(info) = device
        .root()
        .get_feature(TapEnableFeature::ID)
        .await
        .map_err(|e| {
            classify_hidpp_error(e, HidppOperation::ResolveFeature, TapEnableFeature::ID)
        })?
    {
        crate::write_guard::assert_writable_feature(TapEnableFeature::ID, Some(info.typ))?;
        let tap = TapEnableFeature::new(Arc::clone(channel), index, info.index);
        let current = tap.get_tap_enabled().await.map_err(|e| {
            classify_hidpp_error(e, HidppOperation::ReadTouchpad, TapEnableFeature::ID)
        })?;
        if current != config.tap_to_click {
            tap.set_tap_enabled(config.tap_to_click)
                .await
                .map_err(|e| {
                    classify_hidpp_error(e, HidppOperation::WriteTouchpad, TapEnableFeature::ID)
                })?;
        }
        found = true;
    }

    if !found {
        return Ok(None);
    }
    read_legacy_touchpad_state(device, channel, index, raw_xy).await
}

/// Undivert all `0x6501` touchpad gestures (excluding mouse thumbwheel gesture
/// `46`), and optionally restore default enable flags (`0x6501`, `0x6010`,
/// `0x6011`, and `0x6020`) during a full hardware factory reset.
pub(crate) async fn restore_touchpad_native_on_channel(
    device: &Device,
    channel: &Arc<HidppChannel>,
    index: u8,
    restore_default_enables: bool,
) -> bool {
    let mut changed = false;
    if let Ok(Some(info)) = device.root().get_feature(Gestures2Feature::ID).await {
        let gestures = Gestures2Feature::new(Arc::clone(channel), index, info.index);
        if let Ok(descriptors) = gestures.descriptors().await {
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
        }
    }
    if restore_default_enables {
        changed |= restore_legacy_touchpad_defaults(device, channel, index).await;
    }
    changed
}

async fn restore_legacy_touchpad_defaults(
    device: &Device,
    channel: &Arc<HidppChannel>,
    index: u8,
) -> bool {
    let defaults = TouchpadConfig::default();
    let mut changed = false;
    if let Ok(Some(info)) = device.root().get_feature(TouchpadFwItemsFeature::ID).await {
        let fw = TouchpadFwItemsFeature::new(Arc::clone(channel), index, info.index);
        if let Ok(items) = fw.get_items().await {
            let next = desired_legacy_items_byte(items, &defaults);
            if next != items.enabled_byte() && fw.set_items(next).await.is_ok() {
                changed = true;
            }
        }
    }
    if let Ok(Some(info)) = device.root().get_feature(TouchpadSwItemsFeature::ID).await {
        let sw = TouchpadSwItemsFeature::new(Arc::clone(channel), index, info.index);
        if let Ok(items) = sw.get_items().await {
            let next = desired_legacy_items_byte(items, &defaults);
            if next != items.enabled_byte() && sw.set_items(next).await.is_ok() {
                changed = true;
            }
        }
    }
    if let Ok(Some(info)) = device.root().get_feature(TapEnableFeature::ID).await {
        let tap = TapEnableFeature::new(Arc::clone(channel), index, info.index);
        if let Ok(false) = tap.get_tap_enabled().await
            && tap.set_tap_enabled(true).await.is_ok()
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

    #[tokio::test]
    async fn legacy_6010_and_6020_touchpad_fallback_preserves_unknown_bits_and_restores()
    -> Result<(), WriteError> {
        const FW_ITEMS_INDEX: u8 = 0x06;
        const TAP_ENABLE_INDEX: u8 = 0x07;

        // Bit 7 (0x80) is unknown firmware bit; TAP(0x01) | VERTICAL_SCROLL(0x02) | NATURAL(0x10).
        let fw_enabled = Arc::new(AtomicU8::new(0x93));
        let tap_enabled = Arc::new(AtomicU8::new(1));
        let fw_c = Arc::clone(&fw_enabled);
        let tap_c = Arc::clone(&tap_enabled);

        let (raw, _handle) = ScriptedRawHidChannel::with_dynamic_responder(move |req| {
            if req.len() < 7 || req[0] != 0x10 {
                return None;
            }
            let mut payload = [0u8; 3];
            match (req[2], req[3] >> 4) {
                (0x00, 0x01) => payload[0] = 4,
                (0x00, 0x00) => match u16::from_be_bytes([req[4], req[5]]) {
                    TouchpadFwItemsFeature::ID => payload[0] = FW_ITEMS_INDEX,
                    TapEnableFeature::ID => payload[0] = TAP_ENABLE_INDEX,
                    _ => {}
                },
                (FW_ITEMS_INDEX, 0x00) => {
                    payload = [fw_c.load(Ordering::Acquire), 0x37, 0x37];
                }
                (FW_ITEMS_INDEX, 0x01) => {
                    fw_c.store(req[4], Ordering::Release);
                    payload[0] = req[4];
                }
                (TAP_ENABLE_INDEX, 0x00) => payload[0] = tap_c.load(Ordering::Acquire),
                (TAP_ENABLE_INDEX, 0x01) => {
                    tap_c.store(req[4] & 1, Ordering::Release);
                    payload[0] = req[4] & 1;
                }
                _ => return None,
            }
            Some(vec![
                0x10, req[1], req[2], req[3], payload[0], payload[1], payload[2],
            ])
        });
        let channel = scripted_channel(raw).await;

        let initial = get_touchpad_state_on_channel(&channel, 0x01).await?;
        assert!(initial.support.tap_to_click);
        assert!(initial.support.natural_scroll);
        assert!(initial.tap_to_click);
        assert!(initial.natural_scroll);

        let desired = TouchpadConfig {
            tap_to_click: false,
            natural_scroll: false,
            ..TouchpadConfig::default()
        };
        let updated = set_touchpad_config_on_channel(&channel, 0x01, &desired).await?;
        assert!(!updated.tap_to_click);
        assert!(!updated.natural_scroll);
        assert_eq!(fw_enabled.load(Ordering::Acquire) & 0x80, 0x80);
        assert_eq!(tap_enabled.load(Ordering::Acquire), 0);

        let dev = Device::new(Arc::clone(&channel), 0x01).await.unwrap();
        assert!(restore_touchpad_native_on_channel(&dev, &channel, 0x01, true).await);
        assert_eq!(tap_enabled.load(Ordering::Acquire), 1);
        assert_eq!(fw_enabled.load(Ordering::Acquire), 0xb7);
        Ok(())
    }
}
