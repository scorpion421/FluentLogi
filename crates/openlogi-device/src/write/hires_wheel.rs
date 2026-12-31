//! HID++ `0x2121 HiResWheel`, `0x2120 HighResolutionScrolling`, and HID++ 1.0
//! (`0x00` / `0x01`) wheel mode reads and writes.

use std::sync::Arc;

use hidpp::{
    channel::HidppChannel,
    device::{Device, DeviceError},
    feature::CreatableFeature,
    feature::high_res_scrolling::{HighResScrollingFeature, HighResScrollingMode},
    feature::hires_wheel::{
        HiResWheelFeature, WheelEventTarget, WheelMode as HidppWheelMode,
        WheelResolution as HidppWheelResolution,
    },
    protocol::v10::{ErrorType as Hidpp10ErrorType, Hidpp10Error},
    register::notifications::{
        read_feature_flags, read_report_flags, update_feature_flags, update_report_flags,
    },
};
pub use openlogi_core::config::ScrollResolution;
pub use openlogi_core::hid::scroll::{ScrollReportingTarget, ScrollWheelMode};
use tracing::debug;

use super::{
    HidppOperation, WriteError, classify_hidpp_error, classify_hidpp10_error, open_feature,
    with_route,
};
use crate::SharedChannel;
use crate::backend::HidBackend;
use crate::channel::route::DeviceRoute;

enum WheelBackend {
    HiRes2121(Arc<HiResWheelFeature>),
    Legacy2120(Arc<HighResScrollingFeature>),
    Hidpp10,
}

async fn open_wheel_backend(
    channel: &Arc<HidppChannel>,
    index: u8,
) -> Result<WheelBackend, WriteError> {
    match Device::new(Arc::clone(channel), index).await {
        Ok(mut device) => match open_feature::<HiResWheelFeature>(&mut device).await {
            Ok(feature) => Ok(WheelBackend::HiRes2121(feature)),
            Err(WriteError::FeatureUnsupported { .. }) => {
                match open_feature::<HighResScrollingFeature>(&mut device).await {
                    Ok(feature) => Ok(WheelBackend::Legacy2120(feature)),
                    Err(WriteError::FeatureUnsupported { .. }) => {
                        Err(WriteError::FeatureUnsupported {
                            feature_hex: HiResWheelFeature::ID,
                        })
                    }
                    Err(other) => Err(other),
                }
            }
            Err(other) => Err(other),
        },
        Err(DeviceError::UnsupportedProtocolVersion) => Ok(WheelBackend::Hidpp10),
        Err(_) => Err(WriteError::DeviceUnreachable { index }),
    }
}

/// Read the current vertical wheel reporting mode.
pub async fn get_scroll_wheel_mode(
    backend: &dyn HidBackend,
    route: &DeviceRoute,
) -> Result<ScrollWheelMode, WriteError> {
    let index = route.device_index();
    with_route(backend, route, move |channel| async move {
        get_scroll_wheel_mode_on_channel(&channel, index).await
    })
    .await
}

/// Read the current wheel mode on an already-open [`SharedChannel`].
pub async fn get_scroll_wheel_mode_on(
    shared: &SharedChannel,
) -> Result<ScrollWheelMode, WriteError> {
    get_scroll_wheel_mode_on_channel(shared.channel(), shared.device_index()).await
}

async fn get_scroll_wheel_mode_on_channel(
    channel: &Arc<HidppChannel>,
    index: u8,
) -> Result<ScrollWheelMode, WriteError> {
    match open_wheel_backend(channel, index).await? {
        WheelBackend::HiRes2121(feature) => read_mode(&feature).await,
        WheelBackend::Legacy2120(feature) => read_2120_mode(&feature).await,
        WheelBackend::Hidpp10 => read_hidpp10_mode(channel, index).await,
    }
}

/// Set only the wheel resolution while preserving the current inversion flag.
/// Reporting is always normalized to native HID.
pub async fn set_scroll_resolution(
    backend: &dyn HidBackend,
    route: &DeviceRoute,
    resolution: ScrollResolution,
) -> Result<ScrollWheelMode, WriteError> {
    let index = route.device_index();
    with_route(backend, route, move |channel| async move {
        change_wheel_mode_on_channel(&channel, index, Some(resolution), None, false).await
    })
    .await
}

