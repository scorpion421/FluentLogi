//! Read-only firmware inventory inspection, bootloader recovery helpers, and
//! live HID++ channel adapters for [`DfuD0Transport`] and [`DfuD1Transport`].

use std::sync::Arc;
use std::time::{Duration, Instant};

use hidpp::channel::{HidppChannel, MessageListenerGuard};
use hidpp::device::Device;
use hidpp::feature::CreatableFeature as _;
use hidpp::feature::device_information::{
    DeviceEntityFirmwareInfo, DeviceInformationFeature, decode_bcd_or_binary_u8,
    decode_bcd_or_binary_u16,
};
use hidpp::feature::dfu::{DfuFeature, DfuStatusPacket};
use hidpp::feature::dfu_control::{
    BOLT_FEATURE_ID, DfuControlBoltFeature, DfuControlSignedFeature, DfuControlState,
    SIGNED_FEATURE_ID,
};
use hidpp::feature::dfu_resumable::{
    DfuResumableFeature, ResumableDfuCapabilities, ResumableDfuEvent, ResumableDfuStatus,
};
use hidpp::feature::feature_set::FeatureSetFeature;
use hidpp::feature::root::RootFeature;
use hidpp::protocol::v20::{self, ErrorType, Hidpp20Error};
use openlogi_core::firmware::{
    DfuProtocolClass, FirmwareEntityKind, FirmwareEntityRecord, FirmwareInventoryReport,
    FirmwareTransportKind, is_hard_blocked_class3_prefix,
};
use openlogi_core::hid::WriteError;
use tokio::sync::mpsc;

use crate::dfu::journal::DfuJournal;
use crate::dfu::session_d0::DfuD0Transport;
use crate::dfu::session_d1::DfuD1Transport;
use crate::dfu::{BoxFuture, DfuError};
use crate::write_guard::{DfuExecutionPermit, authorize_dfu_feature, issue_dfu_permit};

/// Legacy unsigned `DfuControl` (`0x00c0`) feature ID, blocked by policy.
const LEGACY_DFU_CONTROL_0_ID: u16 = 0x00c0;
/// Legacy unsigned `DfuControl2` (`0x00c1`) feature ID, blocked by policy.
const LEGACY_DFU_CONTROL_1_ID: u16 = 0x00c1;

/// Default bootloader arming timeout when `getDfuStatus` reports `0`.
const DEFAULT_BOOTLOADER_TIMEOUT_SECS: u16 = 30;
/// Polling interval while waiting for bootloader or post-restart reconnection.
const RECONNECT_POLL_INTERVAL: Duration = Duration::from_millis(250);
/// Default timeout waiting for an unsolicited `0x00d0` `onDfuStatus` event.
const DEFAULT_STATUS_EVENT_TIMEOUT: Duration = Duration::from_secs(15);
/// Default timeout waiting for `0x0003` version readback after device restart.
const DEFAULT_POST_RESTART_TIMEOUT: Duration = Duration::from_secs(15);
/// Minimum wire payload bytes for a `0x00d0` status notification.
const D0_STATUS_MIN_PAYLOAD_LEN: usize = 5;
/// Minimum wire payload bytes for a `0x00d1` status notification.
const D1_STATUS_MIN_PAYLOAD_LEN: usize = 2;
/// HID++ 1.0 receiver device index (`0xFF`).
const HIDPP10_RECEIVER_INDEX: u8 = 0xff;
/// HID++ 1.0 Unifying receiver firmware information short register (`0xF1`).
const UNIFYING_FW_INFO_REGISTER: u8 = 0xf1;
/// HID++ 1.0 Logi Bolt receiver firmware information long register (`0xF4`).
const BOLT_RECEIVER_FW_INFO_REGISTER: u8 = 0xf4;

/// Asynchronous callback invoked across DFU device reboots to drop a
/// disconnected OS HID handle and reopen the re-enumerated channel (including
/// Direct USB devices switching between application and bootloader USB PIDs).
pub type ChannelReopener = Box<
    dyn FnMut() -> BoxFuture<'static, Result<Option<(Arc<HidppChannel>, u8)>, DfuError>> + Send,
>;

/// Detailed read-only HID++ `0x0001` + `0x0003` inspection result carrying the
/// public 6-byte `0x0003` `model_id` and all non-zero entity/bootloader `trPid`
/// values alongside [`FirmwareInventoryReport`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelFirmwareInspection {
    /// Complete firmware inventory report.
    pub report: FirmwareInventoryReport,
    /// Three 16-bit big-endian words of `0x0003` `model_id` (`[0, 0, 0]` if unavailable).
    pub model_id: [u16; 3],
    /// Deduplicated non-zero transport PIDs across `model_id` and `0x0003`
    /// entities (including dormant bootloader USB PIDs for DFU re-enumeration).
    pub candidate_pids: Vec<u16>,
}

