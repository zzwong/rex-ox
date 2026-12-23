//! Places a window's panes in pixels. Panes sit apart with a gap between
//! them; dragging the gap resizes the split.

use std::collections::{HashMap, HashSet};

use gpui_kit::{Bounds, Pixels, point, px, size};
use rex_core::{
    session::PaneResize,
    view::{Window, first_leaf, last_leaf},
};

pub use rex_core::view::balance_splits as balance;
use serde_json::Value;

use crate::drag_resize::{Geometry, Preview, Target};

#[derive(Clone, Debug, PartialEq)]
pub struct Divider {
    pub layer: String,
    /// The gap between the two sides.
    pub bounds: Bounds<Pixels>,
    /// `horizontal` for a divider between left and right, as Rex names splits.
    pub direction: &'static str,
    /// The leaf nearest the divider on each side. The server resizes the
    /// innermost split with one on each side, which is this one.
    pub before: String,
    pub after: String,
    /// The split's extent along its axis: where it starts and its length.
    pub start: f32,
    pub len: f32,
    /// The split's ratio before rounding its divider to a pixel.
    pub ratio: f32,
}

impl Divider {
    /// The ratio that puts the divider's center at `pos`, keeping each side
    /// at least `min` pixels.
    pub fn ratio_at(&self, pos: f32, gap: f32, min: f32) -> f64 {
        let usable = (self.len - gap).max(1.0);
        let a = (pos - self.start - gap / 2.0).clamp(min.min(usable / 2.0), (usable - min).max(usable / 2.0));
        f64::from(a / usable)
    }

    pub fn is_vertical_line(&self) -> bool {
        self.direction == "horizontal"
    }

    pub fn resize(&self, ratio: f64) -> PaneResize<'_> {
        PaneResize { direction: self.direction, before: &self.before, after: &self.after, ratio }
    }

    pub fn target(&self) -> Target {
        Target::Split {
            layer: self.layer.clone(),
            direction: self.direction,
            before: self.before.clone(),
            after: self.after.clone(),
        }
    }

    pub(crate) fn has_target(&self, target: &Target) -> bool {
        matches!(target, Target::Split { layer, direction, before, after }
            if self.layer == *layer && self.direction == *direction && self.before == *before && self.after == *after)
    }

    fn parent_bounds(&self) -> Bounds<Pixels> {
        if self.is_vertical_line() {
            Bounds {
                origin: point(px(self.start), self.bounds.origin.y),
                size: size(px(self.len), self.bounds.size.height),
            }
        } else {
            Bounds {
                origin: point(self.bounds.origin.x, px(self.start)),
                size: size(self.bounds.size.width, px(self.len)),
            }
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Placement {
    /// Blocks in draw order, back to front.
    pub panes: Vec<(String, Bounds<Pixels>)>,
    pub dividers: Vec<Divider>,
    pub floats: Vec<Float>,
}

/// A floating layer: raised over the layout, moved and sized by hand.
#[derive(Clone, Debug, PartialEq)]
pub struct Float {
    pub layer: String,
    pub bounds: Bounds<Pixels>,
    /// The exact bounds used for placement, from the view or the local preview.
    pub wire_bounds: [f64; 4],
    pub blocks: Vec<String>,
}

impl Placement {
    pub fn float_of(&self, block: &str) -> Option<&Float> {
        self.floats.iter().find(|f| f.blocks.iter().any(|b| b == block))
    }

    /// Compares the inputs to placement, without the effects of the stage's new bounds.
    pub fn same_pane_geometry(&self, previous: &Self, block: &str) -> bool {
        let current_float = self.float_of(block);
        let previous_float = previous.float_of(block);
        fn float_geometry(float: &Float) -> (&str, [f64; 4]) {
            (float.layer.as_str(), float.wire_bounds)
        }
        if current_float.map(float_geometry) != previous_float.map(float_geometry) {
            return false;
        }
        fn splits<'a>(
            placement: &'a Placement,
            block: &str,
            float: Option<&'a Float>,
        ) -> impl Iterator<Item = (&'a str, &'static str, &'a str, &'a str, f32)> + use<'a> {
            let pane = placement.bounds_of(block);
            placement
                .dividers
                .iter()
                .filter(move |d| {
                    float.map_or_else(|| !placement.floats.iter().any(|f| f.layer == d.layer), |f| f.layer == d.layer)
                        && pane.is_some_and(|r| d.parent_bounds().contains(&r.center()))
                })
                .map(|d| (d.layer.as_str(), d.direction, d.before.as_str(), d.after.as_str(), d.ratio))
        }
        splits(self, block, current_float).eq(splits(previous, block, previous_float))
    }

    pub fn target_visible(&self, target: &Target) -> bool {
        match target {
            Target::Layer(layer) => self.floats.iter().any(|f| f.layer == *layer && !f.blocks.is_empty()),
            Target::Split { .. } => self.dividers.iter().any(|d| d.has_target(target)),
        }
    }

    pub fn target_affects_pane(&self, target: &Target, block: &str) -> bool {
        let pane_float = self.float_of(block);
        match target {
            Target::Layer(layer) => pane_float.is_some_and(|f| f.layer == *layer),
            Target::Split { layer, .. } => {
                let in_layer = match pane_float {
                    Some(f) => f.layer == *layer,
                    None => !self.floats.iter().any(|f| f.layer == *layer),
                };
                // In one layer, the split's parent rectangle covers just its descendants.
                in_layer
                    && self.bounds_of(block).is_some_and(|pane| {
                        self.dividers.iter().any(|d| d.has_target(target) && d.parent_bounds().contains(&pane.center()))
                    })
            }
        }
    }
}

