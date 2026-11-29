//! Windows implementation.
//!
//! Everything that touches the Win32 API is in this module tree. The unsafe calls are confined to
//! thin wrappers with a safety comment.

mod app;
pub mod autostart;
mod caret;
mod doubao;
mod hooks;
mod hotkeys;
mod hud;
pub mod ime;
mod ime_hotkey;
mod mingkuai;
mod pipe;
mod tray;
mod uia;

pub use app::{
    is_running, request_reload, run, running_debug_log, running_pid, running_telemetry, stop,
    wait_for_exit,
};

use std::hint::black_box;
use std::path::Path;
use std::thread;
use std::time::Duration;

use anyhow::{Result, bail};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_BACK, VK_ESCAPE};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{HSTRING, PCWSTR, w};

use crate::debug;
use crate::input::hold::HeldKey;
use crate::input::retype::Letters;
use crate::state::{Ime, Snapshot};

/// How long a retype waits after cancelling or erasing the letters before it toggles, and after
/// the toggle before it types them again, for the application and the input method to catch up.
const RETYPE_STEP: Duration = Duration::from_millis(50);

/// Initialises COM for the calling thread. Every thread that uses the types below needs this.
pub fn init_com() {
    // SAFETY: called once per thread. A repeated call returns S_FALSE, which is fine.
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().ok() };
}

