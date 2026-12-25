//! The resident tool: the main window, its message loop and the worker thread. The hooks, the
//! hotkeys and the tray icon are in `hooks`, `hotkeys` and `tray`.
//!
//! Everything runs on one message-loop thread, driven by events. Nothing polls. Work that can
//! block (UI Automation, the Doubao pipe, `SendInput`) goes to a worker thread, which reports back
//! with a posted message.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::process;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HINSTANCE, HWND, LPARAM, LRESULT, WPARAM,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{
    CreateMutexW, OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, FindWindowW, GetMessageW,
    GetWindowThreadProcessId, HICON, KillTimer, MSG, PostMessageW, PostQuitMessage,
    RegisterClassExW, RegisterWindowMessageW, SMTO_ABORTIFHUNG, SendMessageTimeoutW, SetTimer,
    TranslateMessage, WINDOW_EX_STYLE, WM_APP, WM_CLOSE, WM_DESTROY, WM_HOTKEY, WM_LBUTTONUP,
    WM_RBUTTONUP, WM_TIMER, WNDCLASSEXW, WS_OVERLAPPED,
};
use windows::core::{PCWSTR, w};

use super::caret::TagPlace;
use super::hooks::{
    self, FAST_READ, HOLD, HOLD_ENABLED, HOLD_TIMEOUT_MS, HUD_PENDING, Hooks, MAIN, REMIND_PENDING,
    REMINDER, RESTORE_GIVEN_UP, RESTORE_HINT, RESTORE_HOLD_WINDOW, RETYPE, RETYPE_ENABLED, TAP,
    TAP_ENABLED, TAP_HOLD_AT, TELEMETRY_EVENTS, WAIT_FOR_TEXT,
};
use super::hotkeys::{HOTKEY_IMES, register_hotkeys, unregister_hotkeys};
use super::hud::{Hud, Kind};
use super::{Engine, SETTLE, ime, ime_hotkey, init_com, mingkuai, tray, uia};
use crate::config::{self, Config, HudPosition};
use crate::daemon_path::spawn_replacement;
use crate::debug;
use crate::hud::reminder::{Reminder, now_ms};
use crate::ime_state::{FocusKey, ImeState, Plan, Platform, Scope, Settings, Target};
use crate::input::hold::HeldKey;
use crate::input::hold::Reason;
use crate::input::retype::Letters;
use crate::input::tap::{Tap, TapDetector};
use crate::protocol::mingkuai as mingkuai_wire;
use crate::state::{HudRule, Ime, Reading, Snapshot};
use crate::telemetry::{self, Context, Event};

pub const WM_TRAY: u32 = WM_APP + 1;
/// The worker finished a job and queued an outcome.
const WM_OUTCOME: u32 = WM_APP + 2;
/// Something happened that may have changed the input method (focus moved, IME notification).
pub const WM_PASSIVE: u32 = WM_APP + 3;
/// The Ctrl double-tap was recognised.
pub const WM_TAP: u32 = WM_APP + 4;
/// A Ctrl double-tap waits for a possible third tap.
pub const WM_TAP_PENDING: u32 = WM_APP + 6;
/// The Ctrl triple-tap was recognised.
pub const WM_TRIPLE_TAP: u32 = WM_APP + 7;
/// The reminder wants the HUD shown.
pub const WM_REMIND: u32 = WM_APP + 5;

/// From the switcher: the double tap has been applied, or dropped, so the keys it held back may be
/// replayed.
const WM_DRAIN: u32 = WM_APP + 8;
/// From the switcher: held-back keys were replayed, so the next ones may go.
const WM_REPLAYED: u32 = WM_APP + 13;
/// From the worker: the state of the foreground window `wparam` was read and restored if needed,
/// so the keys held back for it may be replayed.
const WM_RESTORED: u32 = WM_APP + 14;
/// From the Mingkuai watcher thread: the mode of Mingkuai changed.
const WM_MINGKUAI: u32 = WM_APP + 9;
/// From the hooks: telemetry events wait in `TELEMETRY_EVENTS`.
pub const WM_TELEMETRY: u32 = WM_APP + 10;
/// From the worker: where the tag goes for a showing, in `App::located`.
const WM_LOCATED: u32 = WM_APP + 11;
/// From the hooks: a typing key that may show the HUD, a typing onset (`hud.on_typing_start`) when
/// `wparam` is 1, or a key while a showing waits (`hud.wait_for_typing`).
pub const WM_TYPED: u32 = WM_APP + 12;

