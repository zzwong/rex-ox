use super::*;

#[::core::prelude::v1::test]
#[ignore = "requires Copy Mode type-ahead during a clipboard read"]
fn slow_copy_mode_paste_holds_the_motion_and_its_commit() {
    gated_copy_mode_paste("slow_copy_mode_paste_holds_the_motion_and_its_commit", "h", Ok(b"SECOND".to_vec()), false);
}

#[::core::prelude::v1::test]
#[ignore = "requires Copy Mode type-ahead during a clipboard read"]
fn slow_copy_mode_paste_keys_and_release_precede_focus() {
    gated_copy_mode_paste("slow_copy_mode_paste_keys_and_release_precede_focus", "h", Ok(b"SECOND".to_vec()), true);
}

#[::core::prelude::v1::test]
#[ignore = "requires Copy Mode type-ahead during a clipboard read"]
fn failed_copy_mode_paste_holds_enter_until_the_read_settles() {
    gated_copy_mode_paste(
        "failed_copy_mode_paste_holds_enter_until_the_read_settles",
        "enter",
        Err(PaneClipboardError::Read),
        false,
    );
}

#[::core::prelude::v1::test]
#[ignore = "requires Copy Mode type-ahead during a clipboard read"]
fn empty_copy_mode_paste_holds_enter_until_the_read_settles() {
    gated_copy_mode_paste("empty_copy_mode_paste_holds_enter_until_the_read_settles", "enter", Ok(Vec::new()), false);
}

fn gated_copy_mode_paste(
    test: &'static str,
    next: &'static str,
    result: Result<Vec<u8>, PaneClipboardError>,
    interleave_focus: bool,
) {
    with_test_clipboard_workspace_configured(
        module_path!(),
        test,
        |child, _| {
            child.arg("--ignored");
        },
        move |workspace, app| {
            let mut peer = Peer::new();
            let (send, receive) = oneshot::channel();
            let key = |chord, text: Option<&str>| KeyDownEvent {
                keystroke: Keystroke { key_char: text.map(str::to_owned), ..Keystroke::parse(chord).unwrap() },
                is_held: false,
                prefer_character_input: false,
            };
            app.update(|cx| {
                cx.write_to_clipboard(ClipboardItem::new_string("original clipboard".into()));
                fake_reader(cx, [Selection::Text(fake_source(receive))]);
                workspace
                    .update(cx, |ws, window, cx| {
                        peer.install(ws);
                        start_ordered(ws, &peer.ctl);
                        let mut terminal = Terminal::new(Options { cols: 20, rows: 3, max_scrollback: 100 }).unwrap();
                        terminal.vt_write(b"selected\r\nlive");
                        if interleave_focus {
                            terminal.vt_write(b"\x1b[>11u");
                        }
                        install_test_mirror(ws, A, Pane::for_terminal(terminal).unwrap());
                        ws.surface.focus.focus(window, cx);
                        ws.command_in(Command::CopyMode, window, cx);
                        for chord in ["k", "0", "v", "l", "l"] {
                            ws.on_key_down(&key(chord, None), window, cx);
                        }
                        assert_eq!(ws.terminals.get(A).unwrap().pane.selection_text().as_deref(), Some("sel"));
                        ws.on_key_down(&key("ctrl-shift-v", None), window, cx);
                    })
                    .unwrap();
            });
            app.run_until_parked();
            app.update(|cx| {
                let mut press = |chord: &'static str, code: u32, typed: Option<&str>| {
                    TEST_DOWN.set(Some(code));
                    let event = key(chord, (chord != "enter").then_some(chord));
                    let dispatch = cx
                        .update_window(workspace.into(), |_, window, cx| {
                            window.draw(cx).clear(cx);
                            window.dispatch_event(gpui_kit::PlatformInput::KeyDown(event), cx)
                        })
                        .unwrap();
                    // The platform's ordinary text fallback calls the pane input handler.
                    if let Some(typed) = typed.filter(|_| dispatch.propagate && !dispatch.default_prevented) {
                        workspace
                            .update(cx, |ws, window, cx| ws.replace_text_in_range(None, typed, window, cx))
                            .unwrap();
                    }
                    TEST_DOWN.set(None);
                };
                press(next, if next == "h" { 43 } else { 36 }, (next == "h").then_some("h"));
                if interleave_focus {
                    press("j", 44, Some("é"));
                    cx.update_window(workspace.into(), |_, window, cx| {
                        TEST_UP.set(Some((43, Modifiers::default())));
                        let event = gpui_kit::KeyUpEvent { keystroke: Keystroke::parse("h").unwrap() };
                        window.dispatch_event(gpui_kit::PlatformInput::KeyUp(event), cx);
                        TEST_UP.set(None);
                    })
                    .unwrap();
                    workspace
                        .update(cx, |ws, _, _| {
                            ws.submit_focus(FocusRequest::Block(B.into()));
                        })
                        .unwrap();
                }
            });
            app.run_until_parked();
            peer.expect_quiet();
            app.update(|cx| {
                workspace
                    .update(cx, |ws, _, cx| {
                        assert_eq!(
                            cx.read_from_clipboard().and_then(|item| item.text()).as_deref(),
                            Some("original clipboard")
                        );
                        assert!(ws.surface.copy.is_some());
                        assert_eq!(ws.terminals.get(A).unwrap().pane.selection_text().as_deref(), Some("sel"));
                    })
                    .unwrap();
            });
            send.send(result).unwrap();
            drive(app, &peer);
            if next == "h" {
                let write = peer.request("block.method");
                assert_eq!(write["payload"]["block_id"], A);
                assert_eq!(write["payload"]["args"]["data"], "SECOND");
                peer.expect_quiet();
                peer.reply(&write, json!({"payload": {}}));
                let expect_key = |peer: &mut Peer, key, action, text| {
                    let request = peer.request("client.key");
                    assert!(request["payload"]["block_id"].as_str().is_none_or(|block| block == A));
                    assert_eq!(request["payload"]["key"]["key"], key);
                    assert_eq!(request["payload"]["key"]["action"], action);
                    assert_eq!(request["payload"]["key"]["text"], text);
                    peer.reply(&request, json!({"payload": {"handled": false}}));
                };
                expect_key(&mut peer, "h", "press", "h");
                if interleave_focus {
                    expect_key(&mut peer, "é", "press", "é");
                    expect_key(&mut peer, "h", "release", "");
                    let focus = peer.request("session.focus_block");
                    assert_eq!(focus["payload"]["block_id"], B);
                    peer.reply_with_focus(&focus, B);
                }
            }
            peer.expect_quiet();
            app.update(|cx| {
                workspace
                    .update(cx, |ws, _, cx| {
                        assert!(ws.surface.copy.is_none());
                        if next == "enter" {
                            assert_eq!(cx.read_from_clipboard().and_then(|item| item.text()).as_deref(), Some("sel"));
                        }
                    })
                    .unwrap();
            });
        },
    );
}

