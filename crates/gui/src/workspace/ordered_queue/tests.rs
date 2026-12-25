use serde_json::json;

use super::{Duration, FocusCall, Msg, Ordered, Stall, channel, control};
use crate::workspace::tests::{install_test_terminal_peer, with_test_workspace};

#[::core::prelude::v1::test]
fn an_ordered_queue_stalled_on_the_server_toasts_once_until_it_answers_again() {
    let unanswered = || anyhow::Error::new(control::Unanswered { waited: Duration::from_secs(15) });
    let mut stall = Stall::default();
    assert_eq!(
        stall.toast("block.close", &unanswered()).as_deref(),
        Some("block.close: the Rex server didn't answer within 15s")
    );
    assert_eq!(stall.toast("session.focus_block", &unanswered()), None);
    stall.clear();
    assert!(stall.toast("client.action", &unanswered()).is_some());
}

#[::core::prelude::v1::test]
fn a_client_action_is_pending_from_its_place_in_the_queue_to_its_answer() {
    let (tx, mut rx) = channel();
    let [main, own_window, never] = ["one", "two", "three"].map(|action| json!({"action": action, "block_id": "b1"}));
    let pending = || [&main, &own_window, &never].map(|payload| tx.client_action_pending(payload));
    assert!(tx.send(Ordered::RemoteCall(1, "client.action".into(), main.clone())).is_ok());
    let focus = Ordered::Focus {
        connection: 1,
        call: FocusCall::mutation("client.action", own_window.clone()),
        sent: tokio::sync::oneshot::channel().0,
        completed: None,
        ignore_missing: false,
        error_notice: None,
    };
    assert!(tx.send(focus).is_ok());
    assert!(tx.send(Ordered::Call("fixture.after".into(), never.clone())).is_ok());
    assert_eq!(pending(), [true, true, false]);
    for left in [[true, true, false], [false, true, false], [false; 3]] {
        assert!(rx.try_recv().is_ok());
        assert_eq!(pending(), left);
    }
}

#[::core::prelude::v1::test]
fn pane_write_overflow_records_one_failure_episode_and_keeps_one_toast() {
    let name = "pane_write_overflow_records_one_failure_episode_and_keeps_one_toast";
    with_test_workspace(module_path!(), name, |workspace, app| {
        workspace
            .update(app, |ws, _, cx| {
                let (_rt, _peer) = install_test_terminal_peer(ws);
                let (queue, jobs) = channel();
                ws.ordered_tx = Some(queue.clone());
                let (tx, mut notices) = tokio::sync::mpsc::unbounded_channel();
                ws.msg_tx = tx;
                let _earlier_paste = ws.focus_order.track_pane_input(ws.accepted_epoch());
                let arm = ws.receipt_destination(workspace.window_id(), cx.entity_id());
                ws.start_receipt(arm, cx).unwrap();

                let over_limit = b"fixture-canary".repeat(super::MAX_PANE_WRITE_BYTES / 8);
                ws.write_pane_input("b1", &over_limit);
                ws.write_pane_input("b1", &over_limit);
                assert_eq!(queue.pending(), 0);
                assert!(matches!(notices.try_recv(), Ok(Msg::Status(_))));
                assert!(notices.try_recv().is_err());
                let receipt = ws.copy_receipt().unwrap();
                assert_eq!(receipt.lines().nth(3).unwrap().split_once(' ').unwrap().1, "input not submitted C1");
                assert_eq!(receipt.lines().count(), 4);
                drop(jobs);
            })
            .unwrap();
    });
}

pub(super) mod bulk_undo {
    use std::time::Duration;

    use futures::{SinkExt, StreamExt};
    use rex_core::control::Control;
    use serde_json::{Value, json};
    use tokio::{
        net::TcpListener,
        sync::{mpsc, oneshot, watch},
        task::JoinHandle,
        time::timeout,
    };
    use tokio_tungstenite::tungstenite::Message;

