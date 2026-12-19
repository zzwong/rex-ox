//! Recent panes for Go to Anything.

use std::collections::VecDeque;

pub use rex_core::focus_history::{
    Direction, FocusWalk, Location, Step, parse_reverse, reverse_payload, reverse_reply,
};

const DEPTH: usize = 32;

/// Recent displayed panes, independent of the focus walk.
#[derive(Debug, Default)]
pub struct History {
    entries: VecDeque<Location>,
    at: usize,
}

impl History {
    pub fn note(&mut self, here: Option<Location>) {
        let Some(here) = here else { return };
        if self.entries.get(self.at) == Some(&here) {
            return;
        }
        self.entries.truncate(self.at + 1);
        if self.entries.len() == DEPTH {
            self.entries.pop_front();
        }
        self.entries.push_back(here);
        self.at = self.entries.len() - 1;
    }

    /// Rank local recents relative to the place now shown, not the last RPC.
    pub fn arrived(&mut self, here: Location, direction: Direction) {
        if self.entries.get(self.at) == Some(&here) {
            return;
        }
        let matches = |i: &usize| self.entries[*i].session == here.session && self.entries[*i].pane == here.pane;
        let previous = match direction {
            Direction::Back => (0..self.at).rev().find(matches),
            Direction::Forward => (self.at + 1..self.entries.len()).find(matches),
        };
        if let Some(at) = previous {
            self.entries[at] = here;
            self.at = at;
        } else {
            self.at = match direction {
                Direction::Back => self.at,
                Direction::Forward => (self.at + 1).min(self.entries.len()),
            };
            self.entries.insert(self.at, here);
            if self.entries.len() > DEPTH {
                if self.at > DEPTH / 2 {
                    self.entries.pop_front();
                    self.at -= 1;
                } else {
                    self.entries.pop_back();
                }
            }
        }
    }

    pub(crate) fn adjacent(&self, direction: Direction, shown: impl Fn(&Location) -> bool) -> Option<&Location> {
        match direction {
            Direction::Back => self.entries.iter().take(self.at).rev().find(|place| shown(place)),
            Direction::Forward => self.entries.iter().skip(self.at + 1).find(|place| shown(place)),
        }
    }

    /// Older places nearest first, then the ones Back left ahead of it.
    pub fn recent(&self) -> impl Iterator<Item = &Location> {
        self.entries.iter().take(self.at).rev().chain(self.entries.iter().skip(self.at + 1))
    }

    /// Pane IDs seen in one tab, newest first; the caller drops the origin.
    pub(crate) fn recent_panes(&self, session: &str, tab: &str) -> Vec<&str> {
        let mut panes = Vec::new();
        for place in self.entries.get(self.at).into_iter().chain(self.recent()) {
            if place.session == session && place.tab == tab && !panes.contains(&place.pane.as_str()) {
                panes.push(place.pane.as_str());
            }
        }
        panes
    }
}

#[cfg(test)]
mod tests {
    use super::{Direction::*, *};

    fn loc(pane: &str) -> Location {
        Location::new("s", "t", pane)
    }

    fn replay(walk: &mut FocusWalk, direction: Direction, here: &Location, target: &Location) {
        assert_eq!(walk.plan(direction, here), Some(Step::Replay(target.clone())));
        walk.replayed(direction, false);
    }

    #[::core::prelude::v1::test]
    fn passive_views_leave_the_walk_intact_until_a_deliberate_reset() {
        let (c, b, d) = (loc("c"), loc("b"), Location::new("other", "t", "d"));
        let mut history = History::default();
        let mut walk = FocusWalk::default();
        history.note(Some(c.clone()));
        assert_eq!(walk.plan(Forward, &d), None);
        assert_eq!(walk.plan(Back, &c), Some(Step::Reverse(None)));
        walk.reversed(12, Some(b.clone())).unwrap();
        for shown in [&b, &b, &d, &d] {
            history.note(Some(shown.clone()));
        }
        assert!(history.recent().eq([&b, &c]));
        assert_eq!(walk.plan(Back, &d), Some(Step::Reverse(Some(12))));
        replay(&mut walk, Forward, &d, &c);
        replay(&mut walk, Back, &c, &b);
        assert!(walk.can_forward());
        walk = FocusWalk::default();
        assert!(!walk.can_forward());
        assert_eq!(walk.plan(Back, &d), Some(Step::Reverse(None)));
        walk.reversed(12, Some(b.clone())).unwrap();
        replay(&mut walk, Forward, &b, &d);
        assert!(history.recent().eq([&b, &c]));
    }

    #[::core::prelude::v1::test]
    fn recent_panes_exclude_the_current_visit_and_merge_repeated_views() {
        let mut history = History::default();
        let (a, b, other) = (loc("a"), loc("b"), Location::new("other", "t", "a"));
        assert_eq!(history.recent().next(), None);
        for shown in [&a, &b, &b, &other, &a] {
            history.note(Some(shown.clone()));
        }
        history.note(None);
        assert!(history.recent().eq([&other, &b, &a]));
    }

    #[::core::prelude::v1::test]
    fn picker_still_ranks_older_visits_before_what_back_left_ahead() {
        let (a, b, c) = (loc("a"), loc("b"), loc("c"));
        let mut history = History::default();
        for place in [&a, &b, &c] {
            history.note(Some(place.clone()));
        }
        history.arrived(b.clone(), Back);
        assert!(history.recent().eq([&a, &c]));
        history.arrived(c, Forward);
        assert!(history.recent().eq([&b, &a]));
    }

    #[::core::prelude::v1::test]
    fn recent_panes_filter_by_session_and_tab_and_deduplicate() {
        let mut history = History::default();
        let places = [
            Location::new("s", "t", "a"),
            Location::new("other", "t", "x"),
            Location::new("s", "other-tab", "y"),
            Location::new("s", "t", "b"),
            Location::new("s", "t", "a"),
            Location::new("s", "t", "c"),
        ];
        for place in places {
            history.note(Some(place));
        }
        assert_eq!(history.recent_panes("s", "t"), ["c", "a", "b"]);
    }

    #[::core::prelude::v1::test]
    fn recent_panes_keep_the_newest_visits() {
        let mut history = History::default();
        let numbered = |n: usize| loc(&n.to_string());
        for n in 0..DEPTH + 8 {
            history.note(Some(numbered(n)));
        }
        assert!(history.recent().cloned().eq((8..DEPTH + 7).rev().map(numbered)));
    }
}
