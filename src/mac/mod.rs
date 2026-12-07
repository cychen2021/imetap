//! macOS implementation, written against the documented Carbon, Quartz and AppKit APIs.
//!
//! There is no Chinese/English mode to read on macOS: the Doubao and Shuangpin input methods
//! are separate input sources, and the double-tap swaps between the US source and the last-used
//! Chinese one. Mingkuai is the exception: it has a mode in its server,
//! so the double-tap switches that mode.

mod app;
pub mod autostart;
mod ffi;
mod hooks;
mod hotkeys;
mod hud;
mod ime;
mod mingkuai;
mod tray;
mod watchdog;

pub use app::run;
pub use autostart::{
    is_enabled as autostart_enabled, repair as repair_autostart, set as set_autostart,
};

use std::env;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::process::{self, Command, Stdio};
use std::sync::OnceLock;
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, bail};

use crate::daemon_path::daemon_exe;
use crate::debug;
use crate::ime_state::Target;
use crate::input::retype::Letters;
use crate::state::{Ime, Snapshot};
use crate::telemetry;
use ime::{ime_of, last_chinese, remember_chinese, source_id};

/// `kVK_Escape` and `kVK_Delete` (Backspace).
const KEYCODE_ESCAPE: u16 = 53;
const KEYCODE_DELETE: u16 = 51;
/// How long a retype waits after cancelling or erasing the letters before it swaps, and after the
/// swap before it types them again, for the app and the input method to catch up.
const RETYPE_STEP: Duration = Duration::from_millis(50);

/// The supported input methods that the system offers. Call it from the main thread only.
pub fn available_imes() -> Vec<Ime> {
    ime::available()
}

/// Reads and changes the input source. Call it from the main thread only (TIS requires that).
pub struct Engine;

impl Engine {
    pub fn new() -> Self {
        Engine
    }

    pub fn snapshot(&self) -> Snapshot {
        let ime = ffi::current_source()
            .map(|id| ime_of(&id))
            .unwrap_or(Ime::Other);
        let chinese = match ime {
            Ime::Us | Ime::Other => None,
            // The mode of Mingkuai is in its server. Unknown while the server is down.
            Ime::Mingkuai => mingkuai::is_chinese().ok(),
            _ => Some(true),
        };
        let snapshot = Snapshot::new(ime, chinese);
        match ime {
            Ime::Other => {
                ffi::current_source_name().map_or(snapshot, |name| snapshot.with_other_name(&name))
            }
            _ => snapshot,
        }
    }

    pub fn describe(&self) -> String {
        format!("source={:?}", ffi::current_source())
    }

    pub fn set(&self, ime: Ime) -> Result<()> {
        let Some(id) = source_id(ime) else {
            bail!("{} is not installed, or is left out of `imes`", ime.name())
        };
        ffi::select_source(id)?;
        // Mingkuai has its own mode, so it is never the source the double tap goes back to.
        if !matches!(ime, Ime::Us | Ime::Mingkuai) {
            remember_chinese(ime);
        }
        Ok(())
    }

    /// Puts the input source in `target`, and Mingkuai in its mode unless it is left alone. The
    /// other input sources have a single mode. Fails with the reason when the source or the mode is
    /// not reached, which leaves whatever part was set.
    pub fn apply(&self, target: Target) -> Result<()> {
        if self.snapshot().ime != target.ime {
            self.set(target.ime)?;
            if self.snapshot().ime != target.ime {
                bail!("the input source did not switch to {}", target.ime.name());
            }
        }
        match (target.ime, target.chinese) {
            (Ime::Mingkuai, Some(chinese)) if mingkuai::is_chinese()? != chinese => {
                mingkuai::set_chinese(chinese)
            }
            _ => Ok(()),
        }
    }

    /// Swaps between the US source and the last-used Chinese one. In Mingkuai it switches the mode
    /// of Mingkuai instead and stays in the same input source.
    pub fn toggle(&self) -> Result<()> {
        match self.snapshot().ime {
            Ime::Mingkuai => mingkuai::set_chinese(!mingkuai::is_chinese()?),
            Ime::Us | Ime::Other => self.set(last_chinese()),
            _ => self.set(Ime::Us),
        }
    }

