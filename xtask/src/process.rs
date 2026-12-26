//! Running commands, and finding the installed binaries and a running imetapd.

use std::env;
use std::env::consts::EXE_SUFFIX;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};

use anyhow::{Context, Result, bail};

/// Prints the command and runs it.
pub fn status(command: &mut Command) -> Result<ExitStatus> {
    let words: Vec<String> = [command.get_program()]
        .into_iter()
        .chain(command.get_args())
        .map(|word| word.to_string_lossy().into_owned())
        .collect();
    println!("$ {}", words.join(" "));
    command
        .status()
        .with_context(|| format!("cannot run {}", words[0]))
}

/// Prints the command and runs it, and fails when it fails.
pub fn run(command: &mut Command) -> Result<()> {
    let status = status(command)?;
    if !status.success() {
        bail!("the command failed with {status}");
    }
    Ok(())
}

/// The installed binary `name` (`imetap` or `imetapd`) on PATH.
pub fn on_path(name: &str) -> Option<PathBuf> {
    let path = env::var_os("PATH")?;
    let own_exe = env::current_exe().ok()?;
    find(&path, own_exe.parent()?, &format!("{name}{EXE_SUFFIX}"))
}

/// The first `file` in the directories of `path` that are not under `build_dir`. `cargo run` puts
/// the build directory on PATH on Windows, and a binary there is not the installed one.
fn find(path: &OsStr, build_dir: &Path, file: &str) -> Option<PathBuf> {
    env::split_paths(path)
        .filter(|dir| !dir.starts_with(build_dir))
        .map(|dir| dir.join(file))
        .find(|found| found.is_file())
}

/// The installed binary `name`, from PATH or else from the cargo bin directory.
pub fn installed_binary(name: &str) -> Result<PathBuf> {
    let path = match on_path(name) {
        Some(path) => path,
        None => env::home_dir()
            .context("no home directory")?
            .join(".cargo/bin")
            .join(format!("{name}{EXE_SUFFIX}")),
    };
    if !path.exists() {
        bail!("{name} is not installed at {}", path.display());
    }
    Ok(path)
}

/// Whether an `imetapd` process is running.
pub fn is_running() -> bool {
    if cfg!(windows) {
        return Command::new("tasklist")
            .args(["/FI", "IMAGENAME eq imetapd.exe", "/NH"])
            .output()
            .is_ok_and(|out| String::from_utf8_lossy(&out.stdout).contains("imetapd.exe"));
    }
    Command::new("pgrep")
        .args(["-x", "imetapd"])
        .stdout(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn a_binary_in_the_build_directory_is_not_taken_for_the_installed_one() {
        let dir = tempfile::tempdir().unwrap();
        let build = dir.path().join("target/debug");
        let installed = dir.path().join("bin");
        for folder in [&build, &build.join("deps"), &installed] {
            fs::create_dir_all(folder).unwrap();
            fs::write(folder.join("imetap"), "").unwrap();
        }
        let path = env::join_paths([&build.join("deps"), &build, &installed]).unwrap();
        assert_eq!(
            find(&path, &build, "imetap"),
            Some(installed.join("imetap"))
        );
    }
}
