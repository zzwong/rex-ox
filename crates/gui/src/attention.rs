//! Which finishes and failures have been seen in this client, kept across
//! launches, so a tab holding one nobody has looked at keeps its mark.
//!
//! Rex keeps a terminal's done and error records until a program replaces
//! or clears them, and has no notion of anyone having seen them, so each
//! client keeps its own account. A record counts as seen once its tab has
//! been in front in an active window. On the first attach or sidebar observation,
//! whatever it already holds is taken as seen, since it was most likely
//! looked at before this record was kept; anything reported after that
//! counts as unseen until its tab is looked at. Outcome times are the
//! server's `updated_at`, except for the first attach (see
//! [`ServerMemory::baseline`]). For ongoing states the launcher badge
//! remembers explicitly seen state-entry times instead.
//!
//! It also keeps two flags the user sets on a tab: Mark as Unread and Mute
//! Tab. Rex has no field or method for either, so they are this client's
//! too.
//!
//! The record is kept per server address, then per session, so two servers
//! or two sessions never share an entry. Several windows and several
//! rex-gui processes write it, so each change is made to what the file
//! holds at the time, under a lock.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::PathBuf,
    sync::{Arc, OnceLock},
    time::{Duration, SystemTime},
};

use rex_core::view::SessionView;
use serde_json::{Map, Value, json};

use crate::activity::{Activity, Arrival, Record};

mod disk;
mod edits;
mod profile;
mod transfer;

use edits::Edit;
pub(crate) use edits::TabEdit;
use profile::Profile;
pub(crate) use transfer::TabTransfer;

/// A server not attached to for this long is forgotten, sessions and all.
const UNUSED_KEPT: Duration = Duration::from_secs(90 * 86_400);

/// The most terminals remembered in all, the longest seen dropped first, so
/// sessions that never close can't grow the file without bound.
const TERMINALS_KEPT: usize = 4096;

/// Bound the ongoing records separately so a terminal with many child IDs
/// cannot grow the file without bound.
const ONGOING_RECORDS_KEPT: usize = 4096;

/// The most tabs with a flag remembered in all, the longest unchanged
/// dropped first.
const TABS_KEPT: usize = 1024;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Attention {
    servers: BTreeMap<String, ServerMemory>,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct ServerMemory {
    /// When this computer last attached to it, by this computer's clock.
    used: Option<SystemTime>,
    /// When this client first attached to it, by this computer's clock: a
    /// finish or failure reported before then counts as seen. It is the one
    /// place this computer's clock meets the server's, so a skew between
    /// them shifts only which records from within that skew of the first
    /// attach are taken as seen.
    baseline: Option<SystemTime>,
    sessions: BTreeMap<String, SessionMemory>,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct SessionMemory {
    terminals: BTreeMap<String, TerminalMemory>,
    /// Tabs by window ID, only while a flag is set.
    tabs: BTreeMap<String, TabMemory>,
}

impl SessionMemory {
    fn is_empty(&self) -> bool {
        self.terminals.is_empty() && self.tabs.is_empty()
    }
}

/// What the user set on a tab.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TabFlags {
    /// Marked as unread, until it is next looked at.
    pub unread: bool,
    /// Suppresses alerts from its programs.
    pub muted: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct TabMemory {
    flags: TabFlags,
    /// When a flag last changed, by this computer's clock, for the cap.
    at: SystemTime,
}

/// The newest acknowledged state-entry time for each ongoing state of one
/// record. After a cold restart, a report with a newer progress timestamp
/// can look unseen if Rex cannot supply the original entry time.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OngoingSeen {
    pub blocked_seen: Option<SystemTime>,
    pub working_seen: Option<SystemTime>,
}

impl OngoingSeen {
    fn merge(self, other: Self) -> Self {
        Self {
            blocked_seen: self.blocked_seen.max(other.blocked_seen),
            working_seen: self.working_seen.max(other.working_seen),
        }
    }

    fn newest_seen(&self) -> Option<SystemTime> {
        self.blocked_seen.max(self.working_seen)
    }

    fn parse(v: &Value) -> Option<Self> {
        let seen = Self { blocked_seen: from_nanos(&v["blocked_seen"]), working_seen: from_nanos(&v["working_seen"]) };
        seen.newest_seen().map(|_| seen)
    }

    fn to_json(self) -> Value {
        Value::Object(
            [("blocked_seen", self.blocked_seen), ("working_seen", self.working_seen)]
                .into_iter()
                .filter_map(|(key, at)| Some((key.to_owned(), json!(nanos(at?)))))
                .collect(),
        )
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
struct TerminalMemory {
    /// The newest finish or failure seen in it, by the server's clock.
    seen: Option<SystemTime>,
    /// By record ID, including the empty ID of the root.
    ongoing: BTreeMap<String, OngoingSeen>,
}

impl TerminalMemory {
    fn newest_seen(&self) -> Option<SystemTime> {
        self.seen.max(self.ongoing.values().filter_map(OngoingSeen::newest_seen).max())
    }

    fn parse(t: &Value) -> Option<Self> {
        let ongoing = t["ongoing"]
            .as_object()
            .into_iter()
            .flatten()
            .filter_map(|(id, v)| Some((id.clone(), OngoingSeen::parse(v)?)))
            .collect();
        let memory = Self { seen: from_nanos(&t["seen"]), ongoing };
        (memory.seen.is_some() || !memory.ongoing.is_empty()).then_some(memory)
    }

    fn to_json(&self) -> Value {
        let mut entry = Map::new();
        if let Some(seen) = self.seen {
            entry.insert("seen".into(), json!(nanos(seen)));
        }
        if !self.ongoing.is_empty() {
            let records = self.ongoing.iter().map(|(id, seen)| (id.clone(), seen.to_json())).collect();
            entry.insert("ongoing".into(), Value::Object(records));
        }
        Value::Object(entry)
    }
}

impl ServerMemory {
    fn terminal(&self, session: &str, block: &str) -> Option<&TerminalMemory> {
        self.sessions.get(session)?.terminals.get(block)
    }
}

impl Attention {
    fn seen(&self, server: &str, session: &str, block: &str) -> Option<SystemTime> {
        let s = self.servers.get(server)?;
        s.terminal(session, block).and_then(|t| t.seen).max(s.baseline)
    }

    fn terminal_mut(&mut self, server: &str, session: &str, block: &str) -> &mut TerminalMemory {
        let sessions = &mut self.servers.entry(server.to_owned()).or_default().sessions;
        sessions.entry(session.to_owned()).or_default().terminals.entry(block.to_owned()).or_default()
    }

    fn see(&mut self, server: &str, session: &str, block: &str, at: SystemTime) {
        let t = self.terminal_mut(server, session, block);
        t.seen = t.seen.max(Some(at));
    }

    fn ongoing_seen(&self, server: &str, session: &str, block: &str, id: &str) -> OngoingSeen {
        self.servers.get(server).and_then(|s| s.terminal(session, block)?.ongoing.get(id)).copied().unwrap_or_default()
    }

    fn see_ongoing(&mut self, server: &str, session: &str, block: &str, id: &str, seen: OngoingSeen) {
        let held = self.terminal_mut(server, session, block).ongoing.entry(id.to_owned()).or_default();
        *held = held.merge(seen);
    }

    /// Forgets the old servers, then the longest-seen entries past the caps,
    /// then whatever is left empty.
    fn prune(&mut self, now: SystemTime) {
        self.servers.retain(|_, s| s.used.and_then(|u| now.duration_since(u).ok()).is_none_or(|d| d < UNUSED_KEPT));
        let mut all: Vec<(SystemTime, String, String, String)> = self
            .servers
            .iter()
            .flat_map(|(addr, s)| {
                s.sessions.iter().flat_map(move |(sid, m)| {
                    m.terminals
                        .iter()
                        .filter_map(move |(b, t)| Some((t.newest_seen()?, addr.clone(), sid.clone(), b.clone())))
                })
            })
            .collect();
        if all.len() > TERMINALS_KEPT {
            all.sort();
            for (_, addr, sid, b) in &all[..all.len() - TERMINALS_KEPT] {
                if let Some(m) = self.servers.get_mut(addr).and_then(|s| s.sessions.get_mut(sid)) {
                    m.terminals.remove(b);
                }
            }
        }
        let mut records: Vec<_> = self
            .servers
            .iter()
            .flat_map(|(addr, s)| {
                s.sessions.iter().flat_map(move |(sid, m)| {
                    m.terminals.iter().flat_map(move |(block, t)| {
                        t.ongoing.iter().filter_map(move |(id, seen)| Some((seen.newest_seen()?, addr, sid, block, id)))
                    })
                })
            })
            .collect();
        if records.len() > ONGOING_RECORDS_KEPT {
            records.sort_unstable();
            let evicted: Vec<_> = records[..records.len() - ONGOING_RECORDS_KEPT]
                .iter()
                .map(|&(_, addr, sid, block, id)| (addr.clone(), sid.clone(), block.clone(), id.clone()))
                .collect();
            for (addr, sid, block, id) in evicted {
                let m = self.servers.get_mut(&addr).unwrap().sessions.get_mut(&sid).unwrap();
                let t = m.terminals.get_mut(&block).unwrap();
                t.ongoing.remove(&id);
                if t.ongoing.is_empty() && t.seen.is_none() {
                    m.terminals.remove(&block);
                }
            }
        }
        let mut tabs: Vec<(SystemTime, String, String, String)> = self
            .servers
            .iter()
            .flat_map(|(addr, s)| {
                s.sessions.iter().flat_map(move |(sid, m)| {
                    m.tabs.iter().map(move |(w, t)| (t.at, addr.clone(), sid.clone(), w.clone()))
                })
            })
            .collect();
        if tabs.len() > TABS_KEPT {
            tabs.sort();
            for (_, addr, sid, w) in &tabs[..tabs.len() - TABS_KEPT] {
                if let Some(m) = self.servers.get_mut(addr).and_then(|s| s.sessions.get_mut(sid)) {
                    m.tabs.remove(w);
                }
            }
        }
        for s in self.servers.values_mut() {
            s.sessions.retain(|_, m| !m.is_empty());
        }
    }

    fn tab(&self, server: &str, session: &str, window: &str) -> TabFlags {
        self.servers
            .get(server)
            .and_then(|s| s.sessions.get(session))
            .and_then(|m| m.tabs.get(window))
            .map(|t| t.flags)
            .unwrap_or_default()
    }

    fn tabs(&self, server: &str, session: &str) -> impl Iterator<Item = (&String, &TabMemory)> {
        self.servers.get(server).and_then(|s| s.sessions.get(session)).into_iter().flat_map(|m| &m.tabs)
    }

    fn set_tab(&mut self, server: &str, session: &str, window: &str, flags: TabFlags, at: SystemTime) {
        let m = self.servers.entry(server.to_owned()).or_default().sessions.entry(session.to_owned()).or_default();
        if flags == TabFlags::default() {
            m.tabs.remove(window);
        } else {
            m.tabs.insert(window.to_owned(), TabMemory { flags, at });
        }
        if m.is_empty() {
            self.servers.get_mut(server).map(|s| s.sessions.remove(session));
        }
    }

    fn parse(v: &Value) -> Self {
        fn objects(v: &Value) -> impl Iterator<Item = (String, &Value)> {
            v.as_object().into_iter().flatten().map(|(k, v)| (k.clone(), v))
        }
        let servers = objects(&v["servers"])
            .map(|(addr, s)| {
                let sessions = objects(&s["sessions"])
                    .map(|(sid, m)| {
                        let terminals = objects(&m["terminals"])
                            .filter_map(|(b, t)| Some((b, TerminalMemory::parse(t)?)))
                            .collect();
                        let tabs = objects(&m["tabs"])
                            .filter_map(|(w, t)| {
                                let flags = TabFlags {
                                    unread: t["unread"].as_bool().unwrap_or(false),
                                    muted: t["muted"].as_bool().unwrap_or(false),
                                };
                                let at = from_nanos(&t["at"]).unwrap_or(SystemTime::UNIX_EPOCH);
                                (flags != TabFlags::default()).then_some((w, TabMemory { flags, at }))
                            })
                            .collect();
                        (sid, SessionMemory { terminals, tabs })
                    })
                    .filter(|(_, m)| !m.is_empty())
                    .collect();
                let (used, baseline) = (from_nanos(&s["used"]), from_nanos(&s["baseline"]));
                (addr, ServerMemory { used, baseline, sessions })
            })
            .filter(|(_, s)| s.used.is_some() || s.baseline.is_some() || !s.sessions.is_empty())
            .collect();
        Self { servers }
    }

    fn to_json(&self) -> Value {
        let servers: Map<String, Value> = self
            .servers
            .iter()
            .map(|(addr, s)| {
                let sessions: Map<String, Value> = s
                    .sessions
                    .iter()
                    .map(|(sid, m)| {
                        let terminals: Map<String, Value> =
                            m.terminals.iter().map(|(b, t)| (b.clone(), t.to_json())).collect();
                        let mut entry = json!({"terminals": terminals});
                        if !m.tabs.is_empty() {
                            let tabs: Map<String, Value> = m
                                .tabs
                                .iter()
                                .map(|(w, t)| {
                                    let mut tab = json!({"at": nanos(t.at)});
                                    if t.flags.unread {
                                        tab["unread"] = json!(true);
                                    }
                                    if t.flags.muted {
                                        tab["muted"] = json!(true);
                                    }
                                    (w.clone(), tab)
                                })
                                .collect();
                            entry["tabs"] = Value::Object(tabs);
                        }
                        (sid.clone(), entry)
                    })
                    .collect();
                let mut entry = json!({"sessions": sessions});
                if let Some(u) = s.used {
                    entry["used"] = json!(nanos(u));
                }
                if let Some(b) = s.baseline {
                    entry["baseline"] = json!(nanos(b));
                }
                (addr.clone(), entry)
            })
            .collect();
        json!({"servers": servers})
    }
}

fn nanos(t: SystemTime) -> u64 {
    t.duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX))
}

fn from_nanos(v: &Value) -> Option<SystemTime> {
    Some(SystemTime::UNIX_EPOCH + Duration::from_nanos(v.as_u64()?))
}

pub fn path() -> Option<PathBuf> {
    Some(crate::last_session::state_dir()?.join("attention.json"))
}

fn profile() -> Option<&'static Arc<Profile>> {
    static PROFILE: OnceLock<Option<Arc<Profile>>> = OnceLock::new();
    PROFILE.get_or_init(|| path().map(Profile::open)).as_ref()
}

