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
    pub(crate) fn restart_host(
        &self,
        window: &gpui_kit::Window,
        consent: crate::attachments::UndoConsent,
        cx: &gpui_kit::App,
    ) -> Result<&crate::settings::remote_control::HostIdentity, crate::updates::restart::Blocked> {
        use crate::updates::restart::Blocked;
        if self.is_quick_terminal() {
            return Err(Blocked::Quick);
        }
        if self.started_via_cli_server || self.launch_window {
            return Err(Blocked::Unmanaged);
        }
        if self.restart_blocked_by_transfer(cx)
            || self.float_tab_in_progress()
            || self.ordered_tx.as_ref().is_some_and(|q| q.pane_drop_pending())
        {
            return Err(Blocked::Transfers);
        }
        if self.restart_blocked_by_forward() {
            return Err(Blocked::Forwards);
        }
        if self.presenters.has_assignments() || self.presenter_closes.has_pending() {
            return Err(Blocked::Detached);
        }
        if self.quick_dialog_open(window)
            || self.palette.is_some()
            || self.rename.is_some()
            || self.switcher.is_some()
            || self.pending_action.is_some()
            || self.pending_transfer_input.is_some()
            || self.onboarding_agents_installing
        {
            return Err(Blocked::Dialog);
        }
        // Check the ordering receipt first: the worker holds it until
        // it has handed off to the lane or discarded the request.
        if self.focus_order.pane_input_pending(self.accepted_epoch())
            || self.input.as_ref().is_some_and(|input| input.has_pending_input())
        {
            return Err(Blocked::Input);
        }
        // The worker records the hold before clearing the pending close.
        if self.ordered_tx.as_ref().is_some_and(|q| q.close_pending()) {
            return Err(Blocked::UndoClose);
        }
        if let Some(block) = self.attachments.as_ref().and_then(|a| a.undo_block(consent)) {
            return Err(match block {
                crate::attachments::UndoBlock::Unconfirmed => Blocked::UnconfirmedClose,
                crate::attachments::UndoBlock::Lost => Blocked::LostClose,
                crate::attachments::UndoBlock::Held => Blocked::UndoClose,
            });
        }
        if self.switches.host.is_some()
            || self.switches.deferred_reopen.is_some()
            || self.switches.pause_fallback.is_some()
            || self.pending_attach.is_some()
            || self.is_switching()
            || self.switches.next.is_some()
            || self.switch_input_waiting()
            || self.main_tab_creation_pending()
            || self.main_window_input_pending()
            || self.post_restore.is_some()
            || !matches!(self.status(), Link::Up)
            || self.last_direct_epoch() != self.accepted_epoch()
            || self.shown_command_target().is_none()
            || self.shown_id().is_empty()
        {
            return Err(Blocked::Attachment);
        }
        let host = self.remote_control.host().ok_or(Blocked::Host)?;
        if self.settings.remote_control_source(&self.local_server, self.endpoint()).as_ref() != Some(host)
            || self.settings.is_host_paused(self.endpoint())
        {
            return Err(Blocked::Host);
        }
        Ok(host)
    }

    pub(crate) fn input_progress(&self) -> (u64, u64) {
        (self.incarnation(), self.input.as_ref().map_or(0, |input| input.submissions()))
    }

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
