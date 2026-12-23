//! Every moving thing in the app goes through a spring from here, so motion
//! has one character and one switch.

use std::time::{Duration, Instant};

use gpui_kit::{App, Bounds, Pixels, SpringConfig, SpringState, point, px, size};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Style {
    /// Critically damped: quick, and never past the target.
    Snappy,
    /// Gentler: springs overshoot a little, so things land with some give,
    /// and timed motions set off slower and take a little longer.
    Natural,
    Off,
}

pub(crate) struct SystemMotion(pub Style);

impl gpui_kit::Global for SystemMotion {}

/// Set while the desktop has yet to say whether it wants motion.
pub(crate) struct MotionUnknown;

impl gpui_kit::Global for MotionUnknown {}

impl Style {
    pub(crate) fn natural_only(self) -> Self {
        match self {
            Self::Natural => Self::Natural,
            Self::Snappy | Self::Off => Self::Off,
        }
    }

    pub(crate) fn system(cx: &App) -> Self {
        cx.try_global::<SystemMotion>().map_or(Self::Natural, |motion| motion.0)
    }
}

pub(crate) fn configured(setting: crate::settings::AnimationStyle, cx: &App) -> Style {
    chosen(Style::system(cx), std::env::var("REX_GUI_MOTION").ok().as_deref(), setting)
}

/// Whether the user has turned motion off in the app, whatever the desktop says.
pub(crate) fn opted_out(setting: crate::settings::AnimationStyle) -> bool {
    chosen(Style::Natural, std::env::var("REX_GUI_MOTION").ok().as_deref(), setting) == Style::Off
}

/// The motion to use: the system's "no animations" always wins, then the
/// REX_GUI_MOTION override, then the user's choice.
pub fn chosen(system: Style, env: Option<&str>, setting: crate::settings::AnimationStyle) -> Style {
    if system == Style::Off {
        return Style::Off;
    }
    match env {
        Some("off") => return Style::Off,
        Some("natural") => return Style::Natural,
        Some("snappy") => return Style::Snappy,
        _ => {}
    }
    match setting {
        crate::settings::AnimationStyle::Snappy => Style::Snappy,
        crate::settings::AnimationStyle::Natural => Style::Natural,
        crate::settings::AnimationStyle::Off => Style::Off,
    }
}

/// How a kind of motion moves. Stiffer springs settle faster.
#[derive(Clone, Copy, Debug)]
pub enum Feel {
    /// Focus, highlights, hover: small distances, fast.
    Quick,
    /// Panes and panels moving or resizing.
    Move,
    /// A motion the Mac app also makes, run on a clock so it ends when the
    /// Mac's does: Snappy takes this many seconds on an eased curve, and
    /// Natural the same curve a little slower.
    /// A critically damped spring that lands in so short a span spends most
    /// of it creeping the last few pixels, so these are curves, not springs.
    Span(f32),
}

// The Mac app's motions span, first changed frame to last in its Snappy
// captures at 30 fps: hiding the sidebar 0.10 s, showing it 0.25 s, a split
// 0.13 s, a close 0.17 s, zoom 0.25 s, restore 0.33 s, a session fold 0.13 s,
// a toolbar tab 0.25 s and the active pane highlight's cross-fade 0.27 s. An eased curve's last stretch moves less than a
// pixel and shows as no change, so where a curve's visible part fell a
// frame or two short of the Mac's span its time is a little longer.
pub const SIDEBAR_HIDE: Feel = Feel::Span(0.12);
pub const SIDEBAR_SHOW: Feel = Feel::Span(0.25);
pub const PANE_SPLIT: Feel = Feel::Span(0.15);
/// Closing a pane, and any other change to the panes' layout.
pub const PANE_CLOSE: Feel = Feel::Span(0.20);
pub const PANE_ZOOM: Feel = Feel::Span(0.25);
pub const PANE_RESTORE: Feel = Feel::Span(0.35);
/// The active pane highlight fading out on one pane while it fades in on the next.
pub const HIGHLIGHT_FADE: Feel = Feel::Span(0.35);
/// A session's tab rows folding away or opening out, and its chevron.
pub const SESSION_FOLD: Feel = Feel::Span(0.13);
/// The pill around a pane's title fading in, and the outline of the pane a dragged file would drop into.
pub const DRAG_PILL: Feel = Feel::Span(0.05);
/// A toolbar tab growing from nothing or shrinking back to it.
pub const TOOLBAR_TAB: Feel = Feel::Span(0.27);
/// The walkthrough's picture, heading and main button going to their places on the next step.
pub const STEP_CHANGE: Feel = Feel::Span(0.28);
/// The step before it fading out: quicker, so two pages of text never read as one.
pub const STEP_LEAVE: Feel = Feel::Span(0.14);
/// The walkthrough's theme row bringing the picked theme to its middle.
pub const THEME_ROW: Feel = Feel::Span(0.17);

