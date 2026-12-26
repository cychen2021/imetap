//! `cargo xtask`: the project's own commands, which build, install and uninstall imetap and
//! summarise its telemetry.

mod build;
mod install;
mod process;
mod table;
mod telemetry;
mod uninstall;

use std::path::{Path, PathBuf};

use anyhow::Result;
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(
    bin_name = "cargo xtask",
    about = "Build, install and uninstall imetap."
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Build imetap and show where the binaries are.
    Build(build::Args),
    /// Install imetap with cargo, and on macOS build and sign the app bundle.
    Install(install::Args),
    /// Stop imetapd, remove the login entry and uninstall imetap.
    Uninstall(uninstall::Args),
    /// Summarise the log of mode errors (telemetry).
    Telemetry(telemetry::Args),
}

/// The root of the repository.
fn root() -> PathBuf {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    dir.parent().unwrap_or(dir).to_path_buf()
}

fn main() -> Result<()> {
    match Cli::parse().command {
        Command::Build(args) => build::build(args),
        Command::Install(args) => install::install(args),
        Command::Uninstall(args) => uninstall::uninstall(args),
        Command::Telemetry(args) => telemetry::report(args),
    }
}
