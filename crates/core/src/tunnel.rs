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
mod tests;
