//! Telemetry of mode errors: how often typing starts in the wrong input mode.
//!
//! [`Telemetry`] is a pure state machine fed with input events and their timestamps in
//! milliseconds, shared by both platforms and tested without either, like `hud::reminder`. The
//! platform code feeds it, adds the context (the foreground program and the input state) and writes
//! the lines with [`file`].
//!
//! An onset is the first letter typed after a break: a window switch, a click, a focus move inside
//! the window, or [`BREAK_PAUSE_MS`] without a key. Onsets are the denominator. The letters,
//! Backspace and Esc presses that follow an onset form its run. Ctrl does not end the run, any
//! other key, a click, a focus change or [`ERROR_WINDOW_MS`] without a key does. A mode error is a
//! double tap while the run is open: the retype double tap with letters to retype, or a plain
//! double tap right after Backspace or Esc, which is how a wrong-mode run is erased by hand.
//!
//! Nothing here holds or logs what was typed, only counts and lengths.

pub mod file;

use crate::state::{Ime, Snapshot};

/// A gap without a key this long, in milliseconds, is a break, so the next letter is an onset.
pub const BREAK_PAUSE_MS: u64 = 3000;
/// A double tap counts as a mode error only within this many milliseconds of the last key of the
/// run.
pub const ERROR_WINDOW_MS: u64 = 2000;

/// A key press, sorted by what it means to telemetry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    /// A letter A to Z.
    Letter,
    Backspace,
    Esc,
    /// Ctrl, which the double tap is made of. It neither ends a run nor counts as typing.
    Ctrl,
    /// Anything else.
    Other,
}

/// What came before an onset, by precedence.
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
    /// Only a pause of at least [`BREAK_PAUSE_MS`].
    AfterPauseSameWindow,
}

impl Class {
    /// The name in the log.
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

/// The first letter typed after a break.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Onset {
    /// Numbers the onsets of this process, so that an error names its onset.
    pub id: u64,
    pub class: Class,
    /// Milliseconds since the last key, which is the pause length.
    pub gap_ms: u64,
    /// Whether the focus moved (to another window or inside this one) since the last key.
    pub focus_changed: bool,
    /// Whether there was no key or mouse activity for the idle threshold since the last key.
    pub idle: bool,
}

/// How a mode error was fixed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    /// The retype double tap fired with letters to retype.
    Retype,
    /// A plain double tap right after Backspace.
    BackspaceToggle,
    /// A plain double tap right after Esc.
    EscToggle,
}

impl ErrorKind {
    /// The name in the log.
    pub fn name(self) -> &'static str {
        match self {
            ErrorKind::Retype => "retype",
            ErrorKind::BackspaceToggle => "backspace_toggle",
            ErrorKind::EscToggle => "esc_toggle",
        }
    }
}

/// A mode error, with the onset whose run it ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModeError {
    pub kind: ErrorKind,
    /// The number of letters typed in the run, Backspace not subtracted.
    pub letters: usize,
    pub onset: Onset,
}

/// What [`Telemetry`] reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    Onset(Onset),
    Error(ModeError),
}

/// The run after an onset.
#[derive(Debug, Clone, Copy)]
struct Run {
    onset: Onset,
    letters: usize,
    last_key_at: u64,
    last: Key,
}

/// The telemetry state.
#[derive(Debug, Clone)]
pub struct Telemetry {
    idle_ms: u64,
    next_id: u64,
    last_key_at: u64,
    last_activity_at: u64,
    /// The longest time without activity since the last key.
    longest_quiet: u64,
    window_switched: bool,
    clicked: bool,
    focus_moved: bool,
    run: Option<Run>,
}

impl Telemetry {
    /// A state that treats `now` as the last key, with `idle_secs` as the idle threshold (the
    /// reminder's `idle_secs`).
    pub fn new(idle_secs: u64, now: u64) -> Self {
        Self {
            idle_ms: idle_secs * 1000,
            next_id: 1,
            last_key_at: now,
            last_activity_at: now,
            longest_quiet: 0,
            window_switched: false,
            clicked: false,
            focus_moved: false,
            run: None,
        }
    }

