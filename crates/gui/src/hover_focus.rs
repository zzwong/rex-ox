//! Focus follows mouse: the pane the pointer moves into takes focus.
//!
//! Focus moves when the pointer crosses into a pane, judged by where it was
//! and where it is against the panes as they lie now. A pane that opens,
//! moves or is switched to under a pointer at rest therefore takes nothing,
//! and neither does a pointer that wanders inside the pane it is in after
//! the keyboard moved focus elsewhere. Coming into the window from outside
//! is a crossing once the pointer moves on from where it came in, so a
//! window raised under a pointer at rest takes nothing either. A crossing
//! made while something else has the pointer (a button held, a menu or the
//! palette up, the window in the background) is not made up for afterwards.
//!
//! The pane is focused once the pointer comes to rest in it, so crossing one
//! pane on the way to another asks the server to focus only the last. A
//! pointer drifting by a few pixels counts as at rest: a hand on a mouse is
//! never quite still, and a time limit alone would focus a large pane that
//! was crossed at an ordinary speed.

use std::time::{Duration, Instant};

use gpui_kit::{Bounds, Context, Pixels, Point};

use crate::workspace::Workspace;

/// How long the pointer rests in a pane before it takes focus.
const REST: Duration = Duration::from_millis(50);
/// How far, in pixels, a pointer at rest may drift.
const SLOP: f32 = 4.0;

/// What keeps focus where it is, whatever the pointer does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Gate {
    pub enabled: bool,
    /// A button is down: a selection, a divider, a float or a tab dragged,
    /// or a click on its way.
    pub button_down: bool,
    /// The palette, a menu, a popover, find, a rename field, copy mode or a
    /// question has the keys or the pointer.
    pub overlay: bool,
    pub window_active: bool,
    /// The pointer is over the panes, not over something drawn on them such
    /// as a toast or the toolbar.
    pub over_panes: bool,
}

impl Gate {
    pub fn open(self) -> bool {
        self.enabled && !self.button_down && !self.overlay && self.window_active && self.over_panes
    }
}

#[derive(Debug)]
struct Pending {
    block: String,
    /// The focused pane when the pointer entered, so a focus change from the
    /// keyboard or another client meanwhile wins.
    focused: Option<String>,
    /// Where the pointer came to rest, and when.
    rest: Point<Pixels>,
    since: Instant,
}

#[derive(Clone, Copy, Debug, Default)]
enum Location {
    #[default]
    Outside,
    Chrome,
    Stage(Point<Pixels>),
}

impl Location {
    fn pane(self, panes: &[(String, Bounds<Pixels>)]) -> Option<&str> {
        match self {
            Self::Stage(p) => pane_at(panes, p),
            Self::Outside | Self::Chrome => None,
        }
    }
}

#[derive(Debug, Default)]
pub struct HoverFocus {
    last: Location,
    /// Where the pointer came into the window, until it moves on from there,
    /// and the focused pane then: a focus change from the keyboard before it
    /// moves on wins.
    entry: Option<(Point<Pixels>, Option<String>)>,
    pending: Option<Pending>,
    /// The pane last focused from here, which the view may not show yet.
    asked: Option<String>,
    /// A timer is waiting to focus the pending pane.
    pub ticking: bool,
}

/// The topmost pane at `p`; `panes` are back to front.
fn pane_at(panes: &[(String, Bounds<Pixels>)], p: Point<Pixels>) -> Option<&str> {
    panes.iter().rev().find(|(_, r)| r.contains(&p)).map(|(b, _)| b.as_str())
}

fn far(a: Point<Pixels>, b: Point<Pixels>) -> bool {
    let d = a - b;
    d.x.as_f32().abs() > SLOP || d.y.as_f32().abs() > SLOP
}

