//! Local IPv4 interface enumeration, neighbor ARP MAC learning, and Wake-on-LAN.
//!
//! Flow learns a trusted LAN peer's hardware MAC address passively from the
//! operating system's ARP/neighbor cache after an authenticated TLS 1.3
//! connection succeeds, and sends standard 102-byte IEEE/AMD Magic Packets
//! across local IPv4 broadcast targets when asked to wake a sleeping peer.

use std::{
    collections::BTreeSet,
    fmt, io,
    net::{IpAddr, Ipv4Addr, SocketAddrV4, UdpSocket},
    str::FromStr,
};

use thiserror::Error;

/// Standard UDP port for Wake-on-LAN Magic Packets (`discard`).
pub const WOL_PORT_PRIMARY: u16 = 9;
/// Secondary UDP port accepted by older NIC BIOS implementations (`echo`).
pub const WOL_PORT_SECONDARY: u16 = 7;

/// Invalid hardware MAC address text or value.
#[derive(Clone, Debug, Eq, PartialEq, Error)]
pub enum MacAddressError {
    /// Input did not consist of 6 hex octets separated by `:` or `-`.
    #[error("invalid MAC address {0:?}: expected 6 hex octets such as \"aa:bb:cc:dd:ee:ff\"")]
    Malformed(String),
    /// All-zero or group/multicast MAC addresses cannot identify a unicast NIC.
    #[error(
        "invalid unicast MAC address {0:?}: all-zero and multicast MACs are not valid NIC targets"
    )]
    NotUnicast(String),
}

/// Validated 48-bit unicast IEEE 802.3 MAC address.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct MacAddress([u8; 6]);

impl MacAddress {
    /// Validates raw 6-byte MAC octets as a non-zero unicast station address.
    pub fn from_bytes(bytes: [u8; 6]) -> Result<Self, MacAddressError> {
        let formatted = format_bytes(bytes);
        if bytes == [0; 6] || (bytes[0] & 0x01) != 0 {
            return Err(MacAddressError::NotUnicast(formatted));
        }
        Ok(Self(bytes))
    }

    /// Returns the raw 6-byte MAC octets.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 6] {
        &self.0
    }
}

impl FromStr for MacAddress {
    type Err = MacAddressError;

    fn from_str(input: &str) -> Result<Self, Self::Err> {
        let trimmed = input.trim();
        let separator = if trimmed.contains(':') && !trimmed.contains('-') {
            ':'
        } else if trimmed.contains('-') && !trimmed.contains(':') {
            '-'
        } else {
            return Err(MacAddressError::Malformed(input.to_owned()));
        };
        let mut bytes = [0_u8; 6];
        let mut count = 0_usize;
        for part in trimmed.split(separator) {
            if count >= 6 || part.len() != 2 {
                return Err(MacAddressError::Malformed(input.to_owned()));
            }
            let Ok(octet) = u8::from_str_radix(part, 16) else {
                return Err(MacAddressError::Malformed(input.to_owned()));
            };
            bytes[count] = octet;
            count += 1;
        }
        if count != 6 {
            return Err(MacAddressError::Malformed(input.to_owned()));
        }
        Self::from_bytes(bytes)
    }
}

impl fmt::Display for MacAddress {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&format_bytes(self.0))
    }
}

fn format_bytes(bytes: [u8; 6]) -> String {
    format!(
        "{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5]
    )
}

/// Active local non-loopback IPv4 interface address and subnet mask.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct Ipv4Interface {
    /// Local host IPv4 address assigned to the adapter.
    pub addr: Ipv4Addr,
    /// IPv4 subnet mask.
    pub netmask: Ipv4Addr,
    /// Directed subnet broadcast address (`addr | !netmask`).
    pub broadcast: Ipv4Addr,
}

impl Ipv4Interface {
    /// Constructs an interface entry and computes its directed subnet broadcast.
    #[must_use]
    pub const fn new(addr: Ipv4Addr, netmask: Ipv4Addr) -> Self {
        let addr_u32 = u32::from_be_bytes(addr.octets());
        let mask_u32 = u32::from_be_bytes(netmask.octets());
        let bcast = if mask_u32 == 0 || mask_u32 == u32::MAX {
            Ipv4Addr::BROADCAST
        } else {
            Ipv4Addr::from_bits((addr_u32 & mask_u32) | !mask_u32)
        };
        Self {
            addr,
            netmask,
            broadcast: bcast,
        }
    }