    /// Feeds a key press. Returns the onset when it is the first letter after a break.
    pub fn key(&mut self, key: Key, now: u64) -> Option<Event> {
        self.activity(now);
        if key == Key::Ctrl {
            return None;
        }
        let gap = now.saturating_sub(self.last_key_at);
        self.last_key_at = now;
        // A run ends after a quiet spell, even if a key follows.
        let run_open = self
            .run
            .as_ref()
            .is_some_and(|run| now.saturating_sub(run.last_key_at) <= ERROR_WINDOW_MS);
        if !run_open {
            self.run = None;
        }
        match key {
            Key::Letter => {
                let event = self.onset(gap).map(|onset| {
                    self.run = Some(Run {
                        onset,
                        letters: 0,
                        last_key_at: now,
                        last: Key::Letter,
                    });
                    Event::Onset(onset)
                });
                if let Some(run) = self.run.as_mut() {
                    run.letters += 1;
                    run.last = Key::Letter;
                    run.last_key_at = now;
                }
                event
            }
            Key::Backspace | Key::Esc => {
                if let Some(run) = self.run.as_mut() {
                    run.last = key;
                    run.last_key_at = now;
                }
                None
            }
            Key::Ctrl | Key::Other => {
                self.run = None;
                None
            }
        }
    }

    /// Feeds mouse movement or scrolling, which only counts against idling.
    pub fn mouse(&mut self, now: u64) {
        self.activity(now);
    }

    /// Feeds a click, which ends the run and makes the next letter an onset.
    pub fn click(&mut self, now: u64) {
        self.activity(now);
        self.clicked = true;
        self.run = None;
    }

    /// Feeds a focus change: another window came to the front (`window_changed`) or the focus moved
    /// inside the window. It ends the run and makes the next letter an onset.
    pub fn focus(&mut self, window_changed: bool, now: u64) {
        self.activity(now);
        if window_changed {
            self.window_switched = true;
        } else {
            self.focus_moved = true;
        }
        self.run = None;
    }

    /// Feeds a double tap that toggled the mode. `retyped` is true when it retyped letters. Returns
    /// the mode error it reveals, if any. The toggle ends the run either way.
    pub fn double_tap(&mut self, retyped: bool, now: u64) -> Option<Event> {
        let run = self.run.take()?;
        if now.saturating_sub(run.last_key_at) > ERROR_WINDOW_MS {
            return None;
        }
        let kind = match (retyped, run.last) {
            (true, _) => ErrorKind::Retype,
            (false, Key::Backspace) => ErrorKind::BackspaceToggle,
            (false, Key::Esc) => ErrorKind::EscToggle,
            _ => return None,
        };
        Some(Event::Error(ModeError {
            kind,
            letters: run.letters,
            onset: run.onset,
        }))
    }

    /// The onset that a letter after `gap` ms makes, if there was a break, and the start of a new
    /// span of breaks either way.
    fn onset(&mut self, gap: u64) -> Option<Onset> {
        let idle = self.longest_quiet >= self.idle_ms;
        let class = if idle {
            Class::AfterIdle
        } else if self.window_switched {
            Class::AfterWindowSwitch
        } else if self.clicked {
            Class::AfterClickSameWindow
        } else if self.focus_moved {
            Class::AfterFocusSameWindow
        } else if gap >= BREAK_PAUSE_MS {
            Class::AfterPauseSameWindow
        } else {
            return None;
        };
        let onset = Onset {
            id: self.next_id,
            class,
            gap_ms: gap,
            focus_changed: self.window_switched || self.focus_moved,
            idle,
        };
        self.next_id += 1;
        self.window_switched = false;
        self.clicked = false;
        self.focus_moved = false;
        self.longest_quiet = 0;
        Some(onset)
    }

    fn activity(&mut self, now: u64) {
        let quiet = now.saturating_sub(self.last_activity_at);
        self.longest_quiet = self.longest_quiet.max(quiet);
        self.last_activity_at = now;
    }
}

/// Where an event happened: the foreground program and the input state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Context {
    /// The file name of the foreground program, such as `chrome.exe`.
    pub exe: String,
    pub snapshot: Snapshot,
}

