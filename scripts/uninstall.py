#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.11"
# dependencies = ["typer>=0.12", "rich>=13"]
# ///
"""Uninstalls imetap: stops imetapd, removes the login entry, runs `cargo uninstall` and, on macOS,
removes ~/Applications/imetap.app.

The configuration file and the signing certificate stay unless asked for, so that a later install
keeps the settings and the Accessibility permission.

Usage: scripts/uninstall.py [--purge] [--remove-cert] [--cert NAME]
"""

import os
import shutil
import sys
import tempfile
import time
from pathlib import Path
from typing import Annotated

import typer

# Importing install.py would otherwise leave a __pycache__ directory in scripts/.
sys.dont_write_bytecode = True
from install import APP, KEYCHAIN, console, has_certificate, is_running, run  # noqa: E402


def main(
    purge: Annotated[
        bool, typer.Option("--purge", help="Also remove the configuration directory and the debug log.")
    ] = False,
    remove_cert: Annotated[
        bool, typer.Option("--remove-cert", help="Also remove the signing certificate and its key (macOS).")
    ] = False,
    cert: Annotated[
        str, typer.Option(envvar="IMETAP_CERT", help="Name of the signing certificate (macOS).")
    ] = "imetap Code Signing",
) -> None:
    """Uninstall imetap."""
    mac = sys.platform == "darwin"
    if remove_cert and not mac:
        console.print("[red]--remove-cert only makes sense on macOS, where install.py signs.[/]")
        raise typer.Exit(1)

    imetap = shutil.which("imetap")
    if imetap:
        # Before the binary goes: it knows how to stop imetapd and where the login entry is.
        run([imetap, "daemon", "stop"], check=False)
        wait_until_stopped()
        run([imetap, "autostart", "disable"], check=False)
    else:
        console.print("[yellow]imetap is not on PATH, so imetapd and the login entry are left as they are.[/]")

    result = run(["cargo", "uninstall", "imetap"], check=False)
    if result.returncode != 0:
        console.print("[yellow]cargo uninstall failed. imetap may not have been installed with cargo.[/]")

    if mac and APP.exists():
        console.print(f"Removing {APP}...")
        shutil.rmtree(APP)
    if remove_cert:
        if has_certificate(cert):
            run(["security", "delete-identity", "-c", cert, str(KEYCHAIN)], check=False)
        else:
            console.print(f'[yellow]The login keychain has no certificate "{cert}".[/]')
    if purge:
        remove(config_dir())
        remove(Path(tempfile.gettempdir()) / "imetap-debug.log")
    console.print("[bold green]Uninstalled[/] imetap")
    if mac and not remove_cert:
        console.print(
            "The Accessibility entry for imetap stays in System Settings > Privacy & Security > "
            'Accessibility. Remove it there with "-" if you do not reinstall.'
        )


def wait_until_stopped() -> None:
    """Waits up to five seconds for imetapd to exit, so that its executable can be removed."""
    for _ in range(50):
        if not is_running():
            return
        time.sleep(0.1)
    console.print("[yellow]imetapd is still running.[/]")


def config_dir() -> Path | None:
    """The configuration directory, found as imetap finds it."""
    xdg = os.environ.get("XDG_CONFIG_HOME")
    if xdg:
        return Path(xdg) / "imetap"
    if sys.platform == "win32":
        appdata = os.environ.get("APPDATA")
        return Path(appdata) / "imetap" if appdata else None
    if sys.platform == "darwin":
        return Path.home() / "Library/Application Support/imetap"
    return Path.home() / ".config/imetap"


def remove(path: Path | None) -> None:
    """Removes a file or a directory, if it exists."""
    if path is None or not path.exists():
        return
    console.print(f"Removing {path}...")
    if path.is_dir():
        shutil.rmtree(path)
    else:
        path.unlink()


if __name__ == "__main__":
    typer.run(main)