/// One part of a longer scene, in seconds from the scene's start.
#[derive(Clone, Copy, Debug)]
pub struct Beat {
    pub from: f32,
    pub to: f32,
}

impl Beat {
    /// How far through it the scene is at `t`.
    pub fn progress(self, t: f32) -> f32 {
        ((t - self.from) / (self.to - self.from)).clamp(0.0, 1.0)
    }
}

/// The first launch's opening: one scene played by the clock, as long in Natural as in Snappy.
pub mod opening {
    use super::Beat;

    /// The robot's eye comes on, falters, and comes on again.
    pub const FLICKER: [f32; 3] = [0.15, 0.20, 0.24];
    pub const EYE_ON: Beat = Beat { from: 0.24, to: 0.32 };
    /// The eye's light reaching the rest of him.
    pub const LIGHT: Beat = Beat { from: 0.20, to: 0.55 };
    /// He draws back a little before the outline opens.
    pub const DIP: Beat = Beat { from: 0.64, to: 0.78 };
    pub const FILL: Beat = Beat { from: 0.76, to: 0.88 };
    /// The outline opening onto the page, and the end of the scene.
    pub const GROW: Beat = Beat { from: 0.90, to: 1.20 };
    pub const AMBER_OUT: Beat = Beat { from: 0.975, to: 1.17 };
    /// How long the window stays dark for the desktop to say whether it wants motion.
    pub const DESKTOP_WAIT: f32 = 0.3;
    /// How long the lit robot waits for a page that isn't ready.
    pub const LONGEST_WAIT: f32 = 2.0;
}

/// Natural's spans against Snappy's. It keeps Snappy's curve, which doesn't
/// overshoot: most of these motions end against an edge (a width of zero, a
/// fold shut), where overshoot would be clipped. Kept under 1.5 so Natural
/// never drags.
const NATURAL_STRETCH: f32 = 1.3;

pub(crate) fn link_chip_fade(style: Style) -> Duration {
    let fast = Duration::from_millis(130);
    match style {
        Style::Snappy => fast,
        Style::Natural => fast.mul_f32(NATURAL_STRETCH),
        Style::Off => Duration::ZERO,
    }
}

fn config(style: Style, feel: Feel) -> SpringConfig {
    // A timed span never gets here: `Spring::step` returns before it steps a
    // spring.
    // Damping ratio = c / (2 * sqrt(k * m)); 1.0 is critical.
    let (k, ratio) = match feel {
        Feel::Quick => (520.0, 1.0),
        _ => (300.0, 1.0),
    };
    let ratio = match (style, feel) {
        (Style::Natural, Feel::Quick) => 0.82,
        (Style::Natural, _) => 0.78,
        _ => ratio,
    };
    SpringConfig::new(k, ratio * 2.0 * f32::sqrt(k), 1.0)
}

const EPSILON: f32 = 0.002;

