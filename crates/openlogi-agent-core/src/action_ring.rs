//! Agent-owned Actions Ring invocation and selection state.
//!
//! The overlay receives an opaque session and a read-only presentation
//! snapshot. Executable actions remain in the agent, and IPC commands can
//! select only a slot from that authoritative snapshot.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use openlogi_core::action_ring::DISPLAY_LIFETIME;
use openlogi_core::binding::{
    Action, ActionRingActivationMode, ActionRingEntry, ActionRingIcon, ActionRingLayout,
    ActionRingSize, ActionRingSlot, DEFAULT_FOLDER_DWELL_MS, DEFAULT_RING_OPACITY_PERCENT,
    DEFAULT_RING_TIMEOUT_SECONDS, MAX_SUB_RING_DEPTH, MIN_RING_TIMEOUT_SECONDS, RingAdjustSpec,
};
use openlogi_hid::DeviceRoute;
use openlogi_ipc::{
    ActionRingCommandError, ActionRingInvocation, ActionRingPresentation, Generation, OBSERVE_HOLD,
    RingObservation,
};
use tokio::sync::watch;
use tokio::time::Instant;

/// Slack between the window closing and the session expiring.
///
/// The two clocks do not start together: a session is stamped in `begin`,
/// while the overlay's timer starts only once the long poll has delivered the
/// invocation and the window is up. Giving them equal durations expired the
/// session *before* the ring the user could still click disappeared, and a
/// click landing in that tail returned `SessionNotFound` - the window closed
/// and the action silently did not run. This covers that gap plus the click's
/// round-trip back.
const SESSION_GRACE: Duration = Duration::from_secs(3);

/// Safety ceiling for sessions configured with `timeout_seconds == 0` (no
/// auto-close), refreshed on every interaction so active rings stay open
/// indefinitely while an orphaned session from a crashed overlay still expires.
const UNBOUNDED_SESSION_CEILING: Duration = Duration::from_secs(600);

/// Default lifetime of a standard 15 s ring session after [`ActionRingManager::begin`] opens it.
pub const SESSION_LIFETIME: Duration = DISPLAY_LIFETIME.saturating_add(SESSION_GRACE);

/// Default hold threshold for [`ActionRingActivationMode::ClickAndHold`].
pub const HOLD_TO_CHOOSE: Duration = Duration::from_millis(250);

/// Snapshot of live system and hardware readouts rendered inside Actions Ring bubbles.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LiveRingStatusSnapshot {
    /// Master speaker volume percentage (`0..=100`) and mute state (`true` = muted).
    pub speaker_volume: Option<(u8, bool)>,
    /// Global microphone mute state (`true` = muted).
    pub mic_muted: Option<bool>,
    /// Whether global smooth scrolling is active (`Selective`).
    pub smooth_scroll_on: bool,
    /// Active mouse DPI value when known.
    pub active_dpi: Option<u16>,
    /// SmartShift wheel mode (`Some(true)` = Free spin, `Some(false)` = Ratchet).
    pub smartshift_free_spin: Option<bool>,
    /// Active keyboard backlight `(current_level, max_level)` when known.
    pub backlight_level: Option<(u8, u8)>,
    /// Whether Logitech Flow is enabled in config.
    pub flow_enabled: bool,
    /// Number of currently connected Flow peers.
    pub flow_connected_peers: usize,
}

/// Immutable input used to open one ring session.
pub struct ActionRingSessionSpec {
    /// Config key of the device whose control opened the ring, or `None` when
    /// opened via global shortcut, System Tray, Desktop preview, or CLI.
    pub device_key: Option<String>,
    /// HID++ route used for feedback when both config and capabilities allow it.
    pub haptic_route: Option<DeviceRoute>,
    /// Exact root layout the agent will execute for this session.
    pub layout: ActionRingLayout,
    /// Named sub-ring layouts reachable via [`Action::OpenSubRing`].
    pub sub_rings: BTreeMap<String, ActionRingLayout>,
    /// Configured UI locale, or `None` to follow the overlay host's system locale.
    pub language: Option<String>,
    /// How large the overlay draws the ring.
    pub size: ActionRingSize,
    /// Trigger press/release gesture behavior.
    pub activation_mode: ActionRingActivationMode,
    /// Hold duration distinguishing click-open from hold-release in `ClickAndHold`.
    pub hold_threshold: Duration,
    /// Hover dwell duration in milliseconds for auto-opening sub-rings while the trigger is held (`0` = Off).
    pub folder_dwell_ms: u16,
    /// Panel background opacity percentage (`40..=100`).
    pub opacity_percent: u8,
    /// Auto-close idle timeout in seconds (`0` = Off, `3..=60`).
    pub timeout_seconds: u8,
    /// Show `1..8` numeric shortcut badges on ring bubbles.
    pub show_number_badges: bool,
    /// Whether a physical button or hotkey press is currently held down for this session.
    pub trigger_held: bool,
    /// Live system/hardware readouts for status-aware bubbles.
    pub live_status: LiveRingStatusSnapshot,
}

/// A validated slot activation returned to the action dispatcher.
pub struct ActionRingActivation {
    /// Config key of the device whose control opened the ring, when any.
    pub device_key: Option<String>,
    /// Action snapshotted from the active layout.
    pub action: Action,
    /// Route of the triggering device when activation feedback is available.
    pub haptic_route: Option<DeviceRoute>,
    /// Whether the ring stayed open (`keep_open` or `Shift+Click`) rather than closing.
    pub kept_open: bool,
}

/// Validated 2-way analog adjustment step on an open ring slot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActionRingAdjustOutcome {
    /// Config key of the device associated with the session, when any.
    pub device_key: Option<String>,
    /// Route for subtle haptic detent feedback, when available.
    pub haptic_route: Option<DeviceRoute>,
    /// Two-way analog specification attached to the adjusted slot.
    pub spec: RingAdjustSpec,
    /// Signed step count clamped to `-12..=12`.
    pub steps: i32,
}

/// A validated hover or dwell transition that may play feedback.
#[derive(Debug, PartialEq, Eq)]
pub struct ActionRingHover {
    /// Route of the triggering device when hover feedback is available.
    pub haptic_route: Option<DeviceRoute>,
}

/// What releasing the trigger that opened the ring did to it.
pub enum ActionRingRelease {
    /// Nothing closed: the press was a click, which leaves the ring open for
    /// the pointer, or no ring was waiting on a held trigger.
    Kept,
    /// Held with no slot highlighted, so the ring closed without an action.
    Cancelled {
        /// The session that closed.
        session_id: u64,
    },
    /// Held over a slot, so the ring closed and that slot's action runs.
    Activated {
        /// The session that closed.
        session_id: u64,
        /// The action to run.
        activation: ActionRingActivation,
    },
}

