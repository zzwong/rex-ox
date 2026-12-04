use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use tokio::{
    net::{UnixListener, UnixStream},
    sync::mpsc,
    time::timeout,
};
use tokio_tungstenite::{WebSocketStream, accept_hdr_async, tungstenite::Message};

use super::*;
use crate::{
    control::{
        Event,
        tests::{select_protocol, welcome},
    },
    fs_transfer::{Block, Target, TransferCommit},
    session::create::is_create_unconfirmed,
    test_socket::SocketDir,
};

const INSTANCE: &str = "original-instance";
const SESSION: &str = "session:original";
const BLOCK: &str = "block:acknowledged";
const WAIT: Duration = Duration::from_secs(4);

type Peer = WebSocketStream<UnixStream>;

async fn accept(listener: &UnixListener, resumed: bool) -> Peer {
    let (conn, _) = timeout(WAIT, listener.accept()).await.unwrap().unwrap();
    let mut peer = accept_hdr_async(conn, select_protocol).await.unwrap();
    peer.next().await.unwrap().unwrap();
    peer.send(Message::text(welcome(24, 0, 24, "token", resumed).to_string())).await.unwrap();
    peer
}

async fn back(listener: &UnixListener, events: &mut mpsc::UnboundedReceiver<Event>, resumed: bool, epoch: u64) -> Peer {
    assert!(matches!(timeout(WAIT, events.recv()).await.unwrap(), Some(Event::Lost(_))));
    let peer = accept(listener, resumed).await;
    assert!(matches!(timeout(WAIT, events.recv()).await.unwrap(),
        Some(Event::Back { resumed: r, connection }) if r == resumed && connection == epoch));
    peer
}

async fn request(peer: &mut Peer, method: &str, payload: Value) -> Value {
    let message = timeout(WAIT, peer.next()).await.unwrap().unwrap().unwrap();
    let request: Value = serde_json::from_str(message.to_text().unwrap()).unwrap();
    assert_eq!(request["method"], method);
    assert_eq!(request["payload"], payload);
    request["id"].clone()
}

async fn answer(peer: &mut Peer, id: Value, payload: Value) {
    peer.send(Message::text(json!({"type":"response", "id":id, "seq":1, "payload":payload}).to_string()))
        .await
        .unwrap();
}

async fn status(peer: &mut Peer, id: &str) {
    let call = request(peer, "server.status", json!({})).await;
    answer(peer, call, json!({"instance_id":id})).await;
}

async fn create(peer: &mut Peer) -> Value {
    status(peer, INSTANCE).await;
    request(
        peer,
        "session.new_block",
        json!({"session_id":SESSION, "flavor":FLAVOR, "options":{"working_dir":"/fixture"}}),
    )
    .await
}

async fn quiet(peer: &mut Peer) {
    let unexpected = timeout(Duration::from_millis(60), peer.next()).await;
    assert!(unexpected.is_err(), "unexpected cleanup request: {unexpected:?}");
}

async fn new_block(ctl: &Control, commit: &TransferCommit) -> Result<Block> {
    Block::new(
        &Target { ctl, connection: ctl.connection(), server: "", session: SESSION, working_dir: "/fixture" },
        commit,
    )
    .await
}

async fn acknowledged(ctl: &Control, peer: &mut Peer, commit: &TransferCommit) -> Block {
    let (block, ()) = tokio::join!(new_block(ctl, commit), async {
        let id = create(peer).await;
        answer(peer, id, json!({"block_id":BLOCK})).await;
    });
    block.unwrap()
}

#[tokio::test]
async fn late_recovery_uses_only_the_acknowledged_detached_block_and_never_replays_its_close() {
    let dir = SocketDir::new("s");
    let socket = dir.path().join("s");
    let listener = UnixListener::bind(&socket).unwrap();
    let (control, mut peer) = tokio::join!(Control::connect(socket.to_str().unwrap()), accept(&listener, false));
    let (ctl, mut events) = control.unwrap();
    let commit = TransferCommit::default();
    let block = acknowledged(&ctl, &mut peer, &commit).await;
    drop(peer);

    // A fresh client on the same server can recover after reattaching.
    let mut peer = back(&listener, &mut events, false, 2).await;
    reconnect_ready(&ctl, 2, ["session:other".into()]);
    drop(block);
    commit.block_cleanup().unwrap().wait().await;
    quiet(&mut peer).await;
    reconnect_ready(&ctl, 2, [SESSION.into()]);
    status(&mut peer, INSTANCE).await;
    let get = request(&mut peer, "session.list_blocks", json!({"session_id":SESSION})).await;
    answer(
        &mut peer,
        get,
        json!({"blocks":[
            {"block_id":"block:other-client", "flavor":FLAVOR, "placement":"detached"},
            {"block_id":BLOCK, "flavor":FLAVOR, "placement":"detached"}
        ]}),
    )
    .await;
    request(&mut peer, "block.close", json!({"session_id":SESSION, "block_id":BLOCK})).await;
    drop(peer);

    let mut peer = back(&listener, &mut events, true, 3).await;
    reconnect_ready(&ctl, 3, [SESSION.into()]);
    quiet(&mut peer).await;
}

