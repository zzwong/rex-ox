use tokio::sync::oneshot;

use super::tests::{data, input, input_with_failures, nothing_more, settled, typed};
use super::*;
use crate::control::tests::{answer, next_request, serve_one, until_closed};

#[tokio::test]
async fn input_for_an_unavailable_block_is_discarded_and_not_sent_on_its_recovery() {
    let (endpoint, peer) = serve_one(|mut ws| async move {
        let first = next_request(&mut ws).await;
        assert_eq!((first["payload"]["block_id"].as_str(), data(&first)), (Some("b"), "a"));
        let beside = next_request(&mut ws).await;
        assert_eq!((beside["payload"]["block_id"].as_str(), data(&beside)), (Some("other"), "o"));
        nothing_more(&mut ws).await;
        answer(&mut ws, &first, json!({})).await;
        answer(&mut ws, &beside, json!({})).await;
        let after = next_request(&mut ws).await;
        assert_eq!((after["payload"]["block_id"].as_str(), data(&after)), (Some("b"), "z"));
        answer(&mut ws, &after, json!({})).await;
        until_closed(ws).await;
    })
    .await;
    let (ctl, _events) = Control::connect(&endpoint).await.unwrap();
    let (input, failures) = {
        let (input, reports, failures) = input_with_failures(&ctl, true);
        drop(reports);
        (input, failures)
    };
    let connection = ctl.connection();
    input.write("s", "b", b"a");
    let mut waiting = input.write_on_connection(connection, "s", "b", b"x").unwrap();
    let paste = input.reserve_paste("s", "b", false).unwrap();
    input.set_unavailable(connection, BTreeSet::from(["b".to_owned()]), None);
    assert!(matches!(waiting.try_recv(), Err(oneshot::error::TryRecvError::Closed)), "queued input is dropped");
    input.write("s", "b", b"y");
    input.key_to_block("s", "b", typed('k'));
    assert!(input.addressed_key_after_focus(connection, "s", "b", typed('m')).is_none());
    assert!(input.reserve_paste("s", "b", false).is_none());
    input.write("s", "other", b"o");
    settled(&input).await;
    input.set_unavailable(connection, BTreeSet::new(), None);
    assert!(!paste.fill("stale"));
    input.write("s", "b", b"z");
    settled(&input).await;
    failures.check(&[]);
    ctl.close();
    peer.await.unwrap();
}

#[tokio::test]
async fn unaddressed_keys_to_an_unavailable_focused_block_are_discarded() {
    let (endpoint, peer) = serve_one(|mut ws| async move {
        let key = next_request(&mut ws).await;
        assert_eq!(key["method"], "client.key");
        assert!(key["payload"]["block_id"].is_null());
        assert_eq!(key["payload"]["key"]["text"].as_str(), Some("o"));
        answer(&mut ws, &key, json!({})).await;
        until_closed(ws).await;
    })
    .await;
    let (ctl, _events) = Control::connect(&endpoint).await.unwrap();
    let (input, _reports) = input(&ctl);
    let connection = ctl.connection();
    input.set_unavailable(connection, BTreeSet::from(["b".to_owned()]), Some((connection, "s", Some("b"))));
    let _ = input.key_after_focus(connection, "s", typed('x'), &[], None, false);
    // Moving server focus to an available block lets unaddressed keys through.
    input.set_unavailable(connection, BTreeSet::from(["b".to_owned()]), Some((connection, "s", Some("o"))));
    let _ = input.key_after_focus(connection, "s", typed('o'), &[], None, false);
    settled(&input).await;
    ctl.close();
    peer.await.unwrap();
}

#[tokio::test]
async fn an_unavailable_block_on_another_connection_does_not_stop_input() {
    let (endpoint, peer) = serve_one(|mut ws| async move {
        let first = next_request(&mut ws).await;
        assert_eq!(data(&first), "a");
        answer(&mut ws, &first, json!({})).await;
        until_closed(ws).await;
    })
    .await;
    let (ctl, _events) = Control::connect(&endpoint).await.unwrap();
    let (input, _reports) = input(&ctl);
    input.set_unavailable(ctl.connection() + 1, BTreeSet::from(["b".to_owned()]), None);
    input.write("s", "b", b"a");
    settled(&input).await;
    ctl.close();
    peer.await.unwrap();
}