impl ChannelFirmwareInspection {
    /// Format a non-zero `0x0003` `model_id` as a 12-character uppercase hex
    /// string (`"B03400000000"`), matching `fwupd` `HIDRAW\VEN_046D&MOD_<id>`
    /// and RDFU JSON `modelId`.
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

/// Classify a device's DFU protocol safety class and build a complete
/// [`FirmwareInventoryReport`] from raw `0x0003` firmware entities and
/// discovered `0x0001` HID++ feature IDs.
///
/// Classification priority:
/// 1. Any entity with a Class 3 prefix (`RQR*`, `U00*`) -> `RawIcpFlashHardBlocked`.
/// 2. `0x00d1` (`DfuResumable`) -> `DualBankResumableD1`.
/// 3. `0x00c2` (`DfuControlSigned`) or `0x00c3` (`DfuControlBolt`) -> `SignedBootloaderD0`.
/// 4. `0x00c0` or `0x00c1` (legacy unsigned DFU) -> `LegacyUnsignedD0Blocked`.
/// 5. `0x00d0` while actively running in bootloader recovery mode -> `SignedBootloaderD0`.
/// 6. Otherwise -> `ReadOnlyOnly`.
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
    feature_ids: &[u16],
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

    let in_bootloader_recovery = entities.iter().any(|entity| {
        entity.active
            && (entity.kind == FirmwareEntityKind::Bootloader
                || entity
                    .prefix
                    .trim()
                    .to_ascii_uppercase()
                    .starts_with("BOT"))
    });

    let protocol_class = classify_protocol_class(&entities, feature_ids, in_bootloader_recovery);
    let advisories = FirmwareInventoryReport::detect_security_advisories(
        &entities,
        protocol_class,
        in_bootloader_recovery,
    );

    FirmwareInventoryReport {
        device_key,
        device_name,
        transport,
        is_receiver,
        entities,
        protocol_class,
        in_bootloader_recovery,
        battery_percent,
        charging,
        advisories,
        lvfs_guid_hint,
    }
}

fn classify_protocol_class(
    entities: &[FirmwareEntityRecord],
    feature_ids: &[u16],
    in_bootloader_recovery: bool,
) -> DfuProtocolClass {
    if entities
        .iter()
        .any(|entity| is_hard_blocked_class3_prefix(&entity.prefix))
    {
        return DfuProtocolClass::RawIcpFlashHardBlocked;
    }

    if feature_ids.contains(&DfuResumableFeature::ID) {
        return DfuProtocolClass::DualBankResumableD1;
    }

    let has_signed_control =
        feature_ids.contains(&SIGNED_FEATURE_ID) || feature_ids.contains(&BOLT_FEATURE_ID);
    let has_legacy_control = feature_ids.contains(&LEGACY_DFU_CONTROL_0_ID)
        || feature_ids.contains(&LEGACY_DFU_CONTROL_1_ID);
    let has_d0 = feature_ids.contains(&DfuFeature::ID);

    if has_signed_control {
        return DfuProtocolClass::SignedBootloaderD0;
    }
    if has_legacy_control {
        return DfuProtocolClass::LegacyUnsignedD0Blocked;
    }
    if has_d0 && in_bootloader_recovery {
        return DfuProtocolClass::SignedBootloaderD0;
    }

    DfuProtocolClass::ReadOnlyOnly
}

/// Perform strictly read-only HID++ `0x0001` (FeatureSet) and `0x0003`
/// (DeviceInformation) inspection over an open channel to build a
/// [`FirmwareInventoryReport`].
///
/// Performs ZERO write operations and never touches any DFU feature register.
#[expect(
    clippy::too_many_arguments,
    reason = "matches caller-supplied device metadata snapshot for read-only channel inspection"
)]
pub async fn inspect_channel_firmware(
    channel: &Arc<HidppChannel>,
    device_index: u8,
    device_key: String,
    device_name: String,
    transport: FirmwareTransportKind,
    is_receiver: bool,
    battery_percent: Option<u8>,
    charging: bool,
) -> Result<FirmwareInventoryReport, DfuError> {
    inspect_channel_firmware_detailed(
        channel,
        device_index,
        device_key,
        device_name,
        transport,
        is_receiver,
        battery_percent,
        charging,
    )
    .await
    .map(|detailed| detailed.report)
}

