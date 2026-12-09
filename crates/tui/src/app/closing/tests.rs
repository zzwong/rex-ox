use super::*;
use crate::app::tests::{key, no_request, prefix, recovery_fixture, recovery_fixture_at};

fn command(app: &mut App, ch: char) {
    app.render_to(&mut Vec::new()).unwrap();
    prefix(app);
    key(app, KeyCode::Char(ch), KeyModifiers::NONE);
}

fn pane_view(revision: u64) -> Value {
    json!({
        "session_id": "s", "revision": revision, "active_window_id": "w", "label": "main",
        "windows": [{"window_id": "w", "focused_block_id": "b"}]
    })
}

#[tokio::test]
async fn scoped_closes_and_undo_use_the_same_connection() {
    tokio::time::timeout(Duration::from_secs(5), async {
        let (mut app, mut msgs, mut peer, _, _) = recovery_fixture().await;
        for (revision, key, method, target, id) in
            [(5, 'x', "block.close", "block_id", "b"), (8, 'X', "session.close_window", "window_id", "w")]
        {
            app.on_view(1, pane_view(revision));
            command(&mut app, key);
            let request = peer.next().await;
            assert_eq!(request["method"], method);
            assert_eq!(request["payload"], json!({"session_id":"s", (target):id, "undoable":true}));
            command(&mut app, 'U');
            no_request(&mut peer).await;
            peer.answer(&request, json!({})).await;
            app.on_msg(msgs.recv().await.unwrap());
            let read = peer.next().await;
            assert_eq!(read["method"], "session.view");
            peer.answer(&read, json!({"session_id":"s", "revision":revision + 1})).await;
            app.on_msg(msgs.recv().await.unwrap());

            command(&mut app, 'U');
            let undo = peer.next().await;
            assert_eq!(undo["method"], "client.undo_close");
            assert_eq!(undo["payload"], json!({}));
            peer.answer(&undo, json!({"session_id":"s", (target):id})).await;
            app.on_msg(msgs.recv().await.unwrap());
            let read = peer.next().await;
            assert_eq!(read["method"], "session.view");
            peer.answer(&read, pane_view(revision + 2)).await;
            app.on_msg(msgs.recv().await.unwrap());
            assert_eq!(app.focused_block().as_deref(), Some("b"));
            assert_eq!(app.status.as_deref(), Some("Reopened"));
        }
        no_request(&mut peer).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn closes_from_r33_ask_rex_to_hold_the_target_for_undo() {
    tokio::time::timeout(Duration::from_secs(5), async {
        for api_revision in [33, rex_core::control::API_REVISION] {
            let (mut app, _msgs, mut peer, _, _) = recovery_fixture_at(api_revision, pane_view(4)).await;
            command(&mut app, 'x');
            let request = peer.next().await;
            assert_eq!(request["method"], "block.close");
            assert_eq!(
                request["payload"],
                json!({"session_id":"s", "block_id":"b", "undoable_for_secs":60}),
                "r{api_revision}"
            );
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn empty_or_expired_history_shows_a_status_without_opening_anything() {
    let (mut app, mut msgs, mut peer, _, _) = recovery_fixture().await;
    command(&mut app, 'U');
    let request = peer.next().await;
    assert_eq!(request["method"], "client.undo_close");
    peer.send(json!({"type":"response", "id":request["id"], "error":{"code":"not_found"}})).await;
    app.on_msg(msgs.recv().await.unwrap());
    assert_eq!(app.status.as_deref(), Some("Nothing to reopen"));
    no_request(&mut peer).await;
}

#[tokio::test]
async fn timeout_checks_the_view_without_repeating_the_close() {
    tokio::time::timeout(Duration::from_secs(20), async {
        let (mut app, mut msgs, mut peer, _, _) = recovery_fixture().await;
        app.on_view(1, pane_view(5));
        command(&mut app, 'x');
        assert_eq!(peer.next().await["method"], "block.close");
        // Keep the production deadline without spending 15 seconds of wall time.
        tokio::time::pause();
        let finished = msgs.recv().await.unwrap();
        tokio::time::resume();
        let AppMsg::CloseFinished { reply: Err(ref error), .. } = finished else {
            panic!("expected an unanswered close");
        };
        assert_eq!(error.downcast_ref::<control::Unanswered>().unwrap().waited, Duration::from_secs(15));
        app.on_msg(finished);
        assert_eq!(app.status.as_deref(), Some(CLOSE_UNCONFIRMED));
        let read = peer.next().await;
        assert_eq!(read["method"], "session.view");
        assert_eq!(read["payload"], json!({"session_id":"s"}));
        peer.answer(&read, json!({"session_id":"s", "revision":6})).await;
        app.on_msg(msgs.recv().await.unwrap());
        assert!(app.focused_block().is_none());
        no_request(&mut peer).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn confirmed_session_close_keeps_the_tui_open_and_undo_attaches_by_reply_id() {
    tokio::time::timeout(Duration::from_secs(5), async {
        let (mut app, mut msgs, mut peer, _, mut events) = recovery_fixture().await;
        command(&mut app, 'S');
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        no_request(&mut peer).await;
        key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        assert!(app.overlay.is_none());

        command(&mut app, 'S');
        app.render_to(&mut Vec::new()).unwrap();
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        let close = peer.next().await;
        assert_eq!(close["method"], "session.destroy");
        assert_eq!(close["payload"], json!({"session_id":"s", "undoable":true}));
        let destroyed = json!({"type":"session_destroyed", "payload":{"session_id":"s"}});
        assert!(app.on_server_event(1, 1, &destroyed).is_none());
        peer.answer(&close, json!({})).await;
        app.deliver_msg(msgs.recv().await.unwrap(), &mut events);
        assert!(app.attachment.is_closed());
        assert_eq!(app.attachment.session(), "s");
        assert!(!app.attachment.has_view_stamp());
        assert!(app.attachment.raw_view().is_null());
        assert_eq!(app.attachment.revision(), 0);
        command(&mut app, 'c');
        no_request(&mut peer).await;

        command(&mut app, 'U');
        let undo = peer.next().await;
        assert_eq!(undo["method"], "client.undo_close");
        peer.answer(&undo, json!({"session_id":"restored"})).await;
        app.on_msg(msgs.recv().await.unwrap());
        let attach = peer.next().await;
        assert_eq!(attach["method"], "session.attach");
        assert_eq!(attach["payload"]["session_id"], "restored");
        peer.answer(&attach, json!({"view":{"session_id":"restored", "revision":8, "label":"restored view"}})).await;
        app.on_msg(msgs.recv().await.unwrap());
        assert_eq!(app.attachment.session(), "restored");
        assert_eq!(app.attachment.raw_view()["label"], "restored view");
        assert_eq!(app.attachment.revision(), 8);
        assert!(!app.attachment.is_closed());
        no_request(&mut peer).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn local_destruction_on_the_superseded_request_socket_keeps_the_session_closed() {
    tokio::time::timeout(Duration::from_secs(5), async {
        use crate::app::test_peer::Peer;
        let (mut app, _, mut first, listener, mut events) = recovery_fixture().await;
        command(&mut app, 'S');
        app.render_to(&mut Vec::new()).unwrap();
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        let close = first.next().await;
        assert_eq!(close["method"], "session.destroy");
        assert_eq!(close["payload"], json!({"session_id":"s", "undoable":true}));
        first.send(json!({"type":"event", "payload":{"type":"session_destroyed", "payload":{"session_id":"s"}}})).await;
        let Some(destroyed @ control::Event::Server { connection: 1, .. }) = events.recv().await else {
            panic!("expected destruction on 1");
        };
        drop(first);
        let mut second = Peer::accept(&listener, 27, true).await;
        assert!(!app.accepts(1));
        assert!(app.on_control(destroyed).is_none());
        assert!(app.attachment.is_closed());
        assert_eq!(app.attachment.session(), "s");
        assert!(!app.attachment.has_view_stamp());
        assert!(app.attachment.raw_view().is_null());
        let Some(lost @ control::Event::Lost(_)) = events.recv().await else { panic!("expected Lost") };
        app.on_control(lost);
        assert!(matches!(events.recv().await, Some(control::Event::Back { connection: 2, resumed: true })));
        app.on_back(2, true);
        assert!(app.accepts(2));
        assert!(!app.attachment.has_view_stamp());
        no_request(&mut second).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn local_destruction_on_a_superseded_resume_keeps_undo_available() {
    destruction_on_superseded_connection(true).await;
}

#[tokio::test]
async fn destruction_on_a_fresh_client_does_not_complete_the_old_close() {
    destruction_on_superseded_connection(false).await;
}

async fn destruction_on_superseded_connection(second_resumed: bool) {
    tokio::time::timeout(Duration::from_secs(5), async {
        use crate::app::test_peer::Peer;
        let (mut app, mut msgs, mut first, listener, mut events) = recovery_fixture().await;
        command(&mut app, 'S');
        app.render_to(&mut Vec::new()).unwrap();
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        let close = first.next().await;
        assert_eq!(close["method"], "session.destroy");
        assert_eq!(close["payload"], json!({"session_id":"s", "undoable":true}));
        drop(first);

        let mut second = Peer::accept(&listener, 27, second_resumed).await;
        second
            .send(json!({"type":"event", "payload":{"type":"session_destroyed", "payload":{"session_id":"s"}}}))
            .await;
        let Some(lost @ control::Event::Lost(_)) = events.recv().await else { panic!("expected Lost on 1") };
        let Some(back @ control::Event::Back { connection: 2, resumed }) = events.recv().await else {
            panic!("expected Back on 2");
        };
        assert_eq!(resumed, second_resumed);
        let Some(destroyed @ control::Event::Server { connection: 2, .. }) = events.recv().await else {
            panic!("expected destruction on 2");
        };
        drop(second);
        let mut third = Peer::accept(&listener, 27, true).await;
        let Some(lost_again @ control::Event::Lost(_)) = events.recv().await else { panic!("expected Lost on 2") };
        let Some(resumed @ control::Event::Back { connection: 3, resumed: true }) = events.recv().await else {
            panic!("expected Back on 3");
        };

        assert!(app.attachment.control().is_up());
        assert_eq!(app.attachment.control().connection(), 3);
        assert_eq!(app.on_control(lost), None);
        assert_eq!(app.on_control(back), None);
        assert_eq!(app.attachment.generation(), 1);
        let reason = app.on_control(destroyed);
        if !second_resumed {
            assert_eq!(reason.as_deref(), Some("the session was destroyed"));
            assert!(!app.attachment.is_closed());
            return;
        }
        assert_eq!(reason, None);
        assert_eq!(app.on_control(lost_again), None);
        assert_eq!(app.on_control(resumed), None);
        assert!(app.accepts(3));
        app.on_msg(msgs.recv().await.unwrap());
        assert!(app.attachment.is_closed());
        assert_eq!(app.status.as_deref(), Some("Session closed"));
        assert_eq!(app.attachment.session(), "s");
        let mut screen = Vec::new();
        app.render_to(&mut screen).unwrap();
        let screen = String::from_utf8(screen).unwrap();
        assert!(screen.contains("Session closed"));
        assert!(screen.contains("to undo"));
        no_request(&mut third).await;
        command(&mut app, 'U');
        let undo = third.next().await;
        assert_eq!(undo["method"], "client.undo_close");
        third.answer(&undo, json!({"session_id":"s"})).await;
        app.on_msg(msgs.recv().await.unwrap());
        let attach = third.next().await;
        assert_eq!(attach["method"], "session.attach");
        assert_eq!(attach["payload"]["session_id"], "s");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn a_closed_stream_cannot_mark_its_restored_pane_as_closed() {
    let (mut app, _msgs, _peer, _, _) = recovery_fixture().await;
    app.terminals.ensure_terminal("b", true, |_| watch::channel(()).0);
    app.terminals.forget("b");
    app.terminals.ensure_terminal("b", true, |_| watch::channel(()).0);
    app.on_data(QueuedData { generation: 2, message: DataMsg::Open { block: "b".into(), nonce: 3 } });
    app.on_data(QueuedData {
        generation: 1,
        message: DataMsg::Closed { block: "b".into(), why: "block closed".into() },
    });
    assert!(app.terminals.pane("b").unwrap().error.is_none());
}
