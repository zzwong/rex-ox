//! One Rex terminal followed through its data stream and mirrored in a local
//! libghostty terminal.

use std::time::Duration;

use anyhow::{Result, anyhow};
use ghostty_vt::{
    Terminal,
    key::Mods,
    mouse::{self, EncoderSize},
    render::{CellIteration, CellIterator, RenderState, RowIterator},
    screen::{CellContentTag, RowSemanticPrompt, Screen},
    selection::{
        FormatOptions, Selection,
        gesture::{Autoscroll, AutoscrollTickEvent, Behavior, DragEvent, Geometry, Gesture, PressEvent, ReleaseEvent},
    },
    snapshot::{self, Decoder, Progress},
    style::{RgbColor, StyleColor},
    terminal::{Mode, Point, PointCoordinate, ScrollViewport},
};
use serde_json::Value;

use crate::data::{Scanner, Segment};

mod mouse_mode;
mod scroll_anchor;
pub use mouse_mode::MouseMode;
pub use scroll_anchor::ScrollAnchor;

/// Give up on a snapshot that hasn't ended after this many bytes.
const MAX_SNAPSHOT: usize = 256 << 20;

/// The most columns or rows the mirror takes from the server. The server
/// and libghostty-vt both accept up to 65535 on each side, which takes tens
/// of gigabytes, so one bad resize or snapshot could exhaust memory. An 8K
/// display (7680 by 4320 pixels) in 6 by 12 pixel cells is 1280 by 360
/// cells, so 4096 leaves room for windows across several displays, smaller
/// fonts and portrait screens.
const MAX_SIDE: u16 = 4096;
/// The most cells the mirror takes. Drawing builds render state for every
/// cell, so a full 4096 by 4096 pane costs about 1.5 GB once drawn, and a
/// server could size several split panes that way. 2^21 cells is over four
/// 8K displays of 6 by 12 pixel cells and costs about 200 MB drawn.
const MAX_CELLS: u32 = 1 << 21;
const SIZE_OUT_OF_RANGE: &str = "terminal is empty, has more than 4096 columns or rows, or has more than 2097152 cells";

pub struct Pane {
    scanner: Scanner,
    snapshot: Vec<u8>,
    snapshot_records: SnapshotRecords,
    pending_scroll: Option<ScrollAnchor>,
    term: Option<Terminal>,
    resize_serial: u64,
    viewport_revision: u64,
    render: RenderState,
    rows: RowIterator,
    cells: CellIterator,
    mouse: mouse::Encoder,
    mouse_event: mouse::Event,
    mouse_format_probe: Option<mouse::Encoder>,
    select: SelectGesture,
    /// Colors this client gave the terminal with `set_theme`, which the
    /// mirror takes at once rather than waiting for the server to echo them.
    theme: Option<Value>,
    /// The kitty graphics storage limit a client that draws images asked
    /// for, applied to the terminal whenever it is made.
    image_limit: Option<u64>,
    pub exit_code: Option<i64>,
    pub error: Option<String>,
}

/// How the wheel should act on a pane, given what its program asked for.
pub enum Wheel {
    /// The program tracks the mouse, so it gets the wheel as button presses.
    Report,
    /// A full-screen program without mouse tracking: send arrow keys, as
    /// terminals do for the alternate screen.
    Arrows,
    /// Scroll this client's view of the scrollback.
    Scrollback,
}

/// Selection and cell-only clients put hits in the center of a synthetic cell.
const MOUSE_CELL_PX: u32 = 10;

/// A GUI mouse hit measured from the aligned terminal grid, before flooring.
#[derive(Clone, Copy, Debug)]
pub struct MouseHit {
    pub cells: (f64, f64),
    /// Device pixels per cell, used on axes with no live pixel dimension.
    pub painted_cell_px: (u32, u32),
}

fn mouse_size(cols: u32, rows: u32, cell_width: u32, cell_height: u32) -> EncoderSize {
    EncoderSize {
        screen_width: cols * cell_width,
        screen_height: rows * cell_height,
        cell_width,
        cell_height,
        padding_top: 0,
        padding_bottom: 0,
        padding_right: 0,
        padding_left: 0,
    }
}

fn mouse_pixel(cells: f64, count: u32, extent: u32) -> f32 {
    (cells * f64::from(extent) / f64::from(count)).clamp(0.0, f64::from(extent - 1)) as f32
}

fn mouse_extent(live: u32, count: u32, painted: u32) -> u32 {
    if live == 0 { painted.clamp(1, u32::MAX / count) * count } else { live }
}

fn effective_sgr_pixels(terminal: &Terminal, probe: &mut Option<mouse::Encoder>, event: &mut mouse::Event) -> bool {
    if probe.is_none() {
        *probe = mouse::Encoder::new().ok();
    }
    let Some(probe) = probe else { return false };
    // Another format can override 1016 without clearing its DEC mode bit.
    // Ask Ghostty: only SGR pixels encodes the origin as 0;0. Use a separate
    // encoder so probing cannot disturb motion deduplication.
    probe
        .set_options_from_terminal(terminal)
        .set_tracking_mode(mouse::TrackingMode::Normal)
        .set_size(mouse_size(1, 1, 8, 8));
    event
        .set_action(mouse::Action::Press)
        .set_button(Some(mouse::Button::Left))
        .set_mods(Mods::empty())
        .set_position(mouse::Position { x: 0.0, y: 0.0 });
    let mut buf = [0; 32];
    probe.encode(event, &mut buf).is_ok_and(|n| &buf[..n] == b"\x1b[<0;0;0M")
}

