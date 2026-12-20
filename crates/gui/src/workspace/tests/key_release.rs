use super::*;
use crate::workspace::pane_focus::FocusCall;
use futures::{SinkExt, StreamExt};
use ghostty_vt::{Terminal, terminal::Options};
use rex_core::{focus_direction::Direction, session::FocusRequest};
use tokio_tungstenite::tungstenite::Message;

fn install_input(workspace: WindowHandle<Workspace>, cx: &mut App, ctl: &Control, rt: &Handle) {
    workspace
        .update(cx, |ws, window, cx| {
            let mut view = focused_pane_view("com.superlogical.terminal.shell");
            view["windows"][0]["layers"][0]["blocks"] = json!([
                {"block_id":"b1", "flavor":"com.superlogical.terminal.shell"},
                {"block_id":"b2", "flavor":"com.superlogical.terminal.shell"},
            ]);
            let shown = ws.shown_id().to_owned();
            bootstrap_test_display(ws, &shown, ctl.connection());
            show_test_snapshot(ws, view);
            mark_test_attached(ws);
            bootstrap_test_control(ws, ctl.clone(), ctl.connection());
            ws.attachments = Some(Attachments::new(ctl.clone(), ctl.connection(), ws.shown_id().to_owned()));
            ws.input = Some(TerminalInput::new(ctl.clone(), rt.clone(), |_| {}));
            for block in ["b1", "b2"] {
                let mut terminal = Terminal::new(Options { cols: 20, rows: 3, max_scrollback: 100 }).unwrap();
                terminal.vt_write(b"\x1b[>11u");
                install_test_mirror(ws, block, Pane::for_terminal(terminal).unwrap());
            }
            ws.surface.focus.focus(window, cx);
        })
        .unwrap();
}

fn key(workspace: WindowHandle<Workspace>, cx: &mut App, name: &'static str, code: u32, action: &str) {
    cx.update_window(workspace.into(), |_, window, cx| {
        window.draw(cx).clear(cx);
        let keystroke = Keystroke::parse(name).unwrap();
        if action == "release" {
            terminal_keys::TEST_UP.set(Some((code, Modifiers::default())));
            window.dispatch_event(PlatformInput::KeyUp(KeyUpEvent { keystroke }), cx);
            terminal_keys::TEST_UP.set(None);
        } else {
            terminal_keys::TEST_DOWN.set(Some(code));
            window.dispatch_event(
                PlatformInput::KeyDown(KeyDownEvent {
                    keystroke,
                    is_held: action == "repeat",
                    prefer_character_input: false,
                }),
                cx,
            );
            terminal_keys::TEST_DOWN.set(None);
        }
    })
    .unwrap();
}

async fn request(peer: &mut TestPeer) -> Value {
    let message = tokio::time::timeout(Duration::from_secs(2), peer.next())
        .await
        .expect("no request at mock peer")
        .unwrap()
        .unwrap();
    serde_json::from_str(&message.into_text().unwrap()).unwrap()
}

async fn quiet(peer: &mut TestPeer) {
    let unexpected = tokio::time::timeout(Duration::from_millis(100), peer.next()).await;
    assert!(unexpected.is_err(), "unexpected input: {unexpected:?}");
}

async fn expect_key(peer: &mut TestPeer, name: &str, action: &str) -> Value {
    let request = request(peer).await;
    assert_eq!(request["method"], "client.key");
    assert!(request["payload"].get("block_id").is_none(), "key must follow server focus");
    assert_eq!(request["payload"]["key"]["key"], name);
    assert_eq!(request["payload"]["key"]["action"], action);
    request
}

async fn answer(peer: &mut TestPeer, request: &Value, payload: Value) {
    peer.send(Message::text(json!({"type":"response", "id":request["id"], "seq":0, "payload":payload}).to_string()))
        .await
        .unwrap();
}

fn focus_pane(ws: WindowHandle<Workspace>, cx: &mut App, block: &str) {
    ws.update(cx, |ws, _, _| {
        ws.show_session(ws.shown_id().to_owned(), SessionTarget::ExactPane(block.into()));
        let mut snapshot = ws.snapshot().raw().clone();
        snapshot["windows"][0]["focused_block_id"] = json!(block);
        show_test_snapshot(ws, snapshot);
        assert_eq!(ws.focused_block().as_deref(), Some(block));
    })
    .unwrap();
}

async fn expect_focus(peer: &mut TestPeer, block: &str) -> Value {
    let focus = request(peer).await;
    assert_eq!(focus["method"], "session.focus_block");
    assert_eq!(focus["payload"]["block_id"], block);
    focus
}

#[::core::prelude::v1::test]
fn announced_view_keeps_the_release_for_a_confirmed_press() {
    held_across_refresh("announced_view_keeps_the_release_for_a_confirmed_press", false, false);
}

