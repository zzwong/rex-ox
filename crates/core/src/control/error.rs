use std::{fmt, time::Duration};

use serde_json::Value;
use tokio_tungstenite::tungstenite;

use super::{
    DevicePolicyStop,
    handshake::{ClosedBeforeWelcome, CompatibilityError},
};
use crate::server;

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
    DevicePolicy,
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
            Self::DevicePolicy => "Closed by server device policy",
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
pub(super) struct RpcFailure {
    pub(super) code: String,
    pub(super) message: String,
    pub(super) status: Option<u16>,
}

impl RpcFailure {
    pub(super) fn parse(error: &Value) -> Self {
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

    pub(super) fn probe_error(self) -> ProbeError {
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

pub(super) struct CreationRefused(pub(super) RpcFailure);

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
pub(super) struct ReplyLost {
    pub(super) method: String,
}

impl fmt::Display for ReplyLost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: lost the connection to the Rex server", self.method)
    }
}

impl std::error::Error for ReplyLost {}

/// Whether the connection went away before a queued request was answered.
pub fn is_reply_lost(err: &anyhow::Error) -> bool {
    err.chain().any(|c| c.is::<ReplyLost>())
}

/// A queued request timed out or lost its connection before a reply arrived.
pub fn is_outcome_unknown(err: &anyhow::Error) -> bool {
    is_unanswered(err) || is_reply_lost(err)
}

#[derive(Debug)]
pub(super) struct NotSubmitted(pub(super) String);

impl fmt::Display for NotSubmitted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for NotSubmitted {}

pub fn is_not_submitted(err: &anyhow::Error) -> bool {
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
        if cause.is::<DevicePolicyStop>() {
            return ProbeError::DevicePolicy;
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
        if cause.is::<DevicePolicyStop>() {
            return Some(ProbeError::DevicePolicy.label().to_owned());
        }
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

pub(super) fn is_missing_method_code(code: Option<&str>) -> bool {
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
