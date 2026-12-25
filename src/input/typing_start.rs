//! Typing starts: the first key typed after a break, which is a window switch, a click, a focus
//! move inside the window, or a pause without a key.
//!
//! [`TypingStartDetector`] is a pure state machine fed with key presses, mouse activity, clicks and
//! focus changes, with their timestamps in milliseconds. Telemetry counts its typing starts, and
//! the HUD can show on them (`hud.on_typing_start`), each with a detector of its own and its own
//! pause.

/// A key press, sorted by what it means to typing starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Press {
    /// A key that types, which may be a typing start.
    Typing,
    /// A key that neither types nor counts as a key, such as Ctrl or Shift. It only counts as
    /// activity against idling.
    Modifier,
    /// Any other key. It is no typing start, but it is a key, so the pause before the next one
    /// starts again.
    Other,
}

/// What came before a typing start, by precedence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    /// No key or mouse activity for the idle threshold.
    AfterIdle,
    /// Another window came to the front.
    AfterWindowSwitch,
    /// A click in the same window.
    AfterClickSameWindow,
    /// The focus moved inside the same window without a click.
    AfterFocusSameWindow,
    /// Only a pause of at least the detector's pause.
    AfterPauseSameWindow,
}

impl Class {
    /// The name in the telemetry log.
    pub fn name(self) -> &'static str {
        match self {
            Class::AfterIdle => "after_idle",
            Class::AfterWindowSwitch => "after_window_switch",
            Class::AfterClickSameWindow => "after_click_same_window",
            Class::AfterFocusSameWindow => "after_focus_same_window",
            Class::AfterPauseSameWindow => "after_pause_same_window",
        }
    }
}

/// What broke the typing before a typing start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Interruption {
    pub class: Class,
    /// Milliseconds since the last key, which is the pause length.
    pub gap_ms: u64,
    /// Whether the focus moved (to another window or inside this one) since the last key.
    pub focus_changed: bool,
    /// Whether there was no key or mouse activity for the idle threshold since the last key.
    pub idle: bool,
    /// Whether there was a click since the last key, whatever the class.
    pub clicked: bool,
}

/// The typing starts that show the HUD (`hud.on_typing_start`): the first typing key after a pause
/// of at least the HUD's own pause, or after a click. A window switch alone is not one, since the
/// HUD shows on a window switch anyway.
#[derive(Debug, Clone)]
pub struct HudTypingStart {
    pause_ms: u64,
    detector: TypingStartDetector,
}

impl HudTypingStart {
    /// A detector with a pause of `pause_secs`, which treats `now` as the last key.
    pub fn new(pause_secs: u64, now: u64) -> Self {
        let pause_ms = pause_secs * 1000;
        Self {
            pause_ms,
            // Idling is a long pause, so it needs no threshold of its own.
            detector: TypingStartDetector::new(pause_ms, u64::MAX, now),
        }
    }

    /// Feeds a key press. Returns true when it is a typing start that shows the HUD.
    pub fn key(&mut self, press: Press, now: u64) -> bool {
        self.detector
            .key(press, now)
            .is_some_and(|found| found.clicked || found.gap_ms >= self.pause_ms)
    }

    /// Feeds mouse movement or scrolling.
    pub fn mouse(&mut self, now: u64) {
        self.detector.mouse(now);
    }

    /// Feeds a click.
    pub fn click(&mut self, now: u64) {
        self.detector.click(now);
    }

    /// Feeds a focus change. `window_changed` when another window came to the front.
    pub fn focus(&mut self, window_changed: bool, now: u64) {
        self.detector.focus(window_changed, now);
    }
}

/// Finds the typing starts in a stream of input events.
#[derive(Debug, Clone)]
pub struct TypingStartDetector {
    pause_ms: u64,
    idle_ms: u64,
    last_key_at: u64,
    last_activity_at: u64,
    /// The longest time without activity since the last key.
    longest_pause: u64,
    window_switched: bool,
    clicked: bool,
    focus_moved: bool,
}

