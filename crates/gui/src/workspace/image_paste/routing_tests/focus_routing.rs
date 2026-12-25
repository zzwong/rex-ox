use super::*;

#[::core::prelude::v1::test]
fn next_pane_paste_enter_reaches_b_with_the_x11_reader() {
    ordered_focus_paste_enter(
        "next_pane_paste_enter_reaches_b_with_the_x11_reader",
        true,
        B,
        Command::CyclePane(true),
        "session.focus_next_pane",
    );
}

#[::core::prelude::v1::test]
fn next_pane_paste_enter_reaches_b_with_the_wayland_reader() {
    ordered_focus_paste_enter(
        "next_pane_paste_enter_reaches_b_with_the_wayland_reader",
        false,
        B,
        Command::CyclePane(true),
        "session.focus_next_pane",
    );
}

#[::core::prelude::v1::test]
fn a_peer_cannot_redirect_a_paste_after_a_click() {
    paste_after_click("a_peer_cannot_redirect_a_paste_after_a_click", false);
}

#[::core::prelude::v1::test]
fn closing_the_clicked_pane_discards_the_queued_paste() {
    paste_after_click("closing_the_clicked_pane_discards_the_queued_paste", true);
}

fn paste_after_click(test: &'static str, close: bool) {
    with_test_clipboard_workspace(module_path!(), test, |workspace, app| {
        let mut peer = Peer::new();
        app.update(|cx| {
            fake_reader(cx, [Selection::CapturedText(Ok("only for B".into()))]);
            workspace
                .update(cx, |ws, window, cx| {
                    start_three_panes(ws, &peer);
                    ws.focus_pane(B, cx);
                    ws.command_in(Command::Paste, window, cx);
                    ws.send_key(RexKey::named("enter"), cx);
                    ws.call_ordered("fixture.after-paste", json!({}));
                })
                .unwrap();
        });
        let click = peer.request("session.focus_block");
        assert_eq!(click["payload"]["block_id"], B);
        peer.reply(&click, json!({"payload": {"revision": 2}}));
        app.update(|cx| {
            workspace
                .update(cx, |ws, _, cx| {
                    if close {
                        let mut view = ws.snapshot().raw().clone();
                        view["windows"][0]["layers"][0]["blocks"]
                            .as_array_mut()
                            .unwrap()
                            .retain(|b| b["block_id"] != B);
                        crate::workspace::tests::show_test_snapshot(ws, view);
                    }
                    show_focus(ws, C, 3, cx);
                })
                .unwrap();
        });
        drive(app, &peer);
        if !close {
            peer.expect_text(B, "only for B");
            let enter = peer.request("client.key");
            assert_eq!(enter["payload"]["block_id"], B);
            assert_eq!(enter["payload"]["key"], RexKey::named("enter").to_json());
            peer.reply(&enter, json!({"payload": {}}));
        }
        let barrier = peer.request("fixture.after-paste");
        peer.reply(&barrier, json!({"payload": {}}));
        peer.expect_quiet();
    });
}

#[::core::prelude::v1::test]
fn a_peer_cannot_redirect_a_paste_after_relative_focus() {
    let test = "a_peer_cannot_redirect_a_paste_after_relative_focus";
    with_test_clipboard_workspace(module_path!(), test, |workspace, app| {
        let mut peer = Peer::new();
        app.update(|cx| {
            cx.write_to_clipboard(mixed_clipboard("must not fall back"));
            workspace
                .update(cx, |ws, window, cx| {
                    start_three_panes(ws, &peer);
                    ws.command_in(Command::CyclePane(true), window, cx);
                    ws.command_in(Command::Paste, window, cx);
                    ws.call_ordered("fixture.after-paste", json!({}));
                })
                .unwrap();
        });
        let next = peer.request("session.focus_next_pane");
        peer.reply(&next, json!({"payload": {"revision": 2}}));
        app.update(|cx| workspace.update(cx, |ws, _, cx| show_focus(ws, C, 3, cx)).unwrap());
        drive(app, &peer);
        let barrier = peer.request("fixture.after-paste");
        peer.reply(&barrier, json!({"payload": {}}));
        peer.expect_quiet();
        app.update(|cx| {
            let ws = workspace.read(cx).unwrap();
            assert_eq!(ws.toast.as_ref().unwrap().text.as_ref(), super::UNCONFIRMED_FOCUS);
        });
    });
}

