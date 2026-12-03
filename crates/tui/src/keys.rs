//! Translates host key events into the key objects `client.key` takes. A
//! host terminal with the kitty keyboard protocol reports the physical key;
//! others report only the character typed.

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use rex_core::keys::{RexKey, us_key};

use crate::input::KeyInfo;

pub fn to_rex(ev: &KeyEvent, info: &KeyInfo) -> Option<RexKey> {
    let action = match ev.kind {
        KeyEventKind::Press => "press",
        KeyEventKind::Repeat => "repeat",
        KeyEventKind::Release => "release",
    };
    let mut shift = ev.modifiers.contains(KeyModifiers::SHIFT);
    let ctrl = ev.modifiers.contains(KeyModifiers::CONTROL);
    let alt = ev.modifiers.contains(KeyModifiers::ALT);
    let sup = ev.modifiers.contains(KeyModifiers::SUPER);

    let (key, text, unshifted, consumed_shift): (String, String, u32, bool) = match ev.code {
        KeyCode::Char(c) => {
            // The text goes along even with ctrl or alt held; see RexKey::typed.
            let typed = || c.to_string();
            match info.physical {
                Some(physical) => {
                    let text = info.text.clone().unwrap_or_else(typed);
                    let consumed = shift && !text.is_empty();
                    (us_key(physical).0, text, info.unshifted.unwrap_or(c) as u32, consumed)
                }
                None => {
                    let (name, base, shifted) = us_key(c);
                    shift |= shifted;
                    (name, typed(), base as u32, shifted)
                }
            }
        }
        KeyCode::Enter => ("enter".into(), "\r".into(), 13, false),
        KeyCode::Tab => ("tab".into(), "\t".into(), 9, false),
        KeyCode::BackTab => {
            shift = true;
            ("tab".into(), String::new(), 9, false)
        }
        KeyCode::Backspace => ("backspace".into(), String::new(), 0, false),
        KeyCode::Esc => ("escape".into(), String::new(), 0, false),
        KeyCode::Left => ("arrow_left".into(), String::new(), 0, false),
        KeyCode::Right => ("arrow_right".into(), String::new(), 0, false),
        KeyCode::Up => ("arrow_up".into(), String::new(), 0, false),
        KeyCode::Down => ("arrow_down".into(), String::new(), 0, false),
        KeyCode::Home => ("home".into(), String::new(), 0, false),
        KeyCode::End => ("end".into(), String::new(), 0, false),
        KeyCode::PageUp => ("page_up".into(), String::new(), 0, false),
        KeyCode::PageDown => ("page_down".into(), String::new(), 0, false),
        KeyCode::Insert => ("insert".into(), String::new(), 0, false),
        KeyCode::Delete => ("delete".into(), String::new(), 0, false),
        KeyCode::F(n @ 1..=24) => (format!("f{n}"), String::new(), 0, false),
        _ => return None,
    };
    let (text, consumed_shift) =
        if ev.kind == KeyEventKind::Release { (String::new(), false) } else { (text, consumed_shift) };
    Some(RexKey { key, shift, ctrl, alt, sup, text, unshifted, consumed_shift, action })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn key(code: KeyCode, mods: KeyModifiers) -> Value {
        to_rex(&KeyEvent::new(code, mods), &KeyInfo::default()).unwrap().to_json()
    }

    #[test]
    fn capital_letter_is_shift_plus_key() {
        let k = key(KeyCode::Char('A'), KeyModifiers::SHIFT);
        assert_eq!(k["key"], "key_a");
        assert_eq!(k["mods"], "shift");
        assert_eq!(k["consumed_mods"], "shift");
        assert_eq!(k["text"], "A");
        assert_eq!(k["unshifted_codepoint"], 'a' as u32);
    }

    #[test]
    fn ctrl_keys_carry_their_character() {
        let k = key(KeyCode::Char('c'), KeyModifiers::CONTROL);
        assert_eq!(k["key"], "key_c");
        assert_eq!(k["mods"], "ctrl");
        assert_eq!(k["text"], "c");
        let k = key(KeyCode::Char('_'), KeyModifiers::CONTROL);
        assert_eq!(k["key"], "minus");
        assert_eq!(k["mods"], "shift+ctrl");
        assert_eq!(k["consumed_mods"], "shift");
        assert_eq!(k["text"], "_");
    }

    #[test]
    fn shifted_symbol_maps_to_digit_key() {
        let k = key(KeyCode::Char('!'), KeyModifiers::NONE);
        assert_eq!(k["key"], "digit_1");
        assert_eq!(k["mods"], "shift");
    }

    #[test]
    fn a_reported_physical_key_names_the_key() {
        // ü on a German keyboard, shifted, where US has [.
        let info =
            KeyInfo { physical: Some('['), unshifted: Some('ü'), text: Some("Ü".into()), ..KeyInfo::default() };
        let k = to_rex(&KeyEvent::new(KeyCode::Char('Ü'), KeyModifiers::SHIFT), &info).unwrap().to_json();
        assert_eq!(k["key"], "bracket_left");
        assert_eq!(k["mods"], "shift");
        assert_eq!(k["consumed_mods"], "shift");
        assert_eq!(k["text"], "Ü");
        assert_eq!(k["unshifted_codepoint"], 'ü' as u32);
        // & on a French keyboard is unshifted, on the key where US has 1.
        let info = KeyInfo { physical: Some('1'), unshifted: Some('&'), text: Some("&".into()), ..KeyInfo::default() };
        let k = to_rex(&KeyEvent::new(KeyCode::Char('&'), KeyModifiers::NONE), &info).unwrap().to_json();
        assert_eq!(k["key"], "digit_1");
        assert_eq!(k["mods"], "");
        assert_eq!(k["unshifted_codepoint"], '&' as u32);
    }

    #[test]
    fn a_capital_outside_ascii_is_shift_and_its_small_letter() {
        let k = key(KeyCode::Char('Ü'), KeyModifiers::NONE);
        assert_eq!(k["key"], "unidentified");
        assert_eq!(k["mods"], "shift");
        assert_eq!(k["text"], "Ü");
        assert_eq!(k["unshifted_codepoint"], 'ü' as u32);
    }
}