/// Clicks this close together count as a double or triple click.
const REPEAT_CLICK: Duration = Duration::from_millis(500);

/// libghostty's selection state machine, and the events it takes.
struct SelectGesture {
    gesture: Gesture,
    press: PressEvent,
    drag: DragEvent,
    release: ReleaseEvent,
    tick: AutoscrollTickEvent,
}

/// Where the pointer is relative to a pane, in cells. It can be outside the
/// pane while a drag goes on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PanePoint {
    pub x: i32,
    pub y: i32,
    /// The pane touches the top of the host screen, so the pointer can't go
    /// above it and its first row asks to scroll up instead.
    pub at_top: bool,
}

impl Pane {
    pub fn new(nonce: u64) -> Result<Self> {
        Self::alloc(nonce).map_err(|e| anyhow!("ghostty: {e:?}"))
    }

    fn alloc(nonce: u64) -> ghostty_vt::error::Result<Self> {
        Ok(Self {
            scanner: Scanner::new(nonce),
            snapshot: Vec::new(),
            snapshot_records: SnapshotRecords::new(),
            pending_scroll: None,
            term: None,
            resize_serial: 0,
            viewport_revision: 0,
            render: RenderState::new()?,
            rows: RowIterator::new()?,
            cells: CellIterator::new()?,
            mouse: mouse::Encoder::new()?,
            mouse_event: mouse::Event::new()?,
            mouse_format_probe: None,
            select: SelectGesture {
                gesture: Gesture::new()?,
                press: PressEvent::new()?,
                drag: DragEvent::new()?,
                release: ReleaseEvent::new()?,
                tick: AutoscrollTickEvent::new()?,
            },
            theme: None,
            image_limit: None,
            exit_code: None,
            error: None,
        })
    }

    /// Lets the mirror keep up to `bytes` of kitty graphics images per
    /// screen, for a client that draws them. Without it the terminal keeps
    /// libghostty's default.
    pub fn set_image_storage_limit(&mut self, bytes: u64) {
        self.image_limit = Some(bytes);
        if let Some(t) = self.term.as_mut() {
            configure_images(t, bytes);
        }
    }

    /// Advances the terminal's playing kitty graphics animations to `now_ms`
    /// on a clock that only moves forward, and returns when the next frame
    /// is due on that clock.
    pub fn tick_images(&mut self, now_ms: u64) -> Option<u64> {
        self.term.as_mut()?.tick_kitty_animations(now_ms).ok().flatten()
    }

    /// A pane showing a local terminal with no stream behind it, for
    /// previews and tests.
    pub fn for_terminal(term: Terminal) -> Result<Self> {
        let mut p = Self::new(0)?;
        p.term = Some(term);
        Ok(p)
    }

    /// Writes program output straight into the terminal, as if it had come
    /// from the stream.
    pub fn feed_local(&mut self, bytes: &[u8]) {
        if let Some(t) = self.term.as_mut() {
            t.vt_write(bytes);
        }
    }

    /// Sets this client's local colors, in the `set_theme` arguments' form.
    /// Mirrors without local colors follow the server's theme messages.
    pub fn set_theme(&mut self, theme: &Value) {
        if let Some(t) = self.term.as_mut() {
            apply_theme(t, theme);
        }
        self.theme = Some(theme.clone());
    }

    pub fn ready(&self) -> bool {
        self.term.is_some()
    }

    pub fn terminal(&self) -> Option<&Terminal> {
        self.term.as_ref()
    }

    /// Changes after every successfully applied stream resize, even if the
    /// dimensions are unchanged. Compare only within this pane's stream.
    pub fn resize_serial(&self) -> u64 {
        self.resize_serial
    }

    /// Changes when local input can move the viewport. Stream output and resize
    /// have separate lifetimes; painted hits track those too.
    pub fn viewport_revision(&self) -> u64 {
        self.viewport_revision
    }

    /// Search can bring a match into view without calling `scroll`.
    pub fn select_search_match(&mut self, search: &mut ghostty_vt::search::Search, older: bool) {
        let Some(t) = self.term.as_ref() else { return };
        let offset = || t.scrollbar().ok().map(|sb| sb.offset);
        let before = offset();
        let _ = if older { search.select_next(t) } else { search.select_prev(t) };
        if before != offset() {
            self.viewport_revision = self.viewport_revision.wrapping_add(1);
        }
    }

    pub fn bracketed_paste(&self) -> bool {
        self.current_bracketed_paste().unwrap_or(false)
    }

    pub(crate) fn current_bracketed_paste(&self) -> Option<bool> {
        self.term.as_ref()?.mode(Mode::BRACKETED_PASTE).ok()
    }

