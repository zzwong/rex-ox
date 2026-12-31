use super::*;

#[::core::prelude::v1::test]
fn mouse_reports_follow_paste_awaiting_focus_without_retargeting_it() {
    with_test_clipboard_workspace(
        module_path!(),
        "mouse_reports_follow_paste_awaiting_focus_without_retargeting_it",
        |workspace, app| {
            let mut peer = Peer::new();
            app.update(|cx| {
                cx.write_to_clipboard(ClipboardItem::new_string("paste".into()));
                fake_reader(cx, [Selection::Legacy]);
                workspace
                    .update(cx, |ws, window, cx| {
                        peer.install(ws);
                        start_mouse_ordered(ws, &peer.ctl);
                        ws.command_in(Command::CyclePane(true), window, cx);
                        ws.command_in(Command::Paste, window, cx);
                    })
                    .unwrap();
            });
            let focus = peer.request("session.focus_next_pane");
            app.update(|cx| {
                workspace
                    .update(cx, |ws, _, cx| {
                        ws.submit_focus(FocusRequest::Block(A.into()));
                        // The mouse gesture is addressed to B regardless of the later focus choice.
                        ws.write(B, b"\x1b[<0;1;1M");
                        ws.write(B, b"\x1b[<0;1;1m");
                        ws.send_key(RexKey::named("enter"), cx);
                    })
                    .unwrap();
            });
            let early = peer.request_within("block.method", QUIET);
            assert!(early.is_none(), "mouse report overtook paste awaiting focus: {early:?}");

            peer.reply(&focus, json!({"payload": {"revision": 2}}));
            app.update(|cx| workspace.update(cx, |ws, _, cx| show_focus(ws, B, 2, cx)).unwrap());
            drive(app, &peer);
            peer.expect_text(B, "paste");

            let click_focus = peer.request("session.focus_block");
            peer.reply(&click_focus, json!({"payload": {"revision": 3}}));
            app.update(|cx| workspace.update(cx, |ws, _, cx| show_focus(ws, A, 3, cx)).unwrap());
            let reports = peer.request("block.method");
            assert_eq!(reports["payload"]["block_id"], B);
            assert_eq!(reports["payload"]["args"]["data"], "\x1b[<0;1;1M\x1b[<0;1;1m");
            peer.expect_quiet();
            peer.reply(&reports, json!({"payload": {}}));
            let key = peer.request("client.key");
            assert_eq!(key["payload"]["key"], RexKey::named("enter").to_json());
            peer.reply(&key, json!({"payload": {}}));
            peer.expect_quiet();
        },
    );
}

#[::core::prelude::v1::test]
fn typed_press_and_release_wait_for_paste_awaiting_focus() {
    typed_mouse_waits_for_paste("typed_press_and_release_wait_for_paste_awaiting_focus", true);
}

#[::core::prelude::v1::test]
fn typed_release_of_an_acknowledged_press_waits_for_paste_awaiting_focus() {
    typed_mouse_waits_for_paste("typed_release_of_an_acknowledged_press_waits_for_paste_awaiting_focus", false);
}

