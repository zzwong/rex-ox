use std::{cell::Cell, rc::Rc};

use gpui_kit::{VisualTestContext, point, px, size};
use serde_json::json;

use crate::{
    motion::Style,
    settings::{ToolbarBehavior, ToolbarLayout},
    workspace::{
        Command,
        tests::{mark_test_attached, show_test_snapshot, with_test_native_input_workspace},
    },
};

use super::{TOOLBAR_LINGER, TOOLBAR_REVEAL};

fn draw(cx: &mut VisualTestContext) {
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

fn change_edge(to: ToolbarLayout) -> Command {
    Command::Setting("client.setting.interface.toolbar.layout", Some(json!(to.key())))
}

fn tabs(count: usize) -> serde_json::Value {
    let windows: Vec<_> =
        (0..count).map(|i| json!({"window_id": format!("w{i}"), "name": format!("Lab {i}"), "layers": []})).collect();
    json!({"active_window_id": format!("w{}", count - 1), "windows": windows})
}

#[::core::prelude::v1::test]
fn flipping_a_folded_toolbar_lands_the_new_tab_and_scroll_without_replacing_focus() {
    with_test_native_input_workspace(
        module_path!(),
        "flipping_a_folded_toolbar_lands_the_new_tab_and_scroll_without_replacing_focus",
        |workspace, cx| {
            cx.simulate_window_resize(workspace.into(), size(px(820.0), px(620.0)));
            for behavior in [ToolbarBehavior::ShowOnHover, ToolbarBehavior::Hidden] {
                for (from, to) in
                    [(ToolbarLayout::Above, ToolbarLayout::Below), (ToolbarLayout::Below, ToolbarLayout::Above)]
                {
                    workspace
                        .update(cx, |ws, window, cx| {
                            mark_test_attached(ws);
                            show_test_snapshot(ws, tabs(1));
                            ws.settings.toolbar_behavior = behavior;
                            ws.command_in(change_edge(from), window, cx);
                            ws.motion = Style::Off;
                            ws.toolbar_pointer(Some((if from.is_below() { 619.0 } else { 1.0 }, 620.0)), window, cx);
                            ws.reveal_toolbar(cx);
                        })
                        .unwrap();
                    draw(cx);
                    let focus = workspace
                        .update(cx, |ws, window, cx| {
                            ws.toolbar_pointer(Some((310.0, 620.0)), window, cx);
                            ws.toolbar.tab_focus["w0"].clone()
                        })
                        .unwrap();
                    cx.run_until_parked();
                    cx.background_executor.advance_clock(TOOLBAR_LINGER + TOOLBAR_REVEAL);
                    draw(cx);
                    assert!(cx.debug_bounds("workspace-toolbar").is_none());
                    workspace
                        .update(cx, |ws, window, cx| {
                            show_test_snapshot(ws, tabs(12));
                            ws.toolbar_pointer(Some((if to.is_below() { 619.0 } else { 1.0 }, 620.0)), window, cx);
                            ws.reveal_toolbar(cx);
                            ws.command_in(change_edge(to), window, cx);
                            ws.motion = Style::Natural;
                        })
                        .unwrap();
                    draw(cx);
                    let first = cx.debug_bounds("pill:w11").expect("the new tab appears in the first frame");
                    workspace
                        .update(cx, |ws, _, cx| {
                            assert_eq!(ws.toolbar.tab_focus["w0"], focus);
                            ws.motion = Style::Off;
                            cx.notify();
                        })
                        .unwrap();
                    draw(cx);
                    let settled = cx.debug_bounds("pill:w11").expect("the active tab is in view");
                    assert_eq!(first, settled, "{behavior:?} {from:?} -> {to:?}: width and scroll on the first draw");
                    let track = cx.debug_bounds("tab-track").unwrap();
                    assert!(first.left() >= track.left() && first.right() <= track.right());
                }
            }
        },
    );
}

#[::core::prelude::v1::test]
fn stationary_pointer_at_the_old_edge_gets_a_linger_wakeup() {
    with_test_native_input_workspace(
        module_path!(),
        "stationary_pointer_at_the_old_edge_gets_a_linger_wakeup",
        |workspace, cx| {
            workspace
                .update(cx, |ws, window, cx| {
                    mark_test_attached(ws);
                    show_test_snapshot(ws, tabs(1));
                    ws.settings.toolbar_layout = ToolbarLayout::Above;
                    ws.settings.toolbar_behavior = ToolbarBehavior::ShowOnHover;
                    ws.motion = Style::Off;
                    let frame = crate::chrome::visible_frame(window);
                    ws.toolbar_pointer_at(point(frame.center().x, frame.top() + px(1.0)), window, cx);
                })
                .unwrap();
            draw(cx);
            assert!(cx.debug_bounds("workspace-toolbar").is_some());
            workspace
                .update(cx, |ws, window, cx| {
                    ws.command_in(change_edge(ToolbarLayout::Below), window, cx);
                    ws.motion = Style::Off;
                })
                .unwrap();
            draw(cx);
            assert!(cx.debug_bounds("workspace-toolbar").is_some(), "the new edge still has its linger");
            cx.run_until_parked();
            let view = workspace.update(cx, |_, _, cx| cx.entity()).unwrap();
            let woke = Rc::new(Cell::new(false));
            let _subscription = cx.update(|_, cx| {
                let woke = woke.clone();
                cx.observe(&view, move |_, _| woke.set(true))
            });
            let margin = std::time::Duration::from_millis(1);
            cx.background_executor.advance_clock(TOOLBAR_LINGER - margin);
            assert!(!woke.get(), "linger must not expire early");
            cx.background_executor.advance_clock(margin * 2);
            assert!(woke.get(), "the expiry must request a draw without a pointer event");
            draw(cx);
            assert!(cx.debug_bounds("workspace-toolbar").is_none(), "the new edge folds");
        },
    );
}
