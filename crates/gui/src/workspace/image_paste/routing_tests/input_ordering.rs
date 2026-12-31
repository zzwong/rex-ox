use super::*;

#[::core::prelude::v1::test]
fn paste_then_next_pane_then_x_orders_navigation_after_the_paste() {
    with_test_clipboard_workspace(
        module_path!(),
        "paste_then_next_pane_then_x_orders_navigation_after_the_paste",
        |workspace, app| {
            let mut peer = Peer::new();
            let (send, receive) = oneshot::channel();
            app.update(|cx| {
                fake_reader(cx, [Selection::Text(fake_source(receive))]);
                workspace
                    .update(cx, |ws, window, cx| {
                        peer.install(ws);
                        start_ordered(ws, &peer.ctl);
                        ws.command_in(Command::Paste, window, cx);
                        ws.command_in(Command::CyclePane(true), window, cx);
                        ws.send_key(RexKey::named("x"), cx);
                    })
                    .unwrap();
            });
            drive(app, &peer);
            peer.expect_quiet();
            send.send(Ok(b"paste".to_vec())).unwrap();
            drive(app, &peer);
            peer.expect_text(A, "paste");
            let focus = peer.request("session.focus_next_pane");
            peer.reply(&focus, json!({"payload": {"revision": 2}}));
            let key = peer.request("client.key");
            assert_eq!(key["payload"]["key"], RexKey::named("x").to_json());
            assert_eq!(key["payload"]["block_id"].as_str().unwrap_or(B), B);
            peer.reply(&key, json!({"payload": {}}));
            peer.expect_quiet();
        },
    );
}

#[::core::prelude::v1::test]
fn a_relative_paste_owns_only_the_keys_before_the_next_navigation() {
    let name = "a_relative_paste_owns_only_the_keys_before_the_next_navigation";
    with_test_clipboard_workspace(module_path!(), name, |workspace, app| {
        let mut peer = Peer::new();
        let (release, read) = oneshot::channel();
        app.update(|cx| {
            fake_reader(cx, [Selection::Text(fake_source(read))]);
            workspace
                .update(cx, |ws, window, cx| {
                    start_three_panes(ws, &peer);
                    ws.command_in(Command::CyclePane(true), window, cx);
                    ws.command_in(Command::Paste, window, cx);
                    ws.send_key(RexKey::named("end"), cx);
                })
                .unwrap();
        });
        let first = peer.request("session.focus_next_pane");
        peer.reply(&first, json!({"payload":{"revision":2}}));
        app.update(|cx| workspace.update(cx, |ws, _, cx| show_focus(ws, B, 2, cx)).unwrap());
        drive(app, &peer);
        app.update(|cx| {
            workspace
                .update(cx, |ws, window, cx| {
                    ws.send_key(RexKey::named("enter"), cx);
                    ws.command_in(Command::CyclePane(true), window, cx);
                    ws.send_key(RexKey::named("x"), cx);
                })
                .unwrap()
        });
        peer.expect_quiet();
        release.send(Ok(b"only for B".to_vec())).unwrap();
        drive(app, &peer);
        peer.expect_text(B, "only for B");
        for name in ["end", "enter"] {
            let key = peer.request("client.key");
            assert_eq!(key["payload"]["key"], RexKey::named(name).to_json());
            assert_eq!(key["payload"]["block_id"], B);
            peer.reply(&key, json!({"payload": {}}));
        }
        let next = peer.request("session.focus_next_pane");
        peer.reply(&next, json!({"payload":{"revision":3}}));
        let fresh = peer.request("client.key");
        assert_eq!(fresh["payload"]["key"], RexKey::named("x").to_json());
        assert!(fresh["payload"].get("block_id").is_none());
        peer.reply(&fresh, json!({"payload":{}}));
        peer.expect_quiet();
    });
}

#[::core::prelude::v1::test]
fn a_later_x11_paste_cannot_pass_enter() {
    paste_enter_paste("a_later_x11_paste_cannot_pass_enter", false);
}

#[::core::prelude::v1::test]
fn a_later_wayland_paste_cannot_pass_enter_when_the_first_is_dropped() {
    paste_enter_paste("a_later_wayland_paste_cannot_pass_enter_when_the_first_is_dropped", true);
}