#[::core::prelude::v1::test]
fn announced_view_keeps_a_release_waiting_for_its_press() {
    held_across_refresh("announced_view_keeps_a_release_waiting_for_its_press", true, false);
}

#[::core::prelude::v1::test]
fn announced_view_does_not_release_a_server_binding() {
    held_across_refresh("announced_view_does_not_release_a_server_binding", true, true);
}

fn held_across_refresh(name: &str, pending: bool, handled: bool) {
    with_test_workspace(module_path!(), name, move |ws, cx| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let (ctl, _, mut peer) = rt.block_on(test_control_peer());
        ws.update(cx, |ws, _, _| {
            ws.rt = rt.handle().clone();
            show_test_session(ws, "fixture-session");
        })
        .unwrap();
        install_input(ws, cx, &ctl, rt.handle());
        key(ws, cx, "f5", 71, "press");
        let press = rt.block_on(expect_key(&mut peer, "f5", "press"));
        if pending {
            key(ws, cx, "f5", 71, "release");
        } else {
            rt.block_on(async {
                answer(&mut peer, &press, json!({"handled":false})).await;
                quiet(&mut peer).await;
            });
        }
        ws.update(cx, |ws, _, _| {
            ws.displayed.announce("fixture-session", 2);
            ws.refresh_announced_view();
        })
        .unwrap();
        let read = rt.block_on(request(&mut peer));
        assert_eq!(read["method"], "session.view");
        if pending {
            rt.block_on(answer(&mut peer, &press, json!({"handled":handled})));
        } else {
            key(ws, cx, "f5", 71, "release");
        }
        rt.block_on(async {
            if !handled {
                let release = request(&mut peer).await;
                assert_eq!(release["method"], "client.key");
                assert_eq!(release["payload"]["block_id"], "b1");
                assert_eq!(release["payload"]["key"]["key"], "f5");
                assert_eq!(release["payload"]["key"]["action"], "release");
                answer(&mut peer, &release, json!({})).await;
            }
            quiet(&mut peer).await;
        });
        ctl.close();
    });
}

#[::core::prelude::v1::test]
fn announced_view_does_not_start_a_repeat_in_another_pane() {
    let name = "announced_view_does_not_start_a_repeat_in_another_pane";
    with_test_workspace(module_path!(), name, |ws, cx| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let (ctl, _, mut peer) = rt.block_on(test_control_peer());
        ws.update(cx, |ws, _, _| {
            ws.rt = rt.handle().clone();
            show_test_session(ws, "fixture-session");
        })
        .unwrap();
        install_input(ws, cx, &ctl, rt.handle());
        ws.update(cx, |ws, _, _| {
            feed_test_terminal(ws, "b1", b"\x1b[<u");
            assert!(!ws.reports_key_releases("b1"));
        })
        .unwrap();
        key(ws, cx, "f5", 71, "press");
        rt.block_on(async {
            let press = expect_key(&mut peer, "f5", "press").await;
            answer(&mut peer, &press, json!({"handled":false})).await;
        });
        ws.update(cx, |ws, _, _| {
            ws.displayed.announce("fixture-session", 2);
            ws.refresh_announced_view();
            let mut view = ws.snapshot().raw().clone();
            view["revision"] = json!(2);
            view["windows"][0]["focused_block_id"] = json!("b2");
            ws.theme_delivery.suspend();
            seed_test_terminal_follower(ws, "b2");
            ws.on_view(view);
            assert_eq!(ws.stage_focused_block(), Some("b2"));
        })
        .unwrap();
        key(ws, cx, "f5", 71, "repeat");
        key(ws, cx, "f5", 71, "release");
        rt.block_on(quiet(&mut peer));
        ctl.close();
    });
}

#[::core::prelude::v1::test]
fn quick_held_and_released_keys_cross_attachment_in_order() {
    quick_attach_keys("quick_held_and_released_keys_cross_attachment_in_order", "shown", "original", false);
}

#[::core::prelude::v1::test]
fn quick_reopen_pairs_releases_before_and_after_the_first_snapshot() {
    quick_attach_keys("quick_reopen_pairs_releases_before_and_after_the_first_snapshot", "shown", "original", true);
}

#[::core::prelude::v1::test]
fn quick_missing_original_tab_discards_keys_before_enter() {
    quick_attach_keys("quick_missing_original_tab_discards_keys_before_enter", "shown", "replacement", false);
}

#[::core::prelude::v1::test]
fn quick_replacement_session_with_the_same_tab_id_discards_keys() {
    quick_attach_keys("quick_replacement_session_with_the_same_tab_id_discards_keys", "new", "original", false);
}

