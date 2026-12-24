//! GPUI keystrokes as the key objects `client.key` takes.
//!
//! GPUI reports a key by the character it types on the active layout. The
//! physical key comes from the keycode the platform layer records, so a key
//! is named for where it sits on any layout; without it, keys are named from
//! the US layout like the terminal client's fallback.

use gpui_kit::{KeyDownEvent, Keystroke, Modifiers};
use rex_core::keys::RexKey;

use crate::keybind::{Chord, physical_logical, shifted_symbol};

/// How a key press should reach the terminal.
#[derive(Debug, PartialEq)]
pub enum Route {
    /// Send now as a key event.
    Key(RexKey),
    /// Plain typing: leave it to the input method, which commits the text.
    Text,
    /// Send text with no bindable key identity or modifiers.
    LiteralText(RexKey),
    /// Nothing a terminal takes, such as a lone modifier.
    Ignore,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AltGr {
    Held,
    Text,
}

/// The key's position, raw Shift and AltGr state, and unshifted character.
/// GPUI clears Shift from a symbol key's modifiers, but Rex wants it as pressed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Physical {
    pub name: Option<&'static str>,
    pub shift: bool,
    pub altgr: Option<AltGr>,
    pub unshifted: Option<char>,
}

#[cfg(test)]
pub(crate) fn test_physical(name: &'static str, shift: bool, unshifted: Option<char>) -> Physical {
    Physical { name: Some(name), shift, altgr: None, unshifted }
}

pub(crate) fn physical(code: u32, unshifted: u32, shift: bool, altgr: Option<AltGr>) -> Physical {
    Physical {
        name: crate::keymap::code_name(code),
        shift,
        altgr,
        unshifted: char::from_u32(unshifted).filter(|c| !c.is_control()),
    }
}

#[cfg(test)]
thread_local! {
    pub(crate) static TEST_PHYSICAL: std::cell::Cell<Option<Physical>> = const { std::cell::Cell::new(None) };
}

pub fn current_physical() -> Option<Physical> {
    #[cfg(test)]
    if let Some(physical) = TEST_PHYSICAL.get() {
        return Some(physical);
    }
    gpui_linux::last_key_info().map(|(code, u)| {
        let altgr = gpui_linux::last_key_altgr()
            .then(|| if gpui_linux::last_key_altgr_text() { AltGr::Text } else { AltGr::Held });
        physical(code, u, gpui_linux::last_key_shift(), altgr)
    })
}

pub fn altgr_text(k: &Keystroke, physical: Option<Physical>) -> Option<&str> {
    k.key_char.as_deref().filter(|text| {
        physical.and_then(|p| p.altgr) == Some(AltGr::Text) && !text.is_empty() && !text.chars().any(char::is_control)
    })
}

/// Names a key that types text after the physical key that typed it.
fn place(mut key: RexKey, physical: Option<Physical>) -> RexKey {
    if let Some(p) = physical
        && let Some(name) = p.name
    {
        key.key = name.into();
        key.shift = p.shift;
        key.consumed_shift = p.shift && !key.text.is_empty();
        if let Some(u) = p.unshifted {
            key.unshifted = u as u32;
        } else if !p.shift {
            let mut chars = key.text.chars();
            if let (Some(c), None) = (chars.next(), chars.next()) {
                key.unshifted = c as u32;
            }
        } else {
            let mut lower = key.text.chars().flat_map(char::to_lowercase);
            if let (Some(c), None) = (lower.next(), lower.next())
                && !key.text.starts_with(c)
            {
                key.unshifted = c as u32;
            }
        }
    }
    key
}

fn keypad_operator(key: &str) -> Option<(&'static str, char)> {
    Some(match key {
        "add" => ("numpad_add", '+'),
        "subtract" => ("numpad_subtract", '-'),
        "multiply" => ("numpad_multiply", '*'),
        "divide" => ("numpad_divide", '/'),
        "decimal" => ("numpad_decimal", '.'),
        "separator" => ("numpad_separator", ','),
        "equal" => ("numpad_equal", '='),
        _ => return None,
    })
}

