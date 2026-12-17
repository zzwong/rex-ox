//! Local device pairing status, types and calls.

use anyhow::{Result, anyhow};
use serde_json::{Value, json};

use crate::control::{self, Control};

/// Whether paired devices can reach the server, as `server.status` reports it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PairingState {
    Off,
    Starting,
    On,
}

impl PairingState {
    pub fn parse(s: &str) -> Self {
        match s {
            "off" => Self::Off,
            "on" => Self::On,
            // Treat every value we don't know as starting.
            _ => Self::Starting,
        }
    }
}

/// The server's current pairing status and paired devices.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PairingStatus {
    pub state: PairingState,
    pub error: Option<String>,
    pub open_until: Option<String>,
    pub request: Option<PairingRequest>,
    pub devices: Vec<PairedDevice>,
}

impl PairingStatus {
    /// Reads the `pairing` member of a server reply. Missing, non-object and
    /// state-less values mean the server didn't describe pairing here.
    pub fn parse(v: &Value) -> Option<Self> {
        let object = v.as_object()?;
        let state = PairingState::parse(object.get("state")?.as_str()?);
        let request = object.get("request").and_then(PairingRequest::parse);
        let devices = object
            .get("devices")
            .and_then(Value::as_array)
            .map(|items| items.iter().filter_map(PairedDevice::parse).collect())
            .unwrap_or_default();
        Some(Self { state, error: non_empty(&v["error"]), open_until: non_empty(&v["open_until"]), request, devices })
    }
}

/// A device asking to pair, waiting for the owner's answer.
#[derive(Clone, PartialEq, Eq)]
pub struct PairingRequest {
    pub device_id: DeviceId,
    pub code: PairingCode,
    pub name: Option<String>,
    pub requested_at: String,
}

impl PairingRequest {
    fn parse(v: &Value) -> Option<Self> {
        let object = v.as_object()?;
        let device_id = DeviceId::parse(object.get("device_id")?.as_str()?)?;
        let code = PairingCode::parse(object.get("code")?.as_str()?)?;
        let requested_at = non_empty(object.get("requested_at")?)?;
        Some(Self { device_id, code, name: non_empty(&v["name"]), requested_at })
    }
}

impl std::fmt::Debug for PairingRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PairingRequest")
            .field("device_id", &self.device_id)
            .field("code", &self.code)
            .field("name", &self.name)
            .field("requested_at", &self.requested_at)
            .finish()
    }
}

/// A device the server has paired.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PairedDevice {
    pub id: DeviceId,
    pub name: Option<String>,
    pub paired_at: Option<String>,
    pub connected: bool,
}

impl PairedDevice {
    fn parse(v: &Value) -> Option<Self> {
        let object = v.as_object()?;
        let id = DeviceId::parse(object.get("id")?.as_str()?)?;
        Some(Self {
            id,
            name: non_empty(&v["name"]),
            paired_at: non_empty(&v["paired_at"]),
            connected: v["connected"].as_bool().unwrap_or(false),
        })
    }
}

/// A server-issued device identifier: `nodekey:` followed by 64 lowercase hex digits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceId(String);

impl DeviceId {
    pub fn parse(raw: &str) -> Option<Self> {
        let hex = raw.strip_prefix("nodekey:")?;
        (hex.len() == 64 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))).then(|| Self(raw.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The first 12 hex digits, as `rex pair list` shows them.
    pub fn short(&self) -> &str {
        &self.0["nodekey:".len().."nodekey:".len() + 12]
    }
}

/// The six-digit code a pairing request displays for comparison.
#[derive(Clone, PartialEq, Eq)]
pub struct PairingCode(String);

impl PairingCode {
    pub fn parse(raw: &str) -> Option<Self> {
        (raw.len() == 6 && raw.bytes().all(|b| b.is_ascii_digit())).then(|| Self(raw.to_owned()))
    }

    /// The code grouped as `123 456`.
    pub fn grouped(&self) -> String {
        format!("{} {}", &self.0[..3], &self.0[3..])
    }

    /// The digits spaced so a screen reader reads them singly.
    pub fn spoken(&self) -> String {
        self.0.chars().map(String::from).collect::<Vec<_>>().join(" ")
    }
}

impl std::fmt::Debug for PairingCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PairingCode(<redacted>)")
    }
}

/// A one-time pairing link holding a token. Its text is never printed or serialized.
#[derive(Clone)]
pub struct PairingLink(String);

