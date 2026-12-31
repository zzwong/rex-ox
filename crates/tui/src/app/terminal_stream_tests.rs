use super::{
    test_peer::Peer,
    tests::{
        expect_block_method, expect_rpc, no_request, recovery_fixture_at, recovery_fixture_with_view, send_call_event,
    },
    *,
};

#[tokio::test]
async fn render_follows_only_terminals_once_even_after_stream_end() {
    let mut view = json!({"session_id":"s", "revision":1, "windows":[{"layers":[{"blocks":[
        {"block_id":"shell", "owner":"fixture"},
        {"block_id":"custom", "flavor":"fixture.placeholder", "owner":"fixture"}
    ]}]}]});
    let (mut app, _, mut peer, _, _) = recovery_fixture_with_view(view.clone()).await;
    app.activity.sync(SessionView::of(&view), false);
    let mut frame = Frame::new(80, 24);
    let rect = Rect { x: 0, y: 0, w: 80, h: 23 };
    let no_resize = Rect { h: 0, ..rect };
    for _ in 0..2 {
        app.render_pane("custom", rect, &mut frame, false, false);
        app.render_pane("shell", no_resize, &mut frame, false, false);
    }
    let start = tokio::time::timeout(Duration::from_secs(2), peer.next()).await.unwrap();
    assert_eq!(start["method"], "data.connect");
    assert_eq!(start["payload"]["block_id"], "shell");
    assert!(app.terminals.matches("shell", 1));
    app.on_data(QueuedData {
        generation: 1,
        message: DataMsg::Closed { block: "shell".into(), why: "fixture end".into() },
    });
    view["revision"] = json!(2);
    app.on_view(1, view);
    app.render_pane("shell", no_resize, &mut frame, false, false);
    assert!(app.terminals.matches("shell", 1));
    assert_eq!(app.terminals.pane("shell").unwrap().error.as_deref(), Some("fixture end"));
    no_request(&mut peer).await;
}

#[tokio::test]
async fn installed_mirror_keeps_the_first_error_until_the_next_open() {
    let view = json!({"windows":[{"layers":[{"blocks":[{"block_id":"shell", "owner":"fixture"}]}]}]});
    let (mut app, _, mut peer, _, _) = recovery_fixture_with_view(view).await;
    let stream = install_fixture_stream(&mut app, "shell");
    let terminal = ghostty_vt::Terminal::new(ghostty_vt::terminal::Options::default()).unwrap();
    snapshot_chunk(&mut app, stream, "shell", &terminal);
    assert!(app.terminals.pane("shell").is_none(), "a chunk before Open cannot install a mirror");
    let receive = |app: &mut App, message| app.on_data(QueuedData { generation: stream, message });
    let close = |why: &str| DataMsg::Closed { block: "shell".into(), why: why.into() };
    let open = || DataMsg::Open { block: "shell".into(), nonce: 1 };
    receive(&mut app, close("no snapshot"));
    let pane = app.terminals.pane("shell").unwrap();
    assert_eq!(pane.error.as_deref(), Some("no snapshot"));
    assert!(!pane.ready());
    receive(&mut app, open());
    let pane = app.terminals.pane("shell").unwrap();
    assert!(pane.error.is_none());
    assert!(!pane.ready());
    data_chunk(&mut app, stream, "shell", vec![0; 64]);
    let error = app.terminals.pane("shell").unwrap().error.clone().unwrap();
    assert!(error.starts_with("snapshot did not decode:"));
    receive(&mut app, close("stream ended"));
    snapshot_chunk(&mut app, stream, "shell", &terminal);
    let pane = app.terminals.pane("shell").unwrap();
    assert_eq!(pane.error.as_deref(), Some(error.as_str()));
    assert!(!pane.ready());
    open_snapshot(&mut app, stream, "shell", &terminal);
    let pane = app.terminals.pane("shell").unwrap();
    assert!(pane.ready());
    assert!(pane.error.is_none());
    receive(&mut app, close("live stream ended"));
    let pane = app.terminals.pane("shell").unwrap();
    assert!(pane.ready());
    assert_eq!(pane.error.as_deref(), Some("live stream ended"));
    assert!(app.terminals.matches("shell", stream));
    let watch = app.terminals.cancellation_observer("shell");
    app.terminals.stop_streams();
    assert!(watch.has_changed().is_err());
    assert!(app.terminals.pane("shell").unwrap().ready());
    app.reset_panes();
    assert!(app.terminals.pane("shell").is_none());
    no_request(&mut peer).await;
}

