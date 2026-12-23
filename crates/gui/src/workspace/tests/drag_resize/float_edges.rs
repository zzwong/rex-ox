use std::time::Instant;

use gpui_kit::{Decorations, Keystroke, Modifiers};

use super::*;
use crate::{
    float_resize::{self, FloatDrag, Handle},
    float_shelf,
    header::HeaderBtn,
    motion::Style,
    settings::{HeaderMode, LinkHandling, MinimizedFloatCorner, TerminalAnchoring, ToolbarLayout},
    workspace::{
        Drag,
        terminal_streams::RESIZE_SETTLE,
        tests::{install_test_mirror, replace_test_terminal_stream, script_question_keys::dispatch_key},
    },
};

fn set_terminal(ws: &mut Workspace, block: &str, bytes: &[u8]) {
    let mut term =
        ghostty_vt::Terminal::new(ghostty_vt::terminal::Options { cols: 80, rows: 24, max_scrollback: 0 }).unwrap();
    term.vt_write(bytes);
    let snapshot = ghostty_vt::snapshot::encode(&term).unwrap();
    replace_test_terminal_stream(ws, block, snapshot.to_vec());
    assert!(ws.terminals.get(block).unwrap().pane.ready());
}

fn set_floats(ws: &mut Workspace) {
    ws.settings.toolbar_layout = ToolbarLayout::Above;
    ws.settings.copy_on_select = false;
    ws.settings.right_click_menu = false;
    ws.settings.smooth_terminal_resizing = false;
    ws.settings.minimized_float_corner = MinimizedFloatCorner::BottomLeft;
    ws.on_view(json!({"session_id":SESSION, "revision":2, "active_window_id":"w", "windows":[{
        "window_id":"w", "focused_block_id":"front-top", "layers":[
            {"layer_id":"back", "kind":"floating", "bounds":[0.12,0.2,0.55,0.55], "layout":{"block_id":"back-pane"}},
            {"layer_id":"front", "kind":"floating", "bounds":[0.35,0.14,0.5,0.65],
                "blocks":[{"block_id":"front-top", "flavor":"com.superlogical.terminal.shell"}],
                "layout":{"split":{"direction":"vertical", "ratio":0.5,
                    "before":{"block_id":"front-top"}, "after":{"block_id":"front-bottom"}}}},
            {"layer_id":"shelved", "kind":"floating", "state":"minimized", "bounds":[0.35,0.14,0.5,0.65],
                "blocks":[{"block_id":"shelved-pane", "flavor":"com.superlogical.terminal.shell"}],
                "layout":{"block_id":"shelved-pane"}}]}]}));
}

fn with_floats(name: &str, run: impl FnOnce(WindowHandle<Workspace>, &mut App, OrderedRx) + 'static) {
    with_divider_using(module_path!(), name, |workspace, cx, _, _peer, rx| {
        workspace
            .update(cx, |ws, _, _| {
                set_floats(ws);
                set_terminal(ws, "front-top", b"words in the front floating terminal");
            })
            .unwrap();
        draw(workspace, cx);
        run(workspace, cx, rx);
    });
}

fn advance_shelf(ws: &mut Workspace, time: Instant) {
    let f = ws.surface.placement.floats.last().unwrap();
    assert_eq!(f.layer, "shelved");
    let mut frame = float_shelf::Endpoints::new(
        ws.shelf_tab().unwrap().clone(),
        ws.surface.stage_area,
        ws.settings.minimized_float_corner,
        crate::header::HEADER,
        false,
        &ws.snapshot().raw()["windows"][0],
    );
    frame.bounds("shelved", Some(f.bounds));
    ws.surface.float_shelf.layout(Some(frame), Vec::new(), Style::Snappy, time);
}

fn restore_shelf(ws: &mut Workspace, bounds: [f64; 4]) {
    let mut view = ws.snapshot().raw().clone();
    view["revision"] = json!(ws.view_floor() + 1);
    let layer = view["windows"][0]["layers"].as_array_mut().unwrap().last_mut().unwrap();
    assert_eq!(layer["layer_id"], "shelved");
    layer["state"] = json!("normal");
    layer["bounds"] = json!(bounds);
    ws.motion = Style::Snappy;
    ws.on_view(view);
}

#[test]
fn floating_header_buttons_edges_moves_and_internal_dividers_have_press_priority() {
    with_floats(
        "floating_header_buttons_edges_moves_and_internal_dividers_have_press_priority",
        |workspace, cx, mut rx| {
            let ws = workspace.read(cx).unwrap();
            let front = ws.surface.placement.floats[1].bounds;
            let original = ws.surface.placement.floats[1].wire_bounds;
            let top = ws.painted_bounds("front-top").unwrap();
            let divider = ws.surface.placement.dividers[0].bounds.center();
            let edge = point(front.left() + px(2.0), divider.y);
            let head = point(front.left() + px(40.0), front.top() + px(12.0));
            let button = point(front.right() - px(15.0), front.top() + px(3.5));
            assert_eq!(float_resize::handle_at(front, button), Some(Handle::Top));
            assert_eq!(ws.button_at(button).unwrap().btn, HeaderBtn::Close);
            input(workspace, cx, [down(button)]);
            assert!(matches!(
                workspace.read(cx).unwrap().surface.drag,
                Some(Drag::HeaderButton { btn: HeaderBtn::Close, .. })
            ));
            input(workspace, cx, [up(top.center())]);

            for (position, alt, expected) in [
                (edge, true, FloatDrag::Resize(Handle::Left)),
                (head, false, FloatDrag::Move),
                (top.center(), true, FloatDrag::Move),
            ] {
                let PlatformInput::MouseDown(press) = down(position) else { unreachable!() };
                input(
                    workspace,
                    cx,
                    [PlatformInput::MouseDown(MouseDownEvent {
                        modifiers: Modifiers { alt, ..Modifiers::default() },
                        ..press
                    })],
                );
                assert!(matches!(&workspace.read(cx).unwrap().surface.drag,
                Some(Drag::Float { action, start, .. }) if *action == expected && *start == original));
                input(workspace, cx, [up(position)]);
                assert!(workspace.read(cx).unwrap().surface.drag.is_none());
                assert!(rx.try_recv().is_err(), "stationary presses don't submit geometry");
            }

            input(workspace, cx, [down(divider), motion(edge, Some(MouseButton::Left))]);
            assert!(matches!(workspace.read(cx).unwrap().surface.drag, Some(Drag::Divider { .. })));
            input(workspace, cx, [up(edge)]);
            assert!(rx.try_recv().is_err(), "motion along the divider doesn't resize");
        },
    );
}

