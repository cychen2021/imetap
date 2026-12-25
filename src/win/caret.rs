//! Finds the text caret of the foreground window, for the tag of `hud.position = "caret"`, and
//! where the tag goes.
//!
//! Five sources, in order: `GetGUIThreadInfo` (Win32 edit controls and apps that move the system
//! caret), MSAA `OBJID_CARET` (Chromium and Firefox answer it), the selection of the UI Automation
//! text pattern (WinUI, Word, Windows Terminal), for WezTerm, which answers none of the system
//! sources, `wezterm cli` (`hud.wezterm_caret`, `hud/wezterm.rs`), and the caret that Mingkuai's
//! text service reported when Mingkuai is the input method (it sees the caret of IMM32 apps too).
//! The first that gives a believable caret wins. All but the first talk to the app, which may be
//! slow, so this runs on the worker.
//!
//! It works in physical pixels: the calling thread is made per-monitor DPI aware while it runs, so
//! that every source and the monitor's work area agree, whatever the DPI of the monitor.

use std::ffi::c_void;
use std::path::Path;
use std::{ptr, slice};

use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    ClientToScreen, GetMonitorInfoW, MONITOR_DEFAULTTONULL, MONITORINFO, MonitorFromPoint,
};
use windows::Win32::System::Com::SAFEARRAY;
use windows::Win32::System::Ole::{
    SafeArrayAccessData, SafeArrayDestroy, SafeArrayGetUBound, SafeArrayUnaccessData,
};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::{
    AccessibleObjectFromWindow, IAccessible, IUIAutomation, IUIAutomationTextPattern,
    IUIAutomationTextRange, TextUnit_Character, UIA_TextPatternId,
};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForMonitor, MDT_EFFECTIVE_DPI,
    SetThreadDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GA_ROOT, GUITHREADINFO, GetAncestor, GetClientRect, GetForegroundWindow, GetGUIThreadInfo,
    GetWindowThreadProcessId, OBJID_CARET, SMTO_ABORTIFHUNG, SMTO_BLOCK, SendMessageTimeoutW,
    WM_NULL,
};
use windows::core::Interface;

use super::{ime, mingkuai};
use crate::debug;
use crate::hud::{CARET_GAP, HEIGHT, MINI_SCALE, ScreenRect, WIDTH, place_at_caret, wezterm};

/// Where the tag goes, in physical pixels, and the DPI of its monitor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TagPlace {
    pub x: i32,
    pub y: i32,
    pub dpi: u32,
    /// The source that gave the caret, for the debug log.
    pub source: &'static str,
}

/// The size of the tag in physical pixels on a monitor of `dpi`, and the pixels per logical pixel
/// of the box it is drawn from.
pub fn tag_size(dpi: u32) -> (i32, i32, f32) {
    let scale = MINI_SCALE * dpi as f64 / 96.0;
    let px = |v: i32| (v as f64 * scale).round() as i32;
    (px(WIDTH), px(HEIGHT), scale as f32)
}

