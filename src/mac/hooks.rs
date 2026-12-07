//! The Quartz event taps (the macOS counterpart of the Windows hooks), and the thread-local state
//! they touch.
//!
//! The main tap sees keys and clicks: it feeds the Ctrl tap detector and swallows hotkeys. A
//! listen-only tap sees mouse movement, for the reminder and telemetry. Creating a tap needs the
//! Accessibility permission. Until it is granted the creation is retried every few seconds.
//!
//! The taps, their timers and all their state live on a thread of their own with its own run loop
//! (the tap thread). The system holds every key and click until the main tap's callback returns,
//! so the callback must never wait for the main thread, which asks Accessibility, the input
//! sources and Mingkuai and can block for seconds when an app in front hangs. The main thread
//! changes the state only through the public functions here, which hand the change to the tap
//! thread, and the tap thread hands its work back with `ffi::run_on_main`.

use std::cell::{Cell, RefCell};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use super::app::{Action, act_later, log_telemetry, note_activity, typed_key};
use super::ffi::{self, EventTap, RunLoop, TapEvent, Timer};
use super::hotkeys::{self, Hotkey};
use crate::debug;
use crate::hud::reminder::now_ms;
use crate::input::hold::{KeyHold, Reason};
use crate::input::onset::{HudOnset, Press};
use crate::input::retype::{Letter, Retype, Typed};
use crate::input::tap::{Key, Tap, TapDetector};
use crate::telemetry::{self, Telemetry};

const KEYCODE_CTRL_LEFT: i64 = 59;
const KEYCODE_CTRL_RIGHT: i64 = 62;
const KEYCODE_DELETE: i64 = 51;
const KEYCODE_ESCAPE: i64 = 53;
const KEYCODE_RETURN: i64 = 36;
const KEYCODE_TAB: i64 = 48;
const KEYCODE_SPACE: i64 = 49;
const KEYCODE_GRAVE: i64 = 50;
/// The key codes of the keypad keys that type a character (`kVK_ANSI_Keypad*`).
const KEYPAD_KEYCODES: [i64; 16] = [
    65, 67, 69, 75, 78, 81, 82, 83, 84, 85, 86, 87, 88, 89, 91, 92,
];
/// The key codes of the letters A to Z on an ANSI keyboard (`kVK_ANSI_A` and so on). They name
/// key positions, so a replay gives the same letters in any layout.
const LETTER_KEYCODES: [i64; 26] = [
    0, 11, 8, 2, 14, 3, 5, 4, 34, 38, 40, 37, 46, 45, 31, 35, 12, 15, 1, 17, 32, 9, 13, 7, 16, 6,
];

/// The longest keys are held back for a restore of the input state.
const HOLD_TIMEOUT_SECS: f64 = 2.5;

/// The run loop of the tap thread, once `start` has made it.
static TAP_LOOP: OnceLock<RunLoop> = OnceLock::new();
/// A passive showing waits for the next typing key (`hud.quiet`). The main thread sets it after
/// each reading (`set_hud_pending`).
static HUD_PENDING: AtomicBool = AtomicBool::new(false);
/// Activity was handed to the main thread and not yet fed to the reminder there, so more activity
/// need not be handed over.
static ACTIVITY_PENDING: AtomicBool = AtomicBool::new(false);

/// The settings of the taps, from `config.toml` and the telemetry switch.
pub struct TapSettings {
    pub hotkeys: Vec<Hotkey>,
    pub detector: TapDetector,
    pub retype: bool,
    pub retype_pause_ms: u64,
    pub telemetry: bool,
    /// The reminder's idle threshold, which telemetry uses too.
    pub idle_secs: u64,
    /// The pause of the typing onsets of the HUD, `None` when they are off.
    pub hud_onset: Option<u64>,
    /// The reminder is on, so the listen-only tap is needed.
    pub reminder: bool,
}

