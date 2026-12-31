//! Periodic change-reporting watcher loop shared by agent status watchers.

use std::fmt::Debug;
use std::thread;
use std::time::Duration;

use tokio::sync::mpsc;
use tracing::{debug, warn};

/// One periodic watcher, described where it is started.
#[derive(Clone, Copy, Debug)]
pub struct Poll {
    /// Thread name, and the tag this watcher's log lines carry.
    pub name: &'static str,
    /// Interval between consecutive samples.
    pub heartbeat: Duration,
    /// What stops working if the thread cannot start, phrased to complete
    /// `"could not spawn watcher - ..."`.
    pub degrades: &'static str,
}

/// Why a watcher takes a sample.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cause {
    /// The watcher just started.
    Start,
    /// An external change notification arrived.
    #[expect(dead_code, reason = "kept for cross-watcher Cause match symmetry")]
    Notification,
    /// Periodic heartbeat interval elapsed.
    Heartbeat,
}

impl Poll {
    /// Report what `read` returns whenever it differs from the last value sent.
    ///
    /// `read` runs on the watcher's own thread, once per wake, with the cause
    /// of that wake, and must not block for long.
    pub fn on_change<T, F>(self, mut read: F) -> mpsc::UnboundedReceiver<T>
    where
        T: Clone + PartialEq + Debug + Send + 'static,
        F: FnMut(Cause) -> T + Send + 'static,
    {
        let (tx, rx) = mpsc::unbounded_channel();
        let spawned = thread::Builder::new()
            .name(self.name.into())
            .spawn(move || {
                let mut last: Option<T> = None;
                let mut cause = Cause::Start;
                loop {
                    let current = read(cause);
                    if last.as_ref() != Some(&current) {
                        debug!(watcher = self.name, value = ?current, "changed");
                        if tx.send(current.clone()).is_err() {
                            debug!(watcher = self.name, "receiver dropped - exiting");
                            return;
                        }
                        last = Some(current);
                    }
                    thread::sleep(self.heartbeat);
                    cause = Cause::Heartbeat;
                    if tx.is_closed() {
                        debug!(watcher = self.name, "receiver dropped - exiting");
                        return;
                    }
                }
            });
        if let Err(error) = spawned {
            warn!(
                error = %error,
                watcher = self.name,
                "could not spawn watcher - {}",
                self.degrades
            );
        }
        rx
    }
}

/// A watcher for a platform where the answer cannot change: `value` is
/// reported once, and nothing follows it.
pub fn constant<T>(value: T) -> mpsc::UnboundedReceiver<T> {
    let (tx, rx) = mpsc::unbounded_channel();
    let _ = tx.send(value);
    rx
}

/// A watcher for a platform that has no such source: nothing is ever reported.
pub fn never<T>() -> mpsc::UnboundedReceiver<T> {
    mpsc::unbounded_channel().1
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Instant;

    fn drain<T>(rx: &mut mpsc::UnboundedReceiver<T>, want: usize) -> Vec<T> {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut seen = Vec::new();
        while seen.len() < want && Instant::now() < deadline {
            match rx.try_recv() {
                Ok(value) => seen.push(value),
                Err(_) => thread::sleep(Duration::from_millis(1)),
            }
        }
        seen
    }

    #[test]
    fn the_first_sample_is_reported_and_then_only_changes() {
        let samples = Mutex::new(vec![false, true, true, true, false].into_iter());
        let mut rx = Poll {
            name: "openlogi-test-watcher",
            heartbeat: Duration::from_millis(1),
            degrades: "the test learns nothing",
        }
        .on_change(move |_| {
            samples
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .next()
                .unwrap_or(false)
        });

        assert_eq!(drain(&mut rx, 3), vec![false, true, false]);
    }

    #[test]
    fn the_first_sample_is_the_start_and_later_ones_are_wakes() {
        let mut rx = Poll {
            name: "openlogi-test-watcher",
            heartbeat: Duration::from_millis(1),
            degrades: "the test learns nothing",
        }
        .on_change(|cause| cause == Cause::Start);
        assert_eq!(drain(&mut rx, 2), vec![true, false]);
    }

    #[test]
    fn the_thread_stops_sampling_once_the_receiver_is_gone() {
        let reads = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&reads);
        let rx = Poll {
            name: "openlogi-test-watcher",
            heartbeat: Duration::from_millis(1),
            degrades: "the test learns nothing",
        }
        .on_change(move |_| counter.fetch_add(1, Ordering::AcqRel));
        thread::sleep(Duration::from_millis(20));
        drop(rx);

        thread::sleep(Duration::from_millis(50));
        let after_drop = reads.load(Ordering::Acquire);
        thread::sleep(Duration::from_millis(50));
        assert_eq!(
            reads.load(Ordering::Acquire),
            after_drop,
            "a watcher nobody listens to keeps sampling"
        );
    }

    #[test]
    fn a_constant_watcher_reports_once() {
        let mut rx = constant(true);
        assert_eq!(drain(&mut rx, 1), vec![true]);
        rx.try_recv().unwrap_err();
    }

    #[test]
    fn a_never_watcher_reports_nothing() {
        let mut rx = never::<bool>();
        rx.try_recv().unwrap_err();
    }
}
