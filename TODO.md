# TODO

## Test on a Mac

The HUD feature work (`hud.position`, `hud.on_typing_onset`, `hud.quiet`) is built and tested on Windows only. Test each part on a Mac and fix what fails.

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
