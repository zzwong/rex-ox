//! Reads non-current hosts over one passive, deadline-bound control connection.

use std::{
    collections::{HashMap, HashSet},
    future::{Future, pending},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use futures::{StreamExt, stream};
use rex_core::{
    block_view::View,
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
                if let Some(state) = &direct {
                    state.backoff.lock().unwrap().retry_now();
                }
                backoff = SshBackoff::default();
                wake = Tick::now();
                since = recovery_hint::generation();
                if direct.is_some() || ssh_forward(&address).is_some() {
                    publisher.publish(vec![HostRead::AwaitingFirstList(false), HostRead::Status(HostStatus::Loading, None)]);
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
            } => error,
        };
        let Err(error) = error else { break };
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
            if let Some(t) = activity.terminals.get_mut(block) {
                t.front_live = false;
                if let Some((seq, cwd)) = self.cwd
                    && newer(seq, sampled.map_or(0, |s| s.process))
                {
                    t.cwd = Some(cwd);
                }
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
        _ => Err(ProbeError::Unavailable),
    }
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
    require_live(connection()?)?;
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
            return Err(error);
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
    View::for_kind(tab.flavors.get(block).map(String::as_str)) == View::Terminal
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
            }
            Err(error) => return Err(classify_probe_error(&error)),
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
mod tests {
    use super::*;
    use crate::activity::State;

    #[test]
    fn coalescing_preserves_a_blocked_reentry_even_with_a_covering_sample() {
        let report = |state, sec| json!({"state": state, "updated_at": format!("2026-01-01T00:00:{sec:02}Z")});
        for sampled_through in [0, 2, 4] {
            let mut host = HostSnapshot::default();
            host.activity.load("s", "b", &json!({"records": [report("blocked", 1)]}));
            let mut burst = TerminalEvents::default();
            for (seq, state) in [(2, "working"), (3, "blocked"), (4, "blocked")] {
                burst.note(seq, "program_status_changed", &json!({"record": report(state, seq)}));
            }
            if sampled_through != 0 {
                let state = if sampled_through == 2 { "working" } else { "blocked" };
                host.activity.load("s", "b", &json!({"records": [report(state, sampled_through)]}));
            }
            burst.apply(&mut host, "s", "b", Some(&Sampled { records: sampled_through, ..Sampled::default() }));
            let record = &host.activity.terminals["b"].records[""];
            let expected = crate::activity::parse_rfc3339("2026-01-01T00:00:03Z").unwrap();
            assert_eq!(record.state, State::Blocked);
            assert_eq!(record.transition, Some(expected), "sample through {sampled_through}");
            assert_eq!(record.since, Some(expected), "sample through {sampled_through}");
        }
    }

    fn block_event(name: &str, payload: Value) -> Value {
        json!({"type": "session_event", "payload": {"session_id": "s", "event": {
            "type": "block_event", "payload": {"block_id": "b", "name": name, "payload": payload}
        }}})
    }

    fn fixture_publisher() -> Publisher {
        let (tx, _) = watch::channel(None);
        let mut publisher = Publisher::new(Arc::default(), tx);
        publisher.publish(vec![
            HostRead::Sessions(vec![SessionEntry { id: "s".into(), label: "Work".into() }]),
            HostRead::View("s".into(), parse_view("s", fixture_view())),
        ]);
        publisher
    }

    fn fixture_view() -> Value {
        json!({"view": {
            "session_id": "s", "revision": 4, "active_window_id": "w",
            "windows": [{"window_id": "w", "focused_block_id": "b", "layers": [{"blocks": [{
                "block_id": "b", "label": "Build logs", "flavor": "com.superlogical.terminal.shell"
            }]}]}]
        }})
    }

    #[test]
    fn good_rows_and_activity_survive_failures_but_authoritative_removal_clears_them() {
        let mut host = HostSnapshot::default();
        let list = parse_sessions(&json!({"sessions": [{"session_id": "s", "label": "Work"}]})).unwrap();
        let listed = HostRead::Sessions(list);
        assert!(host.apply(&listed));
        assert!(!host.apply(&listed));
        assert_eq!(host.tabs.get("s"), Some(&SessionTabsState::Loading));

        let wrong_view = parse_view("not-s", fixture_view());
        assert!(wrong_view.is_err());
        assert!(host.apply(&HostRead::View("s".into(), wrong_view)));
        assert!(matches!(host.tabs["s"], SessionTabsState::Unavailable(_)));
        let parsed = parse_view("s", fixture_view()).unwrap();
        assert_eq!(parsed.terminals, HashSet::from(["b".into()]));
        assert!(host.apply(&HostRead::View("s".into(), Ok(parsed))));
        assert_eq!(terminal_title(&host, "s", "b"), Some(true));
        let SessionTabsState::Loaded { revision, active_window_id, tabs } = &host.tabs["s"] else { panic!() };
        assert_eq!(*revision, 4);
        assert_eq!(active_window_id.as_deref(), Some("w"));
        assert_eq!(tabs[0].label, None);
        assert_eq!(tabs[0].labels["b"], "Build logs");
        let block = HostRead::Terminal(TerminalRead {
            session: "s".into(),
            block: "b".into(),
            records: Some((json!({"records": [{"id": "build", "state": "working", "progress": 17}]}), 1)),
            records_requested_at: Instant::now(),
            process: None,
            title: None,
        });
        assert!(host.apply(&block));
        assert!(!host.apply(&block));
        assert_eq!(host.activity.state("b"), Some(State::Working));
        assert!(!host.apply(&HostRead::View("s".into(), Err(ProbeError::TimedOut))));
        let stale = json!({"session_id": "s", "revision": 3, "windows": null});
        assert!(!host.apply(&HostRead::View("s".into(), parse_view("s", stale))));
        host.apply(&HostRead::Status(HostStatus::Offline(ProbeError::TimedOut), None));
        assert_eq!(host.status, HostStatus::Offline(ProbeError::TimedOut));
        assert!(matches!(host.tabs["s"], SessionTabsState::Loaded { .. }));
        assert_eq!(host.sessions[0].label, "Work");
        assert_eq!(host.activity.state("b"), Some(State::Working));

        assert!(parse_sessions(&json!({})).is_err());
        assert!(parse_sessions(&json!({"sessions": [{"session_id": "s"}, {}]})).is_err());
        assert!(host.apply(&HostRead::Sessions(parse_sessions(&json!({"sessions": null})).unwrap())));
        assert!(host.apply(&HostRead::Status(HostStatus::Connected, None)));
        assert!(host.sessions.is_empty() && host.tabs.is_empty() && host.activity.terminals.is_empty());
    }