    /// The title the program set, such as with OSC 2.
    pub fn title(&self) -> Option<String> {
        let t = self.term.as_ref()?.title().ok()?.trim();
        (!t.is_empty()).then(|| t.to_owned())
    }

    pub fn wheel(&self) -> Wheel {
        let Some(t) = self.term.as_ref() else { return Wheel::Scrollback };
        if t.is_mouse_tracking().unwrap_or(false) {
            Wheel::Report
        } else if t.active_screen().ok() == Some(Screen::Alternate) && t.mode(Mode::ALT_SCROLL).unwrap_or(false) {
            Wheel::Arrows
        } else {
            Wheel::Scrollback
        }
    }

    pub fn mouse_tracking(&self) -> bool {
        self.term.as_ref().is_some_and(|t| t.is_mouse_tracking().unwrap_or(false))
    }

    /// The bytes an arrow key sends, which depend on the cursor-keys mode.
    pub fn arrow(&self, up: bool) -> &'static str {
        let app = self.term.as_ref().is_some_and(|t| t.mode(Mode::DECCKM).unwrap_or(false));
        match (app, up) {
            (true, true) => "\x1bOA",
            (true, false) => "\x1bOB",
            (false, true) => "\x1b[A",
            (false, false) => "\x1b[B",
        }
    }

    /// Moves this client's view into the scrollback; negative is up. The
    /// server's terminal doesn't scroll, so other clients are unaffected.
    pub fn scroll(&mut self, rows: isize) {
        if let Some(t) = self.term.as_mut()
            && rows != 0
        {
            t.scroll_viewport(ScrollViewport::Delta(rows));
            self.viewport_revision = self.viewport_revision.wrapping_add(1);
        }
    }

    pub fn scroll_to_top(&mut self) {
        // Keep following live output when there's no history to jump to.
        if let Some(t) = self.term.as_mut()
            && t.scrollbar().is_ok_and(|sb| sb.total > sb.len)
        {
            t.scroll_viewport(ScrollViewport::Top);
            self.viewport_revision = self.viewport_revision.wrapping_add(1);
        }
    }

    pub fn scroll_to_bottom(&mut self) {
        self.pending_scroll = None;
        if let Some(t) = self.term.as_mut()
            && !t.is_viewport_active().unwrap_or(true)
        {
            t.scroll_viewport(ScrollViewport::Bottom);
            self.viewport_revision = self.viewport_revision.wrapping_add(1);
        }
    }

    /// How many rows the view is above the bottom, and how many rows of
    /// scrollback there are. `None` at the bottom.
    pub fn scrolled(&self) -> Option<(u64, u64)> {
        let t = self.term.as_ref()?;
        if t.is_viewport_active().unwrap_or(true) {
            return None;
        }
        let sb = t.scrollbar().ok()?;
        let history = sb.total.saturating_sub(sb.len);
        Some((history.saturating_sub(sb.offset), history))
    }

    /// Encodes a mouse event at cell (`x`, `y`) of the pane the way its
    /// program asked to receive them. Empty when the program doesn't want
    /// this event.
    pub fn encode_mouse(
        &mut self,
        action: mouse::Action,
        button: Option<mouse::Button>,
        mods: Mods,
        any_pressed: bool,
        (x, y): (u16, u16),
    ) -> Vec<u8> {
        let Some(t) = self.term.as_ref() else { return Vec::new() };
        let (cols, rows) = (t.cols().unwrap_or(0) as u32, t.rows().unwrap_or(0) as u32);
        let half = MOUSE_CELL_PX as f32 / 2.0;
        let position =
            mouse::Position { x: x as f32 * MOUSE_CELL_PX as f32 + half, y: y as f32 * MOUSE_CELL_PX as f32 + half };
        self.encode_mouse_at(
            action,
            button,
            mods,
            any_pressed,
            mouse_size(cols, rows, MOUSE_CELL_PX, MOUSE_CELL_PX),
            position,
        )
    }

    /// Maps a painted hit into the live terminal's pixels even if another
    /// client owns the PTY size. Captured drags can go outside the grid.
    pub fn encode_mouse_hit(
        &mut self,
        action: mouse::Action,
        button: Option<mouse::Button>,
        mods: Mods,
        any_pressed: bool,
        hit: MouseHit,
    ) -> Vec<u8> {
        let Some(t) = self.term.as_ref() else { return Vec::new() };
        let (cols, rows) = (u32::from(t.cols().unwrap_or(0)), u32::from(t.rows().unwrap_or(0)));
        if cols == 0 || rows == 0 {
            return Vec::new();
        }
        if !t.mode(Mode::SGR_PIXELS_MOUSE).unwrap_or(false)
            || !effective_sgr_pixels(t, &mut self.mouse_format_probe, &mut self.mouse_event)
        {
            let x = (hit.cells.0 as u32).min(cols - 1) as u16;
            let y = (hit.cells.1 as u32).min(rows - 1) as u16;
            return self.encode_mouse(action, button, mods, any_pressed, (x, y));
        }
        // DEC column mode can change the cell count without resizing the PTY.
        let w = mouse_extent(t.width_px().unwrap_or(0), cols, hit.painted_cell_px.0);
        let h = mouse_extent(t.height_px().unwrap_or(0), rows, hit.painted_cell_px.1);
        let size = EncoderSize {
            screen_width: w,
            screen_height: h,
            ..mouse_size(cols, rows, (w / cols).max(1), (h / rows).max(1))
        };
        let position = mouse::Position { x: mouse_pixel(hit.cells.0, cols, w), y: mouse_pixel(hit.cells.1, rows, h) };
        self.encode_mouse_at(action, button, mods, any_pressed, size, position)
    }

    fn encode_mouse_at(
        &mut self,
        action: mouse::Action,
        button: Option<mouse::Button>,
        mods: Mods,
        any_pressed: bool,
        size: EncoderSize,
        position: mouse::Position,
    ) -> Vec<u8> {
        let Some(t) = self.term.as_ref() else { return Vec::new() };
        self.mouse
            .set_options_from_terminal(t)
            .set_size(size)
            .set_any_button_pressed(any_pressed)
            .set_track_last_cell(true);
        self.mouse_event.set_action(action).set_button(button).set_mods(mods).set_position(position);
        let mut out = Vec::new();
        let _ = self.mouse.encode_to_vec(&self.mouse_event, &mut out);
        out
    }

    /// Selects the whole scrollback and screen. The text isn't copied until
    /// the caller asks for it.
    pub fn select_all(&mut self) -> bool {
        let Some(t) = self.term.as_ref() else { return false };
        let (Ok(sb), Ok(cols)) = (t.scrollbar(), t.cols()) else { return false };
        if sb.total == 0 || cols == 0 {
            return false;
        }
        let at = |x: u16, y: u64| t.grid_ref(Point::Screen(PointCoordinate { x, y: y as u32 }));
        let (Ok(start), Ok(end)) = (at(0, 0), at(cols - 1, sb.total - 1)) else { return false };
        self.select.gesture.reset(t);
        t.set_selection(Some(&Selection::new(start, end, false))).is_ok()
    }

    /// Rows, counted from the top of the scrollback, where a shell marked a
    /// prompt with OSC 133. Empty for a shell that doesn't.
    pub fn prompt_rows(&self) -> Vec<u64> {
        let Some(t) = self.term.as_ref() else { return Vec::new() };
        let Ok(sb) = t.scrollbar() else { return Vec::new() };
        (0..sb.total)
            .filter(|&y| {
                t.grid_ref(Point::Screen(PointCoordinate { x: 0, y: y as u32 }))
                    .and_then(|g| g.row())
                    .and_then(|r| r.semantic_prompt())
                    .is_ok_and(|p| p == RowSemanticPrompt::Prompt)
            })
            .collect()
    }

    /// Scrolls so the previous or next prompt is at the top of the view.
    /// Past the last prompt it returns to the live screen. Returns whether
    /// the view moved.
    pub fn jump_prompt(&mut self, back: bool) -> bool {
        let Some(top) = self.term.as_ref().and_then(|t| t.scrollbar().ok()).map(|sb| sb.offset) else { return false };
        let prompts = self.prompt_rows();
        let target = if back { prompts.iter().rev().find(|&&y| y < top) } else { prompts.iter().find(|&&y| y > top) };
        match target {
            Some(&y) => {
                self.scroll(y as isize - top as isize);
                true
            }
            None if !back && self.scrolled().is_some() => {
                self.scroll_to_bottom();
                true
            }
            None => false,
        }
    }

    /// Starts a selection, or selects a word or line on a double or triple
    /// click. `at` is the click's time on a monotonic clock.
    pub fn select_press(&mut self, p: PanePoint, at: Duration) {
        let Some(t) = self.term.as_ref() else { return };
        let Ok(cell) = t.grid_ref(Point::Viewport(clamp_to(t, p))) else { return };
        let (x, y) = surface_pos(t, p);
        let ev = &mut self.select.press;
        let selection = ev
            .set_position(x, y)
            .and_then(|e| e.set_time(at))
            .and_then(|e| e.set_repeat_interval(REPEAT_CLICK))
            .and_then(|e| e.set_repeat_distance(MOUSE_CELL_PX.into()))
            .and_then(|e| e.apply(&mut self.select.gesture, t, cell));
        if let Ok(selection) = selection {
            let _ = t.set_selection(selection.as_ref());
        }
    }

    pub fn select_drag(&mut self, p: PanePoint) {
        let Some(t) = self.term.as_ref() else { return };
        let Ok(cell) = t.grid_ref(Point::Viewport(clamp_to(t, p))) else { return };
        let (x, y) = surface_pos(t, p);
        let geometry = geometry(t);
        let selection =
            self.select.drag.set_position(x, y).and_then(|e| e.apply(&mut self.select.gesture, t, cell, geometry));
        if let Some(selection) = whole_cells(&self.select.gesture, t, p, selection.ok().flatten()) {
            let _ = t.set_selection(Some(&selection));
        }
    }

    /// While a drag holds the pointer past the top or bottom edge, scrolls
    /// one row and extends the selection. Returns whether it scrolled.
    pub fn select_autoscroll(&mut self, p: PanePoint) -> bool {
        let Some(t) = self.term.as_ref() else { return false };
        if self.select.gesture.autoscroll(t).unwrap_or(Autoscroll::None) == Autoscroll::None {
            return false;
        }
        let (x, y) = surface_pos(t, p);
        let geometry = geometry(t);
        let selection = self
            .select
            .tick
            .set_position(x, y)
            .and_then(|e| e.apply(&mut self.select.gesture, t, clamp_to(t, p), geometry));
        // A tick that can't scroll returns nothing and may end the gesture.
        let Ok(Some(selection)) = selection else { return false };
        let selection = whole_cells(&self.select.gesture, t, p, Some(selection));
        let _ = t.set_selection(selection.as_ref());
        self.viewport_revision = self.viewport_revision.wrapping_add(1);
        true
    }

    /// Ends the gesture. Returns the selected text, if any.
    pub fn select_release(&mut self, p: PanePoint) -> Option<String> {
        let t = self.term.as_ref()?;
        let cell = t.grid_ref(Point::Viewport(clamp_to(t, p))).ok();
        let _ = self.select.release.apply(&mut self.select.gesture, t, cell);
        let text = t.format_selection_alloc(copy_format()).ok()??;
        let text = String::from_utf8_lossy(&text).into_owned();
        (!text.is_empty()).then_some(text)
    }

    /// The selected text, if anything is selected.
    pub fn selection_text(&self) -> Option<String> {
        let text = self.term.as_ref()?.format_selection_alloc(copy_format()).ok()??;
        let text = String::from_utf8_lossy(&text).into_owned();
        (!text.is_empty()).then_some(text)
    }

    pub fn clear_selection(&mut self) {
        if let Some(t) = self.term.as_ref() {
            let _ = t.set_selection(None);
            self.select.gesture.reset(t);
        }
    }

    pub fn feed(&mut self, chunk: &[u8]) {
        self.feed_with_snapshot(chunk, |_| {});
    }

    /// Rebind tracked rows after a complete snapshot, before any live bytes can evict history.
    pub fn feed_with_snapshot(&mut self, chunk: &[u8], restored: impl FnOnce(&Pane)) {
        if self.term.is_some() {
            self.feed_live(chunk);
            return;
        }
        // Without a terminal, an error means the snapshot was given up on,
        // and the rest of this stream is output for a screen we don't have.
        if self.error.is_some() {
            return;
        }
        self.snapshot.extend_from_slice(chunk);
        let end = match self.snapshot_records.scan(&self.snapshot) {
            SnapshotFraming::Incomplete if self.snapshot.len() > MAX_SNAPSHOT => {
                self.give_up_snapshot(format!("snapshot did not end within {} MiB", MAX_SNAPSHOT >> 20));
                return;
            }
            SnapshotFraming::Incomplete => return,
            SnapshotFraming::Invalid(why) => {
                self.give_up_snapshot(format!("snapshot did not decode: {why}"));
                return;
            }
            SnapshotFraming::Complete(end) => end,
        };
        let (mut term, used) = match try_restore(&self.snapshot[..end]) {
            Ok(restored) => restored,
            Err(e) => {
                // Later bytes cannot repair a snapshot rejected at FINISH.
                self.give_up_snapshot(format!("snapshot did not decode: {e:?}"));
                return;
            }
        };
        if let Some(theme) = &self.theme {
            apply_theme(&mut term, theme);
        }
        if let Some(limit) = self.image_limit {
            configure_images(&mut term, limit);
        }
        self.term = Some(term);
        if let Some(anchor) = self.pending_scroll.take() {
            self.restore_scroll(Some(anchor));
        }
        let rest = self.snapshot.split_off(used);
        self.snapshot = Vec::new();
        restored(self);
        self.feed_live(&rest);
    }

    fn give_up_snapshot(&mut self, why: String) {
        self.pending_scroll = None;
        self.error = Some(why);
        self.snapshot = Vec::new();
    }

    fn feed_live(&mut self, bytes: &[u8]) {
        if !bytes.is_empty()
            && self.scanner.can_bypass(bytes)
            && let Some(term) = self.term.as_mut()
        {
            term.vt_write(bytes);
            return;
        }
        for seg in self.scanner.push(bytes) {
            let Some(term) = self.term.as_mut() else { return };
            match seg {
                Segment::Output(b) => term.vt_write(&b),
                // The server can echo the saved theme while the desktop is
                // previewing a different one. Program output is unaffected.
                Segment::Rex(m) if self.theme.is_some() && m["type"] == "theme" => {}
                Segment::Rex(m) => {
                    if apply_rex(term, &m, &mut self.exit_code) {
                        self.resize_serial = self.resize_serial.wrapping_add(1);
                    }
                }
            }
        }
    }

    /// Lends the terminal and the reusable render iterators to a renderer.
    /// `None` until the snapshot has been restored.
    pub fn with_render<R>(
        &mut self,
        f: impl FnOnce(&Terminal, &mut RenderState, &mut RowIterator, &mut CellIterator) -> R,
    ) -> Option<R> {
        let term = self.term.as_ref()?;
        Some(f(term, &mut self.render, &mut self.rows, &mut self.cells))
    }

    /// Copies the mirror, in at most `max_bytes`, so it can be shown at
    /// another size before the server's resize arrives.
    ///
    /// Ghostty writes the screen first and then history newest page first,
    /// so a copy cut at `max_bytes` keeps the screen and the newest history
    /// and costs no more than writing that much. Fails when the screen
    /// itself doesn't fit, before the snapshot is restored, and while the
    /// program's output stops inside an escape sequence: the mirror doesn't
    /// track unfinished input, so a copy can't carry it.
    pub fn resize_source(&self, max_bytes: usize) -> ghostty_vt::error::Result<ResizeSource> {
        let term = self.term.as_ref().ok_or(ghostty_vt::Error::InvalidValue)?;
        let mut out = CappedWriter { bytes: Vec::new(), max: max_bytes, full: false };
        let truncated = match snapshot::encode_to(term, &mut out) {
            Ok(()) => false,
            Err(ghostty_vt::Error::IoError) if out.full => true,
            Err(e) => return Err(e),
        };
        if truncated && !holds_screen(&out.bytes) {
            return Err(ghostty_vt::Error::LimitExceeded);
        }
        Ok(ResizeSource { bytes: out.bytes, truncated, theme: self.theme.clone(), image_limit: self.image_limit })
    }
}