    use crate::{
        attachments::Attachments,
        closing::{BulkKind, CloseOthers, ImplicitEnd, UndoableClose},
        settings::LastTabClosing,
        workspace::{
            Msg, UndoOutcome,
            close_history::CloseBatch,
            ordered_queue::{Ordered, OrderedTx, channel, run_ordered},
            tests::{TestPeer, connect_test_peer},
        },
    };

    pub(in crate::workspace::ordered_queue) const SESSION: &str = "lab";

    pub(in crate::workspace::ordered_queue) async fn next_call(peer: &mut TestPeer, wait: Duration) -> Value {
        serde_json::from_str(&next_wire(peer, wait).await).unwrap()
    }

    pub(in crate::workspace::ordered_queue) async fn next_wire(peer: &mut TestPeer, wait: Duration) -> String {
        timeout(wait, async {
            loop {
                match peer.next().await.unwrap().unwrap() {
                    Message::Text(text) => return text.to_string(),
                    Message::Ping(_) | Message::Pong(_) => (),
                    other => panic!("expected a request, got {other:?}"),
                }
            }
        })
        .await
        .expect("the test peer did not receive a request")
    }

    pub(in crate::workspace::ordered_queue) async fn reply(peer: &mut TestPeer, call: &Value, payload: Value) {
        peer.send(Message::text(json!({"type": "response", "id": call["id"], "payload": payload}).to_string()))
            .await
            .unwrap();
    }

    async fn reply_not_found(peer: &mut TestPeer, call: &Value) {
        peer.send(Message::text(
            json!({"type": "response", "id": call["id"], "error": {"code": "not_found", "message": "expired"}})
                .to_string(),
        ))
        .await
        .unwrap();
    }

    pub(in crate::workspace::ordered_queue) async fn no_call(peer: &mut TestPeer, wait: Duration) {
        assert!(timeout(wait, peer.next()).await.is_err(), "the worker sent an unexpected request");
    }

    pub(in crate::workspace::ordered_queue) fn close_others_view(panes: bool) -> Value {
        if panes {
            let blocks: Vec<_> = ["keep-pane", "pane-b", "pane-c", "pane-d", "pane-e"]
                .into_iter()
                .map(|id| json!({"block_id": id}))
                .collect();
            json!({
                "session_id": SESSION,
                "revision": 5,
                "windows": [{"window_id": "tab-a", "layers": [{"blocks": blocks}]}]
            })
        } else {
            let windows: Vec<_> =
                ["tab-a", "tab-b", "tab-c", "tab-d", "tab-e"].into_iter().map(|id| json!({"window_id": id})).collect();
            json!({"session_id": SESSION, "revision": 5, "windows": windows})
        }
    }

    pub(in crate::workspace::ordered_queue) fn close_other(
        panes: bool,
        target: &str,
        connection: u64,
        batch: u64,
    ) -> UndoableClose {
        let keep = CloseOthers { tab: "tab-a".into(), pane: panes.then(|| "keep-pane".to_owned()) };
        let batch = CloseBatch::for_test(batch, SESSION, keep);
        UndoableClose::other(batch, target, connection, ImplicitEnd::new(LastTabClosing::KeepSession))
    }

    pub(in crate::workspace::ordered_queue) async fn queue(
        short: bool,
    ) -> (Control, TestPeer, OrderedTx, mpsc::UnboundedReceiver<Msg>, JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (ctl, _events, peer) = connect_test_peer(&listener).await;
        let ctl = if short { ctl.with_short_reply_deadline() } else { ctl };
        let connection = ctl.connection();
        let attachments = Attachments::new(ctl.clone(), connection, SESSION.into());
        let (tx, rx) = channel();
        let (replies, results) = mpsc::unbounded_channel();
        let worker = tokio::spawn(run_ordered(rx, ctl.clone(), attachments, replies, 1));
        (ctl, peer, tx, results, worker)
    }

    fn origin(panes: bool) -> crate::history::Location {
        crate::history::Location::new(SESSION, "tab-a", if panes { "keep-pane" } else { "keep-tab-pane" })
    }

    fn undo(tx: &OrderedTx, connection: u64, origin: Option<crate::history::Location>) {
        let (sent, _sent) = oneshot::channel();
        let (settled, _settled) = watch::channel(());
        tx.send(Ordered::UndoClose { connection, navigation: 1, sent, settled, focus: None, origin, input: None })
            .unwrap();
    }

