//! Firmware inspection, manual-only LVFS catalog lookup, Windows host power &
//! standby protection, foreign Logitech process detection, and hardware-signed
//! DFU session coordination (`PLAN-FL-0150-FIRMWARE-DFU` Option 2).

use std::fmt::Write as _;
use std::io::Read as _;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use flate2::read::GzDecoder;
use hidpp::feature::CreatableFeature as _;
use hidpp::feature::dfu::{DfuFeature, DfuStatusPacket, RESTART_ALL_ENTITIES};
use hidpp::feature::root::RootFeature;
use openlogi_agent_core::dfu_guard::{DfuQuiescentGuard, FirmwareDeviceTarget};
use openlogi_agent_core::orchestrator::{Orchestrator, SharedHandles};
use openlogi_agent_core::receiver_access::ExclusiveAccessReason;
use openlogi_core::firmware::verify::{load_and_verify_bundle, parse_lvfs_catalog_xml};
use openlogi_core::firmware::{
    BootloaderRecoveryAction, DfuPreflightCheck, DfuPreflightReport, DfuProgressPhase,
    DfuProtocolClass, DfuSessionStatus, FirmwareInventoryReport, FirmwareTransportKind,
    LvfsUpdateCandidate,
};
use openlogi_device::DeviceRoute;
use openlogi_device::dfu::{
    BoxFuture, ChannelFirmwareInspection, ChannelReopener, DfuD0Transport, DfuError,
    DfuFirmwareImage, DfuJournal, DfuSessionConfig, DfuSessionOutcome, HidppD0Transport,
    HidppD1Transport, PreflightHostContext, confirm_d1_bank_switch, evaluate_preflight,
    execute_d0_session, execute_d1_transfer, exit_bootloader_recovery,
    filter_conflicting_processes, inspect_bolt_receiver_firmware,
    inspect_channel_firmware_detailed, inspect_unifying_receiver_firmware, now_utc_iso8601,
};
use openlogi_device::write_guard::DfuExecutionPermit;
use openlogi_ipc::FirmwareVerificationResult;
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System};
use tokio::sync::{Mutex, Notify, oneshot};
use tracing::{debug, info, warn};

/// Official LVFS Zstandard-compressed AppStream firmware catalog URL.
///
/// NOTE: `firmware.xml.gz` on LVFS is a legacy stub with zero Logitech entries;
/// the active Logitech catalog is published in `firmware.xml.zst` (and `.xz`).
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

/// Upper bound (`32 MiB`) on compressed LVFS `firmware.xml.gz` download size.
const MAX_LVFS_COMPRESSED_BYTES: u64 = 32 * 1024 * 1024;

/// HTTP timeout for manual LVFS catalog fetches.
const LVFS_HTTP_TIMEOUT: Duration = Duration::from_secs(30);

/// Timeout waiting to open a HID++ channel during read-only inspection.
const INSPECT_CHANNEL_TIMEOUT: Duration = Duration::from_secs(3);

/// Timeout waiting for an exclusive receiver lease before starting DFU.
const DFU_RECEIVER_LEASE_TIMEOUT: Duration = Duration::from_secs(8);

/// Standard RFC 4122 DNS namespace UUID (`6ba7b810-9dad-11d1-80b4-00c04fd430c8`)
/// used by fwupd / LVFS to compute flashed-firmware GUIDs.
const FWUPD_DNS_NAMESPACE: [u8; 16] = [
    0x6b, 0xa7, 0xb8, 0x10, 0x9d, 0xad, 0x11, 0xd1, 0x80, 0xb4, 0x00, 0xc0, 0x4f, 0xd4, 0x30, 0xc8,
];

static NEXT_DFU_SESSION_SEQ: AtomicU64 = AtomicU64::new(1);

/// Detect running host processes whose executable names match Logitech's
/// conflicting host daemons (`CONFLICTING_LOGITECH_PROCESSES`), case-insensitively.
#[must_use]
pub fn detect_conflicting_logitech_processes() -> Vec<String> {
    let mut system = System::new();
    system.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing(),
    );
    let names = system
        .processes()
        .values()
        .map(|proc_info| proc_info.name().to_string_lossy().into_owned());
    filter_conflicting_processes(names)
}

/// Pure decoder for Win32 `SYSTEM_POWER_STATUS` fields into `(on_ac_power, battery_percent)`.
#[must_use]
pub const fn parse_windows_power_status(
    ac_line_status: u8,
    battery_flag: u8,
    battery_life_percent: u8,
) -> (bool, Option<u8>) {
    // Desktop / workstation with no internal battery (`BatteryFlag & 128 != 0`, excluding 255 = unknown).
    if battery_flag != 255 && (battery_flag & 128) != 0 {
        return (true, None);
    }
    let on_ac_power = ac_line_status == 1;
    let battery_percent = if battery_life_percent <= 100 {
        Some(battery_life_percent)
    } else {
        None
    };
    (on_ac_power, battery_percent)
}

/// Query the host machine's power source and battery charge level.
///
/// Returns `(on_ac_power, battery_percent)`:
/// - Desktop with no system battery -> `(true, None)`.
/// - AC-connected laptop -> `(true, Some(pct))` (or `(true, None)` if unreadable).
/// - Battery-powered laptop -> `(false, Some(pct))`.
#[cfg(target_os = "windows")]
#[expect(
    unsafe_code,
    reason = "Win32 GetSystemPowerStatus FFI to enforce host battery and AC power preflight gates"
)]
#[must_use]
pub fn query_host_power() -> (bool, Option<u8>) {
    use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};

    let mut status = SYSTEM_POWER_STATUS {
        ACLineStatus: 0,
        BatteryFlag: 0,
        BatteryLifePercent: 255,
        SystemStatusFlag: 0,
        BatteryLifeTime: 0,
        BatteryFullLifeTime: 0,
    };
    // SAFETY: `status` is a valid, aligned, stack-allocated `SYSTEM_POWER_STATUS`
    // struct with exclusive mutable pointer access for the duration of the call.
    let ok = unsafe { GetSystemPowerStatus(&raw mut status) };
    if ok == 0 {
        warn!("GetSystemPowerStatus failed; failing closed for host power check");
        return (false, None);
    }
    parse_windows_power_status(
        status.ACLineStatus,
        status.BatteryFlag,
        status.BatteryLifePercent,
    )
}

/// Non-Windows fallback for host power inspection.
#[cfg(not(target_os = "windows"))]
#[must_use]
pub fn query_host_power() -> (bool, Option<u8>) {
    (true, None)
}

/// RAII standby-prevention guard for active DFU sessions.
///
/// On Windows, spawns a dedicated helper thread that calls
/// `SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED)` and holds the
/// execution state on that same thread until `Drop`, then calls
/// `SetThreadExecutionState(ES_CONTINUOUS)` on the same thread before exiting.
/// Keeping both calls on one dedicated OS thread avoids Tokio async worker
/// thread migration leaving execution state pinned.
pub struct SystemAwakeGuard {
    #[cfg(target_os = "windows")]
    release_tx: Option<std::sync::mpsc::Sender<()>>,
    #[cfg(target_os = "windows")]
    worker: Option<std::thread::JoinHandle<()>>,
}

impl SystemAwakeGuard {
    /// Acquire a system-awake guard preventing Modern Standby / sleep until
    /// dropped.
    #[cfg(target_os = "windows")]
    #[must_use]
    pub fn acquire() -> Self {
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let worker = std::thread::Builder::new()
            .name("fluentlogi-dfu-awake".to_owned())
            .spawn(move || {
                set_thread_awake_state(true);
                let _ = release_rx.recv();
                set_thread_awake_state(false);
            })
            .ok();
        if worker.is_none() {
            warn!("could not spawn DFU standby-prevention thread");
        }
        Self {
            release_tx: Some(release_tx),
            worker,
        }
    }

