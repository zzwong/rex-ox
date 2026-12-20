use std::time::Duration;

use crossterm::event::KeyEventKind;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use super::{KEYS_OVERFLOW, KEYS_UNCONFIRMED, PASTE_UNCONFIRMED};
use crate::app::{App, AppMsg, Command, CommandContext, terminal_key_tests::type_bytes, test_peer::Peer, tests::key};
use crate::input::{Input, Received};
use crossterm::event::Event;
use crossterm::event::{KeyCode, KeyModifiers};
use rex_core::{
    control::{self, Control},
    keys::RexKey,
    stream,
};

fn row(id: &str) -> Value {
    json!({"block_id": id, "flavor": "com.superlogical.terminal.shell", "ui": ["terminal"], "owner": "fixture"})
}

/// Three panes side by side; Next Pane from a predicts b.
fn view(revision: u64, focused: &str) -> Value {
    json!({"session_id": "s", "revision": revision, "active_window_id": "w", "windows": [
        {"window_id": "w", "focused_block_id": focused, "layers": [{"kind": "tiled",
            "layout": {"split": {"direction": "horizontal", "ratio": 0.33,
                "before": {"block_id": "a"},
                "after": {"split": {"direction": "horizontal", "ratio": 0.5,
                    "before": {"block_id": "b"}, "after": {"block_id": "c"}}}}},
            "blocks": [row("a"), row("b"), row("c")]}]}
    ]})
}

async fn connect() -> (App, Peer, mpsc::UnboundedReceiver<AppMsg>) {
    let (listener, endpoint) = Peer::listen().await;
    let (connected, peer) = tokio::join!(Control::connect(&endpoint), Peer::accept(&listener, 47, false));
    let (ctl, _events) = connected.unwrap();
    let (msg_tx, msgs) = mpsc::unbounded_channel();
    let mut app =
        App::new(endpoint, ctl, "s".into(), (1, view(1, "a")), (120, 24), stream::bounded_channel().0, msg_tx);
    app.render_to(&mut Vec::new()).unwrap();
    (app, peer, msgs)
}

fn paint(app: &mut App) {
    app.render_to(&mut Vec::new()).unwrap();
}

/// Types on the frame painted last, as a person would after the view changes.
fn fresh_key(app: &mut App, c: char) {
    paint(app);
    key(app, KeyCode::Char(c), KeyModifiers::NONE);
}

fn next_pane(app: &mut App) {
    app.dispatch_command(
        Command::NextPane,
        CommandContext { connection: Some(1), layout_epoch: None },
        KeyEventKind::Press,
    );
}

/// Returns focus, input and view requests, answering others such as terminal streams.
async fn next(peer: &mut Peer) -> Value {
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let request = peer.next().await;
            let method = request["method"].as_str().unwrap_or_default();
            if method.starts_with("session.focus_") || method == "client.key" || method == "session.view" {
                return request;
            }
            assert!(
                !(method == "block.method" && request["payload"]["method"] == "write"),
                "unexpected write: {request}"
            );
            peer.answer(&request, json!({})).await;
        }
    })
    .await
    .expect("nothing reached the server")
}

async fn nothing_sent(peer: &mut Peer) {
    let sent = tokio::time::timeout(Duration::from_millis(150), next(peer)).await;
    assert!(sent.is_err(), "unexpected request: {sent:?}");
}

async fn expect(peer: &mut Peer, method: &str) -> Value {
    let request = next(peer).await;
    assert_eq!(request["method"], method, "{request}");
    request
}

/// Applies replies until the relative focus reply or a view.
async fn receive(app: &mut App, msgs: &mut mpsc::UnboundedReceiver<AppMsg>) {
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(3), msgs.recv()).await.unwrap().unwrap();
        let done = matches!(msg, AppMsg::RelativeFocus(_) | AppMsg::View { .. });
        app.on_msg(msg);
        if done {
            return;
        }
    }
}

async fn reply(
    app: &mut App,
    peer: &mut Peer,
    msgs: &mut mpsc::UnboundedReceiver<AppMsg>,
    focus: &Value,
    payload: Value,
) {
    peer.answer(focus, payload).await;
    receive(app, msgs).await;
}

/// Checks a key's text and pane, then answers it.
async fn typed(peer: &mut Peer, text: &str, block: Option<&str>, action: &str) {
    let key = expect(peer, "client.key").await;
    assert_eq!(key["payload"]["key"]["text"], text, "{key}");
    assert_eq!(key["payload"]["block_id"].as_str(), block, "{key}");
    assert_eq!(key["payload"]["key"]["action"], action, "{key}");
    peer.answer(&key, json!({})).await;
}

