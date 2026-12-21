use std::{cell::RefCell, io, path::Path, sync::Arc};

use futures_util::{SinkExt, StreamExt};
use rustls::{
    CertificateError, ServerConfig,
    pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
};
use serde_json::Value;
use tokio::{
    net::{TcpListener, TcpSocket, TcpStream},
    process::Command,
};
use tokio_rustls::TlsAcceptor;
use tokio_tungstenite::{
    WebSocketStream, accept_hdr_async,
    tungstenite::{
        Message,
        error::TlsError,
        handshake::server::{Request, Response},
    },
};

use super::*;
use crate::{
    control::{
        CONTROL_SUBPROTOCOL, Control, Event,
        tests::{select_protocol, welcome},
    },
    data::TERMINAL_SUBPROTOCOL,
    server::{self, HttpRefusal, test_ports::PORTS},
};

mod http_policy;

const LOCAL: &str = "localhost";
const TLS_LOCAL: &str = "127.0.0.1";

#[test]
fn bare_network_targets_and_saved_identities() {
    for (raw, expected) in [
        ("build.example.test", Some("build.example.test")),
        ("Build.Example.Test/", Some("Build.Example.Test")),
        ("[::1]", Some("::1")),
        ("127.0.0.1", Some("127.0.0.1")),
        ("build.example.test:443", None),
        ("[::1]:443", None),
        ("[::1]junk", None),
        ("https://build.example.test", None),
        ("http://build.example.test", None),
        ("ssh://build.example.test", None),
        ("unix:///fixture.sock", None),
    ] {
        assert_eq!(host(raw, &Target::parse(raw).unwrap()), expected, "{raw}");
    }
    assert!(server::same_server("build.example.test", "https://build.example.test"));
    assert!(!server::same_server("build.example.test", "http://build.example.test:7297"));
    assert_eq!(server::permission_endpoint("build.example.test").as_deref(), Some("https://build.example.test"));
    let budget = Duration::from_secs(2);
    assert_eq!(server::with_bare_host_probe_time("build.example.test", budget), budget + CONNECT_TIMEOUT);
    assert_eq!(server::with_bare_host_probe_time("https://build.example.test", budget), budget);
}

fn refusal(status: u16) -> anyhow::Error {
    HttpRefusal { status, message: "fixture response".into() }.into()
}

#[tokio::test]
async fn advance_and_stop_decision_table() {
    let tls = |error| tungstenite::Error::Tls(TlsError::Rustls(Box::new(error))).into();
    let target = Target::parse("build.example.test").unwrap();
    let order = [(true, 443), (true, 7297), (false, 7297)];
    for (error, advances) in [
        (io::Error::from(io::ErrorKind::ConnectionRefused).into(), true),
        (io::Error::from(io::ErrorKind::HostUnreachable).into(), true),
        (io::Error::from(io::ErrorKind::NetworkUnreachable).into(), true),
        (io::Error::from(io::ErrorKind::TimedOut).into(), true),
        (tls(rustls::Error::InvalidMessage(rustls::InvalidMessage::InvalidContentType)), true),
        (tungstenite::Error::Io(io::Error::from(io::ErrorKind::UnexpectedEof)).into(), true),
        (refusal(302), true),
        (refusal(404), true),
        (refusal(500), true),
        (tls(rustls::Error::InvalidCertificate(CertificateError::UnknownIssuer)), false),
        (tls(rustls::Error::InvalidCertificate(CertificateError::Expired)), false),
        (refusal(401), false),
        (refusal(403), false),
        (refusal(407), false),
    ] {
        let reason = error.to_string();
        let mut error = Some(error);
        let mut attempted = Vec::new();
        let result = try_candidates(target.label(), Instant::now() + CONNECT_TIMEOUT, |candidate| {
            attempted.push((candidate.tls, candidate.port));
            std::future::ready(match error.take() {
                Some(err) => Err(err),
                None if candidate.tls => Err(refusal(404)),
                None => Ok(()),
            })
        })
        .await;
        if advances {
            assert!(result.is_ok(), "{reason}: {result:?}");
            assert_eq!(attempted, order, "{reason}");
        } else {
            assert_eq!(result.unwrap_err().to_string(), reason);
            assert_eq!(attempted, order[..1], "{reason}");
        }
    }
}