impl HoverFocus {
    /// The pointer moved to `p`. Returns whether a pane now waits to be
    /// focused, which [`Self::due`] times.
    pub fn moved(
        &mut self,
        p: Point<Pixels>,
        panes: &[(String, Bounds<Pixels>)],
        gate: Gate,
        focused: Option<&str>,
        now: Instant,
    ) -> bool {
        let from = self.last.pane(panes);
        let to = pane_at(panes, p);
        if matches!(self.last, Location::Outside) {
            self.entry = Some((p, focused.map(str::to_owned)));
        }
        self.last = Location::Stage(p);
        let came_in = self.entry.as_ref().is_some_and(|(e, _)| far(p, *e));
        if !gate.open() {
            self.pending = None;
            // A compositor that focuses the window under the pointer
            // activates this one a moment after the pointer comes in, so the
            // way in stays open until then.
            if came_in && gate.window_active {
                self.entry = None;
            }
            return false;
        }
        if self.entry.is_some() && !came_in {
            return false;
        }
        let came_in = self.entry.take().is_some_and(|(_, then)| then.as_deref() == focused);
        if let Some(pending) = self.pending.as_mut()
            && Some(pending.block.as_str()) == to
        {
            if far(p, pending.rest) {
                (pending.rest, pending.since) = (p, now);
            }
            return true;
        }
        self.pending = None;
        if self.asked.as_deref().is_some_and(|a| focused == Some(a)) {
            self.asked = None;
        }
        let Some(to) = to.filter(|to| (came_in || from != Some(*to)) && !self.holds(focused, to)) else {
            return false;
        };
        self.pending = Some(Pending { block: to.to_owned(), focused: focused.map(str::to_owned), rest: p, since: now });
        true
    }

    /// Chrome inside the pane rectangles must not count as a pane under the pointer.
    pub fn over_chrome(&mut self) {
        (self.last, self.entry) = (Location::Chrome, None);
        self.pending = None;
    }

    /// The pointer left the window.
    pub fn left(&mut self) {
        (self.last, self.entry) = (Location::Outside, None);
        self.pending = None;
    }

    /// A click focuses for itself.
    pub fn cancel(&mut self) {
        self.pending = None;
    }

    /// When the pending pane is due its focus.
    pub fn due(&self) -> Option<Instant> {
        self.pending.as_ref().map(|p| p.since + REST)
    }

    /// The pane to focus now, if one is due and still wanted. A pane that is
    /// not yet due keeps waiting.
    pub fn poll(
        &mut self,
        now: Instant,
        panes: &[(String, Bounds<Pixels>)],
        gate: Gate,
        focused: Option<&str>,
    ) -> Option<String> {
        let pending = self.pending.as_ref()?;
        let under = self.last.pane(panes);
        let focus_moved = focused != pending.focused.as_deref() && focused != self.asked.as_deref();
        if !gate.open() || focus_moved || under != Some(pending.block.as_str()) {
            self.pending = None;
            return None;
        }
        if self.due().is_some_and(|due| now < due) {
            return None;
        }
        let block = self.pending.take()?.block;
        if self.holds(focused, &block) {
            return None;
        }
        self.asked = Some(block.clone());
        Some(block)
    }

    /// Whether `block` has focus, or will once the server has done what was
    /// asked of it. A focus asked from here and not yet in the view may have
    /// been overtaken, so a doubt sends the request again, which costs nothing.
    fn holds(&self, focused: Option<&str>, block: &str) -> bool {
        focused == Some(block) && self.asked.as_deref().is_none_or(|a| a == block)
    }
}

impl Workspace {
    /// What stands between the pointer and focus at this moment.
    pub fn hover_gate(&self, button_down: bool, over_panes: bool) -> Gate {
        Gate {
            enabled: self.settings.focus_follows_mouse,
            button_down: button_down || self.surface.drag.is_some() || self.title_press,
            overlay: self.palette.is_some()
                || self.surface.menu.is_some()
                || self.tab_menu.is_some()
                || self.switcher.is_some()
                || self.activity_open()
                || self.surface.find.is_some()
                || self.rename.is_some()
                || self.surface.copy.is_some()
                || self.ssh_ask.is_some()
                || self.pending_terminal_link.is_some(),
            window_active: self.surface.window_active,
            over_panes,
        }
    }

