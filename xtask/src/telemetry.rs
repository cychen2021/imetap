//! `cargo xtask telemetry`: summarises imetap's mode-error telemetry.
//!
//! Reads `imetap-telemetry.log` (and the rotated `.old` file) and prints, per class of typing start
//! and per program, the number of typing starts, mode errors and the error rate, then a histogram of
//! the pause before the errors that came after a pause. On macOS it also counts the times the main
//! thread was stuck.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use imetap::input::typing_start::Class;
use imetap::telemetry::file::log_path;

use crate::table;

/// Upper bounds in seconds, with a label for each range of pauses.
const PAUSE_RANGES: [(f64, &str); 6] = [
    (5.0, "3-5 s"),
    (10.0, "5-10 s"),
    (30.0, "10-30 s"),
    (60.0, "30-60 s"),
    (300.0, "1-5 min"),
    (f64::INFINITY, "over 5 min"),
];

#[derive(clap::Args)]
pub struct Args {
    /// The log to read. Defaults to the one imetapd writes.
    #[arg(long)]
    log: Option<PathBuf>,
    /// Show at most this many programs.
    #[arg(long, default_value_t = 20)]
    top: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    TypingStart,
    Error,
    Stall,
}

/// One line of the log.
struct Event {
    kind: Kind,
    fields: HashMap<String, String>,
}

impl Event {
    fn field(&self, key: &str) -> &str {
        self.fields.get(key).map_or("-", String::as_str)
    }

    fn number(&self, key: &str) -> u64 {
        self.field(key).parse().unwrap_or(0)
    }
}

/// The events of a log, skipping lines it cannot read.
fn parse(text: &str) -> Vec<Event> {
    text.lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace().skip(1);
            let kind = match words.next()? {
                // Lines written before the rename say "onset".
                "typing_start" | "onset" => Kind::TypingStart,
                "error" => Kind::Error,
                "stall" => Kind::Stall,
                _ => return None,
            };
            let fields = words
                .filter_map(|word| word.split_once('='))
                .map(|(key, value)| (key.to_string(), value.to_string()))
                .collect();
            Some(Event { kind, fields })
        })
        .collect()
}

/// The number of typing starts and of errors for each value of `key`.
fn counts<'a>(events: &'a [Event], key: &str) -> BTreeMap<&'a str, (u32, u32)> {
    let mut counts = BTreeMap::<_, (u32, u32)>::new();
    for event in events {
        match event.kind {
            Kind::TypingStart => counts.entry(event.field(key)).or_default().0 += 1,
            Kind::Error => counts.entry(event.field(key)).or_default().1 += 1,
            Kind::Stall => {}
        }
    }
    counts
}

fn print_rates(title: &str, key: &str, events: &[Event], top: usize) {
    let row = |name: &str, (starts, errors): (u32, u32)| {
        let rate = if starts == 0 {
            "-".to_string()
        } else {
            format!("{:.1}%", 100.0 * f64::from(errors) / f64::from(starts))
        };
        vec![
            name.to_string(),
            starts.to_string(),
            errors.to_string(),
            rate,
        ]
    };
    let counts = counts(events, key);
    let total = counts.values().fold((0, 0), |a, b| (a.0 + b.0, a.1 + b.1));
    let mut sorted: Vec<_> = counts.into_iter().collect();
    // The most typing starts first. The sort keeps names in order among equals.
    sorted.sort_by_key(|(_, (starts, _))| std::cmp::Reverse(*starts));
    let mut rows: Vec<_> = sorted
        .into_iter()
        .take(top)
        .map(|(name, count)| row(name, count))
        .collect();
    rows.push(row("all", total));
    println!("\n{title}");
    table::print(
        &[key, "typing starts", "errors", "error rate"],
        &rows,
        &[1, 2, 3],
    );
}

