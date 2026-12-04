use super::*;
use crate::app::{test_peer::Peer, tests::no_request};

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
