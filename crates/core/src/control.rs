//! Control connection: `rex.control.v1`, JSON messages over a WebSocket at `/api/control`.
//!
//! The server can answer requests out of order and sends events at any time,
//! so a supervisor task routes responses to their callers by request id and
//! hands events to whoever holds the event receiver.
//!
//! When the connection drops without a close frame, such as when a laptop
//! sleeps or its network changes, the supervisor connects again with the
//! reconnect token from the last welcome. The server keeps the client for a
//! minute, so within that time it continues with the same attachments and
//! terminal ownership.

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use anyhow::{Result, bail};
use serde_json::Value;
use tokio::sync::{mpsc, oneshot, watch};
use tokio_tungstenite::tungstenite::Message;

use crate::{
    program_resume,
    server::{self, BareChoice, BareHostFallback, Endpoint, Transport},
};

mod disconnect;
pub mod dropped;
pub use disconnect::{DevicePolicyStop, Disconnect};
mod error;
mod handshake;
mod one_shot;
mod request;
mod supervisor;
pub use error::{
    CertificateProblem, ProbeError, RequestTooLarge, RpcKind, Unanswered, classify_probe_error, creation_refusal,
    creation_refusal_message, handshake_failure_detail, is_method_missing, is_method_unavailable, is_not_submitted,
    is_outcome_unknown, is_reply_lost, is_unanswered, rpc_error, rpc_error_code, rpc_error_details, rpc_error_kind,
    rpc_error_status,
};
use error::{NotSubmitted, RpcFailure};
use handshake::{Role, handshake_at};
pub use handshake::{offered_max_revision, unqualified_server_range, unqualified_server_revision};
pub use one_shot::{OneShotError, one_shot_call, one_shot_call_detailed};
use request::ANSWER_WITHIN;
pub use request::LateClose;
pub(crate) use supervisor::LOCAL_GIVE_UP;
use supervisor::Supervisor;

pub const CONTROL_SUBPROTOCOL: &str = "rex.control.v1";
/// Oldest and newest revision whose control and terminal behavior we support.
///
/// From r17 the server sends an app client `client_prompt_requested` for a
/// `rex.ui` call and waits for `client.reply`, so a client that offers r17
/// or newer has to answer every one of them. See [`crate::prompt`].
pub const API_MIN_REVISION: u64 = 20;
pub const API_REVISION: u64 = 75;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConnectionInfo {
    pub revision: u64,
    pub server_min_revision: u64,
    pub server_max_revision: u64,
    /// False when we had to use the selected revision as the server's ceiling.
    pub server_range_reported: bool,
    /// The largest message the server accepts; a larger request closes
    /// the connection.
    pub max_message_bytes: usize,
}

pub enum Event {
    /// A server event, tagged by the reader with its connection, sequence and receipt time.
    Server { connection: u64, seq: u64, event: Value, received_at: std::time::Instant },
    /// The connection dropped. Calls fail until it's back.
    Lost(String),
    /// Connected again. When `resumed` is false the server started a new
    /// client, which isn't attached to anything yet.
    Back { resumed: bool, connection: u64 },
    /// The connection ended for good.
    Gone(Disconnect),
}

/// A response's payload and its `seq`, the last event the server had queued
/// for the connection when the request started.
type Reply = (Value, u64);
type Pending = Arc<Mutex<HashMap<String, PendingReply>>>;

enum PendingAnswer {
    Generic(oneshot::Sender<Result<Reply>>),
    ProgramResume { revision: u64, sender: oneshot::Sender<ProgramResumeAnswer> },
}

#[derive(Debug)]
enum ProgramResumeAnswer {
    Details(program_resume::Details),
    MethodUnavailable,
    Unavailable,
}

struct PendingReply {
    answer: PendingAnswer,
    // A generation-bound request still in the queue cannot be written after
    // that generation ends. Once a write begins, losing its reply is ambiguous.
    unsent: bool,
}

