//! Terminal text that a server string may not carry.

/// Whether a terminal shows `ch` as the character it is. A control character
/// moves the cursor, and a bidi formatting character or a line or paragraph
/// separator reorders or splits the line, so callers replace or escape those.
pub(super) fn safe_character(ch: char) -> bool {
    !ch.is_control()
        && !matches!(ch, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}
