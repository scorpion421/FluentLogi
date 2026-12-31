//! Asynchronous Smart Actions 2.0 execution engine supporting `Once`,
//! `WhileHeld`, and `ToggleLoop` repeat modes, hardware [`DeviceWorkflowOp`]
//! steps, and instant panic/release cancellation with guaranteed key release.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use openlogi_core::binding::{Action, WorkflowStep};
use openlogi_core::config::{DeviceWorkflowOp, SmartAction, SmartActionRepeatMode};

/// Host callback interface allowing [`MacroRunner`] to execute native Logitech
/// hardware operations (`DPI`, `SmartShift`, `Smooth Scroll`, `Backlight`,
/// `Haptics`, `Easy-Switch`, `Flow`) and agent-routed [`Action`]s.
pub trait MacroHostCallbacks: Send + Sync + 'static {
    /// Execute one hardware or Flow operation inside a running Smart Action.
    fn execute_device_op(&self, device_key: Option<&str>, op: &DeviceWorkflowOp);

    /// Dispatch a single atomic [`Action`] (routing agent-handled actions such
    /// as microphone mute or Actions Ring through the agent runtime, and OS
    /// actions through `openlogi_inject`).
    fn execute_system_action(&self, device_key: Option<&str>, action: &Action);

    /// Execute one OS-level [`WorkflowStep`] synchronously on a worker thread,
    /// respecting `cancelled` (defaults to `openlogi_inject::execute_workflow_step_cancellable`).
    fn execute_os_step(&self, step: &WorkflowStep, cancelled: &AtomicBool) {
        openlogi_inject::execute_workflow_step_cancellable(step, cancelled);
    }
}

struct ActiveRun {
    run_id: u64,
    cancel: Arc<AtomicBool>,
    is_toggle_loop: bool,
    is_while_held: bool,
}

/// Shared concurrent manager for all active Smart Action runs.
#[derive(Clone, Default)]
pub struct MacroRunner {
    next_run_id: Arc<AtomicU64>,
    active: Arc<Mutex<HashMap<String, ActiveRun>>>,
}

impl MacroRunner {
    /// Start (or toggle off, for `ToggleLoop`) `action`.
    ///
    /// Returns `true` when a new execution started, or `false` when `action`
    /// was disabled, empty, or toggled off from an active loop.
    pub fn trigger_press(
        &self,
        action: SmartAction,
        source_device_key: Option<String>,
        host: Arc<dyn MacroHostCallbacks>,
    ) -> bool {
        if !action.enabled || action.steps.is_empty() {
            return false;
        }

        let cancel = Arc::new(AtomicBool::new(false));
        let run_id = self
            .next_run_id
            .fetch_add(1, Ordering::Relaxed)
            .wrapping_add(1);
        let is_toggle_loop = matches!(action.repeat_mode, SmartActionRepeatMode::ToggleLoop { .. });
        let is_while_held = matches!(action.repeat_mode, SmartActionRepeatMode::WhileHeld { .. });

        {
            let mut guard = self.lock_active();
            if let Some(prev) = guard.remove(&action.id) {
                prev.cancel.store(true, Ordering::Release);
                if is_toggle_loop && prev.is_toggle_loop {
                    // Pressing a running ToggleLoop trigger a second time stops it cleanly.
                    return false;
                }
            }
            guard.insert(
                action.id.clone(),
                ActiveRun {
                    run_id,
                    cancel: Arc::clone(&cancel),
                    is_toggle_loop,
                    is_while_held,
                },
            );
        }

        let runner = self.clone();
        let action_id = action.id.clone();
        std::thread::Builder::new()
            .name(format!("openlogi-macro-{run_id}"))
            .spawn(move || {
                run_macro_worker(&action, source_device_key.as_deref(), &*host, &cancel);
                let mut guard = runner.lock_active();
                if guard
                    .get(&action_id)
                    .is_some_and(|cur| cur.run_id == run_id)
                {
                    guard.remove(&action_id);
                }
            })
            .ok();

        true
    }

