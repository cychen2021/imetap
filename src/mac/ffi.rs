//! Bindings to the C and Objective-C APIs the macOS port uses (Text Input Sources, Quartz event
//! taps, CoreFoundation run loops, libdispatch and the AppKit calls that `objc2` marks unsafe), and
//! safe wrappers around them. All the unsafe code of the macOS port is in this file.
//!
//! The C callbacks are defined here. They call plain Rust functions, which travel through the
//! user-data pointer that each C API hands back to its callback.

#![allow(non_snake_case, non_upper_case_globals, non_camel_case_types)]

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::{CStr, c_char, c_void};
use std::fs;
use std::io;
use std::mem;
use std::path::PathBuf;
use std::ptr::{self, NonNull};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use anyhow::{Result, bail};
use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSColor, NSFont, NSFontAttributeName, NSForegroundColorAttributeName, NSMenuItem,
    NSStringDrawing, NSWorkspace, NSWorkspaceDidActivateApplicationNotification,
};
use objc2_foundation::{
    MainThreadMarker, NSAttributedStringKey, NSDictionary, NSNotification, NSObject,
    NSObjectProtocol, NSPoint, NSString, ns_string,
};

use crate::hud::ScreenRect;

type CFTypeRef = *const c_void;
type CFStringRef = *const c_void;
type CFArrayRef = *const c_void;
type CFIndex = isize;
type CFRunLoopRef = *const c_void;
type CFRunLoopSourceRef = *const c_void;
type CFRunLoopTimerRef = *const c_void;
type CFRunLoopObserverRef = *const c_void;
type CFMachPortRef = *const c_void;
type CGEventRef = *mut c_void;
type CGEventTapProxy = *mut c_void;

type CGEventTapCallBack =
    extern "C" fn(CGEventTapProxy, u32, CGEventRef, *mut c_void) -> CGEventRef;
type CFRunLoopTimerCallBack = extern "C" fn(CFRunLoopTimerRef, *mut c_void);
type CFRunLoopObserverCallBack = extern "C" fn(CFRunLoopObserverRef, u64, *mut c_void);
type CFNotificationCallback =
    extern "C" fn(*const c_void, *mut c_void, CFStringRef, *const c_void, *const c_void);
type AXObserverCallback = extern "C" fn(CFTypeRef, CFTypeRef, CFStringRef, *mut c_void);

const kCFStringEncodingUTF8: u32 = 0x0800_0100;

/// What `CFRunLoopTimerCreate` copies from its context argument.
#[repr(C)]
struct CFRunLoopTimerContext {
    version: CFIndex,
    info: *mut c_void,
    retain: *const c_void,
    release: *const c_void,
    copy_description: *const c_void,
}

