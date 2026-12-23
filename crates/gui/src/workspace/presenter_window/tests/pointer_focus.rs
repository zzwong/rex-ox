use super::*;

#[::core::prelude::v1::test]
fn clicking_the_presenter_orders_focus_without_changing_main() {
    click_orders_focus("clicking_the_presenter_orders_focus_without_changing_main", false);
}

#[::core::prelude::v1::test]
fn clicking_a_split_float_orders_focus_without_changing_main() {
    click_orders_focus("clicking_a_split_float_orders_focus_without_changing_main", true);
}

fn click_orders_focus(name: &str, floating: bool) {
    use rex_core::keys::RexKey;

    with_test_workspace(module_path!(), name, move |owner, cx| {
        let (rt, mut peer, presenter, snapshot, mut jobs) = owner
            .update(cx, |ws, _, cx| {
                let (rt, _, peer) = bootstrap_test_terminal_peer(ws);
                let mut snapshot = main_tab_view(1, "main", &["presented", "main", "peer"]);
                split_main_tab(&mut snapshot);
                snapshot["windows"][0]["layers"][0]["layout"]["split"]["before"]["block_id"] = json!("presented-pane");
                show_test_snapshot(ws, snapshot.clone());
                let (tx, jobs) = ordered_queue::channel();
                ws.ordered_tx = Some(tx);
                let presenter = if floating {
                    snapshot["windows"][0]["layers"][0]["kind"] = json!("floating");
                    snapshot["windows"][0]["layers"][0]["layer_id"] = json!("split-float");
                    show_test_snapshot(ws, snapshot.clone());
                    let scope = Scope::Layer { tab: "presented".into(), layer: "split-float".into() };
                    ws.open_test_presenter_scope(scope, cx).downcast().unwrap()
                } else {
                    present(ws, "presented", cx)
                };
                (rt, peer, presenter, snapshot, jobs)
            })
            .unwrap();
        let key = SurfaceKey::Presenter(presenter.read(cx).unwrap().token);
        owner
            .update(cx, |ws, _, cx| {
                ws.with_surface(key, |ws| ws.focus_pane("next", cx)).unwrap();
            })
            .unwrap();
        let Ordered::Focus { call, completed: Some(focus), .. } = jobs.try_recv().unwrap() else {
            panic!("the click did not enqueue a pane choice");
        };
        assert_eq!(call.method(), "session.focus_block");
        assert_eq!(call.into_payload()["block_id"], "next");
        let write = |cx: &mut App, letter| {
            presenter
                .update(cx, |this, _, cx| {
                    let target = this.input_target(cx);
                    let _ = this.owner.update(cx, |ws, cx| {
                        ws.send_surface_key(&mut this.held, target, RexKey::typed(letter), &[], None, cx);
                    });
                })
                .unwrap()
        };
        write(cx, 'x');
        rt.block_on(no_input(&mut peer));
        focus.finish_revision(Ok(Some(2)));
        owner
            .update(cx, |ws, _, cx| {
                let mut chosen = snapshot.clone();
                chosen["revision"] = json!(2);
                chosen["active_window_id"] = json!("presented");
                chosen["windows"][0]["focused_block_id"] = json!("next");
                show_test_snapshot(ws, chosen);
                ws.presenters_view_installed();
                assert_eq!(ws.main_tab_id(), Some("main"));
                ws.send_key(RexKey::typed('m'), cx);
            })
            .unwrap();
        let main = rt.block_on(next_routing_request(&mut peer));
        assert_eq!(main["payload"]["block_id"], "main-pane");
        assert_eq!(presenter.read(cx).unwrap().input_target(cx).unwrap().block, "next");
        write(cx, 'p');
        let key = rt.block_on(next_routing_request(&mut peer));
        assert_eq!(key["payload"]["block_id"], "next");
        if floating {
            owner
                .update(cx, |ws, _, _| {
                    let mut peer_choice = snapshot;
                    peer_choice["revision"] = json!(3);
                    peer_choice["active_window_id"] = json!("presented");
                    peer_choice["windows"][0]["focused_block_id"] = json!("presented-pane");
                    show_test_snapshot(ws, peer_choice);
                    ws.presenters_view_installed();
                })
                .unwrap();
            write(cx, 'q');
            let key = rt.block_on(next_routing_request(&mut peer));
            assert_eq!(key["payload"]["block_id"], "next", "peer focus cannot replace a proved layer choice");
        }
    });
}

