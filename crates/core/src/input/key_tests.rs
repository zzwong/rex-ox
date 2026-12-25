use std::{thread, time::Duration};

use futures_util::{SinkExt, StreamExt};
use tokio::sync::{mpsc, oneshot};
use tokio_tungstenite::tungstenite::Message;

use super::tests::{
    BEFORE_DEFERRED_KEY_LOCK, data, input, input_with_failures, nothing_more, physical_press, refuse_key, released,
    settled, typed,
};
use super::*;
use crate::control::{
    Event,
    tests::{answer, next_request, select_protocol, serve_one, until_closed, welcome},
};

#[tokio::test]
async fn a_reconnect_never_replays_a_refused_or_unanswered_key() {
    tokio::time::timeout(Duration::from_secs(5), async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let accept = || async {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_hdr_async(stream, select_protocol).await.unwrap();
            ws.next().await.unwrap().unwrap();
            let rev = crate::control::API_REVISION;
            ws.send(Message::text(welcome(rev, 0, rev, "token", true).to_string())).await.unwrap();
            ws
        };
        let (control, mut first) = tokio::join!(Control::connect(&endpoint), accept());
        let (mut ctl, mut events) = control.unwrap();
        ctl.answer_within = Duration::from_millis(100);
        let (input, mut reports, failures) = input_with_failures(&ctl, true);
        let old = ctl.connection();
        input.focused_key_on_connection(old, "s", "b", typed('x'), &[]);
        assert_eq!(next_request(&mut first).await["payload"]["key"], typed('x'));
        assert_eq!(reports.recv().await.as_deref(), Some(KEY_UNCONFIRMED));
        drop(first);
        assert!(matches!(events.recv().await, Some(Event::Lost(_))));
        input.focused_key_on_connection(old, "s", "b", typed('y'), &[]);
        assert_eq!(reports.recv().await.as_deref(), Some(KEY_NOT_SENT));

        let mut next = accept().await;
        let Some(Event::Back { connection, .. }) = events.recv().await else { panic!("did not reconnect") };
        input.focused_key_on_connection(old, "s", "b", typed('z'), &[]);
        assert_eq!(reports.recv().await.as_deref(), Some(KEY_NOT_SENT));
        input.focused_key_on_connection(connection, "s", "b", typed('n'), &[]);
        let fresh = next_request(&mut next).await;
        assert_eq!(fresh["payload"]["key"], typed('n'));
        answer(&mut next, &fresh, json!({})).await;
        nothing_more(&mut next).await;
        failures.check(&[InputFailure::Deadline, InputFailure::NotSubmitted, InputFailure::NotSubmitted]);
        ctl.close();
        until_closed(next).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn each_unanswered_press_warns_without_resending() {
    let (endpoint, peer) = serve_one(|mut ws| async move {
        for c in ['x', 'y'] {
            assert_eq!(next_request(&mut ws).await["payload"]["key"], typed(c));
        }
        assert!(matches!(ws.next().await.unwrap().unwrap(), Message::Close(_)), "unexpected extra key");
    })
    .await;
    let (mut ctl, _events) = Control::connect(&endpoint).await.unwrap();
    ctl.answer_within = Duration::from_millis(40);
    let (input, mut reports, failures) = input_with_failures(&ctl, true);
    for c in ['x', 'y'] {
        input.key_to_block("s", "b", typed(c));
        settled(&input).await;
        assert_eq!(reports.try_recv().ok().as_deref(), Some(KEY_UNCONFIRMED));
    }
    failures.check(&[InputFailure::Deadline; 2]);
    ctl.close();
    peer.await.unwrap();
}

#[tokio::test]
async fn an_unsent_or_unanswered_release_does_not_describe_the_accepted_press() {
    for unsent in [true, false] {
        let (endpoint, peer) = serve_one(move |mut ws| async move {
            let press = next_request(&mut ws).await;
            assert_eq!(press["payload"]["key"], typed('x'));
            answer(&mut ws, &press, json!({"handled":false})).await;
            if !unsent {
                let release = next_request(&mut ws).await;
                assert_eq!(release["payload"]["key"], released('x'));
            }
            assert!(matches!(ws.next().await.unwrap().unwrap(), Message::Close(_)), "unexpected extra key");
        })
        .await;
        let (mut ctl, _events) = Control::connect(&endpoint).await.unwrap();
        ctl.answer_within = Duration::from_millis(40);
        let (input, mut reports, failures) = input_with_failures(&ctl, true);
        let hold = physical_press(&input, 'x');
        settled(&input).await;
        assert_eq!(hold.press.reached_terminal.get(), Some(&true));
        if unsent {
            ctl.close();
        }
        hold.release(released('x'));
        settled(&input).await;
        assert_eq!(
            reports.try_recv().ok().as_deref(),
            Some(if unsent { "Key release not sent." } else { "Couldn't confirm the key was released." })
        );
        failures.check(&[if unsent { InputFailure::NotSubmitted } else { InputFailure::Deadline }]);
        if !unsent {
            ctl.close();
        }
        peer.await.unwrap();
    }
}

fn check_late_key_answer(refused: bool, fresh: bool) {
    let control = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    // Let control receive the old reply and reconnect without running the input callback.
    let answers = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let (release_fresh, release) = oneshot::channel();
    let (ctl, input, mut reports, peer) = control.block_on(async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let (queued, waiting) = oneshot::channel();
        let peer = tokio::spawn(async move {
            let accept = || async {
                let (stream, _) = listener.accept().await.unwrap();
                let mut ws = tokio_tungstenite::accept_hdr_async(stream, select_protocol).await.unwrap();
                ws.next().await.unwrap().unwrap();
                let rev = crate::control::API_REVISION;
                ws.send(Message::text(welcome(rev, 0, rev, "token", true).to_string())).await.unwrap();
                ws
            };
            let mut first = accept().await;
            let key = next_request(&mut first).await;
            assert_eq!(key["method"], "client.key");
            waiting.await.unwrap();
            if refused {
                refuse_key(&mut first, &key).await;
            } else {
                answer(&mut first, &key, json!({})).await;
            }
            drop(first);

            let mut second = accept().await;
            let mut requests = Vec::new();
            let mut release = Some(release);
            for _ in 0..8 {
                match second.next().await.unwrap().unwrap() {
                    Message::Text(text) => {
                        let request: Value = serde_json::from_str(&text).unwrap();
                        let data = &request["payload"]["args"]["data"];
                        requests.push((request["method"].clone(), data.clone()));
                        // Keep the new lane busy until the old callback has discarded its own queue.
                        if data == "fresh"
                            && let Some(release) = release.take()
                        {
                            release.await.unwrap();
                        }
                        answer(&mut second, &request, json!({})).await;
                    }
                    Message::Close(_) => return requests,
                    msg => panic!("unexpected frame on the new socket: {msg:?}"),
                }
            }
            panic!("extra requests on the new socket: {requests:?}");
        });
        let (ctl, mut events) = Control::connect(&endpoint).await.unwrap();
        let (tx, reports) = mpsc::unbounded_channel();
        let input = TerminalInput::new(ctl.clone(), answers.handle().clone(), move |msg| {
            let _ = tx.send(msg);
        });
        input.key_to_block("s", "b", typed('k'));
        input.write("s", "b", b"before disconnect");
        queued.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            assert!(matches!(events.recv().await, Some(Event::Lost(_))));
            assert!(matches!(events.recv().await, Some(Event::Back { connection: 2, .. })));
        })
        .await
        .expect("control did not reconnect");
        if fresh {
            input.write("s", "b", b"fresh");
            input.write("s", "b", b"also fresh");
        }
        (ctl, input, reports, peer)
    });
    let report = answers.block_on(async {
        let early_report = if fresh {
            let report = tokio::time::timeout(Duration::from_secs(5), reports.recv()).await.ok().flatten();
            release_fresh.send(()).unwrap();
            report
        } else {
            None
        };
        settled(&input).await;
        early_report.or_else(|| reports.try_recv().ok())
    });
    let requests = control.block_on(async {
        ctl.close();
        tokio::time::timeout(Duration::from_secs(5), peer).await.expect("peer did not close").unwrap()
    });
    let expected = if fresh {
        vec![(json!("block.method"), json!("fresh")), (json!("block.method"), json!("also fresh"))]
    } else {
        vec![]
    };
    assert_eq!(requests, expected, "unexpected lane traffic on the new socket");
    let report = report.expect("old waiting input was not reported as dropped");
    assert!(report.contains("terminal input was dropped") && report.contains("connection"), "{report}");
    assert!(!report.contains("may still arrive"), "{report}");
    assert!(reports.try_recv().is_err(), "reported more than one drop");
}