#[::core::prelude::v1::test]
fn enter_while_a_paste_waits_cannot_outlive_an_already_refused_click() {
    let test = "enter_while_a_paste_waits_cannot_outlive_an_already_refused_click";
    with_test_clipboard_workspace(module_path!(), test, |workspace, app| {
        let mut peer = Peer::new();
        app.update(|cx| {
            fake_reader(cx, ["only for B", "fresh for A"].map(|text| Selection::CapturedText(Ok(text.into()))));
            workspace
                .update(cx, |ws, window, cx| {
                    peer.install(ws);
                    start_ordered(ws, &peer.ctl);
                    ws.focus_pane(B, cx);
                    ws.call_ordered("fixture.hold", json!({}));
                    ws.command_in(Command::Paste, window, cx);
                })
                .unwrap();
        });
        let click = peer.request("session.focus_block");
        let hold = peer.request("fixture.hold");
        peer.reply(&click, json!({"error": {"code": "fixture_refusal", "message": "fixture"}}));
        drive(app, &peer);
        app.update(|cx| {
            workspace
                .update(cx, |ws, window, cx| {
                    assert!(ws.pending_pane_focus().is_none());
                    assert!(ws.focus_order.pane_input_pending(ws.accepted_epoch()));
                    ws.send_key(RexKey::named("enter"), cx);
                    show_focus(ws, A, 2, cx);
                    assert!(ws.pending_pane_focus().is_none());
                    ws.send_key(RexKey::named("enter"), cx);
                    ws.call_ordered("fixture.after-paste", json!({}));
                    ws.command_in(Command::Paste, window, cx);
                    ws.send_key(RexKey::named("enter"), cx);
                    ws.call_ordered("fixture.after-fresh", json!({}));
                })
                .unwrap()
        });
        peer.reply(&hold, json!({"payload": {}}));
        drive(app, &peer);
        let barrier = peer.request("fixture.after-paste");
        peer.reply(&barrier, json!({"payload": {}}));
        drive(app, &peer);
        peer.expect_text(A, "fresh for A");
        let enter = peer.request("client.key");
        assert!(enter["payload"]["block_id"].as_str().is_none_or(|target| target == A));
        assert_eq!(enter["payload"]["key"], RexKey::named("enter").to_json());
        peer.reply(&enter, json!({"payload": {}}));
        let barrier = peer.request("fixture.after-fresh");
        peer.reply(&barrier, json!({"payload": {}}));
        peer.expect_quiet();
    });
}

#[::core::prelude::v1::test]
fn refused_focus_cancels_only_the_waiting_paste() {
    let test = "refused_focus_cancels_only_the_waiting_paste";
    with_test_clipboard_workspace(module_path!(), test, |workspace, app| {
        let mut peer = Peer::new();
        app.update(|cx| {
            fake_reader(cx, ["only for B", "fresh"].map(|s| Selection::CapturedText(Ok(s.into()))));
            workspace
                .update(cx, |ws, window, cx| {
                    peer.install(ws);
                    start_ordered(ws, &peer.ctl);
                    ws.focus_pane(B, cx);
                    ws.command_in(Command::Paste, window, cx);
                    ws.send_key(RexKey::named("enter"), cx);
                    ws.call_ordered("fixture.after-paste", json!({}));
                })
                .unwrap();
        });
        let click = peer.request("session.focus_block");
        peer.reply(&click, json!({"error": {"code": "fixture_refusal", "message": "fixture"}}));
        drive(app, &peer);
        let barrier = peer.request("fixture.after-paste");
        peer.reply(&barrier, json!({"payload": {}}));
        app.update(|cx| workspace.update(cx, |ws, window, cx| ws.command_in(Command::Paste, window, cx)).unwrap());
        drive(app, &peer);
        peer.expect_text(A, "fresh");
        peer.expect_quiet();
    });
}

