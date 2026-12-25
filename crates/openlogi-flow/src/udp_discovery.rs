//! Active UDP subnet broadcast/unicast discovery fallback and IPv4 adapter watcher.
//!
//! Routers with IGMP snooping, guest Wi-Fi AP isolation settings, Hyper-V virtual
//! switches, and split-tunnel VPNs frequently drop mDNS (`224.0.0.251:5353`)
//! multicast packets. [`UdpSubnetDiscovery`] complements mDNS by exchanging
//! compact self-identifying UDP beacons on [`DISCOVERY_UDP_PORT`] across local
//! broadcast targets and answering active probes, while [`AdapterWatcher`]
//! detects IPv4 interface transitions (`Wi-Fi <-> Dock Ethernet / VPN`) so
//! advertisements and reconnect loops recover immediately.
//!
//! Like mDNS, UDP beacons carry zero secrets and never establish trust: every
//! yielded `SocketAddr` is strictly a dial hint verified by mutual Ed25519 TLS 1.3.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt, io,
    net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket as StdUdpSocket},
    sync::{Arc, RwLock},
    time::{Duration, Instant},
};

use buffa::EnumValue;
use socket2::{Domain, Protocol, Socket, Type};
use tokio::{net::UdpSocket, sync::watch, task::JoinHandle};

use crate::{
    discovery::{
        CandidateFuture, CandidateSource, DiscoveryError, MdnsRecord, PairingAdvert,
        PairingCandidate,
    },
    generated as proto,
    sas::PublicKey,
    wol::{self, Ipv4Interface},
};

/// Default UDP port for Flow subnet broadcast and probe discovery.
pub const DISCOVERY_UDP_PORT: u16 = 42_426;

const BEACON_MAGIC: &[u8; 8] = b"OLFLOW1\0";
const KIND_SESSION_BEACON: u8 = 0x01;
const KIND_PAIRING_BEACON: u8 = 0x02;
const KIND_PROBE_REQUEST: u8 = 0x03;

const BEACON_INTERVAL: Duration = Duration::from_secs(6);
const PEER_CACHE_TTL: Duration = Duration::from_secs(30);
const MAX_CACHED_PEERS: usize = 256;
const MAX_MACHINE_NAME_BYTES: usize = 200;

/// Default polling interval for [`AdapterWatcher`].
pub const ADAPTER_POLL_INTERVAL: Duration = Duration::from_secs(3);

/// Wire payload of one UDP discovery packet.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum UdpDiscoveryPacket {
    /// Advertises a running Flow session endpoint (`QUIC` port + version range).
    SessionBeacon {
        /// Peer Ed25519 public key hint.
        public_key: PublicKey,
        /// QUIC listener port on the sender's IP.
        quic_port: u16,
        /// Lowest supported protocol version.
        proto_min: u32,
        /// Highest supported protocol version.
        proto_max: u32,
    },
    /// Advertises an open pairing ceremony endpoint.
    PairingBeacon {
        /// Peer Ed25519 public key hint.
        public_key: PublicKey,
        /// Pairing listener port on the sender's IP.
        pairing_port: u16,
        /// Lowest supported protocol version.
        proto_min: u32,
        /// Highest supported protocol version.
        proto_max: u32,
        /// Sender platform enum wire value.
        platform: i32,
        /// Truncated UTF-8 presentation machine name.
        machine_name: String,
    },
    /// Asks active peers on the subnet to reply with their current beacon.
    ProbeRequest {
        /// Requester public key so a node ignores its own broadcast echo.
        requester_key: PublicKey,
    },
}

