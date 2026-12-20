//! Draws a pane's terminal into the host terminal's frame.

use crossterm::{cursor::SetCursorStyle, style::Color};
use ghostty_vt::{
    Terminal,
    render::CursorVisualStyle,
    screen::CellWide,
    style::{PaletteIndex, RgbColor, StyleColor, Underline},
    terminal::{Point, PointCoordinate},
};
use rex_core::{
    copy_mode::CopyMode,
    pane::{Pane, cell_colors},
};

use crate::{
    frame::{self, Cell, CursorState, Frame},
    layout::{Border, Layer, Line, Placement, Rect},
    links::{Hyperlink, MAX_URL_BYTES},
    ui,
};

pub fn draw_window(
    f: &mut Frame,
    placement: &Placement,
    area: Rect,
    focused: Option<&str>,
    mut draw: impl FnMut(&str, Rect, &mut Frame),
) {
    let border = Cell { fg: Color::DarkGrey, ..Cell::default() };
    let multiple_panes = placement.panes().take(2).count() > 1;
    for (index, layer) in placement.layers.iter().enumerate() {
        if let Some(frame) = &layer.frame {
            ui::fill(f, frame.rect, border.bg);
            ui::draw_box(f, frame.rect, frame.host_heading.as_deref().unwrap_or(&frame.label), &border);
        }
        for b in &layer.borders {
            let (x, y, len, dx, dy, text) = match b.line {
                Line::Vertical { x, y, len } => (x, y, len, 0, 1, "│"),
                Line::Horizontal { x, y, len } => (x, y, len, 1, 0, "─"),
            };
            for i in 0..len {
                f.set(x + i * dx, y + i * dy, Cell { text: text.into(), ..border.clone() });
            }
        }
        for (id, rect) in &layer.panes {
            let content = match layer.pane_headings.get(id) {
                Some(heading) => {
                    let row = heading.row();
                    for x in row.x..row.x + row.w {
                        f.set(x, row.y, Cell { text: "─".into(), ..border.clone() });
                    }
                    ui::draw_border_label(f, row.x, row.y, row.w, &heading.text, &border);
                    heading.content
                }
                None => *rect,
            };
            draw(id, content, f);
        }
        if multiple_panes && let Some((_, rect)) = layer.panes.iter().find(|(id, _)| Some(id.as_str()) == focused) {
            ui::highlight_edges(f, *rect, area, Color::Cyan);
            mark_focused_gutter(f, *rect, area, &layer.borders, &placement.layers[index + 1..]);
        }
    }
}

/// Put a non-color cue on one real separator without touching terminal cells.
fn mark_focused_gutter(f: &mut Frame, pane: Rect, area: Rect, borders: &[Border], above: &[Layer]) {
    let right = area.x.saturating_add(area.w).min(f.cols);
    let bottom = area.y.saturating_add(area.h).min(f.rows);
    let mut best: Option<(u16, u16, u16, &str)> = None;
    for border in borders {
        let (fixed, start, end, vertical, divider, arrow) = match border.line {
            Line::Vertical { x, y, len } if (area.x..right).contains(&x) => {
                let arrow = if x.checked_add(1) == Some(pane.x) {
                    "→"
                } else if x == pane.x.saturating_add(pane.w) {
                    "←"
                } else {
                    continue;
                };
                let start = y.max(pane.y).max(area.y);
                let end = y.saturating_add(len).min(pane.y.saturating_add(pane.h)).min(bottom);
                (x, start, end, true, "│", arrow)
            }
            Line::Horizontal { x, y, len } if (area.y..bottom).contains(&y) => {
                let arrow = if y.checked_add(1) == Some(pane.y) {
                    "↓"
                } else if y == pane.y.saturating_add(pane.h) {
                    "↑"
                } else {
                    continue;
                };
                let start = x.max(pane.x).max(area.x);
                let end = x.saturating_add(len).min(pane.x.saturating_add(pane.w)).min(right);
                (y, start, end, false, "─", arrow)
            }
            _ => continue,
        };
        let point = |pos| if vertical { (fixed, pos) } else { (pos, fixed) };
        let mut length = 0;
        for pos in start..end {
            let (x, y) = point(pos);
            // A higher float covers the entire frame rect, not just its terminal cells.
            if above.iter().any(|layer| layer.frame.as_ref().is_some_and(|frame| frame.rect.contains(x, y)))
                || f.get(x, y).is_none_or(|cell| cell.text != divider)
            {
                length = 0;
                continue;
            }
            length += 1;
            if best.as_ref().is_none_or(|(n, ..)| length > *n) {
                let (x, y) = point(pos - (length - 1) / 2);
                best = Some((length, x, y, arrow));
            }
        }
    }
    if let Some((_, x, y, arrow)) = best
        && let Some(mut cell) = f.get(x, y).cloned()
    {
        cell.text = arrow.into();
        f.set(x, y, cell);
    }
}

