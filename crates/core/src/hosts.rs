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
    server::{self, Target},
};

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
    (ev["type"].as_str() == Some("hosts_changed")).then(|| ev["payload"]["hash"].as_str().map(str::to_owned)).flatten()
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
mod tests {
    use std::sync::{
        Arc,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    };

    use futures_util::{SinkExt, StreamExt};
    use tokio::net::UnixListener;
    use tokio_tungstenite::{
        accept_hdr_async,
        tungstenite::{
            Message,
            handshake::server::{Request, Response},
        },
    };

    use super::*;
    use crate::control::{API_MIN_REVISION, API_REVISION};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            static SEQ: AtomicU64 = AtomicU64::new(0);
            let n = SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = PathBuf::from(format!("/var/tmp/rex-hosts-test-{}-{name}-{n}", std::process::id()));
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

    fn welcome_frame() -> Value {
        json!({
            "type": "welcome",
            "protocol": crate::control::CONTROL_SUBPROTOCOL,
            "api_revision": API_REVISION,
            "api_min_revision": API_MIN_REVISION,
            "api_server_revision": API_REVISION,
            "client": {"id": "c-1", "resumed": false}
        })
    }

    #[test]
    fn resolve_home_from_env_file_local_and_malformed() {
        let local = "/var/tmp/local.sock";
        let file = PathBuf::from("/var/tmp/state/rex/home.json");

        // Local default when neither REX_HOME nor home.json exists.
        assert_eq!(
            resolve_home_from(None, Some(file.clone()), None, local),
            HomeResolution::Configured {
                source: HomeSource::Local,
                endpoint: local.to_owned(),
                label: None,
                host_id: None,
            }
        );

        // NotFound IO error falls back silently to Local.
        assert_eq!(
            resolve_home_from(None, Some(file.clone()), Some(Err(std::io::Error::from(ErrorKind::NotFound))), local,),
            HomeResolution::Configured {
                source: HomeSource::Local,
                endpoint: local.to_owned(),
                label: None,
                host_id: None,
            }
        );

        // Valid home.json resolves Configured with metadata.
        let valid_json = r#"{"version":1,"endpoint":"https://home.ts.net","label":"Home A","host_id":"srv-1"}"#;
        assert_eq!(
            resolve_home_from(None, Some(file.clone()), Some(Ok(valid_json.to_owned())), local),
            HomeResolution::Configured {
                source: HomeSource::File(file.clone()),
                endpoint: "https://home.ts.net".to_owned(),
                label: Some("Home A".to_owned()),
                host_id: Some("srv-1".to_owned()),
            }
        );

        // REX_HOME overrides valid home.json.
        assert_eq!(
            resolve_home_from(Some("ssh://home-box"), Some(file.clone()), Some(Ok(valid_json.to_owned())), local,),
            HomeResolution::Configured {
                source: HomeSource::Env,
                endpoint: "ssh://home-box".to_owned(),
                label: None,
                host_id: None,
            }
        );

        // Malformed REX_HOME reports Malformed without leaking raw scheme details and falls back.
        let bad_env = resolve_home_from(Some("ftp://secret.internal"), Some(file.clone()), None, local);
        assert!(matches!(
            &bad_env,
            HomeResolution::Malformed { source: HomeSource::Env, reason, fallback_local }
                if fallback_local == local && !reason.contains("secret.internal")
        ));

        // Malformed home.json (bad JSON or unsupported version) reports Malformed.
        let bad_json = resolve_home_from(None, Some(file.clone()), Some(Ok("{not json".into())), local);
        assert!(matches!(bad_json, HomeResolution::Malformed { source: HomeSource::File(_), .. }));
        let bad_ver = resolve_home_from(
            None,
            Some(file),
            Some(Ok(r#"{"version":2,"endpoint":"https://secret.ts.net"}"#.into())),
            local,
        );
        assert!(matches!(
            &bad_ver,
            HomeResolution::Malformed { source: HomeSource::File(_), reason, .. }
                if reason.contains('2') && !reason.contains("secret.ts.net")
        ));
    }

    #[test]
    fn build_put_payload_preserves_unknown_fields_and_extra_endpoints_and_drops_server_managed() {
        let existing = json!({
            "id": "host:studio",
            "label": "Old Studio",
            "endpoints": ["https://old.ts.net", "https://backup.ts.net", "ssh://studio"],
            "icon": "server",
            "host_id": "srv-studio",
            "added_from": "laptop",
            "updated_at": "2026-11-24T00:00:00Z",
            "source": "init.lua",
            "custom_tag": "preserve-me",
            "nested": {"flag": true}
        });
        let out = build_put_payload(
            Some((&existing, "https://old.ts.net")),
            Some("host:studio"),
            "New Studio",
            "https://new.ts.net",
            Some("cloud"),
            Some("ignored-on-edit"),
        );
        assert_eq!(out["id"], "host:studio");
        assert_eq!(out["label"], "New Studio");
        assert_eq!(out["endpoints"], json!(["https://new.ts.net", "https://backup.ts.net", "ssh://studio"]));
        assert_eq!(out["icon"], "cloud");
        assert_eq!(out["host_id"], "srv-studio");
        assert_eq!(out["added_from"], "laptop");
        assert_eq!(out["custom_tag"], "preserve-me");
        assert_eq!(out["nested"], json!({"flag": true}));
        assert!(out.get("source").is_none());
        assert!(out.get("updated_at").is_none());

        let fresh = build_put_payload(None, None, "Gamma", "https://gamma.ts.net", Some("globe"), Some("rex-gui"));
        assert!(fresh.get("id").is_none());
        assert_eq!(fresh["label"], "Gamma");
        assert_eq!(fresh["endpoints"], json!(["https://gamma.ts.net"]));
        assert_eq!(fresh["added_from"], "rex-gui");
    }

    #[test]
    fn check_home_endpoint_rejects_unix_and_ssh_userinfo() {
        assert_eq!(check_home_endpoint("https://studio.ts.net"), Ok(()));
        assert_eq!(check_home_endpoint("ssh://studio"), Ok(()));
        assert_eq!(check_home_endpoint("ssh://studio:2222"), Ok(()));
        assert_eq!(check_home_endpoint("/run/user/1000/rex/server.sock"), Err(HomeEndpointIssue::UnixSocket));
        assert_eq!(check_home_endpoint("unix:///tmp/rex.sock"), Err(HomeEndpointIssue::UnixSocket));
        assert_eq!(check_home_endpoint("ssh://fixture-pilot@studio.invalid"), Err(HomeEndpointIssue::SshUserInfo));
        assert_eq!(
            check_home_endpoint("https://fixture-pilot@studio.example.test"),
            Err(HomeEndpointIssue::UrlUserInfo)
        );
    }

    #[test]
    fn keeps_a_shared_host_with_only_refused_endpoints_visible_for_repair() {
        let refused = "https://fixture.invalid?token=SYNTHETIC_QUERY";
        let valid = "https://studio.example.test";
        let home = "https://home.example.test";
        let mut host = parse_server_host(&json!({"id":"lab", "label":"Lab", "endpoints":[refused]})).unwrap();
        let visible = |host| merge_server_host_lists(home, home, &[host], None);
        assert_eq!(visible(host.clone())[0].primary_endpoint, refused);
        host.endpoints.push(valid.into());
        assert_eq!(visible(host)[0].primary_endpoint, valid);
    }

    #[test]
    fn merge_server_host_lists_local_wins_on_label_collision_and_skips_missing_unix_endpoint() {
        let tmp = TempDir::new("unix-pick");
        let existing_sock = tmp.sock();
        std::fs::write(&existing_sock, "").unwrap();
        let missing_sock = tmp.0.join("missing.sock").to_string_lossy().into_owned();

        let home_hosts = vec![
            ServerHost {
                id: "h-studio".into(),
                label: "Studio".into(),
                endpoints: vec![format!("unix://{missing_sock}"), "https://studio-home.ts.net".into()],
                icon: Some("server".into()),
                host_id: None,
                added_from: None,
                updated_at: Some("t1".into()),
                source: None,
                raw: json!({"id": "h-studio"}),
            },
            ServerHost {
                id: "h-lab".into(),
                label: "Lab".into(),
                endpoints: vec![format!("unix://{missing_sock}"), "ssh://lab".into()],
                icon: Some("cloud".into()),
                host_id: None,
                added_from: None,
                updated_at: None,
                source: None,
                raw: json!({"id": "h-lab"}),
            },
            ServerHost {
                id: "h-empty".into(),
                label: "Empty".into(),
                endpoints: vec![],
                icon: None,
                host_id: None,
                added_from: None,
                updated_at: None,
                source: None,
                raw: json!({"id": "h-empty"}),
            },
        ];

        let local_hosts = vec![ServerHost {
            id: "l-studio".into(),
            label: "studio".into(),
            endpoints: vec![format!("unix://{existing_sock}"), "https://studio-local.ts.net".into()],
            icon: Some("laptop".into()),
            host_id: None,
            added_from: None,
            updated_at: Some("t2".into()),
            source: Some("init.lua".into()),
            raw: json!({"id": "l-studio"}),
        }];

        let merged = merge_server_host_lists(
            "https://home.ts.net",
            "https://home.ts.net",
            &home_hosts,
            Some(("/var/tmp/local.sock", "/var/tmp/local.sock", &local_hosts)),
        );
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0].host.id, "h-lab");
        assert_eq!(merged[0].primary_endpoint, "ssh://lab");
        assert!(!merged[0].is_local_server);

        // Local Studio wins case-insensitively over home Studio and picks the existing unix endpoint.
        assert_eq!(merged[1].host.id, "l-studio");
        assert_eq!(merged[1].primary_endpoint, format!("unix://{existing_sock}"));
        assert!(merged[1].is_local_server);
    }

