//! Flow config for cross-machine device handoff.
//!
//! `[flow]` deserializes through [`FlowConfigParts`] and `TryFrom`, so every
//! [`FlowConfig`] value satisfies the invariants documented on it. Consumers
//! such as the agent compile host-specific state from it and never
//! re-validate names, keys, references, or Easy-Switch slots.

use std::{
    borrow::Borrow,
    collections::{BTreeMap, BTreeSet},
    fmt,
    str::FromStr,
};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::device_order::PhysicalDeviceKey;

/// Key in `peer_channels` and `topology` that names this machine itself.
pub const SELF_CHANNEL: &str = "self";

/// Default corner deadzone in logical pixels protecting window close/resize corners.
pub const DEFAULT_CORNER_DEADZONE_PX: u16 = 32;
/// Maximum configurable corner deadzone in logical pixels.
pub const MAX_CORNER_DEADZONE_PX: u16 = 200;

/// Default duration (milliseconds) for the post-handoff keyboard transition tunnel.
pub const DEFAULT_TRANSITION_BUFFER_MS: u16 = 1_500;
/// Minimum configurable post-handoff keyboard transition window.
pub const MIN_TRANSITION_BUFFER_MS: u16 = 250;
/// Maximum configurable post-handoff keyboard transition window.
pub const MAX_TRANSITION_BUFFER_MS: u16 = 5_000;

/// Default single-transfer clipboard/drag-drop size cap (`1 GiB`).
pub const DEFAULT_MAX_FILE_SIZE_MIB: u32 = 1_024;

/// Built-in remote-desktop and VM client executables suppressed during fullscreen focus.
pub const DEFAULT_EXCLUDED_APPS: &[&str] = &[
    "mstsc.exe",
    "msrdc.exe",
    "parsec.exe",
    "rustdesk.exe",
    "vmware-vmx.exe",
    "vmware-view.exe",
    "VirtualBoxVM.exe",
    "moonlight.exe",
];

/// Edge snapping tolerance in logical pixels when solving 2D peer adjacency.
pub const TOPOLOGY_SNAP_TOLERANCE_PX: i32 = 24;

const PUBLIC_KEY_PREFIX: &str = "ed25519:";

/// An invalid `[flow]` value or cross-reference.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum FlowConfigError {
    /// A peer key is not `ed25519:` followed by 64 lowercase hex digits.
    #[error("invalid Flow public key {0:?}: expected \"ed25519:\" and 64 lowercase hex digits")]
    InvalidPublicKey(String),
    /// A peer name is empty, padded, contains control characters, or is `self`.
    #[error(
        "invalid Flow peer name {0:?}: use a non-empty name without surrounding \
         whitespace or control characters, other than \"self\""
    )]
    InvalidPeerName(String),
    /// A peer MAC address is malformed or not a valid unicast hardware address.
    #[error(
        "invalid Flow peer MAC address {0:?}: expected 6 hex octets such as \"aa:bb:cc:dd:ee:ff\""
    )]
    InvalidMacAddress(String),
    /// Corner deadzone exceeds [`MAX_CORNER_DEADZONE_PX`].
    #[error("corner deadzone {0} px exceeds maximum {MAX_CORNER_DEADZONE_PX} px")]
    CornerDeadzoneOutOfRange(u16),
    /// Keyboard transition buffer duration is outside `250..=5000 ms`.
    #[error(
        "transition buffer {0} ms is outside valid range {MIN_TRANSITION_BUFFER_MS}..={MAX_TRANSITION_BUFFER_MS} ms"
    )]
    TransitionBufferOutOfRange(u16),
    /// An Easy-Switch slot is outside the hardware range.
    #[error(
        "Easy-Switch slot {0} is out of range: slots are 0-based and devices have at most {max} hosts",
        max = FlowHostSlot::MAX_HOSTS
    )]
    SlotOutOfRange(u8),
    /// A device key does not name the device by its own identity.
    #[error(
        "Flow device key {0:?} is not a device identity key: use the device's \"serial:\" or \"unit:\" key"
    )]
    InvalidDeviceKey(String),
    /// Two peers share a name.
    #[error("Flow peer name {0} is used twice")]
    DuplicatePeerName(FlowPeerName),
    /// Two peers share a public key.
    #[error("Flow public key {0} is used by two peers")]
    DuplicatePeerKey(FlowPublicKey),
    /// A layout entry names a peer that is not configured.
    #[error("Flow layout references unknown peer {0}")]
    UnknownLayoutPeer(FlowPeerName),
    /// Two layout entries use the same screen edge.
    #[error("Flow layout maps the {0:?} edge twice")]
    DuplicateLayoutEdge(FlowEdge),
    /// A 2D topology node names an unknown host (neither `self` nor a configured peer).
    #[error("Flow 2D topology references unknown host {0:?}")]
    UnknownTopologyHost(String),
    /// Two 2D topology entries reference the same host.
    #[error("Flow 2D topology places host {0:?} twice")]
    DuplicateTopologyHost(String),
    /// A 2D topology box has zero dimensions.
    #[error("Flow 2D topology node {0:?} must have non-zero width and height")]
    InvalidTopologyDimensions(String),
    /// Two device entries share a key.
    #[error("Flow device {0} is configured twice")]
    DuplicateDevice(String),
    /// A device has no slot for this machine.
    #[error("Flow device {0} has no \"self\" Easy-Switch slot")]
    MissingSelfSlot(String),
    /// A device maps a peer that is not configured.
    #[error("Flow device {device} maps unknown peer {peer}")]
    UnknownDevicePeer {
        /// Device config key.
        device: String,
        /// Unknown peer name.
        peer: FlowPeerName,
    },
    /// A device maps two hosts to one Easy-Switch slot.
    #[error("Flow device {device} maps two hosts to Easy-Switch slot {slot}")]
    DuplicateSlot {
        /// Device config key.
        device: String,
        /// The slot used twice.
        slot: u8,
    },
}

