use super::*;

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
                                {"block_id": "pane", "flavor": "com.superlogical.terminal.shell", "ui": ["terminal"]}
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
    presenter_key_pair(false, "presenter_keeps_a_delayed_press_repeat_and_release_on_the_original_pane");
}

#[::core::prelude::v1::test]
fn presenter_restore_drains_held_key() {
    presenter_key_pair(true, "presenter_restore_drains_held_key");
}

fn presenter_key_pair(restore: bool, test: &str) {
    use futures::{SinkExt, StreamExt};
    use rex_core::keys::RexKey;
    use tokio_tungstenite::tungstenite::Message;

    with_test_workspace(module_path!(), test, move |owner, cx| {
        let (rt, mut peer, presenter) = owner
            .update(cx, |ws, _, cx| {
                let (rt, _, peer) = bootstrap_test_terminal_peer(ws);
                let view = json!({"session_id": "fixture", "revision": 1, "active_window_id": "one",
                    "windows": ([("one", "pane"), ("two", "other")].map(|(tab, block)| json!({
                        "window_id": tab, "focused_block_id": block, "layers": [{
                            "kind": "tiled", "layout": {"block_id": block}, "blocks": [
                                {"block_id": block, "flavor": "com.superlogical.terminal.shell", "ui": ["terminal"]}
                            ]
                        }]
                    })))
                });
                show_test_snapshot(ws, view);
                let mut terminal = ghostty_vt::Terminal::new(Default::default()).unwrap();
                terminal.vt_write(b"\x1b[>11u");
                ws.terminals.install_fixture("pane", rex_core::pane::Pane::for_terminal(terminal).unwrap());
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
                if restore {
                    this.restore(window, cx);
                } else {
                    terminal_keys::TEST_UP.set(Some((71, Modifiers::default())));
                    this.key_up(&KeyUpEvent { keystroke: Keystroke::parse("f5").unwrap() }, window, cx);
                    terminal_keys::TEST_UP.set(None);
                }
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
    });
}

#[::core::prelude::v1::test]
fn presenter_zoom_shortcut_names_its_pane() {
    with_test_clipboard_workspace(module_path!(), "presenter_zoom_shortcut_names_its_pane", |owner, app| {
        let (rt, mut peer, presenter) = app.update(|cx| {
            owner
                .update(cx, |ws, _, cx| {
                    let (rt, _, peer) = bootstrap_test_terminal_peer(ws);
                    show_test_snapshot(ws, main_tab_view(1, "main", &["main", "presented"]));
                    ws.take_keymap(&json!({"bindings":[{"keys":["alt+f6"],"action":"pane.zoom"}]}));
                    let _ = start_ordered_worker(ws, &rt);
                    (rt, peer, present(ws, "presented", cx))
                })
                .unwrap()
        });
        app.update(|cx| presenter.update(cx, |_, window, _| window.activate_window()).unwrap());
        app.run_until_parked();
        app.update(|cx| {
            presenter
                .update(cx, |this, window, cx| {
                    assert!(window.is_window_active());
                    assert!(this.focus.is_focused(window));
                    this.key_down(&binding_press(), window, cx);
                })
                .unwrap()
        });
        let request = rt.block_on(next_routing_request(&mut peer));
        assert_eq!(request["method"], "session.zoom_block", "{request}");
        assert_eq!(request["payload"]["block_id"], "presented-pane");
    });
}

#[::core::prelude::v1::test]
fn held_peer_view_cannot_redirect_main_window_relative_focus() {
    for command in [Command::Focus("right"), Command::CyclePane(true), Command::CyclePane(false)] {
        with_test_workspace(
            module_path!(),
            "held_peer_view_cannot_redirect_main_window_relative_focus",
            |owner, cx| {
                let (rt, mut peer) = owner
                    .update(cx, |ws, window, cx| {
                        let (rt, _, peer) = bootstrap_test_terminal_peer(ws);
                        let mut view = main_tab_view(1, "main", &["main", "presented", "peer"]);
                        split_main_tab(&mut view);
                        ws.surface.stage_area = Bounds::new(point(px(0.), px(0.)), size(px(640.), px(480.)));
                        show_test_snapshot(ws, view);
                        present(ws, "presented", cx);
                        window.activate_window();
                        // The peer has made its own tab active, but its announcement is still held.
                        assert_eq!(ws.main_tab_id(), Some("main"));
                        ws.command(command, cx);
                        (rt, peer)
                    })
                    .unwrap();
                rt.block_on(next_focus_wire(
                    &mut peer,
                    r#""method":"session.focus_block","payload":{"session_id":"fixture","block_id":"next"}}"#,
                ));
            },
        );
    }
}

#[::core::prelude::v1::test]
fn presenter_history_replays_only_a_displayed_pane() {
    use crate::history::{Direction, Location, Step};

    with_test_workspace(module_path!(), "presenter_history_replays_only_a_displayed_pane", |owner, cx| {
        let (_rt, _listener, _peer) = owner
            .update(cx, |ws, window, cx| {
                let setup = bootstrap_test_terminal_peer(ws);
                let mut view = main_tab_view(1, "main", &["main", "presented", "peer"]);
                split_main_tab(&mut view);
                show_test_snapshot(ws, view);
                present(ws, "presented", cx);
                window.activate_window();
                let next = Location::new(ws.shown_id(), "main", "next");
                ws.history.note(Some(next.clone()));
                ws.history.note(Some(Location::new(ws.shown_id(), "peer", "peer-pane")));
                ws.history.note(ws.location());
                let (tx, mut rx) = ordered_queue::channel();
                ws.ordered_tx = Some(tx);
                ws.navigate(Direction::Back);
                let Ordered::Navigate(job) = rx.try_recv().unwrap() else {
                    panic!("history needs an addressed choice")
                };
                assert_eq!(job.test_step(), &Step::Replay(next));
                assert!(!job.test_picks_fresh_origin());
                setup
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn ordinary_keys_and_relative_focus_use_server_routing() {
    for (command, expected) in [
        (
            Command::Focus("right"),
            r#""method":"session.focus_direction","payload":{"session_id":"fixture","direction":"right","wrap":true}}"#,
        ),
        (
            Command::FocusNoWrap("left"),
            r#""method":"session.focus_direction","payload":{"session_id":"fixture","direction":"left","wrap":false}}"#,
        ),
        (
            Command::CyclePane(true),
            r#""method":"session.focus_next_pane","payload":{"session_id":"fixture","wrap":true}}"#,
        ),
        (
            Command::CyclePane(false),
            r#""method":"session.focus_previous_pane","payload":{"session_id":"fixture","wrap":true}}"#,
        ),
        (Command::NextTab, r#""method":"session.focus_next_window","payload":{"session_id":"fixture","wrap":true}}"#),
        (
            Command::PrevTab,
            r#""method":"session.focus_previous_window","payload":{"session_id":"fixture","wrap":true}}"#,
        ),
    ] {
        with_test_workspace(module_path!(), "ordinary_keys_and_relative_focus_use_server_routing", move |owner, cx| {
            let (rt, mut peer) = owner
                .update(cx, |ws, window, cx| {
                    let (rt, _, peer) = bootstrap_test_terminal_peer(ws);
                    show_test_snapshot(ws, main_tab_view(1, "main", &["main", "other"]));
                    start_ordered_worker(ws, &rt);
                    window.activate_window();
                    ws.take_keymap(&json!({"bindings":[{"keys":["alt+f6"],"action":crate::actions::KEY_FORWARD}]}));
                    ws.on_key_down(&binding_press(), window, cx);
                    ws.command(command.clone(), cx);
                    if !matches!(command, Command::NextTab | Command::PrevTab) {
                        physical_text(ws, 'x', cx);
                    }
                    (rt, peer)
                })
                .unwrap();
            rt.block_on(async {
                let binding = next_request(&mut peer).await;
                assert_eq!(binding["method"], "client.key");
                assert!(binding["payload"]["block_id"].is_null());
                let focus = next_focus_wire(&mut peer, expected).await;
                answer_request(&mut peer, &focus, json!({"revision":2})).await;
                if !matches!(command, Command::NextTab | Command::PrevTab) {
                    let key = next_request(&mut peer).await;
                    assert_eq!(key["method"], "client.key");
                    assert!(key["payload"]["block_id"].is_null());
                    assert_eq!(key["payload"]["key"]["text"], "x");
                }
            });
        });
    }
}

#[::core::prelude::v1::test]
fn peer_focus_leaves_the_main_stage_and_keys_on_its_tab() {
    use futures::StreamExt;
    use rex_core::keys::RexKey;

    with_test_workspace(module_path!(), "peer_focus_leaves_the_main_stage_and_keys_on_its_tab", |owner, cx| {
        let (rt, mut peer) = owner
            .update(cx, |ws, window, cx| {
                let (rt, _, peer) = bootstrap_test_terminal_peer(ws);
                show_test_snapshot(ws, main_tab_view(1, "main", &["main", "presented", "peer"]));
                present(ws, "presented", cx);
                window.activate_window();
                show_test_snapshot(ws, main_tab_view(2, "peer", &["main", "presented", "peer"]));
                ws.presenters_view_installed();
                assert_eq!(ws.stage_tab().unwrap().id(), Some("main"));
                let sessions = ws.sidebar_session_inputs();
                let crate::sidebar::SidebarSessionTabs::Loaded(tabs) = &sessions[0].status else {
                    panic!("the shown session's tabs must be available");
                };
                assert_eq!(
                    tabs.iter().filter(|t| t.is_active).map(|t| t.window_id.as_str()).collect::<Vec<_>>(),
                    ["main"]
                );
                ws.send_key(RexKey::typed('m'), cx);
                (rt, peer)
            })
            .unwrap();
        let message = rt
            .block_on(async { tokio::time::timeout(std::time::Duration::from_secs(2), peer.next()).await })
            .expect("main tab key")
            .unwrap()
            .unwrap();
        let wire: Value = serde_json::from_str(&message.into_text().unwrap()).unwrap();
        assert_eq!(wire["method"], "client.key");
        assert_eq!(wire["payload"]["block_id"], "main-pane");
    });
}
