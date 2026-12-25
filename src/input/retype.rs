//! The letters typed since the last break, so that a Ctrl double tap can retype them in the new
//! mode.
//!
//! A run of letters typed in the wrong mode is fixed after the fact: from Chinese to English the
//! caller cancels the composition and replays the letters, and from English to Chinese it erases
//! them and replays them. [`Retype`] tracks the run. It is fed by the keyboard hook, so it never
//! allocates, and it is pure, so it is tested without the OS.
//!
//! A break ends the run. Most breaks clear it: any key that is not a letter, Backspace or Ctrl, a
//! letter with Ctrl held, a click, a focus change and the toggle itself. Two breaks leave it
//! incomplete instead, until the next clearing break: a pause longer than the set pause
//! ([`DEFAULT_PAUSE_MS`] unless changed) and a letter beyond [`MAX_LETTERS`]. After them, the composition may hold more letters than the run, so cancelling
//! it and replaying the run would lose some. An incomplete run gives nothing to retype.
//!
//! The letters are private data. They never leave memory, are never logged (log the length only)
//! and are zeroed when dropped or cleared, as far as safe code can.

use std::hint::black_box;
use std::mem;

use super::tap::Tap;

/// The longest run that is retyped.
pub const MAX_LETTERS: usize = 32;
/// The default for a pause between two keys of a run that makes it incomplete, in milliseconds.
pub const DEFAULT_PAUSE_MS: u64 = 500;

/// One letter key, as the platform code needs it to replay it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Letter {
    /// The virtual key code.
    pub vk: u32,
    /// The hardware scan code.
    pub scan: u32,
}

/// A key press, sorted by what it means to the run. Releases are not fed, except those of the
/// modifiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Typed {
    /// A letter A to Z.
    Letter(Letter),
    Backspace,
    /// Ctrl went down or up. Neutral, so that the double tap keeps the run.
    Ctrl {
        down: bool,
    },
    /// Shift, Alt or Win (Cmd, Option) went down or up. Going down is a break.
    Modifier {
        down: bool,
    },
    /// Anything else.
    Other,
}

/// A run of letters handed over for retyping. Zeroed when dropped.
#[derive(Debug, PartialEq, Eq)]
pub struct Letters {
    letters: [Letter; MAX_LETTERS],
    len: usize,
}

impl Letters {
    const EMPTY: Letters = Letters {
        letters: [Letter { vk: 0, scan: 0 }; MAX_LETTERS],
        len: 0,
    };

    /// The letters, in the order they were typed.
    pub fn as_slice(&self) -> &[Letter] {
        &self.letters[..self.len]
    }

    /// The number of letters.
    pub fn len(&self) -> usize {
        self.len
    }

    /// Whether there are no letters.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    fn wipe(&mut self) {
        self.letters = [Letter::default(); MAX_LETTERS];
        self.len = 0;
        // Keeps the zeroing from being optimised away.
        black_box(&mut self.letters);
    }
}

impl Default for Letters {
    fn default() -> Self {
        Self::EMPTY
    }
}

impl Drop for Letters {
    fn drop(&mut self) {
        self.wipe();
    }
}

/// The run being typed, and the one a double tap took.
#[derive(Debug)]
pub struct Retype {
    run: Letters,
    incomplete: bool,
    /// A pause between two keys of the run longer than this, in milliseconds, makes it incomplete.
    pause_ms: u64,
    ctrl_down: bool,
    /// Shift, Alt or Win is held, so a letter is a shortcut or a capital.
    modifier_down: bool,
    /// When the last letter or Backspace of the run was typed, or Ctrl was pressed after it.
    last_at: u64,
    /// The run taken by the second tap of a double tap, kept until the toggle.
    taken: Option<Letters>,
}

impl Default for Retype {
    fn default() -> Self {
        Self {
            run: Letters::default(),
            incomplete: false,
            pause_ms: DEFAULT_PAUSE_MS,
            ctrl_down: false,
            modifier_down: false,
            last_at: 0,
            taken: None,
        }
    }
}

impl Retype {
    /// Sets the pause that makes a run incomplete, in milliseconds.
    pub fn set_pause_ms(&mut self, ms: u64) {
        self.pause_ms = ms;
    }