#[tokio::test]
async fn keys_after_a_reply_reach_the_pane_rex_confirms_in_order() {
    let (mut app, mut peer, mut msgs) = connect().await;
    next_pane(&mut app);
    assert_eq!(app.pending_focus_block(), Some("b"));
    let focus = expect(&mut peer, "session.focus_next_pane").await;
    type_bytes(&mut app, b"xy");
    nothing_sent(&mut peer).await;
    reply(&mut app, &mut peer, &mut msgs, &focus, json!({"revision": 2})).await;
    type_bytes(&mut app, b"z");
    app.on_view(1, view(2, "c"));
    for text in ["x", "y", "z"] {
        typed(&mut peer, text, Some("c"), "press").await;
    }
    nothing_sent(&mut peer).await;
    assert!(app.relative_focus.is_none() && app.status.is_none());
}

#[tokio::test]
async fn a_view_before_the_reply_still_confirms_after_a_peer_moves_focus() {
    let (mut app, mut peer, mut msgs) = connect().await;
    app.host_key_events = true;
    next_pane(&mut app);
    let focus = expect(&mut peer, "session.focus_next_pane").await;
    type_bytes(&mut app, b"\x1b[120u");
    app.on_view(1, view(2, "c"));
    app.on_view(1, view(3, "a"));
    nothing_sent(&mut peer).await;
    reply(&mut app, &mut peer, &mut msgs, &focus, json!({"revision": 2})).await;
    typed(&mut peer, "x", Some("c"), "press").await;
    type_bytes(&mut app, b"\x1b[120;1:3u");
    typed(&mut peer, "", Some("c"), "release").await;
    nothing_sent(&mut peer).await;
}

#[tokio::test]
async fn a_kitty_release_before_confirmation_stays_paired_with_its_press() {
    let (mut app, mut peer, mut msgs) = connect().await;
    app.host_key_events = true;
    type_bytes(&mut app, b"\x1b[119u");
    typed(&mut peer, "w", Some("a"), "press").await;
    next_pane(&mut app);
    let focus = expect(&mut peer, "session.focus_next_pane").await;
    // A key pressed before the move keeps its pane.
    type_bytes(&mut app, b"\x1b[119;1:3u");
    typed(&mut peer, "", Some("a"), "release").await;
    type_bytes(&mut app, b"\x1b[120u\x1b[120;1:3u");
    nothing_sent(&mut peer).await;
    reply(&mut app, &mut peer, &mut msgs, &focus, json!({"revision": 2})).await;
    app.on_view(1, view(2, "c"));
    typed(&mut peer, "x", Some("c"), "press").await;
    typed(&mut peer, "", Some("c"), "release").await;
    nothing_sent(&mut peer).await;
}

#[tokio::test]
async fn a_view_past_the_reply_revision_is_no_proof() {
    let (mut app, mut peer, mut msgs) = connect().await;
    next_pane(&mut app);
    let focus = expect(&mut peer, "session.focus_next_pane").await;
    type_bytes(&mut app, b"x");
    app.on_view(1, view(3, "b"));
    reply(&mut app, &mut peer, &mut msgs, &focus, json!({"revision": 2})).await;
    nothing_sent(&mut peer).await;
    assert_eq!(app.status.as_deref(), Some(KEYS_UNCONFIRMED));
    fresh_key(&mut app, 'z');
    typed(&mut peer, "z", None, "press").await;
}

#[tokio::test]
async fn without_proof_held_keys_reach_no_pane_and_fresh_input_works() {
    for case in ["refused", "no revision", "stale view", "expired", "lost"] {
        let (mut app, mut peer, mut msgs) = connect().await;
        next_pane(&mut app);
        let focus = expect(&mut peer, "session.focus_next_pane").await;
        type_bytes(&mut app, b"x");
        match case {
            "refused" => {
                peer.send(
                    json!({"type": "response", "id": focus["id"], "error": {"code": "conflict", "message": "fixture"}}),
                )
                .await;
                receive(&mut app, &mut msgs).await;
            }
            "no revision" => reply(&mut app, &mut peer, &mut msgs, &focus, json!({})).await,
            "stale view" => {
                reply(&mut app, &mut peer, &mut msgs, &focus, json!({"revision": 2})).await;
                app.on_view(1, view(3, "b"));
            }
            "expired" => {
                app.relative_focus.as_mut().unwrap().deadline = std::time::Instant::now();
                app.expire_relative_focus();
                reply(&mut app, &mut peer, &mut msgs, &focus, json!({"revision": 2})).await;
            }
            _ => {
                app.on_lost("fixture".into());
                reply(&mut app, &mut peer, &mut msgs, &focus, json!({"revision": 2})).await;
            }
        }
        assert!(app.relative_focus.is_none(), "{case}");
        assert_eq!(app.status.as_deref(), Some(KEYS_UNCONFIRMED), "{case}");
        nothing_sent(&mut peer).await;
        if case != "lost" {
            app.on_view(1, view(4, "c"));
            fresh_key(&mut app, 'z');
            typed(&mut peer, "z", None, "press").await;
        }
    }
}

