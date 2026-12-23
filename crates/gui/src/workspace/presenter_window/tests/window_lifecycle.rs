use super::*;

#[::core::prelude::v1::test]
fn restore_and_late_close_are_scoped_to_their_assignment() {
    with_test_workspace(module_path!(), "restore_and_late_close_are_scoped_to_their_assignment", |owner, cx| {
        let first = owner
            .update(cx, |ws, _, cx| {
                setup(ws);
                present(ws, "one", cx)
            })
            .unwrap();
        let token = first.read(cx).unwrap().token;
        first.update(cx, |presenter, window, cx| presenter.restore(window, cx)).unwrap();
        assert!(first.read(cx).is_err());
        let second = owner
            .update(cx, |ws, _, cx| {
                assert!(ws.presenter_windows.handles.is_empty());
                let second = present(ws, "one", cx);
                ws.presenter_windows.window_closed(&mut ws.presenters, token);
                assert_eq!(ws.presenter_windows.handles.len(), 1);
                second
            })
            .unwrap();
        assert_ne!(second.read(cx).unwrap().token, token);
        second.update(cx, |_, window, _| window.remove_window()).unwrap();
        assert!(owner.read(cx).unwrap().presenter_windows.handles.is_empty());
    });
}

#[::core::prelude::v1::test]
fn the_next_presenter_assignment_can_queue_only_one_close() {
    with_test_workspace(module_path!(), "the_next_presenter_assignment_can_queue_only_one_close", |owner, cx| {
        let (rt, _listener, _peer) = owner
            .update(cx, |ws, _, cx| {
                let fixture = bootstrap_test_terminal_peer(ws);
                show_test_snapshot(ws, view("fixture", 1, &["one"]));
                let (tx, mut rx) = ordered_queue::channel();
                ws.ordered_tx = Some(tx);
                assert!(ws.presented_tab("one").is_none());
                present(ws, "one", cx);
                let first = ws.presented_tab("one").unwrap();
                ws.restore_presented_tab(first, cx);
                assert!(ws.presented_tab("one").is_none());
                assert!(matches!(rx.try_recv(), Ok(Ordered::PostRestoreView { token, .. }) if token == first));
                present(ws, "one", cx);
                let second = ws.presented_tab("one").unwrap();
                assert_ne!(first, second);
                ws.close_presented_tab("one", first, cx);
                assert!(rx.try_recv().is_err(), "the old assignment cannot close the new one");
                for _ in 0..4 {
                    ws.close_presented_tab("one", second, cx);
                }
                assert!(matches!(rx.try_recv(), Ok(Ordered::Close(..))));
                assert!(rx.try_recv().is_err(), "the close was already queued");
                assert_eq!(ws.presented_tab("one"), Some(second));
                assert!(ws.presented_tab_close_pending(second));
                fixture
            })
            .unwrap();
        owner.read(cx).unwrap().installed_control().unwrap().close();
        drop(rt);
    });
}

fn ordered_close_failure(case: CloseFailure, test: &str) {
    use futures::SinkExt;
    use std::time::Duration;
    use tokio_tungstenite::tungstenite::Message;

    with_test_workspace(module_path!(), test, move |owner, cx| {
        let (rt, mut peer, rx, ctl, token) = owner
            .update(cx, |ws, _, cx| {
                let (rt, peer) = install_test_terminal_peer_with_short_reply_deadline(ws);
                show_test_snapshot(ws, view("fixture", 1, &["one", "two"]));
                let (tx, rx) = ordered_queue::channel();
                ws.ordered_tx = Some(tx);
                present(ws, "one", cx);
                let token = ws.presented_tab("one").unwrap();
                ws.close_presented_tab("one", token, cx);
                assert!(ws.presented_tab_close_pending(token));
                ws.ordered_tx = None;
                (rt, peer, rx, ws.installed_control().unwrap().clone(), token)
            })
            .unwrap();
        let connection = ctl.connection() + u64::from(case == CloseFailure::StaleConnection);
        let attachments = crate::attachments::Attachments::new(ctl.clone(), connection, "fixture".into());
        let messages = rt.block_on(async {
            tokio::time::timeout(Duration::from_secs(5), async {
                let (tx, mut replies) = tokio::sync::mpsc::unbounded_channel();
                let worker = tokio::spawn(ordered_queue::run_ordered(rx, ctl.clone(), attachments, tx, 1));
                if case != CloseFailure::StaleConnection {
                    let id = request(&mut peer, "session.attach", json!({"session_id":"fixture"})).await;
                    if case != CloseFailure::AttachTimeout {
                        reply(&mut peer, id, json!({"view":view("fixture", 1, &["one", "two"])})).await;
                        let call = request_method(&mut peer, "session.close_window").await;
                        assert_eq!(call["payload"]["window_id"], "one");
                        if case == CloseFailure::Refused {
                            peer.send(Message::text(
                                json!({"type":"response", "id":call["id"],
                                "error":{"code":"refused", "message":"close refused"}})
                                .to_string(),
                            ))
                            .await
                            .unwrap();
                        } else if case == CloseFailure::ReplyLost {
                            peer.close(None).await.unwrap();
                        }
                    }
                }
                worker.await.unwrap();
                let mut messages = Vec::new();
                while let Some(msg) = replies.recv().await {
                    messages.push(msg);
                }
                messages
            })
            .await
            .expect("ordered close did not finish")
        });
        owner
            .update(cx, |ws, _, cx| {
                assert!(messages.iter().any(|msg| matches!(msg, Msg::Status(_))), "close failure should be reported");
                for msg in messages {
                    ws.on_msg(msg, cx);
                }
                assert_eq!(ws.presented_tab("one"), Some(token));
                let unanswered = matches!(case, CloseFailure::CloseTimeout | CloseFailure::ReplyLost);
                assert_eq!(ws.presented_tab_close_pending(token), unanswered, "{case:?}");
                let (tx, mut rx) = ordered_queue::channel();
                ws.ordered_tx = Some(tx);
                ws.close_presented_tab("one", token, cx);
                assert_eq!(matches!(rx.try_recv(), Ok(Ordered::Close(..))), !unanswered, "{case:?}");
                if case == CloseFailure::CloseTimeout {
                    ws.restore_presented_tab(token, cx);
                    assert!(matches!(rx.try_recv(), Ok(Ordered::PostRestoreView { .. })));
                    ws.close_ordered("session.close_window", json!({"session_id":"fixture", "window_id":"one"}));
                    assert!(rx.try_recv().is_err(), "Restore must not allow a retry of an unanswered close");
                    assert!(ws.apply_view(view("fixture", 2, &["two"])));
                    assert!(ws.apply_view(view("fixture", 3, &["one", "two"])));
                    ws.close_ordered("session.close_window", json!({"session_id":"fixture", "window_id":"one"}));
                    assert!(matches!(rx.try_recv(), Ok(Ordered::Close(..))), "a confirmed removal settles the guard");
                }
            })
            .unwrap();
        ctl.close();
    });
}

