//! Automatic Easy-Switch channel discovery (`0x1814` / `0x1815` + `AnnounceDevices`),
//! passive Wake-on-LAN MAC persistence, and reciprocal 2D `LayoutSync` persistence.

use std::collections::BTreeMap;
use std::path::Path;

use openlogi_core::config::{
    ConfigEdit, ConfigError, FlowConfig, FlowConfigError, FlowDevice, FlowEdge, FlowHostSlot,
    FlowLayout, FlowPeerName, FlowPublicKey, FlowTopologyNode, SELF_CHANNEL,
    canonicalize_mac_address,
};
use openlogi_core::device_order::PhysicalDeviceKey;
use openlogi_core::hid::EasySwitchSlot;
use openlogi_flow::generated as proto;
use openlogi_flow::identity::same_device;

use super::pairing::SavePeerError;

const SAVE_RETRIES: u32 = 5;

/// Hardware Easy-Switch state probed from a local `0x1814` / `0x1815` device.
#[derive(Clone, Debug)]
pub(crate) struct LocalProbedDevice {
    pub(crate) key: PhysicalDeviceKey,
    pub(crate) identity: proto::DeviceIdentity,
    pub(crate) current_host: u8,
    pub(crate) host_count: u8,
    pub(crate) slots: Vec<EasySwitchSlot>,
}

/// Latest `AnnounceDevices` snapshot and host metadata received from a peer.
#[derive(Clone, Debug)]
pub(crate) struct PeerAnnouncedSnapshot {
    pub(crate) peer_name: FlowPeerName,
    pub(crate) machine_name: Option<String>,
    pub(crate) devices: Vec<proto::DeviceView>,
}

/// Merge hardware-probed Easy-Switch slots and peer `AnnounceDevices` reports
/// into `flow`, returning `(Some(updated_flow), updated_channel_count)` when
/// at least one `self` or peer channel was added or refined.
pub(crate) fn merge_auto_detected_channels(
    flow: &FlowConfig,
    local_probed: &[LocalProbedDevice],
    peer_announces: &[PeerAnnouncedSnapshot],
) -> Result<(Option<FlowConfig>, u32), FlowConfigError> {
    let mut parts = flow.clone().into_parts();
    let mut updated_count: u32 = 0;

    for probed in local_probed {
        let Ok(self_slot) = FlowHostSlot::new(probed.current_host) else {
            continue;
        };
        let existing_idx = parts.devices.iter().position(|d| *d.key() == probed.key);
        let mut peer_map: BTreeMap<FlowPeerName, FlowHostSlot> = existing_idx
            .map(|idx| parts.devices[idx].peer_slots().clone())
            .unwrap_or_default();

        // Remove any stale peer slot that collides with the live `self_slot`.
        peer_map.retain(|_, slot| *slot != self_slot);

        let mut used_slots: Vec<u8> = vec![self_slot.get()];
        for slot in peer_map.values() {
            if !used_slots.contains(&slot.get()) {
                used_slots.push(slot.get());
            }
        }

        for configured_peer in &parts.peers {
            let candidate_slot = detect_peer_slot_for_device(
                probed,
                &configured_peer.name,
                peer_announces,
                parts.peers.len(),
            );
            let Some(raw_slot) = candidate_slot else {
                continue;
            };
            if raw_slot == self_slot.get() || raw_slot >= probed.host_count.max(1) {
                continue;
            }
            let Ok(valid_slot) = FlowHostSlot::new(raw_slot) else {
                continue;
            };
            // Never assign the same Easy-Switch channel to two distinct peers.
            let taken_by_other = peer_map.iter().any(|(other_peer, other_slot)| {
                *other_peer != configured_peer.name && *other_slot == valid_slot
            });
            if taken_by_other {
                continue;
            }
            if peer_map.get(&configured_peer.name) != Some(&valid_slot) {
                peer_map.insert(configured_peer.name.clone(), valid_slot);
                updated_count = updated_count.saturating_add(1);
                if !used_slots.contains(&raw_slot) {
                    used_slots.push(raw_slot);
                }
            }
        }

        let new_device = FlowDevice::new(probed.key.clone(), self_slot, peer_map)?;
        if let Some(idx) = existing_idx {
            if parts.devices[idx] != new_device {
                if parts.devices[idx].self_slot() != self_slot {
                    updated_count = updated_count.saturating_add(1);
                }
                parts.devices[idx] = new_device;
            }
        } else {
            updated_count = updated_count.saturating_add(1);
            parts.devices.push(new_device);
        }
    }

    if updated_count == 0 {
        return Ok((None, 0));
    }
    let validated = FlowConfig::try_from(parts)?;
    if &validated == flow {
        Ok((None, 0))
    } else {
        Ok((Some(validated), updated_count))
    }
}