#[allow(clippy::duplicated_attributes)]
#[link(name = "Carbon", kind = "framework")]
#[link(name = "ApplicationServices", kind = "framework")]
#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kTISPropertyInputSourceID: CFStringRef;
    static kTISPropertyLocalizedName: CFStringRef;
    static kCFRunLoopCommonModes: CFStringRef;
    static kAXTrustedCheckOptionPrompt: CFStringRef;
    static kCFBooleanTrue: CFTypeRef;
    static kCFBooleanFalse: CFTypeRef;

    fn TISCopyCurrentKeyboardInputSource() -> CFTypeRef;
    fn TISCreateInputSourceList(properties: CFTypeRef, include_all_installed: bool) -> CFArrayRef;
    fn TISGetInputSourceProperty(source: CFTypeRef, key: CFStringRef) -> CFTypeRef;
    fn TISSelectInputSource(source: CFTypeRef) -> i32;

    fn CFRelease(cf: CFTypeRef);
    fn CFRetain(cf: CFTypeRef) -> CFTypeRef;
    fn CFEqual(a: CFTypeRef, b: CFTypeRef) -> bool;
    fn CFNumberGetValue(number: CFTypeRef, kind: CFIndex, value: *mut c_void) -> bool;
    fn CFArrayGetCount(array: CFArrayRef) -> CFIndex;
    fn CFGetTypeID(cf: CFTypeRef) -> usize;
    fn CFNumberGetTypeID() -> usize;
    fn CFArrayGetTypeID() -> usize;
    fn CFArrayGetValueAtIndex(array: CFArrayRef, index: CFIndex) -> CFTypeRef;
    fn CFStringGetCString(
        s: CFStringRef,
        buffer: *mut c_char,
        size: CFIndex,
        encoding: u32,
    ) -> bool;
    fn CFDictionaryCreate(
        allocator: *const c_void,
        keys: *const CFTypeRef,
        values: *const CFTypeRef,
        count: CFIndex,
        key_callbacks: *const c_void,
        value_callbacks: *const c_void,
    ) -> CFTypeRef;

    fn AXIsProcessTrustedWithOptions(options: CFTypeRef) -> bool;
    fn AXUIElementCreateSystemWide() -> CFTypeRef;
    fn AXUIElementSetMessagingTimeout(element: CFTypeRef, seconds: f32) -> i32;
    fn AXUIElementCopyAttributeValue(
        element: CFTypeRef,
        attribute: CFStringRef,
        value: *mut CFTypeRef,
    ) -> i32;
    fn AXUIElementSetAttributeValue(
        element: CFTypeRef,
        attribute: CFStringRef,
        value: CFTypeRef,
    ) -> i32;
    fn AXUIElementCopyParameterizedAttributeValue(
        element: CFTypeRef,
        attribute: CFStringRef,
        parameter: CFTypeRef,
        result: *mut CFTypeRef,
    ) -> i32;
    fn AXUIElementCreateApplication(pid: i32) -> CFTypeRef;
    fn AXObserverCreate(pid: i32, callback: AXObserverCallback, observer: *mut CFTypeRef) -> i32;
    fn AXObserverAddNotification(
        observer: CFTypeRef,
        element: CFTypeRef,
        notification: CFStringRef,
        refcon: *mut c_void,
    ) -> i32;
    fn AXObserverGetRunLoopSource(observer: CFTypeRef) -> CFRunLoopSourceRef;
    fn CFHash(cf: CFTypeRef) -> usize;
    fn CGEventSourceFlagsState(state: i32) -> u64;
    fn kill(pid: i32, signal: i32) -> i32;
    fn AXValueCreate(kind: u32, value: *const c_void) -> CFTypeRef;
    fn AXValueGetValue(value: CFTypeRef, kind: u32, out: *mut c_void) -> bool;

    fn CGEventTapCreate(
        tap: u32,
        place: u32,
        options: u32,
        events_of_interest: u64,
        callback: CGEventTapCallBack,
        user_info: *mut c_void,
    ) -> CFMachPortRef;
    fn CGEventTapEnable(tap: CFMachPortRef, enable: bool);
    fn CGEventGetFlags(event: CGEventRef) -> u64;
    fn CGEventGetIntegerValueField(event: CGEventRef, field: u32) -> i64;
    fn CGEventGetTimestamp(event: CGEventRef) -> u64;
    fn CGEventCreateKeyboardEvent(source: *const c_void, keycode: u16, down: bool) -> CGEventRef;
    fn CGEventSetFlags(event: CGEventRef, flags: u64);
    fn CGEventPost(tap: u32, event: CGEventRef);
    fn CGEventPostToPid(pid: i32, event: CGEventRef);
    fn IsSecureEventInputEnabled() -> bool;

    fn CFMachPortCreateRunLoopSource(
        allocator: *const c_void,
        port: CFMachPortRef,
        order: CFIndex,
    ) -> CFRunLoopSourceRef;
    fn CFRunLoopGetMain() -> CFRunLoopRef;
    /// The main queue of libdispatch. It runs on the main thread, in the main run loop.
    static _dispatch_main_q: c_void;
    fn dispatch_async_f(
        queue: *const c_void,
        context: *mut c_void,
        work: extern "C" fn(*mut c_void),
    );
    fn CFRunLoopAddSource(rl: CFRunLoopRef, source: CFRunLoopSourceRef, mode: CFStringRef);
    fn CFRunLoopRemoveSource(rl: CFRunLoopRef, source: CFRunLoopSourceRef, mode: CFStringRef);
    fn CFRunLoopAddTimer(rl: CFRunLoopRef, timer: CFRunLoopTimerRef, mode: CFStringRef);
    fn CFRunLoopObserverCreate(
        allocator: *const c_void,
        activities: u64,
        repeats: bool,
        order: CFIndex,
        callout: CFRunLoopObserverCallBack,
        context: *mut c_void,
    ) -> CFRunLoopObserverRef;
    fn CFRunLoopAddObserver(rl: CFRunLoopRef, observer: CFRunLoopObserverRef, mode: CFStringRef);
    fn CFRunLoopTimerCreate(
        allocator: *const c_void,
        fire_date: f64,
        interval: f64,
        flags: u64,
        order: CFIndex,
        callout: CFRunLoopTimerCallBack,
        context: *mut CFRunLoopTimerContext,
    ) -> CFRunLoopTimerRef;
    fn CFRunLoopTimerInvalidate(timer: CFRunLoopTimerRef);
    fn CFAbsoluteTimeGetCurrent() -> f64;

    /// The type of the dispatch sources that watch a signal.
    static _dispatch_source_type_signal: c_void;
    fn dispatch_source_create(
        kind: *const c_void,
        handle: usize,
        mask: usize,
        queue: *const c_void,
    ) -> *mut c_void;
    fn dispatch_set_context(object: *mut c_void, context: *mut c_void);
    fn dispatch_source_set_event_handler_f(
        source: *mut c_void,
        handler: extern "C" fn(*mut c_void),
    );
    fn dispatch_resume(object: *mut c_void);
    fn signal(signal: i32, handler: usize) -> usize;

    fn CFNotificationCenterGetDistributedCenter() -> *const c_void;
    fn CFNotificationCenterAddObserver(
        center: *const c_void,
        observer: *const c_void,
        callback: CFNotificationCallback,
        name: CFStringRef,
        object: *const c_void,
        suspension_behavior: isize,
    );
    fn CFStringCreateWithCString(
        allocator: *const c_void,
        c_str: *const c_char,
        encoding: u32,
    ) -> CFStringRef;
}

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

fn string_of(s: CFStringRef) -> Option<String> {
    if s.is_null() {
        return None;
    }
    let mut buf = [0 as c_char; 256];
    // SAFETY: `buf` is writable for its length and `s` is a live CFString.
    let ok = unsafe {
        CFStringGetCString(
            s,
            buf.as_mut_ptr(),
            buf.len() as CFIndex,
            kCFStringEncodingUTF8,
        )
    };
    // SAFETY: on success the buffer holds a NUL-terminated string.
    ok.then(|| {
        unsafe { CStr::from_ptr(buf.as_ptr()) }
            .to_string_lossy()
            .into_owned()
    })
}

fn id_of(source: CFTypeRef) -> Option<String> {
    // SAFETY: `source` is a live TISInputSource. The property is owned by it ("get" rule).
    string_of(unsafe { TISGetInputSourceProperty(source, kTISPropertyInputSourceID) })
}

/// The localized name of the current keyboard input source, as the input menu shows it.
pub fn current_source_name() -> Option<String> {
    // SAFETY: "copy" rule: the source is released after reading. The name belongs to it ("get" rule).
    unsafe {
        let source = TISCopyCurrentKeyboardInputSource();
        if source.is_null() {
            return None;
        }
        let name = string_of(TISGetInputSourceProperty(source, kTISPropertyLocalizedName));
        CFRelease(source);
        name
    }
}

/// The identifier of the current keyboard input source.
pub fn current_source() -> Option<String> {
    // SAFETY: "copy" rule: the source is released after reading.
    unsafe {
        let source = TISCopyCurrentKeyboardInputSource();
        if source.is_null() {
            return None;
        }
        let id = id_of(source);
        CFRelease(source);
        id
    }
}

