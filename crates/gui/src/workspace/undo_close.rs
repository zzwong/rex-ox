use gpui_kit::Context;
use rex_core::session::close;
use serde_json::Value;

use super::{Ordered, Workspace, switching::SessionTarget};

pub enum UndoOutcome {
    Restored {
        session: String,
        tab: Option<String>,
    },
    RestoredPane {
        session: String,
        block: String,
    },
    Empty,
    Failed(String),
    Group {
        kind: crate::closing::BulkKind,
        total: usize,
        returned: usize,
        restored: Vec<UndoOutcome>,
        unanswered: bool,
        failure: Option<String>,
    },
}

pub(super) fn undo_result(result: anyhow::Result<Value>) -> UndoOutcome {
    match close::restored(result) {
        Ok(Some(restored)) => match restored.block {
            Some(block) => UndoOutcome::RestoredPane { session: restored.session, block },
            None => UndoOutcome::Restored { session: restored.session, tab: restored.window },
        },
        Ok(None) => UndoOutcome::Empty,
        Err(e) => UndoOutcome::Failed(format!("Undo Close: {e:#}")),
    }
}

fn group_message(
    kind: crate::closing::BulkKind,
    total: usize,
    returned: usize,
    unanswered: bool,
    failure: Option<String>,
) -> (String, bool) {
    if unanswered {
        return (
            format!("Reopened {returned} {}. The server did not answer about the rest.", kind.noun(returned)),
            true,
        );
    }
    if let Some(failure) = failure {
        let message =
            if returned == 0 { failure } else { format!("Reopened {returned} {}. {failure}", kind.noun(returned)) };
        return (message, true);
    }
    if returned == total {
        (format!("Reopened {total} {}", kind.noun(total)), false)
    } else {
        (format!("Reopened {returned} of {total} {}", kind.noun(total)), false)
    }
}

impl Workspace {
    fn settle_undo_restored(&mut self, outcome: UndoOutcome, cx: &mut Context<Self>) -> Option<String> {
        match outcome {
            UndoOutcome::Restored { session, tab } => {
                self.settle_presenter_undo(&session, tab.as_deref(), None);
                // Close and Undo can both finish before a view without the tab arrives.
                if session == self.shown_id()
                    && let Some(token) = tab.as_deref().and_then(|tab| self.presented_tab(tab))
                {
                    self.restore_presented_tab(token, cx);
                }
                Some(session)
            }
            UndoOutcome::RestoredPane { session, block } => {
                self.settle_presenter_undo(&session, None, Some(&block));
                Some(session)
            }
            _ => None,
        }
    }

    pub(super) fn finish_undo_close(&mut self, navigation: u64, outcome: UndoOutcome, cx: &mut Context<Self>) {
        let group = match outcome {
            UndoOutcome::Empty => return self.toast("Nothing to reopen", false),
            UndoOutcome::Failed(error) => return self.toast(error, true),
            UndoOutcome::Restored { .. } | UndoOutcome::RestoredPane { .. } => {
                let session = self.settle_undo_restored(outcome, cx);
                if let Some(session) = &session {
                    self.ending.remove(session);
                }
                self.toast("Reopened", false);
                if navigation == self.navigation
                    && let Some(session) = session
                {
                    self.show_session(session, SessionTarget::Restored);
                }
                return;
            }
            UndoOutcome::Group { kind, total, returned, restored, unanswered, failure } => {
                (kind, total, returned, restored, unanswered, failure)
            }
        };
        let (kind, total, returned, restored, unanswered, failure) = group;
        let mut session = None;
        for item in restored {
            if let Some(settled) = self.settle_undo_restored(item, cx) {
                session = Some(settled);
            }
        }
        let (message, warn) = group_message(kind, total, returned, unanswered, failure);
        self.toast(message, warn);
        if let Some(session) = session {
            self.ending.remove(&session);
            if navigation == self.navigation {
                self.show_session(session, SessionTarget::Restored);
            }
        }
    }

    pub(super) fn undo_close(&mut self, cx: &mut Context<Self>) {
        let Some(connection) = self.close_connection() else {
            self.toast(crate::commands::UNDO_CLOSE_DISCONNECTED, false);
            cx.notify();
            return;
        };
        if let Some(tx) = self.ordered_tx.clone() {
            let focus = self.expect_compound_focus();
            let sent = self.focus_order.track(connection);
            let settled = self.remote_control.track_undo();
            let _ = tx.send(Ordered::UndoClose { connection, navigation: self.navigation, sent, settled, focus });
        }
    }

    /// Pin close and undo to the socket the workspace has accepted.
    pub(crate) fn close_connection(&self) -> Option<u64> {
        let connection = self.accepted_epoch();
        self.current_control(connection).then_some(connection)
    }

    pub(crate) fn queue_undoable_close(&mut self, connection: u64, method: &'static str, payload: Value) {
        if !self.allows_quick_rpc(method, &payload) {
            return;
        }
        let handled = match method {
            "session.close_window" => payload["session_id"]
                .as_str()
                .zip(payload["window_id"].as_str())
                .is_some_and(|(session, tab)| self.queue_presented_tab_close(session, tab, connection)),
            _ => false,
        };
        if handled {
            return;
        }
        let mut close = crate::closing::UndoableClose::new(method, payload, connection, self.implicit_end.clone());
        if self.is_quick_terminal() {
            let Some((_, block, _)) = close.pane_address() else { return };
            let Some(target) = self.quick_pane_target(block) else { return };
            close = close.for_surface(target);
        }
        self.queue_close(close);
    }

    pub(crate) fn close_ordered(&mut self, method: &'static str, payload: Value) {
        if let Some(connection) = self.close_connection() {
            self.queue_undoable_close(connection, method, payload);
        }
    }
}

#[cfg(test)]
mod tests;
