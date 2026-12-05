use std::borrow::Cow;

use unicode_segmentation::UnicodeSegmentation as _;

/// Use the terminal's committed text instead of the physical key's fallback character.
pub(crate) fn key_text<'a>(fallback: char, committed: Option<&'a str>, buf: &'a mut [u8; 4]) -> Cow<'a, str> {
    let text = committed.unwrap_or_else(|| fallback.encode_utf8(buf));
    if text.chars().any(char::is_control) {
        Cow::Owned(text.chars().filter(|c| !c.is_control()).collect())
    } else {
        Cow::Borrowed(text)
    }
}

pub(crate) fn backspace(text: &mut String) {
    if let Some((start, _)) = text.grapheme_indices(true).next_back() {
        text.truncate(start);
    }
}
