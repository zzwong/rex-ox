use super::{
    test_peer::Peer,
    tests::{answer_program_status, no_request},
    *,
};
use tokio::net::TcpListener;

type KeyFixture = (App, Peer, TcpListener, mpsc::UnboundedReceiver<control::Event>, mpsc::UnboundedReceiver<AppMsg>);

async fn connect(kitty: bool) -> KeyFixture {
    let (listener, endpoint) = Peer::listen().await;
    let (connected, peer) = tokio::join!(Control::connect(&endpoint), Peer::accept(&listener, 27, false));
    let (ctl, events) = connected.unwrap();
    let view = json!({
        "session_id":"s", "revision":1, "active_window_id":"w",
        "windows":[{"window_id":"w", "focused_block_id":"a", "layers":[{"blocks":[
            {"block_id":"a", "flavor":"com.superlogical.terminal.shell", "owner":"fixture"},
            {"block_id":"b", "flavor":"com.superlogical.terminal.shell", "owner":"fixture"}
        ]}]}]
    });
    let (msg_tx, msgs) = mpsc::unbounded_channel();
    let mut app = App::new(endpoint, ctl, "s".into(), (1, view), (80, 24), stream::bounded_channel().0, msg_tx);
    app.host_key_events = kitty;
    app.render_to(&mut Vec::new()).unwrap();
    (app, peer, listener, events, msgs)
}

pub(super) fn type_bytes(app: &mut App, bytes: &[u8]) {
    let mut parsed = Vec::new();
    input::Parser::default().push(bytes, app.display.target(), &mut parsed);
    for key in parsed {
        assert!(app.on_input(key).is_none());
    }
}

#[tokio::test]
async fn a_closed_stream_ends_a_kitty_hold_before_undo_close() {
    let (mut app, mut peer, _, _, _) = connect(true).await;
    app.terminals.ensure_terminal("a", true, |_| watch::channel(()).0);

    type_bytes(&mut app, b"\x1b[97u");
    let press = expect_key(&mut peer, Some("a"), "key_a", "press", "", "a").await;
    peer.answer(&press, json!({})).await;
    app.on_data(QueuedData {
        generation: 1,
        message: DataMsg::Closed { block: "a".into(), why: rex_core::data::BLOCK_CLOSED.into() },
    });
    let read = tokio::time::timeout(Duration::from_secs(3), peer.next()).await.unwrap();
    assert_eq!(read["method"], "session.view");
    peer.answer(&read, app.attachment.raw_view().clone()).await;
    type_bytes(&mut app, b"\x1b[97;1:2u\x1b[97;1:3u");
    no_request(&mut peer).await;
}

async fn expect_key(peer: &mut Peer, block: Option<&str>, name: &str, action: &str, mods: &str, text: &str) -> Value {
    let req = tokio::time::timeout(Duration::from_secs(3), peer.next()).await.unwrap();
    assert_eq!(req["method"], "client.key");
    let key = &req["payload"]["key"];
    assert_eq!(req["payload"]["block_id"].as_str(), block);
    assert_eq!(key["key"], name);
    assert_eq!(key["action"], action);
    assert_eq!(key["mods"], mods);
    assert_eq!(key["text"], text);
    req
}

#[tokio::test]
async fn legacy_function_keys_keep_their_modifiers_through_client_key() {
    let (mut app, mut peer, _, _, _) = connect(false).await;
    for (prefix, mods) in [("\x1bO", ""), ("\x1b[1;5", "ctrl"), ("\x1b[1;2", "shift")] {
        for (letter, name) in [('Q', "f2"), ('R', "f3"), ('S', "f4")] {
            type_bytes(&mut app, format!("{prefix}{letter}").as_bytes());
            let req = expect_key(&mut peer, None, name, "press", mods, "").await;
            peer.answer(&req, json!({})).await;
        }
    }
    no_request(&mut peer).await;
}

