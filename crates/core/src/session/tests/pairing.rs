//! Exercises local device pairing parsing, privacy and calls with synthetic fixtures.

use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use futures_util::{SinkExt, StreamExt};
use tokio_tungstenite::tungstenite::Message;

use super::*;
use crate::control::{
    API_REVISION,
    test_support::{SHORT_REPLY_DEADLINE, with_short_reply_deadlines},
    tests::{answer, next_request, select_protocol, serve_one, until_closed, welcome},
};

const REQUEST_ID: &str = "nodekey:abababababababababababababababababababababababababababababababab";
const DEVICE_ID: &str = "nodekey:cdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcd";
const CODE: &str = "604219";
const LINK: &str = "rex://pair?a=fixture.example.invalid&n=Lab%20Alpha&t=fixture-token";

#[test]
fn pairing_status_parses_every_member() {
    let status = PairingStatus::parse(&json!({
        "state": "on",
        "error": "fixture: pairing is offline",
        "open_until": "2026-12-17T22:00:31.916957952Z",
        "request": {
            "device_id": REQUEST_ID,
            "name": "lab-beta",
            "code": CODE,
            "requested_at": "2026-12-17T21:55:44.124987697Z"
        },
        "devices": [{
            "id": DEVICE_ID,
            "name": "lab-gamma",
            "paired_at": "2026-12-17T21:54:16Z",
            "connected": true
        }]
    }))
    .unwrap();
    assert_eq!(status.state, PairingState::On);
    assert_eq!(status.error.as_deref(), Some("fixture: pairing is offline"));
    assert_eq!(status.open_until.as_deref(), Some("2026-12-17T22:00:31.916957952Z"));
    let request = status.request.unwrap();
    assert_eq!(request.device_id, DeviceId::parse(REQUEST_ID).unwrap());
    assert_eq!(request.device_id.short(), "abababababab");
    assert_eq!(request.code.grouped(), "604 219");
    assert_eq!(request.code.spoken(), "6 0 4 2 1 9");
    assert_eq!(request.name.as_deref(), Some("lab-beta"));
    assert_eq!(request.requested_at, "2026-12-17T21:55:44.124987697Z");
    let [device] = status.devices.as_slice() else { panic!("expected one device") };
    assert_eq!(device.id, DeviceId::parse(DEVICE_ID).unwrap());
    assert_eq!(device.id.short(), "cdcdcdcdcdcd");
    assert_eq!(device.name.as_deref(), Some("lab-gamma"));
    assert_eq!(device.paired_at.as_deref(), Some("2026-12-17T21:54:16Z"));
    assert!(device.connected);

    let minimal = PairingStatus::parse(&json!({"state": "off"})).unwrap();
    assert_eq!(minimal.state, PairingState::Off);
    assert_eq!(minimal.error, None);
    assert_eq!(minimal.open_until, None);
    assert!(minimal.request.is_none());
    assert!(minimal.devices.is_empty());
}

#[test]
fn unknown_state_reads_as_starting() {
    for (reported, expected) in [
        ("off", PairingState::Off),
        ("starting", PairingState::Starting),
        ("on", PairingState::On),
        ("future-state", PairingState::Starting),
        ("", PairingState::Starting),
    ] {
        let status = PairingStatus::parse(&json!({"state": reported})).unwrap();
        assert_eq!(status.state, expected, "state {reported:?}");
    }
}

#[test]
fn missing_member_is_none() {
    for value in [
        json!({}),
        json!("x"),
        json!(null),
        json!([]),
        json!({"pairing": "x"}),
        json!({"pairing": {}}),
        json!({"state": 42}),
        json!({"state": null}),
    ] {
        assert_eq!(PairingStatus::parse(&value), None, "value {value}");
    }
}

