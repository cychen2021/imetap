# TODO

## Test on a Mac

The key hold, the HUD feature work (`hud.position`, `hud.on_typing_start`, `hud.wait_for_typing`) and `[ime_state]` were built and tested on Windows first and have since been checked on a Mac, apart from the items below that are not ticked.

### Key hold (`input/hold.rs`)

On macOS the keys typed while a restore of `[ime_state]` is pending are held by the event tap and posted afterwards. Set `[ime_state] scope = "per_process"`, give two apps different input sources, start `imetapd --debug`, and read the `restore` lines in the debug log.

- [x] A word typed at once after Command+Tab arrives whole, in order, and in the restored source.
- [x] Shortcuts typed during the hold (Command+C, Shift+letter) arrive with their modifiers.
- [x] Command+Tab itself still works while a restore is pending: no hold starts while a modifier is down.
- [x] Holding a key down across the switch does not leave it stuck.
- [x] When the restore takes too long (Mingkuai's server stopped, with `fixed_per_process:mingkuai:en`), the keys come out after 2.5 s at most.
- [x] Typing in an app with no restore pending is never delayed.
- [x] Typing in app A and switching on to app B within a fraction of a second leaves the letters in A, not in B.
- [x] `startup` set while Mingkuai's server is down stops retrying once another app is in front.

### `hud.position = "caret"`

Run `imetap config set hud.position caret`, start `imetapd --debug`, and read the `caret` lines in the debug log.

- [x] The tag shows below and right of the caret in TextEdit, Safari, Chrome, Firefox, VS Code, Terminal and Word. Note which apps fall back to the box. Found: TextEdit, Safari, Terminal. The box: Edge (Chrome is not installed), Firefox, VS Code, Word, which give no caret without their accessibility turned on.
- [x] Edge, after a restart of it, gets the tag once imetap turns its accessibility on (`ffi::wake_accessibility`, the `caret woke` line).
- [x] VS Code, VS Code - Insiders (Electron, `AXManualAccessibility`, with `"editor.editContext": false`) and Firefox (`AXEnhancedUserInterface`, told by `XUL`) get the tag the same way, also right after they start.
- [x] It fades like the box, is click-through and never takes the focus.
- [x] Near the screen edges and the Dock it stays on screen, and goes above the caret at the bottom.
- [x] On a second screen (above, below or beside the primary one) it lands at the caret. Tested beside and above-left. No screen below was at hand.
- [x] With no text field focused (Finder, the desktop), the box shows.
- [x] A hung app does not stall imetap (the Accessibility request times out after 0.2 s).
- [x] In WezTerm, with `hud.wezterm_caret` on, the tag lands at the cursor (the `caret wezterm` line), in a split pane too, and a showing that comes during the lookup replaces it. The lookup takes about 30 ms.
- [x] With Mingkuai as the input method and a `mingkuaid` that has `get_caret`, an app that tells Accessibility nothing gets the tag at the caret (the `source=mingkuai` line). Tested in WezTerm with `hud.wezterm_caret` off, after a fix in Mingkuai (4343788). WezTerm tells Mingkuai its caret only from the first key after a switch to it, so a showing at the switch itself gets the box there.
- [ ] With Mingkuai as the input method and `hud.wezterm_caret` on, type in another app, switch to WezTerm and toggle the mode: the tag lands at the WezTerm cursor (`source=wezterm`), not where Mingkuai last saw a caret.

### `hud.on_typing_start`

Run `imetap config set hud.on_typing_start true` and `imetap config set hud.typing_pause_secs 2`, and read the `read Typed` lines in the debug log.

- [x] The first letter after a pause of 2 s shows the HUD, and the letter is typed at once.
- [x] Letters typed right after it, and a letter within 2 s after the HUD went away, do not show it.
- [x] A click into a text field, then a letter, shows it at once.
- [x] Shift before a capital letter does not cut the pause short. Command, Control or Option with a letter does not show it.
- [x] Switching apps with Command+Tab and typing at once shows the HUD once, not twice.
- [x] With `hud.position = "caret"` the typing start showing is the tag at the caret.

### `hud.wait_for_typing`

Run `imetap config set hud.wait_for_typing true`, give two apps different input sources, and read the `read` lines in the debug log.

- [x] Switching to the other app shows nothing, and the first letter typed there shows the HUD once, with the letter typed at once.
- [x] Switching to the other app and back without typing shows nothing, and typing then shows nothing either.
- [x] The reminder waits for typing the same way.
- [x] Hotkeys and Ctrl double and triple taps show at once, and a waiting showing is not shown again after them.
- [ ] With `hud.on_typing_start` on, a waiting showing and a typing start on the same letter show once.

### `[ime_state]`

Start `imetapd --debug` and read the `restore` lines in the debug log. Give two apps different input sources first.

- [x] `scope = "per_process"`: switching between the two apps puts each one's source back, and the HUD shows the state after the restore, once.
- [x] `scope = "per_window"`: two windows of TextEdit keep their own sources, and closing one drops its record (no `restore` for it after reopening).
- [x] `match` by bundle id (`com.apple.TextEdit`) and by executable name both work.
- [x] `policy = "fixed_per_process:us"` sets US every time the app comes to the front, and a switch inside it lasts until you leave.
- [ ] With Mingkuai enabled, `fixed_per_process:mingkuai:en` sets its mode, and a Shift toggle inside Mingkuai is remembered by `per_process`. Still to check by hand: the mode was changed over Mingkuai's socket, since Mingkuai ignores a synthetic Shift.
- [ ] `startup = "doubao"` sets Doubao at login. With Mingkuai's server stopped, `startup = "mingkuai:ch"` retries, gives up after 10 s, and shows the HUD. Still to check with Doubao installed: the Mingkuai part passes, and without Doubao the startup gives up after 10 s and shows the HUD.
- [x] With "Automatically switch to a document's input source" on, `scope = "global"` keeps one source everywhere.

## Read the macOS stall telemetry

- [ ] After a few weeks of use (from 2026-12-25), run `cargo xtask telemetry` on the Mac and look at the `stall` table. If stalls `during=accessibility` happen more than rarely or last over a second, move the caret lookup off the main thread (Where to Look - 2 of `checkpoints/cp-261207/review.md`). Telemetry must be on (`imetap config set telemetry.enabled true`, shown by `imetap status`). Look into C2 of the same review at the same time: whether switching the tap off lets go of a key already handed to the stuck callback. The `stall` lines do not answer that, they only show whether it matters.

## Check `cargo xtask` on macOS and Windows

`cargo xtask install` and `uninstall` replaced the Python scripts on 2026-12-26 and have only run on Linux. Check them the next time you reinstall.

- [ ] macOS: `cargo xtask install` rebuilds and signs `~/Applications/imetap.app` with the certificate that is already there, reloads imetapd, and the Accessibility permission stays.
- [ ] Windows: `cargo xtask install` stops a running imetapd, installs, and starts the installed one (not the one in the build folder).
- [ ] Both: `cargo xtask uninstall` stops imetapd and removes the login entry and the binaries (on macOS the app bundle too).