struct Session {
    invocation: ActionRingInvocation,
    device_key: Option<String>,
    haptic_route: Option<DeviceRoute>,
    root_layout: ActionRingLayout,
    sub_rings: BTreeMap<String, ActionRingLayout>,
    nav_stack: Vec<String>,
    entries: BTreeMap<ActionRingSlot, ActionRingEntry>,
    hovered: Option<ActionRingSlot>,
    activation_mode: ActionRingActivationMode,
    hold_threshold: Duration,
    /// The trigger that opened this ring has not been released yet.
    trigger_held: bool,
    /// Timestamp when the ring originally opened (used exclusively for hold-threshold detection).
    press_started_at: Instant,
    /// Timestamp of the latest user interaction (used for idle session expiration).
    last_active_at: Instant,
    live_status: LiveRingStatusSnapshot,
}

fn format_speaker_status(pct: u8, muted: bool, action: &Action) -> (Option<String>, Option<bool>) {
    let text = if muted {
        "Muted".to_owned()
    } else {
        format!("{pct}%")
    };
    let toggled = if matches!(action, Action::MuteVolume) {
        Some(muted)
    } else {
        Some(!muted && pct > 0)
    };
    (Some(text), toggled)
}

fn format_backlight_status(lvl: u8, max: u8) -> (Option<String>, Option<bool>) {
    let text = if lvl == 0 {
        "Off".to_owned()
    } else {
        format!("Lv {lvl}/{max}")
    };
    (Some(text), Some(lvl > 0))
}

fn slot_live_status(
    entry: &ActionRingEntry,
    live: &LiveRingStatusSnapshot,
) -> (Option<String>, Option<bool>) {
    if matches!(entry.adjust(), Some(RingAdjustSpec::SystemVolume))
        && let Some((pct, muted)) = live.speaker_volume
    {
        return format_speaker_status(pct, muted, entry.action());
    }
    if matches!(entry.adjust(), Some(RingAdjustSpec::MouseDpi))
        && let Some(dpi) = live.active_dpi
    {
        return (Some(format!("{dpi} DPI")), None);
    }
    if matches!(entry.adjust(), Some(RingAdjustSpec::KeyboardBacklight))
        && let Some((lvl, max)) = live.backlight_level
    {
        return format_backlight_status(lvl, max);
    }

    match entry.action() {
        Action::MuteVolume | Action::VolumeUp | Action::VolumeDown => {
            live.speaker_volume.map_or((None, None), |(pct, muted)| {
                format_speaker_status(pct, muted, entry.action())
            })
        }
        Action::ToggleMicMute | Action::MuteMic | Action::UnmuteMic => {
            live.mic_muted.map_or((None, None), |muted| {
                (
                    Some(if muted { "Muted" } else { "Live" }.to_owned()),
                    Some(muted),
                )
            })
        }
        Action::ToggleSmoothScroll => (
            Some(if live.smooth_scroll_on { "On" } else { "Off" }.to_owned()),
            Some(live.smooth_scroll_on),
        ),
        Action::CycleDpiPresets | Action::NextDpiPreset | Action::PreviousDpiPreset => {
            (live.active_dpi.map(|dpi| format!("{dpi} DPI")), None)
        }
        Action::ToggleSmartShift => live.smartshift_free_spin.map_or((None, None), |free_spin| {
            (
                Some(if free_spin { "Free spin" } else { "Ratchet" }.to_owned()),
                Some(free_spin),
            )
        }),
        Action::BacklightLevelUp | Action::BacklightLevelDown | Action::CycleBacklightEffect => {
            live.backlight_level
                .map_or((None, None), |(lvl, max)| format_backlight_status(lvl, max))
        }
        Action::FlowToggle | Action::FlowNextPeer | Action::FlowSwitchPeer(_) => {
            if live.flow_enabled {
                let text = if live.flow_connected_peers > 0 {
                    format!("Ready ({})", live.flow_connected_peers)
                } else {
                    "On".to_owned()
                };
                (Some(text), Some(true))
            } else {
                (Some("Off".to_owned()), Some(false))
            }
        }
        _ => (None, None),
    }
}

fn build_ring_slots(
    layout: &ActionRingLayout,
    sub_rings: &BTreeMap<String, ActionRingLayout>,
    nav_stack: &[String],
    live_status: &LiveRingStatusSnapshot,
) -> (
    BTreeMap<ActionRingSlot, ActionRingPresentation>,
    BTreeMap<ActionRingSlot, ActionRingEntry>,
) {
    let mut entries = BTreeMap::new();
    let mut slots = BTreeMap::new();
    for (&slot, entry) in &layout.slots {
        let custom_icon_path = entry.custom_icon_path().map(str::to_owned);
        let adjust_label = entry.adjust().map(RingAdjustSpec::english_label);
        let (status_value, toggled_on) = slot_live_status(entry, live_status);
        let keep_open = entry.keep_open();
        let accent = entry.accent();
        let (action, custom_icon, custom_label) = entry.clone().into_parts();
        let literal = custom_label.is_some();
        let is_sub_ring = match &action {
            Action::OpenMainRing => !nav_stack.is_empty(),
            Action::OpenSubRing(sub_id) => {
                nav_stack.last().map(String::as_str) != Some(sub_id.as_str())
                    && sub_rings
                        .get(sub_id)
                        .is_some_and(|sub_layout| !sub_layout.slots.is_empty())
            }
            _ => false,
        };
        slots.insert(
            slot,
            ActionRingPresentation {
                label: custom_label.unwrap_or_else(|| action.label()),
                literal,
                icon: custom_icon.unwrap_or_else(|| ActionRingIcon::for_action(&action)),
                custom_icon_path,
                is_sub_ring,
                adjust_label,
                status_value,
                toggled_on,
                keep_open,
                accent,
            },
        );
        entries.insert(slot, entry.clone());
    }
    (slots, entries)
}

impl Session {
    fn session_lifetime(&self) -> Duration {
        if self.invocation.timeout_seconds == 0 {
            UNBOUNDED_SESSION_CEILING
        } else {
            Duration::from_secs(u64::from(
                self.invocation
                    .timeout_seconds
                    .max(MIN_RING_TIMEOUT_SECONDS),
            ))
            .saturating_add(SESSION_GRACE)
        }
    }

