use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use tokio::sync::oneshot;
use tokio_tungstenite::tungstenite::Message;

use super::tests::{data, input, input_with_failures, nothing_more, physical_press, released, settled, typed};
use super::*;
use crate::control::tests::{answer, next_request, serve_one, until_closed};

#[tokio::test]
async fn a_paste_keeps_its_place_and_nothing_lands_between_its_pieces() {
    // Over the fixture server's 1 MiB limit, so it takes two pieces.
    let text = "é".repeat(600_000);
    let expected = format!("\x1b[200~{text}\x1b[201~\r");
    let (endpoint, peer) = serve_one(move |mut ws| async move {
        let first = next_request(&mut ws).await;
        let view = next_request(&mut ws).await;
        assert_eq!(view["method"], "session.view", "the paste didn't go before a request sent after it");
        nothing_more(&mut ws).await;
        answer(&mut ws, &first, json!({})).await;
        let second = next_request(&mut ws).await;
        nothing_more(&mut ws).await;
        answer(&mut ws, &second, json!({})).await;
        let key = next_request(&mut ws).await;
        assert_eq!(key["method"], "client.key");
        answer(&mut ws, &key, json!({})).await;
        let got = format!("{}{}", data(&first), data(&second));
        assert_eq!(got, expected);
        assert_eq!(got.matches("\x1b[200~").count(), 1);
        assert_eq!(got.matches("\x1b[201~").count(), 1);
        until_closed(ws).await;
    })
    .await;
    let (ctl, _events) = Control::connect(&endpoint).await.unwrap();
    let (input, _reports) = input(&ctl);

    input.paste("s", "b", &text, true);
    ctl.send("session.view", json!({}));
    input.write("s", "b", b"\r");
    input.key("s", Some("b"), typed('x'), &[]);
    settled(&input).await;
    ctl.close();
    peer.await.unwrap();
}

#[tokio::test]
async fn a_view_change_reports_waiting_keys_once_and_keeps_the_addressed_paste() {
    let (endpoint, peer) = serve_one(|mut ws| async move {
        let write = next_request(&mut ws).await;
        assert_eq!(data(&write), "paste");
        answer(&mut ws, &write, json!({})).await;
        assert!(matches!(ws.next().await.unwrap().unwrap(), Message::Close(_)));
    })
    .await;
    let (ctl, _events) = Control::connect(&endpoint).await.unwrap();
    let (input, mut reports, failures) = input_with_failures(&ctl, true);
    let paste = input.reserve_paste("s", "b", false).unwrap();
    for c in ['x', 'y'] {
        input.key("s", Some("b"), typed(c), &[]);
    }
    input.invalidate_unaddressed_keys();
    input.invalidate_unaddressed_keys();
    assert!(reports.try_recv().unwrap().contains("Queued input"));
    paste.fill("paste");
    settled(&input).await;
    failures.check(&[InputFailure::WaitingDiscarded]);
    assert!(reports.try_recv().is_err());
    ctl.close();
    tokio::time::timeout(Duration::from_secs(5), peer).await.unwrap().unwrap();
}

#[tokio::test]
async fn a_reserved_paste_follows_earlier_input_and_finishes_before_enter() {
    let text = "é".repeat(600_000) + "\x1b[201~\n";
    let expected = format!("\x1b[200~{}\n\x1b[201~", "é".repeat(600_000));
    let (ready, wait) = oneshot::channel();
    let enter = crate::keys::RexKey::named("enter").to_json();
    let expected_enter = enter.clone();
    let (endpoint, peer) = serve_one(move |mut ws| async move {
        let earlier = next_request(&mut ws).await;
        assert_eq!(data(&earlier), "earlier");
        answer(&mut ws, &earlier, json!({})).await;
        nothing_more(&mut ws).await;
        ready.send(()).unwrap();

        let mut got = String::new();
        for _ in 0..2 {
            let piece = next_request(&mut ws).await;
            assert_eq!(piece["payload"]["session_id"], "s");
            assert_eq!(piece["payload"]["block_id"], "b");
            assert!(piece.to_string().len() <= 1_048_576);
            got.push_str(data(&piece));
            nothing_more(&mut ws).await;
            answer(&mut ws, &piece, json!({})).await;
        }
        assert_eq!(got, expected);
        let enter = next_request(&mut ws).await;
        assert_eq!(enter["payload"]["key"], expected_enter);
        assert!(enter["payload"].get("block_id").is_none());
        answer(&mut ws, &enter, json!({})).await;
        assert!(matches!(ws.next().await.unwrap().unwrap(), Message::Close(_)));
    })
    .await;
    let (ctl, _events) = Control::connect(&endpoint).await.unwrap();
    let (input, mut reports) = input(&ctl);
    input.write("s", "b", b"earlier");
    let paste = input.reserve_paste("s", "b", true).unwrap();
    input.key("s", Some("b"), enter, &[]);
    tokio::time::timeout(Duration::from_secs(5), wait).await.unwrap().unwrap();
    paste.fill(&text);
    settled(&input).await;
    assert!(reports.try_recv().is_err());
    ctl.close();
    tokio::time::timeout(Duration::from_secs(5), peer).await.unwrap().unwrap();
}