/// Set only the wheel resolution on an already-open [`SharedChannel`].
pub async fn set_scroll_resolution_on(
    shared: &SharedChannel,
    resolution: ScrollResolution,
) -> Result<ScrollWheelMode, WriteError> {
    change_wheel_mode_on_channel(
        shared.channel(),
        shared.device_index(),
        Some(resolution),
        None,
        false,
    )
    .await
}

/// Set wheel resolution and native inversion together in one HID++ write.
///
/// This is the agent re-apply path: reading once and writing the complete mode
/// avoids briefly exposing a mixed resolution/inversion state after reconnect.
pub async fn set_scroll_wheel_mode(
    backend: &dyn HidBackend,
    route: &DeviceRoute,
    resolution: ScrollResolution,
    inverted: bool,
) -> Result<ScrollWheelMode, WriteError> {
    let index = route.device_index();
    with_route(backend, route, move |channel| async move {
        change_wheel_mode_on_channel(&channel, index, Some(resolution), Some(inverted), true).await
    })
    .await
}

/// Set wheel resolution and inversion on an already-open [`SharedChannel`].
pub async fn set_scroll_wheel_mode_on(
    shared: &SharedChannel,
    resolution: ScrollResolution,
    inverted: bool,
) -> Result<ScrollWheelMode, WriteError> {
    change_wheel_mode_on_channel(
        shared.channel(),
        shared.device_index(),
        Some(resolution),
        Some(inverted),
        true,
    )
    .await
}

/// Write the device's native vertical-scroll inversion flag while preserving
/// its current resolution. Enabling inversion selects native HID reporting;
/// disabling it preserves the current reporting target so an unrelated
/// host-side consumer does not lose diverted wheel events.
///
/// Returns [`WriteError::FeatureUnsupported`] when the device lacks `0x2121` or
/// reports that native inversion is not supported.
pub async fn set_scroll_inversion(
    backend: &dyn HidBackend,
    route: &DeviceRoute,
    inverted: bool,
) -> Result<(), WriteError> {
    let index = route.device_index();
    with_route(backend, route, move |channel| async move {
        change_wheel_mode_on_channel(&channel, index, None, Some(inverted), true)
            .await
            .map(|_| ())
    })
    .await
}

/// Write scroll inversion on an already-open [`SharedChannel`], with the same
/// reporting-target behavior as [`set_scroll_inversion`].
pub async fn set_scroll_inversion_on(
    shared: &SharedChannel,
    inverted: bool,
) -> Result<(), WriteError> {
    change_wheel_mode_on_channel(
        shared.channel(),
        shared.device_index(),
        None,
        Some(inverted),
        true,
    )
    .await
    .map(|_| ())
}

async fn change_wheel_mode_on_channel(
    channel: &Arc<HidppChannel>,
    index: u8,
    resolution: Option<ScrollResolution>,
    inverted: Option<bool>,
    require_invert_support: bool,
) -> Result<ScrollWheelMode, WriteError> {
    match open_wheel_backend(channel, index).await? {
        WheelBackend::HiRes2121(feature) => {
            change_2121_mode(
                &feature,
                index,
                resolution,
                inverted,
                require_invert_support,
            )
            .await
        }
        WheelBackend::Legacy2120(feature) => {
            change_2120_mode(&feature, index, resolution, inverted).await
        }
        WheelBackend::Hidpp10 => change_hidpp10_mode(channel, index, resolution, inverted).await,
    }
}

