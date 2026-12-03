//! What the stage draws around its panes besides the panes themselves: the
//! active pane's highlight and glow, the shadows panes drop, and the bar a
//! working program draws along its pane. The choices are made here, once a
//! frame, so the drawing code asks one value rather than the settings.

use std::time::Instant;

use gpui_kit::{Bounds, Pixels};

use crate::{
    activity::State,
    motion::{Feel, Spring, Style},
    settings::{HighlightAnimation, HighlightColor, PaneProgress, Settings},
    theme::Theme,
};

/// A shadow cast straight down.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shadow {
    pub alpha: f32,
    pub offset_y: f32,
    pub blur: f32,
}

/// A color with the opacity to draw it at.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ink {
    pub rgb: u32,
    pub alpha: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PaneDecor {
    /// The active pane's edge, unless the highlight is off.
    pub ring: Option<Ink>,
    /// The glow on the chrome around the active pane.
    pub glow: Option<Ink>,
    pub tile_shadow: Option<Shadow>,
    /// The hairline a tiled pane draws at its own edge when it casts no
    /// shadow, where its surface is too close to the chrome's to stand out.
    pub tile_edge: Option<Ink>,
    /// Floating panes overlap what is under them, so they always cast one.
    pub float_shadow: Shadow,
    pub float_border: Ink,
    /// A floating card's border while one of its panes has focus.
    pub float_border_focused: Ink,
    pub progress: PaneProgress,
}

/// The glow's strength against the edge's: an 85% edge gets a 0.30 glow.
const GLOW_SHARE: f32 = 0.35;
/// A focused floating card's border against the edge's: 0.55 at 85%.
const FLOAT_BORDER_SHARE: f32 = 0.65;
/// The hairline the float header already draws under its bar.
const HAIRLINE_ALPHA: f32 = 0.25;

impl PaneDecor {
    pub fn new(settings: &Settings, theme: &Theme) -> Self {
        let strength = f32::from(settings.highlight_opacity) / 100.0;
        let rgb = highlight_rgb(settings.highlight_color, theme);
        let ring = settings.highlight_active_pane.then_some(Ink { rgb, alpha: strength });
        let glow = ring.filter(|_| settings.active_pane_glow).map(|r| Ink { alpha: r.alpha * GLOW_SHARE, ..r });
        let tile_shadow = settings.pane_shadows.then_some(Shadow {
            alpha: if theme.dark { 0.35 } else { 0.10 },
            offset_y: 2.0,
            blur: 10.0,
        });
        let float_border = Ink { rgb: theme.faint, alpha: 0.40 };
        Self {
            ring,
            glow,
            tile_shadow,
            tile_edge: (tile_shadow.is_none() && needs_edge(theme))
                .then_some(Ink { rgb: theme.faint, alpha: HAIRLINE_ALPHA }),
            float_shadow: Shadow { alpha: if theme.dark { 0.45 } else { 0.16 }, offset_y: 8.0, blur: 24.0 },
            float_border,
            float_border_focused: ring.map_or(float_border, |r| Ink { alpha: r.alpha * FLOAT_BORDER_SHARE, ..r }),
            progress: settings.pane_progress,
        }
    }
}

pub fn highlight_rgb(choice: HighlightColor, theme: &Theme) -> u32 {
    match choice {
        HighlightColor::Accent => theme.accent,
        HighlightColor::Red => theme.ansi[1],
        HighlightColor::LightBlue => theme.ansi[12],
        HighlightColor::Green => theme.ansi[2],
        HighlightColor::Amber => theme.ansi[3],
        HighlightColor::Cyan => theme.ansi[6],
        HighlightColor::Purple => theme.ansi[5],
        HighlightColor::White => theme.ansi[7],
        HighlightColor::TerminalText => theme.fg,
        HighlightColor::Custom(rgb) => rgb,
    }
}

/// Whether a pane's surface sits too close to the chrome to read as its own
/// surface without a shadow, judged by contrast between the two.
fn needs_edge(theme: &Theme) -> bool {
    crate::themes::contrast_ratio(theme.bg, theme.chrome) < EDGE_CONTRAST
}

/// Below this contrast the gap between panes stops reading as a gap.
const EDGE_CONTRAST: f32 = 1.12;

/// What a pane's bar shows for its program's headline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bar {
    /// Filled to a percentage.
    Fill(u8),
    /// A light sweeping across, for work with no percentage.
    Sweep,
}

pub fn pane_bar(mode: PaneProgress, state: State, progress: Option<u8>) -> Option<Bar> {
    if !matches!(state, State::Working | State::Blocked) {
        return None;
    }
    match (mode, progress) {
        (PaneProgress::Off, _) => None,
        (_, Some(p)) => Some(Bar::Fill(p)),
        (PaneProgress::Percentage, None) => None,
        (PaneProgress::Always, None) => Some(Bar::Sweep),
    }
}

