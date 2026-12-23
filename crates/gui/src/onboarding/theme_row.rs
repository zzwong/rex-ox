//! Where the walkthrough's theme row is scrolled to. Opening the step puts the
//! picked theme in the middle; picking another scrolls to it.

use std::time::Instant;

use gpui_kit::{ScrollHandle, point, px};

use super::{CARD_PADDING, CHOICE_GAP, stops::RING};
use crate::{
    motion::{Spring, Style, THEME_ROW},
    settings_window::kit::THEME_TILE_W,
};

const TILE_STEP: f32 = THEME_TILE_W + CHOICE_GAP;

/// The scroll offset that puts tile `index` of `count` in the middle of a row
/// `width` wide, or as near as the row's ends allow.
pub(super) fn centered(index: usize, count: usize, width: f32) -> f32 {
    let content = 2.0 * CARD_PADDING + count as f32 * TILE_STEP - CHOICE_GAP;
    let left = CARD_PADDING + index as f32 * TILE_STEP - (width - THEME_TILE_W) / 2.0;
    -left.min(content - width).max(0.0)
}

/// Whether tile `index`, with a ring around it, is wholly in a row `width` wide scrolled to `offset`.
fn in_view(index: usize, offset: f32, width: f32) -> bool {
    let left = CARD_PADDING + index as f32 * TILE_STEP + offset;
    left - RING >= 0.0 && left + THEME_TILE_W + RING <= width
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Want {
    Rest,
    Place,
    Travel,
    /// Travel only if the picked tile is out of view.
    Show,
}

pub(super) struct RowMotion {
    pub want: Want,
    target: Option<usize>,
    x: Spring,
}

impl RowMotion {
    pub fn new() -> Self {
        Self { want: Want::Place, target: None, x: Spring::pixels(0.0, THEME_ROW) }
    }

    /// Goes to tile `target` if it isn't where the row last went, or, with
    /// `show`, if it is out of view.
    pub fn aim(&mut self, target: Option<usize>, show: bool) {
        let changed = std::mem::replace(&mut self.target, target) != target;
        if self.want == Want::Rest && (changed || show) {
            self.want = if changed { Want::Travel } else { Want::Show };
        }
    }

    /// Scrolls a row of `count` tiles, `width` wide, and says whether it has further to go.
    pub fn step(&mut self, scroll: &ScrollHandle, count: usize, width: f32, style: Style, now: Instant) -> bool {
        let at = scroll.offset();
        let goal = self.target.map(|i| centered(i, count, width));
        if self.want == Want::Show && self.target.is_some_and(|i| in_view(i, at.x.as_f32(), width)) {
            self.want = Want::Rest;
        }
        match (std::mem::replace(&mut self.want, Want::Rest), goal) {
            (Want::Place, goal) => {
                self.x.snap(goal.unwrap_or(0.0));
                scroll.set_offset(point(px(self.x.value()), at.y));
            }
            (Want::Travel | Want::Show, Some(goal)) => {
                self.x.snap(at.x.as_f32());
                self.x.set(goal);
            }
            // The user has scrolled the row, so it is theirs now.
            _ if (at.x.as_f32() - self.x.value()).abs() > 1.0 => self.x.snap(at.x.as_f32()),
            _ => {}
        }
        if !self.x.settled() {
            scroll.set_offset(point(px(self.x.step(style, now)), at.y));
        }
        !self.x.settled()
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    const WIDTH: f32 = 560.0;

    fn at(scroll: &ScrollHandle) -> f32 {
        scroll.offset().x.as_f32()
    }

    /// A row at rest on the middle of twelve themes.
    fn settled(style: Style, now: Instant) -> (RowMotion, ScrollHandle, f32) {
        let (mut row, scroll) = (RowMotion::new(), ScrollHandle::new());
        let goal = centered(5, 12, WIDTH);
        row.aim(Some(5), false);
        assert!(!row.step(&scroll, 12, WIDTH, style, now), "opening the step must not animate");
        assert_eq!(at(&scroll), goal);
        (row, scroll, goal)
    }

    #[test]
    fn a_tile_is_centered_unless_the_row_ends_first() {
        let content = 2.0 * CARD_PADDING + 12.0 * TILE_STEP - CHOICE_GAP;
        assert_eq!(centered(0, 12, WIDTH), 0.0);
        assert_eq!(centered(11, 12, WIDTH), WIDTH - content);
        let x = centered(5, 12, WIDTH);
        let middle = CARD_PADDING + 5.0 * TILE_STEP + THEME_TILE_W / 2.0 + x;
        assert_eq!(middle, WIDTH / 2.0);
        assert_eq!(centered(1, 2, WIDTH), 0.0, "a row that fits stays put");
    }

    #[test]
    fn a_pick_travels_to_the_middle_on_time() {
        let start = Instant::now();
        let (mut row, scroll, from) = settled(Style::Snappy, start);
        let goal = centered(7, 12, WIDTH);
        row.aim(Some(7), false);
        assert!(row.step(&scroll, 12, WIDTH, Style::Snappy, start));
        let first = at(&scroll);
        assert!(first < from && first > goal, "{first} is not between {from} and {goal}");
        assert!(row.step(&scroll, 12, WIDTH, Style::Snappy, start + Duration::from_millis(100)));
        assert!(!row.step(&scroll, 12, WIDTH, Style::Snappy, start + Duration::from_millis(170)));
        assert_eq!(at(&scroll), goal);
    }

    #[test]
    fn a_pick_with_motion_off_is_a_cut() {
        let start = Instant::now();
        let (mut row, scroll, _) = settled(Style::Off, start);
        let goal = centered(7, 12, WIDTH);
        row.aim(Some(7), false);
        assert!(!row.step(&scroll, 12, WIDTH, Style::Off, start));
        assert_eq!(at(&scroll), goal);
    }

    #[test]
    fn scrolling_by_hand_ends_the_travel() {
        let start = Instant::now();
        let (mut row, scroll, _) = settled(Style::Snappy, start);
        row.aim(Some(9), false);
        assert!(row.step(&scroll, 12, WIDTH, Style::Snappy, start));
        scroll.set_offset(point(px(-40.0), px(0.0)));
        assert!(!row.step(&scroll, 12, WIDTH, Style::Snappy, start + Duration::from_millis(16)));
        assert_eq!(at(&scroll), -40.0);
    }
}
