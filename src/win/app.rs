//! The resident tool: the main window, its message loop, the switcher thread and the worker thread.
//! The hooks, the hotkeys and the tray icon are in `hooks`, `hotkeys` and `tray`.
//!
//! The message-loop thread is driven by events and never waits. The switcher thread makes the
//! switches of the user and sends keys. The worker does the work that can block for long (UI
//! Automation, restores, the caret). Both report back with posted messages.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Instant;

use anyhow::{Result, bail};
use windows::Win32::Foundation::{
    ERROR_ALREADY_EXISTS, GetLastError, HINSTANCE, HWND, LPARAM, LRESULT, WPARAM,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, HICON, KillTimer, MSG,
    PostMessageW, PostQuitMessage, RegisterClassExW, RegisterWindowMessageW, SetTimer,
    TranslateMessage, WINDOW_EX_STYLE, WM_APP, WM_DESTROY, WM_HOTKEY, WM_LBUTTONUP, WM_RBUTTONUP,
    WM_TIMER, WNDCLASSEXW, WS_OVERLAPPED,
};
use windows::core::w;

use super::control::{DEBUG_QUERY, RELOAD_REQUEST, restart};
use super::hooks::{
    self, FAST_READ, HUD_PENDING, Hooks, MAIN, REMIND_PENDING, REMINDER, RETYPE, RETYPE_ENABLED,
    TAP, TAP_ENABLED, TELEMETRY_EVENTS, WAIT_FOR_TEXT,
};
use super::hotkeys::{HOTKEY_IMES, register_hotkeys, unregister_hotkeys};
use super::hud::{Hud, Kind};
use super::switcher::{self, Action, Switch};
use super::worker::{self, Job, Located, Outcome};
use super::{hold, ime, init_com, mingkuai, tray, uia};
use crate::config::{Config, HudPosition};
use crate::debug;
use crate::hud::reminder::{Reminder, now_ms};
use crate::ime_state::{Platform, Scope};
use crate::input::tap::{Tap, TapDetector};
use crate::protocol::mingkuai as mingkuai_wire;
use crate::state::{Reading, Snapshot, WhenToShow};
use crate::telemetry::Event;

pub const WM_TRAY: u32 = WM_APP + 1;
/// The worker finished a job and queued an outcome.
pub const WM_OUTCOME: u32 = WM_APP + 2;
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
pub const WM_DRAIN: u32 = WM_APP + 8;
/// From the switcher: held-back keys were replayed, so the next ones may go.
pub const WM_REPLAYED: u32 = WM_APP + 13;
/// From the worker: the state of the foreground window `wparam` was read and restored if needed,
/// so the keys held back for it may be replayed.
pub const WM_RESTORED: u32 = WM_APP + 14;
/// From the Mingkuai watcher thread: the mode of Mingkuai changed.
const WM_MINGKUAI: u32 = WM_APP + 9;
/// From the hooks: telemetry events wait in `TELEMETRY_EVENTS`.
pub const WM_TELEMETRY: u32 = WM_APP + 10;
/// From the worker: where the tag goes for a showing, in `App::located`.
pub const WM_LOCATED: u32 = WM_APP + 11;
/// From the hooks: a typing key that may show the HUD, a typing start (`hud.on_typing_start`) when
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
struct App {
    config: Config,
    hud: Hud,
    /// The tag at the caret, for `hud.position = "caret"`.
    tag: Hud,
    jobs: Sender<Job>,
    outcomes: Arc<Mutex<VecDeque<Outcome>>>,
    located: Arc<Mutex<VecDeque<Located>>>,
    /// When the HUD shows, with the last state read.
    when_to_show: WhenToShow,
    tray_icon: Option<HICON>,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
    /// The id of the `TaskbarCreated` broadcast, sent when Explorer (re)starts its taskbar.
    static TASKBAR_CREATED: Cell<u32> = const { Cell::new(0) };
    /// The id of the message `status` sends to ask whether the debug log is on.
    static DEBUG_QUERY_MESSAGE: Cell<u32> = const { Cell::new(0) };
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
    let when_to_show = WhenToShow::new(config.hud.on_window_switch, config.hud.wait_for_typing);
    // SAFETY: asks for the handle of the running executable, which stays loaded.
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
    switcher::spawn(jobs.clone(), hwnd.0 as isize);
    worker::spawn(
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
    hold::set_taps_hold(config.tap.hold_input);
    hooks::set_telemetry(config.telemetry.enabled, config.reminder.idle_secs);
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
            outcomes,
            located,
            when_to_show,
            tray_icon: None,
        })
    });
    // SAFETY: registers a window message by name.
    TASKBAR_CREATED.with(|m| m.set(unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) }));
    // SAFETY: registers a window message by name.
    DEBUG_QUERY_MESSAGE.with(|m| m.set(unsafe { RegisterWindowMessageW(DEBUG_QUERY) }));
    // SAFETY: registers a window message by name.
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

