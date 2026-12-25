//! The worker thread: reads the state, restores `[ime_state]`, finds the caret and asks about the
//! focus, which can wait for a hung app. It hands the results back to the message thread.

use std::collections::VecDeque;
use std::process;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use super::app::{WM_LOCATED, WM_OUTCOME, WM_RESTORED};
use super::caret::TagPlace;
use super::hooks::RESTORE_HINT;
use super::switcher::{SWITCHES, SWITCHING};
use super::{Engine, SETTLE, ime, init_com, uia};
use crate::debug;
use crate::ime_state::{FocusKey, ImeState, Plan, Settings, Target, restore_error};
use crate::state::{Ime, Snapshot};

/// How often, and how far apart, the startup state is tried, since at login the taskbar or an
/// input method's server may not be up yet.
const STARTUP_ATTEMPTS: u32 = 10;
const STARTUP_RETRY: Duration = Duration::from_secs(1);

/// Work for the worker thread.
pub enum Job {
    /// The switcher made a switch of the user. Read the state and show it.
    Switched {
        /// What it was, for the debug log.
        label: String,
        /// The window in front before the switch, which the switch belongs to.
        before: isize,
        error: Option<String>,
        /// Wait for the input method to apply it before reading. A switch of input method has
        /// waited for itself.
        settle: bool,
        /// Its number in `SWITCHES`.
        number: u64,
    },
    /// Just read the state.
    Probe,
    /// Read the state and whether focus is in a text field.
    Check,
    /// Read the state and always show it.
    Show,
    /// Read the state for the reminder, which shows it.
    Remind,
    /// Read the state for a typing key, a typing start when `typing_start`.
    Typed { typing_start: bool },
    /// The mode of Mingkuai changed inside Mingkuai. Read the state and show it if Mingkuai is the
    /// active input method.
    MingkuaiMode,
    /// Find the caret, for a showing of the tag (`hud.position = "caret"`). The snapshot to show,
    /// and the foreground window it was read for.
    Locate(Snapshot, isize),
    /// Set `ime_state.startup` in the window in front when imetapd started (0 until the first
    /// attempt reads it), for the `attempt`th time.
    Startup {
        target: Target,
        attempt: u32,
        window: isize,
    },
}

/// The answer to [`Job::Locate`]: the snapshot to show, and where the tag goes, or `None` to show
/// the box instead.
pub struct Located {
    pub snapshot: Snapshot,
    pub place: Option<TagPlace>,
}

pub struct Outcome {
    pub snapshot: Snapshot,
    /// The user asked to see the state (a hotkey, a tap, the reminder).
    pub force: bool,
    /// Mingkuai reported a new mode.
    pub mingkuai_mode: bool,
    /// The reminder is due.
    pub reminder: bool,
    /// A typing key, and whether it is a typing start.
    pub typed: Option<bool>,
    /// The foreground window when the state was read.
    pub window: isize,
    /// Whether focus is in a text field. `true` when it was not asked for or cannot be told.
    pub text_focus: bool,
    pub error: Option<String>,
}