fn detect_peer_slot_for_device(
    probed: &LocalProbedDevice,
    peer_name: &FlowPeerName,
    peer_announces: &[PeerAnnouncedSnapshot],
    total_configured_peers: usize,
) -> Option<u8> {
    let snap = peer_announces.iter().find(|s| s.peer_name == *peer_name);

    // 1. Authoritative live AnnounceDevices report from the peer itself.
    if let Some(snap) = snap {
        for view in &snap.devices {
            if let Some(view_id) = view.identity.as_option()
                && same_device(view_id, &probed.identity).unwrap_or(false)
                && let Ok(slot) = u8::try_from(view.channel_to_me)
                && slot < FlowHostSlot::MAX_HOSTS
                && slot != probed.current_host
            {
                return Some(slot);
            }
        }
    }

    // 2. Local HID++ 0x1815 HostsInfo EEPROM friendly slot name matching.
    if !probed.slots.is_empty() {
        let mut candidate_names: Vec<&str> = vec![peer_name.as_str()];
        if let Some(machine) = snap.and_then(|s| s.machine_name.as_deref()) {
            let trimmed = machine.trim();
            if !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case(peer_name.as_str()) {
                candidate_names.push(trimmed);
            }
        }

        for target_name in candidate_names {
            let matching_slots: Vec<u8> = probed
                .slots
                .iter()
                .filter(|slot| {
                    slot.index != probed.current_host
                        && (slot.paired || slot.name.is_some())
                        && slot.name.as_deref().is_some_and(|stored| {
                            slot_name_matches(stored, target_name, slot.name_max_len)
                        })
                })
                .map(|slot| slot.index)
                .collect();
            if matching_slots.len() == 1 {
                return Some(matching_slots[0]);
            }
        }

        // 3. Unambiguous 2-host deduction: when only 1 Flow peer is configured
        // and the device has `current_host` plus exactly ONE other paired slot.
        if total_configured_peers == 1 {
            let other_paired: Vec<u8> = probed
                .slots
                .iter()
                .filter(|slot| {
                    slot.index != probed.current_host && (slot.paired || slot.name.is_some())
                })
                .map(|slot| slot.index)
                .collect();
            if other_paired.len() == 1 {
                return Some(other_paired[0]);
            }
        }
    }

    None
}

/// Compares a `0x1815` stored friendly host name against `expected`, accounting
/// for firmware `name_max_len` byte truncation (often 11-24 UTF-8 bytes).
fn slot_name_matches(stored: &str, expected: &str, max_len: u8) -> bool {
    let s = stored.trim();
    let e = expected.trim();
    if s.is_empty() || e.is_empty() {
        return false;
    }
    if s.eq_ignore_ascii_case(e) {
        return true;
    }
    let cap = usize::from(max_len);
    if cap >= 4 && s.len() == cap && e.len() > cap {
        return e
            .as_bytes()
            .get(..cap)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(s.as_bytes()));
    }
    false
}

/// Persist auto-detected Easy-Switch device channels to `path` with optimistic
/// concurrency retries.
pub(crate) fn persist_auto_detected_channels(
    path: &Path,
    local_probed: &[LocalProbedDevice],
    peer_announces: &[PeerAnnouncedSnapshot],
) -> Result<u32, SavePeerError> {
    let mut retries = 0;
    loop {
        let mut edit = ConfigEdit::load(path)?;
        let (updated, count) =
            merge_auto_detected_channels(&edit.config().flow, local_probed, peer_announces)?;
        let Some(flow) = updated else {
            return Ok(0);
        };
        edit.config_mut().flow = flow;
        match edit.commit() {
            Ok(_) => return Ok(count),
            Err(ConfigError::Conflict { .. }) if retries < SAVE_RETRIES => {}
            Err(error) => return Err(error.into()),
        }
        retries += 1;
    }
}

