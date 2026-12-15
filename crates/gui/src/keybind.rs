//! App shortcuts: the chords that run commands, from the defaults and the
//! user's overrides in Settings > Shortcuts.
//!
//! Logical chords normalize shifted symbols with a US layout: GPUI can
//! report ctrl+shift+1 as ctrl+`!`, so `!` becomes shift+`1`. Physical chords
//! name the key's position and use the pressed modifiers instead.

use std::collections::{HashMap, hash_map::Entry};

use gpui_kit::{Keystroke, Modifiers};

use crate::{
    keymap,
    keys::{self, Physical},
    server_keymap::BindingSource,
    settings::{ShortcutEntry, default_shortcuts},
    workspace::Command,
};

/// Shifted symbols and the key that types them on a US layout.
const SHIFTED: &[(char, char)] = &[
    ('!', '1'),
    ('@', '2'),
    ('#', '3'),
    ('$', '4'),
    ('%', '5'),
    ('^', '6'),
    ('&', '7'),
    ('*', '8'),
    ('(', '9'),
    (')', '0'),
    ('_', '-'),
    ('+', '='),
    ('{', '['),
    ('}', ']'),
    ('|', '\\'),
    (':', ';'),
    ('"', '\''),
    ('<', ','),
    ('>', '.'),
    ('?', '/'),
    ('~', '`'),
];

pub(crate) fn shifted_symbol(base: char) -> Option<char> {
    SHIFTED.iter().find_map(|&(symbol, key)| (key == base).then_some(symbol))
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Key {
    /// Lowercase GPUI key name, never a shifted symbol.
    Logical(String),
    /// Rex keycode name, such as `key_a` for `[KeyA]`.
    Physical(&'static str),
}

/// One logical key or physical key position, with its modifiers.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Chord {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub sup: bool,
    key: Key,
}

impl Chord {
    pub fn from_keystroke(k: &Keystroke) -> Option<Self> {
        let m = &k.modifiers;
        Self::normalized(m.control, m.alt, m.shift, m.platform, &k.key)
    }

    fn from_physical(name: &'static str, shift: bool, m: &Modifiers) -> Self {
        Self { ctrl: m.control, alt: m.alt, shift, sup: m.platform, key: Key::Physical(name) }
    }

    /// Reads a shortcut from Settings or the server, including `[KeyA]` codes.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        // A trailing `+` is the key itself, as in `Ctrl++`.
        let (mods, key) = match text.strip_suffix("++") {
            Some(rest) => (rest, "+"),
            None => match text.rsplit_once('+') {
                Some((mods, key)) => (mods, key),
                None => ("", text),
            },
        };
        let (mut ctrl, mut alt, mut shift, mut sup) = (false, false, false, false);
        for m in mods.split('+').filter(|m| !m.is_empty()) {
            match m.trim().to_ascii_lowercase().as_str() {
                "ctrl" | "control" => ctrl = true,
                "alt" => alt = true,
                "shift" => shift = true,
                "super" | "meta" | "cmd" => sup = true,
                _ => return None,
            }
        }
        let key = key.trim();
        if let Some(code) = key.strip_prefix('[').and_then(|code| code.strip_suffix(']')) {
            return Some(Self { ctrl, alt, shift, sup, key: Key::Physical(keymap::parse_shortcut_code(code)?) });
        }
        let key = match key.to_ascii_lowercase().as_str() {
            "pgup" | "pageup" => "pageup".to_owned(),
            "pgdn" | "pagedown" => "pagedown".to_owned(),
            "return" => "enter".to_owned(),
            "esc" => "escape".to_owned(),
            "del" => "delete".to_owned(),
            k => k.to_owned(),
        };
        Self::normalized(ctrl, alt, shift, sup, &key)
    }

    fn normalized(ctrl: bool, alt: bool, mut shift: bool, sup: bool, key: &str) -> Option<Self> {
        if matches!(key, "" | "shift" | "control" | "alt" | "platform" | "function" | "capslock") {
            return None;
        }
        let mut chars = key.chars();
        let key = match (chars.next(), chars.next()) {
            (Some(c), None) => {
                if let Some((_, base)) = SHIFTED.iter().find(|(s, _)| *s == c) {
                    shift = true;
                    base.to_string()
                } else if c.is_ascii_uppercase() {
                    shift = true;
                    c.to_ascii_lowercase().to_string()
                } else {
                    c.to_string()
                }
            }
            _ => match key {
                "return" => "enter".to_owned(),
                k => k.to_ascii_lowercase(),
            },
        };
        Some(Self { ctrl, alt, shift, sup, key: Key::Logical(key) })
    }

    pub fn logical_key(&self) -> Option<&str> {
        match &self.key {
            Key::Logical(key) => Some(key),
            Key::Physical(_) => None,
        }
    }

    /// The Rex keycode name, such as `key_a` for `[KeyA]`.
    pub fn physical_key(&self) -> Option<&'static str> {
        match self.key {
            Key::Physical(code) => Some(code),
            Key::Logical(_) => None,
        }
    }

    fn is_function_key(&self) -> bool {
        self.logical_key()
            .and_then(|key| key.strip_prefix('f'))
            .is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
    }

    /// The spelling Rex's keymaps use, such as `ctrl+shift+p` or `esc`.
    pub fn server_spelling(&self) -> String {
        let mut out = String::new();
        for (on, name) in [(self.ctrl, "ctrl+"), (self.alt, "alt+"), (self.shift, "shift+"), (self.sup, "super+")] {
            if on {
                out.push_str(name);
            }
        }
        match &self.key {
            Key::Logical(key) => out.push_str(if key == "escape" { "esc" } else { key }),
            Key::Physical(code) => {
                out.push('[');
                out.push_str(&keymap::shortcut_code(code));
                out.push(']');
            }
        }
        out
    }

    /// The hint the palette, menus and tooltips show, such as `Ctrl+Shift+D`
    /// or `Ctrl+PgDn`. It is one spelling everywhere: the one the palette
    /// has always used.
    pub fn hint(&self) -> String {
        let key = match &self.key {
            Key::Logical(key) => key_hint(key),
            Key::Physical(code) => physical_hint(code),
        };
        let mut parts: Vec<&str> = Vec::new();
        for (on, name) in [(self.ctrl, "Ctrl"), (self.alt, "Alt"), (self.shift, "Shift"), (self.sup, "Super")] {
            if on {
                parts.push(name);
            }
        }
        parts.push(&key);
        parts.join("+")
    }
}

fn key_name(key: &str) -> String {
    match key {
        "pageup" => "PgUp".to_owned(),
        "pagedown" => "PgDn".to_owned(),
        "enter" => "Enter".to_owned(),
        "space" => "Space".to_owned(),
        "escape" => "Esc".to_owned(),
        "tab" => "Tab".to_owned(),
        "backspace" => "Backspace".to_owned(),
        "delete" => "Delete".to_owned(),
        "insert" => "Insert".to_owned(),
        "home" => "Home".to_owned(),
        "end" => "End".to_owned(),
        "left" => "Left".to_owned(),
        "right" => "Right".to_owned(),
        "up" => "Up".to_owned(),
        "down" => "Down".to_owned(),
        k => k.to_uppercase(),
    }
}

pub(crate) fn key_hint(key: &str) -> String {
    match key {
        "enter" => "⏎".to_owned(),
        "left" => "←".to_owned(),
        "right" => "→".to_owned(),
        "up" => "↑".to_owned(),
        "down" => "↓".to_owned(),
        _ => key_name(key),
    }
}

fn physical_hint(code: &str) -> String {
    physical_logical(code).map_or_else(|| keymap::shortcut_code(code), key_hint)
}

/// The US logical name of a physical key, where the position implies one.
pub(crate) fn physical_logical(code: &str) -> Option<&str> {
    Some(match code {
        "minus" | "numpad_subtract" => "-",
        "equal" | "numpad_equal" => "=",
        "bracket_left" => "[",
        "bracket_right" => "]",
        "semicolon" => ";",
        "quote" => "'",
        "backquote" => "`",
        "backslash" => "\\",
        "comma" | "numpad_comma" => ",",
        "period" | "numpad_decimal" => ".",
        "slash" | "numpad_divide" => "/",
        "numpad_add" => "+",
        "numpad_multiply" => "*",
        "numpad_paren_left" => "(",
        "numpad_paren_right" => ")",
        "arrow_left" => "left",
        "arrow_right" => "right",
        "arrow_up" => "up",
        "arrow_down" => "down",
        "page_up" => "pageup",
        "page_down" => "pagedown",
        "numpad_enter" => "enter",
        "escape" | "backspace" | "tab" | "enter" | "space" | "home" | "end" | "insert" | "delete" => code,
        _ => {
            if let Some(key) = code.strip_prefix("key_").or_else(|| code.strip_prefix("digit_")) {
                key
            } else {
                code.strip_prefix("numpad_").filter(|n| n.len() == 1)?
            }
        }
    })
}