#[tokio::test]
async fn a_second_move_discards_keys_held_for_the_first() {
    let (mut app, mut peer, mut msgs) = connect().await;
    next_pane(&mut app);
    let first = expect(&mut peer, "session.focus_next_pane").await;
    type_bytes(&mut app, b"x");
    next_pane(&mut app);
    assert_eq!(app.status.as_deref(), Some(KEYS_UNCONFIRMED));
    assert_eq!(app.pending_focus_block(), Some("c"));
    let second = expect(&mut peer, "session.focus_next_pane").await;
    type_bytes(&mut app, b"y");
    reply(&mut app, &mut peer, &mut msgs, &first, json!({"revision": 2})).await;
    app.on_view(1, view(2, "b"));
    nothing_sent(&mut peer).await;
    reply(&mut app, &mut peer, &mut msgs, &second, json!({"revision": 3})).await;
    app.on_view(1, view(3, "a"));
    typed(&mut peer, "y", Some("a"), "press").await;
    nothing_sent(&mut peer).await;
}

#[tokio::test]
async fn too_much_typing_discards_the_hold_until_it_ends() {
    let (mut app, mut peer, mut msgs) = connect().await;
    next_pane(&mut app);
    let focus = expect(&mut peer, "session.focus_next_pane").await;
    type_bytes(&mut app, &[b'x'; super::MOST_HELD_KEYS + 1]);
    assert_eq!(app.status.as_deref(), Some(KEYS_OVERFLOW));
    type_bytes(&mut app, b"y");
    reply(&mut app, &mut peer, &mut msgs, &focus, json!({"revision": 2})).await;
    app.on_view(1, view(2, "c"));
    nothing_sent(&mut peer).await;
    fresh_key(&mut app, 'z');
    typed(&mut peer, "z", None, "press").await;
}

#[tokio::test]
async fn a_paste_during_the_hold_is_refused_with_the_keys_around_it() {
    let (mut app, mut peer, mut msgs) = connect().await;
    next_pane(&mut app);
    let focus = expect(&mut peer, "session.focus_next_pane").await;
    type_bytes(&mut app, b"x");
    let paste = Received {
        input: Input::Event(Event::Paste("sample".into())),
        target: app.display.target(),
        workspace: app.display.workspace(),
    };
    assert!(app.on_input(paste).is_none());
    assert_eq!(app.status.as_deref(), Some(PASTE_UNCONFIRMED));
    type_bytes(&mut app, b"y");
    reply(&mut app, &mut peer, &mut msgs, &focus, json!({"revision": 2})).await;
    app.on_view(1, view(2, "c"));
    nothing_sent(&mut peer).await;
    fresh_key(&mut app, 'z');
    typed(&mut peer, "z", None, "press").await;
}

#[tokio::test]
async fn a_session_change_discards_held_keys() {
    let (mut app, mut peer, _msgs) = connect().await;
    next_pane(&mut app);
    expect(&mut peer, "session.focus_next_pane").await;
    type_bytes(&mut app, b"x");
    let mut other = view(1, "a");
    other["session_id"] = json!("other");
    app.show_session(1, 2, "other".into(), other);
    assert!(app.relative_focus.is_none());
    nothing_sent(&mut peer).await;
}

#[tokio::test]
async fn a_move_that_changes_nothing_confirms_the_shown_pane() {
    let (mut app, mut peer, mut msgs) = connect().await;
    next_pane(&mut app);
    let focus = expect(&mut peer, "session.focus_next_pane").await;
    type_bytes(&mut app, b"x");
    reply(&mut app, &mut peer, &mut msgs, &focus, json!({"revision": 1})).await;
    typed(&mut peer, "x", Some("a"), "press").await;
    nothing_sent(&mut peer).await;
}

fn crashed() -> Value {
    json!({"state": "unavailable", "reason": "plugin_crashed", "message": "the plugin crashed"})
}

/// Like `view`, with the listed panes reported unavailable.
fn view_with(revision: u64, focused: &str, unavailable: &[&str]) -> Value {
    let mut shown = view(revision, focused);
    for row in shown["windows"][0]["layers"][0]["blocks"].as_array_mut().unwrap() {
        if unavailable.contains(&row["block_id"].as_str().unwrap()) {
            row["availability"] = crashed();
        }
    }
    shown
}

