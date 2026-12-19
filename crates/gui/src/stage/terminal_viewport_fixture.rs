//! The lab may publish only these compiled-in rows, after the painted mirror agrees.

#[cfg(feature = "terminal-a11y-viewport-lab")]
use std::{fs::File, io::Read, path::PathBuf, sync::OnceLock};

#[cfg(feature = "terminal-a11y-viewport-lab")]
use gpui_kit::prelude::*;
use gpui_kit::*;

#[cfg(feature = "terminal-a11y-viewport-lab")]
use super::{StageHits, text_origin};
use crate::term::{Frame, RowPaint};
#[cfg(feature = "terminal-a11y-viewport-lab")]
use crate::workspace::Workspace;

const PRIMARY: &[&str] = &["Viewport fixture", "", "A 界 e\u{301} Z"];
const UPDATED: &[&str] = &["Viewport updated", "", "A 界 e\u{301} Z"];
const ALTERNATE: &[&str] = &["Alternate fixture"];

#[cfg(feature = "terminal-a11y-viewport-lab")]
fn fixture_block() -> Option<&'static str> {
    static BLOCK: OnceLock<Option<String>> = OnceLock::new();
    BLOCK
        .get_or_init(|| {
            if std::env::var_os("REX_TERMINAL_A11Y_VIEWPORT_LAB")?.as_encoded_bytes() != b"1" {
                return None;
            }
            let path = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?);
            let mut id = String::new();
            File::open(path.join("terminal-a11y-viewport.block")).ok()?.take(128).read_to_string(&mut id).ok()?;
            let id = id.strip_suffix('\n')?;
            let body = id.strip_prefix("block:")?;
            (!body.is_empty() && body.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')).then(|| id.to_owned())
        })
        .as_deref()
}

#[cfg(feature = "terminal-a11y-viewport-lab")]
pub(super) fn prepaint(ws: &Workspace, hits: &StageHits, window: &mut Window, cx: &mut App) -> Option<AnyElement> {
    let block = fixture_block()?;
    if !window.is_a11y_active()
        || !window.is_visible()
        || !window.is_window_active()
        || !ws.surface.focus.is_focused(window)
        || window.has_active_prompt()
        || ws.drag_obscured_by_overlay()
        || ws.surface.find.is_some()
        || ws.surface.copy.is_some()
        || ws.surface.drag.is_some()
        || cx.has_active_drag()
        || ws.font_moving
        || hits.layout_moving
        || !ws.surface.tab_fade.settled()
        || !ws.surface.placement.floats.is_empty()
        || !ws.fixture_pane_confirmed(block)
    {
        return None;
    }

    // The fixture only exercises one settled tiled pane at a time.
    let [(drawn, pane)] = hits.drawn.as_slice() else { return None };
    if drawn != block || ws.settings.smooth_terminal_resizing {
        return None;
    }
    let term = ws.terminals.get(block)?;
    let frame = &term.frame;
    let scroll = term.pane.terminal()?.scrollbar().ok()?;
    if term.a11y_cursor.as_ref().is_none_or(|c| c.password)
        || scroll.total.checked_sub(scroll.len)? != scroll.offset
        || frame.edge.is_some()
        || !(1..=256).contains(&frame.cols)
        || !(1..=128).contains(&frame.rows.len())
    {
        return None;
    }
    let m = ws.surface.metrics.as_ref()?;
    let inset = ws.pane_inset(block, *pane);
    let origin = text_origin(m, *pane, inset, ws.settings.terminal_anchoring);
    let grid = Bounds::new(origin, size(m.cell_w * f32::from(frame.cols), m.line_h * frame.rows.len() as f32));
    let clip = pane.intersect(&window.content_mask().bounds);
    if !clip.contains(&grid.origin)
        || !clip.contains(&grid.bottom_right())
        || ws.over_folding_toolbar(grid.origin, window)
        || ws.over_folding_toolbar(grid.bottom_right(), window)
    {
        return None;
    }

    let rows = fixture_rows(frame)?;
    let selection = fixture_selection(frame, &rows);
    let row_nodes = rows
        .into_iter()
        .enumerate()
        .map(|(i, row)| row.node(i, grid, m.cell_w, m.line_h, window.scale_factor()))
        .collect::<Vec<_>>();
    let id = ("terminal-viewport-fixture", term.a11y_generations().0);
    let availability = ws.pane_availability(block).map(|a| a.description());
    let mut element = div()
        .id(id)
        .size_full()
        .role(Role::Terminal)
        .aria_label("Terminal viewport fixture")
        .when_some(availability, |element, description| element.aria_description(description))
        .track_focus(&ws.surface.focus)
        .a11y_synthetic_children(move |builder| {
            builder.parent_node().set_read_only();
            if let Some((row, start, end)) = selection {
                let node = builder.synthetic_node_id(row);
                builder.parent_node().set_text_selection(accesskit::TextSelection {
                    anchor: accesskit::TextPosition { node, character_index: start },
                    focus: accesskit::TextPosition { node, character_index: end },
                });
            }
            for (i, row) in row_nodes.into_iter().enumerate() {
                builder.push_child(builder.synthetic_node_id(i), row);
            }
        })
        .into_any_element();
    element.prepaint_as_root(grid.origin, grid.size.map(AvailableSpace::Definite), window, cx);
    Some(element)
}

struct FixtureRow {
    text: &'static str,
    // Byte length, start column and count of cell columns for one character.
    characters: Vec<(u8, u16, u16)>,
}