/// The active pane's highlight crossfades between panes or switches at once.
#[derive(Debug, Default)]
pub struct FocusRing {
    block: Option<String>,
    /// How far the highlight has come in on its pane, for Fade.
    shown: Option<Spring>,
    leaving: Option<Leaving>,
    /// Where the highlight was last drawn, for a fade to start from if its
    /// pane closes.
    last: Option<Bounds<Pixels>>,
}

#[derive(Debug)]
struct Leaving {
    block: String,
    at: Bounds<Pixels>,
    fade: Spring,
}

impl FocusRing {
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// Points the highlight at `block`, or clears it when there is no target.
    pub fn aim(&mut self, block: Option<&str>, how: HighlightAnimation) {
        let Some(block) = block else {
            self.clear();
            return;
        };
        let moved = self.block.as_deref().is_some_and(|b| b != block);
        match how {
            HighlightAnimation::Fade => {
                if moved && let (Some(old), Some(at)) = (self.block.take(), self.last) {
                    let from = self.shown.as_ref().map_or(1.0, Spring::value);
                    let mut fade = Spring::new(from, crate::motion::HIGHLIGHT_FADE);
                    fade.set(0.0);
                    self.leaving = Some(Leaving { block: old, at, fade });
                    let mut shown = Spring::new(0.0, crate::motion::HIGHLIGHT_FADE);
                    shown.set(1.0);
                    self.shown = Some(shown);
                } else if self.shown.is_none() {
                    self.shown = Some(Spring::new(1.0, Feel::Quick));
                }
            }
            HighlightAnimation::Off => {
                self.shown = None;
                self.leaving = None;
            }
        }
        self.block = Some(block.to_owned());
    }

