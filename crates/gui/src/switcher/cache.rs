use std::{
    collections::HashSet,
    time::{Duration, Instant},
};

use gpui_kit::Context;
use rex_core::{control::ProbeError, server, session::SessionEntry};
use tokio::task::JoinHandle;

use crate::workspace::{Msg, Workspace};

#[cfg(test)]
mod tests;

pub const HOST_CACHE_TTL: Duration = Duration::from_secs(30);
pub const HOST_PROBE_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostSessions {
    Loading,
    Loaded { sessions: Vec<SessionEntry>, read_at: Instant, refreshing: bool },
    Failed { error: ProbeError, failed_at: Instant },
}

/// Workspace-owned cache and task handle registry for non-current hosts.
///
/// Successful reads stay cached across quick reopens and refresh in the
/// background only once [`HOST_CACHE_TTL`] has elapsed; failed reads wait for
/// an explicit Retry or the next stale reopen.
#[derive(Debug, Default)]
pub struct HostSessionCache {
    entries: std::collections::HashMap<String, HostSessions>,
    active: std::collections::HashMap<String, (u64, JoinHandle<()>)>,
    next_req: u64,
}

impl HostSessionCache {
    pub fn get(&self, canonical: &str) -> Option<&HostSessions> {
        self.entries.get(canonical)
    }

    #[cfg(test)]
    pub fn is_probing(&self, canonical: &str) -> bool {
        self.active.contains_key(canonical)
    }

    pub(crate) fn probe_is_active(&self, request: u64) -> bool {
        self.active.values().any(|(id, _)| *id == request)
    }

    fn alloc_req(&mut self) -> u64 {
        self.next_req += 1;
        self.next_req
    }

    /// Reconciles configured non-current hosts and returns `(canonical,
    /// raw_address, req_id)` tuples for hosts that need a background probe.
    pub fn hosts_to_probe_on_open(
        &mut self,
        non_current: &[(String, String)],
        now: Instant,
    ) -> Vec<(String, String, u64)> {
        let valid: HashSet<String> = non_current.iter().map(|(c, _)| c.clone()).collect();
        self.reconcile_hosts(&valid);

        let mut seen = HashSet::new();
        let mut to_probe = Vec::new();
        for (canonical, raw) in non_current {
            if !seen.insert(canonical.clone()) || self.active.contains_key(canonical) {
                continue;
            }
            let needs_probe = match self.entries.get_mut(canonical) {
                None => {
                    self.entries.insert(canonical.clone(), HostSessions::Loading);
                    true
                }
                Some(HostSessions::Loading) => true,
                Some(HostSessions::Loaded { read_at, refreshing, .. }) => {
                    if now.saturating_duration_since(*read_at) >= HOST_CACHE_TTL {
                        *refreshing = true;
                        true
                    } else {
                        false
                    }
                }
                Some(HostSessions::Failed { failed_at, .. }) => {
                    if now.saturating_duration_since(*failed_at) >= HOST_CACHE_TTL {
                        self.entries.insert(canonical.clone(), HostSessions::Loading);
                        true
                    } else {
                        false
                    }
                }
            };
            if needs_probe {
                let req_id = self.alloc_req();
                to_probe.push((canonical.clone(), raw.clone(), req_id));
            }
        }
        to_probe
    }

    /// Forces an immediate background probe for every non-current host.
    pub fn force_refresh_all(&mut self, non_current: &[(String, String)]) -> Vec<(String, String, u64)> {
        let valid: HashSet<String> = non_current.iter().map(|(c, _)| c.clone()).collect();
        self.reconcile_hosts(&valid);

        let mut seen = HashSet::new();
        let mut to_probe = Vec::new();
        for (canonical, raw) in non_current {
            if !seen.insert(canonical.clone()) {
                continue;
            }
            let req_id = self.prepare_retry(canonical);
            to_probe.push((canonical.clone(), raw.clone(), req_id));
        }
        to_probe
    }

    /// Aborts any active probe for `canonical`, marks it Loading (or keeps stale
    /// loaded sessions with `refreshing = true`), and returns a fresh `req_id`.
    pub fn prepare_retry(&mut self, canonical: &str) -> u64 {
        if let Some((_, handle)) = self.active.remove(canonical) {
            handle.abort();
        }
        match self.entries.get_mut(canonical) {
            Some(HostSessions::Loaded { refreshing, .. }) => *refreshing = true,
            _ => {
                self.entries.insert(canonical.to_owned(), HostSessions::Loading);
            }
        }
        self.alloc_req()
    }

