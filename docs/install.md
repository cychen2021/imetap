# Install

Both platforms use the [uv](https://docs.astral.sh/uv/) script `scripts/install.py`, run with a Python that uv manages (`--managed-python`), so it does not depend on a system Python. It builds imetap (a release build with `cargo install --path .`), installs `imetap` and `imetapd` into `~/.cargo/bin`, and restarts a running `imetapd`. No separate build step is needed first.

```bash
uv run --managed-python scripts/install.py
imetap daemon start
imetap autostart enable
```

To only build, without installing, run `uv run scripts/build.py`. It makes a release build and lists the binaries (`--check` runs fmt, clippy and the tests first).

On macOS, `scripts/install.py` also builds `~/Applications/imetap.app` (with the imetap icon, and no Dock icon) around the binary and signs it with a self-signed certificate (created in the login keychain on the first run), so the Accessibility permission survives reinstalls. `imetap daemon start` and `imetap autostart` then use the app's executable, so run `imetap autostart enable` again after switching from a plain `cargo install`. An ad-hoc signed binary is identified by its hash and loses the permission on every rebuild. Only once, after the first run (when the certificate is created), remove the old imetap entry under System Settings > Privacy & Security > Accessibility and grant access again. Later runs reuse the certificate and keep the permission. `scripts/install.py --no-install` only rebuilds and re-signs the app from the installed binary, e.g. after a plain `cargo install`.

## Uninstall

```bash
uv run scripts/uninstall.py
```

It stops `imetapd`, removes the login entry, runs `cargo uninstall imetap` and, on macOS, removes `~/Applications/imetap.app`. The configuration file stays, and so does the signing certificate on macOS, so that a reinstall keeps the settings and the Accessibility permission. `--purge` also removes the configuration directory and the debug log. `--remove-cert` (macOS) also removes the certificate and its key from the login keychain. The Accessibility entry stays in System Settings until you remove it there.
