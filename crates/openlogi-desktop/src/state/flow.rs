//! Flow: the `[flow]` section of `config.toml` as the Flow window edits it,
//! and the link state the agent reports for each peer.
//!
//! The agent owns every peer session; this module only reads their states
//! from the snapshot. Each edit is built on [`FlowConfigParts`] and checked by
//! `FlowConfig::try_from`, so a change that would break one of `[flow]`'s
//! invariants is refused before anything is written.

use std::collections::BTreeMap;

use openlogi_core::config::{
    FlowConfig, FlowConfigError, FlowConfigParts, FlowDevice, FlowEdge, FlowHostSlot, FlowLayout,
    FlowPeerName, FlowTopologyNode, FlowTransferMode, SELF_CHANNEL, TOPOLOGY_SNAP_TOLERANCE_PX,
    canonicalize_mac_address,
};
use openlogi_core::device::DeviceKind;
use openlogi_core::device_order::PhysicalDeviceKey;
use openlogi_ipc::{
    FlowDisplayRect, FlowLinkState, FlowPairTarget, FlowPairingCommandError, FlowPairingPhase,
    FlowPeerStatus, FlowStatus, FlowTransferProgress,
};
use tracing::warn;

use super::events::StateEvents;
use super::{AppState, Load, StateEvent};
use crate::services::ipc::{
    CancelFlowPairing, Command, ConfirmFlowPairing, FlowAutoDetectChannels, FlowCancelTransfer,
    FlowSwitchToPeer, FlowWakePeer, PairFlowPeer, StartFlowPairing, StopFlowPairing,
};

/// A computer one of a device's Easy-Switch channels leads to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FlowHost {
    /// This computer.
    This,
    /// A paired peer.
    Peer(FlowPeerName),
}

/// A device the Flow window lists: one this computer knows that can switch
/// computers with Easy-Switch, or one `[flow.devices]` names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FlowDeviceRow {
    pub(crate) key: PhysicalDeviceKey,
    pub(crate) name: String,
    /// `None` for a configured device this computer has never seen.
    pub(crate) kind: Option<DeviceKind>,
    /// The channel the device is on now, when a read has said so.
    pub(crate) current: Option<FlowHostSlot>,
    /// Its `[flow.devices]` entry, when it takes part in Flow.
    pub(crate) config: Option<FlowDevice>,
    /// Awake on this computer with a route, so a handoff can include it now.
    pub(crate) online: bool,
    /// `false` for a HID++ 1.0 device, which has no host change (`0x1814`):
    /// the agent cannot prepare its switch, and refuses the whole transfer
    /// then. A device without the hosts list (`0x1815`) still switches.
    pub(crate) switchable: bool,
}

impl FlowDeviceRow {
    /// The channel this device uses to reach `host`.
    pub(crate) fn slot(&self, host: &FlowHost) -> Option<FlowHostSlot> {
        let config = self.config.as_ref()?;
        match host {
            FlowHost::This => Some(config.self_slot()),
            FlowHost::Peer(peer) => config.peer_slot(peer.as_str()),
        }
    }

    /// Whether another computer than `host` already uses `slot`.
    pub(crate) fn slot_taken(&self, host: &FlowHost, slot: FlowHostSlot) -> bool {
        let Some(config) = &self.config else {
            return false;
        };
        let by_this = *host != FlowHost::This && config.self_slot() == slot;
        let by_peer = config.peer_slots().iter().any(|(peer, used)| {
            *used == slot && !matches!(host, FlowHost::Peer(own) if own == peer)
        });
        by_this || by_peer
    }
}

/// How far Flow is from switching.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FlowHealth {
    /// `[flow] enabled` is off.
    Off,
    /// No peer is paired.
    NoPeers,
    /// At least one edge leads to a peer the pointer can cross to now.
    Ready,
    /// Peers are paired, but none can be reached.
    Blocked,
}

/// Something that keeps one peer from working.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FlowIssue {
    /// No edge of this computer leads to the peer.
    Unplaced(FlowPeerName),
    /// No device has a channel for the peer.
    NoDevice(FlowPeerName),
    /// The agent has no working session with the peer; `None` when the agent
    /// is not connected or has not reported the peer yet.
    Unreachable {
        peer: FlowPeerName,
        link: Option<FlowLinkState>,
    },
    /// A device with a channel for the peer cannot switch computers. While
    /// it is online, no transfer to the peer can start.
    CannotSwitch { device: String, peer: FlowPeerName },
    /// None of the devices with a channel for the peer is online here.
    DevicesAway(FlowPeerName),
    /// A device that takes part in Flow stays behind when the pointer moves
    /// to the peer.
    NotFollowing { device: String, peer: FlowPeerName },
}

