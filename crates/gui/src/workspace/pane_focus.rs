use std::cell::{Cell, RefCell};

use rex_core::{
    control::{self, Control},
    focus_direction::{self, Direction},
    input::PasteKeyTarget,
    session::{self, FocusRequest},
    view::SessionView,
};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot, watch};

use super::{
    Command, Msg, Ordered, OrderedTx, Workspace, focus_target_gone,
    ordered_queue::uses_server_focus,
    presenter_window::surface_target::SurfaceTarget,
    switching::{TAB_PICK_FAILED, tab_focus_missing, tab_pick_error, tab_pick_view},
};

pub(super) type FocusReply = watch::Receiver<Option<FocusView>>;

pub(super) struct LocalPaneFocus {
    pub(super) block: Option<String>,
    pub(super) revision: FocusReply,
    pub(super) paste_focus: Option<FocusReply>,
    pub(super) tab_choice: Option<(u64, String, String)>,
    main: Option<MainFocus>,
}

struct MainFocus {
    since: u64,
    tab: Option<String>,
    block: Option<String>,
    explicit: bool,
    require_active: bool,
    allow_fallback: bool,
}

#[derive(PartialEq, Eq)]
enum MainFocusState {
    Waiting,
    Proved,
    Ended,
}

impl MainFocus {
    fn state(&self, focus: &LocalPaneFocus, view: SessionView<'_>) -> MainFocusState {
        use MainFocusState::*;
        let rev = view.revision();
        let reply = *focus.revision.borrow();
        match reply {
            Some(FocusView::Confirmed(at) | FocusView::Unanswered(at)) if rev < at => return Waiting,
            Some(FocusView::Confirmed(at)) if !self.explicit && rev > at => return Ended,
            // A newer admitted view is usable independently, not as proof of this request.
            Some(FocusView::Unanswered(_)) => return Ended,
            None if focus.revision.has_changed().is_err() => return Ended,
            None if !self.explicit || rev <= self.since => return Waiting,
            _ => {}
        }
        let active = view.active_window_id();
        let tab = match (&self.tab, &self.block) {
            (Some(tab), _) => view.window(tab).or_else(|| self.allow_fallback.then(|| view.window(active?)).flatten()),
            (None, Some(block)) => view.window_of(block),
            (None, None) => active.and_then(|tab| view.window(tab)),
        };
        if tab.is_some_and(|tab| {
            (!self.require_active || active == tab.id())
                && tab.focused_block_id().is_some_and(|block| self.block.as_deref().is_none_or(|want| want == block))
        }) {
            Proved
        } else if reply.is_some() {
            // This revision cannot confirm the requested target.
            Ended
        } else {
            Waiting
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum FocusView {
    Confirmed(u64),
    Unanswered(u64),
}

pub(super) struct PresenterPaneFocus {
    connection: u64,
    tab: String,
    block: String,
    revision: watch::Receiver<Option<FocusView>>,
    last_disagreement: Option<u64>,
    pub(super) needs_reselection: bool,
    retired: bool,
    layer: Option<LayerChoice>,
}

#[derive(Default)]
struct LayerChoice {
    last_match: Option<u64>,
    confirmed: Cell<bool>,
}

impl PresenterPaneFocus {
    pub(super) fn block(&self) -> &str {
        &self.block
    }

    pub(super) fn owns_input(&self) -> bool {
        !self.retired || self.needs_reselection
    }

    pub(super) fn retired_on_other_connection(&self, connection: u64) -> bool {
        !self.owns_input() && self.connection != connection
    }

    fn matches(&self, view: SessionView<'_>) -> bool {
        view.window(&self.tab).and_then(|tab| tab.focused_block_id()) == Some(&self.block)
    }

    pub(super) fn admit(&mut self, connection: u64, view: SessionView<'_>) {
        if self.connection != connection {
            // The same client resumed. Only its admitted direct view can renew the old proof.
            self.needs_reselection |= match &self.layer {
                Some(layer) => {
                    let confirmed =
                        layer.confirmed.get() || layer.last_match.is_some_and(|rev| self.proves_choice(rev));
                    layer.confirmed.set(confirmed);
                    !confirmed
                }
                None => !self.matches(view),
            };
            if let Some(layer) = &mut self.layer {
                layer.last_match = None;
            }
            let proof = (!self.needs_reselection).then(|| FocusView::Confirmed(view.revision()));
            self.connection = connection;
            self.revision = watch::channel(proof).1;
            self.last_disagreement = None;
            return;
        }
        let matches = self.matches(view);
        if let Some(layer) = &self.layer {
            // Complete the choice while its matching view is current. If a
            // peer changed focus before the reply, the disagreement still wins.
            if layer.last_match.is_some_and(|rev| self.proves_choice(rev))
                || (matches && self.proves_choice(view.revision()))
            {
                layer.confirmed.set(true);
            }
        }
        if let Some(layer) = &mut self.layer {
            layer.last_match = matches.then(|| view.revision());
        }
        if !matches {
            self.last_disagreement = Some(view.revision());
        }
    }

    fn proves_choice(&self, revision: u64) -> bool {
        matches!(*self.revision.borrow(), Some(FocusView::Confirmed(at))
            if revision >= at && self.last_disagreement.is_none_or(|rev| rev < at))
    }

    pub(super) fn input_block(&self, connection: u64, view: SessionView<'_>) -> Option<&str> {
        if self.connection != connection || self.needs_reselection {
            return None;
        }
        if self.layer.as_ref().is_some_and(|layer| layer.confirmed.get()) {
            return Some(&self.block);
        }
        if self.matches(view) && self.proves_choice(view.revision()) {
            if let Some(layer) = &self.layer {
                // A confirmed pane belongs to this surface even if Rex later focuses another tab or pane.
                layer.confirmed.set(true);
            }
            return Some(&self.block);
        }
        None
    }
}

impl LocalPaneFocus {
    fn pending_paste(&self) -> Option<&FocusReply> {
        self.paste_focus.as_ref().filter(|reply| reply.has_changed().is_ok())
    }

    pub(super) fn pending_reply(&self) -> Option<FocusReply> {
        // A paste can still be checking this choice after the focus request has finished.
        if let Some(reply) = self.pending_paste() {
            return Some(reply.clone());
        }
        // A settled choice can still be waiting for a view. Fresh keys don't depend on its reply.
        (self.revision.borrow().is_none() && self.revision.has_changed().is_ok()).then(|| self.revision.clone())
    }

    pub(super) fn confirmed_at(&self, view: SessionView<'_>, block: Option<&str>) -> bool {
        // A later revision can already include a peer's choice. When the
        // main tab is pinned, a separate read can only prove a named pane.
        if !matches!(*self.revision.borrow(), Some(FocusView::Confirmed(at)) if at == view.revision()) {
            return false;
        }
        match &self.main {
            None => self.block.as_deref().is_none_or(|target| Some(target) == block),
            Some(main) => {
                main.explicit
                    && main.block.as_deref().is_some_and(|target| Some(target) == block)
                    && main.state(self, view) == MainFocusState::Proved
            }
        }
    }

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

pub(crate) struct CancelledPresenterFocus {
    pub(super) token: super::PresenterToken,
    pub(super) receipt: FocusReply,
}

pub(super) struct FocusCompletion {
    pub(super) reply: watch::Sender<Option<FocusView>>,
    pub(super) from_revision: u64,
    pub(super) may_focus: Option<oneshot::Sender<bool>>,
    pub(super) tab_pick: Option<(u64, u64, String, String)>,
    pub(super) read: Option<(u64, u64, String)>,
    pub(super) _ordered_until_view: Option<oneshot::Sender<()>>,
    pub(super) failure_notice: Option<&'static str>,
    pub(super) surface: Option<SurfaceTarget>,
    pub(super) directional: bool,
    pub(super) hold: Option<super::directional_hold::HoldLink>,
}

impl FocusCompletion {
    pub(super) async fn finish_presenter(
        self,
        method: &str,
        result: &anyhow::Result<Value>,
        ctl: &Control,
        replies: &mpsc::UnboundedSender<Msg>,
    ) -> bool {
        if result.as_ref().is_ok_and(|reply| !reply["revision"].is_u64()) || method == "client.action" {
            self.observe(ctl, replies, result.as_ref().is_err_and(control::is_outcome_unknown)).await;
            return false;
        }
        self.finish(result, ctl, replies)
    }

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

    pub(super) async fn observe(mut self, ctl: &Control, replies: &mpsc::UnboundedSender<Msg>, unknown: bool) {
        // A read shows what Rex focused, not that this request did it.
        self.hold = None;
        let Some((control_id, connection, session)) = self.read.take() else { return };
        if self.reply.is_closed() {
            return;
        }
        let observed = if unknown {
            None
        } else {
            let read = ctl.call_on_connection(connection, "session.view", json!({"session_id": session}));
            tokio::select! {
                result = read => result.ok(),
                () = self.reply.closed() => return,
            }
        };
        if let Some(raw) = observed {
            let view = session::unwrap_view(raw);
            if view["revision"].as_u64().is_some_and(|revision| revision >= self.from_revision)
                && SessionView::of(&view).session_id().is_none_or(|id| id == session)
                && matches!(view.get("windows"), Some(Value::Array(_) | Value::Null))
            {
                self.finish_revision(Ok(view["revision"].as_u64()));
                let _ = replies.send(Msg::View { control_id, connection, session, view });
                return;
            }
        }
        self.unconfirmed();
    }

    fn unconfirmed(self) {
        let _ = self.reply.send(Some(FocusView::Unanswered(self.from_revision.saturating_add(1))));
    }

    pub(super) fn finish_revision(self, result: Result<Option<u64>, &anyhow::Error>) {
        if let Some(reply) = self.may_focus {
            // An unanswered request may still take effect in a later view.
            let _ = reply.send(result.is_ok() || result.is_err_and(control::is_unanswered));
        }
        let needed_revision = match result {
            Ok(None) if self.read.is_some() => Some(FocusView::Unanswered(self.from_revision.saturating_add(1))),
            Ok(revision) => revision.map(FocusView::Confirmed),
            Err(error)
                if session::create::is_create_unconfirmed(error)
                    || (self.read.is_some() && control::is_outcome_unknown(error)) =>
            {
                Some(FocusView::Unanswered(self.from_revision.saturating_add(1)))
            }
            Err(_) => None,
        };
        if let Some(revision) = needed_revision {
            let _ = self.reply.send(Some(revision));
        }
        if let (Some(hold), Ok(Some(revision))) = (&self.hold, result) {
            hold.replied(revision);
        }
    }
}

pub(super) enum FocusCall {
    Select { session: String, request: FocusRequest },
    Mutation { method: &'static str, payload: Value },
}

impl FocusCall {
    pub(super) fn select(session: &str, request: FocusRequest) -> Self {
        Self::Select { session: session.to_owned(), request }
    }

    pub(super) fn mutation(method: &'static str, payload: Value) -> Self {
        Self::Mutation { method, payload }
    }

    pub(super) fn selection(&self) -> Option<&FocusRequest> {
        match self {
            Self::Select { request, .. } => Some(request),
            Self::Mutation { .. } => None,
        }
    }

    pub(super) fn method(&self) -> &'static str {
        match self {
            Self::Select { request, .. } => request.method(),
            Self::Mutation { method, .. } => method,
        }
    }

    pub(super) fn into_payload(self) -> Value {
        match self {
            Self::Select { session, request } => request.payload(&session),
            Self::Mutation { payload, .. } => payload,
        }
    }

    pub(super) fn uses_server_focus(&self) -> bool {
        match self {
            Self::Select { request, .. } => match request {
                FocusRequest::Block(_) | FocusRequest::Window(_) => false,
                FocusRequest::Direction { .. }
                | FocusRequest::NextPane { .. }
                | FocusRequest::PreviousPane { .. }
                | FocusRequest::NextWindow { .. }
                | FocusRequest::PreviousWindow { .. } => true,
            },
            Self::Mutation { method, payload } => uses_server_focus(method, payload),
        }
    }
}

/// The latest receipt covers earlier jobs because the worker submits them in FIFO order.
#[derive(Default)]
pub(super) struct FocusOrder(RefCell<Option<FocusReceipt>>);

#[derive(Clone)]
pub(super) enum PasteAddress {
    Pane(String),
    Pending(PasteKeyTarget),
}

struct FocusReceipt {
    connection: u64,
    sent: oneshot::Receiver<()>,
    pane_input: bool,
    paste_target: Option<(String, PasteAddress)>,
}

impl FocusOrder {
    pub(super) fn track(&mut self, connection: u64) -> oneshot::Sender<()> {
        self.track_receipt(connection, self.pane_input_pending(connection), None)
    }

    pub(super) fn track_pane_input(&mut self, connection: u64) -> oneshot::Sender<()> {
        self.track_receipt(connection, true, None)
    }

    pub(super) fn track_paste(
        &mut self,
        connection: u64,
        target: Option<(String, PasteAddress)>,
    ) -> oneshot::Sender<()> {
        self.track_receipt(connection, true, target)
    }

    /// Only adjacent input inherits a paste address. Navigation starts a new choice.
    pub(super) fn track_following_input(&mut self, connection: u64, requires_pane_order: bool) -> oneshot::Sender<()> {
        let pane_input = self.pane_input_pending(connection) || requires_pane_order;
        let target = self.0.get_mut().as_mut().and_then(|receipt| receipt.paste_target.take());
        self.track_receipt(connection, pane_input, target)
    }

    pub(super) fn paste_target(&self, connection: u64, session: &str) -> Option<PasteAddress> {
        if !self.pending(connection) {
            return None;
        }
        let latest = self.0.borrow();
        let (owner, block) = latest.as_ref()?.paste_target.as_ref()?;
        (owner == session).then(|| block.clone())
    }

    fn track_receipt(
        &mut self,
        connection: u64,
        pane_input: bool,
        paste_target: Option<(String, PasteAddress)>,
    ) -> oneshot::Sender<()> {
        let (sent, receipt) = oneshot::channel();
        *self.0.get_mut() = Some(FocusReceipt { connection, sent: receipt, pane_input, paste_target });
        sent
    }

    pub(super) fn pane_input_pending(&self, connection: u64) -> bool {
        self.pending(connection) && self.0.borrow().as_ref().is_some_and(|receipt| receipt.pane_input)
    }

    pub(super) fn queue(
        &mut self,
        tx: &OrderedTx,
        connection: u64,
        call: FocusCall,
        completed: Option<FocusCompletion>,
        ignore_missing: bool,
    ) {
        let sent = self.track(connection);
        let _ = tx.send(Ordered::Focus { connection, call, sent, completed, ignore_missing, error_notice: None });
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

pub(super) fn command_direction(command: &Command) -> Option<(Direction, bool)> {
    match command {
        Command::Focus(name) => Some((Direction::parse(name)?, true)),
        Command::FocusNoWrap(name) => Some((Direction::parse(name)?, false)),
        _ => None,
    }
}

impl Workspace {
    pub fn focused_block(&self) -> Option<String> {
        if !self.main_stage_requires_address() {
            return self.server_focused_block();
        }
        self.stage_focused_block().map(str::to_owned)
    }

    pub(super) fn server_focused_block(&self) -> Option<String> {
        session::focused_block(self.snapshot().raw())
    }

    pub(super) fn focus_request_pending(&self, connection: u64) -> bool {
        if !self.main_stage_requires_address() {
            return self.focus_order.pending(connection);
        }
        self.presenter_focus_order.pending(connection) || self.focus_order.pending(connection)
    }

    fn pane_focus_pending_at(&self, focus: &LocalPaneFocus, revision: u64) -> bool {
        // A view can arrive before the worker sends keys queued behind relative focus.
        focus.unseen_at(revision) || (focus.block.is_none() && self.focus_order.pending(self.accepted_epoch()))
    }

    pub(super) fn pending_pane_focus(&self) -> Option<&LocalPaneFocus> {
        if !self.main_stage_requires_address() {
            return self.pending_pane_focus_ordinary();
        }
        self.pending_presenter_pane_focus()
    }

    fn pending_pane_focus_ordinary(&self) -> Option<&LocalPaneFocus> {
        self.local_pane_focus.as_ref().filter(|focus| self.pane_focus_pending_at(focus, self.view_floor()))
    }

    fn pending_presenter_pane_focus(&self) -> Option<&LocalPaneFocus> {
        self.local_pane_focus.as_ref().filter(|focus| match &focus.main {
            Some(main) => self.keeps_main_tab() && main.state(focus, self.snapshot()) == MainFocusState::Waiting,
            None => self.pane_focus_pending_at(focus, self.view_floor()),
        })
    }

    fn main_focus_unproved(&self) -> bool {
        self.local_pane_focus.as_ref().is_some_and(|focus| {
            focus.main.as_ref().is_some_and(|main| main.state(focus, self.snapshot()) == MainFocusState::Waiting)
        })
    }

    pub(super) fn main_window_input_pending(&self) -> bool {
        if !self.main_stage_requires_address() {
            return false;
        }
        self.post_restore.is_some()
            || (self.main_focus_unproved()
                || self.main_tab_creation_pending()
                || self.is_switching()
                || self.has_chosen_host_switch()
                || self.focus_navigation.in_flight()
                || self.main_tab_move_pending()
                || self.float_tab_in_progress()
                || self.pane_drop_in_progress())
    }

    pub(super) fn reconcile_ordinary_pane_focus(&mut self, revision: u64) {
        if self.local_pane_focus.as_ref().is_some_and(|focus| {
            focus.main.is_none()
                && !focus.unanswered()
                && focus.pending_paste().is_none()
                && !self.pane_focus_pending_at(focus, revision)
        }) {
            self.local_pane_focus = None;
        }
    }

    pub(super) fn reconcile_main_focus(&mut self) {
        let view = self.snapshot();
        let Some((focus, main)) = self.local_pane_focus.as_ref().and_then(|focus| Some((focus, focus.main.as_ref()?)))
        else {
            return;
        };
        let state = main.state(focus, view);
        if state == MainFocusState::Waiting {
            return;
        }
        // A named pane can be newer than the picker snapshot that sent the choice.
        if state == MainFocusState::Proved
            && main.explicit
            && let Some(tab) =
                main.tab.as_deref().or_else(|| view.window_of(main.block.as_deref()?)?.id()).map(str::to_owned)
        {
            self.choose_main_tab(&tab);
        }
        self.local_pane_focus = None;
    }

    pub(super) fn retire_directional_focus_choice(&mut self, surface: super::SurfaceKey, receipt: &FocusReply) {
        use super::{SurfaceKey, presenters::Scope};
        match surface {
            SurfaceKey::Main => {
                self.local_pane_focus.take_if(|choice| choice.revision.same_channel(receipt));
            }
            SurfaceKey::Presenter(token) if matches!(self.presenters.scope(token), Some(Scope::Tab(_))) => {
                self.with_surface(surface, |ws| {
                    if let Some(choice) = ws.surface.presenter_pane_focus.as_mut()
                        && choice.revision.same_channel(receipt)
                    {
                        // Fall back to shown focus without losing the receipt for a late submission cancellation.
                        choice.retired = true;
                    }
                });
            }
            SurfaceKey::Presenter(_) => {}
        }
    }

    pub(super) fn clear_presenter_focus(&mut self) {
        if self.local_pane_focus.as_ref().is_some_and(|focus| focus.main.is_some()) {
            self.local_pane_focus = None;
        }
        self.presenter_focus_order = FocusOrder::default();
    }

    pub(crate) fn chosen_pane(&self) -> Option<&str> {
        self.focused_input_pane().filter(|block| !self.main_pane_is_lent(block))
    }

    pub(super) fn focused_input_pane(&self) -> Option<&str> {
        if !self.main_stage_requires_address() {
            return self.focused_input_pane_ordinary();
        }
        self.focused_presenter_input_pane()
    }

    fn focused_input_pane_ordinary(&self) -> Option<&str> {
        self.pending_pane_focus()
            .and_then(|focus| focus.block.as_deref())
            .or_else(|| self.snapshot().active_window()?.focused_block_id())
    }

    fn focused_presenter_input_pane(&self) -> Option<&str> {
        let view = self.snapshot();
        let tab = self.main_tab_id();
        self.pending_pane_focus()
            .and_then(|focus| focus.block.as_deref())
            .filter(|block| !self.keeps_main_tab() || view.window_of(block).and_then(|w| w.id()) == tab)
            .or_else(|| self.stage_focused_block())
    }

    pub(crate) fn should_focus_pane(&self, block: &str) -> bool {
        // The visible focus can still be stale after relative navigation.
        self.focused_input_pane() != Some(block) || self.pending_pane_focus().is_some_and(|focus| focus.block.is_none())
    }

    pub(super) fn location(&self) -> Option<crate::history::Location> {
        if !self.main_stage_requires_address() {
            return self.location_ordinary();
        }
        Some(crate::history::Location::new(self.shown_id(), self.stage_tab()?.id()?, self.stage_focused_block()?))
    }

    /// Where the user is: this session, its active tab and that tab's
    /// focused pane.
    fn location_ordinary(&self) -> Option<crate::history::Location> {
        let w = session::active_window(self.snapshot().raw())?;
        let tab = w["window_id"].as_str()?;
        let pane = w["focused_block_id"].as_str()?;
        Some(crate::history::Location::new(self.shown_id(), tab, pane))
    }

    pub(super) fn server_focus_matches_main(&self) -> bool {
        !self.main_stage_requires_address()
            || (self.post_restore.is_none()
                && !self.main_focus_unproved()
                && self.main_tab_id() == self.snapshot().active_window_id()
                && self.main_focused_block().is_some()
                && !self.main_tab_creation_pending()
                && self.pending_pane_focus().is_none()
                && !self.announced_after(self.shown_id(), self.view_floor()))
    }

    pub(super) fn submit_focus(&mut self, request: FocusRequest) {
        let call = FocusCall::select(self.shown_id(), request);
        self.selecting_focus();
        self.submit_focus_call(call, FocusErrors::Report);
    }

    pub(super) fn submit_focus_mutation(&mut self, method: &'static str, payload: Value) {
        self.selecting_focus();
        self.submit_focus_call(FocusCall::mutation(method, payload), FocusErrors::Report);
    }

    pub(super) fn submit_selected_focus(&mut self, session: &str, request: FocusRequest, errors: FocusErrors) {
        self.submit_focus_call(FocusCall::select(session, request), errors);
    }

    fn submit_focus_call(&mut self, call: FocusCall, errors: FocusErrors) {
        if self.main_stage_requires_address() {
            self.submit_presenter_focus(call, errors);
        } else {
            self.submit_ordinary_focus(call, errors);
        }
    }

    fn submit_ordinary_focus(&mut self, call: FocusCall, errors: FocusErrors) {
        self.expect_focus_change();
        let navigation = self.navigation;
        let connection = self.accepted_epoch();
        let Some(ctl) = self.installed_control().cloned().filter(|_| self.current_control(connection)) else { return };
        let selection = call.selection();
        let block = self.known_focus_block(selection);
        let predicted = block.clone().or_else(|| self.relative_focus_block(selection?));
        if let Some(target) = predicted.as_deref() {
            self.set_input_focus(connection, self.shown_id(), Some(target));
        }
        let mut completed = self.expect_pane_focus(block, None);
        if let Some(source) = self.main_tab_id() {
            let has_other_tabs = self.snapshot().windows().nth(1).is_some();
            // Relative requests resolve on the server, possibly after a reorder.
            let target = match selection {
                Some(FocusRequest::NextWindow { .. }) if has_other_tabs => Some("next tab"),
                Some(FocusRequest::PreviousWindow { .. }) if has_other_tabs => Some("previous tab"),
                Some(FocusRequest::Window(tab)) if tab != source || has_other_tabs => Some(tab.as_str()),
                _ => None,
            };
            if let Some(target) = target {
                let choice = (navigation, source.to_owned(), target.to_owned());
                self.retire_session_composition();
                self.local_pane_focus.as_mut().unwrap().tab_choice = Some(choice);
            }
        }
        let ignore_missing = matches!(errors, FocusErrors::IgnoreMissing);
        if let FocusErrors::AnythingTab(tab) = errors {
            completed.tab_pick = Some((connection, navigation, self.shown_id().to_owned(), tab));
        }
        if let Some(tx) = &self.ordered_tx
            && self.focus_order.pending(connection)
        {
            // Keep later choices behind this one too, even once the first request has been sent.
            self.focus_order.queue(tx, connection, call, Some(completed), ignore_missing);
            return;
        }
        // Keep ordinary focus in input order without waiting for the ordered worker.
        let method = call.method();
        let answer = ctl.request_on_connection(connection, method, call.into_payload());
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

    fn known_focus_block(&self, selection: Option<&FocusRequest>) -> Option<String> {
        let Some(FocusRequest::Block(block)) = selection else { return None };
        self.snapshot().block(block).is_some().then(|| block.clone())
    }

    /// Predicts a relative focus target for availability checks while the server resolves the request.
    fn relative_focus_block(&self, request: &FocusRequest) -> Option<String> {
        let displayed = |pane: &str| self.surface_presents(super::presenters::Presenter::Main, pane);
        match *request {
            FocusRequest::Direction { direction, wrap } => {
                let origin = self.stage_focused_block().filter(|id| displayed(id))?;
                let tab = self.stage_tab()?;
                let recent = self.history.recent_panes(self.shown_id(), tab.id()?);
                self.directional_pane(tab, origin, direction, wrap, &recent).map(str::to_owned)
            }
            FocusRequest::NextPane { wrap } | FocusRequest::PreviousPane { wrap } => {
                let origin = self.stage_focused_block().filter(|id| displayed(id))?;
                let blocks = self.directional_blocks();
                let mut ids = focus_direction::pane_order(self.stage_tab()?);
                ids.retain(|id| blocks.get(id) == Some(&super::presenters::Presenter::Main));
                focus_direction::cycle(&ids, origin, matches!(request, FocusRequest::NextPane { .. }), wrap)
                    .map(str::to_owned)
            }
            FocusRequest::NextWindow { wrap } | FocusRequest::PreviousWindow { wrap } => {
                let tab = self.relative_tab_choice(request, wrap)?;
                self.snapshot().window(&tab)?.focused_block_id().map(str::to_owned)
            }
            FocusRequest::Block(_) | FocusRequest::Window(_) => None,
        }
    }

    fn relative_tab_choice(&self, request: &FocusRequest, wrap: bool) -> Option<String> {
        focus_direction::cycle(
            &self.shown_tab_order(),
            self.main_tab_id()?,
            matches!(request, FocusRequest::NextWindow { .. }),
            wrap,
        )
        .map(str::to_owned)
    }

    fn addressed_focus(&self, request: FocusRequest) -> Option<FocusRequest> {
        match request {
            FocusRequest::Block(_) | FocusRequest::Window(_) => Some(request),
            FocusRequest::NextWindow { wrap } | FocusRequest::PreviousWindow { wrap } => {
                self.relative_tab_choice(&request, wrap).map(FocusRequest::Window)
            }
            _ if self.main_window_input_pending() => None,
            FocusRequest::Direction { .. } | FocusRequest::NextPane { .. } | FocusRequest::PreviousPane { .. } => {
                self.relative_focus_block(&request).map(FocusRequest::Block)
            }
        }
    }

    fn submit_presenter_focus(&mut self, call: FocusCall, errors: FocusErrors) {
        if self.post_restore.is_some() {
            return;
        }
        let directional = matches!(
            call.selection(),
            Some(FocusRequest::Direction { .. } | FocusRequest::NextPane { .. } | FocusRequest::PreviousPane { .. })
        );
        let call = match call {
            FocusCall::Select { session, request } => {
                let Some(request) = self.addressed_focus(request) else { return };
                FocusCall::Select { session, request }
            }
            mutation if mutation.uses_server_focus() => return,
            mutation => mutation,
        };
        let surface = if directional {
            let Some(FocusRequest::Block(block)) = call.selection() else { return };
            let Some(target) = self.directional_block_target(super::presenters::Presenter::Main, block) else { return };
            Some(target)
        } else if self.is_quick_terminal() {
            let block = match &call {
                FocusCall::Select { session, request: FocusRequest::Block(block) }
                    if session == self.shown_id()
                        && self.surface_presents(super::presenters::Presenter::Main, block) =>
                {
                    Some(block.as_str())
                }
                FocusCall::Mutation { method, payload } if self.allows_quick_rpc(method, payload) => {
                    payload["block_id"].as_str()
                }
                _ => return,
            };
            if let Some(block) = block {
                let Some(target) = self.quick_pane_target(block) else { return };
                Some(target)
            } else {
                None
            }
        } else {
            None
        };
        self.expect_focus_change();
        let navigation = self.navigation;
        let connection = self.accepted_epoch();
        let Some(ctl) = self.installed_control().cloned().filter(|_| self.current_control(connection)) else { return };
        let selection = call.selection();
        let block = self.known_focus_block(selection);
        let (tab, addressed_block) = match selection {
            Some(FocusRequest::Block(block)) => {
                (self.snapshot().window_of(block).and_then(|tab| tab.id()), Some(block.as_str()))
            }
            Some(FocusRequest::Window(tab)) => (Some(tab.as_str()), None),
            _ => (self.main_tab_id(), None),
        };
        let main = MainFocus {
            since: self.view_floor(),
            tab: tab.map(str::to_owned),
            block: addressed_block.map(str::to_owned),
            explicit: selection.is_some(),
            require_active: addressed_block.is_some(),
            allow_fallback: false,
        };
        if main.explicit
            && let Some(tab) = main.tab.as_deref()
        {
            self.choose_main_tab(tab);
            self.sync_main_tab_shelf();
        }
        let hold_target = surface.clone().filter(|_| directional);
        let mut completed = self.expect_focus_target(block, None, Some(main));
        completed.surface = surface;
        completed.directional = directional;
        let ignore_missing = matches!(errors, FocusErrors::IgnoreMissing);
        if let FocusErrors::AnythingTab(tab) = errors {
            completed.tab_pick = Some((connection, navigation, self.shown_id().to_owned(), tab));
        }
        if let Some(target) = hold_target {
            self.start_directional_hold(target, &mut completed, true);
        }
        // Restore reads behind presenter choices in the same worker.
        if let Some(tx) = &self.ordered_tx {
            self.presenter_focus_order.queue(tx, connection, call, Some(completed), ignore_missing);
        } else {
            let method = call.method();
            let answer = ctl.request_on_connection(connection, method, call.into_payload());
            let tx = self.msg_tx.clone();
            let quiet = completed.hold.as_ref().map(super::directional_hold::HoldLink::quiet);
            self.rt.spawn(async move {
                let result = answer.await;
                let reported = completed.finish_presenter(method, &result, &ctl, &tx).await;
                if let Err(e) = result
                    && !reported
                    && !quiet.is_some_and(|quiet| quiet.load(std::sync::atomic::Ordering::Relaxed))
                    && (!ignore_missing || !focus_target_gone(&e))
                {
                    let error = format!("{method}: {e:#}");
                    let _ = tx.send(Msg::NavigationError { connection, navigation, error });
                }
            });
        }
    }

    pub(super) fn expect_pane_focus(
        &mut self,
        block: Option<String>,
        may_focus: Option<oneshot::Sender<bool>>,
    ) -> FocusCompletion {
        if !self.main_stage_requires_address() {
            return self.expect_focus_target(block, may_focus, None);
        }
        let main = MainFocus {
            since: self.view_floor(),
            tab: self.main_tab_id().map(str::to_owned),
            block: None,
            explicit: false,
            require_active: false,
            allow_fallback: false,
        };
        self.expect_focus_target(block, may_focus, Some(main))
    }

    pub(super) fn expect_compound_focus(&mut self) -> Option<FocusCompletion> {
        self.presenters.has_assignments().then(|| {
            self.expect_focus_change();
            let main = MainFocus {
                since: self.view_floor(),
                tab: self.main_tab_id().map(str::to_owned),
                block: None,
                explicit: false,
                require_active: false,
                allow_fallback: true,
            };
            let mut completed = self.expect_focus_target(None, None, Some(main));
            completed._ordered_until_view = Some(self.presenter_focus_order.track(self.accepted_epoch()));
            completed
        })
    }

    pub(super) fn queue_focus_mutation(&mut self, method: &'static str, payload: Value) {
        if !self.presenters.has_assignments() {
            self.call_ordered(method, payload);
            return;
        }
        if let Some(connection) = self.forward_connection()
            && let Some(tx) = self.ordered_tx.clone()
        {
            let completed = self.expect_compound_focus().unwrap();
            self.presenter_focus_order.queue(
                &tx,
                connection,
                FocusCall::mutation(method, payload),
                Some(completed),
                false,
            );
        }
    }

    pub(super) fn queue_moved_pane_focus(&mut self, tab: &str, block: &str) {
        let call = FocusCall::select(self.shown_id(), FocusRequest::Block(block.to_owned()));
        if !self.presenters.has_assignments() {
            self.call_ordered(call.method(), call.into_payload());
            return;
        }
        let Some(connection) = self.forward_connection() else { return };
        let Some(tx) = self.ordered_tx.clone() else { return };
        self.choose_main_tab(tab);
        self.sync_main_tab_shelf();
        let main = MainFocus {
            since: self.view_floor(),
            tab: Some(tab.to_owned()),
            block: Some(block.to_owned()),
            explicit: true,
            require_active: true,
            allow_fallback: false,
        };
        let completed = self.expect_focus_target(Some(block.to_owned()), None, Some(main));
        self.presenter_focus_order.queue(&tx, connection, call, Some(completed), false);
    }

    pub(super) fn queue_script_action(&mut self, payload: Value, target: Option<SurfaceTarget>, is_held: bool) {
        let Some(tx) = self.ordered_tx.clone() else { return };
        // A held key can repeat faster than Rex answers, and what piled up would run on after its release.
        if is_held && tx.client_action_pending(&payload) {
            return;
        }
        if !self.keeps_main_tab() {
            // Its session and pane were chosen on this connection, so it must not go out on the next one.
            let Some(connection) = self.installed_control().map(Control::connection) else { return };
            let from_key = payload["origin"] == "key";
            if from_key {
                self.note_server_action_key();
            }
            if from_key && self.pending_pane_focus().is_some() {
                // The click's view may arrive before the worker submits this action. Keep later keys behind it.
                let sent = self.focus_order.track_pane_input(connection);
                let call = FocusCall::mutation("client.action", payload);
                let _ = tx.send(Ordered::Focus {
                    connection,
                    call,
                    sent,
                    completed: None,
                    ignore_missing: false,
                    error_notice: None,
                });
            } else {
                let _ = tx.send(Ordered::RemoteCall(connection, "client.action".to_owned(), payload));
            }
            return;
        }
        let Some(connection) = self.forward_connection() else { return };
        if payload["origin"] == "key" {
            self.note_server_action_key();
        }
        let mut completed = self.expect_binding_focus();
        completed.surface = target;
        self.presenter_focus_order.queue(
            &tx,
            connection,
            FocusCall::mutation("client.action", payload),
            Some(completed),
            false,
        );
    }

    pub(super) fn expect_binding_focus(&mut self) -> FocusCompletion {
        debug_assert!(self.keeps_main_tab());
        self.expect_focus_change();
        let tab = self.main_tab_id().filter(|_| self.keeps_main_tab()).map(str::to_owned);
        let main = MainFocus {
            since: self.view_floor(),
            tab,
            block: None,
            explicit: false,
            require_active: true,
            allow_fallback: false,
        };
        let mut completed = self.expect_focus_target(None, None, Some(main));
        completed._ordered_until_view = Some(self.presenter_focus_order.track(self.accepted_epoch()));
        completed
    }

    pub(super) fn cancel_presenter_focus(
        &mut self,
        cancelled: CancelledPresenterFocus,
        cx: &mut gpui_kit::Context<Self>,
    ) {
        self.with_surface(super::SurfaceKey::Presenter(cancelled.token), |ws| {
            if let Some(choice) = ws.surface.presenter_pane_focus.as_mut()
                && choice.revision.same_channel(&cancelled.receipt)
            {
                choice.needs_reselection = true;
                ws.redraw_entered_stage(cx);
            }
        });
    }

    pub(crate) fn focus_presented_pane(&mut self, block: &str) {
        self.focus_presented_pane_inner(block, false);
    }

    pub(super) fn focus_directional_presented_pane(&mut self, block: &str) {
        self.focus_presented_pane_inner(block, true);
    }

    fn focus_presented_pane_inner(&mut self, block: &str, directional: bool) {
        if let super::SurfaceKey::Presenter(_) = self.surface.key {
            self.end_directional_hold(self.surface.key);
        }
        if self.is_layer_stage()
            && self.stage_layer().is_some_and(|(_, layout)| layout["split"].is_null())
            && self.surface.presenter_pane_focus.is_none()
            && self.surface.initial_layer_pane.as_deref() == Some(block)
        {
            // An unsplit window already has an addressed route until its opening pane leaves.
            return;
        }
        use super::{SurfaceKey, presenters::Presenter};
        let SurfaceKey::Presenter(token) = self.surface.key else { return };
        let surface = Presenter::Window(token);
        let target = if directional {
            self.directional_block_target(surface, block)
        } else {
            self.presented_block_target(surface, block)
        };
        let Some(target) = target else { return };
        let Some(tab) = self.stage_tab().and_then(|tab| tab.id()).map(str::to_owned) else { return };
        let Some(tx) = self.ordered_tx.clone() else { return };
        let view = self.snapshot();
        let already_focused = self
            .surface
            .presenter_pane_focus
            .as_ref()
            .filter(|choice| choice.owns_input())
            .is_none_or(|choice| choice.input_block(target.connection, view).is_some())
            && !self.focus_request_pending(target.connection)
            && self.server_stage_focus_matches(&tab, block);
        let mut completed = self.focus_completion();
        self.surface.presenter_pane_focus = Some(PresenterPaneFocus {
            connection: target.connection,
            tab,
            block: target.block.clone(),
            revision: completed.reply.subscribe(),
            last_disagreement: None,
            needs_reselection: false,
            retired: false,
            layer: self
                .is_layer_stage()
                .then(|| LayerChoice { last_match: None, confirmed: Cell::new(already_focused) }),
        });
        if already_focused {
            completed.finish_revision(Ok(Some(self.view_floor())));
            return;
        }
        completed.read = Some((self.incarnation(), target.connection, target.session.clone()));
        completed.failure_notice = Some("Couldn't confirm which pane is selected. Check the pane before typing.");
        if directional || self.is_layer_stage() {
            completed.surface = Some(target.clone());
            completed.directional = directional;
        }
        if directional {
            self.start_directional_hold(target.clone(), &mut completed, false);
        }
        self.reset_cursor_blink_at(std::time::Instant::now());
        self.presenter_focus_order.queue(
            &tx,
            target.connection,
            FocusCall::Select { session: target.session, request: FocusRequest::Block(block.to_owned()) },
            Some(completed),
            true,
        );
    }

    pub(super) fn server_stage_focus_matches(&self, tab: &str, block: &str) -> bool {
        let view = self.snapshot();
        view.active_window_id() == Some(tab)
            && view.window(tab).and_then(|tab| tab.focused_block_id()) == Some(block)
            && !self.announced_after(self.shown_id(), self.view_floor())
    }

    fn expect_focus_target(
        &mut self,
        block: Option<String>,
        may_focus: Option<oneshot::Sender<bool>>,
        main: Option<MainFocus>,
    ) -> FocusCompletion {
        let mut completed = self.focus_completion();
        completed.read = main.as_ref().map(|_| (self.incarnation(), self.accepted_epoch(), self.shown_id().to_owned()));
        completed.may_focus = may_focus;
        self.local_pane_focus = Some(LocalPaneFocus {
            block,
            tab_choice: None,
            revision: completed.reply.subscribe(),
            paste_focus: None,
            main,
        });
        completed
    }

    pub(super) fn focus_completion(&self) -> FocusCompletion {
        FocusCompletion {
            reply: watch::channel(None).0,
            from_revision: self.view_floor(),
            may_focus: None,
            tab_pick: None,
            read: None,
            _ordered_until_view: None,
            failure_notice: None,
            surface: None,
            hold: None,
            directional: false,
        }
    }
}

mod relative;
#[cfg(test)]
mod tests;
