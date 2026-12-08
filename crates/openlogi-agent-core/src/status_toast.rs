//! Agent-owned state for unified transient status toasts (built-in event
//! popups plus Advanced Mode custom rules) and the Windows 11 Fluent 2 tray
//! flyout popup.

use std::time::Duration;

use openlogi_core::config::{AppSettings, PopupSignalContext};
use openlogi_ipc::{
    Generation, OBSERVE_HOLD, StatusToastAccent, StatusToastIcon, StatusToastObservation,
    StatusToastPayload, TrayFlyoutInvocation, TrayFlyoutObservation,
};
use tokio::sync::watch;

/// Unified transient status toast channel observed by `openlogi-overlay`.
#[derive(Clone)]
pub struct StatusToastCenter {
    published: watch::Sender<StatusToastObservation>,
}

impl Default for StatusToastCenter {
    fn default() -> Self {
        let (published, _) = watch::channel(StatusToastObservation {
            generation: 1,
            shown: None,
            language: None,
        });
        Self { published }
    }
}

impl StatusToastCenter {
    /// Evaluate Advanced Mode custom rules first, falling back to the built-in
    /// toggle `built_in_enabled`. Returns `true` if a toast was displayed.
    #[must_use]
    pub fn announce_signal(
        &self,
        settings: &AppSettings,
        signal: &PopupSignalContext,
        icon: StatusToastIcon,
        built_in_enabled: bool,
    ) -> bool {
        let resolved = settings.hud_overlay.resolved();
        if settings.hud_advanced_mode {
            for rule in &settings.hud_custom_rules {
                if let Some(formatted) = rule.evaluate(signal, resolved.duration_ms) {
                    let payload = StatusToastPayload {
                        icon,
                        active: formatted.active,
                        title: formatted.title,
                        subtitle: formatted.subtitle,
                        accent: formatted.accent.into(),
                    };
                    self.show(
                        payload,
                        settings.language.clone(),
                        Duration::from_millis(u64::from(formatted.duration_ms)),
                    );
                    return true;
                }
            }
        }
        if !built_in_enabled {
            return false;
        }
        let active = signal.active.unwrap_or(true);
        let accent = if active {
            StatusToastAccent::Accent
        } else {
            StatusToastAccent::Neutral
        };
        self.show(
            StatusToastPayload {
                icon,
                active,
                title: signal.default_title.clone(),
                subtitle: signal.subtitle.clone(),
                accent,
            },
            settings.language.clone(),
            resolved.indicator_duration(),
        );
        true
    }

    /// Show a custom status toast immediately for `duration` (e.g. from Settings
    /// Advanced Mode "Test" button).
    pub fn preview(
        &self,
        payload: StatusToastPayload,
        language: Option<String>,
        duration: Duration,
    ) {
        self.show(payload, language, duration);
    }

    fn show(&self, payload: StatusToastPayload, language: Option<String>, duration: Duration) {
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

    /// Long-poll the status toast cell.
    pub async fn observe(&self, since: Generation) -> StatusToastObservation {
        let mut receiver = self.published.subscribe();
        let changed = receiver.wait_for(|observation| observation.generation != since);
        match tokio::time::timeout(OBSERVE_HOLD, changed).await {
            Ok(Ok(observation)) => observation.clone(),
            Ok(Err(_)) | Err(_) => self.published.borrow().clone(),
        }
    }
}

/// Live tray flyout popup state observed by `openlogi-overlay`.
#[derive(Clone)]
pub struct TrayFlyoutCell {
    published: watch::Sender<TrayFlyoutObservation>,
}

impl Default for TrayFlyoutCell {
    fn default() -> Self {
        let (published, _) = watch::channel(TrayFlyoutObservation {
            generation: 1,
            invocation: None,
        });
        Self { published }
    }
}

impl TrayFlyoutCell {
    /// Open or replace the active Fluent 2 tray flyout session.
    pub fn show(&self, invocation: TrayFlyoutInvocation) {
        self.published.send_modify(|observation| {
            observation.generation = observation.generation.wrapping_add(1);
            observation.invocation = Some(invocation);
        });
    }

    /// Close the currently open tray flyout (when `session_id` matches or is `None`).
    pub fn dismiss(&self, session_id: Option<u64>) {
        self.published.send_if_modified(|observation| {
            let matches = match (session_id, observation.invocation.as_ref()) {
                (_, None) => false,
                (None, Some(_)) => true,
                (Some(id), Some(active)) => active.session_id == id,
            };
            if !matches {
                return false;
            }
            observation.generation = observation.generation.wrapping_add(1);
            observation.invocation = None;
            true
        });
    }

    /// Whether a tray flyout session is currently open.
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.published.borrow().invocation.is_some()
    }

    /// Whether an overlay helper is actively long-polling the tray flyout channel.
    #[must_use]
    pub fn has_observer(&self) -> bool {
        self.published.receiver_count() > 0
    }

    /// Long-poll the tray flyout cell.
    pub async fn observe(&self, since: Generation) -> TrayFlyoutObservation {
        let mut receiver = self.published.subscribe();
        let changed = receiver.wait_for(|observation| observation.generation != since);
        match tokio::time::timeout(OBSERVE_HOLD, changed).await {
            Ok(Ok(observation)) => observation.clone(),
            Ok(Err(_)) | Err(_) => self.published.borrow().clone(),
        }
    }
}
