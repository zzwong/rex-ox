//! Splitting text for `write` requests by the server's message limit.
//!
//! The server closes a connection that sends a message over
//! `limits.max_message_bytes`. When a paste can't use a terminal text drop,
//! [`crate::input`] sends its `write` requests one at a time and in order.
//!
//! [`warning`] describes what an unbracketed paste carries that the
//! program could act on, so a client can ask before typing it.

use crate::{control::Control, revision, view::Block};

pub const TEXT_DROP_LIMIT: usize = 2 << 20;

/// The terminal creator's drop method is qualified by pin, but each pane advertises its own item types.
pub fn accepts_text_drop(ctl: &Control, connection: u64, row: Block<'_>) -> bool {
    ctl.info_on_connection(connection).is_ok_and(|info| revision::TERMINAL_TEXT_DROP.contains(info.revision))
        && row.creator() == Some("com.superlogical.terminal")
        && row.raw()["drop"].as_array().is_some_and(|kinds| kinds.iter().any(|kind| kind == "text/plain"))
}

const START: &str = "\x1b[200~";
const END: &str = "\x1b[201~";

/// What an unbracketed paste contains that the program could act on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Warning {
    lines: usize,
    control: bool,
}

/// Use the mode captured for this paste, even if it changed during a clipboard read.
pub fn warning(text: &str, bracketed: bool) -> Option<Warning> {
    if bracketed {
        return None;
    }
    let mut chars = text.chars().peekable();
    let mut lines = 0;
    let mut control = false;
    while let Some(c) = chars.next() {
        match c {
            // A carriage return followed by a line feed is one break.
            '\r' => {
                lines += 1;
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
            }
            '\n' => lines += 1,
            c if c != '\t' && c.is_control() => control = true,
            _ => {}
        }
    }
    if lines > 0 && !text.ends_with('\n') && !text.ends_with('\r') {
        lines += 1;
    }
    (lines > 0 || control).then_some(Warning { lines, control })
}

impl Warning {
    pub fn question(self) -> String {
        let controls = if self.control { " and control characters" } else { "" };
        match self.lines {
            0 => "Paste text with control characters?".into(),
            1 => format!("Paste text with a line break{controls}?"),
            n => format!("Paste {n} lines{controls}?"),
        }
    }
}

/// Room for everything in a `write` request besides the text and the two
/// IDs: the request envelope, its ID, and the method and key names.
const ENVELOPE_ROOM: usize = 512;

/// The most text, counted by [`encoded_len`], one `write` to `block_id` may
/// carry, or `None` while disconnected.
pub fn budget(ctl: &Control, session_id: &str, block_id: &str) -> Option<usize> {
    let room = ENVELOPE_ROOM + encoded_len(session_id) + encoded_len(block_id);
    ctl.connection_info().map(|info| info.max_message_bytes.saturating_sub(room))
}

/// The text a paste types, split into pieces whose JSON string encoding
/// fits in `budget` bytes. Every piece ends on a character boundary, and
/// the markers of a bracketed paste open the first piece and close the
/// last, so the program sees one paste however many pieces there are.
pub fn pieces(text: &str, bracketed: bool, budget: usize) -> Vec<String> {
    let body = if bracketed {
        // A paste must not be able to end the bracket early. Removing one
        // marker can join the text around it into another, so repeat.
        let mut body = text.replace(END, "");
        while body.contains(END) {
            body = body.replace(END, "");
        }
        body
    } else {
        text.replace("\r\n", "\r").replace('\n', "\r")
    };
    split(&body, bracketed, budget)
}

/// `text` split into pieces whose JSON string encoding fits in `budget`
/// bytes, each ending on a character boundary.
pub fn split_text(text: &str, budget: usize) -> Vec<String> {
    split(text, false, budget)
}

fn split(text: &str, bracketed: bool, budget: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut piece = if bracketed { START.to_owned() } else { String::new() };
    let mut used = encoded_len(&piece);
    let mut start = 0;
    // Count against the wire limit, but copy the original UTF-8 one slice
    // at a time. A single character or bracket marker must never be split.
    for (i, ch) in text.char_indices() {
        let len = if ch.is_ascii() { encoded_byte_len(ch as u8) } else { ch.len_utf8() };
        if used + len > budget && used != 0 {
            piece.push_str(&text[start..i]);
            out.push(std::mem::take(&mut piece));
            start = i;
            used = 0;
        }
        used += len;
    }
    piece.push_str(&text[start..]);
    if bracketed {
        if used + encoded_len(END) > budget {
            out.push(std::mem::take(&mut piece));
        }
        piece.push_str(END);
    }
    if !piece.is_empty() {
        out.push(piece);
    }
    out
}

fn encoded_byte_len(b: u8) -> usize {
    match b {
        b'"' | b'\\' | b'\n' | b'\r' | b'\t' | 0x08 | 0x0c => 2,
        0..=0x1f => 6,
        _ => 1,
    }
}

