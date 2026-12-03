use gpui_kit::{Modifiers, ScrollDelta, TouchPhase, px};

use crate::settings::{SidebarSwipeMode, ToolbarLayout};

use super::ScrollRoute;

const THRESHOLD: f32 = 80.0;
const LINE_EQUIVALENT: f32 = 16.0;

#[derive(Default)]
pub(crate) struct SidebarSwipe {
    stream: Stream,
    pinching: bool,
}

#[derive(Default)]
enum Stream {
    #[default]
    Content,
    Pending {
        block: String,
        route: ScrollRoute,
        open: bool,
        x: f32,
        y: f32,
    },
    Claimed,
}

#[derive(Clone, Copy)]
pub(super) struct Target<'a> {
    pub block: &'a str,
    pub route: ScrollRoute,
    pub layout: ToolbarLayout,
    pub open: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Outcome {
    Pass,
    Consume,
    Toggle,
}

impl SidebarSwipe {
    pub(crate) fn reset(&mut self) {
        self.stream = Stream::Content;
    }

    pub(crate) fn retire(&mut self, removed: impl FnOnce(&str) -> bool) {
        if let Stream::Pending { block, .. } = &self.stream
            && removed(block)
        {
            self.reset();
        }
    }

    pub(super) fn pinch(&mut self, phase: TouchPhase) {
        match phase {
            TouchPhase::Started => {
                self.pinching = true;
                self.reset();
            }
            TouchPhase::Ended | TouchPhase::Cancelled => self.pinching = false,
            TouchPhase::Moved => {}
        }
    }

    pub(crate) fn enabled(&self, mode: SidebarSwipeMode, modifiers: Modifiers) -> bool {
        !self.pinching
            && match mode {
                SidebarSwipeMode::Swipe => !modifiers.modified(),
                SidebarSwipeMode::OptionSwipe => modifiers == (Modifiers { alt: true, ..Modifiers::default() }),
                SidebarSwipeMode::Off => false,
            }
    }

    pub(super) fn claimed(&self) -> bool {
        matches!(self.stream, Stream::Claimed)
    }

    pub(super) fn pending(&self) -> bool {
        matches!(self.stream, Stream::Pending { .. })
    }

    pub(crate) fn in_progress(&self) -> bool {
        !matches!(self.stream, Stream::Content)
    }

    pub(crate) fn pending_on(&self, target: &str) -> bool {
        matches!(&self.stream, Stream::Pending { block, .. } if block == target)
    }

    pub(super) fn continues_on(&self, target: Option<Target<'_>>) -> bool {
        match (&self.stream, target) {
            (Stream::Pending { block, route, open, .. }, Some(target)) => {
                target.block == block && target.route == *route && target.open == *open
            }
            _ => false,
        }
    }