async fn change_2121_mode(
    feature: &HiResWheelFeature,
    index: u8,
    resolution: Option<ScrollResolution>,
    inverted: Option<bool>,
    require_invert_support: bool,
) -> Result<ScrollWheelMode, WriteError> {
    if require_invert_support {
        let capabilities = feature.get_wheel_capabilities().await.map_err(|error| {
            classify_hidpp_error(error, HidppOperation::ReadWheelMode, HiResWheelFeature::ID)
        })?;
        if !capabilities.has_invert {
            return Err(WriteError::FeatureUnsupported {
                feature_hex: HiResWheelFeature::ID,
            });
        }
    }

    let device_mode = read_device_mode(feature).await?;
    let current = mode_from_hidpp(device_mode)?;
    let desired = desired_mode(current, resolution, inverted);
    if current == desired {
        debug!(index, ?desired, "wheel mode already set; skipping");
        return Ok(current);
    }

    // Edit the mode the device reported rather than building a new one, so the
    // firmware-owned fields outside resolution/invert/target are written back.
    let mut request = device_mode;
    request.target = target_to_hidpp(desired.target);
    request.resolution = resolution_to_hidpp(desired.resolution);
    request.inverted = desired.inverted;
    let written = feature.set_wheel_mode(request).await.map_err(|error| {
        classify_hidpp_error(error, HidppOperation::WriteWheelMode, HiResWheelFeature::ID)
    })?;
    validate_applied(mode_from_hidpp(written)?, desired)?;

    let read_back = read_mode(feature).await?;
    validate_applied(read_back, desired)?;
    debug!(index, ?read_back, "wheel mode written and verified");
    Ok(read_back)
}

const fn mode_from_2120(state: HighResScrollingMode) -> ScrollWheelMode {
    ScrollWheelMode {
        resolution: if state.high_resolution {
            ScrollResolution::High
        } else {
            ScrollResolution::Low
        },
        inverted: state.inverted,
        target: ScrollReportingTarget::Native,
    }
}

async fn read_2120_mode(feature: &HighResScrollingFeature) -> Result<ScrollWheelMode, WriteError> {
    let state = feature.get_wheel_mode().await.map_err(|error| {
        classify_hidpp_error(
            error,
            HidppOperation::ReadWheelMode,
            HighResScrollingFeature::ID,
        )
    })?;
    Ok(mode_from_2120(state))
}

async fn change_2120_mode(
    feature: &HighResScrollingFeature,
    index: u8,
    resolution: Option<ScrollResolution>,
    inverted: Option<bool>,
) -> Result<ScrollWheelMode, WriteError> {
    if inverted == Some(true) {
        let cap = feature.get_wheel_capability().await.map_err(|error| {
            classify_hidpp_error(
                error,
                HidppOperation::ReadWheelMode,
                HighResScrollingFeature::ID,
            )
        })?;
        if !cap.has_invert {
            return Err(WriteError::FeatureUnsupported {
                feature_hex: HighResScrollingFeature::ID,
            });
        }
    }

    let state = feature.get_wheel_mode().await.map_err(|error| {
        classify_hidpp_error(
            error,
            HidppOperation::ReadWheelMode,
            HighResScrollingFeature::ID,
        )
    })?;
    let current = mode_from_2120(state);
    let desired = ScrollWheelMode {
        resolution: resolution.unwrap_or(current.resolution),
        inverted: inverted.unwrap_or(current.inverted),
        target: ScrollReportingTarget::Native,
    };
    if current == desired {
        return Ok(current);
    }

    let mut request = state;
    request.high_resolution = desired.resolution == ScrollResolution::High;
    request.inverted = desired.inverted;
    let written = feature.set_wheel_mode(request).await.map_err(|error| {
        classify_hidpp_error(
            error,
            HidppOperation::WriteWheelMode,
            HighResScrollingFeature::ID,
        )
    })?;
    let read_back = read_2120_mode(feature).await?;
    if mode_from_2120(written) != desired || read_back != desired {
        return Err(WriteError::UnsupportedResponse {
            operation: HidppOperation::WriteWheelMode,
            feature_hex: HighResScrollingFeature::ID,
        });
    }
    debug!(index, ?read_back, "0x2120 wheel mode written and verified");
    Ok(read_back)
}

async fn read_hidpp10_mode(
    channel: &Arc<HidppChannel>,
    index: u8,
) -> Result<ScrollWheelMode, WriteError> {
    let high = match read_report_flags(channel, index).await {
        Ok(flags) => flags.vertical_high_res(),
        Err(Hidpp10Error::RegisterAccess(Hidpp10ErrorType::InvalidAddress)) => {
            read_feature_flags(channel, index)
                .await
                .map_err(|e| {
                    classify_hidpp10_error(
                        e,
                        HidppOperation::ReadWheelMode,
                        HiResWheelFeature::ID,
                        index,
                    )
                })?
                .high_res_wheel()
        }
        Err(e) => {
            return Err(classify_hidpp10_error(
                e,
                HidppOperation::ReadWheelMode,
                HiResWheelFeature::ID,
                index,
            ));
        }
    };
    Ok(ScrollWheelMode {
        resolution: if high {
            ScrollResolution::High
        } else {
            ScrollResolution::Low
        },
        inverted: false,
        target: ScrollReportingTarget::Native,
    })
}