/// What the Flow window's summary and the main window's Flow button show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FlowReadiness {
    pub(crate) health: FlowHealth,
    /// Edges that lead to a reachable peer, in layout order.
    pub(crate) routes: Vec<FlowLayout>,
    pub(crate) issues: Vec<FlowIssue>,
}

/// Decide how ready `config` is, given the window's `devices`. The agent arms
/// an edge only for a connected peer, and a crossing hands over the online
/// devices with a channel for it, all or none: one that cannot switch keeps
/// every device here. That is what counts as reachable.
pub(crate) fn readiness(
    config: &FlowConfig,
    link: impl Fn(&str) -> Option<FlowLinkState>,
    devices: &[FlowDeviceRow],
) -> FlowReadiness {
    let quiet = |health| FlowReadiness {
        health,
        routes: Vec::new(),
        issues: Vec::new(),
    };
    if !config.enabled {
        return quiet(FlowHealth::Off);
    }
    if config.peers().is_empty() {
        return quiet(FlowHealth::NoPeers);
    }
    let row = |device: &FlowDevice| devices.iter().find(|row| &row.key == device.key());
    let name_of = |device: &FlowDevice| {
        row(device).map_or_else(|| device.key().as_str().to_owned(), |row| row.name.clone())
    };
    let mut routes = Vec::new();
    let mut issues = Vec::new();
    for peer in config.peers() {
        let name = &peer.name;
        let edges: Vec<&FlowLayout> = config
            .layout()
            .iter()
            .filter(|layout| &layout.peer == name)
            .collect();
        let (following, staying): (Vec<&FlowDevice>, Vec<&FlowDevice>) = config
            .devices()
            .iter()
            .partition(|device| device.peer_slot(name.as_str()).is_some());
        if edges.is_empty() {
            issues.push(FlowIssue::Unplaced(name.clone()));
            continue;
        }
        if following.is_empty() {
            issues.push(FlowIssue::NoDevice(name.clone()));
            continue;
        }
        let stuck: Vec<&FlowDevice> = following
            .iter()
            .copied()
            .filter(|device| row(device).is_some_and(|row| !row.switchable))
            .collect();
        issues.extend(stuck.iter().map(|device| FlowIssue::CannotSwitch {
            device: name_of(device),
            peer: name.clone(),
        }));
        let online = |device: &&FlowDevice| row(device).is_some_and(|row| row.online);
        match (stuck.iter().any(online), following.iter().any(online)) {
            // An online device that cannot switch keeps every device here;
            // `CannotSwitch` already names it.
            (true, _) => {}
            (false, false) => issues.push(FlowIssue::DevicesAway(name.clone())),
            (false, true) => match link(name.as_str()) {
                Some(FlowLinkState::Connected) => routes.extend(edges.into_iter().cloned()),
                state => issues.push(FlowIssue::Unreachable {
                    peer: name.clone(),
                    link: state,
                }),
            },
        }
        issues.extend(staying.into_iter().map(|device| FlowIssue::NotFollowing {
            device: name_of(device),
            peer: name.clone(),
        }));
    }
    FlowReadiness {
        health: if routes.is_empty() {
            FlowHealth::Blocked
        } else {
            FlowHealth::Ready
        },
        routes,
        issues,
    }
}

/// `config` with `peer` on `edge` and on no other edge. Unchanged when `peer`
/// is already on `edge`, so choosing the side it is on keeps every other side
/// a hand-edited `[flow.layout]` gave it. A peer already on `edge` takes
/// `peer`'s old edge, or leaves the arrangement when `peer` had none.
pub(crate) fn placed(
    config: &FlowConfig,
    peer: &FlowPeerName,
    edge: FlowEdge,
) -> Result<FlowConfig, FlowConfigError> {
    if config
        .layout()
        .iter()
        .any(|layout| &layout.peer == peer && layout.edge == edge)
    {
        return Ok(config.clone());
    }
    let mut parts = config.clone().into_parts();
    let previous = parts
        .layout
        .iter()
        .find(|layout| &layout.peer == peer)
        .map(|layout| layout.edge);
    parts.layout.retain(|layout| &layout.peer != peer);
    match previous {
        Some(old) => {
            if let Some(occupant) = parts.layout.iter_mut().find(|layout| layout.edge == edge) {
                occupant.edge = old;
            }
        }
        None => parts.layout.retain(|layout| layout.edge != edge),
    }
    parts.layout.push(FlowLayout {
        edge,
        peer: peer.clone(),
    });
    if !parts.topology.is_empty() {
        sync_topology_to_layout(&mut parts);
    }
    FlowConfig::try_from(parts)
}

const DEFAULT_DESK_W: u32 = 1_920;
const DEFAULT_DESK_H: u32 = 1_080;

