//! What Find's matches do to the text under them: the cells inside a match
//! stay as they are while the rest dims, and each match is marked with a
//! fill or an outline. The choices are made here, without a window, so they
//! can be tested without one.

use std::ops::Range;

use gpui_kit::Hsla;
use rex_core::find::Hit;

use crate::{term::Span, typeset};

/// The opacity unmatched text keeps while a query is up.
pub const DIM: f32 = 0.45;

/// `ink` as the text outside the matches is drawn.
pub fn dim(ink: Hsla) -> Hsla {
    let mut c = ink;
    c.a *= DIM;
    c
}

/// The matches to draw over a pane's text.
#[derive(Clone, Copy, Debug)]
pub struct Marks<'a> {
    /// The matches in view, the selected one being the current match.
    pub hits: &'a [Hit],
    /// How recently the search changed, from 1 to 0, so new matches stand
    /// out for a moment.
    pub bloom: f32,
    /// Dim the text the matches don't cover, which Find does while it has a
    /// query.
    pub dim: bool,
}

/// Whether cell `col` of `row` is inside one of `marks`.
pub fn covered(marks: &[Hit], row: u16, col: u16) -> bool {
    marks.iter().any(|h| h.row == row && (h.from..=h.to).contains(&col))
}

/// The span's cells in pieces, cut at `cuts` and at the edges of the matches
/// on its row, each with whether it is inside a match. No piece straddles a
/// match's edge, so a piece is dimmed or left alone as a whole.
pub fn pieces(span: &Span, cuts: &[u16], marks: &[Hit], row: u16) -> Vec<(Range<u16>, bool)> {
    let mut edges = cuts.to_vec();
    for h in marks.iter().filter(|h| h.row == row) {
        edges.push(h.from);
        edges.push(h.to.saturating_add(1));
    }
    edges.sort_unstable();
    edges.dedup();
    typeset::pieces(span, &edges)
        .into_iter()
        .map(|cells| {
            let lit = covered(marks, row, span.col + cells.start);
            (cells, lit)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use gpui_kit::Hsla;
    use rex_core::find::Hit;

    use super::{covered, pieces};
    use crate::term::{Look, Span};

    fn span(col: u16, text: &str) -> Span {
        let cells = text.chars().count() as u16;
        Span {
            col,
            cells,
            text: text.to_owned(),
            look: Look { fg: 0xffffff, bold: false, italic: false, faint: false, underline: false, strike: false },
            wide: false,
            starts: (0..u32::from(cells)).collect(),
        }
    }

    fn hit(row: u16, from: u16, to: u16) -> Hit {
        Hit { row, from, to, selected: false }
    }

    #[test]
    fn a_cell_is_covered_inside_the_match_on_its_own_row() {
        let marks = [hit(2, 4, 6)];
        assert!(!covered(&marks, 2, 3), "the cell before the match");
        assert!(covered(&marks, 2, 4) && covered(&marks, 2, 6), "the match's first and last cells");
        assert!(!covered(&marks, 2, 7), "the cell after the match");
        assert!(!covered(&marks, 3, 5), "the same columns on another row");
    }

    #[test]
    fn a_span_is_cut_at_the_matches_edges_and_marked_piece_by_piece() {
        let marks = [hit(1, 3, 5)];
        // The span covers columns 0 to 9; only 3 to 5 stay lit.
        assert_eq!(pieces(&span(0, "0123456789"), &[], &marks, 1), vec![(0..3, false), (3..6, true), (6..10, false)]);
        // The shaper's cuts and the matches' edges both split the span.
        assert_eq!(
            pieces(&span(0, "0123456789"), &[8], &marks, 1),
            vec![(0..3, false), (3..6, true), (6..8, false), (8..10, false)]
        );
        // A match elsewhere on the row leaves this span alone.
        assert_eq!(pieces(&span(20, "ab"), &[], &marks, 1), vec![(0..2, false)]);
        // And so does a match on another row.
        assert_eq!(pieces(&span(0, "0123456789"), &[], &marks, 4), vec![(0..10, false)]);
    }

    #[test]
    fn a_match_starting_before_a_span_lights_it_from_its_first_cell() {
        let marks = [hit(0, 0, 5)];
        assert_eq!(pieces(&span(4, "abcdef"), &[], &marks, 0), vec![(0..2, true), (2..6, false)]);
    }

    #[test]
    fn unmatched_text_keeps_less_of_its_own_opacity() {
        let full = crate::theme::color(0x2b2720);
        assert_eq!(super::dim(full).a, full.a * super::DIM);
        // Faint text stays fainter than the rest.
        let faint = Hsla { a: 0.55, ..full };
        assert!(super::dim(faint).a < super::dim(full).a);
    }

    #[test]
    fn a_match_covering_the_whole_span_lights_all_of_it() {
        let marks = [hit(0, 0, 9)];
        assert_eq!(pieces(&span(0, "0123456789"), &[], &marks, 0), vec![(0..10, true)]);
    }
}
