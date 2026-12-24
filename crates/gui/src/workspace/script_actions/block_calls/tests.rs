use std::time::{Duration, Instant};

use gpui_kit::{App, WindowHandle};
use rex_core::{keys::RexKey, session::FocusRequest};
use serde_json::{Value, json};
use tokio::{runtime::Runtime, sync::mpsc, time::timeout};

use super::{HOLDS_NEXT, TIMED_OUT};
use crate::workspace::{
    Msg, Workspace,
    creation_tests::{answer, request},
    script_actions::{ActionOrigin, tests::show_lab_block},
    tests::{
        TestPeer, accept_test_terminal_generation, bootstrap_test_terminal_peer, install_test_mirror,
        reconnect_test_peer, show_test_snapshot, start_ordered_worker, with_test_workspace,
    },
};

const WAIT: Duration = Duration::from_secs(3);
const QUIET: Duration = Duration::from_millis(100);

struct Lab {
    rt: Runtime,
    listener: tokio::net::TcpListener,
    peer: TestPeer,
    messages: mpsc::UnboundedReceiver<Msg>,
    _ordered: mpsc::UnboundedReceiver<Msg>,
}

fn with_lab(name: &str, test: impl FnOnce(WindowHandle<Workspace>, &mut App, Lab) + 'static) {
    with_test_workspace(module_path!(), name, move |handle, cx| {
        let lab = handle
            .update(cx, |ws, _, _| {
                let (rt, listener, peer) = bootstrap_test_terminal_peer(ws);
                let _ordered = start_ordered_worker(ws, &rt);
                let messages = show_lab_block(ws);
                Lab { rt, listener, peer, messages, _ordered }
            })
            .unwrap();
        test(handle, cx, lab);
    });
}

fn run(handle: WindowHandle<Workspace>, cx: &mut App, action: &str) {
    let name = format!("com.example.lab.{action}");
    handle.update(cx, |ws, window, cx| ws.run_action(&name, None, ActionOrigin::Key(None), false, window, cx)).unwrap();
}

impl Lab {
    fn next(&mut self) -> Value {
        self.rt.block_on(async { timeout(WAIT, request(&mut self.peer)).await.expect("expected a request") })
    }

    fn expect_call(&mut self, method: &str) -> Value {
        let rpc = self.next();
        assert_eq!((&rpc["method"], &rpc["payload"]["method"]), (&json!("block.method"), &json!(method)), "{rpc}");
        rpc
    }

    fn quiet(&mut self) {
        let sent = self.rt.block_on(async { timeout(QUIET, request(&mut self.peer)).await });
        assert!(sent.is_err(), "unexpected request: {sent:?}");
    }

    fn answer(&mut self, rpc: &Value, result: Value) {
        self.rt.block_on(answer(&mut self.peer, rpc, result));
    }

    /// Hands the window the message that sends a waiting call.
    fn release(&mut self, handle: WindowHandle<Workspace>, cx: &mut App) {
        let message = self.rt.block_on(async { timeout(WAIT, self.messages.recv()).await }).expect("a waiting call");
        let message = message.unwrap();
        assert!(matches!(message, Msg::SubmitSurface(_)));
        handle.update(cx, |ws, _, cx| ws.on_msg(message, cx)).unwrap();
    }

    /// The next notice, or none when the window hears nothing.
    fn notice(&mut self, wait: Duration) -> Option<String> {
        match self.rt.block_on(async { timeout(wait, self.messages.recv()).await }).ok()?? {
            Msg::Status(text) => Some(text),
            _ => panic!("expected a notice"),
        }
    }
}

