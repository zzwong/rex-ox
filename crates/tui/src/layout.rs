//! Places a Rex window's blocks on the host terminal's cell grid.
//!
//! Rex describes layouts as a tree of splits with ratios. Recomputing from the
//! ratios, rather than scaling each node's fractional rect, keeps exactly one
//! border cell between neighbours at every size.

use std::collections::HashMap;

use rex_core::{
    session::{PaneResize, create::Direction},
    view::Window,
};
use serde_json::Value;

const MIN_SPLIT_EXTENT: u16 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Rect {
    pub x: u16,
    pub y: u16,
    pub w: u16,
    pub h: u16,
}

impl Rect {
    pub fn contains(&self, x: u16, y: u16) -> bool {
        (self.x..self.x + self.w).contains(&x) && (self.y..self.y + self.h).contains(&y)
    }

    /// The nearest point inside the rect.
    pub fn clamp(&self, x: u16, y: u16) -> (u16, u16) {
        (x.clamp(self.x, self.x + self.w.saturating_sub(1)), y.clamp(self.y, self.y + self.h.saturating_sub(1)))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Line {
    Vertical { x: u16, y: u16, len: u16 },
    Horizontal { x: u16, y: u16, len: u16 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResizeDirection {
    Left,
    Right,
    Up,
    Down,
}

/// A border between the two sides of a split, with what `session.resize_pane`
/// needs to move it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Border {
    pub line: Line,
    /// `horizontal` for a border between left and right, as Rex names splits.
    pub direction: &'static str,
    /// The leaf nearest the border on each side. Any leaf works: the server
    /// resizes the innermost split with one on each side, which is this one.
    pub before: String,
    pub after: String,
    /// Where the split starts and how many cells it spans along its axis.
    pub start: u16,
    pub len: u16,
}

impl Border {
    /// The ratio that puts the border at `pos` along the split's axis, kept
    /// at least one cell from either edge.
    pub fn ratio_at(&self, pos: u16) -> Option<f64> {
        let usable = self.len.checked_sub(1)?;
        if usable < 2 {
            return None;
        }
        let a = pos.saturating_sub(self.start).clamp(1, usable - 1);
        Some(a as f64 / usable as f64)
    }

    pub fn contains(&self, x: u16, y: u16) -> bool {
        match self.line {
            Line::Vertical { x: lx, y: ly, len } => x == lx && (ly..ly + len).contains(&y),
            Line::Horizontal { x: lx, y: ly, len } => y == ly && (lx..lx + len).contains(&x),
        }
    }

    pub fn resize(&self, ratio: f64) -> PaneResize<'_> {
        PaneResize { direction: self.direction, before: &self.before, after: &self.after, ratio }
    }
}

#[derive(Debug, Default)]
pub struct Placement {
    /// Back to front, so each float covers all earlier layers.
    pub layers: Vec<Layer>,
}

#[derive(Debug, Default)]
pub struct Layer {
    pub frame: Option<FloatFrame>,
    pub panes: Vec<(String, Rect)>,
    pub borders: Vec<Border>,
    pub pane_headings: HashMap<String, PaneHeading>,
}

#[derive(Debug)]
pub struct PaneHeading {
    pub text: String,
    pub content: Rect,
}

impl PaneHeading {
    pub fn row(&self) -> Rect {
        Rect { y: self.content.y - 1, h: 1, ..self.content }
    }
}

#[derive(Debug)]
pub struct FloatFrame {
    pub rect: Rect,
    pub label: String,
    single_pane: Option<String>,
    pub host_heading: Option<String>,
}

impl Layer {
    fn content_rect(&self, id: &str, outer: Rect) -> Rect {
        self.pane_headings.get(id).map_or(outer, |heading| heading.content)
    }
}

impl Placement {
    pub fn add_pane_headings(&mut self, mut heading: impl FnMut(&str, u16) -> Option<String>) {
        for layer in &mut self.layers {
            if let Some(frame) = &mut layer.frame
                && let Some(id) = &frame.single_pane
            {
                frame.host_heading = heading(id, frame.rect.w.saturating_sub(2));
            }
            let framed_pane = layer.frame.as_ref().and_then(|frame| frame.single_pane.as_deref());
            for (id, rect) in &layer.panes {
                if rect.h > 1
                    && framed_pane != Some(id)
                    && let Some(text) = heading(id, rect.w)
                {
                    let content = Rect { y: rect.y + 1, h: rect.h - 1, ..*rect };
                    layer.pane_headings.insert(id.clone(), PaneHeading { text, content });
                }
            }
        }
    }

    pub fn content_rect(&self, block: &str) -> Option<Rect> {
        self.layers.iter().find_map(|layer| {
            let (_, outer) = layer.panes.iter().find(|(id, _)| id == block)?;
            Some(layer.content_rect(block, *outer))
        })
    }

    pub fn content_at(&self, x: u16, y: u16) -> Option<(&str, Rect)> {
        // A float can cover the pane below even where the float has no content cell.
        let (layer, (id, outer)) = self
            .layers_at(x, y)
            .find_map(|layer| Some((layer, layer.panes.iter().rev().find(|(_, r)| r.contains(x, y))?)))?;
        let rect = layer.content_rect(id, *outer);
        rect.contains(x, y).then_some((id, rect))
    }

    pub fn pane_heading_at(&self, x: u16, y: u16) -> Option<&str> {
        self.layers_at(x, y).find_map(|layer| {
            if let Some(frame) = &layer.frame
                && frame.host_heading.is_some()
                && frame.rect.y == y
                && frame.rect.contains(x, y)
            {
                return frame.single_pane.as_deref();
            }
            layer.pane_headings.iter().find_map(|(id, heading)| heading.row().contains(x, y).then_some(id.as_str()))
        })
    }

    pub fn panes(&self) -> impl Iterator<Item = &(String, Rect)> {
        self.layers.iter().flat_map(|l| &l.panes)
    }

    pub fn split_fits(&self, window: &Value, area: Rect, block: &str, direction: Direction) -> bool {
        let fits = |placement: &Self| {
            placement.panes().any(|(id, rect)| {
                id == block
                    && match direction {
                        Direction::Horizontal => rect.w >= MIN_SPLIT_EXTENT,
                        Direction::Vertical => rect.h >= MIN_SPLIT_EXTENT,
                    }
            })
        };
        let view = Window::of(window);
        let zoomed = view.fullscreen_zoomed_block_id().is_some() || view.tiled_zoomed_block_id().is_some();
        // Focusing the new tile can end a zoom, so it must fit at the anchor's unzoomed size too.
        fits(self) && (!zoomed || fits(&place(window, area, false)))
    }

    pub fn border_at(&self, x: u16, y: u16) -> Option<&Border> {
        self.layers_at(x, y).find_map(|l| l.borders.iter().find(|b| b.contains(x, y)))
    }

    pub fn resize_border(&self, block: &str, direction: ResizeDirection) -> Option<(&Border, f64)> {
        let layer = self.layers.iter().find(|l| l.frame.is_none())?;
        let (_, r) = layer.panes.iter().find(|(id, _)| id == block)?;
        let (across, toward_start) = match direction {
            ResizeDirection::Left => (true, true),
            ResizeDirection::Right => (true, false),
            ResizeDirection::Up => (false, true),
            ResizeDirection::Down => (false, false),
        };
        let (start, end, cross_start, cross_end) =
            if across { (r.x, r.x + r.w, r.y, r.y + r.h) } else { (r.y, r.y + r.h, r.x, r.x + r.w) };
        let neighbors = layer.borders.iter().filter_map(|b| {
            let (pos, cross, len) = match b.line {
                Line::Vertical { x, y, len } if across => (x, y, len),
                Line::Horizontal { x, y, len } if !across => (y, x, len),
                _ => return None,
            };
            let shares_start = pos + 1 == start;
            (cross < cross_end && cross + len > cross_start && (shares_start || pos == end)).then_some((
                b,
                pos,
                shares_start,
            ))
        });
        // Prefer the edge that grows the pane and fall back to the opposite edge.
        let (border, pos, _) = neighbors.min_by_key(|(_, _, shares_start)| *shares_start != toward_start)?;
        let cells = (((border.len - 1) as f64 * 0.05).round() as i16).max(1);
        let ratio = border.ratio_at(pos.saturating_add_signed(if toward_start { -cells } else { cells }))?;
        (Some(ratio) != border.ratio_at(pos)).then_some((border, ratio))
    }

    fn layers_at(&self, x: u16, y: u16) -> impl Iterator<Item = &Layer> {
        let first = self.layers.iter().rposition(|l| l.frame.as_ref().is_some_and(|f| f.rect.contains(x, y)));
        self.layers[first.unwrap_or(0)..].iter().rev()
    }
}

pub fn place_window(window: &Value, area: Rect) -> Placement {
    place(window, area, true)
}

fn place(window: &Value, area: Rect, honor_zoom: bool) -> Placement {
    let mut p = Placement::default();
    if area.w == 0 || area.h == 0 {
        return p;
    }
    let view = Window::of(window);
    if let Some(z) = view.fullscreen_zoomed_block_id().filter(|_| honor_zoom) {
        p.layers.push(Layer { panes: vec![(z.to_owned(), area)], ..Layer::default() });
        return p;
    }
    let Some(layers) = window["layers"].as_array() else { return p };
    for layer in layers {
        if layer["state"] == "minimized" {
            continue;
        }
        let mut placed = Layer::default();
        let node = &layer["layout"];
        if layer["kind"] == "tiled" {
            if let Some(z) = view.tiled_zoomed_block_id().filter(|_| honor_zoom) {
                placed.panes.push((z.to_owned(), area));
            } else {
                place_node(node, area, &mut placed);
            }
        } else {
            // Unknown layer kinds float too, per the control API.
            let Some([x, y, w, h]) = float_bounds(layer) else { continue };
            let (x, w) = float_axis(x, w, area.w);
            let (y, h) = float_axis(y, h, area.h);
            let rect = Rect { x: area.x + x, y: area.y + y, w, h };
            let blocks = || layer["blocks"].as_array().into_iter().flatten();
            let find_block = |id: &str| blocks().find(|b| b["block_id"].as_str() == Some(id));
            let label = window["focused_block_id"]
                .as_str()
                .and_then(find_block)
                .or_else(|| first_leaf(node).as_deref().and_then(find_block))
                .and_then(|b| b["label"].as_str())
                .unwrap_or_default()
                .to_owned();
            let single_pane = node["block_id"].as_str().map(str::to_owned);
            placed.frame = Some(FloatFrame { rect, label, single_pane, host_heading: None });
            // Keep the frame instead of rendering through it if no interior fits.
            if w >= 3 && h >= 3 {
                place_node(node, Rect { x: rect.x + 1, y: rect.y + 1, w: w - 2, h: h - 2 }, &mut placed);
            }
        }
        p.layers.push(placed);
    }
    p
}

pub(crate) fn float_bounds(layer: &Value) -> Option<[f64; 4]> {
    let [x, y, w, h] = layer["bounds"].as_array()?.as_slice() else { return None };
    Some([x.as_f64()?, y.as_f64()?, w.as_f64()?, h.as_f64()?])
}

pub(crate) fn float_axis(offset: f64, size: f64, available: u16) -> (u16, u16) {
    let min = available.min(3);
    let start = ((offset * f64::from(available)).round() as u16).min(available - min);
    let len = ((size * f64::from(available)).round() as u16).clamp(min, available - start);
    (start, len)
}

fn place_node(node: &Value, r: Rect, p: &mut Layer) {
    if r.w == 0 || r.h == 0 || node.is_null() {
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
    let ratio = split["ratio"].as_f64().unwrap_or(0.5).clamp(0.0, 1.0);
    let leaves = (last_leaf(&split["before"]), first_leaf(&split["after"]));
    // Unknown directions are drawn as horizontal, as the API asks.
    if split["direction"] == "vertical" {
        let (a, b) = divide(r.h, ratio);
        place_node(&split["before"], Rect { h: a, ..r }, p);
        if b > 0
            && let (Some(before), Some(after)) = leaves
        {
            p.borders.push(Border {
                line: Line::Horizontal { x: r.x, y: r.y + a, len: r.w },
                direction: "vertical",
                before,
                after,
                start: r.y,
                len: r.h,
            });
        }
        place_node(&split["after"], Rect { y: r.y + a + 1, h: b, ..r }, p);
    } else {
        let (a, b) = divide(r.w, ratio);
        place_node(&split["before"], Rect { w: a, ..r }, p);
        if b > 0
            && let (Some(before), Some(after)) = leaves
        {
            p.borders.push(Border {
                line: Line::Vertical { x: r.x + a, y: r.y, len: r.h },
                direction: "horizontal",
                before,
                after,
                start: r.x,
                len: r.w,
            });
        }
        place_node(&split["after"], Rect { x: r.x + a + 1, w: b, ..r }, p);
    }
}

fn first_leaf(node: &Value) -> Option<String> {
    node["block_id"].as_str().map(str::to_owned).or_else(|| {
        let split = node.get("split")?;
        first_leaf(&split["before"]).or_else(|| first_leaf(&split["after"]))
    })
}

fn last_leaf(node: &Value) -> Option<String> {
    node["block_id"].as_str().map(str::to_owned).or_else(|| {
        let split = node.get("split")?;
        last_leaf(&split["after"]).or_else(|| last_leaf(&split["before"]))
    })
}

/// Splits `n` cells into before and after parts with one border cell between.
fn divide(n: u16, ratio: f64) -> (u16, u16) {
    if n < MIN_SPLIT_EXTENT {
        return (n, 0);
    }
    let usable = n - 1;
    let a = ((usable as f64) * ratio).round().clamp(1.0, (usable - 1) as f64) as u16;
    (a, usable - a)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn horizontal_split_leaves_one_border_column() {
        let w = json!({"layers": [{"kind": "tiled", "layout": {"split": {
            "direction": "horizontal", "ratio": 0.5,
            "before": {"block_id": "a"}, "after": {"block_id": "b"}}}}]});
        let placement = place_window(&w, Rect { x: 0, y: 0, w: 81, h: 10 });
        let p = &placement.layers[0];
        assert_eq!(p.panes[0], ("a".into(), Rect { x: 0, y: 0, w: 40, h: 10 }));
        assert_eq!(p.panes[1], ("b".into(), Rect { x: 41, y: 0, w: 40, h: 10 }));
        assert_eq!(p.borders.len(), 1);
        let border = &p.borders[0];
        assert_eq!(border.line, Line::Vertical { x: 40, y: 0, len: 10 });
        assert_eq!((border.before.as_str(), border.after.as_str()), ("a", "b"));
        // Dragging to column 20 of 81 gives the left side 20 of 80 usable cells.
        assert_eq!(border.ratio_at(20), Some(0.25));
        assert_eq!(border.ratio_at(0), Some(1.0 / 80.0));
        assert!(border.contains(40, 9) && !border.contains(40, 10) && !border.contains(39, 0));
    }

    #[test]
    fn nested_split_border_names_the_leaves_beside_it() {
        let w = json!({"layers": [{"kind": "tiled", "layout": {"split": {
            "direction": "horizontal", "ratio": 0.5,
            "before": {"split": {"direction": "vertical", "ratio": 0.5,
                "before": {"block_id": "a"}, "after": {"block_id": "b"}}},
            "after": {"block_id": "c"}}}}]});
        let placement = place_window(&w, Rect { x: 0, y: 0, w: 81, h: 21 });
        let p = &placement.layers[0];
        let outer = p.borders.iter().find(|b| b.direction == "horizontal").unwrap();
        assert_eq!((outer.before.as_str(), outer.after.as_str()), ("b", "c"));
        let inner = p.borders.iter().find(|b| b.direction == "vertical").unwrap();
        assert_eq!((inner.before.as_str(), inner.after.as_str()), ("a", "b"));
        assert_eq!((inner.start, inner.len), (0, 21));
    }

    #[test]
    fn floating_frame_survives_tiny_area() {
        let w = json!({"layers": [{"kind": "floating", "bounds": [0, 0, 1, 1],
            "layout": {"block_id": "a"}}]});
        for (width, height) in [(1, 1), (2, 2), (1, 6), (6, 1)] {
            let area = Rect { x: 0, y: 0, w: width, h: height };
            let p = place_window(&w, area);
            assert_eq!(p.layers[0].frame.as_ref().unwrap().rect, area);
            assert!(p.panes().next().is_none());
        }
    }

    #[test]
    fn float_rounded_to_window_edge_still_has_room_for_a_frame() {
        let w = json!({"layers": [{"kind": "floating", "bounds": [0.875, 0.875, 0.125, 0.125],
            "layout": {"block_id": "a"}}]});
        let p = place_window(&w, Rect { x: 0, y: 0, w: 8, h: 8 });
        assert_eq!(p.layers[0].frame.as_ref().unwrap().rect, Rect { x: 5, y: 5, w: 3, h: 3 });
        assert_eq!(p.layers[0].panes[0].1, Rect { x: 6, y: 6, w: 1, h: 1 });
    }

    #[test]
    fn overlapping_frames_hit_in_server_order_without_changing_the_tiled_pane() {
        let mut w = json!({"tiled_zoomed_block_id": "tile", "layers": [
            {"kind": "tiled", "layout": {"block_id": "tile"}},
            {"kind": "floating", "bounds": [0.2, 0.2, 0.6, 0.6], "layout": {"block_id": "a"}},
            {"kind": "floating", "bounds": [0.3, 0.3, 0.6, 0.6], "layout": {"block_id": "b"}},
        ]});
        let area = Rect { x: 0, y: 0, w: 20, h: 20 };
        for front in ["b", "a"] {
            let p = place_window(&w, area);
            assert_eq!(p.content_at(0, 0), Some(("tile", area)));
            assert_eq!(p.content_at(8, 8).map(|(id, _)| id), Some(front));
            let frame_x = if front == "b" { 6 } else { 4 };
            assert!(p.content_at(frame_x, 8).is_none());
            w["layers"].as_array_mut().unwrap().swap(1, 2);
        }
    }

    #[test]
    fn legacy_zoomed_block_fills_area() {
        let w = json!({"zoomed_block_id": "b", "layers": [
            {"kind": "tiled", "layout": {"block_id": "b"}},
            {"kind": "floating", "bounds": [0.5, 0.25, 0.25, 0.5], "layout": {"block_id": "f"}},
        ]});
        let area = Rect { x: 0, y: 0, w: 80, h: 24 };
        assert_eq!(place_window(&w, area).panes().cloned().collect::<Vec<_>>(), [("b".to_owned(), area)]);
    }

    #[test]
    fn tiled_zoom_stays_behind_floats_until_a_float_zooms() {
        let mut w = json!({"zoomed_block_id": null, "tiled_zoomed_block_id": null, "layers": [
            {"kind": "tiled", "layout": {"split": {"direction": "horizontal", "ratio": 0.5,
                "before": {"block_id": "a"}, "after": {"block_id": "b"}}}},
            {"kind": "floating", "bounds": [0.5, 0.25, 0.25, 0.5], "layout": {"block_id": "f"}},
            {"kind": "floating", "state": "minimized", "bounds": [0, 0, 1, 1], "layout": {"block_id": "m"}},
        ]});
        let area = Rect { x: 4, y: 2, w: 80, h: 24 };
        let normal = place_window(&w, area);
        assert_eq!(normal.panes().map(|(id, _)| id.as_str()).collect::<Vec<_>>(), ["a", "b", "f"]);
        assert!(normal.border_at(44, 2).is_some());
        let frame = Rect { x: 44, y: 8, w: 20, h: 12 };
        let interior = Rect { x: 45, y: 9, w: 18, h: 10 };

        w["tiled_zoomed_block_id"] = json!("a");
        for (focus, zoom) in [("f", None), ("a", Some("a"))] {
            w["focused_block_id"] = json!(focus);
            w["zoomed_block_id"] = json!(zoom);
            let p = place_window(&w, area);
            assert_eq!(p.panes().cloned().collect::<Vec<_>>(), [("a".to_owned(), area), ("f".to_owned(), interior)]);
            assert_eq!(p.layers.len(), 2);
            assert_eq!(p.layers[1].frame.as_ref().unwrap().rect, frame);
            assert_eq!(p.content_at(45, 9), Some(("f", interior)));
            assert!(p.border_at(44, 2).is_none());
        }

        w["focused_block_id"] = json!("f");
        w["zoomed_block_id"] = json!("f");
        for tiled_zoom in [Some("a"), None] {
            w["tiled_zoomed_block_id"] = json!(tiled_zoom);
            let p = place_window(&w, area);
            assert_eq!(p.layers.len(), 1);
            assert_eq!(p.layers[0].panes, [("f".to_owned(), area)]);
            assert!(p.layers[0].frame.is_none() && p.layers[0].borders.is_empty());
        }
    }
}
