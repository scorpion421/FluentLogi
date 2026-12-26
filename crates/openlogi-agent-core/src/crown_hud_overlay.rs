//! Agent-owned state for the `0x4600 Crown` capacitive touch preview HUD
//! (`CrownHudIndicator`) and tool-label derivation.

use std::time::Duration;

use openlogi_core::binding::RingAdjustSpec;
use openlogi_core::hid::CrownTactileMode;
use openlogi_ipc::{CrownHudObservation, CrownHudPayload, Generation, OBSERVE_HOLD};
use tokio::sync::watch;

/// Delay after capacitive finger lift (`touch == false`) before the Crown HUD hides.
pub const CROWN_TOUCH_RELEASE_HIDE_DELAY: Duration = Duration::from_millis(900);

/// Display duration when cycling Crown tools without active capacitive touch.
pub const CROWN_CYCLE_TOAST_DURATION: Duration = Duration::from_millis(1500);

/// Live IPC cell observed by `openlogi-overlay` via `observe_crown_hud`.
#[derive(Clone)]
pub struct CrownHudIndicator {
    published: watch::Sender<CrownHudObservation>,
}

impl Default for CrownHudIndicator {
    fn default() -> Self {
        let (published, _) = watch::channel(CrownHudObservation {
            generation: 1,
            shown: None,
            language: None,
        });
        Self { published }
    }
}

impl CrownHudIndicator {
    /// Publish `payload` immediately and keep it visible while fingers rest on
    /// the Crown (cancelling any pending [`Self::schedule_hide`] timer).
    pub fn show_live(&self, payload: CrownHudPayload, language: Option<String>) {
        self.published.send_modify(|observation| {
            observation.generation = observation.generation.wrapping_add(1);
            observation.shown = Some(payload);
            observation.language = language;
        });
    }

    /// Publish `payload` and dismiss it after `duration` unless superseded.
    pub fn show_for(&self, payload: CrownHudPayload, language: Option<String>, duration: Duration) {
        let mut generation = 0;
        self.published.send_modify(|observation| {
            observation.generation = observation.generation.wrapping_add(1);
            observation.shown = Some(payload);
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

    /// Schedule hiding the active Crown HUD after `duration` (e.g. `900 ms` on
    /// `touch == false`). A new touch or tool cycle before `duration` elapses
    /// advances `generation` and cancels this hide automatically.
    pub fn schedule_hide(&self, duration: Duration) {
        let (generation, is_shown) = {
            let cur = self.published.borrow();
            (cur.generation, cur.shown.is_some())
        };
        if !is_shown {
            return;
        }
        let published = self.published.clone();
        tokio::spawn(async move {
            tokio::time::sleep(duration).await;
            published.send_if_modified(|observation| {
                if observation.generation != generation || observation.shown.is_none() {
                    return false;
                }
                observation.generation = observation.generation.wrapping_add(1);
                observation.shown = None;
                true
            });
        });
    }

    /// Long-poll the Crown HUD cell.
    pub async fn observe(&self, since: Generation) -> CrownHudObservation {
        let mut receiver = self.published.subscribe();
        let changed = receiver.wait_for(|observation| observation.generation != since);
        match tokio::time::timeout(OBSERVE_HOLD, changed).await {
            Ok(Ok(observation)) => observation.clone(),
            Ok(Err(_)) | Err(_) => self.published.borrow().clone(),
        }
    }
}

/// Derive a [`CrownHudPayload`] from the active `tools` slice, `tool_index`,
/// `tactile_mode`, and optional foreground `app_name`.
#[must_use]
pub fn build_crown_hud_payload(
    tools: &[RingAdjustSpec],
    tool_index: usize,
    tactile_mode: CrownTactileMode,
    app_name: Option<String>,
) -> Option<CrownHudPayload> {
    if tools.is_empty() {
        return None;
    }
    let idx = tool_index % tools.len();
    let spec = &tools[idx];
    let (left_label, right_label) = crown_direction_labels(spec);
    Some(CrownHudPayload {
        app_name,
        active_tool_label: spec.english_label(),
        tool_index: u8::try_from(idx).unwrap_or(u8::MAX),
        tool_count: u8::try_from(tools.len()).unwrap_or(u8::MAX),
        left_label,
        right_label,
        ratchet: tactile_mode == CrownTactileMode::Ratchet,
    })
}

fn crown_direction_labels(spec: &RingAdjustSpec) -> (String, String) {
    match spec {
        RingAdjustSpec::MouseDpi => ("DPI -".to_owned(), "DPI +".to_owned()),
        other => {
            let left = other
                .step_action(false)
                .map_or_else(|| "-".to_owned(), |a| a.label());
            let right = other
                .step_action(true)
                .map_or_else(|| "+".to_owned(), |a| a.label());
            (left, right)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_crown_hud_payload_with_tool_labels_and_wrapped_index() {
        let tools = vec![
            RingAdjustSpec::BrushSize,
            RingAdjustSpec::Zoom,
            RingAdjustSpec::MouseDpi,
        ];
        let payload = build_crown_hud_payload(
            &tools,
            0,
            CrownTactileMode::FreeSpin,
            Some("Photoshop".into()),
        )
        .expect("non-empty tools");
        assert_eq!(payload.app_name.as_deref(), Some("Photoshop"));
        assert_eq!(payload.active_tool_label, "Brush size");
        assert_eq!(payload.tool_index, 0);
        assert_eq!(payload.tool_count, 3);
        assert!(!payload.left_label.is_empty());
        assert!(!payload.right_label.is_empty());
        assert!(!payload.ratchet);

        let dpi_payload =
            build_crown_hud_payload(&tools, 5, CrownTactileMode::Ratchet, None).unwrap();
        assert_eq!(dpi_payload.tool_index, 2);
        assert_eq!(dpi_payload.active_tool_label, "Mouse DPI");
        assert_eq!(dpi_payload.left_label, "DPI -");
        assert_eq!(dpi_payload.right_label, "DPI +");
        assert!(dpi_payload.ratchet);
    }

    #[tokio::test(start_paused = true)]
    async fn touch_release_hides_after_900ms_unless_re_touched() {
        let hud = CrownHudIndicator::default();
        let tools = vec![RingAdjustSpec::SystemVolume, RingAdjustSpec::Zoom];
        let p0 = build_crown_hud_payload(&tools, 0, CrownTactileMode::Ratchet, None).unwrap();

        hud.show_live(p0.clone(), None);
        let obs1 = hud.observe(0).await;
        assert_eq!(obs1.shown, Some(p0));

        // Finger lifts -> schedule 900 ms hide, then finger touches again at 400 ms -> stays visible!
        hud.schedule_hide(CROWN_TOUCH_RELEASE_HIDE_DELAY);
        tokio::task::yield_now().await;
        tokio::time::advance(Duration::from_millis(400)).await;

        let p1 = build_crown_hud_payload(&tools, 1, CrownTactileMode::Ratchet, None).unwrap();
        hud.show_live(p1.clone(), None);
        tokio::time::advance(Duration::from_millis(600)).await;
        let obs2 = hud.observe(obs1.generation).await;
        assert_eq!(obs2.shown, Some(p1));

        // Final finger lift -> hides after 900 ms.
        hud.schedule_hide(CROWN_TOUCH_RELEASE_HIDE_DELAY);
        tokio::task::yield_now().await;
        tokio::time::advance(CROWN_TOUCH_RELEASE_HIDE_DELAY).await;
        let obs3 = hud.observe(obs2.generation).await;
        assert!(obs3.shown.is_none());
    }
}
