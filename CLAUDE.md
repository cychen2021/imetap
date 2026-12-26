# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

# imetap

A small tray tool, written in Rust, for people who type Chinese and English on Windows or macOS: it switches input methods with global hotkeys, toggles Chinese/English with a Ctrl double-tap, and shows a translucent HUD whenever the input method or its mode changes, including when focus moves to a window whose input method or mode differs.

## Status

Windows (`src/win/`) and macOS (`src/mac/`) are both implemented and in use. `AGENTS.md` is a symlink to this file.

## Commands

```bash
cargo build                                  # build
cargo xtask build [--check]                  # release build, lists the binaries (--check: fmt, clippy, tests first)
cargo xtask install                          # cargo install, plus the signed app bundle on macOS
cargo xtask uninstall [--purge]              # stop, remove the login entry, cargo uninstall, remove the app bundle
cargo xtask telemetry                        # summarise the telemetry log
cargo run -- <args>                          # run a subcommand, e.g. `cargo run -- status -v`
cargo test --workspace                       # all tests (without --workspace: imetap only, not xtask)
cargo test <name_substring>                  # tests whose name contains the substring
cargo clippy --workspace --all-targets       # lint
cargo clippy --workspace --target aarch64-apple-darwin  # lint the macOS code from another platform (compile check only)
cargo fmt --all                              # format
```

The commands of `imetap` are in [`docs/usage.md`](docs/usage.md). The daemon `imetapd` takes only `--debug`.

Detailed user documentation is in `docs/` (`index.md` links the pages). README.md keeps the overview and links there. Update the matching page when a command, a config key or the install steps change.

## Architecture

`cli.rs` is the clap CLI of `imetap` (`src/main.rs`) and the entry of the resident process `imetapd` (`src/bin/imetapd.rs`). It delegates to `imetap::win` (`src/win/`) or `imetap::mac` (`src/mac/`). The platform-independent modules (`input`, `hud`, `debug`, `state`, `ime_state`, `telemetry`, `protocol`, `config`, `daemon_path`) are unit-tested without touching the OS. [`docs/architecture.md`](docs/architecture.md) has the source tree with a line on each file, and notes on how Windows and macOS work. Read it before you change a module.

The project's own commands (build, install, uninstall, telemetry report) are in the workspace member `xtask/`, run as `cargo xtask`. Do not add scripts in another language.

Rules that the code depends on:

- All `unsafe` FFI is confined to `src/win/` and `src/mac/ffi/`, each call with a `SAFETY` comment.
- Windows: never hard-code the Microsoft Pinyin toggle hotkey. `win/ime_hotkey.rs` reads it from `HKCU\Control Panel\Input Method\Hot Keys\00000010` (default Ctrl+Space).
- Colours in `config.toml` are names, never RGB.
- Slow work (UI Automation, pipes, `SendInput`) never runs on the Windows message thread, and the hook procedures stay trivial.

Mingkuai support:

- Mingkuai is a special input method that is deeply integrated with imetap, with the server `mingkuaid`. It is documented like the others (README, `docs/`, `config.example.toml`, help text).
- It is off unless `config.toml` has `[mingkuai_integrate]` with `enabled = true` (which also takes `hotkey`, `color` and `label`). When it is off, Mingkuai is `Ime::Other`.
- The protocol is described in the doc comment of `src/protocol/mingkuai.rs`. The I/O is in `win/mingkuai.rs` (named pipe) and `mac/mingkuai.rs` (Unix socket), and both `app.rs` files run `protocol::mingkuai::keep_watching` on a thread of its own to follow its mode, since a change inside Mingkuai causes no system event.

## Conventions (from vischat)

- Error handling: `anyhow` with `Result<T>`. CLI parsing: `clap` with the `derive` feature. Rust edition 2024.
- Put unit tests in the same file as the code, and integration and CLI tests in `tests/`.
- Prefer a `use` import to an absolute path at the point of use. Write `use crate::foo::Bar;` and then `Bar`, not `crate::foo::Bar` inline.
- Keep each `use` group to a single brace level. A flat list is fine (`use crate::model::{A, B};`), but put nested paths on their own lines.
- Add doc comments to public APIs.
- Do not use semicolons or em-dashes in help messages, docs, doc comments and comments. Write two sentences, or use a comma or a colon.
- Do not hard-wrap lines in Markdown docs (README.md, this file). Write each paragraph or list item on one line.
- `x_*` and `tmp/` are scratch paths and should be gitignored, so don't commit them.
- Commit messages: in English. The headline has fewer than 10 words, starts with a capitalized verb and has no trailing period. Details go in a bullet list after one blank line. Wrap code items and file paths in backticks. Put the most important change first. Avoid vague verbs ("refactor", "enhance", "improve") when a more precise one exists. Describe moves and renames as moves and renames, not as a deletion plus an addition. A minor change gets a one-line message.
