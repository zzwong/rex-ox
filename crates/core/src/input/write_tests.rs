use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use tokio::sync::oneshot;
use tokio_tungstenite::tungstenite::Message;

use super::tests::{
    data, input, input_with_failures, nothing_more, physical_press, refuse_key, released, settled, typed,
};
use super::*;
use crate::control::{
    Event,
    tests::{answer, next_request, select_protocol, serve_one, until_closed, welcome},
};

#[tokio::test]
async fn bytes_typed_while_a_write_is_out_wait_for_its_answer_and_go_together() {
    let (endpoint, peer) = serve_one(|mut ws| async move {
        let first = next_request(&mut ws).await;
        assert_eq!(data(&first), "a");
        assert_eq!(next_request(&mut ws).await["method"], "session.view", "the first write waited");
        nothing_more(&mut ws).await;
        answer(&mut ws, &first, json!({})).await;
        let second = next_request(&mut ws).await;
        assert_eq!(data(&second), "bcd");
        answer(&mut ws, &second, json!({})).await;
        until_closed(ws).await;
    })
    .await;
    let (ctl, _events) = Control::connect(&endpoint).await.unwrap();
    let (input, mut reports) = input(&ctl);

    input.write("s", "b", b"a");
    ctl.send("session.view", json!({}));
    let mut receipts = [b"b", b"c", b"d"].map(|b| input.write_on_connection(ctl.connection(), "s", "b", b).unwrap());
    for receipt in &mut receipts {
        assert!(matches!(receipt.try_recv(), Err(oneshot::error::TryRecvError::Empty)));
    }
    settled(&input).await;
    for receipt in &mut receipts {
        assert_eq!(receipt.try_recv(), Ok(()));
    }
    assert!(reports.try_recv().is_err());
    ctl.close();
    peer.await.unwrap();
}

#[tokio::test]
async fn a_split_write_has_no_receipt_if_its_last_chunk_is_dropped() {
    let (refuse, ready) = oneshot::channel();
    let (endpoint, peer) = serve_one(|mut ws| async move {
        let first = next_request(&mut ws).await;
        assert!(data(&first).ends_with('x'));
        ready.await.unwrap();
        refuse_key(&mut ws, &first).await;
        assert!(matches!(ws.next().await.unwrap().unwrap(), Message::Close(_)));
    })
    .await;
    let (ctl, _events) = Control::connect(&endpoint).await.unwrap();
    let (input, mut reports) = input(&ctl);
    let budget = budget(&ctl, "s", "b").unwrap();
    let mut bytes = vec![b'x'; budget];
    bytes.push(b'y');
    let mut receipt = input.write_on_connection(ctl.connection(), "s", "b", &bytes).unwrap();
    assert!(matches!(receipt.try_recv(), Err(oneshot::error::TryRecvError::Empty)));
    refuse.send(()).unwrap();
    settled(&input).await;
    assert!(matches!(receipt.try_recv(), Err(oneshot::error::TryRecvError::Closed)));
    assert!(reports.try_recv().unwrap().contains("not found"));
    ctl.close();
    peer.await.unwrap();
}

#[tokio::test]
async fn each_block_keeps_its_order_when_answers_come_late_and_out_of_order() {
    let (endpoint, peer) = serve_one(|mut ws| async move {
        let a1 = next_request(&mut ws).await;
        let x = next_request(&mut ws).await;
        assert_eq!((data(&a1), data(&x)), ("1", "x"), "block b waited for block a");
        nothing_more(&mut ws).await;
        answer(&mut ws, &x, json!({})).await;
        let y = next_request(&mut ws).await;
        assert_eq!(data(&y), "y");
        answer(&mut ws, &y, json!({})).await;
        nothing_more(&mut ws).await;
        answer(&mut ws, &a1, json!({})).await;
        let a2 = next_request(&mut ws).await;
        assert_eq!(data(&a2), "23");
        answer(&mut ws, &a2, json!({})).await;
        until_closed(ws).await;
    })
    .await;
    let (ctl, _events) = Control::connect(&endpoint).await.unwrap();
    let (input, _reports) = input(&ctl);

    for (block, b) in [("a", "1"), ("b", "x"), ("a", "2"), ("b", "y"), ("a", "3")] {
        input.write("s", block, b.as_bytes());
    }
    settled(&input).await;
    ctl.close();
    peer.await.unwrap();
}

