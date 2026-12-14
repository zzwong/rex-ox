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
    serde_json::from_str(include_str!("../../../../test_support/pane-resize.json")).unwrap()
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

fn single_tile_view() -> Value {
    json!({
        "session_id":"s", "revision":1, "active_window_id":"w",
        "windows":[{"window_id":"w", "focused_block_id":"a",
            "layers":[{"kind":"tiled", "layout":{"block_id":"a"}, "blocks":[
                {"block_id":"a", "flavor":"fixture.placeholder", "owner":"fixture"}
            ]}]}]
    })
}

#[tokio::test]
async fn split_needs_three_cells_on_its_axis() {
    for (key_char, direction, narrow, enough) in
        [('%', "horizontal", (2, 10), (3, 10)), ('-', "vertical", (68, 3), (68, 4))]
    {
        let (mut app, _, mut peer) = fixture(single_tile_view()).await;
        app.on_resize(narrow.0, narrow.1);
        paint(&mut app);
        prefix(&mut app);
        key(&mut app, KeyCode::Char(key_char), KeyModifiers::NONE);
        no_request(&mut peer).await;
        assert_eq!(app.status.as_deref(), Some("No room to split. Enlarge the terminal."));
        assert_eq!(app.focused_block().as_deref(), Some("a"));

        app.on_resize(enough.0, enough.1);
        paint(&mut app);
        prefix(&mut app);
        key(&mut app, KeyCode::Char(key_char), KeyModifiers::NONE);
        let request = tokio::time::timeout(Duration::from_secs(2), peer.next()).await.unwrap();
        assert_eq!(request["method"], "session.new_split");
        assert_eq!(request["payload"]["direction"], direction);
        assert_eq!(request["payload"]["focus"], true);
        assert_eq!(request["payload"]["anchor_id"], "a");
        assert!(app.status.is_none());
        app.attachment.control().close();
    }
}

#[tokio::test]
async fn split_refusal_fits_the_status_row_at_40_columns() {
    let (mut app, _, mut peer) = fixture(single_tile_view()).await;
    app.on_resize(40, 3);
    paint(&mut app);
    prefix(&mut app);
    key(&mut app, KeyCode::Char('-'), KeyModifiers::NONE);
    no_request(&mut peer).await;
    let mut frame = crate::frame::Frame::new(40, 1);
    app.draw_status(&mut frame, 0);
    let row: String = (0..frame.cols).map(|x| frame.get(x, 0).unwrap().text.as_str()).collect();
    assert_eq!(row.trim(), "No room to split. Enlarge the terminal.");
    app.attachment.control().close();
}

fn split_down(app: &mut App) {
    prefix(app);
    key(app, KeyCode::Char('-'), KeyModifiers::NONE);
}

fn split_view(revision: u64) -> Value {
    let mut layout = single_tile_view();
    layout["revision"] = json!(revision);
    layout["windows"][0]["focused_block_id"] = json!("b");
    let layer = &mut layout["windows"][0]["layers"][0];
    layer["layout"] = json!({"split":{
        "direction":"vertical", "ratio":0.5, "before":{"block_id":"a"}, "after":{"block_id":"b"}
    }});
    layer["blocks"].as_array_mut().unwrap().push(json!({"block_id":"b", "flavor":"fixture.placeholder"}));
    layout
}

