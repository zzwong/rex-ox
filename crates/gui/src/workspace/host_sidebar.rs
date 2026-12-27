//! The sidebar belongs to the window. The active host's rows come from its workspace;
//! other hosts' rows come from observers that cannot drive a terminal.

use std::{cell::RefCell, collections::BTreeSet, sync::Arc};

use gpui_kit::component::input::InputEvent;
use rex_core::control::{Disconnect, ProbeError};

use super::session_activity::{TerminalMethod, read_terminal_sample};
use super::*;
use crate::{
    activity::{TabMark, TabStatus},
    settings::RemoteHost,
    sidebar::{
        CachedTab, HostFilter, SessionTabsState, SidebarSessionInput, SidebarSessionTabs, SidebarState, SidebarTabInput,
    },
    sidebar_hosts::{
        HostSnapshot, HostStatus, ObserverId, ObserverPhase, SidebarHost, SidebarHostCache, SidebarHostUpdate,
        ordered_hosts,
    },
    switcher::HostState,
};

fn cycle_target(rows: &[(SidebarHost, String)], shown: &str, forward: bool) -> Option<(SidebarHost, String)> {
    let current = rows.iter().position(|(host, session)| host.is_current && session == shown);
    match current {
        None if forward => rows.first(),
        None => rows.last(),
        Some(_) if rows.len() == 1 => None,
        Some(i) if forward => rows.get((i + 1) % rows.len()),
        Some(i) => rows.get((i + rows.len() - 1) % rows.len()),
    }
    .cloned()
}

#[derive(Default)]
pub(super) struct HostSidebar {
    cache: SidebarHostCache,
    // Built on demand and invalidated when an observation replaces the snapshot.
    inputs: RefCell<HashMap<String, ObservedInputs>>,
    // Collapse and expand are local presentation choices, even for a remote row.
    states: HashMap<String, SidebarState>,
    listed: Vec<SidebarHost>,
    configuration: Option<(bool, Vec<RemoteHost>, Vec<String>)>,
}

struct ObservedInputs {
    icon_limit: u8,
    prefer_generated: bool,
    sessions: Arc<[SidebarSessionInput]>,
}

pub(crate) enum SessionInputs {
    Live(Vec<SidebarSessionInput>),
    Observed(Arc<[SidebarSessionInput]>),
}

impl std::ops::Deref for SessionInputs {
    type Target = [SidebarSessionInput];

    fn deref(&self) -> &Self::Target {
        match self {
            Self::Live(inputs) => inputs,
            Self::Observed(inputs) => inputs,
        }
    }
}

impl HostSidebar {
    fn observed_inputs(&self, canonical: &str, icon_limit: u8, prefer_generated: bool) -> Arc<[SidebarSessionInput]> {
        let Some(snapshot) = self.cache.get(canonical) else { return Arc::from([]) };
        let mut inputs = self.inputs.borrow_mut();
        if let Some(cached) = inputs
            .get(canonical)
            .filter(|cached| cached.icon_limit == icon_limit && cached.prefer_generated == prefer_generated)
        {
            return Arc::clone(&cached.sessions);
        }
        let sessions = build_observed_inputs(snapshot, icon_limit, prefer_generated);
        inputs.insert(
            canonical.to_owned(),
            ObservedInputs { icon_limit, prefer_generated, sessions: Arc::clone(&sessions) },
        );
        sessions
    }

    fn note_sessions(&mut self, canonical: &str, sessions: &[SessionEntry]) {
        self.cache.note_sessions(canonical, sessions);
        self.inputs.get_mut().remove(canonical);
    }
}

fn observed_tab_name(
    tab: &CachedTab,
    index: usize,
    activity: &crate::activity::Activity,
    prefer_generated: bool,
) -> String {
    tab.name_after_handoff(index, activity, prefer_generated)
}

pub(super) struct Handoff {
    pub(super) picker: crate::switcher::HostSessionCache,
    hosts: HostSidebar,
    state: SidebarState,
    activity: crate::activity::Activity,
    scroll: ScrollHandle,
    filter: Entity<InputState>,
    highlight: Option<Spring>,
    width: Spring,
    share: Option<f32>,
    sidebar_window: super::window_state::SidebarWindow,
    open: bool,
    was_narrow: bool,
    before_narrow: bool,
}

impl Workspace {
    pub(super) fn badge_observed_hosts(&self) -> impl Iterator<Item = (&str, &HostSnapshot)> {
        self.host_sidebar.listed.iter().filter_map(|host| {
            let address = host.canonical.as_str();
            if host.is_current || crate::host_link::is_disconnected(address) {
                return None;
            }
            Some((address, self.host_sidebar.cache.connected_snapshot(address)?))
        })
    }

    pub(crate) fn numbered_host_name(&self) -> String {
        let safe = self.startup_host_name();
        let Some(host) = self.host_sidebar.listed.iter().find(|host| host.is_current) else {
            return safe;
        };
        // Only adopt the sidebar's numbering. Its raw label can include
        // endpoint details the host label deliberately omits.
        if let Some(number) = host
            .name
            .strip_prefix(&safe)
            .and_then(|suffix| suffix.strip_prefix(" ("))
            .and_then(|n| n.strip_suffix(')'))
            .and_then(|n| n.parse::<usize>().ok())
        {
            return format!("{safe} ({number})");
        }
        safe
    }

    pub(crate) fn sidebar_hosts(&self) -> Vec<SidebarHost> {
        self.host_sidebar.listed.clone()
    }

    pub(crate) fn receipt_observers(&self) -> impl Iterator<Item = (ObserverId, &str, ObserverPhase)> {
        self.host_sidebar.listed.iter().filter_map(|host| {
            let (id, phase) = self.receipt_observer(host)?;
            Some((id, host.name.as_str(), phase))
        })
    }

    fn sidebar_observers_eligible(&self) -> bool {
        !self.is_quick_terminal()
            && self.sidebar_window_visible
            && self.sidebar_open
            && self.settings.toolbar_layout.has_sidebar()
    }

    fn receipt_observer(&self, host: &SidebarHost) -> Option<(ObserverId, ObserverPhase)> {
        if !self.sidebar_observers_eligible()
            || host.is_current
            || !self.sidebar_host_is_listed(host)
            || crate::host_link::is_disconnected(&host.address)
        {
            return None;
        }
        self.host_sidebar.cache.observer(&host.canonical)
    }

    pub(super) fn reset_sidebar_hosts(&mut self) {
        self.host_sidebar.configuration = None;
        self.reconcile_sidebar_hosts();
    }