const TIMER_DEBOUNCE: usize = 1;
/// Ends the wait for a third Ctrl tap.
const TIMER_TRIPLE: usize = 2;
/// Ends a key hold that was never drained, so a failure cannot leave the keyboard dead.
pub const TIMER_HOLD: usize = 3;
/// How long focus and IME notifications are allowed to settle before the state is read.
const DEBOUNCE_MS: u32 = 250;
/// The same, when focus came to a window where the input state may be restored, while the keys
/// typed there are held.
const FAST_DEBOUNCE_MS: u32 = 50;
/// How often, and how far apart, the startup state is tried, since at login the taskbar or an
/// input method's server may not be up yet.
const STARTUP_ATTEMPTS: u32 = 10;
const STARTUP_RETRY: Duration = Duration::from_secs(1);
/// How long the switcher waits after a toggle before releasing the held-back keys, for the input
/// method to apply it.
const APPLY: Duration = Duration::from_millis(50);
/// A toggle or retype that waited longer than this since its hold started is dropped. The hold has
/// given the keys typed after it back by then, in the old mode, and a toggle that came later would
/// flip the mode under them. A switch by hotkey holds no keys and is never dropped.
const STALE: Duration = Duration::from_millis(HOLD_TIMEOUT_MS as u64);
/// How long a hold waits for the switcher to replay its keys. After this the hold ends anyway, so a
/// stuck switcher never swallows the keyboard.
const REPLAY_LIMIT: Duration = Duration::from_secs(5);

thread_local! {
    /// The number of replays sent to the switcher and not done yet, and when the oldest was sent.
    static REPLAYS: Cell<(u32, Option<Instant>)> = const { Cell::new((0, None)) };
}

/// Held while the input method or its mode is changed: by a switch of the user on the switcher,
/// and by a restore or the startup state on the worker.
static SWITCHING: Mutex<()> = Mutex::new(());

/// How many switches of the user the switcher has made, counted under `SWITCHING`. Each
/// `Job::Switched` carries its number. A restore while the worker has not yet taken the
/// `Job::Switched` of the last switch would undo that switch.
static SWITCHES: AtomicU64 = AtomicU64::new(0);

