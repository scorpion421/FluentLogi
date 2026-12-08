//! Agent-owned state for the transient smooth-scrolling toggle indicator.
//!
//! When the user toggles smooth scrolling via the global keyboard shortcut or
//! a bound device/ring action, the overlay shows "Smooth scrolling: On" or
//! "Smooth scrolling: Off" for the configured HUD duration.

use std::time::Duration;

use openlogi_core::config::AppSettings;
use openlogi_ipc::{Generation, OBSERVE_HOLD, SmoothScrollObservation};
use tokio::sync::watch;

/// The smooth-scrolling indicator's cell.
#[derive(Clone)]
pub struct SmoothScrollIndicator {
    published: watch::Sender<SmoothScrollObservation>,
}

impl Default for SmoothScrollIndicator {
    fn default() -> Self {
        let (published, _) = watch::channel(SmoothScrollObservation {
            generation: 1,
            shown: None,
            language: None,
        });
        Self { published }
    }
}

impl SmoothScrollIndicator {
    /// Show the new smooth-scrolling state (`true` = On, `false` = Off) for
    /// the configured HUD indicator duration.
    pub fn announce(&self, enabled: bool, settings: &AppSettings) {
        self.show(
            enabled,
            settings.language.clone(),
            settings.hud_overlay.indicator_duration(),
        );
    }

    fn show(&self, enabled: bool, language: Option<String>, duration: Duration) {
        let mut generation = 0;
        self.published.send_modify(|observation| {
            observation.generation = observation.generation.wrapping_add(1);
            observation.shown = Some(enabled);
            observation.language = language;
            generation = observation.generation;
        });
        let published = self.published.clone();
        tokio::spawn(async move {
            tokio::time::sleep(duration).await;
            published.send_if_modified(|observation| {
                if observation.generation != generation {
                    return false;
                }
                observation.generation = observation.generation.wrapping_add(1);
                observation.shown = None;
                true
            });
        });
    }

    /// Long-poll the indicator. Answers as soon as it differs from generation
    /// `since`, or with the unchanged indicator after [`OBSERVE_HOLD`].
    pub async fn observe(&self, since: Generation) -> SmoothScrollObservation {
        let mut receiver = self.published.subscribe();
        let changed = receiver.wait_for(|observation| observation.generation != since);
        match tokio::time::timeout(OBSERVE_HOLD, changed).await {
            Ok(Ok(observation)) => observation.clone(),
            Ok(Err(_)) | Err(_) => self.published.borrow().clone(),
        }
    }
}