pub(crate) fn initialize() {
    let _ = profile();
}

pub(crate) fn finish() {
    if let Some(profile) = profile() {
        profile.flush(Duration::from_millis(300));
    }
}

pub(crate) fn watch(cx: &mut gpui_kit::App) {
    let Some(profile) = profile() else { return };
    let mut updates = profile.updates.subscribe();
    cx.spawn(async move |cx| {
        let mut last_notice = 0;
        while updates.changed().await.is_ok() {
            let notice = updates.borrow_and_update().notice;
            let warn = notice != last_notice;
            last_notice = notice;
            cx.update(|cx| {
                let windows = crate::workspace::workspace_windows(cx);
                let recipient = warn
                    .then(|| {
                        windows
                            .iter()
                            .copied()
                            .find(|handle| handle.update(cx, |_, window, _| window.is_window_active()).unwrap_or(false))
                            .or_else(|| windows.first().copied())
                    })
                    .flatten();
                for handle in windows {
                    let _ = handle.update(cx, |ws, _, cx| {
                        if recipient.is_some_and(|w| w.window_id() == handle.window_id()) {
                            ws.show_attention_save_failure();
                        }
                        cx.notify();
                    });
                }
                crate::badge::refresh_badge(cx);
            });
        }
    })
    .detach();
}

#[cfg(test)]
pub(crate) fn hold_test_lock(path: &std::path::Path) -> std::process::Child {
    use std::{
        io::{BufRead, BufReader},
        process::{Command, Stdio},
    };
    let mut child = Command::new("sh")
        .args(["-c", "exec 9>\"$1\"; flock -x 9 && echo ready && read -r release", "lock-fixture"])
        .arg(path.with_extension("lock"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut ready = String::new();
    BufReader::new(child.stdout.take().unwrap()).read_line(&mut ready).unwrap();
    assert_eq!(ready.trim(), "ready");
    child
}

/// A view of the attention record, with one host as the default.
#[derive(Clone)]
pub struct Store {
    profile: Option<Arc<Profile>>,
    server: String,
    memory: Attention,
}

impl std::fmt::Debug for Store {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Store").field("server", &self.server).finish_non_exhaustive()
    }
}

impl PartialEq for Store {
    fn eq(&self, other: &Self) -> bool {
        self.server == other.server
            && match (&self.profile, &other.profile) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                (None, None) => self.memory == other.memory,
                _ => false,
            }
    }
}

impl Store {
    pub fn open(server: &str) -> Self {
        Self::with_profile(profile().cloned(), server)
    }