/// Takes bytes up to `max`, then fails every write, which stops the encode.
struct CappedWriter {
    bytes: Vec<u8>,
    max: usize,
    full: bool,
}

impl std::io::Write for CappedWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let room = self.max - self.bytes.len();
        if room == 0 && !buf.is_empty() {
            self.full = true;
            return Err(std::io::ErrorKind::StorageFull.into());
        }
        let n = buf.len().min(room);
        self.bytes.extend_from_slice(&buf[..n]);
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Whether a snapshot cut short still holds every record up to READY, the
/// end of what `Decoder::ready` needs to draw the screen.
fn holds_screen(bytes: &[u8]) -> bool {
    if !bytes.starts_with(SnapshotRecords::ENVELOPE) {
        return false;
    }
    let mut at = SnapshotRecords::ENVELOPE.len();
    while let Some(header) = bytes.get(at..).and_then(|rest| rest.first_chunk::<10>()) {
        if u16::from_le_bytes([header[0], header[1]]) == SnapshotRecords::READY {
            return true;
        }
        let len = u32::from_le_bytes(header[2..6].try_into().unwrap()) as usize;
        match at.checked_add(header.len() + len) {
            Some(next) => at = next,
            None => return false,
        }
    }
    false
}

/// A pane's terminal encoded with Ghostty's snapshot, from which panes at
/// other sizes are made. A stream resize record runs the same
/// `Terminal::resize` on the mirror, so a pane made at a size shows what
/// the mirror will show at that size before the program redraws.
///
/// The panes are throwaways for drawing. They have no stream, and nothing
/// from them is ever fed back to the mirror.
pub struct ResizeSource {
    bytes: Vec<u8>,
    /// The encode stopped at the byte cap, so the last record is cut off
    /// and decoding it fails.
    truncated: bool,
    theme: Option<Value>,
    image_limit: Option<u64>,
}

