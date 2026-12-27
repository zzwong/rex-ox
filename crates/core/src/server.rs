//! Where a Rex server listens, and opening WebSockets to it.
//!
//! A local server listens on a Unix socket. A remote one is reached over
//! HTTPS, such as the address built-in Tailscale gives it,
//! `https://rex.example.test`, or over SSH (see [`crate::ssh`]). A host
//! without a scheme or port tries HTTPS on 443, then HTTPS on 7297, then
//! plain HTTP on 7297. That fallback requires both socket addresses to be
//! loopback or both to be in Tailscale ranges, excluding 4via6. The range
//! check does not verify the route. Rex does not encrypt plain HTTP.
//! Reconnects and data streams keep the chosen scheme and port. HTTPS
//! resolves the name again; plain HTTP keeps the original socket address.
//! New connections reuse the remembered choice until it is forgotten.

use std::{
    ffi::CString,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    os::fd::AsRawFd,
    path::PathBuf,
    ptr,
    time::Duration,
};

use anyhow::{Context, Result, anyhow, bail};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::{TcpStream, UnixStream},
};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, client_async_tls_with_config,
    tungstenite::{self, client::IntoClientRequest, http::HeaderValue, protocol::WebSocketConfig},
};

mod bare_host;
mod terminal_read;

pub(crate) use bare_host::probe_error as bare_host_probe_error;

/// Covers the TCP connect, the TLS handshake and the HTTP upgrade, so an
/// unreachable host fails instead of hanging the client.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug)]
pub(crate) struct ConnectTimeout {
    message: String,
}

impl std::fmt::Display for ConnectTimeout {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ConnectTimeout {}

#[derive(Debug)]
struct UnixConnect {
    socket: String,
    kind: std::io::ErrorKind,
}

impl std::fmt::Display for UnixConnect {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "connect {}", self.socket)
    }
}

/// Only the initial connect to a directly addressed Unix socket carries this
/// context. A forwarder or a failure after connect says nothing about its listener.
pub fn unix_connect_error_kind(err: &anyhow::Error) -> Option<std::io::ErrorKind> {
    err.downcast_ref::<UnixConnect>().map(|connect| connect.kind)
}

#[derive(Debug)]
pub(crate) struct HttpRefusal {
    pub status: u16,
    message: String,
}

impl std::fmt::Display for HttpRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for HttpRefusal {}

pub trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}

pub type Ws = WebSocketStream<MaybeTlsStream<Box<dyn Io>>>;

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Target {
    Unix(String),
    Net { tls: bool, host: String, port: u16 },
    Ssh(crate::ssh::SshTarget),
}

// Address errors never repeat the address: one copied from a service URL can
// carry a user name, password or token, and these errors reach stderr and logs.
const UNSUPPORTED_SCHEME: &str =
    "the server address has an unsupported scheme; use https://, http://, ssh:// or unix://";
const PATH: &str =
    "the server address can't have a path; use a host and optional port, such as rex.your-tailnet.ts.net:8443";
const NO_HOST: &str = "the server address has no host; use a host, such as rex.your-tailnet.ts.net, or a socket path";
const UNCLOSED_BRACKET: &str = "the server address has an unclosed [; write an IPv6 address as [fd7a::1]:8443";

/// The port in an address, with an error that names only the problem.
pub(crate) fn parse_port(port: &str) -> Result<u16> {
    port.parse().map_err(|_| anyhow!("the server address has a bad port; use a number up to 65535, such as 8443"))
}

/// A server address that may contain a secret. The error never stores the address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AddressRefusal {
    Credentials,
    Query,
    Fragment,
    PercentEncoding,
}

impl AddressRefusal {
    pub const fn message(self) -> &'static str {
        match self {
            Self::Credentials => "Remove the user name or password from the server address.",
            Self::Query => "Remove the query string (the ? and what follows).",
            Self::Fragment => "Remove the fragment (the # and what follows).",
            Self::PercentEncoding => {
                "Remove percent encoding from the server address. Enter the host name or IP address directly."
            }
        }
    }
}

impl std::fmt::Display for AddressRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for AddressRefusal {}

/// Why a server address was refused, even if the rest of the address is malformed.
pub fn address_refusal(address: &str) -> Option<AddressRefusal> {
    check_address(address).err()?.downcast_ref::<AddressRefusal>().copied()
}

pub(crate) fn refuse_query_or_fragment(address: &str) -> Result<()> {
    if let Some(pos) = address.find(['?', '#']) {
        let reason = if address.as_bytes()[pos] == b'?' { AddressRefusal::Query } else { AddressRefusal::Fragment };
        return Err(reason.into());
    }
    Ok(())
}