fn quick_attach_keys(name: &str, session: &'static str, tab: &'static str, late_snapshot: bool) {
    with_test_workspace(module_path!(), name, move |handle, cx| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let (ctl, events, mut peer) = rt.block_on(test_control_peer());
        handle
            .update(cx, |ws, window, cx| {
                quick_session::load_target(ws.endpoint())
                    .unwrap()
                    .remember_attached("shown", Some("original"))
                    .unwrap();
                ws.start_opening(Opening::QuickTerminal);
                ws.surface.focus.focus(window, cx);
            })
            .unwrap();
        key(handle, cx, "enter", 36, "press");
        key(handle, cx, "enter", 36, "release");
        key(handle, cx, "f5", 71, "press");
        key(handle, cx, "f5", 71, "repeat");
        let replaced = session != "shown" || tab != "original";
        handle
            .update(cx, |ws, _, cx| {
                let pending = ws.pending_attach.as_ref().unwrap();
                assert!(!pending.quick_keys.is_empty());
                let id = pending.active_id().unwrap();
                ws.rt = rt.handle().clone();
                if late_snapshot {
                    assert!(ws.terminals.iter().next().is_none());
                } else {
                    let mut terminal = Terminal::new(Options { cols: 20, rows: 3, max_scrollback: 100 }).unwrap();
                    terminal.vt_write(b"\x1b[>11u");
                    install_test_mirror(ws, "left", Pane::for_terminal(terminal).unwrap());
                }
                let view = json!({"session_id":session, "revision":1, "active_window_id":tab, "windows":[
                    {"window_id":tab, "focused_block_id":"left", "layers":[{"kind":"tiled",
                        "layout":{"block_id":"left"}, "blocks":[{"block_id":"left"}]}]}
                ]});
                let attachment = Attachment {
                    quick: Some(quick_session::load_target(ws.endpoint()).unwrap()),
                    connection: ctl.connection(),
                    ctl,
                    events,
                    session_id: session.into(),
                    view,
                    sessions: vec![],
                    seq: 0,
                    list_at: Instant::now(),
                    instance_id: None,
                };
                ws.on_msg(Msg::Attached { id, attachment, notice: None, attach_outcome: None }, cx);
                assert_eq!(ws.main_tab_id(), Some(tab));
                if late_snapshot {
                    assert!(ws.terminals.get("left").is_none());
                    let from = ws.terminals.test_follower("left");
                    ws.on_data(from.data(DataMsg::Open { block: "left".into(), nonce: 1 }), std::convert::identity);
                    feed_test_terminal(ws, "left", &test_terminal_snapshot(20, 3, b"\x1b[>11u"));
                    assert!(ws.reports_key_releases("left"));
                }
                assert!(!ws.surface.held_terminal_keys.contains_key(&36));
                assert_eq!(ws.surface.held_terminal_keys.contains_key(&71), !replaced);
            })
            .unwrap();
        key(handle, cx, "f5", 71, "repeat");
        key(handle, cx, "f5", 71, "release");
        handle
            .update(cx, |ws, _, cx| {
                assert!(ws.surface.held_terminal_keys.is_empty());
                // A fresh key is a fence: no buffered input may precede it on a replacement.
                ws.send_key(rex_core::keys::RexKey::typed('z'), cx);
            })
            .unwrap();
        let mut sent = Vec::new();
        rt.block_on(async {
            loop {
                let rpc = request(&mut peer).await;
                answer(&mut peer, &rpc, json!({"handled":false})).await;
                if rpc["method"] != "client.key" {
                    continue;
                }
                assert_eq!(rpc["payload"]["block_id"], "left");
                let key = &rpc["payload"]["key"];
                if key["text"] == "z" {
                    break;
                }
                sent.push(format!("{}:{}", key["key"].as_str().unwrap(), key["action"].as_str().unwrap()));
            }
        });
        if replaced {
            assert!(sent.is_empty(), "{sent:?}");
            assert!(handle.read(cx).unwrap().toast.as_ref().is_some_and(|t| t.text.contains("discarded")));
        } else {
            assert_eq!(sent, ["enter:press", "enter:release", "f5:press", "f5:repeat", "f5:repeat", "f5:release"]);
        }
    });
}

#[::core::prelude::v1::test]
fn same_key_repress_in_another_pane_waits_for_its_release() {
    with_test_workspace(module_path!(), "same_key_repress_in_another_pane_waits_for_its_release", |ws, cx| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let (ctl, _, mut peer) = rt.block_on(test_control_peer());
        install_input(ws, cx, &ctl, rt.handle());
        key(ws, cx, "f5", 71, "press");
        let first = rt.block_on(expect_key(&mut peer, "f5", "press"));
        key(ws, cx, "f5", 71, "release");
        focus_pane(ws, cx, "b2");
        let focus = rt.block_on(expect_focus(&mut peer, "b2"));
        key(ws, cx, "f5", 71, "press");
        rt.block_on(async {
            answer(&mut peer, &focus, json!({})).await;
            answer(&mut peer, &first, json!({"handled":false})).await;
            let release = expect_key(&mut peer, "f5", "release").await;
            let second = expect_key(&mut peer, "f5", "press").await;
            answer(&mut peer, &release, json!({})).await;
            answer(&mut peer, &second, json!({"handled":false})).await;
        });
        key(ws, cx, "f5", 71, "release");
        rt.block_on(async {
            expect_key(&mut peer, "f5", "release").await;
            quiet(&mut peer).await;
            ctl.close();
        });
    });
}