    /// Close this session on `slot`, or `None` when the slot is empty.
    fn into_activation(self, slot: ActionRingSlot) -> Option<ActionRingActivation> {
        let entry = self.entries.get(&slot)?;
        Some(ActionRingActivation {
            device_key: self.device_key,
            action: entry.action().clone(),
            haptic_route: self.haptic_route,
            kept_open: false,
        })
    }

    fn kept_open_activation(&mut self, slot: ActionRingSlot) -> Option<ActionRingActivation> {
        let entry = self.entries.get(&slot)?;
        self.last_active_at = Instant::now();
        Some(ActionRingActivation {
            device_key: self.device_key.clone(),
            action: entry.action().clone(),
            haptic_route: self.haptic_route.clone(),
            kept_open: true,
        })
    }

    fn active_layout(&self) -> &ActionRingLayout {
        self.nav_stack
            .last()
            .and_then(|sub_id| self.sub_rings.get(sub_id))
            .unwrap_or(&self.root_layout)
    }

    fn rebuild_slots(&mut self, preserve_hover: bool) {
        let layout = self.active_layout().clone();
        let (slots, entries) =
            build_ring_slots(&layout, &self.sub_rings, &self.nav_stack, &self.live_status);
        self.invocation.slots = slots;
        self.invocation.sub_ring_title = self.nav_stack.last().cloned();
        self.invocation.breadcrumb.clone_from(&self.nav_stack);
        self.entries = entries;
        if !preserve_hover
            || self
                .hovered
                .is_some_and(|slot| !self.entries.contains_key(&slot))
        {
            self.hovered = None;
        }
        self.last_active_at = Instant::now();
    }

    /// Navigate to `sub_id` in-place, unwinding any existing breadcrumb cycle
    /// or capping stack depth at [`MAX_SUB_RING_DEPTH`].
    fn push_sub_ring(&mut self, sub_id: &str) -> bool {
        if self.nav_stack.last().map(String::as_str) == Some(sub_id) {
            return false;
        }
        let Some(layout) = self.sub_rings.get(sub_id) else {
            return false;
        };
        if layout.slots.is_empty() {
            return false;
        }
        if let Some(pos) = self.nav_stack.iter().position(|visited| visited == sub_id) {
            self.nav_stack.truncate(pos + 1);
        } else {
            if self.nav_stack.len() >= MAX_SUB_RING_DEPTH {
                self.nav_stack.remove(0);
            }
            self.nav_stack.push(sub_id.to_owned());
        }
        self.rebuild_slots(false);
        true
    }

    /// Return directly from any nested sub-ring to the root Main Ring in-place.
    fn return_to_main_ring(&mut self) -> bool {
        if self.nav_stack.is_empty() || self.root_layout.slots.is_empty() {
            return false;
        }
        self.nav_stack.clear();
        self.rebuild_slots(false);
        true
    }

    /// Pop one level back toward the root ring layout.
    fn pop_sub_ring(&mut self) -> bool {
        if self.nav_stack.pop().is_none() {
            return false;
        }
        self.rebuild_slots(false);
        true
    }
}

#[derive(Default)]
struct State {
    active: Option<Session>,
}

#[derive(Clone)]
enum RingNavTarget {
    Main,
    Sub(String),
}

impl State {
    fn expire(&mut self) {
        if self
            .active
            .as_ref()
            .is_some_and(|session| session.last_active_at.elapsed() > session.session_lifetime())
        {
            self.active = None;
        }
    }

    fn showing(&self) -> bool {
        matches!(&self.active, Some(session) if !session.entries.is_empty())
    }

    fn active_session(&mut self, session_id: u64) -> Result<&mut Session, ActionRingCommandError> {
        match self.active.as_mut() {
            Some(session) if session.invocation.session_id == session_id => Ok(session),
            _ => Err(ActionRingCommandError::SessionNotFound),
        }
    }
}

/// Shared ring state used by input dispatch and IPC handlers.
pub struct ActionRingManager {
    next_session: AtomicU64,
    state: Mutex<State>,
    scroll_preferences: Mutex<Option<std::sync::Arc<crate::runtime::scroll::ScrollPreferences>>>,
    /// What the overlay observes. Derived from [`Self::state`] after every
    /// change, so "no ring" is simply the absence of one - there is no closed
    /// message to invent, and an overlay that restarts mid-ring reads the live
    /// one instead of having missed its invocation.
    published: watch::Sender<RingObservation>,
}

impl Default for ActionRingManager {
    fn default() -> Self {
        // Generation 1: 0 is the observer's "seen nothing" sentinel.
        let (published, _) = watch::channel(RingObservation {
            generation: 1,
            invocation: None,
        });
        Self {
            next_session: AtomicU64::new(1),
            state: Mutex::new(State::default()),
            scroll_preferences: Mutex::new(None),
            published,
        }
    }
}

impl ActionRingManager {
    /// Link the runtime's [`crate::runtime::scroll::ScrollPreferences`] so open
    /// Actions Ring sessions automatically suppress VSync smooth scrolling in
    /// favor of discrete 120-delta wheel steps.
    pub fn attach_scroll_preferences(
        &self,
        preferences: std::sync::Arc<crate::runtime::scroll::ScrollPreferences>,
    ) {
        let showing = self.state().showing();
        preferences.set_ring_showing(showing);
        *self
            .scroll_preferences
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(preferences);
    }
    /// Open or replace the current session and wake the overlay long-poll.
    pub fn begin(&self, spec: ActionRingSessionSpec) -> ActionRingInvocation {
        let session_id = self.next_session.fetch_add(1, Ordering::Relaxed);
        let (slots, entries) =
            build_ring_slots(&spec.layout, &spec.sub_rings, &[], &spec.live_status);
        let invocation = ActionRingInvocation {
            session_id,
            slots,
            language: spec.language,
            size: spec.size,
            sub_ring_title: None,
            breadcrumb: Vec::new(),
            opacity_percent: spec.opacity_percent,
            timeout_seconds: spec.timeout_seconds,
            show_number_badges: spec.show_number_badges,
            folder_dwell_ms: spec.folder_dwell_ms,
        };
        let now = Instant::now();
        let mut state = self.state();
        state.active = Some(Session {
            invocation: invocation.clone(),
            device_key: spec.device_key,
            haptic_route: spec.haptic_route,
            root_layout: spec.layout,
            sub_rings: spec.sub_rings,
            nav_stack: Vec::new(),
            entries,
            hovered: None,
            activation_mode: spec.activation_mode,
            hold_threshold: spec.hold_threshold,
            trigger_held: spec.trigger_held,
            press_started_at: now,
            last_active_at: now,
            live_status: spec.live_status,
        });
        self.publish(&state);
        invocation
    }

