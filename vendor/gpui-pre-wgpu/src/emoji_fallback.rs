//! Emoji presentation and exact-face shaping for fallback candidates.

use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
};

use cosmic_text::{ShapeGlyph, ShapeLine, fallback::FontFallbackIter, fontdb};
use gpui::{FontId, FontRun, GlyphId, Pixels, RenderGlyphParams, point};
use harfrust::{BufferFlags, Shaper, ShaperData, ShaperInstance, UnicodeBuffer};
use smallvec::SmallVec;
use swash::FontRef;
use unicode_properties::{EmojiStatus as Status, UnicodeEmoji};
use unicode_segmentation::UnicodeSegmentation;

use super::{CosmicTextSystemState, FontMatchProperties, LoadedFont};

pub(super) const EMOJI_FAMILY: &str = "Noto Color Emoji";

#[derive(Default)]
pub(super) struct EmojiSpans(Vec<Range<usize>>);

impl EmojiSpans {
    pub(super) fn contains(&self, index: usize) -> bool {
        self.at(index).is_some()
    }

    fn at(&self, index: usize) -> Option<&Range<usize>> {
        let i = self.0.partition_point(|span| span.end <= index);
        self.0.get(i).filter(|span| span.contains(&index))
    }
}

impl CosmicTextSystemState {
    pub(super) fn select_emoji(
        &mut self,
        line: &mut ShapeLine,
        text: &str,
        font_runs: &[FontRun],
        size: Pixels,
    ) -> EmojiSpans {
        let mut spans = EmojiSpans::default();
        if text.is_ascii() {
            return spans;
        }
        let mut replacements = BTreeMap::new();
        let primary_runs = font_runs
            .iter()
            .scan(0, |offset, run| {
                *offset += run.len;
                Some((*offset, run.font_id))
            })
            .collect::<SmallVec<[_; 4]>>();
        let mut runs = primary_runs.iter().copied();
        let mut run = runs.next();
        for (start, text) in text.grapheme_indices(true) {
            let Some(presentation) = presentation(text) else {
                continue;
            };
            let end = start + text.len();
            spans.0.push(start..end);
            while run.is_some_and(|(run_end, _)| run_end <= start) {
                run = runs.next();
            }
            if let Some((run_end, primary)) = run
                && end <= run_end
                && let Some(replacement) = self.emoji_replacement(primary, text, presentation, size, end)
            {
                replacements.insert(start, replacement);
            }
        }
        for glyph in line.spans.iter().flat_map(|span| &span.words).flat_map(|word| &word.glyphs) {
            if glyph.x_advance == 0. || glyph.glyph_id == 0 {
                continue;
            }
            let emoji = spans.at(glyph.start);
            let range = emoji.cloned().unwrap_or(glyph.start..glyph.end);
            if replacements.contains_key(&range.start) {
                continue;
            }
            let slot = FontId(glyph.metadata);
            let Ok(id) = self.drawable_font_id(slot, glyph.font_id, glyph.font_weight) else {
                continue;
            };
            if !self.loaded_font(id).has_color_tables
                || (emoji.is_some() && self.drawable_color(id, glyph.glyph_id, size))
                || self.drawable_outline(id, glyph.glyph_id, size)
            {
                continue;
            }
            let cluster = &text[range.clone()];
            if cluster.chars().all(|c| c.is_whitespace() || c.is_control()) {
                continue;
            }
            let run = primary_runs.partition_point(|(end, _)| *end <= range.start);
            let primary = primary_runs.get(run).map_or(slot, |&(_, id)| id);
            let alternate = self.retry_fallback(primary, glyph, cluster, size, range.end);
            replacements.insert(
                range.start,
                alternate.unwrap_or_else(|| {
                    let font_id = self.drawable_id(primary);
                    let db_id = self.loaded_font(font_id).font.id();
                    let weight = self.font_match_properties(primary).map_or(glyph.font_weight, |p| p.primary_weight);
                    Replacement {
                        end: range.end,
                        font_id,
                        db_id,
                        weight,
                        glyphs: smallvec::smallvec![ClusterGlyph { id: 0, advance: glyph.x_advance, x: 0., y: 0. }],
                    }
                }),
            );
        }
        replace_clusters(line, &replacements);
        spans
    }