impl PendingReply {
    fn disconnect(self) {
        match self.answer {
            PendingAnswer::Generic(sender) if self.unsent => {
                let _ = sender.send(Err(NotSubmitted("connection changed before the request was sent".into()).into()));
            }
            PendingAnswer::ProgramResume { sender, .. } => {
                let _ = sender.send(ProgramResumeAnswer::Unavailable);
            }
            PendingAnswer::Generic(_) => {}
        }
    }
}

struct ConnectionPeer {
    client_id: String,
    server_client_since: u64,
    // Recovery requests additionally require the token and stable peer PID.
    client_since: u64,
    ssh_attachment: Option<SshAttachment>,
    local_pid: Option<u32>,
    local_socket: Option<server::LocalSocket>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SshAttachment {
    pub socket: PathBuf,
    /// Orders successful handshakes across controls, whose local epochs can overlap.
    pub generation: u64,
}

enum Outgoing {
    Request { id: String, message: Message, connection: u64, dispatched: Option<oneshot::Sender<()>> },
    Close,
}

struct AttachedEndpoint {
    address: Box<str>,
    bare_choice: Option<BareChoice>,
    // Terminal stream resume can race the control supervisor to start the
    // next forward. Both must carry the original connection's routing.
    prompts: Option<crate::ssh::ConnectionPrompts>,
}

impl AttachedEndpoint {
    fn dial(&self) -> Endpoint<'_> {
        Endpoint { address: &self.address, bare_choice: self.bare_choice, prompts: self.prompts.as_ref() }
    }
}

#[derive(Clone)]
pub struct Control {
    endpoint: Arc<AttachedEndpoint>,
    out: mpsc::UnboundedSender<Outgoing>,
    pending: Pending,
    next_id: Arc<AtomicU64>,
    up: watch::Receiver<bool>,
    info: watch::Receiver<ConnectionInfo>,
    peer: watch::Receiver<(u64, ConnectionPeer)>,
    connections: Arc<AtomicU64>,
    program_resume: program_resume::Model,
    pub(crate) transfer_recovery: crate::fs_transfer::Recovery,
    pub client_id: String,
    /// [`ANSWER_WITHIN`], which tests shorten.
    pub(crate) answer_within: Duration,
}

#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub mod test_support;

impl Control {
    /// Shorten ordinary reply waits on this handle and any clones made from it.
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub fn with_short_reply_deadline(mut self) -> Self {
        self.answer_within = test_support::SHORT_REPLY_DEADLINE;
        self
    }

    pub async fn connect(server: &str) -> Result<(Self, mpsc::UnboundedReceiver<Event>)> {
        // One-off clients have no view to invalidate when resume records change.
        Self::connect_with_role(server, "rex-tui", None, Role::App, false).await
    }

    /// Connects under `name`, which the server shows beside the client, so the
    /// user can tell the terminal client from the window.
    pub async fn connect_as(server: &str, name: &str) -> Result<(Self, mpsc::UnboundedReceiver<Event>)> {
        Self::connect_as_labeled(server, name, None).await
    }

    /// Connects under `name` with an optional client `label` sent in `hello`.
    pub async fn connect_as_labeled(
        server: &str,
        name: &str,
        label: Option<&str>,
    ) -> Result<(Self, mpsc::UnboundedReceiver<Event>)> {
        Self::connect_with_role(server, name, label, Role::App, true).await
    }

    /// A passive observer is not a UI action or prompt target. Its caller owns
    /// the retry schedule and may withdraw the transport between attempts.
    pub async fn connect_observer(server: &str, name: &str) -> Result<(Self, mpsc::UnboundedReceiver<Event>)> {
        Self::connect_with_role(server, name, None, Role::Observer, true).await
    }

