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

pub fn path(p: Program) -> &'static str {
    match p {
        Program::Aider => "marks/aider.svg",
        Program::Amp => "marks/amp.svg",
        Program::Antigravity => "marks/antigravity.svg",
        Program::ClaudeCode => "marks/claude-code.svg",
        Program::Codex => "marks/codex.svg",
        Program::Copilot => "marks/copilot.svg",
        Program::CursorAgent => "marks/cursor-agent.svg",
        Program::GeminiCli => "marks/gemini-cli.svg",
        Program::Herdr => "marks/herdr.svg",
        Program::OpenCode => "marks/opencode.svg",
        Program::Pi => "marks/pi.svg",
        Program::QwenCode => "marks/qwen-code.svg",
    }
}

fn svg(p: Program) -> &'static [u8] {
    match p {
        Program::Aider => include_bytes!("../assets/marks/aider.svg"),
        Program::Amp => include_bytes!("../assets/marks/amp.svg"),
        Program::Antigravity => include_bytes!("../assets/marks/antigravity.svg"),
        Program::ClaudeCode => include_bytes!("../assets/marks/claude-code.svg"),
        Program::Codex => include_bytes!("../assets/marks/codex.svg"),
        Program::Copilot => include_bytes!("../assets/marks/copilot.svg"),
        Program::CursorAgent => include_bytes!("../assets/marks/cursor-agent.svg"),
        Program::GeminiCli => include_bytes!("../assets/marks/gemini-cli.svg"),
        Program::Herdr => include_bytes!("../assets/marks/herdr.svg"),
        Program::OpenCode => include_bytes!("../assets/marks/opencode.svg"),
        Program::Pi => include_bytes!("../assets/marks/pi.svg"),
        Program::QwenCode => include_bytes!("../assets/marks/qwen-code.svg"),
    }
}

/// The SVG behind an asset path, for the app's asset source.
pub fn load(asset: &str) -> Option<&'static [u8]> {
    Program::ALL.into_iter().find(|p| path(*p) == asset).map(svg)
}

/// The brand's own hue, from the source each mark came from.
fn hue(p: Program) -> Option<u32> {
    match p {
        Program::Antigravity => Some(0x3186ff),
        Program::ClaudeCode => Some(0xd97757),
        Program::GeminiCli => Some(0x8e75b2),
        Program::QwenCode => Some(0x6950ef),
        _ => None,
    }
}

/// The ground and ink of an agent's tile in the walkthrough, as the Mac app
/// draws them: white on the brand's hue, or the brand's own black or white.
pub fn badge(p: Program) -> Option<(u32, u32)> {
    match p {
        Program::Antigravity => Some((0x3186ff, 0xffffff)),
        Program::ClaudeCode => Some((0xd97757, 0xffffff)),
        Program::Codex => Some((0xf5f5f5, 0x000000)),
        Program::OpenCode => Some((0x3a3a3a, 0xffffff)),
        Program::Pi => Some((0xefebe7, 0x000000)),
        _ => None,
    }
}

/// Marks are graphics, not text, so they need the 3:1 of WCAG's non-text
/// contrast rather than text's 4.5:1.
const MARK_RATIO: f32 = 3.0;

/// The mark's colour on `ground`: its hue, moved toward the theme's text
/// colour as far as it takes to stand out, or the text colour itself.
pub fn tint(p: Program, theme: &Theme, ground: u32) -> u32 {
    let Some(h) = hue(p) else { return theme.text };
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
        for p in Program::ALL {
            let bytes = load(path(p)).unwrap_or_else(|| panic!("{} has no mark", p.name()));
            let text = std::str::from_utf8(bytes).expect("utf-8");
            assert!(text.starts_with("<svg") && text.contains("viewBox=\"0 0 24 24\""), "{}", p.name());
            assert_eq!(path(p), format!("marks/{}.svg", p.key()));
        }
        assert!(load("marks/vim.svg").is_none());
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
        for id in crate::integrations::MIGRATION_AGENTS {
            let p = crate::integrations::agent_program(id).unwrap_or_else(|| panic!("{id} has no program"));
            let (ground, ink) = badge(p).unwrap_or_else(|| panic!("{} has no badge", p.name()));
            assert!(contrast::ratio(ink, ground) >= MARK_RATIO, "{}: {ink:06x} on {ground:06x}", p.name());
        }
    }
}