async fn change_hidpp10_mode(
    channel: &Arc<HidppChannel>,
    index: u8,
    resolution: Option<ScrollResolution>,
    inverted: Option<bool>,
) -> Result<ScrollWheelMode, WriteError> {
    if inverted == Some(true) {
        return Err(WriteError::FeatureUnsupported {
            feature_hex: HiResWheelFeature::ID,
        });
    }
    let current = read_hidpp10_mode(channel, index).await?;
    let target_res = resolution.unwrap_or(current.resolution);
    let desired = ScrollWheelMode {
        resolution: target_res,
        inverted: false,
        target: ScrollReportingTarget::Native,
    };
    if current == desired {
        return Ok(current);
    }

    let high = target_res == ScrollResolution::High;
    update_report_flags(channel, index, |flags| flags.with_vertical_high_res(high))
        .await
        .map_err(|e| {
            classify_hidpp10_error(
                e,
                HidppOperation::WriteWheelMode,
                HiResWheelFeature::ID,
                index,
            )
        })?;
    match update_feature_flags(channel, index, |flags| flags.with_high_res_wheel(high)).await {
        Ok(_)
        | Err(Hidpp10Error::RegisterAccess(
            Hidpp10ErrorType::InvalidAddress
            | Hidpp10ErrorType::InvalidSubId
            | Hidpp10ErrorType::RequestUnavailable,
        )) => {}
        Err(e) => {
            return Err(classify_hidpp10_error(
                e,
                HidppOperation::WriteWheelMode,
                HiResWheelFeature::ID,
                index,
            ));
        }
    }

    let read_back = read_hidpp10_mode(channel, index).await?;
    validate_applied(read_back, desired)?;
    debug!(
        index,
        ?read_back,
        "HID++ 1.0 wheel mode written and verified"
    );
    Ok(read_back)
}

async fn read_mode(feature: &HiResWheelFeature) -> Result<ScrollWheelMode, WriteError> {
    mode_from_hidpp(read_device_mode(feature).await?)
}

async fn read_device_mode(feature: &HiResWheelFeature) -> Result<HidppWheelMode, WriteError> {
    feature.get_wheel_mode().await.map_err(|error| {
        classify_hidpp_error(error, HidppOperation::ReadWheelMode, HiResWheelFeature::ID)
    })
}

fn desired_mode(
    current: ScrollWheelMode,
    resolution: Option<ScrollResolution>,
    inverted: Option<bool>,
) -> ScrollWheelMode {
    ScrollWheelMode {
        resolution: resolution.unwrap_or(current.resolution),
        inverted: inverted.unwrap_or(current.inverted),
        // Native inversion has no effect on diverted reports. Enabling it or
        // explicitly selecting a native resolution therefore takes ownership
        // of the route; clearing inversion must not steal a route another
        // host-side consumer is already handling.
        target: if resolution.is_some() || inverted == Some(true) {
            ScrollReportingTarget::Native
        } else {
            current.target
        },
    }
}

fn validate_applied(actual: ScrollWheelMode, desired: ScrollWheelMode) -> Result<(), WriteError> {
    if actual == desired {
        Ok(())
    } else {
        Err(WriteError::UnsupportedResponse {
            operation: HidppOperation::WriteWheelMode,
            feature_hex: HiResWheelFeature::ID,
        })
    }
}

fn resolution_from_hidpp(resolution: HidppWheelResolution) -> Result<ScrollResolution, WriteError> {
    Ok(match resolution {
        HidppWheelResolution::Low => ScrollResolution::Low,
        HidppWheelResolution::High => ScrollResolution::High,
        _ => return Err(unsupported_read_response()),
    })
}

