//! Forward Port: a port on the server's machine, reached from a port on
//! this one, as `ssh -L` does.
//!
//! The server's `com.superlogical.tunnel.dial` block connects to a host and
//! port on its side. This side listens; each connection it accepts opens a
//! `rex.data.bytes.v1` stream on the block's `conn:<uuid>` reference, and
//! the stream carries the connection's bytes both ways. An empty message
//! ends one direction, as a TCP half-close does; the server closes the
//! stream with 1000 once both have ended.

use std::{
    io,
    net::{IpAddr, SocketAddr},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, Result, anyhow, ensure};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::{oneshot, watch},
    task::{JoinHandle, JoinSet},
};
use tokio_tungstenite::tungstenite::Message;

use crate::{
    control::Control,
    data::{BYTES_SUBPROTOCOL, DataConn, ssh_data_endpoint},
    open_request::Deadline,
    upload::new_uuid,
};

pub const DIAL: &str = "com.superlogical.tunnel.dial";
/// The largest binary message a data stream takes.
const CHUNK: usize = 64 * 1024;
/// How long to wait after `accept` found the process out of descriptors.
const OUT_OF_DESCRIPTORS_PAUSE: Duration = Duration::from_millis(100);
/// The lowest port a sign-in forward listens on. A server's request must not
/// take a port that only a privileged service would otherwise hold.
pub const MIN_SIGN_IN_PORT: u16 = 1024;

/// How long a sign-in forward keeps accepting after its callback. A callback
/// handler can answer with `Connection: close` and then send the browser to a
/// page on the same port, which must still be reachable.
pub const SIGN_IN_GRACE: Duration = Duration::from_secs(5);

/// A sign-in forward's port is taken on this machine. Its message names only
/// the port, so it can go back to the server.
#[derive(Debug)]
pub struct PortInUse(pub u16);

impl std::fmt::Display for PortInUse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Port {} is in use on this computer.", self.0)
    }
}

impl std::error::Error for PortInUse {}

/// Whether an `accept` error means the listener itself is gone, so there is
/// nothing left to accept. Every other error costs at most the connection
/// being accepted.
fn listener_closed(error: &io::Error) -> bool {
    matches!(error.raw_os_error(), Some(libc::EBADF | libc::EINVAL | libc::ENOTSOCK | libc::EFAULT))
}

/// Whether `accept` failed because the process is out of descriptors, where
/// retrying at once would spin until one is freed.
fn out_of_descriptors(error: &io::Error) -> bool {
    matches!(error.raw_os_error(), Some(libc::EMFILE | libc::ENFILE))
}

/// A null or absent `availability` means available; otherwise `state` must be `available`.
fn creator_available(creator: &Value) -> bool {
    match creator.get("availability") {
        None => true,
        Some(availability) if availability.is_null() => true,
        Some(availability) => availability["state"].as_str() == Some("available"),
    }
}

/// Whether a `block_creator.list` result offers `flavor` from an available creator.
pub fn lists_flavor(list: &Value, flavor: &str) -> bool {
    list["creators"].as_array().into_iter().flatten().any(|creator| {
        creator_available(creator) && creator["flavors"].as_array().into_iter().flatten().any(|f| f["flavor"] == flavor)
    })
}

/// Whether a creator that offers `flavor` is listed as unavailable.
pub fn lists_flavor_unavailable(list: &Value, flavor: &str) -> bool {
    list["creators"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|creator| !creator_available(creator))
        .any(|creator| creator["flavors"].as_array().into_iter().flatten().any(|f| f["flavor"] == flavor))
}

fn no_forwarding(creators: &Value) -> anyhow::Error {
    if lists_flavor_unavailable(creators, DIAL) {
        anyhow!("Port forwarding isn't available on this Rex server right now.")
    } else {
        anyhow!("this Rex server can't forward ports")
    }
}

/// A port being forwarded, until [`Forward::stop`].
pub struct Forward {
    /// Where this machine listens.
    pub local: SocketAddr,
    /// What the server's machine connects to, as `host:port`.
    pub target: String,
    pub block: String,
    session: String,
    accept: JoinHandle<()>,
    activate: Option<oneshot::Sender<()>>,
    finished: Option<oneshot::Receiver<()>>,
    closed: watch::Receiver<()>,
    sign_in: Arc<SignInState>,
}

/// When a sign-in forward closes. Each connection records its end here as it
/// finishes, so the outcome doesn't depend on when the accept loop gets to it.
#[derive(Default)]
struct SignInState {
    closing: Mutex<Closing>,
    /// Wakes the accept loop once closing has started.
    started: tokio::sync::Notify,
}

impl SignInState {
    fn closing(&self) -> std::sync::MutexGuard<'_, Closing> {
        self.closing.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Whether a sign-in forward has begun to close, and how many approved
/// requests are counting on it to stay open.
#[derive(Default)]
struct Closing {
    started: bool,
    holds: usize,
    /// A connection that carried data ended while held. It closes the forward
    /// unless the request that held it hands its link to the desktop.
    deferred: bool,
}

impl Closing {
    /// Records the end of a connection that carried data, and says whether
    /// closing starts now.
    fn connection_ended(&mut self) -> bool {
        if self.started {
            return false;
        }
        if self.holds > 0 {
            self.deferred = true;
            return false;
        }
        self.started = true;
        true
    }

