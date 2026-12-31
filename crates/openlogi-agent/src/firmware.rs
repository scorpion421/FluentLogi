//! Strictly read-only firmware inspection and manual-only LVFS catalog lookup.
//!
//! FluentLogi never writes to device flash memory or enters bootloader mode.
//! This module reads HID++ `0x0003` (`DeviceInformation`) and read-only
//! HID++ 1.0 receiver registers (`0xF1` Unifying / `0xF4` Logi Bolt), and
//! optionally queries the public LVFS metadata catalog only when explicitly
//! triggered by the user.

use std::fmt::Write as _;
use std::io::Read as _;
use std::sync::Arc;
use std::time::Duration;

use flate2::read::GzDecoder;
use openlogi_agent_core::orchestrator::{FirmwareDeviceTarget, Orchestrator, SharedHandles};
use openlogi_core::firmware::lvfs::parse_lvfs_catalog_xml;
use openlogi_core::firmware::{
    FirmwareInventoryReport, FirmwareTransportKind, LvfsUpdateCandidate,
};
use openlogi_device::firmware_inspect::{
    ChannelFirmwareInspection, inspect_bolt_receiver_firmware, inspect_channel_firmware_detailed,
    inspect_unifying_receiver_firmware,
};
use tokio::sync::Mutex;
use tracing::debug;

/// Official LVFS Zstandard-compressed AppStream firmware catalog URL.
///
/// STRICT PRIVACY INVARIANT: fetched ONLY when the user explicitly triggers
/// `check_lvfs_updates` (GUI button or `fluentlogi firmware check`). Zero
/// background timers, zero serial numbers, and zero `unit_id` values are ever
/// transmitted.
pub const LVFS_CATALOG_URL: &str = "https://cdn.fwupd.org/downloads/firmware.xml.zst";

/// Explicit User-Agent sent for manual LVFS catalog requests (`cdn.fwupd.org`
/// rejects generic HTTP library user agents with HTTP 403).
const LVFS_USER_AGENT: &str = concat!("FluentLogi/", env!("CARGO_PKG_VERSION"));

/// Upper bound (`64 MiB`) on decompressed LVFS `firmware.xml` size.
const MAX_LVFS_XML_BYTES: u64 = 64 * 1024 * 1024;

/// Upper bound (`32 MiB`) on compressed LVFS catalog download size.
const MAX_LVFS_COMPRESSED_BYTES: u64 = 32 * 1024 * 1024;

/// HTTP timeout for manual LVFS catalog fetches.
const LVFS_HTTP_TIMEOUT: Duration = Duration::from_secs(30);

/// Timeout waiting to open a HID++ channel during read-only inspection.
const INSPECT_CHANNEL_TIMEOUT: Duration = Duration::from_secs(3);

/// Standard RFC 4122 DNS namespace UUID (`6ba7b810-9dad-11d1-80b4-00c04fd430c8`)
/// used by fwupd / LVFS to compute flashed-firmware GUIDs.
const FWUPD_DNS_NAMESPACE: [u8; 16] = [
    0x6b, 0xa7, 0xb8, 0x10, 0x9d, 0xad, 0x11, 0xd1, 0x80, 0xb4, 0x00, 0xc0, 0x4f, 0xd4, 0x30, 0xc8,
];

/// Decompress a Zstandard or gzip LVFS catalog stream into a UTF-8 string while
/// enforcing `max_bytes`.
fn decompress_lvfs_catalog_capped(compressed: &[u8], max_bytes: u64) -> Result<String, String> {
    let mut raw = Vec::new();
    if compressed.starts_with(&[0x1F, 0x8B]) {
        let mut decoder = GzDecoder::new(compressed);
        decoder
            .by_ref()
            .take(max_bytes.saturating_add(1))
            .read_to_end(&mut raw)
            .map_err(|err| format!("failed to decompress gzip LVFS firmware catalog: {err}"))?;
    } else {
        let mut decoder = zstd::stream::read::Decoder::new(compressed)
            .map_err(|err| format!("failed to initialize zstd LVFS catalog decoder: {err}"))?;
        decoder
            .by_ref()
            .take(max_bytes.saturating_add(1))
            .read_to_end(&mut raw)
            .map_err(|err| format!("failed to decompress zstd LVFS firmware catalog: {err}"))?;
    }
    if u64::try_from(raw.len()).unwrap_or(u64::MAX) > max_bytes {
        return Err(format!(
            "decompressed LVFS catalog exceeded {max_bytes} byte safety limit"
        ));
    }
    String::from_utf8(raw)
        .map_err(|err| format!("LVFS firmware catalog is not valid UTF-8: {err}"))
}

