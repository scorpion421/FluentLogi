//! Agent-owned state for the transient keyboard backlight indicator.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use openlogi_ipc::{BacklightInhibitReason, BacklightObservation, Generation, OBSERVE_HOLD};
use tokio::sync::watch;

/// How long the indicator shows one level change.
pub(crate) const DISPLAY_LIFETIME: Duration = Duration::from_millis(1500);

#[derive(Clone)]
pub struct BacklightOverlayManager {
    state: Arc<Mutex<State>>,
    published: watch::Sender<BacklightObservation>,
}

struct State {
    generation: Generation,
}

impl Default for BacklightOverlayManager {
    fn default() -> Self {
        let initial = BacklightObservation {
            generation: 0,
            current_level: 0,
            levels: 0,
            visible: false,
            inhibit_reason: None,
            language: None,
        };
        let (published, _) = watch::channel(initial);
        Self {
            state: Arc::new(Mutex::new(State { generation: 0 })),
            published,
        }
    }
}

impl BacklightOverlayManager {
    /// Show the latest event and hide it after the default display lifetime.
    pub fn show(&self, current_level: u8, levels: u8, visible: bool, language: Option<String>) {
        self.show_for(current_level, levels, visible, language, DISPLAY_LIFETIME);
    }

    /// Show the latest event and hide it after `duration`.
    pub fn show_for(
        &self,
        current_level: u8,
        levels: u8,
        visible: bool,
        language: Option<String>,
        duration: Duration,
    ) {
        self.show_with_reason(current_level, levels, visible, None, language, duration);
    }

    /// Show an inhibited backlight state (`current_level = 0`, `visible = true`)
    /// with `reason` for the default display lifetime.
    pub fn show_inhibited(
        &self,
        levels: u8,
        reason: BacklightInhibitReason,
        language: Option<String>,
    ) {
        self.show_inhibited_for(levels, reason, language, DISPLAY_LIFETIME);
    }

    /// Show an inhibited backlight state (`current_level = 0`, `visible = true`)
    /// with `reason` and hide it after `duration`.
    pub fn show_inhibited_for(
        &self,
        levels: u8,
        reason: BacklightInhibitReason,
        language: Option<String>,
        duration: Duration,
    ) {
        self.show_with_reason(0, levels, true, Some(reason), language, duration);
    }

    /// Show a backlight indicator reading with an optional hardware `inhibit_reason`
    /// and hide it after `duration`.
    pub fn show_with_reason(
        &self,
        current_level: u8,
        levels: u8,
        visible: bool,
        inhibit_reason: Option<BacklightInhibitReason>,
        language: Option<String>,
        duration: Duration,
    ) {
        let generation = {
            let mut state = self.state();
            state.generation = state.generation.wrapping_add(1);
            self.published.send_replace(BacklightObservation {
                generation: state.generation,
                current_level,
                levels,
                visible,
                inhibit_reason,
                language,
            });
            state.generation
        };
        let published = self.published.clone();
        let state = Arc::clone(&self.state);
        tokio::spawn(async move {
            tokio::time::sleep(duration).await;
            let mut state = state.lock().unwrap_or_else(PoisonError::into_inner);
            if state.generation == generation {
                state.generation = state.generation.wrapping_add(1);
                published.send_modify(|observation| {
                    observation.generation = state.generation;
                    observation.visible = false;
                });
            }
        });
    }

    /// Observe the current indicator state.
    pub async fn observe(&self, since: Generation) -> BacklightObservation {
        let mut receiver = self.published.subscribe();
        let changed = receiver.wait_for(|state| state.generation != since);
        match tokio::time::timeout(OBSERVE_HOLD, changed).await {
            Ok(Ok(state)) => state.clone(),
            Ok(Err(_)) | Err(_) => self.published.borrow().clone(),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn a_new_press_after_expiry_has_a_new_generation() {
        let manager = BacklightOverlayManager::default();
        manager.show(3, 8, true, None);
        let shown = manager.observe(0).await;
        assert!(shown.visible);

        tokio::task::yield_now().await;
        tokio::time::advance(DISPLAY_LIFETIME).await;
        let hidden = manager.observe(shown.generation).await;
        assert!(!hidden.visible);

        manager.show(4, 8, true, Some("de".into()));
        let next = manager.observe(hidden.generation).await;
        assert!(next.visible);
        assert_eq!(next.current_level, 4);
        assert_eq!(next.language.as_deref(), Some("de"));
        assert!(next.generation > hidden.generation);
    }

    #[tokio::test(start_paused = true)]
    async fn a_new_press_extends_the_display_lifetime() {
        let manager = BacklightOverlayManager::default();
        manager.show(3, 8, true, None);
        tokio::task::yield_now().await;
        tokio::time::advance(Duration::from_secs(1)).await;

        manager.show(4, 8, true, None);
        let latest = manager.observe(1).await;
        tokio::task::yield_now().await;
        tokio::time::advance(Duration::from_millis(500)).await;
        assert_eq!(manager.published.borrow().generation, latest.generation);
        assert!(manager.published.borrow().visible);

        tokio::time::advance(Duration::from_secs(1)).await;
        let hidden = manager.observe(latest.generation).await;
        assert!(!hidden.visible);
    }

    #[tokio::test(start_paused = true)]
    async fn show_inhibited_publishes_reason_and_clears_visibility_after_duration() {
        let manager = BacklightOverlayManager::default();
        manager.show_inhibited(
            8,
            BacklightInhibitReason::AmbientLightSaturated,
            Some("fr".into()),
        );
        let shown = manager.observe(0).await;
        assert!(shown.visible);
        assert_eq!(shown.current_level, 0);
        assert_eq!(shown.levels, 8);
        assert_eq!(
            shown.inhibit_reason,
            Some(BacklightInhibitReason::AmbientLightSaturated)
        );
        assert_eq!(shown.language.as_deref(), Some("fr"));

        tokio::task::yield_now().await;
        tokio::time::advance(DISPLAY_LIFETIME).await;
        let hidden = manager.observe(shown.generation).await;
        assert!(!hidden.visible);
    }
}
