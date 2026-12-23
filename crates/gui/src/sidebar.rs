//! Sidebar hierarchy state: caches every session's tabs from `session.view`
//! snapshots and live `session_event` updates, and tracks in-memory session
//! collapse state.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    time::SystemTime,
};

use rex_core::{block_view::Interface, session, view::SessionView};
use serde_json::Value;

use crate::{
    activity::{Activity, Record, TabMark, TabStatus, clean_title_text},
    attention::TabFlags,
    block_view::{self, Presentation},
    settings::Settings,
};

/// One tab inside a session, cached for non-current sessions whose PTYs are
/// not attached to this window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CachedTab {
    pub id: String,
    /// Explicit window label, not the label of the focused block.
    pub label: Option<String>,
    pub focused_block_id: Option<String>,
    pub blocks: Vec<String>,
    /// How each pane is presented, decided when the row was read.
    pub interfaces: BTreeMap<String, Interface>,
    /// The labels the user gave its terminals, by block.
    pub labels: BTreeMap<String, String>,
    pub host_ids: BTreeMap<String, String>,
    titles: BTreeMap<String, String>,
}

impl CachedTab {
    pub fn name_after_handoff(&self, index: usize, activity: &Activity, prefer_generated: bool) -> String {
        self.label
            .as_deref()
            .and_then(clean_title_text)
            .or_else(|| {
                let block = self.focused_block_id.as_deref()?;
                if self.is_terminal(block) {
                    self.terminal_name(block, activity, prefer_generated)
                } else {
                    self.labels.get(block).cloned()
                }
            })
            .unwrap_or_else(|| format!("Tab {}", index + 1))
    }

    pub(crate) fn is_terminal(&self, block: &str) -> bool {
        self.interface(block).is_terminal()
    }

    /// A pane with no cached row follows the flavor rule, as a flavorless row does.
    pub(crate) fn interface(&self, block: &str) -> Interface {
        self.interfaces.get(block).cloned().unwrap_or_else(|| Interface::from_flavor(None))
    }

    pub(crate) fn title_target(&self) -> Option<&str> {
        let block = self.focused_block_id.as_deref()?;
        (self.is_terminal(block) && self.label.as_deref().is_none_or(|label| label.trim().is_empty())).then_some(block)
    }

    pub(crate) fn terminal_name(&self, block: &str, activity: &Activity, prefer_generated: bool) -> Option<String> {
        let titles = activity.titles(block);
        block_view::terminal_title(prefer_generated, self.labels.get(block).map(String::as_str), titles, || {
            titles.and_then(|t| t.mirror.clone()).or_else(|| self.titles.get(block).cloned())
        })
    }

    pub(crate) fn status(
        &self,
        activity: &Activity,
        settings: &Settings,
        flags: TabFlags,
        pending: Option<&Record>,
        seen: impl Fn(&str) -> Option<SystemTime>,
    ) -> TabStatus {
        activity.tab_status(settings, self.blocks.iter().map(String::as_str), flags, pending, |block, r| {
            r.is_unseen(seen(block))
        })
    }

    #[cfg(test)]
    pub fn display_name(&self, index: usize) -> String {
        custom_window_label(&self.id, self.label.as_deref())
            .or_else(|| self.labels.get(self.focused_block_id.as_deref()?).cloned())
            .unwrap_or_else(|| format!("Tab {}", index + 1))
    }
}

/// Loading lifecycle for one non-current session's tab list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionTabsState {
    Loading,
    Loaded { revision: u64, active_window_id: Option<String>, tabs: Vec<CachedTab> },
    Unavailable(String),
}

/// Returns a window's custom label, ignoring empty strings and Rex's
/// automatic `Window <tail>` placeholder.
pub fn custom_window_label(window_id: &str, raw_label: Option<&str>) -> Option<String> {
    let label = raw_label?.trim();
    if label.is_empty() || (window_id.len() >= 8 && label == format!("Window {}", &window_id[window_id.len() - 8..])) {
        return None;
    }
    Some(label.to_owned())
}

