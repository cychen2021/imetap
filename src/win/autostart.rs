//! "Run at login".
//!
//! Windows holds back `Run` entries (and the Startup folder) until the desktop has settled, which on
//! a busy login can take minutes. A scheduled logon task starts right at logon, but replacing a task
//! that an elevated terminal created needs one too. So enabling tries the task first and always also
//! sets the `Run` value as the fallback. A second instance exits immediately thanks to the single-instance lock.

use std::os::windows::process::CommandExt;
use std::process::{self, Command, Output};
use std::{env, fs};

use crate::daemon_path::daemon_exe;

use anyhow::Result;
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_SZ, RRF_RT_REG_SZ, RegCloseKey, RegDeleteValueW,
    RegGetValueW, RegOpenKeyExW, RegSetValueExW,
};
use windows::core::HSTRING;

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const VALUE: &str = "imetap";
const TASK: &str = "imetap";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn schtasks(args: &[&str]) -> Option<Output> {
    Command::new("schtasks")
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()
        .filter(|o| o.status.success())
}

/// The command line the Run entry runs, with `--debug` when it should write the debug log.
fn run_command(debug: bool) -> Result<String> {
    let flag = if debug { " --debug" } else { "" };
    Ok(format!("\"{}\"{flag}", daemon_exe()?.display()))
}

/// Escapes the characters that XML text cannot hold as they are.
fn xml_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// The definition of the logon task. `schtasks /Create /SC ONLOGON` keeps the defaults of Task
/// Scheduler, which do not start the task on battery, stop it when the machine goes on battery and
/// stop it after 72 hours. This one has none of those limits.
fn task_xml(user: &str, exe: &str, debug: bool) -> String {
    let user = xml_escape(user);
    let exe = xml_escape(exe);
    let args = if debug { "--debug" } else { "" };
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <Triggers>
    <LogonTrigger>
      <Enabled>true</Enabled>
      <UserId>{user}</UserId>
    </LogonTrigger>
  </Triggers>
  <Principals>
    <Principal id="Author">
      <UserId>{user}</UserId>
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>LeastPrivilege</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Enabled>true</Enabled>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>{exe}</Command>
      <Arguments>{args}</Arguments>
    </Exec>
  </Actions>
</Task>
"#
    )
}

/// Creates or replaces the logon task for the current user. Fails without elevation when an
/// elevated terminal created the existing task.
fn create_task(debug: bool) -> bool {
    let (Ok(exe), Ok(user), Ok(domain)) =
        (daemon_exe(), env::var("USERNAME"), env::var("USERDOMAIN"))
    else {
        return false;
    };
    let xml = task_xml(
        &format!("{domain}\\{user}"),
        &exe.display().to_string(),
        debug,
    );
    // schtasks reads the file as UTF-16 when it starts with a byte order mark.
    let bytes: Vec<u8> = Some(0xFEFF)
        .into_iter()
        .chain(xml.encode_utf16())
        .flat_map(u16::to_le_bytes)
        .collect();
    let path = env::temp_dir().join(format!("imetap-task-{}.xml", process::id()));
    if fs::write(&path, bytes).is_err() {
        return false;
    }
    let created = schtasks(&[
        "/Create",
        "/TN",
        TASK,
        "/XML",
        &path.to_string_lossy(),
        "/F",
    ])
    .is_some();
    let _ = fs::remove_file(&path);
    created
}

/// The executable that the logon task starts, or `None` when there is no task.
fn task_command() -> Option<String> {
    let out = schtasks(&["/Query", "/TN", TASK, "/XML"])?;
    let xml = String::from_utf8_lossy(&out.stdout);
    let start = xml.find("<Command>")? + "<Command>".len();
    let end = start + xml[start..].find("</Command>")?;
    Some(xml[start..end].trim().trim_matches('"').to_string())
}

/// Whether a logon task named "imetap" exists, whatever it starts.
pub fn task_exists() -> bool {
    task_command().is_some()
}

/// Whether imetap is set to start at login, by a logon task that starts the current `imetapd` or by
/// the Run entry. A task left by an older version that starts another executable does not count.
pub fn is_enabled() -> bool {
    let task_ok = task_command().is_some_and(|command| {
        daemon_exe()
            .is_ok_and(|exe| command.eq_ignore_ascii_case(&xml_escape(&exe.display().to_string())))
    });
    task_ok || run_entry_exists()
}

fn run_entry_exists() -> bool {
    // SAFETY: a size-only query. No output buffer is passed.
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            &HSTRING::from(RUN_KEY),
            &HSTRING::from(VALUE),
            RRF_RT_REG_SZ,
            None,
            None,
            None,
        )
        .is_ok()
    }
}

/// Enables or disables starting at login, with `debug` writing the debug log. When enabling,
/// returns whether the fast logon task could be created. The Run entry is set either way.
pub fn set(enabled: bool, debug: bool) -> Result<bool> {
    if enabled {
        let task = create_task(debug);
        set_run_entry(true, debug)?;
        Ok(task)
    } else {
        let _ = schtasks(&["/Delete", "/TN", TASK, "/F"]);
        set_run_entry(false, false)?;
        Ok(false)
    }
}

fn set_run_entry(enabled: bool, debug: bool) -> Result<()> {
    // Built first, so that a failure cannot leave the key open.
    let command = enabled.then(|| run_command(debug)).transpose()?;
    // SAFETY: the key handle is closed before returning and the data slice outlives the call.
    unsafe {
        let mut key = HKEY::default();
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            &HSTRING::from(RUN_KEY),
            None,
            KEY_SET_VALUE,
            &mut key,
        )
        .ok()?;
        let result = if let Some(command) = command {
            let wide: Vec<u8> = command
                .encode_utf16()
                .chain(Some(0))
                .flat_map(u16::to_le_bytes)
                .collect();
            RegSetValueExW(key, &HSTRING::from(VALUE), None, REG_SZ, Some(&wide)).ok()
        } else {
            // Removing an entry that is not there is fine.
            RegDeleteValueW(key, &HSTRING::from(VALUE)).ok().or(Ok(()))
        };
        let _ = RegCloseKey(key);
        Ok(result?)
    }
}