    #[test]
    fn parse_hosts_changed_and_malformed_list_handling() {
        assert_eq!(
            parse_hosts_changed(&json!({"type": "hosts_changed", "payload": {"hash": "abc123"}})),
            Some("abc123".into())
        );
        assert_eq!(parse_hosts_changed(&json!({"type": "other", "payload": {"hash": "abc123"}})), None);
        assert_eq!(parse_host_list_response(&json!({})), Err(HostsError::MalformedPayload));
        assert_eq!(parse_host_list_response(&json!({"hosts": []})), Err(HostsError::MalformedPayload));

        let parsed = parse_host_list_response(&json!({
            "hosts": [
                {"id": "", "label": "Bad", "endpoints": ["https://bad.ts.net"]},
                {"id": "ok", "label": "Studio", "endpoints": ["https://studio.ts.net"], "custom": 7}
            ],
            "hash": "h1",
            "diagnostics": [{"severity": "warning", "source": "init.lua", "message": "duplicate"}]
        }))
        .unwrap();
        assert_eq!(parsed.hosts.len(), 1);
        assert_eq!(parsed.hosts[0].id, "ok");
        assert_eq!(parsed.hosts[0].raw["custom"], 7);
        assert_eq!(parsed.diagnostics.len(), 1);
        assert_eq!(parsed.diagnostics[0].source.as_deref(), Some("init.lua"));
    }