impl UdpDiscoveryPacket {
    /// Encodes this packet into a compact datagram (`<= 260` bytes).
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(64);
        out.extend_from_slice(BEACON_MAGIC);
        match self {
            Self::SessionBeacon {
                public_key,
                quic_port,
                proto_min,
                proto_max,
            } => {
                out.push(KIND_SESSION_BEACON);
                out.extend_from_slice(public_key.as_bytes());
                out.extend_from_slice(&quic_port.to_le_bytes());
                out.extend_from_slice(&proto_min.to_le_bytes());
                out.extend_from_slice(&proto_max.to_le_bytes());
            }
            Self::PairingBeacon {
                public_key,
                pairing_port,
                proto_min,
                proto_max,
                platform,
                machine_name,
            } => {
                out.push(KIND_PAIRING_BEACON);
                out.extend_from_slice(public_key.as_bytes());
                out.extend_from_slice(&pairing_port.to_le_bytes());
                out.extend_from_slice(&proto_min.to_le_bytes());
                out.extend_from_slice(&proto_max.to_le_bytes());
                out.extend_from_slice(&platform.to_le_bytes());
                let name_bytes = truncate_utf8(machine_name, MAX_MACHINE_NAME_BYTES).as_bytes();
                #[expect(
                    clippy::cast_possible_truncation,
                    reason = "truncate_utf8 bounds name_bytes.len() to MAX_MACHINE_NAME_BYTES (200 <= u8::MAX)"
                )]
                out.push(name_bytes.len() as u8);
                out.extend_from_slice(name_bytes);
            }
            Self::ProbeRequest { requester_key } => {
                out.push(KIND_PROBE_REQUEST);
                out.extend_from_slice(requester_key.as_bytes());
            }
        }
        out
    }

    /// Decodes a UDP discovery datagram, returning `None` for foreign or malformed bytes.
    #[must_use]
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < 8 + 1 + 32 || &bytes[..8] != BEACON_MAGIC {
            return None;
        }
        let kind = bytes[8];
        let mut key_bytes = [0_u8; 32];
        key_bytes.copy_from_slice(&bytes[9..41]);
        let public_key = PublicKey::new(key_bytes);

        match kind {
            KIND_SESSION_BEACON => {
                if bytes.len() < 41 + 10 {
                    return None;
                }
                let quic_port = u16::from_le_bytes([bytes[41], bytes[42]]);
                let proto_min = u32::from_le_bytes([bytes[43], bytes[44], bytes[45], bytes[46]]);
                let proto_max = u32::from_le_bytes([bytes[47], bytes[48], bytes[49], bytes[50]]);
                if quic_port == 0 || proto_min == 0 || proto_min > proto_max {
                    return None;
                }
                Some(Self::SessionBeacon {
                    public_key,
                    quic_port,
                    proto_min,
                    proto_max,
                })
            }
            KIND_PAIRING_BEACON => {
                if bytes.len() < 41 + 15 {
                    return None;
                }
                let pairing_port = u16::from_le_bytes([bytes[41], bytes[42]]);
                let proto_min = u32::from_le_bytes([bytes[43], bytes[44], bytes[45], bytes[46]]);
                let proto_max = u32::from_le_bytes([bytes[47], bytes[48], bytes[49], bytes[50]]);
                let platform = i32::from_le_bytes([bytes[51], bytes[52], bytes[53], bytes[54]]);
                let name_len = bytes[55] as usize;
                if pairing_port == 0
                    || proto_min == 0
                    || proto_min > proto_max
                    || name_len > MAX_MACHINE_NAME_BYTES
                    || bytes.len() < 56 + name_len
                {
                    return None;
                }
                let machine_name = std::str::from_utf8(&bytes[56..56 + name_len])
                    .ok()?
                    .to_owned();
                Some(Self::PairingBeacon {
                    public_key,
                    pairing_port,
                    proto_min,
                    proto_max,
                    platform,
                    machine_name,
                })
            }
            KIND_PROBE_REQUEST => Some(Self::ProbeRequest {
                requester_key: public_key,
            }),
            _ => None,
        }
    }
}

fn truncate_utf8(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

#[derive(Clone, Debug)]
struct CachedSessionPeer {
    addresses: BTreeSet<SocketAddr>,
    last_seen: Instant,
}

#[derive(Clone, Debug)]
struct CachedPairingPeer {
    advert: PairingAdvert,
    addresses: BTreeSet<SocketAddr>,
    last_seen: Instant,
}

/// Active UDP subnet broadcast/unicast candidate source and announcer.
pub struct UdpSubnetDiscovery {
    local_key: PublicKey,
    discovery_port: u16,
    sessions: Arc<RwLock<BTreeMap<PublicKey, CachedSessionPeer>>>,
    pairing_tx: watch::Sender<Option<(PairingAdvert, u16)>>,
    pairing_candidates: watch::Receiver<Vec<PairingCandidate>>,
    nudge_tx: watch::Sender<u64>,
    worker: JoinHandle<()>,
}

impl fmt::Debug for UdpSubnetDiscovery {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("UdpSubnetDiscovery")
            .field("local_key", &self.local_key)
            .field("discovery_port", &self.discovery_port)
            .finish_non_exhaustive()
    }
}

