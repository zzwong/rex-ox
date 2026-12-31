use super::*;

#[::core::prelude::v1::test]
fn refused_later_text_chunk_discards_queued_input() {
    failed_later_text_chunk_discards_queued_input("refused_later_text_chunk_discards_queued_input", false, B);
}

#[::core::prelude::v1::test]
fn unanswered_later_text_chunk_discards_queued_input() {
    failed_later_text_chunk_discards_queued_input("unanswered_later_text_chunk_discards_queued_input", true, B);
}

#[::core::prelude::v1::test]
fn a_no_op_focus_does_not_release_keys_after_a_failed_paste() {
    failed_later_text_chunk_discards_queued_input("a_no_op_focus_does_not_release_keys_after_a_failed_paste", false, A);
}

fn failed_later_text_chunk_discards_queued_input(test: &'static str, unanswered: bool, focused_after: &str) {
    with_test_clipboard_workspace(module_path!(), test, |workspace, app| {
        use rex_core::input::PhysicalKey;

        let mut peer = Peer::new();
        let (report, mut reports) = mpsc::unbounded_channel();
        let repeat_after_focus = !unanswered && focused_after == B;
        if unanswered {
            peer.ctl = peer.ctl.with_short_reply_deadline();
        }
        let physical = PhysicalKey { code: 41, pair_release: true };
        app.update(|cx| {
            let len = if unanswered { 2_097_152 } else { 1_048_576 };
            cx.write_to_clipboard(ClipboardItem::new_string("x".repeat(len)));
            fake_reader(cx, [Selection::Legacy]);
            workspace
                .update(cx, |ws, window, cx| {
                    peer.install(ws);
                    if focused_after == A {
                        let mut snapshot = ws.snapshot().raw().clone();
                        snapshot["windows"][0]["layers"][0]["blocks"].as_array_mut().unwrap().pop();
                        crate::workspace::tests::show_test_snapshot(ws, snapshot);
                    }
                    ws.input = Some(TerminalInput::new(peer.ctl.clone(), ws.rt.clone(), move |msg| {
                        let _ = report.send(msg);
                    }));
                    start_ordered(ws, &peer.ctl);
                    if repeat_after_focus {
                        let press = RexKey::named("f");
                        let hold = ws
                            .input
                            .as_ref()
                            .unwrap()
                            .physical_key(SESSION, A, press.to_json(), &[], physical, false)
                            .unwrap();
                        ws.hold_terminal_key(physical.code, press, hold);
                    }
                    ws.command_in(Command::Paste, window, cx);
                    ws.send_key(RexKey::named("enter"), cx);
                    ws.send_remote_key(RexKey::named("a"), Some(A), cx);
                    ws.command_in(Command::CyclePane(true), window, cx);
                    ws.send_key(RexKey::named("b"), cx);
                    if repeat_after_focus {
                        ws.send_key_with_prefix(
                            RexKey { action: "repeat", ..RexKey::named("f") },
                            &[],
                            Some(physical),
                            cx,
                        );
                    }
                    ws.send_remote_key(RexKey::named("c"), Some(A), cx);
                })
                .unwrap();
        });
        if repeat_after_focus {
            let press = peer.request("client.key");
            assert_eq!(press["payload"]["key"], RexKey::named("f").to_json());
            peer.reply(&press, json!({"payload": {}}));
        }
        drive(app, &peer);
        let first = peer.request("block.method");
        assert_eq!(first["payload"]["block_id"], A);
        peer.reply(&first, json!({"payload": {}}));
        let second = peer.request("block.method");
        assert_eq!(second["payload"]["block_id"], A);
        peer.expect_quiet();
        if !unanswered {
            peer.reply(&second, json!({"error": {"code": "fixture_refusal", "message": "fixture"}}));
        }
        let msg = peer.rt.block_on(async { tokio::time::timeout(WAIT, reports.recv()).await.unwrap().unwrap() });
        assert!(msg.contains("terminal input was dropped"), "{msg}");
        assert_eq!(msg.contains("the last of it may still arrive"), unanswered, "{msg}");
        let focus = peer.request("session.focus_next_pane");
        peer.reply(&focus, json!({"payload": {"revision": 2}}));
        let view = peer.request("session.view");
        app.update(|cx| {
            workspace.update(cx, |ws, _, _| assert!(ws.focus_order.pending(ws.accepted_epoch()))).unwrap();
        });
        peer.reply_with_focus(&view, focused_after);
        if focused_after == B {
            let key = peer.request("client.key");
            assert_eq!(key["payload"]["key"], RexKey::named("b").to_json());
            peer.reply(&key, json!({"payload": {}}));
        }
        if repeat_after_focus {
            let repeat = peer.request("client.key");
            assert_eq!(repeat["payload"]["key"]["action"], "repeat");
            assert!(repeat["payload"].get("block_id").is_none());
            peer.reply(&repeat, json!({"payload": {}}));
        }
        peer.expect_quiet();
        app.update(|cx| workspace.update(cx, |ws, _, cx| ws.send_key(RexKey::named("z"), cx)).unwrap());
        let fresh = peer.request("client.key");
        assert_eq!(fresh["payload"]["key"], RexKey::named("z").to_json());
        peer.reply(&fresh, json!({"payload": {}}));
        peer.expect_quiet();
    });
}

