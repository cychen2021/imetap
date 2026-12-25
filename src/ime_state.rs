//! The input state each process or window keeps (`[ime_state]` in `config.toml`), and the state set
//! when imetapd starts.
//!
//! This module decides and the platform code acts. The platform reports every reading of the state
//! with the window it was read in ([`ImeState::reading`]), and applies the [`Plan`] it gets back.
//! A reading in the window of the reading before is what the user has there (a hotkey, a Ctrl tap,
//! a switch in the system or inside the input method), so it is recorded. A reading in another
//! window is a focus change, which may restore a record or a fixed state. What imetap restores is
//! not recorded as a switch of the user: the reading that follows it records the state the window
//! is then in.

use std::collections::{HashMap, HashSet};

use anyhow::{Context, Result, bail};
use fancy_regex::Regex;
use serde::Deserialize;

use crate::state::{Ime, Snapshot};

/// The platform a target is checked for, since the input methods and what imetap can do with their
/// modes differ.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    Windows,
    Mac,
}

impl Platform {
    /// The platform this build runs on.
    pub const CURRENT: Platform = if cfg!(target_os = "macos") {
        Platform::Mac
    } else {
        Platform::Windows
    };

    /// The input methods imetap can switch to on this platform.
    fn imes(self) -> &'static [Ime] {
        match self {
            Platform::Windows => &[Ime::Us, Ime::Pinyin, Ime::Doubao, Ime::Mingkuai],
            Platform::Mac => &[Ime::Us, Ime::Doubao, Ime::Shuangpin, Ime::Mingkuai],
        }
    }

    fn name(self) -> &'static str {
        match self {
            Platform::Windows => "Windows",
            Platform::Mac => "macOS",
        }
    }
}

/// `ime_state.scope`: how the state is kept when focus moves, for processes no rule names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    /// One state everywhere: a focus change never changes it.
    Global,
    /// Each process keeps its own state.
    PerProcess,
    /// Each window keeps its own state.
    PerWindow,
    /// imetap does not touch the state on a focus change.
    #[default]
    PlatformDefault,
}

/// An input method, and the mode to put it in. `chinese` is `None` to leave the mode alone, and
/// for the US keyboard, which has a single mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Target {
    pub ime: Ime,
    pub chinese: Option<bool>,
}

/// What a target is checked against besides the platform.
#[derive(Debug, Clone, Copy)]
pub struct Support<'a> {
    pub platform: Platform,
    /// Whether `mingkuai_integrate.enabled` is set.
    pub mingkuai: bool,
    /// The input methods of `imes`, when it is a list.
    pub imes: Option<&'a [Ime]>,
}

impl Target {
    /// Parses `<ime>:<en|ch>` or `<ime>`. Fails when following it would end in another input method
    /// or mode than the one written, for example `us:ch`, or `shuangpin:en` on macOS, where English
    /// is the US input source.
    pub fn parse(text: &str, support: Support) -> Result<Target> {
        let (name, mode) = match text.split_once(':') {
            Some((name, mode)) => (name.trim(), Some(mode.trim())),
            None => (text.trim(), None),
        };
        let ime = Ime::parse(name).with_context(|| {
            format!("unknown input method `{name}` in `{text}` (use us, pinyin, doubao, shuangpin or mingkuai)")
        })?;
        let platform = support.platform;
        if !platform.imes().contains(&ime) {
            bail!(
                "`{text}`: {} is not available on {}",
                ime.name(),
                platform.name()
            );
        }
        if ime == Ime::Mingkuai && !support.mingkuai {
            bail!("`{text}`: Mingkuai needs `[mingkuai_integrate]` with `enabled = true`");
        }
        if ime.is_governed()
            && let Some(list) = support.imes
            && !list.contains(&ime)
        {
            bail!("`{text}`: {} is left out of `imes`", ime.name());
        }
        let chinese = match mode {
            None => None,
            Some("ch") => Some(true),
            Some("en") => Some(false),
            Some(other) => bail!("unknown mode `{other}` in `{text}` (use en or ch)"),
        };
        let chinese = match (platform, ime, chinese) {
            (_, Ime::Us, Some(true)) => {
                bail!("`{text}`: the US keyboard has no Chinese mode")
            }
            // The US keyboard has a single mode, so `us:en` is `us`.
            (_, Ime::Us, _) => None,
            (Platform::Mac, Ime::Doubao | Ime::Shuangpin, Some(false)) => bail!(
                "`{text}`: on macOS {} has no English mode, English is the US input source (write `us`)",
                ime.name()
            ),
            // Always Chinese, so `doubao:ch` is `doubao` there.
            (Platform::Mac, Ime::Doubao | Ime::Shuangpin, _) => None,
            (_, _, chinese) => chinese,
        };
        Ok(Target { ime, chinese })
    }