fn paste_enter_paste(test: &'static str, drop_first: bool) {
    with_test_clipboard_workspace(module_path!(), test, |workspace, app| {
        let mut peer = Peer::new();
        let (release, read) = oneshot::channel();
        let starts = Rc::new(Cell::new(0));
        app.update(|cx| {
            let first = if drop_first { Selection::Text(fake_source(read)) } else { Selection::Legacy };
            let second = if drop_first {
                Selection::Text(Source::Fake(Box::pin(async { Ok(b"second".to_vec()) })))
            } else {
                Selection::Legacy
            };
            let starts = starts.clone();
            let choices = RefCell::new(VecDeque::from([first, second]));
            cx.set_global(FakeReader(Box::new(move || {
                starts.set(starts.get() + 1);
                choices.borrow_mut().pop_front().unwrap()
            })));
            cx.write_to_clipboard(ClipboardItem::new_string("first".into()));
            workspace
                .update(cx, |ws, window, cx| {
                    peer.install(ws);
                    start_ordered(ws, &peer.ctl);
                    ws.command_in(Command::Paste, window, cx);
                })
                .unwrap();
        });
        drive(app, &peer);
        assert_eq!(starts.get(), 1);
        let first = (!drop_first).then(|| peer.request("block.method"));
        app.update(|cx| {
            cx.write_to_clipboard(ClipboardItem::new_string("second".into()));
            workspace
                .update(cx, |ws, window, cx| {
                    ws.command_in(Command::NextTab, window, cx);
                    ws.send_key(RexKey::named("enter"), cx);
                    ws.command_in(Command::Paste, window, cx);
                })
                .unwrap();
        });
        // Let the peer answer navigation whenever it arrives. The invariant
        // here is that the second paste cannot pass Enter, even on cancellation.
        let early = peer.request_within("session.focus_next_window", QUIET);
        if let Some(focus) = &early {
            peer.reply(focus, json!({"payload": {"revision": 0}}));
        }
        if let Some(first) = first {
            assert_eq!(first["payload"]["args"]["data"], "first");
            peer.reply(&first, json!({"payload": {}}));
        } else {
            release.send(Err(PaneClipboardError::Changed)).unwrap();
        }
        drive(app, &peer);
        if early.is_none() {
            let focus = peer.request("session.focus_next_window");
            peer.reply(&focus, json!({"payload": {"revision": 0}}));
        }
        let enter = peer.request("client.key");
        assert_eq!(enter["payload"]["key"], RexKey::named("enter").to_json());
        drive(app, &peer);
        assert_eq!(starts.get(), 2, "the second gesture binds its selection while Enter is pending");
        peer.expect_quiet();
        peer.reply(&enter, json!({"payload": {}}));
        drive(app, &peer);
        peer.expect_text(A, "second");
        peer.expect_quiet();
    });
}

#[::core::prelude::v1::test]
fn a_remote_text_paste_cannot_pass_enter_held_by_a_pane_paste() {
    with_test_clipboard_workspace(
        module_path!(),
        "a_remote_text_paste_cannot_pass_enter_held_by_a_pane_paste",
        |workspace, app| {
            let mut peer = Peer::new();
            let (send, receive) = oneshot::channel();
            app.update(|cx| {
                fake_reader(cx, [Selection::Text(fake_source(receive)), Selection::Legacy]);
                cx.write_to_clipboard(ClipboardItem::new_string("remote".into()));
                workspace
                    .update(cx, |ws, window, cx| {
                        peer.install(ws);
                        start_ordered(ws, &peer.ctl);
                        ws.command_in(Command::Paste, window, cx);
                        ws.send_key(RexKey::named("enter"), cx);
                        ws.perform(Plan::Command { command: Command::Paste, block: Some(A.into()) }, window, cx)
                            .unwrap();
                    })
                    .unwrap();
            });
            drive(app, &peer);
            peer.expect_quiet();
            send.send(Ok(b"first".to_vec())).unwrap();
            drive(app, &peer);
            peer.expect_text(A, "first");
            let enter = peer.request("client.key");
            assert_eq!(enter["payload"]["key"], RexKey::named("enter").to_json());
            peer.expect_quiet();
            app.update(|cx| cx.write_to_clipboard(ClipboardItem::new_string("replacement".into())));
            peer.reply(&enter, json!({"payload": {}}));
            drive(app, &peer);
            peer.expect_text(A, "remote");
            peer.expect_quiet();
        },
    );
}

