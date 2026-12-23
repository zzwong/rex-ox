use super::*;

#[::core::prelude::v1::test]
fn a_live_socket_is_neither_an_observed_back_nor_direct_attachment() {
    with_test_workspace(
        module_path!(),
        "a_live_socket_is_neither_an_observed_back_nor_direct_attachment",
        |ws, app| {
            let (rt, listener, peer, ctl, shown) = ws
                .update(app, |ws, _, _| {
                    assert_eq!(ws.endpoint(), "activity-test");
                    assert!(ws.installed_control().is_none() && !ws.is_connected());
                    assert!(ws.shown_id().is_empty() && ws.snapshot().raw().is_null());
                    let (rt, listener, peer) = install_test_terminal_peer_with_report(ws, |error| panic!("{error}"));
                    assert_eq!(ws.shown_id(), "fixture");
                    assert!(ws.snapshot().session_id().is_none(), "fixture snapshot omits session_id");
                    assert_eq!(ws.path_browser_connection("fixture", "b1").unwrap().generation, 1);
                    (rt, listener, peer, ws.installed_control().unwrap().clone(), ws.snapshot().raw().clone())
                })
                .unwrap();
            drop(peer);
            let _replacement = rt.block_on(reconnect_test_peer(&listener, &ctl, false));
            ws.update(app, |ws, window, cx| {
                assert!(ws.is_connected());
                assert_eq!(ctl.connection(), 2);
                assert_eq!(ws.accepted_epoch(), 1);
                assert_eq!(ws.last_direct_epoch(), 1);
                assert_eq!(ws.snapshot().raw(), &shown);
                assert_eq!(ws.forward_connection(), None);
                assert_eq!(ws.current_control_revision(), None);
                assert_eq!(ws.path_browser_connection("fixture", "b1"), None);

                accept_test_terminal_generation(ws, false);
                assert_eq!(ws.forward_connection(), Some(2));
                assert_eq!(ws.last_direct_epoch(), 1);
                assert_eq!(ws.snapshot().raw(), &shown);
                assert_eq!(ws.path_browser_connection("fixture", "b1"), None);

                accept_test_terminal_generation(ws, true);
                assert_eq!(ws.path_browser_connection("fixture", "b1").unwrap().generation, 2);
                assert_eq!(ws.snapshot().raw(), &shown, "direct evidence does not replace the painted snapshot");

                let switched = json!({"revision":9, "windows":[]});
                assert!(install_test_switch(ws, "other-fixture", switched.clone(), cx));
                assert_eq!(ws.shown_id(), "other-fixture");
                assert_eq!(ws.snapshot().raw(), &switched);
                destroy_test_shown(ws, window, cx);
                assert!(ws.was_destroyed());
                assert_eq!(ws.shown_id(), "other-fixture");
                assert_eq!(ws.snapshot().raw(), &switched, "destroy does not erase the painted snapshot");
                ws.displayed.begin_same_id_attach("other-fixture", ws.accepted_epoch());
                assert!(install_test_switch(ws, "other-fixture", switched, cx));
                assert!(!ws.was_destroyed(), "a same-ID restore clears destruction");
            })
            .unwrap();
        },
    );
}

