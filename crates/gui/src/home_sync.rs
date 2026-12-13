//! Shared Rex home host list reconciliation and background sync state.

use std::{
    collections::{HashMap, HashSet},
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};

use rex_core::{
    control::Control,
    hosts::{
        HomeResolution, HomeSource, HostDiagnostic, HostListResponse, HostsError, ServerHost, SyncedHostRecord,
        THIS_COMPUTER, list as rpc_list, list_endpoint, merge_server_host_lists, visible_host_records,
    },
    server,
};
use serde_json::Value;

use crate::settings::{HostIcon, RemoteHost, Settings};

pub const HOME_SYNC_TTL: Duration = Duration::from_secs(30);
pub const HOME_SYNC_TIMEOUT: Duration = Duration::from_secs(12);

/// Counts the host list writes this app has started and finished. Every
/// workspace window and the Settings window sync on their own, so a list
/// one of them fetched before another's hosts.put or hosts.remove landed
/// would undo that write locally; a report stamped with an older count is
/// dropped instead.
pub struct WriteGate(AtomicU64);

impl WriteGate {
    pub const fn new() -> Self {
        Self(AtomicU64::new(0))
    }

    pub fn current(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }

    /// Call as a write goes out and again when its answer arrives: a sync
    /// that started in between may have read the list before the write.
    pub fn note_write(&self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }

    pub fn admits(&self, stamped: u64) -> bool {
        stamped == self.current()
    }
}

impl Default for WriteGate {
    fn default() -> Self {
        Self::new()
    }
}

pub static HOST_WRITES: WriteGate = WriteGate::new();

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyncedHostMeta {
    pub origin_address: String,
    pub origin_canonical: String,
    pub is_local_server: bool,
    pub source: Option<String>,
    pub updated_at: Option<String>,
    pub raw: Value,
    pub extra_endpoints: usize,
}

impl SyncedHostMeta {
    pub fn from_record(rec: &SyncedHostRecord) -> Self {
        Self {
            origin_address: rec.origin_address.clone(),
            origin_canonical: rec.origin_canonical.clone(),
            is_local_server: rec.is_local_server,
            source: rec.host.source.clone(),
            updated_at: rec.host.updated_at.clone(),
            raw: rec.host.raw.clone(),
            extra_endpoints: rec.host.endpoints.len().saturating_sub(1),
        }
    }

    pub fn from_server_host(
        origin_address: &str,
        origin_canonical: &str,
        is_local_server: bool,
        host: &ServerHost,
    ) -> Self {
        Self {
            origin_address: origin_address.to_owned(),
            origin_canonical: origin_canonical.to_owned(),
            is_local_server,
            source: host.source.clone(),
            updated_at: host.updated_at.clone(),
            raw: host.raw.clone(),
            extra_endpoints: host.endpoints.len().saturating_sub(1),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HomeSyncStatus {
    Idle,
    Syncing,
    Synced { home_count: usize, local_count: usize },
    Unsupported,
    PausedHome,
    Offline(String),
    MalformedHome(String),
}

impl HomeSyncStatus {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Idle | Self::Syncing => "Syncing…",
            Self::Synced { .. } => "Synced",
            Self::Unsupported => "Local only",
            Self::PausedHome => "Paused",
            Self::Offline(_) => "Offline",
            Self::MalformedHome(_) => "Config error",
        }
    }
}

#[derive(Clone, Debug)]
pub struct HomeSyncState {
    pub resolution: Option<HomeResolution>,
    pub home_endpoint: Option<String>,
    pub home_canonical: Option<String>,
    pub home_label: String,
    pub home_hash: Option<String>,
    pub local_hash: Option<String>,
    pub last_synced: Option<Instant>,
    pub status: HomeSyncStatus,
    pub meta: HashMap<String, SyncedHostMeta>,
    pub diagnostics: Vec<HostDiagnostic>,
}

impl Default for HomeSyncState {
    fn default() -> Self {
        Self {
            resolution: None,
            home_endpoint: None,
            home_canonical: None,
            home_label: THIS_COMPUTER.to_owned(),
            home_hash: None,
            local_hash: None,
            last_synced: None,
            status: HomeSyncStatus::Idle,
            meta: HashMap::new(),
            diagnostics: Vec::new(),
        }
    }
}

impl HomeSyncState {
    pub fn is_stale(&self, now: Instant) -> bool {
        self.last_synced.is_none_or(|at| now.saturating_duration_since(at) >= HOME_SYNC_TTL)
    }