pub fn spawn(
    rx: Receiver<Job>,
    jobs: Sender<Job>,
    outcomes: Arc<Mutex<VecDeque<Outcome>>>,
    located: Arc<Mutex<VecDeque<Located>>>,
    main: isize,
    settings: Settings,
    wezterm_caret: bool,
) {
    thread::spawn(move || {
        init_com();
        let engine = Engine::new();
        // `None` when imetap never acts on a focus change.
        let mut ime_state = settings
            .follows_focus()
            .then(|| ImeState::new(settings.clone()));
        // The number of the last switch of the user whose `Job::Switched` this worker took.
        let mut seen_switches = 0;
        let post = |message: u32| {
            // SAFETY: posting to the main window handle, which outlives the worker.
            unsafe { PostMessageW(Some(HWND(main as *mut _)), message, WPARAM(0), LPARAM(0)).ok() };
        };
        for job in rx {
            let label = match &job {
                Job::Switched { label, .. } => label.clone(),
                Job::Show => "show".to_string(),
                Job::Remind => "remind".to_string(),
                Job::Typed { typing_start } => format!("typed typing_start={typing_start}"),
                Job::MingkuaiMode => "mingkuai mode".to_string(),
                Job::Probe => "probe".to_string(),
                Job::Check => "check".to_string(),
                Job::Locate(..) => "locate".to_string(),
                Job::Startup {
                    target, attempt, ..
                } => format!("startup {target:?} #{attempt}"),
            };
            let job_step = format!("job {label}");
            let step = |name: &str| format!("{job_step} / {name}");
            // The state after it is the user's choice in that window.
            let user_switch = matches!(job, Job::Switched { .. } | Job::MingkuaiMode);
            // The window in front before the action, which a switch of the user belongs to.
            let before = match job {
                Job::Switched { before, .. } => before,
                _ => engine.foreground(),
            };
            // The target, the attempt and the window that startup acts on.
            let mut startup = match job {
                Job::Startup {
                    target,
                    attempt,
                    window,
                } => Some((target, attempt, if window == 0 { before } else { window })),
                _ => None,
            };
            let check = matches!(job, Job::Check);
            let mingkuai_mode = matches!(job, Job::MingkuaiMode);
            let reminder = matches!(job, Job::Remind);
            let typed = match job {
                Job::Typed { typing_start } => Some(typing_start),
                _ => None,
            };
            let mut settle = false;
            let (mut error, mut force) = match job {
                Job::Switched {
                    error,
                    settle: wait,
                    number,
                    ..
                } => {
                    settle = wait;
                    seen_switches = number;
                    (error, true)
                }
                Job::Startup { target, .. } => {
                    // Startup acts on the window in front when imetapd started, never on one
                    // the user moved to while it was retrying.
                    if startup.is_some_and(|(_, _, window)| window == before) {
                        let applied = debug::timed(&step("apply"), || {
                            let _switching = SWITCHING.lock().unwrap_or_else(|e| e.into_inner());
                            // A switch of the user since imetapd started wins over the startup
                            // state.
                            (SWITCHES.load(Ordering::SeqCst) == 0).then(|| engine.apply(target))
                        });
                        match applied {
                            Some(applied) => (applied.err().map(|e| format!("{e:#}")), false),
                            None => {
                                debug::log(|| "startup dropped: the user switched".to_string());
                                // Not retried.
                                startup = None;
                                (None, false)
                            }
                        }
                    } else {
                        debug::log(|| "startup dropped: another window is in front".to_string());
                        (None, false)
                    }
                }
                Job::Show => (None, true),
                Job::Probe | Job::Check | Job::MingkuaiMode | Job::Remind | Job::Typed { .. } => {
                    (None, false)
                }
                Job::Locate(snapshot, window) => {
                    // The focus moved on since the state was read, so this showing is stale. The
                    // window now in front gets a reading of its own.
                    if engine.foreground() != window {
                        debug::log(|| "caret skipped: the foreground window changed".to_string());
                        continue;
                    }
                    let mut tried = Vec::new();
                    let place = debug::timed(&step("caret"), || {
                        engine.locate_caret(
                            snapshot.ime == Ime::Mingkuai,
                            wezterm_caret,
                            &mut tried,
                        )
                    });
                    if engine.foreground() != window {
                        debug::log(|| "caret skipped: the foreground window changed".to_string());
                        continue;
                    }
                    debug::log(|| {
                        format!(
                            "caret window={} source={} tried=[{}] place={place:?}",
                            uia::foreground_class(),
                            place.map_or("fallback", |p| p.source),
                            tried.join(" ")
                        )
                    });
                    located
                        .lock()
                        .unwrap()
                        .push_back(Located { snapshot, place });
                    post(WM_LOCATED);
                    continue;
                }
            };
            if settle {
                // Let the input method apply the change before reading it back.
                thread::sleep(SETTLE);
            }
            if let Some((target, attempt, window)) = startup
                && let Some(e) = &error
            {
                debug::log(|| format!("startup {target:?} attempt {attempt}: {e}"));
                if attempt < STARTUP_ATTEMPTS {
                    let jobs = jobs.clone();
                    thread::spawn(move || {
                        thread::sleep(STARTUP_RETRY);
                        let attempt = attempt + 1;
                        let _ = jobs.send(Job::Startup {
                            target,
                            attempt,
                            window,
                        });
                    });
                    error = None;
                } else {
                    // Show the state it ended in.
                    force = true;
                }
            }
            let window = engine.foreground();
            let mut snapshot = debug::timed(&step("snapshot"), || engine.snapshot());
            if let Some(state) = ime_state.as_mut() {
                // A switch belongs to the window it was made in. When focus moved during it,
                // `follow_focus` finds that window no longer in front and records nothing.
                let read_in = if user_switch { before } else { window };
                if let Some(restore) = debug::timed(&step("follow focus"), || {
                    follow_focus(
                        &engine,
                        state,
                        read_in,
                        snapshot,
                        user_switch,
                        seen_switches,
                    )
                }) {
                    snapshot = restore.snapshot;
                    if let Some(e) = restore.error {
                        force = true;
                        error = Some(e);
                    }
                }
                *RESTORE_HINT.lock().unwrap() = Some(state.hold_hint());
                // SAFETY: posting to the main window handle, which outlives the worker.
                unsafe {
                    PostMessageW(
                        Some(HWND(main as *mut _)),
                        WM_RESTORED,
                        WPARAM(read_in as usize),
                        LPARAM(0),
                    )
                    .ok()
                };
            }
            let (text_focus, focus) = if check {
                debug::timed(&step("text field"), || engine.focus_in_text_field())
            } else {
                (true, None)
            };
            if force || mingkuai_mode || reminder || typed.is_some() {
                debug::log(|| {
                    format!(
                        "job {label} window={} exe={} error={error:?} snapshot={snapshot:?}",
                        uia::foreground_class(),
                        ime::window_exe(window)
                    )
                });
            }
            if check {
                debug::log(|| {
                    format!(
                        "check window={} exe={} snapshot={snapshot:?} text_focus={text_focus} focus={focus:?}",
                        uia::foreground_class(),
                        ime::window_exe(window)
                    )
                });
            }
            let outcome = Outcome {
                snapshot,
                force,
                mingkuai_mode,
                reminder,
                typed,
                window,
                text_focus,
                error,
            };
            outcomes.lock().unwrap().push_back(outcome);
            post(WM_OUTCOME);
        }
    });
}

