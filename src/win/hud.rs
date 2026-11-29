//! The HUD: a translucent, click-through, always-on-top box near the bottom of the foreground
//! window's monitor, or, with `hud.position = "adhere"`, a small tag of the same look at the caret.
//!
//! Both are layered windows that never take the focus. The box follows the system DPI, as it always
//! has. The tag is created per-monitor DPI aware and sized for the DPI of the caret's monitor.

use anyhow::Result;
use std::cell::RefCell;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreateRoundRectRgn, CreateSolidBrush, DT_CENTER, DT_SINGLELINE,
    DT_VCENTER, DeleteObject, DrawTextW, EndPaint, FillRect, GetMonitorInfoW, HDC, HGDIOBJ,
    InvalidateRect, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromWindow, PAINTSTRUCT,
    SelectObject, SetBkMode, SetTextColor, SetWindowRgn, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForSystem,
    SetThreadDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, GetForegroundWindow, HWND_TOPMOST, IsWindowVisible, KillTimer,
    LWA_ALPHA, RegisterClassExW, SW_HIDE, SWP_NOACTIVATE, SWP_SHOWWINDOW,
    SetLayeredWindowAttributes, SetTimer, SetWindowPos, ShowWindow, WM_PAINT, WM_TIMER,
    WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{HSTRING, PCWSTR, w};

use super::caret::{TagPlace, tag_size};
use crate::config::HudConfig;
use crate::hud::{Appearance, BOTTOM_MARGIN, CORNER_RADIUS, HEIGHT, STRIPE, WIDTH};
use crate::state::{Color, HudStyle, Rgb, Snapshot};

/// Timer that steps the brightness: fade in, hold, fade out.
const TIMER_FADE: usize = 1;
const FADE_STEP_MS: u32 = 15;

/// Which of the two HUD windows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// The box near the bottom of the screen.
    Box = 0,
    /// The tag at the caret.
    Tag = 1,
}

struct Shown {
    snapshot: Snapshot,
    style: HudStyle,
    /// The window's alpha at full brightness, from the configured opacity.
    alpha: u8,
    appearance: Appearance,
    /// The last brightness set, from 0.0 to 1.0.
    level: f32,
    /// Physical pixels per logical pixel of the box layout.
    scale: f32,
}

thread_local! {
    /// What each window shows, by [`Kind`].
    static SHOWN: RefCell<[Option<Shown>; 2]> = const { RefCell::new([None, None]) };
}

/// Runs `f` with this thread made per-monitor DPI aware, for the tag, whose coordinates are physical
/// pixels. The box keeps the thread's own awareness.
fn with_dpi_awareness<T>(kind: Kind, f: impl FnOnce() -> T) -> T {
    if kind == Kind::Box {
        return f();
    }
    // SAFETY: switches this thread's DPI awareness and restores it after `f`.
    let old: DPI_AWARENESS_CONTEXT =
        unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    let result = f();
    // SAFETY: restores the awareness saved above.
    unsafe { SetThreadDpiAwarenessContext(old) };
    result
}

/// An overlay window. Create it on the thread that runs the message loop and use it only there.
pub struct Hud {
    hwnd: HWND,
    kind: Kind,
}

