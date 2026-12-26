# Architecture

Two binaries call `cli.rs`: `imetap`, the command line, and `imetapd`, the resident process. `cli.rs` hands the platform work to `win/` or `mac/`. Everything else is platform-independent and unit-tested without touching the OS.

Two facts of Windows shape the design: the input method state is per window, and no documented API can read or set the Microsoft Pinyin mode in TSF-native apps (see the notes below).

```mermaid
treeView-beta
    src/
        main.rs ## imetap, the command line
        bin/
            imetapd.rs ## the resident process (no console window on Windows)
        lib.rs
        cli.rs ## the clap CLI, hands the work to win/ or mac/
        config.rs ## reads config.toml. Unknown keys are errors
        config/
            edit.rs ## changes one setting of config.toml in place, for config set and unset
        state.rs ## input methods, their mode, the named HUD colours, and when the HUD shows
        ime_state.rs ## the state each process or window keeps: rules, records, and what to restore on a focus change
        debug.rs ## the debug log
        daemon_path.rs ## finds the imetapd that imetap starts
        input/
            tap.rs ## detects Ctrl double and triple taps
            typing_start.rs ## finds typing starts, for telemetry and for the HUD
            hold.rs ## the key hold: the queue of keys, and on Windows its timeouts and replays
            retype.rs ## the letters typed since the last break, which a double tap retypes
        hud/
            mod.rs ## the HUD's size, and one showing of it
            fade.rs ## brightness over time: fade in, hold, fade out
            reminder.rs ## shows the HUD again after idling or a long stay in one window
            wezterm.rs ## asks `wezterm cli` for WezTerm's cursor, for the tag
        telemetry/
            mod.rs ## finds typing starts and mode errors, and formats their log lines
            file.rs ## the data directory and the telemetry log
        protocol/
            doubao.rs ## builds and parses Doubao's pipe messages
            mingkuai.rs ## builds and parses Mingkuai's messages, and keeps watching its mode
        win/
            mod.rs ## Engine: reads and changes the input method state
            app.rs ## the main window, its message loop and the HUD
            switcher.rs ## the thread that switches for the user and replays keys
            worker.rs ## the thread that reads the state, restores it and finds the caret
            control.rs ## what `imetap` asks a running imetapd, and the answers
            hold.rs ## the one owner of the key hold and its timer
            hooks.rs ## keyboard, mouse and window event hooks
            hotkeys.rs ## the global hotkeys
            tray.rs ## the tray icon and its menu
            hud.rs ## draws the HUD: the box, and the tag of `hud.position = "caret"`
            caret.rs ## finds the text caret for the tag
            ime.rs ## switches and identifies input methods through TSF
            ime_hotkey.rs ## toggles Pinyin's mode with the system hotkey
            uia.rs ## reads Pinyin's mode and finds text fields with UI Automation
            doubao.rs ## reads and sets Doubao's mode
            mingkuai.rs ## reads and sets Mingkuai's mode
            pipe.rs ## the named pipe client
            autostart.rs ## the login entry in the registry
        mac/
            mod.rs ## Engine and the single-instance lock
            app.rs ## the run loop, the actions and the reading of the state
            hooks.rs ## the event taps for keys, clicks and mouse movement
            hotkeys.rs ## the global hotkeys
            tray.rs ## the menu bar icon
            hud.rs ## draws the HUD: the box, and the tag at the caret
            ime.rs ## which input source is which, and the last Chinese one
            mingkuai.rs ## reads and sets Mingkuai's mode over a Unix socket
            watchdog.rs ## switches the main event tap off while the main thread is stuck
            ffi/ ## the C and Objective-C bindings, and all the unsafe code
                mod.rs ## the declarations, input sources, processes and AppKit
                ax.rs ## Accessibility: the caret and the focused window
                tap.rs ## event taps and posted keys
                run_loop.rs ## the main run loop and queue, timers, signals
            autostart.rs ## the login item, a LaunchAgent plist
    xtask/
        src/
            main.rs ## cargo xtask, the project's own commands
            build.rs ## builds imetap and lists the binaries
            install.rs ## installs, and on macOS builds and signs the app bundle
            uninstall.rs ## stops and removes imetap
            telemetry.rs ## summarises the telemetry log
            process.rs ## runs commands, finds the installed binaries and a running imetapd
            table.rs ## prints text tables
```

