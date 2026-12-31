//! Pane layout, painted grids, clips and hit geometry for the stage's paint,
//! pointer handling and accessibility paths.

use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet},
    time::{Duration, Instant},
};

use gpui_kit::*;
use rex_core::pane::{MouseHit, PanePoint};

use crate::{
    float_resize,
    float_shelf::{self, Endpoints, FloatShelf, Target as ShelfTarget},
    header, images,
    motion::{BoundsSpring, Feel, Spring, Style},
    resize_preview::{self, REBUILDS_PER_FRAME, Wake},
    settings::PanePaddingColor,
    split::{Divider, Float, Placement, place_stage_layer, place_stage_tab},
    term::{Frame, PaintedLinkView, RowPaint, Term, ViewStamp},
    workspace::{Drag, WindowResize, Workspace},
};

use super::{FONT_FAMILY, Ghost, Paper, RADIUS, ScrollRoute, StageHits};

/// Space around the panes and between them.
pub const GAP: f32 = 8.0;
/// Compact panes nearly touch, as in the Mac app's quartered box.
pub const GAP_COMPACT: f32 = 2.0;

/// The pane area's insets inside the stage. Tabs Above and Below keep the
/// narrow top inset under their bar; the sidebar layouts have no bar over the
/// stage, so the panes sit as far from the top edge as from the others.
pub fn pane_area_insets(layout: crate::settings::ToolbarLayout, style: crate::settings::PaneStyle) -> Edges<f32> {
    let gap = match style {
        crate::settings::PaneStyle::Comfortable => GAP,
        crate::settings::PaneStyle::Compact => GAP_COMPACT,
    };
    let top = if layout.has_sidebar() { gap } else { 2.0 };
    Edges { top, bottom: gap, left: gap, right: gap }
}

/// Smallest terminal grid a split or divider drag will leave behind.
pub const MIN_PANE_COLS: u16 = 10;
pub const MIN_PANE_ROWS: u16 = 3;

/// Monospace families tried in order when the configured family isn't
/// installed.
const MONO_FAMILIES: &[&str] = &[
    FONT_FAMILY,
    // Omarchy installs the patched font under a different family name.
    "JetBrainsMono Nerd Font",
    "JetBrainsMono Nerd Font Mono",
    "DejaVu Sans Mono",
    "Noto Sans Mono",
    "Liberation Mono",
    "Adwaita Mono",
];
const DEFAULT_FALLBACKS: &[&str] =
    &["Noto Color Emoji", "Symbola", "Noto Sans Symbols 2", "Noto Sans Symbols", "DejaVu Sans Mono", "DejaVu Sans"];

#[derive(Clone, Copy)]
pub struct GridView {
    pub(super) origin: Point<Pixels>,
    pub(super) clip: Bounds<Pixels>,
    pub(super) cell_w: Pixels,
    pub(super) line_h: Pixels,
    pub(super) painted_cell_px: (u32, u32),
    pub(super) fraction: f32,
    pub(super) stamp: Option<ViewStamp>,
    pub(super) link_view: Option<PaintedLinkView>,
    /// The pane was drawn from a resize preview, whose cells aren't the
    /// mirror's: no point on it names a cell of the program's grid.
    pub(super) projected: bool,
}

impl GridView {
    pub(super) fn hit_cell(self, term: &Term, at: Point<Pixels>) -> Option<PanePoint> {
        if self.projected {
            return None;
        }
        if self.fraction == 0.0 {
            return Some(self.cell(at, false));
        }
        // Only a translated hit depends on the terminal still matching
        // the paint. Aligned selection uses the live grid as usual.
        if self.stamp.is_none() || !self.link_cell_is_current(term, 0) || self.stamp != term.view_stamp() {
            return None;
        }
        self.fractional_cell(at)
    }

    pub(super) fn link_hit_cell(self, term: &Term, at: Point<Pixels>) -> Option<PanePoint> {
        if self.projected {
            return None;
        }
        if self.fraction == 0.0 {
            let cell = self.cell(at, false);
            return self.link_cell_is_current(term, cell.y).then_some(cell);
        }
        self.hit_cell(term, at)
    }

    pub(super) fn link_cell_is_current(self, term: &Term, row: i32) -> bool {
        self.link_view.is_some_and(|view| view.is_current(term, self.fraction > 0.0, row))
    }

    #[cfg(test)]
    pub(crate) fn cell_center(self, x: u16, y: u16) -> Point<Pixels> {
        self.origin + point(self.cell_w * (f32::from(x) + 0.5), self.line_h * (f32::from(y) + 0.5))
    }

    pub(super) fn report_hit(self, at: Point<Pixels>) -> Option<MouseHit> {
        // Program reports refer to the aligned grid, not translated history.
        (!self.projected).then(|| MouseHit {
            cells: (
                f64::from((at.x - self.origin.x).as_f32()) / f64::from(self.cell_w.as_f32()),
                f64::from((at.y - self.origin.y).as_f32()) / f64::from(self.line_h.as_f32()),
            ),
            painted_cell_px: self.painted_cell_px,
        })
    }

    /// A drop into the open folder depends on the painted first line, not the row under the pointer.
    pub(crate) fn listed_folder_current(self, term: &Term) -> bool {
        !self.projected && self.fraction == 0.0 && self.link_cell_is_current(term, 0)
    }

    /// The cell a report names, if the first line and that row still show what was painted.
    pub(crate) fn listed_cell(self, term: &Term, at: Point<Pixels>) -> Option<(u16, u16)> {
        let (x, y) = self.report_hit(at)?.cells;
        (self.fraction == 0.0
            && self.clip.contains(&at)
            && self.link_cell_is_current(term, 0)
            && self.link_cell_is_current(term, y as i32))
        .then_some((x as u16, y as u16))
    }

    pub(super) fn cell(self, p: Point<Pixels>, translated: bool) -> PanePoint {
        let origin = if translated { self.translated_origin() } else { self.origin };
        let x = ((p.x - origin.x).as_f32() / self.cell_w.as_f32()).floor() as i32;
        let y = ((p.y - origin.y).as_f32() / self.line_h.as_f32()).floor() as i32;
        PanePoint { x, y, at_top: false }
    }

    pub(super) fn translated_origin(self) -> Point<Pixels> {
        self.origin - point(px(0.0), self.line_h * self.fraction)
    }

    pub(super) fn fractional_cell(self, p: Point<Pixels>) -> Option<PanePoint> {
        (!self.projected
            && p.x >= self.clip.left()
            && p.x < self.clip.right()
            && p.y >= self.clip.top()
            && p.y < self.clip.bottom())
        .then(|| self.cell(p, true))
    }

    pub(super) fn selection_point(self, mut at: PanePoint, height: usize) -> (PanePoint, isize) {
        // The edge belongs to the next viewport, not a clamped cell on
        // the last row of this one.
        let advance = self.fraction > 0.0 && at.y == height as i32;
        at.y -= i32::from(advance);
        (at, isize::from(advance))
    }
}

fn fallbacks_for(extra: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for f in extra.iter().map(String::as_str).chain(DEFAULT_FALLBACKS.iter().copied()) {
        if !f.is_empty() && !out.iter().any(|existing: &String| existing == f) {
            out.push(f.to_owned());
        }
    }
    out
}

