use super::{
    test_peer::Peer,
    tests::{
        create_timeout_row, key, open_new_session_prompt, prefix, received_key, recovery_fixture,
        recovery_fixture_with_view, rendered_status, splittable_window,
    },
    *,
};

#[tokio::test]
async fn bare_http_notice_is_shown_once_and_not_on_reconnect() {
    use futures_util::StreamExt;
    use rex_core::server::test_support::BARE_HOST_TEST_PORTS;
    use tokio::{net::TcpSocket, process::Command};
    use tokio_tungstenite::tungstenite::Message;

    const CHILD: &str = "REX_TEST_TUI_BARE_HTTP_NOTICE_CHILD";
    const HOST: &str = "127.0.0.1";
    const NOTICE: &str = "Connected over plain HTTP on port 7297. Rex does not encrypt this connection.";
    if std::env::var_os(CHILD).is_none() {
        let (listener, _) = Peer::listen().await;
        let closed = [(); 2].map(|()| {
            let socket = TcpSocket::new_v4().unwrap();
            socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
            socket
        });
        let [first, second] = closed.each_ref().map(|socket| socket.local_addr().unwrap().port());
        let http = listener.local_addr().unwrap().port();
        let name = module_path!().split_once("::").unwrap().1;
        // Apply the test-only port map without changing the other tests' environment.
        let mut child = Command::new(std::env::current_exe().unwrap());
        child
            .args(["--exact", &format!("{name}::bare_http_notice_is_shown_once_and_not_on_reconnect")])
            .env(CHILD, "1")
            .env(BARE_HOST_TEST_PORTS, format!("{first},{second},{http}"))
            .env_remove("REX_OX_API_REVISION")
            .kill_on_drop(true);
        tokio::time::timeout(Duration::from_secs(10), async {
            tokio::join!(
                async {
                    let out = child.output().await.unwrap();
                    let stdout = String::from_utf8_lossy(&out.stdout);
                    assert!(
                        out.status.success() && stdout.contains("1 passed"),
                        "{stdout}\n{}",
                        String::from_utf8_lossy(&out.stderr),
                    );
                },
                async {
                    let view = |revision| json!({"session_id":"s", "revision":revision, "label":"main", "windows":[]});
                    let mut first = Peer::accept(&listener, 27, false).await;
                    let attach = first.next().await;
                    assert_eq!(attach["method"], "session.attach");
                    first.answer(&attach, json!({"view":view(4)})).await;
                    // If the child fails its first-paint assertion, use its
                    // output rather than panicking on the closed socket.
                    let Some(Ok(Message::Text(read))) = first.0.next().await else { return };
                    let read: Value = serde_json::from_str(&read).unwrap();
                    assert_eq!(read["method"], "session.view");
                    first.answer(&read, view(5)).await;
                    drop(first);
                    let mut next = Peer::accept(&listener, 27, true).await;
                    let read = next.next().await;
                    assert_eq!(read["method"], "session.view");
                    next.answer(&read, view(6)).await;
                    while let Some(Ok(_)) = next.0.next().await {}
                }
            );
        })
        .await
        .unwrap();
        return;
    }

    assert!(std::env::var_os(BARE_HOST_TEST_PORTS).is_some(), "missing loopback port map");
    let (ctl, mut events) = Control::connect_as(HOST, "rex-tui").await.unwrap();
    let connection = ctl.connection();
    let view = attach_on_connection(&ctl, connection, "s").await.unwrap();
    let (data_tx, _data) = stream::bounded_channel();
    let (msg_tx, mut msgs) = mpsc::unbounded_channel();
    let mut app = App::new(HOST.into(), ctl, "s".into(), (connection, view), (80, 24), data_tx, msg_tx);
    app.render_to(&mut Vec::new()).unwrap();
    assert!(rendered_status(&app).contains(NOTICE), "{}", rendered_status(&app));
    app.refresh_view(connection);
    app.on_msg(msgs.recv().await.unwrap());

    let lost = events.recv().await.unwrap();
    assert!(matches!(lost, control::Event::Lost(_)));
    assert!(app.on_control(lost).is_none());
    let back = events.recv().await.unwrap();
    assert!(matches!(back, control::Event::Back { connection: 2, resumed: true }));
    assert!(app.on_control(back).is_none());
    app.on_msg(msgs.recv().await.unwrap());
    assert_eq!(app.attachment.revision(), 6);
    app.render_to(&mut Vec::new()).unwrap();
    assert!(!rendered_status(&app).contains(NOTICE));
}

#[tokio::test]
async fn device_policy_close_returns_the_final_disconnect_message() {
    use futures_util::SinkExt;
    use tokio_tungstenite::tungstenite::{
        Message,
        protocol::{CloseFrame, frame::coding::CloseCode},
    };

    let (mut app, _, mut peer, _, mut events) = recovery_fixture().await;
    peer.0
        .send(Message::Close(Some(CloseFrame {
            code: CloseCode::Policy,
            reason: "the device policy no longer allows this connection".into(),
        })))
        .await
        .unwrap();
    let event = tokio::time::timeout(Duration::from_secs(2), events.recv()).await.unwrap().unwrap();
    assert_eq!(app.on_control(event).as_deref(), Some("closed by server device policy"));
    assert_eq!(app.attachment.offline_reason(), None);
}

