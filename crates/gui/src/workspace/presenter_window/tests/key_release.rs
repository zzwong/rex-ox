use super::*;
use rex_core::keys::RexKey;

fn fixture(
    owner: WindowHandle<Workspace>,
    cx: &mut App,
    layer: bool,
) -> (tokio::runtime::Runtime, tokio::net::TcpListener, crate::workspace::tests::TestPeer, WindowHandle<PresenterWindow>)
{
    owner
        .update(cx, |ws, _, cx| {
            let (rt, listener, peer) = bootstrap_test_terminal_peer(ws);
            let mut view = main_tab_view(1, "main", &["main", "presented"]);
            if layer {
                let pane = &mut view["windows"][1]["layers"][0];
                pane["kind"] = json!("floating");
                pane["layer_id"] = json!("fixture-float");
            }
            show_test_snapshot(ws, view);
            let mut terminal = ghostty_vt::Terminal::new(Default::default()).unwrap();
            terminal.vt_write(b"\x1b[>11u");
            ws.terminals.install_fixture("presented-pane", rex_core::pane::Pane::for_terminal(terminal).unwrap());
            let scope = if layer {
                Scope::Layer { tab: "presented".into(), layer: "fixture-float".into() }
            } else {
                Scope::Tab("presented".into())
            };
            let presenter = ws.open_test_presenter_scope(scope, cx).downcast().unwrap();
            // A paint scheduled by the test app must not compete with the held key on the fixture socket.
            ws.terminals.set_size_presenters(Default::default());
            (rt, listener, peer, presenter)
        })
        .unwrap()
}

fn press(presenter: WindowHandle<PresenterWindow>, cx: &mut App) -> SurfaceTarget {
    presenter
        .update(cx, |this, _, cx| {
            let target = this.input_target(cx).expect("presented terminal");
            this.owner
                .update(cx, |ws, cx| {
                    ws.send_surface_key(
                        &mut this.held,
                        Some(target.clone()),
                        RexKey::named("f5"),
                        &[],
                        Some(PhysicalKey { code: 71, pair_release: true }),
                        cx,
                    );
                })
                .unwrap();
            assert_eq!(this.held.len(), 1);
            target
        })
        .unwrap()
}

fn up(owner: WindowHandle<Workspace>, presenter: Option<&Entity<PresenterWindow>>, cx: &mut App) {
    cx.update_window(owner.into(), |_, window, cx| {
        let event = KeyUpEvent { keystroke: Keystroke::parse("f5").unwrap() };
        terminal_keys::TEST_UP.set(Some((71, Modifiers::default())));
        if let Some(presenter) = presenter {
            presenter.update(cx, |this, cx| this.key_up(&event, window, cx));
        } else {
            window.dispatch_event(PlatformInput::KeyUp(event), cx);
        }
        terminal_keys::TEST_UP.set(None);
    })
    .unwrap();
}

fn assert_key(request: &Value, action: &str) {
    assert_eq!(request["method"], "client.key", "{request}");
    assert_eq!(request["payload"]["session_id"], "fixture");
    assert_eq!(request["payload"]["block_id"], "presented-pane");
    assert_eq!(request["payload"]["key"]["action"], action);
}

#[::core::prelude::v1::test]
fn restoring_or_natively_closing_pairs_held_keys_without_waiting_for_key_up() {
    for layer in [false, true] {
        for restore in [false, true] {
            with_test_clipboard_workspace(
                module_path!(),
                "restoring_or_natively_closing_pairs_held_keys_without_waiting_for_key_up",
                move |owner, app| {
                    let (rt, _listener, mut peer, presenter) = app.update(|cx| fixture(owner, cx, layer));
                    app.update(|cx| {
                        press(presenter, cx);
                    });
                    let request = rt.block_on(next_routing_request(&mut peer));
                    assert_key(&request, "press");
                    // Hold the reply so retirement must preserve the press/release lane.
                    app.update(|cx| {
                        presenter
                            .update(cx, |this, window, cx| {
                                if restore {
                                    this.restore(window, cx);
                                } else {
                                    window.remove_window();
                                }
                            })
                            .unwrap();
                    });
                    app.run_until_parked();
                    app.update(|cx| {
                        assert!(presenter.read(cx).is_err());
                        assert!(!owner.read(cx).unwrap().has_presenter_windows());
                        up(owner, None, cx);
                    });
                    rt.block_on(async {
                        answer_request(&mut peer, &request, json!({"handled":false})).await;
                        let release = next_routing_request(&mut peer).await;
                        assert_key(&release, "release");
                        answer_request(&mut peer, &release, json!({})).await;
                        no_input(&mut peer).await;
                    });
                },
            );
        }
    }
}