    /// Advances the highlight to `now` and returns where to draw it, each
    /// with how strongly, and whether it's still animating. `drawn` holds
    /// the panes' current positions on screen.
    pub fn step(
        &mut self,
        drawn: &[(String, Bounds<Pixels>)],
        style: Style,
        now: Instant,
    ) -> (Vec<(Bounds<Pixels>, f32)>, bool) {
        let mut out = Vec::with_capacity(2);
        let mut moving = false;
        let on_screen = |block: &str| drawn.iter().find(|(b, _)| b == block).map(|(_, r)| *r);
        if let Some(l) = &mut self.leaving {
            let f = l.fade.step(style, now);
            if let Some(r) = on_screen(&l.block) {
                l.at = r;
            }
            if l.fade.settled() {
                self.leaving = None;
            } else {
                moving = true;
                out.push((l.at, f));
            }
        }
        let Some(block) = self.block.as_deref() else { return (out, moving) };
        let strength = self.shown.as_mut().map_or(1.0, |s| {
            let v = s.step(style, now);
            moving |= !s.settled();
            v
        });
        if let Some(r) = on_screen(block) {
            self.last = Some(r);
            out.push((r, strength));
        }
        (out, moving)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use gpui_kit::{point, px, size};

    use super::*;

    fn rect(x: f32) -> Bounds<Pixels> {
        Bounds { origin: point(px(x), px(0.0)), size: size(px(100.0), px(80.0)) }
    }

    fn panes() -> Vec<(String, Bounds<Pixels>)> {
        vec![("a".into(), rect(0.0)), ("b".into(), rect(200.0))]
    }

    /// Runs the highlight until it settles, returning each frame's output.
    fn run(ring: &mut FocusRing, style: Style) -> Vec<Vec<(Bounds<Pixels>, f32)>> {
        let drawn = panes();
        let mut now = Instant::now();
        let mut frames = Vec::new();
        for _ in 0..400 {
            now += Duration::from_millis(8);
            let (out, moving) = ring.step(&drawn, style, now);
            frames.push(out);
            if !moving {
                break;
            }
        }
        frames
    }

    fn settings() -> Settings {
        Settings::default()
    }

    #[test]
    fn the_enabled_highlight_is_an_accent_edge_with_no_glow() {
        let theme = Theme::kiln();
        assert!(PaneDecor::new(&settings(), &theme).ring.is_none());
        let d = PaneDecor::new(&Settings { highlight_active_pane: true, ..settings() }, &theme);
        let ring = d.ring.unwrap();
        assert_eq!(ring.rgb, theme.accent);
        assert_eq!(ring.alpha, 1.0);
        assert_eq!(d.glow, None);
        assert_eq!(d.tile_shadow, None);
        assert_eq!(d.progress, PaneProgress::Off);
        assert_eq!(d.float_border_focused.rgb, theme.accent);
    }

    #[test]
    fn turning_the_highlight_off_takes_the_glow_and_the_float_tint_with_it() {
        let theme = Theme::paper();
        let s = Settings { highlight_active_pane: false, active_pane_glow: true, ..settings() };
        let d = PaneDecor::new(&s, &theme);
        assert_eq!((d.ring, d.glow), (None, None));
        assert_eq!(d.float_border_focused, d.float_border);
    }

    #[test]
    fn the_glow_follows_the_highlights_color_and_strength() {
        let theme = Theme::kiln();
        let s = Settings {
            highlight_active_pane: true,
            highlight_color: HighlightColor::TerminalText,
            highlight_opacity: 80,
            active_pane_glow: true,
            ..settings()
        };
        let d = PaneDecor::new(&s, &theme);
        let (ring, glow) = (d.ring.unwrap(), d.glow.unwrap());
        assert_eq!((ring.rgb, glow.rgb), (theme.fg, theme.fg));
        assert!((ring.alpha - 0.8).abs() < 1e-6);
        assert!((glow.alpha - 0.8 * GLOW_SHARE).abs() < 1e-6);
    }

    #[test]
    fn shadows_replace_the_hairline_and_floats_always_cast_one() {
        for theme in [Theme::kiln(), Theme::paper()] {
            let off = PaneDecor::new(&settings(), &theme);
            let on = PaneDecor::new(&Settings { pane_shadows: true, ..settings() }, &theme);
            assert!(off.tile_shadow.is_none() && on.tile_shadow.is_some());
            assert!(on.tile_edge.is_none(), "a pane with a shadow needs no hairline");
            assert!(off.float_shadow.alpha > 0.0 && off.float_shadow == on.float_shadow);
        }
        // Kiln's panes sit a shade off its chrome; Paper's stand out alone.
        assert!(PaneDecor::new(&settings(), &Theme::kiln()).tile_edge.is_some());
        assert!(PaneDecor::new(&settings(), &Theme::paper()).tile_edge.is_none());
    }

    #[test]
    fn the_bar_shows_by_mode_state_and_percentage() {
        use PaneProgress::*;
        for state in [State::Idle, State::Done, State::Error] {
            assert_eq!(pane_bar(Always, state, Some(40)), None);
        }
        for state in [State::Working, State::Blocked] {
            assert_eq!(pane_bar(Off, state, Some(40)), None);
            assert_eq!(pane_bar(Off, state, None), None);
            assert_eq!(pane_bar(Percentage, state, Some(40)), Some(Bar::Fill(40)));
            assert_eq!(pane_bar(Percentage, state, None), None);
            assert_eq!(pane_bar(Always, state, Some(0)), Some(Bar::Fill(0)));
            assert_eq!(pane_bar(Always, state, None), Some(Bar::Sweep));
        }
    }

    #[test]
    fn fade_crosses_from_the_old_pane_to_the_new() {
        let mut ring = FocusRing::default();
        ring.aim(Some("a"), HighlightAnimation::Fade);
        let first = run(&mut ring, Style::Snappy);
        assert_eq!(first[0], vec![(rect(0.0), 1.0)], "the first highlight shows at once");
        ring.aim(Some("b"), HighlightAnimation::Fade);
        let frames = run(&mut ring, Style::Snappy);
        let (old, new) = (frames[0][0], frames[0][1]);
        assert_eq!((old.0, new.0), (rect(0.0), rect(200.0)), "never anywhere between");
        assert!(old.1 < 1.0 && new.1 > 0.0 && new.1 < 1.0);
        assert_eq!(frames.last().unwrap(), &vec![(rect(200.0), 1.0)]);
    }

    #[test]
    fn off_switches_at_once_and_the_animation_style_off_stops_everything() {
        let mut ring = FocusRing::default();
        ring.aim(Some("a"), HighlightAnimation::Off);
        run(&mut ring, Style::Snappy);
        ring.aim(Some("b"), HighlightAnimation::Off);
        assert_eq!(run(&mut ring, Style::Snappy), vec![vec![(rect(200.0), 1.0)]]);

        let mut ring = FocusRing::default();
        ring.aim(Some("a"), HighlightAnimation::Fade);
        run(&mut ring, Style::Off);
        ring.aim(Some("b"), HighlightAnimation::Fade);
        assert_eq!(run(&mut ring, Style::Off), vec![vec![(rect(200.0), 1.0)]]);
    }

    #[test]
    fn no_target_takes_the_highlight_away() {
        let mut ring = FocusRing::default();
        ring.aim(Some("a"), HighlightAnimation::Fade);
        run(&mut ring, Style::Snappy);
        ring.aim(Some("b"), HighlightAnimation::Fade);
        ring.aim(None, HighlightAnimation::Fade);
        let (rings, moving) = ring.step(&panes(), Style::Snappy, Instant::now());
        assert!(rings.is_empty() && !moving);
    }
}
