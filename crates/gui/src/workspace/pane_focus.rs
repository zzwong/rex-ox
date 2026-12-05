use std::cell::RefCell;

use rex_core::{
    control::{self, Control},
    session,
};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot, watch};

use super::{
    Command, Msg, Ordered, OrderedTx, Workspace, focus_target_gone,
    switching::{TAB_PICK_FAILED, tab_focus_missing, tab_pick_error, tab_pick_view},
};

pub(super) struct LocalPaneFocus {
    pub(super) block: Option<String>,
    pub(super) revision: watch::Receiver<Option<FocusView>>,
}

#[derive(Clone, Copy)]
pub(super) enum FocusView {
    Confirmed(u64),
    Unanswered(u64),
}

impl LocalPaneFocus {
    pub(super) fn unanswered(&self) -> bool {
        matches!(*self.revision.borrow(), Some(FocusView::Unanswered(_)))
    }

    pub(super) fn unseen_at(&self, revision: u64) -> bool {
        // Without a reply, an arriving view may reflect an earlier gesture.
        // A closed channel with no revision means this choice wasn't confirmed.
        match *self.revision.borrow() {
            Some(FocusView::Confirmed(at) | FocusView::Unanswered(at)) => revision < at,
            None => self.revision.has_changed().is_ok(),
        }
    }
}

pub(super) struct FocusCompletion {
    pub(super) reply: watch::Sender<Option<FocusView>>,
    pub(super) from_revision: u64,
    pub(super) may_focus: Option<oneshot::Sender<bool>>,
    pub(super) tab_pick: Option<(u64, u64, String, String)>,
}

impl FocusCompletion {
    pub(super) fn finish(
        mut self,
        result: &anyhow::Result<Value>,
        ctl: &Control,
        replies: &mpsc::UnboundedSender<Msg>,
    ) -> bool {
        let pick = self.tab_pick.take();
        self.finish_revision(result.as_ref().map(|view| view["revision"].as_u64()));
        let (Some((connection, navigation, session, tab)), Err(refusal)) = (pick, result) else { return false };
        if control::rpc_error_code(refusal).is_none() {
            return false;
        }
        if tab_focus_missing(refusal) {
            let read = ctl.request_on_connection(connection, "session.view", json!({"session_id": session}));
            let replies = replies.clone();
            tokio::spawn(async move {
                let error = tab_pick_view(&session, read.await)
                    .map_or_else(|notice| notice, |view| tab_pick_error(&view, &tab));
                let _ = replies.send(Msg::NavigationError { connection, navigation, error: error.to_owned() });
            });
        } else {
            let _ = replies.send(Msg::NavigationError { connection, navigation, error: TAB_PICK_FAILED.to_owned() });
        }
        true
    }

    pub(super) fn finish_revision(self, result: Result<Option<u64>, &anyhow::Error>) {
        if let Some(reply) = self.may_focus {
            // An unanswered request may still take effect in a later view.
            let _ = reply.send(result.is_ok() || result.is_err_and(control::is_unanswered));
        }
        let needed_revision = match result {
            Ok(revision) => revision.map(FocusView::Confirmed),
            Err(error) if session::create::is_create_unconfirmed(error) => {
                Some(FocusView::Unanswered(self.from_revision.saturating_add(1)))
            }
            Err(_) => None,
        };
        if let Some(revision) = needed_revision {
            let _ = self.reply.send(Some(revision));
        }
    }
}

/// The latest receipt covers earlier jobs because the worker submits them in FIFO order.
#[derive(Default)]
pub(super) struct FocusOrder(RefCell<Option<FocusReceipt>>);

struct FocusReceipt {
    connection: u64,
    sent: oneshot::Receiver<()>,
    pane_input: bool,
}

impl FocusOrder {
    pub(super) fn track(&mut self, connection: u64) -> oneshot::Sender<()> {
        self.track_receipt(connection, self.pane_input_pending(connection))
    }

    pub(super) fn track_pane_input(&mut self, connection: u64) -> oneshot::Sender<()> {
        self.track_receipt(connection, true)
    }

    fn track_receipt(&mut self, connection: u64, pane_input: bool) -> oneshot::Sender<()> {
        let (sent, receipt) = oneshot::channel();
        *self.0.get_mut() = Some(FocusReceipt { connection, sent: receipt, pane_input });
        sent
    }

    pub(super) fn pane_input_pending(&self, connection: u64) -> bool {
        self.pending(connection) && self.0.borrow().as_ref().is_some_and(|receipt| receipt.pane_input)
    }

    pub(super) fn queue(
        &mut self,
        tx: &OrderedTx,
        connection: u64,
        method: &'static str,
        payload: Value,
        completed: Option<FocusCompletion>,
        ignore_missing: bool,
    ) {
        let sent = self.track(connection);
        let _ = tx.send(Ordered::Focus { connection, method, payload, sent, completed, ignore_missing });
    }

