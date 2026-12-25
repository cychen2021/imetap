//! What the HUD and the tray icon show: which input method is active and, if known, whether it is
//! in Chinese or English mode.

use std::fmt;
use std::num::NonZeroU32;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU8, Ordering};

use serde::Deserialize;

/// The input methods that `imes` leaves on. All four until `cli` applies `imes`.
static ENABLED_MASK: AtomicU8 = AtomicU8::new(0b1111);

/// The input methods the tool knows about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ime {
    /// The plain US keyboard layout.
    Us,
    /// Microsoft Pinyin (Windows).
    Pinyin,
    /// Doubao IME (both platforms).
    Doubao,
    /// Apple Shuangpin (macOS).
    Shuangpin,
    /// Mingkuai, on Windows and macOS. Known only when `mingkuai_integrate.enabled` is set.
    Mingkuai,
    /// Anything else (another layout or IME).
    Other,
}

impl Ime {
    /// The English name, used in messages.
    pub fn name(self) -> &'static str {
        match self {
            Ime::Us => "US keyboard",
            Ime::Pinyin => "Microsoft Pinyin",
            Ime::Doubao => "Doubao",
            Ime::Shuangpin => "Shuangpin",
            Ime::Mingkuai => "Mingkuai",
            Ime::Other => "Other",
        }
    }

    /// The name shown on the HUD: the Chinese input methods under their Chinese names.
    pub fn display_name(self) -> &'static str {
        match self {
            Ime::Pinyin => "微软拼音",
            Ime::Doubao => "豆包",
            Ime::Shuangpin => "双拼",
            Ime::Mingkuai => "明快",
            Ime::Us | Ime::Other => self.name(),
        }
    }

    /// The bit of this input method in the enabled mask, 0 for those that cannot be disabled.
    fn bit(self) -> u8 {
        match self {
            Ime::Us => 1,
            Ime::Pinyin => 2,
            Ime::Doubao => 4,
            Ime::Shuangpin => 8,
            Ime::Mingkuai | Ime::Other => 0,
        }
    }

    /// Sets which of the input methods `us`, `pinyin`, `doubao` and `shuangpin` imetap handles, from
    /// the top-level `imes` key of `config.toml`. The others count as unknown input methods.
    pub fn set_enabled(list: &[Ime]) {
        let mask = list.iter().fold(0, |m, ime| m | ime.bit());
        ENABLED_MASK.store(mask, Ordering::Relaxed);
    }

    /// Whether `imes` can turn this input method on or off.
    pub fn is_governed(self) -> bool {
        self.bit() != 0
    }

    /// Whether imetap handles this input method. Mingkuai and `Other` are not governed by `imes`.
    pub fn is_enabled(self) -> bool {
        self.bit() == 0 || ENABLED_MASK.load(Ordering::Relaxed) & self.bit() != 0
    }

    /// Parses a command-line name (`us`, `pinyin`, `doubao`, `shuangpin`).
    pub fn parse(name: &str) -> Option<Ime> {
        match name.to_ascii_lowercase().as_str() {
            "us" => Some(Ime::Us),
            "pinyin" => Some(Ime::Pinyin),
            "doubao" => Some(Ime::Doubao),
            "shuangpin" => Some(Ime::Shuangpin),
            "mingkuai" => Some(Ime::Mingkuai),
            _ => None,
        }
    }
}

/// An sRGB colour.
pub type Rgb = [u8; 3];

/// A colour the HUD can be configured with, by name. Each has a deep shade for backgrounds, with
/// white text on it, and a bright shade for the input method's stripe, with dark text on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Color {
    Red,
    Orange,
    Green,
    Teal,
    Blue,
    Purple,
    Pink,
    Brown,
    Grey,
    Black,
}

