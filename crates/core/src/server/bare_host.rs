//! Resolve a bare host once, without changing its saved address.

use std::{
    collections::HashMap,
    future::Future,
    net::{IpAddr, SocketAddr},
    sync::{Arc, LazyLock, Mutex, OnceLock},
    time::Duration,
};

use anyhow::{Context, Result};
use tokio::{
    sync::Mutex as AsyncMutex,
    time::{Instant, timeout, timeout_at},
};
use tokio_tungstenite::tungstenite;

use super::{
    BareHostFallback, CONNECT_TIMEOUT, ConnectTimeout, Target, Transport, WireOptions, Ws, connect_tcp_stream,
    host_with_brackets, network_url, upgrade,
};
use crate::control::{self, ProbeError};

const TCP_TIMEOUT: Duration = Duration::from_secs(3);
const CANDIDATES: [Candidate; 3] =
    [Candidate { tls: true, port: 443 }, Candidate { tls: true, port: 7297 }, Candidate { tls: false, port: 7297 }];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Candidate {
    tls: bool,
    port: u16,
}

impl Candidate {
    fn address(self, host: &str) -> String {
        let scheme = if self.tls { "https" } else { "http" };
        format!("{scheme}://{}:{}", host_with_brackets(host), self.port)
    }
}

#[derive(Default)]
struct Resolution {
    probing: AsyncMutex<()>,
    choice: OnceLock<Choice>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Choice {
    candidate: Candidate,
    // HTTPS authenticates the name each time. Plain HTTP stays on the
    // authorized peer so a new DNS answer cannot receive session traffic.
    http_peer: Option<SocketAddr>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Destination<'a> {
    Named(&'a str, Candidate),
    Pinned(SocketAddr),
}

impl Choice {
    fn destination(self, host: &str) -> Destination<'_> {
        self.http_peer.map_or(Destination::Named(host, self.candidate), Destination::Pinned)
    }

    pub(crate) fn address_for(self, address: &str) -> Option<String> {
        for_bare(address, |host| self.candidate.address(&host.to_ascii_lowercase()))
    }

    pub(crate) fn transport(self) -> Transport {
        if self.candidate.tls { Transport::Https } else { Transport::Http }
    }

    pub(crate) fn fallback(self) -> Option<BareHostFallback> {
        match (self.candidate.tls, self.candidate.port) {
            (true, 443) => None,
            (true, _) => Some(BareHostFallback::Https),
            (false, _) => Some(BareHostFallback::Http { loopback: self.http_peer?.ip().to_canonical().is_loopback() }),
        }
    }
}

static RESOLUTIONS: LazyLock<Mutex<HashMap<String, Arc<Resolution>>>> = LazyLock::new(Mutex::default);

pub(super) fn host<'a>(address: &str, target: &'a Target) -> Option<&'a str> {
    let Target::Net { host, .. } = target else { return None };
    let address = address.strip_suffix('/').unwrap_or(address);
    let no_port = if let Some(bracketed) = address.strip_prefix('[') {
        bracketed.split_once(']').is_some_and(|(_, after)| after.is_empty())
    } else {
        !address.contains(':')
    };
    (!address.contains("://") && no_port).then_some(host)
}

fn key(host: &str) -> String {
    let key = host.to_ascii_lowercase();
    #[cfg(test)]
    if let Some(port) = super::test_ports::key_port(host) {
        return format!("{key}/{port}");
    }
    key
}

fn for_bare<T>(address: &str, f: impl FnOnce(&str) -> T) -> Option<T> {
    let address = address.trim();
    let target = Target::parse(address).ok()?;
    Some(f(host(address, &target)?))
}

pub(super) fn forget(address: &str) {
    for_bare(address, |host| RESOLUTIONS.lock().unwrap().remove(&key(host)));
}

pub(super) fn unresolved(address: &str) -> bool {
    for_bare(address, |host| remembered(host).is_none()).unwrap_or(false)
}

fn remembered(host: &str) -> Option<Choice> {
    RESOLUTIONS.lock().unwrap().get(&key(host))?.choice.get().copied()
}

pub(super) fn address(address: &str) -> Option<String> {
    for_bare(address, |host| Some(remembered(host)?.candidate.address(&host.to_ascii_lowercase()))).flatten()
}

pub(super) fn transport(address: &str) -> Option<Transport> {
    for_bare(address, |host| remembered(host).map(Choice::transport)).flatten()
}