fn resolution_to_hidpp(resolution: ScrollResolution) -> HidppWheelResolution {
    match resolution {
        ScrollResolution::Low => HidppWheelResolution::Low,
        ScrollResolution::High => HidppWheelResolution::High,
    }
}

fn target_from_hidpp(target: WheelEventTarget) -> Result<ScrollReportingTarget, WriteError> {
    match target {
        WheelEventTarget::Native => Ok(ScrollReportingTarget::Native),
        WheelEventTarget::Diverted => Ok(ScrollReportingTarget::Diverted),
        _ => Err(unsupported_read_response()),
    }
}

fn target_to_hidpp(target: ScrollReportingTarget) -> WheelEventTarget {
    match target {
        ScrollReportingTarget::Native => WheelEventTarget::Native,
        ScrollReportingTarget::Diverted => WheelEventTarget::Diverted,
    }
}

fn mode_from_hidpp(mode: HidppWheelMode) -> Result<ScrollWheelMode, WriteError> {
    Ok(ScrollWheelMode {
        resolution: resolution_from_hidpp(mode.resolution)?,
        inverted: mode.inverted,
        target: target_from_hidpp(mode.target)?,
    })
}

fn unsupported_read_response() -> WriteError {
    WriteError::UnsupportedResponse {
        operation: HidppOperation::ReadWheelMode,
        feature_hex: HiResWheelFeature::ID,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;
    use crate::channel::scripted::{ScriptedRawHidChannel, scripted_channel};

    const HIRES_WHEEL_INDEX: u8 = 0x05;

    /// A wheel whose firmware keeps the analytics bit (byte 0 bit 3) and the
    /// two extension bytes Options+ writes as priority and rate (bytes 1 and 2).
    /// The responder stores whatever `setWheelMode` sends, like the device does.
    fn stateful_wheel(
        initial: [u8; 3],
    ) -> (ScriptedRawHidChannel, crate::replay::ReplayChannelHandle) {
        let state = Mutex::new(initial);
        ScriptedRawHidChannel::with_dynamic_responder(move |request| {
            if request.len() < 7 || request[0] != 0x10 {
                return None;
            }
            let mut payload = [0u8; 3];
            match (request[2], request[3] >> 4) {
                (0x00, 0x01) => payload[0] = 4,
                (0x00, 0x00) => {
                    if u16::from_be_bytes([request[4], request[5]]) == HiResWheelFeature::ID {
                        payload[0] = HIRES_WHEEL_INDEX;
                    }
                }
                // Capabilities: multiplier 8, invert + ratchet switch, 24 ratchets.
                (HIRES_WHEEL_INDEX, 0x00) => payload = [8, 0b1100, 24],
                (HIRES_WHEEL_INDEX, 0x01) => payload = *state.lock().expect("wheel state"),
                (HIRES_WHEEL_INDEX, 0x02) => {
                    let mut current = state.lock().expect("wheel state");
                    current.copy_from_slice(&request[4..7]);
                    payload = *current;
                }
                _ => return None,
            }
            let mut response = request[..4].to_vec();
            response.extend_from_slice(&payload);
            Some(response)
        })
    }

    fn mode_writes(handle: &crate::replay::ReplayChannelHandle) -> Vec<[u8; 3]> {
        handle
            .written_reports()
            .into_iter()
            .filter(|report| {
                report.len() >= 7 && report[2] == HIRES_WHEEL_INDEX && report[3] >> 4 == 0x02
            })
            .map(|report| [report[4], report[5], report[6]])
            .collect()
    }

    #[tokio::test]
    async fn resolution_write_preserves_firmware_mode_extension_fields() -> Result<(), WriteError> {
        // Low resolution, native, not inverted; analytics on, priority 5, rate 7.
        let (raw, handle) = stateful_wheel([0b1000, 0x05, 0x07]);
        let shared = SharedChannel::new(
            scripted_channel(raw).await,
            DeviceRoute::Direct {
                vendor_id: 0x046d,
                product_id: 0xb035,
            },
        );

        let applied = set_scroll_resolution_on(&shared, ScrollResolution::High).await?;

        assert_eq!(applied, native(ScrollResolution::High, false));
        // Only the resolution bit changes; analytics, priority and rate survive.
        assert_eq!(mode_writes(&handle), vec![[0b1010, 0x05, 0x07]]);
        Ok(())
    }

    #[tokio::test]
    async fn inversion_write_preserves_firmware_mode_extension_fields() -> Result<(), WriteError> {
        let (raw, handle) = stateful_wheel([0b1010, 0x02, 0x09]);
        let shared = SharedChannel::new(
            scripted_channel(raw).await,
            DeviceRoute::Direct {
                vendor_id: 0x046d,
                product_id: 0xb035,
            },
        );

        set_scroll_inversion_on(&shared, true).await?;

        assert_eq!(mode_writes(&handle), vec![[0b1110, 0x02, 0x09]]);
        Ok(())
    }

    fn native(resolution: ScrollResolution, inverted: bool) -> ScrollWheelMode {
        ScrollWheelMode {
            resolution,
            inverted,
            target: ScrollReportingTarget::Native,
        }
    }

    #[test]
    fn mode_value_conversions_preserve_known_wire_values() -> Result<(), WriteError> {
        assert_eq!(
            resolution_from_hidpp(HidppWheelResolution::Low)?,
            ScrollResolution::Low
        );
        assert_eq!(
            resolution_from_hidpp(HidppWheelResolution::High)?,
            ScrollResolution::High
        );
        assert_eq!(
            target_from_hidpp(WheelEventTarget::Native)?,
            ScrollReportingTarget::Native
        );
        assert_eq!(
            target_from_hidpp(WheelEventTarget::Diverted)?,
            ScrollReportingTarget::Diverted
        );
        assert_eq!(
            target_to_hidpp(ScrollReportingTarget::Native),
            WheelEventTarget::Native
        );
        assert_eq!(
            target_to_hidpp(ScrollReportingTarget::Diverted),
            WheelEventTarget::Diverted
        );
        Ok(())
    }

    #[test]
    fn resolution_only_preserves_inversion_and_targets_native() {
        let current = ScrollWheelMode {
            resolution: ScrollResolution::High,
            inverted: true,
            target: ScrollReportingTarget::Diverted,
        };
        assert_eq!(
            desired_mode(current, Some(ScrollResolution::Low), None),
            native(ScrollResolution::Low, true)
        );
    }

    #[test]
    fn inversion_only_preserves_resolution_and_targets_native() {
        let current = ScrollWheelMode {
            resolution: ScrollResolution::Low,
            inverted: false,
            target: ScrollReportingTarget::Diverted,
        };
        assert_eq!(
            desired_mode(current, None, Some(true)),
            native(ScrollResolution::Low, true)
        );
    }

    #[test]
    fn default_non_inverted_setting_preserves_diverted_reporting() {
        let current = ScrollWheelMode {
            resolution: ScrollResolution::High,
            inverted: false,
            target: ScrollReportingTarget::Diverted,
        };
        assert_eq!(desired_mode(current, None, Some(false)), current);
    }

    #[test]
    fn mismatched_set_or_read_back_is_rejected() {
        let desired = native(ScrollResolution::Low, false);
        let actual = native(ScrollResolution::High, false);
        assert!(matches!(
            validate_applied(actual, desired),
            Err(WriteError::UnsupportedResponse {
                operation: HidppOperation::WriteWheelMode,
                feature_hex: 0x2121,
            })
        ));
    }

    fn legacy_2120_wheel(
        has_invert: bool,
        initial_flags: u8,
    ) -> (ScriptedRawHidChannel, Arc<Mutex<u8>>) {
        const WHEEL_2120_INDEX: u8 = 0x06;
        let state = Arc::new(Mutex::new(initial_flags));
        let state_c = Arc::clone(&state);
        let (raw, _handle) = ScriptedRawHidChannel::with_dynamic_responder(move |request| {
            if request.len() < 7 || request[0] != 0x10 {
                return None;
            }
            let mut payload = [0u8; 3];
            match (request[2], request[3] >> 4) {
                (0x00, 0x01) => payload[0] = 4,
                (0x00, 0x00) => {
                    if u16::from_be_bytes([request[4], request[5]]) == HighResScrollingFeature::ID {
                        payload[0] = WHEEL_2120_INDEX;
                    }
                }
                (WHEEL_2120_INDEX, 0x00) => payload = [8, if has_invert { 0x04 } else { 0x00 }, 24],
                (WHEEL_2120_INDEX, 0x01) => payload[0] = *state_c.lock().expect("2120 state"),
                (WHEEL_2120_INDEX, 0x02) => {
                    let mut cur = state_c.lock().expect("2120 state");
                    *cur = request[4];
                    payload[0] = *cur;
                }
                _ => return None,
            }
            let mut response = request[..4].to_vec();
            response.extend_from_slice(&payload);
            Some(response)
        });
        (raw, state)
    }

    #[tokio::test]
    async fn falls_back_to_2120_high_res_scrolling_and_checks_invert_capability()
    -> Result<(), WriteError> {
        let (raw, state) = legacy_2120_wheel(true, 0x40);
        let shared = SharedChannel::new(
            scripted_channel(raw).await,
            DeviceRoute::Unifying {
                receiver_uid: "DA2699E1".into(),
                slot: 1,
            },
        );

        assert_eq!(
            get_scroll_wheel_mode_on(&shared).await?,
            native(ScrollResolution::Low, false)
        );
        let updated = set_scroll_wheel_mode_on(&shared, ScrollResolution::High, true).await?;
        assert_eq!(updated, native(ScrollResolution::High, true));
        // Reserved bit 0x40 survives alongside high_res (0x02) | inverted (0x04).
        assert_eq!(*state.lock().expect("2120 state"), 0x46);

        let (no_invert_raw, _) = legacy_2120_wheel(false, 0x00);
        let no_invert = SharedChannel::new(
            scripted_channel(no_invert_raw).await,
            DeviceRoute::Unifying {
                receiver_uid: "DA2699E1".into(),
                slot: 2,
            },
        );
        assert!(matches!(
            set_scroll_inversion_on(&no_invert, true).await,
            Err(WriteError::FeatureUnsupported {
                feature_hex: 0x2120
            })
        ));
        Ok(())
    }

    #[tokio::test]
    async fn falls_back_to_hidpp10_registers_00_and_01_for_high_res_wheel()
    -> Result<(), WriteError> {
        use crate::channel::scripted::register_error;

        let regs = Arc::new(Mutex::new(([0x01_u8, 0x00, 0x00], [0x02_u8, 0x00, 0x00])));
        let regs_c = Arc::clone(&regs);
        let (raw, _handle) = ScriptedRawHidChannel::with_dynamic_responder(move |req| {
            if req.len() < 7 || req[0] != 0x10 {
                return None;
            }
            match (req[2], req[3]) {
                (0x00, _) => Some(register_error(req, 0x01)),
                (0x81, 0x00) => {
                    let r0 = regs_c.lock().expect("regs").0;
                    Some(vec![0x10, req[1], 0x81, 0x00, r0[0], r0[1], r0[2]])
                }
                (0x80, 0x00) => {
                    regs_c.lock().expect("regs").0.copy_from_slice(&req[4..7]);
                    Some(vec![0x10, req[1], 0x80, 0x00, 0, 0, 0])
                }
                (0x81, 0x01) => {
                    let r1 = regs_c.lock().expect("regs").1;
                    Some(vec![0x10, req[1], 0x81, 0x01, r1[0], r1[1], r1[2]])
                }
                (0x80, 0x01) => {
                    regs_c.lock().expect("regs").1.copy_from_slice(&req[4..7]);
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

        assert_eq!(
            get_scroll_wheel_mode_on(&shared).await?,
            native(ScrollResolution::Low, false)
        );
        let applied = set_scroll_resolution_on(&shared, ScrollResolution::High).await?;
        assert_eq!(applied, native(ScrollResolution::High, false));
        {
            let guard = regs.lock().expect("regs");
            assert_eq!(guard.0, [0x21, 0x00, 0x00]);
            assert_eq!(guard.1, [0x02, 0x00, 0x40]);
        }
        assert!(matches!(
            set_scroll_inversion_on(&shared, true).await,
            Err(WriteError::FeatureUnsupported {
                feature_hex: 0x2121
            })
        ));
        Ok(())
    }
}