    fn host(id: &str, label: &str, endpoints: &[&str]) -> ServerHost {
        ServerHost {
            id: id.into(),
            label: label.into(),
            endpoints: endpoints.iter().map(|e| (*e).to_owned()).collect(),
            icon: None,
            host_id: None,
            added_from: None,
            updated_at: None,
            source: None,
            raw: json!({"id": id}),
        }
    }

    #[test]
    fn only_a_server_on_this_computer_lists_socket_hosts() {
        let tmp = TempDir::new("socket-origin");
        let sock = tmp.sock();
        let studio_sock = tmp.0.join("studio.sock").to_string_lossy().into_owned();
        for path in [&sock, &studio_sock] {
            std::fs::write(path, "").unwrap();
        }
        let local = "/var/tmp/local.sock";
        let hosts = vec![
            host("lab", "Lab", &[&sock]),
            host("studio", "Studio", &[&format!("unix://{studio_sock}"), "ssh://studio.example.test"]),
        ];
        let endpoints = |records: Vec<SyncedHostRecord>| {
            records.into_iter().map(|r| (r.host.id, r.primary_endpoint)).collect::<Vec<_>>()
        };

        let home = "https://home.example.test";
        let from_home = merge_server_host_lists(home, home, &hosts, Some((local, local, &[])));
        assert_eq!(endpoints(from_home), [("studio".to_owned(), "ssh://studio.example.test".to_owned())]);
        let ssh_home = "ssh://home.example.test";
        let from_ssh_home = visible_host_records(ssh_home, ssh_home, false, &hosts, []);
        assert_eq!(endpoints(from_ssh_home), [("studio".to_owned(), "ssh://studio.example.test".to_owned())]);

        // This computer's own server, as the home or beside another one.
        let socket_rows = [("lab".to_owned(), sock.clone()), ("studio".to_owned(), format!("unix://{studio_sock}"))];
        assert_eq!(endpoints(merge_server_host_lists(local, local, &hosts, None)), socket_rows);
        assert_eq!(endpoints(merge_server_host_lists(home, home, &[], Some((local, local, &hosts)))), socket_rows);
    }

