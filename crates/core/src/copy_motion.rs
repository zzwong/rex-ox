//! Where copy mode's cursor lands: vi's word, line, paragraph and
//! find-character motions, and the next search match, as pure functions of
//! a terminal's grid and the cursor. Any client's copy mode can use them.
//!
//! A *row* is one row of cells. A *line* is what a program wrote between
//! two newlines: one row, or several when it soft-wrapped. Word motions
//! cross lines, find-character motions stay in one, and an empty line stops
//! `w` and `b` the way it does in vi.

use std::cell::RefCell;

use ghostty_vt::{
    Terminal,
    screen::CellWide,
    terminal::{Point, PointCoordinate},
};

/// A cell, by row from the top of the scrollback and column. Orders as text
/// reads: by row, then column.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Pos {
    pub row: u64,
    pub col: u16,
}

impl Pos {
    pub fn new(col: u16, row: u64) -> Self {
        Self { row, col }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cell {
    /// Nothing written, or a space.
    Blank,
    Char(char),
    /// The right half of a wide character, or the padding at the end of a
    /// soft-wrapped row that a wide character didn't fit. The cursor never
    /// rests on one.
    Spacer,
}

/// What the motions read of a terminal.
pub trait Grid {
    fn cols(&self) -> u16;
    /// Rows in the scrollback and the screen together.
    fn rows(&self) -> u64;
    fn cell(&self, at: Pos) -> Cell;
    /// Whether the row soft-wraps onto the next.
    fn wraps(&self, row: u64) -> bool;
}

/// A terminal's active screen, scrollback included, read a row at a time.
///
/// libghostty finds a scrollback row by walking its page list, so a row is
/// read once and kept while the motion works along it.
pub struct TerminalGrid<'t> {
    t: &'t Terminal,
    cols: u16,
    rows: u64,
    row: RefCell<Option<(u64, Vec<Cell>, bool)>>,
}

impl<'t> TerminalGrid<'t> {
    pub fn new(t: &'t Terminal) -> Option<Self> {
        let cols = t.cols().ok()?;
        let rows = t.scrollbar().ok()?.total;
        Some(Self { t, cols, rows, row: RefCell::new(None) })
    }

    fn with_row<R>(&self, row: u64, f: impl FnOnce(&[Cell], bool) -> R) -> R {
        let mut cached = self.row.borrow_mut();
        if cached.as_ref().is_none_or(|(r, _, _)| *r != row) {
            *cached = Some(self.read(row));
        }
        let (_, cells, wraps) = cached.as_ref().expect("just read");
        f(cells, *wraps)
    }

    fn read(&self, row: u64) -> (u64, Vec<Cell>, bool) {
        let Ok(y) = u32::try_from(row) else { return (row, vec![Cell::Blank; usize::from(self.cols)], false) };
        let at = |x| self.t.grid_ref(Point::Screen(PointCoordinate { x, y })).ok();
        let cells = (0..self.cols)
            .map(|x| {
                let Some(cell) = at(x).and_then(|g| g.cell().ok()) else { return Cell::Blank };
                if matches!(cell.wide(), Ok(CellWide::SpacerTail | CellWide::SpacerHead)) {
                    return Cell::Spacer;
                }
                match cell.codepoint().ok().and_then(char::from_u32) {
                    Some(c) if c != '\0' && !c.is_whitespace() => Cell::Char(c),
                    _ => Cell::Blank,
                }
            })
            .collect();
        let wraps = at(0).and_then(|g| g.row().ok()).and_then(|r| r.is_wrapped().ok()).unwrap_or(false);
        (row, cells, wraps)
    }
}

impl Grid for TerminalGrid<'_> {
    fn cols(&self) -> u16 {
        self.cols
    }

    fn rows(&self) -> u64 {
        self.rows
    }

    fn cell(&self, at: Pos) -> Cell {
        if at.row >= self.rows {
            return Cell::Blank;
        }
        self.with_row(at.row, |cells, _| cells.get(usize::from(at.col)).copied().unwrap_or(Cell::Blank))
    }

    fn wraps(&self, row: u64) -> bool {
        row + 1 < self.rows && self.with_row(row, |_, wraps| wraps)
    }
}