#[::core::prelude::v1::test]
fn a_same_epoch_reinstall_changes_only_the_incarnation() {
    with_test_workspace(module_path!(), "a_same_epoch_reinstall_changes_only_the_incarnation", |ws, app| {
        let _peer = ws
            .update(app, |ws, _, _| {
                let peer = install_test_terminal_peer_with_report(ws, |error| panic!("{error}"));
                let (incarnation, epoch, shown) = (ws.incarnation(), ws.accepted_epoch(), ws.snapshot().raw().clone());
                reinstall_test_control_at_accepted_epoch(ws);
                assert_eq!(ws.incarnation(), incarnation + 1);
                assert_eq!((ws.accepted_epoch(), ws.last_direct_epoch()), (epoch, epoch));
                assert!(ws.current_control(epoch));
                assert_eq!(ws.shown_id(), "fixture");
                assert_eq!(ws.snapshot().raw(), &shown);
                peer
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn skipped_back_preserves_continuity_only_for_a_resumed_client() {
    with_test_workspace(module_path!(), "skipped_back_preserves_continuity_only_for_a_resumed_client", |ws, app| {
        for middle_resumed in [false, true] {
            let (rt, listener, peer, ctl) = ws
                .update(app, |ws, _, _| {
                    let (rt, listener, peer) = bootstrap_test_terminal_peer(ws);
                    (rt, listener, peer, ws.installed_control().unwrap().clone())
                })
                .unwrap();
            drop(peer);
            let middle = rt.block_on(reconnect_test_peer(&listener, &ctl, middle_resumed));
            assert_eq!(ctl.connection(), 2);
            drop(middle);
            let _live = rt.block_on(reconnect_test_peer(&listener, &ctl, true));
            assert_eq!(ctl.connection(), 3);

            ws.update(app, |ws, window, cx| {
                let view = json!({"session_id":"fixture", "revision":7, "windows":[]});
                assert!(ws.apply_view(view.clone()));
                let before = ws.terminals.inbox_generation();
                for (connection, resumed, accepted) in [(2, middle_resumed, false), (3, true, true), (3, true, false)] {
                    let progress = ws.view_progress();
                    ws.on_event(control::Event::Back { connection, resumed }, window, cx);
                    let skipped = connection == 2;
                    assert_eq!(ws.accepted_epoch(), if skipped { 1 } else { 3 });
                    assert_eq!(ws.last_direct_epoch(), 1);
                    assert_eq!(ws.shown_id(), "fixture");
                    assert_eq!(ws.snapshot().raw(), &view);
                    let expected_revision = if skipped || middle_resumed { 7 } else { 0 };
                    assert_eq!(ws.view_floor(), expected_revision);
                    assert_eq!(ws.terminals.inbox_generation(), before + u64::from(!skipped && !middle_resumed));
                    let current_progress = ws.view_progress();
                    assert_eq!(progress.same_channel(&current_progress), !accepted);
                    assert_eq!(*current_progress.borrow(), expected_revision);
                }
            })
            .unwrap();
            ctl.close();
        }
    });
}

#[::core::prelude::v1::test]
fn displayed_view_admission_does_not_follow_a_lease_or_an_announcement() {
    with_test_workspace(
        module_path!(),
        "displayed_view_admission_does_not_follow_a_lease_or_an_announcement",
        |ws, app| {
            ws.update(app, |ws, _, cx| {
                assert!(install_test_switch(ws, "shown", json!({"revision":4,"windows":[]}), cx));
                assert_eq!(ws.last_direct_epoch(), 0);
                let progress = ws.view_progress();
                ws.sidebar_state.note_tab_transfer("shown", 5);
                ws.displayed.announce("shown", 7);
                for (id, revision, installed) in [
                    (Some("other"), 9, false),
                    (None, 4, false),
                    (None, 5, true),
                    (Some("shown"), 5, true),
                    (Some("shown"), 3, false),
                ] {
                    let mut view = json!({"revision":revision,"windows":[]});
                    if let Some(id) = id {
                        view["session_id"] = json!(id);
                    }
                    let before = ws.snapshot().raw().clone();
                    assert_eq!(ws.apply_view(json!({"view":view})), installed, "{id:?} at {revision}");
                    assert_eq!(ws.snapshot().raw(), if installed { &view } else { &before });
                    assert_eq!(ws.shown_id(), "shown");
                    assert_eq!(*progress.borrow(), ws.view_floor());
                    assert!(ws.announced_after("shown", ws.view_floor()));
                }
            })
            .unwrap();
        },
    );
}

#[::core::prelude::v1::test]
fn switch_keeps_old_pixels_on_rejection_but_changes_identity_and_progress_as_before() {
    with_test_workspace(
        module_path!(),
        "switch_keeps_old_pixels_on_rejection_but_changes_identity_and_progress_as_before",
        |ws, app| {
            ws.update(app, |ws, _, cx| {
                let old = json!({"session_id":"shown","revision":4,"windows":[]});
                assert!(install_test_switch(ws, "shown", old.clone(), cx));
                let progress = ws.view_progress();
                let wrong = json!({"session_id":"wrong","revision":9,"windows":[]});
                assert!(!install_test_switch(ws, "shown", wrong.clone(), cx));
                assert!(progress.same_channel(&ws.view_progress()));
                assert_eq!(*progress.borrow(), 4);
                assert_eq!(ws.view_floor(), 0);
                assert_eq!(ws.snapshot().raw(), &old);
                assert!(!install_test_switch(ws, "destination", wrong, cx));
                let destination_progress = ws.view_progress();
                assert!(!progress.same_channel(&destination_progress));
                assert_eq!(*destination_progress.borrow(), 0);
                assert_eq!(ws.shown_id(), "destination");
                assert_eq!(ws.snapshot().raw(), &old);
                assert!(ws.apply_view(json!({"session_id":"destination","revision":1,"windows":[]})));
                assert_eq!(*destination_progress.borrow(), 1);
            })
            .unwrap();
        },
    );
}

/// Sockets to open (wire resumed), Backs to deliver, and the expected accepted epoch, whether
/// the view floor survives, and whether the inbox rotates.
type BackStep<'a> = (&'a [bool], &'a [(u64, bool)], u64, bool, bool);

#[::core::prelude::v1::test]
fn only_a_back_on_the_installed_socket_moves_the_accepted_epoch() {
    with_test_workspace(module_path!(), "only_a_back_on_the_installed_socket_moves_the_accepted_epoch", |ws, app| {
        for middle_resumed in [true, false] {
            let (rt, listener, peer, ctl, incarnation) = ws
                .update(app, |ws, _, _| {
                    let (rt, listener, peer) = bootstrap_test_terminal_peer(ws);
                    (rt, listener, peer, ws.installed_control().unwrap().clone(), ws.incarnation())
                })
                .unwrap();
            let mut peer = Some(peer);
            let mut revision = 6;
            let mut generation = ws.update(app, |ws, _, _| ws.terminals.inbox_generation()).unwrap();
            let steps: [BackStep<'_>; 5] = [
                (&[true], &[(2, true)], 2, true, false),
                (&[false], &[(3, false)], 3, false, true),
                (&[middle_resumed, true], &[(4, middle_resumed)], 3, true, false),
                (&[], &[(5, true)], 5, middle_resumed, !middle_resumed),
                (&[], &[(5, true)], 5, true, false),
            ];
            for (step, (sockets, backs, accepted, keeps_floor, rotates)) in steps.into_iter().enumerate() {
                for &resumed in sockets {
                    drop(peer.take());
                    peer = Some(rt.block_on(reconnect_test_peer(&listener, &ctl, resumed)));
                }
                ws.update(app, |ws, window, cx| {
                    revision += 1;
                    assert!(ws.apply_view(json!({"session_id":"fixture", "revision":revision, "windows":[]})));
                    let live = ctl.connection();
                    assert!(ws.is_connected(), "step {step}");
                    if ws.accepted_epoch() != live {
                        assert!(!ws.current_control(live) && !ws.current_control(ws.accepted_epoch()), "step {step}");
                        assert_eq!(ws.current_control_revision(), None, "step {step}: an unaccepted socket");
                        assert_eq!(ws.forward_connection(), None, "step {step}");
                    }
                    let (progress, before) = (ws.view_progress(), ws.accepted_epoch());
                    for &(connection, resumed) in backs {
                        ws.on_event(control::Event::Back { connection, resumed }, window, cx);
                    }
                    assert_eq!(ws.accepted_epoch(), accepted, "step {step}");
                    assert_eq!(ws.incarnation(), incarnation, "step {step}: Back is not an installation");
                    assert_eq!(ws.last_direct_epoch(), 1, "step {step}");
                    assert_eq!(ws.view_floor(), if keeps_floor { revision } else { 0 }, "step {step}");
                    assert_eq!(ws.terminals.inbox_generation(), generation + u64::from(rotates), "step {step}");
                    generation = ws.terminals.inbox_generation();
                    assert_eq!(progress.same_channel(&ws.view_progress()), before == accepted, "step {step}");
                    if ws.accepted_epoch() == live {
                        let pinned = ctl.connection_info().map(|info| info.revision);
                        assert!(pinned.is_some() && ws.current_control_revision() == pinned, "step {step}");
                        assert_eq!(ws.forward_connection(), Some(live), "step {step}");
                    }
                })
                .unwrap();
            }
            // A fresh Back seen while the socket is down is skipped but still ends continuity.
            drop(peer.take());
            rt.block_on(async {
                tokio::time::timeout(Duration::from_secs(5), async {
                    while ctl.is_up() {
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                })
                .await
                .unwrap();
            });
            ws.update(app, |ws, window, cx| {
                assert!(!ws.is_connected());
                revision += 1;
                assert!(ws.apply_view(json!({"session_id":"fixture", "revision":revision, "windows":[]})));
                ws.on_event(control::Event::Back { connection: 6, resumed: false }, window, cx);
                assert_eq!((ws.accepted_epoch(), ws.view_floor()), (5, revision));
            })
            .unwrap();
            let _live = rt.block_on(reconnect_test_peer(&listener, &ctl, true));
            assert_eq!(ctl.connection(), 6);
            ws.update(app, |ws, window, cx| {
                ws.on_event(control::Event::Back { connection: 6, resumed: true }, window, cx);
                assert_eq!((ws.accepted_epoch(), ws.view_floor(), ws.incarnation()), (6, 0, incarnation));
                assert_eq!(ws.terminals.inbox_generation(), generation + 1);
            })
            .unwrap();
            ctl.close();
        }
    });
}

#[::core::prelude::v1::test]
fn socket_loss_dismisses_a_loading_path_browser() {
    with_test_workspace(module_path!(), "socket_loss_dismisses_a_loading_path_browser", |workspace, cx| {
        workspace
            .update(cx, |ws, window, cx| {
                let (_rt, _peer) = install_test_terminal_peer(ws);
                ws.open_palette(crate::palette::Mode::Dirs(crate::dirs::Purpose::Insert), window, cx);
                let browser = ws.palette.as_ref().unwrap().browse.as_ref().unwrap();
                assert!(browser.start.is_empty() && browser.listing.is_none());
                ws.on_event(control::Event::Lost("fixture socket lost".into()), window, cx);
                assert!(ws.palette.is_none());
            })
            .unwrap();
    });
}
