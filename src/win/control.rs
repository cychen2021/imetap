//! What `imetap` asks a running imetapd through window messages: the debug log, a reload and a
//! quit, and how imetapd answers a reload.

use std::time::Duration;

use anyhow::{Result, bail};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, WPARAM};
use windows::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, GetWindowThreadProcessId, PostMessageW, RegisterWindowMessageW, SMTO_ABORTIFHUNG,
    SendMessageTimeoutW, WM_CLOSE,
};
use windows::core::{PCWSTR, w};

use crate::config::{self, Config};
use crate::daemon_path::spawn_replacement;
use crate::debug;

/// Answers a reload request: checks the configuration file, starts a copy of this process to take
/// over, and quits. Returns 1 when it does, 2 when the file is invalid and 3 when the copy cannot
/// start.
pub fn restart(hwnd: HWND) -> isize {
    if let Some(path) = config::config_path()
        && let Err(e) = Config::load(&path)
    {
        debug::log(|| format!("reload refused: {e:#}"));
        return 2;
    }
    if let Err(e) = spawn_replacement() {
        debug::log(|| format!("cannot start the replacement: {e:#}"));
        return 3;
    }
    debug::log(|| "reload: the replacement takes over".to_string());
    // SAFETY: WM_CLOSE makes the window destroy itself, which ends the message loop.
    let _ = unsafe { PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)) };
    1
}

/// The window of a running instance, if any.
fn find_running() -> Option<HWND> {
    // SAFETY: looks a window up by class name.
    unsafe { FindWindowW(w!("imetap_main"), PCWSTR::null()).ok() }
}

/// Whether a resident instance is running.
pub fn is_running() -> bool {
    find_running().is_some()
}

/// The name of the window message that asks a running instance whether its debug log is on.
pub const DEBUG_QUERY: PCWSTR = w!("imetap_debug_query");

/// Asks the running instance whether it writes the debug log, which depends on the environment it
/// was started in. `None` when none runs or it does not answer.
pub fn running_debug_log() -> Option<bool> {
    let hwnd = find_running()?;
    let mut answer = 0usize;
    // SAFETY: registers a window message by name and sends it to a window of another process with
    // a timeout, so that a hung instance cannot block the caller.
    let sent = unsafe {
        SendMessageTimeoutW(
            hwnd,
            RegisterWindowMessageW(DEBUG_QUERY),
            WPARAM(0),
            LPARAM(0),
            SMTO_ABORTIFHUNG,
            500,
            Some(&mut answer),
        )
    };
    (sent.0 != 0).then_some(answer != 0)
}

/// The name of the window message that makes a running instance restart itself, as it was started.
pub const RELOAD_REQUEST: PCWSTR = w!("imetap_reload");

/// Asks the running instance to restart itself with the same executable, arguments and
/// environment, which reads the configuration file again. Returns false when none runs or it does
/// not answer the request, and fails when it finds its configuration file invalid.
pub fn request_reload() -> Result<bool> {
    let Some(hwnd) = find_running() else {
        return Ok(false);
    };
    let mut answer = 0usize;
    // SAFETY: registers a window message by name and sends it to a window of another process with
    // a timeout, so that a hung instance cannot block the caller.
    let sent = unsafe {
        SendMessageTimeoutW(
            hwnd,
            RegisterWindowMessageW(RELOAD_REQUEST),
            WPARAM(0),
            LPARAM(0),
            SMTO_ABORTIFHUNG,
            2000,
            Some(&mut answer),
        )
    };
    match (sent.0 != 0, answer) {
        (true, 1) => Ok(true),
        (true, 2) => bail!(
            "imetapd finds its configuration file invalid and keeps running (it may read another file than this command: run `imetap daemon run` in its environment to see the error)"
        ),
        (true, 3) => bail!("imetapd cannot start a copy of itself and keeps running"),
        _ => Ok(false),
    }
}

/// The PID of the running instance.
pub fn running_pid() -> Option<u32> {
    let hwnd = find_running()?;
    let mut pid = 0u32;
    // SAFETY: querying the owner of a window, into a local.
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    (pid != 0).then_some(pid)
}

/// Waits until the process `pid` has exited, for at most `timeout`.
pub fn wait_for_exit(pid: u32, timeout: Duration) {
    // SAFETY: opens the process only to wait on it, and closes the handle before returning.
    unsafe {
        if let Ok(process) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
            WaitForSingleObject(process, timeout.as_millis() as u32);
            let _ = CloseHandle(process);
        }
    }
}

/// Asks the running instance to quit. Returns false if none was running.
pub fn stop() -> Result<bool> {
    let Some(hwnd) = find_running() else {
        return Ok(false);
    };
    // SAFETY: WM_CLOSE makes the window destroy itself, which ends its message loop.
    unsafe { PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0))? };
    Ok(true)
}
