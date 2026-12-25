//! Background watcher reconciling HID++ `0x4600 Crown` rotary capture sessions
//! and `0x6501` / `0x6100 Touchpad` configuration + multi-finger gesture
//! diversion across all online enabled devices.

use std::collections::HashMap;
use std::sync::Arc;

use openlogi_core::binding::GestureDirection;
use openlogi_core::hid::{CrownConfig, CrownTactileMode, TouchpadConfig};
use openlogi_hid::{
    CrownCapturedEvent, DeviceRoute, run_crown_capture_session, run_touchpad_gesture_session,
    set_touchpad_config_on,
};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tracing::debug;

use super::retry::RETRY_DELAY;
use super::shutdown::{ManagerCompletion, WatcherHandle};
use crate::hardware::DeviceAccess;
use crate::receiver_access::ReceiverRequestState;
use crate::runtime::ActionRequest;

/// Desired live Crown and Touchpad state for one online enabled device route.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CrownTouchpadSpec {
    /// Device configuration key in `config.toml`.
    pub config_key: String,
    /// Active HID++ route reaching the device.
    pub route: DeviceRoute,
    /// Effective Crown configuration (with active per-app overrides applied), when `capabilities.crown`.
    pub crown: Option<CrownConfig>,
    /// Effective Touchpad configuration, when `capabilities.touchpad`.
    pub touchpad: Option<TouchpadConfig>,
}

/// Read-only coalescing publication of active Crown and Touchpad specs.
pub type SharedCrownTouchpadSpecs = watch::Receiver<Arc<Vec<CrownTouchpadSpec>>>;

struct ActiveCrownTask {
    tactile_tx: watch::Sender<CrownTactileMode>,
    shutdown_tx: watch::Sender<bool>,
    join: JoinHandle<()>,
}

struct ActiveTouchpadTask {
    applied_config: TouchpadConfig,
    divert_tx: watch::Sender<bool>,
    shutdown_tx: watch::Sender<bool>,
    join: JoinHandle<()>,
}

/// Spawn the background Crown and Touchpad HID++ session manager.
#[must_use]
pub fn spawn(
    specs: &SharedCrownTouchpadSpecs,
    access: DeviceAccess,
    triggers: mpsc::UnboundedSender<ActionRequest>,
) -> WatcherHandle {
    let specs = specs.clone();
    let receiver_requests = access.receiver_access.subscribe_requests();
    WatcherHandle::spawn("openlogi-crown-touchpad-watcher", move |shutdown| {
        manage(specs, access, receiver_requests, triggers, shutdown)
    })
}

