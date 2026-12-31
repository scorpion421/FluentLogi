//! Flow's pointer thread: the one place that reads and moves the cursor.
//!
//! The OS hook callback must never wait, so it only marks the pointer as
//! moved and wakes this thread through a [`PointerWaker`]. The thread then
//! reads one pointer state per wake, feeds the edge detector, and reports each
//! crossing to the Flow runtime without waiting for it. The hook reports
//! motion before the desktop applies it, so the thread reads once more
//! [`MOTION_SETTLE`] after the last motion. A cursor resting on an edge sends
//! no motion, so the thread also wakes itself when a pending dwell is due.
//! Every
//! [`GEOMETRY_REFRESH`] it reads the display layout again and replaces the
//! edges only when the layout changed. It also places the cursor when a
//! handoff arrives, so one thread reads and moves the cursor in one coordinate
//! space.
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, TryRecvError};
use std::thread::{self, JoinHandle, Thread};
use std::time::{Duration, Instant};

use openlogi_flow::generated as proto;
use openlogi_hook::{
    DesktopPoint as HookPoint, DisplayBounds, PointerProbe, PointerState, WarpError,
};
use tokio::sync::mpsc as async_mpsc;
use tracing::{debug, warn};

use super::edge::{
    ArmedSides, DesktopPoint, DisplayRect, EdgeCrossing, EdgeDetector, EdgeDetectorParams,
    EdgeSide, ExposedEdges,
};

/// How often the thread reads the display layout again.
pub(crate) const GEOMETRY_REFRESH: Duration = Duration::from_secs(2);
/// How long after the last motion the thread reads the pointer once more.
/// The hook reports motion before the desktop applies it, and on Linux before
/// it sends the movement back through uinput, so the read a motion wakes can
/// see the old position. This read sees where the cursor stopped.
const MOTION_SETTLE: Duration = Duration::from_millis(50);
/// Minimum inset inside the display where an arriving cursor lands.
const ENTRY_INSET: f64 = 2.0;
/// Maximum velocity-projected arrival inset inside the target display.
const MAX_VELOCITY_ENTRY_INSET: f64 = 48.0;
/// Lookahead horizon (seconds) for velocity-projected entry placement.
const VELOCITY_PROJECTION_SECS: f64 = 0.012;
/// Adaptive user-mode UIPI cursor polling cadence when an elevated Administrator
/// window owns focus (`WH_MOUSE_LL` receives no motion callbacks under UIPI) or
/// when the pointer is within [`UIPI_APPROACH_BAND_PX`] of an armed edge.
const UIPI_ACTIVE_POLL: Duration = Duration::from_millis(16);
/// Background foreground-elevation check cadence while sides are armed.
const UIPI_WATCH_POLL: Duration = Duration::from_millis(250);
/// Pre-arming distance band (pixels) for smooth UIPI edge tracking.
const UIPI_APPROACH_BAND_PX: f64 = 64.0;
/// Deliberate edge hold duration required when dragging across an edge without `Ctrl`,
/// preventing accidental scrollbar drags on the right edge from triggering handoff.
const DRAG_DROP_DWELL: Duration = Duration::from_millis(650);

/// What the pointer thread watches for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "PointerSettings mirrors the active Flow edge-guard switches"
)]
pub(crate) struct PointerSettings {
    /// The sides with a peer beyond them. [`ArmedSides::NONE`] stops detection.
    pub(crate) sides: ArmedSides,
    /// Whether Control must be held for a crossing.
    pub(crate) require_modifier: bool,
    /// Corner deadzone in pixels (`0` disables corner blocking).
    pub(crate) corner_deadzone_px: u16,
    /// Suppress ordinary pointer handoff while a mouse button is held down.
    pub(crate) block_while_dragging: bool,
    /// Allow crossing while holding a mouse button as a Cross-Border Drag & Drop handoff.
    pub(crate) drag_drop_enabled: bool,
    /// Suppress crossings when an exclusive/borderless fullscreen window or built-in RDP/VM app owns focus.
    pub(crate) fullscreen_suppression: bool,
    /// User-configured executable basenames that suppress crossings while focused.
    pub(crate) excluded_apps: Vec<String>,
}

enum Command {
    Configure(PointerSettings),
    Place(proto::EntryPoint),
    CenterLocal,
    Stop,
}

/// The pointer operations the thread needs. [`PointerProbe`] provides them
/// outside tests.
pub(crate) trait Pointer {
    /// Read the cursor and the held modifiers.
    fn state(&mut self) -> Option<PointerState>;
    /// Read the active displays.
    fn displays(&mut self) -> Vec<DisplayBounds>;
    /// Move the cursor.
    fn warp(&mut self, to: HookPoint) -> Result<(), WarpError>;
}