impl ResizeSource {
    /// The encoded size in bytes, at most the cap it was made with.
    #[allow(clippy::len_without_is_empty, reason = "a snapshot is never empty")]
    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    /// A pane showing the copy at `cols` by `rows` cells of `cell_px`
    /// pixels. History is restored newest page first until the primary
    /// screen has at least `history_rows` rows of it, or there is no more:
    /// a resize that makes the screen taller pulls lines down from it, and
    /// older pages only cost decode time.
    pub fn pane_at(
        &self,
        cols: u16,
        rows: u16,
        cell_px: (u32, u32),
        history_rows: usize,
    ) -> ghostty_vt::error::Result<Pane> {
        let mut term = self.restore(history_rows)?;
        term.resize(cols, rows, cell_px.0, cell_px.1)?;
        let mut pane = Pane::alloc(0)?;
        pane.term = Some(term);
        Ok(pane)
    }

    fn restore(&self, history_rows: usize) -> ghostty_vt::error::Result<Terminal> {
        let mut d = Decoder::from_slice(&self.bytes);
        d.ready()?;
        let mut restored = 0;
        // Every record has a 10-byte header, so a decoder that keeps
        // returning progress past this many steps isn't reading the source.
        for _ in 0..self.bytes.len() / 10 {
            if restored >= history_rows {
                break;
            }
            let progress = match d.next_page() {
                Ok(progress) => progress,
                // A cut source ends inside a history record. Everything
                // before that record decoded whole.
                Err(_) if self.truncated => None,
                Err(e) => return Err(e),
            };
            match progress {
                Some(Progress::Page { screen: Screen::Primary, rows, .. }) => restored += rows,
                Some(_) => {}
                None => break,
            }
        }
        let mut term = d.into_terminal().ok_or(ghostty_vt::Error::InvalidValue)?;
        if let Some(theme) = &self.theme {
            apply_theme(&mut term, theme);
        }
        if let Some(limit) = self.image_limit {
            configure_images(&mut term, limit);
        }
        Ok(term)
    }
}