/// A key event held back while the input state is restored, to be posted afterwards.
#[derive(Debug, Clone, Copy)]
pub struct HeldEvent {
    pub code: u16,
    pub flags: u64,
    pub down: bool,
}

// The state of the tap thread. Only the tap thread touches it.
thread_local! {
    static TAP: RefCell<TapDetector> = RefCell::new(TapDetector::default());
    /// Key presses and releases typed while the input state is restored (`[ime_state]`). Modifier
    /// changes go through, since each held event carries its flags.
    static HOLD: RefCell<KeyHold<HeldEvent>> = RefCell::new(KeyHold::default());
    /// A restore may follow a focus change that came while a modifier was down, so the hold starts
    /// once every modifier is up.
    static HOLD_ARMED: Cell<bool> = const { Cell::new(false) };
    /// Ends a hold of the keys that was never released.
    static HOLD_TIMER: Cell<Option<Timer>> = const { Cell::new(None) };
    /// The app whose restore holds the keys, which they were typed for.
    static HOLD_PID: Cell<u32> = const { Cell::new(0) };
    /// When the keys began to be held, on the clock of `now_ms`, for the debug log.
    static HOLD_SINCE: Cell<u64> = const { Cell::new(0) };
    /// The hotkeys of `config.toml`.
    static HOTKEYS: RefCell<Vec<Hotkey>> = const { RefCell::new(Vec::new()) };
    /// The reminder is on, so the listen-only tap is needed.
    static REMINDER_ON: Cell<bool> = const { Cell::new(false) };
    static MAIN_TAP: Cell<Option<EventTap>> = const { Cell::new(None) };
    /// The timer that ends the wait for a third Ctrl tap.
    static TRIPLE_TIMER: Cell<Option<Timer>> = const { Cell::new(None) };
    /// The listen-only tap that sees mouse movement, for the reminder.
    static ACTIVITY_TAP: Cell<Option<EventTap>> = const { Cell::new(None) };
    /// The letters typed since the last break, which a double tap retypes. Never logged.
    static RETYPE: RefCell<Retype> = RefCell::new(Retype::default());
    static RETYPE_ENABLED: Cell<bool> = const { Cell::new(false) };
    /// A key (code and flags) that resolved a waiting double tap and was held back, to be posted
    /// after the retype.
    static TRAILING: Cell<Option<(u16, u64)>> = const { Cell::new(None) };
    /// The Accessibility prompt has been shown, so retries check silently.
    static PROMPTED: Cell<bool> = const { Cell::new(false) };
    /// `None` when telemetry is off. It is fed with the wall clock of `now_ms`, since the clock
    /// of the tap's events is not documented.
    static TELEMETRY: RefCell<Option<Telemetry>> = const { RefCell::new(None) };
    /// `None` unless the HUD shows on typing onsets (`hud.on_typing_onset`). On the clock of
    /// `now_ms`, like telemetry.
    static HUD_ONSET: RefCell<Option<HudOnset>> = const { RefCell::new(None) };
    /// When the last double tap, or the first tap of one, was recognised, on the clock of `now_ms`.
    static LAST_TAP_AT: Cell<u64> = const { Cell::new(0) };
}

/// Starts the tap thread with `settings`, and creates the taps there. Called once, on the main
/// thread.
pub fn start(settings: TapSettings) {
    let run_loop = ffi::spawn_run_loop("event tap", move || {
        HOTKEYS.with(|h| *h.borrow_mut() = settings.hotkeys);
        TAP.with(|t| *t.borrow_mut() = settings.detector);
        RETYPE_ENABLED.with(|r| r.set(settings.retype));
        RETYPE.with(|r| r.borrow_mut().set_pause_ms(settings.retype_pause_ms));
        REMINDER_ON.with(|r| r.set(settings.reminder));
        apply_telemetry(settings.telemetry, settings.idle_secs);
        HUD_ONSET.with(|o| {
            *o.borrow_mut() = settings.hud_onset.map(|secs| HudOnset::new(secs, now_ms()));
        });
        start_event_tap();
    });
    if TAP_LOOP.set(run_loop).is_err() {
        eprintln!("imetap: the event tap was started twice");
    }
}

