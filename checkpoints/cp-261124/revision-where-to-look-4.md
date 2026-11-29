# Revision of cp-261124: Comments on Where to Look - 4

Date: 2026-11-29

## Comments

1. Where to Look - 4: "I think this has been addressed in previous changes?"

## Answers

Yes. `review.md` already marked it done. The evidence:

- `docs/` exists with `index.md`, `architecture.md`, `configuration.md`, `install.md`, `platform-notes.md` and `usage.md`.
- `docs/architecture.md` (67 lines) holds the source tree with a line on each file, and the notes on how Windows and macOS work.
- `CLAUDE.md` is 59 lines. It keeps the commands, the rules the code depends on and the conventions, and links to `docs/architecture.md`.
- The move was made in `006b6c7` ("Condense `CLAUDE.md` and move its details to `docs/`"), and `b7dc62e` added the file descriptions.

## To do

- [x] Nothing to change.

## Done

No change. Checked that `docs/` and the condensed `CLAUDE.md` are in place.

## Not as asked

None

## Checks

No code changed, so the gate was not run again.
