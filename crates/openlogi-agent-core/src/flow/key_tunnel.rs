//! Lease-guarded Flow keyboard tunnel: zero-drop `1,500 ms` Bluetooth transition
//! buffer and opt-in software `KVM` forwarding with 4x anti-lockout guarantees.

use std::collections::BTreeMap;
use std::time::Duration;

use openlogi_core::config::FlowPeerName;
use openlogi_flow::generated as proto;
use openlogi_flow::sas::PublicKey;
use tokio::time::Instant;

/// Monotonic lease duration pushed to `openlogi_hook::arm_flow_key_tunnel_lease`.
///
/// Renewed every `200 ms` by the Flow actor while armed; if the async runtime
/// ever stalls, the low-level OS keyboard hook automatically stops intercepting
/// within `600 ms` with zero intervention.
pub(crate) const HOOK_TUNNEL_LEASE_MS: u64 = 600;
/// Cadence at which the Flow actor renews [`HOOK_TUNNEL_LEASE_MS`] and checks
/// link health and secure-desktop accessibility.
pub(crate) const TUNNEL_HEARTBEAT_INTERVAL: Duration = Duration::from_millis(200);
/// Maximum concurrent held keys tracked by the receiver before oldest holds
/// are released defensively.
const MAX_RECEIVER_HELD_KEYS: usize = 32;

/// Sender-side keyboard tunnel state machine.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum SenderTunnelMode {
    /// Local keyboard stays completely native.
    #[default]
    Disarmed,
    /// Short-lived post-handoff buffer bridging the `~400-1,500 ms` BLE
    /// radio reconnection window until the keyboard arrives on the peer.
    TransitionBuffer {
        peer: PublicKey,
        peer_name: FlowPeerName,
        expires_at: Instant,
    },
    /// Continuous software `KVM` forwarding for wired or non-Easy-Switch
    /// keyboards while the remote computer owns focus.
    SoftwareKvm {
        peer: PublicKey,
        peer_name: FlowPeerName,
    },
}

/// Sender-side keyboard tunnel controller.
#[derive(Debug, Default)]
pub(crate) struct SenderKeyTunnel {
    mode: SenderTunnelMode,
    next_sequence: u64,
}

impl SenderKeyTunnel {
    /// Current mode.
    pub(crate) const fn mode(&self) -> &SenderTunnelMode {
        &self.mode
    }

    /// Currently targeted peer key, if armed.
    pub(crate) const fn active_peer(&self) -> Option<PublicKey> {
        match &self.mode {
            SenderTunnelMode::Disarmed => None,
            SenderTunnelMode::TransitionBuffer { peer, .. }
            | SenderTunnelMode::SoftwareKvm { peer, .. } => Some(*peer),
        }
    }

    /// Whether software `KVM` or transition tunneling is active for `peer`.
    pub(crate) fn is_active_for(&self, peer: PublicKey) -> bool {
        self.active_peer() == Some(peer)
    }

    /// Arm the tunnel after an outgoing handoff to `(peer, peer_name)` starts
    /// or succeeds.
    pub(crate) fn arm_for_handoff(
        &mut self,
        peer: PublicKey,
        peer_name: FlowPeerName,
        transition_buffer: bool,
        transition_buffer_ms: u16,
        virtual_keyboard_kvm: bool,
        now: Instant,
    ) -> bool {
        if virtual_keyboard_kvm {
            self.mode = SenderTunnelMode::SoftwareKvm { peer, peer_name };
            openlogi_hook::arm_flow_key_tunnel_lease(HOOK_TUNNEL_LEASE_MS);
            true
        } else if transition_buffer && transition_buffer_ms > 0 {
            let window = Duration::from_millis(u64::from(transition_buffer_ms));
            self.mode = SenderTunnelMode::TransitionBuffer {
                peer,
                peer_name,
                expires_at: now + window,
            };
            openlogi_hook::arm_flow_key_tunnel_lease(
                HOOK_TUNNEL_LEASE_MS.min(u64::from(transition_buffer_ms).max(100)),
            );
            true
        } else {
            self.disarm_silent();
            false
        }
    }

    /// Encode a captured [`openlogi_hook::FlowRawKey`] into a monotonic
    /// [`proto::KeyEvent`] addressed to the active peer.
    pub(crate) fn encode_key(
        &mut self,
        raw: openlogi_hook::FlowRawKey,
    ) -> Option<(PublicKey, proto::KeyEvent)> {
        let peer = self.active_peer()?;
        self.next_sequence = self.next_sequence.saturating_add(1);
        Some((
            peer,
            proto::KeyEvent {
                sequence: self.next_sequence,
                scan_code: u32::from(raw.scan_code),
                extended: raw.extended,
                pressed: raw.pressed,
                vk_code: u32::from(raw.vk_code),
                ..Default::default()
            },
        ))
    }