    /// Run an ad-hoc inline [`Action::Workflow`] list with full cancellation and
    /// [`DeviceWorkflowOp`] support.
    pub fn run_inline_workflow(
        &self,
        steps: Vec<WorkflowStep>,
        source_device_key: Option<String>,
        host: Arc<dyn MacroHostCallbacks>,
    ) {
        if steps.is_empty() {
            return;
        }
        let run_id = self
            .next_run_id
            .fetch_add(1, Ordering::Relaxed)
            .wrapping_add(1);
        let synthetic_id = format!("inline-workflow-{run_id}");
        let action = SmartAction {
            id: synthetic_id,
            name: "Inline workflow".to_owned(),
            description: None,
            icon: None,
            enabled: true,
            category: openlogi_core::config::SmartActionCategory::General,
            triggers: Vec::new(),
            repeat_mode: SmartActionRepeatMode::Once,
            steps,
        };
        let _ = self.trigger_press(action, source_device_key, host);
    }

    /// Stop a `WhileHeld` Smart Action immediately when its physical trigger releases.
    #[must_use]
    pub fn trigger_release(&self, action_id: &str) -> bool {
        let mut guard = self.lock_active();
        if guard.get(action_id).is_some_and(|run| run.is_while_held)
            && let Some(removed) = guard.remove(action_id)
        {
            removed.cancel.store(true, Ordering::Release);
            return true;
        }
        false
    }

    /// Cancel all active Smart Action sequences, holds, and toggle loops at once
    /// (invoked on emergency panic chord, `stop_smart_actions`, or agent exit).
    #[must_use]
    pub fn stop_all(&self) -> u32 {
        let mut guard = self.lock_active();
        let count = u32::try_from(guard.len()).unwrap_or(u32::MAX);
        for (_, run) in guard.drain() {
            run.cancel.store(true, Ordering::Release);
        }
        count
    }

    /// Sorted identifiers of currently executing library Smart Actions.
    #[must_use]
    pub fn running_ids(&self) -> Vec<String> {
        let guard = self.lock_active();
        let mut ids: Vec<String> = guard
            .keys()
            .filter(|id| !id.starts_with("inline-workflow-"))
            .cloned()
            .collect();
        ids.sort();
        ids
    }

