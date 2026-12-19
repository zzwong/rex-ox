use super::{
    test_peer::Peer,
    tests::{
        BrokenFrame, host_bytes, host_reader, install_picker, key, no_request, open_new_session_prompt, prefix,
        received_key, reconnect_create_fence, recovery_fixture, recovery_fixture_with_view, rendered_status,
    },
    *,
};

#[tokio::test]
async fn picker_ignores_enter_painted_before_a_same_revision_title_change() {
    let (mut app, _msgs, mut peer, _listener, _events) = recovery_fixture_with_view(json!({
        "session_id": "s", "revision": 4, "label": "main", "active_window_id": "window-a",
        "windows": [
            { "window_id": "window-a", "focused_block_id": "a", "layers": [{"blocks":[{"block_id":"a", "owner":"fixture"}]}] },
            { "window_id": "window-b", "label": "Explicit", "focused_block_id": "a", "layers": [] }
        ]
    }))
    .await;
    let terminal = ghostty_vt::Terminal::new(ghostty_vt::terminal::Options::default()).unwrap();
    let stream = install_fixture_stream(&mut app, "a");
    open_snapshot(&mut app, stream, "a", &terminal);
    data_chunk(&mut app, stream, "a", b"\x1b]2;build-old\x07");
    assert_eq!(app.window_name(&app.attachment.raw_view()["windows"][1].clone(), 1), "Explicit");

    let connection = app.attachment.generation();
    install_picker(&mut app, connection, vec![session::SessionEntry { id: "s".into(), label: "Main".into() }]);
    let Some(Overlay::Sessions(picker)) = app.overlay.as_mut() else { panic!("picker not open") };
    picker.start_search();
    picker.paste("build-old");
    app.poll_session_picker();
    app.render_to(&mut Vec::new()).unwrap();
    let Some(Overlay::Sessions(picker)) = app.overlay.as_ref() else { panic!("picker not open") };
    assert!(picker.chosen().is_some(), "cached title must be searchable");
    let old_enter = received_key(&app, KeyCode::Enter, KeyModifiers::NONE);

    data_chunk(&mut app, stream, "a", b"\x1b]2;build-new\x07");
    app.on_input(old_enter);
    let Some(Overlay::Sessions(picker)) = app.overlay.as_mut() else { panic!("stale Enter closed picker") };
    assert!(picker.chosen().is_none());
    no_request(&mut peer).await;
    let Some(Overlay::Sessions(picker)) = app.overlay.as_mut() else { panic!("picker not open") };
    picker.stop_search("s");
    picker.start_search();
    picker.paste("build-new");
    app.poll_session_picker();
    app.render_to(&mut Vec::new()).unwrap();
    let Some(Overlay::Sessions(picker)) = app.overlay.as_ref() else { panic!("picker not open") };
    assert!(picker.chosen().is_some(), "new cached title must be searchable");
}

