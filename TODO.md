# TODO

## Test on a Mac

The key hold, the HUD feature work (`hud.position`, `hud.on_typing_onset`, `hud.quiet`) and `[ime_state]` are built and tested on Windows only. Test each part on a Mac and fix what fails.

### Key hold (`input/hold.rs`)

On macOS the keys typed while a restore of `[ime_state]` is pending are held by the event tap and posted afterwards. Set `[ime_state] scope = "per_process"`, give two apps different input sources, start `imetapd --debug`, and read the `restore` lines in the debug log.

- [ ] A word typed at once after Command+Tab arrives whole, in order, and in the restored source.
- [ ] Shortcuts typed during the hold (Command+C, Shift+letter) arrive with their modifiers.
- [ ] Command+Tab itself still works while a restore is pending: no hold starts while a modifier is down.
- [ ] Holding a key down across the switch does not leave it stuck.
- [ ] When the restore takes too long (Mingkuai's server stopped, with `fixed:mingkuai:en`), the keys come out after 2.5 s at most.
- [ ] Typing in an app with no restore pending is never delayed.
- [ ] Typing in app A and switching on to app B within a fraction of a second leaves the letters in A, not in B.
- [ ] `startup` set while Mingkuai's server is down stops retrying once another app is in front.

### `hud.position = "adhere"`

Run `imetap config set hud.position adhere`, start `imetapd --debug`, and read the `caret` lines in the debug log.

- [ ] The tag shows below and right of the caret in TextEdit, Safari, Chrome, Firefox, VS Code, Terminal and Word. Note which apps fall back to the box.
- [ ] It fades like the box, is click-through and never takes the focus.
- [ ] Near the screen edges and the Dock it stays on screen, and goes above the caret at the bottom.
- [ ] On a second screen (above, below or beside the primary one) it lands at the caret.
- [ ] With no text field focused (Finder, the desktop), the box shows.
- [ ] A hung app does not stall imetap (the Accessibility request times out after 0.2 s).

### `hud.on_typing_onset`

Run `imetap config set hud.on_typing_onset true` and `imetap config set hud.typing_pause_secs 2`, and read the `read Typed` lines in the debug log.

- [ ] The first letter after a pause of 2 s shows the HUD, and the letter is typed at once.
- [ ] Letters typed right after it, and a letter within 2 s after the HUD went away, do not show it.
- [ ] A click into a text field, then a letter, shows it at once.
- [ ] Shift before a capital letter does not cut the pause short. Command, Control or Option with a letter does not show it.
- [ ] Switching apps with Command+Tab and typing at once shows the HUD once, not twice.
- [ ] With `hud.position = "adhere"` the onset showing is the tag at the caret.

### `hud.quiet`

Run `imetap config set hud.quiet true`, give two apps different input sources, and read the `read` lines in the debug log.

- [ ] Switching to the other app shows nothing, and the first letter typed there shows the HUD once, with the letter typed at once.
- [ ] Switching to the other app and back without typing shows nothing, and typing then shows nothing either.
- [ ] The reminder waits for typing the same way.
- [ ] Hotkeys and Ctrl double and triple taps show at once, and a waiting showing is not shown again after them.
- [ ] With `hud.on_typing_onset` on, a waiting showing and an onset on the same letter show once.

### `[ime_state]`

Start `imetapd --debug` and read the `restore` lines in the debug log. Give two apps different input sources first.

- [ ] `scope = "per_process"`: switching between the two apps puts each one's source back, and the HUD shows the state after the restore, once.
- [ ] `scope = "per_window"`: two windows of TextEdit keep their own sources, and closing one drops its record (no `restore` for it after reopening).
- [ ] `match` by bundle id (`com.apple.TextEdit`) and by executable name both work.
- [ ] `policy = "fixed:us"` sets US every time the app comes to the front, and a switch inside it lasts until you leave.
- [ ] With Mingkuai enabled, `fixed:mingkuai:en` sets its mode, and a Shift toggle inside Mingkuai is remembered by `per_process`.
- [ ] `startup = "doubao"` sets Doubao at login. With Mingkuai's server stopped, `startup = "mingkuai:ch"` retries, gives up after 10 s, and shows the HUD.
- [ ] With "Automatically switch to a document's input source" on, `scope = "global"` keeps one source everywhere.
