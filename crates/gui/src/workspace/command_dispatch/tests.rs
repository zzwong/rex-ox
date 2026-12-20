use super::{Command, cycle, move_session_payload, move_tab_payload};
use crate::workspace::{
    Ordered,
    tests::{show_test_snapshot, with_test_workspace},
};
use rex_core::session::FocusRequest;
use serde_json::json;

mod quick_submission;

fn quick_view() -> serde_json::Value {
    json!({"revision":1, "active_window_id":"main", "windows":[
        {"window_id":"main", "focused_block_id":"left", "layers":[{"kind":"tiled",
          "layout":{"block_id":"left"}, "blocks":[{"block_id":"left"}]}]},
        {"window_id":"peer", "focused_block_id":"hidden", "layers":[{"kind":"tiled",
          "layout":{"block_id":"hidden"}, "blocks":[{"block_id":"hidden"}]}]}
    ]})
}

#[test]
fn quick_split_rechecks_the_anchor_after_directory_lookup() {
    moved_before_submission(
        "quick_split_rechecks_the_anchor_after_directory_lookup",
        Command::SplitRight,
        Move::Admitted,
    );
}

#[test]
fn quick_split_does_not_follow_the_anchor_to_an_adopted_tab() {
    moved_before_submission(
        "quick_split_does_not_follow_the_anchor_to_an_adopted_tab",
        Command::SplitRight,
        Move::Adopted,
    );
}

#[test]
fn quick_focus_rechecks_the_pane_after_queueing() {
    moved_before_submission(
        "quick_focus_rechecks_the_pane_after_queueing",
        Command::FocusBlock("left".into()),
        Move::Admitted,
    );
}

#[test]
fn quick_close_rechecks_the_pane_after_queueing() {
    moved_before_submission("quick_close_rechecks_the_pane_after_queueing", Command::ClosePane, Move::Admitted);
}

#[test]
fn quick_close_rechecks_the_tab_in_the_attachment_reply() {
    moved_before_submission(
        "quick_close_rechecks_the_tab_in_the_attachment_reply",
        Command::ClosePane,
        Move::Attachment,
    );
}

#[derive(PartialEq)]
enum Move {
    Admitted,
    Adopted,
    Attachment,
}

fn moved_before_submission(name: &str, command: Command, change: Move) {
    use crate::workspace::{
        Msg, WorkspaceRole,
        creation_tests::{answer, request},
        tests::{bootstrap_test_terminal_peer, start_ordered_worker},
    };
    use std::time::Duration;
    use tokio::time::timeout;

    with_test_workspace(module_path!(), name, move |handle, cx| {
        let (rt, mut peer, mut replies, mut messages) = handle
            .update(cx, |ws, _, cx| {
                let (rt, _, peer) = bootstrap_test_terminal_peer(ws);
                let replies = start_ordered_worker(ws, &rt);
                let (tx, messages) = tokio::sync::mpsc::unbounded_channel();
                ws.msg_tx = tx;
                ws.role = WorkspaceRole::Quick;
                for block in ["left", "hidden"] {
                    crate::workspace::tests::seed_test_terminal_follower(ws, block);
                }
                ws.on_view(quick_view());
                ws.command(command.clone(), cx);
                ws.call_ordered("fixture.after", json!({}));
                (rt, peer, replies, messages)
            })
            .unwrap();
        let wait = Duration::from_secs(3);
        let before = if matches!(command, Command::FocusBlock(_)) {
            None
        } else {
            let rpc = rt.block_on(async { timeout(wait, request(&mut peer)).await.unwrap() });
            if command == Command::ClosePane {
                assert_eq!(rpc["method"], "session.attach");
            } else {
                assert_eq!(rpc["payload"]["block_id"], "left");
            }
            Some(rpc)
        };
        let mut moved = quick_view();
        moved["revision"] = json!(2);
        moved["windows"][0]["window_id"] = json!("peer");
        moved["windows"][1]["window_id"] = json!("main");
        handle
            .update(cx, |ws, _, _| {
                if change == Move::Adopted {
                    moved["windows"].as_array_mut().unwrap().pop();
                    moved["active_window_id"] = json!("peer");
                }
                if change != Move::Attachment {
                    ws.on_view(moved.clone());
                }
                assert_eq!(ws.main_tab_id(), Some(if change == Move::Adopted { "peer" } else { "main" }));
                assert!(ws.snapshot().block("left").is_some());
            })
            .unwrap();
        rt.block_on(async {
            if let Some(rpc) = before {
                // The close preflight can be older than the already admitted view.
                let mut view = if change == Move::Attachment { moved } else { quick_view() };
                view["session_id"] = json!("fixture");
                answer(&mut peer, &rpc, json!({"payload":{"view":view}})).await;
            }
            timeout(wait, async {
                loop {
                    let msg = tokio::select! {
                        Some(msg) = replies.recv() => msg,
                        Some(msg) = messages.recv() => msg,
                        rpc = request(&mut peer) => {
                            assert_eq!(rpc["method"], "fixture.after", "unexpected mutation: {rpc}");
                            break;
                        }
                    };
                    if matches!(msg, Msg::SubmitSurface(_) | Msg::SubmitPresenterSplit(_)) {
                        handle.update(cx, |ws, _, cx| ws.on_msg(msg, cx)).unwrap();
                    }
                }
            })
            .await
            .unwrap();
        });
    });
}