#[tokio::test]
async fn overlapping_paste_and_key_warnings_are_visible_at_80_columns() {
    for paste_first in [true, false] {
        let (mut app, _msgs, _peer, _listener, _events) = recovery_fixture().await;
        let paste = |app: &mut App| {
            app.on_input(Received {
                input: Input::PasteTooLarge,
                workspace: app.display.reader_generation(),
                target: app.display.target(),
            });
        };
        if paste_first {
            paste(&mut app);
            app.on_msg(AppMsg::Status(KEY_UNCONFIRMED.into()));
        } else {
            app.on_msg(AppMsg::Status(KEY_UNCONFIRMED.into()));
            paste(&mut app);
        }
        app.render_to(&mut Vec::new()).unwrap();
        let row = rendered_status(&app);
        assert!(row.contains(KEY_UNCONFIRMED_SHORT) && row.contains("Paste rejected"), "{row}");
    }
}

#[tokio::test]
async fn paste_uncertainty_is_visible_even_when_the_control_connection_is_lost() {
    let (mut app, _msgs, _peer, _listener, _events) = recovery_fixture().await;
    app.on_msg(AppMsg::Status(rex_core::input::PASTE_UNCONFIRMED.into()));
    app.on_lost("disconnected".into());
    app.render_to(&mut Vec::new()).unwrap();
    assert!(rendered_status(&app).contains(rex_core::input::PASTE_UNCONFIRMED));
}

#[tokio::test]
async fn a_new_paste_failure_is_visible_after_key_input_is_restored() {
    let (mut app, _msgs, _peer, _listener, _events) = recovery_fixture().await;
    app.on_msg(AppMsg::Status(KEY_NOT_SENT.into()));
    assert_eq!(app.priority_notice(), Some(KEY_INPUT_RESTORED));
    app.on_input(Received {
        input: Input::PasteTooLarge,
        workspace: app.display.reader_generation(),
        target: app.display.target(),
    });
    app.render_to(&mut Vec::new()).unwrap();
    let row = rendered_status(&app);
    assert!(row.contains("Paste rejected") && row.contains(KEY_INPUT_RESTORED), "{row}");
}

#[tokio::test]
async fn failed_session_recovery_outweighs_an_unrelated_status_at_80_columns() {
    let (mut app, _msgs, _peer, _listener, _events) = recovery_fixture().await;
    app.on_msg(AppMsg::Status("Unknown command · ^] ? help".into()));
    app.attachment.lost("fixture loss".into());
    app.on_view_reply(1, None);
    app.render_to(&mut Vec::new()).unwrap();
    let row = rendered_status(&app);
    assert!(row.contains(SESSION_NOT_REOPENED) && row.contains(&app.bindings.shortcut(Command::Sessions)), "{row}");
    assert!(!row.contains("Unknown command"), "{row}");
}

#[tokio::test]
async fn failed_session_recovery_does_not_hide_an_attachment_warning() {
    let (mut app, _msgs, _peer, _listener, _events) = recovery_fixture().await;
    app.on_msg(AppMsg::Status(ATTACHMENT_UNCONFIRMED.into()));
    app.attachment.lost("fixture loss".into());
    app.on_view_reply(1, None);
    app.render_to(&mut Vec::new()).unwrap();
    let row = rendered_status(&app);
    assert!(row.contains(ATTACHMENT_UNCONFIRMED), "{row}");
}

