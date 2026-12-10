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
mod tests {
    use ghostty_vt::{Terminal, snapshot, terminal::Options};

    use super::*;

    const VIRTUAL_IMAGE: &[u8] = b"\x1b_Ga=T,f=24,s=2,v=2,i=42,U=1,c=2,r=2,q=2;////////////////\x1b\\";

    #[test]
    fn frame_tracks_screen_size_and_resolved_edge_paper() {
        let mut t = term(b"\x1b[48;2;18;52;86m \x1b[m");
        let original = t.frame.bg;
        assert!(!t.frame.alternate_screen);
        assert_eq!((t.frame.cols, t.frame.rows.len()), (12, 3));
        assert_eq!(t.frame.rows[0].bgs, [(0, 1, 0x123456)]);
        assert!(t.frame.rows[0].spans.is_empty());

        let alt = "\x1b[?1049h\x1b]11;#123456\x1b\\\x1b[H\x1b[38;2;171;205;239;7m界\x1b[m\x1b[48;2;18;52;86m \x1b[m";
        t.pane.feed(alt.as_bytes());
        assert_eq!(t.pane.terminal().unwrap().bg_color().unwrap(), Some(RgbColor { r: 0x12, g: 0x34, b: 0x56 }));
        t.refresh();
        t.refresh(); // A clean render snapshot still describes the alternate screen.
        assert!(t.frame.alternate_screen);
        assert_eq!(t.frame.bg, 0x123456);
        assert_eq!(t.frame.rows[0].bgs, [(0, 2, 0xabcdef), (2, 1, 0x123456)]);
        assert_eq!(t.frame.rows[0].spans[0].cells, 2);
        assert_eq!(t.frame.rows[0].spans[0].look.fg, 0x123456);

        t.pane.feed(b"\x1b]111\x1b\\\x1b[?1049l");
        t.refresh();
        assert!(!t.frame.alternate_screen);
        assert_eq!(t.frame.bg, original);
        assert_eq!(t.frame.rows[0].bgs, [(0, 1, 0x123456)]);
    }

    #[test]
    fn osc_10_recolors_cached_default_ink_and_inverse_paper_until_reset() {
        let mut t = term(b"A\x1b[38;2;1;2;3mB\x1b[m\r\n\x1b[7mI\x1b[m\r\n\xe2\x94\x80");
        let original = t.frame.fg;
        for (sequence, fg) in [(b"\x1b]10;#765432\x1b\\".as_slice(), 0x765432), (b"\x1b]110\x1b\\", original)] {
            // No text is written; the existing glyphs must be repainted on
            // rows that would otherwise stay cached.
            t.pane.feed(sequence);
            t.refresh();
            assert_eq!(t.frame.fg, fg);
            assert_eq!(t.frame.rows[0].spans[0].look.fg, fg);
            assert_eq!(t.frame.rows[0].spans[1].look.fg, 0x010203);
            assert_eq!(t.frame.rows[1].bgs, [(0, 1, fg)]);
            assert_eq!(t.frame.rows[2].sprites[0].fg, theme::color(fg));
        }
    }

    fn terminal(bytes: &[u8]) -> Terminal {
        let mut t = Terminal::new(Options { cols: 12, rows: 3, max_scrollback: 1 << 20 }).unwrap();
        t.resize(12, 3, 10, 10).unwrap();
        t.vt_write(bytes);
        t
    }

    /// A pane mirroring a local terminal fed `bytes`, without a server.
    fn term(bytes: &[u8]) -> Term {
        let mut term = Term::new(Pane::for_terminal(terminal(bytes)).unwrap());
        term.refresh();
        term
    }

    const HISTORY: &[u8] = b"zero\r\none\r\ntwo\r\nthree\r\nfour\r\nfive";

