//! Background watcher reconciling volatile HID++ 1.0 notification capture
//! sessions (`0x00 ENABLE_REPORTS` and `0x01 ENABLE_INDIVIDUAL_FEATURES`) for
//! legacy Unifying/Nano mice, trackballs, and keyboards.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, PoisonError, RwLock, Weak};

use openlogi_core::binding::{Action, Binding, ButtonId, Cid, default_binding};
use openlogi_hid::{
    DeviceRoute, Hidpp10ButtonEvent, Hidpp10CaptureWanted, run_hidpp10_capture_session,
};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tracing::debug;

use super::retry::RETRY_DELAY;
use super::shutdown::{ManagerCompletion, WatcherHandle};
use crate::hardware::DeviceAccess;
use crate::receiver_access::{ReceiverAccess, ReceiverRequestState, SessionReceiverLease};
use crate::runtime::hook::SharedHookMaps;
use crate::runtime::{ActionDispatcher, HidppSessionId};

/// OS-hook buttons diverted when HID++ 1.0 extra mouse button capture is armed.
const HIDPP10_DIVERTED_OS_HOOK_BUTTONS: [ButtonId; 3] = [
    ButtonId::MiddleClick,
    ButtonId::Back,
    ButtonId::Forward,
];

/// Desired live HID++ 1.0 notification capture state for one online enabled device route.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hidpp10Spec {
    /// Device configuration key in `config.toml`.
    pub config_key: String,
    /// Active HID++ route reaching the device.
    pub route: DeviceRoute,
    /// Which HID++ 1.0 notification categories (`extra_mouse_buttons`, `f_keys`) to divert.
    pub wanted: Hidpp10CaptureWanted,
    /// Effective per-button/key bindings (with active per-app overrides applied).
    pub bindings: BTreeMap<ButtonId, Binding>,
    /// Secondary `MX-Shift` / `G-Shift` bindings active while any device holds `GShift`.
    pub shift_bindings: BTreeMap<ButtonId, Binding>,
}

/// Read-only coalescing publication of active HID++ 1.0 capture specs.
pub type SharedHidpp10Specs = watch::Receiver<Arc<Vec<Hidpp10Spec>>>;

#[derive(Clone, Debug)]
struct Hidpp10DispatchTable {
    bindings: BTreeMap<ButtonId, Binding>,
    shift_bindings: BTreeMap<ButtonId, Binding>,
}

struct ActiveHidpp10Task {
    config_key: String,
    wanted: Hidpp10CaptureWanted,
    table: Arc<RwLock<Hidpp10DispatchTable>>,
    shutdown_tx: watch::Sender<bool>,
    join: JoinHandle<()>,
}

/// Map a 16-bit HID++ 1.0 extra mouse button bitmask (`1 << bit`) to a [`ButtonId`].
#[must_use]
pub const fn map_hidpp10_mouse_button(mask: u16) -> Option<ButtonId> {
    match mask {
        0x0001 => Some(ButtonId::LeftClick),
        0x0002 => Some(ButtonId::RightClick),
        0x0004 => Some(ButtonId::MiddleClick),
        0x0008 => Some(ButtonId::Back),
        0x0010 => Some(ButtonId::Forward),
        0x0020 => Some(ButtonId::WheelTiltLeft),
        0x0040 => Some(ButtonId::WheelTiltRight),
        0x0080 | 0x0200 => Some(ButtonId::DpiToggle),
        0x0100 | 0x0400 => Some(ButtonId::GestureButton),
        _ => None,
    }
}

/// Map a HID++ 1.0 `0x04` F-key / hotkey notification bit index (`0..32`) to its
/// 1-based Logitech control [`ButtonId`].
#[must_use]
pub fn map_hidpp10_fkey_bit(bit: u8) -> ButtonId {
    ButtonId::Control(Cid::new(u16::from(bit) + 1))
}

/// Resolve the active [`Binding`] for `button` against `bindings` and `shift_bindings`.
#[must_use]
fn resolve_hidpp10_binding<'a>(
    bindings: &'a BTreeMap<ButtonId, Binding>,
    shift_bindings: &'a BTreeMap<ButtonId, Binding>,
    button: ButtonId,
    shifted: bool,
) -> Option<&'a Binding> {
    if shifted && let Some(shift) = shift_bindings.get(&button) {
        return Some(shift);
    }
    bindings.get(&button)
}