    pub(crate) fn reconcile_sidebar_hosts(&mut self) {
        let visible = self.sidebar_observers_eligible();
        let shown = self.sidebar_watched_canonicals();
        if self.host_sidebar.configuration.as_ref().is_some_and(|(v, remotes, last_shown)| {
            *v == visible && *remotes == self.settings.remote_hosts && *last_shown == shown
        }) {
            return;
        }
        let removed_paused =
            matches!(self.status(), Link::Paused { .. }) && !self.is_configured_target(self.endpoint());
        let hosts =
            listed_sidebar_hosts(&self.local_server, self.endpoint(), &self.settings.remote_hosts, removed_paused);
        let shown: HashSet<String> =
            hosts.iter().filter(|host| self.sidebar_host_is_watched(host)).map(|host| host.canonical.clone()).collect();
        self.host_sidebar.states.retain(|key, _| hosts.iter().any(|h| h.canonical == *key));
        self.host_sidebar.inputs.get_mut().retain(|key, _| hosts.iter().any(|h| !h.is_current && h.canonical == *key));
        let tx = self.msg_tx.clone();
        self.host_sidebar.cache.reconcile(
            &hosts,
            &self.settings.remote_hosts,
            visible,
            &shown,
            &self.rt,
            move |update| tx.send(Msg::SidebarHost(update)).is_ok(),
        );
        // A picker already open when the sidebar appears may have started a one-shot probe.
        for host in &hosts {
            if !host.canonical.starts_with("ssh://") && self.host_sidebar.cache.is_watching(&host.canonical) {
                self.host_sessions.cancel_host(&host.canonical);
            }
        }
        self.host_sidebar.listed = hosts;
        self.revoke_hidden_observer_receipt();
        // Narrow-window reconciliation can also happen during layout. Let the
        // model pump tell the badge that its eligible sources have changed.
        let _ = self.msg_tx.send(Msg::BadgeObserversChanged);
        let shown = self.sidebar_watched_canonicals();
        let previous = self.host_sidebar.configuration.replace((visible, self.settings.remote_hosts.clone(), shown));
        if self.sidebar_window_visible && !visible && previous.is_some_and(|(was_visible, _, _)| was_visible) {
            // An open picker no longer has a sidebar observer to supply its rows.
            self.refresh_switcher_hosts();
        }
    }

    fn sidebar_watched_canonicals(&self) -> Vec<String> {
        self.host_sidebar
            .listed
            .iter()
            .filter(|host| self.sidebar_host_is_watched(host))
            .map(|host| host.canonical.clone())
            .collect()
    }

    fn sidebar_host_is_watched(&self, host: &SidebarHost) -> bool {
        self.sidebar_host_is_listed(host)
            // Online hides a host while its SSH forward is down, but the
            // observer must still hear that another window restored the forward.
            || (self.sidebar_state.host_filter() == &HostFilter::Online && host.canonical.starts_with("ssh://"))
    }

    /// Whether `host` is online. A host that is still connecting counts: it
    /// is not paused, disconnected or offline, and its observer has to run
    /// before it can say it is connected. A disconnected host never is,
    /// whatever its last read said.
    pub(crate) fn sidebar_host_is_online(&self, host: &SidebarHost) -> bool {
        if host.is_current {
            !matches!(
                self.status(),
                Link::Paused { .. } | Link::Disconnected { .. } | Link::Failed(_) | Link::StartupFailed(_)
            )
        } else {
            !crate::host_link::is_disconnected(&host.address)
                && self.host_sidebar.cache.get(&host.canonical).is_none_or(|snapshot| {
                    !matches!(snapshot.status, HostStatus::Offline(_) | HostStatus::NotConnected)
                })
        }
    }

    /// The host choice and the shown host together decide which groups draw.
    pub(crate) fn sidebar_host_is_listed(&self, host: &SidebarHost) -> bool {
        host.is_current || self.sidebar_state.host_filter().lists(&host.canonical, self.sidebar_host_is_online(host))
    }

    pub(crate) fn set_sidebar_host_filter(&mut self, filter: HostFilter, cx: &mut Context<Self>) {
        if self.sidebar_state.host_filter() == &filter {
            return;
        }
        self.sidebar_state.set_host_filter(filter);
        self.host_sidebar.configuration = None;
        self.reconcile_sidebar_hosts();
        cx.notify();
    }

    /// Checks or unchecks one host in the menu. The result is a choice among
    /// hosts, or one of the named choices when that is what the checks add up
    /// to; the shown host is never toggled.
    pub(crate) fn toggle_sidebar_host_filter(&mut self, canonical: &str, cx: &mut Context<Self>) {
        let hosts = self.host_sidebar.listed.clone();
        let Some(host) = hosts.iter().find(|host| host.canonical == canonical) else { return };
        if host.is_current {
            return;
        }
        let mut checked: BTreeSet<String> =
            hosts.iter().filter(|host| self.sidebar_host_is_listed(host)).map(|host| host.canonical.clone()).collect();
        if !checked.remove(canonical) {
            checked.insert(canonical.to_owned());
        }
        let all: BTreeSet<String> = hosts.iter().map(|host| host.canonical.clone()).collect();
        let online: BTreeSet<String> = hosts
            .iter()
            .filter(|host| host.is_current || self.sidebar_host_is_online(host))
            .map(|host| host.canonical.clone())
            .collect();
        let filter = if checked == all {
            HostFilter::All
        } else if checked == online {
            HostFilter::Online
        } else {
            HostFilter::Only(checked)
        };
        self.set_sidebar_host_filter(filter, cx);
    }

    pub(super) fn apply_sidebar_host_update(&mut self, update: SidebarHostUpdate, cx: &mut App) -> bool {
        let canonical = update.canonical.clone();
        if !self.host_sidebar.cache.apply(update) {
            return false;
        }
        self.host_sidebar.inputs.get_mut().remove(&canonical);
        if let Some(state) = self.host_sidebar.states.get_mut(&canonical)
            && let Some(host) = self.host_sidebar.cache.get(&canonical)
        {
            state.retain_sessions(&host.sessions.iter().map(|s| s.id.clone()).collect(), "");
        }
        if self.revoke_hidden_observer_receipt() {
            cx.defer(crate::diagnostics_window::receipt_changed);
        } else if self.connection_receipt.observer().is_some()
            && let Some((id, phase)) = self.host_sidebar.cache.observer(&canonical)
        {
            self.connection_receipt.observe_sidebar(id, phase, cx);
        }
        true
    }

    pub(super) fn finish_sidebar_session_view(
        &mut self,
        epoch: u64,
        session: String,
        from_refresh: bool,
        result: Result<Value, String>,
    ) {
        if epoch != self.sidebar_state.epoch() {
            return;
        }
        let refresh_titles = from_refresh && session != self.shown_id();
        let previous = refresh_titles.then(|| self.cached_title_targets(&session));
        if session != self.shown_id() && self.sessions.is_loaded() && self.sessions.position(&session).is_none() {
            self.sidebar_state.forget_session(&session);
        } else {
            if let Ok(view) = &result
                && !self.older_than_tab_transfer(&session, view)
                && self.note_badge_session_view(&session, view)
                && !self.announced_after(&session, SessionView::of(view).revision())
            {
                let view = SessionView::of(view);
                self.attention.keep_tabs(&session, &view.windows().filter_map(|w| w.id()).collect());
                self.attention.keep_terminals(&session, &view.blocks().filter_map(|b| b.id()).collect());
            }
            if self.sidebar_state.apply_view_result(
                epoch,
                &session,
                from_refresh,
                result.as_ref().map_err(String::as_str),
            ) && session != self.shown_id()
            {
                self.spawn_session_view(session.clone(), epoch);
            }
        }
        if let Some(previous) = previous {
            self.load_new_sidebar_titles(&session, &previous);
        }
        self.refresh_cached_pane_hosts();
        self.observe_tab_order(&session);
    }

    pub(crate) fn host_sidebar_state(&self, host: &SidebarHost) -> Option<&SidebarState> {
        if host.is_current { Some(&self.sidebar_state) } else { self.host_sidebar.states.get(&host.canonical) }
    }

    /// Folds a host's rows away, or opens them again. The choice belongs to
    /// the window, as a session's does.
    pub(crate) fn toggle_host_collapsed(&mut self, canonical: &str, cx: &mut Context<Self>) {
        self.sidebar_state.toggle_host_collapsed(canonical);
        cx.notify();
    }