#[::core::prelude::v1::test]
fn new_tab_does_not_pin_enter_to_the_panes_pending_paste() {
    with_test_clipboard_workspace(
        module_path!(),
        "new_tab_does_not_pin_enter_to_the_panes_pending_paste",
        |workspace, app| {
            let mut peer = Peer::new();
            let (send, receive) = oneshot::channel();
            app.update(|cx| {
                fake_reader(cx, [Selection::Text(fake_source(receive))]);
                workspace
                    .update(cx, |ws, window, cx| {
                        peer.install(ws);
                        start_ordered(ws, &peer.ctl);
                        ws.command_in(Command::Paste, window, cx);
                        ws.command_in(Command::NewTab, window, cx);
                        ws.send_key(RexKey::named("enter"), cx);
                    })
                    .unwrap();
            });
            drive(app, &peer);
            peer.expect_quiet();
            send.send(Ok(b"old tab".to_vec())).unwrap();
            drive(app, &peer);
            peer.expect_text(A, "old tab");
            let cwd = peer.request("com.superlogical.terminal.process");
            peer.reply(&cwd, json!({"payload": {}}));
            let tab = peer.request("session.new_window");
            peer.expect_quiet();
            peer.reply(&tab, json!({"payload": {"revision": 3}}));
            let key = peer.request("client.key");
            assert_eq!(key["payload"]["key"], RexKey::named("enter").to_json());
            assert!(key["payload"].get("block_id").is_none());
            peer.reply(&key, json!({"payload": {}}));
            peer.expect_quiet();
        },
    );
}

#[::core::prelude::v1::test]
fn an_addressed_key_cannot_overtake_a_key_deferred_by_a_paste() {
    with_test_clipboard_workspace(
        module_path!(),
        "an_addressed_key_cannot_overtake_a_key_deferred_by_a_paste",
        |workspace, app| {
            let mut peer = Peer::new();
            let (send, receive) = oneshot::channel();
            app.update(|cx| {
                fake_reader(cx, [Selection::Text(fake_source(receive))]);
                workspace
                    .update(cx, |ws, window, cx| {
                        peer.install(ws);
                        start_ordered(ws, &peer.ctl);
                        ws.command_in(Command::Paste, window, cx);
                        ws.send_key(RexKey::named("enter"), cx);
                        ws.send_remote_key(RexKey::named("escape"), Some(A), cx);
                    })
                    .unwrap();
            });
            drive(app, &peer);
            peer.expect_quiet();
            send.send(Err(PaneClipboardError::Changed)).unwrap();
            drive(app, &peer);
            for (name, target) in [("enter", Some(A)), ("escape", Some(A))] {
                let key = peer.request("client.key");
                assert_eq!(key["payload"]["key"], RexKey::named(name).to_json());
                assert_eq!(key["payload"]["block_id"].as_str(), target);
                peer.reply(&key, json!({"payload": {}}));
            }
            peer.expect_quiet();
        },
    );
}