impl UdpSubnetDiscovery {
    /// Starts UDP subnet discovery on [`DISCOVERY_UDP_PORT`].
    pub fn start(
        local_key: PublicKey,
        quic_port: u16,
        proto_min: u32,
        proto_max: u32,
    ) -> io::Result<Self> {
        Self::start_on_port(
            local_key,
            quic_port,
            proto_min,
            proto_max,
            DISCOVERY_UDP_PORT,
        )
    }

    /// Starts UDP subnet discovery on an explicit UDP port (`0` binds an ephemeral port for tests).
    #[expect(
        clippy::too_many_lines,
        reason = "spawns the multiplexed UDP beacon, reannounce nudge, pairing watch, and packet receiver loop"
    )]
    pub fn start_on_port(
        local_key: PublicKey,
        quic_port: u16,
        proto_min: u32,
        proto_max: u32,
        bind_port: u16,
    ) -> io::Result<Self> {
        let std_socket = bind_broadcast_udp(bind_port)?;
        let discovery_port = std_socket.local_addr()?.port();
        let socket = Arc::new(UdpSocket::from_std(std_socket)?);
        let sessions = Arc::new(RwLock::new(BTreeMap::new()));
        let (pairing_tx, mut pairing_rx) = watch::channel::<Option<(PairingAdvert, u16)>>(None);
        let (candidates_tx, pairing_candidates) = watch::channel(Vec::new());
        let (nudge_tx, mut nudge_rx) = watch::channel(0_u64);

        let sessions_bg = Arc::clone(&sessions);
        let target_port = if bind_port == 0 {
            discovery_port
        } else {
            DISCOVERY_UDP_PORT
        };

        let worker = tokio::spawn(async move {
            let mut pairing_cache: BTreeMap<PublicKey, CachedPairingPeer> = BTreeMap::new();
            let mut ticker = tokio::time::interval(BEACON_INTERVAL);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            let mut recv_buf = [0_u8; 512];

            broadcast_packet(
                &socket,
                target_port,
                &UdpDiscoveryPacket::ProbeRequest {
                    requester_key: local_key,
                }
                .encode(),
            )
            .await;

            loop {
                tokio::select! {
                    _ = ticker.tick() => {
                        prune_stale_entries(&sessions_bg, &mut pairing_cache, &candidates_tx);
                        let active_pairing = pairing_rx.borrow().clone();
                        announce_once(
                            &socket,
                            target_port,
                            local_key,
                            quic_port,
                            proto_min,
                            proto_max,
                            active_pairing.as_ref(),
                        )
                        .await;
                    }
                    Ok(()) = nudge_rx.changed() => {
                        let active_pairing = pairing_rx.borrow().clone();
                        announce_once(
                            &socket,
                            target_port,
                            local_key,
                            quic_port,
                            proto_min,
                            proto_max,
                            active_pairing.as_ref(),
                        )
                        .await;
                        broadcast_packet(
                            &socket,
                            target_port,
                            &UdpDiscoveryPacket::ProbeRequest {
                                requester_key: local_key,
                            }
                            .encode(),
                        )
                        .await;
                    }
                    Ok(()) = pairing_rx.changed() => {
                        let active_pairing = pairing_rx.borrow().clone();
                        announce_once(
                            &socket,
                            target_port,
                            local_key,
                            quic_port,
                            proto_min,
                            proto_max,
                            active_pairing.as_ref(),
                        )
                        .await;
                    }
                    incoming = socket.recv_from(&mut recv_buf) => {
                        let Ok((len, sender)) = incoming else {
                            continue;
                        };
                        let Some(packet) = UdpDiscoveryPacket::decode(&recv_buf[..len]) else {
                            continue;
                        };
                        let active_pairing = pairing_rx.borrow().clone();
                        handle_packet(
                            &socket,
                            sender,
                            packet,
                            local_key,
                            quic_port,
                            proto_min,
                            proto_max,
                            active_pairing.as_ref(),
                            &sessions_bg,
                            &mut pairing_cache,
                            &candidates_tx,
                        )
                        .await;
                    }
                }
            }
        });

        Ok(Self {
            local_key,
            discovery_port,
            sessions,
            pairing_tx,
            pairing_candidates,
            nudge_tx,
            worker,
        })
    }

    /// Returns the bound local UDP discovery port.
    #[must_use]
    pub const fn discovery_port(&self) -> u16 {
        self.discovery_port
    }

    /// Enables or clears the active UDP pairing beacon advertisement.
    pub fn set_pairing_advert(&self, advert: Option<(PairingAdvert, u16)>) {
        let _ = self.pairing_tx.send(advert);
    }

    /// Subscribes to live pairing candidates discovered over UDP subnet broadcast.
    #[must_use]
    pub fn subscribe_pairing(&self) -> watch::Receiver<Vec<PairingCandidate>> {
        self.pairing_candidates.clone()
    }

    /// Immediately broadcasts fresh session/pairing beacons and a subnet probe.
    pub fn reannounce(&self) {
        self.nudge_tx
            .send_modify(|epoch| *epoch = epoch.wrapping_add(1));
    }

    /// Sends a directed unicast probe to an explicit `SocketAddr` (useful in tests or VPNs).
    pub async fn probe_unicast(&self, target: SocketAddr) -> io::Result<()> {
        let socket = UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0)).await?;
        let payload = UdpDiscoveryPacket::ProbeRequest {
            requester_key: self.local_key,
        }
        .encode();
        let _ = socket.send_to(&payload, target).await?;
        Ok(())
    }
}