/// What a restore on a focus change ended in.
struct Restore {
    snapshot: Snapshot,
    /// Why the state is not the target, to show the HUD and log it.
    error: Option<String>,
}

/// Hands a reading of the foreground window `window` to `[ime_state]`, and restores the state it
/// plans. `user_switch` marks the reading after a switch of the user, which is recorded, never
/// restored over. `seen_switches` is the number of the last switch whose `Job::Switched` the
/// worker took: a restore is skipped while a later switch waits to be recorded, since the plan was
/// made from a reading that may come before it. Returns what a restore ended in, `None` when there
/// was none.
fn follow_focus(
    engine: &Engine,
    state: &mut ImeState,
    window: isize,
    snapshot: Snapshot,
    user_switch: bool,
    seen_switches: u64,
) -> Option<Restore> {
    let pid = ime::window_pid(window);
    // A reading belongs to the window only if focus stayed there while it was taken. imetap's own
    // windows (the tray menu) keep no state.
    if pid == 0 || pid == process::id() || engine.foreground() != window {
        return None;
    }
    let key = FocusKey {
        pid,
        window: window as u64,
        exe: ime::window_exe(window),
        bundle: None,
    };
    if user_switch {
        state.switched(&key, snapshot);
        return None;
    }
    state.prune(|pid, window| match window {
        None => ime::process_alive(pid),
        Some(w) => ime::is_window(w as isize) && ime::window_pid(w as isize) == pid,
    });
    let Plan::Apply(target) = state.reading(&key, snapshot) else {
        return None;
    };
    let applied = {
        let _switching = SWITCHING.lock().unwrap_or_else(|e| e.into_inner());
        // The user switched, and the worker has not yet recorded it, so the plan would undo the
        // switch. Its `Job::Switched` records the state for this window.
        if SWITCHES.load(Ordering::SeqCst) != seen_switches {
            debug::log(|| format!("restore {target:?} skipped: the user switched"));
            return None;
        }
        engine.apply(target)
    };
    thread::sleep(SETTLE);
    let after = engine.snapshot();
    state.restored(after);
    // The focus moved on during the restore, so the window now in front gets a reading and a
    // restore of its own. Showing the state this one ended in would show a stale state there.
    let moved = engine.foreground() != window;
    let error = if moved {
        None
    } else {
        restore_error(target, &key.exe, applied, after)
    };
    debug::log(|| {
        format!(
            "restore {target:?} exe={} from={snapshot:?} to={after:?} moved={moved} error={error:?}",
            key.exe
        )
    });
    Some(Restore {
        snapshot: after,
        error,
    })
}
