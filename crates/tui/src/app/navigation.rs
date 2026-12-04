//! A navigation request can move server focus before its reply arrives.
//! Only the current request may choose what the TUI displays.

use rex_core::focus_history::{Direction, FocusWalk, Location, Step, reverse_payload, reverse_reply};

use super::*;

const MAX_SKIPS: u8 = 64;

#[derive(Default)]
pub(super) struct Navigation {
    walk: FocusWalk,
    active: Option<Pending>,
    awaiting_paint: bool,
    pub(super) painted_target: Option<Location>,
}

struct Pending {
    seq: u64,
    direction: Direction,
    origin: Location,
    skips: u8,
    waiting_for_detach: Option<Target>,
}

impl Navigation {
    pub(super) fn pending(&self) -> bool {
        self.active.is_some()
    }

    pub(super) fn holds_input(&self) -> bool {
        self.pending() || self.awaiting_paint
    }

    pub(super) fn painted(&mut self, view: &Value, session_id: &str) {
        if self.awaiting_paint || self.painted_target.is_some() {
            self.painted_target = location(SessionView::of(view), session_id);
        }
        self.awaiting_paint = false;
    }
}

pub(super) struct Reply {
    connection: u64,
    seq: u64,
    update: Update,
}

enum Update {
    Reversed(Result<Option<(u64, Location)>>),
    View { target: Target, phase: Phase, result: Result<Value> },
}

#[derive(Clone, Copy)]
enum Phase {
    Attached,
    BeforeReplay,
    Landing { may_refresh: bool },
}

struct Target {
    location: Location,
    cursor: Option<u64>,
}

fn location(view: SessionView<'_>, session_id: &str) -> Option<Location> {
    let window = view.active_window()?;
    let pane = window.focused_block_id()?;
    let tab = window.id()?;
    window.blocks().any(|block| block.id() == Some(pane)).then(|| Location::new(session_id, tab, pane))
}

fn same_pane(left: &Location, right: &Location) -> bool {
    left.session == right.session && left.pane == right.pane
}

fn valid_view(view: SessionView<'_>, session_id: &str) -> bool {
    view.supersedes(session_id, 0) && matches!(view.raw().get("windows"), Some(Value::Array(_) | Value::Null))
}

fn target_gone(error: &anyhow::Error) -> bool {
    matches!(control::rpc_error_code(error), Some("not_found" | "session_not_found" | "block_not_found"))
}

impl App {
    pub(super) fn reset_navigation(&mut self) {
        if let Some(pending) = self.navigation.active.take() {
            self.switches.finish(pending.seq);
            self.refresh_deferred_navigation_view(self.attachment.generation());
        }
        self.navigation.walk = FocusWalk::default();
        self.navigation.painted_target = None;
    }

    pub(super) fn navigate(&mut self, direction: Direction, context: CommandContext) {
        let Some(connection) = context.connection.filter(|&c| self.displayed_connection == Some(c) && self.accepts(c))
        else {
            self.connection_changed();
            return;
        };
        if self.switches.in_flight || self.closing.pending || self.navigation.awaiting_paint {
            return;
        }
        if self.transfer.running() {
            self.transfer_details();
            return;
        }
        let Some(origin) = location(self.attachment.view(), self.attachment.session()) else { return };
        self.advance_navigation(connection, direction, origin, 0);
    }

