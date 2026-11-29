# Revision of cp-261124: General Comments - Round 3

Date: 2026-11-28

## Comments

1. Request: the macOS part of `docs/architecture.md` should be an item list, like the other two parts.
2. Request: `docs/configuration.md` lists the whole config file. If it duplicates `config.example.toml`, remove it.
3. Question: does `scripts/install.py` build the binaries on both platforms, and does `docs/install.md` say so?
4. Question and request: `win/app.rs` has many `pub(super)`. Are `pub(super)`, `pub(crate)`, `pub(in path)` and `pub(self)` needed, or can they be simplified? Check the other source files too.
5. Question: should the platform-independent code of `{mac, win}/hud.rs` move into a module with `fade.rs` and `reminder.rs` (and maybe `hold.rs` and `tap.rs`), or `hold.rs` and `tap.rs` into one of their own?

Asked with `AskUserQuestion` before the work:

- 3: the user chose to say plainly in `install.md` that `install.py` builds.
- 5: the user chose `src/hud/` (the shared HUD code, `fade.rs`, `reminder.rs`) and `src/input/` (`tap.rs`, `hold.rs`).

## Answers

- 2: yes, the TOML block in `configuration.md` was a shorter copy of `config.example.toml`, and it had already fallen behind (no `tap.hold_input`, no `[tray]`).
- 3: yes. `install.py` runs `cargo install --path .`, which makes a release build and copies `imetap` and `imetapd` to `~/.cargo/bin`, on Windows and macOS alike. On macOS it then wraps `imetapd` in the app bundle. `install.md` named the command but did not say that it builds, and it listed `build.py` first, as if it were a step before installing.
- 4: none of them is needed. A `pub` item in a private module (`mod hooks;`) is already visible only inside the parent module, so `pub(super)` there adds nothing. And private items of a module are visible to its child modules, so `pub(crate) fn claim_pid` in `mac/mod.rs` can be a plain `fn`. The places that used them: 7 in `win/app.rs`, 10 in `win/hooks.rs`, 3 in `win/hotkeys.rs`, 4 in `win/tray.rs`, 1 in `win/hud.rs`, and 24 in `src/mac/` (2 of them `pub(crate)`). Where the module was `pub mod` only for the CLI (`win::app`), it becomes private, and `win/mod.rs` re-exports what the CLI calls, so its constants do not become part of the library's public names.
- 5: the shared part of the two `hud.rs` files is small: the record of one appearance (start time, the offset when a new show takes over from one that is still fading, the current level) and the box sizes.

## To do

- [x] `src/win/`, `src/mac/`: replace `pub(super)` and `pub(crate)` with `pub` or private, and make the modules private where the CLI does not need them.
- [x] `src/hud/`: `fade.rs`, `reminder.rs` and the shared appearance code and box sizes of `{win, mac}/hud.rs`. `src/input/`: `tap.rs` and `hold.rs`.
- [x] `docs/architecture.md`: the macOS part as an item list, and the new layout. `CLAUDE.md`: the new layout.
- [x] `docs/configuration.md`: remove the copy of the config file, link `config.example.toml`. `docs/index.md`: its line.
- [x] `docs/install.md`: say that `install.py` builds and installs.

## Done

- `695243c`: no `pub(super)`, `pub(crate)`, `pub(in path)` or `pub(self)` is left in `src/`. In `src/win/` and `src/mac/` the items are `pub` in private modules, and `claim_pid` is private. `win::{app, doubao, hud, ime_hotkey, mingkuai, uia}` and `mac::{app, mingkuai}` are now private modules. `win/mod.rs` re-exports `run`, `is_running`, `running_debug_log` and `stop`, and `mac/mod.rs` re-exports `run`, so `cli.rs` lost its wrapper functions. Making `uia` private showed that `uia::foreground_is_chromium` was never used, so it is removed.
- `0568e4c`: `src/hud/` holds `fade.rs`, `reminder.rs` and, in `mod.rs`, the box sizes and `Appearance` (one showing of the HUD: started when, from which brightness, and its brightness now). `win/hud.rs` and `mac/hud.rs` use them instead of their own copies. `src/input/` holds `tap.rs` and `hold.rs`. `CLAUDE.md` and the paths in `review.md` follow.
- `b8d6343`: `docs/architecture.md` lists the macOS files one per item, like the Windows part, with the app bundle as an item and the artwork in its own paragraph. It also describes `hud/`, `input/` and `win/pipe.rs`. `docs/configuration.md` no longer copies the config file. It points to `config.example.toml` and keeps only what that file does not say (the macOS reminder note and how `"all_available"` looks at the system). `docs/install.md` says that `install.py` builds and installs, so no separate build step is needed, and that `build.py` only builds. `docs/index.md` follows.

## Not as asked

None

## Checks

- `cargo fmt --check`: clean.
- `cargo clippy --all-targets` for `x86_64-unknown-linux-gnu`, `x86_64-pc-windows-gnu` and `aarch64-apple-darwin`: no warnings.
- `cargo test`: 67 passed.
- Not run on Windows or macOS: the HUD now uses `hud::Appearance` on both, checked to compile only. The fade curve itself is unchanged and tested in `hud/fade.rs`.
