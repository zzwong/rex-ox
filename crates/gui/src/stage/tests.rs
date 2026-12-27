//! Stage integration and paint-policy tests, with fixtures shared by the geometry and pointer tests.

use std::time::Instant;

use gpui_kit::{Bounds, font, point, px, size};

use super::{
    GridView, Metrics, Paper, accesskit,
    geometry::{PaddingPaper, padding_regions},
    program_header_bg,
};
use crate::{
    settings::PanePaddingColor,
    term::{Frame, RowPaint, Term, ViewStamp},
};

#[test]
fn pane_host_accessibility_keeps_full_titles_and_unavailable_descriptions() {
    use crate::workspace::tests::{
        focused_pane_view, install_test_terminal_peer, show_test_snapshot, with_test_workspace,
    };
    use serde_json::json;

    with_test_workspace(
        module_path!(),
        "pane_host_accessibility_keeps_full_titles_and_unavailable_descriptions",
        |owner, app| {
            owner
                .update(app, |ws, _, _| {
                    let (_rt, _peer) = install_test_terminal_peer(ws);
                    let mut view = focused_pane_view(rex_core::session::SHELL_FLAVOR);
                    let row = &mut view["windows"][0]["layers"][0]["blocks"][0];
                    row["label"] = json!("The full title of the remote pane");
                    row["host"] = json!("host:fixture");
                    row["availability"] =
                        json!({"state":"unavailable","reason":"plugin_crashed","message":"Lab paused"});
                    show_test_snapshot(ws, view);
                    let bounds = Bounds::new(point(px(30.), px(100.)), size(px(208.), px(220.)));
                    ws.surface.painted = vec![("b1".to_owned(), bounds)];
                    for interactive in [true, false] {
                        let panes = ws.pane_nodes(bounds, 1.0, interactive);
                        assert_eq!(panes.len(), 1);
                        let node = &panes[0].1;
                        assert_eq!(node.role(), accesskit::Role::Group);
                        assert_eq!(node.label(), Some("The full title of the remote pane · Another host"));
                        assert!(node.description().is_some_and(|s| s.contains("Lab paused")));
                    }
                })
                .unwrap();
        },
    );
}

#[test]
fn output_scrolling_live_rows_invalidates_aligned_link_coordinates() {
    let mut term = mouse_term(b"first\r\nsecond\r\nthird");
    let view = painted_view(&mut term);
    let at = point(px(19.0), px(10.0));
    assert!(view.link_hit_cell(&term, at).is_some());
    term.pane.feed_local(b"\r\nfourth");
    term.after_output();
    assert!(view.link_hit_cell(&term, at).is_none());
    assert!(view.hit_cell(&term, at).is_some());
}

#[test]
fn an_alternate_screen_scroll_invalidates_aligned_links_at_the_same_offset() {
    let mut term = mouse_term(b"\x1b[?1049hfirst\r\nsecond\r\nthird");
    let view = painted_view(&mut term);
    let at = point(px(19.0), px(10.0));
    assert!(view.link_hit_cell(&term, at).is_some());
    let top = term.view_stamp().unwrap().top;
    term.pane.feed_local(b"\rother third row");
    term.after_output();
    assert!(view.link_hit_cell(&term, at).is_some());
    term.pane.feed_local(b"\r\nfourth");
    term.after_output();
    assert_eq!(term.view_stamp().unwrap().top, top);
    assert!(view.link_hit_cell(&term, at).is_none());
}

#[test]
fn alternate_screen_scroll_of_identical_labels_cannot_swap_osc8_targets() {
    let mut term = mouse_term(
        concat!(
            "\x1b[?1049h",
            "\x1b]8;;https://example.invalid/first\x1b\\link\x1b]8;;\x1b\\\r\n",
            "\x1b]8;;https://example.invalid/second\x1b\\link\x1b]8;;\x1b\\\r\nthird",
        )
        .as_bytes(),
    );
    let view = painted_view(&mut term);
    let at = point(px(19.0), px(10.0));
    assert!(view.link_hit_cell(&term, at).is_some());
    term.pane.feed_local(b"\r\nfourth");
    term.after_output();
    assert!(view.link_hit_cell(&term, at).is_none());
}

