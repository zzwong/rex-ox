//! Tab moves between sessions on the shown connection.

use std::sync::Arc;

use super::{keyboard::PressId, terminal_keys::QuickKey, *};
use crate::{
    attention::TabTransfer,
    chrome::tab_drag::{Scope, Target},
    closing::{EmptyAfter, ImplicitEnd},
    tab_menu::{TabMoveUnavailable, check_tab_transfer_revision},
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
}

impl NotSent {
    pub(crate) fn message(self) -> &'static str {
        match self {
            Self::Unavailable(why) => why.message(),
            Self::NotReady => "Waiting for the session to update",
            Self::Disconnected => NOT_CONNECTED,
            Self::OtherHost => "Tabs can't move to another host",
            Self::Closing => "That session is closing",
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
    /// The held key whose move the window is following.
    following: Option<PressId>,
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
        tab: String,
        destination: String,
        attention: Arc<TabTransfer>,
        /// A late reply may follow the tab only if this scope is still current.
        follow: Option<Scope>,
        /// Whether **Closing last tab** applies to the source. A drag never closes it.
        cleans_up: bool,
        press: Option<PressId>,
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
    can_empty: bool,
    attention: Arc<TabTransfer>,
}

pub enum Outcome {
    Moved { source_revision: u64, destination_revision: u64 },
    NotConfirmed,
    Refused(String),
}

impl TransferTab {
    pub(super) async fn run(
        self,
        attachments: &Attachments,
        replies: &mpsc::UnboundedSender<Msg>,
        incarnation: u64,
    ) -> bool {
        let stamp = Stamp { incarnation, connection: self.connection };
        let outcome = match attachments.begin(self.connection).await {
            Ok(mut attach) => {
                let source = attach.view_for_tab_transfer(&self.source).await;
                let outcome = self.transfer(source, |method, args| attach.socket.request(method, args)).await;
                if !attach.is_showing(&self.source) {
                    attach.release_idle(&self.source).await;
                }
                outcome
            }
            Err(error) => source_failure(error),
        };
        if matches!(outcome, Outcome::Moved { .. }) {
            self.attention.commit();
        }
        let unknown = matches!(outcome, Outcome::NotConfirmed);
        let _ = replies.send(Msg::TabTransferred { stamp, outcome });
        unknown
    }