#[tokio::test]
async fn scrollback_follows_each_tab_through_stream_and_session_recovery() {
    let view = |session: &str, revision, active: &str| {
        json!({"session_id":session, "revision":revision, "active_window_id":active, "windows":[
            {"window_id":"one", "focused_block_id":"a", "layers":[{"blocks":[{"block_id":"a"}]}]},
            {"window_id":"two", "focused_block_id":"b", "layers":[{"blocks":[{"block_id":"b"}]}]}
        ]})
    };
    let (mut app, mut msgs, peer, listener, mut events) = recovery_fixture_with_view(view("s", 1, "one")).await;
    let options = ghostty_vt::terminal::Options { cols: 20, rows: 3, max_scrollback: 1 << 20 };
    let mut terminal = ghostty_vt::Terminal::new(options).unwrap();
    terminal.vt_write(b"zero\r\none\r\ntwo\r\nthree\r\nfour\r\nfive");
    let a = install_fixture_stream(&mut app, "a");
    let b = install_fixture_stream(&mut app, "b");
    open_snapshot(&mut app, a, "a", &terminal);
    open_snapshot(&mut app, b, "b", &terminal);
    app.terminals.surface("a").unwrap().scroll(-2);
    app.on_view(1, view("s", 2, "two"));
    app.terminals.surface("b").unwrap().scroll(-1);
    data_chunk(&mut app, a, "a", b"\r\nsix");
    app.on_view(1, view("s", 3, "one"));
    let position = |app: &App, block: &str| app.terminals.pane(block).unwrap().scrolled();
    assert_eq!(position(&app, "a"), Some((3, 4)));
    assert_eq!(position(&app, "b"), Some((1, 3)));

    terminal.vt_write(b"\r\nsix\r\nseven");
    open_snapshot(&mut app, a, "a", &terminal);
    assert_eq!(position(&app, "a"), Some((4, 5)));
    drop(peer);
    tokio::time::timeout(Duration::from_secs(5), async {
        let mut peer = Peer::accept(&listener, 27, false).await;
        app.on_control(events.recv().await.unwrap());
        let back = events.recv().await.unwrap();
        assert!(matches!(back, control::Event::Back { resumed: false, .. }));
        app.on_control(back);
        expect_rpc(&mut peer, "session.attach", json!({"session_id":"s"}), json!({"view":view("s", 4, "two")})).await;
        loop {
            let msg = msgs.recv().await.unwrap();
            let opened = matches!(msg, AppMsg::SessionOpened { .. });
            app.on_msg(msg);
            if opened {
                break;
            }
        }
        assert_eq!(app.attachment.revision(), 4);
        assert!(app.terminals.matches("b", b));
        assert_eq!(position(&app, "b"), Some((1, 3)));
        open_snapshot(&mut app, b, "b", &terminal);
        assert_eq!(position(&app, "b"), Some((3, 5)));
        assert_eq!(position(&app, "a"), Some((4, 5)));
        app.show_session(2, 3, "other".into(), view("other", 1, "one"));
        let new_a = install_fixture_stream(&mut app, "a");
        open_snapshot(&mut app, new_a, "a", &terminal);
        assert_eq!(position(&app, "a"), None, "a position cannot cross sessions");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn following_live_output_during_reattach_cancels_pending_scrollback() {
    let view = json!({"session_id":"s", "revision":1, "active_window_id":"one", "windows":[
        {"window_id":"one", "focused_block_id":"a", "layers":[{"blocks":[{"block_id":"a"}]}]}
    ]});
    let (mut app, _, _peer, _, _) = recovery_fixture_with_view(view.clone()).await;
    let options = ghostty_vt::terminal::Options { cols: 20, rows: 3, max_scrollback: 1 << 20 };
    let mut terminal = ghostty_vt::Terminal::new(options).unwrap();
    terminal.vt_write(b"zero\r\none\r\ntwo\r\nthree\r\nfour\r\nfive");
    let first = install_fixture_stream(&mut app, "a");
    open_snapshot(&mut app, first, "a", &terminal);
    app.terminals.surface("a").unwrap().scroll(-2);
    app.on_data(QueuedData { generation: first, message: DataMsg::Open { block: "a".into(), nonce: 1 } });
    app.follow_focused();
    snapshot_chunk(&mut app, first, "a", &terminal);
    assert_eq!(app.terminals.pane("a").unwrap().scrolled(), None);
}

#[tokio::test]
async fn a_current_repair_retires_a_stream_if_the_shown_block_is_not_terminal() {
    let view = |revision, flavor| {
        json!({"session_id":"s", "revision":revision, "windows":[
            {"layers":[{"blocks":[{"block_id":"b", "flavor":flavor, "owner":"fixture"}]}]}
        ]})
    };
    let (mut app, _, mut peer, _, _) = recovery_fixture_with_view(view(1, session::SHELL_FLAVOR)).await;
    app.ensure_stream("b");
    let start = tokio::time::timeout(Duration::from_secs(2), peer.next()).await.unwrap();
    assert_eq!(start["method"], "data.connect");
    assert!(app.terminals.matches("b", 1));
    // Seed the still-installed/non-terminal case without running view pruning.
    app.attachment.show_opened(1, "s".into(), view(2, "fixture.placeholder"));
    app.on_msg(AppMsg::ClosedStreamView {
        connection: 1,
        block: "b".into(),
        stream: 1,
        view: view(1, session::SHELL_FLAVOR),
    });
    assert!(!app.terminals.matches("b", 1));
    assert!(!app.is_terminal("b"));
    no_request(&mut peer).await;
}

#[tokio::test]
async fn the_ui_list_decides_which_panes_get_a_stream_and_input() {
    let view = |revision, flavor: &str, ui: Option<Value>| {
        let mut block = json!({"block_id":"b", "flavor":flavor, "owner":"fixture"});
        if let Some(ui) = ui {
            block["ui"] = ui;
        }
        let mut view = json!({"session_id":"s", "revision":1, "active_window_id":"w", "windows":[
            {"window_id":"w", "focused_block_id":"b", "layers":[{"blocks":[block]}]}
        ]});
        rex_core::block_view::stamp_rows(&mut view, revision);
        view
    };
    let cases = [
        (47, "org.example.pane", Some(json!(["terminal"])), true),
        (47, "org.example.pane", Some(json!(["example-canvas", "terminal"])), true),
        (47, "org.example.pane", Some(json!(["example-canvas"])), false),
        (47, session::SHELL_FLAVOR, None, false),
        (47, session::SHELL_FLAVOR, Some(json!([])), false),
        (41, session::SHELL_FLAVOR, None, true),
        (41, "org.example.pane", Some(json!(["terminal"])), false),
    ];
    for (revision, flavor, ui, terminal) in cases {
        let (mut app, _, mut peer, _, _) = recovery_fixture_with_view(view(revision, flavor, ui.clone())).await;
        assert_eq!(app.is_terminal("b"), terminal, "r{revision} {flavor} {ui:?}");
        assert_eq!(
            app.terminal_input_block().as_deref(),
            terminal.then_some("b"),
            "input at r{revision} {flavor} {ui:?}"
        );
        app.ensure_stream("b");
        if terminal {
            let start = tokio::time::timeout(Duration::from_secs(2), peer.next()).await.unwrap();
            assert_eq!(start["method"], "data.connect");
            assert!(app.terminals.matches("b", 1));
        } else {
            assert!(!app.terminals.matches("b", 1));
            no_request(&mut peer).await;
        }
    }
}

#[tokio::test]
async fn host_drag_and_drop_members_draw_the_same_panes() {
    let view = |members: bool| {
        let mut blocks = json!([
            {"block_id":"near", "flavor":session::SHELL_FLAVOR, "ui":["terminal"], "owner":"fixture"},
            {"block_id":"far", "flavor":session::SHELL_FLAVOR, "ui":["terminal"], "owner":"fixture"},
            {"block_id":"browser", "flavor":"com.superlogical.fs.browser", "ui":["terminal"], "owner":"fixture"},
            {"block_id":"canvas", "flavor":"org.example.pane", "ui":["example-canvas"], "owner":"fixture"},
        ]);
        if members {
            for row in blocks.as_array_mut().unwrap().iter_mut().take(3) {
                row["drop"] = json!(["file", "directory"]);
            }
            blocks[1]["host"] = json!("host:00000000-0000-4000-8000-000000000001");
            blocks[2]["drag"] = json!(true);
        }
        let mut view = json!({"session_id":"s", "revision":1, "active_window_id":"w", "windows":[
            {"window_id":"w", "focused_block_id":"far", "layers":[{"kind":"tiled","blocks":blocks}]}
        ]});
        rex_core::block_view::stamp_rows(&mut view, 52);
        view
    };
    let mut drawn = Vec::new();
    for members in [false, true] {
        let (mut app, _, _peer, _, _) = recovery_fixture_at(52, view(members)).await;
        let mut panes = Vec::new();
        for id in ["near", "far", "browser", "canvas"] {
            let mut frame = Frame::new(60, 6);
            app.render_pane(id, Rect { x: 0, y: 0, w: 60, h: 5 }, &mut frame, false, false);
            let text = (0..frame.rows)
                .map(|y| (0..frame.cols).map(|x| frame.get(x, y).unwrap().text.as_str()).collect::<String>())
                .collect::<Vec<_>>()
                .join("\n");
            panes.push((app.is_terminal(id), text));
        }
        drawn.push((panes, app.terminal_input_block()));
    }
    assert_eq!(drawn[0], drawn[1]);
    let terminals: Vec<_> = drawn[1].0.iter().map(|(terminal, _)| *terminal).collect();
    assert_eq!(terminals, [true, true, true, false]);
    assert_eq!(drawn[1].1.as_deref(), Some("far"));
}

#[tokio::test]
async fn network_plugin_events_leave_the_drawn_session_alone() {
    let mut view = json!({"session_id":"s", "revision":1, "active_window_id":"w", "windows":[
        {"window_id":"w", "focused_block_id":"b1", "layers":[{"kind":"tiled","blocks":[
            {"block_id":"b1", "flavor":session::SHELL_FLAVOR, "ui":["terminal"], "owner":"fixture"}
        ]}]}
    ]});
    rex_core::block_view::stamp_rows(&mut view, 55);
    let (mut app, _, mut peer, _listener, mut events) = recovery_fixture_at(55, view).await;
    let drawn = |app: &mut App| {
        let mut frame = Frame::new(60, 6);
        app.render_pane("b1", Rect { x: 0, y: 0, w: 60, h: 5 }, &mut frame, false, false);
        let text = (0..frame.rows)
            .map(|y| (0..frame.cols).map(|x| frame.get(x, y).unwrap().text.as_str()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        (text, app.terminal_input_block(), app.status.clone())
    };
    let before = drawn(&mut app);
    for (seq, state) in [(1, "starting"), (2, "needs_login"), (3, "failed")] {
        let plugins = json!({"network_plugins": [{"network": "lab", "addresses": ["lab://alpha"], "state": state}]});
        let event = send_call_event(&mut peer, &mut events, seq, "network_plugins_changed", &plugins).await;
        assert_eq!(app.on_control(event), None);
    }
    let dropped = json!({"event_type": "network_plugins_changed"});
    let event = send_call_event(&mut peer, &mut events, 5, "event_dropped", &dropped).await;
    assert_eq!(app.on_control(event), None);
    assert_eq!(drawn(&mut app), before);
    assert_eq!(before.1.as_deref(), Some("b1"));
}

#[tokio::test]
async fn a_pane_offering_only_an_unknown_interface_names_it() {
    let mut view = json!({"session_id":"s", "revision":1, "active_window_id":"w", "windows":[
        {"window_id":"w", "focused_block_id":"b", "layers":[{"kind":"tiled","blocks":[
            {"block_id":"b", "flavor":"org.example.pane", "ui":["example-canvas"], "owner":"fixture"}
        ]}]}
    ]});
    rex_core::block_view::stamp_rows(&mut view, 47);
    let (mut app, _, _peer, _, _) = recovery_fixture_at(47, view).await;
    let mut frame = Frame::new(120, 10);
    app.render_pane("b", Rect { x: 0, y: 0, w: 120, h: 9 }, &mut frame, false, false);
    let shown = (0..frame.rows)
        .map(|y| (0..frame.cols).map(|x| frame.get(x, y).unwrap().text.as_str()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(shown.contains("It offers the interface example-canvas."), "{shown}");
}

#[tokio::test]
async fn a_refreshed_view_retires_the_stream_of_a_pane_whose_ui_list_changed() {
    let view = |revision, ui: Value| {
        let mut view = json!({"session_id":"s", "revision":revision, "active_window_id":"w", "windows":[
            {"window_id":"w", "focused_block_id":"b", "layers":[{"blocks":[
                {"block_id":"b", "flavor":"org.example.pane", "ui":ui, "owner":"fixture"}
            ]}]}
        ]});
        rex_core::block_view::stamp_rows(&mut view, 47);
        view
    };
    let (mut app, _, mut peer, _, _) = recovery_fixture_with_view(view(1, json!(["terminal"]))).await;
    app.ensure_stream("b");
    let start = tokio::time::timeout(Duration::from_secs(2), peer.next()).await.unwrap();
    assert_eq!(start["method"], "data.connect");
    assert!(app.terminals.matches("b", 1));
    assert_eq!(app.terminal_input_block().as_deref(), Some("b"));
    app.on_view(1, view(2, json!(["example-canvas"])));
    assert!(!app.terminals.matches("b", 1));
    assert!(!app.is_terminal("b"));
    assert_eq!(app.terminal_input_block(), None);
    no_request(&mut peer).await;
    app.on_view(1, view(3, json!(["terminal"])));
    assert!(app.is_terminal("b"));
    assert_eq!(app.terminal_input_block().as_deref(), Some("b"));
}

#[tokio::test]
async fn retiring_subscriptions_drops_only_their_installed_senders() {
    let view = json!({"session_id":"s", "revision":1, "windows":[{"layers":[{"blocks":[
        {"block_id":"a", "owner":"fixture"}, {"block_id":"b", "owner":"fixture"}
    ]}]}]});
    let (mut app, _, _peer, _, _) = recovery_fixture_with_view(view.clone()).await;
    app.activity.sync(SessionView::of(&view), false);
    app.ensure_stream("a");
    app.ensure_stream("b");
    let old = app.terminals.cancellation_observer("a");
    let other = app.terminals.cancellation_observer("b");
    app.on_msg(AppMsg::ClosedStreamView { connection: 1, block: "a".into(), stream: 1, view });
    assert!(old.has_changed().is_err());
    assert!(!other.has_changed().unwrap());
    assert!(app.terminals.matches("a", 3));
    let first_restore = app.terminals.cancellation_observer("a");
    app.reset_panes();
    assert!(first_restore.has_changed().is_err());
    assert!(other.has_changed().is_err());
    app.ensure_stream("a");
    app.ensure_stream("b");
    assert!(app.terminals.matches("a", 4));
    let a = app.terminals.cancellation_observer("a");
    let b = app.terminals.cancellation_observer("b");
    app.terminals.stop_streams();
    assert!(a.has_changed().is_err());
    assert!(b.has_changed().is_err());
    app.ensure_stream("a");
    app.ensure_stream("b");
    let a = app.terminals.cancellation_observer("a");
    let b = app.terminals.cancellation_observer("b");
    drop(app);
    assert!(a.has_changed().is_err());
    assert!(b.has_changed().is_err());
}

#[tokio::test]
async fn request_caches_follow_terminals_without_requiring_an_installed_stream() {
    let b = json!({"block_id":"b", "owner":"fixture"});
    let a = json!({"block_id":"a", "owner":"fixture"});
    let view = |revision, shown: Vec<Value>| {
        json!({"session_id":"s", "revision":revision, "active_window_id":"w", "windows":[
            {"window_id":"w", "layers":[{"blocks":shown}]},
            {"window_id":"hidden", "layers":[{"blocks":[a]}]}
        ]})
    };
    let initial = view(
        1,
        vec![
            b.clone(),
            json!({"block_id":"custom", "flavor":"fixture.placeholder"}),
            b.clone(),
            json!({"owner":"fixture"}),
        ],
    );
    let (mut app, _, mut peer, _, _) = recovery_fixture_with_view(initial.clone()).await;
    app.activity.sync(SessionView::of(&initial), false);
    let dark = json!({"background":"#112233"});
    let light = json!({"background":"#ddeeff"});
    app.update_theme(Some(dark.clone()));
    // Collect from the whole view before recording attempts, even for repeated IDs.
    for block in ["b", "b", "a"] {
        expect_block_method(&mut peer, block, "set_theme", dark.clone()).await;
    }
    let rect = Rect { x: 2, y: 1, w: 80, h: 23 };
    let wider = Rect { w: 81, ..rect };
    app.request_size("b", Rect { w: 0, ..rect });
    app.request_size("b", Rect { h: 0, ..rect });
    no_request(&mut peer).await;
    app.request_size("b", rect);
    app.request_size("b", rect);
    app.request_size("a", rect);
    for block in ["b", "a"] {
        expect_block_method(&mut peer, block, "resize", json!({"columns":80,"rows":23})).await;
    }
    app.request_size("b", wider);
    expect_block_method(&mut peer, "b", "resize", json!({"columns":81,"rows":23})).await;
    app.request_size("b", Rect { h: 0, ..wider });
    let generation = install_fixture_stream(&mut app, "b");
    let terminal =
        ghostty_vt::Terminal::new(ghostty_vt::TerminalOptions { cols: 9, rows: 5, ..Default::default() }).unwrap();
    for _ in 0..2 {
        open_snapshot(&mut app, generation, "b", &terminal);
        assert!(app.terminals.pane("b").unwrap().ready());
        app.send_theme();
        app.request_size("b", wider);
    }
    app.update_theme(None);
    app.update_theme(Some(dark));
    no_request(&mut peer).await;

    app.update_theme(Some(light.clone()));
    for block in ["b", "b", "a"] {
        expect_block_method(&mut peer, block, "set_theme", light.clone()).await;
    }
    app.request_size("b", wider);
    app.terminals.stop_streams();
    app.send_theme();
    app.request_size("b", wider);
    no_request(&mut peer).await;

    app.forget_pane("b");
    app.on_view(1, view(2, vec![b]));
    expect_block_method(&mut peer, "b", "set_theme", light.clone()).await;
    app.request_size("a", rect);
    app.request_size("b", wider);
    expect_block_method(&mut peer, "b", "resize", json!({"columns":81,"rows":23})).await;
    no_request(&mut peer).await;

    app.reset_panes();
    app.send_theme();
    for block in ["b", "a"] {
        expect_block_method(&mut peer, block, "set_theme", light.clone()).await;
    }
    app.request_size("b", wider);
    app.request_size("a", rect);
    expect_block_method(&mut peer, "b", "resize", json!({"columns":81,"rows":23})).await;
    expect_block_method(&mut peer, "a", "resize", json!({"columns":80,"rows":23})).await;
    no_request(&mut peer).await;
}

#[tokio::test]
async fn themes_survive_resume_but_sizes_are_scoped_to_the_connection() {
    tokio::time::timeout(Duration::from_secs(8), async {
        let view = |revision, owner: Value| {
            json!({"session_id":"s", "revision":revision,
                "active_window_id":"w", "windows":[{"window_id":"w", "layers":[{"blocks":[
                    {"block_id":"b", "owner":owner}
                ]}]}]
            })
        };
        let (mut app, mut msgs, mut peer, listener, mut events) =
            recovery_fixture_with_view(view(1, json!("peer"))).await;
        let theme = json!({"background":"#112233"});
        let rect = Rect { x: 0, y: 0, w: 80, h: 23 };
        let grid = json!({"columns":80,"rows":23});
        let own = json!({"session_id":"s", "block_ids":["b"], "mode":"take"});
        app.update_theme(Some(theme.clone()));
        expect_block_method(&mut peer, "b", "set_theme", theme.clone()).await;
        app.request_size("b", rect);
        expect_rpc(&mut peer, "session.own_block", own.clone(), json!({})).await;
        expect_block_method(&mut peer, "b", "resize", grid.clone()).await;
        app.request_size("b", rect);
        no_request(&mut peer).await;

        for resumed in [true, false] {
            drop(peer);
            peer = Peer::accept(&listener, 27, resumed).await;
            let lost = events.recv().await.unwrap();
            assert!(matches!(lost, control::Event::Lost(_)));
            app.on_control(lost);
            let back = events.recv().await.unwrap();
            assert!(matches!(back, control::Event::Back { resumed: r, .. } if r == resumed));
            app.on_control(back);
            app.request_size("b", rect);
            let shown = view(2, if resumed { json!("fixture") } else { json!("peer") });
            let (method, reply) =
                if resumed { ("session.view", shown) } else { ("session.attach", json!({"view":shown})) };
            expect_rpc(&mut peer, method, json!({"session_id":"s"}), reply).await;
            assert!(app.deliver_msg(msgs.recv().await.unwrap(), &mut events).is_none());
            // The status read is spawned independently of the theme RPC.
            let mut received = Vec::new();
            for _ in 0..if resumed { 1 } else { 2 } {
                let request = peer.next().await;
                assert_eq!(request["method"], "block.method");
                received.push(request["payload"].clone());
                peer.answer(&request, json!({"records":[]})).await;
            }
            assert!(
                received.contains(&json!({"session_id":"s", "block_id":"b", "method":"program_status", "args":{}}))
            );
            if !resumed {
                assert!(
                    received.contains(&json!({"session_id":"s", "block_id":"b", "method":"set_theme", "args":theme}))
                );
            }
            assert!(matches!(msgs.recv().await, Some(AppMsg::ProgramStatus { .. })));
            app.request_size("b", rect);
            if resumed {
                expect_block_method(&mut peer, "b", "resize", grid.clone()).await;
                no_request(&mut peer).await;
                // Equal dimensions don't suppress the existing take for a newly unowned pane.
                app.on_view(2, view(3, Value::Null));
                app.request_size("b", rect);
            }
            expect_rpc(&mut peer, "session.own_block", own.clone(), json!({})).await;
            expect_block_method(&mut peer, "b", "resize", grid.clone()).await;
            app.request_size("b", rect);
            no_request(&mut peer).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn restored_pane_replaces_the_closed_stream_even_if_the_removal_view_was_skipped() {
    for saw_removal in [true, false] {
        let (listener, endpoint) = Peer::listen().await;
        let (connected, mut peer) = tokio::join!(Control::connect(&endpoint), Peer::accept(&listener, 27, false));
        let (ctl, _events) = connected.unwrap();
        let (data_tx, _data) = stream::bounded_channel();
        let (msg_tx, mut msgs) = mpsc::unbounded_channel();
        let mut view = json!({
            "session_id":"s", "revision":1, "active_window_id":"w", "windows":[{
                "window_id":"w", "layers":[{"blocks":[{"block_id":"b", "owner":"fixture"}]}]
            }]
        });
        let mut app = App::new(endpoint, ctl.clone(), "s".into(), (1, view.clone()), (80, 24), data_tx, msg_tx);
        app.activity.sync(SessionView::of(&view), false);
        app.ensure_stream("b");
        let current = tokio::time::timeout(Duration::from_secs(2), peer.next()).await.unwrap();
        assert_eq!(current["method"], "data.connect");
        let old = 1;
        assert!(app.terminals.matches("b", old));
        let opened = |stream| QueuedData { generation: stream, message: DataMsg::Open { block: "b".into(), nonce: 1 } };
        let closed = |stream| QueuedData {
            generation: stream,
            message: DataMsg::Closed { block: "b".into(), why: rex_core::data::BLOCK_CLOSED.into() },
        };
        app.on_data(opened(old));
        let cancel = app.terminals.cancellation_observer("b");
        let rect = Rect { x: 0, y: 0, w: 80, h: 23 };
        let theme = json!({"background":"#112233"});
        let grid = json!({"columns":80,"rows":23});
        app.update_theme(Some(theme.clone()));
        expect_block_method(&mut peer, "b", "set_theme", theme.clone()).await;
        app.request_size("b", rect);
        expect_block_method(&mut peer, "b", "resize", grid.clone()).await;
        app.on_data(closed(old));
        assert_eq!(app.terminals.pane("b").unwrap().error.as_deref(), Some(rex_core::data::BLOCK_CLOSED));
        let read = tokio::time::timeout(Duration::from_secs(2), peer.next()).await.unwrap();
        assert_eq!(read["method"], "session.view");

        if saw_removal {
            app.on_view(1, json!({"session_id":"s", "revision":2, "windows":[]}));
            assert!(!app.terminals.matches("b", old));
            assert!(app.terminals.pane("b").is_none());
        }
        view["revision"] = json!(3);
        if saw_removal {
            app.activity.sync(SessionView::of(&view), false);
            app.on_view(1, view.clone());
            expect_block_method(&mut peer, "b", "set_theme", theme).await;
            app.ensure_stream("b");
        }
        if saw_removal {
            // If the stale repair is accepted, this newer view would expose it.
            view["revision"] = json!(4);
        }
        peer.answer(&read, view).await;
        app.on_msg(tokio::time::timeout(Duration::from_secs(2), msgs.recv()).await.unwrap().unwrap());
        assert_eq!(app.attachment.revision(), 3);
        assert!(cancel.has_changed().is_err());
        assert_eq!(
            app.terminals.pane("b").and_then(|pane| pane.error.as_deref()),
            (!saw_removal).then_some(rex_core::data::BLOCK_CLOSED)
        );
        let restored = old + 1;
        assert!(app.terminals.matches("b", restored));
        let request = tokio::time::timeout(Duration::from_secs(2), peer.next()).await.unwrap();
        assert_eq!(request["method"], "data.connect");
        assert_eq!(request["payload"]["block_id"], "b");

        app.on_data(opened(restored));
        app.on_data(closed(old));
        assert!(app.terminals.pane("b").unwrap().error.is_none());
        app.request_size("b", rect);
        if saw_removal {
            expect_block_method(&mut peer, "b", "resize", grid).await;
        }
        no_request(&mut peer).await;
        ctl.close();
    }
}

#[tokio::test]
async fn first_snapshot_waits_for_a_visible_focused_pane_and_synchronized_output() {
    let view = json!({
        "session_id":"s", "revision":4, "active_window_id":"w",
        "windows":[{"window_id":"w", "focused_block_id":"a", "layers":[{
            "kind":"tiled", "layout":{"split":{"direction":"horizontal", "ratio":0.5,
                "before":{"block_id":"a"}, "after":{"block_id":"b"}}},
            "blocks":[{"block_id":"a", "owner":"fixture"}, {"block_id":"b", "owner":"fixture"}]
        }]}]
    });
    let (mut app, ..) = recovery_fixture_with_view(view).await;
    assert!(!app.first_snapshot_ready());
    assert!(app.terminals.matches("a", 1));
    assert!(app.terminals.matches("b", 2));
    let terminal =
        ghostty_vt::Terminal::new(ghostty_vt::terminal::Options { cols: 40, rows: 23, ..Default::default() }).unwrap();
    open_snapshot(&mut app, 1, "a", &terminal);
    assert!(app.first_snapshot_ready());
    open_snapshot(&mut app, 2, "b", &terminal);
    data_chunk(&mut app, 2, "b", b"\x1b[?2026hheld marker");
    let rect = app.placement.panes().find(|(block, _)| block == "b").unwrap().1;
    let row = |app: &App| {
        let frame = app.prev.as_ref().unwrap();
        (rect.x..rect.x + rect.w).map(|x| frame.get(x, rect.y).unwrap().text.as_str()).collect::<String>()
    };
    // Same gate as the run loop's fast paint: while it is closed the held frame is never drawn.
    if app.first_snapshot_ready() {
        app.render_to(&mut Vec::new()).unwrap();
    }
    assert!(!app.first_snapshot_ready());
    assert!(row(&app).starts_with("connecting…"));
    data_chunk(&mut app, 2, "b", b"\x1b[?2026l");
    assert!(app.first_snapshot_ready());
    app.render_to(&mut Vec::new()).unwrap();
    assert!(row(&app).starts_with("held marker"));
    app.display.on_control_lost();
    assert!(!app.first_snapshot_ready());
    app.render_to(&mut Vec::new()).unwrap();
    assert!(app.first_snapshot_ready());
    app.attachment.note_change(1, "s", 5);
    assert!(!app.first_snapshot_ready());
}

#[tokio::test]
async fn retired_stream_events_cannot_change_a_replacement_pane() {
    let block = String::from("same-block");
    let view = json!({"windows":[{"layers":[{"blocks":[{"block_id":block,"flavor":session::SHELL_FLAVOR}]}]}]});
    let (mut app, _, mut peer, _, _) = recovery_fixture_with_view(view).await;
    app.ensure_stream(&block);
    let retired = 1;
    assert!(app.terminals.matches(&block, retired));
    let request = tokio::time::timeout(Duration::from_secs(2), peer.next()).await.unwrap();
    assert_eq!(request["method"], "data.connect");
    app.reset_panes();
    app.ensure_stream(&block);
    let active = retired + 1;
    assert!(app.terminals.matches(&block, active));
    let request = tokio::time::timeout(Duration::from_secs(2), peer.next()).await.unwrap();
    assert_eq!(request["method"], "data.connect");

    let terminal = ghostty_vt::Terminal::new(ghostty_vt::terminal::Options::default()).unwrap();
    open_snapshot(&mut app, active, &block, &terminal);
    data_chunk(&mut app, active, &block, b"\x1b]2;replacement\x07");
    for msg in [
        DataMsg::Open { block: block.clone(), nonce: 1 },
        DataMsg::Chunk { block: block.clone(), bytes: b"\x1b]2;retired\x07".to_vec() },
        DataMsg::Closed { block: block.clone(), why: rex_core::data::BLOCK_CLOSED.into() },
    ] {
        app.dirty = false;
        app.on_data(QueuedData { generation: retired, message: msg });
        let pane = app.terminals.pane(&block).unwrap();
        assert!(pane.ready());
        assert_eq!(pane.title().as_deref(), Some("replacement"));
        assert!(pane.error.is_none());
        assert!(!app.dirty);
    }
    app.on_data(QueuedData {
        generation: active,
        message: DataMsg::Chunk { block: block.clone(), bytes: b"\x1b]2;live\x07".to_vec() },
    });
    assert_eq!(app.terminals.pane(&block).unwrap().title().as_deref(), Some("live"));
    assert!(app.dirty);
    no_request(&mut peer).await;
}

// A terminal that appears in the tab this client already shows can belong
// to the client that restored it, so sizing it must not take it.
#[tokio::test]
async fn sizing_a_terminal_restored_into_the_shown_tab_does_not_take_it() {
    tokio::time::timeout(Duration::from_secs(5), async {
        let terminal = |id: &str| json!({"block_id": id, "flavor": "com.superlogical.terminal.shell", "owner": "peer"});
        let shown = |revision: u64, layout: Value, blocks: Vec<Value>| {
            json!({
                "session_id":"s", "revision":revision, "active_window_id":"w",
                "windows":[{"window_id":"w", "layers":[{"kind":"tiled", "layout":layout, "blocks":blocks}]}]
            })
        };
        let split = json!({"split":{
            "direction":"horizontal", "ratio":0.5,
            "before":{"block_id":"p"}, "after":{"block_id":"q"}
        }});
        let (listener, endpoint) = Peer::listen().await;
        let (connected, mut peer) = tokio::join!(Control::connect(&endpoint), Peer::accept(&listener, 27, false));
        let (ctl, _events) = connected.unwrap();
        let (data_tx, _data) = stream::bounded_channel();
        let (msg_tx, _msgs) = mpsc::unbounded_channel();
        let attached = shown(1, json!({"block_id":"p"}), vec![terminal("p")]);
        let mut app = App::new(endpoint, ctl.clone(), "s".into(), (1, attached), (80, 24), data_tx, msg_tx);
        app.on_view(1, shown(2, split, vec![terminal("p"), terminal("q")]));
        app.render_to(&mut Vec::new()).unwrap();

        let (mut takes, mut resized) = (Vec::new(), Vec::new());
        while let Ok(request) = tokio::time::timeout(Duration::from_millis(150), peer.next()).await {
            let payload = &request["payload"];
            match request["method"].as_str() {
                Some("session.own_block") => takes.push(payload["block_ids"][0].as_str().unwrap().to_owned()),
                Some("block.method") if payload["method"] == "resize" => {
                    resized.push(payload["block_id"].as_str().unwrap().to_owned());
                }
                _ => {}
            }
        }
        assert_eq!(takes, ["p"], "the terminal present at attach keeps its first take");
        assert!(resized.contains(&"p".to_owned()), "{resized:?}");
        assert!(resized.contains(&"q".to_owned()), "{resized:?}");
        ctl.close();
    })
    .await
    .unwrap();
}