fn sync_topology_to_layout(parts: &mut FlowConfigParts) {
    let (self_x, self_y, self_w, self_h) = parts
        .topology
        .iter()
        .find(|node| node.host == SELF_CHANNEL)
        .map_or((0, 0, DEFAULT_DESK_W, DEFAULT_DESK_H), |node| {
            (
                node.x_px,
                node.y_px,
                node.width_px.max(1),
                node.height_px.max(1),
            )
        });

    let mut nodes = vec![FlowTopologyNode {
        host: SELF_CHANNEL.to_owned(),
        x_px: self_x,
        y_px: self_y,
        width_px: self_w,
        height_px: self_h,
    }];
    let sw = i32::try_from(self_w).unwrap_or(1_920);
    let sh = i32::try_from(self_h).unwrap_or(1_080);

    for entry in &parts.layout {
        let host = entry.peer.to_string();
        if nodes.iter().any(|n| n.host == host) {
            continue;
        }
        let (pw, ph) = parts
            .topology
            .iter()
            .find(|n| n.host == host)
            .map_or((self_w, self_h), |n| {
                (n.width_px.max(1), n.height_px.max(1))
            });
        let pwi = i32::try_from(pw).unwrap_or(sw);
        let phi = i32::try_from(ph).unwrap_or(sh);
        let (x_px, y_px) = match entry.edge {
            FlowEdge::Left => (self_x.saturating_sub(pwi), self_y),
            FlowEdge::Right => (self_x.saturating_add(sw), self_y),
            FlowEdge::Top => (self_x, self_y.saturating_sub(phi)),
            FlowEdge::Bottom => (self_x, self_y.saturating_add(sh)),
        };
        nodes.push(FlowTopologyNode {
            host,
            x_px,
            y_px,
            width_px: pw,
            height_px: ph,
        });
    }
    parts.topology = nodes;
    parts.topology_revision = parts.topology_revision.saturating_add(1);
}

/// Snap `(x_px, y_px)` within [`TOPOLOGY_SNAP_TOLERANCE_PX`] (`24 px`) of the
/// `"self"` desk rectangle's outer borders and centers.
pub(crate) fn snap_peer_box_to_self(
    self_node: &FlowTopologyNode,
    mut x_px: i32,
    mut y_px: i32,
    width_px: u32,
    height_px: u32,
) -> (i32, i32) {
    let sw = i32::try_from(self_node.width_px.max(1)).unwrap_or(1_920);
    let sh = i32::try_from(self_node.height_px.max(1)).unwrap_or(1_080);
    let pw = i32::try_from(width_px.max(1)).unwrap_or(1_920);
    let ph = i32::try_from(height_px.max(1)).unwrap_or(1_080);
    let tol = TOPOLOGY_SNAP_TOLERANCE_PX;

    let self_left = self_node.x_px;
    let self_right = self_node.x_px.saturating_add(sw);
    let self_top = self_node.y_px;
    let self_bottom = self_node.y_px.saturating_add(sh);

    for candidate_x in [
        self_left.saturating_sub(pw),
        self_right,
        self_left,
        self_right.saturating_sub(pw),
    ] {
        if (x_px - candidate_x).abs() <= tol {
            x_px = candidate_x;
            break;
        }
    }

    for candidate_y in [
        self_top.saturating_sub(ph),
        self_bottom,
        self_top,
        self_bottom.saturating_sub(ph),
    ] {
        if (y_px - candidate_y).abs() <= tol {
            y_px = candidate_y;
            break;
        }
    }

    (x_px, y_px)
}

/// `config` with `device` on `slot` for `host`, or no longer reaching `host`
/// when `slot` is `None`. A device that stops reaching this computer leaves
/// Flow. A device joining Flow for a peer reaches this computer on `current`,
/// the channel it is on now, or else on the lowest channel the peer leaves
/// free; the window shows that channel so a wrong guess can be corrected.
pub(crate) fn with_channel(
    config: &FlowConfig,
    device: &PhysicalDeviceKey,
    host: &FlowHost,
    slot: Option<FlowHostSlot>,
    current: Option<FlowHostSlot>,
) -> Result<FlowConfig, FlowConfigError> {
    let mut parts = config.clone().into_parts();
    let index = parts.devices.iter().position(|entry| entry.key() == device);
    let existing = index.and_then(|index| parts.devices.get(index));
    let entry = match (host, slot) {
        (FlowHost::This, None) => None,
        (FlowHost::This, Some(slot)) => Some(FlowDevice::new(
            device.clone(),
            slot,
            existing.map_or_else(Default::default, |entry| entry.peer_slots().clone()),
        )?),
        (FlowHost::Peer(peer), slot) => {
            let (self_slot, mut peers) = match (existing, slot) {
                (Some(entry), _) => (entry.self_slot(), entry.peer_slots().clone()),
                (None, Some(slot)) => (joining_self_slot(current, slot)?, BTreeMap::new()),
                (None, None) => return Ok(config.clone()),
            };
            match slot {
                Some(slot) => peers.insert(peer.clone(), slot),
                None => peers.remove(peer),
            };
            Some(FlowDevice::new(device.clone(), self_slot, peers)?)
        }
    };
    match (index, entry) {
        (Some(index), Some(entry)) => {
            if let Some(slot) = parts.devices.get_mut(index) {
                *slot = entry;
            }
        }
        (Some(index), None) => {
            parts.devices.remove(index);
        }
        (None, Some(entry)) => parts.devices.push(entry),
        (None, None) => {}
    }
    FlowConfig::try_from(parts)
}