#[::core::prelude::v1::test]
fn failed_text_write_discards_later_text_in_a_but_leaves_other_pane_input_and_images() {
    with_test_clipboard_workspace(
        module_path!(),
        "failed_text_write_discards_later_text_in_a_but_leaves_other_pane_input_and_images",
        |workspace, app| {
            let mut peer = Peer::new();
            app.update(|cx| {
                cx.write_to_clipboard(ClipboardItem::new_string("x".repeat(1_048_576)));
                fake_reader(
                    cx,
                    [
                        Selection::Legacy,
                        Selection::Text(Source::Fake(Box::pin(async { Ok(b"queued text in A".to_vec()) }))),
                        Selection::Image(ImageFormat::Png, Source::Fake(Box::pin(async { Ok(PNG.to_vec()) }))),
                    ],
                );
                workspace
                    .update(cx, |ws, window, cx| {
                        peer.install(ws);
                        ws.input = Some(TerminalInput::new(peer.ctl.clone(), ws.rt.clone(), |_| {}));
                        start_mouse_ordered(ws, &peer.ctl);
                        let destination = ws.receipt_destination(workspace.window_id(), cx.entity_id());
                        ws.start_receipt(destination, cx).unwrap();
                        ws.command_in(Command::Paste, window, cx);
                    })
                    .unwrap();
            });
            drive(app, &peer);
            let first = peer.request("block.method");
            peer.reply(&first, json!({"payload": {}}));
            let second = peer.request("block.method");
            app.update(|cx| {
                workspace
                    .update(cx, |ws, window, cx| {
                        ws.write(A, b"\x1b[<0;1;1M");
                        ws.write(B, b"\x1b[<0;1;1M");
                        ws.send_key(RexKey::named("enter"), cx);
                        ws.command_on(A, Command::Paste, window, cx);
                        show_focus(ws, B, 2, cx);
                        ws.send_key(RexKey::named("b"), cx);
                        ws.command_on(A, Command::Paste, window, cx);
                        ws.write(A, b"\x1b[<0;1;1m");
                    })
                    .unwrap();
            });
            peer.expect_quiet();
            peer.reply(&second, json!({"error": {"code": "fixture_refusal", "message": "fixture"}}));
            let report = peer.request("block.method");
            assert_eq!(report["payload"]["block_id"], B);
            assert_eq!(report["payload"]["args"]["data"], "\x1b[<0;1;1M");
            app.update(|cx| {
                workspace
                    .update(cx, |ws, _, _| assert!(ws.focus_order.pane_input_pending(ws.accepted_epoch())))
                    .unwrap();
            });
            peer.reply(&report, json!({"payload": {}}));
            drive(app, &peer);
            let view = peer.request("session.view");
            peer.reply_with_focus(&view, B);
            let b = peer.request("client.key");
            assert_eq!(b["payload"]["key"], RexKey::named("b").to_json());
            peer.reply(&b, json!({"payload": {}}));
            drive(app, &peer);
            let upload = peer.upload_begin(A);
            peer.reply(&upload, json!({"error": {"code": "fixture_refusal", "message": "fixture"}}));
            peer.expect_quiet();
            app.update(|cx| {
                let receipt = workspace.read(cx).unwrap().copy_receipt().unwrap();
                assert_eq!(receipt.lines().count(), 4);
                assert_eq!(receipt.lines().last().unwrap().split_once(' ').unwrap().1, "waiting input discarded C1");
            });
        },
    );
}

