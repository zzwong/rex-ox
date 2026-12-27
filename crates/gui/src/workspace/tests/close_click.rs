use std::time::Duration;

use gpui_kit::{Modifiers, VisualTestContext, point, px, size};
use rex_core::session::{SessionEntry, close::UndoHold};
use serde_json::{Value, json};
use tokio::time::timeout;

use super::{bootstrap_test_terminal_peer, drag_resize, install_test_switch, start_ordered_worker};
use crate::{
    chrome::CLOSE_READY,
    closing::BulkKind,
    motion::Style,
    settings::{ClosePolicy, ToolbarBehavior, ToolbarLayout},
    workspace::{Command, Msg, Ordered, ordered_queue},
};

fn view(revision: u64) -> Value {
    json!({
        "session_id": "fixture",
        "revision": revision,
        "active_window_id": "fixture-tab-0",
        "windows": [
            {"window_id": "fixture-tab-0", "label": "Tab 0"},
            {"window_id": "fixture-tab-1", "label": "Tab 1"},
        ]
    })
}

fn draw(cx: &mut VisualTestContext) {
    for _ in 0..3 {
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
    }
}

fn take_close(rx: &mut ordered_queue::OrderedRx) -> (String, Value, UndoHold) {
    match rx.try_recv() {
        Ok(Ordered::Close(close, _)) => {
            let (method, payload) = close.test_request();
            (method.to_owned(), payload.clone(), close.test_hold())
        }
        Ok(_) => panic!("expected a close request"),
        Err(error) => panic!("no close request was queued: {error:?}"),
    }
}

#[::core::prelude::v1::test]
fn a_single_click_closes_the_toolbar_sidebar_and_presented_tab() {
    let name = "a_single_click_closes_the_toolbar_sidebar_and_presented_tab";
    super::with_test_native_input_workspace(module_path!(), name, |workspace, cx| {
        cx.simulate_resize(size(px(1280.0), px(800.0)));
        let (_rt, _listener, _peer, mut closes) = workspace
            .update(cx, |ws, _, cx| {
                let (rt, listener, peer) = bootstrap_test_terminal_peer(ws);
                ws.settings.toolbar_layout = ToolbarLayout::Above;
                ws.settings.toolbar_behavior = ToolbarBehavior::AlwaysShow;
                ws.motion = Style::Off;
                assert!(install_test_switch(ws, "fixture", view(1), cx));
                ws.sessions.load(
                    vec![SessionEntry { id: "fixture".into(), label: "Fixture".into() }],
                    0,
                    ws.sessions.epoch(),
                );
                let (tx, rx) = ordered_queue::channel();
                ws.ordered_tx = Some(tx);
                (rt, listener, peer, rx)
            })
            .unwrap();

        draw(cx);
        let pill = cx.debug_bounds("pill:fixture-tab-1").expect("toolbar tab").center();
        cx.simulate_mouse_move(pill, None, Modifiers::default());
        draw(cx);
        let at = cx.debug_bounds("debug-close:fixture-tab-1").expect("toolbar close button").center();
        cx.simulate_mouse_move(at, None, Modifiers::default());
        draw(cx);
        std::thread::sleep(CLOSE_READY + Duration::from_millis(50));
        cx.simulate_click(at, Modifiers::default());
        assert_eq!(
            take_close(&mut closes),
            (
                "session.close_window".into(),
                json!({"session_id": "fixture", "window_id": "fixture-tab-1"}),
                UndoHold::Standard
            )
        );
        assert!(closes.try_recv().is_err());

        cx.simulate_mouse_move(point(px(1200.0), px(700.0)), None, Modifiers::default());
        workspace
            .update(cx, |ws, window, cx| {
                ws.settings.toolbar_layout = ToolbarLayout::Left;
                ws.sidebar_open = true;
                ws.focus_sidebar_filter(window, cx);
                ws.sidebar_filter_move(1, cx);
            })
            .unwrap();
        draw(cx);
        let at = cx.debug_bounds("debug-sidebar-close:fixture:fixture-tab-1").expect("sidebar close button").center();
        std::thread::sleep(CLOSE_READY + Duration::from_millis(50));
        cx.simulate_mouse_move(at, None, Modifiers::default());
        cx.simulate_click(at, Modifiers::default());
        assert_eq!(
            take_close(&mut closes),
            (
                "session.close_window".into(),
                json!({"session_id": "fixture", "window_id": "fixture-tab-1"}),
                UndoHold::Standard
            )
        );
        assert!(closes.try_recv().is_err());

        let selected = workspace
            .update(cx, |ws, window, cx| {
                ws.focus_sidebar_filter(window, cx);
                let targets = ws.sidebar_navigable();
                let ix = ws.sidebar_state.clamped_selection(targets.len()).unwrap();
                targets[ix].2.clone()
            })
            .unwrap();
        assert_eq!(selected, "fixture-tab-1");
        cx.simulate_keystrokes("shift-delete");
        cx.run_until_parked();
        assert_eq!(
            take_close(&mut closes),
            (
                "session.close_window".into(),
                json!({"session_id": "fixture", "window_id": "fixture-tab-1"}),
                UndoHold::Standard
            )
        );
        assert!(closes.try_recv().is_err());

        workspace
            .update(cx, |ws, window, cx| {
                ws.settings.toolbar_layout = ToolbarLayout::Above;
                ws.open_test_presenter("fixture-tab-0", cx);
                window.activate_window();
            })
            .unwrap();
        draw(cx);
        let at = cx.debug_bounds("presented-close-tab").expect("presented Close Tab button").center();
        cx.simulate_mouse_move(at, None, Modifiers::default());
        cx.simulate_click(at, Modifiers::default());
        assert_eq!(
            take_close(&mut closes),
            (
                "session.close_window".into(),
                json!({"session_id": "fixture", "window_id": "fixture-tab-0"}),
                UndoHold::Standard
            )
        );
        assert!(closes.try_recv().is_err());
    });
}

