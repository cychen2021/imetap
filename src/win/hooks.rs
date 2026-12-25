//! The keyboard, mouse and WinEvent hooks, and the thread-local state they touch.
//!
//! The hook procedures run on the message thread for every input event, so they stay trivial: they
//! update the state below and post messages to the main window. They never borrow `app::APP`, so a
//! hook can never collide with a borrow of it.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::sync::Mutex;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::time::Instant;

use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetForegroundWindow, GetWindowThreadProcessId, HHOOK, KBDLLHOOKSTRUCT,
    MSLLHOOKSTRUCT, PostMessageW, SetTimer, SetWindowsHookExW, UnhookWindowsHookEx, WH_KEYBOARD_LL,
    WH_MOUSE_LL, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN, WM_MBUTTONDOWN, WM_RBUTTONDOWN,
    WM_SYSKEYDOWN, WM_SYSKEYUP, WM_XBUTTONDOWN,
};

use super::app::{
    TIMER_HOLD, WM_PASSIVE, WM_REMIND, WM_TAP, WM_TAP_PENDING, WM_TELEMETRY, WM_TRIPLE_TAP,
    WM_TYPED,
};
use crate::config::Config;
use crate::hud::reminder::{Reminder, now_ms};
use crate::ime_state::{HoldHint, Platform};
use crate::input::hold::{HeldKey, KeyHold, Reason};
use crate::input::onset::{HudOnset, Press};
use crate::input::retype::{Letter, Retype, Typed};
use crate::input::tap::{Key, Tap, TapDetector};
use crate::telemetry::{self, Telemetry};

/// The longest keys are held back. A retype reads the focus and the mode first, so it takes longer
/// than a plain toggle.
pub(super) const HOLD_TIMEOUT_MS: u32 = 1500;
/// The longest keys are held back for a restore of the input state, which may wait for the
/// modifiers to be released and for Microsoft Pinyin to show its mode.
const RESTORE_HOLD_TIMEOUT_MS: u32 = 2500;
/// Shift, Ctrl, Alt and Win, either side.
const HELD_MODIFIER_VKS: [i32; 5] = [0x10, 0x11, 0x12, 0x5B, 0x5C];

const VK_BACK: u32 = 0x08;
const VK_ESCAPE: u32 = 0x1B;
/// The most telemetry events that wait for the window. More are dropped.
const TELEMETRY_QUEUE: usize = 16;
const VK_LCONTROL: u32 = 0xA2;
const VK_RCONTROL: u32 = 0xA3;
/// Shift, Alt and Win, left and right.
const MODIFIER_VKS: [u32; 6] = [0xA0, 0xA1, 0xA4, 0xA5, 0x5B, 0x5C];
/// Shift, Ctrl, Alt, Win (each both sides and either) and Caps Lock, which type nothing alone.
const SILENT_VKS: [u32; 12] = [
    0x10, 0x11, 0x12, 0x14, 0xA0, 0xA1, 0xA2, 0xA3, 0xA4, 0xA5, 0x5B, 0x5C,
];
/// Ctrl, Alt and Win, which turn a letter into a shortcut.
const SHORTCUT_VKS: [i32; 4] = [0x11, 0x12, 0x5B, 0x5C];

const EVENT_SYSTEM_FOREGROUND: u32 = 0x0003;
const EVENT_OBJECT_FOCUS: u32 = 0x8005;
const EVENT_OBJECT_IME_CHANGE: u32 = 0x8029;
const WINEVENT_OUTOFCONTEXT: u32 = 0;
const LLKHF_EXTENDED: u32 = 0x01;
const LLKHF_INJECTED: u32 = 0x10;
const LLMHF_INJECTED: u32 = 0x01;

/// The window whose restore ran out of time after the user had started typing there, 0 for none.
/// The worker drops that restore, so that the input state does not change in the middle of a word.
pub static RESTORE_GIVEN_UP: AtomicIsize = AtomicIsize::new(0);

