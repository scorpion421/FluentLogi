//! Buttonless application-lifecycle trigger evaluator (`Launched`, `Focused`,
//! `Closed`) with per-trigger cooldowns and `once_per_session` guards for
//! Smart Actions 2.0.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use openlogi_core::config::{AppLifecycleEvent, Config, SmartActionTrigger};

/// Stateful tracker matching foreground-app transitions against enabled
/// [`SmartActionTrigger::AppEvent`] rules.
#[derive(Debug, Default)]
pub struct AppTriggerTracker {
    /// Normalized application identifiers observed at least once during this agent session.
    seen_apps: HashSet<String>,
    /// Triggers marked `once_per_session = true` that have already fired (`(action_id, trigger_idx)`).
    once_fired: HashSet<(String, usize)>,
    /// Last firing timestamp per `(action_id, trigger_idx)` for `cooldown_seconds`.
    last_fired: HashMap<(String, usize), Instant>,
}

impl AppTriggerTracker {
    /// Evaluate a foreground application transition (`previous -> current`) and
    /// return the ordered list of Smart Action IDs that should execute now.
    ///
    /// `is_app_running` is consulted when leaving `previous` so `AppLifecycleEvent::Closed`
    /// fires only when the exited foreground application actually terminated rather
    /// than merely losing window focus.
    pub fn on_foreground_transition<F>(
        &mut self,
        previous: Option<&str>,
        current: Option<&str>,
        config: &Config,
        is_app_running: F,
        now: Instant,
    ) -> Vec<String>
    where
        F: Fn(&str) -> bool,
    {
        if previous == current {
            return Vec::new();
        }

        let prev_norm = previous
            .map(normalize_app_id)
            .filter(|id| !id.is_empty() && !openlogi_core::brand::is_openlogi_foreground_id(id));
        let curr_norm = current
            .map(normalize_app_id)
            .filter(|id| !id.is_empty() && !openlogi_core::brand::is_openlogi_foreground_id(id));

        let is_first_seen = curr_norm
            .as_deref()
            .is_some_and(|id| self.seen_apps.insert(canonical_seen_key(id)));
        let has_any_closed_trigger = config.smart_actions.values().any(|a| {
            a.enabled
                && !a.steps.is_empty()
                && a.triggers.iter().any(|t| {
                    matches!(
                        t,
                        SmartActionTrigger::AppEvent {
                            event: AppLifecycleEvent::Closed,
                            ..
                        }
                    )
                })
        });
        let prev_closed = has_any_closed_trigger
            && prev_norm
                .as_deref()
                .is_some_and(|prev_id| !is_app_running(prev_id));

        let mut fired_ids = Vec::new();

        for (action_id, action) in &config.smart_actions {
            if !action.enabled || action.steps.is_empty() {
                continue;
            }
            for (trig_idx, trigger) in action.triggers.iter().enumerate() {
                let SmartActionTrigger::AppEvent {
                    app,
                    event,
                    cooldown_seconds,
                    once_per_session,
                } = trigger
                else {
                    continue;
                };

                let matched = match event {
                    AppLifecycleEvent::Launched => {
                        is_first_seen
                            && curr_norm
                                .as_deref()
                                .is_some_and(|curr| selector_matches_app(app, curr, config))
                    }
                    AppLifecycleEvent::Focused => curr_norm
                        .as_deref()
                        .is_some_and(|curr| selector_matches_app(app, curr, config)),
                    AppLifecycleEvent::Closed => {
                        prev_closed
                            && prev_norm
                                .as_deref()
                                .is_some_and(|prev| selector_matches_app(app, prev, config))
                    }
                };
                if !matched {
                    continue;
                }

                let key = (action_id.clone(), trig_idx);
                if *once_per_session && self.once_fired.contains(&key) {
                    continue;
                }
                if *cooldown_seconds > 0
                    && let Some(prev_time) = self.last_fired.get(&key)
                    && now.saturating_duration_since(*prev_time)
                        < Duration::from_secs(u64::from(*cooldown_seconds))
                {
                    continue;
                }

                if *once_per_session {
                    self.once_fired.insert(key.clone());
                }
                self.last_fired.insert(key, now);
                fired_ids.push(action_id.clone());
                break;
            }
        }

        fired_ids
    }
}

fn normalize_app_id(raw: &str) -> String {
    raw.trim().replace('/', "\\").to_ascii_lowercase()
}

fn extract_exe_basename(norm: &str) -> &str {
    let without_prefix = norm.strip_prefix("exe:").unwrap_or(norm);
    without_prefix.rsplit('\\').next().unwrap_or(without_prefix)
}

fn canonical_seen_key(norm: &str) -> String {
    let has_exe_ext = std::path::Path::new(norm)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"));
    if norm.starts_with("exe:") || norm.contains('\\') || has_exe_ext {
        extract_exe_basename(norm).to_owned()
    } else {
        norm.to_owned()
    }
}

