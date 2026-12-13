//! Read-only snapshots of the sidebar's non-current hosts.

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex, OnceLock, Weak},
    time::{Duration, Instant},
};

use rex_core::{control::ProbeError, hosts::THIS_COMPUTER, program_resume, server, session::SessionEntry};
use tokio::{
    runtime::Handle,
    sync::{Notify, oneshot, watch},
    task::JoinHandle,
};

use crate::{
    activity::Activity, attention::Store, host_picker::redacted_endpoint_label, icons::IconName, settings::RemoteHost,
    sidebar::SessionTabsState, switcher::disambiguate_host_names,
};

mod linux_hints;
mod observer;
mod recovery_hint;
mod retry;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SidebarHost {
    pub canonical: String,
    pub address: String,
    pub name: String,
    pub icon: IconName,
    pub is_local: bool,
    pub is_current: bool,
}

/// The sidebar and pickers number duplicate names in this order, before
/// hiding paused hosts or moving the current host to the top of a list.
pub(crate) fn hosts_in_settings_order<'a>(
    local: &str,
    current: &str,
    remotes: &'a [RemoteHost],
) -> Vec<(SidebarHost, Option<&'a RemoteHost>)> {
    let local_canonical = server::canonical_address(local);
    let current_canonical = server::canonical_address(current);
    let mut seen = HashSet::from([local_canonical.clone()]);
    let mut hosts = Vec::new();
    let mut add = |address: &str, remote: Option<&'a RemoteHost>, canonical: String| {
        let is_local = canonical == local_canonical;
        let host = SidebarHost {
            address: address.to_owned(),
            name: redacted_endpoint_label(address)
                .or_else(|| remote.and_then(|host| redacted_endpoint_label(&host.address)))
                .unwrap_or_else(|| {
                    remote.map_or_else(
                        || if is_local { THIS_COMPUTER } else { "Current Server" }.into(),
                        |host| host.name.clone(),
                    )
                }),
            icon: if is_local { IconName::Monitor } else { remote.map_or(IconName::Server, |h| h.icon.icon()) },
            is_local,
            is_current: canonical == current_canonical,
            canonical,
        };
        hosts.push((host, remote));
    };
    add(local, None, local_canonical.clone());
    for remote in remotes {
        let canonical = server::canonical_address(&remote.address);
        if server::address_refusal(&remote.address).is_none() && seen.insert(canonical.clone()) {
            add(&remote.address, Some(remote), canonical);
        }
    }
    if !seen.contains(&current_canonical) {
        add(current, None, current_canonical.clone());
    }
    hosts
}