thread_local! {
    pub static TAP: RefCell<TapDetector> = RefCell::new(TapDetector::default());
    /// The main window, as an integer handle.
    pub static MAIN: Cell<isize> = const { Cell::new(0) };
    pub static TAP_ENABLED: Cell<bool> = const { Cell::new(false) };
    /// When the hold of the last double tap started, `None` when that tap held no keys.
    pub static TAP_HOLD_AT: Cell<Option<Instant>> = const { Cell::new(None) };
    /// Keys typed while a double tap or a restore of the input state is applied.
    pub static HOLD: RefCell<KeyHold> = RefCell::new(KeyHold::default());
    /// The foreground window whose restore holds the keys, 0 for none.
    pub static RESTORE_HOLD_WINDOW: Cell<isize> = const { Cell::new(0) };
    /// The next debounced read is for a window where a restore may follow, so it comes sooner.
    pub static FAST_READ: Cell<bool> = const { Cell::new(false) };
    pub static HOLD_ENABLED: Cell<bool> = const { Cell::new(false) };
    /// The letters typed since the last break, which a double tap retypes. Never logged.
    pub static RETYPE: RefCell<Retype> = RefCell::new(Retype::default());
    pub static RETYPE_ENABLED: Cell<bool> = const { Cell::new(false) };
    /// `None` unless the HUD shows on typing onsets (`hud.on_typing_start`).
    static HUD_ONSET: RefCell<Option<HudOnset>> = const { RefCell::new(None) };
    /// A passive showing waits for the next typing key (`hud.wait_for_typing`). The window sets it after
    /// each reading.
    pub static HUD_PENDING: Cell<bool> = const { Cell::new(false) };
    /// `None` when telemetry is off.
    static TELEMETRY: RefCell<Option<Telemetry>> = const { RefCell::new(None) };
    /// Telemetry events waiting for the window, which hands them to the worker.
    pub static TELEMETRY_EVENTS: RefCell<VecDeque<(telemetry::Event, isize)>> =
        RefCell::new(VecDeque::with_capacity(TELEMETRY_QUEUE));
    /// When the second tap of the last double tap was released, in the hooks' clock.
    static LAST_TAP_AT: Cell<u64> = const { Cell::new(0) };
    /// `None` when the reminder is off.
    pub static REMINDER: RefCell<Option<Reminder>> = const { RefCell::new(None) };
    /// The last check found focus outside a text field, so focus events, key presses and clicks
    /// trigger a new one.
    pub static WAIT_FOR_TEXT: Cell<bool> = const { Cell::new(false) };
    /// The next debounced read shows the HUD even if nothing changed.
    pub static REMIND_PENDING: Cell<bool> = const { Cell::new(false) };
}

/// Where a focus change may lead to a restore of the input state (`[ime_state]`). The worker sets
/// it after each reading, and the WinEvent hook reads it with `try_lock`, so it never waits.
pub static RESTORE_HINT: Mutex<Option<HoldHint>> = Mutex::new(None);

/// The low-level and WinEvent hooks. Removed on drop.
pub struct Hooks {
    keyboard: Option<HHOOK>,
    mouse: Option<HHOOK>,
    events: Vec<HWINEVENTHOOK>,
}