#[derive(Debug, PartialEq, Eq)]
enum SnapshotFraming {
    Incomplete,
    Complete(usize),
    Invalid(&'static str),
}

/// Walk just the record headers in Ghostty's v1 `terminal/snapshot/snapshot.ksy`.
/// Rex doesn't frame the snapshot, and a failed Ghostty decode can't resume.
/// Skipping payloads by length lets us wait for FINISH without rescanning bytes
/// or mistaking a marker inside an image for the end. Ghostty still checks the
/// entire snapshot, including record order and checksums.
struct SnapshotRecords {
    next_header: usize,
}

impl SnapshotRecords {
    const ENVELOPE: &[u8] = b"GHOSTSNP\x01\x00";
    const TERMINAL: u16 = 1;
    const READY: u16 = 5;
    const FINISH: u16 = 6;

    fn new() -> Self {
        Self { next_header: Self::ENVELOPE.len() }
    }

    /// `bytes` is the entire stream so far, including previously scanned records.
    fn scan(&mut self, bytes: &[u8]) -> SnapshotFraming {
        let prefix = &bytes[..bytes.len().min(Self::ENVELOPE.len())];
        if !Self::ENVELOPE.starts_with(prefix) {
            return SnapshotFraming::Invalid("invalid snapshot magic or version");
        }
        while let Some(header) = bytes.get(self.next_header..).and_then(|rest| rest.first_chunk::<10>()) {
            // u16 tag, u32 payload length, u32 CRC32C, all little-endian.
            let tag = u16::from_le_bytes([header[0], header[1]]);
            let len = u32::from_le_bytes(header[2..6].try_into().unwrap());
            if matches!(tag, Self::READY | Self::FINISH) && len != 0 {
                return SnapshotFraming::Invalid("nonempty READY or FINISH record");
            }
            let payload_start = self.next_header + header.len();
            if tag == Self::FINISH {
                return SnapshotFraming::Complete(payload_start);
            }
            // The terminal's size leads its record. Ghostty allocates the
            // screen at that size before it reads further, so check it here.
            if tag == Self::TERMINAL {
                if len < 4 {
                    return SnapshotFraming::Invalid("short TERMINAL record");
                }
                let Some(size) = bytes.get(payload_start..).and_then(|rest| rest.first_chunk::<4>()) else { break };
                let cols = u16::from_le_bytes([size[0], size[1]]);
                let rows = u16::from_le_bytes([size[2], size[3]]);
                if mirror_size(cols.into(), rows.into()).is_none() {
                    return SnapshotFraming::Invalid(SIZE_OUT_OF_RANGE);
                }
            }
            // Unknown tags can carry optional records in this format version.
            let Some(next) = payload_start.checked_add(len as usize) else {
                return SnapshotFraming::Invalid("record length overflow");
            };
            self.next_header = next;
        }
        SnapshotFraming::Incomplete
    }
}

/// Returns the validated terminal and the offset where live output starts.
fn try_restore(snapshot: &[u8]) -> ghostty_vt::error::Result<(Terminal, usize)> {
    #[cfg(test)]
    tests::DECODE_ATTEMPTS.set(tests::DECODE_ATTEMPTS.get() + 1);
    let mut d = Decoder::from_slice(snapshot);
    d.ready()?;
    while d.next_page()?.is_some() {}
    let used = d.source_offset()?.ok_or(ghostty_vt::Error::InvalidValue)?;
    Ok((d.into_terminal().ok_or(ghostty_vt::Error::InvalidValue)?, used))
}

/// The program runs on the server's machine, so a path or shared-memory
/// name in its output names something there, never here: the mirror must
/// not open a local file because remote output asked it to. Only images
/// sent in the stream itself are taken. These media are off by default;
/// they are turned off here as well, after any snapshot is restored, so
/// neither a snapshot nor a change of default can turn them on.
fn configure_images(term: &mut Terminal, limit: u64) {
    let _ = term.set_kitty_image_storage_limit(limit);
    let _ = term.set_kitty_image_from_file_allowed(false);
    let _ = term.set_kitty_image_temp_file_dir(None);
    let _ = term.set_kitty_image_from_shared_mem_allowed(false);
}

/// Selected text as Ghostty copies it: a line that soft-wrapped comes out
/// as the one line the program wrote, without the spaces that pad it.
fn copy_format<'t, 's>() -> FormatOptions<'t, 's> {
    FormatOptions::new().with_unwrap(true).with_trim(true)
}

/// Ghostty puts a cell in a dragged selection once the pointer passes 60%
/// of its width, which suits a pointer that moves in pixels. Here it moves in
/// whole cells, so a plain drag runs from the pressed cell to the one under
/// the pointer, both included. Word and line drags keep Ghostty's result.
fn whole_cells<'t>(
    gesture: &Gesture,
    t: &'t Terminal,
    p: PanePoint,
    selection: Option<Selection<'t>>,
) -> Option<Selection<'t>> {
    if gesture.behavior(t).ok() != Some(Behavior::Cell) {
        return selection;
    }
    // The gesture tracks the anchor, so it stays on its cell as rows scroll.
    let anchor = gesture.anchor(t).ok()??;
    let end = t.grid_ref(Point::Viewport(clamp_to(t, p))).ok()?;
    Some(Selection::new(anchor, end, false))
}

