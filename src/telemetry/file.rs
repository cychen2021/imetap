//! Where telemetry lives on disk: the data directory and the log.
//!
//! The log is kept out of the temporary directory, where cleanup tools may empty it, since it is
//! meant to build up over weeks. At [`MAX_BYTES`] it is moved to `imetap-telemetry.log.old`,
//! replacing the previous one, so at most two files are kept.

use std::env;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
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
