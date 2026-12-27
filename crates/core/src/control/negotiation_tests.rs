use super::handshake::{CompatibilityError, MIN_MESSAGE_LIMIT, incompatible_close, offered_revision, parse_welcome};
use super::supervisor::{Ended, backoff, classify_close};
use super::tests::{
    accept_revision, answer, connect_for_creation_tests, frame, next_request, select_protocol, serve_one, until_closed,
    welcome,
};
use super::*;
use anyhow::anyhow;
use futures_util::{SinkExt, StreamExt};
use serde_json::json;

#[test]
fn close_codes_pick_reconnect_or_stop() {
    assert!(matches!(classify_close(None), Ended::Dropped(_)));
    assert!(matches!(classify_close(Some(&frame(1001, "keepalive timeout"))), Ended::Dropped(_)));
    assert!(matches!(classify_close(Some(&frame(1002, "no shared api revision"))), Ended::Final(_)));
    assert!(matches!(classify_close(Some(&frame(1000, ""))), Ended::Final(_)));
}

#[test]
fn only_the_exact_device_policy_close_stops_reconnection_for_1008() {
    let reason = "the device policy no longer allows this connection";
    assert!(matches!(classify_close(Some(&frame(1008, reason))), Ended::DevicePolicy));
    assert!(matches!(classify_close(Some(&frame(1001, reason))), Ended::Dropped(_)));
    for other in ["event backlog exceeded", "no shared api revision", "", &format!("{reason}.")] {
        assert!(matches!(classify_close(Some(&frame(1008, other))), Ended::Dropped(_)), "{other:?}");
    }
}

#[tokio::test]
async fn device_policy_close_ends_the_supervisor_without_replaying_a_mutation() {
    let (endpoint, peer) = serve_one(|mut ws| async move {
        assert_eq!(next_request(&mut ws).await["method"], "session.close_layer");
        ws.send(Message::Close(Some(frame(1008, "the device policy no longer allows this connection")))).await.unwrap();
    })
    .await;
    let (ctl, mut events) = Control::connect(&endpoint).await.unwrap();
    let err = ctl.call("session.close_layer", json!({})).await.unwrap_err();
    assert!(is_outcome_unknown(&err), "{err:#}");
    tokio::time::timeout(Duration::from_secs(2), async {
        assert!(matches!(events.recv().await, Some(Event::Gone(Disconnect::DevicePolicy))));
        assert!(events.recv().await.is_none());
    })
    .await
    .unwrap();
    let err = ctl.call("session.close_layer", json!({})).await.unwrap_err();
    assert!(is_not_submitted(&err), "{err:#}");
    peer.await.unwrap();
}