/// Persist a passively learned LAN MAC address onto the peer with `peer_key`
/// when that peer does not yet have a configured `mac_address`.
pub(crate) fn persist_learned_peer_mac(
    path: &Path,
    peer_key: FlowPublicKey,
    raw_mac: &str,
) -> Result<bool, SavePeerError> {
    let canonical = canonicalize_mac_address(raw_mac)?;
    let mut retries = 0;
    loop {
        let mut edit = ConfigEdit::load(path)?;
        let mut parts = edit.config().flow.clone().into_parts();
        let Some(peer) = parts.peers.iter_mut().find(|p| p.public_key == peer_key) else {
            return Ok(false);
        };
        if peer.mac_address.is_some() {
            return Ok(false);
        }
        peer.mac_address = Some(canonical.clone());
        edit.config_mut().flow = FlowConfig::try_from(parts)?;
        match edit.commit() {
            Ok(_) => return Ok(true),
            Err(ConfigError::Conflict { .. }) if retries < SAVE_RETRIES => {}
            Err(error) => return Err(error.into()),
        }
        retries += 1;
    }
}

/// Build an outgoing [`proto::LayoutSync`] notification from `flow` and
/// `local_public_key`.
pub(crate) fn build_outgoing_layout_sync(
    flow: &FlowConfig,
    local_public_key: FlowPublicKey,
) -> Option<proto::LayoutSync> {
    if flow.topology_revision == 0 && flow.layout().is_empty() && flow.topology().is_empty() {
        return None;
    }
    let key_for_host = |host: &str| -> Option<Vec<u8>> {
        if host == SELF_CHANNEL {
            Some(local_public_key.as_bytes().to_vec())
        } else {
            flow.peers()
                .iter()
                .find(|p| p.name.as_str() == host)
                .map(|p| p.public_key.as_bytes().to_vec())
        }
    };

    let nodes: Vec<proto::TopologyNode> = flow
        .topology()
        .iter()
        .filter_map(|node| {
            Some(proto::TopologyNode {
                public_key: key_for_host(&node.host)?,
                machine_name: node.host.clone(),
                x_px: node.x_px,
                y_px: node.y_px,
                width_px: node.width_px,
                height_px: node.height_px,
                ..Default::default()
            })
        })
        .collect();

    let mut bindings: Vec<proto::EdgeBinding> = Vec::new();
    for layout in flow.effective_layout() {
        if let Some(peer) = flow.peers().iter().find(|p| p.name == layout.peer) {
            bindings.push(proto::EdgeBinding {
                from_public_key: local_public_key.as_bytes().to_vec(),
                from_side: proto_side(layout.edge).into(),
                to_public_key: peer.public_key.as_bytes().to_vec(),
                ..Default::default()
            });
        }
    }

    if nodes.is_empty() && bindings.is_empty() {
        return None;
    }
    Some(proto::LayoutSync {
        revision: flow.topology_revision.max(1),
        nodes,
        bindings,
        ..Default::default()
    })
}