#[test]
fn quick_terminal_toggle_is_allowed_in_both_roles_and_requires_a_window() {
    use crate::{actions::ClientActions, commands::QUICK_TERMINAL_ACTION, workspace::WorkspaceRole};

    with_test_workspace(
        module_path!(),
        "quick_terminal_toggle_is_allowed_in_both_roles_and_requires_a_window",
        |handle, cx| {
            handle
                .update(cx, |ws, _, cx| {
                    let command = ClientActions::new().command(QUICK_TERMINAL_ACTION, None).unwrap();
                    assert_eq!(command, Command::ToggleQuickTerminal);
                    assert!(!ws.is_quick_terminal());
                    assert!(ws.allows_quick_command(&command));
                    let (tx, mut rx) = crate::workspace::ordered_queue::channel();
                    ws.ordered_tx = Some(tx);
                    ws.command(command.clone(), cx);
                    ws.role = WorkspaceRole::Quick;
                    assert!(ws.allows_quick_command(&command));
                    ws.command(command, cx);
                    assert!(rx.try_recv().is_err());
                    assert!(ws.palette.is_none());
                    assert!(!ws.is_switching() && !ws.has_chosen_host_switch() && !ws.has_presenter_windows());
                })
                .unwrap();
        },
    );
}

#[test]
fn quick_keys_and_split_address_the_painted_pane_under_peer_focus() {
    use crate::workspace::{
        WorkspaceRole,
        creation_tests::{answer, request},
        tests::{bootstrap_test_terminal_peer, seed_test_terminal_follower, start_ordered_worker},
    };
    use rex_core::keys::RexKey;
    use std::time::Duration;

    with_test_workspace(
        module_path!(),
        "quick_keys_and_split_address_the_painted_pane_under_peer_focus",
        |handle, cx| {
            let (rt, mut peer, mut replies, mut messages) = handle
                .update(cx, |ws, _, cx| {
                    let (rt, _, peer) = bootstrap_test_terminal_peer(ws);
                    let replies = start_ordered_worker(ws, &rt);
                    let (tx, messages) = tokio::sync::mpsc::unbounded_channel();
                    ws.msg_tx = tx;
                    ws.role = WorkspaceRole::Quick;
                    for id in ["left", "hidden"] {
                        seed_test_terminal_follower(ws, id);
                    }
                    ws.on_view(quick_view());
                    let mut view = quick_view();
                    view["revision"] = json!(2);
                    view["active_window_id"] = json!("peer");
                    ws.on_view(view);
                    assert_eq!(ws.main_tab_id(), Some("main"));
                    assert!(ws.surface_target(crate::workspace::presenters::Presenter::Main, "hidden").is_none());
                    ws.send_key(RexKey::typed('x'), cx);
                    (rt, peer, replies, messages)
                })
                .unwrap();
            rt.block_on(async {
                let key = tokio::time::timeout(Duration::from_secs(3), request(&mut peer)).await.unwrap();
                assert_eq!(key["method"], "client.key", "{key}");
                assert_eq!(key["payload"]["block_id"], "left");
                answer(&mut peer, &key, json!({"payload":{}})).await;
            });
            let mut focus = handle
                .update(cx, |ws, window, cx| {
                    ws.command_in(Command::SplitRight, window, cx);
                    ws.local_pane_focus.as_ref().unwrap().revision.clone()
                })
                .unwrap();
            rt.block_on(async {
                let cwd = tokio::time::timeout(Duration::from_secs(3), request(&mut peer)).await.unwrap();
                assert_eq!(cwd["payload"]["block_id"], "left");
                answer(&mut peer, &cwd, json!({"payload":{}})).await;
                let submit = tokio::time::timeout(Duration::from_secs(3), messages.recv()).await.unwrap().unwrap();
                handle.update(cx, |ws, _, cx| ws.on_msg(submit, cx)).unwrap();
                let split = tokio::time::timeout(Duration::from_secs(3), request(&mut peer)).await.unwrap();
                assert_eq!(split["method"], "session.new_split");
                assert_eq!(split["payload"]["anchor_id"], "left");
                assert_eq!(split["payload"]["direction"], "horizontal");
                answer(&mut peer, &split, json!({"payload":{"revision":3,"block_ids":["right"]}})).await;
                tokio::time::timeout(Duration::from_secs(3), focus.changed()).await.unwrap().unwrap();
            });
            handle
                .update(cx, |ws, _, cx| {
                    let mut split = quick_view();
                    split["revision"] = json!(3);
                    split["active_window_id"] = json!("peer");
                    split["windows"][0]["focused_block_id"] = json!("right");
                    split["windows"][0]["layers"][0] = json!({"kind":"tiled",
                    "layout":{"split":{"direction":"horizontal", "ratio":0.5,
                        "before":{"block_id":"left"},"after":{"block_id":"right"}}},
                    "blocks":[{"block_id":"left"},{"block_id":"right"}]});
                    seed_test_terminal_follower(ws, "right");
                    ws.surface.stage_area = gpui_kit::Bounds::new(
                        Default::default(),
                        gpui_kit::size(gpui_kit::px(800.), gpui_kit::px(500.)),
                    );
                    ws.on_view(split);
                    ws.send_key(RexKey::typed('y'), cx);
                })
                .unwrap();
            rt.block_on(async {
                let key = tokio::time::timeout(Duration::from_secs(3), request(&mut peer)).await.unwrap();
                assert_eq!(key["method"], "client.key");
                assert_eq!(key["payload"]["block_id"], "right");
                answer(&mut peer, &key, json!({"payload":{}})).await;
            });
            handle.update(cx, |ws, _, cx| ws.command(Command::CyclePane(true), cx)).unwrap();
            rt.block_on(async {
                let submit = tokio::time::timeout(Duration::from_secs(3), replies.recv()).await.unwrap().unwrap();
                handle.update(cx, |ws, _, cx| ws.on_msg(submit, cx)).unwrap();
                let focus = tokio::time::timeout(Duration::from_secs(3), request(&mut peer)).await.unwrap();
                assert_eq!(focus["method"], "session.focus_block");
                assert_eq!(focus["payload"]["block_id"], "left");
                answer(&mut peer, &focus, json!({"payload":{"revision":4}})).await;
            });
        },
    );
}