/// A switch of the user.
enum Switch {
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
/// never waits for a reading of the worker, so a hung app that holds the worker cannot hold a
/// switch, or the keys that a double tap holds back.
enum Action {
    /// A switch, and when it was asked for.
    Switch(Switch, Instant),
    /// Replay keys that were held back.
    Replay(Vec<HeldKey>),
    /// Add the context to a telemetry event and append its line to the log. The event and the
    /// foreground window when it happened. It runs here, so that the mode it reads is the one
    /// before any toggle that followed the event.
    Telemetry(Event, isize),
}

/// Work for the worker thread.
enum Job {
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
    /// Read the state for a typing key, a typing onset when `onset`.
    Typed { onset: bool },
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
struct Located {
    snapshot: Snapshot,
    place: Option<TagPlace>,
}

struct Outcome {
    snapshot: Snapshot,
    /// The user asked to see the state (a hotkey, a tap, the reminder).
    force: bool,
    /// Mingkuai reported a new mode.
    mingkuai_mode: bool,
    /// The reminder is due.
    reminder: bool,
    /// A typing key, and whether it is a typing onset.
    typed: Option<bool>,
    /// The foreground window when the state was read.
    window: isize,
    /// Whether focus is in a text field. `true` when it was not asked for or cannot be told.
    text_focus: bool,
    error: Option<String>,
}

struct App {
    config: Config,
    hud: Hud,
    /// The tag at the caret, for `hud.position = "caret"`.
    tag: Hud,
    jobs: Sender<Job>,
    actions: Sender<Action>,
    outcomes: Arc<Mutex<VecDeque<Outcome>>>,
    located: Arc<Mutex<VecDeque<Located>>>,
    /// When the HUD shows, with the last state read.
    rule: HudRule,
    tray_icon: Option<HICON>,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
    /// The id of the `TaskbarCreated` broadcast, sent when Explorer (re)starts its taskbar.
    static TASKBAR_CREATED: Cell<u32> = const { Cell::new(0) };
    /// The id of the message `status` sends to ask whether the debug log is on.
    static DEBUG_QUERY_MESSAGE: Cell<u32> = const { Cell::new(0) };
    /// The id of the message that `switch telemetry` sends to set or ask the telemetry switch.
    static TELEMETRY_MESSAGE: Cell<u32> = const { Cell::new(0) };
    /// The id of the message that `daemon reload` sends to make this process restart itself.
    static RELOAD_MESSAGE: Cell<u32> = const { Cell::new(0) };
}

/// Runs the tool until the user quits from the tray menu.
pub fn run(config: Config) -> Result<()> {
    init_com();
    // SAFETY: a named mutex whose handle lives as long as the process.
    let _single = unsafe {
        let mutex = CreateMutexW(None, true, w!("Local\\imetap-single-instance"))?;
        if GetLastError() == ERROR_ALREADY_EXISTS {
            bail!("imetap is already running");
        }
        mutex
    };

    let hud = Hud::new(Kind::Box)?;
    let tag = Hud::new(Kind::Tag)?;
    let rule = HudRule::new(config.hud.on_window_switch, config.hud.wait_for_typing);
    let instance: HINSTANCE = unsafe { GetModuleHandleW(None)? }.into();
    let hwnd = create_window(instance)?;
    MAIN.with(|m| m.set(hwnd.0 as isize));

    let (jobs, rx) = channel();
    let outcomes = Arc::new(Mutex::new(VecDeque::new()));
    let located = Arc::new(Mutex::new(VecDeque::new()));
    // Checked when the file was loaded.
    let settings = config.ime_state(Platform::CURRENT)?;
    if settings.scope == Scope::Global && ime::per_window_input() == Some(true) {
        let warning = "ime_state.scope = \"global\" overrides the Windows setting \"Let me use a different input method for each app window\", which is on";
        eprintln!("imetap: {warning}");
        debug::log(|| warning.to_string());
    }
    let startup = settings.startup;
    let (actions, actions_rx) = channel();
    spawn_switcher(actions_rx, jobs.clone(), hwnd.0 as isize);
    spawn_worker(
        rx,
        jobs.clone(),
        outcomes.clone(),
        located.clone(),
        hwnd.0 as isize,
        settings,
        config.hud.wezterm_caret,
    );
    if mingkuai_wire::enabled() {
        spawn_mingkuai_watcher(hwnd.0 as isize);
    }
    debug::watch_stalls(|| {
        let window = ime::foreground();
        format!(
            "window={} exe={}",
            uia::foreground_class(),
            ime::window_exe(window)
        )
    });

    let tap = TapDetector::new(config.tap.gap_ms, config.tap.hold_ms, config.tap.triple_ms);
    TAP.with(|t| *t.borrow_mut() = tap);
    TAP_ENABLED.with(|t| t.set(config.tap.enabled));
    HOLD_ENABLED.with(|h| h.set(config.tap.hold_input));
    hooks::set_telemetry(telemetry::file::enabled(), config.reminder.idle_secs);
    RETYPE_ENABLED.with(|r| r.set(config.tap.retype));
    RETYPE.with(|r| r.borrow_mut().set_pause_ms(config.tap.retype_pause_ms));
    let r = &config.reminder;
    if r.enabled {
        let reminder = Reminder::new(r.mode, r.idle_secs, r.dwell_secs, now_ms());
        REMINDER.with(|cell| *cell.borrow_mut() = Some(reminder));
    }
    let hooks = Hooks::install(&config, instance);
    let registered = register_hotkeys(hwnd, &config);
    APP.with(|a| {
        *a.borrow_mut() = Some(App {
            config,
            hud,
            tag,
            jobs,
            actions,
            outcomes,
            located,
            rule,
            tray_icon: None,
        })
    });
    // SAFETY: registers a window message by name.
    TASKBAR_CREATED.with(|m| m.set(unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) }));
    // SAFETY: registers a window message by name.
    DEBUG_QUERY_MESSAGE.with(|m| m.set(unsafe { RegisterWindowMessageW(DEBUG_QUERY) }));
    // SAFETY: registers a window message by name.
    TELEMETRY_MESSAGE.with(|m| m.set(unsafe { RegisterWindowMessageW(TELEMETRY_QUERY) }));
    // SAFETY: as above.
    RELOAD_MESSAGE.with(|m| m.set(unsafe { RegisterWindowMessageW(RELOAD_REQUEST) }));
    update_tray(hwnd, None, true);
    if let Some(target) = startup {
        send(Job::Startup {
            target,
            attempt: 1,
            window: 0,
        });
    }
    send(Job::Probe);