    pub fn subtitle(&self) -> String {
        match &self.status {
            HomeSyncStatus::Idle | HomeSyncStatus::Syncing => format!("Following {}", self.home_label),
            HomeSyncStatus::Synced { local_count: 0, .. } => format!("Following {}", self.home_label),
            HomeSyncStatus::Synced { local_count, .. } => {
                let word = if *local_count == 1 { "local host" } else { "local hosts" };
                format!("Following {} · +{local_count} {word}", self.home_label)
            }
            HomeSyncStatus::Unsupported => "Server does not support shared host sync".to_owned(),
            HomeSyncStatus::PausedHome => format!("{} is paused — using cached hosts", self.home_label),
            HomeSyncStatus::Offline(reason) => {
                format!("{} unreachable ({reason}) — using cached hosts", self.home_label)
            }
            HomeSyncStatus::MalformedHome(reason) => format!("{reason} — using cached hosts"),
        }
    }

    pub fn apply_report(
        &mut self,
        report: &HomeFetchReport,
        local_server: &str,
        settings: &Settings,
    ) -> (HashSet<String>, bool, bool) {
        self.resolution = Some(report.resolution.clone());
        self.home_endpoint = Some(report.home_endpoint.clone());
        self.home_canonical = Some(report.home_canonical.clone());
        self.home_label = sanitize_home_label(&report.resolution, settings, local_server);
        if report.home_hash.is_some() {
            self.home_hash = report.home_hash.clone();
        }
        if report.local_hash.is_some() {
            self.local_hash = report.local_hash.clone();
        }
        self.last_synced = Some(report.fetched_at);
        self.status = report.status.clone();
        if report.home_succeeded || report.local_succeeded {
            self.diagnostics = report.diagnostics.clone();
        }

        let local_canonical = server::canonical_address(local_server);
        let mut active_origins = HashSet::new();
        if report.home_succeeded {
            active_origins.insert(report.home_canonical.clone());
        }
        if report.local_succeeded {
            active_origins.insert(local_canonical.clone());
        }

        // Preserve metadata for any active or still-cached origin that was not replaced.
        if report.home_succeeded {
            let keep_local_fallback = !report.home_is_local && !report.local_succeeded;
            self.meta.retain(|_, m| keep_local_fallback && m.origin_canonical == local_canonical);
        }
        for rec in &report.records {
            self.meta.insert(rec.host.id.clone(), SyncedHostMeta::from_record(rec));
        }

        let drop_stale_other_homes = report.home_succeeded;
        let preserve_local_fallback = report.home_succeeded && !report.home_is_local && !report.local_succeeded;
        (active_origins, drop_stale_other_homes, preserve_local_fallback)
    }

    /// Reconcile against disk after the fetch so local changes made while it
    /// was in flight survive. Only advance the observed hashes after that save.
    pub fn persist_report(
        &mut self,
        report: &HomeFetchReport,
        local_server: &str,
        current: &Settings,
    ) -> Result<(Settings, Vec<String>), String> {
        let path = Settings::settings_path().ok_or("Could not locate settings")?;
        self.persist_report_at(&path, report, local_server, current)
    }

    fn persist_report_at(
        &mut self,
        path: &std::path::Path,
        report: &HomeFetchReport,
        local_server: &str,
        current: &Settings,
    ) -> Result<(Settings, Vec<String>), String> {
        let mut next = self.clone();
        let (active, drop_stale, preserve_local) = next.apply_report(report, local_server, current);
        let mut preserve = HashSet::new();
        if preserve_local {
            preserve.insert(server::canonical_address(local_server));
        }
        let mut removed = Vec::new();
        let saved = Settings::update_remote_hosts(path, |hosts| {
            let outcome = reconcile_home_hosts_preserving(hosts, &active, &preserve, drop_stale, &report.records);
            if outcome.changed {
                *hosts = outcome.hosts;
                removed = outcome.removed_addresses;
            }
            Ok(())
        })?;
        *self = next;
        Ok((saved, removed))
    }

    pub fn apply_fresh_list(
        &mut self,
        origin_address: &str,
        origin_canonical: &str,
        is_local_server: bool,
        list: &HostListResponse,
        rows: &[RemoteHost],
    ) {
        if is_local_server {
            self.local_hash = Some(list.hash.clone());
        } else {
            self.home_hash = Some(list.hash.clone());
        }
        self.meta.retain(|_, m| m.origin_canonical != origin_canonical);
        // Different servers can list the same ID. Edits and removals must follow the displayed row's origin.
        let owned_ids: HashSet<&str> = rows
            .iter()
            .filter(|row| row.home_key.as_deref() == Some(origin_canonical))
            .map(|row| row.id.as_str())
            .collect();
        for host in list.hosts.iter().filter(|host| owned_ids.contains(host.id.as_str())) {
            self.meta.insert(
                host.id.clone(),
                SyncedHostMeta::from_server_host(origin_address, origin_canonical, is_local_server, host),
            );
        }
    }
}

pub fn sanitize_home_label(resolution: &HomeResolution, settings: &Settings, local_server: &str) -> String {
    match resolution {
        HomeResolution::Malformed { source, .. } => match source {
            HomeSource::Env => "REX_HOME".to_owned(),
            HomeSource::File(_) => "home.json".to_owned(),
            HomeSource::Local => THIS_COMPUTER.to_owned(),
        },
        HomeResolution::Configured { source, endpoint, label, .. } => {
            if matches!(source, HomeSource::Local) || server::same_server(endpoint, local_server) {
                return THIS_COMPUTER.to_owned();
            }
            if let Some(lbl) = label.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                return lbl.to_owned();
            }
            if let Some(host) = settings.remote_hosts.iter().find(|h| server::same_server(&h.address, endpoint)) {
                return host.name.clone();
            }
            if server::is_local(endpoint) {
                return if matches!(source, HomeSource::Env) {
                    "REX_HOME".to_owned()
                } else {
                    "Home server".to_owned()
                };
            }
            let trimmed = endpoint.trim();
            if let Some(rest) = trimmed.strip_prefix("ssh://") {
                let auth = rest.split('/').next().unwrap_or(rest);
                let host = auth.rsplit_once('@').map_or(auth, |(_, after)| after);
                if !host.is_empty() {
                    return host.to_owned();
                }
            }
            if let Some(name) = settings.host_name(trimmed)
                && !name.is_empty()
            {
                return name;
            }
            if matches!(source, HomeSource::Env) { "REX_HOME".to_owned() } else { "Home server".to_owned() }
        }
    }
}

