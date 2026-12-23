use super::*;
use crate::{
    motion::Style,
    settings::{ToolbarBehavior, ToolbarLayout},
    workspace::{
        host_sidebar::tests::seed_fold_workspace,
        tests::{
            bootstrap_test_display, install_test_terminal_control, show_test_snapshot, with_test_native_input_workspace,
        },
    },
};
use gpui_kit::{
    App, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, PlatformInput, Point,
    VisualTestContext, Window, WindowHandle, point, px, size,
};
use ordered_queue::OrderedRx;
use tokio::runtime::Runtime;

#[::core::prelude::v1::test]
fn name_drop_refuses_keys_until_the_front_tab_move_is_answered() {
    use addressed_input::{Land, front_tab_input};

    front_tab_input(
        module_path!(),
        "name_drop_refuses_keys_until_the_front_tab_move_is_answered",
        |ws, cx| {
            let scope = ws.tab_transfer_scope().unwrap();
            let source = scope.session.clone();
            let target = Target { host: scope.host.clone(), session: "d".into(), before: None, slot: false };
            ws.drop_tab_on_session(Some(scope), &source, "w1".into(), target, cx);
        },
        Land::Unconfirmed,
    );
}

#[::core::prelude::v1::test]
fn slot_drop_refuses_keys_until_the_front_tab_move_is_answered() {
    use addressed_input::{Land, front_tab_input};

    front_tab_input(
        module_path!(),
        "slot_drop_refuses_keys_until_the_front_tab_move_is_answered",
        |ws, cx| {
            let scope = ws.tab_transfer_scope().unwrap();
            let source = scope.session.clone();
            ws.queue_tab_transfer(&source, "w1".into(), ("d".into(), Some("before".into())), Some(scope), false, cx)
                .unwrap();
        },
        Land::Unconfirmed,
    );
}

fn fixture(name: &str, run: impl FnOnce(WindowHandle<Workspace>, &mut VisualTestContext, &mut OrderedRx)) {
    fixture_with_peer(name, |handle, cx, mut jobs, _, _, _| run(handle, cx, &mut jobs));
}

fn fixture_with_peer(
    name: &str,
    run: impl FnOnce(WindowHandle<Workspace>, &mut VisualTestContext, OrderedRx, &Runtime, &Control, TestPeer),
) {
    with_test_native_input_workspace(module_path!(), name, |handle, cx| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let (ctl, _events, peer) = rt.block_on(test_control_peer());
        let (queue, jobs) = ordered_queue::channel();
        cx.simulate_resize(size(px(1000.0), px(700.0)));
        handle
            .update(cx, |ws, _, _| {
                ws.settings.toolbar_layout = ToolbarLayout::Left;
                ws.settings.toolbar_behavior = ToolbarBehavior::AlwaysShow;
                ws.sidebar_open = true;
                ws.motion = Style::Off;
                show_active(ws, &ctl, rt.handle(), queue);
                load_sessions(ws, &["s", "birch", "d"]);
                ws.sidebar_state.cache_view("birch", &view("birch", 4, &["b1", "b2"]));
            })
            .unwrap();
        draw(cx);
        run(handle, cx, jobs, &rt, &ctl, peer);
        ctl.close();
    });
}

fn draw(cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear(cx);
    });
}

fn type_during_drag(cx: &mut VisualTestContext) {
    cx.simulate_keystrokes("j");
    draw(cx);
    assert!(cx.update(|window, _| window.last_input_was_keyboard()));
}

fn at(cx: &mut VisualTestContext, selector: &'static str) -> Point<Pixels> {
    cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not shown")).center()
}

/// A step shorter than a row, so the lifted row stays under the pointer.
const SLOW: f32 = 4.0;
const JUMP: f32 = f32::INFINITY;

/// Holds the tab and moves it in steps of at most `stride`, painting each one.
fn drag(cx: &mut VisualTestContext, from: Point<Pixels>, to: Point<Pixels>, stride: f32) {
    cx.simulate_mouse_move(from, None, Modifiers::default());
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
    draw(cx);
    let steps = ((to.y - from.y).abs().as_f32() / stride).ceil().max(1.0) as usize;
    for step in 1..=steps {
        let part = step as f32 / steps as f32;
        let next = point(from.x + (to.x - from.x) * part, from.y + (to.y - from.y) * part);
        cx.simulate_mouse_move(next, Some(MouseButton::Left), Modifiers::default());
        draw(cx);
    }
}

fn release(cx: &mut VisualTestContext, at: Point<Pixels>) {
    cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::default());
    draw(cx);
}

fn highlighted(ws: WindowHandle<Workspace>, cx: &mut VisualTestContext) -> Option<String> {
    target(ws, cx).map(|target| target.session)
}

fn target(ws: WindowHandle<Workspace>, cx: &mut VisualTestContext) -> Option<Target> {
    ws.update(cx, |ws, window, _| ws.highlighted_target(window)).unwrap()
}

/// A point `part` of the way down the nth tab row under a session's name.
fn slot(cx: &mut VisualTestContext, name: &'static str, row: usize, part: f32) -> Point<Pixels> {
    let step = at(cx, "sidebar-title:w:other").y - at(cx, "sidebar-title:w:w").y;
    let name = at(cx, name);
    point(name.x, name.y + step * (row as f32 + 0.5 + part))
}

/// The top edges of the slot lines painted across a row.
fn lines(ws: WindowHandle<Workspace>, cx: &mut VisualTestContext) -> Vec<f32> {
    let line = ws.update(cx, |ws, _, _| crate::chrome::slot_line_color(&ws.interface_theme())).unwrap();
    cx.update(|window, _| {
        let scale = window.scale_factor();
        let quads = window.painted_quads().into_iter();
        quads
            .filter(|quad| quad.background == crate::theme::color(line).into())
            .map(|quad| quad.bounds.map(|p| p.0 / scale))
            .filter(|bounds| bounds.size.height == 2.0 && bounds.size.width > 100.0)
            .map(|bounds| bounds.origin.y)
            .collect()
    })
}