    /// Returns whether `ip` belongs to this interface's IPv4 subnet.
    #[must_use]
    pub const fn contains(&self, ip: Ipv4Addr) -> bool {
        let mask = u32::from_be_bytes(self.netmask.octets());
        if mask == 0 {
            return false;
        }
        (u32::from_be_bytes(self.addr.octets()) & mask) == (u32::from_be_bytes(ip.octets()) & mask)
    }
}

/// Builds the standard 102-byte Wake-on-LAN Magic Packet (`6 x 0xFF` + `16 x MAC`).
#[must_use]
pub fn build_magic_packet(mac: MacAddress) -> [u8; 102] {
    let mut packet = [0xFF_u8; 102];
    let mac_bytes = mac.as_bytes();
    for slot in 0..16 {
        let start = 6 + slot * 6;
        packet[start..start + 6].copy_from_slice(mac_bytes);
    }
    packet
}

/// Sends Wake-on-LAN Magic Packets across limited broadcast and active directed
/// subnet broadcast addresses, returning the number of UDP datagrams transmitted.
pub fn send_wake_on_lan(mac: MacAddress, target_hint: Option<IpAddr>) -> io::Result<usize> {
    let packet = build_magic_packet(mac);
    let socket = UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0))?;
    socket.set_broadcast(true)?;

    let mut targets = BTreeSet::from([
        SocketAddrV4::new(Ipv4Addr::BROADCAST, WOL_PORT_PRIMARY),
        SocketAddrV4::new(Ipv4Addr::BROADCAST, WOL_PORT_SECONDARY),
    ]);
    let interfaces = active_ipv4_interfaces();
    for iface in &interfaces {
        targets.insert(SocketAddrV4::new(iface.broadcast, WOL_PORT_PRIMARY));
    }
    if let Some(IpAddr::V4(v4)) = target_hint
        && !v4.is_loopback()
        && !v4.is_unspecified()
    {
        if let Some(matching) = interfaces.iter().find(|iface| iface.contains(v4)) {
            targets.insert(SocketAddrV4::new(matching.broadcast, WOL_PORT_PRIMARY));
        } else {
            let octets = v4.octets();
            let slash24_bcast = Ipv4Addr::new(octets[0], octets[1], octets[2], 255);
            targets.insert(SocketAddrV4::new(slash24_bcast, WOL_PORT_PRIMARY));
        }
    }

    let mut sent = 0_usize;
    let mut last_err = None;
    for target in targets {
        match socket.send_to(&packet, target) {
            Ok(_) => sent += 1,
            Err(err) => last_err = Some(err),
        }
    }
    if sent == 0
        && let Some(err) = last_err
    {
        return Err(err);
    }
    Ok(sent)
}

/// Enumerates active non-loopback IPv4 interfaces and their subnet masks.
#[must_use]
pub fn active_ipv4_interfaces() -> Vec<Ipv4Interface> {
    #[cfg(target_os = "windows")]
    {
        windows_impl::active_ipv4_interfaces()
    }
    #[cfg(not(target_os = "windows"))]
    {
        fallback_ipv4_interfaces()
    }
}

/// Passively looks up a connected LAN peer's MAC address in the local OS ARP table.
#[must_use]
pub fn lookup_neighbor_mac(peer_ip: IpAddr) -> Option<MacAddress> {
    let IpAddr::V4(v4) = peer_ip else {
        return None;
    };
    if v4.is_loopback() || v4.is_unspecified() || v4.is_multicast() {
        return None;
    }
    #[cfg(target_os = "windows")]
    {
        windows_impl::lookup_arp_mac(v4)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = v4;
        None
    }
}

#[cfg(not(target_os = "windows"))]
fn fallback_ipv4_interfaces() -> Vec<Ipv4Interface> {
    let Ok(socket) = UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0)) else {
        return Vec::new();
    };
    if socket
        .connect(SocketAddrV4::new(Ipv4Addr::new(192, 0, 2, 1), 42_424))
        .is_err()
    {
        return Vec::new();
    }
    let Ok(std::net::SocketAddr::V4(local)) = socket.local_addr() else {
        return Vec::new();
    };
    if local.ip().is_loopback() || local.ip().is_unspecified() {
        return Vec::new();
    }
    vec![Ipv4Interface::new(
        *local.ip(),
        Ipv4Addr::new(255, 255, 255, 0),
    )]
}