    fn with_profile(profile: Option<Arc<Profile>>, server: &str) -> Self {
        Self { profile, server: rex_core::server::canonical_address(server), memory: Attention::default() }
    }

    /// Start counting unseen outcomes when this client first lists a host, not when
    /// it later opens a tab. Opening one tab must not acknowledge its siblings.
    pub fn for_sidebar(server: &str) -> Self {
        let mut store = Self::open(server);
        if store.read(|a| a.servers.get(&store.server).and_then(|s| s.baseline).is_none()) {
            store.attached();
        }
        let held = store.read(|a| a.servers.get(&store.server).cloned());
        store.profile = None;
        if let Some(held) = held {
            store.memory.servers.insert(store.server.clone(), held);
        }
        store
    }

    #[cfg(test)]
    pub fn at(path: Option<PathBuf>, server: &str) -> Self {
        use std::sync::{Mutex, Weak};
        static PROFILES: Mutex<Option<HashMap<PathBuf, Weak<Profile>>>> = Mutex::new(None);
        Self::with_profile(
            path.map(|path| {
                let mut profiles = PROFILES.lock().unwrap();
                let entry = profiles.get_or_insert_with(HashMap::new).entry(path.clone()).or_default();
                entry.upgrade().unwrap_or_else(|| {
                    let profile = Profile::open(path);
                    *entry = Arc::downgrade(&profile);
                    profile
                })
            }),
            server,
        )
    }

    #[cfg(test)]
    pub fn wait_saved(&self) {
        assert!(self.profile.as_ref().unwrap().flush(Duration::from_secs(5)), "attention changes not saved");
    }

    #[cfg(test)]
    pub fn persisted_at(path: &std::path::Path, server: &str) -> Self {
        let mut store = Self::at(None, server);
        store.memory = disk::MemoryCache::default().refresh(path).unwrap().unwrap();
        store
    }

    fn read<T>(&self, f: impl FnOnce(&Attention) -> T) -> T {
        match &self.profile {
            Some(profile) => profile.read(f),
            None => f(&self.memory),
        }
    }

    /// The time up to which what `block` reported counts as seen.
    pub fn seen(&self, session: &str, block: &str) -> Option<SystemTime> {
        self.seen_on(&self.server, session, block)
    }

    pub fn seen_on(&self, canonical: &str, session: &str, block: &str) -> Option<SystemTime> {
        self.read(|a| a.seen(canonical, session, block))
    }

    pub fn tab_on(&self, canonical: &str, session: &str, window: &str) -> TabFlags {
        self.read(|a| a.tab(canonical, session, window))
    }

    pub fn see(&mut self, session: &str, block: &str, at: SystemTime) {
        if self.seen(session, block).is_some_and(|s| s >= at) {
            return;
        }
        self.submit(false, Edit::See([self.server.clone(), session.into(), block.into()], at));
    }

    /// Explicitly acknowledged state-entry times, independent of the outcome baseline.
    pub fn ongoing_seen(&self, session: &str, block: &str, id: &str) -> OngoingSeen {
        self.read(|a| a.ongoing_seen(&self.server, session, block, id))
    }

    /// Acknowledge state-entry times as a batch without moving any watermark back.
    pub fn see_ongoing<'a>(&mut self, updates: impl IntoIterator<Item = (&'a str, &'a str, &'a str, OngoingSeen)>) {
        let edits: Vec<_> = self.read(|a| {
            updates
                .into_iter()
                .filter_map(|(session, block, id, seen)| {
                    let held = a.ongoing_seen(&self.server, session, block, id);
                    (held.merge(seen) != held)
                        .then(|| Edit::SeeOngoing([self.server.clone(), session.into(), block.into(), id.into()], seen))
                })
                .collect()
        });
        if let Some(profile) = &self.profile {
            profile.submit_acknowledgements(edits);
        } else {
            for edit in edits {
                edit.apply(&mut self.memory);
            }
        }
    }

    /// Notes that the server is in use, which keeps it from aging out, and
    /// on the first attach takes what it holds as seen. Called before the
    /// attach's reads of program status are taken in.
    pub fn attached(&mut self) {
        self.attached_at(SystemTime::now());
    }

    fn attached_at(&mut self, now: SystemTime) {
        self.submit(false, Edit::Attach(self.server.clone(), now, now));
    }

    /// Forgets the sessions the server no longer has.
    pub fn keep_sessions(&mut self, keep: &HashSet<&str>) {
        let gone: Vec<_> = self.read(|a| {
            a.servers
                .get(&self.server)
                .into_iter()
                .flat_map(|s| s.sessions.keys())
                .filter(|sid| !keep.contains(sid.as_str()))
                .cloned()
                .collect()
        });
        for session in gone {
            self.forget_session(&session);
        }
    }

    /// Forgets the terminals that are no longer in `session`.
    pub fn keep_terminals(&mut self, session: &str, keep: &HashSet<&str>) {
        let gone: Vec<_> = self.read(|a| {
            a.servers
                .get(&self.server)
                .and_then(|s| s.sessions.get(session))
                .into_iter()
                .flat_map(|m| m.terminals.keys())
                .filter(|block| !keep.contains(block.as_str()))
                .cloned()
                .collect()
        });
        for block in gone {
            self.submit(false, Edit::ForgetTerminal([self.server.clone(), session.into(), block]));
        }
    }

    pub fn tab(&self, session: &str, window: &str) -> TabFlags {
        self.tab_on(&self.server, session, window)
    }

    /// The tabs of `session` that have a flag set.
    #[cfg(test)]
    pub fn flagged_tabs(&self, session: &str) -> impl Iterator<Item = (String, TabFlags)> {
        self.read(|a| a.tabs(&self.server, session).map(|(w, t)| (w.clone(), t.flags)).collect::<Vec<_>>()).into_iter()
    }

    pub(crate) fn has_muted_tabs(&self, session: &str) -> bool {
        self.read(|a| a.tabs(&self.server, session).any(|(_, t)| t.flags.muted))
    }

    pub fn set_tab(&mut self, session: &str, window: &str, flags: TabFlags) {
        TabTransfer::edit(self, session, window, true, |_| edits::TabPatch::both(flags));
    }

    pub(crate) fn edit_tab(&mut self, session: &str, window: &str, edit: TabEdit, explicit: bool) {
        TabTransfer::edit(self, session, window, explicit, |flags| edit.resolve(flags));
    }

    pub(crate) fn capture_tab_transfer(&self, source: &str, window: &str, destination: &str) -> Arc<TabTransfer> {
        TabTransfer::capture(self, source, window, destination)
    }

    pub(crate) fn refresh_tab_transfer(&mut self, transfer: &TabTransfer) {
        transfer.refresh(self);
    }

    /// Forgets the flags of tabs that are no longer in `session`.
    pub fn keep_tabs(&mut self, session: &str, keep: &HashSet<&str>) {
        let gone: Vec<_> = self.read(|a| {
            a.tabs(&self.server, session).filter(|(w, _)| !keep.contains(w.as_str())).map(|(w, _)| w.clone()).collect()
        });
        let clear = edits::TabPatch::both(TabFlags::default());
        for window in gone {
            self.submit(false, Edit::Tab([self.server.clone(), session.into(), window], clear, SystemTime::now()));
        }
    }

    pub fn forget_session(&mut self, session: &str) {
        self.submit(false, Edit::ForgetSession([self.server.clone(), session.into()]));
    }

    fn submit(&mut self, explicit: bool, edit: Edit) {
        self.change(explicit, |_| Some(edit));
    }

    fn change(&mut self, explicit: bool, change: impl FnOnce(&Attention) -> Option<Edit>) -> bool {
        match &self.profile {
            Some(profile) => profile.submit(explicit, change),
            None => {
                if let Some(edit) = change(&self.memory) {
                    edit.apply(&mut self.memory);
                }
                true
            }
        }
    }
}

/// The tab whose unread mark being in front doesn't clear: one marked while
/// it was in front, or in front with its mark when the window opened. It
/// keeps the mark until another tab has been in front and it is chosen
/// again, which is when it is next looked at.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UnreadHold(Option<String>);

impl UnreadHold {
    pub fn hold(&mut self, window_id: &str) {
        self.0 = Some(window_id.to_owned());
    }

    /// Notes the tab in front, which lets go of a held tab that isn't.
    pub fn front(&mut self, front: Option<&str>) {
        if self.0.as_deref().is_some_and(|h| Some(h) != front) {
            self.0 = None;
        }
    }

    /// Whether looking at `window_id` now clears its unread mark.
    pub fn clears(&self, window_id: &str) -> bool {
        self.0.as_deref() != Some(window_id)
    }
}

