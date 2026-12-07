//! Switches the main event tap off while the main thread is stuck.
//!
//! The main tap swallows keys, so the system holds every key and click until its callback, on the
//! main thread, returns. The main thread also asks Accessibility, the input sources and Mingkuai,
//! and can be stuck for a while when an app hangs. Then the whole system would wait with it. An
//! observer of the main run loop marks each step of its turns, and a thread of its own checks the
//! marks. When the main thread has been busy in one step for longer than `STALL_MS`, the thread
//! switches the tap off, so that keys and clicks go straight to the apps, and switches it on again
//! once the main thread moves on. While the tap is off, hotkeys, Ctrl taps and held keys do not
//! work.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use super::ffi::{self, EventTap};
use super::hooks;
use crate::debug;

/// How long the main thread may be busy in one step before the tap goes off.
const STALL_MS: u64 = 250;
/// How often the watchdog checks the main thread.
const CHECK_EVERY: Duration = Duration::from_millis(50);

/// The start of the watchdog's clock.
static EPOCH: OnceLock<Instant> = OnceLock::new();
/// When the main thread last marked a step, in milliseconds since `EPOCH`.
static LAST_STEP_MS: AtomicU64 = AtomicU64::new(0);
/// The main run loop sleeps, which is no stall.
static SLEEPING: AtomicBool = AtomicBool::new(false);
/// The watchdog switched the tap off.
static TAP_OFF: AtomicBool = AtomicBool::new(false);

/// Watches the main thread and switches `tap` off while the main thread is stuck. Called once, on
/// the main thread, after the tap is attached.
pub fn start(tap: EventTap) {
    if EPOCH.set(Instant::now()).is_err() {
        return;
    }
    ffi::observe_main_run_loop(main_step);
    thread::Builder::new()
        .name("tap watchdog".to_string())
        .spawn(move || watch(tap))
        .expect("cannot start a thread");
}

/// Whether the watchdog has switched the tap off, so it must stay off until the watchdog switches
/// it on again.
pub fn tap_off() -> bool {
    TAP_OFF.load(Ordering::Relaxed)
}

fn now_ms() -> u64 {
    EPOCH
        .get()
        .map_or(0, |epoch| epoch.elapsed().as_millis() as u64)
}

/// Marks a step of the main run loop. `sleeping` is true when the run loop is about to sleep.
fn main_step(sleeping: bool) {
    LAST_STEP_MS.store(now_ms(), Ordering::Relaxed);
    SLEEPING.store(sleeping, Ordering::Relaxed);
}

/// Checks the main thread every `CHECK_EVERY`, for the whole program.
fn watch(tap: EventTap) {
    let mut off_since = 0;
    loop {
        thread::sleep(CHECK_EVERY);
        let now = now_ms();
        let busy_ms = now.saturating_sub(LAST_STEP_MS.load(Ordering::Relaxed));
        let stuck = !SLEEPING.load(Ordering::Relaxed) && busy_ms > STALL_MS;
        if stuck && !TAP_OFF.load(Ordering::Relaxed) {
            TAP_OFF.store(true, Ordering::Relaxed);
            // Keys held for a restore go first, before the keys that pass the tap from now on.
            let (pid, keys) = hooks::take_held();
            hooks::post_held(pid, &keys);
            tap.disable();
            off_since = now;
            debug::log(|| {
                format!(
                    "watchdog: main thread busy for {busy_ms} ms, posted {} held keys, tap off",
                    keys.len()
                )
            });
        } else if !stuck && TAP_OFF.load(Ordering::Relaxed) {
            TAP_OFF.store(false, Ordering::Relaxed);
            tap.enable();
            let off_ms = now.saturating_sub(off_since);
            debug::log(|| format!("watchdog: main thread back, tap on after {off_ms} ms"));
        }
    }
}