    /// The state of a reading, as a target to restore. `None` for an input method imetap cannot
    /// switch to.
    pub fn of(snapshot: Snapshot) -> Option<Target> {
        match snapshot.ime {
            Ime::Other => None,
            Ime::Us => Some(Target {
                ime: Ime::Us,
                chinese: None,
            }),
            ime => Some(Target {
                ime,
                chinese: snapshot.chinese,
            }),
        }
    }

    /// Whether a reading is in this state. A mode left alone matches any mode.
    pub fn holds(&self, snapshot: Snapshot) -> bool {
        snapshot.ime == self.ime && self.chinese.is_none_or(|c| snapshot.chinese == Some(c))
    }
}

/// `ime_state.startup`: `"platform_default"`, or a target.
pub fn parse_startup(text: &str, support: Support) -> Result<Option<Target>> {
    match text.trim() {
        "platform_default" => Ok(None),
        text => Target::parse(text, support)
            .map(Some)
            .context("bad ime_state.startup"),
    }
}

/// Which processes a rule names.
#[derive(Debug, Clone)]
pub enum Matcher {
    /// A file name or bundle id, compared without case, with `.exe` optional.
    Name(String),
    /// A regular expression, matched without case anywhere in the file name or the bundle id.
    Pattern(Regex),
}

impl Matcher {
    /// Parses `<name>`, `plain:<name>` or `re:<regex>`.
    pub fn parse(text: &str) -> Result<Matcher> {
        if let Some(pattern) = text.strip_prefix("re:") {
            let regex = Regex::new(&format!("(?i){pattern}"))
                .with_context(|| format!("bad regular expression in `{text}`"))?;
            return Ok(Matcher::Pattern(regex));
        }
        let name = text.strip_prefix("plain:").unwrap_or(text).trim();
        if name.is_empty() {
            bail!("empty process name in `{text}`");
        }
        Ok(Matcher::Name(stem(name).to_lowercase()))
    }

    /// Whether the process with this executable file name (and bundle id on macOS) matches.
    pub fn matches(&self, exe: &str, bundle: Option<&str>) -> bool {
        match self {
            Matcher::Name(name) => {
                stem(exe).eq_ignore_ascii_case(name)
                    || exe.to_lowercase() == *name
                    || bundle.is_some_and(|b| b.to_lowercase() == *name)
            }
            Matcher::Pattern(regex) => {
                let hit = |s: &str| regex.is_match(s).unwrap_or(false);
                (!exe.is_empty() && (hit(exe) || hit(stem(exe)))) || bundle.is_some_and(hit)
            }
        }
    }
}

/// A file name without a trailing `.exe`, in any case.
fn stem(name: &str) -> &str {
    let cut = name.len().saturating_sub(4);
    match name.get(cut..) {
        Some(ext) if ext.eq_ignore_ascii_case(".exe") => &name[..cut],
        _ => name,
    }
}

/// What a rule does with the processes it names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Policy {
    /// The process keeps its own state.
    Persist,
    /// Each window of the process keeps its own state.
    PersistPerWindow,
    /// The state is set every time focus enters the process, or each of its windows.
    Fixed(Target, Reach),
    /// As `scope` says.
    Inherit,
}

/// Where a fixed state is set again: on entering the process, or on entering any of its windows.
/// A switch of the user lasts until focus leaves the process or the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    Process,
    Window,
}