    pub fn register_task(&mut self, canonical: String, req_id: u64, handle: JoinHandle<()>) {
        if let Some((_, prev)) = self.active.insert(canonical, (req_id, handle)) {
            prev.abort();
        }
    }

    /// Applies an async probe result if `req_id` matches the in-flight request.
    pub fn apply_probe(
        &mut self,
        canonical: &str,
        req_id: u64,
        result: std::result::Result<Vec<SessionEntry>, ProbeError>,
        valid_hosts: &HashSet<String>,
        now: Instant,
    ) -> bool {
        let matches = self.active.get(canonical).is_some_and(|(id, _)| *id == req_id);
        if !matches {
            return false;
        }
        self.active.remove(canonical);
        if !valid_hosts.contains(canonical) {
            self.entries.remove(canonical);
            return false;
        }
        let next = match result {
            Ok(sessions) => HostSessions::Loaded { sessions, read_at: now, refreshing: false },
            Err(error) => HostSessions::Failed { error, failed_at: now },
        };
        self.entries.insert(canonical.to_owned(), next);
        true
    }

    /// Drops cached results and aborts in-flight probes for hosts no longer
    /// configured.
    pub fn reconcile_hosts(&mut self, valid_non_current: &HashSet<String>) {
        self.entries.retain(|k, _| valid_non_current.contains(k));
        let stale: Vec<String> = self.active.keys().filter(|k| !valid_non_current.contains(*k)).cloned().collect();
        for k in stale {
            if let Some((_, handle)) = self.active.remove(&k) {
                handle.abort();
            }
        }
    }

    /// Aborts every in-flight probe synchronously without blocking on socket
    /// shutdown, preserving finished caches and timestamps.
    pub fn cancel_in_flight(&mut self) {
        for (_, (_, handle)) in self.active.drain() {
            handle.abort();
        }
        self.entries.retain(|_, state| !matches!(state, HostSessions::Loading));
        for state in self.entries.values_mut() {
            if let HostSessions::Loaded { refreshing, .. } = state {
                *refreshing = false;
            }
        }
    }

    /// Aborts any active probe and clears cached sessions/errors for `canonical`.
    pub fn cancel_host(&mut self, canonical: &str) {
        if let Some((_, handle)) = self.active.remove(canonical) {
            handle.abort();
        }
        self.entries.remove(canonical);
    }

    pub fn set_loaded(&mut self, canonical: &str, sessions: Vec<SessionEntry>, now: Instant) {
        if let Some((_, handle)) = self.active.remove(canonical) {
            handle.abort();
        }
        self.entries.insert(canonical.to_owned(), HostSessions::Loaded { sessions, read_at: now, refreshing: false });
    }

    pub fn set_failed(&mut self, canonical: &str, error: ProbeError, now: Instant) {
        if let Some((_, handle)) = self.active.remove(canonical) {
            handle.abort();
        }
        self.entries.insert(canonical.to_owned(), HostSessions::Failed { error, failed_at: now });
    }

    /// Carries finished non-current host caches across a successful host switch,
    /// cancels any probes still running on the old workspace, drops the newly
    /// active server (now read live over `Control`), and seeds the previous
    /// server when its live session list was available.
    pub fn transfer_for_host_switch(
        &mut self,
        old_server: &str,
        old_sessions: Option<Vec<SessionEntry>>,
        new_server: &str,
        now: Instant,
    ) -> Self {
        self.cancel_in_flight();
        let mut next = std::mem::take(self);
        let new_canonical = server::canonical_address(new_server);
        next.entries.remove(&new_canonical);
        if let Some(sessions) = old_sessions {
            let old_canonical = server::canonical_address(old_server);
            if old_canonical != new_canonical {
                next.entries.insert(old_canonical, HostSessions::Loaded { sessions, read_at: now, refreshing: false });
            }
        }
        next
    }
}

impl Drop for HostSessionCache {
    fn drop(&mut self) {
        self.cancel_in_flight();
    }
}