    fn advance_navigation(&mut self, connection: u64, direction: Direction, origin: Location, mut skips: u8) {
        loop {
            if skips >= MAX_SKIPS {
                self.status = Some("Some history panes are unavailable. Navigate again to continue.".into());
                self.refresh_deferred_navigation_view(connection);
                return;
            }
            let Some(step) = self.navigation.walk.plan(direction, &origin) else {
                self.status = Some("Nowhere to go forward to".into());
                self.refresh_deferred_navigation_view(connection);
                return;
            };
            // Another client can move the displayed pane during a walk.
            if matches!(&step, Step::Replay(target) if same_pane(target, &origin)) {
                self.navigation.walk.replayed(direction, false);
                skips += 1;
                continue;
            }
            self.supersede_pointer_focus();
            let seq = self.switches.begin(None);
            self.navigation.painted_target.get_or_insert_with(|| origin.clone());
            self.navigation.active = Some(Pending { seq, direction, origin, skips, waiting_for_detach: None });
            match step {
                Step::Reverse(older) => {
                    let response = self.attachment.control().request_on_connection(
                        connection,
                        "focus_history.reverse",
                        reverse_payload(older),
                    );
                    let tx = self.msg_tx.clone();
                    self.tasks.spawn(async move {
                        let result = response.await.and_then(|reply| reverse_reply(reply, older));
                        let _ =
                            tx.send(AppMsg::Navigation(Reply { connection, seq, update: Update::Reversed(result) }));
                    });
                }
                Step::Replay(location) => {
                    self.open_navigation_target(connection, seq, Target { location, cursor: None })
                }
            }
            return;
        }
    }

    fn open_navigation_target(&mut self, connection: u64, seq: u64, target: Target) {
        let session_id = &target.location.session;
        if *session_id == self.attachment.session() {
            let phase =
                if target.cursor.is_some() { Phase::Landing { may_refresh: true } } else { Phase::BeforeReplay };
            self.read_navigation_view(connection, seq, target, phase);
            return;
        }

        self.switches.set_target(seq, session_id);
        if self.opening_session(session_id) {
            self.stop_navigation(connection, seq, Some(target), "Still attaching to the destination. Try again.");
            return;
        }
        match self.extra_attachments.get(session_id).map(|cleanup| cleanup.detach) {
            Some(DetachState::Pending) => {
                self.navigation.active.as_mut().unwrap().waiting_for_detach = Some(target);
                return;
            }
            Some(DetachState::TimedOut) => {
                self.stop_navigation(connection, seq, Some(target), DETACH_UNRESOLVED);
                return;
            }
            _ => {}
        }
        self.extra_attachments.remove(session_id);
        self.opening.insert(seq, Opening { connection, session_id: session_id.clone(), destroyed: false });
        let response = self.attachment.control().request_on_connection(
            connection,
            "session.attach",
            json!({"session_id": session_id}),
        );
        let tx = self.msg_tx.clone();
        self.tasks.spawn(async move {
            let result = response.await.map(|value| value["view"].clone());
            let update = Update::View { target, phase: Phase::Attached, result };
            let _ = tx.send(AppMsg::Navigation(Reply { connection, seq, update }));
        });
    }

    pub(super) fn navigation_detached(&mut self, session_id: &str) {
        let Some(pending) =
            self.navigation.active.as_mut().filter(|pending| {
                pending.waiting_for_detach.as_ref().is_some_and(|t| t.location.session == session_id)
            })
        else {
            return;
        };
        let seq = pending.seq;
        let target = pending.waiting_for_detach.take().unwrap();
        if self.accepts(self.attachment.generation()) {
            self.open_navigation_target(self.attachment.generation(), seq, target);
        }
    }

    fn read_navigation_view(&mut self, connection: u64, seq: u64, target: Target, phase: Phase) {
        let (ctl, tx) = (self.attachment.control().clone(), self.msg_tx.clone());
        self.tasks.spawn(async move {
            let result = read_view(&ctl, connection, &target.location.session).await;
            let _ =
                tx.send(AppMsg::Navigation(Reply { connection, seq, update: Update::View { target, phase, result } }));
        });
    }

