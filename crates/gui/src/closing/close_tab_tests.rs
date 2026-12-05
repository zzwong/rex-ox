use std::time::Duration;

use futures::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::{net::TcpListener, sync::mpsc, time::timeout};
use tokio_tungstenite::tungstenite::Message;

use super::{CloseOthers, UndoableClose};
use crate::{
    attachments::Attachments,
    workspace::{
        Msg,
        tests::{TestPeer, connect_test_peer},
    },
};

const SESSION: &str = "work";
const TAB: &str = "original";
const PANE: &str = "shell";

#[derive(Clone, Copy)]
enum CloseTarget {
    Tab,
    Pane,
}

impl CloseTarget {
    fn request(self) -> (&'static str, Value) {
        match self {
            Self::Tab => ("session.close_window", json!({"session_id":SESSION, "window_id":TAB})),
            Self::Pane => ("block.close", json!({"session_id":SESSION, "block_id":PANE})),
        }
    }
}

fn tab(id: &str, block: &str) -> Value {
    json!({"window_id":id, "layers":[{"blocks":[{"block_id":block}]}]})
}

#[derive(Clone, Copy)]
enum BetweenReads {
    Nothing,
    FloatingBlock,
    DetachedBlock,
    BlockInAnotherTab,
    PeerTab,
    NewerRevision,
    Refusal(&'static str),
    UnansweredInventory,
    WrongBlock,
    NoOtherSession,
}

async fn next_request(peer: &mut TestPeer, wait: Duration) -> Value {
    timeout(wait, async {
        loop {
            match peer.next().await.unwrap().unwrap() {
                Message::Text(text) => return serde_json::from_str(&text).unwrap(),
                Message::Ping(_) | Message::Pong(_) => (),
                other => panic!("expected a close request, got {other:?}"),
            }
        }
    })
    .await
    .expect("close transcript did not advance")
}

#[tokio::test]
async fn bulk_close_rechecks_the_keeper_on_the_ordered_worker() {
    for keeper in [None, Some("keeper-pane".to_owned())] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (ctl, _events, mut peer) = connect_test_peer(&listener).await;
        let connection = ctl.connection();
        let attachments = Attachments::new(ctl.clone(), connection, SESSION.into());
        let (replies, mut results) = mpsc::unbounded_channel();
        let (keep, victim, windows) = if keeper.is_some() {
            // A peer moved the pane to keep. Its prior tab still has the victim.
            (TAB, PANE, vec![tab(TAB, PANE), tab("elsewhere", "keeper-pane")])
        } else {
            ("vanished", TAB, vec![tab(TAB, PANE)])
        };
        let close = UndoableClose::other(CloseOthers { tab: keep.into(), pane: keeper }, SESSION, victim, connection);
        let worker = tokio::spawn(async move { close.run(&replies, &attachments).await });
        let call = next_request(&mut peer, Duration::from_secs(2)).await;
        assert_eq!(call["method"], "session.attach");
        peer.send(Message::text(
            json!({"type":"response", "id":call["id"], "payload":{
                "view":{"session_id":SESSION, "revision":3, "active_window_id":TAB, "windows":windows}
            }})
            .to_string(),
        ))
        .await
        .unwrap();
        timeout(Duration::from_secs(2), worker).await.unwrap().unwrap();
        assert!(matches!(results.try_recv(), Ok(Msg::Status(error)) if error.contains("no longer in place")));
        assert!(timeout(Duration::from_millis(100), peer.next()).await.is_err(), "no close or destroy can be sent");
        ctl.close();
    }
}

async fn last_tab_close(change: BetweenReads) {
    last_close(CloseTarget::Tab, change).await;
}

