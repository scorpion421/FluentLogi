//! `fluentlogi panic-reset` - emergency recovery to undivert controls, unlock
//! disabled keys, and enter or exit passive safe mode.
//!
//! When the background agent is running, this command routes through IPC so the
//! agent cancels held inputs/macros, sanitizes every connected device, and
//! enters passive safe mode (`--resume` exits safe mode and rearms bindings).
//! When the agent is unreachable and `--resume` is not set, it falls back
//! directly to HID++ enumeration and `sanitize_orphaned_diversions(&route, true)`
//! on every online device so CLI emergency recovery still works after a crash.

use std::io::{self, Write};

use anyhow::{Context as _, Result, anyhow, bail};
use clap::Args;
use openlogi_core::device::DeviceInventory;
use openlogi_core::hid::DeviceRoute;
use openlogi_ipc::AgentClient;
use openlogi_ipc::client::ConnectError;
use tarpc::context;

use crate::agent::{self, CallFailure};

/// Arguments for `fluentlogi panic-reset`.
#[derive(Debug, Args)]
pub struct PanicResetArgs {
    /// Exit emergency passive safe mode on the running agent and rearm configured bindings.
    #[arg(long)]
    pub resume: bool,
}

/// Run the emergency panic reset or resume from passive safe mode.
pub async fn run(args: PanicResetArgs) -> Result<()> {
    let connection = agent::connect().await;
    let mut stdout = io::stdout();
    let mut stderr = io::stderr();

    if args.resume {
        return execute_resume(connection, &mut stdout).await;
    }

    match connection {
        Ok(client) => execute_agent_panic(&client, &mut stdout).await,
        Err(connect_error) => {
            writeln!(
                stderr,
                "note: running agent is not reachable ({connect_error}); falling back to direct HID++ recovery"
            )?;
            execute_direct_panic(&mut stdout, &mut stderr).await
        }
    }
}

async fn execute_resume(
    connection: Result<AgentClient, ConnectError>,
    out: &mut impl Write,
) -> Result<()> {
    let client = connection.context(
        "panic-reset --resume requires a running, compatible FluentLogi agent; start the agent or omit --resume for direct hardware recovery",
    )?;
    agent::call(client.resume_from_panic(context::current()))
        .await
        .map_err(call_error)?
        .map_err(|message| anyhow!("running agent refused to resume from safe mode: {message}"))?;
    writeln!(
        out,
        "[OK] Exited emergency passive safe mode; the running agent rearmed configured bindings."
    )?;
    Ok(())
}

async fn execute_agent_panic(client: &AgentClient, out: &mut impl Write) -> Result<()> {
    let sanitized = agent::call(client.panic_reset_all(context::current()))
        .await
        .map_err(call_error)?
        .map_err(|message| anyhow!("running agent panic reset failed: {message}"))?;
    writeln!(
        out,
        "[OK] Emergency panic reset complete via running agent: sanitized {sanitized} device route(s) and entered passive safe mode."
    )?;
    writeln!(
        out,
        "Run `fluentlogi panic-reset --resume` to exit passive safe mode and rearm configured bindings."
    )?;
    Ok(())
}

async fn execute_direct_panic(out: &mut impl Write, err_out: &mut impl Write) -> Result<()> {
    #[cfg(target_os = "macos")]
    super::input_monitoring::request().await?;

    let inventories = openlogi_hid::enumerate()
        .await
        .context("failed to enumerate HID++ devices for direct panic reset")?;
    let targets = online_routes(&inventories);

    if targets.is_empty() {
        writeln!(out, "No online HID++ devices found to sanitize.")?;
        return Ok(());
    }

    let mut sanitized_devices = 0usize;
    let mut total_controls_reset = 0u32;
    let mut failures = Vec::new();

    for (route, name) in targets {
        match openlogi_hid::sanitize_orphaned_diversions(&route, true).await {
            Ok(cleared) => {
                sanitized_devices += 1;
                total_controls_reset = total_controls_reset.saturating_add(u32::from(cleared));
                writeln!(
                    out,
                    "  [OK] {name} ({route}): reset {cleared} control(s), restored native wheels, and unlocked disabled keys"
                )?;
            }
            Err(error) => {
                writeln!(err_out, "  [ERR] {name} ({route}): {error}")?;
                failures.push(format!("{name} ({route}): {error}"));
            }
        }
    }

    writeln!(
        out,
        "Direct panic reset finished: sanitized {sanitized_devices} device(s) ({total_controls_reset} control(s) reset), {} failure(s).",
        failures.len()
    )?;

    if !failures.is_empty() {
        bail!(
            "direct panic reset failed on {} device(s):\n  - {}",
            failures.len(),
            failures.join("\n  - ")
        );
    }
    Ok(())
}

fn online_routes(inventories: &[DeviceInventory]) -> Vec<(DeviceRoute, String)> {
    let mut routes = Vec::new();
    for inventory in inventories {
        for paired in inventory.paired.iter().filter(|device| device.online) {
            let Some(route) = DeviceRoute::for_slot(inventory, paired.slot) else {
                continue;
            };
            if matches!(route, DeviceRoute::RawHid { .. }) {
                continue;
            }
            if routes.iter().any(|(existing, _)| existing == &route) {
                continue;
            }
            let name = paired
                .codename
                .clone()
                .unwrap_or_else(|| format!("Slot {}", paired.slot));
            routes.push((route, name));
        }
    }
    routes
}

