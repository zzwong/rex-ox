use super::{
    test_peer::Peer,
    tests::{answer_program_status, expect_focus_wire, key, no_request, prefix, received_key},
    *,
};

const DIRECTORY: &str = "com.superlogical.terminal.process";

fn window(id: &str, focus: &str, other: &str, flavor: &str) -> Value {
    json!({"window_id":id, "focused_block_id":focus, "layers":[{"kind":"tiled",
        "layout":{"split":{"direction":"horizontal", "ratio":0.5,
            "before":{"block_id":other}, "after":{"block_id":focus}}},
        "blocks":[{"block_id":focus, "flavor":flavor}, {"block_id":other, "flavor":flavor}]
    }]})
}

fn view(revision: u64, active: &str, windows: Vec<Value>) -> Value {
    json!({"session_id":"s", "label":"fixture", "revision":revision, "active_window_id":active, "windows":windows})
}

fn paint(app: &mut App) -> String {
    // Exercise the status row and layout paint boundary without starting terminal data sockets.
    let (cols, _) = app.size;
    let mut frame = Frame::new(cols, 1);
    app.draw_status(&mut frame, 0);
    app.placement = place_window(app.active_window().unwrap(), app.pane_area());
    app.display.frame_drawn(Some(1), app.attachment.revision());
    app.finish_painted_shell_create();
    app.display.publish_target(InputTarget::Layout { connection: 1, epoch: app.display.epoch() }).unwrap();
    (0..cols).map(|x| frame.get(x, 0).unwrap().text.as_str()).collect()
}

async fn fixture(short_deadline: bool) -> (App, Peer, mpsc::UnboundedReceiver<AppMsg>) {
    let (listener, endpoint) = Peer::listen().await;
    let (connected, peer) = tokio::join!(Control::connect(&endpoint), Peer::accept(&listener, 30, false));
    let (ctl, _) = connected.unwrap();
    let ctl = if short_deadline { ctl.with_short_reply_deadline() } else { ctl };
    let (data_tx, _data) = stream::bounded_channel();
    let (msg_tx, msgs) = mpsc::unbounded_channel();
    let initial = view(1, "old", vec![window("old", "a", "left", session::SHELL_FLAVOR)]);
    let mut app = App::new(endpoint, ctl, "s".into(), (1, initial), (80, 24), data_tx, msg_tx);
    paint(&mut app);
    (app, peer, msgs)
}

fn press(app: &mut App, command: char) {
    prefix(app);
    key(app, KeyCode::Char(command), KeyModifiers::NONE);
}

async fn expect(peer: &mut Peer, method: &str) -> Value {
    let request = tokio::time::timeout(Duration::from_secs(4), peer.next()).await.unwrap();
    assert_eq!(request["method"], method);
    request
}

async fn receive(app: &mut App, msgs: &mut mpsc::UnboundedReceiver<AppMsg>) {
    let reply = tokio::time::timeout(Duration::from_secs(4), msgs.recv()).await.unwrap().unwrap();
    app.on_msg(reply);
}

async fn start(app: &mut App, peer: &mut Peer, command: char, notice: &str) -> Value {
    app.dirty = false;
    press(app, command);
    assert!(app.dirty);
    let directory = expect(peer, DIRECTORY).await;
    assert_eq!(directory["payload"]["block_id"], "a");
    assert!(paint(app).contains(notice));
    directory
}

async fn answer_directory(peer: &mut Peer, directory: &Value) {
    peer.answer(directory, json!({"child":{"name":"sh", "cwd":"/lab/project"}})).await;
}

#[tokio::test]
async fn prefix_hint_remains_visible_while_opening_window() {
    let (mut app, mut peer, _) = fixture(false).await;
    start(&mut app, &mut peer, 'c', "Opening a window…").await;
    prefix(&mut app);
    let row = paint(&mut app);
    assert!(row.contains("Opening a window…") && row.contains(&format!("{} …", app.bindings.prefix_label())), "{row}");
    app.attachment.control().close();
}