#[tokio::test(start_paused = true)]
async fn black_holed_tcp_attempts_share_the_deadline_and_redact_the_address() {
    let raw = "[SYNTHETIC_HOST+]/";
    let target = Target::parse(raw).unwrap();
    assert_eq!(target.label(), "the server");
    let start = Instant::now();
    let attempts = RefCell::new(Vec::new());
    let err = try_candidates(target.label(), start + CONNECT_TIMEOUT, |candidate| {
        attempts.borrow_mut().push(candidate);
        connect_tcp(std::future::pending::<io::Result<()>>(), true)
    })
    .await
    .unwrap_err();
    assert_eq!(*attempts.borrow(), CANDIDATES);
    assert!((3 * TCP_TIMEOUT..=CONNECT_TIMEOUT).contains(&start.elapsed()));
    assert_eq!(control::classify_probe_error(&err), ProbeError::TimedOut);
    assert_eq!(err.to_string(), "the server did not answer over HTTPS on port 443 or 7297, or over HTTP on port 7297.");
    assert!(!format!("{err:?}").contains("SYNTHETIC_HOST"));
}

#[tokio::test(start_paused = true)]
async fn stalled_upgrades_leave_time_for_the_next_candidate() {
    let start = Instant::now();
    let (chosen, ()) = try_candidates("the server".into(), start + CONNECT_TIMEOUT, async |candidate| {
        if candidate.tls { std::future::pending().await } else { Ok(()) }
    })
    .await
    .unwrap();
    assert_eq!(chosen, CANDIDATES[2]);
    assert!(start.elapsed() < CONNECT_TIMEOUT);
}

#[tokio::test]
async fn plain_http_policy_failure_does_not_disclose_the_peer() {
    let err = try_candidates("build.example.test".into(), Instant::now() + CONNECT_TIMEOUT, async |candidate| {
        if candidate.tls { Err::<(), _>(refusal(404)) } else { Err(HttpNotAllowed.into()) }
    })
    .await
    .unwrap_err();
    assert_eq!(control::classify_probe_error(&err), ProbeError::Unreachable);
    assert_eq!(
        err.to_string(),
        concat!(
            "build.example.test did not answer over HTTPS on port 443 or 7297. Plain HTTP was not tried because this is not a tailnet address. ",
            "If the server uses plain HTTP on a network you trust, enter the address as http://HOST:7297."
        )
    );
}

// Keep port reservations for the whole test. The current-thread runtime uses
// the same mapping for the control supervisor and subsequent data sockets.
struct DialPorts;

impl DialPorts {
    fn use_ports(first: u16, second: u16, http: u16) -> Self {
        assert_eq!(PORTS.replace(Some([first, second, http])), None);
        Self
    }
}

impl Drop for DialPorts {
    fn drop(&mut self) {
        server::forget_bare_host(LOCAL);
        server::forget_bare_host(TLS_LOCAL);
        PORTS.set(None);
    }
}

async fn listener() -> TcpListener {
    TcpListener::bind("127.0.0.1:0").await.unwrap()
}

fn not_listening() -> TcpSocket {
    let socket = TcpSocket::new_v4().unwrap();
    socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    socket
}

fn port(listener: &TcpListener) -> u16 {
    listener.local_addr().unwrap().port()
}

async fn no_dial(listener: &TcpListener) {
    assert!(timeout(Duration::from_millis(50), listener.accept()).await.is_err(), "an unused port was contacted");
}

async fn accept_control(listener: &TcpListener, expect_token: Option<&str>) -> WebSocketStream<TcpStream> {
    accept_control_io(listener.accept().await.unwrap().0, expect_token).await
}

async fn accept_control_io<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin>(
    stream: S,
    expect_token: Option<&str>,
) -> WebSocketStream<S> {
    let mut ws = accept_hdr_async(stream, select_protocol).await.unwrap();
    let msg = ws.next().await.unwrap().unwrap().into_text().unwrap();
    let hello: Value = serde_json::from_str(&msg).unwrap();
    assert_eq!(hello["type"], "hello");
    assert_eq!(hello["reconnect_token"].as_str(), expect_token);
    let max = hello["api_revision"].as_u64().unwrap();
    ws.send(Message::text(welcome(max, 20, max, "fixture-token", expect_token.is_some()).to_string())).await.unwrap();
    ws
}

