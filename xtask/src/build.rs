//! `cargo xtask build`: builds imetap and shows the resulting binaries.

use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

use anyhow::{Context, Result};

use crate::process::run;
use crate::{root, table};

const BINARIES: [&str; 2] = ["imetap", "imetapd"];

#[derive(clap::Args)]
pub struct Args {
    /// Build the debug profile.
    #[arg(long)]
    debug: bool,
    /// Build for this target triple.
    #[arg(long)]
    target: Option<String>,
    /// Run fmt, clippy and the tests first.
    #[arg(long)]
    check: bool,
}

/// Builds imetap and prints where the binaries are.
pub fn build(args: Args) -> Result<()> {
    let cargo = |words: &[&str]| run(Command::new("cargo").args(words).current_dir(root()));
    if args.check {
        cargo(&["fmt", "--all", "--check"])?;
        cargo(&[
            "clippy",
            "--workspace",
            "--all-targets",
            "--",
            "-D",
            "warnings",
        ])?;
        cargo(&["test", "--workspace"])?;
    }
    let mut words = vec!["build"];
    if !args.debug {
        words.push("--release");
    }
    let mut directory = target_dir()?;
    if let Some(target) = &args.target {
        words.extend(["--target", target]);
        directory.push(target);
    }
    cargo(&words)?;

    directory.push(if args.debug { "debug" } else { "release" });
    let windows = args
        .target
        .as_ref()
        .map_or(cfg!(windows), |target| target.contains("windows"));
    let suffix = if windows { ".exe" } else { "" };
    let mut rows = Vec::new();
    for name in BINARIES {
        let path = directory.join(format!("{name}{suffix}"));
        if let Ok(metadata) = fs::metadata(&path) {
            rows.push(vec![
                name.to_string(),
                format!("{} KiB", (metadata.len() + 512) / 1024),
                path.display().to_string(),
            ]);
        }
    }
    table::print(&["Binary", "Size", "Path"], &rows, &[1]);
    Ok(())
}

/// Cargo's build directory, which need not be `target/`: `xtask` itself was built into its `debug`
/// folder.
fn target_dir() -> Result<PathBuf> {
    let exe = env::current_exe()?;
    let dir = exe.ancestors().nth(2).context("no build directory")?;
    Ok(dir.to_path_buf())
}