/// A round-trippable spelling, including brackets for physical keys.
impl std::fmt::Display for Chord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for (on, name) in [(self.ctrl, "Ctrl+"), (self.alt, "Alt+"), (self.shift, "Shift+"), (self.sup, "Super+")] {
            if on {
                f.write_str(name)?;
            }
        }
        match &self.key {
            Key::Logical(key) => f.write_str(&key_name(key)),
            Key::Physical(code) => write!(f, "[{}]", keymap::shortcut_code(code)),
        }
    }
}

/// The two ways a binding can name this press, in the active layout or by position.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyPress {
    logical: Option<Chord>,
    physical: Option<Chord>,
}

impl KeyPress {
    /// Inspect a chord as written, without guessing its other spelling on this keyboard.
    pub(crate) fn exact(chord: Chord) -> Self {
        if chord.physical_key().is_some() {
            Self { logical: None, physical: Some(chord) }
        } else {
            Self { logical: Some(chord), physical: None }
        }
    }

    pub fn new(k: &Keystroke, physical: Option<Physical>) -> Option<Self> {
        // Rex's chords cannot name AltGr, and text must not become a logical
        // shortcut. An empty press still lets modes and pending sequences see a miss.
        let altgr = physical.is_some_and(|p| p.altgr.is_some());
        let logical = if keys::altgr_text(k, physical).is_some() { None } else { Chord::from_keystroke(k) };
        let physical = physical
            .filter(|p| p.altgr.is_none())
            .and_then(|p| p.name.map(|name| Chord::from_physical(name, p.shift, &k.modifiers)));
        (altgr || logical.is_some() || physical.is_some()).then_some(Self { logical, physical })
    }

    pub fn logical(&self) -> Option<&Chord> {
        self.logical.as_ref()
    }

    /// Escape with no modifiers, by name and by position, as a keyboard
    /// reports it.
    pub fn bare_escape() -> Self {
        Self {
            logical: Chord::parse("Escape"),
            physical: Some(Chord::from_physical("escape", false, &Modifiers::default())),
        }
    }

    /// With nothing typed, a bare Escape leaves the top mode unless that mode
    /// binds or blocks it.
    pub fn is_bare_escape(&self) -> bool {
        self.logical()
            .is_some_and(|key| key.logical_key() == Some("escape") && !(key.ctrl || key.alt || key.shift || key.sup))
    }

    fn candidates(&self) -> impl Iterator<Item = &Chord> {
        self.logical.iter().chain(self.physical.iter())
    }

    pub fn matches(&self, chord: &Chord) -> bool {
        self.candidates().any(|c| c == chord)
    }

    /// The pending sequence chip shows what was typed before a binding wins.
    pub fn hint(&self) -> String {
        self.candidates().next().map(Chord::hint).unwrap_or_default()
    }
}

/// Why a chord can't be a shortcut, or `None` when it can. Shortcuts take
/// keys before the terminal sees them, so they mustn't take keys that
/// typing or terminal programs need.
pub fn refusal(chord: &Chord) -> Option<String> {
    if chord.sup {
        return Some("Super belongs to the desktop".to_owned());
    }
    if !chord.ctrl && !chord.alt && !chord.is_function_key() {
        return Some("A shortcut needs Ctrl or Alt, or a function key".to_owned());
    }
    let control_code = chord.logical_key().is_some_and(|key| {
        (key.len() == 1 && key.chars().all(|c| c.is_ascii_lowercase()))
            || matches!(key, "[" | "\\" | "]" | "/" | "space")
    });
    if chord.ctrl && !chord.shift && !chord.alt && control_code {
        return Some(format!("{chord} is a terminal control key"));
    }
    None
}

/// The command a shortcut ID runs.
pub fn command(id: &str) -> Option<Command> {
    // Its earlier name, which saved shortcuts can still use.
    let id = if id == "app.go_back" { "app.navigate_back" } else { id };
    crate::commands::shortcut_command(id)
}

/// The chords a shortcut entry runs on, in order. An entry the user cleared
/// has none.
pub fn effective_chords(entry: &ShortcutEntry) -> Vec<Chord> {
    entry.effective_keys().into_iter().filter_map(Chord::parse).collect()
}

/// Pairs of shortcut IDs whose chords are the same, with that chord: every
/// key of every action, so a key shared by two actions is always reported.
pub fn conflicts<'a>(entries: impl IntoIterator<Item = &'a ShortcutEntry>) -> Vec<(String, String, Chord)> {
    let mut seen: Vec<(Chord, &str)> = Vec::new();
    let mut out = Vec::new();
    for e in entries {
        for chord in effective_chords(e) {
            if let Some((_, other)) = seen.iter().find(|(c, _)| *c == chord) {
                out.push(((*other).to_owned(), e.id.clone(), chord.clone()));
            }
            seen.push((chord, &e.id));
        }
    }
    out
}

#[cfg(test)]
pub fn record(entries: &mut [ShortcutEntry], id: &str, chord: &Chord) -> Result<(), String> {
    record_for_install(entries, &[], id, chord)
}

/// Binds `chord` to the entry `id`, as recording a shortcut in Settings
/// does. Pressing an entry's default chord clears its override. Fails with
/// the reason to show when the chord is refused or another entry has it.
pub fn record_for_install(
    entries: &mut [ShortcutEntry],
    unavailable: &[ShortcutEntry],
    id: &str,
    chord: &Chord,
) -> Result<(), String> {
    if let Some(reason) = refusal(chord) {
        return Err(reason);
    }
    let taken = |e: &&ShortcutEntry| e.id != id && effective_chords(e).contains(chord);
    if let Some(other) = entries.iter().find(taken) {
        return Err(format!("{chord} is already {}", other.label()));
    }
    if let Some(other) = unavailable.iter().find(taken) {
        return Err(format!("{chord} is saved for {} on tarball installs.", other.label()));
    }
    let Some(entry) = entries.iter_mut().find(|e| e.id == id) else { return Err(format!("No shortcut {id}")) };
    let mut keys: Vec<String> = entry.effective_keys().into_iter().map(str::to_owned).collect();
    if !keys.iter().any(|k| Chord::parse(k).as_ref() == Some(chord)) {
        keys.push(chord.to_string());
    }
    entry.custom_keys = (keys != entry.defaults()).then_some(keys);
    Ok(())
}

/// Takes one key away from the entry `id`, the others staying: an action can
/// carry several, so a key is removed one at a time.
pub fn remove_key(entries: &mut [ShortcutEntry], id: &str, key: &str) {
    let Some(entry) = entries.iter_mut().find(|e| e.id == id) else { return };
    let mut keys: Vec<String> = entry.effective_keys().into_iter().map(str::to_owned).collect();
    keys.retain(|k| k != key);
    entry.custom_keys = (keys != entry.defaults()).then_some(keys);
}

/// Leaves the entry `id` with no key. An entry with no default just loses
/// its override.
pub fn clear(entries: &mut [ShortcutEntry], id: &str) {
    if let Some(entry) = entries.iter_mut().find(|e| e.id == id) {
        entry.custom_keys = (!entry.default_keys.is_empty()).then(Vec::new);
    }
}

/// The keys the user chose, as `init.lua` calls: a `rex.bind` for each key
/// an action gained and a `rex.unbind` for each default key it lost, so the
/// file says what Settings > Shortcuts shows. An action left at its defaults
/// says nothing, as the file already has them.
pub fn lua_export(entries: &[ShortcutEntry]) -> String {
    let mut lines = vec!["-- Rex shortcuts recorded in rex-gui".to_owned()];
    for entry in entries.iter().filter(|e| e.custom_keys.is_some()) {
        let Some((action, args)) = crate::commands::shortcut_action(&entry.id) else { continue };
        let custom = entry.custom_keys.clone().unwrap_or_default();
        let kept: Vec<String> = custom.iter().filter_map(|k| Chord::parse(k)).map(|c| c.server_spelling()).collect();
        for key in &kept {
            lines.push(format!("rex.bind(\"{key}\", \"{action}\"{})", lua_args(args.as_ref())));
        }
        for key in entry.defaults().iter().filter_map(|k| Chord::parse(k)).map(|c| c.server_spelling()) {
            if !kept.contains(&key) {
                lines.push(format!("rex.unbind(\"{key}\")"));
            }
        }
    }
    lines.join("\n") + "\n"
}

