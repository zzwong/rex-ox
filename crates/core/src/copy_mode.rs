//! Copy mode: a cursor of the app's own that moves through a pane's
//! scrollback by keyboard, selects, searches and copies, the way vi moves.
//! Where each motion lands is `copy_motion`'s to say.

use crate::{
    copy_motion::{self as motion, FindChar, Pos, TerminalGrid},
    find::Hit,
    pane::{Pane, ScrollAnchor},
};
use ghostty_vt::{
    Terminal,
    screen::{Screen, TrackedGridRef},
    search::Search,
    selection::Selection,
    terminal::{Point, PointCoordinate, PointSpace},
};

/// What a selection takes in between its ends.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Shape {
    /// Every character from one end to the other, as text reads.
    #[default]
    Chars,
    /// Whole lines, from `V`.
    Lines,
    /// The rectangle the two ends are corners of, from `ctrl+v`.
    Block,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Motion {
    Left,
    Right,
    Up,
    Down,
    WordForward,
    WordBackward,
    WordEnd,
    BigWordForward,
    BigWordBackward,
    BigWordEnd,
    LineStart,
    FirstNonBlank,
    LineEnd,
    ScreenTop,
    ScreenMiddle,
    ScreenBottom,
    HalfPageUp,
    HalfPageDown,
    PageUp,
    PageDown,
    /// The view a row up, the cursor staying on its text while it's in view.
    ScrollUp,
    ScrollDown,
    Top,
    Bottom,
    ParagraphBackward,
    ParagraphForward,
    MatchingBracket,
}

/// One thing copy mode does: what a key runs, and what each of the Mac
/// app's `pane.copy_mode.*` actions runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    Exit,
    Move(Motion),
    /// Starts a selection of that shape, changes the one being made to it,
    /// or ends it when it already has that shape.
    Select(Shape),
    SwapEnds,
    Yank,
    YankToLineEnd,
    /// Opens the prompt for a pattern, searching down or with `back` up.
    Search {
        back: bool,
    },
    /// The last search again, the other way when `reverse`.
    SearchAgain {
        reverse: bool,
    },
    /// Waits for a character and moves to it in the cursor's line.
    Find(FindChar),
    FindAgain {
        reverse: bool,
    },
    Count(u8),
}

const MAX_COUNT: u32 = 9999;

/// What a key does in copy mode: the Mac app's default copy-mode keys.
/// `0` starts a count only once one is being typed; alone it is the line's
/// start, as in vi.
pub fn default_act(key: &str, ctrl: bool, counting: bool) -> Option<Act> {
    use Motion::*;
    let find = |back, till| Act::Find(FindChar { back, till });
    Some(match (key, ctrl) {
        ("escape", _) | ("q", false) | ("c", true) => Act::Exit,
        ("0", false) if counting => Act::Count(0),
        (d, false) if d.len() == 1 && matches!(d.as_bytes()[0], b'1'..=b'9') => Act::Count(d.as_bytes()[0] - b'0'),
        ("h" | "left", false) => Act::Move(Left),
        ("l" | "right", false) => Act::Move(Right),
        ("k" | "up", false) => Act::Move(Up),
        ("j" | "down", false) => Act::Move(Down),
        ("w", false) => Act::Move(WordForward),
        ("b", false) => Act::Move(WordBackward),
        ("e", false) => Act::Move(WordEnd),
        ("W", false) => Act::Move(BigWordForward),
        ("B", false) => Act::Move(BigWordBackward),
        ("E", false) => Act::Move(BigWordEnd),
        ("0" | "home", false) => Act::Move(LineStart),
        ("^", _) => Act::Move(FirstNonBlank),
        ("$" | "end", false) => Act::Move(LineEnd),
        ("H", false) => Act::Move(ScreenTop),
        ("M", false) => Act::Move(ScreenMiddle),
        ("L", false) => Act::Move(ScreenBottom),
        ("u", true) => Act::Move(HalfPageUp),
        ("d", true) => Act::Move(HalfPageDown),
        ("b", true) | ("pageup", _) => Act::Move(PageUp),
        ("f", true) | ("pagedown", _) => Act::Move(PageDown),
        ("y", true) => Act::Move(ScrollUp),
        ("e", true) => Act::Move(ScrollDown),
        ("g", false) => Act::Move(Top),
        ("G", _) => Act::Move(Bottom),
        ("{", false) => Act::Move(ParagraphBackward),
        ("}", false) => Act::Move(ParagraphForward),
        ("%", false) => Act::Move(MatchingBracket),
        ("v", false) => Act::Select(Shape::Chars),
        ("V", _) => Act::Select(Shape::Lines),
        ("v", true) => Act::Select(Shape::Block),
        ("o", false) => Act::SwapEnds,
        ("y" | "enter", false) => Act::Yank,
        ("D", false) => Act::YankToLineEnd,
        // The Mac app opens its Find bar for `/`; the client that draws the
        // prompt instead can still take this key.
        ("/", false) => Act::Search { back: false },
        ("?", false) => Act::Search { back: true },
        ("n", false) => Act::SearchAgain { reverse: false },
        ("N", false) => Act::SearchAgain { reverse: true },
        ("f", false) => find(false, false),
        ("F", false) => find(true, false),
        ("t", false) => find(false, true),
        ("T", false) => find(true, true),
        (";", false) => Act::FindAgain { reverse: false },
        (",", false) => Act::FindAgain { reverse: true },
        _ => return None,
    })
}

