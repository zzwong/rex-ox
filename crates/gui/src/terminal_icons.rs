//! The private Symbols Nerd Font face and its fit on the terminal grid.

use std::sync::Arc;

use gpui_kit::*;
use skrifa::{FontRef, MetadataProvider, prelude::Size as FontSize};

use rex_core::find::Hit;

use crate::{
    selection_paint::RowRuns,
    term::{RowPaint, Span},
};

#[cfg(test)]
mod tests;

const FONT: &[u8] = include_bytes!("../assets/fonts/SymbolsNerdFont-Regular.ttf");

pub(crate) fn install(ts: &dyn PlatformTextSystem) {
    ts.set_missing_glyph_font(FONT, eligible);
}

fn eligible(ch: char) -> bool {
    // https://github.com/ryanoasis/nerd-fonts/wiki/Glyph-Sets-and-Code-Points
    matches!(ch as u32,
        0xe000..=0xe00a | 0xe0a0..=0xe0a3 | 0xe0b0..=0xe0c8 | 0xe0ca | 0xe0cc..=0xe0d7 |
        0xe200..=0xe2a9 | 0xe300..=0xe3e3 | 0xe5fa..=0xe6bb | 0xe700..=0xe958 |
        0xea60..=0xec84 | 0xed00..=0xefcf | 0xf000..=0xf385 | 0xf400..=0xf533 | 0xf0001..=0xf1af0 |
        0x23fb..=0x23fe | 0x2630 | 0x2665 | 0x26a1 | 0x276c..=0x2771 | 0x2b58
    )
}

pub(crate) struct GridInk<'a> {
    pub row: &'a RowPaint,
    pub cols: u16,
    pub row_index: usize,
    pub cursor_col: Option<u16>,
    pub selection: Option<RowRuns<'a>>,
    pub hits: &'a [Hit],
    pub cell: Size<Pixels>,
}

impl GridInk<'_> {
    fn available(&self, col: u16, cells: u16) -> Pixels {
        let next = col + cells;
        let blank = cells == 1
            && next < self.cols
            && self.cursor_col != Some(col)
            && self.cursor_col != Some(next)
            && self.row.sprites.binary_search_by_key(&next, |s| s.col).is_err()
            && self.row.spans.get(self.row.spans.partition_point(|s| s.col + s.cells <= next)).is_none_or(|s| {
                s.col > next
                    || (!s.wide && !s.look.underline && !s.look.strike && s.cell_text(usize::from(next - s.col)) == " ")
            })
            && self.row.bg_at(col) == self.row.bg_at(next)
            && self.selection.as_ref().is_none_or(|s| s.same_paper(col, next))
            && !self.hits.iter().any(|h| usize::from(h.row) == self.row_index && (h.from == next || h.to == col));
        self.cell.width * f32::from(cells + u16::from(blank))
    }

    pub fn paint(&self, line: &ShapedLine, span: &Span, origin: Point<Pixels>, window: &mut Window, cx: &mut App) {
        let paint = |line: &ShapedLine, offset, window: &mut Window, cx: &mut App| {
            let _ = line.paint(origin + point(offset, px(0.0)), self.cell.height, TextAlign::Left, None, window, cx);
        };
        let ts = window.text_system();
        let scale = window.scale_factor();
        let mut adjustments = Vec::new();
        if !span.text.is_ascii()
            && let Some(font_id) = ts.missing_glyph_font()
            && let Ok(face) = FontRef::new(FONT)
        {
            let ink_metrics =
                face.glyph_metrics(FontSize::new(line.font_size.as_f32()), skrifa::instance::LocationRef::default());
            for glyph in line.runs.iter().filter(|run| run.font_id == font_id).flat_map(|run| &run.glyphs) {
                let index = glyph.index;
                let col = span.starts.partition_point(|&start| start as usize <= index).saturating_sub(1);
                let cells = if span.wide { span.cells } else { 1 };
                let Some(bounds) = ink_metrics.bounds(skrifa::GlyphId::new(glyph.id.0)) else { continue };
                let floor = |x: f32| px((x * scale).floor() / scale);
                let ceil = |x: f32| px((x * scale).ceil() / scale);
                let ink = Bounds::from_corners(
                    point(floor(bounds.x_min), floor(-bounds.y_max)),
                    point(ceil(bounds.x_max), ceil(-bounds.y_min)),
                );
                let width = self.available(span.col + col as u16, cells);
                let baseline = (self.cell.height + line.ascent - line.descent) / 2.0 + glyph.position.y;
                if let Some((factor, offset)) = fit(ink, width, self.cell.height, baseline, px(1.0 / scale)) {
                    let end = index + span.text[index..].chars().next().unwrap().len_utf8();
                    adjustments.push((index, end, factor, offset, width));
                }
            }
        }
        if adjustments.is_empty() {
            paint(line, px(0.0), window, cx);
            return;
        }
        adjustments.sort_unstable_by_key(|&(index, ..)| index);
        let mut cursor = line.cursor();
        let mut start = 0;
        let decorated = span.look.underline || span.look.strike;
        for (index, end, factor, mut offset, width) in adjustments {
            if index > start {
                let x = cursor.x_offset();
                paint(&cursor.take_until(index), x, window, cx);
            }
            let x = cursor.x_offset();
            let mut icon = cursor.take_until(end);
            let layout = Arc::get_mut(&mut icon).expect("the split owns its layout");
            layout.font_size *= factor;
            layout.width = self.cell.width * if span.wide { 2.0 } else { 1.0 };
            // GPUI starts both decorations at the first glyph's x position.
            if decorated {
                offset.x = px(0.0);
            }
            for run in &mut layout.runs {
                let mut glyphs = std::mem::take(&mut run.glyphs).into_vec();
                for glyph in &mut glyphs {
                    glyph.position += offset;
                }
                run.glyphs = ShapedGlyphs::from_vec(glyphs);
            }
            if decorated {
                let bounds = Bounds::new(origin + point(x, px(0.0)), size(width, self.cell.height));
                window.with_content_mask(Some(ContentMask { bounds }), |window| paint(&icon, x, window, cx));
            } else {
                paint(&icon, x, window, cx);
            }
            start = end;
        }
        if start < line.len() {
            let x = cursor.x_offset();
            paint(&cursor.take_until(line.len()), x, window, cx);
        }
    }
}

fn fit(
    ink: Bounds<Pixels>,
    width: Pixels,
    height: Pixels,
    baseline: Pixels,
    pixel: Pixels,
) -> Option<(f32, Point<Pixels>)> {
    if ink.is_empty()
        || (ink.right() <= width
            && ink.left() >= px(0.0)
            && ink.top() + baseline >= px(0.0)
            && ink.bottom() + baseline <= height)
    {
        return None;
    }
    // Leave one device pixel for hinted bounds when rasterizing at the smaller size.
    let factor = 1.0_f32
        .min((width - pixel).max(width / 2.0) / ink.size.width)
        .min((height - pixel).max(height / 2.0) / ink.size.height);
    let x = px(0.0).clamp(-ink.left() * factor, width - ink.right() * factor);
    let y = baseline.clamp(-ink.top() * factor, height - ink.bottom() * factor) - baseline;
    Some((factor, point(x, y)))
}