#[test]
fn the_top_float_owns_selection_and_mouse_reports_even_when_crossing_a_resize_edge() {
    with_floats(
        "the_top_float_owns_selection_and_mouse_reports_even_when_crossing_a_resize_edge",
        |workspace, cx, mut rx| {
            let ws = workspace.read(cx).unwrap();
            let back = ws.surface.placement.floats[0].bounds;
            let top = ws.painted_bounds("front-top").unwrap();
            let start = point(back.right() - px(2.0), (top.top() + px(55.0)).max(back.top() + px(12.0)));
            let edge = point(top.left() + px(2.0), start.y);
            assert_eq!(float_resize::handle_at(back, start), Some(Handle::Right));
            assert_eq!(float_resize::handle_at(ws.surface.placement.floats[1].bounds, start), None);

            input(workspace, cx, [down(start), motion(edge, Some(MouseButton::Left))]);
            assert_eq!(
                workspace.read(cx).unwrap().surface.drag.as_ref().unwrap().selection().unwrap().block,
                "front-top"
            );
            input(workspace, cx, [up(edge)]);

            workspace
                .update(cx, |ws, _, _| {
                    set_terminal(ws, "front-top", b"\x1b[?1002h\x1b[?1006h");
                    assert!(ws.terminals.get("front-top").unwrap().pane.mouse_tracking());
                })
                .unwrap();
            draw(workspace, cx);
            input(workspace, cx, [down(start), motion(edge, Some(MouseButton::Left))]);
            assert!(
                matches!(&workspace.read(cx).unwrap().surface.drag, Some(Drag::Report { block, .. }) if block == "front-top")
            );
            input(workspace, cx, [up(edge)]);
            let reports = workspace.read(cx).unwrap().test_writes.take();
            assert_eq!(reports.len(), 3);
            assert!(reports.iter().all(|(block, _)| block == "front-top"));
            assert!(reports[0].1.starts_with(b"\x1b[<0;"));
            assert!(reports[1].1.starts_with(b"\x1b[<32;"));
            assert!(reports[2].1.ends_with(b"m"));
            for (button, code) in [(MouseButton::Middle, b'1'), (MouseButton::Right, b'2')] {
                let (PlatformInput::MouseDown(press), PlatformInput::MouseUp(release)) = (down(edge), up(edge)) else {
                    unreachable!()
                };
                input(
                    workspace,
                    cx,
                    [
                        PlatformInput::MouseDown(MouseDownEvent { button, ..press }),
                        PlatformInput::MouseUp(MouseUpEvent { button, ..release }),
                    ],
                );
                let reports = workspace.read(cx).unwrap().test_writes.take();
                assert_eq!(reports.len(), 2);
                assert!(
                    reports
                        .iter()
                        .all(|(block, bytes)| block == "front-top" && bytes.starts_with(&[27, b'[', b'<', code, b';']))
                );
            }
            assert!(rx.try_recv().is_err());
        },
    );
}

#[test]
fn a_float_edge_covers_the_hidden_sidebar_toggle() {
    with_floats("a_float_edge_covers_the_hidden_sidebar_toggle", |workspace, cx, _| {
        workspace
            .update(cx, |ws, _, _| {
                ws.settings.toolbar_layout = ToolbarLayout::Left;
                ws.settings.pane_headers = HeaderMode::Always;
                ws.sidebar_open = false;
                let mut view = ws.snapshot().raw().clone();
                view["revision"] = json!(3);
                view["windows"][0]["layers"]
                    .as_array_mut()
                    .unwrap()
                    .insert(0, json!({"layer_id":"base", "kind":"tiled", "layout":{"block_id":"tile"}}));
                ws.on_view(view);
            })
            .unwrap();
        draw(workspace, cx);
        let edge = workspace
            .update(cx, |ws, window, _| {
                let tile = ws.painted_bounds("tile").unwrap();
                let lead = if matches!(window.window_decorations(), Decorations::Client { .. }) {
                    crate::toolbar::CONTROLS_W
                } else {
                    0.0
                };
                let p = tile.origin + point(px(lead + 16.0), px(14.0));
                assert_eq!(ws.sidebar_toggle_at(p, window).as_deref(), Some("tile"));
                let area = ws.surface.stage_area;
                let x = (p.x - area.left() - px(2.0)) / area.size.width;
                let mut view = ws.snapshot().raw().clone();
                view["revision"] = json!(4);
                view["windows"][0]["layers"][2]["bounds"] = json!([x, 0.0, 0.5, 0.65]);
                ws.on_view(view);
                p
            })
            .unwrap();
        draw(workspace, cx);
        let ws = workspace.read(cx).unwrap();
        assert_eq!(float_resize::handle_at(ws.surface.placement.floats[1].bounds, edge), Some(Handle::Left));
        input(workspace, cx, [down(edge)]);
        let ws = workspace.read(cx).unwrap();
        assert!(!ws.sidebar_open);
        assert!(matches!(ws.surface.drag, Some(Drag::Float { action: FloatDrag::Resize(Handle::Left), .. })));
        input(workspace, cx, [up(edge)]);
    });
}

