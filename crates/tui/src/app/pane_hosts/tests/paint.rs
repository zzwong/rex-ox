use super::*;

fn mouse(app: &App, kind: MouseEventKind, row: u16) -> Received {
    Received {
        workspace: app.display.reader_generation(),
        target: app.display.target(),
        input: Input::Event(Event::Mouse(MouseEvent { kind, column: 4, row, modifiers: KeyModifiers::NONE })),
    }
}

async fn request(peer: &mut Peer) -> Value {
    timeout(WAIT, peer.next()).await.unwrap()
}

async fn expect_resize(peer: &mut Peer, rows: u16) {
    let req = request(peer).await;
    assert_eq!(req["method"], "block.method");
    assert_eq!(req["payload"]["block_id"], "upper");
    assert_eq!(req["payload"]["method"], "resize");
    assert_eq!(req["payload"]["args"]["rows"], rows);
    peer.answer(&req, json!({})).await;
}

#[tokio::test]
async fn pane_host_press_and_wheel_queued_on_a_heading_cannot_hit_content_after_resize() {
    let (listener, endpoint) = Peer::listen().await;
    let (connected, mut peer) = tokio::join!(Control::connect(&endpoint), Peer::accept(&listener, 48, false));
    let (ctl, mut events) = connected.unwrap();
    let (tx, mut msgs) = mpsc::unbounded_channel();
    let mut upper = row("upper", Value::Null);
    upper["flavor"] = json!(session::SHELL_FLAVOR);
    let initial =
        view(4, "upper", vec![tile(split("vertical", "upper", "lower"), vec![upper, row("lower", json!(HOST))])]);
    let mut app = App::new(endpoint, ctl, "s".into(), (1, initial), (80, 12), stream::bounded_channel().0, tx);
    let req = read(&mut peer).await;
    answer(&mut peer, &req, 11, Some("Lab Beta")).await;
    deliver(&mut app, &mut msgs, &mut events).await;
    let t = Terminal::new(Options { cols: 80, rows: 10, ..Options::default() }).unwrap();
    let generation = install_fixture_stream(&mut app, "upper");
    open_snapshot(&mut app, generation, "upper", &t);
    data_chunk(&mut app, generation, "upper", b"\x1b[?1002h\x1b[?1006h");
    paint(&mut app);
    expect_resize(&mut peer, 5).await;
    assert!(screen_row(&app, 6).contains("Shell · Lab Beta"));
    let left = MouseButton::Left;
    let stale_press = mouse(&app, MouseEventKind::Down(left), 6);
    let stale_wheel = mouse(&app, MouseEventKind::ScrollUp, 6);

    app.on_resize(80, 16);
    paint(&mut app);
    expect_resize(&mut peer, 7).await;
    assert_eq!(app.placement.content_at(4, 6).unwrap().0, "upper");
    app.on_input(stale_press);
    app.on_input(stale_wheel);
    app.on_input(Received { target: InputTarget::Pane(Some(1)), ..mouse(&app, MouseEventKind::Down(left), 6) });
    no_request(&mut peer).await;

    app.on_input(mouse(&app, MouseEventKind::Down(left), 0));
    let req = request(&mut peer).await;
    assert_eq!(req["payload"]["args"]["data"], "\x1b[<0;5;1M");
    peer.answer(&req, json!({})).await;
    let stale_release = mouse(&app, MouseEventKind::Up(left), 0);
    app.on_resize(80, 18);
    paint(&mut app);
    expect_resize(&mut peer, 8).await;
    app.on_input(stale_release);
    let req = request(&mut peer).await;
    assert_eq!(req["payload"]["block_id"], "upper");
    assert_eq!(req["payload"]["args"]["data"], "\x1b[<0;5;1m");
    peer.answer(&req, json!({})).await;

    app.on_input(mouse(&app, MouseEventKind::ScrollUp, 6));
    let req = request(&mut peer).await;
    assert_eq!(req["payload"]["block_id"], "upper");
    assert_eq!(req["payload"]["args"]["data"], "\x1b[<64;5;7M");
    peer.answer(&req, json!({})).await;
}