    /// Feeds a key press, at `now` in milliseconds. Call it after [`tap`](Self::tap) for the same
    /// event, so that a key that resolves a pending double tap starts the next run.
    pub fn key(&mut self, typed: Typed, now: u64) {
        match typed {
            Typed::Ctrl { down } => {
                // A press of Ctrl counts as a key of the run, so that the time the double tap
                // itself takes is not one pause. Auto-repeats of a held Ctrl do not count.
                if down && !self.ctrl_down {
                    self.check_pause(now);
                    self.last_at = now;
                }
                self.ctrl_down = down;
            }
            Typed::Modifier { down } => {
                self.modifier_down = down;
                if down {
                    self.end_run();
                }
            }
            Typed::Other => self.end_run(),
            Typed::Letter(_) | Typed::Backspace if self.ctrl_down || self.modifier_down => {
                self.end_run()
            }
            Typed::Letter(letter) => {
                self.check_pause(now);
                if self.incomplete {
                    return;
                }
                if self.run.len == MAX_LETTERS {
                    self.mark_incomplete();
                    return;
                }
                self.run.letters[self.run.len] = letter;
                self.run.len += 1;
                self.last_at = now;
            }
            Typed::Backspace => {
                self.check_pause(now);
                self.run.len = self.run.len.saturating_sub(1);
                self.last_at = now;
            }
        }
    }

    /// A clearing break that is not a key: a click or a focus change. It also drops a run that a
    /// double tap took and that waits for its toggle, since the caret may have moved and the
    /// letters may no longer be before it.
    pub fn clear(&mut self) {
        self.end_run();
        self.taken = None;
    }

    fn end_run(&mut self) {
        self.run.wipe();
        self.incomplete = false;
    }

    /// Feeds what the tap detector reported for an event at `now`. The second tap of a double tap
    /// (whether it fires at once or waits for a third) takes the run, and a triple tap drops it.
    pub fn tap(&mut self, tap: Tap, now: u64) {
        match tap {
            Tap::None => {}
            Tap::Pending => self.taken = Some(self.take(now)),
            Tap::Double => {
                if self.taken.is_none() {
                    self.taken = Some(self.take(now));
                }
            }
            Tap::Triple => self.taken = None,
        }
    }

    /// Whether a double tap took a run that is not empty and waits for its toggle.
    pub fn has_taken(&self) -> bool {
        self.taken.as_ref().is_some_and(|run| !run.is_empty())
    }

    /// The run to retype for the double tap that fired. Empty when there is none, so the caller
    /// just toggles.
    pub fn take_for_toggle(&mut self) -> Letters {
        self.taken.take().unwrap_or_default()
    }

    /// A line for the debug log about the run at `now`: its length, the time since its last key,
    /// the set pause and whether it is incomplete. Never the letters.
    pub fn describe(&self, now: u64) -> String {
        format!(
            "len={} since_last_ms={} pause_ms={} incomplete={} taken={:?}",
            self.run.len,
            now.saturating_sub(self.last_at),
            self.pause_ms,
            self.incomplete,
            self.taken.as_ref().map(Letters::len),
        )
    }

    /// Takes the run and starts a new one. Empty when it is incomplete or stale.
    fn take(&mut self, now: u64) -> Letters {
        self.check_pause(now);
        let run = if self.incomplete {
            Letters::default()
        } else {
            mem::take(&mut self.run)
        };
        self.end_run();
        run
    }

    fn check_pause(&mut self, now: u64) {
        if self.run.len > 0 && now.saturating_sub(self.last_at) > self.pause_ms {
            self.mark_incomplete();
        }
    }

