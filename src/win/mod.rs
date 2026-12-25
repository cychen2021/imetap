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
    is_running, request_reload, run, running_debug_log, running_pid, stop, wait_for_exit,
};

use std::hint::black_box;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_BACK, VK_ESCAPE};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{HSTRING, PCWSTR, w};

use self::hooks::RESTORE_GIVEN_UP;
use crate::debug;
use crate::ime_state::Target;
use crate::input::hold::HeldKey;
use crate::input::retype::Letters;
use crate::state::{Ime, Snapshot};

/// Fails when the restore in `window` came too late: the user has started typing there.
fn check_restore_wanted(window: isize) -> Result<()> {
    if RESTORE_GIVEN_UP.load(Ordering::SeqCst) == window {
        bail!("typing had started before the restore was done, so it was dropped");
    }
    Ok(())
}

/// How long a retype waits after cancelling or erasing the letters before it toggles, and after
/// the toggle before it types them again, for the application and the input method to catch up.
const RETYPE_STEP: Duration = Duration::from_millis(50);
/// How long the worker waits after an action before reading the state back.
pub const SETTLE: Duration = Duration::from_millis(150);
/// How a switch waits to take effect: the number of polls, the time between them and the poll at
/// which the request is sent once more.
const SWITCH_STEPS: u32 = 16;
const SWITCH_STEP: Duration = Duration::from_millis(50);
const SWITCH_RETRY_AT: u32 = 6;
/// How a restore of Microsoft Pinyin's mode waits: for the modifiers to be released, between the
/// readings of the taskbar, and for the taskbar to show the mode after the toggle.
const MODIFIERS_WAIT: Duration = Duration::from_millis(500);
const MODE_STEP: Duration = Duration::from_millis(50);
const MODE_CONFIRM: Duration = Duration::from_millis(600);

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
        let ime = debug::timed("ime", ime::current);
        let snapshot = Snapshot::new(ime, debug::timed("mode", || self.chinese(ime)));
        match ime {
            Ime::Other => {
                ime::other_name().map_or(snapshot, |name| snapshot.with_other_name(&name))
            }
            _ => snapshot,
        }
    }

    /// Where the tag of `hud.position = "caret"` goes for the caret of the foreground window, or
    /// `None` when no caret can be found. `mingkuai` asks Mingkuai too, when it is the input
    /// method, and `wezterm` asks `wezterm cli` (`hud.wezterm_caret`). `tried` lists what each
    /// source gave, for the debug log.
    pub fn locate_caret(
        &self,
        mingkuai: bool,
        wezterm: bool,
        tried: &mut Vec<String>,
    ) -> Option<caret::TagPlace> {
        let automation = self.tray.as_ref().map(uia::TrayReader::automation);
        caret::locate(automation, mingkuai, wezterm, tried)
    }

    /// Whether `ime` is in Chinese mode, when that can be told.
    fn chinese(&self, ime: Ime) -> Option<bool> {
        match ime {
            Ime::Doubao => doubao::is_chinese().ok(),
            Ime::Mingkuai => mingkuai::SERVER.is_chinese().ok(),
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
        let read = || {
            debug::timed("uia focus", || {
                self.tray.as_ref().and_then(uia::TrayReader::focus_info)
            })
        };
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
         focus={:?} text-field={}
         per-window-input={}",
            ime::layout(),
            ime::active_tip(),
            ime::other_name(),
            focus,
            self.focus_in_text_field().0,
            ime::per_window_input().map_or("unknown", |on| if on { "on" } else { "off" })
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

    /// Switches to another input method and waits until the foreground window uses it, so that a
    /// reading afterwards shows what is in effect. A window can take a while to follow a switch,
    /// or miss the request, so it is asked again once. It gives up when another window comes to
    /// the front, and never waits less than a plain settle, since the mode of Microsoft Pinyin
    /// shows up on the taskbar later than the switch itself.
    pub fn set_and_wait(&self, target: Ime) -> Result<()> {
        self.set(target)?;
        let started = Instant::now();
        let window = self.foreground();
        for step in 0..SWITCH_STEPS {
            if self.ime() == target || self.foreground() != window {
                break;
            }
            if step == SWITCH_RETRY_AT {
                let _ = self.set(target);
            }
            thread::sleep(SWITCH_STEP);
        }
        thread::sleep(SETTLE.saturating_sub(started.elapsed()));
        Ok(())
    }

    /// Puts the foreground window in `target`: the input method, then the mode unless it is left
    /// alone. Fails with the reason when the input method or the mode is not reached, which leaves
    /// whatever part was set.
    pub fn apply(&self, target: Target) -> Result<()> {
        let window = self.foreground();
        if self.ime() != target.ime {
            check_restore_wanted(window)?;
            self.set_and_wait(target.ime)?;
            if self.foreground() != window {
                bail!("the foreground window changed during the restore");
            }
            if self.ime() != target.ime {
                bail!("the window did not switch to {}", target.ime.name());
            }
        }
        let Some(chinese) = target.chinese else {
            return Ok(());
        };
        match target.ime {
            Ime::Doubao if doubao::is_chinese()? != chinese => {
                check_restore_wanted(window)?;
                doubao::set_chinese(chinese)
            }
            Ime::Mingkuai if mingkuai::SERVER.is_chinese()? != chinese => {
                check_restore_wanted(window)?;
                mingkuai::SERVER.set_chinese(chinese)
            }
            Ime::Pinyin => self.set_pinyin_mode(chinese, window),
            _ => Ok(()),
        }
    }

    /// Sets the mode of Microsoft Pinyin, which can only be toggled, and read from the taskbar.
    /// The toggle hotkey goes once the modifiers are up, since a held Alt would make Ctrl+Space
    /// another combination, and only after two agreeing readings, since the taskbar follows a
    /// focus change late. It is never sent twice: when the taskbar is slow to show the new mode, a
    /// second toggle would undo the first.
    fn set_pinyin_mode(&self, chinese: bool, window: isize) -> Result<()> {
        let tray = self.tray.as_ref().context("the taskbar cannot be read")?;
        let started = Instant::now();
        while ime_hotkey::modifiers_down() {
            if started.elapsed() > MODIFIERS_WAIT {
                bail!("a modifier key stayed down, so the toggle hotkey was not sent");
            }
            thread::sleep(MODE_STEP);
        }
        let mut last = tray.chinese_mode();
        let mut now = None;
        for _ in 0..6 {
            thread::sleep(MODE_STEP);
            let read = tray.chinese_mode();
            if read.is_some() && read == last {
                now = read;
                break;
            }
            last = read;
        }
        let now = now.context("the taskbar does not show a steady mode of Microsoft Pinyin")?;
        if now == chinese {
            return Ok(());
        }
        if self.foreground() != window || self.ime() != Ime::Pinyin {
            bail!("the foreground window changed before the toggle");
        }
        check_restore_wanted(window)?;
        ime_hotkey::send_toggle()?;
        let started = Instant::now();
        while started.elapsed() < MODE_CONFIRM {
            thread::sleep(MODE_STEP);
            if tray.chinese_mode() == Some(chinese) {
                return Ok(());
            }
        }
        bail!(
            "the taskbar does not show the {} mode after the toggle",
            if chinese { "Chinese" } else { "English" }
        )
    }

    /// Toggles Chinese/English in the current input method. Does nothing for the US layout.
    pub fn toggle(&self) -> Result<()> {
        match ime::current() {
            Ime::Doubao => doubao::set_chinese(!doubao::is_chinese()?),
            Ime::Mingkuai => mingkuai::SERVER.set_chinese(!mingkuai::SERVER.is_chinese()?),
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
