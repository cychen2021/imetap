# Revision of cp-261124: Comments on Problems Found

Date: 2026-11-28

## Comments

1. "F1. (a)": rename the config keys as option (a) of F1 says: `tray.enable_lang_indicator` to `tray.lang_indicator`, `[mingkuai-integrate]` with `enable` to `[mingkuai_integrate]` with `enabled`, and the top-level `enable` to `imes`.

The comment first sat under "Comments on Needs Your Check", and the user moved it to "Comments on Problems Found" afterwards. This file was named `revision-needs-check.md` until then.

## Answers

None (no questions).

## To do

- [x] `src/config.rs`, `src/cli.rs`, `src/state.rs`, `src/win/`, `src/mac/`, `src/protocol/mingkuai.rs`: the three renames, in code, tests, comments and messages.
- [x] `config.example.toml`, `docs/configuration.md`, `README.md`, `CLAUDE.md`: the new names.

## Done

- `54ff171`: the top-level `enable` is now `imes` (the type `config::Enable` is now `config::Imes`), `tray.enable_lang_indicator` is now `tray.lang_indicator`, and `[mingkuai-integrate]` with `enable` is now `[mingkuai_integrate]` with `enabled`. Code, tests, doc comments, `config.example.toml`, `docs/configuration.md`, the README and `CLAUDE.md` follow. `rg` finds none of the old names outside `checkpoints/` (only `debug::enable` and `autostart enable`, which mean something else). A `config.toml` with the old names now fails to load with "unknown field", since unknown keys are errors. There is no fallback, as the project has no compatibility promise yet.

## Not as asked

None

## Checks

- `cargo fmt --check`: clean.
- `cargo clippy --all-targets` for `x86_64-unknown-linux-gnu`, `x86_64-pc-windows-gnu` and `aarch64-apple-darwin`: no warnings.
- `cargo test`: 57 passed.