#[tokio::test]
async fn create_after_click_targets_clicked_pane_before_focus_reply() {
    use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};

    let (mut app, mut peer, _) = fixture(false).await;
    app.on_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 5,
        row: 2,
        modifiers: KeyModifiers::NONE,
    });
    let focus = expect(&mut peer, "session.focus_block").await;
    assert_eq!(focus["payload"]["block_id"], "left");
    press(&mut app, 'c');
    let directory = expect(&mut peer, DIRECTORY).await;
    key(&mut app, KeyCode::Char('x'), KeyModifiers::NONE);
    let typed = expect(&mut peer, "client.key").await;
    assert_eq!(typed["payload"]["block_id"], "left");
    assert_eq!(directory["payload"]["block_id"], "left");
    app.attachment.control().close();
}

#[tokio::test]
async fn relative_focus_wire_matches_each_command() {
    let context = CommandContext { connection: Some(1), layout_epoch: None };
    for (command, direction) in [
        (Command::FocusLeft, "left"),
        (Command::FocusRight, "right"),
        (Command::FocusUp, "up"),
        (Command::FocusDown, "down"),
    ] {
        let (mut app, mut peer, ..) = fixture(false).await;
        app.command(command, context, KeyEventKind::Press);
        expect_direction_wire(&mut peer, direction).await;
        app.attachment.control().close();
    }
    for (command, method) in [
        (Command::NextPane, "session.focus_next_pane"),
        (Command::NextWindow, "session.focus_next_window"),
        (Command::PreviousWindow, "session.focus_previous_window"),
    ] {
        let (mut app, mut peer, ..) = fixture(false).await;
        app.command(command, context, KeyEventKind::Press);
        let payload = r#"{"session_id":"s","wrap":true}"#;
        expect_focus_wire(&mut peer, method, payload, payload).await;
        app.attachment.control().close();
    }
}