fn moves_to_the_slot_under_the_pointer(name: &str, layout: ToolbarLayout, stride: f32) {
    fixture(name, |ws, cx, jobs| {
        ws.update(cx, |ws, _, _| {
            ws.settings.toolbar_layout = layout;
            ws.sidebar_state.cache_view("d", &view("d", 4, &[]));
        })
        .unwrap();
        draw(cx);
        draw(cx);
        let (birch, d) = ("session-name:birch", "session-name:d");
        for (session, row, part, before, line_row, line_end) in [
            (birch, 0, 0.25, Some("b1"), 0, 0.0),
            (birch, 0, 0.75, Some("b2"), 0, 1.0),
            (birch, 1, 0.25, Some("b2"), 1, 0.0),
            (birch, 1, 0.75, None, 1, 1.0),
            (d, 0, 0.25, None, 0, 0.0),
            (d, 0, 0.75, None, 0, 0.0),
        ] {
            let case = format!("{session} row {row} at {part}");
            let (from, to) = (at(cx, "sidebar-title:w:other"), slot(cx, session, row, part));
            drag(cx, from, to, stride);
            type_during_drag(cx);
            let edge = slot(cx, session, line_row, line_end).y.as_f32() - 2.0 * line_end;
            let drawn = lines(ws, cx);
            assert!(matches!(drawn[..], [y] if (y - edge).abs() <= 1.0), "{case}: {drawn:?}, expected {edge}");
            release(cx, to);
            let Ok(Ordered::TransferTab(job, _)) = jobs.try_recv() else { panic!("{case}: the drop sent no move") };
            assert_eq!((job.source.as_str(), job.tab.as_str()), ("s", "other"), "{case}");
            assert_eq!(Some(job.destination.as_str()), session.strip_prefix("session-name:"), "{case}");
            assert_eq!(job.before.as_deref(), before, "{case}");
            assert_unmoved(ws, cx, jobs, &case);
            assert!(lines(ws, cx).is_empty(), "{case}: the line outlived the drag");
            ws.update(cx, |ws, _, _| ws.tab_transfers.pending = None).unwrap();
        }
    });
}

#[::core::prelude::v1::test]
fn a_slow_drag_lands_in_the_slot_under_the_pointer_on_the_left() {
    let name = "a_slow_drag_lands_in_the_slot_under_the_pointer_on_the_left";
    moves_to_the_slot_under_the_pointer(name, ToolbarLayout::Left, SLOW);
}

#[::core::prelude::v1::test]
fn a_quick_drag_lands_in_the_slot_under_the_pointer_on_the_right() {
    let name = "a_quick_drag_lands_in_the_slot_under_the_pointer_on_the_right";
    moves_to_the_slot_under_the_pointer(name, ToolbarLayout::Right, JUMP);
}

#[::core::prelude::v1::test]
fn a_slot_follows_a_tab_that_closes_and_a_missing_tab_is_refused_once() {
    let name = "a_slot_follows_a_tab_that_closes_and_a_missing_tab_is_refused_once";
    fixture_with_peer(name, |ws, cx, mut jobs, rt, ctl, mut peer| {
        let (from, to) = (at(cx, "sidebar-title:w:other"), slot(cx, "session-name:birch", 0, 0.25));
        drag(cx, from, to, SLOW);
        assert_eq!(target(ws, cx).unwrap().before.as_deref(), Some("b1"));
        ws.update(cx, |ws, _, _| ws.sidebar_state.cache_view("birch", &view("birch", 5, &["b2"]))).unwrap();
        draw(cx);
        assert_eq!(target(ws, cx).unwrap().before.as_deref(), Some("b2"));
        release(cx, to);
        let Ok(Ordered::TransferTab(mut job, _)) = jobs.try_recv() else { panic!("the drop sent no move") };

        let mut refuse = |job: &TransferTab, code: &str| {
            let mut args = json!({"session_id": "s", "window_id": "other", "to_session_id": "birch", "focus": false});
            if let Some(before) = &job.before {
                args["before_window_id"] = json!(before);
            }
            let refusal = json!({"code": code, "message": "before window window:01a2"});
            let answers = async {
                let id = request(&mut peer, "session.transfer_window", args).await;
                send(&mut peer, json!({"type": "response", "id": id, "seq": 0, "error": refusal})).await;
                assert!(tokio::time::timeout(Duration::from_millis(70), peer.next()).await.is_err(), "sent again");
            };
            let transfer = job.transfer(Ok(view("s", 5, &["w", "other"])), |method, args| ctl.request(method, args));
            rt.block_on(async { tokio::join!(transfer, answers).0 })
        };
        assert_eq!(job.before.as_deref(), Some("b2"));
        let outcome = refuse(&job, "not_found");
        for (before, code) in [(Some("b2"), "conflict"), (None, "not_found")] {
            job.before = before.map(str::to_owned);
            let Outcome::Refused(said) = refuse(&job, code) else { panic!("{code} is a refusal") };
            assert_eq!(said, format!("Couldn't move the tab: {code}: before window window:01a2"));
        }
        ws.update(cx, |ws, _, cx| {
            let stamp = Stamp { incarnation: ws.incarnation(), connection: ws.accepted_epoch() };
            ws.tab_transferred(stamp, outcome, cx);
            let said = ws.toast.take().unwrap().text.to_string();
            assert_eq!(said, "Couldn't move the tab: a tab or session is no longer available.");
            assert!(!ws.tab_transfer_pending());
        })
        .unwrap();
        assert_unmoved(ws, cx, &mut jobs, "refused");
    });
}

/// Drags over the point and releases there: no line, no notice of its own and no move.
fn takes_no_drop(
    ws: WindowHandle<Workspace>,
    cx: &mut VisualTestContext,
    jobs: &mut ordered_queue::OrderedRx,
    to: Point<Pixels>,
    case: &str,
) {
    let from = at(cx, "sidebar-title:w:other");
    let said = |ws: &Workspace| ws.toast.as_ref().map(|toast| toast.text.to_string());
    let before = ws.update(cx, |ws, _, _| said(ws)).unwrap();
    drag(cx, from, to, SLOW);
    draw(cx);
    assert_eq!((target(ws, cx), lines(ws, cx)), (None, vec![]), "{case}");
    release(cx, to);
    assert_eq!(ws.update(cx, |ws, _, _| said(ws)).unwrap(), before, "{case}");
    assert_unmoved(ws, cx, jobs, case);
}