impl Hooks {
    pub fn install(config: &Config, instance: HINSTANCE) -> Hooks {
        // SAFETY: the hook procedures below are `extern "system"` functions that stay valid.
        unsafe {
            let (mut keyboard, mut mouse) = (None, None);
            // The reminder sees input through them, and while the focus is not in a text field, a key
            // press or click asks for a new text field check.
            let wait_for_text = config.hud.wait_for_text_field && config.hud.on_window_switch;
            // Telemetry needs them too. Turned on while running, when nothing else installed them,
            // it sees input only from the next start.
            let telemetry = telemetry::file::enabled();
            let onset = config.hud.enabled && config.hud.on_typing_start;
            if onset {
                let now = GetTickCount() as u64;
                HUD_ONSET.with(|o| {
                    *o.borrow_mut() = Some(HudOnset::new(config.hud.typing_pause_secs, now));
                });
            }
            let waits = config.hud.enabled && config.hud.wait_for_typing;
            // Keys typed during a restore of the input state are held.
            let restores = config
                .ime_state(Platform::CURRENT)
                .is_ok_and(|s| s.follows_focus());
            if config.tap.enabled
                || restores
                || config.reminder.enabled
                || wait_for_text
                || telemetry
                || onset
                || waits
            {
                keyboard =
                    SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_proc), Some(instance), 0).ok();
                mouse = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_proc), Some(instance), 0).ok();
            }
            let mut watched = vec![EVENT_SYSTEM_FOREGROUND, EVENT_OBJECT_IME_CHANGE];
            // A focus change ends the run of letters to retype, and is a break for telemetry,
            // which can be turned on while running.
            if config.hud.wait_for_text_field || config.tap.enabled || telemetry {
                watched.push(EVENT_OBJECT_FOCUS);
            }
            let events = watched
                .into_iter()
                .map(|event| {
                    SetWinEventHook(
                        event,
                        event,
                        None,
                        Some(win_event_proc),
                        0,
                        0,
                        WINEVENT_OUTOFCONTEXT,
                    )
                })
                .collect();
            Hooks {
                keyboard,
                mouse,
                events,
            }
        }
    }
}

impl Drop for Hooks {
    fn drop(&mut self) {
        // SAFETY: unhooks handles obtained in `install`.
        unsafe {
            for hook in [self.keyboard, self.mouse].into_iter().flatten() {
                UnhookWindowsHookEx(hook).ok();
            }
            for hook in &self.events {
                let _ = UnhookWinEvent(*hook);
            }
        }
    }
}

/// Feeds key or mouse activity to the reminder. Cheap enough for every mouse move.
fn note_activity() {
    let resumed = REMINDER.with(|r| {
        r.borrow_mut()
            .as_mut()
            .is_some_and(|r| r.activity(now_ms()))
    });
    if resumed {
        post_main(WM_REMIND);
    }
}

/// Sorts a key event for the run of letters to retype. `None` for releases other than those of the
/// modifiers.
fn typed(vk: u32, scan: u32, message: u32) -> Option<Typed> {
    let ctrl = matches!(vk, VK_LCONTROL | VK_RCONTROL);
    let modifier = MODIFIER_VKS.contains(&vk);
    match message {
        WM_KEYDOWN | WM_SYSKEYDOWN if ctrl => Some(Typed::Ctrl { down: true }),
        WM_KEYUP | WM_SYSKEYUP if ctrl => Some(Typed::Ctrl { down: false }),
        WM_KEYDOWN | WM_SYSKEYDOWN if modifier => Some(Typed::Modifier { down: true }),
        WM_KEYUP | WM_SYSKEYUP if modifier => Some(Typed::Modifier { down: false }),
        // With Alt held, a key comes as WM_SYSKEYDOWN.
        WM_SYSKEYDOWN => Some(Typed::Break),
        WM_KEYDOWN => Some(match vk {
            0x41..=0x5A => Typed::Letter(Letter { vk, scan }),
            VK_BACK => Typed::Backspace,
            _ => Typed::Break,
        }),
        _ => None,
    }
}

/// Feeds the run of letters to retype, when that is on.
fn retype(update: impl FnOnce(&mut Retype)) {
    if RETYPE_ENABLED.with(Cell::get) {
        RETYPE.with(|r| update(&mut r.borrow_mut()));
    }
}

/// Feeds telemetry, when it is on, and queues what it reports for the window, with the foreground
/// window of the moment, so that a late worker still names the right program.
fn telemetry(update: impl FnOnce(&mut Telemetry) -> Option<telemetry::Event>) {
    let event = TELEMETRY.with(|t| t.borrow_mut().as_mut().and_then(update));
    if let Some(event) = event {
        // SAFETY: reading the foreground window has no preconditions.
        let window = unsafe { GetForegroundWindow() }.0 as isize;
        let queued = TELEMETRY_EVENTS.with(|q| {
            let mut q = q.borrow_mut();
            let room = q.len() < TELEMETRY_QUEUE;
            if room {
                q.push_back((event, window));
            }
            room
        });
        if queued {
            post_main(WM_TELEMETRY);
        }
    }
}