    /// Dismiss the showing session, if any, and return its session id.
    pub fn dismiss_active(&self) -> Option<u64> {
        let mut state = self.state();
        self.expire_and_publish(&mut state);
        let dismissed = if state.showing() {
            state
                .active
                .take()
                .map(|session| session.invocation.session_id)
        } else {
            None
        };
        self.publish(&state);
        dismissed
    }

    /// Whether a ring is showing that a trigger press would dismiss.
    pub fn is_showing(&self) -> bool {
        let mut state = self.state();
        self.expire_and_publish(&mut state);
        state.showing()
    }

    /// Active session's associated device key, when `session_id` is currently open.
    pub fn session_device_key(&self, session_id: u64) -> Option<Option<String>> {
        let mut state = self.state();
        self.expire_and_publish(&mut state);
        state
            .active_session(session_id)
            .ok()
            .map(|session| session.device_key.clone())
    }

    /// Refresh live system/hardware status readouts on `session_id` in-place
    /// without moving or closing the open ring window.
    pub fn refresh_live_status(&self, session_id: u64, live_status: LiveRingStatusSnapshot) {
        let mut state = self.state();
        self.expire_and_publish(&mut state);
        if let Ok(session) = state.active_session(session_id) {
            session.live_status = live_status;
            session.rebuild_slots(true);
            self.publish(&state);
        }
    }

    /// Subscribe to the latest ring state. Every close path republishes the state.
    pub fn subscribe(&self) -> watch::Receiver<RingObservation> {
        self.published.subscribe()
    }

    /// Serve one [`Agent::observe_action_ring`](openlogi_ipc::Agent::observe_action_ring).
    pub async fn observe(&self, since: Generation) -> RingObservation {
        let mut rx = self.published.subscribe();
        let changed = rx.wait_for(|observed| observed.generation != since);
        match tokio::time::timeout(OBSERVE_HOLD, changed).await {
            Ok(Ok(observed)) => observed.clone(),
            Ok(Err(_)) | Err(_) => self.published.borrow().clone(),
        }
    }

    /// Republish what the overlay should be showing.
    fn publish(&self, state: &State) {
        let showing = state.showing();
        if let Some(prefs) = self
            .scroll_preferences
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
        {
            prefs.set_ring_showing(showing);
        }
        let invocation = state
            .active
            .as_ref()
            .map(|session| session.invocation.clone());
        self.published.send_if_modified(|observed| {
            if observed.invocation == invocation {
                return false;
            }
            observed.invocation = invocation;
            observed.generation += 1;
            true
        });
    }

    /// Record a changed highlighted slot. Repeated hover reports are ignored so
    /// one stationary pointer cannot flood the HID++ haptic queue.
    pub fn hover(
        &self,
        session_id: u64,
        slot: ActionRingSlot,
    ) -> Result<Option<ActionRingHover>, ActionRingCommandError> {
        let mut state = self.state();
        self.expire_and_publish(&mut state);
        let session = state.active_session(session_id)?;
        if !session.entries.contains_key(&slot) {
            return Err(ActionRingCommandError::SlotEmpty);
        }
        session.last_active_at = Instant::now();
        if session.hovered == Some(slot) {
            return Ok(None);
        }
        session.hovered = Some(slot);
        Ok(Some(ActionRingHover {
            haptic_route: session.haptic_route.clone(),
        }))
    }

    /// Record that the pointer left every slot, so releasing the held trigger
    /// now cancels rather than choosing the slot it last passed over.
    pub fn unhover(&self, session_id: u64) -> Result<(), ActionRingCommandError> {
        let mut state = self.state();
        self.expire_and_publish(&mut state);
        let session = state.active_session(session_id)?;
        session.hovered = None;
        session.last_active_at = Instant::now();
        Ok(())
    }

    /// Auto-open a hovered sub-ring folder after its dwell timer elapses while
    /// the opening trigger button is still held down.
    pub fn dwell_sub_ring(
        &self,
        session_id: u64,
        slot: ActionRingSlot,
    ) -> Result<Option<ActionRingHover>, ActionRingCommandError> {
        let mut state = self.state();
        self.expire_and_publish(&mut state);
        let (nav_target, haptic_route) = {
            let session = state.active_session(session_id)?;
            if !session.trigger_held || session.hovered != Some(slot) {
                return Ok(None);
            }
            let Some(entry) = session.entries.get(&slot) else {
                return Err(ActionRingCommandError::SlotEmpty);
            };
            let target = match entry.action() {
                Action::OpenMainRing => RingNavTarget::Main,
                Action::OpenSubRing(sub_id) => RingNavTarget::Sub(sub_id.clone()),
                _ => return Ok(None),
            };
            (target, session.haptic_route.clone())
        };
        let switched = match nav_target {
            RingNavTarget::Main => state.active_session(session_id)?.return_to_main_ring(),
            RingNavTarget::Sub(sub_id) => state.active_session(session_id)?.push_sub_ring(&sub_id),
        };
        if !switched {
            return Ok(None);
        }
        self.publish(&state);
        Ok(Some(ActionRingHover { haptic_route }))
    }

    /// Step a 2-way analog adjustment attached to `slot` while keeping the ring open.
    pub fn adjust(
        &self,
        session_id: u64,
        slot: ActionRingSlot,
        steps: i32,
    ) -> Result<Option<ActionRingAdjustOutcome>, ActionRingCommandError> {
        let mut state = self.state();
        self.expire_and_publish(&mut state);
        let session = state.active_session(session_id)?;
        let Some(entry) = session.entries.get(&slot) else {
            return Err(ActionRingCommandError::SlotEmpty);
        };
        session.last_active_at = Instant::now();
        if steps == 0 {
            return Ok(None);
        }
        let Some(spec) = entry.adjust().cloned() else {
            return Ok(None);
        };
        Ok(Some(ActionRingAdjustOutcome {
            device_key: session.device_key.clone(),
            haptic_route: session.haptic_route.clone(),
            spec,
            steps: steps.clamp(-12, 12),
        }))
    }