    pub(super) fn sample(&mut self, phase: TouchPhase, delta: ScrollDelta, target: Option<Target<'_>>) -> Outcome {
        let Some(target) = target else {
            self.reset();
            return Outcome::Pass;
        };
        let delta = delta.pixel_delta(px(LINE_EQUIVALENT));
        let (dx, dy) = (delta.x.as_f32(), delta.y.as_f32());
        if !dx.is_finite() || !dy.is_finite() {
            self.reset();
            return Outcome::Pass;
        }
        match phase {
            TouchPhase::Started => {
                self.reset();
                if dx == 0.0 || dx.abs() < 2.0 * dy.abs() {
                    return Outcome::Pass;
                }
                self.stream = Stream::Pending {
                    block: target.block.to_owned(),
                    route: target.route,
                    open: target.open,
                    x: 0.0,
                    y: 0.0,
                };
            }
            TouchPhase::Moved if self.continues_on(Some(target)) => {}
            _ => {
                self.reset();
                return Outcome::Pass;
            }
        }
        let Stream::Pending { x, y, .. } = &mut self.stream else { return Outcome::Pass };
        *x += dx;
        *y += dy.abs();
        // A reversal can undo progress without changing axes. Vertical travel
        // competes with each horizontal sample as well as the net distance.
        if !x.is_finite() || !y.is_finite() || dy.abs() > dx.abs() || *y > x.abs().max(THRESHOLD / 2.0) {
            self.reset();
            return Outcome::Pass;
        }
        if x.abs() < THRESHOLD || x.abs() < 2.0 * *y {
            return Outcome::Consume;
        }
        let opening = (*x > 0.0) != target.layout.is_right();
        self.stream = Stream::Claimed;
        if opening == target.open { Outcome::Consume } else { Outcome::Toggle }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Outcome::{Consume, Pass, Toggle};
    use TouchPhase::{Moved, Started};
    use gpui_kit::point;

    const LEFT: Target<'static> =
        Target { block: "pane", route: ScrollRoute::History, layout: ToolbarLayout::Left, open: false };

    fn pixels(x: f32, y: f32) -> ScrollDelta {
        ScrollDelta::Pixels(point(px(x), px(y)))
    }

    #[test]
    fn either_edge_opens_inward_and_closes_outward() {
        for (layout, inward) in [(ToolbarLayout::Left, 1.0), (ToolbarLayout::Right, -1.0)] {
            for open in [false, true] {
                for direction in [inward, -inward] {
                    let mut swipe = SidebarSwipe::default();
                    let target = Some(Target { layout, open, ..LEFT });
                    assert_eq!(swipe.sample(Started, pixels(79.0 * direction, 2.0), target), Consume);
                    assert!(!swipe.claimed());
                    assert_eq!(
                        swipe.sample(Moved, pixels(direction, 0.0), target),
                        if (direction == inward) != open { Toggle } else { Consume },
                    );
                    assert!(swipe.claimed());
                }
            }
        }
    }

    #[test]
    fn fractional_lines_use_fixed_units_and_reversal_subtracts_progress() {
        let mut swipe = SidebarSwipe::default();
        let target = Some(LEFT);
        for (phase, x, y, outcome) in [
            (Started, 3.0, 0.25, Consume),
            (Moved, -2.5, 0.25, Consume),
            (Moved, 4.25, 0.0, Consume),
            (Moved, 0.25, 0.0, Toggle),
        ] {
            assert_eq!(swipe.sample(phase, ScrollDelta::Lines(point(x, y)), target), outcome);
        }
    }

    #[test]
    fn ambiguous_invalid_and_interrupted_streams_stay_with_content() {
        let mut swipe = SidebarSwipe::default();
        let target = Some(LEFT);
        for first in [pixels(0.0, 7.0), pixels(10.0, 6.0), pixels(f32::INFINITY, 0.0), pixels(0.0, 0.0)] {
            assert_eq!(swipe.sample(Started, first, target), Pass);
            assert_eq!(swipe.sample(Moved, pixels(100.0, 0.0), target), Pass);
        }
        for (delta, moved_to) in [
            (pixels(1.0, 7.0), target),
            (pixels(f32::NAN, 1.0), target),
            (pixels(100.0, 0.0), None),
            (pixels(100.0, 0.0), Some(Target { block: "other", ..LEFT })),
            (pixels(100.0, 0.0), Some(Target { route: ScrollRoute::Precise, ..LEFT })),
            (pixels(100.0, 0.0), Some(Target { open: true, ..LEFT })),
        ] {
            assert_eq!(swipe.sample(Started, pixels(20.0, 0.0), target), Consume);
            assert_eq!(swipe.sample(Moved, delta, moved_to), Pass);
            assert_eq!(swipe.sample(Moved, pixels(100.0, 0.0), target), Pass);
        }
        for phase in [TouchPhase::Ended, TouchPhase::Cancelled] {
            assert_eq!(swipe.sample(Started, pixels(60.0, 0.0), target), Consume);
            assert_eq!(swipe.sample(phase, pixels(0.0, 0.0), target), Pass);
            assert_eq!(swipe.sample(Moved, pixels(100.0, 0.0), target), Pass);
            assert_eq!(swipe.sample(Started, pixels(20.0, 0.0), target), Consume);
        }
    }

    #[test]
    fn only_the_configured_exact_modifiers_match_and_pinch_blocks_swipe() {
        use SidebarSwipeMode::{Off, OptionSwipe, Swipe};
        let mut swipe = SidebarSwipe::default();
        let plain = Modifiers::default();
        let alt = Modifiers { alt: true, ..plain };
        for (mode, unmodified, alt_alone) in [(Swipe, true, false), (OptionSwipe, false, true), (Off, false, false)] {
            assert_eq!(swipe.enabled(mode, plain), unmodified);
            assert_eq!(swipe.enabled(mode, alt), alt_alone);
            for mods in [
                Modifiers { shift: true, ..plain },
                Modifiers { shift: true, ..alt },
                Modifiers { control: true, ..alt },
                Modifiers { platform: true, ..plain },
                Modifiers { function: true, ..plain },
            ] {
                assert!(!swipe.enabled(mode, mods));
            }
        }
        swipe.pinch(Started);
        assert!(!swipe.enabled(Swipe, plain));
        swipe.pinch(TouchPhase::Ended);
        assert!(swipe.enabled(Swipe, plain));
    }
}