#[tokio::test]
async fn policy_close_before_welcome_stops_a_reconnect() {
    tokio::time::timeout(Duration::from_secs(4), async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let peer = tokio::spawn(async move {
            let mut first = accept_revision(&listener, API_REVISION, API_REVISION).await;
            first.send(Message::Close(Some(frame(1008, "event backlog exceeded")))).await.unwrap();
            let (stream, _) = listener.accept().await.unwrap();
            let mut next = tokio_tungstenite::accept_hdr_async(stream, select_protocol).await.unwrap();
            assert_eq!(next_request(&mut next).await["reconnect_token"], "fixture-token");
            next.send(Message::Close(Some(frame(1008, "the device policy no longer allows this connection"))))
                .await
                .unwrap();
            assert!(tokio::time::timeout(Duration::from_millis(500), listener.accept()).await.is_err());
        });
        let (_ctl, mut events) = Control::connect(&endpoint).await.unwrap();
        assert!(matches!(events.recv().await, Some(Event::Lost(why)) if why == "event backlog exceeded (1008)"));
        assert!(matches!(events.recv().await, Some(Event::Gone(Disconnect::DevicePolicy))));
        assert!(events.recv().await.is_none());
        peer.await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_submitter_past_the_live_check_cannot_enqueue_during_final_shutdown() {
    for close in [frame(1008, "the device policy no longer allows this connection"), frame(1000, "normal close")] {
        let (stop, stopping) = oneshot::channel();
        let (endpoint, peer) = serve_one(|mut ws| async move {
            stopping.await.unwrap();
            ws.send(Message::Close(Some(close))).await.unwrap();
        })
        .await;
        let (ctl, mut events) = Control::connect(&endpoint).await.unwrap();
        let target = (ctl.connection(), ctl.info.borrow().max_message_bytes);
        assert!(ctl.is_up());
        let late = ctl.clone();
        let (ready, queued) = oneshot::channel();
        let submitter = tokio::task::spawn_blocking(move || {
            let mut pending = late.pending.lock().unwrap();
            pending.insert("queued".into(), PendingReply { answer: PendingAnswer::Generic(ready), unsent: true });
            // Hold the drain open while the supervisor closes admission.
            stop.send(()).unwrap();
            let closed = tokio::runtime::Handle::current()
                .block_on(async { tokio::time::timeout(Duration::from_secs(2), late.out.closed()).await.is_ok() });
            drop(pending);
            assert!(closed, "the outgoing receiver must close before the drain");
            let (reply, _received) = oneshot::channel();
            let err = late
                .enqueue(target, "session.close_layer", json!({}), Some(PendingAnswer::Generic(reply)), None)
                .unwrap_err();
            assert!(is_not_submitted(&err), "{err:#}");
        });
        submitter.await.unwrap();
        assert!(is_not_submitted(&queued.await.unwrap().unwrap_err()));
        assert!(matches!(events.recv().await, Some(Event::Gone(_))));
        assert!(events.recv().await.is_none());
        assert!(ctl.pending.lock().unwrap().is_empty());
        peer.await.unwrap();
    }
}

const MINIMAL_WELCOME: &str =
    r#"{"type":"welcome","protocol":"rex.control.v1","api_revision":24,"limits":{"max_message_bytes":65536}}"#;

#[tokio::test]
async fn minimal_welcome_connects_both_clients() {
    use crate::session::{self, HostTarget};
    let view = json!({"session_id":"s", "revision":1, "windows":[]});
    for name in ["rex-tui", "rex-gui"] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let attach_view = view.clone();
        let peer = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_hdr_async(stream, select_protocol).await.unwrap();
            let hello = next_request(&mut ws).await;
            assert_eq!(hello["client"]["name"], name);
            assert!(hello.get("reconnect_token").is_none());
            ws.send(Message::text(MINIMAL_WELCOME)).await.unwrap();
            let bootstrap = next_request(&mut ws).await;
            assert_eq!(bootstrap["method"], "session.bootstrap");
            assert_eq!(bootstrap["payload"]["attach_session_ids"], json!([]));
            answer(&mut ws, &bootstrap, json!({"attach_all":{"sessions":[{"session_id":"s", "label":"Fixture"}]}}))
                .await;
            let attach = next_request(&mut ws).await;
            assert_eq!(attach["method"], "session.attach");
            assert_eq!(attach["payload"]["session_id"], "s");
            answer(&mut ws, &attach, json!({"view":attach_view})).await;
            let key = next_request(&mut ws).await;
            assert_eq!(key["method"], "client.key");
            assert_eq!(key["payload"]["block_id"], "b", "the server cannot route by client focus");
            assert_eq!(key["payload"]["key"]["key"], "arrow_down");
            answer(&mut ws, &key, json!({"handled":true})).await;
            if name == "rex-gui" {
                let details = next_request(&mut ws).await;
                assert_eq!(details["method"], "com.superlogical.terminal.program_resume_records");
                ws.send(Message::text(
                    json!({"type":"response", "id":details["id"], "error":{"code":"method_not_found"}}).to_string(),
                ))
                .await
                .unwrap();
            }
            let detach = next_request(&mut ws).await;
            assert_eq!(detach["method"], "session.detach");
            assert_eq!(detach["payload"]["session_id"], "s");
            answer(&mut ws, &detach, json!({})).await;
        });
        let (ctl, mut events, attached) = if name == "rex-tui" {
            let (ctl, events) = Control::connect(&endpoint).await.unwrap();
            let (rows, _) = session::bootstrap(&ctl).await.unwrap();
            let attached = session::attach(&ctl, &rows[0].id).await.unwrap();
            (ctl, events, attached)
        } else {
            let host = session::connect_host_target(
                &endpoint,
                name,
                Some("fixture"),
                HostTarget::Default,
                Duration::from_secs(3),
            )
            .await
            .unwrap();
            (host.ctl, host.events, host.view)
        };
        assert_eq!(attached, view);
        assert_eq!(
            ctl.connection_info().unwrap(),
            ConnectionInfo {
                revision: 24,
                server_min_revision: 0,
                server_max_revision: 24,
                server_range_reported: false,
                max_message_bytes: 65_536
            }
        );
        assert!(ctl.client_on_connection(ctl.connection()).is_none());
        let input = crate::input::TerminalInput::new(ctl.clone(), tokio::runtime::Handle::current(), |_| {});
        let key = crate::keys::RexKey::named("arrow_down").to_json();
        if name == "rex-gui" {
            input.physical_key("s", "b", key, &[], crate::input::PhysicalKey { code: 116, pair_release: false }, false);
        } else {
            input.key("s", Some("b"), key, &[]);
        }
        if name == "rex-gui" {
            assert!(ctl.request_program_resume(1, "s", "b").unwrap().await.is_none());
            assert!(ctl.program_resume_details_refused(1));
            assert!(ctl.request_program_resume(1, "s", "b").is_none());
        }
        assert_eq!(ctl.call("session.detach", json!({"session_id":"s"})).await.unwrap(), json!({}));
        peer.await.unwrap();
        assert!(matches!(events.recv().await, Some(Event::Gone(_))));
        assert!(events.recv().await.is_none());
        assert_eq!(ctl.connection(), 1);
    }
}

