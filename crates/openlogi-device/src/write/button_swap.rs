//! Hardware primary left/right mouse button swap (`0x2005 ButtonSwapCancel`,
//! `0x2001 SwapLeftRightButton`, and HID++ 1.0 register `0x01`).

use std::sync::Arc;

use hidpp::{
    channel::HidppChannel,
    device::{Device, DeviceError},
    feature::{
        CreatableFeature as _,
        button_swap::{ButtonSwapCancelFeature, SwapLeftRightButtonFeature},
    },
    register::notifications::{read_feature_flags, update_feature_flags},
};
use tracing::debug;

use crate::SharedChannel;
use crate::backend::HidBackend;
use crate::channel::route::DeviceRoute;

use super::{
    HidppOperation, WriteError, classify_hidpp_error, classify_hidpp10_error, open_feature,
    with_route,
};

/// Read whether the mouse's left and right primary buttons are swapped in
/// hardware on `route` (`true` = swapped, `false` = standard left primary).
pub async fn get_button_swap(
    backend: &dyn HidBackend,
    route: &DeviceRoute,
) -> Result<bool, WriteError> {
    let index = route.device_index();
    with_route(backend, route, move |channel| async move {
        get_button_swap_on_channel(&channel, index).await
    })
    .await
}

/// Read whether the mouse's left and right primary buttons are swapped in
/// hardware on an already-open [`SharedChannel`].
pub async fn get_button_swap_on(shared: &SharedChannel) -> Result<bool, WriteError> {
    get_button_swap_on_channel(shared.channel(), shared.device_index()).await
}

/// Set whether the mouse's left and right primary buttons are swapped in
/// hardware on `route` and return the confirmed hardware state.
pub async fn set_button_swap(
    backend: &dyn HidBackend,
    route: &DeviceRoute,
    swapped: bool,
) -> Result<bool, WriteError> {
    let index = route.device_index();
    with_route(backend, route, move |channel| async move {
        set_button_swap_on_channel(&channel, index, swapped).await
    })
    .await
}

/// Set whether the mouse's left and right primary buttons are swapped in
/// hardware on an already-open [`SharedChannel`] and return the confirmed state.
pub async fn set_button_swap_on(shared: &SharedChannel, swapped: bool) -> Result<bool, WriteError> {
    set_button_swap_on_channel(shared.channel(), shared.device_index(), swapped).await
}

async fn get_button_swap_on_channel(
    channel: &Arc<HidppChannel>,
    index: u8,
) -> Result<bool, WriteError> {
    match Device::new(Arc::clone(channel), index).await {
        Ok(mut device) => read_hidpp20_button_swap(&mut device).await,
        Err(DeviceError::UnsupportedProtocolVersion) => {
            let flags = read_feature_flags(channel, index).await.map_err(|e| {
                classify_hidpp10_error(
                    e,
                    HidppOperation::ReadButtonSwap,
                    ButtonSwapCancelFeature::ID,
                    index,
                )
            })?;
            Ok(flags.buttons_swap())
        }
        Err(_) => Err(WriteError::DeviceUnreachable { index }),
    }
}

async fn read_hidpp20_button_swap(device: &mut Device) -> Result<bool, WriteError> {
    match open_feature::<ButtonSwapCancelFeature>(device).await {
        Ok(feature) => feature
            .get_swap_info()
            .await
            .map(|info| info.swapped)
            .map_err(|e| {
                classify_hidpp_error(
                    e,
                    HidppOperation::ReadButtonSwap,
                    ButtonSwapCancelFeature::ID,
                )
            }),
        Err(WriteError::FeatureUnsupported { .. }) => {
            match open_feature::<SwapLeftRightButtonFeature>(device).await {
                Ok(feature) => feature.get_swap_enabled().await.map_err(|e| {
                    classify_hidpp_error(
                        e,
                        HidppOperation::ReadButtonSwap,
                        SwapLeftRightButtonFeature::ID,
                    )
                }),
                Err(WriteError::FeatureUnsupported { .. }) => Err(WriteError::FeatureUnsupported {
                    feature_hex: ButtonSwapCancelFeature::ID,
                }),
                Err(other) => Err(other),
            }
        }
        Err(other) => Err(other),
    }
}

