//! The resident macOS tool: the main run loop, the actions and the reading of the state. The event
//! taps, the hotkeys, the status item and the HUD are in `hooks`, `hotkeys`, `tray` and `hud`.
//!
//! Everything runs on the main run loop, apart from the thread that watches the mode of Mingkuai.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::process;
use std::thread;
use std::time::Instant;

use anyhow::Result;
use objc2::rc::Retained;
use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy, NSStatusItem};
use objc2_foundation::{MainThreadMarker, NSPoint};

use super::ffi::{self, Timer};
use super::hooks::{
    self, HOLD, HOLD_ARMED, HOTKEYS, HUD_PENDING, RETYPE_ENABLED, TAP, start_event_tap,
};
use super::hud::{FADE_STEP_SECS, Hud, tag_origin};
use super::{
    Engine, claim_pid, exec_bundle, hotkeys, mingkuai, record_instance, repair_autostart, tray,
};
use crate::config::{self, Config, HudPosition};
use crate::daemon_path::spawn_replacement;
use crate::debug;
use crate::hud::reminder::{Reminder, now_ms};
use crate::hud::{MINI_SCALE, ScreenRect, wezterm};
use crate::ime_state::{FocusKey, HoldHint, ImeState, Plan, Platform, Policy, Scope, Target};
use crate::input::hold::Reason;
use crate::input::retype::Letters;
use crate::input::tap::TapDetector;
use crate::protocol::mingkuai as mingkuai_wire;
use crate::state::{HudRule, Ime, Reading, Snapshot};
use crate::telemetry::{self, Context, Event};

/// How long input-source and focus notifications may settle before the state is read.
const DEBOUNCE_SECS: f64 = 0.25;
/// The same, when focus came to an app or window where the input state may be restored, while the
/// keys typed there are held.
const FAST_DEBOUNCE_SECS: f64 = 0.05;
/// The longest keys are held back for a restore of the input state.
const HOLD_TIMEOUT_SECS: f64 = 2.5;
/// How often, and how far apart, the startup state is tried, since at login an input method's
/// server may not be up yet.
const STARTUP_ATTEMPTS: u32 = 10;
const STARTUP_RETRY_SECS: f64 = 1.0;
/// Within this long after the accessibility of the app in front was woken, a showing that finds no
/// caret asks again every `CARET_RETRY_SECS`, `CARET_RETRIES` times, while the app builds its tree
/// (about 1.3 s for Edge, up to some seconds for Firefox), before the box shows.
const WAKE_GRACE_SECS: f64 = 5.0;
const CARET_RETRY_SECS: f64 = 0.25;
const CARET_RETRIES: u32 = 8;
/// How long after an app came to the front its accessibility is woken. Edge ignores a wake that
/// comes while it is still starting up.
const WAKE_DELAY_SECS: f64 = 1.0;

struct State {
    mtm: MainThreadMarker,
    config: Config,
    engine: Engine,
    hud: Hud,
    /// The tag at the caret, for `hud.position = "adhere"`.
    tag: Hud,
    status_item: Retained<NSStatusItem>,
    /// When the HUD shows, with the last state read.
    rule: HudRule,
    probe_timer: Option<Timer>,
    /// The id and context of the last telemetry onset, which its mode error is tagged with.
    last_onset: Option<(u64, Context)>,
    /// `None` when imetap never acts on a focus change.
    ime_state: Option<ImeState>,
    /// `ime_state.startup`.
    startup: Option<Target>,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
    /// `None` when the reminder is off. The event taps touch it, so it is kept out of `STATE`.
    pub static REMINDER: RefCell<Option<Reminder>> = const { RefCell::new(None) };
    /// The number of the last showing, which a caret lookup on its way checks.
    static CARET_ASK: Cell<u64> = const { Cell::new(0) };
    /// The showing put off for `retry_caret`: its snapshot, its number, the app in front and the
    /// number of tries made.
    static CARET_RETRY: Cell<Option<(Snapshot, u64, u64, u32)>> = const { Cell::new(None) };
    /// The app whose accessibility was last woken, and when.
    static WOKEN: Cell<Option<(u64, Instant)>> = const { Cell::new(None) };
    /// The next probe shows the HUD even if nothing changed.
    static REMIND_PENDING: Cell<bool> = const { Cell::new(false) };
    /// Where a focus change may lead to a restore of the input state, set after each reading.
    static RESTORE_HINT: RefCell<Option<HoldHint>> = const { RefCell::new(None) };
    /// Windows keep their own state (`per_window` or a `persist_per_window` rule), so the focused
    /// window is watched and named.
    static PER_WINDOW: Cell<bool> = const { Cell::new(false) };
    /// Ends a hold of the keys that was never released.
    static HOLD_TIMER: Cell<Option<Timer>> = const { Cell::new(None) };
    /// The app whose restore holds the keys, which they were typed for.
    static HOLD_PID: Cell<u32> = const { Cell::new(0) };
    /// When the keys began to be held, on the clock of `now_ms`, for the debug log.
    static HOLD_SINCE: Cell<u64> = const { Cell::new(0) };
    /// How many times `ime_state.startup` has been tried.
    static STARTUP_ATTEMPT: Cell<u32> = const { Cell::new(0) };
    /// The app in front when imetapd started, which `ime_state.startup` acts on.
    static STARTUP_PID: Cell<u32> = const { Cell::new(0) };
}