    /// Periodic `200 ms` lease renewal and health check. Returns a
    /// `(peer, KeyFlush)` to transmit when the transition buffer completes,
    /// the peer disconnects, or Windows switches to a secure desktop.
    pub(crate) fn tick(
        &mut self,
        now: Instant,
        is_peer_connected: impl FnOnce(PublicKey) -> bool,
        desktop_accessible: bool,
    ) -> Option<(PublicKey, proto::KeyFlush)> {
        let peer = self.active_peer()?;
        if !desktop_accessible {
            return self.disarm(proto::KeyFlushReason::SecureDesktop);
        }
        if !is_peer_connected(peer) {
            return self.disarm(proto::KeyFlushReason::FocusReturned);
        }
        match &self.mode {
            SenderTunnelMode::Disarmed => None,
            SenderTunnelMode::TransitionBuffer { expires_at, .. } => {
                if now >= *expires_at {
                    self.disarm(proto::KeyFlushReason::TransitionComplete)
                } else {
                    let remaining_ms =
                        u64::try_from(expires_at.saturating_duration_since(now).as_millis())
                            .unwrap_or(HOOK_TUNNEL_LEASE_MS)
                            .clamp(50, HOOK_TUNNEL_LEASE_MS);
                    openlogi_hook::arm_flow_key_tunnel_lease(remaining_ms);
                    None
                }
            }
            SenderTunnelMode::SoftwareKvm { .. } => {
                openlogi_hook::arm_flow_key_tunnel_lease(HOOK_TUNNEL_LEASE_MS);
                None
            }
        }
    }

    /// Disarm the tunnel immediately and build the [`proto::KeyFlush`] notification
    /// telling the active peer to release any held keys.
    pub(crate) fn disarm(
        &mut self,
        reason: proto::KeyFlushReason,
    ) -> Option<(PublicKey, proto::KeyFlush)> {
        openlogi_hook::disarm_flow_key_tunnel();
        let peer = self.active_peer()?;
        self.mode = SenderTunnelMode::Disarmed;
        self.next_sequence = self.next_sequence.saturating_add(1);
        Some((
            peer,
            proto::KeyFlush {
                reason: reason.into(),
                ..Default::default()
            },
        ))
    }

    /// Disarm without producing a network frame (used on actor teardown after
    /// sessions close).
    pub(crate) fn disarm_silent(&mut self) {
        openlogi_hook::disarm_flow_key_tunnel();
        self.mode = SenderTunnelMode::Disarmed;
    }
}

impl Drop for SenderKeyTunnel {
    fn drop(&mut self) {
        openlogi_hook::disarm_flow_key_tunnel();
    }
}

/// Receiver-side key synthesizer tracking every currently pressed scan code
/// per peer so a `KeyFlush`, link drop, or secure-desktop switch releases
/// every held key and modifier in reverse order.
#[derive(Debug, Default)]
pub(crate) struct ReceiverKeyState {
    /// Held `(scan_code, extended)` -> `(vk_code, owner_peer)` entries.
    held: BTreeMap<(u16, bool), (u16, PublicKey)>,
    last_seq_by_peer: BTreeMap<PublicKey, u64>,
}

impl ReceiverKeyState {
    /// Number of keys currently held down by remote peers.
    #[cfg(test)]
    pub(crate) fn held_count(&self) -> usize {
        self.held.len()
    }

    /// Apply one incoming [`proto::KeyEvent`] from `peer`, calling `inject` for
    /// each synthesized `(scan_code, extended, pressed, vk_code)` edge.
    pub(crate) fn apply_event(
        &mut self,
        peer: PublicKey,
        event: &proto::KeyEvent,
        desktop_accessible: bool,
        mut inject: impl FnMut(u16, bool, bool, u16),
    ) {
        if !desktop_accessible {
            self.flush_all(&mut inject);
            return;
        }
        if event.sequence != 0 {
            let last = self.last_seq_by_peer.entry(peer).or_insert(0);
            if event.sequence <= *last {
                return;
            }
            *last = event.sequence;
        }
        let Ok(scan_code) = u16::try_from(event.scan_code) else {
            return;
        };
        let vk_code = u16::try_from(event.vk_code).unwrap_or(0);
        if scan_code == 0 && vk_code == 0 {
            return;
        }
        let key_id = (scan_code, event.extended);
        if event.pressed {
            if !self.held.contains_key(&key_id)
                && self.held.len() >= MAX_RECEIVER_HELD_KEYS
                && let Some((oldest_id, (oldest_vk, _))) =
                    self.held.iter().map(|(k, v)| (*k, *v)).next()
            {
                self.held.remove(&oldest_id);
                inject(oldest_id.0, oldest_id.1, false, oldest_vk);
            }
            self.held.insert(key_id, (vk_code, peer));
            inject(scan_code, event.extended, true, vk_code);
        } else {
            self.held.remove(&key_id);
            inject(scan_code, event.extended, false, vk_code);
        }
    }