/// Tiles a and b with a floating pane f in front.
fn float_view(revision: u64, focused: &str) -> Value {
    json!({"session_id": "s", "revision": revision, "active_window_id": "w", "windows": [
        {"window_id": "w", "focused_block_id": focused, "layers": [
            {"layer_id": "tiles", "kind": "tiled",
                "layout": {"split": {"direction": "horizontal", "ratio": 0.5,
                    "before": {"block_id": "a"}, "after": {"block_id": "b"}}},
                "blocks": [row("a"), row("b")]},
            {"layer_id": "float", "kind": "floating", "bounds": [0.6, 0.1, 0.2, 0.5],
                "layout": {"block_id": "f"}, "blocks": [row("f")]}]}
    ]})
}

async fn connect_with(first: Value) -> (App, Peer, mpsc::UnboundedReceiver<AppMsg>) {
    let (listener, endpoint) = Peer::listen().await;
    let (connected, peer) = tokio::join!(Control::connect(&endpoint), Peer::accept(&listener, 47, false));
    let (ctl, _events) = connected.unwrap();
    let (msg_tx, msgs) = mpsc::unbounded_channel();
    let mut app = App::new(endpoint, ctl, "s".into(), (1, first), (120, 24), stream::bounded_channel().0, msg_tx);
    paint(&mut app);
    (app, peer, msgs)
}

/// Every request for a while, answered, so a test can check what never arrived.
async fn collect(peer: &mut Peer) -> Vec<Value> {
    let mut seen = Vec::new();
    while let Ok(request) = tokio::time::timeout(Duration::from_millis(200), peer.next()).await {
        peer.answer(&request, json!({})).await;
        seen.push(request);
    }
    seen
}

/// Text, pane and action of each key in `requests`.
fn keys_in(requests: &[Value]) -> Vec<(String, Option<String>, String)> {
    requests
        .iter()
        .filter(|request| request["method"] == "client.key")
        .map(|request| {
            let payload = &request["payload"];
            (
                payload["key"]["key"].as_str().unwrap_or_default().to_owned(),
                payload["block_id"].as_str().map(str::to_owned),
                payload["key"]["action"].as_str().unwrap_or_default().to_owned(),
            )
        })
        .collect()
}

fn paste(app: &mut App, input: Input) {
    let received = Received { input, target: app.display.target(), workspace: app.display.reader_generation() };
    assert!(app.on_input(received).is_none());
}

fn status_line(app: &mut App) -> String {
    paint(app);
    let frame = app.prev.as_ref().unwrap();
    (0..frame.cols).map(|x| frame.get(x, frame.rows - 1).unwrap().text.as_str()).collect()
}

#[tokio::test]
async fn typing_on_a_later_peer_view_does_not_follow_a_late_reply() {
    let (mut app, mut peer, mut msgs) = connect().await;
    next_pane(&mut app);
    let focus = expect(&mut peer, "session.focus_next_pane").await;
    type_bytes(&mut app, b"x");
    app.on_view(1, view(2, "c"));
    paint(&mut app);
    app.on_view(1, view(3, "a"));
    fresh_key(&mut app, 'y');
    reply(&mut app, &mut peer, &mut msgs, &focus, json!({"revision": 2})).await;
    let sent = keys_in(&collect(&mut peer).await);
    assert_eq!(sent, [("key_x".into(), Some("c".into()), "press".into())]);
    assert_eq!(app.status.as_deref(), Some(KEYS_UNCONFIRMED));
}

#[tokio::test]
async fn focusing_a_float_ends_the_hold() {
    let (mut app, mut peer, mut msgs) = connect_with(float_view(1, "a")).await;
    next_pane(&mut app);
    let focus = expect(&mut peer, "session.focus_next_pane").await;
    type_bytes(&mut app, b"x");
    let context = CommandContext { connection: Some(1), layout_epoch: Some(app.display.epoch()) };
    app.dispatch_command(Command::FocusFloat, context, KeyEventKind::Press);
    let float = expect(&mut peer, "session.focus_block").await;
    peer.answer(&float, json!({"revision": 3})).await;
    app.on_view(1, float_view(2, "b"));
    app.on_view(1, float_view(3, "f"));
    fresh_key(&mut app, 'y');
    reply(&mut app, &mut peer, &mut msgs, &focus, json!({"revision": 2})).await;
    let sent = keys_in(&collect(&mut peer).await);
    assert!(sent.iter().all(|(key, block, _)| key != "key_x" && block.as_deref() != Some("b")), "{sent:?}");
}