/// Computes pixel line height from font ascent+descent (`natural`), `font_size`, and user `line_height_pct`.
pub fn scaled_line_height(natural: f32, font_size: f32, line_height_pct: i16) -> f32 {
    let pct = f32::from(
        line_height_pct.clamp(*crate::settings::LINE_HEIGHT_PCT.start(), *crate::settings::LINE_HEIGHT_PCT.end()),
    );
    let base = (natural * 1.1).round().max(font_size + 2.0);
    (base * (1.0 + pct / 100.0)).round().max((font_size * 0.8).round().max(4.0))
}

/// The family terminal text is drawn in: `family` when it's installed, else
/// the first installed of [`MONO_FAMILIES`]. GPUI resolves a missing family
/// to its UI font stack, which is proportional, so a configured font that
/// isn't on this machine (a Mac config's "SF Mono") would draw the grid in a
/// sans-serif face.
pub fn usable_family(installed: &[String], family: &str) -> String {
    let has = |name: &str| installed.iter().any(|f| f.eq_ignore_ascii_case(name));
    if has(family) {
        return family.to_owned();
    }
    MONO_FAMILIES.iter().find(|f| has(f)).map_or_else(|| family.to_owned(), |f| (*f).to_owned())
}

/// Rounds a glyph advance to whole pixels after the user's character spacing.
pub fn spaced_cell(advance: f32, spacing: i16, unit: crate::settings::CharacterSpacingUnit) -> f32 {
    use crate::settings::CharacterSpacingUnit;
    let spaced = match unit {
        CharacterSpacingUnit::Percent => {
            let pct = spacing
                .clamp(*crate::settings::CHARACTER_SPACING_PCT.start(), *crate::settings::CHARACTER_SPACING_PCT.end());
            advance * (1.0 + f32::from(pct) / 100.0)
        }
        CharacterSpacingUnit::Pixels => {
            let extra = spacing
                .clamp(*crate::settings::CHARACTER_SPACING_PX.start(), *crate::settings::CHARACTER_SPACING_PX.end());
            advance + f32::from(extra)
        }
    };
    spaced.round().max(1.0)
}

fn char_spacing(settings: &crate::settings::Settings) -> i16 {
    match settings.character_spacing_unit {
        crate::settings::CharacterSpacingUnit::Percent => settings.character_spacing_pct,
        crate::settings::CharacterSpacingUnit::Pixels => settings.character_spacing_px,
    }
}

#[derive(Clone, Debug)]
pub struct Metrics {
    pub font: Font,
    /// The configured family, which `font` may have replaced with an
    /// installed one.
    pub family: String,
    pub size: Pixels,
    pub cell_w: Pixels,
    pub line_h: Pixels,
    pub fallbacks: Vec<String>,
    pub line_height_pct: i16,
    pub char_spacing_pct: i16,
    pub char_spacing_px: i16,
    pub char_spacing_unit: crate::settings::CharacterSpacingUnit,
    /// The face the terminal's base text is drawn in.
    pub base: crate::typeset::Base,
    pub ligatures: bool,
    pub synthesize: bool,
    pub smoothing: bool,
    pub bold_italic: crate::settings::RenderBoldItalic,
    pub bold_weight: Option<u16>,
    /// Space between a pane's edges and its grid, beside it and above and
    /// below it, as the padding settings have it.
    pub pad_x: f32,
    pub pad_y: f32,
    /// The corners of each row of a selection.
    pub selection_radius: f32,
}

impl Metrics {
    pub(crate) fn measure(ts: &TextSystem, family: &str, size: f32, settings: &crate::settings::Settings) -> Self {
        let drawn = usable_family(&ts.all_font_names(), family);
        let base = crate::typeset::base(settings);
        let mut font = Font { features: crate::typeset::features(settings.ligatures), ..font(drawn) };
        (font.weight, font.style) = crate::typeset::face(base, false, false, settings.render_bold_italic, None);
        font.fallbacks = Some(FontFallbacks::from_fonts(fallbacks_for(&settings.font_fallbacks)));
        let size = px(size);
        let id = ts.resolve_font(&font);
        let advance = ts.advance(id, size, 'm').map(|a| a.width).unwrap_or(size * 0.6);
        let cell_w = px(spaced_cell(advance.as_f32(), char_spacing(settings), settings.character_spacing_unit));
        let natural = ts.ascent(id, size) + ts.descent(id, size).abs();
        // Lines get air beyond the font's own height plus the user's line-height
        // adjustment, rounded to whole pixels so rows don't shimmer.
        let line_h = px(scaled_line_height(natural.as_f32(), size.as_f32(), settings.line_height_pct));
        Self {
            font,
            family: family.to_owned(),
            size,
            cell_w,
            line_h,
            fallbacks: settings.font_fallbacks.clone(),
            line_height_pct: settings.line_height_pct,
            char_spacing_pct: settings.character_spacing_pct,
            char_spacing_px: settings.character_spacing_px,
            char_spacing_unit: settings.character_spacing_unit,
            base,
            ligatures: settings.ligatures,
            synthesize: settings.synthesize,
            smoothing: settings.smoothing,
            bold_italic: settings.render_bold_italic,
            bold_weight: settings.bold_weight,
            pad_x: 0.0,
            pad_y: 0.0,
            selection_radius: 0.0,
        }
    }

    pub(crate) fn needs_measure(&self, family: &str, size: f32, settings: &crate::settings::Settings) -> bool {
        (self.size.as_f32() - size).abs() > 0.01
            || self.family != family
            || self.fallbacks != settings.font_fallbacks
            || self.line_height_pct != settings.line_height_pct
            || self.char_spacing_pct != settings.character_spacing_pct
            || self.char_spacing_px != settings.character_spacing_px
            || self.char_spacing_unit != settings.character_spacing_unit
            || self.base != crate::typeset::base(settings)
            || self.ligatures != settings.ligatures
            || self.synthesize != settings.synthesize
            || self.smoothing != settings.smoothing
            || self.bold_italic != settings.render_bold_italic
            || self.bold_weight != settings.bold_weight
    }

    /// Columns and rows that fit in a pane's bounds below any `top_inset`.
    pub fn grid_for(&self, b: Bounds<Pixels>, top_inset: f32) -> (u16, u16) {
        let w = (b.size.width.as_f32() - 2.0 * self.pad_x).max(0.0);
        let h = (b.size.height.as_f32() - top_inset - 2.0 * self.pad_y).max(0.0);
        ((w / self.cell_w.as_f32()).floor() as u16, (h / self.line_h.as_f32()).floor() as u16)
    }

    /// Programs that size images by cell get device pixels.
    pub(crate) fn device_cell(&self, scale: f32) -> (u32, u32) {
        ((self.cell_w.as_f32() * scale).round() as u32, (self.line_h.as_f32() * scale).round() as u32)
    }

    /// Minimum pixel width and height that fit [`MIN_PANE_COLS`] × [`MIN_PANE_ROWS`]
    /// cells inside the padding and any `top_inset`.
    pub fn min_pane_size(&self, top_inset: f32) -> (f32, f32) {
        (
            f32::from(MIN_PANE_COLS) * self.cell_w.as_f32() + 2.0 * self.pad_x,
            f32::from(MIN_PANE_ROWS) * self.line_h.as_f32() + 2.0 * self.pad_y + top_inset,
        )
    }

