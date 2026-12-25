# Revision of cp-261207: Comments on Where to Look

Date: 2026-12-25

## Comments

"Do as you suggested" for each of Where to Look - 1 to 5.

## Answers

No questions were asked. Two recommendations have a condition:

- Where to Look - 2 recommends (a) if C1 or C2 shows a problem, else (b). No stall was observed (C1 was fixed from reading the code, C2 waits for the `stall` telemetry), so this is (b): only split `ffi.rs`. `TODO.md` still says when to move the caret lookup off the main thread.
- Where to Look - 3 recommends (a) if the reports are read, else (b). They are to be read (`TODO.md`), so this is (a): keep the telemetry, with F2 (a) already done. No code change.

## To do

- [x] 2: split `src/mac/ffi.rs` into `ffi/mod.rs`, `ffi/ax.rs`, `ffi/tap.rs` and `ffi/run_loop.rs`.
- [x] 1: split `src/win/app.rs` into `app.rs`, `worker.rs`, `switcher.rs` and `control.rs`.
- [x] 1: give the key hold one owner with its deadline and the replays still to come, in the shared `src/input/hold.rs` where it can be tested.
- [x] 5: plain names in the code (`onset`, `poisoned`, `HudRule`, `LENGTH_LEN`, `MINI_SCALE`, the two `Break`s, `quiet`).
- [x] 4: move the notes on app behaviour to `docs/caret.md`, with short summaries in `configuration.md` and `architecture.md`.

## Done

- 231328a (Where to Look - 2): `ffi.rs` is now `ffi/` with `mod.rs`, `ax.rs`, `tap.rs` and `run_loop.rs`.
- 25d6f07 (Where to Look - 1): `win/switcher.rs`, `win/worker.rs` and `win/control.rs` took their parts of `win/app.rs` (now about 550 lines). The rules of the hold (timeouts, the window of a restore, replays still to come) are `TimedHold` in `input/hold.rs`, with two tests, and `win/hold.rs` alone owns the instance, its timer and the flag for a restore that came too late. macOS keeps using `KeyHold` as before.
- 4d28d5a (Where to Look - 5): "onset" is "typing start" everywhere (`input/typing_start.rs`, `TypingStartDetector`, `HudTypingStart`, the telemetry log line), `HudRule` is `WhenToShow`, `LENGTH_LEN` is `LENGTH_BYTES`, `MINI_SCALE` is `TAG_SCALE`, a "poisoned" run is "incomplete", the two `Break`s are `Interruption` and `Typed::Other`, `longest_quiet` is `longest_pause`. A stale "quiet mode" in `configuration.md` is corrected. `scripts/telemetry.py` still reads the old `onset` lines, checked with a made-up log of one old and one new line.
- 618f9c0 (Where to Look - 4): `docs/caret.md` has a table of apps, the user notes from `configuration.md` and the developer notes from `architecture.md`, which now link it. Linked from `docs/index.md` and `README.md`.
- Where to Look - 3: no code change.

## Not as asked

- Where to Look - 5: the word "quiet" is left in `cli.rs` ("quietly", about ending a command without a panic), which means something else. "onset" is left in `scripts/telemetry.py`, which reads old log lines. "adhere" was already renamed by F3.
- Where to Look - 1: the switcher still keeps `SWITCHING` and `SWITCHES`, and the hooks still keep `RESTORE_HINT`. They order switches against restores and are not part of the hold.

## Checks

`cargo fmt --check`, `cargo clippy --all-targets` for `x86_64-unknown-linux-gnu`, `x86_64-pc-windows-gnu` and `aarch64-apple-darwin` (no warnings) and `cargo test` (104 passed) pass after each commit, run on Linux. Nothing was run on Windows or macOS. The new `win/hold.rs` and the split files are only checked by the compiler there, and the hold rules by their tests.