    /// Ends one hold, and says whether closing starts now. A committed hold
    /// discards what ended meanwhile: the request's own callback is still to
    /// come.
    fn release(&mut self, committed: bool) -> bool {
        self.holds -= 1;
        if committed {
            self.deferred = false;
        }
        if self.holds > 0 || !self.deferred || self.started {
            return false;
        }
        self.deferred = false;
        self.started = true;
        true
    }
}

/// Keeps a sign-in forward from starting to close while it lives. See
/// [`Forward::hold_open`]. Dropped without [`SignInHold::commit`], it leaves
/// the forward as if it had never been held.
pub struct SignInHold(Option<Arc<SignInState>>);

impl SignInHold {
    /// The request that took the hold handed its link to the desktop, so the
    /// forward now waits for that request's callback.
    pub fn commit(mut self) {
        if let Some(state) = self.0.take() {
            state.closing().release(true);
        }
    }
}

impl Drop for SignInHold {
    fn drop(&mut self) {
        if let Some(state) = self.0.take()
            && state.closing().release(false)
        {
            state.started.notify_one();
        }
    }
}

/// Starts forwarding `local_port` here (0 or a taken port picks a free one)
/// to `host:port` on the machine of `session`'s server.
pub async fn start(
    ctl: Control,
    connection: u64,
    server: String,
    session: String,
    host: &str,
    port: u16,
    local_port: u16,
) -> Result<Forward> {
    let listener = prepare_listener(&ctl, connection, local_port).await?;
    start_forward(&ctl, connection, &server, &session, (host, port), listener, Lifetime::Manual).await
}

/// A loopback listener reserved without creating a server block.
pub struct PreparedForward(TcpListener);

pub async fn prepare_forward(ctl: &Control, connection: u64, local_port: u16) -> Result<PreparedForward> {
    Ok(PreparedForward(prepare_listener(ctl, connection, local_port).await?))
}

/// Creates a forward on one connection. Call [`Forward::activate`] after accepting it.
pub async fn start_pinned(
    ctl: &Control,
    connection: u64,
    server: &str,
    session: &str,
    target: (&str, u16),
    prepared: PreparedForward,
) -> Result<Forward> {
    let endpoint = ssh_data_endpoint(ctl, connection, server)?;
    start_forward(ctl, connection, endpoint.as_deref().unwrap_or(server), session, target, prepared.0, Lifetime::Pinned)
        .await
}

pub type PreparedOpen = PreparedForward;

pub async fn prepare_open(ctl: &Control, connection: u64) -> Result<PreparedOpen> {
    prepare_forward(ctl, connection, 0).await
}

/// Queues an automatic link forward on the originating connection, before its deadline.
pub fn start_on_connection(
    ctl: &Control,
    connection: u64,
    server: &str,
    session: &str,
    target: (&str, u16),
    prepared: PreparedOpen,
    deadline: Deadline,
) -> impl Future<Output = Result<Forward>> + Send + use<> {
    start_forward(ctl, connection, server, session, target, prepared.0, Lifetime::Open(deadline))
}

/// Listens on exactly `address:port` here, for a sign-in link whose redirect
/// names that port. Unlike [`prepare_open`], a taken port is an error, since
/// the browser will return to that port and no other. A browser may try
/// `also` first, as it does `::1` for `localhost`, so a port taken there is
/// refused too.
pub async fn prepare_sign_in(
    ctl: &Control,
    connection: u64,
    address: IpAddr,
    port: u16,
    also: Option<IpAddr>,
) -> Result<PreparedOpen> {
    ensure!(
        address.is_loopback() && also.is_none_or(|also| also.is_loopback()),
        "A sign-in forward listens only on this computer's loopback address."
    );
    ensure!(port >= MIN_SIGN_IN_PORT, "Port {port} is below {MIN_SIGN_IN_PORT} and can't be forwarded.");
    let creators = ctl.call_on_connection(connection, "block_creator.list", json!({})).await?;
    if !lists_flavor(&creators, DIAL) {
        return Err(no_forwarding(&creators));
    }
    let listener = match TcpListener::bind((address, port)).await {
        Ok(listener) => listener,
        Err(e) if e.kind() == io::ErrorKind::AddrInUse => return Err(PortInUse(port).into()),
        Err(e) => return Err(anyhow::Error::from(e).context("listening on this machine")),
    };
    if let Some(also) = also {
        ensure_free(also, port)?;
    }
    Ok(PreparedForward(listener))
}

/// Refuses a loopback `port` that something on this machine holds at
/// `address`. Only a taken port matters; a machine without that address
/// family is fine.
pub fn ensure_free(address: IpAddr, port: u16) -> Result<()> {
    ensure!(address.is_loopback(), "a sign-in forward listens only on loopback addresses");
    match std::net::TcpListener::bind((address, port)) {
        Err(e) if e.kind() == io::ErrorKind::AddrInUse => Err(PortInUse(port).into()),
        _ => Ok(()),
    }
}

/// Queues a sign-in forward on the originating connection, before its
/// deadline. Once a connection that carried a request has ended, it accepts
/// for `grace` more ([`SIGN_IN_GRACE`] outside tests), stops listening and
/// lets its connections finish; [`Forward::take_finished`] then reports that.
pub fn start_sign_in(
    ctl: &Control,
    connection: u64,
    server: &str,
    session: &str,
    target: (&str, u16),
    prepared: PreparedOpen,
    (deadline, grace): (Deadline, Duration),
) -> impl Future<Output = Result<Forward>> + Send + use<> {
    start_forward(ctl, connection, server, session, target, prepared.0, Lifetime::SignIn(deadline, grace))
}

#[derive(Clone, Copy)]
enum Lifetime {
    Manual,
    Pinned,
    Open(Deadline),
    SignIn(Deadline, Duration),
}

impl Lifetime {
    fn deadline(self) -> Option<Deadline> {
        match self {
            Self::Open(deadline) | Self::SignIn(deadline, _) => Some(deadline),
            Self::Manual | Self::Pinned => None,
        }
    }
}

async fn prepare_listener(ctl: &Control, connection: u64, local_port: u16) -> Result<TcpListener> {
    let creators = ctl.call_on_connection(connection, "block_creator.list", json!({})).await?;
    if !lists_flavor(&creators, DIAL) {
        return Err(no_forwarding(&creators));
    }
    match TcpListener::bind(("127.0.0.1", local_port)).await {
        Ok(l) => Ok(l),
        Err(_) => TcpListener::bind(("127.0.0.1", 0)).await.context("listening on this machine"),
    }
}

fn start_forward(
    ctl: &Control,
    connection: u64,
    server: &str,
    session: &str,
    (host, port): (&str, u16),
    listener: TcpListener,
    lifetime: Lifetime,
) -> impl Future<Output = Result<Forward>> + Send + use<> {
    let queued = (|| -> Result<_> {
        let local = listener.local_addr()?;
        let input = crate::session::create::NewBlock {
            session_id: session.to_owned(),
            flavor: DIAL.into(),
            options: Some(json!({"host": host, "port": port, "client_address": local.to_string()})),
            label: None,
        };
        // Discovery and binding can take time; check again before creating the block.
        if let Some(deadline) = lifetime.deadline() {
            deadline.check()?;
        }
        Ok((local, ctl.prepare_creation(connection)?.with(input).open_detached()))
    })();
    let (c, server, session) = (ctl.clone(), server.to_owned(), session.to_owned());
    let target = if host.contains(':') { format!("[{host}]:{port}") } else { format!("{host}:{port}") };
    async move {
        let (local, reply) = queued?;
        let block = reply.await.context("starting the tunnel on the server")?.block_id;
        let (s, b) = (session.clone(), block.clone());
        let pin_streams = !matches!(lifetime, Lifetime::Manual);
        let (activate, ready) = if matches!(lifetime, Lifetime::Pinned) {
            let (tx, rx) = oneshot::channel();
            (Some(tx), Some(rx))
        } else {
            (None, None)
        };
        // The browser's callback is the last request a sign-in forward needs.
        // A connection that ends without sending anything, such as a
        // browser's preconnect, doesn't count.
        let (finish, finished, grace) = match lifetime {
            Lifetime::SignIn(_, grace) => {
                let (tx, rx) = oneshot::channel();
                (Some(tx), Some(rx), grace)
            }
            _ => (None, None, Duration::ZERO),
        };
        let (closed_tx, closed) = watch::channel(());
        // The listener drops before the sender, so a closed signal means the
        // port is free.
        let listening = Listening { listener, _closed: closed_tx };
        let sign_in = Arc::new(SignInState::default());
        let state = finish.is_some().then(|| sign_in.clone());
        let accept = tokio::spawn(async move {
            if let Some(ready) = ready
                && ready.await.is_err()
            {
                return;
            }
            let mut streams = JoinSet::new();
            let mut closing_at = None;
            loop {
                tokio::select! {
                    _ = streams.join_next(), if !streams.is_empty() => {},
                    // A wakeup only prompts a look at the state, which alone
                    // says whether closing has started.
                    () = async { state.as_ref().expect("checked by the guard").started.notified().await },
                        if state.is_some() && closing_at.is_none() =>
                    {
                        if state.as_ref().is_some_and(|state| state.closing().started) {
                            closing_at = Some(tokio::time::Instant::now() + grace);
                        }
                    },
                    _ = tokio::time::sleep_until(closing_at.unwrap_or_else(tokio::time::Instant::now)),
                        if closing_at.is_some() => break,
                    accepted = listening.listener.accept() => match accepted {
                        Ok((stream, _)) => {
                            let (c, srv, s, b) = (c.clone(), server.clone(), s.clone(), b.clone());
                            let epoch = if pin_streams { connection } else { c.connection() };
                            let state = state.clone();
                            streams.spawn(async move {
                                let carried = AtomicBool::new(false);
                                let _ = relay(&c, epoch, &srv, &s, &b, stream, &carried).await;
                                if carried.into_inner()
                                    && let Some(state) = state
                                    && state.closing().connection_ended()
                                {
                                    state.started.notify_one();
                                }
                            });
                        }
                        // A connection that went away before it was accepted, an
                        // interrupted call or an exhausted descriptor table must
                        // not take the whole forward, and its live connections,
                        // down with it.
                        Err(e) if listener_closed(&e) => break,
                        Err(e) => {
                            if out_of_descriptors(&e) {
                                tokio::time::sleep(OUT_OF_DESCRIPTORS_PAUSE).await;
                            }
                        }
                    }
                }
            }
            drop(listening);
            if let Some(finish) = finish {
                while streams.join_next().await.is_some() {}
                let _ = finish.send(());
            }
        });
        Ok(Forward { local, target, block, session, accept, activate, finished, closed, sign_in })
    }
}

struct Listening {
    listener: TcpListener,
    _closed: watch::Sender<()>,
}

impl Drop for Forward {
    fn drop(&mut self) {
        self.accept.abort();
    }
}

impl Forward {
    pub fn session(&self) -> &str {
        &self.session
    }