#[test]
fn a_refused_key_does_not_release_old_input_after_a_reconnect() {
    check_late_key_answer(true, false);
}

#[test]
fn an_answered_key_does_not_release_old_input_after_a_reconnect() {
    check_late_key_answer(false, false);
}

#[test]
fn a_late_key_refusal_does_not_touch_fresh_input_for_the_same_block() {
    check_late_key_answer(true, true);
}

#[tokio::test]
async fn a_refused_press_drops_its_release_but_not_the_next_key() {
    for observed in [false, true] {
        refused_press(observed).await;
    }
}

async fn refused_press(observed: bool) {
    let (endpoint, peer) = serve_one(|mut ws| async move {
        let press = next_request(&mut ws).await;
        assert_eq!(press["payload"]["key"], typed('a'));
        nothing_more(&mut ws).await;
        refuse_key(&mut ws, &press).await;
        let next = next_request(&mut ws).await;
        assert_eq!(next["payload"]["key"], typed('b'));
        answer(&mut ws, &next, json!({})).await;
        assert!(matches!(ws.next().await.unwrap().unwrap(), Message::Close(_)));
    })
    .await;
    let (ctl, _events) = Control::connect(&endpoint).await.unwrap();
    let (input, mut reports, failures) = input_with_failures(&ctl, observed);
    physical_press(&input, 'a').release(released('a'));
    input.key("s", Some("b"), typed('b'), &[]);
    settled(&input).await;
    assert_eq!(reports.try_recv().as_deref(), Ok("That pane is gone. Focus another pane."));
    assert!(reports.try_recv().is_err());
    failures.check(if observed { &[InputFailure::Refused] } else { &[] });
    ctl.close();
    tokio::time::timeout(Duration::from_secs(5), peer).await.unwrap().unwrap();
}