#[test]
fn a_changed_or_unread_list_leaves_the_action_to_rex() {
    with_lab("a_changed_or_unread_list_leaves_the_action_to_rex", |handle, cx, mut lab| {
        let moved = json!({"generation": 9, "creators": [{"name": "com.example.lab", "api": {"methods": {
            "add": {"actions": [{"name": "ten", "args": {"by": 10}}]},
        }}}]});
        let by_rex = |cx: &mut App, lab: &mut Lab, when: &str| {
            run(handle, cx, "ten");
            let rpc = lab.next();
            assert_eq!(rpc["method"], "client.action", "{when}: {rpc}");
            assert_eq!(rpc["payload"]["action"], "com.example.lab.ten");
            lab.answer(&rpc, json!({"payload": {"client_actions": []}}));
        };
        let creators = |cx: &mut App, change: &mut dyn FnMut(&mut Workspace, u64, u64)| {
            handle
                .update(cx, |ws, _, _| {
                    let revision = ws.current_control_revision().unwrap();
                    change(ws, ws.accepted_epoch(), revision);
                })
                .unwrap()
        };

        let mut read = None;
        creators(cx, &mut |ws, connection, revision| {
            read = ws.creators.note_block_creators_changed(connection, revision, 9, Some(20));
        });
        by_rex(cx, &mut lab, "during the read");
        creators(cx, &mut |ws, _, _| {
            let retry = ws.creators.finish(read.unwrap(), None, Err(())).follow_up.unwrap();
            assert!(ws.creators.finish(retry, None, Err(())).follow_up.is_none());
        });
        by_rex(cx, &mut lab, "after the read failed");
        creators(cx, &mut |ws, connection, revision| {
            let read = ws.creators.ensure_fetch(connection, revision).unwrap();
            assert!(ws.creators.finish(read, Some(21), Ok(moved.clone())).applied);
        });
        run(handle, cx, "ten");
        lab.expect_call("add");
    });
}

fn show_two_panes(ws: &mut Workspace) {
    let pane = |id: &str| json!({"block_id": id, "flavor": "com.superlogical.terminal.shell", "creator_name": "com.example.lab"});
    let mut view = ws.snapshot().raw().clone();
    view["revision"] = json!(2);
    let layer = &mut view["windows"][0]["layers"][0];
    layer["blocks"] = json!([pane("b1"), pane("b2")]);
    layer["layout"] = json!({"split": {"direction": "horizontal", "ratio": 0.5,
        "before": {"block_id": "b1"}, "after": {"block_id": "b2"}}});
    show_test_snapshot(ws, view);
    for block in ["b1", "b2"] {
        ws.terminals.install_test_follower(block);
        let terminal = ghostty_vt::Terminal::new(Default::default()).unwrap();
        install_test_mirror(ws, block, rex_core::pane::Pane::for_terminal(terminal).unwrap());
    }
}

#[test]
fn an_action_after_a_click_goes_to_the_pane_the_text_goes_to() {
    action_follows_click("an_action_after_a_click_goes_to_the_pane_the_text_goes_to", false);
}

#[test]
fn an_action_follows_a_click_while_the_announced_view_is_read() {
    action_follows_click("an_action_follows_a_click_while_the_announced_view_is_read", true);
}

fn action_follows_click(name: &str, announced: bool) {
    with_lab(name, move |handle, cx, mut lab| {
        handle
            .update(cx, |ws, _, cx| {
                show_two_panes(ws);
                ws.focus_pane("b2", cx);
                if announced {
                    let session = ws.shown_id().to_owned();
                    ws.displayed.announce(&session, 3);
                    ws.refresh_announced_view();
                }
                assert_eq!(ws.snapshot().active_window().unwrap().focused_block_id(), Some("b1"), "the old view");
            })
            .unwrap();
        run(handle, cx, "ask");
        handle.update(cx, |ws, _, cx| ws.send_key(RexKey::typed('x'), cx)).unwrap();
        let mut seen = Vec::new();
        while seen.len() < 3 {
            let rpc = lab.next();
            if rpc["method"] == "session.view" {
                continue;
            }
            seen.push((rpc["method"].as_str().unwrap().to_owned(), rpc["payload"]["block_id"].clone()));
            // The field stays open, so only the click gets an answer.
            if rpc["method"] == "session.focus_block" {
                lab.answer(&rpc, json!({"payload": {"revision": 3}}));
            }
        }
        seen.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(
            seen,
            ["block.method", "client.key", "session.focus_block"].map(|method| (method.to_owned(), json!("b2")))
        );
    });
}