/// Extracts `(revision, active_window_id, tabs)` from an unwrapped `session.view`.
pub fn parse_view_tabs(view: &Value) -> (u64, Option<String>, Vec<CachedTab>) {
    let revision = view["revision"].as_u64().unwrap_or(0);
    let active_window_id = view["active_window_id"].as_str().filter(|s| !s.is_empty()).map(str::to_owned);
    let tabs = session::windows(view)
        .filter_map(|w| {
            let id = w["window_id"].as_str()?.to_owned();
            let focused_block_id = w["focused_block_id"].as_str().filter(|s| !s.is_empty()).map(str::to_owned);
            let label = if session::has_default_label(w) { None } else { w["label"].as_str().map(str::to_owned) };
            let blocks: Vec<String> =
                session::window_blocks(w).filter_map(|b| b["block_id"].as_str()).map(str::to_owned).collect();
            let labels = rex_core::view::Window::of(w)
                .blocks()
                .filter_map(|b| Some((b.id()?, session::block_label(b)?.trim())))
                .filter(|(_, l)| !l.is_empty())
                .map(|(id, label)| (id.to_owned(), label.to_owned()))
                .collect();
            let host_ids = rex_core::view::Window::of(w)
                .blocks()
                .filter_map(|b| Some((b.id()?.to_owned(), b.host()?.to_owned())))
                .collect();
            let interfaces = session::window_blocks(w)
                .filter_map(|b| Some((b["block_id"].as_str()?.to_owned(), Interface::of_row(b))))
                .collect();
            let titles = session::window_blocks(w)
                .filter_map(|b| Some((b["block_id"].as_str()?.to_owned(), clean_title_text(b["title"].as_str()?)?)))
                .collect();
            Some(CachedTab { id, label, focused_block_id, blocks, labels, host_ids, interfaces, titles })
        })
        .collect();
    (revision, active_window_id, tabs)
}