    /// Reads metadata over a short-lived passive connection. Explicitly
    /// addressed interactive requests get an immediate refusal.
    pub async fn with_passive_probe<T>(
        server: &str,
        name: &str,
        read: impl AsyncFnOnce(&Self) -> Result<T>,
    ) -> Result<T> {
        let (ctl, mut events) = Self::connect_with_role(server, name, None, Role::Observer, false).await?;
        let result = {
            let read = read(&ctl);
            tokio::pin!(read);
            loop {
                tokio::select! {
                    result = &mut read => break result,
                    Some(Event::Server { event, .. }) = events.recv() => {
                        if let Some(reply) = crate::prompt::decline_interactive_request(
                            &event,
                            "This connection only checks the Rex host",
                        ) {
                            ctl.send("client.reply", reply);
                        }
                    }
                }
            }
        };
        ctl.close();
        // Give the close frame time to reach the server before the caller's runtime can exit.
        let _ = tokio::time::timeout(Duration::from_millis(200), ctl.wait_closed()).await;
        result
    }

    /// The activity picker reads status on a passive connection for as long
    /// as it is open. It has no use for Program Resume observations.
    pub async fn connect_activity_observer(server: &str) -> Result<(Self, mpsc::UnboundedReceiver<Event>)> {
        Self::connect_with_role(server, "rex-tui-activity", None, Role::Observer, false).await
    }

    /// The session picker reads inventory and views, not Program Resume observations.
    pub async fn connect_session_picker_observer(server: &str) -> Result<(Self, mpsc::UnboundedReceiver<Event>)> {
        Self::connect_with_role(server, "rex-tui-picker", None, Role::Observer, false).await
    }

    async fn connect_with_role(
        server: &str,
        name: &str,
        label: Option<&str>,
        role: Role,
        observe_resume: bool,
    ) -> Result<(Self, mpsc::UnboundedReceiver<Event>)> {
        Self::connect_at(server, name, label, role, observe_resume, offered_max_revision()).await
    }

    async fn connect_at(
        server: &str,
        name: &str,
        label: Option<&str>,
        role: Role,
        observe_resume: bool,
        offered_max: u64,
    ) -> Result<(Self, mpsc::UnboundedReceiver<Event>)> {
        let label = label.map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
        let (ws, welcome, peer, bare_choice) =
            handshake_at(Endpoint::new(server), name, label.as_deref(), None, role, offered_max).await?;
        let endpoint = Arc::new(AttachedEndpoint {
            address: server.into(),
            bare_choice,
            prompts: crate::ssh::ConnectionPrompts::current(),
        });
        let (info_tx, info) = watch::channel(welcome.info);
        let (peer_tx, peer) = watch::channel((1, peer));
        let client_id = welcome.client_id;
        let (out_tx, out_rx) = mpsc::unbounded_channel();
        let (ev_tx, ev_rx) = mpsc::unbounded_channel();
        let (up_tx, up_rx) = watch::channel(true);
        let pending: Pending = Arc::default();
        let connections = Arc::new(AtomicU64::new(1));
        let program_resume = program_resume::Model::default();
        if observe_resume {
            program_resume.connect(1, welcome.info.revision);
        } else {
            program_resume.retire();
        }
        let supervisor = Supervisor {
            role,
            endpoint: endpoint.clone(),
            name: name.to_owned(),
            label,
            token: welcome.token,
            info: info_tx,
            peer: peer_tx,
            out: out_rx,
            pending: pending.clone(),
            events: ev_tx,
            up: up_tx,
            connections: connections.clone(),
            program_resume: program_resume.clone(),
        };
        tokio::spawn(supervisor.run(ws));
        let ctl = Self {
            out: out_tx,
            pending,
            next_id: Arc::new(AtomicU64::new(1)),
            up: up_rx,
            info,
            peer,
            connections,
            transfer_recovery: crate::fs_transfer::Recovery::new(server),
            endpoint,
            program_resume,
            client_id,
            answer_within: ANSWER_WITHIN,
        };
        #[cfg(any(test, feature = "test-support"))]
        let ctl = if test_support::shortens_reply_deadline(server) { ctl.with_short_reply_deadline() } else { ctl };
        Ok((ctl, ev_rx))
    }

