use super::tiled_drag::hover::ReturnFromHover;
use super::{
    Attachments, Context, Msg, Ordered, SessionView, SwitchHandoff, Value, Workspace, control, focus_target_gone, json,
    mpsc, oneshot, session,
};
use crate::attachments::Transaction;
use crate::history::{Direction, FocusWalk, Location, Step, parse_reverse, reverse_payload, reverse_reply};
use std::collections::VecDeque;

const MAX_QUEUED_STEPS: usize = 32;
const MAX_SKIPS: u8 = 64;

#[derive(Default)]
pub(super) struct Navigation {
    walk: FocusWalk,
    directions: VecDeque<Intent>,
    pending: Option<Pending>,
    sequence: u64,
    needs_origin: bool,
    direct_focus: Option<oneshot::Receiver<bool>>,
}

#[derive(Clone, Copy)]
struct Intent {
    direction: Direction,
    skips: u8,
}

impl Navigation {
    pub(super) fn in_flight(&self) -> bool {
        self.pending.is_some()
    }

    fn cancel_pending(&mut self) {
        self.directions.clear();
        self.pending = None;
        self.needs_origin = false;
        self.direct_focus = None;
    }
}

struct Pending {
    stamp: Stamp,
    intent: Intent,
    returning_from_hover: bool,
    addressed: bool,
    // Dropping this prevents queued work from mutating the server or handing off a view.
    _live: oneshot::Sender<()>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Stamp {
    ticket: u64,
    sequence: u64,
    incarnation: u64,
    connection: u64,
}

impl Stamp {
    fn current(self, ws: &Workspace) -> bool {
        self.ticket == ws.navigation && self.incarnation == ws.incarnation() && ws.current_control(self.connection)
    }
}

pub enum Update {
    Origin { view: Value, ready: oneshot::Sender<Location> },
    HoverNotShown(Value),
    View { target: Location, cursor: Option<u64>, view: Value, shown: oneshot::Sender<SwitchHandoff> },
    Skipped(Option<u64>),
    Empty,
    Stopped(Option<u64>),
    Failed { cursor: Option<u64>, error: anyhow::Error },
}

pub(super) struct Navigate {
    stamp: Stamp,
    here: Location,
    step: Step,
    pick_origin: bool,
    hover_return: Option<ReturnFromHover>,
    direct_focus: Option<oneshot::Receiver<bool>>,
    live: oneshot::Receiver<()>,
    // A later pane choice must not overtake a queued navigation mutation.
    _sent: oneshot::Sender<()>,
}

impl Navigate {
    #[cfg(test)]
    pub(super) fn test_picks_fresh_origin(&self) -> bool {
        self.pick_origin
    }

    #[cfg(test)]
    pub(super) fn test_step(&self) -> &Step {
        &self.step
    }

    #[cfg(test)]
    pub(super) fn test_land(&self, ws: &mut Workspace, view: Value, cursor: Option<u64>, cx: &mut Context<Workspace>) {
        let target = SessionView::of(&view).active_window().unwrap();
        let target = Location::new(ws.shown_id(), target.id().unwrap(), target.focused_block_id().unwrap());
        let (shown, mut receipt) = oneshot::channel();
        ws.navigation_finished(self.stamp, Update::View { target, cursor, view, shown }, cx);
        assert!(matches!(receipt.try_recv(), Ok(SwitchHandoff::Shown(None))));
    }

    fn is_live(&mut self) -> bool {
        matches!(self.live.try_recv(), Err(oneshot::error::TryRecvError::Empty))
    }