/// vi's classes: a word is a run of one class. Blanks are 0. A WORD is any
/// run of non-blanks, so `big` puts them all in one class.
fn class(c: Cell, big: bool) -> u8 {
    let Cell::Char(ch) = c else { return 0 };
    if big {
        return 1;
    }
    match ch as u32 {
        _ if ch.is_ascii_alphanumeric() || ch == '_' => 2,
        _ if ch.is_ascii() => 1,
        // Each script that writes without spaces is a word of its own, so
        // `w` stops where Japanese text changes script, as in Vim.
        0x3040..=0x309f => 3,
        0x30a0..=0x30ff | 0x31f0..=0x31ff => 4,
        0x3400..=0x4dbf | 0x4e00..=0x9fff | 0xf900..=0xfaff | 0x20000..=0x3134f => 5,
        0x1100..=0x11ff | 0x3130..=0x318f | 0xac00..=0xd7af => 6,
        _ if ch.is_alphanumeric() => 2,
        _ => 1,
    }
}

/// One grid cell, including wide-character spacers so a scan can budget them.
fn adjacent<G: Grid>(g: &G, p: Pos, back: bool) -> Option<Pos> {
    let last = g.cols().saturating_sub(1);
    match back {
        true if p.col > 0 => Some(Pos::new(p.col - 1, p.row)),
        true if p.row > 0 => Some(Pos::new(last, p.row - 1)),
        false if p.col < last => Some(Pos::new(p.col + 1, p.row)),
        false if p.row + 1 < g.rows() => Some(Pos::new(0, p.row + 1)),
        _ => None,
    }
}

/// The next cursor stop and whether reaching it crossed a hard line break.
fn cursor_step<G: Grid>(g: &G, mut at: Pos, back: bool) -> Option<(Pos, bool)> {
    let mut crossed = false;
    loop {
        let to = adjacent(g, at, back)?;
        crossed |= to.row != at.row && !g.wraps(to.row.min(at.row));
        if g.cell(to) != Cell::Spacer {
            return Some((to, crossed));
        }
        at = to;
    }
}

fn next<G: Grid>(g: &G, p: Pos) -> Option<(Pos, bool)> {
    cursor_step(g, p, false)
}

fn prev<G: Grid>(g: &G, p: Pos) -> Option<(Pos, bool)> {
    cursor_step(g, p, true)
}

/// The first and last rows of the line `row` is in.
pub fn line_rows<G: Grid>(g: &G, row: u64) -> (u64, u64) {
    let mut first = row.min(g.rows().saturating_sub(1));
    while first > 0 && g.wraps(first - 1) {
        first -= 1;
    }
    let mut last = first.max(row);
    while g.wraps(last) {
        last += 1;
    }
    (first, last)
}

/// The cells of `row`'s line that can hold the cursor, in order.
fn line_cells<G: Grid>(g: &G, row: u64) -> impl Iterator<Item = (Pos, Cell)> + '_ {
    let (first, last) = line_rows(g, row);
    (first..=last)
        .flat_map(move |r| (0..g.cols()).map(move |c| Pos::new(c, r)))
        .map(move |p| (p, g.cell(p)))
        .filter(|(_, c)| *c != Cell::Spacer)
}

fn line_is_empty<G: Grid>(g: &G, row: u64) -> bool {
    line_cells(g, row).all(|(_, c)| c == Cell::Blank)
}

/// Moves off a wide character's right half onto the character.
pub fn snap<G: Grid>(g: &G, mut p: Pos) -> Pos {
    while p.col > 0 && g.cell(p) == Cell::Spacer {
        p.col -= 1;
    }
    p
}

/// `h` and `l`: `n` characters along the row, a wide one counting once.
pub fn along_row<G: Grid>(g: &G, p: Pos, n: u64, right: bool) -> Pos {
    let last = g.cols().saturating_sub(1);
    let mut at = snap(g, p);
    for _ in 0..n {
        let mut to = at;
        loop {
            match (right, to.col) {
                (true, c) if c < last => to.col += 1,
                (false, c) if c > 0 => to.col -= 1,
                _ => return at,
            }
            if g.cell(to) != Cell::Spacer {
                break;
            }
        }
        at = to;
    }
    at
}