    fn mark_incomplete(&mut self) {
        self.run.wipe();
        self.incomplete = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn letter(c: char) -> Typed {
        Typed::Letter(Letter {
            vk: c as u32,
            scan: 0,
        })
    }

    fn typed(r: &mut Retype, text: &str, start: u64) {
        for (i, c) in text.chars().enumerate() {
            r.key(letter(c), start + i as u64 * 100);
        }
    }

    fn word(letters: &Letters) -> String {
        letters
            .as_slice()
            .iter()
            .map(|l| char::from_u32(l.vk).unwrap())
            .collect()
    }

    /// A double tap at `at`, as the hook feeds it.
    fn double_tap(r: &mut Retype, at: u64) -> String {
        r.key(Typed::Ctrl { down: true }, at);
        r.key(Typed::Ctrl { down: false }, at + 50);
        r.key(Typed::Ctrl { down: true }, at + 150);
        r.tap(Tap::Double, at + 200);
        r.key(Typed::Ctrl { down: false }, at + 200);
        word(&r.take_for_toggle())
    }

    #[test]
    fn a_double_tap_takes_the_run_and_starts_a_new_one() {
        let mut r = Retype::default();
        typed(&mut r, "NIHAO", 0);
        assert_eq!(double_tap(&mut r, 600), "NIHAO");
        assert_eq!(double_tap(&mut r, 1200), "");
    }

    #[test]
    fn backspace_removes_the_last_letter() {
        let mut r = Retype::default();
        typed(&mut r, "NIX", 0);
        r.key(Typed::Backspace, 300);
        r.key(Typed::Backspace, 400);
        r.key(Typed::Backspace, 500);
        r.key(Typed::Backspace, 600);
        typed(&mut r, "HAO", 700);
        assert_eq!(double_tap(&mut r, 1100), "HAO");
    }

    #[test]
    fn breaks_clear_the_run() {
        let mut r = Retype::default();
        typed(&mut r, "NI", 0);
        r.key(Typed::Other, 200);
        typed(&mut r, "HAO", 300);
        assert_eq!(double_tap(&mut r, 700), "HAO");

        typed(&mut r, "NI", 2000);
        r.clear();
        assert_eq!(double_tap(&mut r, 2300), "");
    }

    #[test]
    fn a_letter_with_a_modifier_held_ends_the_run() {
        let mut r = Retype::default();
        typed(&mut r, "NI", 0);
        r.key(Typed::Ctrl { down: true }, 200);
        r.key(letter('C'), 250);
        r.key(Typed::Ctrl { down: false }, 300);
        assert_eq!(double_tap(&mut r, 400), "");

        // Win+V, or Shift and a capital, then letters again.
        r.key(Typed::Modifier { down: true }, 1000);
        r.key(letter('V'), 1050);
        r.key(Typed::Modifier { down: false }, 1100);
        assert_eq!(double_tap(&mut r, 1200), "");
        typed(&mut r, "HAO", 2000);
        assert_eq!(double_tap(&mut r, 2400), "HAO");
    }

    #[test]
    fn a_pause_leaves_the_run_incomplete_until_a_clearing_break() {
        let mut r = Retype::default();
        typed(&mut r, "NI", 0);
        typed(&mut r, "HAO", 100 + DEFAULT_PAUSE_MS + 1);
        assert_eq!(double_tap(&mut r, 4000), "");

        typed(&mut r, "NI", 5000);
        typed(&mut r, "HAO", 5100 + DEFAULT_PAUSE_MS + 1);
        r.key(Typed::Other, 9000);
        typed(&mut r, "MA", 9100);
        assert_eq!(double_tap(&mut r, 9400), "MA");
    }

    #[test]
    fn a_pause_before_the_double_tap_gives_nothing() {
        let mut r = Retype::default();
        typed(&mut r, "NIHAO", 0);
        assert_eq!(double_tap(&mut r, 400 + DEFAULT_PAUSE_MS + 1), "");

        // A slow double tap takes over the pause in all, but not between two of its keys.
        typed(&mut r, "NIHAO", 2000);
        r.key(Typed::Ctrl { down: true }, 2800);
        r.key(Typed::Ctrl { down: false }, 2900);
        r.key(Typed::Ctrl { down: true }, 3200);
        r.tap(Tap::Double, 3300);
        assert_eq!(word(&r.take_for_toggle()), "NIHAO");
    }

    #[test]
    fn the_pause_can_be_set() {
        let mut r = Retype::default();
        r.set_pause_ms(3000);
        typed(&mut r, "NIHAO", 0);
        assert_eq!(double_tap(&mut r, 2000), "NIHAO");
        typed(&mut r, "NIHAO", 10_000);
        assert_eq!(double_tap(&mut r, 14_000), "");
    }

    #[test]
    fn overflow_leaves_the_run_incomplete() {
        let mut r = Retype::default();
        let long: String = "A".repeat(MAX_LETTERS);
        typed(&mut r, &long, 0);
        assert_eq!(double_tap(&mut r, 3300).len(), MAX_LETTERS);
        typed(&mut r, &format!("{long}A"), 4000);
        assert_eq!(double_tap(&mut r, 7400), "");
    }

    #[test]
    fn a_pending_double_keeps_the_run_of_its_second_tap() {
        let mut r = Retype::default();
        typed(&mut r, "NIHAO", 0);
        r.tap(Tap::Pending, 700);
        // A letter typed during the wait resolves the double tap and starts the next run.
        r.tap(Tap::Double, 800);
        r.key(letter('X'), 800);
        assert_eq!(word(&r.take_for_toggle()), "NIHAO");
        assert_eq!(double_tap(&mut r, 1000), "X");
    }

    #[test]
    fn a_triple_tap_or_a_click_in_the_wait_drops_the_run() {
        let mut r = Retype::default();
        typed(&mut r, "NIHAO", 0);
        r.tap(Tap::Pending, 700);
        r.tap(Tap::Triple, 900);
        assert!(r.take_for_toggle().is_empty());

        typed(&mut r, "NIHAO", 2000);
        r.tap(Tap::Pending, 2700);
        r.tap(Tap::Double, 2800);
        r.clear();
        assert!(r.take_for_toggle().is_empty());
    }
}
