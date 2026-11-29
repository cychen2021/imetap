//! The resident macOS tool: the main run loop, the actions and the reading of the state. The event
//! taps, the hotkeys, the status item and the HUD are in `hooks`, `hotkeys`, `tray` and `hud`.
//!
//! Everything runs on the main run loop, apart from the thread that watches the mode of Mingkuai.

use std::cell::{Cell, RefCell};
use std::thread;

use anyhow::Result;
use objc2::rc::Retained;
use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy, NSStatusItem};
use objc2_foundation::MainThreadMarker;

use super::ffi::{self, Timer};
use super::hooks::{self, HOTKEYS, HUD_PENDING, RETYPE_ENABLED, TAP, start_event_tap};
use super::hud::{FADE_STEP_SECS, Hud, tag_origin};
use super::{
    Engine, claim_pid, exec_bundle, hotkeys, mingkuai, record_instance, repair_autostart, tray,
};
use crate::config::{self, Config, HudPosition};
use crate::daemon_path::spawn_replacement;
use crate::debug;
use crate::hud::MINI_SCALE;
use crate::hud::reminder::{Reminder, now_ms};
use crate::input::retype::Letters;
use crate::input::tap::TapDetector;
use crate::protocol::mingkuai as mingkuai_wire;
use crate::state::{HudRule, Ime, Reading, Snapshot};
use crate::telemetry::{self, Context, Event};

/// How long input-source and focus notifications may settle before the state is read.
const DEBOUNCE_SECS: f64 = 0.25;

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
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
    /// `None` when the reminder is off. The event taps touch it, so it is kept out of `STATE`.
    pub static REMINDER: RefCell<Option<Reminder>> = const { RefCell::new(None) };
    /// The next probe shows the HUD even if nothing changed.
    static REMIND_PENDING: Cell<bool> = const { Cell::new(false) };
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
    let rule = HudRule::new(
        config.hud.on_window_switch,
        config.hud.quiet,
        config.hud.visible_ms(),
    );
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
        })
    });

    start_event_tap();
    observe_changes();
    if mingkuai_wire::enabled() {
        spawn_mingkuai_watcher();
    }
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

/// Reads the state, and shows the HUD as `reading` and the HUD rule decide.
fn probe(reading: Reading) {
    STATE.with(|s| {
        let Ok(mut s) = s.try_borrow_mut() else {
            return;
        };
        let Some(state) = s.as_mut() else { return };
        let snapshot = state.engine.snapshot();
        if read_state(state, snapshot, reading) {
            show_hud(state, snapshot);
        }
    });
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
    probe(Reading::Typed {
        onset,
        now_ms: now_ms(),
    });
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

/// Feeds a change of the frontmost application to the reminder, then reads the state.
fn focus_changed() {
    hooks::focus_changed();
    let due = REMINDER.with(|r| {
        r.borrow_mut()
            .as_mut()
            .is_some_and(|r| r.focus_changed(now_ms()))
    });
    if due {
        remind();
    } else {
        schedule_probe();
    }
}

/// Debounces a burst of focus / input-source notifications into one probe.
fn schedule_probe() {
    STATE.with(|s| {
        let Ok(mut s) = s.try_borrow_mut() else {
            return;
        };
        let Some(state) = s.as_mut() else { return };
        if let Some(old) = state.probe_timer.take() {
            old.cancel();
        }
        state.probe_timer = Some(ffi::schedule(DEBOUNCE_SECS, probe_timer_fired));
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
    state.rule.shown(now_ms());
    let running = state.hud.fading() || state.tag.fading();
    let config = &state.config.hud;
    match config.position {
        HudPosition::Default => state.hud.show(state.mtm, config, snapshot),
        HudPosition::Adhere => {
            let caret = ffi::focused_caret();
            let origin = caret.and_then(|caret| tag_origin(state.mtm, caret));
            debug::log(|| {
                format!(
                    "caret app={} source={} caret={caret:?} place={origin:?}",
                    ffi::frontmost_exe(),
                    if origin.is_some() { "ax" } else { "fallback" }
                )
            });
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
        }
    }
    if !running {
        ffi::schedule_once(FADE_STEP_SECS, fade_step);
    }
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