    #[test]
    fn focused_terminal_title_survives_failure_and_clears_on_empty_or_removal() {
        let mut host = HostSnapshot::default();
        host.apply(&HostRead::Sessions(vec![SessionEntry { id: "s".into(), label: "Work".into() }]));
        host.apply(&HostRead::View("s".into(), parse_view("s", fixture_view())));
        let update = |title: Option<&str>| {
            HostRead::Terminal(TerminalRead {
                session: "s".into(),
                block: "b".into(),
                records: None,
                records_requested_at: Instant::now(),
                process: None,
                title: title.map(|s| (json!({"title": s}), 1)),
            })
        };
        assert!(host.apply(&update(Some("Tests"))));
        assert!(!host.apply(&update(None)));
        assert_eq!(host.activity.title("b"), Some("Tests"));
        assert!(host.apply(&update(Some(""))));
        assert_eq!(host.activity.title("b"), None);
        host.apply(&update(Some("Build")));
        let mut named = fixture_view();
        named["view"]["windows"][0]["label"] = json!("Tools");
        assert!(host.apply(&HostRead::View("s".into(), parse_view("s", named))));
        assert_eq!(terminal_title(&host, "s", "b"), Some(false));
        assert_eq!(terminal_title(&host, "s", "gone"), None);
        let no_windows = json!({"session_id": "s", "revision": 5, "windows": null});
        assert!(host.apply(&HostRead::View("s".into(), parse_view("s", no_windows))));
        assert_eq!(host.activity.title("b"), None);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn second_windows_offline_handoff_cannot_replace_pending_or_applied_inventory() {
        use super::super::{SidebarHost, SidebarHostCache};
        use crate::icons::IconName;

        for removal_is_pending in [true, false] {
            let canonical = format!("/unused-local/sidebar-inventory-{removal_is_pending}.sock");
            let host = SidebarHost {
                address: canonical.clone(),
                canonical: canonical.clone(),
                name: "Build".into(),
                icon: IconName::Server,
                is_local: false,
                is_current: false,
            };
            let entry = |id: &str| SessionEntry { id: id.into(), label: id.into() };
            let mut stale = HostSnapshot {
                // Workspace seeds an outgoing disconnected host as Idle.
                status: HostStatus::Idle,
                sessions: vec![entry("kept"), entry("gone")],
                ..Default::default()
            };
            let mut raw = fixture_view();
            raw["view"]["session_id"] = json!("kept");
            stale.tabs.insert("kept".into(), parse_view("kept", raw).unwrap().tabs);
            stale.activity.sample_title("kept", "b", &json!({"title": "Live title"}), 1, false);

            // Exercise the real bounded channel without yielding to the transport task.
            let mut first = SidebarHostCache::default();
            let shown = HashSet::from([canonical.clone()]);
            first.reconcile(&[host], &[], true, &shown, &tokio::runtime::Handle::current(), |_| true);
            first.note_sessions(&canonical, &[entry("kept")]);
            let input = &first.watchers[&canonical].shared.baselines;
            let (tx, feed) = watch::channel(None);
            let mut publisher = Publisher::new(
                Arc::new(HostSnapshot {
                    status: HostStatus::Offline(ProbeError::TimedOut),
                    sessions: stale.sessions.clone(),
                    has_list: true,
                    ..Default::default()
                }),
                tx,
            );
            let mut expected = vec![entry("kept")];
            if !removal_is_pending {
                assert!(publisher.install(input.borrow().clone().unwrap()));
                expected.push(entry("new"));
                publisher.publish(vec![HostRead::Sessions(expected.clone())]);
            }

            let mut second = SidebarHostCache::default();
            second.seed(&canonical, stale);
            let queued = input.borrow().clone().unwrap();
            assert_eq!(queued.at, second.baselines[&canonical].at);
            assert!(publisher.install(queued));
            let latest = feed.borrow().clone().unwrap();
            assert_eq!(latest.snapshot.sessions, expected);
            assert_eq!(latest.snapshot.activity.title("b"), Some("Live title"));
        }
    }

    #[test]
    fn fresh_view_preserves_handoff_metadata_until_each_successful_terminal_read() {
        let list = || HostRead::Sessions(vec![SessionEntry { id: "s".into(), label: "Work".into() }]);
        let view = |revision| {
            let mut raw = fixture_view();
            raw["view"]["revision"] = json!(revision);
            HostRead::View("s".into(), parse_view("s", raw))
        };
        let terminal = |title: Option<Value>, process: Option<Value>| {
            HostRead::Terminal(TerminalRead {
                session: "s".into(),
                block: "b".into(),
                records: None,
                records_requested_at: Instant::now(),
                title: title.map(|v| (v, 1)),
                process: process.map(|v| (v, 1)),
            })
        };
        let mut seed = HostSnapshot::default();
        seed.apply(&list());
        seed.apply(&view(5));
        let foreground = json!({"foreground": {"pid": 20, "name": "node", "script": "/u/bin/pi"}});
        seed.apply(&terminal(Some(json!({"title": "Live title"})), Some(foreground)));
        assert!(seed.activity.program("b").is_some());
        let at = Instant::now();
        let seed = Arc::new(seed);
        let baseline = Baseline { at, snapshot: seed.clone(), inventory_at: Some(at), live: Some((at, seed)) };

        for old_title in [None, Some(json!({"title": "Stale title"}))] {
            let (tx, feed) = watch::channel(None);
            let mut publisher = Publisher::new(Arc::default(), tx);
            publisher.publish(vec![list(), view(4), terminal(old_title, None)]);
            assert!(publisher.install(baseline.clone()));
            assert!(!publisher.install(baseline.clone()));
            publisher.publish(vec![list(), view(6)]);
            let partial = feed.borrow().clone().unwrap();
            assert_eq!(partial.baseline_at, Some(baseline.at));
            assert_eq!(loaded_revision(&partial.snapshot.tabs["s"]), Some(6));
            assert_eq!(partial.snapshot.activity.title("b"), Some("Live title"));
            assert!(partial.snapshot.activity.program("b").is_some());

            let shell = json!({"foreground": {"pid": 10, "name": "zsh"}});
            publisher.publish(vec![terminal(None, Some(shell))]);
            let after_process = feed.borrow().clone().unwrap();
            assert_eq!(after_process.snapshot.activity.title("b"), Some("Live title"));
            assert_eq!(after_process.snapshot.activity.program("b"), None);
            publisher.publish(vec![terminal(Some(json!({"title": ""})), None)]);
            // The bounded channel may carry an already applied live seed with
            // a later list update. It must not restore the cleared metadata.
            let at = baseline.at + Duration::from_secs(1);
            let list_update = Baseline {
                at,
                snapshot: baseline.snapshot.clone(),
                inventory_at: Some(at),
                live: baseline.live.clone(),
            };
            assert!(publisher.install(list_update));
            let cleared = feed.borrow().clone().unwrap();
            assert_eq!(cleared.snapshot.activity.title("b"), None);
            assert_eq!(cleared.snapshot.activity.program("b"), None);
        }
    }

    #[tokio::test]
    async fn ready_details_publish_before_a_delayed_tail_and_survive_transport_loss() {
        for terminals_only in [false, true] {
            for same_epoch in [false, true] {
                let (tx, feed) = watch::channel(None);
                let mut publisher = Publisher::new(Arc::default(), tx);
                let ids = ["fast".to_owned(), "slow".to_owned()];
                let view_for = |id: &str| {
                    let mut view = fixture_view();
                    view["view"]["session_id"] = json!(id);
                    view["view"]["windows"][0]["focused_block_id"] = json!(id);
                    view["view"]["windows"][0]["layers"][0]["blocks"][0]["block_id"] = json!(id);
                    view
                };
                publisher.publish(vec![HostRead::Sessions(
                    ids.iter().map(|id| SessionEntry { id: id.clone(), label: id.clone() }).collect(),
                )]);
                let (views, terminals) = if terminals_only {
                    publisher.publish(
                        ids.iter().map(|id| HostRead::View(id.clone(), parse_view(id, view_for(id)))).collect(),
                    );
                    let fields = TerminalFields { title: true, ..Default::default() };
                    (Vec::new(), ids.iter().map(|id| ((id.clone(), id.clone()), fields)).collect())
                } else {
                    (ids.to_vec(), HashMap::new())
                };
                let tail = Notify::new();
                let rpc = |method, payload: Value| {
                    let tail = &tail;
                    async move {
                        let id = payload["session_id"].as_str().unwrap();
                        if id == "slow" {
                            tail.notified().await;
                        }
                        match method {
                            "session.view" => Ok((view_for(id), 0)),
                            "block.method" if payload["method"] == "title" => Ok((json!({"title": id}), 0)),
                            _ => panic!("unexpected {method} {payload}"),
                        }
                    }
                };
                let link = std::cell::Cell::new(Ok(true));
                let published = |id: &str| {
                    let latest = feed.borrow();
                    let snapshot = &latest.as_ref().unwrap().snapshot;
                    if terminals_only {
                        snapshot.activity.title(id) == Some(id)
                    } else {
                        loaded_revision(&snapshot.tabs[id]) == Some(4)
                    }
                };
                let connection = || link.get();
                let read = read_details(views, terminals, false, rpc, &connection, &mut publisher);
                tokio::pin!(read);
                assert!(futures::poll!(&mut read).is_pending());
                assert!(published("fast"));
                assert!(!published("slow"));

                link.set(if same_epoch { Ok(false) } else { Err(ProbeError::Unavailable) });
                tail.notify_one();
                assert_eq!(read.await, Err(ProbeError::Unavailable));
                assert!(published("fast"));
                assert_eq!(published("slow"), same_epoch);
            }
        }
    }

    #[tokio::test]
    async fn live_read_timeouts_keep_good_data_and_finish_unrelated_details() {
        for view_timeout in [true, false] {
            let (tx, feed) = watch::channel(None::<Observation>);
            let mut publisher = Publisher::new(Arc::default(), tx);
            let entries = ["s", "last"].map(|id| SessionEntry { id: id.into(), label: id.into() }).to_vec();
            publisher.publish(vec![
                HostRead::Sessions(entries.clone()),
                HostRead::View("s".into(), parse_view("s", fixture_view())),
                HostRead::Status(HostStatus::Connected, None),
            ]);
            Arc::make_mut(&mut publisher.snapshot).activity.sample_title(
                "s",
                "b",
                &json!({"title": "Cached title"}),
                1,
                false,
            );
            let rpc = move |method, payload: Value| async move {
                let sid = payload["session_id"].as_str();
                match method {
                    "session.list" => Err(ProbeError::TimedOut),
                    "session.view" if sid == Some("s") && view_timeout => Err(ProbeError::TimedOut),
                    "session.view" if sid == Some("s") => Ok((fixture_view(), 0)),
                    "session.view" => {
                        let mut raw = fixture_view();
                        raw["view"]["session_id"] = json!("last");
                        raw["view"]["windows"][0]["focused_block_id"] = json!("b-last");
                        raw["view"]["windows"][0]["layers"][0]["blocks"][0]["block_id"] = json!("b-last");
                        Ok((raw, 0))
                    }
                    "block.method" if sid == Some("s") => Err(ProbeError::TimedOut),
                    "block.method" => match payload["method"].as_str().unwrap() {
                        "program_status" => Ok((json!({"records": []}), 0)),
                        "process" => Ok((json!({}), 0)),
                        "title" => Ok((json!({"title": "Tail title"}), 0)),
                        other => panic!("unexpected block method {other}"),
                    },
                    other => panic!("unexpected RPC {other}"),
                }
            };
            read_host(rpc, || Ok(true), &mut Refresh::full(), &mut publisher).await.unwrap();
            let last = feed.borrow().clone().unwrap();
            assert_eq!(last.snapshot.status, HostStatus::Connected);
            assert_eq!(last.snapshot.cached_sessions(), Some(entries.as_slice()));
            assert_eq!(loaded_revision(&last.snapshot.tabs["s"]), Some(4));
            assert_eq!(last.snapshot.activity.title("b"), Some("Cached title"));
            assert_eq!(loaded_revision(&last.snapshot.tabs["last"]), Some(4));
            assert_eq!(last.snapshot.activity.title("b-last"), Some("Tail title"));
        }
    }

    #[tokio::test]
    async fn terminal_reads_retry_timeouts_but_not_invalid_samples() {
        use std::cell::Cell;

        let calls = Cell::new(0);
        let rpc = |_, _: Value| {
            calls.set(calls.get() + 1);
            let calls = &calls;
            async move { if calls.get() == 1 { Err(ProbeError::TimedOut) } else { Ok((json!({"title": "Build"}), 1)) } }
        };
        let link = || Ok(true);
        let fields = TerminalFields { title: true, ..Default::default() };
        let read = read_terminal(rpc, &link, true, "s".into(), "b".into(), fields).await;
        assert_eq!(read.title, Some((json!({"title": "Build"}), 1)));
        assert_eq!(calls.get(), 2);

        // A reply of the wrong shape won't change by asking again.
        let calls = Cell::new(0);
        let rpc = |_, _: Value| {
            calls.set(calls.get() + 1);
            async move { Ok((json!({"title": 42}), 1)) }
        };
        let fields = TerminalFields { title: true, ..Default::default() };
        let read = read_terminal(rpc, &link, true, "s".into(), "b".into(), fields).await;
        assert_eq!(read.title, None);
        assert_eq!(calls.get(), 1);
    }

    #[test]
    fn a_full_read_drops_queued_reads_but_keeps_events() {
        let mut pending = Refresh::default();
        pending.note(1, &block_event("title_changed", Value::Null));
        pending.note(2, &json!({"type": "session_created"}));
        pending.note(
            3,
            &json!({"type": "session_event", "payload": {"session_id": "s", "event": {"type": "block_closed"}}}),
        );
        assert!(!pending.terminals.is_empty() && pending.inventory && !pending.views.is_empty());
        pending.clear_reads();
        assert!(pending.terminals.is_empty() && !pending.inventory && !pending.all && pending.views.is_empty());
        assert!(pending.activity.contains_key(&("s".into(), "b".into())));
    }

    #[test]
    fn backoff_is_short_then_offline_and_resets_to_first_delay() {
        let mut backoff = SshBackoff::default();
        let err = ProbeError::ConnectionRefused;
        for (secs, status) in [
            (15, HostStatus::Reconnecting(err)),
            (30, HostStatus::Reconnecting(err)),
            (60, HostStatus::Offline(err)),
            (120, HostStatus::Offline(err)),
            (240, HostStatus::Offline(err)),
            (240, HostStatus::Offline(err)),
        ] {
            assert_eq!(backoff.failure(err.into()), (Duration::from_secs(secs), status));
        }
        assert_eq!(backoff.failure(WatchError::NotConnected).1, HostStatus::NotConnected);
        backoff = SshBackoff::default();
        assert_eq!(backoff.failure(err.into()), (FIRST_RETRY, HostStatus::Reconnecting(err)));
    }

    #[tokio::test]
    async fn one_hundred_failing_hosts_share_four_handshake_slots() {
        use std::cell::Cell;

        let queue = Semaphore::new(HANDSHAKES_IN_FLIGHT);
        let peak = Cell::new(0);
        let started = Instant::now();
        let mut hosts = (0..100)
            .map(|id| {
                let mut retry = super::super::retry::Backoff::new(Duration::ZERO);
                if id < 50 {
                    retry.left_working(started, started);
                }
                (retry, Vec::new())
            })
            .collect::<Vec<_>>();
        for seconds in 0..=780 {
            let now = started + Duration::from_secs(seconds);
            stream::iter(hosts.iter_mut().filter(|(retry, _)| retry.deadline().is_none_or(|at| at <= now)))
                .for_each_concurrent(None, |(retry, dials)| async {
                    let mut setup = InitialSubscription::default();
                    setup.reserve(&queue).await;
                    peak.set(peak.get().max(HANDSHAKES_IN_FLIGHT - queue.available_permits()));
                    dials.push(seconds);
                    tokio::task::yield_now().await;
                    retry.failure(now, ProbeError::ConnectionRefused);
                })
                .await;
            assert_eq!(queue.available_permits(), HANDSHAKES_IN_FLIGHT);
        }
        assert_eq!(peak.get(), HANDSHAKES_IN_FLIGHT);
        for (_, dials) in &hosts[..50] {
            assert_eq!(dials, &[0, 15, 30, 45, 60, 75, 90, 120, 180, 300, 540, 780]);
        }
        for (_, dials) in &hosts[50..] {
            assert_eq!(dials, &[0, 15, 45, 105, 225, 465, 705]);
        }
    }

    #[tokio::test]
    async fn successful_empty_subscription_clears_an_outage_and_releases_its_slot() {
        let queue = Semaphore::new(1);
        let backoff = Mutex::new(super::super::retry::Backoff::new(Duration::ZERO));
        let start = Tick::now().into_std() - Duration::from_secs(600);
        backoff.lock().unwrap().left_working(start, start);
        backoff.lock().unwrap().failure(Tick::now().into_std(), ProbeError::ConnectionRefused);
        let mut setup = InitialSubscription { recovery: Some(&backoff), ..Default::default() };
        setup.reserve(&queue).await;
        let (tx, rx) = watch::channel(None);
        let status = HostStatus::Offline(ProbeError::ConnectionRefused);
        let mut publisher = Publisher::new(Arc::new(HostSnapshot { status, ..Default::default() }), tx);
        publisher.publish(vec![HostRead::AwaitingFirstList(true)]);
        {
            let current = rx.borrow();
            let snapshot = &current.as_ref().unwrap().snapshot;
            assert_eq!(snapshot.status, status);
            assert!(snapshot.awaiting_first_list);
        }
        publish_subscription("example.test", &mut setup, &mut publisher, vec![], Instant::now());
        let current = rx.borrow();
        let snapshot = &current.as_ref().unwrap().snapshot;
        assert!(!snapshot.awaiting_first_list);
        assert_eq!(snapshot.cached_sessions(), Some(&[][..]));
        assert_eq!(snapshot.status, HostStatus::Connected);
        assert_eq!(queue.available_permits(), 1);
        let connected = setup.connected_at.unwrap();
        let lost = connected + Duration::from_secs(600);
        let mut backoff = backoff.lock().unwrap();
        assert_eq!(backoff.deadline(), None);
        backoff.left_working(connected, lost);
        assert!(matches!(backoff.failure(lost, ProbeError::Unavailable).0, HostStatus::Reconnecting(_)));
    }

    #[tokio::test]
    async fn slot_is_released_before_initial_views_finish() {
        let queue = Semaphore::new(1);
        let mut setup = InitialSubscription::default();
        setup.reserve(&queue).await;
        let (tx, _rx) = watch::channel(None);
        let mut publisher = Publisher::new(Arc::default(), tx);
        let sessions = vec![SessionEntry { id: "s".into(), label: "Work".into() }];
        publish_subscription("example.test", &mut setup, &mut publisher, sessions, Instant::now());
        let mut refresh = Refresh { inventory: false, ..Refresh::full() };
        let read = read_host(
            |method, _| async move {
                assert_eq!(method, "session.view");
                pending().await
            },
            || Ok(true),
            &mut refresh,
            &mut publisher,
        );
        tokio::pin!(read);
        assert!(futures::poll!(&mut read).is_pending());
        assert_eq!(queue.available_permits(), 1);
    }

    #[tokio::test]
    async fn unvisited_ssh_host_is_not_connected() {
        let (tx, mut updates) = watch::channel(None);
        let (_keep_open, baselines) = watch::channel(None);
        let watcher = tokio::spawn(watch_host(
            "ssh://never-visited-observer.example".into(),
            None,
            Arc::new(Notify::new()),
            Arc::default(),
            tx,
            baselines,
            (recovery_hint::generation(), None),
        ));
        let status = time::timeout(Duration::from_secs(1), updates.changed()).await.unwrap();
        assert!(status.is_ok());
        assert_eq!(updates.borrow().as_ref().unwrap().snapshot.status, HostStatus::NotConnected);
        watcher.abort();
    }

    #[tokio::test]
    async fn replacement_ssh_forward_wakes_any_backoff_but_unrelated_changes_do_not() {
        let old = Forward { address: "ssh://build".into(), socket: "old.sock".into(), generation: 1 };
        let new = Forward { socket: "replacement.sock".into(), generation: 2, ..old.clone() };
        let (tx, mut changes) = watch::channel(Some(old.clone()));
        let lookup = changes.clone();
        let attempt =
            wait_for_ssh_attempt(&mut changes, Tick::now() + MAX_RETRY, Some(&old), || lookup.borrow().clone());
        tokio::pin!(attempt);
        assert!(futures::poll!(&mut attempt).is_pending());
        tx.send_replace(None);
        assert!(futures::poll!(&mut attempt).is_pending());
        tx.send_replace(Some(old.clone()));
        assert!(futures::poll!(&mut attempt).is_pending());
        tx.send_replace(Some(new.clone()));
        assert_eq!(time::timeout(Duration::from_secs(1), attempt).await.unwrap(), Some(new));
    }

    #[tokio::test]
    async fn next_attachment_on_the_same_forward_wakes_a_retry_once() {
        let old = Forward { address: "ssh://build".into(), socket: "live.sock".into(), generation: 1 };
        let next = Forward { generation: 2, ..old.clone() };
        let (tx, mut changes) = watch::channel(Some(old.clone()));
        let lookup = changes.clone();
        let wake = Tick::now() + MAX_RETRY;
        {
            let attempt = wait_for_ssh_attempt(&mut changes, wake, Some(&old), || lookup.borrow().clone());
            tokio::pin!(attempt);
            assert!(futures::poll!(&mut attempt).is_pending());
            tx.send_replace(Some(next.clone()));
            assert_eq!(futures::poll!(&mut attempt), std::task::Poll::Ready(Some(next.clone())));
        }
        let attempt = wait_for_ssh_attempt(&mut changes, wake, Some(&next), || lookup.borrow().clone());
        tokio::pin!(attempt);
        assert!(futures::poll!(&mut attempt).is_pending());
    }

    #[tokio::test]
    async fn events_target_only_the_required_fields_and_coalesce_duplicate_notifications() {
        let mut refresh = Refresh::default();
        refresh.note(1, &block_event("desktop_notification", Value::Null));
        assert!(refresh.is_empty());
        refresh.note(2, &block_event("title_changed", Value::Null));
        refresh.note(3, &block_event("title_changed", json!({"title": 42})));
        let calls = std::cell::Cell::new(0);
        let rpc = |method, payload: Value| {
            assert_eq!(method, "block.method");
            assert_eq!(payload["session_id"], "s");
            assert_eq!(payload["block_id"], "b");
            assert_eq!(payload["method"], "title");
            calls.set(calls.get() + 1);
            async { Ok((json!({"title": "OSC title"}), 3)) }
        };
        let mut publisher = fixture_publisher();
        read_host(rpc, || Ok(true), &mut refresh, &mut publisher).await.unwrap();
        assert_eq!(calls.get(), 1);
        assert_eq!(publisher.snapshot.activity.title("b"), Some("OSC title"));

        let mut refresh = Refresh::default();
        refresh.note(4, &json!({"type": "session_moved"}));
        assert!(refresh.inventory && !refresh.all && refresh.views.is_empty());
        refresh.note(5, &json!({"type": "session_event", "payload": {"session_id": "moved", "event": {"type": "session_view_changed"}}}));
        assert_eq!(refresh.views, HashSet::from(["moved".into()]));
    }

    #[tokio::test]
    async fn complete_payloads_use_no_reads_and_coalesce_per_record_id() {
        let mut publisher = fixture_publisher();
        publisher.publish(vec![HostRead::Terminal(TerminalRead {
            session: "s".into(),
            block: "b".into(),
            records: Some((
                json!({"records": [
                    {"id": "unmentioned", "state": "done"}, {"id": "drop", "state": "done"}
                ]}),
                0,
            )),
            records_requested_at: Instant::now(),
            process: None,
            title: None,
        })]);
        let mut refresh = Refresh::default();
        refresh.note(1, &block_event("program_status_removed", json!({"ids": ["keep", "drop"]})));
        refresh
            .note(2, &block_event("process_changed", json!({"foreground": {"pid": 1, "name": "zsh", "cwd": "/work"}})));
        for progress in 0..100 {
            refresh.note(
                3 + 2 * progress,
                &block_event(
                    "program_status_changed",
                    json!({"id": "keep", "record": {"state": "working", "progress": progress}}),
                ),
            );
            refresh
                .note(4 + 2 * progress, &block_event("title_changed", json!({"title": format!("Title {progress}")})));
        }
        refresh.note(203, &block_event("process_changed", json!({"foreground": {"pid": 2, "name": "cargo"}})));
        refresh.note(204, &block_event("program_status_changed", json!({"record": {"state": "idle"}})));
        let burst = &refresh.activity[&("s".to_owned(), "b".to_owned())];
        assert_eq!(burst.records.len(), 3);
        assert!(refresh.terminals.is_empty());
        let no_reads = |method, payload| async move { panic!("unexpected {method} {payload}") };
        read_host(no_reads, || Ok(true), &mut refresh, &mut publisher).await.unwrap();
        let t = &publisher.snapshot.activity.terminals["b"];
        assert_eq!(t.records.keys().map(String::as_str).collect::<Vec<_>>(), ["", "keep", "unmentioned"]);
        assert_eq!(t.records["keep"].progress, Some(99));
        assert_eq!(t.front[0].name, "cargo");
        assert_eq!(t.cwd.as_deref(), Some("/work"));
        assert_eq!(publisher.snapshot.activity.title("b"), Some("Title 99"));

        let mut refresh = Refresh::default();
        refresh.note(205, &block_event("title_changed", json!({"title": ""})));
        refresh.note(206, &block_event("process_changed", json!({"foreground": null})));
        read_host(no_reads, || Ok(true), &mut refresh, &mut publisher).await.unwrap();
        assert_eq!(publisher.snapshot.activity.sampled_title("b"), Some(""));
        assert!(publisher.snapshot.activity.terminals["b"].front.is_empty());
    }

    /// Another host's program ends the same way the window's own does: the
    /// server drops the record, and the observer makes the finish from the
    /// reason, as the Mac shows it.
    #[tokio::test]
    async fn a_program_leaving_an_observed_host_marks_the_tab_done() {
        let mut publisher = fixture_publisher();
        let no_reads = |method, payload| async move { panic!("unexpected {method} {payload}") };
        let mut refresh = Refresh::default();
        refresh
            .note(1, &block_event("program_status_changed", json!({"record": {"state": "working", "app": "cargo"}})));
        read_host(no_reads, || Ok(true), &mut refresh, &mut publisher).await.unwrap();
        assert_eq!(publisher.snapshot.activity.state("b"), Some(State::Working));

        let mut refresh = Refresh::default();
        refresh.note(2, &block_event("program_status_removed", json!({"ids": [""], "reason": "foreground"})));
        read_host(no_reads, || Ok(true), &mut refresh, &mut publisher).await.unwrap();
        assert_eq!(publisher.snapshot.activity.state("b"), Some(State::Done));

        // A repair sample can't list the finish, and doesn't take it away.
        publisher.publish(vec![HostRead::Terminal(TerminalRead {
            session: "s".into(),
            block: "b".into(),
            records: Some((json!({"records": []}), 2)),
            records_requested_at: Instant::now(),
            process: None,
            title: None,
        })]);
        assert_eq!(publisher.snapshot.activity.state("b"), Some(State::Done));

        // A clear is the server tidying up, and takes the mark with it.
        let mut refresh = Refresh::default();
        refresh.note(3, &block_event("program_status_removed", json!({"ids": [""], "reason": "clear"})));
        read_host(no_reads, || Ok(true), &mut refresh, &mut publisher).await.unwrap();
        assert_eq!(publisher.snapshot.activity.state("b"), None);
    }

    #[tokio::test]
    async fn payloads_received_during_samples_overlay_only_older_fields() {
        let mut publisher = fixture_publisher();
        let mut sample = Refresh::default();
        sample.terminals.insert(("s".into(), "b".into()), TerminalFields::ALL);
        let finish = Notify::new();
        let rpc = |method, payload: Value| {
            let finish = &finish;
            async move {
                assert_eq!(method, "block.method");
                match payload["method"].as_str().unwrap() {
                    "program_status" => {
                        finish.notified().await;
                        Ok((
                            json!({"records": [{"id": "removed", "state": "working"}, {"id": "unsignalled", "state": "done"}]}),
                            2,
                        ))
                    }
                    "title" => Ok((json!({"title": "Sample title"}), 3)),
                    "process" => Ok((json!({"foreground": {"pid": 1, "name": "zsh"}}), 8)),
                    _ => unreachable!(),
                }
            }
        };
        let mut pending = Refresh::default();
        {
            let read = read_host(rpc, || Ok(true), &mut sample, &mut publisher);
            tokio::pin!(read);
            assert!(futures::poll!(&mut read).is_pending());
            pending.note(4, &block_event("program_status_removed", json!({"ids": ["removed"]})));
            pending.note(
                5,
                &block_event("program_status_changed", json!({"id": "added", "record": {"state": "working"}})),
            );
            pending.note(6, &block_event("title_changed", json!({"title": "Event title"})));
            pending.note(7, &block_event("process_changed", json!({"foreground": {"pid": 2, "name": "cargo"}})));
            finish.notify_one();
            read.await.unwrap();
        }
        let no_reads = |method, payload| async move { panic!("unexpected {method} {payload}") };
        read_host(no_reads, || Ok(true), &mut pending, &mut publisher).await.unwrap();
        let t = &publisher.snapshot.activity.terminals["b"];
        assert_eq!(t.records.keys().map(String::as_str).collect::<Vec<_>>(), ["added", "unsignalled"]);
        assert_eq!(t.front[0].name, "zsh");
        assert_eq!(publisher.snapshot.activity.title("b"), Some("Event title"));

        // The event must not pin any field against a later repair read.
        let mut sample = Refresh::default();
        sample.terminals.insert(("s".into(), "b".into()), TerminalFields::ALL);
        let rpc = |_, _| async { Ok((json!({"records": [], "foreground": null, "title": "Repaired"}), 9)) };
        read_host(rpc, || Ok(true), &mut sample, &mut publisher).await.unwrap();
        let t = &publisher.snapshot.activity.terminals["b"];
        assert!(t.records.is_empty() && t.front.is_empty());
        assert_eq!(publisher.snapshot.activity.title("b"), Some("Repaired"));
    }

    #[tokio::test]
    async fn cancelling_a_read_does_not_consume_valid_deltas_in_its_batch() {
        let mut publisher = fixture_publisher();
        let mut refresh = Refresh::default();
        refresh.views.insert("s".into());
        refresh.note(1, &block_event("title_changed", json!({"title": "Last on the wire"})));
        let rpc = |method, _| async move {
            assert_eq!(method, "session.view");
            Err(ProbeError::TimedOut)
        };
        {
            let read = read_host(rpc, || Ok(true), &mut refresh, &mut publisher);
            tokio::pin!(read);
            assert!(futures::poll!(&mut read).is_pending());
        }
        publisher.apply_events(refresh.activity);
        assert_eq!(publisher.snapshot.activity.title("b"), Some("Last on the wire"));
    }

    #[tokio::test]
    async fn event_reads_retry_once_after_a_delay_but_not_invalid_samples() {
        use std::cell::RefCell;

        let mut publisher = fixture_publisher();
        let mut refresh = Refresh::default();
        refresh.note(1, &json!({"type": "session_created"}));
        refresh.note(2, &json!({"type": "session_event", "payload": {"session_id": "s", "event": {"type": "session_view_changed"}}}));
        refresh.note(3, &block_event("title_changed", Value::Null));
        refresh.note(4, &block_event("process_changed", json!({})));
        refresh.note(5, &block_event("program_status_removed", json!({"reason": "clear"})));
        let calls = RefCell::new(HashMap::<String, Vec<Tick>>::new());
        let rpc = |method: &str, payload: Value| {
            let key = payload["method"].as_str().unwrap_or(method);
            let mut calls = calls.borrow_mut();
            let attempts = calls.entry(key.to_owned()).or_default();
            attempts.push(Tick::now());
            let result = match (key, attempts.len()) {
                (_, 1) if key != "title" => Err(ProbeError::TimedOut),
                ("title", 1) => Ok(json!({})),
                ("session.list", 2) => Ok(json!({"sessions": [{"session_id": "s", "label": "New"}]})),
                ("session.view", 2) => Ok(fixture_view()),
                ("title", 2) => Ok(json!({"title": "Recovered"})),
                ("process", 2) => Ok(json!({"foreground": {"pid": 4, "name": "zsh"}})),
                ("program_status", 2) => Err(ProbeError::TimedOut),
                _ => panic!("unexpected {key} attempt {}", attempts.len()),
            };
            async move { result.map(|v| (v, 5)) }
        };
        read_host(rpc, || Ok(true), &mut refresh, &mut publisher).await.unwrap();
        assert_eq!(publisher.snapshot.sessions[0].label, "New");
        // The malformed title reply was not worth asking for again.
        assert_eq!(publisher.snapshot.activity.title("b"), None);
        assert_eq!(publisher.snapshot.activity.terminals["b"].front[0].name, "zsh");
        let calls = calls.into_inner();
        assert_eq!(calls.len(), 5);
        for (method, attempts) in &calls {
            let expected = if method == "title" { 1 } else { 2 };
            assert_eq!(attempts.len(), expected, "{method}");
            if expected == 2 {
                assert!(attempts[1] - attempts[0] >= READ_RETRY, "{method}");
            }
        }
    }

    #[tokio::test]
    async fn retry_requires_live_epoch_and_attach_all_is_not_retried() {
        use std::cell::Cell;

        for link_after in [Ok(false), Err(ProbeError::Unavailable)] {
            let link = Cell::new(Ok(true));
            let calls = Cell::new(0);
            let connection = || link.get();
            let read = read_with_retry(&connection, true, || {
                calls.set(calls.get() + 1);
                async { Err::<(), _>(ProbeError::TimedOut) }
            });
            tokio::pin!(read);
            assert!(futures::poll!(&mut read).is_pending());
            link.set(link_after);
            assert_eq!(read.await, Err(ProbeError::Unavailable));
            assert_eq!(calls.get(), 1);
        }
    }

    #[tokio::test]
    async fn missing_passive_subscription_uses_bootstrap_once() {
        for code in ["method_not_found", "unknown_method", "unsupported_method"] {
            passive_subscription(Some(code)).await;
        }
    }

    #[tokio::test]
    async fn unanswered_passive_subscription_does_not_use_bootstrap() {
        passive_subscription(None).await;
    }

    async fn passive_subscription(refusal: Option<&str>) {
        use futures::SinkExt;
        use tokio_tungstenite::{
            accept_hdr_async,
            tungstenite::{
                Message,
                handshake::server::{Request, Response},
            },
        };

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let peer = async {
            let (stream, _) = listener.accept().await.unwrap();
            #[allow(clippy::result_large_err)]
            let mut ws = accept_hdr_async(stream, |_: &Request, mut response: Response| {
                response.headers_mut().insert("Sec-WebSocket-Protocol", "rex.control.v1".parse().unwrap());
                Ok(response)
            })
            .await
            .unwrap();
            let read = |frame: Result<Message, _>| {
                serde_json::from_str::<Value>(frame.unwrap().into_text().unwrap().as_str()).unwrap()
            };
            assert_eq!(read(ws.next().await.unwrap())["client"]["kind"], "other");
            ws.send(Message::text(r#"{"type":"welcome","protocol":"rex.control.v1","api_revision":24,"limits":{"max_message_bytes":65536}}"#)).await.unwrap();
            let initial = read(ws.next().await.unwrap());
            assert_eq!(initial["method"], "session.attach_all");
            let Some(code) = refusal else {
                while let Some(Ok(message)) = ws.next().await {
                    assert!(!message.is_text(), "unexpected request: {message}");
                }
                return;
            };
            ws.send(Message::text(json!({"type":"response", "id":initial["id"], "error":{"code":code}}).to_string()))
                .await
                .unwrap();
            assert!(
                matches!(ws.next().await, Some(Ok(Message::Close(_)))),
                "refused subscription must close before bootstrap"
            );
            let (stream, _) = listener.accept().await.unwrap();
            #[allow(clippy::result_large_err)]
            let mut ws = accept_hdr_async(stream, |_: &Request, mut response: Response| {
                response.headers_mut().insert("Sec-WebSocket-Protocol", "rex.control.v1".parse().unwrap());
                Ok(response)
            })
            .await
            .unwrap();
            assert_eq!(read(ws.next().await.unwrap())["client"]["kind"], "other");
            ws.send(Message::text(r#"{"type":"welcome","protocol":"rex.control.v1","api_revision":24,"limits":{"max_message_bytes":65536}}"#)).await.unwrap();
            let fallback = read(ws.next().await.unwrap());
            assert_eq!(fallback["method"], "session.bootstrap");
            assert_eq!(fallback["payload"], json!({"event_scope":"all", "attach_session_ids":[]}));
            ws.send(Message::text(
                json!({"type":"response", "id":fallback["id"], "seq":7,
                "payload":{"attach_all":{"sessions":[{"session_id":"s","label":"Fixture"}]}}})
                .to_string(),
            ))
            .await
            .unwrap();
            assert!(matches!(ws.next().await, Some(Ok(Message::Close(_)))));
        };
        let observe = async {
            let result = subscribe(&endpoint).await;
            if refusal.is_some() {
                let (_ctl, _events, (list, seq), _) = result.unwrap();
                assert_eq!(parse_sessions(&list).unwrap(), [SessionEntry { id: "s".into(), label: "Fixture".into() }]);
                assert_eq!(seq, 7);
            } else {
                assert!(matches!(result, Err(ProbeError::TimedOut)));
            }
        };
        tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(peer, observe);
        })
        .await
        .unwrap();
    }

    #[test]
    fn dropped_terminal_event_schedules_a_read_without_fabricating_activity() {
        let mut refresh = Refresh::default();
        for name in ["desktop_notification", "program_status_changed"] {
            refresh.note(
                7,
                &json!({"type": "event_dropped", "payload": {
                    "event_type": "block_event", "session_id": "s", "block_id": "b",
                    "creator_name": "com.superlogical.terminal", "block_event_name": name, "size": 1049000,
                }}),
            );
            assert!(refresh.activity.is_empty());
            assert!(refresh.views.is_empty() && !refresh.inventory);
            assert_eq!(
                refresh.terminals.values().filter(|f| f.records).count(),
                usize::from(name == "program_status_changed")
            );
        }
    }

    #[tokio::test]
    async fn layout_refresh_hydrates_only_new_blocks_and_newly_focused_titles() {
        for (new_focus, new_block, dirty_process, full) in [
            (false, false, false, false),
            (true, false, false, false),
            (true, true, true, false),
            (true, true, false, true),
        ] {
            let mut before = fixture_view();
            let terminal = |id| json!({"block_id": id, "flavor": "com.superlogical.terminal.shell"});
            before["view"]["windows"][0]["layers"][0]["blocks"].as_array_mut().unwrap().push(terminal("c"));
            let mut after = before.clone();
            after["view"]["revision"] = json!(5);
            if new_focus {
                after["view"]["windows"][0]["focused_block_id"] = json!("c");
            }
            if new_block {
                after["view"]["windows"][0]["layers"][0]["blocks"].as_array_mut().unwrap().push(terminal("d"));
            }
            let (tx, _) = watch::channel(None);
            let mut publisher = Publisher::new(Arc::default(), tx);
            publisher.publish(vec![
                HostRead::Sessions(vec![SessionEntry { id: "s".into(), label: "Work".into() }]),
                HostRead::View("s".into(), parse_view("s", before)),
            ]);
            let calls = std::cell::RefCell::new(HashSet::new());
            let rpc = |method, payload: Value| {
                let value = match method {
                    "session.view" => after.clone(),
                    "block.method" => {
                        let block = payload["block_id"].as_str().unwrap();
                        let field = payload["method"].as_str().unwrap();
                        assert!(calls.borrow_mut().insert((block.to_owned(), field.to_owned())));
                        json!({"records": [], "title": "Title"})
                    }
                    _ => panic!("unexpected {method}"),
                };
                async move { Ok((value, 0)) }
            };
            let dirty = if dirty_process {
                HashMap::from([(("s".into(), "c".into()), TerminalFields { process: true, ..Default::default() })])
            } else {
                HashMap::new()
            };
            read_details(vec!["s".into()], dirty, full, rpc, &|| Ok(true), &mut publisher).await.unwrap();
            assert_eq!(loaded_revision(&publisher.snapshot.tabs["s"]), Some(5));
            let mut expected = HashSet::new();
            if new_focus {
                expected.insert(("c", "title"));
            }
            if dirty_process {
                expected.insert(("c", "process"));
            }
            for block in ["b", "c", "d"].into_iter().filter(|block| full || (new_block && *block == "d")) {
                expected.extend([(block, "process"), (block, "program_status")]);
            }
            assert_eq!(calls.into_inner(), expected.into_iter().map(|(b, f)| (b.to_owned(), f.to_owned())).collect());
        }
    }

    #[test]
    fn directed_requests_get_an_error_reply_without_performing_the_action() {
        for kind in ["client_perform_requested", "client_call_requested", "client_prompt_requested"] {
            let event = json!({"type": kind, "payload": {"call_id": "call-1"}});
            let reply = decline_request(&event).unwrap();
            assert_eq!(reply["call_id"], "call-1");
            assert_eq!(reply["error"]["code"], "not_supported");
            assert!(reply.get("result").is_none());
        }
        assert!(decline_request(&json!({"type": "client_prompt_requested"})).is_none());
        assert!(decline_request(&json!({"type": "client_prompt_ended", "payload": {"call_id": "call-2"}})).is_none());
    }

    #[test]
    fn unchanged_attention_does_not_replace_the_snapshot() {
        let (tx, _) = watch::channel(None);
        let mut publisher = Publisher::new(Arc::default(), tx);
        let mut attention = Store::at(None, "example.test");
        publisher.publish(vec![HostRead::Attention(Arc::new(attention.clone()))]);
        let first = publisher.snapshot.clone();
        publisher.publish(vec![HostRead::Attention(Arc::new(attention.clone()))]);
        assert!(Arc::ptr_eq(&first, &publisher.snapshot));
        attention.set_tab("s", "w", crate::attention::TabFlags { unread: true, muted: false });
        publisher.publish(vec![HostRead::Attention(Arc::new(attention))]);
        assert!(publisher.snapshot.attention.as_ref().unwrap().tab("s", "w").unread);
    }
}