/// Whether `bindings` or `shift_bindings` assign a non-default action to an
/// extra mouse button that HID++ 1.0 register `0x00`/`0x01` can divert.
#[must_use]
pub fn wants_hidpp10_extra_mouse_buttons(
    bindings: &BTreeMap<ButtonId, Binding>,
    shift_bindings: &BTreeMap<ButtonId, Binding>,
    capture_mouse_events: bool,
) -> bool {
    const CANDIDATES: [ButtonId; 7] = [
        ButtonId::MiddleClick,
        ButtonId::Back,
        ButtonId::Forward,
        ButtonId::WheelTiltLeft,
        ButtonId::WheelTiltRight,
        ButtonId::DpiToggle,
        ButtonId::GestureButton,
    ];
    CANDIDATES.into_iter().any(|button| {
        if !capture_mouse_events && button.is_os_hook_button() {
            return false;
        }
        if shift_bindings.contains_key(&button) {
            return true;
        }
        bindings.get(&button).is_some_and(|binding| {
            if matches!(binding, Binding::LongPress(_) | Binding::WheelHold(_)) {
                return true;
            }
            let action = binding.click_action();
            if button == ButtonId::GestureButton {
                action != Action::None
            } else {
                action != default_binding(button)
            }
        })
    })
}

/// Whether `bindings` or `shift_bindings` assign any keyboard control / F-key.
#[must_use]
pub fn wants_hidpp10_f_keys(
    bindings: &BTreeMap<ButtonId, Binding>,
    shift_bindings: &BTreeMap<ButtonId, Binding>,
) -> bool {
    bindings
        .keys()
        .chain(shift_bindings.keys())
        .any(|button| matches!(button, ButtonId::Control(_)))
}

/// Spawn the background HID++ 1.0 notification capture manager.
#[must_use]
pub fn spawn(
    specs: &SharedHidpp10Specs,
    access: DeviceAccess,
    dispatcher: ActionDispatcher,
    hook_maps: SharedHookMaps,
) -> WatcherHandle {
    let specs = specs.clone();
    let receiver_requests = access.receiver_access.subscribe_requests();
    WatcherHandle::spawn("openlogi-hidpp10-watcher", move |shutdown| {
        manage(
            specs,
            access,
            receiver_requests,
            dispatcher,
            hook_maps,
            shutdown,
        )
    })
}

fn acquire_session_lease(
    receiver_access: &ReceiverAccess,
    lease: &mut Weak<SessionReceiverLease>,
) -> Option<Arc<SessionReceiverLease>> {
    if let Some(existing) = lease.upgrade() {
        return Some(existing);
    }
    let fresh = Arc::new(receiver_access.try_acquire_for_session()?);
    *lease = Arc::downgrade(&fresh);
    Some(fresh)
}

async fn manage(
    mut specs_rx: SharedHidpp10Specs,
    access: DeviceAccess,
    mut receiver_requests: watch::Receiver<ReceiverRequestState>,
    dispatcher: ActionDispatcher,
    hook_maps: SharedHookMaps,
    mut shutdown: oneshot::Receiver<()>,
) -> ManagerCompletion {
    let mut active: HashMap<DeviceRoute, ActiveHidpp10Task> = HashMap::new();
    let mut lease = Weak::new();
    let mut tick = tokio::time::interval(RETRY_DELAY);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    loop {
        tokio::select! {
            _ = &mut shutdown => {
                break;
            }
            _ = specs_rx.changed() => {}
            _ = receiver_requests.changed() => {}
            _ = tick.tick() => {}
        }

        if !access.device_io.allows_io() {
            continue;
        }

        let exclusive = receiver_requests.borrow().any();
        let current_specs: Arc<Vec<Hidpp10Spec>> = if exclusive {
            Arc::new(Vec::new())
        } else {
            specs_rx.borrow_and_update().clone()
        };

        let mut stale_routes = Vec::new();
        for (route, task) in &active {
            let matching = current_specs.iter().find(|s| {
                s.route == *route
                    && !s.wanted.is_empty()
                    && s.wanted == task.wanted
                    && s.config_key == task.config_key
            });
            if matching.is_none() || task.join.is_finished() {
                stale_routes.push(route.clone());
            }
        }
        for route in stale_routes {
            if let Some(task) = active.remove(&route) {
                let _ = task.shutdown_tx.send(true);
                let _ = task.join.await;
            }
        }

        for spec in current_specs.iter() {
            if spec.wanted.is_empty() {
                continue;
            }
            if let Some(existing) = active.get(&spec.route) {
                let mut guard = existing
                    .table
                    .write()
                    .unwrap_or_else(PoisonError::into_inner);
                guard.bindings.clone_from(&spec.bindings);
                guard.shift_bindings.clone_from(&spec.shift_bindings);
                continue;
            }
            let Some(shared) = access.registry.lookup(&spec.route) else {
                continue;
            };
            let Some(session_lease) = acquire_session_lease(&access.receiver_access, &mut lease)
            else {
                continue;
            };
            let task = spawn_hidpp10_task(
                spec,
                shared,
                session_lease,
                dispatcher.clone(),
                Arc::clone(&hook_maps),
            );
            active.insert(spec.route.clone(), task);
        }
    }

    for (_, task) in active.drain() {
        let _ = task.shutdown_tx.send(true);
        let _ = task.join.await;
    }
    ManagerCompletion::Graceful
}

