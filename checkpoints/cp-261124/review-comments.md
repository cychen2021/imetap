# Review on Checkpoint cp-261124

## General Comments - Round 1 [DONE]

- Can we rename `imetap` to `imetapd` and `imetapctl` to `imetap` and make the latter the CLI tool for both Windows and macOS?
- Group the CLI commands:`
  - `daemon`: `run`, `start`, `stop`, remove `restart` and add `reload` which reloads the configuration
  - `switch`: `im` (the old `set`), `lang` (the old `toggle`)
  - Add a command `paths` (which includes `config path`)
  - Add a command `init` (which includes `config init`)
  - `config`: remove `path`, `init`, `check`, and `help`. `edit` should open the configuration file in `$EDITOR` or the default GUI editor with `--gui`
  - Remove the `help` command as we need only `--help`

## General Comments - Round 2 [DONE]

- Do `{win, mac}/{doubao, mingkuai}.rs` duplicate `protocol/{doubao, mingkuai}.rs`?
- The `enable` setting should take either an array or a string `"all_available"`. The latter means all supported input methods available on the system.

## General Comments - Round 3 [DONE]

- The mac part in `architecture.md` should follow the other two parts and uses an item list.
- `configuration.md` list the whole config file structure. If it duplicates the info in `config.example.toml`, remove it.
- Does `scripts/install.py` also build the binaries on both platforms? If so, is this explicitly expressed in `install.md`?
- `win/app.rs` has many `pub(super)` declarations. I don't like `pub(super)`, `pub(crate)` and `pub(in path)` and `pub(self)`. Are they truly necessary, or can we simplify them? Also check aross the other source files for similar patterns.
- Should we extract the platform-agnostic code from `{mac, win}/hud.rs` and group it with `{fade, reminder}.rs`, and maybe `{hold, tap}.rs` into a separate module `ui/`? We can also group `{hold, tap}.rs` separately.

## Comments on Needs Your Check [DONE]

- I don't think we need to test the two specifically. We will find any bugs as we use the tool.

## Comments on Problems Found [DONE]

- F1. (a)

## Comments on Minor Problems [DONE]

Approve all.

## Comments on Where to Look - 1 [DONE]

- You don't mention anything about my previous Harmmmerspoon/AutoHotkey scripts anywhere.
- If CLAUDE.md says like "hasn't run on macOS", remove it. It's wrong.

## Comments on Where to Look - 2 [DONE]

- Also do (a)

## Comments on Where to Look - 3 [DONE]

- Actually, I think we shouldn't hide mingkuai. Instead, treat it as a special IME that is deeeply integrated with imetap.

## Comments on Where to Look - 4 [DONE]

- I think this has been addressed in previous changes?