    /// Follows the pointer to `p` for focus follows mouse.
    pub fn hover_focus_moved(&mut self, p: Point<Pixels>, button_down: bool, over_panes: bool, cx: &mut Context<Self>) {
        let gate = self.hover_gate(button_down, over_panes);
        let focused = self.stage_focused_block().map(str::to_owned);
        if self.surface.hover_focus.moved(p, &self.surface.placement.panes, gate, focused.as_deref(), Instant::now())
            && !self.surface.hover_focus.ticking
        {
            self.surface.hover_focus.ticking = true;
            let key = self.surface.key;
            cx.spawn(async move |this, cx| {
                while let Some(Some(due)) = key.update(&this, cx, |ws, _| ws.surface.hover_focus.due()) {
                    cx.background_executor().timer(due.saturating_duration_since(Instant::now())).await;
                    let more = key.update(&this, cx, |ws, cx| {
                        let gate = ws.hover_gate(false, ws.surface.pointer.is_some());
                        let focused = ws.stage_focused_block().map(str::to_owned);
                        let panes = &ws.surface.placement.panes;
                        if let Some(block) =
                            ws.surface.hover_focus.poll(Instant::now(), panes, gate, focused.as_deref())
                            && ws
                                .surface
                                .placement
                                .float_of(&block)
                                .is_none_or(|f| !ws.surface.float_shelf.animating(&f.layer))
                        {
                            ws.focus_pane(&block, cx);
                        }
                        ws.surface.hover_focus.due().is_some()
                    });
                    if more != Some(true) {
                        break;
                    }
                }
                let _ = key.update(&this, cx, |ws, _| ws.surface.hover_focus.ticking = false);
            })
            .detach();
        }
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{point, px, size};

    use super::*;

    const OPEN: Gate =
        Gate { enabled: true, button_down: false, overlay: false, window_active: true, over_panes: true };

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
        Bounds { origin: point(px(x), px(y)), size: size(px(w), px(h)) }
    }

    /// a | b over c | d, each 100 x 100 with a 4 px gap.
    fn four() -> Vec<(String, Bounds<Pixels>)> {
        vec![
            ("a".into(), rect(0.0, 0.0, 100.0, 100.0)),
            ("b".into(), rect(104.0, 0.0, 100.0, 100.0)),
            ("c".into(), rect(0.0, 104.0, 100.0, 100.0)),
            ("d".into(), rect(104.0, 104.0, 100.0, 100.0)),
        ]
    }

    fn at(x: f32, y: f32) -> Point<Pixels> {
        point(px(x), px(y))
    }

    fn ms(t0: Instant, n: u64) -> Instant {
        t0 + Duration::from_millis(n)
    }

    #[test]
    fn crossing_into_a_pane_focuses_it_once_the_pointer_rests() {
        let (panes, t0) = (four(), Instant::now());
        let mut h = HoverFocus::default();
        assert!(!h.moved(at(50.0, 50.0), &panes, OPEN, Some("a"), t0));
        assert!(h.moved(at(150.0, 50.0), &panes, OPEN, Some("a"), ms(t0, 10)));
        assert_eq!(h.poll(ms(t0, 20), &panes, OPEN, Some("a")), None, "not yet at rest");
        assert_eq!(h.due(), Some(ms(t0, 60)));
        assert_eq!(h.poll(ms(t0, 60), &panes, OPEN, Some("a")).as_deref(), Some("b"));
        assert_eq!(h.due(), None, "one request per crossing");
        // On round the square: d, then c, each from the one before.
        assert!(h.moved(at(150.0, 150.0), &panes, OPEN, Some("b"), ms(t0, 100)));
        assert_eq!(h.poll(ms(t0, 150), &panes, OPEN, Some("b")).as_deref(), Some("d"));
        assert!(h.moved(at(50.0, 150.0), &panes, OPEN, Some("d"), ms(t0, 200)));
        assert_eq!(h.poll(ms(t0, 250), &panes, OPEN, Some("d")).as_deref(), Some("c"));
    }