#[::core::prelude::v1::test]
fn failed_paste_drops_enter_for_the_pane_that_received_the_text_not_the_old_view() {
    with_test_clipboard_workspace(
        module_path!(),
        "failed_paste_drops_enter_for_the_pane_that_received_the_text_not_the_old_view",
        |workspace, app| {
            let mut peer = Peer::new();
            app.update(|cx| {
                cx.write_to_clipboard(ClipboardItem::new_string("x".repeat(1_048_576)));
                fake_reader(cx, [Selection::Legacy]);
                workspace
                    .update(cx, |ws, window, cx| {
                        peer.install(ws);
                        ws.input = Some(TerminalInput::new(peer.ctl.clone(), ws.rt.clone(), |_| {}));
                        start_ordered(ws, &peer.ctl);
                        ws.command_in(Command::CyclePane(true), window, cx);
                        ws.command_in(Command::Paste, window, cx);
                        ws.send_key(RexKey::named("enter"), cx);
                        ws.call_ordered("fixture.after-paste", json!({}));
                    })
                    .unwrap();
            });
            let focus = peer.request("session.focus_next_pane");
            app.update(|cx| workspace.update(cx, |ws, _, cx| show_focus(ws, B, 2, cx)).unwrap());
            peer.reply(&focus, json!({"payload": {"revision": 2}}));
            drive(app, &peer);
            let first = peer.request("block.method");
            assert_eq!(first["payload"]["block_id"], B);
            peer.reply(&first, json!({"payload": {}}));
            let second = peer.request("block.method");
            assert_eq!(second["payload"]["block_id"], B);
            peer.reply(&second, json!({"error": {"code": "fixture_refusal", "message": "fixture"}}));
            // Even if a peer has moved focus to C, no recovery lookup may release Enter.
            let barrier = peer.request("fixture.after-paste");
            peer.reply(&barrier, json!({"payload": {}}));
            peer.expect_quiet();
        },
    );
}

#[::core::prelude::v1::test]
fn a_recovered_focus_cannot_release_enter_when_the_paste_is_cancelled() {
    let test = "a_recovered_focus_cannot_release_enter_when_the_paste_is_cancelled";
    with_test_clipboard_workspace(module_path!(), test, |workspace, app| {
        let mut peer = Peer::new();
        let (cancel, read) = oneshot::channel();
        let mut view = app.update(|cx| {
            fake_reader(cx, [Selection::Text(fake_source(read))]);
            workspace
                .update(cx, |ws, window, cx| {
                    start_three_panes(ws, &peer);
                    let focus = ws.expect_pane_focus(Some(B.into()), None);
                    focus.finish_revision(Err(&control::Unanswered { waited: WAIT }.into()));
                    show_focus(ws, A, 3, cx);
                    ws.command_in(Command::Paste, window, cx);
                    ws.send_key(RexKey::named("enter"), cx);
                    ws.call_ordered("fixture.after-paste", json!({}));
                    ws.snapshot().raw().clone()
                })
                .unwrap()
        });
        let refresh = peer.request("session.view");
        view["revision"] = json!(4);
        view["windows"][0]["focused_block_id"] = json!(B);
        peer.reply(&refresh, json!({"payload": view}));
        drive(app, &peer);
        peer.expect_quiet();
        cancel.send(Err(PaneClipboardError::Changed)).unwrap();
        drive(app, &peer);
        let barrier = peer.request("fixture.after-paste");
        peer.reply(&barrier, json!({"payload":{}}));
        peer.expect_quiet();
    });
}

