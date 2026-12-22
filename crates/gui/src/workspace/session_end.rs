//! Decide whether a window closes or shows a successor when its session ends.

use super::displayed::ShownInventory;
use super::switching::{DestroyedSuccessor, SessionTarget};
use super::*;

#[derive(Debug, PartialEq)]
pub(super) enum ClosesWith {
    Never,
    /// Waits for the session the window creates.
    Created,
    /// The session, and the block that runs the command in it.
    Session {
        id: String,
        block: Option<String>,
    },
}

impl ClosesWith {
    /// Windows opened with `-e`, `--dir` or `--title` end with their session,
    /// as a terminal opened for one folder or program does.
    pub(super) fn for_opening(opening: &Opening) -> Self {
        match opening {
            Opening::NewSession(shell) if shell.launched => Self::Created,
            _ => Self::Never,
        }
    }

    pub(super) fn is(&self, session: &str) -> bool {
        matches!(self, Self::Session { id, .. } if id == session)
    }

    /// The launched pane's exit counts only in the session it was launched
    /// in. Moved elsewhere, it is a pane like any other there.
    pub(super) fn fresh_ends(&self, shown: &str) -> crate::closing::Ends {
        let mut ends = crate::closing::Ends::default();
        if let Self::Session { id, block: Some(block) } = self
            && id == shown
        {
            ends.launched(block);
        }
        ends
    }
}

impl Workspace {
    /// Notes where the shown session sits in the list, or, if the list
    /// says it's gone, asks the server: a session this window just made
    /// may not be in the list yet.
    pub(super) fn check_shown(&mut self) {
        if self.role == WorkspaceRole::Quick && self.was_destroyed() {
            return;
        }
        match self.displayed.observe_inventory(&self.sessions) {
            ShownInventory::Listed => return,
            ShownInventory::ListedAfterDestroy => {
                let connection = self.accepted_epoch();
                let receipt = &mut self.connection_receipt;
                if let Some((id, target)) = self.switches.inventory_restore(&self.displayed, connection, || {
                    receipt.supersede(AttemptKind::Session);
                }) {
                    self.show_session(id, target);
                }
                return;
            }
            ShownInventory::Missing => {}
        }
        let switching = self.is_switching();
        let Some(ctl) = self.control_state.installed() else { return };
        let Some(session) = self.displayed.begin_missing_probe(&self.sessions, switching) else { return };
        let (ctl, tx, connection) = (ctl.clone(), self.msg_tx.clone(), self.accepted_epoch());
        self.rt.spawn(async move {
            let r = ctl.call_on_connection(connection, "session.view", json!({"session_id": session})).await;
            let gone = r.is_err_and(|e| e.to_string().starts_with("session_not_found"));
            let _ = tx.send(Msg::Probed { connection, session, gone });
        });
    }

    /// Notes the launch session and the block that runs its first terminal,
    /// whose exit then counts as closing the last tab.
    pub(super) fn arm_close_with_session(&mut self, session_id: &str, view: &Value) {
        if self.closes_with_session != ClosesWith::Created {
            return;
        }
        let mut tabs = session::windows(view);
        let mut blocks = tabs.next().into_iter().flat_map(session::window_blocks);
        let block = blocks.next().and_then(|b| b["block_id"].as_str()).map(str::to_owned);
        let sole = blocks.next().is_none() && tabs.next().is_none();
        self.closes_with_session = ClosesWith::Session { id: session_id.to_owned(), block: block.filter(|_| sole) };
        self.ends = self.closes_with_session.fresh_ends(session_id);
    }

    pub(crate) fn closes_with(&self, session: &str) -> bool {
        self.closes_with_session.is(session)
    }

    pub(super) fn quick_session_destroyed(&mut self, cx: &mut Context<Self>) {
        if quick_session::forget_if_current(self.endpoint(), self.shown_id()).is_err() {
            eprintln!("rex-gui: could not clear the Quick Terminal session");
        }
        self.close_with_session(cx);
    }

    /// The command this window was opened for has ended with its session,
    /// so the window closes rather than show another session.
    pub(super) fn close_with_session(&mut self, cx: &mut Context<Self>) {
        self.closes_with_session = ClosesWith::Never;
        let handle = self.surface.window_handle;
        cx.defer(move |cx| {
            let _ = handle.update(cx, |root, window, cx| {
                if let Ok(ws) = root.downcast::<Self>() {
                    ws.update(cx, |ws, cx| ws.command_in(Command::CloseWindow, window, cx));
                }
            });
        });
    }

    pub(crate) fn forget_move_handover(&mut self, session: &str) {
        self.tab_transfers.handover.take_if(|h| h.scope.session == session);
    }

    /// The shown session is gone: show the one that took its place in the
    /// list, or the one before it, or a new one, but make at most one.
    pub(super) fn shown_session_closed(&mut self) {
        if !self.switches.is_handover_from(self.displayed.shown_id()) {
            let warn = !self.ending.contains(self.displayed.shown_id());
            self.toast(format!("{} was closed", self.session_label()), warn);
        }
        let handover = self.tab_transfers.handover.take().filter(|h| {
            self.can_follow_moved_tab(h)
                && self.is_other_tab_session(&h.destination)
                && self.sessions.position(&h.destination).is_some()
        });
        let successor = self.displayed.successor(&self.sessions);
        let preferred = handover.as_ref().map(|h| h.destination.as_str());
        match self.switches.next_after_destroy(self.displayed.shown_id(), preferred.or(successor)) {
            Some(DestroyedSuccessor::Switch(id)) => {
                let target = handover.map_or(SessionTarget::Show(None), |h| SessionTarget::HandoverTab {
                    tab: h.tab,
                    fallback_to_session: successor == Some(id.as_str()),
                });
                self.show_session(id, target);
            }
            Some(DestroyedSuccessor::Create) => self.replace_last_session(),
            None => return,
        }
        self.switches.record_handover_attempt();
    }
}
