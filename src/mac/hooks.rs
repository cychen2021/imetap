//! The Quartz event taps (the macOS counterpart of the Windows hooks), and the thread-local state
//! they touch.
//!
//! The main tap sees keys and clicks: it feeds the Ctrl tap detector and swallows hotkeys. A
//! listen-only tap sees mouse movement, for the reminder and telemetry. Creating a tap needs the Accessibility
//! permission. Until it is granted the creation is retried every few seconds. The callbacks only
//! try to borrow `app::STATE` (`try_borrow_mut`), so they never collide with a borrow of it.

use std::cell::{Cell, RefCell};
use std::mem;
use std::sync::{LazyLock, Mutex, MutexGuard};

use super::app::{Action, REMINDER, act_later, log_telemetry, note_activity, typed_key};
use super::ffi::{self, EventTap, TapEvent, Timer};
use super::hotkeys::{self, Hotkey};
use super::watchdog;
use crate::debug;
use crate::hud::reminder::now_ms;
use crate::input::hold::{KeyHold, Reason, TAP_HOLD_MS};
use crate::input::retype::{Letter, Retype, Typed};
use crate::input::tap::{Key, Tap, TapDetector};
use crate::input::typing_start::{HudTypingStart, Press};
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

/// A key event held back while a double tap is applied or the input state is restored, to be
/// posted afterwards.
#[derive(Debug, Clone, Copy)]
pub struct HeldEvent {
    pub code: u16,
    pub flags: u64,
    pub down: bool,
}

/// Keys held back, and the app they were typed for (set for restores only).
#[derive(Default)]
struct Held {
    keys: KeyHold<HeldEvent>,
    pid: u32,
}

/// Key presses and releases typed while a double tap is applied (`tap.hold_input`) or the input
/// state is restored (`[ime_state]`). Modifier changes go through, since each held event carries
/// its flags. The main thread holds and replays
/// them, and the watchdog replays them before it switches the tap off, so that keys that then go
/// straight to the app never overtake them.
static HOLD: LazyLock<Mutex<Held>> = LazyLock::new(Mutex::default);

fn held() -> MutexGuard<'static, Held> {
    HOLD.lock().unwrap_or_else(|e| e.into_inner())
}

/// Sets the app that the keys held from now on are typed for.
pub fn set_hold_pid(pid: u32) {
    held().pid = pid;
}

/// Starts holding the keys for a restore.
pub fn begin_hold() {
    held().keys.begin(Reason::Restore);
}

/// Releases the hold of a restore. Once nothing else holds the keys, gives the app they were typed
/// for (0 when none is known) and the held keys, in order.
pub fn take_restored() -> (u32, Vec<HeldEvent>) {
    let mut held = held();
    // The app set for a hold that has not started stays set.
    if !held.keys.is_active() {
        return (0, Vec::new());
    }
    held.keys.release(Reason::Restore);
    drain(&mut held)
}

/// Ends every hold, whatever its reason, and gives the keys like `take_restored`.
pub fn take_held() -> (u32, Vec<HeldEvent>) {
    let mut held = held();
    if !held.keys.is_active() {
        return (0, Vec::new());
    }
    held.keys.release_all();
    drain(&mut held)
}

fn drain(held: &mut Held) -> (u32, Vec<HeldEvent>) {
    if held.keys.waits() {
        return (0, Vec::new());
    }
    let pid = mem::take(&mut held.pid);
    let keys = held.keys.take();
    held.keys.stop();
    (pid, keys)
}

/// Holds the keys typed from now on until the double tap has been applied, so that they reach the
/// app in the new mode. The wait for a third tap is part of it, since the key that ends that wait
/// is the first one typed in the new mode.
fn begin_tap_hold() {
    if !TAPS_HOLD.get() {
        return;
    }
    held().keys.begin(Reason::Tap);
    let timer = ffi::schedule(f64::from(TAP_HOLD_MS) / 1000.0, release_tap_hold);
    if let Some(old) = TAP_HOLD_TIMER.replace(Some(timer)) {
        old.cancel();
    }
}

/// Releases the hold of a double tap and posts the keys, unless a restore still holds them. The
/// timer calls it when applying the double tap takes too long.
pub fn release_tap_hold() {
    if let Some(timer) = TAP_HOLD_TIMER.take() {
        timer.cancel();
    }
    let (pid, keys) = {
        let mut held = held();
        if !held.keys.is_active() {
            return;
        }
        held.keys.release(Reason::Tap);
        drain(&mut held)
    };
    post_held(pid, &keys);
}