#[::core::prelude::v1::test]
fn covered_and_clipped_rows_take_no_drop() {
    fixture("covered_and_clipped_rows_take_no_drop", |ws, cx, jobs| {
        let (from, row) = (at(cx, "sidebar-title:w:other"), slot(cx, "session-name:birch", 1, 0.25));
        drag(cx, from, row, SLOW);
        draw(cx);
        let close = at(cx, "debug-sidebar-close:birch:b2");
        cx.simulate_keystrokes("escape");
        release(cx, row);
        takes_no_drop(ws, cx, jobs, close, "a close button");

        let list = ws.update(cx, |ws, _, _| ws.sidebar_scroll.bounds()).unwrap();
        let (seen, hidden) = (slot(cx, "session-name:birch", 1, 0.2), slot(cx, "session-name:birch", 1, 0.8));
        let edge = slot(cx, "session-name:birch", 1, 0.5).y;
        cx.simulate_resize(size(px(1000.0), px(700.0) - (list.bottom() - edge)));
        draw(cx);
        draw(cx);
        takes_no_drop(ws, cx, jobs, hidden, "the clipped half of a row");
        drag(cx, from, seen, SLOW);
        assert_eq!(target(ws, cx).unwrap().before.as_deref(), Some("b2"), "the half still in view");
        cx.simulate_keystrokes("escape");
        release(cx, seen);

        let (seen, edge) = (slot(cx, "session-name:birch", 1, 0.6), slot(cx, "session-name:birch", 1, 0.8).y);
        let list = ws.update(cx, |ws, _, _| ws.sidebar_scroll.bounds()).unwrap();
        let height = cx.update(|window, _| window.viewport_size().height);
        cx.simulate_resize(size(px(1000.0), height + edge - list.bottom()));
        draw(cx);
        draw(cx);
        let list = ws.update(cx, |ws, _, _| ws.sidebar_scroll.bounds()).unwrap();
        assert!(list.contains(&seen) && list.bottom() <= edge + px(1.0));
        takes_no_drop(ws, cx, jobs, seen, "a half whose line is clipped");
    });
}

#[::core::prelude::v1::test]
fn an_empty_session_takes_no_drop_on_its_row_while_it_folds() {
    fixture("an_empty_session_takes_no_drop_on_its_row_while_it_folds", |ws, cx, jobs| {
        ws.update(cx, |ws, _, _| ws.sidebar_state.cache_view("d", &view("d", 4, &[]))).unwrap();
        draw(cx);
        let (from, to) = (at(cx, "sidebar-title:w:other"), slot(cx, "session-name:d", 0, 0.25));
        drag(cx, from, to, SLOW);
        assert_eq!(target(ws, cx).unwrap().session, "d");
        ws.update(cx, |ws, _, cx| {
            ws.motion = Style::Natural;
            ws.toggle_session_collapsed("d", cx);
            assert!(!ws.session_folds.is_empty());
        })
        .unwrap();
        draw(cx);
        assert!(ws.update(cx, |ws, _, _| !ws.session_folds.is_empty()).unwrap(), "the row is still folding");
        assert_eq!((target(ws, cx), lines(ws, cx)), (None, vec![]));
        release(cx, to);
        assert_unmoved(ws, cx, jobs, "folding");
    });
}

#[::core::prelude::v1::test]
fn an_old_tab_list_takes_no_drop_between_its_tabs() {
    fixture("an_old_tab_list_takes_no_drop_between_its_tabs", |ws, cx, jobs| {
        ws.update(cx, |ws, _, _| ws.sidebar_state.note_tab_transfer("birch", 9)).unwrap();
        let (from, name) = (at(cx, "sidebar-title:w:other"), at(cx, "session-name:birch"));
        for (row, part) in [(0, 0.25), (1, 0.75)] {
            let to = slot(cx, "session-name:birch", row, part);
            drag(cx, from, to, SLOW);
            assert_eq!((target(ws, cx), lines(ws, cx)), (None, vec![]));
            release(cx, to);
            let said = ws.update(cx, |ws, _, _| ws.toast.take().map(|toast| toast.text.to_string())).unwrap();
            assert_eq!(said.as_deref(), Some("Waiting for the session to update"));
            assert_unmoved(ws, cx, jobs, "an old list");
        }
        drag(cx, from, name, SLOW);
        release(cx, name);
        let Ok(Ordered::TransferTab(job, _)) = jobs.try_recv() else { panic!("the drop sent no move") };
        assert_eq!((job.destination.as_str(), job.before.as_deref()), ("birch", None));
    });
}

