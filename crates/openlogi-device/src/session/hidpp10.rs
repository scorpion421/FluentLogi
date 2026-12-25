//! Volatile HID++ 1.0 notification capture session for legacy Unifying/Nano
//! mice, trackballs, and keyboards (`Performance MX`, `Anywhere MX`, `M705`,
//! `M570`, `M510`, `K800`, `K350`, `K520`, `MK710`).
//!
//! Enables only the requested bits in registers `0x00` (`ENABLE_REPORTS`) and
//! `0x01` (`ENABLE_INDIVIDUAL_FEATURES`), streams decoded press/release edge
//! transitions to a channel sink, and restores the saved flag bits on teardown.

use std::time::Duration;

use hidpp::register::notifications::{
    Hidpp10Notification, decode_hidpp10_notification, read_feature_flags, read_report_flags,
    update_feature_flags, update_report_flags, write_feature_flags, write_report_flags,
};
use tokio::sync::{mpsc, watch};
use tracing::{debug, info};

use crate::SharedChannel;

/// Poll interval used to observe an underlying transport disconnect while idle.
const DISCONNECT_POLL_INTERVAL: Duration = Duration::from_millis(250);

/// Which HID++ 1.0 notification categories a capture session should divert.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Hidpp10CaptureWanted {
    /// Divert extra mouse buttons (`sub_id` `0x02` / `0x06` / `0x49`) via
    /// register `0x00` `EXTRA_MOUSE_BUTTONS` and register `0x01` `SPECIAL_BUTTONS`.
    pub extra_mouse_buttons: bool,
    /// Divert keyboard F-key / hotkey bitmasks (`sub_id` `0x04`) via register
    /// `0x00` `F_KEYS` and register `0x01` `SPECIAL_BUTTONS`.
    pub f_keys: bool,
}

impl Hidpp10CaptureWanted {
    /// Whether no notification categories were requested.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        !self.extra_mouse_buttons && !self.f_keys
    }
}

/// Physical press or release edge decoded from an unsolicited HID++ 1.0 notification.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Hidpp10ButtonEvent {
    /// Extra mouse button bitmask (`1 << bit`) transitioned from up to down.
    MouseButtonPressed(u16),
    /// Extra mouse button bitmask (`1 << bit`) transitioned from down to up.
    MouseButtonReleased(u16),
    /// Diverted keyboard F-key / hotkey bit index (`0..32`) transitioned from up to down.
    FKeyPressed(u8),
    /// Diverted keyboard F-key / hotkey bit index (`0..32`) transitioned from down to up.
    FKeyReleased(u8),
}

/// Stateful edge detector translating HID++ 1.0 bitmask snapshots into balanced
/// [`Hidpp10ButtonEvent`] press and release transitions.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Hidpp10EventDecoder {
    mouse_mask: u16,
    fkey_mask: u32,
}

impl Hidpp10EventDecoder {
    /// Create a fresh decoder with all buttons and keys initially released.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            mouse_mask: 0,
            fkey_mask: 0,
        }
    }

    /// Diff one decoded [`Hidpp10Notification`] against the held state, pushing
    /// releases before presses into `out` when permitted by `wanted`.
    pub fn feed(
        &mut self,
        notification: Hidpp10Notification,
        wanted: Hidpp10CaptureWanted,
        out: &mut Vec<Hidpp10ButtonEvent>,
    ) {
        match notification {
            Hidpp10Notification::ExtraMouseButtons { buttons, .. }
                if wanted.extra_mouse_buttons =>
            {
                let next = u16::from_le_bytes(buttons);
                let released = self.mouse_mask & !next;
                let pressed = !self.mouse_mask & next;
                for bit in 0u16..16 {
                    let mask = 1u16 << bit;
                    if released & mask != 0 {
                        out.push(Hidpp10ButtonEvent::MouseButtonReleased(mask));
                    }
                }
                for bit in 0u16..16 {
                    let mask = 1u16 << bit;
                    if pressed & mask != 0 {
                        out.push(Hidpp10ButtonEvent::MouseButtonPressed(mask));
                    }
                }
                self.mouse_mask = next;
            }
            Hidpp10Notification::FKeys { mask: next, .. } if wanted.f_keys => {
                let released = self.fkey_mask & !next;
                let pressed = !self.fkey_mask & next;
                for bit in 0u8..32 {
                    let mask = 1u32 << bit;
                    if released & mask != 0 {
                        out.push(Hidpp10ButtonEvent::FKeyReleased(bit));
                    }
                }
                for bit in 0u8..32 {
                    let mask = 1u32 << bit;
                    if pressed & mask != 0 {
                        out.push(Hidpp10ButtonEvent::FKeyPressed(bit));
                    }
                }
                self.fkey_mask = next;
            }
            _ => {}
        }
    }
}