    async fn expect_focus(peer: &mut TestPeer, panes: bool) -> Value {
        let expected = if panes {
            r#""method":"session.focus_block","payload":{"session_id":"lab","block_id":"keep-pane"}}"#
        } else {
            r#""method":"session.focus_window","payload":{"session_id":"lab","window_id":"tab-a"}}"#
        };
        crate::workspace::tests::assert_focus_wire(&next_wire(peer, Duration::from_secs(2)).await, expected)
    }

    pub(in crate::workspace::ordered_queue) async fn answer_closes(
        peer: &mut TestPeer,
        panes: bool,
        targets: &[&str],
        view: &Value,
    ) {
        for (index, target) in targets.iter().enumerate() {
            let attach = next_call(peer, Duration::from_secs(2)).await;
            assert_eq!(attach["method"], "session.attach");
            assert_eq!(attach["payload"], json!({"session_id": SESSION}));
            reply(peer, &attach, json!({"view": view})).await;
            let close = next_call(peer, Duration::from_secs(2)).await;
            let (method, field) =
                if panes { ("block.close", "block_id") } else { ("session.close_window", "window_id") };
            assert_eq!(close["method"], method);
            assert_eq!(close["payload"], json!({"session_id": SESSION, field: target, "undoable_for_secs": 60}));
            reply(peer, &close, json!({"revision": 6 + index})).await;
        }
    }

    fn restored_pair(outcome: &UndoOutcome) -> Option<(&str, Option<&str>)> {
        match outcome {
            UndoOutcome::Restored { session, tab } if session == SESSION => {
                Some((tab.as_deref().unwrap_or_default(), None))
            }
            UndoOutcome::RestoredPane { session, block } if session == SESSION => Some(("tab-a", Some(block))),
            _ => None,
        }
    }

    #[tokio::test]
    async fn closing_other_tabs_or_panes_reopens_the_group_with_one_undo_close_in_reverse_order() {
        for panes in [false, true] {
            let (ctl, mut peer, tx, mut results, _worker) = queue(false).await;
            let connection = ctl.connection();
            let view = close_others_view(panes);
            let targets =
                if panes { ["pane-b", "pane-c", "pane-d", "pane-e"] } else { ["tab-b", "tab-c", "tab-d", "tab-e"] };
            for target in targets {
                tx.send(Ordered::Close(close_other(panes, target, connection, 7), None)).unwrap();
            }
            undo(&tx, connection, Some(origin(panes)));
            answer_closes(&mut peer, panes, &targets, &view).await;

            // Each reply belongs to the next older close, so the next request waits for it.
            for target in targets.into_iter().rev() {
                let call = next_call(&mut peer, Duration::from_secs(2)).await;
                assert_eq!(call["method"], "client.undo_close");
                assert_eq!(call["payload"], json!({}));
                no_call(&mut peer, Duration::from_millis(40)).await;
                let restored = if panes {
                    json!({"session_id": SESSION, "window_id": "tab-a", "block_id": target})
                } else {
                    json!({"session_id": SESSION, "window_id": target})
                };
                reply(&mut peer, &call, restored).await;
            }
            let focus = expect_focus(&mut peer, panes).await;
            reply(&mut peer, &focus, json!({})).await;
            no_call(&mut peer, Duration::from_millis(100)).await;
            let Msg::UndoFinished { outcome, .. } =
                timeout(Duration::from_secs(2), results.recv()).await.unwrap().unwrap()
            else {
                panic!("expected an undo result")
            };
            let UndoOutcome::Group { kind, total, restored, unanswered, failure } = outcome else {
                panic!("expected a bulk undo result")
            };
            assert_eq!(kind, if panes { BulkKind::Panes } else { BulkKind::Tabs });
            assert_eq!((total, restored.len()), (4, 4));
            assert!(!unanswered && failure.is_none());
            let ids: Vec<_> = restored.iter().filter_map(restored_pair).collect();
            let expected: Vec<_> = targets
                .into_iter()
                .rev()
                .map(|target| if panes { ("tab-a", Some(target)) } else { (target, None) })
                .collect();
            assert_eq!(ids, expected, "restored members keep the server's reverse close order");
            ctl.close();
        }
    }