/// The pattern being typed after `/` or `?`.
#[derive(Debug)]
pub struct Prompt {
    pub back: bool,
    pub text: String,
    /// The count typed before `/`, which the search takes when it runs.
    count: u64,
    /// The search before this one, which escape goes back to.
    before: String,
}

/// libghostty's search, the same one Find uses, for copy mode's pattern.
#[derive(Debug)]
struct Matcher {
    search: Search,
    hits: Vec<Hit>,
    busy: bool,
}

#[derive(Debug)]
struct PendingJump {
    cursor: TrackedGridRef,
    screen: Screen,
    back: bool,
    count: u64,
}

impl PendingJump {
    fn new(t: &Terminal, at: Pos, back: bool, count: u64) -> Option<Self> {
        let cursor = t.track_grid_ref(Point::Screen(PointCoordinate { x: at.col, y: at.row as u32 })).ok()?;
        Some(Self { cursor, screen: t.active_screen().ok()?, back, count })
    }

    fn is_at(&self, t: &Terminal, at: Pos) -> bool {
        // A matching row number alone does not identify the same terminal or cell.
        t.active_screen().ok() == Some(self.screen)
            && self.cursor.snapshot(t).is_ok_and(|p| p.is_some())
            && self.cursor.point(PointSpace::Screen).ok().flatten().is_some_and(|p| at == Pos::new(p.x, u64::from(p.y)))
    }
}

#[derive(Debug)]
struct EntryView {
    screen: Screen,
    top: EntryTop,
}

impl EntryView {
    fn same_screen(&self, pane: &Pane) -> bool {
        pane.terminal().and_then(|t| t.active_screen().ok()) == Some(self.screen)
    }
}

#[derive(Debug)]
enum EntryTop {
    Live,
    Scrolled(Option<TrackedGridRef>),
    Reopening(ScrollAnchor),
}

#[derive(Debug)]
pub struct CopyMode {
    pub block: String,
    pub col: u16,
    /// Row counted from the top of the scrollback.
    pub row: u64,
    /// Where the selection started.
    pub anchor: Option<(u16, u64)>,
    pub shape: Shape,
    /// A count typed before a motion, as in 5j.
    count: u32,
    /// Whether the cursor is the end of libghostty's selection; a whole-line
    /// selection widens both ends past the cursor, so its columns don't say.
    cursor_end: bool,
    entry: Option<EntryView>,
    /// The column `j` and `k` keep to, which a wide character they pass
    /// over moves the cursor off for a row.
    want_col: Option<u16>,
    /// `f`, `F`, `t` or `T` waiting for its character, with its count.
    pending: Option<(FindChar, u64)>,
    last_find: Option<(char, FindChar)>,
    pub prompt: Option<Prompt>,
    /// The last pattern searched for, and which way.
    needle: String,
    back: bool,
    /// Bound to the terminal it was made with, and made again for a new one.
    matcher: Option<Matcher>,
    incremental_search: bool,
    pending_jump: Option<PendingJump>,
    /// What the last key did that the cursor doesn't show.
    note: Option<String>,
}

/// What a key in copy mode asks for.
#[derive(Debug, PartialEq)]
pub enum Outcome {
    Stay,
    Copy(String),
    Leave,
}

/// A cell as copy mode keeps it: column, then row from the top of the
/// scrollback.
type Cell = (u16, u64);

struct Extent {
    total: u64,
    view_top: u64,
    view_rows: u64,
}

fn extent(t: &Terminal) -> Option<Extent> {
    let sb = t.scrollbar().ok()?;
    Some(Extent { total: sb.total, view_top: sb.offset, view_rows: sb.len })
}

