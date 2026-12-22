//! A tab's lane owns its slots, but only the tab under the pointer is lifted.
//! The server view stays authoritative; a drop projects a move on top of it.

use std::{cell::Cell, collections::HashMap, ops::Range, rc::Rc, time::Instant};

use gpui_kit::{base::ElementExt as _, prelude::*, *};
use serde_json::Value;

use crate::{
    motion::{Feel, Spring, Style},
    workspace::Workspace,
};

mod session_labels;
pub(crate) use session_labels::Target;

#[cfg(feature = "terminal-bench")]
use crate::terminal_bench::tab_drag as trace;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Scope {
    pub host: String,
    pub connection: u64,
    pub incarnation: u64,
    pub navigation: u64,
    pub session: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Axis {
    X,
    Y,
}

impl Axis {
    fn at(self, p: Point<Pixels>) -> f32 {
        match self {
            Self::X => p.x.as_f32(),
            Self::Y => p.y.as_f32(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Lane {
    session: String,
    axis: Axis,
}

/// The handle a lane's rows hold. It outlives a frame, so the lane's measured
/// bounds do too, and a lane with nothing moving builds nothing.
pub(crate) struct Track {
    lane: Lane,
    area: Cell<Area>,
    drawn: Cell<bool>,
}

impl Track {
    pub fn session(&self) -> &str {
        &self.lane.session
    }

    /// Measures the lane's visible area for the next frame's slot tests.
    /// `list` gives the lane's full height and the left and right row insets
    /// when `element` covers only the first slot.
    pub fn watch<T: ParentElement>(self: &Rc<Self>, element: T, list: Option<(f32, Pixels, Pixels)>) -> T {
        let track = self.clone();
        element.on_prepaint(move |mut bounds, window, _| {
            if let Some((height, left, right)) = list {
                bounds.origin.x += left;
                bounds.size.width -= left + right;
                bounds.size.height = px(height);
            }
            track.area.set(Area {
                origin: track.lane.axis.at(bounds.origin),
                visible: Some(bounds.intersect(&window.content_mask().bounds)),
            });
        })
    }

    fn contains(&self, p: Point<Pixels>) -> bool {
        self.area.get().visible.is_some_and(|b| !b.is_empty() && b.contains(&p))
    }

    /// Whether `p` is in the sidebar column the lane's rows are drawn in, at any height.
    fn in_column(&self, p: Point<Pixels>) -> bool {
        self.area.get().visible.is_some_and(|b| (b.left()..b.right()).contains(&p.x))
    }
}

/// A tab row that can start a reorder: its lane, its id, and where it sits
/// on the lane's axis.
pub(crate) struct Grab {
    pub track: Rc<Track>,
    pub tab: String,
    pub start: f32,
}

/// Arms a drag without lifting the tab, so a short press still selects.
pub(crate) fn press(row: Stateful<Div>, grab: Option<Grab>, cx: &Context<Workspace>) -> Stateful<Div> {
    let Some(Grab { track, tab, start }) = grab else { return row };
    // Two spring-driven tabs can overlap. Only the top tab takes the press;
    // the scroll container still takes the wheel, and close owns its clicks.
    // Blocking the mouse here also makes the list under the row report a
    // hover exit without the row giving up its own hover key.
    row.block_mouse_except_scroll().on_any_mouse_down(cx.listener(move |ws, ev: &MouseDownEvent, window, cx| {
        // Right press belongs to the tab's own menu handler.
        if ev.button != MouseButton::Right {
            ws.press_elsewhere(ev, window, cx);
        }
        if ev.button == MouseButton::Left && ws.is_connected() && track.contains(ev.position) {
            let scope = ws.tab_transfer_scope();
            ws.tab_reorder.arm(scope, track.clone(), tab.clone(), start, ev.position);
            #[cfg(feature = "terminal-bench")]
            if let Some(drag) = &mut ws.tab_reorder.drag {
                let lane = match track.lane.axis {
                    Axis::X => "press-toolbar",
                    Axis::Y => "press-sidebar",
                };
                drag.trace = trace::press(window, ev.position, lane);
            }
        }
    }))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Move {
    pub tab: String,
    pub before: Option<String>,
}

impl Move {
    fn project<T>(&self, tabs: &mut [T], id: impl Fn(&T) -> &str) {
        let Some(from) = tabs.iter().position(|t| id(t) == self.tab) else { return };
        let to = match &self.before {
            Some(before) => {
                let Some(at) = tabs.iter().position(|t| id(t) == before) else { return };
                at - usize::from(at > from)
            }
            None => tabs.len() - 1,
        };
        if from < to {
            tabs[from..=to].rotate_left(1);
        } else if to < from {
            tabs[to..=from].rotate_right(1);
        }
    }
}

#[derive(Debug, PartialEq)]
enum Drop {
    Reorder { session: String, movement: Move },
    Transfer { scope: Option<Scope>, source: String, tab: String, target: Target },
    Outside { scope: Scope, tab: String, position: Point<Pixels> },
}

struct Pending {
    token: u64,
    movement: Move,
    revision: Option<u64>,
}

/// What a `session.move_window` reply means for the window.
pub(crate) enum Replied {
    /// The server confirmed the move.
    Moved,
    /// The move failed, with a message for the user.
    Failed(String),
    /// A reply from a connection, session or token that is not waiting.
    Stale,
}

/// What the read that follows an acknowledged move means for the window.
pub(crate) enum Confirmed {
    /// A view at least as new as the move.
    View(Value),
    /// Nothing usable came back. The move itself was confirmed, so the
    /// projection stays until an ordinary read brings the server's order.
    Refresh,
    /// A view for a connection or token that is not waiting.
    Stale,
}

type Row = (Instant, Spring);

#[derive(Default)]
pub(crate) struct TabReorder {
    pending: HashMap<String, Pending>,
    queued: HashMap<String, Move>,
    token: u64,
    drag: Option<Drag>,
    landing: Option<Landing>,
    tracks: Vec<Rc<Track>>,
    rows: HashMap<String, HashMap<String, Row>>,
    labels: session_labels::Labels,
    transfer_preview: bool,
    pin_to_source: bool,
    suppress_click: bool,
    seen: bool,
}

impl TabReorder {
    pub fn project<T>(&self, session: &str, tabs: &mut [T], id: impl Fn(&T) -> &str) {
        if let Some(pending) = self.pending.get(session) {
            pending.movement.project(tabs, &id);
        }
        if let Some(queued) = self.queued.get(session) {
            queued.project(tabs, &id);
        }
    }

    pub fn pending(&self, session: &str) -> bool {
        self.pending.contains_key(session)
    }

    pub fn any_pending(&self) -> bool {
        !self.pending.is_empty() || !self.queued.is_empty()
    }

    pub fn retain_pending(&mut self, keep: impl Fn(&str) -> bool) {
        self.pending.retain(|session, _| keep(session));
        self.queued.retain(|session, _| keep(session));
    }

    pub fn submit(&mut self, session: String, movement: Move) -> u64 {
        self.token += 1;
        self.pending.insert(session, Pending { token: self.token, movement, revision: None });
        self.token
    }

    /// A drop that arrives while the last move waits. It goes out once, when
    /// the earlier one resolves, so no order is reordered twice.
    pub fn queue(&mut self, session: String, movement: Move) {
        self.queued.insert(session, movement);
    }

    pub fn take_queued(&mut self, session: &str) -> Option<Move> {
        self.queued.remove(session)
    }

    pub fn awaiting(&self, session: &str, token: u64) -> bool {
        self.pending.get(session).is_some_and(|p| p.token == token)
    }

    pub fn acknowledge(&mut self, session: &str, token: u64, revision: u64) {
        if let Some(p) = self.pending.get_mut(session).filter(|p| p.token == token) {
            p.revision = Some(revision);
        }
    }

    pub fn observe(&mut self, session: &str, revision: u64) {
        if self.pending.get(session).and_then(|p| p.revision).is_some_and(|ack| revision >= ack) {
            self.pending.remove(session);
        }
    }

    pub fn fail(&mut self, session: &str, token: u64) -> bool {
        self.awaiting(session, token) && self.pending.remove(session).is_some()
    }

    /// Takes the answer to a move. `live` is false when the reply came from a
    /// control connection the window has left.
    pub fn reply(&mut self, live: bool, session: &str, token: u64, result: Result<u64, String>) -> Replied {
        if !live || !self.awaiting(session, token) {
            return Replied::Stale;
        }
        match result {
            Ok(revision) => {
                self.acknowledge(session, token, revision);
                Replied::Moved
            }
            Err(error) => {
                self.fail(session, token);
                Replied::Failed(error)
            }
        }
    }

    /// Takes the read that follows an acknowledged move. A read that brought
    /// nothing keeps the projection: the move was confirmed, and an ordinary
    /// refresh shows the server's order.
    pub fn confirm(&mut self, live: bool, session: &str, token: u64, view: Option<Value>) -> Confirmed {
        if !live || !self.awaiting(session, token) {
            return Confirmed::Stale;
        }
        match view {
            Some(view) => Confirmed::View(view),
            None => Confirmed::Refresh,
        }
    }

    pub fn disconnect(&mut self) {
        self.pending.clear();
        self.queued.clear();
        self.cancel();
    }

    pub fn carrying(&self) -> bool {
        self.drag.as_ref().is_some_and(|d| d.started)
    }

    pub fn suppress_click(&self, event: &ClickEvent) -> bool {
        self.suppress_click && matches!(event, ClickEvent::Mouse(_))
    }

    pub fn cancel(&mut self) -> bool {
        #[cfg(feature = "terminal-bench")]
        self.trace_cancel();
        self.suppress_click |= self.drag.is_some();
        self.end_drag().is_some()
    }

    #[cfg(feature = "terminal-bench")]
    fn trace_cancel(&self) {
        trace::cancel(self.drag.as_ref().and_then(|drag| drag.trace));
    }

    fn forget_drag(&mut self) {
        #[cfg(feature = "terminal-bench")]
        self.trace_cancel();
        self.drag = None;
    }

    pub fn landed(&mut self) {
        self.landing = None;
    }

    pub(super) fn begin_frame(&mut self, names_take_drops: bool) {
        self.transfer_preview = names_take_drops && self.drag.as_ref().is_some_and(|drag| !drag.excursion);
        // The lifted row blocks the mouse, so under the pointer it would hide the session names it passes.
        self.pin_to_source =
            self.transfer_preview && self.drag.as_ref().is_some_and(|drag| drag.track.in_column(drag.pointer));
        self.labels.clear();
    }

    pub fn end_frame(&mut self, now: Instant) {
        if !std::mem::take(&mut self.seen) {
            self.cancel();
            self.landing = None;
        }
        if let Some(landing) = &mut self.landing {
            landing.seed = None;
        }
        self.rows.retain(|_, rows| {
            rows.retain(|_, (frame, _)| *frame == now);
            !rows.is_empty()
        });
        self.tracks.retain(|track| track.drawn.replace(false));
    }

    /// The handle for a session's lane, made once and then found by name, so
    /// a frame that draws the lane allocates nothing for it.
    pub fn track(&mut self, session: &str, axis: Axis) -> Rc<Track> {
        let track = match self.tracks.iter().find(|t| t.lane.axis == axis && t.lane.session == session) {
            Some(track) => track.clone(),
            None => {
                let track = Rc::new(Track {
                    lane: Lane { session: session.to_owned(), axis },
                    area: Cell::default(),
                    drawn: Cell::default(),
                });
                self.tracks.push(track.clone());
                track
            }
        };
        track.drawn.set(true);
        track
    }

    /// Whether a drag or a landing moves this lane. Every other lane is drawn
    /// in the order it was given, and builds nothing for the reorder.
    pub fn moving(&self, track: &Track) -> bool {
        let here = |lane: &Lane| lane.axis == track.lane.axis && lane.session == track.lane.session;
        self.drag.as_ref().is_some_and(|d| here(&d.track.lane)) || self.landing.as_ref().is_some_and(|l| here(&l.lane))
    }

    /// The spring for one row of a list lane. The keys belong to the map, so
    /// a row that is already sliding costs no allocations.
    pub(super) fn row_spring(&mut self, session: &str, id: &str, base: f32, now: Instant) -> &mut Spring {
        if !self.rows.contains_key(session) {
            self.rows.insert(session.to_owned(), HashMap::new());
        }
        let rows = self.rows.get_mut(session).expect("the session's rows are in place");
        if !rows.contains_key(id) {
            rows.insert(id.to_owned(), (now, Spring::pixels(base, Feel::Move)));
        }
        let row = rows.get_mut(id).expect("the row is in place");
        row.0 = now;
        &mut row.1
    }

    /// The lane's slots for this frame. Only called while the lane moves.
    pub fn layout(&mut self, track: Rc<Track>, ids: &[&str], lengths: &[f32], gap: f32, scroll: f32) -> Layout {
        let mut order: Vec<_> = (0..ids.len()).collect();
        let mut lifted = None;
        if let Some(drag) = self.drag.as_mut().filter(|d| d.track.lane == track.lane) {
            if let Some(from) = ids.iter().position(|id| *id == drag.tab) {
                self.seen = true;
                // The drop needs owned IDs until mouse-up. Keep them across
                // pointer moves, even when the slots resize or scroll.
                let names = drag
                    .frame
                    .take()
                    .map(|f| f.ids)
                    .filter(|names| names == ids)
                    .unwrap_or_else(|| ids.iter().map(|id| (*id).to_owned()).collect());
                let mut at = 0.0;
                let starts = lengths
                    .iter()
                    .map(|len| {
                        let start = at;
                        at += len + gap;
                        start
                    })
                    .collect();
                let frame = Frame { track, ids: names, lengths: lengths.to_vec(), starts, scroll };
                if drag.started {
                    // An excursion cannot land in the lane even after the pointer returns.
                    let pinned = drag.excursion || (self.pin_to_source && !frame.contains(drag.pointer));
                    let position =
                        if pinned { frame.starts[from] } else { drag.position(frame.track.area.get().origin) };
                    let to = if pinned { from } else { frame.slot_at(drag.pointer) };
                    order.remove(from);
                    order.insert(to, from);
                    lifted = Some(Lifted::Grabbed(from, position));
                }
                drag.frame = Some(frame);
            }
        } else if let Some(landing) = &self.landing
            && landing.lane == track.lane
            && let Some(at) = ids.iter().position(|id| *id == landing.tab)
        {
            self.seen = true;
            lifted = Some(Lifted::Landing(at, landing.seed));
        }
        let mut targets = vec![0.0; order.len()];
        let mut at = 0.0;
        for &ix in &order {
            targets[ix] = at;
            at += lengths[ix] + gap;
        }
        Layout { moving: Some(Moving { order, targets, lifted }) }
    }

    #[cfg(test)]
    pub(crate) fn arm_test_tab(&mut self, scope: Scope, tab: &str, start: f32, press: Point<Pixels>) {
        let track = self.track(&scope.session, Axis::X);
        self.arm(Some(scope), track, tab.into(), start, press);
    }

    fn arm(&mut self, scope: Option<Scope>, track: Rc<Track>, tab: String, start: f32, press: Point<Pixels>) {
        self.landing = None;
        self.labels.forget_line();
        let origin = track.area.get().origin;
        self.drag = Some(Drag {
            scope,
            track,
            tab,
            start,
            press,
            pointer: press,
            origin,
            started: false,
            excursion: false,
            frame: None,
            #[cfg(feature = "terminal-bench")]
            trace: None,
        });
    }

    fn moved(&mut self, position: Point<Pixels>, visible: Bounds<Pixels>, button: Option<MouseButton>) -> bool {
        if button != Some(MouseButton::Left) {
            let armed = self.drag.is_some();
            self.cancel();
            return armed;
        }
        self.point_at(position, !visible.contains(&position), true)
    }

    fn point_at(&mut self, position: Point<Pixels>, outside: bool, motion: bool) -> bool {
        let Some(drag) = &mut self.drag else { return false };
        drag.pointer = position;
        drag.excursion |= outside;
        let axis = drag.track.lane.axis;
        if outside || (motion && (axis.at(position) - axis.at(drag.press)).abs() > 4.0) {
            drag.started = true;
            self.suppress_click = true;
        }
        drag.started
    }

    fn scope_changed(&self, current: Option<&Scope>) -> bool {
        self.drag.as_ref().is_some_and(|drag| drag.scope.as_ref() != current)
    }

    fn end_drag(&mut self) -> Option<Drag> {
        let drag = self.drag.take().filter(|d| d.started)?;
        let seed = if drag.excursion || (self.pin_to_source && !drag.track.contains(drag.pointer)) {
            drag.frame.as_ref().and_then(|frame| Some(frame.starts[frame.index(&drag.tab)?]))
        } else {
            Some(drag.position(drag.track.area.get().origin))
        };
        self.landing = Some(Landing { lane: drag.track.lane.clone(), tab: drag.tab.clone(), seed });
        Some(drag)
    }

    fn release(
        &mut self,
        pointer: Point<Pixels>,
        visible: Bounds<Pixels>,
        shown: &str,
        target: impl FnOnce(&session_labels::Labels, &str) -> Option<Target>,
    ) -> Option<Drop> {
        let outside = !visible.contains(&pointer);
        // The release may be the first event beyond the frame. Only an excursion,
        // not displacement within the frame, can lift a tab on mouse-up.
        self.point_at(pointer, outside, false);
        let drag = self.end_drag()?;
        if drag.excursion {
            return drag
                .scope
                .filter(|scope| outside && drag.track.session() == shown && scope.session == shown)
                .map(|scope| Drop::Outside { scope, tab: drag.tab, position: pointer });
        }
        if let Some(target) = target(&self.labels, drag.track.session()) {
            self.landing = None;
            let source = drag.track.session().to_owned();
            return Some(Drop::Transfer { scope: drag.scope, source, tab: drag.tab, target });
        }
        if self.labels.line().is_some() {
            return None;
        }
        let frame = drag.frame?;
        let from = frame.index(&drag.tab)?;
        let to = frame.slot_at(pointer);
        if frame.contains(pointer) && to != from {
            let after = if to < from { to } else { to + 1 };
            return Some(Drop::Reorder {
                session: frame.track.lane.session.clone(),
                movement: Move { tab: drag.tab, before: frame.ids.get(after).cloned() },
            });
        }
        None
    }
}

struct Drag {
    scope: Option<Scope>,
    track: Rc<Track>,
    tab: String,
    /// Where the picked tab sat on the lane's axis when it was pressed, so
    /// the lifted tab keeps its grab point as the pointer moves.
    start: f32,
    press: Point<Pixels>,
    pointer: Point<Pixels>,
    /// Where the lane's axis started when the tab was picked up. The lane
    /// moves under a drag, as a session above it folds or the list scrolls,
    /// and the tab under the pointer must not go with it.
    origin: f32,
    started: bool,
    excursion: bool,
    /// The last frame drawn while dragging, which holds the slots a drop
    /// lands in. A press starts without one: the next frame brings it.
    frame: Option<Frame>,
    #[cfg(feature = "terminal-bench")]
    trace: Option<u32>,
}

impl Drag {
    /// Where the lifted tab's near edge sits on the lane's axis now, keeping
    /// the grab point the pointer took.
    fn position(&self, origin: f32) -> f32 {
        let axis = self.track.lane.axis;
        self.start + axis.at(self.pointer) - axis.at(self.press) + self.origin - origin
    }
}

struct Landing {
    lane: Lane,
    tab: String,
    seed: Option<f32>,
}

#[derive(Clone, Copy, Default)]
struct Area {
    origin: f32,
    visible: Option<Bounds<Pixels>>,
}

struct Frame {
    track: Rc<Track>,
    ids: Vec<String>,
    lengths: Vec<f32>,
    starts: Vec<f32>,
    scroll: f32,
}

impl Frame {
    fn index(&self, id: &str) -> Option<usize> {
        self.ids.iter().position(|t| t == id)
    }

    fn local(&self, p: Point<Pixels>) -> f32 {
        self.track.lane.axis.at(p) - self.track.area.get().origin + self.scroll
    }

    fn contains(&self, p: Point<Pixels>) -> bool {
        self.track.contains(p)
    }

    fn slot_at(&self, pointer: Point<Pixels>) -> usize {
        let along = self.local(pointer);
        // Use the original slots, not the moving tabs. Split the gap evenly:
        // crossing into the next slot starts its spring before the tabs overlap fully.
        self.starts
            .windows(2)
            .zip(&self.lengths)
            .take_while(|(pair, len)| along >= (pair[0] + **len + pair[1]) * 0.5)
            .count()
    }
}

#[derive(Clone, Copy)]
enum Lifted {
    Grabbed(usize, f32),
    Landing(usize, Option<f32>),
}

/// How a lane's rows are drawn this frame.
pub(crate) struct Layout {
    /// Present only while a drag or a landing moves the lane.
    moving: Option<Moving>,
}

struct Moving {
    order: Vec<usize>,
    targets: Vec<f32>,
    lifted: Option<Lifted>,
}

/// The order a lane's ids are drawn in.
pub(crate) enum Order<'a> {
    /// Nothing is lifted: the ids keep the order they were given.
    Plain(Range<usize>),
    /// A drag or a landing moves them through these indices.
    Moved(std::iter::Copied<std::slice::Iter<'a, usize>>),
}

impl Iterator for Order<'_> {
    type Item = usize;

    fn next(&mut self) -> Option<usize> {
        match self {
            Self::Plain(range) => range.next(),
            Self::Moved(ids) => ids.next(),
        }
    }
}

impl Layout {
    /// A lane drawn in the order it was given, with nothing lifted.
    pub fn still() -> Self {
        Self { moving: None }
    }

    /// Whether anything in the lane is lifted or sliding.
    pub fn moving(&self) -> bool {
        self.moving.is_some()
    }

    pub fn order(&self, len: usize) -> Order<'_> {
        match &self.moving {
            None => Order::Plain(0..len),
            Some(moving) => Order::Moved(moving.order.iter().copied()),
        }
    }

    /// Use the same pixel spring for a slot, a pointer-driven tab, and its landing.
    /// `base` is where the slot sits in the given order.
    pub fn step(&self, ix: usize, base: f32, spring: &mut Spring, style: Style, now: Instant) -> (f32, bool) {
        let Some(moving) = &self.moving else {
            spring.set(base);
            return (spring.step(style, now), false);
        };
        let landing = match moving.lifted {
            Some(Lifted::Grabbed(at, position)) if ix == at => {
                spring.snap(position);
                return (position, true);
            }
            Some(Lifted::Landing(at, seed)) if ix == at => {
                if let Some(position) = seed {
                    spring.snap(position);
                }
                true
            }
            _ => false,
        };
        spring.set(moving.targets[ix]);
        let position = spring.step(style, now);
        (position, landing && !spring.settled())
    }

    /// The far end of the lane's slots while it moves. A chip held by the
    /// pointer is drawn where it is dragged, outside the lane, so a strip
    /// that sizes itself to its lane reads this rather than the pointer.
    pub fn extent(&self, lengths: &[f32]) -> Option<f32> {
        let moving = self.moving.as_ref()?;
        moving.targets.iter().zip(lengths).map(|(start, len)| start + len).reduce(f32::max)
    }

    pub fn has_landed(&self, ix: usize, lifted: bool) -> bool {
        !lifted && matches!(self.moving.as_ref().and_then(|m| m.lifted), Some(Lifted::Landing(at, _)) if at == ix)
    }
}

impl Workspace {
    // A changed workspace or an overlay can end the gesture without pointer input.
    pub(super) fn cancel_invalid_tab_drag(&mut self) -> bool {
        if self.tab_reorder.drag.is_some()
            && (self.tab_drag_obscured() || self.tab_reorder.scope_changed(self.tab_transfer_scope().as_ref()))
        {
            self.tab_reorder.cancel();
            return true;
        }
        false
    }
}

pub(super) fn input(cx: &Context<Workspace>) -> impl IntoElement + use<> {
    let this = cx.entity().downgrade();
    canvas(
        |_, _, _| (),
        move |_, _, window, _| {
            let pressed = this.clone();
            window.on_mouse_event(move |ev: &MouseDownEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture && ev.button == MouseButton::Left {
                    let _ = pressed.update(cx, |ws, _| {
                        ws.tab_reorder.forget_drag();
                        ws.tab_reorder.suppress_click = false;
                    });
                }
            });
            let moved = this.clone();
            window.on_mouse_event(move |ev: &MouseMoveEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture
                    && let Some(ws) = moved.upgrade()
                    && ws.read(cx).tab_reorder.drag.is_some()
                {
                    ws.update(cx, |ws, cx| {
                        if ws.cancel_invalid_tab_drag()
                            || ws.tab_reorder.moved(ev.position, super::visible_frame(window), ev.pressed_button)
                        {
                            if ws.tab_reorder.carrying() {
                                ws.toolbar_pointer_at(ev.position, window, cx);
                                cx.stop_propagation();
                            }
                            cx.notify();
                        }
                    });
                }
            });
            let released = this.clone();
            window.on_mouse_event(move |ev: &MouseUpEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture
                    && ev.button == MouseButton::Left
                    && let Some(ws) = released.upgrade()
                    && ws.read(cx).tab_reorder.drag.is_some()
                {
                    ws.update(cx, |ws, cx| {
                        if !ws.cancel_invalid_tab_drag() {
                            let names_take_drops = ws.session_names_take_drops(window, cx);
                            let shown = ws.shown_id().to_owned();
                            let host = rex_core::server::canonical_address(ws.endpoint());
                            match ws.tab_reorder.release(
                                ev.position,
                                super::visible_frame(window),
                                &shown,
                                |labels, source| {
                                    if names_take_drops { labels.drop_at(&host, source, window) } else { None }
                                },
                            ) {
                                Some(Drop::Reorder { session, movement }) => {
                                    ws.submit_tab_reorder(session, movement);
                                }
                                Some(Drop::Transfer { scope, source, tab, target }) => {
                                    ws.drop_tab_on_session(scope, &source, tab, target, cx);
                                }
                                Some(Drop::Outside { scope, tab, position })
                                    if !ws.settings.toolbar_layout.has_sidebar()
                                        || ws.snapshot().windows().nth(1).is_some() =>
                                {
                                    ws.show_dragged_tab_window(&scope, &tab, position, window, cx);
                                }
                                _ => {}
                            }
                        }
                        cx.notify();
                    });
                    // Let GPUI clear the original button's click state even when
                    // the drag has suppressed the click.
                }
            });
        },
    )
    .absolute()
    .size(px(0.0))
}

#[cfg(test)]
mod tests;