    // SAFETY: the standard message loop on the thread that owns the windows.
    unsafe {
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    unregister_hotkeys(hwnd, registered);
    drop(hooks);
    tray::remove(hwnd);
    Ok(())
}

fn send(job: Job) {
    APP.with(|a| {
        if let Some(app) = a.borrow().as_ref() {
            let _ = app.jobs.send(job);
        }
    });
}

fn act(action: Action) {
    APP.with(|a| {
        if let Some(app) = a.borrow().as_ref() {
            let _ = app.actions.send(action);
        }
    });
}

/// Takes the switches of the user and the keys to send, in order, off the worker. A switch hands
/// the worker a `Job::Switched` to read the state it ended in.
fn spawn_switcher(rx: Receiver<Action>, jobs: Sender<Job>, main: isize) {
    thread::spawn(move || {
        init_com();
        let engine = Engine::new();
        // The context of the last onset, for the error that may follow it.
        let mut last_onset: Option<(u64, Context)> = None;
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
                        log_telemetry(&engine, &mut last_onset, event, window)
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

/// Watches the mode of Mingkuai, which changes inside Mingkuai (for example with Shift) without
/// any system event. Each change becomes `Job::MingkuaiMode`. When the server is not running, it
/// tries again every few seconds.
fn spawn_mingkuai_watcher(main: isize) {
    thread::spawn(move || {
        mingkuai_wire::keep_watching(
            |on_mode| mingkuai::watch(on_mode),
            || {
                // SAFETY: posting to the main window handle, which outlives this thread.
                unsafe {
                    PostMessageW(
                        Some(HWND(main as *mut _)),
                        WM_MINGKUAI,
                        WPARAM(0),
                        LPARAM(0),
                    )
                    .ok()
                };
            },
        )
    });
}

fn spawn_worker(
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
                Job::Typed { onset } => format!("typed onset={onset}"),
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
                Job::Typed { onset } => Some(onset),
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
                        WPARAM(window as usize),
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
/// made from a reading that may come before it. Returns what a restore ended in, `None` when there was none.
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
    let error = match applied {
        _ if moved => None,
        Err(e) => Some(format!("cannot restore {target:?} in {}: {e:#}", key.exe)),
        Ok(()) if !target.holds(after) => Some(format!(
            "restored {target:?} in {} but the state is {after:?}",
            key.exe
        )),
        Ok(()) => None,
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

/// Appends the line of a telemetry event. An onset gets the context read now, and an error the
/// context of its onset.
fn log_telemetry(
    engine: &Engine,
    last_onset: &mut Option<(u64, Context)>,
    event: Event,
    window: isize,
) {
    // The mode is read now. That is still before any toggle that followed the event, since the
    // switcher takes its actions in order.
    let read = || Context {
        exe: ime::window_exe(window),
        snapshot: engine.snapshot(),
    };
    let context = match &event {
        Event::Onset(onset) => {
            let context = read();
            *last_onset = Some((onset.id, context.clone()));
            context
        }
        Event::Error(error) => match last_onset.take() {
            Some((id, context)) if id == error.onset.id => context,
            _ => read(),
        },
    };
    if let Err(e) = telemetry::file::append(&telemetry::line(&event, &context)) {
        eprintln!("imetap: {e:#}");
    }
}

/// Answers a reload request: checks the configuration file, starts a copy of this process to take
/// over, and quits. Returns 1 when it does, 2 when the file is invalid and 3 when the copy cannot
/// start.
fn restart(hwnd: HWND) -> isize {
    if let Some(path) = config::config_path()
        && let Err(e) = Config::load(&path)
    {
        debug::log(|| format!("reload refused: {e:#}"));
        return 2;
    }
    if let Err(e) = spawn_replacement() {
        debug::log(|| format!("cannot start the replacement: {e:#}"));
        return 3;
    }
    debug::log(|| "reload: the replacement takes over".to_string());
    // SAFETY: WM_CLOSE makes the window destroy itself, which ends the message loop.
    let _ = unsafe { PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)) };
    1
}

/// The window of a running instance, if any.
fn find_running() -> Option<HWND> {
    // SAFETY: looks a window up by class name.
    unsafe { FindWindowW(w!("imetap_main"), PCWSTR::null()).ok() }
}

/// Whether a resident instance is running.
pub fn is_running() -> bool {
    find_running().is_some()
}

/// The name of the window message that asks a running instance whether its debug log is on.
const DEBUG_QUERY: PCWSTR = w!("imetap_debug_query");

/// Asks the running instance whether it writes the debug log, which depends on the environment it
/// was started in. `None` when none runs or it does not answer.
pub fn running_debug_log() -> Option<bool> {
    let hwnd = find_running()?;
    let mut answer = 0usize;
    // SAFETY: registers a window message by name and sends it to a window of another process with
    // a timeout, so that a hung instance cannot block the caller.
    let sent = unsafe {
        SendMessageTimeoutW(
            hwnd,
            RegisterWindowMessageW(DEBUG_QUERY),
            WPARAM(0),
            LPARAM(0),
            SMTO_ABORTIFHUNG,
            500,
            Some(&mut answer),
        )
    };
    (sent.0 != 0).then_some(answer != 0)
}

/// The name of the window message that sets or asks the telemetry switch of a running instance.
/// `wparam` is 0 for off, 1 for on and 2 to ask, and the answer is 1 when it is on.
const TELEMETRY_QUERY: PCWSTR = w!("imetap_telemetry");

/// Sets (`Some`) or asks (`None`) the telemetry switch of the running instance, and returns the
/// switch in effect. `None` when none runs or it does not answer.
pub fn running_telemetry(set: Option<bool>) -> Option<bool> {
    let hwnd = find_running()?;
    let request = match set {
        Some(false) => 0,
        Some(true) => 1,
        None => 2,
    };
    let mut answer = 0usize;
    // SAFETY: registers a window message by name and sends it to a window of another process with
    // a timeout, so that a hung instance cannot block the caller.
    let sent = unsafe {
        SendMessageTimeoutW(
            hwnd,
            RegisterWindowMessageW(TELEMETRY_QUERY),
            WPARAM(request),
            LPARAM(0),
            SMTO_ABORTIFHUNG,
            500,
            Some(&mut answer),
        )
    };
    (sent.0 != 0).then_some(answer != 0)
}

/// Asks the running instance to quit. Returns false if none was running.
/// The name of the window message that makes a running instance restart itself, as it was started.
const RELOAD_REQUEST: PCWSTR = w!("imetap_reload");

/// Asks the running instance to restart itself with the same executable, arguments and
/// environment, which reads the configuration file again. Returns false when none runs or it does
/// not take the request (an older version), and fails when it finds its configuration file invalid.
pub fn request_reload() -> Result<bool> {
    let Some(hwnd) = find_running() else {
        return Ok(false);
    };
    let mut answer = 0usize;
    // SAFETY: registers a window message by name and sends it to a window of another process with
    // a timeout, so that a hung instance cannot block the caller.
    let sent = unsafe {
        SendMessageTimeoutW(
            hwnd,
            RegisterWindowMessageW(RELOAD_REQUEST),
            WPARAM(0),
            LPARAM(0),
            SMTO_ABORTIFHUNG,
            2000,
            Some(&mut answer),
        )
    };
    match (sent.0 != 0, answer) {
        (true, 1) => Ok(true),
        (true, 2) => bail!(
            "imetapd finds its configuration file invalid and keeps running (it may read another file than this command: run `imetap daemon run` in its environment to see the error)"
        ),
        (true, 3) => bail!("imetapd cannot start a copy of itself and keeps running"),
        _ => Ok(false),
    }
}

/// The PID of the running instance.
pub fn running_pid() -> Option<u32> {
    let hwnd = find_running()?;
    let mut pid = 0u32;
    // SAFETY: querying the owner of a window, into a local.
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    (pid != 0).then_some(pid)
}

/// Waits until the process `pid` has exited, for at most `timeout`.
pub fn wait_for_exit(pid: u32, timeout: Duration) {
    // SAFETY: opens the process only to wait on it, and closes the handle before returning.
    unsafe {
        if let Ok(process) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
            WaitForSingleObject(process, timeout.as_millis() as u32);
            let _ = CloseHandle(process);
        }
    }
}

pub fn stop() -> Result<bool> {
    let Some(hwnd) = find_running() else {
        return Ok(false);
    };
    // SAFETY: WM_CLOSE makes the window destroy itself, which ends its message loop.
    unsafe { PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0))? };
    Ok(true)
}

fn create_window(instance: HINSTANCE) -> Result<HWND> {
    // SAFETY: registers a class and creates a hidden top-level window for the tray and hotkeys.
    unsafe {
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            lpszClassName: w!("imetap_main"),
            ..Default::default()
        };
        RegisterClassExW(&class);
        Ok(CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("imetap_main"),
            w!("imetap"),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance),
            None,
        )?)
    }
}