#[tokio::test]
async fn kitty_repeats_and_release_keep_the_press_pane_and_identity() {
    let (mut app, mut peer, _, _, _) = connect(true).await;
    type_bytes(&mut app, b"\x1b[49:33;2;33u");
    let press = expect_key(&mut peer, Some("a"), "digit_1", "press", "shift", "!").await;
    let mut incoming = app.attachment.raw_view().clone();
    incoming["windows"][0]["focused_block_id"] = json!("b");
    app.on_view(1, incoming);
    answer_program_status(&mut peer, "s", &["a", "b"]).await;
    type_bytes(&mut app, b"\x1b[49;1:2;49u\x1b[49;1:3u");
    let repeat = expect_key(&mut peer, Some("a"), "digit_1", "repeat", "", "1").await;
    no_request(&mut peer).await;
    peer.answer(&repeat, json!({})).await;
    peer.answer(&press, json!({})).await;
    let release = expect_key(&mut peer, Some("a"), "digit_1", "release", "", "").await;
    assert_eq!(release["payload"]["key"]["unshifted_codepoint"], u32::from('1'));
    assert_eq!(release["payload"]["key"]["consumed_mods"], "");
    peer.answer(&release, json!({})).await;

    type_bytes(&mut app, b"\x1b[15~\x1b[15;1:3~");
    let press = expect_key(&mut peer, Some("b"), "f5", "press", "", "").await;
    peer.answer(&press, json!({"handled": true})).await;
    no_request(&mut peer).await;
}

#[tokio::test]
async fn consumed_kitty_keys_stay_local_and_legacy_keys_keep_their_route() {
    let (mut app, mut peer, _, _, _) = connect(true).await;
    type_bytes(&mut app, b"\x1b[93;5u\x1b[93;5:2u\x1b[93;1:3u\x1b[63u\x1b[63;1:3u");
    assert!(matches!(app.overlay, Some(Overlay::Commands { .. })));
    assert!(app.prefix.is_none());
    let version = tokio::time::timeout(Duration::from_secs(3), peer.next()).await.unwrap();
    assert_eq!(version["method"], "server.version");
    peer.answer(&version, json!({"rex_version": "1.0.1"})).await;
    app.overlay = Some(Overlay::Prompt { kind: PromptKind::rename(&app, 1, None), text: String::new() });
    type_bytes(&mut app, b"\x1b[120u\x1b[120;1:2u\x1b[120;1:3u");
    assert!(matches!(&app.overlay, Some(Overlay::Prompt { text, .. }) if text == "xx"));
    type_bytes(&mut app, b"\x1b[27u\x1b[27;1:2u\x1b[27;1:3u");
    assert!(app.overlay.is_none());
    no_request(&mut peer).await;

    app.host_key_events = false;
    type_bytes(&mut app, b"z\x1b[122;1:3u");
    let req = expect_key(&mut peer, None, "key_z", "press", "", "z").await;
    peer.answer(&req, json!({})).await;
    no_request(&mut peer).await;
}

#[tokio::test]
async fn name_prompt_inserts_composed_text_before_submitting() {
    let (mut app, mut peer, _, _, _) = connect(true).await;
    type_bytes(&mut app, b"\x1d,");
    type_bytes(&mut app, b"A\x1b[0;;101:769uZ");
    let Some(Overlay::Prompt { kind: PromptKind::Rename { window: Some(_), .. }, text }) = &app.overlay else {
        panic!("expected window name prompt");
    };
    assert_eq!(text, "Ae\u{301}Z");
    no_request(&mut peer).await;

    type_bytes(&mut app, b"\r");
    let req = tokio::time::timeout(Duration::from_secs(3), peer.next()).await.unwrap();
    assert_eq!(req["method"], "session.set_window_label");
    assert_eq!(req["payload"], json!({"session_id": "s", "window_id": "w", "label": "Ae\u{301}Z"}));
    peer.answer(&req, json!({})).await;
    no_request(&mut peer).await;
}

