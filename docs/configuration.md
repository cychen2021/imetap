# Configuration

`config.toml` lives in `$XDG_CONFIG_HOME/imetap/`, or the platform default (`%APPDATA%\imetap` on Windows, `~/Library/Application Support/imetap` on macOS). Every key is optional. [`config.example.toml`](../config.example.toml) lists every key with its default and what it does. `imetap init` writes that file as your `config.toml`. Run `imetap daemon reload` after editing.

## Mingkuai

Mingkuai is an input method that is deeply integrated with imetap. Its server `mingkuaid` offers the Chinese/English mode over a named pipe (Windows) or a Unix socket (macOS), so imetap reads and sets the mode directly, and follows it when it changes inside Mingkuai (which causes no system event). Mingkuai has no entry in `imes`. It is off by default: set `enabled = true` in `[mingkuai_integrate]`, which also takes `hotkey`, `color` and `label`. With it off, Mingkuai counts as an unknown input method. Run `imetap daemon reload` after changing it.

On macOS the reminder sees changes of the frontmost application, not of windows within one application.

With `imes = "all_available"`, imetap looks at what the system offers when it starts: on Windows, an English (US) keyboard layout and the Microsoft Pinyin and Doubao profiles turned on in the language settings, and on macOS the input sources in the input menu. After adding an input method to the system, run `imetap daemon reload`.