#[test]
fn minimal_welcome_validates_the_selection_and_present_bounds() {
    let welcome = parse_welcome(MINIMAL_WELCOME, 27).unwrap();
    assert!(welcome.token.is_none());
    assert!(!welcome.resumed);
    assert!(parse_welcome(MINIMAL_WELCOME, 23).is_err());
    for (field, value) in [
        ("api_revision", json!(19)),
        ("api_revision", json!("24")),
        ("api_min_revision", json!(25)),
        ("api_server_revision", Value::Null),
        ("api_server_revision", json!("24")),
        ("api_server_revision", json!(25)),
    ] {
        let mut welcome: Value = serde_json::from_str(MINIMAL_WELCOME).unwrap();
        welcome[field] = value;
        assert!(parse_welcome(&welcome.to_string(), API_REVISION).is_err(), "{field}");
    }
}

#[test]
fn welcome_validates_the_selected_revision_and_hides_peer_payloads() {
    let above = API_REVISION + 1;
    let mut w = welcome(API_REVISION, 0, above, "secret-fixture", false);
    w.as_object_mut().unwrap().remove("api_min_revision");
    assert_eq!(
        parse_welcome(&w.to_string(), API_REVISION).unwrap().info,
        ConnectionInfo {
            revision: API_REVISION,
            server_min_revision: 0,
            server_max_revision: above,
            server_range_reported: true,
            max_message_bytes: 1_048_576
        }
    );
    for (selection, min, max) in [
        (20, 0, 20),
        (21, 0, 21),
        (22, 0, 22),
        (23, 0, 23),
        (24, 10, 24),
        (25, 10, 25),
        (26, 10, 26),
        (27, 0, 27),
        (28, 0, 28),
        (29, 0, 29),
        (API_REVISION, 10, above),
    ] {
        assert_eq!(
            parse_welcome(&welcome(selection, min, max, "token", false).to_string(), API_REVISION)
                .unwrap()
                .info
                .revision,
            selection
        );
    }
    for mut w in [
        welcome(19, 0, 20, "secret-fixture", false),
        welcome(above, 0, above, "secret-fixture", false),
        welcome(20, 0, 21, "secret-fixture", false),
        welcome(20, 21, 22, "secret-fixture", false),
        welcome(20, 21, 19, "secret-fixture", false),
        welcome(20, 0, 19, "secret-fixture", false),
        welcome(0, 0, 0, "secret-fixture", false),
    ] {
        let err = parse_welcome(&w.to_string(), API_REVISION).err().unwrap();
        assert!(err.is::<CompatibilityError>());
        assert!(!err.to_string().contains("secret-fixture"));
        w["api_revision"] = json!("invalid");
        assert!(parse_welcome(&w.to_string(), API_REVISION).err().unwrap().is::<CompatibilityError>());
    }
    assert!(parse_welcome(r#"{"type":"welcome","protocol":"rex.control.v1"}"#, API_REVISION).is_err());
    let mut w = welcome(20, 0, 20, "secret-fixture", false);
    w["protocol"] = "unexpected".into();
    assert!(!parse_welcome(&w.to_string(), API_REVISION).err().unwrap().to_string().contains("secret-fixture"));
}

#[test]
fn stable_server_selects_only_the_highest_qualified_revision() {
    for (cap, selected) in [
        (None, 31),
        (Some("31"), 31),
        (Some("30"), 30),
        (Some("29"), 29),
        (Some("28"), 28),
        (Some("27"), 27),
        (Some("20"), 20),
    ] {
        let offer = offered_revision(cap);
        let w = welcome(selected, 0, 31, "fixture", false);
        assert_eq!(parse_welcome(&w.to_string(), offer).unwrap().info.revision, selected, "cap {cap:?}");
    }
    for cap in ["32", "39", "41", "47", "52", "55", "57", "65", "67", "68", "69", "70", "71", "72", "73", "74", "75"] {
        let stable = welcome(31, 0, 31, "fixture", false);
        assert_eq!(parse_welcome(&stable.to_string(), offered_revision(Some(cap))).unwrap().info.revision, 31);
    }

    let older = welcome(27, 0, 27, "fixture", false);
    let info = parse_welcome(&older.to_string(), offered_revision(None)).unwrap().info;
    assert_eq!((info.revision, info.server_min_revision, info.server_max_revision), (27, 0, 27));
}

#[test]
fn newer_servers_select_the_highest_qualified_revision() {
    for (server_max, cap, selected) in [
        (76, None, 75),
        (75, None, 75),
        (75, Some("74"), 74),
        (74, None, 74),
        (74, Some("73"), 73),
        (73, None, 73),
        (73, Some("72"), 72),
        (73, Some("71"), 71),
        (73, Some("70"), 70),
        (73, Some("69"), 69),
        (69, None, 69),
        (69, Some("68"), 68),
        (69, Some("67"), 67),
        (68, None, 68),
        (67, None, 67),
        (67, Some("65"), 65),
        (67, Some("57"), 57),
        (65, None, 65),
        (60, None, 60),
        (58, None, 58),
        (57, None, 57),
        (57, Some("56"), 56),
        (57, Some("55"), 55),
        (56, None, 56),
        (55, None, 55),
        (55, Some("54"), 54),
        (55, Some("53"), 53),
        (55, Some("52"), 52),
        (53, None, 53),
        (52, None, 52),
        (52, Some("51"), 51),
        (52, Some("48"), 48),
        (52, Some("47"), 47),
        (50, None, 50),
        (48, None, 48),
        (47, None, 47),
        (47, Some("46"), 46),
        (47, Some("42"), 42),
        (47, Some("41"), 41),
        (41, None, 41),
        (40, None, 40),
        (39, None, 39),
        (37, None, 37),
        (41, Some("40"), 40),
        (41, Some("39"), 39),
        (39, Some("33"), 33),
        (39, Some("32"), 32),
        (39, Some("31"), 31),
        (39, Some("20"), 20),
    ] {
        let offer = offered_revision(cap);
        assert_eq!(offer, cap.map_or(API_REVISION, |cap| cap.parse().unwrap()));
        let w = welcome(selected, 0, server_max, "fixture", false);
        assert_eq!(parse_welcome(&w.to_string(), offer).unwrap().info.revision, selected, "cap {cap:?}");
    }
    for cap in ["19", "76", "1000", "invalid"] {
        assert_eq!(offered_revision(Some(cap)), 75);
    }
    let wrong = welcome(76, 0, 76, "fixture", false);
    assert!(parse_welcome(&wrong.to_string(), offered_revision(None)).err().unwrap().is::<CompatibilityError>());
    let below = welcome(74, 0, 75, "fixture", false);
    assert!(parse_welcome(&below.to_string(), offered_revision(None)).err().unwrap().is::<CompatibilityError>());
}

#[test]
fn only_an_in_range_cap_changes_the_offer() {
    assert_eq!(offered_revision(Some("20")), 20);
    assert_eq!(offered_revision(Some("23")), 23);
    assert_eq!(offered_revision(Some(&API_REVISION.to_string())), API_REVISION);
    for cap in [None, Some("19"), Some("-20"), Some("not a revision"), Some(&(API_REVISION + 1).to_string())] {
        assert_eq!(offered_revision(cap), API_REVISION);
    }
}

#[test]
fn welcome_checks_the_actual_offer_when_capped() {
    let at_floor = welcome(20, 0, API_REVISION, "fixture", false);
    assert_eq!(parse_welcome(&at_floor.to_string(), 20).unwrap().info.revision, 20);
    let above_cap = welcome(API_REVISION, 0, API_REVISION, "fixture", false);
    let err = parse_welcome(&above_cap.to_string(), 20).err().unwrap();
    assert!(err.is::<CompatibilityError>());
    assert_eq!(unqualified_server_range(&err), None);
    assert_eq!(unqualified_server_revision(&err), None);
    let message = err.to_string();
    assert!(message.contains("offers r20–r20"));
    assert!(message.contains("Remove the REX_OX_API_REVISION cap"));
}

#[test]
fn a_capped_client_blames_the_server_when_it_is_below_the_floor() {
    let err = parse_welcome(&welcome(19, 19, 19, "fixture", false).to_string(), 20).err().unwrap();
    assert_eq!(unqualified_server_range(&err), Some((19, 19)));
    assert_eq!(unqualified_server_revision(&err), Some(19));
    let message = err.to_string();
    assert!(!message.contains("REX_OX_API_REVISION"), "{message}");
    assert!(message.contains("Use a compatible Rex client or server build"));
}

#[test]
fn r19_only_welcome_reports_a_server_below_the_floor() {
    let err = parse_welcome(&welcome(19, 19, 19, "fixture", false).to_string(), API_REVISION).err().unwrap();
    assert_eq!(unqualified_server_revision(&err), Some(19));
    let message = err.to_string();
    assert!(message.contains("server advertises r19–r19 and selected r19"));
    assert!(message.contains("supports r20–r75"));
    assert!(message.contains("Use a compatible Rex client or server build"));
}

#[test]
fn welcome_keeps_the_message_limit_the_server_states() {
    let mut w = welcome(20, 0, 20, "token", false);
    w["limits"]["max_message_bytes"] = 70_000.into();
    assert_eq!(parse_welcome(&w.to_string(), API_REVISION).unwrap().info.max_message_bytes, 70_000);
    w.as_object_mut().unwrap().remove("limits");
    assert_eq!(parse_welcome(&w.to_string(), API_REVISION).unwrap().info.max_message_bytes, MIN_MESSAGE_LIMIT);
}

#[test]
fn compatibility_close_is_distinct_from_backlog_and_reports_the_numeric_range() {
    let (min, max) = (API_REVISION + 1, API_REVISION + 2);
    let f = frame(1008, &format!("no common API revision: server speaks {min} to {max}, fixture secret"));
    let reason = incompatible_close(Some(&f), API_REVISION).unwrap().to_string();
    assert!(reason.contains(&format!("r{min}–r{max}")));
    assert!(reason.contains(&format!("r{API_MIN_REVISION}–r{API_REVISION}")));
    assert!(!reason.contains("fixture secret"));
    assert!(incompatible_close(Some(&frame(1008, "event backlog exceeded")), API_REVISION).is_none());
    assert!(incompatible_close(Some(&frame(1002, "no shared api revision")), API_REVISION).is_some());

    let only_r24 = frame(1008, "no common API revision: server speaks 24 to 24, client range is lower");
    let error = anyhow!(incompatible_close(Some(&only_r24), 20).unwrap());
    assert_eq!(unqualified_server_range(&error), None);
    let message = error.to_string();
    assert!(message.contains("server supports r24–r24"));
    assert!(message.contains("offers r20–r20"));
    assert!(message.contains("Remove the REX_OX_API_REVISION cap"));
}

#[test]
fn observed_compatibility_closes_keep_both_server_bounds() {
    for max in [19, 9] {
        let close = frame(
            1008,
            &format!("no common API revision: server speaks 0 to {max}, client needs 20 to 27; update the server"),
        );
        let err = anyhow!(incompatible_close(Some(&close), API_REVISION).unwrap()).context("handshake");
        assert_eq!(unqualified_server_range(&err), Some((0, max)));
        assert_eq!(unqualified_server_revision(&err), Some(max));
    }
}

#[test]
fn only_a_valid_server_range_below_the_floor_proves_the_server_is_old() {
    let below = API_MIN_REVISION - 1;
    let above = API_REVISION + 1;
    for (min, max, expected) in [(0, below, Some((0, below))), (above, above, None), (above, below, None)] {
        let rejected =
            parse_welcome(&welcome(max, min, max, "fixture", false).to_string(), API_REVISION).err().unwrap();
        assert_eq!(unqualified_server_range(&rejected.context("handshake")), expected);
    }
    for reason in [
        "no shared API revision",
        "no common API revision: server speaks unknown to 9, client needs more",
        "no common API revision: server speaks 19 to 9, client needs more",
        "no common API revision: server speaks 26 to 30, client needs more",
    ] {
        let err = incompatible_close(Some(&frame(1008, reason)), API_REVISION).unwrap().into();
        assert_eq!(unqualified_server_range(&err), None);
    }
    let contradictory =
        parse_welcome(&welcome(API_REVISION, 0, below, "fixture", false).to_string(), API_REVISION).err().unwrap();
    assert_eq!(unqualified_server_range(&contradictory), None);

    for key in ["api_revision", "api_server_revision"] {
        let mut malformed = welcome(0, 0, 0, "fixture", false);
        malformed.as_object_mut().unwrap().remove(key);
        let err = parse_welcome(&malformed.to_string(), API_REVISION).err().unwrap();
        assert_eq!(unqualified_server_range(&err), None);
        malformed[key] = "invalid".into();
        let err = parse_welcome(&malformed.to_string(), API_REVISION).err().unwrap();
        assert_eq!(unqualified_server_range(&err), None);
    }
}

#[tokio::test]
async fn block_rows_are_stamped_only_for_servers_that_report_their_interfaces() {
    let view = || {
        json!({"session_id": "s", "revision": 1, "windows": [{"window_id": "w", "layers": [{"kind": "tiled", "blocks": [
            {"block_id": "new", "flavor": "org.example.pane", "ui": ["terminal"]},
            {"block_id": "shell", "flavor": "com.superlogical.terminal.shell"},
        ]}]}]})
    };
    for revision in [41, 47] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let peer = tokio::spawn(async move {
            let mut ws = accept_revision(&listener, revision, revision).await;
            let request = next_request(&mut ws).await;
            answer(&mut ws, &request, view()).await;
            let created = json!({"type": "event", "seq": 1, "payload": {"type": "session_event", "payload": {
                "session_id": "s", "event": {"type": "block_created", "payload": {
                    "block_id": "late", "flavor": "com.superlogical.terminal.shell"
                }}
            }}});
            ws.send(Message::text(created.to_string())).await.unwrap();
            until_closed(ws).await;
        });
        let (ctl, mut events) = Control::connect(&endpoint).await.unwrap();
        let reply = ctl.call("session.view", json!({"session_id": "s"})).await.unwrap();
        let terminals: Vec<_> = crate::session::blocks(&reply)
            .filter(|row| crate::session::is_terminal(row))
            .map(|row| row["block_id"].as_str().unwrap())
            .collect();
        // Below r47 the flavor decides. At r47 only what `ui` lists is a terminal.
        assert_eq!(terminals, if revision == 47 { vec!["new"] } else { vec!["shell"] }, "r{revision}");
        let Some(Event::Server { event, .. }) = events.recv().await else { panic!("no event") };
        let row = &event["payload"]["event"]["payload"];
        assert_eq!(crate::session::is_terminal(row), revision < 47, "r{revision} block_created");
        ctl.close();
        peer.await.unwrap();
    }
}

#[tokio::test]
async fn host_drag_and_drop_members_leave_rows_and_block_created_unchanged() {
    let rows = |members: bool| {
        let mut rows = json!([
            {"block_id": "near", "flavor": "com.superlogical.terminal.shell", "ui": ["terminal"]},
            {"block_id": "far", "flavor": "com.superlogical.terminal.shell", "ui": ["terminal"]},
            {"block_id": "browser", "flavor": "com.superlogical.fs.browser", "ui": ["terminal"]},
            {"block_id": "canvas", "flavor": "org.example.pane", "ui": ["example-canvas"]},
        ]);
        if members {
            for row in rows.as_array_mut().unwrap().iter_mut().take(3) {
                row["drop"] = json!(["file", "directory"]);
            }
            rows[1]["host"] = json!("host:00000000-0000-4000-8000-000000000001");
            rows[2]["drag"] = json!(true);
            rows[3]["drag"] = json!(false);
            rows[3]["drop"] = Value::Null;
        }
        rows
    };
    let mut seen = Vec::new();
    for members in [false, true] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let peer = tokio::spawn(async move {
            let mut ws = accept_revision(&listener, 57, 57).await;
            let request = next_request(&mut ws).await;
            let view = json!({"session_id": "s", "revision": 1, "windows": [
                {"window_id": "w", "layers": [{"kind": "tiled", "blocks": rows(members)}]}
            ]});
            answer(&mut ws, &request, view).await;
            let mut late = rows(members)[1].clone();
            late["block_id"] = json!("late");
            let created = json!({"type": "event", "seq": 1, "payload": {"type": "session_event", "payload": {
                "session_id": "s", "event": {"type": "block_created", "payload": late}
            }}});
            ws.send(Message::text(created.to_string())).await.unwrap();
            until_closed(ws).await;
        });
        let (ctl, mut events) = Control::connect(&endpoint).await.unwrap();
        assert_eq!(ctl.connection_info().unwrap().revision, 57);
        let reply = ctl.call("session.view", json!({"session_id": "s"})).await.unwrap();
        let shown: Vec<_> = crate::session::blocks(&reply)
            .map(|row| (row["block_id"].as_str().unwrap().to_owned(), crate::block_view::Interface::of_row(row)))
            .collect();
        let Some(Event::Server { event, .. }) = events.recv().await else { panic!("no event") };
        let created = crate::block_view::Interface::of_row(&event["payload"]["event"]["payload"]);
        seen.push((shown, created));
        ctl.close();
        peer.await.unwrap();
    }
    assert_eq!(seen[0], seen[1]);
    let terminals: Vec<_> = seen[1].0.iter().filter(|(_, i)| i.is_terminal()).map(|(id, _)| id.as_str()).collect();
    assert_eq!(terminals, ["near", "far", "browser"]);
    assert!(seen[1].1.is_terminal());
}