/// Runs `job` on the tap thread, after the jobs handed over before it.
fn on_tap_thread(job: impl FnOnce() + Send + 'static) {
    match TAP_LOOP.get() {
        Some(run_loop) => run_loop.perform(job),
        None => eprintln!("imetap: the event tap is not started"),
    }
}

/// Creates the main tap, and the listen-only one when the reminder or telemetry is on.
fn start_event_tap() {
    let events = [
        ffi::LEFT_MOUSE_DOWN,
        ffi::RIGHT_MOUSE_DOWN,
        ffi::OTHER_MOUSE_DOWN,
        ffi::KEY_DOWN,
        ffi::KEY_UP,
        ffi::FLAGS_CHANGED,
    ];
    let Some(tap) = ffi::create_event_tap(false, false, &events, on_event) else {
        // Not trusted yet: show the system prompt once and try again in a few seconds. Prompting
        // on every retry would pop the dialog up every few seconds until the user grants access.
        ffi::ensure_accessibility(!PROMPTED.with(|p| p.replace(true)));
        ffi::schedule_once(3.0, start_event_tap);
        return;
    };
    MAIN_TAP.with(|t| t.set(Some(tap)));
    tap.attach();
    if REMINDER_ON.with(Cell::get) || telemetry_enabled() {
        start_activity_tap();
    }
}

/// A listen-only tap for mouse movement, kept apart from the main tap so that the flood of moves
/// never waits on the hotkey logic. Keys and clicks reach the reminder and telemetry through the
/// main tap.
fn start_activity_tap() {
    if ACTIVITY_TAP.with(Cell::get).is_some() {
        return;
    }
    let events = [
        ffi::MOUSE_MOVED,
        ffi::LEFT_MOUSE_DRAGGED,
        ffi::RIGHT_MOUSE_DRAGGED,
        ffi::OTHER_MOUSE_DRAGGED,
        ffi::SCROLL_WHEEL,
    ];
    let Some(tap) = ffi::create_event_tap(true, true, &events, on_activity) else {
        eprintln!("imetap: cannot watch the mouse for the reminder");
        return;
    };
    ACTIVITY_TAP.with(|t| t.set(Some(tap)));
    tap.attach();
}

fn on_activity(event: &TapEvent) -> bool {
    if event.kind == TapEvent::DISABLED {
        if let Some(tap) = ACTIVITY_TAP.with(Cell::get) {
            tap.enable();
        }
    } else {
        activity();
        telemetry(|t| {
            t.mouse(now_ms());
            None
        });
    }
    true
}