/// Download and parse the public LVFS `firmware.xml.zst` catalog for `report`.
///
/// STRICT PRIVACY INVARIANT: called ONLY on explicit user action. Sends a plain
/// HTTPS GET for the static public catalog and filters locally using only public
/// model GUIDs (never serial numbers or `unit_id` values).
fn fetch_lvfs_updates_with_guids(
    report: &FirmwareInventoryReport,
    match_guids: &[String],
) -> Result<Vec<LvfsUpdateCandidate>, String> {
    if match_guids.is_empty() {
        return Ok(Vec::new());
    }

    let config = ureq::Agent::config_builder()
        .timeout_global(Some(LVFS_HTTP_TIMEOUT))
        .build();
    let agent: ureq::Agent = config.into();
    let response = agent
        .get(LVFS_CATALOG_URL)
        .header("User-Agent", LVFS_USER_AGENT)
        .header("Accept-Encoding", "identity")
        .call()
        .map_err(|err| format!("failed to fetch LVFS catalog from {LVFS_CATALOG_URL}: {err}"))?;

    let mut compressed = Vec::new();
    response
        .into_body()
        .into_reader()
        .take(MAX_LVFS_COMPRESSED_BYTES.saturating_add(1))
        .read_to_end(&mut compressed)
        .map_err(|err| format!("failed to read LVFS catalog response: {err}"))?;
    if u64::try_from(compressed.len()).unwrap_or(u64::MAX) > MAX_LVFS_COMPRESSED_BYTES {
        return Err(format!(
            "compressed LVFS catalog exceeded {MAX_LVFS_COMPRESSED_BYTES} byte safety limit"
        ));
    }
    let xml = decompress_lvfs_catalog_capped(&compressed, MAX_LVFS_XML_BYTES)?;
    Ok(parse_lvfs_catalog_xml(
        &xml,
        match_guids,
        &report.device_name,
    ))
}

/// Collect deduplicated fwupd-compatible model GUIDs across Logitech LVFS
/// instance-ID schemes (`HIDRAW\VEN_046D&MOD_<12hex>`, `UFY\VID_046D&PID_<4hex>`,
/// `USB\VID_046D&PID_<4hex>`, `HIDRAW\VEN_046D&DEV_<4hex>`, and
/// `BLUETOOTH\VID_046D&PID_<4hex>`).
#[must_use]
fn collect_lvfs_guids_for_target(
    target: Option<&FirmwareDeviceTarget>,
    report: &FirmwareInventoryReport,
    model_id: [u16; 3],
    candidate_pids: &[u16],
) -> Vec<String> {
    let vid = target
        .map(|t| t.vendor_id)
        .filter(|&v| v != 0)
        .unwrap_or(openlogi_hid::LOGITECH_VENDOR_ID);
    let mut guids = Vec::new();
    let mut push_unique = |guid: String| {
        if !guid.is_empty() && !guids.iter().any(|existing: &String| existing == &guid) {
            guids.push(guid);
        }
    };

    if let Some(hint) = report.lvfs_guid_hint.as_deref() {
        push_unique(hint.trim().to_ascii_lowercase());
    }

    let [m0, m1, m2] = model_id;
    if m0 != 0 || m1 != 0 || m2 != 0 {
        push_unique(fwupd_guid_v5(&format!(
            "HIDRAW\\VEN_{vid:04X}&MOD_{m0:04X}{m1:04X}{m2:04X}"
        )));
    }

    let mut pids = Vec::new();
    let mut push_pid = |pid: u16| {
        if pid != 0 && !pids.contains(&pid) {
            pids.push(pid);
        }
    };
    if let Some(t) = target {
        if let Some(wpid) = t.wpid {
            push_pid(wpid);
        }
        push_pid(t.product_id);
    }
    for &pid in candidate_pids {
        push_pid(pid);
    }
    for entity in &report.entities {
        if let Some(pid) = entity.transport_pid {
            push_pid(pid);
        }
    }

    for pid in pids {
        push_unique(fwupd_guid_v5(&format!("USB\\VID_{vid:04X}&PID_{pid:04X}")));
        push_unique(fwupd_guid_v5(&format!("UFY\\VID_{vid:04X}&PID_{pid:04X}")));
        push_unique(fwupd_guid_v5(&format!(
            "HIDRAW\\VEN_{vid:04X}&DEV_{pid:04X}"
        )));
        push_unique(fwupd_guid_v5(&format!(
            "BLUETOOTH\\VID_{vid:04X}&PID_{pid:04X}"
        )));
        for entity in &report.entities {
            push_unique(fwupd_guid_v5(&format!(
                "HIDRAW\\VEN_{vid:04X}&DEV_{pid:04X}&ENT_{:02X}",
                entity.entity_index
            )));
        }
    }

    guids
}

