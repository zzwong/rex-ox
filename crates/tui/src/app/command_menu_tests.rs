use super::{
    test_peer::Peer,
    tests::{key, no_request, prefix, recovery_fixture, recovery_fixture_at},
    *,
};

fn notes_view() -> Value {
    let mut view = json!({"session_id":"s", "revision":4, "active_window_id":"w", "windows":[{
        "window_id":"w", "focused_block_id":"b", "layers":[{"kind":"tiled", "blocks":[{
            "block_id":"b", "flavor":"org.example.notes", "creator_name":"org.example",
            "label":"notes", "ui":["terminal"], "owner":"other"
        }]}]
    }]});
    rex_core::block_view::stamp_rows(&mut view, 69);
    view
}

#[tokio::test]
async fn window_name_uses_the_pane_label_without_a_terminal_title() {
    let mut view = notes_view();
    for name in ["notes", "Lab Alpha"] {
        view["windows"][0]["layers"][0]["blocks"][0]["label"] = name.into();
        let (app, ..) = recovery_fixture_at(74, view.clone()).await;
        assert_eq!(app.window_name(app.active_window().unwrap(), 0), name);
        let mut window = app.active_window().unwrap().clone();
        window["label"] = "Named tab".into();
        assert_eq!(app.window_name(&window, 0), "Named tab");
    }
}

async fn pane_menu(revision: u64) -> (App, Peer) {
    let (mut app, mut msgs, mut peer, _, _) = recovery_fixture_at(revision, notes_view()).await;
    prefix(&mut app);
    key(&mut app, KeyCode::Char('?'), KeyModifiers::NONE);
    let version = peer.next().await;
    assert_eq!(version["method"], "server.version");
    peer.answer(&version, json!({"rex_version":"lab"})).await;
    app.on_msg(msgs.recv().await.unwrap());
    app.render_to(&mut Vec::new()).unwrap();
    key(&mut app, KeyCode::Tab, KeyModifiers::NONE);
    let list = tokio::time::timeout(Duration::from_secs(2), peer.next()).await.expect("read pane commands");
    assert_eq!(list["method"], "block_creator.list");
    peer.answer(&list, json!({"creators":[{
        "name":"org.example", "plugin":"lab", "flavors":[{"flavor":"org.example.notes","title":"Lab Notes","ui":["terminal"]}],
        "api":{"methods":{"set":{"actions":[
            {"name":"hidden","title":"Mark hidden","no_palette":true},
            {"name":"mark","title":"Mark note","args":{"color":"blue"}}
        ]}, "report":{}}}
    }, {"name":"org.other","api":{"methods":{"set":{"actions":[{"name":"mark","title":"Mark other"}]}}}}]})).await;
    app.on_msg(msgs.recv().await.unwrap());
    (app, peer)
}

#[tokio::test]
async fn pane_menu_runs_only_a_visible_action_on_its_own_pane() {
    for revision in [69, 74] {
        let (mut app, mut peer) = pane_menu(revision).await;
        for c in "mark".chars() {
            key(&mut app, KeyCode::Char(c), KeyModifiers::NONE);
        }
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        no_request(&mut peer).await;
        app.render_to(&mut Vec::new()).unwrap();
        let frame = app.prev.as_ref().unwrap();
        let text: String = (0..frame.rows)
            .flat_map(|y| (0..frame.cols).map(move |x| frame.get(x, y).unwrap().text.as_str()))
            .collect();
        assert!(text.contains("Mark note") && !text.contains("Mark hidden") && !text.contains("Mark other"));
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        let req = tokio::time::timeout(Duration::from_secs(2), peer.next()).await.unwrap();
        assert_eq!(req["payload"]["block_id"], "b");
        assert_eq!(req["payload"]["session_id"], "s");
        if revision == 69 {
            assert_eq!(req["method"], "block.method");
            assert_eq!(req["payload"]["method"], "set");
            assert_eq!(req["payload"]["args"], json!({"color":"blue"}));
        } else {
            assert_eq!(req["method"], "client.action");
            assert_eq!(req["payload"]["action"], "org.example.mark");
            assert_eq!(req["payload"]["origin"], "palette");
            assert!(req["payload"].get("args").is_none());
        }
    }
}

#[tokio::test]
async fn pane_menu_does_not_follow_a_changed_layout_or_plugin() {
    for reload in [false, true] {
        let (mut app, mut peer) = pane_menu(74).await;
        app.render_to(&mut Vec::new()).unwrap();
        if reload {
            app.on_server_event(1, 5, &json!({"type":"block_creators_changed","payload":{"generation":2}}));
        } else {
            app.display.layout_changed();
        }
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        no_request(&mut peer).await;
    }
}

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