/// Draws the terminal's viewport into `area`. Returns the host cursor
/// position when the terminal shows one inside the area.
pub fn draw_pane(pane: &mut Pane, f: &mut Frame, area: Rect, forward_links: bool) -> Option<CursorState> {
    pane.with_render(|term, render, rows, cells| {
        let snap = render.update(term).ok()?;
        let mut row_iter = rows.update(&snap).ok()?;
        let mut links = LinkLookup { bytes: [0; MAX_URL_BYTES], last_uri: Vec::new(), last_link: None };
        let mut y = 0u16;
        while let Some(row) = row_iter.next() {
            if y >= area.h {
                break;
            }
            let mut x = 0u16;
            let selected = row.selection().ok().flatten().map(|s| s.start_x..=s.end_x);
            let Ok(mut cell_iter) = cells.update(row) else { break };
            while let Some(c) = cell_iter.next() {
                if x >= area.w {
                    break;
                }
                let raw = c.raw_cell().ok();
                let wide = raw.and_then(|r| r.wide().ok()).unwrap_or(CellWide::Narrow);
                let mut cell = match wide {
                    CellWide::SpacerTail => Cell { text: String::new(), ..Cell::default() },
                    // A wide character can't start in the last column, so the
                    // emulator leaves a spacer there and wraps it.
                    CellWide::SpacerHead => Cell::default(),
                    // A wide character cut off by the pane edge would spill over.
                    CellWide::Wide if x + 1 >= area.w => Cell::default(),
                    _ => {
                        let mut cell = styled_cell(c);
                        if forward_links && raw.is_some_and(|r| r.has_hyperlink().unwrap_or(false)) {
                            cell.hyperlink = links.at(term, x, y);
                        }
                        cell
                    }
                };
                if selected.as_ref().is_some_and(|r| r.contains(&x)) {
                    cell.attrs ^= frame::INVERSE;
                }
                f.set(area.x + x, area.y + y, cell);
                x += 1;
            }
            y += 1;
        }
        let cursor = snap.cursor().ok()?;
        let vp = cursor.viewport.filter(|_| cursor.visible)?;
        if vp.x >= area.w || vp.y >= area.h {
            return None;
        }
        let style = match (cursor.visual_style, cursor.blinking) {
            (CursorVisualStyle::Bar, true) => SetCursorStyle::BlinkingBar,
            (CursorVisualStyle::Bar, false) => SetCursorStyle::SteadyBar,
            (CursorVisualStyle::Underline, true) => SetCursorStyle::BlinkingUnderScore,
            (CursorVisualStyle::Underline, false) => SetCursorStyle::SteadyUnderScore,
            (_, true) => SetCursorStyle::BlinkingBlock,
            (_, false) => SetCursorStyle::SteadyBlock,
        };
        Some(CursorState { x: area.x + vp.x, y: area.y + vp.y, style })
    })
    .flatten()
}

struct LinkLookup {
    bytes: [u8; MAX_URL_BYTES],
    last_uri: Vec<u8>,
    last_link: Option<Hyperlink>,
}

impl LinkLookup {
    fn at(&mut self, term: &Terminal, x: u16, y: u16) -> Option<Hyperlink> {
        let cell = term.grid_ref(Point::Viewport(PointCoordinate { x, y: u32::from(y) })).ok()?;
        // An oversized target is just text. Never allocate based on the URI length reported by a pane.
        let len = cell.hyperlink_uri(&mut self.bytes).ok()?;
        let uri = self.bytes.get(..len)?;
        // A whole label usually shares the same target.
        if self.last_uri != uri {
            self.last_uri.clear();
            self.last_uri.extend_from_slice(uri);
            self.last_link = Hyperlink::new(uri);
        }
        self.last_link.clone()
    }
}