#[tokio::test]
async fn reconnect_refreshes_negotiation_then_stops_on_an_explicit_incompatibility() {
    use tokio::net::TcpListener;
    use tokio_tungstenite::accept_hdr_async;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let peer = tokio::spawn(async move {
        for (i, token) in [None, Some("first"), Some("second")].into_iter().enumerate() {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = accept_hdr_async(stream, select_protocol).await.unwrap();
            let msg = ws.next().await.unwrap().unwrap().into_text().unwrap();
            let hello: Value = serde_json::from_str(msg.as_str()).unwrap();
            assert_eq!(hello["client"]["kind"], "app");
            assert_eq!(hello["api_min_revision"], API_MIN_REVISION);
            assert_eq!(hello["api_revision"], API_REVISION);
            assert_eq!(hello["reconnect_token"].as_str(), token);
            if i == 2 {
                ws.send(Message::Close(Some(frame(
                    1008,
                    "no common API revision: server speaks 1000 to 1001, client range is lower",
                ))))
                .await
                .unwrap();
                return;
            }
            let w = if i == 0 { welcome(20, 0, 20, "first", false) } else { welcome(24, 10, 24, "second", true) };
            ws.send(Message::text(w.to_string())).await.unwrap();
            ws.send(Message::text(r#"{"type":"future-message"}"#)).await.unwrap();
            let msg = ws.next().await.unwrap().unwrap().into_text().unwrap();
            let request: Value = serde_json::from_str(msg.as_str()).unwrap();
            assert_eq!(request["method"], "fixture.echo");
            let reply = json!({"type":"response", "id":request["id"], "payload":i});
            ws.send(Message::text(reply.to_string())).await.unwrap();
            let next = next_request(&mut ws).await;
            assert_eq!(next["method"], "fixture.next");
            answer(&mut ws, &next, json!("next")).await;
            // Drop the TCP connection to simulate a network failure.
        }
    });
    tokio::time::timeout(Duration::from_secs(4), async {
        let (ctl, mut events) = Control::connect(&endpoint).await.unwrap();
        assert_eq!(ctl.connection_info().unwrap().revision, 20);
        let first = ctl.connection();
        assert_eq!(ctl.local_socket(first), None);
        let reply = ctl.request_on_connection(first, "fixture.echo", json!({}));
        assert_eq!(ctl.call("fixture.next", json!({})).await.unwrap(), "next");
        assert_eq!(reply.await.unwrap(), 0);
        assert!(matches!(events.recv().await, Some(Event::Lost(_))));
        assert!(ctl.request_on_connection(first, "fixture.offline", json!({})).await.is_err());
        assert!(matches!(events.recv().await, Some(Event::Back { resumed: true, connection: 2 })));
        assert_eq!(ctl.connection_info().unwrap().revision, 24);
        assert_eq!(ctl.local_socket(ctl.connection()), None);
        assert!(ctl.call_on_connection(first, "fixture.stale", json!({})).await.is_err());
        assert!(ctl.request_on_connection(first, "fixture.stale", json!({})).await.is_err());
        // Simulate a send racing reconnect after the caller-side generation check.
        let (answer, discarded) = oneshot::channel();
        let (sent, receipt) = oneshot::channel();
        ctl.pending
            .lock()
            .unwrap()
            .insert("stale".into(), PendingReply { answer: PendingAnswer::Generic(answer), unsent: true });
        ctl.out
            .send(Outgoing::Request {
                id: "stale".into(),
                message: Message::text(r#"{"type":"request","id":"stale","method":"fixture.stale"}"#),
                connection: first,
                dispatched: Some(sent),
            })
            .unwrap();
        let err = discarded.await.unwrap().unwrap_err();
        assert!(!is_outcome_unknown(&err));
        assert!(receipt.await.is_err());
        let reply = ctl.request_on_connection(ctl.connection(), "fixture.echo", json!({}));
        assert_eq!(ctl.call("fixture.next", json!({})).await.unwrap(), "next");
        assert_eq!(reply.await.unwrap(), 1);
        assert!(matches!(events.recv().await, Some(Event::Lost(_))));
        assert!(matches!(events.recv().await, Some(Event::Gone(reason)) if reason.to_string().contains("r1000–r1001")));
        assert_eq!(ctl.connection_info(), None);
        peer.await.unwrap();
        assert!(events.recv().await.is_none());
    })
    .await
    .unwrap();
}

#[test]
fn backoff_grows_to_a_cap() {
    assert_eq!(backoff(0), Duration::from_millis(250));
    assert_eq!(backoff(2), Duration::from_secs(1));
    assert_eq!(backoff(9), Duration::from_secs(5));
}

#[tokio::test]
async fn restored_data_resume_inherits_only_its_own_connection_prompt_route() {
    let (address, peer) = serve_one(|mut peer| async move {
        let _ = peer.next().await;
    })
    .await;
    let (route, _active) = crate::ssh::ConnectionPrompts::new("fixture".into());
    let (control, _events) = route.scope(Control::connect(&address)).await.unwrap();
    // A data resume can start the forward before control's reconnect backoff expires.
    assert!(control.data_endpoint(&address).prompts.is_some());
    assert!(control.data_endpoint("unix:///lab/other.sock").prompts.is_none());
    control.close();
    peer.await.unwrap();
}

#[tokio::test]
async fn fresh_clients_and_inconsistent_resumes_break_continuity() {
    use tokio::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let (advance, mut steps) = mpsc::unbounded_channel();
    let peer = tokio::spawn(async move {
        for (resumed, client) in [(false, "first"), (false, "first"), (true, "first"), (true, "different")] {
            let (stream, _) = listener.accept().await.unwrap();
            let mut socket = tokio_tungstenite::accept_hdr_async(stream, select_protocol).await.unwrap();
            let hello = next_request(&mut socket).await;
            let mut reply = welcome(API_REVISION, API_MIN_REVISION, API_REVISION, "fixture", resumed);
            reply["client"]["id"] = json!(client);
            assert_eq!(hello["type"], "hello");
            socket.send(Message::text(reply.to_string())).await.unwrap();
            steps.recv().await.unwrap();
        }
    });
    tokio::time::timeout(Duration::from_secs(5), async {
        let (ctl, mut events) = connect_for_creation_tests(&endpoint, API_REVISION).await;
        assert!(ctl.same_client_on_connection(1, 1));
        for (generation, resumed, since) in [(2, false, 2), (3, true, 2), (4, true, 4)] {
            advance.send(()).unwrap();
            assert!(matches!(events.recv().await, Some(Event::Lost(_))));
            assert!(matches!(events.recv().await, Some(Event::Back { connection, resumed: r })
                if connection == generation && r == resumed));
            let replaced = ctl.wait_for_client_replacement(generation - 1);
            assert_eq!(futures_util::FutureExt::now_or_never(replaced).is_some(), since == generation);
            assert!(ctl.retains_server_client(since));
            assert!(!ctl.retains_server_client(since - 1));
            assert!(!ctl.retains_server_client(generation + 1));
            assert!(!ctl.same_client_on_connection(generation - 1, generation - 1));
            assert!(ctl.same_client_on_connection(since, generation));
            assert!(!ctl.same_client_on_connection(since - 1, generation));
            assert!(ctl.same_client_on_event(since, generation));
            assert!(!ctl.same_client_on_event(since - 1, generation));
            assert!(!ctl.same_client_on_event(since, generation + 1));
            assert!(!ctl.same_client_on_event(generation, generation - 1));
            assert_eq!(ctl.same_client_on_event(since, generation - 1), since < generation);
        }
        ctl.close();
        advance.send(()).unwrap();
        peer.await.unwrap();
    })
    .await
    .unwrap();
}