#[::core::prelude::v1::test]
fn presenter_resume_revalidates_the_clicked_pane() {
    presenter_resume_pane(true, "presenter_resume_revalidates_the_clicked_pane");
}

#[::core::prelude::v1::test]
fn presenter_resume_requires_a_new_selection_if_rex_focused_another_pane() {
    presenter_resume_pane(false, "presenter_resume_requires_a_new_selection_if_rex_focused_another_pane");
}

fn presenter_resume_pane(matching: bool, test: &str) {
    with_test_workspace(module_path!(), test, move |owner, cx| {
        let (rt, listener, peer, ctl, presenter, mut chosen) = owner
            .update(cx, |ws, _, cx| {
                let (rt, listener, peer) = bootstrap_test_terminal_peer(ws);
                let mut view = main_tab_view(1, "main", &["presented", "main"]);
                split_main_tab(&mut view);
                view["windows"][0]["layers"][0]["layout"]["split"]["before"]["block_id"] = json!("presented-pane");
                show_test_snapshot(ws, view.clone());
                let (tx, mut jobs) = ordered_queue::channel();
                ws.ordered_tx = Some(tx);
                let presenter = present(ws, "presented", cx);
                ws.with_surface(SurfaceKey::Presenter(ws.presented_tab("presented").unwrap()), |ws| {
                    ws.focus_pane("next", cx)
                });
                let Ordered::Focus { completed: Some(focus), .. } = jobs.try_recv().unwrap() else {
                    panic!("missing click")
                };
                focus.finish_revision(Ok(Some(2)));
                view["revision"] = json!(2);
                view["windows"][0]["focused_block_id"] = json!("next");
                assert!(ws.apply_view(view.clone()));
                (rt, listener, peer, ws.installed_control().unwrap().clone(), presenter, view)
            })
            .unwrap();
        assert_eq!(presenter.read(cx).unwrap().input_target(cx).unwrap().block, "next");
        owner.update(cx, |ws, window, cx| ws.observe_test_host_lost(window, cx)).unwrap();
        drop(peer);
        let mut peer = rt.block_on(reconnect_test_peer(&listener, &ctl, true));
        owner
            .update(cx, |ws, window, cx| {
                let connection = ctl.connection();
                ws.on_event(rex_core::control::Event::Back { connection, resumed: true }, window, cx);
                assert_eq!(ws.accepted_epoch(), connection);
                accept_test_terminal_generation(ws, true);
                chosen["revision"] = json!(3);
                if !matching {
                    chosen["windows"][0]["focused_block_id"] = json!("presented-pane");
                }
                assert!(ws.apply_view(chosen.clone()));
            })
            .unwrap();
        if !matching {
            let window = presenter.read(cx).unwrap();
            let surface = window.stage.unwrap();
            assert!(window.input_target(cx).is_none());
            owner
                .update(cx, |ws, _, _| {
                    assert!(ws.surface_for(surface).unwrap().presenter_pane_focus.as_ref().unwrap().needs_reselection);
                    chosen["revision"] = json!(4);
                    chosen["windows"][0]["focused_block_id"] = json!("next");
                    assert!(ws.apply_view(chosen));
                })
                .unwrap();
            assert!(presenter.read(cx).unwrap().input_target(cx).is_none(), "later peer focus isn't a new click");
            ctl.close();
            return;
        }
        presenter
            .update(cx, |this, _, cx| {
                let target = this.input_target(cx).expect("the admitted recovery view confirms the clicked pane");
                this.owner
                    .update(cx, |ws, cx| {
                        ws.send_surface_key(
                            &mut this.held,
                            Some(target),
                            rex_core::keys::RexKey::typed('r'),
                            &[],
                            None,
                            cx,
                        );
                    })
                    .unwrap();
            })
            .unwrap();
        let key = rt.block_on(async {
            loop {
                let call = next_routing_request(&mut peer).await;
                if call["method"] == "client.key" {
                    break call;
                }
                answer_request(&mut peer, &call, json!({})).await;
            }
        });
        assert_eq!(key["payload"]["block_id"], "next");
        ctl.close();
    });
}