#[::core::prelude::v1::test]
fn repeat_cannot_overtake_a_repress_waiting_in_another_pane() {
    with_test_workspace(module_path!(), "repeat_cannot_overtake_a_repress_waiting_in_another_pane", |ws, cx| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let (ctl, _, mut peer) = rt.block_on(test_control_peer());
        install_input(ws, cx, &ctl, rt.handle());
        key(ws, cx, "f5", 71, "press");
        let first = rt.block_on(expect_key(&mut peer, "f5", "press"));
        key(ws, cx, "f5", 71, "release");
        focus_pane(ws, cx, "b2");
        let right = rt.block_on(expect_focus(&mut peer, "b2"));
        key(ws, cx, "f5", 71, "press");
        focus_pane(ws, cx, "b1");
        let left = rt.block_on(expect_focus(&mut peer, "b1"));
        key(ws, cx, "f5", 71, "repeat");
        key(ws, cx, "f5", 71, "release");
        rt.block_on(async {
            answer(&mut peer, &right, json!({})).await;
            answer(&mut peer, &left, json!({})).await;
            quiet(&mut peer).await;
            answer(&mut peer, &first, json!({})).await;
            for action in ["release", "press", "repeat", "release"] {
                let event = expect_key(&mut peer, "f5", action).await;
                answer(&mut peer, &event, json!({})).await;
            }
            quiet(&mut peer).await;
            ctl.close();
        });
    });
}

#[::core::prelude::v1::test]
fn repeat_and_release_stay_together_when_the_new_pane_is_writing() {
    with_test_workspace(module_path!(), "repeat_and_release_stay_together_when_the_new_pane_is_writing", |ws, cx| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let (ctl, _, mut peer) = rt.block_on(test_control_peer());
        ws.update(cx, |ws, _, _| show_test_session(ws, "fixture-session")).unwrap();
        install_input(ws, cx, &ctl, rt.handle());
        key(ws, cx, "f5", 71, "press");
        rt.block_on(async {
            let press = expect_key(&mut peer, "f5", "press").await;
            answer(&mut peer, &press, json!({})).await;
        });
        focus_pane(ws, cx, "b2");
        rt.block_on(async {
            let focus = expect_focus(&mut peer, "b2").await;
            answer(&mut peer, &focus, json!({})).await;
        });
        ws.update(cx, |ws, _, cx| ws.paste_into("b2", "paste".into(), cx)).unwrap();
        let paste = rt.block_on(request(&mut peer));
        assert_eq!(paste["method"], "block.method");
        assert_eq!(paste["payload"]["session_id"], "fixture-session");
        assert_eq!(paste["payload"]["block_id"], "b2");
        key(ws, cx, "f5", 71, "repeat");
        key(ws, cx, "f5", 71, "release");
        rt.block_on(async {
            for action in ["repeat", "release"] {
                let event = expect_key(&mut peer, "f5", action).await;
                answer(&mut peer, &event, json!({})).await;
            }
            answer(&mut peer, &paste, json!({})).await;
            quiet(&mut peer).await;
            ctl.close();
        });
    });
}

#[::core::prelude::v1::test]
fn closing_a_workspace_drops_its_pending_release() {
    with_test_workspace(module_path!(), "closing_a_workspace_drops_its_pending_release", |first, cx| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let background = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let listener = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
        let (first_ctl, _, mut first_peer) = rt.block_on(connect_test_peer(&listener));
        let (second_ctl, _, mut second_peer) = rt.block_on(connect_test_peer(&listener));
        let second = cx
            .open_window_sync(WindowOptions::default(), |window, cx| {
                cx.new(|cx| {
                    let mut ws = Workspace::build_base(
                        background.handle().clone(),
                        "fixture".into(),
                        "fixture".into(),
                        Default::default(),
                        None,
                        false,
                        window,
                        cx,
                    );
                    ws.motion = Style::Off;
                    ws
                })
            })
            .unwrap();
        for (ws, ctl) in [(first, &first_ctl), (second, &second_ctl)] {
            ws.update(cx, |ws, _, _| show_test_session(ws, "fixture-session")).unwrap();
            install_input(ws, cx, ctl, rt.handle());
        }
        key(first, cx, "f5", 71, "press");
        let first_press = rt.block_on(expect_key(&mut first_peer, "f5", "press"));
        key(first, cx, "f5", 71, "release");
        first.update(cx, |_, window, _| window.remove_window()).unwrap();
        assert!(first.update(cx, |_, _, _| ()).is_err());
        key(second, cx, "f5", 71, "press");
        rt.block_on(async {
            let second_press = expect_key(&mut second_peer, "f5", "press").await;
            assert_eq!(first_press["payload"]["session_id"], "fixture-session");
            assert_eq!(second_press["payload"]["session_id"], "fixture-session");
            answer(&mut second_peer, &second_press, json!({})).await;
            answer(&mut first_peer, &first_press, json!({})).await;
            quiet(&mut first_peer).await;
            first_ctl.close();
        });
        key(second, cx, "f5", 71, "release");
        rt.block_on(async {
            let release = expect_key(&mut second_peer, "f5", "release").await;
            answer(&mut second_peer, &release, json!({})).await;
            quiet(&mut second_peer).await;
            second_ctl.close();
        });
    });
}