pub fn draw_copy_mode(pane: &Pane, copy: &CopyMode, f: &mut Frame, area: Rect) {
    for hit in copy.hits().unwrap_or_default() {
        if hit.row < area.h {
            let bg = if hit.selected { Color::Cyan } else { Color::Yellow };
            paint_span(f, area, hit.row, hit.from, hit.to, bg);
        }
    }
    if let Some((x, y)) = copy.in_view(pane)
        && x < area.w
        && y < area.h
    {
        // A software cursor covers both cells, unlike the host cursor.
        paint_span(f, area, y, x, x, Color::Magenta);
    }
}

fn paint_span(f: &mut Frame, area: Rect, y: u16, from: u16, to: u16, bg: Color) {
    if from >= area.w {
        return;
    }
    let start = f.get(area.x + from, area.y + y);
    let from = if start.is_some_and(|c| c.text.is_empty()) { from.saturating_sub(1) } else { from };
    let tail = to.saturating_add(1);
    let to =
        if tail < area.w && f.get(area.x + tail, area.y + y).is_some_and(|c| c.text.is_empty()) { tail } else { to };
    for x in from..=to.min(area.w.saturating_sub(1)) {
        if let Some(mut cell) = f.get(area.x + x, area.y + y).cloned() {
            cell.fg = Color::Black;
            cell.bg = bg;
            cell.attrs &= !(frame::INVERSE | frame::INVISIBLE | frame::FAINT | frame::BLINK);
            f.set(area.x + x, area.y + y, cell);
        }
    }
}

fn styled_cell(c: &ghostty_vt::render::CellIteration<'_>) -> Cell {
    let mut text = String::new();
    let _ = c.graphemes_utf8(&mut text);
    if text.is_empty() {
        text.push(' ');
    }
    let style = c.style().ok();
    let (fg, bg) = cell_colors(c);
    let mut attrs = 0;
    if let Some(s) = &style {
        for (on, bit) in [
            (s.bold, frame::BOLD),
            (s.italic, frame::ITALIC),
            (s.faint, frame::FAINT),
            (s.inverse, frame::INVERSE),
            (s.strikethrough, frame::STRIKE),
            (s.blink, frame::BLINK),
            (s.invisible, frame::INVISIBLE),
            (s.overline, frame::OVERLINE),
            (s.underline != Underline::None, frame::UNDERLINE),
        ] {
            if on {
                attrs |= bit;
            }
        }
    }
    // Default and palette colors go to the host terminal unresolved, so they
    // show in its own theme. The server holds the same colors, since this
    // client sends it the host's theme.
    Cell {
        text,
        fg: host_color(fg),
        bg: host_color(bg),
        attrs,
        underline: style.map_or(Underline::None, |s| s.underline),
        underline_color: style.map_or(Color::Reset, |s| host_color(s.underline_color)),
        hyperlink: None,
    }
}

fn host_color(c: StyleColor) -> Color {
    match c {
        StyleColor::None => Color::Reset,
        StyleColor::Palette(PaletteIndex(i)) => Color::AnsiValue(i),
        StyleColor::Rgb(RgbColor { r, g, b }) => Color::Rgb { r, g, b },
    }
}

#[cfg(test)]
mod tests {
    use ghostty_vt::{Terminal, terminal::Options};
    use serde_json::{Value, json};

    use super::*;
    use crate::layout::place_window;

    fn float_window(bounds: [f64; 4], label: &str) -> Value {
        json!({"layers": [
            {"kind": "tiled", "layout": {"split": {"direction": "horizontal",
                "before": {"block_id": "left"}, "after": {"block_id": "right"}}}},
            {"kind": "floating", "bounds": bounds, "layout": {"block_id": "float"},
                "blocks": [{"block_id": "float", "label": label}]}
        ]})
    }

