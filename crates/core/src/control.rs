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
mod negotiation_tests;
#[cfg(test)]
mod probe_tests;
#[cfg(test)]
mod request_tests;
#[cfg(test)]
pub(crate) mod tests;