#[tokio::test]
async fn delayed_enter_does_not_accept_a_different_painted_session() {
    tokio::time::timeout(Duration::from_secs(4), async {
        let (mut app, _, mut peer, _, _) = recovery_fixture().await;
        let list = ["s", "other"]
            .into_iter()
            .map(|id| session::SessionEntry { id: id.into(), label: "Duplicate".into() })
            .collect();
        install_picker(&mut app, 1, list);
        app.render_to(&mut Vec::new()).unwrap();
        let old_enter = received_key(&app, KeyCode::Enter, KeyModifiers::NONE);
        key(&mut app, KeyCode::Down, KeyModifiers::NONE);
        app.render_to(&mut Vec::new()).unwrap();

        app.on_input(old_enter);
        assert!(matches!(app.overlay, Some(Overlay::Sessions(_))));
        no_request(&mut peer).await;

        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        let attach = peer.next().await;
        assert_eq!(attach["method"], "session.attach");
        assert_eq!(attach["payload"]["session_id"], "other");
        app.attachment.control().close();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn picker_enter_cannot_submit_new_session_prompt() {
    tokio::time::timeout(Duration::from_secs(5), async {
        for repaint in [false, true] {
            let (mut app, _, mut peer, _, _) = recovery_fixture().await;
            app.show_closed_session();
            let (mut reader, mut host) = host_reader(&mut app);
            install_picker(&mut app, 1, vec![]);
            app.render_to(&mut Vec::new()).unwrap();
            host.write_all(b"n\r").unwrap();
            let new = reader.recv().await.unwrap();
            let enter = reader.recv().await.unwrap();
            assert!(matches!(enter.target, InputTarget::SessionPicker { .. }));
            app.on_input(new);
            if repaint {
                app.render_to(&mut Vec::new()).unwrap();
            }
            app.on_input(enter);
            no_request(&mut peer).await;
            assert!(matches!(
                app.overlay,
                Some(Overlay::Prompt { kind: PromptKind::NewSession { connection: 1, .. }, .. })
            ));
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn new_session_prompt_can_paint_its_own_connection_without_an_open_view() {
    tokio::time::timeout(Duration::from_secs(5), async {
        let (mut app, _, mut peer, _, _) = recovery_fixture().await;
        app.show_closed_session();
        let (mut reader, mut host) = host_reader(&mut app);
        install_picker(&mut app, 1, vec![]);
        app.render_to(&mut Vec::new()).unwrap();
        assert!(matches!(app.display.target(), InputTarget::SessionPicker { connection: Some(1), .. }));
        host_bytes(&mut app, &mut reader, &mut host, b"nfix", 4).await;
        no_request(&mut peer).await;
        // No accepted view is necessary for a visible create prompt.
        assert!(!app.attachment.has_view_stamp());
        assert!(matches!(&app.overlay, Some(Overlay::Prompt { kind: PromptKind::NewSession { connection: 1, .. }, text }) if text == "fix"));
        assert!(app.render_frame(&mut BrokenFrame { fail_on_flush: true }, false, false).is_err());
        host_bytes(&mut app, &mut reader, &mut host, b"\r", 1).await;
        no_request(&mut peer).await;
        app.render_to(&mut Vec::new()).unwrap();
        assert_eq!(app.display.target(), InputTarget::NewSessionPrompt { picker: app.picker_request, connection: 1 });
        host_bytes(&mut app, &mut reader, &mut host, b"ture\r", 5).await;
        let create = peer.next().await;
        assert_eq!(create["method"], "session.create");
        assert_eq!(create["payload"]["label"], "fixture");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn new_session_prompt_enter_reports_connection_change_after_repaint() {
    tokio::time::timeout(Duration::from_secs(5), async {
        for reconnect in [true, false] {
            let (mut app, _, first, listener, mut events) = recovery_fixture().await;
            app.show_closed_session();
            open_new_session_prompt(&mut app, 1);
            drop(first);
            let Some(control::Event::Lost(why)) = events.recv().await else { panic!("expected Lost") };
            app.on_lost(why);
            let mut next = if reconnect {
                let next = Peer::accept(&listener, 27, true).await;
                assert!(matches!(events.recv().await, Some(control::Event::Back { connection: 2, resumed: true })));
                app.on_back(2, true);
                assert!(app.accepts(2));
                Some(next)
            } else {
                None
            };
            app.render_to(&mut Vec::new()).unwrap();
            assert_eq!(app.display.target(), InputTarget::Pane(None));
            assert!(matches!(app.overlay, Some(Overlay::Prompt { .. })));
            key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
            assert_eq!(app.status.as_deref(), Some(CONNECTION_CHANGED), "reconnect={reconnect}");
            assert!(app.overlay.is_none());
            if let Some(next) = &mut next {
                no_request(next).await;
            }
            app.attachment.control().close();
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn old_screen_cannot_create_on_a_live_replacement_before_back() {
    tokio::join!(
        reconnect_create_fence(true, 20),
        reconnect_create_fence(false, 24),
        reconnect_create_fence(true, 25),
        reconnect_create_fence(true, 26),
        reconnect_create_fence(false, 27),
        reconnect_create_fence(true, 30)
    );
}

#[tokio::test]
async fn host_replacement_fences_queued_work_with_identical_ids() {
    use futures_util::StreamExt;
    use tokio::sync::mpsc::error::TryRecvError;
    use tokio_tungstenite::tungstenite::Message;

    use crate::saved_hosts::Host;

    tokio::time::timeout(Duration::from_secs(5), async {
        let (listener_a, endpoint_a) = Peer::listen().await;
        let (listener_b, endpoint_b) = Peer::listen().await;
        let (connected, mut peer_a) = tokio::join!(Control::connect(&endpoint_a), Peer::accept(&listener_a, 27, false));
        let (ctl, mut events) = connected.unwrap();
        let view = json!({
            "session_id":"same-session", "label":"Fixture", "revision":1, "active_window_id":"w",
            "windows":[{"window_id":"w", "focused_block_id":"same-block", "layers":[{"blocks":[
                {"block_id":"same-block", "flavor":"com.superlogical.terminal.shell"}
            ]}]}]
        });
        let (mut app, mut inbox) =
            workspace(endpoint_a.clone(), ctl, "same-session".into(), (1, view.clone()), (80, 24));
        assert!(app.accepts(1));
        let (mut reader, mut write) = host_reader(&mut app);
        write.write_all(b"aq\x1b[200~old paste").unwrap();
        let stale = reader.recv().await.unwrap();
        assert_eq!(stale.workspace, app.display.workspace());
        assert_eq!(stale.target.connection(), Some(1));
        app.msg_tx.send(AppMsg::Status("old host".into())).unwrap();
        app.data_tx
            .try_send(QueuedData {
                generation: 1,
                message: DataMsg::Closed { block: "same-block".into(), why: "old host".into() },
            })
            .unwrap();

        let hosts = vec![Host { id: "fixture-b".into(), name: "Fixture B".into(), address: endpoint_b.clone() }];
        let mut picker = Some(HostPicker::with_fixture_hosts(hosts, app.retired.clone()));
        let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
        let active = picker.as_mut().unwrap();
        active.mark_painted(true);
        assert!(matches!(active.key(enter, &endpoint_a), Step::Stay));
        assert_eq!(active.pending_address(), Some(endpoint_b.as_str()));
        let (reply, mut peer_b) = tokio::join!(HostPicker::next(&mut picker), async {
            let mut peer = Peer::accept(&listener_b, 27, false).await;
            let request = peer.next().await;
            assert_eq!(request["method"], "session.bootstrap");
            peer.answer(
                &request,
                json!({"attach_all":{"sessions":[{"session_id":"same-session", "label":"Fixture"}]}}),
            )
            .await;
            peer
        });
        let active = picker.as_mut().unwrap();
        assert!(active.complete(reply).is_none());
        active.mark_painted(true);
        assert!(matches!(active.key(enter, &endpoint_a), Step::Stay));
        let (reply, ()) = tokio::join!(HostPicker::next(&mut picker), async {
            for method in ["session.attach", "session.view"] {
                let request = peer_b.next().await;
                assert_eq!(request["method"], method);
                assert_eq!(request["payload"]["session_id"], "same-session");
                peer_b.answer(&request, json!({"view":view})).await;
            }
        });
        let destination = picker.as_mut().unwrap().complete(reply).unwrap();
        let (next, next_inbox, next_events) = app.switch_host(destination);
        assert_eq!(inbox.messages.len(), 1);
        assert_eq!(inbox.data.len(), 1);
        app = next;
        inbox = next_inbox;
        drop(std::mem::replace(&mut events, next_events));
        assert!(matches!(inbox.messages.try_recv(), Err(TryRecvError::Empty)));
        assert!(matches!(inbox.data.try_recv(), Err(TryRecvError::Empty)));
        assert_eq!(app.attachment.endpoint(), endpoint_b);
        assert!(app.accepts(1));
        assert_eq!(app.attachment.raw_view(), &view);
        assert_ne!(app.display.workspace(), stale.workspace);
        let status = peer_b.next().await;
        assert_eq!(status["method"], "block.method");
        assert_eq!(status["payload"]["method"], "program_status");
        assert_eq!(status["payload"]["session_id"], "same-session");
        assert_eq!(status["payload"]["block_id"], "same-block");
        peer_b.answer(&status, json!({"records":[]})).await;
        app.render_to(&mut Vec::new()).unwrap();
        assert!(app.on_input(stale).is_none());
        let queued = reader.recv().await.unwrap();
        assert_ne!(queued.workspace, app.display.workspace());
        assert!(matches!(queued.input, Input::Key(k, _) if k.code == KeyCode::Char('q')));
        assert!(app.on_input(queued).is_none());
        no_request(&mut peer_b).await;

        write.write_all(b" trailing\rlines\x1b[201~b").unwrap();
        let fresh = reader.recv().await.unwrap();
        assert_eq!(fresh.workspace, app.display.workspace());
        assert!(app.on_input(fresh).is_none());
        let key = peer_b.next().await;
        assert_eq!(key["method"], "client.key");
        assert_eq!(key["payload"]["session_id"], "same-session");
        assert_eq!(key["payload"]["key"]["text"], "b");
        peer_b.answer(&key, json!({})).await;
        no_request(&mut peer_b).await;
        assert!(matches!(peer_a.0.next().await.unwrap().unwrap(), Message::Close(_)));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn the_picker_can_open_another_session_after_the_shown_one_disappears() {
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
        next.send(json!({"type":"response", "id":failed["id"], "error":{"code":"session_not_found"}})).await;
        app.on_msg(msgs.recv().await.unwrap());
        assert_eq!(app.priority_notice(), Some(SESSION_NOT_REOPENED));
        app.render_to(&mut Vec::new()).unwrap();
        assert_eq!(app.display.displayed(), None);
        key(&mut app, KeyCode::Char('x'), KeyModifiers::NONE);
        app.render_to(&mut Vec::new()).unwrap();
        let row = rendered_status(&app);
        assert!(row.contains("Key not sent") && row.contains(&app.bindings.shortcut(Command::Sessions)), "{row}");
        assert!(!row.contains("reconnect"), "{row}");
        no_request(&mut next).await;
        app.status = None;
        assert_eq!(app.priority_notice(), Some(SESSION_NOT_REOPENED));

        prefix(&mut app);
        key(&mut app, KeyCode::Char('s'), KeyModifiers::NONE);
        let list = next.next().await;
        assert_eq!(list["method"], "session.list");
        next.answer(&list, json!({"sessions":[{"session_id":"other", "label":"other"}]})).await;
        let mut tick = tokio::time::interval(Duration::from_millis(16));
        while !matches!(&app.overlay, Some(Overlay::Sessions(picker)) if picker.numbered(0).is_some()) {
            tick.tick().await;
            app.poll_session_picker();
            app.render_to(&mut Vec::new()).unwrap();
        }
        app.render_to(&mut Vec::new()).unwrap();
        assert_eq!(app.display.target().connection(), Some(2));
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        let attach = next.next().await;
        assert_eq!(attach["method"], "session.attach");
        assert_eq!(attach["payload"]["session_id"], "other");
        next.answer(&attach, json!({"view":{"session_id":"other", "revision":1, "windows":[]}})).await;
        app.on_msg(msgs.recv().await.unwrap());
        assert_eq!(app.attachment.session(), "other");
        app.render_to(&mut Vec::new()).unwrap();
        assert_eq!(app.display.displayed(), Some(2));
        app.attachment.control().close();
    })
    .await
    .unwrap();
}