#[test]
fn malformed_request_and_devices_are_dropped() {
    let valid_device = json!({"id": DEVICE_ID, "name": "lab-gamma"});
    let bad_ids = [
        "nodekey:",
        "nodekey:abab",
        "nodekey:ABABABABABABABABABABABABABABABABABABABABABABABABABABABABABABABAB",
        "other:abababababababababababababababababababababababababababababababab",
    ];
    for id in bad_ids {
        let status = PairingStatus::parse(&json!({
            "state": "on",
            "request": {"device_id": id, "code": CODE, "requested_at": "2026-12-17T21:55:44Z"},
            "devices": [{"id": id}]
        }))
        .unwrap();
        assert!(status.request.is_none(), "id {id}");
        assert!(status.devices.is_empty(), "id {id}");
    }
    for request in [
        json!({"code": CODE, "requested_at": "2026-12-17T21:55:44Z"}),
        json!({"device_id": REQUEST_ID, "requested_at": "2026-12-17T21:55:44Z"}),
        json!({"device_id": REQUEST_ID, "code": "12345", "requested_at": "2026-12-17T21:55:44Z"}),
        json!({"device_id": REQUEST_ID, "code": "12345a", "requested_at": "2026-12-17T21:55:44Z"}),
        json!({"device_id": REQUEST_ID, "code": CODE}),
        json!({"device_id": REQUEST_ID, "code": CODE, "requested_at": ""}),
        json!("not an object"),
    ] {
        let status = PairingStatus::parse(&json!({"state": "on", "request": request})).unwrap();
        assert!(status.request.is_none(), "request {request}");
    }
    let status = PairingStatus::parse(&json!({
        "state": "on",
        "devices": [
            {"id": "nodekey:bad"},
            {"name": "no id"},
            "not an object",
            null,
            valid_device,
            {"id": DEVICE_ID, "connected": true}
        ]
    }))
    .unwrap();
    assert_eq!(status.devices.len(), 2);
    assert_eq!(status.devices[0].id, DeviceId::parse(DEVICE_ID).unwrap());
    assert!(!status.devices[0].connected);
    assert!(status.devices[1].connected);
}

#[test]
fn code_and_link_debug_are_redacted() {
    let status = PairingStatus::parse(&json!({
        "state": "on",
        "request": {
            "device_id": REQUEST_ID,
            "name": "lab-beta",
            "code": CODE,
            "requested_at": "2026-12-17T21:55:44Z"
        }
    }))
    .unwrap();
    let status_debug = format!("{status:?}");
    let code = PairingCode::parse(CODE).unwrap();
    let link = PairingLink::new(LINK);
    let code_debug = format!("{code:?}");
    let link_debug = format!("{link:?}");
    for secret in [CODE, "604 219", "6 0 4 2 1 9", LINK, "fixture-token"] {
        assert!(!status_debug.contains(secret), "status debug leaked {secret}: {status_debug}");
        assert!(!code_debug.contains(secret), "code debug leaked {secret}: {code_debug}");
        assert!(!link_debug.contains(secret), "link debug leaked {secret}: {link_debug}");
    }
    assert!(status_debug.contains("PairingCode(<redacted>)"));
    assert_eq!(code_debug, "PairingCode(<redacted>)");
    assert_eq!(link_debug, "PairingLink(<redacted>)");
}

#[test]
fn display_name_strips_controls_and_bidi_and_caps_length() {
    assert_eq!(display_name(None), None);
    assert_eq!(display_name(Some("")), None);
    assert_eq!(display_name(Some(" \t\r\n ")), None);
    assert_eq!(
        display_name(Some("\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2066}\u{2067}\u{2068}\u{2069}\u{200E}\u{200F}")),
        None
    );
    assert_eq!(display_name(Some(" \u{200F}Lab\u{202A}\tAlpha\n\u{2066}\u{200E} ")), Some("LabAlpha".to_owned()));
    assert_eq!(display_name(Some("Lab   Alpha")), Some("Lab   Alpha".to_owned()));
    let exact = "a".repeat(64);
    assert_eq!(display_name(Some(&exact)), Some(exact.clone()));
    let long = "b".repeat(100);
    let capped = display_name(Some(&long)).unwrap();
    assert_eq!(capped.chars().count(), 64);
    assert!(capped.ends_with('…'));
    assert_eq!(capped, format!("{}…", "b".repeat(63)));
}

