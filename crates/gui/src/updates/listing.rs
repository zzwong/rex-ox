//! Read the public release listing without requesting any update assets.

use std::{
    future::Future,
    net::ToSocketAddrs,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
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

const PAGES_HOST: &str = "zzwong.github.io";
const PAGES_PATH: &str = "/rex-ox/latest.json";
const PAGES_DEADLINE: Duration = Duration::from_secs(4);
const API_HOST: &str = "api.github.com";
const API_PATH: &str = "/repos/zzwong/rex-ox/releases/latest";
const RELEASE_PREFIX: &str = "https://github.com/zzwong/rex-ox/releases/tag/v";
const DEADLINE: Duration = Duration::from_secs(10);
const MAX_BODY: usize = 256 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Release {
    pub(super) version: String,
    pub(super) url: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Error {
    Unavailable,
    OptOut,
    /// The service refused with 403 or 429, with the wait it asked for if it gave one.
    Limited(Option<Duration>),
}

/// The latest stable release, whichever version it is.
pub(super) type Reply = Result<Release, Error>;

#[derive(Deserialize)]
struct Listing {
    tag_name: String,
    html_url: String,
    draft: bool,
    prerelease: bool,
}

fn parse(body: &[u8]) -> Reply {
    let Listing { tag_name, html_url, draft, prerelease } =
        serde_json::from_slice(body).map_err(|_| Error::Unavailable)?;
    let tag = tag_name.strip_prefix('v').ok_or(Error::Unavailable)?;
    if draft || prerelease || !valid(tag, &html_url) {
        return Err(Error::Unavailable);
    }
    Ok(Release { version: tag.to_owned(), url: html_url })
}

fn stable(version: &str, url: &str) -> Option<Version> {
    if url.strip_prefix(RELEASE_PREFIX) != Some(version) {
        return None;
    }
    Version::parse(version).ok().filter(|version| version.pre.is_empty() && version.build.is_empty())
}

/// A stable release version with its canonical release page. Saved results
/// pass this again before another process uses them.
pub(super) fn valid(version: &str, url: &str) -> bool {
    stable(version, url).is_some()
}

/// Whether `release` is a newer stable release than `running`.
pub(super) fn newer(release: &Release, running: &str) -> bool {
    match (stable(&release.version, &release.url), Version::parse(running)) {
        (Some(candidate), Ok(running)) => candidate.cmp_precedence(&running).is_gt(),
        _ => false,
    }
}

/// The wait a 403 or 429 reply asks for: `Retry-After` in seconds, or the
/// reset time of an exhausted rate limit, whichever is later. Malformed
/// values are ignored.
fn asked_wait(headers: &header::HeaderMap, now: SystemTime) -> Option<Duration> {
    let number = |name: &str| headers.get(name)?.to_str().ok()?.trim().parse::<u64>().ok();
    let retry = number("retry-after").map(Duration::from_secs);
    let reset = (number("x-ratelimit-remaining") == Some(0))
        .then(|| number("x-ratelimit-reset"))
        .flatten()
        .and_then(|reset| UNIX_EPOCH.checked_add(Duration::from_secs(reset)))
        .and_then(|reset| reset.duration_since(now).ok());
    retry.into_iter().chain(reset).max()
}

pub(super) async fn latest(running: &str, allowed: fn() -> bool) -> Reply {
    require_enabled(&allowed)?;
    #[cfg(all(debug_assertions, feature = "terminal-bench"))]
    if let Some(value) = option_env!("REX_OX_TEST_RELEASE_URL") {
        let (addr, uri) = fixture_endpoint(value).ok_or(Error::Unavailable)?;
        let path = uri.path_and_query().map_or("/", |path| path.as_str());
        return check(running, loopback(addr, path, &allowed), DEADLINE).await;
    }
    with_fallback(running, allowed, https(PAGES_HOST, PAGES_PATH, allowed), https(API_HOST, API_PATH, allowed)).await
}

async fn with_fallback(
    running: &str,
    allowed: impl Fn() -> bool,
    pages: impl Future<Output = Result<Bytes, Error>>,
    api: impl Future<Output = Result<Bytes, Error>>,
) -> Reply {
    // Reserve time for the API without extending the overall check or ignoring a retry deadline.
    let deadline = tokio::time::Instant::now() + DEADLINE;
    match check(running, pages, PAGES_DEADLINE).await {
        Err(Error::Unavailable) => {
            require_enabled(&allowed)?;
            check(running, api, deadline.saturating_duration_since(tokio::time::Instant::now())).await
        }
        reply => reply,
    }
}

fn require_enabled(allowed: &impl Fn() -> bool) -> Result<(), Error> {
    if allowed() { Ok(()) } else { Err(Error::OptOut) }
}

#[cfg(any(test, all(debug_assertions, feature = "terminal-bench")))]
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
        Version::parse(running).map_err(|_| Error::Unavailable)?;
        parse(&body.await?)
    })
    .await
    .map_err(|_| Error::Unavailable)?
}

