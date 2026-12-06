use super::*;
use crate::app::{test_peer::Peer, tests::no_request};

const PORTS: &str = "com.superlogical.terminal.ports";

fn view() -> Value {
    json!({"session_id":"s", "active_window_id":"w", "windows":[{
        "window_id":"w", "focused_block_id":"b", "layers":[{"blocks":[{"block_id":"b","flavor":"fixture"}]}]
    }]})
}

fn inventory(pid: u64) -> Value {
    json!({"status":"ok", "ports":[
        {"address":"fe80::1%3", "port":8080, "protocol":"tcp", "pid":pid},
        {"address":"127.0.0.1", "port":8080, "protocol":"tcp", "pid":pid},
    ], "processes":[]})
}

async fn fixture() -> (App, Inbox, Peer) {
    let (listener, endpoint) = Peer::listen().await;
    let (connected, peer) = tokio::join!(Control::connect(&endpoint), Peer::accept(&listener, 27, false));
    let (ctl, _) = connected.unwrap();
    let (data_tx, data) = stream::bounded_channel();
    let (msg_tx, messages) = mpsc::unbounded_channel();
    let app = App::new(endpoint, ctl, "s".into(), (1, view()), (80, 24), data_tx, msg_tx);
    (app, Inbox { data, messages }, peer)
}

fn key(app: &mut App, code: KeyCode) {
    app.on_input(Received {
        workspace: app.display.workspace(),
        target: app.display.target(),
        input: Input::Key(KeyEvent::new(code, KeyModifiers::NONE), KeyInfo::default()),
    });
}

fn paint(app: &mut App) {
    app.render_to(&mut Vec::new()).unwrap();
}

fn picker(app: &App) -> &Picker {
    let Some(Overlay::Ports(picker)) = &app.overlay else { panic!("missing port picker") };
    picker
}

async fn reply(peer: &mut Peer, method: &str, payload: Value) -> Value {
    let request = peer.next().await;
    assert_eq!(request["method"], method);
    peer.answer(&request, payload).await;
    request
}

async fn open(app: &mut App, inbox: &mut Inbox, peer: &mut Peer) {
    paint(app);
    app.open_ports(CommandContext { connection: Some(1), layout_epoch: None });
    reply(peer, PORTS, inventory(1)).await;
    app.on_msg(inbox.messages.recv().await.unwrap());
    paint(app);
}

#[test]
fn listener_rows_distinguish_ipv6_addresses_from_their_ports() {
    let mut picker = Picker {
        id: 0,
        connection: 1,
        session: "s".into(),
        block: Some("b".into()),
        inventory: Some(Inventory::parse(&inventory(1))),
        scan: None,
        selected: 0,
        forwards: false,
        rows: 0,
        message: None,
    };
    let area = Rect { x: 0, y: 0, w: 72, h: 5 };
    let mut frame = Frame::new(area.w, area.h);
    picker.draw(&mut frame, area, &Forwarding::default());

    for (y, expected) in [(1, "│ [fe80::1%3]:8080 "), (2, "│ 127.0.0.1:8080 ")] {
        let row: String = (0..frame.cols).map(|x| frame.get(x, y).unwrap().text.as_str()).collect();
        assert!(row.starts_with(expected), "{row}");
    }

    picker.selected = 1;
    let area = Rect { h: 3, ..area };
    let mut frame = Frame::new(area.w, area.h);
    assert!(picker.draw(&mut frame, area, &Forwarding::default()));
    let row: String = (0..frame.cols).map(|x| frame.get(x, 1).unwrap().text.as_str()).collect();
    assert!(row.starts_with("│ 127.0.0.1:8080 "), "{row}");
}

#[tokio::test]
async fn listener_replies_cannot_replace_a_newer_or_cancelled_picker() {
    let (mut app, mut inbox, mut peer) = fixture().await;
    open(&mut app, &mut inbox, &mut peer).await;
    let id = picker(&app).id;
    key(&mut app, KeyCode::Esc);
    app.open_ports(CommandContext { connection: Some(1), layout_epoch: None });
    app.on_ports(Reply::Inventory { picker: id, result: Ok(inventory(1)) });
    assert!(picker(&app).inventory.is_none());
    reply(&mut peer, PORTS, inventory(1)).await;
    app.on_msg(inbox.messages.recv().await.unwrap());
    paint(&mut app);
    assert!(picker(&app).inventory.is_some());
    let id = picker(&app).id;
    key(&mut app, KeyCode::Esc);
    app.on_ports(Reply::Inventory { picker: id, result: Ok(inventory(1)) });
    assert!(app.overlay.is_none());
}

