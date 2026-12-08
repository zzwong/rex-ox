//! The marks of the programs `rex_core::program` knows, kept in
//! `assets/marks` with where each came from in `SOURCES.md` there.
//!
//! Masks use one ink colour, like the Lucide icons beside them. Programs
//! with approved artwork can instead show an embedded full-colour logo.

pub(crate) mod artwork;
#[cfg(test)]
pub(crate) mod test_scene;

use gpui_kit::{
    App, Bounds, Hsla, Pixels, Window,
    component::{Icon, Sizable},
    point, px, size,
};
use rex_core::program::Program;

use crate::{contrast, theme::Theme};

struct MaskSpec {
    path: &'static str,
    bytes: &'static [u8],
}

struct ColourSpec {
    path: &'static str,
    bytes: &'static [u8],
}

struct MarkSpec {
    mask: Option<MaskSpec>,
    colour: Option<ColourSpec>,
    hue: Option<u32>,
    badge: Option<(u32, u32)>,
}

macro_rules! mask_spec {
    (Lua, $key:literal) => {
        None
    };
    ($variant:ident, $key:literal) => {
        Some(MaskSpec {
            path: concat!("marks/", $key, ".svg"),
            bytes: include_bytes!(concat!("../assets/marks/", $key, ".svg")),
        })
    };
}

macro_rules! colour_spec {
    ($key:literal) => {
        None
    };
    ($key:literal, true) => {
        Some(ColourSpec {
            path: concat!("marks/colour/", $key, ".svg"),
            bytes: include_bytes!(concat!("../assets/marks/colour/", $key, ".svg")),
        })
    };
}

macro_rules! define_marks {
    ($(
        $variant:ident => { key: $key:literal, name: $name:literal, names: [$($alias:literal),*],
                            $(runtime_aliases: [$($runtime:literal),+],)?
                            $(app_ids: [$($app_id:literal),+],)?
                            $(python_scripts: [$($script:literal),+],)?
                            agent: $agent:literal, hue: $hue:expr, badge: $badge:expr $(, art: $art:tt)? },
    )+) => {
        static MARKS: &[MarkSpec] = &[
            $(MarkSpec {
                mask: mask_spec!($variant, $key),
                colour: colour_spec!($key $(, $art)?),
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

pub fn path(p: Program) -> Option<&'static str> {
    spec(p).mask.as_ref().map(|mask| mask.path)
}

fn mask_specs() -> impl Iterator<Item = &'static MaskSpec> {
    MARKS.iter().filter_map(|mark| mark.mask.as_ref())
}

pub fn paths() -> impl Iterator<Item = &'static str> {
    mask_specs().map(|mask| mask.path)
}

/// Only coverage masks are exposed to GPUI's SVG asset source.
pub fn load(asset: &str) -> Option<&'static [u8]> {
    mask_specs().find(|mask| mask.path == asset).map(|mask| mask.bytes)
}

pub(crate) fn has_artwork(p: Program) -> bool {
    spec(p).colour.is_some()
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Presentation {
    Artwork,
    Mask,
    Terminal,
}

pub(crate) fn presentation(p: Program, allow_colour: bool) -> Presentation {
    if allow_colour && has_artwork(p) { Presentation::Artwork } else { fallback(p) }
}

pub(crate) fn fallback(p: Program) -> Presentation {
    if path(p).is_some() { Presentation::Mask } else { Presentation::Terminal }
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
    debug_assert!(path(p).is_some());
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
    Icon::default().path(path(p).expect("program has a mask")).with_size(px(side))
}

/// Paints a mark centred in `area`, for the terminal stage, which paints
/// directly to the scene.
pub fn paint(p: Program, area: Bounds<Pixels>, side: f32, ink: Hsla, window: &mut Window, cx: &mut App) {
    let bounds = centered_square(area, side);
    let path = path(p).expect("program has a mask");
    let _ = window.paint_svg(bounds, path.into(), None, Default::default(), ink, cx);
}

fn centered_square(area: Bounds<Pixels>, side: f32) -> Bounds<Pixels> {
    let side = px(side);
    Bounds { origin: area.center() - point(side / 2.0, side / 2.0), size: size(side, side) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn every_program_has_a_mark_that_loads() {
        // 85 programs before the 1.2.0 batch and the 125 rows it adds.
        assert_eq!(Program::ALL.len(), 85 + 125);
        assert_eq!(paths().count(), 84 + 125);
        assert!(paths().eq(Program::ALL.into_iter().filter_map(path)));
        for p in Program::ALL {
            if p == Program::Lua {
                assert_eq!(path(p), None);
                continue;
            }
            let path = path(p).unwrap();
            let bytes = load(path).unwrap_or_else(|| panic!("{} has no mark", p.name()));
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
            assert_eq!(path, format!("marks/{}.svg", p.key()));
        }
        for absent in
            ["marks/lua.svg", "marks/vi.svg", "marks/deno-dark.svg", "marks/HERDR.svg", "marks/herdr", "herdr"]
        {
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
        // The original plain-program cohort: every row before the 1.2.0 batch.
        for p in Program::ALL.into_iter().skip(12).take(73) {
            assert!(!p.is_agent(), "{}", p.key());
            assert_eq!(badge(p), None, "{}", p.key());
        }
    }

    #[::core::prelude::v1::test]
    fn tinted_marks_stand_out_on_every_theme() {
        for theme in [Theme::kiln(), Theme::paper()] {
            for ground in [theme.bg, theme.chrome, theme.raised] {
                for p in Program::ALL.into_iter().filter(|p| path(*p).is_some()) {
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
