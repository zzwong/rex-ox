//! Read-only workspace facts. Liveness, an accepted Back, direct attachment
//! evidence and the shown snapshot answer different questions.

use rex_core::{control::Control, view::SessionView};

use super::{Link, Workspace};

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ShownCommandTarget {
    pub(crate) session: String,
    pub(crate) connection: u64,
    incarnation: u64,
}

impl ShownCommandTarget {
    pub(crate) fn is_current(&self, ws: &Workspace) -> bool {
        self.session == ws.shown_id()
            && self.incarnation == ws.incarnation()
            && ws.current_control(self.connection)
            && !ws.was_destroyed()
    }
}

impl Workspace {
    pub(crate) fn shown_command_target(&self) -> Option<ShownCommandTarget> {
        let target = ShownCommandTarget {
            session: self.shown_id().to_owned(),
            connection: self.accepted_epoch(),
            incarnation: self.incarnation(),
        };
        target.is_current(self).then_some(target)
    }

    pub(crate) fn main_focused_block(&self) -> Option<&str> {
        self.snapshot().window(self.main_tab_id()?)?.focused_block_id().filter(|block| !self.main_pane_is_lent(block))
    }

    /// This root's endpoint, even while offline or switching hosts.
    pub(crate) fn endpoint(&self) -> &str {
        self.control_state.endpoint()
    }

    /// The installed handle, which may be down or on an unobserved socket.
    pub(crate) fn installed_control(&self) -> Option<&Control> {
        self.control_state.installed()
    }

    pub fn is_connected(&self) -> bool {
        self.installed_control().is_some_and(Control::is_up)
    }

    pub(crate) fn status(&self) -> &Link {
        self.control_state.status()
    }

    /// The last socket accepted by the UI, not necessarily the live socket.
    pub(crate) fn accepted_epoch(&self) -> u64 {
        self.control_state.accepted_epoch()
    }

    /// Identifies an installation within this root, not a reconnect or a root replacement.
    pub(crate) fn incarnation(&self) -> u64 {
        self.control_state.incarnation()
    }

    /// Last direct evidence, not a grant to send on the live socket.
    pub(crate) fn last_direct_epoch(&self) -> u64 {
        self.displayed.last_direct_epoch()
    }

    pub(crate) fn forward_connection_ready(&self) -> bool {
        self.forward_connection().is_some()
    }

    pub(crate) fn forward_connection(&self) -> Option<u64> {
        let accepted = self.accepted_epoch();
        self.current_control(accepted).then_some(accepted)
    }

    pub(crate) fn current_control(&self, connection: u64) -> bool {
        self.control_state.is_current(connection)
    }

    pub(crate) fn current_control_revision(&self) -> Option<u64> {
        self.control_state.current_revision()
    }

    /// The shown identity can outlive its attachment and can differ from a queued selection.
    pub(crate) fn shown_id(&self) -> &str {
        self.displayed.shown_id()
    }

    /// The last installed JSON (via `raw()` if needed), which can be stale.
    pub(crate) fn snapshot(&self) -> SessionView<'_> {
        self.displayed.snapshot()
    }

    pub(super) fn navigation_generation(&self) -> u64 {
        self.navigation
    }

    /// The admission floor can reset while the last snapshot remains on screen.
    pub(crate) fn view_floor(&self) -> u64 {
        self.displayed.view_floor()
    }

    pub(crate) fn announced_after(&self, session: &str, revision: u64) -> bool {
        self.displayed.announcements().newer_than(session, revision)
    }

    pub(super) fn pane_is_closed(&self, id: &str) -> bool {
        self.terminals.is_suppressed(id)
    }

    pub(crate) fn was_destroyed(&self) -> bool {
        self.displayed.was_destroyed()
    }

    /// Back and a change of shown ID can replace this watch even at the same revision.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn view_progress(&self) -> tokio::sync::watch::Receiver<u64> {
        self.displayed.view_progress()
    }
}
