//! The one owner of the key hold: the keys typed while a double tap or a restore of the input
//! state is applied, its timer and its replays. The rules are [`TimedHold`]'s. Apart from
//! [`restore_given_up`], everything here runs on the message thread.

use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicIsize, Ordering};
use std::time::Instant;

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{KillTimer, SetTimer};

use super::app::{TIMER_HOLD, main_window};
use super::switcher::{self, Action};
use crate::debug;
use crate::hud::reminder::now_ms;
use crate::input::hold::{HeldKey, Step, TimedHold};

/// The window whose restore ran out of time after the user had started typing there, 0 for none.
/// The worker drops that restore, so that the input state does not change in the middle of a word.
static GIVEN_UP: AtomicIsize = AtomicIsize::new(0);

thread_local! {
    static HOLD: RefCell<TimedHold> = RefCell::new(TimedHold::default());
    /// Whether double taps hold keys (`tap.hold_input`).
    static TAPS_HOLD: Cell<bool> = const { Cell::new(false) };
    /// When the hold of the last double tap started, `None` when that tap held no keys.
    static TAP_AT: Cell<Option<Instant>> = const { Cell::new(None) };
}

/// Sets whether double taps hold keys.
pub fn set_taps_hold(on: bool) {
    TAPS_HOLD.set(on);
}

/// Starts holding back keys until the double tap has taken effect.
pub fn begin_tap() {
    if !TAPS_HOLD.get() {
        TAP_AT.set(None);
        return;
    }
    TAP_AT.set(Some(Instant::now()));
    arm(HOLD.with(|h| h.borrow_mut().begin_tap()));
}

/// When the hold of the last double tap started, or now when it held no keys. A toggle is timed
/// from here, since it must not run after the hold gave the keys back.
pub fn tap_started() -> Instant {
    TAP_AT.get().unwrap_or_else(Instant::now)
}

/// Starts holding back keys for a restore in `window`.
pub fn begin_restore(window: isize) {
    arm(HOLD.with(|h| h.borrow_mut().begin_restore(window)));
}

/// A new window has come to the front, so an earlier restore that was given up says nothing about
/// it. Returns whether a restore already holds the keys, which then wait for this window.
pub fn focus_moved(window: isize) -> bool {
    GIVEN_UP.store(0, Ordering::SeqCst);
    HOLD.with(|h| h.borrow_mut().move_restore(window))
}

/// Offers a key event: when the hold is active it is queued and must be swallowed (`true`).
pub fn capture(key: HeldKey) -> bool {
    HOLD.with(|h| h.borrow_mut().capture(key))
}

/// The double tap has been applied, or will not be.
pub fn release_tap() {
    act_on(HOLD.with(|h| h.borrow_mut().release_tap(now_ms())));
}

/// The state of `window` was read and restored.
pub fn restored(window: isize) {
    act_on(HOLD.with(|h| h.borrow_mut().restored(window, now_ms())));
}

/// The switcher has replayed held keys.
pub fn replayed() {
    act_on(HOLD.with(|h| h.borrow_mut().replayed(now_ms())));
}

/// The hold timer fired.
pub fn timed_out() {
    let (step, late) = HOLD.with(|h| h.borrow_mut().timed_out(now_ms(), |key| !key.up));
    if let Some(window) = late {
        debug::log(|| "hold: the restore is too late, dropping it".to_string());
        GIVEN_UP.store(window, Ordering::SeqCst);
    }
    act_on(step);
}

/// Whether the restore in `window` came too late. Asked by the worker.
pub fn restore_given_up(window: isize) -> bool {
    GIVEN_UP.load(Ordering::SeqCst) == window
}

fn act_on(step: Step<HeldKey>) {
    if !step.replay.is_empty() {
        switcher::send(Action::Replay(step.replay));
    }
    if step.gave_up {
        debug::log(|| "hold: gave up waiting for a replay".to_string());
    }
    if step.ended {
        // SAFETY: stops the timer of the main window. Fails harmlessly when it is not running.
        unsafe { KillTimer(Some(HWND(main_window() as *mut _)), TIMER_HOLD).ok() };
    }
}

/// (Re)arms the timer that ends a hold that was never drained.
fn arm(ms: u32) {
    // SAFETY: arms a timer of the main window, from its own thread.
    unsafe { SetTimer(Some(HWND(main_window() as *mut _)), TIMER_HOLD, ms, None) };
}
