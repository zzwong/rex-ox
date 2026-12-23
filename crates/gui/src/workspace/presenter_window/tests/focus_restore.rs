use super::*;

#[::core::prelude::v1::test]
fn outcomes_follow_the_active_surface_not_server_focus() {
    with_test_workspace(module_path!(), "outcomes_follow_the_active_surface_not_server_focus", |owner, cx| {
        owner
            .update(cx, |ws, _, cx| {
                bootstrap_test_display(ws, "fixture", 1);
                show_test_snapshot(ws, main_tab_view(1, "main", &["main", "presented", "peer"]));
                let presenter = present(ws, "presented", cx);
                let token = ws.presented_tab("presented").unwrap();
                let key = SurfaceKey::Presenter(token);
                assert_eq!(ws.surface.key, SurfaceKey::Main);
                ws.surface.window_active = false;
                ws.with_surface(key, |ws| ws.surface.window_active = true).unwrap();
                for block in ["main-pane", "presented-pane", "peer-pane"] {
                    ws.activity.apply("fixture", block, "program_status_changed", &json!({
                    "id": "", "reason": "report", "record": {"state": "done", "updated_at": "2026-01-01T00:00:00Z"},
                })).unwrap();
                }
                ws.take_unseen();
                assert!(ws.attention.seen("fixture", "presented-pane").is_some());
                assert!(ws.attention.seen("fixture", "main-pane").is_none());
                assert!(ws.attention.seen("fixture", "peer-pane").is_none());
                assert_eq!(ws.main_tab_id(), Some("main"));
                assert_eq!(ws.attention_front(), Some((Presenter::Window(token), "presented")));
                assert_eq!(presenter.window_id(), ws.parked_surfaces[&key].window_handle.window_id());
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn the_main_tab_falls_back_once_then_follows_server_after_restore() {
    with_test_workspace(
        module_path!(),
        "the_main_tab_falls_back_once_then_follows_server_after_restore",
        |owner, cx| {
            let presenter = owner
                .update(cx, |ws, _, cx| {
                    bootstrap_test_display(ws, "fixture", 1);
                    show_test_snapshot(ws, main_tab_view(1, "main", &["main", "presented", "peer"]));
                    let presenter = present(ws, "presented", cx);
                    show_test_snapshot(ws, main_tab_view(2, "peer", &["presented", "peer"]));
                    ws.presenters_view_installed();
                    assert_eq!(ws.stage_tab().unwrap().id(), Some("peer"));
                    show_test_snapshot(ws, main_tab_view(3, "presented", &["presented", "peer"]));
                    ws.presenters_view_installed();
                    assert_eq!(ws.stage_tab().unwrap().id(), Some("peer"));
                    presenter
                })
                .unwrap();
            presenter.update(cx, |this, window, cx| this.restore(window, cx)).unwrap();
            assert_eq!(owner.read(cx).unwrap().stage_tab().unwrap().id(), Some("presented"));
        },
    );
}

#[::core::prelude::v1::test]
fn an_unanswered_relative_focus_does_not_send_a_main_window_key() {
    use futures::StreamExt;
    use rex_core::keys::RexKey;

    with_test_workspace(module_path!(), "an_unanswered_relative_focus_does_not_send_a_main_window_key", |owner, cx| {
        let (rt, mut peer) = owner
            .update(cx, |ws, window, cx| {
                let (rt, _, peer) = bootstrap_test_terminal_peer(ws);
                show_test_snapshot(ws, main_tab_view(1, "main", &["main", "presented", "peer"]));
                present(ws, "presented", cx);
                window.activate_window();
                let mut split = main_tab_view(1, "main", &["main", "presented", "peer"]);
                split_main_tab(&mut split);
                ws.surface.stage_area = Bounds::new(point(px(0.), px(0.)), size(px(640.), px(480.)));
                show_test_snapshot(ws, split);
                ws.command(Command::Focus("right"), cx);
                assert!(ws.pending_pane_focus().is_some());
                // An admitted peer view doesn't answer the outstanding relative focus request.
                let mut held_peer_tab = main_tab_view(2, "peer", &["main", "presented", "peer"]);
                split_main_tab(&mut held_peer_tab);
                show_test_snapshot(ws, held_peer_tab);
                ws.presenters_view_installed();
                ws.send_key(RexKey::typed('m'), cx);
                (rt, peer)
            })
            .unwrap();
        let message = rt
            .block_on(async { tokio::time::timeout(std::time::Duration::from_secs(2), peer.next()).await })
            .expect("relative focus request")
            .unwrap()
            .unwrap();
        let wire: Value = serde_json::from_str(&message.into_text().unwrap()).unwrap();
        assert_eq!(wire["method"], "session.focus_block");
        assert_eq!(wire["payload"]["block_id"], "next");
        assert!(
            rt.block_on(async { tokio::time::timeout(std::time::Duration::from_millis(200), peer.next()).await })
                .is_err()
        );
    });
}

#[::core::prelude::v1::test]
fn review_focus_anything_pane_selects_its_tab_and_waits_for_the_view() {
    use rex_core::keys::RexKey;
    let tabs = &["main", "presented", "other"];
    with_test_workspace(
        module_path!(),
        "review_focus_anything_pane_selects_its_tab_and_waits_for_the_view",
        |owner, cx| {
            let (rt, mut peer) = owner
                .update(cx, |ws, window, cx| {
                    let (rt, _, peer) = bootstrap_test_terminal_peer(ws);
                    show_test_snapshot(ws, main_tab_view(1, "main", tabs));
                    present(ws, "presented", cx);
                    window.activate_window();
                    ws.go_to_place(ws.shown_id().to_owned(), crate::anything::Aim::Pane("other-pane".into()), cx);
                    assert_eq!(ws.stage_tab().unwrap().id(), Some("other"));
                    ws.send_key(RexKey::typed('x'), cx);
                    (rt, peer)
                })
                .unwrap();
            rt.block_on(async {
                let focus = next_request(&mut peer).await;
                assert_eq!(focus["method"], "session.focus_block");
                assert_eq!(focus["payload"]["block_id"], "other-pane");
                no_input(&mut peer).await;
                answer_request(&mut peer, &focus, json!({"revision":3})).await;
                no_input(&mut peer).await;
            });
            owner
                .update(cx, |ws, _, cx| {
                    assert!(ws.apply_view(main_tab_view(3, "other", tabs)));
                    ws.send_key(RexKey::typed('y'), cx);
                })
                .unwrap();
            let key = rt.block_on(next_request(&mut peer));
            assert_eq!(key["method"], "client.key");
            assert_eq!(key["payload"]["block_id"], "other-pane");
        },
    );
}

#[::core::prelude::v1::test]
fn review_focus_server_binding_waits_for_the_admitted_view() {
    binding_waits_for_view("review_focus_server_binding_waits_for_the_admitted_view", false);
}

#[::core::prelude::v1::test]
fn review_focus_forwarded_lua_key_waits_for_the_admitted_view() {
    binding_waits_for_view("review_focus_forwarded_lua_key_waits_for_the_admitted_view", true);
}

fn binding_waits_for_view(name: &str, forwarded: bool) {
    use rex_core::keys::RexKey;
    let tabs = &["main", "presented", "other"];
    with_test_workspace(module_path!(), name, move |owner, cx| {
        let (rt, mut peer, mut replies, mut changed) = owner
            .update(cx, |ws, window, cx| {
                let (rt, _, peer) = bootstrap_test_terminal_peer(ws);
                let mut changed = main_tab_view(2, "main", tabs);
                changed["windows"][0]["layers"][0]["blocks"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!({"block_id":"next", "flavor":"com.superlogical.terminal.shell", "ui":["terminal"]}));
                changed["windows"][0]["layers"][0]["layout"] = json!({"split": {
                    "direction":"horizontal", "ratio":0.5,
                    "before":{"block_id":"main-pane"}, "after":{"block_id":"next"},
                }});
                let mut initial = changed.clone();
                initial["revision"] = json!(1);
                show_test_snapshot(ws, initial);
                changed["windows"][0]["focused_block_id"] = json!("next");
                present(ws, "presented", cx);
                window.activate_window();
                let (tx, rx) = crate::workspace::ordered_queue::channel();
                ws.ordered_tx = Some(tx);
                let (reply, replies) = tokio::sync::mpsc::unbounded_channel();
                rt.spawn(crate::workspace::ordered_queue::run_ordered(
                    rx,
                    ws.installed_control().unwrap().clone(),
                    ws.attachments.clone().unwrap(),
                    reply,
                    ws.incarnation(),
                ));
                if forwarded {
                    ws.take_keymap(&json!({"bindings":[{"keys":["alt+f6"],"action":crate::actions::KEY_FORWARD}]}));
                    let key = KeyDownEvent {
                        keystroke: gpui_kit::Keystroke::parse("alt-f6").unwrap(),
                        is_held: false,
                        prefer_character_input: false,
                    };
                    ws.on_key_down(&key, window, cx);
                } else {
                    ws.run_action(
                        "fixture.next",
                        None,
                        crate::workspace::script_actions::ActionOrigin::Key(None),
                        false,
                        window,
                        cx,
                    );
                }
                (rt, peer, replies, changed)
            })
            .unwrap();
        if forwarded {
            release_binding(owner, cx, &rt, &mut replies);
        }
        let action = rt.block_on(next_request(&mut peer));
        assert_eq!(action["method"], if forwarded { "client.key" } else { "client.action" });
        assert_eq!(action["payload"]["block_id"], "main-pane");
        owner.update(cx, |ws, _, cx| ws.send_key(RexKey::typed('w'), cx)).unwrap();
        rt.block_on(no_input(&mut peer));
        let read = rt.block_on(async {
            answer_request(&mut peer, &action, json!({"client_actions":[], "handled":true})).await;
            let read = next_request(&mut peer).await;
            assert_eq!(read["method"], "session.view");
            read
        });
        owner.update(cx, |ws, _, cx| ws.send_key(RexKey::typed('x'), cx)).unwrap();
        rt.block_on(no_input(&mut peer));
        rt.block_on(answer_request(&mut peer, &read, changed.take()));
        loop {
            let msg = rt.block_on(async {
                tokio::time::timeout(std::time::Duration::from_secs(2), replies.recv()).await.unwrap().unwrap()
            });
            let view = matches!(msg, crate::workspace::Msg::View { .. });
            owner.update(cx, |ws, _, cx| ws.on_msg(msg, cx)).unwrap();
            if view {
                break;
            }
        }
        owner.update(cx, |ws, _, cx| ws.send_key(RexKey::typed('y'), cx)).unwrap();
        let key = rt.block_on(async {
            loop {
                let request = next_request(&mut peer).await;
                if request["method"] != "data.connect" {
                    break request;
                }
                answer_request(&mut peer, &request, json!({})).await;
            }
        });
        assert_eq!(key["method"], "client.key");
        assert_eq!(key["payload"]["block_id"], "next");
    });
}

#[::core::prelude::v1::test]
fn named_lua_without_presenter_does_not_hold_the_next_key_for_its_reply() {
    with_test_workspace(
        module_path!(),
        "named_lua_without_presenter_does_not_hold_the_next_key_for_its_reply",
        |owner, cx| {
            let (rt, mut peer, _replies) = owner
                .update(cx, |ws, window, cx| {
                    let (rt, _, peer) = bootstrap_test_terminal_peer(ws);
                    show_test_snapshot(ws, main_tab_view(1, "main", &["main", "other"]));
                    let replies = start_ordered_worker(ws, &rt);
                    ws.take_keymap(&json!({
                        "bindings":[{"keys":["alt+f6"],"action":"fixture_next"}],
                        "actions":[{"name":"fixture_next","kind":"lua"}],
                    }));
                    ws.on_key_down(&binding_press(), window, cx);
                    (rt, peer, replies)
                })
                .unwrap();
            let action = rt.block_on(next_request(&mut peer));
            assert_eq!(action["method"], "client.action");
            assert_eq!(action["payload"]["action"], "fixture_next");
            assert_eq!(action["payload"]["block_id"], "main-pane");
            // Rex has moved focus, but neither its action reply nor the new view has reached the GUI.
            owner.update(cx, |ws, _, cx| physical_text(ws, 'x', cx)).unwrap();
            rt.block_on(async {
                let key = next_request(&mut peer).await;
                assert_eq!(key["method"], "client.key");
                assert!(key["payload"]["block_id"].is_null(), "Rex must route x to the new focus: {key}");
                assert_eq!(key["payload"]["key"]["text"], "x");
                answer_request(&mut peer, &action, json!({"client_actions":[]})).await;
                answer_request(&mut peer, &key, json!({"handled":false})).await;
                no_input(&mut peer).await;
            });
        },
    );
}

fn queued_focus_across_presenter_open(open: bool, name: &str) {
    with_test_workspace(module_path!(), name, move |owner, cx| {
        let (tx, mut reports) = tokio::sync::mpsc::unbounded_channel();
        let (rt, mut peer, _replies) = owner
            .update(cx, |ws, _, cx| {
                let (rt, _, peer) = bootstrap_test_terminal_peer(ws);
                ws.input = Some(rex_core::input::TerminalInput::new(
                    ws.installed_control().unwrap().clone(),
                    rt.handle().clone(),
                    move |msg| {
                        tx.send(msg).unwrap();
                    },
                ));
                show_test_snapshot(ws, main_tab_view(1, "main", &["main", "presented", "other"]));
                let replies = start_ordered_worker(ws, &rt);
                ws.command(Command::NewFloat, cx);
                (rt, peer, replies)
            })
            .unwrap();
        let create = rt.block_on(async {
            let cwd = next_routing_request(&mut peer).await;
            assert!(cwd["method"].as_str().unwrap().ends_with(".process"), "{cwd}");
            answer_request(&mut peer, &cwd, json!({})).await;
            let create = next_routing_request(&mut peer).await;
            assert_eq!(create["method"], "session.new_layer");
            assert!(create["payload"]["window_id"].is_null());
            create
        });
        owner
            .update(cx, |ws, _, cx| {
                physical_text(ws, 'x', cx);
                ws.command(Command::Focus("right"), cx);
                if open {
                    present(ws, "presented", cx);
                }
                ws.call_ordered("fixture.barrier", json!({}));
            })
            .unwrap();
        rt.block_on(async {
            answer_request(&mut peer, &create, json!({"layer_id":"float", "block_ids":["new"], "revision":2})).await;
            if !open {
                let key = next_routing_request(&mut peer).await;
                assert_eq!(key["method"], "client.key");
                assert_eq!(key["payload"]["key"]["text"], "x");
                assert!(key["payload"]["block_id"].is_null());
                answer_request(&mut peer, &key, json!({})).await;
                let focus = next_routing_request(&mut peer).await;
                assert_eq!(focus["method"], "session.focus_direction");
                answer_request(&mut peer, &focus, json!({"revision":3})).await;
            }
            let next = next_routing_request(&mut peer).await;
            assert_eq!(next["method"], "fixture.barrier", "stale intent went to Rex: {next}");
            if open {
                assert!(reports.try_recv().unwrap().contains("Queued input"));
            }
            assert!(reports.try_recv().is_err());
        });
    });
}

#[::core::prelude::v1::test]
fn presenter_open_drops_queued_focus_key_and_relative_focus() {
    queued_focus_across_presenter_open(true, "presenter_open_drops_queued_focus_key_and_relative_focus");
}

#[::core::prelude::v1::test]
fn without_a_surface_transition_queued_input_and_focus_keep_their_order() {
    queued_focus_across_presenter_open(false, "without_a_surface_transition_queued_input_and_focus_keep_their_order");
}

#[::core::prelude::v1::test]
fn presenter_open_fences_creation_after_its_cwd_read() {
    with_test_workspace(module_path!(), "presenter_open_fences_creation_after_its_cwd_read", |owner, cx| {
        let (rt, mut peer, _replies) = owner
            .update(cx, |ws, _, cx| {
                let (rt, _, peer) = bootstrap_test_terminal_peer(ws);
                show_test_snapshot(ws, main_tab_view(1, "main", &["main", "presented", "other"]));
                let replies = start_ordered_worker(ws, &rt);
                ws.command(Command::NewFloat, cx);
                (rt, peer, replies)
            })
            .unwrap();
        let cwd = rt.block_on(next_routing_request(&mut peer));
        assert!(cwd["method"].as_str().unwrap().ends_with(".process"), "{cwd}");
        owner
            .update(cx, |ws, _, cx| {
                present(ws, "presented", cx);
                show_test_snapshot(ws, main_tab_view(2, "other", &["main", "presented", "other"]));
                ws.command(Command::Zoom, cx);
            })
            .unwrap();
        rt.block_on(async {
            answer_request(&mut peer, &cwd, json!({})).await;
            let zoom = next_routing_request(&mut peer).await;
            assert_eq!(zoom["method"], "session.zoom_block");
            assert_eq!(zoom["payload"]["block_id"], "main-pane");
        });
    });
}

#[::core::prelude::v1::test]
fn focus_relative_commands_do_not_enqueue_during_the_restore_fence() {
    with_test_workspace(
        module_path!(),
        "focus_relative_commands_do_not_enqueue_during_the_restore_fence",
        |owner, cx| {
            let (rt, mut peer, _replies) = owner
                .update(cx, |ws, _, cx| {
                    let (rt, _, peer) = bootstrap_test_terminal_peer(ws);
                    show_test_snapshot(ws, main_tab_view(1, "main", &["main", "presented", "other"]));
                    let replies = start_ordered_worker(ws, &rt);
                    present(ws, "presented", cx);
                    ws.restore_presented_tab(ws.presented_tab("presented").unwrap(), cx);
                    (rt, peer, replies)
                })
                .unwrap();
            let read = rt.block_on(next_routing_request(&mut peer));
            assert_eq!(read["method"], "session.view");
            owner
                .update(cx, |ws, _, cx| {
                    assert_eq!(ws.main_tab_id(), Some("main"));
                    assert!(ws.main_stage_requires_address());
                    for command in [Command::NewFloat, Command::Zoom, Command::SplitRight, Command::SplitBestFit] {
                        ws.command(command, cx);
                    }
                    ws.call_ordered("fixture.barrier", json!({}));
                })
                .unwrap();
            rt.block_on(async {
                answer_request(&mut peer, &read, main_tab_view(2, "other", &["main", "presented", "other"])).await;
                let next = next_routing_request(&mut peer).await;
                assert_eq!(next["method"], "fixture.barrier", "submitted during the fence: {next}");
            });
        },
    );
}

#[::core::prelude::v1::test]
fn restore_read_retry_admits_an_unchanged_revision_without_replaying_input() {
    with_test_workspace(
        module_path!(),
        "restore_read_retry_admits_an_unchanged_revision_without_replaying_input",
        |owner, cx| {
            let view = main_tab_view(1, "main", &["main", "presented"]);
            let (rt, mut peer, mut replies, token) = owner
                .update(cx, |ws, window, cx| {
                    let (rt, _, peer) = bootstrap_test_terminal_peer(ws);
                    show_test_snapshot(ws, view.clone());
                    present(ws, "presented", cx);
                    let token = ws.presented_tab("presented").unwrap();
                    let replies = start_ordered_worker(ws, &rt);
                    ws.restore_presented_tab(token, cx);
                    window.activate_window();
                    (rt, peer, replies, token)
                })
                .unwrap();
            let read = rt.block_on(next_routing_request(&mut peer));
            assert_eq!(read["method"], "session.view");
            // An unusable reply produces the same None as an unanswered read, without a wall-clock deadline.
            rt.block_on(answer_request(&mut peer, &read, json!({})));
            let mut receive = || {
                rt.block_on(async {
                    tokio::time::timeout(std::time::Duration::from_secs(2), replies.recv()).await.unwrap().unwrap()
                })
            };
            let failed = receive();
            assert!(matches!(failed, Msg::PostRestoreView { token: read_for, view: None, .. } if read_for == token));
            owner
                .update(cx, |ws, _, cx| {
                    ws.on_msg(failed, cx);
                    assert!(ws.main_window_input_pending());
                    physical_text(ws, 'x', cx);
                    // Even a newer, unordered admission cannot substitute for the ordered proof.
                    assert!(ws.apply_view(main_tab_view(2, "main", &["main", "presented"])));
                    assert!(ws.main_window_input_pending());
                })
                .unwrap();
            let retry = rt.block_on(next_routing_request(&mut peer));
            assert_eq!(retry["method"], "session.view");
            assert_eq!(retry["payload"], read["payload"]);
            rt.block_on(answer_request(&mut peer, &retry, main_tab_view(2, "main", &["main", "presented"])));
            let recovered = receive();
            assert!(
                matches!(recovered, Msg::PostRestoreView { token: read_for, view: Some(_), .. } if read_for == token)
            );
            owner
                .update(cx, |ws, _, cx| {
                    ws.on_msg(recovered, cx);
                    assert!(!ws.main_window_input_pending());
                    physical_text(ws, 'y', cx);
                })
                .unwrap();
            rt.block_on(async {
                let key = next_routing_request(&mut peer).await;
                assert_eq!(key["method"], "client.key");
                assert_eq!(key["payload"]["key"]["text"], "y");
                answer_request(&mut peer, &key, json!({"handled":false})).await;
                no_input(&mut peer).await;
            });
        },
    );
}

#[::core::prelude::v1::test]
fn two_unusable_restore_reads_offer_refresh_without_opening_the_fence() {
    with_test_workspace(
        module_path!(),
        "two_unusable_restore_reads_offer_refresh_without_opening_the_fence",
        |owner, cx| {
            let _fixture = owner
                .update(cx, |ws, _, cx| {
                    let fixture = bootstrap_test_terminal_peer(ws);
                    let view = main_tab_view(1, "main", &["main", "presented"]);
                    show_test_snapshot(ws, view.clone());
                    let (tx, mut rx) = ordered_queue::channel();
                    ws.ordered_tx = Some(tx);
                    present(ws, "presented", cx);
                    let token = ws.presented_tab("presented").unwrap();
                    let connection = ws.accepted_epoch();
                    let control_id = ws.incarnation();
                    let session = ws.shown_id().to_owned();
                    let check_read = |read| {
                        assert!(matches!(read, Ok(Ordered::PostRestoreView {
                    token: t, connection: c, session: s
                }) if t == token && c == connection && s == session));
                    };
                    ws.restore_presented_tab(token, cx);
                    for _ in 0..2 {
                        check_read(rx.try_recv());
                        ws.post_restore_view(token, control_id, connection, session.clone(), None, cx);
                        assert!(ws.main_window_input_pending());
                    }
                    assert!(rx.try_recv().is_err(), "only one automatic retry");
                    assert_eq!(ws.post_restore.as_ref().unwrap().read, RestoreRead::NeedsRefresh);
                    assert!(ws.post_restore_notice(&ws.theme.clone(), cx).is_some());
                    ws.refresh_post_restore(token, cx);
                    ws.refresh_post_restore(token, cx);
                    check_read(rx.try_recv());
                    assert!(rx.try_recv().is_err(), "refresh is already in flight");
                    assert!(ws.main_window_input_pending());
                    ws.post_restore_view(token, control_id, connection, session, Some(view), cx);
                    assert!(!ws.main_window_input_pending());
                    assert!(ws.post_restore_notice(&ws.theme.clone(), cx).is_none());
                    fixture
                })
                .unwrap();
        },
    );
}

/// Main with presenters releases a forwarded binding only after the window checks its revision floor.
#[::core::prelude::v1::test]
fn cross_tab_forwarded_binding_does_not_block_a_fresh_key_after_restore() {
    let tabs = &["main", "presented", "other"];
    with_test_workspace(
        module_path!(),
        "cross_tab_forwarded_binding_does_not_block_a_fresh_key_after_restore",
        |owner, cx| {
            let (rt, mut peer, mut replies, presenter) = owner
                .update(cx, |ws, window, cx| {
                    let (rt, _, peer) = bootstrap_test_terminal_peer(ws);
                    show_test_snapshot(ws, main_tab_view(1, "main", tabs));
                    let presenter = present(ws, "presented", cx);
                    window.activate_window();
                    let replies = start_ordered_worker(ws, &rt);
                    ws.take_keymap(&json!({"bindings":[{"keys":["alt+f6"],"action":crate::actions::KEY_FORWARD}]}));
                    ws.on_key_down(&binding_press(), window, cx);
                    (rt, peer, replies, presenter)
                })
                .unwrap();
            release_binding(owner, cx, &rt, &mut replies);
            let read = rt.block_on(async {
                let binding = next_request(&mut peer).await;
                assert_eq!(binding["method"], "client.key");
                assert_eq!(binding["payload"]["block_id"], "main-pane");
                answer_request(&mut peer, &binding, json!({"handled":true})).await;
                let read = next_request(&mut peer).await;
                assert_eq!(read["method"], "session.view");
                read
            });
            owner
                .update(cx, |ws, _, cx| {
                    assert_eq!(ws.main_tab_id(), Some("main"));
                    physical_text(ws, 'w', cx);
                })
                .unwrap();
            rt.block_on(no_input(&mut peer));
            presenter.update(cx, |this, window, cx| this.restore(window, cx)).unwrap();
            let fresh_read = rt.block_on(next_request(&mut peer));
            assert_eq!(fresh_read["method"], "session.view");
            owner
                .update(cx, |ws, window, cx| {
                    window.activate_window();
                    assert_eq!(ws.main_tab_id(), Some("main"));
                    physical_text(ws, 'x', cx);
                    ws.command(Command::Focus("right"), cx);
                    ws.command(Command::CyclePane(true), cx);
                })
                .unwrap();
            rt.block_on(no_input(&mut peer));
            rt.block_on(async {
                answer_request(&mut peer, &read, main_tab_view(2, "other", tabs)).await;
                answer_request(&mut peer, &fresh_read, main_tab_view(2, "other", tabs)).await;
            });
            let msg = rt.block_on(async {
                tokio::time::timeout(std::time::Duration::from_secs(2), replies.recv()).await.unwrap().unwrap()
            });
            assert!(matches!(msg, Msg::PostRestoreView { .. }));
            owner
                .update(cx, |ws, _, cx| {
                    ws.on_msg(msg, cx);
                    assert_eq!(ws.main_tab_id(), Some("other"));
                    physical_text(ws, 'y', cx);
                })
                .unwrap();
            rt.block_on(async {
                let key = next_routing_request(&mut peer).await;
                assert_eq!(key["method"], "client.key");
                assert!(key["payload"]["block_id"].is_null(), "no presenter focus order may hold this key: {key}");
                assert_eq!(key["payload"]["key"]["text"], "y");
                answer_request(&mut peer, &key, json!({"handled":false})).await;
            });
            owner
                .update(cx, |ws, _, _| {
                    assert!(ws.local_pane_focus.is_none());
                    assert!(!ws.focus_order.pending(ws.accepted_epoch()));
                    ws.call_ordered("session.list", json!({}));
                })
                .unwrap();
            rt.block_on(async {
                let next = next_routing_request(&mut peer).await;
                assert_eq!(next["method"], "session.list", "the retired proof cannot hold the queue or replay x");
                answer_request(&mut peer, &next, json!({})).await;
                no_input(&mut peer).await;
            });
        },
    );
}

#[::core::prelude::v1::test]
fn a_relative_focus_proof_ends_if_its_reply_conflicts_with_or_precedes_the_admitted_view() {
    with_test_workspace(
        module_path!(),
        "a_relative_focus_proof_ends_if_its_reply_conflicts_with_or_precedes_the_admitted_view",
        |owner, cx| {
            owner
                .update(cx, |ws, _, cx| {
                    bootstrap_test_display(ws, "fixture", 1);
                    let tabs = &["main", "presented", "other"];
                    show_test_snapshot(ws, main_tab_view(1, "main", tabs));
                    present(ws, "presented", cx);
                    for (at, revision, active) in [(2, 2, "other"), (3, 4, "main")] {
                        let proof = ws.expect_binding_focus();
                        assert!(ws.main_window_input_pending());
                        proof.finish_revision(Ok(Some(at)));
                        assert!(ws.apply_view(main_tab_view(revision, active, tabs)));
                        assert!(ws.local_pane_focus.is_none(), "unprovable focus at {at} in view {revision}");
                        assert_eq!(ws.chosen_pane(), Some("main-pane"));
                    }
                })
                .unwrap();
        },
    );
}