impl Policy {
    /// Parses `persist`, `persist_per_window`, `fixed_per_process:<ime>[:<en|ch>]`,
    /// `fixed_per_window:<ime>[:<en|ch>]` or `inherit`.
    pub fn parse(text: &str, support: Support) -> Result<Policy> {
        match text.trim() {
            "persist" => Ok(Policy::Persist),
            "persist_per_window" => Ok(Policy::PersistPerWindow),
            "inherit" => Ok(Policy::Inherit),
            text => {
                let fixed = [
                    ("fixed_per_process:", Reach::Process),
                    ("fixed_per_window:", Reach::Window),
                ]
                .into_iter()
                .find_map(|(prefix, reach)| text.strip_prefix(prefix).map(|t| (t, reach)));
                match fixed {
                    Some((target, reach)) => {
                        Target::parse(target, support).map(|t| Policy::Fixed(t, reach))
                    }
                    None => bail!(
                        "unknown policy `{text}` (use persist, persist_per_window, fixed_per_process:<ime>[:<en|ch>], fixed_per_window:<ime>[:<en|ch>] or inherit)"
                    ),
                }
            }
        }
    }
}

/// One `[[ime_state.process]]`.
#[derive(Debug, Clone)]
pub struct Rule {
    pub matcher: Matcher,
    pub policy: Policy,
}

/// The parsed `[ime_state]`.
#[derive(Debug, Clone, Default)]
pub struct Settings {
    pub scope: Scope,
    /// What to set when imetapd starts, `None` to leave the state alone.
    pub startup: Option<Target>,
    /// The rules, in order. The first that matches wins.
    pub rules: Vec<Rule>,
}

impl Settings {
    /// Whether imetap ever acts on a focus change, so the platform can skip the work.
    pub fn follows_focus(&self) -> bool {
        self.scope != Scope::PlatformDefault
            || self.rules.iter().any(|r| r.policy != Policy::Inherit)
    }

    /// How the state of a process is kept.
    fn kind(&self, exe: &str, bundle: Option<&str>) -> Kind {
        let policy = self
            .rules
            .iter()
            .find(|r| r.matcher.matches(exe, bundle))
            .map_or(Policy::Inherit, |r| r.policy);
        match policy {
            Policy::Persist => Kind::Process,
            Policy::PersistPerWindow => Kind::Window,
            Policy::Fixed(target, reach) => Kind::Fixed(target, reach),
            Policy::Inherit => match self.scope {
                Scope::Global => Kind::Global,
                Scope::PerProcess => Kind::Process,
                Scope::PerWindow => Kind::Window,
                Scope::PlatformDefault => Kind::Untouched,
            },
        }
    }
}

/// How the state of one process is kept, from its rule or `scope`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Untouched,
    Global,
    Process,
    Window,
    Fixed(Target, Reach),
}

/// Where a reading was taken.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FocusKey {
    pub pid: u32,
    /// The window: a window handle on Windows, an id the platform gives on macOS.
    pub window: u64,
    /// The executable's file name, such as `chrome.exe`. Empty when it cannot be read.
    pub exe: String,
    /// The bundle id on macOS.
    pub bundle: Option<String>,
}

/// What the platform does after a reading.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Plan {
    /// Nothing.
    Keep,
    /// Put the state in this target, then read it again for the HUD.
    Apply(Target),
}

/// Where a state is recorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Slot {
    Global,
    Process(u32),
    Window(u32, u64),
}

impl Slot {
    fn pid(self) -> Option<u32> {
        match self {
            Slot::Global => None,
            Slot::Process(pid) | Slot::Window(pid, _) => Some(pid),
        }
    }
}

/// Why a restore of `target` in the program `exe` fell short, `None` when it did not. `applied` is
/// how applying it ended, and `after` the state read then.
pub fn restore_error(
    target: Target,
    exe: &str,
    applied: Result<()>,
    after: Snapshot,
) -> Option<String> {
    match applied {
        Err(e) => Some(format!("cannot restore {target:?} in {exe}: {e:#}")),
        Ok(()) if !target.holds(after) => Some(format!(
            "restored {target:?} in {exe} but the state is {after:?}"
        )),
        Ok(()) => None,
    }
}