#[test]
fn a_restoring_float_blocks_resize_presses_until_its_fade_finishes() {
    with_floats("a_restoring_float_blocks_resize_presses_until_its_fade_finishes", |workspace, cx, mut rx| {
        let covered = workspace
            .update(cx, |ws, _, _| {
                let front = ws.surface.placement.floats[1].bounds;
                let covered = front.origin + point(px(2.0), px(55.0));
                let mut view = ws.snapshot().raw().clone();
                view["revision"] = json!(3);
                view["windows"][0]["layers"][2]["state"] = json!("normal");
                view["windows"][0]["layers"][2]["bounds"][2] = json!(0.48);
                ws.motion = Style::Snappy;
                ws.on_view(view);
                set_terminal(ws, "front-top", b"\x1b[?1002h\x1b[?1006h");
                covered
            })
            .unwrap();
        draw(workspace, cx);
        let (endpoints, end, restored_wire_bounds) = workspace
            .update(cx, |ws, _, _| {
                let placement = ws.surface.placement.floats.last().unwrap();
                assert_eq!(placement.layer, "shelved");
                assert!(ws.surface.float_shelf.hides_float("shelved"));
                let endpoints = || {
                    let mut frame = float_shelf::Endpoints::new(
                        ws.shelf_tab().unwrap().clone(),
                        ws.surface.stage_area,
                        ws.settings.minimized_float_corner,
                        crate::header::HEADER,
                        false,
                        &ws.snapshot().raw()["windows"][0],
                    );
                    frame.bounds("shelved", Some(placement.bounds));
                    frame
                };
                let fading = endpoints();
                let settled = endpoints();
                let end = Instant::now() + Duration::from_millis(230);
                ws.surface.float_shelf.layout(Some(fading), Vec::new(), Style::Snappy, end);
                assert!(ws.surface.float_shelf.animating("shelved"));
                assert!(!ws.surface.float_shelf.hides_float("shelved"));
                assert!(ws.surface.float_shelf.silhouettes()[0].bounds.contains(&covered));
                (settled, end, placement.wire_bounds)
            })
            .unwrap();
        input(workspace, cx, [down(covered)]);
        assert!(workspace.read(cx).unwrap().surface.drag.is_none(), "resize passed through the restoring float");
        input(workspace, cx, [up(covered)]);
        for (button, code) in [(MouseButton::Middle, b'1'), (MouseButton::Right, b'2')] {
            let (PlatformInput::MouseDown(press), PlatformInput::MouseUp(release)) = (down(covered), up(covered))
            else {
                unreachable!()
            };
            input(
                workspace,
                cx,
                [
                    PlatformInput::MouseDown(MouseDownEvent { button, ..press }),
                    // The encoder reports motion only once it leaves the
                    // pressed cell, as xterm does.
                    motion(covered + point(px(40.0), px(0.0)), Some(button)),
                    PlatformInput::MouseUp(MouseUpEvent { button, ..release }),
                ],
            );
            let reports = workspace.read(cx).unwrap().test_writes.take();
            assert_eq!(reports.len(), 3, "{button:?} capture must continue through the fade");
            assert!(reports.iter().all(|(block, _)| block == "front-top"));
            assert!(reports[0].1.starts_with(&[27, b'[', b'<', code, b';']));
            assert!(reports[2].1.ends_with(b"m"));
        }

        workspace
            .update(cx, |ws, _, _| {
                ws.surface.float_shelf.layout(
                    Some(endpoints),
                    Vec::new(),
                    Style::Snappy,
                    end + Duration::from_millis(60),
                );
                assert!(!ws.surface.float_shelf.animating("shelved"));
            })
            .unwrap();
        input(workspace, cx, [down(covered)]);
        assert!(matches!(&workspace.read(cx).unwrap().surface.drag,
            Some(Drag::Float { action: FloatDrag::Resize(Handle::Left), start, .. })
                if *start == restored_wire_bounds));
        input(workspace, cx, [up(covered)]);
        assert!(rx.try_recv().is_err());
    });
}

fn set_front_bounds(workspace: WindowHandle<Workspace>, cx: &mut App, bounds: [f64; 4]) {
    workspace
        .update(cx, |ws, _, _| {
            let mut view = ws.snapshot().raw().clone();
            view["revision"] = json!(ws.view_floor() + 1);
            view["windows"][0]["layers"][1]["bounds"] = json!(bounds);
            ws.on_view(view);
        })
        .unwrap();
    draw(workspace, cx);
}

#[test]
fn resizing_a_partially_clipped_float_keeps_its_visible_opposite_edge() {
    with_floats("resizing_a_partially_clipped_float_keeps_its_visible_opposite_edge", |workspace, cx, mut rx| {
        let original = [-0.16, 0.14345678912, 0.58, 0.65345678912];
        set_front_bounds(workspace, cx, original);
        let ws = workspace.read(cx).unwrap();
        let area = ws.surface.stage_area;
        let pane = ws.painted_bounds("front-top").unwrap();
        assert_eq!(pane.left(), area.left());
        let right = f64::from((pane.right() - area.left()) / area.size.width);
        let grab = pane.origin + point(px(2.0), px(55.0));
        let at = grab + point(px(20.0), px(13.0));
        input(workspace, cx, [down(grab), motion(at, Some(MouseButton::Left))]);
        let Ordered::DragResize(sample) = rx.try_recv().unwrap() else { panic!("expected resize") };
        let Geometry::BoundsFractions([x, y, w, h]) = sample.geometry else { panic!("expected bounds") };
        assert!((x - f64::from(px(20.0) / area.size.width)).abs() < 1e-6);
        assert!((x + w - right).abs() < 1e-6, "visible right edge moved: {right} -> {}", x + w);
        assert_eq!([y, h], [original[1], original[3]]);

        input(workspace, cx, [motion(grab + point(area.size.width, px(0.0)), Some(MouseButton::Left))]);
        let Ordered::DragResize(sample) = rx.try_recv().unwrap() else { panic!("expected minimum-size resize") };
        let Geometry::BoundsFractions([x, _, w, _]) = sample.geometry else { panic!("expected bounds") };
        assert!((w - f64::from(px(180.0) / area.size.width)).abs() < 1e-6);
        assert!((x + w - right).abs() < 1e-6);

        input(workspace, cx, [up(grab)]);
        let Ordered::DragResize(sample) = rx.try_recv().unwrap() else { panic!("expected final resize") };
        let Geometry::BoundsFractions([x, y, w, h]) = sample.geometry else { panic!("expected bounds") };
        assert_eq!([x, y, h], [0.0, original[1], original[3]]);
        assert!((w - right).abs() < 1e-6);
        assert!(rx.try_recv().is_err());
    });
}