#[::core::prelude::v1::test]
fn empty_paste_keeps_copy_mode_selection_for_enter() {
    copy_mode_paste_keeps_selection("empty_paste_keeps_copy_mode_selection_for_enter", false);
}

#[::core::prelude::v1::test]
fn failed_paste_keeps_copy_mode_selection_for_enter() {
    copy_mode_paste_keeps_selection("failed_paste_keeps_copy_mode_selection_for_enter", true);
}

fn copy_mode_paste_keeps_selection(test: &'static str, failed: bool) {
    with_test_clipboard_workspace(module_path!(), test, |workspace, app| {
        let mut peer = Peer::new();
        let key = |chord| KeyDownEvent {
            keystroke: Keystroke::parse(chord).unwrap(),
            is_held: false,
            prefer_character_input: false,
        };
        app.update(|cx| {
            let selection = if failed {
                Selection::Text(Source::Fake(Box::pin(async { Err(PaneClipboardError::Read) })))
            } else {
                Selection::Empty
            };
            fake_reader(cx, [selection]);
            workspace
                .update(cx, |ws, window, cx| {
                    peer.install(ws);
                    start_mouse_ordered(ws, &peer.ctl);
                    let mut terminal = Terminal::new(Options { cols: 20, rows: 3, max_scrollback: 100 }).unwrap();
                    terminal.vt_write(b"selected\r\nlive");
                    install_test_mirror(ws, A, Pane::for_terminal(terminal).unwrap());
                    ws.surface.focus.focus(window, cx);
                    ws.command_in(Command::CopyMode, window, cx);
                    for chord in ["k", "0", "v", "l"] {
                        ws.on_key_down(&key(chord), window, cx);
                    }
                    assert_eq!(ws.terminals.get(A).unwrap().pane.selection_text().as_deref(), Some("se"));
                    ws.on_key_down(&key("ctrl-shift-v"), window, cx);
                })
                .unwrap();
        });
        drive(app, &peer);
        app.update(|cx| {
            workspace
                .update(cx, |ws, window, cx| {
                    assert!(ws.surface.copy.is_some());
                    assert_eq!(ws.terminals.get(A).unwrap().pane.selection_text().as_deref(), Some("se"));
                    ws.on_key_down(&key("enter"), window, cx);
                    assert!(ws.surface.copy.is_none());
                    assert_eq!(cx.read_from_clipboard().and_then(|item| item.text()).as_deref(), Some("se"));
                })
                .unwrap();
        });
        drive(app, &peer);
        peer.expect_quiet();
    });
}