impl Color {
    /// The deep shade, for backgrounds.
    pub fn fill(self) -> Rgb {
        match self {
            Color::Red => [0xA8, 0x32, 0x2B],
            Color::Orange => [0xB8, 0x52, 0x0A],
            Color::Green => [0x2E, 0x7D, 0x32],
            Color::Teal => [0x14, 0x74, 0x6F],
            Color::Blue => [0x1F, 0x5A, 0xA6],
            Color::Purple => [0x6A, 0x3F, 0xA0],
            Color::Pink => [0xB0, 0x3A, 0x74],
            Color::Brown => [0x6D, 0x4C, 0x41],
            Color::Grey => [0x5F, 0x63, 0x68],
            Color::Black => [0x20, 0x21, 0x24],
        }
    }

    /// The bright shade, for the stripe.
    pub fn accent(self) -> Rgb {
        match self {
            Color::Red => [0xF2, 0x7B, 0x72],
            Color::Orange => [0xFF, 0xA7, 0x4A],
            Color::Green => [0x6C, 0xD4, 0x72],
            Color::Teal => [0x45, 0xD3, 0xC9],
            Color::Blue => [0x6B, 0xAA, 0xF2],
            Color::Purple => [0xB8, 0x92, 0xF0],
            Color::Pink => [0xF2, 0x84, 0xB6],
            Color::Brown => [0xC9, 0xA4, 0x82],
            Color::Grey => [0xC4, 0xC7, 0xCC],
            Color::Black => [0x9A, 0xA0, 0xA6],
        }
    }
}

/// The colours of the HUD for one state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HudColors {
    pub background: Rgb,
    pub glyph: Rgb,
    /// The stripe on the left edge, which belongs to the input method.
    pub stripe: Rgb,
    /// The input method's label on the stripe.
    pub stripe_text: Rgb,
}

impl HudColors {
    /// Colours for a background and a stripe colour.
    pub fn new(background: Color, stripe: Color) -> HudColors {
        HudColors {
            background: background.fill(),
            glyph: [0xFF, 0xFF, 0xFF],
            stripe: stripe.accent(),
            stripe_text: [0x20, 0x21, 0x24],
        }
    }
}

/// Everything the HUD draws for one state, besides the state's glyph.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HudStyle {
    pub colors: HudColors,
    /// The big text on the stripe that names the input method.
    pub label: String,
}

/// The colours an unknown input method is given by its name, none of which means a mode.
const NAMED_COLORS: [Color; 6] = [
    Color::Purple,
    Color::Pink,
    Color::Brown,
    Color::Teal,
    Color::Green,
    Color::Orange,
];

/// A stable colour for an input method name.
pub fn color_for_name(name: &str) -> Color {
    // FNV-1a, so the colour does not change between runs.
    let hash = name.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
        (h ^ b as u64).wrapping_mul(0x0100_0000_01b3)
    });
    NAMED_COLORS[(hash % NAMED_COLORS.len() as u64) as usize]
}

/// A short label for an input method name: the first character when it is not ASCII ("简体拼音"
/// gives "简"), otherwise the first two letters or digits in upper case ("Hiragana" gives "HI").
pub fn label_for_name(name: &str) -> String {
    let name = name.trim();
    match name.chars().next() {
        Some(first) if !first.is_ascii() => first.to_string(),
        _ => {
            let label: String = name
                .chars()
                .filter(char::is_ascii_alphanumeric)
                .take(2)
                .map(|c| c.to_ascii_uppercase())
                .collect();
            if label.is_empty() { "?".into() } else { label }
        }
    }
}

/// The observable state of the foreground window's input method.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Snapshot {
    pub ime: Ime,
    /// `Some(true)` for Chinese mode, `Some(false)` for English mode, `None` when it cannot be
    /// told (the US layout has no such mode, and some input methods do not expose it).
    pub chinese: Option<bool>,
    /// The name of an input method imetap does not know (`Ime::Other`), when the system gave one.
    other: Option<NonZeroU32>,
}

/// The names of the unknown input methods seen so far, so that [`Snapshot`] can stay `Copy`.
static OTHER_NAMES: Mutex<Vec<String>> = Mutex::new(Vec::new());