impl Placement {
    /// The divider under `p`, with some slop around thin gaps.
    #[cfg(test)]
    pub fn divider_at(&self, p: gpui_kit::Point<Pixels>, slop: f32) -> Option<&Divider> {
        self.dividers.iter().find(|d| d.bounds.dilate(px(slop)).contains(&p))
    }

    pub fn bounds_of(&self, block: &str) -> Option<Bounds<Pixels>> {
        self.panes.iter().find(|(b, _)| b == block).map(|(_, r)| *r)
    }

    pub fn resize_pane(
        &self,
        block: &str,
        direction: &str,
        amount: f64,
        gap: f32,
        minimum: (f32, f32),
    ) -> Option<(&Divider, f64)> {
        let (across, toward_start) = match direction {
            "left" => (true, true),
            "right" => (true, false),
            "up" => (false, true),
            "down" => (false, false),
            _ => return None,
        };
        if self.float_of(block).is_some() {
            return None;
        }
        let axes = |r: Bounds<Pixels>| {
            let (x, y, w, h) = (r.origin.x, r.origin.y, r.size.width, r.size.height);
            if across { (x, x + w, y, y + h) } else { (y, y + h, x, x + w) }
        };
        let (start, end, cross_start, cross_end) = axes(self.bounds_of(block)?);
        let neighbors = self.dividers.iter().filter_map(|d| {
            if d.is_vertical_line() != across || self.float_of(&d.before).is_some() {
                return None;
            }
            let (a, b, cross_a, cross_b) = axes(d.bounds);
            // Nested splits may add the same fractional coordinates in different orders.
            let near = |offset: Pixels| offset.as_f32().abs() < 0.01;
            if cross_a >= cross_end || cross_b <= cross_start {
                return None;
            }
            let shares_start = near(b - start);
            (shares_start || near(a - end)).then_some((d, shares_start))
        });
        // Move the facing edge to grow the pane, falling back to the other edge to shrink it.
        let (d, _) = neighbors.min_by_key(|(_, shares_start)| *shares_start != toward_start)?;
        let usable = d.len - gap;
        if usable <= 0.0 {
            return None;
        }
        let min = if across { minimum.0 } else { minimum.1 };
        // Round for painting, not for a movement relative to the split's current ratio.
        let center = d.start + usable * d.ratio + gap / 2.0;
        let delta = (amount / 100.0 * f64::from(usable)) as f32;
        let pos = if toward_start { center - delta } else { center + delta };
        if pos == center {
            return None;
        }
        let ratio = d.ratio_at(pos, gap, min);
        let change = ratio - f64::from(d.ratio);
        // A pane already below the minimum can grow, but shrinking it must not move the divider backwards.
        (if toward_start { change < 0.0 } else { change > 0.0 }).then_some((d, ratio))
    }

    /// The panes a floating layer holds, the ones closing it closes.
    pub fn layer_blocks(&self, layer: &str) -> Vec<String> {
        self.floats.iter().find(|f| f.layer == layer).map(|f| f.blocks.clone()).unwrap_or_default()
    }
}

pub fn place_window(window: &Value, area: Bounds<Pixels>, gap: f32) -> Placement {
    place_window_with_previews(window, area, gap, &HashMap::new())
}

pub fn place_window_with_previews(
    window: &Value,
    area: Bounds<Pixels>,
    gap: f32,
    previews: &HashMap<Target, Preview>,
) -> Placement {
    place_stage_tab(Window::of(window), area, gap, previews, &HashSet::new(), None)
}

pub(crate) fn place_stage_tab(
    view: Window<'_>,
    area: Bounds<Pixels>,
    gap: f32,
    previews: &HashMap<Target, Preview>,
    lent: &HashSet<&str>,
    held_float: Option<(&str, [f64; 4])>,
) -> Placement {
    // Zooming a lent block over its tab retires its loan.
    if let Some(z) = view.fullscreen_zoomed_block_id() {
        let mut p = Placement::default();
        p.panes.push((z.to_owned(), area));
        return p;
    }
    place_layers(view.raw(), area, gap, view.tiled_zoomed_block_id(), previews, lent, held_float)
}

pub(crate) fn place_stage_layer(
    layer: &str,
    node: &Value,
    area: Bounds<Pixels>,
    gap: f32,
    previews: &HashMap<Target, Preview>,
) -> Placement {
    let mut placement = Placement::default();
    place_node(node, area, gap, layer, previews, &mut placement);
    placement
}

/// Places every non-minimized layer in `window`, ignoring any active zoom.
pub fn place_window_unzoomed(window: &Value, area: Bounds<Pixels>, gap: f32) -> Placement {
    place_layers(window, area, gap, None, &HashMap::new(), &HashSet::new(), None)
}

