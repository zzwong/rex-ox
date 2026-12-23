//! Tab moves between sessions on the shown connection.

use std::sync::Arc;

use super::{terminal_keys::QuickKey, *};
use crate::{
    attention::TabTransfer,
    chrome::tab_drag::{Scope, Target},
    tab_menu::TabMoveUnavailable,
};

const NOT_CONFIRMED: &str = "Tab move not confirmed; check both sessions";
pub(crate) const NOT_CONNECTED: &str = "Couldn't move the tab: not connected";
/// The code `not_found` doesn't say which one is gone, and Rex's text names it by an internal ID.
const SLOT_GONE: &str = "Couldn't move the tab: a tab or session is no longer available.";
pub(crate) const TAB_MOVE_STALE: &str = "Tab move is no longer available";

/// Why a move to another session sent nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NotSent {
    Unavailable(TabMoveUnavailable),
    /// The window is switching, or its session view is older than its last confirmed move.
    NotReady,
    /// The ordered queue is closed.
    Disconnected,
    OtherHost,
    Closing,
    /// The dragged tab belongs to a session the window isn't showing.
    SourceNotShown,
}

impl NotSent {
    pub(crate) fn message(self) -> &'static str {
        match self {
            Self::Unavailable(why) => why.message(),
            Self::NotReady => "Waiting for the session to update",
            Self::Disconnected => NOT_CONNECTED,
            Self::OtherHost => "Tabs can't move to another host",
            Self::Closing => "That session is closing",
            Self::SourceNotShown => "Show this session to move its tabs",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stamp {
    pub(super) incarnation: u64,
    pub(super) connection: u64,
}

impl Stamp {
    fn current(self, ws: &Workspace) -> bool {
        self.incarnation == ws.incarnation() && ws.current_control(self.connection)
    }
}

#[derive(Default)]
pub(super) struct Transfers {
    pending: Option<Pending>,
    direct_reorders: Arc<()>,
    typing: Option<MoveTyping>,
}

struct MoveTyping {
    stamp: Stamp,
    source: String,
    arrival: Option<(u64, String, String)>,
    keys: Vec<QuickKey>,
}

enum Pending {
    ToSession {
        stamp: Stamp,
        source: String,
        destination: String,
        attention: Arc<TabTransfer>,
        /// The tab to show in the destination once the move is confirmed, and
        /// the scope the window must still be in for that.
        follow: Option<(String, Scope)>,
    },
    ToNewWindow(Stamp),
}

impl Transfers {
    pub(super) fn connection_lost(&mut self) {
        // A queued transfer can still report a lost reply after Link::Lost or Back.
        if matches!(self.pending, Some(Pending::ToNewWindow(_))) {
            self.pending = None;
        }
        self.direct_reorders = Arc::default();
    }

    pub(super) fn track_direct_reorder(&self) -> Arc<()> {
        self.direct_reorders.clone()
    }

    pub(super) fn start_new_window(&mut self, stamp: Stamp) {
        self.pending = Some(Pending::ToNewWindow(stamp));
    }

    pub(super) fn finish_new_window(&mut self, stamp: Stamp) {
        if matches!(self.pending, Some(Pending::ToNewWindow(pending)) if pending == stamp) {
            self.pending = None;
        }
    }
}

pub(super) struct TransferTab {
    connection: u64,
    source: String,
    tab: String,
    destination: String,
    before: Option<String>,
    attention: Arc<TabTransfer>,
}

pub enum Outcome {
    Moved { source_revision: u64, destination_revision: u64 },
    NotConfirmed,
    Refused(String),
}

impl TransferTab {
    pub(super) async fn run(self, ctl: &Control, replies: &mpsc::UnboundedSender<Msg>, incarnation: u64) -> bool {
        let stamp = Stamp { incarnation, connection: self.connection };
        let outcome =
            self.transfer(|connection, method, args| ctl.request_on_connection(connection, method, args)).await;
        if matches!(outcome, Outcome::Moved { .. }) {
            self.attention.commit();
        }
        let unknown = matches!(outcome, Outcome::NotConfirmed);
        let _ = replies.send(Msg::TabTransferred { stamp, outcome });
        unknown
    }

    async fn transfer<F: Future<Output = anyhow::Result<Value>>>(
        &self,
        mut call: impl FnMut(u64, &'static str, Value) -> F,
    ) -> Outcome {
        let source = match call(self.connection, "session.view", json!({"session_id": self.source})).await {
            Ok(view) => view,
            Err(error) => return Outcome::Refused(format!("Couldn't read the source session: {error:#}")),
        };
        if let Err(error) = move_tab::check_source(source, &self.source, &self.tab) {
            return failure(error);
        }
        let (source, tab, destination) = (&self.source, &self.tab, &self.destination);
        let mut args = json!({"session_id": source, "window_id": tab, "to_session_id": destination, "focus": false});
        if let Some(before) = &self.before {
            args["before_window_id"] = json!(before);
        }
        match call(self.connection, "session.transfer_window", args).await {
            Ok(reply) => match (reply["revision"].as_u64(), reply["to_revision"].as_u64()) {
                (Some(source_revision), Some(destination_revision)) => {
                    Outcome::Moved { source_revision, destination_revision }
                }
                _ => Outcome::NotConfirmed,
            },
            Err(error) if self.before.is_some() && control::rpc_error_code(&error) == Some("not_found") => {
                Outcome::Refused(SLOT_GONE.into())
            }
            Err(error) => failure(error),
        }
    }
}

fn failure(error: anyhow::Error) -> Outcome {
    if control::is_outcome_unknown(&error) {
        Outcome::NotConfirmed
    } else {
        Outcome::Refused(format!("Couldn't move the tab: {error:#}"))
    }
}

impl Workspace {
    pub(super) fn tab_move_keys(&mut self) -> Option<&mut Vec<QuickKey>> {
        let hold = self.tab_transfers.typing.as_ref()?;
        let here = hold.stamp.current(self)
            && match &hold.arrival {
                None => hold.source == self.shown_id(),
                Some((navigation, session, _)) => {
                    *navigation == self.navigation && (self.is_switching() || session == self.shown_id())
                }
            };
        here.then(|| &mut self.tab_transfers.typing.as_mut().unwrap().keys)
    }

    pub(super) fn discard_tab_move_keys(&mut self) {
        if self.tab_transfers.typing.take().is_some_and(|hold| !hold.keys.is_empty()) {
            self.toast_wrapped(super::switching::SWITCH_KEYS_NOT_SENT, true);
        }
    }

    pub(super) fn discard_follow_keys(&mut self) {
        if self.tab_transfers.typing.as_ref().is_some_and(|hold| hold.arrival.is_some()) {
            self.discard_tab_move_keys();
        }
    }

    pub(super) fn finish_tab_move_keys(&mut self, cx: &mut Context<Self>) {
        if self.is_switching() || self.displayed.awaiting_view_paint() {
            return;
        }
        let Some((navigation, session, tab)) =
            self.tab_transfers.typing.as_ref().and_then(|hold| hold.arrival.as_ref())
        else {
            return;
        };
        if *navigation != self.navigation || session != self.shown_id() || self.main_tab_id() != Some(tab) {
            self.discard_follow_keys();
            return;
        }
        let hold = self.tab_transfers.typing.take().unwrap();
        if !hold.keys.is_empty()
            && (!hold.stamp.current(self)
                || !self.displayed.focus_is_painted(self.chosen_pane())
                || !self.replay_quick_keys(hold.keys, None, cx))
        {
            self.toast_wrapped(super::switching::SWITCH_KEYS_NOT_SENT, true);
        }
    }

    pub(super) fn fence_tab_move_landing(&mut self) {
        if self.tab_transfers.typing.as_ref().is_some_and(|hold| hold.arrival.is_some()) {
            self.displayed.fence_first_focus_paint();
        }
    }

    pub(crate) fn tab_transfer_scope(&self) -> Option<Scope> {
        if self.is_switching()
            || self.switches.host.is_some()
            || self.was_destroyed()
            || self.shown_id().is_empty()
            || !self.current_control(self.accepted_epoch())
        {
            return None;
        }
        Some(Scope {
            host: rex_core::server::canonical_address(self.endpoint()),
            connection: self.accepted_epoch(),
            session: self.shown_id().to_owned(),
            incarnation: self.incarnation(),
            navigation: self.navigation,
        })
    }

    pub(crate) fn current_tab_scope(&self, scope: &Scope) -> bool {
        self.tab_transfer_scope().as_ref() == Some(scope)
    }

    pub(crate) fn tab_transfer_pending(&self) -> bool {
        self.tab_transfers.pending.is_some()
    }

    pub(crate) fn tab_move_pending(&self) -> bool {
        self.tab_transfer_pending()
            || Arc::strong_count(&self.tab_transfers.direct_reorders) > 1
            || self.tab_reorder.any_pending()
    }

    pub(crate) fn can_transfer_tab(&self, scope: &Scope, tab: &str) -> bool {
        self.current_tab_scope(scope)
            && !self.tab_move_pending()
            && !self.older_than_tab_transfer(self.shown_id(), self.snapshot().raw())
            && self.tab_for_transfer(Some(tab)).is_ok()
    }

    /// Whether a tab dragged from `source` can move to `session` on `host`, between its tabs if `slot`.
    pub(crate) fn check_tab_drop(
        &self,
        scope: Option<&Scope>,
        source: &str,
        tab: &str,
        host: &str,
        session: &str,
        slot: bool,
    ) -> Result<(), NotSent> {
        let scope = scope.filter(|scope| self.current_tab_scope(scope)).ok_or(NotSent::NotReady)?;
        if self.ending.contains(source) {
            return Err(NotSent::Closing);
        }
        if host != scope.host {
            return Err(NotSent::OtherHost);
        }
        if self.ending.contains(session) {
            return Err(NotSent::Closing);
        }
        if source != scope.session {
            return Err(NotSent::SourceNotShown);
        }
        self.tab_for_new_window(Some(tab)).map_err(NotSent::Unavailable)?;
        // An older list can lack the tab that moved in, so the slot would not be where its line is.
        let stale = slot && self.sidebar_state.tabs_older_than_transfer(session);
        (!stale && self.can_start_tab_transfer(scope, tab, session)).then_some(()).ok_or(NotSent::NotReady)
    }

    pub(crate) fn drop_tab_on_session(
        &mut self,
        scope: Option<Scope>,
        source: &str,
        tab: String,
        target: Target,
        cx: &mut Context<Self>,
    ) {
        let Target { host, session, slot, .. } = &target;
        match (self.check_tab_drop(scope.as_ref(), source, &tab, host, session, *slot), scope) {
            // Released before a paint could show where the tab would land.
            (Ok(()), _) if target.slot && !self.tab_reorder.slot_line_shown() => {}
            (Ok(()), Some(scope)) => self.transfer_tab_to_session(scope, tab, target.session, target.before, cx),
            (checked, scope) => {
                let why = checked.err().unwrap_or(NotSent::NotReady);
                if *slot
                    && why == NotSent::NotReady
                    && scope.is_some_and(|scope| self.current_tab_scope(&scope))
                    && self.sidebar_state.needs_read_after_transfer(session)
                {
                    self.refresh_tab_session(session, u64::MAX);
                }
                self.toast(why.message(), false);
                cx.notify();
            }
        }
    }

    pub(crate) fn transfer_tab_to_session(
        &mut self,
        scope: Scope,
        tab: String,
        destination: String,
        before: Option<String>,
        cx: &mut Context<Self>,
    ) {
        // A closed queue already shows its notice, and a drop has no caller waiting for a reply.
        let _ = self.start_tab_transfer(scope, tab, destination, before, true, cx);
    }

    /// The active tab and the session it would move to: the next or previous
    /// one in the sidebar order, wrapping like Next Session and Previous Session.
    pub(crate) fn adjacent_tab_transfer(&self, forward: bool) -> Result<(&str, &str), TabMoveUnavailable> {
        let tab = self.tab_for_new_window(None)?;
        let shown = self.shown_id();
        let ids: Vec<&str> = self
            .sessions
            .entries
            .iter()
            .map(|entry| entry.id.as_str())
            .filter(|id| *id == shown || !self.ending.contains(*id))
            .collect();
        let destination = command_dispatch::cycle(&ids, shown, forward).ok_or(TabMoveUnavailable::NoOtherSession)?;
        Ok((tab, destination))
    }

    pub(crate) fn move_active_tab_to_adjacent_session(&mut self, forward: bool, cx: &mut Context<Self>) {
        // A held key repeats while the previous move is in flight or the window follows it, so those
        // skips stay silent. A closed queue has already shown its own notice.
        if let Err(NotSent::Unavailable(why)) = self.send_adjacent_tab_move(forward, cx)
            && why != TabMoveUnavailable::MovePending
        {
            self.toast(why.message(), false);
            cx.notify();
        }
    }

    pub(crate) fn send_adjacent_tab_move(&mut self, forward: bool, cx: &mut Context<Self>) -> Result<(), NotSent> {
        let scope = self.tab_transfer_scope().ok_or(NotSent::NotReady)?;
        let (tab, destination) = self.adjacent_tab_transfer(forward).map_err(NotSent::Unavailable)?;
        let (tab, destination) = (tab.to_owned(), destination.to_owned());
        self.start_tab_transfer(scope, tab, destination, None, true, cx)
    }

    pub(crate) fn is_other_tab_session(&self, id: &str) -> bool {
        !id.is_empty() && id != self.shown_id() && !self.ending.contains(id)
    }

    pub(crate) fn tab_session_picker_target(&self, tab: Option<&str>) -> Result<(Scope, &str), NotSent> {
        let tab = self.tab_for_new_window(tab).map_err(NotSent::Unavailable)?;
        let scope = self.tab_transfer_scope().ok_or(NotSent::NotReady)?;
        if self.older_than_tab_transfer(self.shown_id(), self.snapshot().raw()) {
            return Err(NotSent::NotReady);
        }
        if !self.sessions.entries.iter().any(|entry| self.is_other_tab_session(&entry.id)) {
            return Err(NotSent::Unavailable(TabMoveUnavailable::NoOtherSession));
        }
        Ok((scope, tab))
    }

    pub(crate) fn move_tab_to_chosen_session(
        &mut self,
        scope: Scope,
        tab: String,
        destination: String,
        cx: &mut Context<Self>,
    ) {
        let follow = self.main_tab_id() == Some(tab.as_str());
        if let Err(NotSent::NotReady) = self.start_tab_transfer(scope, tab, destination, None, follow, cx) {
            self.toast(TAB_MOVE_STALE, false);
            cx.notify();
        }
    }

    fn can_start_tab_transfer(&self, scope: &Scope, tab: &str, destination: &str) -> bool {
        self.can_transfer_tab(scope, tab)
            && self.is_other_tab_session(destination)
            && self.sessions.position(destination).is_some()
    }

    fn start_tab_transfer(
        &mut self,
        scope: Scope,
        tab: String,
        destination: String,
        before: Option<String>,
        follow: bool,
        cx: &mut Context<Self>,
    ) -> Result<(), NotSent> {
        if !self.can_start_tab_transfer(&scope, &tab, &destination) {
            return Err(NotSent::NotReady);
        }
        let attention = self.attention.capture_tab_transfer(&scope.session, &tab, &destination);
        let moves_stage = self.main_tab_id() == Some(&tab);
        let follow = follow.then(|| (tab.clone(), scope.clone()));
        let job = TransferTab {
            connection: scope.connection,
            source: scope.session.clone(),
            tab,
            destination: destination.clone(),
            before,
            attention: attention.clone(),
        };
        let focus = moves_stage.then(|| self.expect_compound_focus()).flatten();
        if !self.ordered_tx.as_ref().is_some_and(|tx| tx.send(Ordered::TransferTab(job, focus)).is_ok()) {
            self.toast(NOT_CONNECTED, true);
            cx.notify();
            return Err(NotSent::Disconnected);
        }
        let stamp = Stamp { incarnation: scope.incarnation, connection: scope.connection };
        self.discard_follow_keys();
        if moves_stage {
            if let Some(input) = &self.input {
                input.invalidate_unaddressed_keys();
            }
            self.tab_transfers.typing =
                Some(MoveTyping { stamp, source: scope.session.clone(), arrival: None, keys: Vec::new() });
        }
        self.tab_transfers.pending =
            Some(Pending::ToSession { stamp, source: scope.session, destination, attention, follow });
        cx.notify();
        Ok(())
    }

    pub(super) fn tab_transferred(&mut self, stamp: Stamp, outcome: Outcome, cx: &mut Context<Self>) {
        if stamp.incarnation != self.incarnation()
            || !matches!(self.tab_transfers.pending, Some(Pending::ToSession { stamp: pending, .. }) if pending == stamp)
        {
            return;
        }
        let Some(Pending::ToSession { source, destination, attention, follow, .. }) = self.tab_transfers.pending.take()
        else {
            return;
        };
        match outcome {
            Outcome::Moved { source_revision, destination_revision } if stamp.current(self) => {
                // Don't pull the window away from a session, host or place the user has since chosen.
                let follow = follow.filter(|(_, scope)| self.current_tab_scope(scope)).map(|(tab, _)| tab);
                let revisions = [(source, source_revision), (destination, destination_revision)];
                self.apply_tab_transfer(&attention, &revisions);
                if let Some(tab) = follow {
                    self.switch_to_tab(revisions[1].0.clone(), Some(tab.clone()));
                    if self.is_switching()
                        && let Some(hold) = &mut self.tab_transfers.typing
                    {
                        hold.arrival = Some((self.navigation, revisions[1].0.clone(), tab));
                    }
                }
                self.discard_unfollowed_move_keys();
                let origin = self.surface.window_handle;
                let server = self.endpoint().to_owned();
                // A peer may already have installed the new view; it won't get
                // another view event just because the local flag record changed.
                cx.defer(move |cx| {
                    for handle in workspace_windows(cx).into_iter().filter(|w| w.window_id() != origin.window_id()) {
                        let _ = handle.update(cx, |ws, _, cx| {
                            if ws.current_control(ws.accepted_epoch())
                                && rex_core::server::same_server(&server, ws.endpoint())
                            {
                                ws.apply_tab_transfer(&attention, &revisions);
                                cx.notify();
                            }
                        });
                    }
                    crate::badge::refresh_badge(cx);
                });
            }
            Outcome::Moved { .. } => self.discard_tab_move_keys(),
            Outcome::NotConfirmed => {
                let front = self.tab_transfers.typing.is_some() && source == self.shown_id();
                self.discard_tab_move_keys();
                self.toast(NOT_CONFIRMED, true);
                // Reconnect already refreshes the sessions; never use the old RPC generation.
                if stamp.current(self) {
                    for session in [source, destination] {
                        if front && session == self.shown_id() {
                            // The source may already have a different server focus.
                            self.displayed.announce(&session, self.view_floor());
                            self.displayed.retry_stalled_refresh();
                            self.refresh_announced_view();
                        } else {
                            self.refresh_tab_session(&session, u64::MAX);
                        }
                    }
                }
            }
            Outcome::Refused(error) => {
                self.discard_tab_move_keys();
                self.toast(error, true);
            }
        }
    }

    fn discard_unfollowed_move_keys(&mut self) {
        if self.tab_transfers.typing.as_ref().is_some_and(|hold| hold.arrival.is_none()) {
            self.discard_tab_move_keys();
        }
    }

    fn apply_tab_transfer(&mut self, attention: &TabTransfer, revisions: &[(String, u64); 2]) {
        self.attention.refresh_tab_transfer(attention);
        for (session, revision) in revisions {
            self.displayed.announce(session, *revision);
            self.sidebar_state.note_tab_transfer(session, *revision);
            if session != self.shown_id() {
                self.refresh_tab_session(session, *revision);
            } else if self.view_floor() < *revision {
                self.displayed.retry_stalled_refresh();
                self.refresh_announced_view();
            }
        }
    }

    pub(super) fn older_than_tab_transfer(&self, session: &str, view: &Value) -> bool {
        self.sidebar_state.older_than_tab_transfer(session, SessionView::of(view).revision())
    }
}

#[cfg(test)]
mod tests;
