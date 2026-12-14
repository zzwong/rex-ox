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
pub use mouse_mode::MouseMode;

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
        let rest = self.snapshot.split_off(used);
        self.snapshot = Vec::new();
        self.feed_live(&rest);
    }

    fn give_up_snapshot(&mut self, why: String) {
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
mod tests {
    use super::*;
    use ghostty_vt::terminal::Options;

    mod property;

    /// A pane showing rows 5 to 7 of "line 0" to "line 7", without a server.
    fn pane() -> Pane {
        let mut p = Pane::new(0).unwrap();
        let mut t = Terminal::new(Options { cols: 10, rows: 3, max_scrollback: 1 << 20 }).unwrap();
        let lines: Vec<String> = (0..8).map(|i| format!("line {i}")).collect();
        t.vt_write(lines.join("\r\n").as_bytes());
        p.term = Some(t);
        p
    }

    fn at(x: i32, y: i32) -> PanePoint {
        PanePoint { x, y, at_top: false }
    }

    #[test]
    fn mouse_without_live_pixel_dimensions_uses_painted_device_pixels() {
        let mut p = pane();
        assert_eq!(p.terminal().unwrap().width_px().unwrap(), 0);
        p.feed_local(b"\x1b[?1000h\x1b[?1016h");
        let hit = MouseHit { cells: (2.5, 1.5), painted_cell_px: (12, 24) };
        assert_eq!(
            p.encode_mouse_hit(mouse::Action::Press, Some(mouse::Button::Left), Mods::empty(), true, hit),
            b"\x1b[<0;30;36M"
        );
        assert_eq!(
            p.encode_mouse(mouse::Action::Press, Some(mouse::Button::Left), Mods::empty(), true, (2, 1)),
            b"\x1b[<0;25;15M"
        );
    }

    #[test]
    fn pixel_mouse_uses_the_known_dimension_of_a_partial_resize() {
        let mut p = pane();
        p.feed(b"\x1b_rex1;0;{\"type\":\"resize\",\"cols\":10,\"rows\":3,\"cell_width_px\":8}\x1b\\");
        assert_eq!(p.terminal().unwrap().width_px().unwrap(), 80);
        assert_eq!(p.terminal().unwrap().height_px().unwrap(), 0);
        p.feed_local(b"\x1b[?1000h\x1b[?1016h");
        let hit = MouseHit { cells: (2.5, 1.5), painted_cell_px: (12, 24) };
        assert_eq!(
            p.encode_mouse_hit(mouse::Action::Press, Some(mouse::Button::Left), Mods::empty(), true, hit),
            b"\x1b[<0;20;36M"
        );
    }

    #[test]
    fn pixel_mouse_preserves_the_live_extent_after_a_dec_column_change() {
        let mut t = Terminal::new(Options::default()).unwrap();
        t.resize(80, 24, 8, 20).unwrap();
        let mut p = Pane::for_terminal(t).unwrap();
        p.feed_local(b"\x1b[?40h\x1b[?3h\x1b[?1000h\x1b[?1016h");
        assert_eq!(p.terminal().unwrap().cols().unwrap(), 132);
        assert_eq!(p.terminal().unwrap().width_px().unwrap(), 640);
        let release = |p: &mut Pane, x| {
            let hit = MouseHit { cells: (x, 1.0), painted_cell_px: (8, 20) };
            p.encode_mouse_hit(mouse::Action::Release, Some(mouse::Button::Left), Mods::empty(), false, hit)
        };
        assert_eq!(release(&mut p, 66.0), b"\x1b[<0;320;20m");
        assert_eq!(release(&mut p, 140.0), b"\x1b[<0;639;20m");
        p.feed_local(b"\x1b[?1006h");
        assert!(p.terminal().unwrap().mode(Mode::SGR_PIXELS_MOUSE).unwrap());
        assert_eq!(release(&mut p, 66.0), b"\x1b[<0;67;2m");
        assert_eq!(release(&mut p, 140.0), b"\x1b[<0;132;2m");
        p.feed_local(b"\x1b[?1016h");
        assert_eq!(release(&mut p, 140.0), b"\x1b[<0;639;20m");
    }

    #[test]
    fn select_all_covers_the_scrollback() {
        let mut p = pane();
        assert!(p.select_all());
        let text = p.selection_text().unwrap();
        assert!(text.starts_with("line 0"), "{text:?}");
        assert!(text.contains("line 7"), "{text:?}");
    }

    #[test]
    fn a_search_jump_changes_the_local_viewport_revision() {
        use ghostty_vt::search::{Scroll, Search};

        let mut p = pane();
        let t = p.terminal().unwrap();
        let mut search = Search::new(t).unwrap();
        search.set_select_scroll(Some(Scroll::IfNeeded)).unwrap();
        search.set_needle(t, Some("line 0")).unwrap();
        assert!(crate::find::advance(&mut search, t));
        let prior = p.viewport_revision();
        p.select_search_match(&mut search, true);
        assert!(p.scrolled().is_some());
        assert_ne!(p.viewport_revision(), prior);
    }

    #[test]
    fn scroll_edges_jump_to_oldest_history_and_back_to_live_output() {
        let mut p = pane();
        p.scroll(-1);
        assert_eq!(p.scrolled(), Some((1, 5)));

        let prior_viewport = p.viewport_revision();
        p.scroll_to_top();
        assert_ne!(p.viewport_revision(), prior_viewport);
        assert_eq!(p.scrolled(), Some((5, 5)));
        p.feed_local(b"\r\nline 8");
        assert_eq!(p.scrolled(), Some((6, 6)));

        let prior_viewport = p.viewport_revision();
        p.scroll_to_bottom();
        assert_ne!(p.viewport_revision(), prior_viewport);
        assert_eq!(p.scrolled(), None);
        p.feed_local(b"\r\nline 9");
        let sb = p.terminal().unwrap().scrollbar().unwrap();
        assert_eq!(p.scrolled(), None);
        assert_eq!(sb.offset, 7);
    }

    #[test]
    fn scroll_edges_leave_panes_without_scrollback_at_live_output() {
        let mut pending = Pane::new(0).unwrap();
        pending.scroll_to_top();
        pending.scroll_to_bottom();
        assert!(!pending.ready());

        let t = Terminal::new(Options { cols: 10, rows: 3, max_scrollback: 1 << 20 }).unwrap();
        let mut p = Pane::for_terminal(t).unwrap();
        for output in [b"".as_slice(), b"line 0\r\nline 1"] {
            p.feed_local(output);
            p.scroll_to_top();
            assert_eq!(p.scrolled(), None);
            p.scroll_to_bottom();
            assert_eq!(p.scrolled(), None);
        }
    }

    #[test]
    fn prompt_jumps_follow_osc_133_marks() {
        let mut p = Pane::new(0).unwrap();
        let mut t = Terminal::new(Options { cols: 10, rows: 3, max_scrollback: 1 << 20 }).unwrap();
        for i in 0..4 {
            t.vt_write(format!("\x1b]133;A\x07$ cmd{i}\r\nout\r\nout\r\n").as_bytes());
        }
        p.term = Some(t);
        assert_eq!(p.prompt_rows(), vec![0, 3, 6, 9]);
        let top = |p: &Pane| p.term.as_ref().unwrap().scrollbar().unwrap().offset;
        assert!(p.jump_prompt(true));
        assert_eq!(top(&p), 9);
        assert!(p.jump_prompt(true));
        assert_eq!(top(&p), 6);
        assert!(p.jump_prompt(false));
        assert_eq!(top(&p), 9);
        // No prompt after the last one: the live screen.
        assert!(p.jump_prompt(false));
        assert!(p.scrolled().is_none());
        assert!(!p.jump_prompt(false));
    }

    #[test]
    fn a_theme_message_sets_the_mirrors_colors() {
        let mut p = pane();
        let t = p.term.as_mut().unwrap();
        let m = serde_json::json!({"type": "theme", "foreground": "#e9e1d3", "background": "15130f", "palette": ["1=ff0000"]});
        apply_rex(t, &m, &mut None);
        assert_eq!(t.default_bg_color().unwrap(), Some(RgbColor { r: 0x15, g: 0x13, b: 0x0f }));
        assert_eq!(t.default_color_palette().unwrap().0[1], RgbColor { r: 255, g: 0, b: 0 });
        apply_rex(t, &serde_json::json!({"type": "theme"}), &mut None);
        assert_eq!(t.default_bg_color().unwrap(), None);
        assert_ne!(t.default_color_palette().unwrap().0[1], RgbColor { r: 255, g: 0, b: 0 });
    }

    #[test]
    fn replacing_extended_defaults_preserves_program_colors_until_reset() {
        let mut p = pane();
        let current = |p: &Pane| p.terminal().unwrap().color_palette().unwrap().0[255];
        let xterm = parse_hex("eeeeee").unwrap();
        assert_eq!(current(&p), xterm);
        p.set_theme(&serde_json::json!({"palette": ["255=#123456"]}));
        assert_eq!(current(&p), parse_hex("123456").unwrap());
        p.feed_local(b"\x1b]4;255;#4280ae\x1b\\");
        p.set_theme(&serde_json::json!({"palette": ["1=#aabbcc"]}));
        assert_eq!(current(&p), parse_hex("4280ae").unwrap());
        assert_eq!(p.terminal().unwrap().default_color_palette().unwrap().0[255], xterm);
        p.feed_local(b"\x1b]104;255\x1b\\");
        assert_eq!(current(&p), xterm);
    }

    #[test]
    fn stream_theme_metadata_is_only_used_without_local_colors() {
        let mut p = pane();
        let message = b"\x1b_rex1;0;{\"type\":\"theme\",\"background\":\"15130f\",\"palette\":[\"1=ff0000\"]}\x1b\\";
        let defaults = |pane: &Pane| {
            let t = pane.terminal().unwrap();
            (t.default_bg_color().unwrap(), t.default_color_palette().unwrap().0[1])
        };
        p.feed(message);
        assert_eq!(defaults(&p), (parse_hex("15130f"), parse_hex("ff0000").unwrap()));

        p.set_theme(&serde_json::json!({"background": "304866", "palette": ["1=8090a0"]}));
        p.feed(&message[..message.len() - 1]);
        p.feed(&message[message.len() - 1..]);
        assert_eq!(defaults(&p), (parse_hex("304866"), parse_hex("8090a0").unwrap()));

        p.feed(b"\x1b]11;#c0ffee\x1b\\\x1b]4;1;#040506\x1b\\");
        let term = p.terminal().unwrap();
        assert_eq!(term.bg_color().unwrap(), parse_hex("c0ffee"));
        assert_eq!(term.color_palette().unwrap().0[1], parse_hex("040506").unwrap());
    }

    #[test]
    fn dragging_selects_text_across_rows() {
        let mut p = pane();
        p.select_press(at(5, 0), Duration::from_secs(1));
        p.select_drag(at(3, 1));
        assert_eq!(p.select_release(at(3, 1)).as_deref(), Some("5\nline"));
    }

    #[test]
    fn dragging_backward_keeps_the_pressed_cell() {
        let mut p = pane();
        p.select_press(at(5, 1), Duration::from_secs(1));
        p.select_drag(at(2, 0));
        assert_eq!(p.select_release(at(2, 0)).as_deref(), Some("ne 5\nline 6"));
    }

    #[test]
    fn double_click_selects_a_word() {
        let mut p = pane();
        p.select_press(at(1, 2), Duration::from_secs(1));
        p.select_release(at(1, 2));
        p.select_press(at(1, 2), Duration::from_millis(1100));
        assert_eq!(p.select_release(at(1, 2)).as_deref(), Some("line"));
    }

    #[test]
    fn dragging_above_the_pane_scrolls_into_history() {
        let mut p = pane();
        p.select_press(at(6, 2), Duration::from_secs(1));
        p.select_drag(at(0, -1));
        assert!(p.select_autoscroll(at(0, -1)));
        assert!(p.select_autoscroll(at(0, -1)));
        assert_eq!(p.scrolled().map(|(above, _)| above), Some(2));
        assert_eq!(p.select_release(at(0, -1)).as_deref(), Some("line 3\nline 4\nline 5\nline 6\nline 7"));
        // Back inside the pane, the drag has ended and nothing scrolls.
        assert!(!p.select_autoscroll(at(0, 1)));
    }

    thread_local! {
        pub(super) static DECODE_ATTEMPTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    #[test]
    fn fragmented_snapshot_decodes_once() {
        let mut t = Terminal::new(Options { cols: 80, rows: 24, max_scrollback: 1 << 20 }).unwrap();
        t.vt_write(&b"line of history\r\n".repeat(500));
        let bytes = ghostty_vt::snapshot::encode(&t).unwrap();
        for chunk_size in [1, 31, 64 << 10] {
            let mut p = Pane::new(7).unwrap();
            DECODE_ATTEMPTS.set(0);
            for chunk in bytes.chunks(chunk_size) {
                p.feed(chunk);
            }
            assert!(p.ready(), "a quiet pane needs no further chunk");
            assert_eq!(DECODE_ATTEMPTS.get(), 1, "chunk size {chunk_size}");
            assert_eq!(p.terminal().unwrap().scrollbar().unwrap().total, t.scrollbar().unwrap().total);
        }
    }

    #[test]
    fn a_corrupt_snapshot_fails_once_it_has_all_arrived() {
        let t = Terminal::new(Options { cols: 10, rows: 3, max_scrollback: 0 }).unwrap();
        let mut bytes = ghostty_vt::snapshot::encode(&t).unwrap().to_vec();
        *bytes.last_mut().unwrap() ^= 1;
        let (last, prefix) = bytes.split_last().unwrap();
        let mut p = Pane::new(7).unwrap();
        DECODE_ATTEMPTS.set(0);
        p.feed(prefix);
        assert!(p.error.is_none());
        assert_eq!(DECODE_ATTEMPTS.get(), 0);
        p.feed(&[*last]);
        let error = p.error.clone().expect("no error after corrupt FINISH");
        assert!(error.starts_with("snapshot did not decode"), "{error}");
        assert_eq!(p.snapshot.capacity(), 0);

        p.feed(b"more output");
        assert_eq!(DECODE_ATTEMPTS.get(), 1);
        assert!(!p.ready());
        assert_eq!(p.error, Some(error));
    }

    #[test]
    fn invalid_snapshot_framing_fails_at_once() {
        let t = Terminal::new(Options { cols: 10, rows: 3, max_scrollback: 0 }).unwrap();
        let mut snapshot = ghostty_vt::snapshot::encode(&t).unwrap().to_vec();
        // FINISH advertises a payload that can never make its header valid.
        let finish_length = snapshot.len() - 8;
        snapshot[finish_length] = 1;
        let (before_finish_length, malformed_finish) = snapshot.split_at(finish_length);
        for (prefix, invalid) in [
            (b"".as_slice(), b"\x1b[31mplain output".as_slice()),
            (b"GHOST", b"X"),
            (b"GHOSTSNP", b"\x02\x00"),
            (b"GHOSTSNP\x01\x00\x05\x00", b"\x01\x00\x00\x00\x00\x00\x00\x00"),
            (before_finish_length, malformed_finish),
        ] {
            let mut p = Pane::new(1).unwrap();
            p.feed(prefix);
            assert!(p.error.is_none(), "gave up on prefix {prefix:?}");
            p.feed(invalid);
            assert!(p.error.is_some(), "accepted invalid framing {prefix:?} + {invalid:?}");
            assert!(!p.ready());
            assert_eq!(p.snapshot.capacity(), 0);
        }
    }

    #[test]
    fn image_snapshot_scan_ends_where_the_decoder_does() {
        use base64::Engine;
        use ghostty_vt::snapshot::Progress;

        let mut t = Terminal::new(Options { cols: 40, rows: 10, max_scrollback: 1 << 20 }).unwrap();
        t.resize(40, 10, 10, 20).unwrap();
        t.set_kitty_image_storage_limit(1 << 20).unwrap();
        t.vt_write(&b"line of history\r\n".repeat(200));
        let pixels: Vec<u8> = (0..64 * 64).flat_map(|i: u32| [i as u8, (i >> 4) as u8, 0x80, 0xff]).collect();
        let b64 = base64::engine::general_purpose::STANDARD.encode(pixels);
        t.vt_write(format!("\x1b_Gf=32,s=64,v=64,a=T,c=8,r=4,q=2;{b64}\x1b\\").as_bytes());

        let mut stream = ghostty_vt::snapshot::encode(&t).unwrap().to_vec();
        let snapshot_len = stream.len();
        stream.extend_from_slice(b"\x1b[31mlive output");
        let mut decoder = Decoder::from_slice(&stream);
        decoder.ready().unwrap();
        let mut images = 0;
        while let Some(progress) = decoder.next_page().unwrap() {
            images += usize::from(matches!(progress, Progress::Image { .. }));
        }
        let end = decoder.source_offset().unwrap().unwrap();
        assert_eq!(end, snapshot_len);
        assert_eq!(images, 1);

        for step in [1, 7, 4096, stream.len()] {
            let mut records = SnapshotRecords::new();
            for (i, chunk) in stream.chunks(step).enumerate() {
                let received = i * step + chunk.len();
                let framing = records.scan(&stream[..received]);
                if received >= end {
                    assert_eq!(framing, SnapshotFraming::Complete(end), "{received} bytes at step {step}");
                    break;
                }
                assert_eq!(framing, SnapshotFraming::Incomplete, "{received} bytes at step {step}");
            }
        }
    }

    #[test]
    fn live_output_can_share_the_last_snapshot_chunk() {
        let t = Terminal::new(Options { cols: 10, rows: 3, max_scrollback: 0 }).unwrap();
        let snapshot = ghostty_vt::snapshot::encode(&t).unwrap();
        let mut p = Pane::new(7).unwrap();
        let (last, prefix) = snapshot.split_last().unwrap();
        p.feed(prefix);
        assert!(!p.ready());
        let mut rest = vec![*last];
        rest.extend_from_slice(b"hello\x1b_rex1;7;{\"type\":\"child_exited\",\"exit_code\":42}\x1b\\");
        p.feed(&rest);
        assert_eq!(p.terminal().unwrap().cursor_x().unwrap(), 5);
        assert_eq!(p.exit_code, Some(42));
    }

    #[test]
    fn streamed_resize_serial_counts_applied_records_including_same_size() {
        let mut t = Terminal::new(Options { cols: 10, rows: 3, max_scrollback: 0 }).unwrap();
        t.resize(10, 3, 10, 20).unwrap();
        let mut p = Pane::new(7).unwrap();
        p.feed(&ghostty_vt::snapshot::encode(&t).unwrap());
        assert_eq!(p.resize_serial(), 0, "restoring the snapshot is not a streamed resize");

        p.feed(b"hello\x1b_rex1;7;{\"type\":\"resize\",\"cols\":0,\"rows\":3}\x1b\\");
        p.feed(b"\x1b_rex1;7;{\"type\":\"child_exited\",\"exit_code\":0}\x1b\\");
        assert_eq!(p.resize_serial(), 0);
        let resize = b"\x1b_rex1;7;{\"type\":\"resize\",\"cols\":10,\"rows\":3,\"cell_width_px\":10,\"cell_height_px\":20}\x1b\\";
        p.feed(&resize[..40]);
        assert_eq!(p.resize_serial(), 0);
        p.feed(&resize[40..]);
        assert_eq!(p.resize_serial(), 1);
        p.feed(resize);
        assert_eq!(p.resize_serial(), 2);
        p.feed(
            b"\x1b_rex1;7;{\"type\":\"resize\",\"cols\":12,\"rows\":4,\"cell_width_px\":9,\"cell_height_px\":18}\x1b\\",
        );
        assert_eq!(p.resize_serial(), 3);
        let t = p.terminal().unwrap();
        assert_eq!(
            (t.cols().unwrap(), t.rows().unwrap(), t.width_px().unwrap(), t.height_px().unwrap()),
            (12, 4, 108, 72)
        );
    }

    #[test]
    fn a_snapshot_past_the_cap_ends_the_stream() {
        let mut p = Pane::new(1).unwrap();
        // A valid envelope followed by a record that runs past the cap,
        // for a terminal of 80 by 24.
        let mut start = SnapshotRecords::ENVELOPE.to_vec();
        start.extend_from_slice(b"\x01\x00");
        start.extend_from_slice(&(MAX_SNAPSHOT as u32).to_le_bytes());
        start.extend_from_slice(&[0; 4]);
        start.extend_from_slice(&[80, 0, 24, 0]);
        start.resize(MAX_SNAPSHOT, 0);
        DECODE_ATTEMPTS.set(0);
        p.feed(&start);
        assert!(p.error.is_none(), "gave up before the cap");
        p.feed(b"\0");
        let error = p.error.clone().expect("no error past the cap");
        assert_eq!(DECODE_ATTEMPTS.get(), 0);
        assert_eq!(p.snapshot.capacity(), 0);

        let mut t = Terminal::new(Options { cols: 10, rows: 3, max_scrollback: 1 << 20 }).unwrap();
        t.vt_write(b"hello");
        let valid = ghostty_vt::snapshot::encode(&t).unwrap().to_vec();
        p.feed(&valid);
        p.feed(b"more output");
        assert!(!p.ready());
        assert_eq!(p.snapshot.capacity(), 0);
        assert_eq!(p.error, Some(error));
    }

    #[test]
    fn a_resize_past_the_size_cap_leaves_the_mirror_as_it_was() {
        let size = |p: &Pane| {
            let t = p.terminal().unwrap();
            (t.cols().unwrap(), t.rows().unwrap(), t.width_px().unwrap(), t.height_px().unwrap())
        };
        let mut p = pane();
        let max = u64::from(MAX_SIDE);
        // Each record is past the cap on one side only, so applying it by
        // mistake stays cheap. 65537 is 1 once cut to 16 bits.
        for (cols, rows, cell_w, cell_h) in [
            (max + 1, 2, 8, 16),
            (2, max + 1, 8, 16),
            (2048, 1025, 8, 16),
            (max, max, 8, 16),
            (65_535, 1, 8, 16),
            (65_537, 2, 8, 16),
            (2, 65_537, 8, 16),
            (4, 2, 65_536 + 8, 16),
            (4, 2, 8, (1_u64 << 32) + 16),
        ] {
            let m = serde_json::json!({"type": "resize", "cols": cols, "rows": rows, "cell_width_px": cell_w, "cell_height_px": cell_h});
            p.feed_live(format!("\x1b_rex1;0;{m}\x1b\\").as_bytes());
            assert_eq!(size(&p), (10, 3, 0, 0), "{m}");
            assert_eq!(p.resize_serial(), 0, "{m}");
        }

        let m =
            serde_json::json!({"type": "resize", "cols": max, "rows": 2, "cell_width_px": 65_535, "cell_height_px": 1});
        p.feed_live(format!("\x1b_rex1;0;{m}\x1b\\").as_bytes());
        assert_eq!(size(&p), (MAX_SIDE, 2, u32::from(MAX_SIDE) * 65_535, 2));
        assert_eq!(p.resize_serial(), 1);
    }

    #[test]
    fn a_snapshot_past_the_size_cap_is_refused_before_it_is_decoded() {
        let snapshot = |cols: u16, rows: u16| {
            let mut t = Terminal::new(Options { cols, rows, max_scrollback: 0 }).unwrap();
            t.vt_write(b"hello");
            ghostty_vt::snapshot::encode(&t).unwrap().to_vec()
        };
        assert!(SIZE_OUT_OF_RANGE.contains(&MAX_SIDE.to_string()));
        assert!(SIZE_OUT_OF_RANGE.contains(&MAX_CELLS.to_string()));
        for (cols, rows) in [(MAX_SIDE + 1, 1), (1, MAX_SIDE + 1), (2048, 1025)] {
            let oversized = snapshot(cols, rows);
            for chunk_size in [1, 7, oversized.len()] {
                let mut p = Pane::new(1).unwrap();
                DECODE_ATTEMPTS.set(0);
                for chunk in oversized.chunks(chunk_size) {
                    p.feed(chunk);
                }
                assert!(!p.ready(), "{cols}x{rows} in chunks of {chunk_size}");
                assert_eq!(DECODE_ATTEMPTS.get(), 0);
                assert_eq!(p.error.as_deref(), Some(&*format!("snapshot did not decode: {SIZE_OUT_OF_RANGE}")));
            }
        }

        for (cols, rows) in [(MAX_SIDE, 1), (1, MAX_SIDE), (2048, 1024)] {
            let mut p = Pane::new(1).unwrap();
            for chunk in snapshot(cols, rows).chunks(7) {
                p.feed(chunk);
            }
            assert!(p.ready(), "{:?}", p.error);
            assert_eq!((p.terminal().unwrap().cols().unwrap(), p.terminal().unwrap().rows().unwrap()), (cols, rows));
        }
    }

    /// Prints how long a snapshot takes to restore when it arrives in the
    /// 64 KiB messages a data connection delivers, against the same bytes
    /// decoded in one call. `cargo test -p rex-core --release snapshot_feed_cost -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn snapshot_feed_cost() {
        for lines in [5_000, 10_000, 20_000, 40_000, 80_000] {
            let mut t = Terminal::new(Options { cols: 120, rows: 40, max_scrollback: usize::MAX }).unwrap();
            for i in 0..lines {
                t.vt_write(format!("\x1b[3{}mline {i:>8}\x1b[0m {}\r\n", i % 8, "x".repeat(60)).as_bytes());
            }
            let snap = ghostty_vt::snapshot::encode(&t).unwrap().to_vec();
            let started = std::time::Instant::now();
            let one = Decoder::from_slice(&snap).decode().unwrap();
            let once = started.elapsed();
            drop(one);
            let mut p = Pane::new(1).unwrap();
            let started = std::time::Instant::now();
            for chunk in snap.chunks(64 << 10) {
                p.feed(chunk);
            }
            let streamed = started.elapsed();
            assert!(p.ready());
            println!(
                "{lines:>6} lines {:>6.1} MiB {:>4} chunks: one decode {:>8.1?}, fed in chunks {:>8.1?}",
                snap.len() as f64 / (1 << 20) as f64,
                snap.len().div_ceil(64 << 10),
                once,
                streamed,
            );
        }
    }

    #[test]
    fn a_selection_stays_on_its_text_as_output_scrolls() {
        let mut p = pane();
        p.select_press(at(0, 2), Duration::from_secs(1));
        p.select_drag(at(5, 2));
        p.feed_live(b"\r\nline 8\r\nline 9");
        assert_eq!(p.select_release(at(5, 2)).as_deref(), Some("line 7"));
    }

    const NONCE: u64 = 7;

    fn resize_record(cols: u16, rows: u16) -> Vec<u8> {
        let m = serde_json::json!({"type": "resize", "cols": cols, "rows": rows, "cell_width_px": 10, "cell_height_px": 20});
        format!("\x1b_rex1;{NONCE};{m}\x1b\\").into_bytes()
    }

    /// A pane restored from a snapshot at `cols` by `rows`, as the stream
    /// does, then given `lines` of styled output with soft-wrapped lines,
    /// blank lines, wide text and a combining mark, ending at a prompt.
    fn streamed_pane(cols: u16, rows: u16, lines: usize) -> Pane {
        let mut t = Terminal::new(Options { cols, rows, max_scrollback: Options::default().max_scrollback }).unwrap();
        t.resize(cols, rows, 10, 20).unwrap();
        t.vt_write(b"\x1b[1mrestored from the snapshot\x1b[0m\r\n");
        let mut p = Pane::new(NONCE).unwrap();
        p.feed(&ghostty_vt::snapshot::encode(&t).unwrap());
        assert!(p.ready());
        for i in 0..lines {
            let line = format!(
                "\x1b[4{}m{i:05}\x1b[0m {} 漢字テスト e\u{301} \x1b[3{};1m{}\x1b[0m\r\n",
                i % 8,
                "long ".repeat(i % 40),
                i % 8,
                "x".repeat(i % 13)
            );
            p.feed(line.as_bytes());
            if i % 17 == 0 {
                p.feed(b"\r\n");
            }
        }
        p.feed("$ typed text 漢".as_bytes());
        p
    }

    /// One row of the grid: its text, one cell per column, whether it
    /// soft-wraps, and each cell's width and style.
    type GridRow = (String, bool, Vec<(ghostty_vt::screen::CellWide, ghostty_vt::style::Style)>);

    fn grid_row(t: &Terminal, at: impl Fn(u16) -> Point) -> GridRow {
        let mut text = String::new();
        let mut cells = Vec::new();
        for x in 0..t.cols().unwrap() {
            let g = t.grid_ref(at(x)).unwrap();
            let mut buf = ['\0'; 16];
            let n = g.graphemes(&mut buf).unwrap();
            text.extend(&buf[..n]);
            if n == 0 {
                text.push(' ');
            }
            cells.push((g.cell().unwrap().wide().unwrap(), g.style().unwrap()));
        }
        (text, t.grid_ref(at(0)).unwrap().row().unwrap().is_wrapped().unwrap(), cells)
    }

    /// What a pane shows at live output: its size, whether the viewport
    /// follows live output, the active area's rows and the cursor.
    #[derive(Debug, PartialEq)]
    struct Shown {
        size: (u16, u16),
        live: bool,
        rows: Vec<GridRow>,
        cursor: (u16, u16),
    }

    fn shown(p: &Pane) -> Shown {
        let t = p.terminal().unwrap();
        Shown {
            size: (t.cols().unwrap(), t.rows().unwrap()),
            live: t.is_viewport_active().unwrap(),
            rows: (0..u32::from(t.rows().unwrap()))
                .map(|y| grid_row(t, |x| Point::Active(PointCoordinate { x, y })))
                .collect(),
            cursor: (t.cursor_x().unwrap(), t.cursor_y().unwrap()),
        }
    }

    /// Asserts that the preview shows what the mirror does, both at live
    /// output, naming the first row that differs.
    fn assert_same_screen(preview: &Pane, mirror: &Pane, case: &str) {
        let (a, b) = (shown(preview), shown(mirror));
        assert_eq!(a.size, b.size, "{case}");
        assert!(a.live && b.live, "{case}");
        for (y, (a, b)) in a.rows.iter().zip(&b.rows).enumerate() {
            assert_eq!(a, b, "{case}, row {y}");
        }
        assert_eq!(a.cursor, b.cursor, "{case}");
    }

    #[test]
    fn live_output_matches_when_split_across_chunks() {
        let term = Terminal::new(Options { cols: 20, rows: 4, max_scrollback: 0 }).unwrap();
        let snapshot = ghostty_vt::snapshot::encode(&term).unwrap();
        let mut whole = Pane::new(NONCE).unwrap();
        let mut split = Pane::new(NONCE).unwrap();
        whole.feed(&snapshot);
        split.feed(&snapshot);

        let resize = resize_record(24, 5);
        let terminator = resize.len() - 2;
        let before_resize: &[&[u8]] = &[
            b"plain\r\n",
            b"\xe6",
            b"\xbc\xa2 ",
            b"\x1b",
            b"[",
            b"31mred",
            b"\x1b[0m",
            &resize[..8],
            &resize[8..terminator],
        ];
        let after_resize: &[&[u8]] = &[&resize[terminator..], b" after"];
        let mut stream = before_resize.concat();
        stream.extend_from_slice(&after_resize.concat());
        whole.feed(&stream);
        for chunk in before_resize {
            split.feed(chunk);
        }
        assert_eq!(split.resize_serial(), 0);
        for chunk in after_resize {
            split.feed(chunk);
        }
        assert_eq!(split.resize_serial(), 1);
        assert_eq!(whole.resize_serial(), 1);
        assert_same_screen(&split, &whole, "split live output");
        let screen = shown(&split);
        assert_eq!(screen.size, (24, 5));
        assert_eq!(screen.rows[0].0.trim_end(), "plain");
        // grid_row inserts a space for the second cell of the wide character.
        assert_eq!(screen.rows[1].0.trim_end(), "漢  red after");
    }

    fn history(t: &Terminal) -> u64 {
        t.scrollbar().unwrap().total - u64::from(t.rows().unwrap())
    }

    const PROBE_SIZES: [((u16, u16), (u16, u16)); 5] = [
        ((90, 30), (155, 40)),
        ((155, 40), (60, 50)),
        ((80, 24), (81, 24)),
        ((120, 40), (119, 12)),
        ((90, 30), (100, 80)),
    ];

    #[test]
    fn a_resize_preview_matches_the_mirror_after_the_resize_record() {
        for ((c0, r0), (c1, r1)) in PROBE_SIZES {
            let mut p = streamed_pane(c0, r0, 3000);
            let preview = p.resize_source(usize::MAX).unwrap().pane_at(c1, r1, (10, 20), 4 * usize::from(r1)).unwrap();
            p.feed(&resize_record(c1, r1));
            assert_eq!(p.resize_serial(), 1);
            assert_eq!(preview.resize_serial(), 0);
            let case = format!("{c0}x{r0} -> {c1}x{r1}");
            assert_same_screen(&preview, &p, &case);
            let total = |p: &Pane| p.terminal().unwrap().scrollbar().unwrap().total;
            assert!(total(&preview) < total(&p), "{case}: the preview restores only part of the history");
        }
    }

    #[test]
    fn a_taller_preview_needs_the_history_it_pulls_down() {
        // This much output leaves only a few rows of history in the
        // snapshot's renderable prefix, fewer than the resize pulls down.
        let mut p = streamed_pane(90, 30, 2912);
        let source = p.resize_source(usize::MAX).unwrap();
        assert!(history(&source.restore(0).unwrap()) < 50);
        let bare = source.pane_at(90, 80, (10, 20), 0).unwrap();
        let enough = source.pane_at(90, 80, (10, 20), 320).unwrap();
        p.feed(&resize_record(90, 80));
        assert_ne!(shown(&bare), shown(&p));
        assert_same_screen(&enough, &p, "90x30 -> 90x80");
    }

    #[test]
    fn a_resize_preview_takes_the_local_theme() {
        let p = streamed_pane(80, 24, 50);
        let mut source = p.resize_source(usize::MAX).unwrap();
        source.theme = Some(serde_json::json!({"background": "15130f", "palette": ["1=#ff0000"]}));
        let preview = source.pane_at(60, 20, (10, 20), 80).unwrap();
        let t = preview.terminal().unwrap();
        assert_eq!(t.default_bg_color().unwrap(), parse_hex("15130f"));
        assert_eq!(t.default_color_palette().unwrap().0[1], parse_hex("ff0000").unwrap());
        assert_eq!(p.terminal().unwrap().default_bg_color().unwrap(), None);
    }

    #[test]
    fn no_resize_source_while_output_stops_inside_an_escape_sequence() {
        let mut p = streamed_pane(80, 24, 50);
        p.feed(b"\x1b[3");
        assert!(p.resize_source(usize::MAX).is_err());
        p.feed(b"1mX");
        assert!(p.resize_source(usize::MAX).is_ok());
        assert!(Pane::new(NONCE).unwrap().resize_source(usize::MAX).is_err());
    }

    #[test]
    fn a_resize_preview_without_history_matches_when_the_height_does_not_grow() {
        let mut long = String::new();
        for i in 0..2000 {
            long.push_str(&format!("{i:05} {}\r\n", "wrapped ".repeat(i % 30)));
        }
        for i in 0..60 {
            long.push_str(&format!("\x1b[3{}mshort {i}\x1b[0m 漢字 e\u{301}\r\n", i % 8));
        }
        long.push_str("$ ");
        for ((c0, r0), (c1, r1)) in [((80, 24), (81, 24)), ((120, 40), (119, 12)), ((90, 30), (60, 30))] {
            let mut t = Terminal::new(Options { cols: c0, rows: r0, max_scrollback: 1 << 24 }).unwrap();
            t.resize(c0, r0, 10, 20).unwrap();
            let mut p = Pane::new(NONCE).unwrap();
            p.feed(&ghostty_vt::snapshot::encode(&t).unwrap());
            p.feed(long.as_bytes());
            let source = p.resize_source(usize::MAX).unwrap();
            let preview = source.pane_at(c1, r1, (10, 20), 0).unwrap();
            assert!(preview.ready());
            let all = history(p.terminal().unwrap());
            assert!(
                history(&source.restore(0).unwrap()) < 1000,
                "the renderable prefix holds less history than asked for next"
            );
            assert!((1000..all).contains(&history(&source.restore(1000).unwrap())));
            p.feed(&resize_record(c1, r1));
            assert_same_screen(&preview, &p, &format!("{c0}x{r0} -> {c1}x{r1}"));
        }
    }

    /// The byte cap relies on Ghostty writing the screen before any history
    /// and history newest page first, and on a snapshot cut inside a record
    /// still decoding up to that record.
    #[test]
    fn a_capped_resize_source_keeps_the_screen_and_the_newest_history() {
        for ((c0, r0), (c1, r1)) in [((90, 30), (155, 40)), ((155, 40), (60, 50)), ((90, 30), (90, 80))] {
            let mut p = streamed_pane(c0, r0, 6000);
            let full = p.resize_source(usize::MAX).unwrap();
            assert!(!full.truncated);
            let cap = 1 << 20;
            assert!(full.len() > 4 * cap, "the history must not fit the cap");
            let capped = p.resize_source(cap).unwrap();
            assert!(capped.truncated);
            assert_eq!(capped.len(), cap);
            assert_eq!(capped.bytes, full.bytes[..cap], "the cap only cuts the end");

            let mut d = Decoder::from_slice(&capped.bytes);
            d.ready().unwrap();
            let (mut rows, mut end) = (0, Ok(None));
            for _ in 0..capped.len() / 10 {
                match d.next_page() {
                    Ok(Some(Progress::Page { screen: Screen::Primary, rows: n, .. })) => rows += n,
                    Ok(Some(_)) => {}
                    other => {
                        end = other;
                        break;
                    }
                }
            }
            assert!(end.is_err(), "a cut source fails at its last record, {end:?}");
            assert!(rows > usize::from(4 * r1));

            // The oldest row restored is the mirror's row that far back, so
            // what was restored is the newest history, without gaps.
            let copy = capped.restore(usize::MAX).unwrap();
            let mirror = p.terminal().unwrap();
            let (kept, all) = (history(&copy), history(mirror));
            assert!(kept > u64::from(4 * r1) && kept < all, "{kept} of {all} rows");
            let row = |t: &Terminal, y: u64| grid_row(t, |x| Point::Screen(PointCoordinate { x, y: y as u32 }));
            assert_eq!(row(&copy, 0), row(mirror, all - kept));

            let preview = capped.pane_at(c1, r1, (10, 20), usize::MAX).unwrap();
            p.feed(&resize_record(c1, r1));
            assert_same_screen(&preview, &p, &format!("capped {c0}x{r0} -> {c1}x{r1}"));
        }
        let p = streamed_pane(90, 30, 100);
        assert_eq!(p.resize_source(1 << 10).err(), Some(ghostty_vt::Error::LimitExceeded), "the screen needs more");
    }

    /// Prints what a resize preview costs on a pane with long history:
    /// encoding the mirror, whole and capped at 1 MiB, restoring the newest
    /// history, and resizing the copy.
    /// `cargo test -p rex-core --release resize_source_cost -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn resize_source_cost() {
        use std::time::Instant;

        let (cols, rows, to) = (155, 40, (90, 30));
        let history = 4 * usize::from(to.1);
        for (limit, max_scrollback) in
            [("Ghostty's default", Options::default().max_scrollback), ("unlimited", usize::MAX)]
        {
            for lines in [10_000, 100_000] {
                let mut t = Terminal::new(Options { cols, rows, max_scrollback }).unwrap();
                t.resize(cols, rows, 10, 20).unwrap();
                for i in 0..lines {
                    let words = "word ".repeat(28);
                    t.vt_write(format!("\x1b[3{}mline {i:06}\x1b[0m {words}{}\r\n", i % 8, &"x"[..(i % 2)]).as_bytes());
                }
                let p = Pane::for_terminal(t).unwrap();
                let kept = p.terminal().unwrap().scrollbar().unwrap().total;
                println!("{lines:>6} lines, {limit} scrollback ({kept} rows kept):");
                for (cap, max_bytes) in [("whole", usize::MAX), ("1 MiB cap", 1 << 20)] {
                    let started = Instant::now();
                    let source = p.resize_source(max_bytes).unwrap();
                    let encode = started.elapsed();
                    let started = Instant::now();
                    let mut copy = source.restore(history).unwrap();
                    let decode = started.elapsed();
                    let restored = copy.scrollbar().unwrap().total;
                    let started = Instant::now();
                    copy.resize(to.0, to.1, 10, 20).unwrap();
                    let resize = started.elapsed();
                    let started = Instant::now();
                    let preview = source.pane_at(to.0, to.1, (10, 20), history).unwrap();
                    let pane_at = started.elapsed();
                    assert!(preview.ready());
                    println!(
                        "  {cap:>9}, {:>4.1} MiB: encode {encode:>8.1?}, partial decode ({restored} rows) {decode:>8.1?}, \
                         resize {resize:>8.1?}, pane_at {pane_at:>8.1?}",
                        source.len() as f64 / (1 << 20) as f64,
                    );
                }
            }
        }
    }
}