#[::core::prelude::v1::test]
fn the_close_button_follows_the_close_policy() {
    let name = "the_close_button_follows_the_close_policy";
    super::with_test_native_input_workspace(module_path!(), name, |workspace, cx| {
        cx.simulate_resize(size(px(1280.0), px(800.0)));
        let (_rt, _listener, _peer, mut closes, mut messages) = workspace
            .update(cx, |ws, _, cx| {
                let (rt, listener, peer) = bootstrap_test_terminal_peer(ws);
                ws.settings.toolbar_layout = ToolbarLayout::Above;
                ws.settings.toolbar_behavior = ToolbarBehavior::AlwaysShow;
                ws.settings.longer_undo = true;
                ws.motion = Style::Off;
                assert!(install_test_switch(ws, "fixture", view(1), cx));
                ws.sessions.load(
                    vec![SessionEntry { id: "fixture".into(), label: "Fixture".into() }],
                    0,
                    ws.sessions.epoch(),
                );
                let (tx, rx) = ordered_queue::channel();
                ws.ordered_tx = Some(tx);
                let (messages, rx_messages) = tokio::sync::mpsc::unbounded_channel();
                ws.msg_tx = messages;
                (rt, listener, peer, rx, rx_messages)
            })
            .unwrap();

        draw(cx);
        let pill = cx.debug_bounds("pill:fixture-tab-1").expect("toolbar tab").center();
        cx.simulate_mouse_move(pill, None, Modifiers::default());
        draw(cx);
        let at = cx.debug_bounds("debug-close:fixture-tab-1").expect("toolbar close button").center();
        cx.simulate_mouse_move(at, None, Modifiers::default());
        draw(cx);
        std::thread::sleep(CLOSE_READY + Duration::from_millis(50));
        cx.simulate_click(at, Modifiers::default());
        assert_eq!(
            take_close(&mut closes),
            (
                "session.close_window".into(),
                json!({"session_id": "fixture", "window_id": "fixture-tab-1"}),
                UndoHold::Extended
            )
        );
        assert!(closes.try_recv().is_err());
        while let Ok(message) = messages.try_recv() {
            assert!(!matches!(message, Msg::ClosePolicyPrompt(_)), "Longer undo must not prompt");
        }

        workspace.update(cx, |ws, _, _| ws.settings.close_policy = ClosePolicy::Always).unwrap();
        cx.simulate_click(at, Modifiers::default());
        let prompted = loop {
            match messages.try_recv() {
                Ok(Msg::ClosePolicyPrompt(closes)) => break closes,
                Ok(_) => continue,
                Err(_) => panic!("Always ask must send a close policy prompt"),
            }
        };
        assert_eq!(prompted.len(), 1);
        assert_eq!(prompted[0].test_hold(), UndoHold::Extended);
        let (method, payload) = prompted[0].test_request();
        assert_eq!(method, "session.close_window");
        assert_eq!(payload, &json!({"session_id": "fixture", "window_id": "fixture-tab-1"}));
        assert!(closes.try_recv().is_err(), "Always ask must not queue a close before confirmation");
    });
}

