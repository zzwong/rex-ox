use std::time::Duration;

use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind};
use ghostty_vt::{Terminal, terminal::Options};
use rex_core::{
    control,
    stream::{self, DataMsg, QueuedData},
};
use tokio::{net::TcpListener, sync::mpsc, time::timeout};

use super::*;
use crate::{
    app::{
        Inbox, data_chunk, install_fixture_stream, open_snapshot, snapshot_chunk, test_peer::Peer,
        tests::expect_focus_wire,
    },
    input::{Input, InputTarget, KeyInfo, Received},
    layout::place_window,
};

mod local;

fn terminal() -> Terminal {
    Terminal::new(Options { cols: 40, rows: 19, ..Options::default() }).unwrap()
}

fn pointer_modes(app: &mut App, stream: u64, block: &str) {
    data_chunk(app, stream, block, b"select this text\r\n\x1b[?1002h\x1b[?1006h\x1b[?2004h");
}

async fn fixture() -> (App, Inbox, Peer, TcpListener, mpsc::UnboundedReceiver<control::Event>) {
    fixture_at(27, false).await
}

async fn fixture_at(
    revision: u64,
    text_drop: bool,
) -> (App, Inbox, Peer, TcpListener, mpsc::UnboundedReceiver<control::Event>) {
    let (listener, endpoint) = Peer::listen().await;
    let (connected, peer) =
        tokio::join!(control::Control::connect(&endpoint), Peer::accept(&listener, revision, false));
    let (ctl, events) = connected.unwrap();
    let block = |id| {
        let mut block =
            json!({"block_id": id, "creator_name": "com.superlogical.terminal", "owner": {"client_id": "fixture"}});
        if revision >= 47 {
            block["ui"] = json!(["terminal"]);
        }
        if text_drop && id == "right" {
            block["drop"] = json!(["text/plain"]);
        }
        block
    };
    let view = json!({
        "session_id":"s", "revision":1, "active_window_id":"w",
        "windows":[{"window_id":"w", "focused_block_id":"left", "layers":[{
            "kind":"tiled", "blocks":[block("left"), block("right")], "layout":{"split":{
                "direction":"horizontal", "before":{"block_id":"left"}, "after":{"block_id":"right"}
            }}
        }]}]
    });
    let (data_tx, data) = stream::bounded_channel();
    let (msg_tx, messages) = mpsc::unbounded_channel();
    let mut app = App::new(endpoint, ctl, "s".into(), (1, view), (81, 20), data_tx, msg_tx);
    let inbox = Inbox { data, messages };
    app.placement = place_window(app.active_window().unwrap(), app.pane_area());
    app.display.frame_drawn(Some(1), 1);
    app.display.publish_target(InputTarget::Layout { connection: 1, epoch: app.display.epoch() }).unwrap();
    for block in ["left", "right"] {
        let stream = install_fixture_stream(&mut app, block);
        open_snapshot(&mut app, stream, block, &terminal());
        pointer_modes(&mut app, stream, block);
    }
    (app, inbox, peer, listener, events)
}

fn input(app: &mut App, event: Event) {
    app.on_input(Received {
        workspace: app.display.workspace(),
        target: app.display.target(),
        input: Input::Event(event),
    });
}

fn pointer(app: &mut App, kind: MouseEventKind, column: u16, modifiers: KeyModifiers) {
    input(app, Event::Mouse(MouseEvent { kind, column, row: 0, modifiers }));
}

fn mouse(app: &mut App, kind: MouseEventKind, column: u16) {
    pointer(app, kind, column, KeyModifiers::NONE);
}

fn open_picker(app: &mut App) {
    app.picker_request += 1;
    let picker = crate::app::SessionPicker::new(app.picker_request, app.attachment.generation());
    app.show_overlay(crate::app::Overlay::Sessions(Box::new(picker)));
}

fn escape(app: &mut App) {
    app.on_input(Received {
        workspace: app.display.workspace(),
        target: InputTarget::default(),
        input: Input::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE), KeyInfo::default()),
    });
}

async fn write(peer: &mut Peer, block: &str, bytes: &str) -> Value {
    loop {
        let call = timeout(Duration::from_secs(2), peer.next()).await.unwrap();
        if call["payload"]["method"] == "program_status" {
            peer.answer(&call, json!({})).await;
            continue;
        }
        assert_eq!(call["method"], "block.method");
        assert_eq!(call["payload"]["block_id"], block);
        assert_eq!(call["payload"]["method"], "write");
        assert_eq!(call["payload"]["args"]["data"], bytes);
        return call;
    }
}

async fn expect_write(peer: &mut Peer, block: &str, bytes: &str) {
    let call = write(peer, block, bytes).await;
    peer.answer(&call, json!({})).await;
}

async fn no_input(peer: &mut Peer) {
    while let Ok(call) = timeout(Duration::from_millis(75), peer.next()).await {
        assert_eq!(call["payload"]["method"], "program_status", "unexpected request: {call}");
        peer.answer(&call, json!({})).await;
    }
}

async fn deliver(app: &mut App, inbox: &mut Inbox, events: &mut mpsc::UnboundedReceiver<control::Event>) {
    loop {
        let msg = timeout(Duration::from_secs(2), inbox.messages.recv()).await.unwrap().unwrap();
        let done = matches!(
            msg,
            AppMsg::PointerFocus(_) | AppMsg::PointerPasteFinished(_) | AppMsg::MouseMode(_) | AppMsg::View { .. }
        );
        assert!(app.deliver_msg(msg, events).is_none());
        if done {
            return;
        }
    }
}