#[tokio::test]
async fn discarding_a_queued_release_unblocks_a_repress_and_repeat_in_another_lane() {
    let (endpoint, peer) = serve_one(|mut ws| async move {
        let write = next_request(&mut ws).await;
        assert_eq!(data(&write), "paste");
        nothing_more(&mut ws).await;
        refuse_key(&mut ws, &write).await;
        for action in ["press", "repeat"] {
            let key = next_request(&mut ws).await;
            assert!(key["payload"].get("block_id").is_none());
            assert_eq!(key["payload"]["key"]["action"], action);
            answer(&mut ws, &key, json!({})).await;
        }
        assert!(matches!(ws.next().await.unwrap().unwrap(), Message::Close(_)));
    })
    .await;
    let (ctl, _events) = Control::connect(&endpoint).await.unwrap();
    let (input, _reports) = input(&ctl);
    input.write("s", "b", b"paste");
    physical_press(&input, 'a').release(released('a'));
    let physical = PhysicalKey { code: u32::from('a'), pair_release: false };
    input.physical_key("s", "other", typed('a'), &[], physical, false);
    let mut repeat = typed('a');
    repeat["action"] = json!("repeat");
    input.physical_key("s", "other", repeat, &[], physical, false);
    settled(&input).await;
    ctl.close();
    tokio::time::timeout(Duration::from_secs(5), peer).await.unwrap().unwrap();
}