impl TypingStartDetector {
    /// A detector for which a gap of `pause_ms` without a key is a break, and `idle_ms` without
    /// any activity is idling. It treats `now` as the last key.
    pub fn new(pause_ms: u64, idle_ms: u64, now: u64) -> Self {
        Self {
            pause_ms,
            idle_ms,
            last_key_at: now,
            last_activity_at: now,
            longest_pause: 0,
            window_switched: false,
            clicked: false,
            focus_moved: false,
        }
    }

    /// Feeds a key press. Returns the break before it when it is a typing key that is a typing
    /// start.
    pub fn key(&mut self, press: Press, now: u64) -> Option<Interruption> {
        self.activity(now);
        if press == Press::Modifier {
            return None;
        }
        let gap = now.saturating_sub(self.last_key_at);
        self.last_key_at = now;
        if press == Press::Typing {
            self.typing_start(gap)
        } else {
            None
        }
    }

    /// Feeds mouse movement or scrolling, which only counts against idling.
    pub fn mouse(&mut self, now: u64) {
        self.activity(now);
    }

    /// Feeds a click, which makes the next typing key a typing start.
    pub fn click(&mut self, now: u64) {
        self.activity(now);
        self.clicked = true;
    }

    /// Feeds a focus change: another window came to the front (`window_changed`) or the focus moved
    /// inside the window. It makes the next typing key a typing start.
    pub fn focus(&mut self, window_changed: bool, now: u64) {
        self.activity(now);
        if window_changed {
            self.window_switched = true;
        } else {
            self.focus_moved = true;
        }
    }

    /// The break before a typing key after `gap` ms, if there was one, and the start of a new span
    /// of breaks either way.
    fn typing_start(&mut self, gap: u64) -> Option<Interruption> {
        let idle = self.longest_pause >= self.idle_ms;
        let class = if idle {
            Class::AfterIdle
        } else if self.window_switched {
            Class::AfterWindowSwitch
        } else if self.clicked {
            Class::AfterClickSameWindow
        } else if self.focus_moved {
            Class::AfterFocusSameWindow
        } else if gap >= self.pause_ms {
            Class::AfterPauseSameWindow
        } else {
            return None;
        };
        let found = Interruption {
            class,
            gap_ms: gap,
            focus_changed: self.window_switched || self.focus_moved,
            idle,
            clicked: self.clicked,
        };
        self.window_switched = false;
        self.clicked = false;
        self.focus_moved = false;
        self.longest_pause = 0;
        Some(found)
    }

    fn activity(&mut self, now: u64) {
        let pause = now.saturating_sub(self.last_activity_at);
        self.longest_pause = self.longest_pause.max(pause);
        self.last_activity_at = now;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: u64 = 1000;

    #[test]
    fn the_hud_shows_on_typing_after_a_pause_or_a_click_but_not_after_a_switch_alone() {
        let mut hud = HudTypingStart::new(5, 0);
        // Typing on, and a pause just under the HUD's pause.
        assert!(hud.key(Press::Typing, 6 * S));
        assert!(!hud.key(Press::Typing, 6100));
        assert!(!hud.key(Press::Typing, 6100 + 5 * S - 1));
        // Shift before the letter is no key, so it does not cut the pause short.
        hud.key(Press::Modifier, 20 * S);
        assert!(hud.key(Press::Typing, 20100));
        // A click shows it at once. A window switch without a pause does not.
        hud.click(21 * S);
        assert!(hud.key(Press::Typing, 21100));
        hud.focus(true, 22 * S);
        assert!(!hud.key(Press::Typing, 22100));
        // Another key, such as an arrow, starts the pause again.
        hud.key(Press::Other, 30 * S);
        assert!(!hud.key(Press::Typing, 31 * S));
    }
}