/// An action's arguments as the table `rex.bind` takes, or nothing.
fn lua_args(args: Option<&serde_json::Value>) -> String {
    let Some(serde_json::Value::Object(map)) = args else { return String::new() };
    let fields: Vec<String> = map
        .iter()
        .map(|(key, value)| match value {
            serde_json::Value::String(text) => format!("{key} = \"{text}\""),
            other => format!("{key} = {other}"),
        })
        .collect();
    format!(", {{ {} }}", fields.join(", "))
}

/// A Settings > Shortcuts query can name a chord or an explicit position.
/// A plain word is a search for a name, not a key.
pub fn parse_filter_chord(text: &str) -> Option<Chord> {
    let text = text.trim();
    if let Some((label, key)) = text.split_once(':')
        && label.eq_ignore_ascii_case("key")
    {
        return Chord::parse(key);
    }
    let normalized = text.replace(' ', "+");
    let chord = Chord::parse(&normalized)?;
    let modifier = chord.ctrl || chord.alt || chord.sup || chord.shift;
    (modifier || chord.is_function_key() || chord.physical_key().is_some()).then_some(chord)
}

#[derive(Debug, PartialEq, Eq)]
pub enum LookupWinner<'a> {
    Editable(&'a ShortcutEntry),
    ReadOnly { title: String, source: BindingSource },
    Prefix,
    Handled,
    Unbound,
}

#[derive(Debug)]
pub struct ShortcutLookup<'a> {
    pub winner: LookupWinner<'a>,
    pub inactive: Vec<&'a ShortcutEntry>,
    /// A name and a position can describe the same press. These bindings can go first.
    pub alternatives: Vec<(Chord, LookupWinner<'a>)>,
}

/// The normal-mode winner for the named chord and any Settings rows holding it.
/// An effective action is editable only if Settings has that exact binding.
pub fn lookup_chord<'a>(entries: &'a [ShortcutEntry], chord: &Chord, workspace: Option<&Keymap>) -> ShortcutLookup<'a> {
    let local;
    let keys = match workspace {
        Some(keys) => keys,
        None => {
            local = Keymap::new(entries);
            &local
        }
    };
    let exact = keys.by_chord.get(chord);
    let (winner, inactive) = lookup_binding(entries, chord, exact);
    let mut alternatives: Vec<_> = keys
        .by_chord
        .iter()
        .filter(|(other, binding)| {
            exact.is_none_or(|exact| binding.order < exact.order) && may_share_press(chord, other)
        })
        .collect();
    alternatives.sort_by_key(|(_, binding)| binding.order);
    let alternatives = alternatives
        .into_iter()
        .map(|(chord, binding)| (chord.clone(), lookup_binding(entries, chord, Some(binding)).0))
        .collect();
    ShortcutLookup { winner, inactive, alternatives }
}

fn may_share_press(a: &Chord, b: &Chord) -> bool {
    let (logical, physical, key) = match (&a.key, &b.key) {
        (Key::Logical(key), Key::Physical(_)) => (a, b, key),
        (Key::Physical(_), Key::Logical(key)) => (b, a, key),
        _ => return false,
    };
    if (a.ctrl, a.alt, a.sup) != (b.ctrl, b.alt, b.sup) {
        return false;
    }
    if logical.shift == physical.shift {
        return true;
    }
    // GPUI strips Shift from single-character symbols. Normalizing a known
    // shifted symbol can also add Shift, even if its layout didn't need it.
    let mut chars = key.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) if logical.shift => shifted_symbol(c).is_some(),
        (Some(c), None) => !c.is_alphabetic(),
        _ => false,
    }
}

fn lookup_binding<'a>(
    entries: &'a [ShortcutEntry],
    chord: &Chord,
    binding: Option<&Binding>,
) -> (LookupWinner<'a>, Vec<&'a ShortcutEntry>) {
    let mut inactive: Vec<_> = entries.iter().filter(|e| effective_chords(e).contains(chord)).collect();
    let winner = match binding {
        Some(binding) => match &binding.lookup {
            BindingLookup::Local(id) => {
                let index = inactive.iter().position(|e| e.id == *id);
                index.map_or(LookupWinner::Unbound, |index| LookupWinner::Editable(inactive.remove(index)))
            }
            BindingLookup::Action { entry, args, source } => {
                let index = inactive.iter().position(|e| {
                    match source {
                        BindingSource::Default if e.custom_keys.is_none() => {}
                        BindingSource::Settings if e.custom_keys.is_some() => {}
                        _ => return false,
                    }
                    crate::commands::shortcut_action(&e.id).is_some_and(|(name, expected)| {
                        entry.name == Some(name) && action_args(&expected) == action_args(args)
                    })
                });
                if let Some(index) = index {
                    LookupWinner::Editable(inactive.remove(index))
                } else {
                    let title = crate::commands::without_ellipsis(&entry.title);
                    let title = match binding.command {
                        Some(Command::GoToTabNumber(index)) => format!("{title} {index}"),
                        Some(Command::GoToLastTab) => "Go to Last Tab".to_owned(),
                        _ => title.to_owned(),
                    };
                    LookupWinner::ReadOnly { title, source: *source }
                }
            }
            BindingLookup::Prefix => LookupWinner::Prefix,
            BindingLookup::Handled => LookupWinner::Handled,
        },
        None => LookupWinner::Unbound,
    };
    (winner, inactive)
}

fn action_args(args: &Option<serde_json::Value>) -> Option<&serde_json::Value> {
    args.as_ref().filter(|value| !value.as_object().is_some_and(|map| map.is_empty()))
}

#[derive(Debug, PartialEq)]
pub enum PressBinding {
    Command(Command),
    /// The first match is a sequence or an action the app lookup cannot run.
    Reserved,
    Unbound,
}

#[derive(Clone, Debug)]
struct Binding {
    order: usize,
    command: Option<Command>,
    lookup: BindingLookup,
}

#[derive(Clone, Debug)]
enum BindingLookup {
    Local(String),
    Action { entry: &'static crate::commands::Entry, args: Option<serde_json::Value>, source: BindingSource },
    Prefix,
    Handled,
}

#[derive(Clone, Debug)]
pub struct Keymap {
    from_server: bool,
    by_chord: HashMap<Chord, Binding>,
    /// The chord each command's hint shows.
    hints: Vec<(Command, Chord)>,
}

impl Default for Keymap {
    fn default() -> Self {
        Self::new(&default_shortcuts())
    }
}

impl Keymap {
    pub fn is_resolved(&self) -> bool {
        self.from_server
    }

    /// A saved binding wins over a default, as it does in the server keymap.
    pub fn new(entries: &[ShortcutEntry]) -> Self {
        let mut keys = Self { from_server: false, by_chord: HashMap::new(), hints: Vec::new() };
        let custom = entries.iter().filter(|e| e.custom_keys.is_some());
        let defaults = entries.iter().filter(|e| e.custom_keys.is_none());
        for e in custom.chain(defaults) {
            let Some(cmd) = command(&e.id) else { continue };
            for chord in effective_chords(e) {
                keys.insert(chord, Some(cmd.clone()), BindingLookup::Local(e.id.clone()));
            }
        }
        keys
    }

    /// The single-key bindings outside every mode that run one of this
    /// client's commands, from a keymap the server resolved. The first
    /// available binding on a key wins, as in key handling.
    pub fn from_server(map: &crate::server_keymap::ServerKeymap, actions: &crate::actions::ClientActions) -> Self {
        let mut keys = Self { from_server: true, by_chord: HashMap::new(), hints: Vec::new() };
        // Sequences and server-only actions reserve their place in the
        // order without running a command in the app shortcut lookup.
        for b in map.first_keys(|name| actions.performs(name)) {
            if b.keys.len() != 1 {
                keys.insert(b.keys[0].clone(), None, BindingLookup::Prefix);
                continue;
            }
            let cmd = actions.command(&b.action, b.args.as_ref());
            let lookup = match actions.entry(&b.action) {
                Some(entry)
                    if cmd.is_some()
                        || matches!(entry.run, crate::commands::Run::Mode | crate::commands::Run::EnterMode) =>
                {
                    BindingLookup::Action { entry, args: b.args.clone(), source: b.source }
                }
                _ => BindingLookup::Handled,
            };
            keys.insert(b.keys[0].clone(), cmd, lookup);
        }
        keys
    }

    /// During a Settings refresh the old server bindings still get first
    /// choice. Only a miss reaches the newly recorded local shortcuts.
    pub(crate) fn inspection(
        &self,
        server: &crate::server_keymap::ServerKeymap,
        actions: &crate::actions::ClientActions,
    ) -> Self {
        if self.is_resolved() {
            return self.clone();
        }
        let mut active = Self::from_server(server, actions);
        let mut fallback: Vec<_> = self.by_chord.iter().collect();
        fallback.sort_by_key(|(_, binding)| binding.order);
        for (key, binding) in fallback {
            active.insert(key.clone(), binding.command.clone(), binding.lookup.clone());
        }
        active
    }