    #[tokio::test]
    async fn an_intervening_close_clears_the_bulk_group_before_undo() {
        let (ctl, mut peer, tx, mut results, _worker) = queue(false).await;
        let connection = ctl.connection();
        let view = close_others_view(false);
        let targets = ["tab-b", "tab-c"];
        for target in targets {
            tx.send(Ordered::Close(close_other(false, target, connection, 3), None)).unwrap();
        }
        let single = UndoableClose::new(
            "session.close_window",
            json!({"session_id": SESSION, "window_id": "tab-d"}),
            connection,
            ImplicitEnd::new(LastTabClosing::KeepSession),
        );
        tx.send(Ordered::Close(single, None)).unwrap();
        undo(&tx, connection, Some(origin(false)));
        answer_closes(&mut peer, false, &targets, &view).await;

        let attach = next_call(&mut peer, Duration::from_secs(2)).await;
        assert_eq!(attach["method"], "session.attach");
        reply(&mut peer, &attach, json!({"view": close_others_view(false)})).await;
        let close = next_call(&mut peer, Duration::from_secs(2)).await;
        assert_eq!(close["method"], "session.close_window");
        assert_eq!(close["payload"]["window_id"], "tab-d");
        reply(&mut peer, &close, json!({"revision": 9})).await;

        let undo_call = next_call(&mut peer, Duration::from_secs(2)).await;
        assert_eq!(undo_call["method"], "client.undo_close");
        reply(&mut peer, &undo_call, json!({"session_id": SESSION, "window_id": "tab-d"})).await;
        no_call(&mut peer, Duration::from_millis(100)).await;
        let Msg::UndoFinished { outcome: UndoOutcome::Restored { tab: Some(tab), .. }, .. } =
            timeout(Duration::from_secs(2), results.recv()).await.unwrap().unwrap()
        else {
            panic!("a single close must undo with one call")
        };
        assert_eq!(tab, "tab-d");
        ctl.close();
    }

    #[tokio::test]
    async fn a_not_found_member_is_counted_and_the_group_continues() {
        for panes in [false, true] {
            let (ctl, mut peer, tx, mut results, _worker) = queue(false).await;
            let connection = ctl.connection();
            let view = close_others_view(panes);
            let targets =
                if panes { ["pane-b", "pane-c", "pane-d", "pane-e"] } else { ["tab-b", "tab-c", "tab-d", "tab-e"] };
            for target in targets {
                tx.send(Ordered::Close(close_other(panes, target, connection, 9), None)).unwrap();
            }
            undo(&tx, connection, Some(origin(panes)));
            answer_closes(&mut peer, panes, &targets, &view).await;

            let mut undo_calls = 0;
            for (index, target) in targets.into_iter().rev().enumerate() {
                let call = next_call(&mut peer, Duration::from_secs(2)).await;
                assert_eq!(call["method"], "client.undo_close");
                undo_calls += 1;
                if index == 1 {
                    reply_not_found(&mut peer, &call).await;
                } else {
                    let restored = if panes {
                        json!({"session_id": SESSION, "window_id": "tab-a", "block_id": target})
                    } else {
                        json!({"session_id": SESSION, "window_id": target})
                    };
                    reply(&mut peer, &call, restored).await;
                }
            }
            assert_eq!(undo_calls, 4, "a missing hold must not skip the older members");
            let focus = expect_focus(&mut peer, panes).await;
            reply(&mut peer, &focus, json!({})).await;
            no_call(&mut peer, Duration::from_millis(100)).await;
            let Msg::UndoFinished { outcome: UndoOutcome::Group { total, restored, .. }, .. } =
                timeout(Duration::from_secs(2), results.recv()).await.unwrap().unwrap()
            else {
                panic!("expected a bulk undo result")
            };
            assert_eq!((total, restored.len()), (4, 3));
            ctl.close();
        }
    }

