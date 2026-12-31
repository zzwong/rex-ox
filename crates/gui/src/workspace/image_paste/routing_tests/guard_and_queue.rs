use super::*;

#[::core::prelude::v1::test]
fn paste_guard_approval_sends_the_original_clipboard_text() {
    paste_guard("paste_guard_approval_sends_the_original_clipboard_text", Some("confirm-paste"));
}

#[::core::prelude::v1::test]
fn paste_guard_approval_uses_the_original_panes_current_mode() {
    crate::workspace::tests::with_test_native_input_workspace(
        module_path!(),
        "paste_guard_approval_uses_the_original_panes_current_mode",
        |workspace, cx| {
            let mut peer = Peer::new();
            workspace
                .update(cx, |ws, window, cx| {
                    peer.install(ws);
                    install_test_mirror(ws, A, Pane::for_terminal(Terminal::new(Options::default()).unwrap()).unwrap());
                    fake_reader(cx, [Selection::CapturedText(Ok("Alpha\nBeta".into()))]);
                    ws.command_in(Command::Paste, window, cx);
                })
                .unwrap();
            cx.run_until_parked();
            cx.update(|window, cx| {
                window.draw(cx).clear(cx);
                assert!(window.has_active_prompt());
            });
            workspace
                .update(cx, |ws, _, cx| {
                    let mut view = ws.snapshot().raw().clone();
                    view["windows"][0]["focused_block_id"] = json!(B);
                    crate::workspace::tests::show_test_snapshot(ws, view);
                    crate::workspace::tests::feed_test_terminal(ws, A, b"\x1b[?2004h");
                    assert!(ws.terminals.get(A).unwrap().pane.bracketed_paste());
                    ws.paste_into(A, "later".into(), cx);
                })
                .unwrap();
            cx.run_until_parked();
            peer.expect_quiet();
            let at = cx.debug_bounds("confirm-paste").unwrap().center();
            cx.simulate_click(at, Modifiers::default());
            cx.run_until_parked();
            peer.expect_text(A, "\x1b[200~Alpha\nBeta\x1b[201~");
            peer.expect_text(A, "\x1b[200~later\x1b[201~");
            peer.expect_quiet();
        },
    );
}

#[::core::prelude::v1::test]
fn pending_session_switch_blocks_primary_and_late_paste_confirmation() {
    let name = "pending_session_switch_blocks_primary_and_late_paste_confirmation";
    crate::workspace::tests::with_test_native_input_workspace(module_path!(), name, |workspace, cx| {
        let mut peer = Peer::new();
        workspace
            .update(cx, |ws, _, cx| {
                peer.install(ws);
                install_test_mirror(ws, A, Pane::for_terminal(Terminal::new(Options::default()).unwrap()).unwrap());
                ws.paste_into(A, "Alpha\nBeta".into(), cx);
            })
            .unwrap();
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            assert!(window.has_active_prompt());
        });
        workspace
            .update(cx, |ws, _, cx| {
                ws.switches.begin_session(ws.navigation).unwrap();
                ws.switches.destination = Some("next-session".into());
                ws.paste_into(A, "primary".into(), cx);
            })
            .unwrap();
        let at = cx.debug_bounds("confirm-paste").unwrap().center();
        cx.simulate_click(at, Modifiers::default());
        cx.run_until_parked();
        assert!(!cx.update(|window, _| window.has_active_prompt()));
        peer.expect_quiet();
        workspace
            .update(cx, |ws, _, cx| {
                assert!(ws.escape_session_switch(cx));
                ws.paste_into(A, "after".into(), cx);
            })
            .unwrap();
        peer.expect_text(A, "after");
        peer.expect_quiet();
    });
}

