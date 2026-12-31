use super::*;
use ghostty_vt::terminal::Options;

mod property;
mod scrollback;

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
    let m =
        serde_json::json!({"type": "theme", "foreground": "#e9e1d3", "background": "15130f", "palette": ["1=ff0000"]});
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
    let resize =
        b"\x1b_rex1;7;{\"type\":\"resize\",\"cols\":10,\"rows\":3,\"cell_width_px\":10,\"cell_height_px\":20}\x1b\\";
    p.feed(&resize[..40]);
    assert_eq!(p.resize_serial(), 0);
    p.feed(&resize[40..]);
    assert_eq!(p.resize_serial(), 1);
    p.feed(resize);
    assert_eq!(p.resize_serial(), 2);
    p.feed(b"\x1b_rex1;7;{\"type\":\"resize\",\"cols\":12,\"rows\":4,\"cell_width_px\":9,\"cell_height_px\":18}\x1b\\");
    assert_eq!(p.resize_serial(), 3);
    let t = p.terminal().unwrap();
    assert_eq!((t.cols().unwrap(), t.rows().unwrap(), t.width_px().unwrap(), t.height_px().unwrap()), (12, 4, 108, 72));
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

    let m = serde_json::json!({"type": "resize", "cols": max, "rows": 2, "cell_width_px": 65_535, "cell_height_px": 1});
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
    let m =
        serde_json::json!({"type": "resize", "cols": cols, "rows": rows, "cell_width_px": 10, "cell_height_px": 20});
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

const PROBE_SIZES: [((u16, u16), (u16, u16)); 5] =
    [((90, 30), (155, 40)), ((155, 40), (60, 50)), ((80, 24), (81, 24)), ((120, 40), (119, 12)), ((90, 30), (100, 80))];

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
    for (limit, max_scrollback) in [("Ghostty's default", Options::default().max_scrollback), ("unlimited", usize::MAX)]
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