fn place_layers(
    window: &Value,
    area: Bounds<Pixels>,
    gap: f32,
    tiled_zoom: Option<&str>,
    previews: &HashMap<Target, Preview>,
    lent: &HashSet<&str>,
    held_float: Option<(&str, [f64; 4])>,
) -> Placement {
    let mut p = Placement::default();
    let Some(layers) = window["layers"].as_array() else { return p };
    for layer in layers {
        let id = layer["layer_id"].as_str().unwrap_or_default();
        if layer["state"] == "minimized" || lent.contains(id) {
            continue;
        }
        if layer["kind"] == "tiled" {
            if let Some(z) = tiled_zoom {
                p.panes.push((z.to_owned(), area));
            } else {
                place_node(&layer["layout"], area, gap, id, previews, &mut p);
            }
            continue;
        }
        // Anything that isn't tiled floats, per the API's guidance for kinds
        // a client doesn't know.
        let preview = held_float
            .filter(|(layer, _)| *layer == id)
            .map(|(_, bounds)| Geometry::BoundsFractions(bounds))
            .or_else(|| previews.get(&Target::Layer(id.to_owned())).map(|p| p.geometry));
        let wire_bounds = match preview {
            Some(Geometry::BoundsFractions(bounds)) => bounds,
            _ => {
                let Some(bounds) = layer["bounds"].as_array() else { continue };
                let Ok(bounds) = bounds.iter().filter_map(Value::as_f64).collect::<Vec<_>>().try_into() else {
                    continue;
                };
                bounds
            }
        };
        let b = wire_bounds.map(|v| v as f32);
        let (w, h) = (area.size.width.as_f32(), area.size.height.as_f32());
        let outer = Bounds {
            origin: area.origin + point(px(b[0] * w), px(b[1] * h)),
            size: size(px((b[2] * w).max(80.0)), px((b[3] * h).max(60.0))),
        }
        .intersect(&area);
        let before = p.panes.len();
        place_node(&layer["layout"], outer, gap, id, previews, &mut p);
        p.floats.push(Float {
            layer: id.to_owned(),
            bounds: outer,
            wire_bounds,
            blocks: p.panes[before..].iter().map(|(b, _)| b.clone()).collect(),
        });
    }
    p
}

fn place_node(
    node: &Value,
    r: Bounds<Pixels>,
    gap: f32,
    layer: &str,
    previews: &HashMap<Target, Preview>,
    p: &mut Placement,
) {
    if r.size.width <= px(0.0) || r.size.height <= px(0.0) || node.is_null() {
        return;
    }
    if let Some(id) = node["block_id"].as_str() {
        p.panes.push((id.to_owned(), r));
        return;
    }
    let split = &node["split"];
    if split.is_null() {
        return;
    }
    // Unknown directions are drawn as horizontal, as the API asks.
    let vertical = split["direction"] == "vertical";
    let direction = if vertical { "vertical" } else { "horizontal" };
    let target = last_leaf(&split["before"]).zip(first_leaf(&split["after"])).map(|(before, after)| Target::Split {
        layer: layer.to_owned(),
        direction,
        before: before.to_owned(),
        after: after.to_owned(),
    });
    let preview = target.as_ref().and_then(|target| previews.get(target));
    let ratio = match preview.map(|p| p.geometry) {
        Some(Geometry::Ratio(ratio)) => ratio,
        _ => split["ratio"].as_f64().unwrap_or(0.5),
    }
    .clamp(0.0, 1.0) as f32;
    let (start, len) = if vertical {
        (r.origin.y.as_f32(), r.size.height.as_f32())
    } else {
        (r.origin.x.as_f32(), r.size.width.as_f32())
    };
    let usable = (len - gap).max(0.0);
    let a = (usable * ratio).round();
    let b = usable - a;
    let (first, gap_bounds, second) = if vertical {
        (
            Bounds { size: size(r.size.width, px(a)), ..r },
            Bounds { origin: point(r.origin.x, px(start + a)), size: size(r.size.width, px(gap)) },
            Bounds { origin: point(r.origin.x, px(start + a + gap)), size: size(r.size.width, px(b)) },
        )
    } else {
        (
            Bounds { size: size(px(a), r.size.height), ..r },
            Bounds { origin: point(px(start + a), r.origin.y), size: size(px(gap), r.size.height) },
            Bounds { origin: point(px(start + a + gap), r.origin.y), size: size(px(b), r.size.height) },
        )
    };
    place_node(&split["before"], first, gap, layer, previews, p);
    if let Some(Target::Split { layer, direction, before, after }) = target {
        p.dividers.push(Divider { layer, bounds: gap_bounds, direction, before, after, start, len, ratio });
    }
    place_node(&split["after"], second, gap, layer, previews, p);
}