    /// For a sign-in forward, resolves once it has stopped listening on its
    /// own. Dropped unresolved when the forward is stopped.
    pub fn take_finished(&mut self) -> Option<oneshot::Receiver<()>> {
        self.finished.take()
    }

    /// Whether a sign-in forward has served its callback and is about to
    /// stop listening, or already has.
    pub fn is_closing(&self) -> bool {
        self.sign_in.closing().started
    }

    /// Whether an approved request holds this sign-in forward open.
    pub fn is_held(&self) -> bool {
        self.sign_in.closing().holds > 0
    }

    /// Keeps a sign-in forward accepting until the hold ends: a connection
    /// that ends meanwhile doesn't start its grace period unless the hold is
    /// dropped without [`SignInHold::commit`]. `None` once the forward has
    /// begun to close, which no hold can undo.
    pub fn hold_open(&self) -> Option<SignInHold> {
        let mut closing = self.sign_in.closing();
        if closing.started {
            return None;
        }
        closing.holds += 1;
        Some(SignInHold(Some(self.sign_in.clone())))
    }

    /// Resolves once this forward no longer holds its local port.
    pub fn port_released(&self) -> impl Future<Output = ()> + Send + use<> {
        let mut closed = self.closed.clone();
        async move { while closed.changed().await.is_ok() {} }
    }

    pub fn activate(&mut self) {
        if let Some(activate) = self.activate.take() {
            let _ = activate.send(());
        }
    }

    pub fn stop_listening(&self) {
        self.accept.abort();
    }

    /// Stops listening and closes the tunnel, which ends its connections.
    pub async fn stop(self, ctl: &Control) {
        self.stop_on_connection(ctl, ctl.connection()).await;
    }

    /// Cancels a provisional forward without closing a block on a new connection.
    pub async fn stop_on_connection(self, ctl: &Control, connection: u64) {
        let _ = self.close_on_connection(ctl, connection).await;
    }

