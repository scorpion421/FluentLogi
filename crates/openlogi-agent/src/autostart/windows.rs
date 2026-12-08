//! Windows: keep `HKCU\...\Run\FluentLogiAgent` pointed at the running agent
//! executable so the next login relaunches it, or remove the value when
//! disabled.
//!
//! Unlike the macOS service there is no crash-respawn - a Run-key entry only
//! fires once at login. A future SCM/Task Scheduler backend could add restart
//! semantics; the login-launch path is enough for the headless agent today.

use std::os::windows::process::CommandExt as _;
use std::process::{Command, Stdio};

use tracing::{debug, warn};

/// HKCU autostart subkey + value name for the agent.
const RUN_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE: &str = "FluentLogiAgent";
/// Scheduled task name owned by FluentLogi when the user opts into elevated login start.
const ELEVATED_TASK_NAME: &str = "FluentLogiElevatedAgent";
/// Win32 `CREATE_NO_WINDOW` flag to prevent console window flashes.
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub(super) fn reconcile(enabled: bool) {
    if let Err(e) = apply(enabled) {
        warn!(error = %e, enabled, "agent autostart reconcile failed");
    }
}

fn elevated_autostart_task_exists() -> bool {
    Command::new("schtasks.exe")
        .args(["/Query", "/TN", ELEVATED_TASK_NAME])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .is_ok_and(|status| status.success())
}

fn apply(enabled: bool) -> std::io::Result<()> {
    use winreg::RegKey;
    use winreg::enums::HKEY_CURRENT_USER;

    let (run, _) = RegKey::predef(HKEY_CURRENT_USER).create_subkey(RUN_SUBKEY)?;
    // When the elevated ONLOGON scheduled task is configured, remove the
    // standard HKCU\Run entry so a non-elevated launch cannot race the elevated
    // task for the single-instance lock at login.
    if enabled && !elevated_autostart_task_exists() {
        let exe = std::env::current_exe()?;
        // Windows parses Run-key values as command lines, so a bare path with
        // spaces (e.g. under "C:\Program Files\") is split at the first space and
        // the launch silently fails. Quote it. Built via OsString so a non-UTF-8
        // path survives exactly (no lossy `display()`).
        let mut quoted = std::ffi::OsString::from("\"");
        quoted.push(exe.as_os_str());
        quoted.push("\"");
        run.set_value(RUN_VALUE, &quoted)?;
        debug!(value = RUN_VALUE, "agent autostart registry value set");
    } else {
        match run.delete_value(RUN_VALUE) {
            Ok(()) => debug!(value = RUN_VALUE, "agent autostart registry value removed"),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                debug!("agent autostart registry value already absent");
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}