    fn insert(&mut self, chord: Chord, cmd: Option<Command>, lookup: BindingLookup) {
        let order = self.by_chord.len();
        if let Entry::Vacant(entry) = self.by_chord.entry(chord) {
            if let Some(cmd) = &cmd
                && !self.hints.iter().any(|(c, _)| c == cmd)
            {
                self.hints.push((cmd.clone(), entry.key().clone()));
            }
            entry.insert(Binding { order, command: cmd, lookup });
        }
    }

    /// What the keymap runs for `chord`, whether or not a key press made it.
    pub fn chord_command(&self, chord: &Chord) -> Option<Command> {
        self.by_chord.get(chord).and_then(|binding| binding.command.clone())
    }

    pub fn lookup(&self, k: &Keystroke) -> Option<Command> {
        self.chord_command(&Chord::from_keystroke(k)?)
    }

    pub fn lookup_press(&self, press: &KeyPress) -> PressBinding {
        // Either candidate can win, in binding order rather than candidate order.
        match press.candidates().filter_map(|chord| self.by_chord.get(chord)).min_by_key(|binding| binding.order) {
            Some(Binding { command: Some(cmd), .. }) => PressBinding::Command(cmd.clone()),
            Some(_) => PressBinding::Reserved,
            None => PressBinding::Unbound,
        }
    }

    /// The chord shown in the hint for `cmd`.
    pub fn hint_chord(&self, cmd: &Command) -> Option<&Chord> {
        self.hints.iter().find(|(c, _)| c == cmd).map(|(_, chord)| chord)
    }