#[::core::prelude::v1::test]
fn next_pane_then_click_the_still_visible_pane_then_paste() {
    with_test_clipboard_workspace(
        module_path!(),
        "next_pane_then_click_the_still_visible_pane_then_paste",
        |workspace, app| {
            let mut peer = Peer::new();
            app.update(|cx| {
                cx.write_to_clipboard(ClipboardItem::new_string("paste after click".into()));
                fake_reader(cx, [Selection::Legacy]);
                workspace
                    .update(cx, |ws, window, cx| {
                        peer.install(ws);
                        start_ordered(ws, &peer.ctl);
                        ws.command_in(Command::CyclePane(true), window, cx);
                        ws.focus_pane(A, cx);
                        ws.command_in(Command::Paste, window, cx);
                    })
                    .unwrap();
            });
            let next = peer.request("session.focus_next_pane");
            peer.reply(&next, json!({"payload": {"revision": 2}}));
            let click = peer.request("session.focus_block");
            assert_eq!(click["payload"]["block_id"], A);
            peer.reply(&click, json!({"payload": {"revision": 3}}));
            app.update(|cx| workspace.update(cx, |ws, _, cx| show_focus(ws, B, 2, cx)).unwrap());
            drive(app, &peer);
            peer.expect_quiet();
            app.update(|cx| workspace.update(cx, |ws, _, cx| show_focus(ws, A, 3, cx)).unwrap());
            drive(app, &peer);
            peer.expect_text(A, "paste after click");
            peer.expect_quiet();
        },
    );
}

#[::core::prelude::v1::test]
fn one_pane_next_pane_then_paste_then_enter() {
    ordered_focus_paste_enter(
        "one_pane_next_pane_then_paste_then_enter",
        false,
        A,
        Command::CyclePane(true),
        "session.focus_next_pane",
    );
}

#[::core::prelude::v1::test]
fn one_pane_focus_right_then_paste_then_enter() {
    ordered_focus_paste_enter(
        "one_pane_focus_right_then_paste_then_enter",
        false,
        A,
        Command::Focus("right"),
        "session.focus_direction",
    );
}

#[::core::prelude::v1::test]
fn one_pane_next_tab_then_paste_then_enter() {
    ordered_focus_paste_enter(
        "one_pane_next_tab_then_paste_then_enter",
        false,
        A,
        Command::NextTab,
        "session.focus_next_window",
    );
}

#[::core::prelude::v1::test]
fn restore_float_then_paste_waits_for_the_restored_pane_to_get_focus() {
    ordered_focus_paste_enter(
        "restore_float_then_paste_waits_for_the_restored_pane_to_get_focus",
        false,
        B,
        Command::RestoreFloat("fixture-float".into()),
        "session.set_layer_state",
    );
}