#[tokio::test]
async fn a_shell_create_does_not_let_later_input_overtake_held_keys() {
    let (mut app, mut peer, mut msgs) = connect().await;
    next_pane(&mut app);
    let focus = expect(&mut peer, "session.focus_next_pane").await;
    type_bytes(&mut app, b"x");
    app.on_view(1, view(2, "b"));
    paint(&mut app);
    app.dispatch_command(
        Command::NewWindow,
        CommandContext { connection: Some(1), layout_epoch: None },
        KeyEventKind::Press,
    );
    fresh_key(&mut app, 'y');
    paint(&mut app);
    paste(&mut app, Input::Event(Event::Paste("sample".into())));
    reply(&mut app, &mut peer, &mut msgs, &focus, json!({"revision": 2})).await;
    let requests = collect(&mut peer).await;
    let sent = keys_in(&requests);
    assert_eq!(sent, [("key_y".into(), Some("b".into()), "press".into())], "{requests:?}");
    assert!(requests.iter().any(|r| r["payload"]["method"] == "write" && r["payload"]["block_id"] == "b"));
}

#[tokio::test]
async fn a_pane_unavailable_at_the_matching_view_takes_no_keys_after_recovery() {
    let (mut app, mut peer, mut msgs) = connect().await;
    next_pane(&mut app);
    let focus = expect(&mut peer, "session.focus_next_pane").await;
    type_bytes(&mut app, b"x");
    app.on_view(1, view_with(2, "c", &["c"]));
    app.on_view(1, view_with(3, "c", &[]));
    reply(&mut app, &mut peer, &mut msgs, &focus, json!({"revision": 2})).await;
    assert!(keys_in(&collect(&mut peer).await).is_empty());
}

#[tokio::test]
async fn a_pane_closed_or_failed_after_the_matching_view_takes_no_held_keys() {
    let closed = json!({"type": "session_event", "payload": {"session_id": "s",
        "event": {"type": "block_closed", "payload": {"block_id": "c"}}}});
    let failed = json!({"type": "session_event", "payload": {"session_id": "s",
        "event": {"type": "block_availability_changed", "payload": {"block_id": "c", "availability": crashed()}}}});
    let recovered = json!({"type": "session_event", "payload": {"session_id": "s",
        "event": {"type": "block_availability_changed", "payload": {"block_id": "c"}}}});
    for case in ["closed and restored", "failed and recovered", "failed"] {
        let (mut app, mut peer, mut msgs) = connect().await;
        next_pane(&mut app);
        let focus = expect(&mut peer, "session.focus_next_pane").await;
        type_bytes(&mut app, b"x");
        app.on_view(1, view(2, "c"));
        match case {
            "closed and restored" => {
                app.on_server_event(1, 10, &closed);
                app.on_view(1, view(3, "c"));
            }
            "failed and recovered" => {
                app.on_server_event(1, 10, &failed);
                app.on_server_event(1, 11, &recovered);
            }
            _ => {
                app.on_server_event(1, 10, &failed);
            }
        }
        reply(&mut app, &mut peer, &mut msgs, &focus, json!({"revision": 2})).await;
        assert!(keys_in(&collect(&mut peer).await).is_empty(), "{case}");
    }
}

#[tokio::test]
async fn an_earlier_kitty_press_releases_behind_held_keys() {
    let (mut app, mut peer, mut msgs) = connect().await;
    app.host_key_events = true;
    type_bytes(&mut app, b"\x1b[119u");
    typed(&mut peer, "w", Some("a"), "press").await;
    next_pane(&mut app);
    let focus = expect(&mut peer, "session.focus_next_pane").await;
    type_bytes(&mut app, b"\x1b[120u\x1b[119;1:3u");
    nothing_sent(&mut peer).await;
    reply(&mut app, &mut peer, &mut msgs, &focus, json!({"revision": 1})).await;
    let sent = keys_in(&collect(&mut peer).await);
    let expected = [("key_x", "press"), ("key_w", "release")];
    let sent: Vec<_> =
        sent.iter().map(|(key, block, action)| (key.as_str(), block.as_deref(), action.as_str())).collect();
    assert_eq!(sent, expected.map(|(key, action)| (key, Some("a"), action)));
}

#[tokio::test]
async fn a_discarded_hold_still_releases_an_earlier_press() {
    let (mut app, mut peer, mut msgs) = connect().await;
    app.host_key_events = true;
    type_bytes(&mut app, b"\x1b[119u");
    typed(&mut peer, "w", Some("a"), "press").await;
    next_pane(&mut app);
    let focus = expect(&mut peer, "session.focus_next_pane").await;
    type_bytes(&mut app, b"\x1b[120u\x1b[119;1:3u");
    peer.send(json!({"type": "response", "id": focus["id"], "error": {"code": "conflict", "message": "fixture"}}))
        .await;
    receive(&mut app, &mut msgs).await;
    let sent = keys_in(&collect(&mut peer).await);
    assert_eq!(sent, [("key_w".into(), Some("a".into()), "release".into())]);
}

