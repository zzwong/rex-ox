use std::sync::Arc;

use gpui_kit::Context;
use serde_json::Value;

use super::{
    Ordered, Toast, UndoOutcome, Workspace, close_history::group_message, group_undo_input::UndoInput,
    switching::SessionTarget,
};

const UNDO_KEYS_NOT_SENT: &str = "Keys not sent. Rex did not confirm the return to the starting pane.";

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

    pub(super) fn report_group_undo(&mut self, outcome: &UndoOutcome, keys_discarded: bool) {
        let UndoOutcome::Group { kind, total, restored, unanswered, failure } = outcome else { return };
        let (message, warn) = group_message(*kind, *total, restored.len(), *unanswered, failure.as_deref());
        self.toast = Some(Toast {
            wrap: *unanswered || keys_discarded,
            detail: keys_discarded.then(|| UNDO_KEYS_NOT_SENT.into()),
            ..Toast::message(message, warn || keys_discarded)
        });
    }

    pub(super) fn finish_undo_close(&mut self, navigation: u64, outcome: UndoOutcome, cx: &mut Context<Self>) {
        match outcome {
            UndoOutcome::Empty => self.toast("Nothing to reopen", false),
            UndoOutcome::Failed(error) => self.toast(error, true),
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
            }
            UndoOutcome::Group { restored, .. } => {
                let mut session = None;
                for item in restored {
                    if let Some(settled) = self.settle_undo_restored(item, cx) {
                        session = Some(settled);
                    }
                }
                if let Some(session) = session {
                    self.ending.remove(&session);
                    if navigation == self.navigation {
                        self.show_session(session, SessionTarget::Restored);
                    }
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
            let origin = self.location();
            let input = (!self.main_stage_requires_address() && !self.has_presenter_windows())
                .then(|| Arc::new(UndoInput::capture(self, connection, tx.focus_route(), origin.clone())));
            let _ = tx.send(Ordered::UndoClose {
                connection,
                navigation: self.navigation,
                sent,
                settled,
                focus,
                origin,
                input,
            });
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

    pub(crate) fn queue_close(&mut self, close: crate::closing::UndoableClose) -> bool {
        self.queue_close_batch(vec![close])
    }

    pub(crate) fn queue_bulk_close(
        &mut self,
        keep: crate::closing::CloseOthers,
        targets: Vec<String>,
        session: &str,
        connection: u64,
    ) -> bool {
        let batch = self.close_batches.issue(session, keep);
        let closes = targets
            .into_iter()
            .map(|target| {
                crate::closing::UndoableClose::other(batch.clone(), &target, connection, self.implicit_end.clone())
            })
            .collect();
        self.queue_close_batch(closes)
    }

    pub(crate) fn queue_close_batch(&mut self, mut closes: Vec<crate::closing::UndoableClose>) -> bool {
        if closes.is_empty() || self.ordered_tx.is_none() {
            return false;
        }
        if closes.iter().all(|close| close.needs_optional_prompt()) {
            if self.settings.close_policy.checks_work() {
                if self.close_policy_pending {
                    return false;
                }
                self.close_policy_pending = true;
                if self.msg_tx.send(super::Msg::ClosePolicyPrompt(closes)).is_err() {
                    self.close_policy_pending = false;
                    return false;
                }
                return true;
            }
            if self.settings.close_policy == crate::settings::ClosePolicy::Extended {
                closes = closes.into_iter().map(|close| close.with_extended_undo()).collect();
            }
        }
        closes.into_iter().all(|close| self.enqueue_close(close))
    }

    pub(crate) fn enqueue_close(&mut self, mut close: crate::closing::UndoableClose) -> bool {
        let Some(tx) = self.ordered_tx.clone() else { return false };
        let mut pending = None;
        if let Some((_, block, connection)) = close.pane_address().filter(|(session, _, _)| *session == self.shown_id())
        {
            let attachment = self.presenter_identity();
            // The receipt outlives Restore; bulk and inline closes must check it too.
            if self.presenter_closes.pane_pending(&attachment, block) {
                return false;
            }
            let presented = self.lent_pane_presenter(block).is_some()
                || self.snapshot().window_of(block).and_then(|w| self.presented_tab(w.id()?)).is_some();
            if presented {
                if !self.presenters.is_active()
                    || self.close_connection() != Some(connection)
                    || self.last_direct_epoch() != connection
                {
                    return false;
                }
                let ticket = self.presenter_closes.next_ticket();
                pending = Some((ticket, attachment, block.to_owned()));
                close = close.for_presenter(ticket);
            }
        }
        let focus = close.may_change_stage_focus(self).then(|| self.expect_compound_focus()).flatten();
        let queued = tx.send(super::Ordered::Close(close, focus)).is_ok();
        if queued && let Some((ticket, attachment, block)) = pending {
            self.presenter_closes.track_pane(ticket, attachment, block);
        }
        queued
    }
}

#[cfg(test)]
mod tests;
