//! One Rex terminal as the GUI shows it: the core pane, plus what its rows
//! look like, kept between frames and rebuilt only where libghostty says a
//! row changed.

use std::sync::atomic::{AtomicU64, Ordering};

use ghostty_vt::{
    Terminal,
    render::{CellIteration, CellIterator, CursorVisualStyle, Dirty, Overscan, RowId, RowIteration},
    screen::{CellContentTag, CellWide, Screen, TrackedGridRef},
    style::{PaletteIndex, RgbColor, StyleColor, Underline},
    terminal::{Point, PointCoordinate, PointSpace},
};
use gpui_kit::Hsla;
use rex_core::pane::Pane;

use crate::{images, links, sprites, theme};

mod presentation;
pub(crate) use presentation::{CopyStep, PresentedTerm};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Look {
    pub fg: u32,
    pub bold: bool,
    pub italic: bool,
    pub faint: bool,
    pub underline: bool,
    pub strike: bool,
}

impl Look {
    /// The color text in this look is painted with.
    pub fn color(&self) -> Hsla {
        let mut c = theme::color(self.fg);
        if self.faint {
            c.a = 0.55;
        }
        c
    }
}

/// Text in one look over consecutive cells.
#[derive(Clone, Debug, PartialEq)]
pub struct Span {
    pub col: u16,
    pub cells: u16,
    pub text: String,
    pub look: Look,
    /// A double-width character, painted alone so it gets two cells.
    pub wide: bool,
    /// Where each cell's text starts in `text`; a cell can hold a character
    /// and its combining marks.
    pub starts: Vec<u32>,
}

impl Span {
    /// The sorted row cuts that can split this span.
    pub fn interior_cuts<'a>(&self, cuts: &'a [u16]) -> &'a [u16] {
        if self.wide || self.cells < 2 {
            return &[];
        }
        let first = cuts.partition_point(|&cut| cut <= self.col);
        let inside = cuts[first..].partition_point(|&cut| cut < self.col + self.cells);
        &cuts[first..first + inside]
    }

    /// The text of the span's `i`th cell.
    pub fn cell_text(&self, i: usize) -> &str {
        let start = self.starts.get(i).map_or(self.text.len(), |&s| s as usize);
        let end = self.starts.get(i + 1).map_or(self.text.len(), |&s| s as usize);
        &self.text[start..end]
    }
}

/// A box-drawing or block-element character drawn as a sprite rather than set from
/// the font, so its lines meet the neighbouring cells' edges exactly.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpriteCell {
    pub col: u16,
    pub ch: char,
    pub fg: Hsla,
    pub underline: bool,
    pub strike: bool,
}

/// Start column, width in cells, and resolved RGB.
pub type ColorRun = (u16, u16, u32);

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RowPaint {
    /// Resolved cell paper, excluding the default.
    pub bgs: Vec<ColorRun>,
    /// Non-default ink, including cells that don't draw a glyph.
    pub selection_fgs: Vec<ColorRun>,
    pub wide_leads: Vec<u16>,
    pub spans: Vec<Span>,
    pub sprites: Vec<SpriteCell>,
}

