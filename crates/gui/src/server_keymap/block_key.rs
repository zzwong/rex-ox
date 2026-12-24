//! Block keys describe typed characters, not the app's normalized shortcut chords.

use crate::{keybind::Chord, keymap, keys::BlockStroke};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Key {
    Character(char),
    Named(&'static str),
    Position(&'static str),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct BlockKey {
    key: Key,
    modifiers: u8,
}

const CTRL: u8 = 1;
const ALT: u8 = 2;
const SHIFT: u8 = 4;
const SUPER: u8 = 8;

impl BlockKey {
    pub(super) fn parse(mut text: &str) -> Option<Self> {
        let mut modifiers = 0;
        while text != "+" {
            let Some((modifier, rest)) = text.split_once('+') else { break };
            let bit = match modifier {
                "ctrl" => CTRL,
                "alt" => ALT,
                "shift" => SHIFT,
                "super" => SUPER,
                _ => return None,
            };
            if modifiers & bit != 0 {
                return None;
            }
            modifiers |= bit;
            text = rest;
        }
        let key = if let Some(code) = text.strip_prefix('[').and_then(|code| code.strip_suffix(']')) {
            Key::Position(keymap::parse_shortcut_code(code)?)
        } else if let Some(name) = named(text) {
            Key::Named(name)
        } else {
            Key::Character(character(text)?)
        };
        Some(Self { key, modifiers })
    }

    pub(super) fn global_chord(&self) -> Option<Chord> {
        let key = match self.key {
            Key::Character(c) => c.to_lowercase().to_string(),
            Key::Named(name) => name.to_owned(),
            Key::Position(code) => format!("[{}]", keymap::shortcut_code(code)),
        };
        let mut chord = Chord::parse(if key == "+" { "ctrl++" } else { &key })?;
        chord.ctrl = self.modifiers & CTRL != 0;
        chord.alt = self.modifiers & ALT != 0;
        chord.sup = self.modifiers & SUPER != 0;
        chord.shift |= self.modifiers & SHIFT != 0 || matches!(self.key, Key::Character(c) if c.is_uppercase());
        Some(chord)
    }

    pub(super) fn matches(&self, stroke: &BlockStroke) -> bool {
        let m = stroke.modifiers;
        let mut modifiers = 0;
        for (pressed, bit) in [(m.control, CTRL), (m.alt, ALT), (m.shift, SHIFT), (m.platform, SUPER)] {
            if pressed {
                modifiers |= bit;
            }
        }
        match self.key {
            Key::Position(code) => self.modifiers == modifiers && stroke.position == Some(code),
            Key::Named(name) => self.modifiers == modifiers && named(&stroke.wire.key) == Some(name),
            Key::Character(c) => {
                // Shift selects the literal character; it still counts for a named key or position.
                self.modifiers == modifiers & !SHIFT && character(&stroke.wire.text) == Some(c)
            }
        }
    }
}

fn character(text: &str) -> Option<char> {
    let mut chars = text.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) if !c.is_control() && c != ' ' => Some(c),
        _ => None,
    }
}

fn named(key: &str) -> Option<&'static str> {
    const NAMES: &[&str] = &[
        "enter",
        "space",
        "tab",
        "backspace",
        "delete",
        "insert",
        "home",
        "end",
        "up",
        "down",
        "left",
        "right",
        "f1",
        "f2",
        "f3",
        "f4",
        "f5",
        "f6",
        "f7",
        "f8",
        "f9",
        "f10",
        "f11",
        "f12",
        "f13",
        "f14",
        "f15",
        "f16",
        "f17",
        "f18",
        "f19",
        "f20",
        "f21",
        "f22",
        "f23",
        "f24",
    ];
    match key {
        "esc" | "escape" => Some("escape"),
        "pgup" | "pageup" | "page_up" | "numpad_page_up" => Some("pageup"),
        "pgdown" | "pgdn" | "pagedown" | "page_down" | "numpad_page_down" => Some("pagedown"),
        "arrow_left" | "numpad_left" => Some("left"),
        "arrow_right" | "numpad_right" => Some("right"),
        "arrow_up" | "numpad_up" => Some("up"),
        "arrow_down" | "numpad_down" => Some("down"),
        "numpad_enter" => Some("enter"),
        "numpad_home" => Some("home"),
        "numpad_end" => Some("end"),
        "numpad_insert" => Some("insert"),
        "numpad_delete" => Some("delete"),
        _ => NAMES.iter().copied().find(|&name| key == name),
    }
}
