//! Navigation through Rex's focus history. Only confirmed stops are cached for replay.

use std::collections::VecDeque;

use anyhow::Context as _;
use serde_json::{Value, json};

const DEPTH: usize = 32;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Location {
    pub session: String,
    pub tab: String,
    pub pane: String,
}

impl Location {
    pub fn new(session: impl Into<String>, tab: impl Into<String>, pane: impl Into<String>) -> Self {
        Self { session: session.into(), tab: tab.into(), pane: pane.into() }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Back,
    Forward,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    Reverse(Option<u64>),
    Replay(Location),
}

#[derive(Debug, Default)]
pub struct FocusWalk {
    /// Confirmed locations, oldest first.
    entries: VecDeque<Location>,
    seed: Option<Location>,
    at: usize,
    /// The server frontier can outlive its cached location.
    older_cursor: Option<u64>,
}

impl FocusWalk {
    /// Use the displayed location only to seed a new walk. Subsequent views
    /// can move independently of the walk's position.
    pub fn plan(&mut self, direction: Direction, here: &Location) -> Option<Step> {
        if self.entries.is_empty() && direction == Direction::Back {
            self.seed.get_or_insert_with(|| here.clone());
        }
        match self.adjacent(direction) {
            Some(next) => Some(Step::Replay(self.entries[next].clone())),
            None if direction == Direction::Back => Some(Step::Reverse(self.older_cursor)),
            None => None,
        }
    }

    pub fn can_forward(&self) -> bool {
        self.adjacent(Direction::Forward).is_some()
    }

    pub fn discard_unconfirmed_seed(&mut self) {
        if self.seed.take().is_some() {
            self.older_cursor = None;
        }
    }

    /// A drag hover isn't a stop. Keep the current walk, or anchor a new
    /// walk at the confirmed return so an empty Back can't restart at the hover.
    pub fn returned_from_hover(&mut self, cursor: u64, origin: Location) {
        self.older_cursor.get_or_insert(cursor);
        if self.entries.is_empty() {
            self.seed = None;
            self.entries.push_back(origin);
        }
    }

    /// Accept a reply to the current reverse step. Even a skipped target
    /// advances the server frontier.
    pub fn reversed(&mut self, cursor: u64, target: Option<Location>) -> anyhow::Result<()> {
        // Cursors are opaque; their numeric order is not meaningful.
        anyhow::ensure!(self.older_cursor != Some(cursor), "Rex did not advance the focus history cursor");
        self.older_cursor = Some(cursor);
        if let Some(target) = target {
            if let Some(seed) = self.seed.take() {
                self.entries.push_back(seed);
            }
            if self.entries.len() == DEPTH {
                self.entries.pop_back();
            }
            self.entries.push_front(target);
            self.at = 0;
        }
        Ok(())
    }

    /// A gone target is removed without leaving the current location.
    pub fn replayed(&mut self, direction: Direction, gone: bool) {
        let Some(next) = self.adjacent(direction) else { return };
        if gone {
            self.entries.remove(next);
            if direction == Direction::Back {
                self.at -= 1;
            }
        } else {
            self.at = next;
        }
    }