#[::core::prelude::v1::test]
fn the_first_recovery_read_cannot_release_enter_for_a_second_paste() {
    let test = "the_first_recovery_read_cannot_release_enter_for_a_second_paste";
    with_test_clipboard_workspace(module_path!(), test, |workspace, app| {
        let mut peer = Peer::new();
        let mut view = app.update(|cx| {
            fake_reader(cx, ["first", "second", "fresh"].map(|text| Selection::CapturedText(Ok(text.into()))));
            workspace
                .update(cx, |ws, window, cx| {
                    start_three_panes(ws, &peer);
                    let focus = ws.expect_pane_focus(Some(B.into()), None);
                    focus.finish_revision(Err(&control::Unanswered { waited: WAIT }.into()));
                    show_focus(ws, A, 3, cx);
                    ws.command_in(Command::Paste, window, cx);
                    ws.command_in(Command::Paste, window, cx);
                    ws.snapshot().raw().clone()
                })
                .unwrap()
        });
        let first = peer.request("session.view");
        view["revision"] = json!(4);
        peer.reply(&first, json!({"payload": view}));
        drive(app, &peer);
        peer.expect_text(A, "first");
        let second = peer.request("session.view");
        app.update(|cx| {
            workspace
                .update(cx, |ws, _, cx| {
                    ws.send_key(RexKey::named("enter"), cx);
                    ws.call_ordered("fixture.after-paste", json!({}));
                })
                .unwrap();
        });
        peer.reply(&second, json!({"error": {"code": "fixture_refusal", "message": "fixture"}}));
        drive(app, &peer);
        let barrier = peer.request("fixture.after-paste");
        peer.reply(&barrier, json!({"payload": {}}));
        app.update(|cx| {
            workspace.update(cx, |ws, window, cx| ws.command_in(Command::Paste, window, cx)).unwrap();
        });
        let fresh = peer.request("session.view");
        view["revision"] = json!(5);
        view["windows"][0]["focused_block_id"] = json!(B);
        peer.reply(&fresh, json!({"payload": view}));
        drive(app, &peer);
        peer.expect_text(B, "fresh");
        peer.expect_quiet();
    });
}