impl Pointer for PointerProbe {
    fn state(&mut self) -> Option<PointerState> {
        Self::state(self)
    }

    fn displays(&mut self) -> Vec<DisplayBounds> {
        Self::displays(self)
    }

    fn warp(&mut self, to: HookPoint) -> Result<(), WarpError> {
        Self::warp(self, to)
    }
}

/// Wakes the pointer thread after cursor motion. It never blocks, so the OS
/// hook callback may call it.
#[derive(Clone, Debug)]
pub(crate) struct PointerWaker {
    moved: Arc<AtomicBool>,
    thread: Thread,
}

impl PointerWaker {
    /// Record that the cursor moved.
    pub(crate) fn moved(&self) {
        // Only the first motion since the last sample needs to wake the
        // thread; later ones fold into the same sample.
        if !self.moved.swap(true, Ordering::AcqRel) {
            self.thread.unpark();
        }
    }
}

/// The running pointer thread. Dropping the handle asks the thread to stop
/// without waiting for it; [`Self::stop`] also waits.
pub(crate) struct PointerThread {
    commands: mpsc::Sender<Command>,
    waker: PointerWaker,
    displays: Arc<std::sync::RwLock<Vec<DisplayBounds>>>,
    last_drag_from_explorer: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl PointerThread {
    /// Start the thread on this session's pointer. Crossings go to
    /// `crossings`; one that does not fit is dropped.
    pub(crate) fn spawn(crossings: async_mpsc::Sender<EdgeCrossing>) -> std::io::Result<Self> {
        Self::spawn_with(PointerProbe::connect, crossings)
    }

    /// Start the thread on this session's pointer, or with `probe` off on
    /// no pointer at all, as in a session that has no probe. Such a thread
    /// exits at once and drops `crossings`.
    pub(crate) fn start(
        probe: bool,
        crossings: async_mpsc::Sender<EdgeCrossing>,
    ) -> std::io::Result<Self> {
        if probe {
            Self::spawn(crossings)
        } else {
            Self::spawn_with(|| None::<PointerProbe>, crossings)
        }
    }

    /// Start the thread on the pointer `connect` opens on the new thread.
    fn spawn_with<P, F>(
        connect: F,
        crossings: async_mpsc::Sender<EdgeCrossing>,
    ) -> std::io::Result<Self>
    where
        P: Pointer,
        F: FnOnce() -> Option<P> + Send + 'static,
    {
        let (commands, receiver) = mpsc::channel();
        let moved = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&moved);
        let displays = Arc::new(std::sync::RwLock::new(Vec::new()));
        let displays_writer = Arc::clone(&displays);
        let last_drag_from_explorer = Arc::new(AtomicBool::new(false));
        let drag_explorer_writer = Arc::clone(&last_drag_from_explorer);
        let join = thread::Builder::new()
            .name("openlogi-flow-pointer".to_owned())
            .spawn(move || {
                let Some(pointer) = connect() else {
                    warn!("Flow cannot read the pointer in this session; edge handoff is off");
                    return;
                };
                run(
                    pointer,
                    &receiver,
                    &flag,
                    &crossings,
                    &displays_writer,
                    &drag_explorer_writer,
                );
            })?;
        let waker = PointerWaker {
            moved,
            thread: join.thread().clone(),
        };
        Ok(Self {
            commands,
            waker,
            displays,
            last_drag_from_explorer,
            join: Some(join),
        })
    }

    /// The waker the OS hook callback calls on motion.
    pub(crate) fn waker(&self) -> PointerWaker {
        self.waker.clone()
    }

    /// Replace what the thread watches for.
    pub(crate) fn configure(&self, settings: PointerSettings) {
        self.send(Command::Configure(settings));
    }

    /// Place the cursor at a handoff's entry point.
    pub(crate) fn place(&self, entry: proto::EntryPoint) {
        self.send(Command::Place(entry));
    }

    /// Move the cursor safely back to the center of this computer's primary
    /// display (invoked on `Ctrl+Alt+Home` local `KVM` emergency recall).
    pub(crate) fn center_local(&self) {
        self.send(Command::CenterLocal);
    }

    /// Latest multi-monitor display bounds observed by the pointer thread.
    pub(crate) fn displays(&self) -> Vec<DisplayBounds> {
        self.displays
            .read()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }

    /// Atomically consume whether the latest drag crossing originated from
    /// Windows Explorer (`explorer.exe`).
    pub(crate) fn take_last_drag_from_explorer(&self) -> bool {
        self.last_drag_from_explorer.swap(false, Ordering::AcqRel)
    }

    /// Stop the thread and wait for it. Blocks for at most one pointer query.
    pub(crate) fn stop(mut self) {
        self.send(Command::Stop);
        if let Some(join) = self.join.take()
            && join.join().is_err()
        {
            warn!("Flow pointer thread panicked");
        }
    }

    fn send(&self, command: Command) {
        // A thread that could not open the pointer has exited; its commands
        // have nowhere to go.
        let _ = self.commands.send(command);
        self.waker.thread.unpark();
    }
}

impl Drop for PointerThread {
    fn drop(&mut self) {
        if self.join.is_some() {
            self.send(Command::Stop);
        }
    }
}

fn run<P: Pointer>(
    pointer: P,
    commands: &mpsc::Receiver<Command>,
    moved: &AtomicBool,
    crossings: &async_mpsc::Sender<EdgeCrossing>,
    shared_displays: &std::sync::RwLock<Vec<DisplayBounds>>,
    last_drag_from_explorer: &AtomicBool,
) {
    let epoch = Instant::now();
    let mut state = PointerLoop::new(pointer, Duration::ZERO);
    if let Ok(mut guard) = shared_displays.write() {
        (*guard).clone_from(&state.last_displays);
    }
    let mut settle_at = None;
    loop {
        loop {
            match commands.try_recv() {
                Ok(Command::Configure(settings)) => state.configure(settings),
                Ok(Command::Place(entry)) => state.place(&entry),
                Ok(Command::CenterLocal) => state.center_local(),
                Ok(Command::Stop) | Err(TryRecvError::Disconnected) => return,
                Err(TryRecvError::Empty) => break,
            }
        }
        let now = epoch.elapsed();
        if state.refresh_displays(now)
            && let Ok(mut guard) = shared_displays.write()
        {
            (*guard).clone_from(&state.last_displays);
        }
        let motion = moved.swap(false, Ordering::AcqRel);
        let settled = settle_at.is_some_and(|due| due <= now);
        // Each motion pushes the follow-up read back, so a burst of motion
        // ends with one read after the desktop has caught up.
        if motion {
            settle_at = Some(now + MOTION_SETTLE);
        } else if settled {
            settle_at = None;
        }
        // A cursor resting on an edge sends no motion, so a due dwell is
        // sampled without one.
        let dwell_due = state.dwell_deadline().is_some_and(|due| due <= now);
        let uipi_due = state.uipi_deadline().is_some_and(|due| due <= now);
        if (motion || settled || dwell_due || uipi_due)
            && let Some(crossing) = state.sample(now)
        {
            if crossing.drag_active {
                last_drag_from_explorer.store(state.last_drag_from_explorer, Ordering::Release);
            } else {
                last_drag_from_explorer.store(false, Ordering::Release);
            }
            if crossings.try_send(crossing).is_err() {
                debug!("the Flow runtime is busy; dropped an edge crossing");
            }
        }
        // A wake that lands between the swap and the park leaves a token, so
        // the park returns at once.
        let wake_at = [state.dwell_deadline(), state.uipi_deadline(), settle_at]
            .into_iter()
            .flatten()
            .fold(state.next_refresh(), Duration::min);
        thread::park_timeout(wake_at.saturating_sub(epoch.elapsed()));
    }
}

/// The pointer thread's state between wakes. Time is a duration from the
/// thread's own epoch, passed in so tests control it.
struct PointerLoop<P> {
    pointer: P,
    params: EdgeDetectorParams,
    settings: PointerSettings,
    last_displays: Vec<DisplayBounds>,
    edges: ExposedEdges,
    detector: EdgeDetector,
    gate_open: bool,
    drag_started_at: Option<Duration>,
    last_drag_from_explorer: bool,
    uipi_fast_poll: bool,
    last_sample_at: Duration,
    next_refresh: Duration,
}

impl<P: Pointer> PointerLoop<P> {
    fn new(mut pointer: P, now: Duration) -> Self {
        let last_displays = pointer.displays();
        let edges = exposed_edges(&last_displays);
        let params = EdgeDetectorParams::default();
        Self {
            detector: EdgeDetector::new(edges.clone(), ArmedSides::NONE, params),
            pointer,
            params,
            settings: PointerSettings::default(),
            last_displays,
            edges,
            gate_open: true,
            drag_started_at: None,
            last_drag_from_explorer: false,
            uipi_fast_poll: false,
            last_sample_at: now,
            next_refresh: now + GEOMETRY_REFRESH,
        }
    }