    fn retry_fallback(
        &mut self,
        primary: FontId,
        glyph: &ShapeGlyph,
        text: &str,
        size: Pixels,
        end: usize,
    ) -> Option<Replacement> {
        if text.len() > 128 {
            return None;
        }
        let properties = self.font_match_properties(primary)?;
        let attrs = properties.fallback_attributes(primary, &properties.primary_family_name);
        let pres = presentation(text);
        let first = text.chars().next()?;
        let mut tried = BTreeSet::from([self.original_face(glyph.font_id), self.loaded_font(primary).font.id()]);
        if let Some(replacement) = self.probe_listed(&properties, text, pres, size, end, Some(&mut tried)) {
            return Some(replacement);
        }
        let matches = self.font_system.get_font_matches(&attrs);
        let aliases = &self.listed_originals;
        // Resume automatic fallback without retrying a face through its synthetic selector.
        let candidates: SmallVec<[_; 8]> =
            FontFallbackIter::new(&mut self.font_system, &matches, &[&attrs.family], &[], text, attrs.weight)
                .filter(|font| !aliases.contains_key(&font.id()))
                .take(64)
                .filter(|font| {
                    tried.insert(font.id())
                        && (pres == Some(Presentation::EmojiSelector) || font.as_swash().charmap().map(first) != 0)
                })
                .map(|font| font.id())
                .collect();
        for db_id in candidates {
            let Ok(id) = self.fallback_base(db_id) else {
                continue;
            };
            let id = self.instance_for_weight(id, attrs.weight);
            if let Some(replacement) = self.probe_face(id, text, pres, size, end, Ink::CheckOutline) {
                return Some(replacement);
            }
        }
        None
    }

    fn emoji_replacement(
        &mut self,
        primary: FontId,
        text: &str,
        presentation: Presentation,
        size: Pixels,
        end: usize,
    ) -> Option<Replacement> {
        let properties = self.font_match_properties(primary)?;
        if properties.fallback_chain.is_empty() {
            return None;
        }
        let primary = self.drawable_id(primary);
        let needs_color =
            properties.primary_family_name.as_ref() == EMOJI_FAMILY || presentation == Presentation::EmojiSelector;
        let ink = if needs_color { Ink::Color } else { Ink::OrdinaryCoverage };
        if let Some(replacement) = self.probe_face(primary, text, Some(presentation), size, end, ink) {
            // Leave the ordinary primary shaping untouched when it already wins.
            return needs_color.then_some(replacement);
        }
        self.probe_listed(&properties, text, Some(presentation), size, end, None)
    }

    fn probe_listed(
        &mut self,
        properties: &FontMatchProperties,
        text: &str,
        presentation: Option<Presentation>,
        size: Pixels,
        end: usize,
        mut tried: Option<&mut BTreeSet<fontdb::ID>>,
    ) -> Option<Replacement> {
        for family in properties.fallback_chain.iter() {
            let mut faces: SmallVec<[_; 4]> = family.faces.iter().collect();
            faces.sort_by_key(|face| face.rank(properties));
            for face in faces {
                let loaded = self.loaded_font(face.id);
                let ink = if loaded.emoji_family {
                    Ink::Color
                } else if tried.is_some() {
                    Ink::CheckOutline
                } else {
                    Ink::OrdinaryCoverage
                };
                if tried.as_mut().is_some_and(|tried| !tried.insert(loaded.font.id())) {
                    continue;
                }
                let id = self.instance_for_weight(face.id, properties.fallback_weight);
                if let Some(replacement) = self.probe_face(id, text, presentation, size, end, ink) {
                    return Some(replacement);
                }
            }
        }
        None
    }

    fn probe_face(
        &mut self,
        id: FontId,
        text: &str,
        presentation: Option<Presentation>,
        size: Pixels,
        end: usize,
        ink: Ink,
    ) -> Option<Replacement> {
        let font = self.loaded_fonts[id.0].drawable(&self.loaded_fonts);
        let db_id = font.font.id();
        let face = self.font_system.db().face(db_id)?;
        let weight = font.variable_weight.unwrap_or(face.weight);
        let has_color = font.has_color_tables;
        let glyphs = shape_face(&mut self.emoji_shaper, font, face.index, text, presentation)?;
        let color = presentation.is_some() && has_color && glyphs.iter().all(|g| self.drawable_color(id, g.id, size));
        let drawable = color
            || match ink {
                Ink::Color => false,
                Ink::OrdinaryCoverage if !has_color => true,
                _ => glyphs.iter().all(|g| self.drawable_outline(id, g.id, size)),
            };
        drawable.then_some(Replacement { end, font_id: id, db_id, weight, glyphs })
    }

    pub(super) fn drawable_color(&mut self, id: FontId, gid: u16, size: Pixels) -> bool {
        self.has_ink(id, gid, size, true)
    }