/// Handles an event of the main tap. Returns false to swallow it.
fn on_event(event: &TapEvent) -> bool {
    if event.kind == TapEvent::DISABLED {
        // The system switches a slow tap off. Switch it back on.
        if let Some(tap) = MAIN_TAP.with(Cell::get) {
            tap.enable();
        }
        return true;
    }
    activity();
    let (flags, code, now) = (event.flags, event.keycode, event.time_ms);
    match event.kind {
        ffi::FLAGS_CHANGED => {
            if code == KEYCODE_CTRL_LEFT || code == KEYCODE_CTRL_RIGHT {
                let down = flags & ffi::FLAG_CONTROL != 0;
                let tap = TAP.with(|t| {
                    let mut t = t.borrow_mut();
                    if down {
                        t.key_down(Key::Ctrl, now)
                    } else {
                        t.key_up(Key::Ctrl, now)
                    }
                });
                retype(|r| {
                    r.tap(tap, now);
                    r.key(Typed::Ctrl { down }, now);
                });
                if down {
                    telemetry(|t| t.key(telemetry::Key::Ctrl, now_ms()));
                }
                on_tap(tap);
            } else {
                let tap = TAP.with(|t| t.borrow_mut().key_down(Key::Other, now));
                retype(|r| {
                    r.tap(tap, now);
                    r.key(Typed::Break, now);
                });
                telemetry(|t| t.key(telemetry::Key::Other, now_ms()));
                on_tap(tap);
            }
            // Shift, Ctrl, Option, Command and Caps Lock type nothing alone.
            hud_onset(|o| o.key(Press::Modifier, now_ms()));
            let modifiers = ffi::FLAG_SHIFT | ffi::FLAG_CONTROL | ffi::FLAG_ALT | ffi::FLAG_COMMAND;
            if flags & modifiers == 0 && HOLD_ARMED.with(|a| a.replace(false)) {
                HOLD.with(|h| h.borrow_mut().begin(Reason::Restore));
            }
        }
        ffi::KEY_DOWN => {
            let tap = TAP.with(|t| t.borrow_mut().key_down(Key::Other, now));
            let hit = HOTKEYS.with(|h| hotkeys::find(&h.borrow(), code, flags));
            // macOS has no key hold. A key that resolves a waiting double tap would reach the app
            // before the retype, so it is held back and posted after the retyped letters. Not while
            // secure input is on: the system refuses posted keys then, so a held key would be lost.
            let mut held = false;
            retype(|r| {
                r.tap(tap, now);
                held = tap == Tap::Double && hit.is_none() && r.has_taken() && !ffi::secure_input();
                r.key(typed(code, flags), now);
            });
            if held {
                TRAILING.with(|t| t.set(Some((code as u16, flags))));
            }
            telemetry(|t| t.key(telemetry_key(code, flags), now_ms()));
            hud_key(code, flags);
            on_tap(tap);
            if let Some(ime) = hit {
                act_later(Action::Set(ime));
                // Swallow the shortcut so the frontmost app never sees it.
                return false;
            }
            if held {
                return false;
            }
            if hold(code, flags, true) {
                return false;
            }
        }
        ffi::KEY_UP => {
            if hold(code, flags, false) {
                return false;
            }
        }
        ffi::LEFT_MOUSE_DOWN | ffi::RIGHT_MOUSE_DOWN | ffi::OTHER_MOUSE_DOWN => {
            let tap = TAP.with(|t| t.borrow_mut().pointer());
            // A click may move the caret, so it ends the run of letters.
            retype(|r| {
                r.tap(tap, now);
                r.clear();
            });
            telemetry(|t| {
                t.click(now_ms());
                None
            });
            hud_onset(|o| {
                o.click(now_ms());
                false
            });
            on_tap(tap)
        }
        _ => {}
    }
    true
}

/// Feeds key or mouse activity to the reminder on the main thread. The flood of mouse moves is
/// handed over once until the main thread has taken it.
fn activity() {
    if !ACTIVITY_PENDING.swap(true, Ordering::Relaxed) {
        ffi::run_on_main(|| {
            ACTIVITY_PENDING.store(false, Ordering::Relaxed);
            note_activity();
        });
    }
}

/// Offers a key event to the hold. Returns true when it is held, so the tap swallows it. The keys
/// the system acts on itself always go through, since a key posted to the app later never reaches
/// the system. All keys go through while secure input is on (a password field), since the system
/// refuses posted keys then, and a held key would be lost.
fn hold(code: i64, flags: u64, down: bool) -> bool {
    if system_key(code, flags) || ffi::secure_input() {
        return false;
    }
    let event = HeldEvent {
        code: code as u16,
        flags,
        down,
    };
    HOLD.with(|h| h.borrow_mut().capture(event))
}

/// Whether a key is one of the system's own shortcuts: Command+Tab and Command+` switch apps and
/// windows, and Command+Space and Control+Space open Spotlight and switch the input source.
fn system_key(code: i64, flags: u64) -> bool {
    let command = flags & ffi::FLAG_COMMAND != 0;
    let control = flags & ffi::FLAG_CONTROL != 0;
    match code {
        KEYCODE_TAB | KEYCODE_GRAVE => command,
        KEYCODE_SPACE => command || control,
        _ => false,
    }
}

