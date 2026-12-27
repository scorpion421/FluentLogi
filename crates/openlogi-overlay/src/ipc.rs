//! The overlay's IPC client: connecting to the agent, receiving ring
//! invocations, and reporting what the user does with them.
//!
//! Reporting is not fire-and-forget. A hover that never lands leaves the ring
//! showing the wrong slot, and a dropped activation loses the user's click
//! outright - so terminal commands retry until the session's own deadline. A
//! newer command for the same ring supersedes a stalled one rather than
//! queueing behind it, which is what keeps the ring responsive when the agent
//! is briefly slow.

use std::{
    future::Future,
    pin::Pin,
    time::{Duration, Instant},
};

use openlogi_core::action_ring::DISPLAY_LIFETIME;
use openlogi_core::binding::ActionRingSlot;
use openlogi_ipc::client::{self, ConnectError, Observer, Stamped};
use openlogi_ipc::{
    ActionRingInvocation, AgentClient, BacklightObservation, ClientKind, CrownHudObservation,
    DpiScrubObservation, DpiScrubUnit, FlowEdgeFlashObservation, LockKeyObservation,
    NoticeObservation, Observed, RingObservation, SmoothScrollObservation, StatusToastObservation,
    TrayFlyoutInvocation, TrayFlyoutObservation,
};
use succession::Standing;
use tarpc::context;
use tokio::sync::mpsc;
use tracing::{debug, info, warn};

use crate::session::allegiance;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OverlayCommand {
    /// The pointer moved onto `slot`, or off every slot when `None`.
    Hover {
        session_id: u64,
        slot: Option<ActionRingSlot>,
    },
    Activate {
        session_id: u64,
        slot: ActionRingSlot,
        force_keep_open: bool,
    },
    /// Step a 2-way analog adjuster slot by `steps` without closing the ring.
    Adjust {
        session_id: u64,
        slot: ActionRingSlot,
        steps: i32,
    },
    /// Auto-open `slot`'s sub-ring after dwelling while the trigger is held.
    DwellSubRing {
        session_id: u64,
        slot: ActionRingSlot,
    },
    Cancel {
        session_id: u64,
    },
    /// Dismiss the entire ring session unconditionally from any folder depth.
    DismissAll {
        session_id: u64,
    },
    /// The user selected a leaf action inside the Windows 11 Fluent 2 tray flyout.
    TrayActivate {
        session_id: u64,
        action_id: u32,
    },
    /// The Windows 11 Fluent 2 tray flyout closed without activating an action.
    TrayDismiss {
        session_id: u64,
    },
}

impl OverlayCommand {
    pub(crate) const fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Activate {
                force_keep_open: false,
                ..
            } | Self::Cancel { .. }
                | Self::DismissAll { .. }
                | Self::TrayActivate { .. }
                | Self::TrayDismiss { .. }
        )
    }
}

/// What the view holds to talk to the agent.
pub(crate) struct Handle {
    /// The ring the agent says should be showing, each time that changes.
    /// `None` is no ring - including a dismissal, which is why there is no
    /// separate "close" message to recognise.
    pub(crate) invocations: mpsc::UnboundedReceiver<Option<ActionRingInvocation>>,
    /// Transient keyboard-backlight indicator state.
    pub(crate) backlights: mpsc::UnboundedReceiver<BacklightObservation>,
    /// The notices the agent says should be showing, each time that changes.
    /// An empty list is no notice, which is also how the last one ends.
    pub(crate) notices: mpsc::UnboundedReceiver<NoticeObservation>,
    /// The lock-key change the agent says should be showing, each time that
    /// changes. `None` is no indicator, which is also how one ends.
    pub(crate) lock_keys: mpsc::UnboundedReceiver<LockKeyObservation>,
    /// The transient smooth-scrolling toggle indicator.
    pub(crate) smooth_scrolls: mpsc::UnboundedReceiver<SmoothScrollObservation>,
    /// Unified transient status toasts (built-in events and custom rules).
    pub(crate) status_toasts: mpsc::UnboundedReceiver<StatusToastObservation>,
    /// Interactive hold-and-move DPI scrub slider overlay state.
    pub(crate) dpi_scrubs: mpsc::UnboundedReceiver<DpiScrubObservation>,
    /// `0x4600 Crown` capacitive touch preview HUD state.
    pub(crate) crown_huds: mpsc::UnboundedReceiver<CrownHudObservation>,
    /// Transient Flow screen-edge handoff highlight state.
    pub(crate) flow_edge_flashes: mpsc::UnboundedReceiver<FlowEdgeFlashObservation>,
    /// The Windows 11 Fluent 2 tray flyout popup (`None` closes it).
    pub(crate) tray_flyouts: mpsc::UnboundedReceiver<Option<TrayFlyoutInvocation>>,
    /// Where the view reports hover, activation, and cancellation.
    pub(crate) commands: mpsc::UnboundedSender<OverlayCommand>,
}