#[tokio::test]
async fn an_oversized_paste_discards_the_keys_around_it() {
    let (mut app, mut peer, mut msgs) = connect().await;
    next_pane(&mut app);
    let focus = expect(&mut peer, "session.focus_next_pane").await;
    type_bytes(&mut app, b"x");
    paste(&mut app, Input::PasteTooLarge);
    assert!(app.paste_refused_until.is_some());
    type_bytes(&mut app, b"y");
    reply(&mut app, &mut peer, &mut msgs, &focus, json!({"revision": 1})).await;
    assert!(keys_in(&collect(&mut peer).await).is_empty());
}

#[tokio::test]
async fn the_discard_notice_shows_while_offline() {
    let (mut app, mut peer, _msgs) = connect().await;
    next_pane(&mut app);
    expect(&mut peer, "session.focus_next_pane").await;
    type_bytes(&mut app, b"x");
    app.on_lost("fixture".into());
    let shown = status_line(&mut app);
    assert!(shown.contains(KEYS_UNCONFIRMED), "{shown}");
}

#[tokio::test]
async fn typing_past_the_byte_bound_discards_the_hold() {
    let (mut app, mut peer, _msgs) = connect().await;
    next_pane(&mut app);
    expect(&mut peer, "session.focus_next_pane").await;
    let key = RexKey { key: "key_x".into(), text: "x".repeat(super::MOST_HELD_BYTES), ..RexKey::default() };
    app.hold_relative(None, KeyEventKind::Press, key);
    assert_eq!(app.status.as_deref(), Some(KEYS_OVERFLOW));
    assert!(app.relative_focus.as_ref().unwrap().keys.is_empty());
}

#[tokio::test]
async fn a_kitty_repeat_during_the_hold_stays_with_its_press() {
    let (mut app, mut peer, mut msgs) = connect().await;
    app.host_key_events = true;
    next_pane(&mut app);
    let focus = expect(&mut peer, "session.focus_next_pane").await;
    type_bytes(&mut app, b"\x1b[120u\x1b[120;1:2u\x1b[120;1:3u");
    nothing_sent(&mut peer).await;
    reply(&mut app, &mut peer, &mut msgs, &focus, json!({"revision": 1})).await;
    typed(&mut peer, "x", Some("a"), "press").await;
    typed(&mut peer, "x", Some("a"), "repeat").await;
    typed(&mut peer, "", Some("a"), "release").await;
}

#[tokio::test]
async fn a_view_from_an_earlier_connection_is_no_proof() {
    let (listener, endpoint) = Peer::listen().await;
    let (connected, peer) = tokio::join!(Control::connect(&endpoint), Peer::accept(&listener, 47, false));
    let (ctl, mut events) = connected.unwrap();
    let (msg_tx, _msgs) = mpsc::unbounded_channel();
    let mut app =
        App::new(endpoint, ctl, "s".into(), (1, view(1, "a")), (120, 24), stream::bounded_channel().0, msg_tx);
    paint(&mut app);
    drop(peer);
    let _next_peer = Peer::accept(&listener, 47, true).await;
    let Some(control::Event::Lost(why)) = events.recv().await else { panic!("expected Lost") };
    app.on_lost(why);
    let Some(control::Event::Back { connection, resumed }) = events.recv().await else { panic!("expected Back") };
    app.on_back(connection, resumed);
    assert!(!app.attachment.accepted_on(connection));
    app.dispatch_command(
        Command::NextPane,
        CommandContext { connection: Some(connection), layout_epoch: None },
        KeyEventKind::Press,
    );
    let hold = app.relative_focus.as_ref().expect("the move should start a hold");
    assert!(hold.seen.is_empty(), "the shown view came from the earlier connection");
}

fn placeholder_view(revision: u64, focused: &str) -> Value {
    let mut shown = view(revision, focused);
    shown["windows"][0]["layers"][0]["blocks"][0] =
        json!({"block_id": "a", "flavor": "com.example.placeholder", "ui": [], "owner": "fixture"});
    shown
}

/// Like `view`, without pane c.
fn view_without_c(revision: u64, focused: &str) -> Value {
    json!({"session_id": "s", "revision": revision, "active_window_id": "w", "windows": [
        {"window_id": "w", "focused_block_id": focused, "layers": [{"kind": "tiled",
            "layout": {"split": {"direction": "horizontal", "ratio": 0.5,
                "before": {"block_id": "a"}, "after": {"block_id": "b"}}},
            "blocks": [row("a"), row("b")]}]}
    ]})
}

