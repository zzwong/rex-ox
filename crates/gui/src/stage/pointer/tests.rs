//! Pointer routing regressions for the stage's handlers and click policy.

use std::time::Instant;

use gpui_kit::{ScrollDelta, point, px, size};
use rex_core::pane::Wheel;

use super::{ScrollRoute, ScrollRows, press_action, report_mods, scroll_route, wheel_delta};
use crate::{
    settings::ToolbarLayout,
    stage::{
        GridView,
        tests::{
            box_at, drag_narrower, mouse_pane, mouse_term, painted_view, preview_view, preview_workspace,
            preview_workspace_with_view,
        },
    },
    workspace::tests::{feed_test_terminal, install_test_mirror},
};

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

mod report_dispatch {
    use super::*;
    use crate::settings::SidebarSwipeMode;
    use crate::workspace::{
        Command, Drag, Workspace,
        tests::{
            replace_test_terminal_stream, seed_test_terminal_follower, test_terminal_registration,
            with_test_native_input_workspace, with_test_workspace,
        },
    };
    use MouseButton::{Left, Middle, Right};
    use gpui_kit::{
        App, AppContext, ClipboardItem, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels,
        PlatformInput, Point, ScrollEvent, ScrollSource, TouchPhase, VisualTestContext, WindowHandle,
    };
    use serde_json::json;