#[::core::prelude::v1::test]
fn a_rejected_focus_check_leaves_the_next_paste_to_recover() {
    let test = "a_rejected_focus_check_leaves_the_next_paste_to_recover";
    with_test_clipboard_workspace(module_path!(), test, |workspace, app| {
        let mut peer = Peer::new();
        let mut view = app.update(|cx| {
            cx.write_to_clipboard(ClipboardItem::new_string("waiting".into()));
            workspace
                .update(cx, |ws, _, cx| {
                    start_three_panes(ws, &peer);
                    let focus = ws.expect_pane_focus(Some(B.into()), None);
                    focus.finish_revision(Err(&control::Unanswered { waited: WAIT }.into()));
                    show_focus(ws, C, 3, cx);
                    ws.snapshot().raw().clone()
                })
                .unwrap()
        });
        view["revision"] = json!(2);
        view["windows"][0]["focused_block_id"] = json!(B);
        let mut wrong_session = view.clone();
        wrong_session["session_id"] = json!("other-session");
        wrong_session["revision"] = json!(4);
        for reply in [
            json!({"payload": view}),
            json!({"payload": wrong_session}),
            json!({"payload": {"revision": 4}}),
            json!({"error": {"code": "fixture_refusal", "message": "fixture"}}),
        ] {
            app.update(|cx| {
                workspace
                    .update(cx, |ws, window, cx| {
                        ws.command_in(Command::Paste, window, cx);
                        ws.send_key(RexKey::named("enter"), cx);
                        ws.call_ordered("fixture.after-paste", json!({}));
                    })
                    .unwrap();
            });
            let read = peer.request("session.view");
            peer.reply(&read, reply);
            drive(app, &peer);
            let barrier = peer.request("fixture.after-paste");
            peer.reply(&barrier, json!({"payload": {}}));
            app.update(|cx| assert_eq!(workspace.read(cx).unwrap().view_floor(), 3));
        }
        app.update(|cx| {
            cx.write_to_clipboard(ClipboardItem::new_string("fresh".into()));
            workspace
                .update(cx, |ws, window, cx| {
                    ws.command_in(Command::Paste, window, cx);
                    ws.send_key(RexKey::named("enter"), cx);
                })
                .unwrap();
        });
        let read = peer.request("session.view");
        view["revision"] = json!(4);
        peer.reply(&read, json!({"payload": {"view": view}}));
        drive(app, &peer);
        peer.expect_text(B, "fresh");
        let enter = peer.request("client.key");
        assert_eq!(enter["payload"]["key"], RexKey::named("enter").to_json());
        assert_eq!(enter["payload"]["block_id"], B);
        peer.reply(&enter, json!({"payload": {}}));
        peer.expect_quiet();
    });
}

#[::core::prelude::v1::test]
fn a_fresh_paste_after_unanswered_focus_checks_the_current_view() {
    with_test_clipboard_workspace(
        module_path!(),
        "a_fresh_paste_after_unanswered_focus_checks_the_current_view",
        |workspace, app| {
            let mut peer = Peer::new();
            app.update(|cx| {
                cx.write_to_clipboard(ClipboardItem::new_string("fresh".into()));
                fake_reader(cx, [Selection::Legacy, Selection::Legacy]);
                workspace
                    .update(cx, |ws, window, cx| {
                        peer.install(ws);
                        start_ordered(ws, &peer.ctl);
                        let focus = ws.expect_pane_focus(None, None);
                        ws.command_in(Command::Paste, window, cx);
                        show_focus(ws, B, 2, cx);
                        focus.finish_revision(Err(&control::Unanswered { waited: WAIT }.into()));
                    })
                    .unwrap();
            });
            drive(app, &peer);
            peer.expect_quiet();
            app.update(|cx| {
                workspace
                    .update(cx, |ws, window, cx| {
                        assert_eq!(ws.toast.as_ref().unwrap().text.as_ref(), super::UNCONFIRMED_FOCUS);
                        ws.command_in(Command::Paste, window, cx);
                    })
                    .unwrap()
            });
            let read = peer.request("session.view");
            let mut view = app.update(|cx| workspace.read(cx).unwrap().snapshot().raw().clone());
            view["revision"] = json!(3);
            view["windows"][0]["focused_block_id"] = json!(A);
            peer.reply(&read, json!({"payload": view}));
            drive(app, &peer);
            peer.expect_text(A, "fresh");
            peer.expect_quiet();
        },
    );
}