/// Validates and canonicalizes a 48-bit unicast IEEE 802.3 MAC address (`aa:bb:cc:dd:ee:ff`).
pub fn canonicalize_mac_address(input: &str) -> Result<String, FlowConfigError> {
    let trimmed = input.trim();
    let sep = if trimmed.contains(':') && !trimmed.contains('-') {
        ':'
    } else if trimmed.contains('-') && !trimmed.contains(':') {
        '-'
    } else {
        return Err(FlowConfigError::InvalidMacAddress(input.to_owned()));
    };
    let mut bytes = [0_u8; 6];
    let mut idx = 0_usize;
    for part in trimmed.split(sep) {
        if idx >= 6 || part.len() != 2 {
            return Err(FlowConfigError::InvalidMacAddress(input.to_owned()));
        }
        let Ok(octet) = u8::from_str_radix(part, 16) else {
            return Err(FlowConfigError::InvalidMacAddress(input.to_owned()));
        };
        bytes[idx] = octet;
        idx += 1;
    }
    if idx != 6 || bytes == [0; 6] || (bytes[0] & 0x01) != 0 {
        return Err(FlowConfigError::InvalidMacAddress(input.to_owned()));
    }
    Ok(format!(
        "{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5]
    ))
}

/// Pinned Ed25519 identity of a Flow peer.
///
/// The persisted form is canonical: `ed25519:` and 64 lowercase hex digits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct FlowPublicKey([u8; 32]);

impl FlowPublicKey {
    /// Wraps raw key bytes.
    #[must_use]
    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// Returns the raw key bytes.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl FromStr for FlowPublicKey {
    type Err = FlowConfigError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let invalid = || FlowConfigError::InvalidPublicKey(value.to_owned());
        let hex = value.strip_prefix(PUBLIC_KEY_PREFIX).ok_or_else(invalid)?;
        if hex.len() != 64 {
            return Err(invalid());
        }
        let mut bytes = [0; 32];
        let (pairs, _) = hex.as_bytes().as_chunks::<2>();
        for (byte, &[high, low]) in bytes.iter_mut().zip(pairs) {
            let (Some(high), Some(low)) = (lower_hex_digit(high), lower_hex_digit(low)) else {
                return Err(invalid());
            };
            *byte = high << 4 | low;
        }
        Ok(Self(bytes))
    }
}

const fn lower_hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    }
}

impl TryFrom<String> for FlowPublicKey {
    type Error = FlowConfigError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        value.parse()
    }
}

impl From<FlowPublicKey> for String {
    fn from(key: FlowPublicKey) -> Self {
        key.to_string()
    }
}

impl fmt::Display for FlowPublicKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(PUBLIC_KEY_PREFIX)?;
        self.0
            .iter()
            .try_for_each(|byte| write!(formatter, "{byte:02x}"))
    }
}

/// User-visible name of a Flow peer.
///
/// Non-empty, without surrounding whitespace or control characters, and never
/// `self`, which `peer_channels` reserves for this machine.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct FlowPeerName(String);

impl FlowPeerName {
    /// Validates a peer name.
    pub fn new(name: impl Into<String>) -> Result<Self, FlowConfigError> {
        let name = name.into();
        if name.is_empty()
            || name.trim() != name
            || name.chars().any(char::is_control)
            || name == SELF_CHANNEL
        {
            return Err(FlowConfigError::InvalidPeerName(name));
        }
        Ok(Self(name))
    }

    /// Borrows the name.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for FlowPeerName {
    type Error = FlowConfigError;

    fn try_from(name: String) -> Result<Self, Self::Error> {
        Self::new(name)
    }
}

impl From<FlowPeerName> for String {
    fn from(name: FlowPeerName) -> Self {
        name.0
    }
}