#[::core::prelude::v1::test]
fn relative_focus_does_not_reuse_the_only_pane_while_a_new_tab_is_pending() {
    with_test_clipboard_workspace(
        module_path!(),
        "relative_focus_does_not_reuse_the_only_pane_while_a_new_tab_is_pending",
        |workspace, app| {
            let mut peer = Peer::new();
            app.update(|cx| {
                workspace
                    .update(cx, |ws, window, cx| {
                        peer.install(ws);
                        let mut snapshot = ws.snapshot().raw().clone();
                        snapshot["windows"][0]["layers"][0]["blocks"].as_array_mut().unwrap().pop();
                        crate::workspace::tests::show_test_snapshot(ws, snapshot);
                        let (tx, worker) = crate::workspace::ordered_queue::channel();
                        ws.ordered_tx = Some(tx);
                        let attachments =
                            crate::workspace::Attachments::new(peer.ctl.clone(), ws.accepted_epoch(), SESSION.into());
                        drop(ws.rt.spawn(crate::workspace::ordered_queue::run_ordered(
                            worker,
                            peer.ctl.clone(),
                            attachments,
                            ws.msg_tx.clone(),
                            ws.incarnation(),
                        )));
                        ws.command_in(Command::CyclePane(true), window, cx);
                        ws.command_in(Command::NewTab, window, cx);
                    })
                    .unwrap();
            });
            let first_focus = peer.request("session.focus_next_pane");
            peer.reply(&first_focus, json!({"payload": {"revision": 2}}));
            let cwd = peer.request("com.superlogical.terminal.process");
            peer.reply(&cwd, json!({"payload": {}}));
            let tab = peer.request("session.new_window");
            app.update(|cx| {
                workspace
                    .update(cx, |ws, window, cx| {
                        ws.command_in(Command::CyclePane(true), window, cx);
                        ws.send_key(RexKey::named("enter"), cx);
                    })
                    .unwrap();
            });
            peer.expect_quiet();
            peer.reply(&tab, json!({"payload": {"revision": 3}}));
            let next_focus = peer.request("session.focus_next_pane");
            peer.reply(&next_focus, json!({"payload": {"revision": 3}}));
            let key = peer.request("client.key");
            assert_eq!(key["payload"]["key"], RexKey::named("enter").to_json());
            assert!(key["payload"].get("block_id").is_none());
            peer.reply(&key, json!({"payload": {}}));
            peer.expect_quiet();
        },
    );
}

#[::core::prelude::v1::test]
fn relative_focus_does_not_reuse_the_only_pane_while_undo_close_is_queued() {
    use crate::workspace::Ordered;
    with_test_clipboard_workspace(
        module_path!(),
        "relative_focus_does_not_reuse_the_only_pane_while_undo_close_is_queued",
        |workspace, app| {
            let mut peer = Peer::new();
            let (tx, mut worker) = crate::workspace::ordered_queue::channel();
            app.update(|cx| {
                workspace
                    .update(cx, |ws, window, cx| {
                        peer.install(ws);
                        let mut snapshot = ws.snapshot().raw().clone();
                        snapshot["windows"][0]["layers"][0]["blocks"].as_array_mut().unwrap().pop();
                        crate::workspace::tests::show_test_snapshot(ws, snapshot);
                        ws.ordered_tx = Some(tx);
                        ws.command_in(Command::CyclePane(true), window, cx);
                        ws.command_in(Command::UndoClose, window, cx);
                        ws.send_key(RexKey::named("enter"), cx);
                    })
                    .unwrap();
            });
            let focus = peer.request("session.focus_next_pane");
            peer.expect_quiet();
            assert!(matches!(worker.try_recv().unwrap(), Ordered::UndoClose { .. }));
            assert!(matches!(worker.try_recv().unwrap(), Ordered::KeyAfterFocus { .. }));
            peer.reply(&focus, json!({"payload": {"revision": 2}}));
        },
    );
}

