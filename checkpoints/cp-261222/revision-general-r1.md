# Revision of cp-261222: General Comments - Round 1

Date: 2026-12-26

## Comments

- Use `xtask` instead of Python scripts. Convert all the scripts to `xtask` commands and remove the dependency on Python.

## Answers

No questions.

## To do

- [x] Add the `xtask/` workspace member with `build`, `install`, `uninstall` and `telemetry`, and the `cargo xtask` alias in `.cargo/config.toml`.
- [x] Delete `scripts/` and the `__pycache__/` line of `.gitignore`.
- [x] Update `CLAUDE.md`, `README.md`, `docs/install.md`, `docs/usage.md`, `docs/architecture.md`, `TODO.md` and the doc comment in `src/daemon_path.rs`.
- [x] Add a `TODO.md` item for `cargo xtask install` and `uninstall` on macOS and Windows, which cannot run here.

## Done

All in `714d8d7`.

- `xtask/`: `cargo xtask build`, `install`, `uninstall` and `telemetry`, with the options of the scripts. It takes the configuration, debug log, telemetry log and app bundle paths from the `imetap` library, which the scripts had copied by hand. The alias is in `.cargo/config.toml`.
- `scripts/` is deleted, and `.gitignore` no longer lists `__pycache__/`.
- Docs, `TODO.md` and the doc comment in `src/daemon_path.rs` name the new commands. `CLAUDE.md` also says not to add scripts in another language, and its `test`, `clippy` and `fmt` commands now cover the whole workspace.
- Two tests: the telemetry report reads the lines `imetapd` writes, and a binary in the build directory is not taken for the installed one.

## Not as asked

Behavior that differs from the scripts:

- `build` lists the binaries in Cargo's build directory. `build.py` looked only in `target/`, so it listed nothing on a machine that builds elsewhere.
- Finding the installed `imetap` skips the build directory, which `cargo run` puts on `PATH` on Windows.
- `build --check` covers `xtask` too.
- Output is plain text, without the colours and box tables of `rich`.
- A failed command makes `xtask` exit with 1, not with the code of that command.

The skills in `.claude/skills` (a submodule shared with other projects) still contain Python and were left alone.

## Checks

- `cargo fmt --all --check`: pass.
- `cargo clippy --workspace --all-targets -- -D warnings`: pass on Linux, `aarch64-apple-darwin` and `x86_64-pc-windows-gnu`.
- `cargo test --workspace`: 106 passed (104 in `imetap`, 2 in `xtask`).
- `cargo xtask build --check`: pass.
- `cargo xtask telemetry` gives the same numbers as `telemetry.py` on a sample log.
- `cargo xtask install` and `uninstall --purge` into temporary folders on Linux: pass. The macOS and Windows steps did not run (see `TODO.md`).