#[::core::prelude::v1::test]
fn a_same_tab_peer_choice_cannot_retarget_a_presenter_click() {
    peer_cannot_retarget_click("a_same_tab_peer_choice_cannot_retarget_a_presenter_click", false);
}

#[::core::prelude::v1::test]
fn a_same_tab_peer_choice_cannot_retarget_a_layer_click() {
    peer_cannot_retarget_click("a_same_tab_peer_choice_cannot_retarget_a_layer_click", true);
}

fn peer_cannot_retarget_click(name: &str, floating: bool) {
    with_test_workspace(module_path!(), name, move |owner, cx| {
        let (presenter, snapshot, mut jobs, _fixture) = owner
            .update(cx, |ws, _, cx| {
                let fixture = bootstrap_test_terminal_peer(ws);
                let mut snapshot = main_tab_view(1, "main", &["presented", "main"]);
                split_main_tab(&mut snapshot);
                snapshot["windows"][0]["layers"][0]["layout"]["split"]["before"]["block_id"] = json!("presented-pane");
                show_test_snapshot(ws, snapshot.clone());
                let (tx, jobs) = ordered_queue::channel();
                ws.ordered_tx = Some(tx);
                let presenter = if floating {
                    snapshot["windows"][0]["layers"][0]["kind"] = json!("floating");
                    snapshot["windows"][0]["layers"][0]["layer_id"] = json!("split-float");
                    show_test_snapshot(ws, snapshot.clone());
                    let scope = Scope::Layer { tab: "presented".into(), layer: "split-float".into() };
                    ws.open_test_presenter_scope(scope, cx).downcast().unwrap()
                } else {
                    present(ws, "presented", cx)
                };
                (presenter, snapshot, jobs, fixture)
            })
            .unwrap();
        let key = SurfaceKey::Presenter(presenter.read(cx).unwrap().token);
        let click = |cx: &mut App, block| {
            owner.update(cx, |ws, _, cx| ws.with_surface(key, |ws| ws.focus_pane(block, cx))).unwrap();
        };
        let admit = |cx: &mut App, revision, block| {
            owner
                .update(cx, |ws, _, _| {
                    let mut view = snapshot.clone();
                    view["revision"] = json!(revision);
                    view["active_window_id"] = json!("presented");
                    view["windows"][0]["focused_block_id"] = json!(block);
                    show_test_snapshot(ws, view);
                    ws.presenters_view_installed();
                    assert_eq!(ws.main_tab_id(), Some("main"));
                })
                .unwrap();
        };
        let target = |cx: &App| {
            let presenter = presenter.read(cx).unwrap();
            owner.read(cx).unwrap().presenter_input_block(presenter.token).map(str::to_owned)
        };

        click(cx, "next");
        let Ordered::Focus { completed: Some(focus), .. } = jobs.try_recv().unwrap() else {
            panic!("expected presenter pane choice");
        };
        admit(cx, 2, "next");
        admit(cx, 3, "presented-pane");
        assert_eq!(target(cx), None);
        focus.finish_revision(Ok(Some(2)));
        assert_eq!(target(cx), None, "the peer-selected pane must not receive input");
        admit(cx, 4, "next");
        assert_eq!(target(cx), None, "later peer focus must not revive a superseded choice");

        click(cx, "next");
        let Ordered::Focus { completed: Some(focus), .. } = jobs.try_recv().unwrap() else {
            panic!("expected a new deliberate choice");
        };
        drop(focus);
        assert_eq!(target(cx), None, "a failed choice must not fall back to the focused pane");

        click(cx, "presented-pane");
        let Ordered::Focus { completed: Some(focus), .. } = jobs.try_recv().unwrap() else {
            panic!("expected a new deliberate choice");
        };
        focus.finish_revision(Ok(Some(5)));
        assert_eq!(target(cx), None);
        admit(cx, 5, "presented-pane");
        assert_eq!(target(cx).as_deref(), Some("presented-pane"));
    });
}