    fn configure(&mut self, settings: PointerSettings) {
        if settings.sides != self.settings.sides
            || settings.corner_deadzone_px != self.settings.corner_deadzone_px
        {
            let mut detector = EdgeDetector::new(self.edges.clone(), settings.sides, self.params);
            detector.set_corner_deadzone(f64::from(settings.corner_deadzone_px));
            self.detector = detector;
        }
        self.drag_started_at = None;
        self.settings = settings;
    }

    const fn next_refresh(&self) -> Duration {
        self.next_refresh
    }

    /// Adaptive user-mode UIPI poll deadline when sides are armed: 16 ms while an
    /// elevated window owns focus or the cursor sits near an armed edge, 250 ms
    /// lightweight elevation watch otherwise, and `None` when no sides are armed.
    fn uipi_deadline(&self) -> Option<Duration> {
        if self.settings.sides == ArmedSides::NONE {
            return None;
        }
        let interval = if self.uipi_fast_poll {
            UIPI_ACTIVE_POLL
        } else {
            UIPI_WATCH_POLL
        };
        Some(self.last_sample_at + interval)
    }

    /// When the detector's contact in progress is next due a sample.
    fn dwell_deadline(&self) -> Option<Duration> {
        let detector_dwell = self.detector.dwell_deadline();
        let drag_dwell = self
            .drag_started_at
            .map(|started| started + DRAG_DROP_DWELL);
        match (detector_dwell, drag_dwell) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        }
    }

    /// Read the display layout again when the refresh is due.
    #[cfg(test)]
    fn refresh(&mut self, now: Duration) {
        let _ = self.refresh_displays(now);
    }

    fn refresh_displays(&mut self, now: Duration) -> bool {
        if now < self.next_refresh {
            return false;
        }
        self.next_refresh = now + GEOMETRY_REFRESH;
        let displays = self.pointer.displays();
        let edges = exposed_edges(&displays);
        // No displays means the window system did not answer; keep the last
        // layout rather than stop detection.
        if edges.segments().is_empty() {
            return false;
        }
        let displays_changed = displays != self.last_displays;
        self.last_displays = displays;
        if edges != self.edges {
            self.edges = edges;
            self.detector.set_edges(self.edges.clone());
        }
        displays_changed
    }

    /// Read the pointer once and feed the detector.
    fn sample(&mut self, now: Duration) -> Option<EdgeCrossing> {
        self.last_sample_at = now;
        if self.settings.sides == ArmedSides::NONE {
            self.uipi_fast_poll = false;
            return None;
        }
        let Some(state) = self.pointer.state() else {
            self.uipi_fast_poll = false;
            self.drag_started_at = None;
            self.detector.set_edges(self.edges.clone());
            return None;
        };
        let point = DesktopPoint {
            x: state.position.x,
            y: state.position.y,
        };
        self.uipi_fast_poll = state.foreground_elevated
            || self
                .detector
                .is_within_armed_distance(point, UIPI_APPROACH_BAND_PX);

        let app_suppressed = self.is_foreground_suppressed(&state);
        let modifier_ok = !self.settings.require_modifier || state.modifiers.control;
        let drag_blocked = state.mouse_button_down
            && self.settings.block_while_dragging
            && !self.settings.drag_drop_enabled;
        let open = modifier_ok && !app_suppressed && !drag_blocked;
        let was_open = std::mem::replace(&mut self.gate_open, open);
        if !open {
            self.drag_started_at = None;
            if was_open {
                self.detector.set_edges(self.edges.clone());
            }
            return None;
        }

        if state.mouse_button_down && self.settings.drag_drop_enabled {
            let near_edge = self.detector.is_within_armed_distance(point, 2.0);
            if !near_edge {
                self.drag_started_at = None;
                let _ = self.detector.update(point, now);
                return None;
            }
            let started = *self.drag_started_at.get_or_insert(now);
            let deliberate =
                state.modifiers.control || now.saturating_sub(started) >= DRAG_DROP_DWELL;
            if !deliberate {
                return None;
            }
            self.drag_started_at = None;
            let from_explorer = state
                .foreground_exe
                .as_deref()
                .is_some_and(|exe| exe.eq_ignore_ascii_case("explorer.exe"));
            return self.detector.update(point, now).map(|mut crossing| {
                crossing.drag_active = true;
                self.last_drag_from_explorer = from_explorer;
                crossing
            });
        }

        self.drag_started_at = None;
        self.last_drag_from_explorer = false;
        self.detector.update(point, now)
    }

    fn is_foreground_suppressed(&self, state: &PointerState) -> bool {
        if self.settings.fullscreen_suppression && state.foreground_fullscreen {
            return true;
        }
        let Some(exe) = state.foreground_exe.as_deref() else {
            return false;
        };
        if self.settings.fullscreen_suppression
            && openlogi_core::config::DEFAULT_EXCLUDED_APPS
                .iter()
                .any(|builtin| builtin.eq_ignore_ascii_case(exe))
        {
            return true;
        }
        self.settings
            .excluded_apps
            .iter()
            .any(|custom| custom.trim().eq_ignore_ascii_case(exe))
    }

    /// Move the cursor to a handoff's entry point.
    fn place(&mut self, entry: &proto::EntryPoint) {
        let Some(target) = entry_position(&self.edges, entry) else {
            warn!("no exposed display edge for the Flow entry point; the cursor stays");
            return;
        };
        match self.pointer.warp(HookPoint {
            x: target.x,
            y: target.y,
        }) {
            // The jump is not motion: start the next approach from here.
            Ok(()) => self.detector.set_edges(self.edges.clone()),
            Err(error) => warn!(%error, "Flow could not place the cursor"),
        }
    }

    fn center_local(&mut self) {
        let Some(display) = self.last_displays.first() else {
            return;
        };
        let cx = display.x + display.width * 0.5;
        let cy = display.y + display.height * 0.5;
        if self.pointer.warp(HookPoint { x: cx, y: cy }).is_ok() {
            self.detector.set_edges(self.edges.clone());
        }
    }
}

