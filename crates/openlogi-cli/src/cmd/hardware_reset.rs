//! `fluentlogi hardware-reset` - restore mutable HID++ device state (`0x1b04`,
//! `0x1c00`, `0x4521`, `0x4522`, `0x2121`, `0x2150`) to factory defaults.
//!
//! Routes through the running agent when reachable, and falls back to direct
//! `openlogi_hid::enumerate` + `openlogi_hid::factory_reset_hardware` when the
//! agent is offline so hardware recovery works without the background service.

use std::io::{self, Write};

use anyhow::{Context as _, Result, anyhow, bail};
use clap::Args;
use openlogi_core::device::DeviceInventory;
use openlogi_core::hid::{DeviceRoute, HardwareResetReport};
use openlogi_ipc::{AgentClient, InventoryHealth};
use tarpc::context;

use crate::agent::{self, CallFailure};

/// Arguments for `fluentlogi hardware-reset`.
#[derive(Debug, Args)]
pub struct HardwareResetArgs {
    /// Target one online device by case-insensitive name substring or exact rendered route.
    #[arg(long, value_name = "SELECTOR", conflicts_with = "all")]
    pub device: Option<String>,

    /// Reset every online HID++ device.
    #[arg(long, conflicts_with = "device")]
    pub all: bool,
}

/// One addressable online HID++ device candidate.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Candidate {
    route: DeviceRoute,
    name: String,
}

/// Reset mutable hardware state on the selected device(s).
pub async fn run(args: HardwareResetArgs) -> Result<()> {
    let mut stdout = io::stdout();
    let mut stderr = io::stderr();

    match agent::connect().await {
        Ok(client) => execute_via_agent(&client, &args, &mut stdout, &mut stderr).await,
        Err(connect_error) => {
            writeln!(
                stderr,
                "note: running agent is not reachable ({connect_error}); resetting hardware directly"
            )?;
            execute_direct(&args, &mut stdout, &mut stderr).await
        }
    }
}

async fn execute_via_agent(
    client: &AgentClient,
    args: &HardwareResetArgs,
    out: &mut impl Write,
    err_out: &mut impl Write,
) -> Result<()> {
    let snapshot = agent::snapshot(client).await?;
    if snapshot.status.inventory != InventoryHealth::Ready {
        bail!("agent inventory is not ready; wait for FluentLogi to finish scanning and try again");
    }
    let targets = select_targets(&snapshot.inventory, args.device.as_deref(), args.all)?;
    let mut failures = Vec::new();

    for target in targets {
        let outcome =
            agent::call(client.factory_reset_hardware(context::current(), target.route.clone()))
                .await
                .map_err(call_error)
                .and_then(|reply| reply.map_err(anyhow::Error::from));

        match outcome {
            Ok(report) => print_report(out, &target.name, &target.route, &report)?,
            Err(error) => {
                writeln!(err_out, "[ERR] {} ({}): {error}", target.name, target.route)?;
                failures.push(format!("{} ({}): {error}", target.name, target.route));
            }
        }
    }

    if !failures.is_empty() {
        bail!(
            "hardware reset failed on {} device(s):\n  - {}",
            failures.len(),
            failures.join("\n  - ")
        );
    }
    Ok(())
}

async fn execute_direct(
    args: &HardwareResetArgs,
    out: &mut impl Write,
    err_out: &mut impl Write,
) -> Result<()> {
    #[cfg(target_os = "macos")]
    super::input_monitoring::request().await?;

    let inventories = openlogi_hid::enumerate()
        .await
        .context("failed to enumerate HID++ devices for direct hardware reset")?;
    let targets = select_targets(&inventories, args.device.as_deref(), args.all)?;
    let mut failures = Vec::new();

    for target in targets {
        match openlogi_hid::factory_reset_hardware(&target.route).await {
            Ok(report) => print_report(out, &target.name, &target.route, &report)?,
            Err(error) => {
                writeln!(err_out, "[ERR] {} ({}): {error}", target.name, target.route)?;
                failures.push(format!("{} ({}): {error}", target.name, target.route));
            }
        }
    }

    if !failures.is_empty() {
        bail!(
            "hardware reset failed on {} device(s):\n  - {}",
            failures.len(),
            failures.join("\n  - ")
        );
    }
    Ok(())
}

