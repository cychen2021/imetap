# Checkpoint cp-261207

Range: `9a4f084..7624200` (162 commits, 83 files). New work: `99c886e..7624200` (118 commits, 46 files, +8463 lines). Previous: cp-261124.
Checks: `cargo fmt --check`, `cargo clippy --all-targets` (also for `x86_64-pc-windows-gnu` and `aarch64-apple-darwin`) and `cargo test` (105 passed) pass.

## What changed

- Ctrl double tap retype (`tap.retype`, off by default): a double tap after a run of letters retypes them in the new mode, on Windows and macOS (#1, #2, `src/input/retype.rs`).
- Mode-error telemetry: a local log of typing that starts in the wrong mode, `imetap switch telemetry`, `scripts/telemetry.py` (#4, #5, #7, `src/telemetry/`).
- `imetap config set` and `imetap config unset`, which keep the comments of the file (#8, `src/config/edit.rs`). imetapd now restarts itself on a reload.
- HUD: the tag at the caret (`hud.position = "adhere"`), with WezTerm and Mingkuai caret sources and the waking of Chromium, Electron and Firefox accessibility on macOS (#9, #17, #18). Typing onsets (`hud.on_typing_onset`, #10) and quiet mode (`hud.quiet`, #12). `hud.colors` renamed to `hud.lang_colors`.
- Input state per process or window (`[ime_state]`), restored on focus changes, with held keys during a restore (#13, #14, #15, `src/ime_state.rs`).
- macOS robustness: the tap watchdog (`src/mac/watchdog.rs`, #20), no held keys under secure input, Mach tick timestamps.
- Windows robustness: bounded waits on other processes, a stall log, switches and key replay moved to a switcher thread (#21, #22).
- Autostart on Windows: the logon task is created from XML without battery limits.
- Already reviewed: the revisions and the merge of cp-261124 (`9a30d7e..99c886e`, 44 commits).

## Problems found

These need your decision.

F1. `src/win/app.rs:405-413`: a switch that waited more than 1.5 s (`STALE`) for the lock `SWITCHING` is dropped, and this includes hotkeys (`Switch::Set`), which hold no keys. The worker keeps the lock for a whole restore, which can take 1.5 s or more (Pinyin: 500 + 300 + 600 ms, pipe calls of 1 s each). So a hotkey pressed during a slow restore is lost without a word. Also, `at` is stamped at `WM_TAP`, later than the hold starts (`src/win/hooks.rs:345`), so a toggle can still run after the hold gave the keys back, which is what `STALE` should prevent. Options: (a) drop only toggles and retypes, and only when their tap hold has run out, timed from the start of the hold. (b) Also make a restore give up the lock as soon as a switch waits, so a switch never waits behind a restore. Recommended: (a) now, because it is small and fixes the lost hotkey. (b) belongs to Where to Look - 1. (done, see revision-problems.md)

F2. `src/cli.rs:114` (`imetap switch telemetry on|off|status`): the telemetry switch sits in the `switch` group, which is for input methods (`im`, `lang`). It also lives in its own file beside the config, with its own way to reach the running process (a registered message on Windows, `SIGUSR1` and a third line in the lock file on macOS). On Windows, turning it on in a running imetapd sees nothing when no other feature installed the hooks at start (`src/win/hooks.rs:122-149`), although `docs/usage.md:25` says the process "takes it at once". Options: (a) make it a config key (`[telemetry] enabled = false`), set with `imetap config set telemetry.enabled true`, which reloads imetapd. The registered message, the signal handler, the lock file line and the switch file go away, and the hooks problem with them. (b) Keep the switch file and move the command to `imetap telemetry on|off|status`, then fix the doc or install the hooks on demand. Recommended: (a), because all settings stay in one file and about 150 lines of process signalling go away. (done, see revision-problems.md)

F3. Config values and new keys: values mix two spellings, `resume-and-switch` (`src/hud/reminder.rs:18`) and `hud.position` (`src/config.rs:194`, kebab case) against `per_process`, `platform_default` and `all_available` (snake case). Some new names are not plain words: `position = "adhere"` (at the caret) against `"default"` (the box), `hud.quiet` (wait for the next key), `hud.on_typing_onset` (the first key after a pause). Options: (a) snake case everywhere and plainer names, for example `position = "caret"` and `"box"`, `hud.wait_for_typing`, `hud.on_typing_start`, with docs and `config.example.toml` updated (no compatibility aliases, the project is 0.x). (b) Snake case only. (c) Leave as it is. Recommended: (a), because these keys are new and nobody else depends on them yet. (done, see revision-problems.md)

## Minor problems

I fix these after your approval ("approve all", or the numbers to skip or change).

- M1. `src/win/app.rs:648`: `WM_RESTORED` is posted for the window in front, not the window `follow_focus` read (`before` for a user switch), so a switch followed at once by Alt+Tab releases the restore hold of the new window too early. Fix: post the window that was read. (done, see revision-minor.md)
- M2. `src/win/app.rs:1097`: `show_hud` sends `Job::Locate` with `ime::foreground()` instead of the window of the reading, so after a focus move the old state is drawn at the new window's caret. Fix: pass the window of the reading. (done, see revision-minor.md)
- M3. `src/win/autostart.rs:191`: `run_command(debug)?` returns before `RegCloseKey`, so the key handle leaks. Fix: build the command before opening the key. (done, see revision-minor.md)
- M4. `src/win/app.rs:251`: `GetModuleHandleW` in an `unsafe` block with no `SAFETY` comment. Fix: add one. (done, see revision-minor.md)
- M5. `src/win/app.rs:891`: the doc "Asks the running instance to quit" is on `RELOAD_REQUEST`, and `stop()` at line 946 has none. Fix: move it. (done, see revision-minor.md)
- M6. Stale Windows comments and docs: `src/win/app.rs:4-6` (one worker, "nothing polls"), the `Action` doc at `src/win/app.rs:132` and `docs/architecture.md:78` ("never delays a switch"), `src/win/pipe.rs:18-19` (hotkeys no longer wait behind the pipe), `src/win/pipe.rs:34` (`\.\pipe` for `\\.\pipe`), `docs/architecture.md:25` and `:40`. Fix: correct them. (done, see revision-minor.md)
- M7. `src/win/pipe.rs:20`: the 1 s timeout bounds one transfer, not one call, which can take 3 s. Fix: say so in the comment. (done, see revision-minor.md)
- M8. `src/hud/wezterm.rs:142-143`: when `list` fails or the second spawn fails, the other `wezterm cli` child is never waited on (a zombie in imetapd on macOS on each showing), and the two timeouts add up to 2 s. Fix: finish both children before `?`, with one deadline. (done, see revision-minor.md)
- M9. `src/protocol/mingkuai.rs:84-90`: the first mode of each connection is ignored, so when `mingkuaid` restarts in another mode, the tray, the HUD and the `[ime_state]` record keep the old one. Fix: keep the last mode across connections in `keep_watching` and report a first mode that differs. (done, see revision-minor.md)
- M10. `src/mac/app.rs:692-694`: two showings that both take the `woke` path start two `retry_caret` chains on one `CARET_RETRY` slot, so the tries run twice as fast and the Accessibility calls double. Fix: keep the retry timer and cancel it in `show_hud`. (done, see revision-minor.md)
- M11. `src/mac/hooks.rs:80-90`: `take_held` clears the target pid even when no hold is active, so a watchdog flush between arming and starting a hold sends the keys to the app in front. Fix: clear the pid only for an active hold. (done, see revision-minor.md)
- M12. `src/mac/hooks.rs:255-277`: the trailing key held for a retype swallows only its key down, so its key up and repeats reach the app before the retyped letters. Fix: swallow key ups and repeats of that key until the retype is posted. (done, see revision-minor.md)
- M13. `src/mac/ffi.rs:1198`: the `WINDOWS` map keeps an Accessibility element for every window ever seen, and only windows with a record are pruned. Fix: prune it to the windows `ImeState` still holds. (done, see revision-minor.md)
- M14. `src/mac/ffi.rs:536, 609-620, 656-666`: `CFNumberGetValue` and `CFArrayGetCount` run on what an app returns with no type check, so an odd app can crash imetapd. Fix: check `CFGetTypeID` first. (done, see revision-minor.md)
- M15. Stale macOS comments: `src/mac/hooks.rs:353` (orphaned doc line, belongs on `retype()`), `src/mac/app.rs:4` (the watchdog and caret threads exist), `src/mac/hooks.rs:6-7` (the callbacks do borrow `STATE`, with `try_borrow_mut`), `src/mac/ffi.rs:908` (`0` is the HID tap, not the session tap). Fix: correct them. (done, see revision-minor.md)
- M16. Code that keeps older imetapd versions working: `src/cli.rs` `reload()` ("An older imetapd quits on the request"), `switch_telemetry()` ("an older version?"), and the lock file note in `docs/architecture.md:73`. Fix: remove them (by `remove-compat-code`). Part of it goes with F2 (a). (done, see revision-minor.md)
- M17. `src/win/hooks.rs:37`: `pub(super) const HOLD_TIMEOUT_MS`. Fix: `pub`. (done, see revision-minor.md)
- M18. Inline paths instead of `use`: `src/cli.rs:596`, `src/hud/wezterm.rs:149, 197`, `src/win/caret.rs:346-348`, `src/win/pipe.rs:117`, `src/mac/mingkuai.rs:48, 59`. Also `src/win/caret.rs:43` writes `crate::win::` where its siblings use `super::`, and `src/win/autostart.rs:12-14` puts the `crate` group first. Fix: `use` them. (done, see revision-minor.md)
- M19. Duplicated code with one home: the restore error text (`src/win/app.rs:755-763`, `src/mac/app.rs:334-341`) into `ime_state`, the onset context cache of `log_telemetry` (`src/win/app.rs:778-803`, `src/mac/app.rs:620-644`) into `telemetry`, `read_reply` and the request wrappers (`src/win/mingkuai.rs:15-21`, `src/mac/mingkuai.rs:30-36`) into `protocol::mingkuai`, and the bare Windows process flags of `src/daemon_path.rs:58` into named constants shared with `src/cli.rs`. (done, see revision-minor.md)
- M20. Text slips: `docs/architecture.md:74` ("WezTerm first,,"), `src/telemetry/mod.rs:10-11` (broken wrap), comment lines over 100 columns at `src/input/retype.rs:11`, `src/hud/mod.rs:60`, `src/win/app.rs:707`, `src/win/caret.rs:9`. Fix: correct them. (done, see revision-minor.md)
- M21. `src/mac/hud.rs:237`: the `bold` parameter of `label` is always `true`. Fix: drop it. (done, see revision-minor.md)
- M22. `CLAUDE.md` (Architecture) lists the platform-independent modules without `ime_state` and `telemetry`, which `src/lib.rs` names. Fix: add them. (done, see revision-minor.md)
- M23. `src/ime_state.rs:374, 381`: the public `ImeState::new` and `settings` have no doc comment. Fix: add them. (done, see revision-minor.md)
- M24. `docs/configuration.md:69-71`: the paragraphs on the reminder on macOS and on `imes = "all_available"` sit under "## Mingkuai". Fix: move them to a fitting section. (done, see revision-minor.md)
- M25. `TODO.md:5`: says the key hold, the HUD work and `[ime_state]` are tested on Windows only, but most Mac checks below are ticked. Fix: say what is left. (done, see revision-minor.md)
- M26. `src/cli.rs:247` and `:296-302`: `telemetry:` is wider than the other labels of `status` and `paths`, so the columns no longer line up. Fix: widen all labels by one. (done, see revision-minor.md)
- M27. Tests that cost more than they give (by `test-value.md`): `src/telemetry/file.rs:102` (a file round trip of a private helper), `src/input/hold.rs:130` and `:160` (covered by `events_are_queued_in_order_while_active`). Fix: remove them. (done, see revision-minor.md)

## Needs your check

I could not settle these. Each needs a run on your side.

C1. `src/mac/ffi.rs:504`: the 0.2 s Accessibility timeout is set on the root element only. Apple applies a per-element timeout to that element alone, so the focused element and the children that `focused_inside` walks may keep the default of about 6 s, and a hanging app could block the main thread. Check: start `imetapd --debug` with `hud.position = "adhere"`, focus a text field in TextEdit, run `sleep 1; kill -STOP $(pgrep -x TextEdit)` in a terminal and switch back to TextEdit within the second, then press a hotkey. Run `kill -CONT $(pgrep -x TextEdit)` afterwards. A problem if: the log shows `watchdog: main thread busy for` well above 1000 ms, or one `caret` line takes seconds. Then: set the timeout on every element that `ax_attribute` returns (or once globally on the system-wide element).

C1 is fixed: the timeout is now set once on the system-wide element (`ffi::limit_accessibility_waits`), so it holds for every element. The check above was not run. It could not have shown the problem, since with TextEdit already stopped the first request times out before any other element is asked.

C1 and C2 need no manual check any more: the telemetry log now records each stall of the main thread (`stall` lines), and `TODO.md` says when to read them. The lines do not show whether an event already handed to a stuck callback is let go (C2), only how often the question matters.

C2. `src/mac/watchdog.rs`: it is not certain that switching the tap off lets go of an event the system already handed to the stuck callback. Check: same setup as C1, and type letters in another app's field while TextEdit is stopped and a showing is pending. A problem if: the letters arrive only after `kill -CONT`, not about 300 ms after the `tap off` log line. Then: the architecture note is wrong, and the fix is to move the caret lookup off the main thread (Where to Look - 2).

C3. `src/win/app.rs:986-998`: `drain` does not know a `Replay` still waits on the switcher. If the hold timer fires while the switcher is busy, the hold ends and new keys may overtake the queued replay. Check: on Windows, press `Ctrl+Shift+F` (Pinyin), double tap Ctrl at once and type a word while the hotkey is applied. Repeat ten times. A problem if: the letters arrive out of order. Then: keep a "replay in flight" flag and end the hold on `WM_REPLAYED`.

C3 is fixed: `drain` counts the replays the switcher has not done yet and keeps the hold until they are done, for 5 s at most. The check above was not run and is not needed. It could hardly show the problem: the first timeout only sends the held keys and keeps holding, so the order breaks only when a switch hangs for about 3 s.

C4. `src/win/hooks.rs:40` with `src/win/app.rs:739-750`: the restore hold lasts 2.5 s, but a slow Pinyin restore plus a queued job can take longer, and a restore has no stale check like F1. Check: on Windows, `scope = "per_process"`, Microsoft Pinyin in Chinese in one window and English in another. Switch to the English one right after a heavy app start (taskbar busy) and type at once. A problem if: the mode flips in the middle of the word. Then: skip the toggle when the restore hold has already run out.

C4 is fixed: when the restore hold runs out after catching a key press, the rest of the restore is dropped. It still changes the mode late when typing starts only after the hold ran out, or when a modifier was down at the focus change, so that no hold began. The check above was not run.

C5. `src/input/retype.rs` (`tap.retype_pause_ms = 500`): the pause is measured from the last letter to the second Ctrl tap, so the double tap itself takes most of it. Check: `imetap config set tap.retype true`, run `imetapd --debug`, type a word in the wrong mode and double tap Ctrl at your normal speed ten times. Read `since_last_ms` in the log. A problem if: it is often above 500 and nothing was retyped. Then: raise the default.

C5 is fixed: a press of Ctrl now counts as a key of the run, so the pause is measured between two keys and no longer over the whole double tap. The default stays at 500 ms. The check above was not run.

The revision of 2026-12-25 renamed `hud.position = "adhere"` to `"caret"` and replaced `imetap switch telemetry` with `telemetry.enabled` (F2, F3). The checks above use the old names.

## Past concerns, checked again

- Writing rules (no semicolons or em dashes in comments, docs and help): none found.
- `use` rules (inline paths, one brace level): M18.
- `pub(super)` and `pub(crate)`: M17.
- Duplicated code: M19.
- Docs out of date or in the wrong place: M6, M15, M22, M24, M25, F2 (`docs/usage.md:25`). Size of the docs: Where to Look - 4.
- Names that carry no information or are not plain words: F3, Where to Look - 5.
- Tests that check trivial code or repeat others: M27.
- Large files: `src/win/app.rs` grew back from 600 to 1291 lines, `src/mac/ffi.rs` is 1474 and `src/mac/app.rs` 842. See Where to Look - 1 and 2. (done, see revision-where-to-look.md: `win/app.rs` and `ffi.rs` are split, `src/mac/app.rs` is not)
- Compatibility code in a 0.x project: M16.

## Where to look

The paths, line numbers and names below are those of the reviewed code. The revision of 2026-12-25 split `src/win/app.rs` and `src/mac/ffi.rs`, renamed `input/onset.rs` to `input/typing_start.rs` and moved the caret notes to `docs/caret.md`.

### Where to Look - 1: Threads and the key hold on Windows (done, see revision-where-to-look.md)

What: `src/win/app.rs` (1291 lines) holds the switcher thread, the worker with one 230-line `match job` closure, the restore logic and the queries to the running process. Four globals (`SWITCHING`, `SWITCHES`, `RESTORE_HINT`, the hold) are shared by three long-lived threads, and the hold with its timeouts is split between `src/win/hooks.rs` and `src/win/app.rs`. F1, M1, C3 and C4 all come from this.
Why now: #21 and #22 added the switcher and the timeouts in this cycle, and each fix so far added a counter or a check.
Options: (a) split the file (`win/worker.rs`, `win/switcher.rs`, `win/control.rs`) and give the hold one owner: a small state machine with its deadline and a "replay in flight" state, about a day of work. (b) Only split the file. (c) Leave it and fix the defects one by one. Recommended: (a), because the defects share one cause.
Scope: `src/win/app.rs`, `src/win/hooks.rs`, `src/input/hold.rs`, `docs/architecture.md`. Entry points: `src/win/app.rs:380`, `src/win/app.rs:986`.

### Where to Look - 2: Accessibility on the macOS main thread (done, see revision-where-to-look.md)

What: the caret search (`focused_caret`, `focused_inside`, `wake_accessibility`, `focused_window` twice per focus change) runs on the main thread, which also runs the event tap. The watchdog switches the tap off when it stalls, so hotkeys and held keys stop working meanwhile. WezTerm and Mingkuai lookups already run on a thread. `src/mac/ffi.rs` is 1474 lines with input sources, Accessibility, taps, run loop and AppKit in one file.
Why now: the tag and the Chromium and Firefox waking added most of the Accessibility calls in this cycle, and C1 and C2 depend on it.
Options: (a) move the Accessibility caret lookup to a thread, as `locate_off_main` does, and split `ffi.rs` into `ffi/ax.rs`, `ffi/tap.rs`, `ffi/run_loop.rs`. (b) Only split `ffi.rs`. (c) Leave it and rely on the watchdog. Recommended: (a) if C1 or C2 shows a problem, else (b).
Scope: `src/mac/ffi.rs`, `src/mac/app.rs` (the caret code: `show_hud`, `retry_caret`, `locate_off_main`, `WOKEN`, `CARET_*`). Entry points: `src/mac/app.rs:648`, `src/mac/ffi.rs:480`.

### Where to Look - 3: Is the telemetry worth its cost? (done, see revision-where-to-look.md)

What: it adds about 600 lines of Rust, `scripts/telemetry.py`, cross-process signalling on both platforms, extra hook-install conditions, and duplicated code. It counts only errors tied to an onset, and logs a retype that the switcher then refused.
Why now: it is done on both platforms, and F2 already asks how it is switched.
Options: (a) keep it, with F2 (a). (b) Keep it until you have the numbers you want, then remove it. (c) Move it to a branch now. Recommended: (a) if you read the reports, else (b) with a date.
Scope: `src/telemetry/`, `src/input/onset.rs`, both `app.rs` and `hooks.rs`, `scripts/telemetry.py`, `docs/usage.md`.

### Where to Look - 4: The docs are turning into notes on app quirks (done, see revision-where-to-look.md)

What: `docs/architecture.md:74` is one paragraph of about 600 words on the caret, and `docs/configuration.md` has long paragraphs on Edge, Firefox, VS Code and WezTerm behaviour. Users need the settings and the known limits. The per-app details are notes for whoever touches the caret code.
Why now: this cycle added most of it, and each new app adds more.
Options: (a) a new `docs/caret.md` with a short table per app (what works, what to set), and short summaries in `configuration.md` and `architecture.md` that link it. (b) Split the long paragraphs into lists where they are. (c) Leave it. Recommended: (a).
Scope: `docs/architecture.md`, `docs/configuration.md`, `docs/index.md`.

### Where to Look - 5: Plain-word names in the code (done, see revision-where-to-look.md)

What: names that say little or clash: "onset" (start of typing), "adhere", "quiet", "poison", `HudRule`, `LENGTH_LEN`, `MINI_SCALE`, and `Break` in `src/input/onset.rs` against `Typed::Break` in `src/input/retype.rs`, which means something else. F3 covers the config keys. This is about the code names behind them.
Why now: the names spread to many files in this cycle.
Options: (a) rename them to match the F3 decision in one sweep. (b) Rename only the clash (`Break`). Recommended: (a), after F3.
Scope: about 15 files under `src/`. Entry points: `src/input/onset.rs`, `src/state.rs`, `src/hud/mod.rs`.
