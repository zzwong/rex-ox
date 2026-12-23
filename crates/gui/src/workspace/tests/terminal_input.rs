use super::*;

#[::core::prelude::v1::test]
fn paste_during_a_copy_mode_character_find_returns_to_live_output() {
    assert_copy_mode_input(
        "paste_during_a_copy_mode_character_find_returns_to_live_output",
        "block.method",
        json!({"block_id": "b1", "method": "write", "args": {"data": "paste once"}}),
        Some("paste once"),
        |ws, window, cx| {
            ws.on_key_down(
                &KeyDownEvent {
                    keystroke: Keystroke::parse("f").unwrap(),
                    is_held: false,
                    prefer_character_input: false,
                },
                window,
                cx,
            );
            assert!(ws.surface.copy.as_ref().unwrap().awaiting_find_char());
            ws.on_key_down(
                &KeyDownEvent {
                    keystroke: Keystroke::parse("ctrl-shift-v").unwrap(),
                    is_held: false,
                    prefer_character_input: false,
                },
                window,
                cx,
            );
        },
    );
}

#[::core::prelude::v1::test]
fn local_send_key_leaves_copy_mode_and_returns_to_live_output() {
    let key = rex_core::keys::RexKey::typed('j');
    assert_copy_mode_input(
        "local_send_key_leaves_copy_mode_and_returns_to_live_output",
        "client.key",
        json!({"key": key.to_json()}),
        None,
        |ws, window, cx| ws.command_in(Command::SendKey(key), window, cx),
    );
}

#[::core::prelude::v1::test]
fn remote_send_key_leaves_copy_mode_and_returns_to_live_output() {
    let key = rex_core::keys::RexKey::typed('j');
    assert_copy_mode_input(
        "remote_send_key_leaves_copy_mode_and_returns_to_live_output",
        "client.key",
        json!({"block_id": "b1", "key": key.to_json()}),
        None,
        |ws, window, cx| {
            let plan = crate::remote::Plan::Command { command: Command::SendKey(key), block: Some("b1".into()) };
            ws.perform(plan, window, cx).unwrap();
        },
    );
}

#[::core::prelude::v1::test]
fn terminal_key_release_follows_the_press() {
    check_terminal_key_tap("terminal_key_release_follows_the_press", Tap::Kitty);
}

#[::core::prelude::v1::test]
fn terminal_key_release_follows_a_mode_blocked_press_that_reaches_the_terminal() {
    check_terminal_key_tap("terminal_key_release_follows_a_mode_blocked_press_that_reaches_the_terminal", Tap::Blocked);
}

#[::core::prelude::v1::test]
fn terminal_key_release_is_dropped_with_its_press_behind_a_refused_write() {
    check_terminal_key_tap("terminal_key_release_is_dropped_with_its_press_behind_a_refused_write", Tap::Queued);
}

#[::core::prelude::v1::test]
fn terminal_key_release_after_a_dropped_press_is_not_sent() {
    check_terminal_key_tap("terminal_key_release_after_a_dropped_press_is_not_sent", Tap::Dropped);
}

#[::core::prelude::v1::test]
fn terminal_key_release_is_not_sent_without_report_events() {
    check_terminal_key_tap("terminal_key_release_is_not_sent_without_report_events", Tap::Legacy);
}

#[derive(PartialEq, Eq)]
enum Tap {
    Kitty,
    Blocked,
    Queued,
    Dropped,
    Legacy,
}

