//! Strictly read-only HID++ firmware inventory inspection for devices and
//! wireless receivers.
//!
//! Performs zero write operations and never touches DFU or bootloader control
//! features (`0x00c0..=0x00d3`). Reads only HID++ 2.0 `0x0003`
//! (`DeviceInformation`) and read-only HID++ 1.0 receiver registers (`0xF1`
//! Unifying and `0xF4` Logi Bolt).

use std::sync::Arc;

use hidpp::channel::HidppChannel;
use hidpp::device::Device;
use hidpp::feature::CreatableFeature as _;
use hidpp::feature::device_information::{
    DeviceEntityFirmwareInfo, DeviceInformationFeature, decode_bcd_or_binary_u8,
    decode_bcd_or_binary_u16,
};
use hidpp::protocol::v20::Hidpp20Error;
use openlogi_core::firmware::{
    FirmwareEntityKind, FirmwareEntityRecord, FirmwareInventoryReport, FirmwareTransportKind,
};
use thiserror::Error;

/// HID++ 1.0 receiver device index (`0xFF`).
const HIDPP10_RECEIVER_INDEX: u8 = 0xff;
/// HID++ 1.0 Unifying receiver firmware information short register (`0xF1`).
const UNIFYING_FW_INFO_REGISTER: u8 = 0xf1;
/// HID++ 1.0 Logi Bolt receiver firmware information long register (`0xF4`).
const BOLT_RECEIVER_FW_INFO_REGISTER: u8 = 0xf4;

/// Errors returned during read-only HID++ firmware inspection.
#[derive(Debug, Error)]
pub enum FirmwareInspectError {
    /// Transport or HID++ read failure while querying device firmware metadata.
    #[error("firmware inspection read error: {0}")]
    Transport(String),
}

/// Detailed read-only HID++ `0x0003` inspection result carrying the 6-byte
/// `model_id` alongside [`FirmwareInventoryReport`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelFirmwareInspection {
    /// Complete read-only firmware inventory report.
    pub report: FirmwareInventoryReport,
    /// Three 16-bit big-endian words of `0x0003` `model_id` (`[0, 0, 0]` if unavailable).
    pub model_id: [u16; 3],
    /// Deduplicated non-zero transport PIDs across `model_id` and `0x0003` entities.
    pub candidate_pids: Vec<u16>,
}

impl ChannelFirmwareInspection {
    /// Format a non-zero `0x0003` `model_id` as a 12-character uppercase hex
    /// string (`"B03400000000"`), matching `fwupd` `HIDRAW\VEN_046D&MOD_<id>`.
    #[must_use]
    pub fn model_id_hex12(&self) -> Option<String> {
        let [w0, w1, w2] = self.model_id;
        if w0 == 0 && w1 == 0 && w2 == 0 {
            None
        } else {
            Some(format!("{w0:04X}{w1:04X}{w2:04X}"))
        }
    }
}

/// Build a read-only [`FirmwareInventoryReport`] from raw `0x0003` firmware
/// entity records.
#[expect(
    clippy::too_many_arguments,
    reason = "pure constructor assembling all immutable inventory fields without I/O"
)]
#[must_use]
pub fn inspect_firmware_from_entities(
    device_key: String,
    device_name: String,
    transport: FirmwareTransportKind,
    is_receiver: bool,
    raw_entities: &[(u8, DeviceEntityFirmwareInfo)],
    battery_percent: Option<u8>,
    charging: bool,
    lvfs_guid_hint: Option<String>,
) -> FirmwareInventoryReport {
    let entities: Vec<FirmwareEntityRecord> = raw_entities
        .iter()
        .map(|(entity_index, info)| FirmwareEntityRecord {
            entity_index: *entity_index,
            kind: FirmwareEntityKind::from_entity_type_byte(u8::from(info.entity_type)),
            prefix: info.firmware_prefix.trim_end_matches('\0').trim().to_owned(),
            major: info.firmware_number,
            minor: info.revision,
            build: info.build,
            active: info.active,
            transport_pid: info.transport_pid().or_else(|| info.raw_transport_pid()),
        })
        .collect();

    let in_bootloader_mode = entities.iter().any(|entity| {
        entity.active
            && (entity.kind == FirmwareEntityKind::Bootloader
                || entity
                    .prefix
                    .trim()
                    .to_ascii_uppercase()
                    .starts_with("BOT"))
    });

    let advisories =
        FirmwareInventoryReport::detect_security_advisories(&entities, in_bootloader_mode);

    FirmwareInventoryReport {
        device_key,
        device_name,
        transport,
        is_receiver,
        entities,
        in_bootloader_mode,
        battery_percent,
        charging,
        advisories,
        lvfs_guid_hint,
    }
}

