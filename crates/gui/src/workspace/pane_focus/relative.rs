use crate::split::Placement;

/// Rex ignores zoom and gaps, so tiled and floating edges at one layout fraction can tie.
pub(in crate::workspace) fn directional_stage(
    window: &serde_json::Value,
    area: gpui_kit::Bounds<gpui_kit::Pixels>,
) -> Placement {
    crate::split::place_window_unzoomed(window, area, 0.0)
}

/// Picks the pane the server would from the stage's geometry, starting at `origin` rather than Rex's focus.
pub(in crate::workspace) fn directional_pane<'a>(
    stage: &'a Placement,
    origin: &str,
    direction: &str,
    wrap: bool,
    displayed: impl Fn(&str) -> bool,
    recent: &[&str],
) -> Option<&'a str> {
    use rex_core::focus_direction::{Direction, Rect, target};
    let panes: Vec<_> = stage
        .panes
        .iter()
        .filter(|(pane, _)| pane == origin || displayed(pane))
        .map(|(pane, r)| {
            let rect = Rect {
                x: r.origin.x.as_f32(),
                y: r.origin.y.as_f32(),
                w: r.size.width.as_f32(),
                h: r.size.height.as_f32(),
            };
            (pane.as_str(), rect)
        })
        .collect();
    target(&panes, origin, Direction::parse(direction)?, wrap, recent)
}

pub(super) fn cycle<'a>(ids: &[&'a str], origin: &str, forward: bool, wrap: bool) -> Option<&'a str> {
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

#[cfg(test)]
mod tests {
    use gpui_kit::{Bounds, point, px, size};

    use super::directional_pane;
    use crate::history::{History, Location};
    use crate::split::Placement;

    fn bounds(x: f32, y: f32, w: f32, h: f32) -> Bounds<gpui_kit::Pixels> {
        Bounds { origin: point(px(x), px(y)), size: size(px(w), px(h)) }
    }

    fn abc() -> Placement {
        Placement {
            panes: vec![
                ("a".into(), bounds(0.0, 0.0, 100.0, 100.0)),
                ("b".into(), bounds(100.0, 0.0, 100.0, 100.0)),
                ("c".into(), bounds(0.0, 100.0, 200.0, 100.0)),
            ],
            ..Default::default()
        }
    }

    fn stack() -> Placement {
        Placement {
            panes: vec![
                ("o".into(), bounds(0.0, 0.0, 200.0, 100.0)),
                ("n".into(), bounds(0.0, 100.0, 200.0, 100.0)),
                ("f".into(), bounds(0.0, 200.0, 200.0, 100.0)),
            ],
            ..Default::default()
        }
    }

    fn walk_history(older: &str, last: &str) -> History {
        let mut history = History::default();
        for pane in [older, last, "c"] {
            history.note(Some(Location::new("s", "t", pane)));
        }
        history
    }

    #[::core::prelude::v1::test]
    fn directional_focus_tie_prefers_the_recent_pane() {
        let stage = abc();
        for (older, last, expected) in [("a", "b", "b"), ("b", "a", "a")] {
            let history = walk_history(older, last);
            let recent = history.recent_panes("s", "t");
            assert_eq!(directional_pane(&stage, "c", "up", true, |_| true, &recent), Some(expected));
        }
    }

    #[::core::prelude::v1::test]
    fn directional_focus_tie_uses_the_current_history_entry() {
        let stage = abc();
        let mut history = History::default();
        history.note(Some(Location::new("s", "t", "b")));
        let recent = history.recent_panes("s", "t");
        assert_eq!(directional_pane(&stage, "c", "up", true, |_| true, &recent), Some("b"));
    }

    #[::core::prelude::v1::test]
    fn directional_focus_tie_without_history_keeps_pane_order() {
        let stage = abc();
        assert_eq!(directional_pane(&stage, "c", "up", true, |_| true, &[]), Some("a"));
    }

    #[::core::prelude::v1::test]
    fn directional_focus_prefers_a_nearer_pane_over_a_recent_one() {
        let stage = stack();
        let mut history = History::default();
        history.note(Some(Location::new("s", "t", "f")));
        history.note(Some(Location::new("s", "t", "o")));
        let recent = history.recent_panes("s", "t");
        assert_eq!(directional_pane(&stage, "o", "down", false, |_| true, &recent), Some("n"));
    }

    #[::core::prelude::v1::test]
    fn directional_focus_crosses_layers_and_skips_panes_shown_elsewhere() {
        let stage = Placement {
            panes: vec![
                ("l".into(), bounds(0.0, 0.0, 500.0, 1000.0)),
                ("r".into(), bounds(500.0, 0.0, 500.0, 1000.0)),
                ("f".into(), bounds(500.0, 100.0, 300.0, 300.0)),
            ],
            ..Default::default()
        };
        assert_eq!(directional_pane(&stage, "l", "right", true, |_| true, &["l", "f", "r"]), Some("f"));
        assert_eq!(directional_pane(&stage, "f", "left", true, |_| true, &[]), Some("l"));
        assert_eq!(directional_pane(&stage, "l", "right", true, |pane| pane != "f", &["l", "f", "r"]), Some("r"));
    }
}