async fn accept_terminal(listener: &TcpListener) -> WebSocketStream<TcpStream> {
    let tcp = listener.accept().await.unwrap().0;
    #[allow(clippy::result_large_err)]
    let check = |req: &Request, mut resp: Response| {
        assert_eq!(req.uri().path(), "/api/data");
        assert_eq!(req.headers()["Sec-WebSocket-Protocol"], TERMINAL_SUBPROTOCOL);
        resp.headers_mut().insert("Sec-WebSocket-Protocol", TERMINAL_SUBPROTOCOL.parse().unwrap());
        Ok(resp)
    };
    accept_hdr_async(tcp, check).await.unwrap()
}

#[tokio::test]
async fn bare_host_reaches_loopback_http_when_https_does_not_answer() {
    timeout(Duration::from_secs(12), async {
        let first = listener().await;
        let second = listener().await;
        let http = listener().await;
        let _ports = DialPorts::use_ports(port(&first), port(&second), port(&http));
        let rejects = async {
            drop(first.accept().await.unwrap());
            drop(second.accept().await.unwrap());
        };
        let ((), control, peer) = tokio::join!(rejects, Control::connect(LOCAL), accept_control(&http, None));
        let (ctl, _) = control.unwrap();
        assert_eq!(server::resolved_address(" LOCALHOST/ ").as_deref(), Some("http://localhost:7297"));
        assert_eq!(server::resolved_transport(LOCAL), Some(Transport::Http));
        assert_eq!(server::transport(LOCAL), Some(Transport::Https));
        let budget = Duration::from_secs(2);
        assert_eq!(server::with_bare_host_probe_time(LOCAL, budget), budget);
        assert_eq!(server::resolved_address("https://localhost"), None);
        assert_eq!(server::resolved_transport("localhost:7297"), None);

        let (data, _peer_data) = tokio::join!(ctl.data_endpoint(LOCAL).open_terminal(), accept_terminal(&http));
        data.unwrap();
        tokio::join!(no_dial(&first), no_dial(&second));
        ctl.close();
        drop(peer);

        // A cached candidate returns its own error even if other ports are listening.
        drop(http);
        let err = server::open_ws(LOCAL, "/api/control", CONTROL_SUBPROTOCOL).await.err().unwrap();
        assert_eq!(control::classify_probe_error(&err), ProbeError::ConnectionRefused);
        assert!(server::bare_host_failure(&err).is_none());
        tokio::join!(no_dial(&first), no_dial(&second));
        server::forget_bare_host("LOCALHOST");
        assert_eq!(server::resolved_address(LOCAL), None);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn reconnect_keeps_its_peer_after_a_fresh_connection_chooses_another() {
    timeout(Duration::from_secs(12), async {
        let first = not_listening();
        let second = not_listening();
        let http = listener().await;
        let _ports =
            DialPorts::use_ports(first.local_addr().unwrap().port(), second.local_addr().unwrap().port(), port(&http));
        let (client, peer) = tokio::join!(Control::connect(LOCAL), accept_control(&http, None));
        let (ctl, mut events) = client.unwrap();
        let fresh = listener().await;
        server::forget_bare_host(LOCAL);
        assert_eq!(server::resolved_transport(LOCAL), None);
        assert_eq!(ctl.resolved_transport(), Some(Transport::Http));
        let [first_port, second_port, _] = PORTS.get().unwrap();
        PORTS.set(Some([first_port, second_port, port(&fresh)]));
        let (fresh_ctl, fresh_peer) = tokio::join!(Control::connect(LOCAL), accept_control(&fresh, None));
        let (fresh_ctl, _) = fresh_ctl.unwrap();
        let first = first.listen(8).unwrap();
        let data = async {
            let (ws, _peer) = tokio::join!(ctl.data_endpoint(LOCAL).open_terminal(), accept_terminal(&http));
            ws.unwrap();
        };
        tokio::select! {
            () = data => {},
            _ = fresh.accept() => panic!("data socket contacted the new peer"),
            _ = first.accept() => panic!("data socket contacted the first port"),
        }
        let http_resume = async {
            let acceptor = tls_acceptor();
            tokio::select! {
                peer = accept_control(&http, Some("fixture-token")) => peer,
                _ = fresh.accept() => panic!("reconnect contacted the new peer"),
                tcp = first.accept() => {
                    // If reconnect probes again, the first port is now a TLS listener.
                    drop(acceptor.accept(tcp.unwrap().0));
                    panic!("reconnect contacted the first port");
                }
            }
        };
        drop(peer);
        let (peer, ()) = tokio::join!(http_resume, async {
            loop {
                if let Event::Back { resumed, .. } = events.recv().await.unwrap() {
                    assert!(resumed);
                    break;
                }
            }
        });
        ctl.close();
        drop(peer);
        no_dial(&first).await;
        fresh_ctl.close();
        drop(fresh_peer);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn one_shot_host_probe_keeps_the_bare_host_failure_detail() {
    let closed = [not_listening(), not_listening(), not_listening()];
    let [first, second, http] = closed.each_ref().map(|socket| socket.local_addr().unwrap().port());
    let _ports = DialPorts::use_ports(first, second, http);
    let result =
        control::one_shot_call_detailed(LOCAL, "fixture", None, "session.list", serde_json::json!({}), CONNECT_TIMEOUT)
            .await
            .unwrap_err();
    assert_eq!(
        result.to_string(),
        "localhost did not answer over HTTPS on port 443 or 7297, or over HTTP on port 7297."
    );
}

#[tokio::test]
async fn explicit_scheme_and_port_never_try_http() {
    let first = not_listening();
    let second = not_listening();
    let http = listener().await;
    let _ports =
        DialPorts::use_ports(first.local_addr().unwrap().port(), second.local_addr().unwrap().port(), port(&http));
    for address in ["https://localhost".to_owned(), format!("localhost:{}", second.local_addr().unwrap().port())] {
        let err = server::open_ws(&address, "/api/control", CONTROL_SUBPROTOCOL).await.err().unwrap();
        assert_eq!(control::classify_probe_error(&err), ProbeError::ConnectionRefused);
        assert!(server::bare_host_failure(&err).is_none());
    }
    assert_eq!(server::resolved_address(LOCAL), None);
    no_dial(&http).await;
}

fn tls_acceptor() -> TlsAcceptor {
    // The same leaf and key used by the native-root WebSocket integration test.
    let cert = CertificateDer::from_pem_slice(include_bytes!("../../../tests/fixtures/tls/loopback.pem")).unwrap();
    let key = PrivateKeyDer::from_pem_slice(include_bytes!("../../../tests/fixtures/tls/loopback-key.pem")).unwrap();
    TlsAcceptor::from(Arc::new(
        ServerConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![cert], key)
            .unwrap(),
    ))
}

const TLS_CHILD: &str = "REX_TEST_BARE_HOST_TLS_CHILD";

async fn tls_child(test: &str, trusted: bool) -> bool {
    if std::env::var(TLS_CHILD).as_deref() == Ok(test) {
        return true;
    }
    let name = format!("{}::{test}", module_path!().split_once("::").unwrap().1);
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/tls");
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &name, "--nocapture"])
        .env(TLS_CHILD, test)
        .env("SSL_CERT_FILE", fixture.join(if trusted { "ca/root.pem" } else { "missing.pem" }))
        .env("SSL_CERT_DIR", fixture.join("missing-dir"))
        .kill_on_drop(true)
        .output();
    let out = timeout(Duration::from_secs(18), output).await.unwrap().unwrap();
    assert!(
        out.status.success(),
        "{test}: {}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains("1 passed"));
    false
}

async fn accept_tls_control(
    listener: &TcpListener,
    token: Option<&str>,
) -> WebSocketStream<tokio_rustls::server::TlsStream<TcpStream>> {
    let stream = tls_acceptor().accept(listener.accept().await.unwrap().0).await.unwrap();
    accept_control_io(stream, token).await
}

#[tokio::test]
async fn trusted_https_reconnects_by_name_on_the_chosen_port() {
    if !tls_child("trusted_https_reconnects_by_name_on_the_chosen_port", true).await {
        return;
    }
    for (index, chosen_port) in [(0, 443), (1, 7297)] {
        let unused = not_listening();
        let initial = listener().await;
        let http = listener().await;
        let mut ports = [unused.local_addr().unwrap().port(); 3];
        ports[index] = port(&initial);
        ports[2] = port(&http);
        let _ports = DialPorts::use_ports(ports[0], ports[1], ports[2]);
        let (client, mut peer) = timeout(Duration::from_secs(12), async {
            tokio::join!(Control::connect(TLS_LOCAL), accept_tls_control(&initial, None))
        })
        .await
        .unwrap();
        let (ctl, mut events) = client.unwrap();
        assert_eq!(server::resolved_address(TLS_LOCAL).unwrap(), format!("https://127.0.0.1:{chosen_port}"));
        assert_eq!(server::resolved_transport(TLS_LOCAL), Some(Transport::Https));

        // A named dial follows the fixture mapping; a pinned dial still goes
        // to the old socket. Keep both old listeners open to catch that dial.
        let replacements = [listener().await, listener().await];
        let other = unused.listen(8).unwrap();
        for (previous, replacement) in [&initial, &replacements[0]].into_iter().zip(&replacements) {
            ports[index] = port(replacement);
            PORTS.set(Some(ports));
            drop(peer);
            peer = timeout(Duration::from_secs(3), async {
                let peer = tokio::select! {
                    peer = accept_tls_control(replacement, Some("fixture-token")) => peer,
                    _ = previous.accept() => panic!("HTTPS reconnect dialed a pinned peer on port {chosen_port}"),
                    _ = other.accept() => panic!("HTTPS reconnect changed ports"),
                    _ = http.accept() => panic!("HTTPS reconnect fell back to HTTP"),
                };
                assert!(matches!(events.recv().await, Some(Event::Lost(_))));
                assert!(matches!(events.recv().await, Some(Event::Back { resumed: true, .. })));
                peer
            })
            .await
            .unwrap();
        }
        no_dial(&http).await;
        // The test changes the resolution key when it remaps port 443.
        ports[index] = port(&initial);
        PORTS.set(Some(ports));
        ctl.close();
    }
}

#[tokio::test]
async fn untrusted_https_on_first_port_stops_before_http() {
    if !tls_child("untrusted_https_on_first_port_stops_before_http", false).await {
        return;
    }
    let first = listener().await;
    let second = listener().await;
    let http = listener().await;
    let _ports = DialPorts::use_ports(port(&first), port(&second), port(&http));
    let serve = async { tls_acceptor().accept(first.accept().await.unwrap().0).await };
    let (result, peer) = timeout(Duration::from_secs(12), async {
        tokio::join!(server::open_ws(TLS_LOCAL, "/api/control", CONTROL_SUBPROTOCOL), serve)
    })
    .await
    .unwrap();
    assert!(peer.is_err());
    assert!(matches!(
        control::classify_probe_error(&result.err().unwrap()),
        ProbeError::InvalidCertificate(control::CertificateProblem::UnknownIssuer)
    ));
    assert_eq!(server::resolved_address(TLS_LOCAL), None);
    tokio::join!(no_dial(&second), no_dial(&http));
}

#[tokio::test]
async fn https_status_controls_fallback() {
    if !tls_child("https_status_controls_fallback", true).await {
        return;
    }
    for status in [404, 403] {
        let first = listener().await;
        let second = not_listening();
        let http = listener().await;
        let _ports = DialPorts::use_ports(port(&first), second.local_addr().unwrap().port(), port(&http));
        let serve = async {
            let stream = tls_acceptor().accept(first.accept().await.unwrap().0).await.unwrap();
            #[allow(clippy::result_large_err)]
            let reject = |_: &Request, _: Response| Err(Response::builder().status(status).body(None).unwrap());
            assert!(accept_hdr_async(stream, reject).await.is_err());
        };
        let client = server::open_ws(TLS_LOCAL, "/api/control", CONTROL_SUBPROTOCOL);
        timeout(Duration::from_secs(12), async {
            if status == 404 {
                let plain = async { accept_hdr_async(http.accept().await.unwrap().0, select_protocol).await.unwrap() };
                let (ws, (), _) = tokio::join!(client, serve, plain);
                ws.unwrap();
                assert_eq!(server::resolved_transport(TLS_LOCAL), Some(Transport::Http));
            } else {
                let (ws, ()) = tokio::join!(client, serve);
                let err = ws.err().unwrap();
                assert_eq!(err.downcast_ref::<HttpRefusal>().unwrap().status, 403);
                assert_eq!(control::classify_probe_error(&err), ProbeError::AuthRequired);
                assert_eq!(server::resolved_address(TLS_LOCAL), None);
                no_dial(&http).await;
            }
        })
        .await
        .unwrap();
    }
}