#[tokio::test]
async fn replacement_and_non_detached_inventory_do_not_allow_a_close() {
    for (current, row) in [
        ("replacement-instance", json!({"block_id":BLOCK, "flavor":FLAVOR, "placement":"detached"})),
        (INSTANCE, json!({"block_id":BLOCK, "flavor":FLAVOR, "placement":"placed", "window_id":"window:other"})),
        (INSTANCE, json!({"block_id":BLOCK, "flavor":"com.superlogical.terminal.shell", "placement":"detached"})),
    ] {
        let dir = SocketDir::new("s");
        let socket = dir.path().join("s");
        let listener = UnixListener::bind(&socket).unwrap();
        let (control, mut peer) = tokio::join!(Control::connect(socket.to_str().unwrap()), accept(&listener, false));
        let (ctl, mut events) = control.unwrap();
        let commit = TransferCommit::default();
        let block = acknowledged(&ctl, &mut peer, &commit).await;
        drop(peer);

        let mut peer = back(&listener, &mut events, true, 2).await;
        reconnect_ready(&ctl, 2, [SESSION.into()]);
        drop(block);
        commit.block_cleanup().unwrap().wait().await;
        status(&mut peer, current).await;
        if current == INSTANCE {
            let get = request(&mut peer, "session.list_blocks", json!({"session_id":SESSION})).await;
            answer(&mut peer, get, json!({"blocks":[row]})).await;
        }
        quiet(&mut peer).await;
    }
}

#[tokio::test]
async fn a_timed_out_original_close_is_never_replayed() {
    let dir = SocketDir::new("s");
    let socket = dir.path().join("s");
    let listener = UnixListener::bind(&socket).unwrap();
    let (control, mut peer) = tokio::join!(Control::connect(socket.to_str().unwrap()), accept(&listener, false));
    let (mut ctl, mut events) = control.unwrap();
    ctl.answer_within = Duration::from_millis(100);
    let commit = TransferCommit::default();
    let block = acknowledged(&ctl, &mut peer, &commit).await;
    drop(block);
    let close = commit.block_cleanup().unwrap();
    tokio::join!(close.wait(), request(&mut peer, "block.close", json!({"session_id":SESSION, "block_id":BLOCK})));
    drop(peer);

    let mut peer = back(&listener, &mut events, true, 2).await;
    reconnect_ready(&ctl, 2, [SESSION.into()]);
    quiet(&mut peer).await;
}

#[tokio::test]
async fn an_unconfirmed_create_does_not_authorize_cleanup_of_an_inventory_match() {
    let dir = SocketDir::new("s");
    let socket = dir.path().join("s");
    let listener = UnixListener::bind(&socket).unwrap();
    let (control, mut peer) = tokio::join!(Control::connect(socket.to_str().unwrap()), accept(&listener, false));
    let (ctl, mut events) = control.unwrap();
    let commit = TransferCommit::default();
    let (result, ()) = tokio::join!(new_block(&ctl, &commit), async move {
        create(&mut peer).await;
    });
    assert!(result.is_err_and(|e| is_create_unconfirmed(&e)));
    assert!(commit.block_id().is_none());

    let mut peer = back(&listener, &mut events, true, 2).await;
    reconnect_ready(&ctl, 2, [SESSION.into()]);
    // The creation path may refresh inventory for awareness of a lost reply.
    let get = request(&mut peer, "session.list_blocks", json!({"session_id":SESSION})).await;
    answer(&mut peer, get, json!({"blocks":[{"block_id":BLOCK, "flavor":FLAVOR, "placement":"detached"}]})).await;
    quiet(&mut peer).await;
}