/// Matches `query` against a tab's display name first, falling back to
/// `"{session_name} {tab_name}"`. Returns character indices into `tab_name`
/// for highlighting when matched.
pub fn match_tab(query: &str, session_name: &str, tab_name: &str) -> Option<Vec<usize>> {
    let q = query.trim();
    if q.is_empty() {
        return Some(Vec::new());
    }
    if let Some(m) = crate::fuzzy::score(q, tab_name) {
        return Some(m.positions);
    }
    let combined = format!("{session_name} {tab_name}");
    let m = crate::fuzzy::score(q, &combined)?;
    let prefix_chars = session_name.chars().count() + 1;
    let tab_chars = tab_name.chars().count();
    let positions =
        m.positions.into_iter().filter_map(|p| p.checked_sub(prefix_chars).filter(|&tp| tp < tab_chars)).collect();
    Some(positions)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SidebarTabInput {
    pub window_id: String,
    pub index: usize,
    pub name: String,
    pub is_active: bool,
    pub icons: Vec<Option<TabMark>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SidebarSessionTabs {
    Loaded(Vec<SidebarTabInput>),
    Loading,
    Unavailable(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SidebarSessionInput {
    pub id: String,
    pub name: String,
    pub current: bool,
    pub leaving: bool,
    pub status: SidebarSessionTabs,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MatchedTab {
    pub session_id: String,
    pub tab: SidebarTabInput,
    pub match_positions: Vec<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FilteredSessionStatus {
    Collapsed,
    Loaded(Vec<MatchedTab>),
    Loading,
    Unavailable(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FilteredSession {
    pub id: String,
    pub name: String,
    pub current: bool,
    pub leaving: bool,
    pub collapsed: bool,
    pub status: FilteredSessionStatus,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SidebarTree {
    pub filtering: bool,
    pub sessions: Vec<FilteredSession>,
    pub navigable: Vec<(String, String)>,
    pub loading_sessions: usize,
    pub unavailable_sessions: usize,
}

/// Which hosts the sidebar lists. The choice belongs to the window.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum HostFilter {
    #[default]
    All,
    Online,
    Only(BTreeSet<String>),
}

impl HostFilter {
    pub fn is_all(&self) -> bool {
        matches!(self, Self::All)
    }

    /// Whether `canonical` is listed under this choice; the shown host is
    /// added by the sidebar separately, so it stays listed whatever this says.
    pub fn lists(&self, canonical: &str, online: bool) -> bool {
        match self {
            Self::All => true,
            Self::Online => online,
            Self::Only(hosts) => hosts.contains(canonical),
        }
    }
}

/// Per-window in-memory state for the sidebar tree and cached session views.
#[derive(Debug, Default)]
pub struct SidebarState {
    tabs: HashMap<String, SessionTabsState>,
    fresh_host_views: HashSet<String>,
    collapsed: HashSet<String>,
    /// Hosts whose sessions the window folds away, by canonical address.
    collapsed_hosts: HashSet<String>,
    host_filter: HostFilter,
    refresh_in_flight: HashSet<String>,
    refresh_needed: HashMap<String, u64>,
    tab_transfer_floors: rex_core::view::Announced,
    epoch: u64,
    filter_query: String,
    pub filter_focused: bool,
    filter_selected: usize,
    scroll_to_selected: bool,
}

impl SidebarState {
    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    pub fn tabs_of(&self, session_id: &str) -> Option<&SessionTabsState> {
        self.tabs.get(session_id)
    }

    pub(crate) fn cached_tab(&self, session: &str, window: &str) -> Option<&CachedTab> {
        let SessionTabsState::Loaded { tabs, .. } = self.tabs.get(session)? else { return None };
        tabs.iter().find(|tab| tab.id == window)
    }

    pub(crate) fn take_tabs(&mut self) -> HashMap<String, SessionTabsState> {
        self.fresh_host_views.clear();
        std::mem::take(&mut self.tabs)
    }

    pub(crate) fn replace_tabs(&mut self, tabs: HashMap<String, SessionTabsState>) {
        self.tabs = tabs;
        self.fresh_host_views.clear();
    }

    pub(crate) fn has_fresh_host_rows(&self, session: &str) -> bool {
        self.fresh_host_views.contains(session)
    }

    pub(crate) fn cached_pane_hosts_demanded(&self, shown: &str) -> bool {
        self.fresh_host_views.iter().filter(|id| id.as_str() != shown).any(|id| {
            matches!(self.tabs.get(id), Some(SessionTabsState::Loaded { tabs, .. }) if tabs.iter().any(|tab| !tab.host_ids.is_empty()))
        })
    }

    pub fn tab_count(&self, session_id: &str) -> Option<usize> {
        match self.tabs.get(session_id) {
            Some(SessionTabsState::Loaded { tabs, .. }) => Some(tabs.len()),
            _ => None,
        }
    }

    pub fn mark_loading(&mut self, sessions: &[String]) {
        for id in sessions {
            self.tabs.entry(id.clone()).or_insert(SessionTabsState::Loading);
        }
    }

    pub(crate) fn note_tab_transfer(&mut self, session: &str, revision: u64) {
        self.tab_transfer_floors.note(session, revision);
    }

    pub(crate) fn older_than_tab_transfer(&self, session: &str, revision: u64) -> bool {
        self.tab_transfer_floors.newer_than(session, revision)
    }

    /// Whether the listed tabs were read before the last confirmed move into or out of the session.
    pub(crate) fn tabs_older_than_transfer(&self, session: &str) -> bool {
        matches!(self.tabs.get(session), Some(SessionTabsState::Loaded { revision, .. })
            if self.older_than_tab_transfer(session, *revision))
    }

    /// Whether the list is still old and no read of it is under way, as after a failed one.
    pub(crate) fn needs_read_after_transfer(&self, session: &str) -> bool {
        self.tabs_older_than_transfer(session) && !self.refresh_in_flight.contains(session)
    }

    pub(crate) fn reset_tab_transfer_floors(&mut self) {
        self.tab_transfer_floors = Default::default();
    }

    /// Snapshots an authoritative `session.view` (such as the outgoing current
    /// session before switching away) into the cache.
    pub fn snapshot_view(&mut self, session_id: &str, view: &Value, current: bool) {
        if session_id.is_empty()
            || !view.is_object()
            || self.older_than_tab_transfer(session_id, SessionView::of(view).revision())
        {
            return;
        }
        self.store_view(session_id, view, current);
        self.refresh_needed.remove(session_id);
    }

    /// A read made independently of the sidebar's refresh queue must not
    /// satisfy or clear that queue's pending refresh.
    pub(crate) fn cache_view(&mut self, session_id: &str, view: &Value) -> u64 {
        self.store_view(session_id, view, true)
    }

    fn store_view(&mut self, session_id: &str, view: &Value, current: bool) -> u64 {
        let revision = SessionView::of(view).revision();
        if self.older_than_tab_transfer(session_id, revision) {
            return revision;
        }
        let (revision, active_window_id, tabs) = parse_view_tabs(view);
        if !matches!(self.tabs.get(session_id), Some(SessionTabsState::Loaded { revision: prev, .. }) if revision < *prev)
        {
            self.tabs.insert(session_id.to_owned(), SessionTabsState::Loaded { revision, active_window_id, tabs });
            if current {
                self.fresh_host_views.insert(session_id.to_owned());
            } else {
                self.fresh_host_views.remove(session_id);
            }
        }
        revision
    }

    pub fn clear_refresh_needed(&mut self, session_id: &str) {
        self.refresh_needed.remove(session_id);
    }

    /// Requests a `session.view` refresh for `session_id` at or above
    /// `min_revision` (`u64::MAX` forces an unconditional refresh).
    ///
    /// Returns `true` when the caller should spawn a single `session.view`
    /// request now. At most one refresh is kept in flight per session; further
    /// triggers while one is running are coalesced into a single follow-up.
    pub fn schedule_refresh(&mut self, session_id: &str, min_revision: u64) -> bool {
        if session_id.is_empty() {
            return false;
        }
        if min_revision != u64::MAX
            && matches!(
                self.tabs.get(session_id),
                Some(SessionTabsState::Loaded { revision, .. }) if *revision >= min_revision
            )
        {
            return false;
        }
        if self.refresh_in_flight.contains(session_id) {
            self.refresh_needed
                .entry(session_id.to_owned())
                .and_modify(|rev| *rev = (*rev).max(min_revision))
                .or_insert(min_revision);
            return false;
        }
        self.refresh_in_flight.insert(session_id.to_owned());
        self.refresh_needed.remove(session_id);
        self.tabs.entry(session_id.to_owned()).or_insert(SessionTabsState::Loading);
        true
    }

    pub fn prepare_retry(&mut self, session_id: &str) {
        if matches!(self.tabs.get(session_id), None | Some(SessionTabsState::Unavailable(_))) {
            self.tabs.insert(session_id.to_owned(), SessionTabsState::Loading);
        }
    }

    /// Applies the result of a `session.view` call from `epoch`. Returns `true`
    /// if a coalesced follow-up `session.view` should be spawned for a newer
    /// revision observed while this request was in flight.
    pub fn apply_view_result(
        &mut self,
        epoch: u64,
        session_id: &str,
        from_refresh: bool,
        result: Result<&Value, &str>,
    ) -> bool {
        if epoch != self.epoch {
            return false;
        }
        if from_refresh {
            self.refresh_in_flight.remove(session_id);
        }
        match result {
            Ok(view) => {
                let revision = self.cache_view(session_id, view);
                // An initial hydration read does not own a queued refresh.
                if !from_refresh {
                    return false;
                }
                let pending = self.refresh_needed.remove(session_id);
                pending.is_some_and(|target| target == u64::MAX || target > revision)
                    && self.refresh_in_flight.insert(session_id.to_owned())
            }
            Err(err) => {
                if !from_refresh && self.refresh_in_flight.contains(session_id) {
                    return false;
                }
                // A newer revision can be acknowledged while this older read
                // is in flight. Its queued refresh still needs to run.
                if self.refresh_needed.remove(session_id).is_some()
                    && self.refresh_in_flight.insert(session_id.to_owned())
                {
                    return true;
                }
                if !matches!(self.tabs.get(session_id), Some(SessionTabsState::Loaded { .. })) {
                    self.tabs.insert(session_id.to_owned(), SessionTabsState::Unavailable(err.to_owned()));
                }
                false
            }
        }
    }

    /// Applies an immediate optimistic update from another session's
    /// `session_event`, returning `Some(revision)` when a coalesced
    /// `session.view` refresh should also be scheduled.
    pub fn apply_other_session_event(&mut self, session_id: &str, ev: &Value) -> Option<u64> {
        let p = &ev["payload"];
        match ev["type"].as_str() {
            Some("window_label_changed") => {
                if let Some(wid) = p["window_id"].as_str()
                    && let Some(SessionTabsState::Loaded { tabs, .. }) = self.tabs.get_mut(session_id)
                    && let Some(tab) = tabs.iter_mut().find(|t| t.id == wid)
                {
                    tab.label = custom_window_label(wid, p["label"].as_str());
                }
                None
            }
            Some("active_window_changed") => {
                if let Some(wid) = p["window_id"].as_str()
                    && let Some(SessionTabsState::Loaded { active_window_id, .. }) = self.tabs.get_mut(session_id)
                {
                    *active_window_id = (!wid.is_empty()).then(|| wid.to_owned());
                }
                None
            }
            Some("window_closed") => {
                if let Some(wid) = p["window_id"].as_str()
                    && let Some(SessionTabsState::Loaded { active_window_id, tabs, .. }) = self.tabs.get_mut(session_id)
                {
                    tabs.retain(|t| t.id != wid);
                    if active_window_id.as_deref() == Some(wid) {
                        *active_window_id = None;
                    }
                }
                None
            }
            Some("window_created") => {
                if let Some(wid) = p["window_id"].as_str()
                    && !wid.is_empty()
                    && let Some(SessionTabsState::Loaded { tabs, .. }) = self.tabs.get_mut(session_id)
                    && !tabs.iter().any(|t| t.id == wid)
                {
                    // The event names only the focused pane; the refresh that
                    // `session_view_changed` brings lists the rest.
                    let focused_block_id = p["focused_block_id"].as_str().filter(|s| !s.is_empty()).map(str::to_owned);
                    tabs.push(CachedTab {
                        id: wid.to_owned(),
                        label: custom_window_label(wid, p["label"].as_str()),
                        blocks: focused_block_id.iter().cloned().collect(),
                        focused_block_id,
                        labels: BTreeMap::new(),
                        host_ids: BTreeMap::new(),
                        interfaces: BTreeMap::new(),
                        titles: BTreeMap::new(),
                    });
                }
                None
            }
            Some("session_view_changed") => Some(p["revision"].as_u64().unwrap_or(u64::MAX)),
            _ => None,
        }
    }

    /// Invalidates in-flight fetches across a reconnect while preserving loaded
    /// previews and user collapse state.
    pub fn on_reconnect(&mut self) -> u64 {
        self.epoch += 1;
        self.fresh_host_views.clear();
        self.refresh_in_flight.clear();
        self.refresh_needed.clear();
        self.epoch
    }

    pub fn block_presentation(&self, block: &str, activity: &Activity, settings: &Settings) -> Option<Presentation> {
        self.tabs.values().find_map(|state| {
            let SessionTabsState::Loaded { tabs, .. } = state else { return None };
            let tab = tabs.iter().find(|t| t.blocks.iter().any(|b| b == block))?;
            let title = if tab.is_terminal(block) {
                tab.terminal_name(block, activity, settings.prefer_generated)
            } else {
                tab.labels.get(block).cloned()
            };
            Some(block_view::interface_presentation(&tab.interface(block), title.as_deref()))
        })
    }

    pub fn forget_session(&mut self, session_id: &str) {
        self.tab_transfer_floors.forget(session_id);
        self.fresh_host_views.remove(session_id);
        self.tabs.remove(session_id);
        self.collapsed.remove(session_id);
        self.refresh_in_flight.remove(session_id);
        self.refresh_needed.remove(session_id);
    }

    pub fn retain_sessions(&mut self, live: &HashSet<String>, current: &str) {
        let keep = |id: &String| id == current || live.contains(id);
        self.tabs.retain(|id, _| keep(id));
        self.fresh_host_views.retain(keep);
        self.collapsed.retain(keep);
        self.refresh_in_flight.retain(keep);
        self.refresh_needed.retain(|id, _| keep(id));
    }

    pub fn is_collapsed(&self, session_id: &str) -> bool {
        self.collapsed.contains(session_id)
    }

    /// Toggles `session_id` and returns whether it is now collapsed.
    pub fn toggle_collapsed(&mut self, session_id: &str) -> bool {
        if self.collapsed.remove(session_id) {
            false
        } else {
            self.collapsed.insert(session_id.to_owned());
            true
        }
    }

    pub fn collapse(&mut self, session_id: &str) -> bool {
        if session_id.is_empty() {
            return false;
        }
        self.collapsed.insert(session_id.to_owned())
    }

    pub fn expand(&mut self, session_id: &str) -> bool {
        self.collapsed.remove(session_id)
    }

    pub fn host_filter(&self) -> &HostFilter {
        &self.host_filter
    }

    pub fn set_host_filter(&mut self, filter: HostFilter) {
        self.host_filter = filter;
    }

    pub fn is_host_collapsed(&self, canonical: &str) -> bool {
        self.collapsed_hosts.contains(canonical)
    }

    /// Toggles `canonical` and returns whether that host is now collapsed.
    pub fn toggle_host_collapsed(&mut self, canonical: &str) -> bool {
        if self.collapsed_hosts.remove(canonical) {
            false
        } else {
            self.collapsed_hosts.insert(canonical.to_owned());
            true
        }
    }

    pub fn collapse_others<'a>(&mut self, keep_id: &str, all_ids: impl IntoIterator<Item = &'a str>) {
        self.collapsed.remove(keep_id);
        for id in all_ids {
            if id != keep_id {
                self.collapsed.insert(id.to_owned());
            }
        }
    }

    pub fn filter_query(&self) -> &str {
        &self.filter_query
    }

    pub fn is_filtering(&self) -> bool {
        !self.filter_query.trim().is_empty()
    }

    pub fn set_filter_query(&mut self, query: String) {
        self.filter_query = query;
        self.filter_selected = 0;
        self.scroll_to_selected = true;
    }

    pub fn clear_filter(&mut self) {
        self.filter_query.clear();
        self.filter_selected = 0;
        self.scroll_to_selected = false;
    }

    /// The filter and which hosts are folded belong to the window, not to the
    /// host supplying the rows.
    pub fn swap_filter(&mut self, other: &mut Self) {
        std::mem::swap(&mut self.filter_query, &mut other.filter_query);
        std::mem::swap(&mut self.filter_focused, &mut other.filter_focused);
        std::mem::swap(&mut self.filter_selected, &mut other.filter_selected);
        std::mem::swap(&mut self.scroll_to_selected, &mut other.scroll_to_selected);
        std::mem::swap(&mut self.collapsed_hosts, &mut other.collapsed_hosts);
        std::mem::swap(&mut self.host_filter, &mut other.host_filter);
    }

    pub fn clamped_selection(&self, count: usize) -> Option<usize> {
        (count > 0).then(|| self.filter_selected.min(count - 1))
    }

    pub fn move_selection(&mut self, by: isize, count: usize) {
        if count == 0 {
            self.filter_selected = 0;
            return;
        }
        let current = self.filter_selected.min(count - 1) as isize;
        self.select_filter_index((current + by).rem_euclid(count as isize) as usize);
    }

    pub fn select_filter_index(&mut self, index: usize) {
        self.filter_selected = index;
        self.scroll_to_selected = true;
    }

    pub fn take_scroll_to_selected(&mut self) -> bool {
        std::mem::take(&mut self.scroll_to_selected)
    }

    /// Builds the displayed session/tab hierarchy from `inputs` and the
    /// current filter query without mutating `collapsed`.
    pub fn build_tree(&self, inputs: &[SidebarSessionInput]) -> SidebarTree {
        self.build_tree_for(inputs, Some(self))
    }

    /// Uses the window's filter with another host's session collapse state.
    pub fn build_tree_for(&self, inputs: &[SidebarSessionInput], host_state: Option<&SidebarState>) -> SidebarTree {
        let query = self.filter_query.trim();
        let filtering = self.is_filtering();
        let mut sessions = Vec::new();
        let mut navigable = Vec::new();
        let mut loading_sessions = 0;
        let mut unavailable_sessions = 0;

        for input in inputs {
            if filtering {
                if input.leaving {
                    continue;
                }
                match &input.status {
                    SidebarSessionTabs::Loading => loading_sessions += 1,
                    SidebarSessionTabs::Unavailable(_) => unavailable_sessions += 1,
                    SidebarSessionTabs::Loaded(tabs) => {
                        let matched: Vec<MatchedTab> = tabs
                            .iter()
                            .filter_map(|tab| {
                                let match_positions = match_tab(query, &input.name, &tab.name)?;
                                Some(MatchedTab { session_id: input.id.clone(), tab: tab.clone(), match_positions })
                            })
                            .collect();
                        if !matched.is_empty() {
                            for m in &matched {
                                navigable.push((input.id.clone(), m.tab.window_id.clone()));
                            }
                            sessions.push(FilteredSession {
                                id: input.id.clone(),
                                name: input.name.clone(),
                                current: input.current,
                                leaving: false,
                                collapsed: false,
                                status: FilteredSessionStatus::Loaded(matched),
                            });
                        }
                    }
                }
            } else {
                let collapsed = !input.leaving && host_state.is_some_and(|host| host.is_collapsed(&input.id));
                let status = if input.leaving || collapsed {
                    FilteredSessionStatus::Collapsed
                } else {
                    let status = open_status(input);
                    if let FilteredSessionStatus::Loaded(tabs) = &status {
                        navigable.extend(tabs.iter().map(|m| (input.id.clone(), m.tab.window_id.clone())));
                    }
                    status
                };
                sessions.push(FilteredSession {
                    id: input.id.clone(),
                    name: input.name.clone(),
                    current: input.current,
                    leaving: input.leaving,
                    collapsed,
                    status,
                });
            }
        }

        SidebarTree { filtering, sessions, navigable, loading_sessions, unavailable_sessions }
    }
}

/// What a session shows under its row while it is open, unfiltered. A
/// collapsed session folding away still draws these as they shrink out.
pub fn open_status(input: &SidebarSessionInput) -> FilteredSessionStatus {
    match &input.status {
        SidebarSessionTabs::Loaded(tabs) => FilteredSessionStatus::Loaded(
            tabs.iter()
                .map(|tab| MatchedTab { session_id: input.id.clone(), tab: tab.clone(), match_positions: Vec::new() })
                .collect(),
        ),
        SidebarSessionTabs::Loading => FilteredSessionStatus::Loading,
        SidebarSessionTabs::Unavailable(err) => FilteredSessionStatus::Unavailable(err.clone()),
    }
}

#[cfg(test)]
mod tests;