#[::core::prelude::v1::test]
fn late_image_stays_with_the_captured_pane_while_text_can_paste_elsewhere() {
    with_test_clipboard_workspace(
        module_path!(),
        "late_image_stays_with_the_captured_pane_while_text_can_paste_elsewhere",
        |workspace, app| {
            let mut peer = Peer::new();
            let (image, first) = oneshot::channel();
            let (busy, second) = oneshot::channel();
            let (text, third) = oneshot::channel();
            app.update(|cx| {
                fake_reader(
                    cx,
                    [
                        Selection::Image(ImageFormat::Png, fake_source(first)),
                        Selection::Image(ImageFormat::Png, fake_source(second)),
                        Selection::Text(fake_source(third)),
                    ],
                );
                workspace
                    .update(cx, |ws, window, cx| {
                        peer.install(ws);
                        ws.command_in(Command::Paste, window, cx);
                        let mut snapshot = ws.snapshot().raw().clone();
                        snapshot["windows"][0]["focused_block_id"] = json!(B);
                        crate::workspace::tests::show_test_snapshot(ws, snapshot);
                        ws.command_in(Command::Paste, window, cx);
                        assert_eq!(ws.toast.as_ref().unwrap().text.as_ref(), "An image paste is already in progress.");
                        ws.command_in(Command::Paste, window, cx);
                    })
                    .unwrap();
            });
            assert!(busy.is_canceled());
            text.send(Ok(b"while image reads".to_vec())).unwrap();
            app.run_until_parked();
            peer.expect_text(B, "while image reads");
            peer.expect_quiet();

            image.send(Ok(PNG.to_vec())).unwrap();
            app.run_until_parked();
            let upload = peer.upload_begin(A);
            peer.reply(&upload, json!({"error": {"code": "too_large", "message": "fixture refusal"}}));
            peer.expect_quiet();
        },
    );
}

#[::core::prelude::v1::test]
fn late_clipboard_results_are_dropped_after_pane_connection_or_owner_changes() {
    with_test_clipboard_workspace(
        module_path!(),
        "late_clipboard_results_are_dropped_after_pane_connection_or_owner_changes",
        |workspace, app| {
            let mut peer = Peer::new();
            for (mode, changed) in [
                (true, "pane"),
                (false, "pane"),
                (true, "connection"),
                (false, "connection"),
                (true, "control"),
                (false, "control"),
                (true, "owner"),
                (false, "owner"),
            ] {
                let (send, receive) = oneshot::channel();
                let started = Rc::new(Cell::new(false));
                app.update(|cx| {
                    let observed = started.clone();
                    let source = Source::Fake(Box::pin(async move {
                        observed.set(true);
                        receive.await.unwrap()
                    }));
                    let selection =
                        if mode { Selection::Image(ImageFormat::Png, source) } else { Selection::Text(source) };
                    fake_reader(cx, [selection]);
                    workspace
                        .update(cx, |ws, window, cx| {
                            peer.install(ws);
                            ws.terminals.lift_test_tombstones();
                            ws.command_in(Command::Paste, window, cx);
                            match changed {
                                "pane" => {
                                    ws.terminals.control_closed(A);
                                }
                                "connection" => crate::workspace::tests::accept_test_later_handshake(ws),
                                "control" => reinstall_test_control_at_accepted_epoch(ws),
                                _ => {}
                            }
                        })
                        .unwrap();
                });
                app.run_until_parked();
                assert!(started.get(), "the {changed} case must reach the clipboard read (image: {mode})");
                let result = if changed == "owner" {
                    Err(PaneClipboardError::Changed)
                } else {
                    Ok(if mode { PNG } else { b"valid stale text" }.to_vec())
                };
                send.send(result).unwrap();
                app.run_until_parked();
                app.update(|cx| {
                    workspace.update(cx, |ws, _, _| assert!(ws.image_paste.start().is_ok())).unwrap();
                });
                peer.expect_quiet();
            }
        },
    );
}

#[::core::prelude::v1::test]
fn a_read_failure_releases_the_image_slot_without_pasting_legacy_text() {
    with_test_clipboard_workspace(
        module_path!(),
        "a_read_failure_releases_the_image_slot_without_pasting_legacy_text",
        |workspace, app| {
            let mut peer = Peer::new();
            for (error, expected) in [
                (PaneClipboardError::Read, super::IMAGE_READ_ERROR),
                (PaneClipboardError::TooLarge, super::IMAGE_TOO_LARGE),
            ] {
                let (send, receive) = oneshot::channel();
                app.update(|cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string("never paste this text".into()));
                    fake_reader(cx, [Selection::Image(ImageFormat::Png, fake_source(receive))]);
                    workspace
                        .update(cx, |ws, window, cx| {
                            peer.install(ws);
                            ws.command_in(Command::Paste, window, cx);
                        })
                        .unwrap();
                });
                send.send(Err(error)).unwrap();
                app.run_until_parked();
                app.update(|cx| {
                    workspace
                        .update(cx, |ws, _, _| {
                            assert_eq!(ws.toast.as_ref().unwrap().text.as_ref(), expected);
                            assert!(ws.image_paste.start().is_ok());
                        })
                        .unwrap();
                });
                peer.expect_quiet();
            }
        },
    );
}