#[tokio::test]
async fn a_refused_key_releases_waiting_input_on_the_same_connection() {
    let (endpoint, peer) = serve_one(|mut ws| async move {
        let key = next_request(&mut ws).await;
        assert_eq!(key["method"], "client.key");
        nothing_more(&mut ws).await;
        refuse_key(&mut ws, &key).await;
        let write = next_request(&mut ws).await;
        assert_eq!(write["method"], "block.method");
        assert_eq!(data(&write), "following write");
        answer(&mut ws, &write, json!({})).await;
        let next = ws.next().await.unwrap().unwrap();
        assert!(matches!(next, Message::Close(_)), "unexpected frame: {next:?}");
    })
    .await;
    let (ctl, _events) = Control::connect(&endpoint).await.unwrap();
    let (input, mut reports) = input(&ctl);
    input.key_to_block("s", "b", typed('k'));
    input.write("s", "b", b"following write");
    settled(&input).await;
    assert_eq!(
        reports.try_recv().as_deref(),
        Ok("That pane is gone. Focus another pane."),
        "an addressed key refused because its pane disappeared needs a notice"
    );
    ctl.close();
    tokio::time::timeout(Duration::from_secs(5), peer).await.expect("peer did not close").unwrap();
}

#[tokio::test]
async fn script_failures_report_without_replaying_the_key_or_echoing_server_details() {
    let (endpoint, peer) = serve_one(|mut ws| async move {
        for (c, code) in [('k', "internal"), ('t', "timeout")] {
            let request = next_request(&mut ws).await;
            assert_eq!(request["method"], "client.key");
            assert_eq!(request["payload"]["key"], typed(c));
            ws.send(Message::text(
                json!({"type":"response", "id":request["id"], "seq":0,
                "error":{"code":code, "message":"fixture-only detail"}})
                .to_string(),
            ))
            .await
            .unwrap();
        }
        let next = next_request(&mut ws).await;
        assert_eq!(next["payload"]["key"], typed('s'));
        answer(&mut ws, &next, json!({"handled": true})).await;
        until_closed(ws).await;
    })
    .await;
    let (ctl, _events) = Control::connect(&endpoint).await.unwrap();
    let (input, mut reports) = input(&ctl);
    for (c, notice) in
        [('k', "The shortcut failed. Check its script."), ('t', "The shortcut took too long. Check its script.")]
    {
        input.key("s", Some("b"), typed(c), &[]);
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(2), reports.recv()).await.unwrap().as_deref(),
            Some(notice)
        );
    }
    input.key("s", Some("b"), typed('s'), &[]);
    settled(&input).await;
    assert!(reports.try_recv().is_err());
    ctl.close();
    peer.await.unwrap();
}

#[tokio::test]
async fn an_editor_can_take_a_whole_press_without_blocking_another_pane() {
    let (endpoint, peer) = serve_one(|mut ws| async move {
        for (block, action) in [("other", "press"), ("b", "press"), ("b", "repeat"), ("b", "release")] {
            let rpc = next_request(&mut ws).await;
            assert_eq!(rpc["payload"]["block_id"], block);
            assert_eq!(rpc["payload"]["key"]["action"], action);
            assert_ne!(rpc["payload"]["key"]["key"], "q");
            answer(&mut ws, &rpc, json!({})).await;
        }
        assert!(matches!(ws.next().await.unwrap().unwrap(), Message::Close(_)));
    })
    .await;
    let (ctl, _events) = Control::connect(&endpoint).await.unwrap();
    let (input, _reports) = input(&ctl);
    let press = |c: char| {
        let physical = PhysicalKey { code: u32::from(c), pair_release: true };
        let (key, hold) = input.defer_pane_key(ctl.connection(), "s", "b", typed(c), &[], Some(physical));
        let hold = hold.unwrap();
        let mut repeat = typed(c);
        repeat["action"] = json!("repeat");
        hold.repeat(repeat, &[]);
        hold.release(released(c));
        key
    };
    let taken = press('q');
    let sent = press('a');
    input.key_to_block("s", "other", typed('x'));
    sent.send();
    drop(taken);
    settled(&input).await;
    ctl.close();
    peer.await.unwrap();
}

