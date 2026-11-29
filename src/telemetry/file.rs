//! Where telemetry lives on disk: the data directory, the switch and the log.
//!
//! The switch is the file `telemetry` in the data directory, holding `on` or `off`. It keeps the
//! switch across restarts: `imetap switch telemetry` writes it and imetapd reads it at start. A
//! missing file means off.
//!
//! The log is kept out of the temporary directory, where cleanup tools may empty it, since it is
//! meant to build up over weeks. At [`MAX_BYTES`] it is moved to `imetap-telemetry.log.old`,
//! replacing the previous one, so at most two files are kept.

use std::env;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};

/// The log is rotated at this size.
const MAX_BYTES: u64 = 5_000_000;

/// The directory of imetap's own data: `%LOCALAPPDATA%\imetap` on Windows,
/// `~/Library/Application Support/imetap` on macOS, and `$XDG_DATA_HOME/imetap` (or
/// `~/.local/share/imetap`) elsewhere. `None` when the system names no such place.
pub fn data_dir() -> Option<PathBuf> {
    let base = if cfg!(windows) {
        PathBuf::from(env::var_os("LOCALAPPDATA")?)
    } else if cfg!(target_os = "macos") {
        PathBuf::from(env::var_os("HOME")?).join("Library/Application Support")
    } else {
        match env::var_os("XDG_DATA_HOME") {
            Some(dir) => PathBuf::from(dir),
            None => PathBuf::from(env::var_os("HOME")?).join(".local/share"),
        }
    };
    Some(base.join("imetap"))
}

/// The file that keeps the switch.
pub fn state_path() -> Option<PathBuf> {
    data_dir().map(|dir| dir.join("telemetry"))
}

/// Whether the switch is on.
pub fn enabled() -> bool {
    state_path().is_some_and(|path| read_state(&path))
}

/// Sets the switch.
pub fn set_enabled(on: bool) -> Result<()> {
    write_state(
        &state_path().context("no data directory on this system")?,
        on,
    )
}

fn read_state(path: &Path) -> bool {
    fs::read_to_string(path).is_ok_and(|text| text.trim() == "on")
}

fn write_state(path: &Path, on: bool) -> Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    }
    let text = if on { "on\n" } else { "off\n" };
    fs::write(path, text).with_context(|| format!("cannot write {}", path.display()))
}

/// Where the telemetry log is written.
pub fn log_path() -> Option<PathBuf> {
    data_dir().map(|dir| dir.join("imetap-telemetry.log"))
}

/// Appends a line to the log, after the Unix time in seconds.
pub fn append(line: &str) -> Result<()> {
    let path = log_path().context("no data directory on this system")?;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    }
    if fs::metadata(&path).is_ok_and(|m| m.len() > MAX_BYTES) {
        let _ = fs::rename(&path, path.with_extension("log.old"));
    }
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64());
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .with_context(|| format!("cannot open {}", path.display()))?;
    writeln!(file, "{secs:.3} {line}")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::process;

    use super::*;

    #[test]
    fn the_switch_survives_a_round_trip_and_is_off_when_missing() {
        let dir = env::temp_dir().join(format!("imetap-test-{}", process::id()));
        let path = dir.join("telemetry");
        assert!(!read_state(&path));
        write_state(&path, true).unwrap();
        assert!(read_state(&path));
        write_state(&path, false).unwrap();
        assert!(!read_state(&path));
        let _ = fs::remove_dir_all(dir);
    }
}