#[tokio::test]
async fn typing_after_output_returns_but_before_control_returns_shows_a_refusal() {
    tokio::time::timeout(Duration::from_secs(5), async {
        let view = json!({
            "session_id":"s", "revision":4, "active_window_id":"w",
            "windows":[{"window_id":"w", "focused_block_id":"a", "layers":[{
                "kind":"tiled", "layout":{"block_id":"a"},
                "blocks":[{"block_id":"a", "flavor":session::SHELL_FLAVOR}]
            }]}]
        });
        let terminal = ghostty_vt::Terminal::new(ghostty_vt::terminal::Options::default()).unwrap();
        let (mut app, mut msgs, first, listener, mut events) = recovery_fixture_with_view(view).await;
        assert!(app.terminals.matches("a", 1));
        drop(first);
        let Some(control::Event::Lost(why)) = events.recv().await else { panic!("expected Lost") };
        app.on_lost(why);
        open_snapshot(&mut app, 1, "a", &terminal);
        data_chunk(&mut app, 1, "a", b"output returned");
        app.render_to(&mut Vec::new()).unwrap();
        assert_eq!(app.display.target().connection(), None);
        app.on_input(Received {
            input: Input::PasteTooLarge,
            workspace: app.display.reader_generation(),
            target: app.display.target(),
        });
        app.render_to(&mut Vec::new()).unwrap();
        assert!(rendered_status(&app).contains("Paste rejected"));
        for kitty_code in [None, Some(u32::from('x'))] {
            app.host_key_events = kitty_code.is_some();
            let mut received = received_key(&app, KeyCode::Char('x'), KeyModifiers::NONE);
            received.input = Input::Key(
                KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE),
                KeyInfo { kitty_code, ..KeyInfo::default() },
            );
            app.on_input(received);
            if app.status.is_none() {
                app.on_msg(msgs.recv().await.unwrap());
            }
            assert_eq!(app.priority_notice(), Some(KEY_NOT_SENT));
            app.render_to(&mut Vec::new()).unwrap();
            assert!(rendered_status(&app).contains(KEY_NOT_SENT), "{}", rendered_status(&app));
            assert!(app.paste_refused_until.is_some());
        }

        let mut next = Peer::accept(&listener, 27, true).await;
        assert!(matches!(events.recv().await, Some(control::Event::Back { connection: 2, .. })));
        app.on_back(2, true);
        app.render_to(&mut Vec::new()).unwrap();
        assert_eq!(app.priority_notice(), Some(KEY_NOT_SENT), "WELCOME alone is not enough");
        loop {
            let request = next.next().await;
            if request["method"] == "session.view" {
                next.answer(&request, app.attachment.raw_view().clone()).await;
                break;
            }
            assert_eq!(request["method"], "data.connect", "unexpected request: {request}");
        }
        app.on_msg(msgs.recv().await.unwrap());
        app.render_to(&mut Vec::new()).unwrap();
        assert_eq!(app.display.target().connection(), Some(2));
        assert_eq!(app.priority_notice(), Some("Key not sent. You can type again."));
        let no_key = tokio::time::Instant::now() + Duration::from_millis(100);
        while let Ok(request) = tokio::time::timeout_at(no_key, next.next()).await {
            // Reopening streams and claiming panes can happen without terminal input.
            assert_ne!(request["method"], "client.key", "replayed key: {request}");
        }
        app.host_key_events = false;
        key(&mut app, KeyCode::Char('y'), KeyModifiers::NONE);
        loop {
            let request = next.next().await;
            if request["method"] == "client.key" {
                assert_eq!(request["payload"]["key"]["text"], "y");
                next.answer(&request, json!({})).await;
                break;
            }
        }
        app.on_msg(AppMsg::Status(KEY_UNCONFIRMED.into()));
        app.render_to(&mut Vec::new()).unwrap();
        assert_eq!(app.priority_notice(), Some(KEY_UNCONFIRMED));
        app.attachment.control().close();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn unconfirmed_create_status_is_drawn_at_80_columns() {
    let (split, session) =
        tokio::join!(create_timeout_row(Some('%'), "session.new_split"), create_timeout_row(None, "session.create"),);
    assert!(split.ends_with(" Rex did not confirm the new pane. Check the tab. "), "{split:?}");
    assert!(session.ends_with(" Session not confirmed. Check the session list. "), "{session:?}");
}

#[tokio::test]
async fn a_refused_create_shows_the_server_reason() {
    tokio::time::timeout(Duration::from_secs(4), async {
        let view = json!({"session_id":"s", "revision":4, "label":"main", "active_window_id":"a",
            "windows":[splittable_window()]});
        let (mut app, mut msgs, mut peer, _, _) = recovery_fixture_with_view(view).await;
        for command in ['%', '%', 'c', 'n'] {
            if command == 'n' {
                open_new_session_prompt(&mut app, 1);
                key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
            } else {
                prefix(&mut app);
                key(&mut app, KeyCode::Char(command), KeyModifiers::NONE);
            }
            let request = peer.next().await;
            peer.send(json!({"type":"response", "id":request["id"],
                "error":{"code":"forbidden", "message":"session limit\nreached"}}))
                .await;
            app.on_msg(msgs.recv().await.unwrap());
            assert_eq!(app.status.as_deref(), Some("forbidden: session limit reached"));
            let mut narrow = Frame::new(32, 1);
            app.draw_status(&mut narrow, 0);
            let row: String = (0..narrow.cols).map(|x| narrow.get(x, 0).unwrap().text.as_str()).collect();
            assert!(row.starts_with(" forbidden: session limit"), "{row:?}");
        }
        open_new_session_prompt(&mut app, 1);
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        let request = peer.next().await;
        peer.send(json!({"type":"response", "id":request["id"],
            "error":{"code":"forbidden", "message":"session limit reached"}}))
            .await;
        let refused = msgs.recv().await.unwrap();
        app.on_lost("disconnected".into());
        app.on_msg(refused);
        assert_eq!(app.status.as_deref(), Some("forbidden: session limit reached"));
        app.attachment.control().close();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn unconfirmed_new_window_names_the_window_and_where_to_check() {
    let row = create_timeout_row(Some('c'), "session.new_window").await;
    assert!(row.ends_with(" Window not confirmed. Check the window list. "), "{row:?}");
}
