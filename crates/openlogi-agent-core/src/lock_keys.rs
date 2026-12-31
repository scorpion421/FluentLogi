//! Agent-owned state for the transient lock-key indicator.
//!
//! A keyboard reports a lock key turning on or off over HID++ `0x4220`, and
//! the overlay shows which one for [`DISPLAY_LIFETIME`]. As with the backlight
//! indicator, the agent owns how long it shows, so an overlay that starts or
//! reconnects shows only a change that is still current.

use std::time::{Duration, Instant};

use openlogi_core::config::AppSettings;
use openlogi_core::device::LockKey;
use openlogi_ipc::{Generation, LockKeyChange, LockKeyObservation, OBSERVE_HOLD};
use tokio::sync::watch;

/// Deduplication window after a `0x4220` HID++ lock-key broadcast during which
/// OS keyboard-hook lock-key fallback events are suppressed.
pub const HIDPP_4220_SUPPRESS_WINDOW: Duration = Duration::from_millis(250);

/// How long the indicator shows one change: the backlight indicator's time.
pub const DISPLAY_LIFETIME: Duration = crate::backlight_overlay::DISPLAY_LIFETIME;

/// The lock-key indicator's cell.
#[derive(Clone)]
pub struct LockKeyIndicator {
    published: watch::Sender<LockKeyObservation>,
}

impl Default for LockKeyIndicator {
    fn default() -> Self {
        // Generation 1, not 0: 0 is the client sentinel for "I have seen
        // nothing", so a first `observe(0)` answers at once.
        let (published, _) = watch::channel(LockKeyObservation {
            generation: 1,
            shown: None,
            language: None,
        });
        Self { published }
    }
}

impl LockKeyIndicator {
    /// Show a lock key a keyboard turned on or off, unless the user turned
    /// [`AppSettings::lock_key_notifications`] off or this platform gives the
    /// key no meaning. Answers whether the change is shown.
    ///
    /// Call it inside a Tokio runtime: a task ends the change when its time is
    /// up.
    #[must_use]
    pub fn announce(&self, change: LockKeyChange, settings: &AppSettings) -> bool {
        if !settings.lock_key_notifications || !change.key.is_indicated_here() {
            return false;
        }
        self.show(
            change,
            settings.language.clone(),
            settings.hud_overlay.indicator_duration(),
        );
        true
    }

    /// Show a live preview of the floating lock-key indicator for `duration`,
    /// regardless of whether lock-key notifications are currently toggled off.
    pub fn preview(&self, language: Option<String>, duration: Duration) {
        self.show(
            LockKeyChange {
                key: openlogi_core::device::LockKey::CapsLock,
                engaged: true,
            },
            language,
            duration,
        );
    }

    /// Show `change` for `duration`, replacing the change on show.
    ///
    /// `language` is the configured UI locale, or `None` to follow the
    /// overlay host's.
    fn show(&self, change: LockKeyChange, language: Option<String>, duration: Duration) {
        let mut generation = 0;
        self.published.send_modify(|observation| {
            observation.generation = observation.generation.wrapping_add(1);
            observation.shown = Some(change);
            observation.language = language;
            generation = observation.generation;
        });
        let published = self.published.clone();
        tokio::spawn(async move {
            tokio::time::sleep(duration).await;
            // Compared under the cell's lock: a newer change moved the
            // generation, and its own task ends it.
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
    pub async fn observe(&self, since: Generation) -> LockKeyObservation {
        let mut receiver = self.published.subscribe();
        let changed = receiver.wait_for(|observation| observation.generation != since);
        match tokio::time::timeout(OBSERVE_HOLD, changed).await {
            Ok(Ok(observation)) => observation.clone(),
            Ok(Err(_)) | Err(_) => self.published.borrow().clone(),
        }
    }
}

/// Stateful deduplicator for legacy (`HID++ 1.0` / standalone `UsbHidOnly`)
/// keyboard lock-key fallback notifications (`VK_CAPITAL`, `VK_NUMLOCK`, `VK_SCROLL`).
#[derive(Clone, Debug, Default)]
pub struct LegacyLockKeyFallback {
    hidpp_4220_at: Option<Instant>,
    os_announced: Option<(LockKeyChange, Instant)>,
    known_state: [Option<bool>; 3],
}

impl LegacyLockKeyFallback {
    const fn slot(key: LockKey) -> usize {
        match key {
            LockKey::CapsLock => 0,
            LockKey::NumLock => 1,
            LockKey::ScrollLock => 2,
        }
    }

    /// Record an authoritative `0x4220` HID++ lock-key broadcast at `now`.
    ///
    /// Returns `false` when the OS keyboard-hook fallback already announced the
    /// exact same `change` within [`HIDPP_4220_SUPPRESS_WINDOW`] (`250 ms`), so
    /// dual-keyboard setups (`0x4220` + legacy keyboard) never double-announce
    /// when the OS hook beats the wireless `0x4220` report.
    pub fn record_hidpp_4220(&mut self, change: LockKeyChange, now: Instant) -> bool {
        self.hidpp_4220_at = Some(now);
        self.known_state[Self::slot(change.key)] = Some(change.engaged);
        if self.os_announced.is_some_and(|(prev, at)| {
            prev == change && now.saturating_duration_since(at) < HIDPP_4220_SUPPRESS_WINDOW
        }) {
            self.os_announced = None;
            return false;
        }
        true
    }

    /// Evaluate an OS keyboard-hook lock-key toggle read at `now`.
    ///
    /// Emits `Some(LockKeyChange)` only when the key's toggle state actually
    /// changed, `lock_key_notifications` is enabled, at least one paired
    /// non-`0x4220` Logitech keyboard is online, and no `0x4220` broadcast
    /// arrived within [`HIDPP_4220_SUPPRESS_WINDOW`].
    pub fn observe_os_toggle(
        &mut self,
        key: LockKey,
        engaged: bool,
        now: Instant,
        lock_key_notifications: bool,
        has_online_legacy_keyboard: bool,
    ) -> Option<LockKeyChange> {
        if !lock_key_notifications || !has_online_legacy_keyboard {
            return None;
        }
        if self
            .hidpp_4220_at
            .is_some_and(|last| now.saturating_duration_since(last) < HIDPP_4220_SUPPRESS_WINDOW)
        {
            return None;
        }
        let prev = self.known_state[Self::slot(key)].replace(engaged);
        if prev == Some(engaged) {
            return None;
        }
        let change = LockKeyChange { key, engaged };
        self.os_announced = Some((change, now));
        Some(change)
    }
}

#[cfg(test)]
mod tests;