    #[test]
    fn a_pane_crossed_on_the_way_is_not_focused() {
        let (panes, t0) = (four(), Instant::now());
        let mut h = HoverFocus::default();
        h.moved(at(50.0, 150.0), &panes, OPEN, Some("c"), t0);
        // c to b straight through a, never resting in it.
        for (i, y) in [120.0, 90.0, 60.0, 30.0].into_iter().enumerate() {
            h.moved(at(50.0 + 5.0 * i as f32, y), &panes, OPEN, Some("c"), ms(t0, 10 * (i as u64 + 1)));
            assert_eq!(h.poll(ms(t0, 10 * (i as u64 + 1)), &panes, OPEN, Some("c")), None);
        }
        h.moved(at(150.0, 30.0), &panes, OPEN, Some("c"), ms(t0, 50));
        assert_eq!(h.poll(ms(t0, 100), &panes, OPEN, Some("c")).as_deref(), Some("b"));
    }

    #[test]
    fn a_pointer_drifting_a_few_pixels_is_at_rest_and_one_moving_on_is_not() {
        let (panes, t0) = (four(), Instant::now());
        let mut h = HoverFocus::default();
        h.moved(at(50.0, 50.0), &panes, OPEN, Some("a"), t0);
        h.moved(at(150.0, 50.0), &panes, OPEN, Some("a"), ms(t0, 10));
        for i in 1..5 {
            h.moved(at(150.0 + i as f32, 50.0 - i as f32 / 2.0), &panes, OPEN, Some("a"), ms(t0, 10 + i * 10));
        }
        assert_eq!(h.due(), Some(ms(t0, 60)));
        assert_eq!(h.poll(ms(t0, 60), &panes, OPEN, Some("a")).as_deref(), Some("b"));
        // Down into d and on through it, 10 px every 16 ms, without stopping.
        h.moved(at(110.0, 110.0), &panes, OPEN, Some("b"), ms(t0, 100));
        for i in 1..9 {
            let t = ms(t0, 100 + i * 16);
            h.moved(at(110.0 + i as f32 * 10.0, 110.0), &panes, OPEN, Some("b"), t);
            assert_eq!(h.poll(t, &panes, OPEN, Some("b")), None);
        }
        assert_eq!(h.poll(ms(t0, 100 + 8 * 16 + 50), &panes, OPEN, Some("b")).as_deref(), Some("d"));
    }

    #[test]
    fn nothing_moves_focus_while_something_else_has_the_pointer() {
        let panes = four();
        let shut = [
            Gate { enabled: false, ..OPEN },
            Gate { button_down: true, ..OPEN },
            Gate { overlay: true, ..OPEN },
            Gate { window_active: false, ..OPEN },
            Gate { over_panes: false, ..OPEN },
        ];
        for gate in shut {
            let t0 = Instant::now();
            let mut h = HoverFocus::default();
            h.moved(at(40.0, 40.0), &panes, OPEN, Some("a"), t0);
            h.moved(at(50.0, 50.0), &panes, OPEN, Some("a"), t0);
            assert!(!h.moved(at(150.0, 50.0), &panes, gate, Some("a"), ms(t0, 10)), "{gate:?}");
            assert_eq!(h.poll(ms(t0, 200), &panes, OPEN, Some("a")), None, "{gate:?}");
            // Once it lets go, wandering inside b is not a crossing into it.
            assert!(!h.moved(at(160.0, 60.0), &panes, OPEN, Some("a"), ms(t0, 300)), "{gate:?}");
        }
    }

    #[test]
    fn something_opening_before_the_pane_is_due_keeps_focus() {
        let (panes, t0) = (four(), Instant::now());
        let mut h = HoverFocus::default();
        h.moved(at(50.0, 50.0), &panes, OPEN, Some("a"), t0);
        h.moved(at(150.0, 50.0), &panes, OPEN, Some("a"), ms(t0, 10));
        // The palette opens, or a drag starts, within the rest.
        assert_eq!(h.poll(ms(t0, 50), &panes, Gate { overlay: true, ..OPEN }, Some("a")), None);
        assert_eq!(h.due(), None);
    }