fn print_pauses(events: &[Event]) {
    let mut counts = [0u32; PAUSE_RANGES.len()];
    for event in events {
        if event.kind == Kind::Error && event.field("class") == Class::AfterPauseSameWindow.name() {
            let secs = event.number("gap_ms") as f64 / 1000.0;
            if let Some(range) = PAUSE_RANGES.iter().position(|(bound, _)| secs < *bound) {
                counts[range] += 1;
            }
        }
    }
    let widest = counts.into_iter().max().unwrap_or(0).max(1);
    let rows: Vec<_> = PAUSE_RANGES
        .iter()
        .zip(counts)
        .map(|((_, label), count)| {
            let bar = "#".repeat((30 * count + widest / 2) as usize / widest as usize);
            vec![label.to_string(), count.to_string(), bar]
        })
        .collect();
    println!("\nPause before errors after a pause");
    table::print(&["pause", "errors", ""], &rows, &[1]);
}

fn print_stalls(events: &[Event]) {
    // Per activity: the number of stalls, the longest one and the held keys.
    let mut groups = BTreeMap::<&str, (u32, u64, u64)>::new();
    for event in events.iter().filter(|e| e.kind == Kind::Stall) {
        let group = groups.entry(event.field("during")).or_default();
        group.0 += 1;
        group.1 = group.1.max(event.number("busy_ms"));
        group.2 += event.number("held");
    }
    let rows: Vec<_> = groups
        .into_iter()
        .map(|(during, (stalls, longest, held))| {
            vec![
                during.to_string(),
                stalls.to_string(),
                longest.to_string(),
                held.to_string(),
            ]
        })
        .collect();
    println!("\nMain thread stalls (macOS)");
    table::print(
        &["during", "stalls", "longest ms", "held keys"],
        &rows,
        &[1, 2, 3],
    );
}

/// Reads the log and prints the summary.
pub fn report(args: Args) -> Result<()> {
    let path = args
        .log
        .or_else(log_path)
        .context("no data directory on this system, so name the log with --log")?;
    let mut old = path.clone().into_os_string();
    old.push(".old");
    let files: Vec<&Path> = [Path::new(&old), &path]
        .into_iter()
        .filter(|file| file.exists())
        .collect();
    if files.is_empty() {
        bail!(
            "no telemetry log at {} (turn it on: imetap config set telemetry.enabled true)",
            path.display()
        );
    }
    let mut events = Vec::new();
    for file in &files {
        let bytes = fs::read(file).with_context(|| format!("cannot read {}", file.display()))?;
        events.extend(parse(&String::from_utf8_lossy(&bytes)));
    }
    let read: Vec<String> = files.iter().map(|f| f.display().to_string()).collect();
    println!("read {}", read.join(", "));
    print_rates("By class", "class", &events, usize::MAX);
    print_rates("By program", "exe", &events, args.top);
    print_pauses(&events);
    print_stalls(&events);
    Ok(())
}

#[cfg(test)]
mod tests {
    use imetap::state::{Ime, Snapshot};
    use imetap::telemetry::{self, Context, ErrorKind, ModeError, TypingStart};

    use super::*;

    #[test]
    fn the_lines_imetapd_writes_are_counted() {
        let typing_start = TypingStart {
            id: 1,
            class: Class::AfterPauseSameWindow,
            gap_ms: 4200,
            focus_changed: false,
            idle: false,
        };
        let context = Context {
            exe: "chrome.exe".to_string(),
            snapshot: Snapshot::new(Ime::Pinyin, Some(true)),
        };
        let error = telemetry::Event::Error(ModeError {
            kind: ErrorKind::Retype,
            letters: 4,
            typing_start,
        });
        let log: String = [telemetry::Event::TypingStart(typing_start), error]
            .iter()
            .map(|event| format!("1.000 {}\n", telemetry::line(event, &context)))
            .chain([format!("2.000 {}\n", telemetry::stall_line(900, 3, true))])
            .collect();

        let events = parse(&log);
        assert_eq!(counts(&events, "exe")["chrome.exe"], (1, 1));
        assert_eq!(events[1].field("class"), typing_start.class.name());
        assert_eq!(events[1].number("gap_ms"), 4200);
        assert_eq!(events[2].kind, Kind::Stall);
        assert_eq!(events[2].number("busy_ms"), 900);
    }
}
