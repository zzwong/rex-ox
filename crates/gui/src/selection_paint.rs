//! Selection samples the resolved cells, not the colors of the drawn glyphs.

use std::ops::Range;

use crate::{
    settings::SelectionColorSource::{self, *},
    term::{ColorRun, Frame},
    theme::Theme,
};

type Rgb = u32;

fn sample<T>(source: SelectionColorSource, theme: T, fg: T, bg: T) -> T {
    match source {
        Theme => theme,
        CellForeground => fg,
        CellBackground => bg,
    }
}

fn paper_opacity(theme: &Theme, source: SelectionColorSource) -> f32 {
    if source == Theme { theme.selection_opacity() } else { 1.0 }
}

fn theme_ink(theme: &Theme) -> Option<Rgb> {
    (!theme.selection_tinted).then_some(theme.selection_text)
}

pub(crate) struct SelectionPaint {
    pub background: Rgb,
    pub opacity: f32,
    pub ink: Option<Rgb>,
}

impl SelectionPaint {
    pub fn resolve(
        theme: &Theme,
        foreground: SelectionColorSource,
        background: SelectionColorSource,
        cell_fg: Rgb,
        cell_bg: Rgb,
    ) -> Self {
        Self {
            background: sample(background, theme.selection, cell_fg, cell_bg),
            opacity: paper_opacity(theme, background),
            ink: sample(foreground, theme_ink(theme), Some(cell_fg), Some(cell_bg)),
        }
    }
}

#[derive(Clone, Copy)]
struct Colors<'a> {
    default: Rgb,
    runs: &'a [ColorRun],
}

impl<'a> Colors<'a> {
    fn solid(default: Rgb) -> Self {
        Self { default, runs: &[] }
    }

    fn at(self, col: u16) -> Rgb {
        let i = self.runs.partition_point(|&(x, _, _)| x <= col);
        self.runs[..i].last().filter(|&&(x, n, _)| col < x + n).map_or(self.default, |&(_, _, rgb)| rgb)
    }

    // The cached runs are coalesced and omit the default. Interleave their
    // gaps here rather than sampling each cell on every paint.
    fn within(self, cols: Range<u16>) -> impl Iterator<Item = (Range<u16>, Rgb)> + 'a {
        let mut i = self.runs.partition_point(|&(x, n, _)| x + n <= cols.start);
        let mut from = cols.start;
        std::iter::from_fn(move || {
            if from >= cols.end {
                return None;
            }
            let (to, rgb) = match self.runs.get(i) {
                Some(&(x, n, rgb)) if x <= from => {
                    i += 1;
                    (x + n, rgb)
                }
                Some(&(x, _, _)) => (x, self.default),
                None => (cols.end, self.default),
            };
            let to = to.min(cols.end);
            let run = from..to;
            from = to;
            Some((run, rgb))
        })
    }
}

pub(crate) struct RowRuns<'a> {
    pub cols: Range<u16>,
    pub opacity: f32,
    paper: Colors<'a>,
    ink: Option<Colors<'a>>,
}

impl RowRuns<'_> {
    pub fn paper(&self) -> impl Iterator<Item = (Range<u16>, Rgb)> + '_ {
        self.paper.within(self.cols.clone())
    }

    pub fn same_paper(&self, a: u16, b: u16) -> bool {
        let paper_at = |col| self.cols.contains(&col).then(|| self.paper.at(col));
        paper_at(a) == paper_at(b)
    }

    pub fn ink_at(&self, col: u16) -> Option<Rgb> {
        self.ink.filter(|_| self.cols.contains(&col)).map(|ink| ink.at(col))
    }

    pub fn cut_ink(&self, cuts: &mut Vec<u16>) {
        if let Some(ink) = self.ink {
            cuts.push(self.cols.start);
            cuts.extend(ink.within(self.cols.clone()).map(|(cols, _)| cols.end));
            cuts.sort_unstable();
            cuts.dedup();
        }
    }
}

