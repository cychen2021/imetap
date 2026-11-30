//! The parts of the HUD that do not depend on the platform: its size, its brightness over time, and
//! the reminder that decides when to show it again. `win/hud.rs` and `mac/hud.rs` draw it.

pub mod fade;
pub mod reminder;
pub mod wezterm;

use std::time::Instant;

use fade::Fade;

/// Width of the box, in logical pixels on Windows (at 96 DPI) and points on macOS.
pub const WIDTH: i32 = 240;
/// Height of the box.
pub const HEIGHT: i32 = 100;
/// Width of the stripe on the left that names the input method.
pub const STRIPE: i32 = 60;
/// Radius of the rounded corners.
pub const CORNER_RADIUS: i32 = 24;
/// Gap between the box and the bottom edge of the screen's work area.
pub const BOTTOM_MARGIN: i32 = 48;

/// The size of the tag that `hud.position = "adhere"` shows at the caret, against the box: 54 by 23
/// logical pixels, with the same layout. Big enough to read at a glance, small enough to sit under
/// a line of text without covering the next words.
pub const MINI_SCALE: f64 = 0.225;
/// Gap between the caret and the tag, in logical pixels before scaling.
pub const CARET_GAP: i32 = 4;

/// A rectangle in screen coordinates, with y growing downwards (as on Windows, and as macOS
/// Accessibility reports it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl ScreenRect {
    /// The width in pixels.
    pub fn width(&self) -> i32 {
        self.right - self.left
    }

    /// The height in pixels.
    pub fn height(&self) -> i32 {
        self.bottom - self.top
    }

    /// Whether the point is inside, the right and bottom edges excluded.
    pub fn contains(&self, x: i32, y: i32) -> bool {
        (self.left..self.right).contains(&x) && (self.top..self.bottom).contains(&y)
    }
}

/// Where the top-left corner of a tag of `width` by `height` goes for a text caret: just above and to
/// the right of it, by `gap`, inside the work area `area` of the monitor `screen`, so that the
/// candidate window of an input method, which opens below the caret, does not cover it. Below the
/// caret when there is no room above. `None` when the caret is clearly bogus: at 0,0, with no height or a height of half the
/// screen, or off the monitor.
pub fn place_at_caret(
    caret: ScreenRect,
    screen: ScreenRect,
    area: ScreenRect,
    width: i32,
    height: i32,
    gap: i32,
) -> Option<(i32, i32)> {
    let bogus = (caret.left == 0 && caret.top == 0)
        || caret.height() <= 0
        || caret.height() > area.height() / 2
        || caret.width() < 0
        || !screen.contains(caret.left, caret.top);
    if bogus {
        return None;
    }
    let x = (caret.right + gap).clamp(area.left, (area.right - width).max(area.left));
    let above = caret.top - gap - height;
    let y = if above >= area.top {
        above
    } else {
        caret.bottom + gap
    };
    Some((x, y.clamp(area.top, (area.bottom - height).max(area.top))))
}

/// One appearance of the HUD: its fade curve, when it started, and how far into the curve it began.
#[derive(Debug, Clone, Copy)]
pub struct Appearance {
    fade: Fade,
    started: Instant,
    offset_ms: u64,
}

impl Appearance {
    /// Starts an appearance. `level_now` is the brightness of the HUD when it is still visible, so
    /// that showing it again carries on from there instead of starting dark.
    pub fn start(fade: Fade, level_now: Option<f32>) -> Appearance {
        Appearance {
            fade,
            started: Instant::now(),
            offset_ms: level_now.map_or(0, |level| fade.start_for(level)),
        }
    }

    /// The brightness now, from 0.0 to 1.0, or `None` once the fade is over.
    pub fn level(&self) -> Option<f32> {
        let elapsed = self.started.elapsed().as_millis() as u64 + self.offset_ms;
        (!self.fade.finished(elapsed)).then(|| self.fade.level(elapsed))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: ScreenRect = ScreenRect {
        left: 0,
        top: 0,
        right: 1920,
        bottom: 1040,
    };
    const SCREEN: ScreenRect = ScreenRect {
        bottom: 1080,
        ..AREA
    };

    fn caret(left: i32, top: i32, height: i32) -> ScreenRect {
        ScreenRect {
            left,
            top,
            right: left + 2,
            bottom: top + height,
        }
    }

    #[test]
    fn the_tag_goes_above_right_of_the_caret_inside_the_work_area() {
        assert_eq!(
            place_at_caret(caret(500, 300, 20), SCREEN, AREA, 72, 30, 4),
            Some((506, 266))
        );
        // At the right edge it is pulled in, at the top it goes below the caret.
        assert_eq!(
            place_at_caret(caret(1900, 10, 20), SCREEN, AREA, 72, 30, 4),
            Some((1848, 34))
        );
        // Under the taskbar or the Dock it goes above the caret, inside the work area.
        assert_eq!(
            place_at_caret(caret(500, 1050, 20), SCREEN, AREA, 72, 30, 4),
            Some((506, 1010))
        );
        // On a second monitor to the left, with negative coordinates.
        let left = ScreenRect {
            left: -1920,
            top: 0,
            right: 0,
            bottom: 1040,
        };
        let left_screen = ScreenRect {
            bottom: 1080,
            ..left
        };
        assert_eq!(
            place_at_caret(caret(-100, 50, 20), left_screen, left, 72, 30, 4),
            Some((-94, 16))
        );
    }

    #[test]
    fn a_bogus_caret_gives_no_place() {
        assert_eq!(
            place_at_caret(caret(0, 0, 20), SCREEN, AREA, 72, 30, 4),
            None
        );
        assert_eq!(
            place_at_caret(caret(500, 300, 0), SCREEN, AREA, 72, 30, 4),
            None
        );
        assert_eq!(
            place_at_caret(caret(500, 300, 800), SCREEN, AREA, 72, 30, 4),
            None
        );
        assert_eq!(
            place_at_caret(caret(2500, 300, 20), SCREEN, AREA, 72, 30, 4),
            None
        );
    }
}