/// Perform strictly read-only HID++ `0x0003` (`DeviceInformation`) inspection
/// over an open channel, returning [`ChannelFirmwareInspection`] with
/// `model_id` and `trPid` candidates for LVFS GUID generation.
///
/// Performs ZERO write operations and never touches any DFU feature register.
#[expect(
    clippy::too_many_arguments,
    reason = "matches caller-supplied device metadata snapshot for read-only channel inspection"
)]
pub async fn inspect_channel_firmware_detailed(
    channel: &Arc<HidppChannel>,
    device_index: u8,
    device_key: String,
    device_name: String,
    transport: FirmwareTransportKind,
    is_receiver: bool,
    battery_percent: Option<u8>,
    charging: bool,
) -> Result<ChannelFirmwareInspection, FirmwareInspectError> {
    let mut device = Device::new(Arc::clone(channel), device_index)
        .await
        .map_err(|err| {
            FirmwareInspectError::Transport(format!("failed to open HID++ 2.0 device: {err}"))
        })?;

    let (model_id, raw_entities) = read_channel_firmware_entities(&mut device).await?;
    let mut candidate_pids = Vec::new();
    for pid in model_id {
        if pid != 0 && !candidate_pids.contains(&pid) {
            candidate_pids.push(pid);
        }
    }
    for (_, info) in &raw_entities {
        if let Some(pid) = info.raw_transport_pid()
            && !candidate_pids.contains(&pid)
        {
            candidate_pids.push(pid);
        }
    }

    let report = inspect_firmware_from_entities(
        device_key,
        device_name,
        transport,
        is_receiver,
        &raw_entities,
        battery_percent,
        charging,
        None,
    );
    Ok(ChannelFirmwareInspection {
        report,
        model_id,
        candidate_pids,
    })
}

/// Perform strictly read-only HID++ 1.0 `0xF1` register inspection on a
/// Unifying / Nano receiver (`0xFF`) so exact `RQR12` / `RQR24` and `BOT`
/// versions and Bastille / MouseJack (`CVE-2016-10761`) advisories are shown.
pub async fn inspect_unifying_receiver_firmware(
    channel: &Arc<HidppChannel>,
    device_key: String,
    device_name: String,
    receiver_pid: u16,
) -> Result<FirmwareInventoryReport, FirmwareInspectError> {
    let fw_ver = channel
        .read_register(
            HIDPP10_RECEIVER_INDEX,
            UNIFYING_FW_INFO_REGISTER,
            [0x01, 0x00, 0x00],
        )
        .await
        .map_err(|err| {
            FirmwareInspectError::Transport(format!(
                "failed read-only Unifying 0xF1(0x01) query: {err}"
            ))
        })?;
    let fw_bld = channel
        .read_register(
            HIDPP10_RECEIVER_INDEX,
            UNIFYING_FW_INFO_REGISTER,
            [0x02, 0x00, 0x00],
        )
        .await
        .map_err(|err| {
            FirmwareInspectError::Transport(format!(
                "failed read-only Unifying 0xF1(0x02) query: {err}"
            ))
        })?;

    let major = decode_bcd_or_binary_u8(fw_ver[1]);
    let minor = decode_bcd_or_binary_u8(fw_ver[2]);
    let build = decode_bcd_or_binary_u16(u16::from_be_bytes([fw_bld[1], fw_bld[2]]));
    let transport_pid = (receiver_pid != 0).then_some(receiver_pid);

    let mut entities = vec![FirmwareEntityRecord {
        entity_index: 0,
        kind: FirmwareEntityKind::MainApplication,
        prefix: format!("RQR{major:02}"),
        major,
        minor,
        build,
        active: true,
        transport_pid,
    }];

    if let Ok(bl_ver) = channel
        .read_register(
            HIDPP10_RECEIVER_INDEX,
            UNIFYING_FW_INFO_REGISTER,
            [0x04, 0x00, 0x00],
        )
        .await
    {
        let bl_major = decode_bcd_or_binary_u8(bl_ver[1]);
        let bl_minor = decode_bcd_or_binary_u8(bl_ver[2]);
        entities.push(FirmwareEntityRecord {
            entity_index: 1,
            kind: FirmwareEntityKind::Bootloader,
            prefix: format!("BOT{bl_major:02}"),
            major: bl_major,
            minor: bl_minor,
            build: 0,
            active: false,
            transport_pid: None,
        });
    }

    let advisories = FirmwareInventoryReport::detect_security_advisories(&entities, false);
    Ok(FirmwareInventoryReport {
        device_key,
        device_name,
        transport: FirmwareTransportKind::UnifyingReceiver,
        is_receiver: true,
        entities,
        in_bootloader_mode: false,
        battery_percent: None,
        charging: false,
        advisories,
        lvfs_guid_hint: None,
    })
}