fn ordered_focus_paste_enter(
    test: &'static str,
    legacy: bool,
    recipient: &'static str,
    command: Command,
    method: &'static str,
) {
    with_test_clipboard_workspace(module_path!(), test, |workspace, app| {
        let mut peer = Peer::new();
        let starts = Rc::new(Cell::new(0));
        let text = if legacy { "x".repeat(1_048_576) + "tail" } else { "paste".into() };
        let restore = matches!(command, Command::RestoreFloat(_));
        app.update(|cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
            let starts = starts.clone();
            cx.set_global(FakeReader(Box::new(move || {
                starts.set(starts.get() + 1);
                if legacy {
                    Selection::Legacy
                } else {
                    Selection::Text(Source::Fake(Box::pin(async { Ok(b"paste".to_vec()) })))
                }
            })));
            workspace
                .update(cx, |ws, _, _| {
                    peer.install(ws);
                    start_ordered(ws, &peer.ctl);
                    if recipient == A || restore {
                        let mut snapshot = ws.snapshot().raw().clone();
                        let layers = snapshot["windows"][0]["layers"].as_array_mut().unwrap();
                        let second = layers[0]["blocks"].as_array_mut().unwrap().pop().unwrap();
                        if restore {
                            layers.push(json!({"layer_id": "fixture-float", "kind": "floating", "state": "minimized", "blocks": [second]}));
                            ws.surface.float_shelf.accept_tab(Some(crate::float_shelf::Tab::new(ws.accepted_epoch(), ws.endpoint(), SESSION, "w1")));
                        }
                        crate::workspace::tests::show_test_snapshot(ws, snapshot);
                    }
                })
                .unwrap();
        });
        {
            app.update(|cx| {
                workspace
                    .update(cx, |ws, window, cx| {
                        ws.command_in(command, window, cx);
                        ws.command_in(Command::Paste, window, cx);
                        ws.send_key(RexKey::named("enter"), cx);
                    })
                    .unwrap()
            });
            let focus = peer.request(method);
            assert_eq!(starts.get(), 1, "the gesture binds the selection before the navigation reply");
            let revision = 2;
            peer.reply(&focus, json!({"payload": {"revision": revision}}));
            drive(app, &peer);
            peer.expect_quiet();
            app.update(|cx| {
                workspace
                    .update(cx, |ws, _, cx| {
                        if restore {
                            let mut snapshot = ws.snapshot().raw().clone();
                            snapshot["windows"][0]["layers"][1]["state"] = json!("normal");
                            crate::workspace::tests::show_test_snapshot(ws, snapshot);
                        }
                        show_focus(ws, recipient, revision, cx);
                    })
                    .unwrap()
            });
            drive(app, &peer);
            let mut received = String::new();
            while received.len() < text.len() {
                let write = peer.request("block.method");
                assert_eq!(write["payload"]["block_id"], recipient, "the paste must use the settled focus");
                assert_eq!(write["payload"]["method"], "write");
                received.push_str(write["payload"]["args"]["data"].as_str().unwrap());
                peer.expect_quiet();
                peer.reply(&write, json!({"payload": {}}));
            }
            assert!(received == text);
            let key = peer.request("client.key");
            assert_eq!(key["payload"]["key"], RexKey::named("enter").to_json());
            assert_eq!(key["payload"]["block_id"].as_str().unwrap_or(recipient), recipient);
            peer.reply(&key, json!({"payload": {}}));
            drive(app, &peer);
            assert_eq!(starts.get(), 1);
        }
        peer.expect_quiet();
    });
}

fn start_split(ws: &mut Workspace, peer: &Peer) {
    peer.install(ws);
    start_ordered(ws, &peer.ctl);
    ws.theme_delivery.suspend();
    let mut view = ws.snapshot().raw().clone();
    view["session_id"] = json!(SESSION);
    view["revision"] = json!(1);
    let layer = &mut view["windows"][0]["layers"][0];
    layer["kind"] = json!("tiled");
    layer["layout"] = json!({"split": {"direction": "horizontal", "ratio": 0.5,
        "before": {"block_id": A}, "after": {"block_id": B}}});
    ws.on_view(view);
}

