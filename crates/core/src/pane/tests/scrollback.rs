use super::*;

fn replacement(previous: &Pane) -> Pane {
    Pane::reopen(42, previous.scroll_anchor()).unwrap()
}

#[test]
fn scrollback_restores_before_live_bytes_in_the_last_snapshot_chunk() {
    let mut local = pane();
    local.scroll(-3);
    let mut server = pane();
    server.feed_local(b"\r\nline 8\r\nline 9");
    let mut bytes = snapshot::encode(server.terminal().unwrap()).unwrap().to_vec();
    let split = bytes.len() - 1;
    bytes.extend_from_slice(b"\r\nline 10");
    let mut next = replacement(&local);
    next.feed(&bytes[..split]);
    assert!(!next.ready());
    let mut interrupted = replacement(&next);
    next.feed(&bytes[split..]);
    interrupted.feed(&bytes);
    for mut p in [next, interrupted] {
        assert_eq!(p.scrolled(), Some((6, 8)));
        p.scroll_to_bottom();
        assert!(p.select_all());
        assert!(p.selection_text().unwrap().ends_with("line 10"));
    }
}

#[test]
fn scrollback_distinguishes_the_oldest_row_from_following_live_output() {
    let mut local = pane();
    let mut server = pane();
    server.feed_local(b"\r\nline 8");
    let bytes = snapshot::encode(server.terminal().unwrap()).unwrap();
    let mut live = replacement(&local);
    local.scroll_to_top();
    let mut oldest = replacement(&local);
    for p in [&mut live, &mut oldest] {
        p.feed(&bytes);
        p.feed(b"\r\nline 9");
    }
    assert_eq!(live.scrolled(), None);
    assert_eq!(oldest.scrolled(), Some((7, 7)));
}

#[test]
fn scrollback_does_not_apply_to_unrelated_history_or_a_later_stream() {
    let mut local = pane();
    local.scroll(-3);
    let old = snapshot::encode(pane().terminal().unwrap()).unwrap().to_vec();
    let mut next = replacement(&local);
    let mut other = Terminal::new(Options { cols: 10, rows: 3, max_scrollback: 1 << 20 }).unwrap();
    other.vt_write(b"line 0\r\nline 1\r\nchanged\r\nline 3\r\nline 4\r\nline 5\r\nline 6\r\nline 7");
    next.feed(&snapshot::encode(&other).unwrap());
    assert!(next.ready());
    assert_eq!(next.scrolled(), None);
    let mut later = replacement(&next);
    later.feed(&old);
    assert_eq!(later.scrolled(), None);

    let mut rejected = replacement(&local);
    rejected.feed(b"not a snapshot");
    assert!(rejected.error.is_some());
    assert!(!rejected.ready());
    assert!(rejected.scroll_anchor().is_none());
}

#[test]
fn scrollback_rejects_a_repeated_row_at_the_same_offset_after_eviction() {
    let output = |first: &str| {
        let options = Options { cols: 20, rows: 3, max_scrollback: 1 << 20 };
        let mut t = Terminal::new(options).unwrap();
        t.vt_write(first.as_bytes());
        t.vt_write(b"\r\nrepeated".repeat(20).as_slice());
        Pane::for_terminal(t).unwrap()
    };
    let mut local = output("origin");
    local.scroll(-6);
    let server = output("repeated");
    assert_eq!(history(local.terminal().unwrap()), history(server.terminal().unwrap()));
    let mut next = replacement(&local);
    next.feed(&snapshot::encode(server.terminal().unwrap()).unwrap());
    assert!(next.ready());
    assert_eq!(next.scrolled(), None);
}

#[test]
fn eviction_can_move_the_only_distinct_row_between_matching_windows() {
    let output = |start| {
        let mut t = Terminal::new(Options { cols: 20, rows: 3, max_scrollback: 1 << 20 }).unwrap();
        for i in start..start + 32 {
            t.vt_write(if i == 12 { b"unique\r\n" } else { b"repeat\r\n" });
        }
        Pane::for_terminal(t).unwrap()
    };
    let mut local = output(0);
    local.scroll(-6);
    let mut same = replacement(&local);
    same.feed(&snapshot::encode(local.terminal().unwrap()).unwrap());
    assert_eq!(same.scrolled(), local.scrolled());

    let shifted = output(1);
    assert_eq!(history(local.terminal().unwrap()), history(shifted.terminal().unwrap()));
    let mut next = replacement(&local);
    next.feed(&snapshot::encode(shifted.terminal().unwrap()).unwrap());
    assert!(next.ready());
    assert_eq!(next.scrolled(), None);
}

#[test]
fn large_sparse_history_falls_back_to_live_instead_of_sampling() {
    let mut t = Terminal::new(Options { cols: 1024, rows: 3, max_scrollback: 32 << 20 }).unwrap();
    t.vt_write(&b"row\r\n".repeat(1030));
    assert!(history(&t) > 1024);
    let mut local = Pane::for_terminal(t).unwrap();
    local.scroll(-6);
    assert!(local.scrolled().is_some());
    assert!(local.scroll_anchor().is_none());
}

#[test]
fn dense_history_does_not_accept_a_truncated_fingerprint() {
    let mut t = Terminal::new(Options { cols: 512, rows: 3, max_scrollback: 32 << 20 }).unwrap();
    let row = format!("{}\r\n", "─".repeat(500));
    t.vt_write(row.repeat(800).as_bytes());
    assert_eq!(history(&t), 798);
    let mut local = Pane::for_terminal(t).unwrap();
    local.scroll(-6);
    assert!(local.scroll_anchor().is_none());
}

#[test]
fn scrollback_does_not_cross_a_clear_reflow_or_alternate_screen() {
    let mut local = pane();
    local.scroll_to_top();
    let mut cleared = pane();
    cleared.feed_local(b"\x1b[3J");
    let mut wider = pane();
    wider.term.as_mut().unwrap().resize(12, 3, 8, 16).unwrap();
    let mut alternate = pane();
    alternate.feed_local(b"\x1b[?1049h");
    for server in [cleared, wider, alternate] {
        let mut next = replacement(&local);
        next.feed(&snapshot::encode(server.terminal().unwrap()).unwrap());
        assert!(next.ready());
        assert_eq!(next.scrolled(), None);
        assert!(next.scroll_anchor().is_none());
    }
}
