//! The Rex API revisions each revision-sensitive feature was qualified at; a feature stays off past its range.
#![allow(clippy::single_range_in_vec_init, reason = "a feature's list holds whole revision ranges, usually one")]

use std::ops::RangeInclusive;

use crate::control::{API_MIN_REVISION, API_REVISION};

/// The revisions at which one feature was qualified.
pub struct Qualified(&'static [RangeInclusive<u64>]);

impl Qualified {
    // Checked at compile time so a range outside the offered revisions can't be declared.
    const fn new(ranges: &'static [RangeInclusive<u64>]) -> Self {
        let mut i = 0;
        while i < ranges.len() {
            let (start, end) = (*ranges[i].start(), *ranges[i].end());
            assert!(API_MIN_REVISION <= start && start <= end && end <= API_REVISION);
            i += 1;
        }
        Self(ranges)
    }

    pub fn contains(&self, revision: u64) -> bool {
        self.0.iter().any(|range| range.contains(&revision))
    }
}

/// **Undo Close** sends the boolean `undoable` argument.
pub const UNDO_CLOSE_BOOLEAN: Qualified = Qualified::new(&[20..=32]);
/// **Undo Close** sends `undoable_for_secs`; from r33 the server ignores the boolean.
pub const UNDO_CLOSE_TIMED: Qualified = Qualified::new(&[33..=75]);
/// An empty session label resets the session to its generated name.
pub const GENERATED_SESSION_NAME: Qualified = Qualified::new(&[20..=75]);
/// **Show Pane in Its Own Window** needs keys addressed to the shown pane.
pub const PANE_WINDOW: Qualified = Qualified::new(&[20..=20, 24..=24, 30..=75]);

/// A local pairing helper can open the remote terminal's data-only guest tunnel.
pub const GUEST_TERMINAL: Qualified = Qualified::new(&[67..=75]);

/// The server copies dropped files and folders to a terminal's machine and types their paths.
pub const TERMINAL_DROP: Qualified = Qualified::new(&[51..=75]);
/// A terminal claiming `text/plain` can receive a single paste over a data stream.
pub const TERMINAL_TEXT_DROP: Qualified = Qualified::new(&[69..=75]);

/// Browser refs and pathless shell and browser drops across pane hosts.
pub const BROWSER_COPY: Qualified = Qualified::new(&[69..=75]);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn current_features_cover_the_offered_maximum() {
        for (name, qualified) in [
            ("UNDO_CLOSE_TIMED", UNDO_CLOSE_TIMED),
            ("GENERATED_SESSION_NAME", GENERATED_SESSION_NAME),
            ("PANE_WINDOW", PANE_WINDOW),
            ("TERMINAL_DROP", TERMINAL_DROP),
            ("TERMINAL_TEXT_DROP", TERMINAL_TEXT_DROP),
            ("GUEST_TERMINAL", GUEST_TERMINAL),
            ("BROWSER_COPY", BROWSER_COPY),
        ] {
            assert!(qualified.contains(API_REVISION), "{name} is not qualified at r{API_REVISION}");
        }
    }
}