impl Borrow<str> for FlowPeerName {
    fn borrow(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for FlowPeerName {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// A 0-based Easy-Switch host slot, as in HID++ `0x1814 ChangeHost`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "u8", into = "u8")]
pub struct FlowHostSlot(u8);

impl FlowHostSlot {
    /// Most host slots a Logitech Easy-Switch device exposes.
    pub const MAX_HOSTS: u8 = 3;

    /// Validates a 0-based slot.
    pub const fn new(slot: u8) -> Result<Self, FlowConfigError> {
        if slot < Self::MAX_HOSTS {
            Ok(Self(slot))
        } else {
            Err(FlowConfigError::SlotOutOfRange(slot))
        }
    }

    /// Returns the 0-based slot index.
    #[must_use]
    pub const fn get(self) -> u8 {
        self.0
    }
}

impl TryFrom<u8> for FlowHostSlot {
    type Error = FlowConfigError;

    fn try_from(slot: u8) -> Result<Self, Self::Error> {
        Self::new(slot)
    }
}

impl From<FlowHostSlot> for u8 {
    fn from(slot: FlowHostSlot) -> Self {
        slot.0
    }
}

/// When large clipboard payloads and files transfer to connected Flow peers.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FlowTransferMode {
    /// Announce metadata immediately, stream payload bytes upon edge handoff or paste.
    #[default]
    OnHandoff,
    /// Pre-stage clipboard payloads immediately in the background when copied.
    Eager,
}

impl FlowTransferMode {
    /// Returns whether this value is the default (`OnHandoff`).
    #[must_use]
    pub const fn is_default(&self) -> bool {
        matches!(self, Self::OnHandoff)
    }
}

/// 2D bounding placement of one machine (`"self"` or a peer name) on the virtual Flow desk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FlowTopologyNode {
    /// `"self"` for the local computer, or the configured [`FlowPeerName`].
    pub host: String,
    /// Left virtual desk coordinate in logical pixels.
    pub x_px: i32,
    /// Top virtual desk coordinate in logical pixels.
    pub y_px: i32,
    /// Total virtual desktop width in logical pixels.
    pub width_px: u32,
    /// Total virtual desktop height in logical pixels.
    pub height_px: u32,
}

/// Solved adjacent edge overlap segment from `"self"` to a neighbor peer.
#[derive(Debug, Clone, PartialEq)]
pub struct FlowAdjacentSegment {
    /// Local screen edge touching `peer`.
    pub edge: FlowEdge,
    /// Neighboring peer along this edge segment.
    pub peer: FlowPeerName,
    /// Fractional start (`0.0..=1.0`) along the local screen edge.
    pub start_frac: f64,
    /// Fractional end (`0.0..=1.0`) along the local screen edge.
    pub end_frac: f64,
}

/// Cross-machine Flow settings.
///
/// Edit a value through [`Self::into_parts`] and `FlowConfig::try_from`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "FlowConfigParts", into = "FlowConfigParts")]
#[expect(
    clippy::struct_excessive_bools,
    reason = "FlowConfig groups user-facing feature switches in the flat [flow] TOML table"
)]
pub struct FlowConfig {
    /// Whether Flow handoff is enabled.
    pub enabled: bool,
    /// Whether the Control modifier must be held while crossing a configured screen edge.
    pub require_modifier: bool,
    /// Whether text and image clipboard contents synchronize on Flow handoff.
    pub clipboard_sync: bool,
    /// Whether HTML (`CF_HTML` / `text/html`) clipboard formatting is preserved.
    pub clipboard_html: bool,
    /// Whether copied files and folders synchronize across Flow peers.
    pub clipboard_files: bool,
    /// When clipboard files/payloads stream across the network.
    pub clipboard_transfer_mode: FlowTransferMode,
    /// Maximum single transfer size in MiB (`0` = unlimited on LAN).
    pub max_file_size_mib: u32,
    /// Whether dragging selected files or text across an armed edge transfers them directly.
    pub drag_drop_enabled: bool,
    /// Optional custom target directory for received Flow files (`None` uses mode-specific default).
    pub receive_directory: Option<String>,
    /// Protect display corners from accidental edge crossings (`X` close, taskbar corners).
    pub block_corners: bool,
    /// Corner deadzone size in logical pixels (`0..=200`).
    pub corner_deadzone_px: u16,
    /// Suppress regular pointer handoff while a mouse button is held down.
    pub block_while_dragging: bool,
    /// Suppress edge crossings while an exclusive fullscreen game or RDP/VM client has focus.
    pub fullscreen_suppression: bool,
    /// User-customized executable basenames that suppress edge crossings while focused.
    pub excluded_apps: Vec<String>,
    /// Forward keystrokes over QUIC right after handoff while BLE/Bolt keyboards reconnect.
    pub transition_key_buffer: bool,
    /// Maximum post-handoff transition keystroke forwarding window in milliseconds.
    pub transition_buffer_ms: u16,
    /// Forward any local non-Easy-Switch keyboard over QUIC while focus resides on a remote peer.
    pub virtual_keyboard_kvm: bool,
    /// Allow waking sleeping peers via UDP Wake-on-LAN Magic Packets.
    pub wake_on_lan_enabled: bool,
    /// Flash an accent highlight along the active screen edge during a Flow handoff.
    pub edge_highlight: bool,
    /// Monotonic Lamport revision for shared 2D topology synchronization.
    pub topology_revision: u64,
    peers: Vec<FlowPeer>,
    layout: Vec<FlowLayout>,
    topology: Vec<FlowTopologyNode>,
    devices: Vec<FlowDevice>,
}

impl Default for FlowConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            require_modifier: false,
            clipboard_sync: true,
            clipboard_html: true,
            clipboard_files: true,
            clipboard_transfer_mode: FlowTransferMode::OnHandoff,
            max_file_size_mib: DEFAULT_MAX_FILE_SIZE_MIB,
            drag_drop_enabled: true,
            receive_directory: None,
            block_corners: true,
            corner_deadzone_px: DEFAULT_CORNER_DEADZONE_PX,
            block_while_dragging: true,
            fullscreen_suppression: true,
            excluded_apps: Vec::new(),
            transition_key_buffer: true,
            transition_buffer_ms: DEFAULT_TRANSITION_BUFFER_MS,
            virtual_keyboard_kvm: false,
            wake_on_lan_enabled: true,
            edge_highlight: true,
            topology_revision: 0,
            peers: Vec::new(),
            layout: Vec::new(),
            topology: Vec::new(),
            devices: Vec::new(),
        }
    }
}

