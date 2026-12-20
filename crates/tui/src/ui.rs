//! Pieces of the client's own interface drawn over the panes.

use crossterm::style::Color;
use unicode_width::UnicodeWidthStr as _;

use crate::{
    frame::{Cell, Frame},
    layout::Rect,
};

pub use rex_core::session::has_default_label;

/// Cuts `s` to at most `max` characters, marking the cut.
pub fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_owned();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

pub fn placeholder(f: &mut Frame, r: Rect, title: &str, text: &str) {
    centered(f, r, title, &[text]);
}

/// Paints an unavailable pane's heading and each detail on its own line.
pub fn unavailable(f: &mut Frame, r: Rect, title: &str, details: &[String]) {
    let mut paragraphs = vec![rex_core::availability::HEADING];
    paragraphs.extend(details.iter().map(String::as_str));
    centered(f, r, title, &paragraphs);
}

fn centered(f: &mut Frame, r: Rect, title: &str, paragraphs: &[&str]) {
    let width = usize::from(r.w.saturating_sub(4).max(1));
    let lines: Vec<String> = paragraphs
        .iter()
        .flat_map(|text| {
            let chars: Vec<char> = text.chars().collect();
            chars.chunks(width).map(|c| c.iter().collect()).collect::<Vec<_>>()
        })
        .collect();
    let height = lines.len() as u16;
    let y = r.y + r.h.saturating_sub(height) / 2;
    let style = Cell { fg: Color::DarkGrey, ..Cell::default() };
    f.put_clipped(r.x, r.y, r.w, &truncate(title, r.w as usize), &style);
    for (i, line) in lines.iter().enumerate().take(usize::from(r.h.saturating_sub(1))) {
        let x = r.x + r.w.saturating_sub(line.chars().count() as u16) / 2;
        f.put_clipped(x, (y + i as u16).min(r.y + r.h - 1), r.x + r.w - x, line, &style);
    }
}

pub fn fill(f: &mut Frame, r: Rect, bg: Color) {
    if r.w == 0 || r.h == 0 {
        return;
    }
    if f.cursor.is_some_and(|c| r.contains(c.x, c.y)) {
        f.cursor = None;
    }
    let blank = Cell { bg, ..Cell::default() };
    for y in r.y..r.y + r.h {
        // A glyph crossing the edge can't be drawn halfway through an overlay.
        let mut left = r.x;
        while left > 0 && f.get(left, y).is_some_and(|c| c.text.is_empty()) {
            left -= 1;
        }
        for x in left..r.x {
            let bg = f.get(x, y).unwrap().bg;
            f.set(x, y, Cell { bg, ..Cell::default() });
        }
        let mut right = r.x + r.w;
        while let Some(c) = f.get(right, y).filter(|c| c.text.is_empty()) {
            f.set(right, y, Cell { bg: c.bg, ..Cell::default() });
            right += 1;
        }
        for x in r.x..r.x + r.w {
            f.set(x, y, blank.clone());
        }
    }
}

pub(crate) fn picker_box(f: &mut Frame, r: Rect, title: &str) -> Color {
    let bg = Color::Rgb { r: 0x20, g: 0x20, b: 0x28 };
    let border = Cell { fg: Color::Cyan, bg, attrs: crate::frame::BOLD, ..Cell::default() };
    fill(f, r, bg);
    draw_box(f, r, title, &border);
    bg
}

pub fn draw_box(f: &mut Frame, r: Rect, label: &str, style: &Cell) {
    if r.w == 0 || r.h == 0 {
        return;
    }
    let put = |f: &mut Frame, x, y, s: &str| f.set(x, y, Cell { text: s.into(), ..style.clone() });
    let (x1, y1) = (r.x + r.w - 1, r.y + r.h - 1);
    if r.w == 1 {
        for y in r.y..=y1 {
            put(f, r.x, y, "│");
        }
        return;
    }
    for x in r.x + 1..x1 {
        put(f, x, r.y, "─");
    }
    put(f, r.x, r.y, if r.h == 1 { "╶" } else { "╭" });
    put(f, x1, r.y, if r.h == 1 { "╴" } else { "╮" });
    draw_border_label(f, r.x + 1, r.y, r.w - 2, label, style);
    if r.h == 1 {
        return;
    }
    for x in r.x + 1..x1 {
        put(f, x, y1, "─");
    }
    for y in r.y + 1..y1 {
        put(f, r.x, y, "│");
        put(f, x1, y, "│");
    }
    put(f, r.x, y1, "╰");
    put(f, x1, y1, "╯");
}

pub fn draw_border_label(f: &mut Frame, x: u16, y: u16, width: u16, label: &str, style: &Cell) {
    if !label.is_empty() {
        if label.width() + 2 <= usize::from(width) {
            f.put_clipped(x, y, width, &format!(" {label} "), style);
        } else {
            f.put_clipped(x, y, width, label, style);
        }
    }
}

/// Recolors the border cells next to `r` that a split drew.
pub fn highlight_edges(f: &mut Frame, r: Rect, area: Rect, accent: Color) {
    let mut paint = |x: u16, y: u16| {
        if let Some(mut c) = f.get(x, y).cloned()
            && (c.text == "│" || c.text == "─")
        {
            c.fg = accent;
            f.set(x, y, c);
        }
    };
    if r.x > area.x {
        for y in r.y..r.y + r.h {
            paint(r.x - 1, y);
        }
    }
    if r.x + r.w < area.x + area.w {
        for y in r.y..r.y + r.h {
            paint(r.x + r.w, y);
        }
    }
    if r.y > area.y {
        for x in r.x..r.x + r.w {
            paint(x, r.y - 1);
        }
    }
    if r.y + r.h < area.y + area.h {
        for x in r.x..r.x + r.w {
            paint(x, r.y + r.h);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn default_window_label_is_recognised() {
        let id = "window:01a1ff83-cdef-76c0-81de-0ce33e99b756";
        assert!(has_default_label(&json!({"window_id": id, "label": "Window 3e99b756"})));
        assert!(has_default_label(&json!({"window_id": id, "label": ""})));
        assert!(!has_default_label(&json!({"window_id": id, "label": "logs"})));
    }

    #[test]
    fn truncate_marks_the_cut() {
        assert_eq!(truncate("short", 10), "short");
        assert_eq!(truncate("a long title", 6), "a lon…");
    }
}