    /// Whether splitting `pane` in half along `vertical` leaves both halves
    /// usable. The top half, or both side by side, keep `top_inset`; a
    /// bottom half has `lower_inset` above its grid.
    pub fn can_split(&self, pane: Bounds<Pixels>, top_inset: f32, lower_inset: f32, vertical: bool, gap: f32) -> bool {
        if vertical {
            let usable = (pane.size.height.as_f32() - gap).max(0.0);
            let a = (usable * 0.5).round();
            let b = usable - a;
            let first = Bounds { size: size(pane.size.width, px(a)), ..pane };
            let second = Bounds { size: size(pane.size.width, px(b)), ..pane };
            let (c1, r1) = self.grid_for(first, top_inset);
            let (c2, r2) = self.grid_for(second, lower_inset);
            r1 >= MIN_PANE_ROWS && r2 >= MIN_PANE_ROWS && c1 >= 1 && c2 >= 1
        } else {
            let usable = (pane.size.width.as_f32() - gap).max(0.0);
            let a = (usable * 0.5).round();
            let b = usable - a;
            let first = Bounds { size: size(px(a), pane.size.height), ..pane };
            let second = Bounds { size: size(px(b), pane.size.height), ..pane };
            let (c1, r1) = self.grid_for(first, top_inset);
            let (c2, r2) = self.grid_for(second, top_inset);
            c1 >= MIN_PANE_COLS && c2 >= MIN_PANE_COLS && r1 >= 1 && r2 >= 1
        }
    }
}

/// Where a pane's grid starts below `top_inset`.
pub fn content_origin_for(m: &Metrics, b: Bounds<Pixels>, top_inset: f32) -> Point<Pixels> {
    b.origin + point(px(m.pad_x), px(m.pad_y + top_inset))
}

/// Where a pane's first text row starts. Anchored to the bottom, the rows
/// that fit sit against the pane's bottom edge and the spare part of a row
/// goes above them.
pub fn text_origin(
    m: &Metrics,
    b: Bounds<Pixels>,
    top_inset: f32,
    anchoring: crate::settings::TerminalAnchoring,
) -> Point<Pixels> {
    let origin = content_origin_for(m, b, top_inset);
    match anchoring {
        crate::settings::TerminalAnchoring::Top => origin,
        crate::settings::TerminalAnchoring::Bottom => {
            let rows = m.grid_for(b, top_inset).1;
            let spare =
                ((b.size.height.as_f32() - top_inset - 2.0 * m.pad_y) - f32::from(rows) * m.line_h.as_f32()).max(0.0);
            origin + point(px(0.0), px(spare))
        }
    }
}

#[derive(Debug, PartialEq)]
pub(super) enum PaddingPaper {
    Solid(Paper),
    Regions(Vec<(Bounds<Pixels>, Paper)>),
}

fn fills_row(row: &RowPaint, cols: u16) -> bool {
    row.bgs.iter().map(|&(_, count, _)| count).sum::<u16>() == cols
}

/// Partition the card into disjoint pieces: translucent paper must be applied
/// once, not colored margins stacked on top of another pane-sized fill.
pub(super) fn padding_regions(
    pane: Bounds<Pixels>,
    content: Bounds<Pixels>,
    (origin, cell, fraction): (Point<Pixels>, Size<Pixels>, f32),
    frame: Option<&Frame>,
    mode: PanePaddingColor,
    theme_bg: u32,
    header: Paper,
) -> PaddingPaper {
    let theme = Paper::Surface(theme_bg);
    let Some(f) = frame.filter(|f| f.cols > 0 && !f.rows.is_empty()) else { return PaddingPaper::Solid(theme) };
    let default = Paper::Surface(f.bg);
    let extend = mode != PanePaddingColor::Off;
    let margin = if extend { default } else { theme };
    let edge = f.edge.as_ref().filter(|_| fraction > 0.0);
    let rows = || f.rows.iter().chain(edge);
    if default == margin && margin == header && (!extend || rows().all(|row| row.bgs.is_empty())) {
        return PaddingPaper::Solid(default);
    }

    let content = pane.intersect(&content);
    let grid = content
        .intersect(&Bounds::new(origin, size(cell.width * f32::from(f.cols), cell.height * f.rows.len() as f32)));
    let mut regions: Vec<(Bounds<Pixels>, Paper)> = Vec::new();
    let mut push = |r: Bounds<Pixels>, paper| {
        if r.is_empty() {
            return;
        }
        if let Some((last, prev)) = regions.last_mut()
            && *prev == paper
            && ((last.top() == r.top() && last.bottom() == r.bottom() && last.right() == r.left())
                || (last.left() == r.left() && last.right() == r.right() && last.bottom() == r.top()))
        {
            *last = last.union(&r);
        } else {
            regions.push((r, paper));
        }
    };
    let rect = |x0, y0, x1, y1| Bounds::from_corners(point(x0, y0), point(x1, y1));
    let (l, r, t, b) = (content.left(), content.right(), content.top(), content.bottom());
    push(rect(pane.left(), pane.top(), pane.right(), t.min(pane.bottom())), header);
    if grid.is_empty() {
        push(content, theme);
    } else {
        let mut horizontal = |y0, y1, row: &RowPaint| {
            if y0 >= y1 {
                return;
            }
            let x_at = |col: u16| (origin.x + cell.width * f32::from(col)).clamp(l, r);
            let mut left = l;
            // A row with gaps can hold a cursor the program draws itself, which would grow into a bar.
            let project = extend && (mode == PanePaddingColor::Always || fills_row(row, f.cols));
            for &(col, count, paper) in row.bgs.iter().filter(|_| project) {
                let start = if col == 0 { l } else { x_at(col) };
                let end = col + count;
                let right = if end == f.cols { r } else { x_at(end) };
                push(rect(left, y0, start, y1), margin);
                push(rect(start, y0, right, y1), Paper::Cell(paper));
                left = right;
            }
            push(rect(left, y0, r, y1), margin);
        };
        let row_origin_y = origin.y - cell.height * fraction;
        let y_at = |row: usize| (row_origin_y + cell.height * row as f32).clamp(grid.top(), grid.bottom());
        let bottom_row = edge.filter(|_| y_at(f.rows.len()) < grid.bottom()).unwrap_or(&f.rows[f.rows.len() - 1]);
        horizontal(t, grid.top(), &f.rows[0]);
        horizontal(grid.bottom(), b, bottom_row);
        for (x0, x1, first) in [(l, grid.left(), true), (grid.right(), r, false)] {
            if x0 >= x1 {
                continue;
            }
            if extend {
                for (y, row) in rows().enumerate() {
                    let edge = if first { row.bgs.first() } else { row.bgs.last() };
                    let paper = edge.filter(|&&(col, n, _)| if first { col == 0 } else { col + n == f.cols });
                    push(rect(x0, y_at(y), x1, y_at(y + 1)), paper.map_or(margin, |&(_, _, c)| Paper::Cell(c)));
                }
            } else {
                push(rect(x0, grid.top(), x1, grid.bottom()), margin);
            }
        }
        push(grid, default);
    }
    if regions.iter().all(|(_, paper)| *paper == regions[0].1) {
        PaddingPaper::Solid(regions.first().map_or(theme, |&(_, paper)| paper))
    } else {
        PaddingPaper::Regions(regions)
    }
}