impl FlowConfig {
    /// Whether this value is exactly the implicit default and can be omitted
    /// from `config.toml`.
    #[must_use]
    pub fn is_default(&self) -> bool {
        self == &Self::default()
    }

    /// Trusted peer machines.
    #[must_use]
    pub fn peers(&self) -> &[FlowPeer] {
        &self.peers
    }

    /// Looks up a peer by name.
    #[must_use]
    pub fn peer(&self, name: &str) -> Option<&FlowPeer> {
        self.peers.iter().find(|peer| peer.name.as_str() == name)
    }

    /// Explicit mappings from this machine's screen edges to peers.
    #[must_use]
    pub fn layout(&self) -> &[FlowLayout] {
        &self.layout
    }

    /// Shared 2D virtual desk placements, when configured.
    #[must_use]
    pub fn topology(&self) -> &[FlowTopologyNode] {
        &self.topology
    }

    /// Effective screen-edge mappings: solves 2D adjacency from [`Self::topology`]
    /// when a `"self"` node and peer nodes touch, falling back to [`Self::layout`].
    #[must_use]
    pub fn effective_layout(&self) -> Vec<FlowLayout> {
        let solved = self.derive_adjacent_edges();
        if solved.is_empty() {
            self.layout.clone()
        } else {
            solved
        }
    }

    /// Solves fractional adjacent screen-edge segments from the 2D [`Self::topology`].
    #[must_use]
    pub fn derive_adjacent_segments(&self) -> Vec<FlowAdjacentSegment> {
        let Some(me) = self.topology.iter().find(|node| node.host == SELF_CHANNEL) else {
            return Vec::new();
        };
        let me_left = i64::from(me.x_px);
        let me_top = i64::from(me.y_px);
        let me_w = i64::from(me.width_px.max(1));
        let me_h = i64::from(me.height_px.max(1));
        let me_right = me_left + me_w;
        let me_bottom = me_top + me_h;
        let snap = i64::from(TOPOLOGY_SNAP_TOLERANCE_PX);

        let mut out = Vec::new();
        for other in &self.topology {
            if other.host == SELF_CHANNEL {
                continue;
            }
            let Some(peer) = self.peer(&other.host) else {
                continue;
            };
            let o_left = i64::from(other.x_px);
            let o_top = i64::from(other.y_px);
            let o_right = o_left + i64::from(other.width_px.max(1));
            let o_bottom = o_top + i64::from(other.height_px.max(1));

            let y_overlap_start = me_top.max(o_top);
            let y_overlap_end = me_bottom.min(o_bottom);
            if y_overlap_end > y_overlap_start {
                #[expect(
                    clippy::cast_precision_loss,
                    reason = "pixel coordinates fit well within 53-bit f64 mantissa precision"
                )]
                let (s_frac, e_frac) = (
                    ((y_overlap_start - me_top) as f64 / me_h as f64).clamp(0.0, 1.0),
                    ((y_overlap_end - me_top) as f64 / me_h as f64).clamp(0.0, 1.0),
                );
                if (o_left - me_right).abs() <= snap {
                    out.push(FlowAdjacentSegment {
                        edge: FlowEdge::Right,
                        peer: peer.name.clone(),
                        start_frac: s_frac,
                        end_frac: e_frac,
                    });
                } else if (me_left - o_right).abs() <= snap {
                    out.push(FlowAdjacentSegment {
                        edge: FlowEdge::Left,
                        peer: peer.name.clone(),
                        start_frac: s_frac,
                        end_frac: e_frac,
                    });
                }
            }

