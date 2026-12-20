use std::time::Duration;

use crossterm::event::KeyEventKind;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use super::{KEYS_OVERFLOW, KEYS_UNCONFIRMED, PASTE_UNCONFIRMED};
use crate::app::{App, AppMsg, Command, CommandContext, terminal_key_tests::type_bytes, test_peer::Peer, tests::key};
use crate::input::{Input, Received};
use crossterm::event::Event;
use crossterm::event::{KeyCode, KeyModifiers};
use rex_core::{control::Control, stream};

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

/// Answers the client's next view read with `shown`.
async fn read(app: &mut App, peer: &mut Peer, msgs: &mut mpsc::UnboundedReceiver<AppMsg>, shown: Value) {
    let request = expect(peer, "session.view").await;
    peer.answer(&request, shown).await;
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
    read(&mut app, &mut peer, &mut msgs, view(2, "c")).await;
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
    read(&mut app, &mut peer, &mut msgs, view(2, "c")).await;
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
                read(&mut app, &mut peer, &mut msgs, view(3, "b")).await;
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
    read(&mut app, &mut peer, &mut msgs, view(3, "a")).await;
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
