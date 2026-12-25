//! Bindings to the C and Objective-C APIs the macOS port uses (Text Input Sources, Quartz event
//! taps, CoreFoundation run loops, libdispatch and the AppKit calls that `objc2` marks unsafe), and
//! safe wrappers around them. All the unsafe code of the macOS port is in this
//! module: Accessibility in `ax`, the event taps and posted keys in `tap`, the run loop, timers,
//! signals and notifications in `run_loop`, and the rest here.
//!
//! The C callbacks are defined here. They call plain Rust functions, which travel through the
//! user-data pointer that each C API hands back to its callback.

#![allow(non_snake_case, non_upper_case_globals, non_camel_case_types)]

mod ax;
mod run_loop;
mod tap;

pub use ax::*;
pub use run_loop::*;
pub use tap::*;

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

/// A CFString from a Rust string. The caller owns it.
fn cfstring(text: &CStr) -> CFStringRef {
    // SAFETY: `text` is NUL-terminated.
    unsafe { CFStringCreateWithCString(ptr::null(), text.as_ptr(), kCFStringEncodingUTF8) }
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