fn fixture_rows(frame: &Frame) -> Option<Vec<FixtureRow>> {
    if !frame.images.is_empty() {
        return None;
    }
    let screens = if frame.alternate_screen { &[ALTERNATE][..] } else { &[PRIMARY, UPDATED][..] };
    screens.iter().find_map(|screen| {
        let (rows, blank) = frame.rows.split_at_checked(screen.len())?;
        if !blank.iter().all(|row| row.spans.is_empty() && row.sprites.is_empty()) {
            return None;
        }
        rows.iter().zip(*screen).map(|(row, &text)| FixtureRow::matching(row, text)).collect()
    })
}

// Only map cells in the current matched constants. The frame gives inclusive
// column bounds, while AccessKit expects an exclusive end in text-run units.
fn fixture_selection(frame: &Frame, rows: &[FixtureRow]) -> Option<(usize, usize, usize)> {
    let mut selected = frame.selection.iter().enumerate().filter_map(|(i, span)| Some((i, (*span)?)));
    if let Some((row, (first, last))) = selected.next() {
        if selected.next().is_some() || first > last {
            return None;
        }
        let line = rows.get(row)?;
        return Some((row, line.character(first)?, line.character(last)? + 1));
    }
    let cursor = frame.cursor.as_ref()?;
    let row = usize::from(cursor.row);
    let index = rows.get(row)?.character(cursor.col)?;
    Some((row, index, index))
}

impl FixtureRow {
    fn character(&self, col: u16) -> Option<usize> {
        self.characters.iter().position(|&(_, start, width)| (start..start + width).contains(&col))
    }

    fn matching(row: &RowPaint, text: &'static str) -> Option<Self> {
        if !row.sprites.is_empty() {
            return None;
        }
        let mut remaining = text;
        let mut characters = Vec::new();
        let mut col = 0;
        for span in &row.spans {
            if col > span.col {
                return None;
            }
            while col < span.col {
                remaining = remaining.strip_prefix(' ')?;
                characters.push((1, col, 1));
                col += 1;
            }
            for i in 0..span.starts.len() {
                let cell = span.cell_text(i);
                remaining = remaining.strip_prefix(cell)?;
                let width = if span.wide { 2 } else { 1 };
                characters.push((u8::try_from(cell.len()).ok()?, col, width));
                col += width;
            }
        }
        remaining.is_empty().then_some(Self { text, characters })
    }

    fn node(mut self, index: usize, grid: Bounds<Pixels>, cell: Pixels, line: Pixels, scale: f32) -> accesskit::Node {
        let col = self.characters.last().map_or(0, |&(_, start, width)| start + width);
        self.characters.push((1, col, 0));
        let left = grid.left().as_f32() * scale;
        let top = (grid.top() + line * index as f32).as_f32() * scale;
        let cell = cell.as_f32() * scale;
        let mut node = accesskit::Node::new(Role::TextRun);
        node.set_value(format!("{}\n", self.text));
        node.set_bounds(accesskit::Rect {
            x0: f64::from(left),
            y0: f64::from(top),
            x1: f64::from(left + cell * f32::from(col.max(1))),
            y1: f64::from(top + line.as_f32() * scale),
        });
        node.set_text_direction(accesskit::TextDirection::LeftToRight);
        node.set_character_lengths(self.characters.iter().map(|&(len, _, _)| len).collect::<Vec<_>>());
        node.set_character_positions(
            self.characters.iter().map(|&(_, col, _)| f32::from(col) * cell).collect::<Vec<_>>(),
        );
        node.set_character_widths(
            self.characters.iter().map(|&(_, _, width)| f32::from(width) * cell).collect::<Vec<_>>(),
        );
        let mut word_starts = Vec::new();
        let mut byte = 0;
        let mut inside_word = false;
        for (i, &(len, _, _)) in self.characters.iter().enumerate() {
            let word = self.text.as_bytes().get(byte).is_some_and(|&b| b != b' ');
            if word && !inside_word {
                word_starts.push(i as u8);
            }
            inside_word = word;
            byte += usize::from(len);
        }
        node.set_word_starts(word_starts);
        node
    }
}

#[cfg(test)]
mod tests {
    use super::{FixtureRow, Frame, fixture_rows, fixture_selection};
    use crate::stage::tests::{box_at, mouse_term};
    use gpui_kit::px;

    #[test]
    fn text_run_keeps_wide_and_combining_cells_whole() {
        let mut term = mouse_term("Viewport fixture\r\n\r\nA 界 e\u{301} Z".as_bytes());
        term.refresh();
        let row = fixture_rows(&term.frame).unwrap().pop().unwrap();
        let node = row.node(2, box_at(0.0, 0.0, 160.0, 60.0), px(8.0), px(20.0), 1.0);
        assert_eq!(node.value(), Some("A 界 e\u{301} Z\n"));
        assert_eq!(node.character_lengths(), &[1, 1, 3, 1, 3, 1, 1, 1]);
    }

    #[test]
    fn selection_maps_whole_cells_only_in_the_matched_row() {
        let rows = [FixtureRow { text: "界e\u{301}", characters: vec![(3, 0, 2), (3, 2, 1)] }];
        let mut frame = Frame { selection: vec![Some((1, 2))], ..Frame::default() };
        assert_eq!(fixture_selection(&frame, &rows), Some((0, 0, 2)));
        frame.selection[0] = Some((0, 0));
        assert_eq!(fixture_selection(&frame, &rows), Some((0, 0, 1)));
        frame.selection.push(Some((0, 0)));
        assert_eq!(fixture_selection(&frame, &rows), None);
        frame.selection = vec![Some((2, 3))];
        assert_eq!(fixture_selection(&frame, &rows), None);
    }
}
