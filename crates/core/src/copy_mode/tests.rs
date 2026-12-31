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
fn percent_matches_nested_brackets_in_both_directions() {
    let mut p = pane_with(20, 3, "call(a(b), [c])");
    let mut c = at(&p, 0, 0);
    for expected in [14, 4, 14] {
        assert_eq!(keys(&mut c, &mut p, "%"), Outcome::Stay);
        assert_eq!(c.at(), Pos::new(expected, 0));
    }
    keys(&mut c, &mut p, "0 2 %");
    assert_eq!(c.at(), Pos::new(4, 0));
    keys(&mut c, &mut p, "l %");
    assert_eq!(c.at(), Pos::new(8, 0));
    keys(&mut c, &mut p, "%");
    assert_eq!(c.at(), Pos::new(6, 0));
}

#[test]
fn percent_finds_across_a_soft_wrap_and_selects_across_wide_cells() {
    let mut p = pane_with(6, 4, "abcde界[ab界[c]d]");
    let mut c = at(&p, 1, 0);
    keys(&mut c, &mut p, "%");
    assert_eq!(c.at(), Pos::new(0, 3));
    assert_eq!(keys(&mut c, &mut p, "v % y"), Outcome::Copy("[ab界[c]d]".into()));
    assert_eq!(c.at(), Pos::new(2, 1));
}

#[test]
fn percent_brings_the_mate_into_view_and_extends_the_selection_into_history() {
    let mut p = pane_with(12, 2, "prefix {\n  {x}\n\n} end");
    let mut c = CopyMode::enter("b", &mut p).unwrap();
    keys(&mut c, &mut p, "0 v %");
    assert_eq!(c.in_view(&p), Some((7, 0)));
    assert_eq!(c.anchor, Some((0, 3)));
    assert_eq!(p.selection_text().as_deref(), Some("{\n  {x}\n\n}"));
    keys(&mut c, &mut p, "%");
    assert_eq!(c.in_view(&p), Some((0, 1)));
    assert_eq!(c.anchor, Some((0, 3)));
}

#[test]
fn percent_without_a_pair_keeps_the_cursor_and_selection() {
    for text in ["abc\n(x)", "abc ] [x]", "abc ( [x]", "abc <x>"] {
        let mut p = pane_with(12, 3, text);
        let mut c = at(&p, 0, 0);
        keys(&mut c, &mut p, "v l %");
        assert_eq!(c.at(), Pos::new(1, 0), "{text}");
        assert_eq!(c.anchor, Some((0, 0)));
        assert_eq!(p.selection_text().as_deref(), Some("ab"));
    }
}

#[test]
fn percent_is_still_text_for_character_find_and_search() {
    let mut p = pane_with(12, 3, "a%(x)%");
    let mut c = at(&p, 0, 0);
    keys(&mut c, &mut p, "f %");
    assert_eq!(c.at(), Pos::new(1, 0));
    keys(&mut c, &mut p, "/ %");
    assert_eq!(c.label(), "/%");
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
fn reopened_copy_entry_tracks_its_row_after_the_history_origin_is_evicted() {
    let mut t = Terminal::new(Options { cols: 12, rows: 3, max_scrollback: 1 }).unwrap();
    for i in 0..=9000 {
        t.vt_write(format!("line {i}\r\n").as_bytes());
    }
    let snapshot = ghostty_vt::snapshot::encode(&t).unwrap();
    let mut old = Pane::for_terminal(t).unwrap();
    old.scroll(-1000);
    let before = extent(old.terminal().unwrap()).unwrap().view_top;
    let mut copy = CopyMode::enter("b", &mut old).unwrap();
    old.scroll_to_bottom();
    copy.prepare_reopen(&old);
    drop(old);

    let mut next = Pane::new(7).unwrap();
    let mut chunk = snapshot.to_vec();
    for i in 9001..11600 {
        chunk.extend_from_slice(format!("line {i}\r\n").as_bytes());
    }
    next.feed_with_snapshot(&chunk, |pane| copy.rebind_entry(pane));
    assert!(next.ready());
    copy.restore(&mut next);
    assert!(extent(next.terminal().unwrap()).unwrap().view_top < before);
    assert_eq!(next.scrolled().unwrap().0, 1000 + 2599);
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
        "%",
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
        "escape", "q", "h", "l", "k", "j", "w", "b", "e", "W", "B", "E", "0", "^", "$", "H", "M", "L", "g", "G", "{",
        "}", "v", "V", "o", "y", "enter", "D", "/", "?", "n", "N", "f", "F", "t", "T", ";", ",", "1", "2", "3", "4",
        "5", "6", "7", "8", "9", "%",
    ];
    for key in keys {
        assert!(default_act(key, false, false).is_some(), "no action for {key}");
    }
    for key in ["u", "d", "b", "f", "y", "e", "v", "c"] {
        assert!(default_act(key, true, false).is_some(), "no action for ctrl+{key}");
    }
    assert_eq!(default_act("0", false, true), Some(Act::Count(0)));
}