/// Outcomes can outlive their reports. Keep one per pane and state so a
/// hidden winner cannot discard a different outcome from the same tab.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct PendingOutcomes(Vec<PendingOutcome>);

#[derive(Debug, PartialEq)]
pub(crate) struct PendingOutcome {
    pub arrival: Arrival,
    pub closed_tab: Option<String>,
}

impl PendingOutcome {
    pub fn belongs_to(&self, tab: &str, has_block: impl Fn(&str) -> bool) -> bool {
        self.closed_tab.as_deref().map_or_else(|| has_block(&self.arrival.block), |closed| closed == tab)
    }
}

impl PendingOutcomes {
    pub fn note_reports<'b>(
        &mut self,
        activity: &Activity,
        blocks: impl IntoIterator<Item = &'b str>,
        seen: impl Fn(&str) -> Option<SystemTime>,
    ) {
        for block in blocks {
            if let Some(t) = activity.terminals.get(block) {
                for record in t.unseen_outcomes(seen(block)) {
                    self.note(Arrival { block: block.to_owned(), record: record.clone() });
                }
            }
        }
    }

    pub fn note(&mut self, arrival: Arrival) {
        self.note_pending(PendingOutcome { arrival, closed_tab: None });
    }

    pub fn note_pending(&mut self, pending: PendingOutcome) {
        let a = &pending.arrival;
        if let Some(old) =
            self.0.iter_mut().find(|old| old.arrival.block == a.block && old.arrival.record.state == a.record.state)
        {
            if old.arrival.record.at <= a.record.at {
                old.arrival = pending.arrival;
            }
            if pending.closed_tab.is_some() {
                old.closed_tab = pending.closed_tab;
            }
        } else {
            self.0.push(pending);
        }
    }

    pub fn close_pane(&mut self, block: &str, tab: &str) {
        for pending in self.0.iter_mut().filter(|p| p.arrival.block == block) {
            pending.closed_tab = Some(tab.to_owned());
        }
    }

    pub fn best(&self, keep: impl Fn(&PendingOutcome) -> bool) -> Option<&Record> {
        self.0.iter().filter(|p| keep(p)).map(|p| &p.arrival.record).max_by_key(|r| r.state)
    }

    pub fn retain(&mut self, keep: impl FnMut(&PendingOutcome) -> bool) {
        self.0.retain(keep);
    }

    pub fn iter(&self) -> impl Iterator<Item = &PendingOutcome> {
        self.0.iter()
    }

    pub fn into_pending(self) -> impl Iterator<Item = PendingOutcome> {
        self.0.into_iter()
    }
}

/// Open panes follow the view when moved. Keep a pane that is no longer
/// in the view under its last tab until its close event can pin the outcome.
pub(crate) fn reassign_pending_tabs(tabs: &mut HashMap<String, PendingOutcomes>, view: SessionView) {
    for (old_tab, pending) in std::mem::take(tabs) {
        for p in pending.into_pending() {
            let tab = if let Some(tab) = p.closed_tab.as_deref() {
                view.window(tab)
            } else {
                view.window_of(&p.arrival.block).or_else(|| view.window(&old_tab))
            };
            if let Some(id) = tab.and_then(|t| t.id()) {
                tabs.entry(id.to_owned()).or_default().note_pending(p);
            }
        }
    }
}

/// The marks a session's tabs take from the records the server holds.
#[derive(Debug, Default, PartialEq)]
pub struct Marks {
    /// Each tab but the quiet ones that holds a finish or failure not yet seen.
    pub tabs: Vec<(String, PendingOutcomes)>,
    /// The terminals of the quiet tabs, with the time of the newest finish
    /// or failure in each, which now counts as seen.
    pub seen: Vec<(String, SystemTime)>,
}

/// Builds the marks for the tabs in `view` from `activity`, given when the
/// newest finish or failure in each terminal was seen. A quiet tab takes
/// no mark: what it holds counts as seen, so it doesn't show later either.
pub fn marks(
    activity: &Activity,
    view: SessionView,
    quiet: impl Fn(&str) -> bool,
    seen: impl Fn(&str) -> Option<SystemTime>,
) -> Marks {
    let mut out = Marks::default();
    for w in view.windows() {
        let Some(id) = w.id() else { continue };
        if quiet(id) {
            out.seen.extend(newly_seen(activity, w.blocks().filter_map(|b| b.id()), &seen));
            continue;
        }
        let blocks = w.blocks().filter_map(|b| b.id());
        let mut pending = PendingOutcomes::default();
        pending.note_reports(activity, blocks, &seen);
        if !pending.0.is_empty() {
            out.tabs.push((id.to_owned(), pending));
        }
    }
    out
}

/// The most urgent eligible finish or failure, keeping its source pane so
/// pending outcomes can still be checked against that pane's seen time.
pub fn best_unseen_where<'a, 'b>(
    activity: &'a Activity,
    blocks: impl IntoIterator<Item = &'b str>,
    seen: impl Fn(&str) -> Option<SystemTime>,
    keep: impl Fn(&Record) -> bool,
) -> Option<(&'b str, &'a Record)> {
    blocks
        .into_iter()
        .filter_map(|b| Some((b, activity.terminals.get(b)?.unseen_where(seen(b), &keep)?)))
        .max_by(|(_, a), (_, b)| a.state.cmp(&b.state).then(std::cmp::Ordering::Greater))
}

/// The terminals among `blocks` holding a finish or failure newer than what
/// was seen there, with the time of the newest, which seeing them covers.
pub fn newly_seen<'b>(
    activity: &Activity,
    blocks: impl IntoIterator<Item = &'b str>,
    seen: impl Fn(&str) -> Option<SystemTime>,
) -> Vec<(String, SystemTime)> {
    blocks
        .into_iter()
        .filter_map(|b| Some((b, activity.terminals.get(b)?.newest_outcome()?)))
        .filter(|(b, at)| seen(b).is_none_or(|s| *at > s))
        .map(|(b, at)| (b.to_owned(), at))
        .collect()
}