fn joining_self_slot(
    current: Option<FlowHostSlot>,
    peer: FlowHostSlot,
) -> Result<FlowHostSlot, FlowConfigError> {
    if let Some(current) = current.filter(|current| *current != peer) {
        return Ok(current);
    }
    let free = (0..FlowHostSlot::MAX_HOSTS)
        .find(|slot| *slot != peer.get())
        .unwrap_or_default();
    FlowHostSlot::new(free)
}

/// `config` without `peer`: no edge leads to it and no device keeps a
/// channel for it.
pub(crate) fn forgotten(
    config: &FlowConfig,
    peer: &FlowPeerName,
) -> Result<FlowConfig, FlowConfigError> {
    let mut parts = config.clone().into_parts();
    parts.peers.retain(|entry| &entry.name != peer);
    parts.layout.retain(|layout| &layout.peer != peer);
    if !parts.topology.is_empty() {
        let before = parts.topology.len();
        parts.topology.retain(|node| node.host != peer.as_str());
        if parts.topology.len() != before {
            parts.topology_revision = parts.topology_revision.saturating_add(1);
        }
    }
    parts.devices = parts
        .devices
        .into_iter()
        .map(|device| {
            let mut peers = device.peer_slots().clone();
            peers.remove(peer);
            FlowDevice::new(device.key().clone(), device.self_slot(), peers)
        })
        .collect::<Result<_, _>>()?;
    FlowConfig::try_from(parts)
}

/// Device kinds that move the pointer or type, the ones a Flow handoff is for.
fn takes_part_in_flow(kind: DeviceKind) -> bool {
    kind.is_keyboard_family()
        || matches!(
            kind,
            DeviceKind::Mouse | DeviceKind::Trackball | DeviceKind::Touchpad
        )
}

impl AppState {
    /// The `[flow]` section as last loaded or saved.
    #[must_use]
    pub(crate) fn flow_config(&self) -> &FlowConfig {
        &self.config.flow
    }

    /// The agent's link state with `peer`, or `None` while no agent is
    /// connected or it has not reported the peer.
    #[must_use]
    pub(crate) fn flow_link(&self, peer: &str) -> Option<FlowLinkState> {
        self.flow_peer_status(peer).map(|status| status.state)
    }

    /// Full runtime status reported by the agent for `peer`, when connected to
    /// the agent.
    #[must_use]
    pub(crate) fn flow_peer_status(&self, peer: &str) -> Option<&FlowPeerStatus> {
        self.agent_status()?;
        self.agent
            .flow
            .peers
            .iter()
            .find(|status| status.name.as_str() == peer)
    }

    /// Multi-monitor layout of this computer as reported by the agent.
    #[must_use]
    pub(crate) fn flow_local_displays(&self) -> &[FlowDisplayRect] {
        if self.agent_status().is_none() {
            return &[];
        }
        &self.agent.flow.local_displays
    }

    /// Live incoming bulk file transfer progress, when active.
    #[must_use]
    pub(crate) fn flow_active_transfer(&self) -> Option<&FlowTransferProgress> {
        self.agent_status()?;
        self.agent.flow.active_transfer.as_ref()
    }

    /// How ready Flow is to switch.
    #[must_use]
    pub(crate) fn flow_readiness(&self) -> FlowReadiness {
        readiness(
            &self.config.flow,
            |peer| self.flow_link(peer),
            &self.flow_devices(),
        )
    }