#[test]
fn resizing_a_partially_clipped_float_keeps_the_untouched_axis_at_its_visible_size() {
    with_floats(
        "resizing_a_partially_clipped_float_keeps_the_untouched_axis_at_its_visible_size",
        |workspace, cx, mut rx| {
            let original = [0.35123456789, -0.18, 0.50123456789, 0.65];
            set_front_bounds(workspace, cx, original);
            let ws = workspace.read(cx).unwrap();
            let area = ws.surface.stage_area;
            let top = ws.painted_bounds("front-top").unwrap();
            let bottom = ws.painted_bounds("front-bottom").unwrap();
            assert_eq!(top.top(), area.top());
            let visible_height = f64::from((bottom.bottom() - area.top()) / area.size.height);
            let grab = point(bottom.right() - px(2.0), bottom.center().y);
            let at = grab + point(area.size.width, px(13.0));
            input(workspace, cx, [down(grab), motion(at, Some(MouseButton::Left)), up(at)]);
            let Ordered::DragResize(sample) = rx.try_recv().unwrap() else { panic!("expected resize") };
            let Geometry::BoundsFractions([x, y, w, h]) = sample.geometry else { panic!("expected bounds") };
            assert_eq!([x, y, w], [original[0], 0.0, 1.0 - original[0]]);
            assert!((h - visible_height).abs() < 1e-6, "visible height changed: {visible_height} -> {h}");
            assert!(rx.try_recv().is_err());
        },
    );
}

#[test]
fn moving_a_partially_clipped_float_keeps_its_visible_width() {
    with_floats("moving_a_partially_clipped_float_keeps_its_visible_width", |workspace, cx, mut rx| {
        let original = [0.68, 0.14345678912, 0.5, 0.65345678912];
        set_front_bounds(workspace, cx, original);
        let ws = workspace.read(cx).unwrap();
        let area = ws.surface.stage_area;
        let pane = ws.painted_bounds("front-top").unwrap();
        assert_eq!(pane.right(), area.right());
        let grab = pane.origin + point(px(40.0), px(12.0));
        let at = grab - point(px(40.0), px(0.0));
        input(workspace, cx, [down(grab), motion(at, Some(MouseButton::Left))]);
        assert!(rx.try_recv().is_err(), "held header drag sent bounds");
        input(workspace, cx, [up(at)]);
        let Ordered::DragResize(sample) = rx.try_recv().unwrap() else { panic!("expected move") };
        let Geometry::BoundsFractions([x, y, w, h]) = sample.geometry else { panic!("expected bounds") };
        let expected_x = f64::from((pane.left() - px(40.0) - area.left()) / area.size.width);
        let expected_w = f64::from(pane.size.width / area.size.width);
        assert!((w - expected_w).abs() < 1e-6, "visible width changed: {expected_w} -> {w}");
        assert!((x - expected_x).abs() < 1e-6, "move lost the pointer: {expected_x} -> {x}");
        assert_eq!([y, h], [original[1], original[3]]);
        assert!(rx.try_recv().is_err());
    });
}

#[test]
fn escape_restores_the_float_header_without_sending_input_or_geometry() {
    with_divider_using(
        module_path!(),
        "escape_restores_the_float_header_without_sending_input_or_geometry",
        |workspace, cx, rt, mut peer, mut rx| {
            workspace
                .update(cx, |ws, window, cx| {
                    // Supply the mirror without opening a stream and its background activity reads.
                    for block in ["front-top", "shelved-pane"] {
                        ws.terminals.install_test_follower(block);
                    }
                    set_floats(ws);
                    let mut term = ghostty_vt::Terminal::new(ghostty_vt::terminal::Options {
                        cols: 80,
                        rows: 24,
                        max_scrollback: 0,
                    })
                    .unwrap();
                    term.vt_write(b"float fixture");
                    install_test_mirror(ws, "front-top", rex_core::pane::Pane::for_terminal(term).unwrap());
                    // Make the initial draw size the new mirror regardless of how fast setup ran.
                    ws.clock = Instant::now() - RESIZE_SETTLE;
                    let ctl = ws.installed_control().unwrap().clone();
                    ws.input = Some(rex_core::input::TerminalInput::new(ctl, ws.rt.clone(), |err| panic!("{err}")));
                    ws.surface.focus.focus(window, cx);
                })
                .unwrap();
            draw(workspace, cx);
            // The fixture moved focus from a tiled pane to the float.
            cx.update_window(workspace.into(), |_, window, cx| {
                window.simulate_next_frame(cx);
                window.simulate_next_frame(cx);
            })
            .unwrap();
            let ws = workspace.read(cx).unwrap();
            let initial = ws.painted_bounds("front-top").unwrap();
            let (cols, rows) =
                ws.terminals.get("front-top").unwrap().requested_grid().expect("initial draw sized the mirror");
            rt.block_on(async {
                let take = request(
                    &mut peer,
                    "session.own_block",
                    json!({"session_id":SESSION, "block_ids":["front-top"], "mode":"take"}),
                )
                .await;
                let resize = request_method(&mut peer, "block.method").await;
                assert_eq!(resize["payload"]["method"], "resize");
                assert_eq!(resize["payload"]["block_id"], "front-top");
                assert_eq!(resize["payload"]["args"]["columns"], cols);
                assert_eq!(resize["payload"]["args"]["rows"], rows);
                reply(&mut peer, take, json!({})).await;
            });

            let grab = initial.origin + point(px(40.0), px(12.0));
            let outside = point(px(4000.0), grab.y);
            input(workspace, cx, [down(grab), motion(outside, Some(MouseButton::Left))]);
            draw(workspace, cx);
            let ws = workspace.read(cx).unwrap();
            assert_ne!(ws.painted_bounds("front-top"), Some(initial));
            assert_eq!(ws.terminals.pending_grid("front-top"), None, "held header drag scheduled a PTY resize");
            let queued_while_held = rx.try_recv().ok();

            dispatch_key(workspace, cx, Keystroke::parse("escape").unwrap());
            draw(workspace, cx);
            let ws = workspace.read(cx).unwrap();
            assert!(ws.surface.drag.is_none(), "Escape left the drag captured");
            assert_eq!(ws.painted_bounds("front-top"), Some(initial));
            assert_eq!(ws.terminals.pending_grid("front-top"), None, "Escape scheduled a PTY resize");
            assert!(queued_while_held.is_none(), "held header drag sent bounds");
            let later = outside + point(px(0.0), px(40.0));
            input(workspace, cx, [motion(later, Some(MouseButton::Left)), up(later)]);
            draw(workspace, cx);
            let ws = workspace.read(cx).unwrap();
            assert_eq!(ws.painted_bounds("front-top"), Some(initial));
            assert!(rx.try_recv().is_err(), "late release sent bounds");
            assert_eq!(ws.terminals.pending_grid("front-top"), None, "cancelled header drag scheduled a PTY resize");
            assert!(ws.test_writes.take().is_empty());

            // No gesture input, resize or ownership request should precede the next normal key.
            dispatch_key(workspace, cx, Keystroke::parse("f8").unwrap());
            let key = rt.block_on(request_method(&mut peer, "client.key"));
            assert_eq!(key["payload"]["key"]["key"], "f8");
        },
    );
}

