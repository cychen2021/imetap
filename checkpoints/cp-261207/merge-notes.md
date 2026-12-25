# Merge of cp-261207 into main

Date: 2026-12-25

## Parallel commits

- `dd9e019` Update Claude skills
- `296ef27` Add checkpoint cp-261222
- `79b20f4` Merge pull request #23 from cychen2021/win-thread-layout
- `729ec2f` Read the input method on the foreground window's layout
- `a390878` Show the build commit in `--version`

The one conflict was in `docs/architecture.md`, where both sides changed the notes around the Windows threads. Both changes are kept.

## Rules applied to them

Checked in `build.rs`, `src/cli.rs`, `src/bin/imetapd.rs`, `src/win/ime.rs`, `docs/usage.md` and `docs/architecture.md`.

- Renamed names, config keys and values (`onset`, `HudRule`, `adhere`, `resume-and-switch`, `imetap switch telemetry`, `ffi.rs` and the others): no use of an old form. The only `onset` left is in `scripts/telemetry.py`, which reads old log lines.
- Comment wrapping (M20): rewrapped the doc of `follow_foreground_layout` in `src/win/ime.rs`.
- `SAFETY` comments, `use` rules, doc comments, punctuation and code for older versions: nothing to change.

## Left as it is

- `cargo run -- <args>` in `CLAUDE.md` fails for lack of `default-run`, and `build.rs` does not watch `Cargo.lock`. These are M28 and M29 of cp-261222, which decides them.

## Checks

After the merge and the change above, `cargo fmt --check`, `cargo clippy --all-targets` for `x86_64-unknown-linux-gnu`, `x86_64-pc-windows-gnu` and `aarch64-apple-darwin` (no warnings) and `cargo test` (104 passed) pass, run on Linux. `imetap --version` shows the commit. Nothing was run on Windows or macOS.