    /// Toggles and types `letters`, the run typed in the old source or mode, again in the new one.
    /// From a Chinese source the letters are still in the composition, so Esc cancels it. From the
    /// US source they were committed, so one Delete each erases them. While secure input is on (a
    /// password field) or in an unknown source, it just toggles. When the swap fails, the letters
    /// are typed again in the old source.
    pub fn retype(&self, letters: &Letters) -> Result<()> {
        let secure = ffi::secure_input();
        let snapshot = self.snapshot();
        let chinese = match snapshot.ime {
            Ime::Us => Some(false),
            Ime::Other => None,
            _ => snapshot.chinese,
        };
        debug::log(|| {
            format!(
                "retype {} letters secure={secure} chinese={chinese:?}",
                letters.len()
            )
        });
        let Some(chinese) = chinese.filter(|_| !secure && !letters.is_empty()) else {
            return self.toggle();
        };
        if chinese {
            ffi::post_key(KEYCODE_ESCAPE, 0)?;
        } else {
            for _ in 0..letters.len() {
                ffi::post_key(KEYCODE_DELETE, 0)?;
            }
        }
        thread::sleep(RETYPE_STEP);
        if let Err(e) = self.toggle() {
            // The source stayed, so typing the letters again puts back what was there.
            let _ = post_letters(letters);
            return Err(e);
        }
        thread::sleep(RETYPE_STEP);
        post_letters(letters)
    }
}

/// Types the letters of a run again.
fn post_letters(letters: &Letters) -> Result<()> {
    for letter in letters.as_slice() {
        ffi::post_key(letter.vk as u16, 0)?;
    }
    Ok(())
}

impl Default for Engine {
    fn default() -> Self {
        Self::new()
    }
}

// ---- process management ------------------------------------------------------------------------

/// The single-instance lock, which also records the running instance's PID.
///
/// Its place is fixed, not next to the config, so that an instance started with another
/// `XDG_CONFIG_HOME` still sees the running one: two instances would both act on every double tap,
/// and the second switch undoes the first.
fn lock_file() -> Result<PathBuf> {
    let home = env::var_os("HOME").context("HOME is not set")?;
    Ok(PathBuf::from(home).join("Library/Caches/imetap/instance.lock"))
}

fn open_lock() -> Result<File> {
    let path = lock_file()?;
    fs::create_dir_all(path.parent().context("no parent directory")?)?;
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .with_context(|| format!("cannot open {}", path.display()))
}

/// Held for the life of the resident process. The OS releases the lock when it exits.
static INSTANCE: OnceLock<File> = OnceLock::new();

/// Takes the single-instance lock and records this process. Fails if another instance holds it.
fn claim_pid() -> Result<()> {
    let file = open_lock()?;
    match file.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => bail!("imetap is already running"),
        Err(TryLockError::Error(e)) => return Err(e).context("cannot lock the instance file"),
    }
    let _ = INSTANCE.set(file);
    record_instance(telemetry::file::enabled())
}

/// Writes the lock file of this process: its PID, then on a second line whether it writes the
/// debug log, and on a third whether telemetry is on.
fn record_instance(telemetry: bool) -> Result<()> {
    let mut file = INSTANCE.get().context("the instance lock is not held")?;
    file.set_len(0)?;
    file.rewind()?;
    write!(
        file,
        "{}\n{}\n{}",
        process::id(),
        u8::from(debug::enabled()),
        u8::from(telemetry)
    )?;
    file.flush()?;
    Ok(())
}

/// What the running instance recorded in the lock file.
struct Instance {
    pid: u32,
    debug: bool,
    /// `None` from an older instance, which neither records telemetry nor handles `SIGUSR1`.
    telemetry: Option<bool>,
}