/// Host order does not change when a listed host becomes current.
pub fn ordered_hosts(local: &str, current: &str, remotes: &[RemoteHost]) -> Vec<SidebarHost> {
    let hosts = hosts_in_settings_order(local, current, remotes);
    let multi_host = hosts.iter().any(|(_, remote)| remote.is_some_and(|h| !h.paused));
    let names = disambiguate_host_names(hosts.iter().map(|(h, _)| h.name.as_str()));
    hosts
        .into_iter()
        .zip(names)
        .filter_map(|((mut host, remote), name)| {
            if multi_host {
                if remote.is_some_and(|h| h.paused) {
                    return None;
                }
            } else if !host.is_current {
                return None;
            } else if !host.is_local {
                host.address = current.to_owned();
            }
            host.name = name;
            Some(host)
        })
        .collect()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HostStatus {
    #[default]
    Idle,
    Loading,
    Connected,
    Reconnecting(ProbeError),
    Offline(ProbeError),
    NotConnected,
}

impl HostStatus {
    pub(crate) fn probe_error(self) -> Option<ProbeError> {
        match self {
            Self::Offline(error) | Self::Reconnecting(error) => Some(error),
            Self::NotConnected => Some(ProbeError::Unavailable),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RetryDelay {
    Seconds15,
    Seconds30,
    Seconds60,
    Seconds120,
    Seconds240,
}

impl RetryDelay {
    fn from_base(delay: Duration) -> Self {
        match delay.as_secs() {
            15 => Self::Seconds15,
            30 => Self::Seconds30,
            60 => Self::Seconds60,
            120 => Self::Seconds120,
            240 => Self::Seconds240,
            _ => unreachable!("observer retry delay"),
        }
    }

    pub(crate) fn seconds(self) -> u16 {
        match self {
            Self::Seconds15 => 15,
            Self::Seconds30 => 30,
            Self::Seconds60 => 60,
            Self::Seconds120 => 120,
            Self::Seconds240 => 240,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ObserverPhase {
    NotConnected(Option<RetryDelay>),
    Reconnecting(Option<RetryDelay>),
    Offline(Option<RetryDelay>),
    Connected,
}

impl ObserverPhase {
    fn from_status(status: HostStatus, delay: Option<RetryDelay>) -> Self {
        match status {
            HostStatus::Idle | HostStatus::Loading | HostStatus::NotConnected => Self::NotConnected(delay),
            HostStatus::Reconnecting(_) => Self::Reconnecting(delay),
            HostStatus::Offline(_) => Self::Offline(delay),
            HostStatus::Connected => Self::Connected,
        }
    }

    fn has_scheduled_retry(self) -> bool {
        matches!(self, Self::NotConnected(Some(_)) | Self::Reconnecting(Some(_)) | Self::Offline(Some(_)))
    }
}

impl Default for ObserverPhase {
    fn default() -> Self {
        Self::NotConnected(None)
    }
}

/// Unique within one workspace's cache, including after a subscription is replaced.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ObserverId(pub(crate) u64);

#[derive(Debug, Default)]
pub struct HostSnapshot {
    pub status: HostStatus,
    pub(crate) observer_phase: ObserverPhase,
    pub sessions: Vec<SessionEntry>,
    pub tabs: HashMap<String, SessionTabsState>,
    pub activity: Activity,
    // A live handle rather than cached metadata: losing the observer retires it
    // even if the last sidebar snapshot remains visible.
    pub program_resume: Option<program_resume::Model>,
    pub attention: Option<Arc<Store>>,
    pub(crate) has_list: bool,
    pub(crate) awaiting_first_list: bool,
    pub(crate) badge_connection: Option<Instant>,
    pub(crate) badge_list_at: Option<Instant>,
    pub(crate) badge_views: HashMap<String, Instant>,
}

impl HostSnapshot {
    /// The last good list, including an authoritative empty list.
    pub(crate) fn cached_sessions(&self) -> Option<&[SessionEntry]> {
        self.has_list.then_some(self.sessions.as_slice())
    }

    pub(crate) fn loaded_tabs(&self, session: &str) -> Option<&[crate::sidebar::CachedTab]> {
        match self.tabs.get(session)? {
            SessionTabsState::Loaded { tabs, .. } => Some(tabs),
            _ => None,
        }
    }

    fn forget_tab(&mut self, session: &str, window: &str, through_revision: u64) {
        if let Some(SessionTabsState::Loaded { revision, active_window_id, tabs }) = self.tabs.get_mut(session)
            && *revision <= through_revision
        {
            tabs.retain(|tab| tab.id != window);
            if active_window_id.as_deref() == Some(window) {
                *active_window_id = None;
            }
        }
    }

    fn replace_sessions(&mut self, sessions: &[SessionEntry]) -> bool {
        let mut changed = !self.has_list || self.awaiting_first_list;
        self.has_list = true;
        self.awaiting_first_list = false;
        if self.sessions != sessions {
            changed = true;
            let ids: HashSet<_> = sessions.iter().map(|s| s.id.as_str()).collect();
            self.tabs.retain(|id, _| ids.contains(id.as_str()));
            self.badge_views.retain(|id, _| ids.contains(id.as_str()));
            self.activity.retain_sessions(|id| ids.contains(id));
            self.sessions = sessions.to_vec();
        }
        for session in sessions {
            if let std::collections::hash_map::Entry::Vacant(entry) = self.tabs.entry(session.id.clone()) {
                entry.insert(SessionTabsState::Loading);
                changed = true;
            }
        }
        changed
    }
}

impl Clone for HostSnapshot {
    fn clone(&self) -> Self {
        // A snapshot has no live events to race with its next poll.
        let mut activity = Activity::default();
        activity.terminals.clone_from(&self.activity.terminals);
        Self {
            status: self.status,
            observer_phase: self.observer_phase,
            sessions: self.sessions.clone(),
            tabs: self.tabs.clone(),
            activity,
            program_resume: self.program_resume.clone(),
            attention: self.attention.clone(),
            has_list: self.has_list,
            awaiting_first_list: self.awaiting_first_list,
            badge_connection: self.badge_connection,
            badge_list_at: self.badge_list_at,
            badge_views: self.badge_views.clone(),
        }
    }
}

#[derive(Clone, Debug)]
struct Observation {
    snapshot: Arc<HostSnapshot>,
    baseline_at: Option<Instant>,
}

#[derive(Clone, Debug)]
struct Baseline {
    at: Instant,
    snapshot: Arc<HostSnapshot>,
    inventory_at: Option<Instant>,
    live: Option<(Instant, Arc<HostSnapshot>)>,
}

#[derive(Debug, Default)]
pub struct SidebarHostCache {
    snapshots: HashMap<String, Arc<HostSnapshot>>,
    baselines: HashMap<String, Baseline>,
    // A preflight can read a newer view than the observer has delivered.
    missing_tabs: HashMap<String, Vec<MissingTab>>,
    watchers: HashMap<String, Subscription>,
    retries: HashSet<String>,
    generation: u64,
}

#[derive(Debug)]
struct MissingTab {
    session: String,
    window: String,
    revision: u64,
}

#[derive(Debug)]
struct Subscription {
    generation: u64,
    relay: JoinHandle<()>,
    shared: Arc<SharedWatcher>,
}

impl Drop for Subscription {
    fn drop(&mut self) {
        self.relay.abort();
    }
}

impl Subscription {
    fn is_finished(&self) -> bool {
        self.relay.is_finished() || self.shared.task.is_finished()
    }
}

#[derive(Debug)]
struct SharedWatcher {
    observations: watch::Receiver<Option<Observation>>,
    baselines: watch::Sender<Option<Baseline>>,
    retry: Arc<Notify>,
    task: JoinHandle<()>,
}

impl SharedWatcher {
    fn note_baseline(&self, baseline: &Baseline) {
        self.baselines.send_if_modified(|pending| {
            if pending.as_ref().is_some_and(|last| last.at >= baseline.at) {
                return false;
            }
            let mut latest = baseline.clone();
            // An offline handoff can supply metadata without discarding a
            // definitive list the observer has not ingested yet.
            if latest.inventory_at.is_none()
                && let Some(last) = pending.as_ref().filter(|last| last.inventory_at.is_some())
            {
                latest.snapshot = last.snapshot.clone();
                latest.inventory_at = last.inventory_at;
            }
            // A newer definitive list must not drop a live view the observer
            // has not had a chance to ingest. The worker ignores applied seeds.
            if let Some((at, snapshot)) = pending.as_ref().and_then(|last| last.live.as_ref())
                && latest.live.as_ref().is_none_or(|(latest_at, _)| latest_at < at)
            {
                latest.live = Some((*at, snapshot.clone()));
            }
            *pending = Some(latest);
            true
        });
    }
}

impl Drop for SharedWatcher {
    fn drop(&mut self) {
        self.task.abort();
    }
}

static WATCHERS: OnceLock<Mutex<HashMap<String, Weak<SharedWatcher>>>> = OnceLock::new();

type RetryState = Arc<retry::State>;

// Keep deadlines when the last sidebar hides or a workspace changes hosts.
static DIRECT_RETRIES: OnceLock<Mutex<HashMap<String, RetryState>>> = OnceLock::new();

fn direct_retry(address: &str, canonical: &str) -> Option<RetryState> {
    if address.trim().starts_with("ssh://") {
        return None;
    }
    Some(
        DIRECT_RETRIES
            .get_or_init(Default::default)
            .lock()
            .unwrap()
            .entry(canonical.to_owned())
            .or_insert_with(|| Arc::new(retry::State::for_host(canonical)))
            .clone(),
    )
}

pub(crate) fn note_connection_left(address: &str, connected: Instant, left: Instant) {
    if let Some(retry) = direct_retry(address, &server::canonical_address(address)) {
        retry.note_connection_left(connected, left);
    }
}

/// A picker in another window can read an existing sidebar observer without
/// opening a second socket or keeping that observer alive after its sidebar closes.
pub async fn observed_sessions(canonical: &str, timeout: Duration) -> Option<Result<Vec<SessionEntry>, ProbeError>> {
    let mut rx = WATCHERS.get()?.lock().unwrap().get(canonical)?.upgrade()?.observations.clone();
    Some(wait_for_sessions(&mut rx, timeout).await)
}

async fn wait_for_sessions(
    rx: &mut watch::Receiver<Option<Observation>>,
    timeout: Duration,
) -> Result<Vec<SessionEntry>, ProbeError> {
    let read = async {
        let ready =
            |o: &Observation| o.snapshot.cached_sessions().is_some() || o.snapshot.status.probe_error().is_some();
        // A final snapshot remains useful even if its last subscriber closed.
        let get = |o: &Observation| {
            if let Some(error) = o.snapshot.status.probe_error() {
                return Err(error);
            }
            o.snapshot.cached_sessions().map(<[SessionEntry]>::to_vec).ok_or(ProbeError::Unavailable)
        };
        if let Some(o) = rx.borrow().as_ref().filter(|o| ready(o)) {
            return get(o);
        }
        let observation = rx.wait_for(|v| v.as_ref().is_some_and(ready)).await.map_err(|_| ProbeError::Unavailable)?;
        get(observation.as_ref().unwrap())
    };
    tokio::time::timeout(timeout, read).await.unwrap_or(Err(ProbeError::TimedOut))
}

/// A picker in a window with no sidebar can still wake another window's watcher.
pub fn retry_shared(canonical: &str) {
    if let Some(shared) = WATCHERS.get().and_then(|all| all.lock().unwrap().get(canonical)?.upgrade()) {
        shared.retry.notify_one();
    }
}

fn shared_watcher(rt: &Handle, host: &SidebarHost, seed: Arc<HostSnapshot>) -> Arc<SharedWatcher> {
    let mut shared = WATCHERS.get_or_init(Default::default).lock().unwrap();
    shared.retain(|_, watcher| watcher.strong_count() != 0);
    if let Some(watcher) = shared.get(&host.canonical).and_then(Weak::upgrade).filter(|w| !w.task.is_finished()) {
        return watcher;
    }
    let direct = direct_retry(&host.address, &host.canonical);
    let failed = direct.as_ref().and_then(|retry| retry.backoff.lock().unwrap().failure_state(Instant::now()));
    let mut seed = seed;
    let state = Arc::make_mut(&mut seed);
    state.badge_connection = None;
    state.observer_phase = ObserverPhase::default();
    if let Some((status, delay)) = failed {
        state.status = status;
        state.observer_phase = ObserverPhase::from_status(status, delay);
    }
    let initial =
        (seed.has_list || failed.is_some()).then(|| Observation { snapshot: seed.clone(), baseline_at: None });
    let (tx, observations) = watch::channel(initial);
    let (baselines, input) = watch::channel(None);
    let retry = Arc::new(Notify::new());
    let address = host.address.clone();
    let retry_task = retry.clone();
    let task = rt.spawn(async move {
        // Snapshot the hint boundary before arming so a change during setup
        // can still reach the worker that owns this shared subscription.
        let since = recovery_hint::generation();
        let hints = direct.as_ref().and_then(|_| linux_hints::PathHints::for_address(&address));
        observer::watch_host(address, direct, retry_task, seed, tx, input, (since, hints)).await;
    });
    let watcher = Arc::new(SharedWatcher { observations, baselines, retry, task });
    shared.insert(host.canonical.clone(), Arc::downgrade(&watcher));
    watcher
}

async fn relay(
    mut observations: watch::Receiver<Option<Observation>>,
    canonical: String,
    generation: u64,
    emit: impl Fn(SidebarHostUpdate) -> bool,
) {
    // A late subscriber first gets the latest snapshot, even while offline.
    observations.mark_changed();
    while observations.changed().await.is_ok() {
        let Some(observation) = observations.borrow_and_update().clone() else { continue };
        let (tx, rx) = oneshot::channel();
        if !emit(SidebarHostUpdate { canonical: canonical.clone(), generation, observation, _ack: tx }) {
            break;
        }
        // A stalled GUI can only have one queued update. The observer and its
        // other subscribers keep going; this relay skips superseded snapshots.
        let _ = rx.await;
    }
}

/// An opaque message to forward from a watcher to its owning workspace.
pub struct SidebarHostUpdate {
    pub(crate) canonical: String,
    generation: u64,
    observation: Observation,
    _ack: oneshot::Sender<()>,
}

#[cfg(test)]
impl SidebarHostUpdate {
    pub(crate) fn fixture(canonical: &str, id: ObserverId, status: HostStatus, delay: Option<RetryDelay>) -> Self {
        Self::with_snapshot(
            canonical,
            id,
            HostSnapshot { status, observer_phase: ObserverPhase::from_status(status, delay), ..Default::default() },
        )
    }

    pub(crate) fn with_snapshot(canonical: &str, id: ObserverId, snapshot: HostSnapshot) -> Self {
        Self {
            canonical: canonical.into(),
            generation: id.0,
            observation: Observation { snapshot: Arc::new(snapshot), baseline_at: None },
            _ack: oneshot::channel().0,
        }
    }
}

impl SidebarHostCache {
    pub fn get(&self, canonical: &str) -> Option<&HostSnapshot> {
        self.snapshots.get(canonical).map(Arc::as_ref)
    }

    pub fn is_watching(&self, canonical: &str) -> bool {
        self.watchers.get(canonical).is_some_and(|w| !w.is_finished())
    }

    pub(crate) fn awaiting_first_list(&self, canonical: &str) -> bool {
        // Use the accepted snapshot: a reply queued for the UI has not added its rows yet.
        self.get(canonical).is_some_and(|snapshot| snapshot.awaiting_first_list) && self.is_watching(canonical)
    }

    pub(crate) fn observer(&self, canonical: &str) -> Option<(ObserverId, ObserverPhase)> {
        let watcher = self.watchers.get(canonical).filter(|watcher| !watcher.is_finished())?;
        Some((ObserverId(watcher.generation), self.get(canonical)?.observer_phase))
    }

    /// The accepted snapshot belongs to the observer's still-live connection.
    pub(crate) fn connected_snapshot(&self, canonical: &str) -> Option<&HostSnapshot> {
        let subscription = self.watchers.get(canonical).filter(|watcher| !watcher.is_finished())?;
        let latest = subscription.shared.observations.borrow();
        let live = &latest.as_ref()?.snapshot;
        let accepted = self.get(canonical)?;
        (live.status == HostStatus::Connected
            && accepted.status == HostStatus::Connected
            && live.badge_connection.is_some()
            && live.badge_connection == accepted.badge_connection)
            .then_some(accepted)
    }

    /// Stops this workspace's subscription and takes its last known rows.
    pub fn take(&mut self, canonical: &str) -> Option<HostSnapshot> {
        self.watchers.remove(canonical);
        self.retries.remove(canonical);
        self.baselines.remove(canonical);
        self.missing_tabs.remove(canonical);
        self.snapshots.remove(canonical).map(Arc::unwrap_or_clone)
    }

    pub fn seed(&mut self, canonical: &str, mut snapshot: HostSnapshot) {
        self.watchers.remove(canonical);
        self.retries.remove(canonical);
        snapshot.activity.stale();
        snapshot.has_list |= !snapshot.sessions.is_empty() || snapshot.status == HostStatus::Connected;
        self.set_baseline(canonical, Arc::new(snapshot), true);
    }

    /// Applies the authoritative list from a failed exact session switch.
    /// The observer must ingest it before this cache accepts any more rows.
    pub fn note_sessions(&mut self, canonical: &str, sessions: &[SessionEntry]) {
        let mut snapshot = self.snapshots.get(canonical).cloned().unwrap_or_default();
        let state = Arc::make_mut(&mut snapshot);
        state.replace_sessions(sessions);
        state.badge_list_at = Some(Instant::now());
        self.set_baseline(canonical, snapshot, false);
    }

    /// Drop one confirmed-missing tab without restarting a hidden observer.
    pub fn note_missing_tab(&mut self, canonical: &str, session: &str, window: &str, revision: u64) {
        let Some(snapshot) = self.snapshots.get_mut(canonical) else { return };
        if snapshot.tabs.get(session).and_then(loaded_revision).is_some_and(|held| held > revision) {
            return;
        }
        Arc::make_mut(snapshot).forget_tab(session, window, revision);
        let missing = self.missing_tabs.entry(canonical.to_owned()).or_default();
        if let Some(tab) = missing.iter_mut().find(|tab| tab.session == session && tab.window == window) {
            tab.revision = tab.revision.max(revision);
        } else {
            missing.push(MissingTab { session: session.to_owned(), window: window.to_owned(), revision });
        }
    }

    fn set_baseline(&mut self, canonical: &str, snapshot: Arc<HostSnapshot>, live: bool) {
        let at = Instant::now();
        let inventory_at = (!live || snapshot.status == HostStatus::Connected).then_some(at);
        let live = if live {
            Some((at, snapshot.clone()))
        } else {
            self.baselines.get(canonical).and_then(|pending| pending.live.clone())
        };
        let baseline = Baseline { at, snapshot: snapshot.clone(), inventory_at, live };
        let shared = WATCHERS.get().and_then(|all| all.lock().unwrap().get(canonical)?.upgrade());
        if let Some(shared) = shared {
            shared.note_baseline(&baseline);
        }
        self.baselines.insert(canonical.to_owned(), baseline);
        self.snapshots.insert(canonical.to_owned(), snapshot);
    }

    /// Requests an immediate read next time this host is reconciled as visible.
    pub fn retry(&mut self, canonical: &str) {
        if let Some(snapshot) = self.snapshots.get_mut(canonical) {
            // Dropping a connected watcher would reconnect and read the whole host again.
            if snapshot.status == HostStatus::Connected && self.watchers.contains_key(canonical) {
                return;
            }
            self.watchers.remove(canonical);
            self.retries.insert(canonical.to_owned());
            Arc::make_mut(snapshot).status = HostStatus::Idle;
        }
    }

    /// Stops reads and invalidates queued updates without dropping good rows.
    /// Cancel before moving the cache to a workspace with a new message sender.
    pub fn cancel(&mut self) {
        for (canonical, _) in self.watchers.drain() {
            if let Some(snapshot) = self.snapshots.get_mut(&canonical)
                && snapshot.status == HostStatus::Loading
            {
                Arc::make_mut(snapshot).status = HostStatus::Idle;
            }
        }
    }

    /// `emit` should only forward the update to the workspace's message queue.
    #[allow(clippy::too_many_arguments)]
    pub fn reconcile(
        &mut self,
        hosts: &[SidebarHost],
        configured: &[RemoteHost],
        visible: bool,
        shown: &HashSet<String>,
        rt: &Handle,
        emit: impl Fn(SidebarHostUpdate) -> bool + Clone + Send + 'static,
    ) {
        let valid: HashSet<&str> = hosts.iter().map(|h| h.canonical.as_str()).collect();
        // A pause withdraws the forward, not the user's last look at the host.
        // Removal, unlike pause, forgets those rows.
        let paused: HashSet<_> =
            configured.iter().filter(|h| h.paused).map(|h| server::canonical_address(&h.address)).collect();
        self.snapshots.retain(|canonical, _| valid.contains(canonical.as_str()) || paused.contains(canonical));
        self.missing_tabs.retain(|canonical, _| self.snapshots.contains_key(canonical));
        self.baselines.retain(|canonical, _| valid.contains(canonical.as_str()));
        self.retries.retain(|canonical| valid.contains(canonical.as_str()));
        if !visible {
            self.cancel();
        }
        // A filtered-out host keeps its last rows, as a folded or hidden one
        // does, but stops its observer until the sidebar lists it again.
        let watched = |canonical: &str| visible && shown.contains(canonical) && valid.contains(canonical);
        self.watchers.retain(|canonical, _| watched(canonical));
        for host in hosts {
            let canonical = &host.canonical;
            if host.is_current {
                self.watchers.remove(canonical);
                if let Some(snapshot) = self.snapshots.get_mut(canonical)
                    && snapshot.status == HostStatus::Loading
                {
                    Arc::make_mut(snapshot).status = HostStatus::Idle;
                }
                continue;
            }
            if !watched(canonical) {
                continue;
            }
            // A host disconnected from Settings > Remote Hosts is listed but
            // not dialled, so its rows stay as they were last read.
            if crate::host_link::is_disconnected(&host.address) {
                self.watchers.remove(canonical);
                self.retries.remove(canonical);
                if let Some(snapshot) = self.snapshots.get_mut(canonical) {
                    Arc::make_mut(snapshot).status = HostStatus::NotConnected;
                }
                continue;
            }
            let snapshot = self.snapshots.entry(canonical.clone()).or_default();
            if self.watchers.get(canonical).is_none_or(Subscription::is_finished) {
                let state = Arc::make_mut(snapshot);
                state.observer_phase = ObserverPhase::default();
                state.awaiting_first_list = false;
                if host.address.trim().starts_with("ssh://") && observer::ssh_forward(&host.address).is_none() {
                    state.status = HostStatus::NotConnected;
                } else if state.status == HostStatus::Idle {
                    state.status = HostStatus::Loading;
                }
                self.generation += 1;
                let generation = self.generation;
                let shared = shared_watcher(rt, host, snapshot.clone());
                if let Some(baseline) = self.baselines.get(canonical) {
                    shared.note_baseline(baseline);
                }
                if self.retries.remove(canonical) {
                    shared.retry.notify_one();
                }
                let relay = rt.spawn(relay(shared.observations.clone(), canonical.clone(), generation, emit.clone()));
                self.watchers.insert(canonical.clone(), Subscription { generation, relay, shared });
            }
        }
    }

    /// Returns whether the snapshot changed and needs a render.
    pub fn apply(&mut self, update: SidebarHostUpdate) -> bool {
        if !self.watchers.get(&update.canonical).is_some_and(|w| w.generation == update.generation) {
            return false;
        }
        let Some(snapshot) = self.snapshots.get_mut(&update.canonical) else { return false };
        let Observation { snapshot: mut incoming, baseline_at } = update.observation;
        if let Some(baseline) = self.baselines.get(&update.canonical) {
            if baseline_at.is_none_or(|at| at < baseline.at) {
                return update_observer_state(snapshot, &incoming);
            }
            self.baselines.remove(&update.canonical);
        } else if !incoming.has_list && snapshot.has_list {
            return update_observer_state(snapshot, &incoming);
        }
        if Arc::ptr_eq(snapshot, &incoming) {
            return false;
        }
        if let Some(missing) = self.missing_tabs.get_mut(&update.canonical) {
            missing.retain(|tab| {
                if !incoming.sessions.iter().any(|s| s.id == tab.session) {
                    return false;
                }
                let revision = incoming.tabs.get(&tab.session).and_then(loaded_revision);
                if revision.is_some_and(|rev| rev > tab.revision) {
                    return false;
                }
                if incoming.loaded_tabs(&tab.session).is_some_and(|tabs| tabs.iter().any(|t| t.id == tab.window)) {
                    Arc::make_mut(&mut incoming).forget_tab(&tab.session, &tab.window, tab.revision);
                    return true;
                }
                // A read through this revision agrees; no older view can follow it.
                revision != Some(tab.revision)
            });
            if missing.is_empty() {
                self.missing_tabs.remove(&update.canonical);
            }
        }
        *snapshot = incoming;
        true
    }
}

fn update_observer_state(snapshot: &mut Arc<HostSnapshot>, incoming: &HostSnapshot) -> bool {
    let awaiting_first_list = !snapshot.has_list && incoming.awaiting_first_list;
    if snapshot.status == incoming.status
        && snapshot.observer_phase == incoming.observer_phase
        && snapshot.awaiting_first_list == awaiting_first_list
    {
        return false;
    }
    let state = Arc::make_mut(snapshot);
    state.status = incoming.status;
    state.observer_phase = incoming.observer_phase;
    state.awaiting_first_list = awaiting_first_list;
    true
}

fn loaded_revision(tabs: &SessionTabsState) -> Option<u64> {
    match tabs {
        SessionTabsState::Loaded { revision, .. } => Some(*revision),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::HostIcon;

    fn remote(name: &str, address: &str, paused: bool) -> RemoteHost {
        RemoteHost {
            id: name.into(),
            name: name.into(),
            address: address.into(),
            icon: HostIcon::Server,
            paused,
            home_key: None,
            allow_script_questions: false,
            script_questions_identity: None,
        }
    }

    #[test]
    fn host_order_does_not_follow_current_and_paused_hosts_are_omitted() {
        let local = "/unused-local/sidebar-hosts-order.sock";
        let remotes = [
            remote("Build", "ssh://build.example", false),
            remote("Studio", "wss://Studio.Example:443/", false),
            remote("Duplicate", "studio.example", false),
            remote("Paused", "paused.example", true),
            remote("Still Paused", "https://paused.example", false),
        ];
        let hosts = ordered_hosts(local, "https://studio.example", &remotes);
        assert_eq!(hosts.iter().map(|h| h.name.as_str()).collect::<Vec<_>>(), ["This Computer", "Build", "Studio"]);
        assert!(hosts[0].is_local);
        assert!(hosts[2].is_current);
        assert_eq!(ordered_hosts(local, "paused.example", &remotes).len(), 3);
        let extra = ordered_hosts(local, "https://extra.example", &remotes);
        assert_eq!(&extra[..2], &hosts[..2]);
        assert_eq!(extra[3].name, "Current Server");
        assert!(extra[3].is_current);
    }

    #[test]
    fn numbered_host_qualification_follows_configured_order_when_the_current_host_changes() {
        use crate::{
            switcher::{Entry, first_selection},
            workspace::tests::{install_test_terminal_peer, open_test_workspace_at, with_test_workspace_at},
        };

        const FIRST: &str = "https://first.example.invalid";
        const SECOND: &str = "https://second.example.invalid";
        with_test_workspace_at(
            module_path!(),
            "numbered_host_qualification_follows_configured_order_when_the_current_host_changes",
            FIRST,
            |first, cx| {
                let rt = first.read(cx).unwrap().rt.clone();
                let second = open_test_workspace_at(&rt, SECOND, cx);
                for workspace in [first, second] {
                    workspace
                        .update(cx, |ws, _, _| {
                            let (_rt, _peer) = install_test_terminal_peer(ws);
                            ws.local_server = "/fixture/local.sock".into();
                            ws.settings.remote_hosts = vec![
                                RemoteHost {
                                    id: "x".into(),
                                    ..remote("Other", "https://other.example.invalid", false)
                                },
                                RemoteHost { id: "y".into(), ..remote("Étage", FIRST, false) },
                                RemoteHost { id: "x".into(), ..remote("étage", SECOND, false) },
                            ];
                            for address in [FIRST, SECOND] {
                                ws.host_sessions.set_loaded(
                                    &server::canonical_address(address),
                                    vec![],
                                    Instant::now(),
                                );
                            }
                            for query in ["deploy on étage (2)", "Étage (2): deploy"] {
                                let rows = ws.picker_entries(query);
                                let selected = first_selection(&rows, query).unwrap();
                                let Entry::Create { host_address, .. } = &rows[selected] else {
                                    panic!("expected Create")
                                };
                                assert_eq!(host_address, SECOND, "current host: {}", ws.endpoint());
                            }
                            let sidebar = ordered_hosts(&ws.local_server, ws.endpoint(), &ws.settings.remote_hosts);
                            let headers: Vec<_> = ws
                                .picker_entries("")
                                .into_iter()
                                .filter_map(|row| match row {
                                    Entry::HostHeader { host_address, host_name, .. } => {
                                        Some((host_address, host_name))
                                    }
                                    _ => None,
                                })
                                .collect();
                            let listed = ws.listed_hosts();
                            assert_eq!(listed[0].address, ws.endpoint());
                            for (i, host) in sidebar.iter().enumerate() {
                                let label = listed.iter().find(|h| h.canonical == host.canonical).unwrap();
                                assert_eq!(label.name, host.name);
                                assert_eq!(headers[i].0, host.address);
                                assert_eq!(headers[i].1, host.name);
                            }
                        })
                        .unwrap();
                }
            },
        );
    }

    #[test]
    fn a_hidden_paused_host_keeps_its_number_in_the_sidebar() {
        let local = "/fixture/local.sock";
        let remotes =
            [remote("Build", "first.example.invalid", true), remote("Build", "second.example.invalid", false)];
        let sidebar = ordered_hosts(local, local, &remotes);
        assert_eq!(sidebar.iter().map(|h| h.name.as_str()).collect::<Vec<_>>(), ["This Computer", "Build (2)"]);
    }

    #[test]
    fn local_alias_is_ignored_and_no_active_remotes_keeps_only_the_current_host() {
        let local = "/unused-local/sidebar-hosts-fallback.sock";
        let alias = format!("unix://{local}");
        let remotes = [remote("Renamed", &alias, true), remote("Paused", "paused.example", true)];
        let local_hosts = ordered_hosts(local, &alias, &remotes);
        assert_eq!(local_hosts.len(), 1);
        assert_eq!(local_hosts[0].name, "This Computer");
        assert!(local_hosts[0].is_current && local_hosts[0].is_local);
        let cli = ordered_hosts(local, "cli.example", &remotes);
        assert_eq!(cli.len(), 1);
        assert!(cli[0].is_current && !cli[0].is_local);
        let paused_cli = ordered_hosts(local, "https://paused.example", &remotes);
        assert_eq!(paused_cli.len(), 1);
        assert!(paused_cli[0].is_current && !paused_cli[0].is_local);
        assert_eq!(paused_cli[0].name, "Paused");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn relay_bounds_queued_updates_and_replays_retained_rows_to_late_subscribers() {
        let state = |label: &str| {
            Some(Observation {
                baseline_at: None,
                snapshot: Arc::new(HostSnapshot {
                    status: HostStatus::Offline(ProbeError::TimedOut),
                    sessions: vec![SessionEntry { id: "s".into(), label: label.into() }],
                    has_list: true,
                    ..Default::default()
                }),
            })
        };
        let (tx, observations) = watch::channel(state("original"));
        let (emit, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut first =
            Box::pin(relay(observations, "example.test".into(), 1, move |update| emit.send(update).is_ok()));
        assert!(futures::poll!(&mut first).is_pending());
        let first_update = rx.try_recv().unwrap();
        assert_eq!(first_update.observation.snapshot.sessions[0].label, "original");
        tx.send_replace(state("superseded"));
        tx.send_replace(state("latest"));
        assert!(futures::poll!(&mut first).is_pending());
        assert!(rx.try_recv().is_err());

        let (emit, mut late_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut late =
            Box::pin(relay(tx.subscribe(), "example.test".into(), 2, move |update| emit.send(update).is_ok()));
        assert!(futures::poll!(&mut late).is_pending());
        let late_update = late_rx.try_recv().unwrap();
        assert_eq!(late_update.observation.snapshot.sessions[0].label, "latest");
        assert_eq!(late_update.observation.snapshot.status, HostStatus::Offline(ProbeError::TimedOut));
        drop(first_update);
        assert!(futures::poll!(&mut first).is_pending());
        assert_eq!(rx.try_recv().unwrap().observation.snapshot.sessions[0].label, "latest");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn borrowed_picker_snapshot_reports_failure_even_with_a_cached_list() {
        let error = ProbeError::TimedOut;
        let snapshot = HostSnapshot { status: HostStatus::Offline(error), ..Default::default() };
        let (tx, mut feed) =
            watch::channel(Some(Observation { snapshot: Arc::new(snapshot.clone()), baseline_at: None }));
        assert_eq!(wait_for_sessions(&mut feed, Duration::ZERO).await, Err(error));
        for sessions in [vec![SessionEntry { id: "s".into(), label: "Work".into() }], Vec::new()] {
            let mut snapshot = snapshot.clone();
            snapshot.replace_sessions(&sessions);
            for status in [HostStatus::Offline(error), HostStatus::Reconnecting(error)] {
                snapshot.status = status;
                tx.send_replace(Some(Observation { snapshot: Arc::new(snapshot.clone()), baseline_at: None }));
                assert_eq!(wait_for_sessions(&mut feed, Duration::ZERO).await, Err(error));
            }
            for status in [HostStatus::Loading, HostStatus::Connected] {
                snapshot.status = status;
                tx.send_replace(Some(Observation { snapshot: Arc::new(snapshot.clone()), baseline_at: None }));
                assert_eq!(wait_for_sessions(&mut feed, Duration::ZERO).await, Ok(sessions.clone()));
            }
        }
        drop(tx);
        assert_eq!(wait_for_sessions(&mut feed, Duration::ZERO).await, Ok(Vec::new()));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn handoff_seed_survives_old_replay_until_the_shared_watcher_acknowledges_it() {
        let remotes = [remote("Build", "build-handoff.example", false)];
        let local = "/unused-local/sidebar-hosts-handoff.sock";
        let hosts = ordered_hosts(local, local, &remotes);
        let host = &hosts[1].canonical;
        let rt = Handle::current();
        let mut first = SidebarHostCache::default();
        let mut second = SidebarHostCache::default();
        let all: HashSet<String> = hosts.iter().map(|h| h.canonical.clone()).collect();
        first.reconcile(&hosts, &[], true, &all, &rt, |_| true);

        let apply = |cache: &mut SidebarHostCache, observation| {
            cache.apply(SidebarHostUpdate {
                canonical: host.clone(),
                generation: cache.watchers[host].generation,
                observation,
                _ack: oneshot::channel().0,
            })
        };
        let entry = |id: &str, label: &str| SessionEntry { id: id.into(), label: label.into() };
        let view = |revision| SessionTabsState::Loaded { revision, active_window_id: None, tabs: Vec::new() };
        let revision = |cache: &SidebarHostCache| loaded_revision(&cache.get(host).unwrap().tabs["s"]);
        let observed = |name, rev, baseline_at, status, delay| Observation {
            snapshot: Arc::new(HostSnapshot {
                status,
                observer_phase: ObserverPhase::from_status(status, delay),
                sessions: vec![entry("s", name)],
                tabs: HashMap::from([("s".into(), view(rev))]),
                has_list: true,
                ..Default::default()
            }),
            baseline_at,
        };
        assert!(apply(&mut first, observed("Observer", 3, None, HostStatus::Connected, None)));

        second.seed(
            host,
            HostSnapshot {
                status: HostStatus::Connected,
                sessions: vec![entry("s", "Live"), entry("extra", "New live session")],
                tabs: HashMap::from([("s".into(), view(7))]),
                ..Default::default()
            },
        );
        second.reconcile(&hosts, &[], true, &all, &rt, |_| true);
        assert!(Arc::ptr_eq(&first.watchers[host].shared, &second.watchers[host].shared));
        assert_eq!(second.observer(host).unwrap().1, ObserverPhase::NotConnected(None));
        let baseline_at = second.baselines[host].at;
        let offline = HostStatus::Offline(ProbeError::TimedOut);
        let delay = Some(RetryDelay::Seconds60);
        let failure = observed("Observer", 3, None, offline, delay);
        assert!(apply(&mut first, failure.clone()));
        assert!(apply(&mut second, failure));
        assert_eq!(first.observer(host).unwrap().1, ObserverPhase::Offline(delay));
        assert_eq!(second.observer(host).unwrap().1, ObserverPhase::Offline(delay));
        let snapshot = second.get(host).unwrap();
        assert_eq!(snapshot.status, offline);
        assert_eq!(snapshot.sessions, [entry("s", "Live"), entry("extra", "New live session")]);
        assert_eq!(revision(&second), Some(7));

        assert!(!apply(&mut second, observed("Old in-flight read", 4, None, offline, delay)));
        assert_eq!(second.get(host).unwrap().sessions[0].label, "Live");

        let newest = observed("Fresh inventory", 8, Some(baseline_at), HostStatus::Connected, None);
        assert!(apply(&mut second, newest.clone()));
        assert_eq!(revision(&second), Some(8));
        assert!(!second.baselines.contains_key(host));
        assert!(apply(&mut first, newest));
        assert_eq!(revision(&first), Some(8));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn definitive_session_list_removes_rows_even_if_the_next_observation_is_offline() {
        let local = "/unused-local/sidebar-hosts-session-gone.sock";
        let hosts = ordered_hosts(local, local, &[remote("Build", "build-gone.example", false)]);
        let host = &hosts[1].canonical;
        let entry = |id: &str| SessionEntry { id: id.into(), label: id.into() };
        let mut before = HostSnapshot {
            status: HostStatus::Connected,
            sessions: vec![entry("kept"), entry("gone")],
            ..Default::default()
        };
        before.tabs.insert("gone".into(), SessionTabsState::Loading);
        before.activity.sample_title("gone", "b", &serde_json::json!({"title": "Old title"}), 1, false);
        let mut cache = SidebarHostCache::default();
        cache.seed(host, before.clone());
        let all: HashSet<String> = hosts.iter().map(|h| h.canonical.clone()).collect();
        cache.reconcile(&hosts, &[], true, &all, &Handle::current(), |_| true);
        let generation = cache.watchers[host].generation;
        let old_baseline = cache.baselines[host].clone();
        cache.note_sessions(host, &[entry("kept")]);
        let shared = &cache.watchers[host].shared;
        shared.note_baseline(&old_baseline);
        let pending = shared.baselines.borrow().clone().unwrap();
        assert_eq!(pending.snapshot.sessions, [entry("kept")]);
        assert_eq!(pending.live.as_ref().map(|(at, _)| *at), Some(old_baseline.at));
        let pruned = cache.get(host).unwrap();
        assert_eq!(pruned.sessions, [entry("kept")]);
        assert!(!pruned.tabs.contains_key("gone"));
        assert_eq!(pruned.activity.title("b"), None);

        before.status = HostStatus::Offline(ProbeError::TimedOut);
        before.has_list = true;
        assert!(cache.apply(SidebarHostUpdate {
            canonical: host.clone(),
            generation,
            observation: Observation { snapshot: Arc::new(before), baseline_at: Some(old_baseline.at) },
            _ack: oneshot::channel().0,
        }));
        let after = cache.get(host).unwrap();
        assert_eq!(after.status, HostStatus::Offline(ProbeError::TimedOut));
        assert_eq!(after.sessions, [entry("kept")]);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn an_older_observation_cannot_bring_back_a_confirmed_missing_tab() {
        let local = "/unused-local/sidebar-tabs-gone.sock";
        let remotes = [remote("Build", "ssh://tabs-gone.example", false)];
        let hosts = ordered_hosts(local, local, &remotes);
        let host = &hosts[1].canonical;
        let snapshot = |revision| {
            let (_, active_window_id, tabs) = crate::sidebar::parse_view_tabs(&serde_json::json!({
                "active_window_id": "gone", "windows": [{"window_id": "gone"}, {"window_id": "kept"}]
            }));
            HostSnapshot {
                sessions: vec![SessionEntry { id: "s".into(), label: "Work".into() }],
                tabs: HashMap::from([("s".into(), SessionTabsState::Loaded { revision, active_window_id, tabs })]),
                has_list: true,
                ..Default::default()
            }
        };
        let mut cache = SidebarHostCache::default();
        cache.seed(host, snapshot(2));
        cache.note_missing_tab(host, "s", "gone", 3);
        assert!(!cache.is_watching(host));
        let check = |cache: &SidebarHostCache, absent| {
            let tabs = cache.get(host).unwrap().loaded_tabs("s").unwrap();
            assert_eq!(tabs.iter().all(|tab| tab.id != "gone"), absent);
            assert!(tabs.iter().any(|tab| tab.id == "kept"));
        };
        check(&cache, true);
        let all = hosts.iter().map(|h| h.canonical.clone()).collect();
        cache.reconcile(&hosts, &remotes, true, &all, &Handle::current(), |_| true);
        let generation = cache.watchers[host].generation;
        let baseline_at = cache.baselines[host].at;
        for (revision, absent) in [(2, true), (3, true), (4, false)] {
            assert!(cache.apply(SidebarHostUpdate {
                canonical: host.clone(),
                generation,
                observation: Observation { snapshot: Arc::new(snapshot(revision)), baseline_at: Some(baseline_at) },
                _ack: oneshot::channel().0,
            }));
            check(&cache, absent);
        }
        cache.note_missing_tab(host, "s", "gone", 3);
        check(&cache, false);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn pausing_preserves_last_rows_but_removing_forgets_them() {
        let addr = "ssh://paused.example";
        let rt = Handle::current();
        let mut cache = SidebarHostCache::default();
        cache.note_sessions(addr, &[SessionEntry { id: "s".into(), label: "Editor".into() }]);
        for paused in [true, false] {
            let remotes = [remote("Editor host", addr, paused)];
            let hosts = ordered_hosts("/unused-local", "/unused-local", &remotes);
            let all: HashSet<String> = hosts.iter().map(|h| h.canonical.clone()).collect();
            cache.reconcile(&hosts, &remotes, true, &all, &rt, |_| true);
            assert_eq!(cache.is_watching(addr), !paused);
            assert_eq!(cache.get(addr).unwrap().sessions[0].label, "Editor");
            if !paused {
                assert_eq!(cache.get(addr).unwrap().status, HostStatus::NotConnected);
            }
        }
        cache.reconcile(&[], &[], false, &HashSet::new(), &rt, |_| true);
        assert!(cache.get(addr).is_none());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn visible_windows_share_a_watcher_and_cancellation_invalidates_queued_reads() {
        let local = "/unused-local/sidebar-hosts-watch.sock";
        let remotes = [remote("SSH", "ssh://dev.example", false)];
        let hosts = ordered_hosts(local, "https://current.example", &remotes);
        let host = &hosts[0].canonical;
        let rt = Handle::current();
        let no_messages = |_| true;
        let all: HashSet<String> = hosts.iter().map(|h| h.canonical.clone()).collect();
        let mut first = SidebarHostCache::default();
        let mut second = SidebarHostCache::default();
        // No watcher can run until this current-thread test yields.
        first.reconcile(&hosts, &remotes, true, &all, &rt, no_messages);
        second.reconcile(&hosts, &remotes, true, &all, &rt, no_messages);
        assert_eq!(first.get(&hosts[1].canonical).unwrap().status, HostStatus::NotConnected);
        assert!(first.is_watching(host));
        assert!(first.is_watching(&hosts[1].canonical));
        assert!(!first.is_watching(&hosts[2].canonical));
        assert!(!Arc::ptr_eq(&first.watchers[host].shared, &first.watchers[&hosts[1].canonical].shared));
        assert!(Arc::ptr_eq(&first.watchers[host].shared, &second.watchers[host].shared));
        let generation = first.watchers[host].generation;
        let update = || SidebarHostUpdate {
            canonical: host.clone(),
            generation,
            observation: Observation {
                baseline_at: None,
                snapshot: Arc::new(HostSnapshot {
                    status: HostStatus::Connected,
                    has_list: true,
                    ..Default::default()
                }),
            },
            _ack: oneshot::channel().0,
        };
        assert!(first.apply(update()));
        first.reconcile(&hosts, &remotes, false, &all, &rt, no_messages);
        assert!(!first.is_watching(host));
        assert!(second.is_watching(host));
        assert!(!first.apply(update()));
        assert_eq!(first.get(host).unwrap().status, HostStatus::Connected);
        first.retry(host);
        first.reconcile(&hosts, &remotes, true, &all, &rt, no_messages);
        assert!(!first.apply(update()));
        assert!(Arc::ptr_eq(&first.watchers[host].shared, &second.watchers[host].shared));
        let cached = first.take(host).unwrap();
        assert_eq!(cached.status, HostStatus::Loading);
        assert_eq!(cached.cached_sessions(), Some(&[][..]));
        assert!(first.get(host).is_none());
        second.cancel();
    }

    #[tokio::test]
    async fn handoff_baselines_and_last_subscriber_restart_preserve_the_outage_deadline() {
        let address = "unix:///unused-local/sidebar-hosts-outage.sock";
        let local = "/unused-local/sidebar-hosts-outage-local.sock";
        let remotes = [remote("Work", address, false)];
        let hosts = ordered_hosts(local, local, &remotes);
        let canonical = &hosts[1].canonical;
        let all = hosts.iter().map(|host| host.canonical.clone()).collect();
        let rt = Handle::current();
        let now = Instant::now();
        let lost = now - Duration::from_secs(600);
        note_connection_left(address, lost - Duration::from_secs(60), lost);
        let retry = direct_retry(address, canonical).unwrap();
        retry.backoff.lock().unwrap().failure(now, ProbeError::ConnectionRefused);
        let deadline = retry.backoff.lock().unwrap().deadline();
        let mut first = SidebarHostCache::default();
        let mut second = SidebarHostCache::default();
        first.seed(canonical, HostSnapshot { has_list: true, ..Default::default() });
        let reconcile = |cache: &mut SidebarHostCache| cache.reconcile(&hosts, &remotes, true, &all, &rt, |_| true);
        reconcile(&mut first);
        reconcile(&mut second);
        assert!(Arc::ptr_eq(&first.watchers[canonical].shared, &second.watchers[canonical].shared));
        let original = Arc::downgrade(&first.watchers[canonical].shared);
        let wait_for_baseline = |cache: &SidebarHostCache| cache.watchers[canonical].shared.observations.clone();
        wait_for_baseline(&second)
            .wait_for(|update| update.as_ref().is_some_and(|o| o.baseline_at.is_some()))
            .await
            .unwrap();
        second.note_sessions(canonical, &[]);
        note_connection_left(address, lost, now);
        assert_eq!(retry.backoff.lock().unwrap().deadline(), deadline);
        second.cancel();
        assert!(original.upgrade().is_some());
        first.cancel();
        assert!(original.upgrade().is_none());

        reconcile(&mut second);
        let mut updates = wait_for_baseline(&second);
        updates.wait_for(|update| update.as_ref().is_some_and(|o| o.baseline_at.is_some())).await.unwrap();
        assert_eq!(retry.backoff.lock().unwrap().deadline(), deadline);
        assert_eq!(
            updates.borrow().as_ref().unwrap().snapshot.status,
            HostStatus::Offline(ProbeError::ConnectionRefused)
        );
        retry_shared(canonical);
        tokio::time::timeout(
            Duration::from_secs(5),
            updates.wait_for(|update| {
                update.as_ref().is_some_and(|o| matches!(o.snapshot.status, HostStatus::Offline(_)))
                    && retry.backoff.lock().unwrap().deadline() > deadline
            }),
        )
        .await
        .unwrap()
        .unwrap();
        let new_deadline = retry.backoff.lock().unwrap().deadline().unwrap();
        assert!(new_deadline >= now + Duration::from_secs(60));
        assert!(new_deadline > deadline.unwrap());
    }

    #[tokio::test]
    async fn a_new_active_loss_wakes_an_observer_waiting_on_an_old_outage() {
        let address = "unix:///unused-local/sidebar-hosts-new-outage.sock";
        let canonical = server::canonical_address(address);
        let now = Instant::now();
        let old_loss = now - Duration::from_secs(600);
        let old_connection = old_loss - Duration::from_secs(1);
        note_connection_left(address, old_connection, old_loss);
        let retry = direct_retry(address, &canonical).unwrap();
        assert_eq!(
            retry.backoff.lock().unwrap().failure(now, ProbeError::ConnectionRefused).0,
            HostStatus::Offline(ProbeError::ConnectionRefused)
        );

        let wait = retry.wait_until_due();
        tokio::pin!(wait);
        assert!(futures::poll!(&mut wait).is_pending());
        note_connection_left(address, old_connection, now);
        assert!(futures::poll!(&mut wait).is_pending());
        note_connection_left(address, now - Duration::from_secs(15), now);
        assert!(futures::poll!(&mut wait).is_ready());
        assert_eq!(
            retry.backoff.lock().unwrap().failure(now, ProbeError::ConnectionRefused).0,
            HostStatus::Reconnecting(ProbeError::ConnectionRefused)
        );
    }

    #[tokio::test]
    async fn retrying_a_connected_host_keeps_its_watcher() {
        let local = "/unused-local/sidebar-hosts-retry.sock";
        let remotes = [remote("SSH", "ssh://retry.example", false)];
        let hosts = ordered_hosts(local, "https://current.example", &remotes);
        let host = &hosts[0].canonical;
        let rt = Handle::current();
        let mut cache = SidebarHostCache::default();
        let all: HashSet<String> = hosts.iter().map(|h| h.canonical.clone()).collect();
        cache.reconcile(&hosts, &remotes, true, &all, &rt, |_| true);
        let generation = cache.watchers[host].generation;
        assert!(cache.apply(SidebarHostUpdate {
            canonical: host.clone(),
            generation,
            observation: Observation {
                baseline_at: None,
                snapshot: Arc::new(HostSnapshot {
                    status: HostStatus::Connected,
                    has_list: true,
                    ..Default::default()
                }),
            },
            _ack: oneshot::channel().0,
        }));
        cache.retry(host);
        assert_eq!(cache.watchers[host].generation, generation);
        assert_eq!(cache.get(host).unwrap().status, HostStatus::Connected);
        cache.cancel();
    }

    #[tokio::test]
    async fn filtering_a_host_out_stops_its_observer_and_showing_it_starts_it_again() {
        let local = "/unused-local/sidebar-hosts-filter.sock";
        let remotes = [remote("Build", "filter.example", false)];
        let hosts = ordered_hosts(local, local, &remotes);
        let remote = &hosts[1].canonical;
        let rt = Handle::current();
        let mut cache = SidebarHostCache::default();
        let all: HashSet<String> = hosts.iter().map(|h| h.canonical.clone()).collect();
        cache.reconcile(&hosts, &remotes, true, &all, &rt, |_| true);
        assert!(cache.is_watching(remote));

        let only_local: HashSet<String> = HashSet::from([hosts[0].canonical.clone()]);
        cache.reconcile(&hosts, &remotes, true, &only_local, &rt, |_| true);
        assert!(!cache.is_watching(remote));
        assert!(cache.get(remote).is_some(), "the last rows stay for when it is listed again");

        cache.reconcile(&hosts, &remotes, true, &all, &rt, |_| true);
        assert!(cache.is_watching(remote));
        cache.cancel();
    }
}