#[::core::prelude::v1::test]
fn logical_lua_forward_does_not_arm_a_release() {
    check_handled_press("logical_lua_forward_does_not_arm_a_release", true);
}

#[::core::prelude::v1::test]
fn press_handled_by_the_server_drops_its_release() {
    check_handled_press("press_handled_by_the_server_drops_its_release", false);
}

fn check_handled_press(name: &'static str, known_binding: bool) {
    with_test_workspace(module_path!(), name, move |ws, cx| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let (ctl, _, mut peer) = rt.block_on(test_control_peer());
        install_input(ws, cx, &ctl, rt.handle());
        if known_binding {
            ws.update(cx, |ws, _, _| {
                ws.take_keymap(&json!({"bindings":[{"keys":["f5"],"action":"client.key.forward"}]}));
            })
            .unwrap();
        }
        key(ws, cx, "f5", 71, "press");
        key(ws, cx, "f5", 71, "release");
        rt.block_on(async {
            let press = expect_key(&mut peer, "f5", "press").await;
            // Only the unknown binding relies on the server's handled bit.
            answer(&mut peer, &press, json!({"handled": !known_binding})).await;
            quiet(&mut peer).await;
            ctl.close();
        });
    });
}

#[::core::prelude::v1::test]
fn early_key_requires_client_continuity_before_back() {
    with_test_workspace(module_path!(), "early_key_requires_client_continuity_before_back", |ws, cx| {
        for resumed in [true, false] {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            let listener = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
            let (ctl, mut events, peer) = rt.block_on(connect_test_peer(&listener));
            let (tx, mut reports) = mpsc::unbounded_channel();
            ws.update(cx, |ws, _, _| {
                install_test_terminal_control(ws, ctl.clone(), rt.handle().clone(), move |notice| {
                    let _ = tx.send(notice);
                });
            })
            .unwrap();
            drop(peer);
            let mut peer = rt.block_on(async {
                let lost = tokio::time::timeout(Duration::from_secs(2), events.recv()).await.unwrap();
                assert!(matches!(lost, Some(control::Event::Lost(_))));
                let peer = accept_test_peer(&listener, resumed).await;
                let back = tokio::time::timeout(Duration::from_secs(2), events.recv()).await.unwrap();
                assert!(matches!(back, Some(control::Event::Back { connection: 2, resumed: r, .. }) if r == resumed));
                peer
            });
            let key = rex_core::keys::RexKey::named("f9");
            ws.update(cx, |ws, _, cx| {
                assert_eq!(ws.accepted_epoch(), 1);
                assert_eq!(ws.last_direct_epoch(), 1);
                assert_eq!(ws.shown_id(), "fixture");
                assert_eq!(ws.focused_block().as_deref(), Some("b1"));
                assert!(ws.pending_pane_focus().is_none() && !ws.focus_order.pending(1));
                ws.send_key(key.clone(), cx);
            })
            .unwrap();
            rt.block_on(async {
                if resumed {
                    let press = expect_key(&mut peer, "f9", "press").await;
                    assert_eq!(press["payload"], json!({"session_id": "fixture", "key": key.to_json()}));
                    answer(&mut peer, &press, json!({"handled":false})).await;
                } else {
                    assert_eq!(reports.try_recv().unwrap(), rex_core::input::KEY_NOT_SENT);
                }
                quiet(&mut peer).await;
                assert!(reports.try_recv().is_err());
                ctl.close();
            });
        }
    });
}

#[::core::prelude::v1::test]
fn a_replacement_connection_cannot_receive_keys_for_the_old_attachment() {
    with_test_workspace(
        module_path!(),
        "a_replacement_connection_cannot_receive_keys_for_the_old_attachment",
        |ws, cx| {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            let listener = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
            let (ctl, mut events, peer) = rt.block_on(connect_test_peer(&listener));
            install_input(ws, cx, &ctl, rt.handle());
            drop(peer);
            let mut peer = rt.block_on(async {
                assert!(matches!(events.recv().await, Some(control::Event::Lost(_))));
                let peer = accept_test_peer(&listener, false).await;
                assert!(matches!(events.recv().await, Some(control::Event::Back { resumed: false, .. })));
                peer
            });
            let (tx, mut reports) = mpsc::unbounded_channel();
            ws.update(cx, |ws, _, cx| {
                crate::workspace::tests::accept_test_terminal_generation(ws, false);
                ws.input = Some(TerminalInput::new(ctl.clone(), rt.handle().clone(), move |notice| {
                    let _ = tx.send(notice);
                }));
                ws.send_key(rex_core::keys::RexKey::typed('x'), cx);
                ws.send_key_after_relative_focus(rex_core::keys::RexKey::typed('y'), &[], None);
            })
            .unwrap();
            for _ in 0..2 {
                assert_eq!(reports.try_recv().unwrap(), rex_core::input::KEY_NOT_SENT);
            }
            rt.block_on(quiet(&mut peer));
            ctl.close();
        },
    );
}