async fn last_close(close_target: CloseTarget, change: BetweenReads) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (ctl, _events, mut peer) = connect_test_peer(&listener).await;
    let ctl = if matches!(change, BetweenReads::UnansweredInventory) { ctl.with_short_reply_deadline() } else { ctl };
    let connection = ctl.connection();
    let attachments = Attachments::new(ctl.clone(), connection, SESSION.into());
    let (replies, mut results) = mpsc::unbounded_channel();
    let (close_method, close_payload) = close_target.request();
    let close = UndoableClose::new(close_method, close_payload.clone(), connection);
    let worker = tokio::spawn(async move { close.run(&replies, &attachments).await });
    let mut shown = json!({"session_id":SESSION, "revision":5, "windows":[tab(TAB, PANE)]});
    let mut blocks = vec![json!({"block_id":PANE, "placement":"placed", "window_id":TAB})];
    match change {
        BetweenReads::FloatingBlock => {
            shown["windows"][0]["layers"]
                .as_array_mut()
                .unwrap()
                .push(json!({"kind":"floating", "blocks":[{"block_id":"float"}]}));
            // The window ID identifies the tab even if Rex reports another placement value.
            blocks.push(json!({"block_id":"float", "placement":"floating", "window_id":TAB}));
        }
        BetweenReads::DetachedBlock => blocks.push(json!({"block_id":"helper", "placement":"detached"})),
        BetweenReads::BlockInAnotherTab => {
            blocks.push(json!({"block_id":"peer-shell", "placement":"placed", "window_id":"new"}));
        }
        BetweenReads::WrongBlock => blocks[0]["block_id"] = json!("replacement"),
        _ => (),
    }
    let mut fresh = shown.clone();
    if matches!(change, BetweenReads::PeerTab | BetweenReads::NewerRevision) {
        fresh["revision"] = json!(6);
    }
    if matches!(change, BetweenReads::PeerTab) {
        fresh["windows"].as_array_mut().unwrap().push(tab("new", "peer-shell"));
    }
    let destroy = matches!(change, BetweenReads::Nothing | BetweenReads::FloatingBlock);
    let mut methods = Vec::new();
    let mut wait = Duration::from_secs(5);
    loop {
        let call = next_request(&mut peer, wait).await;
        assert_eq!(call["type"], "request");
        let method = call["method"].as_str().unwrap();
        assert!(!methods.iter().any(|seen| seen == method), "unexpected repeat: {method}");
        methods.push(method.to_owned());
        let target = json!({"session_id":SESSION});
        let payload = match method {
            "session.attach" => {
                assert_eq!(call["payload"], target);
                json!({"view":shown})
            }
            "session.list" => {
                assert_eq!(call["payload"], json!({}));
                if matches!(change, BetweenReads::NoOtherSession) {
                    json!({"sessions":[target]})
                } else {
                    json!({"sessions":[target, {"session_id":"standby"}]})
                }
            }
            "session.list_blocks" => {
                assert_eq!(call["payload"], target);
                if matches!(change, BetweenReads::UnansweredInventory) {
                    wait = Duration::from_secs(3);
                    continue;
                }
                json!({"blocks":blocks})
            }
            "session.view" => {
                assert_eq!(call["payload"], target);
                fresh.clone()
            }
            "session.destroy" | "session.close_window" | "block.close" => {
                if destroy {
                    assert_eq!(method, "session.destroy");
                    assert_eq!(call["payload"], json!({"session_id":SESSION, "undoable":true}));
                } else {
                    assert_eq!(method, close_method, "must not destroy the session");
                    let mut expected = close_payload.clone();
                    expected["undoable"] = json!(true);
                    assert_eq!(call["payload"], expected);
                }
                // A newer close reply must not schedule a second attempt to destroy the session.
                json!({"revision":7})
            }
            _ => panic!("unexpected request: {call}"),
        };
        let response = if matches!(change, BetweenReads::Refusal(failed) if failed == method) {
            json!({"type":"response", "id":call["id"], "error":{"code":"conflict", "message":"read refused"}})
        } else {
            json!({"type":"response", "id":call["id"], "payload":payload})
        };
        peer.send(Message::text(response.to_string())).await.unwrap();
        if method == "session.destroy" || method == close_method {
            break;
        }
    }
    timeout(Duration::from_secs(1), worker).await.expect("unexpected requests after the close").unwrap();
    if destroy {
        assert!(matches!(results.try_recv().unwrap(), Msg::SessionEnding { session, .. } if session == SESSION));
    }
    assert!(results.try_recv().is_err());
    ctl.close();

    let mut expected = vec!["session.attach", "session.list"];
    if !matches!(change, BetweenReads::NoOtherSession) {
        expected.push("session.list_blocks");
        if !matches!(
            change,
            BetweenReads::DetachedBlock
                | BetweenReads::BlockInAnotherTab
                | BetweenReads::Refusal("session.list_blocks")
                | BetweenReads::UnansweredInventory
                | BetweenReads::WrongBlock
        ) {
            expected.push("session.view");
        }
    }
    expected.push(if destroy { "session.destroy" } else { close_method });
    assert_eq!(methods, expected);
}

