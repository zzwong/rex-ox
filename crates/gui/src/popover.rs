//! The look shared by the toolbar's dropdowns and menus: a raised card that
//! opens from its anchor, a search field, and a solid selection pill.

use std::time::Instant;

use gpui_kit::{prelude::*, *};

use crate::{
    motion::{Feel, Spring, Style},
    theme::{Theme, alpha, color},
    themes::mix,
};

/// How a popover is shown: opening or open, or on its way out.
#[derive(Clone, Copy, Debug)]
pub struct Reveal {
    spring: Spring,
    pub closing: bool,
}

impl Reveal {
    pub fn opening() -> Self {
        let mut spring = Spring::new(0.0, Feel::Span(0.13));
        spring.set(1.0);
        Self { spring, closing: false }
    }

    pub fn close(&mut self) {
        if self.closing {
            return;
        }
        self.closing = true;
        // A dismissal can interrupt the reveal. Start at the painted value
        // and shorten the return trip in proportion to the distance left.
        self.spring.set_feel(Feel::Span(0.08 * self.spring.value()));
        self.spring.set(0.0);
    }

    /// Advances to `now`: 0 is gone, 1 is fully open.
    pub fn step(&mut self, style: Style, now: Instant, animating: &mut bool) -> f32 {
        let v = self.spring.step(style, now);
        *animating |= !self.spring.settled();
        v
    }

    pub fn visible(&self) -> bool {
        self.spring.value() > 0.0
    }

    /// Closed and finished fading.
    pub fn gone(&self) -> bool {
        self.closing && self.spring.settled()
    }
}

/// Which way a popover opens from the bar it belongs to: down from a bar
/// along the window's top, or up from one along its bottom, with how far
/// the card's near edge is from that edge of the window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Hang {
    Down(f32),
    Up(f32),
}

impl Hang {
    pub const fn depth(self) -> f32 {
        match self {
            Self::Down(d) | Self::Up(d) => d,
        }
    }

    /// The same way, `by` nearer the window's edge, so the card overlaps
    /// the bar.
    pub const fn inset(self, by: f32) -> Self {
        match self {
            Self::Down(d) => Self::Down(d - by),
            Self::Up(d) => Self::Up(d - by),
        }
    }

    /// Places `card` there at reveal `open`. Opening, it settles the last
    /// few pixels away from the bar.
    pub fn place(self, card: Div, open: f32) -> Div {
        let lag = 4.0 * (1.0 - open.min(1.0));
        match self {
            Self::Down(d) => card.top(px(d - lag)),
            Self::Up(d) => card.bottom(px(d - lag)),
        }
    }
}

/// The card's size at reveal `t`, grown from its anchor: it widens a little
/// and unrolls away from the bar it hangs from. Text keeps its size; the card clips it.
pub fn revealed(w: f32, h: f32, t: f32) -> (f32, f32) {
    (w * (0.94 + 0.06 * t), h * (0.86 + 0.14 * t))
}

pub fn card(theme: &Theme, open: f32) -> Div {
    div()
        .overflow_hidden()
        .rounded(px(11.0))
        .bg(color(theme.raised))
        .border_1()
        .border_color(theme.interface_edge(if theme.dark { alpha(0xffffff, 0.09) } else { alpha(0x000000, 0.12) }))
        .opacity(open.clamp(0.0, 1.0))
        .shadow(shadow(theme, open))
}

pub fn secondary_text(theme: &Theme) -> u32 {
    theme.legible(theme.muted, [theme.raised])
}

pub fn shadow(theme: &Theme, open: f32) -> Vec<BoxShadow> {
    let (ambient, edge) = if theme.dark { (0.40, 0.25) } else { (0.16, 0.12) };
    let layer = |opacity, y, blur| BoxShadow {
        color: alpha(0x000000, opacity * open),
        offset: point(px(0.0), px(y)),
        blur_radius: px(blur),
        spread_radius: px(0.0),
        inset: false,
    };
    vec![layer(ambient, 10.0, 28.0), layer(edge, 1.0, 3.0)]
}

pub const FIELD_RADIUS: Pixels = px(8.0);

fn field_tint(theme: &Theme) -> (u32, f32) {
    if theme.dark { (0xffffff, 0.07) } else { (0x000000, 0.06) }
}

/// The inset rounded box a search or filter field sits in.
pub fn field_box(theme: &Theme) -> Div {
    div()
        .h(px(30.0))
        .flex()
        .items_center()
        .gap(px(6.0))
        .px(px(8.0))
        .rounded(FIELD_RADIUS)
        .bg(alpha(field_tint(theme).0, field_tint(theme).1))
        .text_color(color(theme.muted))
}

/// What [`field_box`] paints over `ground`.
pub fn field_ground(ground: u32, theme: &Theme) -> u32 {
    let (tint, amount) = field_tint(theme);
    mix(ground, tint, amount)
}

/// The selection: a solid accent pill. It sits on its row at once and never
/// slides there, since a pill still on its way reads as the pointer or the
/// arrow keys running late.
pub fn highlight(theme: &Theme, y: f32, h: f32) -> Div {
    div().absolute().top(px(y)).left(px(5.0)).right(px(5.0)).h(px(h)).rounded(px(8.0)).bg(color(theme.accent))
}

pub const SEPARATOR_H: f32 = 9.0;

/// A thin rule between groups of rows.
pub fn separator(theme: &Theme) -> Div {
    div()
        .h(px(SEPARATOR_H))
        .flex()
        .items_center()
        .px(px(12.0))
        .child(div().h(px(1.0)).w_full().bg(theme.interface_edge(alpha(theme.faint, 0.35))))
}

#[cfg(test)]
mod tests {
    use super::{Instant, Reveal, Style};
    use std::time::Duration;

    #[test]
    fn reveals_stop_requesting_frames_and_respect_motion_preferences() {
        let now = Instant::now();
        for (style, open_ms, close_ms) in [(Style::Off, 0, 0), (Style::Snappy, 130, 80), (Style::Natural, 169, 104)] {
            let mut reveal = Reveal::opening();
            let mut moving = false;
            let start = reveal.step(style, now, &mut moving);
            assert_eq!(moving, style != Style::Off);
            assert!(start > 0.0);
            let opened = now + Duration::from_millis(open_ms);
            moving = false;
            assert_eq!(reveal.step(style, opened, &mut moving), 1.0);
            assert!(!moving);
            reveal.close();
            reveal.step(style, opened, &mut moving);
            assert_eq!(moving, style != Style::Off);
            moving = false;
            assert_eq!(reveal.step(style, opened + Duration::from_millis(close_ms), &mut moving), 0.0);
            assert!(!moving && reveal.gone());
        }
    }

    #[test]
    fn closing_mid_reveal_never_flashes_the_full_card() {
        let now = Instant::now();
        let mut reveal = Reveal::opening();
        let mut moving = false;
        let start = reveal.step(Style::Natural, now, &mut moving);
        reveal.close();
        let partial = reveal.step(Style::Natural, now, &mut moving);
        assert!(partial < start);
        reveal.close();
        moving = false;
        reveal.step(Style::Natural, now + Duration::from_millis(20), &mut moving);
        assert!(reveal.gone() && !moving);
    }
}
