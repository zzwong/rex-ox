//! Local geometry and presentation state for minimized and lent floating layers.

use std::{
    collections::{HashMap, HashSet},
    time::Instant,
};

use gpui_kit::{Bounds, Pixels, Point, point, px, size};
use serde_json::Value;
use tokio::sync::oneshot;

use crate::{
    motion::{BoundsSpring, Feel, Spring, Style},
    settings::MinimizedFloatCorner as Corner,
    workspace::PresenterToken,
};

pub(crate) const RESTORE_LENT: &str = "Restore to This Window";

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct TabKey {
    server: String,
    session: String,
    window: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Tab {
    // Only the presentation cache survives a change in connection.
    pub connection: u64,
    key: TabKey,
}

impl Tab {
    pub fn new(connection: u64, server: &str, session: &str, window: &str) -> Self {
        Self {
            connection,
            key: TabKey {
                server: crate::server::canonical_address(server),
                session: session.to_owned(),
                window: window.to_owned(),
            },
        }
    }
}

pub(crate) struct Layer<'a> {
    pub id: &'a str,
    pub blocks: Vec<&'a str>,
    state: State,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Normal,
    Minimized,
    Other,
}

impl<'a> Layer<'a> {
    pub fn representative(&self, last_focused: Option<&str>) -> &'a str {
        self.blocks.iter().copied().find(|&b| Some(b) == last_focused).unwrap_or(self.blocks[0])
    }
}

pub(crate) fn layers(window: &Value) -> impl Iterator<Item = Layer<'_>> {
    window["layers"].as_array().into_iter().flatten().filter_map(|layer| {
        if layer["kind"] == "tiled" {
            return None;
        }
        let id = layer["layer_id"].as_str().filter(|id| !id.is_empty())?;
        let blocks: Vec<_> = layer["blocks"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|b| b["block_id"].as_str().filter(|id| !id.is_empty()))
            .collect();
        let state = match &layer["state"] {
            Value::Null => State::Normal,
            v if v == "normal" => State::Normal,
            v if v == "minimized" => State::Minimized,
            _ => State::Other,
        };
        (!blocks.is_empty()).then_some(Layer { id, blocks, state })
    })
}

pub(crate) fn minimized_layers(window: &Value) -> impl Iterator<Item = Layer<'_>> {
    layers(window).filter(|l| l.state == State::Minimized)
}

/// Keeps Find's input until the restored layer actually owns terminal focus.
pub(crate) struct FindRestore {
    tab: Tab,
    layer: String,
    reply: Option<oneshot::Receiver<bool>>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum RestoreStatus {
    Waiting,
    Focused,
    Cancelled,
}

impl FindRestore {
    pub fn new(tab: Tab, layer: String, reply: oneshot::Receiver<bool>) -> Self {
        Self { tab, layer, reply: Some(reply) }
    }