    fn over_two_panes(bounds: [f64; 4], outer: Rect) -> Frame {
        let area = Rect { x: 0, y: 0, w: 80, h: 23 };
        let mut f = Frame::new(80, 24);
        let placement = place_window(&float_window(bounds, "Float"), area);
        draw_window(&mut f, &placement, area, Some("left"), |id, r, f| {
            if id == "float" {
                assert_eq!(r, Rect { x: outer.x + 1, y: outer.y + 1, w: outer.w - 2, h: outer.h - 2 });
                f.set(r.x, r.y, Cell { text: "F".into(), ..Cell::default() });
            } else {
                for y in r.y..r.y + r.h {
                    for x in r.x..r.x + r.w {
                        f.set(
                            x,
                            y,
                            Cell { text: id[..1].into(), bg: Color::Red, attrs: frame::BOLD, ..Cell::default() },
                        );
                    }
                }
                if id == "left" {
                    f.cursor = Some(CursorState { x: outer.x, y: outer.y, style: SetCursorStyle::SteadyBlock });
                }
            }
        });
        let top = format!("╭ Float {}╮", "─".repeat(usize::from(outer.w - 9)));
        let bottom = format!("╰{}╯", "─".repeat(usize::from(outer.w - 2)));
        for y in outer.y..outer.y + outer.h {
            for x in outer.x..outer.x + outer.w {
                let ch = if y == outer.y {
                    top.chars().nth(usize::from(x - outer.x)).unwrap()
                } else if y == outer.y + outer.h - 1 {
                    bottom.chars().nth(usize::from(x - outer.x)).unwrap()
                } else if x == outer.x || x == outer.x + outer.w - 1 {
                    '│'
                } else if (x, y) == (outer.x + 1, outer.y + 1) {
                    'F'
                } else {
                    ' '
                };
                let c = f.get(x, y).unwrap();
                assert_eq!((c.text.as_str(), c.bg, c.attrs), (ch.to_string().as_str(), Color::Reset, 0), "{x},{y}");
            }
        }
        assert_eq!(f.cursor, None);
        assert!(placement.content_at(outer.x, outer.y).is_none());
        assert!(placement.border_at(40, outer.y).is_none());
        assert_eq!(placement.content_at(outer.x + 1, outer.y + 1).unwrap().0, "float");
        f
    }

    fn hidden_cursor_focus_frame(window: &Value, area: Rect, focused: &str) -> Frame {
        let mut f = Frame::new(area.x + area.w, area.y + area.h);
        draw_window(&mut f, &place_window(window, area), area, Some(focused), |id, pane, f| {
            let mut term = Terminal::new(Options { cols: pane.w, rows: pane.h, max_scrollback: 0 }).unwrap();
            term.vt_write(format!("{id}\x1b[?25l").as_bytes());
            let mut terminal_pane = Pane::for_terminal(term).unwrap();
            assert!(draw_pane(&mut terminal_pane, f, pane, false).is_none());
        });
        f
    }

    #[test]
    fn hidden_cursor_split_marks_the_same_gutter_toward_the_focused_pane() {
        let area = Rect { x: 2, y: 3, w: 9, h: 7 };
        for (direction, arrows) in [("horizontal", ["←", "→"]), ("vertical", ["↑", "↓"])] {
            let window = json!({"layers":[{"kind":"tiled","layout":{"split":{
                "direction":direction,"before":{"block_id":"A"},"after":{"block_id":"B"}
            }}}]});
            let placement = place_window(&window, area);
            let left = hidden_cursor_focus_frame(&window, area, "A");
            let right = hidden_cursor_focus_frame(&window, area, "B");
            let (mut changed, mut corners) = (Vec::new(), Vec::new());
            for y in area.y..area.y + area.h {
                for x in area.x..area.x + area.w {
                    let before = left.get(x, y).unwrap();
                    let after = right.get(x, y).unwrap();
                    if before.text != after.text {
                        assert!(placement.border_at(x, y).is_some());
                        assert!(placement.content_at(x, y).is_none());
                        assert_eq!((before.fg, after.fg), (Color::Cyan, Color::Cyan));
                        changed.push([before.text.as_str(), after.text.as_str()]);
                    }
                    if before.text == "A" || before.text == "B" {
                        assert_eq!(after.text, before.text);
                        corners.push(before.text.as_str());
                    }
                }
            }
            assert_eq!(changed, [arrows]);
            assert_eq!(corners, ["A", "B"]);
        }
    }

    #[test]
    fn nested_focus_mark_stays_on_the_gutter_segment_beside_the_focused_leaf() {
        let area = Rect { x: 0, y: 0, w: 9, h: 21 };
        let window = json!({"layers":[{"kind":"tiled","layout":{"split":{
            "direction":"horizontal",
            "before":{"split":{"direction":"vertical","before":{"block_id":"A"},"after":{"block_id":"B"}}},
            "after":{"block_id":"C"}
        }}}]});
        let frame = hidden_cursor_focus_frame(&window, area, "B");
        let placement = place_window(&window, area);
        let pane = placement.panes().find(|(id, _)| id == "B").unwrap().1;
        let x = pane.x + pane.w;
        let y = pane.y + pane.h / 2;
        assert_eq!(frame.get(x, y).unwrap().text, "←");
        assert_eq!(frame.get(x, pane.y - 1).unwrap().text, "│");
        assert_eq!(focus_marks(&frame), [(x, y)]);
    }