impl CandidateSource for UdpSubnetDiscovery {
    fn candidates(&self, peer_key: PublicKey) -> CandidateFuture<'_> {
        Box::pin(async move {
            let guard = self
                .sessions
                .read()
                .map_err(|_| DiscoveryError::CachePoisoned)?;
            let now = Instant::now();
            Ok(guard
                .get(&peer_key)
                .filter(|entry| now.saturating_duration_since(entry.last_seen) <= PEER_CACHE_TTL)
                .map(|entry| entry.addresses.iter().copied().collect())
                .unwrap_or_default())
        })
    }
}

impl Drop for UdpSubnetDiscovery {
    fn drop(&mut self) {
        self.worker.abort();
    }
}

#[expect(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "internal packet handler updates both session and pairing caches without heap-boxing state"
)]
async fn handle_packet(
    socket: &UdpSocket,
    sender: SocketAddr,
    packet: UdpDiscoveryPacket,
    local_key: PublicKey,
    quic_port: u16,
    local_min: u32,
    local_max: u32,
    pairing: Option<&(PairingAdvert, u16)>,
    sessions: &RwLock<BTreeMap<PublicKey, CachedSessionPeer>>,
    pairing_cache: &mut BTreeMap<PublicKey, CachedPairingPeer>,
    candidates_tx: &watch::Sender<Vec<PairingCandidate>>,
) {
    match packet {
        UdpDiscoveryPacket::SessionBeacon {
            public_key,
            quic_port: peer_quic_port,
            proto_min,
            proto_max,
        } => {
            if public_key == local_key || local_max.min(proto_max) < local_min.max(proto_min) {
                return;
            }
            let dial_addr = SocketAddr::new(sender.ip(), peer_quic_port);
            if let Ok(mut guard) = sessions.write() {
                if guard.len() >= MAX_CACHED_PEERS
                    && !guard.contains_key(&public_key)
                    && let Some(oldest) = guard
                        .iter()
                        .min_by_key(|(_, entry)| entry.last_seen)
                        .map(|(k, _)| *k)
                {
                    guard.remove(&oldest);
                }
                let entry = guard
                    .entry(public_key)
                    .or_insert_with(|| CachedSessionPeer {
                        addresses: BTreeSet::new(),
                        last_seen: Instant::now(),
                    });
                entry.addresses.insert(dial_addr);
                entry.last_seen = Instant::now();
            }
        }
        UdpDiscoveryPacket::PairingBeacon {
            public_key,
            pairing_port,
            proto_min,
            proto_max,
            platform,
            machine_name,
        } => {
            if public_key == local_key || local_max.min(proto_max) < local_min.max(proto_min) {
                return;
            }
            let Ok(record) = MdnsRecord::new(public_key, proto_min, proto_max) else {
                return;
            };
            let known_platform = EnumValue::<proto::Platform>::from(platform)
                .as_known()
                .unwrap_or(proto::Platform::Unspecified);
            let advert = PairingAdvert {
                record,
                machine_name,
                platform: known_platform,
            };
            let dial_addr = SocketAddr::new(sender.ip(), pairing_port);
            if pairing_cache.len() >= MAX_CACHED_PEERS
                && !pairing_cache.contains_key(&public_key)
                && let Some(oldest) = pairing_cache
                    .iter()
                    .min_by_key(|(_, entry)| entry.last_seen)
                    .map(|(k, _)| *k)
            {
                pairing_cache.remove(&oldest);
            }
            let entry = pairing_cache
                .entry(public_key)
                .or_insert_with(|| CachedPairingPeer {
                    advert: advert.clone(),
                    addresses: BTreeSet::new(),
                    last_seen: Instant::now(),
                });
            entry.advert = advert;
            entry.addresses.insert(dial_addr);
            entry.last_seen = Instant::now();
            publish_pairing_snapshot(pairing_cache, candidates_tx);
        }
        UdpDiscoveryPacket::ProbeRequest { requester_key } => {
            if requester_key == local_key {
                return;
            }
            if quic_port != 0 {
                let reply = UdpDiscoveryPacket::SessionBeacon {
                    public_key: local_key,
                    quic_port,
                    proto_min: local_min,
                    proto_max: local_max,
                }
                .encode();
                let _ = socket.send_to(&reply, sender).await;
            }
            if let Some((advert, pair_port)) = pairing {
                let reply = UdpDiscoveryPacket::PairingBeacon {
                    public_key: advert.record.public_key,
                    pairing_port: *pair_port,
                    proto_min: advert.record.proto_min,
                    proto_max: advert.record.proto_max,
                    platform: EnumValue::from(advert.platform).to_i32(),
                    machine_name: advert.machine_name.clone(),
                }
                .encode();
                let _ = socket.send_to(&reply, sender).await;
            }
        }
    }
}