fn paste_choice(app: &mut App, code: KeyCode) {
    app.on_input(Received {
        workspace: app.display.workspace(),
        target: app.display.target(),
        input: Input::Key(KeyEvent::new(code, KeyModifiers::NONE), KeyInfo::default()),
    });
}

#[tokio::test]
async fn delayed_paste_uses_the_panes_mode_and_sends_only_the_approved_text() {
    for choice in [None, Some(KeyCode::Esc), Some(KeyCode::Char('p'))] {
        let (mut app, _inbox, mut peer, _, _) = fixture().await;
        if choice.is_some() {
            data_chunk(&mut app, 1, "left", b"\x1b[?2004l");
        }
        let mut input = crate::input::StartupInput::default();
        let at = std::time::Instant::now();
        input.push(b"\x1b[20", at, |_| false);
        input.push(b"0~Alpha\rBeta\x1b[201", at + Duration::from_millis(75), |_| false);
        input.push(b"~", at + Duration::from_millis(150), |_| false);
        let (_, events) = input.into_reader(app.display.workspace(), app.display.target());
        for event in events {
            app.on_input(event);
        }
        if let Some(choice) = choice {
            app.render_to(&mut Vec::new()).unwrap();
            answer_first_frame(&mut peer).await;
            assert!(matches!(app.display.target(), InputTarget::ConfirmPaste(_)));
            no_input(&mut peer).await;
            paste_choice(&mut app, choice);
            if choice != KeyCode::Esc {
                expect_write(&mut peer, "left", "Alpha\rBeta").await;
            }
        } else {
            expect_write(&mut peer, "left", "\x1b[200~Alpha\rBeta\x1b[201~").await;
        }
        assert!(app.overlay.is_none());
        no_input(&mut peer).await;
    }
}

#[tokio::test]
async fn paste_guard_approval_requires_the_painted_question() {
    let (mut app, _inbox, mut peer, _, _) = fixture().await;
    let text = "Lab Alpha\nLab Beta\nLab Gamma";
    input(&mut app, Event::Paste(text.into()));
    expect_write(&mut peer, "left", &format!("\x1b[200~{text}\x1b[201~")).await;
    data_chunk(&mut app, 1, "left", b"\x1b[?2004l");
    input(&mut app, Event::Paste(text.into()));
    paste_choice(&mut app, KeyCode::Char('p'));
    let mut screen = Vec::new();
    app.render_to(&mut screen).unwrap();
    answer_first_frame(&mut peer).await;
    let screen = String::from_utf8(screen).unwrap();
    assert!(screen.contains("Paste 3 lines?"));
    assert!(screen.contains("p Paste · Esc Cancel"));
    no_input(&mut peer).await;
    paste_choice(&mut app, KeyCode::Char('p'));
    expect_write(&mut peer, "left", "Lab Alpha\rLab Beta\rLab Gamma").await;
    no_input(&mut peer).await;
}

#[tokio::test]
async fn paste_guard_approval_uses_the_original_panes_current_mode() {
    let (mut app, _inbox, mut peer, _, _) = fixture().await;
    data_chunk(&mut app, 1, "left", b"\x1b[?2004l");
    data_chunk(&mut app, 2, "right", b"\x1b[?2004l");
    input(&mut app, Event::Paste("Alpha\nBeta".into()));
    app.render_to(&mut Vec::new()).unwrap();
    answer_first_frame(&mut peer).await;
    let mut view = app.attachment.raw_view().clone();
    view["revision"] = json!(2);
    view["windows"][0]["focused_block_id"] = json!("right");
    app.on_view(1, view);
    data_chunk(&mut app, 1, "left", b"\x1b[?2004h");
    no_input(&mut peer).await;
    paste_choice(&mut app, KeyCode::Char('p'));
    expect_write(&mut peer, "left", "\x1b[200~Alpha\nBeta\x1b[201~").await;
    no_input(&mut peer).await;
}

#[tokio::test]
async fn paste_guard_rechecks_mode_when_focus_finishes_after_approval() {
    let (mut app, mut inbox, mut peer, _, mut events) = fixture().await;
    data_chunk(&mut app, 2, "right", b"\x1b[?2004l");
    app.focus_pointer_pane("right");
    let focus = expect_focus_wire(
        &mut peer,
        "session.focus_block",
        r#"{"session_id":"s","block_id":"right"}"#,
        r#"{"block_id":"right","session_id":"s"}"#,
    )
    .await;
    input(&mut app, Event::Paste("Alpha\nBeta".into()));
    app.render_to(&mut Vec::new()).unwrap();
    answer_first_frame(&mut peer).await;
    paste_choice(&mut app, KeyCode::Char('p'));
    no_input(&mut peer).await;
    data_chunk(&mut app, 2, "right", b"\x1b[?2004h");
    peer.answer(&focus, json!({})).await;
    let call = peer.next().await;
    assert_eq!(call["method"], "session.view");
    let mut view = app.attachment.raw_view().clone();
    view["revision"] = json!(2);
    view["windows"][0]["focused_block_id"] = json!("right");
    peer.answer(&call, view).await;
    deliver(&mut app, &mut inbox, &mut events).await;
    expect_write(&mut peer, "right", "\x1b[200~Alpha\nBeta\x1b[201~").await;
}

