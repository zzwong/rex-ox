//! A Float Tab job authorizes each request on the UI thread and holds its
//! place in the ordered queue until it has stopped or shown Rex's final view.

use std::{future::Future, pin::Pin, sync::Arc};

use rex_core::{
    control, session,
    view::{SessionView, Window},
};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};

use super::{Msg, Ordered, Workspace};
use crate::history::Location;
use gpui_kit::Context;

pub(super) const FLOAT_BOUNDS: [f64; 4] = [0.15, 0.12, 0.7, 0.72];

const VIEW: &str = "session.view";
const SELECT: &str = "session.focus_window";
const MOVE: &str = "session.move_block";
const FLOAT: &str = "session.float_block";

fn destination<'v>(view: SessionView<'v>, source: &str, recent: impl Iterator<Item = &'v Location>) -> Option<&'v str> {
    let active = view.active_window()?.id()?;
    view.window(source)?;
    if source != active {
        return Some(active);
    }
    if let Some(tab) = recent
        .filter(|visit| Some(visit.session.as_str()) == view.session_id() && visit.tab != source)
        .find_map(|visit| view.window(&visit.tab).and_then(Window::id))
    {
        return Some(tab);
    }
    let mut tabs = view.windows().filter_map(Window::id);
    let mut previous = None;
    while let Some(tab) = tabs.next() {
        if tab == source {
            return previous.or_else(|| tabs.next());
        }
        previous = Some(tab);
    }
    None
}

#[derive(Debug)]
struct Targets {
    source: String,
    pane: String,
    destination: String,
    anchor: String,
}

impl Targets {
    fn eligible(view: SessionView<'_>, source: &str, destination: &str) -> Result<Self, &'static str> {
        let origin = view.window(source).ok_or("The source tab is no longer available.")?;
        let target = view.window(destination).ok_or("The destination tab is no longer available.")?;
        if zoomed(origin) || zoomed(target) {
            return Err("Unzoom both tabs before floating a tab.");
        }
        let mut blocks = origin.blocks();
        let pane = blocks.next();
        if blocks.next().is_some() {
            return Err("Only single-pane tabs can be floated. The tab hasn't moved.");
        }
        let pane = pane
            .filter(|pane| session::is_terminal(pane.raw()))
            .and_then(|pane| pane.id())
            .filter(|id| {
                origin.raw()["layers"].as_array().is_some_and(|layers| {
                    layers.len() == 1 && layers[0]["kind"] == "tiled" && layers[0]["layout"]["block_id"] == *id
                })
            })
            .ok_or("Float a tab with one tiled terminal and no other panes.")?;
        let anchor = session::tab_anchor(target.raw()).ok_or("The destination tab has no tiled pane.")?;
        Ok(Self { source: source.to_owned(), pane: pane.to_owned(), destination: destination.to_owned(), anchor })
    }

    fn has_tab(&self, tab: &str) -> bool {
        self.source == tab || self.destination == tab
    }

    fn pane_closed(&self, ws: &Workspace) -> bool {
        ws.pane_is_closed(&self.pane) || ws.pane_is_closed(&self.anchor)
    }
}

fn zoomed(tab: Window<'_>) -> bool {
    tab.tiled_zoomed_block_id().is_some() || tab.fullscreen_zoomed_block_id().is_some()
}

// Keep only layout and focus, not terminal metadata or split IDs. The
// expected layouts are preconditions, never views to display.
#[derive(Clone, Debug, PartialEq)]
enum Tree {
    Pane(String),
    Split { direction: String, ratio: f64, before: Box<Tree>, after: Box<Tree> },
}

impl Tree {
    fn read(node: &Value, blocks: &mut Vec<String>) -> Option<Self> {
        if let Some(id) = node["block_id"].as_str() {
            blocks.push(id.to_owned());
            return Some(Self::Pane(id.to_owned()));
        }
        let split = &node["split"];
        let direction = split["direction"].as_str()?;
        if !matches!(direction, "horizontal" | "vertical") {
            return None;
        }
        Some(Self::Split {
            direction: direction.to_owned(),
            ratio: split["ratio"].as_f64()?,
            before: Box::new(Self::read(&split["before"], blocks)?),
            after: Box::new(Self::read(&split["after"], blocks)?),
        })
    }