fn selector_matches_app(selector: &str, normalized_app: &str, config: &Config) -> bool {
    let sel = normalize_app_id(selector);
    if sel.is_empty() {
        return false;
    }
    if sel == normalized_app {
        return true;
    }
    if openlogi_core::app::profile_applies_to(selector.trim(), &config.apps, normalized_app) {
        return true;
    }
    let sel_base = extract_exe_basename(&sel);
    let app_base = extract_exe_basename(normalized_app);
    !sel_base.is_empty()
        && (sel_base == app_base || sel_base.strip_suffix(".exe") == app_base.strip_suffix(".exe"))
}

#[cfg(test)]
mod tests {
    use openlogi_core::binding::WorkflowStep;
    use openlogi_core::config::{SmartAction, SmartActionCategory, SmartActionRepeatMode};

    use super::*;

    fn action_with_trigger(id: &str, trigger: SmartActionTrigger) -> SmartAction {
        SmartAction {
            id: id.to_owned(),
            name: id.to_owned(),
            description: None,
            icon: None,
            enabled: true,
            category: SmartActionCategory::General,
            triggers: vec![trigger],
            repeat_mode: SmartActionRepeatMode::Once,
            steps: vec![WorkflowStep::Delay { millis: 10 }],
        }
    }

    #[test]
    fn evaluates_launched_focused_closed_cooldown_and_once_per_session() {
        let mut cfg = Config::default();
        cfg.smart_actions.insert(
            "on-launch".into(),
            action_with_trigger(
                "on-launch",
                SmartActionTrigger::AppEvent {
                    app: "exe:zoom.exe".into(),
                    event: AppLifecycleEvent::Launched,
                    cooldown_seconds: 0,
                    once_per_session: false,
                },
            ),
        );
        cfg.smart_actions.insert(
            "on-focus".into(),
            action_with_trigger(
                "on-focus",
                SmartActionTrigger::AppEvent {
                    app: "zoom.exe".into(),
                    event: AppLifecycleEvent::Focused,
                    cooldown_seconds: 30,
                    once_per_session: false,
                },
            ),
        );
        cfg.smart_actions.insert(
            "on-close".into(),
            action_with_trigger(
                "on-close",
                SmartActionTrigger::AppEvent {
                    app: "exe:zoom.exe".into(),
                    event: AppLifecycleEvent::Closed,
                    cooldown_seconds: 0,
                    once_per_session: true,
                },
            ),
        );

        let mut tracker = AppTriggerTracker::default();
        let t0 = Instant::now();

        // First appearance of Zoom fires both Launched and Focused.
        let fired = tracker.on_foreground_transition(
            Some("exe:explorer.exe"),
            Some("C:\\Users\\User\\AppData\\Roaming\\Zoom\\bin\\Zoom.exe"),
            &cfg,
            |_| true,
            t0,
        );
        assert_eq!(fired, vec!["on-focus".to_owned(), "on-launch".to_owned()]);

        // Leaving Zoom while Zoom is STILL running does NOT fire Closed.
        let fired_blur = tracker.on_foreground_transition(
            Some("C:\\Users\\User\\AppData\\Roaming\\Zoom\\bin\\Zoom.exe"),
            Some("exe:explorer.exe"),
            &cfg,
            |_| true,
            t0 + Duration::from_secs(5),
        );
        assert!(fired_blur.is_empty());

        // Refocusing Zoom within 30s cooldown fires neither Launched (already seen) nor Focused (cooldown).
        let fired_cooldown = tracker.on_foreground_transition(
            Some("exe:explorer.exe"),
            Some("exe:zoom.exe"),
            &cfg,
            |_| true,
            t0 + Duration::from_secs(10),
        );
        assert!(fired_cooldown.is_empty());

        // Refocusing after 35s fires Focused again.
        let fired_after = tracker.on_foreground_transition(
            Some("exe:explorer.exe"),
            Some("exe:zoom.exe"),
            &cfg,
            |_| true,
            t0 + Duration::from_secs(35),
        );
        assert_eq!(fired_after, vec!["on-focus".to_owned()]);

        // Leaving Zoom when Zoom terminated fires Closed once per session.
        let fired_close = tracker.on_foreground_transition(
            Some("exe:zoom.exe"),
            Some("exe:explorer.exe"),
            &cfg,
            |_| false,
            t0 + Duration::from_secs(40),
        );
        assert_eq!(fired_close, vec!["on-close".to_owned()]);

        // Even if closed a second time, `once_per_session` suppresses repeat.
        let _ = tracker.on_foreground_transition(
            Some("exe:explorer.exe"),
            Some("exe:zoom.exe"),
            &cfg,
            |_| true,
            t0 + Duration::from_secs(80),
        );
        let fired_close_again = tracker.on_foreground_transition(
            Some("exe:zoom.exe"),
            Some("exe:explorer.exe"),
            &cfg,
            |_| false,
            t0 + Duration::from_secs(85),
        );
        assert!(fired_close_again.is_empty());
    }
}
