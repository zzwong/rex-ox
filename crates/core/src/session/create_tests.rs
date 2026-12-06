use std::{collections::HashSet, time::Duration};

use futures_util::{SinkExt, StreamExt};
use tokio::{net::TcpListener, sync::oneshot, time::timeout};
use tokio_tungstenite::tungstenite::Message;

use serde_json::{Value, json};

use super::create::*;
use crate::control::{
    self, Event,
    tests::{PeerWs, accept_revision, answer, connect_for_creation_tests, next_request, serve_revision},
};

async fn until_closed(mut ws: PeerWs) {
    while let Some(frame) = ws.next().await {
        match frame.unwrap() {
            Message::Close(_) => return,
            Message::Ping(_) | Message::Pong(_) => {}
            _ => panic!("unexpected traffic after creation and reconciliation"),
        }
    }
}

fn shell() -> Value {
    json!({"block": {"flavor": "com.superlogical.terminal.shell", "options": {
        "cwd": "/fixture", "command": ["printf", "two words", ""], "interactive": true,
    }}})
}

#[tokio::test]
async fn five_exact_creation_bodies_use_only_the_selected_revision_and_a_fresh_key_per_action() {
    for revision in [25, 26] {
        let (endpoint, peer) = serve_revision(revision, move |mut ws| async move {
            let window = json!({"window_id": "first", "block_ids": ["b1", "b2"], "revision": 7});
            let second = json!({"window_id": "second", "block_ids": ["b3"], "revision": 8});
            let cases = [
                ("session.create", json!({"label":"work", "initial_windows":[
                    {"layout":shell(), "window_label":"one"}, {"layout":shell()},
                ]}), json!({"session_id":"work", "initial_windows":[window.clone(), second]})),
                ("session.create", json!({}), json!({"session_id":"empty"})),
                ("session.new_window", json!({"session_id":"s", "layout":shell(), "window_label":"tab", "focus":false}), window.clone()),
                ("session.new_window", json!({"session_id":"s", "layout":shell()}), window),
                ("session.new_split", json!({"session_id":"s", "layout":shell(), "direction":"vertical", "side":"before", "anchor_id":"a", "ratio":0.25, "focus":true}),
                    json!({"anchor_id":"a", "block_ids":["b4"], "split_ids":["outer", "inner"], "revision":9})),
                ("session.new_split", json!({"session_id":"s", "layout":shell(), "direction":"horizontal", "side":"after", "window_id":"w"}),
                    json!({"anchor_id":"chosen", "block_ids":["b5"], "split_ids":["sp"], "revision":10})),
                ("session.new_layer", json!({"session_id":"s", "layout":shell(), "bounds":[0.1,0.2,0.3,0.4], "window_id":"w", "focus":false}),
                    json!({"layer_id":"l", "block_ids":["b6"], "revision":11})),
                ("session.new_layer", json!({"session_id":"s", "layout":shell(), "bounds":[0.1,0.2,0.3,0.4]}),
                    json!({"layer_id":"l2", "block_ids":["b7"], "revision":12})),
                ("session.new_block", json!({"session_id":"s", "flavor":"fixture", "label":"block", "options":{"nested":[null,false,42]}}),
                    json!({"block_id":"detached", "revision":12})),
                ("session.new_block", json!({"session_id":"s", "flavor":"fixture"}),
                    json!({"block_id":"other", "revision":12})),
                ("session.new_block", json!({"session_id":"s", "flavor":"fixture"}),
                    json!({"block_id":"fresh", "revision":12})),
            ];
            let mut keys = HashSet::new();
            for (method, body, reply) in cases {
                let req = next_request(&mut ws).await;
                let mut actual = req["payload"].clone();
                let key = actual.as_object_mut().unwrap().remove("idempotency_key");
                if revision >= 26 {
                    let key = key.and_then(|key| key.as_str().map(str::to_owned)).expect("operation needs a key");
                    assert_eq!(key.len(), 36);
                    assert_eq!(key.as_bytes()[14], b'4');
                    assert!(keys.insert(key), "a new action reused a key");
                } else {
                    assert!(key.is_none(), "lower revision must omit the member");
                }
                assert!(req.get("idempotency_key").is_none());
                assert_eq!(req["method"], method);
                assert_eq!(actual, body);
                answer(&mut ws, &req, reply).await;
            }
            assert_eq!(keys.len(), if revision >= 26 { 11 } else { 0 });
            let next = next_request(&mut ws).await;
            assert_eq!(next["method"], "session.list_blocks");
            assert_eq!(next["payload"], json!({"session_id":"s"}));
            answer(&mut ws, &next, json!({"blocks":[], "revision":31})).await;
            until_closed(ws).await;
        }).await;
        let (ctl, _events) = connect_for_creation_tests(&endpoint, revision).await;
        assert_eq!(ctl.connection_info().unwrap().server_max_revision, 27);
        assert_eq!(ctl.connection_info().unwrap().revision, revision);
        let action = || ctl.prepare_creation(ctl.connection()).unwrap();
        let made = action()
            .with(CreateSession {
                label: Some("work".into()),
                initial_windows: Some(vec![
                    InitialWindow { window_label: Some("one".into()), layout: shell() },
                    InitialWindow { window_label: None, layout: shell() },
                ]),
            })
            .send()
            .await
            .unwrap();
        assert_eq!(made.session_id, "work");
        assert_eq!(
            made.initial_windows.unwrap(),
            [
                CreatedWindow {
                    window_id: "first".into(),
                    block_ids: vec!["b1".into(), "b2".into()],
                    revision: Some(7)
                },
                CreatedWindow { window_id: "second".into(), block_ids: vec!["b3".into()], revision: Some(8) },
            ]
        );
        assert_eq!(
            action().with(CreateSession::default()).send().await.unwrap(),
            CreatedSession { session_id: "empty".into(), initial_windows: None }
        );
        let mut window = NewWindow::new("s", shell());
        window.window_label = Some("tab".into());
        window.focus = Some(false);
        let first = action().with(window).send().await.unwrap();
        let default = action().with(NewWindow::new("s", shell())).send().await.unwrap();
        assert_eq!(first, default);
        assert_eq!(
            (first.window_id.as_str(), first.block_ids, first.revision),
            ("first", vec!["b1".into(), "b2".into()], Some(7))
        );
        let mut split = NewSplit::new("s", shell(), Direction::Vertical, Side::Before);
        split.anchor_id = Some("a".into());
        split.ratio = Some(0.25);
        split.focus = Some(true);
        assert_eq!(
            action().with(split).send().await.unwrap(),
            CreatedSplit {
                anchor_id: "a".into(),
                block_ids: vec!["b4".into()],
                split_ids: vec!["outer".into(), "inner".into()],
                revision: Some(9),
            }
        );
        let mut split = NewSplit::new("s", shell(), Direction::Horizontal, Side::After);
        split.window_id = Some("w".into());
        assert_eq!(action().with(split).send().await.unwrap().anchor_id, "chosen");
        for (window_id, focus, layer, block, rev) in
            [(Some("w".into()), Some(false), "l", "b6", 11), (None, None, "l2", "b7", 12)]
        {
            let made = action()
                .with(NewLayer {
                    session_id: "s".into(),
                    layout: shell(),
                    bounds: [0.1, 0.2, 0.3, 0.4],
                    window_id,
                    focus,
                })
                .send()
                .await
                .unwrap();
            assert_eq!(
                made,
                CreatedLayer { layer_id: layer.into(), block_ids: vec![block.into()], revision: Some(rev) }
            );
        }
        for (label, options, block) in [
            (Some("block".into()), Some(json!({"nested":[null,false,42]})), "detached"),
            (None, None, "other"),
            (None, None, "fresh"),
        ] {
            let made = action()
                .with(NewBlock { session_id: "s".into(), flavor: "fixture".into(), label, options })
                .send()
                .await
                .unwrap();
            assert_eq!(made, CreatedBlock { block_id: block.into(), revision: Some(12) });
        }
        // A success can describe only the original mutation, not present state.
        let current = ctl.call("session.list_blocks", json!({"session_id":"s"})).await.unwrap();
        assert_eq!(current, json!({"blocks":[], "revision":31}));
        ctl.close();
        peer.await.unwrap();
    }
}