    /// Makes a session on the host a sidebar row stands for, showing it in
    /// this window as choosing it would.
    pub(crate) fn new_session_on_host(&mut self, address: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.host_action(crate::host_picker::HostVerb::NewSession, address, window, cx);
    }

    /// Stops connecting to a host the sidebar lists, as Settings > Remote
    /// Hosts does: its observers close and a window showing it disconnects.
    pub(crate) fn disconnect_host_link(&mut self, address: &str, cx: &mut Context<Self>) {
        let name = self.host_name_for_link(address);
        if crate::host_link::disconnect(address) {
            self.toast(format!("Disconnected from {name}"), false);
            if address.trim().starts_with("ssh://") {
                self.prune_unused_ssh_tunnels(cx);
            }
        }
        cx.notify();
    }

    /// Connects to a host again after Disconnect Host.
    pub(crate) fn reconnect_host_link(&mut self, address: &str, cx: &mut Context<Self>) {
        let name = self.host_name_for_link(address);
        if crate::host_link::reconnect(address) {
            self.retry_sidebar_host(&rex_core::server::canonical_address(address));
            self.toast(format!("Reconnecting to {name}"), false);
        }
        cx.notify();
    }

    /// What to call `address` in a toast, whether or not it's configured.
    fn host_name_for_link(&self, address: &str) -> String {
        self.settings
            .host_name(address)
            .or_else(|| {
                self.sidebar_hosts()
                    .into_iter()
                    .find(|h| rex_core::server::same_server(&h.address, address))
                    .map(|h| h.name)
            })
            .unwrap_or_else(|| "that host".to_owned())
    }

    /// Settings > Remote Hosts, with the host's own sheet open.
    pub(crate) fn edit_remote_host(&mut self, address: &str, window: &mut Window, cx: &mut Context<Self>) {
        let id = self
            .settings
            .remote_hosts
            .iter()
            .find(|h| rex_core::server::same_server(&h.address, address))
            .map(|h| h.id.clone());
        let Some(id) = id else {
            self.toast("That server isn't one of the remote hosts", true);
            cx.notify();
            return;
        };
        self.in_settings(crate::settings_window::Section::RemoteHosts, window, cx, move |sw, window, cx| {
            sw.open_host_modal(Some(id), window, cx);
        });
    }

    /// The session IDs the sidebar lists under `host`, in its order.
    pub(crate) fn host_session_ids(&self, host: &SidebarHost) -> Vec<String> {
        if host.is_current {
            return self.sessions.entries.iter().map(|s| s.id.clone()).collect();
        }
        self.host_sidebar_sessions(&host.canonical).unwrap_or_default()
    }

    /// What a listed host was last seen to have, or `None` before its first
    /// read, so a row can tell "gone" from "not read yet".
    pub(crate) fn host_sidebar_sessions(&self, canonical: &str) -> Option<Vec<String>> {
        let snapshot = self.host_sidebar.cache.get(canonical)?;
        Some(snapshot.sessions.iter().map(|s| s.id.clone()).collect())
    }

    pub(crate) fn toggle_host_session_collapsed(&mut self, host: &SidebarHost, session: &str, cx: &mut Context<Self>) {
        if host.is_current {
            self.toggle_session_collapsed(session, cx);
        } else {
            let collapsed =
                self.host_sidebar.states.entry(host.canonical.clone()).or_default().toggle_collapsed(session);
            self.fold_session(crate::workspace::session_fold_key(Some(&host.canonical), session), collapsed);
            cx.notify();
        }
    }

    pub(super) fn collapse_other_host_sessions(&mut self) {
        for host in self.sidebar_hosts().into_iter().filter(|host| !host.is_current) {
            // Fold the cached inventory, including rows the window's filters hide.
            let mut ids = self.host_session_ids(&host);
            if ids.is_empty() {
                continue;
            }
            let state = self.host_sidebar.states.entry(host.canonical.clone()).or_default();
            ids.retain(|id| state.collapse(id));
            for id in ids {
                self.fold_session(session_fold_key(Some(&host.canonical), &id), true);
            }
        }
    }

