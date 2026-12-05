use super::*;
use crate::{
    badge::{self, Acknowledgement, HostSource, SessionSource, SourceKind, Tabs},
    sidebar::SessionTabsState,
};

impl Workspace {
    fn badge_connected(&self) -> bool {
        // Restored is the connected state while the reconnect banner is on.
        matches!(self.status(), Link::Up | Link::Restored(_)) && self.current_control(self.accepted_epoch())
    }

    pub(crate) fn badge_sources(&self) -> Vec<HostSource<'_>> {
        let window = self.surface.window_handle.window_id().as_u64();
        let mut sources = Vec::new();
        if self.badge_connected() {
            let mut sessions = Vec::new();
            let shown = self.shown_id();
            if !self.was_destroyed()
                && let Some(&view_at) = self.badge_views.get(shown)
            {
                sessions.push(SessionSource {
                    session: shown,
                    revision: self.view_floor(),
                    view_at,
                    kind: SourceKind::Attached,
                    window,
                    tabs: Tabs::View(self.snapshot()),
                    activity: &self.activity,
                    attention: Some(&self.attention),
                });
            }
            for entry in self.sessions.entries.iter().filter(|entry| entry.id != shown) {
                if let Some(&view_at) = self.badge_views.get(&entry.id)
                    && let Some(SessionTabsState::Loaded { revision, tabs, .. }) = self.sidebar_state.tabs_of(&entry.id)
                {
                    sessions.push(SessionSource {
                        session: &entry.id,
                        revision: *revision,
                        view_at,
                        kind: SourceKind::Cached,
                        window,
                        tabs: Tabs::Cached(tabs),
                        activity: &self.activity,
                        attention: Some(&self.attention),
                    });
                }
            }
            sources.push(HostSource {
                address: rex_core::server::canonical_address(self.endpoint()),
                list: self
                    .badge_list_at
                    .filter(|_| self.sessions.is_loaded())
                    .map(|at| (at, window, self.sessions.entries.as_slice())),
                sessions,
            });
        }
        sources.extend(self.badge_observed_hosts().map(|(address, host)| {
            HostSource {
                address: address.to_owned(),
                list: host.badge_list_at.zip(host.cached_sessions()).map(|(at, list)| (at, window, list)),
                sessions: host
                    .badge_views
                    .iter()
                    .filter_map(|(session, &view_at)| {
                        let SessionTabsState::Loaded { revision, tabs, .. } = host.tabs.get(session)? else {
                            return None;
                        };
                        Some(SessionSource {
                            session,
                            revision: *revision,
                            view_at,
                            kind: SourceKind::Observed,
                            window,
                            tabs: Tabs::Cached(tabs),
                            activity: &host.activity,
                            attention: host.attention.as_deref(),
                        })
                    })
                    .collect(),
            }
        }));
        sources
    }

    pub(super) fn note_badge_session_view(&mut self, session: &str, view: &Value) -> bool {
        let revision = SessionView::of(view).revision();
        if session == self.shown_id()
            || matches!(self.sidebar_state.tabs_of(session), Some(SessionTabsState::Loaded { revision: previous, .. }) if revision < *previous)
        {
            return false;
        }
        self.badge_views.insert(session.to_owned(), Instant::now());
        true
    }

    pub(super) fn badge_front_changed(&mut self, cx: &mut Context<Self>) {
        let front = self.attention_front().map(|(owner, tab)| (owner, tab.to_owned()));
        let hold = if self.has_presenter_windows() {
            front.as_ref().map(|(_, tab)| tab.clone())
        } else {
            self.main_tab_id().map(str::to_owned)
        };
        self.release_unread_hold(hold.as_deref());
        if self.badge_connected()
            && !self.was_destroyed()
            && let Some((owner, id)) = front
        {
            self.remember_seen(&id);
            if let Some(tab) = self.snapshot().window(&id) {
                self.badge_acknowledge(
                    self.shown_id(),
                    tab.blocks()
                        .filter(|b| session::is_terminal(b.raw()))
                        .filter_map(|b| b.id())
                        .filter(|block| self.presents_for_attention(owner, block)),
                    cx,
                );
            }
        }
        badge::refresh_badge(cx);
    }

    pub(super) fn badge_acknowledge<'a>(
        &self,
        session: &str,
        blocks: impl Iterator<Item = &'a str>,
        cx: &mut Context<Self>,
    ) {
        let mut reports = Vec::new();
        for block in blocks {
            let Some(terminal) = self.activity.terminals.get(block).filter(|terminal| terminal.session == session)
            else {
                continue;
            };
            if let Some(at) = terminal.status_at {
                reports.extend(terminal.records.iter().map(|(id, record)| Acknowledgement {
                    address: rex_core::server::canonical_address(self.endpoint()),
                    session: session.to_owned(),
                    block: block.to_owned(),
                    id: id.clone(),
                    record: record.clone(),
                    at,
                }));
            }
        }
        badge::acknowledge(reports, cx);
    }
}

pub(super) fn badge_event(event: &control::Event) -> bool {
    let control::Event::Server { event, .. } = event else { return true };
    match event["type"].as_str() {
        Some("session_created" | "session_destroyed" | "session_moved") => true,
        Some("session_event") => {
            let inner = &event["payload"]["event"];
            match inner["type"].as_str() {
                Some("session_view_changed" | "window_closed" | "block_closed" | "session_label_changed") => true,
                Some("block_event") => matches!(
                    inner["payload"]["name"].as_str(),
                    Some("program_status_changed" | "program_status_removed")
                ),
                _ => false,
            }
        }
        _ => false,
    }
}