#[::core::prelude::v1::test]
fn paste_guard_releases_the_slot_if_the_stream_ended_during_confirmation() {
    crate::workspace::tests::with_test_native_input_workspace(
        module_path!(),
        "paste_guard_releases_the_slot_if_the_stream_ended_during_confirmation",
        |workspace, cx| {
            let mut peer = Peer::new();
            workspace
                .update(cx, |ws, window, cx| {
                    peer.install(ws);
                    install_test_mirror(ws, A, Pane::for_terminal(Terminal::new(Options::default()).unwrap()).unwrap());
                    crate::workspace::tests::feed_test_terminal(ws, A, b"\x1b[?2004l");
                    fake_reader(cx, [Selection::CapturedText(Ok("Alpha\nBeta".into()))]);
                    ws.command_in(Command::Paste, window, cx);
                })
                .unwrap();
            cx.run_until_parked();
            cx.update(|window, cx| {
                window.draw(cx).clear(cx);
                assert!(window.has_active_prompt());
            });
            workspace
                .update(cx, |ws, _, cx| {
                    let from = ws.terminals.test_follower(A);
                    let closed = rex_core::stream::DataMsg::Closed { block: A.into(), why: "stream ended".into() };
                    ws.on_data(from.data(closed), std::convert::identity);
                    assert_eq!(ws.term_error(A), Some("stream ended"));
                    assert!(ws.terminals.get(A).unwrap().pane.ready());
                    ws.paste_into(A, "later".into(), cx);
                })
                .unwrap();
            cx.run_until_parked();
            peer.expect_quiet();
            let at = cx.debug_bounds("confirm-paste").unwrap().center();
            cx.simulate_click(at, Modifiers::default());
            cx.run_until_parked();
            assert!(!cx.update(|window, _| window.has_active_prompt()));
            peer.expect_text(A, "later");
            peer.expect_quiet();
        },
    );
}

#[::core::prelude::v1::test]
fn paste_guard_cancel_discards_the_primary_selection() {
    paste_guard("paste_guard_cancel_discards_the_primary_selection", Some("cancel-paste"));
}

#[::core::prelude::v1::test]
fn paste_guard_disabled_sends_without_asking() {
    paste_guard("paste_guard_disabled_sends_without_asking", None);
}

fn paste_guard(name: &'static str, choice: Option<&'static str>) {
    crate::workspace::tests::with_test_native_input_workspace(module_path!(), name, |workspace, cx| {
        let mut peer = Peer::new();
        let text = "Lab Alpha\nLab Beta\nLab Gamma";
        workspace
            .update(cx, |ws, window, cx| {
                peer.install(ws);
                install_test_mirror(ws, A, Pane::for_terminal(Terminal::new(Options::default()).unwrap()).unwrap());
                if choice.is_none() {
                    ws.settings = crate::settings::Settings::parse(r#"{"confirm_multiline_paste":false}"#);
                }
                if choice == Some("cancel-paste") {
                    ws.paste_into(A, "Lab Alpha\x1b".into(), cx);
                } else {
                    fake_reader(cx, [Selection::CapturedText(Ok(text.into()))]);
                    ws.command_in(Command::Paste, window, cx);
                }
            })
            .unwrap();
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            assert_eq!(window.has_active_prompt(), choice.is_some());
        });
        if let Some(button) = choice {
            peer.expect_quiet();
            let at = cx.debug_bounds(button).expect("rendered paste choice").center();
            cx.simulate_click(at, Modifiers::default());
            cx.run_until_parked();
            assert!(!cx.update(|window, _| window.has_active_prompt()));
        }
        if choice == Some("cancel-paste") {
            workspace.update(cx, |ws, _, cx| ws.paste_into(A, "plain".into(), cx)).unwrap();
            peer.expect_text(A, "plain");
        } else {
            peer.expect_text(A, "Lab Alpha\rLab Beta\rLab Gamma");
        }
        peer.expect_quiet();
    });
}