fn exposed_edges(displays: &[DisplayBounds]) -> ExposedEdges {
    let rects: Vec<_> = displays
        .iter()
        .filter_map(|display| DisplayRect::new(display.x, display.y, display.width, display.height))
        .collect();
    ExposedEdges::from_displays(&rects)
}

/// Where an entry point lands on this host's exposed edges.
///
/// `t` is mapped with the detector's rule: a proportion of the side's
/// cumulative exposed length, in [`ExposedEdges::for_side`] order. The point
/// lands [`ENTRY_INSET`] inside the display and at least as far from either
/// end of its segment, so it touches no edge: at a corner, the neighboring
/// edge could otherwise start a dwell toward another peer.
fn entry_position(edges: &ExposedEdges, entry: &proto::EntryPoint) -> Option<DesktopPoint> {
    let side = match entry.side.as_known()? {
        proto::Side::Left => EdgeSide::Left,
        proto::Side::Right => EdgeSide::Right,
        proto::Side::Top => EdgeSide::Top,
        proto::Side::Bottom => EdgeSide::Bottom,
        proto::Side::Unspecified => return None,
    };
    if !entry.t.is_finite() {
        return None;
    }
    let segments: Vec<_> = edges.for_side(side).copied().collect();
    let total: f64 = segments
        .iter()
        .map(|segment| segment.end() - segment.start())
        .sum();
    if total <= 0.0 {
        return None;
    }
    let mut remaining = entry.t.clamp(0.0, 1.0) * total;
    let mut chosen = *segments.last()?;
    let mut offset = chosen.end() - chosen.start();
    for segment in &segments {
        let length = segment.end() - segment.start();
        if remaining <= length {
            chosen = *segment;
            offset = remaining;
            break;
        }
        remaining -= length;
    }
    let along = if chosen.end() - chosen.start() > 2.0 * ENTRY_INSET {
        (chosen.start() + offset).clamp(chosen.start() + ENTRY_INSET, chosen.end() - ENTRY_INSET)
    } else {
        f64::midpoint(chosen.start(), chosen.end())
    };
    let projected_inset = entry
        .velocity
        .as_option()
        .map(|vel| vel.x)
        .filter(|speed| speed.is_finite() && *speed > 0.0)
        .map_or(ENTRY_INSET, |norm_speed| {
            let extra = norm_speed * total * VELOCITY_PROJECTION_SECS;
            (ENTRY_INSET + extra).clamp(ENTRY_INSET, MAX_VELOCITY_ENTRY_INSET)
        });
    let across = match side {
        EdgeSide::Left | EdgeSide::Top => chosen.coordinate() + projected_inset,
        EdgeSide::Right | EdgeSide::Bottom => chosen.coordinate() - projected_inset,
    };
    Some(match side {
        EdgeSide::Left | EdgeSide::Right => DesktopPoint {
            x: across,
            y: along,
        },
        EdgeSide::Top | EdgeSide::Bottom => DesktopPoint {
            x: along,
            y: across,
        },
    })
}

#[cfg(test)]
mod tests;