/// `w`, or `W` when `big`.
pub fn word_forward<G: Grid>(g: &G, p: Pos, big: bool) -> Pos {
    let start = class(g.cell(p), big);
    let mut at = p;
    if start != 0 {
        loop {
            let Some((n, crossed)) = next(g, at) else { return at };
            at = n;
            if crossed || class(g.cell(n), big) != start {
                if crossed && line_is_empty(g, n.row) {
                    return n;
                }
                break;
            }
        }
    }
    while class(g.cell(at), big) == 0 {
        let Some((n, crossed)) = next(g, at) else { return at };
        at = n;
        if crossed && line_is_empty(g, n.row) {
            return n;
        }
    }
    at
}

/// `b`, or `B` when `big`.
pub fn word_backward<G: Grid>(g: &G, p: Pos, big: bool) -> Pos {
    let Some((mut at, mut crossed)) = prev(g, p) else { return p };
    loop {
        if crossed && line_is_empty(g, at.row) {
            return Pos::new(0, line_rows(g, at.row).0);
        }
        if class(g.cell(at), big) != 0 {
            break;
        }
        let Some((n, c)) = prev(g, at) else { return at };
        (at, crossed) = (n, c);
    }
    let word = class(g.cell(at), big);
    while let Some((n, crossed)) = prev(g, at) {
        if crossed || class(g.cell(n), big) != word {
            break;
        }
        at = n;
    }
    at
}

/// `e`, or `E` when `big`. Unlike `w`, it passes empty lines.
pub fn word_end<G: Grid>(g: &G, p: Pos, big: bool) -> Pos {
    let Some((mut at, _)) = next(g, p) else { return p };
    while class(g.cell(at), big) == 0 {
        let Some((n, _)) = next(g, at) else { return at };
        at = n;
    }
    let word = class(g.cell(at), big);
    while let Some((n, crossed)) = next(g, at) {
        if crossed || class(g.cell(n), big) != word {
            break;
        }
        at = n;
    }
    at
}

/// `0`: the first cell of the line.
pub fn line_start<G: Grid>(g: &G, p: Pos) -> Pos {
    Pos::new(0, line_rows(g, p.row).0)
}

/// `^`: the line's first character that isn't blank.
pub fn first_non_blank<G: Grid>(g: &G, p: Pos) -> Pos {
    line_cells(g, p.row).find(|(_, c)| *c != Cell::Blank).map_or_else(|| line_start(g, p), |(at, _)| at)
}

/// `$`: the line's last character that isn't blank.
pub fn line_end<G: Grid>(g: &G, p: Pos) -> Pos {
    line_cells(g, p.row).filter(|(_, c)| *c != Cell::Blank).last().map_or_else(|| line_start(g, p), |(at, _)| at)
}

/// The line's last cell, blank or not: where a selection to the end of the
/// line ends.
pub fn line_last_cell<G: Grid>(g: &G, p: Pos) -> Pos {
    Pos::new(g.cols().saturating_sub(1), line_rows(g, p.row).1)
}

/// `}`, or `{` when `back`: the next empty line past a paragraph, or the
/// buffer's last line or first.
pub fn paragraph<G: Grid>(g: &G, p: Pos, back: bool) -> Pos {
    let (first, last) = line_rows(g, p.row);
    let mut seen_text = !line_is_empty(g, p.row);
    if back {
        let mut row = first;
        while row > 0 {
            let (start, _) = line_rows(g, row - 1);
            let empty = line_is_empty(g, start);
            if empty && seen_text {
                return Pos::new(0, start);
            }
            seen_text |= !empty;
            row = start;
        }
        Pos::new(0, 0)
    } else {
        let mut row = last + 1;
        while row < g.rows() {
            let (_, end) = line_rows(g, row);
            let empty = line_is_empty(g, row);
            if empty && seen_text {
                return Pos::new(0, row);
            }
            seen_text |= !empty;
            row = end + 1;
        }
        line_end(g, Pos::new(0, g.rows().saturating_sub(1)))
    }
}

// Both clients run motions synchronously, so a missing mate must not scan all of history.
const BRACKET_SCAN_CELLS: usize = 65_536;