impl Target {
    /// Accepts the forms `rex -S` does for an address: a socket path,
    /// `unix://PATH`, a URL, or `HOST[:PORT]`, whose default scheme is HTTPS.
    pub(crate) fn parse(s: &str) -> Result<Self> {
        if let Some(path) = s.strip_prefix("unix://") {
            return Ok(Self::Unix(path.to_owned()));
        }
        if s.starts_with('/') || s.starts_with('.') {
            return Ok(Self::Unix(s.to_owned()));
        }
        if let Some(rest) = s.strip_prefix("ssh://") {
            return Ok(Self::Ssh(crate::ssh::SshTarget::parse(rest)?));
        }
        let scheme = s.split_once("://").filter(|(prefix, _)| !prefix.contains(['?', '#', '@']));
        let (tls, rest) = match scheme {
            Some(("https" | "wss", rest)) => (true, rest),
            Some(("http" | "ws", rest)) => (false, rest),
            Some(_) => bail!(UNSUPPORTED_SCHEME),
            None => (true, s),
        };
        refuse_query_or_fragment(rest)?;
        let authority = rest.strip_suffix('/').unwrap_or(rest);
        if authority.split('/').next().is_some_and(|host| host.contains('@')) {
            return Err(AddressRefusal::Credentials.into());
        }
        if authority.contains('/') {
            bail!(PATH);
        }
        let (host, port) = if let Some(v6) = authority.strip_prefix('[') {
            let (host, after) = v6.split_once(']').ok_or_else(|| anyhow!(UNCLOSED_BRACKET))?;
            // A percent sign can introduce a zone only inside an IPv6 literal.
            if after.contains('%') || host.split_once('%').is_some_and(|(ip, _)| ip.parse::<Ipv6Addr>().is_err()) {
                return Err(AddressRefusal::PercentEncoding.into());
            }
            (host, after.strip_prefix(':'))
        } else {
            if authority.contains('%') {
                return Err(AddressRefusal::PercentEncoding.into());
            }
            match authority.rsplit_once(':') {
                Some((host, port)) => (host, Some(port)),
                None => (authority, None),
            }
        };
        if host.is_empty() {
            bail!(NO_HOST);
        }
        let port = match port {
            Some(p) => parse_port(p)?,
            None if tls => 443,
            None => 80,
        };
        Ok(Self::Net { tls, host: host.to_owned(), port })
    }