#[::core::prelude::v1::test]
fn a_same_socket_session_switch_cancels_the_queued_paste_and_rejects_a_late_view() {
    const NEXT: &str = "next-session";
    with_test_clipboard_workspace(
        module_path!(),
        "a_same_socket_session_switch_cancels_the_queued_paste_and_rejects_a_late_view",
        |workspace, app| {
            let mut peer = Peer::new();
            app.update(|cx| {
                cx.write_to_clipboard(mixed_clipboard("must not fall back"));
                workspace
                    .update(cx, |ws, window, cx| {
                        ws.open_palette(crate::palette::Mode::Commands, window, cx);
                        peer.install(ws);
                        start_ordered(ws, &peer.ctl);
                        accept_palette_paste(ws, window, cx);
                        let connection = ws.accepted_epoch();
                        let control_id = ws.incarnation();
                        let mut old_view = ws.snapshot().raw().clone();
                        old_view["revision"] = json!(2);
                        let (shown, mut applied) = tokio::sync::oneshot::channel();
                        ws.switches.attempt = Some(1);
                        ws.on_msg(
                            Msg::Switched {
                                control_id: ws.incarnation(),
                                attach_outcome: None,
                                connection,
                                seq: 1,
                                session_id: NEXT.into(),
                                view: json!({"revision": 1}),
                                exact: None,
                                shown,
                            },
                            cx,
                        );
                        assert!(matches!(applied.try_recv(), Ok(SwitchHandoff::Shown(_))));
                        ws.on_msg(
                            Msg::View { control_id, connection, session: SESSION.into(), view: old_view.clone() },
                            cx,
                        );
                        assert!(
                            ws.pane_paste_target(None).is_none(),
                            "the old session's unnamed view must not be accepted"
                        );
                        let mut new_view = old_view;
                        new_view["revision"] = json!(3);
                        // Reuse the IDs so validating only the block or socket would redirect the paste.
                        for id in [A, B] {
                            ws.terminals.install_test_follower(id);
                        }
                        ws.theme_delivery.suspend();
                        ws.on_msg(Msg::View { control_id, connection, session: NEXT.into(), view: new_view }, cx);
                    })
                    .unwrap();
            });
            drive(app, &peer);
            peer.expect_quiet();
            app.update(|cx| workspace.update(cx, |ws, window, cx| ws.command_in(Command::Paste, window, cx)).unwrap());
            drive(app, &peer);
            let upload = peer.upload_begin_for(NEXT, A);
            peer.reply(&upload, json!({"error": {"code": "fixture_refusal", "message": "fixture"}}));
            peer.expect_quiet();
        },
    );
}

#[::core::prelude::v1::test]
fn an_early_view_is_enough_even_if_the_recovery_read_fails() {
    with_test_workspace_using(
        module_path!(),
        "an_early_view_is_enough_even_if_the_recovery_read_fails",
        true,
        |workspace, cx| {
            let mut peer = Peer::new();
            cx.write_to_clipboard(mixed_clipboard("must not fall back"));
            workspace
                .update(cx, |ws, window, cx| {
                    peer.install_with_direct_evidence(ws, peer.ctl.connection() - 1);
                    let connection = ws.accepted_epoch();
                    ws.theme_delivery.suspend();
                    let mut view = ws.snapshot().raw().clone();
                    view["windows"][0]["focused_block_id"] = json!(B);
                    view["revision"] = json!(2);
                    for id in [A, B] {
                        ws.terminals.install_test_follower(id);
                    }
                    ws.on_msg(
                        Msg::View { control_id: ws.incarnation(), connection, session: SESSION.into(), view },
                        cx,
                    );
                    assert_eq!(ws.focused_block().as_deref(), Some(B));
                    ws.on_msg(
                        Msg::RecoveredView {
                            control_id: ws.incarnation(),
                            attach_outcome: None,
                            connection,
                            session: SESSION.into(),
                            lease: ShownLease::Confirmed,
                            restoring: false,
                            view: Err("fixture: view unavailable".into()),
                        },
                        cx,
                    );
                    // Notification navigation uses the recovery generation, not the view's arrival order.
                    assert_eq!(ws.last_direct_epoch(), connection);
                    ws.command_in(Command::Paste, window, cx);
                })
                .unwrap();
            let upload = peer.upload_begin(B);
            peer.reply(&upload, json!({"error": {"code": "fixture_refusal", "message": "fixture"}}));
            peer.expect_quiet();
        },
    );
}