            let x_overlap_start = me_left.max(o_left);
            let x_overlap_end = me_right.min(o_right);
            if x_overlap_end > x_overlap_start {
                #[expect(
                    clippy::cast_precision_loss,
                    reason = "pixel coordinates fit well within 53-bit f64 mantissa precision"
                )]
                let (s_frac, e_frac) = (
                    ((x_overlap_start - me_left) as f64 / me_w as f64).clamp(0.0, 1.0),
                    ((x_overlap_end - me_left) as f64 / me_w as f64).clamp(0.0, 1.0),
                );
                if (o_top - me_bottom).abs() <= snap {
                    out.push(FlowAdjacentSegment {
                        edge: FlowEdge::Bottom,
                        peer: peer.name.clone(),
                        start_frac: s_frac,
                        end_frac: e_frac,
                    });
                } else if (me_top - o_bottom).abs() <= snap {
                    out.push(FlowAdjacentSegment {
                        edge: FlowEdge::Top,
                        peer: peer.name.clone(),
                        start_frac: s_frac,
                        end_frac: e_frac,
                    });
                }
            }
        }
        out
    }

    /// Collapses 2D adjacency into one primary [`FlowLayout`] per local edge
    /// (picking the peer with the largest shared boundary along that edge).
    #[must_use]
    pub fn derive_adjacent_edges(&self) -> Vec<FlowLayout> {
        let mut best_by_edge: BTreeMap<FlowEdge, (f64, FlowPeerName)> = BTreeMap::new();
        for seg in self.derive_adjacent_segments() {
            let span = seg.end_frac - seg.start_frac;
            let replace = best_by_edge
                .get(&seg.edge)
                .is_none_or(|(best_span, _)| span > *best_span);
            if replace {
                best_by_edge.insert(seg.edge, (span, seg.peer));
            }
        }
        best_by_edge
            .into_iter()
            .map(|(edge, (_, peer))| FlowLayout { edge, peer })
            .collect()
    }

    /// Checks whether a focused executable basename should suppress Flow edge handoffs.
    #[must_use]
    pub fn is_app_excluded(&self, executable_name: &str) -> bool {
        let candidate = executable_name
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(executable_name)
            .trim();
        if candidate.is_empty() {
            return false;
        }
        if self.fullscreen_suppression
            && DEFAULT_EXCLUDED_APPS
                .iter()
                .any(|builtin| builtin.eq_ignore_ascii_case(candidate))
        {
            return true;
        }
        self.excluded_apps
            .iter()
            .any(|custom| custom.trim().eq_ignore_ascii_case(candidate))
    }

    /// Devices that participate in Flow and their Easy-Switch slots.
    #[must_use]
    pub fn devices(&self) -> &[FlowDevice] {
        &self.devices
    }

    /// Returns the unvalidated parts for editing.
    #[must_use]
    pub fn into_parts(self) -> FlowConfigParts {
        FlowConfigParts {
            enabled: self.enabled,
            require_modifier: self.require_modifier,
            clipboard_sync: self.clipboard_sync,
            clipboard_html: self.clipboard_html,
            clipboard_files: self.clipboard_files,
            clipboard_transfer_mode: self.clipboard_transfer_mode,
            max_file_size_mib: self.max_file_size_mib,
            drag_drop_enabled: self.drag_drop_enabled,
            receive_directory: self.receive_directory,
            block_corners: self.block_corners,
            corner_deadzone_px: self.corner_deadzone_px,
            block_while_dragging: self.block_while_dragging,
            fullscreen_suppression: self.fullscreen_suppression,
            excluded_apps: self.excluded_apps,
            transition_key_buffer: self.transition_key_buffer,
            transition_buffer_ms: self.transition_buffer_ms,
            virtual_keyboard_kvm: self.virtual_keyboard_kvm,
            wake_on_lan_enabled: self.wake_on_lan_enabled,
            edge_highlight: self.edge_highlight,
            topology_revision: self.topology_revision,
            peers: self.peers,
            layout: self.layout,
            topology: self.topology,
            devices: self.devices,
        }
    }
}

impl TryFrom<FlowConfigParts> for FlowConfig {
    type Error = FlowConfigError;

    fn try_from(mut parts: FlowConfigParts) -> Result<Self, Self::Error> {
        validate_and_normalize(&mut parts)?;
        Ok(Self {
            enabled: parts.enabled,
            require_modifier: parts.require_modifier,
            clipboard_sync: parts.clipboard_sync,
            clipboard_html: parts.clipboard_html,
            clipboard_files: parts.clipboard_files,
            clipboard_transfer_mode: parts.clipboard_transfer_mode,
            max_file_size_mib: parts.max_file_size_mib,
            drag_drop_enabled: parts.drag_drop_enabled,
            receive_directory: parts.receive_directory,
            block_corners: parts.block_corners,
            corner_deadzone_px: parts.corner_deadzone_px,
            block_while_dragging: parts.block_while_dragging,
            fullscreen_suppression: parts.fullscreen_suppression,
            excluded_apps: parts.excluded_apps,
            transition_key_buffer: parts.transition_key_buffer,
            transition_buffer_ms: parts.transition_buffer_ms,
            virtual_keyboard_kvm: parts.virtual_keyboard_kvm,
            wake_on_lan_enabled: parts.wake_on_lan_enabled,
            edge_highlight: parts.edge_highlight,
            topology_revision: parts.topology_revision,
            peers: parts.peers,
            layout: parts.layout,
            topology: parts.topology,
            devices: parts.devices,
        })
    }
}

impl From<FlowConfig> for FlowConfigParts {
    fn from(config: FlowConfig) -> Self {
        config.into_parts()
    }
}