/// Perform strictly read-only HID++ 1.0 `0xF4` long-register inspection on a
/// Logi Bolt receiver (`0xC548`, `0xFF`) in runtime mode, reading slots `0..3`
/// (`MPR` main application, `BOT` bootloader, and optional `SDF` softdevice).
pub async fn inspect_bolt_receiver_firmware(
    channel: &Arc<HidppChannel>,
    device_key: String,
    device_name: String,
    receiver_pid: u16,
) -> Result<FirmwareInventoryReport, FirmwareInspectError> {
    let transport_pid = (receiver_pid != 0).then_some(receiver_pid);
    let mut entities = Vec::new();

    for slot in 0u8..3 {
        let Ok(data) = channel
            .read_long_register(
                HIDPP10_RECEIVER_INDEX,
                BOLT_RECEIVER_FW_INFO_REGISTER,
                [slot, 0x00, 0x00],
            )
            .await
        else {
            if slot == 0 {
                return Err(FirmwareInspectError::Transport(
                    "failed read-only Bolt receiver 0xF4 slot 0 query".to_owned(),
                ));
            }
            break;
        };

        let fw_type = data[0];
        let major = decode_bcd_or_binary_u8(data[1]);
        let minor = decode_bcd_or_binary_u8(data[2]);
        let build = decode_bcd_or_binary_u16(u16::from_be_bytes([data[3], data[4]]));
        let ascii_prefix = std::str::from_utf8(&data[5..8])
            .ok()
            .map(str::trim)
            .filter(|s| {
                s.len() == 3
                    && s.bytes()
                        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
                    && s.bytes().any(|b| b.is_ascii_uppercase())
            })
            .map(str::to_owned);
        let prefix = ascii_prefix.unwrap_or_else(|| match fw_type {
            0 => "MPR".to_owned(),
            1 => "BOT".to_owned(),
            5 => "SDF".to_owned(),
            _ => format!("E{fw_type:02X}"),
        });

        entities.push(FirmwareEntityRecord {
            entity_index: slot,
            kind: FirmwareEntityKind::from_entity_type_byte(fw_type),
            prefix,
            major,
            minor,
            build,
            active: fw_type == 0,
            transport_pid: (fw_type == 0).then_some(transport_pid).flatten(),
        });
    }

    let advisories = FirmwareInventoryReport::detect_security_advisories(&entities, false);
    Ok(FirmwareInventoryReport {
        device_key,
        device_name,
        transport: FirmwareTransportKind::Usb,
        is_receiver: true,
        entities,
        in_bootloader_mode: false,
        battery_percent: None,
        charging: false,
        advisories,
        lvfs_guid_hint: None,
    })
}

async fn read_channel_firmware_entities(
    device: &mut Device,
) -> Result<([u16; 3], Vec<(u8, DeviceEntityFirmwareInfo)>), FirmwareInspectError> {
    let Some(dev_info_meta) = device
        .root()
        .get_feature(DeviceInformationFeature::ID)
        .await
        .map_err(|err| {
            FirmwareInspectError::Transport(format!(
                "failed to resolve 0x0003 DeviceInformation: {err}"
            ))
        })?
    else {
        return Ok(([0, 0, 0], Vec::new()));
    };

    let dev_info = device.add_feature::<DeviceInformationFeature>(dev_info_meta.index);
    let info = dev_info.get_device_info().await.map_err(|err| {
        FirmwareInspectError::Transport(format!("failed to read 0x0003 device info: {err}"))
    })?;

    let mut entities = Vec::with_capacity(usize::from(info.entity_count));
    for entity_index in 0..info.entity_count {
        match dev_info.get_fw_info(entity_index).await {
            Ok(fw) => entities.push((entity_index, fw)),
            Err(Hidpp20Error::Feature(_) | Hidpp20Error::UnsupportedResponse) => {}
            Err(err) => {
                return Err(FirmwareInspectError::Transport(format!(
                    "failed to read 0x0003 firmware entity {entity_index}: {err}"
                )));
            }
        }
    }
    Ok((info.model_id, entities))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_id_hex12_formats_non_zero_words_and_omits_zeroes() {
        let report = inspect_firmware_from_entities(
            "dev-1".to_owned(),
            "MX Master 3S".to_owned(),
            FirmwareTransportKind::BoltReceiver,
            false,
            &[],
            Some(80),
            false,
            None,
        );
        let zero = ChannelFirmwareInspection {
            report: report.clone(),
            model_id: [0, 0, 0],
            candidate_pids: Vec::new(),
        };
        assert_eq!(zero.model_id_hex12(), None);

        let non_zero = ChannelFirmwareInspection {
            report,
            model_id: [0xB034, 0x0000, 0x0000],
            candidate_pids: vec![0xB034],
        };
        assert_eq!(non_zero.model_id_hex12().as_deref(), Some("B03400000000"));
    }

    #[test]
    fn inspect_entities_detects_active_bootloader_mode() {
        let entities = vec![FirmwareEntityRecord {
            entity_index: 0,
            kind: FirmwareEntityKind::Bootloader,
            prefix: "BOT64".to_owned(),
            major: 64,
            minor: 1,
            build: 3,
            active: true,
            transport_pid: None,
        }];
        let advisories = FirmwareInventoryReport::detect_security_advisories(&entities, true);
        assert_eq!(advisories.len(), 1);
    }
}