fn failure_toast(name: &str, failure: fn(&mut Peer, &Value), expected: &'static str) {
    with_test_workspace_then(module_path!(), name, true, move |_, cx| {
        let mut peer = Peer::new();
        let endpoint = format!("http://{}", peer.listener.local_addr().unwrap());
        let workspace = open_test_workspace_at(peer.rt.handle(), &endpoint, cx);
        workspace.update(cx, |_, window, _| window.activate_window()).unwrap();
        cx.write_to_clipboard(mixed_clipboard("must not fall back"));
        workspace
            .update(cx, |ws, window, cx| {
                peer.install(ws);
                ws.command_in(Command::Paste, window, cx);
            })
            .unwrap();
        let upload = peer.upload_begin(A);
        failure(&mut peer, &upload);
        move |cx: &mut gpui_kit::App| {
            workspace
                .update(cx, |ws, _, _| {
                    let toast = ws.toast.as_ref().expect("failed image paste should show a toast");
                    assert!(toast.danger);
                    assert_eq!(toast.text.as_ref(), expected);
                    assert!(ws.image_paste.start().is_ok());
                })
                .unwrap();
            drop(peer);
        }
    });
}

#[::core::prelude::v1::test]
fn a_size_refusal_shows_the_server_limit_without_retrying() {
    failure_toast(
        "a_size_refusal_shows_the_server_limit_without_retrying",
        |peer, upload| {
            peer.reply(upload, json!({"error": {"code": "too_large", "message": "fixture refusal"}}));
            peer.expect_quiet();
        },
        super::SERVER_SIZE,
    );
}

#[::core::prelude::v1::test]
fn an_unsupported_terminal_shows_its_toast_without_retrying() {
    failure_toast(
        "an_unsupported_terminal_shows_its_toast_without_retrying",
        |peer, upload| {
            peer.reply(upload, json!({"error": {"code": "method_not_found", "message": "fixture refusal"}}));
            peer.expect_quiet();
        },
        super::UNSUPPORTED,
    );
}

#[::core::prelude::v1::test]
fn a_refusal_does_not_expose_the_server_message_or_paste_fallback_text() {
    failure_toast(
        "a_refusal_does_not_expose_the_server_message_or_paste_fallback_text",
        |peer, upload| {
            peer.reply(upload, json!({"error": {"code": "forbidden", "message": "fixture-only details"}}));
            peer.expect_quiet();
        },
        "Couldn't paste image: Rex refused the upload.",
    );
}

#[::core::prelude::v1::test]
fn a_missing_block_needs_a_live_terminal_without_retrying() {
    failure_toast(
        "a_missing_block_needs_a_live_terminal_without_retrying",
        |peer, upload| {
            peer.reply(upload, json!({"error": {"code": "block_not_found", "message": "fixture"}}));
            peer.expect_quiet();
        },
        super::NEEDS_TERMINAL,
    );
}

#[::core::prelude::v1::test]
fn a_missing_session_needs_a_live_terminal_without_retrying() {
    failure_toast(
        "a_missing_session_needs_a_live_terminal_without_retrying",
        |peer, upload| {
            peer.reply(upload, json!({"error": {"code": "session_not_found", "message": "fixture"}}));
            peer.expect_quiet();
        },
        super::NEEDS_TERMINAL,
    );
}

#[::core::prelude::v1::test]
fn a_disconnect_before_the_ticket_shows_a_disconnection_toast() {
    failure_toast(
        "a_disconnect_before_the_ticket_shows_a_disconnection_toast",
        |peer, _upload| peer.disconnect(),
        super::DISCONNECTED,
    );
}

#[::core::prelude::v1::test]
fn a_lost_final_confirmation_does_not_retry_or_suggest_retrying() {
    failure_toast(
        "a_lost_final_confirmation_does_not_retry_or_suggest_retrying",
        |peer, upload| {
            peer.end_without_confirming(upload);
            peer.expect_quiet();
        },
        super::UNCONFIRMED,
    );
}