/// Perform strictly read-only HID++ `0x0001` + `0x0003` inspection over an open
/// channel, returning [`ChannelFirmwareInspection`] with `model_id` and
/// bootloader/application `trPid` candidates.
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
) -> Result<ChannelFirmwareInspection, DfuError> {
    let mut device = Device::new(Arc::clone(channel), device_index)
        .await
        .map_err(|err| DfuError::Transport(format!("failed to open HID++ 2.0 device: {err}")))?;

    let feature_ids = read_channel_feature_ids(&mut device).await?;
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
        &feature_ids,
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
/// Unifying / Nano receiver (`0xFF`) so the user sees exact `RQR12` / `RQR24`
/// and `BOT` versions and Bastille / MouseJack (`CVE-2016-10761`) advisories
/// fire reliably while keeping `RawIcpFlashHardBlocked` enforced.
pub async fn inspect_unifying_receiver_firmware(
    channel: &Arc<HidppChannel>,
    device_key: String,
    device_name: String,
    receiver_pid: u16,
) -> Result<FirmwareInventoryReport, DfuError> {
    let fw_ver = channel
        .read_register(
            HIDPP10_RECEIVER_INDEX,
            UNIFYING_FW_INFO_REGISTER,
            [0x01, 0x00, 0x00],
        )
        .await
        .map_err(|err| {
            DfuError::Transport(format!("failed read-only Unifying 0xF1(0x01) query: {err}"))
        })?;
    let fw_bld = channel
        .read_register(
            HIDPP10_RECEIVER_INDEX,
            UNIFYING_FW_INFO_REGISTER,
            [0x02, 0x00, 0x00],
        )
        .await
        .map_err(|err| {
            DfuError::Transport(format!("failed read-only Unifying 0xF1(0x02) query: {err}"))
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

    let protocol_class = DfuProtocolClass::RawIcpFlashHardBlocked;
    let advisories =
        FirmwareInventoryReport::detect_security_advisories(&entities, protocol_class, false);
    Ok(FirmwareInventoryReport {
        device_key,
        device_name,
        transport: FirmwareTransportKind::UnifyingReceiver,
        is_receiver: true,
        entities,
        protocol_class,
        in_bootloader_recovery: false,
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
) -> Result<FirmwareInventoryReport, DfuError> {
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
                return Err(DfuError::Transport(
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

    let protocol_class = DfuProtocolClass::ReadOnlyOnly;
    let advisories =
        FirmwareInventoryReport::detect_security_advisories(&entities, protocol_class, false);
    Ok(FirmwareInventoryReport {
        device_key,
        device_name,
        transport: FirmwareTransportKind::Usb,
        is_receiver: true,
        entities,
        protocol_class,
        in_bootloader_recovery: false,
        battery_percent: None,
        charging: false,
        advisories,
        lvfs_guid_hint: None,
    })
}

async fn read_channel_feature_ids(device: &mut Device) -> Result<Vec<u16>, DfuError> {
    if let Some(fs_info) = device
        .root()
        .get_feature(FeatureSetFeature::ID)
        .await
        .map_err(|err| DfuError::Transport(format!("failed to resolve 0x0001 FeatureSet: {err}")))?
    {
        let feature_set = device.add_feature::<FeatureSetFeature>(fs_info.index);
        let count = feature_set
            .count()
            .await
            .map_err(|err| DfuError::Transport(format!("failed to read 0x0001 count: {err}")))?;
        let mut ids = Vec::with_capacity(usize::from(count));
        for index in 1..=count {
            match feature_set.get_feature(index).await {
                Ok(entry) => ids.push(entry.id),
                Err(Hidpp20Error::Feature(ErrorType::InvalidArgument)) => {}
                Err(err) => {
                    return Err(DfuError::Transport(format!(
                        "failed to read 0x0001 feature index {index}: {err}"
                    )));
                }
            }
        }
        return Ok(ids);
    }

    // Minimal bootloaders occasionally omit 0x0001 FeatureSet while still
    // answering read-only 0x0000 Root getFeature probes.
    let probe_ids = [
        DfuResumableFeature::ID,
        BOLT_FEATURE_ID,
        SIGNED_FEATURE_ID,
        DfuFeature::ID,
        LEGACY_DFU_CONTROL_0_ID,
        LEGACY_DFU_CONTROL_1_ID,
    ];
    let mut ids = Vec::new();
    for feature_id in probe_ids {
        if device
            .root()
            .get_feature(feature_id)
            .await
            .map_err(|err| {
                DfuError::Transport(format!(
                    "failed read-only 0x0000 probe for {feature_id:#06x}: {err}"
                ))
            })?
            .is_some()
        {
            ids.push(feature_id);
        }
    }
    Ok(ids)
}

async fn read_channel_firmware_entities(
    device: &mut Device,
) -> Result<([u16; 3], Vec<(u8, DeviceEntityFirmwareInfo)>), DfuError> {
    let Some(dev_info_meta) = device
        .root()
        .get_feature(DeviceInformationFeature::ID)
        .await
        .map_err(|err| {
            DfuError::Transport(format!("failed to resolve 0x0003 DeviceInformation: {err}"))
        })?
    else {
        return Ok(([0, 0, 0], Vec::new()));
    };

    let dev_info = device.add_feature::<DeviceInformationFeature>(dev_info_meta.index);
    let info = dev_info
        .get_device_info()
        .await
        .map_err(|err| DfuError::Transport(format!("failed to read 0x0003 device info: {err}")))?;

    let mut entities = Vec::with_capacity(usize::from(info.entity_count));
    for entity_index in 0..info.entity_count {
        match dev_info.get_fw_info(entity_index).await {
            Ok(fw) => entities.push((entity_index, fw)),
            Err(Hidpp20Error::Feature(_) | Hidpp20Error::UnsupportedResponse) => {}
            Err(err) => {
                return Err(DfuError::Transport(format!(
                    "failed to read 0x0003 firmware entity {entity_index}: {err}"
                )));
            }
        }
    }
    Ok((info.model_id, entities))
}

/// Exit bootloader recovery mode on a live HID++ channel by sending
/// `0x00d0::restart(entity_index)` under a sealed `SignedBootloaderD0` permit.
///
/// Pass [`hidpp::feature::dfu::RESTART_ALL_ENTITIES`] (`0xFF`) to restart all
/// entities back into the installed application firmware.
pub async fn exit_bootloader_recovery(
    channel: &Arc<HidppChannel>,
    device_index: u8,
    entity_index: u8,
    device_key: String,
) -> Result<(), DfuError> {
    let report = inspect_channel_firmware(
        channel,
        device_index,
        device_key.clone(),
        device_key.clone(),
        FirmwareTransportKind::Unknown,
        false,
        None,
        false,
    )
    .await?;

    if !report.in_bootloader_recovery {
        return Err(DfuError::NotInBootloaderMode { device_key });
    }
    if report.protocol_class != DfuProtocolClass::SignedBootloaderD0 {
        return Err(DfuError::FirewallDenied(WriteError::ForbiddenFeature {
            feature_id: DfuFeature::ID,
        }));
    }

    let permit = issue_dfu_permit(device_key, DfuProtocolClass::SignedBootloaderD0)?;
    authorize_dfu_feature(&permit, DfuFeature::ID)?;

    let root = RootFeature::new(Arc::clone(channel), device_index, 0);
    let feature_info = root
        .get_feature(DfuFeature::ID)
        .await
        .map_err(|err| DfuError::Transport(format!("failed to resolve 0x00d0 for recovery: {err}")))?
        .ok_or(DfuError::FeatureUnsupported {
            feature_id: DfuFeature::ID,
        })?;

    let dfu = DfuFeature::new(Arc::clone(channel), device_index, feature_info.index);
    dfu.restart(entity_index)
        .await
        .map_err(|err| DfuError::Transport(format!("0x00d0 restart failed during recovery: {err}")))
}

/// Exit bootloader recovery mode through any [`DfuD0Transport`] (live HID++ or
/// simulated fault-injection transport), recording the recovery in `journal`
/// and returning the confirmed post-restart application firmware version.
pub async fn exit_bootloader_recovery_with_transport<T>(
    transport: &mut T,
    report: &FirmwareInventoryReport,
    entity_index: u8,
    journal: &DfuJournal,
) -> Result<String, DfuError>
where
    T: DfuD0Transport + ?Sized,
{
    if !report.in_bootloader_recovery {
        return Err(DfuError::NotInBootloaderMode {
            device_key: report.device_key.clone(),
        });
    }
    if report.protocol_class != DfuProtocolClass::SignedBootloaderD0 {
        return Err(DfuError::FirewallDenied(WriteError::ForbiddenFeature {
            feature_id: DfuFeature::ID,
        }));
    }

    let permit = issue_dfu_permit(
        report.device_key.clone(),
        DfuProtocolClass::SignedBootloaderD0,
    )?;
    authorize_dfu_feature(&permit, DfuFeature::ID)?;

    journal.log_phase(
        report,
        "",
        "ExitBootloaderRecovery",
        format!("Sending 0x00d0 restart(0x{entity_index:02x}) to exit bootloader recovery mode"),
    )?;
    transport.restart_entity(&permit, entity_index).await?;
    let restored_version = transport.verify_post_restart_version().await?;
    journal.log_phase(
        report,
        "",
        "BootloaderRecoveryExited",
        format!("Device exited bootloader recovery and returned to firmware {restored_version}"),
    )?;
    Ok(restored_version)
}

/// Live HID++ 2.0 channel adapter implementing [`DfuD0Transport`] for
/// `0x00c2`/`0x00c3` + `0x00d0` chip-signed bootloader devices.
pub struct HidppD0Transport {
    channel: Arc<HidppChannel>,
    device_index: u8,
    dfu_feature: Option<DfuFeature>,
    status_rx: Option<mpsc::UnboundedReceiver<DfuStatusPacket>>,
    status_listener: Option<MessageListenerGuard>,
    reopener: Option<ChannelReopener>,
    event_timeout: Duration,
    post_restart_timeout: Duration,
}

impl HidppD0Transport {
    /// Create a live `0x00d0` DFU transport bound to `(channel, device_index)`.
    #[must_use]
    pub fn new(channel: Arc<HidppChannel>, device_index: u8) -> Self {
        Self {
            channel,
            device_index,
            dfu_feature: None,
            status_rx: None,
            status_listener: None,
            reopener: None,
            event_timeout: DEFAULT_STATUS_EVENT_TIMEOUT,
            post_restart_timeout: DEFAULT_POST_RESTART_TIMEOUT,
        }
    }

    /// Configure an asynchronous channel reopener invoked across device reboots
    /// so Direct USB and Direct BLE devices seamlessly rebind after OS handle
    /// disconnect or bootloader USB PID transitions.
    #[must_use]
    pub fn with_channel_reopener(mut self, reopener: ChannelReopener) -> Self {
        self.reopener = Some(reopener);
        self
    }

    /// Override the timeout used when waiting for `0x00d0` `onDfuStatus` events.
    #[must_use]
    pub const fn with_event_timeout(mut self, timeout: Duration) -> Self {
        self.event_timeout = timeout;
        self
    }

    /// Override the timeout used when waiting for `0x0003` readback after reboot.
    #[must_use]
    pub const fn with_post_restart_timeout(mut self, timeout: Duration) -> Self {
        self.post_restart_timeout = timeout;
        self
    }

    async fn try_reopen_channel(&mut self) {
        let Some(reopener) = self.reopener.as_mut() else {
            return;
        };
        if let Ok(Some((new_channel, new_device_index))) = reopener().await
            && (!Arc::ptr_eq(&self.channel, &new_channel)
                || self.device_index != new_device_index)
        {
            self.dfu_feature = None;
            self.status_rx = None;
            self.status_listener = None;
            self.channel = new_channel;
            self.device_index = new_device_index;
        }
    }

    async fn ensure_dfu_feature(&mut self) -> Result<&DfuFeature, DfuError> {
        if self.dfu_feature.is_none() {
            let root = RootFeature::new(Arc::clone(&self.channel), self.device_index, 0);
            let info = root
                .get_feature(DfuFeature::ID)
                .await
                .map_err(|err| {
                    DfuError::Transport(format!("failed to resolve 0x00d0 Dfu feature: {err}"))
                })?
                .ok_or(DfuError::FeatureUnsupported {
                    feature_id: DfuFeature::ID,
                })?;

            let feature_index = info.index;
            let device_index = self.device_index;
            let (tx, rx) = mpsc::unbounded_channel();
            let listener = self.channel.add_msg_listener_guarded(move |raw, matched| {
                if matched {
                    return;
                }
                let msg = v20::Message::from(raw);
                let header = msg.header();
                if header.device_index != device_index
                    || header.feature_index != feature_index
                    || header.software_id.to_lo() != 0
                    || msg.payload_len() < D0_STATUS_MIN_PAYLOAD_LEN
                {
                    return;
                }
                if let Some(pkt) =
                    DfuStatusPacket::decode(header.function_id.to_lo(), &msg.extend_payload())
                {
                    let _ = tx.send(pkt);
                }
            });

            self.dfu_feature = Some(DfuFeature::new(
                Arc::clone(&self.channel),
                self.device_index,
                feature_index,
            ));
            self.status_rx = Some(rx);
            self.status_listener = Some(listener);
        }

        self.dfu_feature.as_ref().ok_or(DfuError::FeatureUnsupported {
            feature_id: DfuFeature::ID,
        })
    }
}

impl DfuD0Transport for HidppD0Transport {
    fn prepare_bootloader<'a>(
        &'a mut self,
        permit: &'a DfuExecutionPermit,
        magic_key: [u8; 3],
    ) -> BoxFuture<'a, Result<u16, DfuError>> {
        Box::pin(async move {
            let root = RootFeature::new(Arc::clone(&self.channel), self.device_index, 0);

            if let Some(bolt_info) = root
                .get_feature(BOLT_FEATURE_ID)
                .await
                .map_err(|err| DfuError::Transport(format!("failed to probe 0x00c3: {err}")))?
            {
                authorize_dfu_feature(permit, BOLT_FEATURE_ID)?;
                let bolt = DfuControlBoltFeature::new(
                    Arc::clone(&self.channel),
                    self.device_index,
                    bolt_info.index,
                );
                let current = bolt.get_dfu_control().await.ok();
                let timeout_secs = current
                    .map(|state| u16::from(state.dfu_control_timeout_secs))
                    .filter(|secs| *secs > 0)
                    .unwrap_or(DEFAULT_BOOTLOADER_TIMEOUT_SECS);
                if current.is_some_and(DfuControlState::reboots_immediately) {
                    // action_type == 0: target reboots into bootloader immediately
                    // without sending a HID++ reply.
                    bolt.set_dfu_control_no_reply(true, 0, magic_key)
                        .await
                        .map_err(|err| {
                            DfuError::Transport(format!(
                                "0x00c3 immediate setDfuControl failed: {err}"
                            ))
                        })?;
                } else if let Err(err) = bolt.set_dfu_control(true, 0, magic_key).await {
                    // Some Bolt devices reboot immediately even when status omits
                    // action_type; tolerate reply failure if 0x00d0 is already live.
                    if !matches!(root.get_feature(DfuFeature::ID).await, Ok(Some(_))) {
                        return Err(DfuError::Transport(format!(
                            "0x00c3 setDfuControl failed: {err}"
                        )));
                    }
                }
                return Ok(timeout_secs);
            }

            if let Some(signed_info) = root
                .get_feature(SIGNED_FEATURE_ID)
                .await
                .map_err(|err| DfuError::Transport(format!("failed to probe 0x00c2: {err}")))?
            {
                authorize_dfu_feature(permit, SIGNED_FEATURE_ID)?;
                let signed = DfuControlSignedFeature::new(
                    Arc::clone(&self.channel),
                    self.device_index,
                    signed_info.index,
                );
                let current = signed.get_dfu_control().await.ok();
                if current.is_some_and(|state| state.dfu_not_available) {
                    return Err(DfuError::Transport(
                        "device reported 0x00c2 DFU mode is currently unavailable (notAvail bit set)"
                            .to_owned(),
                    ));
                }
                let timeout_secs = current
                    .map(|state| u16::from(state.dfu_control_timeout_secs))
                    .filter(|secs| *secs > 0)
                    .unwrap_or(DEFAULT_BOOTLOADER_TIMEOUT_SECS);
                if let Err(err) = signed.set_dfu_control(true, 0, magic_key).await
                    && !matches!(root.get_feature(DfuFeature::ID).await, Ok(Some(_)))
                {
                    return Err(DfuError::Transport(format!(
                        "0x00c2 setDfuControl failed: {err}"
                    )));
                }
                return Ok(timeout_secs);
            }

            Err(DfuError::FeatureUnsupported {
                feature_id: SIGNED_FEATURE_ID,
            })
        })
    }

    fn wait_for_bootloader_reconnect(
        &mut self,
        timeout_secs: u16,
    ) -> BoxFuture<'_, Result<(), DfuError>> {
        Box::pin(async move {
            self.dfu_feature = None;
            self.status_rx = None;
            self.status_listener = None;

            let deadline = Instant::now() + Duration::from_secs(u64::from(timeout_secs.max(1)));
            while Instant::now() < deadline {
                if !self.channel.is_connected() {
                    self.try_reopen_channel().await;
                }
                if self.channel.is_connected() {
                    let root = RootFeature::new(Arc::clone(&self.channel), self.device_index, 0);
                    if let Ok(Some(_)) = root.get_feature(DfuFeature::ID).await {
                        return Ok(());
                    }
                }
                self.try_reopen_channel().await;
                if self.channel.is_connected() {
                    let root = RootFeature::new(Arc::clone(&self.channel), self.device_index, 0);
                    if let Ok(Some(_)) = root.get_feature(DfuFeature::ID).await {
                        return Ok(());
                    }
                }
                tokio::time::sleep(RECONNECT_POLL_INTERVAL).await;
            }
            Err(DfuError::BootloaderReconnectTimeout { timeout_secs })
        })
    }

    fn send_dfu_start<'a>(
        &'a mut self,
        permit: &'a DfuExecutionPermit,
        header: [u8; 16],
    ) -> BoxFuture<'a, Result<DfuStatusPacket, DfuError>> {
        Box::pin(async move {
            authorize_dfu_feature(permit, DfuFeature::ID)?;
            let dfu = self.ensure_dfu_feature().await?;
            dfu.dfu_start(header)
                .await
                .map_err(|err| DfuError::Transport(format!("0x00d0 dfuStart failed: {err}")))
        })
    }

    fn send_dfu_data<'a>(
        &'a mut self,
        permit: &'a DfuExecutionPermit,
        seq_mod_4: u8,
        chunk: [u8; 16],
    ) -> BoxFuture<'a, Result<DfuStatusPacket, DfuError>> {
        Box::pin(async move {
            authorize_dfu_feature(permit, DfuFeature::ID)?;
            let dfu = self.ensure_dfu_feature().await?;
            dfu.send_data_packet(seq_mod_4, chunk)
                .await
                .map_err(|err| DfuError::Transport(format!("0x00d0 sendData failed: {err}")))
        })
    }

    fn wait_for_status_event(&mut self) -> BoxFuture<'_, Result<DfuStatusPacket, DfuError>> {
        Box::pin(async move {
            let timeout = self.event_timeout;
            let Some(rx) = self.status_rx.as_mut() else {
                return Err(DfuError::Transport(
                    "0x00d0 status event listener is not initialized".to_owned(),
                ));
            };
            match tokio::time::timeout(timeout, rx.recv()).await {
                Ok(Some(packet)) => Ok(packet),
                Ok(None) => Err(DfuError::Transport(
                    "0x00d0 status event stream closed unexpectedly".to_owned(),
                )),
                Err(_) => Err(DfuError::Transport(
                    "timed out waiting for 0x00d0 onDfuStatus event".to_owned(),
                )),
            }
        })
    }

    fn restart_entity<'a>(
        &'a mut self,
        permit: &'a DfuExecutionPermit,
        entity_index: u8,
    ) -> BoxFuture<'a, Result<(), DfuError>> {
        Box::pin(async move {
            authorize_dfu_feature(permit, DfuFeature::ID)?;
            let dfu = self.ensure_dfu_feature().await?;
            dfu.restart(entity_index)
                .await
                .map_err(|err| DfuError::Transport(format!("0x00d0 restart failed: {err}")))
        })
    }

    fn verify_post_restart_version(&mut self) -> BoxFuture<'_, Result<String, DfuError>> {
        Box::pin(async move {
            self.dfu_feature = None;
            self.status_rx = None;
            self.status_listener = None;
            poll_post_restart_version(
                &mut self.channel,
                &mut self.device_index,
                self.reopener.as_mut(),
                self.post_restart_timeout,
            )
            .await
        })
    }
}

