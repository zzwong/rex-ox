//! Presentation of a submitted drop, independent of hit-testing and request handling.

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use gpui_kit::{Bounds, Pixels, Point, point};
use rex_core::view::SessionView;
use serde_json::Value;

use super::protocol::Action;
use crate::motion::BoundsSpring;

#[derive(Default)]
pub(crate) struct Presentation {
    settle: Option<Settle>,
    pub(super) release_at: Option<Point<Pixels>>,
}

struct Settle {
    source: String,
    landing: Landing,
    revision: u64,
    submitted: Instant,
    arrived: bool,
}

enum Landing {
    Tiled { target: String, expected: Arrival },
    Transfer { origin: String, window: Option<String>, release: Option<Point<Pixels>> },
}

impl Presentation {
    pub(super) fn submitted(
        &mut self,
        source: String,
        target: String,
        action: Action,
        baseline: SessionView<'_>,
        now: Instant,
    ) {
        self.settle = tiled_layout(baseline, &source).and_then(|layout| {
            let expected = Arrival::new(layout, &source, &target, action)?;
            // An already-satisfied split may succeed without changing the layout.
            (!expected.matches(layout, &source, &target)).then_some(Settle {
                source,
                landing: Landing::Tiled { target, expected },
                revision: baseline.revision(),
                submitted: now,
                arrived: false,
            })
        });
    }

    pub(super) fn submitted_transfer(
        &mut self,
        source: String,
        origin: String,
        window: Option<String>,
        release: Option<Point<Pixels>>,
        revision: u64,
        now: Instant,
    ) {
        self.settle = Some(Settle {
            source,
            landing: Landing::Transfer { origin, window, release },
            revision,
            submitted: now,
            arrived: false,
        });
    }

    pub(crate) fn tab_changed(&mut self) {
        self.settle.take_if(|s| s.arrived || matches!(s.landing, Landing::Tiled { .. }));
    }

    pub(crate) fn entering_bounds(
        &self,
        block: &str,
        end: Bounds<Pixels>,
        area: Bounds<Pixels>,
    ) -> Option<Bounds<Pixels>> {
        let settle = self.settle.as_ref().filter(|s| s.arrived && s.source == block)?;
        let Landing::Transfer { release: Some(at), .. } = settle.landing else { return None };
        let mut start = end;
        start.size.width *= 0.45;
        start.size.height *= 0.45;
        start.origin = point(
            (at.x - start.size.width / 2.0).clamp(area.left(), area.right() - start.size.width),
            (at.y - start.size.height / 2.0).clamp(area.top(), area.bottom() - start.size.height),
        );
        Some(start)
    }

    pub(crate) fn new_tab_landing<'a>(&self, view: SessionView<'a>) -> Option<&'a str> {
        let settle = self.settle.as_ref()?;
        let Landing::Transfer { origin, window: None, .. } = &settle.landing else { return None };
        let tab = view.window_of(&settle.source)?;
        (view.revision() > settle.revision && tab.id() != Some(origin) && only_block(tab, &settle.source))
            .then(|| tab.id())
            .flatten()
    }

    pub(crate) fn suppress_exit(&mut self, view: SessionView<'_>, block: &str, stage: Option<&str>) -> bool {
        let Some(s) = self.settle.as_ref().filter(|s| s.source == block && view.revision() > s.revision) else {
            return false;
        };
        let Landing::Transfer { origin, window, release } = &s.landing else { return false };
        if stage != Some(origin)
            || !view
                .window_of(block)
                .is_some_and(|w| w.id() != Some(origin) && window.as_deref().is_none_or(|id| w.id() == Some(id)))
        {
            return false;
        }
        if release.is_none() {
            self.settle = None;
        }
        true
    }

    pub(super) fn rejected(&mut self, block: &str) {
        self.settle.take_if(|s| s.source == block);
    }

    pub(crate) fn observe(&mut self, view: SessionView<'_>, now: Instant) {
        // Discard a drop that did not produce the expected layout on time.
        self.settle.take_if(|s| !s.arrived && now.duration_since(s.submitted) >= Duration::from_secs(15));
        if let Some(s) = self.settle.as_mut().filter(|s| !s.arrived && view.revision() > s.revision) {
            s.arrived = match &s.landing {
                Landing::Transfer { origin, window, release } => {
                    release.is_some()
                        && view.active_window().is_some_and(|w| {
                            w.id() != Some(origin)
                                && window.as_deref().map_or_else(|| only_block(w, &s.source), |id| w.id() == Some(id))
                                && tiled_layout_in(w, &s.source).is_some()
                        })
                }
                Landing::Tiled { target, expected } => {
                    tiled_layout(view, &s.source).is_some_and(|layout| expected.matches(layout, &s.source, target))
                }
            };
        }
    }

    pub(crate) fn retire(&mut self, keep: impl FnOnce(&str) -> bool) {
        self.settle.take_if(|s| (matches!(s.landing, Landing::Tiled { .. }) || s.arrived) && !keep(&s.source));
    }

    pub(crate) fn settle_finished(&mut self, motion: &HashMap<String, BoundsSpring>) {
        self.settle.take_if(|s| s.arrived && motion.get(&s.source).is_none_or(BoundsSpring::settled));
    }

    pub(crate) fn raised(&self) -> Option<&str> {
        self.settle.as_ref().filter(|s| s.arrived).map(|s| s.source.as_str())
    }

    pub(crate) fn tiled_divider_hover_blocked(&mut self, at: Point<Pixels>) -> bool {
        // Don't light the old gutter on release. A fresh move can hover a
        // divider again once the dropped pane is no longer crossing it.
        self.release_at.take_if(|released| *released != at);
        self.release_at.is_some() || self.raised().is_some()
    }
}