#[::core::prelude::v1::test]
fn a_refused_drop_reads_an_old_tab_list_again_once() {
    let name = "a_refused_drop_reads_an_old_tab_list_again_once";
    fixture_with_peer(name, |ws, cx, mut jobs, rt, _, mut peer| {
        let (tx, mut replies) = mpsc::unbounded_channel();
        ws.update(cx, |ws, _, _| {
            ws.msg_tx = tx;
            ws.sidebar_state.note_tab_transfer("birch", 9);
            ws.refresh_tab_session("birch", 9);
        })
        .unwrap();
        draw(cx);
        let reads = |peer: &mut TestPeer| {
            rt.block_on(async {
                let mut ids = Vec::new();
                while let Ok(frame) = tokio::time::timeout(Duration::from_millis(70), peer.next()).await {
                    let sent: Value = serde_json::from_str(&frame.unwrap().unwrap().into_text().unwrap()).unwrap();
                    assert_ne!(sent["method"], "session.transfer_window");
                    if sent["method"] == "session.view" && sent["payload"]["session_id"] == "birch" {
                        ids.push(sent["id"].clone());
                    }
                }
                ids
            })
        };
        let mut answer = |cx: &mut VisualTestContext, peer: &mut TestPeer, mut reply: Value| {
            reply["type"] = json!("response");
            reply["seq"] = json!(0);
            let read = rt.block_on(async {
                send(peer, reply).await;
                loop {
                    let sent = tokio::time::timeout(Duration::from_secs(2), replies.recv()).await.unwrap().unwrap();
                    if matches!(&sent, Msg::SessionView { session, .. } if session == "birch") {
                        return sent;
                    }
                }
            });
            ws.update(cx, |ws, _, cx| ws.on_msg(read, cx)).unwrap();
            draw(cx);
        };
        let (from, to) = (at(cx, "sidebar-title:w:other"), slot(cx, "session-name:birch", 1, 0.25));
        let mut refused = |cx: &mut VisualTestContext| {
            drag(cx, from, to, SLOW);
            release(cx, to);
            let said = ws.update(cx, |ws, _, _| ws.toast.take().map(|toast| toast.text.to_string())).unwrap();
            assert_eq!(said.as_deref(), Some("Waiting for the session to update"));
            assert_unmoved(ws, cx, &mut jobs, "an old list");
        };

        let first = reads(&mut peer);
        assert_eq!(first.len(), 1, "the read after the move");
        refused(cx);
        assert!(reads(&mut peer).is_empty(), "a read was already under way");
        answer(cx, &mut peer, json!({"id": first[0], "error": {"code": "internal", "message": "fixture"}}));
        assert!(reads(&mut peer).is_empty(), "a drop during the read queued another");
        refused(cx);
        refused(cx);
        let again = reads(&mut peer);
        assert_eq!(again.len(), 1, "reads after two refused drops");
        answer(cx, &mut peer, json!({"id": again[0], "payload": view("birch", 9, &["b1", "b3", "b2"])}));
        assert!(reads(&mut peer).is_empty(), "the list is current");
        drag(cx, from, to, SLOW);
        release(cx, to);
        let Ok(Ordered::TransferTab(job, _)) = jobs.try_recv() else { panic!("the drop sent no move") };
        assert_eq!((job.destination.as_str(), job.before.as_deref()), ("birch", Some("b3")));
    });
}

fn press(window: &mut Window, cx: &mut App, at: Point<Pixels>) {
    let down = MouseDownEvent { button: MouseButton::Left, position: at, click_count: 1, ..Default::default() };
    window.dispatch_event(PlatformInput::MouseDown(down), cx);
}

/// Called inside one update, so nothing is painted between the two events.
fn move_and_release(window: &mut Window, cx: &mut App, to: Point<Pixels>) {
    let held = Some(MouseButton::Left);
    let moved = MouseMoveEvent { position: to, pressed_button: held, ..Default::default() };
    window.dispatch_event(PlatformInput::MouseMove(moved), cx);
    let up = MouseUpEvent { button: MouseButton::Left, position: to, click_count: 1, ..Default::default() };
    window.dispatch_event(PlatformInput::MouseUp(up), cx);
}

#[::core::prelude::v1::test]
fn the_right_resize_strip_blocks_tab_drops() {
    fixture("the_right_resize_strip_blocks_tab_drops", |ws, cx, jobs| {
        ws.update(cx, |ws, _, _| ws.settings.toolbar_layout = ToolbarLayout::Right).unwrap();
        draw(cx);
        draw(cx);
        let from = at(cx, "sidebar-title:w:other");
        let row = slot(cx, "session-name:birch", 0, 0.25);
        let left = ws.update(cx, |ws, _, _| ws.sidebar_scroll.bounds().left()).unwrap();
        let strip = point(left + px(3.0), row.y);
        let results = [false, true].map(|type_key| {
            drag(cx, from, strip, JUMP);
            if type_key {
                type_during_drag(cx);
            }
            let painted = lines(ws, cx);
            release(cx, strip);
            let moved = jobs.try_recv().is_ok();
            ws.update(cx, |ws, _, _| ws.tab_transfers.pending = None).unwrap();
            (painted, moved)
        });
        assert_eq!(results, [(vec![], false), (vec![], false)], "line and move without and with typing");
    });
}

#[::core::prelude::v1::test]
fn a_lifted_tab_blocks_a_name_until_repaint() {
    fixture("a_lifted_tab_blocks_a_name_until_repaint", |ws, cx, jobs| {
        let (from, name) = (at(cx, "sidebar-title:w:other"), at(cx, "session-name:d"));
        drag(cx, from, point(px(500.0), name.y), JUMP);
        cx.update(|window, cx| move_and_release(window, cx, name));
        assert_unmoved(ws, cx, jobs, "the lifted tab still covers the name");
    });
}

#[::core::prelude::v1::test]
fn a_release_lands_at_the_last_painted_line() {
    fixture("a_release_lands_at_the_last_painted_line", |ws, cx, jobs| {
        let from = at(cx, "sidebar-title:w:other");
        let (upper, lower) = (slot(cx, "session-name:birch", 0, 0.45), slot(cx, "session-name:birch", 0, 0.55));

        cx.simulate_mouse_move(from, None, Modifiers::default());
        cx.update(|window, cx| {
            press(window, cx, from);
            move_and_release(window, cx, upper);
        });
        draw(cx);
        assert_unmoved(ws, cx, jobs, "no paint since the press");

        // The name was painted under the pointer, so no line has shown yet.
        let name = at(cx, "session-name:birch");
        drag(cx, from, name, SLOW);
        cx.update(|window, cx| move_and_release(window, cx, upper));
        draw(cx);
        assert_unmoved(ws, cx, jobs, "no line painted");

        drag(cx, from, upper, SLOW);
        assert_eq!(lines(ws, cx).len(), 1);
        cx.update(|window, cx| move_and_release(window, cx, lower));
        let Ok(Ordered::TransferTab(job, _)) = jobs.try_recv() else { panic!("the drop sent no move") };
        assert_eq!((job.destination.as_str(), job.before.as_deref()), ("birch", Some("b1")));
        ws.update(cx, |ws, _, _| ws.tab_transfers.pending = None).unwrap();
        draw(cx);

        let d = at(cx, "session-name:d");
        drag(cx, from, upper, SLOW);
        cx.update(|window, cx| move_and_release(window, cx, d));
        draw(cx);
        assert_unmoved(ws, cx, jobs, "the line was in another session");
        assert!(ws.update(cx, |ws, _, _| ws.toast.is_none()).unwrap());
    });
}