    #[test]
    fn a_listed_host_cannot_take_the_local_servers_name() {
        let hosts = vec![
            host("fake", "This Computer", &["ssh://lab.example.test"]),
            host("fake-lower", " this computer ", &["ssh://lab2.example.test"]),
            // Characters with no visible width, and a doubled space, read as the
            // same name on screen.
            host("fake-zero-width", "This Computer\u{200b}", &["ssh://lab4.example.test"]),
            host("fake-double-space", "This  Computer", &["ssh://lab5.example.test"]),
            host("fake-nbsp", "This\u{a0}Computer", &["ssh://lab6.example.test"]),
            host("real", "This Computer Lab", &["ssh://lab3.example.test"]),
        ];
        for origin in ["https://home.example.test", "/var/tmp/local.sock"] {
            let records = merge_server_host_lists(origin, origin, &hosts, None);
            let ids: Vec<&str> = records.iter().map(|r| r.host.id.as_str()).collect();
            assert_eq!(ids, ["real"], "{origin}");
        }
    }

    #[test]
    fn default_ignorables_cannot_disguise_the_local_name_on_lists_or_replies() {
        let origin = "https://home.example.invalid";
        for suffix in ['\u{2065}', '\u{fff0}'] {
            let label = format!("{THIS_COMPUTER}{suffix}");
            let hosts = [host("alpha", &label, &["ssh://alpha.example.invalid"])];
            let rows = visible_host_records(origin, origin, false, &hosts, []);
            assert!(rows.is_empty(), "{suffix:?}");
            assert_eq!(synced_name(&label, "Lab Alpha"), "Lab Alpha", "{suffix:?}");
        }
    }

    #[test]
    fn host_labels_keep_visible_distinctions() {
        let local = "/var/tmp/local.sock";
        let home = "https://home.example.invalid";
        let here = [host("a", "LabA", &["ssh://a.example.invalid"])];
        let there = [
            host("b", "Lab-A", &["ssh://b.example.invalid"]),
            host("c", "This Computer!", &["ssh://c.example.invalid"]),
            host("d", "This Computer★", &["ssh://d.example.invalid"]),
            host("e", " labA ", &["ssh://e.example.invalid"]),
            host("f", "Th\u{200d}is\u{a0}  COMPU\u{2060}TER", &["ssh://f.example.invalid"]),
        ];
        let rows = merge_server_host_lists(home, home, &there, Some((local, local, &here)));
        assert_eq!(rows.iter().map(|row| row.host.id.as_str()).collect::<Vec<_>>(), ["b", "c", "d", "a"]);
    }

    #[test]
    fn a_reply_cannot_rename_a_row_to_the_local_servers_name() {
        assert_eq!(synced_name("This Computer\u{200b}", "Lab Alpha"), "Lab Alpha");
        assert_eq!(synced_name(" this  computer ", "Lab Alpha"), "Lab Alpha");
        assert_eq!(synced_name("This Computer Lab", "Lab Alpha"), "This Computer Lab");
    }

    #[test]
    fn null_hosts_and_endpoints_read_as_empty() {
        let empty = parse_host_list_response(&json!({"hosts": null, "hash": "h0"})).unwrap();
        assert!(empty.hosts.is_empty());
        assert_eq!(empty.hash, "h0");
        let parsed = parse_host_list_response(&json!({
            "hosts": [{"id": "a", "label": "A", "endpoints": null}],
            "hash": "h1"
        }))
        .unwrap();
        assert_eq!(parsed.hosts.len(), 1);
        assert!(parsed.hosts[0].endpoints.is_empty());
        assert_eq!(parse_host_list_response(&json!({"hash": "h"})), Err(HostsError::MalformedPayload));
    }

