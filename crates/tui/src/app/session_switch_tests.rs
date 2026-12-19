use super::{
    test_peer::Peer,
    tests::{
        answer_open, attachment_inventory, expect_session_request, host_reader, install_picker, key, no_request,
        open_new_session_prompt, prefix, received_key, recovery_fixture, recovery_fixture_with_view,
    },
    *,
};

#[tokio::test]
async fn rename_draft_cannot_follow_a_delayed_session_switch() {
    tokio::time::timeout(Duration::from_secs(5), async {
        let (mut app, mut msgs, mut peer, _, _) = recovery_fixture().await;
        app.switch_from_picker("other".into(), 1, Some(1));
        let attach = expect_session_request(&mut peer, "session.attach", "other").await;
        prefix(&mut app);
        key(&mut app, KeyCode::Char('$'), KeyModifiers::NONE);
        key(&mut app, KeyCode::Char('x'), KeyModifiers::NONE);
        assert!(matches!(&app.overlay, Some(Overlay::Prompt { text, .. }) if text == "mainx"));
        answer_open(&mut peer, &attach, "other", 5).await;
        app.on_msg(msgs.recv().await.unwrap());
        let detach = expect_session_request(&mut peer, "session.detach", "s").await;
        peer.answer(&detach, json!({})).await;
        app.on_msg(msgs.recv().await.unwrap());
        assert_eq!(app.attachment.session(), "other");
        app.render_to(&mut Vec::new()).unwrap();
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        assert!(app.overlay.is_none());
        no_request(&mut peer).await;

        prefix(&mut app);
        key(&mut app, KeyCode::Char('$'), KeyModifiers::NONE);
        key(&mut app, KeyCode::Char('y'), KeyModifiers::NONE);
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        let rename = peer.next().await;
        assert_eq!(rename["method"], "session.set_label");
        assert_eq!(rename["payload"], json!({"session_id":"other", "label":"y"}));
        peer.answer(&rename, json!({})).await;
        no_request(&mut peer).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn a_paste_started_while_attaching_cannot_type_in_the_next_session() {
    tokio::time::timeout(Duration::from_secs(5), async {
        let (mut app, mut msgs, mut peer, _, _) = recovery_fixture().await;
        let (mut reader, mut host) = host_reader(&mut app);
        app.switch_from_picker("other".into(), 1, Some(1));
        let attach = expect_session_request(&mut peer, "session.attach", "other").await;
        host.write_all(b"a\x1b[200~old").unwrap();
        let previous = reader.recv().await.unwrap();
        answer_open(&mut peer, &attach, "other", 5).await;
        app.on_msg(msgs.recv().await.unwrap());
        expect_session_request(&mut peer, "session.detach", "s").await;
        app.render_to(&mut Vec::new()).unwrap();
        assert_ne!(previous.workspace, app.display.workspace());
        host.write_all(b" trailing\rlines\x1b[201~b").unwrap();
        let fresh = reader.recv().await.unwrap();
        assert_eq!(fresh, received_key(&app, KeyCode::Char('b'), KeyModifiers::NONE));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn superseded_switch_cleans_up_quietly_in_both_reply_orders() {
    tokio::time::timeout(Duration::from_secs(5), async {
        for newest_first in [false, true] {
            let (mut app, mut msgs, mut peer, _, _) = recovery_fixture().await;
            app.switch_from_picker("older".into(), 1, Some(1));
            let older = expect_session_request(&mut peer, "session.attach", "older").await;
            app.switch_from_picker("newest".into(), 1, Some(1));
            let newest = expect_session_request(&mut peer, "session.attach", "newest").await;
            assert!(app.opening_session("older"));
            assert!(app.opening_session("newest"));
            let replies = [("older", older), ("newest", newest)];
            let mut shown = "s";
            for (id, request) in if newest_first { [1, 0] } else { [0, 1] }.map(|i| &replies[i]) {
                answer_open(&mut peer, request, id, 5).await;
                app.on_msg(msgs.recv().await.unwrap());
                assert!(!app.opening_session(id));
                let detach = if *id == "newest" {
                    shown = "newest";
                    "s"
                } else {
                    attachment_inventory(&mut peer, &[shown, "older"]).await;
                    app.on_msg(msgs.recv().await.unwrap());
                    "older"
                };
                assert_eq!(app.attachment.session(), shown);
                let request = expect_session_request(&mut peer, "session.detach", detach).await;
                peer.answer(&request, json!({})).await;
                app.on_msg(msgs.recv().await.unwrap());
                assert!(app.status.is_none());
                no_request(&mut peer).await;
            }
            assert_eq!(app.attachment.session(), "newest");
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn selecting_the_shown_session_cancels_the_switch_but_cleans_up_the_late_open() {
    tokio::time::timeout(Duration::from_secs(5), async {
        let (mut app, mut msgs, mut peer, _, _) = recovery_fixture().await;
        app.switch_from_picker("other".into(), 1, Some(1));
        let attach = expect_session_request(&mut peer, "session.attach", "other").await;
        app.switch_from_picker("s".into(), 1, Some(1));
        assert!(app.opening_session("other"));
        no_request(&mut peer).await;
        answer_open(&mut peer, &attach, "other", 5).await;
        app.on_msg(msgs.recv().await.unwrap());
        attachment_inventory(&mut peer, &["s", "other"]).await;
        app.on_msg(msgs.recv().await.unwrap());
        let detach = expect_session_request(&mut peer, "session.detach", "other").await;
        peer.answer(&detach, json!({})).await;
        app.on_msg(msgs.recv().await.unwrap());
        assert_eq!(app.attachment.session(), "s");
        assert!(app.status.is_none());
        no_request(&mut peer).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn a_superseded_create_reports_created_but_not_opened_without_attaching_it() {
    tokio::time::timeout(Duration::from_secs(5), async {
        let (mut app, mut msgs, mut peer, _, _) = recovery_fixture().await;
        open_new_session_prompt(&mut app, 1);
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        let create = peer.next().await;
        assert_eq!(create["method"], "session.create");
        assert_eq!(create["payload"]["label"], "w");
        assert_eq!(app.attach_attempts.target(), None);
        app.render_to(&mut Vec::new()).unwrap();
        app.switch_from_picker("other".into(), 1, Some(1));
        let attach = expect_session_request(&mut peer, "session.attach", "other").await;
        peer.answer(&create, json!({"session_id":"made"})).await;
        app.on_msg(msgs.recv().await.unwrap());
        assert_eq!(app.status.as_deref(), Some(SESSION_CREATED_NOT_OPENED));
        assert_eq!(app.attach_attempts.target(), Some("other"));
        assert!(!app.opening_session("made"));
        no_request(&mut peer).await;
        answer_open(&mut peer, &attach, "other", 5).await;
        app.on_msg(msgs.recv().await.unwrap());
        assert_eq!(app.attachment.session(), "other");
        expect_session_request(&mut peer, "session.detach", "s").await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn a_superseded_reopen_of_the_shown_session_can_refresh_it_before_the_switch() {
    tokio::time::timeout(Duration::from_secs(5), async {
        let (mut app, mut msgs, mut peer, _, _) = recovery_fixture().await;
        let workspace = app.display.workspace();
        let reopen = app.attach_attempts.start_recovery("s");
        app.open_session(1, reopen, "s".into(), false);
        let refresh = expect_session_request(&mut peer, "session.attach", "s").await;
        app.switch_from_picker("other".into(), 1, Some(1));
        let attach = expect_session_request(&mut peer, "session.attach", "other").await;
        answer_open(&mut peer, &refresh, "s", 5).await;
        app.on_msg(msgs.recv().await.unwrap());
        assert_eq!(app.attachment.session(), "s");
        assert_eq!(app.attachment.revision(), 5);
        assert_eq!(app.display.workspace(), workspace);
        assert_eq!(app.attach_attempts.target(), Some("other"));
        no_request(&mut peer).await;
        answer_open(&mut peer, &attach, "other", 2).await;
        app.on_msg(msgs.recv().await.unwrap());
        assert_eq!(app.attachment.session(), "other");
        assert_eq!(app.attachment.revision(), 2);
        assert_eq!(app.display.workspace(), workspace + 1);
        expect_session_request(&mut peer, "session.detach", "s").await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn destruction_of_an_unshown_target_marks_only_its_socket_and_local_close_marks_all() {
    let (mut app, _, mut peer, _, _) = recovery_fixture().await;
    for (seq, connection, id) in [(1, 1, "other"), (2, 2, "other"), (3, 1, "s"), (4, 2, "s")] {
        app.attach_attempts.register_open(seq, connection, id);
    }
    let destroyed = json!({"type":"session_destroyed", "payload":{"session_id":"other"}});
    assert!(app.on_server_event(1, 1, &destroyed).is_none());
    assert!(app.attach_attempts.opening_destroyed(1));
    assert!(!app.attach_attempts.opening_destroyed(2));
    assert!(!app.attach_attempts.opening_destroyed(3));
    app.show_closed_session();
    assert!(app.attach_attempts.opening_destroyed(1));
    assert!(!app.attach_attempts.opening_destroyed(2));
    assert!(app.attach_attempts.opening_destroyed(3));
    assert!(app.attach_attempts.opening_destroyed(4));
    app.on_msg(AppMsg::SessionOpened {
        connection: 1,
        seq: 3,
        session_id: "s".into(),
        created: false,
        view: Ok(json!({"session_id":"s", "revision":7})),
    });
    assert!(app.attachment.is_closed());
    assert!(!app.opening_session("s"));
    no_request(&mut peer).await;
}

#[tokio::test]
async fn a_delayed_reverse_landing_releases_its_attach_after_a_newer_switch() {
    tokio::time::timeout(Duration::from_secs(5), async {
        fn focused(id: &str) -> Value {
            json!({"session_id":id, "revision":5, "active_window_id":"tab", "windows":[{
                "window_id":"tab", "focused_block_id":"pane", "layers":[{
                    "kind":"tiled", "layout":{"block_id":"pane"},
                    "blocks":[{"block_id":"pane", "flavor":"org.example.fixture"}]
                }]
            }]})
        }
        let (mut app, mut msgs, mut peer, _, _) = recovery_fixture_with_view(focused("s")).await;
        prefix(&mut app);
        key(&mut app, KeyCode::Char('<'), KeyModifiers::SHIFT);
        let reverse = peer.next().await;
        assert_eq!(reverse["method"], "focus_history.reverse");
        peer.answer(
            &reverse,
            json!({"reversed":true,"cursor":7,"session_id":"history",
                                    "window_id":"tab","block_id":"pane"}),
        )
        .await;
        app.on_msg(msgs.recv().await.unwrap());
        let attach = expect_session_request(&mut peer, "session.attach", "history").await;
        peer.answer(&attach, json!({"view":focused("history")})).await;
        app.on_msg(msgs.recv().await.unwrap());
        let landing = expect_session_request(&mut peer, "session.view", "history").await;
        assert!(app.opening_session("history"));

        app.switch_from_picker("chosen".into(), 1, Some(1));
        let chosen = expect_session_request(&mut peer, "session.attach", "chosen").await;
        answer_open(&mut peer, &chosen, "chosen", 1).await;
        app.on_msg(msgs.recv().await.unwrap());
        let detach = expect_session_request(&mut peer, "session.detach", "s").await;
        peer.answer(&detach, json!({})).await;
        app.on_msg(msgs.recv().await.unwrap());
        assert!(!app.navigation.pending());
        assert!(app.opening_session("history"));

        peer.answer(&landing, focused("history")).await;
        app.on_msg(msgs.recv().await.unwrap());
        attachment_inventory(&mut peer, &["chosen", "history"]).await;
        app.on_msg(msgs.recv().await.unwrap());
        let detach = expect_session_request(&mut peer, "session.detach", "history").await;
        peer.answer(&detach, json!({})).await;
        app.on_msg(msgs.recv().await.unwrap());
        assert_eq!(app.attachment.session(), "chosen");
        assert!(!app.opening_session("history"));
        assert!(app.status.is_none());
        no_request(&mut peer).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn undo_from_an_old_selection_cannot_open_its_restored_session() {
    tokio::time::timeout(Duration::from_secs(5), async {
        let (mut app, mut msgs, mut peer, _, _) = recovery_fixture().await;
        app.undo_close(CommandContext { connection: Some(1), layout_epoch: None });
        let undo = peer.next().await;
        assert_eq!(undo["method"], "client.undo_close");
        assert_eq!(undo["payload"], json!({}));
        app.switch_from_picker("chosen".into(), 1, Some(1));
        let attach = expect_session_request(&mut peer, "session.attach", "chosen").await;
        peer.answer(&undo, json!({"session_id":"restored"})).await;
        app.on_msg(msgs.recv().await.unwrap());
        assert_eq!(app.status.as_deref(), Some("Reopened"));
        assert_eq!(app.attachment.session(), "s");
        no_request(&mut peer).await;
        answer_open(&mut peer, &attach, "chosen", 5).await;
        app.on_msg(msgs.recv().await.unwrap());
        assert_eq!(app.attachment.session(), "chosen");
        expect_session_request(&mut peer, "session.detach", "s").await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn switching_away_during_reattach_cleans_up_after_the_attach_finishes() {
    tokio::time::timeout(Duration::from_secs(5), async {
        let (mut app, mut msgs, first, listener, mut events) = recovery_fixture().await;
        drop(first);
        let mut peer = Peer::accept(&listener, 27, false).await;
        let Some(control::Event::Lost(why)) = events.recv().await else { panic!("expected Lost") };
        app.on_lost(why);
        let Some(control::Event::Back { connection, resumed }) = events.recv().await else { panic!("expected Back") };
        app.on_back(connection, resumed);
        let recover = peer.next().await;
        assert_eq!(recover["method"], "session.attach");
        assert_eq!(recover["payload"]["session_id"], "s");
        let list = vec![session::SessionEntry { id: "other".into(), label: "other".into() }];
        install_picker(&mut app, connection, list);
        app.render_to(&mut Vec::new()).unwrap();
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        let attach = peer.next().await;
        assert_eq!(attach["method"], "session.attach");
        assert_eq!(attach["payload"]["session_id"], "other");
        peer.answer(&attach, json!({"view":{"session_id":"other", "windows":[]}})).await;
        app.on_msg(msgs.recv().await.unwrap());
        assert_eq!(app.attachment.session(), "other");
        no_request(&mut peer).await;

        peer.answer(&recover, json!({"view":{"session_id":"s", "windows":[]}})).await;
        app.on_msg(msgs.recv().await.unwrap());
        attachment_inventory(&mut peer, &["s", "other"]).await;
        app.on_msg(msgs.recv().await.unwrap());
        let detach = peer.next().await;
        assert_eq!(detach["method"], "session.detach");
        assert_eq!(detach["payload"]["session_id"], "s");
        peer.answer(&detach, json!({})).await;
        app.on_msg(msgs.recv().await.unwrap());
        assert!(!app.attach_attempts.has_cleanups());
        assert_eq!(app.attachment.session(), "other");
        app.attachment.control().close();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn a_switch_cannot_commit_a_view_after_its_target_was_destroyed() {
    tokio::time::timeout(Duration::from_secs(4), async {
        let (mut app, mut msgs, mut peer, _, mut events) = recovery_fixture().await;
        app.switch_from_picker("other".into(), 1, Some(1));
        let attach = peer.next().await;
        peer.send(json!({"type":"event", "payload":{"type":"session_destroyed","payload":{"session_id":"other"}}}))
            .await;
        peer.answer(
            &attach,
            json!({"view":{"session_id":"other", "windows":[{"layers":[{"blocks":[{"block_id":"pane"}]}]}]}}),
        )
        .await;
        // Let the reply win the select while destruction is still queued.
        let opened = msgs.recv().await.unwrap();
        assert!(app.deliver_msg(opened, &mut events).is_none());
        assert_eq!(app.attachment.session(), "s");
        assert_eq!(app.priority_notice(), Some(SESSION_NOT_OPENED));
        no_request(&mut peer).await;
        app.attachment.control().close();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn interrupted_opens_report_failure_and_only_clean_up_a_resumed_client() {
    tokio::time::timeout(Duration::from_secs(5), async {
        for (created, resumed, lost_first) in
            [(true, true, true), (true, false, false), (false, true, false), (false, false, true)]
        {
            let (mut app, mut msgs, mut first, listener, mut events) = recovery_fixture().await;
            if created {
                open_new_session_prompt(&mut app, 1);
                key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
                let create = first.next().await;
                assert_eq!(create["method"], "session.create");
                first.answer(&create, json!({"session_id":"made"})).await;
                app.on_msg(msgs.recv().await.unwrap());
            } else {
                install_picker(&mut app, 1, vec![session::SessionEntry { id: "made".into(), label: "made".into() }]);
                app.render_to(&mut Vec::new()).unwrap();
                key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
            }
            let attach = first.next().await;
            assert_eq!(attach["method"], "session.attach");
            assert_eq!(attach["payload"]["session_id"], "made");
            drop(first);
            let Some(control::Event::Lost(why)) = events.recv().await else { panic!("expected Lost") };
            if lost_first {
                app.on_lost(why.clone());
            }
            app.on_msg(msgs.recv().await.unwrap());
            assert!(app.attach_attempts.detach_state("made").is_some());
            if !lost_first {
                app.on_lost(why);
            }
            assert_eq!(app.attachment.session(), "s");
            assert_eq!(
                app.status.as_deref(),
                Some(if created { SESSION_CREATED_NOT_OPENED } else { SESSION_NOT_OPENED })
            );

            let mut next = Peer::accept(&listener, 27, resumed).await;
            assert!(
                matches!(events.recv().await, Some(control::Event::Back { connection: 2, resumed: r }) if r == resumed)
            );
            app.on_back(2, resumed);
            if resumed {
                // The view read and the inventory may run in either order.
                for _ in 0..2 {
                    let read = next.next().await;
                    match read["method"].as_str() {
                        Some("client.list") => {
                            next.answer(
                                &read,
                                json!({"clients":[{"client_id":"fixture", "session_ids":["s", "made"]}]}),
                            )
                            .await
                        }
                        Some("session.view") => assert_eq!(read["payload"]["session_id"], "s"),
                        _ => panic!("unexpected request {read}"),
                    }
                }
                app.on_msg(msgs.recv().await.unwrap());
                let detach = next.next().await;
                assert_eq!(detach["method"], "session.detach");
                assert_eq!(detach["payload"]["session_id"], "made");
                assert!(app.attach_attempts.detach_state("made").is_some());
                next.answer(&detach, json!({})).await;
                app.on_msg(msgs.recv().await.unwrap());
            } else {
                let recover = next.next().await;
                assert_eq!(recover["method"], "session.attach");
                assert_eq!(recover["payload"]["session_id"], "s");
            }
            assert!(app.attach_attempts.detach_state("made").is_none());
            no_request(&mut next).await;
            app.attachment.control().close();
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn recovery_on_a_fresh_client_preserves_the_interrupted_picker_notice() {
    tokio::time::timeout(Duration::from_secs(4), async {
        let (mut app, mut msgs, mut first, listener, mut events) = recovery_fixture().await;
        app.switch_from_picker("other".into(), 1, Some(1));
        assert_eq!(first.next().await["method"], "session.attach");
        drop(first);
        let mut next = Peer::accept(&listener, 27, false).await;
        for _ in 0..2 {
            app.on_control(events.recv().await.unwrap());
        }
        let recover = next.next().await;
        assert_eq!(recover["payload"]["session_id"], "s");
        app.on_msg(msgs.recv().await.unwrap());
        assert_eq!(app.priority_notice(), Some(SESSION_NOT_OPENED));
        app.attachment.control().close();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn an_interrupted_picker_switch_superseded_by_success_is_cleaned_up_quietly() {
    tokio::time::timeout(Duration::from_secs(5), async {
        for lost_first in [false, true] {
            let (mut app, mut msgs, mut first, listener, mut events) = recovery_fixture().await;
            for id in ["beta", "gamma"] {
                let list = vec![session::SessionEntry { id: id.into(), label: id.into() }];
                install_picker(&mut app, 1, list);
                app.render_to(&mut Vec::new()).unwrap();
                key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
                let attach = first.next().await;
                assert_eq!(attach["method"], "session.attach");
                assert_eq!(attach["payload"]["session_id"], id);
                if id == "gamma" {
                    first.answer(&attach, json!({"view":{"label":id, "windows":[]}})).await;
                    app.on_msg(msgs.recv().await.unwrap());
                }
            }
            assert_eq!(app.attachment.session(), "gamma");
            let detach = first.next().await;
            assert_eq!(detach["method"], "session.detach");
            assert_eq!(detach["payload"]["session_id"], "s");
            first.answer(&detach, json!({})).await;
            app.on_msg(msgs.recv().await.unwrap());
            drop(first);
            let Some(control::Event::Lost(why)) = events.recv().await else { panic!("expected Lost") };
            if lost_first {
                app.on_lost(why.clone());
            }
            app.on_msg(msgs.recv().await.unwrap());
            assert!(app.status.is_none());
            assert!(app.attach_attempts.detach_state("beta").is_some());
            if !lost_first {
                app.on_lost(why);
            }

            let mut next = Peer::accept(&listener, 27, true).await;
            assert!(matches!(events.recv().await, Some(control::Event::Back { connection: 2, resumed: true })));
            app.on_back(2, true);
            for _ in 0..2 {
                let read = next.next().await;
                match read["method"].as_str() {
                    Some("client.list") => {
                        next.answer(
                            &read,
                            json!({"clients":[{"client_id":"fixture", "session_ids":["beta", "gamma"]}]}),
                        )
                        .await
                    }
                    Some("session.view") => assert_eq!(read["payload"]["session_id"], "gamma"),
                    _ => panic!("unexpected request {read}"),
                }
            }
            app.on_msg(msgs.recv().await.unwrap());
            let detach = next.next().await;
            assert_eq!(detach["method"], "session.detach");
            assert_eq!(detach["payload"]["session_id"], "beta");
            next.answer(&detach, json!({})).await;
            app.on_msg(msgs.recv().await.unwrap());
            assert!(app.attach_attempts.detach_state("beta").is_none());
            assert_eq!(app.attachment.session(), "gamma");
            assert!(app.status.is_none());
            no_request(&mut next).await;
            app.attachment.control().close();
        }
    })
    .await
    .unwrap();
}