/// The finish or failure not yet seen that a session off screen shows on
/// its row, with the terminal it is in: the most urgent of its terminals'
/// outside muted tabs.
#[cfg(test)]
pub fn session_mark(
    activity: &Activity,
    session: &str,
    muted: impl Fn(&str) -> bool,
    seen: impl Fn(&str) -> Option<SystemTime>,
) -> Option<Arrival> {
    activity
        .terminals
        .iter()
        .filter(|(b, t)| t.session == session && !muted(b))
        .filter_map(|(b, t)| Some((b, t.unseen(seen(b))?)))
        // Terminals come in no order, so a tie goes to the first by ID.
        .max_by(|(ba, a), (bb, b)| a.state.cmp(&b.state).then_with(|| bb.cmp(ba)))
        .map(|(b, r)| Arrival { block: b.clone(), record: r.clone() })
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::activity::State;

    /// A session as `session.view` gives it, one terminal per tab.
    fn view(front: &str, tabs: &[(&str, &str)]) -> Value {
        let windows: Vec<Value> =
            tabs.iter().map(|(w, b)| json!({"window_id": w, "layers": [{"blocks": [{"block_id": b}]}]})).collect();
        json!({"session_id": "s1", "active_window_id": front, "windows": windows})
    }

    /// A `program_status` result holding one root record, as preview.23
    /// and r9 give it.
    fn status(state: &str, app: &str, at: &str) -> Value {
        json!({"records": [{"state": state, "app": app, "effective_app": app, "updated_at": at}]})
    }

    const T1: &str = "2026-11-25T10:11:25.038330035-05:00";
    const T2: &str = "2026-11-25T10:11:25.119031121-05:00";
    const T3: &str = "2026-11-25T10:20:00-05:00";

    fn at(s: &str) -> SystemTime {
        crate::activity::parse_rfc3339(s).unwrap()
    }

    #[test]
    fn a_disabled_pending_winner_does_not_discard_a_finish() {
        let mut pending = PendingOutcomes::default();
        let record = |state, time| {
            let mut a = Activity::default();
            a.load("s", "b", &status(state, "fixture", time));
            a.terminals.remove("b").unwrap().records.remove("").unwrap()
        };
        pending.note(Arrival { block: "finish".into(), record: record("done", T2) });
        pending.note(Arrival { block: "failure".into(), record: record("error", T3) });
        pending.note(Arrival { block: "finish".into(), record: record("done", T1) });
        assert_eq!(pending.best(|_| true).unwrap().state, State::Error);
        let mut s = crate::settings::Settings::default();
        s.error_rule.enabled = false;
        let done = pending.best(|p| crate::notify::tab_shows_state(&s, p.arrival.record.state)).unwrap();
        assert_eq!((done.state, done.at), (State::Done, Some(at(T2))));
    }

    #[test]
    fn pending_tab_outcomes_keep_closed_panes_but_not_moved_panes() {
        let mut activity = Activity::default();
        for (block, state) in [("closed", "done"), ("moved", "error")] {
            activity.load("s", block, &status(state, "fixture", T1));
        }
        let mut pending = PendingOutcomes::default();
        pending.note_reports(&activity, ["closed", "moved"], |_| None);
        activity.forget("s", "closed");
        pending.close_pane("closed", "original");
        let belongs = |tab, block| move |p: &PendingOutcome| p.belongs_to(tab, |b| b == block);
        assert_eq!(pending.best(belongs("original", "remaining")).unwrap().state, State::Done);
        assert_eq!(pending.best(belongs("destination", "moved")).unwrap().state, State::Error);
        let mut tabs = HashMap::from([("original".to_owned(), pending)]);
        let moved = view("original", &[("original", "remaining"), ("destination", "moved")]);
        reassign_pending_tabs(&mut tabs, SessionView::of(&moved));
        tabs.get_mut("destination").unwrap().close_pane("moved", "destination");
        let closed = view("original", &[("original", "remaining"), ("destination", "another")]);
        reassign_pending_tabs(&mut tabs, SessionView::of(&closed));
        assert_eq!(tabs["original"].best(belongs("original", "remaining")).unwrap().state, State::Done);
        assert_eq!(tabs["destination"].best(belongs("destination", "another")).unwrap().state, State::Error);
    }

    #[test]
    fn masked_outcomes_remain_seen_and_do_not_shadow_an_eligible_finish() {
        let mut a = Activity::default();
        a.load(
            "s",
            "b",
            &json!({"records":[
                {"id":"err", "state":"error", "updated_at":T2},
                {"id":"done", "state":"done", "updated_at":T1}
            ]}),
        );
        let mut settings = crate::settings::Settings::default();
        settings.error_rule.enabled = false;
        let state = |settings: &crate::settings::Settings, seen| {
            best_unseen_where(&a, ["b"], |_| seen, |r| crate::notify::tab_shows_state(settings, r.state))
                .map(|(_, r)| r.state)
        };
        assert_eq!(state(&settings, None), Some(State::Done));
        settings.done_rule.enabled = false;
        assert_eq!(state(&settings, None), None);
        let seen = newly_seen(&a, ["b"], |_| None);
        assert_eq!(seen, [("b".into(), at(T2))]);
        settings.error_rule.enabled = true;
        settings.done_rule.enabled = true;
        assert_eq!(state(&settings, Some(seen[0].1)), None);
    }

    #[test]
    fn an_attach_marks_the_tabs_holding_a_finish_or_failure_not_yet_seen() {
        let v = view(
            "w-home",
            &[
                ("w-home", "b-home"),
                ("w-build", "b-build"),
                ("w-deploy", "b-deploy"),
                ("w-old", "b-old"),
                ("w-work", "b-work"),
            ],
        );
        let mut a = Activity::default();
        a.load("s1", "b-home", &status("error", "lint", T1));
        a.load("s1", "b-build", &status("done", "cargo", T1));
        a.load("s1", "b-deploy", &status("error", "deploy", T2));
        a.load("s1", "b-old", &status("done", "make", T1));
        a.load("s1", "b-work", &status("working", "pi", T2));
        // The finish in b-old was seen before the restart.
        let seen = |b: &str| (b == "b-old").then(|| at(T1));
        let m = marks(&a, SessionView::of(&v), |w| w == "w-home", seen);
        let tabs: Vec<_> = m
            .tabs
            .iter()
            .map(|(w, pending)| {
                let r = pending.best(|_| true).unwrap();
                (w.as_str(), r.state, r.app.as_deref())
            })
            .collect();
        assert_eq!(tabs, [("w-build", State::Done, Some("cargo")), ("w-deploy", State::Error, Some("deploy"))]);
        assert_eq!(m.seen, [("b-home".to_owned(), at(T1))], "the tab in front is on screen");
        // With the window in the background, the tab in front is unseen too.
        let m = marks(&a, SessionView::of(&v), |_| false, seen);
        assert_eq!(
            m.tabs.first().map(|(w, pending)| (w.as_str(), pending.best(|_| true).unwrap().state)),
            Some(("w-home", State::Error))
        );
        assert!(m.seen.is_empty());
    }

    #[test]
    fn a_tab_shows_the_most_urgent_of_its_terminals_and_a_newer_finish_after_one_seen() {
        let v = json!({"session_id": "s1", "active_window_id": "w-home", "windows": [
            {"window_id": "w-home", "layers": [{"blocks": [{"block_id": "b-home"}]}]},
            {"window_id": "w-split", "layers": [{"blocks": [{"block_id": "b-left"}, {"block_id": "b-right"}]}]},
        ]});
        let mut a = Activity::default();
        a.load("s1", "b-left", &status("done", "cargo", T1));
        a.load("s1", "b-right", &status("error", "pytest", T1));
        let m = marks(&a, SessionView::of(&v), |w| w == "w-home", |_| None);
        assert_eq!(
            m.tabs.iter().map(|(w, pending)| (w.as_str(), pending.best(|_| true).unwrap().state)).collect::<Vec<_>>(),
            [("w-split", State::Error)]
        );
        assert_eq!(m.tabs[0].1.best(|p| p.arrival.record.state != State::Error).unwrap().state, State::Done);
        // Both were seen; then cargo finished again.
        a.stale();
        a.load("s1", "b-left", &status("done", "cargo", T3));
        let m = marks(&a, SessionView::of(&v), |w| w == "w-home", |_| Some(at(T2)));
        assert_eq!(
            m.tabs.iter().map(|(w, pending)| (w.as_str(), pending.best(|_| true).unwrap().state)).collect::<Vec<_>>(),
            [("w-split", State::Done)]
        );
        assert!(marks(&a, SessionView::of(&v), |w| w == "w-home", |_| Some(at(T3))).tabs.is_empty());
    }

    #[test]
    fn a_session_off_screen_shows_its_most_urgent_unseen_outcome() {
        let mut a = Activity::default();
        a.load("s2", "b-tests", &status("error", "pytest", T1));
        a.load("s2", "b-docs", &status("done", "mdbook", T2));
        a.load("s3", "b-other", &status("error", "make", T2));
        let mark = session_mark(&a, "s2", |_| false, |_| None).unwrap();
        assert_eq!((mark.block.as_str(), mark.record.state), ("b-tests", State::Error));
        let mark = session_mark(&a, "s2", |_| false, |b| (b == "b-tests").then(|| at(T1))).unwrap();
        assert_eq!((mark.block.as_str(), mark.record.state), ("b-docs", State::Done));
        assert!(session_mark(&a, "s2", |_| false, |_| Some(at(T2))).is_none());
    }

    /// Marks for one background tab holding `record`, given what `store`
    /// says was seen.
    fn marked(store: &Store, record: Value) -> Option<State> {
        let v = view("w-home", &[("w-home", "b-home"), ("w-build", "b-build")]);
        let mut a = Activity::default();
        a.load("s1", "b-build", &record);
        marks(&a, SessionView::of(&v), |w| w == "w-home", |b| store.seen("s1", b))
            .tabs
            .first()
            .map(|(_, pending)| pending.best(|_| true).unwrap().state)
    }

    #[test]
    fn the_first_attach_takes_what_the_server_holds_as_seen() {
        let dir = scratch("first-attach");
        let path = dir.join("attention.json");
        let mut s = Store::at(Some(path.clone()), "/run/a.sock");
        assert_eq!(marked(&s, status("error", "deploy", T1)), Some(State::Error), "nothing known yet");
        s.attached_at(at(T2));
        assert_eq!(marked(&s, status("error", "deploy", T1)), None, "already there at the first attach");
        assert_eq!(marked(&s, status("error", "deploy", T3)), Some(State::Error), "reported after it");
        // The next launch keeps the first attach's time, so a failure that
        // arrived in between, while the app was closed, still shows.
        s.wait_saved();
        assert_eq!(
            marked(&Store::persisted_at(&path, "/run/a.sock"), status("error", "deploy", T3)),
            Some(State::Error)
        );
        let mut next = Store::at(Some(path), "/run/a.sock");
        next.attached_at(at(T3) + Duration::from_secs(60));
        assert_eq!(marked(&next, status("error", "deploy", T3)), Some(State::Error));
        assert_eq!(marked(&next, status("done", "cargo", T1)), None);
        // Another server is a first attach of its own.
        let other = Store::at(Some(dir.join("attention.json")), "/run/b.sock");
        assert_eq!(marked(&other, status("error", "deploy", T1)), Some(State::Error));
        next.wait_saved();
        let _ = fs::remove_dir_all(&dir);
    }

    const UNREAD: TabFlags = TabFlags { unread: true, muted: false };
    const MUTED: TabFlags = TabFlags { unread: false, muted: true };

    #[tokio::test]
    async fn idle_profile_follows_external_replacements_and_removal() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state");
        let path = state.join("rex-gui/attention.json");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let profile = Profile::open(path.clone());
        let mut updates = profile.updates.subscribe();
        for flags in [UNREAD, MUTED, UNREAD, TabFlags::default()] {
            if flags == TabFlags::default() {
                fs::remove_file(&path).unwrap();
            } else {
                disk::update_at(&path, |memory| memory.set_tab("/run/a.sock", "s", "w", flags, SystemTime::now()))
                    .unwrap();
            }
            tokio::time::timeout(Duration::from_secs(5), updates.changed()).await.unwrap().unwrap();
            assert_eq!(profile.read(|memory| memory.tab("/run/a.sock", "s", "w")), flags);
            if flags == MUTED {
                fs::rename(&state, dir.path().join("old")).unwrap();
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                // Force reconciliation without waiting for the fallback interval.
                profile.flush(Duration::ZERO);
                tokio::time::timeout(Duration::from_secs(5), updates.changed()).await.unwrap().unwrap();
                assert_eq!(profile.read(|memory| memory.tab("/run/a.sock", "s", "w")), TabFlags::default());
            }
        }
    }

    #[test]
    fn tab_edits_leave_a_heartbeat_while_another_process_holds_the_lock() {
        use std::{sync::mpsc, thread};

        let dir = scratch("locked-heartbeat");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("attention.json");
        let mut fixture = hold_test_lock(&path);
        let mut one = Store::at(Some(path.clone()), "/run/a.sock");
        let mut two = Store::at(Some(path.clone()), "/run/a.sock");
        let profile = one.profile.as_ref().unwrap().clone();
        // Simulate data added by the lock holder after these windows opened.
        let mut external = Attention::default();
        external.set_tab("/run/b.sock", "other", "tab", MUTED, at(T1));
        external.set_tab("/run/a.sock", "s", "w", MUTED, at(T1));
        let original = external.to_json().to_string();
        fs::write(&path, &original).unwrap();
        let (heartbeat, observed) = mpsc::channel();
        let ui = thread::spawn(move || {
            for _ in 0..5000 {
                one.edit_tab("s", "w", TabEdit::Unread(true), true);
                two.edit_tab("s", "w", TabEdit::Unread(false), true);
            }
            one.set_tab("s", "move", MUTED);
            let transfer = two.capture_tab_transfer("s", "move", "d");
            one.keep_tabs("s", &HashSet::from(["w"]));
            two.edit_tab("s", "move", TabEdit::Unread(true), true);
            transfer.commit();
            one.see("d", "pane", at(T2));
            two.see("d", "pane", at(T1));
            assert_eq!(one.tab("d", "move"), TabFlags { muted: true, unread: true });
            assert!(!one.tab("s", "w").unread);
            heartbeat.send(()).unwrap();
        });
        let responsive = observed.recv_timeout(Duration::from_secs(1));
        let (queued, untouched) = (profile.queued(), fs::read_to_string(&path).unwrap() == original);
        drop(fixture.stdin.take());
        fixture.wait().unwrap();
        ui.join().unwrap();
        assert!(responsive.is_ok(), "tab edits blocked the heartbeat until the lock was released");
        assert!(queued <= 5, "more than five edits were queued: {queued}");
        assert!(untouched);
        assert!(profile.flush(Duration::from_secs(5)));
        let a = Store::persisted_at(&path, "/run/a.sock");
        assert_eq!(a.tab("s", "w"), MUTED, "the latest clear only clears its own flag");
        assert_eq!(a.tab("s", "move"), TabFlags::default());
        assert_eq!(a.tab("d", "move"), TabFlags { muted: true, unread: true });
        assert_eq!(a.seen("d", "pane"), Some(at(T2)));
        assert_eq!(Store::persisted_at(&path, "/run/b.sock").tab("other", "tab"), MUTED);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn malformed_attention_is_not_replaced_by_an_edit() {
        let dir = scratch("invalid-edit");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("attention.json");
        let original = b"{broken";
        fs::write(&path, original).unwrap();
        let mut store = Store::at(Some(path.clone()), "/run/a.sock");
        store.set_tab("s", "w", MUTED);
        wait_notice(&store);
        assert_eq!(store.tab("s", "w"), MUTED);
        assert_eq!(fs::read(&path).unwrap(), original);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn read_failure_keeps_cached_flags_and_recovers_after_the_file_is_restored() {
        use rustix::fs::{CWD, RenameFlags, renameat_with};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("attention.json");
        let mut store = Store::at(Some(path.clone()), "/run/a.sock");
        let mut other = Store::at(Some(path.clone()), "/run/b.sock");
        other.set_tab("unrelated", "w", UNREAD);
        store.wait_saved();
        let backup = dir.path().join("backup");
        let original = fs::read(&path).unwrap();
        fs::create_dir(&backup).unwrap();
        fs::write(backup.join("still-here"), b"not a state file").unwrap();
        // Keep the path present so a poll can only see the good file or a read error.
        let swap = || renameat_with(CWD, &path, CWD, &backup, RenameFlags::EXCHANGE).unwrap();
        swap();

        store.edit_tab("s", "w", TabEdit::Mute(Some(true)), true);
        wait_notice(&store);
        assert_eq!(other.tab("unrelated", "w"), UNREAD, "the last good read is still in memory");
        assert_eq!(fs::read(&backup).unwrap(), original);
        assert_eq!(fs::read(path.join("still-here")).unwrap(), b"not a state file");

        swap();
        store.wait_saved();
        assert_eq!(Store::persisted_at(&path, "/run/a.sock").tab("s", "w"), MUTED);
        assert_eq!(Store::persisted_at(&path, "/run/b.sock").tab("unrelated", "w"), UNREAD);
    }

    #[test]
    fn an_unreadable_file_is_not_replaced_even_when_its_directory_is_writable() {
        use std::os::unix::fs::PermissionsExt;

        if rustix::process::geteuid().is_root() {
            return; // root can read the otherwise unreadable file
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("attention.json");
        let original = br#"{"servers":{}}"#;
        fs::write(&path, original).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
        let err = disk::update_at(&path, |a| a.set_tab("host", "s", "w", MUTED, at(T1))).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(fs::read(path).unwrap(), original);
    }

    fn wait_notice(store: &Store) {
        let profile = store.profile.as_ref().unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while profile.updates.borrow().notice == 0 {
            assert!(std::time::Instant::now() < deadline, "no save failure notice");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn tab_flags_survive_a_reload_and_go_with_their_tab_or_session() {
        let dir = scratch("tab-flags");
        let path = dir.join("attention.json");
        let mut s = Store::at(Some(path.clone()), "/run/a.sock");
        s.set_tab("s1", "w1", UNREAD);
        s.set_tab("s1", "w2", MUTED);
        s.set_tab("s2", "w3", TabFlags { unread: true, muted: true });
        s.wait_saved();
        let again = Store::persisted_at(&path, "/run/a.sock");
        assert_eq!(again.tab("s1", "w1"), UNREAD);
        assert_eq!(again.tab("s1", "w2"), MUTED);
        assert_eq!(again.tab("s2", "w3"), TabFlags { unread: true, muted: true });
        assert_eq!(Store::at(Some(path.clone()), "/run/b.sock").tab("s1", "w1"), TabFlags::default());
        assert_eq!(again.tab("s2", "w1"), TabFlags::default(), "sessions keep apart");

        s.keep_tabs("s1", &HashSet::from(["w2"]));
        assert_eq!(s.tab("s1", "w1"), TabFlags::default(), "a closed tab's flags go");
        s.set_tab("s1", "w2", TabFlags::default());
        s.keep_sessions(&HashSet::from(["s1"]));
        s.wait_saved();
        let again = Store::persisted_at(&path, "/run/a.sock");
        assert_eq!(again.flagged_tabs("s1").count() + again.flagged_tabs("s2").count(), 0);
        let text = fs::read_to_string(&path).unwrap();
        assert!(!text.contains("\"tabs\""), "nothing left to write: {text}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn transfer_keeps_shared_source_flags_and_new_destination_flags() {
        let dir = scratch("transfer-flags");
        let path = dir.join("attention.json");
        let mover = Store::at(Some(path.clone()), "/run/a.sock");
        let mut observer = mover.clone();
        observer.set_tab("source", "tab", MUTED);
        assert_eq!(mover.tab("source", "tab"), MUTED, "windows share edits before save");
        let transfer = mover.capture_tab_transfer("source", "tab", "destination");
        observer.keep_tabs("source", &HashSet::new());
        observer.edit_tab("destination", "tab", TabEdit::Unread(true), true);
        drop(mover);
        transfer.commit();
        observer.wait_saved();
        let loaded = Store::persisted_at(&path, "/run/a.sock");
        assert_eq!(loaded.tab("source", "tab"), TabFlags::default());
        assert_eq!(loaded.tab("destination", "tab"), TabFlags { unread: true, muted: true });
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn explicit_destination_clear_wins_over_carried_flags() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("attention.json");
        let mut mover = Store::at(Some(path.clone()), "/run/a.sock");
        mover.set_tab("source", "w", TabFlags { muted: true, unread: true });
        let transfer = mover.capture_tab_transfer("source", "w", "destination");
        let mut destination = mover.clone();
        destination.edit_tab("destination", "w", TabEdit::Mute(Some(false)), true);
        transfer.commit();
        mover.wait_saved();
        assert_eq!(Store::persisted_at(&path, "/run/a.sock").tab("destination", "w"), UNREAD);
    }

    #[test]
    fn explicit_flags_changed_during_the_move_survive_source_pruning() {
        let dir = scratch("transfer-flag-edits");
        let path = dir.join("attention.json");
        let mover = Store::at(Some(path.clone()), "/run/a.sock");
        let mut observer = mover.clone();
        let mut stale = mover.clone();
        observer.set_tab("source", "first", MUTED);
        let first = mover.capture_tab_transfer("source", "first", "destination");
        let second = mover.capture_tab_transfer("source", "second", "destination");
        stale.set_tab("source", "first", TabFlags::default());
        observer.set_tab("source", "second", UNREAD);
        observer.keep_tabs("source", &HashSet::new());
        first.commit();
        second.commit();
        observer.wait_saved();
        let loaded = Store::persisted_at(&path, "/run/a.sock");
        assert_eq!(loaded.tab("destination", "first"), TabFlags::default());
        assert_eq!(loaded.tab("destination", "second"), UNREAD);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn flagged_tabs_past_the_cap_go_longest_unchanged_first() {
        let mut a = Attention::default();
        for i in 0..TABS_KEPT + 2 {
            a.set_tab("srv", "s1", &format!("w{i:05}"), MUTED, at(T1) + Duration::from_secs(i as u64));
        }
        a.prune(at(T1));
        let tabs = &a.servers["srv"].sessions["s1"].tabs;
        assert_eq!(tabs.len(), TABS_KEPT);
        assert!(!tabs.contains_key("w00000") && !tabs.contains_key("w00001") && tabs.contains_key("w00002"));
    }

    #[test]
    fn muted_tabs_still_stay_out_of_session_summaries_and_alerts() {
        let mut a = Activity::default();
        // On a session's row, a muted tab's failure doesn't outrank a finish.
        a.load("s2", "b-tests", &status("error", "pytest", T1));
        a.load("s2", "b-docs", &status("done", "mdbook", T2));
        let row = session_mark(&a, "s2", |b| b == "b-tests", |_| None).map(|m| m.block);
        assert_eq!(row.as_deref(), Some("b-docs"));
        assert!(session_mark(&a, "s2", |_| true, |_| None).is_none());
        a.load("s2", "b-work", &json!({"records": [{"state": "working", "updated_at": T2}]}));
        let live: Vec<State> = a.session_headlines_where("s2", |b| b != "b-work").map(|r| r.state).collect();
        assert!(!live.contains(&State::Working), "nor does its spinner");

        // Nor does it alert, however the settings would.
        let settings = crate::settings::Settings::default();
        let loud =
            crate::notify::decide_activity(&settings, State::Error, crate::notify::ActivityFocus::OutsideRex, false);
        assert!(loud.desktop || loud.sound.is_some(), "{loud:?}");
        let quiet = crate::notify::for_tab(loud.clone(), true);
        assert!(!quiet.in_app_toast && !quiet.desktop && quiet.sound.is_none());
        assert_eq!(crate::notify::for_tab(loud.clone(), false), loud);
        let osc = crate::notify::for_tab(
            crate::notify::decide_terminal(&settings, crate::notify::ActivityFocus::ReceivingWindow, false),
            true,
        );
        assert!(!osc.in_app_toast && !osc.desktop);
    }

    #[test]
    fn unread_stays_through_a_session_switch_and_a_reload_until_the_tab_is_chosen() {
        let dir = scratch("unread");
        let path = dir.join("attention.json");
        let mut s = Store::at(Some(path.clone()), "/run/a.sock");
        let mut hold = UnreadHold::default();
        // Marked while in front: being in front doesn't clear it.
        s.set_tab("s1", "w1", UNREAD);
        hold.hold("w1");
        hold.front(Some("w1"));
        assert!(!hold.clears("w1"));
        // Another session is shown, then the app restarts on it.
        hold.front(Some("x1"));
        s.wait_saved();
        let s = Store::persisted_at(&path, "/run/a.sock");
        assert_eq!(s.tab("s1", "w1"), UNREAD);
        assert_eq!(s.flagged_tabs("s1").filter(|(_, f)| f.unread).count(), 1, "the row of s1 says so");
        // Back in s1, w1 in front again is chosen, so it is looked at.
        let mut hold = UnreadHold::default();
        hold.front(Some("w1"));
        assert!(hold.clears("w1"));
        let _ = fs::remove_dir_all(&dir);
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rex-attention-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn what_was_seen_survives_a_restart_and_servers_and_sessions_keep_apart() {
        let dir = scratch("round-trip");
        let path = dir.join("rex-gui/attention.json");
        let mut here = Store::at(Some(path.clone()), "unix:///run/a.sock");
        let first = at(T1) - Duration::from_secs(3600);
        here.attached_at(first);
        here.see("s1", "b1", at(T1));
        here.see("s1", "b1", at(T1) - Duration::from_secs(5));
        let mut there = Store::at(Some(path.clone()), "https://far.example.ts.net");
        there.see("s1", "b1", at(T2));

        here.wait_saved();
        let again = Store::persisted_at(&path, "/run/a.sock");
        assert_eq!(again.seen("s1", "b1"), Some(at(T1)), "never moves back");
        assert_eq!(again.seen("s2", "b1"), Some(first), "only what came before the first attach");
        assert_eq!(Store::persisted_at(&path, "far.example.ts.net").seen("s1", "b1"), Some(at(T2)));
        let left: Vec<_> = fs::read_dir(path.parent().unwrap()).unwrap().flatten().map(|e| e.file_name()).collect();
        assert_eq!(left.len(), 2, "the record and its lock: {left:?}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn each_window_adds_to_what_the_file_holds() {
        let dir = scratch("two-windows");
        let path = dir.join("attention.json");
        let mut one = Store::at(Some(path.clone()), "/run/a.sock");
        let mut two = Store::at(Some(path.clone()), "/run/a.sock");
        one.see("s1", "b1", at(T1));
        two.see("s1", "b2", at(T2));
        two.wait_saved();
        let three = Store::persisted_at(&path, "/run/a.sock");
        assert_eq!((three.seen("s1", "b1"), three.seen("s1", "b2")), (Some(at(T1)), Some(at(T2))));
        assert_eq!(two.seen("s1", "b1"), Some(at(T1)), "a write takes up the other window's");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn attention_json_preserves_legacy_outcomes_and_flags_but_not_ambiguous_ongoing_times() {
        let legacy = json!({"servers": {"/run/a.sock": {
            "baseline": nanos(at(T1)),
            "sessions": {"s": {
                "terminals": {"old": {"seen": nanos(at(T2))}},
                "tabs": {"w": {"at": nanos(at(T2)), "muted": true}}
            }}
        }}});
        let mut block_wide = legacy.clone();
        let terminals = &mut block_wide["servers"]["/run/a.sock"]["sessions"]["s"]["terminals"];
        terminals["old"]["blocked_seen"] = json!(nanos(at(T3)));
        terminals["ambiguous"] = json!({"working_seen": nanos(at(T3))});
        let memory = Attention::parse(&block_wide);
        assert_eq!(memory.to_json(), legacy);

        let mut mixed = block_wide;
        let terminals = &mut mixed["servers"]["/run/a.sock"]["sessions"]["s"]["terminals"];
        terminals["old"]["ongoing"] = json!({"child": {"blocked_seen": "invalid", "working_seen": nanos(at(T3))}});
        let memory = Attention::parse(&mixed);
        let saved = memory.to_json();
        let terminals = &saved["servers"]["/run/a.sock"]["sessions"]["s"]["terminals"];
        assert_eq!(terminals["old"]["ongoing"], json!({"child": {"working_seen": nanos(at(T3))}}));
        assert_eq!(Attention::parse(&saved), memory);
    }

    #[test]
    fn ongoing_acknowledgements_survive_reload_without_using_the_outcome_baseline() {
        let dir = scratch("ongoing-reload");
        let path = dir.join("attention.json");
        let mut s = Store::at(Some(path.clone()), "unix:///run/a.sock");
        assert!(!path.exists(), "fresh reads must not establish a baseline");
        let blocked = OngoingSeen { blocked_seen: Some(at(T1)), working_seen: None };
        let working = OngoingSeen { blocked_seen: None, working_seen: Some(at(T2)) };
        s.attached_at(at(T3));
        s.see_ongoing([
            ("s", "b1", "", blocked),
            ("s", "b1", "job", working),
            ("s", "empty", "", OngoingSeen::default()),
        ]);

        s.wait_saved();
        let next = Store::persisted_at(&path, "/run/a.sock");
        assert_eq!(next.ongoing_seen("s", "b1", ""), blocked);
        assert_eq!(next.ongoing_seen("s", "b1", "job"), working);
        assert_eq!(next.ongoing_seen("s", "b1", "unknown"), OngoingSeen::default());
        assert_eq!(next.ongoing_seen("s", "b2", "job"), OngoingSeen::default());
        assert_eq!(next.ongoing_seen("other", "b1", ""), OngoingSeen::default());
        assert_eq!(next.seen("s", "b1"), Some(at(T3)), "outcome baseline still applies");
        let terminals = &next.memory.servers["/run/a.sock"].sessions["s"].terminals;
        assert!(!terminals.contains_key("empty"));
        let other = Store::persisted_at(&path, "/run/b.sock");
        assert_eq!(other.ongoing_seen("s", "b1", ""), OngoingSeen::default());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn ongoing_updates_merge_with_the_latest_file_without_reviving_old_flags() {
        let dir = scratch("ongoing-merge");
        let path = dir.join("attention.json");
        let open = || Store::at(Some(path.clone()), "/run/a.sock");
        let mut one = open();
        one.set_tab("s", "w", MUTED);
        let mut two = open();
        assert_eq!(two.tab("s", "w"), MUTED);

        one.see("s", "b", at(T1));
        one.see_ongoing([("s", "b", "job", OngoingSeen { blocked_seen: Some(at(T3)), working_seen: None })]);
        one.set_tab("s", "w", TabFlags::default());
        two.see_ongoing([("s", "b", "job", OngoingSeen { blocked_seen: Some(at(T1)), working_seen: Some(at(T2)) })]);

        one.wait_saved();
        for store in [two, Store::persisted_at(&path, "/run/a.sock")] {
            assert_eq!(
                store.ongoing_seen("s", "b", "job"),
                OngoingSeen { blocked_seen: Some(at(T3)), working_seen: Some(at(T2)) }
            );
            assert_eq!(store.seen("s", "b"), Some(at(T1)));
            assert_eq!(store.tab("s", "w"), TabFlags::default());
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn gone_sessions_and_terminals_are_forgotten() {
        let mut s = Store::at(None, "/run/a.sock");
        s.see("s1", "b1", at(T1));
        s.see("s1", "b2", at(T1));
        let blocked = OngoingSeen { blocked_seen: Some(at(T2)), working_seen: None };
        s.see_ongoing([
            ("s1", "b1", "", blocked),
            ("s1", "b2", "", blocked),
            ("s1", "b3", "job", blocked),
            ("s2", "b1", "", blocked),
        ]);
        assert_eq!(s.seen("s1", "b3"), None, "an ongoing watermark is not an outcome watermark");
        s.keep_sessions(&HashSet::from(["s1"]));
        assert_eq!(s.ongoing_seen("s2", "b1", ""), OngoingSeen::default());
        s.keep_terminals("s1", &HashSet::from(["b2"]));
        assert_eq!((s.seen("s1", "b1"), s.seen("s1", "b2")), (None, Some(at(T1))));
        assert_eq!(s.ongoing_seen("s1", "b1", ""), OngoingSeen::default());
        assert_eq!(s.ongoing_seen("s1", "b2", ""), blocked);
        assert_eq!(s.ongoing_seen("s1", "b3", "job"), OngoingSeen::default());
    }

    #[test]
    fn old_servers_and_the_longest_seen_past_the_cap_are_pruned() {
        let now = at(T3);
        let mut a = Attention::default();
        a.see_ongoing("old", "s1", "b1", "", OngoingSeen { blocked_seen: None, working_seen: Some(at(T1)) });
        a.servers.get_mut("old").unwrap().used = Some(now - UNUSED_KEPT - Duration::from_secs(1));
        a.see("new", "s1", "b1", at(T1));
        a.servers.get_mut("new").unwrap().used = Some(now);
        for i in 0..TERMINALS_KEPT + 3 {
            let block = format!("b{i:05}");
            let time = at(T1) + Duration::from_secs(i as u64 + 1);
            if i % 2 == 0 {
                a.see_ongoing("new", "s2", &block, "", OngoingSeen { blocked_seen: Some(time), working_seen: None });
            } else {
                a.see("new", "s2", &block, time);
            }
        }
        let mixed = format!("b{:05}", TERMINALS_KEPT + 2);
        a.see("new", "s2", &mixed, at(T1));
        a.prune(now);
        assert!(!a.servers.contains_key("old"));
        let new = &a.servers["new"];
        assert_eq!(new.sessions.values().map(|m| m.terminals.len()).sum::<usize>(), TERMINALS_KEPT);
        assert!(!new.sessions.contains_key("s1"), "the longest seen went first, and its empty session with it");
        assert!(!new.sessions["s2"].terminals.contains_key("b00000"));
        assert_eq!(new.sessions["s2"].terminals[&mixed].seen, Some(at(T1)), "its newer blocked time keeps it");
    }

    #[test]
    fn ongoing_records_past_the_cap_go_longest_seen_first() {
        let mut a = Attention::default();
        for i in 0..=ONGOING_RECORDS_KEPT {
            let seen = OngoingSeen { blocked_seen: Some(at(T1) + Duration::from_secs(i as u64)), working_seen: None };
            a.see_ongoing("srv", "s", "b", &format!("job-{i}"), seen);
        }
        a.prune(at(T1));
        let records = &a.servers["srv"].sessions["s"].terminals["b"].ongoing;
        assert_eq!(records.len(), ONGOING_RECORDS_KEPT);
        assert!(!records.contains_key("job-0") && records.contains_key("job-1"));
    }

    #[test]
    fn sidebar_cache_reuses_unchanged_file_and_sees_atomic_replacement() {
        let dir = scratch("sidebar-cache");
        let path = dir.join("attention.json");
        let mut cache = disk::MemoryCache::default();
        let mut writer = Store::at(Some(path.clone()), "/run/a.sock");
        writer.set_tab("s", "w", UNREAD);
        writer.wait_saved();
        let first = cache.refresh(&path).unwrap().unwrap();
        assert!(cache.refresh(&path).unwrap().is_none());
        assert_eq!(first.tab("/run/a.sock", "s", "w"), UNREAD);
        writer.set_tab("s", "w", MUTED);
        writer.wait_saved();
        let second = cache.refresh(&path).unwrap().unwrap();
        assert_eq!(second.tab("/run/a.sock", "s", "w"), MUTED);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn malformed_shapes_and_types_are_checked() {
        let dir = scratch("garbage");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("attention.json");
        for text in [
            "",
            "not json",
            "[1]",
            r#"{"servers": 3}"#,
            r#"{"servers": {"a": {"sessions": {"s": {"terminals": {"b": {"seen": "x"}}}}}}}"#,
        ] {
            fs::write(&path, text).unwrap();
            let result = disk::update_at(&path, |a| a.see("/run/a.sock", "s", "b", at(T1)));
            assert_eq!(result.unwrap_err().kind(), std::io::ErrorKind::InvalidData, "{text:?}");
            assert_eq!(fs::read_to_string(&path).unwrap(), text);
        }
        let _ = fs::remove_dir_all(&dir);
    }
}
