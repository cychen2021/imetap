# Merge notes of cp-261124

## Parallel commits

- `ce46d78` Hand over to the signed app bundle on macOS (`README.md`, `src/mac/app.rs`, `src/mac/mod.rs`)

## Rules from the review and where they were applied

- `src/mac/` is split by job (`ime.rs`, `autostart.rs`, ...): the parallel `repair_autostart` went into `src/mac/autostart.rs` (as `repair`, re-exported as `repair_autostart`), and the `last_chinese` change (Mingkuai is never recorded, Shuangpin is the fallback) went into `src/mac/ime.rs`. `exec_bundle` stays in `src/mac/mod.rs` with the process management.
- The README was reduced to an overview that links `docs/`: the parallel one-line edit of the macOS note was dropped, and the Shuangpin fallback is in `docs/platform-notes.md` instead. The "macOS port is untested" wording was not carried over (the port has run, see `revision-where-to-look-1.md`).
- No semicolons or em dashes, no `pub(crate)`-style visibility: the parallel code uses none.

## Left as it was

- `exec_bundle` has `use std::os::unix::process::CommandExt` inside the function. The import rule prefers the top of the file, but the trait is needed only there, so it was left.

## Checks

`cargo fmt`, `cargo clippy --all-targets` (also for `aarch64-apple-darwin`) and `cargo test` (59 passed) are clean.