#[tokio::test]
async fn a_key_follows_the_write_before_it_and_a_write_follows_the_keys_before_it() {
    let (endpoint, peer) = serve_one(|mut ws| async move {
        let paste = next_request(&mut ws).await;
        assert_eq!(data(&paste), "paste");
        let elsewhere = next_request(&mut ws).await;
        assert_eq!(elsewhere["payload"]["key"]["text"], "k", "a key for another block waited");
        nothing_more(&mut ws).await;
        answer(&mut ws, &paste, json!({})).await;
        let x = next_request(&mut ws).await;
        let y = next_request(&mut ws).await;
        assert_eq!((&x["method"], &y["method"]), (&json!("client.key"), &json!("client.key")));
        assert_eq!((&x["payload"]["key"]["text"], &y["payload"]["key"]["text"]), (&json!("x"), &json!("y")));
        assert!(x["payload"].get("block_id").is_none());
        assert_eq!(y["payload"]["block_id"], "b");
        nothing_more(&mut ws).await;
        answer(&mut ws, &y, json!({})).await;
        nothing_more(&mut ws).await;
        answer(&mut ws, &x, json!({})).await;
        let z = next_request(&mut ws).await;
        assert_eq!(data(&z), "z");
        answer(&mut ws, &z, json!({})).await;
        answer(&mut ws, &elsewhere, json!({})).await;
        until_closed(ws).await;
    })
    .await;
    let (ctl, _events) = Control::connect(&endpoint).await.unwrap();
    let (input, _reports) = input(&ctl);

    input.write("s", "b", b"paste");
    input.key("s", Some("b"), typed('x'), &[]);
    input.key_to_block("s", "b", typed('y'));
    input.write("s", "b", b"z");
    input.key("s", Some("other"), typed('k'), &[]);
    settled(&input).await;
    ctl.close();
    peer.await.unwrap();
}

#[tokio::test]
async fn an_unanswered_write_drops_what_waits_behind_it_and_reports_once() {
    for observed in [false, true] {
        unanswered_write(observed).await;
    }
}

async fn unanswered_write(observed: bool) {
    let (endpoint, peer) = serve_one(|mut ws| async move {
        assert_eq!(data(&next_request(&mut ws).await), "a");
        // Neither is answered, and "b" and "c" are never sent.
        assert_eq!(data(&next_request(&mut ws).await), "d");
        let e = next_request(&mut ws).await;
        assert_eq!(data(&e), "e");
        answer(&mut ws, &e, json!({})).await;
        until_closed(ws).await;
    })
    .await;
    let (mut ctl, _events) = Control::connect(&endpoint).await.unwrap();
    ctl.answer_within = Duration::from_millis(100);
    let (input, mut reports, failures) = input_with_failures(&ctl, observed);

    let connection = ctl.connection();
    let mut first = input.write_on_connection(connection, "s", "b", b"a").unwrap();
    let lost = input.reserve_paste("s", "b", true).unwrap();
    let mut receipts = [b"b", b"c"].map(|b| input.write_on_connection(connection, "s", "b", b).unwrap());
    let told = tokio::time::timeout(Duration::from_secs(2), reports.recv()).await.unwrap().unwrap();
    assert!(told.contains("didn't answer") && told.contains("may still arrive"), "{told}");
    settled(&input).await;
    assert_eq!(first.try_recv(), Ok(()), "a was dispatched and might still arrive");
    for receipt in &mut receipts {
        assert!(matches!(receipt.try_recv(), Err(oneshot::error::TryRecvError::Closed)));
    }
    let fresh = input.reserve_paste("s", "b", false).unwrap();
    lost.fill("don't revive discarded input");
    fresh.fill("d");
    settled(&input).await;
    assert!(reports.try_recv().is_err(), "the same trouble was reported twice");
    input.write("s", "b", b"e");
    settled(&input).await;
    failures.check(if observed {
        &[InputFailure::Deadline, InputFailure::WaitingDiscarded, InputFailure::Deadline]
    } else {
        &[]
    });
    ctl.close();
    peer.await.unwrap();
}

#[tokio::test]
async fn a_reserved_write_receipt_distinguishes_an_unanswered_write_from_a_discarded_one() {
    let (endpoint, peer) = serve_one(|mut ws| async move {
        assert_eq!(data(&next_request(&mut ws).await), "first");
        assert!(matches!(ws.next().await.unwrap().unwrap(), Message::Close(_)));
    })
    .await;
    let (mut ctl, _events) = Control::connect(&endpoint).await.unwrap();
    ctl.answer_within = Duration::from_millis(100);
    let (input, mut reports, failures) = input_with_failures(&ctl, true);
    let first = input.reserve_paste("s", "b", false).unwrap();
    let second = input.reserve_paste("s", "b", false).unwrap();
    let mut discarded = second.fill_with_receipt("discarded").unwrap();
    assert!(matches!(discarded.try_recv(), Err(oneshot::error::TryRecvError::Empty)));
    let dispatched = first.fill_with_receipt("first").unwrap();
    assert_eq!(tokio::time::timeout(Duration::from_secs(2), dispatched).await.unwrap(), Ok(()));
    assert!(tokio::time::timeout(Duration::from_secs(2), discarded).await.unwrap().is_err());
    assert!(reports.recv().await.unwrap().contains("may still arrive"));
    failures.check(&[InputFailure::Deadline, InputFailure::WaitingDiscarded]);
    ctl.close();
    peer.await.unwrap();
}

