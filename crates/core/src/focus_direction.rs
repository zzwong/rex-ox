//! Directional pane focus in layout fractions so clients agree with Rex regardless of rendering.

use serde_json::Value;

use crate::view::Window;

// The view carries float-precision layout values, even when the client computes in f64.
const EPSILON: f64 = 1e-6;
const RECENT_DEPTH: usize = 32;

#[derive(Default)]
pub struct RecentPanes(Vec<String>);

impl RecentPanes {
    pub fn note(&mut self, block: &str) {
        if self.0.first().is_some_and(|seen| seen == block) {
            return;
        }
        self.0.retain(|seen| seen != block);
        self.0.truncate(RECENT_DEPTH - 1);
        self.0.insert(0, block.to_owned());
    }

    pub fn ids(&self) -> Vec<&str> {
        self.0.iter().map(String::as_str).collect()
    }
}

#[derive(Clone, Copy)]
struct Rect {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

impl Rect {
    const UNIT: Self = Self { x: 0.0, y: 0.0, w: 1.0, h: 1.0 };

    fn bounds(layer: &Value) -> Option<Self> {
        let [x, y, w, h] = layer["bounds"].as_array()?.as_slice() else { return None };
        Some(Self { x: x.as_f64()?, y: y.as_f64()?, w: w.as_f64()?, h: h.as_f64()? })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

impl Direction {
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "left" => Some(Self::Left),
            "right" => Some(Self::Right),
            "up" => Some(Self::Up),
            "down" => Some(Self::Down),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
            Self::Up => "up",
            Self::Down => "down",
        }
    }

    /// Mirrors left and up so every move goes toward larger coordinates.
    fn axes(self, r: Rect) -> Axes {
        let (start, end, low, high) = match self {
            Self::Left => (-r.x - r.w, -r.x, r.y, r.y + r.h),
            Self::Right => (r.x, r.x + r.w, r.y, r.y + r.h),
            Self::Up => (-r.y - r.h, -r.y, r.x, r.x + r.w),
            Self::Down => (r.y, r.y + r.h, r.x, r.x + r.w),
        };
        Axes { start, end, low, high }
    }
}

#[derive(Clone, Copy)]
struct Axes {
    start: f64,
    end: f64,
    low: f64,
    high: f64,
}

/// The ID one step from `origin` in `ids`, going around the ends if `wrap`.
/// `None` when `origin` isn't listed or there is nowhere else to go.
pub fn cycle<'a>(ids: &[&'a str], origin: &str, forward: bool, wrap: bool) -> Option<&'a str> {
    let at = ids.iter().position(|id| *id == origin)?;
    if ids.len() < 2 {
        return None;
    }
    let next = if forward {
        ids.get(at + 1).or_else(|| wrap.then(|| ids.first()).flatten())
    } else {
        at.checked_sub(1).and_then(|i| ids.get(i)).or_else(|| wrap.then(|| ids.last()).flatten())
    };
    next.copied()
}

/// The panes Rex steps through for next and previous: the tiled layout, then
/// floating layers back to front. Zoom hides panes without taking them out.
pub fn pane_order(window: Window<'_>) -> Vec<&str> {
    let mut panes = Vec::new();
    for layer in open_layers(window) {
        place(&layer["layout"], Rect::UNIT, &mut panes);
    }
    panes.into_iter().map(|(id, _)| id).collect()
}

fn open_layers(window: Window<'_>) -> impl Iterator<Item = &Value> {
    let layers = window.raw()["layers"].as_array().map_or(&[][..], Vec::as_slice);
    let (tiled, rest): (Vec<_>, Vec<_>) =
        layers.iter().filter(|layer| layer["state"] != "minimized").partition(|layer| layer["kind"] == "tiled");
    tiled.into_iter().chain(rest)
}

struct Candidate<'a> {
    order: usize,
    id: &'a str,
    axes: Axes,
}

/// The pane Rex would focus from `origin` in the unzoomed layout.
///
/// Panes compete in pane order: the tiled layout, then floating layers back to
/// front. For a surface that shows only one layer, `only_layer` fills the unit
/// square. `eligible` applies to the origin and candidates; `recent` lists pane
/// IDs focused most recently first.
pub fn target<'a>(
    window: Window<'a>,
    only_layer: Option<&str>,
    origin: &str,
    direction: Direction,
    wrap: bool,
    eligible: impl Fn(&str) -> bool,
    recent: &[&str],
) -> Option<&'a str> {
    let mut panes = Vec::new();
    for layer in open_layers(window).filter(|layer| only_layer.is_none_or(|id| layer["layer_id"] == id)) {
        let rect =
            if only_layer.is_some() || layer["kind"] == "tiled" { Some(Rect::UNIT) } else { Rect::bounds(layer) };
        if let Some(rect) = rect {
            place(&layer["layout"], rect, &mut panes);
        }
    }
    panes.retain(|(id, _)| eligible(id));
    resolve(&panes, origin, direction, wrap, recent)
}

