//! One launcher count for all workspaces. Membership comes from accepted
//! inventories, not from the presentation marks or the Activity panel.

mod publisher;
#[cfg(test)]
mod tests;
pub(crate) use publisher::run_publisher;

use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant, SystemTime},
};

use gpui_kit::{App, Global};
use rex_core::{
    program::Owner,
    session::{SessionEntry, is_terminal},
    view::SessionView,
};
use tokio::sync::watch;

use crate::{
    activity::{Activity, Record, State, Terminal},
    attention::{OngoingSeen, Store},
    notify::{activity_state_enabled, rule_for, state_kind},
    settings::Settings,
};

pub(crate) fn badge_eligible(settings: &Settings, state: State) -> bool {
    settings.dock_badge
        && activity_state_enabled(settings, state)
        && state_kind(state).is_some_and(|kind| rule_for(settings, kind).dock_badge)
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) struct BadgeTabKey<'a> {
    address: &'a str,
    session: &'a str,
    window: &'a str,
}

fn count_unseen_tabs<'a>(tabs: impl IntoIterator<Item = BadgeTabKey<'a>>) -> i64 {
    i64::try_from(tabs.into_iter().collect::<HashSet<_>>().len()).unwrap_or(i64::MAX)
}

pub(crate) enum Tabs<'a> {
    View(SessionView<'a>),
    Cached(&'a [crate::sidebar::CachedTab]),
}

impl<'a> Tabs<'a> {
    fn terminals(&self) -> impl Iterator<Item = (&'a str, &'a str)> {
        let (view, cached) = match self {
            Self::View(view) => (Some(*view), &[][..]),
            Self::Cached(tabs) => (None, *tabs),
        };
        view.into_iter()
            .flat_map(|v| v.windows())
            .flat_map(|tab| {
                tab.id().into_iter().flat_map(move |id| {
                    tab.blocks()
                        .filter(|block| is_terminal(block.raw()))
                        .filter_map(move |block| Some((id, block.id()?)))
                })
            })
            .chain(cached.iter().flat_map(|tab| {
                tab.blocks
                    .iter()
                    .filter(|block| tab.is_terminal(block))
                    .map(move |block| (tab.id.as_str(), block.as_str()))
            }))
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum SourceKind {
    Cached,
    Observed,
    Attached,
}

pub(crate) struct SessionSource<'a> {
    pub session: &'a str,
    pub revision: u64,
    pub view_at: Instant,
    pub kind: SourceKind,
    pub window: u64,
    pub tabs: Tabs<'a>,
    pub activity: &'a Activity,
    pub attention: Option<&'a Store>,
}

impl SessionSource<'_> {
    fn record_rank(&self) -> (SourceKind, Instant, u64) {
        let latest = self.tabs.terminals().filter_map(|(_, block)| self.terminal(block)?.status_at).max();
        (self.kind, latest.map_or(self.view_at, |at| at.max(self.view_at)), self.window)
    }

    fn terminal(&self, block: &str) -> Option<&Terminal> {
        self.activity.terminals.get(block).filter(|t| t.session == self.session && t.status_at.is_some())
    }
}

pub(crate) struct HostSource<'a> {
    pub address: String,
    pub list: Option<(Instant, u64, &'a [SessionEntry])>,
    pub sessions: Vec<SessionSource<'a>>,
}

pub(crate) struct Acknowledgement {
    pub address: String,
    pub session: String,
    pub block: String,
    pub id: String,
    pub record: Record,
    pub at: Instant,
}

fn ongoing(state: State) -> bool {
    matches!(state, State::Blocked | State::Working)
}

#[derive(Default)]
struct Episode {
    state: Option<State>,
    owner: Option<Owner>,
    since: Option<SystemTime>,
    confirmed_entry: bool,
    inferred: bool,
    inferred_from: Option<SystemTime>,
    latest_report: Option<SystemTime>,
    accepted: Option<Instant>,
    removed: Option<Instant>,
    seen: bool,
}

impl Episode {
    fn same_owner(&self, record: &Record) -> bool {
        self.owner.as_ref().zip(record.owner.as_ref()).is_none_or(|(a, b)| a == b)
    }

    fn accept(&mut self, record: &Record, at: Instant, persisted: OngoingSeen) {
        let same_state = self.state == Some(record.state) && self.same_owner(record);
        if self.removed.is_none()
            && same_state
            && record.inferred
            && self.inferred
            && record.inferred_from == self.inferred_from
        {
            // Native windows can infer the same exit at slightly different
            // times. Use the earliest observed finish for the badge watermark.
            self.latest_report = self.latest_report.min(record.at);
            self.accepted = self.accepted.max(Some(at));
            return;
        }
        if self.removed.is_none()
            && same_state
            && ongoing(record.state)
            && !self.confirmed_entry
            && let Some(since) = record.since
            && self.since.is_none_or(|previous| since < previous)
        {
            // A hydration time is an upper bound on the entry. It cannot
            // invalidate a compatible acknowledgement from an older sample.
            self.since = Some(since);
            self.seen |= watermark(persisted, record.state).is_some_and(|seen| since <= seen);
        }
        // A witnessed reentry can arrive after another source's later progress.
        let reentered = same_state && self.since.zip(record.transition).is_some_and(|(since, entry)| entry > since);
        if (!reentered && self.latest_report.zip(record.at).is_some_and(|(previous, incoming)| incoming < previous))
            || self.removed.is_some_and(|removed| {
                at <= removed
                    || self.latest_report.zip(record.at).is_some_and(|(previous, incoming)| incoming <= previous)
            })
            || (record.at.is_none() && self.accepted.is_some_and(|previous| at < previous))
        {
            return;
        }
        let first = self.state.is_none() && self.removed.is_none();
        if first || self.removed.is_some() || !same_state || reentered || record.inferred != self.inferred {
            self.confirmed_entry = !first || record.transition.is_some();
            self.inferred = record.inferred;
            self.inferred_from = record.inferred_from;
            self.state = Some(record.state);
            self.owner = record.owner.clone();
            self.since = record.since.or(record.at);
            self.seen =
                first && self.since.zip(watermark(persisted, record.state)).is_some_and(|(since, seen)| since <= seen);
            self.removed = None;
        } else if self.owner.is_none() {
            self.owner.clone_from(&record.owner);
        }
        self.latest_report = if self.inferred { record.at } else { self.latest_report.max(record.at) };
        self.accepted = self.accepted.max(Some(at));
    }

    fn retire(&mut self, at: Instant) {
        if self.accepted.is_none_or(|previous| at > previous) {
            self.removed = self.removed.max(Some(at));
        }
    }

    fn matches(&self, record: &Record) -> bool {
        self.removed.is_none()
            && self.state == Some(record.state)
            && self.same_owner(record)
            && self.inferred == record.inferred
            && (!self.inferred || self.inferred_from == record.inferred_from)
            && self.since.zip(record.at).is_none_or(|(since, at)| at >= since || self.inferred)
    }
}

fn watermark(seen: OngoingSeen, state: State) -> Option<SystemTime> {
    match state {
        State::Blocked => seen.blocked_seen,
        State::Working => seen.working_seen,
        _ => None,
    }
}

#[derive(Default)]
struct BlockHistory {
    reports: HashMap<String, Episode>,
    outcome_seen: Option<SystemTime>,
}

impl BlockHistory {
    fn accept(&mut self, terminal: &Terminal, persisted: impl Fn(&str) -> OngoingSeen) {
        let Some(at) = terminal.status_at else { return };
        for (id, &removed) in &terminal.status_removed {
            self.reports.entry(id.clone()).or_default().retire(removed);
        }
        if let Some(sampled) = terminal.status_sampled {
            for (id, episode) in &mut self.reports {
                if !terminal.records.contains_key(id) {
                    episode.retire(sampled);
                }
            }
        }
        for (id, record) in &terminal.records {
            self.reports.entry(id.clone()).or_default().accept(record, at, persisted(id));
        }
    }
}

#[derive(Default)]
struct Inventory {
    revision: Option<u64>,
    terminals: Vec<(String, String)>,
}

impl Inventory {
    fn accept(&mut self, source: &SessionSource<'_>) {
        if self.revision.is_none_or(|held| source.revision > held) {
            self.revision = Some(source.revision);
            self.terminals = source.tabs.terminals().map(|(tab, block)| (tab.to_owned(), block.to_owned())).collect();
        } else if self.revision == Some(source.revision) && self.terminals().ne(source.tabs.terminals()) {
            // A cached tab can close before the next revision arrives. An
            // equal-revision read may confirm a removal, but not undo one.
            let members: HashSet<_> = source.tabs.terminals().collect();
            self.terminals.retain(|(tab, block)| members.contains(&(tab.as_str(), block.as_str())));
        }
    }

    fn terminals(&self) -> impl Iterator<Item = (&str, &str)> {
        self.terminals.iter().map(|(tab, block)| (tab.as_str(), block.as_str()))
    }
}

#[derive(Default)]
struct HostHistory {
    list: Option<((Instant, u64), HashSet<String>)>,
    inventories: HashMap<String, Inventory>,
    blocks: HashMap<String, HashMap<String, BlockHistory>>,
    last_live: Option<Instant>,
}

#[derive(Default)]
struct BadgeModel {
    hosts: HashMap<String, HostHistory>,
}

impl BadgeModel {
    fn count<'a>(&mut self, settings: &Settings, sources: Vec<HostSource<'a>>, acks: Vec<Acknowledgement>) -> i64 {
        let now = Instant::now();
        let mut by_host: HashMap<String, Vec<HostSource<'_>>> = HashMap::new();
        for source in sources {
            by_host.entry(source.address.clone()).or_default().push(source);
        }
        let mut count = 0i64;
        for (address, sources) in &by_host {
            let mut store = Store::open(address);
            let history = self.hosts.entry(address.clone()).or_default();
            history.last_live = Some(now);
            let host_acks = acks.iter().filter(|ack| &ack.address == address);
            count = count.saturating_add(history.count(address, settings, sources, host_acks, &mut store));
        }
        // A handoff or rehydration may briefly leave a host with no usable
        // source. Keep its known removals and acknowledgements across that gap.
        self.hosts.retain(|_, history| {
            history.last_live.is_some_and(|last| now.duration_since(last) < Duration::from_secs(120))
        });
        count
    }
}