#[tokio::test]
async fn malformed_and_refused_creates_are_distinct_and_diagnostics_do_not_echo_bodies_or_keys() {
    const SECRET: &str = "private-argument-fixture";
    let (echoed, key) = oneshot::channel();
    let (endpoint, peer) = serve_revision(26, |mut ws| async move {
        for (method, malformed) in [
            (
                "session.create",
                json!({"session_id":"s", "initial_windows":[{"window_id":false, "block_ids":[SECRET], "revision":1}]}),
            ),
            ("session.new_window", json!({"window_id":"w", "block_ids":[SECRET, false], "revision":1})),
            ("session.new_split", json!({"anchor_id":"a", "block_ids":[SECRET], "revision":1})),
            ("session.new_layer", json!({"block_ids":[SECRET], "revision":1})),
            ("session.new_block", json!({"block_id":" ", "revision":1})),
        ] {
            let req = next_request(&mut ws).await;
            assert_eq!(req["method"], method);
            answer(&mut ws, &req, malformed).await;
        }
        let req = next_request(&mut ws).await;
        assert_eq!(req["method"], "session.create");
        assert_eq!(req["payload"]["initial_windows"][0]["layout"]["block"]["options"]["command"][1], SECRET);
        let key = req["payload"]["idempotency_key"].as_str().unwrap().to_owned();
        let message = format!("{SECRET}: failed with key {key}");
        echoed.send(key).unwrap();
        ws.send(Message::text(
            json!({"type":"response", "id":req["id"],
            "error":{"code":"bad_request", "message":message}})
            .to_string(),
        ))
        .await
        .unwrap();
        until_closed(ws).await;
    })
    .await;
    let (ctl, _events) = connect_for_creation_tests(&endpoint, 26).await;
    let action = || ctl.prepare_creation(ctl.connection()).unwrap();
    let errors = [
        action().with(CreateSession::default()).send().await.unwrap_err(),
        action().with(NewWindow::new("s", shell())).send().await.unwrap_err(),
        action().with(NewSplit::new("s", shell(), Direction::Horizontal, Side::After)).send().await.unwrap_err(),
        action()
            .with(NewLayer {
                session_id: "s".into(),
                layout: shell(),
                bounds: [0.1, 0.2, 0.3, 0.4],
                window_id: None,
                focus: None,
            })
            .send()
            .await
            .unwrap_err(),
        action()
            .with(NewBlock { session_id: "s".into(), flavor: "fixture".into(), label: None, options: None })
            .send()
            .await
            .unwrap_err(),
    ];
    for error in errors {
        assert!(error.is::<MalformedCreateReply>());
        assert!(is_create_unconfirmed(&error));
        assert!(!control::is_unanswered(&error));
        assert_eq!(control::rpc_error_code(&error), None);
        assert!(!format!("{error:#?}").contains(SECRET));
    }
    let refused =
        action().with(CreateSession::shell(None, Some(&["printf".into(), SECRET.into()]))).send().await.unwrap_err();
    let key = key.await.unwrap();
    let refused = refused.context("creating a session");
    assert_eq!(control::rpc_error_code(&refused), Some("bad_request"));
    assert_eq!(control::rpc_error(&refused), None);
    assert_eq!(control::creation_refusal_message(&refused), Some(format!("{SECRET}: failed with key {key}").as_str()));
    assert!(!is_create_unconfirmed(&refused));
    for diagnostic in [format!("{refused:?}"), format!("{refused:#?}"), format!("{refused:#}")] {
        assert!(!diagnostic.contains(SECRET));
        assert!(!diagnostic.contains(&key));
    }
    ctl.close();
    peer.await.unwrap();
}