/// Runs the tool until the user quits from the status item menu.
pub fn run(config: Config) -> Result<()> {
    if let Err(e) = exec_bundle() {
        debug::log(|| format!("{e:#}"));
    }
    if let Err(e) = repair_autostart() {
        debug::log(|| format!("cannot repair the login item: {e:#}"));
    }
    // Before the lock file says that this process takes `SIGUSR1`, which otherwise ends it.
    ffi::on_signal(ffi::SIGUSR1, telemetry_signal);
    ffi::on_signal(ffi::SIGHUP, reload_signal);
    claim_pid()?;
    let mtm = MainThreadMarker::new().expect("run must be called on the main thread");
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);

    HOTKEYS.with(|h| *h.borrow_mut() = hotkeys::from_config(&config));
    let tap = TapDetector::new(config.tap.gap_ms, config.tap.hold_ms, config.tap.triple_ms);
    TAP.with(|t| *t.borrow_mut() = tap);
    RETYPE_ENABLED.with(|r| r.set(config.tap.retype));
    hooks::set_retype_pause(config.tap.retype_pause_ms);
    hooks::set_telemetry(telemetry::file::enabled(), config.reminder.idle_secs);
    let hud = &config.hud;
    hooks::set_hud_onset((hud.enabled && hud.on_typing_onset).then_some(hud.typing_pause_secs));
    let r = &config.reminder;
    if r.enabled {
        let reminder = Reminder::new(r.mode, r.idle_secs, r.dwell_secs, now_ms());
        REMINDER.with(|cell| *cell.borrow_mut() = Some(reminder));
    }

    let status_item = tray::make_status_item(mtm, config.tray.lang_indicator);
    let hud = Hud::new(mtm, 1.0);
    let tag = Hud::new(mtm, MINI_SCALE);
    let rule = HudRule::new(config.hud.on_window_switch, config.hud.quiet);
    // Checked when the file was loaded.
    let settings = config.ime_state(Platform::CURRENT)?;
    PER_WINDOW.set(
        settings.scope == Scope::PerWindow
            || settings
                .rules
                .iter()
                .any(|r| r.policy == Policy::PersistPerWindow),
    );
    let startup = settings.startup;
    let ime_state = settings.follows_focus().then(|| ImeState::new(settings));
    STATE.with(|s| {
        *s.borrow_mut() = Some(State {
            mtm,
            config,
            engine: Engine::new(),
            hud,
            tag,
            status_item,
            rule,
            probe_timer: None,
            last_onset: None,
            ime_state,
            startup,
        })
    });

    start_event_tap();
    observe_changes();
    if mingkuai_wire::enabled() {
        spawn_mingkuai_watcher();
    }
    if PER_WINDOW.get() {
        ffi::watch_focused_window(ffi::frontmost_pid() as u32, window_changed);
    }
    apply_startup();
    probe(Reading::Changed { text_field: None });
    app.run();
    Ok(())
}

