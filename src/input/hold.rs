//! Holding back keystrokes while a Ctrl double tap or a restore of the input state is being applied.
//!
//! A double tap needs time to take effect: the tap detector waits for a possible third tap, and the
//! input method then needs a moment to switch. A restore on a focus change (`[ime_state]`) waits for
//! the state to be read and set. Keys typed in that time would reach the application in the old
//! mode. [`KeyHold`] captures them, so the caller can swallow them and replay them, in order, once
//! every reason to hold them is released. It is a plain queue and shared by the platform code.

use std::mem;

/// One keyboard event, as the Windows code needs it to replay it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HeldKey {
    /// The virtual key code.
    pub vk: u32,
    /// The hardware scan code.
    pub scan: u32,
    /// Whether it is an extended key (right Ctrl, arrows, ...).
    pub extended: bool,
    /// A release rather than a press.
    pub up: bool,
}

/// Why keys are held. Each reason is released on its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// A Ctrl double tap is being applied.
    Tap = 1,
    /// The input state is being restored on a focus change.
    Restore = 2,
}

/// Queue of keyboard events captured while active. `K` is the platform's own key event.
#[derive(Debug)]
pub struct KeyHold<K = HeldKey> {
    active: bool,
    /// The bits of the [`Reason`]s not released yet.
    reasons: u8,
    queue: Vec<K>,
}

impl<K> Default for KeyHold<K> {
    fn default() -> Self {
        Self {
            active: false,
            reasons: 0,
            queue: Vec::new(),
        }
    }
}

impl<K> KeyHold<K> {
    /// Starts capturing for `reason`. Does nothing more when already active.
    pub fn begin(&mut self, reason: Reason) {
        self.active = true;
        self.reasons |= reason as u8;
    }

    /// Releases one reason. The keys may be replayed once [`waits`](Self::waits) is false.
    pub fn release(&mut self, reason: Reason) {
        self.reasons &= !(reason as u8);
    }

    /// Releases every reason, when the hold has lasted too long.
    pub fn release_all(&mut self) {
        self.reasons = 0;
    }

    /// Whether a reason still holds the keys, so they must not be replayed yet.
    pub fn waits(&self) -> bool {
        self.reasons != 0
    }

    /// Whether events are being captured.
    pub fn is_active(&self) -> bool {
        self.active
    }

    /// Offers an event: when active it is queued and the caller must swallow it (`true`). Otherwise
    /// the caller lets it through.
    pub fn capture(&mut self, key: K) -> bool {
        if self.active {
            self.queue.push(key);
        }
        self.active
    }

    /// Takes the events captured so far, in order. Capturing goes on, so the caller replays them and
    /// then calls `take` again until it is empty, and only then [`stop`](Self::stop)s.
    pub fn take(&mut self) -> Vec<K> {
        mem::take(&mut self.queue)
    }

    /// Stops capturing. Events still queued are dropped, so take them first.
    pub fn stop(&mut self) {
        self.active = false;
        self.reasons = 0;
        self.queue.clear();
    }
}

/// The longest a Ctrl double tap holds the keys, in milliseconds. A retype reads the focus and the
/// mode first, so it takes longer than a plain toggle.
pub const TAP_HOLD_MS: u32 = 1500;
/// The longest a restore of the input state holds the keys, in milliseconds. It may wait for the
/// modifiers to be released and for Microsoft Pinyin to show its mode.
pub const RESTORE_HOLD_MS: u32 = 2500;
/// How long a hold waits for its keys to be replayed, in milliseconds. After this it ends anyway,
/// so that a stuck sender never swallows the keyboard.
pub const REPLAY_LIMIT_MS: u64 = 5000;

/// What the platform does after a change to a [`TimedHold`].
#[derive(Debug, PartialEq, Eq)]
pub struct Step<K> {
    /// The keys to replay now, in order. [`TimedHold::replayed`] tells when that is done.
    pub replay: Vec<K>,
    /// The hold has ended, so its timer can be stopped.
    pub ended: bool,
    /// It ended without waiting any longer for a replay.
    pub gave_up: bool,
}

impl<K> Default for Step<K> {
    fn default() -> Self {
        Self {
            replay: Vec::new(),
            ended: false,
            gave_up: false,
        }
    }
}

/// A [`KeyHold`] whose keys are replayed by another thread (Windows). It also keeps the window a
/// restore holds them for and the replays still to come, so that new keys never overtake replayed
/// ones. The platform arms a timer for the time each `begin` returns, and calls
/// [`timed_out`](Self::timed_out) when it fires.
#[derive(Debug)]
pub struct TimedHold<K = HeldKey> {
    keys: KeyHold<K>,
    /// The window whose restore holds the keys, 0 for none.
    restore_window: isize,
    /// The replays not done yet, and when the first of them was sent.
    replays: u32,
    replaying_since: u64,
}

impl<K> Default for TimedHold<K> {
    fn default() -> Self {
        Self {
            keys: KeyHold::default(),
            restore_window: 0,
            replays: 0,
            replaying_since: 0,
        }
    }
}

impl<K> TimedHold<K> {
    /// Starts capturing for a double tap. Returns how long the timer is to run.
    pub fn begin_tap(&mut self) -> u32 {
        self.keys.begin(Reason::Tap);
        TAP_HOLD_MS
    }