#[tokio::test]
async fn an_unanswered_keyed_create_is_not_resent_and_its_late_reply_cannot_replace_the_view() {
    let (did_timeout, timed_out) = oneshot::channel();
    let (endpoint, peer) = serve_revision(26, |mut ws| async move {
        let create = next_request(&mut ws).await;
        assert_eq!(create["method"], "session.new_window");
        assert!(create["payload"]["idempotency_key"].is_string());
        timed_out.await.unwrap();
        answer(&mut ws, &create, json!({"window_id":"old", "block_ids":["old-block"], "revision":2})).await;
        let read = next_request(&mut ws).await;
        assert_eq!(read["method"], "session.view");
        assert_eq!(read["payload"], json!({"session_id":"s"}));
        answer(&mut ws, &read, json!({"session_id":"s", "active_window_id":"current", "revision":4})).await;
        until_closed(ws).await;
    })
    .await;
    let (mut ctl, _events) = connect_for_creation_tests(&endpoint, 26).await;
    ctl.answer_within = Duration::from_millis(250);
    let generation = ctl.connection();
    let error = ctl.prepare_creation(generation).unwrap().with(NewWindow::new("s", shell())).send().await.unwrap_err();
    assert!(control::is_unanswered(&error) && is_create_unconfirmed(&error));
    assert!(!error.is::<MalformedCreateReply>());
    did_timeout.send(()).unwrap();
    let current = ctl.call_on_connection(generation, "session.view", json!({"session_id":"s"})).await.unwrap();
    assert_eq!(current["active_window_id"], "current");
    assert_eq!(current["revision"], 4);
    ctl.close();
    peer.await.unwrap();
}