#[test]
fn replacing_an_alternate_wrap_spacer_with_a_blank_can_change_the_plain_link() {
    use ghostty_vt::{
        screen::CellWide,
        terminal::{Point, PointCoordinate},
    };
    let grid = |t: &Term| {
        let term = t.pane.terminal().unwrap();
        let cell = term.grid_ref(Point::Viewport(PointCoordinate { x: 19, y: 0 })).unwrap();
        (cell.cell().unwrap().wide().unwrap(), cell.row().unwrap().is_wrapped().unwrap())
    };
    let mut term = mouse_term("\x1b[?1049hhttps://example.inv界/next".as_bytes());
    let view = painted_view(&mut term);
    let at = point(px(19.0), px(10.0));
    assert_eq!(grid(&term), (CellWide::SpacerHead, true));
    assert!(view.link_hit_cell(&term, at).is_some());
    term.pane.feed_local(b"\x1b[1;20H\x1b[@");
    term.after_output();
    assert_eq!(grid(&term), (CellWide::Narrow, true));
    assert!(view.link_hit_cell(&term, at).is_none());
}

pub(super) fn mouse_term(output: &[u8]) -> Term {
    Term::new(mouse_pane(output))
}

pub(super) fn mouse_pane(output: &[u8]) -> rex_core::pane::Pane {
    let mut tty =
        ghostty_vt::Terminal::new(ghostty_vt::terminal::Options { cols: 20, rows: 3, max_scrollback: 128 << 10 })
            .unwrap();
    tty.resize(20, 3, 8, 20).unwrap();
    tty.vt_write(output);
    rex_core::pane::Pane::for_terminal(tty).unwrap()
}

pub(super) fn painted_view(term: &mut Term) -> GridView {
    term.refresh();
    let stamp = term.validated_fraction_stamp();
    GridView {
        origin: point(px(0.0), px(0.0)),
        clip: box_at(0.0, 0.0, 160.0, 60.0),
        cell_w: px(8.0),
        line_h: px(20.0),
        painted_cell_px: (8, 20),
        fraction: stamp.map_or(0.0, ViewStamp::fraction),
        stamp,
        link_view: term.frame_link_view(),
        projected: false,
    }
}

#[test]
fn a_local_scroll_invalidates_link_activation_but_not_aligned_selection() {
    let mut term = mouse_term(b"one\r\ntwo\r\nthree\r\nfour");
    let view = painted_view(&mut term);
    let at = point(px(19.0), px(10.0));
    assert!(view.link_hit_cell(&term, at).is_some());
    term.pane.scroll(-1);
    assert_eq!(view.link_view, term.frame_link_view());
    assert!(view.link_hit_cell(&term, at).is_none());
    assert!(view.hit_cell(&term, at).is_some());
    let history = painted_view(&mut term);
    assert!(history.link_hit_cell(&term, at).is_some());
    term.pane.scroll_to_bottom();
    assert!(history.link_hit_cell(&term, at).is_none());
}

pub(super) fn preview_view() -> serde_json::Value {
    crate::workspace::tests::focused_pane_view("com.superlogical.terminal.shell")
}

pub(super) fn preview_workspace(ws: &mut crate::workspace::Workspace, output: &[u8]) -> Metrics {
    preview_workspace_with_view(ws, output, preview_view())
}

/// Prime the painted-pane fixture without starting followers or ownership RPCs on its test peer.
pub(super) fn preview_workspace_with_view(
    ws: &mut crate::workspace::Workspace,
    output: &[u8],
    view: serde_json::Value,
) -> Metrics {
    crate::workspace::tests::show_test_snapshot(ws, view);
    crate::workspace::tests::install_test_mirror(ws, "b1", mouse_pane(output));
    ws.terminals.present("b1").unwrap().refresh();
    let m = test_metrics(8.0, 20.0);
    ws.surface.metrics = Some(m.clone());
    m
}

const STAGE_CLIP: (f32, f32, f32, f32) = (0.0, 0.0, 2000.0, 2000.0);

/// Draws `b1` at one size and then a narrower one, as a divider drag
/// does, and returns the second frame's view.
pub(super) fn drag_narrower(ws: &mut crate::workspace::Workspace, m: &Metrics, now: Instant) -> GridView {
    let clip = box_at(STAGE_CLIP.0, STAGE_CLIP.1, STAGE_CLIP.2, STAGE_CLIP.3);
    for width in [220.0, 150.0] {
        ws.surface.painted = vec![("b1".into(), box_at(0.0, 0.0, width, 140.0))];
        ws.update_painted_grids(m, clip, 1.0, now);
    }
    ws.surface.painted_grids["b1"]
}

pub(super) fn box_at(x: f32, y: f32, w: f32, h: f32) -> Bounds<gpui_kit::Pixels> {
    Bounds::new(point(px(x), px(y)), size(px(w), px(h)))
}