/// Feeds the typing onsets of the HUD, when they are on. Returns true for an onset that shows the
/// HUD.
fn hud_onset(update: impl FnOnce(&mut HudOnset) -> bool) -> bool {
    HUD_ONSET.with(|o| o.borrow_mut().as_mut().is_some_and(update))
}

/// Handles a key press for the HUD: a typing onset (`hud.on_typing_start`), or a typing key while
/// a showing waits for one (`hud.wait_for_typing`), asks the window to read the state, once for both.
fn hud_key(vk: u32, now: u64) {
    let pending = HUD_PENDING.with(Cell::get);
    if !pending && HUD_ONSET.with(|o| o.borrow().is_none()) {
        return;
    }
    let press = hud_press(vk);
    let onset = hud_onset(|o| o.key(press, now));
    let typed = press == Press::Typing && pending;
    if onset || typed {
        // Further keys need not ask until the window has read the state.
        HUD_PENDING.with(|p| p.set(false));
        let hwnd = MAIN.with(Cell::get);
        // SAFETY: posting to the main window. Failure just means it is gone.
        unsafe {
            PostMessageW(
                Some(HWND(hwnd as *mut _)),
                WM_TYPED,
                WPARAM(onset as usize),
                LPARAM(0),
            )
            .ok()
        };
    }
}

/// Sorts a key press for the typing onsets of the HUD. A key that types a character is typing,
/// unless Ctrl, Alt or Win makes it a shortcut.
fn hud_press(vk: u32) -> Press {
    let printable = matches!(
        vk,
        0x20 | 0x30..=0x39 | 0x41..=0x5A | 0x60..=0x6F | 0xBA..=0xC0 | 0xDB..=0xDF | 0xE2
    );
    if SILENT_VKS.contains(&vk) {
        Press::Modifier
    } else if printable && !shortcut_held() {
        Press::Typing
    } else {
        Press::Other
    }
}

/// Sorts a key press for telemetry. A letter with Ctrl, Alt or Win held is a shortcut, not typing.
fn telemetry_key(vk: u32) -> telemetry::Key {
    match vk {
        0x41..=0x5A if shortcut_held() => telemetry::Key::Other,
        0x41..=0x5A => telemetry::Key::Letter,
        VK_BACK => telemetry::Key::Backspace,
        VK_ESCAPE => telemetry::Key::Esc,
        VK_LCONTROL | VK_RCONTROL => telemetry::Key::Ctrl,
        _ => telemetry::Key::Other,
    }
}

/// Whether Ctrl, Alt or Win is held down.
fn shortcut_held() -> bool {
    // SAFETY: reading the key state has no preconditions. The high bit means down.
    SHORTCUT_VKS
        .iter()
        .any(|&vk| unsafe { GetAsyncKeyState(vk) } < 0)
}

/// Turns telemetry on or off. `idle_secs` is the reminder's idle threshold.
pub fn set_telemetry(on: bool, idle_secs: u64) {
    // SAFETY: reading the tick count has no preconditions. It is the clock of the hooks' events.
    let now = unsafe { GetTickCount() } as u64;
    TELEMETRY.with(|t| *t.borrow_mut() = on.then(|| Telemetry::new(idle_secs, now)));
}

/// Whether telemetry is on.
pub fn telemetry_enabled() -> bool {
    TELEMETRY.with(|t| t.borrow().is_some())
}

/// Feeds the double tap that is toggling now, and whether it retypes letters.
pub fn telemetry_double_tap(retyped: bool) {
    let at = LAST_TAP_AT.with(Cell::get);
    telemetry(|t| t.double_tap(retyped, at));
}