#[tokio::test]
async fn pointer_window_focus_wire_names_only_the_window() {
    for window in ["w", "missing"] {
        let (mut app, _, mut peer, ..) = fixture().await;
        app.focus_pointer_window(window.into());
        let payload = format!(r#"{{"session_id":"s","window_id":"{window}"}}"#);
        expect_focus_wire(&mut peer, "session.focus_window", &payload, &payload).await;
    }
}

#[tokio::test]
async fn paste_guard_discards_queued_input_if_the_stream_ended_before_the_paste() {
    let (mut app, _inbox, mut peer, _, _) = fixture().await;
    data_chunk(&mut app, 1, "left", b"\x1b[?2004l");
    app.on_data(QueuedData {
        generation: 1,
        message: DataMsg::Closed { block: "left".into(), why: "stream ended".into() },
    });
    let pane = app.terminals.pane("left").unwrap();
    assert!(pane.ready());
    assert_eq!(pane.error.as_deref(), Some("stream ended"));
    input(&mut app, Event::Paste("Alpha\nBeta".into()));
    app.render_to(&mut Vec::new()).unwrap();
    answer_first_frame(&mut peer).await;
    assert!(matches!(app.display.target(), InputTarget::ConfirmPaste(_)));
    app.input.write("s", "left", b"later");
    no_input(&mut peer).await;
    paste_choice(&mut app, KeyCode::Char('p'));
    assert!(app.overlay.is_none());
    no_input(&mut peer).await;
    app.input.write("s", "left", b"fresh");
    expect_write(&mut peer, "left", "fresh").await;
}

#[tokio::test]
async fn paste_guard_discards_queued_input_if_the_stream_ended_while_waiting_for_focus() {
    let (mut app, _inbox, mut peer, _, _) = fixture().await;
    data_chunk(&mut app, 2, "right", b"\x1b[?2004l");
    app.focus_pointer_pane("right");
    assert_eq!(peer.next().await["method"], "session.focus_block");
    input(&mut app, Event::Paste("Alpha\nBeta".into()));
    app.render_to(&mut Vec::new()).unwrap();
    answer_first_frame(&mut peer).await;
    paste_choice(&mut app, KeyCode::Char('p'));
    // Exercise the final mode check independently of on_data's pointer cleanup.
    let closed = DataMsg::Closed { block: "right".into(), why: "stream ended".into() };
    app.terminals.apply_data(QueuedData { generation: 2, message: closed }, |_| {}).unwrap();
    app.input.write("s", "right", b"later");
    no_input(&mut peer).await;
    app.pointer_focus_replied(FocusReply { id: app.pointer.focus_id, connection: 1, result: Ok(None) });
    no_input(&mut peer).await;
    app.input.write("s", "right", b"fresh");
    expect_write(&mut peer, "right", "fresh").await;
}

#[tokio::test]
async fn paste_guard_narrow_choices_are_usable() {
    let (mut app, _inbox, mut peer, _, _) = fixture().await;
    app.on_resize(22, 18);
    data_chunk(&mut app, 1, "left", b"\x1b[?2004l");
    input(&mut app, Event::Paste("Alpha\nBeta".into()));
    let mut screen = Vec::new();
    app.render_to(&mut screen).unwrap();
    answer_first_frame(&mut peer).await;
    let screen = String::from_utf8(screen).unwrap();
    assert!(screen.contains("Paste 2 lines?"));
    assert!(screen.contains("p Paste") && screen.contains("Esc Cancel"));
    paste_choice(&mut app, KeyCode::Char('p'));
    assert!(app.overlay.is_none());
    expect_write(&mut peer, "left", "Alpha\rBeta").await;
}

#[tokio::test]
async fn paste_guard_resize_requires_the_full_question_to_be_painted() {
    let (mut app, _inbox, mut peer, _, _) = fixture().await;
    app.on_resize(81, 4);
    data_chunk(&mut app, 1, "left", b"\x1b[?2004l");
    input(&mut app, Event::Paste("Alpha\nBeta".into()));
    let mut screen = Vec::new();
    app.render_to(&mut screen).unwrap();
    answer_first_frame(&mut peer).await;
    let screen = String::from_utf8(screen).unwrap();
    assert!(screen.contains("Enlarge terminal · Esc Cancel"));
    assert!(!screen.contains("p Paste"));
    app.on_resize(81, 20);
    paste_choice(&mut app, KeyCode::Char('p'));
    no_input(&mut peer).await;
    app.render_to(&mut Vec::new()).unwrap();
    for _ in 0..2 {
        let resize = timeout(Duration::from_secs(2), peer.next()).await.unwrap();
        assert_eq!(resize["payload"]["method"], "resize");
        peer.answer(&resize, json!({})).await;
    }
    assert!(matches!(app.display.target(), InputTarget::ConfirmPaste(_)));
    paste_choice(&mut app, KeyCode::Char('p'));
    expect_write(&mut peer, "left", "Alpha\rBeta").await;
}

#[tokio::test]
async fn paste_guard_cancel_discards_control_characters_and_releases_input() {
    let (mut app, _inbox, mut peer, _, _) = fixture().await;
    data_chunk(&mut app, 1, "left", b"\x1b[?2004l");
    input(&mut app, Event::Paste("Lab Alpha\x1b".into()));
    let mut screen = Vec::new();
    app.render_to(&mut screen).unwrap();
    answer_first_frame(&mut peer).await;
    assert!(String::from_utf8(screen).unwrap().contains("control characters"));
    paste_choice(&mut app, KeyCode::Esc);
    app.render_to(&mut Vec::new()).unwrap();
    input(&mut app, Event::Paste("plain".into()));
    expect_write(&mut peer, "left", "plain").await;
    no_input(&mut peer).await;
}

#[tokio::test]
async fn paste_guard_disabled_sends_without_asking() {
    let (mut app, _inbox, mut peer, _, _) = fixture().await;
    app.bindings = crate::commands::Bindings::parse_fixture(br#"{"confirm_multiline_paste":false}"#).unwrap();
    data_chunk(&mut app, 1, "left", b"\x1b[?2004l");
    let text = "Lab Alpha\nLab Beta\x1b";
    input(&mut app, Event::Paste(text.into()));
    assert!(app.overlay.is_none());
    expect_write(&mut peer, "left", "Lab Alpha\rLab Beta\x1b").await;
}

#[tokio::test]
async fn an_unconfirmed_multiline_paste_cannot_follow_a_mode_change_during_focus() {
    for (revision, text_drop, size) in [(31, false, 100), (69, true, 1 << 20)] {
        let (mut app, mut inbox, mut peer, _, mut events) = fixture_at(revision, text_drop).await;
        app.focus_pointer_pane("right");
        let focus = peer.next().await;
        input(&mut app, Event::Paste("x".repeat(size) + "\n"));
        app.send_key(&KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), &KeyInfo::default(), Some(1));
        no_input(&mut peer).await;
        data_chunk(&mut app, 2, "right", b"\x1b[?2004l");
        peer.answer(&focus, json!({})).await;
        let view = peer.next().await;
        assert_eq!(view["method"], "session.view");
        peer.answer(&view, app.attachment.raw_view().clone()).await;
        while app.pending_pointer_focus().is_some() {
            deliver(&mut app, &mut inbox, &mut events).await;
        }
        no_input(&mut peer).await;
        assert!(app.status.as_deref().is_some_and(|status| status.contains("Paste cancelled")));
        app.input.write("s", "right", b"fresh");
        expect_write(&mut peer, "right", "fresh").await;
    }
}

#[tokio::test]
async fn losing_the_connection_with_the_session_picker_open_keeps_paste_uncertainty() {
    let (mut app, _inbox, _peer, _, _events) = fixture().await;
    open_picker(&mut app);
    app.on_msg(AppMsg::Status(rex_core::input::PASTE_UNCONFIRMED.into()));
    app.on_lost("disconnected".into());
    assert!(app.overlay.is_none());
    assert_eq!(app.priority_notice(), Some(rex_core::input::PASTE_UNCONFIRMED));
}

#[tokio::test]
async fn resetting_the_session_retires_a_drop_before_the_server_replies() {
    let (mut app, _inbox, mut peer, _, _events) = fixture_at(69, true).await;
    let mut view = app.attachment.raw_view().clone();
    view["revision"] = json!(2);
    view["windows"][0]["layers"][0]["blocks"][0]["drop"] = json!(["text/plain"]);
    app.on_view(1, view);
    no_input(&mut peer).await;
    app.paste("x".repeat(1 << 20), Some(1));
    let drop = timeout(Duration::from_secs(2), peer.next()).await.unwrap();
    assert_eq!(drop["method"], "com.superlogical.terminal.drop");
    app.reset_panes();
    assert!(!app.input.has_pending_input());
    peer.answer(&drop, json!({"send":[{"item":0,"ref":"retired"}]})).await;
    no_input(&mut peer).await;
}

#[tokio::test]
async fn an_ordinary_enter_behind_a_paste_is_addressed_even_without_a_focus_event() {
    let (mut app, _inbox, mut peer, _, _events) = fixture_at(69, true).await;
    input(&mut app, Event::Paste("sample".into()));
    let paste = write(&mut peer, "left", "\x1b[200~sample\x1b[201~").await;
    app.send_key(&KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), &KeyInfo::default(), Some(1));
    no_input(&mut peer).await;
    peer.answer(&paste, json!({})).await;
    let key = timeout(Duration::from_secs(2), peer.next()).await.unwrap();
    assert_eq!(key["method"], "client.key");
    assert_eq!(key["payload"]["block_id"], "left");
}

