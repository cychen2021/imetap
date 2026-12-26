//! `cargo xtask install`: installs imetap with cargo. On macOS it also builds
//! `~/Applications/imetap.app` and signs it.
//!
//! An ad-hoc signed binary is identified by its hash, so every `cargo install` looks like a new app
//! to macOS and loses the Accessibility permission. The app bundle, signed with a fixed certificate
//! and identifier, keeps the permission across reinstalls and has the imetap icon.
//! `imetap daemon start` and `imetap autostart` use the bundle's executable when it exists.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};
use imetap::daemon_path::MAC_BUNDLE_EXE;

use crate::process::{installed_binary, is_running, on_path, run, status};
use crate::root;

const IDENTIFIER: &str = "io.github.cychen2021.imetap";

#[derive(clap::Args)]
pub struct Args {
    /// Only rebuild and sign the app bundle from the installed binary (macOS).
    #[arg(long)]
    no_install: bool,
    #[command(flatten)]
    certificate: Certificate,
}

/// The signing certificate, which `uninstall` names the same way.
#[derive(clap::Args)]
pub struct Certificate {
    /// Name of the signing certificate (macOS).
    #[arg(long, env = "IMETAP_CERT", default_value = "imetap Code Signing")]
    pub cert: String,
}

/// The executable inside the app bundle.
fn bundle_exe() -> Result<PathBuf> {
    let home = env::home_dir().context("no home directory")?;
    Ok(home.join(MAC_BUNDLE_EXE))
}

/// The app bundle, `~/Applications/imetap.app`.
pub fn app() -> Result<PathBuf> {
    // The executable is at `Contents/MacOS/imetapd` inside the bundle.
    let exe = bundle_exe()?;
    let app = exe.ancestors().nth(3).context("no app bundle path")?;
    Ok(app.to_path_buf())
}

/// The login keychain, which holds the certificate.
pub fn keychain() -> Result<PathBuf> {
    let home = env::home_dir().context("no home directory")?;
    Ok(home.join("Library/Keychains/login.keychain-db"))
}

/// Installs imetap, and signs it on macOS.
pub fn install(args: Args) -> Result<()> {
    let mac = cfg!(target_os = "macos");
    if args.no_install && !mac {
        bail!("--no-install only makes sense on macOS, where it signs");
    }
    let cert = &args.certificate.cert;
    let first_cert = mac && !has_certificate(cert)?;
    if first_cert {
        create_certificate(cert)?;
    }

    let was_running = !args.no_install && stop_running()?;
    if !args.no_install {
        run(Command::new("cargo")
            .args(["install", "--path"])
            .arg(root()))?;
    }

    let mut installed = installed_binary("imetapd")?;
    if mac {
        installed = make_bundle(&installed)?;
        sign(&app()?, cert)?;
    }
    if was_running || (mac && is_running()) {
        let action = if mac { "reload" } else { "start" };
        status(Command::new(installed_binary("imetap")?).args(["daemon", action]))?;
    }
    let shown = if mac { app()? } else { installed };
    println!("Installed {}", shown.display());
    if first_cert {
        println!(
            "\nOne-time step: the certificate was just created, so the Accessibility entry granted \
             to the old ad-hoc signed imetap no longer matches. In System Settings > Privacy & \
             Security > Accessibility, remove the old imetap entry with \"-\", then grant access \
             when imetap asks (or add {} with \"+\").\n\nYou will not need to do this again: later \
             runs reuse the same certificate, so the permission survives reinstalls.\n\nIf you \
             enabled autostart before, run `imetap autostart enable` again: the login entry should \
             point at the app.",
            app()?.display()
        );
    }
    Ok(())
}

/// Stops a running imetapd, which would lock its executable on Windows. Returns whether it ran.
fn stop_running() -> Result<bool> {
    if !cfg!(windows) || !is_running() {
        return Ok(false);
    }
    let Some(imetap) = on_path("imetap") else {
        return Ok(false);
    };
    status(Command::new(imetap).args(["daemon", "stop"]))?;
    Ok(true)
}

/// Builds the app bundle around the installed binary. Returns its executable.
fn make_bundle(binary: &Path) -> Result<PathBuf> {
    let app = app()?;
    let exe = bundle_exe()?;
    println!("Building {}...", app.display());
    if app.exists() {
        fs::remove_dir_all(&app).with_context(|| format!("cannot remove {}", app.display()))?;
    }
    let resources = app.join("Contents/Resources");
    fs::create_dir_all(app.join("Contents/MacOS"))?;
    fs::create_dir_all(&resources)?;
    fs::copy(binary, &exe).with_context(|| format!("cannot copy {}", binary.display()))?;
    fs::copy(
        root().join("assets/mac/icon.icns"),
        resources.join("icon.icns"),
    )
    .context("cannot copy the icon")?;
    fs::write(app.join("Contents/Info.plist"), info_plist(&version()?))?;
    Ok(exe)
}