fn spawn_hidpp10_task(
    spec: &Hidpp10Spec,
    shared: openlogi_hid::SharedChannel,
    session_lease: Arc<SessionReceiverLease>,
    dispatcher: ActionDispatcher,
    hook_maps: SharedHookMaps,
) -> ActiveHidpp10Task {
    let table = Arc::new(RwLock::new(Hidpp10DispatchTable {
        bindings: spec.bindings.clone(),
        shift_bindings: spec.shift_bindings.clone(),
    }));
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let (ev_tx, ev_rx) = mpsc::unbounded_channel::<Hidpp10ButtonEvent>();
    let session_id = HidppSessionId::new(&spec.config_key);
    let route = spec.route.clone();
    let wanted = spec.wanted;
    let table_task = Arc::clone(&table);

    let join = tokio::spawn(async move {
        let _lease = session_lease;
        if wanted.extra_mouse_buttons
            && let Ok(mut maps) = hook_maps.write()
        {
            for button in HIDPP10_DIVERTED_OS_HOOK_BUTTONS {
                maps.diverted_buttons.record(&session_id, &route, button);
            }
        }
        let forwarder = tokio::spawn(forward_hidpp10_events(
            session_id.clone(),
            ev_rx,
            table_task,
            dispatcher.clone(),
            Arc::clone(&hook_maps),
        ));
        run_hidpp10_capture_session(shared, wanted, ev_tx, shutdown_rx).await;
        let _ = forwarder.await;

        dispatcher.cancel_hidpp_session(&session_id);
        crate::runtime::global_shift().cancel_session(&session_id);
        if let Ok(mut maps) = hook_maps.write() {
            maps.diverted_buttons.release(&session_id);
            maps.shift_held.remove(session_id.device_key());
        }
    });

    ActiveHidpp10Task {
        config_key: spec.config_key.clone(),
        wanted: spec.wanted,
        table,
        shutdown_tx,
        join,
    }
}