fn select_targets(
    inventories: &[DeviceInventory],
    selector: Option<&str>,
    all: bool,
) -> Result<Vec<Candidate>> {
    let candidates = collect_candidates(inventories);
    if candidates.is_empty() {
        bail!("no online HID++ device found; ensure a Logitech device is connected and awake");
    }

    if all {
        return Ok(deduplicate_routes(candidates));
    }

    let Some(selector) = selector else {
        return match candidates.as_slice() {
            [only] => Ok(vec![only.clone()]),
            _ => bail!(
                "multiple online HID++ devices found; pass --device <selector> or --all.\nOnline devices:\n{}",
                format_candidates(&candidates)
            ),
        };
    };

    let needle = selector.trim();
    if needle.is_empty() {
        bail!("--device selector must not be empty");
    }

    // Exact rendered route matches take priority over fuzzy name matching.
    let exact_routes: Vec<&Candidate> = candidates
        .iter()
        .filter(|candidate| candidate.route.to_string() == needle)
        .collect();
    let chosen = if exact_routes.is_empty() {
        let lower = needle.to_lowercase();
        let matches: Vec<&Candidate> = candidates
            .iter()
            .filter(|candidate| candidate.name.to_lowercase().contains(&lower))
            .collect();
        match matches.as_slice() {
            [] => bail!(
                "no online device matches `--device {needle}`.\nOnline devices:\n{}",
                format_candidates(&candidates)
            ),
            [only] => *only,
            several => {
                let mut exact_names = several
                    .iter()
                    .filter(|candidate| candidate.name.to_lowercase() == lower);
                match (exact_names.next(), exact_names.next()) {
                    (Some(only), None) => *only,
                    _ => bail!(
                        "several online devices match `--device {needle}`:\n{}\nPass a more specific name, exact route, or --all.",
                        format_candidate_refs(several)
                    ),
                }
            }
        }
    } else {
        match exact_routes.as_slice() {
            [only] => *only,
            several => bail!(
                "several online devices share the route `{needle}`:\n{}",
                format_candidate_refs(several)
            ),
        }
    };

    let sharing: Vec<&Candidate> = candidates
        .iter()
        .filter(|candidate| candidate.route == chosen.route)
        .collect();
    if sharing.len() > 1 {
        bail!(
            "several online devices share the route {}:\n{}\nRefusing to reset an ambiguous route; use --all to reset every device.",
            chosen.route,
            format_candidate_refs(&sharing)
        );
    }

    Ok(vec![chosen.clone()])
}

fn collect_candidates(inventories: &[DeviceInventory]) -> Vec<Candidate> {
    let mut candidates = Vec::new();
    for inventory in inventories {
        for paired in inventory.paired.iter().filter(|device| device.online) {
            let Some(route) = DeviceRoute::for_slot(inventory, paired.slot) else {
                continue;
            };
            if matches!(route, DeviceRoute::RawHid { .. }) {
                continue;
            }
            let name = paired
                .codename
                .clone()
                .unwrap_or_else(|| format!("Slot {}", paired.slot));
            candidates.push(Candidate { route, name });
        }
    }
    candidates
}

fn deduplicate_routes(candidates: Vec<Candidate>) -> Vec<Candidate> {
    let mut unique: Vec<Candidate> = Vec::new();
    for candidate in candidates {
        if !unique
            .iter()
            .any(|existing| existing.route == candidate.route)
        {
            unique.push(candidate);
        }
    }
    unique
}

fn format_candidates(candidates: &[Candidate]) -> String {
    candidates
        .iter()
        .map(|candidate| format!("  - {} ({})", candidate.name, candidate.route))
        .collect::<Vec<_>>()
        .join("\n")
}

fn format_candidate_refs(candidates: &[&Candidate]) -> String {
    candidates
        .iter()
        .map(|candidate| format!("  - {} ({})", candidate.name, candidate.route))
        .collect::<Vec<_>>()
        .join("\n")
}

fn print_report(
    out: &mut impl Write,
    name: &str,
    route: &DeviceRoute,
    report: &HardwareResetReport,
) -> io::Result<()> {
    writeln!(out, "[OK] Hardware reset complete for {name} ({route})")?;
    writeln!(out, "  cids_reset: {}", report.cids_reset)?;
    writeln!(
        out,
        "  persistent_remaps_reset: {}",
        yes_no(report.persistent_remaps_reset)
    )?;
    writeln!(
        out,
        "  disable_keys_cleared: {}",
        yes_no(report.disable_keys_cleared)
    )?;
    writeln!(out, "  wheels_restored: {}", yes_no(report.wheels_restored))?;
    Ok(())
}

const fn yes_no(flag: bool) -> &'static str {
    if flag { "yes" } else { "no" }
}

