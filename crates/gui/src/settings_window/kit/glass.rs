//! The material under, and in front of, a Settings tile's mark.

use gpui_kit::{prelude::*, *};

use super::{OFF_TILE, TileSize};
use crate::{
    icons::{TILE_HALO, tile_reflection},
    settings::IconStyle,
    theme::{IconKey, Theme, alpha, color},
    themes::{contrast_ratio, mix},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Finish {
    Tint,
    Spectrum,
    Prompt,
}

/// What a style gives each part of the finish a theme leaves out, in percent
/// of Glass's.
pub fn style_value(style: IconStyle, key: IconKey) -> u8 {
    match (style, key) {
        (IconStyle::Glass, _) => 100,
        // Flat is one colour: nothing lights, shades or rims it.
        (IconStyle::Flat, _) => 0,
        // A hairline keeps the neutral tile's edge on any ground, and the
        // sheen's height is there for a theme that turns the sheen on.
        (IconStyle::Monochrome, IconKey::Rim | IconKey::SheenHeight) => 100,
        (IconStyle::Monochrome, _) => 0,
    }
}

/// How every tile in a window is finished: the icon style, with the parts the
/// theme sets in place of the style's.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct IconFinish {
    style: IconStyle,
    /// Each part as a fraction of Glass's, in `IconKey::ALL`'s order.
    parts: [f32; IconKey::ALL.len()],
    /// The neutral face a monochrome tile has in place of its colour.
    ground: u32,
    /// What the Settings sidebar is drawn in, which a flat tile needs an
    /// edge to stand out from when its colour is too close.
    backdrop: u32,
    text: u32,
    muted: u32,
}

impl IconFinish {
    pub fn new(style: IconStyle, theme: &Theme) -> Self {
        let parts = IconKey::ALL.map(|key| f32::from(theme.icons.get(key).unwrap_or(style_value(style, key))) / 100.0);
        // A light theme's tiles are raised white cards; a dark theme's sit a
        // step above the window, toward its text.
        let ground = if theme.dark { mix(theme.bg, theme.text, 0.13) } else { theme.raised };
        Self { style, parts, ground, backdrop: super::sidebar_rgb(theme), text: theme.text, muted: theme.muted }
    }

    fn part(&self, key: IconKey) -> f32 {
        self.parts[key as usize]
    }
}

/// The least contrast a flat tile has with the sidebar before it gets an edge.
const FLAT_EDGE_CONTRAST: f32 = 2.0;

fn ramp(angle: f32, top: Hsla, bottom: Hsla) -> Background {
    linear_gradient(angle, linear_color_stop(top, 0.0), linear_color_stop(bottom, 1.0))
}

/// The face's top and bottom, `range` of Glass's distance apart.
fn tinted_face(bg: u32, range: f32) -> (Hsla, Hsla) {
    if bg == OFF_TILE {
        return (color(mix(bg, 0xffffff, 0.085 * range)), color(mix(bg, 0, 0.065 * range)));
    }
    let base = color(bg);
    // Put reds on the same side of the hue seam. Warm highlights approach
    // yellow without passing through it into green; blues pick up cyan.
    let hue = if base.h > 0.94 { base.h - 1.0 } else { base.h };
    let (lit, deep) = if hue <= 0.20 {
        (hue + (1.0 / 6.0 - hue).clamp(-0.048, 0.048) * range, hue - 0.010 * range)
    } else {
        (hue - 0.048 * range, hue + 0.026 * range)
    };
    let top = hsla(lit.rem_euclid(1.0), base.s, base.l + (1.0 - base.l) * 0.24 * range, 1.0);
    let saturation = (base.s + base.s * (1.0 - base.s) * 0.55 * range).min(1.0);
    let bottom = hsla(deep.rem_euclid(1.0), saturation, base.l * (1.0 - (0.10 - 0.04 * base.s) * range), 1.0);
    (top, bottom)
}

/// The layers a tile draws, worked out from its colour, finish and style.
struct Layers {
    face: Background,
    /// The edge, or none when the face reaches the tile's edge.
    rim: Option<Background>,
    /// Warm corners across the spectrum face, at this opacity.
    corners: f32,
    ink: Hsla,
    sheen: Hsla,
    halo: Option<Hsla>,
    /// The mark's shadow, a pixel lower.
    contact: Option<Hsla>,
    glaze: Option<Hsla>,
}