#[test]
fn escape_consumes_float_drag_motion_until_release_or_an_unpressed_move() {
    with_floats("escape_consumes_float_drag_motion_until_release_or_an_unpressed_move", |workspace, cx, mut rx| {
        workspace
            .update(cx, |ws, window, cx| {
                set_terminal(ws, "front-top", b"\x1b[?1003h\x1b[?1006h");
                ws.surface.focus.focus(window, cx);
            })
            .unwrap();
        draw(workspace, cx);
        let pane = workspace.read(cx).unwrap().painted_bounds("front-top").unwrap();
        let grab = pane.origin + point(px(40.0), px(12.0));
        let body = pane.center();
        let next = body + point(px(25.0), px(0.0));
        let later = next + point(px(25.0), px(0.0));

        for (missed_release, ambiguous_button) in [(false, false), (true, false), (false, true)] {
            input(workspace, cx, [down(grab), motion(grab + point(px(40.0), px(20.0)), Some(MouseButton::Left))]);
            if ambiguous_button {
                let PlatformInput::MouseUp(mut right) = up(grab) else { unreachable!() };
                right.button = MouseButton::Right;
                input(workspace, cx, [PlatformInput::MouseUp(right)]);
            }
            dispatch_key(workspace, cx, Keystroke::parse("escape").unwrap());
            draw(workspace, cx);
            assert!(workspace.read(cx).unwrap().surface.drag.is_none());
            let pressed = (!ambiguous_button).then_some(MouseButton::Left);
            input(workspace, cx, [motion(body, pressed)]);
            assert!(workspace.read(cx).unwrap().test_writes.take().is_empty(), "held motion leaked after Escape");

            if !missed_release {
                input(workspace, cx, [up(body)]);
            }
            input(workspace, cx, [motion(next, None)]);
            if missed_release {
                let ws = workspace.read(cx).unwrap();
                assert!(!ws.pane_drag_captures_pointer() && ws.surface.left_drag_release.is_some());
                input(workspace, cx, [up(next)]);
            }
            input(workspace, cx, [motion(later, None)]);
            let ws = workspace.read(cx).unwrap();
            assert!(ws.surface.left_drag_release.is_none());
            let reports = ws.test_writes.take();
            assert_eq!(reports.len(), 2, "ordinary motion must resume and late releases must not report");
            assert!(reports.iter().all(|(block, bytes)| block == "front-top" && bytes.starts_with(b"\x1b[<35;")));
            assert!(rx.try_recv().is_err(), "the cancelled gesture must not resize");
        }
    });
}

#[test]
fn releasing_a_float_header_at_its_grab_does_not_send_bounds() {
    with_floats("releasing_a_float_header_at_its_grab_does_not_send_bounds", |workspace, cx, mut rx| {
        let initial = workspace.read(cx).unwrap().painted_bounds("front-top").unwrap();
        let grab = initial.origin + point(px(40.0), px(12.0));
        let away = grab + point(px(40.0), px(20.0));
        input(workspace, cx, [down(grab), motion(away, Some(MouseButton::Left))]);
        draw(workspace, cx);
        assert_ne!(workspace.read(cx).unwrap().painted_bounds("front-top"), Some(initial));
        input(workspace, cx, [up(grab)]);
        draw(workspace, cx);
        assert_eq!(workspace.read(cx).unwrap().painted_bounds("front-top"), Some(initial));
        assert!(rx.try_recv().is_err());
    });
}

#[test]
fn resizing_a_float_and_returning_to_the_grab_sends_the_original_wire_bounds() {
    with_floats(
        "resizing_a_float_and_returning_to_the_grab_sends_the_original_wire_bounds",
        |workspace, cx, mut rx| {
            let original = [0.35123456789, 0.14345678912, 0.50123456789, 0.65345678912];
            set_front_bounds(workspace, cx, original);
            let front = workspace.read(cx).unwrap().surface.placement.floats[1].bounds;
            let grab = front.origin + point(px(2.0), px(55.0));
            input(workspace, cx, [down(grab), motion(grab + point(px(20.0), px(13.0)), Some(MouseButton::Left))]);
            let Ordered::DragResize(sample) = rx.try_recv().unwrap() else { panic!("expected resize") };
            let Geometry::BoundsFractions([x, y, w, h]) = sample.geometry else { panic!("expected bounds") };
            assert!(x > original[0] && w < original[2]);
            assert_eq!([y, h], [original[1], original[3]]);
            assert_eq!(x + w, original[0] + original[2]);
            input(workspace, cx, [up(grab)]);
            let Ordered::DragResize(sample) = rx.try_recv().unwrap() else { panic!("expected final resize") };
            assert_eq!(sample.geometry, Geometry::BoundsFractions(original));
            assert!(rx.try_recv().is_err());
        },
    );
}