    pub(super) async fn run(mut self, attachments: &Attachments, replies: &mpsc::UnboundedSender<Msg>) {
        let result: anyhow::Result<Option<Update>> = async {
            let mut tx = attachments.begin(self.stamp.connection).await?;
            if !self.is_live() {
                return Ok(None);
            }
            if let Some(hover) = self.hover_return.take() {
                return self.return_from_hover(&mut tx, hover, replies).await;
            }
            if self.pick_origin && !self.refresh_origin(&tx, replies).await? {
                return Ok(None);
            }
            let (place, cursor) = match &self.step {
                Step::Reverse(older) => {
                    let Some((cursor, target)) = reverse(&tx, *older).await? else {
                        return Ok(Some(Update::Empty));
                    };
                    if !self.is_live() {
                        return Ok(None);
                    }
                    if target.session == self.here.session && target.pane == self.here.pane {
                        return Ok(Some(Update::Skipped(Some(cursor))));
                    }
                    (target, Some(cursor))
                }
                Step::Replay(target) => (target.clone(), None),
            };
            let switching = place.session != self.here.session;
            let result = self.land(&mut tx, &place, cursor, switching, replies).await;
            if switching {
                tx.release_idle(&place.session).await;
            }
            Ok(result.unwrap_or_else(|error| Some(Update::Failed { cursor, error })))
        }
        .await;
        let update = match result {
            Ok(Some(update)) => update,
            Err(error) => Update::Failed { cursor: None, error },
            Ok(None) => return,
        };
        if self.is_live() {
            let _ = replies.send(Msg::NavigateFinished(self.stamp, update));
        }
    }

    async fn return_from_hover(
        &mut self,
        tx: &mut Transaction<'_>,
        hover: ReturnFromHover,
        replies: &mpsc::UnboundedSender<Msg>,
    ) -> anyhow::Result<Option<Update>> {
        // A sent hover can finish before its view reaches the window. Check
        // after it, in the ordered lane, before undoing just the drag's focus.
        let origin = &hover.origin;
        let view = read_view(tx, origin).await?;
        validate_view(&view, origin)?;
        if !self.is_live() {
            return Ok(None);
        }
        if !hover.owns_view(SessionView::of(&view)) || SessionView::of(&view).block(&origin.pane).is_none() {
            return Ok(Some(Update::HoverNotShown(view)));
        }
        // Start at the current server focus, but skip any other tabs the
        // pointer crossed. The returned cursor belongs to this detour only.
        let args = json!({"session_id": origin.session, "window_id": origin.tab});
        let Some((cursor, target)) = parse_reverse(call_reverse(tx, args).await?)? else {
            return Ok(Some(Update::Stopped(None)));
        };
        anyhow::ensure!(
            target.session == origin.session && target.tab == origin.tab,
            "Rex returned a focus outside the drag's original tab"
        );
        if !self.is_live() {
            return Ok(None);
        }
        self.land(tx, &target, Some(cursor), false, replies).await
    }

    async fn refresh_origin(
        &mut self,
        tx: &Transaction<'_>,
        replies: &mpsc::UnboundedSender<Msg>,
    ) -> anyhow::Result<bool> {
        if let Some(focus) = self.direct_focus.take() {
            anyhow::ensure!(matches!(focus.await, Ok(true)), "the preceding focus change was not confirmed");
        }
        if !self.is_live() {
            return Ok(false);
        }
        let view = read_view(tx, &self.here).await?;
        validate_view(&view, &self.here)?;
        if !self.is_live() {
            return Ok(false);
        }
        let (ready, origin) = oneshot::channel();
        if replies.send(Msg::NavigateFinished(self.stamp, Update::Origin { view, ready })).is_err() {
            return Ok(false);
        }
        let Ok(here) = origin.await else { return Ok(false) };
        self.here = here;
        Ok(self.is_live())
    }