/// The first frame of a motion counts as this far in, as a spring's first
/// step does, so it already shows movement.
const FIRST_FRAME: f32 = 1.0 / 120.0;

/// A [`Feel::Span`] motion under way.
#[derive(Clone, Copy, Debug)]
struct Timed {
    from: f32,
    /// Set on the first frame drawn, so a slow frame doesn't eat the start.
    began: Option<Instant>,
}

#[derive(Clone, Copy, Debug)]
pub struct Spring {
    state: SpringState,
    target: f32,
    feel: Feel,
    /// How large a change in this value counts as settled. Pixel values
    /// settle within a tenth of a pixel; fractions within a few thousandths.
    epsilon: f32,
    last: Option<Instant>,
    timed: Option<Timed>,
}

impl Spring {
    pub fn new(value: f32, feel: Feel) -> Self {
        Self {
            state: SpringState { position: value, velocity: 0.0 },
            target: value,
            feel,
            epsilon: EPSILON,
            last: None,
            timed: None,
        }
    }

    pub fn pixels(value: f32, feel: Feel) -> Self {
        Self { epsilon: 0.1, ..Self::new(value, feel) }
    }

    pub fn target(&self) -> f32 {
        self.target
    }

    pub fn set(&mut self, target: f32) {
        if target != self.target {
            let old = self.target;
            self.target = target;
            self.last = None;
            self.retarget(old);
        }
    }

    /// Moves the way `feel` says from here on. A motion under way carries
    /// on from where it is.
    pub fn set_feel(&mut self, feel: Feel) {
        let moving = !self.settled();
        self.feel = feel;
        self.timed = None;
        if moving {
            self.begin_from(self.state.position);
        }
    }

    /// A timed motion sets off from wherever the value is now, so a second
    /// change midway turns it round without a jump.
    fn begin_from(&mut self, from: f32) {
        self.timed = match self.feel {
            Feel::Span(_) if from != self.target => {
                self.state.velocity = 0.0;
                Some(Timed { from, began: None })
            }
            _ => None,
        };
    }

    /// A new target reached the same way keeps the motion's clock: only its
    /// far end moves, so it still lands on its span. Turning round sets off
    /// again from here.
    fn retarget(&mut self, old_target: f32) {
        let Feel::Span(_) = self.feel else {
            self.timed = None;
            return;
        };
        let position = self.state.position;
        let same_way = (self.target - position).signum() == (old_target - position).signum();
        if same_way
            && let Some(Timed { from, began: Some(began) }) = self.timed
            && old_target != from
        {
            let progress = ((position - from) / (old_target - from)).clamp(0.0, 1.0);
            if progress < 1.0 {
                // Where the curve must have started for the value it has
                // now to fall on the same clock, heading for the new end.
                let from = (position - self.target * progress) / (1.0 - progress);
                self.state.velocity = 0.0;
                self.timed = Some(Timed { from, began: Some(began) });
                return;
            }
        }
        self.begin_from(position);
    }

    /// Puts a motion in a new frame of reference, mapping where it started,
    /// where it is and where it is going through `map`, so it keeps its shape
    /// and its clock while the frame moves under it.
    pub fn remap(&mut self, map: impl Fn(f32) -> f32) {
        self.state.position = map(self.state.position);
        self.target = map(self.target);
        if let Some(timed) = self.timed.as_mut() {
            timed.from = map(timed.from);
        }
    }

    /// Jumps to `value` with no motion.
    pub fn snap(&mut self, value: f32) {
        self.state = SpringState { position: value, velocity: 0.0 };
        self.target = value;
        self.last = None;
        self.timed = None;
    }