    #[test]
    fn fractional_scroll_reverses_across_rows_and_clamps_at_both_ends() {
        let mut t = term(HISTORY);
        let live = t.view_stamp().unwrap().top;
        assert!(live >= 3);
        assert!(t.frame.edge.is_none());
        t.smooth_scroll(0.25);
        assert_eq!(t.view_stamp().unwrap().top, live - 1);
        assert_eq!(t.validate_fraction(), 0.75);
        t.smooth_scroll(1.0);
        assert_eq!(t.view_stamp().unwrap().top, live - 2);
        assert_eq!(t.validate_fraction(), 0.75);
        t.smooth_scroll(-1.125);
        assert_eq!(t.view_stamp().unwrap().top, live - 1);
        assert_eq!(t.validate_fraction(), 0.875);
        t.smooth_scroll(-0.125);
        assert_eq!(t.view_stamp().unwrap().top, live);
        assert_eq!(t.validate_fraction(), 0.0);

        t.smooth_scroll(f64::MAX);
        assert_eq!(t.view_stamp().unwrap().top, 0);
        assert_eq!(t.validate_fraction(), 0.0);
        t.smooth_scroll(-0.25);
        assert_eq!(t.view_stamp().unwrap().top, 0);
        assert_eq!(t.validate_fraction(), 0.25);
        t.smooth_scroll(0.25);
        assert_eq!(t.validate_fraction(), 0.0);
        t.smooth_scroll(-f64::MAX);
        assert_eq!(t.view_stamp().unwrap().top, live);
        assert_eq!(t.validate_fraction(), 0.0);
    }

    #[test]
    fn no_history_or_partial_landing_keeps_no_fraction() {
        let mut t = term(b"one row");
        t.smooth_scroll(0.5);
        t.refresh();
        assert_eq!(t.validate_fraction(), 0.0);
        assert!(t.frame.edge.is_none());
        assert_eq!(landed_fraction(3.5, 3, 2, 10), 0.0);
        assert_eq!(landed_fraction(3.5, 3, 3, 3), 0.0);
        assert_eq!(landed_fraction(3.5, 3, 3, 10), 0.5);
    }

    #[test]
    fn fractional_edge_is_the_selected_styled_row_the_next_step_reveals() {
        let mut t = term("zero\r\none\r\ntwo\r\nthree\r\nfour\r\n\x1b[4;44m漢─end\x1b[0m".as_bytes());
        assert!(t.pane.select_all());
        t.refresh();
        let live_rows = t.frame.rows.clone();
        let live_selection = t.frame.selection.clone();
        let live_cursor = t.frame.cursor.unwrap();

        t.smooth_scroll(0.25);
        t.refresh();
        assert_eq!(t.validate_fraction(), 0.75);
        assert_eq!(t.frame.rows.len(), 3);
        assert_eq!(t.frame.selection.len(), 3);
        assert_eq!(t.frame.rows[1..], live_rows[..2]);
        assert_eq!(t.frame.selection[1..], live_selection[..2]);
        assert_eq!(t.frame.edge.as_ref(), live_rows.last());
        assert_eq!(t.frame.edge_selection, live_selection[2]);
        assert!(t.frame.edge_selection.is_some());
        assert_eq!(t.frame.cursor, Some(CursorPaint { row: 3, ..live_cursor }));
        let edge = t.frame.edge.as_ref().unwrap();
        assert!(edge.spans[0].wide && edge.spans[0].look.underline);
        assert_eq!((edge.sprites[0].ch, edge.sprites[0].underline), ('─', true));
        assert!(!edge.bgs.is_empty());

        t.smooth_scroll(1.0);
        t.refresh();
        assert_eq!(t.frame.rows[0].spans[0].text, "one");
        assert_eq!(t.frame.edge.as_ref(), live_rows.get(1));
        t.smooth_scroll(-1.0);
        t.refresh();
        assert_eq!(t.frame.rows[0].spans[0].text, "two");
        assert_eq!(t.frame.edge.as_ref(), live_rows.last());
        t.smooth_scroll(-0.25);
        t.refresh();
        assert_eq!(t.frame.rows, live_rows);
        assert_eq!(t.frame.selection, live_selection);
        assert!(t.frame.edge.is_none() && t.frame.edge_selection.is_none());
    }

    #[test]
    fn fractions_are_per_term_and_expire_on_mode_or_stream_resize() {
        let mut a = term(HISTORY);
        let mut b = term(HISTORY);
        a.smooth_scroll(0.25);
        b.smooth_scroll(0.5);
        let stamp = a.view_stamp();
        a.refresh();
        a.pane.feed(b"\x1b_rex1;0;{\"type\":\"resize\",\"cols\":12,\"rows\":3,\"cell_width_px\":10,\"cell_height_px\":10}\x1b\\");
        assert_eq!(a.validate_fraction(), 0.0);
        assert!(a.frame_dirty);
        assert_ne!(a.view_stamp(), stamp);
        a.refresh();
        assert!(a.frame.edge.is_none());
        assert_eq!(b.validate_fraction(), 0.5);
        b.pane.feed_local(b"\x1b[?1000h");
        assert_eq!(b.validate_fraction(), 0.0);
        b.smooth_scroll(0.5);
        assert_eq!(b.validate_fraction(), 0.0);
        a.smooth_scroll(0.25);
        assert!(a.validate_fraction() > 0.0);
        a.pane.feed_local(b"\x1b[?1049h");
        assert_eq!(a.validate_fraction(), 0.0);
    }