impl Snapshot {
    pub const fn new(ime: Ime, chinese: Option<bool>) -> Self {
        Self {
            ime,
            chinese,
            other: None,
        }
    }

    /// Records the name the system gives to an input method imetap does not know. The HUD derives
    /// a label and a colour from it. Two different names make two different snapshots.
    pub fn with_other_name(mut self, name: &str) -> Self {
        let name = name.trim();
        if !name.is_empty() {
            let mut names = OTHER_NAMES.lock().unwrap();
            let index = names.iter().position(|n| n == name).unwrap_or_else(|| {
                names.push(name.to_string());
                names.len() - 1
            });
            self.other = NonZeroU32::new(index as u32 + 1);
        }
        self
    }

    /// The name recorded with [`with_other_name`](Self::with_other_name).
    pub fn other_name(&self) -> Option<String> {
        let index = self.other?.get() as usize - 1;
        OTHER_NAMES.lock().unwrap().get(index).cloned()
    }

    /// The big text on the HUD and in the tray icon.
    pub fn glyph(&self) -> &'static str {
        match (self.ime, self.chinese) {
            (Ime::Us, _) => "EN",
            (Ime::Other, None) => "?",
            (_, Some(true)) => "中",
            (_, Some(false)) => "EN",
            (_, None) => "中",
        }
    }

    /// The input method and mode in words, for `status` output.
    pub fn caption(&self) -> String {
        match (self.ime, self.chinese) {
            (Ime::Other, _) => self
                .other_name()
                .unwrap_or_else(|| self.ime.display_name().to_string()),
            (Ime::Us, _) => self.ime.display_name().to_string(),
            (ime, Some(true)) => format!("{} · 中文", ime.display_name()),
            (ime, Some(false)) => format!("{} · English", ime.display_name()),
            (ime, None) => ime.display_name().to_string(),
        }
    }
}

impl fmt::Display for Snapshot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ({})", self.glyph(), self.caption())
    }
}

/// What made imetap read the state, for [`WhenToShow::read`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reading {
    /// The user asked to see it: a hotkey, a double or triple tap, or the menu bar or tray icon.
    Asked,
    /// The reminder (`[reminder]`) is due.
    Reminder,
    /// The focus or the input method changed. `text_field` says whether the focus is in a text
    /// field when the HUD waits for one (`hud.wait_for_text_field`), and is `None` otherwise.
    Changed { text_field: Option<bool> },
    /// Mingkuai reported a new mode.
    MingkuaiMode,
    /// A key that types, which is a typing start (`hud.on_typing_start`) when `typing_start`. It
    /// comes for a typing start, and for any typing key while a showing is pending
    /// (`hud.wait_for_typing`).
    Typed { typing_start: bool },
}

/// What [`WhenToShow::read`] decided.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Decision {
    /// The state differs from the last one read, so the tray icon must follow.
    pub changed: bool,
    /// The HUD shows.
    pub show: bool,
}

/// When the HUD shows, the same on both platforms. It remembers the last state read, the state the
/// last time the focus was in a text field, and with `hud.wait_for_typing` the window where a passive showing
/// waits for typing.
#[derive(Debug, Default)]
pub struct WhenToShow {
    /// Show the HUD when the state changes without being asked (`hud.on_window_switch`).
    on_window_switch: bool,
    /// Passive showings wait for typing (`hud.wait_for_typing`).
    wait_for_typing: bool,
    /// The window of the last reading, as the platform names it.
    window: u64,
    /// The window where a passive showing waits for a typing key.
    pending: Option<u64>,
    /// `seen` and `last_text` before the pending showing, which they go back to when it is
    /// dropped: the state it would have shown was never seen.
    before_pending: (Option<Snapshot>, Option<Snapshot>),
    /// The last state read.
    last: Option<Snapshot>,
    /// The state a window switch showing compares with: the last state read, unless a pending
    /// showing of a later one was dropped.
    seen: Option<Snapshot>,
    last_text: Option<Snapshot>,
    /// The state the HUD last showed, which a typing start compares with.
    shown: Option<Snapshot>,
}