fn call_error(failure: CallFailure) -> anyhow::Error {
    match failure {
        CallFailure::TimedOut => anyhow!("running agent timed out during hardware-reset call"),
        CallFailure::Disconnected => {
            anyhow!("running agent disconnected during hardware-reset call")
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::future::pending;
    use std::sync::{Arc, Mutex};

    use openlogi_core::device::{DeviceKind, PairedDevice, ReceiverInfo};
    use openlogi_ipc::testing::in_memory_agent;
    use openlogi_ipc::{
        AgentRequest, AgentResponse, AgentSnapshot, AgentStatus, FlowStatus, ForegroundApps,
    };

    use super::*;

    type Step = Box<dyn FnOnce(AgentRequest) -> AgentResponse + Send>;

    fn paired(slot: u8, name: &str, online: bool) -> PairedDevice {
        PairedDevice {
            slot,
            codename: Some(name.into()),
            wpid: None,
            kind: DeviceKind::Mouse,
            online,
            battery: None,
            model_info: None,
            capabilities: None,
            settings_revision: 0,
            hidpp10: false,
            divertable_cids: Vec::new(),
            physical_layout: None,
        }
    }

    fn snapshot_with_two_devices() -> AgentSnapshot {
        AgentSnapshot {
            status: AgentStatus {
                accessibility_granted: false,
                hook_installed: false,
                launch_at_login: false,
                inventory: InventoryHealth::Ready,
                protocol_version: 0,
                agent_version: "test-agent".into(),
                input_monitoring_granted: true,
                hid_open_failures: false,
                secure_input: openlogi_ipc::SecureInput::Off,
                virtual_keyboard: openlogi_ipc::VirtualKeyboardStatus::Unsupported,
                panic_safe_mode: false,
                available_update: None,
            },
            inventory: vec![DeviceInventory {
                receiver: ReceiverInfo {
                    name: "Bolt Receiver".into(),
                    vendor_id: 0x046d,
                    product_id: 0xc548,
                    unique_id: Some("bolt-uid".into()),
                },
                paired: vec![
                    paired(1, "MX Master 3S", true),
                    paired(2, "MX Keys S", true),
                    paired(3, "Sleeping Mouse", false),
                ],
            }],
            standalone: Vec::new(),
            camera_active: false,
            pairing: None,
            foreground: ForegroundApps {
                current: None,
                recent: Vec::new(),
            },
            lights: Vec::new(),
            flow: FlowStatus::default(),
            config_revision: openlogi_core::config::ConfigRevision::default(),
        }
    }

    #[test]
    fn target_selection_handles_single_all_route_and_ambiguity() {
        let snapshot = snapshot_with_two_devices();

        select_targets(&snapshot.inventory, None, false)
            .expect_err("multiple devices without --device or --all must fail");

        let all = select_targets(&snapshot.inventory, None, true).expect("--all selects online");
        assert_eq!(all.len(), 2);

        let by_name = select_targets(&snapshot.inventory, Some("master"), false)
            .expect("unique substring selects one device");
        assert_eq!(by_name.len(), 1);
        assert_eq!(by_name[0].name, "MX Master 3S");

        let by_route = select_targets(
            &snapshot.inventory,
            Some("slot 2 on receiver bolt-uid"),
            false,
        )
        .expect("exact route selects one device");
        assert_eq!(by_route.len(), 1);
        assert_eq!(by_route[0].name, "MX Keys S");

        select_targets(&snapshot.inventory, Some("mx"), false)
            .expect_err("ambiguous substring must fail");
    }

    #[tokio::test]
    async fn agent_hardware_reset_prints_clean_ascii_report() {
        let snapshot = snapshot_with_two_devices();
        let expected_route = DeviceRoute::Bolt {
            receiver_uid: "bolt-uid".into(),
            slot: 1,
        };
        let report = HardwareResetReport {
            cids_reset: 6,
            persistent_remaps_reset: true,
            disable_keys_cleared: false,
            wheels_restored: true,
        };

        let queue: Arc<Mutex<VecDeque<Step>>> = Arc::new(Mutex::new(VecDeque::from(vec![
            Box::new(move |request| {
                assert!(matches!(request, AgentRequest::Snapshot {}));
                AgentResponse::Snapshot(snapshot)
            }) as Step,
            Box::new(move |request| {
                let AgentRequest::FactoryResetHardware { route } = request else {
                    panic!("expected FactoryResetHardware, got {request:?}");
                };
                assert_eq!(route, expected_route);
                AgentResponse::FactoryResetHardware(Ok(report))
            }) as Step,
        ])));
        let calls = queue.clone();
        let client = in_memory_agent(
            move |request| {
                let step = calls.lock().unwrap().pop_front().expect("unexpected RPC");
                let response = step(request);
                Box::pin(async move { Ok(response) })
            },
            pending(),
        );

        let mut out = Vec::new();
        let mut err_out = Vec::new();
        execute_via_agent(
            &client,
            &HardwareResetArgs {
                device: Some("MX Master 3S".into()),
                all: false,
            },
            &mut out,
            &mut err_out,
        )
        .await
        .expect("hardware reset via agent succeeds");

        assert!(queue.lock().unwrap().is_empty());
        assert!(err_out.is_empty());

        let text = String::from_utf8(out).expect("utf-8 output");
        assert!(text.is_ascii());
        assert!(text.contains("cids_reset: 6"));
        assert!(text.contains("persistent_remaps_reset: yes"));
        assert!(text.contains("disable_keys_cleared: no"));
        assert!(text.contains("wheels_restored: yes"));
    }
}
