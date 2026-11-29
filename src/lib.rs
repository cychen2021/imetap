//! `imetap` and `imetapd`: switch input methods with hotkeys, toggle Chinese/English with a Ctrl double-tap, and
//! show a HUD whenever the input method or its mode changes.
//!
//! The platform-independent modules (`input`, `hud`, `ime_state`, `state`, `protocol`, `config`, `debug`,
//! `daemon_path`, `telemetry`) are unit-tested without touching the OS. Everything that talks to
//! the operating system lives in `win` (Windows) or `mac` (macOS).

pub mod cli;
pub mod config;
pub mod daemon_path;
pub mod debug;
pub mod hud;
pub mod ime_state;
pub mod input;
pub mod protocol;
pub mod state;
pub mod telemetry;

#[cfg(windows)]
pub mod win;

#[cfg(target_os = "macos")]
pub mod mac;