fn check_terminal_key_tap(name: &str, tap: Tap) {
    use futures::{SinkExt, StreamExt};
    use ghostty_vt::{Terminal, terminal::Options};
    use gpui_kit::KeyUpEvent;
    use tokio_tungstenite::tungstenite::Message;

    with_test_workspace(module_path!(), name, move |workspace, cx| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let (ctl, _events, mut peer) = rt.block_on(test_control_peer());
        let (report, mut reports) = mpsc::unbounded_channel();
        let refuse_write = matches!(tap, Tap::Queued | Tap::Dropped);
        let session = workspace
            .update(cx, |ws, window, cx| {
                bootstrap_test_control(ws, ctl.clone(), ctl.connection());
                let shown = ws.shown_id().to_owned();
                bootstrap_test_display(ws, &shown, ctl.connection());
                show_test_snapshot(ws, focused_pane_view("com.superlogical.terminal.shell"));
                mark_test_attached(ws);
                let input = TerminalInput::new(ctl.clone(), rt.handle().clone(), move |err| {
                    let _ = report.send(err);
                });
                if refuse_write {
                    input.write(ws.shown_id(), "b1", b"paste");
                }
                ws.input = Some(input);
                let mut terminal = Terminal::new(Options { cols: 20, rows: 3, max_scrollback: 100 }).unwrap();
                if tap != Tap::Legacy {
                    terminal.vt_write(b"\x1b[>11u");
                }
                install_test_mirror(ws, "b1", Pane::for_terminal(terminal).unwrap());
                if tap == Tap::Blocked {
                    ws.take_keymap(&json!({"modes":[{"name":"nav", "blocked":[["a"]]}]}));
                    ws.key_state.enter("nav", false);
                }
                ws.surface.focus.focus(window, cx);
                ws.shown_id().to_owned()
            })
            .unwrap();
        cx.update_window(workspace.into(), |_, window, cx| {
            window.draw(cx).clear(cx);
            terminal_keys::TEST_DOWN.set(Some(38));
            assert!(window.dispatch_keystroke(Keystroke::parse("a").unwrap(), cx));
            terminal_keys::TEST_DOWN.set(None);
        })
        .unwrap();
        if tap == Tap::Blocked {
            workspace
                .update(cx, |ws, _, _| {
                    let map = ws.server_keymap.as_ref().unwrap();
                    assert_eq!(map.held(&ws.key_state, |_| false), crate::server_keymap::Outcome::Blocked);
                })
                .unwrap();
        }
        let up = |cx: &mut App| {
            cx.update_window(workspace.into(), |_, window, cx| {
                let up =
                    |key: &'static str| PlatformInput::KeyUp(KeyUpEvent { keystroke: Keystroke::parse(key).unwrap() });
                terminal_keys::TEST_UP.set(Some((56, Modifiers::default())));
                window.dispatch_event(up("b"), cx);
                terminal_keys::TEST_UP.set(Some((38, Modifiers { control: true, ..Modifiers::default() })));
                window.dispatch_event(up("a"), cx);
                window.dispatch_event(up("a"), cx);
                terminal_keys::TEST_UP.set(None);
            })
            .unwrap();
        };
        if tap != Tap::Dropped {
            up(cx);
        }
        rt.block_on(async {
            let limit = Duration::from_secs(2);
            let quiet = Duration::from_millis(100);
            let request = tokio::time::timeout(limit, peer.next()).await.unwrap().unwrap().unwrap();
            let request: Value = serde_json::from_str(&request.into_text().unwrap()).unwrap();
            if refuse_write {
                assert_eq!(request["method"], "block.method");
                assert_eq!(request["payload"]["args"]["data"], "paste");
                assert!(tokio::time::timeout(quiet, peer.next()).await.is_err(), "input overtook the write");
                let reply = json!({"type":"response", "id":request["id"], "seq":0,
                        "error":{"code":"busy", "message":"write refused"}});
                peer.send(Message::text(reply.to_string())).await.unwrap();
                let report = tokio::time::timeout(limit, reports.recv()).await.unwrap().unwrap();
                assert!(report.contains("write refused"), "{report}");
                if tap == Tap::Dropped {
                    up(cx);
                }
            } else {
                let press = rex_core::keys::RexKey::typed('a');
                assert_eq!(request["method"], "client.key");
                assert_eq!(request["payload"], json!({"session_id":session, "key":press.to_json()}));
                assert!(tokio::time::timeout(quiet, peer.next()).await.is_err(), "release preceded press acceptance");
                let reply = json!({"type":"response", "id":request["id"], "seq":0, "payload":{}});
                peer.send(Message::text(reply.to_string())).await.unwrap();
                if tap != Tap::Legacy {
                    let msg = tokio::time::timeout(limit, peer.next()).await.expect("no release at mock peer");
                    let release: Value = serde_json::from_str(&msg.unwrap().unwrap().into_text().unwrap()).unwrap();
                    let key = rex_core::keys::RexKey { action: "release", ctrl: true, text: String::new(), ..press };
                    assert_eq!(release["method"], "client.key");
                    assert_eq!(release["payload"], json!({"session_id":session, "key":key.to_json()}));
                }
            }
            assert!(tokio::time::timeout(quiet, peer.next()).await.is_err(), "unexpected extra terminal input");
            ctl.close();
        });
    });
}

fn assert_copy_mode_input(
    name: &str,
    method: &'static str,
    mut payload: Value,
    clipboard: Option<&'static str>,
    send: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static,
) {
    use futures::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;

    with_test_workspace_using(module_path!(), name, clipboard.is_some(), move |workspace, cx| {
        if let Some(text) = clipboard {
            cx.write_to_clipboard(ClipboardItem::new_string(text.into()));
        }
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let (ctl, _events, peer) = rt.block_on(test_control_peer());
        workspace
            .update(cx, |ws, window, cx| {
                bootstrap_test_display(ws, "fixture", ctl.connection());
                payload["session_id"] = json!(ws.shown_id());
                bootstrap_test_control(ws, ctl.clone(), ctl.connection());
                ws.input = Some(TerminalInput::new(ctl.clone(), rt.handle().clone(), |err| panic!("{err}")));
                enter_scrolled_copy_mode(ws, window, cx);
                send(ws, window, cx);
                assert!(ws.surface.copy.is_none());
                assert!(ws.terminals.get("b1").unwrap().pane.scrolled().is_none());
            })
            .unwrap();
        rt.block_on(async {
            let mut peer = peer;
            let request = tokio::time::timeout(Duration::from_secs(5), peer.next()).await.unwrap();
            let request: Value = serde_json::from_str(&request.unwrap().unwrap().into_text().unwrap()).unwrap();
            assert_eq!(request["method"], method);
            assert_eq!(request["payload"], payload);
            let reply = json!({"type": "response", "id": request["id"], "payload": {}});
            peer.send(Message::text(reply.to_string())).await.unwrap();
            assert!(tokio::time::timeout(Duration::from_millis(100), peer.next()).await.is_err());
            ctl.close();
        });
    });
}