#[test]
fn an_action_after_a_relative_move_stays_with_rex() {
    with_lab("an_action_after_a_relative_move_stays_with_rex", |handle, cx, mut lab| {
        handle
            .update(cx, |ws, _, _| {
                show_two_panes(ws);
                ws.submit_focus(FocusRequest::NextPane { wrap: true });
            })
            .unwrap();
        run(handle, cx, "ask");
        let rpc = lab.next();
        assert_eq!(rpc["method"], "session.focus_next_pane", "{rpc}");
        let rpc = lab.next();
        assert_eq!((&rpc["method"], &rpc["payload"]["block_id"]), (&json!("client.action"), &json!("b1")), "{rpc}");
    });
}

#[test]
fn an_action_during_a_session_switch_is_not_sent_to_the_old_pane_directly() {
    with_lab("an_action_during_a_session_switch_is_not_sent_to_the_old_pane_directly", |handle, cx, mut lab| {
        handle
            .update(cx, |ws, _, _| {
                ws.switch_to("elsewhere".into());
                assert!(ws.session_input_paused());
            })
            .unwrap();
        run(handle, cx, "ask");
        while let Ok(rpc) = lab.rt.block_on(async { timeout(QUIET, request(&mut lab.peer)).await }) {
            assert_ne!(rpc["method"], "block.method", "{rpc}");
        }
    });
}

#[test]
fn a_block_action_waits_for_the_answer_to_the_one_before_it() {
    with_lab("a_block_action_waits_for_the_answer_to_the_one_before_it", |handle, cx, mut lab| {
        for action in ["bump", "ten", "zero"] {
            run(handle, cx, action);
        }
        let first = lab.expect_call("bump");
        assert!(first["payload"].get("args").is_none(), "{first}");
        lab.quiet();
        lab.answer(&first, json!({"payload": {}}));
        lab.release(handle, cx);
        let second = lab.expect_call("bump");
        assert_eq!(second["payload"]["args"], json!({"by": 10}));
        lab.quiet();
        lab.answer(&second, json!({"error": {"code": "conflict", "status": 409, "message": "No."}}));
        assert_eq!(lab.notice(WAIT).as_deref(), Some("Add Ten: No."));
        lab.release(handle, cx);
        let third = lab.expect_call("zero");
        lab.answer(&third, json!({"payload": {}}));
        lab.quiet();
        run(handle, cx, "ask");
        lab.expect_call("ask");
    });
}

#[test]
fn an_open_field_holds_the_next_block_action_briefly_and_nothing_else() {
    with_lab("an_open_field_holds_the_next_block_action_briefly_and_nothing_else", |handle, cx, mut lab| {
        let begun = Instant::now();
        run(handle, cx, "ask");
        run(handle, cx, "ten");
        handle
            .update(cx, |ws, _, cx| {
                show_two_panes(ws);
                ws.send_key(RexKey::typed('x'), cx);
                ws.call_ordered("fixture.after", json!({}));
            })
            .unwrap();
        let mut seen = [0; 3].map(|_| lab.next()["method"].as_str().unwrap().to_owned());
        assert!(begun.elapsed() < HOLDS_NEXT, "typing and the ordered queue waited");
        seen.sort();
        assert_eq!(seen, ["block.method", "client.key", "fixture.after"]);
        lab.release(handle, cx);
        let waited = begun.elapsed();
        assert!(waited >= HOLDS_NEXT && waited < HOLDS_NEXT * 6, "{waited:?}");
        assert_eq!(lab.expect_call("bump")["payload"]["args"], json!({"by": 10}));
    });
}

#[test]
fn a_waiting_block_action_uses_the_list_as_it_is_when_sent() {
    with_lab("a_waiting_block_action_uses_the_list_as_it_is_when_sent", |handle, cx, mut lab| {
        run(handle, cx, "bump");
        run(handle, cx, "ten");
        let first = lab.expect_call("bump");
        handle
            .update(cx, |ws, _, _| {
                let (connection, revision) = (ws.accepted_epoch(), ws.current_control_revision().unwrap());
                assert!(ws.creators.note_block_creators_changed(connection, revision, 9, Some(20)).is_some());
            })
            .unwrap();
        lab.answer(&first, json!({"payload": {}}));
        lab.release(handle, cx);
        let rpc = lab.next();
        assert_eq!((&rpc["method"], &rpc["payload"]["origin"]), (&json!("client.action"), &json!("key")), "{rpc}");
        assert_eq!(rpc["payload"]["action"], "com.example.lab.ten");
    });
}