/// Derive a primary fwupd-compatible model GUID hint from public `0x0003`
/// `model_id` / VID / PID / WPID metadata (never serial numbers or `unit_id`).
#[must_use]
fn derive_primary_lvfs_guid(
    target: &FirmwareDeviceTarget,
    report: &FirmwareInventoryReport,
    model_id: [u16; 3],
) -> Option<String> {
    let vid = target.vendor_id;
    if vid == 0 {
        return None;
    }
    let [m0, m1, m2] = model_id;
    if !target.is_receiver && (m0 != 0 || m1 != 0 || m2 != 0) {
        return Some(fwupd_guid_v5(&format!(
            "HIDRAW\\VEN_{vid:04X}&MOD_{m0:04X}{m1:04X}{m2:04X}"
        )));
    }
    let pid = target
        .wpid
        .or_else(|| {
            report
                .active_main_entity()
                .and_then(|entity| entity.transport_pid)
        })
        .unwrap_or(target.product_id);
    if pid == 0 {
        return None;
    }
    let instance_id = if target.is_receiver || target.transport == FirmwareTransportKind::Usb {
        format!("USB\\VID_{vid:04X}&PID_{pid:04X}")
    } else if target.transport == FirmwareTransportKind::UnifyingReceiver {
        format!("UFY\\VID_{vid:04X}&PID_{pid:04X}")
    } else if target.transport == FirmwareTransportKind::BluetoothDirect {
        format!("BLUETOOTH\\VID_{vid:04X}&PID_{pid:04X}")
    } else {
        format!("HIDRAW\\VEN_{vid:04X}&DEV_{pid:04X}")
    };
    Some(fwupd_guid_v5(&instance_id))
}