pub(super) fn edge_row(bgs: &[(u16, u16, u32)]) -> RowPaint {
    RowPaint { bgs: bgs.to_vec(), ..RowPaint::default() }
}

#[test]
fn program_header_uses_only_effective_uniform_top_paper() {
    use PanePaddingColor::{Always, Automatic, Off};
    let mut f = Frame { cols: 3, bg: 1, rows: vec![edge_row(&[(0, 3, 2)])], ..Frame::default() };
    assert_eq!(program_header_bg(Some(&f), Automatic, true), None);
    assert_eq!(program_header_bg(Some(&f), Always, true), Some(Paper::Cell(2)));
    f.alternate_screen = true;
    assert_eq!(program_header_bg(Some(&f), Automatic, true), Some(Paper::Cell(2)));
    assert_eq!(program_header_bg(Some(&f), Off, true), None);
    assert_eq!(program_header_bg(Some(&f), Always, false), None);
    f.rows[0] = edge_row(&[(0, 1, 2), (1, 2, 3)]);
    assert_eq!(program_header_bg(Some(&f), Automatic, true), Some(Paper::Surface(1)));
    assert_eq!(program_header_bg(None, Always, true), None);
    let empty = Frame::default();
    assert_eq!(program_header_bg(Some(&empty), Always, true), None);
    let pane = box_at(0.0, 0.0, 25.0, 25.0);
    let cell = size(px(10.0), px(12.0));
    for frame in [None, Some(&empty)] {
        assert_eq!(
            padding_regions(
                pane,
                pane,
                (pane.origin, cell, 0.0),
                frame,
                PanePaddingColor::Always,
                42,
                Paper::Surface(42)
            ),
            PaddingPaper::Solid(Paper::Surface(42))
        );
    }
}

pub(super) fn test_metrics(cell_w: f32, line_h: f32) -> Metrics {
    Metrics {
        font: font("JetBrains Mono"),
        family: "JetBrains Mono".into(),
        size: px(14.0),
        cell_w: px(cell_w),
        line_h: px(line_h),
        fallbacks: Vec::new(),
        line_height_pct: 0,
        char_spacing_pct: 0,
        char_spacing_px: 0,
        char_spacing_unit: crate::settings::CharacterSpacingUnit::Percent,
        base: crate::typeset::Base { weight: 400, bold: false, italic: false },
        ligatures: false,
        synthesize: false,
        smoothing: true,
        bold_italic: crate::settings::RenderBoldItalic::Both,
        bold_weight: None,
        pad_x: 10.0,
        pad_y: 8.0,
        selection_radius: 3.0,
    }
}

