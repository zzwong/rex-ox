//! Read-only workspace facts. Liveness, an accepted Back, direct attachment
//! evidence and the shown snapshot answer different questions.

use rex_core::{control::Control, view::SessionView};

use super::{Link, Workspace};

impl Workspace {
    /// This root's endpoint, even while offline or switching hosts.
    pub(crate) fn endpoint(&self) -> &str {
        &self.server
    }

    /// The installed handle, which may be down or on an unobserved socket.
    pub(crate) fn installed_control(&self) -> Option<&Control> {
        self.ctl.as_ref()
    }

    pub fn is_connected(&self) -> bool {
        self.installed_control().is_some_and(Control::is_up)
    }

    pub(crate) fn status(&self) -> &Link {
        &self.link
    }

    /// The last socket accepted by the UI, not necessarily the live socket.
    pub(crate) fn accepted_epoch(&self) -> u64 {
        self.control_connection
    }

    /// Identifies an installation within this root, not a reconnect or a root replacement.
    pub(crate) fn incarnation(&self) -> u64 {
        self.control_incarnation
    }

    /// Last direct evidence, not a grant to send on the live socket.
    #[cfg_attr(not(any(test, feature = "terminal-a11y-viewport-lab")), allow(dead_code))]
    pub(crate) fn last_direct_epoch(&self) -> u64 {
        self.attachment_connection
    }

    pub(crate) fn forward_connection_ready(&self) -> bool {
        self.forward_connection().is_some()
    }

    pub(crate) fn forward_connection(&self) -> Option<u64> {
        let accepted = self.accepted_epoch();
        self.current_control(accepted).then_some(accepted)
    }

    pub(crate) fn current_control(&self, connection: u64) -> bool {
        self.accepted_epoch() == connection
            && self.installed_control().is_some_and(|ctl| ctl.is_up() && ctl.connection() == connection)
    }

    pub(crate) fn current_control_revision(&self) -> Option<u64> {
        let info = self.installed_control()?.connection_info()?;
        // The supervisor can publish a new welcome before the GUI sees Back.
        self.current_control(self.accepted_epoch()).then_some(info.revision)
    }

    /// The shown identity can outlive its attachment and can differ from a queued selection.
    pub(crate) fn shown_id(&self) -> &str {
        &self.session_id
    }

    /// The last installed JSON (via `raw()` if needed), which can be stale.
    pub(crate) fn snapshot(&self) -> SessionView<'_> {
        SessionView::of(&self.view)
    }

    /// The admission floor can reset while the last snapshot remains on screen.
    pub(crate) fn view_floor(&self) -> u64 {
        self.revision
    }

    pub(crate) fn announced_after(&self, session: &str, revision: u64) -> bool {
        self.view_revisions.newer_than(session, revision)
    }

    pub(crate) fn was_destroyed(&self) -> bool {
        self.shown_destroyed
    }

    /// Back and a change of shown ID can replace this watch even at the same revision.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn view_progress(&self) -> tokio::sync::watch::Receiver<u64> {
        self.paste_view.subscribe()
    }
}
