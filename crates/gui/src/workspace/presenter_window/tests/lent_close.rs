use super::*;
use crate::workspace::tests::install_test_terminal_peer_with_short_reply_deadline;
use futures::SinkExt;
use std::time::Duration;
use tokio_tungstenite::tungstenite::Message;

fn with_presenter_test(name: &str, run: impl FnOnce(WindowHandle<Workspace>, &mut App) + 'static) {
    with_test_workspace_using(module_path!(), name, true, run);
}

fn queue_close(ws: &mut Workspace) {
    ws.queue_undoable_close(ws.accepted_epoch(), "block.close", json!({"session_id":"fixture", "block_id":TARGET}));
}

fn pending(ws: &Workspace) -> bool {
    ws.presenter_closes.pane_pending(&ws.presenter_identity(), TARGET)
}

fn held_close(name: &str, lost_reply: bool) {
    with_presenter_test(name, move |owner, cx| {
        let (rt, mut peer, rx, ctl, presenter) = owner
            .update(cx, |ws, _, cx| {
                let (rt, peer) = install_test_terminal_peer_with_short_reply_deadline(ws);
                show_test_snapshot(ws, commands_view(true));
                let (tx, rx) = ordered_queue::channel();
                ws.ordered_tx = Some(tx);
                ws.take_keymap(&json!({"bindings":[{"keys":["alt+f6"],"action":"pane.close"}]}));
                let presenter = ws.open_test_presenter_scope(float_scope(), cx).downcast().unwrap();
                (rt, peer, rx, ws.installed_control().unwrap().clone(), presenter)
            })
            .unwrap();
        press(presenter, cx, &binding_press());
        press(presenter, cx, &binding_press());
        let (tx, mut replies) = tokio::sync::mpsc::unbounded_channel();
        let attachments = crate::attachments::Attachments::new(ctl.clone(), ctl.connection(), "fixture".into());
        let worker = rt.spawn(ordered_queue::run_ordered(rx, ctl.clone(), attachments, tx, 1));
        let submit = rt.block_on(async {
            let attach = next_routing_request(&mut peer).await;
            assert_eq!(attach["method"], "session.attach");
            answer_request(&mut peer, &attach, json!({"view":commands_view(true)})).await;
            tokio::time::timeout(Duration::from_secs(2), replies.recv()).await.unwrap().unwrap()
        });
        assert!(matches!(submit, Msg::SubmitSurface(_)));
        owner.update(cx, |ws, _, cx| ws.on_msg(submit, cx)).unwrap();
        let held = rt.block_on(async {
            let close = next_routing_request(&mut peer).await;
            assert_eq!(close["method"], "block.close");
            assert_eq!(close["payload"], json!({"session_id":"fixture", "block_id":TARGET, "undoable_for_secs":60}));
            close
        });
        // The first close is in flight, but Rex still advertises the original pane.
        press(presenter, cx, &binding_press());
        let first = presenter.read(cx).unwrap().token;
        presenter.update(cx, |this, window, cx| this.restore(window, cx)).unwrap();
        assert!(presenter.read(cx).is_err());
        let reopened = owner
            .update(cx, |ws, _, cx| {
                assert!(pending(ws));
                queue_close(ws); // No assignment: must not fall through to an ordinary close.
                let keep = crate::closing::CloseOthers { tab: "presented".into(), pane: Some(ALT.into()) };
                assert!(
                    !ws.queue_close(crate::closing::UndoableClose::other(
                        keep,
                        "fixture",
                        TARGET,
                        ws.accepted_epoch(),
                        ws.implicit_end.clone()
                    )),
                    "bulk close must respect the receipt after native Restore"
                );
                let reopened = ws.open_test_presenter_scope(float_scope(), cx).downcast::<PresenterWindow>().unwrap();
                assert_ne!(reopened.read(cx).unwrap().token, first);
                queue_close(ws);
                // Let the real ordered worker drain, including Restore's ordered view read.
                ws.ordered_tx = None;
                reopened
            })
            .unwrap();
        let mut close_requests = 1;
        let messages = rt.block_on(async {
            tokio::time::timeout(Duration::from_secs(5), async {
                if lost_reply {
                    peer.close(None).await.unwrap();
                } else {
                    // Withhold the close reply past its deadline. The queued Restore read must
                    // be the next request, never a second block.close.
                    let read = next_routing_request(&mut peer).await;
                    close_requests += usize::from(read["method"] == "block.close");
                    assert_eq!(read["method"], "session.view", "unexpected replay: {read}");
                    answer_request(&mut peer, &read, commands_view(true)).await;
                }
                worker.await.unwrap();
                let mut messages = Vec::new();
                while let Some(msg) = replies.recv().await {
                    messages.push(msg);
                }
                if !lost_reply {
                    // Even a late successful answer must not authorize a retry.
                    answer_request(&mut peer, &held, json!({"revision":2})).await;
                    no_input(&mut peer).await;
                }
                messages
            })
            .await
            .expect("held close worker did not finish")
        });
        owner
            .update(cx, |ws, _, cx| {
                assert!(messages.iter().any(|msg| matches!(msg, Msg::Status(_))));
                for msg in messages {
                    ws.on_msg(msg, cx);
                }
                assert!(pending(ws), "unknown outcomes keep their attachment/block receipt");
                let (tx, mut rx) = ordered_queue::channel();
                ws.ordered_tx = Some(tx);
                queue_close(ws);
                assert!(rx.try_recv().is_err(), "reopened assignment must not retry or fall through");
                // View absence can also mean a live detached pane; it cannot settle a lost reply.
                let mut absent = commands_view(true);
                absent["revision"] = json!(2);
                absent["windows"][1]["layers"].as_array_mut().unwrap().pop();
                show_test_snapshot(ws, absent);
                let mut returned = commands_view(true);
                returned["revision"] = json!(3);
                show_test_snapshot(ws, returned);
                queue_close(ws);
                assert!(pending(ws));
                assert!(!matches!(rx.try_recv(), Ok(Ordered::Close(..))), "absence is not confirmation");
            })
            .unwrap();
        assert_eq!(close_requests, 1, "only one block.close may reach the peer");
        // Keep the new native window alive until after the lost-reply assertions.
        let _ = reopened;
        ctl.close();
    });
}