/// Compute a lowercase RFC 4122 UUIDv5 string using the fwupd DNS namespace.
#[must_use]
fn fwupd_guid_v5(instance_id: &str) -> String {
    let mut input = Vec::with_capacity(FWUPD_DNS_NAMESPACE.len() + instance_id.len());
    input.extend_from_slice(&FWUPD_DNS_NAMESPACE);
    input.extend_from_slice(instance_id.as_bytes());
    let digest = sha1_digest(&input);

    let mut uuid = [0u8; 16];
    uuid.copy_from_slice(&digest[..16]);
    uuid[6] = (uuid[6] & 0x0f) | 0x50;
    uuid[8] = (uuid[8] & 0x3f) | 0x80;

    let mut out = String::with_capacity(36);
    for (idx, byte) in uuid.iter().enumerate() {
        if matches!(idx, 4 | 6 | 8 | 10) {
            out.push('-');
        }
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// Pure-Rust FIPS 180-4 SHA-1 used exclusively for RFC 4122 UUIDv5 model GUID
/// derivation.
#[must_use]
fn sha1_digest(data: &[u8]) -> [u8; 20] {
    let mut h0: u32 = 0x6745_2301;
    let mut h1: u32 = 0xEFCD_AB89;
    let mut h2: u32 = 0x98BA_DCFE;
    let mut h3: u32 = 0x1032_5476;
    let mut h4: u32 = 0xC3D2_E1F0;

    let bit_len = u64::try_from(data.len()).unwrap_or(0).wrapping_mul(8);
    let mut msg = Vec::with_capacity(data.len() + 72);
    msg.extend_from_slice(data);
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for block in msg.as_chunks::<64>().0 {
        let mut schedule = [0u32; 80];
        for (idx, word) in block.as_chunks::<4>().0.iter().enumerate() {
            schedule[idx] = u32::from_be_bytes(*word);
        }
        for idx in 16..80 {
            schedule[idx] = (schedule[idx - 3]
                ^ schedule[idx - 8]
                ^ schedule[idx - 14]
                ^ schedule[idx - 16])
                .rotate_left(1);
        }

        let mut reg_a = h0;
        let mut reg_b = h1;
        let mut reg_c = h2;
        let mut reg_d = h3;
        let mut reg_e = h4;

        for (round, &word) in schedule.iter().enumerate() {
            let (round_f, round_k) = match round {
                0..=19 => ((reg_b & reg_c) | ((!reg_b) & reg_d), 0x5A82_7999_u32),
                20..=39 => (reg_b ^ reg_c ^ reg_d, 0x6ED9_EBA1_u32),
                40..=59 => (
                    (reg_b & reg_c) | (reg_b & reg_d) | (reg_c & reg_d),
                    0x8F1B_BCDC_u32,
                ),
                _ => (reg_b ^ reg_c ^ reg_d, 0xCA62_C1D6_u32),
            };
            let temp = reg_a
                .rotate_left(5)
                .wrapping_add(round_f)
                .wrapping_add(reg_e)
                .wrapping_add(round_k)
                .wrapping_add(word);
            reg_e = reg_d;
            reg_d = reg_c;
            reg_c = reg_b.rotate_left(30);
            reg_b = reg_a;
            reg_a = temp;
        }

        h0 = h0.wrapping_add(reg_a);
        h1 = h1.wrapping_add(reg_b);
        h2 = h2.wrapping_add(reg_c);
        h3 = h3.wrapping_add(reg_d);
        h4 = h4.wrapping_add(reg_e);
    }

    let mut out = [0u8; 20];
    out[0..4].copy_from_slice(&h0.to_be_bytes());
    out[4..8].copy_from_slice(&h1.to_be_bytes());
    out[8..12].copy_from_slice(&h2.to_be_bytes());
    out[12..16].copy_from_slice(&h3.to_be_bytes());
    out[16..20].copy_from_slice(&h4.to_be_bytes());
    out
}

/// Agent-side strictly read-only firmware inspector and manual LVFS lookup service.
pub struct FirmwareManager {
    orchestrator: Arc<Mutex<Orchestrator>>,
    shared: SharedHandles,
}

impl FirmwareManager {
    /// Construct a new read-only firmware manager bound to the agent's
    /// orchestrator and shared hardware handles.
    #[must_use]
    pub fn new(orchestrator: Arc<Mutex<Orchestrator>>, shared: SharedHandles) -> Arc<Self> {
        Arc::new(Self {
            orchestrator,
            shared,
        })
    }

    /// Perform strictly read-only firmware inspection for one device
    /// (`Some(device_key)`) or all connected receivers and HID++ peripherals
    /// (`None`).
    pub async fn inspect_firmware(
        &self,
        device_key: Option<String>,
    ) -> Result<Vec<FirmwareInventoryReport>, String> {
        let targets = self.resolve_targets(device_key.as_deref()).await?;
        let mut reports = Vec::with_capacity(targets.len());
        for target in targets {
            reports.push(self.inspect_single_target(&target).await);
        }
        Ok(reports)
    }

    /// Explicitly fetch public LVFS firmware metadata for `device_key`
    /// (read-only informational lookup; never downloads or flashes firmware).
    pub async fn check_lvfs_updates(
        &self,
        device_key: String,
    ) -> Result<Vec<LvfsUpdateCandidate>, String> {
        let (target, detailed) = self.inspect_one_target_detailed(&device_key).await?;
        let match_guids = collect_lvfs_guids_for_target(
            Some(&target),
            &detailed.report,
            detailed.model_id,
            &detailed.candidate_pids,
        );
        let report = detailed.report;
        tokio::task::spawn_blocking(move || fetch_lvfs_updates_with_guids(&report, &match_guids))
            .await
            .map_err(|err| format!("LVFS lookup task failed: {err}"))?
    }

    async fn resolve_targets(
        &self,
        device_key: Option<&str>,
    ) -> Result<Vec<FirmwareDeviceTarget>, String> {
        let all_targets = self.orchestrator.lock().await.firmware_device_targets();
        let Some(wanted) = device_key.map(str::trim).filter(|s| !s.is_empty()) else {
            return Ok(all_targets);
        };
        let matched: Vec<FirmwareDeviceTarget> = all_targets
            .into_iter()
            .filter(|t| t.device_key.eq_ignore_ascii_case(wanted))
            .collect();
        if matched.is_empty() {
            return Err(format!(
                "Device '{wanted}' was not found in live inventory"
            ));
        }
        Ok(matched)
    }

    async fn inspect_one_target_detailed(
        &self,
        device_key: &str,
    ) -> Result<(FirmwareDeviceTarget, ChannelFirmwareInspection), String> {
        let mut targets = self.resolve_targets(Some(device_key)).await?;
        let Some(target) = targets.pop() else {
            return Err(format!(
                "Device '{device_key}' was not found in live inventory"
            ));
        };
        let detailed = self.inspect_single_target_detailed(&target).await;
        Ok((target, detailed))
    }

    async fn inspect_single_target(&self, target: &FirmwareDeviceTarget) -> FirmwareInventoryReport {
        self.inspect_single_target_detailed(target).await.report
    }

    async fn inspect_single_target_detailed(
        &self,
        target: &FirmwareDeviceTarget,
    ) -> ChannelFirmwareInspection {
        if !target.online || (target.hidpp10 && !target.is_receiver) {
            return wrap_fallback_inspection(target);
        }

        let _io_lease = self.shared.receiver_access.acquire_for_io().await;
        let open_result = tokio::time::timeout(
            INSPECT_CHANNEL_TIMEOUT,
            self.shared.channel_pool.open(&target.route),
        )
        .await;

        let channel = match open_result {
            Ok(Ok(Some(channel))) => channel,
            Ok(Ok(None)) => {
                debug!(
                    device_key = %target.device_key,
                    route = %target.route,
                    "no open HID++ channel available for read-only firmware inspection"
                );
                return wrap_fallback_inspection(target);
            }
            Ok(Err(error)) => {
                debug!(
                    device_key = %target.device_key,
                    %error,
                    "failed to open HID++ channel for read-only firmware inspection"
                );
                return wrap_fallback_inspection(target);
            }
            Err(_) => {
                debug!(
                    device_key = %target.device_key,
                    "timed out opening HID++ channel for read-only firmware inspection"
                );
                return wrap_fallback_inspection(target);
            }
        };

        inspect_open_target_channel(target, &channel).await
    }
}

fn wrap_target_report(
    target: &FirmwareDeviceTarget,
    report: FirmwareInventoryReport,
) -> ChannelFirmwareInspection {
    ChannelFirmwareInspection {
        report,
        model_id: [0, 0, 0],
        candidate_pids: if target.product_id != 0 {
            vec![target.product_id]
        } else {
            Vec::new()
        },
    }
}

fn wrap_fallback_inspection(target: &FirmwareDeviceTarget) -> ChannelFirmwareInspection {
    let mut report = FirmwareInventoryReport {
        device_key: target.device_key.clone(),
        device_name: target.device_name.clone(),
        transport: target.transport,
        is_receiver: target.is_receiver,
        entities: Vec::new(),
        in_bootloader_mode: false,
        battery_percent: target.battery_percent,
        charging: target.charging,
        advisories: Vec::new(),
        lvfs_guid_hint: None,
    };
    report.lvfs_guid_hint = derive_primary_lvfs_guid(target, &report, [0, 0, 0]);
    wrap_target_report(target, report)
}

async fn inspect_open_target_channel(
    target: &FirmwareDeviceTarget,
    channel: &Arc<hidpp::channel::HidppChannel>,
) -> ChannelFirmwareInspection {
    if target.is_receiver && target.is_unifying_receiver {
        return match tokio::time::timeout(
            INSPECT_CHANNEL_TIMEOUT,
            inspect_unifying_receiver_firmware(
                channel,
                target.device_key.clone(),
                target.device_name.clone(),
                target.product_id,
            ),
        )
        .await
        {
            Ok(Ok(mut report)) => {
                report.lvfs_guid_hint = derive_primary_lvfs_guid(target, &report, [0, 0, 0]);
                wrap_target_report(target, report)
            }
            _ => wrap_fallback_inspection(target),
        };
    }

    match tokio::time::timeout(
        INSPECT_CHANNEL_TIMEOUT,
        inspect_channel_firmware_detailed(
            channel,
            target.device_index,
            target.device_key.clone(),
            target.device_name.clone(),
            target.transport,
            target.is_receiver,
            target.battery_percent,
            target.charging,
        ),
    )
    .await
    {
        Ok(Ok(mut detailed)) => {
            detailed.report.lvfs_guid_hint =
                derive_primary_lvfs_guid(target, &detailed.report, detailed.model_id);
            detailed
        }
        _ if target.is_receiver => {
            match tokio::time::timeout(
                INSPECT_CHANNEL_TIMEOUT,
                inspect_bolt_receiver_firmware(
                    channel,
                    target.device_key.clone(),
                    target.device_name.clone(),
                    target.product_id,
                ),
            )
            .await
            {
                Ok(Ok(mut report)) => {
                    report.lvfs_guid_hint = derive_primary_lvfs_guid(target, &report, [0, 0, 0]);
                    wrap_target_report(target, report)
                }
                _ => wrap_fallback_inspection(target),
            }
        }
        Ok(Err(error)) => {
            debug!(
                device_key = %target.device_key,
                %error,
                "read-only 0x0003 firmware inspection failed; returning fallback report"
            );
            wrap_fallback_inspection(target)
        }
        Err(_) => {
            debug!(
                device_key = %target.device_key,
                "read-only 0x0003 firmware inspection timed out; returning fallback report"
            );
            wrap_fallback_inspection(target)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fwupd_guid_v5_matches_known_unifying_rqr12_vector() {
        assert_eq!(
            fwupd_guid_v5("USB\\VID_046D&PID_C52B"),
            "77d843f7-682c-57e8-8e29-584f5b4f52a1"
        );
    }

    #[test]
    fn decompress_lvfs_catalog_handles_gzip_and_zstd() {
        use flate2::Compression;
        use flate2::write::GzEncoder;
        use std::io::Write as _;

        let sample = "<components></components>";
        let mut gz = GzEncoder::new(Vec::new(), Compression::default());
        gz.write_all(sample.as_bytes()).expect("gz write");
        let gz_bytes = gz.finish().expect("gz finish");
        assert_eq!(
            decompress_lvfs_catalog_capped(&gz_bytes, 1024).expect("gz decode"),
            sample
        );

        let zst_bytes = zstd::stream::encode_all(sample.as_bytes(), 3).expect("zst encode");
        assert_eq!(
            decompress_lvfs_catalog_capped(&zst_bytes, 1024).expect("zst decode"),
            sample
        );
    }
}