    #[test]
    fn a_saved_fractional_stamp_rejects_a_new_base_or_terminal() {
        let mut t = term(HISTORY);
        t.smooth_scroll(0.5);
        t.refresh();
        let painted = t.view_stamp().unwrap();
        let mut replacement = term(HISTORY);
        replacement.smooth_scroll(0.5);
        assert_eq!(replacement.view_stamp().unwrap().top, painted.top);
        assert_ne!(replacement.view_stamp(), Some(painted));

        t.pane.scroll(-1);
        assert_eq!(t.view_stamp(), None);
        assert_eq!(t.validate_fraction(), 0.0);
        assert!(t.frame_dirty);
        t.refresh();
        assert!(t.frame.edge.is_none());
    }

    #[test]
    fn a_history_anchor_survives_output_but_expires_when_evicted() {
        let mut tty = Terminal::new(Options { cols: 12, rows: 3, max_scrollback: 128 << 10 }).unwrap();
        tty.resize(12, 3, 10, 10).unwrap();
        tty.vt_write(HISTORY);
        let mut t = Term::new(Pane::for_terminal(tty).unwrap());
        t.smooth_scroll(f64::MAX);
        t.smooth_scroll(-0.25);
        t.refresh();
        let held = t.frame.rows.clone();
        let stamp = t.view_stamp();
        t.pane.feed_local(b"\r\nsix\r\nseven");
        t.refresh();
        assert_eq!(t.frame.rows, held);
        assert_eq!(t.validate_fraction(), 0.25);
        assert_eq!(t.view_stamp(), stamp);

        t.pane.feed_local(&b"replacement\r\n".repeat(20_000));
        assert_eq!(t.validate_fraction(), 0.0);
        assert_ne!(t.view_stamp(), stamp);
        t.refresh();
        assert_ne!(t.frame.rows, held);
        assert!(t.frame.edge.is_none());
    }

    #[test]
    fn image_without_cell_pixels_aligns_without_reapplying_the_wheel_delta() {
        let mut tty = Terminal::new(Options { cols: 12, rows: 3, max_scrollback: 1 << 20 }).unwrap();
        tty.vt_write(HISTORY);
        tty.vt_write(b"\x1b[2;1H\x1b_Ga=T,f=24,s=2,v=2,i=42,c=1,r=1,q=2;////////////////\x1b\\");
        let mut t = Term::new(Pane::for_terminal(tty).unwrap());
        t.pane.scroll(-1);
        t.refresh();
        let aligned_images = t.frame.images.clone();
        assert_eq!(aligned_images.len(), 1);
        t.pane.scroll_to_bottom();

        t.smooth_scroll(0.5);
        let base = t.view_stamp().unwrap().top;
        assert_eq!(t.validate_fraction(), 0.5);
        t.refresh();
        assert_eq!(t.validate_fraction(), 0.0);
        assert_eq!(t.view_stamp().unwrap().top, base);
        assert!(t.frame.edge.is_none());
        assert_eq!(t.frame.images, aligned_images);
        assert!(!t.precise_ready());
        t.pane.feed_local(b"more");
        t.after_output();
        assert!(!t.precise_ready(), "unrelated output cannot supply missing cell pixels");
        t.smooth_scroll(0.5);
        assert_eq!(t.view_stamp().unwrap().top, base);
        t.pane.feed(b"\x1b_rex1;0;{\"type\":\"resize\",\"cols\":12,\"rows\":3,\"cell_width_px\":10,\"cell_height_px\":10}\x1b\\");
        t.after_output();
        assert!(t.precise_ready());
        t.smooth_scroll(-0.5);
        t.refresh();
        assert_eq!(t.validate_fraction(), 0.5);
        assert!(t.frame.edge.is_some());
    }

