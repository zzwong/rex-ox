use super::*;
use crate::workspace::{
    Attachment, Command, Ordered, ordered_queue,
    tests::{
        bootstrap_test_display, bootstrap_test_terminal_peer, destroy_test_shown,
        drag_resize::{reply, request, request_method},
        install_test_switch, install_test_terminal_peer_with_short_reply_deadline, reconnect_test_peer,
        show_test_snapshot, test_control_peer, with_test_clipboard_workspace, with_test_workspace,
    },
};
use serde_json::{Value, json};

fn view(session: &str, revision: u64, tabs: &[&str]) -> Value {
    json!({"session_id": session, "revision": revision, "active_window_id": tabs.first(),
        "windows": tabs.iter().map(|tab| json!({"window_id": tab, "layers": []})).collect::<Vec<_>>()})
}

fn setup(ws: &mut Workspace) {
    bootstrap_test_display(ws, "shown", 1);
    show_test_snapshot(ws, view("shown", 1, &["one", "two"]));
}

fn present(ws: &mut Workspace, tab: &str, cx: &mut Context<Workspace>) -> WindowHandle<PresenterWindow> {
    ws.open_test_presenter(tab, cx).downcast().unwrap()
}

#[::core::prelude::v1::test]
fn failed_and_duplicate_native_opens_do_not_add_assignments() {
    with_test_clipboard_workspace(
        module_path!(),
        "failed_and_duplicate_native_opens_do_not_add_assignments",
        |owner, app| {
            app.update(|cx| {
                owner
                    .update(cx, |ws, window, cx| {
                        setup(ws);
                        let scope = Scope::Tab("one".into());
                        let identity = ws.presenter_identity();
                        assert!(
                            ws.presenter_windows
                                .open(
                                    &mut ws.presenters,
                                    scope.clone(),
                                    identity.clone(),
                                    ws.displayed.snapshot(),
                                    cx,
                                    |_, _| None
                                )
                                .is_none()
                        );
                        assert!(ws.presenters.assigned(&identity, &scope).is_none());
                        assert!(ws.presenter_windows.handles.is_empty());
                        let first = present(ws, "one", cx);
                        window.activate_window();
                        assert_eq!(cx.active_window().unwrap().window_id(), owner.window_id());
                        let second = ws
                            .presenter_windows
                            .open(
                                &mut ws.presenters,
                                scope.clone(),
                                identity.clone(),
                                ws.displayed.snapshot(),
                                cx,
                                |_, _| panic!("an existing assignment must not open a second native window"),
                            )
                            .unwrap();
                        assert_eq!(first.window_id(), second.window_id());
                        assert_eq!(cx.active_window().unwrap().window_id(), first.window_id());
                        assert_eq!(ws.presenter_windows.handles.len(), 1);
                    })
                    .unwrap();
                assert_eq!(crate::workspace::workspace_windows(cx), [owner]);
                assert_eq!(cx.windows().len(), 2);
            });
        },
    );
}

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
fn restoring_disarms_close_and_the_next_assignment_can_queue_only_one_close() {
    with_test_workspace(
        module_path!(),
        "restoring_disarms_close_and_the_next_assignment_can_queue_only_one_close",
        |owner, cx| {
            let (rt, _listener, _peer) = owner
                .update(cx, |ws, _, cx| {
                    let fixture = bootstrap_test_terminal_peer(ws);
                    show_test_snapshot(ws, view("fixture", 1, &["one"]));
                    let (tx, mut rx) = ordered_queue::channel();
                    ws.ordered_tx = Some(tx);
                    assert!(ws.presented_tab("one").is_none());
                    present(ws, "one", cx);
                    let first = ws.presented_tab("one").unwrap();
                    ws.close_presented_tab("one", first, cx);
                    assert!(rx.try_recv().is_err(), "the first click only asks for confirmation");
                    ws.restore_presented_tab(first, cx);
                    ws.close_presented_tab("one", first, cx);
                    assert!(ws.presented_tab("one").is_none());
                    assert!(rx.try_recv().is_err(), "restore won before the confirming click");
                    present(ws, "one", cx);
                    let second = ws.presented_tab("one").unwrap();
                    ws.restore_presented_tab(first, cx);
                    ws.close_presented_tab("one", second, cx);
                    assert!(rx.try_recv().is_err(), "the old assignment's confirmation must not carry over");
                    for _ in 0..4 {
                        ws.close_presented_tab("one", second, cx);
                    }
                    assert!(matches!(rx.try_recv(), Ok(Ordered::Close(_))));
                    assert!(rx.try_recv().is_err(), "the close was already queued");
                    assert_eq!(ws.presented_tab("one"), Some(second));
                    assert!(ws.presented_tab_close_pending(second));
                    fixture
                })
                .unwrap();
            owner.read(cx).unwrap().installed_control().unwrap().close();
            drop(rt);
        },
    );
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CloseFailure {
    StaleConnection,
    AttachTimeout,
    Refused,
    CloseTimeout,
    ReplyLost,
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
                assert!(rx.try_recv().is_err(), "a fresh confirmation is required");
                ws.close_presented_tab("one", token, cx);
                assert_eq!(matches!(rx.try_recv(), Ok(Ordered::Close(_))), !unanswered, "{case:?}");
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
fn main_key_cannot_reach_a_tab_presented_elsewhere() {
    use futures::StreamExt;
    use rex_core::keys::RexKey;

    with_test_workspace(module_path!(), "main_key_cannot_reach_a_tab_presented_elsewhere", |owner, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string("not pasted".into()));
        let (rt, mut peer) = owner
            .update(cx, |ws, window, cx| {
                let (rt, _, peer) = bootstrap_test_terminal_peer(ws);
                show_test_snapshot(
                    ws,
                    json!({"session_id": "fixture", "revision": 1, "active_window_id": "one",
                        "windows": [{"window_id": "one", "focused_block_id": "pane", "layers": [{
                            "kind": "tiled", "layout": {"block_id": "pane"}, "blocks": [
                                {"block_id": "pane", "flavor": "com.superlogical.terminal.shell"}
                            ]
                        }]}]
                    }),
                );
                present(ws, "one", cx);
                window.activate_window();
                ws.send_key_with_prefix(
                    RexKey::named("f5"),
                    &[],
                    Some(PhysicalKey { code: 71, pair_release: true }),
                    cx,
                );
                ws.release_terminal_key_code(71, Modifiers::default());
                ws.queue_pane_clipboard(true, cx);
                ws.replace_text_in_range(None, "not committed", window, cx);
                assert_eq!(ws.chosen_pane(), None);
                (rt, peer)
            })
            .unwrap();
        let received =
            rt.block_on(async { tokio::time::timeout(std::time::Duration::from_millis(250), peer.next()).await });
        assert!(received.is_err(), "main window sent input to a lent pane: {received:?}");
    });
}

