//! A cell grid the size of the host terminal, drawn by diffing against the
//! previous frame row by row.

use std::{io, io::Write, ops::Range};

use crossterm::{
    cursor::{Hide, MoveTo, SetCursorStyle, Show},
    queue,
    style::{Attribute, Color, Print, SetAttribute, SetBackgroundColor, SetForegroundColor},
};

use unicode_segmentation::UnicodeSegmentation as _;
use unicode_width::UnicodeWidthStr as _;

use crate::links::Hyperlink;

pub const BOLD: u16 = 1;
pub const ITALIC: u16 = 1 << 1;
pub const FAINT: u16 = 1 << 2;
pub const UNDERLINE: u16 = 1 << 3;
pub const INVERSE: u16 = 1 << 4;
pub const STRIKE: u16 = 1 << 5;
pub const BLINK: u16 = 1 << 6;
pub const INVISIBLE: u16 = 1 << 7;
pub const OVERLINE: u16 = 1 << 8;

pub const SYNC_END: &[u8] = b"\x1b[?2026l";
pub const OSC8_CLOSE: &[u8] = b"\x1b]8;;\x1b\\";
const SYNC_BEGIN: &[u8] = b"\x1b[?2026h";
// Large frames can take longer than the host's hold timeout on a slow link.
const SYNC_MAX_BYTES: usize = 4096;

#[derive(Clone, PartialEq, Debug)]
pub struct Cell {
    /// Empty for the second column of a wide character, which the host
    /// fills when it prints the first.
    pub text: String,
    pub fg: Color,
    pub bg: Color,
    pub attrs: u16,
    pub underline: ghostty_vt::style::Underline,
    pub underline_color: Color,
    pub hyperlink: Option<Hyperlink>,
}

