//! A Float Tab job authorizes each request on the UI thread and holds its
//! place in the ordered queue until it has stopped or shown Rex's final view.

use std::{collections::HashSet, future::Future, pin::Pin, sync::Arc};

use rex_core::{
    control,
    session::{self, FocusRequest},
    view::{SessionView, Window},
};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};

use super::{Msg, Ordered, Workspace, notifications::Toast};
use crate::history::Location;
use gpui_kit::Context;

pub(super) const FLOAT_BOUNDS: [f64; 4] = [0.15, 0.12, 0.7, 0.72];

const VIEW: &str = "session.view";
const MOVE: &str = "session.move_block";
const FLOAT: &str = "session.float_block";

fn destination<'v>(
    view: SessionView<'v>,
    stage: &str,
    source: &str,
    recent: impl Iterator<Item = &'v Location>,
) -> Option<&'v str> {
    view.window(source)?;
    if source != stage {
        return view.window(stage)?.id();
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
    panes: Vec<String>,
    destination: String,
    anchor: String,
}

impl Targets {
    fn eligible(view: SessionView<'_>, source: &str, destination: &str) -> Result<Self, &'static str> {
        let origin = view.window(source).ok_or("The source tab is no longer available.")?;
        let target = view.window(destination).ok_or("The destination tab is no longer available.")?;
        if target.tiled_zoomed_block_id().is_some() || target.fullscreen_zoomed_block_id().is_some() {
            return Err("Unzoom the destination tab before floating this tab.");
        }
        let [layer] = origin.raw()["layers"].as_array().map(Vec::as_slice).unwrap_or_default() else {
            return Err("Dock or close the source tab's floating panes first, including any minimized panes.");
        };
        if layer["kind"] != "tiled" || !matches!(layer["state"].as_str(), None | Some("normal")) {
            return Err("Dock or close the source tab's floating panes first, including any minimized panes.");
        }
        let mut panes = Vec::new();
        Tree::read(&layer["layout"], &mut panes).ok_or("The source tab has no tiled panes.")?;
        if !origin.blocks().all(|pane| session::is_terminal(pane.raw())) {
            return Err("Float a tab that contains only tiled terminals.");
        }
        let anchor = session::tab_anchor(target.raw()).ok_or("The destination tab has no tiled pane.")?;
        Ok(Self { source: source.to_owned(), panes, destination: destination.to_owned(), anchor })
    }

    fn seed(&self) -> &str {
        &self.panes[0]
    }

    fn has_tab(&self, tab: &str) -> bool {
        self.source == tab || self.destination == tab
    }

    fn pane_closed(&self, ws: &Workspace) -> bool {
        ws.pane_is_closed(&self.anchor) || self.panes.iter().any(|pane| ws.pane_is_closed(pane))
    }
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

    fn first(&self) -> &str {
        match self {
            Self::Pane(id) => id,
            Self::Split { before, .. } => before.first(),
        }
    }

    fn contains(&self, pane: &str) -> bool {
        match self {
            Self::Pane(id) => id == pane,
            Self::Split { before, after, .. } => before.contains(pane) || after.contains(pane),
        }
    }

    fn insert_after(&mut self, split: &Insert) -> bool {
        match self {
            Self::Pane(id) if id == &split.anchor => {
                *self = Self::Split {
                    direction: split.direction.clone(),
                    ratio: split.ratio,
                    before: Box::new(Self::Pane(split.anchor.clone())),
                    after: Box::new(Self::Pane(split.pane.clone())),
                };
                true
            }
            Self::Split { before, after, .. } => before.insert_after(split) || after.insert_after(split),
            Self::Pane(_) => false,
        }
    }

    fn without(self, pane: &str) -> Option<Self> {
        match self {
            Self::Pane(id) => (id != pane).then_some(Self::Pane(id)),
            Self::Split { direction, ratio, before, after } => match (before.without(pane), after.without(pane)) {
                (Some(before), Some(after)) => {
                    Some(Self::Split { direction, ratio, before: Box::new(before), after: Box::new(after) })
                }
                (before, after) => before.or(after),
            },
        }
    }

    fn rebuild(&self, steps: &mut Vec<Step>, session: &str) {
        if let Self::Split { direction, ratio, before, after } = self {
            // Install this split before expanding either half. The first leaf of
            // each half is its anchor until that half gets its own splits.
            steps.push(Step::moving(
                session,
                Insert {
                    anchor: before.first().to_owned(),
                    pane: after.first().to_owned(),
                    direction: direction.clone(),
                    ratio: *ratio,
                },
            ));
            before.rebuild(steps, session);
            after.rebuild(steps, session);
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
struct Layer {
    id: Option<String>,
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
        Some(Self {
            id: Some(layer["layer_id"].as_str()?.to_owned()),
            kind: kind.to_owned(),
            state: state.to_owned(),
            bounds,
            tree,
        })
    }

    fn matches(&self, actual: &Self) -> bool {
        (self.id.is_none() || self.id == actual.id)
            && self.kind == actual.kind
            && self.state == actual.state
            && self.bounds == actual.bounds
            && self.tree == actual.tree
    }

    fn contains(&self, pane: &str) -> bool {
        self.tree.as_ref().is_some_and(|tree| tree.contains(pane))
    }
}

#[derive(Clone, Debug, PartialEq)]
struct Tab {
    focus: Option<String>,
    zoom: [Option<String>; 2],
    layers: Vec<Layer>,
}

impl Tab {
    fn read(tab: Window<'_>) -> Option<Self> {
        let layers = tab.raw()["layers"].as_array()?.iter().map(Layer::read).collect::<Option<Vec<_>>>()?;
        if layers.iter().filter(|layer| layer.kind == "tiled").count() > 1 {
            return None;
        }
        let focus = tab.focused_block_id().map(str::to_owned);
        if focus.as_ref().is_some_and(|id| !layers.iter().any(|layer| layer.contains(id))) {
            return None;
        }
        let zoom = [tab.tiled_zoomed_block_id(), tab.fullscreen_zoomed_block_id()].map(|id| id.map(str::to_owned));
        Some(Self { focus, zoom, layers })
    }

    fn tiled(&self) -> Option<&Tree> {
        self.layers.iter().find(|layer| layer.kind == "tiled")?.tree.as_ref()
    }

    fn tiled_mut(&mut self) -> Option<&mut Layer> {
        self.layers.iter_mut().find(|layer| layer.kind == "tiled")
    }

    fn matches(&self, actual: &Self, focus_may_change: bool) -> bool {
        (focus_may_change || self.focus == actual.focus)
            && self.zoom == actual.zoom
            && self.layers.len() == actual.layers.len()
            && self.layers.iter().zip(&actual.layers).all(|(want, got)| want.matches(got))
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

    fn matches(&self, actual: &Self, source_focus_may_change: bool) -> bool {
        self.active == actual.active
            && match (&self.source, &actual.source) {
                (Some(want), Some(got)) => want.matches(got, source_focus_may_change),
                (None, None) => true,
                _ => false,
            }
            && match (&self.destination, &actual.destination) {
                (Some(want), Some(got)) => want.matches(got, false),
                (None, None) => true,
                _ => false,
            }
    }

    fn after(&self, mutation: &Mutation, targets: &Targets) -> Option<Projection> {
        let mut layout = self.clone();
        let mut source_focus_may_change = false;
        match mutation {
            Mutation::Select => layout.active = Some(targets.destination.clone()),
            Mutation::Move(split) => {
                let source = layout.source.as_mut()?;
                let pane = split.pane.as_str();
                let layer = source.tiled_mut()?;
                let tree = layer.tree.take()?;
                if !tree.contains(pane) {
                    return None;
                }
                layer.tree = tree.without(pane);
                let empty = layer.tree.is_none();
                source_focus_may_change = source.focus.as_deref() == Some(pane);
                for zoom in &mut source.zoom {
                    if zoom.as_deref() == Some(pane) {
                        *zoom = None;
                    }
                }
                if empty {
                    layout.source = None;
                }
                let dest = layout.destination.as_mut()?;
                let to = dest.layers.iter_mut().find(|layer| layer.contains(&split.anchor))?;
                if !to.tree.as_mut()?.insert_after(split) {
                    return None;
                }
                if source_focus_may_change {
                    dest.focus = Some(split.pane.clone());
                }
            }
            Mutation::Float => {
                let dest = layout.destination.as_mut()?;
                let tiles = dest.tiled_mut()?;
                tiles.tree = tiles.tree.take()?.without(targets.seed());
                dest.layers.push(Layer {
                    id: None,
                    kind: "floating".into(),
                    state: "normal".into(),
                    bounds: Some(FLOAT_BOUNDS.map(bounds_key)),
                    tree: Some(Tree::Pane(targets.seed().to_owned())),
                });
            }
        }
        Some(Projection { layout: Arc::new(layout), source_focus_may_change })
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

struct Insert {
    pane: String,
    anchor: String,
    direction: String,
    ratio: f64,
}

struct Step {
    method: &'static str,
    payload: Value,
    action: Action,
}

impl Step {
    fn moving(session: &str, split: Insert) -> Self {
        Self {
            method: MOVE,
            payload: json!({"session_id":session,"block_id":split.pane,"anchor_block_id":split.anchor,
                "direction":split.direction,"side":"after","ratio":split.ratio}),
            action: Action::Write(Mutation::Move(split)),
        }
    }
}

enum Action {
    Read,
    Write(Mutation),
}

enum Mutation {
    Select,
    Move(Insert),
    Float,
}

impl Mutation {
    fn kind(&self) -> Write {
        match self {
            Self::Select => Write::Select,
            Self::Move(_) => Write::Move,
            Self::Float => Write::Float,
        }
    }
}

struct Projection {
    layout: Arc<Layout>,
    source_focus_may_change: bool,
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
        let source = initial.source.as_ref()?.tiled()?;
        let mut writes = Vec::new();
        if selects {
            let focus = FocusRequest::Window(targets.destination.clone());
            writes.push(Step {
                method: focus.method(),
                payload: focus.payload(&ticket.session),
                action: Action::Write(Mutation::Select),
            });
        }
        writes.push(Step::moving(
            &ticket.session,
            Insert {
                pane: targets.seed().to_owned(),
                anchor: targets.anchor.clone(),
                direction: "horizontal".into(),
                ratio: 0.5,
            },
        ));
        writes.push(Step {
            method: FLOAT,
            payload: json!({"session_id":ticket.session,"block_id":targets.seed(),"bounds":FLOAT_BOUNDS}),
            action: Action::Write(Mutation::Float),
        });
        source.rebuild(&mut writes, &ticket.session);
        let read = || Step { method: VIEW, payload: json!({"session_id":ticket.session}), action: Action::Read };
        let mut steps = Vec::new();
        if !selects {
            steps.push(read());
        }
        steps.extend(writes.into_iter().flat_map(|write| [write, read()]));
        Some(Self { ticket, selects, initial, steps })
    }

    fn valid_panes(&self, view: SessionView<'_>) -> bool {
        let targets = &self.ticket.targets;
        let mut unseen: HashSet<_> = targets.panes.iter().map(String::as_str).collect();
        let mut seen = HashSet::new();
        let mut anchor_seen = false;
        for block in view.blocks() {
            let Some(id) = block.id() else { continue };
            if id == targets.anchor {
                if anchor_seen {
                    return false;
                }
                anchor_seen = true;
            } else if unseen.remove(id) {
                if !session::is_terminal(block.raw()) {
                    return false;
                }
                seen.insert(id);
            } else if seen.contains(id) {
                return false;
            }
        }
        anchor_seen && unseen.is_empty()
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
    fn split_notice(&self, targets: &Targets, view: SessionView<'_>, write_unobserved: bool) -> String {
        let total = targets.panes.len();
        let source = view.window(&targets.source);
        let dest = view.window(&targets.destination);
        let contains =
            |tab: Option<Window<'_>>, pane: &str| tab.is_some_and(|tab| tab.blocks().any(|b| b.id() == Some(pane)));
        let left = targets.panes.iter().filter(|pane| contains(source, pane)).count();
        let moved = targets.panes.iter().filter(|pane| contains(dest, pane)).count();
        let uncertain = write_unobserved
            && (self.pending.is_none() || !matches!(self.failure, Failure::Refused | Failure::NotSent));
        let mut text = if uncertain {
            format!("Last seen: {moved} of {total} panes in the destination tab.")
        } else {
            let mut text = format!("Moved {moved} of {total} panes.");
            if left == total {
                text.push_str(" All are still in their tab.");
            } else if left > 0 && left + moved == total {
                text.push_str(" The rest are still in their tab.");
            }
            if moved > 0
                && dest.and_then(Window::tiled_layer).is_some_and(|tiles| {
                    tiles["blocks"]
                        .as_array()
                        .is_some_and(|blocks| blocks.iter().any(|b| b["block_id"] == targets.seed()))
                })
            {
                text.push_str(" The first pane is tiled in the destination tab.");
            }
            text
        };
        text.push_str(match self.failure {
            Failure::Deadline => " Rex didn't reply in time.",
            Failure::Lost | Failure::NotSent => " The connection to Rex changed.",
            Failure::Conflict => " The tabs or focus changed.",
            Failure::Refused => " Rex didn't accept the change.",
            Failure::Stale | Failure::Unreadable => " Couldn't verify the latest layout.",
        });
        text.push_str(" Check the tabs before trying again.");
        text
    }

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
            let pending = match &request.action {
                Action::Read => None,
                Action::Write(mutation) => Some(mutation.kind()),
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
    source_focus_may_change: bool,
    conflict: bool,
}

impl Workspace {
    pub(super) fn float_tab_in_progress(&self) -> bool {
        self.float_tab.running.is_some()
    }

    fn float_tab_blocked(&self) -> bool {
        self.is_quick_terminal()
            || self.was_destroyed()
            || self.is_switching()
            || self.switches.host.is_some()
            || self.tab_pick_blocked()
            || self.tab_move_pending()
            || self.shown_pane_drop_pending()
            || self.ordered_tx.as_ref().is_some_and(|tx| tx.pane_drop_pending())
            || self.pending_pane_focus().is_some()
            || self.local_pane_focus.as_ref().is_some_and(|focus| focus.unanswered())
            || self.focus_request_pending(self.accepted_epoch())
    }

    fn plan_float_tab(&self, source: Option<&str>) -> Result<Plan, &'static str> {
        if source.or_else(|| self.main_tab_id()).is_some_and(|tab| self.presented_tab(tab).is_some()) {
            return Err("Restore the tab to this window first.");
        }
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
        let stage = self.main_tab_id().ok_or("There is no tab to float.")?;
        let source = source.unwrap_or(stage);
        if view.window(source).is_none() {
            return Err("This tab is no longer available.");
        }
        let destination =
            destination(view, stage, source, self.history.recent()).ok_or("This is the session's only tab.")?;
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
        Plan::new(ticket, view).filter(|plan| plan.valid_panes(view)).ok_or("The tab layout couldn't be read.")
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
            self.float_tab.running =
                Some(Running { plan, expected, before_write: None, source_focus_may_change: false, conflict: false });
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
        if !self.float_tab.running.as_ref().is_some_and(|running| Arc::ptr_eq(&running.plan, &plan)) {
            return;
        }
        match phase {
            Phase::Submit { step, ready } => {
                if !ready.is_closed() {
                    let _ = ready.send(self.submit_float_tab_step(&plan, &plan.steps[step]));
                }
            }
            Phase::Read { step, minimum, raw, ready } => {
                if !ready.is_closed() {
                    assert!(matches!(plan.steps[step].action, Action::Read));
                    let result = self.admit_float_tab_view(&plan, minimum, raw, cx);
                    let _ = ready.send(result);
                }
            }
            Phase::Finished(outcome) => {
                let running = self.float_tab.running.take().unwrap();
                if let Err(stop) = outcome {
                    // A tab click or Link::Lost can invalidate writes without replacing the attachment.
                    if plan.ticket.same_attachment(self) {
                        if plan.ticket.targets.panes.len() == 1 {
                            self.toast(stop.notice(), true);
                        } else {
                            let notice = stop.split_notice(
                                &plan.ticket.targets,
                                self.snapshot(),
                                running.before_write.is_some(),
                            );
                            self.toast = Some(Toast { wrap: true, ..Toast::message(notice, true) });
                        }
                    }
                    // A late mutation can still change the tiled tree. Do not
                    // auto-resize that change, even when the job can't read it.
                    if stop.pending.is_none() || !matches!(stop.failure, Failure::Refused | Failure::NotSent) {
                        self.keep_float_balance_hold(running);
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
        if let Action::Write(mutation) = &step.action {
            let running = self.float_tab.running.as_ref().unwrap();
            let before = &running.expected;
            let view = self.snapshot();
            if self.announced_after(&plan.ticket.session, floor)
                || Layout::read(view, &plan.ticket.targets).as_ref() != Some(before)
                || !plan.valid_panes(view)
            {
                return Err(Failure::Conflict);
            }
            let after = before.after(mutation, &plan.ticket.targets).ok_or(Failure::Conflict)?;
            self.expect_focus_change();
            let running = self.float_tab.running.as_mut().unwrap();
            running.before_write = Some(std::mem::replace(&mut running.expected, after.layout));
            running.source_focus_may_change = after.source_focus_may_change;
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
        let actual = Layout::read(view, &plan.ticket.targets).filter(|_| valid_active).ok_or(Failure::Unreadable)?;
        let running = self.float_tab.running.as_ref().unwrap();
        let accepted = !running.conflict
            && running.expected.matches(&actual, running.source_focus_may_change)
            && plan.valid_panes(view);
        if !self.apply_view(raw) {
            return Err(Failure::Stale);
        }
        self.badge_front_changed(cx);
        if !accepted {
            return Err(Failure::Conflict);
        }
        let running = self.float_tab.running.as_mut().unwrap();
        running.expected = Arc::new(actual);
        running.before_write = None;
        running.source_focus_may_change = false;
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
            let view = self.snapshot();
            let actual = Layout::read(view, &plan.ticket.targets).filter(|_| plan.valid_panes(view));
            let still_before = actual.as_ref().is_some_and(|actual| running.before_write.as_deref() == Some(actual));
            let matched = actual.filter(|actual| running.expected.matches(actual, running.source_focus_may_change));
            let running = self.float_tab.running.as_mut().unwrap();
            running.conflict |= matched.is_none() && !still_before;
            if let Some(actual) = matched {
                // Rex chooses the remaining source focus and the new float ID.
                // Once observed, both must stay put until the next write.
                running.expected = Arc::new(actual);
                running.before_write = None;
                running.source_focus_may_change = false;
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