/// Spawn the IPC client thread. Returns immediately; the thread connects (and
/// reconnects) on its own.
pub(crate) fn spawn() -> Handle {
    let (invocation_tx, invocations) = mpsc::unbounded_channel();
    let (backlight_tx, backlights) = mpsc::unbounded_channel();
    let (notice_tx, notices) = mpsc::unbounded_channel();
    let (lock_key_tx, lock_keys) = mpsc::unbounded_channel();
    let (smooth_scroll_tx, smooth_scrolls) = mpsc::unbounded_channel();
    let (status_toast_tx, status_toasts) = mpsc::unbounded_channel();
    let (dpi_scrub_tx, dpi_scrubs) = mpsc::unbounded_channel();
    let (crown_hud_tx, crown_huds) = mpsc::unbounded_channel();
    let (flow_edge_flash_tx, flow_edge_flashes) = mpsc::unbounded_channel();
    let (tray_flyout_tx, tray_flyouts) = mpsc::unbounded_channel();
    let (commands, mut command_rx) = mpsc::unbounded_channel();
    let started = openlogi_core::worker::spawn("openlogi-overlay-ipc", move |runtime| {
        runtime.block_on(async {
            tokio::join!(
                observe(connect, RING, |ring| invocation_tx
                    .send(ring.invocation)
                    .is_ok()),
                observe(connect, BACKLIGHT, |observed| backlight_tx
                    .send(observed)
                    .is_ok()),
                observe(connect, NOTICES, |observed| notice_tx
                    .send(observed)
                    .is_ok()),
                observe(connect, LOCK_KEYS, |observed| lock_key_tx
                    .send(observed)
                    .is_ok()),
                observe(connect, SMOOTH_SCROLL, |observed| smooth_scroll_tx
                    .send(observed)
                    .is_ok()),
                observe(connect, STATUS_TOAST, |observed| status_toast_tx
                    .send(observed)
                    .is_ok()),
                observe(connect, DPI_SCRUB, |observed| dpi_scrub_tx
                    .send(observed)
                    .is_ok()),
                observe(connect, CROWN_HUD, |observed| crown_hud_tx
                    .send(observed)
                    .is_ok()),
                observe(connect, FLOW_EDGE_FLASH, |observed| flow_edge_flash_tx
                    .send(observed.value)
                    .is_ok()),
                observe(connect, TRAY_FLYOUT, |observed| tray_flyout_tx
                    .send(observed.invocation)
                    .is_ok()),
                send_commands(&mut command_rx)
            );
        });
    });
    if let Err(error) = started {
        warn!(%error, "overlay IPC client thread could not start");
    }
    Handle {
        invocations,
        backlights,
        notices,
        lock_keys,
        smooth_scrolls,
        status_toasts,
        dpi_scrubs,
        crown_huds,
        flow_edge_flashes,
        tray_flyouts,
        commands,
    }
}

/// One of the agent's observed cells, as the overlay follows it.
struct Cell<T: Stamped> {
    /// Start observing it over a fresh connection.
    open: fn(AgentClient) -> Observer<T>,
    /// What to call it in the log.
    what: &'static str,
    /// What to show once the agent is gone, for a cell whose agent also ends
    /// what it shows: the agent's timer went with it, so nothing else would
    /// ever end what is on screen.
    lost: Option<fn() -> T>,
}

/// The Actions Ring. It needs no `lost` value: the overlay owns how long a
/// ring shows ([`DISPLAY_LIFETIME`]).
const RING: Cell<RingObservation> = Cell {
    open: Observer::action_ring,
    what: "Actions Ring state",
    lost: None,
};

/// The keyboard-backlight indicator, which the agent hides when its time is
/// up.
const BACKLIGHT: Cell<BacklightObservation> = Cell {
    open: Observer::backlight,
    what: "backlight",
    lost: Some(backlight_lost),
};

