use super::*;

#[::core::prelude::v1::test]
fn restart_waits_for_image_upload_and_leaves_the_pane_usable() {
    use crate::updates::restart::{Blocked, Restart, blocked};
    crate::workspace::tests::with_test_clipboard_workspace_at(
        module_path!(),
        "restart_waits_for_image_upload_and_leaves_the_pane_usable",
        "/lab/server.sock",
        |workspace, app| {
            let mut peer = Peer::new();
            app.update(|cx| {
                Restart::default().install(true, cx);
                cx.write_to_clipboard(mixed_clipboard("not sent"));
                workspace
                    .update(cx, |ws, window, cx| {
                        peer.install(ws);
                        ws.command_on(B, Command::Paste, window, cx);
                    })
                    .unwrap();
            });
            let upload = peer.upload_begin(B);
            assert_eq!(app.update(blocked), Some(Blocked::Transfers));
            app.update(|cx| {
                cx.write_to_clipboard(ClipboardItem::new_string("still connected".into()));
                workspace.update(cx, |ws, window, cx| ws.command_in(Command::Paste, window, cx)).unwrap();
            });
            peer.expect_text(A, "still connected");
            peer.reply(&upload, json!({"error": {"code": "too_large", "message": "fixture refusal"}}));
            peer.expect_quiet();
            app.run_until_parked();
            assert_eq!(app.update(blocked), None);
        },
    );
}

#[::core::prelude::v1::test]
fn a_named_pane_owns_the_image_paste_but_text_still_reaches_the_focused_pane() {
    with_test_workspace_using(
        module_path!(),
        "a_named_pane_owns_the_image_paste_but_text_still_reaches_the_focused_pane",
        true,
        |workspace, cx| {
            let mut peer = Peer::new();
            cx.write_to_clipboard(mixed_clipboard("must not fall back"));
            workspace
                .update(cx, |ws, window, cx| {
                    peer.install(ws);
                    assert_eq!(ws.focused_block().as_deref(), Some(A));
                    ws.command_on(B, Command::Paste, window, cx);
                    assert_eq!(ws.target_block().as_deref(), Some(A));
                })
                .unwrap();
            let upload = peer.upload_begin(B);
            // Keep the reservation unanswered so the second attempt hits the busy slot.
            workspace
                .update(cx, |ws, window, cx| {
                    ws.command_in(Command::Paste, window, cx);
                    let toast = ws.toast.as_ref().expect("busy image paste should show a toast");
                    assert!(toast.danger);
                    assert_eq!(toast.text.as_ref(), "An image paste is already in progress.");
                    cx.write_to_clipboard(ClipboardItem::new_string("text while busy".into()));
                    ws.command_in(Command::Paste, window, cx);
                })
                .unwrap();
            peer.expect_text(A, "text while busy");
            peer.expect_quiet();
            peer.reply(&upload, json!({"error": {"code": "too_large", "message": "fixture refusal"}}));
            peer.expect_quiet();
        },
    );
}

#[::core::prelude::v1::test]
fn accepting_paste_in_the_palette_pins_the_pane_before_the_next_frame() {
    with_test_workspace_using(
        module_path!(),
        "accepting_paste_in_the_palette_pins_the_pane_before_the_next_frame",
        true,
        |workspace, cx| {
            let mut peer = Peer::new();
            cx.write_to_clipboard(mixed_clipboard("must not fall back"));
            workspace
                .update(cx, |ws, window, cx| {
                    ws.open_palette(crate::palette::Mode::Commands, window, cx);
                    peer.install(ws);
                    assert_eq!(ws.focused_block().as_deref(), Some(A));
                    accept_palette_paste(ws, window, cx);
                    let mut snapshot = ws.snapshot().raw().clone();
                    snapshot["windows"][0]["focused_block_id"] = json!(B);
                    crate::workspace::tests::show_test_snapshot(ws, snapshot);
                    ws.run_pending(window, cx);
                })
                .unwrap();
            let upload = peer.upload_begin(A);
            peer.reply(&upload, json!({"error": {"code": "fixture_refusal", "message": "fixture"}}));
            peer.expect_quiet();
        },
    );
}

