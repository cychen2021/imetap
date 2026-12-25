//! Telemetry of mode errors: how often typing starts in the wrong input mode.
//!
//! [`Telemetry`] is a pure state machine fed with input events and their timestamps in
//! milliseconds, shared by both platforms and tested without either, like `hud::reminder`. The
//! platform code feeds it, adds the context (the foreground program and the input state) and writes
//! the lines with [`file`].
//!
//! A typing start is the first letter typed after a break: a window switch, a click, a focus move
//! inside the window, or [`BREAK_PAUSE_MS`] without a key, as `input::typing_start` finds them.
//! Typing starts are the denominator. The letters, Backspace and Esc presses that follow a typing
//! start form its run. Ctrl does not end the run, any other key, a click, a focus change or
//! [`ERROR_WINDOW_MS`] without a key does. A mode error is a double tap while the run is open: the
//! retype double tap with letters to retype, or a plain double tap right after Backspace or Esc,
//! which is how a wrong-mode run is erased by hand.
//!
//! Nothing here holds or logs what was typed, only counts and lengths.

pub mod file;

use crate::input::typing_start::{Class, Press, TypingStartDetector};
use crate::state::{Ime, Snapshot};

/// A gap without a key this long, in milliseconds, is a break, so the next letter is a typing
/// start.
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

/// The first letter typed after a break.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TypingStart {
    /// Numbers the typing starts of this process, so that an error names its typing start.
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

/// A mode error, with the typing start whose run it ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModeError {
    pub kind: ErrorKind,
    /// The number of letters typed in the run, Backspace not subtracted.
    pub letters: usize,
    pub typing_start: TypingStart,
}

/// What [`Telemetry`] reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    TypingStart(TypingStart),
    Error(ModeError),
}

/// The run after a typing start.
#[derive(Debug, Clone, Copy)]
struct Run {
    typing_start: TypingStart,
    letters: usize,
    last_key_at: u64,
    last: Key,
}

/// The telemetry state.
#[derive(Debug, Clone)]
pub struct Telemetry {
    breaks: TypingStartDetector,
    next_id: u64,
    run: Option<Run>,
}

impl Telemetry {
    /// A state that treats `now` as the last key, with `idle_secs` as the idle threshold (the
    /// reminder's `idle_secs`).
    pub fn new(idle_secs: u64, now: u64) -> Self {
        Self {
            breaks: TypingStartDetector::new(BREAK_PAUSE_MS, idle_secs * 1000, now),
            next_id: 1,
            run: None,
        }
    }

    /// Feeds a key press. Returns the typing start when it is the first letter after a break.
    pub fn key(&mut self, key: Key, now: u64) -> Option<Event> {
        let press = match key {
            Key::Letter => Press::Typing,
            Key::Ctrl => Press::Modifier,
            Key::Backspace | Key::Esc | Key::Other => Press::Other,
        };
        let found = self.breaks.key(press, now);
        if key == Key::Ctrl {
            return None;
        }
        // A run ends after a pause, even if a key follows.
        let run_open = self
            .run
            .as_ref()
            .is_some_and(|run| now.saturating_sub(run.last_key_at) <= ERROR_WINDOW_MS);
        if !run_open {
            self.run = None;
        }
        match key {
            Key::Letter => {
                let event = found.map(|found| {
                    let typing_start = TypingStart {
                        id: self.next_id,
                        class: found.class,
                        gap_ms: found.gap_ms,
                        focus_changed: found.focus_changed,
                        idle: found.idle,
                    };
                    self.next_id += 1;
                    self.run = Some(Run {
                        typing_start,
                        letters: 0,
                        last_key_at: now,
                        last: Key::Letter,
                    });
                    Event::TypingStart(typing_start)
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
        self.breaks.mouse(now);
    }

    /// Feeds a click, which ends the run and makes the next letter a typing start.
    pub fn click(&mut self, now: u64) {
        self.breaks.click(now);
        self.run = None;
    }

    /// Feeds a focus change: another window came to the front (`window_changed`) or the focus moved
    /// inside the window. It ends the run and makes the next letter a typing start.
    pub fn focus(&mut self, window_changed: bool, now: u64) {
        self.breaks.focus(window_changed, now);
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
            typing_start: run.typing_start,
        }))
    }
}

/// Where an event happened: the foreground program and the input state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Context {
    /// The file name of the foreground program, such as `chrome.exe`.
    pub exe: String,
    pub snapshot: Snapshot,
}