impl Layers {
    fn new(bg: u32, finish: Finish, icons: &IconFinish) -> Self {
        if icons.style == IconStyle::Monochrome {
            Self::monochrome(bg == OFF_TILE, icons)
        } else {
            Self::colour(bg, finish, icons)
        }
    }

    fn colour(bg: u32, finish: Finish, icons: &IconFinish) -> Self {
        let off = bg == OFF_TILE;
        let prompt = finish == Finish::Prompt;
        let spectrum = finish == Finish::Spectrum;
        let range = icons.part(IconKey::Gradient);
        let rim = icons.part(IconKey::Rim);
        let glow = icons.part(IconKey::Glow);
        let toward = |c: u32, t: f32| color(mix(bg, c, t.min(1.0)));
        let (top, bottom) =
            if prompt { (toward(0xffffff, 0.17 * range), toward(0, 0.13 * range)) } else { tinted_face(bg, range) };
        let face = if spectrum {
            ramp(100.0, toward(0x00def0, range), toward(0xb731ff, range))
        } else {
            ramp(174.0, top, bottom)
        };
        let rim = if rim > 0.0 {
            Some(if spectrum {
                ramp(145.0, toward(0xb4fff2, rim), toward(0xba5520, rim))
            } else {
                let lift = if off { 0.26 } else { 0.56 };
                ramp(160.0, toward(0xffffff, lift * rim), toward(0, 0.38 * rim))
            })
        } else {
            // A flat tile as dark as a dark sidebar, or as light as a light
            // one, keeps its outline with a hairline toward the text colour.
            let lost = icons.style == IconStyle::Flat && contrast_ratio(bg, icons.backdrop) < FLAT_EDGE_CONTRAST;
            lost.then(|| Background::from(toward(icons.text, 0.20)))
        };
        let ink = if prompt { 0xa1ff92 } else { 0xffffff };
        let (shine, shade) = match finish {
            Finish::Prompt => (0.14, alpha(bg, 0.31)),
            Finish::Spectrum => (0.40, alpha(0xff8819, 0.32)),
            Finish::Tint if off => (0.15, alpha(bg, 0.20)),
            Finish::Tint => (0.35, Hsla { a: 0.22, ..bottom }),
        };
        let halo = if prompt { alpha(ink, 0.34) } else { alpha(0x211332, 0.19) };
        Self {
            face,
            rim,
            corners: if spectrum { range.min(1.0) } else { 0.0 },
            ink: color(ink),
            sheen: alpha(0xffffff, shine * icons.part(IconKey::Sheen)),
            halo: (!off).then(|| scaled(halo, glow)).flatten(),
            contact: (!prompt && !off).then(|| scaled(alpha(0x1b1035, 0.24), glow)).flatten(),
            glaze: scaled(shade, range),
        }
    }

    /// No colour of the tile's own: a neutral face, the mark in the text
    /// colour, and a paused tile's mark muted.
    fn monochrome(off: bool, icons: &IconFinish) -> Self {
        let ground = icons.ground;
        let range = icons.part(IconKey::Gradient);
        let rim = icons.part(IconKey::Rim);
        let glow = icons.part(IconKey::Glow);
        let toward = |c: u32, t: f32| color(mix(ground, c, t.min(1.0)));
        let ink = if off { icons.muted } else { icons.text };
        Self {
            face: ramp(174.0, toward(0xffffff, 0.14 * range), toward(0, 0.08 * range)),
            rim: (rim > 0.0).then(|| ramp(160.0, toward(icons.text, 0.20 * rim), toward(icons.text, 0.13 * rim))),
            corners: 0.0,
            ink: color(ink),
            sheen: alpha(0xffffff, 0.35 * icons.part(IconKey::Sheen)),
            halo: scaled(alpha(ink, 0.22), glow),
            contact: scaled(alpha(0x000000, 0.20), glow),
            glaze: None,
        }
    }
}

/// `c` with its opacity times `t`, or none when that leaves nothing.
fn scaled(c: Hsla, t: f32) -> Option<Hsla> {
    (t > 0.0).then_some(Hsla { a: (c.a * t).min(1.0), ..c })
}