/// The identifiers of the enabled input sources, those in the input menu.
pub fn enabled_sources() -> Vec<String> {
    // SAFETY: the list follows the "create" rule and is released. Sources stay valid while it lives.
    unsafe {
        let list = TISCreateInputSourceList(ptr::null(), false);
        if list.is_null() {
            return Vec::new();
        }
        let ids = (0..CFArrayGetCount(list))
            .filter_map(|i| id_of(CFArrayGetValueAtIndex(list, i)))
            .collect();
        CFRelease(list);
        ids
    }
}

/// Selects the enabled input source with the given identifier.
pub fn select_source(wanted: &str) -> Result<()> {
    // SAFETY: the list follows the "create" rule and is released. Sources stay valid while it lives.
    unsafe {
        let list = TISCreateInputSourceList(ptr::null(), false);
        if list.is_null() {
            bail!("cannot list the input sources");
        }
        let mut status = None;
        for i in 0..CFArrayGetCount(list) {
            let source = CFArrayGetValueAtIndex(list, i);
            if id_of(source).as_deref() == Some(wanted) {
                status = Some(TISSelectInputSource(source));
                break;
            }
        }
        CFRelease(list);
        match status {
            Some(0) => Ok(()),
            Some(code) => bail!("selecting {wanted} failed (OSStatus {code})"),
            None => bail!("{wanted} is not an enabled input source"),
        }
    }
}

/// Whether the process has the Accessibility permission. With `prompt`, shows the system prompt
/// if it is missing.
pub fn ensure_accessibility(prompt: bool) -> bool {
    // SAFETY: builds a one-entry dictionary from static CF constants.
    unsafe {
        let keys = [kAXTrustedCheckOptionPrompt];
        let values = [if prompt {
            kCFBooleanTrue
        } else {
            kCFBooleanFalse
        }];
        let options = CFDictionaryCreate(
            ptr::null(),
            keys.as_ptr(),
            values.as_ptr(),
            1,
            ptr::null(),
            ptr::null(),
        );
        let trusted = AXIsProcessTrustedWithOptions(options);
        if !options.is_null() {
            CFRelease(options);
        }
        trusted
    }
}

