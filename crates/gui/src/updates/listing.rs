//! Read the public release listing without requesting any update assets.

use std::{
    future::Future,
    net::ToSocketAddrs,
    sync::Arc,
    time::{Duration, SystemTime},
};

use http_body_util::{BodyExt, Empty, Limited};
use hyper::{Request, StatusCode, body::Bytes, client::conn::http1, header};
use hyper_util::rt::TokioIo;
use rustls::{ClientConfig, RootCertStore, crypto::aws_lc_rs, pki_types::ServerName};
use semver::Version;
use serde::Deserialize;
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::TcpStream,
    time::timeout,
};
use tokio_rustls::TlsConnector;
use url::Url;

const API_HOST: &str = "api.github.com";
const API_PATH: &str = "/repos/zzwong/rex-ox/releases/latest";
const RELEASE_PREFIX: &str = "https://github.com/zzwong/rex-ox/releases/";
const DEADLINE: Duration = Duration::from_secs(10);
const MAX_BODY: usize = 256 * 1024;

pub(super) struct Release {
    pub(super) version: String,
    pub(super) url: String,
    pub(super) published: Option<SystemTime>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Error {
    Unavailable,
    OptOut,
}

pub(super) type Reply = Result<Option<Release>, Error>;

#[derive(Deserialize)]
struct Listing {
    tag_name: String,
    html_url: String,
    draft: bool,
    prerelease: bool,
    #[serde(default)]
    published_at: serde_json::Value,
}

fn parse(body: &[u8], running: &Version) -> Reply {
    let Listing { tag_name, html_url, draft, prerelease, published_at } =
        serde_json::from_slice(body).map_err(|_| Error::Unavailable)?;
    let tag = tag_name.strip_prefix('v').ok_or(Error::Unavailable)?;
    let candidate = Version::parse(tag).map_err(|_| Error::Unavailable)?;
    if draft || prerelease || !candidate.pre.is_empty() || !candidate.build.is_empty() || !valid_url(&html_url) {
        return Err(Error::Unavailable);
    }
    // A missing or unreadable date only costs the stale-repository hint.
    let published = published_at.as_str().and_then(crate::activity::parse_rfc3339);
    Ok(candidate.cmp_precedence(running).is_gt().then(|| Release { version: tag.to_owned(), url: html_url, published }))
}

fn valid_url(value: &str) -> bool {
    // Require the exact origin and reject spellings a browser would normalize.
    value.starts_with(RELEASE_PREFIX)
        && !value.chars().any(|c| c.is_control() || c.is_whitespace())
        && Url::parse(value).is_ok_and(|url| url.as_str() == value)
}

pub(super) async fn latest(running: &str, allowed: fn() -> bool) -> Reply {
    require_enabled(&allowed)?;
    #[cfg(all(debug_assertions, feature = "terminal-bench"))]
    if let Some(value) = option_env!("REX_OX_TEST_RELEASE_URL") {
        let (addr, uri) = fixture_endpoint(value).ok_or(Error::Unavailable)?;
        let path = uri.path_and_query().map_or("/", |path| path.as_str());
        return check(running, loopback(addr, path, &allowed), DEADLINE).await;
    }
    check(running, https(allowed), DEADLINE).await
}

fn require_enabled(allowed: &impl Fn() -> bool) -> Result<(), Error> {
    if allowed() { Ok(()) } else { Err(Error::OptOut) }
}

#[cfg(all(debug_assertions, feature = "terminal-bench"))]
fn fixture_endpoint(value: &str) -> Option<(std::net::SocketAddr, hyper::Uri)> {
    let uri: hyper::Uri = value.parse().ok()?;
    if uri.scheme_str() != Some("http") {
        return None;
    }
    let authority = uri.authority()?.as_str();
    let addr: std::net::SocketAddr = authority.parse().or_else(|_| format!("{authority}:80").parse()).ok()?;
    addr.ip().is_loopback().then_some((addr, uri))
}

#[cfg(test)]
pub(super) async fn latest_at(running: &str, addr: std::net::SocketAddr, allowed: impl Fn() -> bool) -> Reply {
    require_enabled(&allowed)?;
    check(running, loopback(addr, API_PATH, &allowed), DEADLINE).await
}

#[cfg(any(test, all(debug_assertions, feature = "terminal-bench")))]
async fn loopback(addr: std::net::SocketAddr, path: &str, allowed: &impl Fn() -> bool) -> Result<Bytes, Error> {
    if !addr.ip().is_loopback() {
        return Err(Error::Unavailable);
    }
    let stream = TcpStream::connect(addr).await.map_err(|_| Error::Unavailable)?;
    request(stream, &addr.to_string(), path, allowed).await
}

async fn check(running: &str, body: impl Future<Output = Result<Bytes, Error>>, deadline: Duration) -> Reply {
    timeout(deadline, async {
        let running = Version::parse(running).map_err(|_| Error::Unavailable)?;
        parse(&body.await?, &running)
    })
    .await
    .map_err(|_| Error::Unavailable)?
}

async fn https(allowed: fn() -> bool) -> Result<Bytes, Error> {
    // A stalled certificate file or resolver must not keep Tokio from shutting down.
    let (send, recv) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name("rex-release-endpoint".into())
        .spawn(move || {
            let result = (|| {
                let config = tls_config().ok_or(Error::Unavailable)?;
                require_enabled(&allowed)?;
                let addrs = (API_HOST, 443).to_socket_addrs().map_err(|_| Error::Unavailable)?.collect::<Vec<_>>();
                Ok((config, addrs))
            })();
            let _ = send.send(result);
        })
        .map_err(|_| Error::Unavailable)?;
    let (config, addrs) = recv.await.map_err(|_| Error::Unavailable)??;
    require_enabled(&allowed)?;
    let stream = TcpStream::connect(addrs.as_slice()).await.map_err(|_| Error::Unavailable)?;
    let name = ServerName::try_from(API_HOST).map_err(|_| Error::Unavailable)?;
    let stream = TlsConnector::from(Arc::new(config)).connect(name, stream).await.map_err(|_| Error::Unavailable)?;
    request(stream, API_HOST, API_PATH, &allowed).await
}

fn tls_config() -> Option<ClientConfig> {
    let mut roots = RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
    Some(
        ClientConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
            .with_safe_default_protocol_versions()
            .ok()?
            .with_root_certificates(roots)
            .with_no_client_auth(),
    )
}

async fn request(
    io: impl AsyncRead + AsyncWrite + Unpin,
    host: &str,
    path: &str,
    allowed: &impl Fn() -> bool,
) -> Result<Bytes, Error> {
    let request = Request::get(path)
        .header(header::HOST, host)
        .header(header::ACCEPT, "application/vnd.github+json")
        .header(header::USER_AGENT, "rex-ox-update-check")
        .header(header::CONNECTION, "close")
        .body(Empty::<Bytes>::new())
        .map_err(|_| Error::Unavailable)?;
    let (mut sender, connection) = http1::Builder::new()
        .max_buf_size(MAX_BODY)
        .handshake(TokioIo::new(io))
        .await
        .map_err(|_| Error::Unavailable)?;
    let response = async move {
        // Settings may change in another process while the connection opens.
        require_enabled(allowed)?;
        let response = sender.send_request(request).await.map_err(|_| Error::Unavailable)?;
        if response.status() != StatusCode::OK {
            return Err(Error::Unavailable);
        }
        Ok(Limited::new(response.into_body(), MAX_BODY).collect().await.map_err(|_| Error::Unavailable)?.to_bytes())
    };
    tokio::pin!(response);
    tokio::select! {
        // Dropping the request also drops its connection. A completed connection
        // may still have delivered a response that has not been read yet.
        result = &mut response => result,
        _ = connection => response.await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::net::SocketAddr;
    use tokio::{
        io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
        net::TcpListener,
    };

    const RUNNING: &str = "1.2.9";
    const TAG: &str = "v1.2.10";
    const URL: &str = "https://github.com/zzwong/rex-ox/releases/tag/v1.2.10";

    fn listing() -> serde_json::Value {
        json!({"tag_name": TAG, "html_url": URL, "draft": false, "prerelease": false})
    }

    fn parse_listing(value: &serde_json::Value) -> Option<Release> {
        parse(value.to_string().as_bytes(), &Version::parse(RUNNING).unwrap()).ok().flatten()
    }

    #[test]
    fn reads_only_listing_metadata_and_compares_versions_numerically() {
        let mut value = listing();
        value["assets"] = json!({"ignored": "not an asset array"});
        value["body"] = json!("ignored release notes");
        let release = parse_listing(&value).unwrap();
        assert_eq!(release.version, "1.2.10");
        assert_eq!(release.url, URL);
        assert_eq!(release.published, None);

        for tag in [
            "v1.2.9",
            "v1.2.8",
            "1.2.10",
            "V1.2.10",
            "v1.02.10",
            "v+1.2.10",
            "v1.2.10 ",
            "v1.2",
            "v1.2.10.1",
            "v1.2.10-rc.1",
            "v1.2.10+abc",
            "v18446744073709551616.0.0",
        ] {
            value["tag_name"] = json!(tag);
            assert!(parse_listing(&value).is_none(), "accepted {tag}");
        }
    }

    #[test]
    fn reads_the_publication_time_when_present() {
        let mut value = listing();
        value["published_at"] = json!("2026-12-01T09:30:00Z");
        let published = parse_listing(&value).unwrap().published.unwrap();
        assert_eq!(published.duration_since(SystemTime::UNIX_EPOCH).unwrap().as_secs(), 1_796_117_400);
        for unreadable in [json!(null), json!("yesterday"), json!(12)] {
            value["published_at"] = unreadable.clone();
            assert_eq!(parse_listing(&value).unwrap().published, None, "{unreadable}");
        }
    }

    #[tokio::test]
    async fn malformed_running_version_does_not_start_a_request() {
        let body = std::future::poll_fn(|_| panic!("unexpected request"));
        assert!(matches!(check("1.02.9", body, DEADLINE).await, Err(Error::Unavailable)));
    }

    #[test]
    fn requires_complete_non_draft_stable_metadata() {
        for flag in ["draft", "prerelease"] {
            let mut value = listing();
            value[flag] = json!(true);
            assert!(parse_listing(&value).is_none());
            value[flag] = json!("false");
            assert!(parse_listing(&value).is_none());
        }
        for field in ["tag_name", "html_url", "draft", "prerelease"] {
            let mut value = listing();
            value.as_object_mut().unwrap().remove(field);
            assert!(parse_listing(&value).is_none(), "accepted missing {field}");
        }
        assert!(parse(b"{", &Version::new(1, 2, 9)).is_err());
    }

    #[test]
    fn running_build_metadata_does_not_change_semver_precedence() {
        let body = listing().to_string();
        let available =
            |running| parse(body.as_bytes(), &Version::parse(running).unwrap()).is_ok_and(|release| release.is_some());
        assert!(available("1.2.10-rc.1"));
        assert!(!available("1.2.10+build.2"));
        assert!(!available("1.2.11-rc.1"));
    }

    #[test]
    fn requires_a_canonical_https_release_url() {
        for url in [
            "http://github.com/zzwong/rex-ox/releases/tag/v1.2.10",
            "https://example.invalid/zzwong/rex-ox/releases/tag/v1.2.10",
            "https://github.com.example.invalid/zzwong/rex-ox/releases/tag/v1.2.10",
            "https://github.com:443/zzwong/rex-ox/releases/tag/v1.2.10",
            "https://github.com@github.com/zzwong/rex-ox/releases/tag/v1.2.10",
            "https://github.com/zzwong/another-repo/releases/tag/v1.2.10",
            "https://github.com/zzwong/rex-ox/releases-other/tag/v1.2.10",
            "https://github.com/zzwong/rex-ox/releases/../issues",
            "https://github.com/zzwong/rex-ox/releases/%2e%2e/issues",
            "https://github.com/zzwong/rex-ox/releases/..\\issues",
            "https://github.com/zzwong/rex-ox/releases/tag/v1.2.10\n",
            "https://github.com/zzwong/rex-ox/releases/tag/v1.\t2.10",
            "https://github.com/zzwong/rex-ox/releases/tag/v1.2.10\u{a0}",
            "https://github.com/zzwong/rex-ox/releases/tag/v1.2.10\u{7f}",
        ] {
            let mut value = listing();
            value["html_url"] = json!(url);
            assert!(parse_listing(&value).is_none(), "accepted {url:?}");
        }
    }

    #[cfg(all(debug_assertions, feature = "terminal-bench"))]
    #[test]
    fn fixture_endpoint_requires_numeric_loopback_http() {
        for (url, port) in [("http://127.0.0.1:4321/listing?fixture=1", 4321), ("http://[::1]/listing", 80)] {
            let (addr, uri) = fixture_endpoint(url).unwrap();
            assert!(addr.ip().is_loopback());
            assert_eq!(addr.port(), port);
            assert_eq!(uri.path(), "/listing");
        }
        for url in [
            "https://127.0.0.1:4321/listing",
            "http://localhost:4321/listing",
            "http://127.1:4321/listing",
            "http://192.0.2.1:4321/listing",
            "http://fixture@127.0.0.1:4321/listing",
        ] {
            assert!(fixture_endpoint(url).is_none(), "accepted {url}");
        }
    }

    async fn listener() -> (TcpListener, SocketAddr) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        (listener, addr)
    }

    async fn accept(listener: &TcpListener) -> (TcpStream, String) {
        let (stream, _) = listener.accept().await.unwrap();
        let mut stream = BufReader::new(stream);
        let mut request = String::new();
        loop {
            let start = request.len();
            assert_ne!(stream.read_line(&mut request).await.unwrap(), 0, "incomplete request");
            if &request[start..] == "\r\n" {
                return (stream.into_inner(), request);
            }
        }
    }

    async fn serve(listener: TcpListener, response: String) -> String {
        let (mut stream, request) = accept(&listener).await;
        stream.write_all(response.as_bytes()).await.unwrap();
        request
    }

    fn response(status: &str, headers: &str, body: &str) -> String {
        format!("HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {}\r\n{headers}\r\n{body}", body.len())
    }

    #[tokio::test]
    async fn sends_a_single_generic_get_and_reads_the_listing() {
        let (listener, addr) = listener().await;
        let serve = tokio::spawn(serve(listener, response("200 OK", "", &listing().to_string())));
        let release = latest_at(RUNNING, addr, || true).await.unwrap().unwrap();
        assert_eq!(release.version, "1.2.10");
        assert_eq!(release.url, URL);
        let request = serve.await.unwrap();
        let (line, headers) = request.strip_suffix("\r\n\r\n").unwrap().split_once("\r\n").unwrap();
        assert_eq!(line, format!("GET {API_PATH} HTTP/1.1"));
        let headers = headers.to_ascii_lowercase();
        let mut headers: Vec<_> = headers.split("\r\n").collect();
        headers.sort_unstable();
        assert_eq!(
            headers,
            [
                "accept: application/vnd.github+json",
                "connection: close",
                &format!("host: {addr}"),
                "user-agent: rex-ox-update-check"
            ],
        );
    }

    #[tokio::test]
    async fn does_not_follow_redirects_or_accept_error_bodies() {
        let (target, target_addr) = listener().await;
        for (status, headers) in [
            ("302 Found", format!("Location: http://{target_addr}{API_PATH}\r\n")),
            ("403 Forbidden", "Retry-After: 3600\r\n".to_owned()),
            ("429 Too Many Requests", "Retry-After: 3600\r\n".to_owned()),
        ] {
            let (listener, addr) = listener().await;
            let serve = tokio::spawn(serve(listener, response(status, &headers, &listing().to_string())));
            assert!(
                matches!(
                    timeout(Duration::from_secs(2), latest_at(RUNNING, addr, || true)).await.unwrap(),
                    Err(Error::Unavailable)
                ),
                "{status}"
            );
            serve.await.unwrap();
        }
        assert!(timeout(Duration::from_millis(50), target.accept()).await.is_err());
    }

    #[tokio::test]
    async fn refused_connection_is_silent() {
        // Reserve a port without listening so connect is refused.
        let socket = tokio::net::TcpSocket::new_v4().unwrap();
        socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
        assert!(matches!(latest_at(RUNNING, socket.local_addr().unwrap(), || true).await, Err(Error::Unavailable)));
    }

    #[tokio::test]
    async fn caps_a_chunked_response_without_a_content_length() {
        for (size, accepted) in [(MAX_BODY, true), (MAX_BODY + 1, false)] {
            let mut body = listing().to_string();
            body.extend(std::iter::repeat_n(' ', size - body.len()));
            let (listener, addr) = listener().await;
            let serve = tokio::spawn(async move {
                let (mut stream, _) = accept(&listener).await;
                let response = format!(
                    "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n{size:x}\r\n{body}\r\n0\r\n\r\n"
                );
                if let Err(err) = stream.write_all(response.as_bytes()).await {
                    // The client can close before the chunk terminator arrives.
                    use std::io::ErrorKind::{BrokenPipe, ConnectionReset};
                    assert!(!accepted && matches!(err.kind(), BrokenPipe | ConnectionReset), "{err}");
                }
            });
            assert_eq!(latest_at(RUNNING, addr, || true).await.is_ok(), accepted, "body size {size}");
            serve.await.unwrap();
        }
    }

    #[tokio::test]
    async fn opting_out_during_tls_handshake_prevents_the_get() {
        use rustls::{
            ServerConfig,
            pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
        };
        use std::cell::Cell;
        use tokio_rustls::TlsAcceptor;

        let (listener, addr) = listener().await;
        let cert =
            CertificateDer::from_pem_slice(include_bytes!("../../../core/tests/fixtures/tls/loopback.pem")).unwrap();
        let key =
            PrivateKeyDer::from_pem_slice(include_bytes!("../../../core/tests/fixtures/tls/loopback-key.pem")).unwrap();
        let root =
            CertificateDer::from_pem_slice(include_bytes!("../../../core/tests/fixtures/tls/ca/root.pem")).unwrap();
        let provider = Arc::new(aws_lc_rs::default_provider());
        let server = ServerConfig::builder_with_provider(provider.clone())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![cert], key)
            .unwrap();
        let mut roots = RootCertStore::empty();
        roots.add(root).unwrap();
        let client = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
        let allowed = Cell::new(true);
        let (reply, received) = timeout(Duration::from_secs(5), async {
            let fetch = async {
                let stream = TcpStream::connect(addr).await.unwrap();
                let stream = TlsConnector::from(Arc::new(client))
                    .connect(ServerName::IpAddress(addr.ip().into()), stream)
                    .await
                    .unwrap();
                request(stream, "localhost", API_PATH, &|| allowed.get()).await
            };
            let serve = async {
                let (mut stream, _) = listener.accept().await.unwrap();
                // Hold the TLS reply until the preference changed and the client sent its first record.
                let mut start = [0];
                assert_eq!(stream.peek(&mut start).await.unwrap(), 1);
                allowed.set(false);
                let mut tls = TlsAcceptor::from(Arc::new(server)).accept(&mut stream).await.unwrap();
                tls.read(&mut [0; 1]).await
            };
            tokio::join!(check(RUNNING, fetch, DEADLINE), serve)
        })
        .await
        .unwrap();
        assert!(matches!(reply, Err(Error::OptOut)));
        assert!(
            matches!(received, Ok(0)) || received.is_err_and(|err| err.kind() == std::io::ErrorKind::UnexpectedEof)
        );
    }

    #[tokio::test]
    async fn deadline_applies_to_a_stalled_body_and_closes_the_connection() {
        let (listener, addr) = listener().await;
        let serve = tokio::spawn(async move {
            let (mut stream, _) = accept(&listener).await;
            let body = listing().to_string();
            // Valid JSON alone cannot complete a response with missing bytes.
            let response = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}", body.len() + 1);
            stream.write_all(response.as_bytes()).await.unwrap();
            assert_eq!(stream.read(&mut [0]).await.unwrap(), 0);
        });
        let deadline = Duration::from_millis(250);
        let start = tokio::time::Instant::now();
        let (release, closed) = timeout(Duration::from_secs(2), async {
            tokio::join!(check(RUNNING, loopback(addr, API_PATH, &|| true), deadline), serve)
        })
        .await
        .unwrap();
        assert!(matches!(release, Err(Error::Unavailable)));
        closed.unwrap();
        assert!(start.elapsed() >= deadline);
    }
}