fn clamp_to(t: &Terminal, p: PanePoint) -> PointCoordinate {
    let (cols, rows) = (i32::from(t.cols().unwrap_or(1)), i32::from(t.rows().unwrap_or(1)));
    PointCoordinate { x: p.x.clamp(0, cols - 1) as u16, y: p.y.clamp(0, rows - 1) as u32 }
}

/// The pointer in the surface pixels the gesture works in. Ghostty scrolls
/// while the pointer is within a pixel of the top or bottom edge, so a point
/// above or below the pane lands past that edge.
fn surface_pos(t: &Terminal, p: PanePoint) -> (f64, f64) {
    let rows = i32::from(t.rows().unwrap_or(1));
    let cell = f64::from(MOUSE_CELL_PX);
    let x = f64::from(p.x.max(0)) * cell + cell / 2.0;
    let y = if p.y < 0 || (p.at_top && p.y == 0) {
        0.0
    } else if p.y >= rows {
        f64::from(rows) * cell + 1.0
    } else {
        f64::from(p.y) * cell + cell / 2.0
    };
    (x, y)
}

fn geometry(t: &Terminal) -> Geometry {
    Geometry {
        columns: t.cols().unwrap_or(1).into(),
        cell_width: MOUSE_CELL_PX,
        padding_left: 0,
        screen_height: u32::from(t.rows().unwrap_or(1)) * MOUSE_CELL_PX,
    }
}

