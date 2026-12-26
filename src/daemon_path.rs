//! Where the resident process `imetapd` is: next to `imetap`, or inside the macOS app bundle.

use std::env;
use std::env::consts::EXE_SUFFIX;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{self, Command, Stdio};

/// The Windows process flag that gives a child no console of its parent.
#[cfg(windows)]
pub const DETACHED_PROCESS: u32 = 0x0000_0008;
/// The Windows process flag that opens no console window for a console program.
#[cfg(windows)]
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Where `cargo xtask install` puts the macOS app bundle's executable, relative to the home directory.
pub const MAC_BUNDLE_EXE: &str = "Applications/imetap.app/Contents/MacOS/imetapd";

/// The executable of the resident process: the running executable, or the `imetapd` next to it when
/// running as `imetap`. On macOS, an installed app bundle takes precedence over an executable
/// outside it, because the Accessibility permission belongs to the bundle.
pub fn daemon_exe() -> io::Result<PathBuf> {
    let exe = env::current_exe()?;
    let exe = if exe.file_stem().is_some_and(|stem| stem == "imetap") {
        exe.with_file_name(format!("imetapd{}", EXE_SUFFIX))
    } else {
        exe
    };
    Ok(bundled_exe(
        &exe,
        env::var_os("HOME").as_deref().map(Path::new),
    ))
}

/// `exe`, or the installed app bundle's executable under `home` when `exe` is not inside a bundle
/// and the bundle exists. Only on macOS.
fn bundled_exe(exe: &Path, home: Option<&Path>) -> PathBuf {
    if cfg!(target_os = "macos")
        && !exe.components().any(|c| c.as_os_str() == "imetap.app")
        && let Some(bundled) = home.map(|h| h.join(MAC_BUNDLE_EXE))
        && bundled.exists()
    {
        return bundled;
    }
    exe.to_path_buf()
}

/// In the environment of a resident process that another one started to take its place: the PID
/// of the process it replaces, which it waits for.
const REPLACES_VAR: &str = "IMETAP_REPLACES";

/// Starts a copy of this resident process, with the same executable, arguments and environment, to
/// take over once this process has quit. The caller then quits. A reload of the configuration does
/// this, so that the new process is started as the old one was, whoever asked for the reload.
pub fn spawn_replacement() -> io::Result<()> {
    let mut command = Command::new(env::current_exe()?);
    command
        .args(env::args_os().skip(1))
        .env(REPLACES_VAR, process::id().to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(DETACHED_PROCESS | CREATE_NO_WINDOW);
    }
    command.spawn().map(drop)
}

/// The PID of the process that this one replaces, when [`spawn_replacement`] started it.
pub fn replaced_pid() -> Option<u32> {
    env::var(REPLACES_VAR).ok()?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_executable_outside_the_bundle_path_stays() {
        let exe = Path::new("/usr/bin/imetapd");
        assert_eq!(bundled_exe(exe, Some(Path::new("/nonexistent-home"))), exe);
        assert_eq!(bundled_exe(exe, None), exe);
        // One inside the bundle stays too.
        let exe = Path::new("/Users/a/Applications/imetap.app/Contents/MacOS/imetapd");
        assert_eq!(bundled_exe(exe, Some(Path::new("/Users/a"))), exe);
    }
}