#[tokio::test]
async fn explicitly_addressed_physical_key_keeps_the_pane_through_release() {
    let (endpoint, peer) = serve_one(|mut ws| async move {
        for action in ["press", "repeat", "release"] {
            let key = next_request(&mut ws).await;
            assert_eq!(key["method"], "client.key");
            assert_eq!(key["payload"]["key"]["action"], action);
            assert_eq!(key["payload"]["block_id"], "b");
            answer(&mut ws, &key, json!({})).await;
        }
        assert!(matches!(ws.next().await.unwrap().unwrap(), Message::Close(_)));
    })
    .await;
    let (ctl, _events) = Control::connect(&endpoint).await.unwrap();
    let (input, _reports) = input(&ctl);
    let physical = PhysicalKey { code: u32::from('a'), pair_release: true };
    let hold = input.physical_key("s", "b", typed('a'), &[], physical, true).unwrap();
    let mut repeat = typed('a');
    repeat["action"] = json!("repeat");
    hold.repeat(repeat, &[]);
    hold.release(released('a'));
    settled(&input).await;
    ctl.close();
    tokio::time::timeout(Duration::from_secs(5), peer).await.unwrap().unwrap();
}

#[tokio::test]
async fn a_concurrent_pump_preserves_the_deferred_key_discard_observation() {
    let (endpoint, peer) = serve_one(|mut ws| async move {
        let key = next_request(&mut ws).await;
        assert_eq!(key["payload"]["key"], typed('b'));
        answer(&mut ws, &key, json!({})).await;
        assert!(matches!(ws.next().await.unwrap().unwrap(), Message::Close(_)));
    })
    .await;
    let (ctl, _events) = Control::connect(&endpoint).await.unwrap();
    let (input, mut reports, failures) = input_with_failures(&ctl, true);
    let connection = ctl.connection();
    let (deferred, _) = input.key_after_focus(connection, "s", typed('a'), &[], None, true);

    // Pump the same lane just before the discard can take its lock.
    let other = input.clone();
    BEFORE_DEFERRED_KEY_LOCK.set(Some(Box::new(move || {
        thread::spawn(move || other.key_after_focus(connection, "s", typed('b'), &[], None, false)).join().unwrap();
    })));
    deferred.unwrap().discard();

    settled(&input).await;
    ctl.close();
    tokio::time::timeout(Duration::from_secs(5), peer).await.unwrap().unwrap();
    assert!(reports.try_recv().is_err());
    failures.check(&[InputFailure::WaitingDiscarded]);
}

#[tokio::test]
async fn a_tap_queued_behind_focus_sends_press_then_release_or_neither_if_cancelled() {
    for observed in [false, true] {
        tap_queued_behind_focus(observed).await;
    }
}