async fn set_button_swap_on_channel(
    channel: &Arc<HidppChannel>,
    index: u8,
    swapped: bool,
) -> Result<bool, WriteError> {
    match Device::new(Arc::clone(channel), index).await {
        Ok(mut device) => write_hidpp20_button_swap(&mut device, index, swapped).await,
        Err(DeviceError::UnsupportedProtocolVersion) => {
            let (_, applied) = update_feature_flags(channel, index, |flags| {
                flags.with_buttons_swap(swapped)
            })
            .await
            .map_err(|e| {
                classify_hidpp10_error(
                    e,
                    HidppOperation::WriteButtonSwap,
                    ButtonSwapCancelFeature::ID,
                    index,
                )
            })?;
            let read_back = read_feature_flags(channel, index).await.map_err(|e| {
                classify_hidpp10_error(
                    e,
                    HidppOperation::WriteButtonSwap,
                    ButtonSwapCancelFeature::ID,
                    index,
                )
            })?;
            if applied.buttons_swap() != swapped || read_back.buttons_swap() != swapped {
                return Err(WriteError::UnsupportedResponse {
                    operation: HidppOperation::WriteButtonSwap,
                    feature_hex: ButtonSwapCancelFeature::ID,
                });
            }
            debug!(index, swapped, "wrote HID++ 1.0 button swap register 0x01");
            Ok(swapped)
        }
        Err(_) => Err(WriteError::DeviceUnreachable { index }),
    }
}

async fn write_hidpp20_button_swap(
    device: &mut Device,
    index: u8,
    swapped: bool,
) -> Result<bool, WriteError> {
    match open_feature::<ButtonSwapCancelFeature>(device).await {
        Ok(feature) => {
            let applied = feature.set_swap_enabled(swapped).await.map_err(|e| {
                classify_hidpp_error(
                    e,
                    HidppOperation::WriteButtonSwap,
                    ButtonSwapCancelFeature::ID,
                )
            })?;
            if applied != swapped {
                return Err(WriteError::UnsupportedResponse {
                    operation: HidppOperation::WriteButtonSwap,
                    feature_hex: ButtonSwapCancelFeature::ID,
                });
            }
            debug!(index, swapped, "wrote 0x2005 button swap");
            Ok(applied)
        }
        Err(WriteError::FeatureUnsupported { .. }) => {
            match open_feature::<SwapLeftRightButtonFeature>(device).await {
                Ok(feature) => {
                    let applied = feature.set_swap_enabled(swapped).await.map_err(|e| {
                        classify_hidpp_error(
                            e,
                            HidppOperation::WriteButtonSwap,
                            SwapLeftRightButtonFeature::ID,
                        )
                    })?;
                    if applied != swapped {
                        return Err(WriteError::UnsupportedResponse {
                            operation: HidppOperation::WriteButtonSwap,
                            feature_hex: SwapLeftRightButtonFeature::ID,
                        });
                    }
                    debug!(index, swapped, "wrote 0x2001 button swap");
                    Ok(applied)
                }
                Err(WriteError::FeatureUnsupported { .. }) => Err(WriteError::FeatureUnsupported {
                    feature_hex: ButtonSwapCancelFeature::ID,
                }),
                Err(other) => Err(other),
            }
        }
        Err(other) => Err(other),
    }
}