#[tokio::test]
async fn an_uncertain_detached_create_only_reads_the_inventory() {
    let (endpoint, peer) = serve_revision(26, |mut ws| async move {
        let create = next_request(&mut ws).await;
        assert_eq!(create["method"], "session.new_block");
        assert!(create["payload"]["idempotency_key"].is_string());
        answer(&mut ws, &create, json!({"revision":7})).await;
        let read = next_request(&mut ws).await;
        assert_eq!(read["method"], "session.list_blocks");
        assert_eq!(read["payload"], json!({"session_id":"s"}));
        answer(&mut ws, &read, json!({"blocks":[{"block_id":"possible-block"}]})).await;
        let fence = next_request(&mut ws).await;
        assert_eq!(fence["method"], "session.list", "neither retry nor cleanup is allowed");
        answer(&mut ws, &fence, json!({"sessions":[]})).await;
        until_closed(ws).await;
    })
    .await;
    let (ctl, _events) = connect_for_creation_tests(&endpoint, 26).await;
    let error = ctl
        .prepare_creation(ctl.connection())
        .unwrap()
        .with(NewBlock { session_id: "s".into(), flavor: "fixture".into(), options: None, label: None })
        .open_detached()
        .await
        .unwrap_err();
    assert!(is_create_unconfirmed(&error));
    ctl.call("session.list", json!({})).await.unwrap();
    ctl.close();
    peer.await.unwrap();
}

#[tokio::test]
async fn server_timeout_leaves_creation_unconfirmed_without_losing_the_reply() {
    let (endpoint, peer) = serve_revision(26, |mut ws| async move {
        let create = next_request(&mut ws).await;
        assert_eq!(create["method"], "session.create");
        ws.send(Message::text(
            json!({"type":"response", "id":create["id"],
            "error":{"code":"timeout", "status":504, "message":"fixture time limit"}})
            .to_string(),
        ))
        .await
        .unwrap();
        let read = next_request(&mut ws).await;
        assert_eq!(read["method"], "session.list");
        answer(&mut ws, &read, json!({"sessions":[]})).await;
        until_closed(ws).await;
    })
    .await;
    let (ctl, _) = connect_for_creation_tests(&endpoint, 26).await;
    let error = ctl
        .prepare_creation(ctl.connection())
        .unwrap()
        .with(CreateSession { label: Some("Lab Alpha".into()), initial_windows: None })
        .send()
        .await
        .unwrap_err();
    assert!(is_create_unconfirmed(&error));
    assert_eq!(unconfirmed_create_method(&error), Some("session.create"));
    assert_eq!(control::rpc_error_status(&error), Some(504));
    assert!(!control::is_outcome_unknown(&error));
    ctl.call("session.list", json!({})).await.unwrap();
    ctl.close();
    peer.await.unwrap();
}