impl RowPaint {
    pub fn bg_at(&self, col: u16) -> Option<u32> {
        let i = self.bgs.partition_point(|&(start, _, _)| start <= col);
        self.bgs[..i].last().filter(|&&(start, len, _)| col < start.saturating_add(len)).map(|&(_, _, rgb)| rgb)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CursorShape {
    Block,
    Bar,
    Underline,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CursorPaint {
    pub col: u16,
    pub row: u16,
    pub shape: CursorShape,
    pub color: Option<u32>,
    pub blinking: bool,
    /// The cell under the cursor holds a double-width character.
    pub wide: bool,
}

/// The first and last selected columns of a row, inclusive.
pub type SelectionSpan = (u16, u16);

#[derive(Clone, Debug, Default)]
pub struct Frame {
    pub fg: u32,
    pub bg: u32,
    pub cols: u16,
    pub alternate_screen: bool,
    pub rows: Vec<RowPaint>,
    pub selection: Vec<Option<SelectionSpan>>,
    /// The row just below the viewport, captured only for fractional paint.
    pub edge: Option<RowPaint>,
    pub edge_selection: Option<SelectionSpan>,
    pub cursor: Option<CursorPaint>,
    /// Kitty graphics placements on screen, in drawing order.
    pub images: Vec<images::Placement>,
}

pub struct Term {
    pub pane: Pane,
    pub frame: Frame,
    /// The last size requested by this client, not the size Rex applied.
    requested: Option<TerminalSize>,
    /// Smooth Terminal Resizing's copy of this pane, which belongs to this
    /// stream: a replaced stream starts without one.
    pub resize_preview: crate::resize_preview::ResizePreview,
    placements: images::Placements,
    row_ids: Vec<RowId>,
    edge_id: RowId,
    overscan: bool,
    frame_dirty: bool,
    fraction: Option<Fraction>,
    edge_unavailable: Option<ViewStamp>,
    view_id: u64,
    output_revision: u64,
    theme_revision: u64,
    /// Bold text in ANSI colors 0 to 7 draws in colors 8 to 15.
    bold_bright: bool,
    painted_rows_revision: u64,
    frame_link_view: Option<PaintedLinkView>,
    display_link_view: Option<LinkViewRevision>,
    frame_link_anchor: Option<TrackedGridRef>,
    frame_link_rows: Vec<Option<links::LinkRowFingerprint>>,
    link_rows_pending: bool,
    pub(crate) display_images_next: Option<u64>,
    #[cfg(feature = "terminal-a11y-lab")]
    pub(crate) a11y_cursor: Option<crate::stage::terminal_a11y::CursorSample>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Geometry {
    resize_serial: u64,
    cols: u16,
    rows: u16,
    width_px: u32,
    height_px: u32,
}

impl Geometry {
    fn of(t: &Terminal, resize_serial: u64) -> Option<Self> {
        Some(Self {
            resize_serial,
            cols: t.cols().ok()?,
            rows: t.rows().ok()?,
            width_px: t.width_px().ok()?,
            height_px: t.height_px().ok()?,
        })
    }
}

struct Fraction {
    rows: f64,
    anchor: TrackedGridRef,
    geometry: Geometry,
}

/// Identity of the terminal view for checking a saved hit transform. The
/// caller also compares the pane's on-screen origin, clip, and cell size.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ViewStamp {
    view_id: u64,
    geometry: Geometry,
    screen: Screen,
    pub top: u64,
    fraction: u32,
}

impl ViewStamp {
    pub fn fractional(self) -> bool {
        self.fraction != 0
    }

    pub fn fraction(self) -> f32 {
        f32::from_bits(self.fraction)
    }

    pub fn same_screen_geometry(self, other: Self) -> bool {
        self.view_id == other.view_id && self.geometry == other.geometry && self.screen == other.screen
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LinkViewRevision {
    instance: u64,
    output: u64,
    painted_rows: u64,
    viewport: u64,
    resize: u64,
}

impl LinkViewRevision {
    fn same_painted_view(self, other: Self) -> bool {
        Self { output: other.output, ..self } == other
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PaintedLinkView {
    revision: LinkViewRevision,
    alternate: bool,
    active_top: u64,
    cols: u16,
    rows: usize,
    exact: bool,
}

impl PaintedLinkView {
    pub(crate) fn is_current(self, term: &Term, fractional: bool, row: i32) -> bool {
        let current = term.link_view_revision();
        if self.revision == current {
            return true;
        }
        if self.exact || fractional || !self.revision.same_painted_view(current) {
            return false;
        }
        let (Some(t), Ok(y)) = (term.pane.terminal(), u16::try_from(row)) else { return false };
        // A viewport pin survives history renumbering, but output can also
        // change the grid size without a server resize.
        if t.active_screen().ok() != Some(if self.alternate { Screen::Alternate } else { Screen::Primary })
            || t.cols().ok() != Some(self.cols)
            || t.rows().ok().map(usize::from) != Some(self.rows)
            || !term.frame_anchor_is_at_top()
        {
            return false;
        }
        // An active row can be edited before entering history. Editing the
        // first active row can also change a wide-wrap spacer just above it.
        let immutable_before = self.active_top.min(active_top(t, self.alternate)).saturating_sub(1);
        term.same_link_rows(t, y, immutable_before, self.cols).is_some()
    }

    pub(crate) fn same_local_viewport(self, term: &Term) -> bool {
        self.revision.viewport == term.pane.viewport_revision()
    }
}

const TOP_CELL: PointCoordinate = PointCoordinate { x: 0, y: 0 };

fn next_view_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

fn hex(c: RgbColor) -> u32 {
    (u32::from(c.r) << 16) | (u32::from(c.g) << 8) | u32::from(c.b)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TerminalSize {
    pub grid: (u16, u16),
    pub cell: (u32, u32),
}

impl Term {
    pub fn new(mut pane: Pane) -> Self {
        images::install_png_decoder();
        pane.set_image_storage_limit(images::STORAGE_LIMIT);
        let placements = images::Placements::new();
        Self {
            pane,
            frame: Frame::default(),
            requested: None,
            resize_preview: Default::default(),
            placements,
            row_ids: Vec::new(),
            edge_id: RowId::default(),
            overscan: false,
            frame_dirty: true,
            fraction: None,
            edge_unavailable: None,
            view_id: next_view_id(),
            output_revision: 0,
            theme_revision: 0,
            bold_bright: false,
            painted_rows_revision: 0,
            frame_link_view: None,
            display_link_view: None,
            frame_link_anchor: None,
            frame_link_rows: Vec::new(),
            link_rows_pending: false,
            display_images_next: None,
            #[cfg(feature = "terminal-a11y-lab")]
            a11y_cursor: None,
        }
    }

    pub(crate) fn requested_grid(&self) -> Option<(u16, u16)> {
        self.requested.map(|size| size.grid)
    }

    pub(crate) fn requested_size(&self) -> Option<TerminalSize> {
        self.requested
    }

    pub(crate) fn record_size_request(&mut self, size: TerminalSize) {
        self.requested = Some(size);
    }

    pub(crate) fn forget_size_request(&mut self) {
        self.requested = None;
    }

    /// Sets this client's local colors, in the `set_theme` arguments' form.
    pub fn set_theme(&mut self, theme: &serde_json::Value) {
        self.pane.set_theme(theme);
        self.theme_revision = self.theme_revision.wrapping_add(1);
    }

    /// Returns whether the frame must be rebuilt, since rows hold resolved colors.
    pub fn set_bold_bright(&mut self, on: bool) -> bool {
        if self.bold_bright == on {
            return false;
        }
        self.bold_bright = on;
        self.frame_dirty = true;
        // A resize preview copies the mirror again and draws it the new way.
        self.theme_revision = self.theme_revision.wrapping_add(1);
        true
    }

    pub(crate) fn bold_bright(&self) -> bool {
        self.bold_bright
    }

    /// What a resize preview copied from this pane depends on.
    pub fn preview_source_key(&self) -> crate::resize_preview::SourceKey {
        crate::resize_preview::SourceKey {
            output: self.output_revision,
            resize: self.pane.resize_serial(),
            viewport: self.pane.viewport_revision(),
            theme: self.theme_revision,
        }
    }

    /// Moves this view by a signed wheel delta in rows, keeping the mirror at
    /// the integer base and retaining only the fraction actually reachable.
    pub fn smooth_scroll(&mut self, dy_rows: f64) {
        self.retry_precise_scroll();
        if !self.precise_ready() {
            return;
        }
        self.validate_fraction();
        let Some(t) = self.pane.terminal().filter(|t| supports_fraction(t)) else { return };
        let (Ok(sb), Some(geometry)) = (t.scrollbar(), Geometry::of(t, self.pane.resize_serial())) else { return };
        if !dy_rows.is_finite() {
            return;
        }
        let max_top = sb.total.saturating_sub(sb.len);
        let fraction = self.fraction.as_ref().map_or(0.0, |f| f.rows);
        let target = (sb.offset as f64 + fraction - dy_rows).clamp(0.0, max_top as f64);
        let base = target.floor() as u64;
        let Ok(delta) = isize::try_from(i128::from(base) - i128::from(sb.offset)) else { return };
        if delta != 0 {
            self.pane.scroll(delta);
        }
        let t = self.pane.terminal().expect("scroll does not replace the terminal");
        let remainder = t.scrollbar().ok().map_or(0.0, |landed| {
            landed_fraction(target, base, landed.offset, landed.total.saturating_sub(landed.len))
        });
        if remainder == 0.0 {
            self.clear_fraction();
        } else if delta == 0
            && let Some(f) = self.fraction.as_mut()
        {
            f.rows = remainder;
        } else if let Ok(anchor) = t.track_grid_ref(Point::Viewport(TOP_CELL)) {
            self.fraction = Some(Fraction { rows: remainder, anchor, geometry });
            self.view_id = next_view_id();
        } else {
            self.clear_fraction();
        }
    }

    /// Aligns the view without moving the base. Refresh before reusing a
    /// frame with an edge, since its images also came from the wider snapshot.
    pub fn clear_fraction(&mut self) {
        if self.fraction.take().is_some() {
            self.frame_dirty = true;
        }
    }

    /// Checks the held row after terminal mutations, without moving the view.
    pub fn validate_fraction(&mut self) -> f32 {
        self.validated_fraction_stamp().map_or(0.0, ViewStamp::fraction)
    }

    pub fn validated_fraction_stamp(&mut self) -> Option<ViewStamp> {
        self.fraction.as_ref()?;
        let stamp = self.view_stamp();
        if stamp.is_none() {
            self.clear_fraction();
        }
        stamp
    }

    /// Compare with the stamp saved at paint time before interpreting a hit.
    /// An invalid anchor has no stamp until `validate_fraction` aligns it.
    pub fn view_stamp(&self) -> Option<ViewStamp> {
        let t = self.pane.terminal()?;
        let geometry = Geometry::of(t, self.pane.resize_serial())?;
        let screen = t.active_screen().ok()?;
        let sb = t.scrollbar().ok()?;
        let mut fraction = 0;
        if let Some(f) = &self.fraction {
            if geometry != f.geometry
                || screen != Screen::Primary
                || t.is_mouse_tracking().ok() != Some(false)
                || sb.offset >= sb.total.saturating_sub(sb.len)
                || f.anchor.snapshot(t).ok()?.is_none()
                || f.anchor.point(PointSpace::Viewport).ok().flatten() != Some(TOP_CELL)
            {
                return None;
            }
            fraction = self.fraction_bits();
        }
        Some(ViewStamp { view_id: self.view_id, geometry, screen, top: sb.offset, fraction })
    }

    pub fn precise_ready(&self) -> bool {
        self.edge_unavailable.is_none()
    }

    pub fn retry_precise_scroll(&mut self) {
        if self.edge_unavailable.is_some()
            && self.pane.terminal().is_some_and(images::fractional_geometry_available)
            && self.edge_unavailable != self.view_stamp()
        {
            self.edge_unavailable = None;
        }
    }

    pub fn fraction_bits(&self) -> u32 {
        self.fraction.as_ref().map_or(0, |f| (f.rows as f32).min(1.0_f32.next_down()).to_bits())
    }

    fn frame_anchor_is_at_top(&self) -> bool {
        self.frame_link_anchor
            .as_ref()
            .is_some_and(|anchor| anchor.point(PointSpace::Viewport).ok().flatten() == Some(TOP_CELL))
    }

    fn same_link_rows(&self, term: &Terminal, at: u16, immutable_before: u64, cols: u16) -> Option<()> {
        let saved = |y| self.frame_link_rows.get(usize::from(y)).copied().flatten();
        let mut y = at;
        while y > 0 && saved(y - 1)?.wraps {
            y -= 1;
        }
        // A new wrap from the preceding row would change the logical line
        // used to resolve a plain URL, even if the clicked row still matches.
        if y > 0
            && u64::from(y - 1) >= immutable_before
            && term
                .grid_ref(Point::Viewport(PointCoordinate { x: 0, y: u32::from(y - 1) }))
                .ok()?
                .row()
                .ok()?
                .is_wrapped()
                .ok()?
        {
            return None;
        }
        loop {
            let painted = saved(y)?;
            if u64::from(y) >= immutable_before && links::LinkRowFingerprint::live(term, y, cols)? != painted {
                return None;
            }
            y += 1;
            if !painted.wraps || usize::from(y) == self.frame_link_rows.len() {
                return Some(());
            }
        }
    }

    pub(crate) fn frame_link_view(&self) -> Option<PaintedLinkView> {
        self.frame_link_view
    }

    pub(crate) fn display_link_view(&self) -> Option<PaintedLinkView> {
        Some(PaintedLinkView {
            revision: self.display_link_view?,
            // Parked paints don't own the interactive row anchor. Any intervening
            // output invalidates their link hit until their next paint.
            exact: true,
            alternate: self.frame.alternate_screen,
            active_top: 0,
            cols: self.frame.cols,
            rows: self.frame.rows.len(),
        })
    }

    /// Changes when the mirror is replaced or resized.
    pub(crate) fn grid_identity(&self) -> (u64, u64) {
        (self.view_id, self.pane.resize_serial())
    }

    pub(crate) fn link_view_revision(&self) -> LinkViewRevision {
        LinkViewRevision {
            instance: self.view_id,
            output: self.output_revision,
            painted_rows: self.painted_rows_revision,
            viewport: self.pane.viewport_revision(),
            resize: self.pane.resize_serial(),
        }
    }

    pub fn after_output(&mut self) {
        self.output_revision = self.output_revision.wrapping_add(1);
        if self.edge_unavailable.is_some() && self.pane.terminal().is_some_and(images::fractional_geometry_available) {
            self.edge_unavailable = None;
        }
        self.validate_fraction();
    }

    /// Brings the frame up to date with the terminal. If the fractional edge
    /// can't be drawn, keep the integer base and use the ordinary frame.
    pub fn refresh(&mut self) {
        let fractional = self.validate_fraction() > 0.0;
        if !self.refresh_frame(fractional, true) && fractional {
            self.clear_fraction();
            // Don't repeatedly turn sub-row deltas into whole steps when
            // the base still has no usable edge. Retry after output or a
            // real viewport change supplies a fresh snapshot.
            self.edge_unavailable = self.view_stamp();
            self.refresh_frame(false, true);
        }
    }

    pub(crate) fn refresh_display_frame(&mut self, now_ms: u64) {
        self.display_images_next = self.pane.tick_images(now_ms);
        // A display-only window uses aligned rows. Do not alter Main's fraction
        // or the row fingerprints and anchor used by its last-painted hits.
        self.refresh_frame(false, false);
    }

    #[cfg(feature = "terminal-a11y-lab")]
    pub(crate) fn a11y_generations(&self) -> (u64, u64) {
        (self.view_id, self.output_revision)
    }

    fn refresh_frame(&mut self, fractional: bool, interactive: bool) -> bool {
        #[cfg(feature = "terminal-a11y-lab")]
        if interactive {
            self.a11y_cursor = None;
        }
        let frame = &mut self.frame;
        if !fractional && frame.edge.take().is_some() {
            frame.edge_selection = None;
            frame.cursor = frame.cursor.filter(|c| usize::from(c.row) < frame.rows.len());
            self.edge_id = RowId::default();
        }
        let rebuilt = self
            .pane
            .with_render(|term, render, rows, cells| {
                let alternate = term.active_screen().ok() == Some(Screen::Alternate);
                let mut rows_changed = frame.alternate_screen != alternate;
                frame.alternate_screen = alternate;
                if self.overscan != fractional {
                    if render.set_overscan(Overscan { above: 0, below: u16::from(fractional) }).is_err() {
                        return false;
                    }
                    self.overscan = fractional;
                }
                let Ok(snap) = render.update(term) else { return false };
                #[cfg(feature = "terminal-a11y-lab")]
                if interactive {
                    // Cursor paint can be absent even when the snapshot reports password input.
                    self.a11y_cursor = snap.cursor().ok().map(|c| crate::stage::terminal_a11y::CursorSample {
                        password: c.password_input,
                        visible: c.visible,
                        alternate,
                    });
                }
                if fractional {
                    if !snap.overscan().is_ok_and(|o| o.below == 1)
                        || !self.placements.collect_fractional(term, &snap, &mut frame.images)
                    {
                        return false;
                    }
                } else {
                    self.placements.collect(term, &snap, &mut frame.images);
                }
                let full = self.frame_dirty
                    || (interactive && self.link_rows_pending)
                    || snap.dirty().map_or(true, |d| d == Dirty::Full);
                let mut recolored = false;
                let mut bright = None;
                if let Ok(colors) = snap.colors() {
                    // The palette includes OSC 4 changes, so the bright color is the one the
                    // program set for that index.
                    bright = self.bold_bright.then(|| std::array::from_fn(|i| hex(colors.palette[i + 8])));
                    // OSC 10/11 overrides live on the terminal; the snapshot supplies fallbacks.
                    let fg = term.fg_color().ok().flatten().map_or_else(|| hex(colors.foreground), hex);
                    let bg = term.bg_color().ok().flatten().map_or_else(|| hex(colors.background), hex);
                    // Rows hold resolved colors, so new defaults redraw them all.
                    recolored = (fg, bg) != (frame.fg, frame.bg);
                    frame.fg = fg;
                    frame.bg = bg;
                }
                let (Ok(height), Ok(width)) = (snap.rows().map(usize::from), snap.cols()) else { return false };
                let rebuild_all =
                    full || recolored || rows_changed || frame.rows.len() != height || frame.cols != width;
                rows_changed |= rebuild_all;
                frame.cols = width;
                frame.rows.resize(height, RowPaint::default());
                frame.selection.resize(height, None);
                frame.selection.fill(None);
                self.row_ids.resize(height, RowId::default());
                if interactive {
                    self.frame_link_rows.resize(height, None);
                }
                let Ok(mut it) = rows.update(&snap) else { return false };
                let mut saw_edge = false;
                while let Some(row) = it.next() {
                    let Some(y) = row.viewport_y().ok().and_then(|y| usize::try_from(y).ok()) else { continue };
                    let id = row.id().unwrap_or_default();
                    let selection = || row.selection().ok().flatten().map(|s| (s.start_x, s.end_x));
                    let changed =
                        |previous| rebuild_all || id.is_none() || id != previous || row.dirty().unwrap_or(true);
                    if y < height {
                        frame.selection[y] = selection();
                        if changed(self.row_ids[y]) {
                            rows_changed = true;
                            let (paint, link) = build_row(
                                row,
                                cells,
                                Ink { fg: frame.fg, bg: frame.bg, bright },
                                interactive.then_some((term, y as u32)),
                            )
                            .unwrap_or_default();
                            frame.rows[y] = paint;
                            if interactive {
                                self.frame_link_rows[y] = link;
                            } else {
                                self.link_rows_pending = true;
                            }
                            self.row_ids[y] = id;
                            let _ = row.set_dirty(false);
                        }
                    } else if fractional && y == height {
                        if frame.edge.is_none() || changed(self.edge_id) {
                            rows_changed = true;
                            let Some((edge, _)) =
                                build_row(row, cells, Ink { fg: frame.fg, bg: frame.bg, bright }, None)
                            else {
                                return false;
                            };
                            frame.edge = Some(edge);
                            self.edge_id = id;
                            let _ = row.set_dirty(false);
                        }
                        frame.edge_selection = selection();
                        saw_edge = true;
                    }
                }
                if fractional && !saw_edge {
                    return false;
                }
                frame.cursor = snap.cursor().ok().and_then(|c| {
                    if !c.visible {
                        return None;
                    }
                    let (col, row) = if let Some(vp) = c.viewport {
                        (vp.x, vp.y)
                    } else if saw_edge {
                        let sb = term.scrollbar().ok()?;
                        let from_base = sb.total.checked_sub(sb.len)?.checked_sub(sb.offset)?;
                        let y = from_base + u64::from(term.cursor_y().ok()?);
                        if y != height as u64 {
                            return None;
                        }
                        (term.cursor_x().ok()?, u16::try_from(y).ok()?)
                    } else {
                        return None;
                    };
                    let shape = match c.visual_style {
                        CursorVisualStyle::Bar => CursorShape::Bar,
                        CursorVisualStyle::Underline => CursorShape::Underline,
                        _ => CursorShape::Block,
                    };
                    let paint =
                        if usize::from(row) == height { frame.edge.as_ref() } else { frame.rows.get(usize::from(row)) };
                    let wide = paint.is_some_and(|r| r.spans.iter().any(|s| s.wide && s.col == col));
                    Some(CursorPaint {
                        col,
                        row,
                        shape,
                        color: snap.cursor_color().ok().flatten().map(hex),
                        blinking: c.blinking,
                        wide,
                    })
                });
                if interactive {
                    if rows_changed {
                        self.painted_rows_revision = self.painted_rows_revision.wrapping_add(1);
                    }
                    self.link_rows_pending = false;
                }
                let _ = snap.set_dirty(Dirty::Clean);
                true
            })
            .unwrap_or(false);
        self.frame_dirty = !rebuilt;
        if interactive {
            self.update_frame_link_view(rebuilt);
        }
        self.display_link_view = rebuilt.then(|| self.link_view_revision());
        rebuilt
    }

    fn update_frame_link_view(&mut self, rebuilt: bool) {
        if !rebuilt {
            self.frame_link_view = None;
            self.frame_link_anchor = None;
            return;
        }
        let revision = self.link_view_revision();
        let alternate = self.frame.alternate_screen;
        let active_top = self.pane.terminal().map_or(0, |t| active_top(t, alternate));
        let previous = self.frame_link_view.replace(PaintedLinkView {
            revision,
            alternate,
            active_top,
            cols: self.frame.cols,
            rows: self.frame.rows.len(),
            exact: false,
        });
        if self.frame_link_anchor.is_none()
            || previous.is_none_or(|view| {
                view.alternate != alternate
                    || (!view.revision.same_painted_view(revision) && !self.frame_anchor_is_at_top())
            })
        {
            self.frame_link_anchor =
                self.pane.terminal().and_then(|t| t.track_grid_ref(Point::Viewport(TOP_CELL)).ok());
        }
    }
}

/// First active row's viewport coordinate (possibly below the viewport).
fn active_top(t: &Terminal, alternate: bool) -> u64 {
    if alternate {
        return 0;
    }
    t.scrollbar().ok().and_then(|bar| bar.total.checked_sub(bar.len)?.checked_sub(bar.offset)).unwrap_or(0)
}

fn supports_fraction(t: &Terminal) -> bool {
    t.active_screen().ok() == Some(Screen::Primary) && t.is_mouse_tracking().ok() == Some(false)
}

fn landed_fraction(target: f64, base: u64, landed: u64, max_top: u64) -> f64 {
    if landed == base && base < max_top { target.fract() } else { 0.0 }
}

/// The character of a cell that holds exactly one, with no combining marks.
fn single_char(text: &str) -> Option<char> {
    let mut chars = text.chars();
    let ch = chars.next()?;
    chars.next().is_none().then_some(ch)
}

/// The colors a row resolves its cells against.
#[derive(Clone, Copy)]
struct Ink {
    fg: u32,
    bg: u32,
    /// Palette colors 8 to 15, when bold text uses bright colors.
    bright: Option<[u32; 8]>,
}

#[derive(Clone, Copy)]
struct CellPaint {
    look: Look,
    bg: Option<u32>,
    invisible: bool,
}

impl CellPaint {
    fn resolve(c: &CellIteration<'_>, ink: Ink, placeholder: bool) -> Self {
        let style = c.style().ok();
        let mut fg = c.fg_color().ok().flatten().map_or(ink.fg, hex);
        let mut bg = c.bg_color().ok().flatten().map(hex);
        // Brighten before the inverse swap, so bold inverse text gets a bright paper.
        if !placeholder
            && let (Some(bright), Some(s)) = (ink.bright, style)
            && s.bold
            && let StyleColor::Palette(PaletteIndex(i @ 0..=7)) = s.fg_color
        {
            fg = bright[usize::from(i)];
        }
        // The placeholder's foreground is an image ID, not a paint color.
        if !placeholder && style.is_some_and(|s| s.inverse) {
            let under = bg.unwrap_or(ink.bg);
            bg = Some(fg);
            fg = under;
        }
        Self {
            look: Look {
                fg,
                bold: style.is_some_and(|s| s.bold),
                italic: style.is_some_and(|s| s.italic),
                faint: style.is_some_and(|s| s.faint),
                underline: style.is_some_and(|s| s.underline != Underline::None),
                strike: style.is_some_and(|s| s.strikethrough),
            },
            bg,
            invisible: placeholder || style.is_some_and(|s| s.invisible),
        }
    }
}

fn push_color_run(runs: &mut Vec<ColorRun>, col: u16, width: u16, rgb: u32) {
    match runs.last_mut() {
        Some((start, len, color)) if *color == rgb && *start + *len == col => *len += width,
        _ => runs.push((col, width, rgb)),
    }
}

fn build_row(
    row: &RowIteration<'_>,
    cells: &mut CellIterator,
    ink: Ink,
    link_row: Option<(&Terminal, u32)>,
) -> Option<(RowPaint, Option<links::LinkRowFingerprint>)> {
    let mut out = RowPaint::default();
    let mut fingerprint = link_row.and_then(|_| links::LinkRowHasher::new(row.raw_row().ok()?));
    let mut it = cells.update(row).ok()?;
    let mut x: u16 = 0;
    let mut text = String::new();
    let mut previous = None;
    while let Some(c) = it.next() {
        let raw = c.raw_cell().ok();
        let wide = raw.and_then(|r| r.wide().ok()).unwrap_or(CellWide::Narrow);
        if matches!(wide, CellWide::SpacerTail | CellWide::SpacerHead) {
            x += 1;
            continue;
        }
        let width: u16 = if wide == CellWide::Wide { 2 } else { 1 };
        let tag = raw.and_then(|r| r.content_tag().ok());
        text.clear();
        match tag {
            Some(CellContentTag::Codepoint) => {
                if let Some(ch) = raw.and_then(|r| r.codepoint().ok()).and_then(char::from_u32).filter(|&c| c != '\0') {
                    text.push(ch);
                }
            }
            Some(CellContentTag::BgColorPalette | CellContentTag::BgColorRgb) => {}
            _ => {
                let _ = c.graphemes_utf8(&mut text);
            }
        }
        if let Some(hash) = &mut fingerprint
            && hash
                .push(x, width, &text, raw, || {
                    let (term, y) = link_row?;
                    term.grid_ref(Point::Viewport(PointCoordinate { x, y })).ok()
                })
                .is_none()
        {
            fingerprint = None;
        }
        let placeholder = text.starts_with('\u{10eeee}');
        // Style IDs belong to a page. Within one row, text with the same
        // ID has the same resolved ink and paper. Background-only cells
        // can carry their own color outside the style table.
        let id = match tag {
            Some(CellContentTag::Codepoint | CellContentTag::CodepointGrapheme) if !placeholder => {
                raw.and_then(|r| r.style_id().ok())
            }
            _ => None,
        };
        let paint = match (id, previous) {
            (Some(id), Some((last, paint))) if id == last => paint,
            _ => {
                let paint = CellPaint::resolve(c, ink, placeholder);
                previous = id.map(|id| (id, paint));
                paint
            }
        };
        let look = paint.look;
        if let Some(bg) = paint.bg {
            push_color_run(&mut out.bgs, x, width, bg);
        }
        if !placeholder && look.fg != ink.fg {
            push_color_run(&mut out.selection_fgs, x, width, look.fg);
        }
        if width == 2 {
            out.wide_leads.push(x);
        }
        let blank = text.is_empty() || text == " ";
        // A wide character's second cell comes next as a spacer, which
        // advances past it.
        if paint.invisible || (blank && !look.underline && !look.strike) {
            x += 1;
            continue;
        }
        // Sprites are shapes, not text: they take the cell and never join a run, so the
        // text either side keeps its own starting column.
        if width == 1
            && let Some(ch) = single_char(&text)
            && sprites::Sprite::lookup(ch).is_some()
        {
            out.sprites.push(SpriteCell {
                col: x,
                ch,
                fg: look.color(),
                underline: look.underline,
                strike: look.strike,
            });
            x += 1;
            continue;
        }
        if blank {
            text.clear();
            text.push(' ');
        }
        let joins = |s: &Span| !s.wide && width == 1 && s.look == look && s.col + s.cells == x;
        match out.spans.last_mut() {
            Some(s) if joins(s) => {
                s.starts.push(s.text.len() as u32);
                s.text.push_str(&text);
                s.cells += 1;
            }
            _ => out.spans.push(Span {
                col: x,
                cells: width,
                text: text.clone(),
                look,
                wide: width == 2,
                starts: vec![0],
            }),
        }
        x += 1;
    }
    Some((out, fingerprint.map(links::LinkRowHasher::finish)))
}

#[cfg(test)]
mod tests;
