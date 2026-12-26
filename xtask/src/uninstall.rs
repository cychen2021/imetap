//! `cargo xtask uninstall`: stops imetapd, removes the login entry, runs `cargo uninstall` and, on
//! macOS, removes `~/Applications/imetap.app`.
//!
//! The configuration file and the signing certificate stay unless asked for, so that a later install
//! keeps the settings and the Accessibility permission.

use std::fs;
use std::path::Path;
use std::process::Command;
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use imetap::{config, debug};

use crate::install::{Certificate, app, has_certificate, keychain};
use crate::process::{is_running, on_path, status};

#[derive(clap::Args)]
pub struct Args {
    /// Also remove the configuration directory and the debug log.
    #[arg(long)]
    purge: bool,
    /// Also remove the signing certificate and its key (macOS).
    #[arg(long)]
    remove_cert: bool,
    #[command(flatten)]
    certificate: Certificate,
}

/// Uninstalls imetap.
pub fn uninstall(args: Args) -> Result<()> {
    let mac = cfg!(target_os = "macos");
    if args.remove_cert && !mac {
        bail!("--remove-cert only makes sense on macOS, where `install` signs");
    }

    if let Some(imetap) = on_path("imetap") {
        // Before the binary goes: it knows how to stop imetapd and where the login entry is.
        status(Command::new(&imetap).args(["daemon", "stop"]))?;
        wait_until_stopped();
        status(Command::new(&imetap).args(["autostart", "disable"]))?;
    } else {
        println!("imetap is not on PATH, so imetapd and the login entry are left as they are.");
    }

    if !status(Command::new("cargo").args(["uninstall", "imetap"]))?.success() {
        println!("cargo uninstall failed. imetap may not have been installed with cargo.");
    }

    if mac {
        let app = app()?;
        if app.exists() {
            remove(&app)?;
        }
    }
    if args.remove_cert {
        let cert = &args.certificate.cert;
        if has_certificate(cert)? {
            status(
                Command::new("security")
                    .args(["delete-identity", "-c", cert])
                    .arg(keychain()?),
            )?;
        } else {
            println!("The login keychain has no certificate \"{cert}\".");
        }
    }
    if args.purge {
        if let Some(dir) = config::config_path().as_deref().and_then(Path::parent) {
            remove(dir)?;
        }
        remove(&debug::log_path())?;
    }
    println!("Uninstalled imetap");
    if mac && !args.remove_cert {
        println!(
            "The Accessibility entry for imetap stays in System Settings > Privacy & Security > \
             Accessibility. Remove it there with \"-\" if you do not reinstall."
        );
    }
    Ok(())
}

/// Waits up to five seconds for imetapd to exit, so that its executable can be removed.
fn wait_until_stopped() {
    for _ in 0..50 {
        if !is_running() {
            return;
        }
        thread::sleep(Duration::from_millis(100));
    }
    println!("imetapd is still running.");
}

/// Removes a file or a directory, if it exists.
fn remove(path: &Path) -> Result<()> {
    if !path.exists() {
        return Ok(());
    }
    println!("Removing {}...", path.display());
    let removed = if path.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    };
    removed.with_context(|| format!("cannot remove {}", path.display()))
}
