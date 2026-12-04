use std::time::Duration;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use rex_core::stream;
use serde_json::json;
use tokio::sync::mpsc;

use super::*;
use crate::app::{
    CONNECTION_CHANGED, Control, Inbox,
    input::{Input, KeyInfo, Received},
    test_peer::Peer,
    tests::{host_bytes, host_reader, key, no_request, prefix},
};

fn view() -> Value {
    json!({
        "session_id":"s", "revision":1, "active_window_id":"w",
        "windows":[{"window_id":"w", "focused_block_id":"c",
            "layers":[{"kind":"tiled", "layout":{"split":{
                "direction":"horizontal", "ratio":0.5, "before":{"block_id":"a"},
                "after":{"split":{
                    "direction":"vertical", "ratio":0.5,
                    "before":{"block_id":"b"}, "after":{"block_id":"c"}
                }}
            }}, "blocks":[
                {"block_id":"a", "flavor":"fixture.placeholder", "owner":"fixture"},
                {"block_id":"b", "flavor":"fixture.placeholder", "owner":"fixture"},
                {"block_id":"c", "flavor":"fixture.placeholder", "owner":"fixture"}
            ]}]
        }]
    })
}

async fn fixture(view: Value) -> (App, Inbox, Peer) {
    let (listener, endpoint) = Peer::listen().await;
    let (connected, peer) = tokio::join!(Control::connect(&endpoint), Peer::accept(&listener, 27, false));
    let (ctl, _events) = connected.unwrap();
    let (data_tx, data) = stream::bounded_channel();
    let (msg_tx, messages) = mpsc::unbounded_channel();
    let mut app = App::new(endpoint, ctl, "s".into(), (1, view), (101, 42), data_tx, msg_tx);
    paint(&mut app);
    (app, Inbox { data, messages }, peer)
}

fn paint(app: &mut App) {
    app.render_to(&mut Vec::new()).unwrap();
}

