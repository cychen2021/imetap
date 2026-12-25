//! Quartz event taps, the keys posted through them, and the keyboard's own state.

use super::*;

/// Event types and fields of Quartz events.
pub const LEFT_MOUSE_DOWN: u32 = 1;
pub const RIGHT_MOUSE_DOWN: u32 = 3;
pub const MOUSE_MOVED: u32 = 5;
pub const LEFT_MOUSE_DRAGGED: u32 = 6;
pub const RIGHT_MOUSE_DRAGGED: u32 = 7;
pub const KEY_DOWN: u32 = 10;
pub const KEY_UP: u32 = 11;
pub const FLAGS_CHANGED: u32 = 12;
pub const SCROLL_WHEEL: u32 = 22;
pub const OTHER_MOUSE_DOWN: u32 = 25;
pub const OTHER_MOUSE_DRAGGED: u32 = 27;
const TAP_DISABLED_BY_TIMEOUT: u32 = 0xFFFF_FFFE;
const TAP_DISABLED_BY_USER_INPUT: u32 = 0xFFFF_FFFF;
const FIELD_KEYCODE: u32 = 9;
/// `kCGAnnotatedSessionEventTap`: where posted events enter after the session event taps.
const ANNOTATED_SESSION_TAP: u32 = 2;

pub const FLAG_SHIFT: u64 = 0x0002_0000;
pub const FLAG_CONTROL: u64 = 0x0004_0000;
pub const FLAG_ALT: u64 = 0x0008_0000;
pub const FLAG_COMMAND: u64 = 0x0010_0000;

/// What a tap's handler learns about an event.
pub struct TapEvent {
    /// The event type, or `TapEvent::DISABLED` when the system switched the tap off.
    pub kind: u32,
    pub flags: u64,
    pub keycode: i64,
    /// The event's own timestamp, in milliseconds.
    pub time_ms: u64,
}

impl TapEvent {
    /// The `kind` of the notice that the system switched the tap off, because it was slow or
    /// because of user input. The handler should switch it back on with `EventTap::enable`.
    pub const DISABLED: u32 = TAP_DISABLED_BY_TIMEOUT;
}

/// Handles an event of a tap. Returns false to swallow the event.
pub type TapHandler = fn(&TapEvent) -> bool;

/// A Quartz event tap made by `create_event_tap`.
#[derive(Clone, Copy)]
pub struct EventTap(CFMachPortRef);

// SAFETY: a tap may be switched on and off from any thread, and it is never released, so the
// reference stays valid. Its callback still runs only on the run loop it is attached to.
unsafe impl Send for EventTap {}
// SAFETY: as for `Send`, `enable` and `disable` are callable from any thread.
unsafe impl Sync for EventTap {}

/// `mach_timebase_info_data_t`: Mach ticks times `numer / denom` are nanoseconds.
#[repr(C)]
#[derive(Clone, Copy)]
struct MachTimebase {
    numer: u32,
    denom: u32,
}

unsafe extern "C" {
    fn mach_absolute_time() -> u64;
    fn mach_timebase_info(info: *mut MachTimebase) -> i32;
}

/// The timebase of the Mach clock, read once.
fn timebase() -> MachTimebase {
    static TIMEBASE: OnceLock<MachTimebase> = OnceLock::new();
    *TIMEBASE.get_or_init(|| {
        let mut info = MachTimebase { numer: 1, denom: 1 };
        // SAFETY: `info` is a valid, writable `mach_timebase_info_data_t`.
        let status = unsafe { mach_timebase_info(&mut info) };
        if status != 0 || info.denom == 0 {
            MachTimebase { numer: 1, denom: 1 }
        } else {
            info
        }
    })
}

/// The timestamp of an event, in milliseconds since boot. The documentation says nanoseconds,
/// but on Apple Silicon the events of some keyboards carry Mach ticks instead (about 41.67 ns
/// each), so the unit is told from how close the timestamp is to the current time in each.
fn event_time_ms(timestamp: u64) -> u64 {
    // SAFETY: a plain query of the Mach clock without arguments.
    let now_ticks = unsafe { mach_absolute_time() };
    event_time_ms_with(timestamp, now_ticks, timebase())
}

fn event_time_ms_with(timestamp: u64, now_ticks: u64, timebase: MachTimebase) -> u64 {
    let to_ns = |ticks: u64| {
        (u128::from(ticks) * u128::from(timebase.numer) / u128::from(timebase.denom)) as u64
    };
    let now_ns = to_ns(now_ticks);
    let ns = if now_ticks.abs_diff(timestamp) < now_ns.abs_diff(timestamp) {
        to_ns(timestamp)
    } else {
        timestamp
    };
    ns / 1_000_000
}

extern "C" fn tap_fired(
    _: CGEventTapProxy,
    kind: u32,
    event: CGEventRef,
    handler: *mut c_void,
) -> CGEventRef {
    // SAFETY: `handler` is the `TapHandler` that `create_event_tap` passed as the user data.
    let handler = unsafe { mem::transmute::<*mut c_void, TapHandler>(handler) };
    let disabled = matches!(kind, TAP_DISABLED_BY_TIMEOUT | TAP_DISABLED_BY_USER_INPUT);
    let (flags, keycode, time_ms) = if disabled || event.is_null() {
        (0, 0, 0)
    } else {
        // SAFETY: `event` is valid for the duration of the callback.
        unsafe {
            (
                CGEventGetFlags(event),
                CGEventGetIntegerValueField(event, FIELD_KEYCODE),
                event_time_ms(CGEventGetTimestamp(event)),
            )
        }
    };
    let kind = if disabled { TapEvent::DISABLED } else { kind };
    let keep = handler(&TapEvent {
        kind,
        flags,
        keycode,
        time_ms,
    });
    if keep { event } else { ptr::null_mut() }
}