#[::core::prelude::v1::test]
fn pane_window_held_close_sends_once_across_native_restore_and_reopen() {
    held_close("pane_window_held_close_sends_once_across_native_restore_and_reopen", false);
}

#[::core::prelude::v1::test]
fn pane_window_lost_close_reply_keeps_receipt_across_native_restore_and_reopen() {
    held_close("pane_window_lost_close_reply_keeps_receipt_across_native_restore_and_reopen", true);
}

fn unsent_close(case: CloseFailure, name: &str) {
    with_presenter_test(name, move |owner, cx| {
        let (rt, mut peer, mut rx, ctl) = owner
            .update(cx, |ws, _, cx| {
                let (rt, peer) = install_test_terminal_peer_with_short_reply_deadline(ws);
                show_test_snapshot(ws, commands_view(true));
                ws.open_test_presenter_scope(float_scope(), cx);
                let (tx, rx) = ordered_queue::channel();
                ws.ordered_tx = Some(tx);
                queue_close(ws);
                queue_close(ws);
                assert!(pending(ws));
                (rt, peer, rx, ws.installed_control().unwrap().clone())
            })
            .unwrap();
        let Ordered::Close(close, _) = rx.try_recv().unwrap() else { panic!("expected close") };
        assert!(rx.try_recv().is_err(), "duplicate invocation must not queue a second close");
        let connection = ctl.connection() + u64::from(case == CloseFailure::StaleConnection);
        let attachments = crate::attachments::Attachments::new(ctl.clone(), connection, "fixture".into());
        let messages = rt.block_on(async {
            let (tx, mut replies) = tokio::sync::mpsc::unbounded_channel();
            let worker = tokio::spawn(async move { close.run_close(&tx, &attachments).await });
            if case != CloseFailure::StaleConnection {
                let attach = next_routing_request(&mut peer).await;
                assert_eq!(attach["method"], "session.attach");
                if case == CloseFailure::Refused {
                    answer_request(&mut peer, &attach, json!({"view":commands_view(true)})).await;
                    let close = next_routing_request(&mut peer).await;
                    assert_eq!(close["method"], "block.close");
                    peer.send(Message::text(
                        json!({"type":"response", "id":close["id"],
                        "error":{"code":"refused", "message":"close refused"}})
                        .to_string(),
                    ))
                    .await
                    .unwrap();
                }
            }
            assert!(!tokio::time::timeout(Duration::from_secs(5), worker).await.unwrap().unwrap().outcome_unknown);
            let mut messages = Vec::new();
            while let Some(msg) = replies.recv().await {
                messages.push(msg);
            }
            messages
        });
        owner
            .update(cx, |ws, _, cx| {
                for msg in messages {
                    ws.on_msg(msg, cx);
                }
                assert!(!pending(ws), "unsent or definitively refused close can be requested again");
                queue_close(ws);
                assert!(matches!(rx.try_recv(), Ok(Ordered::Close(..))));
                queue_close(ws);
                assert!(rx.try_recv().is_err());
            })
            .unwrap();
        ctl.close();
    });
}