    /// The hint for the chord that runs `cmd`, such as `Ctrl+Shift+D`.
    pub fn hint(&self, cmd: &Command) -> Option<String> {
        self.hint_chord(cmd).map(Chord::hint)
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::Modifiers;

    use super::*;

    /// The keys the entry `id` runs on now.
    fn keys_of(entries: &[ShortcutEntry], id: &str) -> Vec<String> {
        entries.iter().find(|e| e.id == id).unwrap().effective_keys().iter().map(|k| (*k).to_owned()).collect()
    }

    /// The export is what an `init.lua` can load: every line is a call the
    /// Lua API documents, and reading the calls back gives the keys and
    /// actions it wrote. The repository has no Lua parser to run them
    /// through, so the reader here checks the three call shapes it writes.
    #[test]
    fn the_lua_export_reads_back_as_the_keys_it_wrote() {
        /// `(call, key, action)` for a line this export writes.
        fn read(line: &str) -> Option<(&'static str, String, Option<String>)> {
            let (call, rest) = match line.strip_prefix("rex.unbind(\"") {
                Some(rest) => ("unbind", rest),
                None => ("bind", line.strip_prefix("rex.bind(\"")?),
            };
            let (key, rest) = rest.split_once('"')?;
            if call == "unbind" {
                assert_eq!(rest, ")", "{line} has more than a key");
                return Some((call, key.to_owned(), None));
            }
            let rest = rest.strip_prefix(", \"")?;
            let (action, rest) = rest.split_once('"')?;
            // What follows the action is the argument table or nothing.
            assert!(
                rest == ")" || rest.starts_with(", { ") && rest.ends_with(" })"),
                "{line} has an argument the API doesn't take: {rest}"
            );
            Some((call, key.to_owned(), Some(action.to_owned())))
        }

        let mut entries = default_shortcuts();
        entries.iter_mut().find(|e| e.id == "pane.float").unwrap().custom_keys = Some(vec!["Alt+F".to_owned()]);
        entries.iter_mut().find(|e| e.id == "pane.close").unwrap().custom_keys = Some(Vec::new());
        entries.iter_mut().find(|e| e.id == "client.tab.goto=2").unwrap().custom_keys = Some(vec!["Alt+2".to_owned()]);
        entries.iter_mut().find(|e| e.id == "client.setting.interface.appearance.scheme=dark").unwrap().custom_keys =
            Some(vec!["Alt+D".to_owned()]);
        let text = lua_export(&entries);

        let mut calls: Vec<(&str, String, Option<String>)> = Vec::new();
        for line in text.lines().filter(|l| !l.starts_with("--")) {
            calls.push(read(line).unwrap_or_else(|| panic!("{line} isn't a call this file writes")));
        }
        assert_eq!(
            calls,
            [
                // In page order: Tab, then Pane, then Settings.
                ("bind", "alt+2".to_owned(), Some("client.tab.goto".to_owned())),
                // A key the action lost, and the default of a cleared one.
                ("unbind", "ctrl+shift+2".to_owned(), None),
                ("bind", "alt+f".to_owned(), Some("pane.float".to_owned())),
                ("unbind", "ctrl+alt+enter".to_owned(), None),
                ("unbind", "ctrl+shift+w".to_owned(), None),
                ("bind", "alt+d".to_owned(), Some("client.setting.interface.appearance.scheme".to_owned())),
            ]
        );
        // Every key the file names is one the server reads, and every action
        // is one this client declares.
        for (_, key, action) in &calls {
            assert!(Chord::parse(key).is_some(), "{key} isn't a key");
            if let Some(action) = action {
                assert!(
                    crate::commands::entries().iter().any(|e| e.name == Some(action.as_str())),
                    "{action} isn't an action"
                );
            }
        }
        assert!(text.contains("rex.bind(\"alt+2\", \"client.tab.goto\", { index = 2 })"), "{text}");
        assert!(
            text.contains("rex.bind(\"alt+d\", \"client.setting.interface.appearance.scheme\", { value = \"dark\" })"),
            "{text}"
        );
        // An action left at its defaults says nothing.
        let defaults = default_shortcuts();
        assert_eq!(lua_export(&defaults), "-- Rex shortcuts recorded in rex-gui\n");
    }

    /// A filter that names a key finds every action holding it, the one the
    /// key runs first; a word stays a search for a name.
    #[test]
    fn a_key_filter_groups_by_that_key() {
        assert_eq!(parse_filter_chord("ctrl+k").map(|c| c.to_string()), Some("Ctrl+K".to_owned()));
        assert_eq!(parse_filter_chord("cmd+k").map(|c| c.to_string()), Some("Super+K".to_owned()));
        assert_eq!(parse_filter_chord("ctrl shift p").map(|c| c.to_string()), Some("Ctrl+Shift+P".to_owned()));
        assert_eq!(parse_filter_chord("f11").map(|c| c.to_string()), Some("F11".to_owned()));
        assert_eq!(parse_filter_chord("split"), None);
        assert_eq!(parse_filter_chord("k"), None, "a bare key is a name search");
        assert_eq!(parse_filter_chord("key:k"), Chord::parse("k"));
        assert_eq!(parse_filter_chord("Key: Escape"), Chord::parse("Escape"));
        assert_eq!(parse_filter_chord("key:"), None);
        assert_eq!(parse_filter_chord("ctrl"), None);
        assert_eq!(parse_filter_chord("[not-a-key]"), None);
    }

    #[test]
    fn a_bare_position_query_finds_its_binding() {
        let chord = parse_filter_chord("[KeyK]").expect("an explicit position is a chord query");
        assert_eq!(chord.to_string(), "[KeyK]");
        let keys = workspace_map(serde_json::json!([
            {"keys":["[KeyK]"], "action":"client.tab.new", "source":"init.lua:1"}
        ]));
        assert_eq!(
            lookup_chord(&default_shortcuts(), &chord, Some(&keys)).winner,
            LookupWinner::ReadOnly { title: "New Tab".to_owned(), source: BindingSource::Configuration }
        );
    }

    fn workspace_map(bindings: serde_json::Value) -> Keymap {
        Keymap::from_server(
            &crate::server_keymap::ServerKeymap::parse(&serde_json::json!({"bindings": bindings})),
            &crate::actions::ClientActions::new(),
        )
    }

    #[test]
    fn a_file_binding_on_a_new_chord_is_read_only() {
        let keys = workspace_map(serde_json::json!([
            {"keys":["alt+shift+j"], "action":"client.tab.new", "source":"init.lua:4"}
        ]));
        let entries = default_shortcuts();
        let found = lookup_chord(&entries, &Chord::parse("alt+shift+j").unwrap(), Some(&keys)).winner;
        assert_eq!(found, LookupWinner::ReadOnly { title: "New Tab".to_owned(), source: BindingSource::Configuration });
    }

    #[test]
    fn a_file_binding_on_a_default_chord_comes_before_the_shadowed_row() {
        let keys = workspace_map(serde_json::json!([
            {"keys":["ctrl+shift+d"], "action":"client.tab.new", "source":"init.lua:6"},
            {"keys":["ctrl+shift+d"], "action":"pane.split.right", "source":"default"}
        ]));
        let entries = default_shortcuts();
        let found = lookup_chord(&entries, &Chord::parse("ctrl+shift+d").unwrap(), Some(&keys));
        assert_eq!(
            found.winner,
            LookupWinner::ReadOnly { title: "New Tab".to_owned(), source: BindingSource::Configuration }
        );
        assert_eq!(found.inactive.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(), ["pane.split_right"]);
    }

    #[test]
    fn both_chords_for_one_action_find_the_editable_row() {
        let keys = workspace_map(serde_json::json!([
            {"keys":["ctrl+pagedown"], "action":"client.tab.next", "source":"default"},
            {"keys":["ctrl+shift+]"], "action":"client.tab.next", "source":"default"}
        ]));
        let entries = default_shortcuts();
        for chord in ["ctrl+pagedown", "ctrl+shift+]"] {
            let found = lookup_chord(&entries, &Chord::parse(chord).unwrap(), Some(&keys));
            assert!(matches!(found.winner, LookupWinner::Editable(e) if e.id == "tab.next"), "{found:?}");
            assert!(found.inactive.is_empty());
        }
    }

    #[test]
    fn a_file_binding_is_read_only_even_when_it_runs_the_same_action_as_the_default() {
        let entries = default_shortcuts();
        let chord = Chord::parse("ctrl+shift+t").unwrap();
        let keys = workspace_map(serde_json::json!([
            {"keys":["ctrl+shift+t"], "action":"client.tab.new", "source":"config/init.lua:6"},
            {"keys":["ctrl+shift+t"], "action":"client.tab.new", "source":"default"}
        ]));
        let found = lookup_chord(&entries, &chord, Some(&keys));
        assert_eq!(
            found.winner,
            LookupWinner::ReadOnly { title: "New Tab".to_owned(), source: BindingSource::Configuration }
        );
        assert_eq!(found.inactive.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(), ["tab.new"]);
    }

    #[test]
    fn a_saved_mode_action_remains_editable_even_without_a_dispatch_command() {
        let mut entries = default_shortcuts();
        let mode = entries.iter_mut().find(|entry| entry.id == "client.mode.exit").unwrap();
        mode.custom_keys = Some(vec!["Alt+Shift+X".to_owned()]);
        let keys = workspace_map(serde_json::json!([
            {"keys":["alt+shift+x"], "action":"client.mode.exit", "source":"settings", "args":{}},
            {"keys":["alt+shift+m"], "action":"client.mode.exit", "source":"init.lua:10"}
        ]));
        let saved = Chord::parse("alt+shift+x").unwrap();
        assert_eq!(keys.chord_command(&saved), None);
        let found = lookup_chord(&entries, &saved, Some(&keys));
        assert!(matches!(found.winner, LookupWinner::Editable(e) if e.id == "client.mode.exit"));
        assert!(found.inactive.is_empty());
        let file = lookup_chord(&entries, &Chord::parse("alt+shift+m").unwrap(), Some(&keys));
        assert_eq!(
            file.winner,
            LookupWinner::ReadOnly { title: "Exit Mode".to_owned(), source: BindingSource::Configuration }
        );
    }

    #[test]
    fn typed_lookup_lists_possible_positions_in_dispatch_order() {
        use crate::{
            actions::ClientActions,
            server_keymap::{KeyState, Outcome, ServerKeymap},
        };
        let actions = ClientActions::new();
        let physical =
            serde_json::json!({"keys":["alt+shift+[KeyJ]"], "action":"client.tab.new", "source":"init.lua:3"});
        let logical = serde_json::json!({"keys":["alt+shift+j"], "action":"client.tab.next", "source":"init.lua:2"});
        let other =
            serde_json::json!({"keys":["alt+shift+[KeyK]"], "action":"client.tab.previous", "source":"init.lua:1"});
        let press = KeyPress::new(
            &Keystroke {
                modifiers: Modifiers { alt: true, shift: true, ..Modifiers::default() },
                key: "j".into(),
                key_char: None,
            },
            Some(keys::test_physical("key_j", true, Some('j'))),
        )
        .unwrap();
        let entries = default_shortcuts();
        let chord = press.logical().unwrap();
        for (bindings, expected, positions) in [
            (vec![physical.clone(), logical.clone(), other.clone()], "client.tab.new", vec!["key_j"]),
            (vec![other.clone(), physical.clone(), logical.clone()], "client.tab.new", vec!["key_k", "key_j"]),
            (vec![logical, physical, other], "client.tab.next", vec![]),
        ] {
            let map = ServerKeymap::parse(&serde_json::json!({"bindings": bindings}));
            let outcome = map.resolve(&mut KeyState::default(), &press, |name| actions.performs(name));
            assert!(matches!(outcome, Outcome::Run { action, .. } if action == expected));
            let found = lookup_chord(&entries, chord, Some(&Keymap::from_server(&map, &actions)));
            assert_eq!(
                found.winner,
                LookupWinner::ReadOnly { title: "Show Next Tab".to_owned(), source: BindingSource::Configuration }
            );
            assert_eq!(
                found.alternatives.iter().map(|(chord, _)| chord.physical_key().unwrap()).collect::<Vec<_>>(),
                positions
            );
            if let Some((_, binding)) = found.alternatives.iter().find(|(chord, _)| press.matches(chord)) {
                assert_eq!(
                    binding,
                    &LookupWinner::ReadOnly { title: "New Tab".to_owned(), source: BindingSource::Configuration }
                );
            } else {
                assert_eq!(expected, "client.tab.next");
            }
        }
    }

    #[test]
    fn only_symbols_can_compete_across_shift_states() {
        let cases = [
            ("alt+shift+j", "alt+[KeyJ]", false),
            ("alt+j", "alt+shift+[KeyJ]", false),
            ("alt+shift+j", "alt+shift+[KeyJ]", true),
            ("alt+enter", "alt+shift+[Enter]", false),
            // An unshifted layout key can type a symbol that normalizes to Shift+1.
            ("alt+!", "alt+[Digit1]", true),
            // Shift can select a symbol without a special normalized form.
            ("alt+;", "alt+shift+[Semicolon]", true),
        ];
        let entries = default_shortcuts();
        for (query, physical, competes) in cases {
            let keys = workspace_map(serde_json::json!([
                {"keys":[physical], "action":"client.tab.new", "source":"init.lua:2"},
                {"keys":[query], "action":"client.tab.next", "source":"init.lua:1"}
            ]));
            let chord = parse_filter_chord(query).unwrap();
            let found = lookup_chord(&entries, &chord, Some(&keys));
            assert_eq!(!found.alternatives.is_empty(), competes, "{query} vs {physical}");
        }
    }

    #[test]
    fn a_prefix_and_a_script_key_are_not_unbound() {
        let keys = workspace_map(serde_json::json!([
            {"keys":["ctrl+shift+d", "j"], "action":"client.tab.new"},
            {"keys":["ctrl+shift+d"], "action":"client.tab.new"},
            {"keys":["alt+f9"], "action":"client.key.forward", "args":{"lua":"not displayed"}},
            {"keys":["alt+f10"], "action":"client.tab.new", "mode":"nav"}
        ]));
        let entries = default_shortcuts();
        let lookup = |text| lookup_chord(&entries, &Chord::parse(text).unwrap(), Some(&keys));
        let prefix = lookup("ctrl+shift+d");
        assert_eq!(prefix.winner, LookupWinner::Prefix);
        assert_eq!(prefix.inactive[0].id, "pane.split_right");
        assert_eq!(lookup("alt+f9").winner, LookupWinner::Handled);
        assert_eq!(lookup("alt+f10").winner, LookupWinner::Unbound);
    }

    #[test]
    fn without_a_workspace_map_local_overrides_still_win() {
        let mut entries = default_shortcuts();
        entries.iter_mut().find(|e| e.id == "pane.float").unwrap().custom_keys = Some(vec!["Ctrl+Shift+D".to_owned()]);
        let lookup = |text| lookup_chord(&entries, &Chord::parse(text).unwrap(), None);
        let found = lookup("ctrl+shift+d");
        assert!(matches!(found.winner, LookupWinner::Editable(e) if e.id == "pane.float"));
        assert_eq!(found.inactive[0].id, "pane.split_right");
        assert_eq!(lookup("alt+f12").winner, LookupWinner::Unbound);
        let empty = workspace_map(serde_json::json!([]));
        let found = lookup_chord(&entries, &Chord::parse("ctrl+shift+d").unwrap(), Some(&empty));
        assert_eq!(found.winner, LookupWinner::Unbound);
        assert_eq!(found.inactive.len(), 2);
    }

    /// Go to Tab shows a place, so the page lists one row per index under
    /// it, each with its own key and its own override.
    #[test]
    fn go_to_tab_lists_a_row_per_index() {
        let mut entries = default_shortcuts();
        let ids: Vec<&str> =
            entries.iter().map(|e| e.id.as_str()).filter(|id| id.starts_with("client.tab.goto=")).collect();
        assert_eq!(ids.len(), 9);
        assert_eq!(ids.first(), Some(&"client.tab.goto=1"));
        assert_eq!(ids.last(), Some(&"client.tab.goto=9"));
        assert_eq!(command("client.tab.goto=2"), Some(Command::GoToTabNumber(2)));
        assert_eq!(command("client.tab.goto"), None, "the action itself needs its index");
        assert_eq!(
            crate::commands::shortcut_action("client.tab.goto=2"),
            Some(("client.tab.goto", Some(serde_json::json!({"index": 2}))))
        );

        assert_eq!(record(&mut entries, "client.tab.goto=2", &Chord::parse("Alt+2").unwrap()), Ok(()));
        assert_eq!(keys_of(&entries, "client.tab.goto=2"), ["Ctrl+Shift+2", "Alt+2"]);
        assert_eq!(keys_of(&entries, "client.tab.goto=3"), ["Ctrl+Shift+3"], "the next index keeps its key");
    }

    /// An action with more than one key runs on all of them, its hint shows
    /// the first, and a clash on any of them is reported.
    #[test]
    fn several_keys_run_one_action_and_every_key_is_checked() {
        let mut entries = default_shortcuts();
        let next = entries.iter_mut().find(|e| e.id == "tab.next").unwrap();
        assert_eq!(next.default_keys, ["Ctrl+PgDn", "Ctrl+Shift+]"]);
        let keys = Keymap::new(&entries);
        assert_eq!(keys.lookup(&stroke(true, false, "pagedown")), Some(Command::NextTab));
        // Ctrl+Shift+] arrives as } without shift on some layouts.
        assert_eq!(keys.lookup(&stroke(true, true, "]")), Some(Command::NextTab));
        assert_eq!(keys.hint(&Command::NextTab).as_deref(), Some("Ctrl+PgDn"));

        // A third key joins the two the action has, and the two stay.
        assert_eq!(record(&mut entries, "tab.next", &Chord::parse("Alt+N").unwrap()), Ok(()));
        let next = entries.iter().find(|e| e.id == "tab.next").unwrap();
        assert_eq!(next.effective_keys(), ["Ctrl+PgDn", "Ctrl+Shift+]", "Alt+N"]);
        let keys = Keymap::new(&entries);
        assert_eq!(keys.lookup(&stroke(true, false, "pagedown")), Some(Command::NextTab));
        assert_eq!(
            keys.lookup(&Keystroke {
                modifiers: Modifiers { alt: true, ..Default::default() },
                key: "n".into(),
                key_char: None
            }),
            Some(Command::NextTab)
        );

        // Taking the record back off restores every default, no more and no
        // less.
        remove_key(&mut entries, "tab.next", "Alt+N");
        let next = entries.iter().find(|e| e.id == "tab.next").unwrap();
        assert_eq!(next.custom_keys, None);
    }

    /// A key an action gained and one it lost are both its own: neither
    /// disturbs the other's.
    #[test]
    fn a_conflict_on_a_second_key_is_reported() {
        let mut entries = default_shortcuts();
        entries.iter_mut().find(|e| e.id == "pane.float").unwrap().custom_keys =
            Some(vec!["Ctrl+Alt+Enter".to_owned(), "Ctrl+Shift+]".to_owned()]);
        let found = conflicts(&entries);
        assert_eq!(found.len(), 1);
        let (a, b, chord) = &found[0];
        assert_eq!([a.as_str(), b.as_str()], ["tab.next", "pane.float"]);
        assert_eq!(chord.to_string(), "Ctrl+Shift+]");
    }

    /// The page's groups are the Mac app's, in its order, and each action
    /// sits in one place under one ID.
    #[test]
    fn the_page_lists_the_macs_groups_in_order() {
        let entries = default_shortcuts();
        let mut groups: Vec<&'static str> = Vec::new();
        for e in &entries {
            if !groups.contains(&e.group) {
                groups.push(e.group);
            }
        }
        assert_eq!(groups, ["Window", "App", "Session", "Host", "Tab", "Pane", "Keys", "Find", "View", "Settings"]);
        let mut ids: Vec<&str> = entries.iter().map(|e| e.id.as_str()).collect();
        let total = ids.len();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), total, "an action is listed twice");
    }

