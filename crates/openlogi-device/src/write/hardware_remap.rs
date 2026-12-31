//! Persistent `0x1b04` hardware CID-to-CID remap reset.

use std::sync::Arc;

use hidpp::{channel::HidppChannel, device::Device, protocol::v20::Hidpp20Error};
use tracing::debug;

use crate::SharedChannel;
use crate::backend::HidBackend;
use crate::channel::route::DeviceRoute;
use crate::reprog_controls::{self, CidReportingChange, ControlId, ReprogControlsV4};

use super::{HidppOperation, WriteError, classify_hidpp_error, with_route};

/// Reset every `0x1b04` control on `route` back to factory self-mapping and
/// undiverted reporting.
pub async fn reset_hardware_remaps(
    backend: &dyn HidBackend,
    route: &DeviceRoute,
) -> Result<(), WriteError> {
    let index = route.device_index();
    with_route(backend, route, move |channel| async move {
        reset_hardware_remaps_on_channel(&channel, index).await
    })
    .await
}

/// [`reset_hardware_remaps`] on an already-open [`SharedChannel`].
pub async fn reset_hardware_remaps_on(shared: &SharedChannel) -> Result<(), WriteError> {
    reset_hardware_remaps_on_channel(shared.channel(), shared.device_index()).await
}

async fn reset_hardware_remaps_on_channel(
    channel: &Arc<HidppChannel>,
    index: u8,
) -> Result<(), WriteError> {
    let device = Device::new(Arc::clone(channel), index)
        .await
        .map_err(|_| WriteError::DeviceUnreachable { index })?;
    let (feature_id, feature_index) = reprog_controls::resolve_reprog_feature(&device)
        .await
        .map_err(|e| {
            classify_hidpp_error(
                e,
                HidppOperation::ResolveFeature,
                reprog_controls::FEATURE_ID,
            )
        })?
        .ok_or(WriteError::FeatureUnsupported {
            feature_hex: reprog_controls::FEATURE_ID,
        })?;
    let controls = ReprogControlsV4::with_feature_id(
        Arc::clone(channel),
        index,
        feature_index,
        feature_id,
    );
    let count = controls
        .get_count()
        .await
        .map_err(|e| WriteError::Hidpp(format!("{e:?}")))?;
    for row in 0..count {
        let ctrl = controls
            .get_ctrl_id_info(row)
            .await
            .map_err(|e| WriteError::Hidpp(format!("{e:?}")))?;
        let change = CidReportingChange {
            diverted: Some(false),
            remap: Some(ControlId(ctrl.cid)),
            ..Default::default()
        };
        match controls.set_cid_reporting_full(ctrl.cid, change).await {
            Ok(_) => {}
            Err(Hidpp20Error::Feature(kind)) => {
                debug!(
                    index,
                    cid = format_args!("{:#06x}", ctrl.cid),
                    ?kind,
                    "skipping non-resettable control during hardware remap reset"
                );
            }
            Err(error) => return Err(WriteError::Hidpp(format!("{error:?}"))),
        }
    }
    debug!(index, count, "reset hardware remaps on 0x1b04 controls");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::channel::scripted::{ScriptedRawHidChannel, scripted_channel};
    use crate::reprog_controls::{BACK_CIDS, LEFT_CLICK_CID, MIDDLE_CLICK_CID};

    const REPROG_INDEX: u8 = 0x05;

    #[tokio::test]
    async fn reset_hardware_remaps_writes_self_remap_and_undivert_for_every_control()
    -> Result<(), WriteError> {
        let cids = [LEFT_CLICK_CID, MIDDLE_CLICK_CID, BACK_CIDS[0]];
        let (raw, handle) = ScriptedRawHidChannel::with_dynamic_responder(move |request| {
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
                    if u16::from_be_bytes([request[4], request[5]]) == reprog_controls::FEATURE_ID {
                        payload[0] = REPROG_INDEX;
                    }
                    false
                }
                (REPROG_INDEX, 0x00) => {
                    payload[0] = u8::try_from(cids.len()).unwrap_or(0);
                    false
                }
                (REPROG_INDEX, 0x01) => {
                    let cid = cids[usize::from(request[4])];
                    let [hi, lo] = cid.to_be_bytes();
                    payload[0] = hi;
                    payload[1] = lo;
                    payload[4] = 0x31; // MOUSE | REPROGRAMMABLE | DIVERTABLE
                    true
                }
                (REPROG_INDEX, 0x03) => {
                    payload[..6].copy_from_slice(&request[4..10]);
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
        reset_hardware_remaps_on_channel(&channel, 0xff).await?;

        let writes: Vec<(u16, u8, u16)> = handle
            .written_reports()
            .into_iter()
            .filter(|r| r.len() >= 10 && r[2] == REPROG_INDEX && (r[3] >> 4) == 0x03)
            .map(|r| {
                (
                    u16::from_be_bytes([r[4], r[5]]),
                    r[6],
                    u16::from_be_bytes([r[7], r[8]]),
                )
            })
            .collect();
        assert_eq!(
            writes,
            vec![
                (LEFT_CLICK_CID, 0x02, LEFT_CLICK_CID),
                (MIDDLE_CLICK_CID, 0x02, MIDDLE_CLICK_CID),
                (BACK_CIDS[0], 0x02, BACK_CIDS[0]),
            ]
        );
        Ok(())
    }
}