#[::core::prelude::v1::test]
fn a_second_click_owns_typing_during_the_first_clicks_refresh() {
    let name = "a_second_click_owns_typing_during_the_first_clicks_refresh";
    with_test_clipboard_workspace(module_path!(), name, |workspace, app| {
        let mut peer = Peer::new();
        app.update(|cx| {
            workspace
                .update(cx, |ws, _, cx| {
                    start_split(ws, &peer);
                    ws.focus_pane(B, cx);
                    ws.displayed.announce(SESSION, 2);
                    ws.refresh_announced_view();
                    ws.send_key(RexKey::typed('x'), cx);
                    ws.focus_pane(A, cx);
                    ws.send_key(RexKey::typed('y'), cx);
                })
                .unwrap();
        });
        let first = peer.request("session.focus_block");
        assert_eq!(first["payload"]["block_id"], B);
        let _read = peer.request("session.view");
        peer.reply(&first, json!({"payload": {"revision": 2}}));
        let x = peer.request("client.key");
        assert_eq!(x["payload"]["block_id"], B);
        assert_eq!(x["payload"]["key"]["text"], "x");
        peer.reply(&x, json!({"payload": {}}));
        let second = peer.request("session.focus_block");
        assert_eq!(second["payload"]["block_id"], A);
        peer.reply(&second, json!({"payload": {"revision": 3}}));
        let y = peer.request("client.key");
        assert_eq!(y["payload"]["block_id"], A);
        assert_eq!(y["payload"]["key"]["text"], "y");
        peer.reply(&y, json!({"payload": {}}));
        peer.expect_quiet();
    });
}

fn a_clicked_pane_stops_taking_keys(name: &str, interrupt: fn(&mut Workspace)) {
    with_test_clipboard_workspace(module_path!(), name, |workspace, app| {
        let mut peer = Peer::new();
        app.update(|cx| {
            workspace
                .update(cx, |ws, _, cx| {
                    start_split(ws, &peer);
                    ws.focus_pane(B, cx);
                    ws.displayed.announce(SESSION, 2);
                    ws.refresh_announced_view();
                    ws.send_key(RexKey::typed('a'), cx);
                })
                .unwrap();
        });
        let focus = peer.request("session.focus_block");
        let _read = peer.request("session.view");
        peer.reply(&focus, json!({"payload": {"revision": 2}}));
        for letter in ["a", "b"] {
            if letter == "b" {
                app.update(|cx| workspace.update(cx, |ws, _, cx| ws.send_key(RexKey::typed('b'), cx)).unwrap());
            }
            let key = peer.request("client.key");
            assert_eq!(key["payload"]["block_id"], B);
            assert_eq!(key["payload"]["key"]["text"], letter);
            peer.reply(&key, json!({"payload": {}}));
        }
        app.update(|cx| {
            workspace
                .update(cx, |ws, _, cx| {
                    interrupt(ws);
                    ws.send_key(RexKey::typed('x'), cx);
                    let notice = ws.toast.as_ref().map(|toast| toast.text.as_ref());
                    assert_eq!(notice, Some("Input wasn’t sent while refreshing the session."));
                })
                .unwrap();
        });
        peer.expect_quiet();
    });
}

#[::core::prelude::v1::test]
fn a_newer_change_stops_typing_in_a_clicked_pane() {
    a_clicked_pane_stops_taking_keys("a_newer_change_stops_typing_in_a_clicked_pane", |ws| {
        ws.displayed.announce(SESSION, 3);
    });
}

#[::core::prelude::v1::test]
fn a_slow_refresh_stops_typing_after_an_unconfirmed_click() {
    let name = "a_slow_refresh_stops_typing_after_an_unconfirmed_click";
    with_test_clipboard_workspace(module_path!(), name, |workspace, app| {
        let mut peer = Peer::new();
        app.update(|cx| {
            workspace
                .update(cx, |ws, _, cx| {
                    start_split(ws, &peer);
                    let _pending = ws.expect_pane_focus(Some(B.into()), None);
                    ws.displayed.announce(SESSION, 2);
                    ws.refresh_announced_view();
                    std::thread::sleep(crate::workspace::displayed::REFRESH_NOTICE_DELAY);
                    ws.send_key(RexKey::typed('x'), cx);
                    assert!(ws.toast.as_ref().unwrap().text.starts_with("Input wasn’t sent"));
                })
                .unwrap();
        });
        peer.request("session.view");
        peer.expect_quiet();
    });
}