/// What a hotkey or a Ctrl tap asks for.
pub enum Action {
    Set(Ime),
    Toggle,
    /// Toggle and type the letters of the run again in the new source or mode, then post the key
    /// (code and flags) that was held back, if any.
    Retype {
        letters: Box<Letters>,
        trailing: Option<(u16, u64)>,
    },
    /// Show the HUD without changing anything.
    Show,
}

/// Performs an action on the main queue, after the current callback returns. The event tap calls
/// this: every key waits while the tap callback runs, and an action can block for up to the
/// Mingkuai call timeout when its server is busy.
pub fn act_later(action: Action) {
    ffi::run_on_main(move || act(action));
}

/// Performs an action and always shows the result.
fn act(action: Action) {
    STATE.with(|s| {
        let Ok(mut s) = s.try_borrow_mut() else {
            return;
        };
        let Some(state) = s.as_mut() else { return };
        let result = match &action {
            Action::Set(ime) => state.engine.set(*ime),
            Action::Toggle => state.engine.toggle(),
            Action::Retype { letters, trailing } => {
                let result = state.engine.retype(letters);
                match trailing {
                    Some((code, flags)) => result.and(ffi::post_key(*code, *flags)),
                    None => result,
                }
            }
            Action::Show => Ok(()),
        };
        if let Err(e) = &result {
            eprintln!("imetap: {e:#}");
        }
        let snapshot = state.engine.snapshot();
        // The state after a switch is the user's choice in that app or window.
        let switched = !matches!(action, Action::Show);
        let (snapshot, _) = follow_focus(state, snapshot, switched);
        debug::log(|| {
            format!(
                "action {} error={:?} snapshot={snapshot:?}",
                match &action {
                    Action::Set(ime) => format!("set {ime:?}"),
                    Action::Toggle => "toggle".to_string(),
                    // Only the length: the letters are private.
                    Action::Retype { letters, .. } => format!("retype {} letters", letters.len()),
                    Action::Show => "show".to_string(),
                },
                result.as_ref().err().map(|e| format!("{e:#}"))
            )
        });
        if read_state(state, snapshot, Reading::Asked) {
            show_hud(state, snapshot);
        }
    });
}

/// Hands a reading of the state to the HUD rule, and shows "E" in the menu bar icon while the state
/// is English (unless the language indicator is off). Returns whether the HUD shows.
fn read_state(state: &mut State, snapshot: Snapshot, reading: Reading) -> bool {
    let was_english = state.rule.last().map(is_english);
    // macOS tells of no window changes inside an app, so a pending showing belongs to the app.
    state.rule.focus(ffi::frontmost_pid());
    let decision = state.rule.read(snapshot, reading);
    HUD_PENDING.with(|p| p.set(state.rule.pending()));
    let english = is_english(snapshot);
    if state.config.tray.lang_indicator && was_english != Some(english) {
        tray::show_lang(&state.status_item, state.mtm, english);
    }
    debug::log(|| format!("read {reading:?} snapshot={snapshot:?} -> {decision:?}"));
    decision.show
}

/// True for the US layout and for the English mode of a Chinese input method.
fn is_english(snapshot: Snapshot) -> bool {
    snapshot.ime == Ime::Us || snapshot.chinese == Some(false)
}

/// Reads the state, restores the state of the app or window in front when `[ime_state]` says so,
/// and shows the HUD as `reading` and the HUD rule decide. A restore that fell short always shows.
fn probe(reading: Reading) {
    STATE.with(|s| {
        let Ok(mut s) = s.try_borrow_mut() else {
            return;
        };
        let Some(state) = s.as_mut() else { return };
        let snapshot = state.engine.snapshot();
        // A change of mode inside Mingkuai is a switch of the user.
        let switched = matches!(reading, Reading::MingkuaiMode);
        let (snapshot, fell_short) = follow_focus(state, snapshot, switched);
        let reading = if fell_short { Reading::Asked } else { reading };
        if read_state(state, snapshot, reading) {
            show_hud(state, snapshot);
        }
    });
    release_hold();
}

