use super::{Command, cycle, move_session_payload, move_tab_payload};
use crate::workspace::{
    Ordered,
    tests::{show_test_snapshot, with_test_workspace},
};
use serde_json::json;

#[::core::prelude::v1::test]
fn presenter_commands_use_the_main_tabs_split_and_anchor() {
    with_test_workspace(module_path!(), "presenter_commands_use_the_main_tabs_split_and_anchor", |handle, cx| {
        handle
            .update(cx, |ws, window, cx| {
                let mut view = json!({"revision": 1, "active_window_id": "main", "windows": [
                    {"window_id": "main", "focused_block_id": "left", "layers": [{"kind": "tiled",
                        "layout": {"split": {"direction": "horizontal", "ratio": 0.4,
                            "before": {"block_id": "left"}, "after": {"block_id": "right"}}},
                        "blocks": [{"block_id": "left"}, {"block_id": "right"}]}]},
                    {"window_id": "peer", "focused_block_id": "peer-pane", "layers": [{"kind": "tiled",
                        "layout": {"block_id": "peer-pane"}, "blocks": [{"block_id": "peer-pane"}]}]},
                    {"window_id": "source", "focused_block_id": "source-pane", "layers": [{"kind": "tiled",
                        "layout": {"block_id": "source-pane"}, "blocks": [{"block_id": "source-pane"}]}]},
                ]});
                show_test_snapshot(ws, view.clone());
                ws.open_test_presenter("peer", cx);
                view["active_window_id"] = json!("peer");
                view["revision"] = json!(2);
                show_test_snapshot(ws, view);
                assert_eq!(ws.main_tab_id(), Some("main"));
                ws.surface.stage_area = gpui_kit::Bounds::new(
                    gpui_kit::point(gpui_kit::px(0.), gpui_kit::px(0.)),
                    gpui_kit::size(gpui_kit::px(800.), gpui_kit::px(500.)),
                );
                let (tx, mut rx) = crate::workspace::ordered_queue::channel();
                ws.ordered_tx = Some(tx);
                for cmd in [Command::ResizePane("right", 2.), Command::BalanceSplits] {
                    ws.command(cmd.clone(), cx);
                    assert!(
                        matches!(rx.try_recv(), Ok(Ordered::Call(method, payload))
                    if method == "session.resize_pane" && payload["before_block_id"] == "left"
                    && payload["after_block_id"] == "right"),
                        "{cmd:?}"
                    );
                }
                ws.command(Command::MoveIntoCurrentTab("source".into()), cx);
                assert!(matches!(rx.try_recv(), Ok(Ordered::MoveIntoCurrentTab { anchor, blocks, .. })
                if anchor == "left" && blocks == ["source-pane"]));
                ws.command_in(Command::RenameTab, window, cx);
                assert_eq!(ws.rename.as_ref().unwrap().target, crate::rename::Target::Tab("main".into()));
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn minimize_floats_toasts_on_an_empty_stage() {
    with_test_workspace(module_path!(), "minimize_floats_toasts_on_an_empty_stage", |handle, cx| {
        handle
            .update(cx, |ws, _, cx| {
                show_test_snapshot(ws, json!({"revision": 1, "windows": []}));
                assert!(!ws.main_stage_requires_address());
                ws.command(Command::MinimizeFloats, cx);
                assert_eq!(ws.toast.as_ref().map(|toast| toast.text.as_ref()), Some("No floating panes"));
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn tabs_move_one_place_and_stop_at_the_ends() {
    let s = json!("s");
    let ids = ["a", "b", "c"];
    assert_eq!(move_tab_payload(&ids, 0, true, &s).unwrap()["before_window_id"], "c");
    // Forward from the second-to-last goes to the end, which names no window.
    let to_end = move_tab_payload(&ids, 1, true, &s).unwrap();
    assert_eq!(to_end["window_id"], "b");
    assert!(to_end.get("before_window_id").is_none());
    assert_eq!(move_tab_payload(&ids, 2, true, &s), None);
    assert_eq!(move_tab_payload(&ids, 2, false, &s).unwrap()["before_window_id"], "b");
    assert_eq!(move_tab_payload(&ids, 0, false, &s), None);
}

/// A move names the session it goes before, and the last place names
/// none, which the server reads as the end.
#[::core::prelude::v1::test]
fn sessions_move_one_place_and_stop_at_the_ends() {
    let ids = ["a", "b", "c"];
    assert_eq!(move_session_payload(&ids, "a", true), Some(json!({"session_id": "a", "before_session_id": "c"})));
    assert_eq!(move_session_payload(&ids, "a", false), None, "the first session can't go up");
    assert_eq!(move_session_payload(&ids, "b", false), Some(json!({"session_id": "b", "before_session_id": "a"})));
    let to_end = move_session_payload(&ids, "b", true).expect("a move");
    assert_eq!(to_end["session_id"], "b");
    assert!(to_end.get("before_session_id").is_none(), "the end is a move with nothing before it");
    assert_eq!(move_session_payload(&ids, "c", true), None, "the last session can't go down");
    assert_eq!(move_session_payload(&["a"], "a", true), None);
    assert_eq!(move_session_payload(&ids, "gone", true), None, "a session the list doesn't have");
}

#[::core::prelude::v1::test]
fn sessions_cycle_around_the_list() {
    let ids = ["a", "b", "c"];
    assert_eq!(cycle(&ids, "c", true), Some("a"));
    assert_eq!(cycle(&ids, "a", false), Some("c"));
    assert_eq!(cycle(&["a"], "a", true), None);
    assert_eq!(cycle(&ids, "z", true), None);
}
