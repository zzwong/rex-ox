//! Copy mode: a cursor of the app's own that moves through a pane's
//! scrollback by keyboard, selects, searches and copies, the way vi moves.
//! Where each motion lands is `copy_motion`'s to say.

use crate::{
    copy_motion::{self as motion, FindChar, Pos, TerminalGrid},
    find::Hit,
    pane::Pane,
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
        let Some(entry) = self.entry.filter(|entry| entry.same_screen(pane)) else { return };
        match entry.top {
            EntryTop::Live => pane.scroll_to_bottom(),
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
mod tests {
    use ghostty_vt::terminal::Options;

    use super::*;

    fn pane() -> Pane {
        let mut t = Terminal::new(Options { cols: 10, rows: 3, max_scrollback: 1000 }).unwrap();
        let lines: Vec<String> = (0..8).map(|i| format!("line {i}")).collect();
        t.vt_write(lines.join("\r\n").as_bytes());
        Pane::for_terminal(t).unwrap()
    }

    /// A pane showing `text`, each `\n` a new line.
    fn pane_with(cols: u16, rows: u16, text: &str) -> Pane {
        let t = Terminal::new(Options { cols, rows, max_scrollback: 1000 }).unwrap();
        let mut p = Pane::for_terminal(t).unwrap();
        p.feed_local(text.replace('\n', "\r\n").as_bytes());
        p
    }

    fn keys(c: &mut CopyMode, p: &mut Pane, keys: &str) -> Outcome {
        let mut last = Outcome::Stay;
        for k in keys.split(' ') {
            let (key, ctrl) = match k.strip_prefix("ctrl+") {
                Some(k) => (k, true),
                None => (k, false),
            };
            last = c.key(key, ctrl, p);
        }
        last
    }

    /// Copy mode at a cell, as if moved there.
    fn at(p: &Pane, col: u16, row: u64) -> CopyMode {
        let mut c = CopyMode::new("b", p).unwrap();
        (c.col, c.row) = (col, row);
        c
    }

    #[test]
    fn moving_up_into_history_and_yanking_a_line() {
        let mut p = pane();
        let mut c = CopyMode::new("b", &p).unwrap();
        assert_eq!(c.row, 7);
        for k in ["3", "k"] {
            c.key(k, false, &mut p);
        }
        assert_eq!(c.row, 4);
        // The view scrolled to keep the cursor in it.
        assert!(c.in_view(&p).is_some());
        c.key("V", false, &mut p);
        assert_eq!(c.key("y", false, &mut p), Outcome::Copy("line 4".into()));
    }

    fn dense_search_pane(lines: u64) -> Pane {
        let mut t = Terminal::new(Options { cols: 40, rows: 24, max_scrollback: 32 << 20 }).unwrap();
        let lines: String = (1..=lines).map(|i| format!("hit{i:05}\r\n")).collect();
        t.vt_write(lines.as_bytes());
        Pane::for_terminal(t).unwrap()
    }

    #[test]
    fn counted_search_does_not_rescan_dense_scrollback() {
        const LINES: u64 = 20_000;
        let mut p = dense_search_pane(LINES);
        let mut c = CopyMode::enter("b", &mut p).unwrap();
        c.search_for("hit", true, &p);
        for _ in 0..4 {
            c.act(Act::Count(9), &mut p);
        }
        motion::MATCH_PROBES.set(0);
        c.act(Act::SearchAgain { reverse: false }, &mut p);
        let probes = motion::MATCH_PROBES.get();
        assert_eq!(c.at(), Pos::new(0, LINES - u64::from(MAX_COUNT)));
        assert!(c.in_view(&p).is_some());
        eprintln!("{probes} match probes for {LINES} matches");
        assert!(probes < LINES as usize * 4, "{probes} match probes for {LINES} matches");
    }

    #[test]
    fn cold_counted_search_waits_for_matches_and_keeps_the_selection() {
        let mut p = dense_search_pane(40_000);
        let mut c = CopyMode::enter("b", &mut p).unwrap().with_incremental_search();
        c.search_for("hit", true, &p);
        let origin = c.at();
        let entry_view = p.scrolled();
        keys(&mut c, &mut p, "V 9 9 9 9 n");
        assert!(c.pending_jump.is_some());
        assert_eq!(c.label(), "VISUAL LINE  Searching…");
        assert_eq!(c.at(), origin);
        assert_eq!(p.scrolled(), entry_view);
        for _ in 0..32 {
            c.refresh_interactive(&mut p);
            if !c.search_busy() {
                break;
            }
        }
        assert!(c.pending_jump.is_none());
        assert_eq!(c.anchor, Some((origin.col, origin.row)));
        assert_eq!(c.at(), Pos::new(0, origin.row - u64::from(MAX_COUNT)));
        assert_eq!(c.in_view(&p).unwrap().1, 12);
        assert!(p.selection_text().unwrap().starts_with("hit30002\nhit30003\n"));
    }

    #[test]
    fn unfinished_search_cannot_move_a_changed_cursor_or_terminal() {
        for change in ["cancel", "escape", "move", "cursor", "needle", "screen", "terminal", "replacement"] {
            let mut p = pane_with(20, 4, "hit0\nhit1\nhit2\nend");
            let mut c = CopyMode::enter("b", &mut p).unwrap().with_incremental_search();
            c.search_for("hit", true, &p);
            c.pending_jump = PendingJump::new(p.terminal().unwrap(), c.at(), true, 2);
            assert!(c.pending_jump.is_some());
            match change {
                "cancel" => c.cancel_jump(),
                "escape" => assert_eq!(c.act(Act::Exit, &mut p), Outcome::Leave),
                "move" => {
                    c.act(Act::Move(Motion::Up), &mut p);
                }
                "cursor" => c.go(Pos::new(0, 2)),
                "needle" => c.search_for("hit0", false, &p),
                "screen" => p.feed_local(b"\x1b[?1049h"),
                "terminal" => {
                    c.forget_terminal();
                    p = pane();
                }
                "replacement" => p = pane(),
                _ => unreachable!(),
            };
            let at = c.at();
            c.refresh_interactive(&mut p);
            assert!(c.pending_jump.is_none(), "{change}");
            assert_eq!(c.at(), at, "{change}");
        }
    }

    #[test]
    fn default_key_uses_the_count_until_it_is_cleared() {
        let mut p = pane();
        let mut c = CopyMode::enter("b", &mut p).unwrap();
        let line_start = Some(Act::Move(Motion::LineStart));
        assert_eq!(c.default_key("0", false), line_start);
        c.key("3", false, &mut p);
        assert_eq!(c.default_key("0", false), Some(Act::Count(0)));
        assert_eq!(c.default_key("a", false), None);
        assert_eq!(c.label(), "COPY  3");
        c.clear_count();
        assert_eq!(c.default_key("0", false), line_start);
        c.key("3", false, &mut p);
        assert_eq!(c.key("a", false, &mut p), Outcome::Stay);
        assert_eq!(c.default_key("0", false), line_start);
    }

    #[test]
    fn replacing_the_terminal_drops_the_search_and_entry_view() {
        let mut p = pane();
        p.scroll(-2);
        let mut c = CopyMode::enter("b", &mut p).unwrap();
        c.search_for("line", false, &p);
        assert!(c.hits().is_some());
        assert!(c.same_screen(&p));

        c.forget_terminal();
        p = pane();
        p.scroll(-1);
        assert!(c.hits().is_none());
        assert!(!c.same_screen(&p));
        let before = p.scrolled();
        c.restore(&mut p);
        assert_eq!(p.scrolled(), before);
    }

    #[test]
    fn replacing_the_terminal_keeps_a_live_entry() {
        let mut p = pane();
        let mut c = CopyMode::enter("b", &mut p).unwrap();
        c.forget_terminal();
        p = pane();
        keys(&mut c, &mut p, "3 k");
        assert!(p.scrolled().is_some());
        assert_eq!(c.key("q", false, &mut p), Outcome::Leave);
        c.restore(&mut p);
        assert!(p.scrolled().is_none());
    }

    #[test]
    fn explicit_motion_count_overrides_and_clears_the_typed_count() {
        let mut p = pane();
        let mut c = at(&p, 0, 0);
        let down = Act::Move(Motion::Down);
        c.key("3", false, &mut p);
        assert_eq!(c.act_with_count(down, Some(2), &mut p), Outcome::Stay);
        assert_eq!(c.row, 2);
        assert_eq!(c.label(), "COPY");
        c.act(down, &mut p);
        assert_eq!(c.row, 3);
    }

    #[test]
    fn absent_motion_count_uses_the_typed_count() {
        let mut p = pane();
        let mut c = at(&p, 0, 0);
        c.key("3", false, &mut p);
        assert_eq!(c.act_with_count(Act::Move(Motion::Down), None, &mut p), Outcome::Stay);
        assert_eq!(c.row, 3);
    }

    #[test]
    fn explicit_motion_count_is_capped() {
        let mut p = pane_with(2, 10_001, "");
        let mut c = at(&p, 0, 0);
        let down = Act::Move(Motion::Down);
        assert_eq!(c.act_with_count(down, Some(50_000), &mut p), Outcome::Stay);
        assert_eq!(c.row, 9999);
        c.act(down, &mut p);
        assert_eq!(c.row, 10_000);
    }

    #[test]
    fn explicit_count_does_not_override_a_find_prefix() {
        let mut p = pane_with(10, 3, "a,b,c,d");
        let mut c = at(&p, 0, 0);
        c.key("3", false, &mut p);
        c.act_with_count(Act::Find(FindChar { back: false, till: false }), Some(2), &mut p);
        c.key(",", false, &mut p);
        assert_eq!(c.col, 5);
    }

    /// Scrollback that is full drops its oldest rows as output arrives, so
    /// row numbers counted from its top shift. The selection must stay on
    /// the text it was made on.
    #[test]
    fn a_selection_stays_on_its_text_when_full_scrollback_drops_rows() {
        let mut t = Terminal::new(Options { cols: 12, rows: 3, max_scrollback: 1 }).unwrap();
        for i in 0..9000 {
            t.vt_write(format!("line {i}\r\n").as_bytes());
        }
        let mut p = Pane::for_terminal(t).unwrap();
        let mut c = CopyMode::new("b", &p).unwrap();
        // Near enough to survive the rows that drop, far enough up that its
        // old row number still exists afterwards but names other text.
        for k in ["1", "0", "0", "0", "k", "V"] {
            c.key(k, false, &mut p);
        }
        let before = p.terminal().unwrap().scrollbar().unwrap().total;
        for i in 9000..11600 {
            p.feed_local(format!("line {i}\r\n").as_bytes());
        }
        let after = p.terminal().unwrap().scrollbar().unwrap().total;
        assert!(after < before, "the test needs scrollback to have dropped rows: {before} -> {after}");
        assert_eq!(p.selection_text().as_deref(), Some("line 8000"));
        // One more motion, then yank: still the line selected before the output.
        c.key("j", false, &mut p);
        c.key("k", false, &mut p);
        assert_eq!(c.key("y", false, &mut p), Outcome::Copy("line 8000".into()));
    }

    #[test]
    fn a_character_selection_runs_between_anchor_and_cursor() {
        let mut p = pane();
        let mut c = CopyMode::new("b", &p).unwrap();
        for k in ["k", "0", "v", "l", "l", "l"] {
            c.key(k, false, &mut p);
        }
        assert_eq!(c.key("y", false, &mut p), Outcome::Copy("line".into()));
        assert_eq!(c.key("escape", false, &mut p), Outcome::Leave);
    }

    #[test]
    fn live_output_on_selected_line_does_not_freeze_selection_and_v_clears_it() {
        let mut t = Terminal::new(Options { cols: 20, rows: 4, max_scrollback: 100 }).unwrap();
        t.vt_write(b"row 0\r\nrow 1\r\nrow 2");
        let mut p = Pane::for_terminal(t).unwrap();
        let mut c = CopyMode::new("b", &p).unwrap();
        // Select row 1 in line mode.
        c.key("k", false, &mut p);
        c.key("V", false, &mut p);
        assert!(p.selection_text().is_some());
        // Live output overwrites text on the active line and adds a new row.
        p.feed_local(b"\rchanged\r\nrow 3");
        // Extending down with j must still update the selection and yank both lines.
        c.key("j", false, &mut p);
        assert_eq!(c.key("y", false, &mut p), Outcome::Copy("row 1\nchanged".into()));

        // Toggling v off clears the terminal's selection.
        let mut c = CopyMode::new("b", &p).unwrap();
        c.key("0", false, &mut p);
        c.key("v", false, &mut p);
        assert!(p.selection_text().is_some());
        c.key("v", false, &mut p);
        assert_eq!(p.selection_text(), None);
    }

    #[test]
    fn sync_updates_caret_after_scrollback_evicts_rows_before_next_key() {
        let mut t = Terminal::new(Options { cols: 12, rows: 3, max_scrollback: 1 }).unwrap();
        for i in 0..9000 {
            t.vt_write(format!("line {i}\r\n").as_bytes());
        }
        let mut p = Pane::for_terminal(t).unwrap();
        let mut c = CopyMode::new("b", &p).unwrap();
        for k in ["1", "0", "0", "0", "k", "V"] {
            c.key(k, false, &mut p);
        }
        let row_before = c.row;
        for i in 9000..11600 {
            p.feed_local(format!("line {i}\r\n").as_bytes());
        }
        assert!(!c.sync(&p));
        assert!(c.row < row_before, "expected caret row to shift down with evicted history");
        assert!(c.in_view(&p).is_some());
    }

    #[test]
    fn sync_reports_a_selection_lost_to_the_alternate_screen() {
        let t = Terminal::new(Options { cols: 12, rows: 3, max_scrollback: 1000 }).unwrap();
        let mut p = Pane::for_terminal(t).unwrap();
        p.feed_local(b"one\r\ntwo\r\n");
        let mut c = CopyMode::new("b", &p).unwrap();
        c.key("v", false, &mut p);
        assert!(!c.sync(&p));
        p.feed_local(b"\x1b[?1049h");
        assert!(c.sync(&p));
        assert!(c.anchor.is_none());
        assert!(!c.sync(&p), "only the first sync after the loss reports it");
    }

    #[test]
    fn word_motions_take_counts_and_select_what_they_pass() {
        let mut p = pane_with(30, 4, "alpha beta-gamma delta\nnext");
        let mut c = at(&p, 0, 0);
        keys(&mut c, &mut p, "w");
        assert_eq!(c.at(), Pos::new(6, 0));
        keys(&mut c, &mut p, "3 w");
        assert_eq!(c.at(), Pos::new(17, 0));
        keys(&mut c, &mut p, "2 b");
        assert_eq!(c.at(), Pos::new(10, 0));
        keys(&mut c, &mut p, "W");
        assert_eq!(c.at(), Pos::new(17, 0));
        keys(&mut c, &mut p, "B B");
        assert_eq!(c.at(), Pos::new(0, 0));
        assert_eq!(keys(&mut c, &mut p, "v E y"), Outcome::Copy("alpha".into()));
        let mut c = at(&p, 6, 0);
        assert_eq!(keys(&mut c, &mut p, "v 2 e y"), Outcome::Copy("beta-".into()));
        let mut c = at(&p, 17, 0);
        // `w` from the last word goes on to the next line.
        keys(&mut c, &mut p, "w");
        assert_eq!(c.at(), Pos::new(0, 1));
    }

    #[test]
    fn line_and_screen_motions() {
        let mut p = pane_with(20, 6, "   indented line\nshort");
        let mut c = at(&p, 8, 0);
        keys(&mut c, &mut p, "^");
        assert_eq!(c.at(), Pos::new(3, 0));
        keys(&mut c, &mut p, "$");
        assert_eq!(c.at(), Pos::new(15, 0));
        keys(&mut c, &mut p, "0");
        assert_eq!(c.at(), Pos::new(0, 0));
        keys(&mut c, &mut p, "end");
        assert_eq!(c.at(), Pos::new(15, 0));
        keys(&mut c, &mut p, "home");
        assert_eq!(c.at(), Pos::new(0, 0));
        // H, M and L keep the column, as j and k do.
        keys(&mut c, &mut p, "L");
        assert_eq!(c.at(), Pos::new(0, 5));
        keys(&mut c, &mut p, "M");
        assert_eq!(c.at(), Pos::new(0, 2));
        keys(&mut c, &mut p, "H");
        assert_eq!(c.at(), Pos::new(0, 0));
        keys(&mut c, &mut p, "3 H");
        assert_eq!(c.at(), Pos::new(0, 2));
        keys(&mut c, &mut p, "2 L");
        assert_eq!(c.at(), Pos::new(0, 4));
    }

    #[test]
    fn paragraph_motions_take_counts() {
        let mut p = pane_with(10, 10, "a\nb\n\nc\n\nd");
        let mut c = at(&p, 0, 0);
        keys(&mut c, &mut p, "}");
        assert_eq!(c.row, 2);
        keys(&mut c, &mut p, "{");
        assert_eq!(c.row, 0);
        keys(&mut c, &mut p, "2 }");
        assert_eq!(c.row, 4);
    }

    /// Scrolling a row moves the view and leaves the cursor on its text
    /// until the text leaves the view.
    #[test]
    fn ctrl_y_and_ctrl_e_scroll_the_view_a_row() {
        let mut p = pane();
        let mut c = CopyMode::new("b", &p).unwrap();
        let top = |p: &Pane| p.terminal().unwrap().scrollbar().unwrap().offset;
        assert_eq!((top(&p), c.row), (5, 7));
        keys(&mut c, &mut p, "ctrl+y");
        assert_eq!((top(&p), c.row), (4, 6));
        keys(&mut c, &mut p, "k ctrl+y");
        assert_eq!((top(&p), c.row), (3, 5));
        keys(&mut c, &mut p, "2 ctrl+e");
        assert_eq!((top(&p), c.row), (5, 5));
    }

    #[test]
    fn find_character_with_counts_and_repeats() {
        let mut p = pane_with(30, 3, "a,b,c,d,e");
        let mut c = at(&p, 0, 0);
        keys(&mut c, &mut p, "f ,");
        assert_eq!(c.col, 1);
        keys(&mut c, &mut p, "2 f ,");
        assert_eq!(c.col, 5);
        keys(&mut c, &mut p, ";");
        assert_eq!(c.col, 7);
        keys(&mut c, &mut p, ",");
        assert_eq!(c.col, 5);
        keys(&mut c, &mut p, "T a");
        assert_eq!(c.col, 1);
        keys(&mut c, &mut p, "t e");
        assert_eq!(c.col, 7);
        // `;` after `t` goes on to the next one instead of staying.
        keys(&mut c, &mut p, "0 t , ;");
        assert_eq!(c.col, 2);
        keys(&mut c, &mut p, "F d");
        assert_eq!(c.col, 2, "no d before the cursor: it stays");
        // Escape gives up waiting for the character.
        keys(&mut c, &mut p, "f escape");
        assert_eq!(c.col, 2);
        assert_eq!(keys(&mut c, &mut p, "escape"), Outcome::Leave);
    }

    /// A count before `f` shows while the character is awaited.
    #[test]
    fn the_label_shows_the_mode_and_what_is_being_typed() {
        let mut p = pane();
        let mut c = CopyMode::new("b", &p).unwrap();
        assert_eq!(c.label(), "COPY");
        keys(&mut c, &mut p, "3");
        assert_eq!(c.label(), "COPY  3");
        keys(&mut c, &mut p, "t");
        assert_eq!(c.label(), "COPY  3t");
        keys(&mut c, &mut p, "x ctrl+v");
        assert_eq!(c.label(), "VISUAL BLOCK");
        keys(&mut c, &mut p, "V");
        assert_eq!(c.label(), "VISUAL LINE");
        keys(&mut c, &mut p, "? l i");
        assert_eq!(c.label(), "?li");
    }

    /// The badge counts the line from the top of the scrollback and the
    /// column from the left of the pane, both from 1.
    #[test]
    fn the_badge_counts_the_line_and_the_column_from_one() {
        let mut p = pane();
        let mut c = CopyMode::new("b", &p).unwrap();
        // The pane holds eight lines, and the cursor starts after the last.
        assert_eq!(c.badge(), "COPY 8:7", "the cursor is past the end of the last line");
        keys(&mut c, &mut p, "0");
        assert_eq!(c.badge(), "COPY 8:1");
        keys(&mut c, &mut p, "k v");
        assert_eq!(c.badge(), "VISUAL 7:1");
        // A scrolled view counts from the scrollback's first line, not from
        // the top of the screen.
        let t = Terminal::new(Options { cols: 20, rows: 5, max_scrollback: 1000 }).unwrap();
        let mut p = Pane::for_terminal(t).unwrap();
        let lines: Vec<String> = (0..30).map(|i| format!("line {i}")).collect();
        p.feed_local(lines.join("\r\n").as_bytes());
        let c = CopyMode::new("b", &p).unwrap();
        assert_eq!(p.terminal().unwrap().scrollbar().unwrap().offset, 25, "the view is scrolled");
        assert_eq!(c.badge(), "COPY 30:8");
    }

    /// A Find match puts the cursor on it, and `n` goes on from there with
    /// the pattern Find searched for.
    #[test]
    fn a_find_match_puts_the_cursor_on_it() {
        let mut p = pane_with(20, 5, "one\ntwo\nthree\ntwo");
        let mut c = at(&p, 0, 0);
        c.search_for("two", false, &p);
        c.put(&mut p, 0, 1);
        assert_eq!(c.at(), Pos::new(0, 1));
        assert_eq!(c.in_view(&p), Some((0, 1)));
        keys(&mut c, &mut p, "n");
        assert_eq!(c.at(), Pos::new(0, 3));
        // The match under the cursor is the one drawn as selected.
        c.refresh(&p);
        assert!(c.hits().unwrap().iter().any(|h| h.selected && h.from == 0 && h.to == 2));
    }

    #[test]
    fn repeating_a_backward_find_bar_search_preserves_its_direction() {
        let mut p = pane_with(20, 5, "one\ntwo\nthree\ntwo\ntwo");
        let mut c = at(&p, 0, 3);
        c.search_for("two", true, &p);
        keys(&mut c, &mut p, "n");
        assert_eq!(c.at(), Pos::new(0, 1));
        keys(&mut c, &mut p, "N");
        assert_eq!(c.at(), Pos::new(0, 3));
    }

    #[test]
    fn a_block_selection_copies_a_rectangle() {
        let mut p = pane_with(20, 5, "abcdef\nghijkl\nmnopqr");
        let mut c = at(&p, 1, 0);
        keys(&mut c, &mut p, "ctrl+v 2 j 2 l");
        assert_eq!(c.label(), "VISUAL BLOCK");
        assert_eq!(keys(&mut c, &mut p, "y"), Outcome::Copy("bcd\nhij\nnop".into()));
        // From the bottom right up to the top left, and after o.
        let mut c = at(&p, 4, 2);
        assert_eq!(keys(&mut c, &mut p, "ctrl+v k h h h o h y"), Outcome::Copy("hij\nnop".into()));
    }

    /// The selection keeps its shape and its corners through a sync, which
    /// runs before every key.
    #[test]
    fn a_block_selection_survives_sync() {
        let mut p = pane_with(20, 5, "abcdef\nghijkl\nmnopqr");
        let mut c = at(&p, 4, 0);
        keys(&mut c, &mut p, "ctrl+v j h h");
        assert!(!c.sync(&p));
        assert_eq!((c.anchor, c.at()), (Some((4, 0)), Pos::new(2, 1)));
        assert_eq!(keys(&mut c, &mut p, "y"), Outcome::Copy("cde\nijk".into()));
    }

    #[test]
    fn v_switches_shape_while_selecting() {
        let mut p = pane_with(20, 5, "abcdef\nghijkl");
        let mut c = at(&p, 2, 0);
        keys(&mut c, &mut p, "v j");
        assert_eq!(p.selection_text().as_deref(), Some("cdef\nghi"));
        keys(&mut c, &mut p, "V");
        assert_eq!(p.selection_text().as_deref(), Some("abcdef\nghijkl"));
        keys(&mut c, &mut p, "ctrl+v");
        assert_eq!(p.selection_text().as_deref(), Some("c\ni"));
        keys(&mut c, &mut p, "ctrl+v");
        assert_eq!(p.selection_text(), None);
    }

    #[test]
    fn yank_to_end_of_line_takes_the_whole_wrapped_line() {
        let mut p = pane_with(10, 5, "first line runs on\nnext");
        let mut c = at(&p, 6, 0);
        assert_eq!(keys(&mut c, &mut p, "D"), Outcome::Copy("line runs on".into()));
        // A selection being made gives way to it.
        let mut c = at(&p, 0, 2);
        assert_eq!(keys(&mut c, &mut p, "v k k l l D"), Outcome::Copy("rst line runs on".into()));
        // Nothing past the end of the text: it stays, keeping the selection.
        let mut c = at(&p, 1, 2);
        assert_eq!(keys(&mut c, &mut p, "v 5 l D"), Outcome::Stay);
        assert!(p.selection_text().is_some());
    }

    #[test]
    fn wide_characters_take_one_stop_and_yank_whole() {
        let mut p = pane_with(20, 4, "ab 漢字かな end\n12345678");
        let mut c = at(&p, 0, 0);
        keys(&mut c, &mut p, "w");
        assert_eq!(c.col, 3);
        keys(&mut c, &mut p, "l");
        assert_eq!(c.col, 5);
        assert_eq!(keys(&mut c, &mut p, "v y"), Outcome::Copy("字".into()));
        // Up onto a wide character's right half and back down: the column
        // it came from, not the one the wide character pushed it to.
        let mut c = at(&p, 6, 1);
        keys(&mut c, &mut p, "k");
        assert_eq!(c.at(), Pos::new(5, 0));
        keys(&mut c, &mut p, "j");
        assert_eq!(c.at(), Pos::new(6, 1));
        let mut c = at(&p, 0, 0);
        assert_eq!(keys(&mut c, &mut p, "f か v $ y"), Outcome::Copy("かな end".into()));
    }

    #[test]
    fn search_goes_down_and_up_from_the_cursor_and_wraps() {
        let text: Vec<String> =
            (0..30).map(|i| if i % 10 == 3 { format!("x needle {i}") } else { format!("line {i}") }).collect();
        let mut p = pane_with(20, 5, &text.join("\n"));
        let mut c = at(&p, 0, 10);
        assert_eq!(keys(&mut c, &mut p, "/ n e e d l e"), Outcome::Stay);
        assert_eq!(c.label(), "/needle");
        // Typing doesn't move the cursor; enter does.
        assert_eq!(c.row, 10);
        keys(&mut c, &mut p, "enter");
        assert_eq!(c.at(), Pos::new(2, 13));
        assert_eq!(c.label(), "COPY");
        // The match was out of view, and comes to its middle.
        assert_eq!(c.in_view(&p), Some((2, 2)));
        keys(&mut c, &mut p, "n");
        assert_eq!(c.row, 23);
        keys(&mut c, &mut p, "n");
        assert_eq!(c.row, 3);
        assert_eq!(c.label(), "COPY  Search hit the bottom, went on from the top");
        keys(&mut c, &mut p, "N");
        assert_eq!(c.row, 23);
        assert!(c.label().contains("hit the top"));
        keys(&mut c, &mut p, "2 n");
        assert_eq!(c.row, 13);
        // `?` searches up, and `n` then keeps going up.
        keys(&mut c, &mut p, "? n e e d enter");
        assert_eq!(c.row, 3);
        keys(&mut c, &mut p, "n");
        assert_eq!(c.row, 23);
        // The match at the cursor is the one drawn as selected.
        c.refresh(&p);
        let hits = c.hits().unwrap();
        assert!(hits.iter().any(|h| h.selected && h.from == 2 && h.to == 5), "{hits:?}");
        // An empty pattern searches for the last one.
        keys(&mut c, &mut p, "/ enter");
        assert_eq!(c.row, 3);
    }

    #[test]
    fn escape_leaves_the_prompt_and_keeps_copy_mode_and_the_last_search() {
        let mut p = pane_with(20, 5, "one\ntwo\none\ntwo");
        let mut c = at(&p, 0, 0);
        keys(&mut c, &mut p, "/ t w o enter");
        assert_eq!(c.row, 1);
        assert_eq!(keys(&mut c, &mut p, "/ o n escape"), Outcome::Stay);
        assert!(c.prompt.is_none());
        assert_eq!(c.label(), "COPY");
        // n still looks for the search before the abandoned one.
        keys(&mut c, &mut p, "n");
        assert_eq!(c.row, 3);
        // Backspace past the first character closes the prompt too.
        keys(&mut c, &mut p, "/ x backspace backspace");
        assert!(c.prompt.is_none());
        assert_eq!(keys(&mut c, &mut p, "/ z z enter"), Outcome::Stay);
        assert_eq!(c.label(), "COPY  No match for “zz”");
        assert_eq!(c.row, 3);
        assert_eq!(keys(&mut c, &mut p, "escape"), Outcome::Leave);
    }

    #[test]
    fn repeat_search_before_any_search_says_so() {
        let mut p = pane();
        let mut c = CopyMode::new("b", &p).unwrap();
        keys(&mut c, &mut p, "n");
        assert_eq!(c.label(), "COPY  No previous search");
    }

    /// The search runs through the scrollback, and a selection extended to
    /// a match there crosses into the screen below.
    #[test]
    fn search_and_select_across_the_scrollback_boundary() {
        let mut p = pane();
        let mut c = CopyMode::new("b", &p).unwrap();
        // Rows 0-4 are scrollback, 5-7 the screen.
        assert_eq!(p.terminal().unwrap().scrollbar().unwrap().offset, 5);
        keys(&mut c, &mut p, "0 v ? 3 enter");
        assert_eq!(c.at(), Pos::new(5, 3));
        assert_eq!(keys(&mut c, &mut p, "o y"), Outcome::Copy("3\nline 4\nline 5\nline 6\nl".into()));
    }

    #[test]
    fn the_alternate_screen_has_no_scrollback_to_move_into() {
        let mut p = pane();
        p.feed_local(b"\x1b[?1049h\x1b[Htwo words\r\nprogram");
        let mut c = CopyMode::new("b", &p).unwrap();
        assert_eq!(c.at(), Pos::new(7, 1));
        keys(&mut c, &mut p, "g");
        assert_eq!(c.row, 0);
        keys(&mut c, &mut p, "0 w");
        assert_eq!(c.at(), Pos::new(4, 0));
        keys(&mut c, &mut p, "/ l i n e enter");
        assert_eq!(c.label(), "COPY  No match for “line”");
        keys(&mut c, &mut p, "/ p r o enter");
        assert_eq!(c.at(), Pos::new(0, 1));
        assert_eq!(keys(&mut c, &mut p, "D"), Outcome::Copy("program".into()));
    }

    #[test]
    fn an_empty_terminal_takes_every_key_without_moving_off_it() {
        let t = Terminal::new(Options { cols: 8, rows: 3, max_scrollback: 100 }).unwrap();
        let mut p = Pane::for_terminal(t).unwrap();
        let mut c = CopyMode::new("b", &p).unwrap();
        for k in [
            "w",
            "b",
            "e",
            "W",
            "B",
            "E",
            "0",
            "^",
            "$",
            "{",
            "}",
            "H",
            "M",
            "L",
            "g",
            "G",
            "ctrl+y",
            "ctrl+e",
            "ctrl+u",
            "ctrl+d",
            "f x",
            ";",
            ",",
            "n",
            "/ a enter",
            "N",
            "v",
            "ctrl+v",
            "o",
            "y",
            "D",
        ] {
            assert_eq!(keys(&mut c, &mut p, k), Outcome::Stay, "{k}");
            assert!(c.row < 3 && c.col < 8, "{k} left the grid: {:?}", c.at());
        }
    }

    #[test]
    fn every_default_key_runs_an_action() {
        let keys = [
            "escape", "q", "h", "l", "k", "j", "w", "b", "e", "W", "B", "E", "0", "^", "$", "H", "M", "L", "g", "G",
            "{", "}", "v", "V", "o", "y", "enter", "D", "/", "?", "n", "N", "f", "F", "t", "T", ";", ",", "1", "2",
            "3", "4", "5", "6", "7", "8", "9",
        ];
        for key in keys {
            assert!(default_act(key, false, false).is_some(), "no action for {key}");
        }
        for key in ["u", "d", "b", "f", "y", "e", "v", "c"] {
            assert!(default_act(key, true, false).is_some(), "no action for ctrl+{key}");
        }
        assert_eq!(default_act("0", false, true), Some(Act::Count(0)));
    }
}