async fn https(host: &'static str, path: &'static str, allowed: fn() -> bool) -> Result<Bytes, Error> {
    // A stalled certificate file or resolver must not keep Tokio from shutting down.
    let (send, recv) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name("rex-release-endpoint".into())
        .spawn(move || {
            let result = (|| {
                let config = tls_config().ok_or(Error::Unavailable)?;
                require_enabled(&allowed)?;
                let addrs = (host, 443).to_socket_addrs().map_err(|_| Error::Unavailable)?.collect::<Vec<_>>();
                Ok((config, addrs))
            })();
            let _ = send.send(result);
        })
        .map_err(|_| Error::Unavailable)?;
    let (config, addrs) = recv.await.map_err(|_| Error::Unavailable)??;
    require_enabled(&allowed)?;
    let stream = TcpStream::connect(addrs.as_slice()).await.map_err(|_| Error::Unavailable)?;
    let name = ServerName::try_from(host).map_err(|_| Error::Unavailable)?;
    let stream = TlsConnector::from(Arc::new(config)).connect(name, stream).await.map_err(|_| Error::Unavailable)?;
    request(stream, host, path, &allowed).await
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
        match response.status() {
            StatusCode::OK => (),
            StatusCode::FORBIDDEN | StatusCode::TOO_MANY_REQUESTS => {
                return Err(Error::Limited(asked_wait(response.headers(), SystemTime::now())));
            }
            _ => return Err(Error::Unavailable),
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
        parse(value.to_string().as_bytes()).ok().filter(|release| newer(release, RUNNING))
    }

    #[test]
    fn reads_only_listing_metadata_and_compares_versions_numerically() {
        let mut value = listing();
        value["assets"] = json!({"ignored": "not an asset array"});
        value["body"] = json!("ignored release notes");
        let release = parse_listing(&value).unwrap();
        assert_eq!(release.version, "1.2.10");
        assert_eq!(release.url, URL);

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

    #[tokio::test]
    async fn malformed_running_version_does_not_start_a_request() {
        let body = std::future::poll_fn(|_| panic!("unexpected request"));
        assert!(matches!(check("1.02.9", body, DEADLINE).await, Err(Error::Unavailable)));
    }

    #[tokio::test]
    async fn pages_success_or_explicit_wait_never_contacts_the_api() {
        let unused = || async { panic!("unexpected API request") };
        let body = Bytes::from(listing().to_string());
        let reply = with_fallback(RUNNING, || true, async { Ok(body) }, unused()).await.unwrap();
        assert_eq!(reply.url, URL);
        for error in [Error::OptOut, Error::Limited(Some(Duration::from_secs(60)))] {
            assert_eq!(with_fallback(RUNNING, || true, async { Err(error) }, unused()).await, Err(error));
        }
    }

    #[tokio::test]
    async fn invalid_pages_listing_falls_back_unless_checks_were_disabled() {
        let invalid = || async { Ok(Bytes::from_static(b"{}")) };
        let api = async { Ok(Bytes::from(listing().to_string())) };
        assert_eq!(with_fallback(RUNNING, || true, invalid(), api).await.unwrap().url, URL);
        let unused = async { panic!("opted out before fallback") };
        assert_eq!(with_fallback(RUNNING, || false, invalid(), unused).await, Err(Error::OptOut));
        let limited = Error::Limited(Some(Duration::from_secs(90)));
        assert_eq!(with_fallback(RUNNING, || true, invalid(), async { Err(limited) }).await, Err(limited));
    }

    #[tokio::test(start_paused = true)]
    async fn stalled_pages_leaves_the_api_only_the_remaining_time() {
        let start = tokio::time::Instant::now();
        let api = async {
            assert_eq!(start.elapsed(), PAGES_DEADLINE);
            std::future::pending().await
        };
        assert_eq!(with_fallback(RUNNING, || true, std::future::pending(), api).await, Err(Error::Unavailable));
        assert_eq!(start.elapsed(), DEADLINE);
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
        assert!(parse(b"{").is_err());
    }

    #[test]
    fn running_build_metadata_does_not_change_semver_precedence() {
        let body = listing().to_string();
        let available = |running| parse(body.as_bytes()).is_ok_and(|release| newer(&release, running));
        assert!(available("1.2.10-rc.1"));
        assert!(!available("1.2.10+build.2"));
        assert!(!available("1.2.11-rc.1"));
    }

    #[test]
    fn release_page_must_match_the_offered_tag() {
        for url in [
            "https://github.com/zzwong/rex-ox/releases/tag/v1.2.11",
            "https://github.com/zzwong/rex-ox/releases/latest",
            "https://github.com/zzwong/rex-ox/releases/tag/v1.2.10?other",
        ] {
            let mut value = listing();
            value["html_url"] = json!(url);
            assert_eq!(parse(value.to_string().as_bytes()), Err(Error::Unavailable));
            assert!(!valid("1.2.10", url));
            assert!(!newer(&Release { version: "1.2.10".into(), url: url.into() }, RUNNING));
        }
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
    async fn missing_pages_file_uses_the_release_api() {
        let (pages, first) = listener().await;
        let (api, second) = listener().await;
        let missing = tokio::spawn(serve(pages, response("404 Not Found", "", "missing")));
        let found = tokio::spawn(serve(api, response("200 OK", "", &listing().to_string())));
        let reply = with_fallback(
            RUNNING,
            || true,
            loopback(first, PAGES_PATH, &|| true),
            loopback(second, API_PATH, &|| true),
        )
        .await;
        assert_eq!(reply.unwrap().url, URL);
        assert!(missing.await.unwrap().starts_with("GET /rex-ox/latest.json HTTP/1.1\r\n"));
        assert!(found.await.unwrap().starts_with("GET /repos/zzwong/rex-ox/releases/latest HTTP/1.1\r\n"));
    }

    #[tokio::test]
    async fn sends_a_single_generic_get_and_reads_the_listing() {
        let (listener, addr) = listener().await;
        let serve = tokio::spawn(serve(listener, response("200 OK", "", &listing().to_string())));
        let release = latest_at(RUNNING, addr, || true).await.unwrap();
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

    #[test]
    fn a_refusal_asks_for_the_later_of_retry_after_and_an_exhausted_limit_reset() {
        let now = UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        let wait = |pairs: &[(&'static str, &str)]| {
            let mut headers = header::HeaderMap::new();
            for (name, value) in pairs {
                headers.insert(*name, value.parse().unwrap());
            }
            asked_wait(&headers, now)
        };
        let reset = |after: u64| (1_800_000_000 + after).to_string();
        assert_eq!(wait(&[("retry-after", "120")]), Some(Duration::from_secs(120)));
        assert_eq!(
            wait(&[("x-ratelimit-remaining", "0"), ("x-ratelimit-reset", &reset(900))]),
            Some(Duration::from_secs(900))
        );
        // The later deadline wins.
        let both = [("retry-after", "60"), ("x-ratelimit-remaining", "0"), ("x-ratelimit-reset", &reset(900))];
        assert_eq!(wait(&both), Some(Duration::from_secs(900)));
        let both = [("retry-after", "7200"), ("x-ratelimit-remaining", "0"), ("x-ratelimit-reset", &reset(900))];
        assert_eq!(wait(&both), Some(Duration::from_secs(7200)));
        // A reset only counts once the limit is used up, and only in the future.
        assert_eq!(wait(&[("x-ratelimit-remaining", "12"), ("x-ratelimit-reset", &reset(900))]), None);
        assert_eq!(wait(&[("x-ratelimit-remaining", "0"), ("x-ratelimit-reset", "1700000000")]), None);
        for malformed in ["-5", "soon", "Wed, 21 Oct 2015 07:28:00 GMT", "1e3", ""] {
            assert_eq!(wait(&[("retry-after", malformed)]), None, "{malformed:?}");
        }
    }

    #[test]
    fn only_newer_stable_releases_with_canonical_pages_qualify() {
        let release = |version: &str, url: &str| Release { version: version.into(), url: url.into() };
        assert!(newer(&release("1.2.10", URL), RUNNING));
        assert!(!newer(&release("1.2.9", URL), RUNNING));
        assert!(!newer(&release("1.2.10-rc.1", URL), RUNNING));
        assert!(!newer(&release("1.2.10", "https://example.invalid/releases/tag/v1.2.10"), RUNNING));
        assert!(!newer(&release("1.2.10", URL), "not a version"));
        // Each copy compares the same release with its own version.
        assert!(newer(&release("1.2.10", URL), "1.2.8"));
        assert!(!newer(&release("1.2.10", URL), "1.3.0"));
    }

    #[tokio::test]
    async fn does_not_follow_redirects_or_accept_error_bodies() {
        let (target, target_addr) = listener().await;
        let hour = Some(Duration::from_secs(3600));
        for (status, headers, error) in [
            ("302 Found", format!("Location: http://{target_addr}{API_PATH}\r\n"), Error::Unavailable),
            ("403 Forbidden", "Retry-After: 3600\r\n".to_owned(), Error::Limited(hour)),
            ("429 Too Many Requests", "Retry-After: 3600\r\n".to_owned(), Error::Limited(hour)),
            ("403 Forbidden", String::new(), Error::Limited(None)),
            ("503 Service Unavailable", "Retry-After: 3600\r\n".to_owned(), Error::Unavailable),
        ] {
            let (listener, addr) = listener().await;
            let serve = tokio::spawn(serve(listener, response(status, &headers, &listing().to_string())));
            let reply = timeout(Duration::from_secs(2), latest_at(RUNNING, addr, || true)).await.unwrap();
            assert_eq!(reply.err(), Some(error), "{status} {headers:?}");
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
