use gpui_kit::hsla;

use super::shine_rows;
use crate::term::{Frame, Look, RowPaint, Span, SpriteCell};

fn look() -> Look {
    Look { fg: 0xe9e1d3, bold: false, italic: false, faint: false, underline: false, strike: false }
}

fn span(col: u16, text: &str) -> Span {
    let mut starts = Vec::new();
    let mut cells = 0u16;
    for (idx, _) in text.char_indices() {
        starts.push(idx as u32);
        cells += 1;
    }
    Span { col, cells, text: text.to_owned(), look: look(), wide: false, starts }
}

#[::core::prelude::v1::test]
fn shine_rows_clamps_to_last_printed_cell_including_sprites() {
    let frame = Frame {
        rows: vec![
            RowPaint { spans: vec![span(0, "hello   ")], ..RowPaint::default() },
            RowPaint { spans: vec![span(0, "        ")], ..RowPaint::default() },
            RowPaint {
                spans: vec![span(0, "ok")],
                sprites: vec![SpriteCell {
                    col: 5,
                    ch: '─',
                    fg: hsla(0.0, 0.0, 1.0, 1.0),
                    underline: false,
                    strike: false,
                }],
                ..RowPaint::default()
            },
        ],
        selection: vec![Some((0, 79)), Some((0, 79)), Some((0, 79))],
        ..Frame::default()
    };
    assert_eq!(shine_rows(&frame), vec![(0, 0, 4), (2, 0, 5)]);
}

#[::core::prelude::v1::test]
fn shine_rows_falls_back_to_single_cell_when_only_blanks_selected() {
    let frame = Frame {
        rows: vec![RowPaint { spans: vec![span(0, "     ")], ..RowPaint::default() }],
        selection: vec![Some((2, 10))],
        ..Frame::default()
    };
    assert_eq!(shine_rows(&frame), vec![(0, 2, 2)]);
}