    pub(crate) fn sidebar_host_note(&self, host: &SidebarHost) -> Option<&'static str> {
        if host.is_current {
            return match self.status() {
                Link::Lost(_) => Some("Reconnecting…"),
                Link::Failed(Disconnect::DevicePolicy) => Some(ProbeError::DevicePolicy.label()),
                Link::Failed(_) | Link::StartupFailed(_) => Some("Offline"),
                Link::Paused { .. } => Some("Paused"),
                Link::Disconnected { .. } => Some("Not connected"),
                Link::Connecting => Some("Connecting…"),
                _ => None,
            };
        }
        self.host_sidebar.cache.get(&host.canonical).map_or(Some("Connecting…"), observed_host_note)
    }

    pub(crate) fn sidebar_host_loading(&self, host: &SidebarHost) -> bool {
        if host.is_current {
            return matches!(self.status(), Link::Connecting | Link::Up | Link::Restored(_));
        }
        self.sidebar_host_watched(&host.canonical)
            && self
                .host_sidebar
                .cache
                .get(&host.canonical)
                .is_some_and(|snapshot| matches!(snapshot.status, HostStatus::Loading | HostStatus::Connected))
    }

    pub(crate) fn sidebar_host_awaiting_first_list(&self, host: &SidebarHost) -> bool {
        self.host_sidebar.cache.awaiting_first_list(&host.canonical)
            && !crate::host_link::is_disconnected(&host.address)
    }

    pub(crate) fn sidebar_host_watched(&self, canonical: &str) -> bool {
        self.host_sidebar.cache.is_watching(canonical)
    }

    pub(crate) fn sidebar_picker_state(&self, canonical: &str) -> Option<HostState<'_>> {
        let snapshot = self.host_sidebar.cache.get(canonical)?;
        // For SSH the picker's interactive probe owns status and Retry. The
        // sidebar contributes cached rows, never a transport check on paint.
        observed_picker_state(snapshot, self.sidebar_host_watched(canonical), !canonical.starts_with("ssh://"))
    }

    pub(super) fn sidebar_sessions_confirmed(&mut self, canonical: &str, sessions: &[SessionEntry]) {
        self.host_sidebar.note_sessions(canonical, sessions);
    }

    pub(super) fn sidebar_tab_missing(&mut self, canonical: &str, session: &str, window: &str, revision: u64) {
        self.host_sidebar.cache.note_missing_tab(canonical, session, window, revision);
        self.host_sidebar.inputs.get_mut().remove(canonical);
    }

    pub(crate) fn retry_sidebar_host(&mut self, canonical: &str) -> bool {
        if !self.host_sidebar.cache.is_watching(canonical) {
            return false;
        }
        self.reset_sidebar_host_backoff(canonical);
        true
    }

    pub(super) fn reset_sidebar_host_backoff(&mut self, canonical: &str) {
        self.host_sidebar.cache.retry(canonical);
        self.host_sidebar.inputs.get_mut().remove(canonical);
        self.host_sidebar.configuration = None;
        self.reconcile_sidebar_hosts();
    }

    /// Read only the snapshots this window already has, even if its sidebar is hidden.
    pub(crate) fn anything_hosts(&self) -> impl Iterator<Item = (&SidebarHost, &HostSnapshot, Option<&'static str>)> {
        self.host_sidebar.listed.iter().filter_map(|host| {
            if host.is_current
                || self.settings.is_host_paused(&host.address)
                || !self.is_configured_target(&host.address)
            {
                return None;
            }
            let snapshot = self.host_sidebar.cache.get(&host.canonical)?;
            let note = if crate::host_link::is_disconnected(&host.address) {
                Some("Not connected")
            } else if !self.sidebar_host_watched(&host.canonical) {
                Some("Last seen")
            } else {
                match snapshot.status {
                    HostStatus::Offline(ProbeError::DevicePolicy) => Some(ProbeError::DevicePolicy.label()),
                    HostStatus::Offline(_) => Some("Offline"),
                    HostStatus::Reconnecting(_) => Some("Reconnecting…"),
                    HostStatus::NotConnected => Some("Not connected"),
                    HostStatus::Connected
                        if snapshot.badge_list_at.is_some()
                            && self.host_sidebar.cache.connected_snapshot(&host.canonical).is_some() =>
                    {
                        None
                    }
                    _ => Some("Last seen"),
                }
            };
            Some((host, snapshot, note))
        })
    }

    pub(super) fn cycles_visible_sessions(&self) -> bool {
        self.settings.cycle_visible_sessions && self.sidebar_observers_eligible() && !self.activity_fills_sidebar()
    }

    fn cycle_rows(&self) -> Vec<(SidebarHost, String)> {
        // Reconnection retains the old labels until a new list arrives.
        if !self.sessions.is_loaded() {
            return Vec::new();
        }
        // A row can outlive the subscription that supplied it. Never connect
        // to a host just because its last known sessions still appear.
        let live: HashSet<_> = self
            .anything_hosts()
            .filter_map(|(host, _, note)| note.is_none().then_some(host.canonical.as_str()))
            .collect();
        self.visible_sidebar_sessions()
            .filter(|(host, _)| host.is_current || live.contains(host.canonical.as_str()))
            .collect()
    }

    pub(super) fn cycle_visible_session(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_switching()
            || self.switches.host.is_some()
            || self.session_input_paused()
            || !self.forward_connection_ready()
        {
            return;
        }
        let Some((host, session)) = cycle_target(&self.cycle_rows(), self.shown_id(), forward) else {
            self.toast("No other visible session", false);
            cx.notify();
            return;
        };
        if host.is_current {
            self.switch_to(session);
            return;
        }
        let change = super::file_transfer::HostChange::ObservedPlace {
            canonical: host.canonical.clone(),
            host_name: host.name.clone(),
            session: session.clone(),
            tab: None,
            cycle: true,
        };
        if !self.confirm_transfer_host_change(change, window, cx) {
            self.cycle_to_host(&host, session, window, cx);
        }
    }

    pub(super) fn cycle_to_host(
        &mut self,
        host: &SidebarHost,
        session: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.retire_session_composition();
        self.choose_sidebar_host_target(host, session, None, window, cx);
        self.switches.cycle_host = self.switches.host.as_ref().map(|pending| pending.seq);
    }

    pub(super) fn cycle_target_available(&self, canonical: &str, session: &str) -> bool {
        self.cycles_visible_sessions()
            && self.forward_connection_ready()
            && self
                .cycle_rows()
                .iter()
                .any(|(host, id)| !host.is_current && host.canonical == canonical && id == session)
    }

    pub(crate) fn choose_observed_place(
        &mut self,
        canonical: &str,
        session: String,
        tab: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(host) = self.observed_place_host(canonical, &session, tab.as_deref()).cloned() else {
            self.toast("That result is no longer available. Search again.", false);
            cx.notify();
            return;
        };
        let change = super::file_transfer::HostChange::ObservedPlace {
            canonical: canonical.to_owned(),
            cycle: false,
            host_name: host.name.clone(),
            session: session.clone(),
            tab: tab.clone(),
        };
        if !self.confirm_transfer_host_change(change, window, cx) {
            self.choose_sidebar_host_target(&host, session, tab, window, cx);
        }
    }

    pub(super) fn observed_place_host(
        &self,
        canonical: &str,
        session: &str,
        tab: Option<&str>,
    ) -> Option<&SidebarHost> {
        let (host, snapshot, _) = self.anything_hosts().find(|(host, _, _)| host.canonical == canonical)?;
        (snapshot.sessions.iter().any(|s| s.id == session)
            && tab.is_none_or(|id| snapshot.loaded_tabs(session).is_some_and(|tabs| tabs.iter().any(|t| t.id == id))))
        .then_some(host)
    }

    pub(crate) fn host_sidebar_session_inputs(&self, host: &SidebarHost) -> SessionInputs {
        if host.is_current {
            return SessionInputs::Live(self.sidebar_session_inputs());
        }
        let limit = self.settings.tab_icon_count();
        SessionInputs::Observed(self.host_sidebar.observed_inputs(
            &host.canonical,
            limit,
            self.settings.prefer_generated,
        ))
    }

    /// A tab of another host as its snapshot holds it, with the activity
    /// that names its programs, for the tab's hover card.
    pub(crate) fn observed_tab<'a>(
        &'a self,
        canonical: &str,
        session: &str,
        window: &str,
    ) -> Option<(&'a CachedTab, &'a crate::activity::Activity)> {
        let snapshot = self.host_sidebar.cache.get(canonical)?;
        let tab = snapshot.loaded_tabs(session)?.iter().find(|tab| tab.id == window)?;
        Some((tab, &snapshot.activity))
    }

    pub(crate) fn sidebar_cached_tab_state(
        &self,
        host: &SidebarHost,
        session: &str,
        row: &SidebarTabInput,
        show_status: bool,
    ) -> (TabStatus, bool) {
        let tabs = if host.is_current {
            match self.sidebar_state.tabs_of(session) {
                Some(SessionTabsState::Loaded { tabs, .. }) => Some(tabs.as_slice()),
                _ => None,
            }
        } else {
            self.host_sidebar.cache.get(&host.canonical).and_then(|snapshot| snapshot.loaded_tabs(session))
        };
        // A filter or a pending reorder changes the row number, but the
        // input still carries its position in the source snapshot.
        let tab = tabs.and_then(|tabs| {
            tabs.get(row.index)
                .filter(|t| t.id == row.window_id)
                .or_else(|| tabs.iter().find(|t| t.id == row.window_id))
        });
        let focused = tab.is_some_and(|t| t.focused_block_id.as_ref().is_some_and(|id| t.blocks.contains(id)));
        let status = if !show_status {
            TabStatus::default()
        } else if !host.is_current {
            self.host_tab_status(host, session, &row.window_id, row.index)
        } else if let Some(tab) = tab {
            self.cached_tab_status(session, tab)
        } else {
            self.attention.tab(session, &row.window_id).into()
        };
        (status, focused)
    }

    fn host_tab_status(&self, host: &SidebarHost, session: &str, window: &str, index: usize) -> TabStatus {
        let Some(snapshot) = self.host_sidebar.cache.get(&host.canonical) else {
            return self.attention.tab_on(&host.canonical, session, window).into();
        };
        observed_tab_status(snapshot, &host.canonical, session, (window, index), &self.attention, &self.settings)
    }

    /// What a session on another host raises, which its row in the picker
    /// shows; see `activity::summary_mark`.
    pub(crate) fn host_session_summary(&self, canonical: &str, session: &str) -> Option<crate::activity::SummaryMark> {
        let snapshot = self.host_sidebar.cache.get(canonical)?;
        let Some(SessionTabsState::Loaded { tabs, .. }) = snapshot.tabs.get(session) else { return None };
        let statuses = tabs.iter().enumerate().map(|(index, tab)| {
            observed_tab_status(snapshot, canonical, session, (&tab.id, index), &self.attention, &self.settings)
        });
        crate::activity::summary_mark(statuses)
    }

    pub(crate) fn choose_sidebar_host_target(
        &mut self,
        host: &SidebarHost,
        session: String,
        tab: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if host.is_current && !matches!(self.status(), Link::Disconnected { .. } | Link::Connecting) {
            self.switch_to_tab(session, tab);
        } else {
            let label = self.observed_session_label(host, &session);
            let target = match tab {
                Some(window) => session::HostTarget::ExactTab { id: session, label, window },
                None => session::HostTarget::ExactSession { id: session, label },
            };
            self.switch_host_to(host.address.clone(), host.name.clone(), target, window, cx);
        }
    }

    fn observed_session_label(&self, host: &SidebarHost, session: &str) -> String {
        self.host_sidebar
            .cache
            .get(&host.canonical)
            .and_then(|snapshot| snapshot.sessions.iter().find(|s| s.id == session))
            .map(|s| s.label.clone())
            .unwrap_or_else(|| session.to_owned())
    }

    /// Explicit button presses on an observed host use the normal attachment and
    /// close/undo paths. An observer must stay read-only, including while reconnecting.
    pub(crate) fn sidebar_row_action(
        &mut self,
        host: &SidebarHost,
        session: String,
        close_tab: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if host.is_current {
            match close_tab {
                None => self.new_tab_in(session, cx),
                Some(tab) => self.run_tab_action(session, tab, crate::tab_menu::Item::Close, window, cx),
            }
        } else if let Some(tab) = close_tab {
            let label = self.observed_session_label(host, &session);
            let target = session::HostTarget::ExactTab { id: session.clone(), label, window: tab.clone() };
            self.switch_host_with_close(
                host.address.clone(),
                host.name.clone(),
                target,
                Some((session, tab)),
                window,
                cx,
            );
        } else {
            let label = self.observed_session_label(host, &session);
            let target = session::HostTarget::NewTabIn { id: session, label };
            self.switch_host_to(host.address.clone(), host.name.clone(), target, window, cx);
        }
    }

    pub(super) fn note_sidebar_control_lost(&mut self) {
        if let Some(connected) = self.sidebar_control_since.take() {
            crate::sidebar_hosts::note_connection_left(self.endpoint(), connected, Instant::now());
        }
    }

    /// Demote the outgoing live view to a snapshot and promote the selected host's snapshot
    /// before its first paint. Row order, filter selection, scroll offset and highlight spring
    /// all belong to the sidebar, not to either connection's message pump.
    pub(super) fn take_host_sidebar(&mut self, destination: &str) -> Handoff {
        self.note_sidebar_control_lost();
        let old = rex_core::server::canonical_address(self.endpoint());
        let new = rex_core::server::canonical_address(destination);
        let sessions = (self.installed_control().is_some()
            && self.sessions.is_loaded()
            && self.is_configured_target(self.endpoint()))
        .then(|| self.sessions.entries.clone());
        let picker = self.host_sessions.transfer_for_host_switch(&old, sessions, destination, Instant::now());
        let mut hosts = std::mem::take(&mut self.host_sidebar);
        hosts.cache.cancel();
        hosts.inputs.get_mut().clear();
        hosts.configuration = None;
        let mut outgoing = std::mem::take(&mut self.sidebar_state);
        let shown = self.shown_id().to_owned();
        outgoing.snapshot_view(&shown, self.snapshot().raw(), false);
        outgoing.on_reconnect();
        for (block, term) in self.terminals.iter() {
            if term.pane.ready() {
                self.activity.carry_mirror_title(&shown, block, term.pane.title());
            }
        }
        if self.sessions.is_loaded() || !self.sessions.entries.is_empty() {
            hosts.cache.seed(
                &old,
                HostSnapshot {
                    status: if matches!(self.status(), Link::Up) && self.current_control(self.accepted_epoch()) {
                        HostStatus::Connected
                    } else {
                        HostStatus::Idle
                    },
                    sessions: self.sessions.entries.clone(),
                    tabs: outgoing.take_tabs(),
                    activity: std::mem::take(&mut self.activity),
                    badge_list_at: self.badge_list_at,
                    badge_views: std::mem::take(&mut self.badge_views),
                    ..Default::default()
                },
            );
        }
        let mut state = hosts.states.remove(&new).unwrap_or_default();
        outgoing.swap_filter(&mut state);
        hosts.states.insert(old, outgoing);
        let snapshot = hosts.cache.take(&new).unwrap_or_default();
        state.replace_tabs(snapshot.tabs);
        Handoff {
            picker,
            hosts,
            state,
            activity: snapshot.activity,
            scroll: self.sidebar_scroll.clone(),
            filter: self.sidebar_filter.clone(),
            highlight: self.tab_highlight,
            width: self.sidebar,
            share: self.sidebar_share,
            sidebar_window: self.sidebar_window.take_for_handoff(),
            open: self.sidebar_open,
            was_narrow: self.was_narrow,
            before_narrow: self.sidebar_before_narrow,
        }
    }

    pub(super) fn restore_host_sidebar(&mut self, carry: Handoff, window: &mut Window, cx: &mut Context<Self>) {
        self.sidebar_state = carry.state;
        self.activity = carry.activity;
        self.activity.stale();
        self.host_sidebar = carry.hosts;
        self.sidebar_scroll = carry.scroll;
        self.tab_highlight = carry.highlight;
        self.sidebar = carry.width;
        self.sidebar_share = carry.share;
        self.sidebar_window = carry.sidebar_window;
        self.sidebar_open = carry.open;
        self.was_narrow = carry.was_narrow;
        self.sidebar_before_narrow = carry.before_narrow;
        self.sidebar_state.filter_focused = false;
        self.sidebar_filter = carry.filter;
        self._sidebar_filter_sub = Self::subscribe_sidebar_filter(&self.sidebar_filter, window, cx);
        self.reconcile_sidebar_hosts();
    }
}