async fn expect_direction_wire(peer: &mut Peer, direction: &str) -> Value {
    expect_focus_wire(
        peer,
        "session.focus_direction",
        &format!(r#"{{"session_id":"s","direction":"{direction}","wrap":true}}"#),
        &format!(r#"{{"direction":"{direction}","session_id":"s","wrap":true}}"#),
    )
    .await
}

#[tokio::test]
async fn focus_command_waits_for_the_new_window() {
    let (mut app, mut peer, mut msgs) = fixture(false).await;
    let directory = start(&mut app, &mut peer, 'c', "Opening a window…").await;
    press(&mut app, 'h');
    key(&mut app, KeyCode::Char('x'), KeyModifiers::NONE);
    let typed = expect(&mut peer, "client.key").await;
    assert_eq!(typed["payload"]["block_id"], "a");
    peer.answer(&typed, json!({})).await;
    no_request(&mut peer).await;
    answer_directory(&mut peer, &directory).await;
    let create = expect(&mut peer, "session.new_window").await;
    assert_eq!(create["payload"]["layout"], session::shell_layout(Some("/lab/project")));
    let mut server_view = view(2, "new", vec![window("new", "b", "new-left", "fixture.tile")]);
    app.on_view(1, server_view.clone());
    paint(&mut app);
    assert!(app.replay_shell_commands().is_none());
    no_request(&mut peer).await;

    // The server can publish the layout before acknowledging the mutation.
    peer.answer(&create, json!({"window_id":"new", "revision":2})).await;
    receive(&mut app, &mut msgs).await;
    assert!(!paint(&mut app).contains("Opening a window"));
    assert!(app.replay_shell_commands().is_none());
    let focus = expect_direction_wire(&mut peer, "left").await;
    assert_eq!(server_view["active_window_id"], "new");
    server_view["windows"][0]["focused_block_id"] = json!("new-left");
    server_view["revision"] = json!(3);
    peer.answer(&focus, json!({"revision":3})).await;
    app.on_view(1, server_view);
    assert_eq!(app.focused_block().as_deref(), Some("new-left"));
    no_request(&mut peer).await;
    app.attachment.control().close();
}

#[tokio::test]
async fn splits_and_floats_replay_in_order_only_after_the_confirmed_layout_paints() {
    for (command, method, notice) in
        [('|', "session.new_split", "Splitting the pane…"), ('F', "session.new_layer", "Opening a float…")]
    {
        let (mut app, mut peer, mut msgs) = fixture(false).await;
        let directory = start(&mut app, &mut peer, command, notice).await;
        press(&mut app, 'h');
        press(&mut app, 'l');
        answer_directory(&mut peer, &directory).await;
        let create = expect(&mut peer, method).await;
        peer.answer(&create, json!({})).await;
        let read = expect(&mut peer, "session.view").await;
        peer.answer(&read, view(2, "old", vec![window("old", "b", "left", "fixture.tile")])).await;
        receive(&mut app, &mut msgs).await;
        app.replay_shell_commands();
        no_request(&mut peer).await;
        paint(&mut app);
        assert!(!paint(&mut app).contains(notice));
        app.replay_shell_commands();
        for direction in ["left", "right"] {
            let focus = expect(&mut peer, "session.focus_direction").await;
            assert_eq!(focus["payload"]["direction"], direction);
            peer.answer(&focus, json!({})).await;
        }
        app.attachment.control().close();
    }
}

#[tokio::test]
async fn refusal_clears_pending_and_releases_commands_on_the_existing_layout() {
    let (mut app, mut peer, mut msgs) = fixture(false).await;
    let directory = start(&mut app, &mut peer, 'F', "Opening a float…").await;
    press(&mut app, 'h');
    answer_directory(&mut peer, &directory).await;
    let create = expect(&mut peer, "session.new_layer").await;
    peer.send(json!({"type":"response", "id":create["id"], "error":{"code":"forbidden", "message":"fixture"}})).await;
    receive(&mut app, &mut msgs).await;
    let row = paint(&mut app);
    assert!(row.contains("forbidden: fixture"), "{row}");
    assert!(!row.contains("Opening a float"));
    app.replay_shell_commands();
    expect(&mut peer, "session.focus_direction").await;
    assert_eq!(app.focused_block().as_deref(), Some("a"));
    app.attachment.control().close();
}

#[tokio::test]
async fn overflow_notice_keeps_the_refusal_visible() {
    let (mut app, mut peer, mut msgs) = fixture(false).await;
    let directory = start(&mut app, &mut peer, 'F', "Opening a float…").await;
    for _ in 0..33 {
        press(&mut app, 'h');
    }
    answer_directory(&mut peer, &directory).await;
    let create = expect(&mut peer, "session.new_layer").await;
    peer.send(json!({"type":"response", "id":create["id"], "error":{"code":"forbidden", "message":"fixture"}})).await;
    receive(&mut app, &mut msgs).await;
    let refusal = app.status.clone().unwrap();
    app.replay_shell_commands();
    for _ in 0..32 {
        let focus = expect(&mut peer, "session.focus_direction").await;
        peer.answer(&focus, json!({})).await;
    }
    let row = paint(&mut app);
    assert!(row.contains(&refusal) && row.contains("Some commands did not run."), "{row}");
    no_request(&mut peer).await;
    app.attachment.control().close();
}

#[tokio::test]
async fn clicked_pane_receives_keys_and_pastes_after_focus_is_painted_during_create() {
    use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};

    let (mut app, mut peer, mut msgs) = fixture(false).await;
    let directory = start(&mut app, &mut peer, 'c', "Opening a window…").await;
    press(&mut app, 'h');
    app.on_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 5,
        row: 2,
        modifiers: KeyModifiers::NONE,
    });
    let focus = expect(&mut peer, "session.focus_block").await;
    assert_eq!(focus["payload"]["block_id"], "left");
    peer.answer(&focus, json!({})).await;
    let read = expect(&mut peer, "session.view").await;
    let mut shown = app.attachment.raw_view().clone();
    shown["revision"] = json!(2);
    shown["windows"][0]["focused_block_id"] = json!("left");
    peer.answer(&read, shown).await;
    receive(&mut app, &mut msgs).await;
    answer_program_status(&mut peer, "s", &["a", "left"]).await;
    assert!(paint(&mut app).contains("Opening a window…"));
    assert_eq!(app.focused_block().as_deref(), Some("left"));

    key(&mut app, KeyCode::Char('x'), KeyModifiers::NONE);
    let typed = expect(&mut peer, "client.key").await;
    peer.answer(&typed, json!({})).await;
    app.on_input(Received {
        input: Input::Event(Event::Paste("sample".into())),
        target: app.display.target(),
        workspace: app.display.workspace(),
    });
    let paste = expect(&mut peer, "block.method").await;
    assert_eq!(paste["payload"]["method"], "write");
    assert_eq!(
        (typed["payload"]["block_id"].as_str(), paste["payload"]["block_id"].as_str()),
        (Some("left"), Some("left"))
    );
    assert_eq!(paste["payload"]["args"]["data"], "sample");
    peer.answer(&paste, json!({})).await;
    no_request(&mut peer).await;
    answer_directory(&mut peer, &directory).await;
    let create = expect(&mut peer, "session.new_window").await;
    assert_eq!(create["payload"]["layout"], session::shell_layout(Some("/lab/project")));
    app.attachment.control().close();
}