#[tokio::test]
async fn only_a_qualified_paste_target_takes_more_than_one_mib() {
    for (revision, advertised) in [(31, false), (68, true), (69, false), (69, true)] {
        let (mut app, mut inbox, mut peer, _listener, mut events) = fixture_at(revision, advertised).await;
        input(&mut app, Event::Paste("x".repeat((1 << 20) + 1)));
        assert!(app.paste_refused_until.take().unwrap().1.contains("1 MiB"));
        no_input(&mut peer).await;
        app.focus_pointer_pane("right");
        let focus = timeout(Duration::from_secs(2), peer.next()).await.unwrap();
        assert_eq!(focus["method"], "session.focus_block");
        input(&mut app, Event::Paste("é".repeat(1 << 20)));
        let allowed = revision >= 69 && advertised;
        assert_eq!(app.paste_refused_until.is_none(), allowed);
        no_input(&mut peer).await;
        if allowed {
            peer.answer(&focus, json!({})).await;
            let call = timeout(Duration::from_secs(2), peer.next()).await.unwrap();
            assert_eq!(call["method"], "session.view");
            let mut view = app.attachment.raw_view().clone();
            view["revision"] = json!(2);
            view["windows"][0]["focused_block_id"] = json!("right");
            peer.answer(&call, view).await;
            while app.pending_pointer_focus().is_some() {
                deliver(&mut app, &mut inbox, &mut events).await;
            }
            let drop = timeout(Duration::from_secs(2), peer.next()).await.unwrap();
            assert_eq!(drop["method"], "com.superlogical.terminal.drop");
            assert_eq!(drop["payload"]["block_id"], "right");
            assert_eq!(drop["payload"]["args"]["items"][0]["size"], 2 << 20);
        }
    }
}

