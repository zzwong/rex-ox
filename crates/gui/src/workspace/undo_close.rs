use gpui_kit::Context;
use rex_core::session::close;
use serde_json::Value;

use super::{Ordered, Workspace, switching::SessionTarget};

pub enum UndoOutcome {
    Restored { session: String, tab: Option<String> },
    RestoredPane { session: String, block: String },
    Empty,
    Failed(String),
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

impl Workspace {
    pub(super) fn finish_undo_close(&mut self, navigation: u64, outcome: UndoOutcome, cx: &mut Context<Self>) {
        let session = match outcome {
            UndoOutcome::Empty => return self.toast("Nothing to reopen", false),
            UndoOutcome::Failed(error) => return self.toast(error, true),
            UndoOutcome::Restored { session, tab } => {
                self.settle_presenter_undo(&session, tab.as_deref(), None);
                // Close and Undo can both finish before a view without the tab arrives.
                if session == self.shown_id()
                    && let Some(token) = tab.as_deref().and_then(|tab| self.presented_tab(tab))
                {
                    self.restore_presented_tab(token, cx);
                }
                session
            }
            UndoOutcome::RestoredPane { session, block } => {
                self.settle_presenter_undo(&session, None, Some(&block));
                session
            }
        };
        self.ending.remove(&session);
        self.toast("Reopened", false);
        if navigation == self.navigation {
            self.show_session(session, SessionTarget::Restored);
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
        let handled = match method {
            "block.close" if payload["session_id"] == self.shown_id() => {
                payload["block_id"].as_str().is_some_and(|block| self.queue_lent_pane_close(block, connection))
            }
            "session.close_window" => payload["session_id"]
                .as_str()
                .zip(payload["window_id"].as_str())
                .is_some_and(|(session, tab)| self.queue_presented_tab_close(session, tab, connection)),
            _ => false,
        };
        if handled {
            return;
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
