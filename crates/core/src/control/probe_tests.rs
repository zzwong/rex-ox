use super::tests::{TempDir, answer, frame, next_request, select_protocol, welcome};
use super::*;
use anyhow::anyhow;
use futures_util::{SinkExt, StreamExt};
use serde_json::json;
use tokio_tungstenite::tungstenite;

#[test]
fn probe_distinguishes_certificate_failures_from_other_tls_errors() {
    use rustls::{CertificateError, Error};
    use std::io;
    use tungstenite::error::TlsError;

    let unknown_issuer = Error::InvalidCertificate(CertificateError::UnknownIssuer);
    for err in [
        anyhow!(unknown_issuer.clone()),
        anyhow!(io::Error::new(io::ErrorKind::InvalidData, unknown_issuer.clone())),
        anyhow!(tungstenite::Error::Io(io::Error::new(io::ErrorKind::InvalidData, unknown_issuer.clone()))),
        anyhow!(tungstenite::Error::Tls(TlsError::from(unknown_issuer))),
    ] {
        let err = err.context("connect https://credential-fixture@host.invalid");
        let ProbeError::InvalidCertificate(reason) = classify_probe_error(&err) else {
            panic!("missing certificate error")
        };
        assert_eq!(reason, CertificateProblem::UnknownIssuer);
        assert_eq!(reason.to_string(), "The certificate issuer is unknown (UnknownIssuer).");
        assert_eq!(classify_probe_error(&err).label(), "TLS error");
    }

    let name_mismatch = Error::InvalidCertificate(CertificateError::NotValidForNameContext {
        expected: "host.invalid".try_into().unwrap(),
        presented: vec!["private-fixture.invalid".into()],
    });
    let ProbeError::InvalidCertificate(reason) = classify_probe_error(&anyhow!(name_mismatch)) else {
        panic!("missing certificate error")
    };
    assert_eq!(reason, CertificateProblem::NameMismatch);
    assert_eq!(reason.detail(), "The certificate does not match the host name.");

    let generic = io::Error::new(io::ErrorKind::InvalidData, Error::General("UnknownIssuer".into()));
    let generic = anyhow!(tungstenite::Error::Io(generic));
    assert_eq!(classify_probe_error(&generic), ProbeError::Tls);
    assert_eq!(classify_probe_error(&anyhow!(tungstenite::Error::Tls(TlsError::InvalidDnsName))), ProbeError::Tls);
}

#[tokio::test]
async fn observer_is_not_an_app_and_leaves_retry_to_its_caller() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let peer = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_hdr_async(stream, select_protocol).await.unwrap();
        let msg = ws.next().await.unwrap().unwrap().into_text().unwrap();
        let hello: Value = serde_json::from_str(&msg).unwrap();
        assert_eq!(hello["client"]["kind"], "other");
        assert_eq!(hello["api_min_revision"], 20);
        assert_eq!(hello["api_revision"], API_REVISION);
        ws.send(Message::text(welcome(31, 0, 31, "fixture", false).to_string())).await.unwrap();
    });
    let (_ctl, mut events) = Control::connect_observer(&endpoint, "observer").await.unwrap();
    peer.await.unwrap();
    assert!(matches!(events.recv().await, Some(Event::Lost(_))));
    assert!(tokio::time::timeout(Duration::from_secs(1), events.recv()).await.unwrap().is_none());
}

