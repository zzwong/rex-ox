use super::{
    test_peer::Peer,
    tests::{key, no_request, prefix, recovery_fixture, recovery_fixture_at},
    *,
};

#[tokio::test]
async fn command_menu_runs_only_a_painted_choice_on_its_original_connection() {
    tokio::time::timeout(Duration::from_secs(5), async {
        let (mut app, _, mut peer, _, _) = recovery_fixture().await;
        prefix(&mut app);
        key(&mut app, KeyCode::Char('?'), KeyModifiers::NONE);
        let version = peer.next().await;
        assert_eq!(version["method"], "server.version");
        peer.answer(&version, json!({"rex_version": "1.0.1"})).await;
        app.render_to(&mut Vec::new()).unwrap();
        for c in "new-window".chars() {
            key(&mut app, KeyCode::Char(c), KeyModifiers::NONE);
        }
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        assert!(matches!(app.overlay, Some(Overlay::Commands { .. })));
        no_request(&mut peer).await;

        app.render_to(&mut Vec::new()).unwrap();
        app.on_input(Received {
            input: Input::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), KeyInfo::default()),
            workspace: 0,
            target: InputTarget::Pane(None),
        });
        assert_eq!(app.status.as_deref(), Some(CONNECTION_CHANGED));
        no_request(&mut peer).await;

        prefix(&mut app);
        key(&mut app, KeyCode::Char('?'), KeyModifiers::NONE);
        for c in "new-window".chars() {
            key(&mut app, KeyCode::Char(c), KeyModifiers::NONE);
        }
        app.render_to(&mut Vec::new()).unwrap();
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        let request = peer.next().await;
        assert_eq!(request["method"], "session.new_window");
        assert_eq!(request["payload"]["session_id"], "s");
        assert!(app.overlay.is_none());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn command_help_shows_the_server_version_and_negotiated_revision() {
    tokio::time::timeout(Duration::from_secs(5), async {
        let view = json!({"session_id":"s", "revision":4, "label":"main", "windows":[]});
        let (mut app, mut msgs, mut peer, _, _) = recovery_fixture_at(33, view).await;
        prefix(&mut app);
        key(&mut app, KeyCode::Char('?'), KeyModifiers::NONE);
        let request = peer.next().await;
        assert_eq!(request["method"], "server.version");
        assert_eq!(request["payload"], json!({}));
        peer.answer(&request, json!({"rex_version":"1.0.2-snapshot.3317", "api_revision":47})).await;
        app.on_msg(msgs.recv().await.unwrap());
        app.render_to(&mut Vec::new()).unwrap();
        let frame = app.prev.as_ref().unwrap();
        let painted = (0..frame.rows)
            .map(|y| (0..frame.cols).map(|x| frame.get(x, y).unwrap().text.as_str()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(painted.contains("Rex Server 1.0.2-snapshot.3317 · API r33"), "{painted}");
        app.attachment.control().close();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn command_help_says_when_the_server_reports_no_version() {
    tokio::time::timeout(Duration::from_secs(5), async {
        let view = json!({"session_id":"s", "revision":4, "label":"main", "windows":[]});
        let (mut app, mut msgs, mut peer, _, _) = recovery_fixture_at(31, view).await;
        prefix(&mut app);
        key(&mut app, KeyCode::Char('?'), KeyModifiers::NONE);
        let request = peer.next().await;
        assert_eq!(request["method"], "server.version");
        peer.answer(&request, json!({"api_revision":31})).await;
        app.on_msg(msgs.recv().await.unwrap());
        app.render_to(&mut Vec::new()).unwrap();
        let frame = app.prev.as_ref().unwrap();
        let painted = (0..frame.rows)
            .map(|y| (0..frame.cols).map(|x| frame.get(x, y).unwrap().text.as_str()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(painted.contains("Rex Server version not reported · API r31"), "{painted}");
        app.attachment.control().close();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn command_help_says_when_the_server_version_is_unavailable() {
    tokio::time::timeout(Duration::from_secs(5), async {
        let view = json!({"session_id":"s", "revision":4, "label":"main", "windows":[]});
        let (mut app, mut msgs, mut peer, _, _) = recovery_fixture_at(31, view).await;
        prefix(&mut app);
        key(&mut app, KeyCode::Char('?'), KeyModifiers::NONE);
        let request = peer.next().await;
        assert_eq!(request["method"], "server.version");
        peer.send(json!({"type":"response", "id":request["id"], "error":{"code":"method_not_found"}})).await;
        app.on_msg(msgs.recv().await.unwrap());
        app.render_to(&mut Vec::new()).unwrap();
        let frame = app.prev.as_ref().unwrap();
        let painted = (0..frame.rows)
            .map(|y| (0..frame.cols).map(|x| frame.get(x, y).unwrap().text.as_str()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(painted.contains("Rex Server version unavailable · API r31"), "{painted}");
        app.attachment.control().close();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn command_help_ignores_a_stale_server_version_reply_after_reconnect() {
    tokio::time::timeout(Duration::from_secs(5), async {
        let view = json!({"session_id":"s", "revision":4, "label":"main", "windows":[]});
        let (mut app, mut msgs, mut old_peer, listener, mut events) = recovery_fixture_at(27, view).await;
        let painted = |app: &mut App| {
            app.render_to(&mut Vec::new()).unwrap();
            let frame = app.prev.as_ref().unwrap();
            (0..frame.rows)
                .map(|y| (0..frame.cols).map(|x| frame.get(x, y).unwrap().text.as_str()).collect::<String>())
                .collect::<Vec<_>>()
                .join("\n")
        };
        prefix(&mut app);
        key(&mut app, KeyCode::Char('?'), KeyModifiers::NONE);
        let old_request = old_peer.next().await;
        assert_eq!(old_request["method"], "server.version");
        drop(old_peer);
        let mut new_peer = Peer::accept(&listener, 27, true).await;
        let Some(control::Event::Lost(why)) = events.recv().await else { panic!("expected Lost") };
        app.on_lost(why);
        let Some(control::Event::Back { connection, resumed }) = events.recv().await else {
            panic!("expected Back");
        };
        assert_eq!((connection, resumed), (2, true));
        app.on_back(connection, resumed);
        assert!(painted(&mut app).contains("Rex Server version reading… · API r27"));
        let mut new_request = None;
        while new_request.is_none() {
            let request = new_peer.next().await;
            match request["method"].as_str() {
                Some("server.version") => new_request = Some(request),
                Some("session.view") => {}
                other => panic!("unexpected request {other:?}"),
            }
        }
        // The old socket is gone; deliver its late reply by its generation.
        app.on_msg(AppMsg::ServerVersion {
            connection: 1,
            reply: Ok(session::ServerVersion { rex_version: "0.9.0-old".into(), ..Default::default() }),
        });
        assert!(painted(&mut app).contains("Rex Server version reading… · API r27"));
        let new_request = new_request.unwrap();
        new_peer.answer(&new_request, json!({"rex_version":"1.0.2-snapshot.3317"})).await;
        loop {
            let msg = tokio::time::timeout(Duration::from_secs(2), msgs.recv()).await.unwrap().unwrap();
            let done = matches!(&msg, AppMsg::ServerVersion { connection: 2, .. });
            app.on_msg(msg);
            if done {
                break;
            }
        }
        assert!(painted(&mut app).contains("Rex Server 1.0.2-snapshot.3317 · API r27"));
        app.attachment.control().close();
    })
    .await
    .unwrap();
}