async fn tap_queued_behind_focus(observed: bool) {
    for send_press in [true, false] {
        let (check, checked) = oneshot::channel();
        let (endpoint, peer) = serve_one(move |mut ws| async move {
            nothing_more(&mut ws).await;
            let _ = check.send(());
            if send_press {
                for action in ["press", "repeat", "release"] {
                    let key = next_request(&mut ws).await;
                    assert_eq!(key["payload"]["key"]["action"], action);
                    assert!(key["payload"].get("block_id").is_none());
                    answer(&mut ws, &key, json!({})).await;
                }
            }
            let key = next_request(&mut ws).await;
            assert_eq!(key["payload"]["key"], typed('a'));
            assert_eq!(key["payload"]["block_id"], "b");
            answer(&mut ws, &key, json!({})).await;
            assert!(matches!(ws.next().await.unwrap().unwrap(), Message::Close(_)));
        })
        .await;
        let (ctl, _events) = Control::connect(&endpoint).await.unwrap();
        let (input, mut reports, failures) = input_with_failures(&ctl, observed);
        let physical = PhysicalKey { code: u32::from('a'), pair_release: true };
        let (deferred, hold) = input.key_after_focus(ctl.connection(), "s", typed('a'), &[], Some(physical), true);
        let hold = hold.unwrap();
        let mut repeat = typed('a');
        repeat["action"] = json!("repeat");
        hold.repeat(repeat, &[]);
        hold.release(released('a'));
        input.physical_key("s", "b", typed('a'), &[], PhysicalKey { pair_release: false, ..physical }, true);
        checked.await.unwrap();
        if send_press {
            deferred.unwrap().send().await;
        } else {
            deferred.unwrap().discard();
        }
        settled(&input).await;
        assert!(reports.try_recv().is_err());
        failures.check(if observed && !send_press { &[InputFailure::WaitingDiscarded] } else { &[] });
        ctl.close();
        tokio::time::timeout(Duration::from_secs(5), peer).await.unwrap().unwrap();
    }
}

#[tokio::test]
async fn a_delayed_release_cannot_wait_for_a_later_release_of_the_same_key() {
    let (endpoint, peer) = serve_one(|mut ws| async move {
        for expected in [typed('a'), released('a'), typed('a'), released('a')] {
            let key = next_request(&mut ws).await;
            assert_eq!(key["payload"]["key"], expected);
            answer(&mut ws, &key, json!({})).await;
        }
        assert!(matches!(ws.next().await.unwrap().unwrap(), Message::Close(_)));
    })
    .await;
    let (ctl, _events) = Control::connect(&endpoint).await.unwrap();
    let (input, _reports) = input(&ctl);
    let old = physical_press(&input, 'a');
    let release = old.release_ordered(released('a')).unwrap();
    let physical = PhysicalKey { code: 'a' as u32, pair_release: true };
    let (press, hold) = input.key_after_focus(ctl.connection(), "s", typed('a'), &[], Some(physical), true);
    let second_release = hold.unwrap().release_ordered(released('a')).unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        release.send().await;
        press.unwrap().send().await;
        second_release.send().await;
    })
    .await
    .expect("the delayed release must not wait for a later release");
    settled(&input).await;
    ctl.close();
    peer.await.unwrap();
}

#[tokio::test]
async fn focus_fence_waits_for_earlier_focus_keys_to_be_answered() {
    let (seen, observed) = oneshot::channel();
    let (release, wait) = oneshot::channel();
    let (endpoint, peer) = serve_one(move |mut ws| async move {
        let key = next_request(&mut ws).await;
        assert_eq!(key["method"], "client.key");
        assert_eq!(key["payload"]["key"], typed('k'));
        seen.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(5), wait).await.unwrap().unwrap();
        nothing_more(&mut ws).await;
        answer(&mut ws, &key, json!({})).await;
        assert!(matches!(ws.next().await.unwrap().unwrap(), Message::Close(_)));
    })
    .await;
    let (ctl, _events) = Control::connect(&endpoint).await.unwrap();
    let (input, _reports) = input(&ctl);
    input.key_after_focus(ctl.connection(), "s", typed('k'), &[], None, false);
    let mut fence = input.focus_fence(ctl.connection(), "s");
    tokio::time::timeout(Duration::from_secs(5), observed).await.unwrap().unwrap();
    assert!(tokio::time::timeout(Duration::from_millis(50), &mut fence).await.is_err());
    release.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(5), fence).await.unwrap().unwrap();
    ctl.close();
    tokio::time::timeout(Duration::from_secs(5), peer).await.unwrap().unwrap();
}