#[tokio::test]
async fn a_paste_reserves_the_clicked_pane_while_focus_is_unanswered() {
    use MouseButton::Left;
    use MouseEventKind::{Down, Up};
    let (mut app, mut inbox, mut peer, _, mut events) = fixture().await;
    mouse(&mut app, Down(Left), 43);
    let focus = peer.next().await;
    assert_eq!(focus["method"], "session.focus_block");
    assert_eq!(focus["payload"]["block_id"], "right");
    expect_write(&mut peer, "right", "\x1b[<0;3;1M").await;
    mouse(&mut app, Up(Left), 43);
    expect_write(&mut peer, "right", "\x1b[<0;3;1m").await;

    input(&mut app, Event::Paste("sample".into()));
    mouse(&mut app, Down(Left), 44);
    mouse(&mut app, Up(Left), 44);
    no_input(&mut peer).await;
    peer.answer(&focus, json!({})).await;
    let call = peer.next().await;
    assert_eq!(call["method"], "session.view");
    let mut view = app.attachment.raw_view().clone();
    view["revision"] = json!(2);
    view["windows"][0]["focused_block_id"] = json!("right");
    peer.answer(&call, view).await;
    deliver(&mut app, &mut inbox, &mut events).await;
    for bytes in ["\x1b[200~sample\x1b[201~", "\x1b[<0;4;1M", "\x1b[<0;4;1m"] {
        expect_write(&mut peer, "right", bytes).await;
    }
    no_input(&mut peer).await;
}

async fn answer_first_frame(peer: &mut Peer) {
    for block in ["left", "right"] {
        let take = timeout(Duration::from_secs(2), peer.next()).await.unwrap();
        assert_eq!(take["method"], "session.own_block");
        assert_eq!(take["payload"], json!({"session_id":"s", "block_ids":[block], "mode":"take"}));
        peer.answer(&take, json!({})).await;
        let resize = timeout(Duration::from_secs(2), peer.next()).await.unwrap();
        assert_eq!(resize["method"], "block.method");
        assert_eq!(resize["payload"]["method"], "resize");
        assert_eq!(resize["payload"]["block_id"], block);
        peer.answer(&resize, json!({})).await;
    }
}

#[tokio::test]
async fn a_kitty_key_pair_uses_the_clicked_pane_and_waits_for_its_paste() {
    use MouseButton::Left;
    use MouseEventKind::{Down, Up};
    let (mut app, mut inbox, mut peer, _, mut events) = fixture().await;
    app.host_key_events = true;
    app.render_to(&mut Vec::new()).unwrap();
    answer_first_frame(&mut peer).await;
    mouse(&mut app, Down(Left), 43);
    let focus = peer.next().await;
    expect_write(&mut peer, "right", "\x1b[<0;3;1M").await;
    mouse(&mut app, Up(Left), 43);
    expect_write(&mut peer, "right", "\x1b[<0;3;1m").await;
    input(&mut app, Event::Paste("sample".into()));
    for kind in [KeyEventKind::Press, KeyEventKind::Repeat, KeyEventKind::Release] {
        app.on_input(Received {
            workspace: app.display.workspace(),
            target: InputTarget::Pane(Some(1)),
            input: Input::Key(
                KeyEvent::new_with_kind(KeyCode::Char('a'), KeyModifiers::NONE, kind),
                KeyInfo { kitty_code: Some(u32::from('a')), ..KeyInfo::default() },
            ),
        });
    }
    no_input(&mut peer).await;
    peer.answer(&focus, json!({})).await;
    let call = peer.next().await;
    assert_eq!(call["method"], "session.view");
    peer.answer(&call, app.attachment.raw_view().clone()).await;
    deliver(&mut app, &mut inbox, &mut events).await;
    expect_write(&mut peer, "right", "\x1b[200~sample\x1b[201~").await;
    for action in ["press", "repeat", "release"] {
        let key = loop {
            let call = timeout(Duration::from_secs(2), peer.next()).await.unwrap();
            if call["payload"]["method"] != "program_status" {
                break call;
            }
            peer.answer(&call, json!({})).await;
        };
        assert_eq!(key["method"], "client.key");
        assert_eq!(key["payload"]["block_id"], "right");
        assert_eq!(key["payload"]["key"]["action"], action);
        peer.answer(&key, json!({})).await;
    }
    no_input(&mut peer).await;
}

#[tokio::test]
async fn a_click_in_another_pane_waits_for_the_paste_to_finish() {
    use MouseButton::Left;
    use MouseEventKind::{Down, Up};
    let (mut app, mut inbox, mut peer, _, mut events) = fixture().await;
    mouse(&mut app, Down(Left), 43);
    let focus = peer.next().await;
    expect_write(&mut peer, "right", "\x1b[<0;3;1M").await;
    mouse(&mut app, Up(Left), 43);
    expect_write(&mut peer, "right", "\x1b[<0;3;1m").await;

    input(&mut app, Event::Paste("sample".into()));
    mouse(&mut app, Down(Left), 2);
    mouse(&mut app, Up(Left), 2);
    let next_focus = peer.next().await;
    assert_eq!(next_focus["payload"]["block_id"], "left");
    no_input(&mut peer).await;
    peer.answer(&focus, json!({})).await;
    let call = peer.next().await;
    assert_eq!(call["method"], "session.view");
    peer.answer(&call, app.attachment.raw_view().clone()).await;
    deliver(&mut app, &mut inbox, &mut events).await;
    let paste = write(&mut peer, "right", "\x1b[200~sample\x1b[201~").await;
    no_input(&mut peer).await;
    peer.answer(&paste, json!({})).await;
    deliver(&mut app, &mut inbox, &mut events).await;
    expect_write(&mut peer, "left", "\x1b[<0;3;1M").await;
    expect_write(&mut peer, "left", "\x1b[<0;3;1m").await;
    no_input(&mut peer).await;
}

