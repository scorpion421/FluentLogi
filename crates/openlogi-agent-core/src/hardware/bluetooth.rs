//! Native host Bluetooth discovery, pairing, and direct Bluetooth unpairing.
//!
//! Pure parsing and Logitech/HID filtering helpers live here so they run in
//! cross-platform unit tests without touching the host Bluetooth radio; the
//! Windows WinRT implementation lives in [`windows`].

use std::collections::{HashMap, HashSet};

use openlogi_core::hid::PairingError;
use openlogi_hid::pairing::BoltDeviceKind;
use openlogi_hid::{DiscoveredDevice, PairingCommand, PairingEvent};
use tokio::sync::mpsc;

#[cfg(target_os = "windows")]
mod windows;

/// Bluetooth SIG Company Identifier for Logitech International SA.
pub(crate) const LOGITECH_COMPANY_ID: u16 = 0x00da;

/// Standard 16-bit BLE Service UUID prefixes (`data1` of the Bluetooth Base UUID).
const BLE_HID_SERVICE_DATA1: u32 = 0x0000_1812;
const LOGITECH_BLE_SERVICE_FE61: u32 = 0x0000_fe61;
const LOGITECH_BLE_SERVICE_FD72: u32 = 0x0000_fd72;
const LOGITECH_VENDOR_BLE_SERVICE_DATA1: u32 = 0x0001_0000;

/// Known Logitech peripheral name prefixes and families (lowercase ASCII).
const LOGITECH_NAME_PATTERNS: &[&str] = &[
    "logi",
    "mx ",
    "ergo",
    "lift",
    "pebble",
    "signature",
    "pro ",
    "casa",
    "keys-to-go",
    "pop ",
    "wave",
    "alto",
    "zone",
    "craft",
    "spotlight",
    "marathon",
    "triathlon",
    "anywhere",
    "master",
    "k380",
    "k400",
    "k480",
    "k580",
    "k780",
    "k810",
    "k850",
    "k860",
    "m185",
    "m240",
    "m330",
    "m350",
    "m550",
    "m575",
    "m585",
    "m590",
    "m650",
    "m720",
    "m750",
    "g305",
    "g502",
    "g603",
    "g604",
    "g703",
    "g715",
    "g903",
    "g915",
];

/// Run an interactive host Bluetooth discovery and pairing session.
pub(crate) async fn run_pairing(
    commands: mpsc::UnboundedReceiver<PairingCommand>,
    events: mpsc::UnboundedSender<PairingEvent>,
) -> Result<(), PairingError> {
    #[cfg(target_os = "windows")]
    {
        let result = windows::run_pairing(commands, events.clone()).await;
        if let Err(ref error) = result {
            let _ = events.send(PairingEvent::Failed(error.clone()));
        }
        result
    }
    #[cfg(not(target_os = "windows"))]
    {
        drop(commands);
        let error = PairingError::BluetoothUnavailable(
            "native Bluetooth pairing is only supported on Windows".to_string(),
        );
        let _ = events.send(PairingEvent::Failed(error.clone()));
        Err(error)
    }
}

/// Unpair a direct Bluetooth peripheral matching `(vendor_id, product_id)` from
/// the host operating system.
pub(crate) async fn unpair_direct(vendor_id: u16, product_id: u16) -> Result<(), PairingError> {
    #[cfg(target_os = "windows")]
    {
        windows::unpair_direct(vendor_id, product_id).await
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (vendor_id, product_id);
        Err(PairingError::BluetoothUnavailable(
            "native Bluetooth unpairing is only supported on Windows".to_string(),
        ))
    }
}

/// Convert a 48-bit Bluetooth address stored in a `u64` into 6 big-endian bytes.
#[must_use]
pub(crate) const fn u64_to_mac(address: u64) -> [u8; 6] {
    let bytes = address.to_be_bytes();
    [bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7]]
}

/// Convert 6 big-endian MAC bytes back into a 48-bit `u64` Bluetooth address.
#[must_use]
pub(crate) const fn mac_to_u64(mac: [u8; 6]) -> u64 {
    u64::from_be_bytes([0, 0, mac[0], mac[1], mac[2], mac[3], mac[4], mac[5]])
}

/// Parse a Windows Bluetooth MAC string (`"aa:bb:cc:dd:ee:ff"`,
/// `"aa-bb-cc-dd-ee-ff"`, or `"aabbccddeeff"`) into 6 big-endian bytes.
#[must_use]
pub(crate) fn parse_mac_address(raw: &str) -> Option<[u8; 6]> {
    let hex: String = raw
        .chars()
        .filter(|ch| !matches!(ch, ':' | '-' | ' '))
        .collect();
    if hex.len() != 12 {
        return None;
    }
    let mut out = [0u8; 6];
    let (pairs, _) = hex.as_bytes().as_chunks::<2>();
    for (slot, chunk) in out.iter_mut().zip(pairs) {
        let pair = std::str::from_utf8(chunk).ok()?;
        *slot = u8::from_str_radix(pair, 16).ok()?;
    }
    (out != [0u8; 6]).then_some(out)
}