    async fn land(
        &mut self,
        tx: &mut Transaction<'_>,
        target: &Location,
        cursor: Option<u64>,
        switching: bool,
        replies: &mpsc::UnboundedSender<Msg>,
    ) -> anyhow::Result<Option<Update>> {
        let mut view = if cursor.is_some() {
            // As with SessionTarget::Restored, reverse has already moved focus.
            if switching { tx.attach_without_ownership(&target.session).await } else { read_view(tx, target).await }
        } else {
            let before = if switching {
                tx.attach_without_ownership(&target.session).await
            } else {
                read_view(tx, target).await
            };
            let Some(before) = target_view(before)? else { return Ok(Some(Update::Skipped(None))) };
            validate_view(&before, target)?;
            if !self.is_live() {
                return Ok(Some(Update::Skipped(None)));
            }
            if !tx.select_attached_pane(&target.session, &target.pane, &before).await? {
                return Ok(Some(Update::Skipped(None)));
            }
            read_view(tx, target).await
        };
        // If a newer view was announced meanwhile, repeat only the read, not the mutation.
        for may_refresh in [true, false] {
            let Some(raw) = target_view(view)? else { return Ok(Some(Update::Skipped(cursor))) };
            if !self.is_live() {
                return Ok(None);
            }
            let (shown, applied) = oneshot::channel();
            let update = Update::View { target: target.clone(), cursor, view: raw, shown };
            if replies.send(Msg::NavigateFinished(self.stamp, update)).is_err() {
                return Ok(None);
            }
            match applied.await {
                Ok(SwitchHandoff::Shown(done)) => {
                    if switching {
                        tx.shown(&target.session).await;
                        if let Some(done) = done {
                            tx.close_walkthrough(done, &target.session).await;
                        }
                    }
                    return Ok(None);
                }
                Ok(SwitchHandoff::ReadAgain) if may_refresh => view = read_view(tx, target).await,
                Ok(SwitchHandoff::ReadAgain) => return Ok(Some(Update::Stopped(cursor))),
                // Once the view is handed off, only the GUI can finish a rejected step.
                Err(_) => return Ok(None),
            }
        }
        unreachable!("the last handoff cannot request another read")
    }
}

async fn reverse(tx: &Transaction<'_>, older: Option<u64>) -> anyhow::Result<Option<(u64, Location)>> {
    reverse_reply(call_reverse(tx, reverse_payload(older)).await?, older)
}

async fn call_reverse(tx: &Transaction<'_>, args: Value) -> anyhow::Result<Value> {
    let method = if tx.socket.revision()? >= 68 { "server.focus_history.reverse" } else { "focus_history.reverse" };
    tx.socket.call(method, args).await
}

async fn read_view(tx: &Transaction<'_>, target: &Location) -> anyhow::Result<Value> {
    tx.socket.call("session.view", json!({"session_id": target.session})).await.map(session::unwrap_view)
}

fn target_view(view: anyhow::Result<Value>) -> anyhow::Result<Option<Value>> {
    match view {
        Err(error) if focus_target_gone(&error) => Ok(None),
        result => result.map(Some),
    }
}

fn validate_view(raw: &Value, target: &Location) -> anyhow::Result<()> {
    anyhow::ensure!(
        SessionView::of(raw).supersedes(&target.session, 0)
            && matches!(raw.get("windows"), Some(Value::Array(_) | Value::Null)),
        "the server did not return a view of the destination"
    );
    Ok(())
}

enum Landing {
    Selected(Location),
    Gone,
    MovedOn,
}

fn landing(raw: &Value, target: &Location) -> anyhow::Result<Landing> {
    validate_view(raw, target)?;
    let view = SessionView::of(raw);
    let Some(tab) = view.window_of(&target.pane) else { return Ok(Landing::Gone) };
    let tab_id = tab.id().ok_or_else(|| anyhow::anyhow!("the destination has no tab ID"))?;
    if view.active_window_id() != Some(tab_id) || tab.focused_block_id() != Some(&target.pane) {
        return Ok(Landing::MovedOn);
    }
    // A pane can have moved to another tab since it was recorded.
    Ok(Landing::Selected(Location::new(&target.session, tab_id, &target.pane)))
}

impl Workspace {
    fn supersede_navigation(&mut self) {
        self.switches.clear_startup_exact();
        self.cancel_tiled_navigation();
        self.cancel_resume_focus();
        self.onboarding_done = None;
        self.navigation += 1;
    }

    pub(super) fn reset_navigation(&mut self) {
        self.supersede_navigation();
        self.cancel_navigation_step();
        self.focus_navigation.walk = FocusWalk::default();
    }

    pub(super) fn cancel_navigation_step(&mut self) {
        if self.focus_navigation.pending.is_some() {
            self.history.note(self.location());
        }
        self.focus_navigation.cancel_pending();
        self.focus_navigation.walk.discard_unconfirmed_seed();
    }

    pub(super) fn note_recent_view(&mut self) {
        // A view event can beat its reverse reply. Only the handoff knows
        // whether this is a navigation landing or a new trip through the picker.
        if self.focus_navigation.pending.is_none() {
            self.history.note(self.location());
        }
    }

