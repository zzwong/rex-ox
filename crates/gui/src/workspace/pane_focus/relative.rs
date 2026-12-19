use crate::split::Placement;

/// Compare panes in the origin's layer using the stage's geometry, not Rex's current focus.
pub(in crate::workspace) fn directional_pane<'a>(
    stage: &'a Placement,
    origin: &str,
    direction: &str,
    wrap: bool,
    displayed: impl Fn(&str) -> bool,
    recent: &[&str],
) -> Option<&'a str> {
    use gpui_kit::{Bounds, Pixels};
    let axes = |r: Bounds<Pixels>| {
        let (x, y, w, h) = (r.origin.x.as_f32(), r.origin.y.as_f32(), r.size.width.as_f32(), r.size.height.as_f32());
        match direction {
            "left" => (-x - w, -x, y, y + h),
            "right" => (x, x + w, y, y + h),
            "up" => (-y - h, -y, x, x + w),
            _ => (y, y + h, x, x + w),
        }
    };
    let (_, end, cross_start, cross_end) = axes(stage.bounds_of(origin)?);
    let layer = |pane: &str| stage.float_of(pane).map(|f| &f.layer);
    let from_layer = layer(origin);
    stage
        .panes
        .iter()
        .filter_map(|(pane, rect)| {
            if pane == origin || layer(pane) != from_layer || !displayed(pane) {
                return None;
            }
            let (start, _, low, high) = axes(*rect);
            if low >= cross_end || high <= cross_start {
                return None;
            }
            let behind = start + 0.01 < end;
            let rank = recent.iter().position(|seen| *seen == pane).unwrap_or(usize::MAX);
            (!behind || wrap).then_some((behind, start, rank, pane.as_str()))
        })
        .min_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)).then_with(|| a.2.cmp(&b.2)))
        .map(|(_, _, _, pane)| pane)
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
}