fn call_error(failure: CallFailure) -> anyhow::Error {
    match failure {
        CallFailure::TimedOut => anyhow!("running agent timed out during panic-reset call"),
        CallFailure::Disconnected => anyhow!("running agent disconnected during panic-reset call"),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::future::pending;
    use std::sync::{Arc, Mutex};

    use openlogi_core::device::{DeviceKind, PairedDevice, ReceiverInfo};
    use openlogi_ipc::testing::in_memory_agent;
    use openlogi_ipc::{AgentRequest, AgentResponse};

    use super::*;

    type Step = Box<dyn FnOnce(AgentRequest) -> AgentResponse + Send>;

    fn scripted_client(steps: Vec<Step>) -> (AgentClient, Arc<Mutex<VecDeque<Step>>>) {
        let queue = Arc::new(Mutex::new(VecDeque::from(steps)));
        let calls = queue.clone();
        let client = in_memory_agent(
            move |request| {
                let step = calls.lock().unwrap().pop_front().expect("unexpected RPC");
                let response = step(request);
                Box::pin(async move { Ok(response) })
            },
            pending(),
        );
        (client, queue)
    }

    #[tokio::test]
    async fn agent_panic_reset_calls_panic_reset_all_and_reports_count() {
        let (client, remaining) = scripted_client(vec![Box::new(|request| {
            assert!(matches!(request, AgentRequest::PanicResetAll {}));
            AgentResponse::PanicResetAll(Ok(2))
        })]);
        let mut out = Vec::new();

        execute_agent_panic(&client, &mut out)
            .await
            .expect("panic reset succeeds");
        assert!(remaining.lock().unwrap().is_empty());

        let text = String::from_utf8(out).expect("utf-8 output");
        assert!(text.contains("sanitized 2 device route(s)"));
        assert!(text.contains("fluentlogi panic-reset --resume"));
    }

    #[tokio::test]
    async fn resume_calls_resume_from_panic_and_requires_running_agent() {
        let (client, remaining) = scripted_client(vec![Box::new(|request| {
            assert!(matches!(request, AgentRequest::ResumeFromPanic {}));
            AgentResponse::ResumeFromPanic(Ok(()))
        })]);
        let mut out = Vec::new();

        execute_resume(Ok(client), &mut out)
            .await
            .expect("resume succeeds");
        assert!(remaining.lock().unwrap().is_empty());
        let text = String::from_utf8(out).expect("utf-8 output");
        assert!(text.contains("Exited emergency passive safe mode"));

        let mut err_out = Vec::new();
        let err = execute_resume(
            Err(ConnectError::Endpoint(io::Error::from(
                io::ErrorKind::NotFound,
            ))),
            &mut err_out,
        )
        .await
        .expect_err("resume without running agent must fail");
        assert!(err.to_string().contains("panic-reset --resume requires"));
        assert!(err_out.is_empty());
    }

    #[test]
    fn online_routes_deduplicates_and_skips_offline_or_unaddressable_devices() {
        let inventories = vec![
            DeviceInventory {
                receiver: ReceiverInfo {
                    name: "Bolt".into(),
                    vendor_id: 0x046d,
                    product_id: 0xc548,
                    unique_id: Some("bolt-1".into()),
                },
                paired: vec![
                    PairedDevice {
                        slot: 1,
                        codename: Some("MX Master 3S".into()),
                        wpid: None,
                        kind: DeviceKind::Mouse,
                        online: true,
                        battery: None,
                        model_info: None,
                        capabilities: None,
                        settings_revision: 0,
                        hidpp10: false,
                        divertable_cids: Vec::new(),
                        physical_layout: None,
                    },
                    PairedDevice {
                        slot: 2,
                        codename: Some("Offline Keyboard".into()),
                        wpid: None,
                        kind: DeviceKind::Keyboard,
                        online: false,
                        battery: None,
                        model_info: None,
                        capabilities: None,
                        settings_revision: 0,
                        hidpp10: false,
                        divertable_cids: Vec::new(),
                        physical_layout: None,
                    },
                ],
            },
            DeviceInventory {
                receiver: ReceiverInfo {
                    name: "Bolt".into(),
                    vendor_id: 0x046d,
                    product_id: 0xc548,
                    unique_id: Some("bolt-1".into()),
                },
                paired: vec![PairedDevice {
                    slot: 1,
                    codename: Some("MX Master 3S".into()),
                    wpid: None,
                    kind: DeviceKind::Mouse,
                    online: true,
                    battery: None,
                    model_info: None,
                    capabilities: None,
                    settings_revision: 0,
                    hidpp10: false,
                    divertable_cids: Vec::new(),
                    physical_layout: None,
                }],
            },
        ];

        let routes = online_routes(&inventories);
        assert_eq!(routes.len(), 1);
        assert_eq!(routes[0].1, "MX Master 3S");
    }
}
