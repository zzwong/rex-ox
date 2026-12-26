use std::time::{Duration, Instant};

use gpui_kit::{Context, Hsla, Pixels, Task, px};

use crate::theme::{Theme, alpha};

pub(crate) const WIDTH: Pixels = px(5.0);
pub(crate) const HOVER_WIDTH: Pixels = px(8.0);
pub(crate) const RADIUS: Pixels = px(4.0);
pub(crate) const MIN_LENGTH: f32 = 32.0;
pub(crate) const OVERFLOW_TOLERANCE: f32 = 0.5;
/// How long a thumb stays after the list last moved or the pointer left it.
pub(crate) const IDLE: Duration = Duration::from_secs(1);
/// How long a thumb takes to fade once `IDLE` has passed.
pub(crate) const FADE_OUT: Duration = Duration::from_millis(250);

pub(crate) fn thumb_color(theme: &Theme) -> Hsla {
    alpha(theme.muted, 0.7)
}

/// When a thumb painted outside the shared overlay shows: from the moment its
/// list moves, through `IDLE`, then fading over `FADE_OUT`. These thumbs are
/// indicators that cannot be grabbed, so the pointer never reveals them.
#[derive(Default)]
pub(crate) struct Reveal {
    moved: Option<Instant>,
    /// When the pending wake fires; a later one is not needed before then.
    wake_at: Option<Instant>,
    wake: Option<Task<()>>,
}

impl Reveal {
    pub(crate) fn moved(&mut self, now: Instant) {
        self.moved = Some(now);
    }

    /// The thumb's opacity, 0 to 1. With motion off it disappears at the end
    /// of the hold instead of fading.
    pub(crate) fn opacity(&self, now: Instant, motion_off: bool) -> f32 {
        let Some(moved) = self.moved else { return 0.0 };
        let since = now.saturating_duration_since(moved);
        if since < IDLE {
            return 1.0;
        }
        if motion_off || FADE_OUT.is_zero() {
            return 0.0;
        }
        (1.0 - (since - IDLE).as_secs_f32() / FADE_OUT.as_secs_f32()).max(0.0)
    }

    /// Whether the fade is under way and needs the next frame.
    pub(crate) fn fading(&self, now: Instant, motion_off: bool) -> bool {
        self.moved.is_some_and(|moved| now.saturating_duration_since(moved) >= IDLE)
            && self.opacity(now, motion_off) > 0.0
    }

    /// How long to wait before the view must draw again with no input: until
    /// the hold ends. Scrolling moves the end every frame, so a wake that is
    /// still pending is left alone; when it fires early it asks again.
    pub(crate) fn take_wake(&mut self, now: Instant) -> Option<Duration> {
        let end = self.moved? + IDLE;
        if end <= now {
            self.wake_at = None;
            return None;
        }
        if self.wake_at.is_some_and(|at| at > now) {
            return None;
        }
        // A frame's slack, so the view draws after the hold rather than
        // just before it.
        let delay = end - now + Duration::from_millis(16);
        self.wake_at = Some(now + delay);
        Some(delay)
    }

    /// The opacity to paint at `now`. Sets `animating` while the fade needs
    /// frames, and wakes the view when the hold ends. The app's motion
    /// switch and the desktop's reduced motion both skip the fade.
    pub(crate) fn step<V: 'static>(
        &mut self,
        now: Instant,
        motion_off: bool,
        animating: &mut bool,
        cx: &mut Context<V>,
    ) -> f32 {
        let motion_off = motion_off || cx.reduce_motion();
        *animating |= self.fading(now, motion_off);
        if let Some(delay) = self.take_wake(now) {
            self.wake = Some(cx.spawn(async move |view, cx| {
                cx.background_executor().timer(delay).await;
                let _ = view.update(cx, |_, cx| cx.notify());
            }));
        }
        self.opacity(now, motion_off)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_thumb_is_hidden_until_its_list_moves() {
        let now = Instant::now();
        let reveal = Reveal::default();
        assert_eq!(reveal.opacity(now, false), 0.0);
        assert!(!reveal.fading(now, false));
    }

    #[test]
    fn a_thumb_holds_then_fades_then_hides() {
        let start = Instant::now();
        let mut reveal = Reveal::default();
        reveal.moved(start);
        assert_eq!(reveal.opacity(start, false), 1.0);
        assert_eq!(reveal.opacity(start + IDLE - Duration::from_millis(1), false), 1.0);
        assert!(!reveal.fading(start + IDLE / 2, false));

        let mid = reveal.opacity(start + IDLE + FADE_OUT / 2, false);
        assert!(mid > 0.0 && mid < 1.0, "half way through the fade: {mid}");
        assert!(reveal.fading(start + IDLE, false));
        assert!(reveal.fading(start + IDLE + FADE_OUT / 2, false));

        assert_eq!(reveal.opacity(start + IDLE + FADE_OUT, false), 0.0);
        assert!(!reveal.fading(start + IDLE + FADE_OUT, false));
    }

    #[test]
    fn moving_again_restarts_the_hold() {
        let start = Instant::now();
        let mut reveal = Reveal::default();
        reveal.moved(start);
        reveal.moved(start + IDLE + FADE_OUT / 2);
        assert_eq!(reveal.opacity(start + IDLE + FADE_OUT, false), 1.0);
    }

    #[test]
    fn with_motion_off_a_thumb_snaps_away_after_the_hold() {
        let start = Instant::now();
        let mut reveal = Reveal::default();
        reveal.moved(start);
        assert_eq!(reveal.opacity(start + IDLE / 2, true), 1.0);
        assert_eq!(reveal.opacity(start + IDLE, true), 0.0);
        assert!(!reveal.fading(start + IDLE, true));
    }

    #[test]
    fn a_hold_keeps_one_pending_wake_and_asks_again_once_it_has_fired() {
        let frame = Duration::from_millis(16);
        let start = Instant::now();
        let mut reveal = Reveal::default();
        assert_eq!(reveal.take_wake(start), None);
        reveal.moved(start);
        assert_eq!(reveal.take_wake(start), Some(IDLE + frame));

        // Scrolling on: the pending wake still covers the frames before it fires.
        for ms in [16, 32, 500] {
            let now = start + Duration::from_millis(ms);
            reveal.moved(now);
            assert_eq!(reveal.take_wake(now), None, "{ms} ms");
        }

        // It fires before the moved hold ends, so it asks for the rest.
        let fired = start + IDLE + frame;
        let end = start + Duration::from_millis(500) + IDLE;
        assert_eq!(reveal.take_wake(fired), Some(end - fired + frame));
        assert_eq!(reveal.take_wake(end), None, "past the hold the fade asks for frames instead");
    }
}