#[tokio::test]
async fn replacing_a_stream_cancels_a_paste_and_the_click_waiting_behind_it() {
    use MouseButton::Left;
    use MouseEventKind::{Down, Up};
    let (mut app, mut inbox, mut peer, _, mut events) = fixture().await;
    mouse(&mut app, Down(Left), 43);
    let focus = peer.next().await;
    expect_write(&mut peer, "right", "\x1b[<0;3;1M").await;
    mouse(&mut app, Up(Left), 43);
    expect_write(&mut peer, "right", "\x1b[<0;3;1m").await;
    input(&mut app, Event::Paste("sample".into()));
    mouse(&mut app, Down(Left), 44);
    mouse(&mut app, Up(Left), 44);
    app.on_data(QueuedData { generation: 2, message: DataMsg::Open { block: "right".into(), nonce: 2 } });
    snapshot_chunk(&mut app, 2, "right", &terminal());
    pointer_modes(&mut app, 2, "right");
    deliver(&mut app, &mut inbox, &mut events).await;
    peer.answer(&focus, json!({})).await;
    let view = peer.next().await;
    assert_eq!(view["method"], "session.view");
    peer.answer(&view, app.attachment.raw_view().clone()).await;
    deliver(&mut app, &mut inbox, &mut events).await;
    no_input(&mut peer).await;
}

#[tokio::test]
async fn a_new_snapshot_on_the_same_stream_leaves_copy_mode_and_cancels_the_old_press() {
    use MouseButton::Left;
    use MouseEventKind::{Down, Up};
    let (mut app, _, mut peer, _, _) = fixture().await;
    mouse(&mut app, Down(Left), 2);
    expect_write(&mut peer, "left", "\x1b[<0;3;1M").await;
    assert!(app.pointer.capture.is_some());
    app.enter_copy_mode();
    assert!(app.copy_mode.is_some());

    app.on_data(QueuedData { generation: 1, message: DataMsg::Open { block: "left".into(), nonce: 2 } });
    assert!(app.copy_mode.is_none());
    assert!(app.pointer.capture.is_none());
    assert!(!app.terminals.pane("left").unwrap().ready());
    let mut term = Terminal::new(Options { cols: 40, rows: 19, ..Options::default() }).unwrap();
    term.vt_write(b"fresh screen\r\n\x1b[?1002h\x1b[?1006h");
    snapshot_chunk(&mut app, 1, "left", &term);
    assert!(app.terminals.pane("left").unwrap().ready());
    assert!(app.mouse_mode("left").is_some());
    assert!(app.terminals.matches("left", 1));
    mouse(&mut app, Up(Left), 4);
    no_input(&mut peer).await;
}

#[tokio::test]
async fn overlapping_buttons_keep_the_original_pane_in_both_release_orders() {
    use MouseButton::{Left, Middle, Right};
    use MouseEventKind::{Down, Drag, Up};
    for (first, second, release, motion, final_release) in [(Left, Middle, 0, 33, 1), (Middle, Left, 1, 32, 0)] {
        let (mut app, _, mut peer, _, _) = fixture().await;
        mouse(&mut app, Down(Left), 2);
        expect_write(&mut peer, "left", "\x1b[<0;3;1M").await;
        mouse(&mut app, Down(Middle), 60);
        expect_write(&mut peer, "left", "\x1b[<1;40;1M").await;
        mouse(&mut app, Drag(Middle), 8);
        expect_write(&mut peer, "left", "\x1b[<33;9;1M").await;
        mouse(&mut app, Up(Right), 60);
        mouse(&mut app, Up(first), 60);
        expect_write(&mut peer, "left", &format!("\x1b[<{release};40;1m")).await;
        mouse(&mut app, Drag(second), 9);
        expect_write(&mut peer, "left", &format!("\x1b[<{motion};10;1M")).await;
        mouse(&mut app, Up(second), 9);
        expect_write(&mut peer, "left", &format!("\x1b[<{final_release};10;1m")).await;
        assert!(app.pointer.capture.is_none());
        no_input(&mut peer).await;
    }
}

#[tokio::test]
async fn a_live_press_can_be_released_after_a_tracking_mode_change() {
    use MouseButton::Left;
    use MouseEventKind::{Down, Up};
    let (mut app, _, mut peer, _, _) = fixture().await;
    let before = app.mouse_mode("left");
    assert!(before.is_some());
    mouse(&mut app, Down(Left), 2);
    expect_write(&mut peer, "left", "\x1b[<0;3;1M").await;

    data_chunk(&mut app, 1, "left", b"\x1b[?1003h");
    assert!(app.mouse_mode("left").is_some_and(|mode| Some(mode) != before));

    mouse(&mut app, Up(Left), 4);
    expect_write(&mut peer, "left", "\x1b[<0;5;1m").await;
    no_input(&mut peer).await;
}

#[derive(Clone, Copy)]
enum Recovery {
    Confirmed,
    Replaced,
    ModeChanged,
    FreshClient,
    Unanswered,
}