pub(super) fn fallback(address: &str) -> Option<BareHostFallback> {
    for_bare(address, |host| remembered(host)?.fallback()).flatten()
}

#[cfg(feature = "test-support")]
pub(super) fn seed_test_choice(address: &str, tls: bool, port: u16, http_peer: Option<SocketAddr>) {
    for_bare(address, |host| {
        let entry = RESOLUTIONS.lock().unwrap().entry(key(host)).or_default().clone();
        entry.choice.set(Choice { candidate: Candidate { tls, port }, http_peer }).expect("fixture choice already set");
    })
    .expect("expected a bare fixture host");
}

#[derive(Debug)]
struct BareHostFailure {
    label: String,
    timed_out: bool,
    http_not_allowed: bool,
}

impl std::fmt::Display for BareHostFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} did not answer over HTTPS on port 443 or 7297", self.label)?;
        if self.http_not_allowed {
            write!(f, ". {HTTP_NOT_ALLOWED}")
        } else {
            f.write_str(", or over HTTP on port 7297.")
        }
    }
}

impl std::error::Error for BareHostFailure {}

const HTTP_NOT_ALLOWED: &str = "Plain HTTP was not tried because this is not a tailnet address. If the server uses plain HTTP on a network you trust, enter the address as http://HOST:7297.";

#[derive(Debug)]
struct HttpNotAllowed;

impl std::fmt::Display for HttpNotAllowed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(HTTP_NOT_ALLOWED)
    }
}

impl std::error::Error for HttpNotAllowed {}