/// Where a reading is taken: the frontmost app and, when windows keep their own state, its
/// focused window. `None` for imetap itself and when no app is in front.
fn focus_key() -> Option<FocusKey> {
    let pid = ffi::frontmost_pid() as u32;
    if pid == 0 || pid == process::id() {
        return None;
    }
    Some(FocusKey {
        pid,
        window: if PER_WINDOW.get() {
            ffi::focused_window(pid)
        } else {
            0
        },
        exe: ffi::frontmost_exe(),
        bundle: ffi::frontmost_bundle_id(),
    })
}

/// Hands a reading to `[ime_state]`, and restores the state it plans. `switched` marks the reading
/// after a switch of the user, which is recorded, never restored over. Returns the state then in
/// effect, and whether a restore fell short of its target.
fn follow_focus(state: &mut State, snapshot: Snapshot, switched: bool) -> (Snapshot, bool) {
    let Some(ime_state) = state.ime_state.as_mut() else {
        return (snapshot, false);
    };
    let Some(key) = focus_key() else {
        return (snapshot, false);
    };
    let plan = if switched {
        ime_state.switched(&key, snapshot);
        Plan::Keep
    } else {
        ime_state.prune(|pid, window| match window {
            None => ffi::process_alive(pid),
            Some(window) => ffi::window_open(window),
        });
        ime_state.reading(&key, snapshot)
    };
    let Plan::Apply(target) = plan else {
        let hint = ime_state.hold_hint();
        RESTORE_HINT.with(|h| *h.borrow_mut() = Some(hint));
        return (snapshot, false);
    };
    let applied = state.engine.apply(target);
    let after = state.engine.snapshot();
    ime_state.restored(after);
    let hint = ime_state.hold_hint();
    RESTORE_HINT.with(|h| *h.borrow_mut() = Some(hint));
    let error = match applied {
        Err(e) => Some(format!("cannot restore {target:?} in {}: {e:#}", key.exe)),
        Ok(()) if !target.holds(after) => Some(format!(
            "restored {target:?} in {} but the state is {after:?}",
            key.exe
        )),
        Ok(()) => None,
    };
    debug::log(|| {
        format!(
            "restore {target:?} exe={} from={snapshot:?} to={after:?} error={error:?}",
            key.exe
        )
    });
    if let Some(e) = &error {
        eprintln!("imetap: {e}");
    }
    (after, error.is_some())
}

/// Sets `ime_state.startup` in the app in front when imetapd started, and tries again a few times
/// while it fails, since at login an input method's server may not be up yet. It stops when
/// another app comes to the front. The state it ends in shows when it gives up.
fn apply_startup() {
    let attempt = STARTUP_ATTEMPT.get() + 1;
    STARTUP_ATTEMPT.set(attempt);
    let pid = ffi::frontmost_pid() as u32;
    if attempt == 1 {
        STARTUP_PID.set(pid);
    } else if STARTUP_PID.get() != pid {
        debug::log(|| "startup dropped: another app is in front".to_string());
        return;
    }
    let failed = STATE.with(|s| {
        let Ok(s) = s.try_borrow() else {
            return None;
        };
        let state = s.as_ref()?;
        let target = state.startup?;
        let error = state.engine.apply(target).err()?;
        debug::log(|| format!("startup {target:?} attempt {attempt}: {error:#}"));
        Some(error)
    });
    let Some(error) = failed else { return };
    if attempt < STARTUP_ATTEMPTS {
        ffi::schedule_once(STARTUP_RETRY_SECS, apply_startup);
    } else {
        eprintln!("imetap: cannot set ime_state.startup: {error:#}");
        probe(Reading::Asked);
    }
}