impl PairingLink {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for PairingLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PairingLink(<redacted>)")
    }
}

/// Cleans a device-chosen name for display: drops control and bidi characters,
/// trims, caps at 64 characters with an ellipsis, and treats empty as unnamed.
pub fn display_name(raw: Option<&str>) -> Option<String> {
    let raw = raw?;
    let cleaned: String = raw.chars().filter(|c| !c.is_control() && !is_bidi_control(*c)).collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.chars().count() > 64 {
        let mut capped: String = trimmed.chars().take(63).collect();
        capped.push('…');
        Some(capped)
    } else {
        Some(trimmed.to_owned())
    }
}

fn is_bidi_control(c: char) -> bool {
    matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{200E}' | '\u{200F}')
}

fn non_empty(v: &Value) -> Option<String> {
    v.as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned)
}

fn pairing_from_reply(reply: &Value) -> Result<PairingStatus> {
    PairingStatus::parse(&reply["pairing"]).ok_or_else(|| anyhow!("the Rex server sent an invalid pairing status"))
}

/// Opens a pairing window for one new device and returns its link and status.
pub async fn pairing_open(ctl: &Control, connection: u64, name: Option<&str>) -> Result<(PairingLink, PairingStatus)> {
    let payload = match name.map(str::trim).filter(|s| !s.is_empty()) {
        Some(name) => json!({"name": name}),
        None => json!({}),
    };
    let reply = ctl.call_on_connection(connection, "server.pairing.open", payload).await?;
    let link = reply
        .get("link")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow!("the Rex server sent no pairing link"))?;
    let status = pairing_from_reply(&reply)?;
    Ok((PairingLink::new(link), status))
}

/// Approves the device request with the given ID.
pub async fn pairing_confirm(ctl: &Control, connection: u64, device_id: &DeviceId) -> Result<PairingStatus> {
    let reply =
        ctl.call_on_connection(connection, "server.pairing.confirm", json!({"device_id": device_id.as_str()})).await?;
    pairing_from_reply(&reply)
}

/// Rejects the device request with the given ID, leaving the window open.
pub async fn pairing_reject(ctl: &Control, connection: u64, device_id: &DeviceId) -> Result<PairingStatus> {
    let reply =
        ctl.call_on_connection(connection, "server.pairing.reject", json!({"device_id": device_id.as_str()})).await?;
    pairing_from_reply(&reply)
}

/// Unpairs the device with the given ID.
pub async fn pairing_remove(ctl: &Control, connection: u64, device_id: &DeviceId) -> Result<PairingStatus> {
    let reply =
        ctl.call_on_connection(connection, "server.pairing.remove", json!({"device_id": device_id.as_str()})).await?;
    pairing_from_reply(&reply)
}

/// Closes the current pairing window, leaving paired devices paired.
pub async fn pairing_close(ctl: &Control, connection: u64) -> Result<PairingStatus> {
    let reply = ctl.call_on_connection(connection, "server.pairing.close", json!({})).await?;
    pairing_from_reply(&reply)
}

/// How a failed pairing call should be presented and whether its outcome is known.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PairingFailure {
    Unknown,
    NotFound,
    Conflict,
    NotSupported,
    Forbidden,
    BadRequest,
    ServerTimeout,
    Unavailable,
    Other,
}

impl PairingFailure {
    pub fn classify(err: &anyhow::Error) -> Self {
        if control::is_outcome_unknown(err) {
            return Self::Unknown;
        }
        match control::rpc_error_code(err) {
            Some("not_found") => return Self::NotFound,
            Some("conflict") => return Self::Conflict,
            Some("bad_request" | "invalid_params" | "invalid_argument") => return Self::BadRequest,
            Some("timeout") => return Self::ServerTimeout,
            Some("not_supported") => return Self::NotSupported,
            Some("forbidden" | "unauthenticated" | "unauthorized" | "auth_required") => return Self::Forbidden,
            _ => {}
        }
        if control::is_method_unavailable(err) {
            return Self::Unavailable;
        }
        match control::rpc_error_status(err) {
            Some(400) => Self::BadRequest,
            Some(403) => Self::Forbidden,
            Some(404) => Self::NotFound,
            Some(409) => Self::Conflict,
            Some(504) => Self::ServerTimeout,
            _ => Self::Other,
        }
    }
}