/// GPUI rounds content masks out and quads to the nearest device pixel. Align
/// both edges, then bias inward before that outward rounding so adjacent masks
/// share an edge even when the logical/device conversion isn't exact.
pub(crate) fn paper_mask(r: Bounds<Pixels>, window: &Window) -> Option<ContentMask<Pixels>> {
    let inset = px(0.125 / window.scale_factor());
    let r = Bounds::from_corners(window.pixel_snap_point(r.origin), window.pixel_snap_point(r.bottom_right()));
    (!r.is_empty()).then(|| ContentMask { bounds: r.inset(inset) })
}

pub(super) fn progress_track(r: Bounds<Pixels>, top_inset: f32, grid_top: Pixels) -> Option<Bounds<Pixels>> {
    let height = px(2.0);
    let gutter_top = r.top() + px(top_inset);
    let latest = grid_top.min(r.bottom()) - height;
    let width = r.size.width - px(2.0 * RADIUS);
    if latest < gutter_top || width <= px(0.0) {
        return None;
    }
    let preferred = if top_inset > 0.0 { gutter_top + px(2.0) } else { r.top() + px(3.0) };
    Some(Bounds::new(point(r.left() + px(RADIUS), preferred.min(latest)), size(width, height)))
}

/// How far a tab switch slides the incoming tab, in the direction of travel.
const TAB_SLIDE: f32 = 14.0;
/// How far an incoming tab starts faded toward the chrome. A small step
/// reads as the tab arriving; starting from nothing reads as a flash.
const TAB_FADE_FROM: f32 = 0.6;
pub(super) const TAB_VEIL_CUTOFF: f32 = 0.003;

/// Where the input method should show its candidates: at the cursor.
pub fn cursor_bounds(ws: &Workspace) -> Option<Bounds<Pixels>> {
    let block = ws.stage_focused_block()?.to_owned();
    let m = ws.surface.metrics.as_ref()?;
    let b = ws.surface.placement.bounds_of(&block)?;
    let c = ws.terminals.get(&block)?.frame.cursor?;
    let top_inset = ws.pane_inset(&block, b);
    let o = text_origin(m, b, top_inset, ws.settings.terminal_anchoring);
    Some(Bounds {
        origin: o + point(m.cell_w * f32::from(c.col), m.line_h * f32::from(c.row)),
        size: size(m.cell_w, m.line_h),
    })
}

/// Where a new pane starts before it springs to its place: folded against
/// the divider it was split from, so it grows out of the split line.
fn grow_from(block: &str, r: Bounds<Pixels>, dividers: &[Divider]) -> Bounds<Pixels> {
    let Some(d) = dividers.iter().find(|d| d.before == block || d.after == block) else {
        return Bounds { origin: r.center(), size: size(px(0.0), px(0.0)) };
    };
    let after = d.after == block;
    if d.is_vertical_line() {
        let x = if after { r.origin.x } else { r.right() };
        Bounds { origin: point(x, r.origin.y), size: size(px(0.0), r.size.height) }
    } else {
        let y = if after { r.origin.y } else { r.bottom() };
        Bounds { origin: point(r.origin.x, y), size: size(r.size.width, px(0.0)) }
    }
}

/// Keeps the composition on the cursor's row and slides it left if it would
/// run past the pane edge. A composition wider than the pane is clipped.
pub(super) fn preedit_bounds(at: Point<Pixels>, pane: Bounds<Pixels>, width: Pixels, height: Pixels) -> Bounds<Pixels> {
    let width = width.min(pane.size.width);
    let x = at.x.min(pane.right() - width).max(pane.origin.x);
    Bounds { origin: point(x, at.y), size: size(width, height) }
}

/// The pane's corners the copy mode badge can sit in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BadgeCorner {
    BottomRight,
    TopRight,
}

/// Where the copy mode badge goes: the pane's bottom right, unless the
/// cursor is there, in which case the top right, so the badge never covers
/// the cell the cursor is on.
fn badge_corner(pane: Bounds<Pixels>, side: Size<Pixels>, cursor: Option<Bounds<Pixels>>) -> BadgeCorner {
    let corner = Bounds { origin: bottom_right_origin(pane, side), size: side };
    match cursor {
        Some(cell) if rects_overlap(corner, cell) => BadgeCorner::TopRight,
        _ => BadgeCorner::BottomRight,
    }
}

/// The badge's top left corner in that corner of the pane. The top right
/// spot starts below the find bar when it is up, so the two never sit on
/// each other.
pub(super) fn badge_origin(
    pane: Bounds<Pixels>,
    side: Size<Pixels>,
    top_inset: f32,
    find_height: Option<Pixels>,
    cursor: Option<Bounds<Pixels>>,
) -> Point<Pixels> {
    match badge_corner(pane, side, cursor) {
        BadgeCorner::BottomRight => bottom_right_origin(pane, side),
        BadgeCorner::TopRight => {
            let below = find_height.map_or(0.0, |height| crate::chrome::FIND_INSET + height.as_f32() + 8.0);
            point(pane.right() - px(INSET) - side.width, pane.origin.y + px(top_inset + INSET + below))
        }
    }
}

fn bottom_right_origin(pane: Bounds<Pixels>, side: Size<Pixels>) -> Point<Pixels> {
    point(pane.right() - px(INSET) - side.width, pane.bottom() - px(INSET) - side.height)
}

/// How far a badge sits in from the pane's edges.
pub(super) const INSET: f32 = 10.0;

fn rects_overlap(a: Bounds<Pixels>, b: Bounds<Pixels>) -> bool {
    a.origin.x < b.right() && a.right() > b.origin.x && a.origin.y < b.bottom() && a.bottom() > b.origin.y
}

/// Only the topmost surface can supply a divider or preempt it with chrome.
fn divider_at_for_placement<'a>(
    placement: &'a Placement,
    drawn: &[(String, Bounds<Pixels>)],
    p: Point<Pixels>,
    shelf: &FloatShelf,
    resize_enabled: impl FnOnce(&Float) -> bool,
) -> Option<&'a Divider> {
    if shelf.occludes_point(p) {
        return None;
    }
    if let Some((f, bounds)) = float_resize::topmost_at(placement, drawn, p, shelf) {
        if header::bar(bounds).contains(&p) || (resize_enabled(f) && float_resize::handle_at(bounds, p).is_some()) {
            return None;
        }
        return placement
            .dividers
            .iter()
            .find(|d| f.blocks.contains(&d.before) && d.bounds.dilate(px(2.0)).contains(&p));
    }
    placement.dividers.iter().find(|d| placement.float_of(&d.before).is_none() && d.bounds.dilate(px(2.0)).contains(&p))
}