#[expect(
    clippy::too_many_lines,
    reason = "single select! manager loop reconciling live Crown and Touchpad sessions and confirmed teardown"
)]
async fn manage(
    mut specs_rx: SharedCrownTouchpadSpecs,
    access: DeviceAccess,
    mut receiver_requests: watch::Receiver<ReceiverRequestState>,
    triggers: mpsc::UnboundedSender<ActionRequest>,
    mut shutdown: oneshot::Receiver<()>,
) -> ManagerCompletion {
    let mut crowns: HashMap<DeviceRoute, ActiveCrownTask> = HashMap::new();
    let mut touchpads: HashMap<DeviceRoute, ActiveTouchpadTask> = HashMap::new();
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
        let current_specs: Arc<Vec<CrownTouchpadSpec>> = if exclusive {
            Arc::new(Vec::new())
        } else {
            specs_rx.borrow_and_update().clone()
        };

        // 1. Stop tasks for routes no longer desiring Crown or Touchpad sessions, or finished tasks.
        let mut stale_crowns = Vec::new();
        for (route, task) in &crowns {
            let still_wanted = current_specs
                .iter()
                .any(|s| s.route == *route && s.crown.is_some());
            if !still_wanted || task.join.is_finished() {
                stale_crowns.push(route.clone());
            }
        }
        for route in stale_crowns {
            if let Some(task) = crowns.remove(&route) {
                let _ = task.shutdown_tx.send(true);
                let _ = task.join.await;
            }
        }

        let mut stale_touchpads = Vec::new();
        for (route, task) in &touchpads {
            let still_wanted = current_specs
                .iter()
                .any(|s| s.route == *route && s.touchpad.is_some());
            if !still_wanted || task.join.is_finished() {
                stale_touchpads.push(route.clone());
            }
        }
        for route in stale_touchpads {
            if let Some(task) = touchpads.remove(&route) {
                let _ = task.shutdown_tx.send(true);
                let _ = task.join.await;
            }
        }

        // 2. Reconcile or spawn desired Crown and Touchpad sessions.
        for spec in current_specs.iter() {
            let Some(shared) = access.registry.lookup(&spec.route) else {
                continue;
            };

            if let Some(crown_cfg) = &spec.crown {
                if let Some(existing) = crowns.get(&spec.route) {
                    existing.tactile_tx.send_if_modified(|cur| {
                        let changed = *cur != crown_cfg.tactile_mode;
                        if changed {
                            *cur = crown_cfg.tactile_mode;
                        }
                        changed
                    });
                } else {
                    let (tactile_tx, tactile_rx) = watch::channel(crown_cfg.tactile_mode);
                    let (shutdown_tx, shutdown_rx) = watch::channel(false);
                    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<CrownCapturedEvent>();
                    let tx_out = triggers.clone();
                    let dev_key = spec.config_key.clone();
                    let chan = shared.clone();
                    let join = tokio::spawn(async move {
                        let forwarder = tokio::spawn(async move {
                            while let Some(event) = ev_rx.recv().await {
                                let _ = tx_out.send(ActionRequest::CrownInput {
                                    device_key: dev_key.clone(),
                                    event,
                                });
                            }
                        });
                        run_crown_capture_session(chan, tactile_rx, ev_tx, shutdown_rx).await;
                        let _ = forwarder.await;
                    });
                    crowns.insert(
                        spec.route.clone(),
                        ActiveCrownTask {
                            tactile_tx,
                            shutdown_tx,
                            join,
                        },
                    );
                }
            }

            if let Some(tp_cfg) = &spec.touchpad {
                let want_divert = !tp_cfg.three_finger_gestures.is_empty();
                if let Some(existing) = touchpads.get_mut(&spec.route) {
                    if existing.applied_config != *tp_cfg {
                        if let Err(error) = set_touchpad_config_on(&shared, tp_cfg).await {
                            debug!(route = %spec.route, %error, "could not update 0x6501 touchpad settings");
                        } else {
                            existing.applied_config = tp_cfg.clone();
                        }
                    }
                    existing.divert_tx.send_if_modified(|cur| {
                        let changed = *cur != want_divert;
                        if changed {
                            *cur = want_divert;
                        }
                        changed
                    });
                } else {
                    let _ = set_touchpad_config_on(&shared, tp_cfg).await;
                    let (divert_tx, divert_rx) = watch::channel(want_divert);
                    let (shutdown_tx, shutdown_rx) = watch::channel(false);
                    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<GestureDirection>();
                    let tx_out = triggers.clone();
                    let dev_key = spec.config_key.clone();
                    let chan = shared.clone();
                    let join = tokio::spawn(async move {
                        let forwarder = tokio::spawn(async move {
                            while let Some(direction) = ev_rx.recv().await {
                                let _ = tx_out.send(ActionRequest::TouchpadGesture {
                                    device_key: dev_key.clone(),
                                    direction,
                                });
                            }
                        });
                        run_touchpad_gesture_session(chan, divert_rx, ev_tx, shutdown_rx).await;
                        let _ = forwarder.await;
                    });
                    touchpads.insert(
                        spec.route.clone(),
                        ActiveTouchpadTask {
                            applied_config: tp_cfg.clone(),
                            divert_tx,
                            shutdown_tx,
                            join,
                        },
                    );
                }
            }
        }
    }

    for (_, task) in crowns.drain() {
        let _ = task.shutdown_tx.send(true);
        let _ = task.join.await;
    }
    for (_, task) in touchpads.drain() {
        let _ = task.shutdown_tx.send(true);
        let _ = task.join.await;
    }
    ManagerCompletion::Graceful
}
