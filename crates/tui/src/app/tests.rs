use std::io;

use super::{test_peer::Peer, *};

pub(super) async fn expect_rpc(peer: &mut Peer, method: &str, payload: Value, reply: Value) {
    let request = tokio::time::timeout(Duration::from_secs(2), peer.next()).await.unwrap();
    assert_eq!(request["method"], method);
    assert_eq!(request["payload"], payload);
    peer.answer(&request, reply).await;
}

pub(super) async fn expect_focus_wire(peer: &mut Peer, method: &str, ordered: &str, sorted: &str) -> Value {
    let text = tokio::time::timeout(Duration::from_secs(4), peer.next_wire()).await.unwrap();
    let request: Value = serde_json::from_str(&text).unwrap();
    let id = &request["id"];
    assert!(id.is_string(), "{text}");
    // The workspace enables serde_json's preserve_order feature through the GUI.
    let order = json!({"b": 0, "a": 0});
    let expected = if order.as_object().unwrap().keys().next().is_some_and(|key| key == "b") {
        format!(r#"{{"type":"request","id":{id},"method":"{method}","payload":{ordered}}}"#)
    } else {
        format!(r#"{{"id":{id},"method":"{method}","payload":{sorted},"type":"request"}}"#)
    };
    assert_eq!(text, expected);
    request
}

pub(super) async fn expect_block_method(peer: &mut Peer, block: &str, method: &str, args: Value) {
    expect_rpc(
        peer,
        "block.method",
        json!({"session_id":"s", "block_id":block, "method":method, "args":args}),
        json!({}),
    )
    .await;
}

pub(super) fn received_key(app: &App, code: KeyCode, mods: KeyModifiers) -> Received {
    Received {
        input: Input::Key(KeyEvent::new(code, mods), KeyInfo::default()),
        workspace: app.display.reader_generation(),
        target: app.display.target(),
    }
}

pub(super) fn key(app: &mut App, code: KeyCode, mods: KeyModifiers) {
    app.on_input(received_key(app, code, mods));
}

pub(super) fn prefix(app: &mut App) {
    key(app, KeyCode::Char(']'), KeyModifiers::CONTROL);
}

pub(super) fn install_picker(app: &mut App, connection: u64, list: Vec<session::SessionEntry>) {
    app.picker_request += 1;
    let mut picker = SessionPicker::new(app.picker_request, connection);
    picker.set_sessions(list, app.attachment.session());
    app.overlay = Some(Overlay::Sessions(Box::new(picker)));
}

pub(super) fn open_new_session_prompt(app: &mut App, connection: u64) {
    install_picker(app, connection, vec![]);
    app.render_to(&mut Vec::new()).unwrap();
    key(app, KeyCode::Char('n'), KeyModifiers::NONE);
    key(app, KeyCode::Char('w'), KeyModifiers::NONE);
    app.render_to(&mut Vec::new()).unwrap();
}

pub(super) async fn no_request(peer: &mut Peer) {
    if let Ok(req) = tokio::time::timeout(Duration::from_millis(75), peer.next()).await {
        panic!("unexpected request: {}", req["method"]);
    }
}

pub(super) async fn answer_program_status(peer: &mut Peer, session: &str, blocks: &[&str]) {
    let mut remaining: HashSet<_> = blocks.iter().copied().collect();
    for _ in blocks {
        let request = tokio::time::timeout(Duration::from_secs(2), peer.next()).await.unwrap();
        assert_eq!(request["method"], "block.method");
        let block = request["payload"]["block_id"].as_str().unwrap();
        assert!(remaining.remove(block), "unexpected status read: {request}");
        assert_eq!(
            request["payload"],
            json!({"session_id":session, "block_id":block, "method":"program_status", "args":{}})
        );
        peer.answer(&request, json!({"records":[]})).await;
    }
}

pub(super) struct BrokenFrame {
    pub(super) fail_on_flush: bool,
}

impl Write for BrokenFrame {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.fail_on_flush { Ok(bytes.len()) } else { Err(io::ErrorKind::BrokenPipe.into()) }
    }

    fn flush(&mut self) -> io::Result<()> {
        Err(io::ErrorKind::BrokenPipe.into())
    }
}

pub(super) fn host_reader(app: &mut App) -> (input::Reader, io::PipeWriter) {
    let (read, write) = io::pipe().unwrap();
    app.display.prepare_reader(std::os::fd::OwnedFd::from(read).into(), input::StartupInput::default(), None).unwrap();
    app.render_to(&mut Vec::new()).unwrap();
    (app.display.spawn_reader().unwrap(), write)
}

pub(super) async fn host_bytes(
    app: &mut App,
    reader: &mut input::Reader,
    host: &mut io::PipeWriter,
    bytes: &[u8],
    events: usize,
) {
    host.write_all(bytes).unwrap();
    for _ in 0..events {
        assert!(app.on_input(reader.recv().await.unwrap()).is_none());
    }
}

pub(super) fn splittable_window() -> Value {
    json!({"window_id":"a", "label":"build", "focused_block_id":"p", "layers":[{
        "kind":"tiled", "layout":{"block_id":"p"}, "blocks":[
            {"block_id":"p", "flavor":"fixture.placeholder", "owner":"fixture"}
        ]
    }]})
}

pub(super) async fn reconnect_create_fence(resumed: bool, revision: u64) {
    tokio::time::timeout(Duration::from_secs(5), async {
        let (listener, endpoint) = Peer::listen().await;
        let (connected, first) = tokio::join!(Control::connect(&endpoint), Peer::accept(&listener, revision, false));
        let (ctl, mut events) = connected.unwrap();
        let (data_tx, _data) = stream::bounded_channel();
        let (msg_tx, mut msgs) = mpsc::unbounded_channel();
        let view = json!({"session_id":"s", "revision":4, "label":"main", "active_window_id":"a",
            "windows":[splittable_window()]});
        let mut app = App::new(endpoint, ctl.clone(), "s".into(), (1, view.clone()), (80, 24), data_tx, msg_tx);
        let (mut reader, mut host) = host_reader(&mut app);
        open_new_session_prompt(&mut app, 1);
        let old_prompt_target = app.display.target();
        let old_prompt = app.overlay.take();
        app.render_to(&mut Vec::new()).unwrap();
        prefix(&mut app);
        let old_prefix = app.prefix.take();
        let old_switch = app.attach_attempts.begin(Some("old"));
        let mut parser = input::Parser::default();
        let mut buffered = Vec::new();
        // Alt+] can look like the start of an OSC reply until a pause.
        parser.push(b"\x1b]\x1dc\x1d%", app.display.target(), &mut buffered);
        assert!(buffered.is_empty());
        let queued_creates = ['c', '%'].map(|command| {
            [
                received_key(&app, KeyCode::Char(']'), KeyModifiers::CONTROL),
                received_key(&app, KeyCode::Char(command), KeyModifiers::NONE),
            ]
        });
        app.overlay = old_prompt;
        app.render_to(&mut Vec::new()).unwrap();
        assert_eq!(app.display.target(), old_prompt_target);
        drop(first);
        let mut next = Peer::accept(&listener, revision, resumed).await;
        let Some(control::Event::Lost(why)) = events.recv().await else { panic!("expected Lost") };
        assert!(
            matches!(events.recv().await, Some(control::Event::Back { connection: 2, resumed: r }) if r == resumed)
        );
        assert_eq!(ctl.connection(), 2);
        assert!(ctl.is_up());
        // The supervisor is live, but neither event has reached App.
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        assert_eq!(app.status.as_deref(), Some(CONNECTION_CHANGED));
        app.render_to(&mut Vec::new()).unwrap();
        for command in ['%', 'c'] {
            prefix(&mut app);
            key(&mut app, KeyCode::Char(command), KeyModifiers::NONE);
            assert_eq!(app.status.as_deref(), Some(CONNECTION_CHANGED));
        }
        no_request(&mut next).await;

        // Enter on the recovered screen must not submit a prompt from the old connection.
        let old_prompt = Some(Overlay::Prompt {
            kind: PromptKind::NewSession { picker: app.picker_request, connection: 1 },
            text: "old".into(),
        });
        app.on_lost(why);
        app.on_back(2, resumed);
        let recovery = next.next().await;
        assert_eq!(recovery["method"], if resumed { "session.view" } else { "session.attach" });
        let old_view = json!({"session_id":"s", "revision":99, "label":"stale"});
        app.on_msg(AppMsg::View { connection: 1, session_id: "s".into(), view: Some(old_view.clone()) });
        app.on_msg(AppMsg::SessionOpened {
            connection: 1,
            seq: old_switch,
            session_id: "old".into(),
            view: Ok(old_view),
            created: false,
        });
        assert_eq!(app.attachment.raw_view(), &view);
        assert_eq!(app.attachment.session(), "s");
        if resumed {
            let inventory = next.next().await;
            assert_eq!(inventory["method"], "client.list");
            next.answer(&inventory, json!({"clients":[{"client_id":"fixture", "session_ids":["s"]}]})).await;
            app.on_msg(msgs.recv().await.unwrap());
        }
        app.render_to(&mut Vec::new()).unwrap();
        prefix(&mut app);
        key(&mut app, KeyCode::Char('c'), KeyModifiers::NONE);
        assert_eq!(app.status.as_deref(), Some(CONNECTION_CHANGED));
        no_request(&mut next).await;

        if resumed {
            // A same-revision reply is enough, but only after it has been painted.
            next.answer(&recovery, view.clone()).await;
        } else {
            let mut lower_revision = view.clone();
            lower_revision["revision"] = json!(1);
            next.answer(&recovery, json!({"view":lower_revision})).await;
        }
        app.on_msg(msgs.recv().await.unwrap());
        assert!(app.attachment.accepted_on(2));
        app.on_resize(0, 24);
        let mut empty = Vec::new();
        app.render_to(&mut empty).unwrap();
        assert!(empty.is_empty());
        assert_eq!(app.display.displayed(), None);
        assert_eq!(app.display.painted_revision(), 4);
        assert_eq!(app.display.target(), InputTarget::Pane(None));
        app.on_resize(80, 24);
        for fail_on_flush in [false, true] {
            assert!(app.render_frame(&mut BrokenFrame { fail_on_flush }, false, true).is_err());
            assert_eq!(app.display.displayed(), None);
            assert_eq!(app.display.painted_revision(), 4);
            assert_eq!(app.display.target(), InputTarget::Pane(None));
            host_bytes(&mut app, &mut reader, &mut host, b"\x1d%", 2).await;
            assert_eq!(app.status.as_deref(), Some(CONNECTION_CHANGED));
            no_request(&mut next).await;
        }
        let mut bytes = Vec::new();
        app.render_to(&mut bytes).unwrap();
        assert!(!bytes.is_empty());
        assert_eq!(app.display.displayed(), Some(2));
        assert_eq!(app.display.painted_revision(), if resumed { 4 } else { 1 });
        parser.push(b"Q", app.display.target(), &mut buffered);
        parser.flush(&mut buffered);
        for received in buffered {
            app.on_input(received);
        }
        no_request(&mut next).await;
        // A command can also consist of two individually complete keys
        // from different reads on either side of the repaint.
        let mut mixed = Vec::new();
        parser.push(b"\x1d", InputTarget::Pane(Some(1)), &mut mixed);
        parser.push(b"c", InputTarget::Pane(Some(2)), &mut mixed);
        for received in mixed {
            app.on_input(received);
        }
        assert_eq!(app.status.as_deref(), Some(CONNECTION_CHANGED));
        for [prefix, command] in queued_creates {
            app.on_input(prefix);
            app.on_input(command);
            assert_eq!(app.status.as_deref(), Some(CONNECTION_CHANGED));
        }
        no_request(&mut next).await;

        app.overlay = old_prompt;
        app.status = None;
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        assert_eq!(app.status.as_deref(), Some(CONNECTION_CHANGED));
        assert!(app.overlay.is_none());
        app.prefix = old_prefix;
        key(&mut app, KeyCode::Char('%'), KeyModifiers::NONE);
        assert_eq!(app.status.as_deref(), Some(CONNECTION_CHANGED));
        no_request(&mut next).await;

        for (command, method) in [('%', "session.new_split"), ('c', "session.new_window"), ('n', "session.create")] {
            if command == 'n' {
                open_new_session_prompt(&mut app, 2);
                key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
            } else {
                host_bytes(&mut app, &mut reader, &mut host, &[0x1d, command as u8], 2).await;
            }
            let req = next.next().await;
            assert_eq!(req["method"], method);
            assert_eq!(req["payload"].get("idempotency_key").is_some(), revision >= 26);
            let payload = match command {
                '%' => json!({"anchor_id":"p", "block_ids":["q"], "split_ids":["pq"],
                    "revision":app.attachment.revision() + 1}),
                'n' => json!({"session_id":"created"}),
                _ => json!({}),
            };
            next.answer(&req, payload).await;
            if command == '%' {
                let msg = msgs.recv().await.unwrap();
                assert!(matches!(msg, AppMsg::SplitDone(_)));
                app.on_msg(msg);
            }
        }
        app.on_msg(msgs.recv().await.unwrap());
        let attach = next.next().await;
        assert_eq!(attach["method"], "session.attach");
        let new_view = json!({"session_id":"created", "revision":1, "windows":[]});
        next.answer(&attach, json!({"view":new_view})).await;
        app.on_msg(msgs.recv().await.unwrap());
        assert_eq!(app.attachment.session(), "created");
        assert_eq!(app.display.displayed(), None);
        // A delayed read of the previous session may omit its ID in the reply.
        app.on_msg(AppMsg::View { connection: 2, session_id: "s".into(), view: Some(json!({"revision":99})) });
        assert_eq!(app.attachment.raw_view(), &new_view);
        let detach = next.next().await;
        assert_eq!(detach["method"], "session.detach");
        assert_eq!(detach["payload"]["session_id"], "s");
        no_request(&mut next).await;
        ctl.close();
    })
    .await
    .unwrap();
}

pub(super) type RecoveryFixture =
    (App, mpsc::UnboundedReceiver<AppMsg>, Peer, tokio::net::TcpListener, mpsc::UnboundedReceiver<control::Event>);

pub(super) async fn recovery_fixture() -> RecoveryFixture {
    recovery_fixture_with_view(json!({"session_id":"s", "revision":4, "label":"main", "windows":[]})).await
}

pub(super) async fn recovery_fixture_with_view(view: Value) -> RecoveryFixture {
    recovery_fixture_at(27, view).await
}

pub(super) async fn recovery_fixture_at(api_revision: u64, view: Value) -> RecoveryFixture {
    let (listener, endpoint) = Peer::listen().await;
    let (connected, first) = tokio::join!(Control::connect(&endpoint), Peer::accept(&listener, api_revision, false));
    let (ctl, events) = connected.unwrap();
    let (data_tx, _data) = stream::bounded_channel();
    let (msg_tx, msgs) = mpsc::unbounded_channel();
    let mut app = App::new(endpoint, ctl, "s".into(), (1, view), (80, 24), data_tx, msg_tx);
    app.render_to(&mut Vec::new()).unwrap();
    (app, msgs, first, listener, events)
}

pub(super) async fn send_call_event(
    peer: &mut Peer,
    events: &mut mpsc::UnboundedReceiver<control::Event>,
    seq: u64,
    kind: &str,
    payload: &Value,
) -> control::Event {
    peer.send(json!({"type":"event", "seq":seq, "payload":{"type":kind, "payload":payload}})).await;
    tokio::time::timeout(Duration::from_secs(2), events.recv()).await.unwrap().unwrap()
}

pub(super) enum DeclineCase {
    Fast,
    Expired,
    Reconnect,
}

pub(super) fn callback() -> (&'static str, Value) {
    (
        "client_call_requested",
        json!({"call_id":"remote-call", "server":"Lab Beta", "method":"session.list", "payload":{}}),
    )
}

pub(super) fn unrouted_perform() -> (&'static str, Value) {
    ("client_perform_requested", json!({"call_id":"perform", "action":"fixture.unrouted", "timeout_ms":10000}))
}

pub(super) async fn expect_unsupported_event((kind, mut payload): (&str, Value), case: DeclineCase) {
    let (mut app, _, mut peer, listener, mut events) = recovery_fixture().await;
    let mut event = send_call_event(&mut peer, &mut events, 1, kind, &payload).await;
    if matches!(case, DeclineCase::Reconnect) {
        let original = app.attachment.control().connection();
        drop(peer);
        peer = tokio::time::timeout(Duration::from_secs(5), Peer::accept(&listener, 27, true)).await.unwrap();
        let lost = tokio::time::timeout(Duration::from_secs(2), events.recv()).await.unwrap().unwrap();
        let back = tokio::time::timeout(Duration::from_secs(2), events.recv()).await.unwrap().unwrap();
        assert!(matches!(lost, control::Event::Lost(_)));
        assert!(matches!(back, control::Event::Back { connection, resumed: true }
            if connection == app.attachment.control().connection() && connection != original));
        // The socket can already be live before the frontend drains the held event.
        assert!(app.on_control(event).is_none());
        no_request(&mut peer).await;
        payload["call_id"] = json!("fresh-call");
        event = send_call_event(&mut peer, &mut events, 2, kind, &payload).await;
    }
    assert!(app.on_control(event).is_none());
    let reply = tokio::time::timeout(Duration::from_secs(2), peer.next()).await.expect("missing client.reply");
    assert_eq!(reply["method"], "client.reply");
    assert_eq!(reply["payload"]["call_id"], payload["call_id"]);
    assert_eq!(reply["payload"]["error"]["code"], "not_supported");
    assert!(reply["payload"].get("result").is_none());
    if matches!(case, DeclineCase::Expired) {
        peer.send(json!({"type":"response", "id":reply["id"], "error":{"code":"not_found"}})).await;
    }
    no_request(&mut peer).await;
}

pub(super) fn rendered_status(app: &App) -> String {
    let frame = app.prev.as_ref().unwrap();
    (0..frame.cols).map(|x| frame.get(x, frame.rows - 1).unwrap().text.as_str()).collect()
}

pub(super) async fn attachment_inventory(peer: &mut Peer, ids: &[&str]) {
    let list = peer.next().await;
    assert_eq!(list["method"], "client.list");
    peer.answer(&list, json!({"clients":[{"client_id":"fixture", "session_ids":ids}]})).await;
}

pub(super) async fn expect_session_request(peer: &mut Peer, method: &str, id: &str) -> Value {
    let request = peer.next().await;
    assert_eq!(request["method"], method);
    assert_eq!(request["payload"], json!({"session_id": id}));
    request
}

pub(super) async fn answer_open(peer: &mut Peer, request: &Value, id: &str, revision: u64) {
    peer.answer(request, json!({"view":{"session_id":id, "revision":revision, "windows":[]}})).await;
}

pub(super) fn unanswered() -> anyhow::Error {
    control::Unanswered { waited: Duration::from_secs(15) }.into()
}

/// A cleanup whose detach was sent on connection 1 and then went unanswered.
pub(super) fn seed_timed_out_detach(app: &mut App, seq: u64, id: &str) {
    app.attach_attempts.seed_pending_detach(1, seq, id);
    app.on_msg(AppMsg::AttachmentDetached { connection: 1, seq, session_id: id.into(), result: Err(unanswered()) });
    assert_eq!(app.priority_notice(), Some(ATTACHMENT_UNCONFIRMED));
}

/// Receives the next reply and checks which connection, cleanup and session it is for.
pub(super) async fn checked(msgs: &mut mpsc::UnboundedReceiver<AppMsg>, at: u64, cleanup: u64, id: &str) -> AppMsg {
    let msg = msgs.recv().await.unwrap();
    match &msg {
        AppMsg::AttachmentChecked { connection, seq, session_id, .. }
        | AppMsg::AttachmentDetached { connection, seq, session_id, .. } => {
            assert_eq!((*connection, *seq, session_id.as_str()), (at, cleanup, id));
        }
        _ => panic!("expected a cleanup reply"),
    }
    msg
}

pub(super) async fn create_timeout_row(key: Option<char>, method: &str) -> String {
    let (listener, endpoint) = Peer::listen().await;
    let (connected, mut peer) = tokio::join!(Control::connect(&endpoint), Peer::accept(&listener, 27, false));
    let (ctl, _events) = connected.unwrap();
    let ctl = ctl.with_short_reply_deadline();
    let (data_tx, _data_rx) = stream::bounded_channel();
    let (msg_tx, mut msgs) = mpsc::unbounded_channel();
    let view = json!({"label":"main", "active_window_id":"a", "windows":[
        splittable_window(), {"window_id":"b", "label":"test"}
    ]});
    let mut app = App::new(endpoint, ctl.clone(), "fixture".into(), (1, view), (80, 24), data_tx, msg_tx);
    app.render_to(&mut Vec::new()).unwrap();
    if let Some(command) = key {
        prefix(&mut app);
        self::key(&mut app, KeyCode::Char(command), KeyModifiers::NONE);
    } else {
        open_new_session_prompt(&mut app, 1);
        self::key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
    }
    let request = tokio::time::timeout(Duration::from_secs(4), peer.next()).await.unwrap();
    assert_eq!(request["method"], method);
    // Keep the socket open so the reply wait expires without disconnecting.
    let notice = tokio::time::timeout(Duration::from_secs(4), msgs.recv()).await.unwrap().unwrap();
    app.on_msg(notice);
    let mut frame = Frame::new(80, 1);
    app.draw_status(&mut frame, 0);
    ctl.close();
    let row: String = (0..frame.cols).map(|x| frame.get(x, 0).unwrap().text.as_str()).collect();
    assert!(row.starts_with(" main  1:build  2:test "), "{row:?}");
    row
}