/// Creates an event tap for the given event types in the login session. `at_tail` places it after
/// the other taps, and a `listen_only` tap cannot swallow events. `None` when the process lacks
/// the Accessibility permission.
pub fn create_event_tap(
    at_tail: bool,
    listen_only: bool,
    events: &[u32],
    handler: TapHandler,
) -> Option<EventTap> {
    let mask = events.iter().fold(0u64, |acc, t| acc | 1 << t);
    // SAFETY: the callback is a plain `extern "C"` function, and the user data is a function
    // pointer, which lives for the whole program.
    let port = unsafe {
        CGEventTapCreate(
            0, /* the HID tap */
            u32::from(at_tail),
            u32::from(listen_only),
            mask,
            tap_fired,
            handler as *mut c_void,
        )
    };
    (!port.is_null()).then_some(EventTap(port))
}

impl EventTap {
    /// Attaches the tap to the main run loop and switches it on.
    pub fn attach(self) {
        // SAFETY: `self.0` is a live event tap, never released.
        unsafe {
            let source = CFMachPortCreateRunLoopSource(ptr::null(), self.0, 0);
            CFRunLoopAddSource(CFRunLoopGetMain(), source, kCFRunLoopCommonModes);
            CGEventTapEnable(self.0, true);
        }
    }

    /// Switches the tap back on after the system or `disable` switched it off.
    pub fn enable(self) {
        // SAFETY: `self.0` is a live event tap, never released.
        unsafe { CGEventTapEnable(self.0, true) };
    }

    /// Switches the tap off, so that events pass without waiting for its callback. Callable from
    /// any thread.
    pub fn disable(self) {
        // SAFETY: `self.0` is a live event tap, never released.
        unsafe { CGEventTapEnable(self.0, false) };
    }
}

/// Presses and releases a key with the given modifier flags. The events enter after the session
/// event taps, so this process's own tap never sees them, and they reach the frontmost app even
/// while the main thread is busy.
pub fn post_key(keycode: u16, flags: u64) -> Result<()> {
    post_key_event(keycode, flags, true, None)?;
    post_key_event(keycode, flags, false, None)
}

/// Posts one key press (`down`) or release with the given modifier flags, like `post_key`, or to
/// the application `to` when it is given, whether it is in front or not.
pub fn post_key_event(keycode: u16, flags: u64, down: bool, to: Option<u32>) -> Result<()> {
    // SAFETY: creates a keyboard event without a source. It is released below.
    let event = unsafe { CGEventCreateKeyboardEvent(ptr::null(), keycode, down) };
    if event.is_null() {
        bail!("cannot create a key event");
    }
    // SAFETY: `event` is the live event created above, posted once and then released.
    unsafe {
        CGEventSetFlags(event, flags);
        match to {
            Some(pid) => CGEventPostToPid(pid as i32, event),
            None => CGEventPost(ANNOTATED_SESSION_TAP, event),
        }
        CFRelease(event as CFTypeRef);
    }
    Ok(())
}

/// `kCGEventSourceStateHIDSystemState`: the state of the keyboard itself.
const HID_SYSTEM_STATE: i32 = 1;

/// Whether Shift, Control, Option or Command is held down on the keyboard.
pub fn modifiers_down() -> bool {
    // SAFETY: a plain query of the keyboard state.
    let flags = unsafe { CGEventSourceFlagsState(HID_SYSTEM_STATE) };
    flags & (FLAG_SHIFT | FLAG_CONTROL | FLAG_ALT | FLAG_COMMAND) != 0
}

/// Whether secure input is on, which an app turns on while a password field has focus.
pub fn secure_input() -> bool {
    // SAFETY: a plain query without arguments.
    unsafe { IsSecureEventInputEnabled() }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The timebase of Apple Silicon: 24 MHz.
    const APPLE_SILICON: MachTimebase = MachTimebase {
        numer: 125,
        denom: 3,
    };

    #[test]
    fn event_times_in_nanoseconds_or_ticks_give_the_same_milliseconds() {
        let now_ticks = 217_004_475_312;
        let now_ns = now_ticks * 125 / 3;
        // An event 1.5 s ago, stamped in nanoseconds and in ticks.
        let ns = now_ns - 1_500_000_000;
        let ticks = now_ticks - 36_000_000;
        let from_ns = event_time_ms_with(ns, now_ticks, APPLE_SILICON);
        let from_ticks = event_time_ms_with(ticks, now_ticks, APPLE_SILICON);
        assert_eq!(from_ns, ns / 1_000_000);
        assert_eq!(from_ticks, from_ns);
        assert_eq!(now_ns / 1_000_000 - from_ticks, 1500);
    }

    #[test]
    fn with_a_timebase_of_one_ticks_are_nanoseconds() {
        let one = MachTimebase { numer: 1, denom: 1 };
        assert_eq!(event_time_ms_with(5_000_000_000, 6_000_000_000, one), 5000);
    }
}