    /// Starts capturing for a restore in `window`. Returns how long the timer is to run.
    pub fn begin_restore(&mut self, window: isize) -> u32 {
        self.keys.begin(Reason::Restore);
        self.restore_window = window;
        RESTORE_HOLD_MS
    }

    /// When a restore already holds the keys, makes them wait for the one in `window` instead,
    /// since focus moved on before the last window was read. Returns whether one did.
    pub fn move_restore(&mut self, window: isize) -> bool {
        let holds = self.restore_window != 0;
        if holds {
            self.restore_window = window;
        }
        holds
    }

    /// Offers an event: when the hold is active it is queued and must be swallowed (`true`).
    pub fn capture(&mut self, key: K) -> bool {
        self.keys.capture(key)
    }

    /// The double tap has been applied, or will not be.
    pub fn release_tap(&mut self, now: u64) -> Step<K> {
        self.keys.release(Reason::Tap);
        self.step(now)
    }

    /// The state of `window` was read and restored. Only the reading of the window whose restore
    /// holds the keys releases them.
    pub fn restored(&mut self, window: isize, now: u64) -> Step<K> {
        if self.restore_window != window {
            return Step::default();
        }
        self.restore_window = 0;
        self.keys.release(Reason::Restore);
        self.step(now)
    }

    /// Keys of a [`Step`] were replayed.
    pub fn replayed(&mut self, now: u64) -> Step<K> {
        self.replays = self.replays.saturating_sub(1);
        self.step(now)
    }

    /// The timer fired, which releases every reason. Also returns the window of a restore that is
    /// now too late: the user has typed there (`is_press` matches a captured event), and those
    /// keys go out in the old state.
    pub fn timed_out(
        &mut self,
        now: u64,
        is_press: impl FnMut(&K) -> bool,
    ) -> (Step<K>, Option<isize>) {
        let restoring = mem::take(&mut self.restore_window);
        let late = (restoring != 0 && self.keys.queue.iter().any(is_press)).then_some(restoring);
        self.keys.release_all();
        (self.step(now), late)
    }

    /// Replays what was captured, or, when nothing is left and everything has been replayed, ends
    /// the hold. Waits while a reason still holds the keys. A replay that takes over
    /// [`REPLAY_LIMIT_MS`] is no longer waited for.
    fn step(&mut self, now: u64) -> Step<K> {
        if self.keys.waits() {
            return Step::default();
        }
        let replay = self.keys.take();
        let gave_up =
            self.replays > 0 && now.saturating_sub(self.replaying_since) > REPLAY_LIMIT_MS;
        let ended = gave_up || (replay.is_empty() && self.replays == 0);
        if !replay.is_empty() {
            if self.replays == 0 {
                self.replaying_since = now;
            }
            self.replays += 1;
        }
        if ended {
            self.keys.stop();
        }
        Step {
            replay,
            ended,
            gave_up,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(vk: u32, up: bool) -> HeldKey {
        HeldKey {
            vk,
            scan: 0,
            extended: false,
            up,
        }
    }

    #[test]
    fn events_are_queued_in_order_while_active() {
        let mut hold = KeyHold::default();
        hold.begin(Reason::Tap);
        assert!(hold.capture(key(0x41, false)));
        assert!(hold.capture(key(0x42, false)));
        assert!(hold.capture(key(0x41, true)));
        assert_eq!(
            hold.take(),
            [key(0x41, false), key(0x42, false), key(0x41, true)]
        );
        assert!(hold.take().is_empty());
    }

    #[test]
    fn the_keys_wait_until_every_reason_is_released() {
        let mut hold = KeyHold::default();
        hold.begin(Reason::Restore);
        hold.begin(Reason::Tap);
        hold.capture(key(0x41, false));
        hold.release(Reason::Tap);
        assert!(hold.waits());
        hold.release(Reason::Restore);
        assert!(!hold.waits());
        assert!(hold.is_active());
        assert_eq!(hold.take().len(), 1);
        hold.begin(Reason::Tap);
        hold.release_all();
        assert!(!hold.waits());
    }

    #[test]
    fn the_hold_lasts_until_its_keys_are_replayed_or_given_up() {
        let mut hold = TimedHold::default();
        hold.begin_tap();
        hold.capture(1);
        assert_eq!(hold.release_tap(0).replay, [1]);
        // Nothing new was typed, but the replay is still on its way, so keys are still captured.
        assert!(!hold.release_tap(100).ended);
        assert!(hold.capture(2));
        assert_eq!(hold.replayed(200).replay, [2]);
        assert!(hold.replayed(300).ended);
        assert!(!hold.capture(3));

        hold.begin_tap();
        hold.capture(4);
        hold.release_tap(1000);
        let step = hold.release_tap(1001 + REPLAY_LIMIT_MS);
        assert!(step.ended && step.gave_up);
    }

    #[test]
    fn a_timeout_names_the_restore_it_made_too_late() {
        let mut hold = TimedHold::default();
        hold.begin_restore(7);
        assert!(hold.move_restore(8));
        hold.capture(1);
        // The reading of the window left behind releases nothing.
        assert_eq!(hold.restored(7, 0), Step::default());
        let (step, late) = hold.timed_out(0, |_| true);
        assert_eq!((step.replay, late), (vec![1], Some(8)));
        assert!(!hold.move_restore(9));

        // With no key press caught, a late restore does no harm.
        let mut hold = TimedHold::default();
        hold.begin_restore(7);
        hold.capture(1);
        assert_eq!(hold.timed_out(0, |_| false).1, None);
    }
}