/// `kAXValueCGPointType`, `kAXValueCGSizeType`, `kAXValueCGRectType` and `kAXValueCFRangeType`.
const AX_VALUE_CG_POINT: u32 = 1;
const AX_VALUE_CG_SIZE: u32 = 2;
const AX_VALUE_CG_RECT: u32 = 3;
const AX_VALUE_CF_RANGE: u32 = 4;
/// How long an app may take to answer an Accessibility request, in seconds. A hung app must not
/// stall the main run loop.
const AX_TIMEOUT_SECS: f32 = 0.2;
/// `kCFNumberCFIndexType`.
const CF_NUMBER_CF_INDEX: CFIndex = 14;
/// The height of a caret that Accessibility places but does not size: one line of text.
const LINE_POINTS: f64 = 24.0;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct CFRange {
    location: CFIndex,
    length: CFIndex,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct CGRect {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct CGPoint {
    x: f64,
    y: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct CGSize {
    width: f64,
    height: f64,
}

/// A CF object that is released when it drops. Null for a failed call.
struct Owned(CFTypeRef);

impl Drop for Owned {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: the object came from a Create or Copy call, so this reference is ours.
            unsafe { CFRelease(self.0) };
        }
    }
}

/// An Accessibility read is waiting for its answer.
static ASKING_ACCESSIBILITY: AtomicBool = AtomicBool::new(false);

/// Whether an Accessibility read is waiting for its answer, for the watchdog's telemetry.
pub fn asking_accessibility() -> bool {
    ASKING_ACCESSIBILITY.load(Ordering::Relaxed)
}

/// Limits every Accessibility request of this process to `AX_TIMEOUT_SECS`. A timeout set on any
/// other element than the system-wide one holds for that element alone, not for those it returns.
pub fn limit_accessibility_waits() {
    // SAFETY: the system-wide element is ours and released by `Owned`.
    let system = Owned(unsafe { AXUIElementCreateSystemWide() });
    if system.0.is_null() {
        return;
    }
    // SAFETY: sets the timeout of this process through a live element.
    unsafe { AXUIElementSetMessagingTimeout(system.0, AX_TIMEOUT_SECS) };
}

/// The value of an attribute of an Accessibility element, or `None` when it has none.
fn ax_attribute(element: CFTypeRef, name: &CStr) -> Option<Owned> {
    let name = Owned(cfstring(name));
    let mut value: CFTypeRef = ptr::null();
    // SAFETY: `element` is a live AXUIElement and `name` a CFString. The value is ours on success.
    ASKING_ACCESSIBILITY.store(true, Ordering::Relaxed);
    let status = unsafe { AXUIElementCopyAttributeValue(element, name.0, &mut value) };
    ASKING_ACCESSIBILITY.store(false, Ordering::Relaxed);
    (status == 0 && !value.is_null()).then_some(Owned(value))
}

/// The screen bounds of a range of the text of `element`, as Accessibility reports them.
fn ax_bounds(element: CFTypeRef, range: CFRange) -> Option<CGRect> {
    let name = Owned(cfstring(c"AXBoundsForRange"));
    // SAFETY: wraps a local CFRange in an AXValue, asks the element for its bounds, and reads the
    // CGRect out of the AXValue it returns. Both values are released by `Owned`.
    unsafe {
        let parameter = Owned(AXValueCreate(
            AX_VALUE_CF_RANGE,
            &range as *const CFRange as *const c_void,
        ));
        if parameter.0.is_null() {
            return None;
        }
        let mut value: CFTypeRef = ptr::null();
        ASKING_ACCESSIBILITY.store(true, Ordering::Relaxed);
        let status =
            AXUIElementCopyParameterizedAttributeValue(element, name.0, parameter.0, &mut value);
        ASKING_ACCESSIBILITY.store(false, Ordering::Relaxed);
        if status != 0 || value.is_null() {
            return None;
        }
        let value = Owned(value);
        let mut rect = CGRect::default();
        AXValueGetValue(
            value.0,
            AX_VALUE_CG_RECT,
            &mut rect as *mut CGRect as *mut c_void,
        )
        .then_some(rect)
    }
}

/// The text caret of the focused element, from its selected text range and
/// `kAXBoundsForRangeParameterizedAttribute`, in points from the top-left corner of the primary
/// screen. A bare caret often has bounds with no height, so the character before it stands in and
/// the caret is its right edge. Failing that, the frame of the element places it. `None` when the
/// focused element has no text or does not answer.
///
/// The focused element is asked of the frontmost app first: the system-wide element cannot reach
/// it in some apps, Safari among them. The system-wide element is the fallback, for a text field
/// of another process (Spotlight), unless the app took the whole timeout.
///
/// With `search`, for an app that builds its accessibility tree on demand, a focused element with
/// no text is searched for the field inside it that has the focus (`focused_inside`).
pub fn focused_caret(search: bool) -> Option<ScreenRect> {
    let start = Instant::now();
    let pid = frontmost_pid();
    let from_app = (pid > 0)
        .then(|| {
            // SAFETY: creates an element for the application, released by `Owned`.
            let app = Owned(unsafe { AXUIElementCreateApplication(pid as i32) });
            focused_caret_of(app, search)
        })
        .flatten();
    if from_app.is_some() || start.elapsed().as_secs_f32() >= AX_TIMEOUT_SECS {
        return from_app;
    }
    // SAFETY: the system-wide element is ours and released by `Owned`.
    focused_caret_of(Owned(unsafe { AXUIElementCreateSystemWide() }), false)
}

/// `focused_caret` asked of `root`, the system-wide element or an application's. With `search`,
/// a focused element that gives no caret is searched for a field inside it that has the focus.
fn focused_caret_of(root: Owned, search: bool) -> Option<ScreenRect> {
    if root.0.is_null() {
        return None;
    }
    let focused = ax_attribute(root.0, c"AXFocusedUIElement")?;
    if let Some(caret) = caret_of(&focused, search) {
        return Some(caret);
    }
    if !search {
        return None;
    }
    caret_of(&focused_inside(&focused)?, true)
}

/// The caret of the text field `element`. A field with no selected text range gives `None`, or with
/// `lenient` a caret at the end of its text: for some seconds after its accessibility started,
/// Firefox tells no selection in the field that has the focus.
fn caret_of(element: &Owned, lenient: bool) -> Option<ScreenRect> {
    let range = match ax_attribute(element.0, c"AXSelectedTextRange") {
        Some(value) => {
            let mut range = CFRange::default();
            // SAFETY: reads a CFRange out of the AXValue into a local.
            let ok = unsafe {
                AXValueGetValue(
                    value.0,
                    AX_VALUE_CF_RANGE,
                    &mut range as *mut CFRange as *mut c_void,
                )
            };
            if !ok {
                return None;
            }
            range
        }
        None if lenient && is_text_field(element) => CFRange {
            location: ax_count(element, c"AXNumberOfCharacters").unwrap_or(0),
            length: 0,
        },
        None => return None,
    };
    let to_rect = |r: CGRect| ScreenRect {
        left: r.x.round() as i32,
        top: r.y.round() as i32,
        right: (r.x + r.width).round() as i32,
        bottom: (r.y + r.height).round() as i32,
    };
    // The end of the selection, where typing goes on.
    let end = CFRange {
        location: range.location + range.length,
        length: 0,
    };
    let at_end = ax_bounds(element.0, end);
    if let Some(rect) = at_end.filter(|r| r.height > 0.0) {
        return Some(to_rect(rect));
    }
    if end.location > 0 {
        let before = CFRange {
            location: end.location - 1,
            length: 1,
        };
        if let Some(rect) = ax_bounds(element.0, before).filter(|r| r.height > 0.0) {
            let right = rect.x + rect.width;
            return Some(to_rect(CGRect {
                x: right,
                width: 1.0,
                ..rect
            }));
        }
    }
    // Chromium gives a caret with no height in an empty field, at the right place, and no caret
    // at all in its address bar, only a point in a corner of the screen. The frame of the field
    // tells the two apart, and stands in for the caret that is missing: a caret at its left edge.
    let frame = ax_frame(element.0).filter(|f| f.width > 0.0 && f.height > 0.0)?;
    let inside = |r: &CGRect| {
        r.x >= frame.x
            && r.x <= frame.x + frame.width
            && r.y >= frame.y
            && r.y < frame.y + frame.height
    };
    let (x, y) = match at_end.filter(inside) {
        Some(point) => (point.x, point.y),
        // Only a field of one line: the left edge of a document is no place for its caret.
        None if frame.height <= 2.0 * LINE_POINTS => (frame.x, frame.y),
        None => return None,
    };
    Some(to_rect(CGRect {
        x,
        y,
        width: 1.0,
        height: LINE_POINTS.min(frame.y + frame.height - y),
    }))
}

/// Whether `element` is a field that takes text, by its role.
fn is_text_field(element: &Owned) -> bool {
    let Some(role) = ax_attribute(element.0, c"AXRole") else {
        return false;
    };
    [c"AXTextField", c"AXTextArea", c"AXComboBox"]
        .iter()
        .any(|name| {
            let name = Owned(cfstring(name));
            // SAFETY: compares two live CFStrings.
            unsafe { CFEqual(role.0, name.0) }
        })
}

/// A number attribute of `element`.
fn ax_count(element: &Owned, name: &CStr) -> Option<CFIndex> {
    let value = ax_attribute(element.0, name)?;
    // SAFETY: asks the types of a live value and of numbers. An app may answer with another type.
    if unsafe { CFGetTypeID(value.0) != CFNumberGetTypeID() } {
        return None;
    }
    let mut number: CFIndex = 0;
    // SAFETY: reads a CFNumber into a local of the matching size.
    let ok = unsafe {
        CFNumberGetValue(
            value.0,
            CF_NUMBER_CF_INDEX,
            &mut number as *mut CFIndex as *mut c_void,
        )
    };
    ok.then_some(number)
}

/// How many elements `focused_inside` looks at, at most, and for how long.
const FOCUS_SEARCH_LIMIT: usize = 500;
const FOCUS_SEARCH_SECS: f32 = 0.1;

/// The text field inside `root` that has the focus. For some seconds after its accessibility
/// started, Firefox names its whole window as the focused element, while the field inside it that
/// has the focus already says so (`AXFocused`).
fn focused_inside(root: &Owned) -> Option<Owned> {
    let start = Instant::now();
    let mut stack = ax_children(root.0);
    stack.reverse();
    let mut seen = 0;
    while let Some(element) = stack.pop() {
        seen += 1;
        if seen > FOCUS_SEARCH_LIMIT || start.elapsed().as_secs_f32() > FOCUS_SEARCH_SECS {
            return None;
        }
        let focused = ax_attribute(element.0, c"AXFocused").is_some_and(|value| {
            // SAFETY: compares the value with a static CF constant, without touching either.
            unsafe { value.0 == kCFBooleanTrue }
        });
        if focused
            && (ax_attribute(element.0, c"AXSelectedTextRange").is_some()
                || is_text_field(&element))
        {
            return Some(element);
        }
        stack.extend(ax_children(element.0).into_iter().rev());
    }
    None
}

/// The children of an Accessibility element, each with a reference of its own.
fn ax_children(element: CFTypeRef) -> Vec<Owned> {
    let Some(children) = ax_attribute(element, c"AXChildren") else {
        return Vec::new();
    };
    // SAFETY: asks the types of a live value and of arrays. An app may answer with another type.
    if unsafe { CFGetTypeID(children.0) != CFArrayGetTypeID() } {
        return Vec::new();
    }
    // SAFETY: `children` is a CFArray of AXUIElements, and each one is retained before it is kept,
    // to be released by `Owned`.
    unsafe {
        (0..CFArrayGetCount(children.0))
            .map(|i| Owned(CFRetain(CFArrayGetValueAtIndex(children.0, i))))
            .collect()
    }
}

/// Turns on the accessibility of `app`, a Chromium, Electron or Firefox app
/// (`frontmost_lazy_accessibility`), so that its caret can be read. Such an app builds its
/// accessibility tree only when a client asks for it: Electron through `AXManualAccessibility`,
/// Chromium and Firefox through `AXEnhancedUserInterface`, the attribute that VoiceOver sets.
/// Returns whether the tree may still be on its way: the attribute was off, or the app tells no
/// focused element yet. With `again`, Chromium's attribute that is on but leaves no focused element
/// is set once more. Edge takes about 1.3 s to build the tree, so the caret is not there for this
/// lookup.
pub fn wake_accessibility(app: LazyApp, again: bool) -> bool {
    let LazyApp { pid, gecko } = app;
    if pid == 0 {
        return false;
    }
    // SAFETY: creates an element for the application, released by `Owned`.
    let app = Owned(unsafe { AXUIElementCreateApplication(pid as i32) });
    if app.0.is_null() {
        return false;
    }
    let set = |name: &CStr, on: bool| {
        let name = Owned(cfstring(name));
        // SAFETY: `app` is a live AXUIElement, `name` a CFString and the value a static CF
        // constant.
        unsafe {
            let value = if on { kCFBooleanTrue } else { kCFBooleanFalse };
            AXUIElementSetAttributeValue(app.0, name.0, value)
        }
    };
    let is_on = |name: &CStr| {
        ax_attribute(app.0, name).is_some_and(|value| {
            // SAFETY: compares the value with a static CF constant, without touching either.
            unsafe { value.0 == kCFBooleanTrue }
        })
    };
    let unfocused = || ax_attribute(app.0, c"AXFocusedUIElement").is_none();
    // Only Electron knows `AXManualAccessibility`, and it always reads it back as off, so it is set
    // each time.
    if set(c"AXManualAccessibility", true) == 0 {
        return unfocused();
    }
    // Chromium takes `AXEnhancedUserInterface` but answers with an error all the same, so its
    // status tells nothing. It acts only on a change of the value, and a wake while it was still
    // starting up leaves the value on but the web pages without a tree, so it is turned off first.
    // Firefox, though, loses the text selection of its fields when the value is turned off and on
    // while its accessibility starts, and keeps no focused element for some seconds after the
    // wake, so it is only waited for.
    if is_on(c"AXEnhancedUserInterface") {
        if !(again && unfocused()) {
            return false;
        }
        if gecko {
            return true;
        }
        set(c"AXEnhancedUserInterface", false);
    }
    set(c"AXEnhancedUserInterface", true);
    true
}

/// The frame of the focused window of the app `pid`, in points from the top-left corner of the
/// primary screen, title bar included. `None` when the app does not tell it.
pub fn focused_window_frame(pid: u64) -> Option<ScreenRect> {
    // SAFETY: creates an element for the application, released by `Owned`.
    let app = Owned(unsafe { AXUIElementCreateApplication(pid as i32) });
    if app.0.is_null() {
        return None;
    }
    let window = ax_attribute(app.0, c"AXFocusedWindow")?;
    let frame = ax_frame(window.0)?;
    Some(ScreenRect {
        left: frame.x.round() as i32,
        top: frame.y.round() as i32,
        right: (frame.x + frame.width).round() as i32,
        bottom: (frame.y + frame.height).round() as i32,
    })
}

/// The frame of `element`, from its position and size, in points from the top-left corner of the
/// primary screen.
fn ax_frame(element: CFTypeRef) -> Option<CGRect> {
    let position = ax_attribute(element, c"AXPosition")?;
    let size = ax_attribute(element, c"AXSize")?;
    let mut origin = CGPoint::default();
    let mut extent = CGSize::default();
    // SAFETY: reads a CGPoint and a CGSize out of their AXValues into locals.
    let ok = unsafe {
        AXValueGetValue(
            position.0,
            AX_VALUE_CG_POINT,
            &mut origin as *mut CGPoint as *mut c_void,
        ) && AXValueGetValue(
            size.0,
            AX_VALUE_CG_SIZE,
            &mut extent as *mut CGSize as *mut c_void,
        )
    };
    ok.then_some(CGRect {
        x: origin.x,
        y: origin.y,
        width: extent.width,
        height: extent.height,
    })
}

/// A CFString from a Rust string. The caller owns it.
fn cfstring(text: &CStr) -> CFStringRef {
    // SAFETY: `text` is NUL-terminated.
    unsafe { CFStringCreateWithCString(ptr::null(), text.as_ptr(), kCFStringEncodingUTF8) }
}

// ---- event taps --------------------------------------------------------------------------------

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

// ---- run loop and main queue -------------------------------------------------------------------

/// `kCFRunLoopBeforeTimers`, `kCFRunLoopBeforeSources`, `kCFRunLoopBeforeWaiting` and
/// `kCFRunLoopAfterWaiting`: the points of a turn of a run loop.
const RUN_LOOP_TURN: u64 = 2 | 4 | 32 | 64;
/// `kCFRunLoopBeforeWaiting`.
const RUN_LOOP_BEFORE_WAITING: u64 = 32;

/// Calls `handler` at each step of a turn of the main run loop, in every mode, with true when the
/// run loop is about to sleep and false at the other steps.
pub fn observe_main_run_loop(handler: fn(bool)) {
    extern "C" fn observed(_: CFRunLoopObserverRef, activity: u64, handler: *mut c_void) {
        // SAFETY: `handler` is the `fn(bool)` that `observe_main_run_loop` put in the context.
        let handler = unsafe { mem::transmute::<*mut c_void, fn(bool)>(handler) };
        handler(activity == RUN_LOOP_BEFORE_WAITING);
    }
    let mut context = CFRunLoopTimerContext {
        version: 0,
        info: handler as *mut c_void,
        retain: ptr::null(),
        release: ptr::null(),
        copy_description: ptr::null(),
    };
    // SAFETY: an observer context has the layout of a timer context. CF copies it, and its `info`
    // is a function pointer, which lives for the whole program. The observer is kept for the
    // whole program.
    unsafe {
        let observer = CFRunLoopObserverCreate(
            ptr::null(),
            RUN_LOOP_TURN,
            true,
            0,
            observed,
            (&raw mut context).cast(),
        );
        CFRunLoopAddObserver(CFRunLoopGetMain(), observer, kCFRunLoopCommonModes);
    }
}

/// A one-shot timer on the main run loop, made by `schedule`. It holds a reference to the timer,
/// released when it is dropped, so drop it once the timer has fired or been cancelled.
pub struct Timer(CFRunLoopTimerRef);

impl Timer {
    /// Stops the timer. Harmless if it has fired already.
    pub fn cancel(self) {
        // SAFETY: `self` holds a reference, so the timer is still alive.
        unsafe { CFRunLoopTimerInvalidate(self.0) };
    }
}

impl Drop for Timer {
    fn drop(&mut self) {
        // SAFETY: releases the reference that `add_timer` returned. The run loop keeps its own
        // until the timer has fired or been invalidated.
        unsafe { CFRelease(self.0) };
    }
}

extern "C" fn timer_fired(_: CFRunLoopTimerRef, handler: *mut c_void) {
    // SAFETY: `handler` is the `fn()` that `add_timer` put in the timer's context.
    let handler = unsafe { mem::transmute::<*mut c_void, fn()>(handler) };
    handler();
}

/// Adds a one-shot timer that calls `handler` after `seconds` to the main run loop. The caller
/// owns the returned reference.
fn add_timer(seconds: f64, handler: fn()) -> CFRunLoopTimerRef {
    let mut context = CFRunLoopTimerContext {
        version: 0,
        info: handler as *mut c_void,
        retain: ptr::null(),
        release: ptr::null(),
        copy_description: ptr::null(),
    };
    // SAFETY: creates a one-shot timer on the main run loop. CF copies the context, and its
    // `info` is a function pointer, which lives for the whole program.
    unsafe {
        let timer = CFRunLoopTimerCreate(
            ptr::null(),
            CFAbsoluteTimeGetCurrent() + seconds,
            0.0,
            0,
            0,
            timer_fired,
            &mut context,
        );
        CFRunLoopAddTimer(CFRunLoopGetMain(), timer, kCFRunLoopCommonModes);
        timer
    }
}

/// Calls `handler` once after `seconds` on the main run loop. The timer can be cancelled.
pub fn schedule(seconds: f64, handler: fn()) -> Timer {
    Timer(add_timer(seconds, handler))
}

/// Calls `handler` once after `seconds` on the main run loop, with no way to cancel it.
pub fn schedule_once(seconds: f64, handler: fn()) {
    let timer = add_timer(seconds, handler);
    // SAFETY: the run loop holds its own reference until the timer has fired, so ours can go.
    unsafe { CFRelease(timer) };
}

/// Runs `job` on the main thread, after the current callback returns. Callable from any thread.
pub fn run_on_main(job: impl FnOnce() + Send + 'static) {
    type Job = Box<dyn FnOnce() + Send>;
    extern "C" fn run(context: *mut c_void) {
        // SAFETY: `context` is the box made below, and the queue runs this once.
        let job = unsafe { Box::from_raw(context.cast::<Job>()) };
        job();
    }
    let job: Job = Box::new(job);
    let context = Box::into_raw(Box::new(job)).cast::<c_void>();
    // SAFETY: the main queue takes the box and gives it back to `run`.
    unsafe { dispatch_async_f(&raw const _dispatch_main_q, context, run) };
}

/// `SIGHUP` on macOS.
pub const SIGHUP: i32 = 1;
/// `SIG_IGN`, the handler that ignores a signal.
const SIG_IGN: usize = 1;

/// Calls `handler` on the main thread whenever the process receives `signal_number`, which then no
/// longer takes its default action (for `SIGHUP`, ending the process).
pub fn on_signal(signal_number: i32, handler: fn()) {
    extern "C" fn fired(context: *mut c_void) {
        // SAFETY: `context` is the `fn()` that `on_signal` set as the source's context.
        let handler = unsafe { mem::transmute::<*mut c_void, fn()>(context) };
        handler();
    }
    // SAFETY: ignoring the signal lets the dispatch source see it instead. The source watches the
    // signal on the main queue. Its context is a function pointer, which lives for the whole
    // program, and the source is never released, so it watches for the whole process.
    unsafe {
        signal(signal_number, SIG_IGN);
        let source = dispatch_source_create(
            &raw const _dispatch_source_type_signal,
            signal_number as usize,
            0,
            &raw const _dispatch_main_q,
        );
        if source.is_null() {
            return;
        }
        dispatch_set_context(source, handler as *mut c_void);
        dispatch_source_set_event_handler_f(source, fired);
        dispatch_resume(source);
    }
}

// ---- notifications -----------------------------------------------------------------------------

extern "C" fn notified(
    _: *const c_void,
    handler: *mut c_void,
    _: CFStringRef,
    _: *const c_void,
    _: *const c_void,
) {
    // SAFETY: `handler` is the `fn()` that `on_input_source_change` registered as the observer.
    let handler = unsafe { mem::transmute::<*mut c_void, fn()>(handler) };
    handler();
}

/// Calls `handler` whenever the selected keyboard input source changes, for the whole process.
pub fn on_input_source_change(handler: fn()) {
    let name = cfstring(c"com.apple.Carbon.TISNotifySelectedKeyboardInputSourceChanged");
    // SAFETY: registers a C callback with the distributed notification center. The observer is a
    // function pointer, which lives for the whole program. 4 is "deliver immediately".
    unsafe {
        CFNotificationCenterAddObserver(
            CFNotificationCenterGetDistributedCenter(),
            handler as *const c_void,
            notified,
            name,
            ptr::null(),
            4,
        );
    }
}

/// Calls `handler` whenever another application comes to the front, for the whole process.
pub fn on_app_activation(handler: fn()) {
    let block = RcBlock::new(move |_: NonNull<NSNotification>| handler());
    let center = NSWorkspace::sharedWorkspace().notificationCenter();
    // SAFETY: registers a block with the workspace's notification center, which copies it. The
    // observer is kept for the whole process.
    let observer = unsafe {
        center.addObserverForName_object_queue_usingBlock(
            Some(NSWorkspaceDidActivateApplicationNotification),
            None,
            None,
            &block,
        )
    };
    mem::forget(observer);
}

// ---- windows and processes ---------------------------------------------------------------------

/// `kAXErrorInvalidUIElement`: the element is gone.
const AX_ERROR_INVALID_ELEMENT: i32 = -25202;
/// `errno` when a process exists but may not be signalled.
const EPERM: i32 = 1;

thread_local! {
    /// The windows `focused_window` has named, by id, so that `window_open` can ask about them.
    static WINDOWS: RefCell<HashMap<u64, Owned>> = RefCell::new(HashMap::new());
    /// The observer of the frontmost application's focused window, and that application's
    /// element.
    static WINDOW_OBSERVER: RefCell<Option<(Owned, Owned)>> = const { RefCell::new(None) };
}

/// An id of the focused window of the application `pid`, 0 when it has none or does not answer.
/// The same window gives the same id: it is the hash of its Accessibility element, which equal
/// elements share.
pub fn focused_window(pid: u32) -> u64 {
    // SAFETY: creates an element for the application, released by `Owned`.
    let app = Owned(unsafe { AXUIElementCreateApplication(pid as i32) });
    if app.0.is_null() {
        return 0;
    }
    let Some(window) = ax_attribute(app.0, c"AXFocusedWindow") else {
        return 0;
    };
    // SAFETY: hashes a live element.
    let id = unsafe { CFHash(window.0) as u64 }.max(1);
    WINDOWS.with(|w| w.borrow_mut().insert(id, window));
    id
}

/// Forgets the windows that `focused_window` named and `keep` does not want.
pub fn retain_windows(keep: impl Fn(u64) -> bool) {
    WINDOWS.with(|w| w.borrow_mut().retain(|&id, _| keep(id)));
}

/// Whether the window `focused_window` gave `id` for is still open. A window that does not answer
/// counts as open.
pub fn window_open(id: u64) -> bool {
    WINDOWS.with(|w| {
        let mut windows = w.borrow_mut();
        let Some(window) = windows.get(&id) else {
            return false;
        };
        let name = Owned(cfstring(c"AXRole"));
        let mut value: CFTypeRef = ptr::null();
        // SAFETY: asks a live element for an attribute. The value is ours and released by `Owned`.
        let status = unsafe { AXUIElementCopyAttributeValue(window.0, name.0, &mut value) };
        drop(Owned(value));
        let open = status != AX_ERROR_INVALID_ELEMENT;
        if !open {
            windows.remove(&id);
        }
        open
    })
}

/// Whether the process `pid` still runs.
pub fn process_alive(pid: u32) -> bool {
    // SAFETY: signal 0 only checks that the process exists and may be signalled.
    let result = unsafe { kill(pid as i32, 0) };
    result == 0 || io::Error::last_os_error().raw_os_error() == Some(EPERM)
}

extern "C" fn window_focused(_: CFTypeRef, _: CFTypeRef, _: CFStringRef, handler: *mut c_void) {
    // SAFETY: `handler` is the `fn()` that `watch_focused_window` registered as the refcon.
    let handler = unsafe { mem::transmute::<*mut c_void, fn()>(handler) };
    handler();
}

/// Calls `handler` whenever the focused window of the application `pid` changes, and stops
/// watching the application watched before. Call it from the main thread.
pub fn watch_focused_window(pid: u32, handler: fn()) {
    WINDOW_OBSERVER.with(|o| {
        if let Some((observer, _)) = o.borrow_mut().take() {
            // SAFETY: takes the source of a live observer off the main run loop before the
            // observer is released.
            unsafe {
                CFRunLoopRemoveSource(
                    CFRunLoopGetMain(),
                    AXObserverGetRunLoopSource(observer.0),
                    kCFRunLoopCommonModes,
                )
            };
        }
        let mut observer: CFTypeRef = ptr::null();
        // SAFETY: creates an observer with a plain `extern "C"` callback. It is ours on success.
        if unsafe { AXObserverCreate(pid as i32, window_focused, &mut observer) } != 0 {
            return;
        }
        let observer = Owned(observer);
        // SAFETY: creates an element for the application, released by `Owned`.
        let app = Owned(unsafe { AXUIElementCreateApplication(pid as i32) });
        let name = Owned(cfstring(c"AXFocusedWindowChanged"));
        // SAFETY: registers for a notification of a live element. The refcon is a function
        // pointer, which lives for the whole program.
        let status =
            unsafe { AXObserverAddNotification(observer.0, app.0, name.0, handler as *mut c_void) };
        if status != 0 {
            return;
        }
        // SAFETY: puts the source of a live observer on the main run loop. The observer is kept
        // until the next call removes it.
        unsafe {
            CFRunLoopAddSource(
                CFRunLoopGetMain(),
                AXObserverGetRunLoopSource(observer.0),
                kCFRunLoopCommonModes,
            )
        };
        *o.borrow_mut() = Some((observer, app));
    });
}

// ---- AppKit ------------------------------------------------------------------------------------

/// The process ID of the frontmost application, or 0 when there is none.
pub fn frontmost_pid() -> u64 {
    NSWorkspace::sharedWorkspace()
        .frontmostApplication()
        .map_or(0, |app| app.processIdentifier() as u64)
}

/// The bundle id of the frontmost application, such as `com.apple.Terminal`.
pub fn frontmost_bundle_id() -> Option<String> {
    NSWorkspace::sharedWorkspace()
        .frontmostApplication()
        .and_then(|app| app.bundleIdentifier())
        .map(|id| id.to_string())
}

/// The executable of the frontmost application, if it is WezTerm, with its process ID.
pub fn frontmost_wezterm() -> Option<(u64, PathBuf)> {
    let app = NSWorkspace::sharedWorkspace().frontmostApplication()?;
    let bundle = app.bundleIdentifier()?;
    if bundle.to_string() != WEZTERM_BUNDLE_ID {
        return None;
    }
    let path = app.executableURL()?.path()?;
    Some((
        app.processIdentifier() as u64,
        PathBuf::from(path.to_string()),
    ))
}

/// The bundle id of WezTerm.
const WEZTERM_BUNDLE_ID: &str = "com.github.wez.wezterm";

/// An app that builds its accessibility tree only on demand.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LazyApp {
    /// Its process ID.
    pub pid: u64,
    /// Built on Firefox's Gecko, not on Chromium.
    pub gecko: bool,
}