#[::core::prelude::v1::test]
fn relative_focus_keeps_the_physical_key_release() {
    use crate::workspace::terminal_keys::TEST_UP;
    use rex_core::input::PhysicalKey;
    with_test_clipboard_workspace(module_path!(), "relative_focus_keeps_the_physical_key_release", |workspace, app| {
        let mut peer = Peer::new();
        app.update(|cx| {
            workspace
                .update(cx, |ws, _, cx| {
                    peer.install(ws);
                    // The old pane doesn't request release reports. The server can move focus
                    // to the other pane before it runs the press, even without a new view.
                    let mut terminal = Terminal::new(Options { cols: 20, rows: 3, max_scrollback: 100 }).unwrap();
                    terminal.vt_write(b"\x1b[>2u");
                    install_test_mirror(ws, B, Pane::for_terminal(terminal).unwrap());
                    ws.submit_focus(FocusRequest::NextPane { wrap: false });
                    ws.send_key_with_prefix(
                        RexKey::named("enter"),
                        &[],
                        Some(PhysicalKey { code: 36, pair_release: true }),
                        cx,
                    );
                })
                .unwrap();
        });
        let focus = peer.request("session.focus_next_pane");
        peer.reply(&focus, json!({"payload": {"revision": 2}}));
        let press = peer.request("client.key");
        assert_eq!(press["payload"]["key"]["action"], "press");
        assert!(press["payload"].get("block_id").is_none());
        app.update(|cx| {
            workspace
                .update(cx, |ws, _, _| {
                    let mut snapshot = ws.snapshot().raw().clone();
                    snapshot["windows"][0]["focused_block_id"] = json!(B);
                    snapshot["revision"] = json!(2);
                    crate::workspace::tests::show_test_snapshot(ws, snapshot);
                    TEST_UP.set(Some((36, Modifiers::default())));
                    ws.release_terminal_key();
                    TEST_UP.set(None);
                })
                .unwrap();
        });
        peer.expect_quiet();
        peer.reply(&press, json!({"payload": {}}));
        let release = peer.request("client.key");
        assert_eq!(release["payload"]["key"]["action"], "release");
        assert!(release["payload"].get("block_id").is_none());
        peer.reply(&release, json!({"payload": {}}));
        peer.expect_quiet();
    });
}

#[::core::prelude::v1::test]
fn a_cancelled_paste_does_not_pin_later_keys_to_the_old_pane() {
    dropped_paste_does_not_pin_keys("a_cancelled_paste_does_not_pin_later_keys_to_the_old_pane", false);
}

#[::core::prelude::v1::test]
fn a_discarded_paste_reservation_does_not_pin_later_keys_to_the_old_pane() {
    dropped_paste_does_not_pin_keys("a_discarded_paste_reservation_does_not_pin_later_keys_to_the_old_pane", true);
}

fn dropped_paste_does_not_pin_keys(test: &'static str, discarded: bool) {
    with_test_clipboard_workspace(module_path!(), test, |workspace, app| {
        let mut peer = Peer::new();
        let (send, receive) = oneshot::channel();
        let (report, mut reports) = mpsc::unbounded_channel();
        app.update(|cx| {
            fake_reader(cx, [Selection::Text(fake_source(receive))]);
            workspace
                .update(cx, |ws, window, cx| {
                    peer.install(ws);
                    if discarded {
                        let input = TerminalInput::new(peer.ctl.clone(), ws.rt.clone(), move |msg| {
                            let _ = report.send(msg);
                        });
                        input.write(SESSION, A, b"earlier input");
                        ws.input = Some(input);
                    }
                    ws.submit_focus(FocusRequest::NextPane { wrap: false });
                    ws.command_in(Command::Paste, window, cx);
                })
                .unwrap();
        });
        let write = discarded.then(|| peer.request("block.method"));
        let focus = peer.request("session.focus_next_pane");
        peer.reply(&focus, json!({"payload": {"revision": 2}}));
        if let Some(write) = write {
            peer.reply(&write, json!({"error": {"code": "not_found", "message": "block not found"}}));
            let report = peer.rt.block_on(async { tokio::time::timeout(WAIT, reports.recv()).await.unwrap().unwrap() });
            assert!(report.contains("terminal input was dropped"));
            send.send(Ok(b"not pasted".to_vec())).unwrap();
        } else {
            send.send(Err(PaneClipboardError::Changed)).unwrap();
        }
        app.run_until_parked();
        app.update(|cx| workspace.update(cx, |ws, _, cx| ws.send_key(RexKey::named("enter"), cx)).unwrap());
        let key = peer.request("client.key");
        assert!(key["payload"].get("block_id").is_none());
        assert_eq!(key["payload"]["key"], RexKey::named("enter").to_json());
        peer.reply(&key, json!({"payload": {}}));
        peer.expect_quiet();
    });
}

#[::core::prelude::v1::test]
fn a_held_release_does_not_let_focus_overtake_a_queued_key() {
    focus_cannot_overtake_key("a_held_release_does_not_let_focus_overtake_a_queued_key", true);
}

