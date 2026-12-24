//! Rex home host list sync (`hosts.list`, `hosts.put`, `hosts.remove`,
//! `hosts_changed`) and read-only `REX_HOME` / `home.json` resolution.
//!
//! `rex-gui` never creates or writes `home.json` or `REX_HOME`, and never leaks
//! raw addresses, socket paths, or credentials in surfaced error strings.

use std::{
    collections::HashSet,
    io::ErrorKind,
    path::{Path, PathBuf},
    time::Duration,
};

use icu_properties::{
    CodePointMapData, CodePointSetData,
    props::{DefaultIgnorableCodePoint, GeneralCategory},
};
use serde_json::{Map, Value, json};

use crate::{
    control::{self, Control, OneShotError, ProbeError},
    event::ServerEvent,
    server::{self, Target},
};

pub mod pane;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HomeSource {
    Env,
    File(PathBuf),
    Local,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HomeFile {
    pub version: u64,
    pub endpoint: String,
    pub host_id: Option<String>,
    pub label: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HomeResolution {
    Configured { source: HomeSource, endpoint: String, label: Option<String>, host_id: Option<String> },
    Malformed { source: HomeSource, reason: String, fallback_local: String },
}

impl HomeResolution {
    pub fn source(&self) -> &HomeSource {
        match self {
            Self::Configured { source, .. } | Self::Malformed { source, .. } => source,
        }
    }

    pub fn effective_endpoint(&self) -> &str {
        match self {
            Self::Configured { endpoint, .. } => endpoint,
            Self::Malformed { fallback_local, .. } => fallback_local,
        }
    }
}

pub fn home_file_path() -> Option<PathBuf> {
    let xdg = std::env::var("XDG_STATE_HOME").ok();
    let home = std::env::var("HOME").ok();
    home_file_path_from(xdg.as_deref(), home.as_deref())
}

pub fn home_file_path_from(xdg_state_home: Option<&str>, home_dir: Option<&str>) -> Option<PathBuf> {
    let base =
        xdg_state_home.map(str::trim).filter(|s| !s.is_empty()).map(PathBuf::from).or_else(|| {
            home_dir.map(str::trim).filter(|s| !s.is_empty()).map(|h| PathBuf::from(h).join(".local/state"))
        })?;
    Some(base.join("rex/home.json"))
}

pub fn parse_home_file(text: &str) -> std::result::Result<HomeFile, String> {
    let v: Value = serde_json::from_str(text).map_err(|_| "Invalid home.json format".to_owned())?;
    let Some(obj) = v.as_object() else {
        return Err("Invalid home.json format".to_owned());
    };
    let version = match obj.get("version") {
        None => 1,
        Some(ver) => {
            let n = ver.as_u64().ok_or_else(|| "Unsupported home.json version".to_owned())?;
            if n != 1 {
                return Err(format!("Unsupported home.json version {n}"));
            }
            n
        }
    };
    let endpoint = obj
        .get("endpoint")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "home.json is missing a home server endpoint".to_owned())?
        .to_owned();
    if server::check_address(&endpoint).is_err() {
        return Err("home.json contains an invalid server address".to_owned());
    }
    let host_id =
        obj.get("host_id").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
    let label = obj.get("label").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
    Ok(HomeFile { version, endpoint, host_id, label })
}

pub fn resolve_home(local_server: &str) -> HomeResolution {
    let rex_home_env = std::env::var("REX_HOME").ok();
    let path = home_file_path();
    let read = path.as_ref().map(std::fs::read_to_string);
    resolve_home_from(rex_home_env.as_deref(), path, read, local_server)
}

pub fn resolve_home_from(
    rex_home_env: Option<&str>,
    home_file_path: Option<PathBuf>,
    home_file_read: Option<std::result::Result<String, std::io::Error>>,
    local_server: &str,
) -> HomeResolution {
    if let Some(raw) = rex_home_env.map(str::trim).filter(|s| !s.is_empty()) {
        return if server::check_address(raw).is_ok() {
            HomeResolution::Configured { source: HomeSource::Env, endpoint: raw.to_owned(), label: None, host_id: None }
        } else {
            HomeResolution::Malformed {
                source: HomeSource::Env,
                reason: "REX_HOME is not a valid Rex server address".to_owned(),
                fallback_local: local_server.to_owned(),
            }
        };
    }

    if let Some(path) = home_file_path {
        match home_file_read {
            None => {}
            Some(Err(err)) if err.kind() == ErrorKind::NotFound => {}
            Some(Err(_)) => {
                return HomeResolution::Malformed {
                    source: HomeSource::File(path),
                    reason: "Could not read home.json".to_owned(),
                    fallback_local: local_server.to_owned(),
                };
            }
            Some(Ok(text)) => match parse_home_file(&text) {
                Ok(parsed) => {
                    return HomeResolution::Configured {
                        source: HomeSource::File(path),
                        endpoint: parsed.endpoint,
                        label: parsed.label,
                        host_id: parsed.host_id,
                    };
                }
                Err(reason) => {
                    return HomeResolution::Malformed {
                        source: HomeSource::File(path),
                        reason,
                        fallback_local: local_server.to_owned(),
                    };
                }
            },
        }
    }

    HomeResolution::Configured {
        source: HomeSource::Local,
        endpoint: local_server.to_owned(),
        label: None,
        host_id: None,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerHost {
    pub id: String,
    pub label: String,
    pub endpoints: Vec<String>,
    pub icon: Option<String>,
    pub host_id: Option<String>,
    pub added_from: Option<String>,
    pub updated_at: Option<String>,
    pub source: Option<String>,
    pub raw: Value,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostDiagnostic {
    pub severity: String,
    pub source: Option<String>,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostListResponse {
    pub hosts: Vec<ServerHost>,
    pub hash: String,
    pub diagnostics: Vec<HostDiagnostic>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostPutResponse {
    pub host: ServerHost,
    pub hash: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostRemoveResponse {
    pub removed: bool,
    pub hash: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyncedHostRecord {
    pub origin_canonical: String,
    pub origin_address: String,
    pub is_local_server: bool,
    pub primary_endpoint: String,
    pub host: ServerHost,
}

pub fn parse_hosts_changed(ev: &Value) -> Option<String> {
    (ServerEvent::of(ev) == Some(ServerEvent::HostsChanged))
        .then(|| ev["payload"]["hash"].as_str().map(str::to_owned))
        .flatten()
}

/// Prefer a usable endpoint, but keep a refused address visible for repair
/// when the host has no usable alternatives.
pub fn pick_primary_endpoint(endpoints: &[String]) -> Option<String> {
    let valid: Vec<String> = endpoints
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty() && server::check_address(s).is_ok())
        .map(str::to_owned)
        .collect();
    if let Some(found) = valid.iter().find(|ep| match Target::parse(ep) {
        Ok(Target::Unix(path)) => Path::new(&path).exists(),
        Ok(_) => true,
        Err(_) => false,
    }) {
        return Some(found.clone());
    }
    valid.into_iter().next().or_else(|| {
        endpoints.iter().map(|s| s.trim()).find(|s| server::address_refusal(s).is_some()).map(str::to_owned)
    })
}

/// The endpoint a row from `origin_address`'s host list uses. A socket path
/// names a server on whichever computer reads it, so only a server this
/// computer reaches through a socket may list one. A server elsewhere could
/// otherwise point a row at any socket here, including one another local
/// user serves.
pub fn synced_endpoint(origin_address: &str, endpoints: &[String]) -> Option<String> {
    if server::is_local(origin_address) {
        return pick_primary_endpoint(endpoints);
    }
    let elsewhere: Vec<String> = endpoints.iter().filter(|ep| !server::is_local(ep)).cloned().collect();
    pick_primary_endpoint(&elsewhere)
}

/// The name the clients give the local server's own row. A listed host
/// with this label would pass for it.
pub const THIS_COMPUTER: &str = "This Computer";

/// Whether a label would pass for this computer's own row.
pub fn is_this_computer_label(label: &str) -> bool {
    // Default ignorables include unassigned code points outside the format category.
    let ignorable = CodePointSetData::new::<DefaultIgnorableCodePoint>();
    let category = CodePointMapData::<GeneralCategory>::new();
    let visible: String =
        label.chars().filter(|&c| !ignorable.contains(c) && category.get(c) != GeneralCategory::Format).collect();
    visible.split_whitespace().collect::<Vec<_>>().join(" ").eq_ignore_ascii_case(THIS_COMPUTER)
}

/// The name a row takes from a server reply. A reply that would name the row
/// This Computer keeps the name the row already has, so a server can't add a
/// second row that reads as this computer.
pub fn synced_name(label: &str, keep: &str) -> String {
    if is_this_computer_label(label) { keep.to_owned() } else { label.to_owned() }
}

fn non_empty_str(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned)
}

pub fn parse_server_host(v: &Value) -> Option<ServerHost> {
    if !v.is_object() {
        return None;
    }
    let id = non_empty_str(v, "id")?;
    let label = non_empty_str(v, "label")?;
    let endpoints: Vec<String> = match v.get("endpoints")? {
        Value::Null => Vec::new(),
        other => other
            .as_array()?
            .iter()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect(),
    };
    Some(ServerHost {
        id,
        label,
        endpoints,
        icon: non_empty_str(v, "icon"),
        host_id: non_empty_str(v, "host_id"),
        added_from: non_empty_str(v, "added_from"),
        updated_at: non_empty_str(v, "updated_at"),
        source: non_empty_str(v, "source"),
        raw: v.clone(),
    })
}

pub fn parse_host_list_response(payload: &Value) -> std::result::Result<HostListResponse, HostsError> {
    let hosts = match payload.get("hosts").ok_or(HostsError::MalformedPayload)? {
        Value::Null => Vec::new(),
        other => other.as_array().ok_or(HostsError::MalformedPayload)?.iter().filter_map(parse_server_host).collect(),
    };
    let hash = payload.get("hash").and_then(Value::as_str).ok_or(HostsError::MalformedPayload)?.to_owned();
    let diagnostics = payload
        .get("diagnostics")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|d| {
                    let message = non_empty_str(d, "message")?;
                    let severity = non_empty_str(d, "severity").unwrap_or_else(|| "warning".to_owned());
                    let source = non_empty_str(d, "source");
                    Some(HostDiagnostic { severity, source, message })
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(HostListResponse { hosts, hash, diagnostics })
}

pub fn parse_host_put_response(payload: &Value) -> std::result::Result<HostPutResponse, HostsError> {
    let host = payload.get("host").and_then(parse_server_host).ok_or(HostsError::MalformedPayload)?;
    let hash = payload.get("hash").and_then(Value::as_str).ok_or(HostsError::MalformedPayload)?.to_owned();
    Ok(HostPutResponse { host, hash })
}

pub fn parse_host_remove_response(payload: &Value) -> std::result::Result<HostRemoveResponse, HostsError> {
    let removed = payload.get("removed").and_then(Value::as_bool).ok_or(HostsError::MalformedPayload)?;
    let hash = payload.get("hash").and_then(Value::as_str).ok_or(HostsError::MalformedPayload)?.to_owned();
    Ok(HostRemoveResponse { removed, hash })
}

pub fn merge_server_host_lists(
    home_canonical: &str,
    home_address: &str,
    home_hosts: &[ServerHost],
    local: Option<(&str, &str, &[ServerHost])>,
) -> Vec<SyncedHostRecord> {
    let local_records = match local {
        Some((canonical, address, hosts)) if canonical != home_canonical => {
            visible_host_records(canonical, address, true, hosts, [])
        }
        _ => Vec::new(),
    };
    let local_rows =
        local_records.iter().map(|rec| (rec.host.id.as_str(), rec.host.label.as_str(), rec.primary_endpoint.as_str()));
    let mut out = visible_host_records(home_canonical, home_address, false, home_hosts, local_rows);
    out.extend(local_records);
    out
}

/// A local row takes precedence before two home rows compete for the same address.
pub fn visible_host_records<'a>(
    origin_canonical: &str,
    origin_address: &str,
    is_local_server: bool,
    hosts: &[ServerHost],
    local_rows: impl IntoIterator<Item = (&'a str, &'a str, &'a str)>,
) -> Vec<SyncedHostRecord> {
    let mut out = Vec::new();
    let mut local_labels = HashSet::new();
    let mut seen_ids = HashSet::new();
    let mut seen_addresses = HashSet::new();
    for (id, label, address) in local_rows {
        seen_ids.insert(id.to_owned());
        local_labels.insert(label.trim().to_ascii_lowercase());
        seen_addresses.insert(server::canonical_address(address));
    }
    for h in hosts {
        if h.id.trim().is_empty() || h.label.trim().is_empty() || seen_ids.contains(&h.id) {
            continue;
        }
        if local_labels.contains(&h.label.trim().to_ascii_lowercase()) || is_this_computer_label(&h.label) {
            continue;
        }
        let Some(primary_endpoint) = synced_endpoint(origin_address, &h.endpoints) else {
            continue;
        };
        if !seen_addresses.insert(server::canonical_address(&primary_endpoint)) {
            continue;
        }
        seen_ids.insert(h.id.clone());
        out.push(SyncedHostRecord {
            origin_canonical: origin_canonical.to_owned(),
            origin_address: origin_address.to_owned(),
            is_local_server,
            primary_endpoint,
            host: h.clone(),
        });
    }

    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HomeEndpointIssue {
    UnixSocket,
    SshUserInfo,
    UrlUserInfo,
}

pub fn check_home_endpoint(address: &str) -> std::result::Result<(), HomeEndpointIssue> {
    let trimmed = address.trim();
    match Target::parse(trimmed) {
        Ok(Target::Unix(_)) => Err(HomeEndpointIssue::UnixSocket),
        Ok(Target::Ssh(t)) => {
            if t.dest.contains('@') {
                Err(HomeEndpointIssue::SshUserInfo)
            } else {
                Ok(())
            }
        }
        Ok(Target::Net { host, .. }) => {
            if host.contains('@') {
                Err(HomeEndpointIssue::UrlUserInfo)
            } else {
                Ok(())
            }
        }
        Err(_) => {
            if let Some((_, rest)) = trimmed.split_once("://") {
                let auth = rest.split('/').next().unwrap_or(rest);
                if auth.contains('@') {
                    return Err(if trimmed.starts_with("ssh://") {
                        HomeEndpointIssue::SshUserInfo
                    } else {
                        HomeEndpointIssue::UrlUserInfo
                    });
                }
            }
            Ok(())
        }
    }
}

pub fn build_put_payload(
    existing: Option<(&Value, &str)>,
    id: Option<&str>,
    label: &str,
    primary_endpoint: &str,
    icon: Option<&str>,
    added_from: Option<&str>,
) -> Value {
    let mut obj: Map<String, Value> = existing.and_then(|(raw, _)| raw.as_object()).cloned().unwrap_or_default();
    obj.remove("source");
    obj.remove("updated_at");
    // Never forward desktop consent, even if a server includes it as an unknown field.
    obj.remove("allow_script_questions");
    obj.remove("local_allow_script_questions");
    obj.remove("script_questions_identity");
    obj.remove("script_questions_endpoint");
    obj.remove("script_questions_version");

    // The form may hide a socket or show a different address than a fresh
    // lookup would pick. Preserve the raw array on a name or icon change.
    let primary = primary_endpoint.trim();
    if let Some((_, shown)) = existing {
        if primary != shown
            && let Some(entries) = obj.get_mut("endpoints").and_then(Value::as_array_mut)
        {
            // A promoted backup can precede the displayed slot. Only the
            // replacement at that slot should survive under the new address.
            let mut replaced = false;
            entries.retain_mut(|entry| {
                let Some(address) = entry.as_str() else { return true };
                if !replaced && address.trim() == shown {
                    *entry = Value::String(primary.to_owned());
                    replaced = true;
                    return true;
                }
                !server::same_server(address, primary)
            });
        }
    } else {
        obj.insert("endpoints".to_owned(), json!([primary]));
    }
    obj.insert("label".to_owned(), Value::String(label.trim().to_owned()));

    if let Some(ic) = icon.map(str::trim).filter(|s| !s.is_empty()) {
        obj.insert("icon".to_owned(), Value::String(ic.to_owned()));
    }
    if let Some(explicit_id) = id.map(str::trim).filter(|s| !s.is_empty()) {
        obj.insert("id".to_owned(), Value::String(explicit_id.to_owned()));
    }
    if existing.is_none()
        && let Some(from) = added_from.map(str::trim).filter(|s| !s.is_empty())
    {
        obj.insert("added_from".to_owned(), Value::String(from.to_owned()));
    }
    Value::Object(obj)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostsError {
    Unsupported,
    Conflict(String),
    UserInfoRejected,
    BadRequest(String),
    TooLarge,
    ServerTimedOut,
    Connect(ProbeError),
    /// The request went out but its answer never came, so it may have taken
    /// effect and must not be sent again.
    Unanswered(ProbeError),
    MalformedPayload,
    /// A write had no usable reply. Only a subsequent read can describe the current list.
    UnconfirmedWrite {
        fresh_list: Option<Box<HostListResponse>>,
    },
}

impl HostsError {
    pub fn user_message(&self) -> String {
        match self {
            Self::Unsupported => "This server doesn't support the shared host list.".to_owned(),
            Self::Conflict(msg) => msg.clone(),
            Self::UserInfoRejected => "The home host list can't store a user name; put it in ~/.ssh/config.".to_owned(),
            Self::BadRequest(msg) => msg.clone(),
            Self::TooLarge => "The host entry is too large for the home host list.".to_owned(),
            Self::ServerTimedOut => "Rex ran out of time. Check the host list before trying again.".to_owned(),
            Self::Connect(err) | Self::Unanswered(err) => err.label().to_owned(),
            Self::UnconfirmedWrite { .. } => "The server did not confirm the host change.".to_owned(),
            Self::MalformedPayload => "The server returned an unreadable host list response.".to_owned(),
        }
    }
}

fn sanitize_conflict_message(msg: &str) -> String {
    let lower = msg.to_ascii_lowercase();
    // A hand edit that broke the stored hosts file also fails with conflict;
    // its message names the file, which the label check below would match.
    if lower.contains("file") || lower.contains(".json") {
        return "The server's stored host list is damaged; fix it on the server.".to_owned();
    }
    if lower.contains("label") || lower.contains("name") || lower.contains("already exists") {
        "Another host on the server already uses that name.".to_owned()
    } else {
        "This host changed on the server; refresh and try again.".to_owned()
    }
}

fn sanitize_bad_request_message(msg: &str) -> HostsError {
    let lower = msg.to_ascii_lowercase();
    if lower.contains("user information") || lower.contains("userinfo") || lower.contains("user name") {
        return HostsError::UserInfoRejected;
    }
    if lower.contains("unix") || lower.contains("socket") || lower.contains("pipe") {
        return HostsError::BadRequest("The home host list can't store a local socket path.".to_owned());
    }
    if lower.contains("label") && lower.contains("64") {
        return HostsError::BadRequest("Host names can be at most 64 characters.".to_owned());
    }
    if lower.contains("label") {
        return HostsError::BadRequest("Enter a valid host name.".to_owned());
    }
    if lower.contains("endpoint") {
        return HostsError::BadRequest("Enter a valid reachable host address.".to_owned());
    }
    HostsError::BadRequest("The server rejected the host entry.".to_owned())
}

fn map_rpc_error(code: &str, message: &str, status: Option<u16>) -> HostsError {
    match code {
        "not_supported" | "method_not_found" | "unknown_method" => HostsError::Unsupported,
        "conflict" => HostsError::Conflict(sanitize_conflict_message(message)),
        "bad_request" | "invalid_params" | "invalid_argument" => sanitize_bad_request_message(message),
        "too_large" => HostsError::TooLarge,
        "unauthenticated" | "unauthorized" | "forbidden" | "auth_required" => {
            HostsError::Connect(ProbeError::AuthRequired)
        }
        _ => match control::RpcKind::classify(code, status) {
            control::RpcKind::PermissionDenied => HostsError::Connect(ProbeError::AuthRequired),
            control::RpcKind::TooLarge => HostsError::TooLarge,
            control::RpcKind::TimedOut => HostsError::ServerTimedOut,
            control::RpcKind::Conflict => {
                HostsError::Conflict("Check the current host list before trying again.".to_owned())
            }
            _ => HostsError::BadRequest("The server couldn't update the host list.".to_owned()),
        },
    }
}

fn map_one_shot_error(err: OneShotError) -> HostsError {
    match err {
        OneShotError::Rpc { code, message, status } => map_rpc_error(&code, &message, status),
        OneShotError::TooLarge(_) => HostsError::TooLarge,
        OneShotError::ProgramResumePrivate => HostsError::Connect(ProbeError::Unavailable),
        OneShotError::Probe(probe) | OneShotError::BareHost { reason: probe, .. } => HostsError::Connect(probe),
        OneShotError::Unanswered(probe) => HostsError::Unanswered(probe),
    }
}

fn map_ctl_error(err: anyhow::Error) -> HostsError {
    if let Some((code, msg)) = control::rpc_error(&err) {
        map_rpc_error(code, msg, control::rpc_error_status(&err))
    } else if err.is::<control::RequestTooLarge>() {
        HostsError::TooLarge
    } else if control::is_unanswered(&err) {
        HostsError::Unanswered(control::classify_probe_error(&err))
    } else {
        HostsError::Connect(control::classify_probe_error(&err))
    }
}

pub async fn list(ctl: &Control) -> std::result::Result<HostListResponse, HostsError> {
    let payload = ctl.call("hosts.list", json!({})).await.map_err(map_ctl_error)?;
    parse_host_list_response(&payload)
}

pub async fn list_endpoint(
    server: &str,
    name: &str,
    label: Option<&str>,
    timeout: Duration,
) -> std::result::Result<HostListResponse, HostsError> {
    let (_, payload) = control::one_shot_call_detailed(server, name, label, "hosts.list", json!({}), timeout)
        .await
        .map_err(map_one_shot_error)?;
    parse_host_list_response(&payload)
}

pub async fn put(ctl: &Control, host_payload: Value) -> std::result::Result<HostPutResponse, HostsError> {
    let payload = ctl.call("hosts.put", json!({"host": host_payload})).await.map_err(map_ctl_error)?;
    parse_host_put_response(&payload)
}

pub async fn put_endpoint(
    server: &str,
    name: &str,
    label: Option<&str>,
    host_payload: Value,
    timeout: Duration,
) -> std::result::Result<HostPutResponse, HostsError> {
    write_endpoint(server, name, label, "hosts.put", json!({"host": host_payload}), timeout, parse_host_put_response)
        .await
}

pub async fn remove(ctl: &Control, id: &str) -> std::result::Result<HostRemoveResponse, HostsError> {
    let payload = ctl.call("hosts.remove", json!({"id": id})).await.map_err(map_ctl_error)?;
    parse_host_remove_response(&payload)
}

pub async fn remove_endpoint(
    server: &str,
    name: &str,
    label: Option<&str>,
    id: &str,
    timeout: Duration,
) -> std::result::Result<HostRemoveResponse, HostsError> {
    write_endpoint(server, name, label, "hosts.remove", json!({"id": id}), timeout, parse_host_remove_response).await
}

async fn write_endpoint<T>(
    server: &str,
    name: &str,
    label: Option<&str>,
    method: &str,
    request: Value,
    timeout: Duration,
    parse: fn(&Value) -> Result<T, HostsError>,
) -> Result<T, HostsError> {
    match control::one_shot_call_detailed(server, name, label, method, request, timeout)
        .await
        .map_err(map_one_shot_error)
        .and_then(|(_, payload)| parse(&payload))
    {
        Err(HostsError::Unanswered(_) | HostsError::MalformedPayload | HostsError::ServerTimedOut) => {
            let fresh_list = list_endpoint(server, name, label, timeout).await.ok().map(Box::new);
            Err(HostsError::UnconfirmedWrite { fresh_list })
        }
        result => result,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditGuard {
    pub id: String,
    pub expected_updated_at: Option<String>,
    pub expected_list_hash: Option<String>,
    pub expected_raw: Option<Value>,
}

impl EditGuard {
    /// The guard for editing `id` as `list` has it, or `None` if `list`
    /// doesn't have that host.
    pub fn from_list(id: &str, list: &HostListResponse) -> Option<Self> {
        let host = list.hosts.iter().find(|h| h.id == id)?;
        Some(Self {
            id: id.to_owned(),
            expected_updated_at: host.updated_at.clone(),
            expected_list_hash: Some(list.hash.clone()),
            expected_raw: Some(host.raw.clone()),
        })
    }

    /// Whether the guard holds what the host looked like when the form
    /// opened. Without it, any stored host counts as changed.
    pub fn has_baseline(&self) -> bool {
        self.expected_updated_at.is_some() || self.expected_raw.is_some()
    }

    /// Why a put must not go ahead against `fresh`, or `None` if the host
    /// is as the form saw it.
    pub fn conflict(&self, fresh: &HostListResponse) -> Option<&'static str> {
        let Some(current) = fresh.hosts.iter().find(|h| h.id == self.id) else {
            return Some("This host was removed on the server while you were editing it.");
        };
        let modified = !self.has_baseline()
            || current.updated_at != self.expected_updated_at
            || self.expected_raw.as_ref().is_some_and(|raw| raw != &current.raw);
        modified.then_some("This host was modified on the server while you were editing it.")
    }
}

pub const HOST_LIST_CHANGED: &str = "The shared host list changed while you were editing.";

pub enum HostEditPreflight {
    Ready { payload: Value },
    Conflict { list: HostListResponse, reason: &'static str, stale: bool },
}

#[allow(clippy::too_many_arguments)]
pub async fn prepare_host_edit(
    server: &str,
    name: &str,
    label: Option<&str>,
    guard: &EditGuard,
    shown: &str,
    desired_label: &str,
    primary_endpoint: &str,
    icon: Option<&str>,
    timeout: Duration,
) -> Result<HostEditPreflight, HostsError> {
    let list = list_endpoint(server, name, label, timeout).await?;
    if let Some(reason) = guard.conflict(&list) {
        return Ok(HostEditPreflight::Conflict { list, reason, stale: true });
    }
    let trimmed_label = desired_label.trim();
    if list.hosts.iter().any(|h| h.id != guard.id && h.label.trim().eq_ignore_ascii_case(trimmed_label)) {
        return Ok(HostEditPreflight::Conflict {
            list,
            reason: "Another host on the server already uses that name.",
            stale: false,
        });
    }
    // A delayed reply can carry a snapshot from before another client wrote.
    // Check again before handing the replacement to the caller for dispatch.
    let confirmed = list_endpoint(server, name, label, timeout).await?;
    let reason = guard.conflict(&confirmed).or_else(|| (confirmed.hash != list.hash).then_some(HOST_LIST_CHANGED));
    if let Some(reason) = reason {
        return Ok(HostEditPreflight::Conflict { list: confirmed, reason, stale: true });
    }
    let current = confirmed.hosts.iter().find(|h| h.id == guard.id).expect("guard checked the host ID");
    if !current.endpoints.iter().any(|ep| ep.trim() == shown) {
        return Ok(HostEditPreflight::Conflict { list: confirmed, reason: HOST_LIST_CHANGED, stale: true });
    }
    let payload =
        build_put_payload(Some((&current.raw, shown)), Some(&guard.id), trimmed_label, primary_endpoint, icon, None);
    Ok(HostEditPreflight::Ready { payload })
}

#[cfg(test)]
mod tests;