#[tokio::test]
async fn cancelling_a_reserved_paste_unblocks_later_paste_and_key_releases() {
    let (ready, wait) = oneshot::channel();
    let (endpoint, peer) = serve_one(move |mut ws| async move {
        let press = next_request(&mut ws).await;
        assert_eq!(press["payload"]["key"], typed('a'));
        assert!(press["payload"].get("block_id").is_none());
        answer(&mut ws, &press, json!({})).await;
        nothing_more(&mut ws).await;
        ready.send(()).unwrap();

        let paste = next_request(&mut ws).await;
        assert_eq!(data(&paste), "x\ry\r");
        nothing_more(&mut ws).await;
        answer(&mut ws, &paste, json!({})).await;
        for key in [released('a'), typed('a')] {
            let request = next_request(&mut ws).await;
            assert_eq!(request["payload"]["key"], key);
            assert!(request["payload"].get("block_id").is_none());
            answer(&mut ws, &request, json!({})).await;
        }
        assert!(matches!(ws.next().await.unwrap().unwrap(), Message::Close(_)));
    })
    .await;
    let (ctl, _events) = Control::connect(&endpoint).await.unwrap();
    let (input, mut reports) = input(&ctl);
    let hold = physical_press(&input, 'a');
    let cancelled = input.reserve_paste("s", "b", true).unwrap();
    let later = input.reserve_paste("s", "b", false).unwrap();
    hold.release(released('a'));
    let physical = PhysicalKey { code: u32::from('a'), pair_release: false };
    input.physical_key("s", "other", typed('a'), &[], physical, false);
    later.fill("x\r\ny\n");
    tokio::time::timeout(Duration::from_secs(5), wait).await.unwrap().unwrap();
    drop(cancelled);
    settled(&input).await;
    assert!(reports.try_recv().is_err());
    ctl.close();
    tokio::time::timeout(Duration::from_secs(5), peer).await.unwrap().unwrap();
}

#[tokio::test]
async fn the_first_reserved_paste_accepts_a_full_clipboard_with_enter_waiting_behind_it() {
    let (endpoint, peer) = serve_one(|mut ws| async move {
        let earlier = next_request(&mut ws).await;
        assert_eq!(data(&earlier), "before");
        answer(&mut ws, &earlier, json!({})).await;
        let mut received = 0;
        // The fixture's 1 MiB request limit leaves room for less than 1 MiB of paste per request.
        for index in 0..17 {
            let piece = next_request(&mut ws).await;
            assert_eq!(piece["method"], "block.method");
            let mut text = data(&piece);
            if index == 0 {
                text = text.strip_prefix("\x1b[200~").unwrap();
            } else if index == 16 {
                text = text.strip_suffix("\x1b[201~").unwrap();
            }
            assert!(text.bytes().all(|b| b == b'x'));
            received += text.len();
            answer(&mut ws, &piece, json!({})).await;
        }
        assert_eq!(received, MOST_QUEUED);
        let enter = next_request(&mut ws).await;
        assert_eq!(enter["method"], "client.key");
        assert!(enter["payload"].get("block_id").is_none());
        answer(&mut ws, &enter, json!({})).await;
        assert!(matches!(ws.next().await.unwrap().unwrap(), Message::Close(_)));
    })
    .await;
    let (ctl, _events) = Control::connect(&endpoint).await.unwrap();
    let (input, mut reports) = input(&ctl);
    input.write("s", "b", b"before");
    let paste = input.reserve_paste("s", "b", true).unwrap();
    input.key("s", Some("b"), crate::keys::RexKey::named("enter").to_json(), &[]);
    paste.fill(&"x".repeat(MOST_QUEUED));
    assert!(reports.try_recv().is_err());
    settled(&input).await;
    ctl.close();
    tokio::time::timeout(Duration::from_secs(5), peer).await.unwrap().unwrap();
}

