# Configuration

`config.toml` lives in `$XDG_CONFIG_HOME/imetap/`, or the platform default (`%APPDATA%\imetap` on Windows, `~/Library/Application Support/imetap` on macOS). Every key is optional. [`config.example.toml`](../config.example.toml) lists every key with its default and what it does. `imetap init` writes that file as your `config.toml`. Run `imetap daemon reload` after editing.

To change one setting without opening the file, use `imetap config set <key> <value>`, with a dot for a key in a table: `imetap config set tap.retype true`, `imetap config set hud.colors.chinese green`, `imetap config set imes '["us", "pinyin"]'`. The value is TOML, and a word that is not TOML is a string. `imetap config unset <key>` removes a key, so that it has its default. Both keep the comments of the file, refuse an unknown key or a bad value without changing anything, and reload a running imetapd.

## HUD position

With `hud.position = "adhere"`, every showing of the HUD is a small tag (72 by 30 points, the same colours and labels as the box) just below and to the right of the text caret, or above it when there is no room below, inside the work area of the caret's screen. It is click-through and never takes the focus. Where the caret cannot be found, or the app reports a bogus one (at 0,0 or on no screen), that showing uses the box. On Windows imetap asks, in order, the system caret, the MSAA caret object and the UI Automation text selection. On macOS it asks the focused element's selected text range through Accessibility. The debug log has a `caret` line for each showing, with the source that worked.

Apps that give no caret on Windows: VS Code (and other Electron apps, unless their accessibility support is on). Every other app tested (Notepad, Word, Edge, Firefox, Windows Terminal) gives one.

## Typing onsets

With `hud.on_typing_onset = true`, the HUD also shows on the first key that types a character after a pause of at least `hud.typing_pause_secs` seconds (5 by default) without a key, or after a click. A key with Ctrl, Alt, Win, Command or Option held is a shortcut and does not count, and Shift and the other modifiers alone do not end the pause. The key is never delayed or swallowed: the HUD shows alongside it. It does not show when the HUD is on screen or went away less than 2 seconds before, so a window switch followed by typing does not flash it twice. It applies to both `hud.position` values.

## Quiet mode

With `hud.quiet = true`, the passive showings, the window switch showing and the reminder, do not show right away. They wait for the next key that types a character in the window where they came up, and show with it, with no pause needed. If the focus leaves that window first, the showing is dropped, so passing through windows without typing shows nothing. On macOS the window is the frontmost application, since macOS tells of no window changes inside one. The showings you ask for (hotkeys, double and triple Ctrl taps, the tray or menu bar icon) and the typing onsets still show at once, and a waiting showing and a typing onset on the same key show once. It applies to both `hud.position` values.

## Mingkuai

Mingkuai is an input method that is deeply integrated with imetap. Its server `mingkuaid` offers the Chinese/English mode over a named pipe (Windows) or a Unix socket (macOS), so imetap reads and sets the mode directly, and follows it when it changes inside Mingkuai (which causes no system event). Mingkuai has no entry in `imes`. It is off by default: set `enabled = true` in `[mingkuai_integrate]`, which also takes `hotkey`, `color` and `label`. With it off, Mingkuai counts as an unknown input method. Run `imetap daemon reload` after changing it.

On macOS the reminder sees changes of the frontmost application, not of windows within one application.

With `imes = "all_available"`, imetap looks at what the system offers when it starts: on Windows, an English (US) keyboard layout and the Microsoft Pinyin and Doubao profiles turned on in the language settings, and on macOS the input sources in the input menu. After adding an input method to the system, run `imetap daemon reload`.