/// Hands a recognised tap to the window procedure.
fn post_tap(tap: Tap) {
    match tap {
        Tap::None => {}
        Tap::Pending => {
            begin_hold();
            post_main(WM_TAP_PENDING);
        }
        Tap::Double => {
            begin_hold();
            post_main(WM_TAP);
        }
        Tap::Triple => post_main(WM_TRIPLE_TAP),
    }
}

/// Starts holding back keys until the double tap has taken effect.
fn begin_hold() {
    if !HOLD_ENABLED.with(Cell::get) {
        TAP_HOLD_AT.set(None);
        return;
    }
    TAP_HOLD_AT.set(Some(Instant::now()));
    HOLD.with(|h| h.borrow_mut().begin(Reason::Tap));
    arm_hold_timer(HOLD_TIMEOUT_MS);
}

/// Starts holding back keys when focus comes to a window where the input state may be restored,
/// until the worker has read it and restored it. Not while a modifier is down: the keys of a
/// shortcut in progress, such as Alt+Tab, go through.
fn begin_restore_hold(window: isize) {
    // Focus came anew, so an earlier restore that was given up says nothing about this one.
    RESTORE_GIVEN_UP.store(0, Ordering::SeqCst);
    // Focus moved on before the last window was read. Its keys now wait for this one.
    if RESTORE_HOLD_WINDOW.with(Cell::get) != 0 {
        RESTORE_HOLD_WINDOW.with(|w| w.set(window));
        FAST_READ.with(|f| f.set(true));
        return;
    }
    let mut pid = 0u32;
    // SAFETY: querying the owner of a window handle, into a local. A stale handle gives 0.
    unsafe { GetWindowThreadProcessId(HWND(window as *mut _), Some(&mut pid)) };
    let covered = RESTORE_HINT
        .try_lock()
        .ok()
        .and_then(|hint| hint.as_ref().map(|h| h.covers(pid, window as u64)))
        .unwrap_or(false);
    if !covered || pid == 0 {
        return;
    }
    FAST_READ.with(|f| f.set(true));
    // SAFETY: reading the key state has no preconditions. The high bit means down.
    if HELD_MODIFIER_VKS
        .iter()
        .any(|&vk| unsafe { GetAsyncKeyState(vk) } < 0)
    {
        return;
    }
    HOLD.with(|h| h.borrow_mut().begin(Reason::Restore));
    RESTORE_HOLD_WINDOW.with(|w| w.set(window));
    arm_hold_timer(RESTORE_HOLD_TIMEOUT_MS);
}

/// (Re)arms the timer that ends a hold that was never drained.
fn arm_hold_timer(ms: u32) {
    let hwnd = MAIN.with(Cell::get);
    // SAFETY: arms a timer of the main window, from its own thread.
    unsafe { SetTimer(Some(HWND(hwnd as *mut _)), TIMER_HOLD, ms, None) };
}

fn post_main(message: u32) {
    let hwnd = MAIN.with(Cell::get);
    // SAFETY: posting to the main window. Failure just means it is gone.
    unsafe { PostMessageW(Some(HWND(hwnd as *mut _)), message, WPARAM(0), LPARAM(0)).ok() };
}