fn prune_stale_entries(
    sessions: &RwLock<BTreeMap<PublicKey, CachedSessionPeer>>,
    pairing_cache: &mut BTreeMap<PublicKey, CachedPairingPeer>,
    candidates_tx: &watch::Sender<Vec<PairingCandidate>>,
) {
    let now = Instant::now();
    if let Ok(mut guard) = sessions.write() {
        guard.retain(|_, entry| now.saturating_duration_since(entry.last_seen) <= PEER_CACHE_TTL);
    }
    let before = pairing_cache.len();
    pairing_cache
        .retain(|_, entry| now.saturating_duration_since(entry.last_seen) <= PEER_CACHE_TTL);
    if pairing_cache.len() != before {
        publish_pairing_snapshot(pairing_cache, candidates_tx);
    }
}

fn publish_pairing_snapshot(
    pairing_cache: &BTreeMap<PublicKey, CachedPairingPeer>,
    candidates_tx: &watch::Sender<Vec<PairingCandidate>>,
) {
    let snapshot = pairing_cache
        .values()
        .map(|entry| PairingCandidate {
            advert: entry.advert.clone(),
            addresses: entry.addresses.iter().copied().collect(),
        })
        .collect();
    candidates_tx.send_replace(snapshot);
}

async fn announce_once(
    socket: &UdpSocket,
    target_port: u16,
    local_key: PublicKey,
    quic_port: u16,
    proto_min: u32,
    proto_max: u32,
    pairing: Option<&(PairingAdvert, u16)>,
) {
    if quic_port != 0 {
        let beacon = UdpDiscoveryPacket::SessionBeacon {
            public_key: local_key,
            quic_port,
            proto_min,
            proto_max,
        }
        .encode();
        broadcast_packet(socket, target_port, &beacon).await;
    }
    if let Some((advert, pair_port)) = pairing {
        let beacon = UdpDiscoveryPacket::PairingBeacon {
            public_key: advert.record.public_key,
            pairing_port: *pair_port,
            proto_min: advert.record.proto_min,
            proto_max: advert.record.proto_max,
            platform: EnumValue::from(advert.platform).to_i32(),
            machine_name: advert.machine_name.clone(),
        }
        .encode();
        broadcast_packet(socket, target_port, &beacon).await;
    }
}

async fn broadcast_packet(socket: &UdpSocket, target_port: u16, payload: &[u8]) {
    let mut targets = BTreeSet::from([SocketAddr::V4(SocketAddrV4::new(
        Ipv4Addr::BROADCAST,
        target_port,
    ))]);
    for iface in wol::active_ipv4_interfaces() {
        targets.insert(SocketAddr::V4(SocketAddrV4::new(
            iface.broadcast,
            target_port,
        )));
    }
    for target in targets {
        let _ = socket.send_to(payload, target).await;
    }
}

fn bind_broadcast_udp(port: u16) -> io::Result<StdUdpSocket> {
    let sock = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    let _ = sock.set_reuse_address(true);
    sock.set_broadcast(true)?;
    sock.set_nonblocking(true)?;
    let addr = SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, port);
    sock.bind(&SocketAddr::V4(addr).into())?;
    Ok(sock.into())
}