    /// The devices the Flow window lists, in the device list's order, then
    /// configured devices this computer has never seen. A device that cannot
    /// switch is listed only while `[flow.devices]` names it, so it can be set
    /// to Off.
    #[must_use]
    pub(crate) fn flow_devices(&self) -> Vec<FlowDeviceRow> {
        let configured = self.config.flow.devices();
        let mut rows: Vec<FlowDeviceRow> = Vec::new();
        for record in self.devices() {
            if !record.is_persistent() || !takes_part_in_flow(record.kind) {
                continue;
            }
            let Some(identity) =
                PhysicalDeviceKey::parse(&record.config_key).and_then(|key| key.to_identity())
            else {
                continue;
            };
            // `[flow.devices]` may name the device by its other identifier, as
            // the agent accepts; the row then carries that key, so edits and
            // readiness find the entry.
            let config = configured
                .iter()
                .find(|device| {
                    device.key() == &identity
                        || device
                            .key()
                            .names_identity(record.serial_number.as_deref(), record.unit_id)
                })
                .cloned();
            let key = config
                .as_ref()
                .map_or(identity, |device| device.key().clone());
            // A device reached on two routes has a record for each; like the
            // agent, the online, addressable one decides.
            let online = record.addressable_route().is_some();
            let switchable = !record.hidpp10;
            if let Some(row) = rows.iter_mut().find(|row| row.key == key) {
                row.online |= online;
                row.switchable &= switchable;
                continue;
            }
            let current = match self.pointer.reads.easy_switch_load(&record.device_key()) {
                Some(Load::Ready(hosts)) => {
                    hosts.current.and_then(|slot| FlowHostSlot::new(slot).ok())
                }
                _ => None,
            };
            rows.push(FlowDeviceRow {
                config,
                key,
                name: record.display_name.clone(),
                kind: Some(record.kind),
                current,
                online,
                switchable,
            });
        }
        rows.retain(|row| row.switchable || row.config.is_some());
        for device in configured {
            if !rows.iter().any(|row| &row.key == device.key()) {
                rows.push(FlowDeviceRow {
                    key: device.key().clone(),
                    name: device.key().as_str().to_owned(),
                    kind: None,
                    current: None,
                    config: Some(device.clone()),
                    online: false,
                    switchable: true,
                });
            }
        }
        rows
    }

    /// Turn Flow on or off.
    pub(crate) fn commit_flow_enabled(&mut self, enabled: bool) -> StateEvents {
        self.commit_flow("Flow switch", |flow| {
            let mut flow = flow.clone();
            flow.enabled = enabled;
            Ok(flow)
        })
    }

    /// Require Control to be held while the pointer crosses an edge, or not.
    pub(crate) fn commit_flow_require_modifier(&mut self, required: bool) -> StateEvents {
        self.commit_flow("Flow modifier", |flow| {
            let mut flow = flow.clone();
            flow.require_modifier = required;
            Ok(flow)
        })
    }

    /// Sync clipboard content across paired Flow computers, or keep it local.
    pub(crate) fn commit_flow_clipboard_sync(&mut self, enabled: bool) -> StateEvents {
        self.commit_flow("Flow clipboard sync", |flow| {
            let mut flow = flow.clone();
            flow.clipboard_sync = enabled;
            Ok(flow)
        })
    }

    /// Put `peer` beyond `edge` of this computer's screen.
    pub(crate) fn commit_flow_edge(&mut self, peer: &FlowPeerName, edge: FlowEdge) -> StateEvents {
        self.commit_flow("Flow arrangement", |flow| placed(flow, peer, edge))
    }

    /// Set the Easy-Switch channel `device` uses for `host`; see
    /// [`with_channel`].
    pub(crate) fn commit_flow_channel(
        &mut self,
        device: &PhysicalDeviceKey,
        host: &FlowHost,
        slot: Option<FlowHostSlot>,
    ) -> StateEvents {
        let current = self
            .flow_devices()
            .into_iter()
            .find(|row| &row.key == device)
            .and_then(|row| row.current);
        self.commit_flow("Flow channel", |flow| {
            with_channel(flow, device, host, slot, current)
        })
    }

    /// Stop trusting `peer` and remove every reference to it.
    pub(crate) fn commit_flow_forget(&mut self, peer: &FlowPeerName) -> StateEvents {
        self.commit_flow("Flow peer removal", |flow| forgotten(flow, peer))
    }

