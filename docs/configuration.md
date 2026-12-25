# Configuration

`config.toml` lives in `$XDG_CONFIG_HOME/imetap/`, or the platform default (`%APPDATA%\imetap` on Windows, `~/Library/Application Support/imetap` on macOS). Every key is optional. [`config.example.toml`](../config.example.toml) lists every key with its default and what it does. `imetap init` writes that file as your `config.toml`. Run `imetap daemon reload` after editing.

To change one setting without opening the file, use `imetap config set <key> <value>`, with a dot for a key in a table: `imetap config set tap.retype true`, `imetap config set hud.lang_colors.chinese green`, `imetap config set imes '["us", "pinyin"]'`. The value is TOML, and a word that is not TOML is a string. `imetap config unset <key>` removes a key, so that it has its default. Both keep the comments of the file, refuse an unknown key or a bad value without changing anything, and reload a running imetapd.

## HUD position

With `hud.position = "caret"`, every showing of the HUD is a small tag (54 by 23 points, the same colours and labels as the box) just above and to the right of the text caret, so that the candidate window of an input method does not cover it, or below it when there is no room above, inside the work area of the caret's screen. It is click-through and never takes the focus. Where the caret cannot be found, or the app reports a bogus one (at 0,0 or on no screen), that showing uses the box. On Windows imetap asks, in order, the system caret, the MSAA caret object and the UI Automation text selection. On macOS it asks the focused element's selected text range through Accessibility. The debug log has a `caret` line for each showing, with the source that worked.

When Mingkuai is the input method (`[mingkuai_integrate]`) and none of these gives a caret, imetap asks `mingkuaid` for the caret that Mingkuai's text service last saw in the app in front. Mingkuai sees the caret of apps that tell the system nothing about it, such as WezTerm, as long as the app tells it to the input method. The source is `mingkuai` in the debug log, and it needs a `mingkuaid` that knows the `get_caret` request.

WezTerm shows its cursor to none of the system sources, so imetap also asks WezTerm itself, with `hud.wezterm_caret = true` (the default): it runs `wezterm cli list` and `wezterm cli list-clients` (the `wezterm` program next to `wezterm-gui`), finds the pane the WezTerm window in front has focused, and turns its cursor cell into a position in the window. This assumes WezTerm's default padding at the left, right and bottom (`window_padding`), and is off by the difference when you changed it. Each showing in WezTerm then costs the two calls, about a tenth of a second, and on macOS the HUD waits for them. The calls go to the socket of that WezTerm window with `--no-auto-start`, so they never start a WezTerm server. Turn it off with `imetap config set hud.wezterm_caret false`, and WezTerm gets the box.

Apps that give no caret on Windows: VS Code (and other Electron apps, unless their accessibility support is on). Every other app tested (Notepad, Word, Edge, Firefox, Windows Terminal) gives one.

On macOS, Chromium browsers (Edge, Chrome), Electron apps (VS Code) and Firefox build their accessibility tree only when a client asks for it, so they give no caret at first. With `hud.position = "caret"`, imetap asks for it a second after such an app comes to the front (it tells them by the `<name> Framework.framework` or, for Firefox, the `XUL` in their bundle): through `AXManualAccessibility` for Electron and `AXEnhancedUserInterface` (the attribute that VoiceOver sets) for Chromium and Firefox. The tree takes about 1.3 s to build in Edge. A showing that finds no caret within 5 s after such a wake, or because the tree is not there at all, asks again and waits up to 2 s for the caret before it shows the box. Edge gives no caret at all in its address bar, so the tag goes to the left end of the address bar there. For some seconds after its accessibility started, Firefox names its whole window as the focused element, or tells no selection in its address bar, so imetap looks inside the window for the field that has the focus and takes the end of its text. Window managers that move windows by Accessibility (Rectangle, Magnet) may animate the windows of such an app more slowly while the attribute is on.

