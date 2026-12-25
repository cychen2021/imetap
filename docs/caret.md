# The tag at the caret

With `hud.position = "caret"` the HUD is a small tag at the text caret. Whether imetap can find the caret depends on the app.

## What works

| App | System | Tag at the caret | What to set |
| --- | --- | --- | --- |
| Notepad, Word, Edge, Firefox, Windows Terminal | Windows | yes | nothing |
| VS Code and other Electron apps | Windows | only with their accessibility support on | turn on the app's accessibility support |
| VS Code | macOS | at the start of the line by default | `"editor.editContext": false` in its `settings.json` |
| Edge, Chrome, Firefox, Electron apps | macOS | yes, about a second after the app first comes to the front. In the address bar of Edge it goes to the left end | nothing |
| WezTerm | both | yes, through `wezterm cli` | `hud.wezterm_caret` (on by default) |

Where no caret is found, that showing uses the box.

## Where the caret comes from

A bogus caret, one the app reports at 0,0 or on no screen, counts as none. On Windows imetap asks, in order, the system caret, the MSAA caret object and the UI Automation text selection. On macOS it asks the focused element's selected text range through Accessibility. The debug log has a `caret` line for each showing, with the source that worked.

## Mingkuai

When Mingkuai is the input method (`[mingkuai_integrate]`) and none of these gives a caret, imetap asks `mingkuaid` for the caret that Mingkuai's text service last saw in the app in front. Mingkuai sees the caret of apps that tell the system nothing about it, such as WezTerm, as long as the app tells it to the input method. The source is `mingkuai` in the debug log, and it needs a `mingkuaid` that knows the `get_caret` request.

## WezTerm

WezTerm shows its cursor to none of the system sources, so imetap also asks WezTerm itself, with `hud.wezterm_caret = true` (the default): it runs `wezterm cli list` and `wezterm cli list-clients` (the `wezterm` program next to `wezterm-gui`), finds the pane the WezTerm window in front has focused, and turns its cursor cell into a position in the window. This assumes WezTerm's default padding at the left, right and bottom (`window_padding`), and is off by the difference when you changed it. Each showing in WezTerm then costs the two calls, about a tenth of a second, and on macOS the HUD waits for them. The calls go to the socket of that WezTerm window with `--no-auto-start`, so they never start a WezTerm server. Turn it off with `imetap config set hud.wezterm_caret false`, and WezTerm gets the box.

## Windows apps

Apps that give no caret on Windows: VS Code (and other Electron apps, unless their accessibility support is on). Every other app tested (Notepad, Word, Edge, Firefox, Windows Terminal) gives one.

## Browsers and Electron apps on macOS

On macOS, Chromium browsers (Edge, Chrome), Electron apps (VS Code) and Firefox build their accessibility tree only when a client asks for it, so they give no caret at first. With `hud.position = "caret"`, imetap asks for it a second after such an app comes to the front (it tells them by the `<name> Framework.framework` or, for Firefox, the `XUL` in their bundle): through `AXManualAccessibility` for Electron and `AXEnhancedUserInterface` (the attribute that VoiceOver sets) for Chromium and Firefox. The tree takes about 1.3 s to build in Edge. A showing that finds no caret within 5 s after such a wake, or because the tree is not there at all, asks again and waits up to 2 s for the caret before it shows the box. Edge gives no caret at all in its address bar, so the tag goes to the left end of the address bar there. For some seconds after its accessibility started, Firefox names its whole window as the focused element, or tells no selection in its address bar, so imetap looks inside the window for the field that has the focus and takes the end of its text. Window managers that move windows by Accessibility (Rectangle, Magnet) may animate the windows of such an app more slowly while the attribute is on.

## VS Code on macOS

**VS Code needs a setting for the tag.** By default VS Code types through EditContext, and tells Accessibility only the line of its cursor, so the tag goes to the start of that line. Add `"editor.editContext": false` to its `settings.json` (in VS Code and VS Code - Insiders alike). VS Code then types through a hidden text area that follows the cursor, and the tag goes to the cursor. Settings Sync carries the setting to your other machines, unless `settingsSync.ignoredSettings` lists it.

## How it works

For people who change the code.

`place_at_caret` (`hud/mod.rs`) puts the tag above and right of a caret, clear of the candidate window, or below it at the top of the work area, and rejects a bogus caret.

On Windows `Job::Locate` finds the caret on the worker (`win/caret.rs`, per-monitor DPI aware) and posts `WM_LOCATED`, and the window shows the tag or the box. On macOS `ffi::focused_caret` asks Accessibility on the main thread, the frontmost app's element first (the system-wide element cannot reach the focused element of Safari) and the system-wide one after, and `hud::tag_origin` turns its top-left coordinates into Cocoa ones. Every Accessibility request has a 0.2 s timeout, set once on the system-wide element (`ffi::limit_accessibility_waits`), since a timeout on any other element does not reach the elements it returns. One fade chain steps the box and the tag.

WezTerm answers none of the system sources, so with `hud.wezterm_caret` `hud/wezterm.rs` runs `wezterm cli list` and `list-clients` on the GUI's socket and measures the focused pane's cursor cell from the window's left and bottom edges. When Mingkuai is the input method, both try last the caret that Mingkuai's text service reported (`protocol::mingkuai::parse_caret_reply`, the `get_caret` request), if its process (and window on Windows) is the one in front. WezTerm goes before it, since WezTerm tells the input method its cursor only while one types, so that caret is stale after a switch back to WezTerm. Windows tries both in `win/caret.rs` on the worker, with the client area. On macOS, when Accessibility found no caret, `show_hud` runs both on a thread (`locate_off_main`), WezTerm first, since a hung server or `wezterm cli` must not stall the main run loop and its event tap, and the main queue shows the HUD afterwards (for WezTerm with the frame of the focused window), unless another showing came first (`CARET_ASK`).

Chromium, Electron and Firefox apps (`ffi::frontmost_lazy_accessibility`, by the `<name> Framework.framework` or the `XUL` in their bundle) have no accessibility tree until asked, so with the tag `focus_changed` calls `ffi::wake_accessibility` a second later (`WAKE_DELAY_SECS`, since Edge ignores a wake while it starts up), which sets `AXManualAccessibility` (Electron, which always reads it back as off) and, failing that, `AXEnhancedUserInterface`. When a showing finds no focused element there, `show_hud` turns the attribute off and on again, since Chromium acts only on a change (never for Firefox, `LazyApp::gecko`, whose fields lose their text selection when it does that while its accessibility starts), and `retry_caret` asks again every `CARET_RETRY_SECS` until the tree is built or the tries run out. It does so too within `WAKE_GRACE_SECS` after any wake of that app (`WOKEN`), since Firefox takes some seconds after the wake at its start. Chromium gives an empty field a caret with no height and its address bar none at all, so `focused_caret_of` falls back to the frame of the field: the point it gave when that lies inside, or else the left edge of a field of one line. VS Code keeps a one-line text area on the line of the cursor (its EditContext), so its tag goes to the start of that line, unless `editor.editContext` is off and a text area follows the cursor. For these apps `focused_caret` also searches a focused element that gives no caret for a field inside that says it has the focus (`focused_inside`, at most 500 elements or 0.1 s), and takes the end of the text of a field that tells no selection (`caret_of` with `lenient`), since Firefox names its whole window, or tells no selection in its address bar, for some seconds after its accessibility started.
