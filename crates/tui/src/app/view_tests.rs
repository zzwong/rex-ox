use super::{
    test_peer::Peer,
    tests::{no_request, recovery_fixture, recovery_fixture_with_view},
    *,
};

#[tokio::test]
async fn shown_view_updates_only_for_the_current_session_at_its_revision_floor() {
    let (mut app, _, mut peer, _, _) = recovery_fixture().await;
    let original = app.attachment.raw_view().clone();
    for (source, session, view) in [
        (1, "s", json!({"session_id":"s", "revision":3})),
        (1, "s", json!({"session_id":"other", "revision":99})),
        (1, "other", json!({"revision":99})),
        (0, "s", json!({"revision":99})),
    ] {
        let epoch = app.display.epoch();
        app.on_msg(AppMsg::View { connection: source, session_id: session.into(), view: Some(view) });
        assert_eq!(app.attachment.raw_view(), &original);
        assert!(app.attachment.accepted_on(1));
        assert_eq!(app.display.epoch(), epoch);
    }
    let epoch = app.display.epoch();
    let equal = json!({"session_id":"s", "revision":4, "label":"equal"});
    app.on_view(1, equal.clone());
    assert_eq!(app.attachment.raw_view(), &equal);
    assert_eq!(app.display.epoch(), epoch);
    assert!(app.prev.is_some());
    let newer = json!({"revision":5, "label":"omitted ID"});
    app.on_view(1, newer.clone());
    assert_eq!(app.attachment.session(), "s");
    assert_eq!(app.attachment.raw_view(), &newer);
    assert!(app.attachment.accepted_on(1));
    assert_eq!(app.display.epoch(), epoch + 1);
    assert!(app.prev.is_some());
    no_request(&mut peer).await;
}

