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
    a.pane.feed(
        b"\x1b_rex1;0;{\"type\":\"resize\",\"cols\":12,\"rows\":3,\"cell_width_px\":10,\"cell_height_px\":10}\x1b\\",
    );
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
    t.pane.feed(
        b"\x1b_rex1;0;{\"type\":\"resize\",\"cols\":12,\"rows\":3,\"cell_width_px\":10,\"cell_height_px\":10}\x1b\\",
    );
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
    let t =
        term("\x1b[1;31me\u{301}x\x1b[0;48;2;1;2;3m\x1b[2X\x1b[2C\x1b[48;2;4;5;6m\x1b[2X\x1b[2C\x1b[0mz".as_bytes());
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