/// Where a match starts, counted from the top of the scrollback.
pub fn match_start(t: &Terminal, m: &Selection<'_>) -> Option<Pos> {
    let point = |g| t.point_from_grid_ref(&g, PointSpace::Screen).ok().flatten();
    let (a, b) = (point(m.start())?, point(m.end())?);
    Some(Pos::new(a.x, u64::from(a.y)).min(Pos::new(b.x, u64::from(b.y))))
}

/// The match starts to pass to [`motion::next_match`].
pub fn match_starts(t: &Terminal, matches: &[Selection<'_>]) -> Vec<Pos> {
    matches.iter().filter_map(|s| match_start(t, s)).collect()
}

impl CopyMode {
    /// Starts at the terminal's own cursor, without saving or changing the
    /// viewport. Use [`Self::enter`] for an interactive copy session.
    pub fn new(block: &str, pane: &Pane) -> Option<Self> {
        let t = pane.terminal()?;
        Self::at_cursor(block, t, &extent(t)?)
    }

    fn at_cursor(block: &str, t: &Terminal, e: &Extent) -> Option<Self> {
        // The active area is the bottom of the scrollback.
        let active_top = e.total.saturating_sub(u64::from(t.rows().ok()?));
        Some(Self {
            block: block.to_owned(),
            col: t.cursor_x().ok()?,
            row: active_top + u64::from(t.cursor_y().ok()?),
            anchor: None,
            shape: Shape::Chars,
            count: 0,
            cursor_end: false,
            entry: None,
            want_col: None,
            pending: None,
            last_find: None,
            prompt: None,
            needle: String::new(),
            back: false,
            matcher: None,
            incremental_search: false,
            pending_jump: None,
            note: None,
        })
    }

    /// Starts copy mode in the current view and saves it for restoration.
    pub fn enter(block: &str, pane: &mut Pane) -> Option<Self> {
        let t = pane.terminal()?;
        let e = extent(t)?;
        let screen = t.active_screen().ok()?;
        let mut mode = Self::at_cursor(block, t, &e)?;
        // Entry from an already scrolled view must not hide the copy cursor.
        let row = mode.row.clamp(e.view_top, (e.view_top + e.view_rows).saturating_sub(1));
        mode.go(motion::snap(&TerminalGrid::new(t)?, Pos::new(mode.col, row)));
        let top = if pane.scrolled().is_none() {
            EntryTop::Live
        } else {
            // Track the entry row through live output, history pruning and resize.
            EntryTop::Scrolled(t.track_grid_ref(Point::Viewport(PointCoordinate { x: 0, y: 0 })).ok())
        };
        mode.entry = Some(EntryView { screen, top });
        pane.clear_selection();
        Some(mode)
    }

    /// Use when the frontend can drive a pending jump on later frames.
    pub fn with_incremental_search(mut self) -> Self {
        self.incremental_search = true;
        self
    }

    /// Whether the pane is still showing the screen copy mode entered on.
    pub fn same_screen(&self, pane: &Pane) -> bool {
        self.entry.as_ref().is_some_and(|entry| entry.same_screen(pane))
    }

    /// Clears the selection and restores the entry view on its own screen.
    pub fn restore(self, pane: &mut Pane) {
        pane.clear_selection();
        // A screen switch must not scroll the program's new screen.
        let Some(entry) = self.entry.filter(|entry| !pane.ready() || entry.same_screen(pane)) else { return };
        match entry.top {
            EntryTop::Live => pane.scroll_to_bottom(),
            EntryTop::Reopening(anchor) => pane.restore_scroll(Some(anchor)),
            EntryTop::Scrolled(pin) => {
                if let Some(e) = pane.terminal().and_then(extent) {
                    let row = pin.and_then(|p| p.point(PointSpace::Screen).ok().flatten()).map_or(0, |p| p.y);
                    pane.scroll((i64::from(row) - e.view_top as i64) as isize);
                }
            }
        }
    }

    /// Where the cursor is in the pane's view, if it's in view.
    pub fn in_view(&self, pane: &Pane) -> Option<(u16, u16)> {
        let e = extent(pane.terminal()?)?;
        let y = self.row.checked_sub(e.view_top).filter(|y| *y < e.view_rows)?;
        Some((self.col, y as u16))
    }

    /// The cursor's position, counted from the top of the scrollback.
    pub fn at(&self) -> Pos {
        Pos::new(self.col, self.row)
    }

    fn go(&mut self, p: Pos) {
        (self.col, self.row) = (p.col, p.row);
    }

    /// What the pane's label says: the mode, or the pattern being typed,
    /// and anything the last key found.
    pub fn label(&self) -> String {
        if let Some(p) = &self.prompt {
            return format!("{}{}", if p.back { '?' } else { '/' }, p.text);
        }
        let mut s = match (self.anchor.is_some(), self.shape) {
            (false, _) => "COPY",
            (true, Shape::Chars) => "VISUAL",
            (true, Shape::Lines) => "VISUAL LINE",
            (true, Shape::Block) => "VISUAL BLOCK",
        }
        .to_owned();
        let typed = match self.pending {
            Some((how, n)) => {
                let key = match (how.back, how.till) {
                    (false, false) => 'f',
                    (true, false) => 'F',
                    (false, true) => 't',
                    (true, true) => 'T',
                };
                format!("{}{key}", if n > 1 { n.to_string() } else { String::new() })
            }
            None if self.count > 0 => self.count.to_string(),
            None => String::new(),
        };
        let note = if self.pending_jump.is_some() { Some("Searching…") } else { self.note.as_deref() };
        for part in [Some(typed.as_str()).filter(|t| !t.is_empty()), note].into_iter().flatten() {
            s.push_str("  ");
            s.push_str(part);
        }
        s
    }

    /// What the pane's badge shows: the mode, then the cursor's line and
    /// column, both counted from 1. The line is counted from the first line
    /// the pane kept, as the Mac app counts it; the column from the left of
    /// the pane.
    pub fn badge(&self) -> String {
        format!("{} {}:{}", self.label(), self.row.saturating_add(1), u32::from(self.col) + 1)
    }

    /// Puts the cursor on a cell of the view, as a Find match names one,
    /// and brings the selection and the view along.
    pub fn put(&mut self, pane: &mut Pane, col: u16, view_row: u16) {
        self.cancel_jump();
        let Some(e) = pane.terminal().and_then(extent) else { return };
        self.go(Pos::new(col, e.view_top + u64::from(view_row)));
        self.settle(pane);
    }

    /// The pattern and direction a Find bar searched with: `n` carries on
    /// that way, `N` reverses it, and the matches show while copy mode is on.
    pub fn search_for(&mut self, needle: &str, back: bool, pane: &Pane) {
        self.back = back;
        self.note = None;
        self.set_needle(needle, pane);
    }

    /// The search's matches in view, for the pane to draw as Find draws
    /// its own; the one at the cursor is the selected one.
    pub fn hits(&self) -> Option<&[Hit]> {
        self.matcher.as_ref().map(|m| m.hits.as_slice())
    }

    pub fn search_busy(&self) -> bool {
        self.matcher.as_ref().is_some_and(|m| m.busy)
    }

    /// Whether the next key is text for the prompt or for `f`, which a
    /// binding mustn't take.
    pub fn wants_text(&self) -> bool {
        self.prompt.is_some() || self.pending.is_some()
    }

    /// Whether a character motion is waiting for its target.
    pub fn awaiting_find_char(&self) -> bool {
        self.pending.is_some()
    }

    /// The default action for this key given the current typed count.
    /// Check [`Self::wants_text`] first; this does not consume pending input.
    pub fn default_key(&self, key: &str, ctrl: bool) -> Option<Act> {
        default_act(key, ctrl, self.count > 0)
    }

    /// Discards a typed count when a key falls through to another handler.
    pub fn clear_count(&mut self) -> bool {
        std::mem::take(&mut self.count) != 0
    }

    /// Cancels the landing without discarding the search highlights.
    pub fn cancel_jump(&mut self) {
        self.pending_jump = None;
    }

    /// The copy cursor can be far from the row to restore on exit.
    pub fn prepare_reopen(&mut self, previous: &Pane) {
        if let Some(entry) = &mut self.entry
            && let EntryTop::Scrolled(pin) = &entry.top
        {
            let anchor = pin
                .as_ref()
                .and_then(|pin| pin.point(PointSpace::Screen).ok().flatten())
                .and_then(|point| ScrollAnchor::at(previous.terminal()?, point.y));
            entry.top = anchor.map_or(EntryTop::Live, EntryTop::Reopening);
        }
        self.forget_terminal();
    }

    /// Validate once against the new snapshot. The pin then follows ordinary history eviction.
    pub fn rebind_entry(&mut self, pane: &Pane) {
        if let Some(entry) = &mut self.entry
            && let EntryTop::Reopening(anchor) = entry.top
        {
            entry.top = match pane.terminal().and_then(|t| anchor.track(t)) {
                Some(pin) => EntryTop::Scrolled(Some(pin)),
                None => EntryTop::Live,
            };
        }
    }

    /// Release references to the old grid while preserving a live entry.
    pub fn forget_terminal(&mut self) {
        self.cancel_jump();
        self.matcher = None;
        if let Some(EntryView { top: EntryTop::Scrolled(_), .. }) = self.entry {
            self.entry = None;
        }
    }

    #[cfg(test)]
    pub fn key(&mut self, key: &str, ctrl: bool, pane: &mut Pane) -> Outcome {
        self.key_typed(key, ctrl, None, pane)
    }

    /// A key, with the text it types when it types any.
    pub fn key_typed(&mut self, key: &str, ctrl: bool, text: Option<&str>, pane: &mut Pane) -> Outcome {
        if pane.terminal().is_none() {
            return Outcome::Leave;
        }
        self.note = None;
        let text = text.or_else(|| (key.chars().count() == 1).then_some(key)).filter(|_| !ctrl);
        if self.prompt.is_some() {
            self.prompt_key(key, ctrl, text, pane);
            return Outcome::Stay;
        }
        if let Some((how, n)) = self.pending.take() {
            if let Some(ch) = text.and_then(|t| t.chars().next()).filter(|_| key != "escape") {
                self.last_find = Some((ch, how));
                self.find(ch, how, n, false, pane);
            }
            return Outcome::Stay;
        }
        match self.default_key(key, ctrl) {
            Some(act) => self.act(act, pane),
            None => {
                self.clear_count();
                Outcome::Stay
            }
        }
    }

    /// Pasted text goes into the prompt while it's open.
    pub fn paste(&mut self, text: &str, pane: &Pane) {
        let Some(p) = self.prompt.as_mut() else { return };
        p.text.push_str(text.lines().next().unwrap_or_default());
        let needle = p.text.clone();
        self.set_needle(&needle, pane);
    }

    pub fn act(&mut self, act: Act, pane: &mut Pane) -> Outcome {
        self.act_with_count(act, None, pane)
    }

    /// An explicit motion count is clamped to 1–9999 and replaces the typed
    /// prefix, which the motion consumes either way. Other actions ignore it.
    pub fn act_with_count(&mut self, act: Act, count: Option<u64>, pane: &mut Pane) -> Outcome {
        let Some(e) = pane.terminal().and_then(extent) else { return Outcome::Leave };
        if self.anchor.is_some() {
            let _ = self.sync(pane);
        }
        self.row = self.row.min(e.total.saturating_sub(1));
        if let Act::Count(d) = act {
            self.count = (self.count * 10 + u32::from(d)).min(MAX_COUNT);
            return Outcome::Stay;
        }
        if !matches!(act, Act::SearchAgain { .. }) {
            self.cancel_jump();
        }
        let n = u64::from(self.count.max(1));
        self.count = 0;
        if !matches!(act, Act::Move(Motion::Up | Motion::Down)) {
            self.want_col = None;
        }
        match act {
            Act::Count(_) => unreachable!("taken above"),
            Act::Exit => return Outcome::Leave,
            Act::Move(m) => self.motion(m, count.map_or(n, |n| n.clamp(1, u64::from(MAX_COUNT))), pane, &e),
            Act::Select(shape) => {
                if self.anchor.is_some() && self.shape == shape {
                    self.anchor = None;
                } else {
                    self.anchor = self.anchor.or(Some((self.col, self.row)));
                    self.shape = shape;
                }
            }
            Act::SwapEnds => {
                if let Some((c, r)) = self.anchor.replace((self.col, self.row)) {
                    (self.col, self.row) = (c, r);
                }
            }
            Act::Yank => {
                return match self.anchor.and_then(|_| pane.selection_text()) {
                    Some(text) => Outcome::Copy(text),
                    None => Outcome::Stay,
                };
            }
            Act::YankToLineEnd => {
                if let Some(text) = self.line_end_text(pane) {
                    return Outcome::Copy(text);
                }
                self.select(pane);
                return Outcome::Stay;
            }
            Act::Search { back } => {
                self.prompt = Some(Prompt { back, text: String::new(), count: n, before: self.needle.clone() });
                return Outcome::Stay;
            }
            Act::SearchAgain { reverse } => {
                if self.needle.is_empty() {
                    self.note = Some("No previous search".into());
                    return Outcome::Stay;
                }
                self.jump(self.back != reverse, n, pane);
            }
            Act::Find(how) => {
                self.pending = Some((how, n));
                return Outcome::Stay;
            }
            Act::FindAgain { reverse } => {
                let Some((ch, how)) = self.last_find else { return Outcome::Stay };
                self.find(ch, if reverse { how.reversed() } else { how }, n, true, pane);
                return Outcome::Stay;
            }
        }
        self.settle(pane);
        Outcome::Stay
    }

    /// Brings the view to the cursor and the selection to both.
    fn settle(&mut self, pane: &mut Pane) {
        if let Some(e) = pane.terminal().and_then(extent) {
            self.follow(pane, &e);
        }
        self.select(pane);
    }

    fn motion(&mut self, m: Motion, n: u64, pane: &mut Pane, e: &Extent) {
        use Motion::*;
        if matches!(m, ScrollUp | ScrollDown) {
            let rows = n.min(e.total) as isize;
            pane.scroll(if m == ScrollUp { -rows } else { rows });
            if let Some(e) = pane.terminal().and_then(extent) {
                self.row = self.row.clamp(e.view_top, (e.view_top + e.view_rows).saturating_sub(1));
            }
            return;
        }
        let Some(g) = pane.terminal().and_then(TerminalGrid::new) else { return };
        let last_row = e.total.saturating_sub(1);
        let here = self.at();
        let repeat = |f: &dyn Fn(Pos) -> Pos| (0..n).fold(here, |p, _| f(p));
        let col = self.col;
        let to_row = |row: u64| motion::snap(&g, Pos::new(col, row.min(last_row)));
        let visible = e.view_rows.min(e.total.saturating_sub(e.view_top)).max(1);
        let half = (e.view_rows / 2).max(1);
        let to = match m {
            Left => motion::along_row(&g, here, n, false),
            Right => motion::along_row(&g, here, n, true),
            Up | Down => {
                let col = *self.want_col.get_or_insert(self.col);
                let row = if m == Up { self.row.saturating_sub(n) } else { self.row + n };
                motion::snap(&g, Pos::new(col, row.min(last_row)))
            }
            WordForward => repeat(&|p| motion::word_forward(&g, p, false)),
            WordBackward => repeat(&|p| motion::word_backward(&g, p, false)),
            WordEnd => repeat(&|p| motion::word_end(&g, p, false)),
            BigWordForward => repeat(&|p| motion::word_forward(&g, p, true)),
            BigWordBackward => repeat(&|p| motion::word_backward(&g, p, true)),
            BigWordEnd => repeat(&|p| motion::word_end(&g, p, true)),
            LineStart => motion::line_start(&g, here),
            FirstNonBlank => motion::first_non_blank(&g, here),
            LineEnd => motion::line_end(&g, here),
            ScreenTop => to_row(e.view_top + (n - 1).min(visible - 1)),
            ScreenMiddle => to_row(e.view_top + (visible - 1) / 2),
            ScreenBottom => to_row(e.view_top + (visible - 1).saturating_sub(n - 1)),
            HalfPageUp => to_row(self.row.saturating_sub(half * n)),
            HalfPageDown => to_row(self.row + half * n),
            PageUp => to_row(self.row.saturating_sub(e.view_rows * n)),
            PageDown => to_row(self.row + e.view_rows * n),
            Top => to_row(0),
            Bottom => to_row(last_row),
            ParagraphBackward => repeat(&|p| motion::paragraph(&g, p, true)),
            ParagraphForward => repeat(&|p| motion::paragraph(&g, p, false)),
            MatchingBracket => motion::matching_bracket(&g, here, n),
            ScrollUp | ScrollDown => unreachable!("scrolled above"),
        };
        self.go(to);
    }

    fn find(&mut self, ch: char, how: FindChar, n: u64, again: bool, pane: &mut Pane) {
        let to = pane
            .terminal()
            .and_then(TerminalGrid::new)
            .and_then(|g| motion::find_char(&g, self.at(), ch, how, n, again));
        if let Some(to) = to {
            self.go(to);
            self.settle(pane);
        }
    }

    fn prompt_key(&mut self, key: &str, ctrl: bool, text: Option<&str>, pane: &mut Pane) {
        let Some(p) = self.prompt.as_mut() else { return };
        match (key, ctrl) {
            ("escape", _) | ("c", true) => self.close_prompt(pane),
            ("enter", _) => {
                let Some(p) = self.prompt.take() else { return };
                // An empty pattern searches for the last one again, as in vi.
                let needle = if p.text.is_empty() { p.before } else { p.text };
                if needle.is_empty() {
                    self.set_needle("", pane);
                    return;
                }
                self.set_needle(&needle, pane);
                self.back = p.back;
                self.jump(p.back, p.count, pane);
                self.settle(pane);
            }
            ("backspace", _) => {
                if p.text.pop().is_none() {
                    self.close_prompt(pane);
                } else {
                    let needle = p.text.clone();
                    self.set_needle(&needle, pane);
                }
            }
            ("u", true) => {
                p.text.clear();
                self.set_needle("", pane);
            }
            _ => {
                if let Some(t) = text.filter(|t| !t.chars().any(char::is_control)) {
                    p.text.push_str(t);
                    let needle = p.text.clone();
                    self.set_needle(&needle, pane);
                }
            }
        }
    }

    fn close_prompt(&mut self, pane: &Pane) {
        if let Some(p) = self.prompt.take() {
            self.set_needle(&p.before, pane);
        }
    }

    /// Searches for `needle`, which the matches then show; empty stops
    /// searching. The prompt sets it as it's typed.
    fn set_needle(&mut self, needle: &str, pane: &Pane) {
        self.cancel_jump();
        if self.prompt.is_none() {
            self.needle = needle.to_owned();
        }
        let Some(t) = pane.terminal() else { return };
        if needle.is_empty() {
            self.matcher = None;
            return;
        }
        if self.matcher.is_none() {
            self.matcher = Search::new(t).ok().map(|search| Matcher { search, hits: Vec::new(), busy: true });
        }
        if let Some(m) = self.matcher.as_mut() {
            let _ = m.search.set_needle(t, Some(needle));
            m.busy = true;
        }
    }

    /// Moves to the `n`th match from the cursor, down or with `back` up.
    /// A match out of view comes to the middle of it, with what's around it.
    fn jump(&mut self, back: bool, n: u64, pane: &mut Pane) {
        let Some(t) = pane.terminal() else { return };
        if self.matcher.is_none() {
            let needle = self.needle.clone();
            self.set_needle(&needle, pane);
        }
        let Some(m) = self.matcher.as_mut() else { return };
        if self.incremental_search {
            // A newer repeat supersedes an unfinished one without spending another frame's budget.
            if self.pending_jump.is_some() || !crate::find::advance(&mut m.search, t) {
                m.busy = true;
                self.pending_jump = PendingJump::new(t, self.at(), back, n);
                return;
            }
        } else {
            let _ = m.search.run(t);
        }
        m.busy = false;
        self.land_match(back, n, pane);
    }

    fn land_match(&mut self, back: bool, n: u64, pane: &mut Pane) -> bool {
        let Some(t) = pane.terminal() else { return false };
        let Some(m) = self.matcher.as_ref() else { return false };
        let starts = match_starts(t, &m.search.matches(t).unwrap_or_default());
        let Some((at, wrapped)) = motion::counted_match(starts, self.at(), back, n) else {
            self.note = Some(format!("No match for “{}”", self.needle));
            return false;
        };
        self.go(at);
        if let Some(e) = pane.terminal().and_then(extent)
            && (at.row < e.view_top || at.row >= e.view_top + e.view_rows)
        {
            pane.scroll((at.row as i64 - (e.view_top + e.view_rows / 2) as i64) as isize);
        }
        if wrapped {
            let note = if back {
                "Search hit the top, went on from the bottom"
            } else {
                "Search hit the bottom, went on from the top"
            };
            self.note = Some(note.into());
        }
        true
    }

    /// Catches up with new output and collects the matches in view.
    pub fn refresh(&mut self, pane: &Pane) {
        self.advance_matches(pane);
        self.refresh_hits(pane);
    }

    /// Also completes a jump waiting for the rest of the scrollback.
    pub fn refresh_interactive(&mut self, pane: &mut Pane) {
        if self.pending_jump.as_ref().is_some_and(|j| !pane.terminal().is_some_and(|t| j.is_at(t, self.at()))) {
            self.cancel_jump();
        }
        self.advance_matches(pane);
        if !self.search_busy()
            && let Some(jump) = self.pending_jump.take()
            && self.land_match(jump.back, jump.count, pane)
        {
            self.settle(pane);
            // The viewport may now cover different search pages.
            if let (Some(t), Some(m)) = (pane.terminal(), self.matcher.as_mut()) {
                let _ = m.search.feed(t);
            }
        }
        self.refresh_hits(pane);
    }

    fn advance_matches(&mut self, pane: &Pane) {
        if let (Some(t), Some(m)) = (pane.terminal(), self.matcher.as_mut()) {
            m.busy = !crate::find::advance(&mut m.search, t);
        }
    }

    fn refresh_hits(&mut self, pane: &Pane) {
        let at = self.at();
        let Some(m) = self.matcher.as_mut() else { return };
        m.hits.clear();
        let Some(t) = pane.terminal() else { return };
        for s in m.search.viewport_matches(t).unwrap_or_default() {
            let selected = self.prompt.is_none() && match_start(t, &s) == Some(at);
            crate::find::hits_of(t, &s, selected, &mut m.hits);
        }
    }

    /// Selects from the cursor to the end of its line and returns the text,
    /// or `None`, with the selection untouched, when there is none.
    fn line_end_text(&self, pane: &Pane) -> Option<String> {
        let t = pane.terminal()?;
        let g = TerminalGrid::new(t)?;
        let end = motion::line_last_cell(&g, self.at());
        let at = |p: Pos| t.grid_ref(Point::Screen(PointCoordinate { x: p.col, y: p.row as u32 })).ok();
        t.set_selection(Some(&Selection::new(at(self.at())?, at(end)?, false))).ok()?;
        pane.selection_text()
    }

    /// Scrolls the view just enough to keep the cursor in it.
    fn follow(&self, pane: &mut Pane, e: &Extent) {
        let bottom = e.view_top + e.view_rows;
        let delta = if self.row < e.view_top {
            self.row as i64 - e.view_top as i64
        } else if self.row >= bottom {
            (self.row + 1 - bottom) as i64
        } else {
            0
        };
        if delta != 0 {
            pane.scroll(delta as isize);
        }
    }

    /// The selection's ends as libghostty takes them, and whether it's a
    /// rectangle. A rectangle's ends are its corners as they are, the
    /// anchor first; the others run in reading order.
    fn ends(&self, cols: u16) -> Option<(Cell, Cell, bool)> {
        let a = self.anchor?;
        let b = (self.col, self.row);
        if self.shape == Shape::Block {
            return Some((a, b, true));
        }
        let (mut s, mut e) = if (a.1, a.0) <= (b.1, b.0) { (a, b) } else { (b, a) };
        if self.shape == Shape::Lines {
            s.0 = 0;
            e.0 = cols.saturating_sub(1);
        }
        Some((s, e, false))
    }

    /// Moves the cursor and anchor to where libghostty's selection is now.
    /// It keeps the selection on its text as full scrollback drops old rows,
    /// which shifts the rows counted from the top of the scrollback.
    ///
    /// Returns true when a selection being made is gone, because its text
    /// left the scrollback or the program cleared the screen under it.
    pub fn sync(&mut self, pane: &Pane) -> bool {
        let held = self.anchor.is_some();
        let lost = |c: &mut Self| {
            c.anchor = None;
            c.cursor_end = false;
            held
        };
        let Some(t) = pane.terminal() else { return lost(self) };
        let Ok(Some(sel)) = t.selection() else { return lost(self) };
        let point = |g| t.point_from_grid_ref(&g, PointSpace::Screen).ok().flatten();
        let (Some(start), Some(end)) = (point(sel.start()), point(sel.end())) else { return lost(self) };
        let (anchor, cursor) = if self.cursor_end { (start, end) } else { (end, start) };
        if self.shape == Shape::Lines {
            self.row = u64::from(cursor.y);
            if let Some(a) = self.anchor.as_mut() {
                a.1 = u64::from(anchor.y);
            }
        } else {
            self.col = cursor.x;
            self.row = u64::from(cursor.y);
            self.anchor = Some((anchor.x, u64::from(anchor.y)));
        }
        if let Some(e) = extent(t) {
            self.row = self.row.min(e.total.saturating_sub(1));
        }
        false
    }

    fn select(&mut self, pane: &Pane) {
        let Some(t) = pane.terminal() else { return };
        let cols = t.cols().unwrap_or(1);
        let at = |(x, y): (u16, u64)| t.grid_ref(Point::Screen(PointCoordinate { x, y: y as u32 }));
        let Some((s, e, rectangle)) = self.ends(cols) else {
            self.cursor_end = false;
            let _ = t.set_selection(None);
            return;
        };
        if let (Ok(s), Ok(e)) = (at(s), at(e)) {
            self.cursor_end = rectangle || self.anchor.is_some_and(|a| (a.1, a.0) <= (self.row, self.col));
            let _ = t.set_selection(Some(&Selection::new(s, e, rectangle)));
        }
    }
}

#[cfg(test)]
mod tests;
