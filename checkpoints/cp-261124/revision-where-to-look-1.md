# Revision of cp-261124: Comments on Where to Look - 1

Date: 2026-11-28

## Comments

1. Where to Look - 1: the user's earlier Hammerspoon and AutoHotkey scripts should not be mentioned anywhere. (Asked with `AskUserQuestion`, since the comment could also be read as asking to mention them more. The user answered: delete them, "You shouldn't".)
2. Where to Look - 1: where `CLAUDE.md` says the macOS port has not been run, remove it. It is wrong.

## Answers

None (no questions).

## To do

- [x] `CLAUDE.md`, `docs/architecture.md`, `src/mac/mod.rs`, `src/input/tap.rs`: remove every mention of `hotkeys.ahk`, `ime.lua`, Hammerspoon, AutoHotkey and IMEInd.
- [x] `CLAUDE.md`, `docs/platform-notes.md`, `src/mac/mod.rs`: remove the claims that the macOS port is untested or has never run.
- [x] `review.md`: mark Where to Look - 1 as settled and correct the "never run" claims.

## Done

- `42621ef`: no mention of `hotkeys.ahk`, `ime.lua`, Hammerspoon, AutoHotkey or IMEInd is left outside `checkpoints/`. The background paragraph in `docs/architecture.md` now only gives the two Windows facts that shape the design, `src/mac/mod.rs` no longer calls itself a port of `ime.lua`, and the comment on the tap defaults in `src/input/tap.rs` names the config keys instead of the scripts. `CLAUDE.md` now says that Windows and macOS are both implemented and in use. The "untested" and "never run" claims are gone from `CLAUDE.md`, `docs/platform-notes.md` and `src/mac/mod.rs`.
- `review.md`: Where to Look - 1 is marked settled, and the "never run" claim under "What changed" is marked wrong. `revision-needs-check.md` no longer says the claim stays true.

## Not as asked

The older records in `checkpoints/cp-261124/` (`review.md` and the revision files) still name the macOS port as untested where they describe what was believed at the time. They are left as they are, with a note where they made the claim.

## Checks

- `cargo fmt --check`: clean.
- `cargo clippy --all-targets --target aarch64-apple-darwin`: no warnings (only comments changed in code).
- `cargo test`: 57 passed.