pub(crate) fn row_runs<'a>(
    frame: &'a Frame,
    y: usize,
    theme: &Theme,
    (foreground, background): (SelectionColorSource, SelectionColorSource),
) -> Option<RowRuns<'a>> {
    let (row, (first, last)) = if y == frame.rows.len() {
        (frame.edge.as_ref()?, frame.edge_selection?)
    } else {
        (frame.rows.get(y)?, frame.selection.get(y).copied().flatten()?)
    };
    // Expand for paint only; the selection that copy and visual mode use
    // stays in core. A wide lead owns both cells' sampled colors.
    let start = if first > 0 && row.wide_leads.binary_search(&(first - 1)).is_ok() { first - 1 } else { first };
    let end = if row.wide_leads.binary_search(&last).is_ok() { last + 2 } else { last + 1 };
    let fg = Colors { default: frame.fg, runs: &row.selection_fgs };
    let bg = Colors { default: frame.bg, runs: &row.bgs };
    Some(RowRuns {
        cols: start..end,
        opacity: paper_opacity(theme, background),
        paper: sample(background, Colors::solid(theme.selection), fg, bg),
        ink: sample(foreground, theme_ink(theme).map(Colors::solid), Some(fg), Some(bg)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        stage::selection_paper_fill,
        term::{Look, RowPaint, Span},
        theme::alpha,
        themes::mix,
        typeset,
    };

    #[test]
    fn all_source_pairs_resolve_independently_in_explicit_and_tinted_themes() {
        let mut theme = Theme::kiln();
        for tinted in [true, false] {
            theme.selection_tinted = tinted;
            for (fg, ink) in [
                (Theme, (!tinted).then_some(theme.selection_text)),
                (CellForeground, Some(1)),
                (CellBackground, Some(2)),
            ] {
                for (bg, paper, opacity) in [
                    (Theme, theme.selection, if tinted { 0.3 } else { 1.0 }),
                    (CellForeground, 1, 1.0),
                    (CellBackground, 2, 1.0),
                ] {
                    let resolved = SelectionPaint::resolve(&theme, fg, bg, 1, 2);
                    assert_eq!((resolved.ink, resolved.background, resolved.opacity), (ink, paper, opacity));
                }
            }
        }
    }

    fn frame(selection: (u16, u16)) -> Frame {
        Frame {
            fg: 1,
            bg: 2,
            selection: vec![Some(selection)],
            rows: vec![RowPaint {
                selection_fgs: vec![(0, 2, 3), (3, 2, 4), (5, 1, 5)],
                bgs: vec![(1, 1, 6), (3, 2, 7)],
                wide_leads: vec![3],
                ..RowPaint::default()
            }],
            ..Frame::default()
        }
    }

    #[test]
    fn paper_splits_only_at_its_own_boundaries_and_uses_live_defaults() {
        let mut frame = frame((1, 6));
        frame.fg = 8;
        frame.bg = 9;
        let theme = Theme::kiln();
        let runs = row_runs(&frame, 0, &theme, (CellBackground, CellForeground)).unwrap();
        assert_eq!(runs.paper().collect::<Vec<_>>(), [(1..2, 3), (2..3, 8), (3..5, 4), (5..6, 5), (6..7, 8)]);
        assert_eq!(
            (0..8).map(|col| runs.ink_at(col)).collect::<Vec<_>>(),
            [None, Some(6), Some(9), Some(7), Some(7), Some(9), Some(9), None]
        );
        let mut cuts = vec![4, 6];
        runs.cut_ink(&mut cuts);
        assert_eq!(cuts, [1, 2, 3, 4, 5, 6, 7]);
        let inherited = row_runs(&frame, 0, &theme, (Theme, CellForeground)).unwrap();
        assert_eq!(inherited.ink_at(3), None);
        inherited.cut_ink(&mut cuts);
        assert_eq!(cuts, [1, 2, 3, 4, 5, 6, 7]);
        let paper = row_runs(&frame, 0, &theme, (CellForeground, Theme)).unwrap();
        assert_eq!(paper.paper().collect::<Vec<_>>(), [(1..7, theme.selection)]);
        assert!(row_runs(&frame, 1, &theme, (Theme, Theme)).is_none());
    }

    #[test]
    fn only_cell_sourced_selection_paper_takes_the_surface_fade() {
        let frame = frame((1, 1));
        let mut theme = Theme::kiln();
        for tinted in [true, false] {
            theme.selection_tinted = tinted;
            for source in [Theme, CellForeground, CellBackground] {
                let runs = row_runs(&frame, 0, &theme, (Theme, source)).unwrap();
                let (_, rgb) = runs.paper().next().unwrap();
                for fade in [0.0, 0.5] {
                    let expected = if source == Theme { rgb } else { mix(rgb, theme.chrome, fade) };
                    assert_eq!(
                        selection_paper_fill(rgb, runs.opacity, source, theme.chrome, fade),
                        alpha(expected, runs.opacity),
                        "{source:?}, tinted={tinted}, fade={fade}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_selection_crossing_the_viewport_uses_the_trailing_rows_own_colors() {
        let mut frame = frame((3, 6));
        frame.edge = Some(RowPaint {
            selection_fgs: vec![(0, 2, 10)],
            bgs: vec![(0, 3, 11)],
            wide_leads: vec![0],
            ..RowPaint::default()
        });
        frame.edge_selection = Some((0, 2));
        let theme = Theme::kiln();
        let sources = (CellBackground, CellForeground);
        let ordinary = row_runs(&frame, 0, &theme, sources).unwrap();
        assert_eq!(ordinary.paper().collect::<Vec<_>>(), [(3..5, 4), (5..6, 5), (6..7, 1)]);
        let edge = row_runs(&frame, 1, &theme, sources).unwrap();
        assert_eq!(edge.paper().collect::<Vec<_>>(), [(0..2, 10), (2..3, 1)]);
        assert_eq!((edge.ink_at(0), edge.ink_at(2), edge.ink_at(3)), (Some(11), Some(11), None));
        assert!(row_runs(&frame, 2, &theme, sources).is_none());
        assert_eq!(frame.selection, [Some((3, 6))]);
    }

    #[test]
    fn either_wide_endpoint_includes_both_cells_without_changing_selection() {
        for col in [3, 4] {
            let frame = frame((col, col));
            let runs = row_runs(&frame, 0, &Theme::kiln(), (CellBackground, CellForeground)).unwrap();
            assert_eq!(runs.paper().collect::<Vec<_>>(), [(3..5, 4)]);
            assert_eq!(runs.ink_at(3), Some(7));
            assert_eq!(runs.ink_at(4), Some(7));
            assert_eq!(frame.selection, [Some((col, col))]);
        }
    }

    #[test]
    fn ink_cuts_break_partial_ligatures_but_keep_clusters_and_decorations() {
        let frame = frame((1, 2));
        let runs = row_runs(&frame, 0, &Theme::kiln(), (CellBackground, Theme)).unwrap();
        let look = Look { fg: 1, bold: false, italic: false, faint: true, underline: true, strike: true };
        let span = Span { col: 0, cells: 4, text: "->e\u{301}z".into(), look, wide: false, starts: vec![0, 1, 2, 5] };
        let mut cuts = vec![];
        runs.cut_ink(&mut cuts);
        let pieces: Vec<_> =
            typeset::pieces(&span, &cuts).into_iter().map(|cols| typeset::sub_span(&span, cols)).collect();
        assert_eq!(
            pieces.iter().map(|s| (s.col, s.text.as_str(), runs.ink_at(s.col))).collect::<Vec<_>>(),
            [(0, "-", None), (1, ">", Some(6)), (2, "e\u{301}", Some(2)), (3, "z", None)]
        );
        assert!(pieces.iter().all(|s| s.look == look));
    }
}