    pub(super) fn drawable_outline(&mut self, id: FontId, gid: u16, size: Pixels) -> bool {
        self.has_ink(id, gid, size, false)
    }

    fn has_ink(&mut self, id: FontId, gid: u16, size: Pixels, color: bool) -> bool {
        let key = (id, gid, size.as_f32().to_bits(), color);
        if let Some(&result) = self.emoji_capabilities.get(&key) {
            return result;
        }
        let params = probe_params(id, gid, size, color);
        let drawable = if color {
            self.render_color_glyph(&params).is_ok()
        } else {
            self.render_outline_or_swash(&params, true).is_ok_and(|image| image.data.iter().any(|&byte| byte != 0))
        };
        if self.emoji_capabilities.len() >= 8192 {
            self.emoji_capabilities.clear();
        }
        self.emoji_capabilities.insert(key, drawable);
        drawable
    }
}

fn probe_params(font_id: FontId, gid: u16, font_size: Pixels, is_emoji: bool) -> RenderGlyphParams {
    RenderGlyphParams {
        font_id,
        glyph_id: GlyphId(u32::from(gid)),
        font_size,
        is_emoji,
        subpixel_variant: point(0, 0),
        scale_factor: 1.,
        subpixel_rendering: false,
        dilation: 0,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Presentation {
    Default,
    EmojiSelector,
    Sequence,
}

pub(crate) fn presentation(text: &str) -> Option<Presentation> {
    let mut chars = text.chars();
    let first = chars.next()?;
    if text.len() > 128 || text.contains('\u{fe0e}') {
        return None;
    }
    if first.is_ascii() {
        return (matches!(first, '0'..='9' | '#' | '*') && matches!(chars.as_str(), "\u{20e3}" | "\u{fe0f}\u{20e3}"))
            .then_some(Presentation::Sequence);
    }
    let status = first.emoji_status();
    let second = chars.next();
    let regional = |c| matches!(c, '\u{1f1e6}'..='\u{1f1ff}');
    let modifier = |c: char| c.emoji_status() == Status::EmojiPresentationAndModifierAndEmojiComponent;
    if (regional(first) && second.is_some_and(regional))
        || (matches!(status, Status::EmojiModifierBase | Status::EmojiPresentationAndModifierBase)
            && text.chars().skip(1).any(modifier))
        || emoji_zwj_sequence(text)
        || (first == '\u{1f3f4}' && text.ends_with('\u{e007f}'))
    {
        Some(Presentation::Sequence)
    } else if first.is_emoji_char() && second == Some('\u{fe0f}') {
        Some(Presentation::EmojiSelector)
    } else if matches!(
        status,
        Status::EmojiPresentation
            | Status::EmojiPresentationAndModifierBase
            | Status::EmojiPresentationAndEmojiComponent
            | Status::EmojiPresentationAndModifierAndEmojiComponent
    ) {
        Some(Presentation::Default)
    } else {
        None
    }
}

fn emoji_zwj_sequence(text: &str) -> bool {
    text.contains('\u{200d}')
        && text.split('\u{200d}').all(|component| {
            let mut chars = component.chars();
            let Some(base) = chars.next() else { return false };
            let modifier = |c: char| c.emoji_status() == Status::EmojiPresentationAndModifierAndEmojiComponent;
            if base.is_ascii() || !base.is_emoji_char() || modifier(base) || matches!(base, '\u{1f1e6}'..='\u{1f1ff}') {
                return false;
            }
            if let Some(rest) = chars.as_str().strip_prefix('\u{fe0f}') {
                chars = rest.chars();
            }
            match chars.next() {
                None => true,
                Some(c) => {
                    matches!(base.emoji_status(), Status::EmojiModifierBase | Status::EmojiPresentationAndModifierBase)
                        && modifier(c)
                        && chars.next().is_none()
                }
            }
        })
}

pub(crate) fn has_color_tables(font: FontRef<'_>) -> bool {
    [b"COLR", b"CBDT", b"sbix"].into_iter().any(|tag| font.table(swash::tag_from_bytes(tag)).is_some())
}

enum Ink {
    Color,
    // Keep ordinary coverage for explicit non-color fallbacks. An ink retry
    // is only needed when ordinary shaping found a color face with no ink.
    OrdinaryCoverage,
    CheckOutline,
}

type ClusterGlyphs = SmallVec<[ClusterGlyph; 2]>;

struct ClusterGlyph {
    id: u16,
    advance: f32,
    x: f32,
    y: f32,
}

fn shape_face(
    ctx: &mut UnicodeBuffer,
    loaded: &LoadedFont,
    index: u32,
    text: &str,
    presentation: Option<Presentation>,
) -> Option<ClusterGlyphs> {
    let font = loaded.font.as_swash();
    if presentation != Some(Presentation::EmojiSelector) && font.charmap().map(text.chars().next()?) == 0 {
        return None;
    }
    let upem = f32::from(loaded.font.metrics().units_per_em);
    let features: SmallVec<[_; 4]> = loaded
        .features
        .features
        .iter()
        .map(|feature| harfrust::Feature::new(harfrust::Tag::new(feature.tag.as_bytes()), feature.value, ..))
        .collect();
    let shape = |ctx: &mut UnicodeBuffer, shaper: &Shaper<'_>| {
        ctx.push_str(text);
        ctx.set_flags(BufferFlags::REMOVE_DEFAULT_IGNORABLES);
        ctx.guess_segment_properties();
        shaper.shape(std::mem::take(ctx), &features)
    };
    let output = if loaded.coords.is_empty() && font.variations().find_by_tag(swash::tag_from_bytes(b"wght")).is_none()
    {
        shape(ctx, loaded.font.shaper())
    } else {
        // The cosmic-text font is loaded at weight 400. Match the exact
        // normalized instance used by rasterization, including a default
        // weight that differs from 400.
        let exact = harfrust::FontRef::from_index(loaded.font.data(), index).ok()?;
        let data = ShaperData::new(&exact);
        let instance = ShaperInstance::from_coords(
            &exact,
            loaded.coords.iter().copied().map(harfrust::NormalizedCoord::from_bits),
        );
        shape(ctx, &data.shaper(&exact).instance(Some(&instance)).build())
    };
    let infos = output.glyph_infos();
    let positions = output.glyph_positions();
    // Multiple advances are not a supported sequence even if the shaper
    // assigned all of the glyphs to the same cluster.
    let complete = !infos.is_empty()
        && infos.iter().all(|g| g.glyph_id != 0)
        && (presentation != Some(Presentation::Sequence)
            || (infos.iter().all(|g| g.cluster == 0) && positions.iter().filter(|g| g.x_advance != 0).count() == 1));
    let glyphs = complete.then(|| {
        infos
            .iter()
            .zip(positions)
            .map(|(info, pos)| ClusterGlyph {
                id: info.glyph_id as u16,
                advance: pos.x_advance as f32 / upem,
                x: pos.x_offset as f32 / upem,
                y: pos.y_offset as f32 / upem,
            })
            .collect()
    });
    *ctx = output.clear();
    glyphs
}

struct Replacement {
    end: usize,
    font_id: FontId,
    db_id: fontdb::ID,
    weight: cosmic_text::Weight,
    glyphs: ClusterGlyphs,
}

fn replace_clusters(line: &mut ShapeLine, replacements: &BTreeMap<usize, Replacement>) {
    if replacements.is_empty() {
        return;
    }
    // Keep cosmic's bidi and word layout. Replace only the output for source
    // ranges whose entire grapheme was successfully shaped in a specific face.
    let mut emitted = BTreeSet::new();
    for span in &mut line.spans {
        for word in &mut span.words {
            if !word.glyphs.iter().any(|g| replacement(replacements, g).is_some()) {
                continue;
            }
            let original = std::mem::take(&mut word.glyphs);
            word.glyphs.reserve(original.len());
            for g in original {
                if let Some((&start, next)) = replacement(replacements, &g) {
                    if emitted.insert(start) {
                        for glyph in &next.glyphs {
                            word.glyphs.push(ShapeGlyph {
                                start,
                                end: next.end,
                                font_id: next.db_id,
                                // The original glyph may have a different face or requested weight.
                                font_weight: next.weight,
                                metadata: next.font_id.0,
                                glyph_id: glyph.id,
                                x_advance: glyph.advance,
                                y_advance: 0.,
                                x_offset: glyph.x,
                                y_offset: glyph.y,
                                ..g.clone()
                            });
                        }
                    }
                } else {
                    word.glyphs.push(g);
                }
            }
        }
    }
}

fn replacement<'a>(
    replacements: &'a BTreeMap<usize, Replacement>,
    glyph: &ShapeGlyph,
) -> Option<(&'a usize, &'a Replacement)> {
    let (start, next) = replacements.range(..=glyph.start).next_back()?;
    let range = Range { start: *start, end: next.end };
    (range.contains(&glyph.start) && glyph.end <= range.end).then_some((start, next))
}