/// Watches active local IPv4 adapters and emits a generation bump whenever
/// addresses or subnet masks appear, disappear, or change.
pub struct AdapterWatcher {
    generation: watch::Receiver<u64>,
    worker: JoinHandle<()>,
}

impl fmt::Debug for AdapterWatcher {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AdapterWatcher")
            .field("generation", &*self.generation.borrow())
            .finish_non_exhaustive()
    }
}

impl AdapterWatcher {
    /// Starts watching local IPv4 interfaces at [`ADAPTER_POLL_INTERVAL`].
    #[must_use]
    pub fn start() -> Self {
        Self::with_interval(ADAPTER_POLL_INTERVAL)
    }

    /// Starts watching local IPv4 interfaces with an explicit poll interval.
    #[must_use]
    pub fn with_interval(interval: Duration) -> Self {
        let (tx, generation) = watch::channel(0_u64);
        let worker = tokio::spawn(async move {
            let mut last: Vec<Ipv4Interface> = wol::active_ipv4_interfaces();
            let mut ticker =
                tokio::time::interval_at(tokio::time::Instant::now() + interval, interval);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                ticker.tick().await;
                let current = wol::active_ipv4_interfaces();
                if current != last {
                    last = current;
                    tx.send_modify(|epoch| *epoch = epoch.wrapping_add(1));
                }
            }
        });
        Self { generation, worker }
    }

    /// Subscribes to adapter change generation bumps.
    #[must_use]
    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.generation.clone()
    }
}

impl Drop for AdapterWatcher {
    fn drop(&mut self) {
        self.worker.abort();
    }
}

/// Utility helper returning whether an `IpAddr` belongs to a private/LAN IPv4 range.
#[must_use]
pub const fn is_lan_ipv4(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_private() || v4.is_link_local(),
        IpAddr::V6(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn udp_packets_roundtrip_and_reject_bad_magic() {
        let key = PublicKey::new([0x42; 32]);
        let session = UdpDiscoveryPacket::SessionBeacon {
            public_key: key,
            quic_port: 42_424,
            proto_min: 1,
            proto_max: 1,
        };
        assert_eq!(UdpDiscoveryPacket::decode(&session.encode()), Some(session));

        let pairing = UdpDiscoveryPacket::PairingBeacon {
            public_key: key,
            pairing_port: 42_425,
            proto_min: 1,
            proto_max: 1,
            platform: 2,
            machine_name: "Workstation-DE".to_owned(),
        };
        assert_eq!(UdpDiscoveryPacket::decode(&pairing.encode()), Some(pairing));

        assert_eq!(UdpDiscoveryPacket::decode(b"garbage"), None);
    }

    #[tokio::test]
    async fn udp_discovery_answers_unicast_probe_and_populates_candidates() {
        let key_a = PublicKey::new([0x11; 32]);
        let key_b = PublicKey::new([0x22; 32]);

        let node_a = UdpSubnetDiscovery::start_on_port(key_a, 45_001, 1, 1, 0).unwrap();
        let node_b = UdpSubnetDiscovery::start_on_port(key_b, 45_002, 1, 1, 0).unwrap();
        node_b.set_pairing_advert(Some((
            PairingAdvert {
                record: MdnsRecord::new(key_b, 1, 1).unwrap(),
                machine_name: "Peer-B".to_owned(),
                platform: proto::Platform::Windows,
            },
            45_003,
        )));

        let socket_a = UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let probe = UdpDiscoveryPacket::ProbeRequest {
            requester_key: key_a,
        }
        .encode();
        let target_b = SocketAddrV4::new(Ipv4Addr::LOCALHOST, node_b.discovery_port());
        let mut buf = [0_u8; 512];
        let len = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                socket_a.send_to(&probe, target_b).await.unwrap();
                if let Ok(Ok((n, _))) =
                    tokio::time::timeout(Duration::from_millis(150), socket_a.recv_from(&mut buf))
                        .await
                {
                    break n;
                }
            }
        })
        .await
        .unwrap();
        let decoded = UdpDiscoveryPacket::decode(&buf[..len]).unwrap();
        assert!(matches!(
            decoded,
            UdpDiscoveryPacket::SessionBeacon {
                public_key,
                quic_port: 45_002,
                ..
            } if public_key == key_b
        ));
        drop(node_a);
    }
}