unsafe extern "system" fn keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        // SAFETY: for WH_KEYBOARD_LL, `lparam` points to a KBDLLHOOKSTRUCT.
        let info = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        // Ignore keys sent by other programs (including our own SendInput of the IME hotkey).
        let injected = info.flags.0 & LLKHF_INJECTED != 0;
        if !injected {
            note_activity();
            // Typing is a sign of a text field, for apps whose focus changes are not reported.
            if WAIT_FOR_TEXT.with(Cell::get)
                && matches!(wparam.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN)
            {
                post_main(WM_PASSIVE);
            }
        }
        if !injected && matches!(wparam.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN) {
            telemetry(|t| t.key(telemetry_key(info.vkCode), info.time as u64));
            hud_key(info.vkCode, info.time as u64);
        }
        if !injected {
            let mut tap = Tap::None;
            if TAP_ENABLED.with(Cell::get) {
                // `time` is the event's own timestamp in ms, so a delayed hook call does not skew
                // taps.
                let key = if matches!(info.vkCode, 0xA2 | 0xA3) {
                    Key::Ctrl
                } else {
                    Key::Other
                };
                let now = info.time as u64;
                let message = wparam.0 as u32;
                tap = TAP.with(|t| match message {
                    WM_KEYDOWN | WM_SYSKEYDOWN => t.borrow_mut().key_down(key, now),
                    WM_KEYUP | WM_SYSKEYUP => t.borrow_mut().key_up(key, now),
                    _ => Tap::None,
                });
                // The tap first, so that a key resolving a pending double tap starts the next run.
                retype(|r| {
                    r.tap(tap, now);
                    if let Some(typed) = typed(info.vkCode, info.scanCode, message) {
                        r.key(typed, now);
                    }
                });
                if matches!(tap, Tap::Pending | Tap::Double) {
                    LAST_TAP_AT.with(|t| t.set(now));
                }
            }
            // A key typed while a double tap or a restore is being applied waits for it. This runs
            // before `post_tap`, so the Ctrl release that completes the double tap itself goes
            // through.
            let held = HOLD.with(|h| {
                h.borrow_mut().capture(HeldKey {
                    vk: info.vkCode,
                    scan: info.scanCode,
                    extended: info.flags.0 & LLKHF_EXTENDED != 0,
                    up: matches!(wparam.0 as u32, WM_KEYUP | WM_SYSKEYUP),
                })
            });
            post_tap(tap);
            if held {
                return LRESULT(1);
            }
        }
    }
    // SAFETY: passing the event on, unchanged.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

unsafe extern "system" fn mouse_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        // SAFETY: for WH_MOUSE_LL, `lparam` points to an MSLLHOOKSTRUCT.
        let info = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
        if info.flags & LLMHF_INJECTED == 0 {
            note_activity();
            telemetry(|t| {
                t.mouse(info.time as u64);
                None
            });
            hud_onset(|o| {
                o.mouse(info.time as u64);
                false
            });
        }
        if matches!(
            wparam.0 as u32,
            WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN
        ) {
            if WAIT_FOR_TEXT.with(Cell::get) {
                post_main(WM_PASSIVE);
            }
            let tap = TAP.with(|t| t.borrow_mut().pointer());
            // A click may move the caret, so it ends the run of letters.
            retype(|r| {
                r.tap(tap, info.time as u64);
                r.clear();
            });
            if matches!(tap, Tap::Pending | Tap::Double) {
                LAST_TAP_AT.with(|t| t.set(info.time as u64));
            }
            telemetry(|t| {
                t.click(info.time as u64);
                None
            });
            hud_onset(|o| {
                o.click(info.time as u64);
                false
            });
            post_tap(tap);
        }
    }
    // SAFETY: passing the event on, unchanged.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

unsafe extern "system" fn win_event_proc(
    _: HWINEVENTHOOK,
    event: u32,
    window: HWND,
    _: i32,
    _: i32,
    _: u32,
    time: u32,
) {
    if matches!(event, EVENT_OBJECT_FOCUS | EVENT_SYSTEM_FOREGROUND) {
        retype(Retype::clear);
        telemetry(|t| {
            t.focus(event == EVENT_SYSTEM_FOREGROUND, time as u64);
            None
        });
    }
    if event == EVENT_OBJECT_FOCUS {
        // Only interesting while the HUD waits for a text field. Focus moves all the time.
        if WAIT_FOR_TEXT.with(Cell::get) {
            post_main(WM_PASSIVE);
        }
        return;
    }
    if event == EVENT_SYSTEM_FOREGROUND {
        begin_restore_hold(window.0 as isize);
        let due = REMINDER.with(|r| {
            r.borrow_mut()
                .as_mut()
                .is_some_and(|r| r.focus_changed(now_ms()))
        });
        if due {
            REMIND_PENDING.with(|p| p.set(true));
        }
    }
    post_main(WM_PASSIVE);
}