#[::core::prelude::v1::test]
fn a_second_drag_does_not_land_at_the_first_ones_line() {
    fixture("a_second_drag_does_not_land_at_the_first_ones_line", |ws, cx, jobs| {
        let (from, d) = (at(cx, "sidebar-title:w:other"), at(cx, "session-name:d"));
        let (upper, lower) = (slot(cx, "session-name:birch", 0, 0.25), slot(cx, "session-name:birch", 0, 0.75));
        let off = point(d.x, d.y + px(120.0));
        for (to, lands) in [(lower, None), (d, Some("d"))] {
            drag(cx, from, upper, SLOW);
            assert_eq!(lines(ws, cx).len(), 1);
            cx.update(|window, cx| {
                move_and_release(window, cx, off);
                press(window, cx, from);
                move_and_release(window, cx, to);
            });
            let sent = match jobs.try_recv() {
                Ok(Ordered::TransferTab(job, _)) => Some((job.destination, job.before)),
                _ => None,
            };
            assert_eq!(sent, lands.map(|session| (session.to_owned(), None)));
            assert_unmoved(ws, cx, jobs, "the second drag");
            ws.update(cx, |ws, _, _| ws.tab_transfers.pending = None).unwrap();
            draw(cx);
        }
    });
}

#[::core::prelude::v1::test]
fn a_row_under_a_notice_takes_no_drop() {
    fixture("a_row_under_a_notice_takes_no_drop", |ws, cx, jobs| {
        ws.update(cx, |ws, _, _| {
            ws.settings.notification_position = crate::settings::NotificationPosition::TopLeft;
            load_sessions(ws, &["birch", "s", "d"]);
        })
        .unwrap();
        draw(cx);
        let (from, to) = (at(cx, "sidebar-title:w:other"), slot(cx, "session-name:birch", 0, 0.75));
        drag(cx, from, to, SLOW);
        assert!(target(ws, cx).is_some());
        cx.simulate_keystrokes("escape");
        release(cx, to);
        ws.update(cx, |ws, _, _| {
            ws.toast("This notification covers the row", true);
            ws.toast.as_mut().unwrap().start -= Duration::from_millis(300);
        })
        .unwrap();
        takes_no_drop(ws, cx, jobs, to, "a notice");
        ws.update(cx, |ws, _, cx| {
            ws.toast = None;
            let text = "This notification covers the row ".repeat(8);
            ws.show_remote_control_notice(text.into(), cx);
        })
        .unwrap();
        takes_no_drop(ws, cx, jobs, to, "a remote control notice");
    });
}

/// Nothing was sent: neither a queued move nor a reorder, which skips the queue.
fn assert_unmoved(
    ws: WindowHandle<Workspace>,
    cx: &mut VisualTestContext,
    jobs: &mut ordered_queue::OrderedRx,
    case: &str,
) {
    assert!(jobs.try_recv().is_err(), "{case}");
    ws.update(cx, |ws, _, _| {
        assert!(!ws.tab_reorder.any_pending(), "{case}");
        assert_eq!(ws.shown_tab_order(), ["w", "other"], "{case}");
    })
    .unwrap();
}

fn moves_to_the_named_session(name: &str, stride: f32) {
    fixture(name, |ws, cx, jobs| {
        let (from, to) = (at(cx, "sidebar-title:w:other"), at(cx, "session-name:d"));
        drag(cx, from, to, stride);
        type_during_drag(cx);
        let wash = ws.update(cx, |ws, _, _| crate::theme::alpha(ws.interface_theme().accent, 0.30)).unwrap();
        assert!(cx.update(|window, _| window.painted_quads().iter().any(|quad| quad.background == wash.into())));
        assert_eq!(highlighted(ws, cx).as_deref(), Some("d"));
        release(cx, to);
        let Ok(Ordered::TransferTab(job, _)) = jobs.try_recv() else { panic!("the drop sent no move") };
        assert_eq!((job.source.as_str(), job.tab.as_str(), job.destination.as_str()), ("s", "other", "d"));
        assert_eq!(job.before, None);
        assert!(jobs.try_recv().is_err());
        assert!(ws.update(cx, |ws, _, _| ws.toast.is_none()).unwrap());
    });
}

#[::core::prelude::v1::test]
fn a_quick_drag_moves_the_tab_to_the_named_session() {
    moves_to_the_named_session("a_quick_drag_moves_the_tab_to_the_named_session", JUMP);
}

#[::core::prelude::v1::test]
fn a_slow_drag_reaches_the_name_under_the_lifted_tab() {
    moves_to_the_named_session("a_slow_drag_reaches_the_name_under_the_lifted_tab", SLOW);
}

#[::core::prelude::v1::test]
fn a_slow_drag_within_the_list_still_reorders() {
    fixture("a_slow_drag_within_the_list_still_reorders", |ws, cx, jobs| {
        let (from, to) = (at(cx, "sidebar-title:w:other"), at(cx, "sidebar-title:w:w"));
        drag(cx, from, to, SLOW);
        release(cx, to);
        ws.update(cx, |ws, _, _| assert_eq!(ws.shown_tab_order(), ["other", "w"])).unwrap();
        assert!(!matches!(jobs.try_recv(), Ok(Ordered::TransferTab(..))));
    });
}