async fn begin_truncated(app: &mut App, peer: &mut Peer) -> Value {
    paint(app);
    app.open_ports(CommandContext { connection: Some(1), layout_epoch: None });
    reply_truncated(peer).await
}

async fn reply_truncated(peer: &mut Peer) -> Value {
    let full = inventory(1);
    let mut prefix = full.clone();
    prefix["ports"].as_array_mut().unwrap().truncate(1);
    prefix["truncated"] = json!(true);
    prefix["id"] = json!(41);
    reply(peer, PORTS, prefix).await;
    let describe = page_request(peer, "session.describe_block").await;
    assert_eq!(describe["payload"], json!({"session_id":"s","block_id":"b"}));
    peer.answer(&describe, json!({"api":{"methods":{"blob_read":{}}}})).await;
    full
}

async fn page_request(peer: &mut Peer, method: &str) -> Value {
    let request = tokio::time::timeout(std::time::Duration::from_secs(2), peer.next())
        .await
        .unwrap_or_else(|_| panic!("expected {method} after a truncated scan"));
    assert_eq!(request["method"], method);
    request
}

async fn blob_request(peer: &mut Peer, offset: usize) -> Value {
    let request = page_request(peer, "com.superlogical.terminal.blob_read").await;
    let payload = &request["payload"];
    assert_eq!(payload["session_id"], "s");
    assert_eq!(payload["block_id"], "b");
    assert_eq!(payload["args"]["id"], 41);
    assert_eq!(payload["args"]["offset"], offset);
    request
}

#[tokio::test]
async fn truncated_inventory_reads_all_pages_and_rechecks_a_listener_beyond_the_prefix() {
    let (mut app, mut inbox, mut peer) = fixture().await;
    let full = begin_truncated(&mut app, &mut peer).await;
    let mut full = full.to_string();
    full.push_str(" \n");
    let first = blob_request(&mut peer, 0).await;
    let split = full.find("127.0.0.1").unwrap();
    peer.answer(&first, json!({"id":41,"data":&full[..split],"total":full.len(),"eof":false})).await;
    assert!(picker(&app).inventory.is_none());
    let last = blob_request(&mut peer, split).await;
    peer.answer(&last, json!({"id":41,"data":&full[split..],"total":full.len(),"eof":true})).await;
    app.on_msg(inbox.messages.recv().await.unwrap());
    let list = picker(&app).inventory.as_ref().unwrap();
    assert_eq!(list.listeners.len(), 2);
    assert_eq!(list.message, None);
    no_request(&mut peer).await;

    paint(&mut app);
    key(&mut app, KeyCode::Down);
    key(&mut app, KeyCode::Enter);
    reply(&mut peer, "block_creator.list", json!({"creators":[{"flavors":[{"flavor":tunnel::DIAL}]}]})).await;
    let full = reply_truncated(&mut peer).await.to_string();
    let blob = blob_request(&mut peer, 0).await;
    peer.answer(&blob, json!({"id":41,"data":full,"total":full.len(),"eof":true})).await;
    reply(&mut peer, "session.view", view()).await;
    let AppMsg::Ports(Reply::Prepared { result: Ok((_, row, _)), .. }) = inbox.messages.recv().await.unwrap() else {
        panic!("the selected listener should survive its recheck")
    };
    assert_eq!(row.address, "127.0.0.1");
    key(&mut app, KeyCode::Esc);
    no_request(&mut peer).await;
}