/// The version of the imetap package.
fn version() -> Result<String> {
    let manifest: toml::Table = toml::from_str(&fs::read_to_string(root().join("Cargo.toml"))?)?;
    let version = manifest
        .get("package")
        .and_then(|package| package.get("version"))
        .and_then(|version| version.as_str())
        .context("Cargo.toml names no package version")?;
    Ok(version.to_string())
}

/// The `Info.plist` of the bundle. `LSUIElement` makes it a menu bar tool, with no Dock icon and no
/// application menu.
fn info_plist(version: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleIdentifier</key>
    <string>{IDENTIFIER}</string>
    <key>CFBundleName</key>
    <string>imetap</string>
    <key>CFBundleDisplayName</key>
    <string>imetap</string>
    <key>CFBundleExecutable</key>
    <string>imetapd</string>
    <key>CFBundleIconFile</key>
    <string>icon</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleShortVersionString</key>
    <string>{version}</string>
    <key>CFBundleVersion</key>
    <string>{version}</string>
    <key>NSHighResolutionCapable</key>
    <true/>
    <key>LSUIElement</key>
    <true/>
</dict>
</plist>
"#
    )
}

/// Whether the login keychain has the certificate.
pub fn has_certificate(name: &str) -> Result<bool> {
    let output = Command::new("security")
        .args(["find-certificate", "-c", name])
        .arg(keychain()?)
        .output()
        .context("cannot run security")?;
    Ok(output.status.success())
}

/// Creates the self-signed code signing certificate in the login keychain.
fn create_certificate(name: &str) -> Result<()> {
    println!("Creating the self-signed certificate \"{name}\" in the login keychain...");
    // It holds the private key until it is removed at the end, so only this user can open it.
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut builder = tempfile::Builder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o700));
    }
    let dir = builder.tempdir()?;
    let file = |name: &str| dir.path().join(name);
    let config = format!(
        "[req]\n\
         distinguished_name = dn\n\
         x509_extensions = ext\n\
         prompt = no\n\
         [dn]\n\
         CN = {name}\n\
         [ext]\n\
         basicConstraints = critical, CA:false\n\
         keyUsage = critical, digitalSignature\n\
         extendedKeyUsage = critical, codeSigning\n"
    );
    fs::write(file("cert.cnf"), config)?;
    // The system LibreSSL writes a PKCS#12 file that `security import` can read. OpenSSL 3 would
    // need `-legacy`.
    let openssl = "/usr/bin/openssl";
    run(Command::new(openssl)
        .args(["req", "-x509", "-newkey", "rsa:2048", "-nodes"])
        .args(["-days", "3650", "-config"])
        .arg(file("cert.cnf"))
        .arg("-keyout")
        .arg(file("key.pem"))
        .arg("-out")
        .arg(file("cert.pem"))
        .stderr(Stdio::null()))?;
    run(Command::new(openssl)
        .args(["pkcs12", "-export", "-inkey"])
        .arg(file("key.pem"))
        .arg("-in")
        .arg(file("cert.pem"))
        .arg("-out")
        .arg(file("cert.p12"))
        .args(["-passout", "pass:imetap"]))?;
    // -T lets codesign use the key without asking each time.
    run(Command::new("security")
        .arg("import")
        .arg(file("cert.p12"))
        .arg("-k")
        .arg(keychain()?)
        .args(["-P", "imetap", "-T", "/usr/bin/codesign"])
        .stdout(Stdio::null()))
}

/// Signs the app bundle with the certificate and a fixed identifier.
fn sign(target: &Path, cert: &str) -> Result<()> {
    println!("Signing {}...", target.display());
    run(Command::new("codesign")
        .args(["--force", "--sign", cert, "--identifier", IDENTIFIER])
        .arg(target))?;
    let shown = Command::new("codesign")
        .args(["--display", "--requirements", "-"])
        .arg(target)
        .output()
        .context("cannot run codesign")?;
    let text = [shown.stdout, shown.stderr].concat();
    for line in String::from_utf8_lossy(&text).lines() {
        if line.contains("designated") {
            println!("{line}");
        }
    }
    Ok(())
}