fn place<'a>(node: &'a Value, r: Rect, panes: &mut Vec<(&'a str, Rect)>) {
    if let Some(id) = node["block_id"].as_str() {
        panes.push((id, r));
    } else if let Some(split) = node.get("split") {
        let ratio = split["ratio"].as_f64().unwrap_or(0.5).clamp(0.0, 1.0);
        let (a, b) = if split["direction"] == "vertical" {
            let h = r.h * ratio;
            (Rect { h, ..r }, Rect { y: r.y + h, h: r.h - h, ..r })
        } else {
            let w = r.w * ratio;
            (Rect { w, ..r }, Rect { x: r.x + w, w: r.w - w, ..r })
        };
        place(&split["before"], a, panes);
        place(&split["after"], b, panes);
    }
}

fn resolve<'a>(
    panes: &[(&'a str, Rect)],
    origin: &str,
    direction: Direction,
    wrap: bool,
    recent: &[&str],
) -> Option<&'a str> {
    let from = direction.axes(panes.iter().find(|(id, _)| *id == origin)?.1);
    let others = panes.iter().enumerate().filter(|(_, (id, _))| *id != origin).map(|(order, (id, rect))| Candidate {
        order,
        id,
        axes: direction.axes(*rect),
    });
    let rank = |id: &str| recent.iter().position(|seen| *seen == id).unwrap_or(usize::MAX);
    let (spanning, apart): (Vec<_>, Vec<_>) =
        others.partition(|c| c.axes.low < from.high - EPSILON && c.axes.high > from.low + EPSILON);
    let (behind, ahead): (Vec<_>, Vec<_>) = spanning.into_iter().partition(|c| c.axes.start + EPSILON < from.end);
    if let Some(pane) = nearest(ahead, |c| (rank(c.id), c.order)) {
        return Some(pane);
    }
    if !wrap {
        return None;
    }
    // Wrapping lands on the farthest pane behind, which has the smallest start.
    if let Some(pane) = nearest(behind, |c| (rank(c.id), c.order)) {
        return Some(pane);
    }
    // With nothing across the origin's span, Rex aligns near edges and ignores recency.
    let level = level_by(apart, |c| c.axes.start);
    let aligned = level_by(level, |c| (c.axes.low - from.low).abs());
    aligned.last().map(|c| c.id)
}