#[::core::prelude::v1::test]
fn back_keeps_a_press_already_accepted_on_the_resumed_connection() {
    with_test_workspace(module_path!(), "back_keeps_a_press_already_accepted_on_the_resumed_connection", |ws, cx| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let listener = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
        let (ctl, mut events, mut peer) = rt.block_on(connect_test_peer(&listener));
        install_input(ws, cx, &ctl, rt.handle());
        key(ws, cx, "f5", 71, "press");
        let (tx, mut old_worker) = ordered_queue::channel();
        let (report, mut reports) = mpsc::unbounded_channel();
        ws.update(cx, |ws, _, _| {
            ws.input = Some(TerminalInput::new(ctl.clone(), rt.handle().clone(), move |notice| {
                let _ = report.send(notice);
            }));
            let focus = ws.expect_pane_focus(None, None);
            let call =
                FocusCall::select(ws.shown_id(), FocusRequest::Direction { direction: Direction::Right, wrap: false });
            ws.focus_order.queue(&tx, 1, call, Some(focus), false);
            ws.ordered_tx = Some(tx);
        })
        .unwrap();
        let (lost, back, mut peer) = rt.block_on(async {
            let press = expect_key(&mut peer, "f5", "press").await;
            answer(&mut peer, &press, json!({"handled":false})).await;
            drop(peer);
            let lost = tokio::time::timeout(Duration::from_secs(2), events.recv()).await.unwrap().unwrap();
            assert!(matches!(lost, control::Event::Lost(_)));
            let peer = accept_test_peer(&listener, true).await;
            let back = tokio::time::timeout(Duration::from_secs(2), events.recv()).await.unwrap().unwrap();
            assert!(matches!(back, control::Event::Back { resumed: true, .. }));
            (lost, back, peer)
        });
        key(ws, cx, "f7", 73, "press");
        rt.block_on(quiet(&mut peer));
        assert_eq!(reports.try_recv().unwrap(), rex_core::input::KEY_NOT_SENT);
        assert!(matches!(old_worker.try_recv(), Ok(Ordered::Focus { connection: 1, .. })));
        assert!(old_worker.try_recv().is_err(), "refused key must not remain queued");
        key(ws, cx, "f9", 75, "press");
        rt.block_on(async {
            let press = expect_key(&mut peer, "f9", "press").await;
            answer(&mut peer, &press, json!({"handled":false})).await;
        });
        ws.update(cx, |ws, window, cx| {
            ws.on_event(lost, window, cx);
            ws.on_event(back, window, cx);
        })
        .unwrap();
        key(ws, cx, "f5", 71, "release");
        key(ws, cx, "f9", 75, "release");
        rt.block_on(async {
            expect_key(&mut peer, "f9", "release").await;
            quiet(&mut peer).await;
        });

        let (tx, mut worker) = ordered_queue::channel();
        let _pending = ws
            .update(cx, |ws, _, _| {
                assert_eq!(ws.last_direct_epoch(), 1);
                assert_eq!(ws.accepted_epoch(), 2);
                ws.ordered_tx = Some(tx);
                // Keep focus on the ordered worker rather than taking its immediate path.
                let pending = ws.focus_order.track(2);
                ws.submit_focus(FocusRequest::Direction { direction: Direction::Right, wrap: true });
                pending
            })
            .unwrap();
        key(ws, cx, "f6", 72, "press");
        let Ordered::Focus { connection, call, sent, .. } = worker.try_recv().unwrap() else {
            panic!("expected relative focus first");
        };
        assert_eq!(connection, 2);
        let Ordered::KeyAfterFocus { key, sent: key_sent, .. } = worker.try_recv().expect("key must wait for focus")
        else {
            panic!("expected key after focus");
        };
        rt.block_on(async {
            quiet(&mut peer).await;
            let answer_future = ctl.request_on_connection(connection, call.method(), call.into_payload());
            let _ = sent.send(());
            let focus = request(&mut peer).await;
            assert_eq!(focus["method"], "session.focus_direction");
            answer(&mut peer, &focus, json!({"revision":2})).await;
            answer_future.await.unwrap();
            key.send().await;
            let _ = key_sent.send(());
            let press = expect_key(&mut peer, "f6", "press").await;
            answer(&mut peer, &press, json!({"handled":false})).await;
            quiet(&mut peer).await;
            ctl.close();
        });
    });
}

