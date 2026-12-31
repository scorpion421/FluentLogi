//! Bringing the background Windows agent up when the IPC pipe is unreachable.

use std::path::PathBuf;

use tracing::{info, warn};

/// Set when the agent announced a deliberate suite shutdown so the IPC client
/// stops respawning the agent during GUI teardown. Never cleared: this process
/// is quitting too.
static SUITE_QUITTING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Record that the user quit the whole suite from the tray, so the IPC client
/// stops respawning the agent during GUI teardown.
pub fn mark_suite_quitting() {
    SUITE_QUITTING.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// Launch the sibling agent executable once when the IPC pipe is unreachable.
/// Detached so it outlives the GUI; logs and moves on if the binary cannot be
/// found or started while the observe loop keeps retrying the connection.
pub(super) fn spawn_agent() {
    if SUITE_QUITTING.load(std::sync::atomic::Ordering::Relaxed) {
        info!("suite is quitting - leaving the agent down");
        return;
    }
    let Some(path) = agent_binary_path() else {
        warn!("agent not reachable and its binary was not found next to the GUI");
        return;
    };
    match launch_agent(&path) {
        Ok(()) => info!(path = %path.display(), "agent not running - launch started"),
        Err(e) => warn!(error = %e, path = %path.display(), "could not launch the agent"),
    }
}

/// Spawn the sibling agent executable directly.
fn launch_agent(path: &std::path::Path) -> std::io::Result<()> {
    std::process::Command::new(path).spawn().map(|_| ())
}

/// Resolve the agent executable relative to the running GUI (a sibling in the
/// cargo target directory or the Windows installation / portable directory).
pub(crate) fn agent_binary_path() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    let sibling = dir.join(format!(
        "{}{}",
        openlogi_core::brand::Helper::Agent.executable(),
        std::env::consts::EXE_SUFFIX
    ));
    sibling.exists().then_some(sibling)
}