    #[test]
    fn full_window_float_frame_covers_tiled_panes() {
        over_two_panes([0.0, 0.0, 1.0, 1.0], Rect { x: 0, y: 0, w: 80, h: 23 });
    }

    #[test]
    fn full_height_float_keeps_its_wall_unmarked_when_it_hides_the_divider() {
        let f = over_two_panes([0.5, 0.0, 0.4, 1.0], Rect { x: 40, y: 0, w: 32, h: 23 });
        let wall = f.get(40, 11).unwrap();
        assert_eq!((wall.text.as_str(), wall.fg), ("│", Color::DarkGrey));
        assert!(focus_marks(&f).is_empty());
    }

    fn focus_marks(f: &Frame) -> Vec<(u16, u16)> {
        (0..f.rows)
            .flat_map(|y| (0..f.cols).map(move |x| (x, y)))
            .filter(|&(x, y)| matches!(f.get(x, y).unwrap().text.as_str(), "←" | "→" | "↑" | "↓"))
            .collect()
    }

    #[test]
    fn eighty_percent_float_frame_covers_two_panes_and_their_divider() {
        let f = over_two_panes([0.1, 0.1, 0.8, 0.8], Rect { x: 8, y: 2, w: 64, h: 18 });
        assert_eq!(f.get(7, 2).unwrap().text, "l");
        assert_eq!(f.get(72, 2).unwrap().text, "r");
        assert_eq!(f.get(40, 1).unwrap().text, "│");
        assert_eq!(f.get(40, 11).unwrap().text, " ");
        assert_eq!(f.get(40, 20).unwrap().text, "│");
        assert_eq!(f.get(40, 21).unwrap().text, "←");
        assert_eq!(f.get(40, 21).unwrap().fg, Color::Cyan);
        assert_eq!(focus_marks(&f), [(40, 21)]);
    }

    #[test]
    fn tiny_float_keeps_a_frame_and_only_whole_title_graphemes() {
        for (w, h, top) in [(1, 1, "│"), (2, 2, "╭╮"), (4, 1, "╶漢╴"), (5, 2, "╭漢e\u{301}╮")] {
            let area = Rect { x: 0, y: 0, w, h };
            let placement = place_window(&float_window([0.0, 0.0, 1.0, 1.0], "漢e\u{301}Z"), area);
            let mut f = Frame::new(w, h);
            draw_window(&mut f, &placement, area, None, |id, r, f| {
                assert_ne!(id, "float");
                f.set(r.x, r.y, Cell { text: "X".into(), ..Cell::default() });
            });
            let row: String = (0..w).map(|x| f.get(x, 0).unwrap().text.as_str()).collect();
            assert_eq!(row, top);
        }
    }

    #[test]
    fn float_discards_wide_glyphs_partially_covered_by_the_frame() {
        let area = Rect { x: 0, y: 0, w: 80, h: 23 };
        let placement = place_window(&float_window([0.1, 0.1, 0.8, 0.8], "Float"), area);
        let mut f = Frame::new(80, 24);
        draw_window(&mut f, &placement, area, None, |id, _, f| {
            let x = match id {
                "left" => 7,
                "right" => 71,
                _ => return,
            };
            let hyperlink = Hyperlink::new(b"https://example.invalid/");
            assert!(hyperlink.is_some());
            f.put_clipped(x, 3, 2, "漢", &Cell { hyperlink, ..Cell::default() });
        });
        assert_eq!(f.get(7, 3).unwrap().text, " ");
        assert_eq!(f.get(8, 3).unwrap().text, "│");
        assert_eq!(f.get(71, 3).unwrap().text, "│");
        assert_eq!(f.get(72, 3).unwrap().text, " ");
        for x in 7..=72 {
            assert!(f.get(x, 3).unwrap().hyperlink.is_none(), "{x}");
        }
    }

    fn pane() -> Pane {
        let mut t = Terminal::new(Options { cols: 12, rows: 3, max_scrollback: 1000 }).unwrap();
        t.vt_write("a漢 needle\r\nnext needle".as_bytes());
        Pane::for_terminal(t).unwrap()
    }