    /// The server for connection errors. Unrecognized host spellings aren't shown.
    fn label(&self) -> String {
        let plain = crate::ssh::is_plain_host;
        match self {
            Self::Unix(path) => path.clone(),
            Self::Net { host, .. } if plain(host) => canonical_target(self.clone()),
            Self::Ssh(t) if plain(t.host()) => format!("ssh://{}", t.host()),
            Self::Net { .. } | Self::Ssh(_) => "the server".to_owned(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transport {
    Unix,
    Https,
    Http,
    Ssh,
}

/// Classifies an address without returning its host, socket path or parse error.
pub fn transport(address: &str) -> Option<Transport> {
    match Target::parse(address.trim()).ok()? {
        Target::Unix(_) => Some(Transport::Unix),
        Target::Net { tls: true, .. } => Some(Transport::Https),
        Target::Net { tls: false, .. } => Some(Transport::Http),
        Target::Ssh(_) => Some(Transport::Ssh),
    }
}

/// The port of an explicit `http://` or `ws://` address that gets a warning.
/// Loopback literals, `localhost` and its subdomains, `.ts.net` names, and
/// Tailscale address ranges (except 4via6) are exempt. This check does not
/// resolve names or verify the route.
pub fn unencrypted_remote_port(address: &str) -> Option<u16> {
    let address = address.trim();
    if address_refusal(address).is_some() {
        return None;
    }
    // A bare host tries HTTPS first, so only an explicit scheme says the
    // saved address is plain HTTP.
    let plain = ["http://", "ws://"]
        .iter()
        .any(|scheme| address.get(..scheme.len()).is_some_and(|prefix| prefix.eq_ignore_ascii_case(scheme)));
    if !plain {
        return None;
    }
    let Target::Net { tls: false, host, port } = Target::parse(address).ok()? else { return None };
    (!exempt_from_plain_http_warning(&host)).then_some(port)
}

fn exempt_from_plain_http_warning(host: &str) -> bool {
    if let Some(ip) = host.parse::<IpAddr>().ok().or_else(|| numeric_host_ip(host)) {
        let ip = ip.to_canonical();
        return ip.is_loopback() || bare_host::is_tailscale(ip);
    }
    let name = host.strip_suffix('.').unwrap_or(host).to_ascii_lowercase();
    name == "localhost" || name.ends_with(".localhost") || name.ends_with(".ts.net")
}

fn numeric_host_ip(host: &str) -> Option<IpAddr> {
    let host = CString::new(host).ok()?;
    // Match the dialer's legacy IPv4 and scoped IPv6 syntax without looking up names.
    let hints = libc::addrinfo {
        ai_flags: libc::AI_NUMERICHOST,
        ai_family: libc::AF_UNSPEC,
        ai_socktype: libc::SOCK_STREAM,
        ai_protocol: 0,
        ai_addrlen: 0,
        ai_addr: ptr::null_mut(),
        ai_canonname: ptr::null_mut(),
        ai_next: ptr::null_mut(),
    };
    let mut result = ptr::null_mut();
    // SAFETY: `host` is NUL-terminated, `hints` is initialized, and `result`
    // is writable. On success the list owns a socket address of the stated
    // family. Copy the IP before freeing the list.
    unsafe {
        if libc::getaddrinfo(host.as_ptr(), ptr::null(), &hints, &mut result) != 0 || result.is_null() {
            return None;
        }
        let addr = &*result;
        let ip = match addr.ai_family {
            libc::AF_INET => {
                let addr = &*addr.ai_addr.cast::<libc::sockaddr_in>();
                Some(Ipv4Addr::from(u32::from_be(addr.sin_addr.s_addr)).into())
            }
            libc::AF_INET6 => {
                let addr = &*addr.ai_addr.cast::<libc::sockaddr_in6>();
                Some(Ipv6Addr::from(addr.sin6_addr.s6_addr).into())
            }
            _ => None,
        };
        libc::freeaddrinfo(result);
        ip
    }
}

/// Where a bare host last completed a WebSocket upgrade in this process.
pub fn resolved_address(address: &str) -> Option<String> {
    bare_host::address(address)
}

/// The chosen transport for a bare host, if it has completed an upgrade.
pub fn resolved_transport(address: &str) -> Option<Transport> {
    bare_host::transport(address)
}

/// Leave room for a first bare-host search when timing an optional read or observer.
pub fn with_bare_host_probe_time(address: &str, budget: Duration) -> Duration {
    if bare_host::unresolved(address) { budget.saturating_add(CONNECT_TIMEOUT) } else { budget }
}

/// The non-default transport a bare host selected on port 7297.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BareHostFallback {
    Https,
    Http { loopback: bool },
}

/// `None` for HTTPS on port 443, explicit addresses, or hosts not yet resolved.
pub fn resolved_fallback(address: &str) -> Option<BareHostFallback> {
    bare_host::fallback(address)
}

/// Forget the candidate for new connections. Existing attachments keep their peer.
pub fn forget_bare_host(address: &str) {
    bare_host::forget(address);
}

/// A user-facing description of a failed bare-host search or HTTP policy check.
pub fn bare_host_failure(err: &anyhow::Error) -> Option<String> {
    bare_host::failure_message(err)
}

/// The host in a remote Rex address, without its scheme, user, port or socket path.
/// This compares machine names without treating different endpoints as the same server.
pub fn host_part(address: &str) -> Option<String> {
    match Target::parse(address.trim()).ok()? {
        Target::Unix(_) => None,
        Target::Net { host, .. } => Some(host),
        Target::Ssh(target) => Some(target.host().to_owned()),
    }
}

/// Normalizes `s` so equivalent spellings of one server match: a local socket
/// (`unix:///p` vs `/p`), a URL (bare host vs `https://`, `wss://`, host case,
/// default port, trailing slash) or an `ssh://` host's case.
pub fn canonical_address(s: &str) -> String {
    let trimmed = s.trim();
    match Target::parse(trimmed) {
        Ok(target) => canonical_target(target),
        Err(_) => trimmed.strip_suffix('/').unwrap_or(trimmed).to_owned(),
    }
}

/// Identity for script question consent, not for rewriting saved addresses.
/// A relative Unix path has no stable endpoint across launches.
pub fn permission_endpoint(raw: &str) -> Option<String> {
    match Target::parse(raw.trim()).ok()? {
        Target::Unix(path) => path.starts_with('/').then(|| format!("unix://{path}")),
        // OpenSSH can pass the original destination to a proxy command (%n).
        Target::Ssh(t) => Some(ssh_address(&t, t.host())),
        target => Some(canonical_target(target)),
    }
}

fn host_with_brackets(host: &str) -> String {
    if host.contains(':') { format!("[{host}]") } else { host.to_owned() }
}

fn canonical_target(target: Target) -> String {
    match target {
        Target::Unix(path) => path,
        Target::Net { tls, host, port } => {
            let scheme = if tls { "https" } else { "http" };
            let host = host_with_brackets(&host.to_ascii_lowercase());
            if port == if tls { 443 } else { 80 } {
                format!("{scheme}://{host}")
            } else {
                format!("{scheme}://{host}:{port}")
            }
        }
        // The port stays as written: without one, ~/.ssh/config may pick a
        // port other than 22, so the two aren't known to be the same server.
        Target::Ssh(t) => ssh_address(&t, &t.host().to_ascii_lowercase()),
    }
}

fn ssh_address(target: &crate::ssh::SshTarget, host: &str) -> String {
    let mut address = String::from("ssh://");
    if let Some((user, _)) = target.dest.rsplit_once('@') {
        address.push_str(user);
        address.push('@');
    }
    if target.bracketed {
        address.push('[');
    }
    address.push_str(host);
    if target.bracketed {
        address.push(']');
    }
    if let Some(port) = target.port {
        address.push(':');
        address.push_str(&port.to_string());
    }
    address.push_str(target.socket.as_deref().unwrap_or_default());
    address
}

/// Whether `a` and `b` refer to the same Rex server address.
pub fn same_server(a: &str, b: &str) -> bool {
    canonical_address(a) == canonical_address(b)
}

/// Whether `s` is an address a client can reach a server at, in the forms
/// `rex -S` takes.
pub fn check_address(s: &str) -> Result<()> {
    Target::parse(s.trim()).map(|_| ())
}

/// Whether `server` names a server on this machine, where the connection
/// can't drop the way a network can.
pub fn is_local(server: &str) -> bool {
    matches!(Target::parse(server.trim()), Ok(Target::Unix(_)))
}

pub fn default_server() -> String {
    env_server().unwrap_or_else(local_socket)
}

/// The server the launch environment names, if any.
pub fn env_server() -> Option<String> {
    // Rex sets REX_SERVER in its own terminals.
    std::env::var("REX_SERVER").or_else(|_| std::env::var("REX_SOCKET")).ok()
}

/// The local machine, even if the launch environment points at a different server.
pub fn local_socket() -> String {
    use std::os::unix::fs::MetadataExt;
    // The rex CLI looks for its server's socket directly in REX_RUNTIME_DIR
    // when that is set, so a server started there is this machine's.
    if let Some(dir) = std::env::var_os("REX_RUNTIME_DIR").map(std::path::PathBuf::from).filter(|p| p.is_absolute()) {
        return dir.join("server.sock").to_string_lossy().into_owned();
    }
    let uid = std::fs::metadata("/proc/self").map(|m| m.uid()).unwrap_or(1000);
    format!("/run/user/{uid}/rex/server.sock")
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LocalSocket {
    pub inode: u32,
    pub cookie: u64,
}

#[derive(Default)]
pub(crate) struct WsPeer {
    pub bare_choice: Option<BareChoice>,
    pub ssh_forward: Option<PathBuf>,
    pub local_pid: Option<u32>,
    pub local_socket: Option<LocalSocket>,
}

fn local_socket_identity(stream: &UnixStream) -> Option<LocalSocket> {
    use std::os::unix::fs::MetadataExt;

    let fd = stream.as_raw_fd();
    let inode = std::fs::metadata(format!("/proc/self/fd/{fd}")).ok()?.ino();
    let inode = u32::try_from(inode).ok()?;
    let mut cookie = 0u64;
    let mut length = std::mem::size_of_val(&cookie) as libc::socklen_t;
    // SAFETY: `fd` is the live UnixStream descriptor; `cookie` and `length`
    // point to valid writable values of the sizes passed to getsockopt.
    let result = unsafe {
        libc::getsockopt(fd, libc::SOL_SOCKET, libc::SO_COOKIE, (&mut cookie as *mut u64).cast(), &mut length)
    };
    (result == 0 && usize::try_from(length).ok()? == std::mem::size_of_val(&cookie))
        .then_some(LocalSocket { inode, cookie })
}

pub async fn open_ws(server: &str, path: &str, subprotocol: &str) -> Result<Ws> {
    Ok(Endpoint::new(server).open(path, subprotocol).await?.0)
}

/// Like `open_ws`, refusing any frame or message from the server longer
/// than `max_message` before it is buffered.
pub async fn open_ws_limited(server: &str, path: &str, subprotocol: &str, max_message: usize) -> Result<Ws> {
    Endpoint::new(server).open_limited(path, subprotocol, max_message).await
}

/// Keep the saved address for TLS and the HTTP Host header, even when a
/// ticket or reconnect token requires dialing the original socket peer.
#[derive(Clone, Copy)]
pub(crate) struct Endpoint<'a> {
    pub address: &'a str,
    pub bare_choice: Option<BareChoice>,
    pub prompts: Option<&'a crate::ssh::ConnectionPrompts>,
}

pub(crate) use bare_host::Choice as BareChoice;

impl<'a> Endpoint<'a> {
    pub fn new(address: &'a str) -> Self {
        Self { address, bare_choice: None, prompts: None }
    }

    pub async fn open(self, path: &str, subprotocol: &str) -> Result<(Ws, WsPeer)> {
        open_ws_configured(self, path, subprotocol, None, false).await
    }

    pub async fn open_limited(self, path: &str, subprotocol: &str, max_message: usize) -> Result<Ws> {
        let config = WebSocketConfig::default().max_message_size(Some(max_message)).max_frame_size(Some(max_message));
        Ok(open_ws_configured(self, path, subprotocol, Some(config), false).await?.0)
    }

    pub async fn open_terminal(self) -> Result<Ws> {
        // Use a small codec reservation because the transport reads ahead during bursts.
        let config = WebSocketConfig::default().read_buffer_size(4096);
        Ok(open_ws_configured(self, "/api/data", crate::data::TERMINAL_SUBPROTOCOL, Some(config), true).await?.0)
    }
}

async fn open_ws_configured(
    endpoint: Endpoint<'_>,
    path: &str,
    subprotocol: &str,
    config: Option<WebSocketConfig>,
    terminal_read_ahead: bool,
) -> Result<(Ws, WsPeer)> {
    let server = endpoint.address.trim();
    let target = Target::parse(server)?;
    let options = WireOptions { path, subprotocol, config, terminal_read_ahead };
    if let Some(host) = bare_host::host(server, &target) {
        let (ws, choice) = bare_host::open(host, &target, &options, endpoint.bare_choice).await?;
        return Ok((ws, WsPeer { bare_choice: Some(choice), ..WsPeer::default() }));
    }
    // Logging in over SSH and setting up its forward come first.
    let limit =
        if matches!(target, Target::Ssh(_)) { CONNECT_TIMEOUT + crate::ssh::SETUP_TIMEOUT } else { CONNECT_TIMEOUT };
    tokio::time::timeout(limit, connect(&target, endpoint, &options)).await.map_err(|_| {
        anyhow!(ConnectTimeout { message: format!("{}: no answer within {}s", target.label(), limit.as_secs()) })
    })?
}

struct WireOptions<'a> {
    path: &'a str,
    subprotocol: &'a str,
    config: Option<WebSocketConfig>,
    terminal_read_ahead: bool,
}

async fn connect(target: &Target, endpoint: Endpoint<'_>, options: &WireOptions<'_>) -> Result<(Ws, WsPeer)> {
    let path = options.path;
    let mut peer = WsPeer::default();
    let (io, url): (Box<dyn Io>, String) = match target {
        Target::Ssh(t) => {
            let setup = crate::ssh::local_socket(endpoint.address.trim(), t);
            let local = match endpoint.prompts {
                Some(route) => route.clone().scope(setup).await?,
                None => setup.await?,
            };
            let s = UnixStream::connect(&local).await.with_context(|| format!("connect {}", local.display()))?;
            // Peer credentials on this stream identify the forwarder, not Rex.
            peer.ssh_forward = Some(local);
            (Box::new(s), format!("ws://localhost{path}"))
        }
        Target::Unix(socket) => {
            let s = UnixStream::connect(socket).await.map_err(|err| {
                let context = UnixConnect { socket: socket.clone(), kind: err.kind() };
                anyhow!(err).context(context)
            })?;
            peer.local_pid = s.peer_cred().ok().and_then(|c| c.pid()).filter(|&pid| pid > 0).map(|pid| pid as u32);
            peer.local_socket = local_socket_identity(&s);
            // Over a Unix socket the server accepts any host name.
            (Box::new(s), format!("ws://localhost{path}"))
        }
        Target::Net { tls, host, port } => {
            let s = dial_tcp(host, *tls, *port).await.with_context(|| format!("connect {}", target.label()))?;
            (Box::new(s), network_url(*tls, host, *port, path))
        }
    };
    Ok((upgrade(target, &target.label(), io, url, options).await?, peer))
}

/// The local server has already upgraded this socket to a data-only pairing tunnel.
pub(crate) async fn guest_terminal(socket: UnixStream) -> Result<Ws> {
    let options = WireOptions {
        path: "/api/data",
        subprotocol: crate::data::TERMINAL_SUBPROTOCOL,
        config: Some(WebSocketConfig::default().read_buffer_size(4096)),
        terminal_read_ahead: true,
    };
    upgrade(&Target::Unix(String::new()), "guest", Box::new(socket), "ws://localhost/api/data".into(), &options).await
}

async fn dial_tcp(host: &str, _tls: bool, port: u16) -> std::io::Result<TcpStream> {
    #[cfg(any(test, feature = "test-support"))]
    let port = test_ports::dial_port(host, _tls, port)?;
    connect_tcp_stream((host, port)).await
}

async fn connect_tcp_stream(address: impl tokio::net::ToSocketAddrs) -> std::io::Result<TcpStream> {
    let stream = TcpStream::connect(address).await?;
    // Keystrokes go out one small message at a time.
    stream.set_nodelay(true)?;
    Ok(stream)
}

fn network_url(tls: bool, host: &str, port: u16, path: &str) -> String {
    format!("{}://{}:{port}{path}", if tls { "wss" } else { "ws" }, host_with_brackets(host))
}

async fn upgrade(target: &Target, label: &str, io: Box<dyn Io>, url: String, options: &WireOptions<'_>) -> Result<Ws> {
    let mut req = url.into_client_request()?;
    req.headers_mut().insert("Sec-WebSocket-Protocol", HeaderValue::from_str(options.subprotocol)?);
    let io = if options.terminal_read_ahead { Box::new(terminal_read::TerminalRead::new(io)) } else { io };
    match client_async_tls_with_config(req, io, options.config, None).await {
        Ok((ws, _)) => Ok(ws),
        Err(tungstenite::Error::Http(resp)) => {
            let status = resp.status().as_u16();
            let body = resp.body().as_deref().map(String::from_utf8_lossy).unwrap_or_default();
            let reason = serde_json::from_str::<serde_json::Value>(&body)
                .ok()
                .and_then(|v| v["error"].as_str().map(str::to_owned))
                .unwrap_or_else(|| body.trim().to_owned());
            Err(anyhow!(HttpRefusal {
                status,
                message: format!("{label} refused the connection ({}): {reason}", resp.status()),
            }))
        }
        Err(e) if let Target::Ssh(t) = target => Err(crate::ssh::no_server(t, anyhow!(e))),
        Err(e) => Err(anyhow!(e).context(format!("connect {label}"))),
    }
}

#[cfg(any(test, feature = "test-support"))]
mod test_ports;

#[cfg(feature = "test-support")]
pub mod test_support;

#[cfg(test)]
mod tests {
    use super::*;

    fn net(tls: bool, host: &str, port: u16) -> Target {
        Target::Net { tls, host: host.into(), port }
    }

    #[test]
    fn addresses_parse_like_rex_dash_s() {
        let unix = |p: &str| Target::Unix(p.into());
        assert_eq!(Target::parse("/run/user/1000/rex/server.sock").unwrap(), unix("/run/user/1000/rex/server.sock"));
        assert_eq!(Target::parse("unix:///tmp/rex.sock").unwrap(), unix("/tmp/rex.sock"));
        assert_eq!(Target::parse("rex.tail1234.ts.net").unwrap(), net(true, "rex.tail1234.ts.net", 443));
        assert_eq!(Target::parse("https://rex.tail1234.ts.net/").unwrap(), net(true, "rex.tail1234.ts.net", 443));
        assert_eq!(Target::parse("http://studio:8080").unwrap(), net(false, "studio", 8080));
        assert_eq!(Target::parse("[fd7a::1]:9000").unwrap(), net(true, "fd7a::1", 9000));
        assert_eq!(Target::parse("https://[fe80::1%25iface]:8443").unwrap(), net(true, "fe80::1%25iface", 8443));
        assert!(Target::parse("ftp://x").is_err());
        assert!(Target::parse("host/path").is_err());
        assert!(Target::parse("host:port").is_err());
    }

    #[test]
    fn refuses_network_credentials_and_queries() {
        for (address, message) in [
            ("https://SYNTHETIC_USER:SYNTHETIC_PASS@fixture.invalid:8443", "Remove the user name or password"),
            ("https://SYNTHETIC_USER:SYNTHETIC_PASS@fixture.invalid", "Remove the user name or password"),
            ("https://fixture.invalid?token=SYNTHETIC_QUERY", "Remove the query string"),
            ("http://SYNTHETIC_USER@fixture.invalid/", "Remove the user name or password"),
            ("fixture.invalid:8443?token=SYNTHETIC_QUERY", "Remove the query string"),
            ("wss://[::1]?token=SYNTHETIC_QUERY", "Remove the query string"),
            ("fixture.invalid?token=https://SYNTHETIC_QUERY", "Remove the query string"),
            ("https://fixture.invalid?", "Remove the query string"),
            ("https://@fixture.invalid", "Remove the user name or password"),
        ] {
            assert_refused(address, message);
        }
    }

    fn assert_refused(address: &str, message: &str) {
        let error = check_address(address).expect_err(address);
        assert!(address_refusal(address).is_some(), "{address}: {error:?}");
        let text = format!("{error:?}");
        assert!(text.contains(message), "{address}: {text}");
        assert!(!text.to_ascii_lowercase().contains("synthetic"), "{text}");
    }

    #[test]
    fn refuses_network_fragments() {
        for address in [
            "https://fixture.invalid#token=SYNTHETIC_FRAG",
            "https://fixture.invalid#@SYNTHETIC_FRAG",
            "fixture.invalid:8443#SYNTHETIC_FRAG",
            "ws://fixture.invalid/#next=https://SYNTHETIC_FRAG",
            "fixture.invalid#next=https://SYNTHETIC_FRAG",
        ] {
            assert_refused(address, "Remove the fragment");
        }
    }

    #[test]
    fn refuses_percent_encoded_authorities() {
        for address in [
            "https%3A%2F%2FSYNTHETIC_USER%3ASYNTHETIC_PASS%40fixture.invalid",
            "fixture.invalid%3Ftoken%3DSYNTHETIC_QUERY",
            "https://SYNTHETIC_USER%3ASYNTHETIC_PASS%40fixture.invalid",
            "https://[SYNTHETIC_USER%40fixture.invalid]:8443",
            "https://[::1]%23SYNTHETIC_FRAG",
            "ssh://fixture.invalid%3FSYNTHETIC_QUERY",
        ] {
            assert_refused(address, "Remove percent encoding");
        }
    }

    #[test]
    fn refuses_ssh_queries_and_fragments() {
        for (address, message) in [
            ("ssh://fixture.invalid?token=SYNTHETIC_QUERY", "Remove the query string"),
            ("ssh://fixture.invalid?token=SYNTHETIC_QUERY@fixture.invalid", "Remove the query string"),
            ("ssh://fixture.invalid#SYNTHETIC_FRAG/run/rex.sock", "Remove the fragment"),
            ("ssh://operator@fixture.invalid:2222/run/rex.sock#SYNTHETIC_FRAG", "Remove the fragment"),
            ("ssh://operator@fixture.invalid/run/rex.sock?SYNTHETIC_QUERY", "Remove the query string"),
        ] {
            assert_refused(address, message);
        }
    }

    #[test]
    fn address_errors_name_the_problem_without_repeating_the_address() {
        for (address, problem) in [
            ("https://fixture.invalid/service?token=SYNTHETIC_QUERY", "Remove the query string"),
            (
                "https://SYNTHETIC_USER:SYNTHETIC_PASS@fixture.invalid/SYNTHETIC_PATH",
                "Remove the user name or password",
            ),
            ("http://SYNTHETIC_USER@fixture.invalid:SYNTHETIC_PORT", "Remove the user name or password"),
            ("https://fixture.invalid/SYNTHETIC_PATH", "can't have a path"),
            ("fixture.invalid:99999", "bad port"),
            ("SYNTHETIC_SCHEME://fixture.invalid", "unsupported scheme"),
            ("ftp://SYNTHETIC_USER@fixture.invalid", "unsupported scheme"),
            ("wss://[SYNTHETIC_HOST", "unclosed ["),
            ("https://:SYNTHETIC_PORT", "no host"),
            ("", "no host"),
            ("ssh://SYNTHETIC_USER@fixture.invalid:SYNTHETIC_PORT/SYNTHETIC_PATH", "bad port"),
            ("ssh://SYNTHETIC_USER@[SYNTHETIC_HOST]/SYNTHETIC_PATH", "ssh://[user@]host[:port][/socket]"),
            ("ssh://SYNTHETIC_USER@fixture.invalid/SYNTHETIC_PATH'SYNTHETIC_QUERY", "characters ssh can't forward"),
        ] {
            let err = Target::parse(address).unwrap_err();
            let text = format!("{err:?}");
            assert!(text.contains(problem), "{address}: {text}");
            assert!(!text.contains("SYNTHETIC") && !text.contains("99999"), "{address}: {text}");
        }
    }

    #[test]
    fn connection_errors_name_the_server_without_ssh_user_names_or_unrecognized_hosts() {
        for (address, label) in [
            ("unix:///var/tmp/fixture/rex.sock", "/var/tmp/fixture/rex.sock"),
            ("Fixture.Invalid:8443/", "https://fixture.invalid:8443"),
            ("http://[fd7a::1]", "http://[fd7a::1]"),
            ("ssh://SYNTHETIC_USER@fixture.invalid:2222/SYNTHETIC_PATH", "ssh://fixture.invalid"),
            ("ssh://SYNTHETIC_USER@fixture.invalid,SYNTHETIC_HOST", "the server"),
        ] {
            assert_eq!(Target::parse(address).unwrap().label(), label, "{address}");
        }
    }

    #[test]
    fn check_address_accepts_what_parse_does() {
        for ok in [
            "rex.tail1234.ts.net",
            "https://studio:8443",
            "https://127.0.0.1:443",
            "https://[::1]:443",
            "https://[fe80::1%25iface]:8443",
            "https://[fe80::1%iface]:8443",
            "/run/user/1000/rex/server.sock",
            "unix:///lab/user@fixture?one#two%three.sock",
            "ssh://operator@fixture.invalid:2222/run/rex.sock",
            "ssh://lab:operator@fixture.invalid:2222/run/rex.sock",
        ] {
            assert!(check_address(ok).is_ok(), "{ok}");
        }
        for bad in ["", "ftp://x", "https://a/b", "https://:443", "http://:80", "wss://[]:443"] {
            assert!(check_address(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn unencrypted_remote_port_warns_only_for_nonexempt_plain_addresses() {
        for (address, port) in [
            ("http://192.168.0.20:7297", 7297),
            (" http://192.168.0.20:7297/ ", 7297),
            ("ws://rex.example.com:8080", 8080),
            ("http://rex.example.com:8080", 8080),
            ("http://lab-alpha.example.invalid", 80),
            // Just outside the Tailscale IPv4 range.
            ("http://100.63.0.1", 80),
        ] {
            assert_eq!(unencrypted_remote_port(address), Some(port), "{address}");
        }
        for address in [
            "https://rex.example.com:7297",
            "wss://rex.example.com:7297",
            "http://127.0.0.1:7297",
            "http://[::1]:7297",
            "http://localhost:7297",
            "http://LOCALHOST.:7297",
            "http://[::ffff:127.0.0.1]:7297",
            "http://100.101.102.103:7297",
            "http://[fd7a:115c:a1e0::1]:7297",
            "http://studio.tail1234.ts.net:7297",
            "http://STUDIO.Tail1234.TS.net.:7297",
            "unix:///var/tmp/lab/rex.sock",
            "/var/tmp/lab/rex.sock",
            "ssh://lab-alpha.example.invalid",
            "lab-alpha.example.invalid",
            "lab-alpha.example.invalid:7297",
            "http://SYNTHETIC_USER@rex.example.com:7297",
            "",
        ] {
            assert_eq!(unencrypted_remote_port(address), None, "{address}");
        }
    }

    #[test]
    fn unencrypted_remote_port_exempts_legacy_and_scoped_loopback_and_tailscale_literals() {
        for address in [
            "http://127.1",
            "ws://100.64.1",
            "http://[::1%0]",
            "http://[::ffff:127.0.0.1%0]",
            "http://[fd7a:115c:a1e0::1%0]",
            "http://0177.0.0.1",
            "http://0x7f000001",
            "http://2130706433",
            "http://0x64400001",
        ] {
            assert_eq!(transport(address), Some(Transport::Http), "{address}");
            assert_eq!(unencrypted_remote_port(address), None, "{address}");
        }
    }

    #[test]
    fn unencrypted_remote_port_keeps_warnings_for_nonexempt_numeric_forms() {
        for address in [
            "http://100.128.1",
            "http://0xc0000201",
            "http://[2001:db8::1%0]",
            "http://[::ffff:192.0.2.1%0]",
            "http://[fd7a:115c:a1e0:b1a::1%0]",
            "http://[::1%4294967296]",
            "http://127.1.",
            "http://127.1.example.invalid",
        ] {
            assert_eq!(unencrypted_remote_port(address), Some(80), "{address}");
        }
    }

    #[test]
    fn host_part_parses_remote_addresses_without_resolving_them() {
        for (address, host) in [
            ("studio.example.test", "studio.example.test"),
            (" https://Studio.Example.Test.:8443/ ", "Studio.Example.Test."),
            ("http://127.0.0.1:8080", "127.0.0.1"),
            ("wss://[fd7a::1]:443", "fd7a::1"),
            ("ssh://operator@studio.example.test:2222/run/rex.sock", "studio.example.test"),
            ("ssh://operator@[fd7a::1]/run/rex.sock", "fd7a::1"),
            ("ssh://operator@[fd7a::1]:2222/run/rex.sock", "fd7a::1"),
        ] {
            assert_eq!(host_part(address).as_deref(), Some(host));
        }
        for address in
            ["unix:///run/rex.sock", "./rex.sock", "ftp://studio", "studio:bad", "https://studio/path", ":80"]
        {
            assert_eq!(host_part(address), None);
        }
    }

    #[test]
    fn canonical_address_normalizes_sockets_and_urls() {
        assert_eq!(canonical_address("unix:///var/tmp/a.sock"), "/var/tmp/a.sock");
        assert_eq!(canonical_address("  /var/tmp/a.sock  "), "/var/tmp/a.sock");
        assert!(same_server("unix:///var/tmp/a.sock", "/var/tmp/a.sock"));
        assert!(same_server(" https://studio:8443/ ", "https://studio:8443"));
        assert!(!same_server("/var/tmp/a.sock", "/var/tmp/b.sock"));
    }

    #[test]
    fn permission_endpoints_keep_transports_distinct() {
        let cases = [
            (" /lab/rex.sock ", "unix:///lab/rex.sock"),
            ("unix:///lab/rex.sock", "unix:///lab/rex.sock"),
            ("build", "https://build"),
            ("wss://BUILD:443/", "https://build"),
            ("ws://BUILD:80/", "http://build"),
            ("https://[::1]:7297", "https://[::1]:7297"),
            ("ssh://User@BUILD:2222/lab/rex.sock", "ssh://User@BUILD:2222/lab/rex.sock"),
            ("ssh://User@[FD7A::1]:2222/lab/rex.sock", "ssh://User@[FD7A::1]:2222/lab/rex.sock"),
            ("ssh://User@[FD7A::1]/lab/rex.sock", "ssh://User@[FD7A::1]/lab/rex.sock"),
            ("ssh://User@FD7A::1/lab/rex.sock", "ssh://User@FD7A::1/lab/rex.sock"),
            ("ssh://build", "ssh://build"),
            ("ssh://build:22", "ssh://build:22"),
        ];
        for (raw, expected) in cases {
            assert_eq!(permission_endpoint(raw).as_deref(), Some(expected), "{raw}");
        }
        for raw in ["unix://build", "unix://https://build", "./rex.sock", "../rex.sock", "unix://", "ftp://build"] {
            assert_eq!(permission_endpoint(raw), None, "{raw}");
        }
        assert_ne!(permission_endpoint("/lab/rex.sock"), permission_endpoint("/lab/other.sock"));
        assert_ne!(permission_endpoint("ssh://build/lab/rex.sock"), permission_endpoint("/lab/rex.sock"));
        assert_ne!(permission_endpoint("ssh://build"), permission_endpoint("ssh://BUILD"));
    }

    #[test]
    fn canonical_address_compares_parsed_targets() {
        assert!(same_server("studio.ts.net", "https://studio.ts.net"));
        assert!(same_server("https://Studio.TS.net:443/", "wss://studio.ts.net"));
        assert!(same_server("http://studio:80", "ws://STUDIO"));
        assert!(!same_server("http://studio", "https://studio"));
        assert!(!same_server("https://studio:8443", "https://studio"));
        assert!(same_server("ssh://Studio", "ssh://studio/"));
        assert!(!same_server("ssh://studio:2222", "ssh://studio"));
        assert!(!same_server("ssh://Alice@studio", "ssh://alice@studio"));
        assert_eq!(canonical_address("ssh://User@[FD7A::1]:2222/Lab.sock"), "ssh://User@[fd7a::1]:2222/Lab.sock");
        assert_eq!(canonical_address("ssh://[FD7A::1]/"), "ssh://[fd7a::1]");
        assert!(!same_server("ssh://[::1]:22", "ssh://[::1]"));
        assert_eq!(canonical_address("[::1]:7297"), "https://[::1]:7297");
        assert_eq!(canonical_address("ftp://x/"), "ftp://x");
    }
}