pub(super) fn tile<E: IntoElement>(
    bg: u32,
    size: TileSize,
    finish: Finish,
    icons: &IconFinish,
    mark: impl Fn() -> E,
) -> Div {
    let Layers { face, rim, corners, ink, sheen, halo, contact, glaze } = Layers::new(bg, finish, icons);
    let height = (icons.part(IconKey::SheenHeight) * 100.0).round() as u8;

    let side = size.side();
    let radius = side / 4.0;
    let edge = if rim.is_some() { 1.0 } else { 0.0 };
    let inner_radius = px(radius - edge);
    let layer = || div().absolute().inset_0().rounded(inner_radius);
    // Both masks stay inside the face, unlike a shadow on the whole tile.
    let mask = |path: SharedString, ink| svg().path(path).absolute().inset_0().size_full().text_color(ink);
    div().size(px(side)).rounded(px(radius)).when_some(rim, |d, rim| d.bg(rim)).p(px(edge)).flex_shrink_0().child(
        div()
            .size_full()
            .relative()
            .rounded(inner_radius)
            .bg(face)
            .flex()
            .items_center()
            .justify_center()
            .when(corners > 0.0, |face| {
                // Warm corners cross the cyan/violet face, leaving all four hues
                // visible around the palette even at its native 16 px grid.
                let corner = |angle, hue| {
                    linear_gradient(
                        angle,
                        linear_color_stop(alpha(hue, 0.0), 0.35),
                        linear_color_stop(alpha(hue, corners), 0.83),
                    )
                };
                face.child(layer().bg(corner(216.0, 0xffdc00))).child(layer().bg(corner(137.0, 0xff3422)))
            })
            .when(sheen.a > 0.0 && height > 0, |d| d.child(mask(tile_reflection(height), sheen)))
            .when_some(halo, |d, halo| d.child(mask(TILE_HALO.into(), halo)))
            .when_some(contact, |d, contact| {
                // Move only the contact shadow, not the mark, one logical pixel.
                d.child(layer().top(px(2.0)).flex().items_center().justify_center().text_color(contact).child(mark()))
            })
            .text_color(ink)
            .child(mark())
            // The glaze covers both the mark and the face. It shades the
            // original glyph in place instead of moving or softening its edge.
            .when_some(glaze, |d, shade| {
                d.child(layer().bg(linear_gradient(
                    180.0,
                    linear_color_stop(Hsla { a: 0.0, ..shade }, 0.24),
                    linear_color_stop(shade, 0.88),
                )))
            }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings_window::model::Section;

    #[::core::prelude::v1::test]
    fn tinted_face_stays_in_gamut_and_wraps_at_red() {
        for range in [0.0, 0.5, 1.0, 2.0] {
            for r in [0, 1, 127, 254, 255] {
                for g in [0, 1, 127, 254, 255] {
                    for b in [0, 1, 127, 254, 255] {
                        let (top, bottom) = tinted_face(r << 16 | g << 8 | b, range);
                        for tint in [top, bottom] {
                            assert!((0.0..1.0).contains(&tint.h));
                            assert!((0.0..=1.0).contains(&tint.s));
                            assert!((0.0..=1.0).contains(&tint.l));
                        }
                    }
                }
            }
        }
        assert!(tinted_face(0xff0000, 1.0).1.h > 0.98);
        assert!(tinted_face(0xff0010, 1.0).0.h < 0.05);
    }

    #[::core::prelude::v1::test]
    fn yellow_stays_warm_and_the_off_tile_stays_grey() {
        let yellow = color(0xffff00);
        let (top, bottom) = tinted_face(0xffff00, 1.0);
        assert!((top.h - yellow.h).abs() < 1e-6 && bottom.h < yellow.h);
        let (top, bottom) = tinted_face(OFF_TILE, 1.0);
        assert!(top.l > bottom.l);
        for tint in [top, bottom] {
            assert!(tint.s < 0.03);
            assert!((tint.h - color(OFF_TILE).h).abs() < 1e-6);
        }
    }

    #[::core::prelude::v1::test]
    fn no_range_leaves_one_colour() {
        for bg in [0x3b82f6, 0xff5b32, OFF_TILE] {
            let (top, bottom) = tinted_face(bg, 0.0);
            assert_eq!(top, bottom);
            assert_eq!(top.to_rgb(), color(bg).to_rgb());
        }
    }

    fn finish(style: IconStyle, theme: &Theme) -> IconFinish {
        IconFinish::new(style, theme)
    }

    #[::core::prelude::v1::test]
    fn flat_tiles_are_one_colour_with_nothing_over_them() {
        for theme in [Theme::kiln(), Theme::paper()] {
            let flat = finish(IconStyle::Flat, &theme);
            for kind in [Finish::Tint, Finish::Spectrum, Finish::Prompt] {
                for bg in [0x3b82f6, 0x192718, OFF_TILE] {
                    let layers = Layers::new(bg, kind, &flat);
                    let lost = contrast_ratio(bg, flat.backdrop) < FLAT_EDGE_CONTRAST;
                    assert_eq!(layers.rim.is_some(), lost, "{bg:06x} in {}", theme.name);
                    assert!(layers.halo.is_none() && layers.contact.is_none());
                    assert!(layers.glaze.is_none());
                    assert_eq!(layers.corners, 0.0);
                    assert_eq!(layers.sheen.a, 0.0);
                    let one = color(bg);
                    assert_eq!(layers.face, ramp(if kind == Finish::Spectrum { 100.0 } else { 174.0 }, one, one));
                }
            }
        }
    }

    #[::core::prelude::v1::test]
    fn a_dark_flat_tile_has_an_edge_only_on_a_dark_sidebar() {
        let terminal = Section::Terminal.icon_bg();
        let interface = Section::Interface.icon_bg();
        let kiln = finish(IconStyle::Flat, &Theme::kiln());
        let paper = finish(IconStyle::Flat, &Theme::paper());
        for bg in [terminal, interface] {
            assert!(Layers::new(bg, Finish::Tint, &kiln).rim.is_some(), "{bg:06x}");
            assert!(Layers::new(bg, Finish::Tint, &paper).rim.is_none(), "{bg:06x}");
        }
        for section in [Section::General, Section::Notifications, Section::Integrations] {
            assert!(Layers::new(section.icon_bg(), Finish::Tint, &kiln).rim.is_none(), "{section:?}");
        }
    }

    #[::core::prelude::v1::test]
    fn monochrome_marks_take_the_text_colour_on_a_neutral_face() {
        for theme in [Theme::kiln(), Theme::paper()] {
            let mono = finish(IconStyle::Monochrome, &theme);
            let layers = Layers::new(0x3b82f6, Finish::Prompt, &mono);
            assert_eq!(layers.ink, color(theme.text));
            assert!(layers.rim.is_some() && layers.halo.is_none() && layers.glaze.is_none());
            assert_eq!(Layers::new(OFF_TILE, Finish::Tint, &mono).ink, color(theme.muted));
            // The mark keeps the contrast the theme's text has on its window.
            let face = mono.ground;
            assert!(crate::themes::contrast_ratio(face, theme.text) >= 4.5, "{}", theme.name);
            assert!(crate::themes::contrast_ratio(face, theme.muted) >= 3.0, "{}", theme.name);
        }
    }

    #[::core::prelude::v1::test]
    fn a_themes_keys_replace_the_styles_values() {
        let mut theme = Theme::kiln();
        theme.icons.set(IconKey::Rim, Some(150));
        theme.icons.set(IconKey::Glow, Some(0));
        let glass = finish(IconStyle::Glass, &theme);
        assert_eq!(glass.part(IconKey::Rim), 1.5);
        assert_eq!(glass.part(IconKey::Glow), 0.0);
        assert_eq!(glass.part(IconKey::Sheen), 1.0);
        let layers = Layers::new(0x3b82f6, Finish::Tint, &glass);
        assert!(layers.halo.is_none() && layers.contact.is_none());
        let flat = finish(IconStyle::Flat, &theme);
        assert_eq!(flat.part(IconKey::Rim), 1.5);
        assert_eq!(flat.part(IconKey::Gradient), 0.0);
        assert!(Layers::new(0x3b82f6, Finish::Tint, &flat).rim.is_some());
    }

    #[::core::prelude::v1::test]
    fn glass_is_every_part_at_full_strength() {
        let glass = finish(IconStyle::Glass, &Theme::paper());
        assert!(glass.parts.iter().all(|&p| p == 1.0));
        let layers = Layers::new(0x3b82f6, Finish::Tint, &glass);
        assert_eq!(layers.sheen.a, 0.35);
        assert_eq!(layers.halo.map(|h| h.a), Some(0.19));
        assert_eq!(layers.contact.map(|c| c.a), Some(0.24));
        assert_eq!(layers.glaze.map(|g| g.a), Some(0.22));
    }
}