fn listed_sidebar_hosts(local: &str, current: &str, remotes: &[RemoteHost], removed_paused: bool) -> Vec<SidebarHost> {
    let mut hosts = ordered_hosts(local, if removed_paused { local } else { current }, remotes);
    if removed_paused {
        // With no other remotes, the single-host sidebar still belongs to this workspace.
        if hosts.len() == 1 {
            return ordered_hosts(local, current, remotes);
        }
        // In the multi-host list, This Computer still needs its observer.
        for host in &mut hosts {
            host.is_current = false;
        }
    }
    hosts
}

fn observed_host_note(snapshot: &HostSnapshot) -> Option<&'static str> {
    match snapshot.status {
        HostStatus::Idle | HostStatus::Loading => Some("Connecting…"),
        HostStatus::Connected => snapshot.sessions.is_empty().then_some("No sessions"),
        HostStatus::Reconnecting(_) => Some("Reconnecting…"),
        HostStatus::Offline(ProbeError::DevicePolicy) => Some(ProbeError::DevicePolicy.label()),
        HostStatus::Offline(_) => Some("Offline"),
        HostStatus::NotConnected => Some("Not connected"),
    }
}

fn observed_picker_state(snapshot: &HostSnapshot, watching: bool, can_observe: bool) -> Option<HostState<'_>> {
    if let Some(sessions) = snapshot.cached_sessions()
        && (!sessions.is_empty() || (watching && can_observe && snapshot.status == HostStatus::Connected))
    {
        if watching
            && can_observe
            && let Some(error) = snapshot.status.probe_error()
        {
            return Some(HostState::OfflineWithSessions { error, sessions });
        }
        return Some(HostState::Loaded {
            sessions,
            refreshing: watching && can_observe && snapshot.status == HostStatus::Loading,
        });
    }
    if !watching || !can_observe {
        return None;
    }
    Some(snapshot.status.probe_error().map_or(HostState::Loading, HostState::Failed))
}

