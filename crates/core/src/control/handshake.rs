use std::{
    fmt,
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

use anyhow::{Context, Result};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::{Message, protocol::CloseFrame};

use super::{
    API_MIN_REVISION, API_REVISION, CONTROL_SUBPROTOCOL, ConnectionInfo, ConnectionPeer, DevicePolicyStop,
    SshAttachment,
};
use crate::server::{BareChoice, Endpoint, Ws};

const WELCOME_TIMEOUT: Duration = Duration::from_secs(5);

/// The message limit every server allows, for a welcome that doesn't say.
pub(super) const MIN_MESSAGE_LIMIT: usize = 65_536;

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
pub(super) struct CompatibilityError {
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
pub(super) struct ClosedBeforeWelcome(pub(super) Option<u16>);

impl fmt::Display for ClosedBeforeWelcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            Some(code) => write!(f, "closed before welcome (status {code})"),
            None => f.write_str("closed before welcome"),
        }
    }
}

impl std::error::Error for ClosedBeforeWelcome {}

pub(super) struct Welcome {
    pub(super) info: ConnectionInfo,
    pub(super) client_id: String,
    pub(super) token: Option<String>,
    pub(super) resumed: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Role {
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
pub(super) fn offered_revision(cap: Option<&str>) -> u64 {
    cap.and_then(|value| value.parse().ok())
        .filter(|revision| (API_MIN_REVISION..=API_REVISION).contains(revision))
        .unwrap_or(API_REVISION)
}

pub(super) async fn handshake(
    endpoint: Endpoint<'_>,
    name: &str,
    label: Option<&str>,
    token: Option<&str>,
    role: Role,
) -> Result<(Ws, Welcome, ConnectionPeer, Option<BareChoice>)> {
    handshake_at(endpoint, name, label, token, role, offered_max_revision()).await
}

pub(super) async fn handshake_at(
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
                    if DevicePolicyStop::matches(f.as_ref()) {
                        return Err(DevicePolicyStop.into());
                    }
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

pub(super) fn parse_welcome(text: &str, offered_max: u64) -> Result<Welcome> {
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
pub(super) fn incompatible_close(frame: Option<&CloseFrame>, offered_max: u64) -> Option<CompatibilityError> {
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