    fn insert_after(&mut self, anchor: &str, pane: &str) -> bool {
        match self {
            Self::Pane(id) if id == anchor => {
                *self = Self::Split {
                    direction: "horizontal".into(),
                    ratio: 0.5,
                    before: Box::new(Self::Pane(anchor.to_owned())),
                    after: Box::new(Self::Pane(pane.to_owned())),
                };
                true
            }
            Self::Split { before, after, .. } => before.insert_after(anchor, pane) || after.insert_after(anchor, pane),
            Self::Pane(_) => false,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
struct Layer {
    kind: String,
    state: String,
    bounds: Option<[i64; 4]>,
    tree: Option<Tree>,
}

// Rex can serialize bounds from single-precision coordinates.
fn bounds_key(value: f64) -> i64 {
    (value * 1_000_000.0).round() as i64
}

impl Layer {
    fn read(layer: &Value) -> Option<Self> {
        let kind = layer["kind"].as_str()?;
        let mut ids = Vec::new();
        let tree = if layer["layout"].is_null() { None } else { Some(Tree::read(&layer["layout"], &mut ids)?) };
        let mut listed =
            layer["blocks"].as_array()?.iter().map(|block| block["block_id"].as_str()).collect::<Option<Vec<_>>>()?;
        ids.sort_unstable();
        listed.sort_unstable();
        if !ids.iter().map(String::as_str).eq(listed) || ids.windows(2).any(|pair| pair[0] == pair[1]) {
            return None;
        }
        let bounds = if kind == "floating" {
            let coords = layer["bounds"].as_array()?;
            let [x, y, w, h] = coords.as_slice() else { return None };
            Some([x.as_f64()?, y.as_f64()?, w.as_f64()?, h.as_f64()?].map(bounds_key))
        } else {
            None
        };
        let state = if layer["state"].is_null() { "normal" } else { layer["state"].as_str()? };
        Some(Self { kind: kind.to_owned(), state: state.to_owned(), bounds, tree })
    }
}

#[derive(Clone, Debug, PartialEq)]
struct Tab {
    focus: Option<String>,
    zoomed: bool,
    layers: Vec<Layer>,
}

impl Tab {
    fn read(tab: Window<'_>) -> Option<Self> {
        let layers = tab.raw()["layers"].as_array()?.iter().map(Layer::read).collect::<Option<Vec<_>>>()?;
        if layers.iter().filter(|layer| layer.kind == "tiled").count() > 1 {
            return None;
        }
        Some(Self { focus: tab.focused_block_id().map(str::to_owned), zoomed: zoomed(tab), layers })
    }

    fn tiled(&self) -> Option<&Tree> {
        self.layers.iter().find(|layer| layer.kind == "tiled")?.tree.as_ref()
    }
}

#[derive(Clone, Debug, PartialEq)]
struct Layout {
    active: Option<String>,
    source: Option<Tab>,
    destination: Option<Tab>,
}

impl Layout {
    fn read(view: SessionView<'_>, targets: &Targets) -> Option<Self> {
        let source = view.window(&targets.source);
        let destination = view.window(&targets.destination);
        Some(Self {
            active: view.active_window_id().map(str::to_owned),
            source: if let Some(tab) = source { Some(Tab::read(tab)?) } else { None },
            destination: if let Some(tab) = destination { Some(Tab::read(tab)?) } else { None },
        })
    }

    fn same_tiles(&self, other: &Self) -> bool {
        self.source.as_ref().and_then(Tab::tiled) == other.source.as_ref().and_then(Tab::tiled)
            && self.destination.as_ref().and_then(Tab::tiled) == other.destination.as_ref().and_then(Tab::tiled)
    }
}

struct Ticket {
    endpoint: String,
    incarnation: u64,
    accepted: u64,
    direct: u64,
    session: String,
    navigation: u64,
    floor: u64,
    targets: Targets,
}

impl Ticket {
    fn same_root_and_session(&self, ws: &Workspace) -> bool {
        self.endpoint == ws.endpoint() && self.incarnation == ws.incarnation() && self.session == ws.shown_id()
    }

    fn same_attachment(&self, ws: &Workspace) -> bool {
        self.same_root_and_session(ws)
            && self.accepted == ws.accepted_epoch()
            && self.direct == ws.last_direct_epoch()
            && !ws.was_destroyed()
            && ws.installed_control().is_some_and(|ctl| ctl.connection() == self.accepted)
    }

    fn in_scope(&self, ws: &Workspace) -> bool {
        self.same_attachment(ws) && self.navigation == ws.navigation_generation()
    }

    fn lost(&self, ws: &Workspace) -> bool {
        self.same_attachment(ws) && !ws.is_connected()
    }

    fn current(&self, ws: &Workspace) -> bool {
        self.in_scope(ws) && ws.current_control(self.accepted) && ws.view_floor() >= self.floor
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Write {
    Select,
    Move,
    Float,
}

struct Step {
    method: &'static str,
    payload: Value,
    action: Action,
}

enum Action {
    Read(Arc<Layout>),
    Write { kind: Write, before: Arc<Layout>, after: Arc<Layout> },
}

struct Plan {
    ticket: Ticket,
    selects: bool,
    initial: Arc<Layout>,
    steps: Vec<Step>,
}

impl Plan {
    fn new(ticket: Ticket, view: SessionView<'_>) -> Option<Self> {
        let targets = &ticket.targets;
        let initial = Arc::new(Layout::read(view, targets)?);
        let selects = initial.active.as_deref() == Some(targets.source.as_str());
        let selected = if selects {
            Arc::new(Layout { active: Some(targets.destination.clone()), ..(*initial).clone() })
        } else {
            initial.clone()
        };
        let mut moved = (*selected).clone();
        let focused = moved.source.take()?.focus.as_ref() == Some(&targets.pane);
        let tile = moved.destination.as_mut()?;
        let tree = tile.layers.iter_mut().find(|layer| layer.kind == "tiled")?.tree.as_mut()?;
        if !tree.insert_after(&targets.anchor, &targets.pane) {
            return None;
        }
        if focused {
            tile.focus = Some(targets.pane.clone());
        }
        let moved = Arc::new(moved);
        let mut floated = (*selected).clone();
        floated.source = None;
        let dest = floated.destination.as_mut()?;
        dest.focus = moved.destination.as_ref()?.focus.clone();
        dest.layers.push(Layer {
            kind: "floating".into(),
            state: "normal".into(),
            bounds: Some(FLOAT_BOUNDS.map(bounds_key)),
            tree: Some(Tree::Pane(targets.pane.clone())),
        });
        let floated = Arc::new(floated);
        let read =
            |layout| Step { method: VIEW, payload: json!({"session_id":ticket.session}), action: Action::Read(layout) };
        let mut steps = Vec::new();
        if selects {
            steps.push(Step {
                method: SELECT,
                payload: json!({"session_id":ticket.session,"window_id":targets.destination}),
                action: Action::Write { kind: Write::Select, before: initial.clone(), after: selected.clone() },
            });
        }
        steps.extend([
            read(selected.clone()),
            Step {
                method: MOVE,
                payload: json!({"session_id":ticket.session,"block_id":targets.pane,"anchor_block_id":targets.anchor,
                    "direction":"horizontal","side":"after","ratio":0.5}),
                action: Action::Write { kind: Write::Move, before: selected, after: moved.clone() },
            },
            read(moved.clone()),
            Step {
                method: FLOAT,
                payload: json!({"session_id":ticket.session,"block_id":targets.pane,"bounds":FLOAT_BOUNDS}),
                action: Action::Write { kind: Write::Float, before: moved, after: floated.clone() },
            },
            read(floated),
        ]);
        Some(Self { ticket, selects, initial, steps })
    }

    fn matches(&self, view: SessionView<'_>, expected: &Layout) -> bool {
        let targets = &self.ticket.targets;
        Layout::read(view, targets).as_ref() == Some(expected)
            && view.block(&targets.pane).is_some_and(|pane| session::is_terminal(pane.raw()))
            && [&targets.pane, &targets.anchor]
                .into_iter()
                .all(|id| view.blocks().filter(|block| block.id() == Some(id)).count() == 1)
    }
}

pub(super) struct Job(Arc<Plan>);

pub struct Update {
    plan: Arc<Plan>,
    phase: Phase,
}

type Answer = Pin<Box<dyn Future<Output = anyhow::Result<Value>> + Send>>;

struct Submission {
    floor: u64,
    answer: Answer,
}

enum Phase {
    Submit { step: usize, ready: oneshot::Sender<Result<Submission, Failure>> },
    Read { step: usize, minimum: u64, raw: Value, ready: oneshot::Sender<Result<(), Failure>> },
    Finished(Result<(), Stop>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Failure {
    Conflict,
    Stale,
    Unreadable,
    Refused,
    Deadline,
    Lost,
    NotSent,
}

impl Failure {
    fn rpc(error: &anyhow::Error) -> Self {
        if control::is_unanswered(error) {
            Self::Deadline
        } else if control::is_outcome_unknown(error) {
            Self::Lost
        } else if control::rpc_error_code(error).is_some() {
            Self::Refused
        } else {
            Self::NotSent
        }
    }

    fn text(self) -> &'static str {
        match self {
            Self::Conflict => "The tabs or focus changed.",
            Self::Stale => "Rex's reply was out of date.",
            Self::Unreadable => "Rex's reply could not be read.",
            Self::Refused => "Rex refused the request.",
            Self::Deadline => "Rex did not reply in time.",
            Self::Lost => "The connection to Rex was lost.",
            Self::NotSent => "The connection to Rex changed before the request was sent.",
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Stop {
    confirmed: Option<Write>,
    pending: Option<Write>,
    failure: Failure,
}

impl Stop {
    fn notice(&self) -> String {
        let text = match (self.confirmed, self.pending, self.failure) {
            (_, Some(Write::Select), Failure::Refused | Failure::NotSent) => {
                "Couldn't select the destination. The tab hasn't moved."
            }
            (_, Some(Write::Select), _) | (Some(Write::Select), None, _) => {
                "Couldn't confirm the switch to the destination tab. The tab hasn't moved."
            }
            (_, Some(Write::Move), Failure::Refused | Failure::NotSent) => "The tab hasn't moved.",
            (_, Some(Write::Move), _) => "Moving the pane wasn't confirmed. Check both tabs.",
            (Some(Write::Move), Some(Write::Float), Failure::Refused) => {
                return "Rex refused to float the pane. Check the destination tab.".into();
            }
            (Some(Write::Move), Some(Write::Float), Failure::NotSent) => {
                "The pane moved but wasn't floated. Check the destination tab."
            }
            (_, Some(Write::Float), Failure::Deadline | Failure::Lost) => {
                "The outcome is unknown. Check the destination tab."
            }
            (Some(Write::Move), _, _) | (_, Some(Write::Float), _) => {
                "Pane moved; floating it wasn't confirmed. Check the destination tab."
            }
            (Some(Write::Float), None, _) => {
                "Rex accepted the float, but the final layout wasn't confirmed. Check the destination tab."
            }
            (None, None, _) => "The tab hasn't moved.",
        };
        format!("{} {text}", self.failure.text())
    }
}

impl Job {
    pub(super) async fn run(self, replies: &mpsc::UnboundedSender<Msg>) {
        let outcome = self.execute(replies).await;
        let _ = replies.send(Msg::FloatTab(Update { plan: self.0, phase: Phase::Finished(outcome) }));
    }

    async fn ui<T>(
        &self,
        replies: &mpsc::UnboundedSender<Msg>,
        phase: impl FnOnce(oneshot::Sender<Result<T, Failure>>) -> Phase,
    ) -> Result<T, Failure> {
        let (ready, answer) = oneshot::channel();
        replies
            .send(Msg::FloatTab(Update { plan: self.0.clone(), phase: phase(ready) }))
            .map_err(|_| Failure::Conflict)?;
        answer.await.map_err(|_| Failure::Conflict)?
    }

    async fn execute(&self, replies: &mpsc::UnboundedSender<Msg>) -> Result<(), Stop> {
        let mut confirmed = None;
        let mut minimum = self.0.ticket.floor;
        for (step, request) in self.0.steps.iter().enumerate() {
            let stop = |failure| Stop { confirmed, pending: None, failure };
            let submission = self.ui(replies, |ready| Phase::Submit { step, ready }).await.map_err(stop)?;
            let pending = match request.action {
                Action::Read(_) => None,
                Action::Write { kind, .. } => Some(kind),
            };
            let stop_request = |failure| Stop { confirmed, pending, failure };
            let raw = submission.answer.await.map_err(|error| stop_request(Failure::rpc(&error)))?;
            if let Some(kind) = pending {
                let revision = raw["revision"].as_u64().ok_or_else(|| stop_request(Failure::Unreadable))?;
                if revision <= submission.floor {
                    return Err(stop_request(Failure::Stale));
                }
                minimum = revision;
                confirmed = Some(kind);
            } else {
                let minimum = minimum.max(submission.floor);
                let raw = session::unwrap_view(raw);
                self.ui(replies, |ready| Phase::Read { step, minimum, raw, ready }).await.map_err(stop)?;
                // Once the view confirms selection, only the pane's progress matters.
                if confirmed == Some(Write::Select) {
                    confirmed = None;
                }
            }
        }
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct State {
    running: Option<Running>,
    late_balance: Option<(Arc<Plan>, Arc<Layout>)>,
}

struct Running {
    plan: Arc<Plan>,
    expected: Arc<Layout>,
    before_write: Option<Arc<Layout>>,
    conflict: bool,
}

impl Workspace {
    fn float_tab_blocked(&self) -> bool {
        self.was_destroyed()
            || self.is_switching()
            || self.switches.host.is_some()
            || self.tab_pick_blocked()
            || self.tab_move_pending()
            || self.shown_pane_drop_pending()
            || self.ordered_tx.as_ref().is_some_and(|tx| tx.pane_drop_pending())
            || self.pending_pane_focus().is_some()
            || self.local_pane_focus.as_ref().is_some_and(|focus| focus.unanswered())
            || self.focus_order.pending(self.accepted_epoch())
    }

    fn plan_float_tab(&self, source: Option<&str>) -> Result<Plan, &'static str> {
        let connection = self.accepted_epoch();
        if self.float_tab.running.is_some() {
            return Err("Another tab is already being floated.");
        }
        if self.shown_id().is_empty()
            || !self.current_control(connection)
            || self.last_direct_epoch() != connection
            || self.ordered_tx.is_none()
        {
            return Err("The shown session isn't connected.");
        }
        if self.float_tab_blocked() || self.announced_after(self.shown_id(), self.view_floor()) {
            return Err("Wait for the current tab or pane change to finish.");
        }
        let view = self.snapshot();
        if view.session_id() != Some(self.shown_id()) || view.raw()["revision"].as_u64() != Some(self.view_floor()) {
            return Err("The shown tabs aren't up to date.");
        }
        let source = source.or_else(|| view.active_window_id()).ok_or("There is no tab to float.")?;
        if view.window(source).is_none() {
            return Err("This tab is no longer available.");
        }
        let destination = destination(view, source, self.history.recent()).ok_or("This is the session's only tab.")?;
        let targets = Targets::eligible(view, source, destination)?;
        if targets.pane_closed(self) {
            return Err("One of the panes is closing.");
        }
        if !self.float_tab_supported(view.active_window_id() == Some(source)) {
            return Err("This Rex server doesn't support floating this tab.");
        }
        let ticket = Ticket {
            endpoint: self.endpoint().to_owned(),
            incarnation: self.incarnation(),
            accepted: connection,
            direct: self.last_direct_epoch(),
            session: self.shown_id().to_owned(),
            navigation: self.navigation_generation(),
            floor: self.view_floor(),
            targets,
        };
        Plan::new(ticket, view)
            .filter(|plan| plan.matches(view, &plan.initial))
            .ok_or("The tab layout couldn't be read.")
    }

    pub(crate) fn can_float_tab(&self, source: Option<&str>) -> Result<(), &'static str> {
        self.plan_float_tab(source).map(|_| ())
    }

    pub(super) fn float_tab(&mut self, source: Option<&str>, cx: &mut Context<Self>) {
        let plan = match self.plan_float_tab(source) {
            Ok(plan) => Arc::new(plan),
            Err(reason) => {
                self.toast(reason, true);
                cx.notify();
                return;
            }
        };
        let expected = plan.initial.clone();
        if self.ordered_tx.as_ref().is_some_and(|tx| tx.send(Ordered::FloatTab(Job(plan.clone()))).is_ok()) {
            self.float_tab.running = Some(Running { plan, expected, before_write: None, conflict: false });
        } else {
            self.toast("The connection to Rex changed. The tab hasn't moved.", true);
        }
        cx.notify();
    }

    fn float_tab_current(&self, plan: &Plan) -> bool {
        plan.ticket.current(self)
            && !self.float_tab_blocked()
            && !plan.ticket.targets.pane_closed(self)
            && self.float_tab_supported(plan.selects)
    }

    pub(super) fn on_float_tab_update(&mut self, update: Update, cx: &mut Context<Self>) {
        let Update { plan, phase } = update;
        let Some(running) = self.float_tab.running.as_ref().filter(|running| Arc::ptr_eq(&running.plan, &plan)) else {
            return;
        };
        match phase {
            Phase::Submit { step, ready } => {
                if !ready.is_closed() {
                    let _ = ready.send(self.submit_float_tab_step(&plan, &plan.steps[step]));
                }
            }
            Phase::Read { step, minimum, raw, ready } => {
                if !ready.is_closed() {
                    let conflicted = running.conflict;
                    let Action::Read(expected) = &plan.steps[step].action else { unreachable!() };
                    let result = self.admit_float_tab_view(&plan, expected, conflicted, minimum, raw, cx);
                    let _ = ready.send(result);
                }
            }
            Phase::Finished(outcome) => {
                let running = self.float_tab.running.take().unwrap();
                if let Err(stop) = outcome {
                    // A late mutation can still change the tiled tree. Do not
                    // auto-resize that change, even when the job can't read it.
                    if stop.pending.is_none() || !matches!(stop.failure, Failure::Refused | Failure::NotSent) {
                        self.keep_float_balance_hold(running);
                    }
                    // A tab click or Link::Lost can invalidate writes without replacing the attachment.
                    if plan.ticket.same_attachment(self) {
                        self.toast(stop.notice(), true);
                    }
                }
                cx.notify();
            }
        }
    }

    fn submit_float_tab_step(&mut self, plan: &Plan, step: &Step) -> Result<Submission, Failure> {
        if !self.float_tab_current(plan) {
            return Err(if plan.ticket.lost(self) { Failure::Lost } else { Failure::Conflict });
        }
        if self.float_tab.running.as_ref().unwrap().conflict {
            return Err(Failure::Conflict);
        }
        let floor = self.view_floor();
        if let Action::Write { before, after, .. } = &step.action {
            if self.announced_after(&plan.ticket.session, floor) || !plan.matches(self.snapshot(), before) {
                return Err(Failure::Conflict);
            }
            self.expect_focus_change();
            let running = self.float_tab.running.as_mut().unwrap();
            running.before_write = Some(before.clone());
            running.expected = after.clone();
        }
        // request_on_connection submits synchronously, on the turn that
        // checked the scope and layout, not when the ordered worker wakes up.
        let ctl = self.installed_control().ok_or(Failure::Lost)?;
        let answer = ctl.request_on_connection(plan.ticket.accepted, step.method, step.payload.clone());
        Ok(Submission { floor, answer: Box::pin(answer) })
    }

    fn admit_float_tab_view(
        &mut self,
        plan: &Plan,
        expected: &Arc<Layout>,
        conflicted: bool,
        minimum: u64,
        raw: Value,
        cx: &mut Context<Self>,
    ) -> Result<(), Failure> {
        if !self.float_tab_current(plan) {
            return Err(if plan.ticket.lost(self) { Failure::Lost } else { Failure::Conflict });
        }
        let view = SessionView::of(&raw);
        let revision = raw["revision"].as_u64().ok_or(Failure::Unreadable)?;
        if view.session_id().ok_or(Failure::Unreadable)? != plan.ticket.session
            || revision < minimum.max(self.view_floor())
            || self.announced_after(&plan.ticket.session, revision)
            || self.older_than_tab_transfer(&plan.ticket.session, &raw)
        {
            return Err(Failure::Stale);
        }
        let valid_active = match raw.get("windows") {
            Some(Value::Array(tabs)) if !tabs.is_empty() => view.active_window().is_some(),
            Some(Value::Array(_) | Value::Null) => raw["active_window_id"].is_null(),
            _ => false,
        };
        if !valid_active || Layout::read(view, &plan.ticket.targets).is_none() {
            return Err(Failure::Unreadable);
        }
        let accepted = !conflicted && plan.matches(view, expected);
        if !self.apply_view(raw) {
            return Err(Failure::Stale);
        }
        self.badge_front_changed(cx);
        if !accepted {
            return Err(Failure::Conflict);
        }
        let running = self.float_tab.running.as_mut().unwrap();
        running.expected = expected.clone();
        running.before_write = None;
        Ok(())
    }

    fn keep_float_balance_hold(&mut self, running: Running) {
        let Some(before) = running.before_write else { return };
        if !before.same_tiles(&running.expected)
            && running.plan.ticket.same_root_and_session(self)
            && Layout::read(self.snapshot(), &running.plan.ticket.targets).is_some_and(|now| now.same_tiles(&before))
        {
            self.float_tab.late_balance = Some((running.plan, before));
        }
    }

    pub(crate) fn float_tab_blocks_balance(&self, tab: &str) -> bool {
        self.float_tab.running.as_ref().is_some_and(|running| {
            running.plan.ticket.same_root_and_session(self) && running.plan.ticket.targets.has_tab(tab)
        }) || self
            .float_tab
            .late_balance
            .as_ref()
            .is_some_and(|(plan, _)| plan.ticket.same_root_and_session(self) && plan.ticket.targets.has_tab(tab))
    }

    pub(crate) fn observe_float_tab_view(&mut self) {
        if let Some(running) = &self.float_tab.running
            && running.plan.ticket.in_scope(self)
        {
            let plan = &running.plan;
            let matches = plan.matches(self.snapshot(), &running.expected);
            let still_before =
                running.before_write.as_ref().is_some_and(|before| plan.matches(self.snapshot(), before));
            let running = self.float_tab.running.as_mut().unwrap();
            running.conflict |= !matches && !still_before;
            if matches {
                // A later conflicting view cannot go unnoticed just by
                // returning from the new layout to the old one.
                running.before_write = None;
            }
        }
        if self.float_tab.late_balance.as_ref().is_some_and(|(plan, before)| {
            !plan.ticket.same_root_and_session(self)
                || Layout::read(self.snapshot(), &plan.ticket.targets).is_some_and(|now| !now.same_tiles(before))
        }) {
            self.float_tab.late_balance = None;
        }
    }
}

#[cfg(test)]
mod tests;