#[::core::prelude::v1::test]
fn a_retired_presenter_accepts_only_its_captured_paired_release() {
    for restore in [false, true] {
        with_test_clipboard_workspace(
            module_path!(),
            "a_retired_presenter_accepts_only_its_captured_paired_release",
            move |owner, app| {
                let (rt, _listener, mut peer, presenter) = app.update(|cx| fixture(owner, cx, true));
                let (retained, target) = app.update(|cx| (presenter.entity(cx).unwrap(), press(presenter, cx)));
                let request = rt.block_on(next_routing_request(&mut peer));
                assert_key(&request, "press");
                app.update(|cx| {
                    presenter
                        .update(cx, |this, window, cx| {
                            if restore {
                                this.restore(window, cx);
                            } else {
                                window.remove_window();
                            }
                        })
                        .unwrap();
                });
                app.run_until_parked();
                app.update(|cx| {
                    assert!(!target.is_current(owner.read(cx).unwrap()));
                    assert!(target.can_release(owner.read(cx).unwrap()));
                    assert!(retained.read(cx).input_target(cx).is_none(), "retirement must not authorize new keys");
                    up(owner, Some(&retained), cx);
                    up(owner, Some(&retained), cx);
                    assert!(retained.read(cx).held.is_empty());
                    drop(retained);
                });
                app.run_until_parked();
                rt.block_on(async {
                    answer_request(&mut peer, &request, json!({"handled":false})).await;
                    let release = next_routing_request(&mut peer).await;
                    assert_key(&release, "release");
                    answer_request(&mut peer, &release, json!({})).await;
                    no_input(&mut peer).await;
                });
            },
        );
    }
}

#[::core::prelude::v1::test]
fn a_queued_blur_pairs_keys_even_if_the_surface_retires_before_delivery() {
    with_test_clipboard_workspace(
        module_path!(),
        "a_queued_blur_pairs_keys_even_if_the_surface_retires_before_delivery",
        |owner, app| {
            let (rt, _listener, mut peer, presenter) = app.update(|cx| fixture(owner, cx, true));
            app.update(|cx| presenter.update(cx, |_, window, _| window.activate_window()).unwrap());
            app.run_until_parked();
            app.update(|cx| {
                press(presenter, cx);
                presenter
                    .update(cx, |_, window, cx| {
                        // Run after the production observer captures the held keys,
                        // but before its deferred release gets the workspace.
                        cx.observe_window_activation(window, |this, window, cx| {
                            if !window.is_window_active() {
                                assert!(this.held.is_empty());
                                this.owner
                                    .update(cx, |ws, cx| {
                                        assert!(ws.presenter_window_closed(this.token, cx));
                                        assert!(!ws.has_surface(SurfaceKey::Presenter(this.token)));
                                    })
                                    .unwrap();
                            }
                        })
                        .detach();
                    })
                    .unwrap();
            });
            let request = rt.block_on(next_routing_request(&mut peer));
            assert_key(&request, "press");
            app.update(|cx| owner.update(cx, |_, window, _| window.activate_window()).unwrap());
            app.run_until_parked();
            app.update(|cx| {
                assert!(!owner.read(cx).unwrap().has_presenter_windows());
                up(owner, None, cx);
                presenter.update(cx, |_, window, _| window.remove_window()).unwrap();
            });
            app.run_until_parked();
            rt.block_on(async {
                answer_request(&mut peer, &request, json!({"handled":false})).await;
                let release = next_routing_request(&mut peer).await;
                assert_key(&release, "release");
                answer_request(&mut peer, &release, json!({})).await;
                no_input(&mut peer).await;
            });
        },
    );
}