    #[tokio::test]
    async fn a_timed_out_undo_member_stops_the_group_without_retrying() {
        let (ctl, mut peer, tx, mut results, _worker) = queue(true).await;
        let connection = ctl.connection();
        let view = close_others_view(false);
        let targets = ["tab-b", "tab-c", "tab-d", "tab-e"];
        for target in targets {
            tx.send(Ordered::Close(close_other(false, target, connection, 11), None)).unwrap();
        }
        undo(&tx, connection, Some(origin(false)));
        answer_closes(&mut peer, false, &targets, &view).await;

        let first = next_call(&mut peer, Duration::from_secs(2)).await;
        assert_eq!(first["method"], "client.undo_close");
        reply(&mut peer, &first, json!({"session_id": SESSION, "window_id": "tab-e"})).await;
        let second = next_call(&mut peer, Duration::from_secs(2)).await;
        assert_eq!(second["method"], "client.undo_close");

        let Msg::UndoFinished { outcome: UndoOutcome::Group { total, restored, unanswered, failure, .. }, .. } =
            timeout(Duration::from_secs(3), results.recv()).await.unwrap().unwrap()
        else {
            panic!("expected a bulk undo result")
        };
        assert_eq!((total, restored.len()), (4, 1));
        assert!(unanswered && failure.is_none());
        no_call(&mut peer, Duration::from_millis(150)).await;
        ctl.close();
    }

    #[tokio::test]
    async fn every_expired_hold_uses_the_empty_undo_path() {
        let (ctl, mut peer, tx, mut results, _worker) = queue(false).await;
        let connection = ctl.connection();
        let view = close_others_view(false);
        let targets = ["tab-b", "tab-c", "tab-d", "tab-e"];
        for target in targets {
            tx.send(Ordered::Close(close_other(false, target, connection, 13), None)).unwrap();
        }
        undo(&tx, connection, Some(origin(false)));
        answer_closes(&mut peer, false, &targets, &view).await;
        for _ in 0..targets.len() {
            let call = next_call(&mut peer, Duration::from_secs(2)).await;
            assert_eq!(call["method"], "client.undo_close");
            reply_not_found(&mut peer, &call).await;
        }
        no_call(&mut peer, Duration::from_millis(100)).await;
        let Msg::UndoFinished { outcome: UndoOutcome::Empty, .. } =
            timeout(Duration::from_secs(2), results.recv()).await.unwrap().unwrap()
        else {
            panic!("all expired holds must use the empty undo outcome")
        };
        ctl.close();
    }

    #[tokio::test]
    async fn a_new_bulk_close_replaces_the_previous_group() {
        let (ctl, mut peer, tx, mut results, _worker) = queue(false).await;
        let connection = ctl.connection();
        let view = close_others_view(false);
        for target in ["tab-b", "tab-c"] {
            tx.send(Ordered::Close(close_other(false, target, connection, 1), None)).unwrap();
        }
        answer_closes(&mut peer, false, &["tab-b", "tab-c"], &view).await;
        for target in ["tab-d", "tab-e"] {
            tx.send(Ordered::Close(close_other(false, target, connection, 2), None)).unwrap();
        }
        undo(&tx, connection, Some(origin(false)));
        answer_closes(&mut peer, false, &["tab-d", "tab-e"], &view).await;
        let mut calls = 0;
        for _ in 0..2 {
            let call = next_call(&mut peer, Duration::from_secs(2)).await;
            assert_eq!(call["method"], "client.undo_close");
            calls += 1;
            reply(&mut peer, &call, json!({"session_id": SESSION, "window_id": "tab-e"})).await;
        }
        let focus = expect_focus(&mut peer, false).await;
        reply(&mut peer, &focus, json!({})).await;
        no_call(&mut peer, Duration::from_millis(100)).await;
        assert_eq!(calls, 2);
        let Msg::UndoFinished { outcome: UndoOutcome::Group { total, restored, .. }, .. } =
            timeout(Duration::from_secs(2), results.recv()).await.unwrap().unwrap()
        else {
            panic!("expected the newer group result")
        };
        assert_eq!((total, restored.len()), (2, 2));
        ctl.close();
    }