/// Sorts a key press for the run of letters to retype.
fn typed(code: i64, flags: u64) -> Typed {
    if flags & (ffi::FLAG_SHIFT | ffi::FLAG_ALT | ffi::FLAG_COMMAND) != 0 {
        Typed::Break
    } else if LETTER_KEYCODES.contains(&code) {
        Typed::Letter(Letter {
            vk: code as u32,
            scan: 0,
        })
    } else if code == KEYCODE_DELETE {
        Typed::Backspace
    } else {
        Typed::Break
    }
}

/// Feeds the run of letters to retype, when that is on.
fn retype(update: impl FnOnce(&mut Retype)) {
    if RETYPE_ENABLED.with(Cell::get) {
        RETYPE.with(|r| update(&mut r.borrow_mut()));
    }
}

/// The frontmost app changed, which ends the run of letters and is a break for telemetry. macOS
/// tells of no focus change inside an app, so telemetry never sees one. It also ends the hold for
/// the app before, so that keys typed from now on are not posted there. The main thread calls it
/// first, before it asks Accessibility about the new app, which can take long.
pub fn focus_changed() {
    on_tap_thread(|| {
        end_hold();
        retype(Retype::clear);
        telemetry(|t| {
            t.focus(true, now_ms());
            None
        });
    });
}

/// Sets whether a passive showing of the HUD waits for the next typing key (`hud.quiet`).
pub fn set_hud_pending(pending: bool) {
    HUD_PENDING.store(pending, Ordering::Relaxed);
}

/// Holds the keys typed from now on for a restore of the input state in the app `pid`, or holds
/// none with `None`. Keys held for the app before go there first. While a modifier is down the
/// keys of a shortcut in progress go through, and the hold starts once every modifier is up
/// (Command+` switches windows while Command is still held). The hold ends with `release_hold`,
/// or after `HOLD_TIMEOUT_SECS`.
pub fn hold_for(pid: Option<u32>) {
    on_tap_thread(move || {
        end_hold();
        let Some(pid) = pid else { return };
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
        HOLD_TIMER.set(Some(ffi::schedule(HOLD_TIMEOUT_SECS, end_hold)));
    });
}

/// Ends the hold of the keys and posts them, in order, to the app they were typed for. The probe
/// calls it once the state is restored.
pub fn release_hold() {
    on_tap_thread(end_hold);
}

