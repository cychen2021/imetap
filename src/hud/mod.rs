//! The parts of the HUD that do not depend on the platform: its size, its brightness over time, and
//! the reminder that decides when to show it again. `win/hud.rs` and `mac/hud.rs` draw it.

pub mod fade;
pub mod reminder;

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
