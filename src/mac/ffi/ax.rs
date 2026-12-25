//! Accessibility: the text caret and the focused window of other apps.

use super::*;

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