    #[tokio::test]
    async fn a_not_found_focus_reply_keeps_the_group_notice_and_shows_no_error() {
        let (ctl, mut peer, tx, mut results, _worker) = queue(false).await;
        let connection = ctl.connection();
        let view = close_others_view(false);
        let targets = ["tab-b", "tab-c"];
        for target in targets {
            tx.send(Ordered::Close(close_other(false, target, connection, 15), None)).unwrap();
        }
        undo(&tx, connection, Some(origin(false)));
        answer_closes(&mut peer, false, &targets, &view).await;
        for target in targets.into_iter().rev() {
            let call = next_call(&mut peer, Duration::from_secs(2)).await;
            assert_eq!(call["method"], "client.undo_close");
            reply(&mut peer, &call, json!({"session_id": SESSION, "window_id": target})).await;
        }
        let focus = expect_focus(&mut peer, false).await;
        reply_not_found(&mut peer, &focus).await;
        let Msg::UndoFinished { outcome: UndoOutcome::Group { total, restored, .. }, .. } =
            timeout(Duration::from_secs(2), results.recv()).await.unwrap().unwrap()
        else {
            panic!("expected the group notice")
        };
        assert_eq!((total, restored.len()), (2, 2));
        assert!(
            timeout(Duration::from_millis(100), results.recv()).await.is_err(),
            "a gone origin must not show another notice"
        );
        no_call(&mut peer, Duration::from_millis(50)).await;
        ctl.close();
    }

    #[tokio::test]
    async fn restored_members_outside_the_origin_session_skip_the_focus_request() {
        let (ctl, mut peer, tx, mut results, _worker) = queue(false).await;
        let connection = ctl.connection();
        let view = close_others_view(false);
        let targets = ["tab-b", "tab-c"];
        for target in targets {
            tx.send(Ordered::Close(close_other(false, target, connection, 17), None)).unwrap();
        }
        undo(&tx, connection, Some(crate::history::Location::new("other", "tab-x", "pane-x")));
        answer_closes(&mut peer, false, &targets, &view).await;
        for target in targets.into_iter().rev() {
            let call = next_call(&mut peer, Duration::from_secs(2)).await;
            assert_eq!(call["method"], "client.undo_close");
            reply(&mut peer, &call, json!({"session_id": SESSION, "window_id": target})).await;
        }
        no_call(&mut peer, Duration::from_millis(100)).await;
        let Msg::UndoFinished { outcome: UndoOutcome::Group { total, restored, .. }, .. } =
            timeout(Duration::from_secs(2), results.recv()).await.unwrap().unwrap()
        else {
            panic!("expected the group notice")
        };
        assert_eq!((total, restored.len()), (2, 2));
        ctl.close();
    }

    #[tokio::test]
    async fn a_timed_out_focus_request_is_not_retried() {
        let (ctl, mut peer, tx, mut results, _worker) = queue(true).await;
        let connection = ctl.connection();
        let view = close_others_view(false);
        let targets = ["tab-b", "tab-c"];
        for target in targets {
            tx.send(Ordered::Close(close_other(false, target, connection, 19), None)).unwrap();
        }
        undo(&tx, connection, Some(origin(false)));
        answer_closes(&mut peer, false, &targets, &view).await;
        for target in targets.into_iter().rev() {
            let call = next_call(&mut peer, Duration::from_secs(2)).await;
            assert_eq!(call["method"], "client.undo_close");
            reply(&mut peer, &call, json!({"session_id": SESSION, "window_id": target})).await;
        }
        let focus = expect_focus(&mut peer, false).await;
        assert_eq!(focus["method"], "session.focus_window");
        no_call(&mut peer, Duration::from_millis(400)).await;
        let Msg::UndoFinished { outcome: UndoOutcome::Group { total, restored, .. }, .. } =
            timeout(Duration::from_secs(2), results.recv()).await.unwrap().unwrap()
        else {
            panic!("expected the group notice")
        };
        assert_eq!((total, restored.len()), (2, 2));
        ctl.close();
    }
}