#[::core::prelude::v1::test]
fn a_held_release_does_not_let_focus_overtake_a_direct_key() {
    focus_cannot_overtake_key("a_held_release_does_not_let_focus_overtake_a_direct_key", false);
}

fn focus_cannot_overtake_key(test: &'static str, queued: bool) {
    use crate::workspace::{Ordered, terminal_keys::TEST_UP};
    use rex_core::input::PhysicalKey;
    with_test_clipboard_workspace(module_path!(), test, |workspace, app| {
        let mut peer = Peer::new();
        app.update(|cx| {
            workspace
                .update(cx, |ws, _, cx| {
                    peer.install(ws);
                    let (tx, worker) = crate::workspace::ordered_queue::channel();
                    if queued {
                        tx.send(Ordered::Call("fixture.hold".into(), json!({}))).ok().unwrap();
                    }
                    ws.ordered_tx = Some(tx);
                    let _pending = queued.then(|| ws.focus_order.track(ws.accepted_epoch()));
                    let attachments =
                        crate::workspace::Attachments::new(peer.ctl.clone(), ws.accepted_epoch(), SESSION.into());
                    drop(ws.rt.spawn(crate::workspace::ordered_queue::run_ordered(
                        worker,
                        peer.ctl.clone(),
                        attachments,
                        ws.msg_tx.clone(),
                        ws.incarnation(),
                    )));
                    let mut terminal = Terminal::new(Options { cols: 20, rows: 3, max_scrollback: 100 }).unwrap();
                    terminal.vt_write(b"\x1b[>2u");
                    install_test_mirror(ws, B, Pane::for_terminal(terminal).unwrap());
                    ws.submit_focus(FocusRequest::NextPane { wrap: false });
                    ws.send_key_with_prefix(
                        RexKey::named("f5"),
                        &[],
                        Some(PhysicalKey { code: 71, pair_release: true }),
                        cx,
                    );
                    TEST_UP.set(Some((71, Modifiers::default())));
                    ws.release_terminal_key();
                    TEST_UP.set(None);
                    ws.send_key(RexKey::named("enter"), cx);
                    ws.submit_focus(FocusRequest::NextPane { wrap: false });
                })
                .unwrap();
        });
        if queued {
            let held = peer.request("fixture.hold");
            peer.reply(&held, json!({"payload": {}}));
        }
        let focus = peer.request("session.focus_next_pane");
        peer.reply(&focus, json!({"payload": {"revision": 2}}));
        let press = peer.request("client.key");
        assert_eq!(press["payload"]["key"]["action"], "press");
        assert_eq!(press["payload"]["key"]["key"], "f5");
        peer.expect_quiet();
        peer.reply(&press, json!({"payload": {}}));
        let release = peer.request("client.key");
        assert_eq!(release["payload"]["key"]["action"], "release");
        peer.reply(&release, json!({"payload": {}}));
        let enter = peer.request("client.key");
        assert_eq!(enter["payload"]["key"], RexKey::named("enter").to_json());
        peer.reply(&enter, json!({"payload": {}}));
        let next = peer.request("session.focus_next_pane");
        peer.reply(&next, json!({"payload": {"revision": 3}}));
        peer.expect_quiet();
    });
}

#[::core::prelude::v1::test]
fn review_returning_to_the_cached_pane_pins_keys_until_the_focus_request_is_sent() {
    with_test_clipboard_workspace(
        module_path!(),
        "review_returning_to_the_cached_pane_pins_keys_until_the_focus_request_is_sent",
        |workspace, app| {
            let mut peer = Peer::new();
            let (tx, mut worker) = crate::workspace::ordered_queue::channel();
            app.update(|cx| {
                workspace
                    .update(cx, |ws, _, cx| {
                        peer.install(ws);
                        ws.ordered_tx = Some(tx);
                        ws.focus_pane(B, cx);
                        let _pending = ws.focus_order.track(ws.accepted_epoch());
                        ws.focus_pane(A, cx);
                        assert_eq!(ws.focused_block().as_deref(), Some(A));
                        ws.send_key(RexKey::named("enter"), cx);
                    })
                    .unwrap();
            });
            let focus = peer.request("session.focus_block");
            assert_eq!(focus["payload"]["block_id"], B);
            let crate::workspace::Ordered::Focus { call, .. } = worker.try_recv().unwrap() else {
                panic!("expected focus back to A to be queued");
            };
            assert_eq!(call.selection(), Some(&FocusRequest::Block(A.into())));
            let key = peer.request("client.key");
            assert_eq!(key["payload"]["block_id"], A);
            peer.reply(&focus, json!({"payload": {}}));
            peer.reply(&key, json!({"payload": {}}));
            peer.expect_quiet();
        },
    );
}