#[tokio::test]
async fn a_key_typed_on_an_older_painted_frame_is_dropped() {
    let (mut app, mut peer, mut msgs) = connect().await;
    next_pane(&mut app);
    let focus = expect(&mut peer, "session.focus_next_pane").await;
    type_bytes(&mut app, b"x");
    app.on_view(1, view(2, "c"));
    app.on_view(1, view(3, "a"));
    paint(&mut app);
    app.on_view(1, view(4, "c"));
    // The screen still shows a focused when y is typed.
    key(&mut app, KeyCode::Char('y'), KeyModifiers::NONE);
    reply(&mut app, &mut peer, &mut msgs, &focus, json!({"revision": 2})).await;
    let sent = keys_in(&collect(&mut peer).await);
    assert_eq!(sent, [("key_x".into(), Some("c".into()), "press".into())]);
    assert_eq!(app.status.as_deref(), Some(KEYS_UNCONFIRMED));
}

#[tokio::test]
async fn a_key_typed_before_a_peer_view_is_painted_is_dropped() {
    let (mut app, mut peer, mut msgs) = connect().await;
    next_pane(&mut app);
    let focus = expect(&mut peer, "session.focus_next_pane").await;
    type_bytes(&mut app, b"x");
    app.on_view(1, view(2, "c"));
    paint(&mut app);
    app.on_view(1, view(3, "a"));
    // The screen still shows c, but Rex has moved focus to a.
    key(&mut app, KeyCode::Char('y'), KeyModifiers::NONE);
    reply(&mut app, &mut peer, &mut msgs, &focus, json!({"revision": 2})).await;
    let sent = keys_in(&collect(&mut peer).await);
    assert_eq!(sent, [("key_x".into(), Some("c".into()), "press".into())]);
}

#[tokio::test]
async fn queued_earlier_events_do_not_reach_a_restored_pane() {
    let closed = json!({"type": "session_event", "payload": {"session_id": "s",
        "event": {"type": "block_closed", "payload": {"block_id": "a"}}}});
    for case in ["confirmed", "refused"] {
        let (mut app, mut peer, mut msgs) = connect().await;
        app.host_key_events = true;
        type_bytes(&mut app, b"\x1b[119u");
        typed(&mut peer, "w", Some("a"), "press").await;
        next_pane(&mut app);
        let focus = expect(&mut peer, "session.focus_next_pane").await;
        type_bytes(&mut app, b"\x1b[120u\x1b[119;1:2u\x1b[119;1:3u");
        app.on_server_event(1, 10, &closed);
        app.on_view(1, view(2, "b"));
        if case == "confirmed" {
            reply(&mut app, &mut peer, &mut msgs, &focus, json!({"revision": 2})).await;
        } else {
            peer.send(
                json!({"type": "response", "id": focus["id"], "error": {"code": "conflict", "message": "fixture"}}),
            )
            .await;
            receive(&mut app, &mut msgs).await;
        }
        let sent = keys_in(&collect(&mut peer).await);
        assert!(sent.iter().all(|(key, ..)| key != "key_w"), "{case}: {sent:?}");
    }
}

#[tokio::test]
async fn a_pane_missing_or_unavailable_in_a_later_view_takes_no_held_keys() {
    for case in ["unavailable", "missing"] {
        let (mut app, mut peer, mut msgs) = connect().await;
        next_pane(&mut app);
        let focus = expect(&mut peer, "session.focus_next_pane").await;
        type_bytes(&mut app, b"x");
        app.on_view(1, view(2, "c"));
        app.on_view(1, if case == "missing" { view_without_c(3, "a") } else { view_with(3, "c", &["c"]) });
        app.on_view(1, view(4, "c"));
        reply(&mut app, &mut peer, &mut msgs, &focus, json!({"revision": 2})).await;
        assert!(keys_in(&collect(&mut peer).await).is_empty(), "{case}");
    }
}

#[tokio::test]
async fn an_expired_hold_with_a_known_revision_fences_fresh_input() {
    for kitty in [false, true] {
        let (mut app, mut peer, mut msgs) = connect().await;
        app.host_key_events = kitty;
        // Types on the frame painted last.
        let typed_key = |app: &mut App, c: u8| {
            let bytes = if kitty { format!("\x1b[{c}u").into_bytes() } else { vec![c] };
            let mut parsed = Vec::new();
            crate::input::Parser::default().push(&bytes, app.display.target(), &mut parsed);
            for mut received in parsed {
                received.workspace = app.display.reader_generation();
                assert!(app.on_input(received).is_none());
            }
        };
        next_pane(&mut app);
        let focus = expect(&mut peer, "session.focus_next_pane").await;
        typed_key(&mut app, b'x');
        reply(&mut app, &mut peer, &mut msgs, &focus, json!({"revision": 2})).await;
        app.relative_focus.as_mut().unwrap().deadline = std::time::Instant::now();
        app.expire_relative_focus();
        assert_eq!(app.status.as_deref(), Some(KEYS_UNCONFIRMED));
        let read = expect(&mut peer, "session.view").await;
        // Rex is past the shown view: a key now could reach a pane the screen doesn't show.
        typed_key(&mut app, b'y');
        paste(&mut app, Input::Event(Event::Paste("sample".into())));
        nothing_sent(&mut peer).await;
        peer.answer(&read, view(2, "c")).await;
        while app.attachment.revision() != 2 {
            app.on_msg(tokio::time::timeout(Duration::from_secs(3), msgs.recv()).await.unwrap().unwrap());
        }
        typed_key(&mut app, b'y');
        nothing_sent(&mut peer).await;
        paint(&mut app);
        typed_key(&mut app, b'z');
        let sent = keys_in(&collect(&mut peer).await);
        let block = kitty.then(|| "c".to_owned());
        assert_eq!(sent, [("key_z".into(), block, "press".into())], "kitty: {kitty}");
    }
}