#[::core::prelude::v1::test]
fn pane_window_refused_close_releases_receipt() {
    unsent_close(CloseFailure::Refused, "pane_window_refused_close_releases_receipt");
}

#[::core::prelude::v1::test]
fn pane_window_unanswered_attach_releases_unsent_close_receipt() {
    unsent_close(CloseFailure::AttachTimeout, "pane_window_unanswered_attach_releases_unsent_close_receipt");
}

#[::core::prelude::v1::test]
fn pane_window_stale_connection_releases_unsent_close_receipt() {
    unsent_close(CloseFailure::StaleConnection, "pane_window_stale_connection_releases_unsent_close_receipt");
}

#[::core::prelude::v1::test]
fn pane_window_close_receipt_settles_only_for_exact_undo_or_ticket() {
    with_presenter_test("pane_window_close_receipt_settles_only_for_exact_undo_or_ticket", |owner, cx| {
        let (rt, _peer) = owner
            .update(cx, |ws, _, cx| {
                let (rt, peer) = install_test_terminal_peer_with_short_reply_deadline(ws);
                show_test_snapshot(ws, commands_view(true));
                ws.open_test_presenter_scope(float_scope(), cx);
                ws.ordered_tx = None;
                queue_close(ws);
                assert!(!pending(ws), "a failed enqueue must not retain a receipt");
                let (tx, mut rx) = ordered_queue::channel();
                ws.ordered_tx = Some(tx);
                queue_close(ws);
                let Ordered::Close(_, _) = rx.try_recv().unwrap() else { panic!("expected close") };
                let attachment = ws.presenter_identity();
                // Exercise settlement using the same receipt carried by the close job's replies.
                let ticket = ws.presenter_closes.next_ticket();
                ws.presenter_closes.track_pane(ticket, attachment.clone(), "second-pane".into());
                ws.presented_close_settled(ticket, cx);
                assert!(pending(ws), "a late reply for another close cannot clear this receipt");
                ws.settle_presenter_undo("different", None, Some(TARGET));
                assert!(pending(ws), "undo on another attachment cannot clear this receipt");
                ws.settle_presenter_undo("fixture", None, Some(TARGET));
                assert!(!pending(ws));
                (rt, peer)
            })
            .unwrap();
        drop(rt);
    });
}