fn keypad_navigation(key: &str, position: Option<&str>) -> Option<&'static str> {
    if !matches!(
        position.and_then(|name| name.strip_prefix("numpad_")),
        Some("0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "decimal")
    ) {
        return None;
    }
    Some(match key {
        "insert" => "numpad_insert",
        "delete" => "numpad_delete",
        "home" => "numpad_home",
        "end" => "numpad_end",
        "begin" => "numpad_begin",
        "left" => "numpad_left",
        "right" => "numpad_right",
        "up" => "numpad_up",
        "down" => "numpad_down",
        "pageup" => "numpad_page_up",
        "pagedown" => "numpad_page_down",
        _ => return None,
    })
}

pub fn route(k: &Keystroke, physical: Option<Physical>) -> Route {
    route_with_alt_shift(k, physical, None)
}

pub fn route_key_down(ev: &KeyDownEvent, physical: Option<Physical>, alt_press_shift: Option<bool>) -> Route {
    if !ev.is_held {
        return route(&ev.keystroke, physical);
    }
    let mut route = route_with_alt_shift(&ev.keystroke, physical, alt_press_shift);
    if let Route::Key(key) | Route::LiteralText(key) = &mut route {
        key.action = "repeat";
    }
    route
}

fn route_with_alt_shift(k: &Keystroke, physical: Option<Physical>, alt_press_shift: Option<bool>) -> Route {
    if let Some(text) = altgr_text(k, physical) {
        // Keep client.key's server-side focus ordering, but omit both the
        // physical position and logical codepoint so Lua cannot rematch it.
        return Route::LiteralText(RexKey { text: text.to_owned(), ..RexKey::named("unidentified") });
    }
    let m = &k.modifiers;
    let with = |mut key: RexKey| {
        key.ctrl = m.control;
        key.alt = m.alt;
        key.sup = m.platform;
        Route::Key(key)
    };
    if let Some(name) = keypad_navigation(&k.key, physical.and_then(|p| p.name)) {
        return with(RexKey { shift: m.shift, ..RexKey::named(name) });
    }
    let named =
        |name: &str, text: &str, code: u32| RexKey { text: text.into(), unshifted: code, ..RexKey::named(name) };
    let mut key = match k.key.as_str() {
        "enter" => {
            if physical.and_then(|p| p.name) == Some("numpad_enter") {
                named("numpad_enter", "\r", 13)
            } else {
                named("enter", "\r", 13)
            }
        }
        "tab" => named("tab", if m.shift { "" } else { "\t" }, 9),
        "backspace" => named("backspace", "", 0),
        "escape" => named("escape", "", 0),
        "delete" => named("delete", "", 0),
        "insert" => named("insert", "", 0),
        "home" => named("home", "", 0),
        "end" => named("end", "", 0),
        "pageup" => named("page_up", "", 0),
        "pagedown" => named("page_down", "", 0),
        "left" => named("arrow_left", "", 0),
        "right" => named("arrow_right", "", 0),
        "up" => named("arrow_up", "", 0),
        "down" => named("arrow_down", "", 0),
        "space" => {
            if !(m.control || m.alt || m.platform) {
                return Route::Text;
            }
            named("space", " ", ' ' as u32)
        }
        f if f.len() > 1 && f.starts_with('f') && f[1..].parse::<u8>().is_ok_and(|n| (1..=24).contains(&n)) => {
            named(f, "", 0)
        }
        other => {
            if let Some((kp_name, c)) = keypad_operator(other) {
                if !(m.control || m.alt || m.platform) {
                    return Route::Text;
                }
                let base = RexKey { text: c.to_string(), unshifted: c as u32, ..RexKey::named(kp_name) };
                place(base, physical)
            } else if let Some(c) = k.key_char.as_deref().filter(|_| m.alt).and_then(|text| {
                let mut chars = text.chars();
                match (chars.next(), chars.next()) {
                    (Some(c), None) if !c.is_control() => Some(c),
                    _ => None,
                }
            }) {
                // XKB supplies the text and Shift independently: Caps Lock can case the
                // text without Shift, and GPUI can drop Shift from a symbol's modifiers.
                let shift = alt_press_shift.unwrap_or_else(|| physical.map_or(m.shift, |p| p.shift));
                let mut key = place(RexKey::typed(c), physical.map(|p| Physical { shift, ..p }));
                key.shift = shift;
                key.consumed_shift = key.shift;
                return with(key);
            } else {
                let mut chars = other.chars();
                let (Some(c), None) = (chars.next(), chars.next()) else { return Route::Ignore };
                if !(m.control || m.alt || m.platform) {
                    return Route::Text;
                }
                // GPUI names a letter in lowercase and keeps shift for it, but
                // drops shift from a symbol, whose key already is the shifted one.
                let typed = if m.shift { c.to_uppercase().next().unwrap_or(c) } else { c };
                place(RexKey::typed(typed), physical)
            }
        }
    };
    key.shift |= m.shift;
    with(key)
}

