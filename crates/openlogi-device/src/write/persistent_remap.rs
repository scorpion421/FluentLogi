//! Inspection and factory-reset helpers for HID++ `0x1c00
//! PersistentRemappableAction` and `0x4522 DisableKeysByUsage`.

use std::sync::Arc;

use hidpp::{
    channel::HidppChannel,
    device::Device,
    feature::{
        CreatableFeature as _,
        disable_keys_by_usage::DisableKeysByUsageFeature,
        hosts_info::HostIndex,
        persistent_remappable_action::{
            ActionId, HostMask, ModifierMask, PersistentAction, PersistentRemappableActionFeature,
        },
    },
};
use openlogi_core::hid::{PersistentRemapEntry, PersistentRemapSummary};
use tracing::debug;

use crate::SharedChannel;
use crate::write_guard::NvmWriteLimiter;

use super::{HidppOperation, WriteError, classify_hidpp_error, open_feature};

/// Inspect every `(host, cid)` slot in a device's `0x1c00` EEPROM remap table.
///
/// Devices without `0x1c00` return `PersistentRemapSummary { supported: false, .. }`
/// cleanly instead of failing.
pub async fn read_persistent_remaps_on(
    shared: &SharedChannel,
) -> Result<PersistentRemapSummary, WriteError> {
    read_persistent_remaps_on_channel(shared.channel(), shared.device_index()).await
}

/// Reset `0x1c00` persistent EEPROM remaps for a single zero-based `host` slot
/// (`Some(0..=2)`) or all slots (`None`), then return the updated read-back.
pub async fn reset_persistent_remaps_on(
    shared: &SharedChannel,
    host: Option<u8>,
) -> Result<PersistentRemapSummary, WriteError> {
    let channel = shared.channel();
    let index = shared.device_index();
    let mut device = Device::new(Arc::clone(channel), index)
        .await
        .map_err(|_| WriteError::DeviceUnreachable { index })?;
    let feature = open_feature::<PersistentRemappableActionFeature>(&mut device).await?;

    let mask = match host {
        Some(0) => HostMask::HOST_1,
        Some(1) => HostMask::HOST_2,
        Some(2) => HostMask::HOST_3,
        Some(other) => {
            return Err(WriteError::HostOutOfRange {
                slot: other,
                host_count: 3,
            });
        }
        None => HostMask::all(),
    };

    NvmWriteLimiter::global()
        .throttle(&format!("persistent-remap:{index}"))
        .await;
    feature.reset_to_factory_settings(mask).await.map_err(|e| {
        classify_hidpp_error(
            e,
            HidppOperation::ResetPersistentRemaps,
            PersistentRemappableActionFeature::ID,
        )
    })?;

    read_persistent_remaps_on_channel(channel, index).await
}

/// Unlock all keys disabled through HID++ `0x4522 DisableKeysByUsage`.
///
/// Returns `Ok(true)` if `0x4522` was present and reset, `Ok(false)` if the
/// device does not expose `0x4522`.
pub async fn enable_all_keys_by_usage_on(shared: &SharedChannel) -> Result<bool, WriteError> {
    let mut device = Device::new(Arc::clone(shared.channel()), shared.device_index())
        .await
        .map_err(|_| WriteError::DeviceUnreachable {
            index: shared.device_index(),
        })?;
    let feature = match open_feature::<DisableKeysByUsageFeature>(&mut device).await {
        Ok(feature) => feature,
        Err(WriteError::FeatureUnsupported { .. }) => return Ok(false),
        Err(error) => return Err(error),
    };
    feature.enable_all_keys().await.map_err(|e| {
        classify_hidpp_error(
            e,
            HidppOperation::SetDisableKeysByUsage,
            DisableKeysByUsageFeature::ID,
        )
    })?;
    Ok(true)
}

async fn read_persistent_remaps_on_channel(
    channel: &Arc<HidppChannel>,
    index: u8,
) -> Result<PersistentRemapSummary, WriteError> {
    let mut device = Device::new(Arc::clone(channel), index)
        .await
        .map_err(|_| WriteError::DeviceUnreachable { index })?;
    let feature = match open_feature::<PersistentRemappableActionFeature>(&mut device).await {
        Ok(feature) => feature,
        Err(WriteError::FeatureUnsupported { .. }) => return Ok(PersistentRemapSummary::default()),
        Err(error) => return Err(error),
    };
    let info = feature.get_count().await.map_err(|e| {
        classify_hidpp_error(
            e,
            HidppOperation::ReadPersistentRemaps,
            PersistentRemappableActionFeature::ID,
        )
    })?;
    let host_count = info.host_count.min(3);
    let mut active_remaps = Vec::new();

    for host in 0..host_count {
        let host_idx = HostIndex::from(host);
        for row in 0..info.count {
            let cid = match feature.get_cid_info(row, host_idx).await {
                Ok(cid) => cid,
                Err(error) => {
                    debug!(index, host, row, ?error, "0x1c00 get_cid_info failed");
                    continue;
                }
            };
            match feature.get_persistent_action(cid, host_idx).await {
                Ok(action) if action.is_remapped() => {
                    active_remaps.push(PersistentRemapEntry {
                        host,
                        cid: u16::from(cid),
                        action_summary: summarize_persistent_action(&action),
                    });
                }
                Ok(_) => {}
                Err(error) => {
                    debug!(
                        index,
                        host,
                        cid = format_args!("{:#06x}", u16::from(cid)),
                        ?error,
                        "0x1c00 get_persistent_action failed"
                    );
                }
            }
        }
    }

    Ok(PersistentRemapSummary {
        supported: true,
        host_count,
        active_remaps,
    })
}

fn summarize_persistent_action(action: &PersistentAction) -> String {
    match action.action_id {
        ActionId::Empty => "Disabled (empty)".to_string(),
        ActionId::SendKeyboard => {
            let mut parts = Vec::new();
            let mods = action.modifier_mask;
            if mods.intersects(ModifierMask::LEFT_CTRL | ModifierMask::RIGHT_CTRL) {
                parts.push("Ctrl");
            }
            if mods.intersects(ModifierMask::LEFT_ALT | ModifierMask::RIGHT_ALT) {
                parts.push("Alt");
            }
            if mods.intersects(ModifierMask::LEFT_SHIFT | ModifierMask::RIGHT_SHIFT) {
                parts.push("Shift");
            }
            if mods.intersects(ModifierMask::LEFT_GUI | ModifierMask::RIGHT_GUI) {
                parts.push("Win");
            }
            let key = format!("HID {:#04x}", action.value & 0x00ff);
            if parts.is_empty() {
                format!("Keyboard ({key})")
            } else {
                format!("Keyboard ({}+{key})", parts.join("+"))
            }
        }
        ActionId::SendMouseButton => format!("Mouse button {:#04x}", action.value),
        ActionId::SendXDisplacement => format!("Mouse X ({})", action.value.cast_signed()),
        ActionId::SendYDisplacement => format!("Mouse Y ({})", action.value.cast_signed()),
        ActionId::SendVerticalRoller => format!("Vertical scroll ({})", action.value.cast_signed()),
        ActionId::SendHorizontalRoller => {
            format!("Horizontal scroll ({})", action.value.cast_signed())
        }
        ActionId::SendConsumerControl => format!("Media usage {:#06x}", action.value),
        ActionId::ExecuteInternalFunction => format!("Internal function {:#06x}", action.value),
        ActionId::SendPowerKey => format!("Power key {:#06x}", action.value),
        _ => format!("Action {:#06x}", action.value),
    }
}
