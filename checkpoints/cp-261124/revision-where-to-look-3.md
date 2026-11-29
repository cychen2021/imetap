# Revision of cp-261124: Comments on Where to Look - 3

Date: 2026-11-29

## Comments

1. Where to Look - 3: "Actually, I think we shouldn't hide mingkuai. Instead, treat it as a special IME that is deeply integrated with imetap." So the rule that keeps Mingkuai out of the docs, the README, `config.example.toml` and the help text goes away, and Mingkuai is documented like the other input methods.

## Answers

None (no questions).

## To do

- [x] `config.example.toml`: add `[mingkuai_integrate]` with its defaults.
- [x] `docs/` and `README.md`: describe the Mingkuai support (usage, configuration, platform notes, architecture files).
- [x] `src/cli.rs`, `src/config.rs`, `src/protocol/mingkuai.rs`, `src/state.rs`: drop the words "hidden", and name Mingkuai in the help text. Turn the test of the hidden support into a test of the documented one.
- [x] `CLAUDE.md`: replace the "Hidden Mingkuai support" rules.

## Done

- Mingkuai is documented in one commit: `config.example.toml` has `[mingkuai_integrate]` (the template test still passes), `README.md`, `docs/usage.md`, `docs/configuration.md` (a Mingkuai section), `docs/platform-notes.md` and `docs/architecture.md` (the three `mingkuai.rs` files) mention it, the `switch im` help names it, the word "hidden" is gone from `src/` comments, and `CLAUDE.md` no longer says to hide it. The test `the_mingkuai_support_is_hidden_and_off_by_default` is now `the_mingkuai_support_is_off_by_default` and no longer asserts that the template lacks Mingkuai.

## Not as asked

- The switch `[mingkuai_integrate] enabled` stays, off by default, because Mingkuai is useful only where its server `mingkuaid` runs. Choosing a different design (for example the general custom input method of option (b)) was not asked.

## Checks

- `cargo fmt --check`: clean.
- `cargo clippy --all-targets` for the host and `aarch64-apple-darwin`: no warnings.
- `cargo test`: 59 passed.
- Not run on Windows or macOS.