    /// Place `peer` at 2D coordinates `(x_px, y_px)` on the shared desk canvas
    /// with `24 px` magnetic edge snapping, updating `[[flow.topology]]`,
    /// bumping `topology_revision`, and re-deriving `[[flow.layout]]`.
    pub(crate) fn commit_flow_topology_placement(
        &mut self,
        peer: &FlowPeerName,
        x_px: i32,
        y_px: i32,
        width_px: u32,
        height_px: u32,
    ) -> StateEvents {
        self.commit_flow("Flow 2D topology placement", |flow| {
            let mut parts = flow.clone().into_parts();
            if parts.topology.is_empty() {
                sync_topology_to_layout(&mut parts);
            }
            let self_node = parts
                .topology
                .iter()
                .find(|n| n.host == SELF_CHANNEL)
                .cloned()
                .unwrap_or_else(|| FlowTopologyNode {
                    host: SELF_CHANNEL.to_owned(),
                    x_px: 0,
                    y_px: 0,
                    width_px: DEFAULT_DESK_W,
                    height_px: DEFAULT_DESK_H,
                });
            if !parts.topology.iter().any(|n| n.host == SELF_CHANNEL) {
                parts.topology.insert(0, self_node.clone());
            }
            let w = width_px.max(1);
            let h = height_px.max(1);
            let (snapped_x, snapped_y) = snap_peer_box_to_self(&self_node, x_px, y_px, w, h);
            let host = peer.to_string();
            parts.topology.retain(|n| {
                n.host == SELF_CHANNEL
                    || n.host == host
                    || !(n.x_px == snapped_x && n.y_px == snapped_y)
            });
            if let Some(existing) = parts.topology.iter_mut().find(|n| n.host == host) {
                existing.x_px = snapped_x;
                existing.y_px = snapped_y;
                existing.width_px = w;
                existing.height_px = h;
            } else {
                parts.topology.push(FlowTopologyNode {
                    host,
                    x_px: snapped_x,
                    y_px: snapped_y,
                    width_px: w,
                    height_px: h,
                });
            }
            parts.topology_revision = parts.topology_revision.saturating_add(1);
            let mut validated = FlowConfig::try_from(parts)?;
            let derived = validated.derive_adjacent_edges();
            if !derived.is_empty() {
                let mut updated = validated.into_parts();
                updated.layout = derived;
                validated = FlowConfig::try_from(updated)?;
            }
            Ok(validated)
        })
    }

    pub(crate) fn commit_flow_block_corners(&mut self, enabled: bool) -> StateEvents {
        self.commit_flow("Flow corner guard", |flow| {
            let mut parts = flow.clone().into_parts();
            parts.block_corners = enabled;
            FlowConfig::try_from(parts)
        })
    }

    pub(crate) fn commit_flow_corner_deadzone_px(&mut self, deadzone_px: u16) -> StateEvents {
        self.commit_flow("Flow corner deadzone", |flow| {
            let mut parts = flow.clone().into_parts();
            parts.corner_deadzone_px = deadzone_px;
            FlowConfig::try_from(parts)
        })
    }

    pub(crate) fn commit_flow_block_while_dragging(&mut self, enabled: bool) -> StateEvents {
        self.commit_flow("Flow drag guard", |flow| {
            let mut parts = flow.clone().into_parts();
            parts.block_while_dragging = enabled;
            FlowConfig::try_from(parts)
        })
    }

    pub(crate) fn commit_flow_fullscreen_suppression(&mut self, enabled: bool) -> StateEvents {
        self.commit_flow("Flow fullscreen suppression", |flow| {
            let mut parts = flow.clone().into_parts();
            parts.fullscreen_suppression = enabled;
            FlowConfig::try_from(parts)
        })
    }

    pub(crate) fn commit_flow_edge_highlight(&mut self, enabled: bool) -> StateEvents {
        self.commit_flow("Flow edge highlight", |flow| {
            let mut parts = flow.clone().into_parts();
            parts.edge_highlight = enabled;
            FlowConfig::try_from(parts)
        })
    }