/// Apply an incoming [`proto::LayoutSync`] from `sender_key`, translating its
/// public keys into `self` and configured local peer names and deriving
/// reciprocal screen edges (`Left <-> Right`, `Top <-> Bottom`).
pub(crate) fn apply_incoming_layout_sync(
    flow: &FlowConfig,
    sender_key: FlowPublicKey,
    sync: &proto::LayoutSync,
    local_public_key: FlowPublicKey,
) -> Result<Option<FlowConfig>, FlowConfigError> {
    if sync.revision == 0 || sync.revision <= flow.topology_revision {
        return Ok(None);
    }
    if !flow.peers().iter().any(|p| p.public_key == sender_key) {
        return Ok(None);
    }

    let mut parts = flow.clone().into_parts();
    let host_for_bytes =
        |bytes: &[u8], peers: &[openlogi_core::config::FlowPeer]| -> Option<String> {
            let arr: [u8; 32] = bytes.try_into().ok()?;
            let pk = FlowPublicKey::from_bytes(arr);
            if pk == local_public_key {
                Some(SELF_CHANNEL.to_owned())
            } else {
                peers
                    .iter()
                    .find(|p| p.public_key == pk)
                    .map(|p| p.name.as_str().to_owned())
            }
        };

    if !sync.nodes.is_empty() {
        let mut translated_nodes = Vec::new();
        for node in &sync.nodes {
            if node.width_px == 0 || node.height_px == 0 {
                continue;
            }
            if let Some(host) = host_for_bytes(&node.public_key, &parts.peers)
                && !translated_nodes
                    .iter()
                    .any(|existing: &FlowTopologyNode| existing.host == host)
            {
                translated_nodes.push(FlowTopologyNode {
                    host,
                    x_px: node.x_px,
                    y_px: node.y_px,
                    width_px: node.width_px,
                    height_px: node.height_px,
                });
            }
        }
        if translated_nodes.iter().any(|n| n.host == SELF_CHANNEL) && translated_nodes.len() >= 2 {
            parts.topology = translated_nodes;
        }
    }

    let mut edge_by_side: BTreeMap<FlowEdge, FlowPeerName> = parts
        .layout
        .iter()
        .map(|l| (l.edge, l.peer.clone()))
        .collect();

    for binding in &sync.bindings {
        let Some(side) = binding.from_side.as_known().and_then(flow_edge_from_proto) else {
            continue;
        };
        let Ok(from_arr) = <[u8; 32]>::try_from(binding.from_public_key.as_slice()) else {
            continue;
        };
        let Ok(to_arr) = <[u8; 32]>::try_from(binding.to_public_key.as_slice()) else {
            continue;
        };
        let from_pk = FlowPublicKey::from_bytes(from_arr);
        let to_pk = FlowPublicKey::from_bytes(to_arr);

        if from_pk == local_public_key {
            if let Some(peer) = parts.peers.iter().find(|p| p.public_key == to_pk) {
                // Remove any old edge pointing to the same peer before rebinding.
                edge_by_side.retain(|_, p| *p != peer.name);
                edge_by_side.insert(side, peer.name.clone());
            }
        } else if to_pk == local_public_key
            && let Some(peer) = parts.peers.iter().find(|p| p.public_key == from_pk)
        {
            let reciprocal = side.opposite();
            edge_by_side.retain(|_, p| *p != peer.name);
            edge_by_side.insert(reciprocal, peer.name.clone());
        }
    }

    parts.layout = edge_by_side
        .into_iter()
        .map(|(edge, peer)| FlowLayout { edge, peer })
        .collect();
    parts.topology_revision = sync.revision;

    let updated = FlowConfig::try_from(parts)?;
    if &updated == flow {
        Ok(None)
    } else {
        Ok(Some(updated))
    }
}

/// Persist an incoming [`proto::LayoutSync`] into `path` when its revision is
/// newer than the on-disk `topology_revision`.
pub(crate) fn persist_incoming_layout_sync(
    path: &Path,
    sender_key: FlowPublicKey,
    sync: &proto::LayoutSync,
    local_public_key: FlowPublicKey,
) -> Result<bool, SavePeerError> {
    let mut retries = 0;
    loop {
        let mut edit = ConfigEdit::load(path)?;
        let Some(updated) =
            apply_incoming_layout_sync(&edit.config().flow, sender_key, sync, local_public_key)?
        else {
            return Ok(false);
        };
        edit.config_mut().flow = updated;
        match edit.commit() {
            Ok(_) => return Ok(true),
            Err(ConfigError::Conflict { .. }) if retries < SAVE_RETRIES => {}
            Err(error) => return Err(error.into()),
        }
        retries += 1;
    }
}

const fn proto_side(edge: FlowEdge) -> proto::Side {
    match edge {
        FlowEdge::Left => proto::Side::Left,
        FlowEdge::Right => proto::Side::Right,
        FlowEdge::Top => proto::Side::Top,
        FlowEdge::Bottom => proto::Side::Bottom,
    }
}