#[test]
fn quick_commands_reject_navigation_from_shortcuts_menus_and_queued_picks() {
    use crate::workspace::creation_tests::request;
    use crate::{
        contextmenu::Entry,
        palette::{Action, Mode, PendingAction},
        workspace::{WorkspaceRole, tests::bootstrap_test_terminal_peer},
    };
    use gpui_kit::{KeyDownEvent, Keystroke, Modifiers};

    with_test_workspace(
        module_path!(),
        "quick_commands_reject_navigation_from_shortcuts_menus_and_queued_picks",
        |handle, cx| {
            let (rt, _, mut peer) = handle
                .update(cx, |ws, window, cx| {
                    let fixture = bootstrap_test_terminal_peer(ws);
                    show_test_snapshot(ws, quick_view());
                    let (tx, mut rx) = crate::workspace::ordered_queue::channel();
                    ws.ordered_tx = Some(tx);
                    ws.open_palette(Mode::MoveToTab("left".into()), window, cx);
                    assert!(ws.palette.is_some());
                    ws.role = WorkspaceRole::Quick;
                    ws.pending_action = Some(PendingAction::Run(Action::MoveToTab("left".into(), "peer".into())));
                    ws.run_pending(window, cx);
                    ws.dismiss_palette(window, cx);
                    ws.assert_quick_palette();
                    let menu = ws.terminal_menu("left");
                    let offers = |cmd| {
                        menu.iter().any(|entry| matches!(entry, Entry::Item(row) if row.action.as_ref() == Some(&cmd)))
                    };
                    assert!(offers(Command::SplitRight));
                    assert!(!offers(Command::ShowPaneWindow));
                    for key in ["t", "k", "n"] {
                        let keystroke = Keystroke {
                            key: key.into(),
                            key_char: None,
                            modifiers: Modifiers { control: true, shift: true, ..Default::default() },
                        };
                        ws.on_key_down(
                            &KeyDownEvent { keystroke, is_held: false, prefer_character_input: false },
                            window,
                            cx,
                        );
                    }
                    for cmd in [
                        Command::NewTab,
                        Command::MovePaneToNewTab,
                        Command::MovePaneToTab,
                        Command::NextTab,
                        Command::OpenSessions,
                        Command::GoToTab("peer".into()),
                        Command::FocusBlock("hidden".into()),
                        Command::ShowTabWindow(None),
                        Command::NewSession,
                        Command::CycleSession(true),
                        Command::NavigateBack,
                        Command::RevealToolbar,
                        Command::SelectSession("another".into(), None),
                    ] {
                        ws.command_on("left", cmd.clone(), window, cx);
                        ws.command(cmd, cx);
                    }
                    assert!(!ws.move_block_to_tab("left", "peer"));
                    assert!(ws.tab_for_new_window(Some("main")).is_err());
                    ws.command_on("hidden", Command::ClosePane, window, cx);
                    ws.submit_focus(FocusRequest::Block("hidden".into()));
                    ws.submit_focus(FocusRequest::Window("peer".into()));
                    ws.call("session.move_window", json!({"window_id":"main"}));
                    ws.call_ordered("session.new_window", json!({"session_id":"fixture"}));
                    ws.close_ordered("session.close_window", json!({"session_id":"fixture", "window_id":"main"}));
                    ws.close_session("fixture", true);
                    ws.call_beside_focus(super::ShellPlace::Tab, cx);
                    ws.new_tab_in("another".into(), cx);
                    ws.switch_to_tab("fixture".into(), Some("peer".into()));
                    ws.switch_to("another".into());
                    ws.new_session();
                    ws.switch_host_to(
                        "other.invalid".into(),
                        "Lab".into(),
                        rex_core::session::HostTarget::Default,
                        window,
                        cx,
                    );
                    assert!(ws.palette.is_none());
                    assert!(!ws.is_switching() && !ws.has_chosen_host_switch() && !ws.has_presenter_windows());
                    assert!(rx.try_recv().is_err());
                    fixture
                })
                .unwrap();
            rt.block_on(async {
                // Opening the earlier picker refreshes the inventory, but no mutation follows.
                let read = tokio::time::timeout(std::time::Duration::from_secs(3), request(&mut peer)).await.unwrap();
                assert_eq!(read["method"], "session.list", "{read}");
                let next = tokio::time::timeout(std::time::Duration::from_millis(100), request(&mut peer)).await;
                assert!(next.is_err(), "unexpected request: {next:?}");
            });
        },
    );
}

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