    #[test]
    fn palette_only_changes_recolor_cached_indexed_ink_and_paper() {
        let mut t = term(b"\x1b[38;5;255;48;5;21mX");
        let colors = |t: &Term| {
            let row = &t.frame.rows[0];
            assert_eq!(row.selection_fgs, [(0, 1, row.spans[0].look.fg)]);
            (row.spans[0].look.fg, row.bgs[0].2)
        };
        assert_eq!(colors(&t), (0xeeeeee, 0x0000ff));
        t.pane.set_theme(&serde_json::json!({"palette": ["21=#abcdef", "255=#123456"]}));
        t.refresh();
        assert_eq!(colors(&t), (0x123456, 0xabcdef));
        t.pane.feed_local(b"\x1b]4;255;#4280ae\x1b\\");
        t.pane.set_theme(&serde_json::json!({"palette": ["1=#ff0000"]}));
        t.refresh();
        assert_eq!(colors(&t), (0x4280ae, 0x0000ff));
        t.pane.feed_local(b"\x1b]104;255\x1b\\");
        t.refresh();
        assert_eq!(colors(&t), (0xeeeeee, 0x0000ff));
    }

    #[test]
    fn selection_ink_caches_styled_blanks_and_wide_leads_and_tracks_osc() {
        let mut t = term("a\x1b[38;5;25m  漢\x1b[0;7m \x1b[0;48;2;1;2;3m\x1b[X".as_bytes());
        let row = &t.frame.rows[0];
        assert_eq!(row.wide_leads, [3]);
        assert_eq!(row.selection_fgs, [(1, 4, 0x005faf), (5, 1, t.frame.bg)]);
        assert_eq!(row.bgs, [(5, 1, t.frame.fg), (6, 1, 0x010203)]);
        assert_eq!(row.spans.iter().map(|s| s.col).collect::<Vec<_>>(), [0, 3]);

        t.pane.feed_local(b"\x1b]4;25;#112233\x1b\\");
        t.refresh();
        assert_eq!(t.frame.rows[0].selection_fgs, [(1, 4, 0x112233), (5, 1, t.frame.bg)]);
        t.pane.feed_local(b"\x1b]10;#445566\x1b\\\x1b]11;#778899\x1b\\");
        t.refresh();
        assert_eq!((t.frame.fg, t.frame.bg), (0x445566, 0x778899));
        assert_eq!(t.frame.rows[0].selection_fgs, [(1, 4, 0x112233), (5, 1, 0x778899)]);
        assert_eq!(t.frame.rows[0].bgs, [(5, 1, 0x445566), (6, 1, 0x010203)]);
    }

    #[test]
    fn styled_text_becomes_spans_and_backgrounds() {
        let t = term(b"ab\x1b[1;31mcd\x1b[0m \x1b[44mx\x1b[0m");
        let row = &t.frame.rows[0];
        let texts: Vec<(&str, u16, bool)> = row.spans.iter().map(|s| (s.text.as_str(), s.col, s.look.bold)).collect();
        assert_eq!(texts, vec![("ab", 0, false), ("cd", 2, true), ("x", 5, false)]);
        assert_ne!(row.spans[1].look.fg, row.spans[0].look.fg);
        assert_eq!(row.bgs.len(), 1);
        assert_eq!((row.bgs[0].0, row.bgs[0].1), (5, 1));
    }

    #[test]
    fn a_change_of_color_or_style_ends_a_span_so_no_ligature_crosses_it() {
        let t = term(b"-\x1b[31m>\x1b[0m=\x1b[1m>");
        let texts: Vec<&str> = t.frame.rows[0].spans.iter().map(|s| s.text.as_str()).collect();
        assert_eq!(texts, vec!["-", ">", "=", ">"]);
    }

    #[test]
    fn only_cuts_inside_a_span_reach_the_shaper() {
        let t = term("a\x1b[31m->x\x1b[0m漢b".as_bytes());
        let row = &t.frame.rows[0];
        let cuts = [0, 1, 2, 4, 5, 6];
        assert!(row.spans[0].interior_cuts(&cuts).is_empty());
        assert_eq!(row.spans[1].interior_cuts(&cuts), [2]);
        assert!(row.spans[2].interior_cuts(&cuts).is_empty());
        assert!(row.spans[3].interior_cuts(&cuts).is_empty());
    }