#[tokio::test]
async fn last_tab_alone_ends_the_session_undoably() {
    last_tab_close(BetweenReads::Nothing).await;
}

#[tokio::test]
async fn a_float_in_the_last_tab_is_part_of_the_undoable_close() {
    last_tab_close(BetweenReads::FloatingBlock).await;
}

#[tokio::test]
async fn a_block_in_another_tab_keeps_the_session() {
    last_tab_close(BetweenReads::BlockInAnotherTab).await;
}

#[tokio::test]
async fn a_detached_block_keeps_the_session() {
    last_tab_close(BetweenReads::DetachedBlock).await;
}

#[tokio::test]
async fn a_peer_tab_added_before_the_final_view_keeps_the_session() {
    last_tab_close(BetweenReads::PeerTab).await;
}

#[tokio::test]
async fn a_new_revision_keeps_the_session_even_with_the_same_tab() {
    last_tab_close(BetweenReads::NewerRevision).await;
}

#[tokio::test]
async fn a_refused_lookup_only_closes_the_tab() {
    for method in ["session.list_blocks", "session.view"] {
        last_tab_close(BetweenReads::Refusal(method)).await;
    }
}

#[tokio::test]
async fn an_unanswered_inventory_only_closes_the_tab() {
    last_tab_close(BetweenReads::UnansweredInventory).await;
}

#[tokio::test]
async fn last_pane_alone_ends_the_session_undoably() {
    last_close(CloseTarget::Pane, BetweenReads::Nothing).await;
}

#[tokio::test]
async fn a_detached_sibling_only_closes_the_addressed_pane() {
    last_close(CloseTarget::Pane, BetweenReads::DetachedBlock).await;
}

#[tokio::test]
async fn a_detached_target_still_gets_one_undoable_pane_close() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (ctl, _events, mut peer) = connect_test_peer(&listener).await;
    let connection = ctl.connection();
    let attachments = Attachments::new(ctl.clone(), connection, SESSION.into());
    let (replies, mut results) = mpsc::unbounded_channel();
    let (method, payload) = CloseTarget::Pane.request();
    let close = UndoableClose::new(method, payload, connection);
    let mut worker = tokio::spawn(async move { close.run(&replies, &attachments).await });

    let attach = next_request(&mut peer, Duration::from_secs(2)).await;
    assert_eq!(attach["method"], "session.attach");
    // A peer detached PANE before Rex read this view. Only its sibling is placed.
    let view = json!({"session_id":SESSION, "revision":6, "windows":[tab(TAB, "sibling")]});
    peer.send(Message::text(json!({"type":"response", "id":attach["id"], "payload":{"view":view}}).to_string()))
        .await
        .unwrap();

    let call = tokio::select! {
        call = next_request(&mut peer, Duration::from_secs(2)) => call,
        _ = &mut worker => panic!("close finished without sending block.close for the detached pane"),
    };
    assert_eq!(call["method"], "block.close");
    assert_eq!(call["payload"], json!({"session_id":SESSION, "block_id":PANE, "undoable":true}));
    peer.send(Message::text(json!({"type":"response", "id":call["id"], "payload":{"revision":7}}).to_string()))
        .await
        .unwrap();
    assert!(!timeout(Duration::from_secs(2), worker).await.unwrap().unwrap());
    assert!(results.try_recv().is_err());
    assert!(timeout(Duration::from_millis(100), peer.next()).await.is_err(), "no further close can be sent");
    ctl.close();
}

#[tokio::test]
async fn a_changed_view_only_closes_the_addressed_pane() {
    last_close(CloseTarget::Pane, BetweenReads::NewerRevision).await;
}

#[tokio::test]
async fn an_unanswered_inventory_only_closes_the_addressed_pane() {
    last_close(CloseTarget::Pane, BetweenReads::UnansweredInventory).await;
}

#[tokio::test]
async fn a_different_sole_block_in_inventory_does_not_end_the_session() {
    last_close(CloseTarget::Pane, BetweenReads::WrongBlock).await;
}

#[tokio::test]
async fn closing_the_last_pane_in_the_only_session_keeps_the_session() {
    last_close(CloseTarget::Pane, BetweenReads::NoOtherSession).await;
}
