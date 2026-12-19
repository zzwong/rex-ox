use super::{
    test_peer::Peer,
    tests::{
        attachment_inventory, checked, expect_session_request, no_request, recovery_fixture, seed_timed_out_detach,
        unanswered,
    },
    *,
};

#[tokio::test]
async fn a_late_attachment_invalidates_an_earlier_inventory() {
    tokio::time::timeout(Duration::from_secs(4), async {
        for delivered_first in [false, true] {
            let (mut app, mut msgs, mut peer, _, _) = recovery_fixture().await;
            let seq = app.attach_attempts.begin(Some("late"));
            app.on_msg(AppMsg::SessionOpened {
                seq,
                connection: 1,
                created: false,
                session_id: "late".into(),
                view: Err(control::Unanswered { waited: Duration::from_secs(15) }.into()),
            });
            attachment_inventory(&mut peer, &["s"]).await;
            let earlier_inventory = msgs.recv().await.unwrap();
            let joined = json!({"type":"session_event","payload":{"session_id":"late","event":{
                "type":"client_connected","payload":{"client_id":"fixture"}
            }}});
            if delivered_first {
                app.on_server_event(1, 0, &joined);
                app.on_msg(earlier_inventory);
            } else {
                app.on_msg(earlier_inventory);
                app.on_server_event(1, 0, &joined);
            }
            attachment_inventory(&mut peer, &["s", "late"]).await;
            app.on_msg(msgs.recv().await.unwrap());
            let detach = peer.next().await;
            assert_eq!(detach["method"], "session.detach");
            assert_eq!(detach["payload"]["session_id"], "late");
            peer.answer(&detach, json!({})).await;
            app.on_msg(msgs.recv().await.unwrap());
            assert!(!app.attach_attempts.has_cleanups());
            app.on_server_event(1, 0, &joined);
            attachment_inventory(&mut peer, &["s", "late"]).await;
            app.on_msg(msgs.recv().await.unwrap());
            let detach = peer.next().await;
            assert_eq!(detach["method"], "session.detach");
            assert_eq!(detach["payload"]["session_id"], "late");
            peer.answer(&detach, json!({})).await;
            app.on_msg(msgs.recv().await.unwrap());
            no_request(&mut peer).await;
            app.attachment.control().close();
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn inconclusive_attachment_reads_are_retried_once() {
    tokio::time::timeout(Duration::from_secs(4), async {
        for still_inconclusive in [false, true] {
            let (mut app, mut msgs, mut peer, _, _) = recovery_fixture().await;
            app.track_unopened_session(1, 1, "made".into(), false);
            let first = peer.next().await;
            assert_eq!(first["method"], "client.list");
            peer.send(json!({"type":"response", "id":first["id"], "error":{"code":"unavailable"}})).await;
            let retry = peer.next().await;
            assert_eq!(retry["method"], "client.list");
            assert_ne!(first["id"], retry["id"]);
            let clients = if still_inconclusive {
                json!([])
            } else {
                json!([{"client_id":"fixture", "session_ids":["s", "made"]}])
            };
            peer.answer(&retry, json!({"clients":clients})).await;
            app.on_msg(msgs.recv().await.unwrap());
            if still_inconclusive {
                assert_eq!(app.priority_notice(), Some(ATTACHMENT_UNCONFIRMED));
                assert!(app.attach_attempts.detach_state("made").is_some());
                app.reconcile_extra_attachments();
            } else {
                let detach = peer.next().await;
                assert_eq!(detach["method"], "session.detach");
                assert_eq!(detach["payload"]["session_id"], "made");
                peer.answer(&detach, json!({})).await;
                app.on_msg(msgs.recv().await.unwrap());
                assert!(app.attach_attempts.detach_state("made").is_none());
                assert_ne!(app.status.as_deref(), Some(ATTACHMENT_UNCONFIRMED));
            }
            assert!(tokio::time::timeout(Duration::from_millis(350), peer.next()).await.is_err());
            app.attachment.control().close();
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn an_unconfirmed_detach_is_checked_after_resume_before_any_new_detach() {
    tokio::time::timeout(Duration::from_secs(5), async {
        for still_attached in [false, true] {
            let (mut app, mut msgs, mut first, listener, mut events) = recovery_fixture().await;
            app.track_unopened_session(1, 1, "made".into(), false);
            attachment_inventory(&mut first, &["s", "made"]).await;
            app.on_msg(msgs.recv().await.unwrap());
            let detach = first.next().await;
            assert_eq!(detach["method"], "session.detach");
            assert_eq!(detach["payload"]["session_id"], "made");
            assert!(app.attach_attempts.detach_state("made").is_some());
            drop(first);
            let Some(control::Event::Lost(why)) = events.recv().await else { panic!("expected Lost") };
            app.on_lost(why);
            app.on_msg(msgs.recv().await.unwrap());
            assert!(app.attach_attempts.detach_state("made").is_some());

            let mut next = Peer::accept(&listener, 27, true).await;
            assert!(matches!(events.recv().await, Some(control::Event::Back { connection: 2, resumed: true })));
            app.on_back(2, true);
            let ids: &[&str] = if still_attached { &["s", "made"] } else { &["s"] };
            for _ in 0..2 {
                let read = next.next().await;
                match read["method"].as_str() {
                    Some("client.list") => {
                        next.answer(&read, json!({"clients":[{"client_id":"fixture", "session_ids":ids}]})).await
                    }
                    Some("session.view") => assert_eq!(read["payload"]["session_id"], "s"),
                    _ => panic!("detached before checking the resumed client: {read}"),
                }
            }
            app.on_msg(msgs.recv().await.unwrap());
            if still_attached {
                let detach = next.next().await;
                assert_eq!(detach["method"], "session.detach");
                assert_eq!(detach["payload"]["session_id"], "made");
                next.answer(&detach, json!({})).await;
                app.on_msg(msgs.recv().await.unwrap());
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
async fn a_successful_switch_reconciles_the_previous_session_after_a_lost_detach() {
    tokio::time::timeout(Duration::from_secs(5), async {
        let (mut app, mut msgs, mut first, listener, mut events) = recovery_fixture().await;
        let seq = app.attach_attempts.begin(Some("other"));
        app.on_msg(AppMsg::SessionOpened {
            connection: 1,
            seq,
            session_id: "other".into(),
            created: false,
            view: Ok(json!({"session_id":"other", "revision":1, "windows":[]})),
        });
        let detach = first.next().await;
        assert_eq!(detach["method"], "session.detach");
        assert_eq!(detach["payload"]["session_id"], "s");
        drop(first);
        let Some(control::Event::Lost(why)) = events.recv().await else { panic!("expected Lost") };
        app.on_lost(why);
        let mut next = Peer::accept(&listener, 27, true).await;
        assert!(matches!(events.recv().await, Some(control::Event::Back { connection: 2, resumed: true })));
        app.on_back(2, true);
        app.on_msg(msgs.recv().await.unwrap());
        for _ in 0..2 {
            let read = next.next().await;
            match read["method"].as_str() {
                Some("client.list") => {
                    next.answer(&read, json!({"clients":[{"client_id":"fixture", "session_ids":["s", "other"]}]})).await
                }
                Some("session.view") => assert_eq!(read["payload"]["session_id"], "other"),
                _ => panic!("unexpected request {read}"),
            }
        }
        app.on_msg(msgs.recv().await.unwrap());
        let detach = next.next().await;
        assert_eq!(detach["method"], "session.detach");
        assert_eq!(detach["payload"]["session_id"], "s");
        next.answer(&detach, json!({})).await;
        app.on_msg(msgs.recv().await.unwrap());
        assert!(!app.attach_attempts.has_cleanups());
        assert_eq!(app.attachment.session(), "other");
        no_request(&mut next).await;
        app.attachment.control().close();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn a_timed_out_detach_warns_and_cannot_be_retried_after_resume() {
    tokio::time::timeout(Duration::from_secs(5), async {
        let (mut app, mut msgs, mut first, listener, mut events) = recovery_fixture().await;
        app.attach_attempts.seed_pending_detach(1, 1, "extra");
        app.on_msg(AppMsg::AttachmentDetached {
            connection: 1,
            seq: 1,
            session_id: "extra".into(),
            result: Err(control::Unanswered { waited: Duration::from_secs(15) }.into()),
        });
        assert_eq!(app.priority_notice(), Some(ATTACHMENT_UNCONFIRMED));
        no_request(&mut first).await;
        drop(first);
        let Some(control::Event::Lost(why)) = events.recv().await else { panic!("expected Lost") };
        app.on_lost(why);
        let mut next = Peer::accept(&listener, 27, true).await;
        assert!(matches!(events.recv().await, Some(control::Event::Back { connection: 2, resumed: true })));
        app.on_back(2, true);
        for _ in 0..2 {
            let read = next.next().await;
            match read["method"].as_str() {
                Some("client.list") => {
                    next.answer(&read, json!({"clients":[{"client_id":"fixture", "session_ids":["s", "extra"]}]})).await
                }
                Some("session.view") => assert_eq!(read["payload"]["session_id"], "s"),
                _ => panic!("unexpected request {read}"),
            }
        }
        app.on_msg(msgs.recv().await.unwrap());
        assert_eq!(app.priority_notice(), Some(ATTACHMENT_UNCONFIRMED));
        assert!(app.attach_attempts.detach_state("extra").is_some());
        no_request(&mut next).await;
        app.attachment.control().close();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn switching_back_waits_for_a_timed_out_detach_to_take_effect() {
    tokio::time::timeout(Duration::from_secs(4), async {
        let (mut app, mut msgs, mut peer, _, _) = recovery_fixture().await;
        seed_timed_out_detach(&mut app, 0, "old");
        for ids in [json!(["s", "old"]), json!([null]), json!(["s"])] {
            app.switch_from_picker("old".into(), 1, Some(1));
            let list = peer.next().await;
            assert_eq!(list["method"], "client.list");
            peer.answer(&list, json!({"clients":[{"client_id":"fixture", "session_ids":ids}]})).await;
            app.on_msg(msgs.recv().await.unwrap());
            if ids != json!(["s"]) {
                assert_eq!(app.priority_notice(), Some(DETACH_UNRESOLVED));
                assert!(app.attach_attempts.detach_state("old").is_some());
                no_request(&mut peer).await;
            }
        }
        let attach = peer.next().await;
        assert_eq!(attach["method"], "session.attach");
        assert_eq!(attach["payload"]["session_id"], "old");
        assert!(app.attach_attempts.detach_state("old").is_none());
        app.attachment.control().close();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn an_absent_inventory_waits_for_the_late_join_and_then_detaches_once() {
    tokio::time::timeout(Duration::from_secs(4), async {
        let (mut app, mut msgs, mut peer, _, _) = recovery_fixture().await;
        let seq = app.attach_attempts.begin(Some("late"));
        app.on_msg(AppMsg::SessionOpened {
            connection: 1,
            seq,
            session_id: "late".into(),
            created: false,
            view: Err(unanswered()),
        });
        attachment_inventory(&mut peer, &["s"]).await;
        let absent = checked(&mut msgs, 1, seq, "late").await;
        app.on_msg(absent);
        no_request(&mut peer).await;

        let joined = json!({"type":"session_event","payload":{"session_id":"late","event":{
            "type":"client_connected","payload":{"client_id":"fixture"}
        }}});
        app.on_server_event(1, 0, &joined);
        attachment_inventory(&mut peer, &["s", "late"]).await;
        let present = checked(&mut msgs, 1, seq, "late").await;
        app.on_msg(present);
        let detach = expect_session_request(&mut peer, "session.detach", "late").await;
        peer.answer(&detach, json!({})).await;
        let done = checked(&mut msgs, 1, seq, "late").await;
        app.on_msg(done);
        no_request(&mut peer).await;
        assert_ne!(app.priority_notice(), Some(ATTACHMENT_UNCONFIRMED));
        app.attachment.control().close();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn cleanup_replies_for_another_record_or_connection_are_ignored() {
    tokio::time::timeout(Duration::from_secs(4), async {
        let (mut app, mut msgs, mut peer, _, _) = recovery_fixture().await;
        app.track_unopened_session(1, 7, "extra".into(), false);
        let list = peer.next().await;
        assert_eq!(list["method"], "client.list");
        for (connection, seq) in [(1, 6), (0, 7), (2, 7)] {
            let session_id = "extra".to_owned();
            app.on_msg(AppMsg::AttachmentChecked { connection, seq, session_id, attached: Some(true) });
        }
        app.on_msg(AppMsg::AttachmentDetached {
            connection: 1,
            seq: 6,
            session_id: "extra".into(),
            result: Err(unanswered()),
        });
        no_request(&mut peer).await;
        assert!(app.status.is_none());

        peer.answer(&list, json!({"clients":[{"client_id":"fixture", "session_ids":["s", "extra"]}]})).await;
        let present = checked(&mut msgs, 1, 7, "extra").await;
        app.on_msg(present);
        let detach = expect_session_request(&mut peer, "session.detach", "extra").await;
        app.on_msg(AppMsg::AttachmentDetached {
            connection: 1,
            seq: 6,
            session_id: "extra".into(),
            result: Ok(json!({})),
        });
        peer.answer(&detach, json!({})).await;
        let done = checked(&mut msgs, 1, 7, "extra").await;
        app.on_msg(done);
        no_request(&mut peer).await;
        assert!(app.status.is_none());
        app.attachment.control().close();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn cleanup_continues_on_a_resumed_client_and_is_dropped_by_a_fresh_one() {
    tokio::time::timeout(Duration::from_secs(5), async {
        for resumed in [true, false] {
            let (mut app, mut msgs, first, listener, mut events) = recovery_fixture().await;
            app.track_unopened_session(1, 3, "extra".into(), false);
            let mut first = first;
            assert_eq!(first.next().await["method"], "client.list");
            drop(first);
            let Some(control::Event::Lost(why)) = events.recv().await else { panic!("expected Lost") };
            app.on_lost(why);
            let failed = checked(&mut msgs, 1, 3, "extra").await;
            assert!(matches!(failed, AppMsg::AttachmentChecked { attached: None, .. }));
            app.on_msg(failed);
            assert_ne!(app.priority_notice(), Some(ATTACHMENT_UNCONFIRMED));

            let mut next = Peer::accept(&listener, 27, resumed).await;
            assert!(
                matches!(events.recv().await, Some(control::Event::Back { connection: 2, resumed: r }) if r == resumed)
            );
            app.on_back(2, resumed);
            if resumed {
                for _ in 0..2 {
                    let read = next.next().await;
                    match read["method"].as_str() {
                        Some("client.list") => {
                            next.answer(
                                &read,
                                json!({"clients":[{"client_id":"fixture", "session_ids":["s", "extra"]}]}),
                            )
                            .await
                        }
                        Some("session.view") => assert_eq!(read["payload"]["session_id"], "s"),
                        _ => panic!("unexpected request {read}"),
                    }
                }
                let present = checked(&mut msgs, 2, 3, "extra").await;
                app.on_msg(present);
                let detach = expect_session_request(&mut next, "session.detach", "extra").await;
                next.answer(&detach, json!({})).await;
                let done = checked(&mut msgs, 2, 3, "extra").await;
                app.on_msg(done);
            } else {
                expect_session_request(&mut next, "session.attach", "s").await;
            }
            no_request(&mut next).await;
            app.attachment.control().close();
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn a_join_during_a_detach_rechecks_only_after_the_detach_is_answered() {
    tokio::time::timeout(Duration::from_secs(5), async {
        for still_attached in [false, true] {
            let (mut app, mut msgs, mut peer, _, _) = recovery_fixture().await;
            app.track_unopened_session(1, 4, "extra".into(), false);
            attachment_inventory(&mut peer, &["s", "extra"]).await;
            let present = checked(&mut msgs, 1, 4, "extra").await;
            app.on_msg(present);
            let detach = expect_session_request(&mut peer, "session.detach", "extra").await;

            let joined = json!({"type":"session_event","payload":{"session_id":"extra","event":{
                "type":"client_connected","payload":{"client_id":"fixture"}
            }}});
            app.on_server_event(1, 0, &joined);
            no_request(&mut peer).await;

            peer.answer(&detach, json!({})).await;
            let done = checked(&mut msgs, 1, 4, "extra").await;
            app.on_msg(done);
            let ids: &[&str] = if still_attached { &["s", "extra"] } else { &["s"] };
            attachment_inventory(&mut peer, ids).await;
            let recheck = checked(&mut msgs, 1, 4, "extra").await;
            app.on_msg(recheck);
            if still_attached {
                let detach = expect_session_request(&mut peer, "session.detach", "extra").await;
                peer.answer(&detach, json!({})).await;
                let done = checked(&mut msgs, 1, 4, "extra").await;
                app.on_msg(done);
            }
            no_request(&mut peer).await;
            assert!(app.status.is_none());
            app.attachment.control().close();
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn an_inventory_never_detaches_the_shown_or_wanted_session() {
    tokio::time::timeout(Duration::from_secs(5), async {
        let (mut app, mut msgs, mut peer, _, _) = recovery_fixture().await;
        let reopen = app.attach_attempts.begin(Some("s"));
        app.on_msg(AppMsg::SessionOpened {
            connection: 1,
            seq: reopen,
            session_id: "s".into(),
            created: false,
            view: Err(unanswered()),
        });
        no_request(&mut peer).await;
        let wanted = app.attach_attempts.begin(Some("wanted"));
        app.track_unopened_session(1, wanted, "wanted".into(), false);
        no_request(&mut peer).await;

        app.track_unopened_session(1, 9, "other".into(), false);
        for _ in 0..2 {
            attachment_inventory(&mut peer, &["s", "wanted", "other"]).await;
        }
        let mut replies = Vec::new();
        for _ in 0..2 {
            replies.push(msgs.recv().await.unwrap());
        }
        replies.sort_by_key(|msg| match msg {
            AppMsg::AttachmentChecked { seq, session_id, .. } => (*seq, session_id.clone()),
            _ => panic!("expected an inventory reply"),
        });
        assert!(matches!(&replies[0], AppMsg::AttachmentChecked { connection: 1, seq, session_id, .. } if *seq == reopen && session_id == "s"));
        assert!(matches!(&replies[1], AppMsg::AttachmentChecked { connection: 1, seq: 9, session_id, .. } if session_id == "other"));
        for reply in replies {
            app.on_msg(reply);
        }
        let detach = expect_session_request(&mut peer, "session.detach", "other").await;
        peer.answer(&detach, json!({})).await;
        let done = checked(&mut msgs, 1, 9, "other").await;
        app.on_msg(done);
        no_request(&mut peer).await;
        assert_eq!(app.attach_attempts.target(), Some("wanted"));
        app.attachment.control().close();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn a_timed_out_detach_survives_resume_and_revisits_until_confirmed_absent() {
    tokio::time::timeout(Duration::from_secs(5), async {
        let (mut app, mut msgs, mut first, listener, mut events) = recovery_fixture().await;
        seed_timed_out_detach(&mut app, 2, "old");
        no_request(&mut first).await;
        for ids in [json!(["s", "old"]), json!([null])] {
            app.switch_from_picker("old".into(), 1, Some(1));
            let list = first.next().await;
            assert_eq!(list["method"], "client.list");
            first.answer(&list, json!({"clients":[{"client_id":"fixture", "session_ids":ids}]})).await;
            app.on_msg(msgs.recv().await.unwrap());
            assert_eq!(app.priority_notice(), Some(DETACH_UNRESOLVED));
            no_request(&mut first).await;
        }

        drop(first);
        let Some(control::Event::Lost(why)) = events.recv().await else { panic!("expected Lost") };
        app.on_lost(why);
        let mut next = Peer::accept(&listener, 27, true).await;
        assert!(matches!(events.recv().await, Some(control::Event::Back { connection: 2, resumed: true })));
        app.on_back(2, true);
        for _ in 0..2 {
            let read = next.next().await;
            match read["method"].as_str() {
                Some("client.list") => {
                    next.answer(&read, json!({"clients":[{"client_id":"fixture", "session_ids":["s", "old"]}]})).await
                }
                Some("session.view") => {
                    assert_eq!(read["payload"]["session_id"], "s");
                    next.answer(&read, json!({"session_id":"s", "revision":4, "label":"main", "windows":[]})).await
                }
                _ => panic!("unexpected request {read}"),
            }
        }
        for _ in 0..2 {
            app.on_msg(msgs.recv().await.unwrap());
        }
        assert_eq!(app.priority_notice(), Some(ATTACHMENT_UNCONFIRMED));
        no_request(&mut next).await;

        app.render_to(&mut Vec::new()).unwrap();
        app.switch_from_picker("old".into(), 2, Some(2));
        let list = next.next().await;
        assert_eq!(list["method"], "client.list");
        next.answer(&list, json!({"clients":[{"client_id":"fixture", "session_ids":["s"]}]})).await;
        app.on_msg(msgs.recv().await.unwrap());
        expect_session_request(&mut next, "session.attach", "old").await;
        app.attachment.control().close();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn resuming_a_fresh_client_still_needs_attach_if_its_first_back_was_skipped() {
    tokio::time::timeout(Duration::from_secs(5), async {
        let (mut app, _msgs, first, listener, mut events) = recovery_fixture().await;
        drop(first);
        let second = Peer::accept(&listener, 27, false).await;
        drop(second);
        let mut third = Peer::accept(&listener, 27, true).await;
        for (expected, expected_resume) in [(2, false), (3, true)] {
            let Some(control::Event::Lost(why)) = events.recv().await else { panic!("expected Lost") };
            app.on_lost(why);
            let Some(control::Event::Back { connection, resumed }) = events.recv().await else {
                panic!("expected Back");
            };
            assert_eq!((connection, resumed), (expected, expected_resume));
            app.on_back(connection, resumed);
            if expected == 2 {
                assert_eq!(app.attachment.generation(), 1, "a superseded Back cannot advance the accepted handshake");
                assert!(app.attachment.offline_reason().is_some());
            }
        }
        assert!(app.accepts(3));
        let attach = third.next().await;
        assert_eq!(attach["method"], "session.attach");
        assert_eq!(attach["payload"]["session_id"], "s");
        app.attachment.control().close();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn a_destruction_delivered_before_lost_still_detaches() {
    tokio::time::timeout(Duration::from_secs(4), async {
        let (mut app, _msgs, mut first, listener, mut events) = recovery_fixture().await;
        first.send(json!({"type":"event", "payload":{"type":"session_destroyed", "payload":{"session_id":"s"}}})).await;
        let Some(control::Event::Server { connection, event, .. }) = events.recv().await else {
            panic!("expected destruction")
        };
        drop(first);
        let _next = Peer::accept(&listener, 27, false).await;
        assert!(!app.accepts(connection));
        assert_eq!(app.on_server_event(connection, 0, &event).as_deref(), Some("the session was destroyed"));
        app.attachment.control().close();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn destruction_on_a_superseded_resume_still_detaches() {
    tokio::time::timeout(Duration::from_secs(4), async {
        let (mut app, _, first, listener, mut events) = recovery_fixture().await;
        drop(first);
        let mut second = Peer::accept(&listener, 27, true).await;
        second
            .send(json!({"type":"event", "payload":{"type":"session_destroyed", "payload":{"session_id":"s"}}}))
            .await;
        let Some(control::Event::Lost(why)) = events.recv().await else { panic!("expected Lost") };
        app.on_lost(why);
        let Some(control::Event::Back { connection, resumed }) = events.recv().await else { panic!("expected Back") };
        let Some(control::Event::Server { connection: source, event, .. }) = events.recv().await else {
            panic!("expected destruction")
        };
        drop(second);
        let _third = Peer::accept(&listener, 27, true).await;
        app.on_back(connection, resumed);
        assert_eq!(app.on_server_event(source, 0, &event).as_deref(), Some("the session was destroyed"));
        app.attachment.control().close();
    })
    .await
    .unwrap();
}