#[::core::prelude::v1::test]
fn a_server_key_binding_cannot_turn_an_unrelated_key_into_an_image_paste() {
    with_test_workspace_using(
        module_path!(),
        "a_server_key_binding_cannot_turn_an_unrelated_key_into_an_image_paste",
        true,
        |workspace, cx| {
            let mut peer = Peer::new();
            cx.write_to_clipboard(mixed_clipboard("text only from the server binding"));
            let key = |chord| KeyDownEvent {
                keystroke: Keystroke::parse(chord).unwrap(),
                is_held: false,
                prefer_character_input: false,
            };
            workspace
                .update(cx, |ws, window, cx| {
                    peer.install(ws);
                    ws.settings.shortcuts.iter_mut().find(|entry| entry.id == "view.paste").unwrap().custom_keys =
                        Some(vec!["Ctrl+Alt+Y".into()]);
                    ws.take_keymap(&json!({"bindings": [
                        {"keys": ["g"], "action": "pane.paste"},
                        {"keys": ["ctrl+alt+y"], "action": "pane.paste"}
                    ]}));
                    ws.on_key_down(&key("g"), window, cx);
                })
                .unwrap();
            peer.expect_text(A, "text only from the server binding");
            peer.expect_quiet();
            workspace.update(cx, |ws, window, cx| ws.on_key_down(&key("ctrl-alt-y"), window, cx)).unwrap();
            let upload = peer.upload_begin(A);
            peer.reply(&upload, json!({"error": {"code": "fixture_refusal", "message": "fixture"}}));
            peer.expect_quiet();
        },
    );
}

#[::core::prelude::v1::test]
fn a_menu_pastes_an_image_into_a_pane_outside_copy_mode() {
    with_test_workspace_using(
        module_path!(),
        "a_menu_pastes_an_image_into_a_pane_outside_copy_mode",
        true,
        |workspace, cx| {
            let mut peer = Peer::new();
            cx.write_to_clipboard(mixed_clipboard("must not fall back to text"));
            workspace
                .update(cx, |ws, window, cx| {
                    peer.install(ws);
                    let mut terminal = Terminal::new(Options { cols: 20, rows: 3, max_scrollback: 100 }).unwrap();
                    terminal.vt_write(b"one\r\ntwo\r\nthree\r\nfour\r\nlive");
                    install_test_mirror(ws, A, Pane::for_terminal(terminal).unwrap());
                    ws.command_in(Command::CopyMode, window, cx);
                    assert_eq!(ws.surface.copy.as_ref().unwrap().block, A);
                    ws.open_context_menu(
                        vec![crate::contextmenu::Entry::item("Paste", Command::Paste)],
                        Some(B.into()),
                        gpui_kit::Point::default(),
                        cx,
                    );
                    for key in ["down", "enter"] {
                        assert!(ws.context_menu_key(
                            &KeyDownEvent {
                                keystroke: Keystroke::parse(key).unwrap(),
                                is_held: false,
                                prefer_character_input: false,
                            },
                            window,
                            cx,
                        ));
                    }
                    assert_eq!(ws.surface.copy.as_ref().unwrap().block, A);
                })
                .unwrap();
            let upload = peer.upload_begin(B);
            peer.reply(&upload, json!({"error": {"code": "fixture_refusal", "message": "fixture"}}));
            peer.expect_quiet();
        },
    );
}

#[::core::prelude::v1::test]
fn copy_mode_and_remote_paste_take_only_text_from_a_mixed_clipboard() {
    with_test_workspace_using(
        module_path!(),
        "copy_mode_and_remote_paste_take_only_text_from_a_mixed_clipboard",
        true,
        |workspace, cx| {
            let mut peer = Peer::new();
            cx.write_to_clipboard(mixed_clipboard("copy mode text"));
            workspace
                .update(cx, |ws, window, cx| {
                    peer.install(ws);
                    let mut terminal = Terminal::new(Options { cols: 20, rows: 3, max_scrollback: 100 }).unwrap();
                    terminal.vt_write(b"one\r\ntwo\r\nthree\r\nfour\r\nlive");
                    install_test_mirror(ws, A, Pane::for_terminal(terminal).unwrap());
                    ws.command_in(Command::CopyMode, window, cx);
                    assert!(ws.surface.copy.is_some());
                    ws.command_in(Command::Paste, window, cx);
                    assert!(ws.surface.copy.is_none());
                })
                .unwrap();
            peer.expect_text(A, "copy mode text");
            cx.write_to_clipboard(mixed_clipboard("remote text"));
            workspace
                .update(cx, |ws, window, cx| {
                    ws.perform(Plan::Command { command: Command::Paste, block: Some(B.into()) }, window, cx).unwrap();
                })
                .unwrap();
            peer.expect_text(B, "remote text");
            peer.expect_quiet();
        },
    );
}