/// Reset hardware primary button swap (`0x2005` or `0x2001`) back to `false`
/// (standard left primary) during a full hardware factory reset.
pub(super) async fn reset_button_swap_on_device(
    device: &Device,
    channel: &Arc<HidppChannel>,
    index: u8,
) -> bool {
    if let Ok(Some(info)) = device.root().get_feature(ButtonSwapCancelFeature::ID).await {
        let feature = ButtonSwapCancelFeature::new(Arc::clone(channel), index, info.index);
        if feature
            .get_swap_info()
            .await
            .is_ok_and(|state| state.swapped)
        {
            return feature.set_swap_enabled(false).await.is_ok();
        }
        return false;
    }
    if let Ok(Some(info)) = device
        .root()
        .get_feature(SwapLeftRightButtonFeature::ID)
        .await
    {
        let feature = SwapLeftRightButtonFeature::new(Arc::clone(channel), index, info.index);
        if feature.get_swap_enabled().await.unwrap_or(false) {
            return feature.set_swap_enabled(false).await.is_ok();
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;
    use crate::channel::scripted::{ScriptedRawHidChannel, register_error, scripted_channel};

    const SWAP_INDEX: u8 = 0x05;

    async fn test_hidpp20_swap(feature_id: u16) -> Result<(), WriteError> {
        let state = Arc::new(Mutex::new(false));
        let state_c = Arc::clone(&state);
        let (raw, _handle) = ScriptedRawHidChannel::with_dynamic_responder(move |req| {
            if req.len() < 7 || !matches!(req[0], 0x10 | 0x11) {
                return None;
            }
            let mut payload = [0u8; 3];
            match (req[2], req[3] >> 4) {
                (0x00, 0x01) => payload[0] = 4,
                (0x00, 0x00) => {
                    if u16::from_be_bytes([req[4], req[5]]) == feature_id {
                        payload[0] = SWAP_INDEX;
                    }
                }
                (SWAP_INDEX, 0x00) => {
                    payload[0] = u8::from(*state_c.lock().expect("swap lock"));
                    payload[1] = u8::from(feature_id == ButtonSwapCancelFeature::ID);
                }
                (SWAP_INDEX, 0x01) => {
                    let next = req[4] & 0x01 != 0;
                    *state_c.lock().expect("swap lock") = next;
                    payload[0] = u8::from(next);
                }
                _ => return None,
            }
            Some(vec![
                0x10, req[1], req[2], req[3], payload[0], payload[1], payload[2],
            ])
        });
        let shared = SharedChannel::new(
            scripted_channel(raw).await,
            DeviceRoute::Unifying {
                receiver_uid: "DA2699E1".into(),
                slot: 1,
            },
        );

        assert!(!get_button_swap_on(&shared).await?);
        assert!(set_button_swap_on(&shared, true).await?);
        assert!(get_button_swap_on(&shared).await?);
        assert!(!set_button_swap_on(&shared, false).await?);
        assert!(!get_button_swap_on(&shared).await?);
        Ok(())
    }

    #[tokio::test]
    async fn button_swap_supports_2005_and_falls_back_to_2001() -> Result<(), WriteError> {
        test_hidpp20_swap(ButtonSwapCancelFeature::ID).await?;
        test_hidpp20_swap(SwapLeftRightButtonFeature::ID).await?;
        Ok(())
    }

    #[tokio::test]
    async fn button_swap_falls_back_to_hidpp10_register_0x01_preserving_bits()
    -> Result<(), WriteError> {
        let reg01 = Arc::new(Mutex::new([0x82_u8, 0x20, 0x41]));
        let reg_c = Arc::clone(&reg01);
        let (raw, _handle) = ScriptedRawHidChannel::with_dynamic_responder(move |req| {
            if req.len() < 7 || req[0] != 0x10 {
                return None;
            }
            match (req[2], req[3]) {
                // HID++ 2.0 root ping -> HID++ 1.0 InvalidSubId.
                (0x00, _) => Some(register_error(req, 0x01)),
                (0x81, 0x01) => {
                    let cur = *reg_c.lock().expect("reg01");
                    Some(vec![0x10, req[1], 0x81, 0x01, cur[0], cur[1], cur[2]])
                }
                (0x80, 0x01) => {
                    let mut cur = reg_c.lock().expect("reg01");
                    cur.copy_from_slice(&req[4..7]);
                    Some(vec![0x10, req[1], 0x80, 0x01, 0, 0, 0])
                }
                _ => None,
            }
        });
        let shared = SharedChannel::new(
            scripted_channel(raw).await,
            DeviceRoute::Unifying {
                receiver_uid: "DA2699E1".into(),
                slot: 1,
            },
        );

        assert!(!get_button_swap_on(&shared).await?);
        assert!(set_button_swap_on(&shared, true).await?);
        assert!(get_button_swap_on(&shared).await?);
        assert_eq!(*reg01.lock().expect("reg01"), [0x82, 0x21, 0x41]);

        assert!(!set_button_swap_on(&shared, false).await?);
        assert_eq!(*reg01.lock().expect("reg01"), [0x82, 0x20, 0x41]);
        Ok(())
    }
}