**VS Code needs a setting for the tag.** By default VS Code types through EditContext, and tells Accessibility only the line of its cursor, so the tag goes to the start of that line. Add `"editor.editContext": false` to its `settings.json` (in VS Code and VS Code - Insiders alike). VS Code then types through a hidden text area that follows the cursor, and the tag goes to the cursor. Settings Sync carries the setting to your other machines, unless `settingsSync.ignoredSettings` lists it.

## Typing starts

With `hud.on_typing_start = true`, the HUD also shows on the first key that types a character after a pause of at least `hud.typing_pause_secs` seconds (300 by default) without a key, or after a click, when the state differs from the one the HUD last showed. A key with Ctrl, Alt, Win, Command or Option held is a shortcut and does not count, and Shift and the other modifiers alone do not end the pause. So it catches a change that showed nothing, for example with `hud.on_window_switch = false`, and stays silent while the state is the one you last saw. The key is never delayed or swallowed: the HUD shows alongside it. It applies to both `hud.position` values.

## Waiting for typing

With `hud.wait_for_typing = true`, the passive showings, the window switch showing and the reminder, do not show right away. They wait for the next key that types a character in the window where they came up, and show with it, with no pause needed. If the focus leaves that window first, the showing is dropped, so passing through windows without typing shows nothing, and coming back to a window in the state you last saw shows nothing either. On macOS the window is the frontmost application, since macOS tells of no window changes inside one. The showings you ask for (hotkeys, double and triple Ctrl taps, the tray or menu bar icon) and the typing starts still show at once, and a waiting showing and a typing start on the same key show once. It applies to both `hud.position` values.

## Input state per process

`[ime_state]` decides what happens to the input method and its mode when focus moves, and what is set when imetapd starts.

`scope` is `"global"` (one state everywhere), `"per_process"` (each process keeps its own), `"per_window"` (each window keeps its own) or `"platform_default"` (imetap does nothing, the default). The state of a process or window is the one you leave it in: a hotkey, a Ctrl tap, a switch in the system's own menu or hotkey, and a change of mode inside Mingkuai all count. When focus comes to a process or window that has a state, imetap puts it back. One that imetap has not seen yet keeps whatever state it has, and imetap starts recording it. Records are dropped when their window closes or their process exits.

`[[ime_state.process]]` rules give single programs their own policy, and win over `scope`. They are checked in order, and the first whose `match` fits is used:

- `match = "<name>"` or `"plain:<name>"` compares the executable's file name without case, with `.exe` optional on Windows. On macOS it is also compared with the bundle id (`com.apple.Terminal`).
- `match = "re:<regex>"` is a regular expression ([fancy-regex](https://docs.rs/fancy-regex) syntax) matched without case anywhere in the file name or the bundle id. Use `^` and `$` to match the whole name.
- `policy = "persist"` keeps one state for the process, `"persist_per_window"` one per window, and `"inherit"` follows `scope`.
- `policy = "fixed_per_process:<ime>:<en|ch>"` or `"fixed_per_process:<ime>"` sets that state every time focus enters the process. A switch of yours lasts until you leave the process, and the fixed state is set again when you come back.
- `policy = "fixed_per_window:<ime>:<en|ch>"` or `"fixed_per_window:<ime>"` does the same for each window of the process: the fixed state is set every time focus enters one of its windows, and a switch of yours lasts until you leave that window.

`startup` is set once when imetapd starts: `"<ime>:<en|ch>"`, `"<ime>"`, or `"platform_default"` for nothing.

A target without a mode (`"doubao"`) switches the input method and leaves its mode alone. For the US keyboard, which has a single mode, `"us"` is the same as `"us:en"`. The input methods are `us`, `pinyin` and `doubao` on Windows, `us`, `doubao` and `shuangpin` on macOS, and `mingkuai` on both with `[mingkuai_integrate]` enabled. A target that imetap cannot follow to the input method and mode written is an error when the file is loaded:

| Target | Windows | macOS |
|---|---|---|
| `us:ch` | error | error |
| `pinyin`, `pinyin:en`, `pinyin:ch` | fine | error, not on macOS |
| `doubao:en`, `doubao:ch` | fine | `doubao:en` is an error (English is the US input source), `doubao:ch` is `doubao` |
| `shuangpin`, `shuangpin:en`, `shuangpin:ch` | error, not on Windows | `shuangpin:en` is an error, `shuangpin:ch` is `shuangpin` |
| `mingkuai`, `mingkuai:en`, `mingkuai:ch` | fine with `[mingkuai_integrate]` enabled | fine with `[mingkuai_integrate]` enabled |

An input method left out of an `imes` list is an error too, and so is a regular expression that does not compile.

Some failures can only happen while imetap runs: the input method is not installed, the Doubao or Mingkuai server is down, or the Microsoft Pinyin toggle did not take. Then imetap switches the input method only, leaves the mode as it is, writes a line to the debug log and shows the HUD, so you see the state you are really in.

On Windows, the system setting "Let me use a different input method for each app window" (Settings, Time & language, Typing, Advanced keyboard settings) decides what `platform_default` does with the input method. Off, which is the Windows default, one input method is used everywhere, and switching windows never changes it. On, each window keeps its own. The mode of Doubao and Mingkuai lives in their servers, so it is the same everywhere either way. `global` makes every window follow one state, and with the setting on it overrides the setting, which imetap notes in its log at start. `per_process` and `per_window` work the same with the setting on or off. `imetap status -v` shows the setting as `per-window-input`. Microsoft Pinyin's mode is restored with its toggle hotkey, read from the registry: imetap waits until no modifier key is held (a held Alt would make it another combination), reads the mode from the taskbar until two readings agree, sends the hotkey once and waits up to 0.6 s for the taskbar to show the new mode. It never sends the hotkey a second time, since a slow taskbar would make a second toggle undo the first. `startup` acts on the window in front when imetapd starts, and is tried again for up to 10 seconds while the taskbar or an input method's server is not up yet, as long as that window stays in front.

On macOS, the input source is one for the whole system, unless "Automatically switch to a document's input source" is on in the Input Sources settings, which makes each document keep its own. `platform_default` leaves either behaviour alone, and Mingkuai's mode lives in its server, so it is the same everywhere. `global` and `per_process` act when another app comes to the front. `per_window` and `persist_per_window` also follow the focused window inside an app, through Accessibility. The bundle id is tried as well as the executable name when a rule matches. Restores select the input source, and set Mingkuai's mode over its socket.

The keys you type while imetap puts a state back are held and replayed once it is in place, so the first key lands in the right state. On Windows they are held for 2.5 seconds at most. If the restore takes longer and you have started typing, imetap drops what is left of it and shows the HUD with the reason, so that the mode does not change in the middle of a word. The HUD shows the state after the restore, and the window switch showing and the typing start showing compare against it. What imetap restores is not a switch of yours: it is not retyped by a double tap and not counted in the telemetry.

## Mingkuai

Mingkuai is an input method that is deeply integrated with imetap. Its server `mingkuaid` offers the Chinese/English mode over a named pipe (Windows) or a Unix socket (macOS), so imetap reads and sets the mode directly, and follows it when it changes inside Mingkuai (which causes no system event). Mingkuai has no entry in `imes`. It is off by default: set `enabled = true` in `[mingkuai_integrate]`, which also takes `hotkey`, `color` and `label`. With it off, Mingkuai counts as an unknown input method. Run `imetap daemon reload` after changing it.

## Reminder on macOS

On macOS the reminder sees changes of the frontmost application, not of windows within one application.

## Input methods imetap handles

With `imes = "all_available"`, imetap looks at what the system offers when it starts: on Windows, an English (US) keyboard layout and the Microsoft Pinyin and Doubao profiles turned on in the language settings, and on macOS the input sources in the input menu. After adding an input method to the system, run `imetap daemon reload`.