#[::core::prelude::v1::test]
fn blink_deadlines_follow_the_painted_cursor() {
    use crate::workspace::tests::{
        feed_test_terminal, replace_test_terminal_stream, show_test_snapshot, test_terminal_snapshot,
        with_test_clipboard_workspace,
    };
    use gpui_kit::AppContext;

    with_test_clipboard_workspace(module_path!(), "blink_deadlines_follow_the_painted_cursor", |workspace, app| {
        app.run_until_parked();
        app.update(|cx| {
            cx.update_window(workspace.into(), |_, window, cx| {
                window.resize(size(px(960.), px(600.)));
                window.bounds_changed(cx);
                assert!(window.is_window_active() && window.is_visible());
            })
            .unwrap();
            let draw = |cx: &mut gpui_kit::App| {
                cx.update_window(workspace.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
                workspace.read(cx).unwrap().surface.cursor_blink_timer.is_some()
            };
            workspace
                .update(cx, |ws, _, _| {
                    show_test_snapshot(
                        ws,
                        serde_json::json!({"active_window_id":"w", "windows":[{
                            "window_id":"w", "focused_block_id":"b1", "layers":[{"layer_id":"base", "kind":"tiled",
                                "layout":{"block_id":"b1"},
                                "blocks":[{"block_id":"b1", "flavor":"com.superlogical.terminal.shell"}]}]
                        }]}),
                    );
                    replace_test_terminal_stream(ws, "b1", test_terminal_snapshot(20, 3, b"prompt"));
                    ws.motion = crate::motion::Style::Snappy;
                    ws.settings.cursor_trail = false;
                    ws.reset_cursor_blink_at(Instant::now());
                })
                .unwrap();
            let armed = draw(cx);
            let ws = workspace.read(cx).unwrap();
            assert!(ws.surface.painted_grids.contains_key("b1"));
            assert!(ws.terminals.get("b1").unwrap().frame.cursor.is_some());
            assert!(armed, "visible cursor");
            workspace
                .update(cx, |ws, window, cx| {
                    use gpui_kit::EntityInputHandler;

                    let (at, visible, _) = *ws.surface.cursor_blink_timer.as_ref().unwrap();
                    assert!(visible);
                    let generation = ws.surface.cursor_blink_gen;
                    let before = ws.surface.cursor_blink_at;
                    assert!(ws.is_terminal_block("b1"));
                    ws.send_key(rex_core::keys::RexKey::named("enter"), cx);
                    ws.replace_text_in_range(None, "x", window, cx);
                    assert!(ws.surface.cursor_blink_at > before);
                    assert!(ws.take_cursor_blink(generation, at), "the original wake survives silent keys");
                })
                .unwrap();
            assert!(draw(cx), "a silent program keeps blinking");
            let old_generation = workspace.read(cx).unwrap().surface.cursor_blink_gen;
            workspace
                .update(cx, |ws, _, _| {
                    feed_test_terminal(ws, "b1", b"next");
                })
                .unwrap();
            assert!(draw(cx), "movement without a trail still arms the next flip");
            workspace
                .update(cx, |ws, _, _| {
                    let at = ws.surface.cursor_blink_timer.as_ref().unwrap().0;
                    assert_ne!(ws.surface.cursor_blink_gen, old_generation, "movement resets the phase");
                    assert!(!ws.take_cursor_blink(old_generation, at), "a superseded wake cannot request a frame");
                    ws.reset_cursor_blink_at(Instant::now());
                    assert!(ws.surface.cursor_blink_timer.is_none());
                    feed_test_terminal(ws, "b1", b"\x1b[?25l");
                })
                .unwrap();
            assert!(!draw(cx));
            workspace.update(cx, |ws, _, _| feed_test_terminal(ws, "b1", b"\x1b[?25h")).unwrap();
            assert!(draw(cx));
            workspace.update(cx, |ws, _, _| ws.motion = crate::motion::Style::Off).unwrap();
            assert!(!draw(cx));
        });
    });
}

#[::core::prelude::v1::test]
fn cursor_shape_and_blink_timing() {
    use std::time::Duration;

    use super::{cursor_blink_state, cursor_shape};
    use crate::{
        motion::Style,
        settings::{BlinkSpeed, TerminalCursorStyle},
        term::CursorShape,
    };

    assert_eq!(cursor_shape(TerminalCursorStyle::Block, CursorShape::Block, false), CursorShape::Block);
    assert_eq!(cursor_shape(TerminalCursorStyle::Bar, CursorShape::Block, false), CursorShape::Bar);
    assert_eq!(cursor_shape(TerminalCursorStyle::Underline, CursorShape::Block, false), CursorShape::Underline);
    // A program's own shape wins unless the style is forced.
    assert_eq!(cursor_shape(TerminalCursorStyle::Block, CursorShape::Bar, false), CursorShape::Bar);
    assert_eq!(cursor_shape(TerminalCursorStyle::Underline, CursorShape::Bar, false), CursorShape::Bar);
    assert_eq!(cursor_shape(TerminalCursorStyle::Block, CursorShape::Bar, true), CursorShape::Block);

    assert_eq!(
        cursor_blink_state(BlinkSpeed::Off.half_period(530), Duration::from_millis(600), Style::Snappy),
        (true, None)
    );
    assert_eq!(
        cursor_blink_state(BlinkSpeed::Normal.half_period(530), Duration::from_millis(600), Style::Off),
        (true, None)
    );
    assert_eq!(
        cursor_blink_state(BlinkSpeed::Normal.half_period(530), Duration::from_millis(100), Style::Snappy),
        (true, Some(Duration::from_millis(430)))
    );
    assert_eq!(
        cursor_blink_state(BlinkSpeed::Normal.half_period(530), Duration::from_millis(550), Style::Snappy),
        (false, Some(Duration::from_millis(510)))
    );
    assert_eq!(
        cursor_blink_state(BlinkSpeed::Fast.half_period(530), Duration::from_millis(310), Style::Snappy),
        (false, Some(Duration::from_millis(290)))
    );
    // Custom blinks at the interval it is given.
    assert_eq!(
        cursor_blink_state(BlinkSpeed::Custom.half_period(200), Duration::from_millis(250), Style::Snappy),
        (false, Some(Duration::from_millis(150)))
    );
}
