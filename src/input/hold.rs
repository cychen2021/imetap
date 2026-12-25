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

    /// Whether a captured event that was not taken yet matches `test`.
    pub fn has_captured(&self, test: impl FnMut(&K) -> bool) -> bool {
        self.queue.iter().any(test)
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
    fn capturing_goes_on_until_stopped() {
        let mut hold = KeyHold::default();
        hold.begin(Reason::Tap);
        hold.capture(key(0x41, false));
        assert_eq!(hold.take().len(), 1);
        assert!(hold.capture(key(0x42, false)));
        assert_eq!(hold.take().len(), 1);
        hold.stop();
        assert!(!hold.is_active());
        assert!(!hold.capture(key(0x43, false)));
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
    fn beginning_twice_keeps_the_queue() {
        let mut hold = KeyHold::default();
        hold.begin(Reason::Tap);
        hold.capture(key(0x41, false));
        hold.begin(Reason::Tap);
        assert_eq!(hold.take().len(), 1);
    }
}