    pub fn observe(&mut self, tab: Option<&Tab>, window: Option<&Value>) -> RestoreStatus {
        use oneshot::error::TryRecvError;
        if tab != Some(&self.tab) {
            return RestoreStatus::Cancelled;
        }
        let Some(window) = window else { return RestoreStatus::Cancelled };
        let Some(layer) = layers(window).find(|l| l.id == self.layer) else { return RestoreStatus::Cancelled };
        // The accepted view settles the handoff even if the RPC reply was delayed or lost.
        if layer.state == State::Normal
            && window["focused_block_id"].as_str().is_some_and(|block| layer.blocks.contains(&block))
        {
            return RestoreStatus::Focused;
        }
        if let Some(reply) = &mut self.reply {
            match reply.try_recv() {
                Ok(true) => self.reply = None,
                Ok(false) | Err(TryRecvError::Closed) => return RestoreStatus::Cancelled,
                Err(TryRecvError::Empty) => {}
            }
        }
        RestoreStatus::Waiting
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Lent {
    pub layer: String,
    pub block: String,
    // A press belongs to the window it saw, not a newer loan of the same layer.
    pub token: PresenterToken,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Target {
    Layer(String),
    Lent(Lent),
    Overflow,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Slot {
    pub target: Target,
    pub bounds: Bounds<Pixels>,
    pub hidden: usize,
}

fn is_left(corner: Corner) -> bool {
    matches!(corner, Corner::TopLeft | Corner::BottomLeft)
}

fn is_top(corner: Corner) -> bool {
    matches!(corner, Corner::TopLeft | Corner::TopRight)
}

pub(crate) fn shelf_layout(
    area: Bounds<Pixels>,
    corner: Corner,
    top_lane: f32,
    targets: impl ExactSizeIterator<Item = Target>,
) -> Vec<Slot> {
    const W: f32 = 175.0;
    const H: f32 = 30.0;
    const INSET: f32 = 8.0;
    const STEP: f32 = H + 6.0;
    // A column growing upward can use all the space up to the header lane.
    let top = if is_top(corner) { INSET + top_lane.max(0.0) } else { INSET.max(top_lane) };
    let w = (area.size.width.as_f32() - INSET * 2.0).min(W);
    let h = area.size.height.as_f32() - INSET - top;
    if w < 46.0 || h < H {
        return Vec::new();
    }
    let count = targets.len();
    let visible = (1 + ((h - H) / STEP).floor() as usize).min(count);
    let x = if is_left(corner) { area.origin.x + px(INSET) } else { area.right() - px(INSET + w) };
    targets
        .take(visible)
        .enumerate()
        .map(|(index, target)| {
            let hidden = if index + 1 == visible && visible < count { count - index } else { 0 };
            let dy = px(index as f32 * STEP);
            let y = if is_top(corner) { area.origin.y + px(top) + dy } else { area.bottom() - px(H + INSET) - dy };
            Slot {
                target: if hidden == 0 { target } else { Target::Overflow },
                bounds: Bounds { origin: point(x, y), size: size(px(w), px(H)) },
                hidden,
            }
        })
        .collect()
}

pub(crate) struct Press {
    pub tab: Tab,
    pub target: Target,
    bounds: Bounds<Pixels>,
    grab: Point<Pixels>,
    original: Corner,
    crossed: bool,
    pub preview: Option<Corner>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Release {
    Activate(Target),
    Move(Corner),
    Cancel,
}

impl Press {
    pub fn new(tab: Tab, slot: &Slot, grab: Point<Pixels>, original: Corner) -> Self {
        Self { tab, target: slot.target.clone(), bounds: slot.bounds, grab, original, crossed: false, preview: None }
    }

    pub fn original(&self) -> Corner {
        self.original
    }

    pub fn moved(&mut self, at: Point<Pixels>, area: Bounds<Pixels>) {
        let d = at - self.grab;
        self.crossed |= d.x.as_f32().hypot(d.y.as_f32()) >= 4.0;
        let center = area.center();
        let left = at.x < center.x || (at.x == center.x && is_left(self.original));
        let top = at.y < center.y || (at.y == center.y && is_top(self.original));
        self.preview = (self.crossed && self.target != Target::Overflow).then_some(match (top, left) {
            (true, true) => Corner::TopLeft,
            (true, false) => Corner::TopRight,
            (false, true) => Corner::BottomLeft,
            (false, false) => Corner::BottomRight,
        });
    }

    pub fn release(mut self, at: Point<Pixels>, area: Bounds<Pixels>, current: Option<&Slot>, valid: bool) -> Release {
        if !valid || !area.contains(&at) {
            return Release::Cancel;
        }
        self.moved(at, area);
        if self.crossed {
            return self.preview.map_or(Release::Cancel, Release::Move);
        }
        if self.bounds.contains(&at) && current.is_some_and(|s| s.target == self.target && s.bounds.contains(&at)) {
            Release::Activate(self.target)
        } else {
            Release::Cancel
        }
    }
}

/// A normal layer has an endpoint only if it was actually painted or has a
/// place to return to. A minimized one can exist without a visible shelf slot.
#[derive(Clone, Copy)]
pub(crate) struct Endpoint {
    state: State,
    pub bounds: Option<Bounds<Pixels>>,
}

pub(crate) struct Endpoints {
    pub tab: Tab,
    pub area: Bounds<Pixels>,
    pub corner: Corner,
    pub top_lane: f32,
    pub hidden: bool,
    by_layer: HashMap<String, Endpoint>,
}

impl Endpoints {
    pub fn new(tab: Tab, area: Bounds<Pixels>, corner: Corner, top_lane: f32, hidden: bool, window: &Value) -> Self {
        Self {
            tab,
            area,
            corner,
            top_lane,
            hidden,
            by_layer: layers(window).map(|l| (l.id.to_owned(), Endpoint { state: l.state, bounds: None })).collect(),
        }
    }

    pub fn omit_lent(&mut self, lent: &HashSet<&str>) {
        if !lent.is_empty() {
            self.by_layer.retain(|id, _| !lent.contains(id.as_str()));
        }
    }

    pub fn bounds(&mut self, id: &str, bounds: Option<Bounds<Pixels>>) {
        if let Some(endpoint) = self.by_layer.get_mut(id) {
            endpoint.bounds = bounds.filter(|r| r.size.width > px(0.0) && r.size.height > px(0.0));
        }
    }

    fn same_geometry(&self, other: &Self) -> bool {
        self.tab == other.tab
            && self.area == other.area
            && self.corner == other.corner
            && self.top_lane == other.top_lane
            && !self.hidden
            && !other.hidden
    }
}

const TRAVEL: Feel = Feel::Span(0.20);
const REVEAL: Feel = Feel::Span(0.045);

struct Morph {
    layer: String,
    destination: Endpoint,
    travel: BoundsSpring,
    progress: Spring,
    reveal: Spring,
}

#[derive(Clone, Debug)]
pub(crate) struct Silhouette {
    pub layer: String,
    pub bounds: Bounds<Pixels>,
    pub opacity: f32,
}

impl Morph {
    fn new(layer: String, from: Bounds<Pixels>, destination: Endpoint, to: Bounds<Pixels>) -> Self {
        let mut travel = BoundsSpring::new(from, TRAVEL);
        travel.set(to);
        let mut progress = Spring::new(0.0, TRAVEL);
        progress.set(1.0);
        Self { layer, destination, travel, progress, reveal: Spring::new(1.0, REVEAL) }
    }
}

#[derive(Default)]
pub(crate) struct FloatShelf {
    focused: HashMap<TabKey, HashMap<String, String>>,
    accepted_tab: Option<Tab>,
    last: Option<Endpoints>,
    morphs: Vec<Morph>,
    silhouettes: Vec<Silhouette>,
    slots: Vec<Slot>,
    lent_hover: Option<(PresenterToken, Instant)>,
}

impl FloatShelf {
    pub fn take_presentation(&mut self) -> Self {
        Self { focused: std::mem::take(&mut self.focused), ..Self::default() }
    }

    pub fn accept_tab(&mut self, tab: Option<Tab>) {
        if self.accepted_tab != tab {
            self.last = None;
            self.morphs.clear();
            self.silhouettes.clear();
            self.slots.clear();
            self.lent_hover = None;
            self.accepted_tab = tab;
        }
    }

    pub fn accepted_tab(&self) -> Option<&Tab> {
        self.accepted_tab.as_ref()
    }

    pub fn note_focus(&mut self, tab: &Tab, window: &Value) {
        let remembered = self.focused.entry(tab.key.clone()).or_default();
        remembered.retain(|id, _| layers(window).any(|l| l.id == id));
        if let Some(focus) = window["focused_block_id"].as_str()
            && let Some(layer) = layers(window).find(|l| l.state == State::Normal && l.blocks.contains(&focus))
        {
            remembered.insert(layer.id.to_owned(), focus.to_owned());
        }
        if remembered.is_empty() {
            self.focused.remove(&tab.key);
        }
    }

    pub fn representative<'a>(&self, tab: &Tab, layer: &Layer<'a>) -> &'a str {
        let last = self.focused.get(&tab.key).and_then(|m| m.get(layer.id));
        layer.representative(last.map(String::as_str))
    }

    /// Observe accepted states against the last painted frame, not against
    /// mutations in flight. Returns restored layers whose grids must start at
    /// their server rectangles, even if either animation endpoint is missing.
    pub fn layout(&mut self, next: Option<Endpoints>, slots: Vec<Slot>, style: Style, now: Instant) -> Vec<String> {
        let mut restored = Vec::new();
        if let (Some(last), Some(next)) = (&self.last, &next)
            && last.tab == next.tab
        {
            let animates = style != Style::Off && last.same_geometry(next);
            let interrupted: Vec<_> = self.morphs.iter().map(|m| m.layer.clone()).collect();
            self.morphs.retain(|m| {
                animates
                    && next
                        .by_layer
                        .get(&m.layer)
                        .is_some_and(|e| e.state == m.destination.state && e.bounds == m.destination.bounds)
            });
            for (id, to) in &next.by_layer {
                let Some(from) = last.by_layer.get(id) else { continue };
                match (from.state, to.state) {
                    (State::Minimized, State::Normal) => restored.push(id.clone()),
                    (State::Normal, State::Minimized) => {}
                    _ => continue,
                }
                if animates
                    && !interrupted.contains(id)
                    && let (Some(start), Some(end)) = (from.bounds, to.bounds)
                {
                    self.morphs.push(Morph::new(id.clone(), start, *to, end));
                }
            }
        } else {
            self.morphs.clear();
        }
        self.last = next;
        self.silhouettes.clear();
        self.morphs.retain_mut(|m| {
            let bounds = m.travel.step(style, now);
            let progress = m.progress.step(style, now).clamp(0.0, 1.0);
            let opacity = if m.destination.state == State::Minimized {
                if m.travel.settled() && m.progress.settled() {
                    return false;
                }
                1.0 - chip_reveal(progress)
            } else if m.travel.settled() && m.progress.settled() {
                // Reveal the real card in place, never a live grid stretched
                // along the travel path. It cannot receive hits during the fade.
                m.reveal.set(0.0);
                m.reveal.step(style, now)
            } else {
                1.0
            };
            if opacity <= 0.0 {
                return false;
            }
            self.silhouettes.push(Silhouette { layer: m.layer.clone(), bounds, opacity });
            true
        });
        self.slots = slots;
        restored
    }

    pub fn note_painted_float(&mut self, layer: &str, bounds: Bounds<Pixels>) {
        if let Some(frame) = self.last.as_mut() {
            frame.bounds(layer, Some(bounds));
        }
    }

    pub fn tab(&self) -> Option<&Tab> {
        self.last.as_ref().map(|frame| &frame.tab)
    }

    pub fn slots(&self) -> &[Slot] {
        &self.slots
    }

    pub fn update_lent_hover(&mut self, at: Option<Point<Pixels>>, now: Instant) -> bool {
        let token = match at.and_then(|at| self.hit(at)).map(|slot| &slot.target) {
            Some(Target::Lent(lent)) => Some(lent.token),
            _ => None,
        };
        if token == self.lent_hover.map(|(token, _)| token) {
            return false;
        }
        self.lent_hover = token.map(|token| (token, now));
        true
    }

    pub fn lent_tooltip(&self, at: Point<Pixels>) -> Option<(Bounds<Pixels>, Instant)> {
        let (token, since) = self.lent_hover?;
        let slot = self.hit(at)?;
        matches!(&slot.target, Target::Lent(lent) if lent.token == token).then_some((slot.bounds, since))
    }

    pub fn silhouettes(&self) -> &[Silhouette] {
        &self.silhouettes
    }

    pub fn animating(&self, id: &str) -> bool {
        self.morphs.iter().any(|m| m.layer == id)
    }

    pub fn hides_float(&self, id: &str) -> bool {
        self.morphs.iter().any(|m| m.layer == id && (!m.travel.settled() || !m.progress.settled()))
    }

    pub fn chip_opacity(&self, id: &str) -> f32 {
        self.morphs.iter().find(|m| m.layer == id).map_or(1.0, |m| chip_reveal(m.progress.value()))
    }

    pub fn covers(&self, slot: &Slot) -> bool {
        match &slot.target {
            Target::Layer(id) => self.chip_opacity(id) > 0.0,
            Target::Lent(_) | Target::Overflow => true,
        }
    }

    pub fn covers_point(&self, at: Point<Pixels>) -> bool {
        self.slots.iter().any(|slot| slot.bounds.contains(&at) && self.covers(slot))
    }

    pub fn morph_covers_point(&self, at: Point<Pixels>) -> bool {
        self.silhouettes.iter().any(|m| m.bounds.contains(&at))
    }

    pub fn occludes_point(&self, at: Point<Pixels>) -> bool {
        self.covers_point(at) || self.morph_covers_point(at)
    }

    pub fn hit(&self, at: Point<Pixels>) -> Option<&Slot> {
        self.slots
            .iter()
            .find(|s| !matches!(&s.target, Target::Layer(id) if self.animating(id)) && s.bounds.contains(&at))
    }
}

fn chip_reveal(progress: f32) -> f32 {
    ((progress - 0.975) / 0.025).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests;
