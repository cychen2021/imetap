//! Switches the main event tap off while the main thread is stuck.
//!
//! The main tap swallows keys, so the system holds every key and click until its callback, on the
//! main thread, returns. The main thread also asks Accessibility, the input sources and Mingkuai,
//! and can be stuck for a while when an app hangs. Then the whole system would wait with it. An
//! observer of the main run loop marks each step of its turns, and a thread of its own checks the
//! marks. When the main thread has been busy in one step for longer than `STALL_MS`, the thread
//! switches the tap off, so that keys and clicks go straight to the apps, and switches it on again
//! once the main thread moves on. While the tap is off, hotkeys, Ctrl taps and held keys do not
//! work, but they would not work either while the main thread is stuck. The watchdog checks every
//! `CHECK_EVERY` only while the main run loop is awake. While it sleeps, which is most of the
//! time, the watchdog waits until the main run loop wakes up.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use super::ffi::{self, EventTap};
use super::hooks;
use crate::debug;
use crate::telemetry;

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
/// The lock and the signal that wake the watchdog when the main run loop wakes up.
static WAKE_LOCK: Mutex<()> = Mutex::new(());
static WAKE: Condvar = Condvar::new();
/// The watchdog switched the tap off.
static TAP_OFF: AtomicBool = AtomicBool::new(false);

/// Watches the main thread and switches `tap` off while the main thread is stuck. With
/// `log_stalls`, each time goes into the telemetry log. Called once, on the main thread, after the
/// tap is attached.
pub fn start(tap: EventTap, log_stalls: bool) {
    if EPOCH.set(Instant::now()).is_err() {
        return;
    }
    ffi::observe_main_run_loop(main_step);
    thread::Builder::new()
        .name("tap watchdog".to_string())
        .spawn(move || watch(tap, log_stalls))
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
    let was_sleeping = SLEEPING.swap(sleeping, Ordering::Relaxed);
    if was_sleeping && !sleeping {
        // Under the lock, so that the watchdog cannot miss the signal between its check of
        // `SLEEPING` and its wait.
        let _lock = WAKE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        WAKE.notify_one();
    }
}

/// Waits while the main run loop sleeps.
fn wait_while_sleeping() {
    let mut lock = WAKE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    while SLEEPING.load(Ordering::Relaxed) {
        lock = WAKE.wait(lock).unwrap_or_else(|e| e.into_inner());
    }
}

/// Checks the main thread every `CHECK_EVERY` while its run loop is awake, for the whole program.
fn watch(tap: EventTap, log_stalls: bool) {
    let mut off_since = 0;
    // How long the main thread had been busy when the tap went off, the number of held keys, and
    // whether it was waiting for Accessibility.
    let mut stall = (0, 0, false);
    loop {
        // With the tap off it checks on, so that it switches the tap on even when the main run
        // loop went back to sleep since the last check.
        if !TAP_OFF.load(Ordering::Relaxed) {
            wait_while_sleeping();
        }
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
            stall = (busy_ms, keys.len(), ffi::asking_accessibility());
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
            if log_stalls {
                let (busy_ms, held, accessibility) = stall;
                let line = telemetry::stall_line(busy_ms + off_ms, held, accessibility);
                // On the main thread, which writes all other lines.
                ffi::run_on_main(move || {
                    if let Err(e) = telemetry::file::append(&line) {
                        eprintln!("imetap: {e:#}");
                    }
                });
            }
        }
    }
}