    #[test]
    fn merge_dedupes_ids_and_addresses_across_lists() {
        let local = vec![host("same-id", "Studio", &["https://studio.ts.net"])];
        let home = vec![
            host("same-id", "Studio Home", &["https://elsewhere.ts.net"]),
            host("other-id", "Studio Bare", &["studio.ts.net"]),
            host("lab", "Lab", &["https://lab.ts.net"]),
            host("lab-again", "Lab Again", &["https://LAB.ts.net/"]),
        ];
        let merged = merge_server_host_lists(
            "https://home.ts.net",
            "https://home.ts.net",
            &home,
            Some(("/var/tmp/local.sock", "/var/tmp/local.sock", &local)),
        );
        let ids: Vec<&str> = merged.iter().map(|r| r.host.id.as_str()).collect();
        assert_eq!(ids, vec!["lab", "same-id"]);
        assert!(merged[1].is_local_server);
    }

    #[test]
    fn promoting_a_backup_removes_only_other_copies_of_the_new_address() {
        let shown = "ssh://alpha.example.invalid";
        let new = "https://beta.example.invalid";
        let alias = "wss://BETA.example.invalid:443/";
        let socket = "/var/tmp/lab.sock";
        let other = "ssh://gamma.example.invalid";
        let endpoints = json!([socket, alias, other, shown, new, "  ssh://delta.example.invalid  "]);
        let raw = json!({"endpoints": endpoints});
        let edit = |address| build_put_payload(Some((&raw, shown)), Some("alpha"), "Lab Beta", address, None, None);
        assert_eq!(edit(shown)["endpoints"], endpoints);
        assert_eq!(edit(new)["endpoints"], json!([socket, other, new, "  ssh://delta.example.invalid  "]));
    }

    #[test]
    fn build_put_payload_replaces_the_shown_endpoint_in_place() {
        // The first endpoint is one this client can't parse, so the row shows the second.
        let existing = json!({"id": "h", "label": "H", "endpoints": ["quic://h", "https://h.ts.net", "ssh://h"]});
        let out =
            build_put_payload(Some((&existing, "https://h.ts.net")), Some("h"), "H", "https://h.ts.net", None, None);
        assert_eq!(out["endpoints"], json!(["quic://h", "https://h.ts.net", "ssh://h"]));
        let moved =
            build_put_payload(Some((&existing, "https://h.ts.net")), Some("h"), "H", "https://new.ts.net", None, None);
        assert_eq!(moved["endpoints"], json!(["quic://h", "https://new.ts.net", "ssh://h"]));
    }

    #[test]
    fn edit_guard_without_baseline_always_conflicts_and_rebuilt_guard_does_not() {
        let list = HostListResponse {
            hosts: vec![ServerHost { updated_at: Some("t5".into()), ..host("h", "H", &["https://h.ts.net"]) }],
            hash: "hash-5".into(),
            diagnostics: Vec::new(),
        };
        let blind =
            EditGuard { id: "h".into(), expected_updated_at: None, expected_list_hash: None, expected_raw: None };
        assert!(!blind.has_baseline());
        assert!(blind.conflict(&list).is_some());
        let rebuilt = EditGuard::from_list("h", &list).unwrap();
        assert!(rebuilt.has_baseline());
        assert_eq!(rebuilt.conflict(&list), None);
        assert!(EditGuard::from_list("gone", &list).is_none());
        let removed = HostListResponse { hosts: Vec::new(), ..list };
        assert!(rebuilt.conflict(&removed).is_some_and(|r| r.contains("removed")));
    }

    #[test]
    fn broken_hosts_file_conflict_is_not_reported_as_a_host_change() {
        let msg = sanitize_conflict_message("hosts.json: invalid character at line 3 (label)");
        assert!(msg.contains("damaged"));
        assert!(!msg.contains("hosts.json"));
        assert!(sanitize_conflict_message("label \"studio\" is taken").contains("name"));
    }