    fn adjacent(&self, direction: Direction) -> Option<usize> {
        match direction {
            Direction::Back => self.at.checked_sub(1),
            Direction::Forward => (self.at + 1 < self.entries.len()).then_some(self.at + 1),
        }
    }
}

pub fn parse_reverse(reply: Value) -> anyhow::Result<Option<(u64, Location)>> {
    if !reply["reversed"].as_bool().context("Rex focus history reply has no valid reversed flag")? {
        return Ok(None);
    }
    let cursor = reply["cursor"].as_u64().context("Rex focus history reply has no valid cursor")?;
    let id = |field: &str| {
        reply[field]
            .as_str()
            .filter(|id| !id.is_empty())
            .with_context(|| format!("Rex focus history reply has no valid {field}"))
    };
    Ok(Some((cursor, Location::new(id("session_id")?, id("window_id")?, id("block_id")?))))
}

pub fn reverse_payload(cursor: Option<u64>) -> Value {
    match cursor {
        Some(cursor) => json!({"cursor": cursor}),
        None => json!({}),
    }
}

/// Reverse already moves focus. Check the cursor before accepting its destination.
pub fn reverse_reply(reply: Value, older: Option<u64>) -> anyhow::Result<Option<(u64, Location)>> {
    let result = parse_reverse(reply)?;
    anyhow::ensure!(
        result.as_ref().is_none_or(|(cursor, _)| Some(*cursor) != older),
        "the focus cursor did not advance"
    );
    Ok(result)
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

    #[test]
    fn walks_the_server_frontier_and_replays_exact_locations() {
        let (c, b, a, x) = (loc("c"), loc("b"), Location::new("s", "other-tab", "a"), Location::new("other", "t", "x"));
        let mut walk = FocusWalk::default();
        assert!(!walk.can_forward());
        assert_eq!(walk.plan(Back, &c), Some(Step::Reverse(None)));
        walk.reversed(12, Some(b.clone())).unwrap();
        assert_eq!(walk.plan(Back, &b), Some(Step::Reverse(Some(12))));
        walk.reversed(11, Some(a.clone())).unwrap();
        assert_eq!(walk.plan(Back, &a), Some(Step::Reverse(Some(11))));
        walk.reversed(10, Some(x.clone())).unwrap();
        replay(&mut walk, Forward, &x, &a);
        replay(&mut walk, Forward, &a, &b);
        replay(&mut walk, Forward, &b, &c);
        assert!(!walk.can_forward());
        replay(&mut walk, Back, &c, &b);
        replay(&mut walk, Back, &b, &a);
        replay(&mut walk, Back, &a, &x);
        assert_eq!(walk.plan(Back, &x), Some(Step::Reverse(Some(10))));
    }

    #[test]
    fn a_closed_cached_target_is_removed_in_either_direction() {
        let (a, b, c, x) = (loc("a"), loc("b"), loc("c"), loc("x"));
        let mut walk = FocusWalk::default();
        assert_eq!(walk.plan(Back, &c), Some(Step::Reverse(None)));
        walk.reversed(12, Some(b.clone())).unwrap();
        assert_eq!(walk.plan(Back, &b), Some(Step::Reverse(Some(12))));
        walk.reversed(11, Some(a.clone())).unwrap();
        assert_eq!(walk.plan(Back, &a), Some(Step::Reverse(Some(11))));
        walk.reversed(10, Some(x.clone())).unwrap();
        replay(&mut walk, Forward, &x, &a);
        assert_eq!(walk.plan(Back, &a), Some(Step::Replay(x)));
        walk.replayed(Back, true);
        assert_eq!(walk.plan(Back, &a), Some(Step::Reverse(Some(10))), "removing the oldest target keeps its cursor");
        assert_eq!(walk.plan(Forward, &a), Some(Step::Replay(b)));
        walk.replayed(Forward, true);
        replay(&mut walk, Forward, &a, &c);
        replay(&mut walk, Back, &c, &a);
        assert_eq!(walk.plan(Back, &a), Some(Step::Reverse(Some(10))));
    }

    #[test]
    fn a_return_from_hover_without_an_existing_walk_keeps_its_cursor_on_empty_back() {
        let a = loc("a");
        let mut walk = FocusWalk::default();
        walk.returned_from_hover(12, a.clone());
        assert_eq!(walk.plan(Back, &a), Some(Step::Reverse(Some(12))));
        walk.discard_unconfirmed_seed();
        assert_eq!(walk.plan(Back, &a), Some(Step::Reverse(Some(12))));
        assert!(!walk.can_forward());
    }

    #[test]
    fn skipped_reverse_targets_only_move_the_server_frontier() {
        let (c, b) = (loc("c"), loc("b"));
        let mut walk = FocusWalk::default();
        assert_eq!(walk.plan(Back, &c), Some(Step::Reverse(None)));
        walk.reversed(12, Some(b.clone())).unwrap();
        assert_eq!(walk.plan(Back, &b), Some(Step::Reverse(Some(12))));
        walk.reversed(11, None).unwrap();
        assert_eq!(walk.plan(Back, &b), Some(Step::Reverse(Some(11))));
        walk.reversed(10, None).unwrap();
        assert_eq!(walk.plan(Back, &b), Some(Step::Reverse(Some(10))));
        assert_eq!(parse_reverse(json!({"reversed": false})).unwrap(), None);
        // The displayed pane can already be the replay target after a view change.
        assert!(walk.can_forward());
        replay(&mut walk, Forward, &c, &c);
        replay(&mut walk, Back, &c, &b);
        assert_eq!(walk.plan(Back, &b), Some(Step::Reverse(Some(10))));
    }

    #[test]
    fn rejects_an_unchanged_cursor_without_recording_its_target() {
        let (c, b, a) = (loc("c"), loc("b"), loc("a"));
        let mut walk = FocusWalk::default();
        assert_eq!(walk.plan(Back, &c), Some(Step::Reverse(None)));
        walk.reversed(0, Some(b.clone())).unwrap();
        assert_eq!(walk.plan(Back, &b), Some(Step::Reverse(Some(0))));
        assert!(walk.reversed(0, Some(a)).is_err());
        assert!(walk.reversed(0, None).is_err());
        assert_eq!(walk.plan(Back, &b), Some(Step::Reverse(Some(0))));
        replay(&mut walk, Forward, &b, &c);
        replay(&mut walk, Back, &c, &b);
        walk.reversed(u64::MAX, None).unwrap();
        assert_eq!(walk.plan(Back, &b), Some(Step::Reverse(Some(u64::MAX))));
    }

    #[test]
    fn reverse_payload_contains_only_the_cursor_when_present() {
        assert_eq!(reverse_payload(None), json!({}));
        assert_eq!(reverse_payload(Some(0)), json!({"cursor": 0}));
        assert_eq!(reverse_payload(Some(u64::MAX)), json!({"cursor": u64::MAX}));
    }

    #[test]
    fn parses_only_complete_reverse_destinations() {
        let complete =
            json!({"reversed": true, "cursor": u64::MAX, "session_id": "s", "window_id": "t", "block_id": "b"});
        assert_eq!(parse_reverse(complete.clone()).unwrap(), Some((u64::MAX, loc("b"))));
        assert!(parse_reverse(Value::Null).is_err());
        for field in ["reversed", "cursor", "session_id", "window_id", "block_id"] {
            let mut reply = complete.clone();
            reply.as_object_mut().unwrap().remove(field);
            assert!(parse_reverse(reply).is_err(), "missing {field}");
        }
        for (field, invalid) in [
            ("reversed", json!("false")),
            ("cursor", json!(-1)),
            ("cursor", json!(1.0)),
            ("cursor", json!("1")),
            ("session_id", json!("")),
            ("window_id", json!(42)),
            ("block_id", json!(false)),
        ] {
            let mut reply = complete.clone();
            reply[field] = invalid;
            assert!(parse_reverse(reply).is_err(), "invalid {field}");
        }
    }

    #[test]
    fn bounds_cached_forward_steps_without_limiting_reverse() {
        let mut walk = FocusWalk::default();
        let numbered = |n: usize| loc(&n.to_string());
        let steps = DEPTH + 8;
        let mut here = numbered(0);
        let mut cursor = None;
        for n in 1..=steps {
            assert_eq!(walk.plan(Back, &here), Some(Step::Reverse(cursor)));
            let next_cursor = (steps - n) as u64;
            here = numbered(n);
            walk.reversed(next_cursor, Some(here.clone())).unwrap();
            cursor = Some(next_cursor);
            assert_eq!(walk.entries.len(), DEPTH.min(n + 1));
        }
        assert_eq!(walk.plan(Back, &here), Some(Step::Reverse(Some(0))));
        for n in (steps + 1 - DEPTH..steps).rev() {
            let target = numbered(n);
            replay(&mut walk, Forward, &here, &target);
            here = target;
        }
        assert!(!walk.can_forward());
        assert_eq!(walk.plan(Forward, &here), None);
    }
}