#[test]
fn a_restoring_float_blocks_an_underlying_header_button_hover_and_release() {
    with_floats("a_restoring_float_blocks_an_underlying_header_button_hover_and_release", |workspace, cx, mut rx| {
        workspace
            .update(cx, |ws, _, _| {
                ws.settings.pane_headers = HeaderMode::Always;
                let mut view = ws.snapshot().raw().clone();
                view["revision"] = json!(3);
                view["windows"][0]["layers"].as_array_mut().unwrap().insert(
                    0,
                    json!({
                        "layer_id":"base", "kind":"tiled", "layout":{"split":{
                            "direction":"horizontal", "ratio":0.5,
                            "before":{"block_id":"tile"}, "after":{"block_id":"other-tile"}
                        }}
                    }),
                );
                ws.on_view(view);
            })
            .unwrap();
        draw(workspace, cx);
        let ws = workspace.read(cx).unwrap();
        let tile = ws.painted_bounds("tile").unwrap();
        let at = point(tile.right() - px(15.0), tile.top() + px(12.0));
        let hit = ws.button_at(at).unwrap();
        assert_eq!(hit.block, "tile");
        assert!(hit.enabled);
        let hovered = Some((hit.key, hit.btn));
        input(workspace, cx, [motion(at, None)]);
        draw(workspace, cx);
        input(workspace, cx, [down(at)]);
        let ws = workspace.read(cx).unwrap();
        assert_eq!(ws.surface.hovered_btn, hovered);
        assert!(matches!(&ws.surface.drag, Some(Drag::HeaderButton { block, .. }) if block == "tile"));

        workspace
            .update(cx, |ws, _, _| {
                let right = f64::from((tile.right() - ws.surface.stage_area.left()) / ws.surface.stage_area.size.width);
                restore_shelf(ws, [0.2, 0.0, right - 0.2, 0.55]);
            })
            .unwrap();
        draw(workspace, cx);
        let fade = Instant::now() + Duration::from_millis(230);
        workspace
            .update(cx, |ws, _, _| {
                advance_shelf(ws, fade);
                assert!(!ws.surface.float_shelf.hides_float("shelved"));
                assert!(ws.surface.float_shelf.morph_covers_point(at));
            })
            .unwrap();

        draw(workspace, cx);
        let ws = workspace.read(cx).unwrap();
        assert!(ws.surface.float_shelf.morph_covers_point(at));
        assert!(ws.surface.hovered_btn.is_none(), "paint highlighted a covered button without pointer motion");
        input(workspace, cx, [up(at)]);
        let ws = workspace.read(cx).unwrap();
        assert!(ws.surface.drag.is_none());
        assert!(rx.try_recv().is_err(), "released a tiled button through the float");
        assert!(ws.surface.hovered_btn.is_none(), "release restored a covered button's hover");
        input(workspace, cx, [motion(at, None)]);
        assert!(workspace.read(cx).unwrap().surface.hovered_btn.is_none(), "motion hovered a covered button");

        workspace.update(cx, |ws, _, _| advance_shelf(ws, fade + Duration::from_millis(60))).unwrap();
        draw(workspace, cx);
        let ws = workspace.read(cx).unwrap();
        assert!(!ws.surface.float_shelf.animating("shelved"));
        let hit = ws.button_at(at).unwrap();
        assert_eq!(hit.block, "shelved-pane");
        assert_eq!(ws.surface.hovered_btn, Some((hit.key, hit.btn)), "hover must recover without motion");
    });
}

#[test]
fn a_restoring_float_blocks_release_of_a_pressed_terminal_link() {
    crate::workspace::tests::with_terminal_forward_fixture(
        module_path!(),
        "a_restoring_float_blocks_release_of_a_pressed_terminal_link",
        "https://fixture.invalid",
        "30",
        |f| {
            f.allow_terminal_display_traffic();
            let workspace = f.window;
            f.app.update(|cx| {
                workspace
                    .update(cx, |ws, _, _| {
                        let ctl = ws.installed_control().unwrap().clone();
                        let connection = ctl.connection();
                        ws.attachments = Some(Attachments::new(ctl, connection, SESSION.into()));
                        crate::workspace::tests::bootstrap_test_display(ws, SESSION, connection);
                        crate::workspace::tests::seed_test_terminal_follower(ws, "front-top");
                        set_floats(ws);
                        ws.settings.link_handling = LinkHandling::Click;
                        ws.settings.terminal_anchoring = TerminalAnchoring::Top;
                        set_terminal(ws, "front-top", b"https://example.invalid/covered");
                    })
                    .unwrap();
                draw(workspace, cx);
                let ws = workspace.read(cx).unwrap();
                let pane = ws.painted_bounds("front-top").unwrap();
                let metrics = ws.surface.metrics.as_ref().unwrap();
                let at =
                    crate::stage::text_origin(metrics, pane, crate::header::HEADER, ws.settings.terminal_anchoring)
                        + point(metrics.cell_w * 3.5, metrics.line_h * 0.5);
                let uncovered_click = at + point(metrics.cell_w * 4.0, px(0.0));
                input(workspace, cx, [motion(at, None)]);
                assert!(workspace.read(cx).unwrap().surface.hovered_link.is_some());
                input(workspace, cx, [down(uncovered_click), up(uncovered_click)]);
                assert!(
                    workspace.read(cx).unwrap().surface.opened_link.is_some(),
                    "the uncovered click should open the link"
                );
                workspace
                    .update(cx, |ws, _, _| {
                        set_terminal(ws, "front-top", b"http://localhost:54321/covered");
                        assert!(ws.path_browser_connection(SESSION, "front-top").is_some());
                    })
                    .unwrap();
                draw(workspace, cx);
                input(workspace, cx, [down(at)]);
                workspace
                    .update(cx, |ws, _, _| {
                        ws.surface.opened_link = None;
                        assert!(ws.surface.drag.as_ref().and_then(Drag::selection).unwrap().click.is_some());
                        crate::workspace::tests::seed_test_terminal_follower(ws, "shelved-pane");
                        restore_shelf(ws, [0.35, 0.14, 0.48, 0.65]);
                        set_terminal(ws, "shelved-pane", b"https://example.invalid/restored");
                    })
                    .unwrap();
                draw(workspace, cx);
                let fade = Instant::now() + Duration::from_millis(230);
                workspace
                    .update(cx, |ws, _, _| {
                        advance_shelf(ws, fade);
                        assert!(ws.surface.float_shelf.morph_covers_point(at));
                        assert_eq!(ws.pane_under(at), Some("front-top"));
                    })
                    .unwrap();
                input(workspace, cx, [up(at)]);
                let ws = workspace.read(cx).unwrap();
                assert!(ws.surface.drag.is_none(), "selection must release even under the silhouette");
                assert!(ws.surface.opened_link.is_none(), "release opened a link behind the silhouette");
                assert!(ws.surface.hovered_link.is_none());

                workspace.update(cx, |ws, _, _| advance_shelf(ws, fade + Duration::from_millis(60))).unwrap();
                draw(workspace, cx);
                let ws = workspace.read(cx).unwrap();
                assert_eq!(ws.surface.hovered_link.as_ref().map(|h| h.block.as_str()), Some("shelved-pane"));
            });
            f.quiet(1, 0);
        },
    );
}