#[tokio::test]
async fn pairing_calls_send_exact_payloads() {
    let (endpoint, peer) = serve_one(|mut ws| async move {
        let req = next_request(&mut ws).await;
        assert_eq!(req["method"], "server.pairing.open");
        assert_eq!(req["payload"], json!({"name": "Lab Alpha"}));
        answer(&mut ws, &req, json!({"link": LINK, "pairing": {"state": "on", "open_until": "2026-12-17T22:00:31Z"}}))
            .await;

        let req = next_request(&mut ws).await;
        assert_eq!(req["method"], "server.pairing.open");
        assert_eq!(req["payload"], json!({}));
        answer(&mut ws, &req, json!({"link": LINK, "pairing": {"state": "on", "open_until": "2026-12-17T22:00:31Z"}}))
            .await;

        let req = next_request(&mut ws).await;
        assert_eq!(req["method"], "server.pairing.open");
        assert_eq!(req["payload"], json!({}));
        answer(&mut ws, &req, json!({"link": LINK, "pairing": {"state": "starting"}})).await;

        let req = next_request(&mut ws).await;
        assert_eq!(req["method"], "server.pairing.confirm");
        assert_eq!(req["payload"], json!({"device_id": REQUEST_ID}));
        answer(
            &mut ws,
            &req,
            json!({"pairing": {"state": "on", "devices": [{
                "id": DEVICE_ID, "name": "lab-gamma", "connected": true
            }]}}),
        )
        .await;

        let req = next_request(&mut ws).await;
        assert_eq!(req["method"], "server.pairing.reject");
        assert_eq!(req["payload"], json!({"device_id": REQUEST_ID}));
        answer(&mut ws, &req, json!({"pairing": {"state": "on", "open_until": "2026-12-17T22:00:31Z"}})).await;

        let req = next_request(&mut ws).await;
        assert_eq!(req["method"], "server.pairing.remove");
        assert_eq!(req["payload"], json!({"device_id": DEVICE_ID}));
        answer(&mut ws, &req, json!({"pairing": {"state": "on"}})).await;

        let req = next_request(&mut ws).await;
        assert_eq!(req["method"], "server.pairing.close");
        assert_eq!(req["payload"], json!({}));
        answer(&mut ws, &req, json!({"pairing": {"state": "off"}})).await;

        until_closed(ws).await;
    })
    .await;
    let (ctl, _events) = Control::connect(&endpoint).await.unwrap();
    let connection = ctl.connection();

    let (link, opened) = pairing_open(&ctl, connection, Some("Lab Alpha")).await.unwrap();
    assert_eq!(link.as_str(), LINK);
    assert_eq!(opened.state, PairingState::On);
    assert_eq!(opened.open_until.as_deref(), Some("2026-12-17T22:00:31Z"));

    let (_link, unnamed) = pairing_open(&ctl, connection, None).await.unwrap();
    assert_eq!(unnamed.state, PairingState::On);
    let (_link, blank) = pairing_open(&ctl, connection, Some("   ")).await.unwrap();
    assert_eq!(blank.state, PairingState::Starting);

    let request_id = DeviceId::parse(REQUEST_ID).unwrap();
    let device_id = DeviceId::parse(DEVICE_ID).unwrap();
    let confirmed = pairing_confirm(&ctl, connection, &request_id).await.unwrap();
    assert_eq!(confirmed.state, PairingState::On);
    assert_eq!(confirmed.devices.len(), 1);
    assert_eq!(confirmed.devices[0].id, device_id);
    assert!(confirmed.devices[0].connected);

    let rejected = pairing_reject(&ctl, connection, &request_id).await.unwrap();
    assert_eq!(rejected.open_until.as_deref(), Some("2026-12-17T22:00:31Z"));

    let removed = pairing_remove(&ctl, connection, &device_id).await.unwrap();
    assert_eq!(removed.state, PairingState::On);
    assert!(removed.devices.is_empty());

    let closed = pairing_close(&ctl, connection).await.unwrap();
    assert_eq!(closed.state, PairingState::Off);

    ctl.close();
    peer.await.unwrap();
}

async fn rpc_failure(code: &str, status: Option<u16>) -> PairingFailure {
    let code = code.to_owned();
    let (endpoint, peer) = serve_one(move |mut ws| async move {
        let req = next_request(&mut ws).await;
        assert_eq!(req["method"], "server.pairing.confirm");
        let mut error = json!({"code": code, "message": "fixture detail"});
        if let Some(status) = status {
            error["status"] = json!(status);
        }
        let reply = json!({"type": "response", "id": req["id"], "error": error});
        ws.send(Message::text(reply.to_string())).await.unwrap();
        until_closed(ws).await;
    })
    .await;
    let (ctl, _events) = Control::connect(&endpoint).await.unwrap();
    let device_id = DeviceId::parse(REQUEST_ID).unwrap();
    let err = pairing_confirm(&ctl, ctl.connection(), &device_id).await.unwrap_err();
    ctl.close();
    peer.await.unwrap();
    PairingFailure::classify(&err)
}

#[derive(Clone, Copy)]
enum UnknownMode {
    Lost,
    Unanswered,
}