    pub(super) fn on_navigation(&mut self, Reply { connection, seq, update }: Reply) {
        if !self.accepts(connection) || self.navigation.active.as_ref().is_none_or(|pending| pending.seq != seq) {
            let uncertain = matches!(update, Update::View { phase: Phase::Attached, result: Err(ref e), .. }
                if control::is_outcome_unknown(e));
            // Lost can be queued behind this reply. Stop wanting the
            // destination before reconciling an attachment made for it.
            if self.navigation.active.as_ref().is_some_and(|pending| pending.seq == seq) {
                self.reset_navigation();
            }
            self.release_navigation_attachment(connection, seq, uncertain);
            return;
        }
        match update {
            Update::Reversed(Ok(Some((cursor, location)))) => {
                let origin = &self.navigation.active.as_ref().unwrap().origin;
                let target = Target { location, cursor: Some(cursor) };
                if same_pane(&target.location, origin) {
                    self.skip_navigation(connection, seq, target);
                } else {
                    self.open_navigation_target(connection, seq, target);
                }
            }
            Update::Reversed(Ok(None)) => self.history_empty(connection, seq),
            Update::Reversed(Err(error)) if target_gone(&error) => {
                self.history_empty(connection, seq);
            }
            Update::Reversed(Err(error)) => self.navigation_failed(connection, seq, None, Phase::BeforeReplay, error),
            Update::View { target, phase, result } => self.on_navigation_view(connection, seq, target, phase, result),
        }
    }

    fn refresh_deferred_navigation_view(&mut self, connection: u64) {
        if self.accepts(connection) && self.attachment.shown_has_newer_announcement() {
            self.refresh_view(connection);
        }
    }

    fn history_empty(&mut self, connection: u64, seq: u64) {
        self.navigation.walk.discard_unconfirmed_seed();
        self.finish_navigation(seq);
        self.status = Some("Nowhere to go back to".into());
        self.refresh_deferred_navigation_view(connection);
    }

    fn on_navigation_view(&mut self, connection: u64, seq: u64, target: Target, phase: Phase, result: Result<Value>) {
        if self.opening.get(&seq).is_some_and(|open| open.destroyed) {
            self.skip_navigation(connection, seq, target);
            return;
        }
        if matches!(phase, Phase::Attached) && result.as_ref().is_err_and(|error| !control::is_outcome_unknown(error)) {
            self.opening.remove(&seq);
        }
        let view = match result {
            Ok(view) => session::unwrap_view(view),
            Err(error) if target_gone(&error) => {
                self.skip_navigation(connection, seq, target);
                return;
            }
            Err(error) => {
                self.navigation_failed(connection, seq, Some(target), phase, error);
                return;
            }
        };
        let session_id = &target.location.session;
        let arriving = SessionView::of(&view);
        let revision = arriving.revision();
        let switching = *session_id != self.attachment.session();
        let stale = self.attachment.newer_announced(session_id, revision)
            || (!switching && revision < self.attachment.revision());
        match phase {
            Phase::Attached if target.cursor.is_some() => {
                // Reverse already selected the destination. Attaching must not replay the focus.
                self.read_navigation_view(connection, seq, target, Phase::Landing { may_refresh: true });
            }
            Phase::Attached | Phase::BeforeReplay => {
                if matches!(phase, Phase::Attached) && stale {
                    self.read_navigation_view(connection, seq, target, Phase::BeforeReplay);
                } else if !valid_view(arriving, session_id) {
                    self.stop_navigation(connection, seq, Some(target), "Could not read the history destination.");
                } else if arriving.block(&target.location.pane).is_none() && !stale {
                    self.skip_navigation(connection, seq, target);
                } else {
                    self.replay_navigation_target(connection, seq, target);
                }
            }
            Phase::Landing { may_refresh } => {
                if stale && may_refresh {
                    self.read_navigation_view(connection, seq, target, Phase::Landing { may_refresh: false });
                } else if stale || !valid_view(arriving, session_id) {
                    self.stop_navigation(connection, seq, Some(target), "Focus history destination changed.");
                } else if arriving.block(&target.location.pane).is_none() {
                    self.skip_navigation(connection, seq, target);
                } else if let Some(place) =
                    location(arriving, session_id).filter(|place| place.pane == target.location.pane)
                {
                    if switching && self.transfer.running() {
                        self.stop_navigation(
                            connection,
                            seq,
                            Some(target),
                            "Finish the transfer before switching sessions.",
                        );
                        return;
                    }
                    self.land_navigation(connection, seq, target, place, view);
                } else {
                    self.stop_navigation(connection, seq, Some(target), "Focus history destination changed.");
                }
            }
        }
    }

