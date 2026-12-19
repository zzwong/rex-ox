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
            let interfaces = session::window_blocks(w)
                .filter_map(|b| Some((b["block_id"].as_str()?.to_owned(), Interface::of_row(b))))
                .collect();
            let titles = session::window_blocks(w)
                .filter_map(|b| Some((b["block_id"].as_str()?.to_owned(), clean_title_text(b["title"].as_str()?)?)))
                .collect();
            Some(CachedTab { id, label, focused_block_id, blocks, labels, interfaces, titles })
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
        std::mem::take(&mut self.tabs)
    }

    pub(crate) fn replace_tabs(&mut self, tabs: HashMap<String, SessionTabsState>) {
        self.tabs = tabs;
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

    pub(crate) fn reset_tab_transfer_floors(&mut self) {
        self.tab_transfer_floors = Default::default();
    }

    /// Snapshots an authoritative `session.view` (such as the outgoing current
    /// session before switching away) into the cache.
    pub fn snapshot_view(&mut self, session_id: &str, view: &Value) {
        if session_id.is_empty()
            || !view.is_object()
            || self.older_than_tab_transfer(session_id, SessionView::of(view).revision())
        {
            return;
        }
        self.cache_view(session_id, view);
        self.refresh_needed.remove(session_id);
    }

    /// A read made independently of the sidebar's refresh queue must not
    /// satisfy or clear that queue's pending refresh.
    pub(crate) fn cache_view(&mut self, session_id: &str, view: &Value) -> u64 {
        let revision = SessionView::of(view).revision();
        if self.older_than_tab_transfer(session_id, revision) {
            return revision;
        }
        let (revision, active_window_id, tabs) = parse_view_tabs(view);
        if !matches!(self.tabs.get(session_id), Some(SessionTabsState::Loaded { revision: prev, .. }) if revision < *prev)
        {
            self.tabs.insert(session_id.to_owned(), SessionTabsState::Loaded { revision, active_window_id, tabs });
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
        self.tabs.remove(session_id);
        self.collapsed.remove(session_id);
        self.refresh_in_flight.remove(session_id);
        self.refresh_needed.remove(session_id);
    }

    pub fn retain_sessions(&mut self, live: &HashSet<String>, current: &str) {
        let keep = |id: &String| id == current || live.contains(id);
        self.tabs.retain(|id, _| keep(id));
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
mod tests {
    use serde_json::json;

    use super::*;

    fn sample_view(rev: u64, active: &str, windows: Value) -> Value {
        json!({
            "revision": rev,
            "active_window_id": active,
            "windows": windows,
        })
    }

    #[test]
    fn a_cached_tab_decides_each_pane_from_its_row() {
        use rex_core::block_view::View;
        let view = sample_view(
            1,
            "w",
            json!([{"window_id": "w", "layers": [{"blocks": [
                {"block_id": "new", "flavor": "org.example.pane", "ui": ["example-canvas", "terminal"]},
                {"block_id": "shell", "flavor": "com.superlogical.terminal.shell"},
                {"block_id": "canvas", "flavor": "org.example.canvas", "ui": ["example-canvas"]},
                {"block_id": "welcome", "flavor": "com.superlogical.onboarding.onboarding"},
            ]}]}]),
        );
        for (revision, terminals) in [(47, ["new"]), (41, ["shell"])] {
            let mut view = view.clone();
            rex_core::block_view::stamp_rows(&mut view, revision);
            let tab = parse_view_tabs(&view).2.remove(0);
            let found: Vec<_> =
                ["new", "shell", "canvas", "welcome"].into_iter().filter(|b| tab.is_terminal(b)).collect();
            assert_eq!(found, terminals, "r{revision}");
            assert_eq!(tab.interface("welcome").view(), View::Onboarding);
            let text = tab.interface("canvas").presentation(None).placeholder.unwrap();
            assert_eq!(text.contains("It offers the interface example-canvas."), revision == 47, "{text}");
        }
    }

    #[test]
    fn a_cached_tab_ignores_host_drag_and_drop() {
        let rows = |members: bool| {
            let mut rows = json!([
                {"block_id": "far", "flavor": "com.superlogical.terminal.shell", "ui": ["terminal"]},
                {"block_id": "browser", "flavor": "com.superlogical.fs.browser", "ui": ["terminal"]},
            ]);
            if members {
                rows[0]["host"] = json!("host:00000000-0000-4000-8000-000000000001");
                rows[0]["drop"] = json!(["file", "directory"]);
                rows[1]["drag"] = json!(true);
                rows[1]["drop"] = json!(["file", "directory"]);
            }
            let mut view = sample_view(1, "w", json!([{"window_id": "w", "layers": [{"blocks": rows}]}]));
            rex_core::block_view::stamp_rows(&mut view, 52);
            parse_view_tabs(&view).2.remove(0)
        };
        let (plain, marked) = (rows(false), rows(true));
        for id in ["far", "browser"] {
            assert!(marked.is_terminal(id), "{id}");
            assert_eq!(marked.interface(id), plain.interface(id));
        }
    }

    #[test]
    fn a_cached_tab_uses_only_its_own_blocks_for_status() {
        use crate::activity::TabStatusMark;
        let view = sample_view(
            1,
            "work",
            json!([
                {"window_id": "work", "layers": [{"blocks": [{"block_id": "b1"}]}]},
                {"window_id": "done", "layers": [{"blocks": [{"block_id": "b2"}]}]}
            ]),
        );
        let mut sidebar = SidebarState::default();
        sidebar.snapshot_view("other-session", &view);
        let mut activity = Activity::default();
        activity.load("other-session", "b1", &json!({"records": [{"state": "working", "progress": 70}]}));
        activity.load("other-session", "b2", &json!({"records": [{"state": "done"}]}));
        let settings = Settings::default();
        let flags = TabFlags { muted: true, unread: false };
        let mark = |id| {
            sidebar.cached_tab("other-session", id).unwrap().status(&activity, &settings, flags, None, |_| None).mark
        };
        assert_eq!(mark("work"), Some(TabStatusMark::Progress(70)));
        assert_eq!(mark("done"), Some(TabStatusMark::Done));
        assert!(sidebar.cached_tab("current-session", "done").is_none());
    }

    #[test]
    fn parse_view_tabs_uses_window_label_then_focused_block_then_ordinal() {
        let view = sample_view(
            4,
            "w2",
            json!([
                {
                    "window_id": "window:11111111-2222-3333-4444-aaaabbbbcccc",
                    "label": "server",
                    "focused_block_id": "block:b1",
                    "layers": [{"kind": "tiled", "blocks": [{"block_id": "block:b1", "label": "pane-name"}]}]
                },
                {
                    "window_id": "window:11111111-2222-3333-4444-ddddeeeeffff",
                    "label": "Window eeeeffff",
                    "focused_block_id": "block:b2",
                    "layers": [{"kind": "tiled", "blocks": [{"block_id": "block:b2", "label": "logs"}]}]
                },
                {
                    "window_id": "window:11111111-2222-3333-4444-000011112222",
                    "label": "Window 11112222",
                    "focused_block_id": "block:00000000aaaa1111",
                    "layers": [{"kind": "tiled", "blocks": [{
                        "block_id": "block:00000000aaaa1111",
                        "label": "Block aaaa1111",
                        "flavor": "com.superlogical.terminal.shell"
                    }]}]
                }
            ]),
        );
        let (rev, active, tabs) = parse_view_tabs(&view);
        assert_eq!(rev, 4);
        assert_eq!(active.as_deref(), Some("w2"));
        assert_eq!(tabs.len(), 3);
        assert_eq!(tabs[0].display_name(0), "server");
        assert_eq!(tabs[1].display_name(1), "logs");
        assert_eq!(tabs[2].display_name(2), "Tab 3");
        assert_eq!(tabs[0].blocks, vec!["block:b1".to_owned()]);
        assert_eq!(tabs[0].labels.get("block:b1").map(String::as_str), Some("pane-name"));
        assert!(tabs[2].labels.is_empty(), "Rex's own label for a block is no name");
    }

    #[test]
    fn refresh_coalesces_to_one_in_flight_and_one_follow_up() {
        let mut s = SidebarState::default();
        let e = s.epoch();
        assert!(s.schedule_refresh("s1", 2));
        assert_eq!(s.tabs_of("s1"), Some(&SessionTabsState::Loading));

        // Multiple newer revisions while in flight collapse into a single follow-up.
        assert!(!s.schedule_refresh("s1", 3));
        assert!(!s.schedule_refresh("s1", 5));

        let v2 = sample_view(2, "w1", json!([{"window_id": "w1", "label": "one"}]));
        assert!(s.apply_view_result(e, "s1", true, Ok(&v2)));

        // Follow-up is now in flight; another older revision skips scheduling.
        assert!(!s.schedule_refresh("s1", 4));

        let v5 = sample_view(5, "w1", json!([{"window_id": "w1", "label": "five"}]));
        assert!(!s.apply_view_result(e, "s1", true, Ok(&v5)));

        // Already at rev 5 -> rev 5 skips without spawning.
        assert!(!s.schedule_refresh("s1", 5));
        assert!(s.schedule_refresh("s1", 6));
    }

    #[test]
    fn a_failed_read_does_not_swallow_a_confirmed_transfers_refresh() {
        let mut state = SidebarState::default();
        let epoch = state.epoch();
        assert!(state.schedule_refresh("s", 2));
        state.note_tab_transfer("s", 4);
        assert!(!state.schedule_refresh("s", 4));
        assert!(!state.apply_view_result(epoch, "s", false, Err("older hydration failed")));
        assert!(!state.apply_view_result(epoch, "s", false, Ok(&json!({"revision": 4, "windows": []}))));
        assert!(state.apply_view_result(epoch, "s", true, Err("older refresh failed")));
        assert!(!state.apply_view_result(epoch, "s", true, Err("follow-up failed")), "no retry loop");
    }

    #[test]
    fn independent_view_keeps_a_queued_refresh_and_ignores_an_older_order() {
        let mut state = SidebarState::default();
        assert!(state.schedule_refresh("s", 2));
        assert!(!state.schedule_refresh("s", 4));
        let v3 = sample_view(3, "b", json!([{"window_id": "b"}, {"window_id": "a"}]));
        let v2 = sample_view(2, "a", json!([{"window_id": "a"}, {"window_id": "b"}]));
        state.cache_view("s", &v3);
        assert!(state.apply_view_result(state.epoch(), "s", true, Ok(&v2)));
        let Some(SessionTabsState::Loaded { revision, tabs, .. }) = state.tabs_of("s") else {
            panic!("the newer order should be cached");
        };
        assert_eq!(*revision, 3);
        assert_eq!(tabs[0].id, "b");
    }

    #[test]
    fn reconnect_bumps_epoch_ignores_stale_results_and_keeps_collapsed() {
        let mut s = SidebarState::default();
        s.collapse("s1");
        let e0 = s.epoch();
        assert!(s.schedule_refresh("s1", u64::MAX));

        let e1 = s.on_reconnect();
        assert_ne!(e0, e1);
        assert!(s.is_collapsed("s1"));

        let stale = sample_view(1, "w1", json!([{"window_id": "w1", "label": "old"}]));
        assert!(!s.apply_view_result(e0, "s1", true, Ok(&stale)));
        assert_ne!(
            s.tabs_of("s1"),
            Some(&SessionTabsState::Loaded {
                revision: 1,
                active_window_id: Some("w1".into()),
                tabs: vec![CachedTab {
                    id: "w1".into(),
                    label: Some("old".into()),
                    focused_block_id: None,
                    blocks: Vec::new(),
                    labels: BTreeMap::new(),
                    interfaces: BTreeMap::new(),
                    titles: BTreeMap::new(),
                }]
            })
        );

        let fresh = sample_view(2, "w1", json!([{"window_id": "w1", "label": "fresh"}]));
        assert!(!s.apply_view_result(e1, "s1", false, Ok(&fresh)));
        assert_eq!(s.tab_count("s1"), Some(1));
    }

    #[test]
    fn unavailable_preserved_until_retry_and_loaded_survives_errors() {
        let mut s = SidebarState::default();
        let e = s.epoch();
        s.mark_loading(&["s1".into(), "s2".into()]);

        assert!(!s.apply_view_result(e, "s1", false, Err("boom")));
        assert_eq!(s.tabs_of("s1"), Some(&SessionTabsState::Unavailable("boom".into())));

        s.prepare_retry("s1");
        assert_eq!(s.tabs_of("s1"), Some(&SessionTabsState::Loading));

        let v = sample_view(3, "w1", json!([{"window_id": "w1", "label": "ok"}]));
        assert!(!s.apply_view_result(e, "s2", false, Ok(&v)));
        assert!(!s.apply_view_result(e, "s2", true, Err("transient")));
        assert_eq!(s.tab_count("s2"), Some(1));

        // Lower revision does not regress loaded state.
        let older = sample_view(2, "w1", json!([]));
        assert!(!s.apply_view_result(e, "s2", true, Ok(&older)));
        assert_eq!(s.tab_count("s2"), Some(1));
    }

    #[test]
    fn other_session_events_update_cached_tabs_immediately() {
        let mut s = SidebarState::default();
        let e = s.epoch();
        let v = sample_view(1, "w1", json!([{"window_id": "w1", "label": "one"}]));
        s.apply_view_result(e, "s1", false, Ok(&v));

        assert_eq!(
            s.apply_other_session_event(
                "s1",
                &json!({"type": "window_created", "payload": {"window_id": "w2", "label": "two", "focused_block_id": "b2"}})
            ),
            None
        );
        assert_eq!(s.tab_count("s1"), Some(2));
        let Some(SessionTabsState::Loaded { tabs, .. }) = s.tabs_of("s1") else { panic!("expected loaded") };
        assert_eq!(tabs[1].blocks, vec!["b2".to_owned()], "a new tab's icons come from its focused pane");

        assert_eq!(
            s.apply_other_session_event(
                "s1",
                &json!({"type": "window_label_changed", "payload": {"window_id": "w2", "label": "logs"}})
            ),
            None
        );
        assert_eq!(
            s.apply_other_session_event(
                "s1",
                &json!({"type": "active_window_changed", "payload": {"window_id": "w2"}})
            ),
            None
        );
        let Some(SessionTabsState::Loaded { active_window_id, tabs, .. }) = s.tabs_of("s1") else {
            panic!("expected loaded")
        };
        assert_eq!(active_window_id.as_deref(), Some("w2"));
        assert_eq!(tabs[1].display_name(1), "logs");

        assert_eq!(
            s.apply_other_session_event("s1", &json!({"type": "window_closed", "payload": {"window_id": "w2"}})),
            None
        );
        let Some(SessionTabsState::Loaded { active_window_id, tabs, .. }) = s.tabs_of("s1") else {
            panic!("expected loaded")
        };
        assert_eq!(active_window_id, &None);
        assert_eq!(tabs.len(), 1);

        assert_eq!(
            s.apply_other_session_event("s1", &json!({"type": "session_view_changed", "payload": {"revision": 9}})),
            Some(9)
        );
    }

    #[test]
    fn collapse_helpers_and_retain_pruning() {
        let mut s = SidebarState::default();
        assert!(!s.is_collapsed("a"));
        assert!(s.toggle_collapsed("a"));
        assert!(s.is_collapsed("a"));
        assert!(!s.toggle_collapsed("a"));
        assert!(!s.is_collapsed("a"));

        s.collapse_others("b", ["a", "b", "c"]);
        assert!(s.is_collapsed("a"));
        assert!(!s.is_collapsed("b"));
        assert!(s.is_collapsed("c"));

        let live: HashSet<String> = ["a".into(), "b".into()].into_iter().collect();
        s.retain_sessions(&live, "b");
        assert!(s.is_collapsed("a"));
        assert!(!s.is_collapsed("c"));
        s.forget_session("a");
        assert!(!s.is_collapsed("a"));
    }

    fn tab_input(id: &str, index: usize, name: &str, is_active: bool) -> SidebarTabInput {
        SidebarTabInput { window_id: id.to_owned(), index, name: name.to_owned(), is_active, icons: vec![None] }
    }

    fn session_input(id: &str, name: &str, current: bool, tabs: Vec<SidebarTabInput>) -> SidebarSessionInput {
        SidebarSessionInput {
            id: id.to_owned(),
            name: name.to_owned(),
            current,
            leaving: false,
            status: SidebarSessionTabs::Loaded(tabs),
        }
    }

    #[test]
    fn match_tab_prefers_tab_name_and_falls_back_to_session_plus_tab() {
        assert_eq!(match_tab("", "api", "logs"), Some(Vec::new()));
        assert_eq!(match_tab("  ", "api", "logs"), Some(Vec::new()));
        assert_eq!(match_tab("LOGS", "api", "app-logs"), Some(vec![4, 5, 6, 7]));
        // Session + tab fallback disambiguates "api logs" from "web logs" and translates positions to tab_name.
        assert_eq!(match_tab("api logs", "api", "logs"), Some(vec![0, 1, 2, 3]));
        assert_eq!(match_tab("api logs", "web", "logs"), None);
        // Matching only session name matches all of that session's tabs without stray highlights.
        assert_eq!(match_tab("web", "web", "vite"), Some(Vec::new()));
    }

    #[test]
    fn build_tree_temporarily_reveals_collapsed_matches_without_mutating_collapse() {
        let mut s = SidebarState::default();
        s.collapse("s2");
        let inputs = vec![
            session_input(
                "s1",
                "api",
                true,
                vec![tab_input("w1", 0, "server", true), tab_input("w2", 1, "logs", false)],
            ),
            session_input(
                "s2",
                "web",
                false,
                vec![tab_input("w3", 0, "vite", true), tab_input("w4", 1, "logs", false)],
            ),
            session_input("s3", "ops", false, vec![tab_input("w5", 0, "deploy", true)]),
        ];

        // Unfiltered respects collapse state of s2.
        let tree = s.build_tree(&inputs);
        assert!(!tree.filtering);
        assert!(tree.sessions[1].collapsed);
        assert_eq!(tree.sessions[1].status, FilteredSessionStatus::Collapsed);
        assert_eq!(
            tree.navigable,
            vec![("s1".into(), "w1".into()), ("s1".into(), "w2".into()), ("s3".into(), "w5".into()),]
        );

        // Filtering reveals matching tab inside collapsed s2 and hides non-matching s3.
        s.set_filter_query("logs".into());
        let filtered = s.build_tree(&inputs);
        assert!(filtered.filtering);
        assert_eq!(filtered.sessions.len(), 2);
        assert!(!filtered.sessions[1].collapsed);
        assert_eq!(filtered.navigable, vec![("s1".into(), "w2".into()), ("s2".into(), "w4".into())]);
        assert!(s.is_collapsed("s2"), "filtering must not mutate user collapse state");

        // Clearing filter restores s2 collapsed state.
        s.clear_filter();
        let restored = s.build_tree(&inputs);
        assert!(!restored.filtering);
        assert!(restored.sessions[1].collapsed);
        assert_eq!(restored.sessions[1].status, FilteredSessionStatus::Collapsed);
    }

    #[test]
    fn host_tree_uses_window_query_and_only_its_own_collapse_state() {
        let mut window = SidebarState::default();
        let mut remote = SidebarState::default();
        let input = [session_input("shared-id", "ops", false, vec![tab_input("w1", 0, "logs", true)])];

        window.collapse("shared-id");
        assert!(window.build_tree(&input).navigable.is_empty());
        assert_eq!(window.build_tree_for(&input, Some(&remote)).navigable.len(), 1);
        remote.collapse("shared-id");
        assert!(window.build_tree_for(&input, Some(&remote)).navigable.is_empty());
        assert_eq!(window.build_tree_for(&input, None).navigable.len(), 1);

        window.set_filter_query("logs".into());
        remote.set_filter_query("no match".into());
        let matches = window.build_tree_for(&input, Some(&remote));
        assert_eq!(matches.navigable, vec![("shared-id".into(), "w1".into())]);
        assert!(remote.is_collapsed("shared-id"));
    }

    #[test]
    fn toggling_session_rows_only_folds_that_session_on_its_host() {
        let mut shown = SidebarState::default();
        let mut other = SidebarState::default();
        let sessions = [
            session_input("a", "Work", true, vec![tab_input("x", 0, "shell", true)]),
            session_input("b", "Logs", false, vec![tab_input("y", 0, "tail", true)]),
        ];
        shown.toggle_collapsed("a");
        other.toggle_collapsed("b");
        assert_eq!(shown.build_tree(&sessions).navigable, [("b".into(), "y".into())]);
        assert_eq!(shown.build_tree_for(&sessions, Some(&other)).navigable, [("a".into(), "x".into())]);
        shown.toggle_collapsed("a");
        assert_eq!(shown.build_tree(&sessions).navigable.len(), 2);
        assert!(other.is_collapsed("b"));
    }

    #[test]
    fn host_folds_belong_to_the_window_and_survive_a_handoff() {
        let mut shown = SidebarState::default();
        assert!(!shown.is_host_collapsed("/unused-local"));
        assert!(shown.toggle_host_collapsed("/unused-local"));
        assert!(shown.is_host_collapsed("/unused-local"));
        assert!(!shown.toggle_host_collapsed("/unused-local"));
        assert!(!shown.is_host_collapsed("/unused-local"));

        // A host switch keeps the window's folds, as it keeps its filter.
        let mut incoming = SidebarState::default();
        shown.toggle_host_collapsed("/unused-local");
        shown.swap_filter(&mut incoming);
        assert!(incoming.is_host_collapsed("/unused-local"));
        assert!(!shown.is_host_collapsed("/unused-local"));
    }

    #[test]
    fn host_handoff_moves_window_filter_and_cached_tabs_independently() {
        let mut outgoing = SidebarState::default();
        let mut incoming = SidebarState::default();
        outgoing.set_filter_query("logs".into());
        outgoing.select_filter_index(2);
        outgoing.filter_focused = true;
        outgoing.collapse("s1");
        outgoing.mark_loading(&["s1".into()]);
        incoming.collapse("s2");

        outgoing.swap_filter(&mut incoming);
        assert_eq!(outgoing.filter_query(), "");
        assert!(!outgoing.filter_focused);
        assert_eq!(outgoing.clamped_selection(3), Some(0));
        assert!(!outgoing.take_scroll_to_selected());
        assert_eq!(incoming.filter_query(), "logs");
        assert!(incoming.filter_focused);
        assert_eq!(incoming.clamped_selection(3), Some(2));
        assert!(incoming.take_scroll_to_selected());

        incoming.replace_tabs(outgoing.take_tabs());
        assert_eq!(incoming.tabs_of("s1"), Some(&SessionTabsState::Loading));
        assert_eq!(outgoing.tabs_of("s1"), None);
        assert!(outgoing.is_collapsed("s1"));
        assert!(!incoming.is_collapsed("s1"));
        assert!(incoming.is_collapsed("s2"));
    }

    #[test]
    fn filter_counts_loading_unavailable_handles_empty_and_selection_wrapping() {
        let mut s = SidebarState::default();
        s.set_filter_query("logs".into());
        let inputs = vec![
            session_input("s1", "api", true, vec![tab_input("w1", 0, "logs", true)]),
            SidebarSessionInput {
                id: "s2".into(),
                name: "web".into(),
                current: false,
                leaving: false,
                status: SidebarSessionTabs::Loading,
            },
            SidebarSessionInput {
                id: "s3".into(),
                name: "ops".into(),
                current: false,
                leaving: false,
                status: SidebarSessionTabs::Unavailable("down".into()),
            },
        ];

        let tree = s.build_tree(&inputs);
        assert_eq!(tree.loading_sessions, 1);
        assert_eq!(tree.unavailable_sessions, 1);
        assert_eq!(tree.navigable.len(), 1);

        // No matches leaves empty sessions/navigable.
        s.set_filter_query("zzzz".into());
        let empty = s.build_tree(&inputs);
        assert!(empty.sessions.is_empty());
        assert!(empty.navigable.is_empty());
        assert_eq!(s.clamped_selection(0), None);

        // Wrapping selection and clamping on shrink.
        s.set_filter_query("a".into());
        s.move_selection(-1, 3);
        assert_eq!(s.clamped_selection(3), Some(2));
        s.move_selection(1, 3);
        assert_eq!(s.clamped_selection(3), Some(0));
        s.move_selection(2, 3);
        assert_eq!(s.clamped_selection(2), Some(1));

        // Reconnect preserves both collapsed state and filter query.
        s.collapse("s2");
        let _ = s.on_reconnect();
        assert!(s.is_collapsed("s2"));
        assert_eq!(s.filter_query(), "a");
    }

    #[test]
    fn host_choices_list_all_online_or_the_checked_hosts() {
        let all = HostFilter::All;
        assert!(all.is_all());
        assert!(all.lists("/local", true) && all.lists("/remote", false));
        assert!(!HostFilter::Online.is_all());
        assert!(HostFilter::Online.lists("/local", true));
        assert!(!HostFilter::Online.lists("/remote", false));
        let only = HostFilter::Only(BTreeSet::from(["/remote".to_owned()]));
        assert!(!only.is_all());
        assert!(only.lists("/remote", false));
        assert!(!only.lists("/local", true));
    }

    #[test]
    fn host_choice_survives_a_handoff_with_the_filter_and_folds() {
        let mut outgoing = SidebarState::default();
        let mut incoming = SidebarState::default();
        outgoing.set_host_filter(HostFilter::Online);
        outgoing.toggle_host_collapsed("/remote");
        outgoing.swap_filter(&mut incoming);
        assert_eq!(incoming.host_filter(), &HostFilter::Online);
        assert_eq!(outgoing.host_filter(), &HostFilter::All);
        assert!(incoming.is_host_collapsed("/remote"));
        assert!(!outgoing.is_host_collapsed("/remote"));
    }
}
