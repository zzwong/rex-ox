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
    fmt,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, Result, bail};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::{
    sync::{mpsc, oneshot, watch},
    time::Instant,
};
use tokio_tungstenite::tungstenite::{self, Message, protocol::CloseFrame};

use crate::{
    program_resume,
    server::{self, BareChoice, BareHostFallback, Endpoint, Transport, Ws},
};

/// Sanitized connection and RPC failure categories for probing configured hosts.
/// Never carries raw addresses, socket paths, or credentials.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProbeError {
    TimedOut,
    AuthRequired,
    /// An SSH host whose key isn't in known hosts yet.
    UntrustedHostKey,
    ConnectionRefused,
    ConnectionLost,
    Unreachable,
    Tls,
    InvalidCertificate(CertificateProblem),
    Incompatible,
    Unavailable,
}

impl ProbeError {
    pub const fn label(self) -> &'static str {
        match self {
            Self::TimedOut => "Timed out",
            Self::AuthRequired => "Authentication required",
            Self::UntrustedHostKey => "Host key not trusted",
            Self::ConnectionRefused => "Connection refused",
            Self::ConnectionLost => "Connection lost",
            Self::Unreachable => "Host unreachable",
            Self::Tls | Self::InvalidCertificate(_) => "TLS error",
            Self::Incompatible => "Incompatible server",
            Self::Unavailable => "Could not connect",
        }
    }
}

impl std::fmt::Display for ProbeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.label())
    }
}

/// Certificate verification reasons that are safe to show without the peer's certificate data.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CertificateProblem {
    UnknownIssuer,
    Expired,
    NotValidYet,
    Revoked,
    NameMismatch,
    Other,
}

impl CertificateProblem {
    pub const fn detail(self) -> &'static str {
        match self {
            Self::UnknownIssuer => "The certificate issuer is unknown (UnknownIssuer).",
            Self::Expired => "The certificate has expired.",
            Self::NotValidYet => "The certificate is not valid yet.",
            Self::Revoked => "The certificate has been revoked.",
            Self::NameMismatch => "The certificate does not match the host name.",
            Self::Other => "The server certificate did not pass verification.",
        }
    }
}

impl fmt::Display for CertificateProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.detail())
    }
}

#[derive(Debug)]
struct RpcFailure {
    code: String,
    message: String,
    status: Option<u16>,
}

impl RpcFailure {
    fn parse(error: &Value) -> Self {
        Self {
            code: error["code"].as_str().unwrap_or("error").to_owned(),
            message: error["message"].as_str().unwrap_or_default().to_owned(),
            status: error["status"].as_u64().and_then(|n| u16::try_from(n).ok()),
        }
    }

    fn kind(&self) -> RpcKind {
        RpcKind::classify(&self.code, self.status)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RpcKind {
    InvalidRequest,
    PermissionDenied,
    Refused,
    NotFound,
    Unavailable,
    Conflict,
    TooLarge,
    TimedOut,
    Other,
}

impl RpcKind {
    pub fn classify(code: &str, status: Option<u16>) -> Self {
        match code {
            "bad_request" | "invalid_params" | "invalid_argument" => Self::InvalidRequest,
            "unauthenticated" | "unauthorized" | "forbidden" | "auth_required" => Self::PermissionDenied,
            "refused" => Self::Refused,
            "not_found" | "session_not_found" | "block_not_found" => Self::NotFound,
            "method_not_found" | "unknown_method" | "not_supported" | "unsupported" | "unsupported_method"
            | "revision_too_low" => Self::Unavailable,
            "conflict" | "client_unavailable" => Self::Conflict,
            "too_large" => Self::TooLarge,
            "timeout" => Self::TimedOut,
            // `internal` also wraps errors that do not have a more specific code.
            _ => match status {
                Some(400) => Self::InvalidRequest,
                Some(401 | 403 | 407) => Self::PermissionDenied,
                Some(404) => Self::NotFound,
                Some(409) => Self::Conflict,
                Some(413) => Self::TooLarge,
                Some(504) => Self::TimedOut,
                _ => Self::Other,
            },
        }
    }

    fn probe_error(self) -> ProbeError {
        match self {
            Self::PermissionDenied => ProbeError::AuthRequired,
            Self::TimedOut => ProbeError::TimedOut,
            _ => ProbeError::Unavailable,
        }
    }
}

impl std::fmt::Display for RpcFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for RpcFailure {}

struct CreationRefused(RpcFailure);

impl CreationRefused {
    fn safe_code(&self) -> &str {
        match self.0.code.as_str() {
            code @ ("bad_request" | "not_found" | "session_not_found" | "block_not_found" | "conflict"
            | "unauthenticated" | "unauthorized" | "forbidden" | "auth_required" | "revision_too_low"
            | "unsupported_method") => code,
            _ => "refused",
        }
    }
}

impl fmt::Display for CreationRefused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: Rex refused the creation", self.safe_code())
    }
}

impl fmt::Debug for CreationRefused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

impl std::error::Error for CreationRefused {}

/// For an on-screen creation error only. Rex may echo command arguments in this text.
/// Ordinary error formatting deliberately omits it.
pub fn creation_refusal(err: &anyhow::Error) -> Option<(&str, &str)> {
    err.chain().find_map(|e| e.downcast_ref::<CreationRefused>().map(|e| (e.safe_code(), e.0.message.as_str())))
}

/// Like [`creation_refusal`], without the RPC code.
pub fn creation_refusal_message(err: &anyhow::Error) -> Option<&str> {
    creation_refusal(err).map(|(_, message)| message)
}

fn rpc_failure<'a>(cause: &'a (dyn std::error::Error + 'static)) -> Option<&'a RpcFailure> {
    cause.downcast_ref::<RpcFailure>().or_else(|| cause.downcast_ref::<CreationRefused>().map(|e| &e.0))
}

/// The server didn't answer a request within its deadline. Whether the
/// request took effect is unknown: the server may still be running it, or
/// may have run it without answering.
#[derive(Debug)]
pub struct Unanswered {
    pub waited: Duration,
}

impl fmt::Display for Unanswered {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the Rex server didn't answer within {:?}", self.waited)
    }
}

impl std::error::Error for Unanswered {}

/// Whether `err` is a request the server didn't answer in time.
pub fn is_unanswered(err: &anyhow::Error) -> bool {
    err.chain().any(|c| c.is::<Unanswered>())
}

#[derive(Debug)]
struct ReplyLost {
    method: String,
}

impl fmt::Display for ReplyLost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: lost the connection to the Rex server", self.method)
    }
}

impl std::error::Error for ReplyLost {}

/// A queued request timed out or lost its connection before a reply arrived.
pub fn is_outcome_unknown(err: &anyhow::Error) -> bool {
    is_unanswered(err) || err.chain().any(|c| c.is::<ReplyLost>())
}

#[derive(Debug)]
struct NotSubmitted(String);

impl fmt::Display for NotSubmitted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for NotSubmitted {}

pub(crate) fn is_not_submitted(err: &anyhow::Error) -> bool {
    err.chain().any(|cause| cause.is::<NotSubmitted>() || cause.is::<RequestTooLarge>())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RequestTooLarge {
    pub bytes: usize,
    pub limit: usize,
}

impl fmt::Display for RequestTooLarge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Request not sent: it is too large ({} bytes; limit {}). Send less data and try again.",
            self.bytes, self.limit
        )
    }
}

impl std::error::Error for RequestTooLarge {}

pub fn classify_probe_error(err: &anyhow::Error) -> ProbeError {
    for cause in err.chain() {
        if let Some(kind) = server::bare_host_probe_error(cause) {
            return kind;
        }
        if let Some(ssh) = cause.downcast_ref::<crate::ssh::SshError>() {
            use crate::ssh::SshProblem as P;
            return match ssh.problem {
                P::UnknownHostKey => ProbeError::UntrustedHostKey,
                P::ChangedHostKey | P::RevokedHostKey | P::AuthFailed => ProbeError::AuthRequired,
                P::Unresolved => ProbeError::Unreachable,
                P::Refused => ProbeError::ConnectionRefused,
                P::TimedOut => ProbeError::TimedOut,
                P::NoSsh | P::Other(_) => ProbeError::Unavailable,
            };
        }
        if cause.is::<server::ConnectTimeout>() || cause.is::<tokio::time::error::Elapsed>() || cause.is::<Unanswered>()
        {
            return ProbeError::TimedOut;
        }
        if let Some(http) = cause.downcast_ref::<server::HttpRefusal>() {
            return match http.status {
                401 | 403 | 407 => ProbeError::AuthRequired,
                _ => ProbeError::ConnectionRefused,
            };
        }
        if cause.is::<CompatibilityError>() {
            return ProbeError::Incompatible;
        }
        if let Some(rpc) = rpc_failure(cause) {
            return rpc.kind().probe_error();
        }
        if let Some(tls) = cause.downcast_ref::<rustls::Error>() {
            return classify_rustls_error(tls);
        }
        if let Some(tls) = cause.downcast_ref::<tungstenite::error::TlsError>() {
            return match tls {
                tungstenite::error::TlsError::Rustls(err) => classify_rustls_error(err),
                _ => ProbeError::Tls,
            };
        }
        if let Some(io_err) = cause.downcast_ref::<std::io::Error>() {
            // Error::source on I/O errors skips the payload itself.
            if let Some(tls) = io_err.get_ref().and_then(|inner| inner.downcast_ref::<rustls::Error>()) {
                return classify_rustls_error(tls);
            }
            use std::io::ErrorKind;
            match io_err.kind() {
                ErrorKind::ConnectionRefused | ErrorKind::NotFound => return ProbeError::ConnectionRefused,
                ErrorKind::TimedOut => return ProbeError::TimedOut,
                ErrorKind::PermissionDenied => return ProbeError::AuthRequired,
                ErrorKind::HostUnreachable | ErrorKind::NetworkUnreachable | ErrorKind::AddrNotAvailable => {
                    return ProbeError::Unreachable;
                }
                _ => {
                    let msg = io_err.to_string().to_ascii_lowercase();
                    if msg.contains("failed to lookup address")
                        || msg.contains("name or service not known")
                        || msg.contains("nodename nor servname")
                        || msg.contains("temporary failure in name resolution")
                    {
                        return ProbeError::Unreachable;
                    }
                }
            }
        }
    }
    ProbeError::Unavailable
}

/// Handshake details that can be displayed without the request URL or peer-supplied text.
pub fn handshake_failure_detail(err: &anyhow::Error) -> Option<String> {
    if let Some(message) = server::bare_host_failure(err) {
        return Some(message);
    }
    for cause in err.chain() {
        if let Some(compatibility) = cause.downcast_ref::<CompatibilityError>() {
            return Some(compatibility.to_string());
        }
        if let Some(http) = cause.downcast_ref::<server::HttpRefusal>() {
            return Some(format!("The server refused the WebSocket handshake (HTTP {}).", http.status));
        }
        if let Some(close) = cause.downcast_ref::<ClosedBeforeWelcome>() {
            return Some(match close.0 {
                Some(code) => {
                    format!("The server closed the connection before the Rex welcome (WebSocket status {code}).")
                }
                None => "The server closed the connection before the Rex welcome.".into(),
            });
        }
    }
    None
}

fn classify_rustls_error(err: &rustls::Error) -> ProbeError {
    use rustls::CertificateError as C;

    let rustls::Error::InvalidCertificate(problem) = err else { return ProbeError::Tls };
    ProbeError::InvalidCertificate(match problem {
        C::UnknownIssuer => CertificateProblem::UnknownIssuer,
        C::Expired | C::ExpiredContext { .. } => CertificateProblem::Expired,
        C::NotValidYet | C::NotValidYetContext { .. } => CertificateProblem::NotValidYet,
        C::Revoked => CertificateProblem::Revoked,
        C::NotValidForName | C::NotValidForNameContext { .. } => CertificateProblem::NameMismatch,
        _ => CertificateProblem::Other,
    })
}

/// Returns the server's RPC error code when `err` came from an RPC error response.
pub fn rpc_error_code(err: &anyhow::Error) -> Option<&str> {
    err.chain().find_map(|cause| {
        cause
            .downcast_ref::<RpcFailure>()
            .map(|rpc| rpc.code.as_str())
            .or_else(|| cause.downcast_ref::<CreationRefused>().map(CreationRefused::safe_code))
    })
}

/// Returns the status sent in an error response. Older servers may leave it out.
pub fn rpc_error_status(err: &anyhow::Error) -> Option<u16> {
    err.chain().find_map(rpc_failure)?.status
}

/// The received RPC code, optional status and server message, for diagnostics.
/// The message can contain private data. Redact it before retaining or displaying it.
pub fn rpc_error_details(err: &anyhow::Error) -> Option<(&str, Option<u16>, &str)> {
    let rpc = err.chain().find_map(rpc_failure)?;
    Some((&rpc.code, rpc.status, &rpc.message))
}