/// Replays what was held back, or, when nothing is left and the switcher has replayed it all, ends
/// the hold. Called again after every replay, so keys typed meanwhile also stay in order. Waits
/// while a double tap or a restore still holds the keys. A replay that takes over `REPLAY_LIMIT`
/// is no longer waited for.
fn drain(hwnd: HWND) {
    if HOLD.with(|h| h.borrow().waits()) {
        return;
    }
    let held = HOLD.with(|h| h.borrow_mut().take());
    let (pending, since) = REPLAYS.get();
    let overdue = pending > 0 && since.is_some_and(|since| since.elapsed() > REPLAY_LIMIT);
    let done = held.is_empty() && pending == 0;
    if !held.is_empty() {
        let since = since.filter(|_| pending > 0).unwrap_or_else(Instant::now);
        REPLAYS.set((pending + 1, Some(since)));
        act(Action::Replay(held));
    }
    if done || overdue {
        if overdue {
            debug::log(|| "hold: gave up waiting for a replay".to_string());
        }
        HOLD.with(|h| h.borrow_mut().stop());
        // SAFETY: stops the timer set in `begin_hold`. Fails harmlessly when it is not running.
        unsafe { KillTimer(Some(hwnd), TIMER_HOLD).ok() };
    }
}

/// The action of a double tap: retype the run of letters it took, or just toggle.
fn toggle_action() -> Action {
    let letters = RETYPE.with(|r| r.borrow_mut().take_for_toggle());
    hooks::telemetry_double_tap(!letters.is_empty());
    let switch = if letters.is_empty() {
        Switch::Toggle
    } else {
        Switch::Retype {
            letters: Box::new(letters),
            window: ime::foreground(),
        }
    };
    // Timed from the start of the hold, since a toggle must not run after the hold gave the keys
    // back.
    let held_since = TAP_HOLD_AT.get().unwrap_or_else(Instant::now);
    Action::Switch(switch, held_since)
}

