//! Directional pane focus as Rex resolves `session.focus_direction`.
//!
//! Clients use it to predict the server's choice and, where a surface keeps
//! its own focus, to pick the target themselves. Rectangles are in pixels or
//! terminal cells.

/// Rex compares exact layout fractions, and clients round them to whole pixels or cells.
const EPSILON: f32 = 1.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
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
    start: f32,
    end: f32,
    low: f32,
    high: f32,
}

struct Candidate<'a> {
    order: usize,
    id: &'a str,
    axes: Axes,
}

/// The pane Rex focuses from `origin`.
///
/// `panes` lists every candidate and the origin in pane order: the tiled
/// layout, then floating layers back to front. Tiled and floating panes
/// compete as one set. `recent` lists pane IDs focused most recently first.
pub fn target<'a>(
    panes: &[(&'a str, Rect)],
    origin: &str,
    direction: Direction,
    wrap: bool,
    recent: &[&str],
) -> Option<&'a str> {
    let from = direction.axes(panes.iter().find(|(id, _)| *id == origin)?.1);
    let others: Vec<_> = panes
        .iter()
        .enumerate()
        .filter(|(_, (id, _))| *id != origin)
        .map(|(order, (id, rect))| Candidate { order, id, axes: direction.axes(*rect) })
        .collect();
    let rank = |id: &str| recent.iter().position(|seen| *seen == id).unwrap_or(usize::MAX);
    let (spanning, apart): (Vec<_>, Vec<_>) =
        others.into_iter().partition(|c| c.axes.low < from.high - EPSILON && c.axes.high > from.low + EPSILON);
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

/// The candidates whose key is within `EPSILON` of the smallest, in pane order.
fn level_by<'a>(candidates: Vec<Candidate<'a>>, key: impl Fn(&Candidate<'a>) -> f32) -> Vec<Candidate<'a>> {
    let Some(best) = candidates.iter().map(&key).min_by(f32::total_cmp) else { return candidates };
    candidates.into_iter().filter(|c| key(c) <= best + EPSILON).collect()
}

#[cfg(test)]
mod tests {
    use super::{Direction, Rect, target};

    type Row = (
        &'static str,
        &'static [(&'static str, [f32; 4])],
        &'static [&'static str],
        &'static str,
        bool,
        Option<&'static str>,
    );

    /// Every `tools/lab/focus_direction_probe.py` case with the answer of Rex
    /// 1.0.2-snapshot.3468 at r55 and 1.1.0-preview.1 at r57, in a 1000 by 1000
    /// tab. The origin is the last pane focused. A minimized float is left out,
    /// as clients don't place it, and zoom cases use the unzoomed layout.
    const PROBED: &[Row] = &[
        (
            "tie-up-forward",
            &[("a", [0.0, 0.0, 500.0, 500.0]), ("b", [500.0, 0.0, 500.0, 500.0]), ("c", [0.0, 500.0, 1000.0, 500.0])],
            &["a", "b", "c"],
            "up",
            true,
            Some("b"),
        ),
        (
            "tie-up-reverse",
            &[("a", [0.0, 0.0, 500.0, 500.0]), ("b", [500.0, 0.0, 500.0, 500.0]), ("c", [0.0, 500.0, 1000.0, 500.0])],
            &["b", "a", "c"],
            "up",
            true,
            Some("a"),
        ),
        (
            "nearer-beats-recent",
            &[
                ("o", [0.0, 0.0, 1000.0, 333.333]),
                ("n", [0.0, 333.333, 1000.0, 333.333]),
                ("f", [0.0, 666.667, 1000.0, 333.333]),
            ],
            &["f", "o"],
            "down",
            false,
            Some("n"),
        ),
        (
            "column-wrap",
            &[
                ("o", [0.0, 0.0, 1000.0, 333.333]),
                ("n", [0.0, 333.333, 1000.0, 333.333]),
                ("f", [0.0, 666.667, 1000.0, 333.333]),
            ],
            &["o", "n", "f"],
            "down",
            true,
            Some("o"),
        ),
        (
            "row3-wrap-b-forward",
            &[
                ("a", [0.0, 0.0, 333.333, 1000.0]),
                ("b", [333.333, 0.0, 333.333, 1000.0]),
                ("c", [666.667, 0.0, 333.333, 1000.0]),
            ],
            &["a", "c", "b"],
            "down",
            true,
            Some("c"),
        ),
        (
            "row3-wrap-b-reverse",
            &[
                ("a", [0.0, 0.0, 333.333, 1000.0]),
                ("b", [333.333, 0.0, 333.333, 1000.0]),
                ("c", [666.667, 0.0, 333.333, 1000.0]),
            ],
            &["c", "a", "b"],
            "down",
            true,
            Some("c"),
        ),
        (
            "wrapped-tie-forward",
            &[("a", [0.0, 0.0, 500.0, 500.0]), ("b", [500.0, 0.0, 500.0, 500.0]), ("c", [0.0, 500.0, 1000.0, 500.0])],
            &["a", "b", "c"],
            "down",
            true,
            Some("b"),
        ),
        (
            "wrapped-tie-reverse",
            &[("a", [0.0, 0.0, 500.0, 500.0]), ("b", [500.0, 0.0, 500.0, 500.0]), ("c", [0.0, 500.0, 1000.0, 500.0])],
            &["b", "a", "c"],
            "down",
            true,
            Some("a"),
        ),
        (
            "row4-wrap-b-forward",
            &[
                ("a", [0.0, 0.0, 250.0, 1000.0]),
                ("b", [250.0, 0.0, 250.0, 1000.0]),
                ("c", [500.0, 0.0, 250.0, 1000.0]),
                ("d", [750.0, 0.0, 250.0, 1000.0]),
            ],
            &["a", "c", "d", "b"],
            "down",
            true,
            Some("c"),
        ),
        (
            "row4-wrap-b-reverse",
            &[
                ("a", [0.0, 0.0, 250.0, 1000.0]),
                ("b", [250.0, 0.0, 250.0, 1000.0]),
                ("c", [500.0, 0.0, 250.0, 1000.0]),
                ("d", [750.0, 0.0, 250.0, 1000.0]),
            ],
            &["d", "c", "a", "b"],
            "down",
            true,
            Some("c"),
        ),
        (
            "row4-wrap-c-forward",
            &[
                ("a", [0.0, 0.0, 250.0, 1000.0]),
                ("b", [250.0, 0.0, 250.0, 1000.0]),
                ("c", [500.0, 0.0, 250.0, 1000.0]),
                ("d", [750.0, 0.0, 250.0, 1000.0]),
            ],
            &["a", "b", "d", "c"],
            "down",
            true,
            Some("d"),
        ),
        (
            "row4-wrap-c-reverse",
            &[
                ("a", [0.0, 0.0, 250.0, 1000.0]),
                ("b", [250.0, 0.0, 250.0, 1000.0]),
                ("c", [500.0, 0.0, 250.0, 1000.0]),
                ("d", [750.0, 0.0, 250.0, 1000.0]),
            ],
            &["d", "b", "a", "c"],
            "down",
            true,
            Some("d"),
        ),
        (
            "row4-no-wrap-b",
            &[
                ("a", [0.0, 0.0, 250.0, 1000.0]),
                ("b", [250.0, 0.0, 250.0, 1000.0]),
                ("c", [500.0, 0.0, 250.0, 1000.0]),
                ("d", [750.0, 0.0, 250.0, 1000.0]),
            ],
            &["a", "c", "d", "b"],
            "down",
            false,
            None,
        ),
        (
            "row4-wrap-up-b",
            &[
                ("a", [0.0, 0.0, 250.0, 1000.0]),
                ("b", [250.0, 0.0, 250.0, 1000.0]),
                ("c", [500.0, 0.0, 250.0, 1000.0]),
                ("d", [750.0, 0.0, 250.0, 1000.0]),
            ],
            &["a", "c", "d", "b"],
            "up",
            true,
            Some("c"),
        ),
        (
            "row4-wrap-d",
            &[
                ("a", [0.0, 0.0, 250.0, 1000.0]),
                ("b", [250.0, 0.0, 250.0, 1000.0]),
                ("c", [500.0, 0.0, 250.0, 1000.0]),
                ("d", [750.0, 0.0, 250.0, 1000.0]),
            ],
            &["a", "b", "c", "d"],
            "down",
            true,
            Some("c"),
        ),
        (
            "row4-wrap-a",
            &[
                ("a", [0.0, 0.0, 250.0, 1000.0]),
                ("b", [250.0, 0.0, 250.0, 1000.0]),
                ("c", [500.0, 0.0, 250.0, 1000.0]),
                ("d", [750.0, 0.0, 250.0, 1000.0]),
            ],
            &["b", "c", "d", "a"],
            "down",
            true,
            Some("b"),
        ),
        (
            "sides-wrap-b-forward",
            &[
                ("a", [0.0, 0.0, 333.333, 500.0]),
                ("c", [0.0, 500.0, 333.333, 500.0]),
                ("b", [333.333, 0.0, 333.333, 1000.0]),
                ("d", [666.667, 0.0, 333.333, 500.0]),
                ("e", [666.667, 500.0, 333.333, 500.0]),
            ],
            &["a", "c", "d", "e", "b"],
            "down",
            true,
            Some("d"),
        ),
        (
            "sides-wrap-b-reverse",
            &[
                ("a", [0.0, 0.0, 333.333, 500.0]),
                ("c", [0.0, 500.0, 333.333, 500.0]),
                ("b", [333.333, 0.0, 333.333, 1000.0]),
                ("d", [666.667, 0.0, 333.333, 500.0]),
                ("e", [666.667, 500.0, 333.333, 500.0]),
            ],
            &["e", "d", "c", "a", "b"],
            "down",
            true,
            Some("d"),
        ),
        (
            "uneven-wrap-b-forward",
            &[("a", [0.0, 0.0, 100.0, 1000.0]), ("b", [100.0, 0.0, 500.0, 1000.0]), ("c", [600.0, 0.0, 400.0, 1000.0])],
            &["a", "c", "b"],
            "down",
            true,
            Some("a"),
        ),
        (
            "uneven-wrap-b-reverse",
            &[("a", [0.0, 0.0, 100.0, 1000.0]), ("b", [100.0, 0.0, 500.0, 1000.0]), ("c", [600.0, 0.0, 400.0, 1000.0])],
            &["c", "a", "b"],
            "down",
            true,
            Some("a"),
        ),
        (
            "uneven-right-wrap-b-forward",
            &[("a", [0.0, 0.0, 400.0, 1000.0]), ("b", [400.0, 0.0, 500.0, 1000.0]), ("c", [900.0, 0.0, 100.0, 1000.0])],
            &["a", "c", "b"],
            "down",
            true,
            Some("a"),
        ),
        (
            "uneven-right-wrap-b-reverse",
            &[("a", [0.0, 0.0, 400.0, 1000.0]), ("b", [400.0, 0.0, 500.0, 1000.0]), ("c", [900.0, 0.0, 100.0, 1000.0])],
            &["c", "a", "b"],
            "down",
            true,
            Some("a"),
        ),
        (
            "unvisited-tie",
            &[
                ("o", [0.0, 0.0, 1000.0, 500.0]),
                ("a", [0.0, 500.0, 333.333, 500.0]),
                ("b", [333.333, 500.0, 333.333, 500.0]),
                ("c", [666.667, 500.0, 333.333, 500.0]),
            ],
            &["o"],
            "down",
            true,
            Some("a"),
        ),
        (
            "start-before-cross-wrap",
            &[("l", [0.0, 0.0, 500.0, 1000.0]), ("r", [500.0, 0.0, 500.0, 1000.0]), ("g", [400.0, 600.0, 50.0, 100.0])],
            &["l", "g", "r"],
            "down",
            true,
            Some("l"),
        ),
        (
            "row3-float-wrap-b-forward",
            &[
                ("a", [0.0, 0.0, 333.333, 1000.0]),
                ("b", [333.333, 0.0, 333.333, 1000.0]),
                ("c", [666.667, 0.0, 333.333, 1000.0]),
                ("g", [0.0, 0.0, 333.333, 200.0]),
            ],
            &["a", "c", "g", "b"],
            "down",
            true,
            Some("g"),
        ),
        (
            "row3-float-wrap-b-reverse",
            &[
                ("a", [0.0, 0.0, 333.333, 1000.0]),
                ("b", [333.333, 0.0, 333.333, 1000.0]),
                ("c", [666.667, 0.0, 333.333, 1000.0]),
                ("g", [0.0, 0.0, 333.333, 200.0]),
            ],
            &["g", "c", "a", "b"],
            "down",
            true,
            Some("g"),
        ),
        (
            "stack-wrap-right-n",
            &[
                ("o", [0.0, 0.0, 1000.0, 333.333]),
                ("n", [0.0, 333.333, 1000.0, 333.333]),
                ("f", [0.0, 666.667, 1000.0, 333.333]),
            ],
            &["o", "f", "n"],
            "right",
            true,
            Some("f"),
        ),
        (
            "stack-wrap-left-n",
            &[
                ("o", [0.0, 0.0, 1000.0, 333.333]),
                ("n", [0.0, 333.333, 1000.0, 333.333]),
                ("f", [0.0, 666.667, 1000.0, 333.333]),
            ],
            &["o", "f", "n"],
            "left",
            true,
            Some("f"),
        ),
        (
            "tall-right-up-forward",
            &[("b", [0.0, 0.0, 500.0, 500.0]), ("c", [0.0, 500.0, 500.0, 500.0]), ("a", [500.0, 0.0, 500.0, 1000.0])],
            &["b", "c", "a"],
            "up",
            true,
            Some("c"),
        ),
        (
            "tall-right-up-reverse",
            &[("b", [0.0, 0.0, 500.0, 500.0]), ("c", [0.0, 500.0, 500.0, 500.0]), ("a", [500.0, 0.0, 500.0, 1000.0])],
            &["c", "b", "a"],
            "up",
            true,
            Some("c"),
        ),
        (
            "tall-right-down-forward",
            &[("b", [0.0, 0.0, 500.0, 500.0]), ("c", [0.0, 500.0, 500.0, 500.0]), ("a", [500.0, 0.0, 500.0, 1000.0])],
            &["b", "c", "a"],
            "down",
            true,
            Some("b"),
        ),
        (
            "tall-right-down-reverse",
            &[("b", [0.0, 0.0, 500.0, 500.0]), ("c", [0.0, 500.0, 500.0, 500.0]), ("a", [500.0, 0.0, 500.0, 1000.0])],
            &["c", "b", "a"],
            "down",
            true,
            Some("b"),
        ),
        (
            "tall-left-up-forward",
            &[("a", [0.0, 0.0, 500.0, 1000.0]), ("b", [500.0, 0.0, 500.0, 500.0]), ("c", [500.0, 500.0, 500.0, 500.0])],
            &["b", "c", "a"],
            "up",
            true,
            Some("c"),
        ),
        (
            "tall-left-up-reverse",
            &[("a", [0.0, 0.0, 500.0, 1000.0]), ("b", [500.0, 0.0, 500.0, 500.0]), ("c", [500.0, 500.0, 500.0, 500.0])],
            &["c", "b", "a"],
            "up",
            true,
            Some("c"),
        ),
        (
            "tall-left-down-forward",
            &[("a", [0.0, 0.0, 500.0, 1000.0]), ("b", [500.0, 0.0, 500.0, 500.0]), ("c", [500.0, 500.0, 500.0, 500.0])],
            &["b", "c", "a"],
            "down",
            true,
            Some("b"),
        ),
        (
            "tall-left-down-reverse",
            &[("a", [0.0, 0.0, 500.0, 1000.0]), ("b", [500.0, 0.0, 500.0, 500.0]), ("c", [500.0, 500.0, 500.0, 500.0])],
            &["c", "b", "a"],
            "down",
            true,
            Some("b"),
        ),
        (
            "float-tie-forward",
            &[
                ("l", [0.0, 0.0, 500.0, 1000.0]),
                ("r", [500.0, 0.0, 500.0, 1000.0]),
                ("f", [500.0, 100.0, 300.0, 300.0]),
            ],
            &["r", "f", "l"],
            "right",
            true,
            Some("f"),
        ),
        (
            "float-tie-reverse",
            &[
                ("l", [0.0, 0.0, 500.0, 1000.0]),
                ("r", [500.0, 0.0, 500.0, 1000.0]),
                ("f", [500.0, 100.0, 300.0, 300.0]),
            ],
            &["f", "r", "l"],
            "right",
            true,
            Some("r"),
        ),
        (
            "float-to-tiled",
            &[
                ("l", [0.0, 0.0, 500.0, 1000.0]),
                ("r", [500.0, 0.0, 500.0, 1000.0]),
                ("f", [600.0, 100.0, 200.0, 300.0]),
            ],
            &["l", "r", "f"],
            "left",
            true,
            Some("l"),
        ),
        (
            "float-straddle",
            &[
                ("l", [0.0, 0.0, 500.0, 1000.0]),
                ("r", [500.0, 0.0, 500.0, 1000.0]),
                ("f", [400.0, 100.0, 200.0, 300.0]),
            ],
            &["f", "r", "l"],
            "right",
            true,
            Some("r"),
        ),
        (
            "float-to-float",
            &[
                ("t", [0.0, 0.0, 1000.0, 1000.0]),
                ("f", [100.0, 100.0, 200.0, 200.0]),
                ("g", [600.0, 100.0, 200.0, 200.0]),
            ],
            &["t", "g", "f"],
            "right",
            true,
            Some("g"),
        ),
        (
            "float-inside-wrap",
            &[("t", [0.0, 0.0, 1000.0, 1000.0]), ("f", [100.0, 100.0, 200.0, 200.0])],
            &["f", "t"],
            "right",
            true,
            Some("f"),
        ),
        (
            "float-up-wrap",
            &[
                ("l", [0.0, 0.0, 500.0, 1000.0]),
                ("r", [500.0, 0.0, 500.0, 1000.0]),
                ("f", [600.0, 400.0, 200.0, 200.0]),
            ],
            &["l", "r", "f"],
            "up",
            true,
            Some("r"),
        ),
        (
            "minimized-float-forward",
            &[("l", [0.0, 0.0, 500.0, 1000.0]), ("r", [500.0, 0.0, 500.0, 1000.0])],
            &["r", "f", "l"],
            "right",
            true,
            Some("r"),
        ),
        (
            "minimized-float-reverse",
            &[("l", [0.0, 0.0, 500.0, 1000.0]), ("r", [500.0, 0.0, 500.0, 1000.0])],
            &["f", "r", "l"],
            "right",
            true,
            Some("r"),
        ),
        (
            "cover-from-tiled-forward",
            &[("l", [0.0, 0.0, 500.0, 1000.0]), ("r", [500.0, 0.0, 500.0, 1000.0]), ("f", [500.0, 0.0, 500.0, 1000.0])],
            &["r", "f", "l"],
            "right",
            true,
            Some("f"),
        ),
        (
            "cover-from-tiled-reverse",
            &[("l", [0.0, 0.0, 500.0, 1000.0]), ("r", [500.0, 0.0, 500.0, 1000.0]), ("f", [500.0, 0.0, 500.0, 1000.0])],
            &["f", "r", "l"],
            "right",
            true,
            Some("r"),
        ),
        (
            "cover-from-float",
            &[("l", [0.0, 0.0, 500.0, 1000.0]), ("r", [500.0, 0.0, 500.0, 1000.0]), ("f", [500.0, 0.0, 500.0, 1000.0])],
            &["l", "r", "f"],
            "left",
            true,
            Some("l"),
        ),
        (
            "cover-from-covered",
            &[("l", [0.0, 0.0, 500.0, 1000.0]), ("r", [500.0, 0.0, 500.0, 1000.0]), ("f", [500.0, 0.0, 500.0, 1000.0])],
            &["l", "f", "r"],
            "left",
            true,
            Some("l"),
        ),
        (
            "cover-float-wrap",
            &[("l", [0.0, 0.0, 500.0, 1000.0]), ("r", [500.0, 0.0, 500.0, 1000.0]), ("f", [500.0, 0.0, 500.0, 1000.0])],
            &["l", "r", "f"],
            "right",
            true,
            Some("l"),
        ),
        (
            "zoom-from-tiled",
            &[
                ("l", [0.0, 0.0, 500.0, 1000.0]),
                ("r", [500.0, 0.0, 500.0, 1000.0]),
                ("f", [600.0, 100.0, 200.0, 300.0]),
            ],
            &["r", "f", "l"],
            "right",
            true,
            Some("r"),
        ),
        (
            "zoom-from-float",
            &[
                ("l", [0.0, 0.0, 500.0, 1000.0]),
                ("r", [500.0, 0.0, 500.0, 1000.0]),
                ("f", [600.0, 100.0, 200.0, 300.0]),
            ],
            &["r", "l", "f"],
            "left",
            true,
            Some("l"),
        ),
    ];

    fn rect([x, y, w, h]: [f32; 4]) -> Rect {
        Rect { x, y, w, h }
    }

    #[::core::prelude::v1::test]
    fn every_probed_case_matches_the_server() {
        for (name, layout, order, direction, wrap, expected) in PROBED {
            let panes: Vec<_> = layout.iter().map(|(id, bounds)| (*id, rect(*bounds))).collect();
            let recent: Vec<_> = order.iter().rev().copied().collect();
            let direction = Direction::parse(direction).unwrap();
            assert_eq!(target(&panes, order.last().unwrap(), direction, *wrap, &recent), *expected, "{name}");
        }
    }

    #[::core::prelude::v1::test]
    fn a_tie_without_recency_keeps_pane_order() {
        let panes = [
            ("a", rect([0.0, 0.0, 500.0, 500.0])),
            ("b", rect([500.0, 0.0, 500.0, 500.0])),
            ("c", rect([0.0, 500.0, 1000.0, 500.0])),
        ];
        assert_eq!(target(&panes, "c", Direction::Up, false, &[]), Some("a"));
    }

    #[::core::prelude::v1::test]
    fn edges_within_rounding_still_tie() {
        let panes = [
            ("l", rect([0.0, 0.0, 500.0, 1000.0])),
            ("r", rect([501.0, 0.0, 499.0, 1000.0])),
            ("f", rect([500.0, 100.0, 300.0, 300.0])),
        ];
        assert_eq!(target(&panes, "l", Direction::Right, false, &["f", "r"]), Some("f"));
        assert_eq!(target(&panes, "l", Direction::Right, false, &["r", "f"]), Some("r"));
    }

    #[::core::prelude::v1::test]
    fn a_rounded_row_still_wraps_to_the_last_aligned_pane() {
        let panes = [
            ("a", rect([0.0, 0.0, 421.0, 800.0])),
            ("b", rect([421.0, 0.0, 422.0, 800.0])),
            ("c", rect([843.0, 0.0, 421.0, 800.0])),
        ];
        assert_eq!(target(&panes, "b", Direction::Down, true, &[]), Some("c"));
    }

    #[::core::prelude::v1::test]
    fn an_unknown_origin_or_direction_has_no_target() {
        let panes = [("a", rect([0.0, 0.0, 10.0, 10.0])), ("b", rect([10.0, 0.0, 10.0, 10.0]))];
        assert_eq!(target(&panes, "missing", Direction::Right, true, &[]), None);
        assert_eq!(Direction::parse("sideways"), None);
    }
}
