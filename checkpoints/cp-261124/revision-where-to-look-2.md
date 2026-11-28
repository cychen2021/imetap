# Revision of cp-261124: Comments on Where to Look - 2

Date: 2026-11-28

## Comments

1. Where to Look - 2: "Also do (a)": move the platform-independent decisions of the two `app.rs` files into pure, tested functions (the show-the-HUD decision, and the Mingkuai watch loop taking a callback), and keep the OS calls in place. Option (b) was done before (`5f4552c`).

## Answers

None (no questions).

## To do

- [x] `src/state.rs`: `HudRule`, which remembers the last state (and the last state in a text field) and decides, for each reading, whether the state changed and whether the HUD shows. Used by `src/win/app.rs` and `src/mac/app.rs`, with tests.
- [x] `src/protocol/mingkuai.rs`: `keep_watching`, the watch loop (skip the first message, call back on each change, try again every 5 seconds), taking the platform's `watch` and a callback. Used by both `app.rs` files.

## Done

- `8e128ef`: `state::HudRule` remembers the last state and the last state in a text field, and `HudRule::read` takes a snapshot with a `Reading` (`Asked`, `Changed { text_field }` or `MingkuaiMode`) and returns a `Decision` (`changed`, for the tray, and `show`). Both `app.rs` files use it, and `state::text_field_change` is gone. The test of the text field rule now goes through `HudRule`, and a new test covers the first reading, `on_window_switch` off, asking and Mingkuai. On macOS, `probe` now takes a `Reading` instead of two flags, and `set_last` became `read_state`. `docs/architecture.md` says that `state.rs` decides when the HUD shows.
- `d310862`: `protocol::mingkuai::watch_changes` runs one connection (the first mode is skipped, each later one calls back) and `keep_watching` runs it for good, 5 seconds apart. Both take the platform's `watch` and a callback. The two `spawn_mingkuai_watcher` functions now only pass those in. A test checks that only the modes after the first are reported. `CLAUDE.md` names `keep_watching`.
- `review.md`: Where to Look - 2 is marked done, with the new entry points.

## Not as asked

- Where the two copies differed, `HudRule` follows one of them. A new Mingkuai mode now shows the HUD on Windows only when the state changed and Mingkuai is active, as macOS did. Before, Windows showed it whenever Mingkuai was active, so a Ctrl double tap in Mingkuai showed the HUD twice (once for the toggle, once for the reported mode).
- `HudRule` is in `src/state.rs`, as the review suggested, next to `Snapshot`, not in `src/hud/`.

## Checks

- `cargo fmt --check`: clean.
- `cargo clippy --all-targets` for `x86_64-unknown-linux-gnu`, `x86_64-pc-windows-gnu` and `aarch64-apple-darwin`: no warnings.
- `cargo test`: 59 passed (two new tests).
- Not run on Windows or macOS: the two `app.rs` files are checked to compile only.