/// Live HID++ 2.0 channel adapter implementing [`DfuD1Transport`] for `0x00d1`
/// dual-bank resumable RDFU devices.
pub struct HidppD1Transport {
    channel: Arc<HidppChannel>,
    device_index: u8,
    resumable_feature: Option<DfuResumableFeature>,
    status_rx: Option<mpsc::UnboundedReceiver<ResumableDfuStatus>>,
    status_listener: Option<MessageListenerGuard>,
    reopener: Option<ChannelReopener>,
    post_restart_timeout: Duration,
}

impl HidppD1Transport {
    /// Create a live `0x00d1` resumable DFU transport bound to
    /// `(channel, device_index)`.
    #[must_use]
    pub fn new(channel: Arc<HidppChannel>, device_index: u8) -> Self {
        Self {
            channel,
            device_index,
            resumable_feature: None,
            status_rx: None,
            status_listener: None,
            reopener: None,
            post_restart_timeout: DEFAULT_POST_RESTART_TIMEOUT,
        }
    }

    /// Configure an asynchronous channel reopener invoked across bank-switch
    /// reboots so Direct USB and Direct BLE devices rebind after OS handle
    /// disconnect.
    #[must_use]
    pub fn with_channel_reopener(mut self, reopener: ChannelReopener) -> Self {
        self.reopener = Some(reopener);
        self
    }