fn typed_mouse_waits_for_paste(test: &'static str, press_while_pasting: bool) {
    const PRESS: &str = "\x1b[<0;1;1M";
    const RELEASE: &str = "\x1b[<0;1;1m";
    with_test_clipboard_workspace(module_path!(), test, |workspace, app| {
        let mut peer = Peer::new();
        let press = app.update(|cx| {
            cx.write_to_clipboard(ClipboardItem::new_string("paste".into()));
            fake_reader(cx, [Selection::Legacy]);
            workspace
                .update(cx, |ws, _, _| {
                    peer.install(ws);
                    start_mouse_ordered(ws, &peer.ctl);
                    (!press_while_pasting)
                        .then(|| ws.press_terminal_mouse(B, PRESS.as_bytes().to_vec(), false).unwrap())
                })
                .unwrap()
        });
        if !press_while_pasting {
            peer.expect_text(B, PRESS);
        }
        app.update(|cx| {
            workspace
                .update(cx, |ws, window, cx| {
                    ws.command_in(Command::CyclePane(true), window, cx);
                    ws.command_in(Command::Paste, window, cx);
                })
                .unwrap();
        });
        let focus = peer.request("session.focus_next_pane");
        app.update(|cx| {
            workspace
                .update(cx, |ws, _, _| {
                    let press =
                        press.unwrap_or_else(|| ws.press_terminal_mouse(B, PRESS.as_bytes().to_vec(), false).unwrap());
                    ws.release_terminal_mouse(B, press, RELEASE.as_bytes().to_vec());
                })
                .unwrap();
        });
        let early = peer.request_within("block.method", QUIET);
        assert!(early.is_none(), "typed mouse report overtook paste awaiting focus: {early:?}");

        peer.reply(&focus, json!({"payload": {"revision": 2}}));
        app.update(|cx| workspace.update(cx, |ws, _, cx| show_focus(ws, B, 2, cx)).unwrap());
        drive(app, &peer);
        peer.expect_text(B, "paste");

        if press_while_pasting {
            let press = peer.request("block.method");
            assert_eq!(press["payload"]["block_id"], B);
            assert_eq!(press["payload"]["args"]["data"], PRESS);
            peer.expect_quiet();
            peer.reply(&press, json!({"payload": {}}));
        }
        peer.expect_text(B, RELEASE);
        peer.expect_quiet();
    });
}

#[::core::prelude::v1::test]
fn settled_paste_never_retargets_after_the_pane_closes() {
    with_test_clipboard_workspace(
        module_path!(),
        "settled_paste_never_retargets_after_the_pane_closes",
        |workspace, app| {
            let mut peer = Peer::new();
            app.update(|cx| {
                cx.write_to_clipboard(ClipboardItem::new_string("only for A".into()));
                fake_reader(cx, [Selection::Legacy]);
                workspace
                    .update(cx, |ws, window, cx| {
                        peer.install(ws);
                        start_mouse_ordered(ws, &peer.ctl);
                        assert_eq!(ws.focused_block().as_deref(), Some(A));
                        ws.call_ordered("fixture.hold", json!({}));
                        ws.command_in(Command::Paste, window, cx);
                    })
                    .unwrap();
            });
            let hold = peer.request("fixture.hold");
            app.update(|cx| {
                workspace
                    .update(cx, |ws, _, cx| {
                        let mut snapshot = ws.snapshot().raw().clone();
                        snapshot["windows"][0]["layers"][0]["blocks"].as_array_mut().unwrap().remove(0);
                        crate::workspace::tests::show_test_snapshot(ws, snapshot);
                        show_focus(ws, B, 2, cx);
                        ws.write(B, b"\x1b[<0;1;1M");
                    })
                    .unwrap()
            });
            peer.reply(&hold, json!({"payload": {}}));
            drive(app, &peer);
            peer.expect_text(B, "\x1b[<0;1;1M");
            peer.expect_quiet();
        },
    );
}

#[::core::prelude::v1::test]
fn queued_press_blocks_its_release_when_the_paste_finishes_during_enqueue() {
    with_test_clipboard_workspace(
        module_path!(),
        "queued_press_blocks_its_release_when_the_paste_finishes_during_enqueue",
        |workspace, app| {
            let mut peer = Peer::new();
            app.update(|cx| {
                workspace
                    .update(cx, |ws, _, _| {
                        peer.install(ws);
                        start_mouse_ordered(ws, &peer.ctl);
                        ws.call_ordered("fixture.hold", json!({}));
                    })
                    .unwrap()
            });
            let hold = peer.request("fixture.hold");
            app.update(|cx| {
                workspace
                    .update(cx, |ws, _, _| {
                        let finishing_paste = ws.focus_order.track_pane_input(ws.accepted_epoch());
                        ws.ordered_tx.as_ref().unwrap().before_pane_write(move || drop(finishing_paste));
                        ws.write(A, b"\x1b[<0;1;1M");
                        ws.write(A, b"\x1b[<0;1;1m");
                    })
                    .unwrap()
            });
            peer.expect_quiet();
            peer.reply(&hold, json!({"payload": {}}));
            peer.expect_text(A, "\x1b[<0;1;1M\x1b[<0;1;1m");
            peer.expect_quiet();
        },
    );
}