pub(crate) struct BlockStroke {
    pub wire: RexKey,
    pub position: Option<&'static str>,
    pub modifiers: Modifiers,
}

pub(crate) fn block_stroke(k: &Keystroke, physical: Option<Physical>) -> Option<BlockStroke> {
    let modifiers = Modifiers { shift: physical.map_or(k.modifiers.shift, |p| p.shift), ..k.modifiers };
    let position = physical.filter(|p| p.altgr.is_none()).and_then(|p| p.name);
    let wire = match route(k, physical) {
        Route::Key(key) => key,
        Route::Text if k.key == "space" => RexKey::named("space"),
        Route::Text => {
            let mut chars = k.key_char.as_deref()?.chars();
            let (Some(c), None) = (chars.next(), chars.next()) else { return None };
            if c.is_control() {
                return None;
            }
            typed(c, physical)
        }
        Route::Ignore | Route::LiteralText(_) => return None,
    };
    Some(BlockStroke { wire, position, modifiers })
}

/// A resolved forward still uses the usual terminal routing for text and
/// encoding, but a physical binding needs its final key named by position.
pub fn route_forward(k: &Keystroke, physical: Option<Physical>, by_position: bool, is_held: bool) -> Route {
    let mut key = match route(k, physical) {
        Route::Key(key) => key,
        // Lua can bind a physical key even when it has no terminal encoding.
        Route::Ignore if by_position => {
            let Some(p) = physical else { return Route::Ignore };
            let Some(name) = p.name else { return Route::Ignore };
            let m = k.modifiers;
            RexKey {
                ctrl: m.control,
                alt: m.alt,
                sup: m.platform,
                unshifted: p.unshifted.map_or(0, u32::from),
                ..RexKey::named(name)
            }
        }
        Route::Text => return Route::Text,
        Route::LiteralText(_) | Route::Ignore => return Route::Ignore,
    };
    if by_position
        && let Some(p) = physical
        && let Some(name) = p.name
    {
        if key.key != name {
            key.key = name.into();
        }
        key.shift = p.shift;
        key.consumed_shift &= p.shift;
    }
    if is_held {
        key.action = "repeat";
    }
    Route::Key(key)
}

/// One character the input method committed.
pub fn typed(c: char, physical: Option<Physical>) -> RexKey {
    match c {
        '\r' | '\n' => RexKey { text: "\r".into(), unshifted: 13, ..RexKey::named("enter") },
        '\t' => RexKey { text: "\t".into(), unshifted: 9, ..RexKey::named("tab") },
        _ => place(RexKey::typed(c), physical),
    }
}