/// The hosts the picker may dial: this computer and every configured remote
/// host that is neither paused nor disconnected. A paused or disconnected
/// host is only dialled after the user resumes, reconnects or switches to it.
pub(crate) fn probe_hosts(
    settings: &crate::settings::Settings,
    server: &str,
    local_server: &str,
) -> Vec<(String, String)> {
    let current_canonical = server::canonical_address(server);
    let mut seen = HashSet::from([current_canonical]);
    let mut out = Vec::new();
    let local_canonical = server::canonical_address(local_server);
    if seen.insert(local_canonical.clone()) {
        out.push((local_canonical, local_server.to_owned()));
    }
    for host in &settings.remote_hosts {
        if host.paused || crate::host_link::is_disconnected(&host.address) {
            continue;
        }
        let canonical = server::canonical_address(&host.address);
        if seen.insert(canonical.clone()) {
            out.push((canonical, host.address.clone()));
        }
    }
    out
}

impl Workspace {
    pub fn refresh_switcher_hosts(&mut self) {
        if self.session_picker_open() {
            self.probe_switcher_hosts(true);
        }
    }

    pub fn reconcile_switcher_hosts(&mut self, cx: &mut Context<Self>) {
        let valid: HashSet<String> = self.non_current_hosts().into_iter().map(|(c, _)| c).collect();
        self.host_sessions.reconcile_hosts(&valid);
        if self.session_picker_open() {
            if self.switcher.as_ref().is_none_or(|s| s.reveal.closing || s.auto_probe_hosts) {
                self.probe_switcher_hosts(false);
            }
            self.switcher_clamp_selection(cx);
            cx.notify();
        }
    }

    fn non_current_hosts(&self) -> Vec<(String, String)> {
        probe_hosts(&self.settings, self.endpoint(), &self.local_server)
    }

    pub(super) fn probe_switcher_hosts(&mut self, force: bool) {
        self.reconcile_sidebar_hosts();
        let non_current = self
            .non_current_hosts()
            .into_iter()
            .filter(|(key, _)| key.starts_with("ssh://") || !self.sidebar_host_watched(key))
            .collect::<Vec<_>>();
        let to_probe = if force {
            self.host_sessions.force_refresh_all(&non_current)
        } else {
            self.host_sessions.hosts_to_probe_on_open(&non_current, Instant::now())
        };
        for (canonical, raw, req_id) in to_probe {
            self.spawn_host_probe(canonical, raw, req_id, false);
        }
    }

    pub(super) fn retry_host_probe(&mut self, address: &str, cx: &mut Context<Self>) {
        let canonical = server::canonical_address(address);
        let valid: HashSet<String> = self.non_current_hosts().into_iter().map(|(c, _)| c).collect();
        if !valid.contains(&canonical) || (!canonical.starts_with("ssh://") && self.retry_sidebar_host(&canonical)) {
            return;
        }
        let req_id = self.host_sessions.prepare_retry(&canonical);
        crate::sidebar_hosts::retry_shared(&canonical);
        self.spawn_host_probe(canonical, address.to_owned(), req_id, true);
        cx.notify();
    }

    fn spawn_host_probe(&mut self, canonical: String, raw_address: String, req_id: u64, retry: bool) {
        let tx = self.msg_tx.clone();
        let client_label = self.settings.client_label.clone();
        let canon = canonical.clone();
        let askpass_context = format!("{}:{req_id}", self.surface.window_handle.window_id().as_u64());
        let handle = self.rt.spawn(async move {
            let label = (!client_label.trim().is_empty()).then_some(client_label.trim());
            // Opening the picker is interactive. Its SSH probe must be free to ask
            // for credentials even if the sidebar is waiting for a forward.
            let observed = if retry || canon.starts_with("ssh://") {
                None
            } else {
                crate::sidebar_hosts::observed_sessions(&canon, HOST_PROBE_TIMEOUT).await
            };
            let result = match observed {
                Some(result) => result,
                None => {
                    rex_core::ssh::with_askpass_context(
                        askpass_context,
                        rex_core::session::probe_sessions(&raw_address, "rex-gui", label, HOST_PROBE_TIMEOUT),
                    )
                    .await
                }
            };
            let _ = tx.send(Msg::HostProbed { canonical: canon, req_id, result });
        });
        self.host_sessions.register_task(canonical, req_id, handle);
    }

    pub fn on_host_probed(
        &mut self,
        canonical: String,
        req_id: u64,
        result: std::result::Result<Vec<SessionEntry>, ProbeError>,
        cx: &mut Context<Self>,
    ) {
        let valid: HashSet<String> = self.non_current_hosts().into_iter().map(|(c, _)| c).collect();
        if self.host_sessions.apply_probe(&canonical, req_id, result, &valid, Instant::now()) {
            self.switcher_clamp_selection(cx);
            cx.notify();
        }
    }
}
