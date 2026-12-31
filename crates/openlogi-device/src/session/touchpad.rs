//! Volatile HID++ `0x6501 Gestures2` multi-finger touchpad gesture diversion
//! session (diverting 3- and 4-finger swipes/taps to software bindings and
//! restoring native reporting on teardown).

use std::sync::Arc;

use hidpp::{
    device::Device,
    feature::{
        CreatableFeature as _, EmittingFeature as _,
        gestures2::{
            CLICK_3_FINGER_GESTURE_ID, Gestures2Event, Gestures2Feature,
            SWIPE_3_FINGER_HORIZONTAL_GESTURE_ID, SWIPE_3_FINGER_VERTICAL_GESTURE_ID,
            SWIPE_4_FINGER_HORIZONTAL_GESTURE_ID, SWIPE_4_FINGER_VERTICAL_GESTURE_ID,
            TAP_3_FINGER_GESTURE_ID,
        },
    },
};
use openlogi_core::binding::GestureDirection;
use tokio::sync::{mpsc, watch};
use tracing::{debug, info};

use crate::SharedChannel;

const SWIPE_COMMIT_THRESHOLD: i32 = 40;

/// Accumulator decoding diverted `0x6501` 3/4-finger [`Gestures2Event`] deltas
/// into discrete [`GestureDirection`] triggers.
#[derive(Clone, Debug, Default)]
pub struct TouchpadMultifingerDecoder {
    accum_x: i32,
    accum_y: i32,
}

impl TouchpadMultifingerDecoder {
    /// Feed one diverted `0x6501` event and return a committed direction when crossed.
    pub fn feed(&mut self, event: Gestures2Event) -> Option<GestureDirection> {
        match event.gesture_id {
            TAP_3_FINGER_GESTURE_ID | CLICK_3_FINGER_GESTURE_ID => {
                self.accum_x = 0;
                self.accum_y = 0;
                Some(GestureDirection::Click)
            }
            SWIPE_3_FINGER_HORIZONTAL_GESTURE_ID | SWIPE_4_FINGER_HORIZONTAL_GESTURE_ID => {
                self.accum_x = self.accum_x.saturating_add(i32::from(event.dx));
                if self.accum_x >= SWIPE_COMMIT_THRESHOLD {
                    self.accum_x = 0;
                    Some(GestureDirection::Right)
                } else if self.accum_x <= -SWIPE_COMMIT_THRESHOLD {
                    self.accum_x = 0;
                    Some(GestureDirection::Left)
                } else {
                    None
                }
            }
            SWIPE_3_FINGER_VERTICAL_GESTURE_ID | SWIPE_4_FINGER_VERTICAL_GESTURE_ID => {
                self.accum_y = self.accum_y.saturating_add(i32::from(event.dy));
                if self.accum_y <= -SWIPE_COMMIT_THRESHOLD {
                    self.accum_y = 0;
                    Some(GestureDirection::Up)
                } else if self.accum_y >= SWIPE_COMMIT_THRESHOLD {
                    self.accum_y = 0;
                    Some(GestureDirection::Down)
                } else {
                    None
                }
            }
            _ => None,
        }
    }
}

/// Divert `0x6501` multi-finger gestures on `shared` while `divert_rx` is `true`,
/// emit decoded [`GestureDirection`]s to `sink`, and hand all diverted indices
/// back to native firmware on shutdown.
pub async fn run_touchpad_gesture_session(
    shared: SharedChannel,
    mut divert_rx: watch::Receiver<bool>,
    sink: mpsc::UnboundedSender<GestureDirection>,
    mut shutdown: watch::Receiver<bool>,
) {
    let index = shared.device_index();
    let Ok(device) = Device::new(Arc::clone(shared.channel()), index).await else {
        return;
    };
    let Ok(Some(info)) = device.root().get_feature(Gestures2Feature::ID).await else {
        return;
    };
    if crate::write_guard::assert_writable_feature(Gestures2Feature::ID, Some(info.typ)).is_err() {
        return;
    }

    let gestures = Gestures2Feature::new(Arc::clone(shared.channel()), index, info.index);
    let Ok(descriptors) = gestures.descriptors().await else {
        return;
    };
    let divert_indices: Vec<u16> = descriptors
        .into_iter()
        .filter(|d| d.is_multifinger_divertable())
        .filter_map(|d| d.diversion_index)
        .collect();
    if divert_indices.is_empty() {
        return;
    }

    let events = gestures.listen();
    let mut currently_diverted = false;
    let want_initial = *divert_rx.borrow_and_update();
    if want_initial {
        for &idx in &divert_indices {
            let _ = gestures.set_gesture_diverted(idx, true).await;
        }
        currently_diverted = true;
        info!(
            index,
            count = divert_indices.len(),
            "armed 0x6501 touchpad gesture session"
        );
    }

    let mut decoder = TouchpadMultifingerDecoder::default();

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
            changed = divert_rx.changed() => {
                if changed.is_ok() {
                    let want = *divert_rx.borrow_and_update();
                    if want != currently_diverted {
                        for &idx in &divert_indices {
                            let _ = gestures.set_gesture_diverted(idx, want).await;
                        }
                        currently_diverted = want;
                    }
                }
            }
            recv_res = events.recv() => {
                let Ok(ev) = recv_res else {
                    break;
                };
                if currently_diverted
                    && let Some(dir) = decoder.feed(ev)
                {
                    let _ = sink.send(dir);
                }
            }
        }
    }

    if currently_diverted {
        for &idx in &divert_indices {
            let _ = gestures.set_gesture_diverted(idx, false).await;
        }
        debug!(
            index,
            "restored 0x6501 touchpad multi-finger gestures to native mode"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multifinger_decoder_maps_tap_and_directional_swipes() {
        let mut dec = TouchpadMultifingerDecoder::default();
        assert_eq!(
            dec.feed(Gestures2Event {
                gesture_id: TAP_3_FINGER_GESTURE_ID,
                dx: 0,
                dy: 0,
            }),
            Some(GestureDirection::Click)
        );
        assert_eq!(
            dec.feed(Gestures2Event {
                gesture_id: SWIPE_3_FINGER_HORIZONTAL_GESTURE_ID,
                dx: 25,
                dy: 0,
            }),
            None
        );
        assert_eq!(
            dec.feed(Gestures2Event {
                gesture_id: SWIPE_3_FINGER_HORIZONTAL_GESTURE_ID,
                dx: 20,
                dy: 0,
            }),
            Some(GestureDirection::Right)
        );
        assert_eq!(
            dec.feed(Gestures2Event {
                gesture_id: SWIPE_3_FINGER_VERTICAL_GESTURE_ID,
                dx: 0,
                dy: -50,
            }),
            Some(GestureDirection::Up)
        );
    }
}
