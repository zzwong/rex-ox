//! Panes the server reports unavailable (Rex API r42+).
//!
//! The pane keeps its place, size and focus. Its content says why it can't
//! be used, and terminal input for it is discarded until it is back. The
//! client never restarts the plugin behind it and never retries a call
//! to it on its own.

use gpui_kit::Context;
use rex_core::availability::{Availability, Change};
use serde_json::Value;

use super::Workspace;

impl Workspace {
    /// The block's availability as this window shows it, in the main
    /// window and in any window presenting it.
    pub(crate) fn pane_availability(&self, block: &str) -> Option<Availability> {
        self.pane_availability.current(
            self.accepted_epoch(),
            self.displayed.shown_id(),
            self.displayed.snapshot(),
            block,
        )
    }

    /// The admitted view is the authority over what events reported.
    pub(super) fn settle_pane_availability(&mut self) {
        self.pane_availability.settle(self.accepted_epoch(), self.displayed.shown_id(), self.displayed.snapshot());
        self.sync_unavailable_input();
    }

    pub(super) fn forget_pane_availability(&mut self, block: &str) {
        self.pane_availability.forget(block);
        self.sync_unavailable_input();
    }

    /// A `block_availability_changed` event about the shown session. Only
    /// the accepted live socket's events count, so a late one from a
    /// replaced connection changes nothing.
    pub(super) fn on_block_availability(&mut self, connection: u64, payload: &Value, cx: &mut Context<Self>) {
        if !self.current_control(connection) {
            return;
        }
        let shown = self.displayed.shown_id().to_owned();
        let Some(change) = self.pane_availability.note(connection, &shown, self.displayed.snapshot(), payload) else {
            return;
        };
        self.sync_unavailable_input();
        if let Change::Recovered(_) = change {
            // The block's row, and anything that changed with it, is read again.
            self.refresh_view();
        }
        cx.notify();
    }

    fn sync_unavailable_input(&self) {
        let Some(input) = &self.input else { return };
        let connection = self.accepted_epoch();
        let shown = self.displayed.shown_id();
        let view = self.displayed.snapshot();
        let focused = self.server_focused_block();
        input.set_unavailable(
            connection,
            self.pane_availability.unavailable(connection, shown, view),
            Some((connection, shown, focused.as_deref())),
        );
    }
}

#[cfg(test)]
mod tests;