fn validate_and_normalize(parts: &mut FlowConfigParts) -> Result<(), FlowConfigError> {
    if parts.corner_deadzone_px > MAX_CORNER_DEADZONE_PX {
        return Err(FlowConfigError::CornerDeadzoneOutOfRange(
            parts.corner_deadzone_px,
        ));
    }
    if !(MIN_TRANSITION_BUFFER_MS..=MAX_TRANSITION_BUFFER_MS).contains(&parts.transition_buffer_ms)
    {
        return Err(FlowConfigError::TransitionBufferOutOfRange(
            parts.transition_buffer_ms,
        ));
    }
    if let Some(dir) = &parts.receive_directory
        && dir.trim().is_empty()
    {
        parts.receive_directory = None;
    }

    let mut names = BTreeSet::new();
    let mut keys = BTreeSet::new();
    for peer in &mut parts.peers {
        if !names.insert(peer.name.as_str()) {
            return Err(FlowConfigError::DuplicatePeerName(peer.name.clone()));
        }
        if !keys.insert(peer.public_key) {
            return Err(FlowConfigError::DuplicatePeerKey(peer.public_key));
        }
        if let Some(raw_mac) = peer.mac_address.take() {
            let trimmed = raw_mac.trim();
            if !trimmed.is_empty() {
                peer.mac_address = Some(canonicalize_mac_address(trimmed)?);
            }
        }
    }
    // Re-populate `names` after mutable peer iteration so cross-checks borrow cleanly.
    let names: BTreeSet<&str> = parts.peers.iter().map(|peer| peer.name.as_str()).collect();

    let mut edges = BTreeSet::new();
    for placement in &parts.layout {
        if !names.contains(placement.peer.as_str()) {
            return Err(FlowConfigError::UnknownLayoutPeer(placement.peer.clone()));
        }
        if !edges.insert(placement.edge) {
            return Err(FlowConfigError::DuplicateLayoutEdge(placement.edge));
        }
    }

    let mut topology_hosts = BTreeSet::new();
    for node in &parts.topology {
        if node.host != SELF_CHANNEL && !names.contains(node.host.as_str()) {
            return Err(FlowConfigError::UnknownTopologyHost(node.host.clone()));
        }
        if !topology_hosts.insert(node.host.as_str()) {
            return Err(FlowConfigError::DuplicateTopologyHost(node.host.clone()));
        }
        if node.width_px == 0 || node.height_px == 0 {
            return Err(FlowConfigError::InvalidTopologyDimensions(
                node.host.clone(),
            ));
        }
    }

    let mut devices = BTreeSet::new();
    for device in &parts.devices {
        if !devices.insert(device.key.as_str()) {
            return Err(FlowConfigError::DuplicateDevice(
                device.key.as_str().to_owned(),
            ));
        }
        if let Some(peer) = device
            .peer_slots
            .keys()
            .find(|peer| !names.contains(peer.as_str()))
        {
            return Err(FlowConfigError::UnknownDevicePeer {
                device: device.key.as_str().to_owned(),
                peer: peer.clone(),
            });
        }
    }
    Ok(())
}

/// Unvalidated `[flow]` contents: the persisted shape and the editing form.
///
/// Convert with `FlowConfig::try_from` to check every invariant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "FlowConfigParts mirrors the persisted [flow] TOML schema"
)]
pub struct FlowConfigParts {
    /// Whether Flow handoff is enabled.
    #[serde(default)]
    pub enabled: bool,
    /// Whether the Control modifier must be held while crossing a configured screen edge.
    #[serde(default)]
    pub require_modifier: bool,
    /// Whether clipboard contents synchronize across hosts during Flow handoff.
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub clipboard_sync: bool,
    /// Whether HTML (`CF_HTML` / `text/html`) clipboard formatting is preserved.
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub clipboard_html: bool,
    /// Whether copied files and folders synchronize across Flow peers.
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub clipboard_files: bool,
    /// When clipboard files/payloads stream across the network.
    #[serde(default, skip_serializing_if = "FlowTransferMode::is_default")]
    pub clipboard_transfer_mode: FlowTransferMode,
    /// Maximum single transfer size in MiB (`0` = unlimited on LAN).
    #[serde(
        default = "default_max_file_size_mib",
        skip_serializing_if = "is_default_max_file_size_mib"
    )]
    pub max_file_size_mib: u32,
    /// Whether dragging selected files or text across an armed edge transfers them directly.
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub drag_drop_enabled: bool,
    /// Optional custom target directory for received Flow files.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receive_directory: Option<String>,
    /// Protect display corners from accidental edge crossings.
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub block_corners: bool,
    /// Corner deadzone size in logical pixels (`0..=200`).
    #[serde(
        default = "default_corner_deadzone_px",
        skip_serializing_if = "is_default_corner_deadzone_px"
    )]
    pub corner_deadzone_px: u16,
    /// Suppress regular pointer handoff while a mouse button is held down.
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub block_while_dragging: bool,
    /// Suppress edge crossings while an exclusive fullscreen game or RDP/VM client has focus.
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub fullscreen_suppression: bool,
    /// User-customized executable basenames that suppress edge crossings while focused.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub excluded_apps: Vec<String>,
    /// Forward keystrokes over QUIC right after handoff while BLE/Bolt keyboards reconnect.
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub transition_key_buffer: bool,
    /// Maximum post-handoff transition keystroke forwarding window in milliseconds.
    #[serde(
        default = "default_transition_buffer_ms",
        skip_serializing_if = "is_default_transition_buffer_ms"
    )]
    pub transition_buffer_ms: u16,
    /// Forward any local non-Easy-Switch keyboard over QUIC while focus resides on a remote peer.
    #[serde(default, skip_serializing_if = "is_false")]
    pub virtual_keyboard_kvm: bool,
    /// Allow waking sleeping peers via UDP Wake-on-LAN Magic Packets.
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub wake_on_lan_enabled: bool,
    /// Flash an accent highlight along the active screen edge during a Flow handoff.
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub edge_highlight: bool,
    /// Monotonic Lamport revision for shared 2D topology synchronization.
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub topology_revision: u64,
    /// Trusted peer machines.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub peers: Vec<FlowPeer>,
    /// Mappings from this machine's screen edges to peers.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub layout: Vec<FlowLayout>,
    /// Shared 2D virtual desk placements.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub topology: Vec<FlowTopologyNode>,
    /// Devices that participate in Flow and their Easy-Switch slots.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub devices: Vec<FlowDevice>,
}