impl WhenToShow {
    /// The rule with `hud.on_window_switch` and `hud.wait_for_typing`.
    pub fn new(on_window_switch: bool, wait_for_typing: bool) -> WhenToShow {
        WhenToShow {
            on_window_switch,
            wait_for_typing,
            ..WhenToShow::default()
        }
    }

    /// Records the window that has the focus, before a reading. A showing pending for another
    /// window is dropped, and the state it would have shown no longer counts as seen, so coming
    /// back to a window in the state seen there before is no change.
    pub fn focus(&mut self, window: u64) {
        self.window = window;
        if self.pending.is_some_and(|pending| pending != window) {
            self.pending = None;
            (self.seen, self.last_text) = self.before_pending;
        }
    }

    /// Whether a passive showing waits for typing, so typing keys must be read.
    pub fn pending(&self) -> bool {
        self.pending.is_some()
    }

    /// The last state read, if any.
    pub fn last(&self) -> Option<Snapshot> {
        self.last
    }

    /// Takes a new reading of the state and decides whether the HUD shows.
    ///
    /// - Asked: it always shows.
    /// - The reminder: it shows.
    /// - A change without a text field rule: it shows when the state differs from the last one,
    ///   except for the very first reading.
    /// - A change when only text fields count: outside a text field nothing shows and the state
    ///   there is kept, so leaving a Chinese text box for a window without one and coming back is
    ///   no change. Inside one, the HUD shows when the state differs from the last text field.
    /// - A new mode of Mingkuai: it shows when Mingkuai is the active input method and the state
    ///   changed.
    /// - A typing key: a showing pending for the window shows. A typing start shows too, when the
    ///   state differs from the one the HUD last showed. Both on one key show once.
    ///
    /// With `hud.wait_for_typing`, the passive showings (a change and the reminder) do not show but become
    /// pending for the window, until a typing key there, a reading in another window, or any other
    /// showing.
    pub fn read(&mut self, now: Snapshot, reading: Reading) -> Decision {
        let before = (self.seen, self.last_text);
        let changed = self.last != Some(now);
        let unseen = self.seen != Some(now);
        let first = self.last.is_none();
        self.last = Some(now);
        self.seen = Some(now);
        let show = match reading {
            Reading::Asked => {
                self.last_text = Some(now);
                true
            }
            Reading::Reminder => {
                self.last_text = Some(now);
                true
            }
            Reading::Changed { text_field: None } => unseen && !first && self.on_window_switch,
            Reading::Changed {
                text_field: Some(false),
            } => false,
            Reading::Changed {
                text_field: Some(true),
            } => {
                let due = self.last_text.is_some_and(|before| before != now);
                self.last_text = Some(now);
                due && self.on_window_switch
            }
            Reading::MingkuaiMode => changed && now.ime == Ime::Mingkuai,
            Reading::Typed { typing_start } => {
                let due = self.pending.take().is_some();
                let show = due || (typing_start && self.shown != Some(now));
                // Typing goes into a text field, and its state now shows, so a window switch
                // reading of the same field that is still on its way shows nothing more.
                if show {
                    self.last_text = Some(now);
                }
                show
            }
        };
        let passive = matches!(reading, Reading::Changed { .. } | Reading::Reminder);
        if show && !passive {
            // A showing at once, such as a new mode of Mingkuai, shows what a pending one would.
            self.pending = None;
        }
        if show && passive && self.wait_for_typing {
            if self.pending.is_none() {
                self.before_pending = before;
            }
            self.pending = Some(self.window);
            return Decision {
                changed,
                show: false,
            };
        }
        if show {
            self.shown = Some(now);
        }
        Decision { changed, show }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glyph_and_caption_follow_the_mode() {
        let s = Snapshot::new(Ime::Pinyin, Some(true));
        assert_eq!((s.glyph(), s.caption().as_str()), ("中", "微软拼音 · 中文"));
        let s = Snapshot::new(Ime::Doubao, Some(false));
        assert_eq!((s.glyph(), s.caption().as_str()), ("EN", "豆包 · English"));
        // The US layout has no mode.
        let s = Snapshot::new(Ime::Us, None);
        assert_eq!((s.glyph(), s.caption().as_str()), ("EN", "US keyboard"));
        // Without a mode, the caption falls back to the name.
        let s = Snapshot::new(Ime::Shuangpin, None);
        assert_eq!((s.glyph(), s.caption().as_str()), ("中", "双拼"));
    }

    #[test]
    fn names_parse_case_insensitively() {
        assert_eq!(Ime::parse("US"), Some(Ime::Us));
        assert_eq!(Ime::parse("Doubao"), Some(Ime::Doubao));
        assert_eq!(Ime::parse("nope"), None);
    }

    #[test]
    fn the_hud_shows_on_a_change_or_when_asked() {
        let zh = Snapshot::new(Ime::Doubao, Some(true));
        let en = Snapshot::new(Ime::Us, None);
        let changed = Reading::Changed { text_field: None };
        let mut when = WhenToShow::new(true, false);
        // The first reading is no change worth showing, but asking always shows.
        assert_eq!(
            when.read(zh, changed),
            Decision {
                changed: true,
                show: false
            }
        );
        assert_eq!(
            when.read(zh, changed),
            Decision {
                changed: false,
                show: false
            }
        );
        assert_eq!(
            when.read(zh, Reading::Asked),
            Decision {
                changed: false,
                show: true
            }
        );
        assert_eq!(
            when.read(en, changed),
            Decision {
                changed: true,
                show: true
            }
        );
        // With `on_window_switch` off, only asking shows.
        let mut when = WhenToShow::new(false, false);
        when.read(zh, changed);
        assert!(!when.read(en, changed).show);
        assert!(when.read(en, Reading::Asked).show);
        // A new mode of Mingkuai shows only while Mingkuai is active and the state changed.
        let mk_zh = Snapshot::new(Ime::Mingkuai, Some(true));
        let mk_en = Snapshot::new(Ime::Mingkuai, Some(false));
        assert!(!when.read(en, Reading::MingkuaiMode).show);
        assert!(when.read(mk_zh, Reading::MingkuaiMode).show);
        assert!(!when.read(mk_zh, Reading::MingkuaiMode).show);
        assert!(when.read(mk_en, Reading::MingkuaiMode).show);
        // A typing start shows when the state differs from the one the HUD last showed, here after
        // a change that did not show. It sets the text field baseline, so a late window switch
        // reading of the same field shows nothing.
        let typing_start = Reading::Typed { typing_start: true };
        assert!(when.read(en, typing_start).show);
        assert!(!when.read(en, typing_start).show);
        when.read(zh, changed);
        assert!(when.read(zh, Reading::Asked).show);
        assert!(!when.read(zh, typing_start).show);
        when.read(en, changed);
        assert!(when.read(en, typing_start).show);
        let mut when = WhenToShow::new(true, false);
        let text = Reading::Changed {
            text_field: Some(true),
        };
        when.read(zh, text);
        assert!(when.read(en, typing_start).show);
        assert!(!when.read(en, text).show);
    }

    #[test]
    fn passive_showings_wait_for_typing_in_their_window() {
        let zh = Snapshot::new(Ime::Doubao, Some(true));
        let en = Snapshot::new(Ime::Us, None);
        let changed = Reading::Changed { text_field: None };
        let typed = |typing_start| Reading::Typed { typing_start };
        let mut when = WhenToShow::new(true, true);
        when.focus(1);
        when.read(zh, changed);
        // A window switch to another state waits, and the first key typed there shows it, once.
        when.focus(2);
        assert!(!when.read(en, changed).show);
        assert!(when.pending());
        assert!(when.read(en, typed(false)).show);
        assert!(!when.read(en, typed(false)).show);
        // Passing through a window without typing shows nothing.
        when.focus(3);
        assert!(!when.read(zh, changed).show);
        when.focus(4);
        assert!(!when.pending());
        assert!(!when.read(zh, typed(false)).show);
        // Going back to a window in the state seen there, without typing on the way, shows nothing.
        when.focus(2);
        when.read(en, changed);
        assert!(when.read(en, typed(false)).show);
        when.focus(3);
        assert!(!when.read(zh, changed).show);
        when.focus(2);
        let back = when.read(en, changed);
        // The tray follows the state read.
        assert!(back.changed && !back.show);
        assert!(!when.pending());
        assert!(!when.read(en, typed(false)).show);
        when.focus(4);
        when.read(zh, changed);
        // The reminder waits too, and a pending showing and a typing start on one key show once.
        assert!(!when.read(zh, Reading::Reminder).show);
        assert!(when.read(zh, typed(true)).show);
        assert!(!when.read(zh, typed(true)).show);
        // Asking shows at once and drops what waits, and so does a new mode of Mingkuai.
        when.focus(5);
        when.read(en, changed);
        assert!(when.read(en, Reading::Asked).show);
        assert!(!when.pending());
        when.read(Snapshot::new(Ime::Mingkuai, Some(true)), changed);
        assert!(when.pending());
        let mk_en = Snapshot::new(Ime::Mingkuai, Some(false));
        assert!(when.read(mk_en, Reading::MingkuaiMode).show);
        assert!(!when.pending());
    }

    #[test]
    fn only_text_fields_count_for_window_switch_huds() {
        let zh = Snapshot::new(Ime::Doubao, Some(true));
        let en = Snapshot::new(Ime::Us, None);
        let text = |in_text_field| Reading::Changed {
            text_field: Some(in_text_field),
        };
        let mut when = WhenToShow::new(true, false);
        // The first reading in a text field only sets the baseline.
        assert!(!when.read(zh, text(true)).show);
        // A Chinese text box, then a window without a text field, then the Chinese text box again.
        assert!(!when.read(en, text(false)).show);
        assert!(!when.read(zh, text(true)).show);
        // Another text field with a different state does show.
        assert!(when.read(en, text(true)).show);
        // And back.
        assert!(when.read(zh, text(true)).show);
        assert!(!when.read(zh, text(true)).show);
        // Asking sets the baseline too, so the same state in the next text field shows nothing.
        when.read(en, Reading::Asked);
        assert!(!when.read(en, text(true)).show);
    }

    #[test]
    fn names_make_labels_and_stable_colours() {
        assert_eq!(label_for_name("简体拼音"), "简");
        assert_eq!(label_for_name("Hiragana"), "HI");
        assert_eq!(label_for_name("  Dvorak "), "DV");
        assert_eq!(label_for_name("A"), "A");
        assert_eq!(label_for_name("-"), "?");
        assert_eq!(color_for_name("Hiragana"), color_for_name("Hiragana"));
        assert!(!matches!(
            color_for_name("anything"),
            Color::Red | Color::Blue
        ));
    }

    #[test]
    fn different_unknown_input_methods_are_different_snapshots() {
        let a = Snapshot::new(Ime::Other, None).with_other_name("Hiragana");
        let b = Snapshot::new(Ime::Other, None).with_other_name("Dvorak");
        let c = Snapshot::new(Ime::Other, None).with_other_name("Hiragana");
        assert_ne!(a, b);
        assert_eq!(a, c);
        assert_ne!(a, Snapshot::new(Ime::Other, None));
        assert_eq!(a.other_name().as_deref(), Some("Hiragana"));
        assert_eq!(a.caption(), "Hiragana");
        assert_eq!(Snapshot::new(Ime::Other, None).caption(), "Other");
    }
}