    #[test]
    fn pane_preserves_underline_variants_colors_and_overline() {
        let mut t = Terminal::new(Options { cols: 12, rows: 2, max_scrollback: 0 }).unwrap();
        t.vt_write(b"\x1b[4:3;58;2;1;2;3;53mA\x1b[0mB");
        let mut pane = Pane::for_terminal(t).unwrap();
        let mut frame = Frame::new(12, 2);
        draw_pane(&mut pane, &mut frame, Rect { x: 0, y: 0, w: 12, h: 2 }, false);
        let styled = frame.get(0, 0).unwrap();
        assert_eq!(styled.underline, Underline::Curly);
        assert_eq!(styled.underline_color, Color::Rgb { r: 1, g: 2, b: 3 });
        assert_ne!(styled.attrs & frame::OVERLINE, 0);
        assert_eq!(frame.get(1, 0).unwrap().underline, Underline::None);
    }

    #[test]
    fn pane_uses_only_valid_targets_on_visible_glyphs() {
        let mut t = Terminal::new(Options { cols: 12, rows: 3, max_scrollback: 1000 }).unwrap();
        t.vt_write("\x1b]8;id=untrusted;HTTPS://EXAMPLE.INVALID/a%20b\x07a漢\x1b]8;;\x07!\r\n".as_bytes());
        t.vt_write(b"\x1b]8;;file:///fixture\x07file\x1b]8;;\x07\r\n");
        let oversized = format!("\x1b]8;;https://example.invalid/{}\x07big\x1b]8;;\x07", "a".repeat(MAX_URL_BYTES));
        t.vt_write(oversized.as_bytes());
        let mut pane = Pane::for_terminal(t).unwrap();

        let area = Rect { x: 2, y: 1, w: 5, h: 3 };
        let mut frame = Frame::new(10, 5);
        draw_pane(&mut pane, &mut frame, area, true);
        for x in [2, 3] {
            let link = frame.get(x, 1).unwrap().hyperlink.as_ref().unwrap();
            assert_eq!(link.as_str(), "https://example.invalid/a%20b");
        }
        assert_eq!(frame.get(3, 1).unwrap().text, "漢");
        assert!(frame.get(4, 1).unwrap().text.is_empty());
        assert_eq!(frame.get(5, 1).unwrap().text, "!");
        for (x, y) in [(4, 1), (5, 1), (2, 2), (2, 3)] {
            assert!(frame.get(x, y).unwrap().hyperlink.is_none());
        }
        assert_eq!(frame.get(2, 2).unwrap().text, "f");
        assert_eq!(frame.get(2, 3).unwrap().text, "b");

        let mut clipped = Frame::new(10, 5);
        draw_pane(&mut pane, &mut clipped, Rect { w: 2, ..area }, true);
        assert_eq!(clipped.get(3, 1).unwrap(), &Cell::default());
        let mut fallback = Frame::new(10, 5);
        draw_pane(&mut pane, &mut fallback, area, false);
        assert_eq!(fallback.get(3, 1).unwrap().text, "漢");
        assert!(fallback.get(3, 1).unwrap().hyperlink.is_none());
    }

    #[test]
    fn image_pane_draws_text_from_the_snapshot_and_stream() {
        let mut server = Terminal::new(Options { cols: 20, rows: 3, max_scrollback: 0 }).unwrap();
        server.resize(20, 3, 8, 16).unwrap();
        // Use inline RGBA to put a real image in the snapshot without a PNG decoder.
        server.vt_write(b"\x1b]2;Image pane\x07\x1b_Ga=T,i=1,f=32,s=1,v=1,C=1,q=2;/wAA/w==\x1b\\snapshot text");
        let snapshot = ghostty_vt::snapshot::encode(&server).unwrap();
        let mut decoder = ghostty_vt::snapshot::Decoder::from_slice(&snapshot);
        decoder.ready().unwrap();
        assert!(
            std::iter::from_fn(|| decoder.next_page().unwrap())
                .any(|record| matches!(record, ghostty_vt::snapshot::Progress::Image { .. }))
        );
        let mut pane = Pane::new(1).unwrap();
        for chunk in snapshot.chunks(127) {
            pane.feed(chunk);
        }
        assert!(pane.ready(), "{:?}", pane.error);
        assert_eq!(pane.title().as_deref(), Some("Image pane"));
        pane.feed(b"\r\nlive text");
        let mut frame = Frame::new(20, 3);
        draw_pane(&mut pane, &mut frame, Rect { x: 0, y: 0, w: 20, h: 3 }, false);
        let row = |y| (0..20).map(|x| frame.get(x, y).unwrap().text.as_str()).collect::<String>();
        assert_eq!(row(0).trim_end(), "snapshot text");
        assert_eq!(row(1).trim_end(), "live text");
    }