    pub(crate) fn attached_address(&self) -> &str {
        &self.endpoint.address
    }

    /// Use the attachment's bare-host choice, not a later probe's result.
    /// Other transports can supply their own endpoint, such as an SSH forward.
    pub(crate) fn data_endpoint<'a>(&'a self, default: &'a str) -> Endpoint<'a> {
        if self.endpoint.bare_choice.is_some() || default == self.endpoint.address.as_ref() {
            self.endpoint.dial()
        } else {
            Endpoint::new(default)
        }
    }

    /// The address selected for this attachment, independent of later probes.
    pub fn resolved_address(&self) -> Option<String> {
        self.endpoint.bare_choice?.address_for(&self.endpoint.address)
    }

    pub fn resolved_transport(&self) -> Option<Transport> {
        self.endpoint.bare_choice.map(BareChoice::transport)
    }

    pub fn resolved_fallback(&self) -> Option<BareHostFallback> {
        self.endpoint.bare_choice?.fallback()
    }

    pub fn is_up(&self) -> bool {
        *self.up.borrow()
    }

    /// Wire revision and the server's advertised range on the active connection.
    pub fn connection_info(&self) -> Option<ConnectionInfo> {
        self.is_up().then(|| *self.info.borrow())
    }

    /// Wire revision and server range for a transaction pinned to one connection.
    pub fn info_on_connection(&self, connection: u64) -> Result<ConnectionInfo> {
        // Reconnect publishes the new revision and generation while `up` is false.
        let up = self.up.borrow();
        if !*up {
            bail!("not connected to the Rex server");
        }
        if self.connection() != connection {
            bail!("the connection to the Rex server changed");
        }
        Ok(*self.info.borrow())
    }

    /// Reserve one creation before queuing it or starting an optional preflight.
    pub fn prepare_creation(&self, connection: u64) -> Result<crate::session::create::CreateAction> {
        let info = self.info_on_connection(connection)?;
        let key = (info.revision >= 26).then(crate::upload::new_uuid).transpose()?;
        Ok(crate::session::create::CreateAction::new(self.clone(), connection, key))
    }

    /// The server's client ID for this handshake. A fresh client after a
    /// reconnect need not have the ID from the original welcome.
    pub fn client_on_connection(&self, connection: u64) -> Option<String> {
        let up = self.up.borrow();
        let (epoch, peer) = &*self.peer.borrow();
        (*up && *epoch == connection && !peer.client_id.is_empty()).then(|| peer.client_id.clone())
    }

    /// Whether the latest handshake was for this connection and omitted a client ID.
    pub fn is_unidentified_connection(&self, connection: u64) -> bool {
        let (epoch, peer) = &*self.peer.borrow();
        *epoch == connection && peer.client_id.is_empty()
    }

    /// Attachments and Undo Close belong to the client Rex resumed. The
    /// local socket may belong to a replaceable relay, so this does not
    /// prove process identity or authorize recovery reads.
    pub fn retains_server_client(&self, original: u64) -> bool {
        let (epoch, peer) = &*self.peer.borrow();
        (peer.server_client_since..=*epoch).contains(&original)
    }

    /// A data-only guest belongs to the admitted client, not to a replacement at the same address.
    pub(crate) async fn wait_for_client_replacement(&self, original: u64) {
        let mut peer = self.peer.clone();
        let _ = peer.wait_for(|(epoch, p)| !(p.server_client_since..=*epoch).contains(&original)).await;
    }

    /// An address can now point to another server. Only a continuous resume
    /// lets a recovery read send an ID from an older socket.
    pub fn same_client_on_connection(&self, original: u64, current: u64) -> bool {
        let up = self.up.borrow();
        let (epoch, peer) = &*self.peer.borrow();
        *up && *epoch == current && (peer.client_since..=current).contains(&original)
    }