    pub(crate) fn commit_flow_add_excluded_app(&mut self, raw: &str) -> StateEvents {
        let trimmed = raw
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(raw)
            .trim()
            .to_owned();
        if trimmed.is_empty() {
            return StateEvents::none();
        }
        self.commit_flow("Flow add excluded app", |flow| {
            let mut parts = flow.clone().into_parts();
            if !parts
                .excluded_apps
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(&trimmed))
            {
                parts.excluded_apps.push(trimmed);
            }
            FlowConfig::try_from(parts)
        })
    }

    pub(crate) fn commit_flow_remove_excluded_app(&mut self, index: usize) -> StateEvents {
        self.commit_flow("Flow remove excluded app", |flow| {
            let mut parts = flow.clone().into_parts();
            if index < parts.excluded_apps.len() {
                parts.excluded_apps.remove(index);
            }
            FlowConfig::try_from(parts)
        })
    }

    pub(crate) fn commit_flow_transition_key_buffer(&mut self, enabled: bool) -> StateEvents {
        self.commit_flow("Flow transition key buffer", |flow| {
            let mut parts = flow.clone().into_parts();
            parts.transition_key_buffer = enabled;
            FlowConfig::try_from(parts)
        })
    }

    pub(crate) fn commit_flow_transition_buffer_ms(&mut self, buffer_ms: u16) -> StateEvents {
        self.commit_flow("Flow transition buffer duration", |flow| {
            let mut parts = flow.clone().into_parts();
            parts.transition_buffer_ms = buffer_ms;
            FlowConfig::try_from(parts)
        })
    }

    pub(crate) fn commit_flow_virtual_keyboard_kvm(&mut self, enabled: bool) -> StateEvents {
        self.commit_flow("Flow virtual keyboard KVM", |flow| {
            let mut parts = flow.clone().into_parts();
            parts.virtual_keyboard_kvm = enabled;
            FlowConfig::try_from(parts)
        })
    }

    pub(crate) fn commit_flow_clipboard_html(&mut self, enabled: bool) -> StateEvents {
        self.commit_flow("Flow rich HTML clipboard", |flow| {
            let mut parts = flow.clone().into_parts();
            parts.clipboard_html = enabled;
            FlowConfig::try_from(parts)
        })
    }

    pub(crate) fn commit_flow_clipboard_files(&mut self, enabled: bool) -> StateEvents {
        self.commit_flow("Flow file clipboard", |flow| {
            let mut parts = flow.clone().into_parts();
            parts.clipboard_files = enabled;
            FlowConfig::try_from(parts)
        })
    }

    pub(crate) fn commit_flow_transfer_mode(&mut self, mode: FlowTransferMode) -> StateEvents {
        self.commit_flow("Flow transfer mode", |flow| {
            let mut parts = flow.clone().into_parts();
            parts.clipboard_transfer_mode = mode;
            FlowConfig::try_from(parts)
        })
    }

    pub(crate) fn commit_flow_max_file_size_mib(&mut self, max_mib: u32) -> StateEvents {
        self.commit_flow("Flow max file size", |flow| {
            let mut parts = flow.clone().into_parts();
            parts.max_file_size_mib = max_mib;
            FlowConfig::try_from(parts)
        })
    }

    pub(crate) fn commit_flow_drag_drop_enabled(&mut self, enabled: bool) -> StateEvents {
        self.commit_flow("Flow cross-border drag and drop", |flow| {
            let mut parts = flow.clone().into_parts();
            parts.drag_drop_enabled = enabled;
            FlowConfig::try_from(parts)
        })
    }

    pub(crate) fn commit_flow_receive_directory(&mut self, dir: Option<String>) -> StateEvents {
        self.commit_flow("Flow receive directory", |flow| {
            let mut parts = flow.clone().into_parts();
            parts.receive_directory = dir.and_then(|s| {
                let trimmed = s.trim();
                (!trimmed.is_empty()).then(|| trimmed.to_owned())
            });
            FlowConfig::try_from(parts)
        })
    }

    pub(crate) fn commit_flow_wake_on_lan_enabled(&mut self, enabled: bool) -> StateEvents {
        self.commit_flow("Flow Wake-on-LAN", |flow| {
            let mut parts = flow.clone().into_parts();
            parts.wake_on_lan_enabled = enabled;
            FlowConfig::try_from(parts)
        })
    }

    pub(crate) fn commit_flow_peer_mac(
        &mut self,
        peer: &FlowPeerName,
        raw_mac: Option<&str>,
    ) -> Result<StateEvents, FlowConfigError> {
        let normalized = match raw_mac.map(str::trim) {
            None | Some("") => None,
            Some(text) => Some(canonicalize_mac_address(text)?),
        };
        let events = self.commit_flow("Flow peer MAC address", |flow| {
            let mut parts = flow.clone().into_parts();
            if let Some(entry) = parts.peers.iter_mut().find(|p| &p.name == peer) {
                entry.mac_address = normalized;
            }
            FlowConfig::try_from(parts)
        });
        Ok(events)
    }

    /// Reset Flow options and layout to defaults, optionally keeping paired
    /// peer keys.
    pub(crate) fn commit_flow_reset(&mut self, forget_peers: bool) -> StateEvents {
        self.commit_flow("Flow reset", |flow| {
            if forget_peers {
                Ok(FlowConfig::default())
            } else {
                let defaults = FlowConfigParts {
                    peers: flow.peers().to_vec(),
                    ..FlowConfigParts::default()
                };
                FlowConfig::try_from(defaults)
            }
        })
    }

    /// Ask the agent to initiate an immediate Flow handoff to `peer`.
    pub(crate) fn switch_flow_to_peer(&mut self, peer: &FlowPeerName) -> StateEvents {
        let _ = self.send_ipc(FlowSwitchToPeer { peer: peer.clone() });
        StateEvents::none()
    }

    /// Ask the agent to broadcast Wake-on-LAN magic packets for `peer`.
    pub(crate) fn wake_flow_peer(&mut self, peer: &FlowPeerName) -> StateEvents {
        let _ = self.send_ipc(FlowWakePeer { peer: peer.clone() });
        StateEvents::none()
    }

    /// Ask the agent to read connected Easy-Switch slots and auto-populate
    /// `[flow.devices]`.
    pub(crate) fn auto_detect_flow_channels(&mut self) -> StateEvents {
        let _ = self.send_ipc(FlowAutoDetectChannels);
        StateEvents::none()
    }

    /// Adopt `[flow.devices]` slots after the agent persisted auto-detected
    /// Easy-Switch channels to `config.toml`.
    pub(crate) fn apply_flow_channels_auto_detected(&mut self) -> StateEvents {
        self.reconcile_saved_config()
    }

    /// Ask the agent to cancel any active incoming Flow file transfer.
    pub(crate) fn cancel_flow_transfer(&mut self) -> StateEvents {
        let _ = self.send_ipc(FlowCancelTransfer);
        StateEvents::none()
    }

    fn commit_flow(
        &mut self,
        what: &str,
        edit: impl FnOnce(&FlowConfig) -> Result<FlowConfig, FlowConfigError>,
    ) -> StateEvents {
        let events = StateEvents::from(StateEvent::FlowChanged);
        let flow = match edit(&self.config.flow) {
            Ok(flow) => flow,
            Err(error) => {
                warn!(%error, what, "refused a Flow edit that breaks [flow]");
                return events;
            }
        };
        if flow == self.config.flow {
            return events;
        }
        self.config.edit(|config| config.flow = flow);
        if self.persist_and_reload(what) {
            events
        } else {
            // The write failed and the rollback restored `[flow]`; the root
            // view shows the persistence error.
            events.and(StateEvent::SettingsChanged)
        }
    }

    /// Adopt the agent's Flow report.
    pub(super) fn set_flow_status(&mut self, status: &FlowStatus) -> StateEvents {
        if self.agent.flow == *status {
            return StateEvents::none();
        }
        let phase_changed = self.agent.flow.pairing != status.pairing;
        if phase_changed {
            // A refusal belongs to the phase it was refused in.
            self.agent.flow_pairing_refusal = None;
        }
        self.agent.flow = status.clone();
        let events = StateEvents::from(StateEvent::FlowChanged);
        // The agent saved the peer into `config.toml` itself. Adopt that file
        // now: the next save from here would otherwise find it changed and
        // refuse to overwrite it.
        if phase_changed && matches!(status.pairing, Some(FlowPairingPhase::Paired { .. })) {
            events.and(self.reconcile_saved_config())
        } else {
            events
        }
    }

    /// Where Flow pairing stands, while the agent is connected and pairing
    /// is open.
    #[must_use]
    pub(crate) fn flow_pairing(&self) -> Option<&FlowPairingPhase> {
        self.agent_status()?;
        self.agent.flow.pairing.as_ref()
    }

    /// Why the agent did not take the last Flow pairing command.
    #[must_use]
    pub(crate) fn flow_pairing_refusal(&self) -> Option<&FlowPairingRefusal> {
        self.agent.flow_pairing_refusal.as_ref()
    }

    /// Open Flow pairing.
    pub(crate) fn start_flow_pairing(&mut self) -> StateEvents {
        self.send_flow_pairing(StartFlowPairing)
    }

    /// Pair with `target`.
    pub(crate) fn pair_flow_peer(&mut self, target: FlowPairTarget) -> StateEvents {
        self.send_flow_pairing(PairFlowPeer { target })
    }

    /// The user saw the same code on both computers.
    pub(crate) fn confirm_flow_pairing(&mut self) -> StateEvents {
        self.send_flow_pairing(ConfirmFlowPairing)
    }

    /// End the current pairing attempt, or dismiss its result.
    pub(crate) fn cancel_flow_pairing(&mut self) -> StateEvents {
        self.send_flow_pairing(CancelFlowPairing)
    }

    /// Close Flow pairing.
    pub(crate) fn stop_flow_pairing(&mut self) -> StateEvents {
        self.send_flow_pairing(StopFlowPairing)
    }

    /// The agent did not take a pairing command.
    pub(crate) fn apply_flow_pairing_refusal(
        &mut self,
        refusal: FlowPairingRefusal,
    ) -> StateEvents {
        self.set_flow_pairing_refusal(Some(refusal))
    }

    /// Send a pairing command, clearing the last refusal; a command that
    /// cannot even be queued is refused as the agent being unreachable.
    fn send_flow_pairing(&mut self, command: impl Into<Command>) -> StateEvents {
        let refusal = (!self.send_ipc(command)).then_some(FlowPairingRefusal::AgentUnreachable);
        self.set_flow_pairing_refusal(refusal)
    }

    fn set_flow_pairing_refusal(&mut self, refusal: Option<FlowPairingRefusal>) -> StateEvents {
        if self.agent.flow_pairing_refusal == refusal {
            return StateEvents::none();
        }
        self.agent.flow_pairing_refusal = refusal;
        StateEvent::FlowChanged.into()
    }
}

/// Why the agent did not take a Flow pairing command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FlowPairingRefusal {
    /// No agent could be reached for it.
    AgentUnreachable,
    /// The agent refused it.
    Refused(FlowPairingCommandError),
}