fn with_click_peer(
    name: &str,
    short_deadline: bool,
    test: impl FnOnce(WindowHandle<Workspace>, &mut App, &tokio::runtime::Runtime, TestPeer) + 'static,
) {
    with_test_workspace(module_path!(), name, move |workspace, cx| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let (ctl, _, peer) = rt.block_on(test_control_peer());
        let ctl = if short_deadline { ctl.with_short_reply_deadline() } else { ctl };
        workspace
            .update(cx, |ws, _, _| {
                ws.rt = rt.handle().clone();
                show_test_session(ws, "fixture-session");
            })
            .unwrap();
        install_input(workspace, cx, &ctl, rt.handle());
        workspace.update(cx, |ws, _, _| drop(start_ordered_worker(ws, &rt))).unwrap();
        test(workspace, cx, &rt, peer);
        ctl.close();
    });
}

#[::core::prelude::v1::test]
fn refused_click_discards_enter_after_paste_but_keeps_addressed_input_and_earlier_release() {
    use rex_core::{input::PhysicalKey, keys::RexKey};
    let name = "refused_click_discards_enter_after_paste_but_keeps_addressed_input_and_earlier_release";
    with_click_peer(name, false, |workspace, cx, rt, mut peer| {
        key(workspace, cx, "f5", 71, "press");
        rt.block_on(async {
            let press = expect_key(&mut peer, "f5", "press").await;
            answer(&mut peer, &press, json!({"handled":false})).await;
        });
        workspace
            .update(cx, |ws, _, cx| {
                ws.focus_pane("b2", cx);
                ws.queue_pane_paste(None, image_paste::PasteContent::Text("only for b2".into()), cx);
                let physical = PhysicalKey { code: 36, pair_release: true };
                ws.send_key_with_prefix(RexKey::named("enter"), &[], Some(physical), cx);
                ws.send_key_with_prefix(RexKey { action: "repeat", ..RexKey::named("enter") }, &[], Some(physical), cx);
                ws.release_terminal_key_code(36, Modifiers::default());
                ws.send_remote_key(RexKey::named("escape"), Some("b1"), cx);
                ws.release_terminal_key_code(71, Modifiers::default());
                ws.call_ordered("fixture.after-keys", json!({}));
            })
            .unwrap();
        rt.block_on(async {
            let focus = expect_focus(&mut peer, "b2").await;
            creation_tests::answer(&mut peer, &focus, json!({"error":{"code":"refused","message":"fixture"}})).await;
            let addressed = request(&mut peer).await;
            assert_eq!(addressed["payload"]["block_id"], "b1", "{addressed}");
            assert_eq!(addressed["payload"]["key"], RexKey::named("escape").to_json());
            answer(&mut peer, &addressed, json!({})).await;
            let release = expect_key(&mut peer, "f5", "release").await;
            answer(&mut peer, &release, json!({})).await;
            let barrier = request(&mut peer).await;
            assert_eq!(barrier["method"], "fixture.after-keys");
            answer(&mut peer, &barrier, json!({})).await;
        });
        workspace
            .update(cx, |ws, _, cx| {
                assert_eq!(ws.focused_block().as_deref(), Some("b1"));
                ws.send_key(RexKey::named("enter"), cx);
            })
            .unwrap();
        rt.block_on(async {
            let fresh = expect_key(&mut peer, "enter", "press").await;
            answer(&mut peer, &fresh, json!({})).await;
            quiet(&mut peer).await;
        });
    });
}

#[::core::prelude::v1::test]
fn unanswered_click_discards_keys_without_a_paste_or_view() {
    use rex_core::keys::RexKey;
    let name = "unanswered_click_discards_keys_without_a_paste_or_view";
    with_click_peer(name, true, |workspace, cx, rt, mut peer| {
        workspace
            .update(cx, |ws, _, cx| {
                ws.focus_pane("b2", cx);
                ws.send_key(RexKey::typed('x'), cx);
                ws.send_key(RexKey::named("enter"), cx);
                ws.submit_focus(FocusRequest::NextPane { wrap: false });
                ws.send_key(RexKey::named("f7"), cx);
                ws.call_ordered("fixture.after-keys", json!({}));
            })
            .unwrap();
        rt.block_on(async {
            let _unanswered = expect_focus(&mut peer, "b2").await;
            let next = request(&mut peer).await;
            assert_eq!(next["method"], "session.focus_next_pane", "{next}");
            answer(&mut peer, &next, json!({"revision": 3})).await;
            let press = expect_key(&mut peer, "f7", "press").await;
            answer(&mut peer, &press, json!({})).await;
            let barrier = request(&mut peer).await;
            assert_eq!(barrier["method"], "fixture.after-keys");
            answer(&mut peer, &barrier, json!({})).await;
            quiet(&mut peer).await;
        });
    });
}