    /// Every palette action that takes no argument can be bound from
    /// Settings > Shortcuts: the page lists them all, not the 47 that
    /// happened to carry a shortcut ID.
    #[test]
    fn every_argument_free_palette_action_is_bindable() {
        // Settings actions change a setting under their own group, which the
        // page lists separately.
        let missing: Vec<&str> = crate::commands::entries()
            .iter()
            .filter(|e| e.row && e.shortcut.is_none() && e.command().is_some())
            .filter(|e| !matches!(e.run, crate::commands::Run::Setting))
            .map(|e| e.title.as_str())
            .collect();
        assert!(missing.is_empty(), "{missing:#?}");
    }

    /// Mark as Unread's chord is a shortcut both ways a key can be taken:
    /// the server's keymap, which `client.keymap` is told it in, and this
    /// client's own table. Either way the key is the action's, and nothing
    /// about the tab decides that, so a tab already unread still takes it.
    #[test]
    fn mark_as_unread_owns_its_chord() {
        let entries = default_shortcuts();
        let declared = crate::actions::keymap_request(&crate::actions::ClientActions::new(), &entries);
        let names: Vec<&str> = declared["defaults"][0]["bindings"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|b| b["keys"] == serde_json::json!(["ctrl+alt+shift+u"]))
            .filter_map(|b| b["action"].as_str())
            .collect();
        assert_eq!(names, ["client.tab.unread"], "{declared}");
        let m = Modifiers { control: true, alt: true, shift: true, ..Default::default() };
        for key in ["u", "U"] {
            let k = Keystroke { modifiers: m, key: key.to_owned(), key_char: None };
            assert_eq!(Keymap::default().lookup(&k), Some(Command::MarkTabUnread(None)), "{key}");
        }
    }

    fn stroke(ctrl: bool, shift: bool, key: &str) -> Keystroke {
        let modifiers = Modifiers { control: ctrl, shift, ..Default::default() };
        Keystroke { modifiers, key: key.to_owned(), key_char: None }
    }

    #[::core::prelude::v1::test]
    fn desktop_grant_is_not_a_focused_key_binding() {
        assert!(default_shortcuts().iter().all(|e| e.id != crate::commands::VISIBILITY_ACTION));
        assert_eq!(Keymap::default().lookup(&stroke(true, true, "f8")), None);
        assert_eq!(Keymap::default().lookup(&stroke(true, true, "b")), Some(Command::ToggleSidebar));
    }

    #[::core::prelude::v1::test]
    fn shifted_symbols_become_their_key_with_shift() {
        let bang = Chord::from_keystroke(&stroke(true, false, "!")).unwrap();
        assert_eq!(bang, Chord::parse("Ctrl+Shift+1").unwrap());
        let quote = Chord::from_keystroke(&stroke(true, true, "\"")).unwrap();
        assert_eq!(quote, Chord::parse("Ctrl+Shift+'").unwrap());
        assert_eq!(Chord::parse("Ctrl++").unwrap(), Chord::parse("Ctrl+Shift+=").unwrap());
        assert_eq!(Chord::from_keystroke(&stroke(true, false, "P")).unwrap(), Chord::parse("ctrl+shift+p").unwrap());
    }

    #[::core::prelude::v1::test]
    fn chords_read_back_what_they_write() {
        for text in ["Ctrl+Shift+P", "Ctrl+PgDn", "Ctrl+Shift+Enter", "Ctrl+Shift+,", "Ctrl+=", "Alt+F5", "F11"] {
            assert_eq!(Chord::parse(text).unwrap().to_string(), text);
        }
        assert_eq!(Chord::parse("ctrl+pagedown").unwrap().to_string(), "Ctrl+PgDn");
        assert_eq!(Chord::parse("Ctrl+Shift+Enter").unwrap().hint(), "Ctrl+Shift+⏎");
        assert_eq!(Chord::parse("Ctrl+Shift+Left").unwrap().hint(), "Ctrl+Shift+←");
        assert_eq!(Chord::parse("Ctrl+PgDn").unwrap().hint(), "Ctrl+PgDn");
        assert_eq!(Chord::parse("Hyper+X"), None);
        assert_eq!(Chord::parse(""), None);
    }