    /// Stops listening and reports whether the server closed the dial block.
    pub fn close_on_connection(
        self,
        ctl: &Control,
        connection: u64,
    ) -> impl Future<Output = Result<()>> + Send + use<> {
        self.accept.abort();
        let reply = ctl.request_on_connection(
            connection,
            "block.close",
            json!({"session_id": self.session, "block_id": self.block}),
        );
        async move { reply.await.map(|_| ()) }
    }
}

/// Carries one accepted connection over its own stream of the tunnel, and
/// sets `carried` once the connection has sent anything.
async fn relay(
    ctl: &Control,
    connection: u64,
    server: &str,
    session: &str,
    block: &str,
    tcp: TcpStream,
    carried: &AtomicBool,
) -> Result<()> {
    let r = ctl
        .call_on_connection(
            connection,
            "data.connect",
            json!({
                "session_id": session,
                "block_id": block,
                "data_ref_id": format!("conn:{}", new_uuid()?),
                "subprotocol": BYTES_SUBPROTOCOL,
            }),
        )
        .await?;
    let ticket = r["ticket"].as_str().ok_or_else(|| anyhow!("data.connect returned no ticket"))?;
    let conn = DataConn::open_at(ctl.data_endpoint(server), ticket, BYTES_SUBPROTOCOL).await?;
    let (mut ws_tx, mut ws_rx) = conn.ws.split();
    let (mut tcp_rx, mut tcp_tx) = tcp.into_split();
    let up = async {
        let mut buf = vec![0u8; CHUNK];
        loop {
            let n = tcp_rx.read(&mut buf).await?;
            if n > 0 {
                carried.store(true, Ordering::Relaxed);
            }
            ws_tx.send(Message::binary(buf[..n].to_vec())).await?;
            // An empty message is this side's end of input.
            if n == 0 {
                return anyhow::Ok(());
            }
        }
    };
    let down = async {
        while let Some(msg) = ws_rx.next().await {
            match msg? {
                Message::Binary(b) if b.is_empty() => tcp_tx.shutdown().await?,
                Message::Binary(b) => tcp_tx.write_all(&b).await?,
                Message::Close(_) => break,
                _ => {}
            }
        }
        anyhow::Ok(())
    };
    tokio::pin!(up, down);
    tokio::select! {
        result = &mut down => result,
        result = &mut up => {
            // Local EOF ends only one direction; the peer can still send data.
            result?;
            down.await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control::tests::{PeerWs, answer, install_test_ssh_attachment, next_request, serve_one, until_closed};
    use crate::test_socket::SocketDir;
    use tokio::net::UnixListener;
    use tokio::time::{Instant, timeout, timeout_at};
    use tokio_tungstenite::{
        accept_hdr_async,
        tungstenite::handshake::server::{ErrorResponse, Request, Response},
    };

    const SESSION: &str = "session:fixture";
    const BLOCK: &str = "block:fixture";
    const TEST_LIMIT: Duration = Duration::from_secs(5);

    async fn control(streams: usize, forward: bool) -> (Control, JoinHandle<()>) {
        let (endpoint, peer) = serve_one(move |mut ws| async move {
            if forward {
                let list = next_request(&mut ws).await;
                assert_eq!(list["method"], "block_creator.list");
                answer(&mut ws, &list, json!({"creators": [{"flavors": [{"flavor": DIAL}]}]})).await;
                let new = next_request(&mut ws).await;
                assert_eq!(new["method"], "session.new_block");
                answer(&mut ws, &new, json!({"block_id": BLOCK})).await;
            }
            for _ in 0..streams {
                let connect = next_request(&mut ws).await;
                assert_eq!(connect["method"], "data.connect");
                assert_eq!(connect["payload"]["subprotocol"], BYTES_SUBPROTOCOL);
                answer(&mut ws, &connect, json!({"ticket": "AAAAAAAAAAAAAAAAAAAAAA"})).await;
            }
            until_closed(ws).await;
        })
        .await;
        let (ctl, _) = Control::connect(&endpoint).await.unwrap();
        (ctl, peer)
    }

    #[allow(clippy::result_large_err)]
    fn select_bytes(req: &Request, mut response: Response) -> std::result::Result<Response, ErrorResponse> {
        assert_eq!(req.uri().path(), "/api/data");
        assert_eq!(req.headers()["Sec-WebSocket-Protocol"], BYTES_SUBPROTOCOL);
        response.headers_mut().insert("Sec-WebSocket-Protocol", BYTES_SUBPROTOCOL.parse().unwrap());
        Ok(response)
    }

    async fn data_peer(listener: &TcpListener) -> PeerWs {
        let (stream, _) = listener.accept().await.unwrap();
        data_socket(stream).await
    }

    async fn data_socket<S>(stream: S) -> tokio_tungstenite::WebSocketStream<S>
    where
        S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
    {
        let mut ws = accept_hdr_async(stream, select_bytes).await.unwrap();
        let mut hello = vec![0; 17];
        hello[0] = 0x01;
        assert_eq!(ws.next().await.unwrap().unwrap(), Message::binary(hello));
        let mut welcome = vec![0; 32];
        welcome[0] = 0x81;
        ws.send(Message::binary(welcome)).await.unwrap();
        ws
    }

    #[tokio::test]
    async fn pinned_forward_opens_data_on_the_requesting_ssh_socket() {
        timeout(TEST_LIMIT, async {
            let dir = SocketDir::new("attached.sock");
            let socket = dir.path().join("attached.sock");
            let data = UnixListener::bind(&socket).unwrap();
            let (mut ctl, peer) = control(1, true).await;
            install_test_ssh_attachment(&mut ctl, socket);
            let connection = ctl.connection();
            let prepared = prepare_open(&ctl, connection).await.unwrap();
            // The address cannot open another SSH connection. Only the socket
            // captured from the control handshake can receive the ticket.
            let mut forward =
                start_pinned(&ctl, connection, "ssh://", SESSION, ("127.0.0.1", 80), prepared).await.unwrap();
            forward.activate();
            let mut tcp = TcpStream::connect(forward.local).await.unwrap();
            let (stream, _) = data.accept().await.unwrap();
            let mut ws = data_socket(stream).await;
            send_up(&mut tcp, &mut ws, b'Q').await;
            send_down(&mut ws, &mut tcp, b'A').await;
            drop(forward);
            ctl.close();
            peer.await.unwrap();
        })
        .await
        .unwrap();
    }

    async fn relay_pair() -> (Control, JoinHandle<()>, JoinHandle<Result<()>>, TcpStream, PeerWs) {
        let (ctl, control_peer) = control(1, false).await;
        let data = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", data.local_addr().unwrap());
        let tcp = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = TcpStream::connect(tcp.local_addr().unwrap()).await.unwrap();
        let (accepted, _) = tcp.accept().await.unwrap();
        let c = ctl.clone();
        let task = tokio::spawn(async move {
            relay(&c, c.connection(), &endpoint, SESSION, BLOCK, accepted, &AtomicBool::new(false)).await
        });
        let ws = data_peer(&data).await;
        (ctl, control_peer, task, client, ws)
    }

    async fn send_down<S>(ws: &mut tokio_tungstenite::WebSocketStream<S>, tcp: &mut TcpStream, byte: u8)
    where
        S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
    {
        ws.send(Message::binary(vec![byte])).await.unwrap();
        assert_eq!(tcp.read_u8().await.unwrap(), byte);
    }

    async fn send_up<S>(tcp: &mut TcpStream, ws: &mut tokio_tungstenite::WebSocketStream<S>, byte: u8)
    where
        S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
    {
        tcp.write_u8(byte).await.unwrap();
        assert_eq!(ws.next().await.unwrap().unwrap(), Message::binary(vec![byte]));
    }

    fn assert_terminal_read(result: io::Result<usize>) {
        match result {
            Ok(0) => (),
            Err(e) if matches!(e.kind(), io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted) => (),
            other => panic!("expected EOF or a terminal socket error, got {other:?}"),
        }
    }

    async fn established_data_end(explicit_close: bool) {
        timeout(TEST_LIMIT, async {
            let (ctl, control_peer, task, mut client, mut ws) = relay_pair().await;
            send_down(&mut ws, &mut client, b'r').await;
            let deadline = Instant::now() + Duration::from_secs(1);
            if explicit_close {
                ws.send(Message::Close(None)).await.unwrap();
            } else {
                drop(ws);
            }
            let mut byte = [0];
            let (read, end) = tokio::join!(timeout_at(deadline, client.read(&mut byte)), timeout_at(deadline, task));
            let read = read.unwrap_or_else(|_| {
                panic!("TCP client still waiting after data socket ended; relay completed: {}", end.is_ok());
            });
            assert_terminal_read(read);
            let result = end.expect("relay stayed alive after data socket ended").unwrap();
            if explicit_close {
                result.unwrap();
            }
            ctl.close();
            control_peer.await.unwrap();
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn data_socket_drop_ends_an_established_tcp_connection() {
        established_data_end(false).await;
    }

    #[tokio::test]
    async fn websocket_close_ends_an_established_tcp_connection() {
        established_data_end(true).await;
    }

    #[tokio::test]
    async fn remote_half_close_keeps_forwarding_upstream() {
        timeout(TEST_LIMIT, async {
            let (ctl, control_peer, task, mut client, mut ws) = relay_pair().await;
            send_down(&mut ws, &mut client, b'r').await;
            ws.send(Message::binary(Vec::new())).await.unwrap();
            assert_eq!(client.read(&mut [0]).await.unwrap(), 0);
            send_up(&mut client, &mut ws, b'u').await;
            client.shutdown().await.unwrap();
            assert_eq!(ws.next().await.unwrap().unwrap(), Message::binary(Vec::new()));
            ws.send(Message::Close(None)).await.unwrap();
            task.await.unwrap().unwrap();
            ctl.close();
            control_peer.await.unwrap();
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn local_half_close_sends_one_empty_message_and_keeps_forwarding_downstream() {
        timeout(TEST_LIMIT, async {
            let (ctl, control_peer, task, mut client, mut ws) = relay_pair().await;
            client.shutdown().await.unwrap();
            assert_eq!(ws.next().await.unwrap().unwrap(), Message::binary(Vec::new()));
            send_down(&mut ws, &mut client, b'r').await;
            // A round trip before close lets us check for extra empty messages without sleeping.
            let ping = vec![b'p'];
            ws.send(Message::Ping(ping.clone().into())).await.unwrap();
            assert_eq!(ws.next().await.unwrap().unwrap(), Message::Pong(ping.into()));
            ws.send(Message::Close(None)).await.unwrap();
            task.await.unwrap().unwrap();
            assert_eq!(client.read(&mut [0]).await.unwrap(), 0);
            ctl.close();
            control_peer.await.unwrap();
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn failed_stream_keeps_sibling_and_future_connections_open() {
        timeout(TEST_LIMIT, async {
            let (ctl, control_peer) = control(3, true).await;
            let data = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let endpoint = format!("http://{}", data.local_addr().unwrap());
            let forward =
                start(ctl.clone(), ctl.connection(), endpoint, SESSION.into(), "localhost", 80, 0).await.unwrap();
            let mut first = TcpStream::connect(forward.local).await.unwrap();
            let mut first_ws = data_peer(&data).await;
            send_down(&mut first_ws, &mut first, b'a').await;
            let mut sibling = TcpStream::connect(forward.local).await.unwrap();
            let mut sibling_ws = data_peer(&data).await;
            send_down(&mut sibling_ws, &mut sibling, b'b').await;

            drop(first_ws);
            assert_terminal_read(
                timeout(Duration::from_secs(1), first.read(&mut [0])).await.expect("failed stream did not end"),
            );
            send_up(&mut sibling, &mut sibling_ws, b'c').await;
            send_down(&mut sibling_ws, &mut sibling, b'd').await;
            let mut later = TcpStream::connect(forward.local).await.unwrap();
            let mut later_ws = data_peer(&data).await;
            send_up(&mut later, &mut later_ws, b'e').await;
            send_down(&mut later_ws, &mut later, b'f').await;
            drop(forward);
            ctl.close();
            control_peer.await.unwrap();
        })
        .await
        .unwrap();
    }

    #[test]
    fn an_accept_error_keeps_the_forward_unless_the_listener_is_gone() {
        let error = io::Error::from_raw_os_error;
        for errno in [libc::EMFILE, libc::ENFILE, libc::ECONNABORTED, libc::EINTR, libc::EPROTO] {
            assert!(!listener_closed(&error(errno)), "{errno} ends the forward");
        }
        for errno in [libc::EBADF, libc::EINVAL, libc::ENOTSOCK] {
            assert!(listener_closed(&error(errno)), "{errno} keeps accepting");
        }
        assert!(out_of_descriptors(&error(libc::EMFILE)));
        assert!(out_of_descriptors(&error(libc::ENFILE)));
        assert!(!out_of_descriptors(&error(libc::ECONNABORTED)));
    }

    #[tokio::test]
    async fn manual_forward_worker_does_not_discover_or_create_on_a_new_connection() {
        use crate::control::{Event, tests::accept_revision};
        timeout(TEST_LIMIT, async {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let endpoint = format!("http://{}", listener.local_addr().unwrap());
            let (drop_peer, dropped) = tokio::sync::oneshot::channel();
            let peer = tokio::spawn(async move {
                let first = accept_revision(&listener, 25, 25).await;
                dropped.await.unwrap();
                drop(first);
                let mut second = accept_revision(&listener, 25, 25).await;
                let read = next_request(&mut second).await;
                assert_eq!(read["method"], "session.list", "the stale action must not start discovery");
                answer(&mut second, &read, json!({})).await;
                until_closed(second).await;
            });
            let (ctl, mut events) = Control::connect(&endpoint).await.unwrap();
            let worker = start(ctl.clone(), ctl.connection(), endpoint, SESSION.into(), "localhost", 80, 0);
            drop_peer.send(()).unwrap();
            assert!(matches!(events.recv().await, Some(Event::Lost(_))));
            assert!(matches!(events.recv().await, Some(Event::Back { connection: 2, .. })));
            assert!(worker.await.is_err());
            ctl.call("session.list", json!({})).await.unwrap();
            ctl.close();
            peer.await.unwrap();
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn an_expired_open_does_not_create_a_dial_block_after_discovery() {
        let (endpoint, peer) = serve_one(|mut ws| async move {
            let list = next_request(&mut ws).await;
            assert_eq!(list["method"], "block_creator.list");
            answer(&mut ws, &list, json!({"creators": [{"flavors": [{"flavor": DIAL}]}]})).await;
            // A later request shares the same send queue, so no sleep is needed
            // to prove the mutation wasn't enqueued.
            let barrier = next_request(&mut ws).await;
            assert_eq!(barrier["method"], "fixture.barrier");
            answer(&mut ws, &barrier, json!({})).await;
            until_closed(ws).await;
        })
        .await;
        let (ctl, _events) = Control::connect(&endpoint).await.unwrap();
        let deadline = Deadline::from_payload(&json!({"timeout_ms": 0}), std::time::Instant::now());
        let prepared = prepare_open(&ctl, ctl.connection()).await.unwrap();
        let result = start_on_connection(
            &ctl,
            ctl.connection(),
            &endpoint,
            "session:fixture",
            ("localhost", 80),
            prepared,
            deadline,
        )
        .await;
        assert_eq!(result.err().unwrap().to_string(), "the open request expired");
        ctl.call("fixture.barrier", json!({})).await.unwrap();
        ctl.close();
        peer.await.unwrap();
    }

    #[tokio::test]
    async fn a_listen_only_creator_cannot_start_a_tcp_forward() {
        let (endpoint, peer) = serve_one(|mut ws| async move {
            for _ in 0..2 {
                let list = next_request(&mut ws).await;
                assert_eq!(list["method"], "block_creator.list");
                answer(
                    &mut ws,
                    &list,
                    json!({"creators": [{"flavors": [{"flavor": "com.superlogical.tunnel.listen"}]}]}),
                )
                .await;
            }
            let barrier = next_request(&mut ws).await;
            assert_eq!(barrier["method"], "fixture.barrier", "no tunnel create without the dial flavor");
            answer(&mut ws, &barrier, json!({})).await;
            until_closed(ws).await;
        })
        .await;
        let (ctl, _) = Control::connect(&endpoint).await.unwrap();
        assert!(start(ctl.clone(), ctl.connection(), endpoint, SESSION.into(), "localhost", 80, 0).await.is_err());
        assert!(prepare_open(&ctl, ctl.connection()).await.is_err());
        ctl.call("fixture.barrier", json!({})).await.unwrap();
        ctl.close();
        peer.await.unwrap();
    }

    async fn discovery_only(times: usize) -> (Control, JoinHandle<()>) {
        let (endpoint, peer) = serve_one(move |mut ws| async move {
            for _ in 0..times {
                let list = next_request(&mut ws).await;
                assert_eq!(list["method"], "block_creator.list");
                answer(&mut ws, &list, json!({"creators": [{"flavors": [{"flavor": DIAL}]}]})).await;
            }
            until_closed(ws).await;
        })
        .await;
        let (ctl, _) = Control::connect(&endpoint).await.unwrap();
        (ctl, peer)
    }

    const BASE: u32 = 10_000;

    /// The forward under test binds the port itself, so the fixture can't hold it
    /// open. A port from `bind(0)` can be handed straight to a parallel test before
    /// the forward binds it; ports below the kernel's ephemeral range never are.
    /// The port must also be free on `::1`, which sign-in forwards can claim too.
    fn free_port() -> u16 {
        use std::sync::atomic::{AtomicU32, Ordering};
        static NEXT: AtomicU32 = AtomicU32::new(0);
        const SPAN: u32 = 10_000;
        let start = std::process::id().wrapping_add(NEXT.fetch_add(1, Ordering::Relaxed) * 97);
        (0..SPAN)
            .map(|i| (BASE + start.wrapping_add(i) % SPAN) as u16)
            .find(|&port| {
                std::net::TcpListener::bind(("127.0.0.1", port)).is_ok()
                    && std::net::TcpListener::bind(("::1", port))
                        .map_or_else(|e| e.kind() != std::io::ErrorKind::AddrInUse, |_| true)
            })
            .expect("a free loopback port below the ephemeral range")
    }

    #[tokio::test]
    async fn a_sign_in_forward_listens_on_exactly_the_requested_port() {
        timeout(TEST_LIMIT, async {
            let (ctl, peer) = discovery_only(1).await;
            let port = free_port();
            let prepared = prepare_sign_in(
                &ctl,
                ctl.connection(),
                [127, 0, 0, 2].into(),
                port,
                Some(IpAddr::from([0u16, 0, 0, 0, 0, 0, 0, 1])),
            )
            .await
            .unwrap();
            assert_eq!(prepared.0.local_addr().unwrap(), SocketAddr::from(([127, 0, 0, 2], port)));
            drop(prepared);
            ctl.close();
            peer.await.unwrap();
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn a_busy_port_refuses_a_sign_in_forward_without_moving() {
        timeout(TEST_LIMIT, async {
            let (ctl, peer) = discovery_only(1).await;
            let busy = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = busy.local_addr().unwrap().port();
            let Err(error) = prepare_sign_in(&ctl, ctl.connection(), [127, 0, 0, 1].into(), port, None).await else {
                panic!("a busy port was taken")
            };
            assert_eq!(error.downcast_ref::<PortInUse>().map(|e| e.0), Some(port));
            assert_eq!(error.to_string(), format!("Port {port} is in use on this computer."));
            ctl.close();
            peer.await.unwrap();
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn a_port_taken_in_the_other_loopback_family_refuses_a_sign_in_forward() {
        timeout(TEST_LIMIT, async {
            let (ctl, peer) = discovery_only(1).await;
            let port = free_port();
            let Ok(_busy) = TcpListener::bind(("::1", port)).await else {
                eprintln!("skipped: this machine has no IPv6 loopback");
                ctl.close();
                return;
            };
            let also = Some(IpAddr::from([0u16, 0, 0, 0, 0, 0, 0, 1]));
            let Err(error) = prepare_sign_in(&ctl, ctl.connection(), [127, 0, 0, 1].into(), port, also).await else {
                panic!("a port taken on ::1 was used on 127.0.0.1")
            };
            assert_eq!(error.downcast_ref::<PortInUse>().map(|e| e.0), Some(port));
            assert!(TcpStream::connect(("127.0.0.1", port)).await.is_err(), "the refused listener was released");
            ctl.close();
            peer.await.unwrap();
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn a_sign_in_forward_takes_no_privileged_port_and_no_other_address() {
        let (endpoint, peer) = serve_one(|mut ws| async move {
            let barrier = next_request(&mut ws).await;
            assert_eq!(barrier["method"], "fixture.barrier", "a refused port needs no discovery");
            answer(&mut ws, &barrier, json!({})).await;
            until_closed(ws).await;
        })
        .await;
        let (ctl, _) = Control::connect(&endpoint).await.unwrap();
        let loopback = IpAddr::from([127, 0, 0, 1]);
        for (address, port) in [(loopback, 80), (loopback, 1023), (IpAddr::from([0, 0, 0, 0]), 48642)] {
            assert!(prepare_sign_in(&ctl, ctl.connection(), address, port, None).await.is_err(), "{address}:{port}");
        }
        ctl.call("fixture.barrier", json!({})).await.unwrap();
        ctl.close();
        peer.await.unwrap();
    }

    #[tokio::test]
    async fn a_sign_in_forward_closes_after_the_first_connection_that_carried_a_request() {
        timeout(TEST_LIMIT, async {
            let (ctl, control_peer) = control(4, true).await;
            let data = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let endpoint = format!("http://{}", data.local_addr().unwrap());
            let port = free_port();
            let prepared = prepare_sign_in(&ctl, ctl.connection(), [127, 0, 0, 1].into(), port, None).await.unwrap();
            let deadline = Deadline::after(TEST_LIMIT, std::time::Instant::now());
            let grace = Duration::from_millis(300);
            let mut forward = start_forward(
                &ctl,
                ctl.connection(),
                &endpoint,
                SESSION,
                ("127.0.0.1", port),
                prepared.0,
                Lifetime::SignIn(deadline, grace),
            )
            .await
            .unwrap();
            let mut finished = forward.take_finished().expect("a sign-in forward reports when it finishes");
            let released = forward.port_released();
            assert!(!forward.is_closing());

            // A preconnect that sends nothing leaves the forward listening.
            drop(TcpStream::connect(forward.local).await.unwrap());
            let mut idle_ws = data_peer(&data).await;
            assert_eq!(idle_ws.next().await.unwrap().unwrap(), Message::binary(Vec::new()));
            idle_ws.send(Message::Close(None)).await.unwrap();
            assert!(timeout(Duration::from_millis(200), &mut finished).await.is_err());

            // A callback that ends while an approved request holds the
            // forward leaves it open for that request's own callback.
            let hold = forward.hold_open().expect("an open forward can be held");
            let mut earlier = TcpStream::connect(forward.local).await.unwrap();
            let mut earlier_ws = data_peer(&data).await;
            send_up(&mut earlier, &mut earlier_ws, b'E').await;
            earlier_ws.send(Message::Close(None)).await.unwrap();
            assert!(timeout(grace * 2, &mut finished).await.is_err());
            assert!(!forward.is_closing());
            hold.commit();

            let mut callback = TcpStream::connect(forward.local).await.unwrap();
            let mut ws = data_peer(&data).await;
            send_up(&mut callback, &mut ws, b'G').await;
            send_down(&mut ws, &mut callback, b'H').await;
            // The grace period can start as soon as the close frame is sent.
            let ended = Instant::now();
            ws.send(Message::Close(None)).await.unwrap();

            // The page the callback leads to still loads during the grace
            // period, and the forward waits for it to finish.
            let mut success = TcpStream::connect(forward.local).await.unwrap();
            let mut success_ws = data_peer(&data).await;
            send_up(&mut success, &mut success_ws, b'S').await;
            released.await;
            assert!(forward.is_closing(), "a forward that served its callback is closing");
            assert!(forward.hold_open().is_none(), "no request can keep a closing forward");
            assert!(ended.elapsed() >= grace, "the port stayed open for the grace period");
            assert!(TcpStream::connect(forward.local).await.is_err(), "the port is free again");
            assert!(timeout(Duration::from_millis(100), &mut finished).await.is_err(), "a connection is still open");
            send_down(&mut success_ws, &mut success, b'T').await;
            success_ws.send(Message::Close(None)).await.unwrap();
            finished.await.unwrap();
            drop(forward);
            ctl.close();
            control_peer.await.unwrap();
        })
        .await
        .unwrap();
    }

    #[test]
    fn a_held_sign_in_forward_defers_what_ends_until_its_request_settles() {
        let held = |ended_while_held: bool, committed: bool| {
            let mut closing = Closing { holds: 1, ..Closing::default() };
            if ended_while_held {
                assert!(!closing.connection_ended(), "nothing closes while held");
            }
            let starts = closing.release(committed);
            assert_eq!(starts, closing.started);
            starts
        };
        assert!(held(true, false), "a request that fails leaves the earlier callback to close the forward");
        assert!(!held(true, true), "a request that opened its link waits for its own callback");
        assert!(!held(false, false));
        assert!(!held(false, true));

        let mut closing = Closing { holds: 2, ..Closing::default() };
        assert!(!closing.connection_ended());
        assert!(!closing.release(false), "another request still holds the forward");
        assert!(closing.release(false));
        assert!(!closing.connection_ended(), "closing starts only once");

        let mut closing = Closing::default();
        assert!(closing.connection_ended());
        assert!(!closing.connection_ended());
    }

    #[tokio::test]
    async fn a_held_sign_in_forward_closes_on_an_earlier_callback_only_if_its_request_fails() {
        timeout(TEST_LIMIT, async {
            let (ctl, control_peer) = control(2, true).await;
            let data = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let endpoint = format!("http://{}", data.local_addr().unwrap());
            let port = free_port();
            let prepared = prepare_sign_in(&ctl, ctl.connection(), [127, 0, 0, 1].into(), port, None).await.unwrap();
            let deadline = Deadline::after(TEST_LIMIT, std::time::Instant::now());
            let grace = Duration::from_millis(300);
            let mut forward = start_forward(
                &ctl,
                ctl.connection(),
                &endpoint,
                SESSION,
                ("127.0.0.1", port),
                prepared.0,
                Lifetime::SignIn(deadline, grace),
            )
            .await
            .unwrap();
            let mut finished = forward.take_finished().unwrap();
            let callback = async |forward: &Forward, data: &TcpListener, byte: u8| {
                let mut browser = TcpStream::connect(forward.local).await.unwrap();
                let mut ws = data_peer(data).await;
                send_up(&mut browser, &mut ws, byte).await;
                send_down(&mut ws, &mut browser, byte).await;
                ws.send(Message::Close(None)).await.unwrap();
                let mut rest = Vec::new();
                browser.read_to_end(&mut rest).await.unwrap();
                // The connection's own task records its end, before the
                // accept loop hears of it.
                while !forward.sign_in.closing().deferred {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            };

            // An earlier callback ends while a request holds the forward, and
            // the request hands its link to the desktop. However late the
            // accept loop wakes, the forward keeps listening.
            let hold = forward.hold_open().unwrap();
            callback(&forward, &data, b'A').await;
            hold.commit();
            forward.sign_in.started.notify_one();
            assert!(timeout(grace * 3, &mut finished).await.is_err());
            assert!(!forward.is_closing());
            assert!(std::net::TcpListener::bind(("127.0.0.1", port)).is_err(), "the forward still listens");

            // This time the request fails, so the callback that ended while
            // it held the forward closes it.
            let hold = forward.hold_open().unwrap();
            callback(&forward, &data, b'B').await;
            assert!(!forward.is_closing());
            drop(hold);
            assert!(forward.is_closing());
            assert!(forward.hold_open().is_none());
            finished.await.unwrap();
            assert!(TcpStream::connect(forward.local).await.is_err(), "the port is free again");
            drop(forward);
            ctl.close();
            control_peer.await.unwrap();
        })
        .await
        .unwrap();
    }

    #[test]
    fn finds_the_dial_flavor_in_the_creator_list() {
        let list = json!({"creators": [
            {"name": "com.superlogical.terminal", "flavors": [{"flavor": "com.superlogical.terminal.shell", "name": "shell"}]},
            {"name": "com.superlogical.tunnel", "flavors": [
                {"flavor": DIAL, "name": "dial"},
                {"flavor": "com.superlogical.tunnel.listen", "name": "listen"}
            ]}
        ]});
        assert!(lists_flavor(&list, DIAL));
        assert!(!lists_flavor(&json!({"creators": []}), DIAL));
        assert!(!lists_flavor(&json!({}), DIAL));
        let down = json!({"creators": [{"availability": {"state": "unavailable"}, "flavors": [{"flavor": DIAL}]}]});
        assert!(!lists_flavor(&down, DIAL));
        assert!(lists_flavor_unavailable(&down, DIAL));
        assert_eq!(no_forwarding(&down).to_string(), "Port forwarding isn't available on this Rex server right now.");
        assert!(!lists_flavor(
            &json!({"creators": [{"availability": {"state": "starting"}, "flavors": [{"flavor": DIAL}]}]}),
            DIAL
        ));
        let available = json!({
            "creators": [{"availability": {"state": "available"}, "flavors": [{"flavor": DIAL}]}]
        });
        assert!(lists_flavor(&available, DIAL));
        assert!(!lists_flavor_unavailable(&available, DIAL));
        assert!(lists_flavor(&json!({"creators": [{"availability": null, "flavors": [{"flavor": DIAL}]}]}), DIAL));
    }

    #[test]
    fn drag_and_drop_on_listed_flavors_change_nothing() {
        let list = |members: bool| {
            let mut list = json!({"generation": 1, "creators": [
                {"name": "com.superlogical.terminal", "flavors": [
                    {"flavor": "com.superlogical.terminal.shell", "name": "shell", "ui": ["terminal"]}
                ]},
                {"name": "com.superlogical.fs", "flavors": [
                    {"flavor": "com.superlogical.fs.browser", "name": "browser", "ui": ["terminal"]},
                    {"flavor": "com.superlogical.fs.fs", "name": "fs"}
                ]},
                {"name": "com.superlogical.tunnel", "flavors": [{"flavor": DIAL, "name": "dial"}]}
            ]});
            if members {
                list["creators"][0]["flavors"][0]["drop"] = json!(["file", "directory"]);
                list["creators"][1]["flavors"][0]["drag"] = json!(true);
                list["creators"][1]["flavors"][0]["drop"] = json!(["file", "directory"]);
            }
            list
        };
        let flavors =
            ["com.superlogical.terminal.shell", "com.superlogical.fs.browser", "com.superlogical.fs.fs", DIAL];
        for flavor in flavors {
            assert!(lists_flavor(&list(true), flavor), "{flavor}");
            assert!(lists_flavor(&list(false), flavor), "{flavor}");
            assert!(!lists_flavor_unavailable(&list(true), flavor), "{flavor}");
        }
    }
}