impl HostHistory {
    fn count<'a>(
        &mut self,
        address: &'a str,
        settings: &Settings,
        sources: &'a [HostSource<'a>],
        acks: impl Iterator<Item = &'a Acknowledgement>,
        store: &mut Store,
    ) -> i64 {
        for (at, window, list) in sources.iter().filter_map(|source| source.list) {
            let rank = (at, window);
            if self.list.as_ref().is_none_or(|(previous, _)| rank > *previous) {
                self.list = Some((rank, list.iter().map(|entry| entry.id.clone()).collect()));
            }
        }
        let listed = |session: &str| self.list.as_ref().is_none_or(|(_, ids)| ids.contains(session));
        self.blocks.retain(|session, _| listed(session));
        self.inventories.retain(|session, _| listed(session));
        let mut sessions: HashMap<&str, Vec<&SessionSource<'_>>> = HashMap::new();
        for source in sources.iter().flat_map(|source| &source.sessions).filter(|source| listed(source.session)) {
            sessions.entry(source.session).or_default().push(source);
        }
        let mut count = 0i64;
        let mut writes = Vec::new();
        let mut acknowledgements: HashMap<&str, Vec<&Acknowledgement>> = HashMap::new();
        for ack in acks.filter(|ack| listed(&ack.session)) {
            acknowledgements.entry(&ack.session).or_default().push(ack);
        }
        for (session, sources) in sessions {
            let revision = sources.iter().map(|source| source.revision).max().unwrap();
            // Hold the last confirmed membership while a live source catches
            // up. Records still come only from sources that are live now.
            let inventory = self.inventories.entry(session.to_owned()).or_default();
            for source in sources.iter().filter(|source| source.revision == revision) {
                inventory.accept(source);
            }
            let mut sources = sources;
            sources.sort_unstable_by_key(|source| std::cmp::Reverse(source.record_rank()));
            let blocks = self.blocks.entry(session.to_owned()).or_default();
            blocks.retain(|block, _| inventory.terminals().any(|(_, id)| id == block));
            let seen_in = acknowledgements.remove(session).unwrap_or_default();
            let mut eligible = Vec::new();
            for (tab, block) in inventory.terminals() {
                let mut samples: Vec<_> = sources
                    .iter()
                    .filter_map(|source| {
                        let terminal = source.terminal(block)?;
                        Some((terminal.status_at?, source.window, terminal))
                    })
                    .collect();
                let viewed = seen_in.iter().copied().filter(|ack| ack.block == block);
                if samples.is_empty() {
                    continue;
                }
                samples.sort_unstable_by_key(|(at, window, _)| (*at, *window));
                let history = blocks.entry(block.to_owned()).or_default();
                for &(_, _, terminal) in &samples {
                    history.accept(terminal, |id| store.ongoing_seen(session, block, id));
                }
                history.reports.retain(|id, report| {
                    report.removed.is_none_or(|at| at.elapsed() < Duration::from_secs(120))
                        || samples.iter().any(|(_, _, terminal)| terminal.records.contains_key(id))
                });
                for ack in viewed {
                    let Some(episode) = history.reports.get_mut(&ack.id) else { continue };
                    if !episode.matches(&ack.record)
                        || (ack.record.at.is_none() && episode.accepted.is_some_and(|at| ack.at < at))
                    {
                        continue;
                    }
                    match ack.record.state {
                        State::Done | State::Error => {
                            let at = if episode.inferred { episode.latest_report } else { ack.record.at }
                                .unwrap_or_else(SystemTime::now);
                            history.outcome_seen = history.outcome_seen.max(Some(at));
                        }
                        State::Blocked | State::Working => {
                            if !episode.seen
                                && let Some(since) = episode.since
                            {
                                let seen = OngoingSeen {
                                    blocked_seen: (ack.record.state == State::Blocked).then_some(since),
                                    working_seen: (ack.record.state == State::Working).then_some(since),
                                };
                                writes.push((session, block.to_owned(), ack.id.as_str(), seen));
                            }
                        }
                        State::Idle => {}
                    }
                    episode.seen = true;
                }
                let outcome_seen = sources
                    .iter()
                    .filter_map(|source| source.attention?.seen(session, block))
                    .chain(store.seen(session, block))
                    .chain(history.outcome_seen)
                    .max();
                if history.outcome_seen > store.seen(session, block)
                    && let Some(at) = history.outcome_seen
                {
                    store.see(session, block, at);
                }
                if !store.tab(session, tab).muted
                    // An unhydrated attachment does not contradict an accepted
                    // read from another live source. A sampled empty list does.
                    && sources.iter().find_map(|source| source.terminal(block)).is_some_and(|terminal| {
                        terminal.records.iter().any(|(id, record)| {
                            badge_eligible(settings, record.state)
                                && history.reports.get(id).is_some_and(|episode| {
                                    episode.matches(record)
                                        && if ongoing(record.state) {
                                            !episode.seen
                                        } else if episode.inferred {
                                            Record::is_unseen_at(episode.latest_report, outcome_seen)
                                        } else {
                                            record.is_unseen(outcome_seen)
                                        }
                                })
                        })
                    })
                {
                    eligible.push(BadgeTabKey { address, session, window: tab });
                }
            }
            count = count.saturating_add(count_unseen_tabs(eligible));
        }
        store.see_ongoing(writes.iter().map(|(session, block, id, seen)| (*session, block.as_str(), *id, *seen)));
        count
    }
}