#[::core::prelude::v1::test]
fn delayed_large_paste_rechecks_brackets_before_skipping_approval() {
    let name = "delayed_large_paste_rechecks_brackets_before_skipping_approval";
    crate::workspace::tests::with_test_native_input_workspace(module_path!(), name, |workspace, cx| {
        let mut peer = Peer::new();
        let (send, receive) = oneshot::channel();
        workspace
            .update(cx, |ws, window, cx| {
                peer.install(ws);
                let mut view = ws.snapshot().raw().clone();
                let block = &mut view["windows"][0]["layers"][0]["blocks"][0];
                block["creator_name"] = json!("com.superlogical.terminal");
                block["drop"] = json!(["text/plain"]);
                crate::workspace::tests::show_test_snapshot(ws, view);
                install_test_mirror(ws, A, Pane::for_terminal(Terminal::new(Options::default()).unwrap()).unwrap());
                crate::workspace::tests::feed_test_terminal(ws, A, b"\x1b[?2004h");
                fake_reader(cx, [Selection::Text(fake_source(receive))]);
                ws.command_in(Command::Paste, window, cx);
                crate::workspace::tests::feed_test_terminal(ws, A, b"\x1b[?2004l");
            })
            .unwrap();
        send.send(Ok(("x".repeat(1 << 20) + "\n").into_bytes())).unwrap();
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let at = cx.debug_bounds("cancel-paste").unwrap().center();
        cx.simulate_click(at, Modifiers::default());
        cx.run_until_parked();
        peer.expect_quiet();
    });
}

#[::core::prelude::v1::test]
fn large_clipboard_drop_waits_for_approval_and_keeps_the_original_target() {
    let name = "large_clipboard_drop_waits_for_approval_and_keeps_the_original_target";
    crate::workspace::tests::with_test_native_input_workspace(module_path!(), name, |workspace, cx| {
        let mut peer = Peer::new();
        workspace
            .update(cx, |ws, _, _| {
                peer.install(ws);
                let mut view = ws.snapshot().raw().clone();
                let block = &mut view["windows"][0]["layers"][0]["blocks"][0];
                block["creator_name"] = json!("com.superlogical.terminal");
                block["drop"] = json!(["text/plain"]);
                crate::workspace::tests::show_test_snapshot(ws, view);
                install_test_mirror(ws, A, Pane::for_terminal(Terminal::new(Options::default()).unwrap()).unwrap());
            })
            .unwrap();
        for choice in ["cancel-paste", "confirm-paste"] {
            workspace
                .update(cx, |ws, window, cx| {
                    let text = "é".repeat(1 << 19) + "\r\n";
                    fake_reader(cx, [Selection::CapturedText(Ok(text))]);
                    ws.command_in(Command::Paste, window, cx);
                })
                .unwrap();
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
            if choice == "confirm-paste" {
                workspace
                    .update(cx, |ws, _, _| {
                        let mut view = ws.snapshot().raw().clone();
                        view["windows"][0]["focused_block_id"] = json!(B);
                        crate::workspace::tests::show_test_snapshot(ws, view);
                    })
                    .unwrap();
            }
            peer.expect_quiet();
            let at = cx.debug_bounds(choice).unwrap().center();
            cx.simulate_click(at, Modifiers::default());
            cx.run_until_parked();
            if choice == "cancel-paste" {
                peer.expect_quiet();
            }
        }
        let request = peer.request("com.superlogical.terminal.drop");
        assert_eq!(
            request["payload"],
            json!({"session_id": SESSION, "block_id": A,
            "args": {"items": [{"kind": "data", "mime": "text/plain", "size": 1_048_577}]}})
        );
        peer.expect_quiet();
    });
}

#[::core::prelude::v1::test]
fn queued_paste_uses_its_own_selection() {
    held_write_then_paste("queued_paste_uses_its_own_selection", HeldWrite::Readable);
}

#[::core::prelude::v1::test]
fn queued_paste_does_not_retarget_when_its_pane_closes() {
    held_write_then_paste("queued_paste_does_not_retarget_when_its_pane_closes", HeldWrite::ClosedPane);
}

#[::core::prelude::v1::test]
fn queued_paste_never_retries_an_invalidated_selection() {
    held_write_then_paste("queued_paste_never_retries_an_invalidated_selection", HeldWrite::Invalidated);
}

#[::core::prelude::v1::test]
fn queued_text_only_paste_rejects_a_change_during_negotiation() {
    held_write_then_paste("queued_text_only_paste_rejects_a_change_during_negotiation", HeldWrite::TextOnly);
}

#[derive(Clone, Copy)]
enum HeldWrite {
    Readable,
    ClosedPane,
    Invalidated,
    TextOnly,
}

