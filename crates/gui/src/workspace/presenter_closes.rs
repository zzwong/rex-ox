//! Close receipts outlive the native window that initiated them.

use gpui_kit::Context;
use rex_core::{server::canonical_address, view::SessionView};

use super::presenters::{Identity, Scope, Token};
use super::{PresenterToken, SurfaceTarget, Workspace};

#[derive(Clone, Copy)]
pub(crate) struct CloseTicket(u64);

enum Address {
    Tab { endpoint: String, session: String, tab: String },
    Pane { attachment: Identity, block: String, state: PaneState },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PaneState {
    Pending,
    Closed,
    Absent,
}

#[derive(Default)]
pub(super) struct CloseGuards {
    last: u64,
    pending: Vec<(CloseTicket, Address)>,
}

impl CloseGuards {
    pub(super) fn tab_pending(&self, endpoint: &str, session: &str, tab: &str) -> bool {
        !self.pending.is_empty()
            && self.pending.iter().any(|(_, address)| {
                matches!(address, Address::Tab { endpoint: host, session: s, tab: t }
                    if s == session && t == tab && *host == canonical_address(endpoint))
            })
    }

    pub(super) fn next_ticket(&mut self) -> CloseTicket {
        self.last = self.last.checked_add(1).expect("presenter close ticket exhausted");
        CloseTicket(self.last)
    }

    pub(super) fn track_tab(&mut self, ticket: CloseTicket, endpoint: &str, session: String, tab: String) {
        self.pending.push((ticket, Address::Tab { endpoint: canonical_address(endpoint), session, tab }));
    }

    pub(super) fn pane_pending(&self, attachment: &Identity, block: &str) -> bool {
        self.pending.iter().any(|(_, address)| {
            matches!(address, Address::Pane { attachment: owner, block: id, .. } if owner == attachment && id == block)
        })
    }

    pub(super) fn track_pane(&mut self, ticket: CloseTicket, attachment: Identity, block: String) {
        self.pending.push((ticket, Address::Pane { attachment, block, state: PaneState::Pending }));
    }

    pub(super) fn settle(&mut self, ticket: CloseTicket) -> bool {
        let before = self.pending.len();
        self.pending.retain(|(id, _)| id.0 != ticket.0);
        self.pending.len() != before
    }

    pub(super) fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    pub(super) fn pane_closed(&mut self, ticket: CloseTicket) {
        if let Some((_, Address::Pane { state, .. })) = self.pending.iter_mut().find(|(id, _)| id.0 == ticket.0)
            && *state == PaneState::Pending
        {
            *state = PaneState::Closed;
        }
    }

    pub(super) fn admit(&mut self, endpoint: &str, attachment: &Identity, view: SessionView<'_>) {
        if !matches!(view.raw().get("windows"), Some(serde_json::Value::Array(_) | serde_json::Value::Null)) {
            return;
        }
        let endpoint = canonical_address(endpoint);
        self.pending.retain_mut(|(_, address)| match address {
            Address::Tab { endpoint: host, session, tab } => {
                !(view.session_id() == Some(session) && *host == endpoint && view.window(tab).is_none())
            }
            Address::Pane { attachment: owner, block, state } if owner == attachment && owner.matches_view(view) => {
                // Absence alone cannot distinguish a closed pane from a live, detached pane.
                match (*state, view.block(block).is_some()) {
                    (PaneState::Closed, false) => *state = PaneState::Absent,
                    (PaneState::Absent, true) => return false,
                    _ => {}
                }
                true
            }
            _ => true,
        });
    }

    pub(super) fn session_destroyed(&mut self, endpoint: &str, session: &str, attachment: &Identity) {
        let endpoint = canonical_address(endpoint);
        self.pending.retain_mut(|(_, address)| match address {
            Address::Tab { endpoint: host, session: owner, .. } => !(*host == endpoint && owner == session),
            Address::Pane { attachment: owner, state, .. } => {
                if owner == attachment {
                    *state = PaneState::Absent;
                }
                true
            }
        });
    }

    pub(super) fn connection_replaced(&mut self) {
        // A tab ticket prevents duplicate requests only on the socket that sent the close.
        self.pending.retain(|(_, address)| matches!(address, Address::Pane { .. }));
    }

    pub(super) fn fresh_client(&mut self) {
        self.pending.clear();
    }

    pub(super) fn settle_undo(
        &mut self,
        endpoint: &str,
        session: &str,
        attachment: &Identity,
        tab: Option<&str>,
        block: Option<&str>,
    ) {
        let endpoint = canonical_address(endpoint);
        self.pending.retain(|(_, address)| match address {
            Address::Tab { endpoint: host, session: owner, tab: id } => {
                !(block.is_none() && *host == endpoint && owner == session && tab == Some(id))
            }
            Address::Pane { attachment: owner, block: id, .. } => !(owner == attachment && block == Some(id)),
        });
    }
}

impl Workspace {
    pub(in crate::workspace) fn settle_presenter_undo(
        &mut self,
        session: &str,
        tab: Option<&str>,
        block: Option<&str>,
    ) {
        if !self.presenter_closes.has_pending() {
            return;
        }
        let attachment = Identity::new(self.incarnation(), self.endpoint(), session);
        let endpoint = self.endpoint().to_owned();
        self.presenter_closes.settle_undo(&endpoint, session, &attachment, tab, block);
    }