/// The notices, which the agent ends when their time is up.
const NOTICES: Cell<NoticeObservation> = Cell {
    open: Observer::notices,
    what: "notice",
    lost: Some(no_notices),
};

/// The lock-key indicator, which the agent hides when its time is up.
const LOCK_KEYS: Cell<LockKeyObservation> = Cell {
    open: Observer::lock_keys,
    what: "lock-key",
    lost: Some(no_lock_key),
};

/// The smooth-scrolling toggle indicator, which the agent hides when its time is up.
const SMOOTH_SCROLL: Cell<SmoothScrollObservation> = Cell {
    open: Observer::smooth_scroll,
    what: "smooth-scroll",
    lost: Some(no_smooth_scroll),
};

/// Unified transient status toasts, which the agent hides when their timer elapses.
const STATUS_TOAST: Cell<StatusToastObservation> = Cell {
    open: Observer::status_toast,
    what: "status-toast",
    lost: Some(no_status_toast),
};

/// Interactive hold-and-move DPI slider overlay, hidden when its timer elapses or agent disconnects.
const DPI_SCRUB: Cell<DpiScrubObservation> = Cell {
    open: Observer::dpi_scrub,
    what: "dpi-scrub",
    lost: Some(no_dpi_scrub),
};

/// `0x4600 Crown` capacitive touch preview HUD, hidden when its timer elapses or agent disconnects.
const CROWN_HUD: Cell<CrownHudObservation> = Cell {
    open: Observer::crown_hud,
    what: "crown-hud",
    lost: Some(no_crown_hud),
};

/// Transient Flow screen-edge highlight, dismissed if the agent disconnects.
const FLOW_EDGE_FLASH: Cell<Observed<FlowEdgeFlashObservation>> = Cell {
    open: Observer::flow_edge_flash,
    what: "flow-edge-flash",
    lost: Some(no_flow_edge_flash),
};

/// Windows 11 Fluent 2 tray flyout popup, closed automatically if the agent disconnects.
const TRAY_FLYOUT: Cell<TrayFlyoutObservation> = Cell {
    open: Observer::tray_flyout,
    what: "tray-flyout",
    lost: Some(no_tray_flyout),
};

/// The observation that closes the indicator when the agent that was driving
/// it is gone. The generation is meaningless to the window, which only reads
/// `visible`.
const fn backlight_lost() -> BacklightObservation {
    BacklightObservation {
        generation: 0,
        current_level: 0,
        levels: 0,
        visible: false,
        inhibit_reason: None,
        language: None,
    }
}

/// The observation that clears the notices of an agent that is gone. The
/// window reads only the list.
const fn no_notices() -> NoticeObservation {
    NoticeObservation {
        generation: 0,
        notices: Vec::new(),
        language: None,
    }
}

/// The observation that closes the lock-key indicator of an agent that is
/// gone. The window reads only `shown`.
const fn no_lock_key() -> LockKeyObservation {
    LockKeyObservation {
        generation: 0,
        shown: None,
        language: None,
    }
}

const fn no_smooth_scroll() -> SmoothScrollObservation {
    SmoothScrollObservation {
        generation: 0,
        shown: None,
        language: None,
    }
}

const fn no_status_toast() -> StatusToastObservation {
    StatusToastObservation {
        generation: 0,
        shown: None,
        language: None,
    }
}

const fn no_dpi_scrub() -> DpiScrubObservation {
    DpiScrubObservation {
        generation: 0,
        shown: None,
        language: None,
        unit: DpiScrubUnit::Dpi,
    }
}

const fn no_crown_hud() -> CrownHudObservation {
    CrownHudObservation {
        generation: 0,
        shown: None,
        language: None,
    }
}

const fn no_flow_edge_flash() -> Observed<FlowEdgeFlashObservation> {
    Observed::new(0, FlowEdgeFlashObservation { flash: None })
}

const fn no_tray_flyout() -> TrayFlyoutObservation {
    TrayFlyoutObservation {
        generation: 0,
        invocation: None,
    }
}