/// Holds the keys typed from now on when the app or window in front may get its state restored,
/// until the next probe has restored it. While a modifier is down the keys of a shortcut in
/// progress go through, and the hold starts once every modifier is up (Command+` switches windows
/// while Command is still held). Returns whether a restore may follow, so the probe comes sooner.
fn hold_for_restore() -> bool {
    let pid = ffi::frontmost_pid() as u32;
    let window = if PER_WINDOW.get() {
        ffi::focused_window(pid)
    } else {
        0
    };
    let covered = RESTORE_HINT.with(|h| {
        h.borrow()
            .as_ref()
            .is_some_and(|hint| hint.covers(pid, window))
    });
    // Keys held for the app or window before were typed there, so they go there first.
    release_hold();
    if covered {
        if ffi::modifiers_down() {
            HOLD_ARMED.set(true);
            debug::log(|| format!("hold pid={pid} once the modifiers are up"));
        } else {
            HOLD.with(|h| h.borrow_mut().begin(Reason::Restore));
            debug::log(|| format!("hold pid={pid}"));
        }
        HOLD_PID.set(pid);
        HOLD_SINCE.set(now_ms());
        if let Some(old) = HOLD_TIMER.take() {
            old.cancel();
        }
        HOLD_TIMER.set(Some(ffi::schedule(HOLD_TIMEOUT_SECS, release_hold)));
    }
    covered
}

/// Ends the hold of the keys and posts them, in order, to the app they were typed for. The probe
/// calls it once the state is restored, the timer when that takes too long, and a focus change
/// before it holds the keys for the next app.
fn release_hold() {
    HOLD_ARMED.set(false);
    let pid = HOLD_PID.replace(0);
    let keys = HOLD.with(|h| {
        let mut h = h.borrow_mut();
        if !h.is_active() {
            return Vec::new();
        }
        h.release(Reason::Restore);
        let keys = h.take();
        h.stop();
        keys
    });
    if let Some(timer) = HOLD_TIMER.take() {
        timer.cancel();
    }
    if pid != 0 {
        let held_ms = now_ms().saturating_sub(HOLD_SINCE.get());
        debug::log(|| {
            format!(
                "hold released pid={pid} keys={} after {held_ms} ms",
                keys.len()
            )
        });
    }
    for key in keys {
        let to = (pid != 0).then_some(pid);
        if let Err(e) = ffi::post_key_event(key.code, key.flags, key.down, to) {
            eprintln!("imetap: {e:#}");
        }
    }
}

/// Watches the mode of Mingkuai, which changes inside Mingkuai (for example with Shift) without any
/// system event. Each change wakes the main thread. When the server is not running, it tries again
/// every few seconds.
fn spawn_mingkuai_watcher() {
    thread::spawn(|| {
        mingkuai_wire::keep_watching(
            |on_mode| mingkuai::watch(on_mode),
            || ffi::run_on_main(mingkuai_mode_changed),
        )
    });
}

/// Runs on the main thread after a typing key that may show the HUD: a typing onset
/// (`hud.on_typing_onset`) when `onset`, or a key while a showing waits for one (`hud.quiet`).
pub fn typed_key(onset: bool) {
    probe(Reading::Typed { onset });
}

/// Runs on the main thread after the mode of Mingkuai changed. Shows the HUD if Mingkuai is the
/// active input method.
fn mingkuai_mode_changed() {
    probe(Reading::MingkuaiMode);
}

fn probe_timer_fired() {
    probe(if REMIND_PENDING.replace(false) {
        Reading::Reminder
    } else {
        Reading::Changed { text_field: None }
    });
}

/// Shows the HUD once the state has settled, whatever it is.
fn remind() {
    REMIND_PENDING.set(true);
    schedule_probe();
}

/// Feeds key or mouse activity to the reminder.
pub fn note_activity() {
    let resumed = REMINDER.with(|r| {
        r.borrow_mut()
            .as_mut()
            .is_some_and(|r| r.activity(now_ms()))
    });
    if resumed {
        remind();
    }
}

/// The focused window of the frontmost application changed, when windows keep their own state.
fn window_changed() {
    let fast = hold_for_restore();
    schedule_probe_in(if fast {
        FAST_DEBOUNCE_SECS
    } else {
        DEBOUNCE_SECS
    });
}