#[tokio::test]
async fn shown_view_retained_until_a_recovered_reply_even_at_a_lower_or_equal_revision() {
    tokio::time::timeout(Duration::from_secs(5), async {
        for revision in [2, 4] {
            let (mut app, mut msgs, first, listener, mut events) = recovery_fixture().await;
            let original = app.attachment.raw_view().clone();
            drop(first);
            let mut next = Peer::accept(&listener, 27, true).await;
            let Some(control::Event::Lost(why)) = events.recv().await else { panic!("expected Lost") };
            app.on_lost(why);
            assert_eq!(app.attachment.session(), "s");
            assert_eq!(app.attachment.raw_view(), &original);
            assert!(!app.attachment.has_view_stamp());
            assert!(app.prev.is_some());
            assert!(matches!(events.recv().await, Some(control::Event::Back { connection: 2, resumed: true })));
            app.on_back(2, true);
            assert_eq!(app.attachment.raw_view(), &original);
            assert!(!app.attachment.has_view_stamp());
            assert!(!app.attachment.reopen_failed());
            let read = next.next().await;
            assert_eq!(read["method"], "session.view");
            assert_eq!(read["payload"], json!({"session_id":"s"}));
            no_request(&mut next).await;
            let epoch = app.display.epoch();
            let recovered = json!({"revision":revision, "label":"recovered"});
            next.answer(&read, recovered.clone()).await;
            app.on_msg(msgs.recv().await.unwrap());
            assert_eq!(app.attachment.raw_view(), &recovered);
            assert_eq!(app.attachment.session(), "s");
            assert!(app.attachment.accepted_on(2));
            assert_eq!(app.display.epoch(), epoch + 1);
            assert!(app.prev.is_none());
            assert_eq!(app.display.displayed(), None);
            no_request(&mut next).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn shown_view_rereads_an_announced_revision_for_the_new_session_only_after_open() {
    tokio::time::timeout(Duration::from_secs(5), async {
        let (mut app, mut msgs, mut peer, _, _) = recovery_fixture().await;
        app.on_server_event(
            1,
            1,
            &json!({"type":"session_event", "payload":{"session_id":"other", "event":{
                "type":"session_view_changed", "payload":{"revision":8}
            }}}),
        );
        assert_eq!(app.attachment.session(), "s");
        assert_eq!(app.attachment.revision(), 4);
        no_request(&mut peer).await;
        let seq = app.attach_attempts.begin(Some("other"));
        app.on_msg(AppMsg::SessionOpened {
            connection: 1,
            seq,
            session_id: "other".into(),
            created: false,
            view: Ok(json!({"session_id":"other", "revision":3})),
        });
        assert_eq!(app.attachment.session(), "other");
        assert!(app.attachment.accepted_on(1));
        let detach = peer.next().await;
        assert_eq!(detach["method"], "session.detach");
        assert_eq!(detach["payload"], json!({"session_id":"s"}));
        let read = peer.next().await;
        assert_eq!(read["method"], "session.view");
        assert_eq!(read["payload"], json!({"session_id":"other"}));
        peer.answer(&detach, json!({})).await;
        peer.answer(&read, json!({"session_id":"other", "revision":8})).await;
        app.on_msg(msgs.recv().await.unwrap());
        app.on_msg(msgs.recv().await.unwrap());
        assert_eq!(app.attachment.revision(), 8);
        no_request(&mut peer).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn empty_live_session_shows_recovery_shortcuts() {
    let empty = json!({"session_id":"s", "revision":4, "label":"main"});
    let (mut app, _msgs, peer, listener, mut events) = recovery_fixture_with_view(empty.clone()).await;
    let paint = |app: &mut App| {
        app.render_to(&mut Vec::new()).unwrap();
        let frame = app.prev.as_ref().unwrap();
        (0..frame.rows)
            .map(|y| (0..frame.cols).map(|x| frame.get(x, y).unwrap().text.as_str()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    };
    let hint = "No windows in this session";
    let painted = paint(&mut app);
    assert!(painted.contains(hint));
    assert!(painted.contains(&format!("{} for a new window", app.bindings.shortcut(Command::NewWindow))));
    assert!(painted.contains(&format!("{} for sessions", app.bindings.shortcut(Command::Sessions))));

    app.bindings = Bindings::parse_fixture(br#"{"prefix":"ctrl+a","bindings":{"new-window":["v"]}}"#).unwrap();
    let painted = paint(&mut app);
    assert!(painted.contains("^a v for a new window"));
    assert!(painted.contains("^a s for sessions"));

    drop(peer);
    let Ok(Some(control::Event::Lost(why))) = tokio::time::timeout(Duration::from_secs(5), events.recv()).await else {
        panic!("expected Lost");
    };
    app.on_lost(why);
    assert_eq!(app.attachment.raw_view(), &empty);
    assert!(!paint(&mut app).contains(hint), "retained offline view");
    let _resumed = tokio::time::timeout(Duration::from_secs(5), Peer::accept(&listener, 27, true)).await.unwrap();
    assert!(matches!(events.recv().await, Some(control::Event::Back { connection: 2, resumed: true })));
    app.on_back(2, true);
    assert!(!paint(&mut app).contains(hint), "unconfirmed view");

    let (mut app, _msgs, _peer, _listener, _events) = recovery_fixture_with_view(json!({"session_id":"s"})).await;
    assert!(!paint(&mut app).contains(hint), "missing revision on attach");
    app.on_view(1, json!({"revision":4, "windows":[]}));
    assert!(paint(&mut app).contains(hint), "explicit empty window list");
    app.attachment.note_change(1, "s", 5);
    assert!(!paint(&mut app).contains(hint), "newer view announced");
    for incomplete in [
        json!({"revision":5}),
        json!({"session_id":"s", "revision":5, "active_window_id":"w"}),
        json!({"session_id":"s", "revision":5, "windows":null}),
    ] {
        app.on_view(1, incomplete);
        assert!(!paint(&mut app).contains(hint), "incomplete window list");
    }
    app.on_view(1, json!({"revision":6, "windows":[{"window_id":"w", "layers":[]}]}));
    assert!(!paint(&mut app).contains(hint), "window exists without an active ID");
    app.on_view(1, json!({"session_id":"s", "revision":7, "label":"main"}));
    assert!(paint(&mut app).contains(hint), "server view after the last window exits");
    app.show_closed_session();
    let painted = paint(&mut app);
    assert!(painted.contains("Session closed"));
    assert!(!paint(&mut app).contains(hint));
}

#[tokio::test]
async fn a_later_event_can_recover_the_view_after_a_failed_read() {
    tokio::time::timeout(Duration::from_secs(5), async {
        let (mut app, mut msgs, first, listener, mut events) = recovery_fixture().await;
        drop(first);
        let mut next = Peer::accept(&listener, 27, true).await;
        let Some(control::Event::Lost(why)) = events.recv().await else { panic!("expected Lost") };
        app.on_lost(why);
        assert!(matches!(events.recv().await, Some(control::Event::Back { connection: 2, resumed: true })));
        app.on_back(2, true);
        let failed = next.next().await;
        assert_eq!(failed["method"], "session.view");
        next.send(json!({"type":"response", "id":failed["id"], "error":{"code":"unavailable"}})).await;
        app.on_msg(msgs.recv().await.unwrap());
        assert_eq!(app.priority_notice(), Some(SESSION_NOT_REOPENED));
        app.on_server_event(
            2,
            0,
            &json!({"type":"session_event", "payload":{"session_id":"s", "event":{
                "type":"session_view_changed", "payload":{"revision":4}
            }}}),
        );
        let read = next.next().await;
        assert_eq!(read["method"], "session.view");
        next.answer(&read, app.attachment.raw_view().clone()).await;
        app.on_msg(msgs.recv().await.unwrap());
        assert_eq!(app.display.displayed(), None);
        app.render_to(&mut Vec::new()).unwrap();
        assert_eq!(app.display.displayed(), Some(2));
        app.on_msg(AppMsg::View { connection: 2, session_id: "s".into(), view: None });
        assert!(app.priority_notice().is_none());
        app.attachment.control().close();
    })
    .await
    .unwrap();
}