#[::core::prelude::v1::test]
fn refused_presented_close_can_be_requested_again() {
    ordered_close_failure(CloseFailure::Refused, "refused_presented_close_can_be_requested_again");
}

#[::core::prelude::v1::test]
fn stale_connection_does_not_keep_an_unsent_presented_close_pending() {
    ordered_close_failure(
        CloseFailure::StaleConnection,
        "stale_connection_does_not_keep_an_unsent_presented_close_pending",
    );
}

#[::core::prelude::v1::test]
fn unanswered_attach_does_not_keep_an_unsent_presented_close_pending() {
    ordered_close_failure(
        CloseFailure::AttachTimeout,
        "unanswered_attach_does_not_keep_an_unsent_presented_close_pending",
    );
}

#[::core::prelude::v1::test]
fn unanswered_presented_close_cannot_be_requested_again() {
    ordered_close_failure(CloseFailure::CloseTimeout, "unanswered_presented_close_cannot_be_requested_again");
}

#[::core::prelude::v1::test]
fn lost_presented_close_reply_keeps_the_token_pending() {
    ordered_close_failure(CloseFailure::ReplyLost, "lost_presented_close_reply_keeps_the_token_pending");
}

#[::core::prelude::v1::test]
fn tab_reaches_the_close_button_on_the_presented_stage() {
    with_test_workspace(module_path!(), "tab_reaches_the_close_button_on_the_presented_stage", |owner, cx| {
        let (rt, _peer) = owner
            .update(cx, |ws, _, cx| {
                let fixture = install_test_terminal_peer_with_short_reply_deadline(ws);
                present(ws, "w1", cx);
                assert!(ws.presented_tab("w1").is_some());
                fixture
            })
            .unwrap();
        cx.update_window(owner.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
        owner
            .update(cx, |ws, window, cx| {
                let event = KeyDownEvent {
                    keystroke: Keystroke::parse("tab").unwrap(),
                    is_held: false,
                    prefer_character_input: false,
                };
                ws.surface.focus.focus(window, cx);
                ws.tab_key(false, Some(&event), window, cx);
                assert!(ws.presented_close_focus().unwrap().is_focused(window), "Tab should focus Close Tab");
                ws.tab_key(true, Some(&event), window, cx);
                assert!(ws.surface.focus.is_focused(window), "Shift+Tab should return to the stage");
                ws.tab_key(false, Some(&event), window, cx);
                ws.restore_presented_tab(ws.presented_tab("w1").unwrap(), cx);
            })
            .unwrap();
        cx.update_window(owner.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
        owner
            .update(cx, |ws, window, _| {
                assert!(ws.surface.focus.is_focused(window), "Restore should return focus from Close Tab to the stage");
                ws.installed_control().unwrap().close();
            })
            .unwrap();
        drop(rt);
    });
}

#[::core::prelude::v1::test]
fn an_actual_workspace_close_retires_windows_even_when_its_entity_is_retained() {
    with_test_workspace(
        module_path!(),
        "an_actual_workspace_close_retires_windows_even_when_its_entity_is_retained",
        |owner, cx| {
            let retained = owner.entity(cx).unwrap();
            let windows = owner
                .update(cx, |ws, _, cx| {
                    setup(ws);
                    [present(ws, "one", cx), present(ws, "two", cx)]
                })
                .unwrap();
            owner.update(cx, |ws, window, cx| ws.command_in(Command::CloseWindow, window, cx)).unwrap();
            assert!(retained.read(cx).presenter_windows.handles.is_empty());
            assert!(windows.iter().all(|handle| handle.read(cx).is_err()));
        },
    );
}

#[::core::prelude::v1::test]
fn admitted_resume_view_reactivates_only_the_surviving_window() {
    with_test_clipboard_workspace(
        module_path!(),
        "admitted_resume_view_reactivates_only_the_surviving_window",
        |owner, app| {
            let ([first, second], rt, ctl, _peer) = app.update(|cx| back_fixture(owner, true, cx));
            app.update(|cx| {
                for handle in [first, second] {
                    assert!(handle.read(cx).unwrap().suspended);
                }
                owner.update(cx, |ws, _, _| assert!(ws.apply_view(view("fixture", 3, &["two"])))).unwrap();
            });
            app.run_until_parked();
            app.update(|cx| {
                assert!(first.read(cx).is_err());
                assert!(!second.read(cx).unwrap().suspended);
            });
            ctl.close();
            drop(rt);
        },
    );
}

#[::core::prelude::v1::test]
fn accepted_fresh_client_retires_all_windows() {
    with_test_workspace(module_path!(), "accepted_fresh_client_retires_all_windows", |owner, cx| {
        let (windows, _rt, ctl, _peer) = back_fixture(owner, false, cx);
        assert!(windows.iter().all(|handle| handle.read(cx).is_err()));
        owner
            .update(cx, |ws, _, _| {
                accept_test_terminal_generation(ws, true);
                assert!(ws.apply_view(view("fixture", 3, &["two"])));
                assert!(ws.post_restore.is_none(), "a fresh client's admitted view must release the old input fence");
                assert_eq!(ws.tab_to_show_in_window(None), Ok("two"));
            })
            .unwrap();
        ctl.close();
    });
}

#[::core::prelude::v1::test]
fn finishing_bootstrap_retires_windows_even_with_the_same_session_and_tab() {
    with_test_workspace(
        module_path!(),
        "finishing_bootstrap_retires_windows_even_with_the_same_session_and_tab",
        |owner, cx| {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            let (ctl, events, _peer) = rt.block_on(test_control_peer());
            let windows = owner
                .update(cx, |ws, _, cx| {
                    setup(ws);
                    let windows = [present(ws, "one", cx), present(ws, "two", cx)];
                    ws.rt = rt.handle().clone();
                    let connection = ctl.connection();
                    assert!(ws.finish_attached(
                        Attachment {
                            quick: None,
                            connection,
                            ctl: ctl.clone(),
                            events,
                            session_id: "shown".into(),
                            view: view("shown", 2, &["one", "two"]),
                            sessions: Vec::new(),
                            seq: 1,
                            list_at: std::time::Instant::now(),
                            instance_id: None,
                        },
                        cx
                    ));
                    // Retirement must be synchronous, before any view reconciliation message is handled.
                    assert!(ws.presenter_windows.handles.is_empty());
                    windows
                })
                .unwrap();
            assert!(windows.iter().all(|handle| handle.read(cx).is_err()));
            ctl.close();
        },
    );
}

#[::core::prelude::v1::test]
fn drop_and_destroy_paths_and_switch_retire_all_windows() {
    with_test_workspace(module_path!(), "drop_and_destroy_paths_and_switch_retire_all_windows", |owner, cx| {
        for case in ["gone", "drop", "destroyed", "probed", "switched"] {
            let (windows, _fixture) = owner
                .update(cx, |ws, window, cx| {
                    let fixture = (case == "probed").then(|| bootstrap_test_terminal_peer(ws));
                    if fixture.is_some() {
                        assert!(ws.apply_view(view("fixture", 1, &["one", "two"])));
                    } else {
                        setup(ws);
                    }
                    let windows = [present(ws, "one", cx), present(ws, "two", cx)];
                    match case {
                        "gone" => ws.observe_test_host_gone(window, cx),
                        "drop" => ws.drop_connection(window, cx),
                        "destroyed" => destroy_test_shown(ws, window, cx),
                        "probed" => {
                            assert!(ws.sessions.load(Vec::new(), 1, ws.sessions.epoch()));
                            ws.check_shown();
                            ws.on_msg(
                                Msg::Probed { connection: ws.accepted_epoch(), session: "fixture".into(), gone: true },
                                cx,
                            );
                            assert!(ws.was_destroyed());
                        }
                        "switched" => assert!(install_test_switch(ws, "other", view("other", 1, &["one"]), cx)),
                        _ => unreachable!(),
                    }
                    assert!(ws.presenter_windows.handles.is_empty());
                    (windows, fixture)
                })
                .unwrap();
            assert!(windows.iter().all(|handle| handle.read(cx).is_err()), "{case}");
        }
    });
}