/// Feeds a change of the frontmost application to the reminder, then reads the state.
fn focus_changed() {
    hooks::focus_changed();
    ffi::schedule_once(WAKE_DELAY_SECS, wake_accessibility);
    if PER_WINDOW.get() {
        ffi::watch_focused_window(ffi::frontmost_pid() as u32, window_changed);
    }
    let fast = hold_for_restore();
    let due = REMINDER.with(|r| {
        r.borrow_mut()
            .as_mut()
            .is_some_and(|r| r.focus_changed(now_ms()))
    });
    if due {
        remind();
    } else {
        schedule_probe_in(if fast {
            FAST_DEBOUNCE_SECS
        } else {
            DEBOUNCE_SECS
        });
    }
}

/// With `hud.position = "adhere"`, turns on the accessibility of the app in front, a moment after
/// it came there, when it is a Chromium, Electron or Firefox app, which builds its tree only on
/// demand, so that the caret is there by the time the HUD shows.
fn wake_accessibility() {
    let adhere = STATE.with(|s| {
        s.try_borrow().ok().and_then(|s| {
            s.as_ref()
                .map(|s| s.config.hud.position != HudPosition::Default)
        })
    });
    if adhere != Some(true) {
        return;
    }
    let Some(app) = ffi::frontmost_lazy_accessibility() else {
        return;
    };
    if ffi::wake_accessibility(app, false) {
        WOKEN.set(Some((app.pid, Instant::now())));
        debug::log(|| format!("caret woke the accessibility of {}", ffi::frontmost_exe()));
    }
}

/// Whether the accessibility of the app `pid` was woken within `WAKE_GRACE_SECS`.
fn recently_woken(pid: u64) -> bool {
    WOKEN
        .get()
        .is_some_and(|(woken, at)| woken == pid && at.elapsed().as_secs_f64() < WAKE_GRACE_SECS)
}

/// Debounces a burst of focus / input-source notifications into one probe.
fn schedule_probe() {
    schedule_probe_in(DEBOUNCE_SECS);
}

/// Like `schedule_probe`, after `secs` seconds.
fn schedule_probe_in(secs: f64) {
    STATE.with(|s| {
        let Ok(mut s) = s.try_borrow_mut() else {
            return;
        };
        let Some(state) = s.as_mut() else { return };
        if let Some(old) = state.probe_timer.take() {
            old.cancel();
        }
        state.probe_timer = Some(ffi::schedule(secs, probe_timer_fired));
    });
}

/// Watches for changes of the input source and of the frontmost application.
fn observe_changes() {
    ffi::on_input_source_change(schedule_probe);
    ffi::on_app_activation(focus_changed);
}

/// `switch telemetry` wrote the switch file and sent `SIGUSR1`: applies the file and records the
/// switch in the lock file, where the command reads it back.
fn telemetry_signal() {
    let on = telemetry::file::enabled();
    let idle_secs = STATE.with(|s| {
        s.try_borrow()
            .ok()
            .and_then(|s| s.as_ref().map(|state| state.config.reminder.idle_secs))
    });
    let Some(idle_secs) = idle_secs else { return };
    hooks::set_telemetry(on, idle_secs);
    debug::log(|| format!("telemetry {}", if on { "on" } else { "off" }));
    if let Err(e) = record_instance(on) {
        eprintln!("imetap: {e:#}");
    }
}

/// `daemon reload` sent `SIGHUP`: checks the configuration file, starts a copy of this process to
/// take over, and quits. With an invalid file it keeps running, which the command sees.
fn reload_signal() {
    if let Some(path) = config::config_path()
        && let Err(e) = Config::load(&path)
    {
        eprintln!("imetap: reload refused: {e:#}");
        debug::log(|| format!("reload refused: {e:#}"));
        return;
    }
    if let Err(e) = spawn_replacement() {
        eprintln!("imetap: cannot start the replacement: {e:#}");
        return;
    }
    debug::log(|| "reload: the replacement takes over".to_string());
    if let Some(mtm) = MainThreadMarker::new() {
        NSApplication::sharedApplication(mtm).terminate(None);
    }
}

