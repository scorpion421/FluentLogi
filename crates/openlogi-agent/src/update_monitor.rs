//! Lightweight, opt-in periodic update-feed monitor for the background agent.
//!
//! Honors [`AppSettings::check_for_updates`] strictly: when `false`, zero
//! network requests are ever made and [`ObservableState::set_available_update`]
//! stays `None`. When `true`, probes the active channel's `latest.json` once
//! shortly after arming and then on the configured [`UpdateCheckInterval`]
//! cadence so headless system-tray sessions discover new releases without
//! restarting `FluentLogi.exe`.

use std::io::Read as _;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use openlogi_agent_core::observable::ObservableState;
use openlogi_agent_core::orchestrator::Orchestrator;
use openlogi_core::config::{AppSettings, UpdateCheckInterval};
use openlogi_core::update_feed::{
    UpdateChannel, effective_update_base_url, parse_manifest_newer_version,
};
use tokio::sync::{Mutex, watch};
use tracing::debug;

/// Maximum bytes read from `latest.json` to bound memory usage against malformed feeds.
const MAX_MANIFEST_BYTES: usize = 512 * 1024;
/// Global HTTP timeout per background manifest check.
const HTTP_TIMEOUT: Duration = Duration::from_secs(10);
/// Brief initial settle delay after agent arming so HID++ enumeration runs untouched first.
const INITIAL_SETTLE_DELAY: Duration = Duration::from_secs(2);

static CACHE_BUST_SEQ: AtomicU64 = AtomicU64::new(1);

/// Snapshot of user update-check preferences watched by the background loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct UpdateFeedPolicy {
    pub enabled: bool,
    pub channel: UpdateChannel,
    pub interval: UpdateCheckInterval,
}

impl UpdateFeedPolicy {
    #[must_use]
    pub fn from_settings(settings: &AppSettings) -> Self {
        Self {
            enabled: settings.check_for_updates,
            channel: UpdateChannel::followed(settings.update_channel, env!("CARGO_PKG_VERSION")),
            interval: settings.update_check_interval,
        }
    }
}

/// Handle owned by [`crate::server::AgentServer`] to drive and reconfigure the
/// background update-feed monitor.
pub(crate) struct UpdateFeedMonitor {
    observable: Arc<ObservableState>,
    policy_tx: watch::Sender<UpdateFeedPolicy>,
}

impl UpdateFeedMonitor {
    #[must_use]
    pub fn new(observable: Arc<ObservableState>) -> Arc<Self> {
        let (policy_tx, _) = watch::channel(UpdateFeedPolicy {
            enabled: false,
            channel: UpdateChannel::followed(None, env!("CARGO_PKG_VERSION")),
            interval: UpdateCheckInterval::default(),
        });
        Arc::new(Self {
            observable,
            policy_tx,
        })
    }

    /// Update the live policy after `config.toml` reloads.
    pub fn reconcile(&self, settings: &AppSettings) {
        let next = UpdateFeedPolicy::from_settings(settings);
        self.policy_tx.send_if_modified(|current| {
            if *current == next {
                false
            } else {
                *current = next;
                true
            }
        });
    }

    /// Start the background worker once the agent has armed.
    pub fn spawn_worker(self: &Arc<Self>, orchestrator: Arc<Mutex<Orchestrator>>) {
        let this = Arc::clone(self);
        let mut policy_rx = self.policy_tx.subscribe();
        tokio::spawn(async move {
            let initial = {
                let guard = orchestrator.lock().await;
                UpdateFeedPolicy::from_settings(guard.app_settings())
            };
            this.policy_tx.send_if_modified(|current| {
                if *current == initial {
                    false
                } else {
                    *current = initial;
                    true
                }
            });
            let _ = policy_rx.borrow_and_update();
            this.run_loop(initial, policy_rx).await;
        });
    }