async fn reconnect(case: Recovery) {
    use MouseButton::{Left, Middle};
    use MouseEventKind::{Down, Up};
    let (mut app, mut inbox, mut first, listener, mut events) = fixture().await;
    mouse(&mut app, Down(Left), 2);
    let press = write(&mut first, "left", "\x1b[<0;3;1M").await;
    if !matches!(case, Recovery::Unanswered) {
        first.answer(&press, json!({})).await;
        // Receipt of a later write proves that the first press was confirmed.
        mouse(&mut app, Down(Middle), 3);
        let press = write(&mut first, "left", "\x1b[<1;4;1M").await;
        first.answer(&press, json!({})).await;
        // A read request orders its response after the middle press response.
        let sent = app.attachment.control().request_on_connection(1, "session.view", json!({"session_id":"s"}));
        let call = first.next().await;
        first.answer(&call, app.attachment.raw_view().clone()).await;
        sent.await.unwrap();
    }
    drop(first);
    let resumed = !matches!(case, Recovery::FreshClient);
    let mut next = timeout(Duration::from_secs(2), Peer::accept(&listener, 27, resumed)).await.unwrap();
    let lost = events.recv().await.unwrap();
    assert!(matches!(lost, control::Event::Lost(_)));
    app.on_control(lost);
    mouse(&mut app, Up(Left), 2);
    mouse(&mut app, Up(Middle), 3);
    if matches!(case, Recovery::Replaced) {
        app.on_data(QueuedData { generation: 1, message: DataMsg::Open { block: "left".into(), nonce: 2 } });
        // Even an identically configured replacement cannot receive old releases.
        snapshot_chunk(&mut app, 1, "left", &terminal());
        pointer_modes(&mut app, 1, "left");
    }

    let back = events.recv().await.unwrap();
    assert!(matches!(back, control::Event::Back { connection: 2, resumed: actual } if actual == resumed));
    app.on_control(back);
    let view = next.next().await;
    if !resumed {
        assert_eq!(view["method"], "session.attach");
        assert!(app.pointer.releases.is_empty());
        no_input(&mut next).await;
        return;
    }
    assert_eq!(view["method"], "session.view");
    next.answer(&view, app.attachment.raw_view().clone()).await;
    deliver(&mut app, &mut inbox, &mut events).await;
    if matches!(case, Recovery::Replaced | Recovery::Unanswered) {
        assert!(app.pointer.releases.is_empty());
        no_input(&mut next).await;
        return;
    }

    let modes = next.next().await;
    assert_eq!(modes["method"], "block.method");
    assert_eq!(modes["payload"]["method"], "modes");
    assert_eq!(modes["payload"]["block_id"], "left");
    let sgr = !matches!(case, Recovery::ModeChanged);
    let flags = MouseMode::DEC_MODES
        .map(|mode| json!({"number":mode.value(), "set": mode.value() == 1002 || (sgr && mode.value() == 1006)}));
    next.answer(&modes, json!({"screen":"primary", "modes":flags})).await;
    deliver(&mut app, &mut inbox, &mut events).await;
    if matches!(case, Recovery::Confirmed) {
        expect_write(&mut next, "left", "\x1b[<0;3;1m").await;
        expect_write(&mut next, "left", "\x1b[<1;4;1m").await;
    }
    no_input(&mut next).await;
}

#[tokio::test]
async fn both_confirmed_releases_reach_the_original_pane_once_after_reconnect() {
    reconnect(Recovery::Confirmed).await;
}

#[tokio::test]
async fn a_replacement_stream_never_receives_a_release() {
    reconnect(Recovery::Replaced).await;
}

#[tokio::test]
async fn a_fresh_server_client_cannot_recover_the_old_clients_releases() {
    reconnect(Recovery::FreshClient).await;
}

#[tokio::test]
async fn a_different_mouse_mode_never_receives_a_recovered_release() {
    reconnect(Recovery::ModeChanged).await;
}

#[tokio::test]
async fn an_unanswered_press_is_never_replayed_or_released() {
    reconnect(Recovery::Unanswered).await;
}

#[tokio::test]
async fn a_shift_selection_and_border_resize_stay_local() {
    use MouseButton::{Left, Right};
    use MouseEventKind::{Down, Drag, Up};
    let (mut app, _, mut peer, _, _) = fixture().await;
    pointer(&mut app, Down(Left), 1, KeyModifiers::SHIFT);
    mouse(&mut app, Up(Right), 3);
    pointer(&mut app, Drag(Left), 7, KeyModifiers::SHIFT);
    assert!(app.terminals.pane("left").unwrap().selection_text().is_some());
    assert!(matches!(app.drag, Some(super::Drag::Select { .. })));
    no_input(&mut peer).await;
    app.drag = None;

    mouse(&mut app, Down(Left), 40);
    mouse(&mut app, Up(Right), 40);
    mouse(&mut app, Drag(Left), 44);
    let resize = peer.next().await;
    assert_eq!(resize["method"], "session.resize_pane");
    assert_eq!(
        resize["payload"],
        json!({
            "session_id":"s", "direction":"horizontal", "before_block_id":"left",
            "after_block_id":"right", "ratio":0.55
        })
    );
    peer.answer(&resize, json!({})).await;
    mouse(&mut app, Up(Left), 44);
    assert!(app.drag.is_none());
    no_input(&mut peer).await;
}

#[tokio::test]
async fn a_picker_ends_a_selection_drag_without_copying() {
    use MouseButton::Left;
    use MouseEventKind::{Down, Drag, Up};
    let (mut app, _, mut peer, _, _) = fixture().await;
    pointer(&mut app, Down(Left), 2, KeyModifiers::SHIFT);
    mouse(&mut app, Drag(Left), 6);
    assert!(matches!(app.drag, Some(super::Drag::Select { .. })));

    open_picker(&mut app);
    assert!(app.drag.is_none());
    mouse(&mut app, Up(Left), 60);
    assert!(app.status.is_none(), "a dropped release must not copy the old pane");
    escape(&mut app);
    assert!(app.overlay.is_none());
    no_input(&mut peer).await;

    mouse(&mut app, Down(Left), 43);
    let focus = timeout(Duration::from_secs(1), peer.next()).await.unwrap();
    assert_eq!(focus["method"], "session.focus_block");
    assert_eq!(focus["payload"]["block_id"], "right");
}

