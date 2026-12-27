//! Resolve optional ink after shaping, without changing the selected face or its metrics.

use cosmic_text::{Style, Weight, fontdb};
use gpui::{FontId, GlyphOptions};
use gpui_util::collections::FxHashMap;
use swash::scale::image::{Content, Image};

use super::{CosmicTextSystemState, FontEntry};
use crate::glyph_tile::tile_pixels;

#[derive(Default)]
pub(super) struct Variants {
    matches: FxHashMap<(FontId, GlyphOptions), FontId>,
    ids: FxHashMap<(FontId, Ink), FontId>,
}

impl Variants {
    pub(super) fn clear_matches(&mut self) {
        // New faces can change the base weight, but existing atlas IDs must stay valid.
        self.matches.clear();
    }
}

#[derive(Clone, Copy, Default, Eq, Hash, PartialEq)]
pub(super) struct Ink {
    bold: bool,
    slant: bool,
    pub(super) aliased: bool,
}

impl CosmicTextSystemState {
    pub(super) fn face_weight(&self, id: FontId) -> Weight {
        let font = self.loaded_font(id);
        font.variable_weight
            .or_else(|| self.font_system.db().face(font.font.id()).map(|face| face.weight))
            .unwrap_or(Weight::NORMAL)
    }

    // Compare with the base in this family and slant, not with the primary font's weight.
    fn needs_bold(&mut self, id: FontId, from: Weight) -> bool {
        let weight = self.face_weight(id);
        if weight >= Weight::BOLD {
            return false;
        }
        let db = self.font_system.db();
        let Some(face) = db.face(self.loaded_font(id).font.id()) else { return false };
        let Some((family, _)) = face.families.first() else { return false };
        let Some(base) = db.query(&fontdb::Query {
            families: &[fontdb::Family::Name(family)],
            weight: from,
            stretch: face.stretch,
            style: face.style,
        }) else {
            return false;
        };
        let Ok(base) = self.fallback_base(base) else { return false };
        let base = self.instance_for_weight(base, from);
        weight <= self.face_weight(base)
    }

    pub(super) fn ink_id(&mut self, drawable: FontId, options: GlyphOptions) -> FontId {
        if self.missing_glyph_font.is_some_and(|(id, _)| id == drawable) {
            return drawable;
        }
        if let Some(&id) = self.variants.matches.get(&(drawable, options)) {
            return id;
        }
        let ink = Ink {
            bold: options.bold_from.is_some_and(|from| self.needs_bold(drawable, Weight(from.0.round() as u16))),
            slant: options.slant_if_upright
                && self
                    .font_system
                    .db()
                    .face(self.loaded_font(drawable).font.id())
                    .is_some_and(|face| face.style == Style::Normal),
            aliased: options.aliased,
        };
        let id = if ink == Ink::default() {
            drawable
        } else {
            *self.variants.ids.entry((drawable, ink)).or_insert_with(|| {
                let id = FontId(self.loaded_fonts.len());
                self.loaded_fonts.push(FontEntry::Ink { drawable, ink });
                id
            })
        };
        self.variants.matches.insert((drawable, options), id);
        id
    }
}

impl Ink {
    pub(super) fn apply(self, image: &mut Image, ppem: f32) {
        let channels = match image.content {
            Content::Mask => 1,
            Content::SubpixelMask => 4,
            Content::Color => return,
        };
        if self.bold || self.slant {
            self.transform(image, channels, ppem);
        }
        if self.aliased {
            for byte in &mut image.data {
                *byte = if *byte < 128 { 0 } else { 255 };
            }
        }
    }

    fn transform(self, image: &mut Image, channels: usize, ppem: f32) {
        let p = image.placement;
        let Some(pixels) = tile_pixels(p.width, p.height) else { return };
        if image.data.len() != pixels * channels {
            return;
        }
        let spread = if self.bold { (ppem / 24.).round().clamp(1., 8.) as u32 } else { 0 };
        // Shear row centers about the baseline, including descenders below it.
        let shift = |y: u32| if self.slant { (p.top as f32 - y as f32 - 0.5) * 0.2 } else { 0. };
        let left = shift(p.height - 1).floor() as i32;
        let right = shift(0).ceil() as i32;
        let Some(bearing) = p.left.checked_add(left) else { return };
        let width = p.width + (right - left) as u32 + spread;
        let Some(pixels) = tile_pixels(width, p.height) else { return };
        let mut data = vec![0; pixels * channels];
        let stride = width as usize * channels;
        for (y, row) in image.data.chunks_exact(p.width as usize * channels).enumerate() {
            let offset = shift(y as u32) - left as f32;
            let start = y * stride + offset.floor() as usize * channels;
            let dst = &mut data[start..(y + 1) * stride];
            for step in 0..=spread as usize {
                for (out, &value) in dst[step * channels..].iter_mut().zip(row) {
                    *out = (*out).max(value);
                }
            }
            // Interpolate after dilation so smooth edges survive fractional shifts.
            let fraction = offset.fract();
            if fraction > 0. {
                for i in (0..dst.len()).rev() {
                    let previous = if i < channels { 0 } else { dst[i - channels] };
                    dst[i] = (dst[i] as f32 * (1. - fraction) + previous as f32 * fraction).round() as u8;
                }
            }
        }
        image.placement.left = bearing;
        image.placement.width = width;
        image.data = data;
    }
}