#[tokio::test]
async fn pane_host_primary_click_on_a_visible_heading_only_focuses_its_pane() {
    for framed in [false, true] {
        let (listener, endpoint) = Peer::listen().await;
        let (connected, mut peer) = tokio::join!(Control::connect(&endpoint), Peer::accept(&listener, 48, false));
        let (ctl, mut events) = connected.unwrap();
        let (tx, mut msgs) = mpsc::unbounded_channel();
        let local = row("local", Value::Null);
        let mut remote = row("remote", json!(HOST));
        remote["flavor"] = json!(session::SHELL_FLAVOR);
        let (layers, heading_y) = if framed {
            (vec![tile(leaf("local"), vec![local]), float(leaf("remote"), vec![remote], [0.0, 0.0, 0.6, 0.6])], 0)
        } else {
            (vec![tile(split("vertical", "local", "remote"), vec![local, remote])], 12)
        };
        let initial = view(4, "local", layers);
        let mut app = App::new(endpoint, ctl, "s".into(), (1, initial), (80, 24), stream::bounded_channel().0, tx);
        let req = read(&mut peer).await;
        answer(&mut peer, &req, 11, Some("Lab Beta")).await;
        deliver(&mut app, &mut msgs, &mut events).await;
        let t = Terminal::new(Options::default()).unwrap();
        let generation = install_fixture_stream(&mut app, "remote");
        open_snapshot(&mut app, generation, "remote", &t);
        data_chunk(&mut app, generation, "remote", b"\x1b[?1002h\x1b[?1006h");
        paint(&mut app);
        let req = request(&mut peer).await;
        assert_eq!(req["payload"]["method"], "resize");
        peer.answer(&req, json!({})).await;
        assert!(screen_row(&app, heading_y).contains("Shell · Lab Beta"));
        assert_eq!(app.placement.content_at(4, heading_y), None);
        app.on_input(mouse(&app, MouseEventKind::ScrollUp, heading_y));
        app.on_input(mouse(&app, MouseEventKind::Down(MouseButton::Right), heading_y));
        no_request(&mut peer).await;
        app.on_input(mouse(&app, MouseEventKind::Down(MouseButton::Left), heading_y));
        let req = request(&mut peer).await;
        assert_eq!(req["method"], "session.focus_block");
        assert_eq!(req["payload"]["block_id"], "remote");
        assert!(app.drag.is_none());
        assert!(app.selection.is_none());
        app.on_input(mouse(&app, MouseEventKind::Up(MouseButton::Left), heading_y));
        no_request(&mut peer).await;
    }
}

#[tokio::test]
async fn pane_host_budget_and_padding_match_the_painted_graphemes() {
    let (mut app, mut msgs, mut peer, _, mut events) = recovery_fixture_at(48, marked(4)).await;
    let req = read(&mut peer).await;
    answer(&mut peer, &req, 11, Some("لا1")).await;
    deliver(&mut app, &mut msgs, &mut events).await;
    for (width, expected) in [(10, "Shel · لا1"), (12, "Shell · لا1─"), (13, " Shell · لا1 ")] {
        app.on_resize(width, 8);
        paint(&mut app);
        assert_eq!(screen_row(&app, 0), expected);
    }
    let float = view(5, "remote", vec![float(leaf("remote"), vec![row("remote", json!(HOST))], [0., 0., 1., 1.])]);
    app.on_view(1, float);
    app.on_resize(12, 8);
    paint(&mut app);
    assert_eq!(screen_row(&app, 0), "╭Shel · لا1╮");
}

#[tokio::test]
async fn pane_host_title_is_the_same_in_a_tile_and_single_pane_float() {
    for (raw, expected) in [("shell", "Lab Shell"), ("", "Lab Shell"), ("Lab Custom", "Lab Custom")] {
        let mut shell = row("remote", json!(HOST));
        shell["flavor"] = json!(session::SHELL_FLAVOR);
        shell["label"] = json!(raw);
        let initial = view(4, "remote", vec![tile(leaf("remote"), vec![shell.clone()])]);
        let (listener, endpoint) = Peer::listen().await;
        let (connected, mut peer) = tokio::join!(Control::connect(&endpoint), Peer::accept(&listener, 48, false));
        let (ctl, mut events) = connected.unwrap();
        let (tx, mut msgs) = mpsc::unbounded_channel();
        let mut app = App::new(endpoint, ctl, "s".into(), (1, initial), (80, 24), stream::bounded_channel().0, tx);
        let req = read(&mut peer).await;
        answer(&mut peer, &req, 11, Some("Lab Beta")).await;
        deliver(&mut app, &mut msgs, &mut events).await;
        let terminal = Terminal::new(Options::default()).unwrap();
        let generation = install_fixture_stream(&mut app, "remote");
        open_snapshot(&mut app, generation, "remote", &terminal);
        data_chunk(&mut app, generation, "remote", b"\x1b]2;Lab Shell\x07");
        let expected = format!("{expected} · Lab Beta");
        paint(&mut app);
        assert!(screen_row(&app, 0).starts_with(&format!(" {expected} ")));

        app.on_view(1, view(5, "remote", vec![float(leaf("remote"), vec![shell], [0.0, 0.0, 1.0, 1.0])]));
        paint(&mut app);
        assert!(screen_row(&app, 0).starts_with(&format!("╭ {expected} ")));
    }
}