impl Default for FlowConfigParts {
    fn default() -> Self {
        FlowConfig::default().into_parts()
    }
}

const fn default_true() -> bool {
    true
}

const fn default_corner_deadzone_px() -> u16 {
    DEFAULT_CORNER_DEADZONE_PX
}

const fn default_transition_buffer_ms() -> u16 {
    DEFAULT_TRANSITION_BUFFER_MS
}

const fn default_max_file_size_mib() -> u32 {
    DEFAULT_MAX_FILE_SIZE_MIB
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde's skip_serializing_if requires a fn(&T) -> bool signature"
)]
const fn is_true(value: &bool) -> bool {
    *value
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde's skip_serializing_if requires a fn(&T) -> bool signature"
)]
const fn is_false(value: &bool) -> bool {
    !*value
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde's skip_serializing_if requires a fn(&T) -> bool signature"
)]
const fn is_zero_u64(value: &u64) -> bool {
    *value == 0
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde's skip_serializing_if requires a fn(&T) -> bool signature"
)]
const fn is_default_corner_deadzone_px(value: &u16) -> bool {
    *value == DEFAULT_CORNER_DEADZONE_PX
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde's skip_serializing_if requires a fn(&T) -> bool signature"
)]
const fn is_default_transition_buffer_ms(value: &u16) -> bool {
    *value == DEFAULT_TRANSITION_BUFFER_MS
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde's skip_serializing_if requires a fn(&T) -> bool signature"
)]
const fn is_default_max_file_size_mib(value: &u32) -> bool {
    *value == DEFAULT_MAX_FILE_SIZE_MIB
}

/// One trusted Flow peer and its optional manual address hints and Wake-on-LAN MAC.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FlowPeer {
    /// User-visible peer name, also referenced by layout and device slots.
    pub name: FlowPeerName,
    /// Peer's pinned Ed25519 public key.
    pub public_key: FlowPublicKey,
    /// Manual hostnames or IP addresses used when mDNS cannot reach this peer.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub addresses: Vec<String>,
    /// Optional 48-bit unicast MAC address (`aa:bb:cc:dd:ee:ff`) for Wake-on-LAN.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mac_address: Option<String>,
}

/// One screen-edge mapping from this machine to a Flow peer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FlowLayout {
    /// Edge of this machine's screen that leads to the peer.
    pub edge: FlowEdge,
    /// Name of the peer reached through this edge.
    pub peer: FlowPeerName,
}

/// Screen edge that can trigger a Flow handoff.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FlowEdge {
    /// Left edge of the screen.
    Left,
    /// Right edge of the screen.
    Right,
    /// Top edge of the screen.
    Top,
    /// Bottom edge of the screen.
    Bottom,
}

impl FlowEdge {
    /// Returns the reciprocal edge on the neighboring computer.
    #[must_use]
    pub const fn opposite(self) -> Self {
        match self {
            Self::Left => Self::Right,
            Self::Right => Self::Left,
            Self::Top => Self::Bottom,
            Self::Bottom => Self::Top,
        }
    }
}

/// One device participating in Flow.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "FlowDeviceWire", into = "FlowDeviceWire")]
pub struct FlowDevice {
    key: PhysicalDeviceKey,
    self_slot: FlowHostSlot,
    peer_slots: BTreeMap<FlowPeerName, FlowHostSlot>,
}

impl FlowDevice {
    /// Validates that `key` is an identity key and that this machine and each
    /// peer use distinct slots.
    pub fn new(
        key: PhysicalDeviceKey,
        self_slot: FlowHostSlot,
        peer_slots: BTreeMap<FlowPeerName, FlowHostSlot>,
    ) -> Result<Self, FlowConfigError> {
        let Some(key) = key.to_identity() else {
            return Err(FlowConfigError::InvalidDeviceKey(key.into_string()));
        };
        let mut used = BTreeSet::from([self_slot]);
        if let Some(slot) = peer_slots.values().find(|slot| !used.insert(**slot)) {
            return Err(FlowConfigError::DuplicateSlot {
                device: key.as_str().to_owned(),
                slot: slot.get(),
            });
        }
        Ok(Self {
            key,
            self_slot,
            peer_slots,
        })
    }

    /// The device's identity key, such as `"unit:0f1e2d3c"`.
    #[must_use]
    pub const fn key(&self) -> &PhysicalDeviceKey {
        &self.key
    }

    /// Slot the device uses to reach this machine.
    #[must_use]
    pub const fn self_slot(&self) -> FlowHostSlot {
        self.self_slot
    }

    /// Slot the device uses to reach `peer`, if mapped.
    #[must_use]
    pub fn peer_slot(&self, peer: &str) -> Option<FlowHostSlot> {
        self.peer_slots.get(peer).copied()
    }