    #[allow(clippy::result_large_err)]
    async fn accept_one(listener: &UnixListener) -> tokio_tungstenite::WebSocketStream<tokio::net::UnixStream> {
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = accept_hdr_async(stream, |req: &Request, mut resp: Response| {
            let proto = req.headers().get("Sec-WebSocket-Protocol").unwrap().clone();
            resp.headers_mut().insert("Sec-WebSocket-Protocol", proto);
            Ok(resp)
        })
        .await
        .unwrap();
        let _hello = ws.next().await.unwrap().unwrap();
        ws.send(Message::text(welcome_frame().to_string())).await.unwrap();
        ws
    }

    async fn recv_json(ws: &mut tokio_tungstenite::WebSocketStream<tokio::net::UnixStream>) -> Value {
        let msg = ws.next().await.unwrap().unwrap();
        serde_json::from_str(msg.into_text().unwrap().as_str()).unwrap()
    }

    #[tokio::test]
    async fn lost_write_replies_read_back_the_host_list() {
        let tmp = TempDir::new("lost-write");
        let sock = tmp.sock();
        let listener = UnixListener::bind(&sock).unwrap();
        let host = json!({"id": "h", "label": "Studio", "endpoints": ["https://studio.example.test"]});
        let stored = host.clone();
        let peer = tokio::spawn(async move {
            for method in ["hosts.put", "hosts.remove"] {
                let mut ws = accept_one(&listener).await;
                assert_eq!(recv_json(&mut ws).await["method"], method);
                if method == "hosts.put" {
                    ws.close(None).await.unwrap();
                }
                drop(ws);
                let mut ws = accept_one(&listener).await;
                let read = recv_json(&mut ws).await;
                assert_eq!(read["method"], "hosts.list");
                let hosts = if method == "hosts.put" { vec![&stored] } else { vec![] };
                ws.send(Message::text(
                    json!({"type":"response", "id":read["id"],
                    "payload":{"hosts":hosts, "hash":"current"}})
                    .to_string(),
                ))
                .await
                .unwrap();
            }
        });
        let timeout = Duration::from_secs(2);
        let added = put_endpoint(&sock, "rex-gui", None, host.clone(), timeout).await.unwrap_err();
        let HostsError::UnconfirmedWrite { fresh_list: Some(list) } = added else { panic!("{added:?}") };
        assert_eq!(list.hosts[0].raw, host);
        let removed = remove_endpoint(&sock, "rex-gui", None, "h", timeout).await.unwrap_err();
        let HostsError::UnconfirmedWrite { fresh_list: Some(list) } = removed else { panic!("{removed:?}") };
        assert!(list.hosts.is_empty());
        peer.await.unwrap();
    }

    #[tokio::test]
    async fn lost_write_stays_unconfirmed_when_readback_fails() {
        let tmp = TempDir::new("lost-readback");
        let sock = tmp.sock();
        let listener = UnixListener::bind(&sock).unwrap();
        let peer = tokio::spawn(async move {
            for method in ["hosts.remove", "hosts.list"] {
                let mut ws = accept_one(&listener).await;
                assert_eq!(recv_json(&mut ws).await["method"], method);
            }
        });
        let err = remove_endpoint(&sock, "rex-gui", None, "h", Duration::from_secs(2)).await.unwrap_err();
        assert_eq!(err, HostsError::UnconfirmedWrite { fresh_list: None });
        peer.await.unwrap();
    }

    #[tokio::test]
    async fn host_write_disconnected_before_welcome_is_a_connection_failure() {
        let tmp = TempDir::new("lost-handshake");
        let sock = tmp.sock();
        let listener = UnixListener::bind(&sock).unwrap();
        let peer = tokio::spawn(async move { drop(listener.accept().await.unwrap()) });
        let err = remove_endpoint(&sock, "rex-gui", None, "h", Duration::from_secs(2)).await.unwrap_err();
        assert!(matches!(err, HostsError::Connect(_)), "{err:?}");
        peer.await.unwrap();
    }