async fn run_hidden_drop(job: TransferTab, keep: bool, reply: &str) -> Msg {
    let (ctl, _events, mut peer) = control::test_support::with_short_reply_deadlines(test_control_peer()).await;
    let attachments = Attachments::new(ctl.clone(), ctl.connection(), "s".into());
    let source = json!({"session_id":"birch"});
    let view = view("birch", 4, if reply == "only" { &["b1"][..] } else { &["b1", "b2"] });
    let held = if keep {
        let mut tx = attachments.begin(ctl.connection()).await.unwrap();
        let (result, ()) = tokio::join!(tx.attach_without_ownership("birch"), async {
            let id = request(&mut peer, "session.attach", source.clone()).await;
            send(&mut peer, json!({"type":"response", "id":id, "seq":0, "payload":{"view":view}})).await;
        });
        result.unwrap();
        Some(tx.keep_for_forward("birch", "pane".into()))
    } else {
        None
    };
    let mut args = json!({"session_id":"birch", "window_id":"b1", "to_session_id":job.destination, "focus":false});
    if let Some(before) = &job.before {
        args["before_window_id"] = json!(before);
    }
    let (tx, mut replies) = mpsc::unbounded_channel();
    tokio::join!(job.run(&attachments, &tx, 1), async {
        let id = request(&mut peer, if keep { "session.view" } else { "session.attach" }, source.clone()).await;
        send(&mut peer, json!({"type":"response", "id":id, "seq":0, "payload":{"view":view}})).await;
        if reply != "only" {
            let id = request(&mut peer, "session.transfer_window", args).await;
            let mut response = json!({"type":"response", "id":id, "seq":0});
            match reply {
                "moved" => response["payload"] = json!({"revision":6, "to_revision":7}),
                "not_found" => response["error"] = json!({"code":"not_found", "message":"anchor gone"}),
                "lost" => {}
                _ => unreachable!(),
            }
            if reply != "lost" {
                send(&mut peer, response).await;
            }
        }
        if !keep {
            let id = request(&mut peer, "session.detach", source).await;
            send(&mut peer, json!({"type":"response", "id":id, "seq":0, "payload":{}})).await;
        }
        assert!(tokio::time::timeout(Duration::from_millis(70), peer.next()).await.is_err(), "unexpected RPC");
    });
    ctl.close();
    drop(held);
    replies.try_recv().unwrap()
}

fn hidden_drag(name: &str, destination: &str, slot_drop: bool, cases: &[(&str, Option<&str>)]) {
    fixture_with_peer(name, |ws, cx, mut jobs, rt, ctl, _| {
        let flags = TabFlags { muted: true, unread: true };
        let focus = ws
            .update(cx, |ws, window, cx| {
                ws.attention = crate::attention::Store::at(None, ws.endpoint());
                ws.attention.set_tab("birch", "b1", flags);
                ws.attachments = Some(Attachments::new(ctl.clone(), ctl.connection(), "s".into()));
                ws.surface.focus.focus(window, cx);
                window.focused(cx).unwrap()
            })
            .unwrap();
        for (reply, notice) in cases.iter().copied() {
            let from = slot(cx, "session-name:birch", 0, 0.5);
            let to = if slot_drop { slot(cx, "session-name:s", 0, 0.75) } else { at(cx, "session-name:d") };
            drag(cx, from, to, SLOW);
            assert_eq!(highlighted(ws, cx).as_deref(), Some(destination));
            release(cx, to);
            let Ok(Ordered::TransferTab(job, None)) = jobs.try_recv() else { panic!("no move without a focus hold") };
            assert_eq!((job.source.as_str(), job.tab.as_str(), job.destination.as_str()), ("birch", "b1", destination));
            assert_eq!(job.before.as_deref(), slot_drop.then_some("other"));
            let result = rt.block_on(run_hidden_drop(job, !slot_drop, reply));
            ws.update(cx, |ws, window, cx| {
                ws.on_msg(result, cx);
                assert_eq!(ws.toast.take().as_ref().map(|t| t.text.as_ref()), notice);
                assert_eq!(ws.attention.tab(if notice.is_some() { "birch" } else { destination }, "b1"), flags);
                assert_eq!((ws.shown_id(), ws.main_tab_id()), ("s", Some("w")));
                assert_eq!(ws.is_switching(), reply == "moved" && destination != "s");
                if reply == "moved" && destination == "s" {
                    let chosen = ws.local_pane_focus.as_ref().and_then(|f| f.tab_choice.as_ref());
                    assert_eq!(chosen.map(|(_, _, tab)| tab.as_str()), Some("b1"));
                }
                assert_eq!(window.focused(cx).as_ref(), Some(&focus));
            })
            .unwrap();
            assert_unmoved(ws, cx, &mut jobs, reply);
        }
    });
}

#[::core::prelude::v1::test]
fn a_hidden_tab_moves_to_a_hidden_session_name() {
    hidden_drag("a_hidden_tab_moves_to_a_hidden_session_name", "d", false, &[("moved", None)]);
}

#[::core::prelude::v1::test]
fn a_hidden_tab_moves_into_a_shown_slot_and_selects_the_moved_tab() {
    hidden_drag(
        "a_hidden_tab_moves_into_a_shown_slot_and_selects_the_moved_tab",
        "s",
        true,
        &[
            ("not_found", Some(SLOT_GONE)),
            ("lost", Some(NOT_CONFIRMED)),
            ("only", Some("Couldn't move the tab: This is the session's only tab")),
            ("moved", None),
        ],
    );
}