pub(crate) fn probe_error(err: &(dyn std::error::Error + 'static)) -> Option<ProbeError> {
    if let Some(failure) = err.downcast_ref::<BareHostFailure>() {
        return Some(if failure.timed_out { ProbeError::TimedOut } else { ProbeError::Unreachable });
    }
    err.is::<HttpNotAllowed>().then_some(ProbeError::Unreachable)
}

pub(super) fn failure_message(err: &anyhow::Error) -> Option<String> {
    if let Some(err) = err.downcast_ref::<BareHostFailure>() {
        return Some(err.to_string());
    }
    Some(err.downcast_ref::<HttpNotAllowed>()?.to_string())
}

pub(super) async fn open(
    host: &str,
    target: &Target,
    options: &WireOptions<'_>,
    pinned: Option<Choice>,
) -> Result<(Ws, Choice)> {
    let label = label(host, target);
    let dial = |choice, probe| dial(host, target, &label, options, choice, probe);
    if let Some(choice) = pinned {
        return open_chosen(&label, Instant::now() + CONNECT_TIMEOUT, choice, dial).await;
    }
    let resolution = RESOLUTIONS.lock().unwrap().entry(key(host)).or_default().clone();
    open_with(&resolution, &label, dial).await
}

async fn open_chosen<T, F: Future<Output = Result<(T, Option<SocketAddr>)>>>(
    label: &str,
    deadline: Instant,
    choice: Choice,
    dial: impl FnOnce(Choice, bool) -> F,
) -> Result<(T, Choice)> {
    let (ws, _) = timeout_at(deadline, dial(choice, false)).await.map_err(|_| connect_timeout(label))??;
    Ok((ws, choice))
}

fn connect_timeout(label: &str) -> ConnectTimeout {
    ConnectTimeout { message: format!("{label}: no answer within {}s", CONNECT_TIMEOUT.as_secs()) }
}

fn label(host: &str, target: &Target) -> String {
    if crate::ssh::is_plain_host(host) { host_with_brackets(host) } else { target.label() }
}

async fn open_with<T, F: Future<Output = Result<(T, Option<SocketAddr>)>>>(
    resolution: &Resolution,
    label: &str,
    mut dial: impl FnMut(Choice, bool) -> F,
) -> Result<(T, Choice)> {
    let deadline = Instant::now() + CONNECT_TIMEOUT;
    let probe = if resolution.choice.get().is_none() {
        // A single probe chooses for all concurrent opens. Forgetting a host
        // removes this entry, so an in-flight probe cannot restore it.
        Some(timeout_at(deadline, resolution.probing.lock()).await.map_err(|_| connect_timeout(label))?)
    } else {
        None
    };
    if let Some(&choice) = resolution.choice.get() {
        drop(probe);
        return open_chosen(label, deadline, choice, dial).await;
    }
    let (candidate, (ws, http_peer)) =
        try_candidates(label.to_owned(), deadline, |candidate| dial(Choice { candidate, http_peer: None }, true))
            .await?;
    let choice = Choice { candidate, http_peer };
    let _ = resolution.choice.set(choice);
    Ok((ws, choice))
}

async fn try_candidates<T, F: Future<Output = Result<T>>>(
    label: String,
    deadline: Instant,
    mut dial: impl FnMut(Candidate) -> F,
) -> Result<(Candidate, T)> {
    let mut timed_out = true;
    let mut http_not_allowed = false;
    for (i, candidate) in CANDIDATES.into_iter().enumerate() {
        // Leave time for later candidates even if an accepted TCP socket
        // stalls during TLS or the upgrade. Fast failures leave their time.
        let now = Instant::now();
        let budget = deadline.saturating_duration_since(now) / (CANDIDATES.len() - i) as u32;
        match timeout_at(now + budget, dial(candidate)).await {
            Ok(Ok(ws)) => return Ok((candidate, ws)),
            Ok(Err(err)) => {
                let kind = control::classify_probe_error(&err);
                if err.is::<HttpNotAllowed>() {
                    http_not_allowed = true;
                } else if !can_advance(&err, kind) {
                    return Err(err);
                }
                timed_out &= kind == ProbeError::TimedOut;
            }
            Err(_) => continue,
        }
    }
    Err(BareHostFailure { label, timed_out, http_not_allowed }.into())
}

fn can_advance(err: &anyhow::Error, kind: ProbeError) -> bool {
    match kind {
        ProbeError::TimedOut | ProbeError::ConnectionRefused | ProbeError::Unreachable | ProbeError::Tls => true,
        // An endpoint can close before even speaking TLS, without returning
        // a TLS alert or an HTTP status.
        ProbeError::Unavailable => err
            .chain()
            .any(|cause| matches!(cause.downcast_ref::<tungstenite::Error>(), Some(tungstenite::Error::Io(_)))),
        _ => false,
    }
}

async fn connect_tcp<T>(tcp: impl Future<Output = std::io::Result<T>>, probe: bool) -> Result<T> {
    Ok(if probe { timeout(TCP_TIMEOUT, tcp).await? } else { tcp.await }?)
}

async fn dial(
    host: &str,
    target: &Target,
    label: &str,
    options: &WireOptions<'_>,
    choice: Choice,
    probe: bool,
) -> Result<(Ws, Option<SocketAddr>)> {
    let candidate = choice.candidate;
    let tcp = async {
        match choice.destination(host) {
            Destination::Named(host, candidate) => {
                let port = candidate.port;
                #[cfg(any(test, feature = "test-support"))]
                let port = super::test_ports::bare_dial_port(host, candidate.tls, port)?;
                connect_tcp_stream((host, port)).await
            }
            Destination::Pinned(peer) => connect_tcp_stream(peer).await,
        }
    };
    let stream = connect_tcp(tcp, probe).await.with_context(|| format!("connect {label}"))?;
    let http_peer = authorize_http(candidate, || stream.peer_addr(), || stream.local_addr())?;
    let url = network_url(candidate.tls, host, candidate.port, options.path);
    Ok((upgrade(target, label, Box::new(stream), url, options).await?, http_peer))
}

fn authorize_http(
    candidate: Candidate,
    peer: impl FnOnce() -> std::io::Result<SocketAddr>,
    local: impl FnOnce() -> std::io::Result<SocketAddr>,
) -> Result<Option<SocketAddr>> {
    if candidate.tls {
        return Ok(None);
    }
    let peer = peer().map_err(|_| HttpNotAllowed)?;
    let local = local().map_err(|_| HttpNotAllowed)?;
    let peer_ip = peer.ip().to_canonical();
    let local_ip = local.ip().to_canonical();
    if !(peer_ip.is_loopback() && local_ip.is_loopback() || is_tailscale(peer_ip) && is_tailscale(local_ip)) {
        return Err(HttpNotAllowed.into());
    }
    Ok(Some(peer))
}

pub(super) fn is_tailscale(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let [first, second, ..] = ip.octets();
            first == 100 && (64..128).contains(&second)
        }
        IpAddr::V6(ip) => {
            let segments = ip.segments();
            // 4via6 can leave the encrypted route at a subnet router.
            segments[..3] == [0xfd7a, 0x115c, 0xa1e0] && segments[3] != 0xb1a
        }
    }
}

#[cfg(test)]
mod tests;