#[tokio::test]
async fn a_sent_keyed_create_is_not_replayed_when_control_reconnects() {
    timeout(Duration::from_secs(4), async {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let peer = tokio::spawn(async move {
            let mut first = accept_revision(&listener, 26, 27).await;
            let create = next_request(&mut first).await;
            assert_eq!(create["method"], "session.create");
            assert!(create["payload"]["idempotency_key"].is_string());
            drop(first);
            let mut next = accept_revision(&listener, 25, 25).await;
            let read = next_request(&mut next).await;
            assert_eq!(read["method"], "session.list", "a create was replayed after losing its reply");
            answer(&mut next, &read, json!({"sessions":[{"session_id":"assigned", "label":"work"}]})).await;
            until_closed(next).await;
        });
        let (ctl, mut events) = connect_for_creation_tests(&endpoint, 26).await;
        let error = ctl
            .prepare_creation(ctl.connection())
            .unwrap()
            .with(CreateSession { label: Some("work".into()), initial_windows: None })
            .send()
            .await
            .unwrap_err();
        assert!(control::is_outcome_unknown(&error) && !control::is_unanswered(&error));
        assert!(matches!(events.recv().await, Some(Event::Lost(_))));
        assert!(matches!(events.recv().await, Some(Event::Back { connection: 2, .. })));
        let (list, _) = super::list_sessions_on_connection(&ctl, 2).await.unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, "assigned");
        ctl.close();
        peer.await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn an_empty_tui_startup_list_cannot_create_on_the_replacement_connection() {
    timeout(Duration::from_secs(4), async {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let (read_seen, reading) = oneshot::channel();
        let peer = tokio::spawn(async move {
            let mut first = accept_revision(&listener, 25, 25).await;
            let read = next_request(&mut first).await;
            assert_eq!(read["method"], "session.list");
            read_seen.send(()).unwrap();
            answer(&mut first, &read, json!({"sessions":[]})).await;
            first.close(None).await.unwrap();
            let mut next = accept_revision(&listener, 25, 25).await;
            let read = next_request(&mut next).await;
            assert_eq!(read["method"], "session.list", "the startup create crossed generations");
            answer(&mut next, &read, json!({"sessions":[{"session_id":"existing"}]})).await;
            until_closed(next).await;
        });
        let (ctl, mut events) = connect_for_creation_tests(&endpoint, 25).await;
        let pick = super::pick_session(&ctl, None);
        tokio::pin!(pick);
        tokio::select! {
            biased;
            seen = reading => seen.unwrap(),
            _ = &mut pick => panic!("startup must still be waiting for its list reply"),
        }
        assert!(matches!(events.recv().await, Some(Event::Lost(_))));
        assert!(matches!(events.recv().await, Some(Event::Back { connection: 2, .. })));
        let error = pick.await.unwrap_err();
        assert!(error.to_string().contains("connection to the Rex server changed"));
        assert!(!is_create_unconfirmed(&error));
        assert_eq!(super::list_sessions(&ctl).await.unwrap()[0].id, "existing");
        ctl.close();
        peer.await.unwrap();
    })
    .await
    .unwrap();
}

async fn unanswered_session_create_returns_on_time(probe: bool) {
    let (read_seen, reconciliation) = oneshot::channel();
    let (endpoint, peer) = serve_revision(27, move |mut ws| async move {
        if !probe {
            let list = next_request(&mut ws).await;
            assert_eq!(list["method"], "session.list");
            answer(&mut ws, &list, json!({"sessions":[]})).await;
        }
        let create = next_request(&mut ws).await;
        assert_eq!(create["method"], "session.create");
        if probe {
            // Use the production deadline without waiting for it in wall time.
            tokio::time::pause();
        }
        let read = next_request(&mut ws).await;
        assert_eq!(read["method"], "session.list", "no retry or cleanup is allowed");
        read_seen.send(()).unwrap();
        // Drop neither reply. A second create, read or guessed destroy fails this peer.
        until_closed(ws).await;
    })
    .await;
    let (ctl, deadline) = if probe {
        (None, Duration::from_secs(15))
    } else {
        let (ctl, events) = connect_for_creation_tests(&endpoint, 27).await;
        (Some((ctl.with_short_reply_deadline(), events)), control::test_support::SHORT_REPLY_DEADLINE)
    };
    let started = tokio::time::Instant::now();
    let error = timeout(deadline + Duration::from_secs(3), async {
        match &ctl {
            Some((ctl, _events)) => super::pick_session(ctl, None).await.unwrap_err(),
            None => crate::probe::run(&endpoint).await.unwrap_err(),
        }
    })
    .await
    .unwrap();
    let elapsed = started.elapsed();
    if probe {
        tokio::time::resume();
    }
    assert!(is_create_unconfirmed(&error));
    assert_eq!(error.downcast_ref::<control::Unanswered>().unwrap().waited, deadline);
    assert!(elapsed >= deadline && elapsed < deadline + Duration::from_secs(2), "{elapsed:?}");
    timeout(Duration::from_secs(3), reconciliation).await.unwrap().unwrap();
    if let Some((ctl, _events)) = ctl {
        ctl.close();
    }
    timeout(Duration::from_secs(3), peer).await.unwrap().unwrap();
}

#[tokio::test]
async fn unanswered_startup_create_returns_on_time() {
    unanswered_session_create_returns_on_time(false).await;
}

#[tokio::test]
async fn unanswered_probe_create_returns_on_time() {
    unanswered_session_create_returns_on_time(true).await;
}

#[tokio::test]
async fn a_creation_prepared_before_cwd_does_not_follow_the_replacement_connection() {
    timeout(Duration::from_secs(4), async {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let (cwd_seen, reading) = oneshot::channel();
        let peer = tokio::spawn(async move {
            let mut first = accept_revision(&listener, 26, 27).await;
            let cwd = next_request(&mut first).await;
            assert_eq!(cwd["method"], "com.superlogical.terminal.process");
            assert_eq!(cwd["payload"], json!({"session_id":"s", "block_id":"source", "args":{}}));
            cwd_seen.send(()).unwrap();
            drop(first);
            let mut next = accept_revision(&listener, 25, 25).await;
            let read = next_request(&mut next).await;
            assert_eq!(read["method"], "session.view", "a stale creation reached the replacement connection");
            answer(&mut next, &read, json!({"revision":7})).await;
            until_closed(next).await;
        });
        let (ctl, mut events) = connect_for_creation_tests(&endpoint, 26).await;
        let generation = ctl.connection();
        let create = ctl.prepare_creation(generation).unwrap().with(NewWindow::new("s", shell()));
        let beside = create.shell_beside(Some("source"), None);
        tokio::pin!(beside);
        tokio::select! {
            biased;
            seen = reading => seen.unwrap(),
            _ = &mut beside => panic!("cwd must have started first"),
        }
        assert!(matches!(events.recv().await, Some(Event::Lost(_))));
        assert!(matches!(events.recv().await, Some(Event::Back { connection, .. }) if connection != generation));
        let error = beside.await.unwrap_err();
        assert!(error.to_string().contains("connection to the Rex server changed"));
        assert!(!is_create_unconfirmed(&error), "the create never went out");
        assert_eq!(ctl.connection_info().unwrap().revision, 25);
        assert_eq!(ctl.call("session.view", json!({"session_id":"s"})).await.unwrap()["revision"], 7);
        ctl.close();
        peer.await.unwrap();
    })
    .await
    .unwrap();
}
