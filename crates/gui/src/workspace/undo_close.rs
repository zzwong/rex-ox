use gpui_kit::Context;
use rex_core::session::close;
use serde_json::Value;

use super::{Ordered, Workspace, switching::SessionTarget};

pub enum UndoOutcome {
    Restored(String),
    Empty,
    Failed(String),
}

pub(super) fn undo_result(result: anyhow::Result<Value>) -> UndoOutcome {
    match close::restored(result) {
        Ok(Some(restored)) => UndoOutcome::Restored(restored.session),
        Ok(None) => UndoOutcome::Empty,
        Err(e) => UndoOutcome::Failed(format!("Undo Close: {e:#}")),
    }
}

impl Workspace {
    pub(super) fn finish_undo_close(&mut self, navigation: u64, outcome: UndoOutcome) {
        match outcome {
            UndoOutcome::Empty => self.toast("Nothing to reopen", false),
            UndoOutcome::Failed(error) => self.toast(error, true),
            UndoOutcome::Restored(session) => {
                self.ending.remove(&session);
                self.toast("Reopened", false);
                if navigation == self.navigation {
                    self.show_session(session, SessionTarget::Restored);
                }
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

    pub(crate) fn queue_close(&mut self, close: crate::closing::UndoableClose) -> bool {
        let Some(tx) = self.ordered_tx.clone() else { return false };
        let focus = close.may_change_stage_focus(self).then(|| self.expect_compound_focus()).flatten();
        tx.send(Ordered::Close(close, focus)).is_ok()
    }

    /// Pin close and undo to the socket the workspace has accepted.
    pub(crate) fn close_connection(&self) -> Option<u64> {
        let connection = self.accepted_epoch();
        self.current_control(connection).then_some(connection)
    }

    pub(crate) fn queue_undoable_close(&mut self, connection: u64, method: &'static str, payload: Value) {
        #[cfg(any(test, feature = "terminal-bench"))]
        if payload["session_id"] == self.shown_id() {
            let handled = match method {
                "block.close" => {
                    payload["block_id"].as_str().is_some_and(|block| self.queue_lent_pane_close(block, connection))
                }
                "session.close_window" => {
                    payload["window_id"].as_str().is_some_and(|tab| self.queue_presented_tab_close(tab, connection))
                }
                _ => false,
            };
            if handled {
                return;
            }
        }
        self.queue_close(crate::closing::UndoableClose::new(method, payload, connection));
    }

    pub(crate) fn close_ordered(&mut self, method: &'static str, payload: Value) {
        if let Some(connection) = self.close_connection() {
            self.queue_undoable_close(connection, method, payload);
        }
    }
}

#[cfg(test)]
mod tests;
