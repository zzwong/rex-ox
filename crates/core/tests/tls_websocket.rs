use std::{path::Path, sync::Arc, time::Duration};

use rex_core::{
    control::CONTROL_SUBPROTOCOL,
    data::TERMINAL_SUBPROTOCOL,
    server::{open_ws, open_ws_limited},
};
use rustls::{
    NamedGroup, ServerConfig,
    crypto::{SupportedKxGroup, aws_lc_rs},
    pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
    server::Acceptor,
};
use tokio::{net::TcpListener, process::Command, time::timeout};
use tokio_rustls::{LazyConfigAcceptor, TlsAcceptor};
use tokio_tungstenite::{
    accept_hdr_async,
    tungstenite::handshake::server::{Request, Response},
};

const CASE: &str = "REX_TEST_TLS_WEBSOCKET_CASE";

#[tokio::test]
async fn websocket_offers_hybrid_key_exchange_first() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("https://{}", listener.local_addr().unwrap());
    let client = open_ws(&address, "/api/control", CONTROL_SUBPROTOCOL);
    let peer = async {
        let (stream, _) = listener.accept().await.unwrap();
        let start = LazyConfigAcceptor::new(Acceptor::default(), stream).await.unwrap();
        // Check the client's offer before the peer picks a group.
        assert_eq!(
            start.client_hello().named_groups().and_then(|groups| groups.first()),
            Some(&NamedGroup::X25519MLKEM768),
        );
    };
    timeout(Duration::from_secs(5), async {
        tokio::select! {
            () = peer => (),
            _ = client => panic!("the WebSocket client finished before the peer saw ClientHello"),
        }
    })
    .await
    .expect("the peer did not receive ClientHello");
}

#[tokio::test]
async fn websocket_certificate_roots() {
    if let Ok(case) = std::env::var(CASE) {
        let expected = match case.as_str() {
            "file" | "hybrid-file" | "classical-file" | "dir" | "partial" => None,
            "default" | "unreadable" => Some("UnknownIssuer"),
            _ => panic!("unknown test case: {case}"),
        };
        let only_group = match case.as_str() {
            "hybrid-file" => Some(aws_lc_rs::kx_group::X25519MLKEM768),
            "classical-file" => Some(aws_lc_rs::kx_group::X25519),
            _ => None,
        };
        check_connections(expected, only_group).await;
        return;
    }

    // Each child gets its own certificate paths without changing the test
    // runner's process environment or depending on inherited overrides.
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/tls");
    for (case, file, dir) in [
        ("file", Some("ca/root.pem"), None),
        ("hybrid-file", Some("ca/root.pem"), None),
        ("classical-file", Some("ca/root.pem"), None),
        ("dir", None, Some("ca")),
        ("partial", Some("missing.pem"), Some("ca")),
        ("unreadable", Some("missing.pem"), Some("missing-dir")),
        ("default", None, None),
    ] {
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args(["--exact", "websocket_certificate_roots", "--nocapture"])
            .env(CASE, case)
            .env_remove("SSL_CERT_FILE")
            .env_remove("SSL_CERT_DIR")
            .kill_on_drop(true);
        if let Some(file) = file {
            cmd.env("SSL_CERT_FILE", fixtures.join(file));
        }
        if let Some(dir) = dir {
            cmd.env("SSL_CERT_DIR", fixtures.join(dir));
        }
        let output = timeout(Duration::from_secs(15), cmd.output())
            .await
            .unwrap_or_else(|_| panic!("{case}: TLS test child timed out"))
            .unwrap();
        assert!(
            output.status.success(),
            "{case}: {}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        );
    }
}

async fn check_connections(expected: Option<&str>, only_group: Option<&'static dyn SupportedKxGroup>) {
    let leaf = CertificateDer::from_pem_slice(include_bytes!("fixtures/tls/loopback.pem")).unwrap();
    let key = PrivateKeyDer::from_pem_slice(include_bytes!("fixtures/tls/loopback-key.pem")).unwrap();
    let builder = if let Some(group) = only_group {
        let provider = rustls::crypto::CryptoProvider { kx_groups: vec![group], ..aws_lc_rs::default_provider() };
        // Keep TLS 1.3 so the test changes the group without changing the TLS version.
        ServerConfig::builder_with_provider(Arc::new(provider))
            .with_protocol_versions(&[&rustls::version::TLS13])
            .unwrap()
    } else {
        ServerConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
    };
    let config = builder.with_no_client_auth().with_single_cert(vec![leaf], key).unwrap();
    let acceptor = TlsAcceptor::from(Arc::new(config));

    for scheme in ["https", "wss"] {
        for (path, protocol) in [("/api/control", CONTROL_SUBPROTOCOL), ("/api/data", TERMINAL_SUBPROTOCOL)] {
            check_connection(&acceptor, scheme, "127.0.0.1", path, protocol, expected).await;
        }
    }
    if expected.is_none() {
        check_connection(
            &acceptor,
            "wss",
            "localhost",
            "/api/control",
            CONTROL_SUBPROTOCOL,
            Some("certificate not valid for name"),
        )
        .await;
    }
}

async fn check_connection(
    acceptor: &TlsAcceptor,
    scheme: &str,
    host: &str,
    path: &str,
    protocol: &str,
    expected: Option<&str>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("{scheme}://{host}:{}", listener.local_addr().unwrap().port());
    let peer = async {
        let (stream, _) = listener.accept().await.unwrap();
        let stream = acceptor.accept(stream).await;
        if expected.is_some() {
            assert!(stream.is_err(), "the client accepted the certificate for {address}");
            return;
        }
        #[allow(clippy::result_large_err)]
        let select_protocol = |request: &Request, mut response: Response| {
            assert_eq!(request.uri().path(), path);
            assert_eq!(request.headers()["Sec-WebSocket-Protocol"], protocol);
            response.headers_mut().insert("Sec-WebSocket-Protocol", protocol.parse().unwrap());
            Ok(response)
        };
        accept_hdr_async(stream.unwrap(), select_protocol).await.unwrap();
    };
    let client = async {
        let result = if path == "/api/data" {
            open_ws_limited(&address, path, protocol, 4096).await
        } else {
            open_ws(&address, path, protocol).await
        };
        match (result, expected) {
            (Ok(_), None) => {}
            (Err(err), Some(expected)) => {
                assert!(format!("{err:#}").contains(expected), "{address}{path}: {err:#}");
            }
            (Ok(_), Some(expected)) => panic!("{address}{path}: expected {expected}"),
            (Err(err), None) => panic!("{address}{path}: {err:#}"),
        }
    };
    timeout(Duration::from_secs(5), async { tokio::join!(client, peer) })
        .await
        .unwrap_or_else(|_| panic!("{address}{path}: TLS fixture timed out"));
}
