//! The server identifies a split by ordered leaves on opposite sides of its divider.

use serde_json::{Value, json};

use crate::view::SplitBalance;

/// The ratio is the before side's share, independent of which pane has focus.
/// Clients choose the leaves and compute the ratio in their own coordinate space.
pub struct PaneResize<'a> {
    pub direction: &'static str,
    pub before: &'a str,
    pub after: &'a str,
    pub ratio: f64,
}

impl PaneResize<'_> {
    pub const METHOD: &'static str = "session.resize_pane";

    pub fn payload(self, session: &str) -> Value {
        json!({
            "session_id": session,
            "direction": self.direction,
            "before_block_id": self.before,
            "after_block_id": self.after,
            "ratio": self.ratio,
        })
    }
}

impl<'a> From<SplitBalance<'a>> for PaneResize<'a> {
    fn from(split: SplitBalance<'a>) -> Self {
        Self { direction: split.direction, before: split.before, after: split.after, ratio: split.ratio }
    }
}
