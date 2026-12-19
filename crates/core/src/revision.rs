//! The Rex API revisions each revision-sensitive feature was qualified at; a feature stays off past its range.
#![allow(clippy::single_range_in_vec_init, reason = "a feature's list holds whole revision ranges, usually one")]

use std::ops::RangeInclusive;

/// The revisions at which one feature was qualified.
pub struct Qualified(&'static [RangeInclusive<u64>]);

impl Qualified {
    pub fn contains(&self, revision: u64) -> bool {
        self.0.iter().any(|range| range.contains(&revision))
    }
}

/// **Undo Close** sends the boolean `undoable` argument.
pub const UNDO_CLOSE_BOOLEAN: Qualified = Qualified(&[20..=32]);
/// **Undo Close** sends `undoable_for_secs`; from r33 the server ignores the boolean.
pub const UNDO_CLOSE_TIMED: Qualified = Qualified(&[33..=57]);
/// An empty session label resets the session to its generated name.
pub const GENERATED_SESSION_NAME: Qualified = Qualified(&[20..=57]);
/// **Show Pane in Its Own Window** needs keys addressed to the shown pane.
pub const PANE_WINDOW: Qualified = Qualified(&[20..=20, 24..=24, 30..=57]);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control::{API_MIN_REVISION, API_REVISION};

    const ALL: [(&str, Qualified); 4] = [
        ("UNDO_CLOSE_BOOLEAN", UNDO_CLOSE_BOOLEAN),
        ("UNDO_CLOSE_TIMED", UNDO_CLOSE_TIMED),
        ("GENERATED_SESSION_NAME", GENERATED_SESSION_NAME),
        ("PANE_WINDOW", PANE_WINDOW),
    ];

    #[test]
    fn every_range_lies_within_the_offered_revisions() {
        for (name, qualified) in ALL {
            for range in qualified.0 {
                assert!(range.start() <= range.end(), "{name} has an empty range {range:?}");
                assert!(*range.start() >= API_MIN_REVISION, "{name} starts below r{API_MIN_REVISION}: {range:?}");
                assert!(*range.end() <= API_REVISION, "{name} ends above r{API_REVISION}: {range:?}");
            }
        }
    }

    #[test]
    fn current_features_cover_the_offered_maximum() {
        for (name, qualified) in [
            ("UNDO_CLOSE_TIMED", UNDO_CLOSE_TIMED),
            ("GENERATED_SESSION_NAME", GENERATED_SESSION_NAME),
            ("PANE_WINDOW", PANE_WINDOW),
        ] {
            assert!(qualified.contains(API_REVISION), "{name} is not qualified at r{API_REVISION}");
        }
    }
}
