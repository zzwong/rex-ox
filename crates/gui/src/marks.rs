//! The marks of the programs `rex_core::program` knows, kept in
//! `assets/marks` with where each came from in `SOURCES.md` there.
//!
//! GPUI draws an SVG as a coverage mask in one colour, so every mark is a
//! single shape, as the Lucide icons beside it are. In colour a mark takes
//! its brand's hue where the brand has one; the rest, whose brands are black
//! or white, take the theme's text colour.

use gpui_kit::{
    App, Bounds, Hsla, Pixels, Window,
    component::{Icon, Sizable},
    point, px, size,
};
use rex_core::program::Program;

use crate::{contrast, theme::Theme};

struct MarkSpec {
    path: &'static str,
    bytes: &'static [u8],
    hue: Option<u32>,
    badge: Option<(u32, u32)>,
}

macro_rules! define_marks {
    ($(
        $variant:ident => { key: $key:literal, name: $name:literal, names: [$($alias:literal),*],
                            $(runtime_aliases: [$($runtime:literal),+],)?
                            agent: $agent:literal, hue: $hue:expr, badge: $badge:expr },
    )+) => {
        static MARKS: &[MarkSpec] = &[
            $(MarkSpec {
                path: concat!("marks/", $key, ".svg"),
                bytes: include_bytes!(concat!("../assets/marks/", $key, ".svg")),
                hue: $hue,
                badge: $badge,
            }),+
        ];
    };
}

rex_core::for_each_program!(define_marks);

fn spec(p: Program) -> &'static MarkSpec {
    &MARKS[p as usize]
}

pub fn path(p: Program) -> &'static str {
    spec(p).path
}

pub fn paths() -> impl Iterator<Item = &'static str> {
    MARKS.iter().map(|mark| mark.path)
}

/// The SVG behind an exact asset path, for the app's asset source.
pub fn load(asset: &str) -> Option<&'static [u8]> {
    MARKS.iter().find(|mark| mark.path == asset).map(|mark| mark.bytes)
}

/// The ground and ink of an agent's tile in the walkthrough, as the Mac app
/// draws them: white on the brand's hue, or the brand's own black or white.
pub fn badge(p: Program) -> Option<(u32, u32)> {
    spec(p).badge
}

/// Marks are graphics, not text, so they need the 3:1 of WCAG's non-text
/// contrast rather than text's 4.5:1.
const MARK_RATIO: f32 = 3.0;

/// The mark's colour on `ground`: its hue, moved toward the theme's text
/// colour as far as it takes to stand out, or the text colour itself.
pub fn tint(p: Program, theme: &Theme, ground: u32) -> u32 {
    let Some(h) = spec(p).hue else { return theme.text };
    (0..=10)
        .map(|step| contrast::mix(h, theme.text, step as f32 / 10.0))
        .find(|c| contrast::ratio(*c, ground) >= MARK_RATIO)
        .unwrap_or(theme.text)
}

/// Brand marks fill their square to the edge, where a Lucide outline
/// leaves a margin, so a mark is drawn smaller than the compact icons it
/// sits among to look the same size. A multiple of 4 puts the edges of
/// pixel-grid marks such as Pi's on whole pixels.
pub const SIDE: f32 = 12.0;

pub fn icon(p: Program, side: f32) -> Icon {
    Icon::default().path(path(p)).with_size(px(side))
}