#[::core::prelude::v1::test]
fn review_remote_keys_ignore_a_queued_local_pane_choice() {
    with_test_clipboard_workspace(
        module_path!(),
        "review_remote_keys_ignore_a_queued_local_pane_choice",
        |workspace, app| {
            let mut peer = Peer::new();
            let (tx, _worker) = crate::workspace::ordered_queue::channel();
            app.update(|cx| {
                workspace
                    .update(cx, |ws, window, cx| {
                        peer.install(ws);
                        ws.ordered_tx = Some(tx);
                        let _pending = ws.focus_order.track(ws.accepted_epoch());
                        ws.focus_pane(B, cx);
                        for block in [None, Some(A)] {
                            ws.check_remote_send_key(block).unwrap();
                            ws.perform(
                                Plan::Command {
                                    command: Command::SendKey(RexKey::named("enter")),
                                    block: block.map(str::to_owned),
                                },
                                window,
                                cx,
                            )
                            .unwrap();
                        }
                    })
                    .unwrap();
            });
            for expected in [None, Some(A)] {
                let key = peer.request("client.key");
                assert_eq!(key["payload"]["block_id"].as_str(), expected);
                peer.reply(&key, json!({"payload": {}}));
            }
            peer.expect_quiet();
        },
    );
}

#[::core::prelude::v1::test]
fn review_printable_key_uses_the_receiving_panes_release_mode() {
    use crate::workspace::{
        TypedBy,
        terminal_keys::{TEST_DOWN, TEST_UP},
    };
    use rex_core::input::PhysicalKey;
    with_test_clipboard_workspace(
        module_path!(),
        "review_printable_key_uses_the_receiving_panes_release_mode",
        |workspace, app| {
            let mut peer = Peer::new();
            let (tx, _worker) = crate::workspace::ordered_queue::channel();
            app.update(|cx| {
                workspace
                    .update(cx, |ws, window, cx| {
                        peer.install(ws);
                        ws.ordered_tx = Some(tx);
                        let _pending = ws.focus_order.track(ws.accepted_epoch());
                        let mut terminal = Terminal::new(Options { cols: 20, rows: 3, max_scrollback: 100 }).unwrap();
                        terminal.vt_write(b"\x1b[>2u");
                        install_test_mirror(ws, B, Pane::for_terminal(terminal).unwrap());
                        assert!(!ws.reports_key_releases(A));
                        assert!(ws.reports_key_releases(B));
                        ws.focus_pane(B, cx);
                        ws.remember_typed_key(
                            TypedBy::new(None, false),
                            &KeyDownEvent {
                                keystroke: Keystroke {
                                    key: "a".into(),
                                    key_char: Some("a".into()),
                                    modifiers: Modifiers::default(),
                                },
                                is_held: false,
                                prefer_character_input: false,
                            },
                            Some(PhysicalKey { code: 38, pair_release: true }),
                            cx,
                        );
                        TEST_DOWN.set(Some(38));
                        ws.replace_text_in_range(None, "a", window, cx);
                        TEST_DOWN.set(None);
                        TEST_UP.set(Some((38, Modifiers::default())));
                        ws.release_terminal_key();
                        TEST_UP.set(None);
                    })
                    .unwrap();
            });
            for action in ["press", "release"] {
                let key = peer.request("client.key");
                assert_eq!(key["payload"]["key"]["action"], action);
                assert_eq!(key["payload"]["block_id"], B);
                peer.reply(&key, json!({"payload": {}}));
            }
            peer.expect_quiet();
        },
    );
}
