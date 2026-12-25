//! The main run loop and queue: the observer of its turns, timers, signals and notifications.

use super::*;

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