/// Enable the requested HID++ 1.0 `0x00`/`0x01` notification flags on `shared`,
/// stream decoded [`Hidpp10ButtonEvent`] edges to `sink` until `shutdown` becomes
/// `true` or the channel disconnects, and restore the saved flag bits on exit.
pub async fn run_hidpp10_capture_session(
    shared: SharedChannel,
    wanted: Hidpp10CaptureWanted,
    sink: mpsc::UnboundedSender<Hidpp10ButtonEvent>,
    mut shutdown: watch::Receiver<bool>,
) {
    if wanted.is_empty() {
        return;
    }
    let chan = shared.channel();
    let index = shared.device_index();

    let (raw_tx, mut raw_rx) = mpsc::unbounded_channel();
    let listener = chan.add_msg_listener_guarded(move |raw, matched| {
        if !matched
            && let Some(notif) = decode_hidpp10_notification(&raw, index)
        {
            let _ = raw_tx.send(notif);
        }
    });

    let Ok(saved_reports) = read_report_flags(chan, index).await else {
        debug!(index, "could not read HID++ 1.0 register 0x00 for capture");
        return;
    };
    let mut target_reports = saved_reports;
    if wanted.extra_mouse_buttons {
        target_reports.set_extra_mouse_buttons(true);
    }
    if wanted.f_keys {
        target_reports.set_f_keys(true);
    }
    if target_reports != saved_reports
        && let Err(error) = write_report_flags(chan, index, target_reports).await
    {
        debug!(index, ?error, "could not enable HID++ 1.0 register 0x00 flags");
        return;
    }

    // Register 0x01 is optional on some early HID++ 1.0 peripherals.
    let saved_special_buttons = match read_feature_flags(chan, index).await {
        Ok(saved_feat) => {
            let next_feat = saved_feat.with_special_buttons(true);
            if next_feat == saved_feat {
                None
            } else if write_feature_flags(chan, index, next_feat).await.is_ok() {
                Some(saved_feat.special_buttons())
            } else {
                None
            }
        }
        Err(_) => None,
    };

    info!(index, ?wanted, "armed HID++ 1.0 notification capture session");
    let mut decoder = Hidpp10EventDecoder::new();
    let mut batch = Vec::with_capacity(4);

    loop {
        if *shutdown.borrow() || !chan.is_connected() {
            break;
        }
        tokio::select! {
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    break;
                }
            }
            maybe_notif = raw_rx.recv() => {
                let Some(notif) = maybe_notif else {
                    break;
                };
                batch.clear();
                decoder.feed(notif, wanted, &mut batch);
                if batch.drain(..).any(|ev| sink.send(ev).is_err()) {
                    break;
                }
            }
            () = tokio::time::sleep(DISCONNECT_POLL_INTERVAL) => {
                if !chan.is_connected() {
                    break;
                }
            }
        }
    }

    if chan.is_connected() {
        if let Some(orig_special) = saved_special_buttons {
            let _ = update_feature_flags(chan, index, |flags| {
                flags.with_special_buttons(orig_special)
            })
            .await;
        }
        let _ = update_report_flags(chan, index, |mut flags| {
            if wanted.extra_mouse_buttons {
                flags.set_extra_mouse_buttons(saved_reports.extra_mouse_buttons());
            }
            if wanted.f_keys {
                flags.set_f_keys(saved_reports.f_keys());
            }
            flags
        })
        .await;
    }
    drop(listener);
    debug!(index, "restored HID++ 1.0 notification flags");
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::DeviceRoute;
    use crate::channel::scripted::{ScriptedRawHidChannel, scripted_channel};

    #[tokio::test]
    async fn session_enables_flags_decodes_press_release_transitions_and_restores_on_stop() {
        let reg00 = Arc::new(Mutex::new([0x10_u8, 0x01, 0xaa])); // BATTERY_STATUS | WIRELESS
        let reg01 = Arc::new(Mutex::new([0x40_u8, 0x01, 0x00])); // SCROLL_ACCEL | BUTTONS_SWAP
        let r0 = Arc::clone(&reg00);
        let r1 = Arc::clone(&reg01);

        let (raw, _handle) = ScriptedRawHidChannel::with_dynamic_responder(move |req| {
            if req.len() < 7 || req[0] != 0x10 {
                return None;
            }
            match (req[2], req[3]) {
                (0x81, 0x00) => {
                    let c = *r0.lock().expect("r0");
                    Some(vec![0x10, req[1], 0x81, 0x00, c[0], c[1], c[2]])
                }
                (0x80, 0x00) => {
                    r0.lock().expect("r0").copy_from_slice(&req[4..7]);
                    Some(vec![0x10, req[1], 0x80, 0x00, 0, 0, 0])
                }
                (0x81, 0x01) => {
                    let c = *r1.lock().expect("r1");
                    Some(vec![0x10, req[1], 0x81, 0x01, c[0], c[1], c[2]])
                }
                (0x80, 0x01) => {
                    r1.lock().expect("r1").copy_from_slice(&req[4..7]);
                    Some(vec![0x10, req[1], 0x80, 0x01, 0, 0, 0])
                }
                _ => None,
            }
        });
        let incoming_tx = raw.incoming_sender();
        let shared = SharedChannel::new(
            scripted_channel(raw).await,
            DeviceRoute::Unifying {
                receiver_uid: "DA2699E1".into(),
                slot: 1,
            },
        );

        let (sink, mut events) = mpsc::unbounded_channel();
        let (stop_tx, stop_rx) = watch::channel(false);
        let session = tokio::spawn(run_hidpp10_capture_session(
            shared,
            Hidpp10CaptureWanted {
                extra_mouse_buttons: true,
                f_keys: true,
            },
            sink,
            stop_rx,
        ));

        // Wait briefly for the initial register writes to land.
        for _ in 0..50 {
            if reg00.lock().expect("r0")[0] & 0x48 == 0x48
                && reg01.lock().expect("r1")[0] & 0x02 == 0x02
            {
                break;
            }
            tokio::task::yield_now().await;
        }
        assert_eq!(*reg00.lock().expect("r0"), [0x58, 0x01, 0xaa]);
        assert_eq!(*reg01.lock().expect("r1"), [0x42, 0x01, 0x00]);

        // Extra mouse buttons: press 0x0008, chord 0x0018, release 0x0008, release all.
        incoming_tx
            .send(vec![0x10, 0x01, 0x49, 0x08, 0x00, 0x00, 0x00])
            .expect("inject press 0x08");
        incoming_tx
            .send(vec![0x10, 0x01, 0x49, 0x18, 0x00, 0x00, 0x00])
            .expect("inject chord 0x18");
        incoming_tx
            .send(vec![0x10, 0x01, 0x49, 0x10, 0x00, 0x00, 0x00])
            .expect("inject release 0x08");
        incoming_tx
            .send(vec![0x10, 0x01, 0x49, 0x00, 0x00, 0x00, 0x00])
            .expect("inject release 0x10");

        // F-key bit 2 (F3) press and release.
        incoming_tx
            .send(vec![0x10, 0x01, 0x04, 0x04, 0x00, 0x00, 0x00])
            .expect("inject F3 press");
        incoming_tx
            .send(vec![0x10, 0x01, 0x04, 0x00, 0x00, 0x00, 0x00])
            .expect("inject F3 release");

        let mut received = Vec::new();
        for _ in 0..6 {
            let ev = tokio::time::timeout(Duration::from_secs(2), events.recv())
                .await
                .expect("event within budget")
                .expect("event present");
            received.push(ev);
        }
        assert_eq!(
            received,
            vec![
                Hidpp10ButtonEvent::MouseButtonPressed(0x0008),
                Hidpp10ButtonEvent::MouseButtonPressed(0x0010),
                Hidpp10ButtonEvent::MouseButtonReleased(0x0008),
                Hidpp10ButtonEvent::MouseButtonReleased(0x0010),
                Hidpp10ButtonEvent::FKeyPressed(2),
                Hidpp10ButtonEvent::FKeyReleased(2),
            ]
        );

        stop_tx.send_replace(true);
        session.await.expect("session joins cleanly");

        // Saved 0x00 and 0x01 flags are restored with unrelated bits intact.
        assert_eq!(*reg00.lock().expect("r0"), [0x10, 0x01, 0xaa]);
        assert_eq!(*reg01.lock().expect("r1"), [0x40, 0x01, 0x00]);
    }
}
