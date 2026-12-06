//! Parses server metadata and handles server and Tailscale settings calls for the clients.

use anyhow::Result;
use serde_json::{Value, json};

use crate::control::Control;

/// What `server.version` says about the running server.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ServerVersion {
    pub rex_version: String,
    pub platform: String,
    pub commit: String,
    pub api_revision: u64,
    pub api_min_revision: u64,
}

impl ServerVersion {
    pub fn parse(v: &Value) -> Self {
        let text = |k: &str| v[k].as_str().unwrap_or_default().to_owned();
        Self {
            rex_version: text("rex_version"),
            platform: text("platform"),
            commit: text("commit"),
            api_revision: v["api_revision"].as_u64().unwrap_or_default(),
            api_min_revision: v["api_min_revision"].as_u64().unwrap_or_default(),
        }
    }
}

pub async fn server_version(ctl: &Control) -> Result<ServerVersion> {
    Ok(ServerVersion::parse(&ctl.call("server.version", json!({})).await?))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TailscaleState {
    #[default]
    Disabled,
    Starting,
    NeedsLogin,
    NeedsMachineApproval,
    Running,
}

impl TailscaleState {
    pub fn parse(s: &str) -> Self {
        // API r9: display any unknown value as starting.
        Self::parse_known(s).unwrap_or(Self::Starting)
    }

    fn parse_known(s: &str) -> Option<Self> {
        Some(match s {
            "disabled" => Self::Disabled,
            "starting" => Self::Starting,
            "needs_login" => Self::NeedsLogin,
            "needs_machine_approval" => Self::NeedsMachineApproval,
            "running" => Self::Running,
            _ => return None,
        })
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Disabled => "Disabled",
            Self::Starting => "Starting…",
            Self::NeedsLogin => "Sign-in required",
            Self::NeedsMachineApproval => "Approval required",
            Self::Running => "Running",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TailscaleHttpsState {
    #[default]
    Pending,
    Available,
}

impl TailscaleHttpsState {
    pub fn parse(s: &str) -> Self {
        match s {
            "available" => Self::Available,
            // API r9: treat any unknown value as pending.
            _ => Self::Pending,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TailscaleHttps {
    pub state: TailscaleHttpsState,
    pub url: Option<String>,
}

impl TailscaleHttps {
    pub fn parse(v: &Value) -> Self {
        Self { state: TailscaleHttpsState::parse(v["state"].as_str().unwrap_or_default()), url: non_empty(&v["url"]) }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TailscaleStatus {
    pub error: Option<String>,
    pub state: TailscaleState,
    state_known: bool,
    pub dns_name: Option<String>,
    pub auth_url: Option<String>,
    pub account_login: Option<String>,
    pub tailnet_name: Option<String>,
    pub allow_tailnet_members: bool,
    pub tags: Vec<String>,
    pub https: Option<TailscaleHttps>,
}

impl TailscaleStatus {
    pub fn parse(v: &Value) -> Self {
        let tags = v["tags"].as_array().map(|a| a.iter().filter_map(non_empty).collect()).unwrap_or_default();
        let reported = v["state"].as_str();
        let state = reported.and_then(TailscaleState::parse_known);
        Self {
            error: non_empty(&v["error"]),
            state: state.unwrap_or(if reported.is_some() {
                TailscaleState::Starting
            } else {
                TailscaleState::Disabled
            }),
            state_known: state.is_some(),
            dns_name: non_empty(&v["dns_name"]),
            auth_url: non_empty(&v["auth_url"]),
            account_login: non_empty(&v["account"]["login_name"]),
            tailnet_name: non_empty(&v["tailnet_name"]),
            allow_tailnet_members: v["allow_tailnet_members"].as_bool().unwrap_or(false),
            tags,
            https: v.get("https").filter(|h| h.is_object()).map(TailscaleHttps::parse),
        }
    }

    /// A display fallback is not evidence of a Tailscale transition.
    pub fn reported_state(&self) -> Option<TailscaleState> {
        self.state_known.then_some(self.state)
    }

    pub fn is_enabled(&self) -> bool {
        self.state != TailscaleState::Disabled
    }

    pub fn limit_access(&self) -> bool {
        !self.allow_tailnet_members
    }

    pub fn short_hostname(&self) -> Option<&str> {
        let dns = self.dns_name.as_deref()?;
        dns.split('.').next().filter(|s| !s.is_empty())
    }

    /// The address another device pairs with, as `rex server tailscale
    /// pair` shows it: the tailnet HTTPS address, once Tailscale runs and
    /// its certificate is ready. Otherwise why pairing has to wait.
    pub fn pairing_url(&self) -> Result<String, &'static str> {
        match self.state {
            TailscaleState::Disabled => return Err("Turn on Tailscale to pair another device."),
            TailscaleState::Running => {}
            _ => return Err("Tailscale isn't connected yet."),
        }
        self.https
            .as_ref()
            .filter(|h| h.state == TailscaleHttpsState::Available)
            .and_then(|h| h.url.clone())
            .ok_or("Waiting for the tailnet HTTPS certificate.")
    }

    pub fn reachable_url(&self) -> Option<String> {
        if let Some(url) =
            self.https.as_ref().filter(|h| h.state == TailscaleHttpsState::Available).and_then(|h| h.url.as_ref())
        {
            return Some(url.clone());
        }
        self.dns_name.as_ref().map(|d| format!("https://{d}"))
    }
}

/// A listener as reported by the server, not an address for the client to dial.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ServerListener {
    pub endpoint: Option<String>,
    pub transport: Option<String>,
    pub addresses: Vec<String>,
}

impl ServerListener {
    fn parse(v: &Value) -> Self {
        let text = |k: &str| v[k].as_str().map(str::to_owned);
        Self {
            endpoint: text("endpoint"),
            transport: text("transport"),
            addresses: v["addresses"]
                .as_array()
                .map(|values| values.iter().filter_map(Value::as_str).map(str::to_owned).collect())
                .unwrap_or_default(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ServerStatus {
    pub pid: u64,
    pub instance_id: String,
    pub host_id: Option<String>,
    pub started_at: String,
    pub exit_empty: bool,
    pub session_count: u64,
    pub tailscale: Option<TailscaleStatus>,
    pub listeners: Vec<ServerListener>,
    pub api_revision: u64,
    pub api_min_revision: u64,
    pub config_generation: u64,
    pub config_hash: String,
}

impl ServerStatus {
    pub fn parse(v: &Value) -> Self {
        Self {
            pid: v["pid"].as_u64().unwrap_or_default(),
            instance_id: v["instance_id"].as_str().unwrap_or_default().to_owned(),
            host_id: non_empty(&v["host_id"]),
            started_at: v["started_at"].as_str().unwrap_or_default().to_owned(),
            exit_empty: v["exit_empty"].as_bool().unwrap_or(false),
            session_count: v["session_count"].as_u64().unwrap_or_default(),
            tailscale: v.get("tailscale").filter(|t| t.is_object()).map(TailscaleStatus::parse),
            listeners: v["listeners"]
                .as_array()
                .map(|values| values.iter().filter(|entry| entry.is_object()).map(ServerListener::parse).collect())
                .unwrap_or_default(),
            api_revision: v["api_revision"].as_u64().unwrap_or_default(),
            api_min_revision: v["api_min_revision"].as_u64().unwrap_or_default(),
            config_generation: v["config"]["generation"].as_u64().unwrap_or_default(),
            config_hash: v["config"]["hash"].as_str().unwrap_or_default().to_owned(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ServerWhoami {
    pub principal_kind: String,
    pub transport: String,
    pub display: String,
    pub account: Option<String>,
}

impl ServerWhoami {
    pub fn parse(v: &Value) -> Self {
        let p = &v["principal"];
        Self {
            principal_kind: p["kind"].as_str().unwrap_or_default().to_owned(),
            transport: p["transport"].as_str().unwrap_or_default().to_owned(),
            display: p["display"].as_str().unwrap_or_default().to_owned(),
            account: non_empty(&v["account"]),
        }
    }
}

fn non_empty(v: &Value) -> Option<String> {
    v.as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned)
}

/// Checks API r9 `server.tailscale.rename` / `enable` hostname rules:
/// 1 to 63 ASCII letters, digits, or hyphens, not starting or ending with `-`.
pub fn validate_tailscale_hostname(raw: &str) -> std::result::Result<String, &'static str> {
    let h = raw.trim();
    if h.is_empty() {
        return Err("Enter a Tailscale device name.");
    }
    if h.len() > 63 {
        return Err("Device name must be 63 characters or fewer.");
    }
    if h.starts_with('-') || h.ends_with('-') || !h.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
        return Err("Use 1-63 ASCII letters, digits, or hyphens, without a leading or trailing hyphen.");
    }
    Ok(h.to_owned())
}

/// Checks API r9 `client.set_label` rules: at most 64 bytes, no control chars.
/// Empty string clears the label.
pub fn validate_client_label(raw: &str) -> std::result::Result<String, &'static str> {
    let l = raw.trim();
    if l.len() > 64 {
        return Err("Client label must be 64 bytes or fewer.");
    }
    if l.chars().any(char::is_control) {
        return Err("Client label cannot contain control characters.");
    }
    Ok(l.to_owned())
}

pub async fn server_status(ctl: &Control) -> Result<ServerStatus> {
    Ok(ServerStatus::parse(&ctl.call("server.status", json!({})).await?))
}

pub async fn server_whoami(ctl: &Control) -> Result<ServerWhoami> {
    Ok(ServerWhoami::parse(&ctl.call("server.whoami", json!({})).await?))
}

pub async fn server_stop(ctl: &Control, if_idle: bool) -> Result<()> {
    ctl.call("server.stop", json!({"if_idle": if_idle})).await?;
    Ok(())
}

pub async fn server_tailscale_enable(
    ctl: &Control,
    hostname: Option<&str>,
    allow_tailnet_members: bool,
) -> Result<TailscaleStatus> {
    let mut payload = json!({"allow_tailnet_members": allow_tailnet_members});
    if let Some(h) = hostname.map(str::trim).filter(|s| !s.is_empty()) {
        payload["hostname"] = json!(h);
    }
    let res = ctl.call("server.tailscale.enable", payload).await?;
    Ok(TailscaleStatus::parse(&res["tailscale"]))
}

pub async fn server_tailscale_disable(ctl: &Control) -> Result<TailscaleStatus> {
    let res = ctl.call("server.tailscale.disable", json!({})).await?;
    Ok(TailscaleStatus::parse(&res["tailscale"]))
}

pub async fn server_tailscale_login(ctl: &Control) -> Result<TailscaleStatus> {
    let res = ctl.call("server.tailscale.login", json!({})).await?;
    Ok(TailscaleStatus::parse(&res["tailscale"]))
}

pub async fn server_tailscale_logout(ctl: &Control) -> Result<TailscaleStatus> {
    let res = ctl.call("server.tailscale.logout", json!({})).await?;
    Ok(TailscaleStatus::parse(&res["tailscale"]))
}

pub async fn server_tailscale_rename(ctl: &Control, hostname: &str) -> Result<TailscaleStatus> {
    let res = ctl.call("server.tailscale.rename", json!({"hostname": hostname})).await?;
    Ok(TailscaleStatus::parse(&res["tailscale"]))
}

pub async fn set_client_label(ctl: &Control, label: &str) -> Result<()> {
    ctl.call("client.set_label", json!({"label": label})).await?;
    Ok(())
}