impl Hud {
    /// Creates the hidden window of `kind`: the box or the tag.
    pub fn new(kind: Kind) -> Result<Hud> {
        let (class, proc): (PCWSTR, _) = match kind {
            Kind::Box => (w!("imetap_hud"), box_proc as WindowProc),
            Kind::Tag => (w!("imetap_hud_tag"), tag_proc as WindowProc),
        };
        // SAFETY: registers a window class and creates a window owned by this thread.
        let hwnd = with_dpi_awareness(kind, || unsafe {
            let instance = GetModuleHandleW(None)?;
            let wc = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(proc),
                hInstance: instance.into(),
                lpszClassName: class,
                ..Default::default()
            };
            RegisterClassExW(&wc);
            CreateWindowExW(
                WS_EX_LAYERED
                    | WS_EX_TRANSPARENT
                    | WS_EX_TOPMOST
                    | WS_EX_NOACTIVATE
                    | WS_EX_TOOLWINDOW,
                class,
                PCWSTR::null(),
                WS_POPUP,
                0,
                0,
                WIDTH,
                HEIGHT,
                None,
                None,
                Some(instance.into()),
                None,
            )
        })?;
        Ok(Hud { hwnd, kind })
    }

    /// Shows the snapshot in the box, near the bottom of the foreground window's monitor.
    pub fn show(&self, snapshot: Snapshot, config: &HudConfig) {
        // SAFETY: reads the system DPI and the work area of a monitor into locals.
        let (x, y, scale) = unsafe {
            let scale = GetDpiForSystem() as f32 / 96.0;
            let px = |v: i32| (v as f32 * scale).round() as i32;
            let mut monitor = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            // The monitor of the foreground window. The primary one if there is none.
            let target = MonitorFromWindow(GetForegroundWindow(), MONITOR_DEFAULTTOPRIMARY);
            let _ = GetMonitorInfoW(target, &mut monitor);
            let area = monitor.rcWork;
            (
                area.left + (area.right - area.left - px(WIDTH)) / 2,
                area.bottom - px(HEIGHT) - px(BOTTOM_MARGIN),
                scale,
            )
        };
        self.present(snapshot, config, x, y, scale);
    }

    /// Shows the snapshot in the tag, at `place`.
    pub fn show_at(&self, snapshot: Snapshot, config: &HudConfig, place: TagPlace) {
        let (_, _, scale) = tag_size(place.dpi);
        self.present(snapshot, config, place.x, place.y, scale);
    }

    /// Hides the window and stops its fade, when it shows.
    pub fn hide(&self) {
        // SAFETY: stops the timer of the window owned by `self` and hides it.
        unsafe {
            let _ = KillTimer(Some(self.hwnd), TIMER_FADE);
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
        SHOWN.with(|s| {
            if let Some(shown) = s.borrow_mut()[self.kind as usize].as_mut() {
                shown.level = 0.0;
            }
        });
    }

    /// Shows the snapshot at `x`, `y`, `scale` times the size of the box layout.
    fn present(&self, snapshot: Snapshot, config: &HudConfig, x: i32, y: i32, scale: f32) {
        let alpha = (config.opacity.clamp(0.0, 1.0) * 255.0) as u8;
        // Showing again while still visible carries on from the current brightness.
        // SAFETY: querying the visibility of the window owned by `self`.
        let visible = unsafe { IsWindowVisible(self.hwnd).as_bool() };
        let index = self.kind as usize;
        let level_now = SHOWN
            .with(|s| s.borrow()[index].as_ref().map(|shown| shown.level))
            .filter(|_| visible);
        let appearance = Appearance::start(config.fade(), level_now);
        let level = appearance.level().unwrap_or(0.0);
        SHOWN.with(|s| {
            s.borrow_mut()[index] = Some(Shown {
                snapshot,
                style: config.style(snapshot),
                alpha,
                appearance,
                level,
                scale,
            })
        });
        let px = |v: i32| (v as f32 * scale).round() as i32;
        let (width, height) = (px(WIDTH), px(HEIGHT));
        // SAFETY: all calls operate on the window owned by `self` or on stack values.
        with_dpi_awareness(self.kind, || unsafe {
            SetLayeredWindowAttributes(
                self.hwnd,
                COLORREF(0),
                (alpha as f32 * level) as u8,
                LWA_ALPHA,
            )
            .ok();
            let radius = px(CORNER_RADIUS);
            SetWindowRgn(
                self.hwnd,
                Some(CreateRoundRectRgn(
                    0,
                    0,
                    width + 1,
                    height + 1,
                    radius,
                    radius,
                )),
                true,
            );
            SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                x,
                y,
                width,
                height,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            )
            .ok();
            let _ = InvalidateRect(Some(self.hwnd), None, true);
            SetTimer(Some(self.hwnd), TIMER_FADE, FADE_STEP_MS, None);
        });
    }
}

fn rgb([r, g, b]: Rgb) -> COLORREF {
    COLORREF(r as u32 | (g as u32) << 8 | (b as u32) << 16)
}

/// Draws `text` centred in `area` with a font of the given pixel height.
///
/// SAFETY: `hdc` must be a valid device context.
pub unsafe fn draw_text(hdc: HDC, text: &str, mut area: RECT, pixels: i32, weight: i32) {
    unsafe {
        let font = CreateFontW(
            -pixels,
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            Default::default(),
            Default::default(),
            Default::default(),
            Default::default(),
            0,
            &HSTRING::from("Microsoft YaHei UI"),
        );
        let old = SelectObject(hdc, HGDIOBJ(font.0));
        let mut wide: Vec<u16> = text.encode_utf16().collect();
        DrawTextW(
            hdc,
            &mut wide,
            &mut area,
            DT_CENTER | DT_SINGLELINE | DT_VCENTER,
        );
        SelectObject(hdc, old);
        let _ = DeleteObject(HGDIOBJ(font.0));
    }
}