#[derive(Clone, Debug)]
pub struct HomeFetchReport {
    pub resolution: HomeResolution,
    pub home_endpoint: String,
    pub home_canonical: String,
    pub home_is_local: bool,
    pub home_hash: Option<String>,
    pub local_hash: Option<String>,
    pub home_succeeded: bool,
    pub local_succeeded: bool,
    pub records: Vec<SyncedHostRecord>,
    pub status: HomeSyncStatus,
    pub diagnostics: Vec<HostDiagnostic>,
    pub fetched_at: Instant,
    /// [`HOST_WRITES`] when the fetch started.
    pub write_gen: u64,
}

async fn fetch_list(
    endpoint: &str,
    active_server: Option<&str>,
    active_ctl: Option<&Control>,
    label: Option<&str>,
) -> Result<HostListResponse, HostsError> {
    if active_server.is_some_and(|s| server::same_server(s, endpoint))
        && let Some(ctl) = active_ctl
        && ctl.is_up()
    {
        return rpc_list(ctl).await;
    }
    list_endpoint(endpoint, "rex-gui", label, HOME_SYNC_TIMEOUT).await
}

pub async fn fetch_home_sync(
    resolution: HomeResolution,
    local_server: String,
    active_server: Option<String>,
    active_ctl: Option<Control>,
    client_label: Option<String>,
    paused_canonical: HashSet<String>,
    write_gen: u64,
) -> HomeFetchReport {
    let label = client_label.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let local_canonical = server::canonical_address(&local_server);

    match &resolution {
        HomeResolution::Malformed { reason, fallback_local, .. } => {
            let local_res = fetch_list(&local_server, active_server.as_deref(), active_ctl.as_ref(), label).await;
            let (local_succeeded, local_hash, records, diagnostics) = match local_res {
                Ok(l) => {
                    let recs = local_records(&local_canonical, &local_server, &l.hosts);
                    (true, Some(l.hash), recs, l.diagnostics)
                }
                Err(_) => (false, None, Vec::new(), Vec::new()),
            };
            HomeFetchReport {
                home_endpoint: fallback_local.clone(),
                home_canonical: server::canonical_address(fallback_local),
                home_is_local: true,
                home_hash: None,
                local_hash,
                home_succeeded: false,
                local_succeeded,
                records,
                status: HomeSyncStatus::MalformedHome(reason.clone()),
                diagnostics,
                resolution,
                fetched_at: Instant::now(),
                write_gen,
            }
        }
        HomeResolution::Configured { endpoint, .. } => {
            let home_endpoint = endpoint.clone();
            let home_canonical = server::canonical_address(&home_endpoint);
            let home_is_local = server::same_server(&home_endpoint, &local_server);

            if !home_is_local && paused_canonical.contains(&home_canonical) {
                return HomeFetchReport {
                    resolution,
                    home_endpoint,
                    home_canonical,
                    home_is_local: false,
                    home_hash: None,
                    local_hash: None,
                    home_succeeded: false,
                    local_succeeded: false,
                    records: Vec::new(),
                    status: HomeSyncStatus::PausedHome,
                    diagnostics: Vec::new(),
                    fetched_at: Instant::now(),
                    write_gen,
                };
            }

            let home_res = fetch_list(&home_endpoint, active_server.as_deref(), active_ctl.as_ref(), label).await;
            let local_res = if home_is_local {
                None
            } else {
                Some(fetch_list(&local_server, active_server.as_deref(), active_ctl.as_ref(), label).await)
            };

            match home_res {
                Ok(h) => {
                    let mut diagnostics = h.diagnostics.clone();
                    let (local_succeeded, local_hash, local_hosts_owned) = match local_res {
                        Some(Ok(l)) => {
                            diagnostics.extend(l.diagnostics);
                            (true, Some(l.hash), Some(l.hosts))
                        }
                        Some(Err(_)) => (false, None, None),
                        None => (true, Some(h.hash.clone()), None),
                    };
                    let records = match &local_hosts_owned {
                        Some(lhs) => merge_server_host_lists(
                            &home_canonical,
                            &home_endpoint,
                            &h.hosts,
                            Some((&local_canonical, &local_server, lhs.as_slice())),
                        ),
                        None => merge_server_host_lists(&home_canonical, &home_endpoint, &h.hosts, None),
                    };
                    let home_count = records.iter().filter(|r| !r.is_local_server).count();
                    let local_count = records.iter().filter(|r| r.is_local_server).count();
                    HomeFetchReport {
                        resolution,
                        home_endpoint,
                        home_canonical,
                        home_is_local,
                        home_hash: Some(h.hash),
                        local_hash,
                        home_succeeded: true,
                        local_succeeded,
                        records,
                        status: HomeSyncStatus::Synced { home_count, local_count },
                        diagnostics,
                        fetched_at: Instant::now(),
                        write_gen,
                    }
                }
                Err(err) => {
                    let mut records = Vec::new();
                    let mut diagnostics = Vec::new();
                    let (local_succeeded, local_hash, local_unsupported) = match local_res {
                        Some(Ok(l)) => {
                            diagnostics = l.diagnostics;
                            records = local_records(&local_canonical, &local_server, &l.hosts);
                            (true, Some(l.hash), false)
                        }
                        Some(Err(HostsError::Unsupported)) => (false, None, true),
                        Some(Err(_)) | None => (false, None, false),
                    };
                    let status = match err {
                        HostsError::Unsupported if home_is_local || local_unsupported => HomeSyncStatus::Unsupported,
                        HostsError::Unsupported => HomeSyncStatus::Unsupported,
                        other => HomeSyncStatus::Offline(other.user_message()),
                    };
                    HomeFetchReport {
                        resolution,
                        home_endpoint,
                        home_canonical,
                        home_is_local,
                        home_hash: None,
                        local_hash,
                        home_succeeded: false,
                        local_succeeded,
                        records,
                        status,
                        diagnostics,
                        fetched_at: Instant::now(),
                        write_gen,
                    }
                }
            }
        }
    }
}