impl Workspace {
    pub(super) fn layout_stage(
        &mut self,
        bounds: Bounds<Pixels>,
        stage_bounds_moving: bool,
        toolbar_layout_changed: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> StageHits {
        let interactive = self.surface.key.allows_stage_input();
        self.note_stage_frame(window);
        // Main owns the text-size animation. A parked window can draw the
        // target even if Main isn't drawing frames.
        let size = if interactive {
            let size = self.font_size.step(self.motion, Instant::now());
            self.font_moving = !self.font_size.settled();
            size
        } else {
            self.font_size.target()
        };
        // Consume the window sample even if the grid is still interpolating.
        let resize = self.sample_window_resize(window, cx);
        let stable_metrics = (!interactive || !self.font_moving) && !stage_bounds_moving;
        let discrete_resize = resize == WindowResize::Discrete && stable_metrics;
        let family = self.settings.font_family.as_deref().unwrap_or(FONT_FAMILY);
        if self.surface.metrics.as_ref().is_none_or(|m| m.needs_measure(family, size, &self.settings)) {
            self.surface.metrics = Some(Metrics::measure(window.text_system(), family, size, &self.settings));
        }
        if let Some(m) = self.surface.metrics.as_mut() {
            m.pad_x = f32::from(self.settings.padding_x);
            m.pad_y = f32::from(self.settings.padding_y);
            m.selection_radius = if self.settings.rounded_selection { 3.0 } else { 0.0 };
        }
        let metrics = self.surface.metrics.clone().expect("measured above");
        let scale = window.scale_factor();
        let geometry = (metrics.cell_w, metrics.line_h, scale);
        if self.surface.scroll_geometry.replace(geometry).is_some_and(|old| old != geometry) {
            self.reset_scrolling();
        }
        // Keep the pane gutters, but don't stack a full outer gutter under
        // the toolbar. The pane's own header and text padding sit below it.
        let insets = if self.is_quick_terminal() {
            Edges::all(self.gap())
        } else {
            pane_area_insets(self.settings.toolbar_layout, self.settings.pane_style)
        };
        let area = Bounds {
            origin: point(bounds.origin.x + px(insets.left), bounds.origin.y + px(insets.top)),
            size: Size {
                width: (bounds.size.width - px(insets.left + insets.right)).max(px(0.0)),
                height: (bounds.size.height - px(insets.top + insets.bottom)).max(px(0.0)),
            },
        };
        // The area moves when the sidebar slides or the window resizes. Its
        // edge and the panes' move as one: each motion is carried into the
        // area's new frame, so a split or a zoom under it keeps its shape
        // and its clock rather than jumping to its final rects.
        let old_area = self.surface.stage_area;
        let area_moved = area != old_area;
        if area_moved {
            if interactive {
                self.cancel_tiled_drag();
            }
            self.cancel_geometry_capture();
            for motion in self.surface.pane_motion.values_mut() {
                motion.remap(old_area, area);
            }
            for ghost in &mut self.surface.ghosts {
                ghost.motion.remap(old_area, area);
            }
        }
        self.surface.stage_area = area;
        if matches!(&self.surface.drag, Some(Drag::MinimizedFloat(press)) if !self.valid_shelf_press(press) || area_moved)
        {
            self.cancel_shelf_press();
        }
        let (tab_index, tab) = self.stage_tab_entry().unzip();
        let tab_stage = tab.filter(|_| !self.is_layer_stage());
        let lent = tab_stage.and_then(|tab| tab.id()).map(|id| self.stage_lent_layers(id)).unwrap_or_default();
        let gap = self.gap();
        let no_previews = HashMap::new();
        // A preview belongs to the tab where the gesture started, even if Rex focuses another tab.
        let (previews, held_float) = tab_stage.and_then(|tab| tab.id()).map_or((&no_previews, None), |tab| {
            (self.geometry_previews_on(tab).unwrap_or(&no_previews), self.held_float_move_on(tab))
        });
        let layer_stage = self.stage_layer();
        let placement = if self.is_layer_stage() {
            let previews = tab.and_then(|tab| self.geometry_previews_on(tab.id()?)).unwrap_or(&no_previews);
            layer_stage.map(|(id, layout)| place_stage_layer(id, layout, area, gap, previews))
        } else {
            tab_stage.map(|w| place_stage_tab(w, area, gap, previews, &lent, held_float))
        }
        .unwrap_or_default();
        // Keep drawing pending drags, but don't fast-track their unconfirmed geometry to the PTY.
        let confirmed = tab_stage
            .filter(|_| discrete_resize && (!previews.is_empty() || held_float.is_some()))
            .map(|w| place_stage_tab(w, area, gap, &no_previews, &lent, None))
            .or_else(|| {
                let (id, layout) = layer_stage.filter(|_| discrete_resize && !self.geometry_previews().is_empty())?;
                Some(place_stage_layer(id, layout, area, gap, &no_previews))
            });
        let zoom = tab_stage.and_then(|w| w.fullscreen_zoomed_block_id().or(w.tiled_zoomed_block_id()));
        let zoom_changed = zoom != self.surface.stage_zoom.as_deref();
        let feel = match zoom {
            Some(_) if zoom_changed => crate::motion::PANE_ZOOM,
            None if zoom_changed => crate::motion::PANE_RESTORE,
            _ if placement.panes.iter().any(|(b, _)| !self.surface.pane_motion.contains_key(b)) => {
                crate::motion::PANE_SPLIT
            }
            _ => crate::motion::PANE_CLOSE,
        };
        let window_id = tab.and_then(|w| w.id()).map(str::to_owned);
        if zoom_changed {
            self.surface.stage_zoom = zoom.map(str::to_owned);
        }
        let tab_changed = window_id != self.surface.stage_window;
        let stage_reframed = (toolbar_layout_changed || (stage_bounds_moving && area_moved))
            && !zoom_changed
            && placement.panes.iter().map(|(block, _)| block).eq(self
                .surface
                .placement
                .panes
                .iter()
                .map(|(block, _)| block));
        if tab_changed {
            // A new tab slides in from the side it sits on in the sidebar.
            let old_index = self
                .surface
                .stage_window
                .as_deref()
                .and_then(|id| self.snapshot().windows().position(|w| w.id() == Some(id)));
            let dir = match (old_index, tab_index) {
                (Some(a), Some(b)) if b < a => -1.0,
                _ => 1.0,
            };
            if self.surface.stage_window.is_some() {
                self.surface.tab_shift.snap(dir * TAB_SLIDE);
                self.surface.tab_shift.set(0.0);
                self.surface.tab_fade.snap(TAB_FADE_FROM);
                self.surface.tab_fade.set(1.0);
                if let Some(f) = self.surface.find.take() {
                    self.surface.last_find = f.needle;
                    self.surface.focus.focus(window, cx);
                }
            }
            self.surface.pane_motion.clear();
            self.surface.tiled_drop_presentation.tab_changed();
            self.surface.dim.clear();
            self.surface.ghosts.clear();
            self.surface.ring.clear();
            self.surface.stage_window = window_id;
        }
        let first = self.surface.pane_motion.is_empty();
        let anchor = self.settings.minimized_float_corner;
        let preview = match &self.surface.drag {
            Some(Drag::MinimizedFloat(press)) => press.preview,
            _ => None,
        };
        // Borrow the same tab again without carrying the snapshot through the tab animation updates.
        let tab = tab_index
            .filter(|_| !self.is_layer_stage())
            .and_then(|i| self.snapshot().raw()["windows"].get(i))
            .map(rex_core::view::Window::of);
        let lent = tab.and_then(|tab| tab.id()).map(|id| self.stage_lent_layers(id)).unwrap_or_default();
        // Pane chrome lives in the stage in every toolbar layout.
        let top_lane = header::HEADER;
        let minimized: Vec<_> = tab.into_iter().flat_map(|w| float_shelf::minimized_layers(w.raw())).collect();
        let shelf_visible = tab.is_some_and(|w| w.fullscreen_zoomed_block_id().is_none());
        let shelf_tab = tab.and_then(|w| self.stage_shelf_tab(w.id()?));
        let slots = if shelf_visible && shelf_tab.is_some() {
            // Show the windows you can bring back before the minimized panes spill into overflow.
            let mut targets: Vec<_> = tab
                .and_then(|w| w.id())
                .into_iter()
                .flat_map(|id| self.shelf_loans(id))
                .map(ShelfTarget::Lent)
                .collect();
            targets.extend(minimized.iter().map(|l| ShelfTarget::Layer(l.id.into())));
            float_shelf::shelf_layout(area, preview.unwrap_or(anchor), top_lane, targets.into_iter())
        } else {
            Vec::new()
        };
        let endpoints = shelf_tab.zip(tab).map(|(tab, w)| {
            let no_morph = !shelf_visible || preview.is_some() || !self.surface.tab_shift.settled();
            let mut endpoints = Endpoints::new(tab, area, anchor, top_lane, no_morph, w.raw());
            endpoints.omit_lent(&lent);
            for slot in &slots {
                if let ShelfTarget::Layer(id) = &slot.target {
                    endpoints.bounds(id, Some(slot.bounds));
                }
            }
            for f in &placement.floats {
                endpoints.bounds(&f.layer, Some(f.bounds));
            }
            endpoints
        });
        let now = Instant::now();
        // A loan isn't a close. Drop the previous card without a closing ghost.
        let hidden_blocks: Vec<_> = minimized
            .into_iter()
            .flat_map(|l| l.blocks.into_iter().map(str::to_owned))
            .chain(
                self.surface
                    .placement
                    .floats
                    .iter()
                    .filter(|f| lent.contains(f.layer.as_str()))
                    .flat_map(|f| f.blocks.clone()),
            )
            .collect();
        let restored = self.surface.float_shelf.layout(endpoints, slots, self.motion, now);
        if interactive {
            self.sync_find_restore(window, cx);
        }
        if tab_changed {
            self.reset_scrolling();
        }
        let focus = self.stage_focused_block().map(str::to_owned);
        if self.surface.scroll_focus != focus
            && let Some(old) = std::mem::replace(&mut self.surface.scroll_focus, focus)
        {
            self.reset_pane_scroll(&old);
        }

        self.surface.tiled_drop_presentation.retire(|block| {
            !zoom_changed && placement.bounds_of(block).is_some() && placement.float_of(block).is_none()
        });
        let mut presentation = std::mem::take(&mut self.surface.tiled_drop_presentation);
        let view = self.snapshot();
        presentation.observe(view.revision(), self.pane_drop_tab_in(view), now);
        self.surface.tiled_drop_presentation = presentation;
        let header_mode = self.settings.pane_headers;
        let grid_for = |placement: &Placement, block: &str, rect| {
            metrics.grid_for(rect, header::pane_inset(placement, block, rect, header_mode))
        };
        let cell = metrics.device_cell(scale);
        let hold_size = self.holds_drop_size();
        if hold_size {
            self.check_drop_grid_fit(&placement, &metrics, scale, cx);
        }
        if area.is_empty() {
            self.cancel_stage_sizes();
        }
        let mut sized_from_confirmed = HashSet::new();
        if discrete_resize && !area.is_empty() {
            let confirmed = confirmed.as_ref().unwrap_or(&placement);
            for (block, rect) in &confirmed.panes {
                if !self.layer_divider_size_pending(&placement, block)
                    && self.want_confirmed_stage_size(block, grid_for(confirmed, block, *rect), cell, cx)
                {
                    sized_from_confirmed.insert(block.as_str());
                }
            }
        }
        // Ordinary offers use the drawn placement, which can include a pending split or float preview.
        let leading_resize = resize == WindowResize::Leading
            && stable_metrics
            && self.surface.drag.is_none()
            && self.geometry_previews().is_empty();
        let now_ms = images::clock_ms(now);
        let mut images_next: Option<u64> = None;
        let mut relaid = false;
        for (block, rect) in &placement.panes {
            if interactive {
                self.ensure_stream(block);
            }
            let route = self.scroll_route_for(block);
            if self.surface.scroll_rows.get(block).is_some_and(|rows| Some(rows.route) != route) {
                self.surface.scroll_rows.remove(block);
            }
            if interactive && let Some(mut t) = self.terminals.present(block) {
                if route != Some(ScrollRoute::Precise) {
                    t.clear_fraction();
                }
                if let Some(next) = t.tick_images(now_ms) {
                    images_next = Some(images_next.map_or(next, |n| n.min(next)));
                }
            } else if let Some(next) = self.terminals.get(block).and_then(|t| t.display_images_next) {
                images_next = Some(images_next.map_or(next, |n| n.min(next)));
            }
            // A locally moved card can differ in size if it started clipped.
            let (cols, rows) = grid_for(&placement, block, *rect);
            let offers_size = !area.is_empty()
                && self.offers_stage_size(block)
                && !sized_from_confirmed.contains(block.as_str())
                && !self.held_float_affects_pane(&placement, block)
                && !self.layer_divider_size_pending(&placement, block);
            #[cfg(feature = "terminal-bench")]
            if (offers_size || (hold_size && !area.is_empty())) && crate::terminal_bench::presenter_sizes() {
                let inset = header::pane_inset(&placement, block, *rect, header_mode);
                crate::terminal_bench::presenter_size_event(
                    "layout",
                    window.window_handle().window_id(),
                    block,
                    format_args!("{cols}x{rows} {}x{} {inset}", rect.size.width.as_f32(), rect.size.height.as_f32()),
                );
                if resize == WindowResize::Leading {
                    crate::terminal_bench::presenter_size_event(
                        "leading",
                        window.window_handle().window_id(),
                        block,
                        format_args!("{cols}x{rows}"),
                    );
                }
            }
            if offers_size {
                let immediate =
                    self.can_resize_immediately(block) || (leading_resize && self.can_lead_stage_size(block));
                self.want_size(block, cols, rows, cell, immediate, cx);
            }
            if placement.float_of(block).is_some_and(|f| restored.contains(&f.layer)) {
                self.surface.pane_motion.insert(block.clone(), BoundsSpring::new(*rect, feel));
                relaid = true;
                continue;
            }
            match self.surface.pane_motion.get_mut(block) {
                // A moving sidebar changes the stage's scale, but the gaps between panes stay fixed.
                Some(s)
                    if stage_reframed
                        && s.settled()
                        && placement.same_pane_geometry(&self.surface.placement, block) =>
                {
                    s.snap(*rect);
                }
                Some(s) => relaid |= s.set_as(*rect, feel),
                None => {
                    relaid = true;
                    let start =
                        self.surface.tiled_drop_presentation.entering_bounds(block, *rect, area).unwrap_or_else(|| {
                            if first { *rect } else { grow_from(block, *rect, &placement.dividers) }
                        });
                    let mut s = BoundsSpring::new(start, feel);
                    s.set(*rect);
                    self.surface.pane_motion.insert(block.clone(), s);
                }
            }
        }
        if let Some(next) = images_next {
            self.redraw_images_at(Instant::now() + Duration::from_millis(next.saturating_sub(now_ms)), cx);
        }
        if interactive {
            self.layout_stage_terminal_views(&placement, window, cx);
        }
        let gone: Vec<String> =
            self.surface.pane_motion.keys().filter(|b| placement.bounds_of(b).is_none()).cloned().collect();
        for block in gone {
            self.reset_pane_scroll(&block);
            let Some(motion) = self.surface.pane_motion.remove(&block) else { continue };
            relaid = true;
            if hidden_blocks.contains(&block) {
                continue;
            }
            let mut presentation = std::mem::take(&mut self.surface.tiled_drop_presentation);
            let suppressed = presentation.suppress_exit(self.snapshot(), &block, self.surface.stage_window.as_deref());
            self.surface.tiled_drop_presentation = presentation;
            if suppressed {
                continue;
            }
            let bg = self.terminals.get(&block).map_or(self.theme.bg, |t| t.frame.bg);
            let now = Instant::now();
            let mut m = motion;
            let r = m.step(self.motion, now);
            m.set_as(r.inset(px(r.size.width.min(r.size.height).as_f32() * 0.12)), feel);
            let mut fade = Spring::new(1.0, feel);
            fade.set(0.0);
            self.surface.ghosts.push(Ghost { motion: m, fade, bg });
        }
        self.surface.dim.retain(|b, _| placement.bounds_of(b).is_some());

        let focused =
            self.stage_paint_focus(window).filter(|block| placement.bounds_of(block).is_some()).map(str::to_owned);
        let several = placement.panes.len() > 1;
        for (block, _) in &placement.panes {
            let target = if several && focused.as_deref() != Some(block.as_str()) { 1.0 } else { 0.0 };
            let dim = self.surface.dim.entry(block.clone()).or_insert_with(|| Spring::new(target, Feel::Quick));
            if dim.target() != target {
                // Focus that moves with a split or a close lands with the
                // panes; focus moved on its own keeps its quicker fade.
                dim.set_feel(if relaid { feel } else { Feel::Quick });
                dim.set(target);
            }
        }
        // Keep panes flush with the edges that move directly with the pointer.
        let ring_block = focused
            .as_deref()
            .filter(|b| placement.float_of(b).is_none_or(|f| !self.surface.float_shelf.animating(&f.layer)))
            .filter(|_| (several || self.is_layer_stage()) && self.settings.highlight_active_pane);
        self.surface.ring.aim(ring_block, self.settings.highlight_animation);
        for (block, rect) in &placement.panes {
            if ((interactive && self.sidebar_resize.is_some()) || self.geometry_affects_pane(&placement, block))
                && let Some(s) = self.surface.pane_motion.get_mut(block)
            {
                s.snap(*rect);
            }
        }
        self.finish_geometry_layout();

        // Sample once so the cursor regions and the painted cards share a frame.
        let now = Instant::now();
        let shift = point(px(self.surface.tab_shift.step(self.motion, now)), px(0.0));
        let mut layout_moving = !self.surface.tab_shift.settled();
        let drawn: Vec<_> = placement
            .panes
            .iter()
            .map(|(block, target)| {
                let r = self.surface.pane_motion.get_mut(block).map_or(*target, |s| {
                    let r = s.step(self.motion, now);
                    layout_moving |= !s.settled();
                    r
                });
                (block.clone(), Bounds { origin: r.origin + shift, ..r })
            })
            .collect();
        self.surface.placement = placement;
        self.step_tab_fade(now);
        let stage = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        let cursors = self.stage_cursor_hits(&drawn, shift, window);
        StageHits { stage, cursors, drawn, shift, layout_moving }
    }

    fn step_tab_fade(&mut self, now: Instant) {
        let fade = &mut self.surface.tab_fade;
        let veil = 1.0 - fade.step(self.motion, now);
        // Snappy never reverses. Float resize handles wait for the fade,
        // and the shelf needs a layout after the slide to animate a restore.
        if self.motion == Style::Snappy
            && !fade.settled()
            && veil <= TAB_VEIL_CUTOFF
            && self.surface.tab_shift.settled()
            && self.surface.placement.floats.is_empty()
            && self.surface.float_shelf.slots().is_empty()
        {
            fade.snap(1.0);
        }
    }

    fn layout_stage_terminal_views(&mut self, placement: &Placement, window: &mut Window, cx: &mut Context<Self>) {
        // Copy mode belongs to the pane it started in.
        if self.surface.copy.as_ref().is_some_and(|c| self.stage_focused_block() != Some(c.block.as_str()))
            && let Some(copy) = self.surface.copy.take()
        {
            self.leave_copy_mode(copy, cx);
        }
        let find_moved = self.find_layout(window, cx);
        self.surface.find_busy = find_moved || self.surface.find.as_ref().is_some_and(|f| f.busy);
        if let Some(c) = self.surface.copy.as_mut()
            && c.anchor.is_some()
            && let Some(t) = self.terminals.get(&c.block)
            && c.sync(&t.pane)
        {
            self.toast("Selection cleared", false);
        }
        if let Some(c) = self.surface.copy.as_mut()
            && let Some(mut t) = self.terminals.present(&c.block)
        {
            t.refresh_copy_search(c);
            self.surface.find_busy |= c.search_busy();
        }
        self.advance_momentum(placement, window, cx);
        // Find and leaving copy mode can change which rows this layout draws.
        for (block, _) in &placement.panes {
            if let Some(mut t) = self.terminals.present(block) {
                #[cfg(feature = "terminal-bench")]
                let _timer = crate::terminal_bench::Phase::Refresh.start();
                t.refresh();
            }
        }
    }

    pub fn painted_bounds(&self, block: &str) -> Option<Bounds<Pixels>> {
        if self.surface.placement.float_of(block).is_some_and(|f| self.surface.float_shelf.hides_float(&f.layer)) {
            return None;
        }
        self.surface
            .painted
            .iter()
            .find(|(b, _)| b == block)
            .map(|(_, r)| *r)
            .or_else(|| self.surface.placement.bounds_of(block))
    }

    pub(super) fn divider_at(&self, p: Point<Pixels>) -> Option<&Divider> {
        let divider = divider_at_for_placement(
            &self.surface.placement,
            &self.surface.painted,
            p,
            &self.surface.float_shelf,
            |f| self.float_resize_enabled(f),
        )?;
        let covered =
            self.surface.placement.float_of(&divider.before).is_none()
                && self.surface.tiled_drop_presentation.raised().is_some_and(|raised| {
                    self.surface.painted.iter().any(|(block, r)| block == raised && r.contains(&p))
                });
        (!covered).then_some(divider)
    }

    pub(crate) fn pane_under(&self, p: Point<Pixels>) -> Option<&str> {
        let mut hits = self.surface.painted.iter().rev().filter(|(_, r)| r.contains(&p));
        if let Some(raised) = self.surface.tiled_drop_presentation.raised()
            && hits.clone().any(|(b, _)| b == raised)
        {
            return Some(
                hits.find(|(b, _)| self.surface.placement.float_of(b).is_some()).map_or(raised, |(b, _)| b.as_str()),
            );
        }
        hits.next().map(|(b, _)| b.as_str())
    }

    pub(super) fn pane_at(&self, p: Point<Pixels>) -> Option<String> {
        self.pane_under(p).map(str::to_owned)
    }

    /// Works out how each drawn terminal pane maps to cells this frame, and
    /// which panes draw a resize preview instead of their mirror. Returns
    /// when a preview needs another paint without input.
    pub(super) fn update_painted_grids(
        &mut self,
        m: &Metrics,
        stage_clip: Bounds<Pixels>,
        scale: f32,
        now: Instant,
    ) -> Wake {
        self.surface.painted_grids.retain(|block, _| self.surface.painted.iter().any(|(drawn, _)| drawn == block));
        let interactive = self.surface.key.allows_stage_input();
        let mut wakes = Wake::default();
        if interactive {
            for (block, mut t) in self.terminals.present_each() {
                if !self.surface.painted.iter().any(|(drawn, _)| drawn == block) {
                    t.forget_resize_preview();
                }
            }
        }
        // A copy costs up to a few milliseconds, so a frame takes at most
        // one, and the pane being typed in gets it first.
        let focused = self.stage_focused_block().map(str::to_owned);
        let mut order: Vec<usize> = (0..self.surface.painted.len()).collect();
        order.sort_by_key(|&i| focused.as_deref() != Some(self.surface.painted[i].0.as_str()));
        let mut encode = true;
        let mut grids = Vec::with_capacity(order.len());
        let mut rebuilds = Vec::new();
        let cell_px = ((m.cell_w.as_f32() * scale).round() as u32, (m.line_h.as_f32() * scale).round() as u32);
        for i in order {
            let (block, r) = &self.surface.painted[i];
            if self.block_presentation(block).view != rex_core::block_view::View::Terminal {
                self.surface.painted_grids.remove(block);
                continue;
            }
            let inset = self.pane_inset(block, *r);
            if !interactive {
                // This stage borrows the mirror, not Main's fractional scroll or resize episode.
                if self.terminals.get(block).is_some_and(|t| t.pane.ready()) {
                    grids.push((i, inset, None, None));
                } else {
                    self.surface.painted_grids.remove(block);
                }
                continue;
            }
            let previewable =
                self.settings.smooth_terminal_resizing && !self.resize_preview_blocked(block, focused.as_deref());
            let Some(mut t) = self.terminals.present(block).filter(|term| term.pane.ready()) else {
                self.surface.painted_grids.remove(block);
                continue;
            };
            let stamp = t.validated_fraction_stamp();
            if stamp.is_none() && t.frame.edge.is_some() {
                t.refresh();
            }
            let drawn = m.grid_for(*r, inset);
            t.observe_drawn_grid(drawn, now);
            let mirror = t.pane.terminal().map_or((0, 0), |term| (term.cols().unwrap_or(0), term.rows().unwrap_or(0)));
            let mut wake = None;
            if previewable
                && drawn.0 > 0
                && drawn.1 > 0
                && t.resize_preview.episode.showing(now, drawn, mirror)
                && resize_preview::eligible(&t)
            {
                #[cfg(feature = "terminal-bench")]
                let _timer = crate::terminal_bench::Phase::Refresh.start();
                let step = t.prepare_resize_preview(now, &mut encode);
                wakes.again |= step.again;
                wake = step.wake;
                if let Some(distance) = t.resize_preview.rebuild_distance(drawn, cell_px) {
                    let unfocused = focused.as_deref() != Some(block.as_str());
                    rebuilds.push(((unfocused, Reverse(distance)), i, drawn));
                }
            } else {
                t.clear_resize_preview();
            }
            grids.push((i, inset, stamp, wake));
        }

        rebuilds.sort_by_key(|&(priority, _, _)| priority);
        wakes.again |= rebuilds.len() > REBUILDS_PER_FRAME;
        for (_, i, drawn) in rebuilds.into_iter().take(REBUILDS_PER_FRAME) {
            #[cfg(feature = "terminal-bench")]
            let _timer = crate::terminal_bench::Phase::Refresh.start();
            let block = &self.surface.painted[i].0;
            let mut t = self.terminals.present(block).expect("mirror retained from painted-grid preparation");
            t.rebuild_resize_preview(drawn, cell_px);
        }

        for (i, inset, stamp, wake) in grids {
            let (block, r) = &self.surface.painted[i];
            let t = self.terminals.get(block).expect("mirror retained from painted-grid preparation");
            let preview = if interactive { t.resize_preview.term() } else { None };
            let projected = preview.is_some();
            if projected {
                let deadline = t.resize_preview.episode.deadline(now);
                wakes.wake = [wakes.wake, wake, deadline].into_iter().flatten().min();
            }
            let (cols, rows) = match preview {
                Some(preview) => (preview.frame.cols, preview.frame.rows.len()),
                None => (t.frame.cols, t.frame.rows.len()),
            };
            let content = Bounds {
                origin: point(r.origin.x, r.origin.y + px(inset)),
                size: size(r.size.width, (r.size.height - px(inset)).max(px(0.0))),
            };
            let origin = text_origin(m, *r, inset, self.settings.terminal_anchoring);
            let grid = Bounds { origin, size: size(m.cell_w * f32::from(cols), m.line_h * rows as f32) };
            let clip = grid.intersect(&content).intersect(&stage_clip);
            let stamp = stamp.filter(|_| !projected);
            let view = GridView {
                origin,
                clip,
                cell_w: m.cell_w,
                line_h: m.line_h,
                painted_cell_px: cell_px,
                fraction: stamp.map_or(0.0, ViewStamp::fraction),
                stamp,
                link_view: if projected {
                    None
                } else if interactive {
                    t.frame_link_view()
                } else {
                    t.display_link_view()
                },
                projected,
            };
            if let Some(previous) = self.surface.painted_grids.get_mut(block) {
                *previous = view;
            } else {
                self.surface.painted_grids.insert(block.clone(), view);
            }
        }
        wakes
    }

    /// Whether something on `block` reads the mirror's own cells while it
    /// is drawn: Find's and copy mode's marks, a selection or a program
    /// report in progress, and the input method's text at the cursor.
    pub(super) fn resize_preview_blocked(&self, block: &str, focused: Option<&str>) -> bool {
        self.surface.find.as_ref().is_some_and(|f| f.block == block)
            || self.surface.copy.as_ref().is_some_and(|c| c.block == block)
            || self.surface.drag.as_ref().and_then(Drag::selection).is_some_and(|s| s.block == block)
            || matches!(&self.surface.drag, Some(Drag::Report { block: b, .. }) if b == block)
            || (focused == Some(block) && self.surface.marked_text.is_some())
    }

    pub(super) fn aligned_cell_at(&self, block: &str, p: Point<Pixels>) -> Option<PanePoint> {
        // Ghostty's selection autoscroll needs moves outside the pane.
        let grid = self.surface.painted_grids.get(block).filter(|g| !g.projected)?;
        Some(grid.cell(p, false))
    }

    pub(super) fn report_hit_at(&self, block: &str, at: Point<Pixels>) -> Option<MouseHit> {
        self.surface.painted_grids.get(block)?.report_hit(at)
    }

    /// Whether `block` was last drawn from a resize preview. Pointer input
    /// that would name one of its cells ends the preview instead, and the
    /// next event after the mirror's frame is drawn behaves as usual.
    pub(super) fn projected(&self, block: &str) -> bool {
        self.surface.painted_grids.get(block).is_some_and(|g| g.projected)
    }

    pub(super) fn float_resize_enabled(&self, float: &Float) -> bool {
        !float.blocks.is_empty()
            && self.surface.tab_shift.settled()
            && self.surface.tab_fade.settled()
            && float.blocks.iter().all(|b| self.surface.pane_motion.get(b).is_none_or(BoundsSpring::settled))
    }
}

#[cfg(test)]
mod tests;