#[::core::prelude::v1::test]
fn presenter_keeps_a_delayed_press_repeat_and_release_on_the_original_pane() {
    use futures::{SinkExt, StreamExt};
    use rex_core::keys::RexKey;
    use tokio_tungstenite::tungstenite::Message;

    with_test_workspace(
        module_path!(),
        "presenter_keeps_a_delayed_press_repeat_and_release_on_the_original_pane",
        |owner, cx| {
            let (rt, mut peer, presenter) = owner
                .update(cx, |ws, _, cx| {
                    let (rt, _, peer) = bootstrap_test_terminal_peer(ws);
                    let view = json!({"session_id": "fixture", "revision": 1, "active_window_id": "one",
                        "windows": ([("one", "pane"), ("two", "other")].map(|(tab, block)| json!({
                            "window_id": tab, "focused_block_id": block, "layers": [{
                                "kind": "tiled", "layout": {"block_id": block}, "blocks": [
                                    {"block_id": block, "flavor": "com.superlogical.terminal.shell"}
                                ]
                            }]
                        })))
                    });
                    show_test_snapshot(ws, view);
                    let mut terminal = ghostty_vt::Terminal::new(Default::default()).unwrap();
                    terminal.vt_write(b"\x1b[>11u");
                    ws.terms.insert(
                        "pane".into(),
                        crate::term::Term::new(rex_core::pane::Pane::for_terminal(terminal).unwrap()),
                    );
                    (rt, peer, present(ws, "one", cx))
                })
                .unwrap();
            presenter.update(cx, |_, window, _| window.activate_window()).unwrap();
            let key = |cx: &mut App, action| {
                presenter
                    .update(cx, |this, _, cx| {
                        let target = this.input_target(cx).expect("admitted presenter input target");
                        let position = PhysicalKey { code: 71, pair_release: action == "press" };
                        this.owner
                            .update(cx, |ws, cx| {
                                assert!(ws.reports_key_releases(&target.block));
                                ws.send_surface_key(
                                    &mut this.held,
                                    Some(target),
                                    RexKey { action, ..RexKey::named("f5") },
                                    &[],
                                    Some(position),
                                    cx,
                                );
                            })
                            .unwrap();
                    })
                    .unwrap();
            };
            let read_key = |peer: &mut crate::workspace::tests::TestPeer, action: &str| {
                let message = rt
                    .block_on(async { tokio::time::timeout(std::time::Duration::from_secs(2), peer.next()).await })
                    .unwrap_or_else(|_| panic!("missing {action}"))
                    .unwrap()
                    .unwrap();
                let wire: Value = serde_json::from_str(&message.into_text().unwrap()).unwrap();
                assert_eq!(wire["method"], "client.key");
                assert_eq!(wire["payload"]["block_id"], "pane");
                assert_eq!(wire["payload"]["key"]["action"], action);
                wire
            };
            let reply = |peer: &mut crate::workspace::tests::TestPeer, request: Value| {
                rt.block_on(
                    peer.send(Message::text(
                        json!({"type":"response", "id": request["id"],
                "seq":0, "payload":{"handled":false}})
                        .to_string(),
                    )),
                )
                .unwrap();
            };
            key(cx, "press");
            let press = read_key(&mut peer, "press");
            owner
                .update(cx, |ws, _, _| {
                    let mut view = ws.snapshot().raw().clone();
                    view["active_window_id"] = json!("two");
                    view["revision"] = json!(2);
                    show_test_snapshot(ws, view);
                })
                .unwrap();
            key(cx, "repeat");
            presenter
                .update(cx, |this, window, cx| {
                    terminal_keys::TEST_UP.set(Some((71, Modifiers::default())));
                    this.key_up(&KeyUpEvent { keystroke: Keystroke::parse("f5").unwrap() }, window, cx);
                    terminal_keys::TEST_UP.set(None);
                })
                .unwrap();
            reply(&mut peer, press);
            let repeat = read_key(&mut peer, "repeat");
            reply(&mut peer, repeat);
            let release = read_key(&mut peer, "release");
            reply(&mut peer, release);
            assert!(
                rt.block_on(async { tokio::time::timeout(std::time::Duration::from_millis(100), peer.next()).await })
                    .is_err()
            );
        },
    );
}