/// Adds the tray icon (`add`) or brings it up to date, and frees the icon it replaces.
fn update_tray(hwnd: HWND, snapshot: Option<Snapshot>, add: bool) {
    let lang_indicator = APP.with(|a| {
        a.borrow()
            .as_ref()
            .is_none_or(|app| app.config.tray.lang_indicator)
    });
    let icon = tray::show(hwnd, snapshot, lang_indicator, add);
    let old = APP.with(|a| {
        a.borrow_mut()
            .as_mut()
            .and_then(|app| app.tray_icon.replace(icon))
    });
    if let Some(old) = old {
        tray::free_icon(old);
    }
}

// ---- message handling --------------------------------------------------------------------------

fn on_outcomes(hwnd: HWND) {
    loop {
        let outcome = APP.with(|a| {
            a.borrow()
                .as_ref()
                .and_then(|app| app.outcomes.lock().unwrap().pop_front())
        });
        let Some(outcome) = outcome else { return };
        if let Some(error) = &outcome.error {
            eprintln!("imetap: {error}");
        }
        let snapshot = outcome.snapshot;
        // Whether the state differs from the last one, so the tray icon must follow.
        let changed = APP.with(|a| {
            let mut a = a.borrow_mut();
            let Some(app) = a.as_mut() else { return false };
            let hud = &app.config.hud;
            let wait = hud.wait_for_text_field && hud.on_window_switch;
            let reading = if outcome.force {
                WAIT_FOR_TEXT.with(|w| w.set(false));
                Reading::Asked
            } else if outcome.mingkuai_mode {
                Reading::MingkuaiMode
            } else if outcome.reminder {
                Reading::Reminder
            } else if let Some(onset) = outcome.typed {
                Reading::Typed { onset }
            } else if wait {
                // While the focus is outside a text field, key presses and clicks ask again.
                WAIT_FOR_TEXT.with(|w| w.set(!outcome.text_focus));
                Reading::Changed {
                    text_field: Some(outcome.text_focus),
                }
            } else {
                Reading::Changed { text_field: None }
            };
            app.rule.focus(outcome.window as u64);
            let decision = app.rule.read(snapshot, reading);
            HUD_PENDING.with(|p| p.set(app.rule.pending()));
            debug::log(|| format!("outcome {reading:?} snapshot={snapshot:?} -> {decision:?}"));
            if decision.show && app.config.hud.enabled {
                show_hud(app, snapshot);
                REMINDER.with(|r| {
                    if let Some(r) = r.borrow_mut().as_mut() {
                        r.hud_shown(now_ms());
                    }
                });
            }
            decision.changed
        });
        if changed {
            update_tray(hwnd, Some(snapshot), false);
        }
    }
}