    fn lock_active(&self) -> std::sync::MutexGuard<'_, HashMap<String, ActiveRun>> {
        self.active.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn sleep_cancellable(millis: u32, cancel: &AtomicBool) -> bool {
    let mut remaining = u64::from(millis);
    while remaining > 0 {
        if cancel.load(Ordering::Acquire) {
            return false;
        }
        let chunk = remaining.min(20);
        std::thread::sleep(Duration::from_millis(chunk));
        remaining = remaining.saturating_sub(chunk);
    }
    !cancel.load(Ordering::Acquire)
}

fn execute_steps_once(
    steps: &[WorkflowStep],
    source_device_key: Option<&str>,
    host: &dyn MacroHostCallbacks,
    cancel: &AtomicBool,
    power_action_emitted: &mut bool,
) {
    for step in steps {
        if cancel.load(Ordering::Acquire) {
            break;
        }
        match step {
            WorkflowStep::DeviceControl {
                device_key,
                operation,
            } => {
                let effective_key = device_key.as_deref().or(source_device_key);
                host.execute_device_op(effective_key, operation);
            }
            WorkflowStep::SystemAction(action) => {
                if action.requires_power_confirmation() {
                    if *power_action_emitted {
                        continue;
                    }
                    *power_action_emitted = true;
                }
                host.execute_system_action(source_device_key, action);
            }
            other => {
                host.execute_os_step(other, cancel);
            }
        }
    }
}

fn run_macro_worker(
    action: &SmartAction,
    source_device_key: Option<&str>,
    host: &dyn MacroHostCallbacks,
    cancel: &AtomicBool,
) {
    let mut power_action_emitted = false;
    match action.repeat_mode {
        SmartActionRepeatMode::Once => {
            execute_steps_once(
                &action.steps,
                source_device_key,
                host,
                cancel,
                &mut power_action_emitted,
            );
        }
        SmartActionRepeatMode::WhileHeld { interval_ms } => {
            let pause = interval_ms.clamp(25, 10_000);
            while !cancel.load(Ordering::Acquire) {
                execute_steps_once(
                    &action.steps,
                    source_device_key,
                    host,
                    cancel,
                    &mut power_action_emitted,
                );
                if !sleep_cancellable(pause, cancel) {
                    break;
                }
            }
        }
        SmartActionRepeatMode::ToggleLoop {
            interval_ms,
            max_iterations,
        } => {
            let pause = interval_ms.clamp(25, 60_000);
            let cap = max_iterations.clamp(1, 10_000);
            for iter in 0..cap {
                if cancel.load(Ordering::Acquire) {
                    break;
                }
                execute_steps_once(
                    &action.steps,
                    source_device_key,
                    host,
                    cancel,
                    &mut power_action_emitted,
                );
                if iter + 1 < cap && !sleep_cancellable(pause, cancel) {
                    break;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use openlogi_core::config::{SmartActionCategory, WheelMode};

    use super::*;

    struct TestHost {
        device_ops: AtomicUsize,
        os_steps: AtomicUsize,
    }

    impl MacroHostCallbacks for TestHost {
        fn execute_device_op(&self, _device_key: Option<&str>, _op: &DeviceWorkflowOp) {
            self.device_ops.fetch_add(1, Ordering::Relaxed);
        }

        fn execute_system_action(&self, _device_key: Option<&str>, _action: &Action) {
            self.os_steps.fetch_add(1, Ordering::Relaxed);
        }

        fn execute_os_step(&self, step: &WorkflowStep, cancelled: &AtomicBool) {
            if let WorkflowStep::Delay { millis } = step {
                #[expect(clippy::cast_possible_truncation, reason = "test millis fit in u32")]
                let _ = sleep_cancellable(*millis as u32, cancelled);
            } else {
                self.os_steps.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    #[test]
    fn toggle_loop_starts_and_stops_on_second_press_and_panic_stops_all() {
        let runner = MacroRunner::default();
        let host = Arc::new(TestHost {
            device_ops: AtomicUsize::new(0),
            os_steps: AtomicUsize::new(0),
        });

        let loop_macro = SmartAction {
            id: "loop-test".into(),
            name: "Loop".into(),
            description: None,
            icon: None,
            enabled: true,
            category: SmartActionCategory::General,
            triggers: Vec::new(),
            repeat_mode: SmartActionRepeatMode::ToggleLoop {
                interval_ms: 40,
                max_iterations: 200,
            },
            steps: vec![WorkflowStep::DeviceControl {
                device_key: None,
                operation: DeviceWorkflowOp::SetSmartShiftMode {
                    mode: WheelMode::Free,
                },
            }],
        };

        assert!(runner.trigger_press(loop_macro.clone(), None, Arc::clone(&host) as _));
        std::thread::sleep(Duration::from_millis(65));
        assert_eq!(runner.running_ids(), vec!["loop-test".to_owned()]);
        assert!(host.device_ops.load(Ordering::Relaxed) >= 1);

        // Second press toggles the running loop OFF.
        assert!(!runner.trigger_press(loop_macro.clone(), None, Arc::clone(&host) as _));
        std::thread::sleep(Duration::from_millis(30));
        assert!(runner.running_ids().is_empty());

        // Start a WhileHeld macro and verify stop_all() halts it immediately.
        let held_macro = SmartAction {
            id: "held-test".into(),
            repeat_mode: SmartActionRepeatMode::WhileHeld { interval_ms: 40 },
            ..loop_macro
        };
        assert!(runner.trigger_press(held_macro, None, host));
        assert_eq!(runner.stop_all(), 1);
        std::thread::sleep(Duration::from_millis(30));
        assert!(runner.running_ids().is_empty());
    }

    #[test]
    fn repeating_macro_never_self_confirms_power_actions_within_single_invocation() {
        let runner = MacroRunner::default();
        let host = Arc::new(TestHost {
            device_ops: AtomicUsize::new(0),
            os_steps: AtomicUsize::new(0),
        });

        let power_loop = SmartAction {
            id: "power-loop".into(),
            name: "Power loop".into(),
            description: None,
            icon: None,
            enabled: true,
            category: SmartActionCategory::General,
            triggers: Vec::new(),
            repeat_mode: SmartActionRepeatMode::ToggleLoop {
                interval_ms: 25,
                max_iterations: 5,
            },
            steps: vec![
                WorkflowStep::SystemAction(Box::new(Action::ShutDown)),
                WorkflowStep::SystemAction(Box::new(Action::ShutDown)),
            ],
        };

        assert!(runner.trigger_press(power_loop, None, Arc::clone(&host) as _));
        std::thread::sleep(Duration::from_millis(160));
        let _ = runner.stop_all();
        assert_eq!(
            host.os_steps.load(Ordering::Relaxed),
            1,
            "a single Smart Action run must dispatch at most one power-confirmation step"
        );
    }
}