/// What the running instance recorded, if the lock is held.
fn running_instance() -> Option<Instance> {
    let mut file = open_lock().ok()?;
    match file.try_lock() {
        // Nobody holds it. Dropping the file releases our probe.
        Ok(()) => None,
        Err(TryLockError::WouldBlock) => {
            let mut text = String::new();
            file.read_to_string(&mut text).ok()?;
            let mut lines = text.lines().map(str::trim);
            Some(Instance {
                pid: lines.next()?.parse().ok()?,
                debug: lines.next() == Some("1"),
                telemetry: lines.next().map(|line| line == "1"),
            })
        }
        Err(TryLockError::Error(_)) => None,
    }
}

/// The PID of the running instance.
pub fn running_pid() -> Option<u32> {
    running_instance().map(|i| i.pid)
}

/// Whether the running instance writes the debug log. `None` when none runs.
pub fn running_debug_log() -> Option<bool> {
    running_instance().map(|i| i.debug)
}

/// Sets (`Some`) or asks (`None`) the telemetry switch of the running instance, and returns the
/// switch as it then is. `None` when none runs or it does not answer.
///
/// To set it, the caller writes the switch file first. This sends `SIGUSR1`, on which imetapd
/// rereads the file and records the switch in the lock file, where this reads it back.
pub fn running_telemetry(set: Option<bool>) -> Option<bool> {
    let instance = running_instance()?;
    // An older instance would be ended by the signal, so it is never sent one.
    let on = instance.telemetry?;
    let Some(want) = set else {
        return Some(on);
    };
    Command::new("kill")
        .args(["-USR1", &instance.pid.to_string()])
        .status()
        .ok()?;
    for _ in 0..10 {
        thread::sleep(Duration::from_millis(50));
        if running_instance().and_then(|i| i.telemetry) == Some(want) {
            return Some(want);
        }
    }
    None
}

pub fn is_running() -> bool {
    running_pid().is_some()
}

pub fn stop() -> Result<bool> {
    let Some(pid) = running_pid() else {
        return Ok(false);
    };
    Command::new("kill").arg(pid.to_string()).status()?;
    Ok(true)
}

/// Asks the running instance, with `SIGHUP`, to restart itself with the same executable,
/// arguments and environment, which reads the configuration file again. Returns false when none
/// runs. An older version quits on the signal without a replacement, and one that finds its
/// configuration file invalid keeps running, which the caller sees.
pub fn request_reload() -> Result<bool> {
    let Some(pid) = running_pid() else {
        return Ok(false);
    };
    Command::new("kill")
        .args(["-HUP", &pid.to_string()])
        .status()
        .context("cannot run `kill`")?;
    Ok(true)
}

/// Waits until the process `pid` no longer holds the single-instance lock, for at most `timeout`.
pub fn wait_for_exit(pid: u32, timeout: Duration) {
    let steps = timeout.as_millis() / 50;
    for _ in 0..steps {
        if running_pid() != Some(pid) {
            return;
        }
        thread::sleep(Duration::from_millis(50));
    }
}

/// Starts the resident process in the background, with `--debug` when `debug` is set.
pub fn start(debug: bool) -> Result<()> {
    let exe = daemon_exe()?;
    Command::new(exe)
        .args(debug.then_some("--debug"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .context("cannot start imetapd")?;
    Ok(())
}

/// Replaces this process with the app bundle's executable when this is another copy of imetap and
/// the bundle exists. Only the bundle holds the Accessibility permission. Returns only when there
/// is nothing to hand over to, or the handover fails.
pub fn exec_bundle() -> Result<()> {
    use std::os::unix::process::CommandExt;
    let current = std::env::current_exe()?;
    let target = daemon_exe()?;
    if fs::canonicalize(&current).ok() == fs::canonicalize(&target).ok() {
        return Ok(());
    }
    let err = Command::new(&target)
        .args(std::env::args_os().skip(1))
        .exec();
    Err(err).with_context(|| format!("cannot start {}", target.display()))
}

/// Opens a file with the default application.
pub fn open(path: &Path) -> Result<()> {
    let status = Command::new("open")
        .arg(path)
        .status()
        .context("cannot run `open`")?;
    if !status.success() {
        bail!("`open` cannot open {}", path.display());
    }
    Ok(())
}