async fn forward_hidpp10_events(
    session: HidppSessionId,
    mut rx: mpsc::UnboundedReceiver<Hidpp10ButtonEvent>,
    table: Arc<RwLock<Hidpp10DispatchTable>>,
    dispatcher: ActionDispatcher,
    hook_maps: SharedHookMaps,
) {
    let mut held_shifts: HashSet<ButtonId> = HashSet::new();
    while let Some(event) = rx.recv().await {
        let (button, pressed) = match event {
            Hidpp10ButtonEvent::MouseButtonPressed(mask) => {
                let Some(btn) = map_hidpp10_mouse_button(mask) else {
                    debug!(mask = format_args!("{mask:#06x}"), "unmapped HID++ 1.0 mouse button mask");
                    continue;
                };
                (btn, true)
            }
            Hidpp10ButtonEvent::MouseButtonReleased(mask) => {
                let Some(btn) = map_hidpp10_mouse_button(mask) else {
                    continue;
                };
                (btn, false)
            }
            Hidpp10ButtonEvent::FKeyPressed(bit) => (map_hidpp10_fkey_bit(bit), true),
            Hidpp10ButtonEvent::FKeyReleased(bit) => (map_hidpp10_fkey_bit(bit), false),
        };

        if pressed {
            let shifted = !held_shifts.is_empty() || crate::runtime::global_shift().is_active();
            let resolved = {
                let guard = table.read().unwrap_or_else(PoisonError::into_inner);
                if guard.bindings.get(&button).is_some_and(Binding::is_gshift) {
                    Some(Binding::Single(Action::GShift))
                } else {
                    resolve_hidpp10_binding(&guard.bindings, &guard.shift_bindings, button, shifted)
                        .cloned()
                }
            };
            if resolved.as_ref().is_some_and(Binding::is_gshift) {
                held_shifts.insert(button);
                crate::runtime::global_shift().press(&session, button);
                if let Ok(mut maps) = hook_maps.write() {
                    maps.shift_held.insert(session.device_key().to_owned());
                }
                continue;
            }
            let _ = dispatcher.try_hidpp_button_down(&session, button, resolved.as_ref(), None);
        } else {
            let local = held_shifts.remove(&button);
            let global = crate::runtime::global_shift().release(&session, button);
            if local || global {
                if held_shifts.is_empty()
                    && let Ok(mut maps) = hook_maps.write()
                {
                    maps.shift_held.remove(session.device_key());
                }
                continue;
            }
            dispatcher.try_hidpp_button_up(&session, button);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_hidpp10_mouse_button_masks_and_fkey_bits() {
        assert_eq!(map_hidpp10_mouse_button(0x0004), Some(ButtonId::MiddleClick));
        assert_eq!(map_hidpp10_mouse_button(0x0008), Some(ButtonId::Back));
        assert_eq!(map_hidpp10_mouse_button(0x0010), Some(ButtonId::Forward));
        assert_eq!(
            map_hidpp10_mouse_button(0x0020),
            Some(ButtonId::WheelTiltLeft)
        );
        assert_eq!(
            map_hidpp10_mouse_button(0x0040),
            Some(ButtonId::WheelTiltRight)
        );
        assert_eq!(map_hidpp10_mouse_button(0x0080), Some(ButtonId::DpiToggle));
        assert_eq!(
            map_hidpp10_mouse_button(0x0100),
            Some(ButtonId::GestureButton)
        );
        assert_eq!(
            map_hidpp10_fkey_bit(0),
            ButtonId::Control(Cid::new(0x0001))
        );
        assert_eq!(
            map_hidpp10_fkey_bit(2),
            ButtonId::Control(Cid::new(0x0003))
        );
        assert_eq!(
            map_hidpp10_fkey_bit(9),
            ButtonId::Control(Cid::new(0x000a))
        );
    }

    #[test]
    fn detects_wanted_extra_mouse_buttons_and_fkeys_and_resolves_shift_layer() {
        let mut bindings = BTreeMap::new();
        let mut shift_bindings = BTreeMap::new();
        bindings.insert(ButtonId::Back, Binding::Single(Action::MouseBack));
        assert!(!wants_hidpp10_extra_mouse_buttons(
            &bindings,
            &shift_bindings,
            true
        ));
        assert!(!wants_hidpp10_f_keys(&bindings, &shift_bindings));

        shift_bindings.insert(ButtonId::Back, Binding::Single(Action::Copy));
        assert!(wants_hidpp10_extra_mouse_buttons(
            &bindings,
            &shift_bindings,
            true
        ));
        assert!(
            !wants_hidpp10_extra_mouse_buttons(&bindings, &shift_bindings, false),
            "OS-hook buttons stay native when capture_mouse_events is disabled"
        );

        let f3 = map_hidpp10_fkey_bit(2);
        bindings.insert(f3, Binding::Single(Action::PlayPause));
        assert!(wants_hidpp10_f_keys(&bindings, &shift_bindings));

        assert_eq!(
            resolve_hidpp10_binding(&bindings, &shift_bindings, ButtonId::Back, false),
            Some(&Binding::Single(Action::MouseBack))
        );
        assert_eq!(
            resolve_hidpp10_binding(&bindings, &shift_bindings, ButtonId::Back, true),
            Some(&Binding::Single(Action::Copy))
        );
    }
}