    #[test]
    fn a_wide_character_takes_two_cells_alone() {
        let t = term("a漢b".as_bytes());
        let spans: Vec<(&str, u16, u16, bool)> =
            t.frame.rows[0].spans.iter().map(|s| (s.text.as_str(), s.col, s.cells, s.wide)).collect();
        assert_eq!(spans, vec![("a", 0, 1, false), ("漢", 1, 2, true), ("b", 3, 1, false)]);
    }

    #[test]
    fn a_cell_keeps_its_combining_marks() {
        let t = term("ae\u{301}x".as_bytes());
        let span = &t.frame.rows[0].spans[0];
        assert_eq!((span.cell_text(0), span.cell_text(1), span.cell_text(2)), ("a", "e\u{301}", "x"));
    }

    #[test]
    fn box_and_block_glyphs_become_sprites() {
        let t = term("a─█b".as_bytes());
        let row = &t.frame.rows[0];
        let spans: Vec<(&str, u16, u16)> = row.spans.iter().map(|s| (s.text.as_str(), s.col, s.cells)).collect();
        assert_eq!(spans, vec![("a", 0, 1), ("b", 3, 1)]);
        let cells: Vec<(u16, char)> = row.sprites.iter().map(|s| (s.col, s.ch)).collect();
        assert_eq!(cells, vec![(1, '─'), (2, '█')]);
        assert_eq!(row.sprites[0].fg, theme::color(t.frame.fg));
    }

    #[test]
    fn sprites_leave_the_text_around_them_on_its_columns() {
        let t = term("a┼b╭c".as_bytes());
        let row = &t.frame.rows[0];
        let spans: Vec<(&str, u16)> = row.spans.iter().map(|s| (s.text.as_str(), s.col)).collect();
        assert_eq!(spans, vec![("a", 0), ("b", 2), ("c", 4)]);
        assert!(row.spans.iter().all(|s| s.cells == 1));
        let cells: Vec<(u16, char)> = row.sprites.iter().map(|s| (s.col, s.ch)).collect();
        assert_eq!(cells, vec![(1, '┼'), (3, '╭')]);
        // No sprite text leaks into a run.
        assert!(row.spans.iter().all(|s| !s.text.contains(['┼', '╭'])));
    }

    #[test]
    fn a_sprite_keeps_its_background_run() {
        let t = term(b"\x1b[44ma\xe2\x94\x80b");
        let row = &t.frame.rows[0];
        assert_eq!(row.bgs.len(), 1);
        assert_eq!((row.bgs[0].0, row.bgs[0].1), (0, 3));
        assert_eq!(row.sprites.iter().map(|s| s.col).collect::<Vec<_>>(), vec![1]);
    }

    #[test]
    fn sprites_take_the_cell_color_and_hide_when_invisible() {
        let faint = term(b"\x1b[2m\xe2\x94\x80");
        assert_eq!(faint.frame.rows[0].sprites[0].fg.a, 0.55);
        let hidden = term(b"\x1b[8m\xe2\x94\x80");
        let row = &hidden.frame.rows[0];
        assert!(row.sprites.is_empty() && row.spans.is_empty());
    }

    #[test]
    fn sprites_preserve_underline_and_strikethrough() {
        let t = term("\x1b[4;9m█─\x1b[0m".as_bytes());
        let row = &t.frame.rows[0];
        assert_eq!(row.sprites.len(), 2);
        assert!(row.sprites.iter().all(|s| s.underline && s.strike));
    }

    #[test]
    fn a_style_run_keeps_its_ink_and_background_across_a_wide_wrap_and_clusters() {
        let t = term("01234567890\x1b[38;2;1;2;3;48;2;4;5;6m漢e\u{301}o\u{308}\x1b[0m!".as_bytes());
        let row = &t.frame.rows[1];
        assert_eq!(t.frame.rows[0].spans[0].text, "01234567890");
        assert_eq!(row.bgs, [(0, 4, 0x040506)]);
        let cells: Vec<_> = row.spans.iter().map(|s| (s.col, s.cells, s.look.fg, &*s.text)).collect();
        assert_eq!(cells, [(0, 2, 0x010203, "漢"), (2, 2, 0x010203, "e\u{301}o\u{308}"), (4, 1, t.frame.fg, "!")]);
        assert_eq!(row.spans[1].cell_text(1), "o\u{308}");
    }

