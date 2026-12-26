//! Volatile HID++ `0x4600 Crown` capture session (diverting rotation, press+turn,
//! short/long press, and capacitive tap/double-tap, then restoring native
//! `ReportingMode::Hid` on teardown).

use std::sync::Arc;

use hidpp::{
    device::Device,
    feature::{
        CreatableFeature as _, EmittingFeature as _,
        crown::{
            ActivityState, ButtonState, CrownEvent, CrownFeature, CrownGesture, CrownUpdate,
            RatchetMode, ReportingMode, SetCrownMode,
        },
    },
};
use openlogi_core::hid::CrownTactileMode;
use tokio::sync::{mpsc, watch};
use tracing::{debug, info};

use crate::SharedChannel;

/// High-level rotary or button gesture decoded from a diverted `0x4600 Crown`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CrownCapturedEvent {
    /// Stepped rotation (`steps < 0` counter-clockwise / left, `steps > 0` clockwise / right).
    Rotate {
        /// Signed step count (`!= 0`).
        steps: i16,
        /// Whether the physical Crown button was held during rotation (`Press + Turn`).
        pressed: bool,
    },
    /// Physical Crown button released before reaching the long-press threshold,
    /// without rotating during the press.
    ShortPress,
    /// Physical Crown button crossed the firmware long-press threshold.
    LongPress,
    /// Capacitive single tap on top of the Crown.
    Tap,
    /// Capacitive double tap on top of the Crown.
    DoubleTap,
    /// Capacitive touch contact on top of the Crown started (`true`) or ended (`false`).
    Touch {
        /// Whether fingers are currently touching the Crown.
        touching: bool,
    },
}

const FREE_SPIN_SLOTS_PER_STEP: i16 = 12;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum TouchContact {
    #[default]
    Idle,
    Touching,
}

/// Stateful decoder turning raw `0x4600` [`CrownUpdate`] frames into semantic
/// [`CrownCapturedEvent`]s.
#[derive(Clone, Debug, Default)]
pub struct CrownEventDecoder {
    tactile_mode: CrownTactileMode,
    slot_residual: i16,
    button_down: bool,
    long_fired: bool,
    rotated_while_pressed: bool,
    touch_contact: TouchContact,
}

impl CrownEventDecoder {
    /// Create a decoder tracking `tactile_mode`.
    #[must_use]
    pub fn new(tactile_mode: CrownTactileMode) -> Self {
        Self {
            tactile_mode,
            ..Default::default()
        }
    }

    /// Update the active tactile mode (`Ratchet` vs `FreeSpin`).
    pub fn set_tactile_mode(&mut self, mode: CrownTactileMode) {
        self.tactile_mode = mode;
        self.slot_residual = 0;
    }

    /// Consume one [`CrownUpdate`] frame and append zero or more semantic events.
    pub fn feed(&mut self, update: CrownUpdate, out: &mut Vec<CrownCapturedEvent>) {
        match update.touch {
            ActivityState::Start | ActivityState::Active
                if self.touch_contact == TouchContact::Idle =>
            {
                self.touch_contact = TouchContact::Touching;
                out.push(CrownCapturedEvent::Touch { touching: true });
            }
            ActivityState::Stop | ActivityState::Inactive
                if self.touch_contact == TouchContact::Touching =>
            {
                self.touch_contact = TouchContact::Idle;
                out.push(CrownCapturedEvent::Touch { touching: false });
            }
            _ => {}
        }

        match update.button {
            ButtonState::Press | ButtonState::ShortPressActive => {
                if !self.button_down {
                    self.button_down = true;
                    self.long_fired = false;
                    self.rotated_while_pressed = false;
                }
            }
            ButtonState::LongPress => {
                self.button_down = true;
                if !self.long_fired && !self.rotated_while_pressed {
                    self.long_fired = true;
                    out.push(CrownCapturedEvent::LongPress);
                }
            }
            ButtonState::LongPressActive => {
                self.button_down = true;
                self.long_fired = true;
            }
            ButtonState::Release => {
                if self.button_down && !self.long_fired && !self.rotated_while_pressed {
                    out.push(CrownCapturedEvent::ShortPress);
                }
                self.button_down = false;
                self.long_fired = false;
                self.rotated_while_pressed = false;
            }
            _ => {}
        }

        let steps = match self.tactile_mode {
            CrownTactileMode::Ratchet => {
                if update.relative_ratchet_rotation != 0 {
                    i16::from(update.relative_ratchet_rotation)
                } else {
                    self.quantize_slots(i16::from(update.relative_slot_rotation))
                }
            }
            CrownTactileMode::FreeSpin => {
                if update.relative_slot_rotation != 0 {
                    self.quantize_slots(i16::from(update.relative_slot_rotation))
                } else {
                    i16::from(update.relative_ratchet_rotation)
                }
            }
        };

        if steps != 0 {
            if self.button_down {
                self.rotated_while_pressed = true;
            }
            out.push(CrownCapturedEvent::Rotate {
                steps,
                pressed: self.button_down,
            });
        }

        match update.gesture {
            CrownGesture::Tap => out.push(CrownCapturedEvent::Tap),
            CrownGesture::DoubleTap => out.push(CrownCapturedEvent::DoubleTap),
            _ => {}
        }
    }

    fn quantize_slots(&mut self, delta_slots: i16) -> i16 {
        if delta_slots == 0 {
            return 0;
        }
        self.slot_residual = self.slot_residual.saturating_add(delta_slots);
        let steps = self.slot_residual / FREE_SPIN_SLOTS_PER_STEP;
        self.slot_residual %= FREE_SPIN_SLOTS_PER_STEP;
        steps
    }
}

