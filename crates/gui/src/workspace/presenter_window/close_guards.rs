//! Close receipts outlive the native window that initiated them.

use super::{Identity, Workspace};
use rex_core::{server::canonical_address, view::SessionView};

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
}

impl Workspace {
    pub(in crate::workspace) fn settle_presenter_undo(
        &mut self,
        session: &str,
        tab: Option<&str>,
        block: Option<&str>,
    ) {
        if self.presenter_windows.closes.pending.is_empty() {
            return;
        }
        let attachment = Identity::new(self.incarnation(), self.endpoint(), session);
        let endpoint = canonical_address(self.endpoint());
        self.presenter_windows.closes.pending.retain(|(_, address)| match address {
            Address::Tab { endpoint: host, session: owner, tab: id } => {
                !(block.is_none() && *host == endpoint && owner == session && tab == Some(id))
            }
            Address::Pane { attachment: owner, block: id, .. } => !(*owner == attachment && block == Some(id)),
        });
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