fn back_fixture(
    owner: WindowHandle<Workspace>,
    resumed: bool,
    app: &mut App,
) -> (
    [WindowHandle<PresenterWindow>; 2],
    tokio::runtime::Runtime,
    rex_core::control::Control,
    super::super::tests::TestPeer,
) {
    let (windows, rt, listener, peer, ctl) = owner
        .update(app, |ws, window, cx| {
            let (rt, listener, peer) = bootstrap_test_terminal_peer(ws);
            assert!(ws.apply_view(view("fixture", 1, &["one", "two"])));
            let windows = [present(ws, "one", cx), present(ws, "two", cx)];
            ws.observe_test_host_lost(window, cx);
            ws.on_view(view("fixture", 2, &["two"]));
            (windows, rt, listener, peer, ws.installed_control().unwrap().clone())
        })
        .unwrap();
    drop(peer);
    let peer = rt.block_on(reconnect_test_peer(&listener, &ctl, resumed));
    owner
        .update(app, |ws, window, cx| {
            ws.on_event(rex_core::control::Event::Back { connection: ctl.connection(), resumed }, window, cx);
            assert_eq!(ws.accepted_epoch(), ctl.connection());
            if resumed {
                assert!(!ws.apply_view(view("fixture", 1, &["two"])));
            }
        })
        .unwrap();
    (windows, rt, ctl, peer)
}

#[::core::prelude::v1::test]
fn accepted_fresh_client_retires_all_windows() {
    with_test_workspace(module_path!(), "accepted_fresh_client_retires_all_windows", |owner, cx| {
        let (windows, _rt, ctl, _peer) = back_fixture(owner, false, cx);
        assert!(windows.iter().all(|handle| handle.read(cx).is_err()));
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