/// Opens a file with its default application.
pub fn open(path: &Path) -> Result<()> {
    // SAFETY: shell-opens a path. The HSTRING outlives the call.
    let result = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            &HSTRING::from(path.as_os_str()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    // A value of 32 or less is an error code.
    if result.0 as usize <= 32 {
        bail!(
            "Windows cannot open {} (error {})",
            path.display(),
            result.0 as usize
        );
    }
    Ok(())
}

/// Reads and changes the input method state. Owns the UI Automation client, so keep one per thread.
pub struct Engine {
    tray: Option<uia::TrayReader>,
}

impl Engine {
    pub fn new() -> Self {
        Self {
            tray: uia::TrayReader::new().ok(),
        }
    }

    /// The state of the foreground window's input method.
    pub fn snapshot(&self) -> Snapshot {
        let ime = ime::current();
        let snapshot = Snapshot::new(ime, self.chinese(ime));
        match ime {
            Ime::Other => {
                ime::other_name().map_or(snapshot, |name| snapshot.with_other_name(&name))
            }
            _ => snapshot,
        }
    }

    /// Where the tag of `hud.position = "adhere"` goes for the caret of the foreground window, or
    /// `None` when no caret can be found. `tried` lists what each source gave, for the debug log.
    pub fn locate_caret(&self, tried: &mut Vec<String>) -> Option<caret::TagPlace> {
        caret::locate(self.tray.as_ref().map(uia::TrayReader::automation), tried)
    }

    /// Whether `ime` is in Chinese mode, when that can be told.
    fn chinese(&self, ime: Ime) -> Option<bool> {
        match ime {
            Ime::Doubao => doubao::is_chinese().ok(),
            Ime::Mingkuai => mingkuai::is_chinese().ok(),
            Ime::Pinyin => self.tray.as_ref().and_then(|t| t.chinese_mode()),
            _ => None,
        }
    }

    /// Whether keyboard focus is in a text field (`true` when that cannot be told), and what UI
    /// Automation reported for it.
    ///
    /// A bare window has three meanings. A Windows shell window (taskbar, Start) is not a text field.
    /// A Chromium window (Chrome, Edge, Electron, and WebView2 apps like the new Outlook) has its
    /// accessibility tree not ready yet, since Chromium builds it on the first request, so ask again
    /// a few times, and if it is still not there, it does not count as a text field. The next focus
    /// change, key press or click checks again. Any other bare window is a custom-drawn app, which
    /// tells nothing and counts as a text field.
    pub fn focus_in_text_field(&self) -> (bool, Option<uia::FocusInfo>) {
        let read = || self.tray.as_ref().and_then(uia::TrayReader::focus_info);
        let bare = |info: &Option<uia::FocusInfo>| info.is_some_and(|i| i.is_bare_window());
        let class = uia::foreground_class();
        let chromium = |info: &Option<uia::FocusInfo>| {
            class.starts_with("Chrome_WidgetWin") || info.is_some_and(|i| i.chromium)
        };
        let mut info = read();
        if bare(&info) && uia::is_shell_class(&class) {
            return (false, info);
        }
        for _ in 0..5 {
            if !(bare(&info) && chromium(&info)) {
                break;
            }
            thread::sleep(Duration::from_millis(100));
            info = read();
        }
        let text = if bare(&info) && chromium(&info) {
            false
        } else {
            info.is_none_or(uia::is_text_field)
        };
        (text, info)
    }

    /// Raw facts behind `snapshot`, for diagnosing detection problems.
    pub fn describe(&self) -> String {
        let focus = self.tray.as_ref().and_then(uia::TrayReader::focus_info);
        format!(
            "hkl={:#x} tip={:?} name={:?}
         focus={:?} text-field={}",
            ime::layout(),
            ime::active_tip(),
            ime::other_name(),
            focus,
            self.focus_in_text_field().0
        )
    }

    /// The handle of the foreground window.
    pub fn foreground(&self) -> isize {
        ime::foreground()
    }

    /// Which input method the foreground window is using, without the mode.
    pub fn ime(&self) -> Ime {
        ime::current()
    }

    /// Switches to another input method.
    pub fn set(&self, target: Ime) -> Result<()> {
        ime::activate(target)
    }

    /// Toggles Chinese/English in the current input method. Does nothing for the US layout.
    pub fn toggle(&self) -> Result<()> {
        match ime::current() {
            Ime::Doubao => doubao::set_chinese(!doubao::is_chinese()?),
            Ime::Mingkuai => mingkuai::set_chinese(!mingkuai::is_chinese()?),
            Ime::Pinyin => ime_hotkey::send_toggle(),
            _ => Ok(()),
        }
    }

    /// Toggles Chinese/English and types `letters`, the run typed in the old mode, again in the
    /// new one. From Chinese, the letters are still in the composition, so Esc cancels it. From
    /// English, they were committed, so one Backspace each erases them. When `window`, where they
    /// were typed, is no longer in front, in a password field, or when the mode cannot be told, it
    /// just toggles. When the toggle fails, the letters are typed again in the old mode.
    pub fn retype(&self, letters: &Letters, window: isize) -> Result<()> {
        if ime::foreground() != window {
            debug::log(|| "retype skipped: the window changed".to_string());
            return self.toggle();
        }
        let password = self
            .tray
            .as_ref()
            .and_then(uia::TrayReader::focus_is_password);
        let chinese = self.chinese(ime::current());
        debug::log(|| {
            format!(
                "retype {} letters password={password:?} chinese={chinese:?}",
                letters.len()
            )
        });
        let Some(chinese) = chinese.filter(|_| password == Some(false)) else {
            return self.toggle();
        };
        if chinese {
            ime_hotkey::tap_key(VK_ESCAPE, 1)?;
        } else {
            ime_hotkey::tap_key(VK_BACK, letters.len())?;
        }
        thread::sleep(RETYPE_STEP);
        if let Err(e) = self.toggle() {
            // The mode stayed, so typing the letters again puts back what was there.
            let _ = replay_letters(letters);
            return Err(e);
        }
        thread::sleep(RETYPE_STEP);
        replay_letters(letters)
    }
}

/// Types the letters of a run again, and zeroes the copy it makes.
fn replay_letters(letters: &Letters) -> Result<()> {
    let mut keys: Vec<HeldKey> = letters
        .as_slice()
        .iter()
        .flat_map(|l| {
            [false, true].map(|up| HeldKey {
                vk: l.vk,
                scan: l.scan,
                extended: false,
                up,
            })
        })
        .collect();
    let replayed = ime_hotkey::replay(&keys);
    // The letters are private. Zero this copy too.
    keys.fill(HeldKey {
        vk: 0,
        scan: 0,
        extended: false,
        up: false,
    });
    black_box(&mut keys);
    replayed
}

impl Default for Engine {
    fn default() -> Self {
        Self::new()
    }
}