    pub(super) fn pending(&self, connection: u64) -> bool {
        let mut latest = self.0.borrow_mut();
        let pending = latest.as_mut().is_some_and(|receipt| {
            receipt.connection == connection
                && matches!(receipt.sent.try_recv(), Err(oneshot::error::TryRecvError::Empty))
        });
        if !pending {
            *latest = None;
        }
        pending
    }
}

pub(super) enum FocusErrors {
    Report,
    IgnoreMissing,
    AnythingTab(String),
}

pub(super) fn focus_direction_payload(session_id: &str, direction: &str, command: &Command) -> Value {
    json!({"session_id": session_id, "direction": direction, "wrap": matches!(command, Command::Focus(_))})
}

impl Workspace {
    pub fn focused_block(&self) -> Option<String> {
        session::focused_block(self.snapshot().raw())
    }

    pub(super) fn pane_focus_pending_at(&self, focus: &LocalPaneFocus, revision: u64) -> bool {
        // A view can arrive before the worker sends keys queued behind relative focus.
        focus.unseen_at(revision) || (focus.block.is_none() && self.focus_order.pending(self.accepted_epoch()))
    }

    pub(super) fn pending_pane_focus(&self) -> Option<&LocalPaneFocus> {
        self.local_pane_focus.as_ref().filter(|focus| self.pane_focus_pending_at(focus, self.view_floor()))
    }

    pub(crate) fn chosen_pane(&self) -> Option<&str> {
        self.focused_input_pane().filter(|block| !self.main_pane_is_lent(block))
    }

    pub(super) fn focused_input_pane(&self) -> Option<&str> {
        self.pending_pane_focus()
            .and_then(|focus| focus.block.as_deref())
            .or_else(|| self.snapshot().active_window()?.focused_block_id())
    }

    pub(crate) fn should_focus_pane(&self, block: &str) -> bool {
        // The visible focus can still be stale after relative navigation.
        self.focused_input_pane() != Some(block) || self.pending_pane_focus().is_some_and(|focus| focus.block.is_none())
    }

    /// Where the user is: this session, its active tab and that tab's
    /// focused pane.
    pub(super) fn location(&self) -> Option<crate::history::Location> {
        let w = session::active_window(self.snapshot().raw())?;
        let tab = w["window_id"].as_str()?;
        let pane = w["focused_block_id"].as_str()?;
        Some(crate::history::Location::new(self.shown_id(), tab, pane))
    }

    pub(super) fn submit_focus(&mut self, method: &'static str, payload: Value) {
        self.selecting_focus();
        self.submit_selected_focus(method, payload, FocusErrors::Report);
    }

    pub(super) fn submit_selected_focus(&mut self, method: &'static str, payload: Value, errors: FocusErrors) {
        self.expect_focus_change();
        let navigation = self.navigation;
        let connection = self.accepted_epoch();
        let Some(ctl) = self.installed_control().cloned().filter(|_| self.current_control(connection)) else { return };
        let block = (method == "session.focus_block")
            .then(|| payload["block_id"].as_str())
            .flatten()
            .filter(|block| self.snapshot().block(block).is_some())
            .map(str::to_owned);
        let mut completed = self.expect_pane_focus(block, None);
        let ignore_missing = matches!(errors, FocusErrors::IgnoreMissing);
        if let FocusErrors::AnythingTab(tab) = errors {
            completed.tab_pick = Some((connection, navigation, self.shown_id().to_owned(), tab));
        }
        if let Some(tx) = &self.ordered_tx
            && self.focus_order.pending(connection)
        {
            // Keep later choices behind this one too, even once the first request has been sent.
            self.focus_order.queue(tx, connection, method, payload, Some(completed), ignore_missing);
            return;
        }
        // Keep ordinary focus in input order without waiting for the ordered worker.
        let answer = ctl.request_on_connection(connection, method, payload);
        let settled = self.navigation_after_focus();
        let tx = self.msg_tx.clone();
        self.rt.spawn(async move {
            let result = answer.await;
            let reported = completed.finish(&result, &ctl, &tx);
            let _ = settled.send(!result.as_ref().is_err_and(control::is_outcome_unknown));
            if let Err(e) = result
                && !reported
                && (!ignore_missing || !focus_target_gone(&e))
            {
                let error = format!("{method}: {e:#}");
                let _ = tx.send(Msg::NavigationError { connection, navigation, error });
            }
        });
    }

    pub(super) fn expect_pane_focus(
        &mut self,
        block: Option<String>,
        may_focus: Option<oneshot::Sender<bool>>,
    ) -> FocusCompletion {
        let (reply, revision) = watch::channel(None);
        self.local_pane_focus = Some(LocalPaneFocus { block, revision });
        FocusCompletion { reply, from_revision: self.view_floor(), may_focus, tab_pick: None }
    }
}

#[cfg(test)]
mod tests;