#[::core::prelude::v1::test]
fn a_pane_window_does_not_retarget_an_ime_commit_after_reconnect() {
    let name = "a_pane_window_does_not_retarget_an_ime_commit_after_reconnect";
    with_test_clipboard_workspace(module_path!(), name, |owner, app| {
        let (rt, listener, peer, presenter) = app.update(|cx| fixture(owner, cx, true));
        app.update(|cx| presenter.update(cx, |_, window, _| window.activate_window()).unwrap());
        app.run_until_parked();
        let ctl = app.update(|cx| {
            presenter
                .update(cx, |this, window, cx| {
                    this.focus.focus(window, cx);
                    assert!(window.is_window_active() && this.input_target(cx).is_some());
                    this.replace_and_mark_text_in_range(None, "´", None, window, cx);
                })
                .unwrap();
            owner.update(cx, |ws, window, cx| ws.observe_test_host_lost(window, cx)).unwrap();
            assert!(presenter.read(cx).unwrap().suspended);
            owner.read(cx).unwrap().installed_control().unwrap().clone()
        });
        drop(peer);
        let mut peer = rt.block_on(reconnect_test_peer(&listener, &ctl, true));
        app.update(|cx| {
            owner
                .update(cx, |ws, window, cx| {
                    let connection = ctl.connection();
                    ws.on_event(rex_core::control::Event::Back { connection, resumed: true }, window, cx);
                    accept_test_terminal_generation(ws, true);
                    let mut view = ws.snapshot().raw().clone();
                    view["revision"] = json!(2);
                    assert!(ws.apply_view(view));
                })
                .unwrap();
        });
        app.run_until_parked();
        app.update(|cx| {
            presenter
                .update(cx, |this, window, cx| {
                    assert!(!this.suspended && this.input_target(cx).is_some());
                    let mut keystroke = Keystroke::parse("e").unwrap();
                    keystroke.key_char = Some("é".into());
                    this.key_down(
                        &KeyDownEvent { keystroke, is_held: false, prefer_character_input: true },
                        window,
                        cx,
                    );
                    this.replace_text_in_range(None, "é", window, cx);
                    this.replace_and_mark_text_in_range(None, "´", None, window, cx);
                    this.clear_input();
                    this.replace_text_in_range(None, "é", window, cx);
                    this.replace_text_in_range(None, "x", window, cx);
                })
                .unwrap();
        });
        rt.block_on(async {
            loop {
                let request = next_routing_request(&mut peer).await;
                if request["method"] == "client.key" {
                    assert_key(&request, "press");
                    assert_eq!(request["payload"]["key"]["text"], "x");
                    answer_request(&mut peer, &request, json!({"handled":false})).await;
                    break;
                }
                answer_request(&mut peer, &request, json!({})).await;
            }
        });
        ctl.close();
    });
}

#[::core::prelude::v1::test]
fn a_retired_presenters_release_cannot_follow_a_reconnected_socket() {
    with_test_clipboard_workspace(
        module_path!(),
        "a_retired_presenters_release_cannot_follow_a_reconnected_socket",
        |owner, app| {
            let (rt, listener, mut peer, presenter) = app.update(|cx| fixture(owner, cx, true));
            let (retained, target, ctl) = app.update(|cx| {
                (
                    presenter.entity(cx).unwrap(),
                    press(presenter, cx),
                    owner.read(cx).unwrap().installed_control().unwrap().clone(),
                )
            });
            let request = rt.block_on(next_routing_request(&mut peer));
            assert_key(&request, "press");
            rt.block_on(answer_request(&mut peer, &request, json!({"handled":false})));
            app.update(|cx| presenter.update(cx, |this, window, cx| this.restore(window, cx)).unwrap());
            drop(peer);
            let mut peer = rt.block_on(reconnect_test_peer(&listener, &ctl, true));
            assert_ne!(ctl.connection(), target.connection);
            app.update(|cx| {
                assert!(!target.can_release(owner.read(cx).unwrap()));
                up(owner, Some(&retained), cx);
                drop(retained);
            });
            app.run_until_parked();
            rt.block_on(no_input(&mut peer));
        },
    );
}
