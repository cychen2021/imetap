# Revision of cp-261207: Comments on Problems Found

Date: 2026-12-25

## Comments

"Do as you suggested": F1, F2 and F3 by the option that `review.md` recommends, (a) for each.

## Answers

No questions were asked.

## To do

- [x] F1: drop only toggles and retypes, never hotkeys, and time them from the start of their tap hold (`src/win/app.rs`, `src/win/hooks.rs`).
- [x] F2: replace `imetap switch telemetry` with the config key `telemetry.enabled`, and remove the switch file, the window message, `SIGUSR1` and the third line of the lock file.
- [x] F3: snake case values and plainer names: `hud.position = "box" | "caret"`, `hud.wait_for_typing`, `hud.on_typing_start`, `reminder.mode = "resume_and_switch"`. No aliases for the old names.

## Done

- F1: `b87b792`. The switcher drops only toggles and retypes, timed from `TAP_HOLD_AT`.
- F2: `f6f970e`. `[telemetry] enabled` in `src/config.rs` and `config.example.toml`. The switch file, `imetap_telemetry`, `SIGUSR1` and the third lock file line are gone.
- F3: `acb4750`. Key and value names in code, docs, `config.example.toml` and `TODO.md`.

## Not as asked

- F3 renames the config keys and values and the code that carries them. Other code names such as `onset` (also in the telemetry log lines) stay, since they belong to Where to Look - 5, which has no comment.

## Checks

`cargo fmt --check`, `cargo clippy --all-targets` for Linux, `x86_64-pc-windows-gnu` and `aarch64-apple-darwin`, and `cargo test` pass (102 tests). Nothing was run on Windows or a Mac.