fn hidden_drop_with_input(name: &str, destination: &str) {
    fixture_with_peer(name, |ws, cx, jobs, rt, ctl, mut peer| {
        let (tx, mut replies) = mpsc::unbounded_channel();
        let attachments = Attachments::new(ctl.clone(), ctl.connection(), "s".into());
        ws.update(cx, |ws, window, cx| {
            install_test_terminal_control(ws, ctl.clone(), rt.handle().clone(), |err| panic!("{err}"));
            bootstrap_test_display(ws, "s", ctl.connection());
            ws.msg_tx = tx.clone();
            let mut shown = active_view("s", 6, &["w", "other"]);
            shown["windows"][0] = json!({"window_id":"w", "focused_block_id":"pane", "layers":[{
                "kind":"tiled", "layout":{"block_id":"pane"},
                "blocks":[{"block_id":"pane", "flavor":"com.superlogical.terminal.shell", "ui":["terminal"]}]
            }]});
            ws.terminals.install_test_follower("pane");
            show_test_snapshot(ws, shown);
            ws.open_test_presenter("other", cx);
            window.activate_window();
            ws.surface.focus.focus(window, cx);
            assert!(ws.main_surface_target(cx).is_some());
            drop(rt.spawn(run_ordered(jobs, ctl.clone(), attachments, tx, ws.incarnation())));
        })
        .unwrap();
        draw(cx);
        let from = slot(cx, "session-name:birch", 0, 0.5);
        let to = at(cx, if destination == "d" { "session-name:d" } else { "session-name:s" });
        drag(cx, from, to, SLOW);
        release(cx, to);
        rt.block_on(async {
            let source = json!({"session_id":"birch"});
            let id = request(&mut peer, "session.attach", source.clone()).await;
            answer(&mut peer, id, json!({"view":view("birch",4,&["b1","b2"])})).await;
            let args = json!({"session_id":"birch", "window_id":"b1", "to_session_id":destination, "focus":false});
            let transfer = request(&mut peer, "session.transfer_window", args).await;
            let keys = ['x', 'y'].map(rex_core::keys::RexKey::typed);
            ws.update(cx, |ws, _, cx| {
                assert!(ws.tab_move_pending());
                keys.iter().for_each(|key| ws.send_key(key.clone(), cx));
            })
            .unwrap();
            for key in keys {
                let payload = json!({"session_id":"s", "block_id":"pane", "key":key.to_json()});
                let id = request(&mut peer, "client.key", payload).await;
                answer(&mut peer, id, json!({"handled":false})).await;
            }
            assert!(tokio::time::timeout(Duration::from_millis(70), peer.next()).await.is_err());
            if destination == "s" {
                return;
            }
            ws.update(cx, |ws, _, _| ws.choose_switch_target()).unwrap();
            answer(&mut peer, transfer, json!({"revision":6, "to_revision":7})).await;
            let id = request(&mut peer, "session.detach", source).await;
            answer(&mut peer, id, json!({})).await;
            let install = |cx: &mut VisualTestContext, msg| ws.update(cx, |ws, _, cx| ws.on_msg(msg, cx)).unwrap();
            install(cx, next_reply(&mut replies).await);
            for _ in 0..2 {
                let rpc = next_rpc(&mut peer, "session.view").await;
                assert_eq!(rpc["method"], "session.view");
                let view = match rpc["payload"]["session_id"].as_str() {
                    Some("birch") => active_view("birch", 6, &["b2"]),
                    Some("d") => active_view("d", 7, &["d1", "b1"]),
                    _ => panic!("unexpected read: {rpc}"),
                };
                answer(&mut peer, rpc["id"].clone(), view).await;
                install(cx, next_reply(&mut replies).await);
            }
            draw(cx);
            ws.update(cx, |ws, window, _| {
                assert!(ws.sidebar_state.cached_tab("birch", "b1").is_none());
                assert!(ws.sidebar_state.cached_tab("d", "b1").is_some());
                assert_eq!((ws.shown_id(), ws.main_tab_id()), ("s", Some("w")));
                assert!(ws.surface.focus.is_focused(window));
            })
            .unwrap();
        });
    });
}

#[::core::prelude::v1::test]
fn a_pending_hidden_to_hidden_drop_keeps_main_input_and_focus_through_readback() {
    hidden_drop_with_input("a_pending_hidden_to_hidden_drop_keeps_main_input_and_focus_through_readback", "d");
}

#[::core::prelude::v1::test]
fn a_pending_hidden_to_shown_drop_keeps_main_input() {
    hidden_drop_with_input("a_pending_hidden_to_shown_drop_keeps_main_input", "s");
}

#[::core::prelude::v1::test]
fn a_hidden_source_goes_stale_or_closes_during_the_drag() {
    fixture("a_hidden_source_goes_stale_or_closes_during_the_drag", |ws, cx, jobs| {
        let (from, to) = (slot(cx, "session-name:birch", 0, 0.5), at(cx, "session-name:d"));
        drag(cx, from, to, SLOW);
        ws.update(cx, |ws, _, _| ws.sidebar_state.note_tab_transfer("birch", 9)).unwrap();
        draw(cx);
        assert!(highlighted(ws, cx).is_none());
        release(cx, to);
        assert_unmoved(ws, cx, jobs, "stale source");
        ws.update(cx, |ws, _, _| {
            assert_eq!(ws.toast.take().unwrap().text.as_ref(), "Waiting for the session to update");
            ws.sidebar_state.cache_view("birch", &view("birch", 9, &["b1", "b2"]));
        })
        .unwrap();
        drag(cx, from, to, SLOW);
        assert!(highlighted(ws, cx).is_some());
        ws.update(cx, |ws, _, _| load_sessions(ws, &["s", "d"])).unwrap();
        draw(cx);
        let to = at(cx, "session-name:d");
        release(cx, to);
        assert_unmoved(ws, cx, jobs, "closed source");
    });
}

#[::core::prelude::v1::test]
fn a_hidden_tab_can_reorder_but_cannot_drag_outside() {
    fixture("a_hidden_tab_can_reorder_but_cannot_drag_outside", |ws, cx, jobs| {
        let from = slot(cx, "session-name:birch", 0, 0.5);
        let outside = point(px(-10.0), from.y);
        drag(cx, from, outside, JUMP);
        release(cx, outside);
        assert_unmoved(ws, cx, jobs, "outside");
        let to = slot(cx, "session-name:birch", 1, 0.75);
        drag(cx, from, to, SLOW);
        release(cx, to);
        ws.update(cx, |ws, _, _| assert!(ws.tab_reorder.pending("birch"))).unwrap();
        assert!(jobs.try_recv().is_err());
    });
}