fn paint(hwnd: HWND, kind: Kind) {
    // SAFETY: standard WM_PAINT sequence on the window being painted.
    unsafe {
        let mut ps = PAINTSTRUCT::default();
        let hdc = BeginPaint(hwnd, &mut ps);
        SHOWN.with(|s| {
            let s = s.borrow();
            let Some(shown) = s[kind as usize].as_ref() else {
                // Nothing to show yet: a plain dark box.
                let brush = CreateSolidBrush(rgb(Color::Black.fill()));
                FillRect(hdc, &ps.rcPaint, brush);
                let _ = DeleteObject(HGDIOBJ(brush.0));
                return;
            };
            let colors = shown.style.colors;
            let px = |v: i32| (v as f32 * shown.scale).round() as i32;
            let fill = |area: &RECT, color: Rgb| {
                let brush = CreateSolidBrush(rgb(color));
                FillRect(hdc, area, brush);
                let _ = DeleteObject(HGDIOBJ(brush.0));
            };
            fill(&ps.rcPaint, colors.background);
            let stripe = RECT {
                left: 0,
                top: 0,
                right: px(STRIPE),
                bottom: px(HEIGHT),
            };
            fill(&stripe, colors.stripe);
            SetBkMode(hdc, TRANSPARENT);
            // The input method's label, big, in the middle of the stripe.
            SetTextColor(hdc, rgb(colors.stripe_text));
            let size = if shown.style.label.chars().count() > 1 {
                32
            } else {
                48
            };
            draw_text(hdc, &shown.style.label, stripe, px(size), 700);
            // The mode, big, in the rest of the box.
            SetTextColor(hdc, rgb(colors.glyph));
            let glyph = RECT {
                left: px(STRIPE),
                top: 0,
                right: px(WIDTH),
                bottom: px(HEIGHT),
            };
            draw_text(hdc, shown.snapshot.glyph(), glyph, px(60), 600);
        });
        let _ = EndPaint(hwnd, &ps);
    }
}

fn on_timer(hwnd: HWND, kind: Kind, id: usize) {
    if id != TIMER_FADE {
        return;
    }
    // The alpha for now, or `None` once it is over.
    let alpha = SHOWN.with(|s| {
        let mut s = s.borrow_mut();
        let shown = s[kind as usize].as_mut()?;
        shown.level = shown.appearance.level()?;
        Some((shown.alpha as f32 * shown.level) as u8)
    });
    // SAFETY: timers and layered attributes of the window being processed.
    unsafe {
        match alpha {
            Some(alpha) => {
                SetLayeredWindowAttributes(hwnd, COLORREF(0), alpha, LWA_ALPHA).ok();
            }
            None => {
                KillTimer(Some(hwnd), TIMER_FADE).ok();
                let _ = ShowWindow(hwnd, SW_HIDE);
                SHOWN.with(|s| {
                    if let Some(shown) = s.borrow_mut()[kind as usize].as_mut() {
                        shown.level = 0.0;
                    }
                });
            }
        }
    }
}

type WindowProc = unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT;

unsafe extern "system" fn box_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: forwards the arguments of this window procedure unchanged.
    unsafe { window_proc(hwnd, Kind::Box, message, wparam, lparam) }
}

unsafe extern "system" fn tag_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: forwards the arguments of this window procedure unchanged.
    unsafe { window_proc(hwnd, Kind::Tag, message, wparam, lparam) }
}

/// The window procedure of both windows.
///
/// SAFETY: called only from `box_proc` and `tag_proc` with the arguments Windows passed them.
unsafe fn window_proc(
    hwnd: HWND,
    kind: Kind,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_PAINT => {
            paint(hwnd, kind);
            LRESULT(0)
        }
        WM_TIMER => {
            on_timer(hwnd, kind, wparam.0);
            LRESULT(0)
        }
        // SAFETY: forwarding an unhandled message with its original arguments.
        _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
}
