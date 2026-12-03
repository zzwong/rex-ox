//! The key objects `client.key` takes.
//!
//! Rex names keys by physical position (W3C `KeyboardEvent.code`). When a
//! client knows only the character typed, it maps the character back to the
//! key that types it on a US layout. That guess is right for most input and
//! harmless otherwise: the server encodes from `text`, `mods` and
//! `unshifted_codepoint`.

use serde_json::{Value, json};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RexKey {
    pub key: String,
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub sup: bool,
    pub text: String,
    pub unshifted: u32,
    /// Shift went into making `text`, as in `_` from shift and minus.
    pub consumed_shift: bool,
    /// "press", "repeat" or "release".
    pub action: &'static str,
}

impl RexKey {
    pub fn named(key: &str) -> Self {
        Self { key: key.into(), action: "press", ..Self::default() }
    }

    /// A key that types `c`, named from the US layout. The text goes along
    /// even with ctrl or alt held: the server needs it to encode a shifted
    /// symbol, such as ctrl+_ as 0x1f, and from the minus key and shift alone
    /// it sends nothing.
    pub fn typed(c: char) -> Self {
        let (key, base, shifted) = us_key(c);
        Self {
            key,
            shift: shifted,
            text: c.to_string(),
            unshifted: base as u32,
            consumed_shift: shifted,
            action: "press",
            ..Self::default()
        }
    }

    pub fn to_json(&self) -> Value {
        let mut mods = Vec::new();
        for (on, name) in [(self.shift, "shift"), (self.ctrl, "ctrl"), (self.alt, "alt"), (self.sup, "super")] {
            if on {
                mods.push(name);
            }
        }
        json!({
            "key": self.key,
            "mods": mods.join("+"),
            "consumed_mods": if self.consumed_shift && !self.text.is_empty() { "shift" } else { "" },
            "text": self.text,
            "unshifted_codepoint": self.unshifted,
            "composing": false,
            "action": self.action,
        })
    }
}

/// The US-layout key that types `c`: its code name, the character it types
/// unshifted, and whether shift is needed.
pub fn us_key(c: char) -> (String, char, bool) {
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
    let mut small = c.to_lowercase();
    let lower = match (small.next(), small.next()) {
        (Some(l), None) if l != c => Some(l),
        _ => None,
    };
    let (base, shifted) = match (SHIFTED.iter().find(|(s, _)| *s == c), lower) {
        (Some(&(_, b)), _) => (b, true),
        // A capital, on any layout, is shift and its small letter.
        (None, Some(l)) => (l, true),
        (None, None) => (c, false),
    };
    let name = match base {
        'a'..='z' => format!("key_{base}"),
        '0'..='9' => format!("digit_{base}"),
        ' ' => "space".into(),
        '-' => "minus".into(),
        '=' => "equal".into(),
        '[' => "bracket_left".into(),
        ']' => "bracket_right".into(),
        '\\' => "backslash".into(),
        ';' => "semicolon".into(),
        '\'' => "quote".into(),
        ',' => "comma".into(),
        '.' => "period".into(),
        '/' => "slash".into(),
        '`' => "backquote".into(),
        // Non-US characters type their text on whatever key made them.
        _ => "unidentified".into(),
    };
    (name, base, shifted)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_typed_symbol_is_shift_on_its_us_key() {
        let k = RexKey { ctrl: true, ..RexKey::typed('_') }.to_json();
        assert_eq!(k["key"], "minus");
        assert_eq!(k["mods"], "shift+ctrl");
        assert_eq!(k["consumed_mods"], "shift");
        assert_eq!(k["text"], "_");
        assert_eq!(k["unshifted_codepoint"], '-' as u32);
    }
}
