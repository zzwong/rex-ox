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
    let mut lines = vec!["-- Rex shortcuts recorded in Rex Ox".to_owned()];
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
            if b.local {
                keys.insert(b.keys[0].clone(), command(&b.action), BindingLookup::Local(b.action.clone()));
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
mod tests;