impl Default for Cell {
    fn default() -> Self {
        Self {
            text: " ".into(),
            fg: Color::Reset,
            bg: Color::Reset,
            attrs: 0,
            underline: ghostty_vt::style::Underline::None,
            underline_color: Color::Reset,
            hyperlink: None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct CursorState {
    pub x: u16,
    pub y: u16,
    pub style: SetCursorStyle,
}

#[derive(Clone, PartialEq)]
pub struct Frame {
    pub cols: u16,
    pub rows: u16,
    cells: Vec<Cell>,
    pub cursor: Option<CursorState>,
}

impl Frame {
    pub fn new(cols: u16, rows: u16) -> Self {
        Self { cols, rows, cells: vec![Cell::default(); cols as usize * rows as usize], cursor: None }
    }

    pub fn set(&mut self, x: u16, y: u16, cell: Cell) {
        if x < self.cols && y < self.rows {
            self.cells[y as usize * self.cols as usize + x as usize] = cell;
        }
    }

    pub fn get(&self, x: u16, y: u16) -> Option<&Cell> {
        (x < self.cols && y < self.rows).then(|| &self.cells[y as usize * self.cols as usize + x as usize])
    }

    pub fn put_str(&mut self, x: u16, y: u16, s: &str, fg: Color, bg: Color, attrs: u16) -> u16 {
        self.put_clipped(x, y, self.cols.saturating_sub(x), s, &Cell { fg, bg, attrs, ..Cell::default() })
    }

    pub fn put_clipped(&mut self, x: u16, y: u16, width: u16, text: &str, style: &Cell) -> u16 {
        let mut x = x;
        let mut remaining = width.min(self.cols.saturating_sub(x));
        for grapheme in text.graphemes(true) {
            if grapheme.chars().any(char::is_control) {
                break;
            }
            let width = grapheme.width();
            if width > usize::from(remaining) {
                break;
            }
            if width == 0 {
                continue;
            }
            self.set(x, y, Cell { text: grapheme.into(), ..style.clone() });
            for dx in 1..width as u16 {
                self.set(x + dx, y, Cell { text: String::new(), ..style.clone() });
            }
            x += width as u16;
            remaining -= width as u16;
        }
        x
    }

    fn row(&self, y: u16) -> &[Cell] {
        let w = self.cols as usize;
        &self.cells[y as usize * w..(y as usize + 1) * w]
    }

    /// Writes what changed since `prev`. Pass `None` to redraw everything.
    pub fn draw(&self, prev: Option<&Frame>, out: &mut impl Write, rich: bool, synchronized: bool) -> io::Result<()> {
        let mut fenced = false;
        let result = if synchronized {
            // Encode first so only the write to the host can delay the closing fence.
            let mut bytes = SYNC_BEGIN.to_vec();
            self.encode(prev, &mut bytes, rich)?;
            fenced = bytes.len() + SYNC_END.len() <= SYNC_MAX_BYTES;
            if fenced {
                bytes.extend_from_slice(SYNC_END);
            }
            out.write_all(&bytes[if fenced { 0 } else { SYNC_BEGIN.len() }..])
        } else {
            self.encode(prev, out, rich)
        }
        .and_then(|()| out.flush());
        if result.is_err() {
            if rich {
                // Cancel a partial escape before closing a possibly open link.
                let _ = out.write_all(b"\x18");
                let _ = out.write_all(OSC8_CLOSE);
            }
            if fenced {
                let _ = out.write_all(SYNC_END);
            }
            let _ = out.flush();
        }
        result
    }

    fn encode(&self, prev: Option<&Frame>, out: &mut impl Write, rich: bool) -> io::Result<()> {
        use ghostty_vt::style::Underline;
        let prev = prev.filter(|p| p.cols == self.cols && p.rows == self.rows);
        queue!(out, Hide)?;
        let mut pen = None;
        for y in 0..self.rows {
            let row = self.row(y);
            let span = prev.map_or(0..row.len(), |p| changed_span(p.row(y), row));
            if span.is_empty() {
                continue;
            }
            queue!(out, MoveTo(span.start as u16, y))?;
            let mut opened = None;
            for c in &row[span] {
                if c.text.is_empty() {
                    continue;
                }
                let want = (c.fg, c.bg, c.attrs, c.underline, c.underline_color);
                if pen != Some(want) {
                    queue!(out, SetAttribute(Attribute::Reset))?;
                    queue!(out, SetForegroundColor(c.fg), SetBackgroundColor(c.bg))?;
                    for (bit, attr) in [
                        (BOLD, Attribute::Bold),
                        (ITALIC, Attribute::Italic),
                        (FAINT, Attribute::Dim),
                        (UNDERLINE, Attribute::Underlined),
                        (INVERSE, Attribute::Reverse),
                        (STRIKE, Attribute::CrossedOut),
                        (BLINK, Attribute::SlowBlink),
                        (INVISIBLE, Attribute::Hidden),
                    ] {
                        if c.attrs & bit != 0 {
                            queue!(out, SetAttribute(attr))?;
                        }
                    }
                    if rich {
                        let variant = match c.underline {
                            Underline::Double => 2,
                            Underline::Curly => 3,
                            Underline::Dotted => 4,
                            Underline::Dashed => 5,
                            _ => 0,
                        };
                        if variant != 0 {
                            write!(out, "\x1b[4:{variant}m")?;
                        }
                        match c.underline_color {
                            Color::AnsiValue(n) => write!(out, "\x1b[58;5;{n}m")?,
                            Color::Rgb { r, g, b } => write!(out, "\x1b[58;2;{r};{g};{b}m")?,
                            _ => (),
                        }
                        if c.attrs & OVERLINE != 0 {
                            write!(out, "\x1b[53m")?;
                        }
                    }
                    pen = Some(want);
                }
                if rich && opened != c.hyperlink.as_ref() {
                    if opened.is_some() {
                        out.write_all(OSC8_CLOSE)?;
                    }
                    opened = c.hyperlink.as_ref();
                    if let Some(link) = opened {
                        write!(out, "\x1b]8;;{}\x1b\\", link.as_str())?;
                    }
                }
                queue!(out, Print(&c.text))?;
            }
            if opened.is_some() {
                out.write_all(OSC8_CLOSE)?;
            }
        }
        queue!(out, SetAttribute(Attribute::Reset))?;
        if let Some(c) = self.cursor {
            queue!(out, MoveTo(c.x, c.y), c.style, Show)?;
        }
        Ok(())
    }
}

fn changed_span(before: &[Cell], after: &[Cell]) -> Range<usize> {
    let mut pairs = before.iter().zip(after);
    let Some(mut start) = pairs.position(|(a, b)| a != b) else {
        return 0..0;
    };
    let mut end = after.len() - pairs.rev().take_while(|(a, b)| a == b).count();
    // Clearing or replacing either half of a wide glyph touches both cells.
    while start > 0 && (before[start].text.is_empty() || after[start].text.is_empty()) {
        start -= 1;
    }
    while end < after.len() && (before[end].text.is_empty() || after[end].text.is_empty()) {
        end += 1;
    }
    start..end
}

#[cfg(test)]
mod tests {
    use ghostty_vt::{
        Terminal,
        render::{CellIterator, RenderState, RowIterator},
        style::Underline,
        terminal::{Mode, Options, Point, PointCoordinate},
    };
    use rex_core::pane::cell_colors;

    use super::*;

    fn terminal(cols: u16, rows: u16) -> Terminal {
        Terminal::new(Options { cols, rows, max_scrollback: 0 }).unwrap()
    }

    fn screen(term: &Terminal) -> impl PartialEq + std::fmt::Debug + use<> {
        let mut render = RenderState::new().unwrap();
        let mut rows = RowIterator::new().unwrap();
        let mut cells = CellIterator::new().unwrap();
        let snap = render.update(term).unwrap();
        let cursor = snap.cursor().unwrap();
        let position = cursor.viewport.filter(|_| cursor.visible).map(|vp| (vp.x, vp.y));
        let mut rows = rows.update(&snap).unwrap();
        let mut grid = Vec::new();
        while let Some(row) = rows.next() {
            let mut cells = cells.update(row).unwrap();
            while let Some(cell) = cells.next() {
                let mut text = String::new();
                cell.graphemes_utf8(&mut text).unwrap();
                grid.push((text, cell.raw_cell().unwrap().wide().unwrap(), cell.style().unwrap(), cell_colors(cell)));
            }
        }
        (grid, position, cursor.visual_style, cursor.blinking)
    }

    fn render(frame: &Frame, previous: Option<&Frame>, sync: bool) -> Vec<u8> {
        let mut bytes = Vec::new();
        frame.draw(previous, &mut bytes, false, sync).unwrap();
        bytes
    }

    #[test]
    fn pane_colors_survive_no_color_in_a_fresh_process() {
        const CHILD: &str = "REX_TUI_COLOR_TEST_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "frame::tests::pane_colors_survive_no_color_in_a_fresh_process"])
                .env(CHILD, "1")
                .env("NO_COLOR", "1")
                .status()
                .unwrap();
            assert!(status.success());
            return;
        }
        crate::configure_terminal_colors();
        let mut frame = Frame::new(4, 1);
        frame.put_str(0, 0, "RED", Color::AnsiValue(1), Color::Reset, 0);
        frame.put_str(3, 0, "!", Color::Reset, Color::Reset, 0);
        assert_eq!(
            render(&frame, None, false),
            b"\x1b[?25l\x1b[1;1H\x1b[0m\x1b[38;5;1m\x1b[49mRED\x1b[0m\x1b[39m\x1b[49m!\x1b[0m"
        );
    }

    fn uri_at(term: &Terminal, x: u16, y: u32) -> String {
        let mut buf = [0; 64];
        let size = term.grid_ref(Point::Active(PointCoordinate { x, y })).unwrap().hyperlink_uri(&mut buf).unwrap();
        str::from_utf8(&buf[..size]).unwrap().into()
    }

    #[test]
    fn link_only_diffs_replace_and_clear_targets_without_spilling() {
        let first = "https://example.invalid/first";
        let second = "https://example.invalid/second";
        let linked = |uri: &str| Cell { hyperlink: Some(Hyperlink::new(uri.as_bytes()).unwrap()), ..Cell::default() };
        let mut initial = Frame::new(8, 2);
        initial.put_clipped(0, 0, 8, "A漢", &linked(first));
        initial.put_clipped(3, 0, 8, "B", &linked(second));
        initial.put_clipped(7, 0, 1, "C", &linked(first));
        initial.put_str(0, 1, "plain", Color::Reset, Color::Reset, 0);
        let mut host = terminal(8, 2);
        let mut bytes = Vec::new();
        initial.draw(None, &mut bytes, true, false).unwrap();
        let text = str::from_utf8(&bytes).unwrap();
        assert!(text.contains(&format!("\x1b]8;;{first}\x1b\\A漢\x1b]8;;\x1b\\\x1b]8;;{second}\x1b\\B\x1b]8;;\x1b\\")));
        assert!(text.contains("C\x1b]8;;\x1b\\\x1b[2;1Hplain"));
        host.vt_write(&bytes);
        for (x, y, want) in [(0, 0, first), (1, 0, first), (3, 0, second), (4, 0, ""), (7, 0, first), (0, 1, "")] {
            assert_eq!(uri_at(&host, x, y), want, "{x},{y}");
        }

        let mut changed = initial.clone();
        changed.put_clipped(1, 0, 2, "漢", &linked(second));
        changed.put_str(7, 0, "C", Color::Reset, Color::Reset, 0);
        bytes.clear();
        changed.draw(Some(&initial), &mut bytes, true, true).unwrap();
        assert!(bytes.starts_with(SYNC_BEGIN));
        assert!(bytes.ends_with(SYNC_END));
        host.vt_write(&bytes);
        for (x, want) in [(0, first), (1, second), (3, second), (4, ""), (7, "")] {
            assert_eq!(uri_at(&host, x, 0), want, "{x}");
        }

        bytes.clear();
        changed.draw(Some(&changed), &mut bytes, true, false).unwrap();
        assert!(!str::from_utf8(&bytes).unwrap().contains("\x1b]8;"));

        let mut fallback = terminal(8, 2);
        let bytes = render(&initial, None, false);
        assert!(!str::from_utf8(&bytes).unwrap().contains("\x1b]8;"));
        fallback.vt_write(&bytes);
        assert_eq!(uri_at(&fallback, 1, 0), "");
        // The grid comparison ignores link metadata.
        assert_eq!(screen(&host), screen(&fallback));
    }

    #[test]
    fn localized_updates_match_a_full_repaint() {
        let mut before = Frame::new(40, 5);
        let plain = Cell::default();
        let styled =
            Cell { fg: Color::AnsiValue(33), bg: Color::DarkMagenta, attrs: BOLD | UNDERLINE, ..plain.clone() };
        before.put_clipped(3, 0, 30, "left  漢字  right", &styled);
        before.put_clipped(37, 1, 3, "e\u{301}漢", &plain);
        before.put_clipped(20, 2, 5, "style", &plain);
        before.put_clipped(12, 3, 5, "old", &plain);
        before.cursor = Some(CursorState { x: 2, y: 0, style: SetCursorStyle::BlinkingBlock });

        let mut after = before.clone();
        after.put_clipped(9, 0, 4, "x漢 ", &styled);
        after.put_clipped(38, 1, 2, "  ", &plain);
        after.put_clipped(20, 2, 5, "style", &styled);
        after.put_clipped(12, 3, 5, "new", &plain);
        after.cursor = Some(CursorState { x: 12, y: 3, style: SetCursorStyle::SteadyBar });

        let full = render(&after, None, false);
        for sync in [false, true] {
            let mut actual = terminal(40, 5);
            let mut expected = terminal(40, 5);
            let initial = render(&before, None, false);
            actual.vt_write(&initial);
            expected.vt_write(&initial);
            let update = render(&after, Some(&before), sync);
            assert!(update.len() < full.len());
            actual.vt_write(&update);
            expected.vt_write(&full);
            assert_eq!(screen(&actual), screen(&expected));
            assert!(!actual.mode(Mode::SYNC_OUTPUT).unwrap());

            let mut hidden = after.clone();
            hidden.cursor = None;
            actual.vt_write(&render(&hidden, Some(&after), sync));
            expected.vt_write(&render(&hidden, None, false));
            assert_eq!(screen(&actual), screen(&expected));
        }
    }

    #[test]
    fn editing_unicode_prompt_text_matches_a_full_repaint() {
        for (before, after) in [("漢", "漢a"), ("e\u{301}", "e\u{301}a"), ("e", "e\u{301}")] {
            let prompt = |text| {
                let mut frame = Frame::new(40, 2);
                let end = frame.put_str(8, 1, text, Color::White, Color::Black, 0);
                frame.put_str(end + 2, 1, "enter to save", Color::Grey, Color::Black, 0);
                frame.cursor = Some(CursorState { x: end, y: 1, style: SetCursorStyle::SteadyBar });
                frame
            };
            let before = prompt(before);
            let after = prompt(after);
            let mut actual = terminal(40, 2);
            let mut expected = terminal(40, 2);
            let initial = render(&before, None, false);
            actual.vt_write(&initial);
            expected.vt_write(&initial);
            actual.vt_write(&render(&after, Some(&before), false));
            expected.vt_write(&render(&after, None, false));
            assert_eq!(screen(&actual), screen(&expected));
        }
    }

    #[test]
    fn a_resize_repaints_the_full_grid_and_large_frames_skip_the_hold() {
        let before = Frame::new(80, 40);
        let after = Frame::new(120, 40);
        let output = render(&after, Some(&before), true);
        assert!(output.len() > SYNC_MAX_BYTES);
        assert_eq!(output, render(&after, None, false));
    }

    struct FailingWrite {
        bytes: Vec<u8>,
        fail_write_after: Option<usize>,
        fail_flush: bool,
    }

    impl Write for FailingWrite {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if self.fail_write_after == Some(0) {
                self.fail_write_after = None;
                return Err(io::Error::other("failed frame write"));
            }
            let len = self.fail_write_after.map_or(bytes.len(), |n| n.min(bytes.len()));
            self.fail_write_after = self.fail_write_after.map(|n| n - len);
            self.bytes.extend_from_slice(&bytes[..len]);
            Ok(len)
        }

        fn flush(&mut self) -> io::Result<()> {
            if std::mem::take(&mut self.fail_flush) { Err(io::Error::other("failed frame flush")) } else { Ok(()) }
        }
    }

    #[test]
    fn a_failed_write_or_flush_releases_the_hold() {
        let frame = Frame::new(10, 4);
        for fail_write_after in [Some(SYNC_BEGIN.len() + 2), None] {
            let mut out = FailingWrite { bytes: Vec::new(), fail_write_after, fail_flush: fail_write_after.is_none() };
            assert!(frame.draw(None, &mut out, false, true).is_err());
            assert!(out.bytes.starts_with(SYNC_BEGIN));
            assert!(out.bytes.ends_with(SYNC_END));
            let mut host = terminal(10, 4);
            host.vt_write(&out.bytes);
            assert!(!host.mode(Mode::SYNC_OUTPUT).unwrap());
        }
    }

    #[test]
    fn a_partial_write_closes_a_possibly_open_link() {
        let mut frame = Frame::new(10, 2);
        let uri = b"https://example.invalid/";
        frame.set(0, 0, Cell { text: "A".into(), hyperlink: Hyperlink::new(uri), ..Cell::default() });
        for sync in [false, true] {
            let mut complete = Vec::new();
            frame.draw(None, &mut complete, true, sync).unwrap();
            let start = complete.windows(uri.len()).position(|b| b == uri).unwrap();
            // Fail both in the middle of the opening escape and just after the link takes effect.
            for n in [start + 2, start + uri.len() + 2] {
                let mut out = FailingWrite { bytes: Vec::new(), fail_write_after: Some(n), fail_flush: false };
                assert!(frame.draw(None, &mut out, true, sync).is_err());
                let mut host = terminal(10, 2);
                host.vt_write(&out.bytes);
                host.vt_write(b"\x1b[2;1H!");
                assert!(!host.mode(Mode::SYNC_OUTPUT).unwrap());
                assert_eq!(uri_at(&host, 0, 1), "");
                let grid = host.grid_ref(Point::Active(PointCoordinate { x: 0, y: 1 })).unwrap();
                let mut text = ['\0'];
                assert_eq!(grid.graphemes(&mut text).unwrap(), 1);
                assert_eq!(text, ['!']);
            }
        }
    }

    #[test]
    fn rich_styles_are_bounded_and_fallback_remains_readable() {
        let mut frame = Frame::new(3, 1);
        frame.set(
            0,
            0,
            Cell {
                text: "A".into(),
                attrs: UNDERLINE | OVERLINE,
                underline: Underline::Curly,
                underline_color: Color::Rgb { r: 1, g: 2, b: 3 },
                ..Cell::default()
            },
        );
        frame.set(
            1,
            0,
            Cell {
                text: "B".into(),
                attrs: UNDERLINE,
                underline: Underline::Double,
                underline_color: Color::AnsiValue(12),
                ..Cell::default()
            },
        );
        let mut rich = Vec::new();
        frame.draw(None, &mut rich, true, false).unwrap();
        let rich = String::from_utf8(rich).unwrap();
        assert!(rich.contains("\x1b[4:3m\x1b[58;2;1;2;3m\x1b[53mA"));
        assert!(rich.contains("\x1b[4:2m\x1b[58;5;12mB"));
        assert!(rich.contains("\x1b[0m"));
        let mut fallback = Vec::new();
        frame.draw(None, &mut fallback, false, false).unwrap();
        let fallback = String::from_utf8(fallback).unwrap();
        assert!(fallback.contains("\x1b[4mA"));
        assert!(!fallback.contains("\x1b[4:"));
        assert!(!fallback.contains("\x1b[58;"));
        assert!(!fallback.contains("\x1b[53m"));

        let mut changed = frame.clone();
        changed.set(0, 0, Cell { underline: Underline::Dashed, ..frame.get(0, 0).unwrap().clone() });
        let mut diff = Vec::new();
        changed.draw(Some(&frame), &mut diff, true, true).unwrap();
        assert!(diff.starts_with(SYNC_BEGIN));
        assert!(diff.ends_with(SYNC_END));
        assert!(String::from_utf8(diff).unwrap().contains("\x1b[4:5m"));
    }
}