/// The main window, as an integer handle.
pub fn main_window() -> isize {
    MAIN.with(Cell::get)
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
    Action::Switch(switch, hold::tap_started())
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
            } else if let Some(typing_start) = outcome.typed {
                Reading::Typed { typing_start }
            } else if wait {
                // While the focus is outside a text field, key presses and clicks ask again.
                WAIT_FOR_TEXT.with(|w| w.set(!outcome.text_focus));
                Reading::Changed {
                    text_field: Some(outcome.text_focus),
                }
            } else {
                Reading::Changed { text_field: None }
            };
            app.when_to_show.focus(outcome.window as u64);
            let decision = app.when_to_show.read(snapshot, reading);
            HUD_PENDING.with(|p| p.set(app.when_to_show.pending()));
            debug::log(|| format!("outcome {reading:?} snapshot={snapshot:?} -> {decision:?}"));
            if decision.show && app.config.hud.enabled {
                show_hud(app, snapshot, outcome.window);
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
/// finds first. The box shows when it cannot. `window` is the window `snapshot` was read in.
fn show_hud(app: &App, snapshot: Snapshot, window: isize) {
    match app.config.hud.position {
        HudPosition::Box => app.hud.show(snapshot, &app.config.hud),
        HudPosition::Caret => {
            let _ = app.jobs.send(Job::Locate(snapshot, window));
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
    if message != 0 && message == RELOAD_MESSAGE.with(Cell::get) {
        return LRESULT(restart(hwnd));
    }
    // At login this tool may start before the taskbar exists. The icon is added again when it appears.
    if message != 0 && message == TASKBAR_CREATED.with(Cell::get) {
        let last = APP.with(|a| a.borrow().as_ref().and_then(|app| app.when_to_show.last()));
        update_tray(hwnd, last, true);
        return LRESULT(0);
    }
    match message {
        WM_HOTKEY => {
            if let Some(ime) = HOTKEY_IMES.get(wparam.0) {
                debug::log(|| format!("hotkey {ime:?}"));
                switcher::send(Action::Switch(Switch::Set(*ime), Instant::now()));
            }
            LRESULT(0)
        }
        WM_TAP => {
            switcher::send(toggle_action());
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
                switcher::send(toggle_action());
            }
            LRESULT(0)
        }
        WM_TRIPLE_TAP => {
            send(Job::Show);
            // Nothing is switched, so the held-back keys can go right away.
            hold::release_tap();
            LRESULT(0)
        }
        WM_DRAIN => {
            hold::release_tap();
            LRESULT(0)
        }
        WM_REPLAYED => {
            hold::replayed();
            LRESULT(0)
        }
        WM_RESTORED => {
            hold::restored(wparam.0 as isize);
            LRESULT(0)
        }
        WM_TIMER if wparam.0 == TIMER_HOLD => {
            hold::timed_out();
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
                switcher::send(Action::Telemetry(event, window));
            }
            LRESULT(0)
        }
        WM_MINGKUAI => {
            send(Job::MingkuaiMode);
            LRESULT(0)
        }
        WM_TYPED => {
            send(Job::Typed {
                typing_start: wparam.0 == 1,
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