#[tokio::test]
async fn input_waiting_when_the_connection_drops_is_never_sent_after_reconnecting() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let peer = tokio::spawn(async move {
        for round in 0..2 {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_hdr_async(stream, select_protocol).await.unwrap();
            ws.next().await.unwrap().unwrap();
            let w = welcome(crate::control::API_REVISION, 0, crate::control::API_REVISION, "token", true);
            ws.send(Message::text(w.to_string())).await.unwrap();
            if round == 0 {
                let press = next_request(&mut ws).await;
                assert_eq!(press["payload"]["key"], typed('p'));
                answer(&mut ws, &press, json!({})).await;
                assert_eq!(data(&next_request(&mut ws).await), "a");
                // Dropped without an answer.
                continue;
            }
            let c = next_request(&mut ws).await;
            assert_eq!(data(&c), "c", "input from before the reconnect was sent");
            answer(&mut ws, &c, json!({})).await;
            assert!(matches!(ws.next().await.unwrap().unwrap(), Message::Close(_)));
        }
    });
    let (ctl, mut events) = Control::connect(&endpoint).await.unwrap();
    let (input, mut reports, failures) = input_with_failures(&ctl, true);

    let accepted_release = physical_press(&input, 'p');
    settled(&input).await;
    let reserved = input.reserve_paste("s", "idle", true).unwrap();
    input.write("s", "idle", b"waiting behind the reservation");
    input.write("s", "b", b"a");
    input.write("s", "b", b"b");
    physical_press(&input, 'x').release(released('x'));
    let late_release = physical_press(&input, 'y');
    assert!(matches!(events.recv().await, Some(Event::Lost(_))));
    assert!(matches!(events.recv().await, Some(Event::Back { .. })));
    assert!(reports.recv().await.unwrap().contains("lost the connection"));
    reserved.fill("text read on the old connection");
    settled(&input).await;
    late_release.release(released('y'));
    accepted_release.release(released('p'));
    input.write("s", "b", b"c");
    settled(&input).await;
    failures.check(&[
        InputFailure::ReplyLost,
        InputFailure::WaitingDiscarded,
        InputFailure::NotSubmitted,
        InputFailure::WaitingDiscarded,
    ]);
    ctl.close();
    peer.await.unwrap();
}

#[tokio::test]
async fn joined_bytes_fit_the_message_limit_and_keep_characters_whole() {
    // Three 400 KB chunks, two of which fit the fixture's 1 MiB limit
    // together, then one longer than the limit by itself.
    let chunk = "é".repeat(200_000);
    let long = "日".repeat(400_000);
    let expected = format!("a{chunk}{chunk}{chunk}{long}");
    let (endpoint, peer) = serve_one(move |mut ws| async move {
        let mut got = String::new();
        let mut sizes = Vec::new();
        while got.len() < expected.len() {
            let r = next_request(&mut ws).await;
            assert!(r.to_string().len() <= 1_048_576);
            got.push_str(data(&r));
            sizes.push(data(&r).len());
            answer(&mut ws, &r, json!({})).await;
        }
        assert_eq!(got, expected);
        assert_eq!(sizes[..3], [1, 800_000, 400_000]);
        assert_eq!(sizes.len(), 5);
        until_closed(ws).await;
    })
    .await;
    let (ctl, _events) = Control::connect(&endpoint).await.unwrap();
    let (input, _reports) = input(&ctl);

    input.write("s", "b", b"a");
    for _ in 0..3 {
        input.write("s", "b", chunk.as_bytes());
    }
    input.write("s", "b", long.as_bytes());
    settled(&input).await;
    ctl.close();
    peer.await.unwrap();
}

#[tokio::test]
async fn input_past_the_bound_is_dropped_whole_and_reported() {
    for observed in [false, true] {
        input_past_bound(observed).await;
    }
}

async fn input_past_bound(observed: bool) {
    // The queue counts bytes. Four-byte characters keep the same pressure
    // on the lane with fewer iterations through the text splitter.
    let big = "🦀".repeat((10 << 20) / "🦀".len()).into_bytes();
    let want = 1 + big.len() + 1;
    let (endpoint, peer) = serve_one(move |mut ws| async move {
        let mut got = 0;
        while got < want {
            let r = next_request(&mut ws).await;
            got += data(&r).len();
            answer(&mut ws, &r, json!({})).await;
        }
        assert_eq!(got, want);
        while let Some(Ok(m)) = ws.next().await {
            assert!(!m.is_text(), "more was sent: {m:?}");
        }
    })
    .await;
    let (ctl, _events) = Control::connect(&endpoint).await.unwrap();
    let (input, mut reports, failures) = input_with_failures(&ctl, observed);

    let connection = ctl.connection();
    assert!(input.write_on_connection(connection, "s", "b", b"a").is_some());
    assert!(input.write_on_connection(connection, "s", "b", &big).is_some());
    assert!(input.write_on_connection(connection, "s", "b", &big).is_none());
    assert!(reports.try_recv().unwrap().contains("too far behind"));
    assert!(input.write_on_connection(connection, "s", "b", &big).is_none());
    assert!(input.write_on_connection(connection, "s", "b", b"z").is_some());
    settled(&input).await;
    input.close();
    assert!(input.write_on_connection(connection, "s", "b", b"closed").is_none());
    assert!(reports.try_recv().is_err(), "overflow still has one toast");
    failures.check(if observed { &[InputFailure::NotSubmitted, InputFailure::NotSubmitted] } else { &[] });
    ctl.close();
    peer.await.unwrap();
}
