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
mod tests;