async fn connect() -> Option<AgentClient> {
    // Declaring as an overlay is part of the handshake: an overlay
    // reconnecting on its own is an orphan of a previous run and must not wake
    // a dormant agent - an armed agent spawns its own overlay.
    let client = match client::connect_as(ClientKind::Overlay).await {
        Ok(client) => client,
        // A mismatch in either direction is not transient - this binary is
        // from a superseded install, and the agent will start the overlay
        // that matches it as soon as this one releases the role.
        Err(ConnectError::Skew(skew)) => stand_down(&skew.to_string()),
        Err(_) => return None,
    };
    let identity = client.identity(context::current()).await.ok()?;
    if let Standing::Superseded(because) = allegiance().observe(identity) {
        stand_down(&because.to_string());
    }
    Some(client)
}

/// Exit, releasing the overlay role.
///
/// Staying alive is worse than useless in every case that reaches here. A
/// superseded helper cannot serve a ring it can no longer be asked about, and
/// its claim on the role is exactly what stops the agent's supervisor from
/// starting the one that can; an orphaned helper has no agent to serve at all.
#[expect(
    clippy::exit,
    reason = "the IPC tasks run off the GPUI main thread and cannot return a status to `main`, which is parked in the application run loop; releasing the role by exiting is the point"
)]
pub(crate) fn stand_down(because: &str) -> ! {
    info!("{because} - exiting and releasing the Actions Ring overlay role");
    std::process::exit(0)
}

/// How long to keep reaching for an agent before giving up and exiting.
///
/// Nothing else bounds this process's life. The agent starts it detached and
/// never kills it - the menu-bar Quit is a `process::exit`, which runs no
/// destructors - and every other exit path here needs a *replacement* agent to
/// answer. So an agent that stops for good leaves its helper reconnecting
/// forever; one was found still at it three days on. Giving up costs almost
/// nothing: the helper only exists to keep process-start latency off the first
/// ring press, which is worth exactly zero while no agent is running, and the
/// supervisor starts a fresh one within its restart backoff once an agent is
/// back.
const GIVE_UP_AFTER: Duration = Duration::from_mins(1);

/// How long to wait between attempts to reach an agent.
const RETRY_PERIOD: Duration = Duration::from_secs(1);

/// The connection that carries one observed cell: its phase, and the state
/// meaningful within each phase.
///
/// A successful connection owns its [`Observer`], and with it the generation
/// cursor; a reconnect episode owns its give-up clock. Transitioning between
/// them resets the fact from the previous phase by construction.
enum ObservationLink<T: Stamped> {
    Reconnecting { unreachable_since: Option<Instant> },
    Observing(Observer<T>),
}

impl<T: Stamped> Default for ObservationLink<T> {
    fn default() -> Self {
        Self::Reconnecting {
            unreachable_since: None,
        }
    }
}

impl<T: Stamped> ObservationLink<T> {
    fn connected(&mut self, observer: Observer<T>) {
        *self = Self::Observing(observer);
    }

    fn connect_failed(&mut self, now: Instant) -> bool {
        let Self::Reconnecting { unreachable_since } = self else {
            return false;
        };
        let armed = *unreachable_since.get_or_insert(now);
        now.duration_since(armed) >= GIVE_UP_AFTER
    }

    fn disconnected(&mut self) {
        *self = Self::Reconnecting {
            unreachable_since: None,
        };
    }
}

/// Follow one of the agent's observed cells for as long as this process runs,
/// handing each new value to `deliver` until it reports that nobody is
/// listening any more. A lost connection hands over the cell's `lost` value
/// first, if it has one.
///
/// Every cell runs one of these. Each keeps its own connection and give-up
/// clock, so they reach the same verdict about an agent that has gone, and a
/// failure on one does not interrupt the others. `connect` is [`connect`] in
/// production.
async fn observe<T: Stamped, C: Future<Output = Option<AgentClient>>>(
    mut connect: impl FnMut() -> C,
    cell: Cell<T>,
    mut deliver: impl FnMut(T) -> bool,
) {
    let mut link = ObservationLink::<T>::default();
    loop {
        if matches!(&link, ObservationLink::Reconnecting { .. }) {
            if let Some(client) = connect().await {
                // Generation 0 says "I have seen nothing", so the first
                // answer is whatever is showing right now. A replacement
                // agent numbers its own generations, so every connection
                // starts there independently.
                link.connected((cell.open)(client));
            } else {
                if link.connect_failed(Instant::now()) {
                    stand_down(&format!("no agent has answered for {GIVE_UP_AFTER:?}"));
                }
                tokio::time::sleep(RETRY_PERIOD).await;
                continue;
            }
        }
        let ObservationLink::Observing(observer) = &mut link else {
            continue;
        };
        match observer.next().await {
            // The hold elapsing with nothing new, or a stale reply: still
            // alive, nothing to show.
            Ok(None) => {}
            Ok(Some(latest)) => {
                if !deliver(latest) {
                    return;
                }
            }
            Err(error) => {
                debug!(?error, "{} channel disconnected", cell.what);
                link.disconnected();
                if let Some(lost) = cell.lost
                    && !deliver(lost())
                {
                    return;
                }
            }
        }
    }
}

