//! Start with Windows, and run as administrator without a UAC prompt.
//!
//! - Not as admin: a `HKCU\...\Run` entry starts Combinet at sign-in.
//! - As admin: two Task Scheduler tasks with "highest privileges":
//!   `Combinet` (at sign-in, when start-with-Windows is on) and
//!   `Combinet (admin)` (no trigger; run on demand to elevate without UAC).
//!   Creating them needs administrator rights once.

use anyhow::{Context as _, Result};

use crate::settings::Settings;

pub const STARTUP_ARG: &str = "--startup";
pub const RELAUNCH_ARG: &str = "--relaunch";
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE: &str = "Combinet";
const LOGON_TASK: &str = "Combinet";
const ADMIN_TASK: &str = "Combinet (admin)";

/// What `sync` could not finish.
#[derive(Debug, PartialEq, Eq)]
pub enum SyncResult {
    Done,
    /// The settings are saved; administrator rights are needed to finish.
    NeedsAdmin,
}

/// Make Windows' startup entries match the settings.
pub fn sync(settings: &Settings) -> Result<SyncResult> {
    let exe = std::env::current_exe()?.to_string_lossy().into_owned();
    if settings.run_as_admin {
        if !crate::elevate::is_elevated() {
            return Ok(SyncResult::NeedsAdmin);
        }
        set_run_key(None)?;
        create_task(ADMIN_TASK, &exe, RELAUNCH_ARG, false)?;
        if settings.start_with_windows {
            create_task(LOGON_TASK, &exe, STARTUP_ARG, true)?;
        } else {
            delete_task(LOGON_TASK);
        }
    } else {
        set_run_key(settings.start_with_windows.then(|| format!("\"{exe}\" {STARTUP_ARG}")))?;
        if crate::elevate::is_elevated() {
            delete_task(LOGON_TASK);
            delete_task(ADMIN_TASK);
        } else if task_exists(LOGON_TASK) {
            // A task from "run as administrator" would still start us elevated.
            return Ok(SyncResult::NeedsAdmin);
        }
    }
    Ok(SyncResult::Done)
}

/// Remove everything Combinet registered with Windows (used by the uninstaller).
pub fn remove_all() {
    let _ = set_run_key(None);
    delete_task(LOGON_TASK);
    delete_task(ADMIN_TASK);
}

/// Start the elevated copy through the scheduled task (no UAC prompt).
/// Returns false if the task does not exist.
pub fn run_admin_task() -> bool {
    task_runs_this_exe(ADMIN_TASK) && schtasks(&["/Run", "/TN", ADMIN_TASK]).is_ok()
}

/// True when the task exists and starts this very exe (not an older copy
/// somewhere else, e.g. before Combinet was installed or moved).
fn task_runs_this_exe(name: &str) -> bool {
    let Ok(exe) = std::env::current_exe() else { return false };
    let exe = exe.to_string_lossy().to_lowercase();
    let mut cmd = std::process::Command::new("schtasks");
    cmd.args(["/Query", "/TN", name, "/XML"]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let Ok(out) = cmd.output() else { return false };
    if !out.status.success() {
        return false;
    }
    // schtasks may write UTF-16 or the console code page; check both.
    let as_utf16 = (out.stdout.len() % 2 == 0)
        .then(|| {
            let units: Vec<u16> = out.stdout.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            String::from_utf16_lossy(&units).to_lowercase()
        })
        .unwrap_or_default();
    let as_text = String::from_utf8_lossy(&out.stdout).to_lowercase();
    as_text.contains(&exe) || as_utf16.contains(&exe)
}

#[cfg(windows)]
fn set_run_key(command: Option<String>) -> Result<()> {
    use winreg::RegKey;
    use winreg::enums::{HKEY_CURRENT_USER, KEY_READ, KEY_WRITE};
    let key = RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey_with_flags(RUN_KEY, KEY_READ | KEY_WRITE)
        .context("could not open the Windows startup list")?;
    match command {
        Some(cmd) => key.set_value(RUN_VALUE, &cmd)?,
        None => {
            let _ = key.delete_value(RUN_VALUE);
        }
    }
    Ok(())
}

#[cfg(not(windows))]
fn set_run_key(_command: Option<String>) -> Result<()> {
    Ok(())
}

fn task_exists(name: &str) -> bool {
    schtasks(&["/Query", "/TN", name]).is_ok()
}

fn delete_task(name: &str) {
    if task_exists(name) {
        let _ = schtasks(&["/Delete", "/TN", name, "/F"]);
    }
}

fn create_task(name: &str, exe: &str, args: &str, at_logon: bool) -> Result<()> {
    let user = std::env::var("USERDOMAIN")
        .ok()
        .zip(std::env::var("USERNAME").ok())
        .map(|(d, u)| format!("{d}\\{u}"))
        .context("could not tell who is signed in")?;
    let esc = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;");
    let trigger = if at_logon {
        format!(
            "<Triggers><LogonTrigger><Enabled>true</Enabled><UserId>{}</UserId><Delay>PT5S</Delay></LogonTrigger></Triggers>",
            esc(&user)
        )
    } else {
        "<Triggers />".to_string()
    };
    // Default tasks refuse to start on battery and stop after 3 days; a
    // network tool must do neither.
    let xml = format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo><Description>Combinet: combine your internet connections.</Description></RegistrationInfo>
  {trigger}
  <Principals>
    <Principal id="Author">
      <UserId>{user}</UserId>
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>HighestAvailable</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowHardTerminate>true</AllowHardTerminate>
    <StartWhenAvailable>true</StartWhenAvailable>
    <AllowStartOnDemand>true</AllowStartOnDemand>
    <Enabled>true</Enabled>
    <Hidden>false</Hidden>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>7</Priority>
  </Settings>
  <Actions Context="Author">
    <Exec><Command>{exe}</Command><Arguments>{args}</Arguments></Exec>
  </Actions>
</Task>"#,
        user = esc(&user),
        exe = esc(exe),
        args = esc(args),
    );
    // schtasks reads task XML as UTF-16 with a byte-order mark.
    let mut bytes = vec![0xFF, 0xFE];
    for unit in xml.encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    let path = std::env::temp_dir().join(format!("combinet-task-{}.xml", std::process::id()));
    std::fs::write(&path, bytes)?;
    let result = schtasks(&["/Create", "/TN", name, "/XML", &path.to_string_lossy(), "/F"]);
    let _ = std::fs::remove_file(&path);
    result.with_context(|| format!("could not create the scheduled task \"{name}\""))
}

fn schtasks(args: &[&str]) -> Result<()> {
    let mut cmd = std::process::Command::new("schtasks");
    cmd.args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let out = cmd.output().context("could not run schtasks")?;
    anyhow::ensure!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr).trim());
    Ok(())
}