## Notes

- Ctrl taps (`input/tap.rs`): a tap is a Ctrl press shorter than `hold_ms` with nothing else in between. Two taps within `gap_ms` fire. When triple taps are on, the double tap waits `triple_ms` for a third.
- Held keys (`input/hold.rs`, Windows only): from a double tap until the toggle is applied, the hook swallows keys and the switcher replays them with `SendInput`, so they arrive in the new mode. A restore of `[ime_state]` holds them too. Each holder is a `Reason` that is released on its own, and the keys go once none is left. On Windows the rules are in `TimedHold` (the timeouts, the window of a restore, the replays still to come), and `win/hold.rs` alone owns the one instance and its timer. On macOS only restores hold keys: the event tap swallows key presses and releases while `hooks::HOLD` is active, and `app::release_hold` posts them with their flags to the app they were typed for (`CGEventPostToPid`), also when another app came to the front before the restore. The watchdog posts them too before it switches the tap off, so that keys that then pass the tap never overtake them. The system's own shortcuts (Command+Tab, Command+`, Command+Space, Control+Space) are never held, since a key posted to an app never reaches the system. A focus change while a modifier is down (Command+` switches windows with Command held) arms the hold, and the tap starts it once every modifier is up.
- Retype (`input/retype.rs`): the keyboard hook keeps the letters typed since the last break, at most 32, in a fixed array. Any other key, a letter with Ctrl, Shift, Alt or Win (Cmd, Option) held, a click, a focus change and the toggle clear the run. A pause over `tap.retype_pause_ms` (500 ms by default) between two keys, the presses of Ctrl included, or a 33rd letter leaves it incomplete until the next clearing break, since the composition may then hold letters the run lacks. The second tap of a double tap takes the run, and the switcher (`Engine::retype`) checks that the window of the double tap is still in front, UIA `IsPassword` and the mode, sends Esc (from Chinese) or one Backspace per letter (from English), toggles, and replays the letters before the held keys are drained. The letters are never logged (the log has the length only) and are zeroed after use. On macOS the event tap feeds the run, and `Engine::retype` posts the keys at the annotated session tap, so the tap never sees them and they are not stuck behind the main thread. macOS has no key hold, so a key that resolves a waiting double tap is swallowed and posted after the retyped letters.
- Reload: `imetap daemon reload` asks the running imetapd to restart itself, with the registered window message `imetap_reload` on Windows (it answers 1 when it restarts, 2 for an invalid configuration file) and `SIGHUP` on macOS. imetapd checks its own configuration file, starts a copy of itself with its executable, arguments and environment (`daemon_path::spawn_replacement`), and quits. The copy finds the old PID in `IMETAP_REPLACES` and waits for it to exit before it takes the single-instance lock. When the request is not answered, the command stops and starts imetapd itself, with `--debug` when the old one wrote the debug log.
- Telemetry (`telemetry/`): `Telemetry` is a pure state machine fed with keys, mouse activity, clicks, focus changes and double taps. It reports typing starts and mode errors, and `telemetry::line` turns them into `key=value` lines with counts and names only. On Windows the hooks feed it and queue its events for the window, which hands them to the switcher (`Action::Telemetry`), so that the mode it reads comes before any toggle that followed the event. The switcher adds the foreground exe name and the input state, keeps the context of the last typing start for its error, and appends the line. It is on with `telemetry.enabled`, read at start like every setting. On macOS the event tap feeds it with the wall clock, and app activation is its only focus change. Its events go to the main queue, where `app::log_telemetry` adds the frontmost app's executable name and the input state.
- HUD position (`hud/mod.rs`): `place_at_caret` puts the tag above and right of a caret, clear of the candidate window, or below it at the top of the work area, and rejects a bogus caret. The caret is found off the Windows message thread (`win/caret.rs`, on the worker). On macOS Accessibility is asked on the main thread (`ffi::focused_caret`), and the sources that can hang (`wezterm cli`, `mingkuaid`) on a thread of their own. Chromium, Electron and Firefox apps have to be asked to build their accessibility tree first. The sources, their order and the quirks of each app are in [The tag at the caret](caret.md#how-it-works).
- Typing starts (`input/typing_start.rs`): `TypingStartDetector` is fed with keys, clicks, mouse activity and focus changes, and reports the first typing key after a break. Telemetry feeds one with its 3 s pause. With `hud.on_typing_start`, the hooks (Windows) or the event tap (macOS) feed a `HudTypingStart` with the HUD's own pause. On a typing start after that pause or a click, they post `WM_TYPED` (the worker reads the state as `Job::Typed`) or queue `app::typed_key` on the main queue. `WhenToShow` takes it as `Reading::Typed` and shows it only when the state differs from `shown`, the state the HUD last showed.
- Waiting for typing (`state.rs`): with `hud.wait_for_typing`, `WhenToShow` turns a passive showing (`Reading::Changed`, `Reading::Reminder`) into one pending for the window that `WhenToShow::focus` last named (the foreground window on Windows, the frontmost app's PID on macOS). A reading in another window drops it. After each reading the platform copies `WhenToShow::pending` into `HUD_PENDING` of the hooks, so that the next typing key asks for a reading (`WM_TYPED` with the typing start flag, or `app::typed_key` on macOS). `Reading::Typed` shows the pending showing, or the typing start, once. The window switch showing compares with `seen`, the state the user last saw: when a pending showing is dropped, `seen` goes back to the state before it, so leaving a window and coming back without typing shows nothing. `last` stays the last state read, which the tray follows.
- Input state per process (`ime_state.rs`): `Config::ime_state` checks `[ime_state]` for the platform and gives `Settings`. `ImeState` is fed every reading of the state with a `FocusKey` (process id, window, executable name, bundle id). A reading in the window of the one before is recorded, in the slot its rule or `scope` gives (one for all, one per process, one per window). A reading in another window returns `Plan::Apply` with the record of that slot or the fixed target, when the state differs. A process seen with another executable is a new one. `prune` drops records of windows and processes that are gone, and `hold_hint` names where a focus change may lead to a restore, for holding keys: the records and fixed targets that differ from the last state read, or from the state after a restore (`restored`). Typing after a focus change to a window whose record is the state already in effect is never held.
- Threads on Windows (`win/app.rs`, `win/switcher.rs`, `win/worker.rs`): the message thread runs the hooks, the timers and the HUD and never waits. The switcher thread makes the switches of the user (`Action::Switch`: a hotkey, a double tap, a retype), replays held keys and adds the context of telemetry events, in the order they came. The worker reads the state (`Job`), restores `[ime_state]`, finds the caret and asks UI Automation about the focus, which can wait for a hung app. After a switch the switcher hands the worker `Job::Switched` to read the state and show it. So a slow reading never delays a switch or the keys that a double tap holds. A restore can delay one, since both change the input method. A hold ends only when the switcher has replayed all its keys (`WM_REPLAYED`), so that new keys cannot overtake them, or after `REPLAY_LIMIT_MS` (5 s), so that a stuck switcher cannot swallow the keyboard. When a restore hold runs out and it had caught a key press, the worker drops the rest of that restore (`hold::restore_given_up`), so that the input state does not change in the middle of a word, and shows the HUD with the reason. The two change the input method under the lock `SWITCHING`, which a reading never takes. The switcher counts its switches in `SWITCHES` under the lock, and each `Job::Switched` carries its number. The worker skips a restore while the count is ahead of the last switch it recorded, which covers a switch during its reading and one whose `Job::Switched` still waits behind a reading queued before it. The startup state is dropped once the user has switched. A toggle or retype that waited longer than the hold (`TAP_HOLD_MS`, 1.5 s, timed from the start of the hold) is dropped: the keys typed after it have gone out in the old mode, and a late toggle would flip the mode under them. A switch by hotkey holds no keys and is never dropped.
- Restores on Windows (`win/worker.rs`): the worker owns the `ImeState`. After each reading it builds the `FocusKey` of the foreground window (dropped when focus moved while it read), records the state after a hotkey, a Ctrl tap or a Mingkuai mode change with `switched`, and otherwise calls `reading` and applies a plan with `Engine::apply`. The outcome carries the snapshot after the restore, forced when the restore fell short. The worker then stores `hold_hint` in `hooks::RESTORE_HINT` and posts `WM_RESTORED` with the window. On `EVENT_SYSTEM_FOREGROUND`, the WinEvent hook checks the hint with `try_lock` and, when it covers the window and no modifier is down, holds the keys for `Reason::Restore` and shortens the debounce to 50 ms. `WM_RESTORED` for that window releases them.
- Restores on macOS (`mac/app.rs`): `State` owns the `ImeState`, and `probe` hands it each reading (`switched` after an action or a Mingkuai mode change) and applies a plan with `Engine::apply` before the HUD rule sees the state. The `FocusKey` is the frontmost app's PID, executable name and bundle id, and with a per-window policy the hash of its focused window's Accessibility element (`ffi::focused_window`), which `ffi::watch_focused_window` follows with an `AXObserver` on the frontmost app. On activation or a window change, `hold_for_restore` holds the keys when the hint covers the app or window and shortens the debounce.
- Debug log (`debug.rs`): `imetapd --debug` or `IMETAP_DEBUG=1` writes `imetap-debug.log` in the temporary directory. `status` asks the running instance whether it logs. On Windows the worker and the switcher run each step in `debug::timed`, with one chain of steps per thread: a step over 300 ms is logged as `slow` when it ends, and `debug::watch_stalls` logs one still running after 2 s as `stuck`, with the window and the exe in front. The calls that wait for another process are bounded, so that a hung app cannot hold the worker for long: UI Automation times out after 1 s (`IUIAutomation2`), MSAA asks a window only after it answered a `WM_NULL` within 200 ms, and pipe reads and writes to Doubao and Mingkuai give up after 1 s, except the connection that watches Mingkuai's mode.
- Unknown input methods (`state.rs`): `Ime::Other` carries the name the system gives it, and its HUD label and colour come from that name.
- Windows threads (`win/app.rs`, `win/worker.rs`): events are debounced 250 ms, then a worker thread reads the state. Slow work (UI Automation, pipes, `SendInput`) never runs on the message thread. The hooks stay trivial, ignore injected keys, and keep their state apart from `app::APP`.
- Active input method (`win/ime.rs`): TSF's `GetActiveProfile` answers for the calling thread, whose own keyboard layout is set at its first input call and does not follow the foreground. A thread that started on English, as at login when English is the default input language, would read the English profile while the foreground uses a Chinese input method. So `active_profile` first puts the thread on the foreground window's layout with `ActivateKeyboardLayout`.
- Pinyin's mode (`win/ime_hotkey.rs`, `win/uia.rs`): no API can read or set it in TSF-native apps. imetap sends the system toggle hotkey, read from `HKCU\Control Panel\Input Method\Hot Keys\00000010` (never hard-coded), and reads the mode from the taskbar indicator.
- Text fields (`win/uia.rs`): with `hud.wait_for_text_field`, the HUD shows on a window switch only once the focus is in a text field whose state differs from the last one. A window that tells nothing counts as text, except a Chromium window, which is asked again a few times first.
- macOS: there is no mode to read, so the double tap swaps the US source and the last Chinese source. The event taps need the Accessibility permission, which belongs to the app bundle that `cargo xtask install` builds and signs. The system holds every key and click until the main tap's callback on the main thread returns, so `watchdog.rs` switches the tap off while the main thread has been busy in one step of its run loop for over 250 ms (for example on Accessibility calls to an app that hangs), and on again once it moves on. Keys and clicks then go straight to the apps, and hotkeys, Ctrl taps and held keys do not work meanwhile. `daemon_exe()` prefers that bundle.
- Artwork: `assets/` for Windows (`logo.svg`, `tray.png`, `icon.ico`), `assets/mac/` for macOS (`icon.svg`, `menubar.svg`).
- All `unsafe` FFI is confined to `src/win/` and `src/mac/ffi/`, each call with a `SAFETY` comment.