    /// Override the timeout used when waiting for `0x0003` readback after bank switch.
    #[must_use]
    pub const fn with_post_restart_timeout(mut self, timeout: Duration) -> Self {
        self.post_restart_timeout = timeout;
        self
    }

    async fn ensure_resumable_feature(&mut self) -> Result<&DfuResumableFeature, DfuError> {
        if self.resumable_feature.is_none() {
            let root = RootFeature::new(Arc::clone(&self.channel), self.device_index, 0);
            let info = root
                .get_feature(DfuResumableFeature::ID)
                .await
                .map_err(|err| {
                    DfuError::Transport(format!("failed to resolve 0x00d1 DfuResumable: {err}"))
                })?
                .ok_or(DfuError::FeatureUnsupported {
                    feature_id: DfuResumableFeature::ID,
                })?;

            let feature_index = info.index;
            let device_index = self.device_index;
            let (tx, rx) = mpsc::unbounded_channel();
            let listener = self.channel.add_msg_listener_guarded(move |raw, matched| {
                if matched {
                    return;
                }
                let msg = v20::Message::from(raw);
                let header = msg.header();
                if header.device_index != device_index
                    || header.feature_index != feature_index
                    || header.software_id.to_lo() != 0
                    || msg.payload_len() < D1_STATUS_MIN_PAYLOAD_LEN
                {
                    return;
                }
                if let Some(ResumableDfuEvent::Status(status)) =
                    ResumableDfuEvent::decode(header.function_id.to_lo(), &msg.extend_payload())
                {
                    let _ = tx.send(status);
                }
            });

            self.resumable_feature = Some(DfuResumableFeature::new(
                Arc::clone(&self.channel),
                self.device_index,
                feature_index,
            ));
            self.status_rx = Some(rx);
            self.status_listener = Some(listener);
        }
        self.resumable_feature
            .as_ref()
            .ok_or(DfuError::FeatureUnsupported {
                feature_id: DfuResumableFeature::ID,
            })
    }
}