/// The records of the states, and the decision of what to restore on a focus change.
#[derive(Debug, Default)]
pub struct ImeState {
    settings: Settings,
    /// The processes seen so far: their executable and how their state is kept.
    processes: HashMap<u32, (String, Kind)>,
    records: HashMap<Slot, Snapshot>,
    /// The process and window of the last reading.
    here: Option<(u32, u64)>,
    /// The state of the last reading, which a restore must differ from.
    last: Option<Snapshot>,
}

impl ImeState {
    /// The state of `settings`, with no records yet.
    pub fn new(settings: Settings) -> ImeState {
        ImeState {
            settings,
            ..ImeState::default()
        }
    }

    /// The settings it was made with.
    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    /// Takes a reading of the state in `key`. In the window of the reading before, it is recorded.
    /// In another window, the record of that window, its process or of all, or the fixed state of
    /// its process or window, is returned to apply when the state differs. Without a record, the state is
    /// left as it is and recorded.
    pub fn reading(&mut self, key: &FocusKey, now: Snapshot) -> Plan {
        let (kind, new_process) = self.kind(key);
        // A process id taken over by a new process is entered, even in a reused window handle.
        let window_entered = new_process || self.here != Some((key.pid, key.window));
        let process_entered = new_process || self.here.map(|(pid, _)| pid) != Some(key.pid);
        self.here = Some((key.pid, key.window));
        self.last = Some(now);
        let slot = match kind {
            Kind::Untouched => return Plan::Keep,
            Kind::Fixed(target, reach) => {
                let entered = match reach {
                    Reach::Process => process_entered,
                    Reach::Window => window_entered,
                };
                if entered && !target.holds(now) {
                    return Plan::Apply(target);
                }
                return Plan::Keep;
            }
            Kind::Global => Slot::Global,
            Kind::Process => Slot::Process(key.pid),
            Kind::Window => Slot::Window(key.pid, key.window),
        };
        if window_entered
            && let Some(target) = self.records.get(&slot).copied().and_then(Target::of)
            && !target.holds(now)
        {
            return Plan::Apply(target);
        }
        self.records.insert(slot, now);
        Plan::Keep
    }

    /// Takes the state after a switch of the user: a hotkey, a Ctrl tap, a change of mode inside
    /// Mingkuai. It is recorded even when it is the first reading in a window that focus has just
    /// come to, since the user chose it there, and a fixed process or window keeps it until focus
    /// leaves.
    pub fn switched(&mut self, key: &FocusKey, now: Snapshot) {
        let slot = match self.kind(key).0 {
            Kind::Untouched | Kind::Fixed(..) => None,
            Kind::Global => Some(Slot::Global),
            Kind::Process => Some(Slot::Process(key.pid)),
            Kind::Window => Some(Slot::Window(key.pid, key.window)),
        };
        self.here = Some((key.pid, key.window));
        self.last = Some(now);
        if let Some(slot) = slot {
            self.records.insert(slot, now);
        }
    }

    /// Takes the state read after the platform applied a plan, which the next focus change starts
    /// from.
    pub fn restored(&mut self, after: Snapshot) {
        self.last = Some(after);
    }

    /// How the state of the process of `key` is kept, and whether a process id seen before now
    /// belongs to a new process, which shows by another executable. The new process loses the
    /// records of the old one.
    fn kind(&mut self, key: &FocusKey) -> (Kind, bool) {
        let reused = match self.processes.get(&key.pid) {
            Some((exe, kind)) if *exe == key.exe => return (*kind, false),
            Some(_) => true,
            None => false,
        };
        self.records.retain(|slot, _| slot.pid() != Some(key.pid));
        let kind = self.settings.kind(&key.exe, key.bundle.as_deref());
        self.processes.insert(key.pid, (key.exe.clone(), kind));
        (kind, reused)
    }

    /// Whether `window` has a record, or is the one of the last reading, so the platform still has
    /// to tell it apart.
    pub fn holds_window(&self, window: u64) -> bool {
        self.here.is_some_and(|(_, here)| here == window)
            || self
                .records
                .keys()
                .any(|slot| matches!(*slot, Slot::Window(_, w) if w == window))
    }