    pub(crate) fn presented_tab_close_pending(&self, token: PresenterToken) -> bool {
        matches!(self.presenters.scope(token), Some(Scope::Tab(tab))
            if self.presenter_closes.tab_pending(self.endpoint(), self.shown_id(), tab))
    }

    pub(crate) fn presented_tab_close_enabled(&self, token: PresenterToken) -> bool {
        matches!(self.presenters.scope(token), Some(Scope::Tab(tab))
            if !self.presented_tab_close_pending(token) && self.presented_close_connection(token, tab).is_some())
    }

    pub(crate) fn presented_close_settled(&mut self, ticket: CloseTicket, cx: &mut Context<Self>) {
        if self.presenter_closes.settle(ticket) {
            cx.notify();
        }
    }

    pub(crate) fn close_presented_tab(&mut self, tab: &str, token: PresenterToken, cx: &mut Context<Self>) {
        // A close click painted for an old assignment must not close a restored tab.
        if self.main_tab_id() == Some(tab)
            && self.presented_tab(tab) == Some(token)
            && self.presented_tab_close_enabled(token)
        {
            self.close_ordered(
                "session.close_window",
                serde_json::json!({"session_id": self.shown_id(), "window_id": tab}),
            );
            cx.notify();
        }
    }

    pub(super) fn presented_close_connection(&self, token: Token, tab: &str) -> Option<u64> {
        let connection = self.close_connection()?;
        let view = self.snapshot();
        (self.presenters.is_active()
            && self.last_direct_epoch() == connection
            && !self.was_destroyed()
            && self.presenter_identity().matches_view(view)
            && view.window(tab).is_some()
            && self.presented_tab(tab) == Some(token))
        .then_some(connection)
    }

    pub(super) fn queue_presented_tab_close(&mut self, session: &str, tab: &str, connection: u64) -> bool {
        if self.presenter_closes.tab_pending(self.endpoint(), session, tab) {
            return true;
        }
        let Some(token) = (session == self.shown_id()).then(|| self.presented_tab(tab)).flatten() else { return false };
        if self.presented_close_connection(token, tab) != Some(connection) {
            return true;
        }
        let ticket = self.presenter_closes.next_ticket();
        let close = crate::closing::UndoableClose::new(
            "session.close_window",
            serde_json::json!({"session_id": session, "window_id": tab}),
            connection,
            self.implicit_end.clone(),
        )
        .for_presenter(ticket);
        if self.queue_close(close) {
            let endpoint = self.endpoint().to_owned();
            self.presenter_closes.track_tab(ticket, &endpoint, session.into(), tab.into());
        }
        true
    }

    pub(super) fn queue_pane_window_close(&mut self, target: SurfaceTarget) {
        let close = crate::closing::UndoableClose::new(
            "block.close",
            serde_json::json!({"session_id": target.session, "block_id": target.block}),
            target.connection,
            self.implicit_end.clone(),
        )
        .for_surface(target);
        self.queue_close(close);
    }

    pub(super) fn queue_presenter_pane_close(&mut self, connection: u64, block: &str) {
        self.queue_close(crate::closing::UndoableClose::new(
            "block.close",
            serde_json::json!({"session_id": self.shown_id(), "block_id": block}),
            connection,
            self.implicit_end.clone(),
        ));
    }

    pub(super) fn reconcile_presenter_closes(&mut self) {
        if self.presenter_closes.has_pending() && self.last_direct_epoch() == self.accepted_epoch() {
            let attachment = self.presenter_identity();
            let endpoint = self.endpoint().to_owned();
            self.presenter_closes.admit(&endpoint, &attachment, self.displayed.snapshot());
        }
    }

    pub(super) fn presented_pane_closed(&mut self, ticket: CloseTicket) {
        self.presenter_closes.pane_closed(ticket);
        self.reconcile_presenter_closes();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[::core::prelude::v1::test]
    fn confirmed_pane_close_reconciles_only_after_absence_and_return_in_its_session() {
        let endpoint = "http://example.invalid";
        let owner = Identity::new(1, endpoint, "work");
        let pane_view = |session, blocks| {
            json!({"session_id": session, "windows": [{"window_id": "tab", "layers": [{
                "layer_id": "layer", "blocks": blocks
            }]}]})
        };
        let present = pane_view("work", json!([{"block_id": "pane"}]));
        let absent = pane_view("work", json!([]));
        let other = pane_view("other", json!([]));
        let mut guards = CloseGuards::default();
        let ticket = guards.next_ticket();
        guards.track_pane(ticket, owner.clone(), "pane".into());
        guards.admit(endpoint, &owner, SessionView::of(&absent));
        guards.admit(endpoint, &owner, SessionView::of(&present));
        assert!(guards.pane_pending(&owner, "pane"), "detaching is not confirmation of a close");
        guards.pane_closed(ticket);
        guards.admit(endpoint, &owner, SessionView::of(&other));
        guards.admit(endpoint, &owner, SessionView::of(&present));
        assert!(guards.pane_pending(&owner, "pane"), "another session cannot prove absence");
        guards.admit(endpoint, &owner, SessionView::of(&absent));
        assert!(guards.pane_pending(&owner, "pane"));
        guards.admit(endpoint, &owner, SessionView::of(&present));
        assert!(!guards.pane_pending(&owner, "pane"));
    }
}