fn drop_pane(workspace: WindowHandle<Workspace>, cx: &mut App, at: Point<Pixels>) -> Option<String> {
    workspace.update(cx, |ws, window, _| ws.drop_pane_at(at, window)).unwrap()
}

#[test]
fn a_split_float_gap_blocks_an_external_file_drop_even_at_its_resize_edge() {
    with_floats("a_split_float_gap_blocks_an_external_file_drop_even_at_its_resize_edge", |workspace, cx, _| {
        let ws = workspace.read(cx).unwrap();
        let front = ws.surface.placement.floats[1].bounds;
        let gap = ws.surface.placement.dividers[0].bounds.center();
        let at = point(front.left() + px(2.0), gap.y);
        let pane = point(at.x, ws.painted_bounds("front-top").unwrap().center().y);
        assert_eq!(float_resize::handle_at(front, at), Some(Handle::Left));
        assert_eq!(float_resize::handle_at(front, pane), Some(Handle::Left));
        assert_eq!(ws.pane_under(at), Some("back-pane"));
        assert_eq!(ws.pane_under(pane), Some("front-top"));

        assert!(drop_pane(workspace, cx, at).is_none(), "drop reached the pane behind the gap");
        assert_eq!(drop_pane(workspace, cx, pane).as_deref(), Some("front-top"), "a float resize edge accepts a drop");
    });
}

#[test]
fn a_floating_divider_blocks_a_drop_inside_the_adjacent_pane() {
    with_floats("a_floating_divider_blocks_a_drop_inside_the_adjacent_pane", |workspace, cx, _| {
        let pane = workspace.read(cx).unwrap().painted_bounds("front-top").unwrap();
        let at = point(pane.center().x, pane.bottom() - px(1.0));
        input(workspace, cx, [down(at)]);
        assert!(matches!(workspace.read(cx).unwrap().surface.drag, Some(Drag::Divider { .. })));
        input(workspace, cx, [up(at)]);
        assert!(drop_pane(workspace, cx, at).is_none(), "drop reached the pane inside the divider hit area");
    });
}

#[test]
fn a_restoring_float_blocks_an_external_file_drop() {
    with_floats("a_restoring_float_blocks_an_external_file_drop", |workspace, cx, _| {
        let at = workspace.read(cx).unwrap().painted_bounds("front-top").unwrap().center();
        assert_eq!(drop_pane(workspace, cx, at).as_deref(), Some("front-top"), "the uncovered pane accepts a drop");
        workspace.update(cx, |ws, _, _| restore_shelf(ws, [0.35, 0.14, 0.48, 0.65])).unwrap();
        draw(workspace, cx);
        workspace
            .update(cx, |ws, _, _| {
                advance_shelf(ws, Instant::now() + Duration::from_millis(230));
                assert!(ws.surface.float_shelf.morph_covers_point(at));
                assert_eq!(ws.pane_under(at), Some("front-top"));
            })
            .unwrap();
        assert!(drop_pane(workspace, cx, at).is_none(), "drop reached the pane behind the silhouette");
    });
}

#[test]
fn a_moving_float_has_no_resize_region_until_it_settles() {
    with_floats("a_moving_float_has_no_resize_region_until_it_settles", |workspace, cx, mut rx| {
        workspace
            .update(cx, |ws, _, _| {
                ws.motion = crate::motion::Style::Natural;
                let mut view = ws.snapshot().raw().clone();
                view["revision"] = json!(3);
                view["windows"][0]["layers"][1]["bounds"][0] = json!(0.42);
                ws.on_view(view);
            })
            .unwrap();
        draw(workspace, cx);
        let ws = workspace.read(cx).unwrap();
        let pane = ws.painted_bounds("front-top").unwrap();
        assert_ne!(pane.left(), ws.surface.placement.floats[1].bounds.left());
        let edge = point(pane.left() + px(2.0), pane.center().y);
        input(workspace, cx, [down(edge)]);
        assert!(matches!(workspace.read(cx).unwrap().surface.drag, Some(Drag::Select(_))));
        input(workspace, cx, [up(edge)]);
        let head = pane.origin + point(px(40.0), px(12.0));
        input(workspace, cx, [down(head)]);
        let ws = workspace.read(cx).unwrap();
        let Some(Drag::Float { start, action: FloatDrag::Move, .. }) = &ws.surface.drag else {
            panic!("expected a header move during animation");
        };
        let drawn_x = f64::from((pane.left() - ws.surface.stage_area.left()).as_f32())
            / f64::from(ws.surface.stage_area.size.width.as_f32());
        assert!((start[0] - drawn_x).abs() < 1e-6);
        input(workspace, cx, [up(head)]);

        workspace.update(cx, |ws, _, _| ws.motion = crate::motion::Style::Off).unwrap();
        draw(workspace, cx);
        let settled = workspace.read(cx).unwrap().painted_bounds("front-top").unwrap();
        let edge = point(settled.left() + px(2.0), settled.center().y);
        input(workspace, cx, [down(edge)]);
        assert!(matches!(
            workspace.read(cx).unwrap().surface.drag,
            Some(Drag::Float { action: FloatDrag::Resize(Handle::Left), .. })
        ));
        input(workspace, cx, [up(edge)]);
        assert!(rx.try_recv().is_err());
    });
}