    #[test]
    fn text_styles_and_erased_backgrounds_stay_distinct() {
        let t = term(
            "\x1b[1;31me\u{301}x\x1b[0;48;2;1;2;3m\x1b[2X\x1b[2C\x1b[48;2;4;5;6m\x1b[2X\x1b[2C\x1b[0mz".as_bytes(),
        );
        let row = &t.frame.rows[0];
        assert_eq!(row.spans.len(), 2);
        assert_eq!((row.spans[0].cell_text(0), row.spans[0].cell_text(1)), ("e\u{301}", "x"));
        assert!(row.spans[0].look.bold);
        assert_eq!((row.spans[1].col, &*row.spans[1].text, row.spans[1].look.bold), (6, "z", false));
        assert_eq!(row.bgs, [(2, 2, 0x010203), (4, 2, 0x040506)]);
    }

    /// The ink of each span on the first row, with bold text using bright colors or not.
    fn bold_inks(bytes: &[u8], bold_bright: bool) -> Vec<(String, u32)> {
        let mut t = Term::new(Pane::for_terminal(terminal(bytes)).unwrap());
        t.set_bold_bright(bold_bright);
        t.refresh();
        t.frame.rows[0].spans.iter().map(|s| (s.text.trim().to_owned(), s.look.fg)).collect()
    }

    #[test]
    fn bold_text_in_a_standard_color_uses_the_bright_one() {
        let line = b"\x1b[1;31mA\x1b[0m \x1b[31mB\x1b[0m \x1b[91mC\x1b[0m";
        let on = bold_inks(line, true);
        assert_eq!(on[0].0, "A");
        assert_eq!(on[0].1, on[2].1, "bold red draws as bright red");
        assert_ne!(on[1].1, on[2].1, "plain red stays red");
        let off = bold_inks(line, false);
        assert_eq!(off[0].1, off[1].1, "off leaves bold red red");

        let mut t = term(b"\x1b[1;31mA");
        t.set_bold_bright(true);
        t.refresh();
        assert!(t.frame.rows[0].spans[0].look.bold, "the text stays bold");
    }

    #[test]
    fn light_and_dark_choices_follow_the_appearance() {
        use crate::settings::BoldBright::{Always, DarkThemes, LightThemes, Off};
        let line = b"\x1b[1;31mA\x1b[0m \x1b[91mC";
        for (choice, dark, bright) in [
            (Off, false, false),
            (Off, true, false),
            (Always, false, true),
            (Always, true, true),
            (LightThemes, false, true),
            (LightThemes, true, false),
            (DarkThemes, false, false),
            (DarkThemes, true, true),
        ] {
            assert_eq!(choice.applies(dark), bright, "{choice:?} dark={dark}");
            let inks = bold_inks(line, choice.applies(dark));
            assert_eq!(inks[0].1 == inks[1].1, bright, "{choice:?} dark={dark}");
        }
    }

    #[test]
    fn bold_bright_leaves_other_colors_alone() {
        // Default ink, a bright color, 256-color index 100 and a direct color.
        let line = b"\x1b[1mA\x1b[0m \x1b[1;91mB\x1b[0m \x1b[1;38;5;100mC\x1b[0m \x1b[1;38;2;1;2;3mD\x1b[0m";
        assert_eq!(bold_inks(line, true), bold_inks(line, false));
    }

    #[test]
    fn bold_bright_uses_the_programs_palette_and_brightens_inverse_paper() {
        let mut t = term(b"\x1b]4;9;#123456\x1b\\\x1b[1;31mA\x1b[0m \x1b[1;7;32mB");
        assert!(t.set_bold_bright(true));
        assert!(!t.set_bold_bright(true), "an unchanged choice needs no rebuild");
        t.refresh();
        let row = &t.frame.rows[0];
        assert_eq!(row.spans[0].look.fg, 0x123456);
        let bright_green = hex(t.pane.terminal().unwrap().color_palette().unwrap().0[10]);
        assert_eq!(row.bgs, [(2, 1, bright_green)]);

        t.set_bold_bright(false);
        t.refresh();
        assert_ne!(t.frame.rows[0].spans[0].look.fg, 0x123456, "turning it off redraws the cached row");
    }

    #[test]
    fn inverse_swaps_the_colors() {
        let t = term(b"\x1b[7mz");
        let row = &t.frame.rows[0];
        assert_eq!(row.spans[0].look.fg, t.frame.bg);
        assert_eq!(row.bgs, vec![(0, 1, t.frame.fg)]);
    }