#[cfg(test)]
mod tests;

pub(super) fn only_block(window: rex_core::view::Window<'_>, source: &str) -> bool {
    let mut blocks = window.blocks();
    blocks.next().and_then(|block| block.id()) == Some(source) && blocks.next().is_none()
}

fn tiled_layout<'a>(view: SessionView<'a>, source: &str) -> Option<&'a Value> {
    tiled_layout_in(view.active_window()?, source)
}

fn tiled_layout_in<'a>(w: rex_core::view::Window<'a>, source: &str) -> Option<&'a Value> {
    let layer = w.raw()["layers"].as_array()?.iter().find(|l| {
        l["kind"] == "tiled"
            && l["blocks"].as_array().is_some_and(|blocks| blocks.iter().any(|b| b["block_id"] == source))
    })?;
    layer.get("layout")
}

enum Arrival {
    Swap { source_slot: Vec<&'static str>, target_slot: Vec<&'static str> },
    Split { direction: &'static str, source_side: &'static str },
}

impl Arrival {
    fn new(layout: &Value, source: &str, target: &str, action: Action) -> Option<Self> {
        Some(match action {
            Action::Swap => Self::Swap { source_slot: slot(layout, source)?, target_slot: slot(layout, target)? },
            Action::Split { direction, side } => Self::Split { direction, source_side: side },
        })
    }

    fn matches(&self, layout: &Value, source: &str, target: &str) -> bool {
        match self {
            Self::Swap { source_slot, target_slot } => {
                block_in_slot(layout, source_slot) == Some(target) && block_in_slot(layout, target_slot) == Some(source)
            }
            Self::Split { direction, source_side } => contains_split(layout, direction, source_side, source, target),
        }
    }
}

fn slot(layout: &Value, block: &str) -> Option<Vec<&'static str>> {
    if layout["block_id"] == block {
        return Some(Vec::new());
    }
    let split = layout.get("split")?;
    ["before", "after"].into_iter().find_map(|side| {
        let mut path = slot(&split[side], block)?;
        path.push(side);
        Some(path)
    })
}

fn block_in_slot<'a>(layout: &'a Value, slot: &[&str]) -> Option<&'a str> {
    let node = slot.iter().rev().try_fold(layout, |node, side| node.get("split")?.get(*side))?;
    node["block_id"].as_str()
}

fn contains_split(layout: &Value, direction: &str, source_side: &str, source: &str, target: &str) -> bool {
    let Some(split) = layout.get("split") else { return false };
    let target_side = if source_side == "before" { "after" } else { "before" };
    (split["direction"] == direction
        && split["ratio"].as_f64() == Some(0.5)
        && split[source_side]["block_id"] == source
        && split[target_side]["block_id"] == target)
        || ["before", "after"]
            .into_iter()
            .any(|side| contains_split(&split[side], direction, source_side, source, target))
}