#[::core::prelude::v1::test]
fn slow_text_keeps_its_place_before_enter_and_uses_the_original_bracketed_mode() {
    with_test_clipboard_workspace(
        module_path!(),
        "slow_text_keeps_its_place_before_enter_and_uses_the_original_bracketed_mode",
        |workspace, app| {
            let mut peer = Peer::new();
            let (send, receive) = oneshot::channel();
            let enter = RexKey::named("enter");
            app.update(|cx| {
                fake_reader(cx, [Selection::Text(fake_source(receive))]);
                workspace
                    .update(cx, |ws, window, cx| {
                        peer.install(ws);
                        let terminal = |enabled| {
                            let mut term = Terminal::new(Options { cols: 20, rows: 3, max_scrollback: 100 }).unwrap();
                            term.vt_write(if enabled { b"\x1b[?2004h" } else { b"\x1b[?2004l" });
                            Pane::for_terminal(term).unwrap()
                        };
                        install_test_mirror(ws, A, terminal(true));
                        ws.command_in(Command::Paste, window, cx);
                        install_test_mirror(ws, A, terminal(false));
                        install_test_mirror(ws, B, terminal(false));
                        ws.send_key(enter.clone(), cx);
                        let mut snapshot = ws.snapshot().raw().clone();
                        snapshot["windows"][0]["focused_block_id"] = json!(B);
                        crate::workspace::tests::show_test_snapshot(ws, snapshot);
                    })
                    .unwrap();
            });
            peer.expect_quiet();
            send.send(Ok(b"slow text".to_vec())).unwrap();
            app.run_until_parked();
            peer.expect_text(A, "\x1b[200~slow text\x1b[201~");
            let request = peer.request("client.key");
            assert_eq!(request["payload"]["key"], enter.to_json());
            assert_eq!(request["payload"]["block_id"], A);
            peer.reply(&request, json!({"payload": {}}));
            peer.expect_quiet();
        },
    );
}

#[::core::prelude::v1::test]
fn delayed_multiline_clipboard_cannot_release_enter_when_the_mode_is_lost() {
    with_test_clipboard_workspace(
        module_path!(),
        "delayed_multiline_clipboard_cannot_release_enter_when_the_mode_is_lost",
        |workspace, app| {
            let mut peer = Peer::new();
            let (release, waiting) = oneshot::channel();
            let probing = Rc::new(Cell::new(false));
            let terminal = |enabled| {
                let mut term = Terminal::new(Options { cols: 20, rows: 3, max_scrollback: 100 }).unwrap();
                term.vt_write(if enabled { b"\x1b[?2004h" } else { b"\x1b[?2004l" });
                Pane::for_terminal(term).unwrap()
            };
            app.update(|cx| {
                let started = probing.clone();
                fake_reader(
                    cx,
                    [Selection::Pending(Pending::Fake(Box::pin(async move {
                        started.set(true);
                        waiting.await.unwrap();
                        Selection::Text(Source::Fake(Box::pin(async { Ok(b"slow\ntext".to_vec()) })))
                    })))],
                );
                workspace
                    .update(cx, |ws, window, cx| {
                        peer.install(ws);
                        start_ordered(ws, &peer.ctl);
                        install_test_mirror(ws, A, terminal(true));
                        ws.command_in(Command::Paste, window, cx);
                    })
                    .unwrap();
            });
            drive(app, &peer);
            assert!(probing.get());
            let enter = RexKey::named("enter");
            app.update(|cx| {
                workspace
                    .update(cx, |ws, _, cx| {
                        let mut stopped = terminal(false);
                        stopped.error = Some("stream stopped".into());
                        install_test_mirror(ws, A, stopped);
                        ws.send_key(enter.clone(), cx);
                    })
                    .unwrap();
            });
            peer.expect_quiet();
            release.send(()).unwrap();
            drive(app, &peer);
            peer.expect_quiet();
            app.update(|cx| {
                workspace
                    .update(cx, |ws, _, cx| {
                        install_test_mirror(ws, A, terminal(false));
                        ws.send_key(RexKey::named("z"), cx);
                    })
                    .unwrap()
            });
            let fresh = peer.request("client.key");
            assert_eq!(fresh["payload"]["key"], RexKey::named("z").to_json());
            peer.reply(&fresh, json!({"payload": {}}));
            peer.expect_quiet();
        },
    );
}