    /// Step the currently hovered 2-way slot of an open Actions Ring session
    /// (used when rotating a `0x4600 Crown` while the ring overlay is open).
    pub fn adjust_hovered(&self, steps: i32) -> Option<(u64, ActionRingAdjustOutcome)> {
        if steps == 0 {
            return None;
        }
        let mut state = self.state();
        self.expire_and_publish(&mut state);
        let session = state.active.as_mut()?;
        let slot = session.hovered?;
        let entry = session.entries.get(&slot)?;
        let spec = entry.adjust().cloned()?;
        session.last_active_at = Instant::now();
        let session_id = session.invocation.session_id;
        Some((
            session_id,
            ActionRingAdjustOutcome {
                device_key: session.device_key.clone(),
                haptic_route: session.haptic_route.clone(),
                spec,
                steps: steps.clamp(-12, 12),
            },
        ))
    }

    /// Activate `slot` on `session_id` without forcing `keep_open`.
    pub fn activate(
        &self,
        session_id: u64,
        slot: ActionRingSlot,
    ) -> Result<Option<ActionRingActivation>, ActionRingCommandError> {
        self.activate_with_options(session_id, slot, false)
    }

    /// Activate `slot` on `session_id`, keeping the session alive when
    /// `force_keep_open` (`Shift+Click` / `Shift+Enter`) or `entry.keep_open()` is set.
    pub fn activate_with_options(
        &self,
        session_id: u64,
        slot: ActionRingSlot,
        force_keep_open: bool,
    ) -> Result<Option<ActionRingActivation>, ActionRingCommandError> {
        let mut state = self.state();
        self.expire_and_publish(&mut state);
        let (nav_action, stay_open) = {
            let session = state.active_session(session_id)?;
            let Some(entry) = session.entries.get(&slot) else {
                return Err(ActionRingCommandError::SlotEmpty);
            };
            match entry.action() {
                Action::OpenMainRing => (Some(RingNavTarget::Main), false),
                Action::OpenSubRing(sub_id) => (Some(RingNavTarget::Sub(sub_id.clone())), false),
                _ => (None, force_keep_open || entry.keep_open()),
            }
        };
        if let Some(nav) = nav_action {
            let switched = match nav {
                RingNavTarget::Main => state.active_session(session_id)?.return_to_main_ring(),
                RingNavTarget::Sub(sub_id) => {
                    state.active_session(session_id)?.push_sub_ring(&sub_id)
                }
            };
            if !switched {
                return Err(ActionRingCommandError::SlotEmpty);
            }
            self.publish(&state);
            return Ok(None);
        }
        if stay_open {
            let activation = state
                .active_session(session_id)?
                .kept_open_activation(slot)
                .ok_or(ActionRingCommandError::SlotEmpty)?;
            return Ok(Some(activation));
        }
        let Some(session) = state.active.take() else {
            return Err(ActionRingCommandError::SessionNotFound);
        };
        self.publish(&state);
        session
            .into_activation(slot)
            .map(Some)
            .ok_or(ActionRingCommandError::SlotEmpty)
    }

    /// The trigger that opened the showing ring was released.
    pub fn release(&self) -> ActionRingRelease {
        let mut state = self.state();
        self.expire_and_publish(&mut state);
        let Some(session) = state.active.as_mut().filter(|session| session.trigger_held) else {
            return ActionRingRelease::Kept;
        };
        session.trigger_held = false;
        match session.activation_mode {
            ActionRingActivationMode::ClickOnly => return ActionRingRelease::Kept,
            ActionRingActivationMode::ClickAndHold => {
                if session.press_started_at.elapsed() < session.hold_threshold {
                    return ActionRingRelease::Kept;
                }
            }
            ActionRingActivationMode::HoldOnly => {}
        }

        if let Some(slot) = session.hovered
            && let Some(entry) = session.entries.get(&slot)
        {
            match entry.action().clone() {
                Action::OpenMainRing => {
                    if session.return_to_main_ring() {
                        self.publish(&state);
                        return ActionRingRelease::Kept;
                    }
                    let dismissed = state.active.take();
                    self.publish(&state);
                    return dismissed.map_or(ActionRingRelease::Kept, |s| {
                        ActionRingRelease::Cancelled {
                            session_id: s.invocation.session_id,
                        }
                    });
                }
                Action::OpenSubRing(sub_id) => {
                    if session.push_sub_ring(&sub_id) {
                        self.publish(&state);
                        return ActionRingRelease::Kept;
                    }
                    let dismissed = state.active.take();
                    self.publish(&state);
                    return dismissed.map_or(ActionRingRelease::Kept, |s| {
                        ActionRingRelease::Cancelled {
                            session_id: s.invocation.session_id,
                        }
                    });
                }
                _ => {}
            }
        }
        let Some(session) = state.active.take() else {
            return ActionRingRelease::Kept;
        };
        self.publish(&state);
        let session_id = session.invocation.session_id;
        match session
            .hovered
            .and_then(|slot| session.into_activation(slot))
        {
            Some(activation) => ActionRingRelease::Activated {
                session_id,
                activation,
            },
            None => ActionRingRelease::Cancelled { session_id },
        }
    }

    /// Cancel one level of `session_id` if it is still active.
    ///
    /// When inside a nested sub-ring, pops one level back toward the root ring
    /// in-place and returns `false` (session stays open). At the root ring,
    /// closes the session completely and returns `true`.
    pub fn cancel(&self, session_id: u64) -> bool {
        let mut state = self.state();
        self.expire_and_publish(&mut state);
        let closed = if let Some(session) = state
            .active
            .as_mut()
            .filter(|session| session.invocation.session_id == session_id)
        {
            if session.pop_sub_ring() {
                false
            } else {
                state.active = None;
                true
            }
        } else {
            true
        };
        self.publish(&state);
        closed
    }

    /// Cancel any active Actions Ring session unconditionally (used by
    /// emergency panic reset, outside-click dismissal, and `Shift+Right-Click`).
    pub fn cancel_any(&self) {
        let mut state = self.state();
        if state.active.take().is_some() {
            self.publish(&state);
        }
    }