fn observed_tab_status(
    snapshot: &HostSnapshot,
    canonical: &str,
    session: &str,
    (window, index): (&str, usize),
    local_store: &crate::attention::Store,
    settings: &crate::settings::Settings,
) -> TabStatus {
    let attention = snapshot.attention.as_deref().unwrap_or(local_store);
    let flags = attention.tab_on(canonical, session, window);
    let Some(SessionTabsState::Loaded { tabs, .. }) = snapshot.tabs.get(session) else { return flags.into() };
    let Some(tab) = tabs.get(index).filter(|tab| tab.id == window) else { return flags.into() };
    tab.status(&snapshot.activity, settings, flags, None, |b| attention.seen_on(canonical, session, b))
}

fn build_observed_inputs(snapshot: &HostSnapshot, limit: u8, prefer_generated: bool) -> Arc<[SidebarSessionInput]> {
    snapshot
        .sessions
        .iter()
        .map(|s| {
            let status = match snapshot.tabs.get(&s.id) {
                Some(SessionTabsState::Loaded { active_window_id, tabs, .. }) => SidebarSessionTabs::Loaded(
                    tabs.iter()
                        .enumerate()
                        .map(|(index, t)| SidebarTabInput {
                            window_id: t.id.clone(),
                            index,
                            name: observed_tab_name(t, index, &snapshot.activity, prefer_generated),
                            is_active: active_window_id.as_ref() == Some(&t.id),
                            icons: cached_icons(t, &snapshot.activity, limit),
                        })
                        .collect(),
                ),
                Some(SessionTabsState::Unavailable(err)) => SidebarSessionTabs::Unavailable(err.clone()),
                _ if matches!(snapshot.status, HostStatus::Offline(_) | HostStatus::NotConnected) => {
                    SidebarSessionTabs::Unavailable(observed_host_note(snapshot).unwrap_or("Unavailable").into())
                }
                _ => SidebarSessionTabs::Loading,
            };
            SidebarSessionInput {
                id: s.id.clone(),
                name: if s.label.is_empty() { "untitled".into() } else { s.label.clone() },
                current: false,
                leaving: false,
                status,
            }
        })
        .collect()
}

fn cached_icons(tab: &CachedTab, activity: &crate::activity::Activity, limit: u8) -> Vec<Option<TabMark>> {
    let focused = tab.focused_block_id.as_ref();
    let blocks = focused.into_iter().chain(tab.blocks.iter().filter(|b| Some(*b) != focused));
    let programs = blocks.map(|b| {
        let p = crate::block_view::interface_presentation(&tab.interface(b), None);
        crate::toolbar::tab_mark_for_presentation(&p, activity.tab_mark(b))
    });
    crate::toolbar::select_tab_icons(programs, limit)
}

/// Below this window width, the sidebar auto-collapses so panes keep room.
pub const NARROW_WIDTH: f32 = 640.0;

/// Names a session's fold: by its ID on the shown host, and by host and ID
/// elsewhere, since two servers can use the same session IDs.
pub(crate) fn session_fold_key(host: Option<&str>, session: &str) -> String {
    match host {
        None => session.to_owned(),
        Some(canonical) => format!("{canonical}\u{1f}{session}"),
    }
}

/// Updates `sidebar_open` when crossing [`NARROW_WIDTH`], returning `Some(open)`
/// when the spring target should change.
pub fn narrow_sidebar_step(
    width: f32,
    was_narrow: &mut bool,
    sidebar_open: &mut bool,
    sidebar_before_narrow: &mut bool,
) -> Option<bool> {
    if width <= 0.0 {
        return None;
    }
    let narrow = width < NARROW_WIDTH;
    if narrow == *was_narrow {
        return None;
    }
    *was_narrow = narrow;
    if narrow {
        *sidebar_before_narrow = *sidebar_open;
        if *sidebar_open {
            *sidebar_open = false;
            return Some(false);
        }
    } else if *sidebar_before_narrow && !*sidebar_open {
        *sidebar_open = true;
        return Some(true);
    }
    None
}