/// Posts held keys, in order, to the app `pid`, or to the app in front when it is 0.
pub fn post_held(pid: u32, keys: &[HeldEvent]) {
    for key in keys {
        let to = (pid != 0).then_some(pid);
        if let Err(e) = ffi::post_key_event(key.code, key.flags, key.down, to) {
            eprintln!("imetap: {e:#}");
        }
    }
}

thread_local! {
    pub static TAP: RefCell<TapDetector> = RefCell::new(TapDetector::default());
    /// A restore may follow a focus change that came while a modifier was down, so the hold starts
    /// once every modifier is up.
    pub static HOLD_ARMED: Cell<bool> = const { Cell::new(false) };
    /// The hotkeys of `config.toml`.
    pub static HOTKEYS: RefCell<Vec<Hotkey>> = const { RefCell::new(Vec::new()) };
    static MAIN_TAP: Cell<Option<EventTap>> = const { Cell::new(None) };
    /// The timer that ends the wait for a third Ctrl tap.
    static TRIPLE_TIMER: Cell<Option<Timer>> = const { Cell::new(None) };
    /// The listen-only tap that sees mouse movement, for the reminder.
    static ACTIVITY_TAP: Cell<Option<EventTap>> = const { Cell::new(None) };
    /// The letters typed since the last break, which a double tap retypes. Never logged.
    static RETYPE: RefCell<Retype> = RefCell::new(Retype::default());
    pub static RETYPE_ENABLED: Cell<bool> = const { Cell::new(false) };
    /// Whether double taps hold keys (`tap.hold_input`).
    pub static TAPS_HOLD: Cell<bool> = const { Cell::new(false) };
    /// The timer that ends a hold of a double tap that was never released.
    static TAP_HOLD_TIMER: Cell<Option<Timer>> = const { Cell::new(None) };
    /// A key (code and flags) that resolved a waiting double tap and was held back, to be posted
    /// after the retype.
    static TRAILING: Cell<Option<(u16, u64)>> = const { Cell::new(None) };
    /// The key of `TRAILING`, whose repeats and release are swallowed until it has been posted.
    static SWALLOWED: Cell<Option<u16>> = const { Cell::new(None) };
    /// The Accessibility prompt has been shown, so retries check silently.
    static PROMPTED: Cell<bool> = const { Cell::new(false) };
    /// `None` when telemetry is off. It is fed with the wall clock of `now_ms`, since the clock
    /// of the tap's events is not documented.
    static TELEMETRY: RefCell<Option<Telemetry>> = const { RefCell::new(None) };
    /// `None` unless the HUD shows on typing starts (`hud.on_typing_start`). On the clock of
    /// `now_ms`, like telemetry.
    static HUD_TYPING_START: RefCell<Option<HudTypingStart>> = const { RefCell::new(None) };
    /// A passive showing waits for the next typing key (`hud.wait_for_typing`). The main thread sets it
    /// after each reading.
    pub static HUD_PENDING: Cell<bool> = const { Cell::new(false) };
    /// When the last double tap, or the first tap of one, was recognised, on the clock of `now_ms`.
    static LAST_TAP_AT: Cell<u64> = const { Cell::new(0) };
}