/// The frontmost application when it builds its accessibility tree only on demand: an app built
/// on Chromium (a browser such as Edge or Chrome, or an Electron app such as VS Code), which the
/// `<name> Framework.framework` in its bundle tells, or on Firefox's Gecko, which its `XUL` library
/// tells.
pub fn frontmost_lazy_accessibility() -> Option<LazyApp> {
    let app = NSWorkspace::sharedWorkspace().frontmostApplication()?;
    let bundle = PathBuf::from(app.bundleURL()?.path()?.to_string());
    let gecko = || bundle.join("Contents/MacOS/XUL").exists();
    let chromium = || {
        fs::read_dir(bundle.join("Contents/Frameworks")).is_ok_and(|entries| {
            entries.flatten().any(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .ends_with(" Framework.framework")
            })
        })
    };
    let pid = app.processIdentifier() as u64;
    if gecko() {
        Some(LazyApp { pid, gecko: true })
    } else {
        chromium().then_some(LazyApp { pid, gecko: false })
    }
}

/// The executable name of the frontmost application, or an empty string when there is none.
pub fn frontmost_exe() -> String {
    NSWorkspace::sharedWorkspace()
        .frontmostApplication()
        .and_then(|app| app.executableURL())
        .and_then(|url| url.lastPathComponent())
        .map_or_else(String::new, |name| name.to_string())
}