#[tokio::test]
async fn passive_probe_declines_directed_actions_while_reading_metadata() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let peer = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_hdr_async(stream, select_protocol).await.unwrap();
        let hello = next_request(&mut ws).await;
        assert_eq!(hello["client"]["kind"], "other");
        assert!(hello.get("reconnect_token").is_none());
        ws.send(Message::text(welcome(20, 0, 20, "fixture", false).to_string())).await.unwrap();

        let request = next_request(&mut ws).await;
        assert_eq!(request["method"], "server.version");
        ws.send(Message::text(
            json!({"type": "event", "seq": 1, "payload": {
                "type": "client_perform_requested", "payload": {"call_id": "directed"}
            }})
            .to_string(),
        ))
        .await
        .unwrap();
        let reply = next_request(&mut ws).await;
        assert_eq!(reply["method"], "client.reply");
        assert_eq!(reply["payload"]["call_id"], "directed");
        assert_eq!(reply["payload"]["error"]["code"], "not_supported");

        answer(&mut ws, &request, json!({"rex_version": "fixture"})).await;
        assert!(matches!(ws.next().await, Some(Ok(Message::Close(_)))));
    });
    tokio::time::timeout(Duration::from_secs(5), async {
        let version = Control::with_passive_probe(&endpoint, "fixture", crate::session::server_version).await.unwrap();
        assert_eq!(version.rex_version, "fixture");
        peer.await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
#[allow(clippy::result_large_err)]
async fn one_shot_call_reads_sessions_and_sends_close_frame() {
    use tokio::{net::UnixListener, sync::oneshot};
    use tokio_tungstenite::{
        accept_hdr_async,
        tungstenite::handshake::server::{Request, Response},
    };

    let tmp = TempDir::new("ok");
    let sock = tmp.sock();
    let listener = UnixListener::bind(&sock).unwrap();
    let (saw_close_tx, saw_close_rx) = oneshot::channel();

    let srv = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = accept_hdr_async(stream, |req: &Request, mut resp: Response| {
            let proto = req.headers().get("Sec-WebSocket-Protocol").unwrap().clone();
            resp.headers_mut().insert("Sec-WebSocket-Protocol", proto);
            Ok(resp)
        })
        .await
        .unwrap();
        let hello = match ws.next().await.unwrap().unwrap() {
            Message::Text(t) => serde_json::from_str::<Value>(t.as_str()).unwrap(),
            other => panic!("expected hello text, got {other:?}"),
        };
        assert_eq!(hello["type"], "hello");
        ws.send(Message::text(welcome(API_REVISION, API_MIN_REVISION, API_REVISION, "probe-token", false).to_string()))
            .await
            .unwrap();
        let req = match ws.next().await.unwrap().unwrap() {
            Message::Text(t) => serde_json::from_str::<Value>(t.as_str()).unwrap(),
            other => panic!("expected request text, got {other:?}"),
        };
        assert_eq!(req["method"], "session.list");
        ws.send(Message::text(
            json!({
                "type": "response",
                "id": req["id"],
                "seq": 7,
                "payload": {"sessions": [
                    {"session_id": "s1", "label": "api"},
                    {"session_id": "s2", "label": "docs"}
                ]}
            })
            .to_string(),
        ))
        .await
        .unwrap();
        let got_close = matches!(ws.next().await, Some(Ok(Message::Close(_))));
        let _ = saw_close_tx.send(got_close);
    });

    let sessions = crate::session::probe_sessions(&sock, "rex-gui", None, Duration::from_secs(2)).await.unwrap();
    assert_eq!(sessions.len(), 2);
    assert_eq!(sessions[0].label, "api");
    assert_eq!(sessions[1].label, "docs");
    assert!(saw_close_rx.await.unwrap(), "probe must send an explicit Close frame");
    srv.await.unwrap();
}

#[tokio::test]
async fn session_probe_reports_a_drop_after_negotiation_as_connection_lost() {
    use tokio::net::UnixListener;
    use tokio_tungstenite::accept_hdr_async;

    for close in [None, Some(frame(1000, "")), Some(frame(1002, "no shared api revision"))] {
        let tmp = TempDir::new("lost-list");
        let sock = tmp.sock();
        let listener = UnixListener::bind(&sock).unwrap();
        let peer = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = accept_hdr_async(stream, select_protocol).await.unwrap();
            let hello: Value = serde_json::from_str(&ws.next().await.unwrap().unwrap().into_text().unwrap()).unwrap();
            assert_eq!(hello["type"], "hello");
            ws.send(Message::text(welcome(API_REVISION, API_MIN_REVISION, API_REVISION, "fixture", false).to_string()))
                .await
                .unwrap();
            let req: Value = serde_json::from_str(&ws.next().await.unwrap().unwrap().into_text().unwrap()).unwrap();
            assert_eq!(req["method"], "session.list");
            if let Some(close) = close {
                ws.close(Some(close)).await.unwrap();
            }
        });

        let result = crate::session::probe_sessions(&sock, "rex-gui", None, Duration::from_secs(2)).await;
        peer.await.unwrap();
        let error = result.unwrap_err();
        assert_eq!(error, ProbeError::ConnectionLost);
        assert_eq!(error.label(), "Connection lost");
    }
}