pub(crate) struct BadgeController {
    desired: watch::Sender<i64>,
    pending: bool,
    pending_publish: bool,
    next_count: i64,
    acknowledgements: Vec<Acknowledgement>,
    model: BadgeModel,
}

impl Global for BadgeController {}

impl BadgeController {
    #[cfg(test)]
    pub(crate) fn has_acknowledgement(&self, session: &str, block: &str) -> bool {
        self.acknowledgements.iter().any(|ack| ack.session == session && ack.block == block)
    }

    pub(crate) fn install(desired: watch::Sender<i64>, cx: &mut App) {
        cx.set_global(Self {
            desired,
            pending: false,
            pending_publish: false,
            next_count: 0,
            acknowledgements: Vec::new(),
            model: BadgeModel::default(),
        });
    }
}

pub(crate) fn acknowledge(reports: Vec<Acknowledgement>, cx: &mut App) {
    if !reports.is_empty() && cx.try_global::<BadgeController>().is_some() {
        cx.global_mut::<BadgeController>().acknowledgements.extend(reports);
        refresh_badge(cx);
    }
}

pub(crate) fn refresh_badge(cx: &mut App) {
    if cx.try_global::<BadgeController>().is_none_or(|badge| badge.pending) {
        return;
    }
    cx.global_mut::<BadgeController>().pending = true;
    cx.defer(|cx| {
        let badge = cx.global_mut::<BadgeController>();
        badge.pending = false;
        let mut model = std::mem::take(&mut badge.model);
        let acks = std::mem::take(&mut badge.acknowledgements);
        let windows = crate::workspace::workspace_windows(cx);
        let workspaces: Vec<_> = windows.iter().filter_map(|window| window.read(cx).ok()).collect();
        let count = if let Some(workspace) = workspaces.first() {
            let sources = workspaces.iter().flat_map(|workspace| workspace.badge_sources()).collect();
            model.count(&workspace.settings, sources, acks)
        } else {
            0
        };
        let badge = cx.global_mut::<BadgeController>();
        badge.model = model;
        badge.next_count = count;
        if badge.pending_publish || *badge.desired.borrow() == count {
            return;
        }
        badge.pending_publish = true;
        // One handoff can update several independent model queues. Keep
        // learning their transitions without publishing intermediate counts.
        cx.spawn(async move |cx| {
            cx.background_executor().timer(Duration::from_millis(100)).await;
            cx.update(|cx| {
                let badge = cx.global_mut::<BadgeController>();
                badge.pending_publish = false;
                let count = badge.next_count;
                badge.desired.send_if_modified(|last| {
                    if *last == count {
                        return false;
                    }
                    *last = count;
                    true
                });
            });
        })
        .detach();
    });
}