#[tokio::test]
async fn split_waits_for_the_acknowledged_layout_to_be_painted() {
    tokio::time::timeout(Duration::from_secs(3), async {
        let (mut app, mut inbox, mut peer) = fixture(single_tile_view()).await;
        app.on_resize(68, 5);
        paint(&mut app);
        split_down(&mut app);
        let first = peer.next().await;
        assert_eq!(first["method"], "session.new_split");
        assert_eq!(first["payload"]["anchor_id"], "a");

        paint(&mut app);
        split_down(&mut app);
        no_request(&mut peer).await;
        assert_eq!(app.status.as_deref(), Some("Waiting for Rex to confirm the split."));

        peer.answer(&first, json!({"anchor_id":"a", "block_ids":["b"], "split_ids":["ab"], "revision":3})).await;
        app.on_msg(inbox.messages.recv().await.unwrap());
        let mut older = app.attachment.raw_view().clone();
        older["revision"] = json!(2);
        app.on_view(1, older);
        paint(&mut app);
        split_down(&mut app);
        no_request(&mut peer).await;
        assert_eq!(app.status.as_deref(), Some("Waiting for Rex to confirm the split."));

        app.on_view(1, split_view(3));
        split_down(&mut app);
        no_request(&mut peer).await;
        assert_eq!(app.status.as_deref(), Some("Waiting for Rex to confirm the split."));

        app.on_resize(68, 30);
        paint(&mut app);
        assert!(app.status.is_none());
        split_down(&mut app);
        let second = peer.next().await;
        assert_eq!(second["method"], "session.new_split");
        assert_eq!(second["payload"]["anchor_id"], "b");
        app.attachment.control().close();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn split_acknowledgment_can_follow_the_new_layout_paint() {
    tokio::time::timeout(Duration::from_secs(3), async {
        let (mut app, mut inbox, mut peer) = fixture(single_tile_view()).await;
        split_down(&mut app);
        let first = peer.next().await;
        app.on_view(1, split_view(3));
        paint(&mut app);
        split_down(&mut app);
        no_request(&mut peer).await;

        peer.answer(&first, json!({"anchor_id":"a", "block_ids":["b"], "split_ids":["ab"], "revision":2})).await;
        app.on_msg(inbox.messages.recv().await.unwrap());
        assert!(app.status.is_none());
        split_down(&mut app);
        let second = peer.next().await;
        assert_eq!(second["method"], "session.new_split");
        assert_eq!(second["payload"]["anchor_id"], "b");
        app.attachment.control().close();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn split_reply_without_a_revision_waits_for_a_fresh_view_paint() {
    tokio::time::timeout(Duration::from_secs(3), async {
        let (mut app, mut inbox, mut peer) = fixture(single_tile_view()).await;
        split_down(&mut app);
        let first = peer.next().await;
        peer.answer(&first, json!({"anchor_id":"a", "block_ids":["b"], "split_ids":["ab"]})).await;
        let read = peer.next().await;
        assert_eq!(read["method"], "session.view");
        split_down(&mut app);
        no_request(&mut peer).await;

        peer.answer(&read, split_view(2)).await;
        app.on_msg(inbox.messages.recv().await.unwrap());
        split_down(&mut app);
        no_request(&mut peer).await;
        assert_eq!(app.status.as_deref(), Some("Waiting for Rex to confirm the split."));
        paint(&mut app);
        split_down(&mut app);
        let second = peer.next().await;
        assert_eq!(second["method"], "session.new_split");
        assert_eq!(second["payload"]["anchor_id"], "b");
        app.attachment.control().close();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn split_checks_the_focused_nested_tile_after_a_resize() {
    let (mut app, _, mut peer) = fixture(view()).await;
    prefix(&mut app);
    app.on_resize(68, 7);
    // The key still has the last painted stamp, and the old tile was tall enough.
    key(&mut app, KeyCode::Char('-'), KeyModifiers::NONE);
    no_request(&mut peer).await;
    assert_eq!(app.status.as_deref(), Some("Layout changed. Try splitting again."));

    paint(&mut app);
    let (_, tile) = app.placement.panes().find(|(id, _)| id == "c").unwrap();
    assert_eq!((tile.w, tile.h), (33, 2));
    prefix(&mut app);
    key(&mut app, KeyCode::Char('-'), KeyModifiers::NONE);
    no_request(&mut peer).await;
    assert_eq!(app.status.as_deref(), Some("No room to split. Enlarge the terminal."));
    assert_eq!(app.focused_block().as_deref(), Some("c"));

    // The same tile still has enough columns for a split right.
    prefix(&mut app);
    key(&mut app, KeyCode::Char('%'), KeyModifiers::NONE);
    let request = tokio::time::timeout(Duration::from_secs(2), peer.next()).await.unwrap();
    assert_eq!(request["method"], "session.new_split");
    assert_eq!(request["payload"]["direction"], "horizontal");
    assert_eq!(request["payload"]["anchor_id"], "c");
    app.attachment.control().close();
}

#[tokio::test]
async fn split_from_zoom_needs_room_when_focus_ends_the_zoom() {
    let mut zoomed = view();
    zoomed["windows"][0]["zoomed_block_id"] = json!("c");
    zoomed["windows"][0]["tiled_zoomed_block_id"] = json!("c");
    let (mut app, _, mut peer) = fixture(zoomed).await;
    app.on_resize(68, 7);
    paint(&mut app);
    assert_eq!(app.placement.panes().next().unwrap().1.h, 6);
    prefix(&mut app);
    key(&mut app, KeyCode::Char('-'), KeyModifiers::NONE);
    no_request(&mut peer).await;
    assert_eq!(app.status.as_deref(), Some("No room to split. Enlarge the terminal."));
    assert_eq!(app.focused_block().as_deref(), Some("c"));
    app.attachment.control().close();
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
async fn unanswered_resize_only_reads_the_layout() {
    let (mut app, mut inbox, mut peer) = fixture(view()).await;
    prefix(&mut app);
    key(&mut app, KeyCode::Char('L'), KeyModifiers::NONE);
    assert_eq!(peer.next().await["method"], "session.resize_pane");
    tokio::time::pause();
    let finished = inbox.messages.recv().await.unwrap();
    tokio::time::resume();
    assert!(matches!(&finished, AppMsg::PaneResized { result: Err(error), .. } if control::is_unanswered(error)));
    app.on_msg(finished);
    assert_eq!(app.status.as_deref(), Some(RESIZE_UNCONFIRMED));
    let read = peer.next().await;
    assert_eq!(read["method"], "session.view");
    peer.answer(&read, view()).await;
    app.on_msg(inbox.messages.recv().await.unwrap());
    no_request(&mut peer).await;
    app.attachment.control().close();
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
    app.terminals.ensure_terminal("b", true, |_| cancel);
    let (mut reader, mut host) = host_reader(&mut app);
    tokio::time::timeout(Duration::from_secs(3), async {
        host_bytes(&mut app, &mut reader, &mut host, b"\x1d", 1).await;
        app.on_resize(201, 42);
        paint(&mut app);
        assert!(app.terminals.matches("b", 1));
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