    fn draw(p: &mut Pane, c: &mut CopyMode, area: Rect) -> Frame {
        let mut f = Frame::new(20, 6);
        draw_pane(p, &mut f, area, false);
        c.refresh(p);
        draw_copy_mode(p, c, &mut f, area);
        f
    }

    fn key(c: &mut CopyMode, p: &mut Pane, key: &str) {
        c.key_typed(key, false, None, p);
    }

    #[test]
    fn software_cursor_covers_both_cells_of_a_wide_character_even_when_selected() {
        let mut p = pane();
        let mut c = CopyMode::new("b", &p).unwrap();
        for k in ["g", "0", "l", "v"] {
            key(&mut c, &mut p, k);
        }
        let area = Rect { x: 2, y: 1, w: 12, h: 3 };
        let f = draw(&mut p, &mut c, area);
        assert_eq!(f.get(3, 1).unwrap().text, "漢");
        assert!(f.get(4, 1).unwrap().text.is_empty());
        for x in [3, 4] {
            let cell = f.get(x, 1).unwrap();
            assert_eq!(cell.bg, Color::Magenta);
            assert_eq!(cell.attrs & frame::INVERSE, 0);
        }
        assert_eq!(f.get(5, 1).unwrap().bg, Color::Reset);
        assert_eq!(f.get(1, 1).unwrap(), &Cell::default());

        // A row scroll can keep the column while moving it onto a spacer tail.
        c.col = 2;
        let f = draw(&mut p, &mut c, area);
        assert_eq!(f.get(3, 1).unwrap().bg, Color::Magenta);
        assert_eq!(f.get(4, 1).unwrap().bg, Color::Magenta);
    }

    #[test]
    fn selection_and_search_hits_draw_in_pane_coordinates_and_clip_at_edges() {
        let mut p = pane();
        let mut c = CopyMode::new("b", &p).unwrap();
        for k in ["g", "0", "v", "l", "l", "/", "n", "e", "e", "d", "l", "e"] {
            key(&mut c, &mut p, k);
        }
        let area = Rect { x: 2, y: 1, w: 8, h: 2 };
        let f = draw(&mut p, &mut c, area);
        assert_ne!(f.get(3, 1).unwrap().attrs & frame::INVERSE, 0);
        assert_eq!(f.get(6, 1).unwrap().bg, Color::Yellow);
        assert_eq!(f.get(9, 1).unwrap().bg, Color::Yellow);
        assert_eq!(f.get(10, 1).unwrap(), &Cell::default());
        assert_eq!(f.get(7, 2).unwrap().bg, Color::Yellow);
        key(&mut c, &mut p, "enter");
        let f = draw(&mut p, &mut c, area);
        assert_eq!(f.get(6, 1).unwrap().bg, Color::Magenta);
        assert_eq!(f.get(7, 1).unwrap().bg, Color::Cyan);
    }

    #[test]
    fn copy_mode_paints_inside_the_float_without_changing_the_frame() {
        let mut p = pane();
        let mut c = CopyMode::new("float", &p).unwrap();
        for k in ["g", "0", "/", "n", "e", "e", "d", "l", "e", "enter"] {
            key(&mut c, &mut p, k);
        }
        let area = Rect { x: 0, y: 0, w: 14, h: 5 };
        let placement = place_window(&float_window([0.0, 0.0, 1.0, 1.0], "Float"), area);
        let mut f = Frame::new(area.w, area.h);
        draw_window(&mut f, &placement, area, Some("float"), |id, r, f| {
            if id == "float" {
                draw_pane(&mut p, f, r, false);
                c.refresh(&p);
                draw_copy_mode(&p, &c, f, r);
            }
        });
        assert_eq!(f.get(2, 0).unwrap().text, "F");
        assert_eq!(f.get(5, 1).unwrap().bg, Color::Magenta);
        assert_eq!(f.get(6, 1).unwrap().bg, Color::Cyan);
        assert_eq!((f.get(13, 1).unwrap().text.as_str(), f.get(13, 1).unwrap().bg), ("│", Color::Reset));
    }
}