/// The tiled pane nearest `block` on `side` (left, right, up or down) that
/// shares part of the edge facing it.
pub fn neighbor(p: &Placement, block: &str, side: &str) -> Option<String> {
    let from = p.bounds_of(block)?;
    let span = |r: Bounds<Pixels>| {
        let (x, y, w, h) = (r.origin.x.as_f32(), r.origin.y.as_f32(), r.size.width.as_f32(), r.size.height.as_f32());
        (x, y, x + w, y + h)
    };
    let (l, t, r, b) = span(from);
    p.panes
        .iter()
        .filter(|(id, _)| id != block && p.float_of(id).is_none())
        .filter_map(|(id, bounds)| {
            let (l2, t2, r2, b2) = span(*bounds);
            let (gap, overlap) = match side {
                "left" => (l - r2, t2 < b && b2 > t),
                "right" => (l2 - r, t2 < b && b2 > t),
                "up" => (t - b2, l2 < r && r2 > l),
                _ => (t2 - b, l2 < r && r2 > l),
            };
            // Gaps between panes are a few pixels; a pane behind this one
            // is on no side of it.
            (overlap && gap > -1.0).then_some((gap, id))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, id)| id.clone())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
        Bounds { origin: point(px(x), px(y)), size: size(px(w), px(h)) }
    }

    fn divider(
        direction: &'static str,
        before: &str,
        after: &str,
        bounds: Bounds<Pixels>,
        start: f32,
        len: f32,
    ) -> Divider {
        let at = if direction == "horizontal" { bounds.origin.x } else { bounds.origin.y };
        let ratio = (at.as_f32() - start) / (len - GAP);
        Divider {
            layer: "tiled".into(),
            direction,
            before: before.into(),
            after: after.into(),
            bounds,
            start,
            len,
            ratio,
        }
    }

    const GAP: f32 = 6.0;
    const MINIMUM: (f32, f32) = (60.0, 48.0);

    fn assert_resize(p: &Placement, block: &str, direction: &str, amount: f64, divider: &Divider, expected_ratio: f64) {
        let (d, ratio) = p.resize_pane(block, direction, amount, GAP, MINIMUM).unwrap();
        assert_eq!(d, divider);
        assert!((ratio - expected_ratio).abs() < 1e-6, "{direction}: {ratio} != {expected_ratio}");
    }

    #[test]
    fn resize_moves_the_only_divider_in_either_direction_by_a_percentage_of_its_split() {
        let p = Placement {
            panes: vec![("a".into(), rect(10.0, 20.0, 200.0, 400.0)), ("b".into(), rect(216.0, 20.0, 200.0, 400.0))],
            dividers: vec![divider("horizontal", "a", "b", rect(210.0, 20.0, GAP, 400.0), 10.0, 406.0)],
            ..Placement::default()
        };
        assert_resize(&p, "a", "right", 5.0, &p.dividers[0], 0.55);
        assert_resize(&p, "a", "left", 5.0, &p.dividers[0], 0.45);
        assert_resize(&p, "a", "right", 2.5, &p.dividers[0], 0.525);
        assert_eq!(p.resize_pane("a", "up", 5.0, GAP, MINIMUM), None);
    }

    #[test]
    fn resize_prefers_the_facing_edge_of_the_middle_column() {
        let p = Placement {
            panes: vec![
                ("a".into(), rect(10.0, 20.0, 200.0, 400.0)),
                ("b".into(), rect(216.0, 20.0, 200.0, 400.0)),
                ("c".into(), rect(422.0, 20.0, 200.0, 400.0)),
            ],
            dividers: vec![
                divider("horizontal", "a", "b", rect(210.0, 20.0, GAP, 400.0), 10.0, 612.0),
                divider("horizontal", "b", "c", rect(416.0, 20.0, GAP, 400.0), 216.0, 406.0),
            ],
            ..Placement::default()
        };
        assert_resize(&p, "b", "left", 5.0, &p.dividers[0], 200.0 / 606.0 - 0.05);
        assert_resize(&p, "b", "right", 5.0, &p.dividers[1], 0.55);
    }

    #[test]
    fn resize_finds_nested_dividers_by_geometry_not_by_their_server_leaf_ids() {
        let p = Placement {
            panes: vec![
                ("a".into(), rect(0.0, 0.0, 200.0, 406.0)),
                ("b".into(), rect(206.0, 0.0, 200.0, 200.0)),
                ("c".into(), rect(206.0, 206.0, 200.0, 200.0)),
            ],
            dividers: vec![
                divider("horizontal", "a", "b", rect(200.0, 0.0, GAP, 406.0), 0.0, 406.0),
                divider("vertical", "b", "c", rect(206.0, 200.0, 200.0, GAP), 0.0, 406.0),
            ],
            ..Placement::default()
        };
        assert_resize(&p, "c", "up", 5.0, &p.dividers[1], 0.45);
        assert_resize(&p, "c", "left", 5.0, &p.dividers[0], 0.45);
    }

    #[test]
    fn resize_ignores_single_floating_and_zoomed_panes() {
        let mut p = Placement { panes: vec![("a".into(), area())], ..Placement::default() };
        assert_eq!(p.resize_pane("a", "left", 5.0, GAP, MINIMUM), None);

        let f = rect(90.0, 20.0, 200.0, 200.0);
        p.panes.push(("f".into(), rect(90.0, 20.0, 114.0, 200.0)));
        p.panes.push(("g".into(), rect(210.0, 20.0, 80.0, 200.0)));
        p.floats.push(Float {
            layer: "L".into(),
            bounds: f,
            wire_bounds: [0.0; 4],
            blocks: vec!["f".into(), "g".into()],
        });
        p.dividers.push(divider("horizontal", "f", "g", rect(204.0, 20.0, GAP, 200.0), 90.0, 200.0));
        assert_eq!(p.resize_pane("f", "right", 5.0, GAP, MINIMUM), None);
        p.panes[0].1 = rect(10.0, 20.0, 194.0, 400.0);
        assert_eq!(p.resize_pane("a", "right", 5.0, GAP, MINIMUM), None);

        let w = json!({"tiled_zoomed_block_id": "a", "layers": [
            {"kind": "tiled", "layout": {"split": {"direction": "horizontal", "ratio": 0.5,
                "before": {"block_id": "a"}, "after": {"block_id": "b"}}}}
        ]});
        let normal = place_window_unzoomed(&w, area(), GAP);
        assert!(normal.resize_pane("a", "right", 5.0, GAP, MINIMUM).is_some());
        let zoomed = place_window(&w, area(), GAP);
        assert_eq!(zoomed.resize_pane("a", "right", 5.0, GAP, MINIMUM), None);
    }

    #[test]
    fn resize_clamps_at_the_drag_minimum_and_does_not_push_a_divider_already_there() {
        let mut p = Placement {
            panes: vec![("a".into(), rect(0.0, 0.0, 70.0, 400.0)), ("b".into(), rect(76.0, 0.0, 330.0, 400.0))],
            dividers: vec![divider("horizontal", "a", "b", rect(70.0, 0.0, GAP, 400.0), 0.0, 406.0)],
            ..Placement::default()
        };
        assert_resize(&p, "a", "left", 5.0, &p.dividers[0], 0.15);
        p.panes[0].1.size.width = px(60.0);
        p.panes[1].1 = rect(66.0, 0.0, 340.0, 400.0);
        p.dividers[0].bounds.origin.x = px(60.0);
        p.dividers[0].ratio = 0.15;
        assert_eq!(p.resize_pane("a", "left", 5.0, GAP, MINIMUM), None);
        assert_resize(&p, "a", "right", 5.0, &p.dividers[0], 0.20);
    }

    #[test]
    fn resize_does_not_resend_a_fractional_minimum_rounded_in_placement() {
        let min = (60.75, 48.0);
        let mut w = json!({"layers": [{"kind": "tiled", "layout": {"split": {
            "direction": "horizontal", "ratio": f64::from(min.0 / 400.0),
            "before": {"block_id": "a"}, "after": {"block_id": "b"}
        }}}]});
        let area = rect(0.0, 0.0, 406.0, 400.0);
        let p = place_window(&w, area, GAP);
        assert_eq!(p.bounds_of("a").unwrap().size.width, px(61.0));
        assert_eq!(p.resize_pane("a", "left", 5.0, GAP, min), None);

        w["layers"][0]["layout"]["split"]["ratio"] = json!(0.10);
        let p = place_window(&w, area, GAP);
        assert_eq!(p.resize_pane("a", "left", 5.0, GAP, min), None);
        let (_, ratio) = p.resize_pane("a", "right", 5.0, GAP, min).unwrap();
        assert_eq!(ratio, f64::from(min.0 / 400.0));
    }

    #[test]
    fn a_subpixel_resize_uses_the_unrounded_split_position() {
        let w = json!({"layers": [{"kind": "tiled", "layout": {"split": {
            "direction": "horizontal", "ratio": 0.501,
            "before": {"block_id": "a"}, "after": {"block_id": "b"}
        }}}]});
        let area = rect(0.0, 0.0, 406.0, 400.0);
        let p = place_window(&w, area, GAP);
        assert_eq!(p.bounds_of("a").unwrap().size.width, px(200.0));
        assert_resize(&p, "a", "right", 0.05, &p.dividers[0], 0.5015);
    }

    #[test]
    fn balancing_gives_each_pane_in_a_run_an_equal_share() {
        // a | (b | c), with d under all three: thirds across, halves down.
        let layout = json!({"split": {"direction": "vertical", "ratio": 0.8,
            "before": {"split": {"direction": "horizontal", "ratio": 0.7,
                "before": {"block_id": "a"},
                "after": {"split": {"direction": "horizontal", "ratio": 0.2,
                    "before": {"block_id": "b"}, "after": {"block_id": "c"}}}}},
            "after": {"block_id": "d"}}});
        let calls: Vec<_> = balance(&layout).into_iter().map(|s| (s.direction, s.before, s.after, s.ratio)).collect();
        assert_eq!(calls.len(), 3);
        assert_eq!(calls[0], ("vertical", "c", "d", 0.5));
        let (dir, before, after, ratio) = &calls[1];
        assert_eq!((*dir, *before, *after), ("horizontal", "a", "b"));
        assert!((ratio - 1.0 / 3.0).abs() < 1e-9);
        assert_eq!(calls[2], ("horizontal", "b", "c", 0.5));
        assert!(balance(&json!({"block_id": "a"})).is_empty());
    }

    #[test]
    fn the_neighbor_is_the_nearest_tiled_pane_sharing_an_edge() {
        // a | b over c, which spans both; f floats over a.
        let w = json!({"layers": [
            {"kind": "tiled", "layout": {"split": {"direction": "vertical", "ratio": 0.5,
                "before": {"split": {"direction": "horizontal", "ratio": 0.5,
                    "before": {"block_id": "a"}, "after": {"block_id": "b"}}},
                "after": {"block_id": "c"}}}},
            {"kind": "floating", "layer_id": "L", "bounds": [0.0, 0.0, 0.2, 0.2], "layout": {"block_id": "f"}},
        ]});
        let p = place_window(&w, area(), 6.0);
        assert_eq!(neighbor(&p, "a", "right").as_deref(), Some("b"));
        assert_eq!(neighbor(&p, "b", "left").as_deref(), Some("a"));
        assert_eq!(neighbor(&p, "b", "down").as_deref(), Some("c"));
        assert_eq!(neighbor(&p, "c", "up").as_deref(), Some("a"));
        assert_eq!(neighbor(&p, "a", "left"), None);
        assert_eq!(neighbor(&p, "a", "up"), None);
    }

    #[test]
    fn keyboard_resize_keeps_leaf_order_from_the_after_side_of_nested_splits() {
        let view: Value = serde_json::from_str(include_str!("../../test_support/pane-resize.json")).unwrap();
        let window = &view["windows"][0];
        let placement = place_window(window, area(), GAP);
        let focus = window["focused_block_id"].as_str().unwrap();
        for (key, direction, before, after) in [("left", "horizontal", "a", "b"), ("up", "vertical", "b", "c")] {
            let (divider, ratio) = placement.resize_pane(focus, key, 5.0, GAP, MINIMUM).unwrap();
            assert!((ratio - 0.45).abs() < 1e-6);
            assert_eq!(
                divider.resize(ratio).payload(view["session_id"].as_str().unwrap()),
                json!({
                    "session_id": "s", "direction": direction, "before_block_id": before,
                    "after_block_id": after, "ratio": ratio
                })
            );
        }
    }

    fn area() -> Bounds<Pixels> {
        Bounds { origin: point(px(10.0), px(20.0)), size: size(px(1006.0), px(600.0)) }
    }

    #[test]
    fn a_horizontal_split_leaves_a_gap_between_panes() {
        let w = json!({"layers": [{"kind": "tiled", "layout": {"split": {
            "direction": "horizontal", "ratio": 0.5,
            "before": {"block_id": "a"}, "after": {"block_id": "b"}}}}]});
        let p = place_window(&w, area(), 6.0);
        let (a, b) = (p.bounds_of("a").unwrap(), p.bounds_of("b").unwrap());
        assert_eq!(a.size.width, px(500.0));
        assert_eq!(b.origin.x, px(10.0 + 500.0 + 6.0));
        assert_eq!(b.size.width, px(500.0));
        let d = &p.dividers[0];
        assert!(d.is_vertical_line());
        assert_eq!((d.before.as_str(), d.after.as_str()), ("a", "b"));
        assert_eq!(p.divider_at(point(px(513.0), px(100.0)), 2.0), Some(d));
        assert!((d.ratio_at(10.0 + 250.0 + 3.0, 6.0, 40.0) - 0.25).abs() < 1e-6);
    }

    #[test]
    fn nested_splits_name_the_leaves_beside_each_divider() {
        let w = json!({"layers": [{"kind": "tiled", "layout": {"split": {
            "direction": "vertical", "ratio": 0.5,
            "before": {"split": {"direction": "horizontal", "ratio": 0.5,
                "before": {"block_id": "a"}, "after": {"block_id": "b"}}},
            "after": {"block_id": "c"}}}}]});
        let p = place_window(&w, area(), 6.0);
        assert_eq!(p.panes.len(), 3);
        let outer = p.dividers.iter().find(|d| d.direction == "vertical").unwrap();
        assert_eq!((outer.before.as_str(), outer.after.as_str()), ("b", "c"));
    }

    fn nested_float() -> Value {
        json!({"layers": [
            {"layer_id": "tile", "kind": "tiled", "layout": {"split": {"direction": "horizontal", "ratio": 0.5,
                "before": {"block_id": "t1"}, "after": {"block_id": "t2"}}}},
            {"layer_id": "float", "kind": "floating", "bounds": [0.1, 0.1, 0.6, 0.8],
             "layout": {"split": {"direction": "horizontal", "ratio": 0.5,
                "before": {"split": {"direction": "vertical", "ratio": 0.5,
                    "before": {"split": {"direction": "horizontal", "ratio": 0.5,
                        "before": {"block_id": "x"}, "after": {"block_id": "y"}}},
                    "after": {"block_id": "z"}}},
                "after": {"block_id": "q"}}}},
            {"layer_id": "overlap", "kind": "floating", "bounds": [0.1, 0.1, 0.2, 0.2], "layout": {"block_id": "u"}},
        ]})
    }

    #[test]
    fn a_nested_split_preview_places_descendants_and_its_hit_target_together() {
        let window = nested_float();
        let area = rect(10.0, 20.0, 1000.0, 600.0);
        let canonical = place_window(&window, area, GAP);
        let divider = canonical.dividers.iter().find(|d| d.layer == "float" && d.direction == "vertical").unwrap();
        let target = divider.target();
        assert_eq!((&*divider.before, &*divider.after), ("y", "z"));
        assert!(canonical.target_visible(&target));
        for block in ["x", "y", "z"] {
            assert!(canonical.target_affects_pane(&target, block));
        }
        for block in ["q", "t1", "t2", "u", "missing"] {
            assert!(!canonical.target_affects_pane(&target, block));
        }
        let wrong_scope =
            Target::Split { layer: "tile".into(), direction: "vertical", before: "y".into(), after: "z".into() };
        assert!(!canonical.target_visible(&wrong_scope));
        let previews = HashMap::from([
            (target.clone(), Preview::new(crate::drag_resize::Gesture::new(), Geometry::Ratio(0.25))),
            (wrong_scope, Preview::new(crate::drag_resize::Gesture::new(), Geometry::Ratio(0.75))),
        ]);
        let shown = place_window_with_previews(&window, area, GAP, &previews);
        assert_eq!(shown.bounds_of("x"), Some(rect(110.0, 80.0, 146.0, 119.0)));
        assert_eq!(shown.bounds_of("y"), Some(rect(262.0, 80.0, 145.0, 119.0)));
        assert_eq!(shown.bounds_of("z"), Some(rect(110.0, 205.0, 297.0, 355.0)));
        assert_eq!(shown.bounds_of("q"), canonical.bounds_of("q"));
        assert_eq!(shown.bounds_of("u"), canonical.bounds_of("u"));
        assert_eq!(shown.floats, canonical.floats);
        let old_hit = divider.bounds.center();
        assert!(shown.divider_at(old_hit, 0.0).is_none());
        let hit = shown.divider_at(point(px(220.0), px(202.0)), 0.0).unwrap();
        assert_eq!(hit.target(), target);
        assert_eq!(hit.bounds, rect(110.0, 199.0, 297.0, 6.0));
    }

    #[test]
    fn split_float_previews_keep_the_frame_and_gaps_in_sync_across_stale_views() {
        use crate::drag_resize::Gesture;

        let mut window = nested_float();
        let area = rect(10.0, 20.0, 1000.0, 600.0);
        let canonical = place_window(&window, area, GAP);
        let layer = Target::Layer("float".into());
        let split =
            canonical.dividers.iter().find(|d| d.layer == "float" && d.direction == "vertical").unwrap().target();
        let gesture = Gesture::new();
        let wire_bounds = [0.2000000001, 0.2000000002, 0.7000000003, 0.5000000004];
        let mut float_preview = Preview::new(gesture.clone(), Geometry::BoundsFractions(wire_bounds));
        float_preview.submitted(1, 1);
        let mut split_preview = Preview::new(Gesture::new(), Geometry::Ratio(0.25));
        split_preview.submitted(1, 2);
        split_preview.released = true;
        let mut previews = HashMap::from([(layer.clone(), float_preview), (split.clone(), split_preview)]);
        let shown = place_window_with_previews(&window, area, GAP, &previews);
        let float = shown.float_of("z").unwrap();
        assert_eq!(float.bounds, rect(210.0, 140.0, 700.0, 300.0));
        assert_eq!(float.wire_bounds, wire_bounds);
        assert_eq!(shown.bounds_of("x"), Some(rect(210.0, 140.0, 171.0, 74.0)));
        assert_eq!(shown.bounds_of("z"), Some(rect(210.0, 220.0, 347.0, 220.0)));
        assert_eq!(shown.bounds_of("q"), Some(rect(563.0, 140.0, 347.0, 300.0)));
        assert!(shown.target_affects_pane(&layer, "q"));
        assert!(!shown.target_affects_pane(&layer, "u"));
        assert_eq!(shown.divider_at(point(px(560.0), px(350.0)), 0.0).unwrap().before, "z");
        assert_eq!(shown.divider_at(point(px(250.0), px(217.0)), 0.0).unwrap().target(), split);

        let float_preview = previews.get_mut(&layer).unwrap();
        float_preview.released = true;
        assert!(float_preview.acknowledge(&gesture, 1, 8));
        assert!(!float_preview.ready(7));
        window["layers"][1]["bounds"] = json!([0.15, 0.15, 0.65, 0.6]);
        assert_eq!(place_window_with_previews(&window, area, GAP, &previews), shown);

        // A newer view can contain another client's geometry, not the submitted bounds.
        window["layers"][1]["bounds"] = json!([0.25, 0.25, 0.6, 0.5]);
        assert!(previews[&layer].ready(9));
        assert!(!previews[&split].ready(9));
        previews.remove(&layer);
        let shown = place_window_with_previews(&window, area, GAP, &previews);
        assert_eq!(shown.float_of("z").unwrap().bounds, rect(260.0, 170.0, 600.0, 300.0));
        assert_eq!(shown.bounds_of("z"), Some(rect(260.0, 250.0, 297.0, 220.0)));
    }

    #[test]
    fn authoritative_placement_hides_targets_on_zoom_minimize_or_removal() {
        let mut window = nested_float();
        let area = area();
        let p = place_window(&window, area, GAP);
        let layer = Target::Layer("float".into());
        let split = p.dividers.iter().find(|d| d.layer == "float").unwrap().target();
        let tiled = p.dividers.iter().find(|d| d.layer == "tile").unwrap().target();
        assert!(p.target_visible(&layer) && p.target_visible(&split) && p.target_visible(&tiled));
        window["tiled_zoomed_block_id"] = json!("t1");
        let p = place_window(&window, area, GAP);
        assert!(!p.target_visible(&tiled));
        assert!(p.target_visible(&layer) && p.target_visible(&split));
        window["zoomed_block_id"] = json!("x");
        let p = place_window(&window, area, GAP);
        assert!(!p.target_visible(&layer) && !p.target_visible(&split));
        window["zoomed_block_id"] = Value::Null;
        window["layers"][1]["state"] = json!("minimized");
        let p = place_window(&window, area, GAP);
        assert!(!p.target_visible(&layer) && !p.target_visible(&split));
        window["layers"].as_array_mut().unwrap().remove(1);
        let p = place_window(&window, area, GAP);
        assert!(!p.target_visible(&layer) && !p.target_visible(&split));
    }

    #[test]
    fn a_floating_layer_places_its_panes_over_the_layout() {
        let w = json!({"layers": [
            {"kind": "tiled", "layout": {"block_id": "a"}},
            {"kind": "floating", "layer_id": "L", "bounds": [0.25, 0.5, 0.5, 0.25], "layout": {"block_id": "f"}},
        ]});
        let p = place_window(&w, area(), 6.0);
        assert_eq!(p.panes.last().map(|(b, _)| b.as_str()), Some("f"));
        let f = p.float_of("f").unwrap();
        assert_eq!(f.layer, "L");
        assert_eq!(f.wire_bounds, [0.25, 0.5, 0.5, 0.25]);
    }

    #[test]
    fn a_legacy_zoomed_block_fills_the_area() {
        let w = json!({"zoomed_block_id": "z", "layers": [
            {"kind": "tiled", "layout": {"block_id": "z"}},
            {"kind": "floating", "bounds": [0.25, 0.5, 0.5, 0.25], "layout": {"block_id": "f"}},
        ]});
        assert_eq!(place_window(&w, area(), 6.0).panes, [("z".to_owned(), area())]);
        assert!(place_window_unzoomed(&w, area(), 6.0).float_of("f").is_some());
    }

    #[test]
    fn tiled_zoom_stays_behind_floats_until_a_float_zooms() {
        let mut w = json!({"zoomed_block_id": null, "tiled_zoomed_block_id": null, "layers": [
            {"kind": "tiled", "layout": {"split": {"direction": "horizontal", "ratio": 0.5,
                "before": {"block_id": "a"}, "after": {"block_id": "b"}}}},
            {"kind": "floating", "layer_id": "L", "bounds": [0.25, 0.5, 0.5, 0.25], "layout": {"block_id": "f"}},
            {"kind": "floating", "state": "minimized", "bounds": [0, 0, 1, 1], "layout": {"block_id": "m"}},
        ]});
        let normal = place_window(&w, area(), 6.0);
        assert_eq!(normal.bounds_of("a").unwrap().size, size(px(500.0), px(600.0)));
        assert_eq!(neighbor(&normal, "a", "right").as_deref(), Some("b"));
        let float = Bounds { origin: point(px(261.5), px(320.0)), size: size(px(503.0), px(150.0)) };

        w["tiled_zoomed_block_id"] = json!("a");
        for (focus, zoom) in [("f", None), ("a", Some("a"))] {
            w["focused_block_id"] = json!(focus);
            w["zoomed_block_id"] = json!(zoom);
            let p = place_window(&w, area(), 6.0);
            assert_eq!(p.panes, [("a".to_owned(), area()), ("f".to_owned(), float)]);
            assert_eq!(p.floats, normal.floats);
            assert!(p.dividers.is_empty());
            assert_eq!(place_window_unzoomed(&w, area(), 6.0), normal);
        }

        w["focused_block_id"] = json!("f");
        w["zoomed_block_id"] = json!("f");
        for tiled_zoom in [Some("a"), None] {
            w["tiled_zoomed_block_id"] = json!(tiled_zoom);
            let p = place_window(&w, area(), 6.0);
            assert_eq!(p.panes, [("f".to_owned(), area())]);
            assert!(p.floats.is_empty() && p.dividers.is_empty());
            assert_eq!(place_window_unzoomed(&w, area(), 6.0), normal);
        }
    }

    #[test]
    fn a_layer_holds_the_panes_of_its_own_float() {
        let w = json!({"layers": [
            {"layer_id": "l:tiled", "kind": "tiled", "layout": {"block_id": "t"}},
            {"layer_id": "l:one", "kind": "floating", "bounds": [0.1, 0.1, 0.4, 0.4],
             "layout": {"split": {"direction": "horizontal", "ratio": 0.5,
                "before": {"block_id": "f1"}, "after": {"block_id": "f2"}}}},
            {"layer_id": "l:two", "kind": "floating", "bounds": [0.5, 0.5, 0.4, 0.4],
             "layout": {"block_id": "g"}},
        ]});
        let p = place_window(&w, area(), 6.0);
        assert_eq!(p.layer_blocks("l:one"), vec!["f1".to_owned(), "f2".to_owned()]);
        assert_eq!(p.layer_blocks("l:two"), vec!["g".to_owned()]);
        assert!(p.layer_blocks("l:gone").is_empty());
        assert!(p.layer_blocks("l:tiled").is_empty());
    }
}