/// `%` starts at the first bracket at or after the cursor on its logical line.
pub fn matching_bracket<G: Grid>(g: &G, p: Pos, count: u64) -> Pos {
    let mut budget = 1..BRACKET_SCAN_CELLS;
    let mut at = p;
    let mut bracket = g.cell(at);
    let (mate, back) = loop {
        match bracket {
            Cell::Char('(') => break (')', false),
            Cell::Char('[') => break (']', false),
            Cell::Char('{') => break ('}', false),
            Cell::Char(')') => break ('(', true),
            Cell::Char(']') => break ('[', true),
            Cell::Char('}') => break ('{', true),
            _ => {
                let Some(to) = budget.next().and_then(|_| adjacent(g, at, false)) else { return p };
                if to.row != at.row && !g.wraps(at.row) {
                    return p;
                }
                at = to;
                bracket = g.cell(at);
            }
        }
    };
    let source = at;
    let mut depth = 1;
    for _ in budget {
        let Some(to) = adjacent(g, at, back) else { break };
        at = to;
        let cell = g.cell(at);
        if cell == bracket {
            depth += 1;
        } else if cell == Cell::Char(mate) {
            depth -= 1;
            if depth == 0 {
                // Repeated jumps alternate between the same two cells.
                return if count.is_multiple_of(2) { source } else { at };
            }
        }
    }
    p
}

/// Which way `f`, `F`, `t` and `T` look, and where they stop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FindChar {
    pub back: bool,
    /// `t` and `T`: stop next to the character instead of on it.
    pub till: bool,
}

impl FindChar {
    pub fn reversed(self) -> Self {
        Self { back: !self.back, ..self }
    }
}

/// The `n`th `ch` after the cursor in its line, or before it, or `None`
/// when the line has fewer. `again` is `;` or `,` repeating a `t` or `T`:
/// a match right beside the cursor is skipped, or the cursor would stay.
pub fn find_char<G: Grid>(g: &G, p: Pos, ch: char, how: FindChar, n: u64, again: bool) -> Option<Pos> {
    let cells: Vec<Pos> = line_cells(g, p.row).map(|(at, _)| at).collect();
    let here = cells.iter().position(|at| *at == snap(g, p))?;
    let is = |i: usize| g.cell(cells[i]) == Cell::Char(ch);
    let skip = usize::from(how.till && again);
    let mut left = n.max(1);
    let found = if how.back {
        (0..here.saturating_sub(skip)).rev().find(|&i| {
            let hit = is(i);
            left -= u64::from(hit);
            hit && left == 0
        })?
    } else {
        (here + 1 + skip..cells.len()).find(|&i| {
            let hit = is(i);
            left -= u64::from(hit);
            hit && left == 0
        })?
    };
    let landed = match (how.till, how.back) {
        (false, _) => found,
        (true, false) => found - 1,
        (true, true) => found + 1,
    };
    Some(cells[landed])
}

/// The match a search moves to from the cursor, given where every match
/// starts: the first one after it, or with `back` the last one before it.
/// Past the last match the search wraps around, as vi's does, and says so.
pub fn next_match(starts: &[Pos], cursor: Pos, back: bool) -> Option<(Pos, bool)> {
    let ahead =
        if back { starts.iter().filter(|s| **s < cursor).max() } else { starts.iter().filter(|s| **s > cursor).min() };
    match ahead {
        Some(s) => Some((*s, false)),
        None if back => starts.iter().max().map(|s| (*s, true)),
        None => starts.iter().min().map(|s| (*s, true)),
    }
}

/// Lands as if taking `count` strict steps, wrapping as many times as needed.
pub(crate) fn counted_match(mut starts: Vec<Pos>, cursor: Pos, back: bool, count: u64) -> Option<(Pos, bool)> {
    if count == 1 {
        return next_match(&starts, cursor, back);
    }
    if starts.is_empty() || count == 0 {
        return None;
    }
    starts.sort_unstable_by(compare_match_positions);
    starts.dedup_by(|a, b| compare_match_positions(a, b).is_eq());
    let len = starts.len();
    // Index in travel order, with `len` meaning the first step already wraps.
    let first = if back {
        len - starts.partition_point(|s| compare_match_positions(s, &cursor).is_lt())
    } else {
        starts.partition_point(|s| compare_match_positions(s, &cursor).is_le())
    };
    let index = (first + ((count - 1) % len as u64) as usize) % len;
    Some((starts[if back { len - 1 - index } else { index }], count > (len - first) as u64))
}

fn compare_match_positions(a: &Pos, b: &Pos) -> std::cmp::Ordering {
    #[cfg(test)]
    MATCH_PROBES.with(|n| n.set(n.get() + 1));
    a.cmp(b)
}