    fn expire_and_publish(&self, state: &mut State) {
        state.expire();
        self.publish(state);
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Convenience helper returning default behavior parameters when building test specs.
impl Default for ActionRingSessionSpec {
    fn default() -> Self {
        Self {
            device_key: None,
            haptic_route: None,
            layout: ActionRingLayout::default(),
            sub_rings: BTreeMap::new(),
            language: None,
            size: ActionRingSize::default(),
            activation_mode: ActionRingActivationMode::default(),
            hold_threshold: HOLD_TO_CHOOSE,
            folder_dwell_ms: DEFAULT_FOLDER_DWELL_MS,
            opacity_percent: DEFAULT_RING_OPACITY_PERCENT,
            timeout_seconds: DEFAULT_RING_TIMEOUT_SECONDS,
            show_number_badges: false,
            trigger_held: true,
            live_status: LiveRingStatusSnapshot::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openlogi_core::binding::{ActionRingConfig, RingAction, RingSlotAccent};

    fn spec() -> ActionRingSessionSpec {
        ActionRingSessionSpec {
            device_key: Some("mouse-a".to_string()),
            layout: ActionRingConfig::default().default,
            ..ActionRingSessionSpec::default()
        }
    }

    #[tokio::test]
    async fn an_overlay_that_has_seen_nothing_gets_the_showing_ring() {
        let manager = ActionRingManager::default();
        let expected = manager.begin(spec());
        let observed = manager.observe(0).await;
        assert_eq!(observed.invocation, Some(expected));
    }

    #[test]
    fn invocation_contains_presentation_but_not_execution_payloads() {
        let manager = ActionRingManager::default();
        let mut session_spec = spec();
        session_spec
            .layout
            .set_icon(ActionRingSlot::Top, Some(ActionRingIcon::Keyboard));
        session_spec
            .layout
            .set_adjust(ActionRingSlot::Top, Some(RingAdjustSpec::SystemVolume));
        session_spec.layout.set_keep_open(ActionRingSlot::Top, true);
        session_spec
            .layout
            .set_accent(ActionRingSlot::Top, Some(RingSlotAccent::Teal));
        session_spec.live_status.speaker_volume = Some((68, false));
        session_spec.language = Some("fr".to_string());
        session_spec.size = ActionRingSize::Large;
        let invocation = manager.begin(session_spec);
        assert_eq!(
            invocation.slots[&ActionRingSlot::Top],
            ActionRingPresentation {
                label: "Cut".to_string(),
                literal: false,
                icon: ActionRingIcon::Keyboard,
                custom_icon_path: None,
                is_sub_ring: false,
                adjust_label: Some("Volume".to_string()),
                status_value: Some("68%".to_string()),
                toggled_on: Some(true),
                keep_open: true,
                accent: Some(RingSlotAccent::Teal),
            }
        );
        assert_eq!(invocation.language.as_deref(), Some("fr"));
        assert_eq!(invocation.size, ActionRingSize::Large);
    }

    #[tokio::test]
    async fn second_trigger_press_dismisses_and_third_reopens() {
        let manager = ActionRingManager::default();

        assert_eq!(manager.dismiss_active(), None);
        let opened = manager.begin(spec());
        let showing = manager.observe(0).await;
        assert_eq!(showing.invocation, Some(opened.clone()));

        assert_eq!(manager.dismiss_active(), Some(opened.session_id));
        let dismissed = manager.observe(showing.generation).await;
        assert_eq!(dismissed.invocation, None);

        assert_eq!(manager.dismiss_active(), None);
        let reopened = manager.begin(spec());
        assert!(!reopened.slots.is_empty());

        manager.cancel(opened.session_id);
        assert_eq!(manager.dismiss_active(), Some(reopened.session_id));
    }

    #[test]
    fn custom_slot_labels_override_the_action_label() {
        let manager = ActionRingManager::default();
        let mut session_spec = spec();
        session_spec
            .layout
            .set_label(ActionRingSlot::Top, Some("Copy Invoice".to_string()));
        let invocation = manager.begin(session_spec);
        assert_eq!(invocation.slots[&ActionRingSlot::Top].label, "Copy Invoice");
        assert!(invocation.slots[&ActionRingSlot::Top].literal);
    }

    #[test]
    fn activation_consumes_the_session_unless_keep_open_is_set() {
        let manager = ActionRingManager::default();
        let mut session_spec = spec();
        session_spec
            .layout
            .set_keep_open(ActionRingSlot::Right, true);
        let invocation = manager.begin(session_spec);

        // `keep_open` slot runs and keeps the session open!
        let pinned = manager
            .activate(invocation.session_id, ActionRingSlot::Right)
            .expect("live session")
            .expect("pinned slot returns activation");
        assert!(pinned.kept_open);
        assert!(manager.is_showing());

        // `force_keep_open` (`Shift+Click`) also keeps an ordinary slot open!
        let forced = manager
            .activate_with_options(invocation.session_id, ActionRingSlot::Top, true)
            .expect("live session")
            .expect("forced keep-open returns activation");
        assert!(forced.kept_open);
        assert!(manager.is_showing());

        // Normal click on an ordinary slot closes the session.
        let closing = manager
            .activate(invocation.session_id, ActionRingSlot::Top)
            .expect("live session")
            .expect("ordinary slot closes and returns activation");
        assert!(!closing.kept_open);
        assert_eq!(closing.device_key.as_deref(), Some("mouse-a"));
        assert_eq!(closing.action, Action::Cut);
        assert!(matches!(
            manager.activate(invocation.session_id, ActionRingSlot::Top),
            Err(ActionRingCommandError::SessionNotFound)
        ));
    }

    #[test]
    fn repeated_hover_is_deduplicated() {
        let manager = ActionRingManager::default();
        let invocation = manager.begin(spec());
        assert!(
            manager
                .hover(invocation.session_id, ActionRingSlot::Top)
                .is_ok_and(|hover| hover.is_some())
        );
        assert_eq!(
            manager.hover(invocation.session_id, ActionRingSlot::Top),
            Ok(None)
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_click_on_the_trigger_leaves_the_ring_open() {
        let manager = ActionRingManager::default();
        let invocation = manager.begin(spec());
        manager
            .hover(invocation.session_id, ActionRingSlot::Right)
            .expect("the open session must take a hover");
        tokio::time::advance(HOLD_TO_CHOOSE.saturating_sub(Duration::from_millis(1))).await;

        assert!(matches!(manager.release(), ActionRingRelease::Kept));
        tokio::time::advance(HOLD_TO_CHOOSE).await;
        assert!(
            matches!(manager.release(), ActionRingRelease::Kept),
            "only the release of the press that opened the ring chooses"
        );
        assert!(manager.is_showing());
    }

    #[tokio::test(start_paused = true)]
    async fn click_only_and_hold_only_modes_honor_configured_behavior() {
        let manager = ActionRingManager::default();

        // ClickOnly never activates on button release even after a long hold.
        let mut click_only = spec();
        click_only.activation_mode = ActionRingActivationMode::ClickOnly;
        let inv = manager.begin(click_only);
        manager.hover(inv.session_id, ActionRingSlot::Top).unwrap();
        tokio::time::advance(Duration::from_secs(2)).await;
        assert!(matches!(manager.release(), ActionRingRelease::Kept));
        assert!(manager.is_showing());
        manager.dismiss_active();

        // HoldOnly activates immediately on release even after 10 ms.
        let mut hold_only = spec();
        hold_only.activation_mode = ActionRingActivationMode::HoldOnly;
        let inv = manager.begin(hold_only);
        manager.hover(inv.session_id, ActionRingSlot::Top).unwrap();
        tokio::time::advance(Duration::from_millis(10)).await;
        assert!(matches!(
            manager.release(),
            ActionRingRelease::Activated { activation, .. } if activation.action == Action::Cut
        ));
    }

    #[tokio::test(start_paused = true)]
    async fn releasing_a_held_trigger_runs_the_highlighted_slot() {
        let manager = ActionRingManager::default();
        let mut ring = manager.subscribe();
        let invocation = manager.begin(spec());
        ring.borrow_and_update();
        manager
            .hover(invocation.session_id, ActionRingSlot::Top)
            .expect("the open session must take a hover");
        tokio::time::advance(HOLD_TO_CHOOSE).await;
        // Hovering right before release must NOT reset `press_started_at`!
        manager
            .hover(invocation.session_id, ActionRingSlot::Right)
            .expect("the open session must take a hover");

        let ActionRingRelease::Activated {
            session_id,
            activation,
        } = manager.release()
        else {
            panic!("a held release over a slot must run it");
        };
        assert_eq!(session_id, invocation.session_id);
        assert_eq!(activation.action, Action::Paste, "the last slot hovered");
        assert_eq!(ring.borrow_and_update().invocation, None);
    }

    #[tokio::test(start_paused = true)]
    async fn releasing_a_held_trigger_over_no_slot_cancels() {
        let manager = ActionRingManager::default();
        let invocation = manager.begin(spec());
        manager
            .hover(invocation.session_id, ActionRingSlot::Top)
            .expect("the open session must take a hover");
        manager
            .unhover(invocation.session_id)
            .expect("the open session must take an unhover");
        tokio::time::advance(HOLD_TO_CHOOSE).await;

        assert!(matches!(
            manager.release(),
            ActionRingRelease::Cancelled { session_id } if session_id == invocation.session_id
        ));
        assert!(!manager.is_showing());
    }

    #[tokio::test]
    async fn cancellation_stops_the_ring_being_shown() {
        let manager = ActionRingManager::default();
        let invocation = manager.begin(spec());
        manager.cancel(invocation.session_id);
        assert_eq!(manager.observe(0).await.invocation, None);
    }

    #[test]
    fn is_showing_tracks_the_session_without_dismissing_it() {
        let manager = ActionRingManager::default();
        assert!(!manager.is_showing());
        let invocation = manager.begin(spec());
        assert!(manager.is_showing());
        assert!(manager.is_showing(), "asking must not dismiss the ring");
        manager.cancel(invocation.session_id);
        assert!(!manager.is_showing());
    }

    #[test]
    fn a_subscriber_hears_every_way_a_ring_closes() {
        let manager = ActionRingManager::default();
        let mut ring = manager.subscribe();
        let closes: [fn(&ActionRingManager, u64); 3] = [
            |manager, session| assert_eq!(manager.dismiss_active(), Some(session)),
            |manager, session| {
                manager
                    .activate(session, ActionRingSlot::Top)
                    .expect("the open session must be activatable");
            },
            |manager, session| {
                let _ = manager.cancel(session);
            },
        ];
        for close in closes {
            let invocation = manager.begin(spec());
            assert!(ring.has_changed().unwrap(), "opening must notify");
            ring.borrow_and_update();
            close(&manager, invocation.session_id);
            assert!(ring.has_changed().unwrap(), "closing must notify");
            assert_eq!(ring.borrow_and_update().invocation, None);
        }
    }

    #[test]
    fn replacement_invalidates_the_previous_session() {
        let manager = ActionRingManager::default();
        let first = manager.begin(spec());
        let second = manager.begin(spec());
        assert!(matches!(
            manager.activate(first.session_id, ActionRingSlot::Top),
            Err(ActionRingCommandError::SessionNotFound)
        ));
        manager
            .activate(second.session_id, ActionRingSlot::Top)
            .expect("the replacement session must still be activatable");
    }

    #[test]
    fn a_session_outlives_the_window_it_serves() {
        assert!(
            SESSION_LIFETIME > DISPLAY_LIFETIME,
            "a click on a still-visible ring must still find its session"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn expired_hover_publishes_the_closed_session() {
        let manager = ActionRingManager::default();
        let mut ring = manager.subscribe();
        let invocation = manager.begin(spec());
        ring.borrow_and_update();
        tokio::time::advance(SESSION_LIFETIME + Duration::from_secs(1)).await;

        assert_eq!(
            manager.hover(invocation.session_id, ActionRingSlot::Top),
            Err(ActionRingCommandError::SessionNotFound)
        );
        assert!(ring.has_changed().unwrap(), "expiration must notify");
        assert_eq!(ring.borrow_and_update().invocation, None);
    }

    #[tokio::test(start_paused = true)]
    async fn expired_activation_publishes_the_closed_session() {
        let manager = ActionRingManager::default();
        let mut ring = manager.subscribe();
        let invocation = manager.begin(spec());
        ring.borrow_and_update();
        tokio::time::advance(SESSION_LIFETIME + Duration::from_secs(1)).await;

        assert!(matches!(
            manager.activate(invocation.session_id, ActionRingSlot::Top),
            Err(ActionRingCommandError::SessionNotFound)
        ));
        assert!(ring.has_changed().unwrap(), "expiration must notify");
        assert_eq!(ring.borrow_and_update().invocation, None);
    }

    #[test]
    fn three_level_sub_ring_stack_pushes_dwells_and_pops_one_level_at_a_time() {
        let manager = ActionRingManager::default();
        let mut ring = manager.subscribe();
        let mut session_spec = spec();
        session_spec.layout.set_action(
            ActionRingSlot::Top,
            Some(RingAction::new(Action::OpenSubRing("Editing".to_string())).expect("valid")),
        );

        let mut editing = ActionRingLayout::empty();
        editing.set_action(
            ActionRingSlot::Right,
            Some(RingAction::new(Action::OpenSubRing("Audio".to_string())).expect("valid")),
        );
        let mut audio = ActionRingLayout::empty();
        audio.set_action(
            ActionRingSlot::Bottom,
            Some(RingAction::new(Action::OpenSubRing("Calls".to_string())).expect("valid")),
        );
        let mut calls = ActionRingLayout::empty();
        calls.set_action(
            ActionRingSlot::Left,
            Some(RingAction::new(Action::ToggleMicMute).expect("valid")),
        );

        session_spec
            .sub_rings
            .insert("Editing".to_string(), editing);
        session_spec.sub_rings.insert("Audio".to_string(), audio);
        session_spec.sub_rings.insert("Calls".to_string(), calls);

        let opened = manager.begin(session_spec);
        ring.borrow_and_update();

        // Dwell auto-opens level 1 ("Editing") while trigger is held and slot is hovered!
        manager
            .hover(opened.session_id, ActionRingSlot::Top)
            .unwrap();
        assert!(
            manager
                .dwell_sub_ring(opened.session_id, ActionRingSlot::Top)
                .unwrap()
                .is_some()
        );
        let lvl1 = ring.borrow_and_update().invocation.clone().unwrap();
        assert_eq!(lvl1.breadcrumb, vec!["Editing".to_string()]);

        // Click opens level 2 ("Audio") and level 3 ("Calls").
        assert!(
            manager
                .activate(opened.session_id, ActionRingSlot::Right)
                .unwrap()
                .is_none()
        );
        assert!(
            manager
                .activate(opened.session_id, ActionRingSlot::Bottom)
                .unwrap()
                .is_none()
        );
        let lvl3 = ring.borrow_and_update().invocation.clone().unwrap();
        assert_eq!(
            lvl3.breadcrumb,
            vec![
                "Editing".to_string(),
                "Audio".to_string(),
                "Calls".to_string()
            ]
        );

        // Cancel pops one level at a time: Calls -> Audio -> Editing -> Root -> Closed!
        assert!(!manager.cancel(opened.session_id));
        assert_eq!(
            ring.borrow_and_update()
                .invocation
                .as_ref()
                .unwrap()
                .breadcrumb,
            vec!["Editing".to_string(), "Audio".to_string()]
        );
        assert!(!manager.cancel(opened.session_id));
        assert_eq!(
            ring.borrow_and_update()
                .invocation
                .as_ref()
                .unwrap()
                .breadcrumb,
            vec!["Editing".to_string()]
        );
        assert!(!manager.cancel(opened.session_id));
        assert!(
            ring.borrow_and_update()
                .invocation
                .as_ref()
                .unwrap()
                .breadcrumb
                .is_empty()
        );
        assert!(manager.cancel(opened.session_id));
        assert_eq!(ring.borrow_and_update().invocation, None);
    }

    #[test]
    fn adjust_and_live_status_refresh_keep_session_open() {
        let manager = ActionRingManager::default();
        let mut ring = manager.subscribe();
        let mut session_spec = spec();
        session_spec
            .layout
            .set_adjust(ActionRingSlot::Top, Some(RingAdjustSpec::SystemVolume));
        let opened = manager.begin(session_spec);
        ring.borrow_and_update();

        let outcome = manager
            .adjust(opened.session_id, ActionRingSlot::Top, 25)
            .expect("valid slot")
            .expect("adjustable");
        assert_eq!(outcome.spec, RingAdjustSpec::SystemVolume);
        assert_eq!(outcome.steps, 12, "clamped to +12");
        assert!(manager.is_showing());

        let next_live = LiveRingStatusSnapshot {
            speaker_volume: Some((80, false)),
            ..Default::default()
        };
        manager.refresh_live_status(opened.session_id, next_live);
        let updated = ring.borrow_and_update().invocation.clone().unwrap();
        assert_eq!(
            updated.slots[&ActionRingSlot::Top].status_value.as_deref(),
            Some("80%")
        );
    }

    #[test]
    fn bidirectional_sub_ring_and_main_ring_interlinking_unwinds_cycles_and_returns_home() {
        let manager = ActionRingManager::default();
        let mut ring = manager.subscribe();
        let mut session_spec = spec();
        session_spec.layout.set_action(
            ActionRingSlot::Top,
            Some(RingAction::new(Action::OpenSubRing("Media".to_string())).expect("valid")),
        );

        let mut media = ActionRingLayout::empty();
        media.set_action(
            ActionRingSlot::Right,
            Some(RingAction::new(Action::OpenSubRing("Editing".to_string())).expect("valid")),
        );
        media.set_action(
            ActionRingSlot::Bottom,
            Some(RingAction::new(Action::OpenMainRing).expect("valid")),
        );

        let mut editing = ActionRingLayout::empty();
        editing.set_action(
            ActionRingSlot::Left,
            Some(RingAction::new(Action::OpenSubRing("Media".to_string())).expect("valid")),
        );
        editing.set_action(
            ActionRingSlot::Bottom,
            Some(RingAction::new(Action::OpenMainRing).expect("valid")),
        );

        session_spec.sub_rings.insert("Media".to_string(), media);
        session_spec
            .sub_rings
            .insert("Editing".to_string(), editing);

        let opened = manager.begin(session_spec);
        ring.borrow_and_update();

        // Main -> Media -> Editing -> Media unwinds cleanly back to `["Media"]`!
        assert!(
            manager
                .activate(opened.session_id, ActionRingSlot::Top)
                .unwrap()
                .is_none()
        );
        assert!(
            manager
                .activate(opened.session_id, ActionRingSlot::Right)
                .unwrap()
                .is_none()
        );
        assert_eq!(
            ring.borrow_and_update()
                .invocation
                .as_ref()
                .unwrap()
                .breadcrumb,
            vec!["Media".to_string(), "Editing".to_string()]
        );
        assert!(
            manager
                .activate(opened.session_id, ActionRingSlot::Left)
                .unwrap()
                .is_none()
        );
        assert_eq!(
            ring.borrow_and_update()
                .invocation
                .as_ref()
                .unwrap()
                .breadcrumb,
            vec!["Media".to_string()]
        );

        // Media -> Editing -> OpenMainRing returns directly to root Main Ring!
        assert!(
            manager
                .activate(opened.session_id, ActionRingSlot::Right)
                .unwrap()
                .is_none()
        );
        assert!(
            manager
                .activate(opened.session_id, ActionRingSlot::Bottom)
                .unwrap()
                .is_none()
        );
        assert!(
            ring.borrow_and_update()
                .invocation
                .as_ref()
                .unwrap()
                .breadcrumb
                .is_empty()
        );
        assert!(manager.is_showing());
    }
}