const fn wire_ratchet(mode: CrownTactileMode) -> RatchetMode {
    match mode {
        CrownTactileMode::Ratchet => RatchetMode::Ratchet,
        CrownTactileMode::FreeSpin => RatchetMode::Free,
    }
}

/// Divert `0x4600 Crown` on `shared`, stream decoded [`CrownCapturedEvent`]s to
/// `sink`, follow live tactile-mode changes from `tactile_rx`, and restore
/// [`ReportingMode::Hid`] when `shutdown` becomes `true` or the channel closes.
pub async fn run_crown_capture_session(
    shared: SharedChannel,
    mut tactile_rx: watch::Receiver<CrownTactileMode>,
    sink: mpsc::UnboundedSender<CrownCapturedEvent>,
    mut shutdown: watch::Receiver<bool>,
) {
    let index = shared.device_index();
    let Ok(device) = Device::new(Arc::clone(shared.channel()), index).await else {
        return;
    };
    let Ok(Some(info)) = device.root().get_feature(CrownFeature::ID).await else {
        return;
    };
    if crate::write_guard::assert_writable_feature(CrownFeature::ID, Some(info.typ)).is_err() {
        return;
    }

    let crown = CrownFeature::new(Arc::clone(shared.channel()), index, info.index);
    let events = crown.listen();
    let initial_mode = *tactile_rx.borrow_and_update();

    if let Err(error) = crown
        .set_mode(SetCrownMode {
            diverting: Some(ReportingMode::Diverted),
            ratchet_mode: Some(wire_ratchet(initial_mode)),
            rotation_timeout: None,
            short_long_timeout: None,
            double_tap_speed: None,
        })
        .await
    {
        debug!(index, ?error, "could not divert 0x4600 Crown");
        return;
    }
    info!(index, ?initial_mode, "armed 0x4600 Crown capture session");

    let mut decoder = CrownEventDecoder::new(initial_mode);
    let mut batch = Vec::with_capacity(4);

    loop {
        if *shutdown.borrow() {
            break;
        }
        tokio::select! {
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    break;
                }
            }
            changed = tactile_rx.changed() => {
                if changed.is_ok() {
                    let next_mode = *tactile_rx.borrow_and_update();
                    decoder.set_tactile_mode(next_mode);
                    let _ = crown
                        .set_mode(SetCrownMode {
                            diverting: Some(ReportingMode::Diverted),
                            ratchet_mode: Some(wire_ratchet(next_mode)),
                            rotation_timeout: None,
                            short_long_timeout: None,
                            double_tap_speed: None,
                        })
                        .await;
                }
            }
            recv_res = events.recv() => {
                let Ok(CrownEvent::Update(update)) = recv_res else {
                    break;
                };
                batch.clear();
                decoder.feed(update, &mut batch);
                for ev in batch.drain(..) {
                    let _ = sink.send(ev);
                }
            }
        }
    }

    let _ = crown
        .set_mode(SetCrownMode {
            diverting: Some(ReportingMode::Hid),
            ratchet_mode: None,
            rotation_timeout: None,
            short_long_timeout: None,
            double_tap_speed: None,
        })
        .await;
    debug!(index, "restored 0x4600 Crown to native HID mode");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blank_update() -> CrownUpdate {
        CrownUpdate::default()
    }

    #[test]
    fn decoder_distinguishes_turn_press_turn_short_press_long_press_and_taps() {
        let mut dec = CrownEventDecoder::new(CrownTactileMode::Ratchet);
        let mut out = Vec::new();

        // Plain turn right (+2 ratchets).
        let mut u = blank_update();
        u.relative_ratchet_rotation = 2;
        dec.feed(u, &mut out);
        assert_eq!(
            out,
            vec![CrownCapturedEvent::Rotate {
                steps: 2,
                pressed: false
            }]
        );
        out.clear();

        // Short press without rotation fires ShortPress on Release.
        let mut down = blank_update();
        down.button = ButtonState::Press;
        dec.feed(down, &mut out);
        assert!(out.is_empty());
        let mut up = blank_update();
        up.button = ButtonState::Release;
        dec.feed(up, &mut out);
        assert_eq!(out, vec![CrownCapturedEvent::ShortPress]);
        out.clear();

        // Press + Turn suppresses ShortPress on Release.
        dec.feed(down, &mut out);
        let mut turn_held = blank_update();
        turn_held.button = ButtonState::ShortPressActive;
        turn_held.relative_ratchet_rotation = -1;
        dec.feed(turn_held, &mut out);
        dec.feed(up, &mut out);
        assert_eq!(
            out,
            vec![CrownCapturedEvent::Rotate {
                steps: -1,
                pressed: true
            }]
        );
        out.clear();

        // Long press + capacitive double tap.
        dec.feed(down, &mut out);
        let mut lp = blank_update();
        lp.button = ButtonState::LongPress;
        lp.gesture = CrownGesture::DoubleTap;
        dec.feed(lp, &mut out);
        dec.feed(up, &mut out);
        assert_eq!(
            out,
            vec![CrownCapturedEvent::LongPress, CrownCapturedEvent::DoubleTap]
        );
        out.clear();

        // Capacitive touch start -> ongoing (deduplicated) -> stop.
        let mut touch_start = blank_update();
        touch_start.touch = ActivityState::Start;
        dec.feed(touch_start, &mut out);
        let mut touch_active = blank_update();
        touch_active.touch = ActivityState::Active;
        dec.feed(touch_active, &mut out);
        let mut touch_stop = blank_update();
        touch_stop.touch = ActivityState::Stop;
        dec.feed(touch_stop, &mut out);
        assert_eq!(
            out,
            vec![
                CrownCapturedEvent::Touch { touching: true },
                CrownCapturedEvent::Touch { touching: false },
            ]
        );
    }
}