/// A cell's foreground and background as the program set them, unresolved.
/// A cell erased with a background color holds that color itself, outside
/// its style.
pub fn cell_colors(c: &CellIteration<'_>) -> (StyleColor, StyleColor) {
    let (fg, style_bg) = c.style().map_or((StyleColor::None, StyleColor::None), |s| (s.fg_color, s.bg_color));
    let bg = match c.raw_cell().and_then(|r| Ok((r.content_tag()?, r))) {
        Ok((CellContentTag::BgColorPalette, r)) => r.bg_color_palette().map(StyleColor::Palette).unwrap_or(style_bg),
        Ok((CellContentTag::BgColorRgb, r)) => r.bg_color_rgb().map(StyleColor::Rgb).unwrap_or(style_bg),
        _ => style_bg,
    };
    (fg, bg)
}

/// Returns whether the record successfully applied a resize.
fn apply_rex(term: &mut Terminal, m: &Value, exit_code: &mut Option<i64>) -> bool {
    match m["type"].as_str() {
        Some("resize") => {
            let n = |k: &str| m[k].as_u64().unwrap_or(0);
            let Some((cols, rows)) = mirror_size(n("cols"), n("rows")) else { return false };
            // The server takes cell sizes up to 65535 pixels; 0 means it
            // didn't say.
            let (Ok(cell_w), Ok(cell_h)) = (u16::try_from(n("cell_width_px")), u16::try_from(n("cell_height_px")))
            else {
                return false;
            };
            return term.resize(cols, rows, cell_w.into(), cell_h.into()).is_ok();
        }
        Some("child_exited") => *exit_code = m["exit_code"].as_i64().or(Some(-1)),
        Some("theme") => apply_theme(term, m),
        _ => {}
    }
    false
}

/// `cols` by `rows` as the mirror's size, if neither is 0 or past `MAX_SIDE`
/// and the area is within `MAX_CELLS`.
fn mirror_size(cols: u64, rows: u64) -> Option<(u16, u16)> {
    let side = |n: u64| u16::try_from(n).ok().filter(|n| (1..=MAX_SIDE).contains(n));
    let (cols, rows) = (side(cols)?, side(rows)?);
    (u32::from(cols) * u32::from(rows) <= MAX_CELLS).then_some((cols, rows))
}

/// Gives the mirror the server's default colors. Each theme replaces the one
/// before, and a color it leaves out is the built-in one.
fn apply_theme(term: &mut Terminal, m: &Value) {
    let color = |k: &str| m[k].as_str().and_then(parse_hex);
    let _ = term.set_default_fg_color(color("foreground"));
    let _ = term.set_default_bg_color(color("background"));
    let _ = term.set_default_cursor_color(color("cursor"));
    let _ = term.set_default_color_palette(None);
    let Ok(mut palette) = term.default_color_palette() else { return };
    for entry in m["palette"].as_array().into_iter().flatten().filter_map(Value::as_str) {
        if let Some((i, hex)) = entry.split_once('=')
            && let (Ok(i), Some(c)) = (i.trim().parse::<u8>(), parse_hex(hex))
        {
            palette.0[usize::from(i)] = c;
        }
    }
    let _ = term.set_default_color_palette(Some(palette));
}

/// `RRGGBB` or `#RRGGBB`.
pub fn parse_hex(s: &str) -> Option<RgbColor> {
    let h = s.trim().trim_start_matches('#');
    if h.len() != 6 || !h.is_ascii() {
        return None;
    }
    let byte = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).ok();
    Some(RgbColor { r: byte(0)?, g: byte(2)?, b: byte(4)? })
}

#[cfg(test)]
mod tests;