    /// Acquire a no-op system-awake guard on non-Windows hosts.
    #[cfg(not(target_os = "windows"))]
    #[must_use]
    pub const fn acquire() -> Self {
        Self {}
    }
}

#[cfg(target_os = "windows")]
impl Drop for SystemAwakeGuard {
    fn drop(&mut self) {
        drop(self.release_tx.take());
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(target_os = "windows")]
#[expect(
    unsafe_code,
    reason = "Win32 SetThreadExecutionState FFI to prevent Modern Standby / sleep during DFU"
)]
fn set_thread_awake_state(keep_awake: bool) {
    use windows_sys::Win32::System::Power::{
        ES_CONTINUOUS, ES_SYSTEM_REQUIRED, SetThreadExecutionState,
    };

    let flags = if keep_awake {
        ES_CONTINUOUS | ES_SYSTEM_REQUIRED
    } else {
        ES_CONTINUOUS
    };
    // SAFETY: `SetThreadExecutionState` accepts a pure bitmask of execution
    // state flags with no pointer arguments or memory safety preconditions.
    let previous = unsafe { SetThreadExecutionState(flags) };
    if previous == 0 {
        warn!(keep_awake, "SetThreadExecutionState returned 0");
    }
}

/// Collect live host preflight context (conflicting Logitech processes + host
/// AC/battery status).
#[must_use]
pub fn collect_preflight_host_context(confirm_receiver_disconnect: bool) -> PreflightHostContext {
    let active_conflicting_processes = detect_conflicting_logitech_processes();
    let (host_on_ac_power, host_battery_percent) = query_host_power();
    PreflightHostContext {
        active_conflicting_processes,
        host_on_ac_power,
        host_battery_percent,
        confirm_receiver_disconnect,
    }
}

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

/// Collect deduplicated fwupd-compatible model GUIDs across all Logitech LVFS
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
    // RFC 4122 version 5 (SHA-1) and variant 1 (10xx).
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
/// derivation (never for cryptographic bundle verification, which uses SHA-256).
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

/// Whether `phase` permits safe user cancellation without leaving flash memory
/// partially written.
#[must_use]
pub const fn is_phase_cancellable(phase: &DfuProgressPhase) -> bool {
    matches!(
        phase,
        DfuProgressPhase::Preflight
            | DfuProgressPhase::QuiescingAgent
            | DfuProgressPhase::WaitingForPhysicalPowerCycle { .. }
            | DfuProgressPhase::AwaitingBankSwitchConfirm { .. }
    )
}

/// Decision delivered over the `0x00d1` bank-switch confirmation oneshot channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BankSwitchDecision {
    Confirm,
    Cancel,
}

/// Live cancellation and `0x00d1` bank-switch control handles for the active
/// DFU session.
struct ActiveSessionControl {
    session_id: String,
    cancel_flag: Arc<AtomicBool>,
    cancel_notify: Arc<Notify>,
    bank_switch_tx: Option<oneshot::Sender<BankSwitchDecision>>,
}

/// Adapter around [`HidppD0Transport`] that honors cancellation strictly while
/// waiting for the physical power cycle (`WaitingForPhysicalPowerCycle`), and
/// NEVER aborts once flash packet transfer begins.
struct CancellableD0Transport {
    inner: HidppD0Transport,
    cancel_flag: Arc<AtomicBool>,
    cancel_notify: Arc<Notify>,
}

impl DfuD0Transport for CancellableD0Transport {
    fn prepare_bootloader<'a>(
        &'a mut self,
        permit: &'a DfuExecutionPermit,
        magic_key: [u8; 3],
    ) -> BoxFuture<'a, Result<u16, DfuError>> {
        self.inner.prepare_bootloader(permit, magic_key)
    }

    fn wait_for_bootloader_reconnect(
        &mut self,
        timeout_secs: u16,
    ) -> BoxFuture<'_, Result<(), DfuError>> {
        Box::pin(async move {
            if self.cancel_flag.load(Ordering::Acquire) {
                return Err(DfuError::Transport(
                    "Firmware update cancelled by user before bootloader reconnect".to_owned(),
                ));
            }
            let notified = self.cancel_notify.notified();
            tokio::select! {
                res = self.inner.wait_for_bootloader_reconnect(timeout_secs) => res,
                () = notified => Err(DfuError::Transport(
                    "Firmware update cancelled by user while waiting for physical power cycle"
                        .to_owned(),
                )),
            }
        })
    }

    fn send_dfu_start<'a>(
        &'a mut self,
        permit: &'a DfuExecutionPermit,
        header: [u8; 16],
    ) -> BoxFuture<'a, Result<DfuStatusPacket, DfuError>> {
        self.inner.send_dfu_start(permit, header)
    }

    fn send_dfu_data<'a>(
        &'a mut self,
        permit: &'a DfuExecutionPermit,
        seq_mod_4: u8,
        chunk: [u8; 16],
    ) -> BoxFuture<'a, Result<DfuStatusPacket, DfuError>> {
        self.inner.send_dfu_data(permit, seq_mod_4, chunk)
    }

    fn wait_for_status_event(&mut self) -> BoxFuture<'_, Result<DfuStatusPacket, DfuError>> {
        self.inner.wait_for_status_event()
    }

    fn restart_entity<'a>(
        &'a mut self,
        permit: &'a DfuExecutionPermit,
        entity_index: u8,
    ) -> BoxFuture<'a, Result<(), DfuError>> {
        self.inner.restart_entity(permit, entity_index)
    }

    fn verify_post_restart_version(&mut self) -> BoxFuture<'_, Result<String, DfuError>> {
        self.inner.verify_post_restart_version()
    }
}

/// Agent-side firmware inspector and hardware-signed DFU session coordinator.
pub struct FirmwareManager {
    orchestrator: Arc<Mutex<Orchestrator>>,
    shared: SharedHandles,
    status: Arc<StdMutex<Option<DfuSessionStatus>>>,
    active_control: Arc<StdMutex<Option<ActiveSessionControl>>>,
}

impl FirmwareManager {
    /// Construct a new firmware runtime manager bound to the agent's
    /// orchestrator and shared hardware handles.
    #[must_use]
    pub fn new(orchestrator: Arc<Mutex<Orchestrator>>, shared: SharedHandles) -> Arc<Self> {
        Arc::new(Self {
            orchestrator,
            shared,
            status: Arc::new(StdMutex::new(None)),
            active_control: Arc::new(StdMutex::new(None)),
        })
    }