/// Fold a newly-produced command into the one still waiting to be sent.
///
/// A hover is dropped once its own session has already been activated or
/// cancelled - the buzz would be for a ring that is closing. It must be the
/// *same* session though: rings open back to back, and the view only emits a
/// hover when the hovered slot changes, so swallowing the new ring's first
/// hover loses it for as long as the pointer stays where it is.
fn coalesce_command(current: OverlayCommand, next: OverlayCommand) -> OverlayCommand {
    match (next, current) {
        (
            OverlayCommand::Adjust {
                session_id: s_next,
                slot: slot_next,
                steps: n_next,
            },
            OverlayCommand::Adjust {
                session_id: s_curr,
                slot: slot_curr,
                steps: n_curr,
            },
        ) if s_next == s_curr && slot_next == slot_curr => OverlayCommand::Adjust {
            session_id: s_curr,
            slot: slot_curr,
            steps: n_curr.saturating_add(n_next),
        },
        (
            OverlayCommand::Hover { session_id, .. }
            | OverlayCommand::DwellSubRing { session_id, .. },
            OverlayCommand::Activate {
                session_id: closing,
                force_keep_open: false,
                ..
            }
            | OverlayCommand::Cancel {
                session_id: closing,
            }
            | OverlayCommand::DismissAll {
                session_id: closing,
            },
        )
        | (
            OverlayCommand::TrayDismiss { session_id },
            OverlayCommand::TrayActivate {
                session_id: closing,
                ..
            },
        ) if session_id == closing => current,
        _ => next,
    }
}

type CommandFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

async fn send_command(client: &AgentClient, command: OverlayCommand) -> bool {
    let ctx = context::current();
    match command {
        OverlayCommand::Hover {
            session_id,
            slot: Some(slot),
        } => client
            .action_ring_hover(ctx, session_id, slot)
            .await
            .is_ok(),
        OverlayCommand::Hover {
            session_id,
            slot: None,
        } => client.action_ring_unhover(ctx, session_id).await.is_ok(),
        OverlayCommand::Activate {
            session_id,
            slot,
            force_keep_open: false,
        } => client
            .action_ring_activate(ctx, session_id, slot)
            .await
            .is_ok(),
        OverlayCommand::Activate {
            session_id,
            slot,
            force_keep_open: true,
        } => client
            .action_ring_activate_with_options(ctx, session_id, slot, true)
            .await
            .is_ok(),
        OverlayCommand::Adjust {
            session_id,
            slot,
            steps,
        } => {
            if steps == 0 {
                true
            } else {
                client
                    .action_ring_adjust(ctx, session_id, slot, steps)
                    .await
                    .is_ok()
            }
        }
        OverlayCommand::DwellSubRing { session_id, slot } => client
            .action_ring_dwell_sub_ring(ctx, session_id, slot)
            .await
            .is_ok(),
        OverlayCommand::Cancel { session_id } => {
            client.action_ring_cancel(ctx, session_id).await.is_ok()
        }
        OverlayCommand::DismissAll { .. } => client.action_ring_dismiss(ctx).await.is_ok(),
        OverlayCommand::TrayActivate {
            session_id,
            action_id,
        } => client
            .tray_flyout_activate(ctx, session_id, action_id)
            .await
            .is_ok(),
        OverlayCommand::TrayDismiss { session_id } => {
            client.tray_flyout_dismiss(ctx, session_id).await.is_ok()
        }
    }
}

async fn send_commands(rx: &mut mpsc::UnboundedReceiver<OverlayCommand>) {
    send_commands_with(
        rx,
        || Box::pin(connect()),
        |client, command| Box::pin(send_command(client, command)),
    )
    .await;
}