/// Appends the line of a telemetry event. An onset gets the context read now, and an error the
/// context of its onset.
pub fn log_telemetry(event: Event) {
    STATE.with(|s| {
        let Ok(mut s) = s.try_borrow_mut() else {
            return;
        };
        let Some(state) = s.as_mut() else { return };
        let read = |state: &State| Context {
            exe: ffi::frontmost_exe(),
            snapshot: state.engine.snapshot(),
        };
        let context = match &event {
            Event::Onset(onset) => {
                let context = read(state);
                state.last_onset = Some((onset.id, context.clone()));
                context
            }
            Event::Error(error) => match state.last_onset.take() {
                Some((id, context)) if id == error.onset.id => context,
                _ => read(state),
            },
        };
        if let Err(e) = telemetry::file::append(&telemetry::line(&event, &context)) {
            eprintln!("imetap: {e:#}");
        }
    });
}

/// Shows the HUD, unless it is off, and starts its fade.
fn show_hud(state: &mut State, snapshot: Snapshot) {
    if !state.config.hud.enabled {
        return;
    }
    REMINDER.with(|r| {
        if let Some(r) = r.borrow_mut().as_mut() {
            r.hud_shown(now_ms());
        }
    });
    // A caret lookup still on its way is for an older showing.
    let ask = CARET_ASK.with(|a| {
        a.set(a.get() + 1);
        a.get()
    });
    if state.config.hud.position == HudPosition::Default {
        present(state, snapshot, None);
        return;
    }
    let lazy = ffi::frontmost_lazy_accessibility();
    let ax = ffi::focused_caret(lazy.is_some());
    let origin = ax.and_then(|caret| tag_origin(state.mtm, caret));
    // An app that builds its accessibility tree only on demand is asked again while it builds it.
    let woke = ax.is_none()
        && lazy.is_some_and(|app| {
            let now = ffi::wake_accessibility(app, true);
            if now {
                WOKEN.set(Some((app.pid, Instant::now())));
            }
            now || recently_woken(app.pid)
        });
    // WezTerm, and then Mingkuai's own report, for the apps that tell Accessibility nothing.
    let mingkuai = origin.is_none() && snapshot.ime == Ime::Mingkuai;
    let wezterm = (origin.is_none() && state.config.hud.wezterm_caret)
        .then(ffi::frontmost_wezterm)
        .flatten();
    debug::log(|| {
        format!(
            "caret app={} ax={ax:?} place={origin:?} woke={woke} next: mingkuai={mingkuai} wezterm={}",
            ffi::frontmost_exe(),
            wezterm.is_some()
        )
    });
    if mingkuai || wezterm.is_some() {
        locate_off_main(snapshot, ask, ffi::frontmost_pid(), mingkuai, wezterm);
    } else if woke {
        CARET_RETRY.set(Some((snapshot, ask, ffi::frontmost_pid(), 1)));
        ffi::schedule_once(CARET_RETRY_SECS, retry_caret);
    } else {
        present(state, snapshot, origin);
    }
}

/// Asks Accessibility for the caret once more, for the showing that `show_hud` put off after it
/// woke the accessibility of the app in front. Shows the tag when it found one and the box after
/// the last try, or tries again later.
fn retry_caret() {
    let Some((snapshot, ask, pid, tries)) = CARET_RETRY.take() else {
        return;
    };
    STATE.with(|s| {
        let Ok(mut s) = s.try_borrow_mut() else {
            return;
        };
        let Some(state) = s.as_mut() else { return };
        if CARET_ASK.with(Cell::get) != ask {
            return;
        }
        // The app in front changed in the meantime.
        let ax = ffi::focused_caret(true).filter(|_| ffi::frontmost_pid() == pid);
        let origin = ax.and_then(|caret| tag_origin(state.mtm, caret));
        debug::log(|| format!("caret retry {tries} ax={ax:?} place={origin:?}"));
        let moved = ffi::frontmost_pid() != pid;
        if origin.is_none() && !moved && tries < CARET_RETRIES {
            CARET_RETRY.set(Some((snapshot, ask, pid, tries + 1)));
            ffi::schedule_once(CARET_RETRY_SECS, retry_caret);
        } else {
            present(state, snapshot, origin);
        }
    });
}