    fn replay_navigation_target(&mut self, connection: u64, seq: u64, target: Target) {
        let response = self.attachment.control().request_on_connection(
            connection,
            "session.focus_block",
            json!({"session_id": target.location.session, "block_id": target.location.pane}),
        );
        let (ctl, tx) = (self.attachment.control().clone(), self.msg_tx.clone());
        self.tasks.spawn(async move {
            let result = match response.await {
                Ok(_) => read_view(&ctl, connection, &target.location.session).await,
                Err(error) => Err(error),
            };
            let phase = Phase::Landing { may_refresh: true };
            let _ =
                tx.send(AppMsg::Navigation(Reply { connection, seq, update: Update::View { target, phase, result } }));
        });
    }

    fn land_navigation(&mut self, connection: u64, seq: u64, target: Target, place: Location, view: Value) {
        let pending = self.finish_navigation(seq);
        if let Some(cursor) = target.cursor {
            // The response was checked against this walk's cursor when received.
            self.navigation.walk.reversed(cursor, Some(place)).expect("advanced history cursor");
        } else {
            self.navigation.walk.replayed(pending.direction, false);
        }
        self.navigation.awaiting_paint = true;
        if target.location.session == self.attachment.session() {
            self.on_view(connection, view);
        } else {
            self.opening.remove(&seq);
            let session_id = target.location.session;
            let ownership = self.attachment.control().request_on_connection(
                connection,
                "session.own_block",
                json!({"session_id": session_id, "mode": "take"}),
            );
            self.tasks.spawn(async move {
                let _ = ownership.await;
            });
            self.show_session(connection, seq, session_id, view);
        }
    }

    fn skip_navigation(&mut self, connection: u64, seq: u64, target: Target) {
        let pending = self.finish_navigation(seq);
        if let Some(cursor) = target.cursor {
            self.navigation.walk.reversed(cursor, None).expect("advanced history cursor");
        } else {
            self.navigation.walk.replayed(pending.direction, true);
        }
        self.release_navigation_attachment(connection, seq, false);
        self.advance_navigation(connection, pending.direction, pending.origin, pending.skips + 1);
    }

    fn stop_navigation(&mut self, connection: u64, seq: u64, target: Option<Target>, status: &str) {
        self.finish_navigation(seq);
        if let Some(cursor) = target.and_then(|target| target.cursor) {
            self.navigation.walk.reversed(cursor, None).expect("advanced history cursor");
        }
        self.release_navigation_attachment(connection, seq, false);
        self.status = Some(status.into());
        self.refresh_view(connection);
    }

    fn navigation_failed(
        &mut self,
        connection: u64,
        seq: u64,
        target: Option<Target>,
        phase: Phase,
        error: anyhow::Error,
    ) {
        let unanswered = control::is_outcome_unknown(&error);
        if unanswered || (target.is_none() && control::rpc_error_code(&error).is_none()) {
            self.finish_navigation(seq);
            self.navigation.walk = FocusWalk::default();
            self.release_navigation_attachment(connection, seq, matches!(phase, Phase::Attached));
            self.status = Some("Focus history change was not confirmed.".into());
            self.refresh_view(connection);
        } else {
            self.stop_navigation(connection, seq, target, "Could not navigate focus history.");
        }
    }

    fn finish_navigation(&mut self, seq: u64) -> Pending {
        self.switches.finish(seq);
        self.navigation.active.take().unwrap()
    }

    fn release_navigation_attachment(&mut self, connection: u64, seq: u64, uncertain: bool) {
        if let Some(open) = self.opening.remove(&seq).filter(|open| !open.destroyed) {
            self.track_unopened_session(connection, seq, open.session_id, uncertain);
        }
    }
}

#[cfg(test)]
mod tests;