#[tokio::test]
async fn session_probe_still_reports_an_unsupported_revision_as_incompatible() {
    use tokio::net::UnixListener;
    use tokio_tungstenite::accept_hdr_async;

    let tmp = TempDir::new("old-rev");
    let sock = tmp.sock();
    let listener = UnixListener::bind(&sock).unwrap();
    let peer = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = accept_hdr_async(stream, select_protocol).await.unwrap();
        let hello: Value = serde_json::from_str(&ws.next().await.unwrap().unwrap().into_text().unwrap()).unwrap();
        assert_eq!(hello["type"], "hello");
        let old = API_MIN_REVISION - 1;
        ws.send(Message::text(welcome(old, old, old, "fixture", false).to_string())).await.unwrap();
    });

    let result = crate::session::probe_sessions(&sock, "rex-gui", None, Duration::from_secs(2)).await;
    peer.await.unwrap();
    let error = result.unwrap_err();
    assert_eq!(error, ProbeError::Incompatible);
    assert_eq!(error.label(), "Incompatible server");
}

#[tokio::test]
async fn probe_sanitizes_http_auth_failures_and_drops_secrets() {
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::UnixListener,
    };

    for status in ["401 Unauthorized", "403 Forbidden"] {
        let tmp = TempDir::new("auth");
        let sock = tmp.sock();
        let listener = UnixListener::bind(&sock).unwrap();
        let srv = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 1024];
            let _ = stream.read(&mut buf).await;
            let body = r#"{"error":"bearer-secret-token-xyz"}"#;
            let resp = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes()).await;
            let _ = stream.shutdown().await;
        });

        let err = crate::session::probe_sessions(&sock, "rex-gui", None, Duration::from_secs(2)).await.unwrap_err();
        assert_eq!(err, ProbeError::AuthRequired);
        let msg = err.to_string();
        assert_eq!(msg, "Authentication required");
        assert!(!msg.contains("secret-host") && !msg.contains("bearer-secret-token-xyz"));
        srv.await.unwrap();
    }
}

#[tokio::test]
async fn probe_times_out_and_sanitizes_missing_socket() {
    use tokio::{io::AsyncWriteExt, net::UnixListener};

    let tmp = TempDir::new("timeout");
    let missing = tmp.0.join("private-missing-host.sock").to_string_lossy().into_owned();
    let err = crate::session::probe_sessions(&missing, "rex-gui", None, Duration::from_secs(2)).await.unwrap_err();
    assert_eq!(err, ProbeError::ConnectionRefused);
    assert_eq!(err.to_string(), "Connection refused");
    assert!(!err.to_string().contains("private-missing-host"));

    let stall_sock = tmp.sock();
    let listener = UnixListener::bind(&stall_sock).unwrap();
    let srv = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        tokio::time::sleep(Duration::from_secs(5)).await;
        let _ = stream.shutdown().await;
    });
    let err =
        crate::session::probe_sessions(&stall_sock, "rex-gui", None, Duration::from_millis(80)).await.unwrap_err();
    assert_eq!(err, ProbeError::TimedOut);
    assert_eq!(err.to_string(), "Timed out");
    srv.abort();
}

#[tokio::test]
async fn aborting_in_flight_probe_closes_socket_promptly() {
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::UnixListener,
        sync::oneshot,
    };

    let tmp = TempDir::new("abort");
    let sock = tmp.sock();
    let listener = UnixListener::bind(&sock).unwrap();
    let (connected_tx, connected_rx) = oneshot::channel();
    let (eof_tx, eof_rx) = oneshot::channel();

    let srv = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let _ = connected_tx.send(());
        let mut buf = [0u8; 512];
        loop {
            match stream.read(&mut buf).await {
                Ok(0) | Err(_) => {
                    let _ = eof_tx.send(true);
                    break;
                }
                Ok(_) => {}
            }
        }
        let _ = stream.shutdown().await;
    });

    let task = tokio::spawn(async move {
        let _ = crate::session::probe_sessions(&sock, "rex-gui", None, Duration::from_secs(10)).await;
    });
    connected_rx.await.unwrap();
    task.abort();
    let saw_eof = tokio::time::timeout(Duration::from_secs(1), eof_rx).await.unwrap().unwrap();
    assert!(saw_eof);
    let _ = srv.await;
}
