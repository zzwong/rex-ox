use gpui_kit::{
    App, Background, BorderStyle, Bounds, Hsla, Pixels, Window, linear_color_stop, linear_gradient, point, px, quad,
    size,
};
use rex_core::program::Program;

use crate::{
    icons::{self, IconName},
    theme::{Theme, alpha, color},
};

use super::{
    artwork,
    optical::{self, Variant},
    path,
    tiles::{self, Glyph},
};

pub(crate) const ASPECT: f32 = 118.0 / 92.0;

/// The glyph box inside a tile, as a fraction of the tile's height, before
/// `optical::fit` scales it per program. The scales give colour artwork and
/// the monochrome mask the same visible size, so a tile's glyph keeps its
/// size when its artwork arrives or fails.
pub(crate) const GLYPH: f32 = 0.54;

/// Shell symbols are drawn with their own padding, so they fill more of a
/// tile's height than a program mask does.
pub(crate) const SHELL_GLYPH: f32 = 0.7;

pub(crate) fn dimensions(height: f32) -> gpui_kit::Size<Pixels> {
    size(px((height * ASPECT).round()), px(height))
}

pub(crate) fn centered(area: Bounds<Pixels>, dimensions: gpui_kit::Size<Pixels>, window: &Window) -> Bounds<Pixels> {
    let size = dimensions.map(|edge| window.pixel_snap(edge));
    let origin = window.pixel_snap_point(area.center() - point(size.width / 2.0, size.height / 2.0));
    Bounds { origin, size }
}

pub(crate) fn plate(bounds: Bounds<Pixels>, fill: impl Into<Background>, edge: Hsla, window: &mut Window) {
    window.paint_quad(quad(
        bounds,
        bounds.size.height * 0.22,
        fill,
        window.pixel_snap(px(1.0)),
        edge,
        BorderStyle::Solid,
    ));
}

pub(crate) fn neutral_edge(text: u32, active: bool) -> Hsla {
    alpha(text, if active { 0.12 } else { 0.07 })
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ProgramTile {
    pub program: Program,
    pub colour: bool,
    pub show_artwork: bool,
    pub backdrop: u32,
    pub edge: Hsla,
    pub ink: Hsla,
    pub opacity: f32,
}

impl ProgramTile {
    pub(crate) fn new(program: Program, theme: &Theme, colour: bool, active: bool, show_artwork: bool) -> Self {
        Self {
            program,
            colour,
            show_artwork,
            backdrop: theme.bg,
            edge: neutral_edge(theme.text, active),
            ink: color(if active { theme.text } else { theme.muted }),
            opacity: 1.0,
        }
    }

    pub(crate) fn paint(self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        if bounds.intersect(&window.content_mask().bounds).is_empty() {
            return;
        }
        let ink = if self.colour {
            let tile = tiles::tile(self.program);
            let fill = gradient(tile.top, tile.bottom, self.opacity);
            plate(bounds, fill, alpha(0x000000, 0.12 * self.opacity), window);
            if tile.glyph == Glyph::Colour && self.show_artwork && self.opacity == 1.0 {
                let glyph = glyph_bounds(bounds, self.program, Variant::Colour, window);
                if artwork::paint(self.program, glyph, window, cx) {
                    return;
                }
            }
            let ink = match tile.glyph {
                Glyph::White => 0xffffff,
                Glyph::Dark => 0x171717,
                Glyph::Colour => fallback_ink(tile.top, tile.bottom),
            };
            color(ink)
        } else {
            plate(bounds, alpha(self.backdrop, self.opacity), self.edge.opacity(self.opacity), window);
            self.ink
        };
        let ink = ink.opacity(self.opacity);
        let glyph = glyph_bounds(bounds, self.program, Variant::Mask, window);
        if let Some(path) = path(self.program) {
            let _ = window.paint_svg(glyph, path.into(), None, Default::default(), ink, cx);
        } else {
            // Lua's artwork is the only mark without a coverage mask. Its mask
            // scale in `optical::fit` sizes this icon to match the artwork.
            icons::paint(IconName::Terminal, glyph, glyph.size.height.as_f32(), ink, window, cx);
        }
    }
}

pub(crate) fn glyph_bounds(
    bounds: Bounds<Pixels>,
    program: Program,
    variant: Variant,
    window: &Window,
) -> Bounds<Pixels> {
    let side = bounds.size.height * GLYPH * optical::fit(program).scale(variant);
    centered(bounds, size(side, side), window)
}

/// The side a shell symbol is drawn at in `tile`, so the symbol grows and
/// shrinks with the tile it sits in.
pub(crate) fn shell_side(tile: Bounds<Pixels>) -> f32 {
    tile.size.height.as_f32() * SHELL_GLYPH
}

fn fallback_ink(top: u32, bottom: u32) -> u32 {
    let contrast = |ink| crate::contrast::ratio(top, ink).min(crate::contrast::ratio(bottom, ink));
    if contrast(0xffffff) >= contrast(0x171717) { 0xffffff } else { 0x171717 }
}

pub(crate) fn gradient(top: u32, bottom: u32, opacity: f32) -> Background {
    linear_gradient(180.0, linear_color_stop(alpha(top, opacity), 0.0), linear_color_stop(alpha(bottom, opacity), 1.0))
}
