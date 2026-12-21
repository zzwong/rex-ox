//! Reads non-current hosts over one passive, deadline-bound control connection.

use std::{
    collections::{HashMap, HashSet},
    future::{Future, pending},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use futures::{StreamExt, stream};
use rex_core::{
    control::{self, Control, Event, ProbeError, classify_probe_error},
    program::Process,
    prompt,
    session::{self, SessionEntry},
    ssh,
};
use serde_json::{Value, json};
use tokio::{
    sync::{Notify, Semaphore, SemaphorePermit, mpsc, watch},
    time::{self, Instant as Tick, MissedTickBehavior},
};

use super::{
    Baseline, HostSnapshot, HostStatus, Observation, ObserverPhase, RetryDelay, RetryState,
    linux_hints::PathHints,
    loaded_revision,
    recovery_hint::{self, Admission},
};
use crate::{
    attention::Store,
    sidebar::{CachedTab, SessionTabsState, parse_view_tabs},
    sidebar_ssh::{self, Forward},
};

const CONNECT_WITHIN: Duration = Duration::from_secs(5);
const ANSWER_WITHIN: Duration = Duration::from_secs(3);
const SAFETY_REFRESH: Duration = Duration::from_secs(120);
const ATTENTION_REFRESH: Duration = Duration::from_secs(5);
const COALESCE: Duration = Duration::from_millis(75);
const READ_RETRY: Duration = Duration::from_millis(200);
const FIRST_RETRY: Duration = Duration::from_secs(15);
const SHORT_RETRY: Duration = Duration::from_secs(30);
const MAX_RETRY: Duration = Duration::from_secs(240);
const READS_IN_FLIGHT: usize = 4;
const HANDSHAKES_IN_FLIGHT: usize = 4;

static HANDSHAKES: Semaphore = Semaphore::const_new(HANDSHAKES_IN_FLIGHT);
static AMBIENT: Admission = Admission::new();

type Reply = (Value, u64);
type TerminalKey = (String, String);

#[derive(Default)]
struct Sampled {
    records: u64,
    process: u64,
    title: u64,
}

struct ViewRead {
    tabs: SessionTabsState,
    terminals: HashSet<String>,
}

struct TerminalRead {
    session: String,
    block: String,
    records: Option<Reply>,
    records_requested_at: Instant,
    process: Option<Reply>,
    title: Option<Reply>,
}

enum HostRead {
    Sessions(Vec<SessionEntry>),
    AwaitingFirstList(bool),
    ListSampleAt(Instant),
    Attention(Arc<Store>),
    View(String, Result<ViewRead, ProbeError>),
    Terminal(TerminalRead),
    Status(HostStatus, Option<RetryDelay>),
}

impl HostSnapshot {
    fn apply(&mut self, read: &HostRead) -> bool {
        match read {
            HostRead::Sessions(sessions) => {
                let changed = self.replace_sessions(sessions);
                if changed || self.badge_list_at.is_none() {
                    self.badge_list_at = Some(Instant::now());
                    true
                } else {
                    false
                }
            }
            HostRead::AwaitingFirstList(pending) => {
                std::mem::replace(&mut self.awaiting_first_list, *pending) != *pending
            }
            HostRead::ListSampleAt(at) => {
                self.badge_list_at = Some(*at);
                true
            }
            HostRead::Attention(attention) => {
                if self.attention.as_ref() == Some(attention) {
                    return false;
                }
                self.attention = Some(attention.clone());
                true
            }
            HostRead::View(id, result) => {
                let Some(previous) = self.tabs.get_mut(id) else { return false };
                let next = match result {
                    Ok(view) => {
                        if let (
                            SessionTabsState::Loaded { revision: last, .. },
                            SessionTabsState::Loaded { revision: incoming, .. },
                        ) = (&*previous, &view.tabs)
                            && incoming < last
                        {
                            return false;
                        }
                        let count = self.activity.terminals.len();
                        self.activity.terminals.retain(|b, t| &t.session != id || view.terminals.contains(b));
                        if *previous == view.tabs && self.badge_views.contains_key(id) {
                            return count != self.activity.terminals.len();
                        }
                        self.badge_views.insert(id.clone(), Instant::now());
                        *previous = view.tabs.clone();
                        return true;
                    }
                    Err(_) if matches!(previous, SessionTabsState::Loaded { .. }) => return false,
                    Err(error) => SessionTabsState::Unavailable(error.label().to_owned()),
                };
                if *previous == next {
                    return false;
                }
                *previous = next;
                true
            }
            HostRead::Terminal(TerminalRead { session, block, records, records_requested_at, process, title }) => {
                if !matches!(self.tabs.get(session), Some(SessionTabsState::Loaded { tabs, .. })
                    if tabs.iter().any(|tab| tab.blocks.contains(block)))
                {
                    return false;
                }
                let previous = self.activity.terminals.get(block).cloned();
                if let Some((records, _)) = records {
                    self.activity.load_at(session, block, records, *records_requested_at);
                }
                if let Some((process, seq)) = process {
                    self.activity.load_front(session, block, process, *seq);
                }
                if let Some((title, seq)) = title {
                    self.activity.sample_title(session, block, title, *seq, false);
                }
                previous.as_ref() != self.activity.terminals.get(block)
            }
            HostRead::Status(status, delay) => {
                let phase = ObserverPhase::from_status(*status, *delay);
                let changed = self.status != *status || self.observer_phase != phase;
                self.status = *status;
                self.observer_phase = phase;
                changed
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WatchError {
    Probe(ProbeError),
    NotConnected,
}

impl From<ProbeError> for WatchError {
    fn from(error: ProbeError) -> Self {
        Self::Probe(error)
    }
}

struct SshBackoff(Duration);

impl Default for SshBackoff {
    fn default() -> Self {
        Self(FIRST_RETRY)
    }
}

impl SshBackoff {
    fn failure(&mut self, error: WatchError) -> (Duration, HostStatus) {
        let delay = self.0;
        self.0 = (delay * 2).min(MAX_RETRY);
        let status = match error {
            WatchError::NotConnected => HostStatus::NotConnected,
            WatchError::Probe(error) if delay <= SHORT_RETRY => HostStatus::Reconnecting(error),
            WatchError::Probe(error) => HostStatus::Offline(error),
        };
        (delay, status)
    }
}

pub(super) fn ssh_forward(address: &str) -> Option<Forward> {
    let forward = sidebar_ssh::attached_forward(address)?;
    (ssh::existing_local_socket(&forward.address).as_ref() == Some(&forward.socket)).then_some(forward)
}

// Never give Control an SSH address: it would try to create its own forward.
fn forward_target(socket: &std::path::Path) -> Result<String, WatchError> {
    socket.to_str().map(|path| format!("unix://{path}")).ok_or(WatchError::NotConnected)
}

// A clean close tells the server not to reserve a resumable client.
struct ReadControl(Control);

impl Drop for ReadControl {
    fn drop(&mut self) {
        self.0.close();
    }
}

struct Publisher {
    snapshot: Arc<HostSnapshot>,
    baseline_at: Option<Instant>,
    tx: watch::Sender<Option<Observation>>,
    sampled: HashMap<TerminalKey, Sampled>,
    list_seq: u64,
    view_seq: HashMap<String, u64>,
}

impl Publisher {
    fn new(snapshot: Arc<HostSnapshot>, tx: watch::Sender<Option<Observation>>) -> Self {
        Self { snapshot, baseline_at: None, tx, sampled: HashMap::new(), list_seq: 0, view_seq: HashMap::new() }
    }

    fn apply_events(&mut self, events: HashMap<TerminalKey, TerminalEvents>) {
        if events.is_empty() {
            return;
        }
        let previous = self.snapshot.clone();
        let state = Arc::make_mut(&mut self.snapshot);
        let mut changed = false;
        for (key, events) in events {
            let (session, block) = &key;
            if terminal_title(state, session, block).is_none() {
                continue;
            }
            let sampled = self.sampled.entry(key.clone()).or_default();
            let watermark = events.watermark();
            events.apply(state, session, block, Some(sampled));
            sampled.records = sampled.records.max(watermark.records);
            sampled.process = sampled.process.max(watermark.process);
            sampled.title = sampled.title.max(watermark.title);
            changed |= previous.activity.terminals.get(block) != state.activity.terminals.get(block);
        }
        if changed {
            self.broadcast();
        } else {
            self.snapshot = previous;
        }
    }

    fn install(&mut self, baseline: Baseline) -> bool {
        if self.baseline_at.is_some_and(|at| at >= baseline.at) {
            self.publish(vec![HostRead::AwaitingFirstList(false)]);
            return false;
        }
        let state = Arc::make_mut(&mut self.snapshot);
        state.awaiting_first_list = false;
        // The channel can carry a definitive list already ingested before a
        // later poll. An offline seed must not replay it over that newer list.
        if baseline.snapshot.has_list
            && (!state.has_list
                || baseline.inventory_at.is_some_and(|at| self.baseline_at.is_none_or(|previous| previous < at)))
        {
            state.replace_sessions(&baseline.snapshot.sessions);
            state.badge_list_at = baseline.snapshot.badge_list_at.or(baseline.inventory_at);
        }
        if let Some((at, seed)) = baseline.live
            && self.baseline_at.is_none_or(|previous| previous < at)
        {
            for (id, fresh) in &seed.tabs {
                if let Some(held) = state.tabs.get_mut(id)
                    && loaded_revision(fresh).is_some_and(|rev| loaded_revision(held).is_none_or(|old| rev >= old))
                {
                    *held = fresh.clone();
                    if let Some(at) = seed.badge_views.get(id) {
                        state.badge_views.insert(id.clone(), *at);
                    }
                }
            }
            let in_view = |id: &str, block: &str| {
                matches!(state.tabs.get(id), Some(SessionTabsState::Loaded { tabs, .. })
                if tabs.iter().any(|tab| tab.blocks.iter().any(|b| b == block)))
            };
            state.activity.terminals.retain(|block, t| {
                !matches!(state.tabs.get(&t.session), Some(SessionTabsState::Loaded { .. }))
                    || in_view(&t.session, block)
            });
            state.activity.terminals.extend(
                seed.activity.terminals.iter().filter(|(block, t)| in_view(&t.session, block)).map(|(block, t)| {
                    let mut terminal = t.clone();
                    terminal.titles.rebase();
                    (block.clone(), terminal)
                }),
            );
            if state.attention.is_none() {
                state.attention = seed.attention.clone();
            }
        }
        self.baseline_at = Some(baseline.at);
        self.broadcast();
        true
    }

    fn publish(&mut self, reads: Vec<HostRead>) {
        if reads.iter().all(|read| match read {
            HostRead::Status(status, delay) => {
                *status == self.snapshot.status
                    && ObserverPhase::from_status(*status, *delay) == self.snapshot.observer_phase
            }
            HostRead::Attention(attention) => self.snapshot.attention.as_ref() == Some(attention),
            HostRead::AwaitingFirstList(pending) => self.snapshot.awaiting_first_list == *pending,
            _ => false,
        }) {
            return;
        }
        let previous = self.snapshot.clone();
        let state = Arc::make_mut(&mut self.snapshot);
        let mut changed = false;
        for read in &reads {
            changed |= state.apply(read);
        }
        if changed {
            self.broadcast();
        } else {
            self.snapshot = previous;
        }
    }

    fn clear_scheduled_retry(&mut self) {
        if self.snapshot.observer_phase.has_scheduled_retry() {
            self.publish(vec![HostRead::Status(self.snapshot.status, None)]);
        }
    }

    fn broadcast(&self) {
        self.tx.send_replace(Some(Observation { snapshot: self.snapshot.clone(), baseline_at: self.baseline_at }));
    }
}

pub(super) async fn watch_host(
    address: String,
    direct: Option<RetryState>,
    retry: Arc<Notify>,
    snapshot: Arc<HostSnapshot>,
    tx: watch::Sender<Option<Observation>>,
    mut baselines: watch::Receiver<Option<Baseline>>,
    (mut since, mut hints): (u64, Option<PathHints>),
) {
    // Subscribe before the first lookup so an attach between lookup and sleep wakes us.
    let mut ssh_changes = address.trim().starts_with("ssh://").then(sidebar_ssh::changes);
    let canonical = rex_core::server::canonical_address(&address);
    let mut publisher = Publisher::new(snapshot, tx);
    let mut backoff = SshBackoff::default();
    let mut wake = Tick::now();
    let mut last_forward = None;
    loop {
        let mut subscription =
            InitialSubscription { recovery: direct.as_ref().map(|state| &state.backoff), ..Default::default() };
        let error = tokio::select! {
            biased;
            notified = baselines.changed() => {
                if notified.is_err() { break; }
                let baseline = baselines.borrow_and_update().clone();
                // Close the old sample's connection before acknowledging a new baseline.
                if baseline.is_some_and(|baseline| publisher.install(baseline)) && direct.is_none() {
                    backoff = SshBackoff::default();
                    wake = Tick::now();
                }
                continue;
            }
            _ = retry.notified() => {
                // A notification can already be pending when the close arrives.
                if super::policy_retry(&canonical).stopped {
                    continue;
                }
                if let Some(state) = &direct {
                    state.backoff.lock().unwrap().retry_now();
                }
                backoff = SshBackoff::default();
                wake = Tick::now();
                since = recovery_hint::generation();
                if direct.is_some() || ssh_forward(&address).is_some() {
                    publisher.publish(vec![HostRead::AwaitingFirstList(false), HostRead::Status(HostStatus::Loading, None)]);
                } else if publisher.snapshot.status == HostStatus::Offline(ProbeError::DevicePolicy) {
                    publisher.publish(vec![HostRead::Status(HostStatus::NotConnected, None)]);
                } else {
                    publisher.publish(vec![HostRead::AwaitingFirstList(false)]);
                    publisher.clear_scheduled_retry();
                }
                continue;
            }
            error = async {
                if let Some(state) = &direct {
                    let cooldown = state.backoff.lock().unwrap().hints.until();
                    subscription.permit = AMBIENT
                        .wait_for_retry(
                            state.wait_until_due(), hints.as_mut().map(PathHints::signal), since, cooldown, &HANDSHAKES,
                        )
                        .await;
                    subscription.hinted = subscription.permit.is_some();
                    if subscription.hinted {
                        state.backoff.lock().unwrap().hints.started(Tick::now());
                    } else {
                        publisher.clear_scheduled_retry();
                    }
                    if let Some(hints) = &mut hints {
                        hints.arm();
                    }
                    return observe_target(&address, &address, pending(), &mut subscription, &mut publisher)
                        .await
                        .map_err(Into::into);
                }
                let changes = ssh_changes.as_mut().expect("SSH watcher");
                // The workspace already used this socket. Don't miss its wake
                // just because another connection briefly holds the SSH slot lock.
                let forward =
                    wait_for_ssh_attempt(changes, wake, last_forward.as_ref(), || sidebar_ssh::attached_forward(&address))
                        .await;
                publisher.clear_scheduled_retry();
                let forward = forward.ok_or(WatchError::NotConnected)?;
                if last_forward.as_ref() != Some(&forward) {
                    backoff = SshBackoff::default();
                }
                last_forward = Some(forward.clone());
                observe_ssh(&address, &forward, changes, &mut publisher).await
            }, if publisher.snapshot.status != HostStatus::Offline(ProbeError::DevicePolicy) => error,
        };
        let Err(error) = error else { break };
        if error == WatchError::Probe(ProbeError::DevicePolicy) {
            super::stop_for_policy(&canonical);
            publisher.publish(vec![
                HostRead::AwaitingFirstList(false),
                HostRead::Status(HostStatus::Offline(ProbeError::DevicePolicy), None),
            ]);
            continue;
        }
        let now = Tick::now();
        let (status, delay) = if let (Some(state), WatchError::Probe(error)) = (&direct, error) {
            let mut state = state.backoff.lock().unwrap();
            if let Some(connected) = subscription.connected_at {
                // Signals from a healthy observation belong to that epoch.
                since = recovery_hint::generation();
                state.left_working(connected, now.into_std());
            } else if let Some(attempted) = subscription.attempted_at {
                since = attempted;
            }
            if subscription.hinted && subscription.connected_at.is_none() {
                state.hint_failure(now.into_std(), error)
            } else {
                let (status, delay) = state.failure(now.into_std(), error);
                (status, Some(delay))
            }
        } else {
            if publisher.snapshot.status == HostStatus::Connected {
                backoff = SshBackoff::default();
            }
            let (delay, status) = backoff.failure(error);
            wake = now + delay;
            (status, Some(RetryDelay::from_base(delay)))
        };
        publisher.publish(vec![HostRead::AwaitingFirstList(false), HostRead::Status(status, delay)]);
    }
}

async fn wait_for_ssh_attempt<T>(
    changes: &mut watch::Receiver<T>,
    wake: Tick,
    last: Option<&Forward>,
    lookup: impl Fn() -> Option<Forward>,
) -> Option<Forward> {
    loop {
        // A new workspace handshake bypasses even long backoff. Looking up
        // before sleeping also catches a notification seen by the old attempt.
        let forward = lookup();
        if forward.is_some() && forward.as_ref() != last {
            return forward;
        }
        tokio::select! {
            _ = time::sleep_until(wake) => return lookup(),
            changed = changes.changed() => {
                if changed.is_err() {
                    time::sleep_until(wake).await;
                    return lookup();
                }
            }
        }
    }
}

async fn wait_for_ssh_revocation<T>(address: &str, forward: &Forward, changes: &mut watch::Receiver<T>) {
    // A new handshake on the same forward can wake a retry, but isn't a
    // reason to close a healthy observer connection.
    while sidebar_ssh::attached_forward(address).is_some_and(|current| current.same_endpoint(forward)) {
        if changes.changed().await.is_err() {
            pending::<()>().await;
        }
    }
}

async fn observe_ssh<T>(
    address: &str,
    forward: &Forward,
    changes: &mut watch::Receiver<T>,
    publisher: &mut Publisher,
) -> Result<(), WatchError> {
    let target = forward_target(&forward.socket)?;
    observe_target(
        &target,
        address,
        wait_for_ssh_revocation(address, forward, changes),
        &mut InitialSubscription::default(),
        publisher,
    )
    .await
    .map_err(|error| if ssh_forward(address).is_some() { WatchError::Probe(error) } else { WatchError::NotConnected })
}

#[derive(Default)]
struct Refresh {
    min_seq: u64,
    inventory: bool,
    all: bool,
    views: HashSet<String>,
    terminals: HashMap<TerminalKey, TerminalFields>,
    activity: HashMap<TerminalKey, TerminalEvents>,
}

impl Refresh {
    fn full() -> Self {
        Self { inventory: true, all: true, ..Self::default() }
    }

    fn is_empty(&self) -> bool {
        !self.inventory && !self.all && self.views.is_empty() && self.terminals.is_empty() && self.activity.is_empty()
    }

    /// Drops queued reads. A full read replaces them, but it doesn't carry the
    /// event payloads, so `activity` stays.
    fn clear_reads(&mut self) {
        self.inventory = false;
        self.all = false;
        self.views.clear();
        self.terminals.clear();
    }

    fn note(&mut self, seq: u64, event: &Value) {
        let payload = &event["payload"];
        match event["type"].as_str() {
            Some("session_created" | "session_destroyed" | "session_moved") => self.inventory = true,
            Some("event_dropped") => {
                use control::dropped::{DroppedState, TerminalState};
                match DroppedState::from_event(event) {
                    Some(DroppedState::Sessions | DroppedState::SessionLabel(_)) => self.inventory = true,
                    Some(DroppedState::View(session)) => {
                        self.views.insert(session.to_owned());
                    }
                    Some(DroppedState::Terminal { session, block, field }) => {
                        let fields = self.terminals.entry((session.to_owned(), block.to_owned())).or_default();
                        match field {
                            TerminalState::Status => fields.records = true,
                            TerminalState::Process => fields.process = true,
                            TerminalState::Title => fields.title = true,
                        }
                    }
                    _ => return,
                }
                self.min_seq = self.min_seq.max(seq);
            }
            Some("session_event") => {
                let Some(session) = payload["session_id"].as_str() else { return };
                let inner = &payload["event"];
                let fields = &inner["payload"];
                match inner["type"].as_str() {
                    Some("session_label_changed") => self.inventory = true,
                    Some("session_view_changed" | "block_closed") => {
                        self.views.insert(session.to_owned());
                    }
                    Some("block_event") => {
                        let Some(block) = fields["block_id"].as_str() else { return };
                        let Some(
                            name @ ("program_status_changed"
                            | "program_status_removed"
                            | "process_changed"
                            | "title_changed"),
                        ) = fields["name"].as_str()
                        else {
                            return;
                        };
                        let key = (session.to_owned(), block.to_owned());
                        if let Some(field) =
                            self.activity.entry(key.clone()).or_default().note(seq, name, &fields["payload"])
                        {
                            *field(self.terminals.entry(key).or_default()) = true;
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
}

// Keep at most three deltas per status ID, including the boundary of the
// latest episode so a return to the same state is not mistaken for progress.
#[derive(Default)]
struct TerminalEvents {
    records: HashMap<String, RecordEvents>,
    process: Option<(u64, Value)>,
    cwd: Option<(u64, String)>,
    title: Option<(u64, Value)>,
}

enum RecordEvent {
    Report(Value),
    Removed(String),
}

type RecordDelta = (u64, RecordEvent);

struct RecordEvents {
    before: Option<RecordDelta>,
    entry: RecordDelta,
    progress: Option<RecordDelta>,
}

impl RecordEvents {
    fn push(&mut self, next: RecordDelta) {
        match (&self.entry.1, &next.1) {
            (RecordEvent::Report(a), RecordEvent::Report(b))
                if a["state"] == b["state"]
                    && (a["owner"].is_null() || b["owner"].is_null() || a["owner"] == b["owner"]) =>
            {
                self.progress = Some(next);
            }
            (RecordEvent::Removed(a), RecordEvent::Removed(b)) if a == b => self.entry = next,
            _ => {
                let old = std::mem::replace(&mut self.entry, next);
                self.before = self.progress.take().or(Some(old));
            }
        }
    }
}

type DirtyField = fn(&mut TerminalFields) -> &mut bool;

impl TerminalEvents {
    fn record(&mut self, id: &str, delta: RecordDelta) {
        match self.records.entry(id.to_owned()) {
            std::collections::hash_map::Entry::Occupied(mut occupied) => occupied.get_mut().push(delta),
            std::collections::hash_map::Entry::Vacant(vacant) => {
                vacant.insert(RecordEvents { before: None, entry: delta, progress: None });
            }
        }
    }

    fn note(&mut self, seq: u64, name: &str, fields: &Value) -> Option<DirtyField> {
        match name {
            "program_status_changed" => {
                let id = match fields.get("id") {
                    None | Some(Value::Null) => "",
                    Some(Value::String(id)) => id,
                    _ => return Some(|f| &mut f.records),
                };
                if !fields["record"]["state"].is_string() {
                    return Some(|f| &mut f.records);
                }
                self.record(id, (seq, RecordEvent::Report(fields["record"].clone())));
            }
            "program_status_removed" => {
                let Some(ids) = fields["ids"].as_array().filter(|ids| ids.iter().all(Value::is_string)) else {
                    return Some(|f| &mut f.records);
                };
                let reason = fields["reason"].as_str().unwrap_or_default().to_owned();
                for id in ids.iter().filter_map(Value::as_str) {
                    self.record(id, (seq, RecordEvent::Removed(reason.clone())));
                }
            }
            "process_changed" => {
                if !complete_process(fields) {
                    return Some(|f| &mut f.process);
                }
                if let Some(cwd) = session::shell_cwd(fields) {
                    self.cwd = Some((seq, cwd));
                }
                self.process = Some((seq, fields.clone()));
            }
            "title_changed" if fields["title"].is_string() => self.title = Some((seq, fields.clone())),
            "title_changed" => return Some(|f| &mut f.title),
            _ => unreachable!(),
        }
        None
    }

    fn watermark(&self) -> Sampled {
        Sampled {
            records: self.records.values().map(|e| e.progress.as_ref().unwrap_or(&e.entry).0).max().unwrap_or_default(),
            process: self.process.as_ref().map_or(0, |(seq, _)| *seq),
            title: self.title.as_ref().map_or(0, |(seq, _)| *seq),
        }
    }

    fn apply(self, state: &mut HostSnapshot, session: &str, block: &str, sampled: Option<&Sampled>) {
        // The server's sample already includes events through its reply seq.
        // A later delta must be overlaid, preserving unsignalled status IDs.
        let newer = |event, sample| event == 0 || event > sample;
        let activity = &mut state.activity;
        let sampled_records = sampled.map_or(0, |s| s.records);
        for (id, RecordEvents { before, entry, progress }) in self.records {
            let covered_boundary = before.as_ref().is_some_and(|(seq, _)| !newer(*seq, sampled_records));
            for (seq, event) in before.iter().chain([&entry]).chain(progress.iter()) {
                if !newer(*seq, sampled_records) {
                    continue;
                }
                match event {
                    RecordEvent::Report(record) => {
                        activity.apply(session, block, "program_status_changed", &json!({"id": id, "record": record}));
                    }
                    RecordEvent::Removed(reason) => {
                        activity.apply(
                            session,
                            block,
                            "program_status_removed",
                            &json!({"ids": [id], "reason": reason}),
                        );
                    }
                }
                // Unlike the workspace, this observer keeps taking repair samples.
                if let Some(t) = activity.terminals.get_mut(block) {
                    t.live = false;
                }
            }
            if covered_boundary && let RecordEvent::Report(record) = &entry.1 {
                activity.note_status_entry(block, &id, record);
            }
        }
        if let Some((seq, fields)) = self.process
            && newer(seq, sampled.map_or(0, |s| s.process))
        {
            activity.apply_front(session, block, &fields, seq);
            if let Some(t) = activity.terminals.get_mut(block)
                && let Some((seq, cwd)) = self.cwd
                && newer(seq, sampled.map_or(0, |s| s.process))
            {
                t.cwd = Some(cwd);
            }
        }
        if let Some((seq, fields)) = self.title
            && newer(seq, sampled.map_or(0, |s| s.title))
        {
            activity.sample_title(session, block, &fields, seq, true);
        }
    }
}

fn complete_process(fields: &Value) -> bool {
    let front = match fields.get("foreground") {
        Some(Value::Null) => true,
        Some(front) => Process::parse(front).is_some(),
        // The protocol can omit foreground when no process could be read.
        None => fields.get("child").is_some_and(|p| p.is_object() || p.is_null()) || fields.get("last_exit").is_some(),
    };
    front
        && match fields.get("ancestors") {
            None | Some(Value::Null) => true,
            Some(Value::Array(ancestors)) => ancestors.iter().all(|p| Process::parse(p).is_some()),
            _ => false,
        }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct TerminalFields {
    records: bool,
    process: bool,
    title: bool,
}

impl TerminalFields {
    const ALL: Self = Self { records: true, process: true, title: true };

    fn is_empty(self) -> bool {
        !self.records && !self.process && !self.title
    }
}

fn decline_request(event: &Value) -> Option<Value> {
    // A request directed at this connection must not hold up its caller.
    prompt::decline_interactive_request(event, "The sidebar observer does not handle interactive requests")
}

fn handle_event(ctl: &Control, event: Option<Event>, pending: &mut Refresh) -> Result<(), ProbeError> {
    match event {
        Some(Event::Server { seq, event, .. }) if ctl.is_up() => {
            if let Some(reply) = decline_request(&event) {
                ctl.send("client.reply", reply);
            } else {
                pending.note(seq, &event);
            }
            Ok(())
        }
        Some(Event::Server { .. }) => Ok(()),
        Some(Event::Gone(control::Disconnect::DevicePolicy)) => Err(ProbeError::DevicePolicy),
        _ => Err(ProbeError::Unavailable),
    }
}

async fn stopped_error(
    ctl: &Control,
    events: &mut tokio::sync::mpsc::UnboundedReceiver<Event>,
    error: ProbeError,
) -> ProbeError {
    if error != ProbeError::DevicePolicy && !ctl.is_up() {
        // A failed RPC can wake before the supervisor publishes the observer's final event.
        while let Some(event) = events.recv().await {
            if matches!(event, Event::Gone(control::Disconnect::DevicePolicy)) {
                return ProbeError::DevicePolicy;
            }
        }
    }
    error
}

#[derive(Default)]
struct InitialSubscription<'a> {
    recovery: Option<&'a Mutex<super::retry::Backoff>>,
    permit: Option<SemaphorePermit<'a>>,
    connected_at: Option<Instant>,
    attempted_at: Option<u64>,
    hinted: bool,
}

impl<'a> InitialSubscription<'a> {
    async fn reserve(&mut self, handshakes: &'a Semaphore) {
        if self.permit.is_none() {
            self.permit = Some(handshakes.acquire().await.expect("handshake queue stays open"));
        }
    }

    fn ready(&mut self) {
        let now = Tick::now().into_std();
        self.connected_at = Some(now);
        if let Some(state) = self.recovery {
            state.lock().unwrap().recovered(now);
        }
        // A slow initial view must not hold up subscriptions to other hosts.
        drop(self.permit.take());
    }
}

async fn observe_target(
    target: &str,
    address: &str,
    revoked: impl Future<Output = ()>,
    subscription: &mut InitialSubscription<'_>,
    publisher: &mut Publisher,
) -> Result<(), ProbeError> {
    tokio::pin!(revoked);
    tokio::select! {
        biased;
        () = &mut revoked => return Err(ProbeError::Unavailable),
        () = subscription.reserve(&HANDSHAKES) => {}
    }
    subscription.attempted_at = Some(recovery_hint::generation());
    let requested_at = Instant::now();
    if !publisher.snapshot.has_list {
        publisher.publish(vec![HostRead::AwaitingFirstList(true)]);
    }
    let (control, mut events, (list, seq), mut pending) = tokio::select! {
        biased;
        () = &mut revoked => return Err(ProbeError::Unavailable),
        result = subscribe(target) => result?,
    };
    let ctl = &control.0;
    let sessions = parse_sessions(&list)?;
    // Like the workspace's direct connection, the observer uses Control's
    // projection. Never seed it from another connection's sidebar baseline.
    let snapshot = Arc::make_mut(&mut publisher.snapshot);
    snapshot.program_resume = Some(ctl.program_resume().clone());
    snapshot.badge_connection = Some(Instant::now());
    snapshot.badge_list_at = None;
    snapshot.badge_views.clear();
    snapshot.activity.invalidate_badge_status();
    snapshot.activity.rebase_titles();
    publisher.sampled.clear();
    publisher.list_seq = seq;
    publisher.view_seq.clear();
    let epoch = ctl.connection();
    let connection = || (ctl.connection() == epoch).then(|| ctl.is_up()).ok_or(ProbeError::Unavailable);
    if let Err(error) = connection().and_then(require_live) {
        return Err(stopped_error(ctl, &mut events, error).await);
    }
    publish_subscription(address, subscription, publisher, sessions, requested_at);
    let mut refresh = Refresh { inventory: false, ..Refresh::full() };
    let interval = |period| {
        let mut ticks = time::interval_at(Tick::now() + period, period);
        ticks.set_missed_tick_behavior(MissedTickBehavior::Skip);
        ticks
    };
    let mut safety = interval(SAFETY_REFRESH);
    let mut attention = interval(ATTENTION_REFRESH);
    loop {
        let result = {
            let read =
                read_host(|method, payload| call(ctl, epoch, method, payload), connection, &mut refresh, publisher);
            tokio::pin!(read);
            loop {
                tokio::select! {
                    biased;
                    () = &mut revoked => break Err(ProbeError::Unavailable),
                    result = &mut read => break result,
                    event = events.recv() => {
                        if let Err(error) = handle_event(ctl, event, &mut pending) {
                            // The supervisor can deliver replies just before it reports the loss.
                            let _ = futures::poll!(&mut read);
                            break Err(error);
                        }
                    }
                }
            }
        };
        if let Err(error) = result.and_then(|()| require_live(connection()?)) {
            if ctl.connection() == epoch {
                // The read can be cancelled while the current batch still owns
                // payloads that arrived before the link went down.
                publisher.apply_events(refresh.activity);
                publisher.apply_events(pending.activity);
            }
            return Err(stopped_error(ctl, &mut events, error).await);
        }
        let mut coalesce = None;
        refresh = loop {
            if !pending.is_empty() && coalesce.is_none() {
                coalesce = Some(Tick::now() + COALESCE);
            }
            tokio::select! {
                // A revoked connection can't run the queued reads; publish the
                // event payloads it already received before returning.
                () = &mut revoked => {
                    if ctl.connection() == epoch {
                        publisher.apply_events(pending.activity);
                    }
                    return Err(ProbeError::Unavailable);
                }
                _ = safety.tick() => {
                    // The full read covers queued reads; keep the event payloads it can't carry.
                    pending.clear_reads();
                    break Refresh { min_seq: std::mem::take(&mut pending.min_seq), ..Refresh::full() };
                }
                _ = attention.tick() => publisher.publish(vec![HostRead::Attention(Arc::new(Store::for_sidebar(address)))]),
                event = events.recv() => {
                    if let Err(error) = handle_event(ctl, event, &mut pending) {
                        if ctl.connection() == epoch {
                            publisher.apply_events(std::mem::take(&mut pending.activity));
                        }
                        return Err(error);
                    }
                }
                _ = sleep_until_event(coalesce) => break std::mem::take(&mut pending),
            }
        };
    }
}

async fn sleep_until_event(at: Option<Tick>) {
    match at {
        Some(at) => time::sleep_until(at).await,
        None => pending().await,
    }
}

fn require_live(up: bool) -> Result<(), ProbeError> {
    up.then_some(()).ok_or(ProbeError::Unavailable)
}

/// Whether asking again could produce a different answer. Timeouts and dropped
/// links might; a malformed reply won't.
trait Retryable {
    fn retryable(&self) -> bool;
}

impl Retryable for ProbeError {
    fn retryable(&self) -> bool {
        matches!(self, Self::TimedOut | Self::Unavailable)
    }
}

/// A block read fails either on the link or because the reply isn't the shape
/// the caller asked for. Only the first can change by asking again.
enum BlockError {
    Probe(ProbeError),
    InvalidSample,
}

impl Retryable for BlockError {
    fn retryable(&self) -> bool {
        match self {
            Self::Probe(error) => error.retryable(),
            Self::InvalidSample => false,
        }
    }
}

impl From<ProbeError> for BlockError {
    fn from(error: ProbeError) -> Self {
        Self::Probe(error)
    }
}

async fn read_with_retry<T, E, F>(
    connection: &impl Fn() -> Result<bool, ProbeError>,
    retry: bool,
    mut read: impl FnMut() -> F,
) -> Result<T, E>
where
    E: Retryable + From<ProbeError>,
    F: Future<Output = Result<T, E>>,
{
    require_live(connection()?).map_err(E::from)?;
    let result = read().await;
    if retry && matches!(&result, Err(error) if error.retryable()) && matches!(connection(), Ok(true)) {
        time::sleep(READ_RETRY).await;
        require_live(connection()?).map_err(E::from)?;
        return read().await;
    }
    result
}

async fn read_host<R, F>(
    rpc: R,
    connection: impl Fn() -> Result<bool, ProbeError>,
    refresh: &mut Refresh,
    publisher: &mut Publisher,
) -> Result<(), ProbeError>
where
    R: Copy + Fn(&'static str, Value) -> F,
    F: Future<Output = Result<Reply, ProbeError>>,
{
    require_live(connection()?)?;
    let min_seq = refresh.min_seq;
    let rpc = move |method, args| async move {
        let reply = rpc(method, args).await?;
        (reply.1 >= min_seq).then_some(reply).ok_or(ProbeError::Unavailable)
    };
    if refresh.inventory {
        let requested_at = Instant::now();
        let list = read_with_retry(&connection, true, || async {
            rpc("session.list", json!({})).await.and_then(|(v, seq)| Ok((parse_sessions(&v)?, seq)))
        })
        .await;
        require_live(connection()?)?;
        // A missed sample doesn't invalidate the inventory while the connection is live.
        if let Ok((sessions, seq)) = list
            && seq >= publisher.list_seq
        {
            publisher.list_seq = seq;
            publisher.view_seq.retain(|id, _| sessions.iter().any(|entry| &entry.id == id));
            refresh
                .views
                .extend(sessions.iter().filter(|s| !publisher.snapshot.tabs.contains_key(&s.id)).map(|s| s.id.clone()));
            publisher.publish(vec![HostRead::Sessions(sessions), HostRead::ListSampleAt(requested_at)]);
        }
    }
    let ids = publisher
        .snapshot
        .sessions
        .iter()
        .filter(|s| refresh.all || refresh.views.contains(&s.id))
        .map(|s| s.id.clone())
        .collect::<Vec<_>>();
    let result = if refresh.inventory || !ids.is_empty() || !refresh.terminals.is_empty() {
        read_details(ids, std::mem::take(&mut refresh.terminals), refresh.all, rpc, &connection, publisher).await
    } else {
        Ok(())
    };
    if connection().is_ok() {
        publisher.apply_events(std::mem::take(&mut refresh.activity));
    }
    result
}

async fn read_details<R, F>(
    ids: Vec<String>,
    mut terminals: HashMap<TerminalKey, TerminalFields>,
    full: bool,
    rpc: R,
    connection: &impl Fn() -> Result<bool, ProbeError>,
    publisher: &mut Publisher,
) -> Result<(), ProbeError>
where
    R: Copy + Fn(&'static str, Value) -> F,
    F: Future<Output = Result<Reply, ProbeError>>,
{
    // One snapshot clone per ready burst, not per row or after the entire tail.
    const READY_PER_UPDATE: usize = 32;
    let mut views = stream::iter(ids)
        .map(|id| async move {
            let result = read_with_retry(connection, !full, || async {
                rpc("session.view", json!({"session_id": id})).await.and_then(|(v, seq)| Ok((parse_view(&id, v)?, seq)))
            })
            .await;
            (id, result)
        })
        .buffer_unordered(READS_IN_FLIGHT)
        .ready_chunks(READY_PER_UPDATE);
    while let Some(batch) = views.next().await {
        let up = connection()?;
        let reads = batch
            .into_iter()
            .filter_map(|(id, result)| {
                if let Ok((view, seq)) = &result {
                    let previous = publisher.view_seq.entry(id.clone()).or_default();
                    if *seq < *previous {
                        return None;
                    }
                    *previous = *seq;
                    hydrate_view(&publisher.snapshot, &id, view, full, &mut terminals);
                } else if !up {
                    // Don't turn a lost response into a row error. Successful replies still
                    // belong to this epoch and can be shown as stale after the disconnect.
                    return None;
                }
                Some(HostRead::View(id, result.map(|(view, _)| view)))
            })
            .collect();
        publisher.publish(reads);
        require_live(up)?;
    }
    require_live(connection()?)?;
    publisher.sampled.retain(|(session, block), _| {
        publisher.snapshot.activity.terminals.get(block).is_some_and(|t| &t.session == session)
    });
    let targets = terminals
        .into_iter()
        .filter_map(|((id, block), mut fields)| {
            fields.title &= terminal_title(&publisher.snapshot, &id, &block)?;
            (!fields.is_empty()).then_some((id, block, fields))
        })
        .collect::<Vec<_>>();
    let mut activity = stream::iter(targets)
        .map(|(id, block, fields)| read_terminal(rpc, connection, !full, id, block, fields))
        .buffer_unordered(READS_IN_FLIGHT)
        .ready_chunks(READY_PER_UPDATE);
    while let Some(batch) = activity.next().await {
        let up = connection()?;
        let reads = batch
            .into_iter()
            .filter_map(|mut t| {
                let sampled = publisher.sampled.entry((t.session.clone(), t.block.clone())).or_default();
                for (field, seq) in [
                    (&mut t.records, &mut sampled.records),
                    (&mut t.process, &mut sampled.process),
                    (&mut t.title, &mut sampled.title),
                ] {
                    if let Some((_, at)) = field {
                        if *at < *seq {
                            *field = None;
                        } else {
                            *seq = *at;
                        }
                    }
                }
                (t.records.is_some() || t.process.is_some() || t.title.is_some()).then_some(HostRead::Terminal(t))
            })
            .collect();
        publisher.publish(reads);
        require_live(up)?;
    }
    Ok(())
}

fn hydrate_view(
    snapshot: &HostSnapshot,
    session: &str,
    view: &ViewRead,
    full: bool,
    pending: &mut HashMap<TerminalKey, TerminalFields>,
) {
    let SessionTabsState::Loaded { revision, tabs, .. } = &view.tabs else { return };
    let previously_known = match snapshot.tabs.get(session) {
        Some(SessionTabsState::Loaded { revision: old, tabs, .. }) => {
            if revision < old {
                return;
            }
            (!full).then_some(tabs)
        }
        _ => None,
    };
    let known: HashMap<_, _> = previously_known
        .into_iter()
        .flatten()
        .flat_map(|tab| {
            tab.blocks
                .iter()
                .filter(move |block| is_terminal(tab, block))
                .map(move |block| (block.as_str(), wants_title(tab, block)))
        })
        .collect();
    for tab in tabs {
        for block in tab.blocks.iter().filter(|block| view.terminals.contains(*block)) {
            match known.get(block.as_str()).copied() {
                None => {
                    pending.insert((session.to_owned(), block.clone()), TerminalFields::ALL);
                }
                Some(false) if wants_title(tab, block) => {
                    // A simultaneous block event may already need other fields.
                    pending.entry((session.to_owned(), block.clone())).or_default().title = true;
                }
                _ => {}
            }
        }
    }
}

fn is_terminal(tab: &CachedTab, block: &str) -> bool {
    tab.is_terminal(block)
}

fn wants_title(tab: &CachedTab, block: &str) -> bool {
    tab.label.as_deref().is_none_or(|label| label.trim().is_empty()) && tab.focused_block_id.as_deref() == Some(block)
}

fn terminal_title(snapshot: &HostSnapshot, session: &str, block: &str) -> Option<bool> {
    let SessionTabsState::Loaded { tabs, .. } = snapshot.tabs.get(session)? else { return None };
    let tab = tabs.iter().find(|tab| tab.blocks.iter().any(|b| b == block))?;
    is_terminal(tab, block).then(|| wants_title(tab, block))
}

async fn call(ctl: &Control, epoch: u64, method: &'static str, payload: Value) -> Result<Reply, ProbeError> {
    ctl.call_seq_on_connection_within(epoch, method, payload, ANSWER_WITHIN).await.map_err(|e| classify_probe_error(&e))
}

fn publish_subscription(
    address: &str,
    subscription: &mut InitialSubscription<'_>,
    publisher: &mut Publisher,
    sessions: Vec<SessionEntry>,
    requested_at: Instant,
) {
    subscription.ready();
    publisher.publish(vec![
        HostRead::Sessions(sessions),
        HostRead::ListSampleAt(requested_at),
        HostRead::Attention(Arc::new(Store::for_sidebar(address))),
        HostRead::Status(HostStatus::Connected, None),
    ]);
}

async fn subscribe(target: &str) -> Result<(ReadControl, mpsc::UnboundedReceiver<Event>, Reply, Refresh), ProbeError> {
    let budget = rex_core::server::with_bare_host_probe_time(target, CONNECT_WITHIN);
    for bootstrap in [false, true] {
        let (ctl, mut events) = time::timeout(budget, Control::connect_observer(target, "rex-gui-sidebar"))
            .await
            .map_err(|_| ProbeError::TimedOut)?
            .map_err(|e| classify_probe_error(&e))?;
        let control = ReadControl(ctl);
        // Both methods subscribe without joining any session or owning a pane.
        let (method, payload) = if bootstrap {
            ("session.bootstrap", json!({"event_scope": "all", "attach_session_ids": []}))
        } else {
            ("session.attach_all", json!({"event_scope": "all"}))
        };
        let mut pending = Refresh::default();
        let ctl = &control.0;
        let reply = {
            let reply = ctl.call_seq_on_connection_within(ctl.connection(), method, payload, ANSWER_WITHIN);
            tokio::pin!(reply);
            loop {
                // The bootstrap must go out even before a refusal of a directed request.
                tokio::select! {
                    biased;
                    result = &mut reply => break result,
                    event = events.recv() => handle_event(ctl, event, &mut pending)?,
                }
            }
        };
        match reply {
            Ok((mut payload, seq)) => {
                if bootstrap {
                    payload = payload.get_mut("attach_all").ok_or(ProbeError::Unavailable)?.take();
                }
                return Ok((control, events, (payload, seq), pending));
            }
            Err(error) if !bootstrap && control::is_method_unavailable(&error) => {
                // Only an explicit refusal allows a fallback, and bootstrap must be first.
                ctl.close();
                let _ = time::timeout(Duration::from_millis(200), ctl.wait_closed()).await;
                if stopped_error(ctl, &mut events, ProbeError::Unavailable).await == ProbeError::DevicePolicy {
                    return Err(ProbeError::DevicePolicy);
                }
            }
            Err(error) => return Err(stopped_error(ctl, &mut events, classify_probe_error(&error)).await),
        }
    }
    unreachable!("the second subscription can't fall back")
}

fn parse_sessions(list: &Value) -> Result<Vec<SessionEntry>, ProbeError> {
    let rows = match list.get("sessions") {
        Some(Value::Array(rows)) => rows,
        Some(Value::Null) => return Ok(Vec::new()),
        _ => return Err(ProbeError::Unavailable),
    };
    let mut seen = HashSet::new();
    rows.iter()
        .map(|row| {
            let id = row["session_id"]
                .as_str()
                .filter(|id| !id.is_empty() && seen.insert(*id))
                .ok_or(ProbeError::Unavailable)?;
            Ok(SessionEntry { id: id.to_owned(), label: row["label"].as_str().unwrap_or_default().to_owned() })
        })
        .collect()
}

fn parse_view(session_id: &str, view: Value) -> Result<ViewRead, ProbeError> {
    let view = session::unwrap_view(view);
    if view["session_id"].as_str() != Some(session_id)
        || !view["revision"].is_u64()
        || !matches!(view.get("windows"), Some(Value::Array(_) | Value::Null))
        || !session::windows(&view).all(|w| {
            w["window_id"].as_str().is_some_and(|id| !id.is_empty() && id.is_ascii())
                && w["focused_block_id"].as_str().is_none_or(str::is_ascii)
        })
    {
        return Err(ProbeError::Unavailable);
    }
    let (revision, active_window_id, tabs) = parse_view_tabs(&view);
    let terminals: HashSet<_> = session::blocks(&view)
        .filter(|b| session::is_terminal(b))
        .filter_map(|b| b["block_id"].as_str().map(str::to_owned))
        .collect();
    Ok(ViewRead { tabs: SessionTabsState::Loaded { revision, active_window_id, tabs }, terminals })
}

async fn read_terminal<R, F>(
    rpc: R,
    connection: &impl Fn() -> Result<bool, ProbeError>,
    retry: bool,
    session: String,
    block: String,
    fields: TerminalFields,
) -> TerminalRead
where
    R: Fn(&'static str, Value) -> F,
    F: Future<Output = Result<Reply, ProbeError>>,
{
    let read = |method, enabled: bool, valid: fn(&Value) -> bool| {
        let args = enabled.then(|| json!({"session_id": session, "block_id": block, "method": method, "args": {}}));
        let rpc = &rpc;
        async move {
            let args = args?;
            read_with_retry(connection, retry, || async {
                let (v, seq) = rpc("block.method", args.clone()).await?;
                valid(&v).then_some((v, seq)).ok_or(BlockError::InvalidSample)
            })
            .await
            .ok()
        }
    };
    let records_requested_at = Instant::now();
    let (records, process, title) = tokio::join!(
        read("program_status", fields.records, |v| matches!(v.get("records"), Some(Value::Array(_) | Value::Null))),
        read("process", fields.process, Value::is_object),
        read("title", fields.title, |v| v["title"].is_string()),
    );
    TerminalRead { session, block, records, records_requested_at, process, title }
}

#[cfg(test)]
mod tests;
