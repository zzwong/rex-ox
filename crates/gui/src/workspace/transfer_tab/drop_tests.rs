use super::*;
use crate::{
    motion::Style,
    settings::{ToolbarBehavior, ToolbarLayout},
    workspace::{host_sidebar::tests::seed_fold_workspace, tests::with_test_native_input_workspace},
};
use gpui_kit::{Modifiers, MouseButton, Pixels, Point, VisualTestContext, WindowHandle, point, px, size};

fn fixture(
    name: &str,
    run: impl FnOnce(WindowHandle<Workspace>, &mut VisualTestContext, &mut ordered_queue::OrderedRx),
) {
    with_test_native_input_workspace(module_path!(), name, |handle, cx| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let (ctl, _events, _peer) = rt.block_on(test_control_peer());
        let (queue, mut jobs) = ordered_queue::channel();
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
        run(handle, cx, &mut jobs);
        ctl.close();
    });
}

fn draw(cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear(cx);
    });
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

fn moves_to_the_named_session(name: &str, stride: f32) {
    fixture(name, |ws, cx, jobs| {
        let (from, to) = (at(cx, "sidebar-title:w:other"), at(cx, "session-name:d"));
        drag(cx, from, to, stride);
        assert!(ws.update(cx, |ws, _, _| ws.tab_reorder.carrying()).unwrap());
        release(cx, to);
        let Ok(Ordered::TransferTab(job, _)) = jobs.try_recv() else { panic!("the drop sent no move") };
        assert_eq!((job.source.as_str(), job.tab.as_str(), job.destination.as_str()), ("s", "other", "d"));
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

#[::core::prelude::v1::test]
fn a_refused_drop_says_why_and_sends_nothing() {
    fixture("a_refused_drop_says_why_and_sends_nothing", |ws, cx, jobs| {
        let mut refused = |cx: &mut VisualTestContext, from, to, session: &str, why: &str| {
            drag(cx, from, to, SLOW);
            let highlighted = ws.update(cx, |ws, _, _| {
                assert!(ws.toast.is_none(), "a held tab already said: {why}");
                ws.takes_dragged_tab(&ws.tab_transfer_scope().unwrap().host, session)
            });
            assert!(!highlighted.unwrap(), "{why}");
            release(cx, to);
            let said = ws.update(cx, |ws, _, _| ws.toast.take().map(|toast| toast.text.to_string())).unwrap();
            assert_eq!(said.as_deref(), Some(why));
            assert!(jobs.try_recv().is_err(), "{why}");
        };
        let (w, other, d) = (at(cx, "sidebar-title:w:w"), at(cx, "sidebar-title:w:other"), at(cx, "session-name:d"));
        let birch = at(cx, "session-name:birch");
        let birch_tab = point(other.x, birch.y + (other.y - w.y));
        for (to, session) in [(d, "d"), (at(cx, "session-name:s"), "s")] {
            refused(cx, birch_tab, to, session, "Show this session to move its tabs");
        }

        ws.update(cx, |ws, _, _| ws.ending.insert("d".into())).unwrap();
        refused(cx, other, d, "d", "That session is closing");

        let stamp = ws
            .update(cx, |ws, _, _| {
                let stamp = Stamp { incarnation: ws.incarnation(), connection: ws.accepted_epoch() };
                ws.tab_transfers.start_new_window(stamp);
                stamp
            })
            .unwrap();
        refused(cx, other, birch, "birch", "Another tab move is pending");
        ws.update(cx, |ws, _, _| {
            ws.tab_transfers.finish_new_window(stamp);
            ws.sidebar_state.note_tab_transfer("s", 9);
        })
        .unwrap();
        refused(cx, other, birch, "birch", "Waiting for the session to update");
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
        assert!(jobs.try_recv().is_err());
    });
}

#[::core::prelude::v1::test]
fn a_cancelled_drag_and_a_release_off_every_name_stay_silent() {
    fixture("a_cancelled_drag_and_a_release_off_every_name_stay_silent", |ws, cx, jobs| {
        let (from, to) = (at(cx, "sidebar-title:w:other"), at(cx, "session-name:d"));
        let gap = point(to.x, to.y + px(120.0));
        for (to, escape) in [(to, true), (gap, false), (at(cx, "session-name:s"), false)] {
            drag(cx, from, to, SLOW);
            if escape {
                assert!(
                    ws.update(cx, |ws, _, _| ws.takes_dragged_tab(&ws.tab_transfer_scope().unwrap().host, "d"))
                        .unwrap()
                );
                cx.simulate_keystrokes("escape");
                draw(cx);
            }
            release(cx, to);
            ws.update(cx, |ws, _, _| {
                assert!(ws.toast.is_none());
                assert!(!ws.tab_reorder.any_pending());
            })
            .unwrap();
            assert!(jobs.try_recv().is_err());
        }
    });
}