#[tokio::test]
async fn keyboard_activity_ends_a_divider_drag_before_mouse_up() {
    use MouseButton::Left;
    use MouseEventKind::{Down, Drag, Up};
    let (mut app, _, mut peer, _, _) = fixture().await;
    mouse(&mut app, Down(Left), 40);
    assert!(matches!(app.drag, Some(super::Drag::Border { .. })));
    mouse(&mut app, Drag(Left), 44);
    let resize = peer.next().await;
    assert_eq!(resize["method"], "session.resize_pane");
    peer.answer(&resize, json!({})).await;

    open_activity_with_keys(&mut app);
    assert!(app.drag.is_none());
    escape(&mut app);
    assert!(app.overlay.is_none());
    mouse(&mut app, Drag(Left), 46);
    mouse(&mut app, Up(Left), 46);
    no_input(&mut peer).await;

    mouse(&mut app, Down(Left), 60);
    let focus = timeout(Duration::from_secs(1), peer.next()).await.unwrap();
    assert_eq!(focus["method"], "session.focus_block");
    assert_eq!(focus["payload"]["block_id"], "right");
    expect_write(&mut peer, "right", "\x1b[<0;20;1M").await;
    mouse(&mut app, Up(Left), 60);
    expect_write(&mut peer, "right", "\x1b[<0;20;1m").await;
    no_input(&mut peer).await;
}

#[tokio::test]
async fn an_activity_release_reaches_the_pressed_program_once() {
    use MouseButton::Left;
    use MouseEventKind::{Down, Up};
    let (mut app, _, mut peer, _, _) = fixture().await;
    mouse(&mut app, Down(Left), 2);
    expect_write(&mut peer, "left", "\x1b[<0;3;1M").await;

    open_activity_with_keys(&mut app);
    no_input(&mut peer).await;
    mouse(&mut app, Up(Left), 60);
    expect_write(&mut peer, "left", "\x1b[<0;40;1m").await;
    assert!(app.pointer.capture.is_none());
    mouse(&mut app, Up(Left), 60);
    no_input(&mut peer).await;
}

fn open_activity_with_keys(app: &mut App) {
    for key in [app.bindings.prefix_event(), KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE)] {
        app.on_input(Received {
            workspace: app.display.workspace(),
            target: app.display.target(),
            input: Input::Key(key, KeyInfo::default()),
        });
    }
    assert!(matches!(app.overlay, Some(crate::app::Overlay::Activity(_))));
}

#[tokio::test]
async fn keyboard_activity_stops_edge_selection_without_pointer_input() {
    use MouseButton::Left;
    use MouseEventKind::{Down, Drag};
    let (mut app, _, _, _, _) = fixture().await;
    data_chunk(&mut app, 1, "left", b"sample scrollback\r\n".repeat(80));
    app.scroll_page("left", true);
    pointer(&mut app, Down(Left), 2, KeyModifiers::SHIFT);
    input(&mut app, Event::Mouse(MouseEvent { kind: Drag(Left), column: 8, row: 19, modifiers: KeyModifiers::SHIFT }));

    let offset = |app: &App| app.terminals.pane("left").unwrap().scrolled().unwrap().0;
    let before = offset(&app);
    app.autoscroll();
    assert!(offset(&app) < before, "fixture must be scrolling before Activity opens");
    let stopped_at = offset(&app);

    open_activity_with_keys(&mut app);
    for _ in 0..3 {
        app.autoscroll();
    }
    assert_eq!(offset(&app), stopped_at, "Activity must stop selection autoscroll without a pointer event");
    assert!(app.drag.is_none());
}

#[tokio::test]
async fn opening_the_picker_retires_a_local_drag() {
    use MouseButton::Left;
    use MouseEventKind::{Down, Drag};
    let (mut app, _, _, _, _) = fixture().await;
    mouse(&mut app, Down(Left), 40);
    mouse(&mut app, Drag(Left), 44);
    assert!(matches!(app.drag, Some(super::Drag::Border { .. })));
    app.open_sessions();
    assert!(matches!(app.overlay, Some(crate::app::Overlay::Sessions(_))));
    assert!(app.drag.is_none(), "opening the picker must retire a local drag");
}

#[tokio::test]
async fn a_release_queued_before_a_refresh_still_ends_the_original_press() {
    let (mut app, _, mut peer, _, _) = fixture().await;
    mouse(&mut app, MouseEventKind::Down(MouseButton::Left), 2);
    expect_write(&mut peer, "left", "\x1b[<0;3;1M").await;
    let release = Received {
        workspace: app.display.reader_generation(),
        target: InputTarget::Pane(None),
        input: Input::Event(Event::Mouse(MouseEvent {
            kind: MouseEventKind::Up(MouseButton::Left),
            column: 2,
            row: 0,
            modifiers: KeyModifiers::NONE,
        })),
    };
    app.display.begin_refresh();
    app.display.refreshed_view_drawn(Some("right"), true);
    app.on_input(release);
    expect_write(&mut peer, "left", "\x1b[<0;3;1m").await;
    no_input(&mut peer).await;
}