#[tokio::test]
async fn a_later_reserved_paste_past_the_bound_is_dropped_whole_and_releases_the_lane() {
    let (endpoint, peer) = serve_one(|mut ws| async move {
        let write = next_request(&mut ws).await;
        assert_eq!(data(&write), "later");
        answer(&mut ws, &write, json!({})).await;
        assert!(matches!(ws.next().await.unwrap().unwrap(), Message::Close(_)));
    })
    .await;
    let (ctl, _events) = Control::connect(&endpoint).await.unwrap();
    let (input, mut reports) = input(&ctl);
    let first = input.reserve_paste("s", "b", true).unwrap();
    let paste = input.reserve_paste("s", "b", true).unwrap();
    drop(first);
    paste.fill(&"x".repeat(MOST_QUEUED));
    assert!(reports.try_recv().unwrap().contains("too far behind"));
    input.write("s", "b", b"later");
    settled(&input).await;
    assert!(reports.try_recv().is_err());
    ctl.close();
    tokio::time::timeout(Duration::from_secs(5), peer).await.unwrap().unwrap();
}

#[tokio::test]
async fn closing_input_discards_paste_reservations_and_what_waits_behind_them() {
    let (endpoint, peer) = serve_one(|mut ws| async move {
        assert!(matches!(ws.next().await.unwrap().unwrap(), Message::Close(_)));
    })
    .await;
    let (ctl, _events) = Control::connect(&endpoint).await.unwrap();
    let (input, mut reports) = input(&ctl);
    let paste = input.reserve_paste("s", "b", true).unwrap();
    input.write("s", "b", b"later");
    input.close();
    paste.fill("stale");
    assert!(input.reserve_paste("s", "b", true).is_none());
    settled(&input).await;
    assert!(reports.try_recv().is_err());
    ctl.close();
    tokio::time::timeout(Duration::from_secs(5), peer).await.unwrap().unwrap();
}

#[tokio::test]
async fn paste_completion_waits_for_the_last_write_and_resolves_when_dropped() {
    let (seen, observed) = oneshot::channel();
    let (release, wait) = oneshot::channel();
    let (endpoint, peer) = serve_one(move |mut ws| async move {
        let write = next_request(&mut ws).await;
        assert_eq!(data(&write), "paste");
        seen.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(5), wait).await.unwrap().unwrap();
        nothing_more(&mut ws).await;
        answer(&mut ws, &write, json!({})).await;
        assert!(matches!(ws.next().await.unwrap().unwrap(), Message::Close(_)));
    })
    .await;
    let (ctl, _events) = Control::connect(&endpoint).await.unwrap();
    let (terminal_input, _reports) = input(&ctl);
    let mut paste = terminal_input.reserve_paste("s", "b", false).unwrap();
    let mut completion = paste.completion();
    assert!(paste.fill("paste"));
    tokio::time::timeout(Duration::from_secs(5), observed).await.unwrap().unwrap();
    assert!(tokio::time::timeout(Duration::from_millis(50), &mut completion).await.is_err());
    release.send(()).unwrap();
    assert_eq!(tokio::time::timeout(Duration::from_secs(5), completion).await.unwrap(), Ok(PasteWrite::Acknowledged));
    ctl.close();
    tokio::time::timeout(Duration::from_secs(5), peer).await.unwrap().unwrap();

    let (endpoint, peer) = serve_one(|mut ws| async move {
        assert!(matches!(ws.next().await.unwrap().unwrap(), Message::Close(_)));
    })
    .await;
    let (ctl, _events) = Control::connect(&endpoint).await.unwrap();
    let (terminal_input, _reports) = input(&ctl);
    let mut paste = terminal_input.reserve_paste("s", "b", false).unwrap();
    let completion = paste.completion();
    drop(paste);
    assert!(tokio::time::timeout(Duration::from_secs(5), completion).await.unwrap().is_err());
    ctl.close();
    tokio::time::timeout(Duration::from_secs(5), peer).await.unwrap().unwrap();
}