define_class!(
    /// The target of a menu item made by `menu_item`: calls the item's handler.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "ImetapMenuTarget"]
    #[ivars = fn(MainThreadMarker)]
    struct MenuTarget;

    unsafe impl NSObjectProtocol for MenuTarget {}

    impl MenuTarget {
        #[unsafe(method(perform:))]
        fn perform(&self, _sender: Option<&AnyObject>) {
            (self.ivars())(self.mtm());
        }
    }
);

/// A menu item titled `title` that calls `handler` when chosen.
pub fn menu_item(
    mtm: MainThreadMarker,
    title: &str,
    handler: fn(MainThreadMarker),
) -> Retained<NSMenuItem> {
    let target = mtm.alloc::<MenuTarget>().set_ivars(handler);
    // SAFETY: `init` is the initializer of NSObject, the superclass, and the ivars are set.
    let target: Retained<MenuTarget> = unsafe { msg_send![super(target), init] };
    // SAFETY: `perform:` is a method of the target that takes the sender.
    let item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            mtm.alloc::<NSMenuItem>(),
            &NSString::from_str(title),
            Some(sel!(perform:)),
            ns_string!(""),
        )
    };
    // SAFETY: the target is kept alive below.
    unsafe { item.setTarget(Some(&target)) };
    // The menu item holds only a weak reference to its target.
    mem::forget(target);
    item
}

/// Draws `text` in `font` and `color`, centred on `center`, in the current graphics context.
pub fn draw_text(text: &NSString, center: NSPoint, font: &NSFont, color: &NSColor) {
    let (font, color): (&AnyObject, &AnyObject) = (font, color);
    // SAFETY: the attribute keys are AppKit constants and the values have the types they expect.
    let attributes: Retained<NSDictionary<NSAttributedStringKey, AnyObject>> = unsafe {
        NSDictionary::from_slices(
            &[NSFontAttributeName, NSForegroundColorAttributeName],
            &[font, color],
        )
    };
    // SAFETY: drawing into the current graphics context, which the caller's AppKit drawing set up.
    unsafe {
        let size = text.sizeWithAttributes(Some(&attributes));
        let origin = NSPoint::new(center.x - size.width / 2.0, center.y - size.height / 2.0);
        text.drawAtPoint_withAttributes(origin, Some(&attributes));
    }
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