    pub(crate) fn selecting_focus(&mut self) -> u64 {
        self.choose_switch_target();
        self.expect_focus_change();
        self.navigation
    }

    pub(super) fn expect_focus_change(&mut self) {
        self.end_question_pause();
        self.end_directional_hold(self.surface.key);
        self.focus_navigation.needs_origin = true;
    }

    pub(crate) fn current_navigation(&self, ticket: u64, connection: u64) -> bool {
        self.navigation == ticket && self.current_control(connection)
    }

    pub(crate) fn navigation_after_focus(&mut self) -> oneshot::Sender<bool> {
        let (done, receipt) = oneshot::channel();
        self.focus_navigation.direct_focus = Some(receipt);
        done
    }

    fn navigation_origin(&self) -> Option<Location> {
        if !self.main_stage_requires_address() {
            return self.navigation_origin_ordinary();
        }
        if self.post_restore.is_some() {
            return None;
        }
        self.navigation_origin_ordinary()
    }

    fn navigation_origin_ordinary(&self) -> Option<Location> {
        let here = self.location()?;
        (!self.was_destroyed()
            && self.last_direct_epoch() == self.accepted_epoch()
            && self.current_control(self.accepted_epoch())
            && !self.terminals.is_suppressed(&here.pane)
            && self.snapshot().block(&here.pane).is_some())
        .then_some(here)
    }

    pub fn can_navigate(&self, forward: bool) -> bool {
        if !self.main_stage_requires_address() {
            return self.can_navigate_ordinary(forward);
        }
        self.presenter_history_target(if forward { Direction::Forward } else { Direction::Back }).is_some()
    }

    fn can_navigate_ordinary(&self, forward: bool) -> bool {
        self.navigation_origin().is_some()
            && !self.has_chosen_host_switch()
            && !self.is_switching()
            && (!forward || self.focus_navigation.walk.can_forward())
    }

    pub(super) fn navigate(&mut self, direction: Direction) {
        if self.is_switching() || self.has_chosen_host_switch() || self.navigation_origin().is_none() {
            return;
        }
        let queue = &mut self.focus_navigation.directions;
        if queue.len() < MAX_QUEUED_STEPS {
            queue.push_back(Intent { direction, skips: 0 });
        }
        self.advance_navigation();
    }

    fn advance_navigation(&mut self) {
        if !self.main_stage_requires_address() {
            return self.advance_navigation_ordinary();
        }
        self.advance_presenter_navigation();
    }

    fn presenter_history_target(&self, direction: Direction) -> Option<&Location> {
        if self.main_window_input_pending() || self.navigation_origin().is_none() {
            return None;
        }
        self.history.adjacent(direction, |place| {
            place.session == self.shown_id() && self.surface_presents(super::presenters::Presenter::Main, &place.pane)
        })
    }

    fn advance_presenter_navigation(&mut self) {
        if self.focus_navigation.pending.is_some() {
            return;
        }
        while let Some(intent) = self.focus_navigation.directions.pop_front() {
            let Some(target) = self.presenter_history_target(intent.direction).cloned() else { continue };
            let (Some(here), Some(tx)) = (self.navigation_origin(), self.ordered_tx.clone()) else { return };
            self.supersede_navigation();
            self.focus_navigation.sequence += 1;
            let stamp = Stamp {
                ticket: self.navigation,
                sequence: self.focus_navigation.sequence,
                incarnation: self.incarnation(),
                connection: self.accepted_epoch(),
            };
            let (_live, live) = oneshot::channel();
            let _sent = self.presenter_focus_order.track(stamp.connection);
            if tx
                .send(Ordered::Navigate(Navigate {
                    stamp,
                    here,
                    step: Step::Replay(target),
                    pick_origin: false,
                    hover_return: None,
                    direct_focus: None,
                    live,
                    _sent,
                }))
                .is_ok()
            {
                self.focus_navigation.pending =
                    Some(Pending { stamp, intent, returning_from_hover: false, addressed: true, _live });
            } else {
                self.reset_navigation();
            }
            return;
        }
    }