    #[test]
    fn physical_chords_round_trip_with_us_label_hints() {
        for (input, server, display, hint) in [
            ("ctrl+[KeyA]", "ctrl+[KeyA]", "Ctrl+[KeyA]", "Ctrl+A"),
            ("cmd+[Digit1]", "super+[Digit1]", "Super+[Digit1]", "Super+1"),
            ("ctrl+[Slash]", "ctrl+[Slash]", "Ctrl+[Slash]", "Ctrl+/"),
            ("ctrl+[ArrowLeft]", "ctrl+[ArrowLeft]", "Ctrl+[ArrowLeft]", "Ctrl+←"),
            ("shift+ctrl+[BracketLeft]", "ctrl+shift+[BracketLeft]", "Ctrl+Shift+[BracketLeft]", "Ctrl+Shift+["),
            ("ctrl+[IntlBackslash]", "ctrl+[IntlBackslash]", "Ctrl+[IntlBackslash]", "Ctrl+IntlBackslash"),
            ("ctrl+shift+[Slash]", "ctrl+shift+[Slash]", "Ctrl+Shift+[Slash]", "Ctrl+Shift+/"),
        ] {
            let chord = Chord::parse(input).unwrap();
            assert_eq!(chord.server_spelling(), server);
            assert_eq!(chord.to_string(), display);
            assert_eq!(Chord::parse(server).as_ref(), Some(&chord));
            assert_eq!(Chord::parse(display).as_ref(), Some(&chord));
            assert_eq!(chord.hint(), hint);
        }
        assert!(Chord::parse("ctrl+[Foo]").is_none());
        assert_ne!(Chord::parse("ctrl+[KeyA]"), Chord::parse("ctrl+a"));
        for bracket in ["ctrl+[", "ctrl+]"] {
            assert_eq!(Chord::parse(bracket).unwrap().server_spelling(), bracket);
        }
    }

    #[test]
    fn physical_chords_use_pressed_shift_not_symbol_normalization() {
        let shifted = Chord::parse("ctrl+shift+[Slash]").unwrap();
        let unshifted = Chord::parse("ctrl+[Slash]").unwrap();
        let k = stroke(true, false, "?");
        for shift in [false, true] {
            let physical = crate::keys::test_physical("slash", shift, None);
            let press = KeyPress::new(&k, Some(physical)).unwrap();
            assert_eq!(press.matches(&shifted), shift);
            assert_eq!(press.matches(&unshifted), !shift);
            assert!(press.matches(&Chord::parse("ctrl+shift+/").unwrap()));
        }
    }

    #[test]
    fn altgr_text_matches_neither_position_nor_logical_symbol() {
        for (name, key, symbol, ctrl, position, logical) in [
            ("key_q", "q", "@", false, "[KeyQ]", "Shift+2"),
            ("digit_7", "7", "{", true, "Ctrl+[Digit7]", "Ctrl+Shift+["),
        ] {
            let mut k = stroke(ctrl, false, symbol);
            k.key_char = Some(symbol.into());
            let physical = Physical { altgr: Some(keys::AltGr::Text), ..crate::keys::test_physical(name, false, None) };
            let position = Chord::parse(position).unwrap();
            let logical = Chord::parse(logical).unwrap();
            assert_eq!(Chord::from_keystroke(&k).as_ref(), Some(&logical));
            let press = KeyPress::new(&k, Some(physical)).unwrap();
            assert!(!press.matches(&position));
            assert!(!press.matches(&logical));
            assert!(press.logical.is_none());

            let ordinary = Physical { altgr: None, ..physical };
            let mut k = stroke(ctrl, false, key);
            assert!(KeyPress::new(&k, Some(ordinary)).unwrap().matches(&position));
            k.modifiers.alt = true;
            let with_alt = Chord { alt: true, ..position.clone() };
            let press = KeyPress::new(&k, Some(ordinary)).unwrap();
            assert!(press.matches(&with_alt));
            assert!(!press.matches(&position));
        }
    }

    #[test]
    fn altgr_non_text_can_match_only_logically() {
        let k = stroke(false, false, "enter");
        let physical = Physical { altgr: Some(keys::AltGr::Held), ..crate::keys::test_physical("enter", false, None) };
        let press = KeyPress::new(&k, Some(physical)).unwrap();
        assert!(press.matches(&Chord::parse("Enter").unwrap()));
        assert!(!press.matches(&Chord::parse("[Enter]").unwrap()));
    }

    #[test]
    fn server_app_shortcuts_keep_physical_hints_and_binding_order() {
        use crate::{actions::ClientActions, server_keymap::ServerKeymap};
        use serde_json::json;

        let actions = ClientActions::new();
        let physical = json!({"keys": ["ctrl+[KeyA]"], "action": "client.tab.next"});
        let logical = json!({"keys": ["ctrl+a"], "action": "pane.zoom"});
        let position = crate::keys::test_physical("key_a", false, None);
        let on_us = stroke(true, false, "a");
        let on_other = stroke(true, false, "q");
        let us_press = KeyPress::new(&on_us, Some(position)).unwrap();
        let other_press = KeyPress::new(&on_other, Some(position)).unwrap();
        for (bindings, expected) in
            [([physical.clone(), logical.clone()], Command::NextTab), ([logical, physical], Command::Zoom)]
        {
            let map = ServerKeymap::parse(&json!({"bindings": bindings}));
            let keys = Keymap::from_server(&map, &actions);
            assert_eq!(keys.hint(&Command::NextTab).as_deref(), Some("Ctrl+A"));
            assert_eq!(keys.lookup_press(&us_press), PressBinding::Command(expected));
            assert_eq!(keys.lookup_press(&other_press), PressBinding::Command(Command::NextTab));
            assert_eq!(keys.lookup(&on_us), Some(Command::Zoom));
            assert_eq!(keys.lookup(&on_other), None);
        }
    }

    #[test]
    fn earlier_non_app_bindings_keep_their_place() {
        use crate::{actions::ClientActions, server_keymap::ServerKeymap};
        use serde_json::json;

        let k = stroke(true, false, "a");
        let physical = crate::keys::test_physical("key_a", false, None);
        let press = KeyPress::new(&k, Some(physical)).unwrap();
        for first in [
            json!({"keys": ["ctrl+[KeyA]", "c"], "action": "client.tab.next"}),
            json!({"keys": ["ctrl+[KeyA]"], "action": "client.key.forward"}),
        ] {
            let map = ServerKeymap::parse(&json!({"bindings": [first, {
                "keys": ["ctrl+a"], "action": "pane.zoom"
            }]}));
            let keys = Keymap::from_server(&map, &ClientActions::new());
            assert_eq!(keys.lookup_press(&press), PressBinding::Reserved);
            assert_eq!(keys.lookup(&k), Some(Command::Zoom));
            assert_eq!(
                keys.lookup_press(&KeyPress::new(&stroke(true, false, "q"), None).unwrap()),
                PressBinding::Unbound
            );
        }
    }

    #[::core::prelude::v1::test]
    fn chords_that_typing_or_terminals_need_are_refused() {
        let refused = |t: &str| refusal(&Chord::parse(t).unwrap()).is_some();
        assert!(refused("Ctrl+C"));
        assert!(refused("Ctrl+["));
        assert!(refused("Ctrl+Space"));
        assert!(refused("Shift+A"));
        assert!(refused("Enter"));
        assert!(refused("Super+T"));
        assert!(!refused("Ctrl+Shift+C"));
        assert!(!refused("Alt+P"));
        assert!(!refused("Ctrl+="));
        assert!(!refused("Ctrl+PgUp"));
        assert!(!refused("F5"));
    }

    /// The keys rex-gui answered before shortcuts could change, each with
    /// what it ran. The defaults must keep every one.
    #[::core::prelude::v1::test]
    fn the_defaults_keep_the_keys_rex_gui_always_had() {
        let keys = Keymap::default();
        let cases: &[(bool, &str, Command)] = &[
            (false, "pageup", Command::PrevTab),
            (false, "pagedown", Command::NextTab),
            (false, "=", Command::TextSize(Some(1.0))),
            (false, "+", Command::TextSize(Some(1.0))),
            (false, "-", Command::TextSize(Some(-1.0))),
            (false, "0", Command::TextSize(None)),
            (true, "t", Command::NewTab),
            (true, "w", Command::ClosePane),
            (true, "d", Command::SplitRight),
            (true, "e", Command::SplitDown),
            (true, "enter", Command::Zoom),
            (true, "n", Command::NewSession),
            (true, "b", Command::ToggleSidebar),
            (true, ",", Command::OpenSettings),
            (false, "<", Command::OpenSettings),
            (true, "c", Command::Copy),
            (true, "v", Command::Paste),
            (true, "p", Command::OpenPalette),
            (true, "k", Command::OpenSessions),
            (true, "o", Command::OpenAnything),
            (true, "space", Command::Leader),
            (true, "f", Command::Find),
            (true, "a", Command::SelectAll),
            (true, "g", Command::GoToDirectory),
            (true, "i", Command::InsertPath),
            (true, "r", Command::RefreshSessions),
            (false, "\"", Command::NavigateBack),
            (true, "pageup", Command::PromptJump(true)),
            (true, "pagedown", Command::PromptJump(false)),
            (true, "left", Command::Focus("left")),
            (true, "right", Command::Focus("right")),
            (true, "up", Command::Focus("up")),
            (true, "down", Command::Focus("down")),
            (false, "{", Command::PrevTab),
            (false, "}", Command::NextTab),
        ];
        for (shift, key, cmd) in cases {
            assert_eq!(keys.lookup(&stroke(true, *shift, key)).as_ref(), Some(cmd), "ctrl shift={shift} {key}");
        }
        assert_eq!(keys.lookup(&stroke(true, false, "c")), None, "ctrl+c stays with the terminal");
        assert_eq!(keys.lookup(&stroke(false, false, "p")), None);
    }

