use std::sync::{
    Arc, Mutex, OnceLock, Weak,
    atomic::{AtomicBool, Ordering::Relaxed},
};

use serde_json::Value;

use super::{UndoOutcome, Workspace, ordered_queue::FocusRoute};
use crate::history::Location;

/// The input route captured when the user chose Undo Close, apart from return-focus policy.
pub(super) struct UndoInput {
    pub(super) connection: u64,
    pub(super) session: String,
    pub(super) origin: Option<Location>,
    navigation: u64,
    route: FocusRoute,
    invalid: AtomicBool,
    moved: AtomicBool,
    delivery: OnceLock<Delivery>,
    return_floor: OnceLock<Option<u64>>,
}

enum Delivery {
    Returned,
    Unchanged,
}

impl UndoInput {
    pub(super) fn capture(ws: &Workspace, connection: u64, route: FocusRoute, origin: Option<Location>) -> Self {
        let origin = origin.filter(|origin| {
            ws.last_direct_epoch() == connection
                && !ws.displayed.awaiting_view_paint()
                && !ws.session_input_paused()
                && !ws.is_switching()
                && !ws.has_chosen_host_switch()
                && ws.pending_pane_focus().is_none()
                && origin_exists(ws, origin)
        });
        Self {
            connection,
            session: ws.shown_id().to_owned(),
            origin,
            navigation: ws.navigation,
            route,
            invalid: AtomicBool::new(false),
            moved: AtomicBool::new(false),
            delivery: OnceLock::new(),
            return_floor: OnceLock::new(),
        }
    }

    fn same_attachment(&self, ws: &Workspace) -> bool {
        self.route.is_live()
            && !ws.was_destroyed()
            && ws.shown_id() == self.session
            && ws.accepted_epoch() == self.connection
            && ws.last_direct_epoch() == self.connection
            && ws.current_control(self.connection)
    }

    pub(super) fn owns_input(&self, ws: &Workspace) -> bool {
        self.navigation == ws.navigation && self.same_attachment(ws)
    }

    pub(super) fn guards_input(&self, ws: &Workspace) -> bool {
        self.same_attachment(ws)
            && match self.return_floor.get() {
                Some(Some(revision)) => !ws.displayed.painted_at(*revision),
                Some(None) => !self.origin.as_ref().is_some_and(|origin| ws.displayed.focus_painted(&origin.pane)),
                None => true,
            }
    }

    pub(super) fn valid_origin(&self, ws: &Workspace) -> Option<&Location> {
        self.origin.as_ref().filter(|origin| !self.invalid.load(Relaxed) && origin_exists(ws, origin))
    }

    fn observe(&self, ws: &Workspace) {
        if !self.same_attachment(ws) || self.valid_origin(ws).is_none() {
            self.invalid.store(true, Relaxed);
        } else if ws.location().as_ref() != self.origin.as_ref() {
            self.moved.store(true, Relaxed);
        }
    }

    pub(super) fn can_deliver(&self) -> bool {
        !self.invalid.load(Relaxed)
            && self.route.is_live()
            && match self.delivery.get() {
                Some(Delivery::Returned) => true,
                Some(Delivery::Unchanged) => !self.moved.load(Relaxed),
                None => false,
            }
    }

    fn confirm(&self, outcome: Option<&UndoOutcome>, returned: bool, unknown: bool) {
        let Some(origin) = self.origin.as_ref().filter(|_| !unknown) else { return };
        let delivery = match outcome {
            Some(UndoOutcome::Empty) => Delivery::Unchanged,
            Some(UndoOutcome::Group { restored, .. })
                if returned
                    && restored.iter().all(|item| match item {
                        UndoOutcome::Restored { session, tab: Some(tab) } => {
                            session == &origin.session && tab != &origin.tab
                        }
                        UndoOutcome::RestoredPane { session, block } => {
                            session == &origin.session && block != &origin.pane
                        }
                        _ => false,
                    }) =>
            {
                Delivery::Returned
            }
            _ => return,
        };
        let _ = self.delivery.set(delivery);
    }
}

fn origin_exists(ws: &Workspace, origin: &Location) -> bool {
    !ws.pane_is_closed(&origin.pane)
        && ws.pane_availability(&origin.pane).is_none()
        && ws.is_terminal_block(&origin.pane)
        && ws.snapshot().window_of(&origin.pane).and_then(|tab| tab.id()) == Some(&origin.tab)
}

/// Admission needs a separate lock so holding a key can enqueue it without re-entering the jobs mutex.
#[derive(Clone, Default)]
pub(super) struct UndoInputGate(Arc<Mutex<Gate>>);

#[derive(Default)]
struct Gate {
    running: bool,
    last: Weak<UndoInput>,
    returning: Option<Arc<UndoInput>>,
}

impl UndoInputGate {
    pub(super) fn start(&self, run: Arc<UndoInput>) -> ActiveUndoInput {
        let mut state = self.0.lock().unwrap();
        state.running = true;
        state.returning = None;
        state.last = Arc::downgrade(&run);
        ActiveUndoInput { gate: self.clone(), run }
    }

    pub(super) fn admit<T>(&self, key: impl FnOnce(Option<Arc<UndoInput>>) -> T) -> T {
        let state = self.0.lock().unwrap();
        let run = if state.running { state.last.upgrade() } else { state.returning.clone() };
        key(run)
    }

    pub(super) fn retire_returned(&self, ws: &Workspace) {
        self.0.lock().unwrap().returning.take_if(|run| !run.guards_input(ws));
    }

    pub(super) fn observe(&self, ws: &Workspace) {
        let last = {
            let mut state = self.0.lock().unwrap();
            state.returning.take_if(|run| !run.guards_input(ws));
            state.last.upgrade()
        };
        if let Some(run) = last {
            run.observe(ws);
        }
    }
}

pub(super) struct ActiveUndoInput {
    gate: UndoInputGate,
    run: Arc<UndoInput>,
}

impl ActiveUndoInput {
    pub(super) fn finish(self, outcome: Option<&UndoOutcome>, returned: Option<&Value>, unknown: bool) {
        self.run.confirm(outcome, returned.is_some(), unknown);
        if let Some(reply) = returned {
            let mut state = self.gate.0.lock().unwrap();
            let _ = self.run.return_floor.set(reply["revision"].as_u64());
            state.returning = Some(self.run.clone());
        }
    }
}

impl Drop for ActiveUndoInput {
    fn drop(&mut self) {
        self.gate.0.lock().unwrap().running = false;
    }
}