#[tokio::test]
async fn a_reservation_reports_the_bracketed_mode_it_captured() {
    let (endpoint, peer) = serve_one(|mut ws| async move {
        assert!(matches!(ws.next().await.unwrap().unwrap(), Message::Close(_)));
    })
    .await;
    let (ctl, _events) = Control::connect(&endpoint).await.unwrap();
    let (terminal_input, _reports) = input(&ctl);
    assert!(terminal_input.reserve_paste("s", "b", true).unwrap().bracketed());
    assert!(!terminal_input.reserve_paste("s", "b", false).unwrap().bracketed());
    ctl.close();
    tokio::time::timeout(Duration::from_secs(5), peer).await.unwrap().unwrap();
}

#[tokio::test]
async fn an_owned_paste_reports_only_to_its_owner() {
    let (endpoint, peer) = serve_one(|mut ws| async move {
        for code in ["refused", "internal"] {
            let write = next_request(&mut ws).await;
            assert_eq!(data(&write), code);
            let error = json!({"code": code, "message": "fixture"});
            let reply = json!({"type": "response", "id": write["id"], "seq": 0, "error": error});
            ws.send(Message::text(reply.to_string())).await.unwrap();
        }
        assert_eq!(data(&next_request(&mut ws).await), "earlier");
        assert!(matches!(ws.next().await.unwrap().unwrap(), Message::Close(_)));
    })
    .await;
    let (mut ctl, _events) = Control::connect(&endpoint).await.unwrap();
    ctl.answer_within = Duration::from_millis(100);
    let (input, mut reports) = input(&ctl);
    let owned = |text| input.reserve_paste("s", "b", false).unwrap().fill_owned(text).unwrap();
    for (text, outcome) in [("refused", OwnedWrite::NotDelivered), ("internal", OwnedWrite::Unconfirmed)] {
        assert_eq!(tokio::time::timeout(Duration::from_secs(2), owned(text)).await.unwrap(), Ok(outcome));
        assert!(reports.try_recv().is_err());
    }
    // A separate paste ahead of it keeps its own report, and what waits behind it is never sent.
    assert!(input.reserve_paste("s", "b", false).unwrap().fill("earlier"));
    assert!(tokio::time::timeout(Duration::from_secs(2), owned("waiting")).await.unwrap().is_err());
    assert!(reports.recv().await.unwrap().contains("may still arrive"));
    ctl.close();
    peer.await.unwrap();
}

#[tokio::test]
async fn an_owned_paste_is_never_joined_to_other_input() {
    let (endpoint, peer) = serve_one(|mut ws| async move {
        for expected in ["first", "typed", "path "] {
            let write = next_request(&mut ws).await;
            assert_eq!(data(&write), expected);
            answer(&mut ws, &write, json!({})).await;
        }
        assert!(matches!(ws.next().await.unwrap().unwrap(), Message::Close(_)));
    })
    .await;
    let (ctl, _events) = Control::connect(&endpoint).await.unwrap();
    let (input, _reports) = input(&ctl);
    input.write("s", "b", b"first");
    input.write("s", "b", b"typed");
    let outcome = input.reserve_paste("s", "b", false).unwrap().fill_owned("path ").unwrap();
    assert_eq!(tokio::time::timeout(Duration::from_secs(2), outcome).await.unwrap(), Ok(OwnedWrite::Acknowledged));
    ctl.close();
    peer.await.unwrap();
}

#[tokio::test]
async fn an_owned_paste_without_an_answer_is_unconfirmed() {
    let (endpoint, peer) = serve_one(|mut ws| async move {
        assert_eq!(data(&next_request(&mut ws).await), "path ");
        assert!(matches!(ws.next().await.unwrap().unwrap(), Message::Close(_)));
    })
    .await;
    let (mut ctl, _events) = Control::connect(&endpoint).await.unwrap();
    ctl.answer_within = Duration::from_millis(100);
    let (input, mut reports) = input(&ctl);
    let outcome = input.reserve_paste("s", "b", false).unwrap().fill_owned("path ").unwrap();
    assert_eq!(tokio::time::timeout(Duration::from_secs(2), outcome).await.unwrap(), Ok(OwnedWrite::Unconfirmed));
    assert!(reports.try_recv().is_err());
    let long = "x".repeat(8 << 20);
    assert!(input.reserve_paste("s", "b", false).unwrap().fill_owned(&long).is_none());
    ctl.close();
    peer.await.unwrap();
}
