//! The debug log, which `IMETAP_DEBUG` or `imetapd --debug` turns on, shared by both platforms.
//!
//! It records what the resident process reads and decides, one line per event, in the temporary
//! directory. The variable is read once, when the process first asks.

use std::env;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::thread::{self, ThreadId};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// The log stops growing at this size and starts over.
const MAX_BYTES: u64 = 2_000_000;

/// A step that ends after this long is logged as slow.
const SLOW: Duration = Duration::from_millis(300);

/// `watch_stalls` logs a step that is still running after this long, and again after each further
/// stretch as long.
const STUCK: Duration = Duration::from_secs(2);

/// How often `watch_stalls` looks.
const WATCH_EVERY: Duration = Duration::from_millis(500);

static ENABLED: OnceLock<bool> = OnceLock::new();

/// Held while a line is written, so that lines from several threads never run into each other.
static WRITING: Mutex<()> = Mutex::new(());

/// The steps that `timed` runs on all threads, for `watch_stalls`. The steps of one thread are in
/// the order they started, innermost last.
static STEPS: Mutex<Vec<Step>> = Mutex::new(Vec::new());

/// A step that `timed` runs.
struct Step {
    thread: ThreadId,
    name: String,
    since: Instant,
    /// How many times `watch_stalls` logged it.
    reported: u32,
}

/// Whether the log is on: turned on by `enable`, or else by the environment variable
/// `IMETAP_DEBUG` as it was when this process asked first.
pub fn enabled() -> bool {
    *ENABLED.get_or_init(|| env::var_os("IMETAP_DEBUG").is_some())
}

/// Turns the log on for this process (`imetapd --debug`). Call it before anything asks `enabled`.
pub fn enable() {
    let _ = ENABLED.set(true);
}

/// Where the log is written.
pub fn log_path() -> PathBuf {
    env::temp_dir().join("imetap-debug.log")
}

/// Appends a line to the log when it is enabled. The message is only built then.
pub fn log(message: impl FnOnce() -> String) {
    if !enabled() {
        return;
    }
    let message = message();
    let _writing = WRITING.lock().unwrap();
    let path = log_path();
    // Start over once it gets big, so that leaving the switch on cannot fill the disk.
    if fs::metadata(&path).is_ok_and(|m| m.len() > MAX_BYTES) {
        let _ = fs::remove_file(&path);
    }
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64());
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "{secs:.3} {message}");
    }
}

/// Runs `f` as the step `name`. When the log is on, a step that takes longer than `SLOW` is logged
/// when it ends, and `watch_stalls` logs one that is still running. Steps nest, and the log names
/// the whole chain, such as `job toggle / snapshot / mode`.
pub fn timed<T>(name: &str, f: impl FnOnce() -> T) -> T {
    if !enabled() {
        return f();
    }
    let thread = thread::current().id();
    let chain = {
        let mut steps = STEPS.lock().unwrap();
        let chain = match steps.iter().rev().find(|s| s.thread == thread) {
            Some(outer) => format!("{} / {name}", outer.name),
            None => name.to_string(),
        };
        steps.push(Step {
            thread,
            name: chain.clone(),
            since: Instant::now(),
            reported: 0,
        });
        chain
    };
    let value = f();
    let step = {
        let mut steps = STEPS.lock().unwrap();
        let innermost = steps.iter().rposition(|s| s.thread == thread);
        innermost.map(|i| steps.remove(i))
    };
    if let Some(step) = step {
        let took = step.since.elapsed();
        if took > SLOW || step.reported > 0 {
            log(|| format!("slow {chain} took {} ms", took.as_millis()));
        }
    }
    value
}

/// Starts a thread that logs the innermost step of `timed` on each thread when it has run longer
/// than `STUCK`, with `context` (such as the window in front), when the log is on.
pub fn watch_stalls(context: impl Fn() -> String + Send + 'static) {
    if !enabled() {
        return;
    }
    thread::spawn(move || {
        loop {
            thread::sleep(WATCH_EVERY);
            let stuck: Vec<(String, Duration)> = {
                let mut steps = STEPS.lock().unwrap();
                let mut seen = Vec::new();
                let mut stuck = Vec::new();
                for step in steps.iter_mut().rev() {
                    if seen.contains(&step.thread) {
                        continue;
                    }
                    seen.push(step.thread);
                    let took = step.since.elapsed();
                    if took >= STUCK * (step.reported + 1) {
                        step.reported += 1;
                        stuck.push((step.name.clone(), took));
                    }
                }
                stuck
            };
            if stuck.is_empty() {
                continue;
            }
            let context = context();
            for (name, took) in stuck {
                log(|| format!("stuck in {name} for {:.1} s {context}", took.as_secs_f64()));
            }
        }
    });
}