fn held_write_then_paste(test: &'static str, case: HeldWrite) {
    with_test_clipboard_workspace(module_path!(), test, |workspace, app| {
        let mut peer = Peer::new();
        let selection = Rc::new(Cell::new("FIRST"));
        let (changed, wait_for_change) = oneshot::channel();
        app.update(|cx| {
            cx.write_to_clipboard(ClipboardItem::new_string("THIRD".into()));
            let selection = selection.clone();
            let wait_for_change = Cell::new(Some(wait_for_change));
            cx.set_global(FakeReader(Box::new(move || {
                let value = selection.get();
                if value == "SECOND" && matches!(case, HeldWrite::TextOnly) {
                    let wait_for_change = wait_for_change.take().unwrap();
                    return Selection::Pending(Pending::Fake(Box::pin(async move {
                        wait_for_change.await.unwrap();
                        Selection::Error(PaneClipboardError::Changed)
                    })));
                }
                Selection::Text(Source::Fake(Box::pin(async move {
                    if value == "SECOND" && matches!(case, HeldWrite::Invalidated) {
                        Err(PaneClipboardError::Changed)
                    } else {
                        Ok(value.as_bytes().to_vec())
                    }
                })))
            })));
            workspace
                .update(cx, |ws, window, cx| {
                    peer.install(ws);
                    start_ordered(ws, &peer.ctl);
                    ws.command_in(Command::Paste, window, cx);
                })
                .unwrap();
        });
        drive(app, &peer);
        let first = peer.request("block.method");
        assert_eq!(first["payload"]["args"]["data"], "FIRST");
        selection.set("SECOND");
        app.update(|cx| {
            workspace
                .update(cx, |ws, window, cx| {
                    if matches!(case, HeldWrite::TextOnly) {
                        ws.perform(Plan::Command { command: Command::Paste, block: Some(A.into()) }, window, cx)
                            .unwrap();
                    } else {
                        ws.command_in(Command::Paste, window, cx);
                    }
                })
                .unwrap();
        });
        drive(app, &peer);
        selection.set("THIRD");
        if matches!(case, HeldWrite::TextOnly) {
            changed.send(()).expect("text-only Paste must bind SECOND before the write reply");
        }
        if matches!(case, HeldWrite::ClosedPane) {
            app.update(|cx| {
                workspace
                    .update(cx, |ws, _, cx| {
                        let mut snapshot = ws.snapshot().raw().clone();
                        snapshot["windows"][0]["layers"][0]["blocks"].as_array_mut().unwrap().remove(0);
                        crate::workspace::tests::show_test_snapshot(ws, snapshot);
                        show_focus(ws, B, 2, cx);
                    })
                    .unwrap();
            });
        }
        peer.expect_quiet();
        peer.reply(&first, json!({"payload": {}}));
        drive(app, &peer);
        if matches!(case, HeldWrite::Readable) {
            peer.expect_text(A, "SECOND");
        }
        peer.expect_quiet();
    });
}

#[::core::prelude::v1::test]
fn paste_reservation_cannot_cross_a_reconnect_after_target_validation() {
    with_test_clipboard_workspace(
        module_path!(),
        "paste_reservation_cannot_cross_a_reconnect_after_target_validation",
        |workspace, app| {
            let mut peer = Peer::new();
            let target = app.update(|cx| {
                workspace
                    .update(cx, |ws, _, _| {
                        peer.install(ws);
                        ws.input = Some(TerminalInput::new(peer.ctl.clone(), ws.rt.clone(), |_| {}));
                        let target = ws.pane_paste_target(None).unwrap();
                        assert!(target.is_current(ws));
                        target
                    })
                    .unwrap()
            });
            peer.disconnect();
            peer.socket = peer.rt.block_on(async {
                tokio::time::timeout(WAIT, async {
                    let (stream, _) = peer.listener.accept().await.unwrap();
                    let socket = accept_test_stream_with_limit(stream, true, 1_048_576).await;
                    assert!(matches!(peer.events.recv().await, Some(control::Event::Back { resumed: true, connection }) if connection != target.connection));
                    socket
                }).await.unwrap()
            });
            app.update(|cx| {
                workspace
                    .update(cx, |ws, _, _| {
                        assert_eq!(ws.accepted_epoch(), target.connection);
                        assert!(ws.reserve_pane_paste(&target, None, false).is_none());
                    })
                    .unwrap();
            });
            peer.expect_quiet();
        },
    );
}