#[test]
fn each_capsule_restores_only_its_own_layer() {
    use crate::workspace::presenters::Scope;
    with_floats("each_capsule_restores_only_its_own_layer", |workspace, cx, _| {
        workspace
            .update(cx, |ws, _, cx| {
                for layer in ["back", "front"] {
                    ws.open_test_presenter_scope(Scope::Layer { tab: "w".into(), layer: layer.into() }, cx);
                }
            })
            .unwrap();
        draw(workspace, cx);
        let capsule = |cx: &App, layer: &str| {
            workspace.read(cx).unwrap().surface.float_shelf.slots().iter().find_map(|slot| match &slot.target {
                float_shelf::Target::Lent(loan) if loan.layer == layer => Some(loan.clone()),
                _ => None,
            })
        };
        let back = capsule(cx, "back").expect("back capsule");
        assert!(capsule(cx, "front").is_some());
        let restore = |cx: &mut App, loan: float_shelf::Lent| {
            workspace
                .update(cx, |ws, _, cx| {
                    let tab = ws.shelf_tab().unwrap().clone();
                    assert!(ws.valid_shelf_target(&tab, &float_shelf::Target::Lent(loan.clone())));
                    ws.restore_lent_float(&tab, loan, cx);
                })
                .unwrap();
            draw(workspace, cx);
        };
        restore(cx, back);
        assert!(capsule(cx, "back").is_none());
        let front = capsule(cx, "front").expect("front capsule remains");
        assert!(workspace.read(cx).unwrap().surface.placement.float_of("back-pane").is_some());
        restore(cx, front);
        assert!(capsule(cx, "front").is_none());
        assert!(workspace.read(cx).unwrap().surface.placement.float_of("front-top").is_some());
    });
}

#[test]
fn a_lent_float_leaves_a_restore_capsule() {
    with_floats("a_lent_float_leaves_a_restore_capsule", |workspace, cx, mut rx| {
        let open = |cx: &mut App| {
            workspace
                .update(cx, |ws, _, cx| {
                    ws.open_test_presenter_scope(
                        crate::workspace::presenters::Scope::Layer { tab: "w".into(), layer: "back".into() },
                        cx,
                    );
                })
                .unwrap();
            draw(workspace, cx);
        };
        open(cx);
        let ws = workspace.read(cx).unwrap();
        assert!(ws.surface.placement.float_of("back-pane").is_none());
        assert_eq!(ws.surface.float_shelf.slots().len(), 2, "the lent float needs a restore capsule");
        let [slot, minimized] = ws.surface.float_shelf.slots() else { unreachable!() };
        assert_eq!(minimized.target, float_shelf::Target::Layer("shelved".into()));
        let float_shelf::Target::Lent(loan) = &slot.target else { panic!("missing capsule") };
        let (loan, tab, point) = (loan.clone(), ws.shelf_tab().unwrap().clone(), slot.bounds.center());
        assert!(ws.valid_shelf_target(&tab, &slot.target));
        assert_eq!(ws.surface.float_shelf.hit(point), Some(slot));

        let restore = |loan, cx: &mut App| {
            workspace.update(cx, |ws, _, cx| ws.restore_lent_float(&tab, loan, cx)).unwrap();
            draw(workspace, cx);
        };
        restore(loan.clone(), cx);
        let ws = workspace.read(cx).unwrap();
        assert!(ws.surface.placement.float_of("back-pane").is_some());
        assert_eq!(ws.surface.float_shelf.slots().len(), 1, "the minimized capsule stays");

        open(cx);
        let token = loan.token;
        restore(loan, cx);
        assert!(
            workspace.read(cx).unwrap().surface.placement.float_of("back-pane").is_none(),
            "a stale target restored a new loan"
        );
        assert!(matches!(rx.try_recv(), Ok(Ordered::PostRestoreView { token: read_for, .. }) if read_for == token));
        assert!(rx.try_recv().is_err(), "restoring the window must not mutate Rex");
    });
}

#[test]
fn a_shelf_chip_over_a_resize_band_keeps_the_press() {
    with_floats("a_shelf_chip_over_a_resize_band_keeps_the_press", |workspace, cx, mut rx| {
        workspace
            .update(cx, |ws, _, _| {
                let chip = ws.surface.float_shelf.slots()[0].bounds.center();
                let mut view = ws.snapshot().raw().clone();
                view["revision"] = json!(3);
                let x = (chip.x - ws.surface.stage_area.left() - px(2.0)) / ws.surface.stage_area.size.width;
                let front = &mut view["windows"][0]["layers"][1];
                front["bounds"] = json!([x, 0.25, 0.5, 0.75]);
                front["blocks"].as_array_mut().unwrap().push(json!({
                    "block_id":"front-bottom", "flavor":"com.superlogical.terminal.shell",
                }));
                ws.on_view(view);
            })
            .unwrap();
        draw(workspace, cx);
        let ws = workspace.read(cx).unwrap();
        let chip = ws.surface.float_shelf.slots()[0].bounds.center();
        assert_eq!(float_resize::handle_at(ws.surface.placement.floats[1].bounds, chip), Some(Handle::Left));
        assert!(!ws.surface.placement.floats.iter().any(|f| f.layer == "shelved"));
        assert_eq!(ws.pane_under(chip), Some("front-bottom"));
        assert!(ws.has_terminal(ws.shown_id(), "front-bottom"));
        let outside = ws.surface.stage_area.origin + point(px(10.), px(60.));
        assert!(ws.surface.stage_area.contains(&outside) && ws.pane_under(outside).is_none());
        for at in [chip, outside] {
            assert!(drop_pane(workspace, cx, at).is_none());
        }
        input(workspace, cx, [down(chip)]);
        assert!(matches!(&workspace.read(cx).unwrap().surface.drag,
            Some(Drag::MinimizedFloat(press)) if press.target == float_shelf::Target::Layer("shelved".into())));
        assert!(rx.try_recv().is_err());
    });
}