/// Whether a BLE advertisement service UUID `data1` identifies HID-over-GATT or
/// a known Logitech BLE service.
#[must_use]
pub(crate) const fn is_hid_or_logitech_service(data1: u32) -> bool {
    matches!(
        data1,
        BLE_HID_SERVICE_DATA1
            | LOGITECH_BLE_SERVICE_FE61
            | LOGITECH_BLE_SERVICE_FD72
            | LOGITECH_VENDOR_BLE_SERVICE_DATA1
    )
}

/// Whether an advertised name looks like a Logitech peripheral.
#[must_use]
pub(crate) fn is_likely_logitech_name(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }
    LOGITECH_NAME_PATTERNS
        .iter()
        .any(|pattern| lower.contains(pattern))
}

/// Whether a Windows PnP device instance ID belongs to a Bluetooth HID/GATT
/// node matching `(vendor_id, product_id)`.
#[must_use]
pub(crate) fn pnp_id_matches_bluetooth_vid_pid(id: &str, vendor_id: u16, product_id: u16) -> bool {
    let lower = id.to_ascii_lowercase();
    let is_bluetooth_bus = lower.starts_with("bth")
        || lower.contains("\\bth")
        || lower.contains("bthle")
        || lower.contains("00001812-0000-1000-8000-00805f9b34fb");
    if !is_bluetooth_bus {
        return false;
    }
    let vid_hex = format!("{vendor_id:04x}");
    let pid_hex = format!("{product_id:04x}");
    let vid_ok = lower.contains(&format!("vid_{vid_hex}"))
        || lower.contains(&format!("vid&02{vid_hex}"))
        || lower.contains(&format!("vid&0002{vid_hex}"));
    let pid_ok =
        lower.contains(&format!("pid_{pid_hex}")) || lower.contains(&format!("pid&{pid_hex}"));
    vid_ok && pid_ok
}

/// Accumulated metadata for one nearby unpaired Bluetooth device across primary
/// advertisements, scan responses, and WinRT AEP notifications.
#[derive(Clone, Debug, Default)]
pub(crate) struct DiscoveredCandidate {
    pub(crate) bt_address: u64,
    pub(crate) aep_id: Option<String>,
    pub(crate) is_classic: bool,
    pub(crate) qualifies: bool,
    pub(crate) name: Option<String>,
    pub(crate) emitted: bool,
}

/// Stateful accumulator merging `ADV_IND`, `SCAN_RSP`, and AEP observations per
/// Bluetooth MAC address while filtering out already-paired peripherals.
#[derive(Default)]
pub(crate) struct DiscoveryAccumulator {
    already_paired: HashSet<[u8; 6]>,
    candidates: HashMap<[u8; 6], DiscoveredCandidate>,
}

impl DiscoveryAccumulator {
    /// Construct an accumulator pre-seeded with already-paired MAC addresses.
    #[must_use]
    pub(crate) fn new(already_paired: HashSet<[u8; 6]>) -> Self {
        Self {
            already_paired,
            candidates: HashMap::new(),
        }
    }

    /// Fold one BLE advertisement observation and return a [`DiscoveredDevice`]
    /// the first time the peripheral both qualifies and carries a non-empty name.
    pub(crate) fn observe_ble(
        &mut self,
        bt_address: u64,
        local_name: &str,
        company_ids: &[u16],
        service_data1s: &[u32],
    ) -> Option<DiscoveredDevice> {
        if bt_address == 0 {
            return None;
        }
        let mac = u64_to_mac(bt_address);
        if self.already_paired.contains(&mac) {
            return None;
        }
        let trimmed = local_name.trim();
        let qualifies = company_ids.contains(&LOGITECH_COMPANY_ID)
            || service_data1s
                .iter()
                .copied()
                .any(is_hid_or_logitech_service)
            || is_likely_logitech_name(trimmed);

        let entry = self.candidates.entry(mac).or_default();
        entry.bt_address = bt_address;
        entry.qualifies |= qualifies;
        if !trimmed.is_empty() {
            entry.name = Some(trimmed.to_string());
        }
        maybe_emit(mac, entry)
    }

    /// Fold one unpaired AssociationEndpoint observation (Classic BT or BLE).
    pub(crate) fn observe_aep(
        &mut self,
        mac: [u8; 6],
        aep_id: String,
        name: &str,
        is_classic: bool,
        can_pair: bool,
    ) -> Option<DiscoveredDevice> {
        if !can_pair || self.already_paired.contains(&mac) {
            return None;
        }
        let trimmed = name.trim();
        let entry = self.candidates.entry(mac).or_default();
        if entry.bt_address == 0 {
            entry.bt_address = mac_to_u64(mac);
        }
        entry.aep_id = Some(aep_id);
        entry.is_classic |= is_classic;
        entry.qualifies |= is_likely_logitech_name(trimmed);
        if !trimmed.is_empty() {
            entry.name = Some(trimmed.to_string());
        }
        maybe_emit(mac, entry)
    }