#[::core::prelude::v1::test]
fn a_presenter_paste_waiting_on_the_clipboard_cannot_cross_restore_or_reconnect() {
    delayed_presenter_paste("a_presenter_paste_waiting_on_the_clipboard_cannot_cross_restore_or_reconnect", false);
}

#[::core::prelude::v1::test]
fn a_pane_window_paste_waiting_on_the_clipboard_cannot_cross_restore_or_reconnect() {
    delayed_presenter_paste("a_pane_window_paste_waiting_on_the_clipboard_cannot_cross_restore_or_reconnect", true);
}

fn delayed_presenter_paste(name: &str, loan: bool) {
    use crate::workspace::{presenter_window::PresenterWindow, presenters::Scope};

    with_test_clipboard_workspace(module_path!(), name, move |workspace, app| {
        for restore in [true, false] {
            let mut peer = Peer::new();
            let (send, receive) = oneshot::channel();
            let presenter = app.update(|cx| {
                fake_reader(cx, [Selection::Text(fake_source(receive))]);
                let presenter = workspace
                    .update(cx, |ws, _, cx| {
                        peer.install(ws);
                        let mut view = ws.snapshot().raw().clone();
                        let layer = &mut view["windows"][0]["layers"][0];
                        layer["layout"] = json!({"block_id": A});
                        let scope = if loan {
                            layer["kind"] = json!("floating");
                            layer["layer_id"] = json!("float");
                            Scope::Layer { tab: "w1".into(), layer: "float".into() }
                        } else {
                            Scope::Tab("w1".into())
                        };
                        crate::workspace::tests::show_test_snapshot(ws, view);
                        ws.open_test_presenter_scope(scope, cx).downcast::<PresenterWindow>().unwrap()
                    })
                    .unwrap();
                if loan {
                    presenter.update(cx, |_, window, cx| {
                        workspace.update(cx, |ws, _, cx| {
                            let token = ws.lent_pane_presenter(A).expect("fixture loan");
                            ws.with_surface(crate::workspace::SurfaceKey::Presenter(token), |ws| {
                                let entries = ws.terminal_menu(A);
                                let paste = entries.iter().position(|row| matches!(row,
                                    crate::contextmenu::Entry::Item(item) if item.action == Some(Command::Paste) && item.enabled
                                )).expect("public Paste row");
                                ws.open_context_menu(entries, Some(A.into()), gpui_kit::point(gpui_kit::px(20.), gpui_kit::px(50.)), cx);
                                ws.surface.menu.as_mut().unwrap().selected = Some(paste);
                                let enter = KeyDownEvent { keystroke: Keystroke::parse("enter").unwrap(), is_held: false, prefer_character_input: false };
                                assert!(ws.context_menu_key(&enter, window, cx));
                            }).unwrap();
                        }).unwrap();
                    }).unwrap();
                } else {
                    let target = presenter.read(cx).unwrap().input_target(cx).expect("admitted presenter target");
                    workspace.update(cx, |ws, _, cx| {
                        ws.paste_on_surface(target, super::PasteContent::Clipboard { allow_image: false }, cx);
                    }).unwrap();
                }
                presenter
            });
            drive(app, &peer);
            peer.expect_quiet();
            if restore {
                app.update(|cx| presenter.update(cx, |this, window, cx| this.restore(window, cx)).unwrap());
            } else {
                peer.disconnect();
                peer.socket = peer.rt.block_on(async {
                    tokio::time::timeout(WAIT, async {
                        let (stream, _) = peer.listener.accept().await.unwrap();
                        let socket = accept_test_stream_with_limit(stream, true, 1_048_576).await;
                        assert!(matches!(peer.events.recv().await, Some(control::Event::Back { resumed: true, .. })));
                        socket
                    })
                    .await
                    .unwrap()
                });
            }
            send.send(Ok(b"not replayed".to_vec())).unwrap();
            drive(app, &peer);
            peer.expect_quiet();
        }
    });
}

// Keep these red reproductions separate from the supported timing contract below.