/// Shows the HUD: the box, or with `hud.position = "caret"` the tag at the caret, which the worker
/// finds first. The box shows when it cannot.
fn show_hud(app: &App, snapshot: Snapshot) {
    match app.config.hud.position {
        HudPosition::Box => app.hud.show(snapshot, &app.config.hud),
        HudPosition::Caret => {
            let _ = app.jobs.send(Job::Locate(snapshot, ime::foreground()));
        }
    }
}

/// Shows the tag where the worker found the caret, or the box when it found none.
fn on_located() {
    APP.with(|a| {
        let a = a.borrow();
        let Some(app) = a.as_ref() else { return };
        let answers: Vec<Located> = app.located.lock().unwrap().drain(..).collect();
        // Only the latest showing matters.
        let Some(last) = answers.into_iter().last() else {
            return;
        };
        match last.place {
            Some(place) => {
                app.hud.hide();
                app.tag.show_at(last.snapshot, &app.config.hud, place);
            }
            None => {
                app.tag.hide();
                app.hud.show(last.snapshot, &app.config.hud);
            }
        }
    });
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message != 0 && message == DEBUG_QUERY_MESSAGE.with(Cell::get) {
        return LRESULT(debug::enabled() as isize);
    }
    if message != 0 && message == TELEMETRY_MESSAGE.with(Cell::get) {
        if wparam.0 <= 1 {
            let idle_secs = APP.with(|a| {
                a.borrow()
                    .as_ref()
                    .map_or(300, |app| app.config.reminder.idle_secs)
            });
            hooks::set_telemetry(wparam.0 == 1, idle_secs);
            debug::log(|| format!("telemetry {}", if wparam.0 == 1 { "on" } else { "off" }));
        }
        return LRESULT(hooks::telemetry_enabled() as isize);
    }
    if message != 0 && message == RELOAD_MESSAGE.with(Cell::get) {
        return LRESULT(restart(hwnd));
    }
    // At login this tool may start before the taskbar exists. The icon is added again when it appears.
    if message != 0 && message == TASKBAR_CREATED.with(Cell::get) {
        let last = APP.with(|a| a.borrow().as_ref().and_then(|app| app.rule.last()));
        update_tray(hwnd, last, true);
        return LRESULT(0);
    }
    match message {
        WM_HOTKEY => {
            if let Some(ime) = HOTKEY_IMES.get(wparam.0) {
                debug::log(|| format!("hotkey {ime:?}"));
                act(Action::Switch(Switch::Set(*ime), Instant::now()));
            }
            LRESULT(0)
        }
        WM_TAP => {
            act(toggle_action());
            LRESULT(0)
        }
        WM_TAP_PENDING => {
            let wait = TAP.with(|t| t.borrow().triple_ms()) as u32;
            // SAFETY: (re)starts the triple-tap timer of this window.
            unsafe { SetTimer(Some(hwnd), TIMER_TRIPLE, wait, None) };
            LRESULT(0)
        }
        WM_TIMER if wparam.0 == TIMER_TRIPLE => {
            // SAFETY: stops the timer set above.
            unsafe { KillTimer(Some(hwnd), TIMER_TRIPLE).ok() };
            if TAP.with(|t| t.borrow_mut().expire()) == Tap::Double {
                act(toggle_action());
            }
            LRESULT(0)
        }
        WM_TRIPLE_TAP => {
            send(Job::Show);
            // Nothing is switched, so the held-back keys can go right away.
            HOLD.with(|h| h.borrow_mut().release(Reason::Tap));
            drain(hwnd);
            LRESULT(0)
        }
        WM_DRAIN => {
            HOLD.with(|h| h.borrow_mut().release(Reason::Tap));
            drain(hwnd);
            LRESULT(0)
        }
        WM_REPLAYED => {
            let (pending, since) = REPLAYS.get();
            REPLAYS.set((pending.saturating_sub(1), since));
            drain(hwnd);
            LRESULT(0)
        }
        WM_RESTORED => {
            // Only the reading of the window whose restore holds the keys releases them.
            let window = wparam.0 as isize;
            if RESTORE_HOLD_WINDOW.with(Cell::get) == window {
                RESTORE_HOLD_WINDOW.with(|w| w.set(0));
                HOLD.with(|h| h.borrow_mut().release(Reason::Restore));
                drain(hwnd);
            }
            LRESULT(0)
        }
        WM_TIMER if wparam.0 == TIMER_HOLD => {
            let restoring = RESTORE_HOLD_WINDOW.replace(0);
            // The keys go out in the old state, so a restore still to come is too late.
            if restoring != 0 && HOLD.with(|h| h.borrow().has_captured(|key| !key.up)) {
                debug::log(|| "hold: the restore is too late, dropping it".to_string());
                RESTORE_GIVEN_UP.store(restoring, Ordering::SeqCst);
            }
            HOLD.with(|h| h.borrow_mut().release_all());
            drain(hwnd);
            LRESULT(0)
        }
        WM_REMIND => {
            REMIND_PENDING.with(|p| p.set(true));
            // SAFETY: restarts the debounce timer of this window.
            unsafe { SetTimer(Some(hwnd), TIMER_DEBOUNCE, DEBOUNCE_MS, None) };
            LRESULT(0)
        }
        WM_PASSIVE => {
            // Keys typed in a window where the state may be restored are held, so read it soon.
            let wait = if FAST_READ.with(Cell::get) {
                FAST_DEBOUNCE_MS
            } else {
                DEBOUNCE_MS
            };
            // SAFETY: restarts the debounce timer of this window.
            unsafe { SetTimer(Some(hwnd), TIMER_DEBOUNCE, wait, None) };
            LRESULT(0)
        }
        WM_TIMER if wparam.0 == TIMER_DEBOUNCE => {
            // SAFETY: stops the timer set above.
            unsafe { KillTimer(Some(hwnd), TIMER_DEBOUNCE).ok() };
            FAST_READ.with(|f| f.set(false));
            // A pending reminder shows the HUD whatever the state. It waits for the debounce so that
            // it reads the window that has just come to the front.
            let remind = REMIND_PENDING.with(|p| p.replace(false));
            let check = APP.with(|a| {
                a.borrow().as_ref().is_some_and(|app| {
                    app.config.hud.wait_for_text_field && app.config.hud.on_window_switch
                })
            });
            send(match (remind, check) {
                (true, _) => Job::Remind,
                (false, true) => Job::Check,
                (false, false) => Job::Probe,
            });
            LRESULT(0)
        }
        WM_OUTCOME => {
            on_outcomes(hwnd);
            LRESULT(0)
        }
        WM_LOCATED => {
            on_located();
            LRESULT(0)
        }
        WM_TELEMETRY => {
            let events: Vec<(Event, isize)> =
                TELEMETRY_EVENTS.with(|q| q.borrow_mut().drain(..).collect());
            for (event, window) in events {
                act(Action::Telemetry(event, window));
            }
            LRESULT(0)
        }
        WM_MINGKUAI => {
            send(Job::MingkuaiMode);
            LRESULT(0)
        }
        WM_TYPED => {
            send(Job::Typed {
                onset: wparam.0 == 1,
            });
            LRESULT(0)
        }
        WM_TRAY => {
            match lparam.0 as u32 {
                WM_RBUTTONUP => tray::show_menu(hwnd),
                WM_LBUTTONUP => send(Job::Show),
                _ => {}
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            // SAFETY: ends the message loop.
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        // SAFETY: forwarding an unhandled message with its original arguments.
        _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
}