    /// Slots for every mapped peer.
    #[must_use]
    pub const fn peer_slots(&self) -> &BTreeMap<FlowPeerName, FlowHostSlot> {
        &self.peer_slots
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FlowDeviceWire {
    key: String,
    peer_channels: BTreeMap<String, u8>,
}

impl TryFrom<FlowDeviceWire> for FlowDevice {
    type Error = FlowConfigError;

    fn try_from(wire: FlowDeviceWire) -> Result<Self, Self::Error> {
        let key = PhysicalDeviceKey::parse(&wire.key)
            .ok_or_else(|| FlowConfigError::InvalidDeviceKey(wire.key.clone()))?;
        let mut self_slot = None;
        let mut peer_slots = BTreeMap::new();
        for (name, slot) in wire.peer_channels {
            let slot = FlowHostSlot::new(slot)?;
            if name == SELF_CHANNEL {
                self_slot = Some(slot);
            } else {
                peer_slots.insert(FlowPeerName::new(name)?, slot);
            }
        }
        let self_slot = self_slot.ok_or(FlowConfigError::MissingSelfSlot(wire.key))?;
        Self::new(key, self_slot, peer_slots)
    }
}

impl From<FlowDevice> for FlowDeviceWire {
    fn from(device: FlowDevice) -> Self {
        let mut peer_channels = BTreeMap::from([(SELF_CHANNEL.to_owned(), device.self_slot.get())]);
        peer_channels.extend(
            device
                .peer_slots
                .into_iter()
                .map(|(name, slot)| (String::from(name), slot.get())),
        );
        Self {
            key: device.key.into_string(),
            peer_channels,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_flow_config_enables_clipboard_sync_and_reports_is_default() {
        let cfg = FlowConfig::default();
        assert!(cfg.clipboard_sync);
        assert!(cfg.clipboard_html);
        assert!(cfg.clipboard_files);
        assert!(cfg.block_corners);
        assert_eq!(cfg.corner_deadzone_px, 32);
        assert!(cfg.block_while_dragging);
        assert!(cfg.fullscreen_suppression);
        assert!(cfg.transition_key_buffer);
        assert_eq!(cfg.transition_buffer_ms, 1_500);
        assert!(!cfg.virtual_keyboard_kvm);
        assert!(cfg.edge_highlight);
        assert!(cfg.is_default());

        let parsed: FlowConfig = toml::from_str("").expect("empty flow table parses");
        assert!(parsed.clipboard_sync);
        assert!(parsed.edge_highlight);
        assert!(parsed.is_default());
        assert!(
            !toml::to_string(&parsed)
                .expect("serializes")
                .contains("clipboard_sync")
        );
        assert!(
            !toml::to_string(&parsed)
                .expect("serializes")
                .contains("edge_highlight")
        );

        let mut parts = cfg.into_parts();
        parts.clipboard_sync = false;
        parts.edge_highlight = false;
        let disabled = FlowConfig::try_from(parts).expect("valid flow config");
        assert!(!disabled.is_default());
        assert!(!disabled.edge_highlight);
        let serialized = toml::to_string(&disabled).expect("serializes");
        assert!(serialized.contains("clipboard_sync = false"));
        assert!(serialized.contains("edge_highlight = false"));
    }

    #[test]
    fn solves_2d_three_pc_l_shape_and_normalizes_mac_addresses() {
        let parts = FlowConfigParts {
            peers: vec![
                FlowPeer {
                    name: FlowPeerName::new("Laptop").expect("valid"),
                    public_key: FlowPublicKey::from_bytes([1; 32]),
                    addresses: Vec::new(),
                    mac_address: Some("AA-BB-CC-11-22-33".to_owned()),
                },
                FlowPeer {
                    name: FlowPeerName::new("Studio").expect("valid"),
                    public_key: FlowPublicKey::from_bytes([2; 32]),
                    addresses: Vec::new(),
                    mac_address: None,
                },
            ],
            topology: vec![
                FlowTopologyNode {
                    host: SELF_CHANNEL.to_owned(),
                    x_px: 0,
                    y_px: 0,
                    width_px: 2560,
                    height_px: 1440,
                },
                FlowTopologyNode {
                    host: "Laptop".to_owned(),
                    x_px: 2560,
                    y_px: 360,
                    width_px: 1920,
                    height_px: 1080,
                },
                FlowTopologyNode {
                    host: "Studio".to_owned(),
                    x_px: 0,
                    y_px: -1440,
                    width_px: 2560,
                    height_px: 1440,
                },
            ],
            ..FlowConfigParts::default()
        };

        let cfg = FlowConfig::try_from(parts).expect("valid 2D flow topology");
        assert_eq!(
            cfg.peer("Laptop").and_then(|p| p.mac_address.as_deref()),
            Some("aa:bb:cc:11:22:33")
        );
        let edges = cfg.effective_layout();
        assert_eq!(
            edges,
            vec![
                FlowLayout {
                    edge: FlowEdge::Right,
                    peer: FlowPeerName::new("Laptop").expect("valid"),
                },
                FlowLayout {
                    edge: FlowEdge::Top,
                    peer: FlowPeerName::new("Studio").expect("valid"),
                },
            ]
        );
        assert!(cfg.is_app_excluded("C:\\Windows\\System32\\mstsc.exe"));
        assert!(!cfg.is_app_excluded("notepad.exe"));
    }
}