/// The log line of an event, without the timestamp. It holds counts, lengths and names only.
pub fn line(event: &Event, context: &Context) -> String {
    let onset_fields = |o: &Onset| {
        format!(
            "id={} class={} gap_ms={} focus_changed={} idle={}",
            o.id,
            o.class.name(),
            o.gap_ms,
            u8::from(o.focus_changed),
            u8::from(o.idle)
        )
    };
    let head = match event {
        Event::Onset(onset) => format!("onset {}", onset_fields(onset)),
        Event::Error(error) => format!(
            "error kind={} letters={} {}",
            error.kind.name(),
            error.letters,
            onset_fields(&error.onset)
        ),
    };
    let mode = match context.snapshot.chinese {
        Some(true) => "zh",
        Some(false) => "en",
        None => "-",
    };
    format!(
        "{head} exe={} ime={} mode={mode}",
        word(&context.exe),
        ime_key(context.snapshot.ime)
    )
}

/// The short name of an input method, as `imetap switch im` takes it.
fn ime_key(ime: Ime) -> &'static str {
    match ime {
        Ime::Us => "us",
        Ime::Pinyin => "pinyin",
        Ime::Doubao => "doubao",
        Ime::Shuangpin => "shuangpin",
        Ime::Mingkuai => "mingkuai",
        Ime::Other => "other",
    }
}