    /// Drops what is kept for processes and windows that are gone. `alive(pid, None)` tells whether
    /// a process still runs, `alive(pid, Some(window))` whether a window of it is still open.
    pub fn prune(&mut self, alive: impl Fn(u32, Option<u64>) -> bool) {
        self.processes.retain(|&pid, _| alive(pid, None));
        self.records.retain(|slot, _| match *slot {
            Slot::Global => true,
            Slot::Process(pid) => alive(pid, None),
            Slot::Window(pid, window) => alive(pid, None) && alive(pid, Some(window)),
        });
    }

    /// Where a focus change may lead to a restore, for the platform to hold the typed keys until it
    /// is done. A record or fixed state that the last reading holds leads to none, so typing after
    /// a focus change there is not held.
    pub fn hold_hint(&self) -> HoldHint {
        let differs = |target: Target| self.last.is_none_or(|last| !target.holds(last));
        let mut hint = HoldHint {
            unseen: self.settings.rules.iter().any(|r| match r.policy {
                Policy::Fixed(target, _) => differs(target),
                _ => false,
            }),
            ..HoldHint::default()
        };
        for (&pid, (_, kind)) in &self.processes {
            hint.seen.insert(pid);
            if let Kind::Fixed(target, _) = kind
                && differs(*target)
            {
                hint.pids.insert(pid);
            }
        }
        for (slot, record) in &self.records {
            if !Target::of(*record).is_some_and(differs) {
                continue;
            }
            match *slot {
                Slot::Global => hint.all = true,
                Slot::Process(pid) => {
                    hint.pids.insert(pid);
                }
                Slot::Window(_, window) => {
                    hint.windows.insert(window);
                }
            }
        }
        hint
    }
}

/// The processes and windows where a focus change may lead to a restore.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HoldHint {
    /// Everywhere (`scope = "global"`).
    all: bool,
    pids: HashSet<u32>,
    windows: HashSet<u64>,
    seen: HashSet<u32>,
    /// Processes not seen yet, which a fixed rule may name.
    unseen: bool,
}