    /// Advances to `now` and returns the value.
    pub fn step(&mut self, style: Style, now: Instant) -> f32 {
        if style == Style::Off {
            self.snap(self.target);
            return self.target;
        }
        if let Feel::Span(secs) = self.feel {
            let Some(timed) = self.timed.as_mut() else {
                return self.state.position;
            };
            let began = *timed
                .began
                .get_or_insert_with(|| now.checked_sub(std::time::Duration::from_secs_f32(FIRST_FRAME)).unwrap_or(now));
            let secs = if style == Style::Natural { secs * NATURAL_STRETCH } else { secs };
            let t = now.saturating_duration_since(began).as_secs_f32() / secs;
            if t >= 1.0 {
                self.snap(self.target);
            } else {
                self.state.position = timed.from + (self.target - timed.from) * ease_out_cubic(t);
            }
            return self.state.position;
        }
        let dt = self.last.map_or(1.0 / 120.0, |l| now.saturating_duration_since(l).as_secs_f32()).min(1.0 / 20.0);
        self.last = Some(now);
        if !self.settled() {
            self.state = config(style, self.feel).step(self.state, self.target, dt);
            if self.settled() {
                self.snap(self.target);
            }
        }
        self.state.position
    }

    pub fn value(&self) -> f32 {
        self.state.position
    }

    pub fn settled(&self) -> bool {
        match self.feel {
            Feel::Span(_) => self.timed.is_none(),
            _ => {
                (self.state.position - self.target).abs() < self.epsilon
                    && self.state.velocity.abs() < self.epsilon * 10.0
            }
        }
    }
}

/// How far one length scales into another when a frame keeps its
/// proportions. A zero length has no scale, so it stays as it is.
fn ratio(to: Pixels, from: Pixels) -> f32 {
    if from.as_f32() > 0.0 { to / from } else { 1.0 }
}

/// A rectangle whose edges move on springs.
#[derive(Clone, Copy, Debug)]
pub struct BoundsSpring {
    pub x: Spring,
    pub y: Spring,
    pub w: Spring,
    pub h: Spring,
}

impl BoundsSpring {
    pub fn new(b: Bounds<Pixels>, feel: Feel) -> Self {
        Self {
            x: Spring::pixels(b.origin.x.as_f32(), feel),
            y: Spring::pixels(b.origin.y.as_f32(), feel),
            w: Spring::pixels(b.size.width.as_f32(), feel),
            h: Spring::pixels(b.size.height.as_f32(), feel),
        }
    }

    pub fn set(&mut self, b: Bounds<Pixels>) {
        self.x.set(b.origin.x.as_f32());
        self.y.set(b.origin.y.as_f32());
        self.w.set(b.size.width.as_f32());
        self.h.set(b.size.height.as_f32());
    }

    /// Heads for `b`, with the edges that move moving the way `feel` says,
    /// and says whether any did. An edge already moving keeps the motion it
    /// has, so an area moving under a split or a zoom doesn't set it off
    /// again.
    pub fn set_as(&mut self, b: Bounds<Pixels>, feel: Feel) -> bool {
        let to = [b.origin.x, b.origin.y, b.size.width, b.size.height];
        let mut moved = false;
        for (edge, to) in [&mut self.x, &mut self.y, &mut self.w, &mut self.h].into_iter().zip(to) {
            if edge.target() != to.as_f32() {
                if edge.settled() {
                    edge.set_feel(feel);
                }
                edge.set(to.as_f32());
                moved = true;
            }
        }
        moved
    }

    /// Puts a motion into the stage area's new frame: where it started,
    /// where it is and where it is going keep their place inside the area,
    /// so a split or a zoom under a moving area doesn't jump.
    pub fn remap(&mut self, from: Bounds<Pixels>, to: Bounds<Pixels>) {
        let sx = ratio(to.size.width, from.size.width);
        let sy = ratio(to.size.height, from.size.height);
        self.x.remap(|v| to.origin.x.as_f32() + (v - from.origin.x.as_f32()) * sx);
        self.y.remap(|v| to.origin.y.as_f32() + (v - from.origin.y.as_f32()) * sy);
        self.w.remap(|v| v * sx);
        self.h.remap(|v| v * sy);
    }

