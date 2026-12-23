use super::*;

#[test]
fn wheel_notches_match_vertical_rows_and_horizontal_detents() {
    use gpui_kit::{AppContext, Modifiers, PlatformInput, ScrollEvent, ScrollSource, TouchPhase};
    use serde_json::json;

    crate::workspace::tests::with_test_workspace(
        module_path!(),
        "wheel_notches_match_vertical_rows_and_horizontal_detents",
        |workspace, cx| {
            workspace
                .update(cx, |ws, _, _| {
                    let mut view = preview_view();
                    let layer = &mut view["windows"][0]["layers"][0];
                    layer["kind"] = json!("tiled");
                    layer["layout"] = json!({"block_id": "b1"});
                    preview_workspace_with_view(ws, b"\x1b[?1000h\x1b[?1006h", view);
                })
                .unwrap();
            cx.update_window(workspace.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
            let grid = workspace.read(cx).unwrap().surface.painted_grids["b1"];
            let position = grid.origin + point(grid.cell_w * 2.5, grid.line_h * 1.5);
            let scroll = |cx: &mut gpui_kit::App, deltas: &[(f32, f32)], shift| {
                cx.update_window(workspace.into(), |_, window, cx| {
                    for &(x, y) in deltas {
                        window.dispatch_event(
                            PlatformInput::Scroll(ScrollEvent {
                                position,
                                delta: ScrollDelta::Lines(point(x, y)),
                                modifiers: Modifiers { shift, ..Modifiers::default() },
                                touch_phase: TouchPhase::Moved,
                                source: ScrollSource::Pointer,
                            }),
                            cx,
                        );
                    }
                })
                .unwrap();
                workspace
                    .read(cx)
                    .unwrap()
                    .test_writes
                    .take()
                    .into_iter()
                    .flat_map(|(block, bytes)| {
                        assert_eq!(block, "b1");
                        bytes
                    })
                    .collect::<Vec<_>>()
            };
            for smooth in [false, true] {
                workspace.update(cx, |ws, _, _| ws.settings.smooth_scrolling = smooth).unwrap();
                for (x, y, shift, code, count) in [
                    (0.0, 3.0, false, 64, 3),
                    (0.0, -3.0, false, 65, 3),
                    (3.0, 0.0, false, 66, 1),
                    (-3.0, 0.0, false, 67, 1),
                    (3.0, 0.0, true, 68, 3),
                    (-3.0, 0.0, true, 69, 3),
                ] {
                    assert_eq!(scroll(cx, &[(x, y)], shift), format!("\x1b[<{code};3;2M").as_bytes().repeat(count));
                }
            }
            // Use the same f32 line conversion as Wayland's AxisValue120.
            for increments in [&[20.0; 6][..], &[36.0, 84.0]] {
                for sign in [1.0, -1.0] {
                    let lines = |n: f32| n / 120.0 * 3.0 * sign;
                    let deltas = increments.iter().map(|&n| (lines(n), lines(n))).collect::<Vec<_>>();
                    let bytes = scroll(cx, &deltas, false);
                    let vertical = if sign > 0.0 { b"\x1b[<64;3;2M" } else { b"\x1b[<65;3;2M" };
                    let horizontal = if sign > 0.0 { b"\x1b[<66;3;2M" } else { b"\x1b[<67;3;2M" };
                    assert_eq!(
                        bytes,
                        [vertical.repeat(3), horizontal.to_vec()].concat(),
                        "{increments:?}, sign {sign}"
                    );
                }
            }
        },
    );
}

#[test]
fn wheel_precision_respects_input_and_routing() {
    assert_eq!(wheel_delta(ScrollDelta::Pixels(point(px(0.0), px(-5.0))), px(20.0)), -0.25);
    assert_eq!(wheel_delta(ScrollDelta::Lines(point(0.0, 0.125)), px(20.0)), 0.125);
    assert_eq!(wheel_delta(ScrollDelta::Lines(point(0.0, 3.0)), px(20.0)), 3.0);
    assert!(scroll_route(true, true, false, Wheel::Scrollback) == ScrollRoute::Precise);
    for (on, ready, busy) in [(false, true, false), (true, false, false), (true, true, true)] {
        assert!(scroll_route(on, ready, busy, Wheel::Scrollback) == ScrollRoute::History);
    }
    assert!(scroll_route(true, true, false, Wheel::Report) == ScrollRoute::Report);
    assert!(scroll_route(true, false, false, Wheel::Arrows) == ScrollRoute::Arrows);
    let mut rows = ScrollRows::new(ScrollRoute::History);
    assert_eq!(rows.push(-0.25), 0);
    assert_eq!(rows.push(-0.875), -1);
    assert_eq!(rows.push(0.125), 0);
    assert_eq!(rows.push(3.0), 3);
}

#[test]
fn wheel_report_lines_accumulate_and_reverse_each_axis_independently() {
    let cell = size(px(8.0), px(20.0));
    let mut wheel = super::ReportWheel::default();
    let mut lines = |x, y| wheel.push(super::ReportWheel::units(ScrollDelta::Lines(point(x, y)), cell, false));
    assert_eq!(lines(2.25, -0.5), (0, 0));
    assert_eq!(lines(-1.5, 0.25), (0, 0));
    assert_eq!(lines(2.25, -0.75), (1, -1));
    assert_eq!(lines(-3.75, 1.5), (-1, 1));
    assert_eq!(lines(f32::INFINITY, 0.5), (0, 1));
    assert_eq!(lines(-2.25, f32::NAN), (-1, 0));
    let shifted = |x, y| super::ReportWheel::units(ScrollDelta::Pixels(point(px(x), px(y))), cell, true);
    assert_eq!(shifted(-10.0, 0.0), (point(0.0, -10.0), size(8.0, 20.0)));
    assert_eq!(shifted(-10.0, 5.0), (point(-10.0, 5.0), size(8.0, 20.0)));
}

#[test]
fn local_wheel_uses_the_platforms_three_rows_per_notch() {
    use gpui_kit::{Modifiers, ScrollEvent, ScrollSource, TouchPhase};

    crate::workspace::tests::with_test_workspace(
        module_path!(),
        "local_wheel_uses_the_platforms_three_rows_per_notch",
        |workspace, cx| {
            workspace
                .update(cx, |ws, _, cx| {
                    let m = preview_workspace(ws, &b"history\r\n".repeat(30));
                    ws.surface.painted = vec![("b1".into(), box_at(0.0, 0.0, 220.0, 140.0))];
                    ws.update_painted_grids(&m, box_at(0.0, 0.0, 220.0, 140.0), 1.0, Instant::now());
                    let position = ws.surface.painted_grids["b1"].origin + point(px(17.0), px(21.0));
                    let event = |x, y| ScrollEvent {
                        position,
                        delta: ScrollDelta::Lines(point(x, y)),
                        modifiers: Modifiers::default(),
                        touch_phase: TouchPhase::Moved,
                        source: ScrollSource::Pointer,
                    };
                    for smooth in [false, true] {
                        ws.settings.smooth_scrolling = smooth;
                        ws.scroll(&event(0.0, 3.0), cx);
                        let offset = |ws: &crate::workspace::Workspace| {
                            ws.terminals.get("b1").unwrap().pane.scrolled().map(|(rows, _)| rows)
                        };
                        assert_eq!(offset(ws), Some(3));
                        ws.scroll(&event(3.0, 0.0), cx);
                        assert_eq!(offset(ws), Some(3));
                        ws.scroll(&event(0.0, -3.0), cx);
                        assert_eq!(offset(ws), None);
                        assert!(ws.test_writes.borrow().is_empty());
                    }
                    ws.terminals.feed_fixture_locally("b1", b"\x1b[?1049h\x1b[?1007h");
                    ws.scroll(&event(3.0, 0.0), cx);
                    ws.scroll(&event(0.0, 3.0), cx);
                    ws.scroll(&event(0.0, -3.0), cx);
                    assert_eq!(
                        ws.test_writes.take(),
                        [("b1".to_owned(), b"\x1b[A".repeat(3)), ("b1".to_owned(), b"\x1b[B".repeat(3)),]
                    );
                })
                .unwrap();
        },
    );
}

#[test]
fn wheel_report_pixels_batch_diagonals_without_carry_between_panes_or_routes() {
    use gpui_kit::{Modifiers, ScrollEvent, ScrollSource, TouchPhase};

    crate::workspace::tests::with_test_workspace(
        module_path!(),
        "wheel_report_pixels_batch_diagonals_without_carry_between_panes_or_routes",
        |workspace, cx| {
            workspace
                .update(cx, |ws, _, cx| {
                    let track = b"\x1b[?1000h\x1b[?1006h";
                    let mut view = preview_view();
                    let blocks = view["windows"][0]["layers"][0]["blocks"].as_array_mut().unwrap();
                    let mut second = blocks[0].clone();
                    second["block_id"] = serde_json::json!("b2");
                    blocks.push(second);
                    let m = preview_workspace_with_view(ws, track, view);
                    ws.settings.smooth_scrolling = false;
                    install_test_mirror(ws, "b2", mouse_pane(track));
                    ws.surface.painted = vec![
                        ("b1".into(), box_at(0.0, 0.0, 220.0, 140.0)),
                        ("b2".into(), box_at(220.0, 0.0, 220.0, 140.0)),
                    ];
                    ws.update_painted_grids(&m, box_at(0.0, 0.0, 440.0, 140.0), 1.0, Instant::now());
                    let offset = point(px(17.0), px(21.0));
                    let first = ws.surface.painted_grids["b1"].origin + offset;
                    let second = ws.surface.painted_grids["b2"].origin + offset;
                    let scroll = |position, x, y| ScrollEvent {
                        position,
                        delta: ScrollDelta::Pixels(point(px(x), px(y))),
                        modifiers: Modifiers { control: true, ..Modifiers::default() },
                        touch_phase: TouchPhase::Moved,
                        source: ScrollSource::Pointer,
                    };
                    ws.scroll(&scroll(first, 6.0, -15.0), cx);
                    ws.scroll(&scroll(second, 2.0, -5.0), cx);
                    assert!(ws.test_writes.borrow().is_empty());
                    ws.scroll(&scroll(first, 2.0, -5.0), cx);
                    ws.scroll(&scroll(second, -2.0, f32::NAN), cx);
                    ws.scroll(&scroll(second, f32::NAN, -15.0), cx);
                    assert_eq!(
                        ws.test_writes.take(),
                        [
                            ("b1".to_owned(), b"\x1b[<81;3;2M\x1b[<82;3;2M".to_vec()),
                            ("b2".to_owned(), b"\x1b[<81;3;2M".to_vec()),
                        ]
                    );

                    ws.scroll(&scroll(first, 6.0, 15.0), cx);
                    ws.terminals.feed_fixture_locally("b1", b"\x1b[?1000l\x1b[?1006l");
                    ws.scroll(&scroll(first, 0.0, 2.5), cx);
                    assert_eq!(ws.surface.scroll_rows["b1"].pending, 0.125);
                    assert!(ws.test_writes.borrow().is_empty());
                    ws.terminals.feed_fixture_locally("b1", track);
                    ws.scroll(&scroll(first, 2.0, 5.0), cx);
                    assert!(ws.test_writes.borrow().is_empty());
                    ws.scroll(&scroll(first, 6.0, 15.0), cx);
                    assert_eq!(ws.test_writes.take(), [("b1".to_owned(), b"\x1b[<80;3;2M\x1b[<82;3;2M".to_vec())]);
                })
                .unwrap();
        },
    );
}

#[test]
fn an_aligned_double_click_still_selects_with_output_between_press_and_paint() {
    let mut term = mouse_term(b"first word");
    let view = painted_view(&mut term);
    let at = point(px(19.0), px(10.0));
    assert!(view.link_hit_cell(&term, at).is_some());
    for (ms, output) in [(30, b"\x1b[2;1Htick"), (70, b"\x1b[2;1Htock")] {
        term.pane.feed_local(output);
        term.after_output();
        assert!(view.link_hit_cell(&term, at).is_some());
        let hit = view.hit_cell(&term, at).unwrap();
        term.pane.select_press(hit, std::time::Duration::from_millis(ms));
        term.pane.select_release(hit);
    }
    assert_eq!(term.pane.selection_text().as_deref(), Some("first"));
}

#[test]
fn an_aligned_osc8_link_is_clickable_during_output_before_repaint() {
    let mut term =
        mouse_term(b"\x1b]8;;https://example.invalid/held\x1b\\held link\x1b]8;;\x1b\\\r\nsecond\r\nthird\r\nfourth");
    term.pane.scroll(-1);
    let view = painted_view(&mut term);
    let at = point(px(19.0), px(10.0));
    term.pane.feed_local(b"\r\nmore output");
    term.after_output();
    let hit = view.link_hit_cell(&term, at).expect("output behind an aligned history view must not block the link");
    let (_, url) =
        super::links::under(term.pane.terminal().unwrap(), hit.x as u16, hit.y as u16, super::CustomSchemes::AskFirst)
            .unwrap();
    assert_eq!(url, "https://example.invalid/held");
    let click = super::SelectionClick::capture(&term, view, hit).unwrap();
    assert_eq!(click.url, url);
    term.pane.feed_local(b"\r\nmore output again");
    term.after_output();
    assert!(click.release(&term, view, at).is_some());
}

#[test]
fn rewriting_an_aligned_osc8_cell_cannot_open_the_old_uri() {
    let mut term = mouse_term(b"\x1b]8;;https://example.invalid/old\x1b\\link\x1b]8;;\x1b\\");
    let view = painted_view(&mut term);
    let at = point(px(19.0), px(10.0));
    let hit = view.link_hit_cell(&term, at).unwrap();
    let pressed = super::SelectionClick::capture(&term, view, hit).unwrap();
    assert_eq!(pressed.url, "https://example.invalid/old");

    term.pane.feed_local(b"\r\x1b]8;;https://example.invalid/new\x1b\\link\x1b]8;;\x1b\\");
    term.after_output();
    assert!(pressed.release(&term, view, at).is_none());
    assert!(view.link_hit_cell(&term, at).is_none());
    let latest = painted_view(&mut term);
    let current = super::SelectionClick::capture(&term, latest, latest.link_hit_cell(&term, at).unwrap()).unwrap();
    assert_eq!(current.url, "https://example.invalid/new");
    assert!(current.release(&term, latest, at).is_some());
}

const ALIGNED_LINK_ROWS: &[u8] = concat!(
    "status\r\n",
    "\x1b]8;;https://example.invalid/a\x1b\\link\x1b]8;;\x1b\\\r\n",
    "\x1b]8;;https://example.invalid/b\x1b\\link\x1b]8;;\x1b\\",
)
.as_bytes();

fn assert_stale_link_rejected(enter_screen: &[u8], sequence: &[u8], row: u16, before: &str, after: &str) {
    let mut term = mouse_term(enter_screen);
    term.pane.feed_local(ALIGNED_LINK_ROWS);
    term.after_output();
    let view = painted_view(&mut term);
    let at = point(px(19.0), px(10.0 + 20.0 * f32::from(row)));
    let hit = view.link_hit_cell(&term, at).unwrap();
    let click = super::SelectionClick::capture(&term, view, hit).unwrap();
    assert_eq!(click.url, before);
    let stamp = term.view_stamp().unwrap();

    term.pane.feed_local(sequence);
    term.after_output();
    assert_eq!(term.view_stamp(), Some(stamp), "the viewport did not scroll");
    let (_, live) = super::links::under(term.pane.terminal().unwrap(), 2, row, super::CustomSchemes::AskFirst)
        .expect("a different link moved into the painted location");
    assert_eq!(live, after);
    assert!(view.link_hit_cell(&term, at).is_none(), "the moved row must not be clickable before repaint");
    assert!(super::SelectionClick::capture(&term, view, hit).is_none());
    assert!(click.release(&term, view, at).is_none());
    assert!(view.hit_cell(&term, at).is_some());

    let latest = painted_view(&mut term);
    let click = super::SelectionClick::capture(&term, latest, latest.link_hit_cell(&term, at).unwrap()).unwrap();
    assert_eq!(click.url, after);
    assert!(click.release(&term, latest, at).is_some());
}

#[test]
fn in_place_scrolls_cannot_retarget_a_stale_click_on_either_screen() {
    let a = "https://example.invalid/a";
    let b = "https://example.invalid/b";
    for screen in [b"".as_slice(), b"\x1b[?1049h"] {
        assert_stale_link_rejected(screen, b"\x1b[H\x1b[L", 2, b, a);
        assert_stale_link_rejected(screen, b"\x1b[2;3r\x1b[3;1H\n", 1, a, b);
        assert_stale_link_rejected(screen, b"\x1b[2;1H\x1b[M", 1, a, b);
        assert_stale_link_rejected(screen, b"\x1b[H\x1bM", 2, b, a);
    }
}

#[test]
fn a_painted_active_row_can_change_before_it_enters_history() {
    let mut term = mouse_term(b"history\r\n");
    term.pane.feed_local(ALIGNED_LINK_ROWS);
    term.after_output();
    term.pane.scroll(-1);
    let view = painted_view(&mut term);
    let at = point(px(19.0), px(50.0));
    let click = super::SelectionClick::capture(&term, view, view.link_hit_cell(&term, at).unwrap()).unwrap();
    assert_eq!(click.url, "https://example.invalid/a");

    term.pane.feed_local(b"\x1b[2;1H\x1b]8;;https://example.invalid/edited\x1b\\link\x1b]8;;\x1b\\");
    term.pane.feed_local(b"\x1b[3;1H\n\n");
    term.after_output();
    let t = term.pane.terminal().unwrap();
    let bar = t.scrollbar().unwrap();
    assert_eq!(bar.offset, 0);
    assert!(bar.total - bar.len - bar.offset >= 3, "all visible rows have entered history");
    assert_eq!(
        super::links::under(t, 2, 2, super::CustomSchemes::AskFirst).unwrap().1,
        "https://example.invalid/edited"
    );
    assert!(view.link_hit_cell(&term, at).is_none());
    assert!(click.release(&term, view, at).is_none());
}

#[test]
fn editing_the_first_active_row_can_change_a_wrap_spacer_in_history() {
    use ghostty_vt::{
        screen::CellWide,
        terminal::{Point, PointCoordinate},
    };
    let spacer = |t: &super::Term| {
        let term = t.pane.terminal().unwrap();
        let cell = term.grid_ref(Point::Viewport(PointCoordinate { x: 19, y: 0 })).unwrap();
        (cell.cell().unwrap().wide().unwrap(), cell.row().unwrap().is_wrapped().unwrap())
    };
    let mut term = mouse_term("https://example.inv界/next\r\nmiddle\r\nbottom".as_bytes());
    term.pane.scroll(-1);
    let view = painted_view(&mut term);
    let at = point(px(19.0), px(10.0));
    let live = |t: &super::Term| {
        super::links::under(t.pane.terminal().unwrap(), 2, 0, super::CustomSchemes::AskFirst).unwrap().1
    };
    let continuation =
        |t: &super::Term| super::links::LinkRowFingerprint::live(t.pane.terminal().unwrap(), 1, 20).unwrap();
    let before = continuation(&term);
    assert_eq!(spacer(&term), (CellWide::SpacerHead, true));
    assert_eq!(live(&term), "https://example.inv界/next");
    let hit = view.link_hit_cell(&term, at).unwrap();
    let pressed = super::SelectionClick::capture(&term, view, hit).unwrap();

    term.pane.feed_local("\x1b[H\x1b[P\x1b[H界/next".as_bytes());
    term.after_output();
    assert_eq!(continuation(&term), before);
    assert_eq!(spacer(&term), (CellWide::Narrow, true));
    assert_eq!(live(&term), "https://example.inv");
    assert!(view.link_hit_cell(&term, at).is_none());
    assert!(super::SelectionClick::capture(&term, view, hit).is_none());
    assert!(pressed.release(&term, view, at).is_none());
}

#[test]
fn a_terminal_column_mode_change_invalidates_a_stale_history_link() {
    let mut term = mouse_term(
        concat!(
            "\x1b]8;;https://example.invalid/a\x1b\\aaaaaaaaaaaaaaaaaaaaaaa\x1b]8;;\x1b\\\r\n",
            "\x1b]8;;https://example.invalid/b\x1b\\link\x1b]8;;\x1b\\\r\n",
            "first\r\nsecond\r\nthird\r\nfourth\r\nfifth",
        )
        .as_bytes(),
    );
    term.pane.scroll_to_top();
    let view = painted_view(&mut term);
    let at = point(px(19.0), px(30.0));
    let live = |t: &super::Term| {
        super::links::under(t.pane.terminal().unwrap(), 2, 1, super::CustomSchemes::AskFirst).unwrap().1
    };
    assert_eq!(live(&term), "https://example.invalid/a");
    let serial = term.pane.resize_serial();
    let hit = view.link_hit_cell(&term, at).unwrap();
    let pressed = super::SelectionClick::capture(&term, view, hit).unwrap();

    term.pane.feed_local(b"\x1b[?40h\x1b[?3h");
    term.after_output();
    let t = term.pane.terminal().unwrap();
    assert_eq!(term.pane.resize_serial(), serial);
    assert_eq!(t.cols().unwrap(), 132);
    assert_eq!(live(&term), "https://example.invalid/b");
    assert!(view.link_hit_cell(&term, at).is_none());
    assert!(super::SelectionClick::capture(&term, view, hit).is_none());
    assert!(pressed.release(&term, view, at).is_none());
}

#[test]
fn release_checks_the_painted_row_even_when_the_osc8_target_is_unchanged() {
    let mut term = mouse_term(ALIGNED_LINK_ROWS);
    let view = painted_view(&mut term);
    let at = point(px(19.0), px(30.0));
    let click = super::SelectionClick::capture(&term, view, view.link_hit_cell(&term, at).unwrap()).unwrap();
    term.pane.feed_local(b"\x1b[2;1H\x1b]8;;https://example.invalid/a\x1b\\edit\x1b]8;;\x1b\\");
    term.after_output();
    let t = term.pane.terminal().unwrap();
    assert_eq!(super::links::under(t, 2, 1, super::CustomSchemes::AskFirst).unwrap().1, click.url);
    assert!(click.release(&term, view, at).is_none());
}

#[test]
fn switching_screens_after_paint_invalidates_a_link_press_even_with_identical_rows() {
    let mut term = mouse_term(ALIGNED_LINK_ROWS);
    let view = painted_view(&mut term);
    let at = point(px(19.0), px(30.0));
    let hit = view.link_hit_cell(&term, at).unwrap();
    term.pane.feed_local(b"\x1b[?1049h\x1b[H");
    term.pane.feed_local(ALIGNED_LINK_ROWS);
    term.after_output();
    assert!(view.link_hit_cell(&term, at).is_none());
    assert!(super::SelectionClick::capture(&term, view, hit).is_none());
    let latest = painted_view(&mut term);
    assert!(super::SelectionClick::capture(&term, latest, latest.link_hit_cell(&term, at).unwrap()).is_some());
}

#[test]
fn a_replacement_pane_cannot_use_the_old_pane_link_paint_or_press() {
    let mut term = mouse_term(ALIGNED_LINK_ROWS);
    let view = painted_view(&mut term);
    let at = point(px(19.0), px(30.0));
    let hit = view.link_hit_cell(&term, at).unwrap();
    let click = super::SelectionClick::capture(&term, view, hit).unwrap();
    let mut replacement = mouse_term(ALIGNED_LINK_ROWS);
    assert!(view.link_hit_cell(&replacement, at).is_none());
    assert!(super::SelectionClick::capture(&replacement, view, hit).is_none());
    let latest = painted_view(&mut replacement);
    assert!(click.release(&replacement, latest, at).is_none());
    assert!(
        super::SelectionClick::capture(&replacement, latest, latest.link_hit_cell(&replacement, at).unwrap()).is_some()
    );
}

#[test]
fn unrelated_output_preserves_links_beside_concealed_cells_on_both_screens() {
    let url = format!("https://example.invalid/{}", "long-destination".repeat(24));
    for enter_screen in ["", "\x1b[?1049h"] {
        let mut term = mouse_term(
            format!(
                "{enter_screen}\x1b]8;;{url}\x1b\\link\x1b]8;;\x1b\\ \
                 \x1b[8m界e\u{301}hidden\x1b[0m\r\nsecond\r\nthird"
            )
            .as_bytes(),
        );
        let view = painted_view(&mut term);
        let at = point(px(19.0), px(10.0));
        term.pane.feed_local(b"\rother third row");
        term.after_output();
        let hit = view.link_hit_cell(&term, at).unwrap();
        let click = super::SelectionClick::capture(&term, view, hit).unwrap();
        assert_eq!(click.url, url);
        assert!(click.release(&term, view, at).is_some());
    }
}

#[test]
fn removing_older_history_does_not_cancel_a_link_on_an_unchanged_live_row() {
    let mut term =
        mouse_term(b"older\r\n\x1b]8;;https://example.invalid/visible\x1b\\link\x1b]8;;\x1b\\\r\nsecond\r\nthird");
    let view = painted_view(&mut term);
    let at = point(px(19.0), px(10.0));
    let hit = view.link_hit_cell(&term, at).unwrap();
    let click = super::SelectionClick::capture(&term, view, hit).unwrap();
    let top = term.view_stamp().unwrap().top;
    term.pane.feed_local(b"\x1b[3J");
    term.after_output();
    assert!(term.view_stamp().unwrap().top < top);
    assert!(view.link_hit_cell(&term, at).is_some());
    let latest = painted_view(&mut term);
    assert!(click.release(&term, latest, at).is_some());
}

#[test]
fn a_program_press_uses_aligned_coordinates_even_after_a_fractional_paint() {
    use ghostty_vt::{
        key::Mods,
        mouse::{Action, Button},
    };
    use gpui_kit::MouseButton;
    let mut term = mouse_term(b"one\r\ntwo\r\nthree\r\nfour");
    for fraction in [false, true] {
        if fraction {
            term.pane.feed_local(b"\x1b[?1000l\x1b[?1006l");
            term.after_output();
            term.smooth_scroll(0.25);
        }
        let view = painted_view(&mut term);
        assert_eq!(view.fraction > 0.0, fraction);
        term.pane.feed_local(b"\x1b[?1000h\x1b[?1006h\routput");
        term.after_output();
        let press = press_action(MouseButton::Left, false, term.pane.mouse_tracking(), false);
        assert_eq!(press, super::Press::Report { unshifted: false });
        let at = point(px(18.0), px(19.0));
        let hit = view.report_hit(at).unwrap();
        assert_eq!(
            term.pane.encode_mouse_hit(Action::Press, Some(Button::Left), Mods::empty(), true, hit),
            b"\x1b[<0;3;1M"
        );
    }
}

#[test]
fn workspace_dispatches_pixel_press_and_release_at_the_pointer() {
    use gpui_kit::{AppContext, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput};

    crate::workspace::tests::with_test_workspace(
        module_path!(),
        "workspace_dispatches_pixel_press_and_release_at_the_pointer",
        |workspace, cx| {
            workspace
                .update(cx, |ws, _, _| {
                    let mut view = preview_view();
                    let layer = &mut view["windows"][0]["layers"][0];
                    layer["kind"] = serde_json::json!("tiled");
                    layer["layout"] = serde_json::json!({"block_id": "b1"});
                    preview_workspace_with_view(ws, b"\x1b[?1000h\x1b[?1016h", view);
                })
                .unwrap();
            cx.update_window(workspace.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
            let grid = workspace.read(cx).unwrap().surface.painted_grids["b1"];
            let at = |x, y| grid.origin + point(grid.cell_w * x, grid.line_h * y);
            cx.update_window(workspace.into(), |_, window, cx| {
                window.dispatch_event(
                    PlatformInput::MouseDown(MouseDownEvent {
                        button: MouseButton::Left,
                        position: at(2.4, 1.51),
                        modifiers: Modifiers::default(),
                        click_count: 1,
                        first_mouse: false,
                    }),
                    cx,
                );
                window.dispatch_event(
                    PlatformInput::MouseUp(MouseUpEvent {
                        button: MouseButton::Left,
                        position: at(2.65, 1.67),
                        modifiers: Modifiers::default(),
                        click_count: 1,
                    }),
                    cx,
                );
            })
            .unwrap();
            assert_eq!(
                workspace.read(cx).unwrap().test_writes.take(),
                [("b1".to_owned(), b"\x1b[<0;19;30M".to_vec()), ("b1".to_owned(), b"\x1b[<0;21;33m".to_vec())]
            );
        },
    );
}

#[test]
fn finger_provenance_is_scoped_to_the_gpui_scroll_dispatch() {
    use gpui_kit::{
        AnyWindowHandle, Context, InteractiveElement, Modifiers, PlatformInput, Render, ScrollEvent, ScrollSource,
        Styled, TestAppContext, TouchPhase, VisualTestContext, Window, div, with_finger_pointer_scroll,
    };
    use std::{cell::Cell, rc::Rc};

    struct Listener {
        nested: Option<AnyWindowHandle>,
        wheels: Rc<Cell<usize>>,
    }

    impl Render for Listener {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl gpui_kit::IntoElement {
            let nested = self.nested;
            let wheels = self.wheels.clone();
            div().size_full().on_scroll(move |event, window, cx| {
                if let Some(nested) = nested
                    && event.touch_phase == TouchPhase::Started
                {
                    assert!(gpui_linux::current_scroll_is_finger());
                    let wheel = ScrollEvent {
                        touch_phase: TouchPhase::Moved,
                        delta: ScrollDelta::Lines(point(0.0, -3.0)),
                        ..event.clone()
                    };
                    nested
                        .update(cx, |_, window, cx| window.dispatch_event(PlatformInput::Scroll(wheel.clone()), cx))
                        .unwrap();
                    assert!(gpui_linux::current_scroll_is_finger(), "restore the outer dispatch");
                    window.defer(cx, move |window, cx| {
                        assert!(!gpui_linux::current_scroll_is_finger(), "deferred work is not input dispatch");
                        window.dispatch_event(PlatformInput::Scroll(wheel), cx);
                    });
                } else {
                    assert_eq!(event.source, ScrollSource::Pointer);
                    assert!(!gpui_linux::current_scroll_is_finger(), "synthetic wheel inherited finger provenance");
                    wheels.set(wheels.get() + 1);
                }
            })
        }
    }

    let mut app = TestAppContext::single();
    let wheels = Rc::new(Cell::new(0));
    let other = app.add_window(|_, _| Listener { nested: None, wheels: wheels.clone() });
    let source = app.add_window(|_, _| Listener { nested: Some(other.into()), wheels: wheels.clone() });
    let mut source = VisualTestContext::from_window(source.into(), &app);
    for cx in [&mut VisualTestContext::from_window(other.into(), &app), &mut source] {
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }
    with_finger_pointer_scroll(|| {
        source.simulate_event(ScrollEvent {
            position: point(px(20.0), px(20.0)),
            delta: ScrollDelta::Pixels(point(px(0.0), px(5.0))),
            modifiers: Modifiers::default(),
            touch_phase: TouchPhase::Started,
            source: ScrollSource::Pointer,
        });
        assert!(!gpui_linux::current_scroll_is_finger());
    });
    assert_eq!(wheels.get(), 2);
}

#[test]
fn pointer_input_over_a_projected_pane_reaches_no_program_and_ends_the_preview() {
    crate::workspace::tests::with_test_workspace(
        module_path!(),
        "pointer_input_over_a_projected_pane_reaches_no_program_and_ends_the_preview",
        |workspace, cx| {
            workspace
                .update(cx, |ws, window, cx| {
                    use gpui_kit::{
                        Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ScrollEvent,
                        ScrollSource, TouchPhase,
                    };
                    let m = preview_workspace(ws, b"a line long enough to wrap\r\n$ ");
                    let at = point(px(30.0), px(30.0));
                    let press = MouseDownEvent {
                        button: MouseButton::Left,
                        position: at,
                        modifiers: Modifiers::default(),
                        click_count: 1,
                        first_mouse: false,
                    };
                    let ended = |ws: &crate::workspace::Workspace| {
                        ws.terminals.get("b1").unwrap().resize_preview.episode.deadline(Instant::now()).is_none()
                    };

                    assert!(drag_narrower(ws, &m, Instant::now()).projected);
                    ws.mouse_down(&press, window, cx);
                    assert!(ended(ws), "the press ends the preview");
                    assert!(
                        ws.surface.drag.is_none() && ws.terminals.get("b1").unwrap().pane.selection_text().is_none()
                    );
                    assert!(ws.test_writes.borrow().is_empty());

                    // The second press of a double click lands on the
                    // mirror's frame. Its first press never reached the
                    // selection gesture, so it is a single click and
                    // selects no word under the old layout.
                    ws.update_painted_grids(&m, box_at(0.0, 0.0, 2000.0, 2000.0), 1.0, Instant::now());
                    assert!(!ws.surface.painted_grids["b1"].projected);
                    ws.mouse_down(&MouseDownEvent { click_count: 2, ..press }, window, cx);
                    assert!(matches!(ws.surface.drag, Some(crate::workspace::Drag::Select(_))));
                    let release = MouseUpEvent {
                        button: MouseButton::Left,
                        position: at,
                        modifiers: Modifiers::default(),
                        click_count: 2,
                    };
                    ws.mouse_up(&release, true, window, cx);
                    assert!(ws.terminals.get("b1").unwrap().pane.selection_text().is_none(), "no word was selected");

                    assert!(drag_narrower(ws, &m, Instant::now()).projected);
                    for delta in [ScrollDelta::Lines(point(0.0, 0.0)), ScrollDelta::Pixels(point(px(0.0), px(0.0)))] {
                        let stop = ScrollEvent {
                            position: at,
                            delta,
                            modifiers: Modifiers::default(),
                            touch_phase: TouchPhase::Ended,
                            source: ScrollSource::Pointer,
                        };
                        ws.scroll(&stop, cx);
                        assert!(!ended(ws), "a scroll end must not end the resize preview");
                        assert!(ws.test_writes.borrow().is_empty());
                    }

                    // A program starts tracking the mouse after the
                    // preview was drawn and before the next paint.
                    feed_test_terminal(ws, "b1", b"\x1b[?1003h\x1b[?1006h");
                    let motion = MouseMoveEvent { position: at, pressed_button: None, modifiers: Modifiers::default() };
                    ws.mouse_move(&motion, true, window, cx);
                    assert!(ended(ws), "motion a program would see ends the preview");
                    let wheel = ScrollEvent {
                        position: at,
                        delta: ScrollDelta::Lines(point(0.0, 1.0)),
                        modifiers: Modifiers::default(),
                        touch_phase: TouchPhase::Moved,
                        source: ScrollSource::Pointer,
                    };
                    // Still before the next paint, the pane is drawn as the preview.
                    ws.scroll(&wheel, cx);
                    ws.mouse_down(&press, window, cx);
                    assert!(ws.surface.drag.is_none());
                    assert!(ws.test_writes.borrow().is_empty(), "{:?}", ws.test_writes.borrow());

                    // Once the mirror's frame is drawn, the program gets them.
                    ws.surface.painted = vec![("b1".into(), box_at(0.0, 0.0, 150.0, 140.0))];
                    ws.update_painted_grids(&m, box_at(0.0, 0.0, 2000.0, 2000.0), 1.0, Instant::now());
                    assert!(!ws.surface.painted_grids["b1"].projected);
                    ws.mouse_move(&motion, true, window, cx);
                    ws.scroll(&wheel, cx);
                    assert_eq!(ws.test_writes.borrow().len(), 2);
                })
                .unwrap();
        },
    );
}

#[test]
fn an_xi_valuator_scroll_event_can_move_less_than_one_row() {
    use gpui_kit::{ScrollEvent, ScrollSource, TouchPhase};
    crate::workspace::tests::with_test_workspace(
        module_path!(),
        "an_xi_valuator_scroll_event_can_move_less_than_one_row",
        |workspace, cx| {
            workspace
                .update(cx, |ws, _, _| {
                    install_test_mirror(ws, "pane", mouse_pane(b"one\r\ntwo\r\nthree\r\nfour"));
                    let mut term = ws.terminals.present("pane").unwrap();
                    let event = ScrollEvent {
                        position: point(px(18.0), px(19.0)),
                        delta: ScrollDelta::Lines(point(0.0, 0.125)),
                        modifiers: gpui_kit::Modifiers::default(),
                        touch_phase: TouchPhase::Moved,
                        source: ScrollSource::Pointer,
                    };
                    let route = scroll_route(true, term.pane.ready(), false, term.pane.wheel());
                    assert!(route == ScrollRoute::Precise);
                    let live = term.view_stamp().unwrap().top;
                    let reverse = ScrollEvent { delta: ScrollDelta::Lines(point(0.0, -0.125)), ..event.clone() };
                    for (event, top, fraction) in [(event, live - 1, 0.875), (reverse, live, 0.0)] {
                        let effect = super::scroll_in_pane(
                            &mut term,
                            &mut ws.surface.scroll_rows,
                            "pane",
                            route,
                            &event,
                            px(20.0),
                        )
                        .unwrap();
                        assert!(effect.repaint && effect.program_rows == 0 && ws.surface.scroll_rows.is_empty());
                        let stamp = term.view_stamp().unwrap();
                        assert_eq!((stamp.top, stamp.fraction()), (top, fraction));
                    }
                })
                .unwrap();
        },
    );
}