#[cfg(test)]
thread_local! {
    pub(crate) static MATCH_PROBES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
mod tests {
    use ghostty_vt::terminal::Options;

    use super::*;

    fn term(cols: u16, rows: u16, text: &str) -> Terminal {
        let mut t = Terminal::new(Options { cols, rows, max_scrollback: 1000 }).unwrap();
        t.vt_write(text.replace('\n', "\r\n").as_bytes());
        t
    }

    fn at(col: u16, row: u64) -> Pos {
        Pos::new(col, row)
    }

    /// Where `count` repeats of a motion land, one landing per repeat.
    fn walk(t: &Terminal, from: Pos, count: usize, motion: impl Fn(&TerminalGrid, Pos) -> Pos) -> Vec<Pos> {
        let g = TerminalGrid::new(t).unwrap();
        let mut p = from;
        (0..count)
            .map(|_| {
                p = motion(&g, p);
                p
            })
            .collect()
    }

    #[test]
    fn w_stops_at_each_word_and_punctuation_run_and_at_an_empty_line() {
        let t = term(20, 6, "foo.bar  baz\n\nqux");
        let got = walk(&t, at(0, 0), 5, |g, p| word_forward(g, p, false));
        assert_eq!(got, [at(3, 0), at(4, 0), at(9, 0), at(0, 1), at(0, 2)]);
        // A WORD runs to the next blank.
        let got = walk(&t, at(0, 0), 2, |g, p| word_forward(g, p, true));
        assert_eq!(got, [at(9, 0), at(0, 1)]);
    }

    #[test]
    fn b_and_e_mirror_w() {
        let t = term(20, 6, "foo.bar  baz\n\nqux");
        let got = walk(&t, at(1, 2), 5, |g, p| word_backward(g, p, false));
        assert_eq!(got, [at(0, 2), at(0, 1), at(9, 0), at(4, 0), at(3, 0)]);
        let got = walk(&t, at(0, 0), 4, |g, p| word_end(g, p, false));
        // `e` passes the empty line.
        assert_eq!(got, [at(2, 0), at(3, 0), at(6, 0), at(11, 0)]);
        assert_eq!(walk(&t, at(11, 0), 1, |g, p| word_end(g, p, false)), [at(2, 2)]);
        assert_eq!(walk(&t, at(0, 0), 1, |g, p| word_end(g, p, true)), [at(6, 0)]);
        assert_eq!(walk(&t, at(11, 0), 1, |g, p| word_backward(g, p, true)), [at(9, 0)]);
    }

    /// A wide character takes two cells; the motions land on its first
    /// and never on its right half.
    #[test]
    fn wide_characters_are_one_stop_and_each_script_is_a_word() {
        // ab 漢字かな end: 漢 at 3-4, 字 at 5-6, か at 7-8, な at 9-10.
        let t = term(20, 4, "ab 漢字かな end");
        let g = TerminalGrid::new(&t).unwrap();
        assert_eq!(g.cell(at(3, 0)), Cell::Char('漢'));
        assert_eq!(g.cell(at(4, 0)), Cell::Spacer);
        let got = walk(&t, at(0, 0), 3, |g, p| word_forward(g, p, false));
        assert_eq!(got, [at(3, 0), at(7, 0), at(12, 0)]);
        assert_eq!(walk(&t, at(12, 0), 2, |g, p| word_backward(g, p, false)), [at(7, 0), at(3, 0)]);
        assert_eq!(walk(&t, at(3, 0), 1, |g, p| word_end(g, p, false)), [at(5, 0)]);
        assert_eq!(walk(&t, at(0, 0), 2, |g, p| word_forward(g, p, true)), [at(3, 0), at(12, 0)]);
        // h and l step over the right halves; j onto one moves left.
        assert_eq!(along_row(&g, at(3, 0), 2, true), at(7, 0));
        assert_eq!(along_row(&g, at(7, 0), 1, false), at(5, 0));
        assert_eq!(snap(&g, at(6, 0)), at(5, 0));
        // f finds a wide character, t stops on the cell before it.
        let f = FindChar { back: false, till: false };
        assert_eq!(find_char(&g, at(0, 0), 'か', f, 1, false), Some(at(7, 0)));
        assert_eq!(find_char(&g, at(0, 0), 'か', FindChar { till: true, ..f }, 1, false), Some(at(5, 0)));
        assert_eq!(find_char(&g, at(12, 0), '字', FindChar { back: true, till: true }, 1, false), Some(at(7, 0)));
    }

    /// A line longer than the screen is wide wraps onto several rows, which
    /// stay one line to the line motions and to words.
    #[test]
    fn a_wrapped_line_is_one_line() {
        let t = term(10, 6, "one two three four five\nnext");
        let g = TerminalGrid::new(&t).unwrap();
        assert!(g.wraps(0) && g.wraps(1) && !g.wraps(2));
        assert_eq!(line_rows(&g, 1), (0, 2));
        assert_eq!(line_start(&g, at(4, 2)), at(0, 0));
        assert_eq!(line_end(&g, at(0, 0)), at(2, 2));
        assert_eq!(line_last_cell(&g, at(0, 1)), at(9, 2));
        assert_eq!(first_non_blank(&g, at(5, 2)), at(0, 0));
        // "three" runs over the end of row 0: one word, not two.
        let got = walk(&t, at(0, 0), 4, |g, p| word_forward(g, p, false));
        assert_eq!(got, [at(4, 0), at(8, 0), at(4, 1), at(9, 1)]);
        assert_eq!(walk(&t, at(4, 1), 1, |g, p| word_backward(g, p, false)), [at(8, 0)]);
        assert_eq!(walk(&t, at(8, 0), 1, |g, p| word_end(g, p, false)), [at(2, 1)]);
        // f finds across the wrap but not past the line's end.
        let f = FindChar { back: false, till: false };
        assert_eq!(find_char(&g, at(0, 0), 'v', f, 1, false), Some(at(1, 2)));
        assert_eq!(find_char(&g, at(0, 0), 'x', f, 1, false), None);
        assert_eq!(find_char(&g, at(0, 0), 'e', f, 3, false), Some(at(2, 1)));
    }

    #[test]
    fn bracket_scan_shares_one_cell_budget_across_both_legs_and_all_repeats() {
        struct History {
            pair: Option<(u64, u64)>,
            reads: std::cell::Cell<usize>,
        }
        impl Grid for History {
            fn cols(&self) -> u16 {
                16
            }
            fn rows(&self) -> u64 {
                100_000
            }
            fn cell(&self, at: Pos) -> Cell {
                self.reads.set(self.reads.get() + 1);
                let offset = at.row * u64::from(self.cols()) + u64::from(at.col);
                match self.pair {
                    Some((open, _)) if open == offset => Cell::Char('('),
                    Some((_, close)) if close == offset => Cell::Char(')'),
                    _ if offset % 2 == 1 => Cell::Spacer,
                    _ => Cell::Char('界'),
                }
            }
            fn wraps(&self, _: u64) -> bool {
                true
            }
        }

        let limit = BRACKET_SCAN_CELLS as u64;
        let pos = |offset: u64| at((offset % 16) as u16, offset / 16);
        for (pair, start, expected) in [
            (None, 0, 0),
            (Some((10, limit - 1)), 0, limit - 1),
            (Some((10, limit)), 0, 0),
            (Some((0, limit - 1)), limit - 1, 0),
            (Some((0, limit)), limit, limit),
        ] {
            let g = History { pair, reads: std::cell::Cell::new(0) };
            assert_eq!(matching_bracket(&g, pos(start), 9999), pos(expected));
            assert_eq!(g.reads.get(), BRACKET_SCAN_CELLS);
        }
    }

    #[test]
    fn paragraphs_end_at_empty_lines() {
        let t = term(12, 12, "a\nb\n\nc\nd\n\n\ne");
        let got = walk(&t, at(0, 0), 3, |g, p| paragraph(g, p, false));
        // The last paragraph runs into the screen's own empty rows.
        assert_eq!(got, [at(0, 2), at(0, 5), at(0, 8)]);
        let got = walk(&t, at(0, 7), 3, |g, p| paragraph(g, p, true));
        assert_eq!(got, [at(0, 6), at(0, 2), at(0, 0)]);
    }

    #[test]
    fn find_counts_repeats_and_reverses() {
        let t = term(30, 3, "a,b,c,d");
        let g = TerminalGrid::new(&t).unwrap();
        let f = FindChar { back: false, till: false };
        let t_ = FindChar { till: true, ..f };
        assert_eq!(find_char(&g, at(0, 0), ',', f, 2, false), Some(at(3, 0)));
        assert_eq!(find_char(&g, at(0, 0), ',', f, 4, false), None);
        // `;` after `t,` moves on to before the next comma instead of staying.
        assert_eq!(find_char(&g, at(0, 0), ',', t_, 1, false), Some(at(0, 0)));
        assert_eq!(find_char(&g, at(0, 0), ',', t_, 1, true), Some(at(2, 0)));
        assert_eq!(find_char(&g, at(6, 0), ',', f.reversed(), 1, false), Some(at(5, 0)));
        assert_eq!(find_char(&g, at(6, 0), ',', t_.reversed(), 1, true), Some(at(4, 0)));
    }

    #[test]
    fn an_empty_grid_keeps_the_cursor_where_it_is() {
        let t = term(8, 3, "");
        let g = TerminalGrid::new(&t).unwrap();
        let p = at(0, 0);
        for big in [false, true] {
            assert_eq!(word_backward(&g, p, big), p);
        }
        // Every row is an empty line, so `w` steps a row.
        assert_eq!(word_forward(&g, p, false), at(0, 1));
        assert_eq!(word_end(&g, p, false), at(7, 2));
        assert_eq!(line_end(&g, p), p);
        assert_eq!(first_non_blank(&g, p), p);
        assert_eq!(paragraph(&g, p, true), p);
        assert_eq!(find_char(&g, p, 'x', FindChar { back: false, till: false }, 1, false), None);
        assert_eq!(along_row(&g, p, 3, false), p);
    }

    #[test]
    fn search_moves_to_the_nearest_match_and_wraps() {
        let starts = [at(4, 9), at(0, 2), at(7, 5)];
        assert_eq!(next_match(&starts, at(0, 5), false), Some((at(7, 5), false)));
        assert_eq!(next_match(&starts, at(7, 5), false), Some((at(4, 9), false)));
        assert_eq!(next_match(&starts, at(4, 9), false), Some((at(0, 2), true)));
        assert_eq!(next_match(&starts, at(0, 5), true), Some((at(0, 2), false)));
        assert_eq!(next_match(&starts, at(0, 2), true), Some((at(4, 9), true)));
        // One match: the search wraps around onto it.
        assert_eq!(next_match(&[at(3, 3)], at(3, 3), false), Some((at(3, 3), true)));
        assert_eq!(next_match(&[], at(0, 0), false), None);
    }

    #[test]
    fn counted_search_matches_repeated_strict_steps() {
        fn repeated(starts: &[Pos], mut cursor: Pos, back: bool, count: u64) -> Option<(Pos, bool)> {
            let mut wrapped = false;
            for _ in 0..count {
                let (to, crossed) = next_match(starts, cursor, back)?;
                cursor = to;
                wrapped |= crossed;
            }
            Some((cursor, wrapped))
        }

        let mut seed = 830_u64;
        let mut pick = |max| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            (seed >> 32) % max
        };
        for _ in 0..128 {
            let starts: Vec<_> = (0..pick(16)).map(|_| at(2 * pick(6) as u16, pick(4))).collect();
            // Odd columns are between starts; an existing start tests strictness. The
            // singleton and empty cases also exercise the first-step wrap and no-match paths.
            let cursors = [starts.first().copied().unwrap_or(at(0, 0)), at(2 * pick(6) as u16 + 1, pick(4))];
            let distinct = starts.iter().collect::<std::collections::BTreeSet<_>>().len().max(1) as u64;
            for cursor in cursors {
                for back in [false, true] {
                    for count in [1, 2, distinct, distinct + 1, distinct * 3, 9999] {
                        assert_eq!(
                            counted_match(starts.clone(), cursor, back, count),
                            repeated(&starts, cursor, back, count),
                            "starts={starts:?} cursor={cursor:?} back={back} count={count}"
                        );
                    }
                }
            }
        }
        assert_eq!(counted_match(vec![at(1, 2); 2], at(0, 0), false, 9999), Some((at(1, 2), true)));
        assert_eq!(counted_match(Vec::new(), at(0, 0), true, 9999), None);
    }
}