/// Creates the main tap, and the listen-only one when the reminder or telemetry is on.
pub fn start_event_tap() {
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
    watchdog::start(tap, telemetry_enabled());
    if REMINDER.with(|r| r.borrow().is_some()) || telemetry_enabled() {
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
        note_activity();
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
        // The system switches a slow tap off. Switch it back on, unless the watchdog keeps it off
        // while the main thread is stuck.
        if let Some(tap) = MAIN_TAP.with(Cell::get).filter(|_| !watchdog::tap_off()) {
            tap.enable();
        }
        return true;
    }
    note_activity();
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
                    let before = debug::enabled().then(|| r.describe(now));
                    r.tap(tap, now);
                    r.key(Typed::Ctrl { down }, now);
                    if let Some(before) = before.filter(|_| tap != Tap::None) {
                        let after = r.describe(now);
                        ffi::run_on_main(move || {
                            debug::log(|| format!("ctrl {tap:?} at={now} run {before} -> {after}"))
                        });
                    }
                });
                if down {
                    telemetry(|t| t.key(telemetry::Key::Ctrl, now_ms()));
                }
                on_tap(tap);
            } else {
                let tap = TAP.with(|t| t.borrow_mut().key_down(Key::Other, now));
                retype(|r| {
                    r.tap(tap, now);
                    r.key(Typed::Other, now);
                });
                telemetry(|t| t.key(telemetry::Key::Other, now_ms()));
                on_tap(tap);
            }
            // Shift, Ctrl, Option, Command and Caps Lock type nothing alone.
            hud_typing_start(|o| o.key(Press::Modifier, now_ms()));
            let modifiers = ffi::FLAG_SHIFT | ffi::FLAG_CONTROL | ffi::FLAG_ALT | ffi::FLAG_COMMAND;
            if flags & modifiers == 0 && HOLD_ARMED.with(|a| a.replace(false)) {
                begin_hold();
            }
        }
        ffi::KEY_DOWN => {
            // A repeat of the held-back key would get there before the retyped letters.
            if SWALLOWED.get() == Some(code as u16) {
                return false;
            }
            let tap = TAP.with(|t| t.borrow_mut().key_down(Key::Other, now));
            let hit = HOTKEYS.with(|h| hotkeys::find(&h.borrow(), code, flags));
            // A key that resolves a waiting double tap must reach the app after the retype, so it
            // is kept apart from the hold and posted after the retyped letters. Not while secure
            // input is on: the system refuses posted keys then, so a held key would be lost.
            let mut held = false;
            retype(|r| {
                r.tap(tap, now);
                held = tap == Tap::Double && hit.is_none() && r.has_taken() && !ffi::secure_input();
                r.key(typed(code, flags), now);
            });
            if held {
                TRAILING.with(|t| t.set(Some((code as u16, flags))));
                SWALLOWED.set(Some(code as u16));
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
            if SWALLOWED.get() == Some(code as u16) {
                return false;
            }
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
            hud_typing_start(|o| {
                o.click(now_ms());
                false
            });
            on_tap(tap)
        }
        _ => {}
    }
    true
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
    held().keys.capture(event)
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
        Typed::Other
    } else if LETTER_KEYCODES.contains(&code) {
        Typed::Letter(Letter {
            vk: code as u32,
            scan: 0,
        })
    } else if code == KEYCODE_DELETE {
        Typed::Backspace
    } else {
        Typed::Other
    }
}

/// Sets the pause that ends a run of letters to retype.
pub fn set_retype_pause(ms: u64) {
    RETYPE.with(|r| r.borrow_mut().set_pause_ms(ms));
}

/// Feeds the run of letters to retype, when that is on.
fn retype(update: impl FnOnce(&mut Retype)) {
    if RETYPE_ENABLED.with(Cell::get) {
        RETYPE.with(|r| update(&mut r.borrow_mut()));
    }
}

/// The frontmost app changed, which ends the run of letters and is a break for telemetry. macOS
/// tells of no focus change inside an app, so telemetry never sees one.
pub fn focus_changed() {
    retype(Retype::clear);
    telemetry(|t| {
        t.focus(true, now_ms());
        None
    });
}

/// Sorts a key press for the typing starts of the HUD. A key that types a character is typing,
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

/// Feeds the typing starts of the HUD, when they are on. Returns true for a typing start that shows
/// the HUD.
fn hud_typing_start(update: impl FnOnce(&mut HudTypingStart) -> bool) -> bool {
    HUD_TYPING_START.with(|o| o.borrow_mut().as_mut().is_some_and(update))
}

/// Handles a key press for the HUD: a typing start (`hud.on_typing_start`), or a typing key while
/// a showing waits for one (`hud.wait_for_typing`), reads the state once the tap callback returns, once for
/// both.
fn hud_key(code: i64, flags: u64) {
    let pending = HUD_PENDING.with(Cell::get);
    if !pending && HUD_TYPING_START.with(|o| o.borrow().is_none()) {
        return;
    }
    let press = hud_press(code, flags);
    let typing_start = hud_typing_start(|o| o.key(press, now_ms()));
    if typing_start || (press == Press::Typing && pending) {
        // Further keys need not ask until the main thread has read the state.
        HUD_PENDING.with(|p| p.set(false));
        ffi::run_on_main(move || typed_key(typing_start));
    }
}

/// Turns the typing starts of the HUD on with a pause of `pause_secs`, or off with `None`.
pub fn set_hud_typing_start(pause_secs: Option<u64>) {
    HUD_TYPING_START
        .with(|o| *o.borrow_mut() = pause_secs.map(|secs| HudTypingStart::new(secs, now_ms())));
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

/// The key held back for a retype has been posted, so its events pass again.
pub fn trailing_posted() {
    SWALLOWED.set(None);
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
        begin_tap_hold();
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