    fn draw(workspace: WindowHandle<Workspace>, cx: &mut App) {
        cx.update_window(workspace.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
    }

    fn input(workspace: WindowHandle<Workspace>, cx: &mut App, events: impl IntoIterator<Item = PlatformInput>) {
        cx.update_window(workspace.into(), |_, window, cx| {
            for event in events {
                window.dispatch_event(event, cx);
            }
        })
        .unwrap();
    }

    fn down(button: MouseButton, position: Point<Pixels>, modifiers: Modifiers) -> PlatformInput {
        PlatformInput::MouseDown(MouseDownEvent { button, position, modifiers, click_count: 1, first_mouse: false })
    }

    fn up(button: MouseButton, position: Point<Pixels>, modifiers: Modifiers) -> PlatformInput {
        PlatformInput::MouseUp(MouseUpEvent { button, position, modifiers, click_count: 1 })
    }

    fn motion(position: Point<Pixels>, pressed_button: MouseButton, modifiers: Modifiers) -> PlatformInput {
        PlatformInput::MouseMove(MouseMoveEvent { position, pressed_button: Some(pressed_button), modifiers })
    }

    fn scroll(position: Point<Pixels>, x: f32, y: f32) -> PlatformInput {
        PlatformInput::Scroll(ScrollEvent {
            position,
            delta: ScrollDelta::Lines(point(x, y)),
            modifiers: Modifiers::default(),
            touch_phase: TouchPhase::Moved,
            source: ScrollSource::Pointer,
        })
    }

    fn tracking_panes(ws: &mut Workspace, mode: &[u8], split: bool) {
        let mut view = preview_view();
        let layer = &mut view["windows"][0]["layers"][0];
        layer["kind"] = json!("tiled");
        layer["layout"] = if split {
            json!({"split": {"direction": "horizontal", "ratio": 0.5,
                "before": {"block_id": "b1"}, "after": {"block_id": "b2"}}})
        } else {
            json!({"block_id": "b1"})
        };
        if split {
            let blocks = layer["blocks"].as_array_mut().unwrap();
            let mut second = blocks[0].clone();
            second["block_id"] = json!("b2");
            blocks.push(second);
        }
        preview_workspace_with_view(ws, mode, view);
        if split {
            install_test_mirror(ws, "b2", mouse_pane(mode));
        }
    }

    fn at(grid: GridView, col: f32) -> Point<Pixels> {
        grid.origin + point(grid.cell_w * col, grid.line_h * 1.5)
    }

    fn finger_scroll(
        cx: &mut VisualTestContext,
        position: Point<Pixels>,
        modifiers: Modifiers,
        phase: TouchPhase,
        x: f32,
        y: f32,
    ) {
        gpui_kit::with_finger_pointer_scroll(|| {
            cx.simulate_event(ScrollEvent {
                position,
                delta: ScrollDelta::Lines(point(x, y)),
                modifiers,
                touch_phase: phase,
                source: ScrollSource::Pointer,
            });
        });
    }

    #[test]
    fn sidebar_swipe_commits_once_and_returns_filter_focus() {
        with_test_native_input_workspace(
            module_path!(),
            "sidebar_swipe_commits_once_and_returns_filter_focus",
            |workspace, cx| {
                use TouchPhase::{Ended, Moved, Started};
                workspace
                    .update(cx, |ws, _, _| {
                        tracking_panes(ws, b"one\r\ntwo\r\nthree\r\nfour", false);
                        ws.settings.toolbar_layout = ToolbarLayout::Left;
                        ws.settings.smooth_terminal_resizing = false;
                        ws.sidebar_open = true;
                    })
                    .unwrap();
                cx.update(|window, cx| window.draw(cx).clear(cx));
                workspace
                    .update(cx, |ws, window, cx| {
                        ws.command_in(Command::FocusTabFilter, window, cx);
                        assert!(ws.sidebar_filter_focused(window, cx));
                    })
                    .unwrap();
                cx.update(|window, cx| window.draw(cx).clear(cx));
                let position = at(cx.read(|app| workspace.read(app).unwrap().surface.painted_grids["b1"]), 2.5);
                let plain = Modifiers::default();
                cx.simulate_event(gpui_kit::KeyDownEvent {
                    keystroke: gpui_kit::Keystroke::parse("shift").unwrap(),
                    is_held: false,
                    prefer_character_input: false,
                });
                finger_scroll(cx, position, plain, Started, -4.75, 0.0);
                assert!(cx.read(|app| workspace.read(app).unwrap().sidebar_open));
                finger_scroll(cx, position, plain, Moved, -0.25, 0.0);
                workspace
                    .update(cx, |ws, window, _| {
                        assert!(!ws.sidebar_open);
                        assert!(ws.surface.focus.is_focused(window));
                    })
                    .unwrap();
                cx.update(|window, cx| window.draw(cx).clear(cx));
                let position = at(cx.read(|app| workspace.read(app).unwrap().surface.painted_grids["b1"]), 2.5);
                let viewport = |cx: &App| {
                    let ws = workspace.read(cx).unwrap();
                    ws.terminals.get("b1").unwrap().pane.terminal().unwrap().scrollbar().unwrap().offset
                };
                let before = cx.read(viewport);
                finger_scroll(cx, position, plain, Moved, 12.0, -3.0);
                assert_eq!(cx.read(viewport), before, "a claimed tail must not scroll history");
                assert!(!cx.read(|app| workspace.read(app).unwrap().sidebar_open));
                finger_scroll(cx, position, plain, Ended, 0.0, 0.0);
                finger_scroll(cx, position, plain, Started, 5.0, 0.0);
                cx.read(|app| {
                    let ws = workspace.read(app).unwrap();
                    assert!(ws.sidebar_open);
                    assert!(ws.test_writes.take().is_empty());
                });
            },
        );
    }

    #[test]
    fn quick_terminal_passes_new_swipes_and_claimed_tails_to_terminal_history() {
        with_test_native_input_workspace(
            module_path!(),
            "quick_terminal_passes_new_swipes_and_claimed_tails_to_terminal_history",
            |workspace, cx| {
                use TouchPhase::{Ended, Moved, Started};
                let (_rt, _peer) = workspace
                    .update(cx, |ws, _, _| {
                        let peer = crate::workspace::tests::install_test_terminal_peer(ws);
                        tracking_panes(ws, &b"Lab line\r\n".repeat(200), false);
                        ws.settings.toolbar_layout = ToolbarLayout::Left;
                        ws.settings.sidebar_swipe = SidebarSwipeMode::Swipe;
                        ws.settings.trackpad_gestures = true;
                        ws.settings.smooth_scrolling = false;
                        ws.settings.smooth_terminal_resizing = false;
                        ws.sidebar_open = true;
                        peer
                    })
                    .unwrap();
                cx.update(|window, cx| window.draw(cx).clear(cx));
                let position = at(cx.read(|app| workspace.read(app).unwrap().surface.painted_grids["b1"]), 2.5);
                let plain = Modifiers::default();
                finger_scroll(cx, position, plain, Started, -4.0, 1.0);
                assert!(cx.read(|app| workspace.read(app).unwrap().sidebar_swipe.in_progress()));
                finger_scroll(cx, position, plain, Moved, -2.0, 1.0);
                cx.read(|app| {
                    let ws = workspace.read(app).unwrap();
                    assert!(!ws.sidebar_open);
                    assert!(ws.sidebar_swipe.in_progress());
                });

                // Keep the claimed stream to exercise capture as well as new-stream admission.
                workspace
                    .update(cx, |ws, _, _| {
                        crate::workspace::tests::pin_test_quick_tab(ws);
                        ws.sidebar_open = true;
                        assert!(ws.sidebar_swipe.in_progress());
                    })
                    .unwrap();
                let viewport = |app: &App| {
                    let ws = workspace.read(app).unwrap();
                    ws.terminals.get("b1").unwrap().pane.terminal().unwrap().scrollbar().unwrap().offset
                };
                let before_tail = cx.read(viewport);
                finger_scroll(cx, position, plain, Moved, -2.0, 1.0);
                assert_ne!(cx.read(viewport), before_tail, "an ineligible claimed tail must reach history");
                assert!(!cx.read(|app| workspace.read(app).unwrap().sidebar_swipe.in_progress()));
                finger_scroll(cx, position, plain, Ended, 0.0, 0.0);
                cx.update(|window, cx| window.draw(cx).clear(cx));
                let position = at(cx.read(|app| workspace.read(app).unwrap().surface.painted_grids["b1"]), 2.5);

                let before_swipe = cx.read(viewport);
                for (phase, x) in [(Started, -4.0), (Moved, -2.0)] {
                    finger_scroll(cx, position, plain, phase, x, 1.0);
                    cx.read(|app| {
                        let ws = workspace.read(app).unwrap();
                        assert!(ws.is_quick_terminal());
                        assert!(ws.sidebar_open);
                        assert!(!ws.sidebar_swipe.in_progress(), "compact chrome must not reserve a swipe");
                        assert!(ws.test_writes.take().is_empty());
                    });
                }
                assert_ne!(cx.read(viewport), before_swipe, "a new horizontal gesture must still scroll history");
                finger_scroll(cx, position, plain, Ended, 0.0, 0.0);
            },
        );
    }

    #[test]
    fn sidebar_swipe_ignores_a_hover_header_over_the_terminal_grid() {
        with_test_native_input_workspace(
            module_path!(),
            "sidebar_swipe_ignores_a_hover_header_over_the_terminal_grid",
            |workspace, cx| {
                workspace
                    .update(cx, |ws, _, _| {
                        tracking_panes(ws, b"plain", false);
                        ws.settings.toolbar_layout = ToolbarLayout::Left;
                        ws.settings.pane_headers = crate::settings::HeaderMode::Hover;
                        ws.settings.smooth_terminal_resizing = false;
                        ws.sidebar_open = true;
                    })
                    .unwrap();
                cx.update(|window, cx| window.draw(cx).clear(cx));
                let title = cx.read(|app| {
                    let ws = workspace.read(app).unwrap();
                    let grid = ws.surface.painted_grids["b1"];
                    let bar = crate::header::bar(ws.painted_bounds("b1").unwrap());
                    point(grid.origin.x + grid.cell_w * 8.5, bar.center().y)
                });
                let modifiers = Modifiers::default();
                cx.simulate_event(MouseMoveEvent { position: title, pressed_button: None, modifiers });
                cx.update(|window, cx| window.draw(cx).clear(cx));
                cx.read(|app| {
                    let ws = workspace.read(app).unwrap();
                    assert_eq!(ws.header_at(title).as_deref(), Some("b1"));
                    assert!(ws.button_at(title).is_none());
                    assert!(ws.surface.painted_grids["b1"].clip.contains(&title));
                });
                finger_scroll(cx, title, modifiers, TouchPhase::Started, -6.0, 0.0);
                assert!(cx.read(|app| workspace.read(app).unwrap().sidebar_open));
            },
        );
    }

    #[test]
    fn sidebar_swipe_preserves_report_remainders_and_uses_the_hit_or_captured_grid() {
        with_test_native_input_workspace(
            module_path!(),
            "sidebar_swipe_preserves_report_remainders_and_uses_the_hit_or_captured_grid",
            |workspace, cx| {
                use TouchPhase::{Ended, Moved, Started};
                let plain = Modifiers::default();
                let alt = Modifiers { alt: true, ..plain };
                let shift = Modifiers { shift: true, ..plain };
                for (mode, mods, captured) in [
                    (SidebarSwipeMode::Swipe, plain, false),
                    (SidebarSwipeMode::OptionSwipe, alt, false),
                    (SidebarSwipeMode::Swipe, shift, false),
                    (SidebarSwipeMode::OptionSwipe, alt, true),
                ] {
                    let check = |cx: &mut VisualTestContext, sidebar_swipe| {
                        workspace
                            .update(cx, |ws, _, _| {
                                tracking_panes(ws, b"plain", true);
                                install_test_mirror(ws, "b2", mouse_pane(b"\x1b[?1000h\x1b[?1006h"));
                                ws.reset_scrolling();
                                ws.settings.toolbar_layout = ToolbarLayout::Left;
                                ws.settings.smooth_terminal_resizing = false;
                                ws.settings.sidebar_swipe = sidebar_swipe;
                                ws.sidebar_open = false;
                            })
                            .unwrap();
                        cx.update(|window, cx| window.draw(cx).clear(cx));
                        let (left, right) = cx.read(|app| {
                            let ws = workspace.read(app).unwrap();
                            assert_eq!(ws.focused_block().as_deref(), Some("b1"));
                            (at(ws.surface.painted_grids["b1"], 2.5), at(ws.surface.painted_grids["b2"], 2.5))
                        });
                        let position = if captured {
                            cx.cx.update(|app| input(workspace, app, [down(Left, right, plain)]));
                            cx.read(|app| workspace.read(app).unwrap().test_writes.take());
                            left
                        } else {
                            right
                        };
                        finger_scroll(cx, position, mods, Started, 0.5, 0.0);
                        for (x, y) in [(2.5, 1.0), (3.0, -1.0), (-3.0, 0.0)] {
                            finger_scroll(cx, position, mods, Moved, x, y);
                        }
                        finger_scroll(cx, position, mods, Ended, 0.0, 0.0);
                        let writes = cx.read(|app| {
                            let ws = workspace.read(app).unwrap();
                            assert!(!ws.sidebar_open);
                            ws.test_writes.take()
                        });
                        assert!(!writes.is_empty());
                        assert!(writes.iter().all(|(block, _)| block == "b2"));
                        if captured {
                            cx.cx.update(|app| input(workspace, app, [up(Left, position, plain)]));
                            cx.read(|app| workspace.read(app).unwrap().test_writes.take());
                        }
                        writes
                    };
                    let enabled = check(cx, mode);
                    let disabled = check(cx, SidebarSwipeMode::Off);
                    assert_eq!(enabled, disabled);
                }
            },
        );
    }

    fn pixel_scroll(cx: &mut VisualTestContext, position: Point<Pixels>, phase: TouchPhase, dy: f32, finger: bool) {
        let event = ScrollEvent {
            position,
            delta: ScrollDelta::Pixels(point(px(0.0), px(dy))),
            modifiers: Modifiers::default(),
            touch_phase: phase,
            source: ScrollSource::Pointer,
        };
        if finger {
            gpui_kit::with_finger_pointer_scroll(|| cx.simulate_event(event));
        } else {
            cx.simulate_event(event);
        }
    }

    /// The scrollback offset and held fraction of "b1", and every byte the
    /// pane's program has been sent.
    fn view_and_bytes(workspace: WindowHandle<Workspace>, cx: &mut VisualTestContext) -> ((u64, u32), Vec<u8>) {
        cx.read(|app| {
            let ws = workspace.read(app).unwrap();
            let term = ws.terminals.get("b1").unwrap();
            let offset = term.pane.terminal().unwrap().scrollbar().unwrap().offset;
            let bytes = ws.test_writes.borrow().iter().flat_map(|(_, bytes)| bytes.clone()).collect();
            ((offset, term.fraction_bits()), bytes)
        })
    }

    /// Lets every timer a lift could have started run out, then checks that
    /// the view and the program's input stayed where the last event left them.
    fn assert_lift_is_inert(workspace: WindowHandle<Workspace>, cx: &mut VisualTestContext, position: Point<Pixels>) {
        let before = view_and_bytes(workspace, cx);
        pixel_scroll(cx, position, TouchPhase::Ended, 0.0, true);
        for _ in 0..40 {
            cx.executor().advance_clock(std::time::Duration::from_millis(16));
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
        }
        assert!(view_and_bytes(workspace, cx) == before, "a finger lift must not move the view or reach the program");
    }

    fn lift_workspace(workspace: WindowHandle<Workspace>, cx: &mut VisualTestContext, content: &[u8]) -> Point<Pixels> {
        workspace
            .update(cx, |ws, _, _| {
                tracking_panes(ws, content, false);
                ws.settings.smooth_scrolling = true;
                ws.settings.smooth_terminal_resizing = false;
            })
            .unwrap();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        at(cx.read(|app| workspace.read(app).unwrap().surface.painted_grids["b1"]), 2.5)
    }

    #[test]
    fn a_finger_lift_on_the_primary_screen_ends_the_scroll_where_the_finger_left_it() {
        with_test_native_input_workspace(
            module_path!(),
            "a_finger_lift_on_the_primary_screen_ends_the_scroll_where_the_finger_left_it",
            |workspace, cx| {
                let position = lift_workspace(workspace, cx, &b"Lab line\r\n".repeat(400));
                assert!(
                    cx.read(|app| workspace.read(app).unwrap().scroll_route_for("b1")) == Some(ScrollRoute::Precise)
                );
                let start = view_and_bytes(workspace, cx).0;
                for (phase, dy) in [(TouchPhase::Started, 21.0), (TouchPhase::Moved, 23.0), (TouchPhase::Moved, 27.0)] {
                    pixel_scroll(cx, position, phase, dy, true);
                }
                let moved = view_and_bytes(workspace, cx);
                assert!(moved.0 != start, "the finger's own motion scrolls");
                assert!(moved.1.is_empty());
                assert_lift_is_inert(workspace, cx, position);
                // A second lift, as from a cancelled stream, is just as inert.
                assert_lift_is_inert(workspace, cx, position);
            },
        );
    }

    fn lift_after_reports(name: &'static str, mode: &'static [u8]) {
        with_test_native_input_workspace(module_path!(), name, move |workspace, cx| {
            let position = lift_workspace(workspace, cx, mode);
            assert!(cx.read(|app| workspace.read(app).unwrap().scroll_route_for("b1")) != Some(ScrollRoute::Precise));
            for (phase, dy) in [(TouchPhase::Started, 60.0), (TouchPhase::Moved, 60.0), (TouchPhase::Moved, 60.0)] {
                pixel_scroll(cx, position, phase, dy, true);
            }
            assert!(!view_and_bytes(workspace, cx).1.is_empty(), "the program that asked for the wheel receives it");
            assert_lift_is_inert(workspace, cx, position);
        });
    }

    #[test]
    fn a_finger_lift_leaves_alternate_screen_arrows_to_the_finger() {
        lift_after_reports("a_finger_lift_leaves_alternate_screen_arrows_to_the_finger", b"\x1b[?1049h\x1b[?1007h");
    }

    #[test]
    fn a_finger_lift_leaves_mouse_reports_to_the_finger() {
        lift_after_reports("a_finger_lift_leaves_mouse_reports_to_the_finger", b"\x1b[?1000h\x1b[?1006h");
    }

    #[test]
    fn a_discrete_wheel_stops_with_its_last_notch() {
        with_test_native_input_workspace(
            module_path!(),
            "a_discrete_wheel_stops_with_its_last_notch",
            |workspace, cx| {
                let position = lift_workspace(workspace, cx, &b"Lab line\r\n".repeat(400));
                let start = view_and_bytes(workspace, cx).0;
                for _ in 0..3 {
                    cx.simulate_event(ScrollEvent {
                        position,
                        delta: ScrollDelta::Lines(point(0.0, 1.0)),
                        modifiers: Modifiers::default(),
                        touch_phase: TouchPhase::Moved,
                        source: ScrollSource::Pointer,
                    });
                }
                let landed = view_and_bytes(workspace, cx);
                assert!(landed.0 != start);
                for _ in 0..40 {
                    cx.executor().advance_clock(std::time::Duration::from_millis(16));
                    cx.run_until_parked();
                    cx.update(|window, cx| window.draw(cx).clear(cx));
                }
                assert!(view_and_bytes(workspace, cx) == landed);
            },
        );
    }

    #[test]
    fn a_horizontal_swipe_and_its_lift_leave_the_view_and_the_program_alone() {
        with_test_native_input_workspace(
            module_path!(),
            "a_horizontal_swipe_and_its_lift_leave_the_view_and_the_program_alone",
            |workspace, cx| {
                use TouchPhase::{Ended, Moved, Started};
                lift_workspace(workspace, cx, &b"Lab line\r\n".repeat(400));
                workspace
                    .update(cx, |ws, _, _| {
                        ws.settings.toolbar_layout = ToolbarLayout::Left;
                        ws.settings.sidebar_swipe = SidebarSwipeMode::Swipe;
                        ws.settings.trackpad_gestures = true;
                        ws.sidebar_open = true;
                    })
                    .unwrap();
                cx.update(|window, cx| window.draw(cx).clear(cx));
                // The sidebar moved the pane.
                let position = at(cx.read(|app| workspace.read(app).unwrap().surface.painted_grids["b1"]), 2.5);
                let plain = Modifiers::default();
                let start = view_and_bytes(workspace, cx);
                finger_scroll(cx, position, plain, Started, -4.75, 0.0);
                finger_scroll(cx, position, plain, Moved, -0.25, 0.0);
                assert!(!cx.read(|app| workspace.read(app).unwrap().sidebar_open));
                finger_scroll(cx, position, plain, Moved, -20.0, 0.0);
                finger_scroll(cx, position, plain, Ended, 0.0, 0.0);
                for _ in 0..40 {
                    cx.executor().advance_clock(std::time::Duration::from_millis(16));
                    cx.run_until_parked();
                    cx.update(|window, cx| window.draw(cx).clear(cx));
                }
                assert!(view_and_bytes(workspace, cx) == start);
                assert!(!cx.read(|app| workspace.read(app).unwrap().sidebar_open));
            },
        );
    }

    fn assert_reports<const N: usize>(ws: &Workspace, reports: [&str; N]) {
        assert_eq!(ws.test_writes.take(), reports.map(|s| ("b1".to_owned(), s.as_bytes().to_vec())));
    }

    fn ctrl_hover(workspace: WindowHandle<Workspace>, cx: &mut App, position: Point<Pixels>) {
        let modifiers = Modifiers { control: true, ..Default::default() };
        input(workspace, cx, [PlatformInput::MouseMove(MouseMoveEvent { position, pressed_button: None, modifiers })]);
    }

    fn painted_site(workspace: WindowHandle<Workspace>, cx: &mut App) -> Option<gpui_kit::SharedString> {
        crate::link_hint::PAINTED_SITE.take();
        draw(workspace, cx);
        crate::link_hint::PAINTED_SITE.take()
    }

    fn with_hover_workspace(name: &str, test: impl FnOnce(WindowHandle<Workspace>, &mut App) + 'static) {
        crate::workspace::tests::with_test_workspace_using(module_path!(), name, true, test);
    }

    #[test]
    fn site_hint_requires_the_complete_wrapped_url() {
        with_hover_workspace("site_hint_requires_the_complete_wrapped_url", |workspace, cx| {
            workspace
                .update(cx, |ws, _, _| {
                    tracking_panes(ws, b"one\r\ntwo\r\n        https://user@real.example/a", false);
                })
                .unwrap();
            draw(workspace, cx);
            let grid = workspace.read(cx).unwrap().surface.painted_grids["b1"];
            ctrl_hover(workspace, cx, at(grid, 10.5));
            assert_eq!(painted_site(workspace, cx).as_deref(), Some("https://real.example"));

            workspace
                .update(cx, |ws, _, _| {
                    let mut term = ws.terminals.present("b1").unwrap();
                    term.scroll_rows(-1);
                    term.refresh();
                })
                .unwrap();
            draw(workspace, cx);
            let grid = workspace.read(cx).unwrap().surface.painted_grids["b1"];
            ctrl_hover(workspace, cx, at(grid, 10.5) + point(px(0.0), grid.line_h));
            assert_eq!(painted_site(workspace, cx), None);
        });
    }

    #[test]
    fn scroll_end_preserves_hover_selection_and_viewport() {
        with_hover_workspace("scroll_end_preserves_hover_selection_and_viewport", |workspace, cx| {
            workspace.update(cx, |ws, _, _| tracking_panes(ws, b"\r\nhttps://a.invalid/x", false)).unwrap();
            draw(workspace, cx);
            let position = at(workspace.read(cx).unwrap().surface.painted_grids["b1"], 2.5);
            ctrl_hover(workspace, cx, position);
            assert_eq!(painted_site(workspace, cx).as_deref(), Some("https://a.invalid"));
            let (selection, view) = workspace
                .update(cx, |ws, _, _| {
                    let mut term = ws.terminals.present("b1").unwrap();
                    assert!(term.select_all());
                    (term.pane.selection_text().unwrap(), term.view_stamp().unwrap())
                })
                .unwrap();
            for delta in [ScrollDelta::Lines(point(0.0, 0.0)), ScrollDelta::Pixels(point(Pixels::ZERO, Pixels::ZERO))] {
                input(
                    workspace,
                    cx,
                    [PlatformInput::Scroll(ScrollEvent {
                        position,
                        delta,
                        modifiers: Modifiers { control: true, ..Default::default() },
                        touch_phase: TouchPhase::Ended,
                        source: ScrollSource::Pointer,
                    })],
                );
                let ws = workspace.read(cx).unwrap();
                let term = ws.terminals.get("b1").unwrap();
                assert_eq!(term.pane.selection_text().as_deref(), Some(selection.as_str()));
                assert_eq!(term.view_stamp(), Some(view));
                assert!(ws.surface.hovered_link.is_some());
                assert!(ws.test_writes.borrow().is_empty());
            }
        });
    }

    #[test]
    fn site_hint_hides_for_activity_dropdown_but_not_sidebar() {
        with_hover_workspace("site_hint_hides_for_activity_dropdown_but_not_sidebar", |workspace, cx| {
            use crate::settings::ToolbarLayout;
            use gpui_kit::{KeyDownEvent, Keystroke};

            workspace
                .update(cx, |ws, _, _| {
                    tracking_panes(ws, b"\r\nhttps://a.invalid/x", false);
                    ws.settings.toolbar_layout = ToolbarLayout::Above;
                    // The fixed-size mirror cannot acknowledge the sidebar's resize.
                    ws.settings.smooth_terminal_resizing = false;
                })
                .unwrap();
            draw(workspace, cx);
            let grid = workspace.read(cx).unwrap().surface.painted_grids["b1"];
            let position = at(grid, 2.5);
            ctrl_hover(workspace, cx, position);
            assert_eq!(painted_site(workspace, cx).as_deref(), Some("https://a.invalid"));
            input(
                workspace,
                cx,
                [PlatformInput::KeyDown(KeyDownEvent {
                    keystroke: Keystroke::parse("ctrl-shift-.").unwrap(),
                    is_held: false,
                    prefer_character_input: false,
                })],
            );
            assert!(workspace.read(cx).unwrap().activity_panel.is_some());
            assert_eq!(painted_site(workspace, cx), None);

            workspace
                .update(cx, |ws, window, cx| {
                    ws.settings.toolbar_layout = ToolbarLayout::Left;
                    ws.toggle_activity(window, cx);
                })
                .unwrap();
            draw(workspace, cx);
            let ws = workspace.read(cx).unwrap();
            assert!(ws.activity_sidebar && ws.sidebar_open && ws.activity_panel.is_none());
            let position = at(ws.surface.painted_grids["b1"], 2.5);
            ctrl_hover(workspace, cx, position);
            assert_eq!(painted_site(workspace, cx).as_deref(), Some("https://a.invalid"));
        });
    }

    #[test]
    fn site_hint_does_not_reach_through_a_split_floats_divider() {
        with_hover_workspace("site_hint_does_not_reach_through_a_split_floats_divider", |workspace, cx| {
            workspace
                .update(cx, |ws, _, _| {
                    tracking_panes(ws, b"\r\nhttps://a.example/x", false);
                })
                .unwrap();
            draw(workspace, cx);
            let grid = workspace.read(cx).unwrap().surface.painted_grids["b1"];
            let position = at(grid, 18.0);
            ctrl_hover(workspace, cx, position);
            assert_eq!(painted_site(workspace, cx).as_deref(), Some("https://a.example"));

            workspace
                .update(cx, |ws, _, _| {
                    let area = ws.surface.stage_area;
                    let x = ((at(grid, 18.0).x - area.left()) / area.size.width).clamp(0.0, 1.0);
                    let mut view = ws.snapshot().raw().clone();
                    view["windows"][0]["layers"].as_array_mut().unwrap().push(json!({
                        "layer_id": "float", "kind": "floating", "bounds": [0.0, 0.0, x * 2.0, 0.5],
                        "layout": {"split": {"direction": "horizontal", "ratio": 0.5,
                            "before": {"block_id": "f1"}, "after": {"block_id": "f2"}}},
                        "blocks": [{"block_id": "f1", "flavor": "com.superlogical.terminal.shell"},
                                   {"block_id": "f2", "flavor": "com.superlogical.terminal.shell"}]
                    }));
                    ws.on_view(view);
                })
                .unwrap();
            draw(workspace, cx);
            let ws = workspace.read(cx).unwrap();
            let divider = ws.surface.placement.dividers.iter().find(|d| d.before == "f1").unwrap();
            assert!(divider.bounds.contains(&position));
            assert_eq!(painted_site(workspace, cx), None);
        });
    }

    #[test]
    fn normal_click_releases_after_switch_to_drag_reporting() {
        with_test_workspace(module_path!(), "normal_click_releases_after_switch_to_drag_reporting", |workspace, cx| {
            workspace.update(cx, |ws, _, _| tracking_panes(ws, b"\x1b[?1000h\x1b[?1006h", false)).unwrap();
            draw(workspace, cx);
            let position = at(workspace.read(cx).unwrap().surface.painted_grids["b1"], 2.5);
            let mods = Modifiers::default();
            input(workspace, cx, [down(Left, position, mods)]);
            assert_reports(workspace.read(cx).unwrap(), ["\x1b[<0;3;2M"]);
            workspace
                .update(cx, |ws, _, _| {
                    feed_test_terminal(ws, "b1", b"\x1b[?1000l\x1b[?1002h");
                })
                .unwrap();
            input(workspace, cx, [up(Left, position, mods)]);
            assert_reports(workspace.read(cx).unwrap(), ["\x1b[<0;3;2m"]);
        });
    }

    #[test]
    fn overlapping_buttons_report_matching_releases_and_motion() {
        with_test_workspace(
            module_path!(),
            "overlapping_buttons_report_matching_releases_and_motion",
            |workspace, cx| {
                workspace
                    .update(cx, |ws, _, _| {
                        tracking_panes(ws, b"\x1b[?1002h\x1b[?1006h", false);
                    })
                    .unwrap();
                draw(workspace, cx);
                let grid = workspace.read(cx).unwrap().surface.painted_grids["b1"];
                let (start, moved, later) = (at(grid, 2.5), at(grid, 4.5), at(grid, 6.5));
                let mods = Modifiers::default();
                for (first_up, last_up, expected) in [
                    (Left, Middle, ["\x1b[<0;5;2m", "\x1b[<33;7;2M", "\x1b[<1;7;2m"]),
                    (Middle, Left, ["\x1b[<1;5;2m", "\x1b[<32;7;2M", "\x1b[<0;7;2m"]),
                ] {
                    input(
                        workspace,
                        cx,
                        [
                            down(Left, start, mods),
                            down(Middle, start, mods),
                            motion(moved, Middle, mods),
                            up(first_up, moved, mods),
                            motion(later, last_up, mods),
                            up(last_up, later, mods),
                        ],
                    );
                    let ws = workspace.read(cx).unwrap();
                    let [first, moved, last] = expected;
                    assert_reports(ws, ["\x1b[<0;3;2M", "\x1b[<1;3;2M", "\x1b[<32;5;2M", first, moved, last]);
                    assert!(ws.surface.drag.is_none());
                }
            },
        );
    }

    #[test]
    fn fractional_paint_cannot_select_on_a_same_id_replacement() {
        with_test_workspace(
            module_path!(),
            "fractional_paint_cannot_select_on_a_same_id_replacement",
            |workspace, cx| {
                workspace
                    .update(cx, |ws, _, _| {
                        let output = [b"history\r\n".repeat(20), b"abcdef\r\nend".to_vec()].concat();
                        tracking_panes(ws, &output, false);
                        seed_test_terminal_follower(ws, "b1");
                        ws.settings.smooth_scrolling = true;
                        ws.settings.copy_on_select = false;
                    })
                    .unwrap();
                draw(workspace, cx);
                let ws = workspace.read(cx).unwrap();
                let registration = test_terminal_registration(ws, "b1");
                assert!(registration.2.is_some());
                let grid = ws.surface.painted_grids["b1"];
                let (start, end) = (at(grid, 0.5), at(grid, 4.5));
                let mods = Modifiers::default();
                input(workspace, cx, [down(Left, start, mods), motion(end, Left, mods), up(Left, end, mods)]);
                let ws = workspace.read(cx).unwrap();
                assert_eq!(ws.terminals.get("b1").unwrap().pane.selection_text().as_deref(), Some("abcde"));
                assert!(ws.surface.drag.is_none());
                assert_eq!(test_terminal_registration(ws, "b1"), registration);

                input(workspace, cx, [scroll(start, 0.0, 0.5)]);
                draw(workspace, cx);
                let ws = workspace.read(cx).unwrap();
                let painted = ws.surface.painted_grids["b1"];
                assert_eq!(painted.fraction, 0.5);
                assert!(painted.hit_cell(ws.terminals.get("b1").unwrap(), start).is_some());
                assert!(ws.test_writes.borrow().is_empty());
                assert_eq!(test_terminal_registration(ws, "b1"), registration);

                let replacement = workspace
                    .update(cx, |ws, _, _| {
                        // Keep the paint to exercise the identity check rather than Open's paint invalidation.
                        let output = [b"history\r\n".repeat(20), b"uvwxyz\r\nend".to_vec()].concat();
                        install_test_mirror(ws, "b1", mouse_pane(&output));
                        let mut replacement = ws.terminals.present("b1").unwrap();
                        replacement.smooth_scroll(0.5);
                        replacement.refresh();
                        let stamp = replacement.view_stamp().unwrap();
                        let old = painted.stamp.unwrap();
                        assert_eq!((stamp.top, stamp.fraction()), (old.top, old.fraction()));
                        assert!(!stamp.same_screen_geometry(old));
                        stamp
                    })
                    .unwrap();
                assert_eq!(workspace.read(cx).unwrap().surface.painted_grids["b1"].stamp, painted.stamp);
                input(workspace, cx, [down(Left, start, mods), motion(end, Left, mods), up(Left, end, mods)]);
                let ws = workspace.read(cx).unwrap();
                assert!(ws.surface.drag.is_none());
                assert!(ws.terminals.get("b1").unwrap().pane.selection_text().is_none());
                assert_eq!(ws.terminals.get("b1").unwrap().view_stamp(), Some(replacement));
                assert!(ws.test_writes.borrow().is_empty());
                assert_eq!(test_terminal_registration(ws, "b1"), registration);

                input(workspace, cx, [scroll(start, 0.0, -0.5)]);
                draw(workspace, cx);
                input(workspace, cx, [down(Left, start, mods), motion(end, Left, mods), up(Left, end, mods)]);
                let ws = workspace.read(cx).unwrap();
                assert_eq!(ws.terminals.get("b1").unwrap().pane.selection_text().as_deref(), Some("uvwxy"));
                assert_eq!(test_terminal_registration(ws, "b1"), registration);
            },
        );
    }

    #[test]
    fn captures_one_pane_until_the_stream_is_replaced() {
        with_test_workspace(module_path!(), "captures_one_pane_until_the_stream_is_replaced", |workspace, cx| {
            let mode = b"\x1b[?1003h\x1b[?1006h";
            workspace
                .update(cx, |ws, _, _| {
                    tracking_panes(ws, mode, true);
                    seed_test_terminal_follower(ws, "b1");
                    ws.settings.right_click_menu = true;
                })
                .unwrap();
            draw(workspace, cx);
            let ws = workspace.read(cx).unwrap();
            let registration = test_terminal_registration(ws, "b1");
            assert!(registration.2.is_some());
            let (left_grid, right_grid) = (ws.surface.painted_grids["b1"], ws.surface.painted_grids["b2"]);
            let (left, right, moved) = (at(left_grid, 2.5), at(right_grid, 2.5), at(left_grid, 4.5));
            let plain = Modifiers::default();
            let shift = Modifiers { shift: true, ..plain };
            input(
                workspace,
                cx,
                [
                    down(Left, left, plain),
                    up(Middle, right, plain),
                    down(Middle, right, plain),
                    down(Right, right, shift),
                ],
            );
            let ws = workspace.read(cx).unwrap();
            assert_eq!(ws.focused_block().as_deref(), Some("b1"));
            assert!(matches!(&ws.surface.drag, Some(Drag::Report { block, .. }) if block == "b1"));
            assert!(ws.resize_preview_blocked("b1", None));
            assert!(!ws.resize_preview_blocked("b2", None));
            assert_reports(ws, ["\x1b[<0;3;2M", "\x1b[<1;20;2M", "\x1b[<2;20;2M"]);
            input(
                workspace,
                cx,
                [
                    motion(moved, Right, shift),
                    up(Left, moved, plain),
                    motion(left, Middle, shift),
                    up(Right, left, shift),
                    motion(moved, Middle, shift),
                ],
            );
            let ws = workspace.read(cx).unwrap();
            assert_reports(ws, ["\x1b[<36;5;2M", "\x1b[<0;5;2m", "\x1b[<34;3;2M", "\x1b[<2;3;2m", "\x1b[<37;5;2M"]);
            assert_eq!(test_terminal_registration(ws, "b1"), registration);

            let replacement = workspace
                .update(cx, |ws, _, _| {
                    let next = mouse_term(mode);
                    let snapshot = ghostty_vt::snapshot::encode(next.pane.terminal().unwrap()).unwrap();
                    replace_test_terminal_stream(ws, "b1", snapshot.to_vec());
                    assert!(ws.terminals.get("b1").unwrap().pane.mouse_tracking());
                    test_terminal_registration(ws, "b1")
                })
                .unwrap();
            assert_eq!((replacement.0, replacement.1), (registration.0, registration.1));
            assert!(replacement.2.is_some());
            assert_ne!(replacement.2, registration.2);
            draw(workspace, cx);
            input(workspace, cx, [up(Middle, left, plain)]);
            let ws = workspace.read(cx).unwrap();
            assert_reports(ws, []);
            assert!(!ws.resize_preview_blocked("b1", None));
            assert_eq!(test_terminal_registration(ws, "b1"), replacement);
            input(workspace, cx, [down(Left, left, plain), up(Left, left, plain)]);
            let ws = workspace.read(cx).unwrap();
            assert_reports(ws, ["\x1b[<0;3;2M", "\x1b[<0;3;2m"]);
            assert_eq!(test_terminal_registration(ws, "b1"), replacement);
        });
    }

    #[test]
    fn captured_wheel_uses_the_press_pane_grid_and_remainder() {
        with_test_workspace(
            module_path!(),
            "captured_wheel_uses_the_press_pane_grid_and_remainder",
            |workspace, cx| {
                workspace.update(cx, |ws, _, _| tracking_panes(ws, b"\x1b[?1000h\x1b[?1006h", true)).unwrap();
                draw(workspace, cx);
                let ws = workspace.read(cx).unwrap();
                let (left, right) = (at(ws.surface.painted_grids["b1"], 2.5), at(ws.surface.painted_grids["b2"], 2.5));
                let plain = Modifiers::default();
                input(
                    workspace,
                    cx,
                    [
                        scroll(left, 0.5, 0.0),
                        down(Left, left, plain),
                        motion(right, Left, plain),
                        scroll(right, 2.5, 3.0),
                        up(Left, right, plain),
                    ],
                );
                let ws = workspace.read(cx).unwrap();
                assert_reports(
                    ws,
                    ["\x1b[<0;3;2M", "\x1b[<64;20;2M\x1b[<64;20;2M\x1b[<64;20;2M\x1b[<66;20;2M", "\x1b[<0;20;2m"],
                );
                assert!(ws.surface.drag.is_none(), "wheel buttons do not extend the gesture");
                input(workspace, cx, [scroll(right, 3.0, 0.0)]);
                assert_eq!(workspace.read(cx).unwrap().test_writes.take(), [("b2".into(), b"\x1b[<66;3;2M".to_vec())]);
            },
        );
    }

    #[test]
    fn local_selection_and_middle_reports_survive_either_release_order() {
        with_test_workspace(
            module_path!(),
            "local_selection_and_middle_reports_survive_either_release_order",
            |workspace, cx| {
                workspace
                    .update(cx, |ws, _, _| {
                        tracking_panes(ws, b"\x1b[?1000h\x1b[?1006habcdefghijk", false);
                        ws.settings.copy_on_select = false;
                    })
                    .unwrap();
                draw(workspace, cx);
                let grid = workspace.read(cx).unwrap().surface.painted_grids["b1"];
                let at = |col| grid.origin + point(grid.cell_w * col, grid.line_h * 0.5);
                let plain = Modifiers::default();
                let shift = Modifiers { shift: true, ..plain };
                for first in [Left, Middle] {
                    let last = if first == Left { Middle } else { Left };
                    input(
                        workspace,
                        cx,
                        [
                            down(Left, at(0.5), shift),
                            down(Middle, at(2.5), plain),
                            motion(at(5.5), Middle, plain),
                            up(first, at(5.5), plain),
                            up(last, at(5.5), plain),
                        ],
                    );
                    let ws = workspace.read(cx).unwrap();
                    assert_reports(ws, ["\x1b[<1;3;1M", "\x1b[<1;6;1m"]);
                    assert!(ws.surface.drag.is_none());
                    assert!(
                        ws.terminals
                            .get("b1")
                            .unwrap()
                            .pane
                            .selection_text()
                            .is_some_and(|text| text.starts_with("abcde"))
                    );
                }
            },
        );
    }

    #[test]
    fn link_gestures_open_only_complete_targets() {
        use crate::{
            links::OPEN_LOG_ENV,
            settings::{CustomSchemes, LinkHandling, Settings},
        };

        crate::workspace::tests::with_test_clipboard_workspace_configured(
            module_path!(),
            "link_gestures_open_only_complete_targets",
            |child, home| {
                child.env(OPEN_LOG_ENV, home.join("open.log"));
            },
            |workspace, app| {
                let log = std::env::var_os(OPEN_LOG_ENV).unwrap();
                let cut_start = b"https://outer.test/xhttps://inner.test/a https://side.test/a\r\nend";
                let cut_end = b"first\r\nsecond\r\n       https://a.io/path\r\nend";
                let custom = b"first\r\nsecond\r\n        x-app://a.io/path\r\nend";
                Settings::update_committed(|s| s.custom_schemes = CustomSchemes::AlwaysOpen).unwrap();
                let osc8 = b"first\r\nsecond\r\n\x1b]8;;https://target.test/path\x1b\\a label that continues offscreen\x1b]8;;\x1b\\";
                for mode in [LinkHandling::CtrlClick, LinkHandling::Click] {
                    for (bytes, offset, cell, expected) in [
                        (cut_start.as_slice(), 0, (2, 0), None),
                        (cut_start.as_slice(), 0, (4, 1), Some("https://side.test/a\n")),
                        (cut_end.as_slice(), -2, (9, 2), None),
                        (custom.as_slice(), -2, (9, 2), None),
                        (custom.as_slice(), 0, (9, 0), Some("x-app://a.io/path\n")),
                        (osc8.as_slice(), -1, (2, 2), Some("https://target.test/path\n")),
                    ] {
                        app.update(|cx| {
                            workspace
                                .update(cx, |ws, _, _| {
                                    tracking_panes(ws, bytes, false);
                                    ws.settings.link_handling = mode;
                                    ws.surface.opened_link = None;
                                    if offset != 0 {
                                        ws.terminals.present("b1").unwrap().scroll_rows(offset);
                                    }
                                })
                                .unwrap();
                            draw(workspace, cx);
                            let grid = workspace.read(cx).unwrap().surface.painted_grids["b1"];
                            let pos = grid.origin
                                + point(grid.cell_w * (cell.0 as f32 + 0.5), grid.line_h * (cell.1 as f32 + 0.5));
                            let modifiers =
                                Modifiers { control: mode == LinkHandling::CtrlClick, ..Default::default() };
                            input(workspace, cx, [down(Left, pos, modifiers)]);
                            let pressed = expected.filter(|_| mode == LinkHandling::CtrlClick);
                            assert_eq!(
                                std::fs::read_to_string(&log).ok().as_deref(),
                                pressed,
                                "{mode:?} {cell:?} after press"
                            );
                            if expected.is_none() {
                                assert!(matches!(workspace.read(cx).unwrap().surface.drag, Some(Drag::Select(_))));
                            }
                            input(workspace, cx, [up(Left, pos, modifiers)]);
                            assert_eq!(
                                std::fs::read_to_string(&log).ok().as_deref(),
                                expected,
                                "{mode:?} {cell:?} after release"
                            );
                            assert!(workspace.read(cx).unwrap().pending_terminal_link.is_none());
                            if expected.is_some() {
                                std::fs::remove_file(&log).unwrap();
                            }
                        });
                    }
                }
            },
        );
    }

    #[test]
    fn only_a_complete_remote_loopback_gesture_can_forward() {
        use crate::{settings::LinkHandling, workspace::tests::with_terminal_forward_fixture};

        with_terminal_forward_fixture(
            module_path!(),
            "only_a_complete_remote_loopback_gesture_can_forward",
            "https://fixture.invalid",
            "30",
            |f| {
                f.allow_terminal_display_traffic();
                let workspace = f.window;
                let setup = |app: &mut gpui_kit::TestApp, bytes: &[u8], mode, offset, col, row| {
                    app.update(|cx| {
                        workspace
                            .update(cx, |ws, _, _| {
                                tracking_panes(ws, bytes, false);
                                seed_test_terminal_follower(ws, "b1");
                                ws.settings.link_handling = mode;
                                ws.settings.copy_on_select = false;
                                ws.surface.opened_link = None;
                                if offset != 0 {
                                    ws.terminals.present("b1").unwrap().scroll_rows(offset);
                                }
                            })
                            .unwrap();
                        draw(workspace, cx);
                        let grid = workspace.read(cx).unwrap().surface.painted_grids["b1"];
                        grid.origin + point(grid.cell_w * col, grid.line_h * row)
                    })
                };
                let gesture = |app: &mut gpui_kit::TestApp, pos, modifiers, press| {
                    app.update(|cx| {
                        input(
                            workspace,
                            cx,
                            [if press { down(Left, pos, modifiers) } else { up(Left, pos, modifiers) }],
                        )
                    });
                };
                let control = Modifiers { control: true, ..Default::default() };
                let plain = Modifiers::default();
                let wrapped = b"go http://localhost:54321/check";
                let clipped = b"first\r\nsecond\r\n       http://localhost:54321/clipped\r\nend";

                let pos = setup(f.app, wrapped, LinkHandling::Off, 0, 2.5, 1.5);
                gesture(f.app, pos, control, true);
                gesture(f.app, pos, control, false);
                f.quiet(0, 0);

                let pos = setup(f.app, clipped, LinkHandling::CtrlClick, -2, 9.5, 2.5);
                gesture(f.app, pos, control, true);
                gesture(f.app, pos, control, false);
                f.quiet(0, 0);

                let scrolled = b"first\r\nsecond\r\nhttp://localhost:54321/stale\r\nend";
                let pos = setup(f.app, scrolled, LinkHandling::Click, 0, 2.5, 0.5);
                gesture(f.app, pos, plain, true);
                f.app.update(|cx| {
                    workspace
                        .update(cx, |ws, _, _| {
                            assert!(matches!(&ws.surface.drag, Some(Drag::Select(drag)) if drag.click.is_some()));
                            let mut term = ws.terminals.present("b1").unwrap();
                            term.smooth_scroll(1.75);
                            assert!(term.view_stamp().unwrap().fractional());
                        })
                        .unwrap()
                });
                gesture(f.app, pos, plain, false);
                f.quiet(0, 0);

                let pos = setup(f.app, wrapped, LinkHandling::Click, 0, 2.5, 1.5);
                f.quiet(0, 0);
                gesture(f.app, pos, control, true);
                let new = f.dial();
                f.answer(&new, json!({"block_id": "block:gesture"}));
                assert_eq!(f.wait_for_handoff(0).path(), "/check");
                gesture(f.app, pos, control, false);
                f.quiet(1, 1);

                let osc8 = b"\x1b]8;;https://localhost:54321/osc8\x1b\\http://label.invalid/a\x1b]8;;\x1b\\";
                let pos = setup(f.app, osc8, LinkHandling::Click, 0, 2.5, 0.5);
                gesture(f.app, pos, plain, true);
                f.quiet(1, 1);
                gesture(f.app, pos, plain, false);
                let url = f.wait_for_handoff(1);
                assert_eq!((url.scheme(), url.path()), ("https", "/osc8"));
                f.quiet(2, 1);
            },
        );
    }

    #[test]
    fn fractional_scroll_between_press_and_release_cannot_open_a_link() {
        use crate::{links::OPEN_LOG_ENV, settings::LinkHandling};

        crate::workspace::tests::with_test_clipboard_workspace_configured(
            module_path!(),
            "fractional_scroll_between_press_and_release_cannot_open_a_link",
            |child, home| {
                child.env(OPEN_LOG_ENV, home.join("open.log"));
            },
            |workspace, app| {
                app.update(|cx| {
                    workspace
                        .update(cx, |ws, _, _| {
                            tracking_panes(
                                ws,
                                b"first\r\nsecond\r\nhttps://a.io/path/to/the/destination\r\nend",
                                false,
                            );
                            ws.settings.link_handling = LinkHandling::Click;
                        })
                        .unwrap();
                    draw(workspace, cx);
                    let grid = workspace.read(cx).unwrap().surface.painted_grids["b1"];
                    let pos = grid.origin + point(grid.cell_w * 2.5, grid.line_h * 0.5);
                    let modifiers = Modifiers::default();
                    input(workspace, cx, [down(Left, pos, modifiers)]);
                    let ws = workspace.read(cx).unwrap();
                    assert!(matches!(&ws.surface.drag, Some(Drag::Select(drag)) if drag.click.is_some()));
                    workspace
                        .update(cx, |ws, _, _| {
                            let mut term = ws.terminals.present("b1").unwrap();
                            term.smooth_scroll(1.75);
                            assert!(term.view_stamp().unwrap().fractional());
                        })
                        .unwrap();
                    // Release can arrive before a frame aligns the selection to whole rows.
                    input(workspace, cx, [up(Left, pos, modifiers)]);
                    assert!(!std::path::Path::new(&std::env::var_os(OPEN_LOG_ENV).unwrap()).exists());
                    assert!(workspace.read(cx).unwrap().pending_terminal_link.is_none());
                })
            },
        );
    }

    #[test]
    fn selection_release_and_explicit_copy_have_separate_feedback() {
        use crate::motion::Style;

        crate::workspace::tests::with_test_workspace_using(
            module_path!(),
            "selection_release_and_explicit_copy_have_separate_feedback",
            true,
            |workspace, cx| {
                workspace.update(cx, |ws, _, _| tracking_panes(ws, b"\r\nabcdef", false)).unwrap();
                draw(workspace, cx);
                let grid = workspace.read(cx).unwrap().surface.painted_grids["b1"];
                let (start, end) = (at(grid, 0.5), at(grid, 4.5));
                let modifiers = Modifiers::default();
                let clipboard = |cx: &App| cx.read_from_clipboard().and_then(|item| item.text()).unwrap();
                for (auto_copy, animation, style) in [
                    (true, true, Style::Natural),
                    (true, false, Style::Natural),
                    (false, true, Style::Snappy),
                    (false, false, Style::Snappy),
                    (true, true, Style::Off),
                    (false, true, Style::Off),
                ] {
                    let sweep = animation && style != Style::Off;
                    workspace
                        .update(cx, |ws, _, _| {
                            ws.settings.copy_on_select = auto_copy;
                            ws.settings.copy_animation = animation;
                            ws.motion = style;
                            ws.chip = None;
                            ws.shine = None;
                        })
                        .unwrap();
                    cx.write_to_clipboard(ClipboardItem::new_string("untouched".into()));
                    input(workspace, cx, [down(Left, start, modifiers), motion(end, Left, modifiers)]);
                    input(workspace, cx, [up(Left, end, modifiers)]);
                    let ws = workspace.read(cx).unwrap();
                    let selected = ws.terminals.get("b1").unwrap().pane.selection_text().unwrap();
                    assert!(selected.starts_with("abcd"));
                    assert_eq!(clipboard(cx), if auto_copy { selected.as_str() } else { "untouched" });
                    assert_eq!(ws.chip.as_ref().map(|chip| chip.at), (auto_copy && animation).then_some(end));
                    assert_eq!(
                        ws.shine.as_ref().map(|shine| (shine.block.as_str(), shine.rows.as_slice())),
                        (auto_copy && sweep).then_some(("b1", [(1, 0, 4)].as_slice()))
                    );

                    workspace
                        .update(cx, |ws, _, cx| {
                            ws.chip = None;
                            ws.shine = None;
                            ws.command(crate::workspace::Command::Copy, cx);
                            assert!(ws.chip.is_some());
                            assert_eq!(ws.shine.is_some(), sweep);
                        })
                        .unwrap();
                    assert_eq!(clipboard(cx), selected);
                }
            },
        );
    }

    #[test]
    fn unrelated_left_up_retires_a_header_press_without_releasing_middle() {
        with_test_workspace(
            module_path!(),
            "unrelated_left_up_retires_a_header_press_without_releasing_middle",
            |workspace, cx| {
                workspace
                    .update(cx, |ws, _, _| {
                        tracking_panes(ws, b"\x1b[?1002h\x1b[?1006h", false);
                        ws.settings.toolbar_layout = ToolbarLayout::Left;
                    })
                    .unwrap();
                draw(workspace, cx);
                let pane = workspace.read(cx).unwrap().painted_bounds("b1").unwrap();
                let bottom = crate::header::bar(pane).bottom();
                let header = point(pane.origin.x + pane.size.width * 0.5, bottom - px(1.0));
                let text = header + point(px(0.0), px(2.0));
                let plain = Modifiers::default();
                input(workspace, cx, [down(Left, header, plain), motion(text, Left, plain)]);
                let ws = workspace.read(cx).unwrap();
                assert_eq!(ws.surface.header_press, Some(header));
                assert!(ws.test_writes.take().iter().all(|(_, bytes)| bytes.is_empty()));
                input(workspace, cx, [down(Middle, text, plain), up(Left, text, plain)]);
                let ws = workspace.read(cx).unwrap();
                assert!(matches!(ws.surface.drag, Some(Drag::Report { .. })), "left-up must not retire middle capture");
                assert!(ws.surface.header_press.is_none(), "left-up must retire the local header press");
                input(workspace, cx, [up(Middle, text, plain)]);
                let ws = workspace.read(cx).unwrap();
                let column = ((text.x - ws.surface.painted_grids["b1"].origin.x).as_f32()
                    / ws.surface.painted_grids["b1"].cell_w.as_f32())
                .floor() as u16
                    + 1;
                let column = column.min(20);
                let press = format!("\x1b[<1;{column};1M");
                let release = format!("\x1b[<1;{column};1m");
                assert_reports(ws, [&press, &release]);
                assert!(ws.surface.drag.is_none());
            },
        );
    }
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

#[test]
fn pane_body_menu_preserves_the_other_panes_selection() {
    use crate::workspace::tests::install_test_terminal_peer;
    use futures::StreamExt;
    use gpui_kit::{Modifiers, MouseButton, MouseDownEvent};
    use std::time::Duration;

    crate::workspace::tests::with_test_workspace(
        module_path!(),
        "pane_body_menu_preserves_the_other_panes_selection",
        |workspace, cx| {
            for (output, button, shift, menu, report) in [
                (&b"left"[..], MouseButton::Right, false, true, false),
                (&b"\x1b[?1000h\x1b[?1006h"[..], MouseButton::Right, false, true, false),
                (&b"\x1b[?1000h\x1b[?1006h"[..], MouseButton::Right, true, false, true),
                (&b"left"[..], MouseButton::Left, false, false, false),
            ] {
                let (rt, mut peer) = workspace
                    .update(cx, |ws, window, cx| {
                        let control = install_test_terminal_peer(ws);
                        ws.surface.drag = None;
                        ws.settings.right_click_menu = true;
                        ws.settings.focus_follows_mouse = false;
                        let mut view = preview_view();
                        let tab = &mut view["windows"][0];
                        tab["focused_block_id"] = serde_json::json!("b2");
                        let blocks = tab["layers"][0]["blocks"].as_array_mut().unwrap();
                        let mut second = blocks[0].clone();
                        second["block_id"] = serde_json::json!("b2");
                        blocks.push(second);
                        let metrics = preview_workspace_with_view(ws, output, view);
                        let mut right = mouse_pane(b"right selection");
                        assert!(right.select_all());
                        let selection = right.selection_text().unwrap();
                        install_test_mirror(ws, "b2", right);
                        ws.surface.painted = vec![
                            ("b1".into(), box_at(0.0, 0.0, 220.0, 140.0)),
                            ("b2".into(), box_at(220.0, 0.0, 220.0, 140.0)),
                        ];
                        ws.update_painted_grids(&metrics, box_at(0.0, 0.0, 440.0, 140.0), 1.0, Instant::now());
                        let grid = ws.surface.painted_grids["b1"];
                        let position = grid.origin + point(grid.cell_w * 2.5, grid.line_h * 1.5);
                        ws.mouse_down(
                            &MouseDownEvent {
                                button,
                                position,
                                modifiers: Modifiers { shift, ..Modifiers::default() },
                                click_count: 1,
                                first_mouse: false,
                            },
                            window,
                            cx,
                        );
                        assert_eq!(ws.surface.menu.take().and_then(|m| m.target).as_deref(), menu.then_some("b1"));
                        assert_eq!(
                            ws.terminals.get("b2").unwrap().pane.selection_text().as_deref(),
                            menu.then_some(selection.as_str()),
                            "{button:?} shift={shift} must only clear the other pane's selection when not opening a menu",
                        );
                        assert_eq!(matches!(ws.surface.drag, Some(super::Drag::Report { .. })), report);
                        assert_eq!(matches!(ws.surface.drag, Some(super::Drag::Select(_))), button == MouseButton::Left);
                        control
                    })
                    .unwrap();
                rt.block_on(async {
                    let mut next = async || loop {
                        let frame = peer.next().await.unwrap().unwrap().into_text().unwrap();
                        let request: serde_json::Value = serde_json::from_str(&frame).unwrap();
                        if request["method"] != "block_creator.list" {
                            break request;
                        }
                    };
                    if !menu {
                        let request = tokio::time::timeout(Duration::from_secs(2), next()).await.unwrap();
                        assert_eq!(request["method"], "session.focus_block");
                        assert_eq!(request["payload"], serde_json::json!({"session_id": "fixture", "block_id": "b1"}));
                    }
                    if report {
                        let request = tokio::time::timeout(Duration::from_secs(2), next()).await.unwrap();
                        assert_eq!(request["method"], "block.method");
                        assert_eq!(request["payload"], serde_json::json!({
                            "session_id": "fixture", "block_id": "b1", "method": "write", "args": {"data": "\x1b[<2;3;2M"},
                        }));
                    }
                    let extra = tokio::time::timeout(Duration::from_millis(100), next()).await;
                    assert!(extra.is_err(), "unexpected request for {button:?} shift={shift}: {extra:?}");
                });
            }
        },
    );
}

#[test]
fn tab_presenter_non_left_header_clicks_preserve_selection_and_send_no_focus() {
    use crate::workspace::{SurfaceKey, tests::install_ordered_test_terminal_peer};
    use futures::StreamExt;
    use gpui_kit::{Modifiers, MouseButton, MouseDownEvent};
    use serde_json::json;
    use std::time::Duration;

    crate::workspace::tests::with_test_workspace(
        module_path!(),
        "tab_presenter_non_left_header_clicks_preserve_selection_and_send_no_focus",
        |workspace, cx| {
            let (rt, mut peer) = workspace
                .update(cx, |ws, window, cx| {
                    let control = install_ordered_test_terminal_peer(ws);
                    ws.settings.focus_follows_mouse = false;
                    ws.settings.pane_headers = crate::settings::HeaderMode::Always;
                    let block = |id| json!({"block_id":id, "flavor":"com.superlogical.terminal.shell"});
                    let view = json!({"session_id":"fixture", "revision":1, "active_window_id":"main",
                    "windows":[
                        {"window_id":"main", "focused_block_id":"main-pane", "layers":[{
                            "layer_id":"main-tiled", "kind":"tiled", "layout":{"block_id":"main-pane"},
                            "blocks":[block("main-pane")]}]},
                        {"window_id":"w1", "focused_block_id":"b2", "layers":[{
                            "layer_id":"presented-tiled", "kind":"tiled", "blocks":[block("b1"),block("b2")],
                            "layout":{"split":{"direction":"horizontal", "ratio":0.5,
                                "before":{"block_id":"b1"}, "after":{"block_id":"b2"}}}}]}
                    ]});
                    let metrics = preview_workspace_with_view(ws, b"\x1b[?1000h\x1b[?1006h", view);
                    let mut other = mouse_pane(b"other selection");
                    assert!(other.select_all());
                    let selection = other.selection_text().unwrap();
                    install_test_mirror(ws, "b2", other);
                    ws.open_test_presenter("w1", cx);
                    let key = SurfaceKey::Presenter(ws.presented_tab("w1").unwrap());
                    ws.with_surface(key, |ws| {
                        let area = box_at(0.0, 0.0, 640.0, 480.0);
                        ws.surface.placement =
                            crate::split::place_window(&ws.snapshot().raw()["windows"][1], area, 4.0);
                        ws.surface.painted = ws.surface.placement.panes.clone();
                        ws.update_painted_grids(&metrics, area, 1.0, Instant::now());
                        assert!(ws.pointer_pane_current("b1"));
                        assert_eq!(ws.stage_focused_block(), Some("b2"));
                        let bar = crate::header::bar(ws.painted_bounds("b1").unwrap());
                        let position = point(bar.center().x, bar.bottom() - px(1.0));
                        assert_eq!(ws.header_at(position).as_deref(), Some("b1"));
                        for button in [MouseButton::Right, MouseButton::Middle] {
                            ws.mouse_down(
                                &MouseDownEvent {
                                    button,
                                    position,
                                    modifiers: Modifiers::default(),
                                    click_count: 1,
                                    first_mouse: false,
                                },
                                window,
                                cx,
                            );
                            assert!(ws.surface.menu.is_none(), "{button:?}: tab presenters have no terminal menu");
                            assert_eq!(
                                ws.terminals.get("b2").unwrap().pane.selection_text().as_deref(),
                                Some(selection.as_str()),
                                "{button:?}: inspecting another header must preserve selection",
                            );
                            assert!(ws.surface.drag.is_none(), "header presses must not reach a tracking program");
                            assert_eq!(ws.stage_focused_block(), Some("b2"));
                        }
                    })
                    .unwrap();
                    assert_eq!(ws.snapshot().active_window_id(), Some("main"));
                    assert_eq!(ws.main_tab_id(), Some("main"));
                    control
                })
                .unwrap();
            rt.block_on(async {
                let next = async {
                    loop {
                        let frame = peer.next().await.unwrap().unwrap().into_text().unwrap();
                        let request: serde_json::Value = serde_json::from_str(&frame).unwrap();
                        if request["method"] != "block_creator.list" {
                            break request;
                        }
                    }
                };
                let extra = tokio::time::timeout(Duration::from_millis(100), next).await;
                assert!(extra.is_err(), "unexpected focus or program input: {extra:?}");
            });
        },
    );
}

#[test]
fn eligible_header_menu_does_not_send_focus() {
    header_menu_focus_case("eligible_header_menu_does_not_send_focus", true, false, true);
}

#[test]
fn tiled_header_menu_selects_its_pane_before_dismissal() {
    header_menu_focus_case("tiled_header_menu_selects_its_pane_before_dismissal", false, false, false);
}

#[test]
fn split_float_header_menu_offers_pane_window_without_sending_focus() {
    header_menu_focus_case("split_float_header_menu_offers_pane_window_without_sending_focus", true, true, true);
}

fn header_menu_focus_case(case: &'static str, floating: bool, split: bool, eligible: bool) {
    use crate::{
        contextmenu::Entry,
        workspace::{Command, tests::install_test_terminal_peer},
    };
    use futures::StreamExt;
    use gpui_kit::{Modifiers, MouseButton, MouseDownEvent};
    use serde_json::json;
    use std::time::Duration;

    crate::workspace::tests::with_test_workspace(module_path!(), case, move |workspace, cx| {
        let (rt, mut peer) = workspace
            .update(cx, |ws, window, cx| {
                let control = install_test_terminal_peer(ws);
                ws.settings.focus_follows_mouse = false;
                ws.settings.pane_headers = crate::settings::HeaderMode::Always;
                let block = |id| json!({"block_id":id, "flavor":"com.superlogical.terminal.shell"});
                let split_layout = json!({"split":{"direction":"horizontal", "ratio":0.5,
                    "before":{"block_id":"b1"}, "after":{"block_id":"b3"}}});
                let mut layers = vec![json!({"layer_id":"base", "kind":"tiled",
                    "layout":{"block_id":"b2"}, "blocks":[block("b2")]})];
                if floating {
                    layers.push(json!({"layer_id":"float", "kind":"floating",
                        "bounds":[0.1,0.1,0.6,0.6],
                        "layout": if split { split_layout } else { json!({"block_id":"b1"}) },
                        "blocks": if split { vec![block("b1"), block("b3")] } else { vec![block("b1")] }}));
                } else {
                    layers[0]["layout"] = json!({"split":{"direction":"horizontal", "ratio":0.5,
                        "before":{"block_id":"b1"}, "after":{"block_id":"b2"}}});
                    layers[0]["blocks"] = json!([block("b1"), block("b2")]);
                }
                let view = json!({"session_id":"fixture", "revision":1, "active_window_id":"w1",
                    "windows":[{"window_id":"w1", "focused_block_id":"b2", "layers":layers}]});
                let metrics = preview_workspace_with_view(ws, b"\x1b[?1000h\x1b[?1006h", view);
                let mut other = mouse_pane(b"other selection");
                assert!(other.select_all());
                let selection = other.selection_text().unwrap();
                install_test_mirror(ws, "b2", other);
                let area = box_at(0.0, 0.0, 640.0, 480.0);
                ws.surface.placement = crate::split::place_window(&ws.snapshot().raw()["windows"][0], area, 4.0);
                ws.surface.painted = ws.surface.placement.panes.clone();
                ws.update_painted_grids(&metrics, area, 1.0, Instant::now());
                let pane = ws
                    .surface
                    .placement
                    .float_of("b1")
                    .map_or_else(|| ws.painted_bounds("b1").unwrap(), |float| float.bounds);
                let bar = crate::header::bar(pane);
                let position = point(bar.center().x, bar.bottom() - px(1.0));
                ws.mouse_down(
                    &MouseDownEvent {
                        button: MouseButton::Right,
                        position,
                        modifiers: Modifiers::default(),
                        click_count: 1,
                        first_mouse: false,
                    },
                    window,
                    cx,
                );
                // Inspect the actual public menu, then dismiss it without choosing an action.
                let menu = ws.surface.menu.take().expect(case);
                assert_eq!(menu.target.as_deref(), Some("b1"), "{case}");
                let row = menu
                    .entries
                    .iter()
                    .find_map(|entry| match entry {
                        Entry::Item(item) if item.action == Some(Command::ShowPaneWindow) => Some(item),
                        _ => None,
                    })
                    .expect("public Show Pane row");
                assert_eq!(row.enabled, eligible, "{case}: {:?}", row.reason);
                assert_eq!(
                    ws.terminals.get("b2").unwrap().pane.selection_text().as_deref(),
                    Some(selection.as_str()),
                    "{case}: inspecting a header menu must preserve the other pane's selection",
                );
                assert!(ws.surface.drag.is_none(), "header presses must not reach a tracking program");
                control
            })
            .unwrap();
        rt.block_on(async {
            let mut next = async || loop {
                let frame = peer.next().await.unwrap().unwrap().into_text().unwrap();
                let request: serde_json::Value = serde_json::from_str(&frame).unwrap();
                if request["method"] != "block_creator.list" {
                    break request;
                }
            };
            if !eligible {
                let request = tokio::time::timeout(Duration::from_secs(2), next()).await.unwrap();
                assert_eq!(request["method"], "session.focus_block", "{case}");
                assert_eq!(request["payload"], json!({"session_id":"fixture", "block_id":"b1"}), "{case}");
            }
            let extra = tokio::time::timeout(Duration::from_millis(100), next()).await;
            assert!(extra.is_err(), "{case}: unexpected focus or program input: {extra:?}");
        });
    });
}

#[::core::prelude::v1::test]
fn right_click_over_a_tracking_program_follows_the_setting() {
    use gpui_kit::MouseButton::{Left, Middle, Right};

    use super::Press::{Menu, PastePrimary, Report, Select};

    let plain = Report { unshifted: false };
    // (button, shift, tracking) -> (setting on, setting off)
    let cases = [
        (Right, false, true, Menu, plain),
        (Right, true, true, Report { unshifted: true }, Menu),
        (Right, false, false, Menu, Menu),
        (Right, true, false, Menu, Menu),
        (Left, false, true, plain, plain),
        (Left, true, true, Select, Select),
        (Left, false, false, Select, Select),
        (Middle, false, true, plain, plain),
        (Middle, true, true, PastePrimary, PastePrimary),
        (Middle, false, false, PastePrimary, PastePrimary),
    ];
    for (button, shift, tracking, on, off) in cases {
        let got = (press_action(button, shift, tracking, true), press_action(button, shift, tracking, false));
        assert_eq!(got, (on, off), "{button:?} shift={shift} tracking={tracking}");
    }
}

#[::core::prelude::v1::test]
fn a_shift_routed_report_drops_only_shift() {
    use ghostty_vt::key::Mods;
    assert_eq!(report_mods(Mods::SHIFT | Mods::CTRL, true), Mods::CTRL);
    assert_eq!(report_mods(Mods::SHIFT | Mods::CTRL, false), Mods::SHIFT | Mods::CTRL);
}

#[::core::prelude::v1::test]
fn terminal_menu_greys_what_the_pane_cannot_do() {
    use crate::{
        contextmenu::{Entry, MenuItem},
        header::Allow,
    };
    let live = |entries: &[Entry], label: &str| {
        entries.iter().find_map(|e| match e {
            Entry::Item(MenuItem { label: l, enabled, .. }) if l.as_ref() == label => Some(*enabled),
            _ => None,
        })
    };
    // Every row's icon has to be in the asset source `icons.rs` lists,
    // or the row draws no icon at all.
    for entry in
        super::terminal_entries(false, false, Allow { panes: 2, zoomed: false }, &crate::keybind::Keymap::default())
    {
        if let Entry::Item(MenuItem { icon: Some(name), .. }) = entry {
            use gpui_kit::AssetSource;
            assert!(crate::icons::AppIcons.load(&name.path()).unwrap().is_some(), "{name:?} is not bundled");
        }
    }
    let two = Allow { panes: 2, zoomed: false };
    let lone = Allow { panes: 1, zoomed: false };
    let m = super::terminal_entries(false, false, two, &crate::keybind::Keymap::default());
    assert_eq!(live(&m, "Copy"), Some(false));
    assert_eq!(live(&m, "Paste"), Some(true));
    assert_eq!(live(&m, "Split Left"), Some(true));
    assert_eq!(live(&m, "Zoom Pane"), Some(true));
    assert_eq!(
        live(&super::terminal_entries(true, false, two, &crate::keybind::Keymap::default()), "Copy"),
        Some(true)
    );
    let m = super::terminal_entries(false, false, lone, &crate::keybind::Keymap::default());
    assert_eq!((live(&m, "Float Pane"), live(&m, "Zoom Pane")), (Some(false), Some(false)));
    // Close stays: a menu names its pane, so closing the last one is deliberate.
    assert_eq!(live(&m, "Close Pane"), Some(true));
    let m = super::terminal_entries(false, true, lone, &crate::keybind::Keymap::default());
    assert_eq!((live(&m, "Dock Pane"), live(&m, "Zoom Pane")), (Some(true), Some(false)));
    assert_eq!(
        live(
            &super::terminal_entries(
                false,
                false,
                Allow { panes: 1, zoomed: true },
                &crate::keybind::Keymap::default()
            ),
            "Unzoom Pane"
        ),
        Some(true)
    );
}

/// Two tiled panes, b2 focused, with b1's program ended with `code`.
fn exited_panes(ws: &mut crate::workspace::Workspace, code: Option<i64>, headers: crate::settings::HeaderMode) {
    use serde_json::json;
    ws.settings.focus_follows_mouse = false;
    ws.settings.pane_headers = headers;
    let mut view = preview_view();
    let tab = &mut view["windows"][0];
    tab["focused_block_id"] = json!("b2");
    let layer = &mut tab["layers"][0];
    layer["kind"] = json!("tiled");
    layer["layout"] = json!({"split": {"direction": "horizontal", "ratio": 0.5,
        "before": {"block_id": "b1"}, "after": {"block_id": "b2"}}});
    let blocks = layer["blocks"].as_array_mut().unwrap();
    let mut second = blocks[0].clone();
    second["block_id"] = json!("b2");
    blocks.push(second);
    preview_workspace_with_view(ws, b"", view);
    let mut pane = mouse_pane(b"lab$ exit 3");
    pane.exit_code = code;
    install_test_mirror(ws, "b1", pane);
    install_test_mirror(ws, "b2", mouse_pane(b"lab$ "));
}

#[test]
fn pane_menu_key_uses_the_focused_pane_after_bindings() {
    use crate::{keybind::Keymap, settings::HeaderMode, workspace::Command};
    use gpui_kit::{AppContext, KeyDownEvent, Keystroke, PlatformInput};

    crate::workspace::tests::with_test_workspace_using(
        module_path!(),
        "pane_menu_key_uses_the_focused_pane_after_bindings",
        true,
        |workspace, cx| {
            let _peer = workspace
                .update(cx, |ws, window, cx| {
                    let peer = crate::workspace::tests::install_test_terminal_peer(ws);
                    exited_panes(ws, None, HeaderMode::Always);
                    ws.surface.focus.focus(window, cx);
                    peer
                })
                .unwrap();
            let key = |cx: &mut gpui_kit::App, text: &'static str, is_held| {
                cx.update_window(workspace.into(), |_, window, cx| {
                    window.draw(cx).clear(cx);
                    window.dispatch_event(
                        PlatformInput::KeyDown(KeyDownEvent {
                            keystroke: Keystroke::parse(text).unwrap(),
                            is_held,
                            prefer_character_input: false,
                        }),
                        cx,
                    );
                })
                .unwrap();
            };
            let choice = |cx: &gpui_kit::App| {
                let ws = workspace.read(cx).unwrap();
                let menu = ws.surface.menu.as_ref().unwrap();
                assert_eq!(menu.target.as_deref(), Some("b2"));
                menu.pick(menu.selected.unwrap()).unwrap()
            };
            key(cx, "shift-f10", false);
            assert!(workspace.read(cx).unwrap().surface.menu.is_none());
            key(cx, "menu", false);
            assert_eq!(choice(cx), Command::Paste);
            key(cx, "down", false);
            key(cx, "menu", true);
            assert_eq!(choice(cx), Command::SelectAll);
            key(cx, "escape", false);
            workspace
                .update(cx, |ws, window, cx| {
                    assert!(ws.surface.focus.is_focused(window));
                    ws.surface.menu = None;
                    let mut shortcuts = crate::settings::default_shortcuts();
                    shortcuts.iter_mut().find(|entry| entry.id == "pane.copy_id").unwrap().custom_keys =
                        Some(vec!["Menu".into()]);
                    ws.keys = Keymap::new(&shortcuts);
                    cx.notify();
                })
                .unwrap();
            key(cx, "menu", false);
            assert!(workspace.read(cx).unwrap().surface.menu.is_none());
            assert_eq!(cx.read_from_clipboard().unwrap().text().as_deref(), Some("b2"));
        },
    );
}

#[test]
fn copy_block_id_uses_the_right_clicked_pane() {
    use crate::{contextmenu::Entry, settings::HeaderMode, workspace::Command};
    use gpui_kit::{AppContext, KeyDownEvent, Keystroke, MouseButton};

    crate::workspace::tests::with_test_workspace_using(
        module_path!(),
        "copy_block_id_uses_the_right_clicked_pane",
        true,
        |workspace, cx| {
            workspace.update(cx, |ws, _, _| exited_panes(ws, None, HeaderMode::Always)).unwrap();
            cx.update_window(workspace.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
            workspace
                .update(cx, |ws, window, cx| {
                    let at = ws.painted_bounds("b1").unwrap().center();
                    ws.mouse_down(&press(MouseButton::Right, at, false), window, cx);
                    assert_eq!(ws.focused_block().as_deref(), Some("b2"));
                    let menu = ws.surface.menu.as_mut().unwrap();
                    let rename = menu
                        .entries
                        .iter()
                        .position(|row| matches!(row, Entry::Item(item) if item.label.as_ref() == "Rename Pane…"))
                        .unwrap();
                    let Entry::Item(row) = &menu.entries[rename + 1] else { panic!("expected Copy Block ID") };
                    assert_eq!(row.label.as_ref(), "Copy Block ID");
                    assert!(row.icon.is_some());
                    assert_eq!(menu.pick(rename + 1), Some(Command::CopyPaneId));
                    menu.hover(rename + 1);
                    let enter = KeyDownEvent {
                        keystroke: Keystroke::parse("enter").unwrap(),
                        is_held: false,
                        prefer_character_input: false,
                    };
                    assert!(ws.context_menu_key(&enter, window, cx));
                    assert_eq!(cx.read_from_clipboard().unwrap().text().as_deref(), Some("b1"));
                    assert_eq!(ws.toast.as_ref().unwrap().text.as_ref(), "Copied block ID");
                })
                .unwrap();
        },
    );
}

#[test]
fn pressing_the_exit_note_focuses_its_pane_and_does_nothing_else() {
    use crate::workspace::tests::install_test_terminal_peer;
    use futures::StreamExt;
    use gpui_kit::{AppContext, Modifiers, MouseButton, MouseDownEvent};
    use std::time::Duration;

    use super::super::note;

    crate::workspace::tests::with_test_workspace(
        module_path!(),
        "pressing_the_exit_note_focuses_its_pane_and_does_nothing_else",
        |workspace, cx| {
            for exited in [false, true] {
                let (rt, mut peer) = workspace
                    .update(cx, |ws, _, _| {
                        let control = install_test_terminal_peer(ws);
                        exited_panes(ws, exited.then_some(3), crate::settings::HeaderMode::Always);
                        control
                    })
                    .unwrap();
                cx.update_window(workspace.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
                let mut next = async || loop {
                    let frame = peer.next().await.unwrap().unwrap().into_text().unwrap();
                    let request: serde_json::Value = serde_json::from_str(&frame).unwrap();
                    if request["method"] != "block_creator.list" {
                        break request;
                    }
                };
                // Whatever drawing asked for comes before the press.
                rt.block_on(async { while tokio::time::timeout(Duration::from_millis(200), next()).await.is_ok() {} });
                workspace
                    .update(cx, |ws, window, cx| {
                        let r = ws.painted_bounds("b1").unwrap();
                        let top = ws.pane_note_top("b1", r);
                        let expected = note::note_bounds(&note::exit_note(3, None), r, top, window);
                        let drawn = ws.surface.note_bounds.get("b1").copied();
                        assert_eq!(
                            drawn,
                            exited.then_some(expected),
                            "the note is drawn and recorded only once the program ends"
                        );
                        assert!(ws.painted_bounds("b2").is_some_and(|b2| !b2.contains(&expected.center())));
                        ws.surface.drag = None;
                        ws.mouse_down(
                            &MouseDownEvent {
                                button: MouseButton::Left,
                                position: expected.center(),
                                modifiers: Modifiers::default(),
                                click_count: 1,
                                first_mouse: false,
                            },
                            window,
                            cx,
                        );
                        assert_eq!(
                            matches!(ws.surface.drag, Some(super::Drag::Select(_))),
                            !exited,
                            "a press on the note must not start a selection"
                        );
                        ws.surface.drag = None;
                    })
                    .unwrap();
                rt.block_on(async {
                    let request = tokio::time::timeout(Duration::from_secs(2), next()).await.unwrap();
                    assert_eq!(request["method"], "session.focus_block");
                    assert_eq!(request["payload"], serde_json::json!({"session_id": "fixture", "block_id": "b1"}));
                    let extra = tokio::time::timeout(Duration::from_millis(100), next()).await;
                    assert!(extra.is_err(), "unexpected request after pressing the note: {extra:?}");
                });
            }
        },
    );
}

#[test]
fn the_exit_note_says_terminated_once_rex_reports_a_signal() {
    crate::workspace::tests::with_test_workspace(
        module_path!(),
        "the_exit_note_says_terminated_once_rex_reports_a_signal",
        |workspace, cx| {
            workspace
                .update(cx, |ws, _, _| {
                    preview_workspace(ws, b"$ ");
                    let text = |ws: &crate::workspace::Workspace, code| ws.pane_note("b1", code).map(|n| n.text);
                    assert_eq!(text(ws, None), None);
                    assert_eq!(text(ws, Some(0)).as_deref(), Some("Exited"));
                    assert_eq!(text(ws, Some(-1)).as_deref(), Some("Exited -1"));
                    ws.terminals.program_exited("b1", Some("signal: terminated"));
                    assert_eq!(text(ws, Some(-1)).as_deref(), Some("Terminated"));
                    ws.terminals.program_exited("b1", Some("exit status 3"));
                    assert_eq!(text(ws, Some(3)).as_deref(), Some("Exited 3"));
                })
                .unwrap();
        },
    );
}

/// b2 focused in the base layer, and b1 beside it or floating over it,
/// each holding a selection. b1's program ended with code 3. The panes are
/// placed and the notes laid out as a frame would.
fn note_fixture(
    ws: &mut crate::workspace::Workspace,
    headers: crate::settings::HeaderMode,
    floating: bool,
    window: &gpui_kit::Window,
) -> (String, String) {
    use serde_json::json;
    ws.settings.focus_follows_mouse = false;
    ws.settings.right_click_menu = true;
    ws.settings.pane_headers = headers;
    let block = |id| json!({"block_id":id, "flavor":"com.superlogical.terminal.shell"});
    let mut layers =
        vec![json!({"layer_id":"base", "kind":"tiled", "layout":{"block_id":"b2"}, "blocks":[block("b2")]})];
    if floating {
        layers.push(json!({"layer_id":"float", "kind":"floating", "bounds":[0.1,0.1,0.6,0.6],
            "layout":{"block_id":"b1"}, "blocks":[block("b1")]}));
    } else {
        layers[0]["layout"] = json!({"split":{"direction":"horizontal", "ratio":0.5,
            "before":{"block_id":"b1"}, "after":{"block_id":"b2"}}});
        layers[0]["blocks"] = json!([block("b1"), block("b2")]);
    }
    let view = json!({"session_id":"fixture", "revision":1, "active_window_id":"w1",
        "windows":[{"window_id":"w1", "focused_block_id":"b2", "layers":layers}]});
    let metrics = preview_workspace_with_view(ws, b"", view);
    let mut exited = mouse_pane(b"lab$ exit 3");
    assert!(exited.select_all());
    exited.exit_code = Some(3);
    let own = exited.selection_text().unwrap();
    install_test_mirror(ws, "b1", exited);
    let mut other = mouse_pane(b"other selection");
    assert!(other.select_all());
    let selection = other.selection_text().unwrap();
    install_test_mirror(ws, "b2", other);
    let area = box_at(0.0, 0.0, 640.0, 480.0);
    ws.surface.placement = crate::split::place_window(&ws.snapshot().raw()["windows"][0], area, 4.0);
    ws.surface.painted = ws.surface.placement.panes.clone();
    ws.update_painted_grids(&metrics, area, 1.0, Instant::now());
    let painted = ws.surface.painted.clone();
    ws.place_notes(&painted, window);
    (own, selection)
}

/// The requests the peer received, other than block creator listings,
/// until it has been quiet for a moment.
fn requests_after(
    rt: &tokio::runtime::Runtime,
    peer: &mut crate::workspace::tests::TestPeer,
) -> Vec<serde_json::Value> {
    use futures::StreamExt;
    rt.block_on(async {
        let mut out = Vec::new();
        while let Ok(Some(Ok(frame))) = tokio::time::timeout(std::time::Duration::from_millis(200), peer.next()).await {
            let Ok(text) = frame.into_text() else { continue };
            let request: serde_json::Value = serde_json::from_str(&text).unwrap();
            if request["method"] != "block_creator.list" {
                out.push(request);
            }
        }
        out
    })
}

fn press(
    button: gpui_kit::MouseButton,
    position: gpui_kit::Point<gpui_kit::Pixels>,
    alt: bool,
) -> gpui_kit::MouseDownEvent {
    gpui_kit::MouseDownEvent {
        button,
        position,
        modifiers: gpui_kit::Modifiers { alt, ..gpui_kit::Modifiers::default() },
        click_count: 1,
        first_mouse: false,
    }
}

fn focus_b1() -> Vec<serde_json::Value> {
    vec![serde_json::json!({"session_id": "fixture", "block_id": "b1"})]
}

fn methods(requests: &[serde_json::Value], method: &str) -> Vec<serde_json::Value> {
    requests.iter().filter(|r| r["method"] == method).map(|r| r["payload"].clone()).collect()
}

#[test]
fn a_press_on_the_note_below_a_sliding_bar_only_focuses_its_pane() {
    use crate::{
        header::HEADER,
        motion::{Feel, Spring},
        settings::HeaderMode,
        workspace::tests::install_test_terminal_peer,
    };
    use gpui_kit::MouseButton;

    crate::workspace::tests::with_test_workspace(
        module_path!(),
        "a_press_on_the_note_below_a_sliding_bar_only_focuses_its_pane",
        |workspace, cx| {
            let mut inside_strip = 0;
            // Part way in while revealing and while hiding.
            for (shown, target) in [(0.25, 1.0), (0.6, 1.0), (0.75, 0.0), (0.25, 0.0)] {
                let (rt, mut peer) = workspace
                    .update(cx, |ws, window, cx| {
                        let control = install_test_terminal_peer(ws);
                        ws.settings.toolbar_layout = ToolbarLayout::Left;
                        note_fixture(ws, HeaderMode::Hover, false, window);
                        let mut spring = Spring::new(shown, Feel::Quick);
                        spring.set(target);
                        ws.surface.header_shown.insert("b1".into(), spring);
                        let painted = ws.surface.painted.clone();
                        ws.place_notes(&painted, window);
                        let r = ws.painted_bounds("b1").unwrap();
                        let bar = ws.painted_tiled_bar("b1", r).unwrap();
                        let note = ws.surface.note_bounds["b1"];
                        assert!(note.top() >= bar.bottom(), "{shown}->{target}: the bar at {bar:?} lies over {note:?}");
                        let at = point(note.center().x, note.top() + px(0.25));
                        if at.y < r.top() + px(HEADER) {
                            inside_strip += 1;
                            if target > 0.5 {
                                assert_eq!(ws.header_at(at).as_deref(), Some("b1"), "the full strip claims the point");
                            }
                        }
                        ws.mouse_down(&press(MouseButton::Left, at, false), window, cx);
                        assert!(ws.surface.drag.is_none() && ws.surface.header_press.is_none(), "{shown}->{target}");
                        assert!(ws.surface.menu.is_none());
                        control
                    })
                    .unwrap();
                let requests = requests_after(&rt, &mut peer);
                assert_eq!(methods(&requests, "session.focus_block"), focus_b1(), "{shown}->{target}");
                assert_eq!(requests.len(), 1, "{shown}->{target}: {requests:?}");
            }
            assert!(inside_strip > 0, "some press lands inside the full header strip");
        },
    );
}

#[test]
fn only_a_primary_press_on_the_note_does_anything() {
    use crate::{settings::HeaderMode, workspace::tests::install_test_terminal_peer};
    use gpui_kit::MouseButton;

    crate::workspace::tests::with_test_workspace(
        module_path!(),
        "only_a_primary_press_on_the_note_does_anything",
        |workspace, cx| {
            for (headers, floating, button, alt) in [
                (HeaderMode::Always, false, MouseButton::Right, false),
                (HeaderMode::Always, false, MouseButton::Middle, false),
                (HeaderMode::Hover, false, MouseButton::Right, false),
                (HeaderMode::Hover, false, MouseButton::Left, false),
                (HeaderMode::Always, true, MouseButton::Left, true),
                (HeaderMode::Always, true, MouseButton::Right, false),
                (HeaderMode::Hidden, true, MouseButton::Left, false),
            ] {
                let case = format!("{headers:?} floating={floating} {button:?} alt={alt}");
                let (rt, mut peer) = workspace
                    .update(cx, |ws, window, cx| {
                        let control = install_test_terminal_peer(ws);
                        let (own, other) = note_fixture(ws, headers, floating, window);
                        let note = ws.surface.note_bounds["b1"];
                        ws.mouse_down(&press(button, note.center(), alt), window, cx);
                        assert!(ws.surface.drag.is_none(), "{case}: no drag");
                        assert!(ws.surface.menu.is_none(), "{case}: no menu");
                        assert!(ws.surface.header_press.is_none(), "{case}");
                        let text =
                            |ws: &crate::workspace::Workspace, b| ws.terminals.get(b).unwrap().pane.selection_text();
                        assert_eq!(text(ws, "b1"), Some(own), "{case}: the pane keeps its selection");
                        assert_eq!(text(ws, "b2"), Some(other), "{case}: the other pane keeps its selection");
                        control
                    })
                    .unwrap();
                let requests = requests_after(&rt, &mut peer);
                let expected = if button == MouseButton::Left { focus_b1() } else { Vec::new() };
                assert_eq!(methods(&requests, "session.focus_block"), expected, "{case}");
                assert_eq!(requests.len(), expected.len(), "{case}: {requests:?}");
            }
        },
    );
}

#[test]
fn the_notes_follow_each_frame_for_hover_and_removal() {
    use gpui_kit::AppContext;
    use serde_json::json;

    use crate::settings::HeaderMode;

    crate::workspace::tests::with_test_workspace(
        module_path!(),
        "the_notes_follow_each_frame_for_hover_and_removal",
        |workspace, cx| {
            let draw = |cx: &mut gpui_kit::App| {
                cx.update_window(workspace.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
            };
            let view = |revision: u64, ratio: f64, both: bool| {
                let block = |id| json!({"block_id":id, "flavor":"com.superlogical.terminal.shell"});
                let layer = if both {
                    json!({"layer_id":"base", "kind":"tiled", "blocks":[block("b1"), block("b2")],
                        "layout":{"split":{"direction":"horizontal", "ratio":ratio,
                            "before":{"block_id":"b1"}, "after":{"block_id":"b2"}}}})
                } else {
                    json!({"layer_id":"base", "kind":"tiled", "blocks":[block("b2")], "layout":{"block_id":"b2"}})
                };
                json!({"revision":revision, "active_window_id":"w1",
                    "windows":[{"window_id":"w1", "focused_block_id":"b2", "layers":[layer]}]})
            };
            workspace
                .update(cx, |ws, _, _| {
                    ws.motion = crate::motion::Style::Off;
                    ws.settings.focus_follows_mouse = false;
                    ws.settings.pane_headers = HeaderMode::Hover;
                    preview_workspace_with_view(ws, b"", view(1, 0.5, true));
                    let mut exited = mouse_pane(b"lab$ exit 3");
                    exited.exit_code = Some(3);
                    install_test_mirror(ws, "b1", exited);
                    install_test_mirror(ws, "b2", mouse_pane(b"lab$ "));
                })
                .unwrap();
            draw(cx);
            let resting = workspace
                .update(cx, |ws, _, _| {
                    let resting = ws.surface.note_bounds["b1"];
                    // A pointer that stays on the resting note doesn't call the bar.
                    ws.surface.pointer = Some(resting.center());
                    resting
                })
                .unwrap();
            draw(cx);
            assert_eq!(workspace.read(cx).unwrap().surface.header_hover, None);
            // One frame with b1 wider moves the note away from the pointer,
            // which is now on the bar's reveal strip.
            workspace.update(cx, |ws, _, _| ws.on_view(view(2, 0.7, true))).unwrap();
            draw(cx);
            let ws = workspace.read(cx).unwrap();
            let moved = ws.surface.note_bounds["b1"];
            assert!(!moved.contains(&resting.center()), "{moved:?} {resting:?}");
            assert_eq!(ws.surface.header_hover.as_deref(), Some("b1"), "hover uses this frame's note");

            workspace
                .update(cx, |ws, _, _| {
                    ws.surface.pointer = None;
                    ws.on_view(view(3, 0.5, false));
                })
                .unwrap();
            draw(cx);
            assert!(workspace.read(cx).unwrap().surface.note_bounds.is_empty(), "a removed pane leaves no note");
        },
    );
}

#[test]
fn a_floating_gutter_over_a_hidden_note_takes_the_press() {
    use crate::workspace::tests::install_test_terminal_peer;
    use gpui_kit::MouseButton;
    use serde_json::json;

    crate::workspace::tests::with_test_workspace(
        module_path!(),
        "a_floating_gutter_over_a_hidden_note_takes_the_press",
        |workspace, cx| {
            let (rt, mut peer) = workspace
                .update(cx, |ws, window, cx| {
                    let control = install_test_terminal_peer(ws);
                    ws.settings.focus_follows_mouse = false;
                    ws.settings.pane_headers = crate::settings::HeaderMode::Always;
                    let block = |id| json!({"block_id":id, "flavor":"com.superlogical.terminal.shell"});
                    // A split card over the right of b1, its gutter across b1's note.
                    let view = json!({"session_id":"fixture", "revision":1, "active_window_id":"w1",
                        "windows":[{"window_id":"w1", "focused_block_id":"b1", "layers":[
                            {"layer_id":"base", "kind":"tiled", "layout":{"block_id":"b1"}, "blocks":[block("b1")]},
                            {"layer_id":"float", "kind":"floating", "bounds":[0.6, 0.0, 0.4, 0.5],
                                "layout":{"split":{"direction":"horizontal", "ratio":0.8,
                                    "before":{"block_id":"f1"}, "after":{"block_id":"f2"}}},
                                "blocks":[block("f1"), block("f2")]}]}]});
                    let metrics = preview_workspace_with_view(ws, b"", view);
                    let mut exited = mouse_pane(b"lab$ exit 3");
                    exited.exit_code = Some(3);
                    install_test_mirror(ws, "b1", exited);
                    install_test_mirror(ws, "f1", mouse_pane(b"lab$ "));
                    install_test_mirror(ws, "f2", mouse_pane(b"lab$ "));
                    let area = box_at(0.0, 0.0, 640.0, 480.0);
                    ws.surface.placement = crate::split::place_window(&ws.snapshot().raw()["windows"][0], area, 4.0);
                    ws.surface.painted = ws.surface.placement.panes.clone();
                    ws.update_painted_grids(&metrics, area, 1.0, Instant::now());
                    let painted = ws.surface.painted.clone();
                    ws.place_notes(&painted, window);
                    let note = ws.surface.note_bounds["b1"];
                    let gutter = ws.surface.placement.dividers.iter().find(|d| d.before == "f1").unwrap().bounds;
                    let at = point(gutter.center().x, note.center().y);
                    assert!(note.contains(&at) && gutter.contains(&at), "{note:?} {gutter:?}");
                    let card = ws.surface.placement.floats[0].bounds;
                    assert!(!crate::header::bar(card).contains(&at), "below the card's own bar");
                    assert!(ws.divider_at(at).is_some(), "the card's gutter is there");
                    assert_eq!(ws.note_under(at), None, "the note behind the card is hidden there");
                    ws.mouse_down(&press(MouseButton::Left, at, false), window, cx);
                    ws.surface.drag = None;
                    control
                })
                .unwrap();
            // The press went to the gutter: nothing chose b1.
            let requests = requests_after(&rt, &mut peer);
            assert!(methods(&requests, "session.focus_block").is_empty(), "{requests:?}");
        },
    );
}