#[tokio::test]
async fn dismissed_picker_stops_paging_and_a_failed_page_keeps_the_new_prefix() {
    let (mut app, mut inbox, mut peer) = fixture().await;
    let full = begin_truncated(&mut app, &mut peer).await.to_string();
    let old = blob_request(&mut peer, 0).await;
    paint(&mut app);
    key(&mut app, KeyCode::Esc);
    let full_again = begin_truncated(&mut app, &mut peer).await.to_string();
    let first = blob_request(&mut peer, 0).await;
    peer.answer(&first, json!({"id":41,"data":&full_again[..1],"total":full_again.len(),"eof":false})).await;
    let last = blob_request(&mut peer, 1).await;
    peer.send(json!({"type":"response","id":last["id"],"error":{"code":"not_found","message":"expired"}})).await;
    app.on_msg(inbox.messages.recv().await.unwrap());
    peer.answer(&old, json!({"id":41,"data":&full[..1],"total":full.len(),"eof":false})).await;
    let list = picker(&app).inventory.as_ref().unwrap();
    assert_eq!(list.listeners.len(), 1);
    assert!(list.message.unwrap().contains("incomplete"));
    no_request(&mut peer).await;
}

#[tokio::test]
async fn failed_recheck_of_a_listener_beyond_the_prefix_does_not_imply_it_changed() {
    let (mut app, mut inbox, mut peer) = fixture().await;
    open(&mut app, &mut inbox, &mut peer).await;
    key(&mut app, KeyCode::Down);
    key(&mut app, KeyCode::Enter);
    reply(&mut peer, "block_creator.list", json!({"creators":[{"flavors":[{"flavor":tunnel::DIAL}]}]})).await;
    reply_truncated(&mut peer).await;
    let blob = blob_request(&mut peer, 0).await;
    peer.send(json!({"type":"response","id":blob["id"],"error":{"code":"not_found","message":"expired"}})).await;
    app.on_msg(inbox.messages.recv().await.unwrap());
    assert_eq!(picker(&app).message.as_deref(), Some("Listener list may be incomplete. Reopen listeners to refresh."));
    no_request(&mut peer).await;
}

#[tokio::test]
async fn a_different_process_on_the_selected_address_cannot_be_forwarded() {
    let (mut app, mut inbox, mut peer) = fixture().await;
    open(&mut app, &mut inbox, &mut peer).await;
    key(&mut app, KeyCode::Enter);
    reply(&mut peer, "block_creator.list", json!({"creators":[{"flavors":[{"flavor":tunnel::DIAL}]}]})).await;
    reply(&mut peer, PORTS, inventory(2)).await;
    app.on_msg(inbox.messages.recv().await.unwrap());
    assert_eq!(picker(&app).message.as_deref(), Some("Listener changed. Reopen listeners to refresh."));
    no_request(&mut peer).await;
}

#[tokio::test]
async fn cancelled_create_closes_its_acknowledged_block_without_activating_it() {
    let (mut app, mut inbox, mut peer) = fixture().await;
    open(&mut app, &mut inbox, &mut peer).await;
    key(&mut app, KeyCode::Enter);
    reply(&mut peer, "block_creator.list", json!({"creators":[{"flavors":[{"flavor":tunnel::DIAL}]}]})).await;
    reply(&mut peer, PORTS, inventory(1)).await;
    reply(&mut peer, "session.view", view()).await;
    app.on_msg(inbox.messages.recv().await.unwrap());
    let create = peer.next().await;
    assert_eq!(create["method"], "session.new_block");
    assert_eq!(create["payload"]["options"]["host"], "fe80::1%3");
    // Both keys can arrive stamped with the same frame before Tab repaints.
    key(&mut app, KeyCode::Tab);
    key(&mut app, KeyCode::Esc);
    assert!(app.overlay.is_none());
    peer.answer(&create, json!({"block_id":"dial"})).await;
    let result = app.forwarding.next().await;
    app.forward_started(result);
    let close = reply(&mut peer, "block.close", json!({})).await;
    assert_eq!(close["payload"]["block_id"], "dial");
    assert!(app.forwarding.active.is_empty());
    no_request(&mut peer).await;
}

#[tokio::test]
async fn queued_enter_cannot_act_on_a_different_picker_tab() {
    let (mut app, mut inbox, mut peer) = fixture().await;
    open(&mut app, &mut inbox, &mut peer).await;
    let old = app.display.target();
    key(&mut app, KeyCode::Tab);
    paint(&mut app);
    key(&mut app, KeyCode::Tab);
    paint(&mut app);
    app.on_input(Received {
        workspace: app.display.workspace(),
        target: old,
        input: Input::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), KeyInfo::default()),
    });
    no_request(&mut peer).await;
}