/// Where the tag goes for the caret of the foreground window. `None` when no source gives a caret
/// that can be believed. `mingkuai` allows the Mingkuai source, for when Mingkuai is the input
/// method, and `wezterm` the `wezterm cli` source. `tried` lists what each source gave, for the
/// debug log.
pub fn locate(
    uia: Option<&IUIAutomation>,
    mingkuai: bool,
    wezterm: bool,
    tried: &mut Vec<String>,
) -> Option<TagPlace> {
    // SAFETY: switches this thread's DPI awareness for the duration of the lookup, and restores it.
    let old = unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    let found = (|| {
        let (gui, focus) = debug::timed("gui_thread", gui_thread);
        let candidates: [(&'static str, &dyn Fn() -> Option<ScreenRect>); 3] = [
            ("gui_thread", &|| gui),
            ("msaa", &|| msaa(focus)),
            ("uia", &|| uia.and_then(uia_selection)),
        ];
        for (source, find) in candidates {
            let caret = debug::timed(source, find);
            let place = caret.and_then(|caret| place_for(caret, source));
            tried.push(format!("{source}={caret:?}"));
            if place.is_some() {
                return place;
            }
        }
        // WezTerm before Mingkuai: WezTerm tells the input method its cursor only while one types,
        // so the caret that Mingkuai keeps for it is stale after a switch back to it.
        if wezterm && let Some(caret) = debug::timed("wezterm", || wezterm_cursor(tried)) {
            let place = place_for(caret, "wezterm");
            tried.push(format!("wezterm={caret:?}"));
            if place.is_some() {
                return place;
            }
        }
        if !mingkuai {
            return None;
        }
        let caret = debug::timed("mingkuai", || mingkuai_caret(tried))?;
        let place = place_for(caret, "mingkuai");
        tried.push(format!("mingkuai={caret:?}"));
        place
    })();
    // SAFETY: restores the awareness saved above.
    unsafe { SetThreadDpiAwarenessContext(old) };
    found
}

/// Where the tag goes for `caret`, on the monitor that holds it. `None` when it is on no monitor or
/// [`place_at_caret`] finds it bogus.
fn place_for(caret: ScreenRect, source: &'static str) -> Option<TagPlace> {
    // SAFETY: looks a monitor up by point and reads its work area and DPI into locals.
    unsafe {
        let monitor = MonitorFromPoint(
            POINT {
                x: caret.left,
                y: caret.top,
            },
            MONITOR_DEFAULTTONULL,
        );
        if monitor.is_invalid() {
            return None;
        }
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        GetMonitorInfoW(monitor, &mut info).ok().ok()?;
        let (mut dpi, mut dpi_y) = (96, 96);
        let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut dpi_y);
        let rect = |r: RECT| ScreenRect {
            left: r.left,
            top: r.top,
            right: r.right,
            bottom: r.bottom,
        };
        let (screen, area) = (rect(info.rcMonitor), rect(info.rcWork));
        let (width, height, scale) = tag_size(dpi);
        let gap = (CARET_GAP as f32 * scale / MINI_SCALE as f32).round() as i32;
        let (x, y) = place_at_caret(caret, screen, area, width, height, gap)?;
        Some(TagPlace { x, y, dpi, source })
    }
}

/// The caret that Mingkuai's text service last reported, if it is in the window in front. A
/// failed call goes into `tried`.
fn mingkuai_caret(tried: &mut Vec<String>) -> Option<ScreenRect> {
    let caret = mingkuai::SERVER
        .caret()
        .inspect_err(|e| tried.push(format!("mingkuai=Err({e:#})")))
        .ok()??;
    // SAFETY: reads the foreground window handle and its top-level ancestor, which may be null.
    let window = unsafe { GetAncestor(GetForegroundWindow(), GA_ROOT) };
    let pid = ime::window_pid(window.0 as isize);
    if caret.pid != pid || caret.window != window.0 as u64 {
        tried.push(format!(
            "mingkuai=elsewhere(pid={} window={:#x})",
            caret.pid, caret.window
        ));
        return None;
    }
    Some(caret.rect)
}

/// The cursor of the WezTerm window in front, from `wezterm cli`. `None`, with nothing in `tried`,
/// when the window in front is not WezTerm's.
fn wezterm_cursor(tried: &mut Vec<String>) -> Option<ScreenRect> {
    // SAFETY: reads the foreground window handle, which may be null.
    let window = unsafe { GetForegroundWindow() };
    let path = ime::window_exe_path(window.0 as isize);
    let path = Path::new(&path);
    let exe = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    if !exe.eq_ignore_ascii_case("wezterm-gui.exe") {
        return None;
    }
    let cursor = wezterm::query(path, ime::window_pid(window.0 as isize))
        .inspect_err(|e| tried.push(format!("wezterm=Err({e:#})")))
        .ok()?;
    // SAFETY: reads the client area of the window into a local and maps its corner to the screen.
    unsafe {
        let mut client = RECT::default();
        GetClientRect(window, &mut client).ok()?;
        let mut corner = POINT {
            x: 0,
            y: client.bottom,
        };
        if !ClientToScreen(window, &mut corner).as_bool() {
            return None;
        }
        Some(cursor.on_screen(corner.x, corner.y, 1.0))
    }
}