    #[test]
    fn a_selection_dragged_across_a_border_leaves_focus_behind() {
        let (panes, t0) = (four(), Instant::now());
        let mut h = HoverFocus::default();
        h.moved(at(50.0, 50.0), &panes, OPEN, Some("a"), t0);
        let held = Gate { button_down: true, ..OPEN };
        h.moved(at(90.0, 50.0), &panes, held, Some("a"), ms(t0, 10));
        h.moved(at(150.0, 50.0), &panes, held, Some("a"), ms(t0, 20));
        // Released in b, then moved on inside it.
        assert!(!h.moved(at(155.0, 52.0), &panes, OPEN, Some("a"), ms(t0, 30)));
        assert_eq!(h.poll(ms(t0, 200), &panes, OPEN, Some("a")), None);
    }

    #[test]
    fn a_pane_appearing_under_a_resting_pointer_waits_for_a_crossing() {
        let t0 = Instant::now();
        let mut h = HoverFocus::default();
        let one = vec![("a".to_owned(), rect(0.0, 0.0, 204.0, 100.0))];
        h.moved(at(140.0, 50.0), &one, OPEN, Some("a"), t0);
        h.moved(at(150.0, 50.0), &one, OPEN, Some("a"), t0);
        // a splits and the new pane b, focused by the split, lies under the
        // pointer; then Focus Pane Left moves focus back to a.
        let split =
            vec![("a".to_owned(), rect(0.0, 0.0, 100.0, 100.0)), ("b".to_owned(), rect(104.0, 0.0, 100.0, 100.0))];
        assert!(!h.moved(at(151.0, 51.0), &split, OPEN, Some("a"), ms(t0, 50)));
        assert_eq!(h.poll(ms(t0, 200), &split, OPEN, Some("a")), None);
        // The same for a float opening over the pointer.
        let float = [split.clone(), vec![("f".to_owned(), rect(120.0, 20.0, 60.0, 60.0))]].concat();
        assert!(!h.moved(at(152.0, 52.0), &float, OPEN, Some("a"), ms(t0, 300)));
        // Leaving the float for the pane under it is a crossing.
        assert!(h.moved(at(190.0, 50.0), &float, OPEN, Some("a"), ms(t0, 310)));
        assert_eq!(h.poll(ms(t0, 360), &float, OPEN, Some("a")).as_deref(), Some("b"));
        // And back into the float.
        assert!(h.moved(at(150.0, 50.0), &float, OPEN, Some("b"), ms(t0, 400)));
        assert_eq!(h.poll(ms(t0, 450), &float, OPEN, Some("b")).as_deref(), Some("f"));
    }

    #[test]
    fn a_keyboard_focus_change_while_waiting_wins() {
        let (panes, t0) = (four(), Instant::now());
        let mut h = HoverFocus::default();
        h.moved(at(50.0, 50.0), &panes, OPEN, Some("a"), t0);
        h.moved(at(150.0, 50.0), &panes, OPEN, Some("a"), ms(t0, 10));
        // Focus Pane Down, or another client, moves focus to c first.
        assert_eq!(h.poll(ms(t0, 50), &panes, OPEN, Some("c")), None);
        // A pane focused from here that the view doesn't show yet is not that.
        h.moved(at(150.0, 150.0), &panes, OPEN, Some("c"), ms(t0, 100));
        assert_eq!(h.poll(ms(t0, 150), &panes, OPEN, Some("c")).as_deref(), Some("d"));
        // Back to c before the view shows d: c is focused as far as the view
        // says, but won't be once d lands.
        assert!(h.moved(at(50.0, 150.0), &panes, OPEN, Some("c"), ms(t0, 150)));
        assert_eq!(h.poll(ms(t0, 200), &panes, OPEN, Some("d")).as_deref(), Some("c"));
    }