#[::core::prelude::v1::test]
fn an_unannounced_peer_focus_change_cannot_retarget_keys_behind_a_paste() {
    let name = "an_unannounced_peer_focus_change_cannot_retarget_keys_behind_a_paste";
    with_test_clipboard_workspace(module_path!(), name, |workspace, app| {
        let mut peer = Peer::new();
        app.update(|cx| {
            fake_reader(cx, [Selection::CapturedText(Ok("paste".into()))]);
            workspace
                .update(cx, |ws, window, cx| {
                    peer.install(ws);
                    start_mouse_ordered(ws, &peer.ctl);
                    ws.command_in(Command::Paste, window, cx);
                })
                .unwrap();
        });
        drive(app, &peer);
        let paste = peer.request("block.method");
        assert_eq!(paste["payload"]["block_id"], A);
        app.update(|cx| {
            workspace
                .update(cx, |ws, _, cx| {
                    ws.send_key(RexKey::named("end"), cx);
                    ws.send_key(RexKey::named("enter"), cx);
                })
                .unwrap()
        });
        peer.expect_quiet();
        peer.reply(&paste, json!({"payload":{}}));
        for name in ["end", "enter"] {
            let key = peer.request("client.key");
            assert_eq!(key["payload"]["key"], RexKey::named(name).to_json());
            assert_eq!(key["payload"]["block_id"].as_str().unwrap_or(B), A);
            peer.reply(&key, json!({"payload":{}}));
        }
        peer.expect_quiet();
    });
}

#[::core::prelude::v1::test]
fn click_queued_behind_paste_and_enter_waits_for_enters_reply() {
    click_waits_for_enters_reply("click_queued_behind_paste_and_enter_waits_for_enters_reply", true);
}

#[::core::prelude::v1::test]
fn click_after_enter_is_submitted_still_waits_for_enters_reply() {
    click_waits_for_enters_reply("click_after_enter_is_submitted_still_waits_for_enters_reply", false);
}

fn click_waits_for_enters_reply(test: &'static str, click_while_pasting: bool) {
    with_test_clipboard_workspace(module_path!(), test, |workspace, app| {
        let mut peer = Peer::new();
        app.update(|cx| {
            cx.write_to_clipboard(ClipboardItem::new_string("paste".into()));
            fake_reader(cx, [Selection::Legacy]);
            workspace
                .update(cx, |ws, window, cx| {
                    peer.install(ws);
                    start_mouse_ordered(ws, &peer.ctl);
                    ws.command_in(Command::Paste, window, cx);
                    ws.send_key(RexKey::named("enter"), cx);
                    if click_while_pasting {
                        ws.write(A, b"\x1b[<0;1;1M");
                    }
                })
                .unwrap();
        });
        drive(app, &peer);
        peer.expect_text(A, "paste");
        let key = peer.request("client.key");
        assert_eq!(key["payload"]["key"], RexKey::named("enter").to_json());
        // The server may already have moved focus without delivering the event.
        assert_eq!(key["payload"]["block_id"], A);
        if !click_while_pasting {
            app.update(|cx| {
                workspace
                    .update(cx, |ws, _, _| {
                        assert!(!ws.focus_order.pending(ws.accepted_epoch()));
                        ws.write(A, b"\x1b[<0;1;1M");
                    })
                    .unwrap()
            });
        }
        peer.expect_quiet();
        peer.reply(&key, json!({"payload": {}}));
        peer.expect_text(A, "\x1b[<0;1;1M");
        peer.expect_quiet();
    });
}