/// Paints a mark centred in `area`, for the terminal stage, which paints
/// directly to the scene.
pub fn paint(p: Program, area: Bounds<Pixels>, side: f32, ink: Hsla, window: &mut Window, cx: &mut App) {
    let side = px(side);
    let bounds = Bounds { origin: area.center() - point(side / 2.0, side / 2.0), size: size(side, side) };
    let _ = window.paint_svg(bounds, path(p).into(), None, Default::default(), ink, cx);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn every_program_has_a_mark_that_loads() {
        assert_eq!(Program::ALL.len(), 84);
        assert!(paths().eq(Program::ALL.into_iter().map(path)));
        for p in Program::ALL {
            let bytes = load(path(p)).unwrap_or_else(|| panic!("{} has no mark", p.name()));
            let text = std::str::from_utf8(bytes).expect("utf-8");
            let svg = roxmltree::Document::parse(text).unwrap_or_else(|err| panic!("{}: {err}", p.key()));
            let root = svg.root_element();
            assert!(root.has_tag_name(("http://www.w3.org/2000/svg", "svg")), "{}", p.key());
            assert_eq!(root.attribute("viewBox"), Some("0 0 24 24"), "{}", p.key());
            let mut shapes = root.children().filter(roxmltree::Node::is_element).peekable();
            assert!(shapes.peek().is_some(), "{} has no shape", p.key());
            for shape in shapes {
                assert!(shape.has_tag_name(("http://www.w3.org/2000/svg", "path")), "{}", p.key());
                assert!(shape.attribute("d").is_some_and(|d| !d.is_empty()), "{}", p.key());
                assert_eq!(shape.attribute("fill"), Some("#000"), "{}", p.key());
            }
            assert_eq!(path(p), format!("marks/{}.svg", p.key()));
        }
        for absent in ["marks/vi.svg", "marks/deno-dark.svg", "marks/HERDR.svg", "marks/herdr", "herdr"] {
            assert!(load(absent).is_none(), "{absent}");
        }
    }

    #[::core::prelude::v1::test]
    fn original_marks_keep_their_hues_and_badges() {
        use Program::*;

        for (p, hue, colors) in [
            (Aider, None, None),
            (Amp, None, None),
            (Antigravity, Some(0x3186ff), Some((0x3186ff, 0xffffff))),
            (ClaudeCode, Some(0xd97757), Some((0xd97757, 0xffffff))),
            (Codex, None, Some((0xf5f5f5, 0x000000))),
            (Copilot, None, None),
            (CursorAgent, None, None),
            (GeminiCli, Some(0x8e75b2), None),
            (Herdr, None, None),
            (OpenCode, None, Some((0x3a3a3a, 0xffffff))),
            (Pi, None, Some((0xefebe7, 0x000000))),
            (QwenCode, Some(0x6950ef), None),
        ] {
            assert_eq!(spec(p).hue, hue, "{p:?}");
            assert_eq!(badge(p), colors, "{p:?}");
        }
    }

    /// The programs added after the agents are plain programs: no settings
    /// preview or onboarding tile treats them as agents.
    #[::core::prelude::v1::test]
    fn later_programs_are_not_agents_and_carry_no_badge() {
        for p in Program::ALL.into_iter().skip(12) {
            assert!(!p.is_agent(), "{}", p.key());
            assert_eq!(badge(p), None, "{}", p.key());
            assert_eq!(path(p), format!("marks/{}.svg", p.key()));
        }
    }

    #[::core::prelude::v1::test]
    fn tinted_marks_stand_out_on_every_theme() {
        for theme in [Theme::kiln(), Theme::paper()] {
            for ground in [theme.bg, theme.chrome, theme.raised] {
                for p in Program::ALL {
                    let c = tint(p, &theme, ground);
                    assert!(contrast::ratio(c, ground) >= MARK_RATIO, "{} on {}: {c:06x}", p.name(), theme.name);
                }
            }
        }
        // A hue that already stands out is kept as it is.
        assert_eq!(tint(Program::ClaudeCode, &Theme::kiln(), Theme::kiln().bg), 0xd97757);
    }

    #[::core::prelude::v1::test]
    fn every_migration_agent_has_a_badge_whose_mark_stands_out() {
        use crate::integrations::{MIGRATION_AGENTS, agent_program};

        assert_eq!(MIGRATION_AGENTS, ["claude", "codex", "opencode", "pi", "agy"]);
        let programs = [Program::ClaudeCode, Program::Codex, Program::OpenCode, Program::Pi, Program::Antigravity];
        for (id, p) in MIGRATION_AGENTS.into_iter().zip(programs) {
            assert_eq!(agent_program(id), Some(p), "{id}");
            let (ground, ink) = badge(p).unwrap_or_else(|| panic!("{} has no badge", p.name()));
            assert!(contrast::ratio(ink, ground) >= MARK_RATIO, "{}: {ink:06x} on {ground:06x}", p.name());
        }
    }
}