#[::core::prelude::v1::test]
fn checked_pointer_write_does_not_follow_a_reconnected_socket() {
    use crate::workspace::tests::reconnect_test_peer;

    with_test_workspace(module_path!(), "checked_pointer_write_does_not_follow_a_reconnected_socket", |owner, cx| {
        let (rt, listener, mut peer, ctl, target) = owner
            .update(cx, |ws, _, cx| {
                let (rt, listener, peer) = bootstrap_test_terminal_peer(ws);
                show_test_snapshot(ws, main_tab_view(1, "main", &["main", "presented"]));
                let presenter = present(ws, "presented", cx);
                let token = presenter.read(cx).unwrap().token;
                let target = ws.surface_target(Presenter::Window(token), "presented-pane").unwrap();
                let ctl = ws.installed_control().unwrap().clone();
                let terminal = ghostty_vt::Terminal::new(Default::default()).unwrap();
                ws.terminals.install_fixture(&target.block, rex_core::pane::Pane::for_terminal(terminal).unwrap());
                ws.write_addressed_pointer_input(&target, b"before");
                (rt, listener, peer, ctl, target)
            })
            .unwrap();
        let wire = rt.block_on(next_routing_request(&mut peer));
        assert_eq!(wire["payload"]["block_id"], target.block);
        assert_eq!(wire["payload"]["args"]["data"], "before");
        rt.block_on(answer_request(&mut peer, &wire, json!({})));
        drop(peer);
        let mut peer = rt.block_on(reconnect_test_peer(&listener, &ctl, true));
        assert_ne!(ctl.connection(), target.connection);
        owner.update(cx, |ws, _, _| ws.write_addressed_pointer_input(&target, b"stale")).unwrap();
        rt.block_on(no_input(&mut peer));
    });
}

#[::core::prelude::v1::test]
fn restore_fence_allows_only_the_release_of_the_press_already_sent() {
    use rex_core::keys::RexKey;

    with_test_workspace(
        module_path!(),
        "restore_fence_allows_only_the_release_of_the_press_already_sent",
        |owner, cx| {
            let (rt, mut peer, token, mut jobs) = owner
                .update(cx, |ws, _, cx| {
                    let (rt, _, peer) = bootstrap_test_terminal_peer(ws);
                    show_test_snapshot(ws, main_tab_view(1, "main", &["main", "presented", "peer"]));
                    let (tx, jobs) = ordered_queue::channel();
                    ws.ordered_tx = Some(tx);
                    let mut term = ghostty_vt::Terminal::new(Default::default()).unwrap();
                    term.vt_write(b"\x1b[>11u");
                    ws.terminals.install_fixture("main-pane", rex_core::pane::Pane::for_terminal(term).unwrap());
                    present(ws, "presented", cx);
                    ws.send_key_with_prefix(
                        RexKey::named("f5"),
                        &[],
                        Some(PhysicalKey { code: 71, pair_release: true }),
                        cx,
                    );
                    (rt, peer, ws.presented_tab("presented").unwrap(), jobs)
                })
                .unwrap();
            let press = rt.block_on(next_request(&mut peer));
            assert_eq!(press["payload"]["block_id"], "main-pane");
            assert_eq!(press["payload"]["key"]["action"], "press");
            rt.block_on(answer_request(&mut peer, &press, json!({"handled":false})));
            owner
                .update(cx, |ws, _, cx| {
                    ws.restore_presented_tab(token, cx);
                    assert!(ws.post_restore.is_some());
                    ws.send_key_with_prefix(
                        RexKey::named("f6"),
                        &[],
                        Some(PhysicalKey { code: 72, pair_release: true }),
                        cx,
                    );
                    ws.release_terminal_key_code(72, Modifiers::default());
                    ws.release_terminal_key_code(71, Modifiers::default());
                })
                .unwrap();
            assert!(matches!(jobs.try_recv(), Ok(Ordered::PostRestoreView { .. })));
            let release = rt.block_on(next_request(&mut peer));
            assert_eq!(release["payload"]["block_id"], "main-pane");
            assert_eq!(release["payload"]["key"]["action"], "release");
            assert_eq!(release["payload"]["key"]["key"], "f5");
            rt.block_on(no_input(&mut peer));
        },
    );
}