#[tokio::test]
async fn resize_targets_the_exact_nested_split_and_keeps_the_server_view() {
    tokio::time::timeout(Duration::from_secs(3), async {
        let (mut app, mut inbox, mut peer) = fixture(view()).await;
        for (code, mods, direction, before, after) in [
            (KeyCode::Char('H'), KeyModifiers::NONE, "horizontal", "a", "b"),
            (KeyCode::Up, KeyModifiers::SHIFT, "vertical", "b", "c"),
        ] {
            prefix(&mut app);
            key(&mut app, code, mods);
            let request = peer.next().await;
            assert_eq!(request["method"], "session.resize_pane");
            assert_eq!(
                request["payload"],
                json!({
                    "session_id":"s", "direction":direction, "before_block_id":before,
                    "after_block_id":after, "ratio":0.45
                })
            );
            prefix(&mut app);
            key(&mut app, code, mods);
            assert_eq!(app.status.as_deref(), Some(RESIZE_PENDING));
            no_request(&mut peer).await;
            peer.answer(&request, json!({})).await;
            app.on_msg(inbox.messages.recv().await.unwrap());
            assert!(app.status.is_none());
            assert_eq!(app.attachment.raw_view(), &view());
        }
        app.attachment.control().close();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn refused_resize_reports_and_reads_the_layout_without_retrying() {
    tokio::time::timeout(Duration::from_secs(3), async {
        let (mut app, mut inbox, mut peer) = fixture(view()).await;
        prefix(&mut app);
        key(&mut app, KeyCode::Char('L'), KeyModifiers::NONE);
        let request = peer.next().await;
        assert_eq!(request["method"], "session.resize_pane");
        peer.send(json!({
            "type":"response", "id":request["id"],
            "error":{"code":"not_found", "message":"no split"}
        }))
        .await;
        app.on_msg(inbox.messages.recv().await.unwrap());
        assert_eq!(app.status.as_deref(), Some(RESIZE_REFUSED));
        let read = peer.next().await;
        assert_eq!(read["method"], "session.view");
        assert_eq!(read["payload"], json!({"session_id":"s"}));
        peer.answer(&read, view()).await;
        app.on_msg(inbox.messages.recv().await.unwrap());
        assert_eq!(app.attachment.raw_view(), &view());
        no_request(&mut peer).await;
        app.attachment.control().close();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn resize_rejects_announced_changes_and_keys_from_an_older_paint() {
    let (mut app, _inbox, mut peer) = fixture(view()).await;
    let old_target = app.display.target();
    app.attachment.note_change(1, "s", 2);
    prefix(&mut app);
    key(&mut app, KeyCode::Char('H'), KeyModifiers::NONE);
    assert_eq!(app.status.as_deref(), Some(LAYOUT_CHANGED));

    prefix(&mut app);
    let mut changed = view();
    changed["revision"] = json!(2);
    changed["windows"][0]["focused_block_id"] = json!("a");
    app.on_view(1, changed);
    paint(&mut app);
    key(&mut app, KeyCode::Char('L'), KeyModifiers::NONE);
    assert_eq!(app.status.as_deref(), Some(LAYOUT_CHANGED));

    for (code, mods) in [(KeyCode::Char(']'), KeyModifiers::CONTROL), (KeyCode::Char('L'), KeyModifiers::NONE)] {
        app.on_input(Received {
            input: Input::Key(KeyEvent::new(code, mods), KeyInfo::default()),
            target: old_target,
            workspace: 0,
        });
    }
    assert_eq!(app.status.as_deref(), Some(LAYOUT_CHANGED));

    prefix(&mut app);
    app.on_lost("test loss".into());
    key(&mut app, KeyCode::Char('L'), KeyModifiers::NONE);
    assert_eq!(app.status.as_deref(), Some(CONNECTION_CHANGED));
    no_request(&mut peer).await;
    app.attachment.control().close();
}

#[tokio::test]
async fn resize_sends_nothing_at_the_cell_limit_or_when_zoomed() {
    let mut view = view();
    view["windows"][0]["layers"][0]["layout"]["split"]["ratio"] = json!(0.01);
    let (mut app, _inbox, mut peer) = fixture(view.clone()).await;
    prefix(&mut app);
    key(&mut app, KeyCode::Char('H'), KeyModifiers::NONE);
    no_request(&mut peer).await;

    view["revision"] = json!(2);
    view["windows"][0]["zoomed_block_id"] = json!("c");
    app.on_view(1, view);
    paint(&mut app);
    prefix(&mut app);
    key(&mut app, KeyCode::Char('L'), KeyModifiers::NONE);
    no_request(&mut peer).await;
    app.attachment.control().close();
}

#[tokio::test]
async fn terminal_resize_between_keys_cannot_select_a_newly_visible_divider() {
    let mut view = view();
    view["windows"][0]["focused_block_id"] = json!("b");
    let split = &mut view["windows"][0]["layers"][0]["layout"]["split"];
    split["ratio"] = json!(0.98);
    split["after"]["split"]["direction"] = json!("horizontal");
    split["after"]["split"]["ratio"] = json!(0.34);
    let (mut app, _inbox, mut peer) = fixture(view).await;
    let (divider, _) = app.placement.resize_border("b", ResizeDirection::Right).unwrap();
    assert_eq!((divider.before.as_str(), divider.after.as_str()), ("a", "b"));

    let (cancel, receiver) = tokio::sync::watch::channel(());
    app.streams.insert("b".into(), crate::app::TerminalStream { id: 7, _cancel: cancel });
    let (mut reader, mut host) = host_reader(&mut app);
    tokio::time::timeout(Duration::from_secs(3), async {
        host_bytes(&mut app, &mut reader, &mut host, b"\x1d", 1).await;
        app.on_resize(201, 42);
        paint(&mut app);
        assert!(app.is_current_stream("b", 7));
        assert!(!receiver.has_changed().unwrap());
        host_bytes(&mut app, &mut reader, &mut host, b"L", 1).await;
        assert_eq!(app.status.as_deref(), Some(LAYOUT_CHANGED));
        no_request(&mut peer).await;
        host_bytes(&mut app, &mut reader, &mut host, b"\x1dL", 2).await;
    })
    .await
    .unwrap();
    let request = tokio::time::timeout(Duration::from_secs(1), peer.next()).await.unwrap();
    assert_eq!(request["method"], "session.resize_pane");
    assert_eq!(request["payload"]["before_block_id"], "b");
    assert_eq!(request["payload"]["after_block_id"], "c");
    app.attachment.control().close();
}
