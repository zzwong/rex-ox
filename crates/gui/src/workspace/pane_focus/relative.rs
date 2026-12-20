use rex_core::{focus_direction, view::Window};

use super::super::Workspace;

impl Workspace {
    pub(in crate::workspace) fn directional_pane<'v>(
        &self,
        tab: Window<'v>,
        origin: &str,
        direction: &str,
        wrap: bool,
        recent: &[&str],
    ) -> Option<&'v str> {
        let blocks = self.directional_blocks();
        let surface = self.entered_presenter();
        focus_direction::target(
            tab,
            self.stage_layer().map(|(layer, _)| layer),
            origin,
            focus_direction::Direction::parse(direction)?,
            wrap,
            |id| blocks.get(id) == Some(&surface),
            recent,
        )
    }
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
    use rex_core::focus_direction::{Direction, target};
    use serde_json::{Value, json};

    use super::Window;
    use crate::history::{History, Location};

    fn tiled(layout: Value) -> Value {
        json!({"layers": [{"kind": "tiled", "layout": layout}]})
    }

    fn leaf(id: &str) -> Value {
        json!({"block_id": id})
    }

    fn split(direction: &str, ratio: f64, before: Value, after: Value) -> Value {
        json!({"split": {"direction": direction, "ratio": ratio, "before": before, "after": after}})
    }

    fn abc() -> Value {
        tiled(split("vertical", 0.5, split("horizontal", 0.5, leaf("a"), leaf("b")), leaf("c")))
    }

    fn walk_history(older: &str, last: &str) -> History {
        let mut history = History::default();
        for pane in [older, last, "c"] {
            history.note(Some(Location::new("s", "t", pane)));
        }
        history
    }

    #[test]
    fn directional_focus_tie_prefers_the_recent_pane() {
        let tab = abc();
        for (older, last, expected) in [("a", "b", "b"), ("b", "a", "a")] {
            let history = walk_history(older, last);
            let recent = history.recent_panes("s", "t");
            assert_eq!(target(Window::of(&tab), None, "c", Direction::Up, true, |_| true, &recent), Some(expected));
        }
    }

    #[test]
    fn directional_focus_tie_uses_the_current_history_entry() {
        let tab = abc();
        let mut history = History::default();
        history.note(Some(Location::new("s", "t", "b")));
        let recent = history.recent_panes("s", "t");
        assert_eq!(target(Window::of(&tab), None, "c", Direction::Up, true, |_| true, &recent), Some("b"));
    }

    #[test]
    fn directional_focus_tie_without_history_keeps_pane_order() {
        let tab = abc();
        assert_eq!(target(Window::of(&tab), None, "c", Direction::Up, true, |_| true, &[]), Some("a"));
    }

    #[test]
    fn directional_focus_prefers_a_nearer_pane_over_a_recent_one() {
        let tab = tiled(split("vertical", 1.0 / 3.0, leaf("o"), split("vertical", 0.5, leaf("n"), leaf("f"))));
        let mut history = History::default();
        history.note(Some(Location::new("s", "t", "f")));
        history.note(Some(Location::new("s", "t", "o")));
        let recent = history.recent_panes("s", "t");
        assert_eq!(target(Window::of(&tab), None, "o", Direction::Down, false, |_| true, &recent), Some("n"));
    }
}