impl HoldHint {
    /// Whether focus entering this window of this process may lead to a restore.
    pub fn covers(&self, pid: u32, window: u64) -> bool {
        self.all
            || self.pids.contains(&pid)
            || self.windows.contains(&window)
            || (self.unseen && !self.seen.contains(&pid))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIN: Support = Support {
        platform: Platform::Windows,
        mingkuai: true,
        imes: None,
    };
    const MAC: Support = Support {
        platform: Platform::Mac,
        mingkuai: true,
        imes: None,
    };

    fn target(ime: Ime, chinese: Option<bool>) -> Target {
        Target { ime, chinese }
    }

    #[test]
    fn targets_parse_with_or_without_a_mode() {
        assert_eq!(
            Target::parse("pinyin:ch", WIN).unwrap(),
            target(Ime::Pinyin, Some(true))
        );
        assert_eq!(
            Target::parse("doubao:en", WIN).unwrap(),
            target(Ime::Doubao, Some(false))
        );
        assert_eq!(
            Target::parse("mingkuai", MAC).unwrap(),
            target(Ime::Mingkuai, None)
        );
        // A single mode, or a mode that is always the same, is the same as none.
        for (text, support, ime) in [
            ("us:en", WIN, Ime::Us),
            ("us", MAC, Ime::Us),
            ("shuangpin:ch", MAC, Ime::Shuangpin),
            ("doubao:ch", MAC, Ime::Doubao),
        ] {
            assert_eq!(Target::parse(text, support).unwrap(), target(ime, None));
        }
    }

    #[test]
    fn targets_that_cannot_be_followed_are_errors() {
        for text in ["us:ch", "shuangpin", "other", "nope", "pinyin:fr"] {
            assert!(Target::parse(text, WIN).is_err(), "{text} on Windows");
        }
        for text in ["us:ch", "pinyin", "shuangpin:en", "doubao:en"] {
            assert!(Target::parse(text, MAC).is_err(), "{text} on macOS");
        }
        let no_mingkuai = Support {
            mingkuai: false,
            ..WIN
        };
        assert!(Target::parse("mingkuai:ch", no_mingkuai).is_err());
        let imes = [Ime::Us, Ime::Pinyin];
        let listed = Support {
            imes: Some(&imes),
            ..WIN
        };
        assert!(Target::parse("doubao", listed).is_err());
        assert!(Target::parse("pinyin:en", listed).is_ok());
    }

    #[test]
    fn startup_and_policies_parse() {
        assert_eq!(parse_startup("platform_default", WIN).unwrap(), None);
        assert!(parse_startup("us:ch", WIN).is_err());
        assert_eq!(Policy::parse("persist", WIN).unwrap(), Policy::Persist);
        assert_eq!(
            Policy::parse("fixed_per_window:us", WIN).unwrap(),
            Policy::Fixed(target(Ime::Us, None), Reach::Window)
        );
        assert!(Policy::parse("fixed_per_process:", WIN).is_err());
        assert!(Policy::parse("fixed:us", WIN).is_err());
        assert!(Policy::parse("sticky", WIN).is_err());
    }

    #[test]
    fn names_match_without_case_and_exe() {
        let name = Matcher::parse("WindowsTerminal").unwrap();
        assert!(name.matches("windowsterminal.EXE", None));
        assert!(name.matches("WindowsTerminal", None));
        assert!(!name.matches("WindowsTerminal2.exe", None));
        let plain = Matcher::parse("plain:Code.exe").unwrap();
        assert!(plain.matches("code.exe", None));
        assert!(plain.matches("Code", None));
        let bundle = Matcher::parse("com.apple.Terminal").unwrap();
        assert!(bundle.matches("Terminal", Some("com.apple.terminal")));
        assert!(Matcher::parse("plain:").is_err());
    }

    #[test]
    fn patterns_match_anywhere_without_case() {
        let re = Matcher::parse("re:^(wezterm|alacritty)$").unwrap();
        assert!(re.matches("WezTerm.exe", None));
        assert!(!re.matches("wezterm-gui.exe", None));
        let bundle = Matcher::parse(r"re:^com\.jetbrains\.").unwrap();
        assert!(bundle.matches("idea", Some("com.jetbrains.intellij")));
        assert!(!re.matches("", None));
        assert!(Matcher::parse("re:(").is_err());
    }

    fn settings(scope: Scope, rules: &[(&str, &str)]) -> Settings {
        Settings {
            scope,
            startup: None,
            rules: rules
                .iter()
                .map(|(m, p)| Rule {
                    matcher: Matcher::parse(m).unwrap(),
                    policy: Policy::parse(p, WIN).unwrap(),
                })
                .collect(),
        }
    }

    fn key(pid: u32, window: u64, exe: &str) -> FocusKey {
        FocusKey {
            pid,
            window,
            exe: exe.into(),
            bundle: None,
        }
    }

    const ZH: Snapshot = Snapshot::new(Ime::Pinyin, Some(true));
    const EN: Snapshot = Snapshot::new(Ime::Pinyin, Some(false));
    const US: Snapshot = Snapshot::new(Ime::Us, None);

    #[test]
    fn the_first_rule_that_matches_wins() {
        let s = settings(
            Scope::PerProcess,
            &[
                ("code", "fixed_per_process:us"),
                ("re:o", "persist_per_window"),
            ],
        );
        assert_eq!(
            s.kind("Code.exe", None),
            Kind::Fixed(target(Ime::Us, None), Reach::Process)
        );
        assert_eq!(s.kind("notepad.exe", None), Kind::Window);
        assert_eq!(s.kind("excel.exe", None), Kind::Process);
        let s = settings(Scope::PlatformDefault, &[("code", "inherit")]);
        assert_eq!(s.kind("code.exe", None), Kind::Untouched);
        assert!(!s.follows_focus());
    }

    #[test]
    fn a_process_keeps_its_own_state() {
        let mut state = ImeState::new(settings(Scope::PerProcess, &[]));
        let a = key(1, 10, "a.exe");
        let b = key(2, 20, "b.exe");
        // First visits leave the state and record it.
        assert_eq!(state.reading(&a, ZH), Plan::Keep);
        assert_eq!(state.reading(&b, ZH), Plan::Keep);
        // A switch of the user in b is recorded.
        assert_eq!(state.reading(&b, US), Plan::Keep);
        assert_eq!(
            state.reading(&a, US),
            Plan::Apply(target(Ime::Pinyin, Some(true)))
        );
        // What imetap restored is read back in the same window, and recorded as it is.
        assert_eq!(state.reading(&a, ZH), Plan::Keep);
        assert_eq!(state.reading(&b, ZH), Plan::Apply(target(Ime::Us, None)));
        // Another window of the same process shares the record.
        assert_eq!(
            state.reading(&key(1, 11, "a.exe"), US),
            Plan::Apply(target(Ime::Pinyin, Some(true)))
        );
    }

    #[test]
    fn each_window_keeps_its_own_state_with_per_window() {
        let mut state = ImeState::new(settings(Scope::PerWindow, &[]));
        let w1 = key(1, 10, "a.exe");
        let w2 = key(1, 11, "a.exe");
        state.reading(&w1, ZH);
        state.reading(&w2, ZH);
        state.reading(&w2, EN);
        assert_eq!(
            state.reading(&w1, EN),
            Plan::Apply(target(Ime::Pinyin, Some(true)))
        );
        state.reading(&w1, ZH);
        assert_eq!(
            state.reading(&w2, ZH),
            Plan::Apply(target(Ime::Pinyin, Some(false)))
        );
    }

    #[test]
    fn global_puts_one_state_everywhere() {
        let mut state = ImeState::new(settings(Scope::Global, &[]));
        state.reading(&key(1, 10, "a.exe"), ZH);
        state.reading(&key(1, 10, "a.exe"), US);
        assert_eq!(
            state.reading(&key(2, 20, "b.exe"), ZH),
            Plan::Apply(target(Ime::Us, None))
        );
        assert_eq!(state.reading(&key(3, 30, "c.exe"), US), Plan::Keep);
    }

    #[test]
    fn a_fixed_state_is_set_on_every_entry_and_a_switch_lasts_until_leaving() {
        let mut state = ImeState::new(settings(
            Scope::PerProcess,
            &[("term", "fixed_per_process:us")],
        ));
        let term = key(1, 10, "term.exe");
        let other = key(2, 20, "b.exe");
        let us = Plan::Apply(target(Ime::Us, None));
        assert_eq!(state.reading(&term, ZH), us);
        assert_eq!(state.reading(&term, US), Plan::Keep);
        // A switch of the user stays, also in another window of the process.
        assert_eq!(state.reading(&term, ZH), Plan::Keep);
        assert_eq!(state.reading(&key(1, 11, "term.exe"), ZH), Plan::Keep);
        state.reading(&other, ZH);
        assert_eq!(state.reading(&term, ZH), us);
        state.reading(&term, US);
        // The other process gets its own state back, and the fixed one is already in place.
        assert_eq!(
            state.reading(&other, US),
            Plan::Apply(target(Ime::Pinyin, Some(true)))
        );
        state.reading(&other, US);
        assert_eq!(state.reading(&term, US), Plan::Keep);
        // Per window, it is set on entering each window, and a switch lasts until leaving it.
        let rules = [("term", "fixed_per_window:us")];
        let mut state = ImeState::new(settings(Scope::PerProcess, &rules));
        assert_eq!(state.reading(&term, ZH), us);
        assert_eq!(state.reading(&term, ZH), Plan::Keep);
        assert_eq!(state.reading(&key(1, 11, "term.exe"), ZH), us);
    }

    #[test]
    fn a_switch_right_after_a_focus_change_is_kept() {
        let mut state = ImeState::new(settings(
            Scope::PerProcess,
            &[("term", "fixed_per_process:us")],
        ));
        let a = key(1, 10, "a.exe");
        let b = key(2, 20, "b.exe");
        state.reading(&a, ZH);
        state.reading(&b, ZH);
        // A hotkey in a before its focus change was read: recorded, not undone.
        state.switched(&a, US);
        assert_eq!(state.reading(&a, US), Plan::Keep);
        assert_eq!(
            state.reading(&b, US),
            Plan::Apply(target(Ime::Pinyin, Some(true)))
        );
        assert_eq!(state.reading(&a, ZH), Plan::Apply(target(Ime::Us, None)));
        // In a fixed process, it lasts until focus leaves.
        state.switched(&key(3, 30, "term.exe"), ZH);
        assert_eq!(state.reading(&key(3, 30, "term.exe"), ZH), Plan::Keep);
    }

    #[test]
    fn untouched_processes_change_nothing_but_still_count_as_leaving() {
        let mut state = ImeState::new(settings(Scope::PlatformDefault, &[("a", "persist")]));
        let a = key(1, 10, "a.exe");
        state.reading(&a, ZH);
        assert_eq!(state.reading(&key(2, 20, "b.exe"), US), Plan::Keep);
        assert_eq!(
            state.reading(&a, US),
            Plan::Apply(target(Ime::Pinyin, Some(true)))
        );
    }

    #[test]
    fn a_state_imetap_cannot_set_is_not_restored() {
        let mut state = ImeState::new(settings(Scope::PerProcess, &[]));
        let a = key(1, 10, "a.exe");
        let other = Snapshot::new(Ime::Other, None);
        state.reading(&a, other);
        state.reading(&key(2, 20, "b.exe"), ZH);
        assert_eq!(state.reading(&a, ZH), Plan::Keep);
        // An unknown mode restores the input method only.
        let doubao = Snapshot::new(Ime::Doubao, None);
        state.reading(&a, doubao);
        state.reading(&key(2, 20, "b.exe"), ZH);
        assert_eq!(
            state.reading(&a, ZH),
            Plan::Apply(target(Ime::Doubao, None))
        );
    }

    #[test]
    fn gone_processes_and_windows_are_dropped() {
        let mut state = ImeState::new(settings(Scope::PerWindow, &[]));
        state.reading(&key(1, 10, "a.exe"), ZH);
        state.reading(&key(1, 11, "a.exe"), ZH);
        state.reading(&key(2, 20, "b.exe"), US);
        state.prune(|pid, window| pid != 2 && window != Some(11));
        let hint = state.hold_hint();
        assert!(hint.covers(1, 10));
        assert!(!hint.covers(1, 11));
        assert!(!hint.covers(2, 20));
        // A reused process id with another executable starts afresh.
        state.reading(&key(1, 10, "new.exe"), US);
        state.reading(&key(3, 30, "c.exe"), US);
        assert_eq!(state.reading(&key(1, 10, "new.exe"), US), Plan::Keep);
        // Its fixed state is set even in the same window handle as the reading before.
        let mut state = ImeState::new(settings(
            Scope::PerProcess,
            &[("term", "fixed_per_process:us")],
        ));
        state.reading(&key(1, 10, "a.exe"), ZH);
        assert_eq!(
            state.reading(&key(1, 10, "term.exe"), ZH),
            Plan::Apply(target(Ime::Us, None))
        );
    }

    #[test]
    fn the_hold_hint_names_where_a_restore_may_follow() {
        let mut state = ImeState::new(settings(
            Scope::PlatformDefault,
            &[("term", "fixed_per_process:us"), ("a", "persist")],
        ));
        let hint = state.hold_hint();
        // A process not seen yet may be named by the fixed rule.
        assert!(hint.covers(1, 10));
        state.reading(&key(1, 10, "term.exe"), US);
        state.reading(&key(2, 20, "a.exe"), US);
        state.reading(&key(3, 30, "b.exe"), ZH);
        let hint = state.hold_hint();
        assert!(hint.covers(1, 11));
        assert!(hint.covers(2, 21));
        assert!(!hint.covers(3, 30));
        // Where the record or the fixed state is the state now, nothing is restored.
        state.reading(&key(3, 30, "b.exe"), US);
        let hint = state.hold_hint();
        assert!(!hint.covers(1, 11));
        assert!(!hint.covers(2, 21));
        assert!(!hint.covers(4, 40));
        let mut global = ImeState::new(settings(Scope::Global, &[]));
        assert!(!global.hold_hint().covers(1, 10));
        global.reading(&key(1, 10, "a.exe"), US);
        assert!(!global.hold_hint().covers(9, 90));
        global.switched(&key(1, 10, "a.exe"), ZH);
        global.reading(&key(2, 20, "b.exe"), US);
        assert!(global.hold_hint().covers(9, 90));
    }
}
