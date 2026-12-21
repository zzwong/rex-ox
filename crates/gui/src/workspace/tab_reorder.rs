use rex_core::{control, session, view::SessionView};
use serde_json::{Value, json};

use crate::chrome::tab_drag::{Confirmed, Move as TabMove, Replied};

use super::{Msg, Workspace};

impl Workspace {
    pub(crate) fn submit_tab_reorder(&mut self, session: String, movement: TabMove) {
        if self.is_quick_terminal() {
            return;
        }
        // A drop while the last move waits goes out when it resolves, so it is
        // neither lost nor sent over an order the server has not applied.
        if self.tab_reorder.pending(&session) {
            self.tab_reorder.queue(session, movement);
            return;
        }
        let (control_id, connection) = (self.incarnation(), self.accepted_epoch());
        if !self.current_control(connection) {
            return;
        }
        let Some(ctl) = self.installed_control().cloned() else { return };
        let ids: Vec<&str> = if session == self.shown_id() {
            self.snapshot().windows().filter_map(|w| w.id()).collect()
        } else if let Some(crate::sidebar::SessionTabsState::Loaded { tabs, .. }) = self.sidebar_state.tabs_of(&session)
        {
            tabs.iter().map(|t| t.id.as_str()).collect()
        } else {
            return;
        };
        if !tab_move_changes_order(&ids, &movement) {
            return;
        }
        let mut payload = json!({"session_id": session, "window_id": movement.tab});
        if let Some(before) = &movement.before {
            payload["before_window_id"] = json!(before);
        }
        let token = self.tab_reorder.submit(session.clone(), movement);
        let tx = self.msg_tx.clone();
        // Queue the mutation at drop time, ahead of the next navigation command.
        let reply = ctl.request_on_connection(connection, "session.move_window", payload);
        self.rt.spawn(async move {
            let result = match reply.await {
                Ok(reply) => reply["revision"].as_u64().ok_or_else(|| "Missing tab order revision".to_owned()),
                Err(e) if control::is_unanswered(&e) => Err("Tab reorder was not confirmed".to_owned()),
                Err(e) => Err(format!("Could not reorder tab: {e:#}")),
            };
            let revision = result.as_ref().ok().copied();
            let _ = tx.send(Msg::TabReordered { control_id, connection, session: session.clone(), token, result });
            let Some(revision) = revision else { return };
            // The event can deliver this view first. This read also covers
            // a successful no-op, for which there may be no event.
            let view = ctl
                .call_on_connection(connection, "session.view", json!({"session_id": session}))
                .await
                .map(session::unwrap_view)
                .ok()
                .filter(|view| SessionView::of(view).supersedes(&session, revision));
            let _ = tx.send(Msg::TabOrderView { control_id, connection, session, token, view });
        });
    }

    /// The shown session's tab ids in the order the window draws, including a
    /// drop the server has not echoed back yet.
    pub(crate) fn shown_tab_order(&self) -> Vec<&str> {
        let mut ids: Vec<&str> = self.snapshot().windows().filter_map(|w| w.id()).collect();
        self.tab_reorder.project(self.shown_id(), &mut ids, |id| id);
        ids
    }

    pub(super) fn observe_tab_order(&mut self, session: &str) {
        if session == self.shown_id() {
            self.tab_reorder.observe(session, self.view_floor());
        } else if let Some(crate::sidebar::SessionTabsState::Loaded { revision, .. }) =
            self.sidebar_state.tabs_of(session)
        {
            self.tab_reorder.observe(session, *revision);
        }
        self.resolve_tab_reorder(session);
    }

    /// Reads a tab mutation's session again, through the path any other view takes.
    pub(super) fn refresh_tab_session(&mut self, session: &str, revision: u64) {
        if session == self.shown_id() {
            self.refresh_view();
        } else {
            self.request_session_view(session, revision);
        }
    }

    /// Sends a drop that waited for the last move to resolve.
    fn resolve_tab_reorder(&mut self, session: &str) {
        if self.tab_reorder.pending(session) {
            return;
        }
        if let Some(movement) = self.tab_reorder.take_queued(session) {
            self.submit_tab_reorder(session.to_owned(), movement);
        }
    }

    pub(super) fn finish_tab_reorder(&mut self, live: bool, session: String, token: u64, result: Result<u64, String>) {
        match self.tab_reorder.reply(live, &session, token, result) {
            Replied::Moved => self.observe_tab_order(&session),
            Replied::Failed(error) => {
                self.toast(error, true);
                self.resolve_tab_reorder(&session);
            }
            Replied::Stale => {}
        }
    }

    pub(super) fn finish_tab_order_view(&mut self, live: bool, session: String, token: u64, view: Option<Value>) {
        let view = view.filter(|view| !self.older_than_tab_transfer(&session, view));
        match self.tab_reorder.confirm(live, &session, token, view) {
            Confirmed::View(view) if session == self.shown_id() => self.on_view(view),
            Confirmed::View(view) if !self.sessions.is_loaded() || self.sessions.position(&session).is_some() => {
                self.note_badge_session_view(&session, &view);
                self.sidebar_state.cache_view(&session, &view);
                self.refresh_cached_pane_hosts();
                self.observe_tab_order(&session);
            }
            Confirmed::View(_) => {
                // The session left while its move was in flight.
                self.tab_reorder.fail(&session, token);
                self.resolve_tab_reorder(&session);
            }
            // Keep the confirmed order and let the next view resolve the queue.
            Confirmed::Refresh => self.refresh_tab_session(&session, u64::MAX),
            Confirmed::Stale => {}
        }
    }
}

/// Whether a drop asks for a change the server can make: the tab must be
/// there, and something must move. A drop back onto its own place, or past a
/// neighbour the server no longer has, is not a request.
fn tab_move_changes_order(ids: &[&str], movement: &TabMove) -> bool {
    let Some(from) = ids.iter().position(|id| *id == movement.tab) else { return false };
    let before = movement.before.as_deref();
    if before == Some(movement.tab.as_str()) || (before.is_none() && from + 1 == ids.len()) {
        return false;
    }
    ids.get(from + 1).copied() != before && before.is_none_or(|id| ids.contains(&id))
}

#[cfg(test)]
mod tests;