    async fn run_loop(&self, mut policy: UpdateFeedPolicy, mut policy_rx: watch::Receiver<UpdateFeedPolicy>) {
        let mut settled = false;
        let mut check_due = policy.enabled;

        loop {
            if !policy.enabled {
                self.publish(None);
                if policy_rx.changed().await.is_err() {
                    return;
                }
                let next = *policy_rx.borrow_and_update();
                check_due = next.enabled;
                policy = next;
                continue;
            }

            if !settled {
                settled = true;
                tokio::select! {
                    () = tokio::time::sleep(INITIAL_SETTLE_DELAY) => {}
                    changed = policy_rx.changed() => {
                        if changed.is_err() {
                            return;
                        }
                        let next = *policy_rx.borrow_and_update();
                        check_due = next.enabled;
                        policy = next;
                        continue;
                    }
                }
            }

            if check_due {
                let channel = policy.channel;
                let base_url = effective_update_base_url();
                let outcome = tokio::task::spawn_blocking(move || {
                    probe_channel_manifest(base_url, channel, env!("CARGO_PKG_VERSION"))
                })
                .await;

                match outcome {
                    Ok(Ok(found)) => {
                        debug!(
                            channel = channel.as_str(),
                            available = found.as_deref().unwrap_or("none"),
                            "background update feed check completed"
                        );
                        self.publish(found);
                    }
                    Ok(Err(error)) => {
                        debug!(
                            channel = channel.as_str(),
                            %error,
                            "background update feed check skipped on transient error"
                        );
                    }
                    Err(join_err) => {
                        debug!(%join_err, "background update feed task aborted");
                    }
                }
            }

            if let Some(secs) = policy.interval.period_secs() {
                tokio::select! {
                    () = tokio::time::sleep(Duration::from_secs(secs)) => {
                        check_due = true;
                    }
                    changed = policy_rx.changed() => {
                        if changed.is_err() {
                            return;
                        }
                        let next = *policy_rx.borrow_and_update();
                        check_due = next.enabled && (!policy.enabled || next.channel != policy.channel);
                        policy = next;
                    }
                }
            } else {
                if policy_rx.changed().await.is_err() {
                    return;
                }
                let next = *policy_rx.borrow_and_update();
                check_due = next.enabled && (!policy.enabled || next.channel != policy.channel);
                policy = next;
            }
        }
    }

    fn publish(&self, available: Option<String>) {
        self.observable.set_available_update(available);
        #[cfg(target_os = "windows")]
        crate::tray_windows::request_icon_and_tooltip_refresh();
    }
}

/// Fetch `<base_url>/channels/<channel>/latest.json?cb=...` and return
/// `Ok(Some(version))` when a newer SemVer release is advertised.
pub(crate) fn probe_channel_manifest(
    base_url: &str,
    channel: UpdateChannel,
    running_version: &str,
) -> Result<Option<String>, String> {
    let url = cache_busted_manifest_url(&channel.manifest_url(base_url));
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(HTTP_TIMEOUT))
        .build();
    let agent: ureq::Agent = config.into();
    let response = agent
        .get(&url)
        .header("Cache-Control", "no-cache")
        .call()
        .map_err(|err| err.to_string())?;
    let mut body = String::new();
    response
        .into_body()
        .into_reader()
        .take((MAX_MANIFEST_BYTES + 1) as u64)
        .read_to_string(&mut body)
        .map_err(|err| err.to_string())?;
    if body.len() > MAX_MANIFEST_BYTES {
        return Err("update manifest exceeded 512 KiB safety limit".to_owned());
    }
    Ok(parse_manifest_newer_version(&body, running_version))
}

fn cache_busted_manifest_url(manifest_url: &str) -> String {
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    let seq = CACHE_BUST_SEQ.fetch_add(1, Ordering::Relaxed);
    let sep = if manifest_url.contains('?') { '&' } else { '?' };
    format!("{manifest_url}{sep}cb={now_ms}-{seq}")
}

#[cfg(test)]
mod tests {
    use std::io::{Read as _, Write as _};
    use std::net::TcpListener;

    use openlogi_core::update_feed::UpdateChannel;

    use super::{UpdateFeedPolicy, probe_channel_manifest};
    use openlogi_core::config::{AppSettings, UpdateCheckInterval};

    #[test]
    fn policy_derives_channel_and_interval_from_app_settings() {
        let mut settings = AppSettings::default();
        let policy = UpdateFeedPolicy::from_settings(&settings);
        assert!(!policy.enabled);
        assert_eq!(policy.interval, UpdateCheckInterval::Every6Hours);

        settings.check_for_updates = true;
        settings.update_channel = Some(UpdateChannel::Stable);
        settings.update_check_interval = UpdateCheckInterval::Daily;
        let updated = UpdateFeedPolicy::from_settings(&settings);
        assert!(updated.enabled);
        assert_eq!(updated.channel, UpdateChannel::Stable);
        assert_eq!(updated.interval, UpdateCheckInterval::Daily);
    }

    #[test]
    fn probe_channel_manifest_detects_newer_release_over_local_http() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("local addr");
        let server = std::thread::spawn(move || {
            for body in [
                r#"{"schema_version":1,"version":"v0.16.0-beta.2","assets":[]}"#,
                r#"{"schema_version":1,"version":"v0.16.0-beta.1","assets":[]}"#,
            ] {
                let (mut stream, _) = listener.accept().expect("accept request");
                let mut req = [0_u8; 1024];
                let _ = stream.read(&mut req);
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                stream.write_all(resp.as_bytes()).expect("write response");
            }
        });

        let base_url = format!("http://{addr}");
        let newer =
            probe_channel_manifest(&base_url, UpdateChannel::Beta, "0.16.0-beta.1").expect("probe");
        assert_eq!(newer.as_deref(), Some("0.16.0-beta.2"));

        let same =
            probe_channel_manifest(&base_url, UpdateChannel::Beta, "0.16.0-beta.1").expect("probe");
        assert_eq!(same, None);

        server.join().expect("server thread cleanly exits");
    }
}