fn nearest<'a>(candidates: Vec<Candidate<'a>>, tie: impl Fn(&Candidate<'a>) -> (usize, usize)) -> Option<&'a str> {
    level_by(candidates, |c| c.axes.start).iter().min_by_key(|c| tie(c)).map(|c| c.id)
}

fn level_by<'a>(candidates: Vec<Candidate<'a>>, key: impl Fn(&Candidate<'a>) -> f64) -> Vec<Candidate<'a>> {
    let Some(best) = candidates.iter().map(&key).min_by(f64::total_cmp) else { return candidates };
    candidates.into_iter().filter(|c| key(c) <= best + EPSILON).collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{Direction::*, *};

    enum Tree {
        Leaf(&'static str),
        H(f64, &'static Tree, &'static Tree),
        V(f64, &'static Tree, &'static Tree),
    }
    use Tree::*;

    impl Tree {
        fn view(&self) -> Value {
            match self {
                Leaf(id) => json!({"block_id": id}),
                H(ratio, before, after) | V(ratio, before, after) => {
                    let direction = if matches!(self, H(..)) { "horizontal" } else { "vertical" };
                    json!({"split": {"direction": direction, "ratio": ratio, "before": before.view(), "after": after.view()}})
                }
            }
        }
    }

    const ABC: Tree = V(0.5, &H(0.5, &Leaf("a"), &Leaf("b")), &Leaf("c"));
    const STACK: Tree = V(1.0 / 3.0, &Leaf("o"), &V(0.5, &Leaf("n"), &Leaf("f")));
    const ROW3: Tree = H(1.0 / 3.0, &Leaf("a"), &H(0.5, &Leaf("b"), &Leaf("c")));
    const ROW4: Tree = H(0.25, &Leaf("a"), &H(1.0 / 3.0, &Leaf("b"), &H(0.5, &Leaf("c"), &Leaf("d"))));
    const HALVES: Tree = H(0.5, &Leaf("l"), &Leaf("r"));
    const TALL_RIGHT: Tree = H(0.5, &V(0.5, &Leaf("b"), &Leaf("c")), &Leaf("a"));
    const TALL_LEFT: Tree = H(0.5, &Leaf("a"), &V(0.5, &Leaf("b"), &Leaf("c")));
    const SIDES: Tree =
        H(1.0 / 3.0, &V(0.5, &Leaf("a"), &Leaf("c")), &H(0.5, &Leaf("b"), &V(0.5, &Leaf("d"), &Leaf("e"))));
    const UNEVEN: Tree = H(0.1, &Leaf("a"), &H(5.0 / 9.0, &Leaf("b"), &Leaf("c")));
    const UNEVEN_RIGHT: Tree = H(0.4, &Leaf("a"), &H(5.0 / 6.0, &Leaf("b"), &Leaf("c")));
    const OVER_THREE: Tree = V(0.5, &Leaf("o"), &H(1.0 / 3.0, &Leaf("a"), &H(0.5, &Leaf("b"), &Leaf("c"))));
    const GRID: Tree = V(0.5, &H(0.5, &Leaf("tl"), &Leaf("tr")), &H(0.5, &Leaf("bl"), &Leaf("br")));
    const SINGLE: Tree = Leaf("t");
    const FLOAT_TIE: Floats = &[("f", [0.5, 0.1, 0.3, 0.3])];
    const COVER: Floats = &[("f", [0.5, 0.0, 0.5, 1.0])];

    type Floats = &'static [(&'static str, [f64; 4])];
    type Row = (&'static str, &'static Tree, &'static str, Direction, bool, Option<&'static str>, Floats, bool, bool);

    /// The probe's r55 and r57 answers, using the same unrounded layout fractions.
    #[rustfmt::skip]
    const PROBED: &[Row] = &[
        ("tie-up-forward", &ABC, "a b c", Up, true, Some("b"), &[], false, false),
        ("tie-up-reverse", &ABC, "b a c", Up, true, Some("a"), &[], false, false),
        ("nearer-beats-recent", &STACK, "f o", Down, false, Some("n"), &[], false, false),
        ("column-wrap", &STACK, "o n f", Down, true, Some("o"), &[], false, false),
        ("row3-wrap-b-forward", &ROW3, "a c b", Down, true, Some("c"), &[], false, false),
        ("row3-wrap-b-reverse", &ROW3, "c a b", Down, true, Some("c"), &[], false, false),
        ("wrapped-tie-forward", &ABC, "a b c", Down, true, Some("b"), &[], false, false),
        ("wrapped-tie-reverse", &ABC, "b a c", Down, true, Some("a"), &[], false, false),
        ("row4-wrap-b-forward", &ROW4, "a c d b", Down, true, Some("c"), &[], false, false),
        ("row4-wrap-b-reverse", &ROW4, "d c a b", Down, true, Some("c"), &[], false, false),
        ("row4-wrap-c-forward", &ROW4, "a b d c", Down, true, Some("d"), &[], false, false),
        ("row4-wrap-c-reverse", &ROW4, "d b a c", Down, true, Some("d"), &[], false, false),
        ("row4-no-wrap-b", &ROW4, "a c d b", Down, false, None, &[], false, false),
        ("row4-wrap-up-b", &ROW4, "a c d b", Up, true, Some("c"), &[], false, false),
        ("row4-wrap-d", &ROW4, "a b c d", Down, true, Some("c"), &[], false, false),
        ("row4-wrap-a", &ROW4, "b c d a", Down, true, Some("b"), &[], false, false),
        ("sides-wrap-b-forward", &SIDES, "a c d e b", Down, true, Some("d"), &[], false, false),
        ("sides-wrap-b-reverse", &SIDES, "e d c a b", Down, true, Some("d"), &[], false, false),
        ("uneven-wrap-b-forward", &UNEVEN, "a c b", Down, true, Some("a"), &[], false, false),
        ("uneven-wrap-b-reverse", &UNEVEN, "c a b", Down, true, Some("a"), &[], false, false),
        ("uneven-right-wrap-b-forward", &UNEVEN_RIGHT, "a c b", Down, true, Some("a"), &[], false, false),
        ("uneven-right-wrap-b-reverse", &UNEVEN_RIGHT, "c a b", Down, true, Some("a"), &[], false, false),
        ("unvisited-tie", &OVER_THREE, "o", Down, true, Some("a"), &[], false, false),
        ("start-before-cross-wrap", &HALVES, "l g r", Down, true, Some("l"), &[("g", [0.4, 0.6, 0.05, 0.1])], false, false),
        ("row3-float-wrap-b-forward", &ROW3, "a c g b", Down, true, Some("g"), &[("g", [0.0, 0.0, 0.3333333333333333, 0.2])], false, false),
        ("row3-float-wrap-b-reverse", &ROW3, "g c a b", Down, true, Some("g"), &[("g", [0.0, 0.0, 0.3333333333333333, 0.2])], false, false),
        ("stack-wrap-right-n", &STACK, "o f n", Right, true, Some("f"), &[], false, false),
        ("stack-wrap-left-n", &STACK, "o f n", Left, true, Some("f"), &[], false, false),
        ("tall-right-up-forward", &TALL_RIGHT, "b c a", Up, true, Some("c"), &[], false, false),
        ("tall-right-up-reverse", &TALL_RIGHT, "c b a", Up, true, Some("c"), &[], false, false),
        ("tall-right-down-forward", &TALL_RIGHT, "b c a", Down, true, Some("b"), &[], false, false),
        ("tall-right-down-reverse", &TALL_RIGHT, "c b a", Down, true, Some("b"), &[], false, false),
        ("tall-left-up-forward", &TALL_LEFT, "b c a", Up, true, Some("c"), &[], false, false),
        ("tall-left-up-reverse", &TALL_LEFT, "c b a", Up, true, Some("c"), &[], false, false),
        ("tall-left-down-forward", &TALL_LEFT, "b c a", Down, true, Some("b"), &[], false, false),
        ("tall-left-down-reverse", &TALL_LEFT, "c b a", Down, true, Some("b"), &[], false, false),
        ("float-tie-forward", &HALVES, "r f l", Right, true, Some("f"), FLOAT_TIE, false, false),
        ("float-tie-reverse", &HALVES, "f r l", Right, true, Some("r"), FLOAT_TIE, false, false),
        ("float-to-tiled", &HALVES, "l r f", Left, true, Some("l"), &[("f", [0.6, 0.1, 0.2, 0.3])], false, false),
        ("float-straddle", &HALVES, "f r l", Right, true, Some("r"), &[("f", [0.4, 0.1, 0.2, 0.3])], false, false),
        ("float-to-float", &SINGLE, "t g f", Right, true, Some("g"), &[("f", [0.1, 0.1, 0.2, 0.2]), ("g", [0.6, 0.1, 0.2, 0.2])], false, false),
        ("float-inside-wrap", &SINGLE, "f t", Right, true, Some("f"), &[("f", [0.1, 0.1, 0.2, 0.2])], false, false),
        ("float-up-wrap", &HALVES, "l r f", Up, true, Some("r"), &[("f", [0.6, 0.4, 0.2, 0.2])], false, false),
        ("minimized-float-forward", &HALVES, "r f l", Right, true, Some("r"), FLOAT_TIE, true, false),
        ("minimized-float-reverse", &HALVES, "f r l", Right, true, Some("r"), FLOAT_TIE, true, false),
        ("cover-from-tiled-forward", &HALVES, "r f l", Right, true, Some("f"), COVER, false, false),
        ("cover-from-tiled-reverse", &HALVES, "f r l", Right, true, Some("r"), COVER, false, false),
        ("cover-from-float", &HALVES, "l r f", Left, true, Some("l"), COVER, false, false),
        ("cover-from-covered", &HALVES, "l f r", Left, true, Some("l"), COVER, false, false),
        ("cover-float-wrap", &HALVES, "l r f", Right, true, Some("l"), COVER, false, false),
        ("zoom-from-tiled", &HALVES, "r f l", Right, true, Some("r"), &[("f", [0.6, 0.1, 0.2, 0.3])], false, true),
        ("zoom-from-float", &HALVES, "r l f", Left, true, Some("l"), &[("f", [0.6, 0.1, 0.2, 0.3])], false, true),
        ("grid-right-no-wrap", &GRID, "tl", Right, false, Some("tr"), &[], false, false),
        ("grid-right-wrap", &GRID, "tl", Right, true, Some("tr"), &[], false, false),
    ];

    #[rustfmt::skip]
    const FULLSCREEN_PROBED: &[Row] = &[
        ("fullscreen-zoom-from-float", &HALVES, "r l f", Left, true, Some("l"), &[("f", [0.6, 0.1, 0.2, 0.3])], false, true),
    ];

    #[test]
    fn a_step_stops_or_goes_around_at_the_ends() {
        let ids = ["a", "b", "c", "d"];
        for count in 0..=ids.len() {
            let ids = &ids[..count];
            for (forward, wrap) in [(true, true), (true, false), (false, true), (false, false)] {
                for (at, origin) in ids.iter().enumerate() {
                    let (next, end) =
                        if forward { ((at + 1) % count, count - 1) } else { ((at + count - 1) % count, 0) };
                    let expected = (count > 1 && (wrap || at != end)).then(|| ids[next]);
                    assert_eq!(cycle(ids, origin, forward, wrap), expected, "{count} {origin} {forward} {wrap}");
                }
                assert_eq!(cycle(ids, "gone", forward, wrap), None);
            }
        }
    }

    #[test]
    fn pane_order_puts_floats_last_and_leaves_out_only_minimized_layers() {
        let float = |id: &str, state: &str| json!({"kind": "floating", "layout": {"block_id": id}, "state": state});
        let tab = json!({"zoomed_block_id": "f", "tiled_zoomed_block_id": "b", "layers": [
            float("f", "normal"),
            {"kind": "tiled", "layout": ABC.view()},
            float("hidden", "minimized"),
            float("g", "normal"),
        ]});
        assert_eq!(pane_order(Window::of(&tab)), ["a", "b", "c", "f", "g"]);
        assert!(pane_order(Window::of(&json!({}))).is_empty());
    }

    #[test]
    fn every_probed_case_matches_the_server() {
        assert_eq!(PROBED.len() + FULLSCREEN_PROBED.len(), 55);
        let rows = PROBED
            .iter()
            .map(|row| (row, "tiled_zoomed_block_id", "l"))
            .chain(FULLSCREEN_PROBED.iter().map(|row| (row, "zoomed_block_id", "f")));
        for (&(name, tree, visits, direction, wrap, expected, floats, minimized, zoom), field, pane) in rows {
            let recent: Vec<_> = visits.split_whitespace().rev().collect();
            let origin = recent[0];
            let mut layers = vec![json!({"kind": "tiled", "layout": tree.view()})];
            layers.extend(floats.iter().map(|(id, bounds)| {
                json!({
                    "kind": "floating", "bounds": bounds, "layout": Leaf(id).view(),
                    "state": if minimized { "minimized" } else { "normal" },
                })
            }));
            let mut window = json!({"layers": layers});
            if zoom {
                window[field] = json!(pane);
            }
            assert_eq!(
                target(Window::of(&window), None, origin, direction, wrap, |_| true, &recent),
                expected,
                "{name}"
            );
        }
    }

    #[test]
    fn a_pane_window_places_only_its_layer_in_the_unit_square() {
        let window = json!({"layers": [
            {"kind": "tiled", "layout": HALVES.view()},
            {"kind": "floating", "layer_id": "float", "bounds": [0.1, 0.1, 0.000001, 0.000001],
                "layout": H(0.5, &Leaf("a"), &Leaf("b")).view()},
        ]});
        let window = Window::of(&window);
        assert_eq!(target(window, Some("float"), "a", Right, false, |_| true, &[]), Some("b"));
        assert_eq!(target(window, Some("float"), "l", Right, false, |_| true, &[]), None);
    }

    #[test]
    fn only_float_precision_can_turn_a_distance_into_a_tie() {
        let window = |x| {
            json!({"layers": [
                {"kind": "tiled", "layout": HALVES.view()},
                {"kind": "floating", "bounds": [x, 0.1, 0.1, 0.1], "layout": Leaf("f").view()},
            ]})
        };
        for (x, expected) in [(0.5000001, "f"), (0.5001, "r")] {
            assert_eq!(target(Window::of(&window(x)), None, "l", Right, false, |_| true, &["f"]), Some(expected));
        }
    }

    #[test]
    fn an_unknown_origin_or_direction_has_no_target() {
        let window = json!({"layers": [{"kind": "tiled", "layout": HALVES.view()}]});
        assert_eq!(target(Window::of(&window), None, "missing", Right, true, |_| true, &[]), None);
        assert_eq!(Direction::parse("sideways"), None);
    }
}