/// Shows the tag at `origin`, or the box when there is none, and starts the fade.
fn present(state: &mut State, snapshot: Snapshot, origin: Option<NSPoint>) {
    let running = state.hud.fading() || state.tag.fading();
    let config = &state.config.hud;
    match origin {
        Some(origin) => {
            state.hud.hide();
            state.tag.show_at(config, snapshot, origin);
        }
        None => {
            state.tag.hide();
            state.hud.show(state.mtm, config, snapshot);
        }
    }
    if !running {
        ffi::schedule_once(FADE_STEP_SECS, fade_step);
    }
}

/// What the caret lookup off the main thread found.
enum Found {
    /// The caret that Mingkuai reported, in points from the top-left corner of the primary screen.
    Caret(ScreenRect),
    /// WezTerm's cursor, which the frame of its focused window places on the screen.
    Wezterm(wezterm::Cursor),
    Nothing,
}

/// Asks WezTerm (`wezterm`: its program) and then Mingkuai (when `mingkuai`) for the caret of the
/// app `pid` on a thread of its own, since both talk to another process: `wezterm cli` takes a
/// tenth of a second or more, and a hung server half a second, long enough for macOS to switch the
/// event tap off. The main queue then shows the HUD for showing number `ask`, the tag at the caret
/// or the box, unless another showing came in the meantime.
fn locate_off_main(
    snapshot: Snapshot,
    ask: u64,
    pid: u64,
    mingkuai: bool,
    wezterm: Option<(u64, PathBuf)>,
) {
    thread::spawn(move || {
        let mut errors = Vec::new();
        // WezTerm before Mingkuai: WezTerm tells the input method its cursor only while one types,
        // so the caret that Mingkuai keeps for it is stale after a switch back to it.
        let cursor = wezterm.and_then(|(_, gui)| {
            wezterm::query(&gui, pid as u32)
                .inspect_err(|e| errors.push(format!("wezterm: {e:#}")))
                .ok()
        });
        let reported = (cursor.is_none() && mingkuai)
            .then(|| {
                mingkuai::caret()
                    .inspect_err(|e| errors.push(format!("mingkuai: {e:#}")))
                    .ok()
                    .flatten()
            })
            .flatten()
            .filter(|c| u64::from(c.pid) == pid)
            .map(|c| c.rect);
        let found = match (cursor, reported) {
            (Some(cursor), _) => Found::Wezterm(cursor),
            (None, Some(rect)) => Found::Caret(rect),
            (None, None) => Found::Nothing,
        };
        ffi::run_on_main(move || {
            STATE.with(|s| {
                let Ok(mut s) = s.try_borrow_mut() else {
                    return;
                };
                let Some(state) = s.as_mut() else { return };
                if CARET_ASK.with(Cell::get) != ask {
                    return;
                }
                let (source, caret) = match found {
                    Found::Caret(rect) => ("mingkuai", Some(rect)),
                    Found::Wezterm(cursor) => {
                        let caret = ffi::focused_window_frame(pid).map(|frame| {
                            let scale = cursor.scale_to(f64::from(frame.width()));
                            cursor.on_screen(frame.left, frame.bottom, scale)
                        });
                        ("wezterm", caret)
                    }
                    Found::Nothing => ("fallback", None),
                };
                // The app in front changed while the lookup ran.
                let caret = caret.filter(|_| ffi::frontmost_pid() == pid);
                let origin = caret.and_then(|caret| tag_origin(state.mtm, caret));
                debug::log(|| {
                    format!(
                        "caret source={source} caret={caret:?} place={origin:?} errors={errors:?}"
                    )
                });
                present(state, snapshot, origin);
            });
        });
    });
}

/// One step of the HUD's fade, which arms the next step until the fade is over. There is at most
/// one chain of steps, for the box and the tag together. Showing the HUD again only restarts the
/// fade it steps.
fn fade_step() {
    STATE.with(|s| {
        let Ok(mut s) = s.try_borrow_mut() else {
            return;
        };
        let Some(state) = s.as_mut() else { return };
        let box_due = state.hud.step(&state.config.hud);
        let tag_due = state.tag.step(&state.config.hud);
        if box_due || tag_due {
            ffi::schedule_once(FADE_STEP_SECS, fade_step);
        }
    });
}