    #[tokio::test]
    async fn hosts_list_put_remove_round_trip() {
        let tmp = TempDir::new("roundtrip");
        let sock = tmp.sock();
        let listener = UnixListener::bind(&sock).unwrap();

        let srv = tokio::spawn(async move {
            // 1. hosts.list
            let mut ws = accept_one(&listener).await;
            let req = recv_json(&mut ws).await;
            assert_eq!(req["method"], "hosts.list");
            ws.send(Message::text(
                json!({
                    "type": "response",
                    "id": req["id"],
                    "payload": {
                        "hosts": [{
                            "id": "host:1",
                            "label": "Studio",
                            "endpoints": ["https://studio.ts.net", "ssh://studio"],
                            "updated_at": "t1",
                            "custom": "keep"
                        }],
                        "hash": "hash-1"
                    }
                })
                .to_string(),
            ))
            .await
            .unwrap();
            let _ = ws.next().await;

            // 2. hosts.put
            let mut ws = accept_one(&listener).await;
            let req = recv_json(&mut ws).await;
            assert_eq!(req["method"], "hosts.put");
            assert_eq!(req["payload"]["host"]["label"], "Studio Renamed");
            assert!(req["payload"]["host"].get("updated_at").is_none());
            ws.send(Message::text(
                json!({
                    "type": "response",
                    "id": req["id"],
                    "payload": {
                        "host": {
                            "id": "host:1",
                            "label": "Studio Renamed",
                            "endpoints": ["https://studio.ts.net", "ssh://studio"],
                            "updated_at": "t2",
                            "custom": "keep"
                        },
                        "hash": "hash-2"
                    }
                })
                .to_string(),
            ))
            .await
            .unwrap();
            let _ = ws.next().await;

            // 3. hosts.remove
            let mut ws = accept_one(&listener).await;
            let req = recv_json(&mut ws).await;
            assert_eq!(req["method"], "hosts.remove");
            assert_eq!(req["payload"]["id"], "host:1");
            ws.send(Message::text(
                json!({"type": "response", "id": req["id"], "payload": {"removed": true, "hash": "hash-3"}})
                    .to_string(),
            ))
            .await
            .unwrap();
            let _ = ws.next().await;
        });

        let listed = list_endpoint(&sock, "rex-gui", None, Duration::from_secs(2)).await.unwrap();
        assert_eq!(listed.hash, "hash-1");
        assert_eq!(listed.hosts[0].raw["custom"], "keep");

        let put_payload = build_put_payload(
            Some((&listed.hosts[0].raw, "https://studio.ts.net")),
            Some("host:1"),
            "Studio Renamed",
            "https://studio.ts.net",
            None,
            None,
        );
        let saved = put_endpoint(&sock, "rex-gui", None, put_payload, Duration::from_secs(2)).await.unwrap();
        assert_eq!(saved.hash, "hash-2");
        assert_eq!(saved.host.label, "Studio Renamed");

        let removed = remove_endpoint(&sock, "rex-gui", None, "host:1", Duration::from_secs(2)).await.unwrap();
        assert!(removed.removed);
        assert_eq!(removed.hash, "hash-3");

        srv.await.unwrap();
    }

    /// Answers every connection: hosts.list with `list`, hosts.put by
    /// storing the host as sent. Counts the puts.
    fn serve_hosts(listener: UnixListener, list: Value, puts: Arc<AtomicUsize>) -> tokio::task::JoinHandle<()> {
        tokio::spawn(async move {
            loop {
                let mut ws = accept_one(&listener).await;
                let req = recv_json(&mut ws).await;
                let payload = match req["method"].as_str() {
                    Some("hosts.list") => list.clone(),
                    Some("hosts.put") => {
                        puts.fetch_add(1, Ordering::SeqCst);
                        let mut host = req["payload"]["host"].clone();
                        host["updated_at"] = json!("t3");
                        json!({"host": host, "hash": "hash-3"})
                    }
                    other => panic!("unexpected method {other:?}"),
                };
                ws.send(Message::text(json!({"type": "response", "id": req["id"], "payload": payload}).to_string()))
                    .await
                    .unwrap();
                let _ = ws.next().await;
            }
        })
    }