impl Workspace {
    pub(super) fn subscribe_sidebar_filter(
        input: &Entity<InputState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Subscription {
        Self::subscribe_field(input, window, cx, |ws, entity, ev, window, cx| match ev {
            InputEvent::Focus | InputEvent::Blur => {
                ws.sidebar_state.filter_focused = matches!(ev, InputEvent::Focus);
                cx.notify();
            }
            InputEvent::Change => {
                let query = entity.read(cx).value().to_string();
                if query.is_empty() && !ws.sidebar_state.filter_query().is_empty() {
                    // Erasing the query folds the field. Replacement text must not reach a PTY.
                    ws.sidebar_filter_button.focus(window, cx);
                }
                ws.sidebar_state.set_filter_query(query);
                cx.notify();
            }
            InputEvent::PressEnter { .. } => ws.sidebar_filter_accept(window, cx),
        })
    }

    /// Takes a list of sessions read at `seq` on the connection of `epoch`,
    /// unless it's from an older connection or events since have made the
    /// one held newer.
    pub(super) fn set_sessions(&mut self, list: Vec<SessionEntry>, seq: u64, epoch: u64, list_at: Instant) {
        let before = self.sessions.entries.clone();
        if self.sessions.load(list, seq, epoch) {
            // A reply queued behind a newer removal from a different window
            // must not make its older session membership authoritative.
            self.badge_list_at = Some(list_at.max(self.badge_list_at.unwrap_or(list_at)));
            self.animate_sessions(&before);
            let live: HashSet<String> = self.sessions.entries.iter().map(|s| s.id.clone()).collect();
            let shown = self.shown_id().to_owned();
            self.tab_reorder.retain_pending(|s| live.contains(s) || s == shown);
            self.badge_views.retain(|s, _| s == &shown || live.contains(s));
            self.activity.retain_sessions(|s| s == shown || live.contains(s));
            self.session_outcomes.retain(|s, _| live.contains(s));
            self.attention.keep_sessions(&live.iter().map(String::as_str).chain([shown.as_str()]).collect());
            self.sidebar_state.retain_sessions(&live, &shown);
            self.refresh_cached_pane_hosts();
        }
        self.check_shown();
    }

    /// Rows of sessions that came grow in; rows of sessions that went fold
    /// away where they were. The first list just appears.
    pub(super) fn animate_sessions(&mut self, before: &[SessionEntry]) {
        if before.is_empty() {
            return;
        }
        let now: HashSet<&str> = self.sessions.entries.iter().map(|s| s.id.as_str()).collect();
        let was: HashSet<&str> = before.iter().map(|s| s.id.as_str()).collect();
        for s in &self.sessions.entries {
            if !was.contains(s.id.as_str()) {
                let mut row = Spring::new(0.0, Feel::Move);
                row.set(1.0);
                self.session_rows.insert(s.id.clone(), row);
                self.leaving.retain(|(_, l)| l.id != s.id);
            }
        }
        for (i, s) in before.iter().enumerate() {
            if !now.contains(s.id.as_str()) && !self.leaving.iter().any(|(_, l)| l.id == s.id) {
                self.session_rows.entry(s.id.clone()).or_insert_with(|| Spring::new(1.0, Feel::Move)).set(0.0);
                self.leaving.push((i, s.clone()));
            }
        }
    }

    pub fn session_name(&self, id: &str) -> String {
        if id == self.shown_id() {
            return self.session_label();
        }
        let label = self.sessions.entries.iter().find(|s| s.id == id).map(|s| s.label.as_str()).unwrap_or_default();
        if label.is_empty() { "untitled".to_owned() } else { label.to_owned() }
    }

    pub fn refresh_sessions(&self) {
        let Some(ctl) = self.installed_control().cloned() else { return };
        let (tx, epoch, connection) = (self.msg_tx.clone(), self.sessions.epoch(), self.accepted_epoch());
        self.rt.spawn(async move {
            let list_at = Instant::now();
            if let Ok((list, seq)) = session::list_sessions_on_connection(&ctl, connection).await {
                let _ = tx.send(Msg::Sessions(list, seq, epoch, list_at));
            }
        });
    }

    fn spawn_session_view(&self, session: String, epoch: u64) {
        let Some(ctl) = self.installed_control().cloned() else { return };
        let (tx, connection) = (self.msg_tx.clone(), self.accepted_epoch());
        self.rt.spawn(async move {
            let result = ctl
                .call_on_connection(connection, "session.view", json!({"session_id": session}))
                .await
                .map(session::unwrap_view)
                .map_err(|e| format!("{e:#}"));
            let _ = tx.send(Msg::SessionView { epoch, session, from_refresh: true, result });
        });
    }

    pub(super) fn cached_title_targets(&self, session: &str) -> HashSet<String> {
        match self.sidebar_state.tabs_of(session) {
            Some(crate::sidebar::SessionTabsState::Loaded { tabs, .. }) => {
                tabs.iter().filter_map(|t| t.title_target().map(str::to_owned)).collect()
            }
            _ => HashSet::new(),
        }
    }

    pub(super) fn load_new_sidebar_titles(&self, session: &str, previous: &HashSet<String>) {
        let Some(ctl) = self.installed_control().cloned() else { return };
        let blocks: Vec<_> = self.cached_title_targets(session).difference(previous).cloned().collect();
        if blocks.is_empty() {
            return;
        }
        let (tx, session, connection) = (self.msg_tx.clone(), session.to_owned(), self.accepted_epoch());
        self.rt.spawn(async move {
            for block in blocks {
                tokio::join!(
                    read_terminal_sample(&ctl, &tx, connection, &session, &block, TerminalMethod::Process),
                    read_terminal_sample(&ctl, &tx, connection, &session, &block, TerminalMethod::Title),
                );
            }
        });
    }

    pub fn request_session_view(&mut self, session: &str, min_revision: u64) {
        if session != self.shown_id() && self.sidebar_state.schedule_refresh(session, min_revision) {
            self.spawn_session_view(session.to_owned(), self.sidebar_state.epoch());
        }
    }

    pub fn retry_session_tabs(&mut self, session: &str, cx: &mut Context<Self>) {
        self.sidebar_state.prepare_retry(session);
        self.request_session_view(session, u64::MAX);
        cx.notify();
    }

    pub fn refresh_other_session_tabs(&mut self) {
        let ids: Vec<String> =
            self.sessions.entries.iter().map(|s| s.id.clone()).filter(|id| id != self.shown_id()).collect();
        for id in ids {
            self.sidebar_state.prepare_retry(&id);
            self.request_session_view(&id, u64::MAX);
        }
    }

    pub fn toggle_session_collapsed(&mut self, session_id: &str, cx: &mut Context<Self>) {
        let collapsed = self.sidebar_state.toggle_collapsed(session_id);
        self.fold_session(session_fold_key(None, session_id), collapsed);
        cx.notify();
    }

    pub(super) fn fold_sidebar_sessions(&mut self, verb: Fold, session_id: Option<&str>, cx: &mut Context<Self>) {
        if !self.settings.toolbar_layout.has_sidebar() {
            self.toast(NO_SIDEBAR, false);
            cx.notify();
            return;
        }
        let argumentless = session_id.is_none();
        let shown;
        let session_id = match session_id {
            Some(id) => id,
            None => {
                shown = self.shown_id().to_owned();
                &shown
            }
        };
        if !self.sessions.entries.iter().any(|s| s.id == session_id) {
            return;
        }
        match verb {
            Fold::Collapse => {
                if self.sidebar_state.collapse(session_id) {
                    self.fold_session(session_fold_key(None, session_id), true);
                }
            }
            Fold::Expand => {
                if self.sidebar_state.expand(session_id) {
                    self.fold_session(session_fold_key(None, session_id), false);
                }
            }
            Fold::CollapseOthers => {
                let ids: Vec<String> = self.sessions.entries.iter().map(|s| s.id.clone()).collect();
                let was: Vec<bool> = ids.iter().map(|id| self.sidebar_state.is_collapsed(id)).collect();
                self.sidebar_state.collapse_others(session_id, ids.iter().map(String::as_str));
                for (id, was) in ids.iter().zip(was) {
                    let now = self.sidebar_state.is_collapsed(id);
                    if now != was {
                        self.fold_session(session_fold_key(None, id), now);
                    }
                }
                if argumentless {
                    self.collapse_other_host_sessions();
                }
            }
        }
        cx.notify();
    }

    /// Starts a session's tab rows folding away or opening out. A fold
    /// already under way turns round from where it is.
    pub fn fold_session(&mut self, key: String, collapsed: bool) {
        // Nothing to watch with the sidebar away or motion off; the next
        // frame shows the new state.
        if self.sidebar.value() <= 1.0 || self.motion == crate::motion::Style::Off {
            self.session_folds.remove(&key);
            return;
        }
        let (from, to) = if collapsed { (1.0, 0.0) } else { (0.0, 1.0) };
        self.session_folds
            .entry(key)
            .or_insert_with(|| (Instant::now(), Spring::new(from, crate::motion::SESSION_FOLD)))
            .1
            .set(to);
    }

    pub fn sidebar_filter_focused(&self, window: &Window, cx: &App) -> bool {
        self.sidebar_filter.read(cx).focus_handle(cx).is_focused(window)
    }

    pub(crate) fn cached_tab_icons(&self, tab: &CachedTab, limit: u8) -> Vec<Option<TabMark>> {
        // A stale focus can refer to a pane that has moved to another tab.
        if let Some(id) = tab.focused_block_id.as_ref()
            && !tab.blocks.contains(id)
        {
            return self.tab_icons(Some(id), tab.blocks.iter().map(String::as_str), limit);
        }
        cached_icons(tab, &self.activity, limit)
    }

    pub fn sidebar_session_inputs(&self) -> Vec<crate::sidebar::SidebarSessionInput> {
        use crate::sidebar::{SessionTabsState, SidebarSessionInput, SidebarSessionTabs, SidebarTabInput};

        let mut sessions: Vec<(session::SessionEntry, bool)> = if self.sessions.entries.is_empty() {
            let shown = (!self.shown_id().is_empty())
                .then(|| session::SessionEntry { id: self.shown_id().to_owned(), label: self.session_label() });
            shown.into_iter().map(|s| (s, false)).collect()
        } else {
            self.sessions.entries.iter().cloned().map(|s| (s, false)).collect()
        };
        for (at, s) in &self.leaving {
            sessions.insert((*at).min(sessions.len()), (s.clone(), true));
        }

        let active_wid = self.main_tab_id().unwrap_or_default();
        let icon_limit = self.settings.tab_icon_count();
        sessions
            .into_iter()
            .map(|(s, leaving)| {
                let current = s.id == self.shown_id() && !leaving;
                let name = if current {
                    self.session_label()
                } else if !leaving && s.label.is_empty() {
                    "untitled".to_owned()
                } else {
                    s.label
                };
                let mut status = if current {
                    let tabs = session::windows(self.snapshot().raw())
                        .enumerate()
                        .filter_map(|(i, w)| {
                            let wid = w["window_id"].as_str()?.to_owned();
                            Some(SidebarTabInput {
                                is_active: wid == active_wid,
                                window_id: wid,
                                index: i,
                                name: self.window_name(w, i),
                                icons: self.window_tab_icons(w, icon_limit),
                            })
                        })
                        .collect();
                    SidebarSessionTabs::Loaded(tabs)
                } else {
                    match self.sidebar_state.tabs_of(&s.id) {
                        Some(SessionTabsState::Loaded { active_window_id, tabs, .. }) => SidebarSessionTabs::Loaded(
                            tabs.iter()
                                .enumerate()
                                .map(|(i, t)| SidebarTabInput {
                                    window_id: t.id.clone(),
                                    index: i,
                                    name: t.name_after_handoff(i, &self.activity, self.settings.prefer_generated),
                                    is_active: active_window_id.as_deref() == Some(t.id.as_str()),
                                    icons: self.cached_tab_icons(t, icon_limit),
                                })
                                .collect(),
                        ),
                        Some(SessionTabsState::Unavailable(err)) => SidebarSessionTabs::Unavailable(err.clone()),
                        Some(SessionTabsState::Loading) | None => SidebarSessionTabs::Loading,
                    }
                };
                if let SidebarSessionTabs::Loaded(tabs) = &mut status {
                    self.tab_reorder.project(&s.id, tabs, |tab| &tab.window_id);
                }
                SidebarSessionInput { id: s.id, name, current, leaving, status }
            })
            .collect()
    }

    pub(crate) fn reveal_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settle_open(window, cx);
        self.set_sidebar_open(true);
    }