/// Bytes `s` takes inside a JSON string as `serde_json` writes it, which
/// escapes a control byte as six bytes and leaves other UTF-8 as it is.
pub fn encoded_len(s: &str) -> usize {
    s.bytes().map(encoded_byte_len).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn json_len(s: &str) -> usize {
        serde_json::to_string(s).unwrap().len() - 2
    }

    #[test]
    fn encoded_len_matches_serde_json() {
        let all_ascii: String = (0u8..=0x7f).map(char::from).collect();
        for s in [all_ascii.as_str(), "é日😀", "\u{2028}\u{2029}", "\x1b[200~"] {
            assert_eq!(encoded_len(s), json_len(s), "{s:?}");
        }
    }

    #[test]
    fn a_paste_that_fits_is_one_piece() {
        assert_eq!(pieces("a\r\nb\nc", false, 1000), ["a\rb\rc"]);
        assert_eq!(pieces("ls\n", true, 1000), ["\x1b[200~ls\n\x1b[201~"]);
        assert!(pieces("", false, 1000).is_empty());
    }

    #[test]
    fn pieces_fit_the_budget_by_encoded_length() {
        // Control bytes take six bytes each once escaped, quotes two.
        let text = "\x01\"".repeat(1000) + &"x".repeat(5000);
        let budget = 100;
        let got = pieces(&text, false, budget);
        assert!(got.len() > 1);
        for p in &got {
            assert!(json_len(p) <= budget, "{} > {budget}", json_len(p));
        }
        // Full pieces leave less unused room than the largest character.
        for p in &got[..got.len() - 1] {
            assert!(json_len(p) > budget - 6, "{}", json_len(p));
        }
        assert_eq!(got.concat(), text);
    }

    #[test]
    fn greedy_splits_count_json_escapes_and_keep_markers_whole() {
        let text = "a\x01é\"😀\\\t日\n";
        for budget in 0..=64 {
            for bracketed in [false, true] {
                let mut expected = Vec::new();
                let mut piece = String::new();
                let mut buf = [0; 4];
                let mut append = |atom: &str| {
                    if !piece.is_empty() && json_len(&piece) + json_len(atom) > budget {
                        expected.push(std::mem::take(&mut piece));
                    }
                    piece.push_str(atom);
                };
                if bracketed {
                    append(START);
                }
                for ch in text.chars() {
                    append(ch.encode_utf8(&mut buf));
                }
                if bracketed {
                    append(END);
                }
                expected.push(piece);
                assert_eq!(split(text, bracketed, budget), expected, "budget {budget}, bracketed {bracketed}");
            }
        }
    }

    #[test]
    fn a_multibyte_character_at_a_boundary_moves_whole_to_the_next_piece() {
        // Each piece holds 10 bytes; the 😀 at bytes 9..13 can't fit.
        let text = "aaaaaaaaa😀bbbb";
        assert_eq!(pieces(text, false, 10), ["aaaaaaaaa", "😀bbbb"]);
        let mixed = "é日😀x".repeat(5000);
        for budget in [7, 64, 65_000] {
            let got = pieces(&mixed, false, budget);
            assert!(got.iter().all(|p| json_len(p) <= budget));
            assert_eq!(got.concat(), mixed);
        }
    }

    #[test]
    fn a_nested_end_marker_cannot_close_the_bracket_early() {
        for text in ["\x1b[20\x1b[201~1~; id\n", "\x1b[2\x1b[20\x1b[201~1~1~; id\n", "\x1b[201\x1b[201~~x"] {
            let got = pieces(text, true, 1000).concat();
            let body = &got[START.len()..got.len() - END.len()];
            assert!(!body.contains(END), "{text:?} -> {got:?}");
        }
    }

    #[test]
    fn a_split_bracketed_paste_opens_once_and_closes_once() {
        let text = "line\n".repeat(10_000) + "smuggled \x1b[201~ end";
        let got = pieces(&text, true, 4096);
        assert!(got.len() > 3);
        let (first, last) = (&got[0], &got[got.len() - 1]);
        assert!(first.starts_with(START));
        assert!(last.ends_with(END));
        assert_eq!(got.iter().map(|p| p.matches(START).count()).sum::<usize>(), 1);
        assert_eq!(got.iter().map(|p| p.matches(END).count()).sum::<usize>(), 1);
        assert_eq!(got.concat(), format!("{START}{}{END}", text.replace(END, "")));
        assert!(got.iter().all(|p| json_len(p) <= 4096));
    }

    #[test]
    fn a_budget_smaller_than_one_character_still_progresses() {
        assert_eq!(pieces("ab", true, 1), ["\x1b[200~", "a", "b", "\x1b[201~"]);
    }

    #[test]
    fn plain_text_and_tabs_need_no_warning() {
        for text in ["", "echo alpha", "\t", "\t\techo alpha", "a\tb"] {
            assert_eq!(warning(text, false), None, "{text:?}");
        }
    }

    #[test]
    fn each_line_break_counts_once() {
        for (text, lines) in [
            ("a\nb\nc", 3),
            ("ls\n", 1),
            ("a\r\nb", 2),
            ("a\rb", 2),
            ("a\r\nb\r\nc", 3),
            ("a\nb\n", 2),
            ("\r", 1),
            ("\n", 1),
            ("\r\n", 1),
            ("\n\n", 2),
        ] {
            assert_eq!(warning(text, false), Some(Warning { lines, control: false }), "{text:?}");
        }
    }

    #[test]
    fn control_characters_need_a_warning() {
        for text in ["\x1b", "\x07", "\0", "\x7f", "\u{9b}", "a\x1bb", "\u{85}"] {
            assert_eq!(warning(text, false), Some(Warning { lines: 0, control: true }), "{text:?}");
        }
    }

    #[test]
    fn bracketed_pastes_need_no_warning() {
        for text in ["a\nb", "\r", "\x1b", "\u{9b}\n"] {
            assert!(warning(text, false).is_some());
            assert_eq!(warning(text, true), None);
        }
    }

    #[test]
    fn a_warning_question_reads_from_the_text_shape() {
        for (text, question) in [
            ("echo alpha\necho bravo\necho charlie", "Paste 3 lines?"),
            ("ls\n", "Paste text with a line break?"),
            ("a\r\nb", "Paste 2 lines?"),
            ("\x1b", "Paste text with control characters?"),
            ("a\nb\x1b", "Paste 2 lines and control characters?"),
        ] {
            assert_eq!(warning(text, false).unwrap().question(), question, "{text:?}");
        }
    }
}