/// The system caret of the foreground window's thread, in screen coordinates, and the window that
/// has the keyboard focus (where MSAA looks next).
fn gui_thread() -> (Option<ScreenRect>, HWND) {
    // SAFETY: reads the GUI state of the foreground thread into a local, and maps the caret's client
    // coordinates of the window that owns it to the screen.
    unsafe {
        let foreground = GetForegroundWindow();
        let thread = GetWindowThreadProcessId(foreground, None);
        let mut info = GUITHREADINFO {
            cbSize: size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        if GetGUIThreadInfo(thread, &mut info).is_err() {
            return (None, foreground);
        }
        let focus = if info.hwndFocus.is_invalid() {
            foreground
        } else {
            info.hwndFocus
        };
        if info.hwndCaret.is_invalid() {
            return (None, focus);
        }
        let r = info.rcCaret;
        let mut top_left = POINT {
            x: r.left,
            y: r.top,
        };
        let mut bottom_right = POINT {
            x: r.right,
            y: r.bottom,
        };
        if !ClientToScreen(info.hwndCaret, &mut top_left).as_bool()
            || !ClientToScreen(info.hwndCaret, &mut bottom_right).as_bool()
        {
            return (None, focus);
        }
        let caret = ScreenRect {
            left: top_left.x,
            top: top_left.y,
            right: bottom_right.x,
            bottom: bottom_right.y,
        };
        (Some(caret), focus)
    }
}

/// How long MSAA waits for the window with the focus to answer a test message before it gives up
/// on it, in milliseconds.
const MSAA_PROBE_MS: u32 = 200;

/// Whether `window` answers a message within `MSAA_PROBE_MS`. MSAA asks a window with messages
/// that have no timeout, so a hung window would hold the worker.
fn answers(window: HWND) -> bool {
    // SAFETY: sends WM_NULL, which does nothing, with a timeout. The result goes into a local.
    unsafe {
        SendMessageTimeoutW(
            window,
            WM_NULL,
            WPARAM(0),
            LPARAM(0),
            SMTO_ABORTIFHUNG | SMTO_BLOCK,
            MSAA_PROBE_MS,
            None,
        )
        .0 != 0
    }
}

/// The caret that the window with the focus exposes through MSAA, in screen coordinates. `None`
/// also when the window does not answer.
fn msaa(window: HWND) -> Option<ScreenRect> {
    if !answers(window) {
        return None;
    }
    // SAFETY: asks the window for its caret object and reads its location into locals. The COM
    // object is released when `object` drops.
    unsafe {
        let mut object: Option<IAccessible> = None;
        AccessibleObjectFromWindow(
            window,
            OBJID_CARET.0 as u32,
            &IAccessible::IID,
            &mut object as *mut Option<IAccessible> as *mut *mut c_void,
        )
        .ok()?;
        let object = object?;
        let (mut left, mut top, mut width, mut height) = (0, 0, 0, 0);
        object
            .accLocation(
                &mut left,
                &mut top,
                &mut width,
                &mut height,
                &VARIANT::from(0i32),
            )
            .ok()?;
        Some(ScreenRect {
            left,
            top,
            right: left + width,
            bottom: top + height,
        })
    }
}

/// The end of the selection of the focused element's text pattern, in screen coordinates. A
/// collapsed selection (a bare caret) often has no rectangle, so the character after it stands in
/// and the caret is its left edge.
fn uia_selection(uia: &IUIAutomation) -> Option<ScreenRect> {
    // SAFETY: every call below works on COM objects owned by this function.
    unsafe {
        let element = uia.GetFocusedElement().ok()?;
        let pattern = element
            .GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
            .ok()?;
        let ranges = pattern.GetSelection().ok()?;
        if ranges.Length().ok()? == 0 {
            return None;
        }
        let range = ranges.GetElement(0).ok()?;
        if let Some(rect) = last_rectangle(&range) {
            return Some(rect);
        }
        let character = range.Clone().ok()?;
        character.ExpandToEnclosingUnit(TextUnit_Character).ok()?;
        let rect = last_rectangle(&character)?;
        Some(ScreenRect {
            right: rect.left + 1,
            ..rect
        })
    }
}

/// The last of a text range's bounding rectangles: the line where the range ends.
fn last_rectangle(range: &IUIAutomationTextRange) -> Option<ScreenRect> {
    // SAFETY: the range returns a SAFEARRAY of doubles (left, top, width, height for each line),
    // which is read while its data is locked and destroyed afterwards.
    unsafe {
        let array: *mut SAFEARRAY = range.GetBoundingRectangles().ok()?;
        if array.is_null() {
            return None;
        }
        let upper = SafeArrayGetUBound(array, 1).unwrap_or(-1);
        let count = (upper + 1).max(0) as usize;
        let mut rect = None;
        if count >= 4 {
            let mut data: *mut c_void = ptr::null_mut();
            if SafeArrayAccessData(array, &mut data).is_ok() {
                let values = slice::from_raw_parts(data as *const f64, count);
                let last = &values[(count / 4 - 1) * 4..][..4];
                let (left, top) = (last[0].round() as i32, last[1].round() as i32);
                rect = Some(ScreenRect {
                    left,
                    top,
                    right: left + last[2].round() as i32,
                    bottom: top + last[3].round() as i32,
                });
                let _ = SafeArrayUnaccessData(array);
            }
        }
        let _ = SafeArrayDestroy(array);
        rect
    }
}