    fn advance_navigation_ordinary(&mut self) {
        if self.focus_navigation.pending.is_some() {
            return;
        }
        let (Some(here), Some(tx)) = (self.navigation_origin(), self.ordered_tx.clone()) else {
            self.focus_navigation.directions.clear();
            return;
        };
        while let Some(intent) = self.focus_navigation.directions.pop_front() {
            let direction = intent.direction;
            let mut hover_return = None;
            if intent.skips == 0 {
                if direction == Direction::Back {
                    hover_return = self.tiled_hover_return();
                }
                // A queued direction becomes a place choice when its turn starts.
                self.supersede_navigation();
            }
            let step = if hover_return.is_some() {
                Some(Step::Reverse(None))
            } else {
                self.focus_navigation.walk.plan(direction, &here)
            };
            let Some(step) = step else {
                self.toast(
                    match direction {
                        Direction::Back => "Nowhere to go back to",
                        Direction::Forward => "Nowhere to go forward to",
                    },
                    false,
                );
                continue;
            };
            if matches!(&step, Step::Replay(target) if target.session == here.session && target.pane == here.pane) {
                self.focus_navigation.walk.replayed(direction, false);
                self.continue_skipping(intent);
                continue;
            }
            self.focus_navigation.sequence += 1;
            let stamp = Stamp {
                ticket: self.navigation,
                sequence: self.focus_navigation.sequence,
                incarnation: self.incarnation(),
                connection: self.accepted_epoch(),
            };
            // If the user chose a place just before Back, let that ordered
            // selection settle before deciding which pane the walk is leaving.
            let pick_origin = matches!(step, Step::Reverse(None))
                && (std::mem::take(&mut self.focus_navigation.needs_origin)
                    || self.focus_order.pending(stamp.connection));
            let direct_focus = self.focus_navigation.direct_focus.take().filter(|_| pick_origin);
            let (_live, live) = oneshot::channel();
            let _sent = self.focus_order.track(stamp.connection);
            let returning_from_hover = hover_return.is_some();
            if tx
                .send(Ordered::Navigate(Navigate {
                    stamp,
                    here,
                    step,
                    pick_origin,
                    hover_return,
                    direct_focus,
                    live,
                    _sent,
                }))
                .is_ok()
            {
                self.focus_navigation.pending =
                    Some(Pending { stamp, intent, returning_from_hover, addressed: false, _live });
            } else {
                self.reset_navigation();
            }
            return;
        }
    }