#[tokio::test]
async fn a_create_from_a_placeholder_ends_the_hold() {
    for command in [Command::NewWindow, Command::SplitDown] {
        let (mut app, mut peer, mut msgs) = connect_with(placeholder_view(1, "a")).await;
        next_pane(&mut app);
        let focus = expect(&mut peer, "session.focus_next_pane").await;
        let context = CommandContext { connection: Some(1), layout_epoch: Some(app.display.epoch()) };
        app.dispatch_command(command, context, KeyEventKind::Press);
        type_bytes(&mut app, b"x");
        reply(&mut app, &mut peer, &mut msgs, &focus, json!({"revision": 2})).await;
        app.on_view(1, placeholder_view(2, "b"));
        let sent = keys_in(&collect(&mut peer).await);
        assert!(sent.iter().all(|(key, ..)| key != "key_x"), "{command:?}: {sent:?}");
    }
}

#[tokio::test]
async fn a_move_during_a_pending_create_holds_keys() {
    let (mut app, mut peer, _msgs) = connect().await;
    let context = CommandContext { connection: Some(1), layout_epoch: Some(app.display.epoch()) };
    app.dispatch_command(Command::SplitDown, context, KeyEventKind::Press);
    assert!(app.shell_creates.pending());
    next_pane(&mut app);
    type_bytes(&mut app, b"x");
    let sent = keys_in(&collect(&mut peer).await);
    assert!(sent.iter().all(|(key, ..)| key != "key_x"), "{sent:?}");
    assert!(!app.relative_focus.as_ref().unwrap().keys.is_empty());
}

#[tokio::test]
async fn earlier_repeats_count_toward_the_byte_bound() {
    let (mut app, mut peer, _msgs) = connect().await;
    app.host_key_events = true;
    type_bytes(&mut app, b"\x1b[119u");
    typed(&mut peer, "w", Some("a"), "press").await;
    next_pane(&mut app);
    expect(&mut peer, "session.focus_next_pane").await;
    type_bytes(&mut app, b"\x1b[120u");
    let repeat = RexKey { key: "key_w".into(), text: "w".repeat(100), ..RexKey::default() };
    for _ in 0..200 {
        app.queue_earlier_repeat(119, "a".into(), repeat.clone());
    }
    assert_eq!(app.status.as_deref(), Some(KEYS_OVERFLOW));
    type_bytes(&mut app, b"\x1b[119;1:3u");
    let sent = keys_in(&collect(&mut peer).await);
    assert_eq!(sent.last(), Some(&("key_w".into(), Some("a".into()), "release".into())), "{sent:?}");
}

#[tokio::test]
async fn auto_repeat_of_an_earlier_key_does_not_overflow_the_hold() {
    let (mut app, mut peer, mut msgs) = connect().await;
    app.host_key_events = true;
    type_bytes(&mut app, b"\x1b[119u");
    typed(&mut peer, "w", Some("a"), "press").await;
    next_pane(&mut app);
    let focus = expect(&mut peer, "session.focus_next_pane").await;
    type_bytes(&mut app, b"\x1b[120u");
    let repeat = RexKey { key: "key_w".into(), text: "w".into(), ..RexKey::default() };
    for _ in 0..super::MOST_HELD_KEYS + 50 {
        app.queue_earlier_repeat(119, "a".into(), repeat.clone());
    }
    assert!(app.status.is_none(), "{:?}", app.status);
    reply(&mut app, &mut peer, &mut msgs, &focus, json!({"revision": 1})).await;
    let sent = keys_in(&collect(&mut peer).await);
    assert_eq!(sent.first(), Some(&("key_x".into(), Some("a".into()), "press".into())));
    assert_eq!(sent.len(), super::MOST_HELD_KEYS + 51);
}
