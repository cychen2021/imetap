# Revision of cp-261124: Comments on Minor Problems

Date: 2026-11-28

## Comments

1. "Approve all": fix every open M item of `review.md`. M4 and M5 no longer apply (see `review.md`), so the open ones are M1, M2, M3, M6, M7, M8 and what is left of M9.

## Answers

None (no questions).

## To do

- [x] M1: `use` imports instead of inline `std::` paths, in the whole of `src/`.
- [x] M2, M3: one `config::ensure_file` for "write the default config if missing", and one `open` per platform that checks whether the system opened the file. Used by `src/cli.rs`, `src/win/tray.rs` and `src/mac/tray.rs`.
- [x] M6: rename `show` to `changed` in `src/win/app.rs`.
- [x] M7: install the keyboard and mouse hooks also when `hud.wait_for_text_field` is on (`src/win/hooks.rs`).
- [x] M8: release the cancellable run loop timers on macOS (`src/mac/ffi.rs`).
- [x] M9: drop the serde-only checks from the Mingkuai config test (`src/config.rs`).

## Done

- `0a50989` (M1): inline `std::` paths are now `use` imports in the whole of `src/` (12 files), and `HDC` is imported in `src/win/hud.rs`. `protocol::mingkuai::socket_path` now uses `anyhow::Context` for a missing `HOME`, and it compiles on every platform, since it only joins a path (otherwise its imports were unused on Windows).
- `0ecc692` (M2, M3): `config::ensure_file` writes the default config when missing and returns the path. `imetap init`, `imetap config edit` and both tray menus use it. The Windows `ShellExecuteW` call is now one `win::open`, used by the CLI and the tray, which fails when the call returns an error code (32 or less). `mac::open` now also fails when `open` exits with an error.
- `7b7577a` (M6): `show` is now `changed` in `win::app::drain`.
- `5bfb58c` (M7): the keyboard and mouse hooks are also installed when `hud.wait_for_text_field` and `hud.on_window_switch` are on (the same condition under which the HUD waits for a text field).
- `8426179` (M8): `ffi::Timer` owns its reference to the run loop timer and releases it on drop. The triple tap timer is dropped when it fires, and the debounce timer when the next one replaces it, so at most one fired timer is kept instead of one per event.
- `da5e2f8` (M9): the Mingkuai config test keeps the checks that the template hides Mingkuai, that its hotkey follows `enabled` and that an empty label is rejected. The default value and `unknown = 1` checks are gone.
- `review.md`: M1 to M3 and M6 to M9 are marked done, and the line numbers of Where to Look - 2 are updated.

## Not as asked

None

## Checks

- `cargo fmt --check`: clean.
- `cargo clippy --all-targets` for `x86_64-unknown-linux-gnu`, `x86_64-pc-windows-gnu` and `aarch64-apple-darwin`: no warnings.
- `cargo test`: 57 passed.
- Not run on Windows or macOS: `win::open`, the wider hook install (M7) and the timer release (M8) are checked to compile only.