    /// Jumps to `b` with no motion.
    pub fn snap(&mut self, b: Bounds<Pixels>) {
        self.x.snap(b.origin.x.as_f32());
        self.y.snap(b.origin.y.as_f32());
        self.w.snap(b.size.width.as_f32());
        self.h.snap(b.size.height.as_f32());
    }

    pub fn step(&mut self, style: Style, now: Instant) -> Bounds<Pixels> {
        let (x, y) = (self.x.step(style, now), self.y.step(style, now));
        let (w, h) = (self.w.step(style, now), self.h.step(style, now));
        Bounds { origin: point(px(x), px(y)), size: size(px(w.max(0.0)), px(h.max(0.0))) }
    }

    pub fn settled(&self) -> bool {
        self.x.settled() && self.y.settled() && self.w.settled() && self.h.settled()
    }
}

/// Seconds on one clock shared by every animation that loops, so loops
/// drawn in different places stay in step.
pub fn loop_seconds(now: Instant) -> f32 {
    use std::sync::OnceLock;
    static START: OnceLock<Instant> = OnceLock::new();
    now.saturating_duration_since(*START.get_or_init(Instant::now)).as_secs_f32()
}

/// Eases a 0..1 progress for one-shot effects that run on a clock rather
/// than a spring, such as a shine sweeping across a selection.
pub fn ease_out_cubic(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn run(spring: &mut Spring, style: Style) -> (f32, usize) {
        let mut now = Instant::now();
        let mut peak = spring.value();
        for frame in 0..600 {
            now += Duration::from_millis(8);
            peak = peak.max(spring.step(style, now));
            if spring.settled() {
                return (peak, frame);
            }
        }
        (peak, usize::MAX)
    }

    #[test]
    fn snappy_settles_without_overshoot() {
        let mut s = Spring::pixels(0.0, Feel::Move);
        s.set(100.0);
        let (peak, frames) = run(&mut s, Style::Snappy);
        assert!(peak <= 100.05, "overshot to {peak}");
        assert!(frames < 120, "took {frames} frames");
        assert_eq!(s.value(), 100.0);
    }

    #[test]
    fn natural_overshoots_a_little_then_settles() {
        let mut s = Spring::pixels(0.0, Feel::Move);
        s.set(100.0);
        let (peak, frames) = run(&mut s, Style::Natural);
        assert!(peak > 100.5 && peak < 115.0, "peak {peak}");
        assert!(frames < 200, "took {frames} frames");
    }

    /// Steps a timed motion at 60 Hz until it settles: the values drawn and
    /// the seconds it took.
    fn frames(spring: &mut Spring, style: Style, start: Instant) -> (Vec<f32>, f32) {
        let mut values = Vec::new();
        for frame in 0..600u32 {
            let now = start + Duration::from_micros(16_667 * u64::from(frame));
            values.push(spring.step(style, now));
            if spring.settled() {
                return (values, now.duration_since(start).as_secs_f32());
            }
        }
        (values, f32::INFINITY)
    }

    #[test]
    fn snappy_spans_end_on_time_without_overshoot() {
        for feel in
            [SIDEBAR_HIDE, SIDEBAR_SHOW, PANE_SPLIT, PANE_CLOSE, PANE_ZOOM, PANE_RESTORE, SESSION_FOLD, TOOLBAR_TAB]
        {
            let Feel::Span(secs) = feel else { unreachable!() };
            let mut s = Spring::pixels(0.0, feel);
            s.set(240.0);
            let (values, took) = frames(&mut s, Style::Snappy, Instant::now());
            assert!((took - secs).abs() <= 1.0 / 60.0, "{feel:?} took {took}");
            assert!(values.windows(2).all(|w| w[1] >= w[0]), "{feel:?} went back: {values:?}");
            assert!(values.iter().all(|v| *v <= 240.0), "{feel:?} overshot: {values:?}");
            assert!(values[0] > 0.0, "{feel:?} showed nothing on its first frame");
            assert_eq!(s.value(), 240.0);
        }
    }

    #[test]
    fn natural_spans_are_gentler_and_take_at_most_half_as_long_again() {
        for feel in
            [SIDEBAR_HIDE, SIDEBAR_SHOW, PANE_SPLIT, PANE_CLOSE, PANE_ZOOM, PANE_RESTORE, SESSION_FOLD, TOOLBAR_TAB]
        {
            let Feel::Span(secs) = feel else { unreachable!() };
            let start = Instant::now();
            let mut natural = Spring::pixels(0.0, feel);
            natural.set(100.0);
            let (values, took) = frames(&mut natural, Style::Natural, start);
            assert!(took <= secs * 1.5 + 1.0 / 60.0, "{feel:?} took {took}");
            assert!(took > secs, "{feel:?} is no longer than Snappy");
            assert!(values.iter().all(|v| *v <= 100.0), "{feel:?} overshot: {values:?}");
            let mut snappy = Spring::pixels(0.0, feel);
            snappy.set(100.0);
            let (fast, _) = frames(&mut snappy, Style::Snappy, start);
            assert!(values[0] < fast[0], "{feel:?} sets off no gentler than Snappy");
        }
    }

    #[test]
    fn a_second_change_midway_turns_round_without_a_jump() {
        let start = Instant::now();
        let mut s = Spring::pixels(0.0, SIDEBAR_SHOW);
        s.set(240.0);
        let mut last = 0.0;
        for frame in 0..6u32 {
            last = s.step(Style::Snappy, start + Duration::from_micros(16_667 * u64::from(frame)));
        }
        assert!(last > 0.0 && last < 240.0);
        s.set_feel(SIDEBAR_HIDE);
        s.set(0.0);
        let next = s.step(Style::Snappy, start + Duration::from_micros(16_667 * 6));
        // One frame of a hide's travel from where it was, not a restart from
        // either end.
        assert!(next < last && next > 0.6 * last, "jumped from {last} to {next}");
        let (_, took) = frames(&mut s, Style::Snappy, start + Duration::from_micros(16_667 * 7));
        assert!(took <= 0.12, "took {took} to turn round");
        assert_eq!(s.value(), 0.0);
    }

    #[test]
    fn a_further_target_midway_keeps_the_clock() {
        let start = Instant::now();
        let mut s = Spring::pixels(0.0, SIDEBAR_SHOW);
        s.set(100.0);
        let mut last = 0.0;
        for frame in 0..6u32 {
            last = s.step(Style::Snappy, start + Duration::from_micros(16_667 * u64::from(frame)));
        }
        s.set(160.0);
        let next = s.step(Style::Snappy, start + Duration::from_micros(16_667 * 6));
        // It carries on from where it is, faster, rather than jumping or
        // starting over.
        assert!(next > last && next < 160.0, "jumped from {last} to {next}");
        let (_, took) = frames(&mut s, Style::Snappy, start + Duration::from_micros(16_667 * 7));
        let Feel::Span(secs) = SIDEBAR_SHOW else { unreachable!() };
        let total = Duration::from_micros(16_667 * 7).as_secs_f32() + took;
        assert!((total - secs).abs() <= 1.0 / 60.0, "landed after {total}, not {secs}");
        assert_eq!(s.value(), 160.0);
    }

    #[test]
    fn a_change_of_area_carries_a_motion_into_the_new_frame() {
        let old = Bounds { origin: point(px(0.0), px(0.0)), size: size(px(400.0), px(300.0)) };
        let new = Bounds { origin: point(px(240.0), px(0.0)), size: size(px(160.0), px(300.0)) };
        let rect = Bounds { origin: point(px(10.0), px(20.0)), size: size(px(180.0), px(120.0)) };
        let mut s = BoundsSpring::new(rect, PANE_SPLIT);
        s.set(Bounds { origin: point(px(210.0), px(20.0)), size: size(px(180.0), px(120.0)) });
        let start = Instant::now();
        for frame in 0..4u32 {
            s.step(Style::Snappy, start + Duration::from_micros(16_667 * u64::from(frame)));
        }
        let before = s.step(Style::Snappy, start + Duration::from_micros(16_667 * 4));
        s.remap(old, new);
        let after = s.step(Style::Snappy, start + Duration::from_micros(16_667 * 4));
        // Both edges keep their place inside the area, at the area's new
        // scale, and the motion is still under way.
        let sx = new.size.width / old.size.width;
        assert!((after.origin.x.as_f32() - (new.origin.x.as_f32() + (before.origin.x.as_f32()) * sx)).abs() < 0.01);
        assert!((after.size.width.as_f32() - before.size.width.as_f32() * sx).abs() < 0.01);
        assert!(!s.settled());
        let mut total = f32::INFINITY;
        for frame in 5..600u32 {
            let now = start + Duration::from_micros(16_667 * u64::from(frame));
            s.step(Style::Snappy, now);
            if s.settled() {
                total = now.duration_since(start).as_secs_f32();
                break;
            }
        }
        let Feel::Span(secs) = PANE_SPLIT else { unreachable!() };
        assert!((total - secs).abs() <= 2.0 / 60.0, "landed after {total}, not {secs}");
    }

    #[test]
    fn a_new_feel_midway_carries_on_from_where_it_is() {
        let start = Instant::now();
        let mut s = Spring::pixels(0.0, Feel::Move);
        s.set(100.0);
        let mut last = 0.0;
        for frame in 0..4u32 {
            last = s.step(Style::Snappy, start + Duration::from_micros(16_667 * u64::from(frame)));
        }
        s.set_feel(PANE_CLOSE);
        let next = s.step(Style::Snappy, start + Duration::from_micros(16_667 * 4));
        assert!(next >= last && next - last < 20.0, "jumped from {last} to {next}");
        assert!(!s.settled());
    }

    #[test]
    fn off_jumps_to_the_target() {
        let mut s = Spring::new(0.0, Feel::Quick);
        s.set(1.0);
        assert_eq!(s.step(Style::Off, Instant::now()), 1.0);
        assert!(s.settled());
        let mut s = Spring::new(0.0, SESSION_FOLD);
        s.set(1.0);
        assert!(!s.settled());
        assert_eq!(s.step(Style::Off, Instant::now()), 1.0);
        assert!(s.settled());
    }

    #[test]
    fn chosen_respects_the_system_then_the_override_then_the_setting() {
        use crate::settings::AnimationStyle;
        for setting in AnimationStyle::ALL {
            assert_eq!(chosen(Style::Off, None, *setting), Style::Off);
            assert_eq!(chosen(Style::Off, Some("snappy"), *setting), Style::Off);
            assert_eq!(chosen(Style::Off, Some("natural"), *setting), Style::Off);
            assert_eq!(chosen(Style::Off, Some("off"), *setting), Style::Off);
        }
        for env in ["off", "natural", "snappy"] {
            let expected = match env {
                "off" => Style::Off,
                "natural" => Style::Natural,
                _ => Style::Snappy,
            };
            for setting in AnimationStyle::ALL {
                assert_eq!(chosen(Style::Natural, Some(env), *setting), expected);
                assert_eq!(chosen(Style::Snappy, Some(env), *setting), expected);
            }
        }
        for system in [Style::Natural, Style::Snappy] {
            assert_eq!(chosen(system, None, AnimationStyle::Snappy), Style::Snappy);
            assert_eq!(chosen(system, None, AnimationStyle::Natural), Style::Natural);
            assert_eq!(chosen(system, None, AnimationStyle::Off), Style::Off);
            assert_eq!(chosen(system, Some("nonsense"), AnimationStyle::Natural), Style::Natural);
        }
    }
}