#[cfg(target_os = "windows")]
mod windows_impl {
    use std::{collections::BTreeSet, net::Ipv4Addr};

    use windows_sys::Win32::{
        Foundation::{ERROR_INSUFFICIENT_BUFFER, NO_ERROR},
        NetworkManagement::IpHelper::{
            GetIpAddrTable, GetIpNetTable, MIB_IPADDRROW_XP, MIB_IPADDRTABLE,
            MIB_IPNET_TYPE_DYNAMIC, MIB_IPNET_TYPE_STATIC, MIB_IPNETROW_LH, MIB_IPNETTABLE,
        },
    };

    use super::{Ipv4Interface, MacAddress};

    #[expect(
        unsafe_code,
        reason = "Win32 IpHelper GetIpAddrTable writes a u32-aligned variable-length MIB_IPADDRTABLE into a Vec<u32> buffer"
    )]
    pub(super) fn active_ipv4_interfaces() -> Vec<Ipv4Interface> {
        let mut byte_len: u32 = 0;
        // SAFETY: Passing a null table pointer with a valid size pointer queries the required byte length.
        let first = unsafe { GetIpAddrTable(std::ptr::null_mut(), &raw mut byte_len, 0) };
        if first != ERROR_INSUFFICIENT_BUFFER || byte_len == 0 {
            return Vec::new();
        }

        let word_len = (byte_len as usize).div_ceil(std::mem::size_of::<u32>()) + 16;
        let mut buffer = vec![0_u32; word_len];
        let Ok(mut cap_bytes) = u32::try_from(buffer.len() * std::mem::size_of::<u32>()) else {
            return Vec::new();
        };
        let table_ptr = buffer.as_mut_ptr().cast::<MIB_IPADDRTABLE>();
        // SAFETY: `buffer` is u32-aligned and holds `cap_bytes` writable bytes.
        let status = unsafe { GetIpAddrTable(table_ptr, &raw mut cap_bytes, 0) };
        if status != NO_ERROR {
            return Vec::new();
        }

        // SAFETY: `GetIpAddrTable` succeeded and wrote `dwNumEntries` contiguous `MIB_IPADDRROW_XP` rows.
        let count = unsafe { (*table_ptr).dwNumEntries } as usize;
        let max_rows = (buffer.len() * std::mem::size_of::<u32>())
            .saturating_sub(std::mem::offset_of!(MIB_IPADDRTABLE, table))
            / std::mem::size_of::<MIB_IPADDRROW_XP>();
        let count = count.min(max_rows);
        // SAFETY: `rows_ptr` points to the start of `table` inside `buffer`, bounded by `count <= max_rows`.
        let rows = unsafe {
            let rows_ptr = (&raw const (*table_ptr).table).cast::<MIB_IPADDRROW_XP>();
            std::slice::from_raw_parts(rows_ptr, count)
        };

        let mut out = BTreeSet::new();
        for row in rows {
            let addr = Ipv4Addr::from(row.dwAddr.to_ne_bytes());
            if addr.is_unspecified() || addr.is_loopback() || addr.is_link_local() {
                continue;
            }
            let mask = Ipv4Addr::from(row.dwMask.to_ne_bytes());
            out.insert(Ipv4Interface::new(addr, mask));
        }
        out.into_iter().collect()
    }

    #[expect(
        unsafe_code,
        reason = "Win32 IpHelper GetIpNetTable writes a u32-aligned variable-length MIB_IPNETTABLE into a Vec<u32> buffer"
    )]
    pub(super) fn lookup_arp_mac(peer_ip: Ipv4Addr) -> Option<MacAddress> {
        let target_dw = u32::from_ne_bytes(peer_ip.octets());
        let mut byte_len: u32 = 0;
        // SAFETY: Passing a null table pointer queries the required buffer size in bytes.
        let first = unsafe { GetIpNetTable(std::ptr::null_mut(), &raw mut byte_len, 0) };
        if first != ERROR_INSUFFICIENT_BUFFER || byte_len == 0 {
            return None;
        }

        let word_len = (byte_len as usize).div_ceil(std::mem::size_of::<u32>()) + 32;
        let mut buffer = vec![0_u32; word_len];
        let mut cap_bytes = u32::try_from(buffer.len() * std::mem::size_of::<u32>()).ok()?;
        let table_ptr = buffer.as_mut_ptr().cast::<MIB_IPNETTABLE>();
        // SAFETY: `buffer` is u32-aligned and holds `cap_bytes` writable bytes.
        let status = unsafe { GetIpNetTable(table_ptr, &raw mut cap_bytes, 0) };
        if status != NO_ERROR {
            return None;
        }

        // SAFETY: `GetIpNetTable` succeeded and populated `dwNumEntries` rows inside `buffer`.
        let count = unsafe { (*table_ptr).dwNumEntries } as usize;
        let max_rows = (buffer.len() * std::mem::size_of::<u32>())
            .saturating_sub(std::mem::offset_of!(MIB_IPNETTABLE, table))
            / std::mem::size_of::<MIB_IPNETROW_LH>();
        let count = count.min(max_rows);
        // SAFETY: `rows_ptr` points to `count <= max_rows` initialized `MIB_IPNETROW_LH` entries.
        let rows = unsafe {
            let rows_ptr = (&raw const (*table_ptr).table).cast::<MIB_IPNETROW_LH>();
            std::slice::from_raw_parts(rows_ptr, count)
        };

        for row in rows {
            if row.dwAddr != target_dw || row.dwPhysAddrLen != 6 {
                continue;
            }
            // SAFETY: `Anonymous.dwType` is the plain u32 representation of the MIB_IPNET_TYPE union.
            let entry_type = (unsafe { row.Anonymous.dwType }).cast_signed();
            if entry_type != MIB_IPNET_TYPE_DYNAMIC && entry_type != MIB_IPNET_TYPE_STATIC {
                continue;
            }
            let mut mac_bytes = [0_u8; 6];
            mac_bytes.copy_from_slice(&row.bPhysAddr[..6]);
            if let Ok(mac) = MacAddress::from_bytes(mac_bytes) {
                return Some(mac);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mac_address_parses_colon_and_hyphen_and_rejects_multicast_or_zero() {
        let colon: MacAddress = "AA:BB:CC:11:22:33".parse().unwrap();
        let hyphen: MacAddress = "aa-bb-cc-11-22-33".parse().unwrap();
        assert_eq!(colon, hyphen);
        assert_eq!(colon.to_string(), "aa:bb:cc:11:22:33");

        assert!(matches!(
            "00:00:00:00:00:00".parse::<MacAddress>(),
            Err(MacAddressError::NotUnicast(_))
        ));
        assert!(matches!(
            "ff:ff:ff:ff:ff:ff".parse::<MacAddress>(),
            Err(MacAddressError::NotUnicast(_))
        ));
        assert!(matches!(
            "01:00:5e:00:00:fb".parse::<MacAddress>(),
            Err(MacAddressError::NotUnicast(_))
        ));
        assert!(matches!(
            "aa:bb-cc:11:22:33".parse::<MacAddress>(),
            Err(MacAddressError::Malformed(_))
        ));
    }

    #[test]
    fn magic_packet_has_6_ff_header_and_16_mac_copies() {
        let mac: MacAddress = "10:20:30:40:50:60".parse().unwrap();
        let pkt = build_magic_packet(mac);
        assert_eq!(&pkt[..6], &[0xFF; 6]);
        for slot in 0..16 {
            let start = 6 + slot * 6;
            assert_eq!(
                &pkt[start..start + 6],
                &[0x10, 0x20, 0x30, 0x40, 0x50, 0x60]
            );
        }
    }

    #[test]
    fn ipv4_interface_computes_directed_subnet_broadcast_and_containment() {
        let iface = Ipv4Interface::new(
            Ipv4Addr::new(192, 168, 178, 42),
            Ipv4Addr::new(255, 255, 255, 0),
        );
        assert_eq!(iface.broadcast, Ipv4Addr::new(192, 168, 178, 255));
        assert!(iface.contains(Ipv4Addr::new(192, 168, 178, 1)));
        assert!(!iface.contains(Ipv4Addr::new(192, 168, 179, 1)));
    }
}