    #[test]
    fn gaps_and_leaving_the_window_count_as_outside_every_pane() {
        let (panes, t0) = (four(), Instant::now());
        let mut h = HoverFocus::default();
        h.moved(at(50.0, 50.0), &panes, OPEN, Some("a"), t0);
        // Into the gap and back is no crossing.
        assert!(!h.moved(at(102.0, 50.0), &panes, OPEN, Some("a"), ms(t0, 10)));
        assert!(!h.moved(at(50.0, 50.0), &panes, OPEN, Some("a"), ms(t0, 20)));
        // Coming back into the window over b is one, once the pointer moves
        // on from where it came in.
        h.left();
        assert!(!h.moved(at(150.0, 50.0), &panes, OPEN, Some("a"), ms(t0, 30)));
        assert!(h.moved(at(160.0, 50.0), &panes, OPEN, Some("a"), ms(t0, 40)));
        assert_eq!(h.poll(ms(t0, 90), &panes, OPEN, Some("a")).as_deref(), Some("b"));
    }

    #[test]
    fn a_window_raised_under_a_resting_pointer_waits_for_it_to_move() {
        let (panes, t0) = (four(), Instant::now());
        let mut h = HoverFocus::default();
        h.left();
        // The compositor reports the pointer where it rests, and a hand on
        // the mouse jiggles it.
        assert!(!h.moved(at(150.0, 50.0), &panes, OPEN, Some("a"), t0));
        assert!(!h.moved(at(152.0, 51.0), &panes, OPEN, Some("a"), ms(t0, 20)));
        assert_eq!(h.poll(ms(t0, 200), &panes, OPEN, Some("a")), None);
        assert!(h.moved(at(165.0, 55.0), &panes, OPEN, Some("a"), ms(t0, 300)));
        assert_eq!(h.poll(ms(t0, 350), &panes, OPEN, Some("a")).as_deref(), Some("b"));
    }

    #[test]
    fn a_split_before_the_pointer_first_moves_keeps_its_focus() {
        let t0 = Instant::now();
        let mut h = HoverFocus::default();
        let one = vec![("a".to_owned(), rect(0.0, 0.0, 204.0, 100.0))];
        assert!(!h.moved(at(50.0, 50.0), &one, OPEN, Some("a"), t0));
        // Split Right gives the new pane b focus; the pointer then moves on
        // inside a, where it came into the window.
        let split =
            vec![("a".to_owned(), rect(0.0, 0.0, 100.0, 100.0)), ("b".to_owned(), rect(104.0, 0.0, 100.0, 100.0))];
        assert!(!h.moved(at(50.0, 80.0), &split, OPEN, Some("b"), ms(t0, 100)));
        assert_eq!(h.poll(ms(t0, 300), &split, OPEN, Some("b")), None);
    }

    #[test]
    fn a_window_activated_by_the_pointer_coming_in_follows_it() {
        let (panes, t0) = (four(), Instant::now());
        let mut h = HoverFocus::default();
        let inactive = Gate { window_active: false, ..OPEN };
        // In from another window over b; the compositor activates this one
        // a little after the pointer arrives.
        assert!(!h.moved(at(150.0, 50.0), &panes, inactive, Some("a"), t0));
        assert!(!h.moved(at(170.0, 50.0), &panes, inactive, Some("a"), ms(t0, 10)));
        assert!(h.moved(at(172.0, 50.0), &panes, OPEN, Some("a"), ms(t0, 20)));
        assert_eq!(h.poll(ms(t0, 70), &panes, OPEN, Some("a")).as_deref(), Some("b"));
    }

    #[test]
    fn a_focused_pane_or_a_click_ends_the_wait() {
        let (panes, t0) = (four(), Instant::now());
        let mut h = HoverFocus::default();
        h.moved(at(50.0, 50.0), &panes, OPEN, Some("b"), t0);
        // Into the pane that has focus already: nothing to ask.
        assert!(!h.moved(at(150.0, 50.0), &panes, OPEN, Some("b"), ms(t0, 10)));
        assert!(h.moved(at(50.0, 50.0), &panes, OPEN, Some("b"), ms(t0, 20)));
        h.cancel();
        assert_eq!(h.poll(ms(t0, 100), &panes, OPEN, Some("b")), None);
    }
}
