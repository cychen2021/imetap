//! The switcher thread: makes the switches of the user and sends keys, in order, off the worker. A
//! switch hands the worker a `Job::Switched` to read the state it ended in.

use std::cell::RefCell;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use super::app::{WM_DRAIN, WM_REPLAYED};
use super::worker::Job;
use super::{Engine, ime, ime_hotkey, init_com};
use crate::debug;
use crate::input::hold::{HeldKey, TAP_HOLD_MS};
use crate::input::retype::Letters;
use crate::state::Ime;
use crate::telemetry::{self, Context, Event, TypingStartContext};

/// How long the switcher waits after a toggle before releasing the held-back keys, for the input
/// method to apply it.
const APPLY: Duration = Duration::from_millis(50);
/// A toggle or retype that waited longer than this since its hold started is dropped. The hold has
/// given the keys typed after it back by then, in the old mode, and a toggle that came later would
/// flip the mode under them. A switch by hotkey holds no keys and is never dropped.
const STALE: Duration = Duration::from_millis(TAP_HOLD_MS as u64);

/// Held while the input method or its mode is changed: by a switch of the user on the switcher,
/// and by a restore or the startup state on the worker.
pub static SWITCHING: Mutex<()> = Mutex::new(());

/// How many switches of the user the switcher has made, counted under `SWITCHING`. Each
/// `Job::Switched` carries its number. A restore while the worker has not yet taken the
/// `Job::Switched` of the last switch would undo that switch.
pub static SWITCHES: AtomicU64 = AtomicU64::new(0);

/// A switch of the user.
pub enum Switch {
    /// Switch to an input method (a hotkey).
    Set(Ime),
    /// Toggle Chinese/English (a double tap).
    Toggle,
    /// Toggle and type the letters of the run again in the new mode.
    Retype {
        letters: Box<Letters>,
        /// The foreground window when the double tap was handled, where the letters were typed.
        window: isize,
    },
}

/// Work for the switcher thread, which changes the input method for the user and sends keys. It
/// never waits for a reading of the worker, so a hung app that holds a reading cannot hold a
/// switch, or the keys that a double tap holds back. A switch can still wait for a restore, since
/// both change the input method under `SWITCHING`.
pub enum Action {
    /// A switch, and when it was asked for.
    Switch(Switch, Instant),
    /// Replay keys that were held back.
    Replay(Vec<HeldKey>),
    /// Add the context to a telemetry event and append its line to the log. The event and the
    /// foreground window when it happened. It runs here, so that the mode it reads is the one
    /// before any toggle that followed the event.
    Telemetry(Event, isize),
}

thread_local! {
    /// The way to the switcher, on the message thread.
    static ACTIONS: RefCell<Option<Sender<Action>>> = const { RefCell::new(None) };
}

/// Hands the switcher an action. Does nothing before it has started. Called on the message thread.
pub fn send(action: Action) {
    ACTIONS.with(|a| {
        if let Some(actions) = a.borrow().as_ref() {
            let _ = actions.send(action);
        }
    });
}

/// Takes the switches of the user and the keys to send, in order, off the worker. A switch hands
/// the worker a `Job::Switched` to read the state it ended in.
pub fn spawn(jobs: Sender<Job>, main: isize) {
    let (actions, rx) = channel::<Action>();
    ACTIONS.with(|a| *a.borrow_mut() = Some(actions));
    thread::spawn(move || {
        init_com();
        let engine = Engine::new();
        // The context of the last typing start, for the error that may follow it.
        let mut last_typing_start = TypingStartContext::default();
        let post = |message: u32| {
            // SAFETY: posting to the main window handle, which outlives the switcher.
            unsafe { PostMessageW(Some(HWND(main as *mut _)), message, WPARAM(0), LPARAM(0)).ok() };
        };
        for action in rx {
            let (switch, at) = match action {
                Action::Switch(switch, at) => (switch, at),
                Action::Replay(keys) => {
                    let sent = debug::timed(&format!("action replay {} keys", keys.len()), || {
                        ime_hotkey::replay(&keys)
                    });
                    if let Err(e) = sent {
                        eprintln!("imetap: {e:#}");
                    }
                    post(WM_REPLAYED);
                    continue;
                }
                Action::Telemetry(event, window) => {
                    debug::timed("action telemetry", || {
                        log_telemetry(&engine, &mut last_typing_start, event, window)
                    });
                    continue;
                }
            };
            let label = match &switch {
                Switch::Set(ime) => format!("set {ime:?}"),
                Switch::Toggle => "toggle".to_string(),
                // Only the length: the letters are private.
                Switch::Retype { letters, .. } => format!("retype {} letters", letters.len()),
            };
            let toggled = !matches!(switch, Switch::Set(_));
            let step = format!("action {label}");
            let switching = SWITCHING.lock().unwrap_or_else(|e| e.into_inner());
            let waited = at.elapsed();
            // A hotkey holds no keys, so however late, it still does what the user asked for.
            if toggled && waited > STALE {
                // The hold has given the keys back already, so there is nothing to drain. A drain
                // now could let go of the keys that a later double tap holds.
                drop(switching);
                debug::log(|| format!("{step} dropped: it waited {} ms", waited.as_millis()));
                continue;
            }
            let before = engine.foreground();
            let result = debug::timed(&step, || match switch {
                Switch::Set(ime) => engine.set_and_wait(ime),
                Switch::Toggle => engine.toggle(),
                Switch::Retype { letters, window } => engine.retype(&letters, window),
            });
            let number = SWITCHES.fetch_add(1, Ordering::SeqCst) + 1;
            if toggled {
                // The toggle and any retyped letters are in. Let the input method apply it, then
                // release the held-back keys.
                thread::sleep(APPLY);
                post(WM_DRAIN);
            }
            drop(switching);
            let _ = jobs.send(Job::Switched {
                label,
                before,
                error: result.err().map(|e| format!("{e:#}")),
                settle: toggled,
                number,
            });
        }
    });
}

/// Appends the line of a telemetry event. A typing start gets the context read now, and an error
/// the context of its typing start.
fn log_telemetry(
    engine: &Engine,
    last_typing_start: &mut TypingStartContext,
    event: Event,
    window: isize,
) {
    // The mode is read now. That is still before any toggle that followed the event, since the
    // switcher takes its actions in order.
    let read = || Context {
        exe: ime::window_exe(window),
        snapshot: engine.snapshot(),
    };
    let context = last_typing_start.of(&event, read);
    if let Err(e) = telemetry::file::append(&telemetry::line(&event, &context)) {
        eprintln!("imetap: {e:#}");
    }
}