impl DfuD1Transport for HidppD1Transport {
    fn get_capabilities<'a>(
        &'a mut self,
        permit: &'a DfuExecutionPermit,
    ) -> BoxFuture<'a, Result<ResumableDfuCapabilities, DfuError>> {
        Box::pin(async move {
            authorize_dfu_feature(permit, DfuResumableFeature::ID)?;
            let feature = self.ensure_resumable_feature().await?;
            feature.get_capabilities().await.map_err(|err| {
                DfuError::Transport(format!("0x00d1 getCapabilities failed: {err}"))
            })
        })
    }

    fn get_status<'a>(
        &'a mut self,
        permit: &'a DfuExecutionPermit,
        fw_entity: u8,
    ) -> BoxFuture<'a, Result<ResumableDfuStatus, DfuError>> {
        Box::pin(async move {
            authorize_dfu_feature(permit, DfuResumableFeature::ID)?;
            let feature = self.ensure_resumable_feature().await?;
            feature
                .get_dfu_status(fw_entity)
                .await
                .map_err(|err| DfuError::Transport(format!("0x00d1 getDfuStatus failed: {err}")))
        })
    }

    fn start_dfu<'a>(
        &'a mut self,
        permit: &'a DfuExecutionPermit,
        fw_entity: u8,
        magic: [u8; 10],
    ) -> BoxFuture<'a, Result<ResumableDfuStatus, DfuError>> {
        Box::pin(async move {
            authorize_dfu_feature(permit, DfuResumableFeature::ID)?;
            let feature = self.ensure_resumable_feature().await?;
            feature
                .start_dfu(fw_entity, magic)
                .await
                .map_err(|err| DfuError::Transport(format!("0x00d1 startDfu failed: {err}")))
        })
    }

    fn transfer_dfu_data<'a>(
        &'a mut self,
        permit: &'a DfuExecutionPermit,
        data: [u8; 16],
    ) -> BoxFuture<'a, Result<ResumableDfuStatus, DfuError>> {
        Box::pin(async move {
            authorize_dfu_feature(permit, DfuResumableFeature::ID)?;
            let feature = self.ensure_resumable_feature().await?;
            feature
                .transfer_dfu_data(data)
                .await
                .map_err(|err| DfuError::Transport(format!("0x00d1 transferDfuData failed: {err}")))
        })
    }

    fn wait_for_status_event(
        &mut self,
        wait_ms: u16,
    ) -> BoxFuture<'_, Result<Option<ResumableDfuStatus>, DfuError>> {
        Box::pin(async move {
            let Some(rx) = self.status_rx.as_mut() else {
                return Ok(None);
            };
            // Be tolerant of early RDFU firmware requiring up to 3x the hinted wait.
            let timeout_ms = u64::from(wait_ms).saturating_mul(3).clamp(200, 15_000);
            match tokio::time::timeout(Duration::from_millis(timeout_ms), rx.recv()).await {
                Ok(Some(status)) => Ok(Some(status)),
                Ok(None) | Err(_) => Ok(None),
            }
        })
    }

    fn switch_firmware<'a>(
        &'a mut self,
        permit: &'a DfuExecutionPermit,
        fw_entity: u8,
        defer: bool,
        force: bool,
    ) -> BoxFuture<'a, Result<(), DfuError>> {
        Box::pin(async move {
            authorize_dfu_feature(permit, DfuResumableFeature::ID)?;
            let feature = self.ensure_resumable_feature().await?;
            feature
                .switch_firmware(fw_entity, defer, force)
                .await
                .map_err(|err| DfuError::Transport(format!("0x00d1 applyDfu failed: {err}")))
        })
    }

    fn verify_post_restart_version(&mut self) -> BoxFuture<'_, Result<String, DfuError>> {
        Box::pin(async move {
            self.resumable_feature = None;
            self.status_rx = None;
            self.status_listener = None;
            poll_post_restart_version(
                &mut self.channel,
                &mut self.device_index,
                self.reopener.as_mut(),
                self.post_restart_timeout,
            )
            .await
        })
    }
}