    pub(super) fn navigation_finished(&mut self, stamp: Stamp, update: Update, cx: &mut Context<Self>) {
        let Some(pending) = self.focus_navigation.pending.as_ref().filter(|p| p.stamp == stamp && stamp.current(self))
        else {
            return;
        };
        let intent = pending.intent;
        let returning_from_hover = pending.returning_from_hover;
        let addressed = pending.addressed;
        let direction = intent.direction;
        let result = match update {
            Update::HoverNotShown(view) => {
                self.on_view(view);
                self.continue_skipping(intent);
                Ok(())
            }
            Update::Origin { view, ready } => {
                self.on_view(view);
                if let Some(here) = self.navigation_origin() {
                    self.history.note(Some(here.clone()));
                    self.focus_navigation.walk = FocusWalk::default();
                    self.focus_navigation.walk.plan(direction, &here);
                    let _ = ready.send(here);
                } else {
                    self.reset_navigation();
                }
                return;
            }
            Update::View { target, cursor, view, shown } => {
                let rev = SessionView::of(&view).revision();
                let here = target.session == self.shown_id();
                let landed = if (here && self.was_destroyed()) || self.sessions.lost(&target.session, false) {
                    Ok(Landing::Gone)
                } else if self.announced_after(&target.session, rev) || (here && rev < self.view_floor()) {
                    let _ = shown.send(SwitchHandoff::ReadAgain);
                    return;
                } else {
                    landing(&view, &target)
                };
                match landed {
                    Ok(Landing::Selected(place)) => {
                        if returning_from_hover {
                            if let Some(cursor) = cursor {
                                self.focus_navigation.walk.returned_from_hover(cursor, place.clone());
                            }
                        } else if !addressed
                            && let Err(error) = self.confirm_navigation(direction, cursor, Some(place.clone()))
                        {
                            return self.navigation_failed(direction, None, error);
                        }
                        self.history.arrived(place, direction);
                        let done = if here {
                            self.on_view(view);
                            if self.presenters.keeps_main_tab() && !returning_from_hover {
                                self.choose_main_tab(&target.tab);
                                self.sync_main_tab_shelf();
                            }
                            None
                        } else {
                            self.install_switched_view(target.session, view, cx)
                                .expect("cross-session navigation can land")
                                .0
                        };
                        let _ = shown.send(SwitchHandoff::Shown(done));
                        self.check_shown();
                        self.badge_front_changed(cx);
                        Ok(())
                    }
                    Ok(Landing::Gone) if !returning_from_hover && !addressed => self.skip_navigation(intent, cursor),
                    Ok(Landing::Gone | Landing::MovedOn) => {
                        self.navigation_stopped(cursor.filter(|_| !returning_from_hover))
                    }
                    Err(error) => Err(error),
                }
            }
            Update::Skipped(_) if returning_from_hover || addressed => self.navigation_stopped(None),
            Update::Skipped(cursor) => self.skip_navigation(intent, cursor),
            Update::Empty => {
                self.focus_navigation.walk.discard_unconfirmed_seed();
                self.toast("Nowhere to go back to", false);
                Ok(())
            }
            Update::Stopped(cursor) => self.navigation_stopped(cursor.filter(|_| !returning_from_hover)),
            Update::Failed { cursor, error } => return self.navigation_failed(direction, cursor, error),
        };
        self.focus_navigation.pending = None;
        self.note_recent_view();
        match result {
            Ok(()) => self.advance_navigation(),
            Err(error) => self.navigation_failed(direction, None, error),
        }
    }

    fn confirm_navigation(
        &mut self,
        direction: Direction,
        cursor: Option<u64>,
        place: Option<Location>,
    ) -> anyhow::Result<()> {
        if let Some(cursor) = cursor {
            self.focus_navigation.walk.reversed(cursor, place)?;
        } else {
            self.focus_navigation.walk.replayed(direction, place.is_none());
        }
        Ok(())
    }

    fn skip_navigation(&mut self, intent: Intent, cursor: Option<u64>) -> anyhow::Result<()> {
        self.confirm_navigation(intent.direction, cursor, None)?;
        self.continue_skipping(intent);
        Ok(())
    }

    fn continue_skipping(&mut self, mut intent: Intent) {
        intent.skips += 1;
        if intent.skips < MAX_SKIPS {
            self.focus_navigation.directions.push_front(intent);
        } else {
            // Bound one gesture's work without discarding the frontier cursor.
            self.toast("Some places are no longer available. Navigate again to continue.", false);
        }
    }

    fn navigation_stopped(&mut self, cursor: Option<u64>) -> anyhow::Result<()> {
        // Another client can move focus between the mutation and the read. Keep
        // Forward, but don't show a different destination or retry the mutation.
        self.focus_navigation.directions.clear();
        if let Some(cursor) = cursor {
            self.focus_navigation.walk.reversed(cursor, None)?;
        }
        self.toast("Navigation stopped: the destination changed", false);
        Ok(())
    }

    fn navigation_failed(&mut self, direction: Direction, cursor: Option<u64>, error: anyhow::Error) {
        if control::rpc_error_code(&error).is_some()
            && cursor.is_none_or(|cursor| self.focus_navigation.walk.reversed(cursor, None).is_ok())
        {
            self.focus_navigation.pending = None;
            self.focus_navigation.directions.clear();
        } else {
            self.reset_navigation();
        }
        self.note_recent_view();
        self.refresh_view();
        if control::is_outcome_unknown(&error) {
            if let Some(focus) = self.expect_compound_focus() {
                focus.finish_revision(Err(&error));
            }
            self.refresh_sessions();
        }
        let name = match direction {
            Direction::Back => "Navigate Back",
            Direction::Forward => "Navigate Forward",
        };
        self.toast(format!("{name}: {error:#}"), true);
    }
}

#[cfg(test)]
mod tests;