#[tokio::test]
async fn session_name_prompts_filter_controls_and_keep_edits_local() {
    let (mut app, mut peer, _, _, _) = connect(true).await;
    for kind in
        [PromptKind::rename(&app, 1, None), PromptKind::NewSession { picker: app.picker_request, connection: 1 }]
    {
        app.overlay = Some(Overlay::Prompt { kind, text: "old".into() });
        app.render_to(&mut Vec::new()).unwrap();
        type_bytes(&mut app, b"\x1b[117;5;120:121u"); // Ctrl+U, not the associated text.
        type_bytes(&mut app, b"\x1b[120;;0:101:769:10:127:133u\x1b[0u");
        type_bytes(&mut app, b"\x1b[97;;65u\x1b[200~p\nq\x1b[201~");
        assert!(matches!(&app.overlay, Some(Overlay::Prompt { text, .. }) if text == "e\u{301}Apq"));
        type_bytes(&mut app, b"\x1b[27u");
        assert!(app.overlay.is_none());
        no_request(&mut peer).await;
    }
}

#[tokio::test]
async fn held_shift_page_keys_repeat_locally_in_scrollback() {
    use ghostty_vt::terminal::{Options, Terminal};

    let (mut app, mut peer, _, _, _) = connect(true).await;
    let terminal = Terminal::new(Options { cols: 10, rows: 3, max_scrollback: 1024 }).unwrap();
    let stream = install_fixture_stream(&mut app, "a");
    open_snapshot(&mut app, stream, "a", &terminal);
    data_chunk(&mut app, stream, "a", b"0\r\n1\r\n2\r\n3\r\n4\r\n5");
    let scrolled = |app: &App| app.terminals.pane("a").unwrap().scrolled();

    type_bytes(&mut app, b"\x1b[5;2~");
    assert_eq!(scrolled(&app), Some((1, 3)));
    type_bytes(&mut app, b"\x1b[5;2:2~\x1b[5;2:3~");
    assert_eq!(scrolled(&app), Some((2, 3)));
    type_bytes(&mut app, b"\x1b[6;2~\x1b[6;2:2~\x1b[6;2:3~");
    assert_eq!(scrolled(&app), None);
    no_request(&mut peer).await;
}

#[tokio::test]
async fn an_unanswered_kitty_press_does_not_cross_a_reconnect() {
    tokio::time::timeout(Duration::from_secs(6), async {
        let (mut app, mut first, listener, mut events, mut msgs) = connect(true).await;
        type_bytes(&mut app, b"\x1b[9u");
        expect_key(&mut first, Some("a"), "tab", "press", "", "\t").await;
        drop(first);
        let mut next = Peer::accept(&listener, 27, true).await;
        // The supervisor can reconnect before the app processes Lost and Back.
        type_bytes(&mut app, b"\x1b[9;1:2u\x1b[9;1:3u\x1b[9u");
        no_request(&mut next).await;
        let Some(control::Event::Lost(why)) = events.recv().await else { panic!("expected Lost") };
        app.on_lost(why);
        let Some(back @ control::Event::Back { connection: 2, resumed: true }) = events.recv().await else {
            panic!("expected resumed Back");
        };
        assert!(app.on_control(back).is_none());
        let read = next.next().await;
        assert_eq!(read["method"], "session.view");
        next.answer(&read, app.attachment.raw_view().clone()).await;
        while !app.attachment.accepted_on(2) {
            app.on_msg(msgs.recv().await.unwrap());
        }
        // Recovered-view activity reads are separate from terminal input.
        answer_program_status(&mut next, "s", &["a", "b"]).await;
        app.render_to(&mut Vec::new()).unwrap();
        type_bytes(&mut app, b"\x1b[9;1:2u\x1b[9;1:3u\x1b[9u\x1b[9;1:3u");
        let press = expect_key(&mut next, Some("a"), "tab", "press", "", "\t").await;
        next.answer(&press, json!({})).await;
        let release = expect_key(&mut next, Some("a"), "tab", "release", "", "").await;
        next.answer(&release, json!({})).await;
        no_request(&mut next).await;
    })
    .await
    .unwrap();
}