async fn try_read_active_main_version(
    channel: &Arc<HidppChannel>,
    device_index: u8,
) -> Option<String> {
    if !channel.is_connected() {
        return None;
    }
    let mut device = Device::new(Arc::clone(channel), device_index).await.ok()?;
    let (_, raw_entities) = read_channel_firmware_entities(&mut device).await.ok()?;
    for (_, info) in raw_entities {
        let kind = FirmwareEntityKind::from_entity_type_byte(u8::from(info.entity_type));
        if info.active && kind == FirmwareEntityKind::MainApplication {
            return Some(format!(
                "{:02}.{:02}.{:04}",
                info.firmware_number, info.revision, info.build
            ));
        }
    }
    None
}

async fn poll_post_restart_version(
    channel: &mut Arc<HidppChannel>,
    device_index: &mut u8,
    mut reopener: Option<&mut ChannelReopener>,
    timeout: Duration,
) -> Result<String, DfuError> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if !channel.is_connected()
            && let Some(reopen) = reopener.as_deref_mut()
            && let Ok(Some((new_ch, new_idx))) = reopen().await
        {
            *channel = new_ch;
            *device_index = new_idx;
        }
        if let Some(ver) = try_read_active_main_version(channel, *device_index).await {
            return Ok(ver);
        }
        if let Some(reopen) = reopener.as_deref_mut()
            && let Ok(Some((new_ch, new_idx))) = reopen().await
        {
            let changed = !Arc::ptr_eq(channel, &new_ch) || *device_index != new_idx;
            *channel = new_ch;
            *device_index = new_idx;
            if changed
                && let Some(ver) = try_read_active_main_version(channel, *device_index).await
            {
                return Ok(ver);
            }
        }
        tokio::time::sleep(RECONNECT_POLL_INTERVAL).await;
    }

    Err(DfuError::Transport(
        "timed out waiting for post-restart 0x0003 main application version".to_owned(),
    ))
}