/// A value that cannot break the `key=value` format: no spaces or `=`, and `-` when empty.
fn word(text: &str) -> String {
    let cleaned: String = text
        .chars()
        .map(|c| {
            if c.is_whitespace() || c == '=' {
                '_'
            } else {
                c
            }
        })
        .collect();
    if cleaned.is_empty() {
        "-".to_string()
    } else {
        cleaned
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: u64 = 1000;
    /// The reminder's default idle threshold.
    const IDLE_SECS: u64 = 300;

    fn telemetry() -> Telemetry {
        Telemetry::new(IDLE_SECS, 0)
    }

    /// Types `n` letters 100 ms apart from `start`, and returns the onset if one came.
    fn letters(t: &mut Telemetry, n: u64, start: u64) -> Option<Onset> {
        let mut onset = None;
        for i in 0..n {
            if let Some(Event::Onset(o)) = t.key(Key::Letter, start + i * 100) {
                onset = Some(o);
            }
        }
        onset
    }

    fn class(onset: Option<Onset>) -> Option<Class> {
        onset.map(|o| o.class)
    }

    /// A double tap at `at`: Ctrl presses (neutral), then the toggle.
    fn double_tap(t: &mut Telemetry, retyped: bool, at: u64) -> Option<ErrorKind> {
        for i in 0..4 {
            t.key(Key::Ctrl, at + i * 50);
        }
        match t.double_tap(retyped, at + 200) {
            Some(Event::Error(e)) => Some(e.kind),
            _ => None,
        }
    }

    #[test]
    fn only_the_first_letter_after_a_break_is_an_onset() {
        let mut t = telemetry();
        let onset = letters(&mut t, 5, 4 * S).unwrap();
        assert_eq!(onset.class, Class::AfterPauseSameWindow);
        assert_eq!(onset.gap_ms, 4 * S);
        // Steady typing across words makes no new onset.
        t.key(Key::Other, 4500);
        assert_eq!(letters(&mut t, 5, 5 * S), None);
        // Nor does a pause just under the threshold.
        assert_eq!(letters(&mut t, 1, 5400 + BREAK_PAUSE_MS - 1), None);
    }

    #[test]
    fn onsets_are_classed_by_precedence() {
        let mut t = telemetry();
        letters(&mut t, 1, 10 * S);

        t.focus(false, 11 * S);
        assert_eq!(
            class(letters(&mut t, 1, 11100)),
            Some(Class::AfterFocusSameWindow)
        );
        // A click usually moves the focus too, and the click wins.
        t.click(12 * S);
        t.focus(false, 12 * S);
        assert_eq!(
            class(letters(&mut t, 1, 12100)),
            Some(Class::AfterClickSameWindow)
        );
        // A click that brings another window to the front is a window switch.
        t.click(13 * S);
        t.focus(true, 13 * S);
        let onset = letters(&mut t, 1, 13100).unwrap();
        assert_eq!(onset.class, Class::AfterWindowSwitch);
        assert!(onset.focus_changed);
        // Idling beats everything, but mouse movement keeps the computer from idling.
        t.focus(true, 400 * S);
        let onset = letters(&mut t, 1, 401 * S).unwrap();
        assert_eq!(onset.class, Class::AfterIdle);
        assert!(onset.idle);
        t.mouse(600 * S);
        t.mouse(800 * S);
        assert_eq!(
            class(letters(&mut t, 1, 900 * S)),
            Some(Class::AfterPauseSameWindow)
        );
    }

    #[test]
    fn backspace_or_esc_then_a_plain_double_tap_is_an_error() {
        let mut t = telemetry();
        letters(&mut t, 5, 10 * S);
        for i in 0..5 {
            t.key(Key::Backspace, 11 * S + i * 100);
        }
        assert_eq!(
            double_tap(&mut t, false, 12 * S),
            Some(ErrorKind::BackspaceToggle)
        );

        letters(&mut t, 3, 20 * S);
        t.key(Key::Esc, 21 * S);
        assert_eq!(
            double_tap(&mut t, false, 22 * S),
            Some(ErrorKind::EscToggle)
        );
    }

    #[test]
    fn a_retype_with_letters_is_an_error_and_carries_its_onset() {
        let mut t = telemetry();
        let onset = letters(&mut t, 5, 10 * S).unwrap();
        t.key(Key::Ctrl, 10600);
        t.key(Key::Ctrl, 10650);
        match t.double_tap(true, 10800) {
            Some(Event::Error(e)) => {
                assert_eq!(e.kind, ErrorKind::Retype);
                assert_eq!(e.letters, 5);
                assert_eq!(e.onset, onset);
            }
            other => panic!("expected an error, got {other:?}"),
        }
    }

    #[test]
    fn a_plain_switch_after_letters_is_not_an_error() {
        let mut t = telemetry();
        letters(&mut t, 5, 10 * S);
        assert_eq!(double_tap(&mut t, false, 11 * S), None);
    }

    #[test]
    fn the_run_ends_at_a_break_another_key_or_the_error_window() {
        let mut t = telemetry();
        letters(&mut t, 3, 10 * S);
        t.key(Key::Backspace, 11 * S);
        assert_eq!(
            double_tap(&mut t, false, 11 * S + ERROR_WINDOW_MS + 1),
            None
        );

        letters(&mut t, 3, 20 * S);
        t.key(Key::Other, 21 * S);
        t.key(Key::Backspace, 21100);
        assert_eq!(double_tap(&mut t, false, 21500), None);

        letters(&mut t, 3, 30 * S);
        t.key(Key::Backspace, 30500);
        t.click(30600);
        assert_eq!(double_tap(&mut t, false, 30700), None);

        // A double tap ends the run, so a second one is not another error.
        letters(&mut t, 3, 40 * S);
        assert_eq!(double_tap(&mut t, true, 40500), Some(ErrorKind::Retype));
        assert_eq!(double_tap(&mut t, true, 41 * S), None);
    }

    #[test]
    fn lines_hold_counts_and_names_only() {
        let onset = Onset {
            id: 7,
            class: Class::AfterWindowSwitch,
            gap_ms: 4200,
            focus_changed: true,
            idle: false,
        };
        let context = Context {
            exe: "Code Helper.exe".to_string(),
            snapshot: Snapshot::new(Ime::Pinyin, Some(true)),
        };
        assert_eq!(
            line(&Event::Onset(onset), &context),
            "onset id=7 class=after_window_switch gap_ms=4200 focus_changed=1 idle=0 \
             exe=Code_Helper.exe ime=pinyin mode=zh"
        );
        let error = ModeError {
            kind: ErrorKind::BackspaceToggle,
            letters: 5,
            onset,
        };
        let context = Context {
            exe: String::new(),
            snapshot: Snapshot::new(Ime::Us, None),
        };
        assert_eq!(
            line(&Event::Error(error), &context),
            "error kind=backspace_toggle letters=5 id=7 class=after_window_switch gap_ms=4200 \
             focus_changed=1 idle=0 exe=- ime=us mode=-"
        );
    }
}
