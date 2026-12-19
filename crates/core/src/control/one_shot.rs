use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::{self, Message};

use super::{
    ConnectionInfo, ProbeError, RequestTooLarge, RpcFailure, RpcKind, classify_probe_error,
    handshake::{Role, handshake},
    request::encode_request,
};
use crate::{
    program_resume,
    server::{self, Endpoint},
};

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