    #[tokio::test]
    async fn host_edit_preserves_endpoints_hidden_by_sync() {
        let tmp = TempDir::new("edit-slot");
        let sock = tmp.sock();
        let listener = UnixListener::bind(&sock).unwrap();
        let ssh = "ssh://alpha.example.invalid";
        let backup = "https://backup.example.invalid";
        let endpoints = json!([sock, ssh, backup]);
        let wire = json!({"hash": "one", "hosts": [{"id": "alpha", "label": "Lab Alpha", "endpoints": endpoints}]});
        let list = parse_host_list_response(&wire).unwrap();
        let guard = EditGuard::from_list("alpha", &list).unwrap();
        // Only the mock RPC uses the listener. The form came from a network list.
        let shown = synced_endpoint("https://home.example.invalid", &list.hosts[0].endpoints).unwrap();
        assert_eq!(shown, ssh);
        let srv = serve_hosts(listener, wire, Arc::default());
        let new = "ssh://new.example.invalid";
        for (address, expected) in [(ssh, endpoints), (new, json!([sock, new, backup]))] {
            let result = prepare_host_edit(
                &sock,
                "rex-gui",
                None,
                &guard,
                &shown,
                "Lab Beta",
                address,
                None,
                Duration::from_secs(2),
            )
            .await
            .unwrap();
            let HostEditPreflight::Ready { payload } = result else { panic!("expected a prepared edit") };
            assert_eq!(payload["endpoints"], expected);
        }
        srv.abort();
    }

    #[tokio::test]
    async fn put_checked_refuses_concurrent_edit_without_sending_put() {
        let tmp = TempDir::new("concurrent");
        let sock = tmp.sock();
        let listener = UnixListener::bind(&sock).unwrap();
        let puts = Arc::new(AtomicUsize::new(0));
        // Someone else changed Studio after the form opened at t1.
        let server_list = json!({
            "hosts": [{
                "id": "host:1",
                "label": "Studio External",
                "endpoints": ["https://studio.ts.net"],
                "updated_at": "t2"
            }],
            "hash": "hash-2"
        });
        let srv = serve_hosts(listener, server_list.clone(), Arc::clone(&puts));
        let prepare = |guard: EditGuard| {
            let sock = sock.clone();
            async move {
                prepare_host_edit(
                    &sock,
                    "rex-gui",
                    None,
                    &guard,
                    "https://studio.ts.net",
                    "Studio Local Edit",
                    "https://studio.ts.net",
                    None,
                    Duration::from_secs(2),
                )
                .await
                .unwrap()
            }
        };

        let stale = EditGuard {
            id: "host:1".into(),
            expected_updated_at: Some("t1".into()),
            expected_list_hash: Some("hash-1".into()),
            expected_raw: None,
        };
        match prepare(stale).await {
            HostEditPreflight::Conflict { reason, list, stale: true } => {
                assert!(reason.contains("modified on the server"));
                assert_eq!(list.hosts[0].label, "Studio External");
            }
            _ => panic!("expected a stale preflight"),
        }
        assert_eq!(puts.load(Ordering::SeqCst), 0);

        // The same server takes a put once the guard is rebuilt from its list.
        let fresh = parse_host_list_response(&server_list).unwrap();
        let rebuilt = EditGuard::from_list("host:1", &fresh).unwrap();
        let HostEditPreflight::Ready { payload } = prepare(rebuilt).await else {
            panic!("expected preflight to accept the refreshed host");
        };
        let response = put_endpoint(&sock, "rex-gui", None, payload, Duration::from_secs(2)).await.unwrap();
        assert_eq!(response.host.label, "Studio Local Edit");
        assert_eq!(puts.load(Ordering::SeqCst), 1);
        srv.abort();
    }

    #[tokio::test]
    async fn hosts_rpc_degrades_on_not_supported() {
        let tmp = TempDir::new("unsupported");
        let sock = tmp.sock();
        let listener = UnixListener::bind(&sock).unwrap();

        let srv = tokio::spawn(async move {
            let mut ws = accept_one(&listener).await;
            let req = recv_json(&mut ws).await;
            ws.send(Message::text(
                json!({
                    "type": "response",
                    "id": req["id"],
                    "error": {"code": "not_supported", "message": "hosts disabled"}
                })
                .to_string(),
            ))
            .await
            .unwrap();
            let _ = ws.next().await;
        });

        let err = list_endpoint(&sock, "rex-gui", None, Duration::from_secs(2)).await.unwrap_err();
        assert_eq!(err, HostsError::Unsupported);
        srv.await.unwrap();
    }
}
