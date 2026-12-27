use super::request::encode_request;
use super::tests::{
    TempDir, accept_revision, answer, connect_for_creation_tests, next_request, select_protocol, serve_one,
    until_closed, welcome,
};
use super::*;
use anyhow::anyhow;
use futures_util::{SinkExt, StreamExt};
use serde_json::json;
use tokio::time::Instant;

#[test]
fn request_limit_is_inclusive_and_counts_json_escapes() {
    let payload = json!({"text":"\"\né"});
    let message = encode_request("req-10", "fixture", payload.clone(), usize::MAX).unwrap();
    let bytes = message.len();
    assert_eq!(encode_request("req-10", "fixture", payload.clone(), bytes).unwrap(), message);
    assert_eq!(
        encode_request("req-10", "fixture", payload, bytes - 1).unwrap_err(),
        RequestTooLarge { bytes, limit: bytes - 1 }
    );
}

#[test]
fn rpc_status_is_a_fallback_not_an_override() {
    for (code, status, kind) in [
        ("not_found", Some(403), RpcKind::NotFound),
        ("conflict", None, RpcKind::Conflict),
        ("refused", Some(403), RpcKind::Refused),
        ("internal", Some(403), RpcKind::PermissionDenied),
        ("internal", Some(500), RpcKind::Other),
        ("future", Some(404), RpcKind::NotFound),
        ("future", Some(413), RpcKind::TooLarge),
        ("future", None, RpcKind::Other),
        ("timeout", None, RpcKind::TimedOut),
    ] {
        let error = anyhow!(RpcFailure::parse(&json!({"code":code,"status":status})));
        assert_eq!(rpc_error_status(&error), status);
        assert_eq!(rpc_error_kind(&error), Some(kind));
        assert!(!is_method_missing(&error));
        assert!(!is_outcome_unknown(&error));
    }
    assert_eq!(rpc_error_status(&anyhow!(RpcFailure::parse(&json!({"status":"403"})))), None);
}

#[tokio::test]
async fn generic_requests_and_sends_keep_private_lookups_off_the_wire() {
    for revision in [20, 30, 31] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let peer = async {
            let mut ws = accept_revision(&listener, revision, 31).await;
            let request = next_request(&mut ws).await;
            assert_eq!(request["method"], "block.method");
            assert_eq!(request["payload"]["method"], "program_resume_records_summary");
            answer(&mut ws, &request, json!("first")).await;
            let request = next_request(&mut ws).await;
            assert_eq!(request["method"], "client.action");
            assert_eq!(request["payload"]["action"], "fixture.benign");
            ws.send(Message::text(
                json!({"type":"response", "id":request["id"],
                "error":{"code":"not_found", "status":404, "message":"normal RPC error"}})
                .to_string(),
            ))
            .await
            .unwrap();
            assert!(ws.next().await.unwrap().unwrap().is_close());
        };
        let client = async {
            let (ctl, _) = connect_for_creation_tests(&endpoint, revision).await;
            let generation = ctl.connection();
            let mut lookups = Vec::new();
            for name in [program_resume::METHOD, "program_resume_records"] {
                for spelling in [name.to_owned(), format!(" {} ", name.to_ascii_uppercase())] {
                    lookups.push((spelling.clone(), json!({"args": {"fixture-payload-canary": true}})));
                    lookups.push((" BLOCK.METHOD ".into(), json!({"method": spelling})));
                    lookups.push(("client.action".into(), json!({"action": spelling})));
                }
            }
            for (method, payload) in lookups {
                for err in [
                    ctl.request(&method, payload.clone()).await.unwrap_err(),
                    ctl.request_on_connection(generation, &method, payload.clone()).await.unwrap_err(),
                ] {
                    assert!(is_not_submitted(&err));
                    assert_eq!(err.to_string(), program_resume::LOOKUP_REFUSAL);
                }
                ctl.send(&method, payload.clone());
                ctl.send_on_connection(generation, &method, payload);
            }
            let first = ctl.request("block.method", json!({"method":"program_resume_records_summary"}));
            let second = ctl.request("client.action", json!({"action":"fixture.benign"}));
            let err = second.await.unwrap_err();
            assert_eq!(rpc_error_details(&err), Some(("not_found", Some(404), "normal RPC error")));
            assert_eq!(first.await.unwrap(), "first");
            ctl.close();
        };
        tokio::time::timeout(Duration::from_secs(3), async { tokio::join!(peer, client) }).await.unwrap();
    }
    let err = one_shot_call_detailed(
        "http://127.0.0.1:0",
        "fixture",
        None,
        "client.action",
        json!({"action":program_resume::METHOD}),
        Duration::ZERO,
    )
    .await
    .unwrap_err();
    assert_eq!(err, OneShotError::ProgramResumePrivate);
    assert_eq!(err.to_string(), program_resume::LOOKUP_REFUSAL);
}