/// Classifies a received error without treating a server timeout as a lost reply.
pub fn rpc_error_kind(err: &anyhow::Error) -> Option<RpcKind> {
    err.chain().find_map(rpc_failure).map(RpcFailure::kind)
}

/// Whether the server reports an unknown RPC method, not a contextual refusal.
pub fn is_method_missing(err: &anyhow::Error) -> bool {
    is_missing_method_code(rpc_error_code(err))
}

fn is_missing_method_code(code: Option<&str>) -> bool {
    matches!(code, Some("method_not_found" | "unknown_method"))
}

/// Whether the server refused the method as unavailable for this request.
pub fn is_method_unavailable(err: &anyhow::Error) -> bool {
    is_method_missing(err)
        || matches!(
            rpc_error_code(err),
            Some("unsupported_method" | "not_supported" | "unsupported" | "revision_too_low")
        )
}

/// Returns `(code, message)` when `err` came from a server RPC error response.
pub fn rpc_error(err: &anyhow::Error) -> Option<(&str, &str)> {
    err.chain().find_map(|c| c.downcast_ref::<RpcFailure>().map(|rpc| (rpc.code.as_str(), rpc.message.as_str())))
}

/// Failure from a single short-lived control request, preserving RPC error codes
/// alongside sanitized probe errors.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OneShotError {
    Rpc {
        code: String,
        message: String,
        status: Option<u16>,
    },
    TooLarge(RequestTooLarge),
    ProgramResumePrivate,
    /// The connection failed before the request went out.
    Probe(ProbeError),
    /// The connection failed during bare-host resolution, with a safe UI message.
    BareHost {
        reason: ProbeError,
        message: String,
    },
    /// The request may have reached the server, but no reply was received.
    Unanswered(ProbeError),
}

impl OneShotError {
    fn from_handshake(error: anyhow::Error) -> Self {
        let reason = classify_probe_error(&error);
        match server::bare_host_failure(&error) {
            Some(message) => Self::BareHost { reason, message },
            None => Self::Probe(reason),
        }
    }

    pub fn into_probe_error(self) -> ProbeError {
        match self {
            Self::Rpc { code, status, .. } => RpcKind::classify(&code, status).probe_error(),
            Self::TooLarge(_) | Self::ProgramResumePrivate => ProbeError::Unavailable,
            Self::Probe(reason) | Self::Unanswered(reason) | Self::BareHost { reason, .. } => reason,
        }
    }
}

impl std::fmt::Display for OneShotError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Rpc { code, message, .. } if message.is_empty() => write!(f, "RPC error ({code})"),
            Self::Rpc { code, message, .. } => write!(f, "{code}: {message}"),
            Self::TooLarge(err) => err.fmt(f),
            Self::ProgramResumePrivate => f.write_str(program_resume::LOOKUP_REFUSAL),
            Self::Probe(err) | Self::Unanswered(err) => err.fmt(f),
            Self::BareHost { message, .. } => f.write_str(message),
        }
    }
}

impl std::error::Error for OneShotError {}

pub mod dropped;

pub const CONTROL_SUBPROTOCOL: &str = "rex.control.v1";
/// Oldest and newest revision whose control and terminal behavior we support.
///
/// From r17 the server sends an app client `client_prompt_requested` for a
/// `rex.ui` call and waits for `client.reply`, so a client that offers r17
/// or newer has to answer every one of them. See [`crate::prompt`].
pub const API_MIN_REVISION: u64 = 20;
pub const API_REVISION: u64 = 55;
const WELCOME_TIMEOUT: Duration = Duration::from_secs(5);

/// The message limit every server allows, for a welcome that doesn't say.
const MIN_MESSAGE_LIMIT: usize = 65_536;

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

/// The server's inclusive revision range, when the handshake proved it is too old.
pub fn unqualified_server_range(err: &anyhow::Error) -> Option<(u64, u64)> {
    err.downcast_ref::<CompatibilityError>()?.unqualified_range
}

/// The server's newest revision, when the handshake proved it is too old.
pub fn unqualified_server_revision(err: &anyhow::Error) -> Option<u64> {
    unqualified_server_range(err).map(|(_, max)| max)
}

/// An invalid or incompatible handshake, rather than a retryable transport error.
#[derive(Debug)]
struct CompatibilityError {
    reason: String,
    offered_max: u64,
    unqualified_range: Option<(u64, u64)>,
}

impl CompatibilityError {
    fn new(reason: impl Into<String>, offered_max: u64) -> Self {
        Self { reason: reason.into(), offered_max, unqualified_range: None }
    }

    fn with_server_range(mut self, min: u64, max: u64) -> Self {
        self.unqualified_range = (min <= max && max < API_MIN_REVISION).then_some((min, max));
        self
    }
}

impl fmt::Display for CompatibilityError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (verb, advice) = if self.offered_max < API_REVISION && self.unqualified_range.is_none() {
            ("offers", "Remove the REX_OX_API_REVISION cap or use a compatible Rex client or server build.")
        } else {
            ("supports", "Use a compatible Rex client or server build.")
        };
        write!(
            f,
            "Rex API compatibility: {} (client {} {verb} r{}–r{}). {advice}",
            self.reason,
            env!("CARGO_PKG_VERSION"),
            API_MIN_REVISION,
            self.offered_max,
        )
    }
}

impl std::error::Error for CompatibilityError {}

#[derive(Debug)]
struct ClosedBeforeWelcome(Option<u16>);

impl fmt::Display for ClosedBeforeWelcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            Some(code) => write!(f, "closed before welcome (status {code})"),
            None => f.write_str("closed before welcome"),
        }
    }
}

impl std::error::Error for ClosedBeforeWelcome {}

/// The server pings every 120 seconds, but waits minutes to give up on a
/// silent client. Pinging more often lets this side notice a dead network
/// while the server still holds the client for a reconnect.
const PING_EVERY: Duration = Duration::from_secs(20);
const SILENT_LIMIT: Duration = Duration::from_secs(50);

/// A local server that stays unreachable this long has stopped, rather than
/// restarting, and won't be back for this client.
pub(crate) const LOCAL_GIVE_UP: Duration = Duration::from_secs(60);

/// How long a request waits for its answer unless [`SLOW_METHODS`] names
/// it. A server that has stopped answering is found by the keepalive, but
/// one that ignores a single request would otherwise hold its caller
/// forever. The slowest of the remaining methods by the server's own
/// limits is `server.tailscale.*`, which fails when Tailscale doesn't
/// accept it within 10 s; the rest answer once their work is done.
const ANSWER_WITHIN: Duration = Duration::from_secs(15);

/// Methods the server may legitimately take longer than [`ANSWER_WITHIN`]
/// to answer, and how long to wait for each.
const SLOW_METHODS: &[(&str, Duration)] = &[
    // An init.lua action runs for up to 30 s, not counting the time a
    // rex.ui question it asks waits for its answer, which is up to an hour.
    // This allows one question, and the default's margin on top.
    ("client.action", Duration::from_secs(30 + 3600 + ANSWER_WITHIN.as_secs())),
    // server.pairing.open can spend up to 30 s bringing pairing online, so it
    // gets that time plus the default's margin.
    ("server.pairing.open", Duration::from_secs(30 + ANSWER_WITHIN.as_secs())),
];

pub enum Event {
    /// A server event, tagged by the reader with its connection, sequence and receipt time.
    Server { connection: u64, seq: u64, event: Value, received_at: std::time::Instant },
    /// The connection dropped. Calls fail until it's back.
    Lost(String),
    /// Connected again. When `resumed` is false the server started a new
    /// client, which isn't attached to anything yet.
    Back { resumed: bool, connection: u64 },
    /// The connection ended for good.
    Gone(String),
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

/// Only the original response proves when an undoable close finished. An
/// unrelated read can overtake it, even on the same control connection.
pub struct LateClose {
    _waiter: Waiter,
    reply: oneshot::Receiver<Result<Reply>>,
}

impl LateClose {
    /// A disconnect leaves the outcome unknown, not refused.
    pub async fn accepted(self) -> Option<bool> {
        self.reply.await.ok().map(|result| result.is_ok())
    }
}

struct Waiter {
    id: String,
    pending: Pending,
}

impl Waiter {
    fn withdraw(&self) -> bool {
        self.pending.lock().unwrap().remove(&self.id).is_some()
    }
}

impl Drop for Waiter {
    fn drop(&mut self) {
        // Dropping interest in a reply cannot take the request off the wire.
        self.withdraw();
    }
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