    /// Return the latest live DFU session status, or `None` when idle.
    #[must_use]
    pub fn firmware_status(&self) -> Option<DfuSessionStatus> {
        self.status
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Perform strictly read-only firmware inspection for one device
    /// (`Some(device_key)`) or all connected receivers and HID++ peripherals
    /// (`None`).
    pub async fn inspect_firmware(
        &self,
        device_key: Option<String>,
    ) -> Result<Vec<FirmwareInventoryReport>, String> {
        if self.shared.is_dfu_quiescent() {
            return Err("Cannot inspect firmware while a DFU session is active".to_owned());
        }
        let targets = self.resolve_targets(device_key.as_deref()).await?;
        let mut reports = Vec::with_capacity(targets.len());
        for target in targets {
            reports.push(self.inspect_single_target(&target).await);
        }
        Ok(reports)
    }

    /// Explicitly fetch LVFS firmware update candidates for `device_key`.
    pub async fn check_lvfs_updates(
        &self,
        device_key: String,
    ) -> Result<Vec<LvfsUpdateCandidate>, String> {
        if self.shared.is_dfu_quiescent() {
            return Err("Cannot check LVFS updates while a DFU session is active".to_owned());
        }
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

    /// Verify a local `.cab` or `.dfu` bundle against `device_key`'s live
    /// firmware inventory and evaluate all 10 preflight safety gates with ZERO
    /// hardware writes.
    pub async fn verify_firmware_bundle(
        &self,
        device_key: String,
        bundle_path: String,
        confirm_receiver_disconnect: bool,
    ) -> Result<FirmwareVerificationResult, String> {
        let (_, detailed) = self.inspect_one_target_detailed(&device_key).await?;
        let loaded = load_bundle_blocking(bundle_path).await?;
        let host = collect_host_context_blocking(confirm_receiver_disconnect).await?;
        let mut preflight = evaluate_preflight(&loaded.meta, &detailed.report, &host);
        enforce_rdfu_model_id_preflight(
            &mut preflight,
            loaded.rdfu_model_id.as_deref(),
            detailed.model_id_hex12().as_deref(),
        );
        Ok(FirmwareVerificationResult {
            bundle: loaded.meta,
            preflight,
        })
    }

    /// Start a hardware-signed `0x00d0` or `0x00d1` DFU session for
    /// `device_key` using `bundle_path`.
    pub async fn start_firmware_update(
        &self,
        device_key: String,
        bundle_path: String,
        confirm_receiver_disconnect: bool,
    ) -> Result<DfuSessionStatus, String> {
        if self.shared.is_dfu_quiescent() {
            return Err("Another firmware DFU session is already active".to_owned());
        }

        let (target, detailed) = self.inspect_one_target_detailed(&device_key).await?;
        let device_model_id = detailed.model_id_hex12();
        let candidate_pids = detailed.candidate_pids;
        let report = detailed.report;
        let loaded = load_bundle_blocking(bundle_path).await?;
        let host = collect_host_context_blocking(confirm_receiver_disconnect).await?;
        let mut preflight = evaluate_preflight(&loaded.meta, &report, &host);
        enforce_rdfu_model_id_preflight(
            &mut preflight,
            loaded.rdfu_model_id.as_deref(),
            device_model_id.as_deref(),
        );
        if !preflight.ready {
            return Err(format!(
                "Firmware update blocked by preflight checks: {}",
                preflight.blocking_reasons.join("; ")
            ));
        }

        let quiescent_guard = self
            .shared
            .acquire_dfu_quiescent_guard()
            .map_err(|err| err.to_string())?;
        let journal_path = openlogi_core::paths::dfu_journal_path()
            .map_err(|err| format!("failed to resolve dfu-journal.jsonl path: {err}"))?;
        let session_id = mint_session_id();
        let initial_status = DfuSessionStatus {
            session_id: session_id.clone(),
            device_key: report.device_key.clone(),
            device_name: report.device_name.clone(),
            phase: DfuProgressPhase::QuiescingAgent,
            protocol_class: report.protocol_class,
            started_at_utc: now_utc_iso8601(),
            journal_path: journal_path.display().to_string(),
            can_cancel: true,
        };

        let cancel_flag = Arc::new(AtomicBool::new(false));
        let cancel_notify = Arc::new(Notify::new());
        self.register_session(
            initial_status.clone(),
            ActiveSessionControl {
                session_id: session_id.clone(),
                cancel_flag: Arc::clone(&cancel_flag),
                cancel_notify: Arc::clone(&cancel_notify),
                bank_switch_tx: None,
            },
        );

        let image = DfuFirmwareImage {
            meta: loaded.meta,
            dfu_header: loaded.dfu_header,
            dfu_payload: loaded.dfu_payload,
            rdfu_blocks: loaded.rdfu_blocks,
            rdfu_model_id: loaded.rdfu_model_id,
            device_model_id,
        };
        let status_cell = Arc::clone(&self.status);
        let control_cell = Arc::clone(&self.active_control);
        let shared = self.shared.clone();

        tokio::spawn(async move {
            run_dfu_session_task(
                session_id,
                target,
                candidate_pids,
                report,
                image,
                host,
                journal_path,
                quiescent_guard,
                shared,
                status_cell,
                control_cell,
                cancel_flag,
                cancel_notify,
            )
            .await;
        });

        Ok(initial_status)
    }

    /// Explicitly confirm activating Bank B on a `0x00d1` dual-bank DFU session
    /// currently paused at [`DfuProgressPhase::AwaitingBankSwitchConfirm`].
    pub fn confirm_firmware_bank_switch(&self, session_id: &str) -> Result<DfuSessionStatus, String> {
        let bank_tx = {
            let mut control_guard = self
                .active_control
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let Some(control) = control_guard.as_mut() else {
                return Err(format!("No active DFU session matching '{session_id}'"));
            };
            if control.session_id != session_id {
                return Err(format!(
                    "DFU session '{session_id}' does not match active session '{}'",
                    control.session_id
                ));
            }
            control.bank_switch_tx.take().ok_or_else(|| {
                format!("DFU session '{session_id}' is not awaiting bank-switch confirmation")
            })?
        };

        let updated = {
            let mut status_guard = self.status.lock().unwrap_or_else(PoisonError::into_inner);
            let Some(status) = status_guard.as_mut() else {
                return Err(format!("DFU session '{session_id}' status is unavailable"));
            };
            if !matches!(
                status.phase,
                DfuProgressPhase::AwaitingBankSwitchConfirm { .. }
            ) {
                return Err(format!(
                    "DFU session '{session_id}' is not in AwaitingBankSwitchConfirm phase"
                ));
            }
            status.phase = DfuProgressPhase::RestartingDevice;
            status.can_cancel = false;
            status.clone()
        };

        if bank_tx.send(BankSwitchDecision::Confirm).is_err() {
            return Err(format!(
                "DFU session '{session_id}' worker closed before accepting bank-switch confirmation"
            ));
        }

        Ok(updated)
    }

    /// Cancel an active DFU session strictly while `can_cancel == true`
    /// (pre-transfer, waiting for physical power cycle, or awaiting bank switch).
    ///
    /// Permanently refuses cancellation during critical write, signature
    /// verification, or reboot phases so hardware flash is never corrupted.
    pub fn cancel_firmware_update(&self, session_id: &str) -> Result<bool, String> {
        {
            let status_guard = self.status.lock().unwrap_or_else(PoisonError::into_inner);
            let Some(status) = status_guard.as_ref() else {
                return Ok(false);
            };
            if status.session_id != session_id {
                return Ok(false);
            }
            if !status.phase.is_active() {
                return Ok(false);
            }
            if !status.can_cancel
                || !is_phase_cancellable(&status.phase)
                || status.phase.is_critical_write_phase()
            {
                return Err(format!(
                    "Cannot cancel DFU session '{session_id}' during non-cancellable phase {:?}",
                    status.phase
                ));
            }
        }

        let mut control_guard = self
            .active_control
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let Some(control) = control_guard.as_mut() else {
            return Ok(false);
        };
        if control.session_id != session_id {
            return Ok(false);
        }
        control.cancel_flag.store(true, Ordering::Release);
        control.cancel_notify.notify_waiters();
        if let Some(tx) = control.bank_switch_tx.take() {
            let _ = tx.send(BankSwitchDecision::Cancel);
        }
        Ok(true)
    }

    /// Execute a bootloader recovery action (`ExitBootloader` or
    /// `ReflashBundle`) against a device currently operating in bootloader mode.
    pub async fn recover_bootloader_device(
        &self,
        device_key: String,
        action: BootloaderRecoveryAction,
    ) -> Result<DfuSessionStatus, String> {
        if self.shared.is_dfu_quiescent() {
            return Err("Another firmware DFU session is already active".to_owned());
        }

        let (target, detailed) = self.inspect_one_target_detailed(&device_key).await?;
        let journal_path = openlogi_core::paths::dfu_journal_path()
            .map_err(|err| format!("failed to resolve dfu-journal.jsonl path: {err}"))?;

        match action {
            BootloaderRecoveryAction::ExitBootloader => self.start_exit_bootloader_recovery(
                target,
                detailed.candidate_pids,
                detailed.report,
                journal_path,
            ),
            BootloaderRecoveryAction::ReflashBundle { bundle_path } => {
                self.start_reflash_bootloader_recovery(
                    target,
                    detailed,
                    bundle_path,
                    journal_path,
                )
                .await
            }
        }
    }

    fn start_exit_bootloader_recovery(
        &self,
        target: FirmwareDeviceTarget,
        candidate_pids: Vec<u16>,
        report: FirmwareInventoryReport,
        journal_path: std::path::PathBuf,
    ) -> Result<DfuSessionStatus, String> {
        if !report.in_bootloader_recovery {
            return Err(format!(
                "Device '{}' is not currently in bootloader recovery mode",
                report.device_key
            ));
        }
        if report.protocol_class != DfuProtocolClass::SignedBootloaderD0 {
            return Err(format!(
                "Bootloader exit is only supported for SignedBootloaderD0 devices (found {:?})",
                report.protocol_class
            ));
        }

        let quiescent_guard = self
            .shared
            .acquire_dfu_quiescent_guard()
            .map_err(|err| err.to_string())?;
        let session_id = mint_session_id();
        let initial_status = DfuSessionStatus {
            session_id: session_id.clone(),
            device_key: report.device_key.clone(),
            device_name: report.device_name.clone(),
            phase: DfuProgressPhase::RestartingDevice,
            protocol_class: report.protocol_class,
            started_at_utc: now_utc_iso8601(),
            journal_path: journal_path.display().to_string(),
            can_cancel: false,
        };
        self.register_session(
            initial_status.clone(),
            ActiveSessionControl {
                session_id: session_id.clone(),
                cancel_flag: Arc::new(AtomicBool::new(false)),
                cancel_notify: Arc::new(Notify::new()),
                bank_switch_tx: None,
            },
        );

        let status_cell = Arc::clone(&self.status);
        let control_cell = Arc::clone(&self.active_control);
        let shared = self.shared.clone();

        tokio::spawn(async move {
            run_exit_bootloader_task(
                session_id,
                target,
                candidate_pids,
                report,
                journal_path,
                quiescent_guard,
                shared,
                status_cell,
                control_cell,
            )
            .await;
        });

        Ok(initial_status)
    }

    async fn start_reflash_bootloader_recovery(
        &self,
        target: FirmwareDeviceTarget,
        detailed: ChannelFirmwareInspection,
        bundle_path: String,
        journal_path: std::path::PathBuf,
    ) -> Result<DfuSessionStatus, String> {
        let device_model_id = detailed.model_id_hex12();
        let candidate_pids = detailed.candidate_pids;
        let mut report = detailed.report;
        if !report.in_bootloader_recovery {
            return Err(format!(
                "Device '{}' is not currently in bootloader recovery mode",
                report.device_key
            ));
        }
        report.in_bootloader_recovery = true;

        let loaded = load_bundle_blocking(bundle_path).await?;
        let host = collect_host_context_blocking(report.is_receiver).await?;
        let preflight = evaluate_preflight(&loaded.meta, &report, &host);
        if !preflight.ready {
            return Err(format!(
                "Bootloader reflash blocked by preflight checks: {}",
                preflight.blocking_reasons.join("; ")
            ));
        }
        if report.protocol_class != DfuProtocolClass::SignedBootloaderD0 {
            return Err(format!(
                "Bootloader reflash requires SignedBootloaderD0 protocol (found {:?})",
                report.protocol_class
            ));
        }

        let quiescent_guard = self
            .shared
            .acquire_dfu_quiescent_guard()
            .map_err(|err| err.to_string())?;
        let session_id = mint_session_id();
        let initial_status = DfuSessionStatus {
            session_id: session_id.clone(),
            device_key: report.device_key.clone(),
            device_name: report.device_name.clone(),
            phase: DfuProgressPhase::QuiescingAgent,
            protocol_class: DfuProtocolClass::SignedBootloaderD0,
            started_at_utc: now_utc_iso8601(),
            journal_path: journal_path.display().to_string(),
            can_cancel: true,
        };
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let cancel_notify = Arc::new(Notify::new());
        self.register_session(
            initial_status.clone(),
            ActiveSessionControl {
                session_id: session_id.clone(),
                cancel_flag: Arc::clone(&cancel_flag),
                cancel_notify: Arc::clone(&cancel_notify),
                bank_switch_tx: None,
            },
        );

        let image = DfuFirmwareImage {
            meta: loaded.meta,
            dfu_header: loaded.dfu_header,
            dfu_payload: loaded.dfu_payload,
            rdfu_blocks: loaded.rdfu_blocks,
            rdfu_model_id: loaded.rdfu_model_id,
            device_model_id,
        };
        let status_cell = Arc::clone(&self.status);
        let control_cell = Arc::clone(&self.active_control);
        let shared = self.shared.clone();

        tokio::spawn(async move {
            run_dfu_session_task(
                session_id,
                target,
                candidate_pids,
                report,
                image,
                host,
                journal_path,
                quiescent_guard,
                shared,
                status_cell,
                control_cell,
                cancel_flag,
                cancel_notify,
            )
            .await;
        });

        Ok(initial_status)
    }

    fn register_session(&self, status: DfuSessionStatus, control: ActiveSessionControl) {
        *self.status.lock().unwrap_or_else(PoisonError::into_inner) = Some(status);
        *self
            .active_control
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(control);
    }

    async fn resolve_targets(
        &self,
        device_key: Option<&str>,
    ) -> Result<Vec<FirmwareDeviceTarget>, String> {
        let all = self.orchestrator.lock().await.firmware_device_targets();
        let Some(wanted) = device_key else {
            return Ok(all);
        };
        let matched: Vec<FirmwareDeviceTarget> = all
            .into_iter()
            .filter(|target| target.device_key.eq_ignore_ascii_case(wanted))
            .collect();
        if matched.is_empty() {
            return Err(format!("Device '{wanted}' was not found in live inventory"));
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

    /// Strictly read-only inspection of one [`FirmwareDeviceTarget`].
    async fn inspect_single_target(&self, target: &FirmwareDeviceTarget) -> FirmwareInventoryReport {
        self.inspect_single_target_detailed(target).await.report
    }

    /// Strictly read-only inspection returning [`ChannelFirmwareInspection`]
    /// across HID++ 2.0 (`0x0001` + `0x0003`), Unifying receiver (`0xF1`), and
    /// Logi Bolt receiver (`0xF4`) targets.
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
    if target.is_receiver && target.is_unifying_receiver {
        wrap_target_report(target, build_unifying_receiver_report(target))
    } else {
        wrap_target_report(target, build_readonly_fallback_report(target))
    }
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
            // Logi Bolt receiver (0xC548) in runtime mode exposes firmware
            // entities via HID++ 1.0 long register 0xF4 on device 0xFF.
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

fn enforce_rdfu_model_id_preflight(
    preflight: &mut DfuPreflightReport,
    rdfu_model_id: Option<&str>,
    device_model_id: Option<&str>,
) {
    let (Some(bundle_mid), Some(dev_mid)) = (rdfu_model_id, device_model_id) else {
        return;
    };
    if bundle_mid.eq_ignore_ascii_case(dev_mid) {
        return;
    }
    let detail =
        format!("RDFU modelId mismatch: bundle targets {bundle_mid}, device reports {dev_mid}");
    preflight.ready = false;
    if let Some(check) = preflight
        .checks
        .iter_mut()
        .find(|c| c.id == "bundle_compatibility")
    {
        check.passed = false;
        check.detail.clone_from(&detail);
    } else {
        preflight.checks.push(DfuPreflightCheck {
            id: "bundle_compatibility".to_owned(),
            passed: false,
            detail: detail.clone(),
        });
    }
    if !preflight.blocking_reasons.contains(&detail) {
        preflight.blocking_reasons.push(detail);
    }
}

fn build_unifying_receiver_report(target: &FirmwareDeviceTarget) -> FirmwareInventoryReport {
    let entities = Vec::new();
    let protocol_class = DfuProtocolClass::RawIcpFlashHardBlocked;
    let advisories =
        FirmwareInventoryReport::detect_security_advisories(&entities, protocol_class, false);
    let mut report = FirmwareInventoryReport {
        device_key: target.device_key.clone(),
        device_name: target.device_name.clone(),
        transport: FirmwareTransportKind::UnifyingReceiver,
        is_receiver: true,
        entities,
        protocol_class,
        in_bootloader_recovery: false,
        battery_percent: None,
        charging: false,
        advisories,
        lvfs_guid_hint: None,
    };
    report.lvfs_guid_hint = derive_primary_lvfs_guid(target, &report, [0, 0, 0]);
    report
}

fn build_readonly_fallback_report(target: &FirmwareDeviceTarget) -> FirmwareInventoryReport {
    let entities = Vec::new();
    let protocol_class = DfuProtocolClass::ReadOnlyOnly;
    let advisories =
        FirmwareInventoryReport::detect_security_advisories(&entities, protocol_class, false);
    let mut report = FirmwareInventoryReport {
        device_key: target.device_key.clone(),
        device_name: target.device_name.clone(),
        transport: target.transport,
        is_receiver: target.is_receiver,
        entities,
        protocol_class,
        in_bootloader_recovery: false,
        battery_percent: target.battery_percent,
        charging: target.charging,
        advisories,
        lvfs_guid_hint: None,
    };
    report.lvfs_guid_hint = derive_primary_lvfs_guid(target, &report, [0, 0, 0]);
    report
}

async fn load_bundle_blocking(
    bundle_path: String,
) -> Result<openlogi_core::firmware::verify::LoadedFirmwareBundle, String> {
    tokio::task::spawn_blocking(move || load_and_verify_bundle(Path::new(&bundle_path)))
        .await
        .map_err(|err| format!("firmware bundle verification task failed: {err}"))?
        .map_err(|err| err.to_string())
}

async fn collect_host_context_blocking(
    confirm_receiver_disconnect: bool,
) -> Result<PreflightHostContext, String> {
    tokio::task::spawn_blocking(move || collect_preflight_host_context(confirm_receiver_disconnect))
        .await
        .map_err(|err| format!("preflight host inspection task failed: {err}"))
}

fn mint_session_id() -> String {
    let unix_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let seq = NEXT_DFU_SESSION_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("dfu-{unix_secs}-{seq}")
}

fn set_session_phase(
    status_cell: &Arc<StdMutex<Option<DfuSessionStatus>>>,
    session_id: &str,
    phase: DfuProgressPhase,
) {
    let mut guard = status_cell.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(status) = guard.as_mut()
        && status.session_id == session_id
    {
        status.can_cancel = is_phase_cancellable(&phase);
        status.phase = phase;
    }
}

fn clear_active_control(
    control_cell: &Arc<StdMutex<Option<ActiveSessionControl>>>,
    session_id: &str,
) {
    let mut guard = control_cell.lock().unwrap_or_else(PoisonError::into_inner);
    if guard
        .as_ref()
        .is_some_and(|ctrl| ctrl.session_id == session_id)
    {
        *guard = None;
    }
}

async fn acquire_exclusive_dfu_channel(
    shared: &SharedHandles,
    target: &FirmwareDeviceTarget,
    device_key: &str,
) -> Result<
    (
        openlogi_agent_core::receiver_access::ExclusiveReceiverLease,
        Arc<hidpp::channel::HidppChannel>,
    ),
    String,
> {
    let receiver_lease = tokio::time::timeout(
        DFU_RECEIVER_LEASE_TIMEOUT,
        shared
            .receiver_access
            .acquire_exclusive(ExclusiveAccessReason::FirmwareUpdate),
    )
    .await
    .map_err(|_| {
        "Timed out waiting for background HID++ sessions to release the receiver".to_owned()
    })?;

    match shared.channel_pool.open(&target.route).await {
        Ok(Some(channel)) => Ok((receiver_lease, channel)),
        Ok(None) => Err(format!(
            "Could not open HID++ channel for '{device_key}' ({})",
            target.route
        )),
        Err(err) => Err(format!("Failed to open HID++ channel for DFU: {err}")),
    }
}

/// Build a [`ChannelReopener`] that seamlessly re-acquires the live HID++
/// channel across DFU device reboots (including Direct USB devices switching
/// between application PID and `0x0003` bootloader `trPid` or dedicated
/// `0x00d0` bootloader nodes, and Direct BLE reconnects).
fn build_dfu_channel_reopener(
    shared: SharedHandles,
    target: &FirmwareDeviceTarget,
    candidate_pids: Vec<u16>,
    report: &FirmwareInventoryReport,
) -> ChannelReopener {
    let expected_boot = report
        .bootloader_entity()
        .map(|b| (b.prefix.clone(), b.major, b.minor));

    let mut routes = vec![target.route.clone()];
    if let DeviceRoute::Direct {
        vendor_id,
        product_id,
    } = target.route
    {
        for pid in candidate_pids {
            if pid != 0 && pid != product_id {
                let candidate = DeviceRoute::Direct {
                    vendor_id,
                    product_id: pid,
                };
                if !routes.contains(&candidate) {
                    routes.push(candidate);
                }
            }
        }
    }

    let is_direct = matches!(target.route, DeviceRoute::Direct { .. });
    let device_index = target.device_index;

    Box::new(move || {
        let shared = shared.clone();
        let routes = routes.clone();
        let expected_boot = expected_boot.clone();
        Box::pin(async move {
            for route in &routes {
                if let Ok(Some(ch)) = shared.channel_pool.open(route).await
                    && ch.is_connected()
                {
                    return Ok(Some((ch, device_index)));
                }
            }

            if !is_direct {
                return Ok(None);
            }

            // Direct USB fallback: if the device re-enumerated under a
            // bootloader USB PID that was not pre-listed in runtime `0x0003`,
            // scan connected Logitech HID++ nodes for a non-receiver node
            // actively running in `0x00d0` bootloader recovery mode.
            let Ok(nodes) = shared.channel_pool.enumerate_hidpp_nodes().await else {
                return Ok(None);
            };
            for node in nodes {
                if node.vendor_id != openlogi_hid::LOGITECH_VENDOR_ID
                    || openlogi_hid::RECEIVERS
                        .iter()
                        .any(|r| r.product_id == node.product_id)
                {
                    continue;
                }
                let direct_route = DeviceRoute::Direct {
                    vendor_id: node.vendor_id,
                    product_id: node.product_id,
                };
                let Ok(Some(ch)) = shared.channel_pool.open(&direct_route).await else {
                    continue;
                };
                if !ch.is_connected() {
                    continue;
                }
                let root = RootFeature::new(Arc::clone(&ch), device_index, 0);
                if !matches!(root.get_feature(DfuFeature::ID).await, Ok(Some(_))) {
                    continue;
                }
                if let Ok(probed) = inspect_channel_firmware_detailed(
                    &ch,
                    device_index,
                    String::new(),
                    String::new(),
                    FirmwareTransportKind::Usb,
                    false,
                    None,
                    false,
                )
                .await
                {
                    if !probed.report.in_bootloader_recovery {
                        continue;
                    }
                    if let (Some((exp_pfx, exp_maj, exp_min)), Some(found_boot)) =
                        (expected_boot.as_ref(), probed.report.bootloader_entity())
                        && !exp_pfx.trim().is_empty()
                        && !found_boot.prefix.trim().is_empty()
                        && (!found_boot.prefix.trim().eq_ignore_ascii_case(exp_pfx.trim())
                            || (found_boot.major, found_boot.minor) != (*exp_maj, *exp_min))
                    {
                        continue;
                    }
                    return Ok(Some((ch, device_index)));
                }
            }
            Ok(None)
        })
    })
}

#[expect(
    clippy::too_many_arguments,
    reason = "background DFU worker owns the quiescent guard, awake guard, transport context, and progress cells"
)]
async fn run_dfu_session_task(
    session_id: String,
    target: FirmwareDeviceTarget,
    candidate_pids: Vec<u16>,
    report: FirmwareInventoryReport,
    image: DfuFirmwareImage,
    host: PreflightHostContext,
    journal_path: std::path::PathBuf,
    quiescent_guard: DfuQuiescentGuard,
    shared: SharedHandles,
    status_cell: Arc<StdMutex<Option<DfuSessionStatus>>>,
    control_cell: Arc<StdMutex<Option<ActiveSessionControl>>>,
    cancel_flag: Arc<AtomicBool>,
    cancel_notify: Arc<Notify>,
) {
    let _quiescent_guard = quiescent_guard;
    let _awake_guard = SystemAwakeGuard::acquire();
    let journal = DfuJournal::new(journal_path, session_id.clone());

    let (receiver_lease, channel) =
        match acquire_exclusive_dfu_channel(&shared, &target, &report.device_key).await {
            Ok(acquired) => acquired,
            Err(message) => {
                warn!(session_id = %session_id, "{message}");
                let _ = journal.log_phase(&report, &image.meta.sha256_hex, "Failed", &message);
                set_session_phase(
                    &status_cell,
                    &session_id,
                    DfuProgressPhase::Failed { message },
                );
                clear_active_control(&control_cell, &session_id);
                return;
            }
        };

    if cancel_flag.load(Ordering::Acquire) {
        let message = "Firmware update cancelled before transfer started".to_owned();
        let _ = journal.log_phase(&report, &image.meta.sha256_hex, "Cancelled", &message);
        set_session_phase(
            &status_cell,
            &session_id,
            DfuProgressPhase::Failed { message },
        );
        clear_active_control(&control_cell, &session_id);
        drop(receiver_lease);
        return;
    }

    let reopener = build_dfu_channel_reopener(shared.clone(), &target, candidate_pids, &report);

    match report.protocol_class {
        DfuProtocolClass::SignedBootloaderD0 => {
            run_d0_branch(
                &session_id,
                channel,
                target.device_index,
                reopener,
                &image,
                &report,
                &host,
                &journal,
                &status_cell,
                cancel_flag,
                cancel_notify,
            )
            .await;
        }
        DfuProtocolClass::DualBankResumableD1 => {
            run_d1_branch(
                &session_id,
                channel,
                target.device_index,
                reopener,
                &image,
                &report,
                &host,
                &journal,
                &status_cell,
                &control_cell,
            )
            .await;
        }
        other => {
            let message = format!("Unsupported DFU protocol class for flashing: {other:?}");
            set_session_phase(
                &status_cell,
                &session_id,
                DfuProgressPhase::Failed { message },
            );
        }
    }

    clear_active_control(&control_cell, &session_id);
    drop(receiver_lease);
    shared.request_receiver_rescan();
}

#[expect(
    clippy::too_many_arguments,
    reason = "executes the 0x00d0 transfer branch with live progress and cancellation hooks"
)]
async fn run_d0_branch(
    session_id: &str,
    channel: Arc<hidpp::channel::HidppChannel>,
    device_index: u8,
    reopener: ChannelReopener,
    image: &DfuFirmwareImage,
    report: &FirmwareInventoryReport,
    host: &PreflightHostContext,
    journal: &DfuJournal,
    status_cell: &Arc<StdMutex<Option<DfuSessionStatus>>>,
    cancel_flag: Arc<AtomicBool>,
    cancel_notify: Arc<Notify>,
) {
    let mut transport = CancellableD0Transport {
        inner: HidppD0Transport::new(channel, device_index).with_channel_reopener(reopener),
        cancel_flag,
        cancel_notify,
    };
    let outcome = execute_d0_session(
        &mut transport,
        image,
        report,
        host,
        journal,
        DfuSessionConfig::default(),
        |phase| set_session_phase(status_cell, session_id, phase),
    )
    .await;

    match outcome {
        Ok(DfuSessionOutcome::Completed {
            previous_version,
            new_version,
        }) => {
            info!(
                session_id,
                device = %report.device_key,
                previous_version,
                new_version,
                "0x00d0 DFU session completed"
            );
        }
        Ok(DfuSessionOutcome::RecoverableBootloader { message, .. }) => {
            warn!(session_id, device = %report.device_key, "{message}");
        }
        Ok(DfuSessionOutcome::AwaitingBankSwitchConfirm { .. }) => {}
        Err(err) => {
            let message = err.to_string();
            warn!(
                session_id,
                device = %report.device_key,
                %message,
                "0x00d0 DFU session failed"
            );
            set_session_phase(status_cell, session_id, DfuProgressPhase::Failed { message });
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "executes the 0x00d1 dual-bank transfer and explicit bank-switch confirmation handshake"
)]
async fn run_d1_branch(
    session_id: &str,
    channel: Arc<hidpp::channel::HidppChannel>,
    device_index: u8,
    reopener: ChannelReopener,
    image: &DfuFirmwareImage,
    report: &FirmwareInventoryReport,
    host: &PreflightHostContext,
    journal: &DfuJournal,
    status_cell: &Arc<StdMutex<Option<DfuSessionStatus>>>,
    control_cell: &Arc<StdMutex<Option<ActiveSessionControl>>>,
) {
    let mut transport = HidppD1Transport::new(channel, device_index).with_channel_reopener(reopener);
    let outcome = execute_d1_transfer(
        &mut transport,
        image,
        report,
        host,
        journal,
        DfuSessionConfig::default(),
        |phase| set_session_phase(status_cell, session_id, phase),
    )
    .await;

    match outcome {
        Ok(DfuSessionOutcome::AwaitingBankSwitchConfirm { entity_index, .. }) => {
            await_d1_bank_switch_confirmation(
                session_id,
                &mut transport,
                entity_index,
                image,
                report,
                host,
                journal,
                status_cell,
                control_cell,
            )
            .await;
        }
        Ok(_) => {}
        Err(err) => {
            let message = err.to_string();
            warn!(
                session_id,
                device = %report.device_key,
                %message,
                "0x00d1 resumable DFU transfer failed"
            );
            set_session_phase(status_cell, session_id, DfuProgressPhase::Failed { message });
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "awaits user confirmation over oneshot before invoking 0x00d1 switchFirmware"
)]
async fn await_d1_bank_switch_confirmation(
    session_id: &str,
    transport: &mut HidppD1Transport,
    entity_index: u8,
    image: &DfuFirmwareImage,
    report: &FirmwareInventoryReport,
    host: &PreflightHostContext,
    journal: &DfuJournal,
    status_cell: &Arc<StdMutex<Option<DfuSessionStatus>>>,
    control_cell: &Arc<StdMutex<Option<ActiveSessionControl>>>,
) {
    let (tx, rx) = oneshot::channel();
    let already_cancelled = {
        let mut guard = control_cell.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(ctrl) = guard.as_mut()
            && ctrl.session_id == session_id
        {
            if ctrl.cancel_flag.load(Ordering::Acquire) {
                true
            } else {
                ctrl.bank_switch_tx = Some(tx);
                false
            }
        } else {
            true
        }
    };

    if already_cancelled {
        let message =
            "Bank switch cancelled before confirmation; Bank A remains active.".to_owned();
        let _ = journal.log_phase(
            report,
            &image.meta.sha256_hex,
            "BankSwitchCancelled",
            &message,
        );
        set_session_phase(status_cell, session_id, DfuProgressPhase::Failed { message });
        return;
    }

    info!(
        session_id,
        device = %report.device_key,
        entity_index,
        "0x00d1 Bank B verified; waiting for explicit user bank-switch confirmation"
    );
    match rx.await {
        Ok(BankSwitchDecision::Confirm) => {
            let switched = confirm_d1_bank_switch(
                transport,
                image,
                report,
                host,
                journal,
                |phase| set_session_phase(status_cell, session_id, phase),
            )
            .await;
            if let Err(err) = switched {
                let message = err.to_string();
                warn!(
                    session_id,
                    device = %report.device_key,
                    %message,
                    "0x00d1 bank switch failed"
                );
                set_session_phase(status_cell, session_id, DfuProgressPhase::Failed { message });
            }
        }
        Ok(BankSwitchDecision::Cancel) | Err(_) => {
            let message = "Bank switch cancelled by user; Bank A remains active.".to_owned();
            let _ = journal.log_phase(
                report,
                &image.meta.sha256_hex,
                "BankSwitchCancelled",
                &message,
            );
            set_session_phase(status_cell, session_id, DfuProgressPhase::Failed { message });
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "background bootloader exit worker owns the quiescent guard, awake guard, and journal"
)]
async fn run_exit_bootloader_task(
    session_id: String,
    target: FirmwareDeviceTarget,
    candidate_pids: Vec<u16>,
    report: FirmwareInventoryReport,
    journal_path: std::path::PathBuf,
    quiescent_guard: DfuQuiescentGuard,
    shared: SharedHandles,
    status_cell: Arc<StdMutex<Option<DfuSessionStatus>>>,
    control_cell: Arc<StdMutex<Option<ActiveSessionControl>>>,
) {
    let _quiescent_guard = quiescent_guard;
    let _awake_guard = SystemAwakeGuard::acquire();
    let journal = DfuJournal::new(journal_path, session_id.clone());

    let (receiver_lease, channel) =
        match acquire_exclusive_dfu_channel(&shared, &target, &report.device_key).await {
            Ok(acquired) => acquired,
            Err(message) => {
                let _ = journal.log_phase(&report, "", "Failed", &message);
                set_session_phase(
                    &status_cell,
                    &session_id,
                    DfuProgressPhase::Failed { message },
                );
                clear_active_control(&control_cell, &session_id);
                return;
            }
        };

    let entity_index = RESTART_ALL_ENTITIES;
    let _ = journal.log_phase(
        &report,
        "",
        "ExitBootloaderRecovery",
        format!("Sending 0x00d0 restart(0x{entity_index:02x}) to exit bootloader recovery mode"),
    );

    match exit_bootloader_recovery(
        &channel,
        target.device_index,
        entity_index,
        report.device_key.clone(),
    )
    .await
    {
        Ok(()) => {
            set_session_phase(
                &status_cell,
                &session_id,
                DfuProgressPhase::VerifyingNewVersion,
            );
            let reopener =
                build_dfu_channel_reopener(shared.clone(), &target, candidate_pids, &report);
            let mut verify_transport = HidppD0Transport::new(channel, target.device_index)
                .with_channel_reopener(reopener)
                .with_post_restart_timeout(Duration::from_secs(6));
            let new_version = verify_transport
                .verify_post_restart_version()
                .await
                .unwrap_or_else(|_| "application".to_owned());
            let _ = journal.log_phase(
                &report,
                "",
                "BootloaderRecoveryExited",
                format!("Bootloader restart completed; running firmware: {new_version}"),
            );
            set_session_phase(
                &status_cell,
                &session_id,
                DfuProgressPhase::Completed {
                    previous_version: "bootloader".to_owned(),
                    new_version,
                },
            );
        }
        Err(err) => {
            let message = err.to_string();
            let _ = journal.log_phase(&report, "", "Failed", &message);
            set_session_phase(
                &status_cell,
                &session_id,
                DfuProgressPhase::Failed { message },
            );
        }
    }

    clear_active_control(&control_cell, &session_id);
    drop(receiver_lease);
    shared.request_receiver_rescan();
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;

    use flate2::Compression;
    use flate2::write::GzEncoder;
    use openlogi_agent_core::observable::ObservableState;
    use openlogi_core::config::Config;
    use openlogi_core::firmware::{
        FirmwareBundleFormat, FirmwareEntityKind, FirmwareEntityRecord, VerifiedFirmwareBundle,
    };

    use super::*;

    fn test_firmware_manager() -> Arc<FirmwareManager> {
        let observable = Arc::new(ObservableState::new("test".to_owned()));
        let orch = Orchestrator::new(Config::default(), observable);
        let shared = orch.shared();
        FirmwareManager::new(Arc::new(Mutex::new(orch)), shared)
    }

    fn seed_active_session(
        manager: &FirmwareManager,
        session_id: &str,
        phase: DfuProgressPhase,
    ) -> (Arc<AtomicBool>, Option<oneshot::Receiver<BankSwitchDecision>>) {
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let cancel_notify = Arc::new(Notify::new());
        let (bank_tx, bank_rx) = if matches!(phase, DfuProgressPhase::AwaitingBankSwitchConfirm { .. })
        {
            let (tx, rx) = oneshot::channel();
            (Some(tx), Some(rx))
        } else {
            (None, None)
        };
        let status = DfuSessionStatus {
            session_id: session_id.to_owned(),
            device_key: "dev-1".to_owned(),
            device_name: "MX Master 3S".to_owned(),
            can_cancel: is_phase_cancellable(&phase),
            phase,
            protocol_class: DfuProtocolClass::SignedBootloaderD0,
            started_at_utc: "2026-01-01T00:00:00Z".to_owned(),
            journal_path: "dfu-journal.jsonl".to_owned(),
        };
        manager.register_session(
            status,
            ActiveSessionControl {
                session_id: session_id.to_owned(),
                cancel_flag: Arc::clone(&cancel_flag),
                cancel_notify,
                bank_switch_tx: bank_tx,
            },
        );
        (cancel_flag, bank_rx)
    }

    #[test]
    fn foreign_process_filter_is_case_insensitive_and_deduplicated() {
        let detected = filter_conflicting_processes([
            "explorer.exe",
            "LOGIOPTIONSPLUS_AGENT.EXE",
            "logioptionsplus_agent.exe",
            "LGHUB_Agent.exe",
            "LogiBolt.exe",
            "notepad.exe",
        ]);
        assert_eq!(detected.len(), 3);
        assert!(
            detected
                .iter()
                .any(|p| p.eq_ignore_ascii_case("logioptionsplus_agent.exe"))
        );
        assert!(
            detected
                .iter()
                .any(|p| p.eq_ignore_ascii_case("lghub_agent.exe"))
        );
        assert!(
            detected
                .iter()
                .any(|p| p.eq_ignore_ascii_case("LogiBolt.exe"))
        );
    }

    #[test]
    fn windows_power_status_decodes_desktop_ac_and_battery_states() {
        // Desktop with no battery (`BatteryFlag & 128 != 0`).
        assert_eq!(parse_windows_power_status(1, 128, 255), (true, None));
        // Laptop on AC at 85%.
        assert_eq!(parse_windows_power_status(1, 1, 85), (true, Some(85)));
        // Laptop on battery at 20%.
        assert_eq!(parse_windows_power_status(0, 2, 20), (false, Some(20)));
        // Unknown battery flag (255) off AC with unknown percentage (255).
        assert_eq!(parse_windows_power_status(0, 255, 255), (false, None));
    }

    #[test]
    fn sha1_matches_fips_vector_and_fwupd_guid_v5_is_deterministic() {
        let digest = sha1_digest(b"abc");
        let mut hex = String::with_capacity(40);
        for byte in digest {
            let _ = write!(hex, "{byte:02x}");
        }
        assert_eq!(hex, "a9993e364706816aba3e25717850c26c9cd0d89d");

        let guid = fwupd_guid_v5("USB\\VID_046D&PID_C548");
        assert_eq!(guid.len(), 36);
        assert_eq!(guid, fwupd_guid_v5("USB\\VID_046D&PID_C548"));
        // Version nibble = 5 (index 14 in `xxxxxxxx-xxxx-5xxx-yxxx-xxxxxxxxxxxx`).
        assert_eq!(guid.as_bytes()[14], b'5');
        assert!(matches!(guid.as_bytes()[19], b'8' | b'9' | b'a' | b'b'));

        let report = FirmwareInventoryReport {
            device_key: "mx-3s".to_owned(),
            device_name: "MX Master 3S".to_owned(),
            transport: FirmwareTransportKind::BoltReceiver,
            is_receiver: false,
            entities: vec![FirmwareEntityRecord {
                entity_index: 0,
                kind: FirmwareEntityKind::MainApplication,
                prefix: "MPM".to_owned(),
                major: 22,
                minor: 1,
                build: 6,
                active: true,
                transport_pid: Some(0xB034),
            }],
            protocol_class: DfuProtocolClass::SignedBootloaderD0,
            in_bootloader_recovery: false,
            battery_percent: Some(80),
            charging: false,
            advisories: Vec::new(),
            lvfs_guid_hint: None,
        };
        let guids =
            collect_lvfs_guids_for_target(None, &report, [0xB034, 0x40A9, 0x0000], &[0xAB07]);
        assert!(
            guids.contains(&fwupd_guid_v5("HIDRAW\\VEN_046D&MOD_B03440A90000")),
            "expected HIDRAW MOD GUID in {guids:?}"
        );
        assert!(
            guids.contains(&fwupd_guid_v5("UFY\\VID_046D&PID_B034")),
            "expected UFY PID GUID in {guids:?}"
        );
    }

    #[test]
    fn catalog_decompression_handles_zstd_and_gzip_and_enforces_size_cap() {
        let payload = "A".repeat(1024);

        let compressed_zst =
            zstd::stream::encode_all(payload.as_bytes(), 0).expect("encode zstd");
        let ok_zst = decompress_lvfs_catalog_capped(&compressed_zst, 2048).expect("zstd ok");
        assert_eq!(ok_zst.len(), 1024);
        let err_zst = decompress_lvfs_catalog_capped(&compressed_zst, 512)
            .expect_err("must reject zstd payloads exceeding cap");
        assert!(err_zst.contains("safety limit"));

        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(payload.as_bytes()).expect("write gzip");
        let compressed_gz = encoder.finish().expect("finish gzip");
        let ok_gz = decompress_lvfs_catalog_capped(&compressed_gz, 2048).expect("gzip ok");
        assert_eq!(ok_gz.len(), 1024);
        let err_gz = decompress_lvfs_catalog_capped(&compressed_gz, 512)
            .expect_err("must reject gzip payloads exceeding cap");
        assert!(err_gz.contains("safety limit"));
    }

    #[test]
    fn manager_rejects_cancel_during_critical_write_phases() {
        let manager = test_firmware_manager();
        let non_cancellable = [
            DfuProgressPhase::Transferring {
                packets_sent: 10,
                packets_total: 100,
                bytes_sent: 160,
                bytes_total: 1600,
            },
            DfuProgressPhase::VerifyingChipSignature,
            DfuProgressPhase::RestartingDevice,
            DfuProgressPhase::VerifyingNewVersion,
        ];

        for phase in non_cancellable {
            let (flag, _) = seed_active_session(&manager, "sess-crit", phase);
            let result = manager.cancel_firmware_update("sess-crit");
            assert!(
                result.is_err(),
                "cancel must be rejected during critical phase"
            );
            assert!(
                !flag.load(Ordering::Acquire),
                "cancel flag must remain false when cancellation is rejected"
            );
        }
    }

    #[test]
    fn manager_allows_cancel_during_waiting_and_bank_switch_phases() {
        let manager = test_firmware_manager();

        let (wait_flag, _) = seed_active_session(
            &manager,
            "sess-wait",
            DfuProgressPhase::WaitingForPhysicalPowerCycle { timeout_secs: 30 },
        );
        assert_eq!(manager.cancel_firmware_update("sess-wait"), Ok(true));
        assert!(wait_flag.load(Ordering::Acquire));

        let (bank_flag, bank_rx) = seed_active_session(
            &manager,
            "sess-d1",
            DfuProgressPhase::AwaitingBankSwitchConfirm { entity_index: 0 },
        );
        assert_eq!(manager.cancel_firmware_update("sess-d1"), Ok(true));
        assert!(bank_flag.load(Ordering::Acquire));
        assert_eq!(
            bank_rx.expect("bank switch channel").try_recv(),
            Ok(BankSwitchDecision::Cancel)
        );
    }

    #[test]
    fn manager_confirms_d1_bank_switch_and_rejects_wrong_session() {
        let manager = test_firmware_manager();
        let (_, bank_rx) = seed_active_session(
            &manager,
            "sess-d1-confirm",
            DfuProgressPhase::AwaitingBankSwitchConfirm { entity_index: 0 },
        );

        let _ = manager
            .confirm_firmware_bank_switch("wrong-id")
            .expect_err("wrong session id must be rejected");

        let updated = manager
            .confirm_firmware_bank_switch("sess-d1-confirm")
            .expect("confirming awaiting bank switch must succeed");
        assert_eq!(updated.phase, DfuProgressPhase::RestartingDevice);
        assert!(!updated.can_cancel);
        assert_eq!(
            bank_rx.expect("bank switch channel").try_recv(),
            Ok(BankSwitchDecision::Confirm)
        );
    }

    #[test]
    fn preflight_rejects_unsafe_class3_low_power_and_conflicting_process_states() {
        let bundle = VerifiedFirmwareBundle {
            source_path: "bundle.dfu".to_owned(),
            format: FirmwareBundleFormat::SignedDfu,
            sha256_hex: "0".repeat(64),
            magic_prefix: "MPM".to_owned(),
            target_entity_index: 0,
            major: 22,
            minor: 2,
            build: 1,
            security_level: 1,
            payload_len: 128,
            jcat_verified: false,
            pkcs7_signature_present: false,
            release_notes: None,
            warnings: Vec::new(),
        };
        let report = FirmwareInventoryReport {
            device_key: "mouse-1".to_owned(),
            device_name: "MX Master 3S".to_owned(),
            transport: FirmwareTransportKind::BoltReceiver,
            is_receiver: false,
            entities: vec![FirmwareEntityRecord {
                entity_index: 0,
                kind: FirmwareEntityKind::MainApplication,
                prefix: "MPM".to_owned(),
                major: 22,
                minor: 1,
                build: 5,
                active: true,
                transport_pid: Some(0xB034),
            }],
            protocol_class: DfuProtocolClass::SignedBootloaderD0,
            in_bootloader_recovery: false,
            battery_percent: Some(15),
            charging: false,
            advisories: Vec::new(),
            lvfs_guid_hint: None,
        };
        let unsafe_host = PreflightHostContext {
            active_conflicting_processes: vec!["logioptionsplus_agent.exe".to_owned()],
            host_on_ac_power: false,
            host_battery_percent: Some(10),
            confirm_receiver_disconnect: false,
        };

        let preflight = evaluate_preflight(&bundle, &report, &unsafe_host);
        assert!(!preflight.ready);
        assert!(preflight.blocking_reasons.len() >= 3);
    }

    #[tokio::test]
    async fn manager_rejects_start_when_dfu_quiescent_guard_is_already_held() {
        let manager = test_firmware_manager();
        let _guard = manager
            .shared
            .acquire_dfu_quiescent_guard()
            .expect("initial guard must acquire");

        let err = manager
            .start_firmware_update("dev-1".to_owned(), "nonexistent.cab".to_owned(), false)
            .await
            .expect_err("concurrent DFU start must be rejected");
        assert!(err.contains("already active"));
    }
}
