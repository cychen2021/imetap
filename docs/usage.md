# Usage

```
imetap daemon run [--debug]        run the background process in this terminal
imetap daemon start | stop         manage the background process
imetap daemon reload               read the configuration file again
imetap switch im us|pinyin|doubao|mingkuai  switch input method (shuangpin on macOS)
imetap switch lang                 toggle Chinese/English
imetap status [-v]                 process, login item and current input method
imetap autostart enable [--debug] | disable | status
imetap paths                       configuration file, logs and background process
imetap init                        write the default configuration file
imetap config edit [--gui]         open the configuration file in $EDITOR (or the default editor)
imetap config set <key> <value>    change one setting, for example tap.retype true
imetap config unset <key>          remove one setting, so that it has its default
imetap --version                   version and the commit it is built from (-dirty: with local changes)
```

`mingkuai` works only when `mingkuai_integrate` is on in the configuration (see [Configuration](configuration.md)).

There are two programs. `imetap` is the command line. `imetapd` is the background process that `imetap daemon start` and the login entry launch (on Windows it has no console window).

`imetap daemon run` runs the background process in the foreground. `imetap daemon run --debug`, `imetapd --debug`, or `IMETAP_DEBUG=1` in its environment, makes it write a debug log to `imetap-debug.log` in the temporary directory (`imetap paths` and `imetap status` show where). `imetap autostart enable --debug` makes the login entry start it that way. The tray menu offers "Run at login", "Open config file" and "Quit".

`imetap config set telemetry.enabled true` turns on a log of how often typing starts in the wrong mode, so that you can see when you tend to forget it. It logs a typing start for the first letter typed after a break (a window switch, a click, a focus move or a pause of 3 seconds or more), classed as `after_idle` (no activity for `reminder.idle_secs`), `after_window_switch`, `after_click_same_window`, `after_focus_same_window` (Windows only: macOS tells of no focus move inside a program) or `after_pause_same_window`. It logs a mode error when, within 2 seconds of the last key of a typing start's run of letters, the retype double tap fires or a plain double tap follows Backspace or Esc. Each line holds the class, the pause, the program (such as `chrome.exe`) and the input method and mode, never what was typed. On macOS it also logs a `stall` line each time the main thread was stuck for over 250 ms and the event tap was off: how long, how many held keys were posted, and whether it was waiting for Accessibility. The log is `imetap-telemetry.log` in `%LOCALAPPDATA%\imetap` on Windows and `~/Library/Application Support/imetap` on macOS, rotated to `.old` at 5 MB, and works without `--debug`. Like every `config set`, it reloads a running imetapd, and it is off by default. `imetap status` shows whether it is on and `imetap paths` the log. `cargo xtask telemetry`, run in the source folder, prints the typing starts, errors and error rate per class and per program, a histogram of the pause before the errors that came after a pause, and a table of the macOS stalls.

`imetap daemon start` checks the configuration file first and prints the error, without starting, when it is invalid. `imetap daemon reload` checks the configuration file, then asks the background process to restart itself. It starts a copy of itself with the same program, arguments (such as `--debug`) and environment, which takes over once it has quit, so the reload does not depend on where or how you run `imetap`. The background process checks its own configuration file first and keeps running when that file is invalid. It does not reload inside the running process. When no background process runs, it only checks the file. `imetap config set` and `imetap config unset` reload in the same way.