    /// Events on a socket that a newer handshake replaced still arrive in
    /// order, so attributing them can't require that socket to be live; it
    /// only needs both handshakes in the latest client chain. This is for
    /// attributing queued events, not for authorizing requests.
    pub fn same_client_on_event(&self, original: u64, source: u64) -> bool {
        let (epoch, peer) = &*self.peer.borrow();
        peer.client_since <= original && original <= source && source <= *epoch
    }

    /// The SSH forward and generation of this handshake, not the address's
    /// current forward, which may have been replaced in the meantime.
    pub fn ssh_attachment(&self, connection: u64) -> Option<SshAttachment> {
        let (epoch, peer) = &*self.peer.borrow();
        if *epoch != connection {
            return None;
        }
        peer.ssh_attachment.clone()
    }

    /// Kernel-reported peer PID for an active, direct Unix connection.
    /// Remote, stale, and disconnected generations return `None`.
    pub fn local_peer_pid(&self, connection: u64) -> Option<u32> {
        // Hold the up snapshot while reading the peer so neither a disconnect
        // nor publication of a new connection can race this lookup.
        let up = self.up.borrow();
        if !*up {
            return None;
        }
        let (epoch, peer) = &*self.peer.borrow();
        if *epoch != connection {
            return None;
        }
        peer.local_pid
    }

    /// Only a direct connection dialled at the configured absolute Unix address qualifies.
    pub fn local_socket_at(&self, connection: u64, address: &str) -> Option<server::LocalSocket> {
        if !server::is_local(address)
            || !server::canonical_address(address).starts_with('/')
            || !server::same_server(address, &self.endpoint.address)
        {
            return None;
        }
        self.local_socket(connection)
    }

    /// Kernel identity of the connected client endpoint for an active, direct
    /// Unix connection. Remote, stale, and disconnected generations return `None`.
    pub fn local_socket(&self, connection: u64) -> Option<server::LocalSocket> {
        let up = self.up.borrow();
        if !*up {
            return None;
        }
        let (epoch, peer) = &*self.peer.borrow();
        if *epoch != connection {
            return None;
        }
        peer.local_socket
    }

    /// Read-only Program Resume observations for this host, for sessions
    /// already subscribed to by the desktop client or observer. Attachments
    /// do not seed records.
    pub fn program_resume(&self) -> &program_resume::Model {
        &self.program_resume
    }

    /// Returns true once the server has reported that the details method is missing.
    pub fn program_resume_details_refused(&self, connection: u64) -> bool {
        self.program_resume.details_refused(connection)
    }

    /// Which connection this is, counting from 1; it changes each time the
    /// supervisor connects again, before calls work again.
    pub fn connection(&self) -> u64 {
        self.connections.load(Ordering::Acquire)
    }

    /// Waits until the connection is up. Never returns once it has ended
    /// for good, which leaves the caller to its cancellation.
    pub async fn wait_up(&self) {
        if self.wait_for_connection().await.is_none() {
            std::future::pending::<()>().await;
        }
    }

    /// Captures a live generation, or returns `None` when the supervisor ends.
    pub(crate) async fn wait_for_connection(&self) -> Option<u64> {
        let mut up = self.up.clone();
        let _ready = up.wait_for(|u| *u).await.ok()?;
        Some(self.connection())
    }

    /// Waits for a live connection without carrying old decisions or IDs
    /// across a fresh handshake.
    pub(crate) async fn wait_for_same_client(&self, original: u64) -> Option<u64> {
        self.wait_for_connection().await.filter(|current| self.same_client_on_connection(original, *current))
    }

    /// Ends the client on the server at once; a close frame tells it not to
    /// wait for a reconnect.
    pub fn close(&self) {
        self.program_resume.retire();
        let _ = self.out.send(Outgoing::Close);
    }

    /// Waits for the supervisor to stop using the transport after close.
    pub async fn wait_closed(&self) {
        self.out.closed().await;
    }
}

#[cfg(test)]
mod negotiation_tests;
#[cfg(test)]
mod probe_tests;
#[cfg(test)]
mod request_tests;
#[cfg(test)]
pub(crate) mod tests;