/// This machine's server's hosts on their own, as records of that origin.
fn local_records(local_canonical: &str, local_server: &str, hosts: &[ServerHost]) -> Vec<SyncedHostRecord> {
    visible_host_records(local_canonical, local_server, true, hosts, [])
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReconcileOutcome {
    pub hosts: Vec<RemoteHost>,
    pub changed: bool,
    pub removed_addresses: Vec<String>,
}

fn record_to_remote_host(rec: &SyncedHostRecord, paused: bool, fallback_icon: HostIcon) -> RemoteHost {
    RemoteHost {
        id: rec.host.id.clone(),
        name: rec.host.label.clone(),
        address: rec.primary_endpoint.clone(),
        icon: rec.host.icon.as_deref().and_then(HostIcon::parse).unwrap_or(fallback_icon),
        paused,
        home_key: Some(rec.origin_canonical.clone()),
        allow_script_questions: false,
        script_questions_identity: None,
    }
}

pub fn reconcile_single_origin(
    existing: &[RemoteHost],
    origin_address: &str,
    origin_canonical: &str,
    is_local_server: bool,
    fresh_list: &HostListResponse,
) -> ReconcileOutcome {
    let local_rows = existing
        .iter()
        .filter(|row| !is_local_server && row.home_key.as_deref().is_some_and(|key| key != origin_canonical))
        .map(|row| (row.id.as_str(), row.name.as_str(), row.address.as_str()));
    let records =
        visible_host_records(origin_canonical, origin_address, is_local_server, &fresh_list.hosts, local_rows);
    let active = HashSet::from([origin_canonical.to_owned()]);
    reconcile_home_hosts_preserving(existing, &active, &HashSet::new(), false, &records)
}

#[cfg(test)]
pub fn reconcile_home_hosts(
    existing: &[RemoteHost],
    active_origins: &HashSet<String>,
    drop_stale_other_homes: bool,
    incoming: &[SyncedHostRecord],
) -> ReconcileOutcome {
    reconcile_home_hosts_preserving(existing, active_origins, &HashSet::new(), drop_stale_other_homes, incoming)
}

pub fn reconcile_home_hosts_preserving(
    existing: &[RemoteHost],
    active_origins: &HashSet<String>,
    preserve_origins: &HashSet<String>,
    drop_stale_other_homes: bool,
    incoming: &[SyncedHostRecord],
) -> ReconcileOutcome {
    let mut paused_ids: HashSet<&str> = HashSet::new();
    let mut paused_addrs: HashSet<String> = HashSet::new();
    for h in existing {
        if h.paused {
            paused_ids.insert(h.id.as_str());
            paused_addrs.insert(server::canonical_address(&h.address));
        }
    }

    let replace = |rec: &SyncedHostRecord, old: &RemoteHost| {
        let mut host = record_to_remote_host(rec, old.paused, old.icon);
        if crate::settings::same_question_address(&old.address, &host.address)
            && RemoteHost::unique_question_host(existing, &old.address).is_some()
        {
            host.allow_script_questions = old.allow_script_questions;
            host.script_questions_identity.clone_from(&old.script_questions_identity);
        }
        host
    };
    let mut consumed = vec![false; incoming.len()];
    let mut hosts = Vec::with_capacity(existing.len().max(incoming.len()));
    let mut removed_addresses = Vec::new();

    for h in existing {
        match &h.home_key {
            None => {
                // Migrate client-local host when an incoming synced entry matches its canonical address.
                if let Some((idx, rec)) = incoming
                    .iter()
                    .enumerate()
                    .find(|(i, rec)| !consumed[*i] && server::same_server(&h.address, &rec.primary_endpoint))
                {
                    consumed[idx] = true;
                    hosts.push(replace(rec, h));
                } else {
                    hosts.push(h.clone());
                }
            }
            Some(origin) => {
                if active_origins.contains(origin) {
                    if let Some((idx, rec)) = incoming
                        .iter()
                        .enumerate()
                        .find(|(i, rec)| !consumed[*i] && &rec.origin_canonical == origin && rec.host.id == h.id)
                    {
                        consumed[idx] = true;
                        hosts.push(replace(rec, h));
                    } else {
                        removed_addresses.push(h.address.clone());
                    }
                } else if drop_stale_other_homes && !preserve_origins.contains(origin) {
                    removed_addresses.push(h.address.clone());
                } else {
                    hosts.push(h.clone());
                }
            }
        }
    }

    let mut ids: HashSet<String> = hosts.iter().map(|h| h.id.clone()).collect();
    for (idx, rec) in incoming.iter().enumerate() {
        if consumed[idx] || !ids.insert(rec.host.id.clone()) {
            continue;
        }
        let canon = server::canonical_address(&rec.primary_endpoint);
        let paused = paused_ids.contains(rec.host.id.as_str()) || paused_addrs.contains(&canon);
        hosts.push(record_to_remote_host(rec, paused, HostIcon::default()));
    }

    // A forward is only worth closing if no row still reaches that server.
    let still_used: HashSet<String> = hosts.iter().map(|h| server::canonical_address(&h.address)).collect();
    removed_addresses.retain(|a| !still_used.contains(&server::canonical_address(a)));
    removed_addresses.dedup();

    let changed = hosts != existing;
    ReconcileOutcome { hosts, changed, removed_addresses }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn shared_host_records_do_not_supply_script_question_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let home = "/lab/home.sock";
        let list = |endpoint: &str| {
            let payload = json!({"hash":"shared", "hosts":[{
                "id":"remote", "label":"Remote", "endpoints":[endpoint], "allow_script_questions":true,
                "script_questions_endpoint":"https://remote.example.test"
            }]});
            let list = rex_core::hosts::parse_host_list_response(&payload).unwrap();
            // Consent comes from disk, even if a server includes the field as an unknown key.
            merge_server_host_lists(home, home, &list.hosts, None)
        };
        let sync = |records: &[SyncedHostRecord]| {
            Settings::update_remote_hosts(&path, |existing| {
                let active = HashSet::from([home.to_owned()]);
                *existing = reconcile_home_hosts(existing, &active, false, records).hosts;
                Ok(())
            })
            .unwrap()
        };
        let records = list("remote.example.test");
        let first = sync(&records);
        assert!(!first.remote_hosts[0].allow_script_questions);

        let wire = json!({"id":"remote", "label":"Remote", "endpoints":["remote.example.test"], "future":42,
            "allow_script_questions":true, "local_allow_script_questions":true,
            "script_questions_identity":"other-desktop", "script_questions_version":1,
            "script_questions_endpoint":"https://remote.example.test"});
        let put_payload = |settings: &Settings| {
            let row = &settings.remote_hosts[0];
            rex_core::hosts::build_put_payload(
                Some((&wire, &row.address)),
                Some(&row.id),
                &row.name,
                &row.address,
                None,
                None,
            )
        };
        let granted = Settings::set_script_questions(&path, Some(&first.remote_hosts[0]), true).unwrap();
        assert_eq!(put_payload(&first), put_payload(&granted));
        let payload = put_payload(&granted);
        for key in [
            "allow_script_questions",
            "local_allow_script_questions",
            "script_questions_identity",
            "script_questions_version",
            "script_questions_endpoint",
        ] {
            assert!(payload.get(key).is_none());
        }
        assert_eq!(payload["future"], 42);
        assert!(sync(&list("wss://REMOTE.example.test:443/")).remote_hosts[0].allow_script_questions);
        assert!(!sync(&list("replacement.example.test")).remote_hosts[0].allow_script_questions);
        assert!(sync(&[]).remote_hosts.is_empty());
        assert!(!sync(&records).remote_hosts[0].allow_script_questions);
        assert!(Settings::set_script_questions(&path, Some(&first.remote_hosts[0]), true).is_err());
    }

    #[test]
    fn promotion_preserves_the_latest_disk_consent_and_unknown_fields() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(
            &path,
            json!({"remote_hosts":[{
                "id":"local", "name":"Studio", "address":"studio.example.test", "future":42
            }]})
            .to_string(),
        )
        .unwrap();
        Settings::migrate_script_questions(&path).unwrap();
        let base = Settings::load_from_path(&path);
        let home = "/lab/home.sock";
        let active = HashSet::from([home.to_owned()]);
        let incoming = [synced_rec(home, "shared", "Renamed", "wss://STUDIO.example.test:443/", None)];
        let mut promoted = base.clone();
        promoted.remote_hosts = reconcile_home_hosts(&base.remote_hosts, &active, false, &incoming).hosts;
        assert!(promoted.remote_hosts[0].allow_script_questions);

        // A grant revoked while the list was being fetched must not come back.
        Settings::set_script_questions(&path, Some(&base.remote_hosts[0]), false).unwrap();
        let saved = promoted.save_changes_to_path(&base, &path).unwrap();
        assert_eq!(saved.remote_hosts[0].id, "shared");
        assert_eq!(saved.remote_hosts[0].home_key.as_deref(), Some(home));
        assert!(!saved.remote_hosts[0].allow_script_questions);
        let raw: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(raw["remote_hosts"][0]["future"], 42);
    }

    #[test]
    fn fetched_hosts_reconcile_latest_settings_before_publishing() {
        let dir = std::env::temp_dir().join(format!("rex-ox-home-sync-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        let endpoint = "/lab/local.sock";
        let report = HomeFetchReport {
            resolution: HomeResolution::Configured {
                source: HomeSource::Local,
                endpoint: endpoint.into(),
                label: None,
                host_id: None,
            },
            home_endpoint: endpoint.into(),
            home_canonical: endpoint.into(),
            home_is_local: true,
            home_hash: Some("new".into()),
            local_hash: Some("new".into()),
            home_succeeded: true,
            local_succeeded: true,
            records: vec![synced_rec(endpoint, "remote", "Remote", "/lab/remote.sock", None)],
            status: HomeSyncStatus::Synced { home_count: 0, local_count: 1 },
            diagnostics: Vec::new(),
            fetched_at: Instant::now(),
            write_gen: 0,
        };
        let mut state = HomeSyncState::default();
        let stale = Settings::default();
        let invalid = r#"{"remote_hosts":{}}"#;
        std::fs::write(&path, invalid).unwrap();
        assert!(state.persist_report_at(&path, &report, endpoint, &stale).is_err());
        assert!(state.home_hash.is_none());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), invalid);

        let later = json!({"remote_hosts":[{
            "id":"remote", "name":"Old Name", "address":"/lab/remote.sock", "home_key":endpoint,
            "paused":true, "icon":"future-icon", "opaque":42,
        }]});
        std::fs::write(&path, later.to_string()).unwrap();
        let (saved, _) = state.persist_report_at(&path, &report, endpoint, &stale).unwrap();
        assert_eq!(state.home_hash.as_deref(), Some("new"));
        assert!(saved.remote_hosts[0].paused);
        assert_eq!(saved.remote_hosts[0].name, "Remote");
        let raw: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(raw["remote_hosts"][0]["opaque"], 42);
        assert_eq!(raw["remote_hosts"][0]["icon"], "future-icon");
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn synced_rec(origin: &str, id: &str, label: &str, endpoint: &str, icon: Option<&str>) -> SyncedHostRecord {
        SyncedHostRecord {
            origin_canonical: origin.to_owned(),
            origin_address: origin.to_owned(),
            is_local_server: false,
            primary_endpoint: endpoint.to_owned(),
            host: ServerHost {
                id: id.to_owned(),
                label: label.to_owned(),
                endpoints: vec![endpoint.to_owned()],
                icon: icon.map(str::to_owned),
                host_id: None,
                added_from: None,
                updated_at: Some("t1".to_owned()),
                source: None,
                raw: json!({"id": id, "label": label, "endpoints": [endpoint]}),
            },
        }
    }

    fn remote_host(
        id: &str,
        name: &str,
        addr: &str,
        icon: HostIcon,
        paused: bool,
        home_key: Option<&str>,
    ) -> RemoteHost {
        RemoteHost {
            id: id.to_owned(),
            name: name.to_owned(),
            address: addr.to_owned(),
            icon,
            paused,
            home_key: home_key.map(str::to_owned),
            allow_script_questions: false,
            script_questions_identity: None,
        }
    }

    #[test]
    fn home_readback_keeps_local_precedence_for_rows_and_write_destinations() {
        let list =
            |hosts| rex_core::hosts::parse_host_list_response(&json!({"hash": "current", "hosts": hosts})).unwrap();
        let local = "/lab/local.sock";
        let home = "/lab/home.sock";
        let local_list = list(json!([{"id":"shared", "label":"Local copy", "endpoints":["local.example.test"]}]));
        let home_list = list(json!([
            {"id":"shared", "label":"Home copy", "endpoints":["home.example.test"]},
            {"id":"alias", "label":"Alias", "endpoints":["wss://LOCAL.example.test:443/"]},
            {"id":"same-label", "label":"LOCAL COPY", "endpoints":["other.example.test"]},
            {"id":"kept", "label":"Other", "endpoints":["other.example.test"]},
            {"id":"new", "label":"New host", "endpoints":["new.example.test"]}
        ]));
        let mut state = HomeSyncState::default();
        let mut rows = reconcile_single_origin(&[], local, local, true, &local_list).hosts;
        state.apply_fresh_list(local, local, true, &local_list, &rows);
        let mut kept = remote_host("kept", "Other", "other.example.test", HostIcon::Cloud, false, Some(home));
        kept.allow_script_questions = true;
        kept.script_questions_identity = Some("original".into());
        rows.push(kept.clone());
        let rows = reconcile_single_origin(&rows, home, home, false, &home_list).hosts;
        state.apply_fresh_list(home, home, false, &home_list, &rows);

        assert_eq!(rows.iter().map(|row| row.id.as_str()).collect::<Vec<_>>(), ["shared", "kept", "new"]);
        assert_eq!(rows[1], kept);
        assert_eq!(state.meta.len(), 3);
        assert_eq!(state.meta["shared"].origin_address, local);
        assert_eq!(state.meta["new"].origin_address, home);
    }

    #[test]
    fn home_switch_drops_old_home_keeps_local_and_carries_over_paused() {
        let existing = vec![
            remote_host("h-old", "Old Box", "https://old.ts.net", HostIcon::Cloud, true, Some("https://home-a.ts.net")),
            remote_host("local-1", "My SSH", "ssh://alice@custom", HostIcon::Terminal, false, None),
            remote_host(
                "shared",
                "Shared",
                "https://shared.ts.net",
                HostIcon::Server,
                true,
                Some("https://home-a.ts.net"),
            ),
        ];
        let active = HashSet::from(["https://home-b.ts.net".to_owned()]);
        let incoming = vec![
            synced_rec("https://home-b.ts.net", "new-1", "Shared New", "https://shared.ts.net/", Some("laptop")),
            synced_rec("https://home-b.ts.net", "new-2", "Beta", "https://beta.ts.net", Some("globe")),
        ];

        let out = reconcile_home_hosts(&existing, &active, true, &incoming);
        assert!(out.changed);
        // Shared New still reaches shared.ts.net, so only the old box's forward may close.
        assert_eq!(out.removed_addresses, vec!["https://old.ts.net"]);
        assert_eq!(out.hosts.len(), 3);
        // Client-local host stays untouched.
        assert_eq!(out.hosts[0].id, "local-1");
        assert_eq!(out.hosts[0].home_key, None);
        // Shared New carries over paused by matching canonical address across home switch.
        assert_eq!(out.hosts[1].id, "new-1");
        assert!(out.hosts[1].paused);
        assert_eq!(out.hosts[1].home_key.as_deref(), Some("https://home-b.ts.net"));
        assert!(!out.hosts[2].paused);
    }

    #[test]
    fn existing_home_host_updates_fields_preserving_order_and_paused() {
        let existing = vec![
            remote_host("h1", "First", "https://first.ts.net", HostIcon::Server, true, Some("https://home.ts.net")),
            remote_host("h2", "Second", "https://second.ts.net", HostIcon::Globe, false, Some("https://home.ts.net")),
        ];
        let active = HashSet::from(["https://home.ts.net".to_owned()]);
        // Server swaps order and updates h1 name/endpoint/icon.
        let incoming = vec![
            synced_rec("https://home.ts.net", "h2", "Second", "https://second.ts.net", Some("globe")),
            synced_rec("https://home.ts.net", "h1", "First Renamed", "https://first-v2.ts.net", Some("cloud")),
        ];

        let out = reconcile_home_hosts(&existing, &active, true, &incoming);
        assert!(out.changed);
        assert_eq!(out.hosts[0].id, "h1");
        assert_eq!(out.hosts[0].name, "First Renamed");
        assert_eq!(out.hosts[0].address, "https://first-v2.ts.net");
        assert_eq!(out.hosts[0].icon, HostIcon::Cloud);
        assert!(out.hosts[0].paused);
        assert_eq!(out.hosts[1].id, "h2");
    }

    #[test]
    fn removed_server_host_drops_row_and_reports_address_for_ssh_prune() {
        let existing = vec![
            remote_host("h1", "Studio", "ssh://studio", HostIcon::Server, false, Some("https://home.ts.net")),
            remote_host("h2", "Lab", "https://lab.ts.net", HostIcon::Cloud, false, Some("https://home.ts.net")),
        ];
        let active = HashSet::from(["https://home.ts.net".to_owned()]);
        let incoming = vec![synced_rec("https://home.ts.net", "h2", "Lab", "https://lab.ts.net", Some("cloud"))];

        let out = reconcile_home_hosts(&existing, &active, true, &incoming);
        assert!(out.changed);
        assert_eq!(out.removed_addresses, vec!["ssh://studio"]);
        assert_eq!(out.hosts.len(), 1);
        assert_eq!(out.hosts[0].id, "h2");
    }

    #[test]
    fn local_host_same_address_migrates_to_home_without_duplicate() {
        let existing =
            vec![remote_host("local-studio", "My Studio", "https://studio.ts.net/", HostIcon::Laptop, true, None)];
        let active = HashSet::from(["https://home.ts.net".to_owned()]);
        let incoming =
            vec![synced_rec("https://home.ts.net", "srv-studio", "Studio", "https://studio.ts.net", Some("server"))];

        let out = reconcile_home_hosts(&existing, &active, true, &incoming);
        assert!(out.changed);
        assert_eq!(out.hosts.len(), 1);
        assert_eq!(out.hosts[0].id, "srv-studio");
        assert_eq!(out.hosts[0].name, "Studio");
        assert!(out.hosts[0].paused);
        assert_eq!(out.hosts[0].home_key.as_deref(), Some("https://home.ts.net"));
    }

    #[test]
    fn local_host_same_label_different_address_keeps_both_without_overwrite() {
        let existing =
            vec![remote_host("local-studio", "Studio", "ssh://alice@studio-local", HostIcon::Terminal, false, None)];
        let active = HashSet::from(["https://home.ts.net".to_owned()]);
        let incoming =
            vec![synced_rec("https://home.ts.net", "srv-studio", "Studio", "https://studio.ts.net", Some("server"))];

        let out = reconcile_home_hosts(&existing, &active, true, &incoming);
        assert!(out.changed);
        assert_eq!(out.hosts.len(), 2);
        assert_eq!(out.hosts[0].id, "local-studio");
        assert_eq!(out.hosts[0].home_key, None);
        assert_eq!(out.hosts[1].id, "srv-studio");
        assert_eq!(out.hosts[1].home_key.as_deref(), Some("https://home.ts.net"));
    }

    #[test]
    fn offline_home_keeps_cached_home_rows_intact() {
        let existing = vec![
            remote_host("h1", "Home Box", "https://box.ts.net", HostIcon::Server, false, Some("https://home.ts.net")),
            remote_host("l1", "Local Box", "http://127.0.0.1:9000", HostIcon::Cloud, false, Some("/tmp/local.sock")),
        ];
        // Home was unreachable, while local server responded with its own host list.
        let active = HashSet::from(["/tmp/local.sock".to_owned()]);
        let incoming = vec![synced_rec("/tmp/local.sock", "l1", "Local Box", "http://127.0.0.1:9000", Some("cloud"))];

        let out = reconcile_home_hosts(&existing, &active, false, &incoming);
        assert!(!out.changed);
        assert!(out.removed_addresses.is_empty());
        assert_eq!(out.hosts, existing);
    }

    #[test]
    fn write_gate_drops_reports_fetched_before_a_write() {
        let gate = WriteGate::new();
        let before = gate.current();
        assert!(gate.admits(before));
        // Sent: a sync stamped before it is stale.
        gate.note_write();
        assert!(!gate.admits(before));
        let during = gate.current();
        // Answered: a sync that started while the write was in flight is stale too.
        gate.note_write();
        assert!(!gate.admits(during));
        assert!(gate.admits(gate.current()));
    }

    #[test]
    fn removed_address_still_used_by_another_row_is_not_reported() {
        let existing = vec![
            remote_host("h1", "Old", "ssh://studio", HostIcon::Server, false, Some("https://home.ts.net")),
            remote_host("mine", "Mine", "ssh://Studio/", HostIcon::Server, false, None),
        ];
        let active = HashSet::from(["https://home.ts.net".to_owned()]);
        let out = reconcile_home_hosts(&existing, &active, true, &[]);
        assert_eq!(out.hosts.len(), 1);
        assert!(out.removed_addresses.is_empty());
    }

    #[test]
    fn incoming_record_with_an_id_already_in_settings_is_not_duplicated() {
        let existing = vec![remote_host("dup", "Mine", "https://mine.ts.net", HostIcon::Server, false, None)];
        let active = HashSet::from(["https://home.ts.net".to_owned()]);
        let incoming = vec![synced_rec("https://home.ts.net", "dup", "Theirs", "https://theirs.ts.net", None)];
        let out = reconcile_home_hosts(&existing, &active, true, &incoming);
        assert_eq!(out.hosts, existing);
    }
}