fn bulk_view(panes: bool) -> Value {
    if panes {
        let blocks: Vec<_> =
            ["pane-a", "pane-b", "pane-c", "pane-d", "pane-e"].into_iter().map(|id| json!({"block_id": id})).collect();
        json!({
            "session_id": "fixture",
            "revision": 1,
            "active_window_id": "fixture-tab-0",
            "windows": [{"window_id": "fixture-tab-0", "focused_block_id": "pane-a", "layers": [{"blocks": blocks}]}]
        })
    } else {
        let windows: Vec<_> = ["fixture-tab-0", "fixture-tab-1", "fixture-tab-2", "fixture-tab-3", "fixture-tab-4"]
            .into_iter()
            .map(|id| json!({"window_id": id}))
            .collect();
        json!({"session_id": "fixture", "revision": 1, "active_window_id": "fixture-tab-0", "windows": windows})
    }
}

fn close_others_standard(
    name: &'static str,
    panes: bool,
    command: Command,
    targets: &'static [&'static str],
    kind: BulkKind,
) {
    super::with_test_workspace(module_path!(), name, move |workspace, app| {
        let (_rt, _listener, _peer, mut closes, mut messages) = workspace
            .update(app, |ws, window, cx| {
                let (rt, listener, peer) = bootstrap_test_terminal_peer(ws);
                ws.settings.close_policy = ClosePolicy::Never;
                assert!(install_test_switch(ws, "fixture", bulk_view(panes), cx));
                let (tx, rx) = ordered_queue::channel();
                ws.ordered_tx = Some(tx);
                let (messages, msg_rx) = tokio::sync::mpsc::unbounded_channel();
                ws.msg_tx = messages;
                ws.command_in(command, window, cx);
                (rt, listener, peer, rx, msg_rx)
            })
            .unwrap();
        let mut batch = None;
        for target in targets {
            let Ordered::Close(close, _) = closes.try_recv().expect("every other target close is queued") else {
                panic!("expected a close request");
            };
            let (method, payload) = close.test_request();
            let (field, expected) = if panes { ("block_id", *target) } else { ("window_id", *target) };
            assert_eq!(method, if panes { "block.close" } else { "session.close_window" });
            assert_eq!(payload, &json!({"session_id": "fixture", field: expected}));
            let stamp = close.batch().expect("Close Other stamps one bulk close");
            assert_eq!(stamp.kind(), kind);
            assert!(
                std::sync::Arc::ptr_eq(batch.get_or_insert_with(|| stamp.clone()), stamp),
                "members share one batch"
            );
        }
        assert!(closes.try_recv().is_err(), "no extra close is queued");
        while let Ok(message) = messages.try_recv() {
            assert!(!matches!(message, Msg::ClosePolicyPrompt(_)), "Standard undo must not ask");
        }
    });
}

#[::core::prelude::v1::test]
fn close_other_tabs_queues_one_bulk_close_under_standard_undo() {
    close_others_standard(
        "close_other_tabs_queues_one_bulk_close_under_standard_undo",
        false,
        Command::CloseOtherTabs,
        &["fixture-tab-1", "fixture-tab-2", "fixture-tab-3", "fixture-tab-4"],
        BulkKind::Tabs,
    );
}

#[::core::prelude::v1::test]
fn close_other_panes_queues_one_bulk_close_under_standard_undo() {
    close_others_standard(
        "close_other_panes_queues_one_bulk_close_under_standard_undo",
        true,
        Command::CloseOtherPanes,
        &["pane-b", "pane-c", "pane-d", "pane-e"],
        BulkKind::Panes,
    );
}

#[::core::prelude::v1::test]
fn close_other_commands_ask_through_the_policy_prompt_when_asked() {
    let name = "close_other_commands_ask_through_the_policy_prompt_when_asked";
    super::with_test_workspace(module_path!(), name, |workspace, app| {
        let (_rt, _listener, _peer) = workspace
            .update(app, |ws, _, _| {
                let (rt, listener, peer) = bootstrap_test_terminal_peer(ws);
                (rt, listener, peer)
            })
            .unwrap();
        for policy in [ClosePolicy::Automatic, ClosePolicy::Always] {
            workspace
                .update(app, |ws, window, cx| {
                    ws.settings.close_policy = policy;
                    ws.close_policy_pending = false;
                    assert!(install_test_switch(ws, "fixture", bulk_view(false), cx));
                    let (tx, mut closes) = ordered_queue::channel();
                    ws.ordered_tx = Some(tx);
                    let (messages, mut msg_rx) = tokio::sync::mpsc::unbounded_channel();
                    ws.msg_tx = messages;
                    ws.command_in(Command::CloseOtherTabs, window, cx);
                    assert!(closes.try_recv().is_err(), "the policy question comes before queueing closes");
                    let Some(Msg::ClosePolicyPrompt(closes)) = msg_rx.try_recv().ok() else {
                        panic!("{policy:?} must send a close policy prompt");
                    };
                    assert_eq!(closes.len(), 4);
                    assert!(
                        closes.iter().all(|close| close.batch().is_some_and(|batch| batch.kind() == BulkKind::Tabs))
                    );
                })
                .unwrap();
        }
    });
}