    #[::core::prelude::v1::test]
    fn every_default_entry_runs_a_command_and_none_collide() {
        let entries = default_shortcuts();
        for e in &entries {
            // An action that needs an argument runs nothing without one, and
            // Settings shows the Mac's note in place of a key for it.
            if command(&e.id).is_none() {
                assert!(e.default_keys.is_empty(), "{} needs an argument but has default keys", e.id);
                assert!(
                    crate::commands::by_shortcut(&e.id).is_some_and(|row| row.command().is_none()),
                    "{} runs no command but takes no argument either",
                    e.id
                );
                continue;
            }
            for keys in e.default_keys {
                let chord = Chord::parse(keys).unwrap_or_else(|| panic!("{} can't parse", e.default_keys.join(" ")));
                // Super belongs to the desktop, so recording it is refused,
                // but Undo Close answers to the Mac's chord when the desktop
                // hands it over.
                if chord.sup {
                    assert_eq!(e.id, "session.undo_close", "{} default {keys} needs Super", e.id);
                    continue;
                }
                assert_eq!(refusal(&chord), None, "{} default {keys} is refused", e.id);
            }
        }
        assert!(conflicts(&entries).is_empty(), "{:?}", conflicts(&entries));
    }

    #[::core::prelude::v1::test]
    fn no_two_default_shortcuts_use_the_same_chord() {
        let entries = default_shortcuts();
        let mut seen: Vec<(&str, Chord)> = Vec::new();
        for entry in entries.iter().filter(|e| !e.default_keys.is_empty()) {
            for keys in entry.default_keys {
                let chord =
                    Chord::parse(keys).unwrap_or_else(|| panic!("{} can't parse", entry.default_keys.join(" ")));
                if let Some((other, _)) = seen.iter().find(|(_, c)| *c == chord) {
                    panic!("{} and {other} both default to {chord}", entry.id);
                }
                seen.push((&entry.id, chord));
            }
        }
        assert!(conflicts(&entries).is_empty(), "{:?}", conflicts(&entries));
    }

    #[::core::prelude::v1::test]
    fn the_new_actions_get_the_chosen_defaults() {
        let keys = Keymap::default();
        let lookup = |modifiers, key: &str| keys.lookup(&Keystroke { modifiers, key: key.to_owned(), key_char: None });
        let ctrl_alt = Modifiers { control: true, alt: true, ..Default::default() };
        let ctrl_shift = Modifiers { control: true, shift: true, ..Default::default() };
        assert_eq!(lookup(Modifiers::default(), "f11"), Some(Command::ToggleFullScreen));
        assert_eq!(lookup(ctrl_shift, "."), Some(Command::ShowActivity));
        assert_eq!(lookup(ctrl_alt, "["), Some(Command::CyclePane(false)));
        assert_eq!(lookup(ctrl_alt, "]"), Some(Command::CyclePane(true)));
        // A split needs a key that Focus Pane Left and Up don't already hold.
        assert_eq!(keys.hint(&Command::SplitLeft), None);
        assert_eq!(keys.hint(&Command::SplitUp), None);
        assert_eq!(keys.hint(&Command::SplitBestFit), None);
        assert_eq!(keys.hint(&Command::NewWindow), None);
        assert_eq!(keys.hint(&Command::CloseWindow), None);
    }

    #[::core::prelude::v1::test]
    fn an_override_replaces_every_default_key() {
        let mut entries = default_shortcuts();
        let zoom_in = entries.iter_mut().find(|e| e.id == "view.zoom_in").unwrap();
        zoom_in.custom_keys = Some(vec!["Alt+=".to_owned()]);
        let keys = Keymap::new(&entries);
        let alt =
            Keystroke { modifiers: Modifiers { alt: true, ..Default::default() }, key: "=".into(), key_char: None };
        assert_eq!(keys.lookup(&alt), Some(Command::TextSize(Some(1.0))));
        assert_eq!(keys.lookup(&stroke(true, false, "=")), None);
        assert_eq!(keys.lookup(&stroke(true, false, "+")), None);
        assert_eq!(keys.hint(&Command::TextSize(Some(1.0))).as_deref(), Some("Alt+="));
    }

    #[::core::prelude::v1::test]
    fn a_cleared_entry_has_no_key_and_frees_its_chord() {
        let mut entries = default_shortcuts();
        entries.iter_mut().find(|e| e.id == "pane.split_right").unwrap().custom_keys = Some(Vec::new());
        entries.iter_mut().find(|e| e.id == "pane.float").unwrap().custom_keys = Some(vec!["Ctrl+Shift+D".to_owned()]);
        let keys = Keymap::new(&entries);
        assert_eq!(keys.lookup(&stroke(true, true, "d")), Some(Command::FloatPane));
        assert_eq!(keys.hint(&Command::SplitRight), None);
        assert!(conflicts(&entries).is_empty());
    }

    #[::core::prelude::v1::test]
    fn recording_refuses_taken_and_reserved_chords_and_folds_defaults() {
        let mut entries = default_shortcuts();
        let ch = |t: &str| Chord::parse(t).unwrap();
        assert_eq!(
            record(&mut entries, "pane.float", &ch("Ctrl+Shift+D")),
            Err("Ctrl+Shift+D is already Split Pane Right".to_owned())
        );
        assert!(record(&mut entries, "pane.float", &ch("Ctrl+C")).unwrap_err().contains("terminal control key"));
        assert_eq!(record(&mut entries, "pane.float", &ch("Alt+F")), Ok(()));
        let float = |e: &[ShortcutEntry]| e.iter().find(|e| e.id == "pane.float").unwrap().custom_keys.clone();
        // A recorded key joins the action's default rather than replacing it.
        assert_eq!(float(&entries), Some(vec!["Ctrl+Alt+Enter".to_owned(), "Alt+F".to_owned()]));
        // Re-recording an entry's own chord is fine, and its default clears the override.
        assert_eq!(record(&mut entries, "pane.split_right", &ch("Ctrl+Shift+D")), Ok(()));
        let split = entries.iter().find(|e| e.id == "pane.split_right").unwrap();
        assert_eq!(split.custom_keys, None);

        clear(&mut entries, "pane.split_right");
        assert_eq!(Keymap::new(&entries).hint(&Command::SplitRight), None);
        clear(&mut entries, "pane.float");
        assert_eq!(float(&entries), Some(Vec::new()));
        assert_eq!(Keymap::new(&entries).hint(&Command::FloatPane), None);
    }

    #[::core::prelude::v1::test]
    fn conflicts_name_both_entries() {
        let mut entries = default_shortcuts();
        entries.iter_mut().find(|e| e.id == "pane.float").unwrap().custom_keys = Some(vec!["Ctrl+Shift+D".to_owned()]);
        let found = conflicts(&entries);
        assert_eq!(found.len(), 1);
        let (a, b, chord) = &found[0];
        assert_eq!([a.as_str(), b.as_str()], ["pane.split_right", "pane.float"]);
        assert_eq!(chord.to_string(), "Ctrl+Shift+D");
        assert_eq!(Keymap::new(&entries).lookup(&stroke(true, true, "d")), Some(Command::FloatPane));
    }

    #[::core::prelude::v1::test]
    fn a_new_default_does_not_take_a_saved_shortcut() {
        let mut entries = default_shortcuts();
        entries.iter_mut().find(|e| e.id == "find.open").unwrap().custom_keys = Some(vec!["Ctrl+Shift+M".to_owned()]);
        let keys = Keymap::new(&entries);
        assert_eq!(keys.lookup(&stroke(true, true, "m")), Some(Command::Find));
        assert_eq!(keys.hint(&Command::MinimizePane), None);
    }
}