/// Keeps the context of the last typing start, which the error that may follow it gets.
#[derive(Debug, Default)]
pub struct TypingStartContext(Option<(u64, Context)>);

impl TypingStartContext {
    /// The context of `event`. `read` gives the context as it is now.
    pub fn of(&mut self, event: &Event, read: impl FnOnce() -> Context) -> Context {
        match event {
            Event::TypingStart(typing_start) => {
                let context = read();
                self.0 = Some((typing_start.id, context.clone()));
                context
            }
            Event::Error(error) => match self.0.take() {
                Some((id, context)) if id == error.typing_start.id => context,
                _ => read(),
            },
        }
    }
}

/// The log line of an event, without the timestamp. It holds counts, lengths and names only.
pub fn line(event: &Event, context: &Context) -> String {
    let typing_start_fields = |o: &TypingStart| {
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
        Event::TypingStart(typing_start) => {
            format!("typing_start {}", typing_start_fields(typing_start))
        }
        Event::Error(error) => format!(
            "error kind={} letters={} {}",
            error.kind.name(),
            error.letters,
            typing_start_fields(&error.typing_start)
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

/// The log line of a time the main thread was stuck and the event tap was off (macOS): how long it
/// was stuck, how many held keys were posted, and whether it was waiting for Accessibility when
/// the watchdog noticed.
pub fn stall_line(busy_ms: u64, held: usize, accessibility: bool) -> String {
    let during = if accessibility {
        "accessibility"
    } else {
        "other"
    };
    format!("stall busy_ms={busy_ms} held={held} during={during}")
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

    /// Types `n` letters 100 ms apart from `start`, and returns the typing start if one came.
    fn letters(t: &mut Telemetry, n: u64, start: u64) -> Option<TypingStart> {
        let mut typing_start = None;
        for i in 0..n {
            if let Some(Event::TypingStart(o)) = t.key(Key::Letter, start + i * 100) {
                typing_start = Some(o);
            }
        }
        typing_start
    }

    fn class(typing_start: Option<TypingStart>) -> Option<Class> {
        typing_start.map(|o| o.class)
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
    fn only_the_first_letter_after_a_break_is_a_typing_start() {
        let mut t = telemetry();
        let typing_start = letters(&mut t, 5, 4 * S).unwrap();
        assert_eq!(typing_start.class, Class::AfterPauseSameWindow);
        assert_eq!(typing_start.gap_ms, 4 * S);
        // Steady typing across words makes no new typing start.
        t.key(Key::Other, 4500);
        assert_eq!(letters(&mut t, 5, 5 * S), None);
        // Nor does a pause just under the threshold.
        assert_eq!(letters(&mut t, 1, 5400 + BREAK_PAUSE_MS - 1), None);
    }

    #[test]
    fn typing_starts_are_classed_by_precedence() {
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
        let typing_start = letters(&mut t, 1, 13100).unwrap();
        assert_eq!(typing_start.class, Class::AfterWindowSwitch);
        assert!(typing_start.focus_changed);
        // Idling beats everything, but mouse movement keeps the computer from idling.
        t.focus(true, 400 * S);
        let typing_start = letters(&mut t, 1, 401 * S).unwrap();
        assert_eq!(typing_start.class, Class::AfterIdle);
        assert!(typing_start.idle);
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
    fn a_retype_with_letters_is_an_error_and_carries_its_typing_start() {
        let mut t = telemetry();
        let typing_start = letters(&mut t, 5, 10 * S).unwrap();
        t.key(Key::Ctrl, 10600);
        t.key(Key::Ctrl, 10650);
        match t.double_tap(true, 10800) {
            Some(Event::Error(e)) => {
                assert_eq!(e.kind, ErrorKind::Retype);
                assert_eq!(e.letters, 5);
                assert_eq!(e.typing_start, typing_start);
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
        let typing_start = TypingStart {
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
            line(&Event::TypingStart(typing_start), &context),
            "typing_start id=7 class=after_window_switch gap_ms=4200 focus_changed=1 idle=0 \
             exe=Code_Helper.exe ime=pinyin mode=zh"
        );
        let error = ModeError {
            kind: ErrorKind::BackspaceToggle,
            letters: 5,
            typing_start,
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