#[tokio::test]
async fn literal_prefix_goes_to_the_source_during_create() {
    let (mut app, mut peer, _) = fixture(false).await;
    start(&mut app, &mut peer, 'c', "Opening a window…").await;
    let mut shown = app.attachment.raw_view().clone();
    shown["revision"] = json!(2);
    shown["windows"][0]["focused_block_id"] = json!("left");
    app.on_view(1, shown);
    paint(&mut app);
    answer_program_status(&mut peer, "s", &["a", "left"]).await;
    prefix(&mut app);
    prefix(&mut app);
    let sent = tokio::time::timeout(Duration::from_millis(250), peer.next()).await.expect("literal prefix was held");
    assert_eq!(sent["method"], "client.key");
    assert_eq!(sent["payload"]["block_id"], "a");
    assert_eq!(sent["payload"]["key"]["key"], "bracket_right");
    assert_eq!(sent["payload"]["key"]["mods"], "ctrl");
    peer.answer(&sent, json!({})).await;
    app.attachment.control().close();
}

#[tokio::test]
async fn detach_does_not_wait_for_the_create() {
    let (mut app, mut peer, _) = fixture(false).await;
    start(&mut app, &mut peer, 'c', "Opening a window…").await;
    press(&mut app, 'h');
    prefix(&mut app);
    let detach = received_key(&app, KeyCode::Char('d'), KeyModifiers::NONE);
    assert_eq!(app.on_input(detach).as_deref(), Some("detached"));
    no_request(&mut peer).await;
    app.attachment.control().close();
}

#[tokio::test]
async fn directory_timeout_uses_defaults_and_unknown_create_does_not_run_held_commands() {
    let (mut app, mut peer, mut msgs) = fixture(true).await;
    start(&mut app, &mut peer, 'c', "Opening a window…").await;
    press(&mut app, 'h');
    let create = expect(&mut peer, "session.new_window").await;
    assert_eq!(create["payload"]["layout"], session::shell_layout(None));
    assert!(paint(&mut app).contains("Opening a window…"));
    receive(&mut app, &mut msgs).await;
    let row = paint(&mut app);
    assert!(row.contains("Window not confirmed. Check the window list. Commands not run."), "{row}");
    assert!(!row.contains("Opening a window"));
    app.replay_shell_commands();
    expect(&mut peer, "session.view").await;
    no_request(&mut peer).await;
    app.attachment.control().close();
}