/// Ends the hold on the tap thread: for `release_hold`, the timer when the restore takes too long,
/// and a focus change before it holds the keys for the next app.
fn end_hold() {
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

/// Sorts a key press for the typing onsets of the HUD. A key that types a character is typing,
/// unless Command, Control or Option makes it a shortcut.
fn hud_press(code: i64, flags: u64) -> Press {
    let printable = ((0..=50).contains(&code) && code != KEYCODE_RETURN && code != KEYCODE_TAB)
        || KEYPAD_KEYCODES.contains(&code);
    if printable && flags & (ffi::FLAG_COMMAND | ffi::FLAG_CONTROL | ffi::FLAG_ALT) == 0 {
        Press::Typing
    } else {
        Press::Other
    }
}

/// Feeds the typing onsets of the HUD, when they are on. Returns true for an onset that shows the
/// HUD.
fn hud_onset(update: impl FnOnce(&mut HudOnset) -> bool) -> bool {
    HUD_ONSET.with(|o| o.borrow_mut().as_mut().is_some_and(update))
}

/// Handles a key press for the HUD: a typing onset (`hud.on_typing_onset`), or a typing key while
/// a showing waits for one (`hud.quiet`), reads the state once the tap callback returns, once for
/// both.
fn hud_key(code: i64, flags: u64) {
    let pending = HUD_PENDING.load(Ordering::Relaxed);
    if !pending && HUD_ONSET.with(|o| o.borrow().is_none()) {
        return;
    }
    let press = hud_press(code, flags);
    let onset = hud_onset(|o| o.key(press, now_ms()));
    if onset || (press == Press::Typing && pending) {
        // Further keys need not ask until the main thread has read the state.
        HUD_PENDING.store(false, Ordering::Relaxed);
        ffi::run_on_main(move || typed_key(onset));
    }
}

/// Sorts a key press for telemetry. A letter with Command, Control or Option held is a shortcut,
/// not typing.
fn telemetry_key(code: i64, flags: u64) -> telemetry::Key {
    if flags & (ffi::FLAG_COMMAND | ffi::FLAG_CONTROL | ffi::FLAG_ALT) != 0 {
        telemetry::Key::Other
    } else if LETTER_KEYCODES.contains(&code) {
        telemetry::Key::Letter
    } else if code == KEYCODE_DELETE {
        telemetry::Key::Backspace
    } else if code == KEYCODE_ESCAPE {
        telemetry::Key::Esc
    } else {
        telemetry::Key::Other
    }
}

/// Feeds telemetry, when it is on, and logs what it reports once the tap callback returns.
fn telemetry(update: impl FnOnce(&mut Telemetry) -> Option<telemetry::Event>) {
    if let Some(event) = TELEMETRY.with(|t| t.borrow_mut().as_mut().and_then(update)) {
        ffi::run_on_main(move || log_telemetry(event));
    }
}

/// Turns telemetry on or off. `idle_secs` is the reminder's idle threshold.
pub fn set_telemetry(on: bool, idle_secs: u64) {
    on_tap_thread(move || apply_telemetry(on, idle_secs));
}

/// `set_telemetry` on the tap thread.
fn apply_telemetry(on: bool, idle_secs: u64) {
    TELEMETRY.with(|t| *t.borrow_mut() = on.then(|| Telemetry::new(idle_secs, now_ms())));
    // Telemetry needs the mouse, to tell an idle computer from a pause in typing.
    if on && MAIN_TAP.with(Cell::get).is_some() {
        start_activity_tap();
    }
}

/// Whether telemetry is on in this process.
fn telemetry_enabled() -> bool {
    TELEMETRY.with(|t| t.borrow().is_some())
}

/// The action of a double tap: retype the run of letters it took, or just toggle.
fn toggle_action() -> Action {
    let letters = RETYPE.with(|r| r.borrow_mut().take_for_toggle());
    let trailing = TRAILING.with(Cell::take);
    let at = LAST_TAP_AT.with(Cell::get);
    telemetry(|t| t.double_tap(!letters.is_empty(), at));
    if letters.is_empty() && trailing.is_none() {
        Action::Toggle
    } else {
        Action::Retype {
            letters: Box::new(letters),
            trailing,
        }
    }
}

/// Notes the time of a tap that ends a double tap, for telemetry, then acts on it.
fn on_tap(tap: Tap) {
    if matches!(tap, Tap::Pending | Tap::Double) {
        LAST_TAP_AT.with(|t| t.set(now_ms()));
    }
    act_on_tap(tap);
}

/// Acts on a recognised tap: a double tap toggles, a triple tap shows the HUD, and a pending
/// double tap arms the timer that waits for a third. It does not note the tap's time, so when the
/// timer that ends the wait for a third tap calls it, the double tap keeps the time of its second
/// tap.
fn act_on_tap(tap: Tap) {
    match tap {
        Tap::None => {}
        Tap::Pending => {
            if let Some(old) = TRIPLE_TIMER.with(Cell::take) {
                old.cancel();
            }
            let wait = TAP.with(|t| t.borrow().triple_ms()) as f64 / 1000.0;
            let timer = ffi::schedule(wait, triple_timer_fired);
            TRIPLE_TIMER.with(|t| t.set(Some(timer)));
        }
        Tap::Double => act_later(toggle_action()),
        Tap::Triple => act_later(Action::Show),
    }
}

fn triple_timer_fired() {
    TRIPLE_TIMER.with(|t| t.set(None));
    act_on_tap(TAP.with(|t| t.borrow_mut().expire()));
}