#[tokio::test]
async fn program_resume_ingress_delivers_only_typed_answers() {
    let wire = program_resume::stable_r31_fixture();
    let mut payload = wire["direct_reply"].clone();
    payload["records"][0]["future"] = json!("future-field-canary");
    let (endpoint, peer) = serve_one(move |mut ws| async move {
        for (code, block) in [(None, "b1"), (Some("private-code-canary"), "b2"), (Some("method_not_found"), "b3")] {
            let request = next_request(&mut ws).await;
            assert_eq!(request["method"], program_resume::METHOD);
            assert_eq!(request["payload"], json!({"session_id":"s", "block_id":block, "args":{}}));
            if let Some(code) = code {
                ws.send(Message::text(
                    json!({"type":"response", "id":request["id"],
                    "error":{"code":code, "message":"private-error-canary"}})
                    .to_string(),
                ))
                .await
                .unwrap();
            } else {
                answer(&mut ws, &request, payload.clone()).await;
            }
        }
        assert!(ws.next().await.unwrap().unwrap().is_close());
    })
    .await;
    tokio::time::timeout(Duration::from_secs(3), async {
        let (ctl, _events) = Control::connect_as(&endpoint, "fixture").await.unwrap();
        let connection = ctl.connection();
        let lookup = ctl.request_program_resume(connection, "s", "b1").unwrap();
        assert!(matches!(
            ctl.pending.lock().unwrap().values().next(),
            Some(PendingReply { answer: PendingAnswer::ProgramResume { revision: super::API_REVISION, .. }, .. })
        ));
        let details = lookup.await.unwrap();
        assert_eq!(details.records[0].program.as_deref(), Some("resume-demo"));
        assert_eq!(details.arguments[0].lines, ["-I", "fixture.py", "--restored"]);
        let output = format!("{details:?} {:?}", details.arguments[0].lines);
        for canary in ["LAB_ALPHA", "lab=only", "LAB_FAKE_TOKEN", "sk-test-SYNTHETIC-0000", "future-field-canary"] {
            assert!(!output.contains(canary));
        }
        assert!(ctl.request_program_resume(connection, "s", "b2").unwrap().await.is_none());
        assert!(!ctl.program_resume_details_refused(connection));
        assert!(ctl.request_program_resume(connection, "s", "b3").unwrap().await.is_none());
        assert!(ctl.program_resume_details_refused(connection));
        assert!(ctl.request_program_resume(connection, "s", "b4").is_none());
        assert!(ctl.pending.lock().unwrap().is_empty());
        ctl.close();
        peer.await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn oversized_requests_stay_off_the_wire() {
    for one_shot in [false, true] {
        let (endpoint, peer) = serve_one(move |mut ws| async move {
            if one_shot {
                assert!(matches!(ws.next().await, Some(Ok(Message::Close(_)))));
            } else {
                let request = next_request(&mut ws).await;
                assert_eq!(request["method"], "server.version");
                answer(&mut ws, &request, json!({"rex_version":"fixture"})).await;
            }
        })
        .await;
        // A UTF-8 character occupies more than one byte in the encoded request.
        let payload = json!({"label": "é".repeat(524_288)});
        if one_shot {
            let err =
                one_shot_call_detailed(&endpoint, "fixture", None, "session.create", payload, Duration::from_secs(2))
                    .await
                    .unwrap_err();
            assert!(err.to_string().contains("too large"), "{err}");
        } else {
            let (ctl, _) = Control::connect(&endpoint).await.unwrap();
            ctl.send("session.create", payload.clone());
            let err = ctl.call("session.create", payload).await.unwrap_err();
            assert!(is_not_submitted(&err), "{err}");
            assert!(!is_outcome_unknown(&err));
            assert_eq!(ctl.call("server.version", json!({})).await.unwrap()["rex_version"], "fixture");
        }
        peer.await.unwrap();
    }
}

#[tokio::test]
async fn wire_error_status_classifies_unspecified_codes() {
    for one_shot in [false, true] {
        let (endpoint, peer) = serve_one(|mut ws| async move {
            let req = next_request(&mut ws).await;
            ws.send(Message::text(
                json!({"type":"response", "id":req["id"],
                "error":{"code":"internal", "status":403, "message":"fixture detail"}})
                .to_string(),
            ))
            .await
            .unwrap();
            let _ = ws.next().await;
        })
        .await;
        let kind = if one_shot {
            one_shot_call_detailed(&endpoint, "fixture", None, "server.status", json!({}), Duration::from_secs(2))
                .await
                .unwrap_err()
                .into_probe_error()
        } else {
            let (ctl, _) = Control::connect(&endpoint).await.unwrap();
            let err = ctl.call("server.status", json!({})).await.unwrap_err();
            assert_eq!(rpc_error_code(&err), Some("internal"));
            assert!(!is_unanswered(&err));
            ctl.close();
            classify_probe_error(&err)
        };
        assert_eq!(kind, ProbeError::AuthRequired);
        peer.await.unwrap();
    }
}

#[tokio::test]
async fn an_unanswered_request_fails_at_its_deadline_and_its_late_answer_is_dropped() {
    let (gave_up, late) = oneshot::channel();
    let (endpoint, peer) = serve_one(|mut ws| async move {
        let ignored = next_request(&mut ws).await;
        late.await.unwrap();
        answer(&mut ws, &ignored, json!("late")).await;
        let next = next_request(&mut ws).await;
        answer(&mut ws, &next, json!("on time")).await;
        until_closed(ws).await;
    })
    .await;
    let (ctl, mut events) = Control::connect(&endpoint).await.unwrap();
    assert_eq!(ctl.local_peer_pid(ctl.connection()), None);

    let within = Duration::from_millis(100);
    let started = Instant::now();
    let err = ctl.call_within("session.close_layer", json!({}), within).await.unwrap_err();
    assert!(started.elapsed() >= within);
    assert!(is_unanswered(&err));
    assert_eq!(err.to_string(), "the Rex server didn't answer within 100ms");
    assert!(ctl.pending.lock().unwrap().is_empty());

    gave_up.send(()).unwrap();
    assert_eq!(ctl.call("session.view", json!({})).await.unwrap(), "on time");
    ctl.send("client.key", json!({"key": "a"}));
    assert!(ctl.pending.lock().unwrap().is_empty());
    assert!(events.try_recv().is_err());
    ctl.close();
    peer.await.unwrap();
}

#[tokio::test]
async fn dropping_a_request_waiter_discards_its_reply_without_cancelling_the_wire_request() {
    let (dropped, late) = oneshot::channel();
    let (endpoint, peer) = serve_one(|mut ws| async move {
        let cancelled = next_request(&mut ws).await;
        late.await.unwrap();
        answer(&mut ws, &cancelled, json!("not for the client")).await;
        let next = next_request(&mut ws).await;
        answer(&mut ws, &next, json!("kept")).await;
        until_closed(ws).await;
    })
    .await;
    let (ctl, _events) = Control::connect(&endpoint).await.unwrap();
    let reply = ctl.request("session.view", json!({}));
    assert_eq!(ctl.pending.lock().unwrap().len(), 1);
    drop(reply);
    assert!(ctl.pending.lock().unwrap().is_empty());
    dropped.send(()).unwrap();
    assert_eq!(ctl.call("session.view", json!({})).await.unwrap(), "kept");
    ctl.close();
    peer.await.unwrap();
}

#[tokio::test]
async fn an_action_outlasts_the_default_deadline_that_other_methods_get() {
    let (endpoint, peer) = serve_one(|mut ws| async move {
        let action = next_request(&mut ws).await;
        assert_eq!(action["method"], "client.action");
        tokio::time::sleep(Duration::from_millis(150)).await;
        answer(&mut ws, &action, json!({"client_actions": []})).await;
        assert_eq!(next_request(&mut ws).await["method"], "session.view");
        until_closed(ws).await;
    })
    .await;
    let (mut ctl, _events) = Control::connect(&endpoint).await.unwrap();
    ctl.answer_within = Duration::from_millis(50);

    let started = Instant::now();
    let done = ctl.call("client.action", json!({"action": "slow"})).await.unwrap();
    assert_eq!(done, json!({"client_actions": []}));
    assert!(started.elapsed() > ctl.answer_within);

    let err = ctl.call("session.view", json!({})).await.unwrap_err();
    assert_eq!(err.downcast_ref::<Unanswered>().unwrap().waited, ctl.answer_within);
    assert!(ctl.pending.lock().unwrap().is_empty());
    ctl.close();
    peer.await.unwrap();
}

#[tokio::test]
async fn local_peer_pid_belongs_to_the_active_unix_connection() {
    use tokio::net::UnixListener;
    use tokio_tungstenite::accept_hdr_async;

    let tmp = TempDir::new("peer-pid");
    let sock = tmp.sock();
    let listener = UnixListener::bind(&sock).unwrap();
    let (drop_first, first_done) = oneshot::channel();
    let (resume, resume_ready) = oneshot::channel();
    let peer = tokio::spawn(async move {
        let mut gates = Some((first_done, resume_ready));
        for resumed in [false, true] {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = accept_hdr_async(stream, select_protocol).await.unwrap();
            ws.next().await.unwrap().unwrap();
            let mut w = welcome(API_REVISION, API_MIN_REVISION, API_REVISION, "fixture", resumed);
            w["pid"] = json!(u32::MAX);
            ws.send(Message::text(w.to_string())).await.unwrap();
            if let Some((done, ready)) = gates.take() {
                done.await.unwrap();
                drop(ws);
                ready.await.unwrap();
            } else {
                assert!(matches!(ws.next().await, Some(Ok(Message::Close(_)))));
            }
        }
    });

    tokio::time::timeout(Duration::from_secs(4), async {
        let (ctl, mut events) = Control::connect(&sock).await.unwrap();
        let first = ctl.connection();
        let pid = Some(std::process::id());
        assert_eq!(ctl.local_peer_pid(first), pid);
        let first_socket = ctl.local_socket(first).expect("direct Unix socket identity");
        assert_eq!(ctl.local_socket_at(first, &sock), Some(first_socket));
        for other in ["unix:///lab/other.sock", "ssh://example.invalid", "http://127.0.0.1:7297", "./relative"] {
            assert_eq!(ctl.local_socket_at(first, other), None);
        }
        assert_eq!(ctl.local_peer_pid(first + 1), None);
        assert_eq!(ctl.local_socket(first + 1), None);
        drop_first.send(()).unwrap();
        assert!(matches!(events.recv().await, Some(Event::Lost(_))));
        assert_eq!(ctl.local_peer_pid(first), None);
        assert_eq!(ctl.local_socket(first), None);
        resume.send(()).unwrap();
        ctl.wait_up().await;
        let second = ctl.connection();
        assert_eq!(second, first + 1);
        assert_eq!(ctl.local_peer_pid(first), None);
        assert_eq!(ctl.local_socket(first), None);
        assert_eq!(ctl.local_peer_pid(second), pid);
        let second_socket = ctl.local_socket(second).expect("reconnected Unix socket identity");
        assert_ne!(first_socket.cookie, second_socket.cookie);
        assert_eq!(ctl.local_socket_at(first, &sock), None);
        assert_eq!(ctl.local_socket_at(second, &sock), Some(second_socket));
        assert!(matches!(events.recv().await, Some(Event::Back { resumed: true, connection }) if connection == second));
        ctl.close();
        assert!(events.recv().await.is_none());
        assert_eq!(ctl.local_peer_pid(second), None);
        assert_eq!(ctl.local_socket(second), None);
        peer.await.unwrap();
    })
    .await
    .unwrap();
}