async fn unknown_failure(mode: UnknownMode) -> (PairingFailure, usize) {
    let count = Arc::new(AtomicUsize::new(0));
    let peer_count = count.clone();
    let (endpoint, peer) = match mode {
        UnknownMode::Lost => {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let endpoint = format!("http://{}", listener.local_addr().unwrap());
            let peer = tokio::spawn(async move {
                let mut requests = 0usize;
                let (stream, _) = listener.accept().await.unwrap();
                let mut ws = tokio_tungstenite::accept_hdr_async(stream, select_protocol).await.unwrap();
                ws.next().await.unwrap().unwrap();
                ws.send(Message::text(welcome(API_REVISION, 0, API_REVISION, "token", false).to_string()))
                    .await
                    .unwrap();
                let first = next_request(&mut ws).await;
                assert_eq!(first["method"], "server.pairing.confirm");
                assert_eq!(first["payload"], json!({"device_id": REQUEST_ID}));
                requests += 1;
                drop(ws);
                // Count requests on any connection the client opens after the loss too.
                while let Ok(Ok((stream, _))) =
                    tokio::time::timeout(Duration::from_millis(600), listener.accept()).await
                {
                    let Ok(mut ws) = tokio_tungstenite::accept_hdr_async(stream, select_protocol).await else {
                        break;
                    };
                    if ws.next().await.is_none() {
                        break;
                    }
                    let _ = ws
                        .send(Message::text(welcome(API_REVISION, 0, API_REVISION, "token", false).to_string()))
                        .await;
                    while let Ok(Some(Ok(frame))) = tokio::time::timeout(Duration::from_millis(600), ws.next()).await {
                        match frame {
                            Message::Text(text) => {
                                let request: Value = serde_json::from_str(text.as_str()).unwrap();
                                if request.get("method").is_some() {
                                    requests += 1;
                                }
                            }
                            Message::Close(_) => break,
                            _ => {}
                        }
                    }
                }
                peer_count.store(requests, Ordering::SeqCst);
            });
            (endpoint, peer)
        }
        UnknownMode::Unanswered => {
            let (endpoint, peer) = serve_one(move |mut ws| async move {
                let first = next_request(&mut ws).await;
                assert_eq!(first["method"], "server.pairing.confirm");
                assert_eq!(first["payload"], json!({"device_id": REQUEST_ID}));
                let mut requests = 1usize;
                while let Some(frame) = ws.next().await {
                    match frame.unwrap() {
                        Message::Text(text) => {
                            let request: Value = serde_json::from_str(text.as_str()).unwrap();
                            if request.get("method").is_some() {
                                requests += 1;
                            }
                        }
                        Message::Close(_) => break,
                        _ => {}
                    }
                }
                peer_count.store(requests, Ordering::SeqCst);
            })
            .await;
            (endpoint, peer)
        }
    };
    let err = with_short_reply_deadlines(async {
        let (ctl, _events) = Control::connect(&endpoint).await.unwrap();
        let device_id = DeviceId::parse(REQUEST_ID).unwrap();
        let err = pairing_confirm(&ctl, ctl.connection(), &device_id).await.unwrap_err();
        ctl.close();
        err
    })
    .await;
    tokio::time::timeout(Duration::from_secs(2), peer).await.unwrap().unwrap();
    (PairingFailure::classify(&err), count.load(Ordering::SeqCst))
}

#[tokio::test]
async fn pairing_failure_classifies_codes() {
    for (code, status, expected) in [
        ("not_found", None, PairingFailure::NotFound),
        ("conflict", None, PairingFailure::Conflict),
        ("not_supported", None, PairingFailure::NotSupported),
        ("bad_request", Some(400), PairingFailure::BadRequest),
        ("forbidden", Some(403), PairingFailure::Forbidden),
        ("forbidden", None, PairingFailure::Forbidden),
        ("internal", Some(403), PairingFailure::Forbidden),
        ("timeout", None, PairingFailure::ServerTimeout),
        ("method_not_found", None, PairingFailure::Unavailable),
        ("revision_too_low", None, PairingFailure::Unavailable),
        ("internal", Some(500), PairingFailure::Other),
        ("future_error", None, PairingFailure::Other),
    ] {
        assert_eq!(rpc_failure(code, status).await, expected, "code {code} status {status:?}");
    }
    for mode in [UnknownMode::Lost, UnknownMode::Unanswered] {
        let (failure, requests) = tokio::time::timeout(Duration::from_secs(3), unknown_failure(mode)).await.unwrap();
        assert_eq!(failure, PairingFailure::Unknown);
        assert_eq!(requests, 1, "an unknown pairing call must not be sent again");
    }
}

#[tokio::test]
async fn open_waits_past_answer_within() {
    let (endpoint, peer) = serve_one(|mut ws| async move {
        let req = next_request(&mut ws).await;
        assert_eq!(req["method"], "server.pairing.open");
        assert_eq!(req["payload"], json!({}));
        tokio::time::sleep(SHORT_REPLY_DEADLINE * 2).await;
        answer(&mut ws, &req, json!({"link": LINK, "pairing": {"state": "on", "open_until": "2026-12-17T22:00:31Z"}}))
            .await;
        until_closed(ws).await;
    })
    .await;
    let started = Instant::now();
    let result = with_short_reply_deadlines(async {
        let (ctl, _events) = Control::connect(&endpoint).await.unwrap();
        let result = pairing_open(&ctl, ctl.connection(), None).await;
        ctl.close();
        result
    })
    .await;
    let (link, status) = result.unwrap();
    assert_eq!(link.as_str(), LINK);
    assert_eq!(status.state, PairingState::On);
    assert!(started.elapsed() > SHORT_REPLY_DEADLINE);
    peer.await.unwrap();
}