#[tokio::test]
async fn an_open_dialog_delays_held_commands_until_it_closes() {
    let (mut app, mut peer, mut msgs) = fixture(false).await;
    let directory = start(&mut app, &mut peer, 'c', "Opening a window…").await;
    press(&mut app, 'h');
    app.show_overlay(Overlay::Sessions(Box::new(SessionPicker::new(1, 1))));
    answer_directory(&mut peer, &directory).await;
    let create = expect(&mut peer, "session.new_window").await;
    peer.answer(&create, json!({"revision":2})).await;
    receive(&mut app, &mut msgs).await;
    app.on_view(1, view(2, "new", vec![window("new", "b", "left", "fixture.tile")]));
    paint(&mut app);
    app.replay_shell_commands();
    no_request(&mut peer).await;
    app.overlay = None;
    paint(&mut app);
    app.replay_shell_commands();
    expect(&mut peer, "session.focus_direction").await;
    app.attachment.control().close();
}

#[tokio::test]
async fn an_acknowledgment_without_a_visible_layout_expires_without_replaying() {
    let (mut app, mut peer, mut msgs) = fixture(false).await;
    let directory = start(&mut app, &mut peer, 'c', "Opening a window…").await;
    press(&mut app, 'h');
    answer_directory(&mut peer, &directory).await;
    let create = expect(&mut peer, "session.new_window").await;
    peer.answer(&create, json!({"window_id":"new", "revision":2})).await;
    receive(&mut app, &mut msgs).await;
    assert!(paint(&mut app).contains("Opening a window…"));
    app.expire_shell_create(Instant::now() + Duration::from_secs(60));
    let row = paint(&mut app);
    assert!(row.contains("Window opened but its layout did not appear. Commands not run."), "{row}");
    assert!(!row.contains("Opening a window"));
    app.replay_shell_commands();
    expect(&mut peer, "session.view").await;
    no_request(&mut peer).await;
    app.attachment.control().close();
}

#[tokio::test]
async fn disconnect_shows_reconnecting_and_reports_dropped_commands() {
    let (mut app, mut peer, mut msgs) = fixture(false).await;
    let directory = start(&mut app, &mut peer, 'c', "Opening a window…").await;
    press(&mut app, 'h');
    answer_directory(&mut peer, &directory).await;
    let create = expect(&mut peer, "session.new_window").await;
    app.on_lost("fixture disconnected".into());
    let row = paint(&mut app);
    assert!(row.to_lowercase().contains("reconnecting") && row.contains("Commands not run."), "{row}");
    assert!(!row.contains("Opening a window"), "{row}");
    peer.answer(&create, json!({"revision":2})).await;
    receive(&mut app, &mut msgs).await;
    app.replay_shell_commands();
    no_request(&mut peer).await;
    app.attachment.control().close();
}

#[tokio::test]
async fn switching_sessions_reports_dropped_commands_and_ignores_a_late_reply() {
    let (mut app, mut peer, mut msgs) = fixture(false).await;
    let directory = start(&mut app, &mut peer, 'c', "Opening a window…").await;
    press(&mut app, 'h');
    answer_directory(&mut peer, &directory).await;
    let create = expect(&mut peer, "session.new_window").await;
    let mut replacement = view(3, "new", vec![window("new", "b", "left", "fixture.tile")]);
    replacement["session_id"] = json!("next");
    app.show_session(1, 0, "next".into(), replacement);
    let detach = expect(&mut peer, "session.detach").await;
    assert_eq!(detach["payload"]["session_id"], "s");
    peer.answer(&create, json!({"revision":2})).await;
    receive(&mut app, &mut msgs).await;
    let row = paint(&mut app);
    assert!(row.contains("Commands not run."), "{row}");
    assert!(!row.contains("Opening a window"), "{row}");
    app.replay_shell_commands();
    no_request(&mut peer).await;
    app.attachment.control().close();
}