/// Reconnects the client's socket, and returns its number before the window hears of it.
fn reconnect(handle: WindowHandle<Workspace>, cx: &mut App, lab: &mut Lab) -> u64 {
    let ctl = handle.update(cx, |ws, _, _| ws.installed_control().unwrap().clone()).unwrap();
    lab.rt.block_on(async {
        lab.peer.close(None).await.unwrap();
        lab.peer = reconnect_test_peer(&lab.listener, &ctl, true).await;
    });
    ctl.connection()
}

fn reconnected(handle: WindowHandle<Workspace>, cx: &mut App, lab: &mut Lab) {
    reconnect(handle, cx, lab);
    handle.update(cx, |ws, _, _| accept_test_terminal_generation(ws, true)).unwrap();
}

#[test]
fn a_reconnect_reads_the_list_even_when_none_was_read_before() {
    with_lab("a_reconnect_reads_the_list_even_when_none_was_read_before", |handle, cx, mut lab| {
        handle.update(cx, |ws, _, _| ws.creators = Default::default()).unwrap();
        let connection = reconnect(handle, cx, &mut lab);
        handle.update(cx, |ws, _, cx| ws.on_back(connection, true, cx)).unwrap();
        while lab.next()["method"] != "block_creator.list" {}
    });
}

#[test]
fn a_reconnect_drops_the_waiting_block_action() {
    with_lab("a_reconnect_drops_the_waiting_block_action", |handle, cx, mut lab| {
        run(handle, cx, "ask");
        run(handle, cx, "ten");
        lab.expect_call("ask");
        reconnected(handle, cx, &mut lab);
        // Nothing has been read on this connection, so a leftover call would go out as `client.action`.
        lab.release(handle, cx);
        lab.quiet();
        assert_eq!(lab.notice(QUIET), None);
    });
}

#[test]
fn the_first_block_action_after_a_reconnect_waits_for_nothing() {
    with_lab("the_first_block_action_after_a_reconnect_waits_for_nothing", |handle, cx, mut lab| {
        run(handle, cx, "ask");
        run(handle, cx, "ten");
        lab.expect_call("ask");
        reconnected(handle, cx, &mut lab);
        let mut old = std::mem::replace(&mut lab.messages, handle.update(cx, |ws, _, _| show_lab_block(ws)).unwrap());
        run(handle, cx, "zero");
        lab.expect_call("zero");
        std::mem::swap(&mut old, &mut lab.messages);
        lab.release(handle, cx);
        lab.quiet();
    });
}

#[test]
fn a_timeout_rex_reports_asks_the_user_to_check_first() {
    with_lab("a_timeout_rex_reports_asks_the_user_to_check_first", |handle, cx, mut lab| {
        for error in [
            json!({"code": "timeout", "message": "timeout: the method took too long"}),
            json!({"code": "internal", "status": 504, "message": "gateway"}),
        ] {
            run(handle, cx, "zero");
            let rpc = lab.expect_call("zero");
            lab.answer(&rpc, json!({"error": error}));
            assert_eq!(lab.notice(WAIT).as_deref(), Some(TIMED_OUT));
        }
    });
}

#[test]
fn a_block_action_cut_off_by_a_lost_connection_is_not_reported() {
    with_lab("a_block_action_cut_off_by_a_lost_connection_is_not_reported", |handle, cx, mut lab| {
        run(handle, cx, "zero");
        lab.expect_call("zero");
        // Only the running call can still send a notice.
        handle.update(cx, |ws, _, _| ws.msg_tx = mpsc::unbounded_channel().0).unwrap();
        lab.rt.block_on(async { lab.peer.close(None).await.unwrap() });
        let ended = lab.rt.block_on(async { timeout(WAIT, lab.messages.recv()).await });
        assert!(ended.expect("the call ends with its connection").is_none());
    });
}