    /// Look up accumulated pairing metadata for a user-selected MAC address.
    #[must_use]
    pub(crate) fn get(&self, mac: [u8; 6]) -> Option<&DiscoveredCandidate> {
        self.candidates.get(&mac)
    }
}

fn maybe_emit(mac: [u8; 6], entry: &mut DiscoveredCandidate) -> Option<DiscoveredDevice> {
    if entry.emitted || !entry.qualifies {
        return None;
    }
    let name = entry.name.as_ref()?.trim();
    if name.is_empty() {
        return None;
    }
    entry.emitted = true;
    Some(DiscoveredDevice {
        address: mac,
        authentication: 0,
        kind: BoltDeviceKind::Unknown,
        name: name.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_windows_mac_address_formats() {
        assert_eq!(
            parse_mac_address("aa:bb:cc:dd:ee:ff"),
            Some([0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff])
        );
        assert_eq!(
            parse_mac_address("DE-AD-BE-EF-01-23"),
            Some([0xde, 0xad, 0xbe, 0xef, 0x01, 0x23])
        );
        assert_eq!(
            parse_mac_address("112233445566"),
            Some([0x11, 0x22, 0x33, 0x44, 0x55, 0x66])
        );
        assert_eq!(parse_mac_address("00:00:00:00:00:00"), None);
        assert_eq!(parse_mac_address("short"), None);
    }

    #[test]
    fn ble_accumulator_merges_primary_adv_and_scan_response() {
        let mut acc = DiscoveryAccumulator::new(HashSet::new());
        let addr = 0x0000_c122_3344_5566_u64;

        // Primary ADV_IND advertises Logitech company ID and HID service UUID,
        // without the local name yet.
        assert!(
            acc.observe_ble(addr, "", &[LOGITECH_COMPANY_ID], &[BLE_HID_SERVICE_DATA1])
                .is_none()
        );

        // Scan response arrives with only the local name.
        let found = acc
            .observe_ble(addr, "MX Master 3S", &[], &[])
            .expect("merged ADV_IND + SCAN_RSP should emit the device");
        assert_eq!(found.name, "MX Master 3S");
        assert_eq!(found.address, [0xc1, 0x22, 0x33, 0x44, 0x55, 0x66]);

        // Duplicate packets do not re-emit.
        assert!(acc.observe_ble(addr, "MX Master 3S", &[], &[]).is_none());
    }

    #[test]
    fn ble_accumulator_skips_already_paired_and_unnamed_non_hid_beacons() {
        let paired_mac = [0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff];
        let mut acc = DiscoveryAccumulator::new(HashSet::from([paired_mac]));

        // Already paired Logitech device is ignored.
        assert!(
            acc.observe_ble(
                mac_to_u64(paired_mac),
                "MX Mechanical",
                &[LOGITECH_COMPANY_ID],
                &[BLE_HID_SERVICE_DATA1],
            )
            .is_none()
        );

        // Random unnamed BLE beacon is ignored.
        assert!(
            acc.observe_ble(0x0000_1122_3344_5566, "", &[0x004c], &[])
                .is_none()
        );
        // Named non-HID non-Logitech beacon is ignored.
        assert!(
            acc.observe_ble(0x0000_1122_3344_5577, "Living Room TV", &[0x0075], &[])
                .is_none()
        );
    }

    #[test]
    fn pnp_id_matches_bluetooth_hid_and_rejects_usb_nodes() {
        assert!(pnp_id_matches_bluetooth_vid_pid(
            r"BTHLEDevice\{00001812-0000-1000-8000-00805f9b34fb}_Dev_VID&02046d_PID&b034_REV&0013_d1e2f3a4b5c6\8&1234",
            0x046d,
            0xb034,
        ));
        assert!(pnp_id_matches_bluetooth_vid_pid(
            r"HID\{00001812-0000-1000-8000-00805f9b34fb}_Dev_VID&02046d_PID&b366_REV&0002_aabbccddeeff\9&1234",
            0x046d,
            0xb366,
        ));
        assert!(pnp_id_matches_bluetooth_vid_pid(
            r"BTHENUM\{00001124-0000-1000-8000-00805f9b34fb}_VID&0002046d_PID&b342\7&1234",
            0x046d,
            0xb342,
        ));
        // Wired USB HID node must NOT match Bluetooth unpairing.
        assert!(!pnp_id_matches_bluetooth_vid_pid(
            r"HID\VID_046D&PID_C548&MI_02&Col01\8&1234",
            0x046d,
            0xc548,
        ));
        // Wrong PID must not match.
        assert!(!pnp_id_matches_bluetooth_vid_pid(
            r"BTHLEDevice\{00001812-0000-1000-8000-00805f9b34fb}_Dev_VID&02046d_PID&b034_REV&0013_d1e2f3a4b5c6\8&1234",
            0x046d,
            0xb366,
        ));
    }
}