    async fn transfer<F: Future<Output = anyhow::Result<Value>>>(
        &self,
        source: anyhow::Result<Value>,
        call: impl FnOnce(&'static str, Value) -> F,
    ) -> Outcome {
        let source = match source {
            Ok(view) => view,
            Err(error) => return source_failure(error),
        };
        if let Err(error) = move_tab::check_source(source, &self.source, &self.tab, self.can_empty) {
            return failure(error);
        }
        let (source, tab, destination) = (&self.source, &self.tab, &self.destination);
        let mut args = json!({"session_id": source, "window_id": tab, "to_session_id": destination, "focus": false});
        if let Some(before) = &self.before {
            args["before_window_id"] = json!(before);
        }
        match call("session.transfer_window", args).await {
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

fn source_failure(error: anyhow::Error) -> Outcome {
    Outcome::Refused(format!("Couldn't read the source session: {error:#}"))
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

    fn tab_reorder_pending(&self) -> bool {
        Arc::strong_count(&self.tab_transfers.direct_reorders) > 1 || self.tab_reorder.any_pending()
    }

    pub(crate) fn tab_move_pending(&self) -> bool {
        self.tab_transfer_pending() || self.tab_reorder_pending()
    }

    pub(super) fn main_tab_move_pending(&self) -> bool {
        self.tab_reorder_pending()
            || match &self.tab_transfers.pending {
                Some(Pending::ToSession { source, .. }) => source == self.shown_id(),
                pending => pending.is_some(),
            }
    }

    pub(crate) fn can_transfer_tab(&self, scope: &Scope, tab: &str) -> bool {
        self.current_tab_scope(scope)
            && !self.older_than_tab_transfer(self.shown_id(), self.snapshot().raw())
            && self.tab_for_session_move(Some(tab)).is_ok()
    }

    /// Whether a tab dragged from `source` can move to `session` on `host`, between its tabs if `slot`.
    pub(crate) fn check_tab_drop<'a>(
        &self,
        scope: Option<&'a Scope>,
        source: &str,
        tab: &str,
        host: &str,
        session: &str,
        slot: bool,
    ) -> Result<&'a Scope, NotSent> {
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
        if self.tab_move_pending() {
            return Err(NotSent::Unavailable(TabMoveUnavailable::MovePending));
        }
        if session.is_empty() || self.old_tab_drop_views(source, session, slot).contains(&true) {
            return Err(NotSent::NotReady);
        }
        let hidden = source != scope.session;
        if hidden {
            self.check_cached_drag_tab(source, tab).map_err(NotSent::Unavailable)?;
        } else {
            let tab = self.tab_for_transfer(Some(tab)).and_then(|tab| self.with_other_tabs(tab));
            tab.map_err(NotSent::Unavailable)?;
        }
        (source != session && (session == scope.session || self.sessions.position(session).is_some()))
            .then_some(scope)
            .ok_or(NotSent::NotReady)
    }

    fn check_cached_drag_tab(&self, source: &str, tab: &str) -> Result<(), TabMoveUnavailable> {
        check_tab_transfer_revision(self.current_control_revision())?;
        if self.is_quick_terminal() || self.sidebar_state.cached_tab(source, tab).is_none() {
            return Err(TabMoveUnavailable::NoTab);
        }
        if self.sidebar_state.tab_count(source) == Some(1) {
            return Err(TabMoveUnavailable::OnlyTab);
        }
        Ok(())
    }

    fn old_tab_drop_views(&self, source: &str, session: &str, slot: bool) -> [bool; 2] {
        // A slot depends on the drawn order, and a hidden source depends on the cached views.
        [self.tab_drop_view_is_old(source), (slot || source != self.shown_id()) && self.tab_drop_view_is_old(session)]
    }

    fn tab_drop_view_is_old(&self, session: &str) -> bool {
        if session == self.shown_id() {
            self.older_than_tab_transfer(session, self.snapshot().raw())
        } else {
            let revision = match self.sidebar_state.tabs_of(session) {
                Some(crate::sidebar::SessionTabsState::Loaded { revision, .. }) => *revision,
                _ => 0,
            };
            self.sidebar_state.older_than_tab_transfer(session, revision)
        }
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
        match self.check_tab_drop(scope.as_ref(), source, &tab, host, session, *slot) {
            // Released before a paint could show where the tab would land.
            Ok(_) if target.slot && !self.tab_reorder.slot_line_shown() => {}
            Ok(scope) => {
                // A closed queue already shows its notice, and a drop has no caller waiting for a reply.
                let _ = self.queue_tab_transfer(
                    source,
                    tab,
                    (target.session, target.before),
                    Some(scope.clone()),
                    false,
                    cx,
                );
            }
            Err(why) => {
                if why == NotSent::NotReady && scope.as_ref().is_some_and(|scope| self.current_tab_scope(scope)) {
                    for (id, old) in [source, session].into_iter().zip(self.old_tab_drop_views(source, session, *slot))
                    {
                        if old && id == self.shown_id() {
                            self.displayed.retry_stalled_refresh();
                            self.refresh_announced_view();
                        } else if old && !self.sidebar_state.refresh_in_flight(id) {
                            self.refresh_tab_session(id, u64::MAX);
                        }
                    }
                }
                self.toast(why.message(), false);
                cx.notify();
            }
        }
    }

    /// The active tab and the session it would move to: the next or previous
    /// one in the sidebar order, wrapping like Next Session and Previous Session.
    pub(crate) fn adjacent_tab_transfer(&self, forward: bool) -> Result<(&str, &str), TabMoveUnavailable> {
        let tab = self.tab_for_session_move(None)?;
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
        self.start_tab_transfer(scope, tab, destination, cx)
    }

    pub(crate) fn is_other_tab_session(&self, id: &str) -> bool {
        !id.is_empty() && id != self.shown_id() && !self.ending.contains(id)
    }

    pub(crate) fn tab_session_picker_target(&self, tab: Option<&str>) -> Result<(Scope, &str), NotSent> {
        let tab = self.tab_for_session_move(tab).map_err(NotSent::Unavailable)?;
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
        if let Err(NotSent::NotReady) = self.start_tab_transfer(scope, tab, destination, cx) {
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
        cx: &mut Context<Self>,
    ) -> Result<(), NotSent> {
        if !self.can_start_tab_transfer(&scope, &tab, &destination) {
            return Err(NotSent::NotReady);
        }
        let follow = (self.main_tab_id() == Some(tab.as_str())).then(|| scope.clone());
        self.queue_tab_transfer(&scope.session, tab, (destination, None), follow, true, cx)
    }

    fn queue_tab_transfer(
        &mut self,
        source: &str,
        tab: String,
        (destination, before): (String, Option<String>),
        follow: Option<Scope>,
        can_empty: bool,
        cx: &mut Context<Self>,
    ) -> Result<(), NotSent> {
        let attention = self.attention.capture_tab_transfer(source, &tab, &destination);
        let moves_stage = source == self.shown_id() && self.main_tab_id() == Some(&tab);
        let stamp = Stamp { incarnation: self.incarnation(), connection: self.accepted_epoch() };
        let job = TransferTab {
            connection: stamp.connection,
            source: source.to_owned(),
            tab: tab.clone(),
            destination: destination.clone(),
            before,
            can_empty,
            attention: attention.clone(),
        };
        let focus = moves_stage.then(|| self.expect_compound_focus()).flatten();
        if !self.ordered_tx.as_ref().is_some_and(|tx| tx.send(Ordered::TransferTab(job, focus)).is_ok()) {
            self.toast(NOT_CONNECTED, true);
            cx.notify();
            return Err(NotSent::Disconnected);
        }
        self.discard_follow_keys();
        if moves_stage {
            if let Some(input) = &self.input {
                input.invalidate_unaddressed_keys();
            }
            self.tab_transfers.typing =
                Some(MoveTyping { stamp, source: source.to_owned(), arrival: None, keys: Vec::new() });
        }
        self.tab_transfers.pending = Some(Pending::ToSession {
            stamp,
            source: source.to_owned(),
            tab,
            destination,
            attention,
            follow,
            cleans_up: can_empty,
            press: None,
        });
        cx.notify();
        Ok(())
    }

    pub(super) fn tab_transferred(&mut self, stamp: Stamp, outcome: Outcome, cx: &mut Context<Self>) {
        if stamp.incarnation != self.incarnation()
            || !matches!(self.tab_transfers.pending, Some(Pending::ToSession { stamp: pending, .. }) if pending == stamp)
        {
            return;
        }
        let Some(Pending::ToSession { source, tab, destination, attention, follow, cleans_up, mut press, .. }) =
            self.tab_transfers.pending.take()
        else {
            return;
        };
        match outcome {
            Outcome::Moved { source_revision, destination_revision } if stamp.current(self) => {
                // Don't pull the window away from a session, host or place the user has since chosen.
                let follow = follow.is_some_and(|scope| self.current_tab_scope(&scope));
                let revisions = [(source, source_revision), (destination, destination_revision)];
                self.apply_tab_transfer(&attention, &revisions);
                if follow {
                    self.switch_to_tab(revisions[1].0.clone(), Some(tab.clone()));
                    if self.is_switching() {
                        self.tab_transfers.following = press.take();
                        if let Some(hold) = &mut self.tab_transfers.typing {
                            hold.arrival = Some((self.navigation, revisions[1].0.clone(), tab));
                        }
                    }
                }
                self.discard_unfollowed_move_keys();
                if cleans_up {
                    self.check_moved_source(stamp, revisions[0].0.clone(), source_revision);
                }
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
        // Without a follow, a held key would repeat a move Rex refused or never confirmed.
        self.clear_repeat_for_press(press);
    }

    fn discard_unfollowed_move_keys(&mut self) {
        if self.tab_transfers.typing.as_ref().is_some_and(|hold| hold.arrival.is_none()) {
            self.discard_tab_move_keys();
        }
    }

    /// Runs a move bound to a key, whose repeats may move only the tab the press started with.
    pub(super) fn move_tab_from_key(&mut self, run: impl FnOnce(&mut Self)) {
        let front = self.main_tab_id().unwrap_or_default().to_owned();
        let press = self.key_repeat.as_mut().map(|(key, _)| {
            key.moving.get_or_insert_with(|| front.clone());
            key.press
        });
        let idle = !self.tab_transfer_pending() && !self.is_switching();
        if idle && !self.held_tab_in_front() {
            return self.clear_key_repeat();
        }
        run(self);
        // A press that waited for a move of its own tab ends with that move's outcome too.
        if let Some(Pending::ToSession { source, tab, press: owner, .. }) = &mut self.tab_transfers.pending
            && *tab == front
            && source == self.displayed.shown_id()
        {
            *owner = press;
        }
    }

    fn held_tab_in_front(&self) -> bool {
        let front = self.main_tab_id().unwrap_or_default();
        self.key_repeat.as_ref().is_none_or(|(key, _)| key.moving.as_deref() == Some(front))
    }

    /// Ends the repeats of a held move whose window did not arrive at its tab.
    pub(super) fn settle_held_move(&mut self, landed: bool) {
        let press = self.tab_transfers.following.take();
        if !landed || !self.held_tab_in_front() {
            self.clear_repeat_for_press(press);
        }
    }

    /// Reads whether a confirmed move took the session's last tab. The reply is `Msg::MoveEmptied`.
    fn check_moved_source(&self, stamp: Stamp, session: String, revision: u64) {
        let permit = self.implicit_end.clone();
        let Some(attachments) = &self.attachments else { return };
        if !permit.allowed() {
            return;
        }
        let (socket, replies) = (attachments.socket_on(stamp.connection), self.msg_tx.clone());
        self.rt.spawn(async move {
            if socket.still_empty_at(&session, revision).await {
                let _ = replies.send(Msg::MoveEmptied { stamp, session, revision, permit });
            }
        });
    }

    pub(super) fn move_emptied(&mut self, stamp: Stamp, session: String, revision: u64, permit: &ImplicitEnd) {
        if stamp.current(self) && permit.allowed() {
            self.close_if_emptied(session, EmptyAfter::Moved(revision));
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