    #[test]
    fn placeholders_keep_backgrounds_and_selection_but_never_draw_glyphs() {
        let bytes = [VIRTUAL_IMAGE, "a\x1b[38;5;42;44;4;7;9m\u{10eeee}\x1b[58;5;5m\u{10eeee}\x1b[0mb".as_bytes()];
        let mut t = term(&bytes.concat());
        let row = &t.frame.rows[0];
        let spans: Vec<_> = row.spans.iter().map(|s| (s.col, s.text.as_str())).collect();
        assert_eq!(spans, [(0, "a"), (3, "b")]);
        assert!(row.sprites.is_empty());
        assert!(matches!(row.bgs.as_slice(), [(1, 2, _)]));
        assert!(row.selection_fgs.is_empty(), "image IDs aren't selection colors");
        assert_eq!(t.frame.images.len(), 1, "the second placeholder names a missing placement");
        let image = t.frame.images[0].clone();
        assert_eq!(image.dest, images::Rect { x: 1.0, y: 0.0, w: 1.0, h: 1.0 });
        assert_eq!(image.layer, images::Layer::BelowText);
        assert!(t.pane.select_all());
        t.refresh();
        assert!(matches!(t.frame.selection[0], Some((0, end)) if end >= 2));
        assert_eq!(t.frame.images.as_slice(), &[image]);
    }

    #[test]
    fn placeholder_runs_stay_with_their_cells_in_scrollback() {
        let bytes = [VIRTUAL_IMAGE, "\x1b[2;4H\x1b[38;5;42m\u{10eeee}\u{30d}\u{30d}".as_bytes()];
        let mut t = term(&bytes.concat());
        let image = t.frame.images[0].clone();
        assert_eq!(image.dest, images::Rect { x: 3.0, y: 1.0, w: 1.0, h: 1.0 });
        assert_eq!(image.src, images::Rect { x: 1.0, y: 1.0, w: 1.0, h: 1.0 });

        t.pane.feed_local(b"\x1b[3;1H\n\n\n");
        t.refresh();
        assert!(t.frame.images.is_empty());

        t.pane.scroll(-2);
        t.refresh();
        assert_eq!(t.frame.images[0].dest.y, 0.0);
        assert_eq!(t.frame.images[0].src, image.src);
        t.pane.scroll(-1);
        t.refresh();
        assert_eq!(t.frame.images.as_slice(), &[image]);
    }

    #[test]
    fn snapshot_restores_placeholder_runs_and_their_texture() {
        let bytes = [VIRTUAL_IMAGE, "\x1b[38;5;42m\u{10eeee}\u{10eeee}".as_bytes()];
        let snap = snapshot::encode(&terminal(&bytes.concat())).unwrap();
        let mut t = Term::new(Pane::new(0).unwrap());
        t.pane.feed(&snap);
        t.refresh();
        assert_eq!(t.frame.images.len(), 1);
        assert_eq!(t.frame.images[0].dest, images::Rect { x: 0.0, y: 0.0, w: 2.0, h: 1.0 });

        let mut textures = images::Textures::default();
        textures.sync(t.pane.terminal().unwrap(), &t.frame.images, |_| unreachable!());
        let id = textures.get(42).unwrap().id;
        t.refresh();
        textures.sync(t.pane.terminal().unwrap(), &t.frame.images, |_| unreachable!());
        assert_eq!(textures.get(42).unwrap().id, id);

        t.pane.feed_local(b"\x1b[1;1Hab");
        t.refresh();
        assert!(t.frame.images.is_empty());
        let mut released = Vec::new();
        textures.sync(t.pane.terminal().unwrap(), &t.frame.images, |image| released.push(image.id));
        assert_eq!(released, [id]);
    }

    #[test]
    fn the_cursor_and_a_changed_row_are_tracked() {
        let mut t = term(b"hello");
        assert_eq!(t.frame.cursor.map(|c| (c.col, c.row)), Some((5, 0)));
        t.pane.feed_local(b"\r\nworld");
        t.refresh();
        assert_eq!(t.frame.rows[1].spans[0].text, "world");
        assert_eq!(t.frame.rows[0].spans[0].text, "hello");
        assert_eq!(t.frame.cursor.map(|c| (c.col, c.row)), Some((5, 1)));
    }
}