/// The key a binding spells, as if pressed on a US layout without an input method.
pub fn from_chord(chord: &Chord) -> Option<RexKey> {
    let position = chord.physical_key();
    if position.is_some_and(|name| {
        matches!(
            name,
            "control_left"
                | "control_right"
                | "alt_left"
                | "alt_right"
                | "shift_left"
                | "shift_right"
                | "meta_left"
                | "meta_right"
                | "caps_lock"
                | "num_lock"
                | "scroll_lock"
        )
    }) {
        return None;
    }
    let logical = chord
        .logical_key()
        .or_else(|| match position {
            Some("intl_backslash") => Some("<"),
            _ => position.and_then(physical_logical),
        })
        .or(position)?;
    if logical.starts_with("f0") {
        return None;
    }
    let keypad = keypad_operator(logical);
    let base = match logical {
        "space" => Some(' '),
        _ => {
            let mut chars = logical.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) if !c.is_control() => Some(c),
                (Some(_), None) => return None,
                _ => keypad.map(|(_, c)| c),
            }
        }
    };
    // GPUI reports a shifted symbol as the key, with shift dropped. The
    // keypad keeps its own characters instead of using the US symbol row.
    let position = position.or_else(|| keypad.map(|(name, _)| name)).or((logical == "space").then_some("space"));
    let symbol = match position {
        _ if !chord.shift => None,
        Some("intl_backslash") => Some('>'),
        Some(name) if name.starts_with("numpad_") => None,
        _ => base.and_then(shifted_symbol),
    };
    let k = Keystroke {
        modifiers: Modifiers {
            control: chord.ctrl,
            alt: chord.alt,
            platform: chord.sup,
            shift: chord.shift && symbol.is_none(),
            ..Modifiers::default()
        },
        key: symbol.map_or_else(|| logical.to_owned(), |c| c.to_string()),
        key_char: None,
    };
    let physical = position.map(|name| Physical { name: Some(name), shift: chord.shift, altgr: None, unshifted: base });
    let mut key = match route(&k, physical) {
        Route::Key(key) => key,
        Route::Text => {
            let c =
                symbol.or_else(|| base.map(|c| if chord.shift { c.to_uppercase().next().unwrap_or(c) } else { c }))?;
            typed(c, physical)
        }
        // A known physical key can still reach a Lua binding without text.
        Route::Ignore => RexKey { ctrl: chord.ctrl, alt: chord.alt, sup: chord.sup, ..RexKey::named(position?) },
        Route::LiteralText(_) => return None,
    };
    key.shift |= chord.shift;
    Some(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stroke(key: &str, f: impl FnOnce(&mut Modifiers)) -> Keystroke {
        let mut modifiers = Modifiers::default();
        f(&mut modifiers);
        Keystroke { modifiers, key: key.into(), key_char: None }
    }

    fn key(k: Keystroke) -> serde_json::Value {
        match route(&k, None) {
            Route::Key(k) => k.to_json(),
            other => panic!("{other:?}"),
        }
    }

    fn route_none(k: &Keystroke) -> Route {
        route(k, None)
    }

    #[test]
    fn send_key_chords_match_pressed_keys() {
        let send = |text| crate::server_keymap::parse_key(text).and_then(|c| from_chord(&c)).map(|k| k.to_json());
        for (text, name) in [("ctrl+u", "u"), ("ctrl+l", "l")] {
            assert_eq!(send(text), Some(key(stroke(name, |m| m.control = true))), "{text}");
        }
        for text in ["escape", "enter", "left", "f5"] {
            assert_eq!(send(text), Some(key(stroke(text, |_| {}))), "{text}");
        }
        assert_eq!(send("alt+b"), Some(key(stroke("b", |m| m.alt = true))));
        let physical = Some(test_physical("key_a", false, Some('a')));
        let Route::Key(pressed) = route(&stroke("a", |m| m.control = true), physical) else {
            panic!("expected a terminal key")
        };
        assert_eq!(send("ctrl+[KeyA]"), Some(pressed.to_json()));
        let physical = Some(test_physical("digit_5", true, Some('5')));
        assert_eq!(send("shift+[Digit5]"), Some(typed('%', physical).to_json()));
        let Route::Key(pressed) = route(&stroke("%", |m| m.control = true), physical) else {
            panic!("expected a terminal key")
        };
        assert_eq!(send("ctrl+shift+5"), Some(pressed.to_json()));
        let space = test_physical("space", true, Some(' '));
        assert_eq!(send("shift+space"), Some(typed(' ', Some(space)).to_json()));
        assert_eq!(send("shift+[Space]"), send("shift+space"));
        for (binding, c, shift) in [("[IntlBackslash]", '<', false), ("shift+[IntlBackslash]", '>', true)] {
            let iso = test_physical("intl_backslash", shift, Some('<'));
            assert_eq!(send(binding), Some(typed(c, Some(iso)).to_json()));
        }
        for (text, c) in [("a", 'a'), ("shift+a", 'A'), ("shift+5", '%'), ("%", '%'), (">", '>'), ("[Digit5]", '5')] {
            assert_eq!(send(text), Some(typed(c, None).to_json()), "{text}");
        }
    }

    #[test]
    fn send_key_requires_a_single_non_modifier_key() {
        for text in [
            "",
            "  ",
            "ctrl+b>c",
            "ctrl+b>ctrl+b",
            "a>>",
            "ctrl",
            "shift",
            "[ShiftLeft]",
            "[ControlRight]",
            "foo",
            "f01",
            "[Unknown]",
        ] {
            assert_eq!(crate::server_keymap::parse_key(text).and_then(|c| from_chord(&c)), None, "{text}");
        }
    }

    #[test]
    fn a_physical_key_names_the_key_on_any_layout() {
        // z on a German layout sits where US has y.
        let k = match route(&stroke("z", |m| m.control = true), Some(test_physical("key_y", false, Some('z')))) {
            Route::Key(k) => k.to_json(),
            other => panic!("{other:?}"),
        };
        assert_eq!(
            (k["key"].as_str(), k["mods"].as_str(), k["text"].as_str()),
            (Some("key_y"), Some("ctrl"), Some("z"))
        );
        // & on a French layout is unshifted, on the key where US has 1.
        let k = typed('&', Some(test_physical("digit_1", false, Some('&')))).to_json();
        assert_eq!(
            (k["key"].as_str(), k["mods"].as_str(), k["consumed_mods"].as_str()),
            (Some("digit_1"), Some(""), Some(""))
        );
        assert_eq!(k["unshifted_codepoint"], '&' as u32);
        // Ü on a German layout is shift and the key where US has [.
        let k = typed('Ü', Some(test_physical("bracket_left", true, Some('ü')))).to_json();
        assert_eq!(
            (k["key"].as_str(), k["mods"].as_str(), k["consumed_mods"].as_str()),
            (Some("bracket_left"), Some("shift"), Some("shift"))
        );
        assert_eq!(k["unshifted_codepoint"], 'ü' as u32);
        // German Shift+7 types '/' while the unshifted key is '7'.
        let k = typed('/', Some(test_physical("digit_7", true, Some('7')))).to_json();
        assert_eq!(
            (k["key"].as_str(), k["mods"].as_str(), k["consumed_mods"].as_str()),
            (Some("digit_7"), Some("shift"), Some("shift"))
        );
        assert_eq!(k["unshifted_codepoint"], '7' as u32);
        // US Ctrl+_ keeps '-' as its unshifted_codepoint both with and without xkb level-0 info.
        for unshifted in [Some('-'), None] {
            let k = match route(&stroke("_", |m| m.control = true), Some(test_physical("minus", true, unshifted))) {
                Route::Key(k) => k.to_json(),
                other => panic!("{other:?}"),
            };
            assert_eq!(
                (k["key"].as_str(), k["mods"].as_str(), k["consumed_mods"].as_str()),
                (Some("minus"), Some("shift+ctrl"), Some("shift"))
            );
            assert_eq!(k["unshifted_codepoint"], '-' as u32);
        }
    }

    #[test]
    fn raw_shift_survives_normalized_symbol_modifiers() {
        for (symbol, code, base, normalized_shift) in
            [('>', 60, '.', false), ('!', 10, '1', false), ('j', 44, 'j', true)]
        {
            let physical = physical(code, base as u32, true, None);
            let k = match route(
                &stroke(symbol.to_string().as_str(), |m| {
                    m.control = true;
                    m.shift = normalized_shift;
                }),
                Some(physical),
            ) {
                Route::Key(k) => k.to_json(),
                other => panic!("{other:?}"),
            };
            assert_eq!(k["mods"], "shift+ctrl");
            assert_eq!(k["consumed_mods"], "shift");
            assert_eq!(k["unshifted_codepoint"], base as u32);
        }
    }

    #[test]
    fn physical_forwards_keep_the_position_and_pressed_shift_of_named_keys() {
        for shift in [false, true] {
            let k = stroke("pageup", |m| {
                m.control = true;
                m.shift = !shift;
            });
            let physical = Some(test_physical("numpad_9", shift, None));
            let Route::Key(ordinary) = route(&k, physical) else { panic!("expected a terminal key") };
            assert_eq!(ordinary.key, "numpad_page_up");
            assert_eq!(route_forward(&k, physical, false, false), Route::Key(ordinary.clone()));
            assert_eq!(
                route_forward(&k, physical, true, true),
                Route::Key(RexKey { key: "numpad_9".into(), shift, action: "repeat", ..ordinary })
            );
        }
        let k = stroke("a", |_| {});
        let physical = Some(test_physical("key_a", false, Some('a')));
        assert_eq!(route(&k, physical), Route::Text);
        assert_eq!(route_forward(&k, physical, true, false), Route::Text);
    }

    #[test]
    fn physical_forward_can_name_a_key_the_terminal_ignores() {
        let k = stroke("unmapped", |m| m.control = true);
        let physical = Some(test_physical("numpad_5", true, None));
        assert_eq!(route(&k, physical), Route::Ignore);
        assert_eq!(route_forward(&k, physical, false, false), Route::Ignore);
        assert_eq!(route_forward(&k, None, true, false), Route::Ignore);
        assert_eq!(
            route_forward(&k, physical, true, false),
            Route::Key(RexKey { ctrl: true, shift: true, ..RexKey::named("numpad_5") })
        );
    }

    #[test]
    fn plain_typing_goes_to_the_input_method() {
        assert_eq!(route_none(&stroke("a", |_| {})), Route::Text);
        assert_eq!(route_none(&stroke("a", |m| m.shift = true)), Route::Text);
        assert_eq!(route_none(&stroke("space", |_| {})), Route::Text);
        assert_eq!(route_none(&stroke("shift", |m| m.shift = true)), Route::Ignore);
    }

    #[test]
    fn altgr_text_omits_shortcut_identity_even_with_control() {
        for (code, base, text, ctrl) in [(24, 'q', "@", false), (16, '7', "{", true), (0, 'q', "@", true)] {
            let mut k = stroke(text, |m| m.control = ctrl);
            k.key_char = Some(text.into());
            let p = Some(physical(code, base as u32, false, Some(AltGr::Text)));
            let Route::LiteralText(key) = route(&k, p) else { panic!("expected literal text") };
            assert_eq!(key, RexKey { text: text.to_owned(), ..RexKey::named("unidentified") });
            assert_eq!(route_forward(&k, p, true, true), Route::Ignore);
        }
    }

    #[test]
    fn altgr_non_text_keeps_normal_routing() {
        let p = Some(physical(36, 0, false, Some(AltGr::Held)));
        let enter = stroke("enter", |m| m.control = true);
        assert_eq!(route(&enter, p), route_none(&enter));
        let dead = stroke("dead_acute", |_| {});
        assert_eq!(route(&dead, p), Route::Ignore);
        let mut alt = stroke("q", |m| m.alt = true);
        alt.key_char = Some("q".into());
        let Route::Key(key) = route(&alt, Some(physical(24, 'q' as u32, false, None))) else {
            panic!("ordinary Alt must still send a key event");
        };
        assert!(key.alt);
    }

    #[test]
    fn ctrl_letters_and_symbols_carry_their_text() {
        let k = key(stroke("c", |m| m.control = true));
        assert_eq!(
            (k["key"].as_str(), k["mods"].as_str(), k["text"].as_str()),
            (Some("key_c"), Some("ctrl"), Some("c"))
        );
        // ctrl+_ arrives as "_" with shift dropped.
        let k = key(stroke("_", |m| m.control = true));
        assert_eq!(k["key"], "minus");
        assert_eq!(k["mods"], "shift+ctrl");
        assert_eq!(k["consumed_mods"], "shift");
        assert_eq!(k["text"], "_");
    }

    #[test]
    fn keypad_navigation_uses_the_resolved_keysym_on_keypad_positions() {
        for (logical, position, expected) in [
            ("insert", "numpad_0", "numpad_insert"),
            ("end", "numpad_1", "numpad_end"),
            ("down", "numpad_2", "numpad_down"),
            ("pagedown", "numpad_3", "numpad_page_down"),
            ("left", "numpad_4", "numpad_left"),
            ("begin", "numpad_5", "numpad_begin"),
            ("right", "numpad_6", "numpad_right"),
            ("home", "numpad_7", "numpad_home"),
            ("up", "numpad_8", "numpad_up"),
            ("pageup", "numpad_9", "numpad_page_up"),
            ("delete", "numpad_decimal", "numpad_delete"),
            ("left", "numpad_7", "numpad_left"),
        ] {
            let stroke = stroke(logical, |m| {
                m.control = true;
                m.shift = true;
            });
            let physical = Some(test_physical(position, true, Some('7')));
            let Route::Key(key) = route(&stroke, physical) else { panic!("expected a keypad key for {logical}") };
            let key = key.to_json();
            assert_eq!(key["key"], expected);
            assert_eq!(key["text"], "");
            assert_eq!(key["unshifted_codepoint"], 0);
            assert_eq!(key["mods"], "shift+ctrl");
            assert_eq!(key["consumed_mods"], "");
        }
        for (logical, position, expected) in [("home", "home", "home"), ("left", "arrow_left", "arrow_left")] {
            let physical = Some(test_physical(position, false, None));
            assert_eq!(route(&stroke(logical, |_| {}), physical), Route::Key(RexKey::named(expected)));
        }
        for (logical, position, text) in [("7", "numpad_7", '7'), ("decimal", "numpad_decimal", '.')] {
            let physical = Some(test_physical(position, false, Some(text)));
            assert_eq!(route(&stroke(logical, |_| {}), physical), Route::Text);
            let key = typed(text, physical).to_json();
            assert_eq!(key["key"], position);
            assert_eq!(key["text"], text.to_string());
        }
    }

    #[test]
    fn keypad_enter_and_operators_keep_physical_keys() {
        let k = match route(&stroke("enter", |_| {}), Some(test_physical("numpad_enter", false, None))) {
            Route::Key(k) => k.to_json(),
            other => panic!("{other:?}"),
        };
        assert_eq!((k["key"].as_str(), k["text"].as_str()), (Some("numpad_enter"), Some("\r")));

        assert_eq!(route_none(&stroke("add", |_| {})), Route::Text);

        let add = Some(test_physical("numpad_add", false, Some('+')));
        let k = typed('+', add).to_json();
        assert_eq!(
            (k["key"].as_str(), k["mods"].as_str(), k["text"].as_str()),
            (Some("numpad_add"), Some(""), Some("+"))
        );

        for physical in [add, None] {
            let k = match route(&stroke("add", |m| m.control = true), physical) {
                Route::Key(k) => k.to_json(),
                other => panic!("{other:?}"),
            };
            assert_eq!(
                (k["key"].as_str(), k["mods"].as_str(), k["text"].as_str()),
                (Some("numpad_add"), Some("ctrl"), Some("+"))
            );
            assert_eq!(k["unshifted_codepoint"], '+' as u32);
        }
    }

    #[test]
    fn alt_uses_the_printable_character_from_the_active_layout() {
        for (name, text, logical_shift, raw_shift, code, base, position, expected) in [
            ("a", Some("ф"), false, false, 38, 'ф', "key_a", "ф"),
            ("a", Some("Ф"), true, true, 38, 'ф', "key_a", "Ф"),
            ("cyrillic_ef", Some("ф"), false, false, 38, 'ф', "key_a", "ф"),
            ("[", Some("ü"), false, false, 34, 'ü', "bracket_left", "ü"),
            ("{", Some("Ü"), false, true, 34, 'ü', "bracket_left", "Ü"),
            ("ssharp", Some("ß"), false, false, 20, 'ß', "minus", "ß"),
            // Caps Lock cases the text even on a remapped key with no Rex position.
            ("a", Some("A"), false, false, 38, 'a', "key_a", "A"),
            ("a", Some("A"), false, false, 248, 'a', "key_a", "A"),
            ("!", Some("!"), false, true, 248, '1', "digit_1", "!"),
            ("a", None, false, false, 38, 'ф', "key_a", "a"),
            ("a", Some("\u{1b}"), false, false, 38, 'ф', "key_a", "a"),
            ("a", Some("фф"), false, false, 38, 'ф', "key_a", "a"),
        ] {
            let mut stroke = stroke(name, |m| {
                m.alt = true;
                m.shift = logical_shift;
            });
            stroke.key_char = text.map(str::to_owned);
            let physical = Some(physical(code, base as u32, raw_shift, None));
            let Route::Key(key) = route(&stroke, physical) else { panic!("expected a terminal key for {name}") };
            let key = key.to_json();
            assert_eq!(key["text"], expected, "{code} {name} {text:?}");
            assert_eq!(key["key"], position);
            assert_eq!(key["unshifted_codepoint"], base as u32);
            assert_eq!(key["mods"], if raw_shift { "shift+alt" } else { "alt" }, "{code} {name} {text:?}");
            assert_eq!(key["consumed_mods"], if raw_shift { "shift" } else { "" });
        }
    }

    #[test]
    fn wayland_alt_repeat_encodes_shift_from_the_event_that_supplied_text() {
        use ghostty_vt::key::{Action, Encoder, Event, Key, KittyKeyFlags, Mods};

        let mut encoder = Encoder::new().unwrap();
        encoder.set_kitty_flags(KittyKeyFlags::from_bits(11).unwrap());
        // Wayland replays the press's keystroke but records live raw Shift.
        // Caps Lock keeps the same text in the second case without Shift.
        let cases = [(true, false, b"\x1b[1092;4:2u"), (false, true, b"\x1b[1092;3:2u")];
        for (press_shift, live_shift, expected) in cases {
            let mut keystroke = stroke("a", |m| {
                m.alt = true;
                m.shift = press_shift;
            });
            keystroke.key_char = Some("Ф".into());
            let repeat = KeyDownEvent { keystroke, is_held: true, prefer_character_input: false };
            let physical = Some(physical(38, 'ф' as u32, live_shift, None));
            let Route::Key(key) = route_key_down(&repeat, physical, Some(press_shift)) else {
                panic!("expected a terminal key");
            };

            assert_eq!(key.key, "key_a");
            assert_eq!(key.text, "Ф");
            assert_eq!(key.action, "repeat");
            assert!(key.alt);
            let mut event = Event::new().unwrap();
            event
                .set_key(Key::A)
                .set_action(Action::Repeat)
                .set_utf8(Some(key.text))
                .set_unshifted_codepoint(char::from_u32(key.unshifted).unwrap())
                .set_mods(Mods::ALT | if key.shift { Mods::SHIFT } else { Mods::empty() })
                .set_consumed_mods(if key.consumed_shift { Mods::SHIFT } else { Mods::empty() });
            let mut bytes = [0; 32];
            let len = encoder.encode(&event, &mut bytes).unwrap();
            assert_eq!(&bytes[..len], expected);
        }
    }

    #[test]
    fn alt_and_named_keys() {
        let k = key(stroke("x", |m| m.alt = true));
        assert_eq!((k["key"].as_str(), k["mods"].as_str()), (Some("key_x"), Some("alt")));
        let k = key(stroke("tab", |m| m.shift = true));
        assert_eq!((k["key"].as_str(), k["mods"].as_str(), k["text"].as_str()), (Some("tab"), Some("shift"), Some("")));
        assert_eq!(key(stroke("pageup", |_| {}))["key"], "page_up");
        assert_eq!(key(stroke("f12", |_| {}))["key"], "f12");
        assert_eq!(key(stroke("enter", |_| {}))["text"], "\r");
        let k = key(stroke("a", |m| {
            m.control = true;
            m.shift = true;
        }));
        assert_eq!(
            (k["key"].as_str(), k["mods"].as_str(), k["text"].as_str()),
            (Some("key_a"), Some("shift+ctrl"), Some("A"))
        );
    }
}