#[::core::prelude::v1::test]
fn a_refused_drop_says_why_and_sends_nothing() {
    fixture("a_refused_drop_says_why_and_sends_nothing", |ws, cx, jobs| {
        let mut refused = |cx: &mut VisualTestContext, from, to, why: &str| {
            drag(cx, from, to, SLOW);
            assert!(ws.update(cx, |ws, _, _| ws.toast.is_none()).unwrap(), "a held tab already said: {why}");
            assert_eq!((highlighted(ws, cx), lines(ws, cx)), (None, vec![]), "{why}");
            release(cx, to);
            let said = ws.update(cx, |ws, _, _| ws.toast.take().map(|toast| toast.text.to_string())).unwrap();
            assert_eq!(said.as_deref(), Some(why));
            assert_unmoved(ws, cx, jobs, why);
        };
        let (other, d) = (at(cx, "sidebar-title:w:other"), at(cx, "session-name:d"));
        let birch = at(cx, "session-name:birch");

        for (closing, to) in [("d", d), ("s", birch)] {
            ws.update(cx, |ws, _, _| ws.ending.insert(closing.into())).unwrap();
            refused(cx, other, to, "That session is closing");
            ws.update(cx, |ws, _, _| ws.ending.remove(closing)).unwrap();
        }

        let stamp = ws
            .update(cx, |ws, _, _| {
                let stamp = Stamp { incarnation: ws.incarnation(), connection: ws.accepted_epoch() };
                ws.tab_transfers.start_new_window(stamp);
                stamp
            })
            .unwrap();
        let slot = slot(cx, "session-name:birch", 0, 0.25);
        refused(cx, other, birch, "Another tab move is pending");
        refused(cx, other, slot, "Another tab move is pending");
        ws.update(cx, |ws, _, _| {
            ws.tab_transfers.finish_new_window(stamp);
            load_sessions(ws, &["s", "birch", "d", ""]);
            let scope = ws.tab_transfer_scope().unwrap();
            assert_eq!(ws.check_tab_drop(Some(&scope), "s", "other", &scope.host, "", false), Err(NotSent::NotReady));
            load_sessions(ws, &["s", "birch", "d"]);
            ws.sidebar_state.note_tab_transfer("s", 9);
        })
        .unwrap();
        refused(cx, other, birch, "Waiting for the session to update");
    });
}

#[::core::prelude::v1::test]
fn a_drop_on_another_host_says_why() {
    fixture("a_drop_on_another_host_says_why", |ws, cx, jobs| {
        ws.update(cx, |ws, _, _| {
            seed_fold_workspace(ws, "unix:///builder.sock");
            show_test_session(ws, "s");
            ws.on_view(active_view("s", 6, &["w", "other"]));
            load_sessions(ws, &["s"]);
        })
        .unwrap();
        draw(cx);
        let row = cx.debug_bounds("session-name:s").unwrap();
        let from = point(row.center().x, row.center().y + row.size.height);
        let to = at(cx, "session-name:logs");
        drag(cx, from, to, SLOW);
        release(cx, to);
        ws.update(cx, |ws, _, _| {
            assert_eq!(ws.toast.as_ref().map(|t| t.text.as_ref()), Some("Tabs can't move to another host"));
        })
        .unwrap();
        assert_unmoved(ws, cx, jobs, "another host");
    });
}

#[::core::prelude::v1::test]
fn a_cancelled_drag_and_a_release_off_every_name_stay_silent() {
    fixture("a_cancelled_drag_and_a_release_off_every_name_stay_silent", |ws, cx, jobs| {
        let (from, to) = (at(cx, "sidebar-title:w:other"), at(cx, "session-name:d"));
        let gap = point(to.x, to.y + px(120.0));
        let slot = slot(cx, "session-name:birch", 0, 0.25);
        for (to, escape) in [(to, true), (slot, true), (gap, false), (at(cx, "session-name:s"), false)] {
            drag(cx, from, to, SLOW);
            if escape {
                assert!(highlighted(ws, cx).is_some());
                cx.simulate_keystrokes("escape");
                draw(cx);
            }
            release(cx, to);
            assert!(ws.update(cx, |ws, _, _| ws.toast.is_none()).unwrap());
            assert_unmoved(ws, cx, jobs, "silent");
        }
    });
}

fn release_over_the_buttons(name: &str, layout: ToolbarLayout) {
    fixture(name, |ws, cx, jobs| {
        ws.update(cx, |ws, _, _| ws.settings.toolbar_layout = layout).unwrap();
        draw(cx);
        draw(cx);
        for (button, closing) in [("+", false), ("chevron", false), ("+", true), ("chevron", true)] {
            let case = format!("{button}, closing: {closing}");
            let (from, name) = (at(cx, "sidebar-title:w:other"), at(cx, "session-name:d"));
            drag(cx, from, name, SLOW);
            draw(cx);
            let buttons = cx.debug_bounds("session-buttons:d").expect("hovering a name shows its buttons");
            let x = if button == "+" { buttons.left() + px(6.0) } else { buttons.right() - px(6.0) };
            let over = point(x, buttons.center().y);
            ws.update(cx, |ws, _, _| closing.then(|| ws.ending.insert("d".into()))).unwrap();
            cx.simulate_mouse_move(over, Some(MouseButton::Left), Modifiers::default());
            draw(cx);
            draw(cx);
            assert!(cx.debug_bounds("session-buttons:d").is_some(), "the row lost its hover: {case}");
            type_during_drag(cx);
            let lit = highlighted(ws, cx);
            release(cx, over);
            let said = ws.update(cx, |ws, _, _| ws.toast.take().map(|toast| toast.text.to_string())).unwrap();
            let sent = matches!(jobs.try_recv(), Ok(Ordered::TransferTab(..)));
            assert_eq!((lit, said, sent), (None, None, false), "highlight, notice, move: {case}");
            assert_unmoved(ws, cx, jobs, &case);
            ws.update(cx, |ws, _, _| ws.ending.remove("d")).unwrap();
        }
    });
}

#[::core::prelude::v1::test]
fn a_release_over_a_names_buttons_does_nothing_on_the_left() {
    release_over_the_buttons("a_release_over_a_names_buttons_does_nothing_on_the_left", ToolbarLayout::Left);
}

#[::core::prelude::v1::test]
fn a_release_over_a_names_buttons_does_nothing_on_the_right() {
    release_over_the_buttons("a_release_over_a_names_buttons_does_nothing_on_the_right", ToolbarLayout::Right);
}