    pub(crate) fn info_on_connection(&self, connection: u64) -> Result<ConnectionInfo> {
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

    /// Starts one deliberate, connection-pinned lookup. There is no lookup on
    /// older revisions and no retry. Only decoded details can leave ingress.
    pub fn request_program_resume(
        &self,
        connection: u64,
        session: &str,
        block: &str,
    ) -> Option<impl Future<Output = Option<program_resume::Details>> + Send + use<>> {
        let revision = self.info_on_connection(connection).ok()?.revision;
        if revision < program_resume::MIN_REVISION || self.program_resume_details_refused(connection) {
            return None;
        }
        let method = program_resume::METHOD;
        let deadline = Instant::now() + self.deadline(method);
        let (sender, receiver) = oneshot::channel();
        let waiter = self
            .start(
                method,
                json!({"session_id": session, "block_id": block, "args": {}}),
                Some(PendingAnswer::ProgramResume { revision, sender }),
                Some(connection),
                None,
            )
            .map(|id| Waiter { id, pending: self.pending.clone() });
        let model = self.program_resume.clone();
        Some(async move {
            let _waiter = waiter.ok()?;
            let result = tokio::time::timeout_at(deadline, receiver).await.ok()?.ok()?;
            // A ready response can win a timeout poll after the deadline.
            if Instant::now() >= deadline {
                return None;
            }
            match result {
                ProgramResumeAnswer::Details(details) => Some(details),
                ProgramResumeAnswer::MethodUnavailable => {
                    // Other refusals can apply to just this pane.
                    model.refuse_details(connection);
                    None
                }
                ProgramResumeAnswer::Unavailable => None,
            }
        })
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

    /// Calls `method` and waits for its answer up to the method's deadline.
    /// Past it the call fails with [`Unanswered`]. It isn't sent again,
    /// because it may still take effect.
    pub async fn call(&self, method: &str, payload: Value) -> Result<Value> {
        Ok(self.call_seq(method, payload).await?.0)
    }

    /// Like `call`, but never sends on a different connection generation.
    /// Use this when a mutation relies on state established on that socket.
    pub async fn call_on_connection(&self, connection: u64, method: &str, payload: Value) -> Result<Value> {
        Ok(self.call_seq_on_connection(connection, method, payload).await?.0)
    }

    pub(crate) fn request_creation(
        &self,
        connection: u64,
        method: &'static str,
        mut payload: Value,
        key: Option<String>,
    ) -> impl Future<Output = Result<Value>> + Send + use<> {
        let reply: Result<_> = (|| {
            let info = self.info_on_connection(connection)?;
            if info.revision >= 26 {
                payload["idempotency_key"] = key.context("missing creation key")?.into();
            }
            Ok(self.request_on_connection(connection, method, payload))
        })();
        async move {
            reply?.await.map_err(|error| match error.downcast::<RpcFailure>() {
                Ok(failure) => CreationRefused(failure).into(),
                Err(error) => error,
            })
        }
    }

    /// Like `call_on_connection`, with the response's event sequence number.
    pub async fn call_seq_on_connection(&self, connection: u64, method: &str, payload: Value) -> Result<(Value, u64)> {
        self.call_seq_on_connection_within(connection, method, payload, self.deadline(method)).await
    }

    /// Like `call_seq_on_connection`, with a caller-supplied deadline.
    pub async fn call_seq_on_connection_within(
        &self,
        connection: u64,
        method: &str,
        payload: Value,
        within: Duration,
    ) -> Result<(Value, u64)> {
        self.answer(method, payload, within, Some(connection), None).await
    }

    /// Like `call`, waiting up to `within` instead of the method's deadline.
    pub async fn call_within(&self, method: &str, payload: Value, within: Duration) -> Result<Value> {
        Ok(self.answer(method, payload, within, None, None).await?.0)
    }

    /// Like `call`, with the response's `seq`: events at or below it are
    /// already in the result.
    pub async fn call_seq(&self, method: &str, payload: Value) -> Result<(Value, u64)> {
        self.answer(method, payload, self.deadline(method), None, None).await
    }

    /// Like `call`, but the request is sent before this returns, so it
    /// keeps its place among requests sent after it; only the answer is
    /// awaited.
    pub fn request(&self, method: &str, payload: Value) -> impl Future<Output = Result<Value>> + Send + use<> {
        let reply = self.answer(method, payload, self.deadline(method), None, None);
        async move { Ok(reply.await?.0) }
    }

    /// Like `request`, but never sends on a different connection generation.
    pub fn request_on_connection(
        &self,
        connection: u64,
        method: &str,
        payload: Value,
    ) -> impl Future<Output = Result<Value>> + Send + use<> {
        self.request_on_connection_with_dispatch(connection, method, payload, None)
    }

    /// Report the ordinary deadline to the caller, but let it keep observing
    /// the same close for undo expiry without blocking other workspace work.
    pub fn request_undoable_close(
        &self,
        connection: u64,
        method: &str,
        payload: Value,
    ) -> impl Future<Output = (Result<Value>, Option<LateClose>)> + Send + use<> {
        let (tx, mut rx) = oneshot::channel();
        let waiter = self
            .start(method, payload, Some(PendingAnswer::Generic(tx)), Some(connection), None)
            .map(|id| Waiter { id, pending: self.pending.clone() });
        let method = method.to_owned();
        let within = self.deadline(&method);
        async move {
            let waiter = match waiter {
                Ok(waiter) => waiter,
                Err(error) => return (Err(error), None),
            };
            match tokio::time::timeout(within, &mut rx).await {
                Ok(Ok(reply)) => (reply.map(|(value, _)| value), None),
                Ok(Err(_)) => (Err(ReplyLost { method }.into()), None),
                Err(_) => (Err(Unanswered { waited: within }.into()), Some(LateClose { _waiter: waiter, reply: rx })),
            }
        }
    }

    /// Notify the caller only after the request has been written to the socket.
    pub(crate) fn request_on_connection_with_dispatch(
        &self,
        connection: u64,
        method: &str,
        payload: Value,
        dispatched: Option<oneshot::Sender<()>>,
    ) -> impl Future<Output = Result<Value>> + Send + use<> {
        let reply = self.answer(method, payload, self.deadline(method), Some(connection), dispatched);
        async move { Ok(reply.await?.0) }
    }

    fn deadline(&self, method: &str) -> Duration {
        SLOW_METHODS.iter().find(|(m, _)| *m == method).map_or(self.answer_within, |&(_, d)| d)
    }

    /// Sends the request at once and returns the wait for its answer.
    fn answer(
        &self,
        method: &str,
        payload: Value,
        within: Duration,
        connection: Option<u64>,
        dispatched: Option<oneshot::Sender<()>>,
    ) -> impl Future<Output = Result<Reply>> + Send + use<> {
        let (tx, mut rx) = oneshot::channel();
        let waiter = self
            .start(method, payload, Some(PendingAnswer::Generic(tx)), connection, dispatched)
            .map(|id| Waiter { id, pending: self.pending.clone() });
        let method = method.to_owned();
        async move {
            let waiter = waiter?;
            let lost = || anyhow::Error::new(ReplyLost { method });
            if let Ok(reply) = tokio::time::timeout(within, &mut rx).await {
                return reply.map_err(|_| lost())?;
            }
            // With its waiter gone, a late answer is dropped like one for an id
            // this side never sent.
            if !waiter.withdraw() {
                // The supervisor took it as time ran out, with its answer or
                // with the connection.
                return rx.await.map_err(|_| lost())?;
            }
            Err(Unanswered { waited: within }.into())
        }
    }

    /// Sends a request whose result nobody waits for, in send order with
    /// other requests on this connection.
    pub fn send(&self, method: &str, payload: Value) {
        // With no waiter registered, its answer is dropped on arrival, and
        // one that never comes leaves nothing behind.
        let _ = self.start(method, payload, None, None, None);
    }

    pub(crate) fn send_on_connection(&self, connection: u64, method: &str, payload: Value) {
        let _ = self.start(method, payload, None, Some(connection), None);
    }

    fn start(
        &self,
        method: &str,
        payload: Value,
        waiter: Option<PendingAnswer>,
        connection: Option<u64>,
        dispatched: Option<oneshot::Sender<()>>,
    ) -> Result<String> {
        if program_resume::is_details_request(method, &payload)
            && !(method == program_resume::METHOD && matches!(waiter, Some(PendingAnswer::ProgramResume { .. })))
        {
            return Err(NotSubmitted(program_resume::LOOKUP_REFUSAL.into()).into());
        }
        // A request queued while disconnected would run after the client
        // has read the state again, against a state it never saw.
        let (connection, limit) = {
            // Reconnect publishes the generation and its limit while `up` is false.
            let up = self.up.borrow();
            if !*up {
                return Err(NotSubmitted(format!("{method}: not connected to the Rex server")).into());
            }
            let current = self.connection();
            if connection.is_some_and(|expected| expected != current) {
                return Err(NotSubmitted(format!("{method}: connection changed")).into());
            }
            (current, self.info.borrow().max_message_bytes)
        };
        let id = format!("req-{}", self.next_id.fetch_add(1, Ordering::Relaxed));
        let message = encode_request(&id, method, payload, limit)?;
        if let Some(tx) = waiter {
            self.pending.lock().unwrap().insert(id.clone(), PendingReply { answer: tx, unsent: true });
        }
        if self.out.send(Outgoing::Request { id: id.clone(), message, connection, dispatched }).is_err() {
            self.pending.lock().unwrap().remove(&id);
            return Err(NotSubmitted("control connection closed".into()).into());
        }
        Ok(id)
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

fn encode_request(id: &str, method: &str, payload: Value, limit: usize) -> Result<Message, RequestTooLarge> {
    let text = json!({"type": "request", "id": id, "method": method, "payload": payload}).to_string();
    let bytes = text.len();
    if bytes > limit {
        return Err(RequestTooLarge { bytes, limit });
    }
    Ok(Message::text(text))
}

/// Runs one request over `handshake` without starting a reconnect supervisor
/// or event stream, closes the WebSocket cleanly, and returns either
/// `(ConnectionInfo, payload)` or a [`OneShotError`] distinguishing RPC errors
/// from connection/probe errors.
pub async fn one_shot_call_detailed(
    server: &str,
    name: &str,
    label: Option<&str>,
    method: &str,
    payload: Value,
    timeout: Duration,
) -> std::result::Result<(ConnectionInfo, Value), OneShotError> {
    if program_resume::is_details_request(method, &payload) {
        return Err(OneShotError::ProgramResumePrivate);
    }
    let deadline = Instant::now() + timeout;
    let label = label.map(str::trim).filter(|s| !s.is_empty());
    let (mut ws, welcome, _, _) =
        tokio::time::timeout_at(deadline, handshake(Endpoint::new(server), name, label, None, Role::App))
            .await
            .map_err(|_| OneShotError::Probe(ProbeError::TimedOut))?
            .map_err(OneShotError::from_handshake)?;
    let request = match encode_request("req-1", method, payload, welcome.info.max_message_bytes) {
        Ok(request) => request,
        Err(error) => {
            let _ = tokio::time::timeout_at(deadline.min(Instant::now() + Duration::from_millis(150)), ws.close(None))
                .await;
            return Err(OneShotError::TooLarge(error));
        }
    };
    tokio::time::timeout_at(deadline, ws.feed(request))
        .await
        .map_err(|_| OneShotError::Probe(ProbeError::TimedOut))?
        .map_err(|e| OneShotError::Probe(classify_established_probe_error(e)))?;
    let request = async {
        // Once the socket accepts the frame, even a failed flush may have sent it.
        let lost_reply = |e| OneShotError::Unanswered(classify_established_probe_error(e));
        ws.flush().await.map_err(lost_reply)?;
        loop {
            match ws.next().await {
                Some(Ok(Message::Text(t))) => {
                    let Ok(v) = serde_json::from_str::<Value>(t.as_str()) else { continue };
                    if v["type"].as_str() == Some("response") && v["id"].as_str() == Some("req-1") {
                        if let Some(err) = v.get("error").filter(|e| !e.is_null()) {
                            let RpcFailure { code, message, status } = RpcFailure::parse(err);
                            break Err(OneShotError::Rpc { code, message, status });
                        }
                        break Ok(v["payload"].clone());
                    }
                }
                Some(Ok(Message::Ping(p))) => {
                    if let Err(e) = ws.send(Message::Pong(p)).await {
                        break Err(lost_reply(e));
                    }
                }
                // The welcome already settled compatibility. A close here ends the read.
                Some(Ok(Message::Close(_))) | None => break Err(OneShotError::Unanswered(ProbeError::ConnectionLost)),
                Some(Ok(_)) => {}
                Some(Err(e)) => break Err(lost_reply(e)),
            }
        }
    };
    let outcome =
        tokio::time::timeout_at(deadline, request).await.unwrap_or(Err(OneShotError::Unanswered(ProbeError::TimedOut)));
    // Closing is best effort. It cannot change an answer we already received.
    let _ = tokio::time::timeout_at(deadline.min(Instant::now() + Duration::from_millis(150)), ws.close(None)).await;
    outcome.map(|payload| (welcome.info, payload))
}

fn classify_established_probe_error(error: tungstenite::Error) -> ProbeError {
    use std::io::ErrorKind;
    use tungstenite::{Error as WsError, error::ProtocolError};

    match error {
        WsError::ConnectionClosed
        | WsError::AlreadyClosed
        | WsError::Protocol(ProtocolError::ResetWithoutClosingHandshake) => ProbeError::ConnectionLost,
        WsError::Io(ref e)
            if matches!(
                e.kind(),
                ErrorKind::BrokenPipe
                    | ErrorKind::ConnectionAborted
                    | ErrorKind::ConnectionReset
                    | ErrorKind::NotConnected
                    | ErrorKind::UnexpectedEof
            ) =>
        {
            ProbeError::ConnectionLost
        }
        _ => classify_probe_error(&error.into()),
    }
}

/// Runs one request over `handshake` without starting a reconnect supervisor
/// or event stream, closes the WebSocket cleanly, and returns sanitized errors.
pub async fn one_shot_call(
    server: &str,
    name: &str,
    label: Option<&str>,
    method: &str,
    payload: Value,
    timeout: Duration,
) -> std::result::Result<Value, ProbeError> {
    one_shot_call_detailed(server, name, label, method, payload, timeout)
        .await
        .map(|(_, payload)| payload)
        .map_err(OneShotError::into_probe_error)
}

struct Welcome {
    info: ConnectionInfo,
    client_id: String,
    token: Option<String>,
    resumed: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    App,
    Observer,
}

/// The highest revision this client offers: `API_REVISION`, or the lab's
/// `REX_OX_API_REVISION` cap when it names a supported revision.
pub fn offered_max_revision() -> u64 {
    offered_revision(configured_cap().as_deref())
}

// Unit tests ignore the variable so a caller's lab setting can't change
// their handshakes; the integration probes still honour it.
#[cfg(not(test))]
fn configured_cap() -> Option<String> {
    std::env::var("REX_OX_API_REVISION").ok()
}

#[cfg(test)]
fn configured_cap() -> Option<String> {
    None
}

// Labs can exercise the floor without needing a server that tops out there.
fn offered_revision(cap: Option<&str>) -> u64 {
    cap.and_then(|value| value.parse().ok())
        .filter(|revision| (API_MIN_REVISION..=API_REVISION).contains(revision))
        .unwrap_or(API_REVISION)
}

async fn handshake(
    endpoint: Endpoint<'_>,
    name: &str,
    label: Option<&str>,
    token: Option<&str>,
    role: Role,
) -> Result<(Ws, Welcome, ConnectionPeer, Option<BareChoice>)> {
    handshake_at(endpoint, name, label, token, role, offered_max_revision()).await
}

async fn handshake_at(
    endpoint: Endpoint<'_>,
    name: &str,
    label: Option<&str>,
    token: Option<&str>,
    role: Role,
    offered_max: u64,
) -> Result<(Ws, Welcome, ConnectionPeer, Option<BareChoice>)> {
    let (mut ws, peer) = endpoint.open("/api/control", CONTROL_SUBPROTOCOL).await?;
    let bare_choice = peer.bare_choice;
    let mut client = json!({
        "kind": match role { Role::App => "app", Role::Observer => "other" },
        "platform": "linux",
        "name": name,
        "version": env!("CARGO_PKG_VERSION"),
    });
    if let Some(label) = label.map(str::trim).filter(|s| !s.is_empty()) {
        client["label"] = label.into();
    }
    let mut hello = json!({
        "type": "hello",
        "api_min_revision": API_MIN_REVISION,
        "api_revision": offered_max,
        "client": client,
    });
    if let Some(token) = token {
        hello["reconnect_token"] = token.into();
    }
    ws.send(Message::text(hello.to_string())).await?;
    let welcome = tokio::time::timeout(WELCOME_TIMEOUT, async {
        loop {
            match ws.next().await.ok_or(ClosedBeforeWelcome(None))?? {
                Message::Text(t) => return parse_welcome(t.as_str(), offered_max),
                Message::Close(f) => {
                    if let Some(err) = incompatible_close(f.as_ref(), offered_max) {
                        return Err(err.into());
                    }
                    return Err(ClosedBeforeWelcome(Some(f.map_or(1005, |f| u16::from(f.code)))).into());
                }
                Message::Binary(_) => {
                    return Err(CompatibilityError::new("expected a JSON welcome", offered_max).into());
                }
                _ => {}
            }
        }
    })
    .await
    .with_context(|| format!("no Rex welcome within {}s", WELCOME_TIMEOUT.as_secs()))??;
    static NEXT_ATTACHMENT: AtomicU64 = AtomicU64::new(1);
    let ssh_attachment = peer
        .ssh_forward
        .map(|socket| SshAttachment { socket, generation: NEXT_ATTACHMENT.fetch_add(1, Ordering::Relaxed) });
    let peer = ConnectionPeer {
        client_id: welcome.client_id.clone(),
        server_client_since: 1,
        client_since: 1,
        ssh_attachment,
        local_pid: peer.local_pid,
        local_socket: peer.local_socket,
    };
    Ok((ws, welcome, peer, bare_choice))
}

fn parse_welcome(text: &str, offered_max: u64) -> Result<Welcome> {
    // Never print the full welcome: it may contain a reconnect token.
    let welcome: Value =
        serde_json::from_str(text).map_err(|_| CompatibilityError::new("invalid JSON welcome", offered_max))?;
    if welcome["type"] != "welcome" || welcome["protocol"] != CONTROL_SUBPROTOCOL {
        return Err(CompatibilityError::new("expected a rex.control.v1 welcome", offered_max).into());
    }
    let revision_field = |key: &str, default| {
        welcome
            .get(key)
            .map_or(default, Value::as_u64)
            .ok_or_else(|| CompatibilityError::new(format!("invalid {key} in the server welcome"), offered_max))
    };
    let revision = revision_field("api_revision", None)?;
    // An omitted lower bound means r0.
    let server_min_revision = revision_field("api_min_revision", Some(0))?;
    // With no advertised maximum, validate the selected revision against the offer.
    let server_range_reported = welcome.get("api_server_revision").is_some();
    let server_max_revision = revision_field("api_server_revision", Some(revision))?;
    let max_message_bytes = welcome["limits"]["max_message_bytes"]
        .as_u64()
        .map_or(MIN_MESSAGE_LIMIT, |n| usize::try_from(n).unwrap_or(usize::MAX));
    let lowest = API_MIN_REVISION.max(server_min_revision);
    let highest = offered_max.min(server_max_revision);
    if lowest > highest || revision != highest {
        let reason = if server_range_reported {
            format!("server advertises r{server_min_revision}–r{server_max_revision} and selected r{revision}")
        } else {
            format!("server selected r{revision} without advertising its revision range")
        };
        let mut error = CompatibilityError::new(reason, offered_max);
        if server_range_reported && (server_min_revision..=server_max_revision).contains(&revision) {
            error = error.with_server_range(server_min_revision, server_max_revision);
        }
        return Err(error.into());
    }
    Ok(Welcome {
        info: ConnectionInfo {
            revision,
            server_min_revision,
            server_max_revision,
            server_range_reported,
            max_message_bytes,
        },
        client_id: welcome["client"]["id"].as_str().unwrap_or_default().to_owned(),
        token: welcome["client"]["reconnect_token"].as_str().map(str::to_owned),
        resumed: welcome["client"]["resumed"].as_bool().unwrap_or(false),
    })
}

/// Only an explicit compatibility refusal is permanent during HELLO. A
/// policy close can mean other things (for example, the event backlog).
fn incompatible_close(frame: Option<&CloseFrame>, offered_max: u64) -> Option<CompatibilityError> {
    let f = frame?;
    if !matches!(u16::from(f.code), 1002 | 1008) {
        return None;
    }
    let reason = f.reason.to_ascii_lowercase();
    if !reason.starts_with("no common api revision") && !reason.starts_with("no shared api revision") {
        return None;
    }
    // Only include the numbers from a recognized range, never arbitrary peer text.
    let range = reason
        .strip_prefix("no common api revision: server speaks ")
        .and_then(|tail| tail.split_once(',').map(|(range, _)| range))
        .and_then(|range| range.split_once(" to "))
        .and_then(|(lo, hi)| Some((lo.parse::<u64>().ok()?, hi.parse::<u64>().ok()?)));
    Some(match range {
        Some((lo, hi)) => {
            CompatibilityError::new(format!("no common revision; the server supports r{lo}–r{hi}"), offered_max)
                .with_server_range(lo, hi)
        }
        None => CompatibilityError::new("the server reports no common API revision", offered_max),
    })
}

fn describe(frame: Option<&CloseFrame>) -> String {
    match frame {
        Some(f) if !f.reason.is_empty() => format!("{} ({})", f.reason, u16::from(f.code)),
        Some(f) => format!("status {}", u16::from(f.code)),
        None => "no close status".into(),
    }
}

enum Ended {
    /// This side closed the connection.
    Closed,
    /// The connection broke, or the server closed it in a way that asks for
    /// a reconnect.
    Dropped(String),
    /// The server closed the connection for a reason a reconnect won't fix.
    Final(String),
}

fn classify_close(frame: Option<&CloseFrame>) -> Ended {
    let why = describe(frame);
    match frame.map(|f| u16::from(f.code)) {
        // Going away covers a keepalive timeout and a server shutting down
        // for a restart; 1008 here is a backlog of events, read again after
        // reconnecting; the rest are server-side trouble worth retrying.
        None | Some(1001 | 1006 | 1008 | 1011 | 1012 | 1013) => Ended::Dropped(why),
        Some(_) => Ended::Final(why),
    }
}

struct Supervisor {
    role: Role,
    endpoint: Arc<AttachedEndpoint>,
    name: String,
    label: Option<String>,
    token: Option<String>,
    info: watch::Sender<ConnectionInfo>,
    peer: watch::Sender<(u64, ConnectionPeer)>,
    out: mpsc::UnboundedReceiver<Outgoing>,
    pending: Pending,
    events: mpsc::UnboundedSender<Event>,
    up: watch::Sender<bool>,
    connections: Arc<AtomicU64>,
    program_resume: program_resume::Model,
}

impl Drop for Supervisor {
    fn drop(&mut self) {
        self.up.send_if_modified(std::mem::take);
        self.program_resume.retire();
    }
}

impl Supervisor {
    async fn run(mut self, mut ws: Ws) {
        loop {
            let ended = self.serve(ws).await;
            self.up.send_replace(false);
            self.program_resume.disconnect();
            // Responses to requests in flight are lost with the connection.
            for (_, pending) in self.pending.lock().unwrap().drain() {
                pending.disconnect();
            }
            let why = match ended {
                Ended::Closed => return,
                Ended::Final(why) => {
                    let _ = self.events.send(Event::Gone(format!("the Rex server closed the connection: {why}")));
                    return;
                }
                Ended::Dropped(why) => why,
            };
            if self.role == Role::App && self.peer.borrow().1.client_id.is_empty() && self.token.is_none() {
                // A connection without an identity cannot resume its attachments.
                let _ = self.events.send(Event::Gone("Lost the connection to Rex. Open the session again.".into()));
                return;
            }
            let _ = self.events.send(Event::Lost(why));
            if self.role == Role::Observer {
                return;
            }
            match self.reconnect().await {
                Some(next) => ws = next,
                None => return,
            }
        }
    }

    async fn serve(&mut self, ws: Ws) -> Ended {
        let connection = self.connections.load(Ordering::Acquire);
        let (mut sink, mut stream) = ws.split();
        let mut ping = tokio::time::interval_at(Instant::now() + PING_EVERY, PING_EVERY);
        let mut heard = Instant::now();
        loop {
            tokio::select! {
                m = self.out.recv() => match m {
                    None | Some(Outgoing::Close) => {
                        let _ = sink.send(Message::Close(None)).await;
                        return Ended::Closed;
                    }
                    Some(Outgoing::Request { id, message, connection: expected, dispatched }) => {
                        // The byte limit was checked for this generation, which can change before dispatch.
                        if expected != connection {
                            if let Some(pending) = self.pending.lock().unwrap().remove(&id) {
                                pending.disconnect();
                            }
                        } else {
                            if let Some(pending) = self.pending.lock().unwrap().get_mut(&id) {
                                pending.unsent = false;
                            }
                            if let Err(e) = sink.send(message).await {
                                return Ended::Dropped(e.to_string());
                            }
                            if let Some(receipt) = dispatched {
                                let _ = receipt.send(());
                            }
                        }
                    }
                },
                m = stream.next() => match m {
                    Some(Ok(Message::Text(t))) => {
                        heard = Instant::now();
                        self.dispatch(connection, t.as_str());
                    }
                    Some(Ok(Message::Close(f))) => return classify_close(f.as_ref()),
                    Some(Ok(_)) => heard = Instant::now(),
                    Some(Err(e)) => return Ended::Dropped(e.to_string()),
                    None => return Ended::Dropped("the connection closed".into()),
                },
                _ = ping.tick() => {
                    // After a laptop sleeps, this is the first thing to run,
                    // and the silence spans the whole sleep.
                    if heard.elapsed() > SILENT_LIMIT {
                        return Ended::Dropped("the server stopped answering".into());
                    }
                    if let Err(e) = sink.send(Message::Ping(Default::default())).await {
                        return Ended::Dropped(e.to_string());
                    }
                }
            }
        }
    }

    fn dispatch(&self, connection: u64, text: &str) {
        let Ok(mut v) = serde_json::from_str::<Value>(text) else { return };
        match v["type"].as_str() {
            Some("response") => {
                let id = v["id"].as_str().unwrap_or_default();
                let waiter = self.pending.lock().unwrap().remove(id);
                if let Some(w) = waiter {
                    let error = v.get("error").filter(|e| !e.is_null());
                    match w.answer {
                        PendingAnswer::Generic(sender) => {
                            let reply = match error {
                                Some(err) => Err(RpcFailure::parse(err).into()),
                                None => {
                                    let mut payload = v["payload"].take();
                                    crate::block_view::stamp_rows(&mut payload, self.info.borrow().revision);
                                    Ok((payload, v["seq"].as_u64().unwrap_or(0)))
                                }
                            };
                            let _ = sender.send(reply);
                        }
                        PendingAnswer::ProgramResume { revision, sender } => {
                            let reply = match error {
                                Some(err) if is_missing_method_code(err["code"].as_str()) => {
                                    ProgramResumeAnswer::MethodUnavailable
                                }
                                Some(_) => ProgramResumeAnswer::Unavailable,
                                None => program_resume::Details::decode(&v["payload"], revision)
                                    .map_or(ProgramResumeAnswer::Unavailable, ProgramResumeAnswer::Details),
                            };
                            drop(v);
                            let _ = sender.send(reply);
                        }
                    }
                }
            }
            Some("event") => {
                let seq = v["seq"].as_u64();
                let mut event = v["payload"].take();
                crate::block_view::stamp_rows(&mut event, self.info.borrow().revision);
                // Project at the shared ingress, before active-session and
                // observer handling can diverge. Views and terminal bytes do
                // not carry this state, even during attach or reconnect.
                if !self.program_resume.observe(connection, seq, &event) {
                    let _ = self.events.send(Event::Server {
                        connection,
                        seq: seq.unwrap_or(0),
                        event,
                        received_at: std::time::Instant::now(),
                    });
                }
            }
            _ => {}
        }
    }

    /// Connects again until it works. `None` means stop: this side closed,
    /// or a local server is gone.
    async fn reconnect(&mut self) -> Option<Ws> {
        let local = server::is_local(&self.endpoint.address);
        let started = Instant::now();
        let mut attempt = 0;
        loop {
            let wake = Instant::now() + backoff(attempt);
            let reconnect = async {
                tokio::time::sleep_until(wake).await;
                let endpoint = self.endpoint.dial();
                handshake(endpoint, &self.name, self.label.as_deref(), self.token.as_deref(), self.role).await
            };
            let closing = async {
                // Requests sent just before the loss cannot cross into the new connection.
                while let Some(Outgoing::Request { id, .. }) = self.out.recv().await {
                    if let Some(pending) = self.pending.lock().unwrap().remove(&id) {
                        pending.disconnect();
                    }
                }
            };
            let result = tokio::select! {
                biased;
                _ = closing => return None,
                result = reconnect => result,
            };
            match result {
                Ok((ws, welcome, mut peer, _)) => {
                    let connection = self.connections.fetch_add(1, Ordering::AcqRel) + 1;
                    {
                        let (_, previous) = &*self.peer.borrow();
                        let resumed =
                            welcome.resumed && !peer.client_id.is_empty() && previous.client_id == peer.client_id;
                        peer.server_client_since = if resumed { previous.server_client_since } else { connection };
                        let changed_pid = previous.local_pid.zip(peer.local_pid).is_some_and(|(a, b)| a != b);
                        peer.client_since = if resumed && self.token.is_some() && !changed_pid {
                            previous.client_since
                        } else {
                            connection
                        };
                    }
                    // Each welcome's token replaces the last, which stops working.
                    self.token = welcome.token;
                    self.info.send_replace(welcome.info);
                    self.peer.send_replace((connection, peer));
                    self.program_resume.connect(connection, welcome.info.revision);
                    let _ = self.up.send(true);
                    let _ = self.events.send(Event::Back { resumed: welcome.resumed, connection });
                    return Some(ws);
                }
                Err(e) if e.is::<CompatibilityError>() => {
                    let _ = self.events.send(Event::Gone(e.to_string()));
                    return None;
                }
                Err(e) if local && started.elapsed() > LOCAL_GIVE_UP => {
                    let _ = self.events.send(Event::Gone(format!("lost the Rex server: {e:#}")));
                    return None;
                }
                Err(_) => attempt += 1,
            }
        }
    }
}

fn backoff(attempt: u32) -> Duration {
    Duration::from_millis(250 << attempt.min(5)).min(Duration::from_secs(5))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use anyhow::anyhow;
    use tokio_tungstenite::tungstenite::{
        handshake::server::{ErrorResponse, Request, Response},
        protocol::frame::coding::CloseCode,
    };

    pub(crate) fn install_test_ssh_attachment(ctl: &mut Control, socket: PathBuf) {
        let peer = ConnectionPeer {
            client_id: ctl.client_id.clone(),
            server_client_since: ctl.connection(),
            client_since: ctl.connection(),
            ssh_attachment: Some(SshAttachment { socket, generation: 1 }),
            local_pid: None,
            local_socket: None,
        };
        ctl.peer = watch::channel((ctl.connection(), peer)).1;
    }

    fn frame(code: u16, reason: &str) -> CloseFrame {
        CloseFrame { code: CloseCode::from(code), reason: reason.into() }
    }

    #[test]
    fn close_codes_pick_reconnect_or_stop() {
        assert!(matches!(classify_close(None), Ended::Dropped(_)));
        assert!(matches!(classify_close(Some(&frame(1001, "keepalive timeout"))), Ended::Dropped(_)));
        assert!(matches!(classify_close(Some(&frame(1008, "event backlog exceeded"))), Ended::Dropped(_)));
        assert!(matches!(classify_close(Some(&frame(1002, "no shared api revision"))), Ended::Final(_)));
        assert!(matches!(classify_close(Some(&frame(1000, ""))), Ended::Final(_)));
    }

    pub(crate) fn welcome(revision: u64, min: u64, max: u64, token: &str, resumed: bool) -> Value {
        json!({
            "type": "welcome", "protocol": CONTROL_SUBPROTOCOL,
            "api_revision": revision, "api_min_revision": min, "api_server_revision": max,
            "client": {"id": "fixture", "reconnect_token": token, "resumed": resumed},
            "limits": {"max_message_bytes": 1_048_576},
            "extra_field": true,
        })
    }

    const MINIMAL_WELCOME: &str =
        r#"{"type":"welcome","protocol":"rex.control.v1","api_revision":24,"limits":{"max_message_bytes":65536}}"#;

    #[tokio::test]
    async fn minimal_welcome_connects_both_clients() {
        use crate::session::{self, HostTarget};
        let view = json!({"session_id":"s", "revision":1, "windows":[]});
        for name in ["rex-tui", "rex-gui"] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let endpoint = format!("http://{}", listener.local_addr().unwrap());
            let attach_view = view.clone();
            let peer = tokio::spawn(async move {
                let (stream, _) = listener.accept().await.unwrap();
                let mut ws = tokio_tungstenite::accept_hdr_async(stream, select_protocol).await.unwrap();
                let hello = next_request(&mut ws).await;
                assert_eq!(hello["client"]["name"], name);
                assert!(hello.get("reconnect_token").is_none());
                ws.send(Message::text(MINIMAL_WELCOME)).await.unwrap();
                let bootstrap = next_request(&mut ws).await;
                assert_eq!(bootstrap["method"], "session.bootstrap");
                assert_eq!(bootstrap["payload"]["attach_session_ids"], json!([]));
                answer(&mut ws, &bootstrap, json!({"attach_all":{"sessions":[{"session_id":"s", "label":"Fixture"}]}}))
                    .await;
                let attach = next_request(&mut ws).await;
                assert_eq!(attach["method"], "session.attach");
                assert_eq!(attach["payload"]["session_id"], "s");
                answer(&mut ws, &attach, json!({"view":attach_view})).await;
                let key = next_request(&mut ws).await;
                assert_eq!(key["method"], "client.key");
                assert_eq!(key["payload"]["block_id"], "b", "the server cannot route by client focus");
                assert_eq!(key["payload"]["key"]["key"], "arrow_down");
                answer(&mut ws, &key, json!({"handled":true})).await;
                if name == "rex-gui" {
                    let details = next_request(&mut ws).await;
                    assert_eq!(details["method"], "com.superlogical.terminal.program_resume_records");
                    ws.send(Message::text(
                        json!({"type":"response", "id":details["id"], "error":{"code":"method_not_found"}}).to_string(),
                    ))
                    .await
                    .unwrap();
                }
                let detach = next_request(&mut ws).await;
                assert_eq!(detach["method"], "session.detach");
                assert_eq!(detach["payload"]["session_id"], "s");
                answer(&mut ws, &detach, json!({})).await;
            });
            let (ctl, mut events, attached) = if name == "rex-tui" {
                let (ctl, events) = Control::connect(&endpoint).await.unwrap();
                let (rows, _) = session::bootstrap(&ctl).await.unwrap();
                let attached = session::attach(&ctl, &rows[0].id).await.unwrap();
                (ctl, events, attached)
            } else {
                let host = session::connect_host_target(
                    &endpoint,
                    name,
                    Some("fixture"),
                    HostTarget::Default,
                    Duration::from_secs(3),
                )
                .await
                .unwrap();
                (host.ctl, host.events, host.view)
            };
            assert_eq!(attached, view);
            assert_eq!(
                ctl.connection_info().unwrap(),
                ConnectionInfo {
                    revision: 24,
                    server_min_revision: 0,
                    server_max_revision: 24,
                    server_range_reported: false,
                    max_message_bytes: 65_536
                }
            );
            assert!(ctl.client_on_connection(ctl.connection()).is_none());
            let input = crate::input::TerminalInput::new(ctl.clone(), tokio::runtime::Handle::current(), |_| {});
            let key = crate::keys::RexKey::named("arrow_down").to_json();
            if name == "rex-gui" {
                input.physical_key(
                    "s",
                    "b",
                    key,
                    &[],
                    crate::input::PhysicalKey { code: 116, pair_release: false },
                    false,
                );
            } else {
                input.key("s", Some("b"), key, &[]);
            }
            if name == "rex-gui" {
                assert!(ctl.request_program_resume(1, "s", "b").unwrap().await.is_none());
                assert!(ctl.program_resume_details_refused(1));
                assert!(ctl.request_program_resume(1, "s", "b").is_none());
            }
            assert_eq!(ctl.call("session.detach", json!({"session_id":"s"})).await.unwrap(), json!({}));
            peer.await.unwrap();
            assert!(matches!(events.recv().await, Some(Event::Gone(_))));
            assert!(events.recv().await.is_none());
            assert_eq!(ctl.connection(), 1);
        }
    }

    #[test]
    fn minimal_welcome_validates_the_selection_and_present_bounds() {
        let welcome = parse_welcome(MINIMAL_WELCOME, 27).unwrap();
        assert!(welcome.token.is_none());
        assert!(!welcome.resumed);
        assert!(parse_welcome(MINIMAL_WELCOME, 23).is_err());
        for (field, value) in [
            ("api_revision", json!(19)),
            ("api_revision", json!("24")),
            ("api_min_revision", json!(25)),
            ("api_server_revision", Value::Null),
            ("api_server_revision", json!("24")),
            ("api_server_revision", json!(25)),
        ] {
            let mut welcome: Value = serde_json::from_str(MINIMAL_WELCOME).unwrap();
            welcome[field] = value;
            assert!(parse_welcome(&welcome.to_string(), API_REVISION).is_err(), "{field}");
        }
    }

    #[test]
    fn welcome_validates_the_selected_revision_and_hides_peer_payloads() {
        let above = API_REVISION + 1;
        let mut w = welcome(API_REVISION, 0, above, "secret-fixture", false);
        w.as_object_mut().unwrap().remove("api_min_revision");
        assert_eq!(
            parse_welcome(&w.to_string(), API_REVISION).unwrap().info,
            ConnectionInfo {
                revision: API_REVISION,
                server_min_revision: 0,
                server_max_revision: above,
                server_range_reported: true,
                max_message_bytes: 1_048_576
            }
        );
        for (selection, min, max) in [
            (20, 0, 20),
            (21, 0, 21),
            (22, 0, 22),
            (23, 0, 23),
            (24, 10, 24),
            (25, 10, 25),
            (26, 10, 26),
            (27, 0, 27),
            (28, 0, 28),
            (29, 0, 29),
            (API_REVISION, 10, above),
        ] {
            assert_eq!(
                parse_welcome(&welcome(selection, min, max, "token", false).to_string(), API_REVISION)
                    .unwrap()
                    .info
                    .revision,
                selection
            );
        }
        for mut w in [
            welcome(19, 0, 20, "secret-fixture", false),
            welcome(above, 0, above, "secret-fixture", false),
            welcome(20, 0, 21, "secret-fixture", false),
            welcome(20, 21, 22, "secret-fixture", false),
            welcome(20, 21, 19, "secret-fixture", false),
            welcome(20, 0, 19, "secret-fixture", false),
            welcome(0, 0, 0, "secret-fixture", false),
        ] {
            let err = parse_welcome(&w.to_string(), API_REVISION).err().unwrap();
            assert!(err.is::<CompatibilityError>());
            assert!(!err.to_string().contains("secret-fixture"));
            w["api_revision"] = json!("invalid");
            assert!(parse_welcome(&w.to_string(), API_REVISION).err().unwrap().is::<CompatibilityError>());
        }
        assert!(parse_welcome(r#"{"type":"welcome","protocol":"rex.control.v1"}"#, API_REVISION).is_err());
        let mut w = welcome(20, 0, 20, "secret-fixture", false);
        w["protocol"] = "unexpected".into();
        assert!(!parse_welcome(&w.to_string(), API_REVISION).err().unwrap().to_string().contains("secret-fixture"));
    }

    #[test]
    fn stable_server_selects_only_the_highest_qualified_revision() {
        for (cap, selected) in [
            (None, 31),
            (Some("31"), 31),
            (Some("30"), 30),
            (Some("29"), 29),
            (Some("28"), 28),
            (Some("27"), 27),
            (Some("20"), 20),
        ] {
            let offer = offered_revision(cap);
            let w = welcome(selected, 0, 31, "fixture", false);
            assert_eq!(parse_welcome(&w.to_string(), offer).unwrap().info.revision, selected, "cap {cap:?}");
        }
        for cap in ["32", "39", "41", "47", "52", "55"] {
            let stable = welcome(31, 0, 31, "fixture", false);
            assert_eq!(parse_welcome(&stable.to_string(), offered_revision(Some(cap))).unwrap().info.revision, 31);
        }

        let older = welcome(27, 0, 27, "fixture", false);
        let info = parse_welcome(&older.to_string(), offered_revision(None)).unwrap().info;
        assert_eq!((info.revision, info.server_min_revision, info.server_max_revision), (27, 0, 27));
    }

    #[test]
    fn newer_servers_select_the_highest_qualified_revision() {
        for (server_max, cap, selected) in [
            (60, None, 55),
            (56, None, 55),
            (55, None, 55),
            (55, Some("54"), 54),
            (55, Some("53"), 53),
            (55, Some("52"), 52),
            (53, None, 53),
            (52, None, 52),
            (52, Some("51"), 51),
            (52, Some("48"), 48),
            (52, Some("47"), 47),
            (50, None, 50),
            (48, None, 48),
            (47, None, 47),
            (47, Some("46"), 46),
            (47, Some("42"), 42),
            (47, Some("41"), 41),
            (41, None, 41),
            (40, None, 40),
            (39, None, 39),
            (37, None, 37),
            (41, Some("40"), 40),
            (41, Some("39"), 39),
            (39, Some("33"), 33),
            (39, Some("32"), 32),
            (39, Some("31"), 31),
            (39, Some("20"), 20),
        ] {
            let offer = offered_revision(cap);
            assert_eq!(offer, cap.map_or(API_REVISION, |cap| cap.parse().unwrap()));
            let w = welcome(selected, 0, server_max, "fixture", false);
            assert_eq!(parse_welcome(&w.to_string(), offer).unwrap().info.revision, selected, "cap {cap:?}");
        }
        for cap in ["19", "56", "1000", "invalid"] {
            assert_eq!(offered_revision(Some(cap)), 55);
        }
        let wrong = welcome(56, 0, 56, "fixture", false);
        assert!(parse_welcome(&wrong.to_string(), offered_revision(None)).err().unwrap().is::<CompatibilityError>());
        let below = welcome(54, 0, 56, "fixture", false);
        assert!(parse_welcome(&below.to_string(), offered_revision(None)).err().unwrap().is::<CompatibilityError>());
    }

    #[test]
    fn only_an_in_range_cap_changes_the_offer() {
        assert_eq!(offered_revision(Some("20")), 20);
        assert_eq!(offered_revision(Some("23")), 23);
        assert_eq!(offered_revision(Some(&API_REVISION.to_string())), API_REVISION);
        for cap in [None, Some("19"), Some("-20"), Some("not a revision"), Some(&(API_REVISION + 1).to_string())] {
            assert_eq!(offered_revision(cap), API_REVISION);
        }
    }

    #[test]
    fn welcome_checks_the_actual_offer_when_capped() {
        let at_floor = welcome(20, 0, API_REVISION, "fixture", false);
        assert_eq!(parse_welcome(&at_floor.to_string(), 20).unwrap().info.revision, 20);
        let above_cap = welcome(API_REVISION, 0, API_REVISION, "fixture", false);
        let err = parse_welcome(&above_cap.to_string(), 20).err().unwrap();
        assert!(err.is::<CompatibilityError>());
        assert_eq!(unqualified_server_range(&err), None);
        assert_eq!(unqualified_server_revision(&err), None);
        let message = err.to_string();
        assert!(message.contains("offers r20–r20"));
        assert!(message.contains("Remove the REX_OX_API_REVISION cap"));
    }

    #[test]
    fn a_capped_client_blames_the_server_when_it_is_below_the_floor() {
        let err = parse_welcome(&welcome(19, 19, 19, "fixture", false).to_string(), 20).err().unwrap();
        assert_eq!(unqualified_server_range(&err), Some((19, 19)));
        assert_eq!(unqualified_server_revision(&err), Some(19));
        let message = err.to_string();
        assert!(!message.contains("REX_OX_API_REVISION"), "{message}");
        assert!(message.contains("Use a compatible Rex client or server build"));
    }

    #[test]
    fn r19_only_welcome_reports_a_server_below_the_floor() {
        let err = parse_welcome(&welcome(19, 19, 19, "fixture", false).to_string(), API_REVISION).err().unwrap();
        assert_eq!(unqualified_server_revision(&err), Some(19));
        let message = err.to_string();
        assert!(message.contains("server advertises r19–r19 and selected r19"));
        assert!(message.contains("supports r20–r55"));
        assert!(message.contains("Use a compatible Rex client or server build"));
    }

    #[test]
    fn welcome_keeps_the_message_limit_the_server_states() {
        let mut w = welcome(20, 0, 20, "token", false);
        w["limits"]["max_message_bytes"] = 70_000.into();
        assert_eq!(parse_welcome(&w.to_string(), API_REVISION).unwrap().info.max_message_bytes, 70_000);
        w.as_object_mut().unwrap().remove("limits");
        assert_eq!(parse_welcome(&w.to_string(), API_REVISION).unwrap().info.max_message_bytes, MIN_MESSAGE_LIMIT);
    }

    #[test]
    fn compatibility_close_is_distinct_from_backlog_and_reports_the_numeric_range() {
        let (min, max) = (API_REVISION + 1, API_REVISION + 2);
        let f = frame(1008, &format!("no common API revision: server speaks {min} to {max}, fixture secret"));
        let reason = incompatible_close(Some(&f), API_REVISION).unwrap().to_string();
        assert!(reason.contains(&format!("r{min}–r{max}")));
        assert!(reason.contains(&format!("r{API_MIN_REVISION}–r{API_REVISION}")));
        assert!(!reason.contains("fixture secret"));
        assert!(incompatible_close(Some(&frame(1008, "event backlog exceeded")), API_REVISION).is_none());
        assert!(incompatible_close(Some(&frame(1002, "no shared api revision")), API_REVISION).is_some());

        let only_r24 = frame(1008, "no common API revision: server speaks 24 to 24, client range is lower");
        let error = anyhow!(incompatible_close(Some(&only_r24), 20).unwrap());
        assert_eq!(unqualified_server_range(&error), None);
        let message = error.to_string();
        assert!(message.contains("server supports r24–r24"));
        assert!(message.contains("offers r20–r20"));
        assert!(message.contains("Remove the REX_OX_API_REVISION cap"));
    }

    #[test]
    fn observed_compatibility_closes_keep_both_server_bounds() {
        for max in [19, 9] {
            let close = frame(
                1008,
                &format!("no common API revision: server speaks 0 to {max}, client needs 20 to 27; update the server"),
            );
            let err = anyhow!(incompatible_close(Some(&close), API_REVISION).unwrap()).context("handshake");
            assert_eq!(unqualified_server_range(&err), Some((0, max)));
            assert_eq!(unqualified_server_revision(&err), Some(max));
        }
    }

    #[test]
    fn only_a_valid_server_range_below_the_floor_proves_the_server_is_old() {
        let below = API_MIN_REVISION - 1;
        let above = API_REVISION + 1;
        for (min, max, expected) in [(0, below, Some((0, below))), (above, above, None), (above, below, None)] {
            let rejected =
                parse_welcome(&welcome(max, min, max, "fixture", false).to_string(), API_REVISION).err().unwrap();
            assert_eq!(unqualified_server_range(&rejected.context("handshake")), expected);
        }
        for reason in [
            "no shared API revision",
            "no common API revision: server speaks unknown to 9, client needs more",
            "no common API revision: server speaks 19 to 9, client needs more",
            "no common API revision: server speaks 26 to 30, client needs more",
        ] {
            let err = incompatible_close(Some(&frame(1008, reason)), API_REVISION).unwrap().into();
            assert_eq!(unqualified_server_range(&err), None);
        }
        let contradictory =
            parse_welcome(&welcome(API_REVISION, 0, below, "fixture", false).to_string(), API_REVISION).err().unwrap();
        assert_eq!(unqualified_server_range(&contradictory), None);

        for key in ["api_revision", "api_server_revision"] {
            let mut malformed = welcome(0, 0, 0, "fixture", false);
            malformed.as_object_mut().unwrap().remove(key);
            let err = parse_welcome(&malformed.to_string(), API_REVISION).err().unwrap();
            assert_eq!(unqualified_server_range(&err), None);
            malformed[key] = "invalid".into();
            let err = parse_welcome(&malformed.to_string(), API_REVISION).err().unwrap();
            assert_eq!(unqualified_server_range(&err), None);
        }
    }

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

    // Tungstenite fixes the callback's error type even when it cannot fail.
    #[allow(clippy::result_large_err)]
    pub(crate) fn select_protocol(_: &Request, mut response: Response) -> std::result::Result<Response, ErrorResponse> {
        response.headers_mut().insert("Sec-WebSocket-Protocol", CONTROL_SUBPROTOCOL.parse().unwrap());
        Ok(response)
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
            let version =
                Control::with_passive_probe(&endpoint, "fixture", crate::session::server_version).await.unwrap();
            assert_eq!(version.rex_version, "fixture");
            peer.await.unwrap();
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn block_rows_are_stamped_only_for_servers_that_report_their_interfaces() {
        let view = || {
            json!({"session_id": "s", "revision": 1, "windows": [{"window_id": "w", "layers": [{"kind": "tiled", "blocks": [
                {"block_id": "new", "flavor": "org.example.pane", "ui": ["terminal"]},
                {"block_id": "shell", "flavor": "com.superlogical.terminal.shell"},
            ]}]}]})
        };
        for revision in [41, 47] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let endpoint = format!("http://{}", listener.local_addr().unwrap());
            let peer = tokio::spawn(async move {
                let mut ws = accept_revision(&listener, revision, revision).await;
                let request = next_request(&mut ws).await;
                answer(&mut ws, &request, view()).await;
                let created = json!({"type": "event", "seq": 1, "payload": {"type": "session_event", "payload": {
                    "session_id": "s", "event": {"type": "block_created", "payload": {
                        "block_id": "late", "flavor": "com.superlogical.terminal.shell"
                    }}
                }}});
                ws.send(Message::text(created.to_string())).await.unwrap();
                until_closed(ws).await;
            });
            let (ctl, mut events) = Control::connect(&endpoint).await.unwrap();
            let reply = ctl.call("session.view", json!({"session_id": "s"})).await.unwrap();
            let terminals: Vec<_> = crate::session::blocks(&reply)
                .filter(|row| crate::session::is_terminal(row))
                .map(|row| row["block_id"].as_str().unwrap())
                .collect();
            // Below r47 the flavor decides. At r47 only what `ui` lists is a terminal.
            assert_eq!(terminals, if revision == 47 { vec!["new"] } else { vec!["shell"] }, "r{revision}");
            let Some(Event::Server { event, .. }) = events.recv().await else { panic!("no event") };
            let row = &event["payload"]["event"]["payload"];
            assert_eq!(crate::session::is_terminal(row), revision < 47, "r{revision} block_created");
            ctl.close();
            peer.await.unwrap();
        }
    }

    #[tokio::test]
    async fn host_drag_and_drop_members_leave_rows_and_block_created_unchanged() {
        let rows = |members: bool| {
            let mut rows = json!([
                {"block_id": "near", "flavor": "com.superlogical.terminal.shell", "ui": ["terminal"]},
                {"block_id": "far", "flavor": "com.superlogical.terminal.shell", "ui": ["terminal"]},
                {"block_id": "browser", "flavor": "com.superlogical.fs.browser", "ui": ["terminal"]},
                {"block_id": "canvas", "flavor": "org.example.pane", "ui": ["example-canvas"]},
            ]);
            if members {
                for row in rows.as_array_mut().unwrap().iter_mut().take(3) {
                    row["drop"] = json!(["file", "directory"]);
                }
                rows[1]["host"] = json!("host:00000000-0000-4000-8000-000000000001");
                rows[2]["drag"] = json!(true);
                rows[3]["drag"] = json!(false);
                rows[3]["drop"] = Value::Null;
            }
            rows
        };
        let mut seen = Vec::new();
        for members in [false, true] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let endpoint = format!("http://{}", listener.local_addr().unwrap());
            let peer = tokio::spawn(async move {
                let mut ws = accept_revision(&listener, 55, 55).await;
                let request = next_request(&mut ws).await;
                let view = json!({"session_id": "s", "revision": 1, "windows": [
                    {"window_id": "w", "layers": [{"kind": "tiled", "blocks": rows(members)}]}
                ]});
                answer(&mut ws, &request, view).await;
                let mut late = rows(members)[1].clone();
                late["block_id"] = json!("late");
                let created = json!({"type": "event", "seq": 1, "payload": {"type": "session_event", "payload": {
                    "session_id": "s", "event": {"type": "block_created", "payload": late}
                }}});
                ws.send(Message::text(created.to_string())).await.unwrap();
                until_closed(ws).await;
            });
            let (ctl, mut events) = Control::connect(&endpoint).await.unwrap();
            assert_eq!(ctl.connection_info().unwrap().revision, 55);
            let reply = ctl.call("session.view", json!({"session_id": "s"})).await.unwrap();
            let shown: Vec<_> = crate::session::blocks(&reply)
                .map(|row| (row["block_id"].as_str().unwrap().to_owned(), crate::block_view::Interface::of_row(row)))
                .collect();
            let Some(Event::Server { event, .. }) = events.recv().await else { panic!("no event") };
            let created = crate::block_view::Interface::of_row(&event["payload"]["event"]["payload"]);
            seen.push((shown, created));
            ctl.close();
            peer.await.unwrap();
        }
        assert_eq!(seen[0], seen[1]);
        let terminals: Vec<_> = seen[1].0.iter().filter(|(_, i)| i.is_terminal()).map(|(id, _)| id.as_str()).collect();
        assert_eq!(terminals, ["near", "far", "browser"]);
        assert!(seen[1].1.is_terminal());
    }

    #[tokio::test]
    async fn reconnect_refreshes_negotiation_then_stops_on_an_explicit_incompatibility() {
        use tokio::net::TcpListener;
        use tokio_tungstenite::accept_hdr_async;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let peer = tokio::spawn(async move {
            for (i, token) in [None, Some("first"), Some("second")].into_iter().enumerate() {
                let (stream, _) = listener.accept().await.unwrap();
                let mut ws = accept_hdr_async(stream, select_protocol).await.unwrap();
                let msg = ws.next().await.unwrap().unwrap().into_text().unwrap();
                let hello: Value = serde_json::from_str(msg.as_str()).unwrap();
                assert_eq!(hello["client"]["kind"], "app");
                assert_eq!(hello["api_min_revision"], API_MIN_REVISION);
                assert_eq!(hello["api_revision"], API_REVISION);
                assert_eq!(hello["reconnect_token"].as_str(), token);
                if i == 2 {
                    ws.send(Message::Close(Some(frame(
                        1008,
                        "no common API revision: server speaks 1000 to 1001, client range is lower",
                    ))))
                    .await
                    .unwrap();
                    return;
                }
                let w = if i == 0 { welcome(20, 0, 20, "first", false) } else { welcome(24, 10, 24, "second", true) };
                ws.send(Message::text(w.to_string())).await.unwrap();
                ws.send(Message::text(r#"{"type":"future-message"}"#)).await.unwrap();
                let msg = ws.next().await.unwrap().unwrap().into_text().unwrap();
                let request: Value = serde_json::from_str(msg.as_str()).unwrap();
                assert_eq!(request["method"], "fixture.echo");
                let reply = json!({"type":"response", "id":request["id"], "payload":i});
                ws.send(Message::text(reply.to_string())).await.unwrap();
                let next = next_request(&mut ws).await;
                assert_eq!(next["method"], "fixture.next");
                answer(&mut ws, &next, json!("next")).await;
                // Drop the TCP connection to simulate a network failure.
            }
        });
        tokio::time::timeout(Duration::from_secs(4), async {
            let (ctl, mut events) = Control::connect(&endpoint).await.unwrap();
            assert_eq!(ctl.connection_info().unwrap().revision, 20);
            let first = ctl.connection();
            assert_eq!(ctl.local_socket(first), None);
            let reply = ctl.request_on_connection(first, "fixture.echo", json!({}));
            assert_eq!(ctl.call("fixture.next", json!({})).await.unwrap(), "next");
            assert_eq!(reply.await.unwrap(), 0);
            assert!(matches!(events.recv().await, Some(Event::Lost(_))));
            assert!(ctl.request_on_connection(first, "fixture.offline", json!({})).await.is_err());
            assert!(matches!(events.recv().await, Some(Event::Back { resumed: true, connection: 2 })));
            assert_eq!(ctl.connection_info().unwrap().revision, 24);
            assert_eq!(ctl.local_socket(ctl.connection()), None);
            assert!(ctl.call_on_connection(first, "fixture.stale", json!({})).await.is_err());
            assert!(ctl.request_on_connection(first, "fixture.stale", json!({})).await.is_err());
            // Simulate a send racing reconnect after the caller-side generation check.
            let (answer, discarded) = oneshot::channel();
            let (sent, receipt) = oneshot::channel();
            ctl.pending
                .lock()
                .unwrap()
                .insert("stale".into(), PendingReply { answer: PendingAnswer::Generic(answer), unsent: true });
            ctl.out
                .send(Outgoing::Request {
                    id: "stale".into(),
                    message: Message::text(r#"{"type":"request","id":"stale","method":"fixture.stale"}"#),
                    connection: first,
                    dispatched: Some(sent),
                })
                .unwrap();
            let err = discarded.await.unwrap().unwrap_err();
            assert!(!is_outcome_unknown(&err));
            assert!(receipt.await.is_err());
            let reply = ctl.request_on_connection(ctl.connection(), "fixture.echo", json!({}));
            assert_eq!(ctl.call("fixture.next", json!({})).await.unwrap(), "next");
            assert_eq!(reply.await.unwrap(), 1);
            assert!(matches!(events.recv().await, Some(Event::Lost(_))));
            assert!(matches!(events.recv().await, Some(Event::Gone(reason)) if reason.contains("r1000–r1001")));
            assert_eq!(ctl.connection_info(), None);
            peer.await.unwrap();
            assert!(events.recv().await.is_none());
        })
        .await
        .unwrap();
    }

    #[test]
    fn backoff_grows_to_a_cap() {
        assert_eq!(backoff(0), Duration::from_millis(250));
        assert_eq!(backoff(2), Duration::from_secs(1));
        assert_eq!(backoff(9), Duration::from_secs(5));
    }

    #[tokio::test]
    async fn restored_data_resume_inherits_only_its_own_connection_prompt_route() {
        let (address, peer) = serve_one(|mut peer| async move {
            let _ = peer.next().await;
        })
        .await;
        let (route, _active) = crate::ssh::ConnectionPrompts::new("fixture".into());
        let (control, _events) = route.scope(Control::connect(&address)).await.unwrap();
        // A data resume can start the forward before control's reconnect backoff expires.
        assert!(control.data_endpoint(&address).prompts.is_some());
        assert!(control.data_endpoint("unix:///lab/other.sock").prompts.is_none());
        control.close();
        peer.await.unwrap();
    }

    pub(crate) type PeerWs = tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>;

    pub(crate) async fn connect_for_creation_tests(
        endpoint: &str,
        offer: u64,
    ) -> (Control, mpsc::UnboundedReceiver<Event>) {
        Control::connect_at(endpoint, "fixture", None, Role::App, false, offer).await.unwrap()
    }

    pub(crate) async fn accept_revision(listener: &tokio::net::TcpListener, revision: u64, max: u64) -> PeerWs {
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_hdr_async(stream, select_protocol).await.unwrap();
        let hello = next_request(&mut ws).await;
        assert_eq!(hello["type"], "hello");
        let offered = hello["api_revision"].as_u64().unwrap();
        assert_eq!(offered.min(max), revision);
        ws.send(Message::text(welcome(revision, 0, max, "fixture-token", false).to_string())).await.unwrap();
        ws
    }

    pub(crate) async fn serve_revision<F, Fut>(revision: u64, serve: F) -> (String, tokio::task::JoinHandle<()>)
    where
        F: FnOnce(PeerWs) -> Fut + Send + 'static,
        Fut: Future<Output = ()> + Send,
    {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let peer = tokio::spawn(async move { serve(accept_revision(&listener, revision, 27).await).await });
        (endpoint, peer)
    }

    /// Welcomes one client on loopback, then leaves its socket to `serve`.
    pub(crate) async fn serve_one<F, Fut>(serve: F) -> (String, tokio::task::JoinHandle<()>)
    where
        F: FnOnce(PeerWs) -> Fut + Send + 'static,
        Fut: Future<Output = ()> + Send,
    {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let peer = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_hdr_async(stream, select_protocol).await.unwrap();
            ws.next().await.unwrap().unwrap();
            ws.send(Message::text(welcome(API_REVISION, 0, API_REVISION, "token", false).to_string())).await.unwrap();
            serve(ws).await;
        });
        (endpoint, peer)
    }

    #[test]
    fn request_limit_is_inclusive_and_counts_json_escapes() {
        let payload = json!({"text":"\"\né"});
        let message = encode_request("req-10", "fixture", payload.clone(), usize::MAX).unwrap();
        let bytes = message.len();
        assert_eq!(encode_request("req-10", "fixture", payload.clone(), bytes).unwrap(), message);
        assert_eq!(
            encode_request("req-10", "fixture", payload, bytes - 1).unwrap_err(),
            RequestTooLarge { bytes, limit: bytes - 1 }
        );
    }

    #[test]
    fn rpc_status_is_a_fallback_not_an_override() {
        for (code, status, kind) in [
            ("not_found", Some(403), RpcKind::NotFound),
            ("conflict", None, RpcKind::Conflict),
            ("refused", Some(403), RpcKind::Refused),
            ("internal", Some(403), RpcKind::PermissionDenied),
            ("internal", Some(500), RpcKind::Other),
            ("future", Some(404), RpcKind::NotFound),
            ("future", Some(413), RpcKind::TooLarge),
            ("future", None, RpcKind::Other),
            ("timeout", None, RpcKind::TimedOut),
        ] {
            let error = anyhow!(RpcFailure::parse(&json!({"code":code,"status":status})));
            assert_eq!(rpc_error_status(&error), status);
            assert_eq!(rpc_error_kind(&error), Some(kind));
            assert!(!is_method_missing(&error));
            assert!(!is_outcome_unknown(&error));
        }
        assert_eq!(rpc_error_status(&anyhow!(RpcFailure::parse(&json!({"status":"403"})))), None);
    }

    #[tokio::test]
    async fn generic_requests_and_sends_keep_private_lookups_off_the_wire() {
        for revision in [20, 30, 31] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let endpoint = format!("http://{}", listener.local_addr().unwrap());
            let peer = async {
                let mut ws = accept_revision(&listener, revision, 31).await;
                let request = next_request(&mut ws).await;
                assert_eq!(request["method"], "block.method");
                assert_eq!(request["payload"]["method"], "program_resume_records_summary");
                answer(&mut ws, &request, json!("first")).await;
                let request = next_request(&mut ws).await;
                assert_eq!(request["method"], "client.action");
                assert_eq!(request["payload"]["action"], "fixture.benign");
                ws.send(Message::text(
                    json!({"type":"response", "id":request["id"],
                    "error":{"code":"not_found", "status":404, "message":"normal RPC error"}})
                    .to_string(),
                ))
                .await
                .unwrap();
                assert!(ws.next().await.unwrap().unwrap().is_close());
            };
            let client = async {
                let (ctl, _) = connect_for_creation_tests(&endpoint, revision).await;
                let generation = ctl.connection();
                let mut lookups = Vec::new();
                for name in [program_resume::METHOD, "program_resume_records"] {
                    for spelling in [name.to_owned(), format!(" {} ", name.to_ascii_uppercase())] {
                        lookups.push((spelling.clone(), json!({"args": {"fixture-payload-canary": true}})));
                        lookups.push((" BLOCK.METHOD ".into(), json!({"method": spelling})));
                        lookups.push(("client.action".into(), json!({"action": spelling})));
                    }
                }
                for (method, payload) in lookups {
                    for err in [
                        ctl.request(&method, payload.clone()).await.unwrap_err(),
                        ctl.request_on_connection(generation, &method, payload.clone()).await.unwrap_err(),
                    ] {
                        assert!(is_not_submitted(&err));
                        assert_eq!(err.to_string(), program_resume::LOOKUP_REFUSAL);
                    }
                    ctl.send(&method, payload.clone());
                    ctl.send_on_connection(generation, &method, payload);
                }
                let first = ctl.request("block.method", json!({"method":"program_resume_records_summary"}));
                let second = ctl.request("client.action", json!({"action":"fixture.benign"}));
                let err = second.await.unwrap_err();
                assert_eq!(rpc_error_details(&err), Some(("not_found", Some(404), "normal RPC error")));
                assert_eq!(first.await.unwrap(), "first");
                ctl.close();
            };
            tokio::time::timeout(Duration::from_secs(3), async { tokio::join!(peer, client) }).await.unwrap();
        }
        let err = one_shot_call_detailed(
            "http://127.0.0.1:0",
            "fixture",
            None,
            "client.action",
            json!({"action":program_resume::METHOD}),
            Duration::ZERO,
        )
        .await
        .unwrap_err();
        assert_eq!(err, OneShotError::ProgramResumePrivate);
        assert_eq!(err.to_string(), program_resume::LOOKUP_REFUSAL);
    }

    #[tokio::test]
    async fn program_resume_ingress_delivers_only_typed_answers() {
        let wire = program_resume::stable_r31_fixture();
        let mut payload = wire["direct_reply"].clone();
        payload["records"][0]["future"] = json!("future-field-canary");
        let (endpoint, peer) = serve_one(move |mut ws| async move {
            for (code, block) in [(None, "b1"), (Some("private-code-canary"), "b2"), (Some("method_not_found"), "b3")] {
                let request = next_request(&mut ws).await;
                assert_eq!(request["method"], program_resume::METHOD);
                assert_eq!(request["payload"], json!({"session_id":"s", "block_id":block, "args":{}}));
                if let Some(code) = code {
                    ws.send(Message::text(
                        json!({"type":"response", "id":request["id"],
                        "error":{"code":code, "message":"private-error-canary"}})
                        .to_string(),
                    ))
                    .await
                    .unwrap();
                } else {
                    answer(&mut ws, &request, payload.clone()).await;
                }
            }
            assert!(ws.next().await.unwrap().unwrap().is_close());
        })
        .await;
        tokio::time::timeout(Duration::from_secs(3), async {
            let (ctl, _events) = Control::connect_as(&endpoint, "fixture").await.unwrap();
            let connection = ctl.connection();
            let lookup = ctl.request_program_resume(connection, "s", "b1").unwrap();
            assert!(matches!(
                ctl.pending.lock().unwrap().values().next(),
                Some(PendingReply { answer: PendingAnswer::ProgramResume { revision: super::API_REVISION, .. }, .. })
            ));
            let details = lookup.await.unwrap();
            assert_eq!(details.records[0].program.as_deref(), Some("resume-demo"));
            assert_eq!(details.arguments[0].lines, ["-I", "fixture.py", "--restored"]);
            let output = format!("{details:?} {:?}", details.arguments[0].lines);
            for canary in ["LAB_ALPHA", "lab=only", "LAB_FAKE_TOKEN", "sk-test-SYNTHETIC-0000", "future-field-canary"] {
                assert!(!output.contains(canary));
            }
            assert!(ctl.request_program_resume(connection, "s", "b2").unwrap().await.is_none());
            assert!(!ctl.program_resume_details_refused(connection));
            assert!(ctl.request_program_resume(connection, "s", "b3").unwrap().await.is_none());
            assert!(ctl.program_resume_details_refused(connection));
            assert!(ctl.request_program_resume(connection, "s", "b4").is_none());
            assert!(ctl.pending.lock().unwrap().is_empty());
            ctl.close();
            peer.await.unwrap();
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn oversized_requests_stay_off_the_wire() {
        for one_shot in [false, true] {
            let (endpoint, peer) = serve_one(move |mut ws| async move {
                if one_shot {
                    assert!(matches!(ws.next().await, Some(Ok(Message::Close(_)))));
                } else {
                    let request = next_request(&mut ws).await;
                    assert_eq!(request["method"], "server.version");
                    answer(&mut ws, &request, json!({"rex_version":"fixture"})).await;
                }
            })
            .await;
            // A UTF-8 character occupies more than one byte in the encoded request.
            let payload = json!({"label": "é".repeat(524_288)});
            if one_shot {
                let err = one_shot_call_detailed(
                    &endpoint,
                    "fixture",
                    None,
                    "session.create",
                    payload,
                    Duration::from_secs(2),
                )
                .await
                .unwrap_err();
                assert!(err.to_string().contains("too large"), "{err}");
            } else {
                let (ctl, _) = Control::connect(&endpoint).await.unwrap();
                ctl.send("session.create", payload.clone());
                let err = ctl.call("session.create", payload).await.unwrap_err();
                assert!(is_not_submitted(&err), "{err}");
                assert!(!is_outcome_unknown(&err));
                assert_eq!(ctl.call("server.version", json!({})).await.unwrap()["rex_version"], "fixture");
            }
            peer.await.unwrap();
        }
    }

    #[tokio::test]
    async fn wire_error_status_classifies_unspecified_codes() {
        for one_shot in [false, true] {
            let (endpoint, peer) = serve_one(|mut ws| async move {
                let req = next_request(&mut ws).await;
                ws.send(Message::text(
                    json!({"type":"response", "id":req["id"],
                    "error":{"code":"internal", "status":403, "message":"fixture detail"}})
                    .to_string(),
                ))
                .await
                .unwrap();
                let _ = ws.next().await;
            })
            .await;
            let kind = if one_shot {
                one_shot_call_detailed(&endpoint, "fixture", None, "server.status", json!({}), Duration::from_secs(2))
                    .await
                    .unwrap_err()
                    .into_probe_error()
            } else {
                let (ctl, _) = Control::connect(&endpoint).await.unwrap();
                let err = ctl.call("server.status", json!({})).await.unwrap_err();
                assert_eq!(rpc_error_code(&err), Some("internal"));
                assert!(!is_unanswered(&err));
                ctl.close();
                classify_probe_error(&err)
            };
            assert_eq!(kind, ProbeError::AuthRequired);
            peer.await.unwrap();
        }
    }

    pub(crate) async fn next_request(ws: &mut PeerWs) -> Value {
        loop {
            if let Message::Text(t) = ws.next().await.unwrap().unwrap() {
                return serde_json::from_str(t.as_str()).unwrap();
            }
        }
    }

    pub(crate) async fn answer(ws: &mut PeerWs, request: &Value, payload: Value) {
        let reply = json!({"type": "response", "id": request["id"], "seq": 0, "payload": payload});
        ws.send(Message::text(reply.to_string())).await.unwrap();
    }

    /// Reads until this side closes, answering pings on the way.
    pub(crate) async fn until_closed(mut ws: PeerWs) {
        while let Some(Ok(_)) = ws.next().await {}
    }

    #[tokio::test]
    async fn an_unanswered_request_fails_at_its_deadline_and_its_late_answer_is_dropped() {
        let (gave_up, late) = oneshot::channel();
        let (endpoint, peer) = serve_one(|mut ws| async move {
            let ignored = next_request(&mut ws).await;
            late.await.unwrap();
            answer(&mut ws, &ignored, json!("late")).await;
            let next = next_request(&mut ws).await;
            answer(&mut ws, &next, json!("on time")).await;
            until_closed(ws).await;
        })
        .await;
        let (ctl, mut events) = Control::connect(&endpoint).await.unwrap();
        assert_eq!(ctl.local_peer_pid(ctl.connection()), None);

        let within = Duration::from_millis(100);
        let started = Instant::now();
        let err = ctl.call_within("session.close_layer", json!({}), within).await.unwrap_err();
        assert!(started.elapsed() >= within);
        assert!(is_unanswered(&err));
        assert_eq!(err.to_string(), "the Rex server didn't answer within 100ms");
        assert!(ctl.pending.lock().unwrap().is_empty());

        gave_up.send(()).unwrap();
        assert_eq!(ctl.call("session.view", json!({})).await.unwrap(), "on time");
        ctl.send("client.key", json!({"key": "a"}));
        assert!(ctl.pending.lock().unwrap().is_empty());
        assert!(events.try_recv().is_err());
        ctl.close();
        peer.await.unwrap();
    }

    #[tokio::test]
    async fn dropping_a_request_waiter_discards_its_reply_without_cancelling_the_wire_request() {
        let (dropped, late) = oneshot::channel();
        let (endpoint, peer) = serve_one(|mut ws| async move {
            let cancelled = next_request(&mut ws).await;
            late.await.unwrap();
            answer(&mut ws, &cancelled, json!("not for the client")).await;
            let next = next_request(&mut ws).await;
            answer(&mut ws, &next, json!("kept")).await;
            until_closed(ws).await;
        })
        .await;
        let (ctl, _events) = Control::connect(&endpoint).await.unwrap();
        let reply = ctl.request("session.view", json!({}));
        assert_eq!(ctl.pending.lock().unwrap().len(), 1);
        drop(reply);
        assert!(ctl.pending.lock().unwrap().is_empty());
        dropped.send(()).unwrap();
        assert_eq!(ctl.call("session.view", json!({})).await.unwrap(), "kept");
        ctl.close();
        peer.await.unwrap();
    }

    #[tokio::test]
    async fn an_action_outlasts_the_default_deadline_that_other_methods_get() {
        let (endpoint, peer) = serve_one(|mut ws| async move {
            let action = next_request(&mut ws).await;
            assert_eq!(action["method"], "client.action");
            tokio::time::sleep(Duration::from_millis(150)).await;
            answer(&mut ws, &action, json!({"client_actions": []})).await;
            assert_eq!(next_request(&mut ws).await["method"], "session.view");
            until_closed(ws).await;
        })
        .await;
        let (mut ctl, _events) = Control::connect(&endpoint).await.unwrap();
        ctl.answer_within = Duration::from_millis(50);

        let started = Instant::now();
        let done = ctl.call("client.action", json!({"action": "slow"})).await.unwrap();
        assert_eq!(done, json!({"client_actions": []}));
        assert!(started.elapsed() > ctl.answer_within);

        let err = ctl.call("session.view", json!({})).await.unwrap_err();
        assert_eq!(err.downcast_ref::<Unanswered>().unwrap().waited, ctl.answer_within);
        assert!(ctl.pending.lock().unwrap().is_empty());
        ctl.close();
        peer.await.unwrap();
    }

    struct TempDir(std::path::PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            static SEQ: AtomicU64 = AtomicU64::new(0);
            let n = SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = std::path::PathBuf::from(format!("/var/tmp/rex-core-test-{}-{name}-{n}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn sock(&self) -> String {
            self.0.join("secret-host.sock").to_string_lossy().into_owned()
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[tokio::test]
    async fn fresh_clients_and_inconsistent_resumes_break_continuity() {
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let (advance, mut steps) = mpsc::unbounded_channel();
        let peer = tokio::spawn(async move {
            for (resumed, client) in [(false, "first"), (false, "first"), (true, "first"), (true, "different")] {
                let (stream, _) = listener.accept().await.unwrap();
                let mut socket = tokio_tungstenite::accept_hdr_async(stream, select_protocol).await.unwrap();
                let hello = next_request(&mut socket).await;
                let mut reply = welcome(API_REVISION, API_MIN_REVISION, API_REVISION, "fixture", resumed);
                reply["client"]["id"] = json!(client);
                assert_eq!(hello["type"], "hello");
                socket.send(Message::text(reply.to_string())).await.unwrap();
                steps.recv().await.unwrap();
            }
        });
        tokio::time::timeout(Duration::from_secs(5), async {
            let (ctl, mut events) = connect_for_creation_tests(&endpoint, API_REVISION).await;
            assert!(ctl.same_client_on_connection(1, 1));
            for (generation, resumed, since) in [(2, false, 2), (3, true, 2), (4, true, 4)] {
                advance.send(()).unwrap();
                assert!(matches!(events.recv().await, Some(Event::Lost(_))));
                assert!(matches!(events.recv().await, Some(Event::Back { connection, resumed: r })
                    if connection == generation && r == resumed));
                assert!(ctl.retains_server_client(since));
                assert!(!ctl.retains_server_client(since - 1));
                assert!(!ctl.retains_server_client(generation + 1));
                assert!(!ctl.same_client_on_connection(generation - 1, generation - 1));
                assert!(ctl.same_client_on_connection(since, generation));
                assert!(!ctl.same_client_on_connection(since - 1, generation));
                assert!(ctl.same_client_on_event(since, generation));
                assert!(!ctl.same_client_on_event(since - 1, generation));
                assert!(!ctl.same_client_on_event(since, generation + 1));
                assert!(!ctl.same_client_on_event(generation, generation - 1));
                assert_eq!(ctl.same_client_on_event(since, generation - 1), since < generation);
            }
            ctl.close();
            advance.send(()).unwrap();
            peer.await.unwrap();
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn local_peer_pid_belongs_to_the_active_unix_connection() {
        use tokio::net::UnixListener;
        use tokio_tungstenite::accept_hdr_async;

        let tmp = TempDir::new("peer-pid");
        let sock = tmp.sock();
        let listener = UnixListener::bind(&sock).unwrap();
        let (drop_first, first_done) = oneshot::channel();
        let (resume, resume_ready) = oneshot::channel();
        let peer = tokio::spawn(async move {
            let mut gates = Some((first_done, resume_ready));
            for resumed in [false, true] {
                let (stream, _) = listener.accept().await.unwrap();
                let mut ws = accept_hdr_async(stream, select_protocol).await.unwrap();
                ws.next().await.unwrap().unwrap();
                let mut w = welcome(API_REVISION, API_MIN_REVISION, API_REVISION, "fixture", resumed);
                w["pid"] = json!(u32::MAX);
                ws.send(Message::text(w.to_string())).await.unwrap();
                if let Some((done, ready)) = gates.take() {
                    done.await.unwrap();
                    drop(ws);
                    ready.await.unwrap();
                } else {
                    assert!(matches!(ws.next().await, Some(Ok(Message::Close(_)))));
                }
            }
        });

        tokio::time::timeout(Duration::from_secs(4), async {
            let (ctl, mut events) = Control::connect(&sock).await.unwrap();
            let first = ctl.connection();
            let pid = Some(std::process::id());
            assert_eq!(ctl.local_peer_pid(first), pid);
            let first_socket = ctl.local_socket(first).expect("direct Unix socket identity");
            assert_eq!(ctl.local_peer_pid(first + 1), None);
            assert_eq!(ctl.local_socket(first + 1), None);
            drop_first.send(()).unwrap();
            assert!(matches!(events.recv().await, Some(Event::Lost(_))));
            assert_eq!(ctl.local_peer_pid(first), None);
            assert_eq!(ctl.local_socket(first), None);
            resume.send(()).unwrap();
            ctl.wait_up().await;
            let second = ctl.connection();
            assert_eq!(second, first + 1);
            assert_eq!(ctl.local_peer_pid(first), None);
            assert_eq!(ctl.local_socket(first), None);
            assert_eq!(ctl.local_peer_pid(second), pid);
            let second_socket = ctl.local_socket(second).expect("reconnected Unix socket identity");
            assert_ne!(first_socket.cookie, second_socket.cookie);
            assert!(
                matches!(events.recv().await, Some(Event::Back { resumed: true, connection }) if connection == second)
            );
            ctl.close();
            assert!(events.recv().await.is_none());
            assert_eq!(ctl.local_peer_pid(second), None);
            assert_eq!(ctl.local_socket(second), None);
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
            ws.send(Message::text(
                welcome(API_REVISION, API_MIN_REVISION, API_REVISION, "probe-token", false).to_string(),
            ))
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
                let hello: Value =
                    serde_json::from_str(&ws.next().await.unwrap().unwrap().into_text().unwrap()).unwrap();
                assert_eq!(hello["type"], "hello");
                ws.send(Message::text(
                    welcome(API_REVISION, API_MIN_REVISION, API_REVISION, "fixture", false).to_string(),
                ))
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
}