#[::core::prelude::v1::test]
fn typing_through_a_click_after_a_slow_paste_keeps_every_letter() {
    let name = "typing_through_a_click_after_a_slow_paste_keeps_every_letter";
    with_test_clipboard_workspace(module_path!(), name, |workspace, app| {
        let mut peer = Peer::new();
        let type_key = |cx: &mut App, key: &'static str| {
            cx.update_window(workspace.into(), |_, window, cx| {
                window.draw(cx).clear(cx);
                assert!(window.dispatch_keystroke(Keystroke::parse(key).unwrap(), cx));
            })
            .unwrap();
        };
        app.update(|cx| {
            cx.write_to_clipboard(ClipboardItem::new_string("paste".into()));
            fake_reader(cx, [Selection::Legacy]);
            workspace
                .update(cx, |ws, window, cx| {
                    start_split(ws, &peer);
                    ws.surface.focus.focus(window, cx);
                })
                .unwrap();
            type_key(cx, "ctrl-shift-v");
        });
        drive(app, &peer);
        let paste = peer.request("block.method");
        assert_eq!(paste["payload"]["block_id"], A);
        assert_eq!(paste["payload"]["args"]["data"], "paste");
        app.update(|cx| {
            workspace
                .update(cx, |ws, _, cx| {
                    ws.focus_pane(B, cx);
                    // Keep the worker between the focus reply and the first queued key.
                    ws.call_ordered("fixture.hold", json!({}));
                })
                .unwrap();
            type_key(cx, "k");
            workspace
                .update(cx, |ws, window, cx| {
                    let mut keystroke = Keystroke::parse("l").unwrap();
                    keystroke.key_char = Some("l".into());
                    let down = KeyDownEvent { keystroke, is_held: false, prefer_character_input: false };
                    ws.on_key_down(&down, window, cx);
                    assert!(ws.surface.typed_by.is_some());
                })
                .unwrap();
        });
        peer.expect_quiet();
        peer.reply(&paste, json!({"payload": {}}));
        let focus = peer.request("session.focus_block");
        assert_eq!(focus["payload"]["block_id"], B);
        peer.reply(&focus, json!({"payload": {"revision": 2}}));
        let held = peer.request("fixture.hold");
        app.update(|cx| {
            workspace
                .update(cx, |ws, window, cx| {
                    assert!(ws.focus_order.pane_input_pending(ws.accepted_epoch()));
                    ws.replace_text_in_range(None, "l", window, cx);
                    ws.displayed.announce(SESSION, 2);
                    ws.refresh_announced_view();
                })
                .unwrap();
        });
        let read = peer.request("session.view");
        app.update(|cx| type_key(cx, "m"));
        peer.reply(&held, json!({"payload": {}}));
        for letter in ["k", "l", "m"] {
            let key = peer.request("client.key");
            assert_eq!(key["payload"]["key"]["text"], letter);
            assert_eq!(key["payload"]["block_id"], B);
            peer.reply(&key, json!({"payload": {}}));
        }
        let view = app.update(|cx| {
            type_key(cx, "n");
            workspace
                .update(cx, |ws, window, cx| {
                    show_focus(ws, B, 2, cx);
                    assert!(ws.displayed.awaiting_view_paint());
                    ws.replace_text_in_range(None, "o", window, cx);
                    ws.snapshot().raw().clone()
                })
                .unwrap()
        });
        peer.reply(&read, json!({"payload": view}));
        app.update(|cx| type_key(cx, "p"));
        for letter in ["n", "o", "p"] {
            let key = peer.request("client.key");
            assert_eq!(key["payload"]["key"]["text"], letter);
            assert_eq!(key["payload"]["block_id"].as_str(), (letter != "p").then_some(B));
            peer.reply(&key, json!({"payload": {}}));
        }
        peer.expect_quiet();
    });
}
