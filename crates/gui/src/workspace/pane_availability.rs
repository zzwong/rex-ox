//! Unavailable panes (Rex API r42+): keep place and focus, discard input, never restart the plugin.

use gpui_kit::Context;
use rex_core::availability::{Availability, Change};
use serde_json::Value;

use super::Workspace;

impl Workspace {
    /// A block's availability as shown in this window, including windows presenting it.
    pub(crate) fn pane_availability(&self, block: &str) -> Option<Availability> {
        let connection = self.accepted_epoch();
        if !self.availability_enabled(connection) {
            return None;
        }
        self.pane_availability.current(connection, self.displayed.shown_id(), self.displayed.snapshot(), block)
    }

    fn connection_revision(&self, connection: u64) -> Option<u64> {
        if let Some(ctl) = self.installed_control().filter(|ctl| ctl.is_up())
            && let Some(info) = ctl.connection_info()
        {
            return Some(info.revision);
        }
        if self.pane_availability_incarnation != self.incarnation() {
            return None;
        }
        self.pane_availability.revision(connection)
    }

    /// Drops reports kept for a control this root has since replaced.
    pub(super) fn sync_pane_availability_control(&mut self) {
        let incarnation = self.incarnation();
        if self.pane_availability_incarnation == incarnation {
            return;
        }
        self.pane_availability_incarnation = incarnation;
        self.clear_pane_availability();
    }

    fn clear_pane_availability(&mut self) {
        self.pane_availability.clear();
        self.sync_unavailable_input();
    }

    fn availability_enabled(&self, connection: u64) -> bool {
        self.connection_revision(connection).is_some_and(rex_core::availability::supports)
    }

    /// The admitted view is the authority over what events reported.
    pub(super) fn settle_pane_availability(&mut self) {
        self.sync_pane_availability_control();
        let connection = self.accepted_epoch();
        match self.connection_revision(connection).filter(|&r| rex_core::availability::supports(r)) {
            Some(revision) => {
                self.pane_availability.settle(
                    connection,
                    self.displayed.shown_id(),
                    self.displayed.snapshot(),
                    revision,
                );
            }
            None => self.pane_availability.clear(),
        }
        self.sync_unavailable_input();
    }

    pub(super) fn forget_pane_availability(&mut self, block: &str) {
        self.sync_pane_availability_control();
        self.pane_availability.forget(block);
        self.sync_unavailable_input();
    }

    /// Records expected focus early so keys typed before the view arrives are checked against it.
    pub(super) fn set_input_focus(&self, connection: u64, session: &str, block: Option<&str>) {
        if let Some(input) = &self.input {
            input.set_focus(connection, session, block);
        }
    }

    /// Handles a `block_availability_changed` event from the accepted live socket only.
    pub(super) fn on_block_availability(&mut self, connection: u64, payload: &Value, cx: &mut Context<Self>) {
        self.sync_pane_availability_control();
        if !self.current_control(connection) || !self.availability_enabled(connection) {
            return;
        }
        let Some(revision) = self.connection_revision(connection) else { return };
        let shown = self.displayed.shown_id().to_owned();
        let Some(change) =
            self.pane_availability.note(connection, &shown, self.displayed.snapshot(), payload, revision)
        else {
            return;
        };
        self.sync_unavailable_input();
        self.validate_file_drag();
        self.retire_file_targets_if_moved();
        if let Change::Recovered(_) = change {
            self.refresh_view();
        }
        cx.notify();
    }

    fn sync_unavailable_input(&mut self) {
        self.note_directional_hold_availability();
        if let Some(tx) = &self.ordered_tx {
            tx.undo_input.observe(self);
        }
        let Some(input) = &self.input else { return };
        let connection = self.accepted_epoch();
        let shown = self.displayed.shown_id();
        let view = self.displayed.snapshot();
        let (blocks, focused) = if self.availability_enabled(connection) {
            (self.pane_availability.unavailable(connection, shown, view), self.server_focused_block())
        } else {
            (Default::default(), None)
        };
        input.set_unavailable(connection, blocks, Some((connection, shown, focused.as_deref())));
    }
}

#[cfg(test)]
mod tests;