const fn flow_edge_from_proto(side: proto::Side) -> Option<FlowEdge> {
    match side {
        proto::Side::Left => Some(FlowEdge::Left),
        proto::Side::Right => Some(FlowEdge::Right),
        proto::Side::Top => Some(FlowEdge::Top),
        proto::Side::Bottom => Some(FlowEdge::Bottom),
        proto::Side::Unspecified => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openlogi_core::config::{FlowConfigParts, FlowPeer};
    use openlogi_core::hid::HostConnection;
    use openlogi_flow::identity::CanonicalDeviceIdentifier;

    fn unit_id(u: u32) -> proto::DeviceIdentity {
        proto::DeviceIdentity {
            ids: vec![CanonicalDeviceIdentifier::unit_id(u).into()],
            ..Default::default()
        }
    }

    fn slot_info(index: u8, paired: bool, name: Option<&str>, max_len: u8) -> EasySwitchSlot {
        EasySwitchSlot {
            index,
            paired,
            connection: HostConnection::Bolt,
            name: name.map(str::to_owned),
            name_max_len: max_len,
            os: None,
        }
    }

    #[test]
    fn auto_detect_matches_0x1815_truncated_names_and_peer_announces() {
        let laptop_name = FlowPeerName::new("Workstation-Laptop").unwrap();
        let studio_name = FlowPeerName::new("Studio").unwrap();
        let flow = FlowConfig::try_from(FlowConfigParts {
            enabled: true,
            peers: vec![
                FlowPeer {
                    name: laptop_name.clone(),
                    public_key: FlowPublicKey::from_bytes([1; 32]),
                    addresses: Vec::new(),
                    mac_address: None,
                },
                FlowPeer {
                    name: studio_name.clone(),
                    public_key: FlowPublicKey::from_bytes([2; 32]),
                    addresses: Vec::new(),
                    mac_address: None,
                },
            ],
            ..FlowConfigParts::default()
        })
        .unwrap();

        let mouse_key = PhysicalDeviceKey::parse("unit:0000000a").unwrap();
        // Mouse is on slot 0 here; slot 1 stores 11-byte truncated "Workstation";
        // slot 2 has no stored name, but Studio announces `channel_to_me = 2`!
        let local_probed = vec![LocalProbedDevice {
            key: mouse_key.clone(),
            identity: unit_id(0x0a),
            current_host: 0,
            host_count: 3,
            slots: vec![
                slot_info(0, true, Some("Desktop"), 11),
                slot_info(1, true, Some("Workstation"), 11),
                slot_info(2, true, None, 11),
            ],
        }];
        let mut studio_view = proto::DeviceView {
            channel_to_me: 2,
            connected: false,
            host_count: 3,
            ..Default::default()
        };
        *studio_view.identity.get_or_insert_default() = unit_id(0x0a);
        let announces = vec![PeerAnnouncedSnapshot {
            peer_name: studio_name.clone(),
            machine_name: Some("Studio-PC".to_owned()),
            devices: vec![studio_view],
        }];

        let (updated, count) =
            merge_auto_detected_channels(&flow, &local_probed, &announces).unwrap();
        let updated = updated.expect("channels discovered");
        assert!(count >= 2);
        let dev = updated
            .devices()
            .iter()
            .find(|d| *d.key() == mouse_key)
            .expect("mouse added");
        assert_eq!(dev.self_slot().get(), 0);
        assert_eq!(dev.peer_slot(laptop_name.as_str()).unwrap().get(), 1);
        assert_eq!(dev.peer_slot(studio_name.as_str()).unwrap().get(), 2);
    }

    #[test]
    fn incoming_layout_sync_derives_reciprocal_left_edge_and_2d_topology() {
        let local_pk = FlowPublicKey::from_bytes([0x11; 32]);
        let sender_pk = FlowPublicKey::from_bytes([0x22; 32]);
        let peer_name = FlowPeerName::new("Desk").unwrap();
        let flow = FlowConfig::try_from(FlowConfigParts {
            enabled: true,
            peers: vec![FlowPeer {
                name: peer_name.clone(),
                public_key: sender_pk,
                addresses: Vec::new(),
                mac_address: None,
            }],
            ..FlowConfigParts::default()
        })
        .unwrap();

        // Sender (`Desk`) placed us to its RIGHT (`from = Desk, side = Right, to = Us`).
        // Our reciprocal layout MUST place `Desk` on our LEFT (`FlowEdge::Left`)!
        let sync = proto::LayoutSync {
            revision: 100,
            nodes: vec![
                proto::TopologyNode {
                    public_key: sender_pk.as_bytes().to_vec(),
                    x_px: 0,
                    y_px: 0,
                    width_px: 2560,
                    height_px: 1440,
                    ..Default::default()
                },
                proto::TopologyNode {
                    public_key: local_pk.as_bytes().to_vec(),
                    x_px: 2560,
                    y_px: 0,
                    width_px: 1920,
                    height_px: 1080,
                    ..Default::default()
                },
            ],
            bindings: vec![proto::EdgeBinding {
                from_public_key: sender_pk.as_bytes().to_vec(),
                from_side: proto::Side::Right.into(),
                to_public_key: local_pk.as_bytes().to_vec(),
                ..Default::default()
            }],
            ..Default::default()
        };

        let updated = apply_incoming_layout_sync(&flow, sender_pk, &sync, local_pk)
            .unwrap()
            .expect("layout updated");
        assert_eq!(updated.topology_revision, 100);
        assert_eq!(
            updated.layout(),
            &[FlowLayout {
                edge: FlowEdge::Left,
                peer: peer_name,
            }]
        );
        assert_eq!(updated.topology().len(), 2);
        assert!(
            updated
                .topology()
                .iter()
                .any(|n| n.host == "self" && n.x_px == 2560)
        );
    }
}