    pub fn focus_sidebar_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.after_focusing_sidebar_filter(window, cx, |_, _, _| {});
    }

    pub(crate) fn after_focusing_sidebar_filter(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        next: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>),
    ) {
        if !self.settings.toolbar_layout.has_sidebar() {
            self.toast(NO_SIDEBAR, false);
            cx.notify();
            return;
        }
        self.after_palette_closed(window, cx, |ws, window, cx| {
            ws.activate_sidebar_filter(window, cx);
            next(ws, window, cx);
        });
    }

    fn activate_sidebar_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_switcher(window, cx);
        if self.activity_sidebar {
            self.sidebar_activity.expanded = false;
        } else {
            self.close_activity(window, cx);
        }
        if self.surface.find.is_some() {
            self.close_find(window, cx);
        }
        self.close_tab_menu(cx);
        self.reveal_sidebar(window, cx);
        self.sidebar_filter.update(cx, |i, cx| {
            i.focus(window, cx);
            i.select_all(window, cx);
        });
        self.sidebar_state.filter_focused = true;
        cx.notify();
    }

    pub fn clear_sidebar_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sidebar_filter.update(cx, |i, cx| i.set_value("", window, cx));
        self.sidebar_state.clear_filter();
        self.surface.focus.focus(window, cx);
        cx.notify();
    }

    pub fn sidebar_filter_move(&mut self, by: isize, cx: &mut Context<Self>) {
        let count = self.sidebar_navigable().len();
        self.sidebar_state.move_selection(by, count);
        cx.notify();
    }

    pub fn sidebar_filter_accept(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let targets = self.sidebar_navigable();
        if let Some(ix) = self.sidebar_state.clamped_selection(targets.len())
            && let Some((host, sid, wid)) = targets.get(ix)
        {
            self.choose_sidebar_host_target(host, sid.clone(), Some(wid.clone()), window, cx);
            self.surface.focus.focus(window, cx);
            cx.notify();
        }
    }

    pub fn sidebar_filter_button_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &ev.keystroke;
        let shortcut = shortcut(k, &self.keys);
        if k.key == "escape" {
            self.surface.focus.focus(window, cx);
        } else if shortcut == Some(Command::Paste) || (k.modifiers.control && k.key == "v") {
            if let Some(text) = cx.read_from_clipboard().and_then(|c| c.text()) {
                self.after_focusing_sidebar_filter(window, cx, |ws, window, cx| {
                    ws.sidebar_filter.update(cx, |input, cx| input.replace_all(text, window, cx));
                });
            }
        } else if let Some(
            cmd @ (Command::OpenPalette
            | Command::OpenSessions
            | Command::OpenAnything
            | Command::ToggleSidebar
            | Command::FocusTabFilter),
        ) = shortcut
        {
            self.command_in(cmd, window, cx);
        } else if k.key == "enter" || k.key == "space" {
            self.focus_sidebar_filter(window, cx);
        } else if !k.modifiers.control
            && !k.modifiers.alt
            && !k.modifiers.platform
            && let Some(text) = &k.key_char
        {
            self.after_focusing_sidebar_filter(window, cx, |ws, window, cx| {
                ws.sidebar_filter.update(cx, |input, cx| input.replace_all(text.clone(), window, cx));
            });
        }
        cx.stop_propagation();
    }

    pub fn sidebar_filter_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &ev.keystroke;
        if self.host_filter_menu && self.context_menu_key(ev, window, cx) {
            cx.stop_propagation();
            return;
        }
        if let Some(
            cmd @ (Command::OpenPalette
            | Command::OpenSessions
            | Command::OpenAnything
            | Command::ToggleSidebar
            | Command::FocusTabFilter
            | Command::DismissNotice
            | Command::ViewActivity),
        ) = shortcut(k, &self.keys)
        {
            if !matches!(cmd, Command::FocusTabFilter | Command::DismissNotice) {
                self.surface.focus.focus(window, cx);
            }
            self.command_in(cmd, window, cx);
            cx.stop_propagation();
            return;
        }
        match k.key.as_str() {
            "escape" => {
                if !self.sidebar_state.filter_query().is_empty() {
                    self.clear_sidebar_filter(window, cx);
                } else {
                    self.surface.focus.focus(window, cx);
                    cx.notify();
                }
                cx.stop_propagation();
            }
            "down" => {
                self.sidebar_filter_move(1, cx);
                cx.stop_propagation();
            }
            "up" => {
                self.sidebar_filter_move(-1, cx);
                cx.stop_propagation();
            }
            "n" if k.modifiers.control && !k.modifiers.shift && !k.modifiers.alt && !k.modifiers.platform => {
                self.sidebar_filter_move(1, cx);
                cx.stop_propagation();
            }
            "p" if k.modifiers.control && !k.modifiers.shift && !k.modifiers.alt && !k.modifiers.platform => {
                self.sidebar_filter_move(-1, cx);
                cx.stop_propagation();
            }
            _ => {}
        }
    }

    pub fn sync_narrow_sidebar(&mut self, width: f32) -> bool {
        let changed =
            narrow_sidebar_step(width, &mut self.was_narrow, &mut self.sidebar_open, &mut self.sidebar_before_narrow)
                .is_some();
        if changed {
            self.sidebar_window = Default::default();
        }
        changed
    }

    pub fn session_label(&self) -> String {
        self.snapshot().raw()["label"].as_str().filter(|l| !l.is_empty()).unwrap_or("rex").to_owned()
    }
}

#[cfg(test)]
pub(super) mod tests;