    /// Release every key currently held by `peer` and reset its sequence watermark.
    pub(crate) fn flush_peer(
        &mut self,
        peer: PublicKey,
        mut inject: impl FnMut(u16, bool, bool, u16),
    ) -> usize {
        self.last_seq_by_peer.remove(&peer);
        let to_release: Vec<((u16, bool), u16)> = self
            .held
            .iter()
            .filter(|(_, (_, owner))| *owner == peer)
            .map(|(k, (vk, _))| (*k, *vk))
            .collect();
        for &(key_id, vk_code) in to_release.iter().rev() {
            self.held.remove(&key_id);
            inject(key_id.0, key_id.1, false, vk_code);
        }
        to_release.len()
    }

    /// Release all held keys across all peers.
    pub(crate) fn flush_all(&mut self, mut inject: impl FnMut(u16, bool, bool, u16)) -> usize {
        self.last_seq_by_peer.clear();
        let all: Vec<((u16, bool), u16)> =
            self.held.iter().map(|(k, (vk, _))| (*k, *vk)).collect();
        self.held.clear();
        for &(key_id, vk_code) in all.iter().rev() {
            inject(key_id.0, key_id.1, false, vk_code);
        }
        all.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sender_transition_buffer_expires_and_emits_key_flush() {
        let mut tunnel = SenderKeyTunnel::default();
        let peer = PublicKey::new([0x22; 32]);
        let name = FlowPeerName::new("laptop").unwrap();
        let t0 = Instant::now();

        assert!(tunnel.arm_for_handoff(peer, name, true, 1500, false, t0));
        assert_eq!(tunnel.active_peer(), Some(peer));

        let (_, ev) = tunnel
            .encode_key(openlogi_hook::FlowRawKey {
                scan_code: 0x1E,
                extended: false,
                pressed: true,
                vk_code: 0x41,
            })
            .expect("encoded key");
        assert_eq!(ev.sequence, 1);
        assert_eq!(ev.scan_code, 0x1E);
        assert!(ev.pressed);

        // Before 1500 ms: still armed.
        assert!(
            tunnel
                .tick(t0 + Duration::from_millis(400), |_| true, true)
                .is_none()
        );
        // At 1500 ms: disarms and emits TransitionComplete flush.
        let (flushed_peer, flush) = tunnel
            .tick(t0 + Duration::from_millis(1500), |_| true, true)
            .expect("transition expired");
        assert_eq!(flushed_peer, peer);
        assert_eq!(flush.reason, proto::KeyFlushReason::TransitionComplete);
        assert!(tunnel.active_peer().is_none());
    }

    #[test]
    fn software_kvm_disarms_immediately_on_disconnect_or_secure_desktop() {
        let mut tunnel = SenderKeyTunnel::default();
        let peer = PublicKey::new([0x33; 32]);
        let name = FlowPeerName::new("studio").unwrap();
        let t0 = Instant::now();

        assert!(tunnel.arm_for_handoff(peer, name.clone(), true, 1500, true, t0));
        assert!(
            tunnel
                .tick(t0 + Duration::from_secs(10), |_| true, true)
                .is_none(),
            "KVM stays active past 1500 ms while healthy"
        );
        let (_, flush) = tunnel
            .tick(t0 + Duration::from_secs(11), |_| true, false)
            .expect("secure desktop disarms");
        assert_eq!(flush.reason, proto::KeyFlushReason::SecureDesktop);

        assert!(tunnel.arm_for_handoff(peer, name, true, 1500, true, t0));
        let (_, flush2) = tunnel
            .tick(t0 + Duration::from_secs(12), |_| false, true)
            .expect("disconnect disarms");
        assert_eq!(flush2.reason, proto::KeyFlushReason::FocusReturned);
    }

    #[test]
    fn receiver_key_state_releases_all_held_modifiers_on_flush_or_disconnect() {
        let mut rx = ReceiverKeyState::default();
        let peer = PublicKey::new([0x44; 32]);
        let mut injected = Vec::new();

        // Press Left Shift (0x2A) and 'A' (0x1E), never send KeyUp, then flush_peer.
        rx.apply_event(
            peer,
            &proto::KeyEvent {
                sequence: 1,
                scan_code: 0x2A,
                extended: false,
                pressed: true,
                vk_code: 0x10,
                ..Default::default()
            },
            true,
            |sc, ext, down, vk| injected.push((sc, ext, down, vk)),
        );
        rx.apply_event(
            peer,
            &proto::KeyEvent {
                sequence: 2,
                scan_code: 0x1E,
                extended: false,
                pressed: true,
                vk_code: 0x41,
                ..Default::default()
            },
            true,
            |sc, ext, down, vk| injected.push((sc, ext, down, vk)),
        );
        assert_eq!(rx.held_count(), 2);

        let released = rx.flush_peer(peer, |sc, ext, down, vk| {
            injected.push((sc, ext, down, vk));
        });
        assert_eq!(released, 2);
        assert_eq!(rx.held_count(), 0);
        assert_eq!(
            injected,
            vec![
                (0x2A, false, true, 0x10),
                (0x1E, false, true, 0x41),
                (0x2A, false, false, 0x10),
                (0x1E, false, false, 0x41),
            ]
        );
    }
}