#[::core::prelude::v1::test]
fn clicked_pane_keeps_its_press_through_an_early_view_announcement() {
    clicked_press_across_refresh("clicked_pane_keeps_its_press_through_an_early_view_announcement", true);
}

#[::core::prelude::v1::test]
fn clicked_pane_keeps_its_release_after_an_acknowledged_press() {
    clicked_press_across_refresh("clicked_pane_keeps_its_release_after_an_acknowledged_press", false);
}

fn clicked_press_across_refresh(name: &str, early: bool) {
    with_click_peer(name, false, move |workspace, cx, rt, mut peer| {
        workspace.update(cx, |ws, _, cx| ws.focus_pane("b2", cx)).unwrap();
        key(workspace, cx, "f5", 71, "press");
        let click = rt.block_on(expect_focus(&mut peer, "b2"));
        let announce = |cx: &mut App, peer: &mut TestPeer| {
            workspace
                .update(cx, |ws, _, _| {
                    ws.displayed.announce("fixture-session", 2);
                    ws.refresh_announced_view();
                })
                .unwrap();
            let read = rt.block_on(request(peer));
            assert_eq!(read["method"], "session.view");
        };
        if early {
            announce(cx, &mut peer);
        }
        rt.block_on(async {
            answer(&mut peer, &click, json!({"revision":2})).await;
            let press = request(&mut peer).await;
            assert_eq!(press["method"], "client.key");
            assert_eq!(press["payload"]["key"]["action"], "press");
            assert_eq!(press["payload"]["block_id"], "b2");
            answer(&mut peer, &press, json!({"handled":false})).await;
            quiet(&mut peer).await;
        });
        if !early {
            announce(cx, &mut peer);
        }
        key(workspace, cx, "f5", 71, "release");
        rt.block_on(async {
            let release = request(&mut peer).await;
            assert_eq!(release["method"], "client.key");
            assert_eq!(release["payload"]["key"]["action"], "release");
            assert_eq!(release["payload"]["block_id"], "b2");
            answer(&mut peer, &release, json!({})).await;
            quiet(&mut peer).await;
        });
    });
}

#[::core::prelude::v1::test]
fn refused_click_stops_enter_auto_repeat_without_key_release_reports() {
    refused_held_enter("refused_click_stops_enter_auto_repeat_without_key_release_reports", false, false);
}

#[::core::prelude::v1::test]
fn clicking_back_does_not_retarget_held_enter_before_refusal() {
    refused_held_enter("clicking_back_does_not_retarget_held_enter_before_refusal", true, false);
}

#[::core::prelude::v1::test]
fn clicking_back_does_not_revive_a_cancelled_kitty_press() {
    refused_held_enter("clicking_back_does_not_revive_a_cancelled_kitty_press", true, true);
}

fn refused_held_enter(name: &str, click_back: bool, reports_releases: bool) {
    with_click_peer(name, false, move |workspace, cx, rt, mut peer| {
        workspace
            .update(cx, |ws, _, cx| {
                if !reports_releases {
                    for pane in ["b1", "b2"] {
                        feed_test_terminal(ws, pane, b"\x1b[<u");
                        assert!(!ws.reports_key_releases(pane));
                    }
                }
                ws.focus_pane("b2", cx);
            })
            .unwrap();
        key(workspace, cx, "enter", 36, "press");
        if click_back {
            workspace.update(cx, |ws, _, cx| ws.focus_pane("b1", cx)).unwrap();
            key(workspace, cx, "enter", 36, "repeat");
        }
        workspace.update(cx, |ws, _, _| ws.call_ordered("fixture.after-press", json!({}))).unwrap();
        rt.block_on(async {
            let focus = expect_focus(&mut peer, "b2").await;
            creation_tests::answer(&mut peer, &focus, json!({"error":{"code":"refused","message":"fixture"}})).await;
            if click_back {
                let back = expect_focus(&mut peer, "b1").await;
                answer(&mut peer, &back, json!({"revision":2})).await;
            }
            let barrier = request(&mut peer).await;
            assert_eq!(barrier["method"], "fixture.after-press", "{barrier}");
            answer(&mut peer, &barrier, json!({})).await;
        });
        key(workspace, cx, "enter", 36, "repeat");
        key(workspace, cx, "enter", 36, "release");
        rt.block_on(quiet(&mut peer));
        key(workspace, cx, "enter", 36, "press");
        key(workspace, cx, "enter", 36, "release");
        rt.block_on(async {
            let fresh = expect_key(&mut peer, "enter", "press").await;
            answer(&mut peer, &fresh, json!({"handled":false})).await;
            if reports_releases {
                let release = expect_key(&mut peer, "enter", "release").await;
                answer(&mut peer, &release, json!({})).await;
            }
            quiet(&mut peer).await;
        });
    });
}