fn accept_close_others(policy: ClosePolicy, name: &'static str, changed: bool) {
    super::with_test_native_input_workspace(module_path!(), name, move |workspace, cx| {
        let (rt, _listener, mut peer, mut msg_rx, _replies) = workspace
            .update(cx, |ws, window, cx| {
                let (rt, listener, peer) = bootstrap_test_terminal_peer(ws);
                ws.settings.close_policy = policy;
                assert!(install_test_switch(ws, "fixture", bulk_view(false), cx));
                let (messages, msg_rx) = tokio::sync::mpsc::unbounded_channel();
                ws.msg_tx = messages;
                let replies = start_ordered_worker(ws, &rt);
                ws.command_in(Command::CloseOtherTabs, window, cx);
                (rt, listener, peer, msg_rx, replies)
            })
            .unwrap();
        let Msg::ClosePolicyPrompt(closes) = msg_rx.try_recv().expect("policy prompt") else {
            panic!("{policy:?} must send a close policy prompt");
        };
        workspace.update(cx, |ws, _, cx| ws.on_msg(Msg::ClosePolicyPrompt(closes), cx)).unwrap();
        rt.block_on(async {
            let attach = drag_resize::next_request(&mut peer).await;
            assert_eq!(attach["method"], "session.attach");
            drag_resize::reply(&mut peer, attach["id"].clone(), json!({"view": bulk_view(false)})).await;
            let blocks = drag_resize::next_request(&mut peer).await;
            assert_eq!(blocks["method"], "session.list_blocks");
            drag_resize::reply(&mut peer, blocks["id"].clone(), json!({"blocks": []})).await;
            tokio::time::sleep(Duration::from_millis(50)).await;
        });
        cx.run_until_parked();
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            assert!(window.has_active_prompt(), "{policy:?} must show the close policy prompt");
        });
        let at = cx.debug_bounds("confirm-close-policy").expect("prompt Close button").center();
        cx.simulate_click(at, Modifiers::default());
        cx.run_until_parked();
        let targets = ["fixture-tab-1", "fixture-tab-2", "fixture-tab-3", "fixture-tab-4"];
        rt.block_on(async {
            if changed {
                let mut view = bulk_view(false);
                view["revision"] = json!(view["revision"].as_u64().unwrap() + 1);
                let wait = Duration::from_millis(100);
                while let Ok(request) = timeout(wait, drag_resize::next_request(&mut peer)).await {
                    assert_ne!(
                        request["method"], "session.close_window",
                        "{policy:?} closed a tab nobody was asked about"
                    );
                    drag_resize::reply(&mut peer, request["id"].clone(), json!({"view": view})).await;
                }
                return;
            }
            for (index, target) in targets.into_iter().enumerate() {
                let attach = drag_resize::next_request(&mut peer).await;
                assert_eq!(attach["method"], "session.attach");
                drag_resize::reply(&mut peer, attach["id"].clone(), json!({"view": bulk_view(false)})).await;
                let close = drag_resize::next_request(&mut peer).await;
                assert_eq!(close["method"], "session.close_window", "{policy:?} {target}");
                assert_eq!(close["payload"]["window_id"], target, "{policy:?}");
                drag_resize::reply(&mut peer, close["id"].clone(), json!({"revision": 6 + index})).await;
            }
            assert!(
                timeout(Duration::from_millis(100), drag_resize::next_request(&mut peer)).await.is_err(),
                "{policy:?} sent an extra close request"
            );
        });
    });
}

#[::core::prelude::v1::test]
fn accepting_the_busy_close_policy_prompt_closes_every_other_tab() {
    accept_close_others(ClosePolicy::Automatic, "accepting_the_busy_close_policy_prompt_closes_every_other_tab", false);
}

#[::core::prelude::v1::test]
fn accepting_the_always_close_policy_prompt_closes_every_other_tab() {
    accept_close_others(ClosePolicy::Always, "accepting_the_always_close_policy_prompt_closes_every_other_tab", false);
}

#[::core::prelude::v1::test]
fn a_close_policy_prompt_closes_nothing_if_the_session_changed_since() {
    accept_close_others(ClosePolicy::Always, "a_close_policy_prompt_closes_nothing_if_the_session_changed_since", true);
}
