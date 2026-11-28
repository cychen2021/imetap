# Configuration

`config.toml` lives in `$XDG_CONFIG_HOME/imetap/`, or the platform default (`%APPDATA%\imetap` on Windows, `~/Library/Application Support/imetap` on macOS). Every key is optional. [`config.example.toml`](../config.example.toml) lists every key with its default and what it does. `imetap init` writes that file as your `config.toml`. Run `imetap daemon reload` after editing.

On macOS the reminder sees changes of the frontmost application, not of windows within one application.

With `enable = "all_available"`, imetap looks at what the system offers when it starts: on Windows, an English (US) keyboard layout and the Microsoft Pinyin and Doubao profiles turned on in the language settings, and on macOS the input sources in the input menu. After adding an input method to the system, run `imetap daemon reload`.