async fn send_commands_with<C>(
    rx: &mut mpsc::UnboundedReceiver<OverlayCommand>,
    mut connect_client: impl FnMut() -> CommandFuture<'static, Option<C>>,
    mut send: impl for<'a> FnMut(&'a C, OverlayCommand) -> CommandFuture<'a, bool>,
) {
    let mut client = None;
    while let Some(mut command) = rx.recv().await {
        while let Ok(next) = rx.try_recv() {
            command = coalesce_command(command, next);
        }
        let mut deadline = command_deadline(command);
        loop {
            while let Ok(next) = rx.try_recv() {
                (command, deadline) = merge_pending(command, deadline, next);
            }
            if client.is_none() {
                match await_command_attempt(rx, command, deadline, connect_client()).await {
                    CommandAttempt::Completed(connected) => client = connected,
                    CommandAttempt::Superseded(next, next_deadline) => {
                        command = next;
                        deadline = next_deadline;
                        continue;
                    }
                    CommandAttempt::Expired => break,
                    CommandAttempt::Closed => return,
                }
            }
            let Some(active) = client.as_ref() else {
                let Some((next, next_deadline)) = wait_for_retry(rx, command, deadline).await
                else {
                    break;
                };
                command = next;
                deadline = next_deadline;
                continue;
            };
            match await_command_attempt(rx, command, deadline, send(active, command)).await {
                CommandAttempt::Completed(false) => client = None,
                CommandAttempt::Superseded(next, next_deadline) => {
                    command = next;
                    deadline = next_deadline;
                    continue;
                }
                CommandAttempt::Completed(true) | CommandAttempt::Expired => break,
                CommandAttempt::Closed => return,
            }
            let Some((next, next_deadline)) = wait_for_retry(rx, command, deadline).await else {
                break;
            };
            command = next;
            deadline = next_deadline;
        }
    }
}

#[derive(Debug)]
enum CommandAttempt<T> {
    Completed(T),
    Superseded(OverlayCommand, Option<Instant>),
    Expired,
    Closed,
}

async fn await_command_attempt<T>(
    rx: &mut mpsc::UnboundedReceiver<OverlayCommand>,
    command: OverlayCommand,
    deadline: Option<Instant>,
    attempt: impl Future<Output = T>,
) -> CommandAttempt<T> {
    tokio::pin!(attempt);
    loop {
        tokio::select! {
            result = &mut attempt => return CommandAttempt::Completed(result),
            next = rx.recv() => {
                let Some(next) = next else {
                    return CommandAttempt::Closed;
                };
                let mut pending = merge_pending(command, deadline, next);
                while let Ok(next) = rx.try_recv() {
                    pending = merge_pending(pending.0, pending.1, next);
                }
                if pending.0 != command {
                    return CommandAttempt::Superseded(pending.0, pending.1);
                }
            }
            () = deadline_elapsed(deadline) => return CommandAttempt::Expired,
        }
    }
}

async fn deadline_elapsed(deadline: Option<Instant>) {
    if let Some(deadline) = deadline {
        tokio::time::sleep_until(deadline.into()).await;
    } else {
        std::future::pending::<()>().await;
    }
}

fn command_deadline(command: OverlayCommand) -> Option<Instant> {
    command
        .is_terminal()
        .then(|| Instant::now() + DISPLAY_LIFETIME)
}

fn merge_pending(
    command: OverlayCommand,
    deadline: Option<Instant>,
    next: OverlayCommand,
) -> (OverlayCommand, Option<Instant>) {
    let pending = coalesce_command(command, next);
    let deadline = if pending == command {
        deadline
    } else {
        command_deadline(pending)
    };
    (pending, deadline)
}

async fn wait_for_retry(
    rx: &mut mpsc::UnboundedReceiver<OverlayCommand>,
    command: OverlayCommand,
    deadline: Option<Instant>,
) -> Option<(OverlayCommand, Option<Instant>)> {
    if !retry_before(deadline) {
        return None;
    }
    tokio::select! {
        () = tokio::time::sleep(Duration::from_millis(100)) => Some((command, deadline)),
        next = rx.recv() => {
            let mut pending = merge_pending(command, deadline, next?);
            while let Ok(next) = rx.try_recv() {
                pending = merge_pending(pending.0, pending.1, next);
            }
            Some(pending)
        }
    }
}

fn retry_before(deadline: Option<Instant>) -> bool {
    deadline.is_some_and(|deadline| Instant::now() < deadline)
}

#[cfg(test)]
mod tests;
